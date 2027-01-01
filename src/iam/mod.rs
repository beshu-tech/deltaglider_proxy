// SPDX-License-Identifier: BUSL-1.1

//! IAM: local user management with attribute-based access control (ABAC).
//!
//! Users are stored in an encrypted SQLCipher database (see `config_db.rs`).
//! At runtime, users are indexed in a `HashMap<access_key_id, IamUser>` for
//! O(1) lookup during SigV4 authentication.
//!
//! # Module structure
//!
//! - `types` — Data types: `IamUser`, `Group`, `Permission`, `S3Action`, `AuthenticatedUser`
//! - `permissions` — Pure permission evaluation logic (no I/O, no framework)
//! - `middleware` — Axum authorization middleware
//! - `keygen` — Cryptographic key generation
//! - `index` — `IamIndex` for O(1) user lookup and `IamState` enum

pub(crate) mod compiled;
pub mod decision;
pub mod declarative;
pub mod external_auth;
pub mod keygen;
pub(crate) mod listing;
pub mod middleware;
pub mod permissions;
pub mod secret;
pub mod types;
pub mod user_ref;

use arc_swap::ArcSwap;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tracing::warn;

// Re-export everything at crate::iam level for backward compatibility
pub use declarative::{
    diff_iam, duplicate_user_name, export_as_declarative, export_as_declarative_inner,
    preview_declarative_iam, preview_declarative_iam_at_boot, preview_import_refusals,
    reconcile_declarative_iam, reconcile_declarative_iam_at_boot, refused_provider_changes,
    snapshot_from_access, validate_declarative_iam, CurrentIam, DeclarativeAuthProvider,
    DeclarativeExternalIdentity, DeclarativeGroup, DeclarativeIam, DeclarativeMappingRule,
    DeclarativeUser, IamDiff, MappingRulesAction, ReconcileStats,
};
pub use keygen::{generate_access_key_id, generate_secret_access_key};
pub use middleware::authorization_middleware;
pub use permissions::{
    deny_may_hide_keys_under, normalize_permissions, user_can_see_common_prefix,
    user_can_see_listed_key, validate_permissions,
};
pub use secret::{UnusableSecret, UsableSecret};
pub use types::*;

/// Monotonic IAM-index version counter.
///
/// Incremented on every successful [`api::admin::users::rebuild_iam_index`]
/// call (which happens after any IAM mutation: user/group CRUD, OAuth
/// provider changes, mapping-rule edits). Exposed via
/// `iam` of `GET /_/api/admin/versions` so integration tests can wait for a
/// deterministic rebuild barrier instead of blind `sleep(1s)` — the
/// latter is both slow AND flake-prone under CI load.
///
/// One counter per process is correct because each TestServer spawns its
/// own proxy process; there is no cross-process IAM state to reconcile.
///
/// Wraps at 2^64 which is ~600 years at 1M rebuilds/sec — safe enough.
static IAM_VERSION: AtomicU64 = AtomicU64::new(0);

/// Increment the IAM version counter and return the new value.
///
/// Called from `rebuild_iam_index` AFTER the new `IamState` is stored,
/// so observers polling the version see the bump only after the state
/// is visible to subsequent authentications.
pub fn bump_iam_version() -> u64 {
    // SeqCst is overkill for correctness here (we only need monotonic
    // observability, Release+Acquire would do), but the counter ticks
    // infrequently (once per IAM mutation, not per request) so the
    // extra synchronisation cost is irrelevant.
    IAM_VERSION.fetch_add(1, Ordering::SeqCst) + 1
}

/// Read the current IAM version counter.
pub fn current_iam_version() -> u64 {
    IAM_VERSION.load(Ordering::SeqCst)
}

/// What S3 does while no IAM user exists. A pure function of the LIVE
/// config ([`crate::config::Config::empty_iam_outcome`]), carried by the
/// IAM state, so a rebuild with no users (the last user deleted, a peer
/// synced an empty DB) follows the current config, never the state the
/// process started in.
#[derive(Clone, PartialEq, Eq)]
pub enum EmptyIamOutcome {
    /// The bootstrap SigV4 pair signs S3 requests.
    Legacy(AuthConfig),
    /// Open access: explicit `authentication: none`.
    Disabled,
    /// No credential is left: every S3 request is refused.
    DenyAll,
}

impl std::fmt::Debug for EmptyIamOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Legacy(_) => "Legacy(<bootstrap pair>)",
            Self::Disabled => "Disabled",
            Self::DenyAll => "DenyAll",
        })
    }
}

impl EmptyIamOutcome {
    /// THE rule: the pair if one is set, else open access if the operator
    /// asked for it, else refuse everything.
    pub fn from_parts(pair: Option<AuthConfig>, open_access_requested: bool) -> Self {
        match pair {
            Some(pair) => Self::Legacy(pair),
            None if open_access_requested => Self::Disabled,
            None => Self::DenyAll,
        }
    }

    /// The one log text of each outcome.
    pub fn describe(&self) -> &'static str {
        match self {
            Self::Legacy(_) => "the bootstrap SigV4 pair signs S3 requests",
            Self::Disabled => "open access (`authentication: none`)",
            Self::DenyAll => "no credential: every S3 request is refused",
        }
    }
}

/// The credentials S3 has at one moment: the IAM users, and what applies
/// while there are none.
#[derive(Debug, Clone, Copy)]
pub struct AuthSurface<'a> {
    pub users: usize,
    pub when_empty: &'a EmptyIamOutcome,
}

/// The outcome of a user set that is not empty: any user, even a disabled
/// one, puts S3 in IAM mode, where no fallback applies.
static NO_FALLBACK: EmptyIamOutcome = EmptyIamOutcome::DenyAll;

