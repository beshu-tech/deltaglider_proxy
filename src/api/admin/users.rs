// SPDX-License-Identifier: BUSL-1.1

//! User handlers: list, create, update, delete, rotate keys, canned policies,
//! plus rebuild_iam_index and mask_user helpers.

use super::extract::AdminPath;
use crate::api::admin::extract::AdminJson;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::Json;
use serde::Deserialize;
use std::sync::Arc;

use crate::config_db::{ConfigDb, Unattended, WriteActor};
use crate::iam::{
    self, normalize_permissions, validate_permissions, IamIndex, IamState, IamUser, Permission,
    SharedIamState,
};
use crate::session::AuthMethod;

use super::row_version::{
    check_batch, check_copied, check_delete, check_if_match, row_refs, versioned_user, CheckedRow,
    RowPrecondition, RowRef, UserDependants, Versioned, VersionedJson,
};
use super::{audit_log, trigger_config_sync, AdminError, AdminState, SessionWriter};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateUserRequest {
    pub name: String,
    pub access_key_id: Option<String>,
    pub secret_access_key: Option<String>,
    #[serde(default = "crate::types::default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub permissions: Vec<Permission>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateUserRequest {
    pub name: Option<String>,
    pub enabled: Option<bool>,
    pub permissions: Option<Vec<Permission>>,
    /// A new access key id. With `secret_access_key` (or alone, when it
    /// differs from the current one) the edit also rotates the keys, in the
    /// same transaction: one edit is one request (a refusal of any part
    /// applies none). A secret that is not given is generated.
    pub access_key_id: Option<String>,
    pub secret_access_key: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RotateKeysRequest {
    pub access_key_id: Option<String>,
    pub secret_access_key: Option<String>,
}

/// Longest user or group name the admin API accepts (the AWS IAM user-name
/// limit).
pub(crate) const USER_NAME_MAX_LEN: usize = 64;

/// THE IAM name rule of the admin API, for user AND group names (create,
/// rename, clone): 1 to 64 characters, each a letter, a digit or one of
/// `+ = , . @ _ -` (the AWS IAM user-name set), and not `.` or `..` (a path
/// segment in `${iam:username}`). `kind` ("user" / "group") starts the
/// sentence. The GUI checks the same rule (`iamNameError` in
/// `demo/s3-browser/ui/src/userName.ts`). OAuth auto-provisioning,
/// declarative YAML and backup restore do not go through it, so a name made
/// there before stays valid; a rename only has to pass it when it changes
/// the name.
fn iam_name_error(kind: &str, name: &str) -> Option<String> {
    let why = if crate::iam::types::is_blank_principal_name(name) {
        "name cannot be blank"
    } else if crate::iam::types::is_reserved_principal_name(name) {
        "name cannot start with '$'"
    } else if name.chars().count() > USER_NAME_MAX_LEN {
        "name is longer than 64 characters"
    } else if !name.chars().all(is_user_name_char) {
        "name can contain only letters, digits and these characters: - _ . , + = @"
    } else if matches!(name, "." | "..") {
        "name cannot be '.' or '..'"
    } else {
        return None;
    };
    Some(format!("{kind} {why}"))
}

/// [`iam_name_error`] for a user name.
pub(crate) fn user_name_error(name: &str) -> Option<String> {
    iam_name_error("user", name)
}

/// [`iam_name_error`] for a group name.
pub(crate) fn group_name_error(name: &str) -> Option<String> {
    iam_name_error("group", name)
}

/// One character that [`iam_name_error`] accepts.
pub(crate) fn is_user_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '+' | '=' | ',' | '.' | '@' | '_' | '-')
}

/// 400 with the rule's sentence unless `name` passes [`user_name_error`].
fn check_user_name(name: &str) -> Result<(), AdminError> {
    check_name(user_name_error(name), name)
}

/// 400 with the rule's sentence unless `name` passes [`group_name_error`].
pub(crate) fn check_group_name(name: &str) -> Result<(), AdminError> {
    check_name(group_name_error(name), name)
}

fn check_name(error: Option<String>, name: &str) -> Result<(), AdminError> {
    match error {
        None => Ok(()),
        Some(msg) => {
            tracing::warn!("Invalid IAM name {:?}: {}", name, msg);
            Err(AdminError::invalid(msg))
        }
    }
}

/// The name a user or group clone gets when the request names none:
/// `<base>-copy`, then `<base>-copy2`, ... — the first that `existing` does
/// not hold. A source name made before the rule (an OAuth display name such
/// as "Jane Doe") has each character outside the rule replaced by `-`, and
/// one with no valid character becomes `kind`, so the result always passes
/// [`iam_name_error`].
pub(crate) fn next_iam_copy_name(
    kind: &str,
    base: &str,
    existing: impl IntoIterator<Item = String>,
) -> String {
    let existing: std::collections::HashSet<String> = existing.into_iter().collect();
    let mut stem: String = base
        .chars()
        .map(|c| if is_user_name_char(c) { c } else { '-' })
        .collect();
    let stem_trimmed = stem.trim_matches('-').to_string();
    stem = if stem_trimmed.is_empty() {
        kind.to_string()
    } else {
        stem_trimmed
    };
    for n in 1.. {
        let suffix = if n == 1 {
            "-copy".to_string()
        } else {
            format!("-copy{n}")
        };
        let room = USER_NAME_MAX_LEN - suffix.len();
        let candidate = format!("{}{suffix}", crate::security::str_prefix(&stem, room));
        if !existing.contains(&candidate) {
            return candidate;
        }
    }
    unreachable!("unbounded copy-name search should always return")
}

/// The rule of [`iam::keygen::access_key_id_is_valid`], as the 400 says it.
const ACCESS_KEY_ID_RULE: &str =
    "The access key ID must not be empty, and must use ASCII characters and no spaces.";

/// The rule of [`iam::keygen::access_key_id_is_valid_new`], as the 400 says it.
const NEW_ACCESS_KEY_ID_RULE: &str =
    "The access key ID must have at least 16 characters, use ASCII characters and have no spaces, \
     and must not start with ext: or DISABLED-DUPLICATE-.";

