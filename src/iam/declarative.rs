// SPDX-License-Identifier: BUSL-1.1

//! Phase 3c.3 — Declarative-mode IAM reconciler.
//!
//! In `iam_mode: declarative` the YAML `access.*` fields are the
//! source of truth for users, groups, auth providers, and mapping
//! rules. On every `apply_config_transition` the reconciler:
//!
//!   1. Builds a [`DeclarativeIam`] snapshot from the new YAML.
//!   2. Builds a [`CurrentIam`] snapshot from the encrypted config DB.
//!   3. Computes a pure [`IamDiff`] via [`diff_iam`] — validation
//!      errors surface here before any DB writes.
//!   4. Applies the diff inside a single SQLite transaction via
//!      `ConfigDb::apply_iam_reconcile` — atomic; partial failures roll back.
//!
//! External identities (runtime OAuth byproducts) are intentionally
//! NOT reconciled — they stay DB-only. They ARE cascade-deleted when
//! a YAML-authoritative delete removes the user or provider they
//! reference; that's expected behaviour.
//!
//! ## External (OAuth-provisioned) users and the DELETE decision
//!
//! A pre-existing DB user absent from the YAML `iam_users` is normally
//! DELETED — the YAML is the source of truth. There is ONE exception:
//! a user whose `auth_source == "external"` was auto-provisioned by the
//! OAuth flow and is never authored in YAML. Deleting such a user on
//! every reconcile would churn: the next login re-creates them with a
//! brand-new access key.
//!
//! So an external user absent from YAML is deleted-for-reconcile ONLY
//! when its state is fully RECONSTRUCTABLE from the OAuth flow — i.e.
//! BOTH (a) it has no direct `permissions`, AND (b) its group set is
//! EXACTLY the set a matching `group_mapping_rule` would auto-assign it
//! (the "external baseline"). Such a user can be transparently rebuilt
//! on the next login, so dropping it is safe and idempotent.
//!
//! If the external user carries direct permissions OR extra group
//! memberships beyond the mapping-rule grant, that state was added
//! MANUALLY (admin GUI / API) and is NOT reconstructable from the OAuth
//! flow — the reconciler PRESERVES it (skips the delete). `auth_source
//! == "local"` users keep the plain "delete if absent from YAML"
//! behaviour. The pure diff computes what a login could rebuild
//! (`external_logins`) from the stored identities and mapping rules and the
//! providers of the INCOMING YAML, so the cull judges the state after the apply.
//!
//! ## Naming: name, not id
//!
//! YAML references entities by NAME (users.groups = ["admins"],
//! mapping_rules.group = "readers"). IDs are ephemeral DB
//! autoincrement values and must not leak into declarative YAML.
//! The diff resolves names → IDs at apply time using the
//! post-create-and-update group/provider maps, so references in
//! the same YAML apply consistently even when the referent is a
//! newly-created group.
//!
//! ## Idempotency
//!
//! Running `reconcile_declarative_iam` twice on the same YAML
//! produces a no-op: the second [`diff_iam`] returns an empty
//! [`IamDiff`]. Tests pin this contract.

use crate::config_db::auth_providers::{AuthProviderConfig, GroupMappingRule};
use crate::config_db::ConfigDb;
use crate::iam::external_auth::mapping::{evaluate_mappings, filter_rules_for_email_verification};
use crate::iam::external_auth::types::ExternalIdentityInfo;
use crate::iam::external_auth::IssuerId;
use crate::iam::permissions::{validate_permissions_with, ConditionPolicy};
use crate::iam::{normalize_permissions, Group, IamUser, Permission};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};

// ───── Wire types ──────────────────────────────────────────────────────

/// One entry in `access.iam_users`. References groups by NAME.
///
/// Secrets (`secret_access_key`) are deserialised literally; operators
/// must materialise secret values before apply. The canonical exporter
/// redacts them exactly like SigV4 creds.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct DeclarativeUser {
    pub name: String,
    pub access_key_id: String,
    #[serde(default)]
    pub secret_access_key: String,
    #[serde(default = "crate::types::default_true")]
    pub enabled: bool,
    /// Group memberships by group NAME. Each must appear in
    /// `access.iam_groups`; references to unknown groups are
    /// rejected by validation (no DB writes happen).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<String>,
    /// Direct permissions on top of group-inherited ones. The
    /// authz evaluator unions both.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub permissions: Vec<Permission>,
    /// Where this user came from: `"local"` (hand/admin-created) or
    /// `"external"` (auto-provisioned by an OAuth login). Absent =
    /// `"local"`, so hand-authored YAML never needs the field. The
    /// full-IAM export emits the real value so a round-trip restores
    /// OAuth-provisioned rows as external instead of downgrading them
    /// to local (#71).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_source: Option<String>,
}

/// One entry in `access.iam_groups`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct DeclarativeGroup {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub permissions: Vec<Permission>,
}

/// One entry in `access.auth_providers`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct DeclarativeAuthProvider {
    pub name: crate::names::ProviderName,
    pub provider_type: String,
    #[serde(default = "crate::types::default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub priority: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    /// Infra secret; stripped by redactors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issuer_url: Option<String>,
    #[serde(default = "default_scopes")]
    pub scopes: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_config: Option<crate::iam::external_auth::settings::ProviderSettings>,
}

/// One entry in `access.group_mapping_rules`. Provider and group
/// referenced by NAME. `provider: None` (absent) means "applies to
/// all providers", matching the DB's `provider_id: NULL` semantic.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct DeclarativeMappingRule {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default)]
    pub priority: i64,
    pub match_type: String,
    #[serde(default = "default_email")]
    pub match_field: String,
    pub match_value: String,
    pub group: String,
}

/// One OAuth login binding: which IdP `subject` maps to which user.
/// User and provider referenced by NAME (stable across DB wipes — the
/// whole point of the YAML round-trip). Emitted only by the full-IAM
/// export and consumed by its import; hand-authored YAML never needs
/// these (the OAuth flow creates them at login). Restoring them is what
/// keeps a recovered DB from re-provisioning duplicate users on next
/// login (#71).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct DeclarativeExternalIdentity {
    pub user: String,
    pub provider: String,
    /// The issuer that made the link (required): the link acts only for it.
    pub issuer: String,
    /// Stable unique subject from the IdP (`external_sub`).
    pub subject: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// IdP-asserted email-verification at export time. Absent = unknown
    /// (reads fail-closed as `false`, same as pre-v20 DB rows).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email_verified: Option<bool>,
    /// The IdP claims blob captured at the last login. Drives group
    /// re-mapping on restore; redacted exports may drop it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_claims: Option<serde_json::Value>,
}

// Provider/mapping serde defaults are shared with the config-DB shapes
// (`config_db::auth_providers`) so the two representations can't drift.
use crate::config_db::auth_providers::{default_email, default_scopes};

/// The whole declarative IAM snapshot, projected out of `AccessSection`.
/// Built inside `apply_config_transition` right before the reconciler
/// runs; carried by value (it's small).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DeclarativeIam {
    pub users: Vec<DeclarativeUser>,
    pub groups: Vec<DeclarativeGroup>,
    pub auth_providers: Vec<DeclarativeAuthProvider>,
    pub mapping_rules: Vec<DeclarativeMappingRule>,
    /// OAuth login bindings. Populated only by the full-IAM export (the
    /// lossless `include_secrets=true` artifact); hand-authored YAML
    /// leaves it empty and the reconciler then never touches existing
    /// bindings (same preserve-externals philosophy as the user cull).
    pub external_identities: Vec<DeclarativeExternalIdentity>,
}

impl DeclarativeIam {
    /// No users and no groups: a reconcile of it deletes every local user
    /// and group, whatever providers or mapping rules it declares. The
    /// gui-to-declarative flip gate refuses it.
    pub fn declares_no_users_or_groups(&self) -> bool {
        self.users.is_empty() && self.groups.is_empty()
    }

    pub fn is_empty(&self) -> bool {
        self.users.is_empty()
            && self.groups.is_empty()
            && self.auth_providers.is_empty()
            && self.mapping_rules.is_empty()
            && self.external_identities.is_empty()
    }
}

/// Snapshot of the current DB IAM state at diff time. Built by the
/// reconciler orchestrator right before `diff_iam`. Keeps the diff
/// function a pure `fn(yaml, current) -> Result<IamDiff, String>`.
#[derive(Default)]
pub struct CurrentIam {
    pub users: Vec<IamUser>,
    pub groups: Vec<Group>,
    pub auth_providers: Vec<AuthProviderConfig>,
    pub mapping_rules: Vec<GroupMappingRule>,
    /// The stored OAuth login bindings by name, so [`diff_iam`] carries
    /// only the YAML bindings that change something, and judges which
    /// external users a login could rebuild (`external_logins`).
    pub external_identities: Vec<DeclarativeExternalIdentity>,
}

// ───── Diff output ─────────────────────────────────────────────────────

/// The concrete operations the reconciler will execute against the
/// DB. Pure-function output of [`diff_iam`]; consumed by
/// `ConfigDb::reconcile`.
///
/// Lists are kept in apply-order (groups before users-that-reference-
/// them; providers before mapping-rules). Delete lists carry
/// `(db_id, name)` so the reconciler can audit-log with names without
/// a second lookup.
#[derive(Debug, Default, PartialEq)]
pub struct IamDiff {
    pub groups_to_create: Vec<DeclarativeGroup>,
    pub groups_to_update: Vec<(i64, DeclarativeGroup)>,
    pub groups_to_delete: Vec<(i64, String)>,

    pub providers_to_create: Vec<DeclarativeAuthProvider>,
    pub providers_to_update: Vec<(i64, DeclarativeAuthProvider)>,
    pub providers_to_delete: Vec<(i64, String)>,

    /// Users with their referenced group NAMES. The name→id
    /// resolution happens inside the reconcile transaction after
    /// groups have been committed.
    pub users_to_create: Vec<DeclarativeUser>,
    pub users_to_update: Vec<(i64, DeclarativeUser)>,
    pub users_to_delete: Vec<(i64, String)>,

    /// The subset of `users_to_delete` that are OAuth-provisioned (`external`)
    /// users being culled because they're fully reconstructable from the OAuth
    /// flow (login rebuilds them). These deletes are BENIGN + by-design, so the
    /// unattended-startup destructive-change guard must NOT count them — only
    /// `local` (authored-state) deletes are dangerous to apply on a restart.
    pub external_user_deletes: Vec<i64>,

    /// Mapping rules are wipe-and-rebuild (no stable per-row identity;
    /// any field change is a delete+insert). The enum captures the
    /// three non-overlapping states so the reconcile can't conflate
    /// "idempotent no-op" with "YAML is empty, wipe the DB" — the
    /// previous `Vec<…> + ambiguous helper` shape did exactly that
    /// (correctness x-ray C1: any re-apply of a non-empty rule set
    /// silently dropped the table).
    pub mapping_rules: MappingRulesAction,

    /// The YAML's OAuth login bindings that the DB does not already hold
    /// as-is (upsert-by-(provider,subject) in the transaction, so
    /// "absent from YAML" means "leave the DB alone", never delete). Empty when the YAML didn't carry them
    /// (hand-authored YAML, redacted export) — the preserve-externals
    /// philosophy. Only the full-IAM import path populates this (#71).
    pub external_identities: Vec<DeclarativeExternalIdentity>,
}

/// What the reconciler should do with `group_mapping_rules`. Built
/// by [`diff_iam`] from the equality compare (`mapping_rules_equal`)
/// between YAML and DB. One of three states:
///
/// * `Keep` — YAML matches DB exactly, no-op. Never touches the table.
/// * `ClearAll` — YAML has zero rules, DB has some. Delete-all, no
///   re-insert. (Setting `yaml: []` in declarative mode means "remove
///   all mapping rules.")
/// * `ReplaceWith(rules)` — YAML has rules different from DB. Wipe
///   and re-insert from `rules`.
#[derive(Debug, PartialEq, Default)]
pub enum MappingRulesAction {
    #[default]
    Keep,
    /// Delete every rule; the payload is how many the DB holds.
    ClearAll(usize),
    ReplaceWith(Vec<DeclarativeMappingRule>),
}

impl MappingRulesAction {
    /// True when the action performs NO table writes (state equal).
    pub fn is_noop(&self) -> bool {
        matches!(self, Self::Keep)
    }
}

impl IamDiff {
    /// The IAM user count once this diff is applied to `users_now` users.
    pub fn users_after(&self, users_now: usize) -> usize {
        (users_now + self.users_to_create.len()).saturating_sub(self.users_to_delete.len())
    }

    pub fn is_empty(&self) -> bool {
        self.groups_to_create.is_empty()
            && self.groups_to_update.is_empty()
            && self.groups_to_delete.is_empty()
            && self.providers_to_create.is_empty()
            && self.providers_to_update.is_empty()
            && self.providers_to_delete.is_empty()
            && self.users_to_create.is_empty()
            && self.users_to_update.is_empty()
            && self.users_to_delete.is_empty()
            && self.mapping_rules.is_noop()
    }

    /// Count of `local` (authored-state) user deletes — `users_to_delete` minus
    /// the reconstructable-external culls in `external_user_deletes`. The
    /// unattended-startup guard refuses on THIS count, not the raw total: an
    /// OAuth-provisioned external user (never in YAML) being culled is benign
    /// and by-design (login rebuilds it), so it must not crash-loop a restart.
    pub fn local_user_delete_count(&self) -> usize {
        self.users_to_delete
            .iter()
            .filter(|(id, _)| !self.external_user_deletes.contains(id))
            .count()
    }

    /// Human-readable one-liner summarising what this diff would do
    /// if applied. Format mirrors `ReconcileStats::summary_line()` so
    /// the validate-dry-run preview and the live apply-response
    /// summary render in the same shape. Called by the section
    /// `/validate` endpoint to preview a declarative-IAM apply
    /// without touching the DB.
    ///
    /// Callers can check [`Self::is_empty`] first to skip rendering
    /// the line entirely on no-op diffs.
    pub fn summary_line(&self) -> String {
        let mapping_rules = match &self.mapping_rules {
            MappingRulesAction::Keep => "keep".to_string(),
            MappingRulesAction::ClearAll(_) => "clear".to_string(),
            MappingRulesAction::ReplaceWith(rules) => format!("replace({})", rules.len()),
        };
        format!(
            "users(+{}/~{}/-{}) groups(+{}/~{}/-{}) providers(+{}/~{}/-{}) mapping_rules={}",
            self.users_to_create.len(),
            self.users_to_update.len(),
            self.users_to_delete.len(),
            self.groups_to_create.len(),
            self.groups_to_update.len(),
            self.groups_to_delete.len(),
            self.providers_to_create.len(),
            self.providers_to_update.len(),
            self.providers_to_delete.len(),
            mapping_rules,
        )
    }
}

/// Project the current DB IAM state into a [`DeclarativeIam`]
/// ready to drop into `access.*` fields of a YAML config. Secrets
/// are redacted — operator materialises them from env vars at
/// deploy time.
///
/// The resulting snapshot is exactly what `diff_iam(&snapshot, &db)`
/// would see as "already-matching" — i.e., pasting this output into
/// a declarative-mode YAML and applying is a strict no-op (per
/// `ReconcileStats::is_noop()`). This is the roundtripability
/// contract the "Export from DB" button on the Access panel
/// depends on.
///
/// Usage (from an admin endpoint):
/// ```ignore
/// let db = config_db.lock().await;
/// let snapshot = export_as_declarative(&db)?;
/// let yaml = serde_yaml::to_string(&snapshot)?;
/// ```
pub fn export_as_declarative(db: &ConfigDb) -> Result<DeclarativeIam, String> {
    export_as_declarative_inner(db, false)
}

