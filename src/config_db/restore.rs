// SPDX-License-Identifier: BUSL-1.1

//! Restore of an IAM backup (`iam.json`) into the config DB, in ONE
//! transaction: a restore that fails half-way leaves the DB as it was.
//!
//! Two modes:
//!
//! - [`IamRestoreMode::Replace`] (the default) is point-in-time: every user,
//!   group, OAuth provider, mapping rule and external identity that the DB
//!   holds is deleted, then the backup's rows are written. The backup's row
//!   ids are kept where the backup has them, so external identities and live
//!   OAuth sessions keep naming the same user.
//! - [`IamRestoreMode::Merge`] adds what the DB does not have and keeps the
//!   rest. A row with a `uid` matches by uid: a uid the DB holds keeps the
//!   live row; a row whose name (or user access key) another uid holds is
//!   skipped and listed, never written onto that row. A backup without uids
//!   matches as before: users by access key, groups and providers by name.
//!
//! Every backup `uid` must have the stored form (`iam_merge::uid_is_valid`) and
//! be unique per table, else nothing is written. A declarative restore runs the
//! declarative reconcile after it, which gives the rows of the document the uid
//! of their name.

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

use super::auth_providers::{AuthProviderConfig, ExternalIdentity, GroupMappingRule};
use super::{first_free_user_name, ConfigDb, ConfigDbError};
use crate::iam::external_auth::IssuerId;
use crate::iam::permissions::{validate_permissions_with, ConditionPolicy};
use crate::iam::{normalize_permissions, Permission};

/// The format of an IAM backup this release writes: from 3, memberships are the ones an admin gave.
pub const IAM_BACKUP_VERSION: u32 = 3;

/// Full IAM backup: users (with credentials) + groups + memberships + external auth.
#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct IamBackup {
    pub version: u32,
    pub users: Vec<BackupUser>,
    pub groups: Vec<BackupGroup>,
    /// External auth providers (v2+, optional for backward compat).
    #[serde(default)]
    pub auth_providers: Vec<AuthProviderConfig>,
    /// Group mapping rules (v2+, optional for backward compat).
    #[serde(default)]
    pub mapping_rules: Vec<GroupMappingRule>,
    /// External identities (v2+, optional for backward compat).
    #[serde(default)]
    pub external_identities: Vec<ExternalIdentity>,
    /// The sync identity of each provider, by its backup `id` (schema v32+).
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub provider_uids: HashMap<i64, String>,
    /// Restore option, not file content: a backup before version 3 keeps the
    /// memberships of external users that no restored rule gives.
    #[serde(skip)]
    pub keep_external_memberships: bool,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct BackupUser {
    /// Source user id: the importer remaps `external_identities.user_id`
    /// and `groups.member_ids` through it.
    pub id: i64,
    pub name: String,
    pub access_key_id: String,
    pub secret_access_key: String,
    pub enabled: bool,
    pub permissions: Vec<Permission>,
    pub group_ids: Vec<i64>,
    /// `local`, or `external` for a user an OAuth login provisioned. Older
    /// backups lack it: `local`.
    #[serde(default = "local_auth_source")]
    pub auth_source: String,
    /// The sync identity (schema v32+); older backups lack it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<String>,
}

fn local_auth_source() -> String {
    "local".to_string()
}

/// Pure: why a backup user is not restored. A user that a sign-in created
/// needs its `e-` uid (older backups have none: the person signs in again); a
/// local user cannot hold one; a key in the revocation namespace is refused. A
/// stand-in key is restored as it is (it authenticates nothing).
fn restore_user_refusal(auth_source: &str, uid: Option<&str>, key: &str) -> Option<&'static str> {
    let signed_in = uid.is_some_and(|u| u.starts_with("e-"));
    if auth_source == "external" && !signed_in {
        return Some(
            "a user that a sign-in created needs its sign-in uid; the person signs in again",
        );
    }
    if auth_source != "external" && signed_in {
        return Some("a local user cannot hold a sign-in uid");
    }
    if key.starts_with("ext:") {
        return Some("an access key id cannot start with `ext:`");
    }
    None
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct BackupGroup {
    pub id: i64,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub permissions: Vec<Permission>,
    pub member_ids: Vec<i64>,
    /// The sync identity (schema v32+); older backups lack it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<String>,
}

/// How a restore treats the IAM rows that the DB already holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum IamRestoreMode {
    /// Point-in-time: the DB ends up with the backup's rows only.
    #[default]
    Replace,
    /// Add what is missing; keep every existing row as it is.
    Merge,
}

/// The parts of a backup that a restore applied (a part the zip lacks, or the mode skips, is false).
#[derive(Serialize, Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestoredParts {
    pub config: bool,
    pub secrets: bool,
    pub users: bool,
}

#[derive(Serialize, Default, Debug)]
pub struct ImportResult {
    /// What this restore applied, so the result names only that.
    pub restored: RestoredParts,
    pub users_created: u32,
    pub users_skipped: u32,
    /// Users imported under a new name because another user had theirs
    /// (user names are unique): `"old -> new"`.
    pub users_renamed: Vec<String>,
    /// Users imported DISABLED because the backup holds no usable secret
    /// for them (empty, or an `${env:…}` ref): an admin sets a new secret
    /// before enabling them.
    pub users_need_secret: Vec<String>,
    /// The running config is declarative: a missing secret is set in its
    /// `access.iam_users`, not in the GUI.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub declarative_iam: bool,
    /// Users (and groups) removed because the backup does not hold them
    /// (replace mode only).
    pub users_deleted: u32,
    /// The admin user that the bootstrap SigV4 pair became in this restore.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bootstrap_user: Option<String>,
    /// The names of `users_created`, for a caller that changes the users after.
    #[serde(skip)]
    pub created_user_names: Vec<String>,
    pub groups_created: u32,
    pub groups_skipped: u32,
    pub groups_deleted: u32,
    pub memberships_created: u32,
    /// A backup before version 3: memberships of external users not restored
    /// (a restored rule gives its group again), `user 'X': group 'Y'`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub external_memberships_dropped: Vec<String>,
    /// The same memberships that `keep_external_memberships` restored.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub external_memberships_kept: Vec<String>,
    /// Memberships of external users in a backup before version 3, for the
    /// decision after the links are in: (user id, group id, line).
    #[serde(skip)]
    pub(crate) older_external_memberships: Vec<(i64, i64, String)>,
    /// External-identity rows successfully remapped + inserted.
    pub external_identities_created: u32,
    /// Skipped because the referenced user/provider didn't make it,
    /// or a matching (provider, external_sub) already exists.
    pub external_identities_skipped: u32,
    pub rules_created: u32,
    /// Merge mode: backup rows that another identity of the DB holds by name or
    /// access key; skipped with their memberships and links.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub other_identities: Vec<String>,
    /// Skipped because their group or provider is not imported, or an
    /// equal rule already exists (merge mode).
    pub rules_skipped: u32,
    /// Rules kept with a condition the proxy cannot evaluate:
    /// stored and contained (an Allow grants nothing; a Deny applies
    /// without its condition), so a restore loses no user over it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub contained_rules: Vec<String>,
    /// Local user ids that no longer name the same user (deleted, or now
    /// another user). The caller ends the OAuth sessions bound to them.
    #[serde(skip)]
    pub stale_user_ids: Vec<i64>,
    /// Set when a full restore replaced the admin password with the one of the
    /// backup, or kept the running one although the backup holds another (with the reason).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bootstrap_password: Option<String>,
    /// The bind settings of this node (listen address, TLS, threads, sync bucket) that a
    /// config restore kept, one sentence each with the value of the backup.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub node_settings: Vec<String>,
    /// What a full restore that applied its config asks the admin to know:
    /// the re-encrypt jobs it queued, then its config warnings.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Release that still converts a backup whose users carry no `id`.
const BACKUP_ID_CONVERTER_RELEASE: &str = "2.2.3";

/// The sentence for a backup JSON file that does not parse: a syntax error says so (the line only when
/// the file has several), a data error names the field by its path, as the admin API does.
pub(crate) fn json_file_error(what: &str, path: &str, e: &serde_json::Error) -> String {
    if e.is_syntax() || e.is_eof() {
        let at = if e.line() > 1 {
            format!(" (line {}, column {})", e.line(), e.column())
        } else {
            String::new()
        };
        return format!("{what} is not valid JSON{at}.");
    }
    crate::api::admin::extract::data_error_sentence(
        path,
        &crate::api::admin::extract::strip_position(e),
    )
}

/// Parse an IAM backup. A user without `id` (a backup from before the id was
/// exported) is refused with a message that names the release that converts it.
pub fn parse_iam_backup(bytes: &[u8]) -> Result<IamBackup, String> {
    let mut de = serde_json::Deserializer::from_slice(bytes);
    let parsed = serde_path_to_error::deserialize::<_, IamBackup>(&mut de);
    let failed = match parsed {
        Ok(b) => match de.end() {
            Ok(()) => return Ok(b),
            Err(e) => ("".to_string(), e),
        },
        Err(e) => (e.path().to_string(), e.into_inner()),
    };
    let missing_id = serde_json::from_slice::<serde_json::Value>(bytes)
        .ok()
        .and_then(|v| v.get("users")?.as_array().cloned())
        .is_some_and(|us| us.iter().any(|u| u.get("id").is_none()));
    if missing_id {
        Err(format!(
            "this backup has no user ids (it comes from an old release). Restore it with \
             release {BACKUP_ID_CONVERTER_RELEASE}, export a new backup there, and restore \
             that backup here"
        ))
    } else {
        Err(json_file_error("The IAM backup", &failed.0, &failed.1))
    }
}

/// `(id, access_key_id)` of every user: the identity a live session names.
fn user_keys(conn: &Connection) -> Result<HashSet<(i64, String)>, ConfigDbError> {
    Ok(conn
        .prepare("SELECT id, access_key_id FROM users")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?)
}

fn name_ids(conn: &Connection, table: &str) -> Result<HashMap<String, i64>, ConfigDbError> {
    debug_assert!(super::is_safe_sql_ident(table));
    Ok(conn
        .prepare(&format!("SELECT name, id FROM {table}"))?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?)
}

/// Keep the backup's id only when no row holds it (replace mode starts from
/// empty tables, so every backup id is free there).
fn keep_id(keep_ids: bool, id: Option<i64>, taken: &HashSet<i64>) -> Option<i64> {
    id.filter(|id| keep_ids && !taken.contains(id))
}

/// The bootstrap SigV4 pair of an instance that has no IAM user yet.
pub struct BootstrapPair<'a> {
    pub access_key_id: &'a str,
    pub secret_access_key: &'a str,
    /// Any user puts S3 in IAM mode: the restore then stores the pair as an
    /// admin user, so that it keeps signing.
    pub becomes_user: bool,
}