/// 400 unless `access_key_id` has a usable format
/// ([`iam::keygen::access_key_id_is_valid`]). Create, clone and rotate run
/// it before they write the key.
fn check_access_key_id(access_key_id: &str) -> Result<(), AdminError> {
    if iam::keygen::access_key_id_is_valid(access_key_id) {
        return Ok(());
    }
    tracing::warn!("Invalid access key format: {:?}", access_key_id);
    Err(AdminError::invalid(ACCESS_KEY_ID_RULE))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CloneUserRequest {
    pub name: Option<String>,
    /// The groups of the source with the versions the client read; the copy joins them. None = no memberships.
    #[serde(default)]
    pub groups: Option<Vec<RowRef>>,
}

/// Mask the secret_access_key for API responses (shown only on create/rotate).
fn mask_user(user: IamUser) -> IamUser {
    IamUser {
        secret_access_key: "****".to_string(),
        ..user
    }
}

/// Rebuild the in-memory IamIndex from the database and store it. With no
/// users the state is the carried empty-set outcome (`IamState::when_empty`,
/// derived from the live config: the pair, open access, or deny all).
/// On first IAM user creation (Legacy -> IAM transition), auto-migrates the
/// legacy config-file credentials as a "legacy-admin" user with full access so
/// existing S3 clients don't break.
pub(super) fn rebuild_iam_index(
    db: &ConfigDb,
    iam_state: &SharedIamState,
) -> Result<(), AdminError> {
    let when_empty = iam_state.load().when_empty();
    Ok(rebuild_iam_index_inner(db, iam_state, false, when_empty)?)
}

/// Internal: `rebuild_iam_index` with a `skip_legacy_migration` knob.
/// When true, the legacy-admin auto-migration branch is skipped — this
/// is the declarative-mode contract: YAML owns the DB, so the wrapper
/// must not auto-author a `legacy-admin` user that YAML didn't declare.
/// Callers outside the declarative reconcile path keep the legacy
/// behaviour via the public [`rebuild_iam_index`] entry point.
/// `when_empty` is the outcome of the config being applied.
pub(super) fn rebuild_iam_index_declarative(
    db: &ConfigDb,
    iam_state: &SharedIamState,
    when_empty: iam::EmptyIamOutcome,
) -> Result<(), AdminError> {
    Ok(rebuild_iam_index_inner(db, iam_state, true, when_empty)?)
}

fn rebuild_iam_index_inner(
    db: &ConfigDb,
    iam_state: &SharedIamState,
    skip_legacy_migration: bool,
    when_empty: iam::EmptyIamOutcome,
) -> Result<(), crate::config_db::ConfigDbError> {
    let users = db.load_users().inspect_err(|e| {
        tracing::error!("Failed to load users from config DB: {}", e);
    })?;
    if users.is_empty() {
        tracing::info!("No IAM users in database: {}", when_empty.describe());
        iam_state.store(Arc::new(IamIndex::build_iam_state(
            users,
            Vec::new(),
            when_empty,
        )));
        iam::bump_iam_version();
        return Ok(());
    }

    // Migrate legacy credentials on first IAM user creation so existing
    // S3 clients continue working after the switch to IAM mode.
    //
    // Phase 3c.3: when called from the declarative reconciler,
    // `skip_legacy_migration` is true — YAML is authoritative, so
    // auto-creating a `legacy-admin` row the YAML didn't declare
    // would be a silent side-effect that breaks idempotency.
    if !skip_legacy_migration {
        let current = iam_state.load();
        if let IamState::Legacy(ref legacy) = **current {
            let already_migrated = users
                .iter()
                .any(|u| u.access_key_id == legacy.access_key_id);
            if !already_migrated {
                let admin_perms = vec![Permission {
                    id: 0,
                    effect: "Allow".into(),
                    actions: vec!["*".into()],
                    resources: vec!["*".into()],
                    conditions: None,
                }];
                // A user may hold the name already (a restored backup).
                let name = crate::config_db::first_free_user_name(
                    crate::config_db::restore::LEGACY_ADMIN,
                    |n| users.iter().any(|u| u.name == n),
                );
                let migrate = WriteActor::unattended(Unattended::LegacyMigration);
                match db.iam_write(&migrate, |tx| {
                    tx.create_user(
                        &name,
                        &legacy.access_key_id,
                        &legacy.secret_access_key,
                        true,
                        &admin_perms,
                    )
                }) {
                    Ok(migrated) => {
                        tracing::info!(
                            "Migrated legacy credentials to IAM user '{name}' ({})",
                            migrated.access_key_id
                        );
                    }
                    Err(e) => {
                        tracing::error!("Failed to migrate legacy credentials: {}", e);
                    }
                }
            }
        }
    }

    // ONE read after the migration write: the migrated row has its binding.
    let snapshot = db.load_iam_snapshot().inspect_err(|e| {
        tracing::error!("Failed to load IAM rows from config DB: {}", e);
    })?;

    let count = snapshot.users.len();
    let group_count = snapshot.groups.len();
    if let Ok(rules) = db.load_group_mapping_rules() {
        iam::external_auth::mapping::warn_stored_rules(&rules);
    }
    let state = IamIndex::build_bound_state(snapshot, when_empty);
    iam_state.store(Arc::new(state));
    // Bump AFTER the store so observers see the new state when they
    // see a new version — lets integration tests poll the `iam` counter
    // instead of `sleep(1s)` as a rebuild barrier.
    let version = iam::bump_iam_version();
    tracing::debug!(
        "IAM index rebuilt with {} users and {} groups (version {})",
        count,
        group_count,
        version
    );
    Ok(())
}

/// GET /api/admin/policies — return predefined policy templates.
pub async fn get_canned_policies() -> impl IntoResponse {
    Json(iam::canned_policies())
}

/// GET /api/admin/users — list all users (secrets masked).
/// Returns empty list if IAM DB is not initialized (legacy/open mode).
pub async fn list_users(
    State(state): State<Arc<AdminState>>,
) -> Result<Json<Vec<Versioned<IamUser>>>, AdminError> {
    let db = match state.config_db.as_ref() {
        Some(db) => db,
        None => return Ok(Json(vec![])), // No IAM DB -> empty list (not an error)
    };
    let db = db.lock().await;
    let users = db.load_users().inspect_err(|e| {
        tracing::error!("Failed to load users: {}", e);
    })?;
    Ok(Json(
        users
            .into_iter()
            .map(|u| versioned_user(u, mask_user))
            .collect(),
    ))
}

/// POST /api/admin/users — create a new user (returns full secret once).
pub async fn create_user(
    State(state): State<Arc<AdminState>>,
    SessionWriter(actor): SessionWriter,
    headers: HeaderMap,
    AdminJson(body): AdminJson<CreateUserRequest>,
) -> Result<(StatusCode, Json<Versioned<IamUser>>), AdminError> {
    let db = state
        .config_db
        .as_ref()
        .ok_or_else(AdminError::no_config_db)?;
    let db = db.lock().await;

    let access_key_id = body
        .access_key_id
        .unwrap_or_else(iam::generate_access_key_id);
    let secret_access_key = body
        .secret_access_key
        .unwrap_or_else(iam::generate_secret_access_key);

    check_user_name(&body.name)?;

    check_new_keys(&access_key_id, &secret_access_key, None)?;

    let mut perms = body.permissions.clone();
    normalize_permissions(&mut perms);
    if let Err(msg) = validate_permissions(&perms) {
        tracing::warn!("Invalid permissions for user '{}': {}", body.name, msg);
        // The text names the caller's own rule, so the operator can fix it.
        return Err(AdminError::invalid(format!("invalid permissions: {msg}")));
    }

    let user = db
        .iam_write(&actor, |tx| {
            tx.create_user(
                &body.name,
                &access_key_id,
                &secret_access_key,
                body.enabled,
                &perms,
            )
        })
        .inspect_err(|e| {
            tracing::warn!("Failed to create user '{}': {}", body.name, e);
        })?;

    let rebuild_result = rebuild_iam_index(&db, &state.iam_state);
    drop(db);
    tracing::info!("IAM user '{}' created ({})", user.name, user.access_key_id);
    after_iam_write(
        rebuild_result,
        || trigger_config_sync(&state),
        || audit_log("create_user", "admin", &user.name, &headers),
    )?;
    // Return full user including secret (shown only once)
    Ok((StatusCode::CREATED, Json(versioned_user(user, |u| u))))
}

/// POST /api/admin/users/:id/clone — duplicate a user with fresh credentials.
/// `If-Match` is the version of the source; `groups` must be its stored groups,
/// each with the version the client read (409 `stale_version` otherwise).
pub async fn clone_user(
    State(state): State<Arc<AdminState>>,
    SessionWriter(actor): SessionWriter,
    AdminPath(user_id): AdminPath<i64>,
    headers: HeaderMap,
    sent: RowPrecondition,
    body: Option<VersionedJson<CloneUserRequest>>,
) -> Result<(StatusCode, Json<Versioned<IamUser>>), AdminError> {
    let db = state
        .config_db
        .as_ref()
        .ok_or_else(AdminError::no_config_db)?;
    let db = db.lock().await;
    let body = body.map(|VersionedJson(body)| body);
    let source = db.get_user_by_id(user_id).inspect_err(|e| {
        tracing::warn!("Failed to load source user {} for clone: {}", user_id, e);
    })?;
    let source_row = check_if_match(&sent, &source)?;
    let groups = match body.as_ref().and_then(|b| b.groups.as_deref()) {
        None => Vec::new(),
        Some(sent_groups) => {
            let stored = db.load_groups()?;
            check_copied(sent_groups, &source.group_ids, &stored, |g| g.name.clone()).map_err(
                |r| {
                    r.into_error(
                        || AdminError::gone(crate::admin_entity::AdminEntity::Group),
                        "groups",
                    )
                },
            )?
        }
    };

    let name = body
        .as_ref()
        .and_then(|b| b.name.as_ref())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let names = db
                .load_users()
                .unwrap_or_default()
                .into_iter()
                .map(|u| u.name);
            next_iam_copy_name("user", &source.name, names)
        });

    check_user_name(&name)?;

    let access_key_id = iam::generate_access_key_id();
    check_access_key_id(&access_key_id)?;
    let secret_access_key = iam::generate_secret_access_key();

    let user = db
        .iam_write(&actor, |tx| {
            tx.clone_user(
                &source_row,
                &name,
                &access_key_id,
                &secret_access_key,
                &groups,
            )
        })
        .inspect_err(|e| {
            tracing::warn!("Failed to clone user {} as '{}': {}", user_id, name, e);
        })?;

    let rebuild_result = rebuild_iam_index(&db, &state.iam_state);
    drop(db);
    tracing::info!(
        "IAM user '{}' cloned to '{}' ({})",
        source.name,
        user.name,
        user.access_key_id
    );
    after_iam_write(
        rebuild_result,
        || trigger_config_sync(&state),
        || {
            audit_log(
                "clone_user",
                "admin",
                &format!("{} -> {}", source.name, user.name),
                &headers,
            )
        },
    )?;
    Ok((StatusCode::CREATED, Json(versioned_user(user, |u| u))))
}