/// The first user name that appears twice in a snapshot, if any.
///
/// The reconciler keys users by NAME, so a same-name pair cannot be
/// represented in the full-IAM YAML: the import rejects duplicate names. User
/// names are unique since schema v25, so a database cannot hold such a pair;
/// the export still refuses one rather than emit a file that cannot be
/// re-imported.
pub fn duplicate_user_name(snapshot: &DeclarativeIam) -> Option<&str> {
    let mut seen = HashSet::new();
    for u in &snapshot.users {
        if !seen.insert(u.name.as_str()) {
            return Some(u.name.as_str());
        }
    }
    None
}

/// Like [`export_as_declarative`] but optionally emits the REAL secrets
/// (`secret_access_key` / `client_secret`) instead of redacting them.
///
/// `include_secrets = true` is used by the dedicated "Export full IAM (YAML)"
/// affordance, which produces a lossless round-trippable file: re-importing it
/// restores every credential verbatim. The trade-off is that the resulting YAML
/// contains LIVE credentials, so the export endpoint guards it behind an admin
/// session and the UI warns the operator to treat the file as a secret.
///
/// `include_secrets = false` is the redaction policy the canonical YAML exporter
/// uses (secrets blanked; operator wires them from env at deploy time).
pub fn export_as_declarative_inner(
    db: &ConfigDb,
    include_secrets: bool,
) -> Result<DeclarativeIam, String> {
    let db_users = db.load_users().map_err(|e| format!("load users: {e}"))?;
    let db_groups = db.load_groups().map_err(|e| format!("load groups: {e}"))?;
    let db_providers = db
        .load_auth_providers()
        .map_err(|e| format!("load auth_providers: {e}"))?;
    let db_rules = db
        .load_group_mapping_rules()
        .map_err(|e| format!("load mapping_rules: {e}"))?;

    // Build group_id→name + provider_id→name lookups for rule export.
    let group_id_to_name: HashMap<i64, String> =
        db_groups.iter().map(|g| (g.id, g.name.clone())).collect();
    let provider_id_to_name: HashMap<i64, String> = db_providers
        .iter()
        .map(|p| (p.id, p.name.to_string()))
        .collect();

    let users = db_users
        .iter()
        .map(|u| {
            // Resolve group memberships from id → name. Skip unknown
            // ids (shouldn't happen in a consistent DB but defensive).
            let groups = u
                .group_ids
                .iter()
                .filter_map(|gid| group_id_to_name.get(gid).cloned())
                .collect();
            DeclarativeUser {
                name: u.name.clone(),
                access_key_id: u.access_key_id.clone(),
                // Redacted by default (operator wires via env). The full-IAM
                // export passes include_secrets=true for a lossless round trip.
                secret_access_key: if include_secrets {
                    u.secret_access_key.clone()
                } else {
                    String::new()
                },
                enabled: u.enabled,
                groups,
                permissions: u.permissions.clone(),
                // #71: emit the real provenance so a round-trip restores
                // OAuth-provisioned rows as external (not downgraded to
                // local, which would break the next-login identity match).
                auth_source: if u.auth_source == "external" {
                    Some(u.auth_source.clone())
                } else {
                    None
                },
            }
        })
        .collect();

    let groups = db_groups
        .iter()
        .map(|g| DeclarativeGroup {
            name: g.name.clone(),
            description: g.description.clone(),
            permissions: g.permissions.clone(),
        })
        .collect();

    let auth_providers = db_providers
        .iter()
        .map(|p| DeclarativeAuthProvider {
            name: p.name.clone(),
            provider_type: p.provider_type.clone(),
            enabled: p.enabled,
            priority: p.priority,
            display_name: p.display_name.clone(),
            client_id: p.client_id.clone(),
            // Redacted by default; full-IAM export includes the real secret.
            client_secret: if include_secrets {
                p.client_secret.clone()
            } else {
                None
            },
            issuer_url: p.issuer_url.clone(),
            scopes: p.scopes.clone(),
            extra_config: p.extra_config.clone(),
        })
        .collect();

    let mapping_rules = db_rules
        .iter()
        .map(|r| DeclarativeMappingRule {
            // Resolve provider_id → name (None when the rule applies
            // to all providers, i.e. DB provider_id IS NULL).
            provider: r
                .provider_id
                .and_then(|pid| provider_id_to_name.get(&pid).cloned()),
            priority: r.priority,
            match_type: r.match_type.clone(),
            match_field: r.match_field.clone(),
            match_value: r.match_value.clone(),
            group: group_id_to_name
                .get(&r.group_id)
                .cloned()
                .unwrap_or_else(|| "<unknown-group>".to_string()),
        })
        .collect();

    // #71: OAuth login bindings, by NAME so the YAML survives a DB wipe
    // (ids are recreated by the reconcile). Dropped from redacted exports —
    // `raw_claims` can embed IdP PII, and the lossless mode is the one that
    // needs them anyway.
    let external_identities = if include_secrets {
        named_external_identities(db, &db_users, &db_providers)?
    } else {
        Vec::new()
    };

    Ok(DeclarativeIam {
        users,
        groups,
        auth_providers,
        mapping_rules,
        external_identities,
    })
}

/// The DB's OAuth login bindings by NAME (user, provider), the shape the
/// full-IAM export writes. A binding whose user or provider row is gone
/// is skipped.
fn named_external_identities(
    db: &ConfigDb,
    users: &[IamUser],
    providers: &[AuthProviderConfig],
) -> Result<Vec<DeclarativeExternalIdentity>, String> {
    let provider_name: HashMap<i64, &str> =
        providers.iter().map(|p| (p.id, p.name.as_str())).collect();
    Ok(db
        .list_external_identities()
        .map_err(|e| format!("load external identities: {e}"))?
        .into_iter()
        .filter_map(|ident| {
            let user = users.iter().find(|u| u.id == ident.user_id)?.name.clone();
            let provider = (*provider_name.get(&ident.provider_id)?).to_string();
            Some(DeclarativeExternalIdentity {
                user,
                provider,
                issuer: ident.issuer,
                subject: ident.external_sub,
                email: ident.email,
                display_name: ident.display_name,
                email_verified: Some(ident.email_verified),
                raw_claims: ident.raw_claims,
            })
        })
        .collect())
}

/// Pure: the YAML binding `y` is already stored as `stored` (same
/// provider, issuer and subject, same user). Facts are not compared: the
/// import writes them only with a new link.
fn binding_is_stored(
    y: &DeclarativeExternalIdentity,
    stored: &DeclarativeExternalIdentity,
) -> bool {
    y.provider == stored.provider
        && IssuerId::parse(&y.issuer) == IssuerId::parse(&stored.issuer)
        && y.subject == stored.subject
        && y.user == stored.user
}

/// Pure preview: would-be reconcile diff against the current DB
/// without applying anything. Used by the section `/validate`
/// dry-run path so the Apply dialog can show the operator what the
/// reconciler will do BEFORE they commit.
///
/// Returns `Ok(IamDiff)` on success (diff may or may not be empty;
/// call `diff.is_empty()` to check) or `Err(String)` on validation
/// failure. The error is the same shape the live apply would emit.
///
/// This is the observable-contract side of the validate/apply pair:
/// both surfaces funnel through `diff_iam`, so the dry-run can't
/// lie about what the live apply will actually do.
pub fn preview_declarative_iam(db: &ConfigDb, yaml: &DeclarativeIam) -> Result<IamDiff, String> {
    let current = load_current_iam(db)?;
    let diff = diff_iam(yaml, &current)?;
    check_provider_changes(&diff)?;
    Ok(diff)
}

/// The external users and links that the GUI full-IAM import of `diff`
/// would not write, one line each (the dry run of the apply's plan).
pub fn preview_import_refusals(db: &ConfigDb, diff: &IamDiff) -> Result<Vec<String>, String> {
    let current = load_current_iam(db)?;
    db.external_import_refusals(diff, &current)
        .map_err(|e| format!("plan the import: {e}"))
}

/// [`preview_declarative_iam`] without [`check_provider_changes`]: the
/// startup reconcile warns about a refused provider instead of refusing to
/// start, so one broken SSO provider never takes the whole proxy down.
pub fn preview_declarative_iam_at_boot(
    db: &ConfigDb,
    yaml: &DeclarativeIam,
) -> Result<(IamDiff, Vec<String>), String> {
    let current = load_current_iam(db)?;
    // The boot contains a condition the save would refuse: a
    // YAML that started the previous release must not stop the next one.
    // The warnings name each contained rule.
    diff_iam_with(yaml, &current, ConditionPolicy::Contain)
}

/// The providers that an attended apply would create or change and that the
/// admin API's save-time check refuses (a type other than `oidc`, or an
/// issuer URL that the provider's network policy refuses). Only NEW or CHANGED providers:
/// a provider the DB already holds unchanged (an upgrade) is never refused.
/// The CA file is read at discovery, not here: this check is pure.
pub fn refused_provider_changes(diff: &IamDiff) -> Vec<String> {
    diff.providers_to_create
        .iter()
        .chain(diff.providers_to_update.iter().map(|(_, p)| p))
        .filter_map(|p| {
            crate::iam::external_auth::validate_provider(
                &p.provider_type,
                p.issuer_url.as_deref(),
                p.extra_config.as_ref(),
                false,
            )
            .err()
            .map(|e| format!("auth provider '{}': {e}", p.name))
        })
        .collect()
}

/// `Err` naming every [`refused_provider_changes`] entry.
pub fn check_provider_changes(diff: &IamDiff) -> Result<(), String> {
    let refused = refused_provider_changes(diff);
    if refused.is_empty() {
        Ok(())
    } else {
        Err(refused.join("; "))
    }
}

/// Load the full `CurrentIam` snapshot from the DB. Shared by the preview
/// (`preview_declarative_iam`) and live-apply (`reconcile_declarative_iam`)
/// paths so the two can never disagree on what the diff sees.
fn load_current_iam(db: &ConfigDb) -> Result<CurrentIam, String> {
    let mapping_rules = db
        .load_group_mapping_rules()
        .map_err(|e| format!("load mapping_rules: {e}"))?;
    let users = db.load_users().map_err(|e| format!("load users: {e}"))?;
    let auth_providers = db
        .load_auth_providers()
        .map_err(|e| format!("load auth_providers: {e}"))?;
    let external_identities = named_external_identities(db, &users, &auth_providers)?;
    Ok(CurrentIam {
        users,
        groups: db.load_groups().map_err(|e| format!("load groups: {e}"))?,
        auth_providers,
        mapping_rules,
        external_identities,
    })
}

/// What the logins of one external user could rebuild after an apply.
#[derive(Clone, Debug, Default, PartialEq)]
struct ExternalLogins {
    /// The groups a login through an enabled provider gives, deduped.
    groups: Vec<i64>,
    /// How many identities the user has.
    identities: usize,
    /// Every identity's provider is enabled in the incoming YAML.
    all_enabled: bool,
}

/// Pure: per external user (by id), what a real login could rebuild AFTER
/// this apply. Only a provider that the incoming YAML declares enabled can
/// authenticate a login, so only its identities count; the groups replay
/// the callback's provider-FILTERED [`evaluate_mappings`] (never the
/// unfiltered preview, which over-grants groups of other providers) on the
/// stored facts, gated on `email_verified` as the callback is.
fn external_logins(yaml: &DeclarativeIam, db: &CurrentIam) -> HashMap<i64, ExternalLogins> {
    let enabled: HashSet<&str> = yaml
        .auth_providers
        .iter()
        .filter(|p| p.enabled)
        .map(|p| p.name.as_str())
        .collect();
    let mut out: HashMap<i64, ExternalLogins> = HashMap::new();
    for ident in &db.external_identities {
        let Some(user) = db.users.iter().find(|u| u.name == ident.user) else {
            continue;
        };
        let entry = out.entry(user.id).or_insert_with(|| ExternalLogins {
            all_enabled: true,
            ..Default::default()
        });
        entry.identities += 1;
        let provider = db
            .auth_providers
            .iter()
            .find(|p| p.name.as_str() == ident.provider);
        let Some(provider) = provider.filter(|p| enabled.contains(p.name.as_str())) else {
            entry.all_enabled = false;
            continue;
        };
        let info = ExternalIdentityInfo {
            subject: ident.subject.clone(),
            email: ident.email.clone(),
            email_verified: ident.email_verified.unwrap_or(false),
            name: ident.display_name.clone(),
            groups: vec![],
            raw_claims: ident
                .raw_claims
                .clone()
                .unwrap_or_else(|| serde_json::json!({})),
        };
        let gated = filter_rules_for_email_verification(&db.mapping_rules, &info);
        for gid in evaluate_mappings(&gated, &info, provider.id) {
            if !entry.groups.contains(&gid) {
                entry.groups.push(gid);
            }
        }
    }
    out
}

// ───── Validation ──────────────────────────────────────────────────────

/// Run every validator; on the first error, return with no writes
/// planned. Called unconditionally at the top of [`diff_iam`] so
/// "validation before side-effects" holds as a pure predicate.
/// The I/O-free half of the declarative validation: names, references and
/// permission shapes. `config lint`, the config write gates and the
/// reconcile all run it (lint passed what the boot refused).
/// With [`ConditionPolicy::Contain`] a condition the proxy cannot evaluate
/// is a warning (the boot: the build contains it); with `Refuse` an error.
pub fn validate_declared(
    yaml: &DeclarativeIam,
    policy: ConditionPolicy,
) -> Result<Vec<String>, String> {
    let mut warnings = Vec::new();
    // Uniqueness within YAML
    require_unique_names(yaml.users.iter().map(|u| &u.name), "iam_users")?;
    require_unique_names(yaml.groups.iter().map(|g| &g.name), "iam_groups")?;
    require_unique_names(
        yaml.auth_providers.iter().map(|p| &p.name),
        "auth_providers",
    )?;
    require_unique_names(
        yaml.users.iter().map(|u| &u.access_key_id),
        "iam_users.access_key_id",
    )?;

    // Reserved-name blocks ($-prefixed are reserved for synthetic
    // principals like $anonymous and $bootstrap).
    for u in &yaml.users {
        if crate::iam::types::is_reserved_principal_name(&u.name) {
            return Err(format!(
                "user '{}': names starting with `$` are reserved",
                u.name
            ));
        }
        // `ext:` is the revocation namespace; a stand-in key round-trips through an export.
        if u.access_key_id
            .starts_with(crate::iam::keygen::REVOCATION_KEY_PREFIX)
        {
            return Err(format!(
                "user '{}': an access key id cannot start with `ext:`; rotate the key",
                u.name
            ));
        }
    }

    // Every user.groups[*] must resolve in yaml.groups.
    let yaml_group_names: HashSet<&str> = yaml.groups.iter().map(|g| g.name.as_str()).collect();
    for u in &yaml.users {
        for gn in &u.groups {
            if !yaml_group_names.contains(gn.as_str()) {
                return Err(format!(
                    "user '{}': references unknown group '{}'",
                    u.name, gn
                ));
            }
        }
    }

    // Every mapping_rules.group + mapping_rules.provider must resolve.
    let yaml_provider_names: HashSet<&str> = yaml
        .auth_providers
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    for r in &yaml.mapping_rules {
        crate::iam::external_auth::mapping::check_rule(
            &r.match_type,
            &r.match_field,
            &r.match_value,
        )
        .map_err(|e| format!("mapping rule with match_value='{}': {e}", r.match_value))?;
        if !yaml_group_names.contains(r.group.as_str()) {
            return Err(format!(
                "mapping rule with match_value='{}': group '{}' not defined in iam_groups",
                r.match_value, r.group
            ));
        }
        if let Some(p) = &r.provider {
            if !yaml_provider_names.contains(p.as_str()) {
                return Err(format!(
                    "mapping rule with match_value='{}': provider '{}' not defined in auth_providers",
                    r.match_value, p
                ));
            }
        }
    }

    // Permissions shape validation — per-entity so the error message
    // says which entity was bad.
    let entities = yaml
        .users
        .iter()
        .map(|u| (format!("user '{}'", u.name), &u.permissions))
        .chain(
            yaml.groups
                .iter()
                .map(|g| (format!("group '{}'", g.name), &g.permissions)),
        );
    for (who, permissions) in entities {
        let mut perms = permissions.clone();
        normalize_permissions(&mut perms);
        let found = validate_permissions_with(&perms, policy).map_err(|e| format!("{who}: {e}"))?;
        warnings.extend(found.into_iter().map(|w| format!("{who}: {w}")));
    }
    Ok(warnings)
}