impl<'a> AuthSurface<'a> {
    /// THE surface of a stored user set: only an enabled user whose secret
    /// may sign counts, and `when_empty` applies only while no user exists.
    pub fn of_users<'u>(
        users: impl IntoIterator<Item = &'u IamUser>,
        when_empty: &'a EmptyIamOutcome,
    ) -> Self {
        let (mut any, mut signers) = (false, 0);
        for u in users {
            any = true;
            signers += usize::from(u.enabled && secret::is_usable(&u.secret_access_key));
        }
        Self {
            users: signers,
            when_empty: if any { &NO_FALLBACK } else { when_empty },
        }
    }
}

impl AuthSurface<'_> {
    /// Some request can still authenticate (or open access is on).
    pub fn has_credential(&self) -> bool {
        self.users > 0 || *self.when_empty != EmptyIamOutcome::DenyAll
    }

    /// No user exists and `authentication: none` applies: every request is served with no key.
    pub fn serves_without_key(&self) -> bool {
        self.users == 0 && *self.when_empty == EmptyIamOutcome::Disabled
    }
}

/// An admin change refused because it would leave S3 with no credential.
#[derive(Debug, PartialEq, Eq)]
pub struct Lockout;

impl std::fmt::Display for Lockout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "this change leaves the proxy without authentication: no IAM user, no bootstrap \
             SigV4 pair and no `authentication: none` would remain. Create an IAM user or set \
             a bootstrap pair first",
        )
    }
}

/// THE rule of every admin action that removes credentials (a
/// user delete, a config change, an IAM restore): it may not take S3 from
/// a credential to none. A deny-all state stays reachable only through a
/// peer sync, which cannot be refused.
pub fn check_lockout(before: AuthSurface<'_>, after: AuthSurface<'_>) -> Result<(), Lockout> {
    if before.has_credential() && !after.has_credential() {
        Err(Lockout)
    } else {
        Ok(())
    }
}

/// An admin write that removes IAM users, refused.
#[derive(Debug, PartialEq, Eq)]
pub enum RemovalRefusal {
    /// No credential would remain.
    Lockout(Lockout),
    /// No user would remain while `authentication: none` applies, and the
    /// request did not confirm that every request is then served with no key.
    OpensAccess,
}

/// THE rule of every admin write that removes IAM users (a user delete, a
/// full-IAM import, an IAM restore), decided under the config DB lock of the
/// write: the lockout rule, and no opening of access with no key unless the
/// request confirms it. A peer sync cannot be refused.
pub fn check_user_removal(
    before: AuthSurface<'_>,
    after: AuthSurface<'_>,
    opening_confirmed: bool,
) -> Result<(), RemovalRefusal> {
    check_lockout(before, after).map_err(RemovalRefusal::Lockout)?;
    if !before.serves_without_key() && after.serves_without_key() && !opening_confirmed {
        return Err(RemovalRefusal::OpensAccess);
    }
    Ok(())
}

/// Runtime IAM state — supports legacy single-credential mode and multi-user IAM.
pub enum IamState {
    /// Open access. Only explicit `authentication: none` leads here: every
    /// other path to "no credential" is an empty `Iam` index (deny all).
    Disabled,
    /// Legacy single credential pair (backward compatible with old config).
    Legacy(AuthConfig),
    /// Multi-user IAM with per-user credentials and permissions.
    Iam(IamIndex),
}

impl IamState {
    /// IAM mode with no users and no fallback: every signed request is
    /// denied. The state for "authentication is configured, but no
    /// credential is left" (the bootstrap pair removed, the last user gone).
    pub fn deny_all() -> Self {
        Self::from_outcome(EmptyIamOutcome::DenyAll)
    }

    /// The state of an empty user set.
    pub fn from_outcome(outcome: EmptyIamOutcome) -> Self {
        match outcome {
            EmptyIamOutcome::Legacy(pair) => IamState::Legacy(pair),
            EmptyIamOutcome::Disabled => IamState::Disabled,
            EmptyIamOutcome::DenyAll => IamState::Iam(IamIndex::from_users(Vec::new())),
        }
    }

    /// The IAM users in force (0 outside IAM mode).
    pub fn user_count(&self) -> usize {
        match self {
            IamState::Iam(index) => index.len(),
            IamState::Disabled | IamState::Legacy(_) => 0,
        }
    }

    /// The outcome this state applies when its users are gone.
    pub fn when_empty(&self) -> EmptyIamOutcome {
        match self {
            IamState::Disabled => EmptyIamOutcome::Disabled,
            IamState::Legacy(pair) => EmptyIamOutcome::Legacy(pair.clone()),
            IamState::Iam(index) => index.when_empty.clone(),
        }
    }

    /// This state with another empty-set outcome (the config changed the
    /// pair or `authentication`). `None` when nothing changes. A state with
    /// users keeps them; an empty one becomes the outcome itself.
    pub fn with_when_empty(&self, outcome: EmptyIamOutcome) -> Option<IamState> {
        if self.when_empty() == outcome {
            return None;
        }
        Some(match self {
            IamState::Iam(index) if !index.is_empty() => IamState::Iam(IamIndex {
                users: index.users.clone(),
                groups: index.groups.clone(),
                bindings: index.bindings.clone(),
                when_empty: outcome,
                rows: index.rows,
            }),
            _ => Self::from_outcome(outcome),
        })
    }

    /// IAM mode with at least one user. A `deny_all` index is IAM mode
    /// without users: it must not pass for "IAM users exist".
    pub fn has_iam_users(&self) -> bool {
        matches!(self, IamState::Iam(index) if !index.is_empty())
    }