/// PUT /api/admin/users/:id — update a user.
pub async fn update_user(
    State(state): State<Arc<AdminState>>,
    AdminPath(user_id): AdminPath<i64>,
    session: Option<axum::Extension<super::auth::AdminSessionCheck>>,
    SessionWriter(actor): SessionWriter,
    headers: HeaderMap,
    sent: RowPrecondition,
    VersionedJson(body): VersionedJson<UpdateUserRequest>,
) -> Result<axum::response::Response, AdminError> {
    let db = state
        .config_db
        .as_ref()
        .ok_or_else(AdminError::no_config_db)?;
    let db = db.lock().await;

    let row = check_if_match(&sent, &db.get_user_by_id(user_id)?)?;

    // A disable is judged as the batch judges it: own user and last admin are 409.
    if body.enabled == Some(false) {
        let users = db.load_users()?;
        let caller = caller_user_id(session.as_deref(), &users);
        plan_bulk_enable(&users, &db.load_groups()?, &[user_id], false, caller)?;
    }

    // Refuse a RENAME to a name outside the rule. A row that already carries
    // one (an OAuth user named by its IdP, a name from before the rule)
    // stays editable: the GUI always sends the current name back.
    if let Some(name) = body.name.as_deref() {
        if user_name_error(name).is_some() {
            let current = db.get_user_by_id(user_id)?;
            if current.name != name {
                check_user_name(name)?;
            }
        }
    }

    let normalized_perms = body.permissions.as_ref().map(|p| {
        let mut perms = p.clone();
        normalize_permissions(&mut perms);
        perms
    });
    if let Some(ref perms) = normalized_perms {
        if let Err(msg) = validate_permissions(perms) {
            tracing::warn!("Invalid permissions for user {}: {}", user_id, msg);
            // The text names the caller's own rule, so the operator can fix it.
            return Err(AdminError::invalid(format!("invalid permissions: {msg}")));
        }
    }

    // The keys part of the edit, decided BEFORE the first write.
    let current = db.get_user_by_id(user_id)?;
    let rotation = plan_key_rotation(
        &current.access_key_id,
        body.access_key_id.as_deref(),
        body.secret_access_key.as_deref(),
    )?;
    if body.enabled == Some(true) && !current.enabled && rotation.is_none() {
        check_may_enable(&current)?;
    }

    let actor = match &rotation {
        Some(r) => actor.after_key_change(&r.old_access_key_id, &r.access_key_id),
        None => actor,
    };
    let user = db
        .iam_write(&actor, |tx| {
            tx.update_user_with_keys(
                &row,
                body.name.as_deref(),
                body.enabled,
                normalized_perms.as_deref(),
                rotation
                    .as_ref()
                    .map(|r| (r.access_key_id.as_str(), r.secret_access_key.as_str())),
            )
        })
        .inspect_err(|e| {
            tracing::warn!("Failed to update user {}: {}", user_id, e);
            // A rename to a name another user has (names are unique) → 409,
            // an access key another user has → 409; nothing was applied.
        })?;

    let rebuild_result = rebuild_iam_index(&db, &state.iam_state);
    drop(db);
    tracing::info!("IAM user '{}' updated", user.name);
    let Some(rotation) = rotation else {
        after_iam_write(
            rebuild_result,
            || trigger_config_sync(&state),
            || audit_log("update_user", "admin", &user.name, &headers),
        )?;
        return Ok(Json(versioned_user(user, mask_user)).into_response());
    };
    let audit = || {
        audit_log("update_user", "admin", &user.name, &headers);
        audit_log("rotate_keys", "admin", &user.name, &headers);
    };
    let caller = Caller {
        session: session.as_deref(),
        headers: &headers,
    };
    let cookie = finish_key_rotation(
        &state,
        caller,
        rebuild_result,
        &user,
        &rotation.old_access_key_id,
        audit,
    )
    .await?;
    // The full user with the new secret: shown once.
    Ok(rotated_keys_response(user, cookie))
}

/// Who asks for a key rotation: its session decides whether it rotates its own keys.
#[derive(Clone, Copy)]
struct Caller<'a> {
    session: Option<&'a super::auth::AdminSessionCheck>,
    headers: &'a HeaderMap,
}

/// The answer of a rotation: the user with its new secret (shown once), and
/// the new session cookie when the caller rotated its own keys.
fn rotated_keys_response(user: IamUser, cookie: Option<String>) -> axum::response::Response {
    let body = Json(versioned_user(user, |u| u));
    match cookie {
        Some(c) => ([(axum::http::header::SET_COOKIE, c)], body).into_response(),
        None => body.into_response(),
    }
}

/// THE tail of an IAM write that is already committed: the sync push and
/// the audit lines run whatever the index rebuild gave, then its error
/// comes back (a rebuild failure must not hide a durable change).
pub(super) fn after_iam_write(
    rebuild_result: Result<(), AdminError>,
    sync: impl FnOnce(),
    audit: impl FnOnce(),
) -> Result<(), AdminError> {
    sync();
    audit();
    rebuild_result
}

/// THE tail of every key rotation (the edit and `rotate-keys` share it): the
/// old identity's live sessions die (the revoke push carries the DB, so no
/// separate sync trigger) and the audit lines are written, also when the
/// rebuild failed: the rotation is already durable. A caller that rotated
/// its own keys gets a new session of the new keys (the `Set-Cookie` value).
async fn finish_key_rotation(
    state: &Arc<AdminState>,
    caller: Caller<'_>,
    rebuild_result: Result<(), AdminError>,
    rotated: &IamUser,
    old_access_key_id: &str,
    audit: impl FnOnce(),
) -> Result<Option<String>, AdminError> {
    // Read before the revocation, which ends this session.
    let own = caller
        .session
        .filter(|s| s.signs_in_with(old_access_key_id));
    revoke_rotated_identity(state, old_access_key_id).await;
    after_iam_write(rebuild_result, || (), audit)?;
    Ok(match own {
        Some(session) => {
            super::auth::reissue_after_own_rotation(state, session, caller.headers, rotated).await
        }
        None => None,
    })
}