/// The DB half of the declarative validation: secrets on create and
/// access-key collisions with existing users.
fn validate_against_db(yaml: &DeclarativeIam, db: &CurrentIam) -> Result<(), String> {
    // Empty-secret-on-CREATE guard: a redacted export blanks secrets, and for an
    // EXISTING user/provider the reconciler preserves the DB value
    // (desired_existing_*). But a user/provider being CREATED (name not in the
    // DB) with an empty secret has no value to preserve — it would onboard a user
    // who can never authenticate / an OIDC provider that can't complete the flow.
    // Reject at validation time so the operator supplies the real secret.
    let db_user_names: HashSet<&str> = db.users.iter().map(|u| u.name.as_str()).collect();
    for u in &yaml.users {
        // Empty = "keep the DB's" for an existing user; any other value must
        // be one that may sign (not blank, no unresolved `${env:…}`).
        if !u.secret_access_key.is_empty() {
            if let Err(why) = crate::iam::secret::check(&u.secret_access_key) {
                return Err(format!("user '{}': {why}", u.name));
            }
        }
        if !db_user_names.contains(u.name.as_str()) && u.secret_access_key.is_empty() {
            return Err(format!(
                "user '{}' is new but has an empty secret_access_key — a redacted export cannot \
                 onboard a fresh user (they could never authenticate). Supply the real secret.",
                u.name
            ));
        }
    }
    let db_provider_names: HashSet<&str> =
        db.auth_providers.iter().map(|p| p.name.as_str()).collect();
    for p in &yaml.auth_providers {
        let secret_missing = p.client_secret.as_deref().unwrap_or("").is_empty();
        if !db_provider_names.contains(p.name.as_str()) && secret_missing {
            return Err(format!(
                "auth_provider '{}' is new but has an empty client_secret — a redacted export \
                 cannot onboard a fresh OIDC provider. Supply the real client_secret.",
                p.name
            ));
        }
    }

    // Cross-check: YAML user access_key_id must not collide with
    // ANY existing DB user (except the DB user with the same name,
    // which is the update-in-place case). Catches two scenarios:
    //
    //   1. YAML user "new-alice" has an access_key that matches a
    //      different DB user "old-alice" who's slated for DELETE
    //      (diff-by-name pairs them by name → "old-alice" delete +
    //      "new-alice" create — mid-transaction UNIQUE violation).
    //
    //   2. M1: YAML swaps access_keys between two surviving DB
    //      users (both UPDATE in place). First UPDATE would
    //      violate UNIQUE(access_key_id) because the second user
    //      still holds the target key.
    //
    // Doing this post-validation lets operators get a clean error
    // with both conflicting names rather than "apply reconcile:
    // SQLite error: UNIQUE constraint failed: users.access_key_id".
    for yu in &yaml.users {
        for db_user in &db.users {
            if yu.name == db_user.name {
                // Same user by name → UPDATE in place. The access_key
                // can change freely (the old value is gone the moment
                // the UPDATE hits). No collision possible against THIS
                // db_user; loop to check against OTHER db_users.
                continue;
            }
            if yu.access_key_id == db_user.access_key_id {
                return Err(format!(
                    "user '{}' in YAML collides on access_key_id with existing DB user '{}'. \
                     SQLite UNIQUE(access_key_id) would reject the reconcile mid-transaction; \
                     fix by renaming one of the users or assigning distinct access keys.",
                    yu.name, db_user.name
                ));
            }
        }
    }

    Ok(())
}

/// Helper: ensure every item in the iterator is unique, else error
/// naming the field and the duplicate.
fn require_unique_names<'a, I, S>(iter: I, field: &str) -> Result<(), String>
where
    I: IntoIterator<Item = &'a S>,
    S: AsRef<str> + 'a,
{
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for item in iter {
        let s = item.as_ref();
        if !seen.insert(s) {
            return Err(format!("duplicate entry in {field}: '{s}'"));
        }
    }
    Ok(())
}

// ───── Pure diff ───────────────────────────────────────────────────────

/// Compute the reconciliation diff. Pure; no I/O; returns an error
/// on YAML validation failure. The error string is suitable for
/// surfacing in the apply response verbatim.
pub fn diff_iam(yaml: &DeclarativeIam, db: &CurrentIam) -> Result<IamDiff, String> {
    diff_iam_with(yaml, db, ConditionPolicy::Refuse).map(|(diff, _)| diff)
}

/// [`diff_iam`] under a condition policy; the warnings name the contained
/// conditions (`ConditionPolicy::Contain`, the boot).
pub fn diff_iam_with(
    yaml: &DeclarativeIam,
    db: &CurrentIam,
    policy: ConditionPolicy,
) -> Result<(IamDiff, Vec<String>), String> {
    let warnings = validate_declared(yaml, policy)?;
    validate_against_db(yaml, db)?;
    diff_iam_unchecked(yaml, db).map(|diff| (diff, warnings))
}

fn diff_iam_unchecked(yaml: &DeclarativeIam, db: &CurrentIam) -> Result<IamDiff, String> {
    let mut diff = IamDiff::default();
    // What a login could rebuild after this apply: the cull below reads it.
    let logins = external_logins(yaml, db);

    // ── Groups ──
    let yaml_groups: HashMap<&str, &DeclarativeGroup> =
        yaml.groups.iter().map(|g| (g.name.as_str(), g)).collect();
    for yg in &yaml.groups {
        match db.groups.iter().find(|dg| dg.name == yg.name) {
            Some(dg) if group_equal(dg, yg) => {}
            Some(dg) => diff.groups_to_update.push((dg.id, yg.clone())),
            None => diff.groups_to_create.push(yg.clone()),
        }
    }
    for dg in &db.groups {
        if !yaml_groups.contains_key(dg.name.as_str()) {
            diff.groups_to_delete.push((dg.id, dg.name.clone()));
        }
    }

    // ── Providers ──
    let yaml_providers: HashMap<&str, &DeclarativeAuthProvider> = yaml
        .auth_providers
        .iter()
        .map(|p| (p.name.as_str(), p))
        .collect();
    for yp in &yaml.auth_providers {
        match db.auth_providers.iter().find(|dp| dp.name == yp.name) {
            Some(dp) => {
                // A redacted export blanks client_secret to None. Preserve the
                // DB secret so an export→apply round-trip doesn't wipe it
                // (which would break the OIDC provider). Same class as the
                // user secret_access_key preservation. (X-ray H9.)
                let desired = desired_existing_provider(dp, yp);
                if !provider_equal(dp, &desired) {
                    diff.providers_to_update.push((dp.id, desired));
                }
            }
            None => diff.providers_to_create.push(yp.clone()),
        }
    }
    for dp in &db.auth_providers {
        if !yaml_providers.contains_key(dp.name.as_str()) {
            diff.providers_to_delete.push((dp.id, dp.name.to_string()));
        }
    }

    // ── Users ──
    //
    // Equality compares access_key_id, enabled, permissions (by
    // content), and group-membership (resolving DB group IDs to
    // names via the db.groups snapshot). If any mismatch → update.
    let db_group_id_to_name: HashMap<i64, &str> =
        db.groups.iter().map(|g| (g.id, g.name.as_str())).collect();
    let yaml_users: HashMap<&str, &DeclarativeUser> =
        yaml.users.iter().map(|u| (u.name.as_str(), u)).collect();
    for yu in &yaml.users {
        match db.users.iter().find(|du| du.name == yu.name) {
            // Only a sign-in owns a sign-in-created row: a local entry with
            // its name, at any key, is refused. The full-IAM import (external
            // entries) manages the row only with the row's own access key.
            Some(du)
                if du.auth_source == "external"
                    && yu.auth_source.as_deref() != Some("external") =>
            {
                return Err(format!(
                    "user '{}': a sign-in created the user with that name; rename the entry",
                    yu.name
                ));
            }
            Some(du) if du.auth_source == "external" && yu.access_key_id != du.access_key_id => {
                return Err(format!(
                    "user '{}' is declared with another access key than the user that an \
                     OAuth login already created with that name; rename one of them",
                    yu.name
                ));
            }
            Some(du) => {
                let desired = desired_existing_user(du, yu);
                if !user_equal(du, &desired, &db_group_id_to_name) {
                    diff.users_to_update.push((du.id, desired));
                }
            }
            None => diff.users_to_create.push(yu.clone()),
        }
    }
    for du in &db.users {
        if yaml_users.contains_key(du.name.as_str()) {
            continue;
        }
        // External (OAuth-provisioned) users are never authored in YAML,
        // so "absent from YAML" alone must NOT delete them. Delete only
        // when the user is fully reconstructable from the OAuth flow
        // (no direct perms + groups == the mapping-rule baseline);
        // otherwise the state was added manually and must survive.
        // `local` users keep the plain delete-if-absent behaviour.
        if du.auth_source == "external" {
            if !external_user_is_reconstructable(du, logins.get(&du.id)) {
                continue; // preserve manually-granted state
            }
            // Reconstructable external cull: record it so the startup guard can
            // exclude it (login rebuilds these; deleting them is by-design).
            diff.external_user_deletes.push(du.id);
        }
        diff.users_to_delete.push((du.id, du.name.clone()));
    }

    // ── Mapping rules: wipe-and-rebuild, modelled as a tri-state ──
    //
    // Three non-overlapping cases:
    //   1. YAML matches DB exactly → Keep (no table writes).
    //   2. YAML empty, DB non-empty → ClearAll (delete, no re-insert).
    //   3. YAML differs from DB (including YAML non-empty, DB empty)
    //      → ReplaceWith (delete + re-insert from YAML).
    //
    // The enum form avoids the correctness-x-ray C1 bug where a
    // `Vec` + "fire clear if the vec is empty but DB has rules"
    // helper wiped mapping rules on every idempotent re-apply of a
    // non-empty rule set (helper couldn't distinguish "YAML matches
    // non-empty DB, stay put" from "YAML is empty, wipe DB").
    diff.mapping_rules = if mapping_rules_equal(&yaml.mapping_rules, &db.mapping_rules, db) {
        MappingRulesAction::Keep
    } else if yaml.mapping_rules.is_empty() {
        MappingRulesAction::ClearAll(db.mapping_rules.len())
    } else {
        MappingRulesAction::ReplaceWith(yaml.mapping_rules.clone())
    };

    // #71: OAuth bindings are upserts by (provider, issuer, subject), never
    // deletes. Only a binding that the DB does not already hold as-is
    // is carried, so the preview of an unchanged export counts none.
    // Empty (hand-authored YAML / redacted export) = "leave DB alone".
    diff.external_identities = yaml
        .external_identities
        .iter()
        .filter(|y| {
            !db.external_identities
                .iter()
                .any(|stored| binding_is_stored(y, stored))
        })
        .cloned()
        .collect();

    // Ref validation (fail BEFORE any DB write, same contract as the
    // group/provider refs above): every binding must name a user and a
    // provider that the snapshot declares (or that already exist in the
    // DB — a redacted export round-trip may carry only the bindings).
    let yaml_user_names: HashSet<&str> = yaml.users.iter().map(|u| u.name.as_str()).collect();
    let db_user_names: HashSet<&str> = db.users.iter().map(|u| u.name.as_str()).collect();
    let yaml_provider_names: HashSet<&str> = yaml
        .auth_providers
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    let db_provider_names: HashSet<&str> =
        db.auth_providers.iter().map(|p| p.name.as_str()).collect();
    for ident in &yaml.external_identities {
        if IssuerId::parse(&ident.issuer).as_str().is_empty() {
            return Err(format!(
                "external identity '{}' of user '{}' has no issuer — set `issuer` to \
                 the issuer URL that made the sign-in link",
                ident.subject, ident.user
            ));
        }
        if !yaml_user_names.contains(ident.user.as_str())
            && !db_user_names.contains(ident.user.as_str())
        {
            return Err(format!(
                "external identity references unknown user '{}' — add the user to \
                 iam_users or remove the binding",
                ident.user
            ));
        }
        if !yaml_provider_names.contains(ident.provider.as_str())
            && !db_provider_names.contains(ident.provider.as_str())
        {
            return Err(format!(
                "external identity references unknown provider '{}' — add the \
                 provider to auth_providers or remove the binding",
                ident.provider
            ));
        }
    }

    // `auth_source` is provenance the DB owns. YAML may restate it (a
    // full-IAM export round-trip) and may set `external` on a user it
    // CREATES (wipe restore), but it must not flip an existing LOCAL row to
    // external: that would let a later "user absent from YAML" take the
    // benign external-cull path instead of the destructive local delete the
    // unattended-startup guard refuses on.
    for yu in &yaml.users {
        match yu.auth_source.as_deref() {
            None | Some("local") | Some("external") => {}
            Some(other) => {
                return Err(format!(
                    "user '{}': auth_source must be 'local' or 'external', got '{}'",
                    yu.name, other
                ));
            }
        }
        if yu.auth_source.as_deref() == Some("external") {
            if let Some(du) = db.users.iter().find(|du| du.name == yu.name) {
                if du.auth_source != "external" {
                    return Err(format!(
                        "user '{}': YAML marks an existing local user as external — \
                         provenance is DB-owned; remove auth_source or recreate the user",
                        yu.name
                    ));
                }
            }
        }
    }

    Ok(diff)
}

// ───── Equality predicates ─────────────────────────────────────────────