/// The user-removal rule of a restore (`iam::check_user_removal`).
#[derive(Debug, Clone, Copy)]
pub struct KeepCredential<'a> {
    /// What applies while no user exists.
    pub when_empty: &'a crate::iam::EmptyIamOutcome,
    /// The request confirmed that access opens with no key.
    pub opening_confirmed: bool,
}

/// The name of the user that the bootstrap pair becomes in IAM mode.
pub const LEGACY_ADMIN: &str = "legacy-admin";

impl ConfigDb {
    /// Restore `backup` in one transaction (see the module doc).
    /// `bootstrap`: a backup user with its access key is skipped, because
    /// the key would collide with the bootstrap login.
    /// `keep_credential`: `Some(rule)` runs `iam::check_user_removal` on the
    /// users before and after, in the transaction: a restore that leaves no
    /// credential is `Refused`, one that opens access unconfirmed is
    /// `OpensAccess`; nothing is committed.
    pub(super) fn restore_iam(
        &self,
        backup: &IamBackup,
        mode: IamRestoreMode,
        bootstrap: Option<&BootstrapPair<'_>>,
        keep_credential: Option<KeepCredential<'_>>,
    ) -> Result<ImportResult, ConfigDbError> {
        let tx = self.savepoint()?;
        let users_before = match keep_credential {
            Some(_) => self.load_users()?,
            None => Vec::new(),
        };
        let mut result = restore_on(&tx, backup, mode, bootstrap.map(|b| b.access_key_id))?;
        self.settle_older_external_memberships(&tx, &mut result, backup.keep_external_memberships)?;
        if let Some(pair) = bootstrap.filter(|b| b.becomes_user) {
            let users = self.load_users()?;
            if !users.is_empty() && !users.iter().any(|u| u.access_key_id == pair.access_key_id) {
                let name =
                    first_free_user_name(LEGACY_ADMIN, |n| users.iter().any(|u| u.name == n));
                insert_admin_user(&tx, &name, pair.access_key_id, pair.secret_access_key)?;
                tracing::info!("IAM restore: the bootstrap pair is now the IAM user '{name}'");
                result.bootstrap_user = Some(name);
            }
        }
        if let Some(rule) = keep_credential {
            // The same connection: the load sees the restore.
            let users = self.load_users()?;
            let surface =
                |u: &[crate::iam::IamUser]| crate::iam::AuthSurface::of_users(u, rule.when_empty);
            match crate::iam::check_user_removal(
                surface(&users_before),
                surface(&users),
                rule.opening_confirmed,
            ) {
                Ok(()) => {}
                Err(crate::iam::RemovalRefusal::Lockout(l)) => {
                    return Err(ConfigDbError::Refused(format!(
                        "the IAM restore leaves no user that can sign requests: {l}"
                    )))
                }
                Err(crate::iam::RemovalRefusal::OpensAccess) => {
                    return Err(ConfigDbError::OpensAccess)
                }
            }
        }
        // Every reference made before the restore stops; skipped users keep a binding and sign in again.
        ConfigDb::replace_every_token(&self.conn)?;
        tx.commit()?;
        Ok(result)
    }
}

impl ConfigDb {
    /// A membership of an external user from a backup before version 3 is
    /// kept only on request, and only when no restored rule gives the group.
    fn settle_older_external_memberships(
        &self,
        conn: &Connection,
        result: &mut ImportResult,
        keep: bool,
    ) -> Result<(), ConfigDbError> {
        for (user, group, line) in std::mem::take(&mut result.older_external_memberships) {
            let mapped = self.mapped_groups_of(user)?;
            if keep && !mapped.ids().contains(&group) {
                ConfigDb::insert_admin_membership(conn, group, user)?;
                result.memberships_created += 1;
                result.external_memberships_kept.push(line);
            } else {
                result.external_memberships_dropped.push(line);
            }
        }
        Ok(())
    }
}

/// Insert an enabled user with `*` on `*`.
pub(super) fn insert_admin_user(
    conn: &Connection,
    name: &str,
    access_key_id: &str,
    secret_access_key: &str,
) -> Result<(), ConfigDbError> {
    let secret = crate::iam::UsableSecret::new(secret_access_key)?;
    conn.execute(
        "INSERT INTO users (name, access_key_id, secret_access_key, enabled) VALUES (?1, ?2, ?3, 1)",
        params![name, access_key_id, secret.as_str()],
    )?;
    let admin = Permission {
        id: 0,
        effect: "Allow".into(),
        actions: vec!["*".into()],
        resources: vec!["*".into()],
        conditions: None,
    };
    ConfigDb::insert_permissions(conn, conn.last_insert_rowid(), &[admin])
}

/// Every backup uid has the stored form and is unique per table: else the
/// restore is refused before any write.
fn check_backup_uids(backup: &IamBackup) -> Result<(), ConfigDbError> {
    let tables: [(&str, Vec<(&str, &str)>); 3] = [
        (
            "user",
            backup
                .users
                .iter()
                .filter_map(|u| u.uid.as_deref().map(|x| (u.name.as_str(), x)))
                .collect(),
        ),
        (
            "group",
            backup
                .groups
                .iter()
                .filter_map(|g| g.uid.as_deref().map(|x| (g.name.as_str(), x)))
                .collect(),
        ),
        (
            "provider",
            backup
                .auth_providers
                .iter()
                .filter_map(|p| {
                    backup
                        .provider_uids
                        .get(&p.id)
                        .map(|x| (p.name.as_str(), x.as_str()))
                })
                .collect(),
        ),
    ];
    for (noun, rows) in tables {
        let mut seen = HashSet::new();
        for (name, uid) in rows {
            if !super::iam_merge::uid_is_valid(uid) {
                return Err(ConfigDbError::Refused(format!(
                    "the IAM backup gives {noun} {name} the uid {uid:?}, which is not a valid uid"
                )));
            }
            if !seen.insert(uid) {
                return Err(ConfigDbError::Refused(format!(
                    "the IAM backup gives the uid {uid} to more than one {noun}"
                )));
            }
        }
    }
    Ok(())
}