/// The keys of a user edit that rotates them.
#[derive(Debug, PartialEq, Eq)]
struct KeyRotation {
    access_key_id: String,
    secret_access_key: String,
    old_access_key_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetUsersEnabledRequest {
    /// Each user with the version that the client read.
    pub users: Vec<RowRef>,
    pub enabled: bool,
}

/// PATCH /api/admin/users — enable or disable many users at once: ONE
/// transaction, ONE index rebuild, ONE sync push, one audit line per user
/// that changed. 409 `stale_version` when a row changed after the client read
/// it (nothing is written), and for the caller's own user and the last enabled admin.
pub async fn set_users_enabled(
    State(state): State<Arc<AdminState>>,
    session: Option<axum::Extension<super::auth::AdminSessionCheck>>,
    SessionWriter(actor): SessionWriter,
    headers: HeaderMap,
    AdminJson(body): AdminJson<SetUsersEnabledRequest>,
) -> Result<Json<serde_json::Value>, AdminError> {
    let db = state
        .config_db
        .as_ref()
        .ok_or_else(AdminError::no_config_db)?;
    let db = db.lock().await;
    let users = db.load_users()?;
    let groups = db.load_groups()?;
    let checked = check_batch(&body.users, &users, |u| u.name.clone()).map_err(|r| {
        r.into_error(
            || AdminError::gone(crate::admin_entity::AdminEntity::User),
            "users",
        )
    })?;
    let ids: Vec<i64> = body.users.iter().map(|r| r.id).collect();
    let caller = caller_user_id(session.as_deref(), &users);
    let changed = plan_bulk_enable(&users, &groups, &ids, body.enabled, caller)?;
    if changed.is_empty() {
        return Ok(Json(
            serde_json::json!({ "changed": changed, "users": Vec::<RowRef>::new() }),
        ));
    }
    let mut rows: Vec<CheckedRow<IamUser>> = Vec::with_capacity(changed.len());
    for row in checked {
        if changed.contains(&row.id()) && !rows.iter().any(|r| r.id() == row.id()) {
            rows.push(row);
        }
    }
    db.iam_write(&actor, |tx| tx.set_users_enabled(&rows, body.enabled))?;
    // The new versions, so the client can send the inverse; a failed read only leaves them out.
    let refs = db
        .load_users()
        .map(|after| row_refs(&after, &changed))
        .inspect_err(|e| tracing::warn!("Failed to read the users after a batch enable: {e}"))
        .unwrap_or_default();
    let rebuild_result = rebuild_iam_index(&db, &state.iam_state);
    drop(db);
    let action = if body.enabled {
        "enable_user"
    } else {
        "disable_user"
    };
    after_iam_write(
        rebuild_result,
        || trigger_config_sync(&state),
        || {
            for user in users.iter().filter(|u| changed.contains(&u.id)) {
                audit_log(action, "admin", &user.name, &headers);
            }
        },
    )?;
    tracing::info!("IAM users {:?} set enabled={}", changed, body.enabled);
    Ok(Json(
        serde_json::json!({ "changed": changed, "users": refs }),
    ))
}

/// The IAM user the admin session signs in as; `None` for the bootstrap password.
fn caller_user_id(
    session: Option<&super::auth::AdminSessionCheck>,
    users: &[IamUser],
) -> Option<i64> {
    // The gate resolved the session's reference against the published index for this request.
    let id = match session.and_then(|s| s.auth_method())? {
        method @ (AuthMethod::IamLoginAs { .. } | AuthMethod::External { .. }) => method.user_id(),
        _ => None,
    }?;
    users.iter().any(|u| u.id == id).then_some(id)
}

/// THE refusal of an action on the user that the session signs in as (disable, delete).
fn own_identity_error(verb: &str, name: &str) -> AdminError {
    AdminError::coded(
        "own_identity",
        StatusCode::CONFLICT,
        format!("You cannot {verb} {name}: you are signed in as this user"),
    )
}

/// Why a batch enable/disable is refused; nothing is applied.
#[derive(Debug, PartialEq, Eq)]
enum BulkEnableRefusal {
    Empty,
    Unknown(i64),
    OwnIdentity(String),
    LastAdmin,
    NeedsSecret(String),
}

impl From<BulkEnableRefusal> for AdminError {
    fn from(r: BulkEnableRefusal) -> Self {
        match r {
            BulkEnableRefusal::Empty => AdminError::invalid("users cannot be empty"),
            BulkEnableRefusal::Unknown(_) => {
                AdminError::gone(crate::admin_entity::AdminEntity::User)
            }
            BulkEnableRefusal::OwnIdentity(name) => own_identity_error("disable", &name),
            BulkEnableRefusal::NeedsSecret(name) => AdminError::coded(
                "needs_new_secret",
                StatusCode::BAD_REQUEST,
                format!(
                    "{name} has no usable secret access key. Set a new secret, then enable the user"
                ),
            ),
            BulkEnableRefusal::LastAdmin => AdminError::coded(
                "last_admin",
                StatusCode::CONFLICT,
                "You cannot disable the last enabled admin: nobody could then administer the proxy",
            ),
        }
    }
}

/// Pure: a user with no usable secret (an import of env-sourced keys)
/// is enabled only with a new secret.
fn check_may_enable(user: &IamUser) -> Result<(), AdminError> {
    match iam::secret::check(&user.secret_access_key) {
        Ok(()) => Ok(()),
        Err(_) => Err(AdminError::coded(
            "needs_new_secret",
            StatusCode::BAD_REQUEST,
            format!(
                "{} has no usable secret access key. Set a new secret, then enable the user",
                user.name
            ),
        )),
    }
}

/// Pure: the ids, sorted and once each, whose `enabled` state the batch
/// changes. Disabling refuses the caller's own user and the last enabled
/// user who can be an admin for some request (own or group rules).
fn plan_bulk_enable(
    users: &[IamUser],
    groups: &[iam::Group],
    ids: &[i64],
    enabled: bool,
    caller: Option<i64>,
) -> Result<Vec<i64>, BulkEnableRefusal> {
    if ids.is_empty() {
        return Err(BulkEnableRefusal::Empty);
    }
    let find = |id: i64| users.iter().find(|u| u.id == id);
    let mut changed = Vec::new();
    for &id in ids {
        let user = find(id).ok_or(BulkEnableRefusal::Unknown(id))?;
        if user.enabled != enabled && !changed.contains(&id) {
            changed.push(id);
        }
    }
    changed.sort_unstable();
    if enabled {
        if let Some(user) = changed
            .iter()
            .filter_map(|&id| find(id))
            .find(|u| !iam::secret::is_usable(&u.secret_access_key))
        {
            return Err(BulkEnableRefusal::NeedsSecret(user.name.clone()));
        }
        return Ok(changed);
    }
    if let Some(me) = caller.filter(|me| changed.contains(me)).and_then(find) {
        return Err(BulkEnableRefusal::OwnIdentity(me.name.clone()));
    }
    // The effective rules as the live index builds them (groups merged,
    // templates expanded; an invalid template leaves no rule).
    let index = IamIndex::from_users_and_groups(users.to_vec(), groups.to_vec());
    let is_admin = |u: &IamUser| {
        index
            .get(&u.access_key_id)
            .is_some_and(|e| iam::permissions::may_be_admin(&e.permissions))
    };
    let admins = || users.iter().filter(|u| u.enabled && is_admin(u));
    if admins().count() > 0 && admins().all(|u| changed.contains(&u.id)) {
        return Err(BulkEnableRefusal::LastAdmin);
    }
    Ok(changed)
}

/// Pure but for the random secret: does this edit rotate the keys, and to
/// what? It does when a secret is given, or an access key id that differs
/// from the current one. A missing secret is generated, as `rotate-keys`
/// does; the access key id keeps its current value when only a secret comes,
/// except a stand-in key, which a generated one replaces.
/// 400 for an access key id of an unusable format.
fn plan_key_rotation(
    current_access_key_id: &str,
    access_key_id: Option<&str>,
    secret_access_key: Option<&str>,
) -> Result<Option<KeyRotation>, AdminError> {
    let changes_key = access_key_id.is_some_and(|k| k != current_access_key_id);
    if !changes_key && secret_access_key.is_none() {
        return Ok(None);
    }
    let new_key = replace_stand_in(
        current_access_key_id,
        access_key_id.unwrap_or(current_access_key_id),
    );
    let secret = secret_access_key
        .map(str::to_string)
        .unwrap_or_else(iam::generate_secret_access_key);
    check_new_keys(&new_key, &secret, Some(current_access_key_id))?;
    Ok(Some(KeyRotation {
        access_key_id: new_key,
        secret_access_key: secret,
        old_access_key_id: current_access_key_id.to_string(),
    }))
}

/// THE key rule of every rotation: a stand-in key signs nothing, so a rotation that keeps it gets a generated access key id.
fn replace_stand_in(current_access_key_id: &str, new_key: &str) -> String {
    if new_key == current_access_key_id && iam::keygen::is_stand_in_key(new_key) {
        iam::generate_access_key_id()
    } else {
        new_key.to_string()
    }
}

/// The keys of `POST /users/:id/rotate-keys`: a part that the request leaves out is generated.
fn plan_rotate_keys(
    current_access_key_id: &str,
    req: Option<&RotateKeysRequest>,
) -> Result<KeyRotation, AdminError> {
    let asked = req.and_then(|r| r.access_key_id.as_deref());
    let new_key = match asked {
        Some(k) => replace_stand_in(current_access_key_id, k),
        None => iam::generate_access_key_id(),
    };
    let secret = req
        .and_then(|r| r.secret_access_key.clone())
        .unwrap_or_else(iam::generate_secret_access_key);
    check_new_keys(&new_key, &secret, Some(current_access_key_id))?;
    Ok(KeyRotation {
        access_key_id: new_key,
        secret_access_key: secret,
        old_access_key_id: current_access_key_id.to_string(),
    })
}

/// THE rule for keys that an admin write stores (create, rotate, edit): a
/// usable access key id, long enough when it differs from `current` (the
/// user's stored id, `None` on create), and a secret that
/// [`iam::secret::check_new`] allows. 400 before anything is written.
fn check_new_keys(
    access_key_id: &str,
    secret_access_key: &str,
    current: Option<&str>,
) -> Result<(), AdminError> {
    check_access_key_id(access_key_id)?;
    if current != Some(access_key_id) && !iam::keygen::access_key_id_is_valid_new(access_key_id) {
        return Err(AdminError::invalid(NEW_ACCESS_KEY_ID_RULE));
    }
    iam::secret::check_new(secret_access_key).map_err(AdminError::invalid)
}

/// Rotating a key does NOT invalidate already-minted session cookies:
/// revoke the old identity everywhere (the helper re-locks the DB itself).
async fn revoke_rotated_identity(state: &Arc<AdminState>, old_access_key: &str) {
    let outcome = super::sessions::revoke_identities_everywhere(
        state,
        std::slice::from_ref(&old_access_key.to_string()),
    )
    .await;
    if outcome.revoked_local > 0 {
        tracing::info!(
            "Revoked {} live session(s) of rotated key {}",
            outcome.revoked_local,
            old_access_key
        );
    }
}

/// DELETE /api/admin/users/:id — delete a user.
pub async fn delete_user(
    State(state): State<Arc<AdminState>>,
    session: Option<axum::Extension<super::auth::AdminSessionCheck>>,
    SessionWriter(actor): SessionWriter,
    AdminPath(user_id): AdminPath<i64>,
    headers: HeaderMap,
    sent: RowPrecondition,
    named: Option<VersionedJson<UserDependants>>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let named = named.map(|b| b.0);
    let req = DeleteUserRequest {
        sent: &sent,
        named: named.as_ref(),
    };
    match delete_user_inner(&state, session.as_deref(), &actor, user_id, &headers, req).await {
        Ok(status) => status.into_response(),
        Err(DeleteRefusal::Removal(e)) => removal_refusal(e).into_response(),
        Err(DeleteRefusal::Other(e)) => e.into_response(),
    }
}

/// The preconditions of a user delete: the row version and the rows it takes with it.
struct DeleteUserRequest<'a> {
    sent: &'a RowPrecondition,
    named: Option<&'a UserDependants>,
}