    /// Whether the S3 API accepts this key pair now: the bootstrap pair in
    /// `Legacy` mode; in `Iam` mode only an enabled user's pair (the
    /// bootstrap pair too when a user carries it, as `legacy-admin` does).
    /// Open mode checks no credential, so no pair is "accepted".
    pub fn accepts_credentials(&self, access_key_id: &str, secret_access_key: &str) -> bool {
        use crate::security::secret_eq;
        match self {
            IamState::Disabled => false,
            IamState::Legacy(auth) => {
                secret_eq(access_key_id.as_bytes(), auth.access_key_id.as_bytes())
                    && secret_eq(
                        secret_access_key.as_bytes(),
                        auth.secret_access_key.as_bytes(),
                    )
            }
            IamState::Iam(index) => {
                index.get(access_key_id).is_some()
                    && secret::is_usable(secret_access_key)
                    && secret_eq(
                        secret_access_key.as_bytes(),
                        index.signing_secret(access_key_id).as_bytes(),
                    )
            }
        }
    }
}

/// Thread-safe, hot-swappable IAM state.
pub type SharedIamState = Arc<ArcSwap<IamState>>;

/// Where one effective rule of a user comes from.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RuleSource {
    /// The user's own rule.
    Own,
    /// A rule of a group the user is in.
    Group { id: i64, name: String },
}

/// What an access key resolves to: THE lookup of SigV4 and the trace.
pub enum PrincipalLookup<'a> {
    Unknown,
    Disabled(&'a IamUser),
    Enabled(&'a Arc<AuthenticatedUser>),
}

/// One user of the index and the request principal built from it.
#[derive(Clone)]
struct IndexedUser {
    user: IamUser,
    /// Built once per index build; every request of this user shares it.
    principal: Arc<AuthenticatedUser>,
    /// The source of each rule of `principal.permissions()`, in order.
    sources: Vec<RuleSource>,
}

/// Fast O(1) user lookup index, rebuilt from the database on load/sync.
pub struct IamIndex {
    users: HashMap<String, IndexedUser>,
    groups: Vec<Group>,
    /// The node-local (uid, token) of each user id; empty for an index that
    /// no config DB read built, so no reference resolves in it.
    bindings: crate::config_db::bindings::UserBindings,
    /// What S3 does once the users are gone; set from the live config.
    when_empty: EmptyIamOutcome,
    /// Every user row, stand-in keys included: "users exist" counts these.
    rows: usize,
}

impl IamIndex {
    /// Build the index from a list of users (keyed by access_key_id).
    pub fn from_users(users: Vec<IamUser>) -> Self {
        Self::from_users_and_groups(users, Vec::new())
    }

    /// Build the index from users and groups, merging group permissions into each user's
    /// effective permission set. The user's `permissions` field in the index will contain
    /// both direct and group-inherited permissions.
    pub fn from_users_and_groups(users: Vec<IamUser>, groups: Vec<Group>) -> Self {
        let group_perms: HashMap<i64, &[Permission]> = groups
            .iter()
            .map(|g| (g.id, g.permissions.as_slice()))
            .collect();

        let owners = groups
            .iter()
            .map(|g| (format!("group '{}'", g.name), &g.permissions))
            .chain(
                users
                    .iter()
                    .map(|u| (format!("user '{}'", u.name), &u.permissions)),
            );
        for (who, perms) in owners {
            for (i, perm) in perms.iter().enumerate() {
                if let Some(why) = permissions::contained_condition(perm) {
                    warn!("IAM {who}: rule {}: {why}", i + 1);
                }
            }
        }

        let group_names: HashMap<i64, &str> =
            groups.iter().map(|g| (g.id, g.name.as_str())).collect();
        let rows = users.len();
        let mut map = HashMap::with_capacity(users.len());
        for mut user in users {
            // A merge gave this user a stand-in key: it has no credential until its next key.
            if keygen::is_stand_in_key(&user.access_key_id) {
                continue;
            }
            let mut sources = vec![RuleSource::Own; user.permissions.len()];
            let mut member_of: Vec<i64> = user.group_ids.clone();
            member_of.extend(
                user.mapped
                    .ids()
                    .iter()
                    .filter(|g| !user.group_ids.contains(g)),
            );
            for gid in &member_of {
                if let Some(perms) = group_perms.get(gid) {
                    user.permissions.extend(perms.iter().cloned());
                    let source = RuleSource::Group {
                        id: *gid,
                        name: group_names[gid].to_string(),
                    };
                    sources.extend(std::iter::repeat_n(source, perms.len()));
                }
            }

            user.permissions = match permissions::expand_permission_templates(
                &user.permissions,
                &user.name,
                &user.access_key_id,
            ) {
                Ok(perms) => perms,
                Err(e) => {
                    warn!(
                        "IAM user '{}' ({}) has invalid permission templates: {} — denying all permissions",
                        user.name, user.access_key_id, e
                    );
                    sources.clear();
                    Vec::new()
                }
            };

            // Precompute IAM policies from permissions for iam-rs evaluation
            user.iam_policies = user
                .permissions
                .iter()
                .map(permissions::permission_to_iam_policy)
                .collect();

            if user.enabled && user.permissions.is_empty() {
                warn!(
                    "IAM user '{}' ({}) is enabled but has no permissions — all operations will be denied",
                    user.name, user.access_key_id
                );
            }
            // THE read rule of a stored secret: one that may not sign makes
            // the user disabled here, with a secret nobody has.
            if let Err(why) = secret::check(&user.secret_access_key) {
                if user.enabled {
                    warn!(
                        "IAM user '{}' ({}) cannot authenticate: {why}. Set a new secret, then enable the user",
                        user.name, user.access_key_id
                    );
                }
                user.enabled = false;
                user.secret_access_key = crate::security::unmatchable_secret().to_string();
            }
            let principal = Arc::new(AuthenticatedUser::from(&user));
            map.insert(
                user.access_key_id.clone(),
                IndexedUser {
                    user,
                    principal,
                    sources,
                },
            );
        }
        Self {
            users: map,
            groups,
            bindings: Default::default(),
            when_empty: EmptyIamOutcome::DenyAll,
            rows,
        }
    }

    /// Look up a user by access_key_id. O(1).
    pub fn get(&self, access_key_id: &str) -> Option<&IamUser> {
        self.users.get(access_key_id).map(|e| &e.user)
    }

    /// THE secret a signature of `access_key_id` is checked against: the
    /// user's own only when the user is enabled and the secret may sign,
    /// else a secret nobody has (the request fails as a wrong secret).
    pub fn signing_secret(&self, access_key_id: &str) -> &str {
        match self.users.get(access_key_id).map(|e| &e.user) {
            Some(u) if u.enabled && secret::is_usable(&u.secret_access_key) => {
                u.secret_access_key.as_str()
            }
            _ => crate::security::unmatchable_secret(),
        }
    }

    /// The request principal of an ENABLED user, shared: the caller takes an
    /// `Arc` clone, never a copy of the policies. `None` for an unknown or
    /// disabled key.
    pub fn principal(&self, access_key_id: &str) -> Option<&Arc<AuthenticatedUser>> {
        self.users
            .get(access_key_id)
            .filter(|e| e.user.enabled)
            .map(|e| &e.principal)
    }

    /// What `access_key_id` signs as: unknown, a disabled user, or the
    /// principal of an enabled one.
    pub fn resolve(&self, access_key_id: &str) -> PrincipalLookup<'_> {
        match self.users.get(access_key_id) {
            None => PrincipalLookup::Unknown,
            Some(e) if !e.user.enabled => PrincipalLookup::Disabled(&e.user),
            Some(e) => PrincipalLookup::Enabled(&e.principal),
        }
    }

    /// The source of each effective rule of a user, in the order of its
    /// principal's `permissions()`.
    pub fn rule_sources(&self, access_key_id: &str) -> &[RuleSource] {
        self.users
            .get(access_key_id)
            .map_or(&[], |e| e.sources.as_slice())
    }

    /// Look up a user by database id. O(n); for per-request checks on the
    /// low-traffic admin surface, not for the S3 hot path.
    pub fn get_by_id(&self, id: i64) -> Option<&IamUser> {
        self.users.values().map(|e| &e.user).find(|u| u.id == id)
    }

    /// Number of users in the index.
    pub fn len(&self) -> usize {
        self.users.len()
    }

    /// No user row at all. A user with a stand-in key is a row the index
    /// does not serve, yet it counts: such a DB is never "no users".
    pub fn is_empty(&self) -> bool {
        self.rows == 0
    }

    /// Get the groups stored in the index.
    pub fn groups(&self) -> &[Group] {
        &self.groups
    }

    /// Build IAM state from users and groups. Users exist: `Iam(index)`,
    /// carrying `when_empty`. No users (the last user deleted, a peer synced
    /// an empty DB): the state of `when_empty` itself. A rebuild passes the
    /// current state's [`IamState::when_empty`]; a config change passes the
    /// new config's [`crate::config::Config::empty_iam_outcome`].
    pub fn build_iam_state(
        users: Vec<IamUser>,
        groups: Vec<Group>,
        when_empty: EmptyIamOutcome,
    ) -> IamState {
        if users.is_empty() {
            return IamState::from_outcome(when_empty);
        }
        let mut index = Self::from_users_and_groups(users, groups);
        index.when_empty = when_empty;
        IamState::Iam(index)
    }

    /// [`Self::build_iam_state`] from ONE config DB read, with the bindings
    /// that stored user references resolve against.
    pub fn build_bound_state(
        snapshot: crate::config_db::bindings::IamSnapshot,
        when_empty: EmptyIamOutcome,
    ) -> IamState {
        let mut state = Self::build_iam_state(snapshot.users, snapshot.groups, when_empty);
        if let IamState::Iam(index) = &mut state {
            index.bindings = snapshot.bindings;
        }
        state
    }

    /// An index with chosen bindings, for unit tests with no DB.
    #[cfg(test)]
    pub(crate) fn with_test_bindings(
        mut self,
        bindings: crate::config_db::bindings::UserBindings,
    ) -> Self {
        self.bindings = bindings;
        self
    }
}