fn desired_existing_user(db: &IamUser, yaml: &DeclarativeUser) -> DeclarativeUser {
    // A silent (or genuinely local) YAML auth_source must not downgrade an
    // external row: hand-authored YAML has no idea about provenance, so the
    // DB value wins unless the export explicitly restates it (#71). Computed
    // BEFORE the secret early-return so a secret ROTATION (which bypasses
    // the redaction-preserve branch below) cannot carry a silent None
    // through to the UPDATE — that path previously downgraded an external
    // row to local, losing the external-preserve delete semantics.
    let auth_source = match &yaml.auth_source {
        Some(_) => yaml.auth_source.clone(),
        None => {
            if db.auth_source == "external" {
                Some(db.auth_source.clone())
            } else {
                None
            }
        }
    };
    if !yaml.secret_access_key.is_empty() {
        return DeclarativeUser {
            auth_source,
            ..yaml.clone()
        };
    }
    DeclarativeUser {
        secret_access_key: db.secret_access_key.clone(),
        auth_source,
        ..yaml.clone()
    }
}

/// When the YAML provider's `client_secret` is absent (a redacted export),
/// preserve the DB's existing secret — else an export→apply round-trip wipes
/// it and breaks the OIDC provider. A non-empty incoming secret is a genuine
/// rotation and passes through. (X-ray H9, mirror of `desired_existing_user`.)
fn desired_existing_provider(
    db: &AuthProviderConfig,
    yaml: &DeclarativeAuthProvider,
) -> DeclarativeAuthProvider {
    if yaml
        .client_secret
        .as_deref()
        .map(|s| !s.is_empty())
        .unwrap_or(false)
    {
        return yaml.clone();
    }
    // A stored secret never follows a new destination (THE rule, `Destination`).
    use crate::config_db::auth_providers::Destination;
    let same_destination = Destination::of(db)
        == Destination::new(
            &yaml.provider_type,
            yaml.issuer_url.as_deref(),
            yaml.extra_config.as_ref(),
        );
    DeclarativeAuthProvider {
        client_secret: db.client_secret.clone().filter(|_| same_destination),
        ..yaml.clone()
    }
}

fn group_equal(db: &Group, yaml: &DeclarativeGroup) -> bool {
    db.name == yaml.name
        && db.description == yaml.description
        && permissions_equal(&db.permissions, &yaml.permissions)
}

fn provider_equal(db: &AuthProviderConfig, yaml: &DeclarativeAuthProvider) -> bool {
    db.name == yaml.name
        && db.provider_type == yaml.provider_type
        && db.enabled == yaml.enabled
        && db.priority == yaml.priority
        && db.display_name == yaml.display_name
        && db.client_id == yaml.client_id
        && db.client_secret == yaml.client_secret
        && db.issuer_url == yaml.issuer_url
        && db.scopes == yaml.scopes
        && db.extra_config == yaml.extra_config
}

fn user_equal(
    db: &IamUser,
    yaml: &DeclarativeUser,
    db_group_id_to_name: &HashMap<i64, &str>,
) -> bool {
    // Access key + secret are both compared — a rotated secret in
    // YAML is a real change. Secret equality matters because the
    // redact-on-export convention means a round-tripped YAML has
    // `secret: ""`; the reconcile's "is this a change?" decision
    // must fire on that.
    if db.name != yaml.name
        || db.access_key_id != yaml.access_key_id
        || db.secret_access_key != yaml.secret_access_key
        || db.enabled != yaml.enabled
        || !permissions_equal(&db.permissions, &yaml.permissions)
        || db.auth_source != yaml.auth_source.clone().unwrap_or_else(|| "local".into())
    {
        return false;
    }
    // Resolve DB user's group_ids through the group table to names,
    // sort both sides, compare. Unknown IDs (shouldn't happen in a
    // consistent DB but tests can construct them) are filtered out
    // — treated as "not a group" rather than crashing.
    let mut db_group_names: Vec<&str> = db
        .group_ids
        .iter()
        .filter_map(|id| db_group_id_to_name.get(id).copied())
        .collect();
    let mut yaml_group_names: Vec<&str> = yaml.groups.iter().map(String::as_str).collect();
    db_group_names.sort_unstable();
    yaml_group_names.sort_unstable();
    db_group_names == yaml_group_names
}

/// Pure predicate: is this `auth_source == "external"` user's state
/// fully RECONSTRUCTABLE from the OAuth flow, and therefore safe to
/// delete during a declarative reconcile when it's absent from YAML?
///
/// True iff ALL of:
///   (a) the user has NO direct `permissions`, AND
///   (b) it has at least one identity, and every identity's provider is
///       enabled in the incoming YAML (else no login can rebuild it), AND
///   (c) its actual group set equals the groups those logins give.
///
/// Both sides are compared as SETS (order-independent, dedup-safe), so a
/// user whose groups are exactly the mapping-rule grant (in any order,
/// with or without accidental duplicates) is reconstructable. Any direct
/// permission, or any group beyond the baseline, means the state was
/// added manually and can't be rebuilt from OAuth → preserve (return
/// false). Caller only invokes this for external users; local users are
/// handled by the plain delete-if-absent path.
fn external_user_is_reconstructable(user: &IamUser, logins: Option<&ExternalLogins>) -> bool {
    // A disabled external user is an admin soft-ban: re-provisioning on next
    // login would resurrect them as ENABLED, silently undoing the ban. The
    // `enabled` flag is not reconstructable from the OAuth flow → preserve.
    if !user.enabled {
        return false;
    }
    if !user.permissions.is_empty() {
        return false;
    }
    let Some(logins) = logins.filter(|l| l.identities > 0 && l.all_enabled) else {
        return false;
    };
    let actual: HashSet<i64> = user.group_ids.iter().copied().collect();
    let baseline: HashSet<i64> = logins.groups.iter().copied().collect();
    actual == baseline
}

fn permissions_equal(a: &[Permission], b: &[Permission]) -> bool {
    // Compare by JSON canonicalisation — tolerates field-order
    // differences in `conditions` (serde_json::Value equality
    // handles that natively) and ignores the `id` field (ephemeral).
    //
    // H1 regression: normalize BOTH sides before comparing.
    // `replace_{user,group}_permissions` normalizes on insert (so the
    // DB holds canonical `"Allow"`/`"Deny"`), but YAML that uses the
    // AWS-IAM-style lowercase `"allow"` stays uncanonicalized on the
    // diff side. Without pre-normalization the diff would report
    // "changed" every apply → perpetual audit churn + non-idempotent
    // reconcile even when operator intent is stable.
    let norm = |ps: &[Permission]| -> Vec<serde_json::Value> {
        let mut canon = ps.to_vec();
        normalize_permissions(&mut canon);
        let mut out: Vec<serde_json::Value> = canon
            .iter()
            .map(|p| {
                // Strip `id` so DB-loaded permissions with autogen
                // ids compare equal to YAML-authored permissions
                // (which never carry an id).
                let mut v = serde_json::to_value(p).unwrap_or(serde_json::Value::Null);
                if let Some(obj) = v.as_object_mut() {
                    obj.remove("id");
                }
                v
            })
            .collect();
        // Normalise order (permissions are unordered semantically).
        out.sort_by_key(|v| v.to_string());
        out
    };
    norm(a) == norm(b)
}

fn mapping_rules_equal(
    yaml_rules: &[DeclarativeMappingRule],
    db_rules: &[GroupMappingRule],
    db: &CurrentIam,
) -> bool {
    if yaml_rules.len() != db_rules.len() {
        return false;
    }
    // Project both to comparable tuples (provider NAME, group NAME, fields).
    let db_group_id_to_name: HashMap<i64, &str> =
        db.groups.iter().map(|g| (g.id, g.name.as_str())).collect();
    let db_prov_id_to_name: HashMap<i64, &str> = db
        .auth_providers
        .iter()
        .map(|p| (p.id, p.name.as_str()))
        .collect();
    // Comparable tuple: (provider_name?, priority, match_type,
    // match_field, match_value, group_name). Alias keeps clippy's
    // type-complexity warning happy without losing the tuple shape's
    // documentary value.
    type RuleTuple<'a> = (Option<&'a str>, i64, &'a str, &'a str, &'a str, &'a str);
    let mut yaml_tuples: Vec<RuleTuple<'_>> = yaml_rules
        .iter()
        .map(|r| {
            (
                r.provider.as_deref(),
                r.priority,
                r.match_type.as_str(),
                r.match_field.as_str(),
                r.match_value.as_str(),
                r.group.as_str(),
            )
        })
        .collect();
    let mut db_tuples: Vec<RuleTuple<'_>> = db_rules
        .iter()
        .map(|r| {
            let provider_name = r
                .provider_id
                .and_then(|id| db_prov_id_to_name.get(&id).copied());
            let group_name = db_group_id_to_name
                .get(&r.group_id)
                .copied()
                .unwrap_or("<unknown>");
            (
                provider_name,
                r.priority,
                r.match_type.as_str(),
                r.match_field.as_str(),
                r.match_value.as_str(),
                group_name,
            )
        })
        .collect();
    yaml_tuples.sort();
    db_tuples.sort();
    yaml_tuples == db_tuples
}

// ───── Orchestrator ────────────────────────────────────────────────────

/// Stats returned by the reconciler. Consumed by the caller
/// (`apply_config_transition`) to emit audit entries and a structured
/// log line.
#[derive(Debug, Default, Clone)]
pub struct ReconcileStats {
    pub users_total: usize,
    pub groups_total: usize,
    pub providers_total: usize,

    pub users_created: Vec<String>,
    pub users_updated: Vec<String>,
    pub users_deleted: Vec<String>,
    pub groups_created: Vec<String>,
    pub groups_updated: Vec<String>,
    pub groups_deleted: Vec<String>,
    pub providers_created: Vec<String>,
    pub providers_updated: Vec<String>,
    pub providers_deleted: Vec<String>,
    pub mapping_rules_replaced: usize,
    /// OAuth bindings upserted by the full-IAM import path (#71). A
    /// count, not a name list — subjects are IdP identifiers, not
    /// display names, and don't belong in audit lines.
    pub external_identities_applied: usize,
    /// External users and links the GUI full-IAM import did not write, one line each.
    pub import_refused: Vec<String>,
}

impl ReconcileStats {
    /// Per-entity audit entries the caller should emit. Each tuple is
    /// `(audit_action, &names)` — the caller walks the list and calls
    /// `audit_log(action, "declarative", name, …)`. Centralising the
    /// tag→name-list mapping here means `apply_config_transition`
    /// doesn't have a 10-block copy-paste and a future stat field
    /// (e.g. `external_identities_culled`) only needs a new entry
    /// here.
    pub fn audit_entries(&self) -> Vec<(&'static str, &Vec<String>)> {
        vec![
            ("iam_reconcile_group_create", &self.groups_created),
            ("iam_reconcile_group_update", &self.groups_updated),
            ("iam_reconcile_group_delete", &self.groups_deleted),
            ("iam_reconcile_provider_create", &self.providers_created),
            ("iam_reconcile_provider_update", &self.providers_updated),
            ("iam_reconcile_provider_delete", &self.providers_deleted),
            ("iam_reconcile_user_create", &self.users_created),
            ("iam_reconcile_user_update", &self.users_updated),
            ("iam_reconcile_user_delete", &self.users_deleted),
        ]
    }

    /// True when the reconcile created, updated or deleted an OAuth provider:
    /// the live provider set (`ExternalAuthManager`) must then be rebuilt.
    pub fn providers_changed(&self) -> bool {
        !(self.providers_created.is_empty()
            && self.providers_updated.is_empty()
            && self.providers_deleted.is_empty())
    }

    /// Total count of name-level changes. Excludes `mapping_rules_replaced`
    /// because mapping rules are a replace-semantic count, not a per-name list.
    pub fn total_named_changes(&self) -> usize {
        self.users_created.len()
            + self.users_updated.len()
            + self.users_deleted.len()
            + self.groups_created.len()
            + self.groups_updated.len()
            + self.groups_deleted.len()
            + self.providers_created.len()
            + self.providers_updated.len()
            + self.providers_deleted.len()
    }

    /// True when the reconcile made zero changes (pure idempotent apply).
    /// `external_identities_applied` counts: a bindings-only import (users/
    /// groups already match, rules `Keep`) is NOT a no-op — it writes rows,
    /// must push config sync, and must appear in the apply summary (#71).
    pub fn is_noop(&self) -> bool {
        self.total_named_changes() == 0
            && self.mapping_rules_replaced == 0
            && self.external_identities_applied == 0
    }

    /// Human-readable one-liner for the log / apply-response warning.
    /// Centralises the format so the tracing::info! and the warning
    /// string can't drift.
    pub fn summary_line(&self) -> String {
        format!(
            "users(+{}/~{}/-{}) groups(+{}/~{}/-{}) providers(+{}/~{}/-{}) mapping_rules={}",
            self.users_created.len(),
            self.users_updated.len(),
            self.users_deleted.len(),
            self.groups_created.len(),
            self.groups_updated.len(),
            self.groups_deleted.len(),
            self.providers_created.len(),
            self.providers_updated.len(),
            self.providers_deleted.len(),
            self.mapping_rules_replaced,
        ) + &format!(" external_identities={}", self.external_identities_applied)
    }
}

/// Build the `DeclarativeIam` snapshot from `AccessSection` fields.
/// Extracted so `apply_config_transition` can build it without
/// borrowing the full `Config` twice.
pub fn snapshot_from_access(
    users: &[DeclarativeUser],
    groups: &[DeclarativeGroup],
    auth_providers: &[DeclarativeAuthProvider],
    mapping_rules: &[DeclarativeMappingRule],
    external_identities: &[DeclarativeExternalIdentity],
) -> DeclarativeIam {
    DeclarativeIam {
        users: users.to_vec(),
        groups: groups.to_vec(),
        auth_providers: auth_providers.to_vec(),
        mapping_rules: mapping_rules.to_vec(),
        external_identities: external_identities.to_vec(),
    }
}

/// Orchestrator: take a DB handle + YAML snapshot, compute the diff,
/// apply it atomically. Returns stats for logging/audit.
///
/// Returns `Err(String)` on validation failure (no DB writes) or
/// on DB error during apply (everything rolled back by the
/// transaction; no partial state observable).
///
/// `mode` is the IAM mode of the result: in declarative mode every row the
/// document names takes the uid of its name (the name is the identity); in
/// GUI mode (the full-IAM import) a found row keeps its uid and a created
/// row gets a random one.
pub fn reconcile_declarative_iam(
    tx: &crate::config_db::IamTx<'_>,
    yaml: &DeclarativeIam,
    mode: crate::config_sections::IamMode,
) -> Result<ReconcileStats, String> {
    let current = load_current_iam(tx)?;
    let diff = diff_iam(yaml, &current)?;
    check_provider_changes(&diff)?;
    let names = declared_names(yaml);
    let bind = (mode == crate::config_sections::IamMode::Declarative).then_some(&names);
    tx.apply_iam_reconcile(&diff, &current, bind)
        .map_err(|e| format!("apply reconcile: {}", e.client_text()))
}

/// The names `yaml` gives, per table.
fn declared_names(yaml: &DeclarativeIam) -> crate::config_db::DeclaredNames {
    crate::config_db::DeclaredNames {
        users: yaml.users.iter().map(|u| u.name.clone()).collect(),
        groups: yaml.groups.iter().map(|g| g.name.clone()).collect(),
        providers: yaml
            .auth_providers
            .iter()
            .map(|p| p.name.to_string())
            .collect(),
    }
}