/// `(uid → id, name → uid)` of the rows of a table.
type UidIds = (HashMap<String, i64>, HashMap<String, String>);

/// [`UidIds`] of the rows of `table`.
fn uid_ids(conn: &Connection, table: &str) -> Result<UidIds, ConfigDbError> {
    debug_assert!(super::is_safe_sql_ident(table));
    let rows: Vec<(i64, String, String)> = conn
        .prepare(&format!("SELECT id, name, uid FROM {table}"))?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    let ids = rows.iter().map(|(id, _, u)| (u.clone(), *id)).collect();
    let names = rows.into_iter().map(|(_, n, u)| (n, u)).collect();
    Ok((ids, names))
}

fn restore_on(
    conn: &Connection,
    backup: &IamBackup,
    mode: IamRestoreMode,
    bootstrap_key: Option<&str>,
) -> Result<ImportResult, ConfigDbError> {
    check_backup_uids(backup)?;
    let mut result = ImportResult::default();
    let before = user_keys(conn)?;
    let replace = mode == IamRestoreMode::Replace;
    let groups_before: HashSet<String> = name_ids(conn, "groups")?.into_keys().collect();
    if replace {
        // Not `CheckedDelete`: a restore replaces the whole IAM set under `iam_set_version`.
        // The cascades cover permissions, memberships, external identities
        // and mapping rules; the explicit deletes do not depend on them.
        conn.execute_batch(
            "DELETE FROM group_mapping_rules;
             DELETE FROM external_identities;
             DELETE FROM group_members;
             DELETE FROM group_permissions;
             DELETE FROM permissions;
             DELETE FROM users;
             DELETE FROM groups;
             DELETE FROM auth_providers;",
        )?;
    }

    // ── Groups (users reference them) ──
    let existing_groups = name_ids(conn, "groups")?;
    let (group_uids, _) = uid_ids(conn, "groups")?;
    let mut group_ids_taken: HashSet<i64> = existing_groups.values().copied().collect();
    let mut group_id_map: HashMap<i64, i64> = HashMap::new();
    for bg in &backup.groups {
        if let Some(&gid) = bg.uid.as_ref().and_then(|u| group_uids.get(u)) {
            group_id_map.insert(bg.id, gid);
            result.groups_skipped += 1;
            continue;
        }
        if existing_groups.contains_key(&bg.name) && bg.uid.is_some() {
            result.groups_skipped += 1;
            result.other_identities.push(format!(
                "group {} in the backup is another group than the live {}",
                bg.name, bg.name
            ));
            continue;
        }
        if let Some(&gid) = existing_groups.get(&bg.name) {
            group_id_map.insert(bg.id, gid);
            result.groups_skipped += 1;
            continue;
        }
        let mut perms = bg.permissions.clone();
        normalize_permissions(&mut perms);
        match validate_permissions_with(&perms, ConditionPolicy::Contain) {
            Ok(contained) => result.contained_rules.extend(
                contained
                    .into_iter()
                    .map(|w| format!("group '{}': {w}", bg.name)),
            ),
            Err(msg) => {
                tracing::warn!("Skipping group '{}': invalid permissions: {}", bg.name, msg);
                result.groups_skipped += 1;
                continue;
            }
        }
        let id = keep_id(replace, Some(bg.id), &group_ids_taken);
        conn.execute(
            "INSERT INTO groups (id, name, description, uid) VALUES (?1, ?2, ?3, ?4)",
            params![id, bg.name, bg.description, bg.uid],
        )?;
        let gid = conn.last_insert_rowid();
        ConfigDb::insert_group_permissions(conn, gid, &perms)?;
        group_ids_taken.insert(gid);
        group_id_map.insert(bg.id, gid);
        result.groups_created += 1;
    }

    // ── Users ──
    let existing_users: Vec<(i64, String)> = conn
        .prepare("SELECT id, access_key_id FROM users")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let existing_keys: HashMap<String, i64> = existing_users
        .iter()
        .map(|(id, k)| (k.clone(), *id))
        .collect();
    let mut user_ids_taken: HashSet<i64> = existing_users.iter().map(|(id, _)| *id).collect();
    let mut taken_names: HashSet<String> = name_ids(conn, "users")?.into_keys().collect();
    let (user_uids, _) = uid_ids(conn, "users")?;
    let mut user_id_map: HashMap<i64, i64> = HashMap::new();
    for bu in &backup.users {
        // A refused user maps to no live row: its links are skipped with it.
        if crate::iam::types::is_reserved_principal_name(&bu.name)
            || restore_user_refusal(&bu.auth_source, bu.uid.as_deref(), &bu.access_key_id).is_some()
        {
            continue;
        }
        let live = match &bu.uid {
            // A backup with uids maps a user only onto the same identity.
            Some(u) => user_uids.get(u),
            None => existing_keys.get(&bu.access_key_id),
        };
        if let Some(&id) = live {
            user_id_map.insert(bu.id, id);
        }
    }
    for bu in &backup.users {
        if crate::iam::types::is_reserved_principal_name(&bu.name) {
            tracing::warn!("Skipping user '{}': reserved name", bu.name);
            result.users_skipped += 1;
            continue;
        }
        if let Some(why) =
            restore_user_refusal(&bu.auth_source, bu.uid.as_deref(), &bu.access_key_id)
        {
            tracing::warn!("Skipping user '{}': {why}", bu.name);
            result.users_skipped += 1;
            result
                .other_identities
                .push(format!("user {} in the backup is skipped: {why}", bu.name));
            continue;
        }
        if bootstrap_key == Some(bu.access_key_id.as_str()) {
            tracing::warn!(
                "Skipping user '{}': access key conflicts with bootstrap credentials",
                bu.name
            );
            result.users_skipped += 1;
            continue;
        }
        if bu.uid.as_ref().is_some_and(|u| user_uids.contains_key(u)) {
            result.users_skipped += 1;
            continue;
        }
        if existing_keys.contains_key(&bu.access_key_id) {
            result.users_skipped += 1;
            if bu.uid.is_some() {
                result.other_identities.push(format!(
                    "user {} in the backup is another user than the live holder of its access key",
                    bu.name
                ));
            }
            continue;
        }
        if bu.uid.is_some() && taken_names.contains(&bu.name) {
            result.users_skipped += 1;
            result.other_identities.push(format!(
                "user {} in the backup is another user than the live {}",
                bu.name, bu.name
            ));
            continue;
        }
        let mut perms = bu.permissions.clone();
        normalize_permissions(&mut perms);
        match validate_permissions_with(&perms, ConditionPolicy::Contain) {
            Ok(contained) => result.contained_rules.extend(
                contained
                    .into_iter()
                    .map(|w| format!("user '{}': {w}", bu.name)),
            ),
            Err(msg) => {
                tracing::warn!("Skipping user '{}': invalid permissions: {}", bu.name, msg);
                result.users_skipped += 1;
                continue;
            }
        }
        // User names are unique (`${iam:username}` isolation). A name in use
        // gets the same `-N` suffix as the v25 upgrade, not a silent skip.
        let name = first_free_user_name(&bu.name, |c| taken_names.contains(c));
        let id = keep_id(replace, Some(bu.id), &user_ids_taken);
        // A secret that may not sign (an export of env-sourced keys holds
        // none) is stored empty with the user DISABLED: kept, never usable.
        let (secret, enabled) = match crate::iam::UsableSecret::new(bu.secret_access_key.as_str()) {
            Ok(s) => (s.as_str().to_string(), bu.enabled),
            Err(why) => {
                tracing::warn!(
                    "Importing user '{}' disabled: {why}. Set a new secret, then enable the user",
                    bu.name
                );
                result.users_need_secret.push(name.clone());
                (String::new(), false)
            }
        };
        conn.execute(
            "INSERT INTO users (id, name, access_key_id, secret_access_key, enabled, auth_source, uid) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                id,
                name,
                bu.access_key_id,
                secret,
                enabled as i32,
                bu.auth_source,
                bu.uid
            ],
        )?;
        let uid = conn.last_insert_rowid();
        ConfigDb::insert_permissions(conn, uid, &perms)?;
        user_ids_taken.insert(uid);
        user_id_map.insert(bu.id, uid);
        let older_external = backup.version < IAM_BACKUP_VERSION && bu.auth_source == "external";
        for old_gid in &bu.group_ids {
            match group_id_map.get(old_gid) {
                Some(&gid) if older_external => {
                    let group = backup.groups.iter().find(|g| g.id == *old_gid);
                    let group = group.map_or(String::new(), |g| g.name.clone());
                    let line = format!("user '{name}': group '{group}'");
                    result.older_external_memberships.push((uid, gid, line));
                }
                Some(&gid) => {
                    ConfigDb::insert_admin_membership(conn, gid, uid)?;
                    result.memberships_created += 1;
                }
                None => tracing::warn!(
                    "User '{}': group_id {} not found in backup, membership skipped",
                    bu.name,
                    old_gid
                ),
            }
        }
        result.users_created += 1;
        result.created_user_names.push(name.clone());
        if name != bu.name {
            tracing::warn!(
                "Importing user '{}' as '{}': another user already has that name",
                bu.name,
                name
            );
            result
                .users_renamed
                .push(format!("{} -> {}", bu.name, name));
        }
        taken_names.insert(name);
    }

    // ── Auth providers ──
    let existing_providers = name_ids(conn, "auth_providers")?;
    let (provider_uids, _) = uid_ids(conn, "auth_providers")?;
    let mut provider_ids_taken: HashSet<i64> = existing_providers.values().copied().collect();
    let mut provider_id_map: HashMap<i64, i64> = HashMap::new();
    for bp in &backup.auth_providers {
        let uid = backup.provider_uids.get(&bp.id);
        if let Some(&pid) = uid.and_then(|u| provider_uids.get(u)) {
            provider_id_map.insert(bp.id, pid);
            continue;
        }
        if uid.is_some() && existing_providers.contains_key(bp.name.as_str()) {
            result.other_identities.push(format!(
                "provider {} in the backup is another provider than the live {}",
                bp.name, bp.name
            ));
            continue;
        }
        if let Some(&pid) = existing_providers.get(bp.name.as_str()) {
            provider_id_map.insert(bp.id, pid);
            continue;
        }
        let extra_json = bp
            .extra_config
            .as_ref()
            .map(crate::iam::external_auth::settings::ProviderSettings::to_stored);
        let id = keep_id(replace, Some(bp.id), &provider_ids_taken);
        conn.execute(
            "INSERT INTO auth_providers (id, name, provider_type, enabled, priority, \
             display_name, client_id, client_secret, issuer_url, scopes, extra_config, uid) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                id,
                bp.name,
                bp.provider_type,
                bp.enabled as i32,
                bp.priority,
                bp.display_name,
                bp.client_id,
                bp.client_secret,
                bp.issuer_url,
                bp.scopes,
                extra_json,
                uid,
            ],
        )?;
        let pid = conn.last_insert_rowid();
        provider_ids_taken.insert(pid);
        provider_id_map.insert(bp.id, pid);
    }

    // ── Mapping rules (remap provider + group; match existing ones) ──
    // A rule is skipped when its group or provider is not imported (a
    // dangling provider would become NULL = every provider), and when an
    // equal rule already exists: by content uid, or by content (a GUI rule
    // has a random uid). So a merge of one backup twice adds nothing.
    let group_names: HashMap<i64, &str> = backup
        .groups
        .iter()
        .map(|g| (g.id, g.name.as_str()))
        .collect();
    let provider_names: HashMap<i64, &str> = backup
        .auth_providers
        .iter()
        .map(|p| (p.id, p.name.as_str()))
        .collect();
    let mut taken_uids: HashSet<String> = conn
        .prepare("SELECT rule_uid FROM group_mapping_rules WHERE rule_uid IS NOT NULL")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for rule in &backup.mapping_rules {
        if let Err(why) = crate::iam::external_auth::mapping::check_rule(
            &rule.match_type,
            &rule.match_field,
            &rule.match_value,
        ) {
            tracing::warn!("Skipping mapping rule: {why}");
            result.rules_skipped += 1;
            result
                .other_identities
                .push(format!("a mapping rule in the backup is skipped: {why}"));
            continue;
        }
        let (Some(&gid), Some(&group)) = (
            group_id_map.get(&rule.group_id),
            group_names.get(&rule.group_id),
        ) else {
            tracing::warn!(
                "Skipping mapping rule: group_id {} not found in backup",
                rule.group_id
            );
            result.rules_skipped += 1;
            continue;
        };
        let (pid, provider) = match rule.provider_id {
            None => (None, None),
            Some(old) => match (provider_id_map.get(&old), provider_names.get(&old)) {
                (Some(&pid), Some(&name)) => (Some(pid), Some(name)),
                _ => {
                    tracing::warn!("Skipping mapping rule: provider_id {old} not found in backup");
                    result.rules_skipped += 1;
                    continue;
                }
            },
        };
        let content_uid = super::iam_merge::content_rule_uid(
            provider,
            rule.priority,
            &rule.match_type,
            &rule.match_field,
            &rule.match_value,
            group,
        );
        let equal_exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM group_mapping_rules \
             WHERE rule_uid = ?1 OR (provider_id IS ?2 AND priority = ?3 AND match_type = ?4 \
             AND match_field = ?5 AND match_value = ?6 AND group_id = ?7))",
            params![
                content_uid,
                pid,
                rule.priority,
                rule.match_type,
                rule.match_field,
                rule.match_value,
                gid
            ],
            |r| r.get(0),
        )?;
        if equal_exists {
            result.rules_skipped += 1;
            continue;
        }
        let uid = super::iam_merge::unique_rule_uid(content_uid, &mut taken_uids);
        conn.execute(
            "INSERT INTO group_mapping_rules (provider_id, priority, match_type, match_field, \
             match_value, group_id, rule_uid) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                pid,
                rule.priority,
                rule.match_type,
                rule.match_field,
                rule.match_value,
                gid,
                uid
            ],
        )?;
        result.rules_created += 1;
    }

    // ── External identities (remap user + provider; drop dangling ones) ──
    let backup_issuers: HashMap<i64, Option<&str>> = backup
        .auth_providers
        .iter()
        .map(|p| (p.id, p.issuer_url.as_deref()))
        .collect();
    for ident in &backup.external_identities {
        let (Some(&uid), Some(&pid)) = (
            user_id_map.get(&ident.user_id),
            provider_id_map.get(&ident.provider_id),
        ) else {
            let provider = backup
                .auth_providers
                .iter()
                .find(|p| p.id == ident.provider_id)
                .map_or("<unknown>", |p| p.name.as_str());
            let user_uid = backup
                .users
                .iter()
                .find(|u| u.id == ident.user_id)
                .and_then(|u| u.uid.as_deref())
                .unwrap_or("<none>");
            tracing::warn!(
                "Skipping a sign-in link of provider '{provider}' for user uid '{user_uid}': \
                 its user or provider is not imported"
            );
            result.external_identities_skipped += 1;
            continue;
        };
        let issuer = link_issuer(
            ident,
            backup_issuers.get(&ident.provider_id).copied().flatten(),
        );
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM external_identities \
             WHERE provider_id = ?1 AND issuer = ?2 AND external_sub = ?3)",
            params![pid, issuer.as_str(), ident.external_sub],
            |r| r.get(0),
        )?;
        if exists {
            result.external_identities_skipped += 1;
            continue;
        }
        ConfigDb::insert_external_identity(
            conn,
            uid,
            pid,
            &issuer,
            &ident.external_sub,
            ident.email.as_deref(),
            ident.display_name.as_deref(),
            ident.raw_claims.as_ref(),
            ident.email_verified,
            super::auth_providers::LoginStamp::Restored(ident.last_login.as_deref()),
        )?;
        result.external_identities_created += 1;
    }

    // "Deleted" means gone after the restore: a user (by access key) or a
    // group (by name) that the backup brings back does not count.
    let after = user_keys(conn)?;
    let keys_after: HashSet<&String> = after.iter().map(|(_, k)| k).collect();
    result.users_deleted = before
        .iter()
        .filter(|(_, k)| !keys_after.contains(k))
        .count() as u32;
    let groups_after: HashSet<String> = name_ids(conn, "groups")?.into_keys().collect();
    result.groups_deleted = groups_before.difference(&groups_after).count() as u32;
    result.stale_user_ids = before.difference(&after).map(|(id, _)| *id).collect();
    result.stale_user_ids.sort_unstable();
    Ok(result)
}