/// Return predefined policy templates for the admin UI.
///
/// A strict ladder, least privilege first. `write` never includes `delete`
/// and only `*` grants `admin` (bucket create/delete + the admin API). The
/// old "Read/Write (No Delete)" was `Allow *` + `Deny delete` — i.e. an
/// administrator — while reading like a narrower Read/Write.
pub fn canned_policies() -> Vec<CannedPolicy> {
    fn allow(actions: &[&str]) -> Vec<Permission> {
        vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: actions.iter().map(|a| (*a).into()).collect(),
            resources: vec!["*".into()],
            conditions: None,
        }]
    }
    vec![
        CannedPolicy {
            name: "Read only",
            description: "List and download objects in every bucket",
            permissions: allow(&["read", "list"]),
        },
        CannedPolicy {
            name: "Read/Write (no delete)",
            description: "List, download and upload; cannot delete objects",
            permissions: allow(&["read", "write", "list"]),
        },
        CannedPolicy {
            name: "Read/Write/Delete",
            description: "List, download, upload and delete objects; no bucket or admin operations",
            permissions: allow(&["read", "write", "delete", "list"]),
        },
        CannedPolicy {
            name: "Full access (admin)",
            description: "Every operation, including bucket management and the admin API",
            permissions: allow(&["*"]),
        },
    ]
}

/// A predefined policy template for quick user setup.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CannedPolicy {
    pub name: &'static str,
    pub description: &'static str,
    pub permissions: Vec<Permission>,
}