enum DeleteRefusal {
    /// The delete would leave no credential: a `{"error"}` body names why.
    Removal(iam::RemovalRefusal),
    Other(AdminError),
}

/// The answer to a refused IAM user removal: 409, with `open_access` when a confirmation lifts it.
pub(super) fn removal_refusal(e: iam::RemovalRefusal) -> AdminError {
    match e {
        iam::RemovalRefusal::Lockout(l) => AdminError::conflict(l.to_string()),
        iam::RemovalRefusal::OpensAccess => {
            let change = crate::config::OpenAccessChange::users_removed();
            AdminError::confirmable(change.message(), &[], None, Some(&change))
        }
    }
}

impl<E: Into<AdminError>> From<E> for DeleteRefusal {
    fn from(e: E) -> Self {
        DeleteRefusal::Other(e.into())
    }
}

async fn delete_user_inner(
    state: &Arc<AdminState>,
    session: Option<&super::auth::AdminSessionCheck>,
    actor: &WriteActor,
    user_id: i64,
    headers: &HeaderMap,
    req: DeleteUserRequest<'_>,
) -> Result<StatusCode, DeleteRefusal> {
    let db = state
        .config_db
        .as_ref()
        .ok_or_else(AdminError::no_config_db)?;
    let db = db.lock().await;

    let (row, _) = check_delete::<IamUser>(req.sent, req.named, &db, user_id)?;

    // A14: under the DB lock, so a concurrent delete or config change sees
    // this one. Deleting a missing id changes nothing (the delete answers 404).
    let users_now = db.load_users()?;
    // The user that this session signs in as stays: the delete would end the session.
    if caller_user_id(session, &users_now) == Some(user_id) {
        let name = users_now
            .iter()
            .find(|u| u.id == user_id)
            .map(|u| u.name.as_str())
            .unwrap_or_default();
        return Err(DeleteRefusal::Other(own_identity_error("delete", name)));
    }
    if users_now.iter().any(|u| u.id == user_id) {
        let when_empty = state.iam_state.load().when_empty();
        let after = users_now.iter().filter(|u| u.id != user_id);
        iam::check_user_removal(
            iam::AuthSurface::of_users(&users_now, &when_empty),
            iam::AuthSurface::of_users(after, &when_empty),
            crate::config::opening_confirmed(Some(headers)),
        )
        .map_err(DeleteRefusal::Removal)?;
    }

    // Capture every revocation identity BEFORE the rows disappear: the access
    // key and the user's sign-in sessions (`ext:<uid>`, see AuthMethod).
    let identities = revocation_identities_for_user(&db, user_id);
    let target = super::named_target(
        db.load_users()
            .ok()
            .and_then(|us| us.into_iter().find(|u| u.id == user_id))
            .map(|u| u.name)
            .as_deref(),
        user_id,
    );

    db.iam_write(actor, |tx| tx.delete_user(&row))
        .inspect_err(|e| {
            tracing::warn!("Failed to delete user {}: {}", user_id, e);
        })?;
    let remaining = db.load_users().map(|u| u.len()).unwrap_or(0);

    // Rebuild AFTER capturing the result — the revocation below must run even
    // when the rebuild errs (a deleted user's sessions dying is the invariant).
    let rebuild_result = rebuild_iam_index(&db, &state.iam_state);
    drop(db);
    // No separate trigger_config_sync: revoke_identities_everywhere pushes the
    // same DB file (a second concurrent push just self-inflicts CAS churn).
    let outcome = super::sessions::revoke_identities_everywhere(state, &identities).await;
    if outcome.revoked_local > 0 {
        tracing::info!(
            "Revoked {} live session(s) of deleted user {}",
            outcome.revoked_local,
            user_id
        );
    }
    after_iam_write(
        rebuild_result,
        || (),
        || audit_log("delete_user", "admin", &target, headers),
    )?;

    tracing::info!(
        "IAM user {} deleted ({} users remaining)",
        user_id,
        remaining
    );
    Ok(StatusCode::NO_CONTENT)
}