/// [`reconcile_declarative_iam`] for the unattended startup reconcile: a
/// provider that [`check_provider_changes`] refuses is stored anyway (its
/// discovery fails and logs, as before the check existed); the caller warns.
pub fn reconcile_declarative_iam_at_boot(
    tx: &crate::config_db::IamTx<'_>,
    yaml: &DeclarativeIam,
) -> Result<ReconcileStats, String> {
    let current = load_current_iam(tx)?;
    let (diff, _) = diff_iam_with(yaml, &current, ConditionPolicy::Contain)?;
    tx.apply_iam_reconcile(&diff, &current, Some(&declared_names(yaml)))
        .map_err(|e| format!("apply reconcile: {}", e.client_text()))
}

/// Validate a declarative-IAM YAML snapshot against the current DB WITHOUT
/// writing anything — runs the same load + diff (which validates unique names,
/// group refs, permissions, and access-key collisions) as
/// `reconcile_declarative_iam` but discards the diff. Used as a pre-commit gate
/// so a config-apply that will fail its IAM reconcile is rejected BEFORE any
/// runtime side effect (engine rebuild, snapshot publish) is committed (H8/H19).
pub fn validate_declarative_iam(db: &ConfigDb, yaml: &DeclarativeIam) -> Result<(), String> {
    let current = load_current_iam(db)?;
    check_provider_changes(&diff_iam(yaml, &current)?)
}

// ───── Tests ───────────────────────────────────────────────────────────

#[cfg(test)]
#[path = "declarative_cull_tests.rs"]
mod cull_tests;

#[cfg(test)]
#[path = "declarative_issuer_tests.rs"]
mod issuer_tests;

#[cfg(test)]
mod tests {
    /// `config lint` (the rule gates) and the apply's
    /// reconcile give the same verdict on every declaration, so a YAML that
    /// lints clean never stops an apply (or a boot) and the reverse.
    #[test]
    fn lint_and_apply_refuse_the_same_declarations() {
        let users = |extra: &str| {
            format!(
                "- name: dana\n  access_key_id: AKDANA0000000001\n  \
                 secret_access_key: s3cr3t-dana-0001\n{extra}"
            )
        };
        let rule = |cond: &str| {
            format!(
                "  permissions:\n    - effect: Allow\n      actions: [read]\n      \
                 resources: [\"releases/*\"]\n{cond}"
            )
        };
        let cases = [
            users(&rule("")),
            users(&rule(
                "      conditions: {StringNotLike: {\"s3:prefix\": [\"a/*\", \"b/*\"]}}\n",
            )),
            users(&rule("      conditions: {Null: {\"aws:SourceIp\": \"true\"}}\n")),
            users(&rule("      conditions: {StringLike: {\"s3:prefix\": \"home/${iam:username}/*\"}}\n")),
            users("  groups: [Nowhere]\n"),
            users(&rule("").replace("releases/*", "releases/${username}/*")),
            "- name: $root\n  access_key_id: AKROOT0000000001\n  secret_access_key: s3cr3t-root-0001\n"
                .to_string(),
        ];
        for yaml in cases {
            let declared: Vec<DeclarativeUser> = serde_yaml::from_str(&yaml).unwrap();
            let cfg = crate::config::Config {
                iam_mode: crate::config_sections::IamMode::Declarative,
                iam_users: declared.clone(),
                ..Default::default()
            };
            let lint_refuses = cfg.rule_gates(&crate::config::Config::default()).is_err();
            let snapshot = snapshot_from_access(&declared, &[], &[], &[], &[]);
            let apply_refuses = diff_iam(&snapshot, &CurrentIam::default()).is_err();
            assert_eq!(
                lint_refuses, apply_refuses,
                "lint and apply disagree on:\n{yaml}"
            );
        }
    }

    /// A declarative YAML with a condition the save refuses
    /// started the previous release; the boot now contains it (warning),
    /// while the attended preview still refuses it.
    #[test]
    fn boot_contains_a_condition_the_apply_refuses() {
        let db = crate::config_db::ConfigDb::in_memory("test-pass").unwrap();
        let users: Vec<DeclarativeUser> = serde_yaml::from_str(
            r#"
- name: dana
  access_key_id: AKDANA0000000001
  secret_access_key: s3cr3t-dana-0001
  permissions:
    - effect: Allow
      actions: [read]
      resources: ["releases/*"]
      conditions: {StringNotLike: {"s3:prefix": ["secret/*", "private/*"]}}
"#,
        )
        .unwrap();
        let yaml = snapshot_from_access(&users, &[], &[], &[], &[]);
        let (diff, contained) = preview_declarative_iam_at_boot(&db, &yaml).unwrap();
        assert_eq!(diff.users_to_create.len(), 1);
        assert!(
            contained.iter().any(|w| w.contains("dana")),
            "the boot did not name the contained rule: {contained:?}"
        );
        assert!(
            preview_declarative_iam(&db, &yaml).is_err(),
            "the apply must still refuse it"
        );
    }

    use super::*;

    fn perm(actions: &[&str], resources: &[&str]) -> Permission {
        Permission {
            id: 0,
            effect: "Allow".into(),
            actions: actions.iter().map(|s| s.to_string()).collect(),
            resources: resources.iter().map(|s| s.to_string()).collect(),
            conditions: None,
        }
    }
    fn yu(name: &str, ak: &str) -> DeclarativeUser {
        DeclarativeUser {
            name: name.into(),
            access_key_id: ak.into(),
            secret_access_key: "sk".into(),
            enabled: true,
            groups: vec![],
            permissions: vec![],
            auth_source: None,
        }
    }
    fn yg(name: &str) -> DeclarativeGroup {
        DeclarativeGroup {
            name: name.into(),
            description: String::new(),
            permissions: vec![],
        }
    }
    fn db_user(id: i64, name: &str, ak: &str) -> IamUser {
        IamUser {
            id,
            name: name.into(),
            access_key_id: ak.into(),
            secret_access_key: "sk".into(),
            enabled: true,
            created_at: String::new(),
            permissions: vec![],
            group_ids: vec![],
            auth_source: "local".into(),
            iam_policies: vec![],
        }
    }
    fn db_group(id: i64, name: &str) -> Group {
        Group {
            id,
            name: name.into(),
            description: String::new(),
            permissions: vec![],
            member_ids: vec![],
            created_at: String::new(),
        }
    }

    fn empty_db() -> CurrentIam {
        CurrentIam::default()
    }

    #[test]
    fn diff_empty_yaml_empty_db_is_empty() {
        let diff = diff_iam(&DeclarativeIam::default(), &empty_db()).unwrap();
        assert!(diff.is_empty());
    }

    #[test]
    fn diff_creates_new_users_and_groups() {
        let yaml = DeclarativeIam {
            users: vec![yu("alice", "AKIA1")],
            groups: vec![yg("admins")],
            ..Default::default()
        };
        let diff = diff_iam(&yaml, &empty_db()).unwrap();
        assert_eq!(diff.groups_to_create.len(), 1);
        assert_eq!(diff.groups_to_create[0].name, "admins");
        assert_eq!(diff.users_to_create.len(), 1);
        assert_eq!(diff.users_to_create[0].name, "alice");
    }

    /// A YAML secret that is set but may not sign (blank, `${env:…}` text
    /// that no load resolved) is refused for a new AND an existing user.
    #[test]
    fn diff_rejects_a_secret_that_may_not_sign() {
        for bad in ["   ", "${env:ALICE_SK}"] {
            let mut u = yu("alice", "AKIA1");
            u.secret_access_key = bad.into();
            let yaml = DeclarativeIam {
                users: vec![u],
                ..Default::default()
            };
            let existing = CurrentIam {
                users: vec![db_user(1, "alice", "AKIA1")],
                ..empty_db()
            };
            for db in [empty_db(), existing] {
                let err = diff_iam(&yaml, &db).unwrap_err();
                assert!(err.contains("user 'alice'"), "{bad:?}: {err}");
            }
        }
    }

    #[test]
    fn diff_rejects_new_user_with_empty_secret() {
        // A redacted export applied to a FRESH instance: the new user has a
        // blanked secret. There's no DB row to preserve it from, so onboarding
        // them would create a user who can never authenticate. Must be rejected.
        let mut u = yu("alice", "AKIA1");
        u.secret_access_key = String::new();
        let yaml = DeclarativeIam {
            users: vec![u],
            ..Default::default()
        };
        let err = diff_iam(&yaml, &empty_db()).unwrap_err();
        assert!(
            err.contains("empty secret_access_key"),
            "must reject a new user with an empty secret, got: {err}"
        );

        // But an EXISTING user (name in DB) with a blank secret is fine — the
        // reconciler preserves the DB secret.
        let mut u2 = yu("alice", "AKIA1");
        u2.secret_access_key = String::new();
        let yaml2 = DeclarativeIam {
            users: vec![u2],
            ..Default::default()
        };
        let current = CurrentIam {
            users: vec![db_user(1, "alice", "AKIA1")],
            ..empty_db()
        };
        assert!(
            diff_iam(&yaml2, &current).is_ok(),
            "an existing user with a blanked secret must be allowed (preserved)"
        );
    }

    /// Only a sign-in owns a sign-in-created row: a local YAML entry with its
    /// name is refused at any key; the full-IAM import shape (external, the
    /// row's own key) still manages it.
    #[test]
    fn diff_refuses_local_yaml_user_over_an_oauth_row_of_the_same_name() {
        let mut external = db_user(7, "carol", "AKEXT");
        external.auth_source = "external".into();
        let current = CurrentIam {
            users: vec![external],
            ..empty_db()
        };
        for user in [yu("carol", "AKEXT"), yu("carol", "AKCAROL")] {
            let yaml = DeclarativeIam {
                users: vec![user],
                ..Default::default()
            };
            let err = diff_iam(&yaml, &current).unwrap_err();
            assert!(err.contains("a sign-in created the user"), "{err}");
        }
        let mut round_trip = yu("carol", "AKEXT");
        round_trip.auth_source = Some("external".into());
        let yaml = DeclarativeIam {
            users: vec![round_trip],
            ..Default::default()
        };
        assert!(diff_iam(&yaml, &current).is_ok());
    }

    /// B078: `auth_source: external` does not license another access key
    /// on an OAuth row of the same name: that binds the YAML user's
    /// credentials and groups to whoever holds the row's IdP account.
    #[test]
    fn diff_refuses_an_external_yaml_user_with_another_key_over_an_oauth_row() {
        let mut external = db_user(7, "carol", "AKEXT");
        external.auth_source = "external".into();
        let current = CurrentIam {
            users: vec![external],
            ..empty_db()
        };
        let mut squat = yu("carol", "AKCAROL");
        squat.auth_source = Some("external".into());
        let yaml = DeclarativeIam {
            users: vec![squat],
            ..Default::default()
        };
        assert!(diff_iam(&yaml, &current).is_err());
    }

    #[test]
    fn diff_updates_user_with_changed_access_key() {
        let yaml = DeclarativeIam {
            users: vec![yu("alice", "AKIA_NEW")],
            ..Default::default()
        };
        let current = CurrentIam {
            users: vec![db_user(42, "alice", "AKIA_OLD")],
            ..empty_db()
        };
        let diff = diff_iam(&yaml, &current).unwrap();
        assert!(
            diff.users_to_create.is_empty(),
            "must NOT create — name matched"
        );
        assert!(
            diff.users_to_delete.is_empty(),
            "must NOT delete — name matched"
        );
        assert_eq!(diff.users_to_update.len(), 1);
        assert_eq!(
            diff.users_to_update[0].0, 42,
            "db_id preserved across rotation"
        );
        assert_eq!(diff.users_to_update[0].1.access_key_id, "AKIA_NEW");
    }

    #[test]
    fn diff_deletes_db_user_missing_from_yaml() {
        let yaml = DeclarativeIam::default();
        let current = CurrentIam {
            users: vec![db_user(7, "bob", "AKIA_B")],
            ..empty_db()
        };
        let diff = diff_iam(&yaml, &current).unwrap();
        assert_eq!(diff.users_to_delete, vec![(7, "bob".to_string())]);
    }

    #[test]
    fn diff_is_idempotent_after_apply() {
        // Equivalent YAML vs DB: diff should be empty. Matches
        // "running reconcile twice is a no-op" invariant.
        let yaml = DeclarativeIam {
            users: vec![DeclarativeUser {
                name: "alice".into(),
                access_key_id: "AKIA1".into(),
                secret_access_key: "sk".into(),
                enabled: true,
                groups: vec!["admins".into()],
                permissions: vec![perm(&["*"], &["*"])],
                auth_source: None,
            }],
            groups: vec![DeclarativeGroup {
                name: "admins".into(),
                description: String::new(),
                permissions: vec![],
            }],
            ..Default::default()
        };
        let current = CurrentIam {
            users: vec![IamUser {
                group_ids: vec![11],
                permissions: vec![perm(&["*"], &["*"])],
                ..db_user(1, "alice", "AKIA1")
            }],
            groups: vec![db_group(11, "admins")],
            ..empty_db()
        };
        let diff = diff_iam(&yaml, &current).unwrap();
        assert!(
            diff.is_empty(),
            "YAML equivalent to DB must produce empty diff, got {diff:?}"
        );
    }

    #[test]
    fn diff_redacted_existing_user_secret_is_idempotent() {
        let yaml = DeclarativeIam {
            users: vec![DeclarativeUser {
                secret_access_key: String::new(),
                ..yu("alice", "AKIA1")
            }],
            ..Default::default()
        };
        let current = CurrentIam {
            users: vec![IamUser {
                secret_access_key: "existing-secret".into(),
                ..db_user(1, "alice", "AKIA1")
            }],
            ..empty_db()
        };

        let diff = diff_iam(&yaml, &current).unwrap();

        assert!(
            diff.users_to_update.is_empty(),
            "redacted exported secret must not rotate existing user credentials: {diff:?}"
        );
    }

    /// X-ray H9: a redacted export→apply must NOT wipe an OIDC provider's
    /// client_secret. The YAML carries client_secret: None (redacted); the DB
    /// has the real secret — the diff must preserve it (no spurious update).
    #[test]
    fn diff_redacted_existing_provider_secret_is_idempotent() {
        let yaml = DeclarativeIam {
            auth_providers: vec![DeclarativeAuthProvider {
                name: "goog".parse().unwrap(),
                provider_type: "oidc".into(),
                enabled: true,
                priority: 0,
                display_name: None,
                client_id: Some("client-123".into()),
                client_secret: None, // redacted
                issuer_url: Some("https://accounts.google.com".into()),
                scopes: default_scopes(),
                extra_config: None,
            }],
            ..Default::default()
        };
        let current = CurrentIam {
            auth_providers: vec![AuthProviderConfig {
                id: 1,
                name: "goog".parse().unwrap(),
                provider_type: "oidc".into(),
                enabled: true,
                priority: 0,
                display_name: None,
                client_id: Some("client-123".into()),
                client_secret: Some("real-oidc-secret".into()),
                issuer_url: Some("https://accounts.google.com".into()),
                scopes: default_scopes(),
                extra_config: None,
                created_at: String::new(),
                updated_at: String::new(),
            }],
            ..empty_db()
        };

        let diff = diff_iam(&yaml, &current).unwrap();
        assert!(
            diff.providers_to_update.is_empty(),
            "redacted provider secret must not trigger an update that wipes it: {diff:?}"
        );
    }