/// The issuer of a backup link: its own field, else its claims' `iss`, else
/// the issuer of its provider in the backup (an older release wrote neither).
fn link_issuer(ident: &ExternalIdentity, backup_provider_issuer: Option<&str>) -> IssuerId {
    let claims_iss = ident
        .raw_claims
        .as_ref()
        .and_then(|c| c.get("iss"))
        .and_then(|v| v.as_str());
    [
        Some(ident.issuer.as_str()),
        claims_iss,
        backup_provider_issuer,
    ]
    .into_iter()
    .flatten()
    .find(|s| !s.is_empty())
    .map(IssuerId::parse)
    .unwrap_or_else(|| IssuerId::parse(""))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::admin::row_version::CheckedRow;

    /// A restore keeps the uid namespaces apart and refuses a key in the revocation namespace.
    #[test]
    fn a_restore_refuses_a_user_outside_its_uid_namespace() {
        let e = "e-0123456789abcdef0123456789abcdef";
        assert!(super::restore_user_refusal("external", Some(e), "AKEXT0000000001").is_none());
        assert!(super::restore_user_refusal("external", None, "AKEXT0000000001").is_some());
        assert!(super::restore_user_refusal(
            "external",
            Some("n-0123456789abcdef0123456789abcdef"),
            "AK1"
        )
        .is_some());
        assert!(super::restore_user_refusal("local", Some(e), "AKLOCAL00000001").is_some());
        assert!(super::restore_user_refusal("local", None, "ext:e-0123").is_some());
        assert!(
            super::restore_user_refusal("local", None, "DISABLED-DUPLICATE-0123456789abcdef")
                .is_none()
        );
    }

    fn perm() -> Permission {
        Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["read".into()],
            resources: vec!["releases/*".into()],
            conditions: None,
        }
    }

    fn open() -> (tempfile::TempDir, ConfigDb) {
        let dir = tempfile::tempdir().unwrap();
        let db = ConfigDb::open_or_create(&dir.path().join("c.db"), "pw").unwrap();
        (dir, db)
    }

    fn backup_user(id: i64, name: &str, key: &str, groups: Vec<i64>) -> BackupUser {
        BackupUser {
            uid: None,
            id,
            name: name.into(),
            access_key_id: key.into(),
            secret_access_key: format!("{key}-secret"),
            enabled: true,
            permissions: vec![perm()],
            group_ids: groups,
            auth_source: "local".into(),
        }
    }

    fn names(db: &ConfigDb) -> Vec<String> {
        let mut n: Vec<String> = db
            .load_users()
            .unwrap()
            .into_iter()
            .map(|u| u.name)
            .collect();
        n.sort();
        n
    }

    fn provider(id: i64, name: &str) -> AuthProviderConfig {
        AuthProviderConfig {
            id,
            name: name.parse().unwrap(),
            provider_type: "oidc".into(),
            enabled: true,
            priority: 0,
            display_name: None,
            client_id: Some("cid".into()),
            client_secret: Some("secret".into()),
            issuer_url: Some("https://idp.example".into()),
            scopes: "openid email".into(),
            extra_config: None,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    fn rule(provider_id: Option<i64>, value: &str, group_id: i64) -> GroupMappingRule {
        GroupMappingRule {
            id: 0,
            provider_id,
            priority: 0,
            match_type: "email_domain".into(),
            match_field: "email".into(),
            match_value: value.into(),
            group_id,
            created_at: String::new(),
        }
    }

    fn engineering() -> BackupGroup {
        BackupGroup {
            uid: None,
            id: 3,
            name: "Engineering".into(),
            description: String::new(),
            permissions: vec![perm()],
            member_ids: vec![],
        }
    }

    fn uid_of(db: &ConfigDb, table: &str, name: &str) -> String {
        db.conn
            .query_row(
                &format!("SELECT uid FROM {table} WHERE name = ?1"),
                [name],
                |r| r.get(0),
            )
            .unwrap()
    }

    fn by_uid(groups: Vec<BackupGroup>, users: Vec<BackupUser>) -> IamBackup {
        IamBackup {
            provider_uids: Default::default(),
            keep_external_memberships: false,
            version: 2,
            users,
            groups,
            auth_providers: vec![],
            mapping_rules: vec![],
            external_identities: vec![],
        }
    }

    /// A merge restore matches by uid: the live row of that uid stays, also
    /// under another name, and no second row is made.
    #[test]
    fn a_merge_restore_matches_groups_by_uid() {
        let (_d, db) = open();
        db.create_group("Eng-renamed", "", &[]).unwrap();
        let mut g = engineering();
        g.uid = Some(uid_of(&db, "groups", "Eng-renamed"));
        db.restore_iam(&by_uid(vec![g], vec![]), IamRestoreMode::Merge, None, None)
            .unwrap();
        let names: Vec<String> = db
            .load_groups()
            .unwrap()
            .into_iter()
            .map(|g| g.name)
            .collect();
        assert_eq!(names, vec!["Eng-renamed"]);
    }

    /// A backup group whose name another uid holds is skipped and listed; its
    /// members never join the live group.
    #[test]
    fn a_merge_restore_skips_a_name_that_another_uid_holds() {
        let (_d, db) = open();
        let live = db.create_group("Engineering", "", &[]).unwrap();
        let mut g = engineering();
        g.uid = Some(iam_merge_uid("other-eng"));
        g.member_ids = vec![1];
        let mut u = backup_user(1, "dana", "AKDANA", vec![3]);
        u.uid = Some(iam_merge_uid("dana"));
        let r = db
            .restore_iam(&by_uid(vec![g], vec![u]), IamRestoreMode::Merge, None, None)
            .unwrap();
        assert_eq!(r.groups_skipped, 1);
        assert!(
            r.other_identities
                .iter()
                .any(|l| l.contains("group Engineering")),
            "{r:?}"
        );
        assert!(db.get_group_members(live.id).unwrap().is_empty());
        assert_eq!(names(&db), vec!["dana"]);
    }

    /// A backup user whose access key another uid holds is skipped; no backup
    /// membership lands on the key holder.
    #[test]
    fn a_merge_restore_skips_a_user_whose_key_another_uid_holds() {
        let (_d, db) = open();
        let holder = db.create_user("erin", "AKDANA", "s", true, &[]).unwrap();
        let mut g = engineering();
        g.uid = Some(iam_merge_uid("eng"));
        g.member_ids = vec![1];
        let mut u = backup_user(1, "dana", "AKDANA", vec![3]);
        u.uid = Some(iam_merge_uid("dana"));
        let r = db
            .restore_iam(&by_uid(vec![g], vec![u]), IamRestoreMode::Merge, None, None)
            .unwrap();
        assert_eq!(r.users_skipped, 1);
        assert!(
            r.other_identities.iter().any(|l| l.contains("user dana")),
            "{r:?}"
        );
        assert_eq!(names(&db), vec!["erin"]);
        let gid = db.load_groups().unwrap()[0].id;
        assert!(!db.get_group_members(gid).unwrap().contains(&holder.id));
    }

    /// A backup uid that is empty or malformed refuses the restore; nothing is written.
    #[test]
    fn a_backup_with_a_bad_uid_is_refused() {
        for bad in ["", "n-xyz", "ABCDEF0123456789ABCDEF0123456789"] {
            let (_d, db) = open();
            let mut g = engineering();
            g.uid = Some(bad.into());
            let err = db
                .restore_iam(
                    &by_uid(vec![g], vec![backup_user(1, "dana", "AKDANA", vec![])]),
                    IamRestoreMode::Merge,
                    None,
                    None,
                )
                .unwrap_err();
            assert!(matches!(err, ConfigDbError::Refused(_)), "{bad:?}: {err:?}");
            assert!(names(&db).is_empty() && db.load_groups().unwrap().is_empty());
        }
    }

    /// A Replace restore writes the backup uids.
    #[test]
    fn a_replace_restore_keeps_the_backup_uids() {
        let (_d, db) = open();
        let mut g = engineering();
        g.uid = Some(iam_merge_uid("eng"));
        let mut u = backup_user(1, "dana", "AKDANA", vec![3]);
        u.uid = Some(iam_merge_uid("dana"));
        db.restore_iam(
            &by_uid(vec![g], vec![u]),
            IamRestoreMode::Replace,
            None,
            None,
        )
        .unwrap();
        assert_eq!(uid_of(&db, "groups", "Engineering"), iam_merge_uid("eng"));
        assert_eq!(uid_of(&db, "users", "dana"), iam_merge_uid("dana"));
    }

    fn iam_merge_uid(seed: &str) -> String {
        super::super::iam_merge::uid_of(&["test", seed])
    }

    /// NEW-04: a merge restore of one backup twice keeps one copy of each
    /// mapping rule, also when the DB rule has a random (GUI) uid.
    #[test]
    fn merge_restore_twice_keeps_one_copy_of_each_mapping_rule() {
        let (_d, db) = open();
        let backup = IamBackup {
            provider_uids: Default::default(),
            keep_external_memberships: false,
            version: 2,
            users: vec![backup_user(1, "dana", "AKDANA", vec![3])],
            groups: vec![engineering()],
            auth_providers: vec![provider(9, "okta")],
            mapping_rules: vec![
                rule(Some(9), "acme.example", 3),
                rule(None, "beta.example", 3),
            ],
            external_identities: vec![],
        };
        db.restore_iam(&backup, IamRestoreMode::Merge, None, None)
            .unwrap();
        assert_eq!(db.load_group_mapping_rules().unwrap().len(), 2);
        let again = db
            .restore_iam(&backup, IamRestoreMode::Merge, None, None)
            .unwrap();
        assert_eq!(db.load_group_mapping_rules().unwrap().len(), 2);
        assert_eq!((again.rules_created, again.rules_skipped), (0, 2));
        // A GUI rule (random uid) with the same content is matched too.
        let gid = db.load_group_mapping_rules().unwrap()[0].group_id;
        db.delete_group_mapping_rule(&CheckedRow::for_tests(
            db.load_group_mapping_rules().unwrap()[1].id,
        ))
        .unwrap();
        db.create_group_mapping_rule(
            &crate::config_db::auth_providers::CreateMappingRuleRequest {
                provider_id: None,
                priority: 0,
                match_type: "email_domain".into(),
                match_field: "email".into(),
                match_value: "beta.example".into(),
                group_id: gid,
            },
        )
        .unwrap();
        db.restore_iam(&backup, IamRestoreMode::Merge, None, None)
            .unwrap();
        assert_eq!(db.load_group_mapping_rules().unwrap().len(), 2);
    }

    /// A backup rule on a claim that no link stores is skipped and listed.
    #[test]
    fn a_restore_skips_a_rule_on_a_claim_that_is_not_stored() {
        let (_d, db) = open();
        let mut on_sid = rule(None, "s-1", 3);
        on_sid.match_type = "claim_value".into();
        on_sid.match_field = "sid".into();
        let backup = IamBackup {
            provider_uids: Default::default(),
            keep_external_memberships: false,
            version: 2,
            users: vec![backup_user(1, "dana", "AKDANA", vec![3])],
            groups: vec![engineering()],
            auth_providers: vec![],
            mapping_rules: vec![on_sid, rule(None, "acme.example", 3)],
            external_identities: vec![],
        };
        let r = db
            .restore_iam(&backup, IamRestoreMode::Merge, None, None)
            .unwrap();
        let rules = db.load_group_mapping_rules().unwrap();
        assert_eq!(rules.len(), 1, "the rule on `sid` was restored");
        assert_eq!(rules[0].match_value, "acme.example");
        assert_eq!(r.rules_skipped, 1);
    }

    /// NEW-05: a rule whose provider the backup does not hold is skipped.
    /// Stored with `provider_id = NULL`, it applied to EVERY provider.
    #[test]
    fn a_mapping_rule_with_a_missing_provider_is_skipped() {
        let (_d, db) = open();
        let backup = IamBackup {
            provider_uids: Default::default(),
            keep_external_memberships: false,
            version: 2,
            users: vec![backup_user(1, "dana", "AKDANA", vec![3])],
            groups: vec![engineering()],
            auth_providers: vec![],
            mapping_rules: vec![rule(Some(9), "acme.example", 3)],
            external_identities: vec![],
        };
        let r = db
            .restore_iam(&backup, IamRestoreMode::Merge, None, None)
            .unwrap();
        assert!(db.load_group_mapping_rules().unwrap().is_empty());
        assert_eq!((r.rules_created, r.rules_skipped), (0, 1));
    }

    /// A backup user whose secret is empty or an unresolved `${env:…}` ref
    /// (an export of env-sourced keys) is imported DISABLED with no secret,
    /// and named; the other users import as they are.
    #[test]
    fn a_backup_user_without_a_usable_secret_is_imported_disabled() {
        for mode in [IamRestoreMode::Replace, IamRestoreMode::Merge] {
            let (_d, db) = open();
            let mut blank = backup_user(1, "admin", "AKBLANK", vec![]);
            blank.secret_access_key = String::new();
            let mut env_ref = backup_user(2, "backup-bot", "AKENVREF", vec![]);
            env_ref.secret_access_key = "${env:BACKUP_BOT_SK}".into();
            let backup = IamBackup {
                provider_uids: Default::default(),
                keep_external_memberships: false,
                version: 2,
                users: vec![blank, env_ref, backup_user(3, "dana", "AKDANA", vec![])],
                groups: vec![],
                auth_providers: vec![],
                mapping_rules: vec![],
                external_identities: vec![],
            };
            let r = db.restore_iam(&backup, mode, None, None).unwrap();
            let users = db.load_users().unwrap();
            let by = |n: &str| users.iter().find(|u| u.name == n).unwrap().clone();
            for name in ["admin", "backup-bot"] {
                assert!(!by(name).enabled, "{mode:?}: {name} must be disabled");
                assert_eq!(by(name).secret_access_key, "", "{mode:?}: {name}");
            }
            assert!(by("dana").enabled);
            assert_eq!(r.users_created, 3);
            assert_eq!(r.users_need_secret, ["admin", "backup-bot"], "{mode:?}");
        }
    }

    /// A restore whose only users have no usable secret leaves no
    /// credential: refused like an empty restore (A14).
    #[test]
    fn a_restore_of_only_unusable_secrets_counts_as_empty() {
        let (_d, db) = open();
        db.create_user("dana", "AKDANA", "s", true, &[perm()])
            .unwrap();
        let mut blank = backup_user(1, "admin", "AKBLANK", vec![]);
        blank.secret_access_key = " ".into();
        let backup = IamBackup {
            provider_uids: Default::default(),
            keep_external_memberships: false,
            version: 2,
            users: vec![blank],
            groups: vec![],
            auth_providers: vec![],
            mapping_rules: vec![],
            external_identities: vec![],
        };
        let err = db
            .restore_iam(
                &backup,
                IamRestoreMode::Replace,
                None,
                Some(KeepCredential {
                    when_empty: &crate::iam::EmptyIamOutcome::DenyAll,
                    opening_confirmed: false,
                }),
            )
            .unwrap_err();
        assert!(matches!(err, ConfigDbError::Refused(_)), "{err}");
    }

    /// A restore that leaves users stores the bootstrap pair as an admin user
    /// in the same transaction, under a free name; a restore that cannot is
    /// refused whole.
    #[test]
    fn a_restore_makes_the_bootstrap_pair_a_user_under_a_free_name() {
        let mut old_admin = backup_user(1, LEGACY_ADMIN, "AKOLDADMIN", vec![]);
        old_admin.enabled = false;
        let backup = IamBackup {
            provider_uids: Default::default(),
            keep_external_memberships: false,
            version: 2,
            users: vec![old_admin],
            groups: vec![],
            auth_providers: vec![],
            mapping_rules: vec![],
            external_identities: vec![],
        };
        let pair = |secret| BootstrapPair {
            access_key_id: "AKBOOT",
            secret_access_key: secret,
            becomes_user: true,
        };
        let keep = Some(KeepCredential {
            when_empty: &crate::iam::EmptyIamOutcome::DenyAll,
            opening_confirmed: false,
        });
        let (_d, db) = open();
        let err = db
            .restore_iam(
                &backup,
                IamRestoreMode::Replace,
                Some(&pair("\u{200B}")),
                keep,
            )
            .unwrap_err();
        assert!(matches!(err, ConfigDbError::InvalidSecret(_)), "{err}");
        assert!(names(&db).is_empty(), "nothing committed");

        let r = db
            .restore_iam(
                &backup,
                IamRestoreMode::Replace,
                Some(&pair("boot-secret")),
                keep,
            )
            .unwrap();
        assert_eq!(r.bootstrap_user.as_deref(), Some("legacy-admin-2"));
        let users = db.load_users().unwrap();
        let boot = users.iter().find(|u| u.access_key_id == "AKBOOT").unwrap();
        assert_eq!(boot.name, "legacy-admin-2");
        assert!(boot.enabled);
        assert_eq!(boot.secret_access_key, "boot-secret");
        assert!(crate::iam::permissions::is_admin(&boot.permissions, None));
    }

    /// A backup user whose condition the save would refuse is
    /// kept (contained), not skipped: a Replace restore deleted it for good.
    #[test]
    fn restore_keeps_a_user_whose_condition_the_save_refuses() {
        let (_d, db) = open();
        let mut dana = backup_user(7, "dana", "AKDANA", vec![]);
        dana.permissions = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["read".into()],
            resources: vec!["releases/*".into()],
            conditions: Some(serde_json::json!({"StringNotLike": {"s3:prefix": ["a/*", "b/*"]}})),
        }];
        let backup = IamBackup {
            provider_uids: Default::default(),
            keep_external_memberships: false,
            version: 2,
            users: vec![dana],
            groups: vec![],
            auth_providers: vec![],
            mapping_rules: vec![],
            external_identities: vec![],
        };
        let r = db
            .restore_iam(&backup, IamRestoreMode::Replace, None, None)
            .unwrap();
        assert_eq!(names(&db), ["dana"], "the user was skipped");
        assert_eq!(r.users_skipped, 0);
        assert!(
            r.contained_rules.iter().any(|w| w.contains("dana")),
            "{:?}",
            r.contained_rules
        );
    }

    /// A Replace restore of a backup with no user, when the
    /// caller has no other credential, is refused and changes nothing.
    #[test]
    fn a_restore_that_empties_the_users_is_refused_unless_allowed() {
        let (_d, db) = open();
        db.create_user("dana", "AKDANA", "s", true, &[perm()])
            .unwrap();
        let empty = IamBackup {
            provider_uids: Default::default(),
            keep_external_memberships: false,
            version: 2,
            users: vec![],
            groups: vec![],
            auth_providers: vec![],
            mapping_rules: vec![],
            external_identities: vec![],
        };
        let refused = db.restore_iam(
            &empty,
            IamRestoreMode::Replace,
            None,
            Some(KeepCredential {
                when_empty: &crate::iam::EmptyIamOutcome::DenyAll,
                opening_confirmed: false,
            }),
        );
        assert!(
            matches!(refused, Err(ConfigDbError::Refused(_))),
            "{:?}",
            refused.map(|r| r.users_deleted)
        );
        assert_eq!(names(&db), ["dana"], "a refused restore changed the DB");
        db.restore_iam(&empty, IamRestoreMode::Replace, None, None)
            .unwrap();
        assert!(names(&db).is_empty());
    }

    /// With `authentication: none`, a restore that leaves no user opens access: it asks, and
    /// only a confirmed one commits.
    #[test]
    fn a_restore_that_opens_access_needs_the_confirmation() {
        let (_d, db) = open();
        db.create_user("dana", "AKDANA", "s", true, &[perm()])
            .unwrap();
        let empty = IamBackup {
            provider_uids: Default::default(),
            keep_external_memberships: false,
            version: 2,
            users: vec![],
            groups: vec![],
            auth_providers: vec![],
            mapping_rules: vec![],
            external_identities: vec![],
        };
        let rule = |opening_confirmed| {
            Some(KeepCredential {
                when_empty: &crate::iam::EmptyIamOutcome::Disabled,
                opening_confirmed,
            })
        };
        let refused = db.restore_iam(&empty, IamRestoreMode::Replace, None, rule(false));
        assert!(
            matches!(refused, Err(ConfigDbError::OpensAccess)),
            "{:?}",
            refused.err()
        );
        assert_eq!(names(&db), ["dana"], "a refused restore changed the DB");
        db.restore_iam(&empty, IamRestoreMode::Replace, None, rule(true))
            .unwrap();
        assert!(names(&db).is_empty());
    }

    #[test]
    fn replace_deletes_what_the_backup_lacks_and_keeps_ids() {
        let (_d, db) = open();
        db.create_user("dana", "AKDANA", "s", true, &[perm()])
            .unwrap();
        let backup = IamBackup {
            provider_uids: Default::default(),
            keep_external_memberships: false,
            version: 2,
            users: vec![backup_user(7, "ci-uploader", "AKCI", vec![3])],
            groups: vec![BackupGroup {
                uid: None,
                id: 3,
                name: "Engineering".into(),
                description: String::new(),
                permissions: vec![],
                member_ids: vec![7],
            }],
            auth_providers: vec![],
            mapping_rules: vec![],
            external_identities: vec![],
        };
        let r = db
            .restore_iam(&backup, IamRestoreMode::Replace, None, None)
            .unwrap();
        assert_eq!(names(&db), ["ci-uploader"]);
        assert_eq!(r.users_deleted, 1);
        let u = db.get_user_by_access_key("AKCI").unwrap().unwrap();
        assert_eq!(u.id, 7, "the backup's id is kept");
        assert_eq!(u.group_ids, [3]);

        // Merge keeps an extra user.
        db.create_user("dana", "AKDANA", "s", true, &[perm()])
            .unwrap();
        let r = db
            .restore_iam(&backup, IamRestoreMode::Merge, None, None)
            .unwrap();
        assert_eq!(names(&db), ["ci-uploader", "dana"]);
        assert_eq!((r.users_deleted, r.users_skipped), (0, 1));
        assert!(r.stale_user_ids.is_empty());
    }

    /// An OAuth-provisioned user (auth_source
    /// "external") stays external through a backup round trip, in both
    /// modes; a backup without the field restores a local user.
    #[test]
    fn restore_keeps_auth_source() {
        let backup: IamBackup = serde_json::from_value(serde_json::json!({
            "version": 2,
            "users": [
                { "id": 4, "name": "dana", "access_key_id": "AKDANA", "secret_access_key": "s",
                  "enabled": true, "permissions": [], "group_ids": [], "auth_source": "external",
                  "uid": "e-0123456789abcdef0123456789abcdef" },
                { "id": 5, "name": "ci-uploader", "access_key_id": "AKCI", "secret_access_key": "s",
                  "enabled": true, "permissions": [], "group_ids": [] }
            ],
            "groups": []
        }))
        .unwrap();
        for mode in [IamRestoreMode::Replace, IamRestoreMode::Merge] {
            let (_d, db) = open();
            db.restore_iam(&backup, mode, None, None).unwrap();
            let src = |k: &str| db.get_user_by_access_key(k).unwrap().unwrap().auth_source;
            assert_eq!(src("AKDANA"), "external", "{mode:?}");
            assert_eq!(src("AKCI"), "local", "{mode:?}");
        }
    }

    #[test]
    fn a_failed_restore_changes_nothing() {
        let (_d, db) = open();
        db.create_user("dana", "AKDANA", "s", true, &[perm()])
            .unwrap();
        let dup = |id| BackupGroup {
            uid: None,
            id,
            name: "dup".into(),
            description: String::new(),
            permissions: vec![],
            member_ids: vec![],
        };
        let backup = IamBackup {
            provider_uids: Default::default(),
            keep_external_memberships: false,
            version: 2,
            users: vec![],
            groups: vec![dup(1), dup(2)],
            auth_providers: vec![],
            mapping_rules: vec![],
            external_identities: vec![],
        };
        assert!(db
            .restore_iam(&backup, IamRestoreMode::Replace, None, None)
            .is_err());
        assert_eq!(names(&db), ["dana"]);
    }

    /// An external user with two groups (one a rule gives) and a local user with one.
    fn older_backup(version: u32, keep: bool) -> IamBackup {
        let mut ana = backup_user(1, "ana", "AKANA", vec![3, 4]);
        ana.auth_source = "external".into();
        ana.uid = Some("e-0123456789abcdef0123456789abcdef".into());
        let ops = BackupGroup {
            id: 4,
            name: "Ops".into(),
            ..engineering()
        };
        IamBackup {
            version,
            users: vec![ana, backup_user(2, "dana", "AKDANA", vec![4])],
            groups: vec![engineering(), ops],
            provider_uids: Default::default(),
            keep_external_memberships: keep,
            auth_providers: vec![provider(9, "okta")],
            mapping_rules: vec![rule(Some(9), "x.io", 3)],
            external_identities: vec![crate::config_db::auth_providers::ExternalIdentity {
                id: 4,
                user_id: 1,
                provider_id: 9,
                issuer: "https://idp.example".into(),
                external_sub: "sub-a".into(),
                email: Some("ana@x.io".into()),
                display_name: None,
                last_login: None,
                raw_claims: Some(serde_json::json!({"email": "ana@x.io", "email_verified": true})),
                created_at: String::new(),
                email_verified: true,
            }],
        }
    }

    fn stored_groups(db: &ConfigDb, name: &str) -> (Vec<String>, Vec<String>) {
        let user = db
            .load_users()
            .unwrap()
            .into_iter()
            .find(|u| u.name == name)
            .unwrap();
        let groups = db.load_groups().unwrap();
        let named = |ids: &[i64]| -> Vec<String> {
            let mut n: Vec<String> = groups
                .iter()
                .filter(|g| ids.contains(&g.id))
                .map(|g| g.name.clone())
                .collect();
            n.sort();
            n
        };
        (named(&user.group_ids), named(user.mapped.ids()))
    }

    #[test]
    fn a_restore_of_an_older_backup_drops_the_memberships_of_external_users() {
        let (_d, db) = open();
        let r = db
            .restore_iam(&older_backup(2, false), IamRestoreMode::Replace, None, None)
            .unwrap();
        assert_eq!(
            stored_groups(&db, "ana"),
            (vec![], vec!["Engineering".into()])
        );
        assert_eq!(stored_groups(&db, "dana"), (vec!["Ops".into()], vec![]));
        assert_eq!(
            r.external_memberships_dropped,
            ["user 'ana': group 'Engineering'", "user 'ana': group 'Ops'"]
        );
        assert!(r.external_memberships_kept.is_empty());
    }

    #[test]
    fn keep_external_memberships_keeps_only_the_groups_no_rule_gives() {
        let (_d, db) = open();
        let r = db
            .restore_iam(&older_backup(2, true), IamRestoreMode::Replace, None, None)
            .unwrap();
        assert_eq!(
            stored_groups(&db, "ana"),
            (vec!["Ops".into()], vec!["Engineering".into()])
        );
        assert_eq!(r.external_memberships_kept, ["user 'ana': group 'Ops'"]);
        assert_eq!(
            r.external_memberships_dropped,
            ["user 'ana': group 'Engineering'"]
        );
    }

    #[test]
    fn a_current_backup_restores_the_memberships_of_external_users() {
        let (_d, db) = open();
        let r = db
            .restore_iam(
                &older_backup(IAM_BACKUP_VERSION, false),
                IamRestoreMode::Replace,
                None,
                None,
            )
            .unwrap();
        assert_eq!(
            stored_groups(&db, "ana"),
            (
                vec!["Engineering".into(), "Ops".into()],
                vec!["Engineering".into()]
            )
        );
        assert!(r.external_memberships_dropped.is_empty());
    }

    /// A backup user that the restore skips takes its sign-in link with it: the
    /// link never lands on a live user that holds the same access key.
    #[test]
    fn a_skipped_user_restores_no_sign_in_link() {
        let (_d, db) = open();
        db.create_user("dana", "AKDANA", "s", true, &[perm()])
            .unwrap();
        let mut sso = backup_user(1, "dana-sso", "AKDANA", vec![]);
        sso.auth_source = "external".into();
        let backup = IamBackup {
            version: 2,
            users: vec![sso],
            groups: vec![],
            provider_uids: Default::default(),
            keep_external_memberships: false,
            auth_providers: vec![provider(9, "okta")],
            mapping_rules: vec![],
            external_identities: vec![crate::config_db::auth_providers::ExternalIdentity {
                id: 4,
                user_id: 1,
                provider_id: 9,
                issuer: String::new(),
                external_sub: "sub-d".into(),
                email: None,
                display_name: None,
                last_login: None,
                raw_claims: None,
                created_at: String::new(),
                email_verified: true,
            }],
        };
        let result = db
            .restore_iam(&backup, IamRestoreMode::Merge, None, None)
            .unwrap();
        let links: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM external_identities", [], |r| r.get(0))
            .unwrap();
        assert_eq!(links, 0, "the link of the skipped user was restored");
        assert_eq!(result.external_identities_skipped, 1);
    }

    /// A restore keeps the backup's login time when it is a well-formed time
    /// not later than now; any other value restores as no login time.
    #[test]
    fn a_restore_keeps_the_login_time_of_the_backup() {
        for (stamp, want) in [
            (Some("2026-11-01 08:00:00"), Some("2026-11-01 08:00:00")),
            (None, None),
            (Some("2026-11-01T08:00:00Z"), None),
            (Some("9999-12-31 23:59:59"), None),
            (Some("garbage"), None),
        ] {
            let (_d, db) = open();
            let backup = IamBackup {
                version: 2,
                users: vec![backup_user(1, "dana", "AKDANA", vec![])],
                groups: vec![],
                provider_uids: Default::default(),
                keep_external_memberships: false,
                auth_providers: vec![provider(9, "okta")],
                mapping_rules: vec![],
                external_identities: vec![crate::config_db::auth_providers::ExternalIdentity {
                    id: 4,
                    user_id: 1,
                    provider_id: 9,
                    issuer: String::new(),
                    external_sub: "sub-d".into(),
                    email: Some("dana@corp.example".into()),
                    display_name: None,
                    last_login: stamp.map(str::to_string),
                    raw_claims: None,
                    created_at: String::new(),
                    email_verified: true,
                }],
            };
            db.restore_iam(&backup, IamRestoreMode::Replace, None, None)
                .unwrap();
            let got: Option<String> = db
                .conn
                .query_row("SELECT last_login FROM external_identities", [], |r| {
                    r.get(0)
                })
                .unwrap();
            assert_eq!(got.as_deref(), want, "backup stamp {stamp:?}");
        }
    }
}