#[cfg(test)]
mod oracle_cases_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// Option B: a stored Allow that the save refuses grants nothing, and the
    /// index build names its user and group.
    #[test]
    fn a_stored_negated_list_key_allow_is_named_and_grants_nothing() {
        let log = crate::test_log_capture::capture("warn");
        let rule = serde_json::json!([{
            "effect": "Allow",
            "actions": ["read", "list"],
            "resources": ["releases/*"],
            "conditions": {"StringNotLike": {"s3:prefix": "secret/*"}},
        }]);
        let dana: IamUser = serde_json::from_value(serde_json::json!({
            "id": 1, "name": "dana", "access_key_id": "AKDANA", "secret_access_key": "s",
            "permissions": rule, "group_ids": [7],
        }))
        .unwrap();
        let engineering: Group = serde_json::from_value(serde_json::json!({
            "id": 7, "name": "Engineering", "permissions": rule,
        }))
        .unwrap();
        let index = IamIndex::from_users_and_groups(vec![dana], vec![engineering]);
        let principal = index.principal("AKDANA").unwrap();
        assert!(!principal.can(S3Action::Read, "releases", "v1.zip"));
        let text = log.text();
        for who in ["user 'dana'", "group 'Engineering'"] {
            assert!(
                text.contains(&format!(
                    "IAM {who}: rule 1: condition `StringNotLike` on s3:prefix"
                )) && text.contains("grants nothing"),
                "{who} not named:\n{text}"
            );
        }
    }

    /// auth-4: the pair the S3 API accepts, per mode. In IAM mode the
    /// bootstrap pair counts only when a user carries it.
    #[test]
    fn accepts_credentials_truth_table() {
        let boot = AuthConfig {
            access_key_id: "AKBOOT".into(),
            secret_access_key: "SKBOOT".into(),
        };
        let user = |ak: &str, sk: &str, enabled: bool| IamUser {
            id: 1,
            name: ak.to_lowercase(),
            access_key_id: ak.into(),
            secret_access_key: sk.into(),
            enabled,
            created_at: String::new(),
            permissions: vec![],
            group_ids: vec![],
            auth_source: "local".into(),
            iam_policies: vec![],
            mapped: Default::default(),
        };
        let legacy = IamState::Legacy(boot.clone());
        assert!(legacy.accepts_credentials("AKBOOT", "SKBOOT"));
        assert!(!legacy.accepts_credentials("AKBOOT", "wrong"));
        assert!(!legacy.accepts_credentials("AKOTHER", "SKBOOT"));
        let iam = IamIndex::build_iam_state(
            vec![user("AKCI", "SKCI", true), user("AKOFF", "SKOFF", false)],
            vec![],
            EmptyIamOutcome::Legacy(boot.clone()),
        );
        assert!(iam.accepts_credentials("AKCI", "SKCI"));
        assert!(!iam.accepts_credentials("AKCI", "wrong"));
        assert!(!iam.accepts_credentials("AKOFF", "SKOFF"), "disabled");
        assert!(
            !iam.accepts_credentials("AKBOOT", "SKBOOT"),
            "bootstrap pair"
        );
        let carried = IamState::Iam(IamIndex::from_users(vec![user("AKBOOT", "SKBOOT", true)]));
        assert!(
            carried.accepts_credentials("AKBOOT", "SKBOOT"),
            "legacy-admin"
        );
        assert!(!IamState::Disabled.accepts_credentials("AKBOOT", "SKBOOT"));
    }

    /// Only the preset that says "admin" may grant `*`; every other preset
    /// is Allow-only and delete appears only where the name says so.
    #[test]
    fn canned_policies_do_not_hide_admin() {
        for p in canned_policies() {
            let grants_star = p
                .permissions
                .iter()
                .any(|r| r.effect == "Allow" && r.actions.iter().any(|a| a == "*"));
            assert_eq!(
                grants_star,
                p.name.contains("admin"),
                "{}: `*` only in the admin preset",
                p.name
            );
            assert!(
                p.permissions.iter().all(|r| r.effect == "Allow"),
                "{}: no Allow-*/Deny tricks",
                p.name
            );
            let deletes = p
                .permissions
                .iter()
                .any(|r| r.actions.iter().any(|a| a == "delete" || a == "*"));
            assert_eq!(
                deletes,
                !p.name.contains("no delete") && p.name != "Read only",
                "{}: delete matches the name",
                p.name
            );
        }
    }

    /// THE read rule: a user whose stored secret is not usable (a restore
    /// of env-sourced keys, a DB from before the rule) is loaded disabled.
    /// No lookup gives a principal, and no pair is accepted.
    #[test]
    fn an_index_user_without_a_usable_secret_cannot_authenticate() {
        for stored in ["", " \t", "${env:ADMIN_SK}"] {
            let user = IamUser {
                id: 1,
                name: "admin".into(),
                access_key_id: "AKNOSECRET".into(),
                secret_access_key: stored.into(),
                enabled: true,
                created_at: String::new(),
                permissions: vec![Permission {
                    id: 0,
                    effect: "Allow".into(),
                    actions: vec!["*".into()],
                    resources: vec!["*".into()],
                    conditions: None,
                }],
                group_ids: vec![],
                auth_source: "local".into(),
                iam_policies: vec![],
                mapped: Default::default(),
            };
            let index = IamIndex::from_users(vec![user]);
            assert!(index.principal("AKNOSECRET").is_none(), "{stored:?}");
            assert!(
                matches!(index.resolve("AKNOSECRET"), PrincipalLookup::Disabled(_)),
                "{stored:?}"
            );
            assert!(index.get("AKNOSECRET").is_some_and(|u| !u.enabled));
            let state = IamState::Iam(index);
            assert!(
                !state.accepts_credentials("AKNOSECRET", stored),
                "{stored:?}"
            );
            assert!(!state.accepts_credentials("AKNOSECRET", ""), "{stored:?}");
        }
    }

    #[test]
    fn test_iam_index_lookup() {
        let users = vec![
            IamUser {
                id: 1,
                name: "admin".into(),
                access_key_id: "AKADMIN1".into(),
                secret_access_key: "secret1".into(),
                enabled: true,
                created_at: String::new(),
                permissions: vec![],
                group_ids: vec![],
                auth_source: "local".into(),
                iam_policies: vec![],
                mapped: Default::default(),
            },
            IamUser {
                id: 2,
                name: "viewer".into(),
                access_key_id: "AKVIEW01".into(),
                secret_access_key: "secret2".into(),
                enabled: false,
                created_at: String::new(),
                permissions: vec![],
                group_ids: vec![],
                auth_source: "local".into(),
                iam_policies: vec![],
                mapped: Default::default(),
            },
        ];

        let index = IamIndex::from_users(users);
        assert_eq!(index.len(), 2);

        let admin = index.get("AKADMIN1").unwrap();
        assert_eq!(admin.name, "admin");
        assert!(admin.enabled);

        let viewer = index.get("AKVIEW01").unwrap();
        assert!(!viewer.enabled);

        assert!(index.get("AKNOTHERE").is_none());
    }

    #[test]
    fn test_group_permissions_merged_with_user() {
        let users = vec![IamUser {
            id: 1,
            name: "dev".into(),
            access_key_id: "AK1".into(),
            secret_access_key: "s".into(),
            enabled: true,
            created_at: String::new(),
            permissions: vec![Permission {
                id: 0,
                effect: "Allow".into(),
                actions: vec!["read".into()],
                resources: vec!["*".into()],
                conditions: None,
            }],
            group_ids: vec![10],
            auth_source: "local".into(),
            iam_policies: vec![],
            mapped: Default::default(),
        }];
        let groups = vec![Group {
            id: 10,
            name: "writers".into(),
            description: String::new(),
            permissions: vec![Permission {
                id: 0,
                effect: "Allow".into(),
                actions: vec!["write".into()],
                resources: vec!["*".into()],
                conditions: None,
            }],
            member_ids: vec![1],
            created_at: String::new(),
        }];
        let index = IamIndex::from_users_and_groups(users, groups);
        let user = index.get("AK1").unwrap();
        let auth = AuthenticatedUser::from_parts(
            user.name.clone(),
            user.access_key_id.clone(),
            user.permissions.clone(),
            user.iam_policies.clone(),
        );
        assert!(auth.can(S3Action::Read, "bucket", "key"));
        assert!(auth.can(S3Action::Write, "bucket", "key"));
        assert!(!auth.can(S3Action::Delete, "bucket", "key"));
    }

    #[test]
    fn test_group_deny_overrides_user_allow() {
        let users = vec![IamUser {
            id: 1,
            name: "dev".into(),
            access_key_id: "AK1".into(),
            secret_access_key: "s".into(),
            enabled: true,
            created_at: String::new(),
            permissions: vec![Permission {
                id: 0,
                effect: "Allow".into(),
                actions: vec!["*".into()],
                resources: vec!["*".into()],
                conditions: None,
            }],
            group_ids: vec![10],
            auth_source: "local".into(),
            iam_policies: vec![],
            mapped: Default::default(),
        }];
        let groups = vec![Group {
            id: 10,
            name: "no-delete".into(),
            description: String::new(),
            permissions: vec![Permission {
                id: 0,
                effect: "Deny".into(),
                actions: vec!["delete".into()],
                resources: vec!["releases/*".into()],
                conditions: None,
            }],
            member_ids: vec![1],
            created_at: String::new(),
        }];
        let index = IamIndex::from_users_and_groups(users, groups);
        let user = index.get("AK1").unwrap();
        let auth = AuthenticatedUser::from_parts(
            user.name.clone(),
            user.access_key_id.clone(),
            user.permissions.clone(),
            user.iam_policies.clone(),
        );
        assert!(auth.can(S3Action::Read, "releases", "v1.zip"));
        assert!(!auth.can(S3Action::Delete, "releases", "v1.zip"));
        assert!(auth.can(S3Action::Delete, "uploads", "file.bin"));
    }

    #[test]
    fn test_user_in_multiple_groups() {
        let users = vec![IamUser {
            id: 1,
            name: "dev".into(),
            access_key_id: "AK1".into(),
            secret_access_key: "s".into(),
            enabled: true,
            created_at: String::new(),
            permissions: vec![],
            group_ids: vec![10, 20],
            auth_source: "local".into(),
            iam_policies: vec![],
            mapped: Default::default(),
        }];
        let groups = vec![
            Group {
                id: 10,
                name: "readers".into(),
                description: String::new(),
                permissions: vec![Permission {
                    id: 0,
                    effect: "Allow".into(),
                    actions: vec!["read".into(), "list".into()],
                    resources: vec!["*".into()],
                    conditions: None,
                }],
                member_ids: vec![1],
                created_at: String::new(),
            },
            Group {
                id: 20,
                name: "writers".into(),
                description: String::new(),
                permissions: vec![Permission {
                    id: 0,
                    effect: "Allow".into(),
                    actions: vec!["write".into()],
                    resources: vec!["uploads/*".into()],
                    conditions: None,
                }],
                member_ids: vec![1],
                created_at: String::new(),
            },
        ];
        let index = IamIndex::from_users_and_groups(users, groups);
        let user = index.get("AK1").unwrap();
        let auth = AuthenticatedUser::from_parts(
            user.name.clone(),
            user.access_key_id.clone(),
            user.permissions.clone(),
            user.iam_policies.clone(),
        );
        assert!(auth.can(S3Action::Read, "bucket", "key"));
        assert!(auth.can(S3Action::List, "bucket", ""));
        assert!(auth.can(S3Action::Write, "uploads", "file.bin"));
        assert!(!auth.can(S3Action::Write, "releases", "v1.zip"));
        assert!(!auth.can(S3Action::Delete, "bucket", "key"));
    }

    #[test]
    fn test_group_permission_templates_expand_per_member_user() {
        let users = vec![
            IamUser {
                id: 1,
                name: "alice".into(),
                access_key_id: "AKALICE".into(),
                secret_access_key: "s".into(),
                enabled: true,
                created_at: String::new(),
                permissions: vec![],
                group_ids: vec![10],
                auth_source: "local".into(),
                iam_policies: vec![],
                mapped: Default::default(),
            },
            IamUser {
                id: 2,
                name: "bob".into(),
                access_key_id: "AKBOB".into(),
                secret_access_key: "s".into(),
                enabled: true,
                created_at: String::new(),
                permissions: vec![],
                group_ids: vec![10],
                auth_source: "local".into(),
                iam_policies: vec![],
                mapped: Default::default(),
            },
        ];
        let groups = vec![Group {
            id: 10,
            name: "home-readers".into(),
            description: String::new(),
            permissions: vec![Permission {
                id: 0,
                effect: "Allow".into(),
                actions: vec!["read".into()],
                resources: vec!["prod/home/${iam:username}/*".into()],
                conditions: None,
            }],
            member_ids: vec![1, 2],
            created_at: String::new(),
        }];
        let index = IamIndex::from_users_and_groups(users, groups);
        let alice = index.get("AKALICE").unwrap();
        let bob = index.get("AKBOB").unwrap();

        assert_eq!(alice.permissions[0].resources, vec!["prod/home/alice/*"]);
        assert_eq!(bob.permissions[0].resources, vec!["prod/home/bob/*"]);
    }

    fn boot() -> AuthConfig {
        AuthConfig {
            access_key_id: "AKBOOT".into(),
            secret_access_key: "s".into(),
        }
    }

    fn one_user() -> Vec<IamUser> {
        vec![IamUser {
            id: 1,
            name: "test".into(),
            access_key_id: "AK1".into(),
            secret_access_key: "s".into(),
            enabled: true,
            created_at: String::new(),
            permissions: vec![],
            group_ids: vec![],
            auth_source: "local".into(),
            iam_policies: vec![],
            mapped: Default::default(),
        }]
    }

    use EmptyIamOutcome::{DenyAll, Disabled, Legacy};

    /// The rule: the pair, else `authentication: none`, else deny all.
    #[test]
    fn empty_iam_outcome_truth_table() {
        assert_eq!(
            EmptyIamOutcome::from_parts(Some(boot()), true),
            Legacy(boot())
        );
        assert_eq!(
            EmptyIamOutcome::from_parts(Some(boot()), false),
            Legacy(boot())
        );
        assert_eq!(EmptyIamOutcome::from_parts(None, true), Disabled);
        assert_eq!(EmptyIamOutcome::from_parts(None, false), DenyAll);
    }

    /// An empty user set is the outcome itself; users carry it unchanged.
    #[test]
    fn when_empty_round_trips() {
        for outcome in [Legacy(boot()), Disabled, DenyAll] {
            let empty = IamIndex::build_iam_state(vec![], vec![], outcome.clone());
            assert_eq!(empty.when_empty(), outcome);
            let full = IamIndex::build_iam_state(one_user(), vec![], outcome.clone());
            assert!(matches!(full, IamState::Iam(_)));
            assert_eq!(full.when_empty(), outcome);
        }
    }

    /// A rebuild (user delete, peer sync) inherits the carried outcome.
    #[test]
    fn rebuild_keeps_the_carried_outcome() {
        let iam = IamIndex::build_iam_state(one_user(), vec![], Legacy(boot()));
        let empty = IamIndex::build_iam_state(vec![], vec![], iam.when_empty());
        assert!(matches!(empty, IamState::Legacy(a) if a.access_key_id == "AKBOOT"));
    }

    /// Started open, a user created, `authentication: none`
    /// removed, then the last user deleted: deny all, never open.
    #[test]
    fn hardening_then_last_delete_stays_closed() {
        let iam = IamIndex::build_iam_state(one_user(), vec![], Disabled);
        let hardened = iam.with_when_empty(DenyAll).expect("the outcome changed");
        assert!(hardened.has_iam_users(), "users stay");
        let empty = IamIndex::build_iam_state(vec![], vec![], hardened.when_empty());
        assert!(matches!(&empty, IamState::Iam(i) if i.is_empty()));
    }

    /// Users whose keys are all stand-ins still count as users: a new
    /// empty-set outcome never opens access while their rows exist.
    #[test]
    fn stand_in_users_count_as_users() {
        let mut users = one_user();
        users[0].access_key_id = format!("{}0123456789abcdef", keygen::STAND_IN_KEY_PREFIX);
        let iam = IamIndex::build_iam_state(users, vec![], DenyAll);
        assert!(iam.has_iam_users());
        let next = iam.with_when_empty(Disabled).expect("the outcome changed");
        assert!(
            matches!(&next, IamState::Iam(_)),
            "stand-in users opened access"
        );
        assert!(next.has_iam_users());
    }

    /// In deny-all, `authentication: none` applies at once; a
    /// new pair too. An unchanged outcome publishes nothing.
    #[test]
    fn an_empty_state_takes_a_new_outcome_at_once() {
        let deny = IamState::deny_all();
        assert!(matches!(
            deny.with_when_empty(Disabled),
            Some(IamState::Disabled)
        ));
        assert!(matches!(
            deny.with_when_empty(Legacy(boot())),
            Some(IamState::Legacy(a)) if a.access_key_id == "AKBOOT"
        ));
        assert!(deny.with_when_empty(DenyAll).is_none());
        assert!(matches!(
            IamState::Legacy(boot()).with_when_empty(DenyAll),
            Some(IamState::Iam(i)) if i.is_empty()
        ));
    }

    /// A14: only a change from some credential to none is refused.
    #[test]
    fn check_lockout_table() {
        let pair = Legacy(boot());
        let surface = |users, when_empty| AuthSurface { users, when_empty };
        let refused = |b: AuthSurface<'_>, a: AuthSurface<'_>| check_lockout(b, a).is_err();
        // The last user deleted, no pair, no `none`.
        assert!(refused(surface(1, &DenyAll), surface(0, &DenyAll)));
        // The last user deleted with a pair or `none` left.
        assert!(!refused(surface(1, &pair), surface(0, &pair)));
        assert!(!refused(surface(1, &Disabled), surface(0, &Disabled)));
        // The pair removed: fine with users, refused without.
        assert!(!refused(surface(2, &pair), surface(2, &DenyAll)));
        assert!(refused(surface(0, &pair), surface(0, &DenyAll)));
        // `none` removed without users.
        assert!(refused(surface(0, &Disabled), surface(0, &DenyAll)));
        // Already deny-all (a peer sync emptied the DB): any change passes.
        assert!(!refused(surface(0, &DenyAll), surface(0, &DenyAll)));
        assert!(!refused(surface(0, &DenyAll), surface(0, &Disabled)));
        // D1: `none` set while users exist, the last user deleted: open.
        assert!(!refused(surface(1, &Disabled), surface(0, &Disabled)));
    }

    /// A user removal that opens access with no key asks; one that keeps a credential does not.
    #[test]
    fn check_user_removal_table() {
        let pair = Legacy(boot());
        let surface = |users, when_empty| AuthSurface { users, when_empty };
        let rule = |b, a, ok| check_user_removal(b, a, ok);
        // The last user deleted while `none` applies: asks, and the confirmation lets it through.
        assert_eq!(
            rule(surface(1, &Disabled), surface(0, &Disabled), false),
            Err(RemovalRefusal::OpensAccess)
        );
        assert_eq!(
            rule(surface(1, &Disabled), surface(0, &Disabled), true),
            Ok(())
        );
        // A user left, a pair left, or open already: nothing opens.
        assert_eq!(
            rule(surface(2, &Disabled), surface(1, &Disabled), false),
            Ok(())
        );
        assert_eq!(rule(surface(1, &pair), surface(0, &pair), false), Ok(()));
        assert_eq!(
            rule(surface(0, &Disabled), surface(0, &Disabled), false),
            Ok(())
        );
        // The lockout comes first, confirmed or not.
        assert!(matches!(
            rule(surface(1, &DenyAll), surface(0, &DenyAll), true),
            Err(RemovalRefusal::Lockout(_))
        ));
        // Only disabled users left: they keep IAM mode, so nothing opens.
        let disabled = [IamUser {
            id: 1,
            name: "off".into(),
            access_key_id: "AKOFF".into(),
            secret_access_key: "SKOFF-0123456789".into(),
            enabled: false,
            created_at: String::new(),
            permissions: vec![],
            group_ids: vec![],
            auth_source: "local".into(),
            iam_policies: vec![],
            mapped: Default::default(),
        }];
        let left = AuthSurface::of_users(&disabled, &Disabled);
        assert!(!left.serves_without_key());
    }

    /// The boot and the lockout rule agree: a config the boot refuses
    /// (FATAL) is exactly a state with no credential, so an admin change
    /// can never reach a state the next boot refuses.
    #[test]
    fn the_boot_rule_and_the_lockout_rule_agree() {
        use crate::config::{AuthConfigOutcome, Config};
        let pairs: [(Option<&str>, Option<&str>); 4] = [
            (None, None),
            (Some("AK"), Some("SK")),
            (Some("AK"), None),
            (Some("AK"), Some("  ")),
        ];
        for (ak, sk) in pairs {
            for auth in [None, Some("none"), Some(" NONE "), Some("bogus")] {
                for users in [0usize, 1] {
                    let cfg = Config {
                        access_key_id: ak.map(str::to_string),
                        secret_access_key: sk.map(str::to_string),
                        authentication: auth.map(str::to_string),
                        ..Config::default()
                    };
                    let fatal = matches!(
                        cfg.classify_auth_config(users > 0),
                        AuthConfigOutcome::Missing | AuthConfigOutcome::UnrecognizedMode
                    );
                    let outcome = cfg.empty_iam_outcome();
                    let has = AuthSurface {
                        users,
                        when_empty: &outcome,
                    }
                    .has_credential();
                    assert_eq!(
                        fatal, !has,
                        "pair ({ak:?}, {sk:?}), authentication {auth:?}, users {users}"
                    );
                }
            }
        }
    }

    /// Only an enabled user with a usable secret is a credential, and the
    /// bootstrap pair counts only while no user exists at all.
    #[test]
    fn a_user_set_counts_only_users_that_can_sign() {
        let pair = EmptyIamOutcome::Legacy(AuthConfig {
            access_key_id: "AKBOOT".into(),
            secret_access_key: "SKBOOT".into(),
        });
        let user = |enabled: bool, sk: &str| IamUser {
            id: 1,
            name: "u".into(),
            access_key_id: "AKU".into(),
            secret_access_key: sk.into(),
            enabled,
            created_at: String::new(),
            permissions: vec![],
            group_ids: vec![],
            auth_source: "local".into(),
            iam_policies: vec![],
            mapped: Default::default(),
        };
        let has = |users: &[IamUser], o: &EmptyIamOutcome| {
            AuthSurface::of_users(users, o).has_credential()
        };
        assert!(has(&[], &pair));
        assert!(!has(&[], &EmptyIamOutcome::DenyAll));
        assert!(has(&[user(true, "s")], &EmptyIamOutcome::DenyAll));
        // A disabled user, or one with no usable secret, hides the pair.
        for u in [user(false, "s"), user(true, ""), user(true, "${env:X}")] {
            assert!(!has(std::slice::from_ref(&u), &pair), "{u:?}");
            assert!(has(&[u, user(true, "s")], &pair));
        }
    }

    /// The outcome's Debug never prints the pair's secret.
    #[test]
    fn the_outcome_debug_hides_the_secret() {
        assert!(!format!("{:?}", Legacy(boot())).contains("AKBOOT"));
    }
}