    /// A stored secret does not follow a change of its destination: when the
    /// YAML names no secret and moves the issuer (or the type, or the extra
    /// config), the stored secret is cleared, never sent to the new issuer.
    #[test]
    fn a_stored_provider_secret_does_not_follow_a_new_destination() {
        let provider = |issuer: &str| DeclarativeAuthProvider {
            name: "goog".parse().unwrap(),
            provider_type: "oidc".into(),
            enabled: true,
            priority: 0,
            display_name: None,
            client_id: Some("client-123".into()),
            client_secret: None,
            issuer_url: Some(issuer.into()),
            scopes: default_scopes(),
            extra_config: None,
        };
        let stored = AuthProviderConfig {
            id: 1,
            name: "goog".parse().unwrap(),
            provider_type: "oidc".into(),
            enabled: true,
            priority: 0,
            display_name: None,
            client_id: Some("client-123".into()),
            client_secret: Some("real-oidc-secret".into()),
            issuer_url: Some("https://accounts.google.com".into()),
            scopes: default_scopes(),
            extra_config: None,
            created_at: String::new(),
            updated_at: String::new(),
        };
        let same = desired_existing_provider(&stored, &provider("https://accounts.google.com"));
        assert_eq!(same.client_secret.as_deref(), Some("real-oidc-secret"));
        let moved = desired_existing_provider(&stored, &provider("https://evil.example.com"));
        assert_eq!(moved.client_secret, None, "the secret followed the issuer");
        let mut typed = provider("https://accounts.google.com");
        typed.provider_type = "google".into();
        assert_eq!(
            desired_existing_provider(&stored, &typed).client_secret,
            None
        );
        // A secret that the YAML names is the admin's own: it passes through.
        let mut own = provider("https://evil.example.com");
        own.client_secret = Some("typed".into());
        assert_eq!(
            desired_existing_provider(&stored, &own)
                .client_secret
                .as_deref(),
            Some("typed")
        );
    }

    #[test]
    fn diff_rejects_user_referencing_unknown_group() {
        let yaml = DeclarativeIam {
            users: vec![DeclarativeUser {
                groups: vec!["ghosts".into()],
                ..yu("alice", "AKIA1")
            }],
            groups: vec![yg("admins")],
            ..Default::default()
        };
        let err = diff_iam(&yaml, &empty_db()).unwrap_err();
        assert!(
            err.contains("ghosts"),
            "error must name the missing group, got: {err}"
        );
    }

    #[test]
    fn diff_rejects_duplicate_user_names() {
        let yaml = DeclarativeIam {
            users: vec![yu("alice", "K1"), yu("alice", "K2")],
            ..Default::default()
        };
        let err = diff_iam(&yaml, &empty_db()).unwrap_err();
        assert!(err.contains("duplicate"));
        assert!(err.contains("iam_users"));
    }

    #[test]
    fn diff_rejects_duplicate_access_keys() {
        let yaml = DeclarativeIam {
            users: vec![yu("alice", "K1"), yu("bob", "K1")],
            ..Default::default()
        };
        let err = diff_iam(&yaml, &empty_db()).unwrap_err();
        assert!(err.contains("K1") || err.contains("access_key_id"));
    }

    #[test]
    fn diff_rejects_reserved_dollar_prefix_names() {
        let yaml = DeclarativeIam {
            users: vec![yu("$anonymous", "K1")],
            ..Default::default()
        };
        let err = diff_iam(&yaml, &empty_db()).unwrap_err();
        assert!(err.contains("reserved"));
    }

    #[test]
    fn only_new_or_changed_oidc_providers_are_refused() {
        let prov =
            |issuer: &str, extra: Option<crate::iam::external_auth::settings::ProviderSettings>| {
                DeclarativeAuthProvider {
                    name: "corp".parse().unwrap(),
                    provider_type: "oidc".into(),
                    enabled: true,
                    priority: 0,
                    display_name: None,
                    client_id: Some("c".into()),
                    client_secret: Some("s".into()),
                    issuer_url: Some(issuer.into()),
                    scopes: default_scopes(),
                    extra_config: extra,
                }
            };
        let yaml = |p| DeclarativeIam {
            auth_providers: vec![p],
            ..Default::default()
        };
        // The pure diff accepts it: validation of the provider's URL is not
        // a reason to refuse the whole IAM snapshot at boot.
        let diff = diff_iam(&yaml(prov("http://127.0.0.1:9", None)), &empty_db()).unwrap();
        let refused = refused_provider_changes(&diff);
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert!(refused[0].contains("allow_local"), "{refused:?}");
        assert!(check_provider_changes(&diff).is_err());
        let local = prov(
            "http://127.0.0.1:9",
            Some(crate::iam::external_auth::settings::ProviderSettings::of(
                serde_json::json!({"allow_local": true}),
            )),
        );
        let diff = diff_iam(&yaml(local), &empty_db()).unwrap();
        assert!(refused_provider_changes(&diff).is_empty());
        // Unchanged (already in the DB): not part of the diff, never refused.
        assert!(refused_provider_changes(&IamDiff::default()).is_empty());
    }

    #[test]
    fn a_provider_type_other_than_oidc_is_refused() {
        let yaml = DeclarativeIam {
            auth_providers: vec![DeclarativeAuthProvider {
                name: "corp".parse().unwrap(),
                provider_type: "google".into(),
                enabled: true,
                priority: 0,
                display_name: None,
                client_id: Some("c".into()),
                client_secret: Some("s".into()),
                issuer_url: Some("https://accounts.google.com".into()),
                scopes: default_scopes(),
                extra_config: None,
            }],
            ..Default::default()
        };
        let diff = diff_iam(&yaml, &empty_db()).unwrap();
        let refused = refused_provider_changes(&diff);
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert!(refused[0].contains("'oidc'"), "{refused:?}");
    }

    #[test]
    fn diff_rejects_mapping_rule_with_unknown_provider() {
        let yaml = DeclarativeIam {
            groups: vec![yg("admins")],
            mapping_rules: vec![DeclarativeMappingRule {
                provider: Some("missing".into()),
                priority: 10,
                match_type: "email_domain".into(),
                match_field: "email".into(),
                match_value: "example.com".into(),
                group: "admins".into(),
            }],
            ..Default::default()
        };
        let err = diff_iam(&yaml, &empty_db()).unwrap_err();
        assert!(err.contains("missing"));
    }

    #[test]
    fn diff_rejects_mapping_rule_with_unknown_group() {
        let yaml = DeclarativeIam {
            auth_providers: vec![DeclarativeAuthProvider {
                name: "goog".parse().unwrap(),
                provider_type: "oidc".into(),
                enabled: true,
                priority: 0,
                display_name: None,
                client_id: None,
                client_secret: None,
                issuer_url: None,
                scopes: default_scopes(),
                extra_config: None,
            }],
            mapping_rules: vec![DeclarativeMappingRule {
                provider: Some("goog".into()),
                priority: 10,
                match_type: "email_domain".into(),
                match_field: "email".into(),
                match_value: "example.com".into(),
                group: "ghosts".into(),
            }],
            ..Default::default()
        };
        let err = diff_iam(&yaml, &empty_db()).unwrap_err();
        assert!(err.contains("ghosts"));
    }

    #[test]
    fn diff_rejects_access_key_collision_on_deleted_db_user() {
        // YAML has "new-alice" with access_key "KREUSED"; DB has a
        // different user "old-alice" with the same access_key that
        // YAML would delete. The diff-by-name would leave this to
        // SQL UNIQUE to blow up mid-transaction — we catch it at
        // validation instead.
        let yaml = DeclarativeIam {
            users: vec![yu("new-alice", "KREUSED")],
            ..Default::default()
        };
        let current = CurrentIam {
            users: vec![db_user(1, "old-alice", "KREUSED")],
            ..empty_db()
        };
        let err = diff_iam(&yaml, &current).unwrap_err();
        assert!(err.contains("access_key_id") || err.contains("conflict"));
    }

    #[test]
    fn diff_groups_update_detects_changed_permissions() {
        let yaml = DeclarativeIam {
            groups: vec![DeclarativeGroup {
                name: "admins".into(),
                description: String::new(),
                permissions: vec![perm(&["*"], &["*"])],
            }],
            ..Default::default()
        };
        let current = CurrentIam {
            groups: vec![Group {
                permissions: vec![perm(&["read"], &["*"])],
                ..db_group(11, "admins")
            }],
            ..empty_db()
        };
        let diff = diff_iam(&yaml, &current).unwrap();
        assert_eq!(diff.groups_to_update.len(), 1);
        assert_eq!(diff.groups_to_update[0].0, 11);
    }

    #[test]
    fn diff_user_membership_change_surfaces_as_update() {
        // YAML puts alice in groups=["admins"]; DB has alice with
        // group_ids=[22] (=readers). Must be a user-update.
        let yaml = DeclarativeIam {
            users: vec![DeclarativeUser {
                groups: vec!["admins".into()],
                ..yu("alice", "K1")
            }],
            groups: vec![yg("admins"), yg("readers")],
            ..Default::default()
        };
        let current = CurrentIam {
            users: vec![IamUser {
                group_ids: vec![22],
                ..db_user(1, "alice", "K1")
            }],
            groups: vec![db_group(11, "admins"), db_group(22, "readers")],
            ..empty_db()
        };
        let diff = diff_iam(&yaml, &current).unwrap();
        assert_eq!(diff.users_to_update.len(), 1);
        assert_eq!(diff.users_to_update[0].0, 1);
    }

    // ───── C1 regression: mapping_rules tri-state ─────────────────────

    fn db_rule(id: i64, provider_id: Option<i64>, group_id: i64, value: &str) -> GroupMappingRule {
        GroupMappingRule {
            id,
            provider_id,
            priority: 10,
            match_type: "email_domain".into(),
            match_field: "email".into(),
            match_value: value.into(),
            group_id,
            created_at: String::new(),
        }
    }

    fn yaml_rule(provider: Option<&str>, group: &str, value: &str) -> DeclarativeMappingRule {
        DeclarativeMappingRule {
            provider: provider.map(str::to_string),
            priority: 10,
            match_type: "email_domain".into(),
            match_field: "email".into(),
            match_value: value.into(),
            group: group.into(),
        }
    }

    /// A YAML rule on a claim that no link stores is refused before any write.
    #[test]
    fn a_yaml_rule_on_a_claim_that_is_not_stored_is_refused() {
        let mut on_sid = yaml_rule(None, "eng", "s-1");
        on_sid.match_type = "claim_value".into();
        on_sid.match_field = "SID".into();
        let yaml = DeclarativeIam {
            groups: vec![DeclarativeGroup {
                name: "eng".into(),
                description: String::new(),
                permissions: vec![],
            }],
            mapping_rules: vec![on_sid],
            ..Default::default()
        };
        let err = diff_iam(&yaml, &empty_db()).unwrap_err();
        assert!(err.contains("SID"), "{err}");
    }

    #[test]
    fn mapping_rules_idempotent_reapply_keeps_diff_noop() {
        // C1 regression: re-applying identical YAML with non-empty
        // mapping rules must NOT trigger a wipe. Before the enum fix,
        // `mapping_rules_to_replace` stayed empty on equality (correct)
        // and a helper then concluded "wipe DB because vec is empty
        // AND DB has rules" (WRONG — wiped every idempotent re-apply).
        let yaml = DeclarativeIam {
            groups: vec![yg("admins")],
            mapping_rules: vec![yaml_rule(None, "admins", "corp.example")],
            ..Default::default()
        };
        let current = CurrentIam {
            groups: vec![db_group(7, "admins")],
            mapping_rules: vec![db_rule(1, None, 7, "corp.example")],
            ..empty_db()
        };
        let diff = diff_iam(&yaml, &current).unwrap();
        assert_eq!(
            diff.mapping_rules,
            MappingRulesAction::Keep,
            "idempotent reapply must NOT clear or replace mapping rules"
        );
        assert!(diff.is_empty(), "idempotent diff must report is_empty()");
    }

    #[test]
    fn mapping_rules_yaml_empty_db_has_some_clears_all() {
        let yaml = DeclarativeIam {
            groups: vec![yg("admins")],
            mapping_rules: vec![], // explicit empty
            ..Default::default()
        };
        let current = CurrentIam {
            groups: vec![db_group(7, "admins")],
            mapping_rules: vec![db_rule(1, None, 7, "old.example")],
            ..empty_db()
        };
        let diff = diff_iam(&yaml, &current).unwrap();
        assert_eq!(
            diff.mapping_rules,
            MappingRulesAction::ClearAll(1),
            "YAML empty + DB non-empty must explicitly ClearAll"
        );
    }

    #[test]
    fn mapping_rules_yaml_differs_from_db_replaces() {
        let yaml = DeclarativeIam {
            groups: vec![yg("admins")],
            mapping_rules: vec![yaml_rule(None, "admins", "new.example")],
            ..Default::default()
        };
        let current = CurrentIam {
            groups: vec![db_group(7, "admins")],
            mapping_rules: vec![db_rule(1, None, 7, "old.example")],
            ..empty_db()
        };
        let diff = diff_iam(&yaml, &current).unwrap();
        match &diff.mapping_rules {
            MappingRulesAction::ReplaceWith(rules) => {
                assert_eq!(rules.len(), 1);
                assert_eq!(rules[0].match_value, "new.example");
            }
            other => panic!("expected ReplaceWith, got {other:?}"),
        }
    }

    #[test]
    fn mapping_rules_both_empty_is_keep_not_clear() {
        // Sanity: YAML empty AND DB empty must be Keep (idempotent),
        // not ClearAll (which would still DELETE over an empty table).
        let yaml = DeclarativeIam {
            mapping_rules: vec![],
            ..Default::default()
        };
        let current = empty_db();
        let diff = diff_iam(&yaml, &current).unwrap();
        assert_eq!(diff.mapping_rules, MappingRulesAction::Keep);
    }

    // ───── H1 regression: case-insensitive perm effect ─────────────────

    #[test]
    fn diff_user_permissions_lowercase_effect_is_idempotent() {
        // H1 regression: YAML authored with `effect: "allow"` must
        // not mark the user as changed on every apply. The DB
        // normalizes on insert, so `permissions_equal` has to
        // normalize both sides before comparing.
        let lowercase_perm = Permission {
            id: 0,
            effect: "allow".into(),
            actions: vec!["read".into()],
            resources: vec!["*".into()],
            conditions: None,
        };
        let canonical_perm = Permission {
            effect: "Allow".into(),
            ..lowercase_perm.clone()
        };
        let yaml = DeclarativeIam {
            users: vec![DeclarativeUser {
                permissions: vec![lowercase_perm],
                ..yu("alice", "K1")
            }],
            ..Default::default()
        };
        let current = CurrentIam {
            users: vec![IamUser {
                permissions: vec![canonical_perm],
                ..db_user(1, "alice", "K1")
            }],
            ..empty_db()
        };
        let diff = diff_iam(&yaml, &current).unwrap();
        assert!(
            diff.users_to_update.is_empty(),
            "`allow` vs `Allow` is not a semantic change; diff must be empty. \
             Got users_to_update = {:?}",
            diff.users_to_update
        );
    }

    // ───── M1 regression: access-key swap between surviving users ─────