#[cfg(test)]
mod backup_parse_tests {
    use super::*;

    /// A backup whose users carry no id is refused, naming the release that converts it.
    #[test]
    fn a_backup_without_user_ids_is_refused_naming_the_release() {
        let old = br#"{"version":2,"users":[{"name":"alice","access_key_id":"A","secret_access_key":"a","enabled":true,"permissions":[],"group_ids":[]}],"groups":[]}"#;
        let err = parse_iam_backup(old).err().expect("refused");
        assert!(err.contains(BACKUP_ID_CONVERTER_RELEASE), "{err}");
        assert!(err.contains("no user ids"), "{err}");
        let ok = br#"{"version":2,"users":[{"id":4,"name":"alice","access_key_id":"A","secret_access_key":"a","enabled":true,"permissions":[],"group_ids":[]}],"groups":[]}"#;
        assert_eq!(parse_iam_backup(ok).unwrap().users[0].id, 4);
        let junk = parse_iam_backup(b"{").err().unwrap();
        assert_eq!(junk, "The IAM backup is not valid JSON.");
    }

    /// R29-3: a misspelled field is named by its path; a one-line file gets no line and column.
    #[test]
    fn a_misspelled_field_is_named_by_its_path_without_line_and_column() {
        let bad = br#"{"version":2,"users":[{"id":4,"name":"a","access_key_id":"A","secret_access_key":"a","enabled":true,"permissions":[{"id":1,"effect":"Allow","actions":["read"],"resources":["*"],"conditoins":{}}],"group_ids":[]}],"groups":[]}"#;
        let err = parse_iam_backup(bad).err().expect("refused");
        assert!(
            err.starts_with("The field \"users[0].permissions[0].conditoins\" is not known here."),
            "{err}"
        );
        assert!(!err.contains("line ") && !err.contains("column"), "{err}");
        let missing = br#"{"version":2,"users":[{"id":4,"enabled":true,"permissions":[],"group_ids":[]}],"groups":[]}"#;
        let err = parse_iam_backup(missing).err().expect("refused");
        assert!(
            err.contains("The field \"users[0].name\" is required."),
            "{err}"
        );
        let multi = parse_iam_backup(b"{\n\"version\": 2,\n oops")
            .err()
            .unwrap();
        assert!(multi.contains("line 3"), "{multi}");
    }
}