/// All identities `revoke_identities_everywhere` should target when `user_id`
/// is deleted: its access_key_id and `ext:<uid>` (its sign-in sessions) when
/// it can sign in: a user that a sign-in created, or any user with a link.
fn revocation_identities_for_user(db: &crate::config_db::ConfigDb, user_id: i64) -> Vec<String> {
    let mut identities = Vec::new();
    let Ok(row) = db.get_user_by_id(user_id) else {
        return identities;
    };
    // A failed link read counts as a link: the revocation fails closed.
    let signs_in = row.auth_source == "external"
        || db
            .get_external_identities_for_user(user_id)
            .map_or(true, |links| !links.is_empty());
    identities.push(row.access_key_id);
    if signs_in {
        if let Some(uid) = db
            .uids_by_id("users")
            .ok()
            .and_then(|m| m.get(&user_id).cloned())
        {
            identities.push(crate::session::external_revocation_identity(&uid));
        }
    }
    identities
}

/// POST /api/admin/users/:id/rotate-keys — set or regenerate access keys.
/// If access_key_id or secret_access_key are provided, uses those values.
/// Otherwise auto-generates new ones.
pub async fn rotate_user_keys(
    State(state): State<Arc<AdminState>>,
    AdminPath(user_id): AdminPath<i64>,
    session: Option<axum::Extension<super::auth::AdminSessionCheck>>,
    SessionWriter(actor): SessionWriter,
    headers: HeaderMap,
    sent: RowPrecondition,
    body: Option<VersionedJson<RotateKeysRequest>>,
) -> Result<axum::response::Response, AdminError> {
    let db = state
        .config_db
        .as_ref()
        .ok_or_else(AdminError::no_config_db)?;
    let db = db.lock().await;

    // Capture the OLD key before rotation: sessions minted with it must die.
    let current = db.get_user_by_id(user_id)?;
    let KeyRotation {
        access_key_id: new_access_key,
        secret_access_key: new_secret_key,
        old_access_key_id: old_access_key,
    } = plan_rotate_keys(&current.access_key_id, body.as_ref().map(|b| &b.0))?;
    let row = check_if_match(&sent, &current)?;

    // The same write as a user edit that rotates the keys.
    let actor = actor.after_key_change(&old_access_key, &new_access_key);
    let user = db
        .iam_write(&actor, |tx| {
            tx.update_user_with_keys(
                &row,
                None,
                None,
                None,
                Some((&new_access_key, &new_secret_key)),
            )
        })
        .inspect_err(|e| {
            tracing::warn!("Failed to rotate keys for user {}: {}", user_id, e);
        })?;

    // Rebuild AFTER capturing the result: the old-key revocation must run
    // even when the rebuild errs (the rotation is already durable).
    let rebuild_result = rebuild_iam_index(&db, &state.iam_state);
    drop(db);
    let audit = || audit_log("rotate_keys", "admin", &user.name, &headers);
    let caller = Caller {
        session: session.as_deref(),
        headers: &headers,
    };
    let cookie = finish_key_rotation(
        &state,
        caller,
        rebuild_result,
        &user,
        &old_access_key,
        audit,
    )
    .await?;

    tracing::info!(
        "IAM user '{}' keys rotated (new: {})",
        user.name,
        user.access_key_id
    );
    // Return full user including new secret (shown only once)
    Ok(rotated_keys_response(user, cookie))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::admin::row_version::CheckedDelete;
    use arc_swap::ArcSwap;

    #[test]
    fn a_user_edit_rotates_keys_only_when_they_change() {
        let plan = |ak: Option<&str>, sk: Option<&str>| plan_key_rotation("CURRENTKEY01", ak, sk);
        // Nothing about the keys, or the unchanged access key alone: no rotation.
        assert_eq!(plan(None, None).unwrap(), None);
        assert_eq!(plan(Some("CURRENTKEY01"), None).unwrap(), None);
        // A new access key alone: the secret is generated.
        let r = plan(Some("NEWKEY0000000001"), None).unwrap().unwrap();
        assert_eq!(r.access_key_id, "NEWKEY0000000001");
        assert_eq!(r.old_access_key_id, "CURRENTKEY01");
        assert!(!r.secret_access_key.is_empty());
        // A secret alone keeps the access key id.
        let r = plan(None, Some("given-secret-0001")).unwrap().unwrap();
        assert_eq!(
            (r.access_key_id.as_str(), r.secret_access_key.as_str()),
            ("CURRENTKEY01", "given-secret-0001")
        );
        // Both.
        let r = plan(Some("NEWKEY0000000001"), Some("given-secret-0001"))
            .unwrap()
            .unwrap();
        assert_eq!(
            (r.access_key_id.as_str(), r.secret_access_key.as_str()),
            ("NEWKEY0000000001", "given-secret-0001")
        );
        // A new access key id shorter than 16 characters is a 400; the
        // stored short one stays usable with a new secret (above).
        assert!(plan(Some("NEWKEY000000001"), None).is_err());
        // An unusable access key id is a 400, before anything is written.
        for bad in ["", "HAS SPACE", "AKé"] {
            assert!(plan(Some(bad), Some("s")).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_rotation_replaces_a_stand_in_key() {
        let stand_in = "DISABLED-DUPLICATE-0123456789abcdef";
        for ak in [None, Some(stand_in)] {
            let r = plan_key_rotation(stand_in, ak, Some("given-secret-0001"))
                .unwrap()
                .unwrap();
            assert!(!iam::keygen::is_stand_in_key(&r.access_key_id), "{ak:?}");
            assert!(iam::keygen::access_key_id_is_valid_new(&r.access_key_id));
            assert_eq!(r.old_access_key_id, stand_in);
        }
        // No key part: no rotation, the stand-in stays until an admin rotates.
        assert_eq!(plan_key_rotation(stand_in, None, None).unwrap(), None);
    }

    #[test]
    fn rotate_keys_replaces_a_stand_in_key_also_when_the_request_names_it() {
        let stand_in = "DISABLED-DUPLICATE-0123456789abcdef";
        let req = |ak: Option<&str>, sk: Option<&str>| RotateKeysRequest {
            access_key_id: ak.map(str::to_string),
            secret_access_key: sk.map(str::to_string),
        };
        for body in [
            None,
            Some(req(None, None)),
            Some(req(Some(stand_in), None)),
            Some(req(Some(stand_in), Some("given-secret-0001"))),
        ] {
            let r = plan_rotate_keys(stand_in, body.as_ref()).unwrap();
            assert!(
                !iam::keygen::is_stand_in_key(&r.access_key_id),
                "{:?}",
                body.as_ref().map(|b| &b.access_key_id)
            );
            assert!(iam::keygen::access_key_id_is_valid_new(&r.access_key_id));
            assert_eq!(r.old_access_key_id, stand_in);
        }
        // A normal key named by the request stays; a key left out is generated.
        let r = plan_rotate_keys("CURRENTKEY01", Some(&req(Some("CURRENTKEY01"), None))).unwrap();
        assert_eq!(r.access_key_id, "CURRENTKEY01");
        let r = plan_rotate_keys("CURRENTKEY01", None).unwrap();
        assert_ne!(r.access_key_id, "CURRENTKEY01");
    }

    fn perm(effect: &str, actions: &[&str], resources: &[&str], ip: Option<&str>) -> Permission {
        Permission {
            id: 0,
            effect: effect.into(),
            actions: actions.iter().map(|s| s.to_string()).collect(),
            resources: resources.iter().map(|s| s.to_string()).collect(),
            conditions: ip.map(|ip| serde_json::json!({ "IpAddress": { "aws:SourceIp": ip } })),
        }
    }

    fn user(id: i64, enabled: bool, permissions: Vec<Permission>, group_ids: Vec<i64>) -> IamUser {
        IamUser {
            id,
            name: format!("u{id}"),
            access_key_id: format!("AK{id}"),
            secret_access_key: format!("u{id}-secret"),
            enabled,
            created_at: String::new(),
            permissions,
            group_ids,
            auth_source: "local".into(),
            iam_policies: Vec::new(),
            mapped: Default::default(),
        }
    }

    /// A committed IAM write is synced and audited also when the index
    /// rebuild fails; the error comes back after (#213).
    #[test]
    fn a_failed_rebuild_still_syncs_and_audits_the_committed_write() {
        let (mut synced, mut audited) = (false, false);
        let r = after_iam_write(
            Err(AdminError::internal("rebuild failed")),
            || synced = true,
            || audited = true,
        );
        assert!(r.is_err());
        assert!(synced && audited);
        let (mut synced, mut audited) = (false, false);
        assert!(after_iam_write(Ok(()), || synced = true, || audited = true).is_ok());
        assert!(synced && audited);
    }

    /// The batch enable/disable decision (#213): which users change, and the
    /// two refusals that keep someone able to administer the proxy.
    #[test]
    fn bulk_enable_truth_table() {
        let admin = || vec![perm("Allow", &["*"], &["*"], None)];
        let reader = || vec![perm("Allow", &["read"], &["b/*"], None)];
        let admins_group = crate::iam::Group {
            id: 9,
            name: "admins".into(),
            description: String::new(),
            permissions: admin(),
            member_ids: vec![4],
            created_at: String::new(),
        };
        let users = vec![
            user(1, true, admin(), vec![]),
            user(2, true, reader(), vec![]),
            user(3, false, reader(), vec![]),
            user(4, true, vec![], vec![9]),
        ];
        let groups = vec![admins_group];
        let plan = |ids: &[i64], enabled: bool, caller: Option<i64>| {
            plan_bulk_enable(&users, &groups, ids, enabled, caller)
        };

        // Only the users whose state changes, sorted, once each.
        assert_eq!(plan(&[3, 2, 2], false, None), Ok(vec![2]));
        assert_eq!(plan(&[3, 2], true, None), Ok(vec![3]));
        assert_eq!(plan(&[2], true, None), Ok(vec![]));
        // One admin left (the group admin): disabling the other is fine.
        assert_eq!(plan(&[1, 2], false, None), Ok(vec![1, 2]));
        // The caller's own identity, and the last enabled admin: 409.
        assert_eq!(
            plan(&[2, 1], false, Some(1)),
            Err(BulkEnableRefusal::OwnIdentity("u1".into()))
        );
        assert_eq!(
            plan(&[1, 4], false, None),
            Err(BulkEnableRefusal::LastAdmin)
        );
        // Enabling is never refused, also for the caller.
        assert_eq!(plan(&[1], true, Some(1)), Ok(vec![]));
        // An empty list and an unknown id: 400 and 404.
        assert_eq!(plan(&[], false, None), Err(BulkEnableRefusal::Empty));
        assert_eq!(
            plan(&[2, 77], false, None),
            Err(BulkEnableRefusal::Unknown(77))
        );

        // An admin rule with an IP condition is still an admin rule.
        let ip_admin = vec![
            user(
                1,
                true,
                vec![perm("Allow", &["*"], &["*"], Some("10.0.0.0/8"))],
                vec![],
            ),
            user(2, true, reader(), vec![]),
        ];
        assert_eq!(
            plan_bulk_enable(&ip_admin, &[], &[1], false, None),
            Err(BulkEnableRefusal::LastAdmin)
        );
        // An admin-shaped Deny takes the admin away.
        let denied = vec![
            user(1, true, admin(), vec![]),
            user(
                2,
                true,
                vec![
                    perm("Allow", &["*"], &["*"], None),
                    perm("Deny", &["admin"], &["*"], None),
                ],
                vec![],
            ),
        ];
        assert_eq!(
            plan_bulk_enable(&denied, &[], &[1], false, None),
            Err(BulkEnableRefusal::LastAdmin)
        );
        // An admin rule whose condition never holds (a key the request has not)
        // makes no admin; nor does any rule of a user whose templates are invalid.
        let never = Permission {
            conditions: Some(serde_json::json!({ "StringEquals": { "aws:username": "x" } })),
            ..perm("Allow", &["*"], &["*"], None)
        };
        let dead = vec![
            user(1, true, admin(), vec![]),
            user(2, true, vec![never], vec![]),
            user(
                3,
                true,
                vec![
                    perm("Allow", &["*"], &["*"], None),
                    perm("Allow", &["read"], &["b/${bogus}"], None),
                ],
                vec![],
            ),
        ];
        assert_eq!(
            plan_bulk_enable(&dead, &[], &[1], false, None),
            Err(BulkEnableRefusal::LastAdmin)
        );
        // A NotIpAddress admin rule holds for some address: an admin.
        let not_ip = vec![
            user(1, true, admin(), vec![]),
            user(
                2,
                true,
                vec![Permission {
                    conditions: Some(
                        serde_json::json!({ "NotIpAddress": { "aws:SourceIp": "10.0.0.0/8" } }),
                    ),
                    ..perm("Allow", &["*"], &["*"], None)
                }],
                vec![],
            ),
        ];
        assert_eq!(
            plan_bulk_enable(&not_ip, &[], &[1], false, None),
            Ok(vec![1])
        );
        // With no admin at all (bootstrap password only), nothing is the last admin.
        let none = vec![user(2, true, reader(), vec![])];
        assert_eq!(plan_bulk_enable(&none, &[], &[2], false, None), Ok(vec![2]));
    }

    /// A batch enable of a user with no usable secret is refused, naming it;
    /// disabling it is not.
    #[test]
    fn a_user_without_a_usable_secret_is_not_enabled_by_a_batch() {
        let mut blank = user(3, false, vec![], vec![]);
        blank.secret_access_key = String::new();
        let users = vec![user(2, false, vec![], vec![]), blank];
        assert_eq!(
            plan_bulk_enable(&users, &[], &[2, 3], true, None),
            Err(BulkEnableRefusal::NeedsSecret("u3".into()))
        );
        assert_eq!(plan_bulk_enable(&users, &[], &[2], true, None), Ok(vec![2]));
    }

    #[test]
    fn user_name_rule_truth_table() {
        for ok in [
            "ci-uploader",
            "backup-bot",
            "dana",
            "dana@example.com",
            "a+b=c,d.e_f-g",
            "X",
            &"a".repeat(64),
        ] {
            assert_eq!(user_name_error(ok), None, "{ok:?} is valid");
        }
        let cases: [(&str, &str); 9] = [
            ("", "user name cannot be blank"),
            ("   ", "user name cannot be blank"),
            ("$x", "user name cannot start with '$'"),
            ("bad name with spaces!!", "user name can contain only"),
            ("tab\there", "user name can contain only"),
            ("slash/name", "user name can contain only"),
            ("ünïcode", "user name can contain only"),
            ("..", "user name cannot be '.' or '..'"),
            (&"a".repeat(65), "user name is longer than 64 characters"),
        ];
        for (bad, want) in cases {
            let got = user_name_error(bad).unwrap_or_else(|| panic!("{bad:?} must be refused"));
            assert!(got.starts_with(want), "{bad:?}: {got}");
        }
        assert_eq!(
            user_name_error(".").as_deref(),
            Some("user name cannot be '.' or '..'")
        );
        assert_eq!(
            group_name_error("qa group with spaces!").as_deref(),
            Some("group name can contain only letters, digits and these characters: - _ . , + = @")
        );
        for ok in ["Engineering", "admins", "backup-group", "home-readers"] {
            assert_eq!(group_name_error(ok), None, "{ok:?} is a valid group name");
        }
    }

    proptest::proptest! {
        /// Whatever the rule accepts is non-blank ASCII of at most 64 chars
        /// from the allowed set; the clone-name generator always passes it.
        #[test]
        fn user_name_rule_and_copy_names_agree(name in "\\PC{0,80}") {
            if user_name_error(&name).is_none() {
                proptest::prop_assert!(!name.is_empty() && name.len() <= USER_NAME_MAX_LEN);
                proptest::prop_assert!(name.chars().all(is_user_name_char));
            }
            let copy = next_iam_copy_name("user", &name, [format!("{name}-copy")]);
            proptest::prop_assert_eq!(user_name_error(&copy), None, "{:?} -> {:?}", name, copy);
        }
    }

    #[test]
    fn copy_names_skip_taken_ones_and_fix_old_names() {
        assert_eq!(next_iam_copy_name("user", "dana", Vec::new()), "dana-copy");
        assert_eq!(
            next_iam_copy_name(
                "user",
                "dana",
                vec!["dana-copy".into(), "dana-copy2".into()]
            ),
            "dana-copy3"
        );
        assert_eq!(
            next_iam_copy_name("user", "Jane Doe", Vec::new()),
            "Jane-Doe-copy"
        );
        assert_eq!(next_iam_copy_name("user", "!!", Vec::new()), "user-copy");
        assert_eq!(
            next_iam_copy_name("user", &"a".repeat(64), Vec::new()).len(),
            64
        );
    }

    fn legacy_state() -> SharedIamState {
        Arc::new(ArcSwap::from_pointee(IamState::Legacy(iam::AuthConfig {
            access_key_id: "AKBOOT".into(),
            secret_access_key: "boot-secret".into(),
        })))
    }

    /// A local user that holds a sign-in link loses its sign-in sessions with
    /// the delete, as a user that a sign-in created does.
    #[test]
    fn a_deleted_local_user_with_a_link_revokes_its_sign_in_sessions() {
        let db = ConfigDb::in_memory("test-pass").unwrap();
        let dana = db
            .test_iam()
            .create_user("dana", "AKDANA0000000001", "dana-secret", true, &[])
            .unwrap();
        let okta = db
            .test_iam()
            .create_auth_provider(
                &crate::config_db::auth_providers::CreateAuthProviderRequest {
                    name: "okta".parse().unwrap(),
                    provider_type: "oidc".into(),
                    enabled: true,
                    priority: 0,
                    display_name: None,
                    client_id: Some("cid".into()),
                    client_secret: None,
                    issuer_url: Some("https://idp.example".into()),
                    scopes: "openid".into(),
                    extra_config: None,
                },
            )
            .unwrap();
        db.create_external_identity(dana.id, okta.id, "sub-d", None, None, None, true)
            .unwrap();
        let uid = db.uids_by_id("users").unwrap()[&dana.id].clone();
        let ids = revocation_identities_for_user(&db, dana.id);
        assert!(
            ids.contains(&crate::session::external_revocation_identity(&uid)),
            "{ids:?}"
        );
        assert!(ids.contains(&"AKDANA0000000001".to_string()), "{ids:?}");
    }

    /// Deleting the last IAM user must fall back to the YAML bootstrap
    /// credential, never to open access (S10).
    #[test]
    fn last_user_delete_falls_back_to_bootstrap_not_open() {
        let db = ConfigDb::in_memory("test-pass").unwrap();
        let state = legacy_state();
        db.test_iam()
            .create_user("alice", "AKALICE", "alice-secret", true, &[])
            .unwrap();
        rebuild_iam_index(&db, &state).unwrap();
        assert!(matches!(&**state.load(), IamState::Iam(_)));

        for u in db.load_users().unwrap() {
            db.test_iam()
                .delete_user(&CheckedDelete::for_tests(u.id))
                .unwrap();
        }
        rebuild_iam_index(&db, &state).unwrap();
        match &**state.load() {
            IamState::Legacy(auth) => assert_eq!(auth.access_key_id, "AKBOOT"),
            IamState::Disabled => panic!("empty IAM DB opened access"),
            IamState::Iam(_) => panic!("expected bootstrap fallback"),
        }
    }

    /// B007: the bootstrap pair removed while IAM is active (DELETE
    /// /config/bootstrap-credentials), then the last user deleted: S3
    /// authentication must stay on.
    #[test]
    fn last_user_delete_after_bootstrap_removal_does_not_open_access() {
        let db = ConfigDb::in_memory("test-pass").unwrap();
        let state = legacy_state();
        db.test_iam()
            .create_user("alice", "AKALICE", "alice-secret", true, &[])
            .unwrap();
        rebuild_iam_index(&db, &state).unwrap();
        assert!(
            matches!(&**state.load(), IamState::Iam(_)),
            "expected IAM mode"
        );
        let next = state
            .load()
            .with_when_empty(iam::EmptyIamOutcome::DenyAll)
            .expect("the pair was the outcome");
        state.store(Arc::new(next));

        for u in db.load_users().unwrap() {
            db.test_iam()
                .delete_user(&CheckedDelete::for_tests(u.id))
                .unwrap();
        }
        rebuild_iam_index(&db, &state).unwrap();
        assert!(
            !matches!(&**state.load(), IamState::Disabled),
            "deleting the last user opened access"
        );
    }

    /// IAM mode entered from open access (explicit `authentication: none`):
    /// an empty DB returns to open access.
    #[test]
    fn last_user_delete_without_bootstrap_stays_open() {
        let db = ConfigDb::in_memory("test-pass").unwrap();
        let state: SharedIamState = Arc::new(ArcSwap::from_pointee(IamState::Disabled));
        db.test_iam()
            .create_user("alice", "AKALICE", "alice-secret", true, &[])
            .unwrap();
        rebuild_iam_index(&db, &state).unwrap();
        for u in db.load_users().unwrap() {
            db.test_iam()
                .delete_user(&CheckedDelete::for_tests(u.id))
                .unwrap();
        }
        rebuild_iam_index(&db, &state).unwrap();
        assert!(matches!(&**state.load(), IamState::Disabled));
    }
}