    #[test]
    fn diff_rejects_access_key_swap_between_surviving_users() {
        // M1: YAML swaps access_keys between two users who both exist
        // in DB. Under diff-by-name, both are UPDATE candidates; the
        // first UPDATE would then violate UNIQUE(access_key_id) with
        // the other user's still-held key. Validation must catch it
        // BEFORE the transaction so the operator gets a clear error.
        let yaml = DeclarativeIam {
            users: vec![
                yu("alice", "K_BOB"), // alice grabs bob's key
                yu("bob", "K_ALICE"), // bob grabs alice's key
            ],
            ..Default::default()
        };
        let current = CurrentIam {
            users: vec![db_user(1, "alice", "K_ALICE"), db_user(2, "bob", "K_BOB")],
            ..empty_db()
        };
        let err = diff_iam(&yaml, &current).unwrap_err();
        assert!(
            err.contains("collides") || err.contains("conflict") || err.contains("UNIQUE"),
            "swap must be caught at validation, got: {err}"
        );
        assert!(
            err.contains("alice") && err.contains("bob"),
            "error must cite both conflicting user names, got: {err}"
        );
    }

    // ───── External-user delete-preservation (this fix) ───────────────

    fn db_external_user(id: i64, name: &str, ak: &str) -> IamUser {
        IamUser {
            auth_source: "external".into(),
            ..db_user(id, name, ak)
        }
    }

    /// The YAML entry of a stored provider, with `enabled`.
    fn declarative_provider(p: &AuthProviderConfig, enabled: bool) -> DeclarativeAuthProvider {
        DeclarativeAuthProvider {
            name: p.name.clone(),
            provider_type: p.provider_type.clone(),
            enabled,
            priority: p.priority,
            display_name: p.display_name.clone(),
            client_id: p.client_id.clone(),
            client_secret: p.client_secret.clone(),
            issuer_url: p.issuer_url.clone(),
            scopes: p.scopes.clone(),
            extra_config: p.extra_config.clone(),
        }
    }

    /// One identity, of an enabled provider, whose login gives `groups`.
    fn logins(groups: &[i64]) -> ExternalLogins {
        ExternalLogins {
            groups: groups.to_vec(),
            identities: 1,
            all_enabled: true,
        }
    }

    /// `current` plus the stored `okta` provider, the rule `corp.example →
    /// 11` and `user`'s identity; the YAML declares `okta` with `enabled`.
    fn okta_login(
        mut current: CurrentIam,
        user: &str,
        enabled: bool,
    ) -> (DeclarativeIam, CurrentIam) {
        current.auth_providers.push(AuthProviderConfig {
            id: 1,
            name: "okta".parse().unwrap(),
            provider_type: "oidc".into(),
            enabled: true,
            priority: 0,
            display_name: None,
            client_id: None,
            client_secret: None,
            issuer_url: None,
            scopes: default_scopes(),
            extra_config: None,
            created_at: String::new(),
            updated_at: String::new(),
        });
        current.mapping_rules.push(GroupMappingRule {
            id: 1,
            provider_id: None,
            priority: 0,
            match_type: "email_domain".into(),
            match_field: "email".into(),
            match_value: "corp.example".into(),
            group_id: 11,
            created_at: String::new(),
        });
        current
            .external_identities
            .push(DeclarativeExternalIdentity {
                user: user.into(),
                provider: "okta".into(),
                issuer: "https://okta.example.com".into(),
                subject: format!("sub-{user}"),
                email: Some(format!("{user}@corp.example")),
                display_name: None,
                email_verified: Some(true),
                raw_claims: None,
            });
        let yaml = DeclarativeIam {
            auth_providers: vec![DeclarativeAuthProvider {
                name: "okta".parse().unwrap(),
                provider_type: "oidc".into(),
                enabled,
                priority: 0,
                display_name: None,
                client_id: None,
                client_secret: None,
                issuer_url: None,
                scopes: default_scopes(),
                extra_config: None,
            }],
            ..Default::default()
        };
        (yaml, current)
    }

    // --- pure helper: external_user_is_reconstructable ---

    #[test]
    fn reconstructable_external_no_perms_groups_eq_baseline_is_true() {
        // (i) external, no perms, groups == baseline → deletable.
        let user = IamUser {
            group_ids: vec![11, 22],
            ..db_external_user(1, "oauth-alice", "K1")
        };
        assert!(external_user_is_reconstructable(
            &user,
            Some(&logins(&[11, 22]))
        ));
    }

    #[test]
    fn reconstructable_external_extra_manual_group_is_false() {
        // (ii) external, no perms, groups ⊋ baseline → preserve.
        let user = IamUser {
            group_ids: vec![11, 22, 33], // 33 added manually
            ..db_external_user(1, "oauth-alice", "K1")
        };
        assert!(!external_user_is_reconstructable(
            &user,
            Some(&logins(&[11, 22]))
        ));
    }

    #[test]
    fn reconstructable_external_with_direct_perms_is_false() {
        // (iii) external WITH direct permissions, groups == baseline → preserve.
        let user = IamUser {
            group_ids: vec![11],
            permissions: vec![perm(&["read"], &["bucket/*"])],
            ..db_external_user(1, "oauth-alice", "K1")
        };
        assert!(!external_user_is_reconstructable(
            &user,
            Some(&logins(&[11]))
        ));
    }

    #[test]
    fn reconstructable_external_empty_groups_empty_baseline_is_true() {
        // (iv) external, empty groups + empty baseline, no perms → deletable.
        let user = db_external_user(1, "oauth-alice", "K1");
        assert!(external_user_is_reconstructable(&user, Some(&logins(&[]))));
    }

    #[test]
    fn a_user_that_no_login_can_rebuild_is_never_reconstructable() {
        // No identity (its provider was deleted), or an identity of a provider
        // that the YAML disables or removes: no login rebuilds the user.
        let user = db_external_user(1, "oauth-alice", "K1");
        assert!(!external_user_is_reconstructable(&user, None));
        let none = ExternalLogins {
            identities: 0,
            ..logins(&[])
        };
        assert!(!external_user_is_reconstructable(&user, Some(&none)));
        let disabled = ExternalLogins {
            all_enabled: false,
            ..logins(&[])
        };
        assert!(!external_user_is_reconstructable(&user, Some(&disabled)));
    }

    #[test]
    fn reconstructable_disabled_external_user_is_false() {
        // M5: a DISABLED external user (admin soft-ban) is NOT reconstructable
        // even when groups==baseline + no perms — re-provisioning would
        // resurrect them as enabled, undoing the ban.
        let user = IamUser {
            enabled: false,
            group_ids: vec![11, 22],
            ..db_external_user(1, "oauth-banned", "K1")
        };
        assert!(
            !external_user_is_reconstructable(&user, Some(&logins(&[11, 22]))),
            "disabled external user must be preserved (not churned/re-enabled)"
        );
    }

    #[test]
    fn reconstructable_set_compare_is_order_and_dedup_safe() {
        // (v) set comparison: order-independent + dedup-safe.
        let user = IamUser {
            group_ids: vec![22, 11, 11], // unordered + duplicate
            ..db_external_user(1, "oauth-alice", "K1")
        };
        assert!(external_user_is_reconstructable(
            &user,
            Some(&logins(&[11, 22, 22]))
        ));
    }

    // --- diff_iam-level: external delete decision ---

    #[test]
    fn diff_deletes_reconstructable_external_user_absent_from_yaml() {
        // External user absent from YAML, only the mapping-rule group,
        // no direct perms → reconstructable → appears in users_to_delete.
        let (yaml, current) = okta_login(
            CurrentIam {
                users: vec![IamUser {
                    group_ids: vec![11],
                    ..db_external_user(5, "oauth-bob", "K_OB")
                }],
                groups: vec![db_group(11, "readers")],
                ..empty_db()
            },
            "oauth-bob",
            true,
        );
        let diff = diff_iam(&yaml, &current).unwrap();
        assert_eq!(diff.users_to_delete, vec![(5, "oauth-bob".to_string())]);
        // The cull is recorded as an EXTERNAL delete, so the unattended-startup
        // guard treats it as benign: local_user_delete_count() must be 0 (else a
        // declarative+OAuth deploy crash-loops on restart once anyone logs in).
        assert_eq!(diff.external_user_deletes, vec![5]);
        assert_eq!(
            diff.local_user_delete_count(),
            0,
            "a reconstructable-external cull must NOT count as a destructive local delete"
        );
    }

    #[test]
    fn local_user_delete_count_counts_only_non_external() {
        // Mixed: a local delete (id 7) + an external cull (id 5). Only the local
        // one is "destructive" for the startup refuse-to-start decision.
        let diff = IamDiff {
            users_to_delete: vec![(7, "alice".into()), (5, "oauth-bob".into())],
            external_user_deletes: vec![5],
            ..IamDiff::default()
        };
        assert_eq!(diff.local_user_delete_count(), 1);
    }

    #[test]
    fn diff_preserves_external_user_with_extra_group() {
        // Same external user but with an extra manually-added group
        // beyond the mapping-rule baseline → NOT in users_to_delete.
        let (yaml, current) = okta_login(
            CurrentIam {
                users: vec![IamUser {
                    group_ids: vec![11, 99], // 99 is manual
                    ..db_external_user(5, "oauth-bob", "K_OB")
                }],
                groups: vec![db_group(11, "readers"), db_group(99, "secret")],
                ..empty_db()
            },
            "oauth-bob",
            true,
        );
        let diff = diff_iam(&yaml, &current).unwrap();
        assert!(
            diff.users_to_delete.is_empty(),
            "external user with extra group must be preserved, got {:?}",
            diff.users_to_delete
        );
    }

    #[test]
    fn diff_preserves_external_user_with_direct_perms() {
        // External user with direct perms, groups == baseline → preserve.
        let (yaml, current) = okta_login(
            CurrentIam {
                users: vec![IamUser {
                    group_ids: vec![11],
                    permissions: vec![perm(&["write"], &["bucket/*"])],
                    ..db_external_user(5, "oauth-bob", "K_OB")
                }],
                groups: vec![db_group(11, "readers")],
                ..empty_db()
            },
            "oauth-bob",
            true,
        );
        let diff = diff_iam(&yaml, &current).unwrap();
        assert!(
            diff.users_to_delete.is_empty(),
            "external user with direct perms must be preserved, got {:?}",
            diff.users_to_delete
        );
    }

    #[test]
    fn diff_still_deletes_local_user_absent_from_yaml() {
        // Regression guard: a LOCAL user absent from YAML is still
        // deleted regardless of the external-preservation logic.
        let yaml = DeclarativeIam::default();
        let current = CurrentIam {
            users: vec![IamUser {
                group_ids: vec![11, 99],
                permissions: vec![perm(&["admin"], &["*"])],
                ..db_user(7, "local-carol", "K_LC")
            }],
            groups: vec![db_group(11, "readers"), db_group(99, "secret")],
            ..empty_db()
        };
        let diff = diff_iam(&yaml, &current).unwrap();
        assert_eq!(diff.users_to_delete, vec![(7, "local-carol".to_string())]);
    }

    #[test]
    fn diff_preserves_external_user_with_missing_baseline_entry() {
        // External user with groups but no identity → no login rebuilds it → preserved.
        let yaml = DeclarativeIam::default();
        let current = CurrentIam {
            users: vec![IamUser {
                group_ids: vec![11],
                ..db_external_user(5, "oauth-bob", "K_OB")
            }],
            groups: vec![db_group(11, "readers")],
            // no entry for user 5
            ..empty_db()
        };
        let diff = diff_iam(&yaml, &current).unwrap();
        assert!(
            diff.users_to_delete.is_empty(),
            "external user with no baseline + non-empty groups must be preserved"
        );
    }

    // ───── Provider-scoped baseline (data-loss regression) ────────────

    #[test]
    fn baseline_is_provider_filtered_not_unfiltered_preview() {
        // Drive the REAL computation (compute_external_baseline_groups)
        // against a multi-provider, provider-SCOPED rule set. This is
        // the gap: the baseline must mirror
        // what an actual login grants (provider-filtered evaluate_mappings),
        // NOT the unfiltered preview that would over-grant cross-provider
        // groups and silently delete a manually-added membership.
        use crate::config_db::auth_providers::{
            CreateAuthProviderRequest, CreateMappingRuleRequest,
        };
        use crate::config_db::ConfigDb;

        let db = ConfigDb::in_memory("test-pass").unwrap();

        // Two providers.
        let prov_a = db
            .create_auth_provider(&CreateAuthProviderRequest {
                name: "okta".parse().unwrap(),
                provider_type: "oidc".into(),
                enabled: true,
                priority: 0,
                display_name: None,
                client_id: None,
                client_secret: None,
                issuer_url: None,
                scopes: default_scopes(),
                extra_config: None,
            })
            .unwrap();
        let prov_b = db
            .create_auth_provider(&CreateAuthProviderRequest {
                name: "google".parse().unwrap(),
                provider_type: "oidc".into(),
                enabled: true,
                priority: 0,
                display_name: None,
                client_id: None,
                client_secret: None,
                issuer_url: None,
                scopes: default_scopes(),
                extra_config: None,
            })
            .unwrap();

        // Two groups: 'eng' (granted by provider A's rule), 'staff'
        // (granted by provider B's rule).
        let grp_eng = db.test_iam().create_group("eng", "", &[]).unwrap().0;
        let grp_staff = db.test_iam().create_group("staff", "", &[]).unwrap().0;

        // Rule A scoped to provider A → eng. Rule B scoped to provider B
        // → staff. BOTH would match the email by domain; only the
        // provider filter keeps them apart.
        db.test_iam()
            .create_group_mapping_rule(&CreateMappingRuleRequest {
                provider_id: Some(prov_a.id),
                priority: 10,
                match_type: "email_domain".into(),
                match_field: "email".into(),
                match_value: "corp.example".into(),
                group_id: grp_eng.id,
            })
            .unwrap();
        db.test_iam()
            .create_group_mapping_rule(&CreateMappingRuleRequest {
                provider_id: Some(prov_b.id),
                priority: 10,
                match_type: "email_domain".into(),
                match_field: "email".into(),
                match_value: "corp.example".into(),
                group_id: grp_staff.id,
            })
            .unwrap();

        // External user with an identity ONLY on provider B.
        let user = db
            .test_iam()
            .create_external_user("oauth-bob", "AKEXTBOB0001", "secret-bob-12")
            .unwrap();
        db.create_external_identity(
            user.id,
            prov_b.id,
            "bob-sub-200",
            Some("bob@corp.example"),
            Some("Bob"),
            None,
            true,
        )
        .unwrap();

        // Manual extra membership in 'eng' (the cross-provider group) —
        // the kind of grant an admin adds via POST /groups/:id/members.
        db.test_iam()
            .add_user_to_group(
                &crate::api::admin::row_version::CheckedRow::for_tests(grp_eng.id),
                user.id,
            )
            .unwrap();

        let current = load_current_iam(&db).unwrap();
        let yaml = DeclarativeIam {
            auth_providers: current
                .auth_providers
                .iter()
                .map(|p| declarative_provider(p, true))
                .collect(),
            ..Default::default()
        };
        let baseline = external_logins(&yaml, &current);

        let got: std::collections::BTreeSet<i64> = baseline
            .get(&user.id)
            .map(|l| l.groups.clone())
            .unwrap_or_default()
            .into_iter()
            .collect();
        let expected: std::collections::BTreeSet<i64> = [grp_staff.id].into_iter().collect();
        assert_eq!(
            got, expected,
            "baseline must be the provider-B-scoped grant {{staff}} only — NOT \
             {{eng,staff}} from the unfiltered preview path"
        );

        // End-to-end through the helper: actual groups = {eng, staff},
        // baseline = {staff} → NOT reconstructable → must be PRESERVED.
        let user_loaded = db.get_user_by_id(user.id).unwrap();
        assert!(
            !external_user_is_reconstructable(&user_loaded, baseline.get(&user.id)),
            "user with a manual cross-provider group beyond the real-login \
             baseline must be preserved (not deleted)"
        );
    }

    #[test]
    fn baseline_excludes_disabled_provider_rules() {
        // M3 (data-loss regression): a DISABLED provider can never authenticate
        // a login (ExternalAuthManager::rebuild skips it), so its mapping-rule
        // groups must NOT enter the baseline. If they did, an external user
        // whose ONLY membership came from that disabled provider would look
        // "reconstructable" and be DELETED — but a real login could never
        // rebuild them, so the deletion is permanent state loss.
        use crate::config_db::auth_providers::{
            CreateAuthProviderRequest, CreateMappingRuleRequest,
        };
        use crate::config_db::ConfigDb;

        let db = ConfigDb::in_memory("test-pass").unwrap();

        // One DISABLED provider whose rule would grant 'eng'.
        let prov = db
            .create_auth_provider(&CreateAuthProviderRequest {
                name: "legacy-okta".parse().unwrap(),
                provider_type: "oidc".into(),
                enabled: false, // ← disabled: login through it is impossible
                priority: 0,
                display_name: None,
                client_id: None,
                client_secret: None,
                issuer_url: None,
                scopes: default_scopes(),
                extra_config: None,
            })
            .unwrap();
        let grp_eng = db.test_iam().create_group("eng", "", &[]).unwrap().0;
        db.test_iam()
            .create_group_mapping_rule(&CreateMappingRuleRequest {
                provider_id: Some(prov.id),
                priority: 10,
                match_type: "email_domain".into(),
                match_field: "email".into(),
                match_value: "corp.example".into(),
                group_id: grp_eng.id,
            })
            .unwrap();

        // External user provisioned (historically) through the now-disabled
        // provider, member of 'eng'.
        let user = db
            .test_iam()
            .create_external_user("oauth-carol", "AKEXTCAR0001", "secret-carol1")
            .unwrap();
        db.create_external_identity(
            user.id,
            prov.id,
            "carol-sub-1",
            Some("carol@corp.example"),
            Some("Carol"),
            None,
            true,
        )
        .unwrap();
        db.test_iam()
            .add_user_to_group(
                &crate::api::admin::row_version::CheckedRow::for_tests(grp_eng.id),
                user.id,
            )
            .unwrap();

        let current = load_current_iam(&db).unwrap();
        let yaml = DeclarativeIam {
            auth_providers: current
                .auth_providers
                .iter()
                .map(|p| declarative_provider(p, false))
                .collect(),
            ..Default::default()
        };
        let baseline = external_logins(&yaml, &current);

        // The disabled provider's rule must NOT contribute → empty baseline.
        let got = baseline.get(&user.id).cloned().unwrap_or_default();
        assert!(
            got.groups.is_empty() && !got.all_enabled,
            "disabled provider's rule must not enter the baseline, got {got:?}"
        );

        // actual = {eng}, baseline = {} → NOT reconstructable → PRESERVED.
        let user_loaded = db.get_user_by_id(user.id).unwrap();
        assert!(
            !external_user_is_reconstructable(&user_loaded, Some(&got)),
            "external user reachable only via a disabled provider must be preserved"
        );
    }

    // ───── #71: full-IAM export/import round-trip fidelity ───────────

    #[test]
    fn export_carries_auth_source_and_identities() {
        use crate::config_db::auth_providers::CreateAuthProviderRequest;
        use crate::config_db::ConfigDb;
        let db = ConfigDb::in_memory("test-pass").unwrap();

        let provider = db
            .create_auth_provider(&CreateAuthProviderRequest {
                name: "okta".parse().unwrap(),
                provider_type: "oidc".into(),
                enabled: true,
                priority: 0,
                display_name: None,
                client_id: None,
                client_secret: Some("cs".into()),
                issuer_url: None,
                scopes: "openid".into(),
                extra_config: None,
            })
            .unwrap();
        let user = db
            .test_iam()
            .create_external_user("dana@example.com", "AKIADANA", "sk-dana")
            .unwrap();
        db.create_external_identity(
            user.id,
            provider.id,
            "sub-123",
            Some("dana@example.com"),
            Some("Dana"),
            Some(&serde_json::json!({"sub": "sub-123"})),
            true,
        )
        .unwrap();

        let snapshot = export_as_declarative_inner(&db, true).unwrap();
        let exported_user = snapshot
            .users
            .iter()
            .find(|u| u.name == "dana@example.com")
            .expect("external user exported");
        assert_eq!(
            exported_user.auth_source.as_deref(),
            Some("external"),
            "provenance must ride the export"
        );
        assert_eq!(snapshot.external_identities.len(), 1);
        let ident = &snapshot.external_identities[0];
        assert_eq!(ident.user, "dana@example.com");
        assert_eq!(ident.provider, "okta");
        assert_eq!(ident.subject, "sub-123");
        assert_eq!(ident.email_verified, Some(true));

        // Redacted export: bindings dropped (raw_claims can carry IdP PII).
        let redacted = export_as_declarative_inner(&db, false).unwrap();
        assert!(redacted.external_identities.is_empty());
    }

    #[test]
    fn import_restores_binding_and_auth_source_after_wipe() {
        use crate::config_db::auth_providers::CreateAuthProviderRequest;
        use crate::config_db::ConfigDb;
        // Source DB: provider + external user + binding.
        let source = ConfigDb::in_memory("test-pass").unwrap();
        let provider = source
            .create_auth_provider(&CreateAuthProviderRequest {
                name: "okta".parse().unwrap(),
                provider_type: "oidc".into(),
                enabled: true,
                priority: 0,
                display_name: None,
                client_id: None,
                client_secret: Some("cs".into()),
                issuer_url: Some("https://okta.example.com".into()),
                scopes: "openid".into(),
                extra_config: None,
            })
            .unwrap();
        let user = source
            .test_iam()
            .create_external_user("dana@example.com", "AKIADANA", "sk-dana")
            .unwrap();
        source
            .create_external_identity(
                user.id,
                provider.id,
                "sub-123",
                Some("dana@example.com"),
                None,
                None,
                true,
            )
            .unwrap();
        let snapshot = export_as_declarative_inner(&source, true).unwrap();

        // Wipe: a brand-new DB. Import the snapshot via the real orchestrator.
        let restored = ConfigDb::in_memory("test-pass2").unwrap();
        let stats = reconcile_declarative_iam(
            &restored.test_iam(),
            &snapshot,
            crate::config_sections::IamMode::Gui,
        )
        .unwrap();
        assert!(stats.external_identities_applied >= 1);

        // auth_source survived the round-trip as external, not local.
        let reuser = restored
            .get_user_by_access_key("AKIADANA")
            .expect("user restored")
            .expect("user restored");
        assert_eq!(reuser.auth_source, "external");

        // The binding is restorable by (provider, subject) — the exact
        // lookup the OAuth callback performs — so the next login finds
        // the user instead of provisioning a duplicate.
        let reprovider = restored
            .get_auth_provider_by_name("okta")
            .unwrap()
            .expect("provider restored");
        let ident = restored
            .find_link_for_tests(reprovider.id, "sub-123")
            .unwrap()
            .expect("binding restored");
        assert_eq!(ident.user_id, reuser.id);
        assert_eq!(ident.email.as_deref(), Some("dana@example.com"));

        // Idempotency: re-importing must be a TRUE no-op — no user churn,
        // no binding churn (a bindings-only recount would push config sync
        // and break the documented round-trippability, #71 review).
        let stats2 = reconcile_declarative_iam(
            &restored.test_iam(),
            &snapshot,
            crate::config_sections::IamMode::Gui,
        )
        .unwrap();
        assert_eq!(stats2.users_created.len(), 0);
        assert_eq!(
            stats2.external_identities_applied, 0,
            "unchanged bindings must not count as applied"
        );
        assert!(
            stats2.is_noop(),
            "re-apply of an unchanged export is a no-op"
        );
        let all = restored.list_external_identities().unwrap();
        assert_eq!(all.len(), 1, "upsert keyed on (provider, subject)");
    }

    #[test]
    fn duplicate_user_name_is_detected() {
        // The reporter's case: one local + one external record with the same
        // display name, different access keys. The name-keyed reconciler
        // cannot represent it, so the export must refuse (tested here on the
        // pure detector; the handler maps it to 409).
        let snapshot = DeclarativeIam {
            users: vec![
                DeclarativeUser {
                    name: "dana@example.com".into(),
                    access_key_id: "AKIALOCAL".into(),
                    ..yu("dana@example.com", "AKIALOCAL")
                },
                DeclarativeUser {
                    name: "dana@example.com".into(),
                    access_key_id: "AKIAEXTERNAL".into(),
                    auth_source: Some("external".into()),
                    ..yu("dana@example.com", "AKIAEXTERNAL")
                },
            ],
            ..Default::default()
        };
        assert_eq!(duplicate_user_name(&snapshot), Some("dana@example.com"));
        let unique = DeclarativeIam {
            users: vec![yu("a", "KA"), yu("b", "KB")],
            ..Default::default()
        };
        assert_eq!(duplicate_user_name(&unique), None);
    }

    #[test]
    fn yaml_cannot_downgrade_an_external_user_to_local() {
        // The promotion guard's symmetric twin: explicit `local` on an
        // existing external row is rejected, so provenance stays DB-owned.
        let yaml = DeclarativeIam {
            users: vec![DeclarativeUser {
                auth_source: Some("local".into()),
                ..yu("oauth-bob", "K_OB")
            }],
            ..Default::default()
        };
        let current = CurrentIam {
            users: vec![db_external_user(5, "oauth-bob", "K_OB")],
            ..empty_db()
        };
        let err = diff_iam(&yaml, &current).unwrap_err();
        assert!(
            err.contains("a sign-in created the user"),
            "downgrade must be rejected before any write: {err}"
        );
    }

    #[test]
    fn import_rejects_identity_referencing_unknown_user() {
        let yaml = DeclarativeIam {
            external_identities: vec![DeclarativeExternalIdentity {
                user: "ghost".into(),
                provider: "okta".into(),
                issuer: "https://idp.example.com".into(),
                subject: "sub-1".into(),
                email: None,
                display_name: None,
                email_verified: None,
                raw_claims: None,
            }],
            ..Default::default()
        };
        let err = diff_iam(&yaml, &empty_db()).unwrap_err();
        assert!(
            err.contains("unknown user 'ghost'"),
            "validation must fail before any DB write: {err}"
        );
    }

    /// The preview of the instance's own export counts no binding: a binding
    /// on the same user is not a change, whatever its facts (the import writes
    /// facts only with a new link); one on another user is.
    #[test]
    fn only_changed_bindings_enter_the_diff() {
        let stored = DeclarativeExternalIdentity {
            user: "dana".into(),
            provider: "corp".into(),
            issuer: "https://idp.example.com".into(),
            subject: "sub-dana".into(),
            email: Some("dana@example.com".into()),
            display_name: None,
            email_verified: Some(false),
            raw_claims: Some(serde_json::json!({ "hd": "example.com" })),
        };
        let current = CurrentIam {
            users: vec![db_user(1, "dana", "AKDANA")],
            external_identities: vec![stored.clone()],
            ..empty_db()
        };
        let yaml = |ident: DeclarativeExternalIdentity| {
            DeclarativeIam {
            users: vec![yu("dana", "AKDANA")],
            auth_providers: vec![serde_yaml::from_str(
                "{ name: corp, provider_type: oidc, issuer_url: 'https://idp.example.com', client_secret: cs }",
            )
            .unwrap()],
            external_identities: vec![ident],
            ..Default::default()
        }
        };
        // An absent email_verified is the stored `false`.
        let same = DeclarativeExternalIdentity {
            email_verified: None,
            ..stored.clone()
        };
        let diff = diff_iam(&yaml(same), &current).unwrap();
        assert!(diff.external_identities.is_empty(), "{diff:?}");
        let facts = DeclarativeExternalIdentity {
            email: Some("dana@corp.example.com".into()),
            ..stored.clone()
        };
        let diff = diff_iam(&yaml(facts), &current).unwrap();
        assert!(diff.external_identities.is_empty(), "{diff:?}");
        let moved = DeclarativeExternalIdentity {
            user: "other".into(),
            ..stored
        };
        assert!(!binding_is_stored(&moved, &current.external_identities[0]));
    }

    #[test]
    fn hand_authored_yaml_never_touches_bindings() {
        // Empty external_identities (hand-authored YAML) + a DB that HAS
        // bindings: diff carries none, nothing is deleted on apply.
        let yaml = DeclarativeIam::default();
        let diff = diff_iam(&yaml, &empty_db()).unwrap();
        assert!(diff.external_identities.is_empty());
    }
    // ───── #71 review follow-ups ─────────────────────────────────────

    #[test]
    fn rotation_silent_on_auth_source_keeps_external_provenance() {
        // A secret rotation (non-empty YAML secret) must not bypass the
        // auth_source preservation: an external row stays external.
        let yaml = DeclarativeIam {
            users: vec![DeclarativeUser {
                secret_access_key: "rotated".into(),
                auth_source: Some("external".into()),
                ..yu("oauth-bob", "K_OB")
            }],
            ..Default::default()
        };
        let current = CurrentIam {
            users: vec![db_external_user(5, "oauth-bob", "K_OB")],
            ..empty_db()
        };
        let diff = diff_iam(&yaml, &current).unwrap();
        let (_, desired) = diff
            .users_to_update
            .first()
            .expect("rotation must produce an update");
        assert_eq!(
            desired.auth_source.as_deref(),
            Some("external"),
            "rotation must preserve external provenance"
        );
        assert_eq!(desired.secret_access_key, "rotated");
    }

    #[test]
    fn yaml_cannot_promote_an_existing_local_user_to_external() {
        // The unattended-startup guard refuses on local-user deletes. If YAML
        // could mark a local row external, a later removal would take the
        // benign external-cull path and the guard would never fire.
        let yaml = DeclarativeIam {
            users: vec![DeclarativeUser {
                auth_source: Some("external".into()),
                ..yu("alice", "AKIA1")
            }],
            ..Default::default()
        };
        let current = CurrentIam {
            users: vec![db_user(7, "alice", "AKIA1")],
            ..empty_db()
        };
        let err = diff_iam(&yaml, &current).unwrap_err();
        assert!(
            err.contains("local user as external"),
            "promotion must be rejected before any write: {err}"
        );
    }

    #[test]
    fn rejected_auth_source_value_is_an_error() {
        let yaml = DeclarativeIam {
            users: vec![DeclarativeUser {
                auth_source: Some("oauth".into()),
                ..yu("alice", "AKIA1")
            }],
            ..Default::default()
        };
        let err = diff_iam(&yaml, &empty_db()).unwrap_err();
        assert!(err.contains("auth_source must be"), "{err}");
    }

    #[test]
    fn reconcile_stats_bindings_only_is_not_a_noop() {
        let stats = ReconcileStats {
            external_identities_applied: 1,
            ..Default::default()
        };
        assert!(
            !stats.is_noop(),
            "a bindings-only import writes rows and must push config sync"
        );
        assert!(stats.summary_line().contains("external_identities=1"));
    }
}
