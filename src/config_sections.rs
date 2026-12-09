// SPDX-License-Identifier: BUSL-1.1

//! Sectioned configuration shape for Phase 3 of the progressive-disclosure
//! refactor.
//!
//! This module exists as a *serde boundary only*. It gives the on-disk YAML
//! format a new four-section layout:
//!
//! ```yaml
//! admission: ...
//! access:    ...
//! storage:   ...
//! advanced:  ...
//! ```
//!
//! without changing [`crate::config::Config`]'s in-memory field layout —
//! which has hundreds of call sites across the codebase reading
//! `cfg.max_delta_ratio`, `cfg.backend`, etc.
//!
//! # How it works
//!
//! `Config::from_yaml_str` classifies the root keys: sectioned, flat
//! (`FLAT_ROOT_KEYS`), or mixed (an error). Both shapes produce the same
//! in-memory `Config`. Serialization always emits the sectioned shape
//! (via [`SectionedConfig::from_flat`] + `to_string`). One field map
//! (`config_projection!`) generates both projections.
//!
//! # Why not `#[serde(flatten)]`?
//!
//! The original plan suggested wrapping each section in a `#[serde(flatten)]`
//! struct, but `flatten` only projects one wire shape onto one in-memory
//! shape — it does not support "accept either flat OR sectioned YAML".
//!
//! # Features layered on the section types
//!
//! - Phase 3b.1: shorthand deserializers (`storage: { s3: URL, ... }` /
//!   `{ filesystem: PATH, ... }`) + per-bucket `public: true` that
//!   compiles to `public_prefixes: [""]`. See
//!   [`StorageSection::normalize`] / [`crate::bucket_policy::BucketPolicyConfig::normalize`].
//! - Phase 3b.2.a/b: operator-authored admission blocks
//!   ([`AdmissionSection::blocks`]) with deny/reject/allow-anonymous
//!   actions. The evaluator dispatches these live; see
//!   [`crate::admission`].
//! - Phase 3c.1/3c.2: `access.iam_mode: gui | declarative` toggle
//!   gating admin-API IAM mutation routes; see [`IamMode`] and
//!   [`crate::api::admin::auth::require_not_declarative`](crate::api::admin::require_not_declarative).
//!
//! Still pending:
//! - Phase 3c.3: the reconciler (sync-diff DB ↔ YAML on apply when
//!   mode is declarative).
//! - Phase 3d: group presets expanding to IAM policy documents.

use crate::bucket_policy::BucketPolicyConfig;
use crate::config::{BackendConfig, DefaultsVersion, NamedBackendConfig, TlsConfig};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;
use std::net::SocketAddr;

/// Sectioned YAML shape. Converts to/from [`crate::config::Config`] via
/// [`SectionedConfig::from_flat`] / [`SectionedConfig::into_flat`] —
/// never held in memory by the server.
///
/// Top-level `defaults` is kept at the root (not a section) because it's
/// metadata about the whole document, not any one concern.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct SectionedConfig {
    /// Pinned defaults posture — omitted when the server-current default.
    #[serde(
        default,
        rename = "defaults",
        skip_serializing_if = "DefaultsVersion::is_default"
    )]
    pub defaults_version: DefaultsVersion,

    /// Admission-chain blocks. Operator-authored rules (deny / reject /
    /// allow-anonymous) that fire BEFORE the synthesized public-prefix
    /// blocks derived from `storage.buckets[*].public_prefixes`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admission: Option<AdmissionSection>,

    /// Who can authenticate. Carries the legacy SigV4 credential pair,
    /// the authentication-mode selector, and `iam_mode: gui | declarative`
    /// (Phase 3c). OAuth providers and IAM users stay in the encrypted
    /// DB until the Phase 3c.3 reconciler makes YAML authoritative.
    #[serde(default, skip_serializing_if = "is_access_default")]
    pub access: AccessSection,

    /// Where data lives: backend(s) + per-bucket overrides.
    #[serde(default, skip_serializing_if = "is_storage_default")]
    pub storage: StorageSection,

    /// Process-level knobs: listen address, caches, TLS, log level, etc.
    #[serde(default, skip_serializing_if = "is_advanced_default")]
    pub advanced: AdvancedSection,
}

/// Admission chain authoring surface. Holds the operator-facing wire
/// format for admission blocks; the evaluator dispatches these live
/// (Phase 3b.2.b) AHEAD of the synthesised public-prefix blocks
/// derived from `storage.buckets[*].public_prefixes`.
///
/// An empty [`AdmissionSection`] (no `blocks:` field) round-trips as a
/// default — the admission chain is then exclusively synthesised from
/// bucket public_prefixes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct AdmissionSection {
    /// Operator-authored admission blocks. Evaluated in order before
    /// the synthesised public-prefix blocks; first match wins (RRR
    /// semantics). Supported actions: `allow-anonymous`, `deny`,
    /// `reject { type: reject, status, message }`, `continue`.
    /// See [`crate::admission::AdmissionBlockSpec`] for the full
    /// match-predicate schema (method / source_ip_list / bucket /
    /// path_glob / authenticated).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocks: Vec<crate::admission::AdmissionBlockSpec>,
}

/// Authentication sources and IAM state.
///
/// Phase 3c.1 introduces [`AccessSection::iam_mode`]:
///
/// - `Gui` (default) — the encrypted IAM DB is the source of truth
///   for users, groups, OAuth providers, and mapping rules. Runtime
///   IAM changes go through the admin GUI (or admin API); the YAML
///   `access:` section holds ONLY the legacy SigV4 credential pair
///   and the authentication-mode selector.
/// - `Declarative` — the YAML document is the source of truth. The
///   reconciler (Phase 3c.3) sync-diffs the DB to YAML on every
///   `apply`; admin-API mutations on users/groups/providers return
///   403 (Phase 3c.2).
///
/// The enum is deliberately serde-case-insensitive: `gui`, `Gui`,
/// and `GUI` all parse. Default is `Gui` so existing deployments
/// silently get the status-quo behavior; operators explicitly opt
/// into `declarative` by setting the field.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct AccessSection {
    /// GUI vs declarative IAM mode selector. See [`IamMode`].
    #[serde(default, skip_serializing_if = "IamMode::is_default")]
    pub iam_mode: IamMode,

    /// Explicit auth-mode selector: `"none"` for open access; absent
    /// means "auto-detect from credentials".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authentication: Option<String>,

    /// Legacy proxy SigV4 credentials (the "bootstrap admin" key).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_key_id: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_access_key: Option<String>,

    // ── Phase 3c.3: declarative-mode IAM state ──
    //
    // These four fields are consulted BY THE RECONCILER only when
    // `iam_mode == Declarative`. In `Gui` mode they are tolerated
    // (validation still runs) but never applied — the DB remains
    // source of truth.
    /// IAM users as declared in YAML. References groups by NAME.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub iam_users: Vec<crate::iam::DeclarativeUser>,
    /// IAM groups as declared in YAML.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub iam_groups: Vec<crate::iam::DeclarativeGroup>,
    /// External auth providers (OIDC/OAuth) as declared in YAML.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auth_providers: Vec<crate::iam::DeclarativeAuthProvider>,
    /// OAuth group-mapping rules as declared in YAML. References
    /// providers + groups by NAME.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub group_mapping_rules: Vec<crate::iam::DeclarativeMappingRule>,
    /// OAuth login bindings (user ↔ IdP subject). Emitted only by the
    /// full-IAM export; hand-authored YAML leaves this empty and the
    /// reconciler then never touches existing bindings (#71).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external_identities: Vec<crate::iam::DeclarativeExternalIdentity>,
}

/// Source-of-truth selector for IAM state. See
/// [`AccessSection::iam_mode`] for semantics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "kebab-case")]
pub enum IamMode {
    /// DB is the source of truth. Runtime IAM CRUD through the GUI /
    /// admin API mutates the DB. YAML `access.iam_users` / `iam_groups` /
    /// `auth_providers` / `group_mapping_rules` are validated but never
    /// applied in this mode, not even to an empty DB.
    #[default]
    Gui,
    /// YAML is the source of truth. The reconciler rebuilds the DB to
    /// match the YAML on every `apply`; admin-API mutations on
    /// users/groups/providers return 403.
    Declarative,
}

impl IamMode {
    /// `skip_serializing_if` helper: omit the field when it equals the
    /// server-current default. Keeps the exported YAML minimal so
    /// default deployments don't grow an `iam_mode: gui` line.
    pub(crate) fn is_default(&self) -> bool {
        matches!(self, IamMode::Gui)
    }
}

/// Backends + per-bucket overrides.
///
/// # Shorthand forms (Phase 3b.1)
///
/// The section accepts two compact forms in addition to the full-length
/// `backend:` sub-map. Operators who run a single backend can write:
///
/// ```yaml
/// storage:
///   s3: https://example.com       # endpoint URL; triggers S3 backend
///   region: eu-central-1          # optional (default us-east-1)
///   access_key_id: AKIA...        # optional
///   secret_access_key: ...        # optional
///   buckets: { ... }
/// ```
///
/// or
///
/// ```yaml
/// storage:
///   filesystem: /var/dgp          # path; triggers filesystem backend
///   buckets: { ... }
/// ```
///
/// The shorthand fields expand into [`BackendConfig`] at load time via
/// [`StorageSection::normalize`]. Only one of `backend:` / `s3:` /
/// `filesystem:` may be set; mixing them is rejected as operator error.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct StorageSection {
    /// Default (legacy) single backend. Compatible with existing
    /// one-backend deployments.
    #[serde(default, skip_serializing_if = "is_backend_default")]
    pub backend: BackendConfig,

    /// Per-backend encryption config for the singleton `backend` above.
    /// Ignored when `backends` (the list) is non-empty — in that case
    /// each named entry's own `encryption` field applies.
    #[serde(default, skip_serializing_if = "crate::config::is_default_encryption")]
    pub backend_encryption: crate::config::BackendEncryptionConfig,

    /// Named backends for multi-backend routing. When non-empty, the
    /// legacy `backend` field is ignored at runtime.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub backends: Vec<NamedBackendConfig>,

    /// Name of the default backend when `backends` is populated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_backend: Option<String>,

    /// Per-bucket compression / quota / public-prefix overrides.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub buckets: BTreeMap<String, BucketPolicyConfig>,

    // ── Shorthand fields ─────────────────────────────────────────────
    //
    // These never appear in the canonical export — they are operator-
    // authoring conveniences only. [`normalize`] empties them after
    // expanding into [`backend`].
    /// Shorthand: S3 endpoint URL. Expanding this sets `backend` to a
    /// `BackendConfig::S3` with this endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub s3: Option<String>,

    /// Shorthand: filesystem path. Expanding this sets `backend` to a
    /// `BackendConfig::Filesystem` with this path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filesystem: Option<std::path::PathBuf>,

    /// Optional companion to `s3:` — AWS region (default `us-east-1`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,

    /// Optional companion to `s3:` — access key id. Absent = use the
    /// environment / IAM instance profile per the AWS SDK's chain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_key_id: Option<String>,

    /// Optional companion to `s3:` — secret access key. Must be set
    /// together with `access_key_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_access_key: Option<String>,

    /// Optional companion to `s3:` — force path-style addressing.
    /// Default `true` (MinIO-compatible). Set `false` for AWS-native
    /// virtual-hosted-style.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub force_path_style: Option<bool>,

    /// Lazy bucket replication configuration. Current execution is
    /// explicit run-now via the admin API / GUI; interval and due-state
    /// fields are retained so a periodic worker can be added without
    /// changing the rule shape. Copies go through the engine so
    /// encryption + delta compression stay transparent. See
    /// `docs/product/reference/replication.md` and the YAML schema at
    /// `deltaglider_proxy.example.yaml`.
    #[serde(default, skip_serializing_if = "is_default_replication")]
    pub replication: ReplicationConfig,

    /// Object lifecycle expiration. v1 is delete-only and deliberately
    /// disabled by default; operators can preview or run a named rule
    /// explicitly through the admin API, and the background scheduler only
    /// acts when this master switch and each rule are enabled.
    #[serde(default, skip_serializing_if = "is_default_lifecycle")]
    pub lifecycle: LifecycleConfig,
}

/// Skip emitting `replication:` from canonical YAML exports when it's
/// the default (empty rules list with default replication controls).
pub(crate) fn is_default_replication(r: &ReplicationConfig) -> bool {
    r == &ReplicationConfig::default()
}

/// Skip emitting `lifecycle:` from canonical YAML exports when it is inert.
pub(crate) fn is_default_lifecycle(l: &LifecycleConfig) -> bool {
    l == &LifecycleConfig::default()
}

/// `advanced.jobs`: ONE lease setting for the leases that maintenance
/// jobs, lifecycle rules, parity audits and rule deletes take. A field left
/// unset keeps each subsystem's own default ([`LeaseTiming`]). Replication
/// keeps its own `replication.lease_ttl` / `heartbeat_interval`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JobsConfig {
    /// How long one renewal holds a job lease (humantime, min `15s`). A dead
    /// runner's job becomes claimable after this. Unset: 60s for maintenance
    /// and rule deletes, 5m for lifecycle, 30m for parity audits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_ttl: Option<String>,

    /// How often a running job renews its lease (humantime, min `5s`, below
    /// `lease_ttl`). Unset: a third of `lease_ttl` when that is set, else
    /// each subsystem's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heartbeat_interval: Option<String>,
}

pub(crate) fn is_default_jobs(j: &JobsConfig) -> bool {
    j == &JobsConfig::default()
}

/// A job lease: how long one renewal holds it, and how often it renews.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeaseTiming {
    pub ttl_secs: i64,
    pub heartbeat_secs: i64,
}

impl LeaseTiming {
    /// Each subsystem's default: the values before `advanced.jobs` existed.
    pub const MAINTENANCE: Self = Self {
        ttl_secs: 60,
        heartbeat_secs: 20,
    };
    /// Lifecycle runs hourly and does full prefix scans, so its lease is
    /// 5x longer than maintenance's: a peer does not steal it mid-run.
    pub const LIFECYCLE: Self = Self {
        ttl_secs: 300,
        heartbeat_secs: 60,
    };
    /// A parity audit lists both sides in full.
    pub const PARITY: Self = Self {
        ttl_secs: 1800,
        heartbeat_secs: 600,
    };
    /// A rule delete only bounds a crash mid-purge (a persist plus a few
    /// DB deletes); it never renews.
    pub const RULE_DELETE: Self = Self {
        ttl_secs: 60,
        heartbeat_secs: 20,
    };
}

/// Pure: a job-lease duration in whole seconds, or `None` when the value
/// does not parse or is below `min_secs` (`validate_jobs` warns for both).
fn job_lease_secs(value: Option<&str>, min_secs: u64) -> Option<i64> {
    let d = humantime::parse_duration(value?).ok()?;
    (d.as_secs() >= min_secs).then(|| d.as_secs().min(i64::MAX as u64) as i64)
}

impl JobsConfig {
    /// Pure: the lease timing of a subsystem whose own default is `default`.
    /// The heartbeat always stays below the TTL (else half the TTL).
    pub fn lease_timing(&self, default: LeaseTiming) -> LeaseTiming {
        let ttl = job_lease_secs(self.lease_ttl.as_deref(), MIN_LEASE_TTL_SECS);
        let ttl_secs = ttl.unwrap_or(default.ttl_secs);
        let heartbeat_secs = job_lease_secs(
            self.heartbeat_interval.as_deref(),
            MIN_HEARTBEAT_INTERVAL_SECS,
        )
        .unwrap_or(match ttl {
            Some(t) => (t / 3).max(1),
            None => default.heartbeat_secs,
        });
        LeaseTiming {
            ttl_secs,
            heartbeat_secs: if heartbeat_secs < ttl_secs {
                heartbeat_secs
            } else {
                (ttl_secs / 2).max(1)
            },
        }
    }
}

/// Config-check warnings for `advanced.jobs`. A value that the warning
/// names is ignored at run time (the subsystem default applies).
pub fn validate_jobs(cfg: &JobsConfig) -> Vec<String> {
    let mut warnings = Vec::new();
    for (label, value, min) in [
        (
            "advanced.jobs.lease_ttl",
            &cfg.lease_ttl,
            MIN_LEASE_TTL_SECS,
        ),
        (
            "advanced.jobs.heartbeat_interval",
            &cfg.heartbeat_interval,
            MIN_HEARTBEAT_INTERVAL_SECS,
        ),
    ] {
        let Some(v) = value.as_deref() else { continue };
        match humantime::parse_duration(v) {
            Ok(d) if d.as_secs() < min => warnings.push(format!(
                "{label}={v} is below the minimum {min}s; the default applies"
            )),
            Ok(_) => {}
            Err(e) => warnings.push(format!(
                "{label}={v} is not a valid humantime duration ({e}); the default applies"
            )),
        }
    }
    if let (Some(ttl), Some(hb)) = (
        job_lease_secs(cfg.lease_ttl.as_deref(), MIN_LEASE_TTL_SECS),
        job_lease_secs(
            cfg.heartbeat_interval.as_deref(),
            MIN_HEARTBEAT_INTERVAL_SECS,
        ),
    ) {
        if hb >= ttl {
            warnings.push(format!(
                "advanced.jobs.heartbeat_interval must be lower than advanced.jobs.lease_ttl; \
                 half the TTL ({}s) applies",
                (ttl / 2).max(1)
            ));
        }
    }
    warnings
}

/// Global replication controls + the rules list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ReplicationConfig {
    /// Master kill-switch for replication. Defaults to `true`; when
    /// false, run-now refuses to copy even if rules exist.
    #[serde(default = "default_replication_enabled")]
    pub enabled: bool,

    /// Scheduler wake interval. Parsed via humantime. Defaults to `30s`.
    /// Minimum enforced at config load time (`5s`) to prevent scheduler
    /// thrash.
    #[serde(default = "default_tick_interval")]
    pub tick_interval: String,

    /// Per-rule lease TTL used by scheduler/run-now single-flight guard.
    /// Defaults to `300s`; failed replicas can be replaced after this
    /// expires. Replication's own setting: `advanced.jobs` does not apply.
    #[serde(default = "default_lease_ttl")]
    pub lease_ttl: String,

    /// How often long-running rules renew their lease. Defaults to `60s`.
    #[serde(default = "default_heartbeat_interval")]
    pub heartbeat_interval: String,

    /// Per-rule failure ring bound. When a rule accumulates more than
    /// this number of per-object failures, the oldest are dropped.
    #[serde(default = "default_max_failures")]
    pub max_failures_retained: u32,

    /// Per-object copy timeout (humantime). Bounds a stalled copy so it fails
    /// fast instead of hanging until lease lapse. `0s` disables. Default `30m`.
    #[serde(default = "default_object_timeout")]
    pub object_timeout: String,

    /// After this many CONSECUTIVE failed runs, a single object is skipped so a
    /// poison object can't re-block the queue head. `0` = never. Default `5`.
    #[serde(default = "default_object_skip_after_failures")]
    pub object_skip_after_failures: u32,

    /// Concurrent objects copied per run (rclone `--transfers`). Objects
    /// within a page run concurrently; the page boundary is the barrier.
    /// `1` disables object concurrency. Default `4`.
    #[serde(default = "default_transfers")]
    pub transfers: u32,

    /// In-flight parts per streaming multipart object copy (Phase B). Memory
    /// bound is O(upload_concurrency × part_size). Default `4`.
    #[serde(default = "default_upload_concurrency")]
    pub upload_concurrency: u32,

    /// Concurrent directory listings during the reconcile walk. Copies stay
    /// bounded by `transfers` regardless. Default `4`.
    #[serde(default = "default_dir_concurrency")]
    pub dir_concurrency: u32,

    /// Replication rules. Each rule describes a source → destination
    /// copy with its own interval and filters. Empty by default.
    #[serde(default)]
    pub rules: Vec<ReplicationRule>,
}

impl Default for ReplicationConfig {
    fn default() -> Self {
        Self {
            enabled: default_replication_enabled(),
            tick_interval: default_tick_interval(),
            lease_ttl: default_lease_ttl(),
            heartbeat_interval: default_heartbeat_interval(),
            max_failures_retained: default_max_failures(),
            object_timeout: default_object_timeout(),
            object_skip_after_failures: default_object_skip_after_failures(),
            transfers: default_transfers(),
            upload_concurrency: default_upload_concurrency(),
            dir_concurrency: default_dir_concurrency(),
            rules: Vec::new(),
        }
    }
}

fn default_transfers() -> u32 {
    crate::transfer_plan::TRANSFERS as u32
}

fn default_upload_concurrency() -> u32 {
    crate::transfer_plan::UPLOAD_CONCURRENCY as u32
}

fn default_dir_concurrency() -> u32 {
    4
}

fn default_replication_enabled() -> bool {
    true
}

fn default_tick_interval() -> String {
    "30s".to_string()
}

fn default_lease_ttl() -> String {
    // 5 min — long enough that a single multi-GB object copy can't lapse the
    // lease (~4 renewal windows, survives 3 missed heartbeats); short enough a
    // dead instance's lease frees for a peer within 5 min.
    "300s".to_string()
}

fn default_heartbeat_interval() -> String {
    "60s".to_string()
}

fn default_object_timeout() -> String {
    // Per-object copy ceiling — bounds a stalled copy instead of hanging until
    // lease lapse. "0s" disables (rely on the data-plane per-part timeout).
    "30m".to_string()
}

fn default_object_skip_after_failures() -> u32 {
    // After this many CONSECUTIVE failed runs a poison object is skipped so it
    // stops re-blocking the queue head. 0 = never. Resets on any success.
    5
}

fn default_max_failures() -> u32 {
    100
}

/// Global lifecycle controls + expiration/transition rules.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LifecycleConfig {
    /// Master kill-switch. Defaults to false because lifecycle deletes data.
    #[serde(default)]
    pub enabled: bool,

    /// Scheduler wake interval. Parsed via humantime. Defaults to `1h`;
    /// minimum validation warns below `60s`.
    #[serde(default = "default_lifecycle_tick_interval")]
    pub tick_interval: String,

    /// Per-run failure response cap. The worker keeps full counters but
    /// only returns this many failure entries to callers.
    #[serde(default = "default_lifecycle_max_failures")]
    pub max_failures_retained: u32,

    /// Lifecycle rules. Empty by default.
    #[serde(default)]
    pub rules: Vec<LifecycleRule>,
}

impl Default for LifecycleConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            tick_interval: default_lifecycle_tick_interval(),
            max_failures_retained: default_lifecycle_max_failures(),
            rules: Vec::new(),
        }
    }
}

fn default_lifecycle_tick_interval() -> String {
    "1h".to_string()
}

fn default_lifecycle_max_failures() -> u32 {
    100
}

/// Lifecycle action. `delete` preserves the v1 shape; transition uses
/// a map so destination and source-delete semantics stay explicit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum LifecycleAction {
    #[default]
    Delete,
    Transition(LifecycleTransitionAction),
    /// Count-based retention: keep the newest `count` qualifying objects in
    /// the prefix, delete the rest. The rule S3 lifecycle never shipped —
    /// see `docs/plan/lifecycle-retain-newest.md`.
    RetainNewest(LifecycleRetainNewestAction),
}

impl LifecycleAction {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Delete => "delete",
            Self::Transition(_) => "transition",
            Self::RetainNewest(_) => "retain-newest",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LifecycleTransitionAction {
    pub destination: LifecycleDestination,
    #[serde(default)]
    pub delete_source_after_success: bool,
}

/// Count-based retention action. Keep the newest `count` *qualifying* objects;
/// delete the rest.
///
/// The `qualify` filter is an ELIGIBILITY gate, not a delete guard: an object
/// failing it is invisible to the rule — never counted toward `count`, never
/// deleted. This is what stops an accidental empty/truncated file from anchoring
/// the keep set and pushing a real backup into the delete set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LifecycleRetainNewestAction {
    /// Number of newest qualifying objects to keep. Must be >= 1 (validated).
    pub count: u32,
    /// Eligibility filter — only objects passing this are ranked/counted.
    #[serde(default)]
    pub qualify: LifecycleQualifySpec,
    /// Delete-side guard: an object selected for deletion is spared this run if
    /// it is younger than this (humantime). It is NOT promoted into the keep
    /// set — just not physically deleted yet. Optional; most users omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protect_younger_than: Option<String>,
}

/// Eligibility filter for `retain-newest`. An object must pass ALL set fields to
/// be counted/ranked. Absent field = no filter on that dimension.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LifecycleQualifySpec {
    /// Object's ORIGINAL (hydrated) size must be >= this many bytes. Guards
    /// against empty/truncated/placeholder files anchoring the keep set.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::config::lenient::opt_num_or_string"
    )]
    pub min_size_bytes: Option<u64>,
    /// Object must be older than this (humantime). Guards against half-written /
    /// in-flight objects being counted before the upload finishes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_age: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LifecycleDestination {
    pub bucket: String,
    #[serde(default)]
    pub prefix: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LifecycleActionMap {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    destination: Option<LifecycleDestination>,
    #[serde(default, deserialize_with = "crate::config::lenient::bool_or_string")]
    delete_source_after_success: bool,
    // retain-newest fields
    #[serde(
        default,
        deserialize_with = "crate::config::lenient::opt_num_or_string"
    )]
    count: Option<u32>,
    #[serde(default)]
    qualify: Option<LifecycleQualifySpec>,
    #[serde(default)]
    protect_younger_than: Option<String>,
}

#[derive(Serialize)]
struct LifecycleTransitionActionWire<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    destination: &'a LifecycleDestination,
    delete_source_after_success: bool,
}

#[derive(Serialize)]
struct LifecycleRetainNewestActionWire<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    count: u32,
    #[serde(skip_serializing_if = "lifecycle_qualify_is_empty")]
    qualify: &'a LifecycleQualifySpec,
    #[serde(skip_serializing_if = "Option::is_none")]
    protect_younger_than: &'a Option<String>,
}

fn lifecycle_qualify_is_empty(q: &&LifecycleQualifySpec) -> bool {
    q.min_size_bytes.is_none() && q.min_age.is_none()
}

impl Serialize for LifecycleAction {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::Delete => serializer.serialize_str("delete"),
            Self::Transition(action) => LifecycleTransitionActionWire {
                kind: "transition",
                destination: &action.destination,
                delete_source_after_success: action.delete_source_after_success,
            }
            .serialize(serializer),
            Self::RetainNewest(action) => LifecycleRetainNewestActionWire {
                kind: "retain-newest",
                count: action.count,
                qualify: &action.qualify,
                protect_younger_than: &action.protect_younger_than,
            }
            .serialize(serializer),
        }
    }
}

/// The schema of the wire form that `Serialize`/`Deserialize` below
/// read and write (`delete`, or a map tagged by `type:`). A derived
/// schema described the Rust variants (`Transition: {...}`), so the admin
/// YAML editor flagged every valid lifecycle action.
impl JsonSchema for LifecycleAction {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "LifecycleAction".into()
    }

    fn json_schema(gen: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let destination = gen.subschema_for::<LifecycleDestination>();
        let qualify = gen.subschema_for::<LifecycleQualifySpec>();
        serde_json::from_value(serde_json::json!({
            "oneOf": [
                { "type": "string", "enum": ["delete"] },
                {
                    "type": "object",
                    "required": ["type"],
                    "properties": { "type": { "type": "string", "enum": ["delete"] } },
                    "additionalProperties": false
                },
                {
                    "description": "Copy expired objects to `destination` .",
                    "type": "object",
                    "required": ["type", "destination"],
                    "properties": {
                        "type": { "type": "string", "enum": ["transition"] },
                        "destination": destination,
                        "delete_source_after_success": { "type": "boolean" }
                    },
                    "additionalProperties": false
                },
                {
                    "description": "Keep the newest `count` qualifying objects, delete the rest.",
                    "type": "object",
                    "required": ["type", "count"],
                    "properties": {
                        "type": { "type": "string", "enum": ["retain-newest"] },
                        "count": { "type": "integer", "minimum": 1 },
                        "qualify": qualify,
                        "protect_younger_than": { "type": "string" }
                    },
                    "additionalProperties": false
                }
            ]
        }))
        .expect("a well-formed schema")
    }
}

fn archive_removed<E: serde::de::Error>() -> E {
    E::custom("lifecycle action `archive` was removed; use `transition` with the same fields")
}

impl<'de> Deserialize<'de> for LifecycleAction {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Wire {
            String(String),
            Map(LifecycleActionMap),
        }

        match Wire::deserialize(deserializer)? {
            Wire::String(kind) => match kind.as_str() {
                "delete" => Ok(Self::Delete),
                "archive" => Err(archive_removed()),
                "transition" => Err(serde::de::Error::custom(
                    "lifecycle transition action must include destination: { type: transition, destination: { bucket, prefix } }",
                )),
                "retain-newest" => Err(serde::de::Error::custom(
                    "lifecycle retain-newest action must include count: { type: retain-newest, count: N }",
                )),
                other => Err(serde::de::Error::custom(format!(
                    "unknown lifecycle action {other:?}"
                ))),
            },
            Wire::Map(map) => match map.kind.as_str() {
                "delete" => Ok(Self::Delete),
                "archive" => Err(archive_removed()),
                "transition" => {
                    let destination = map.destination.ok_or_else(|| {
                        serde::de::Error::custom(
                            "lifecycle transition action requires destination",
                        )
                    })?;
                    Ok(Self::Transition(LifecycleTransitionAction {
                        destination,
                        delete_source_after_success: map.delete_source_after_success,
                    }))
                }
                "retain-newest" => {
                    let count = map.count.ok_or_else(|| {
                        serde::de::Error::custom(
                            "lifecycle retain-newest action requires count",
                        )
                    })?;
                    // HARD reject count==0 at parse time — a count-0 retain rule
                    // deletes EVERY qualifying object in the prefix. This must
                    // fail the config load loudly (not a skippable warning), so
                    // a typo or an empty `${env:KEEP}` can never silently empty a
                    // backup prefix. (validate_lifecycle also warns, for the GUI.)
                    if count == 0 {
                        return Err(serde::de::Error::custom(
                            "lifecycle retain-newest count must be >= 1 (count: 0 would delete \
                             every object in the prefix — use a delete rule if that is intended)",
                        ));
                    }
                    Ok(Self::RetainNewest(LifecycleRetainNewestAction {
                        count,
                        qualify: map.qualify.unwrap_or_default(),
                        protect_younger_than: map.protect_younger_than,
                    }))
                }
                other => Err(serde::de::Error::custom(format!(
                    "unknown lifecycle action {other:?}"
                ))),
            },
        }
    }
}

/// A single lifecycle expiration rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LifecycleRule {
    /// Rule name. Unique within lifecycle config, ASCII
    /// `[A-Za-z0-9_.-]{1,64}`.
    pub name: String,

    /// Per-rule toggle. Defaults to false so adding a draft rule is inert
    /// until the operator explicitly enables it.
    #[serde(default)]
    pub enabled: bool,

    /// Bucket to scan.
    pub bucket: String,

    /// Prefix to scan. Empty means whole bucket.
    #[serde(default)]
    pub prefix: String,

    /// Action to apply to expired candidates. Defaults to v1 `delete`.
    #[serde(default)]
    pub action: LifecycleAction,

    /// Delete objects whose `created_at` metadata is older than this age.
    /// Humantime string, e.g. `30d`, `12h`. REQUIRED for `delete`/`transition`
    /// actions; ignored (and may be omitted) for `retain-newest`, which selects
    /// by count rather than age. Validated per-action in `validate_lifecycle`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expire_after: Option<String>,

    /// Optional globset: if non-empty, only matching keys are candidates.
    #[serde(default)]
    pub include_globs: Vec<String>,

    /// Optional globset: keys matching any pattern are skipped. Defaults
    /// protect DeltaGlider's config-sync prefix.
    #[serde(default = "default_lifecycle_exclude_globs")]
    pub exclude_globs: Vec<String>,

    /// Objects per listing page / worker batch. Defaults to 100.
    #[serde(default = "default_lifecycle_batch_size")]
    pub batch_size: u32,
}

fn default_lifecycle_exclude_globs() -> Vec<String> {
    vec![".deltaglider/**".to_string()]
}

fn default_lifecycle_batch_size() -> u32 {
    100
}

/// Disabled-by-default delivery for rows in the durable `event_outbox`.
///
/// The request path only appends rows; when this config is active a background
/// worker claims due rows and POSTs them to the configured webhook endpoint(s)
/// with at-least-once semantics. Empty/default config preserves the
/// persistence-only behavior.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct EventDeliveryConfig {
    /// Master switch. Delivery is inactive unless this is true AND at least one
    /// webhook endpoint is present.
    #[serde(default)]
    pub enabled: bool,

    /// HTTP endpoint that receives `{ schema, event }` JSON payloads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook_url: Option<String>,

    /// Additional HTTP endpoints that receive the same payload. Delivery marks
    /// an event delivered only after every configured endpoint returns 2xx.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub webhook_urls: Vec<String>,

    /// Static HTTP headers sent with every webhook request. Useful for routing
    /// or bearer-token style authentication without changing payload shape.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub webhook_headers: BTreeMap<String, String>,

    /// Allow webhook URLs on `http://` and on private or loopback addresses
    /// (a receiver on the same host or network), like a backend's
    /// `allow_local`. Cloud-metadata addresses stay refused. Off by default:
    /// without it, such a URL is refused when the config is applied.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_local: bool,

    /// Dispatcher wake interval. Defaults to `10s`.
    #[serde(default = "default_event_delivery_tick")]
    pub tick_interval: String,

    /// Max rows to claim per batch. Clamped to `[1, 500]` by the dispatcher.
    /// A tick claims batches until one is not full, one mostly fails, or one
    /// `tick_interval` has passed.
    #[serde(default = "default_event_delivery_batch_size")]
    pub batch_size: u32,

    /// Per-webhook HTTP timeout. Defaults to `5s`.
    #[serde(default = "default_event_delivery_timeout")]
    pub request_timeout: String,

    /// Attempts after which a row becomes permanently `failed`.
    #[serde(default = "default_event_delivery_max_attempts")]
    pub max_attempts: u32,

    /// Initial retry delay. Exponential backoff doubles this per attempt.
    #[serde(default = "default_event_delivery_retry_base")]
    pub retry_base: String,

    /// Maximum retry delay.
    #[serde(default = "default_event_delivery_retry_max")]
    pub retry_max: String,

    /// In-progress claims older than this are considered stale and reclaimable.
    #[serde(default = "default_event_delivery_stale_claim")]
    pub stale_claim_after: String,

    /// Delivered rows older than this are pruned by the dispatcher. Set `0s`
    /// to keep delivered rows until an operator prunes the DB manually.
    #[serde(default = "default_event_delivery_retention")]
    pub delivered_retention: String,

    /// Maximum delivered rows retained after every dispatcher tick. Pending,
    /// in-progress, and failed rows are never deleted by this cap.
    #[serde(default = "default_event_delivery_delivered_max_rows")]
    pub delivered_max_rows: u32,

    /// Max rows one prune round deletes (a tick repeats a round until it
    /// deletes fewer).
    #[serde(default = "default_event_delivery_prune_batch")]
    pub prune_batch: u32,

    /// Payload format. `raw` (default) posts the `{schema,event}` JSON envelope
    /// to the webhook endpoints. `slack` formats each event as a Slack message
    /// (Block Kit + text fallback) — delivered either to an Incoming Webhook URL
    /// (`webhook_url`/`webhook_urls` pointed at `hooks.slack.com`) or, when
    /// `slack_bot_token` is set, via the Slack Web API `chat.postMessage`.
    #[serde(default)]
    pub format: EventDeliveryFormat,

    /// Slack bot token (`xoxb-…`). When set with `format = slack`, delivery uses
    /// the Slack Web API (posts to `slack_channel`, supports `@`-mentions and any
    /// channel via `chat:write.public`) instead of an Incoming Webhook URL.
    /// SECRET — masked on export, preserved on an untouched round-trip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slack_bot_token: Option<String>,

    /// Target Slack channel (id like `C0123` or `#name`). Required in bot-token
    /// mode; ignored for Incoming Webhook URLs (which are bound to one channel).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slack_channel: Option<String>,

    /// Cosmetic sender name override (Incoming Webhook mode).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slack_username: Option<String>,

    /// Cosmetic icon emoji override, e.g. `:package:` (Incoming Webhook mode).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slack_icon_emoji: Option<String>,

    /// Only object keys matching at least one of these globs notify Slack. Empty
    /// = all user-object keys. Reuses the replication globset engine.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slack_include_globs: Vec<String>,

    /// Object keys matching any of these globs are NEVER posted to Slack
    /// (exclude wins over include).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slack_exclude_globs: Vec<String>,

    /// Which event kinds post to Slack. Default `["ObjectCreated"]`. Add
    /// `ObjectDeleted`, `ObjectCopied`, etc. to widen.
    #[serde(
        default = "default_slack_notify_kinds",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub slack_notify_kinds: Vec<String>,

    /// Per-bucket / per-prefix channel routing (bot-token mode only). When
    /// NON-EMPTY, an eligible event is posted to EVERY route it matches — so
    /// different buckets/prefixes can fan out to different channels (and one
    /// object can hit several). When EMPTY, delivery falls back to the single
    /// `slack_channel` (the default single-destination behavior).
    ///
    /// The top-level `slack_notify_kinds` + `slack_include/exclude_globs` are a
    /// global pre-filter (what's eligible at all); routes then pick channels.
    /// Incoming Webhook URLs are each bound to one channel by Slack, so routing
    /// requires a bot token (`chat.postMessage`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slack_routes: Vec<SlackRoute>,
}

/// One bucket/prefix → channel routing rule. See [`EventDeliveryConfig::slack_routes`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SlackRoute {
    /// Optional human label for the route (shown in the GUI; ignored by routing).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    /// Match only this bucket. `None`/absent = any bucket.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bucket: Option<String>,

    /// Match only keys matching at least one of these globs. Empty = any key
    /// (within the bucket constraint).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prefix_globs: Vec<String>,

    /// Slack channel to post to (id like `C0123` or `#name`). Required.
    pub channel: String,
}

/// Event-delivery payload format. See [`EventDeliveryConfig::format`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum EventDeliveryFormat {
    /// The `{schema,event}` JSON envelope (existing behavior).
    #[default]
    Raw,
    /// A Slack message (Block Kit + text fallback).
    Slack,
}

fn default_slack_notify_kinds() -> Vec<String> {
    vec!["ObjectCreated".to_string()]
}

impl EventDeliveryConfig {
    pub fn is_active(&self) -> bool {
        self.enabled && (!self.webhook_endpoints().is_empty() || self.uses_slack_bot_token())
    }

    /// `true` when Slack delivery is configured to use the Web API (bot token)
    /// rather than an Incoming Webhook URL.
    pub fn uses_slack_bot_token(&self) -> bool {
        self.format == EventDeliveryFormat::Slack
            && self
                .slack_bot_token
                .as_deref()
                .map(|t| !t.trim().is_empty())
                .unwrap_or(false)
    }

    /// The outbound-URL policy for this config's webhook URLs:
    /// `allow_local` gets the backend-dev policy (http:// and private
    /// addresses allowed, metadata refused), else the strict webhook policy.
    pub fn webhook_url_kind(&self) -> crate::security::UrlKind {
        if self.allow_local {
            crate::security::UrlKind::BackendDev
        } else {
            crate::security::UrlKind::Webhook
        }
    }

    /// Every configured webhook URL that the SSRF policy refuses, as
    /// `(yaml path, url, reason)`. The dispatcher refuses them at delivery
    /// time; an apply that adds one is refused (see `apply_config_transition`).
    pub fn refused_webhook_urls(&self) -> Vec<(&'static str, String, String)> {
        self.webhook_url
            .as_deref()
            .map(|u| ("event_delivery.webhook_url", u))
            .into_iter()
            .chain(
                self.webhook_urls
                    .iter()
                    .map(|u| ("event_delivery.webhook_urls", u.as_str())),
            )
            .map(|(label, u)| (label, u.trim()))
            .filter(|(_, u)| !u.is_empty())
            .filter_map(|(label, u)| {
                crate::security::validate_outbound_url(u, self.webhook_url_kind())
                    .err()
                    .map(|e| (label, u.to_string(), e.to_string()))
            })
            .collect()
    }

    /// Pure: the refused webhook URLs that `self` ADDS over `old` (a URL
    /// that `old` holds and refuses too is a pre-existing one: it only gets a
    /// warning, so an unrelated apply is not blocked by it).
    pub fn newly_refused_webhook_urls(&self, old: &Self) -> Vec<String> {
        let before: std::collections::HashSet<String> = old
            .refused_webhook_urls()
            .into_iter()
            .map(|(_, u, _)| u)
            .collect();
        self.refused_webhook_urls()
            .into_iter()
            .filter(|(_, u, _)| !before.contains(u))
            .map(|(label, u, e)| {
                if u == crate::config::REDACTED_SENTINEL {
                    // An export's mask, not a URL: `allow_local` is no help.
                    format!("{label} holds the export mask {u:?}, not a URL: enter the real URL")
                } else {
                    format!(
                        "{label} {u:?} is refused by the outbound-URL policy: {e}. Set \
                         event_delivery.allow_local: true for a receiver on http:// or a \
                         private address (cloud-metadata addresses are never allowed)"
                    )
                }
            })
            .collect()
    }

    pub fn webhook_endpoints(&self) -> Vec<&str> {
        self.webhook_url
            .as_deref()
            .into_iter()
            .chain(self.webhook_urls.iter().map(String::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect()
    }
}

impl Default for EventDeliveryConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            webhook_url: None,
            webhook_urls: Vec::new(),
            webhook_headers: BTreeMap::new(),
            allow_local: false,
            tick_interval: default_event_delivery_tick(),
            batch_size: default_event_delivery_batch_size(),
            request_timeout: default_event_delivery_timeout(),
            max_attempts: default_event_delivery_max_attempts(),
            retry_base: default_event_delivery_retry_base(),
            retry_max: default_event_delivery_retry_max(),
            stale_claim_after: default_event_delivery_stale_claim(),
            delivered_retention: default_event_delivery_retention(),
            delivered_max_rows: default_event_delivery_delivered_max_rows(),
            prune_batch: default_event_delivery_prune_batch(),
            format: EventDeliveryFormat::default(),
            slack_bot_token: None,
            slack_channel: None,
            slack_username: None,
            slack_icon_emoji: None,
            slack_include_globs: Vec::new(),
            slack_exclude_globs: Vec::new(),
            slack_notify_kinds: default_slack_notify_kinds(),
            slack_routes: Vec::new(),
        }
    }
}

fn default_event_delivery_tick() -> String {
    "10s".to_string()
}

fn default_event_delivery_batch_size() -> u32 {
    50
}

fn default_event_delivery_timeout() -> String {
    "5s".to_string()
}

fn default_event_delivery_max_attempts() -> u32 {
    8
}

fn default_event_delivery_retry_base() -> String {
    "5s".to_string()
}

fn default_event_delivery_retry_max() -> String {
    "5m".to_string()
}

fn default_event_delivery_stale_claim() -> String {
    "60s".to_string()
}

fn default_event_delivery_retention() -> String {
    "24h".to_string()
}

fn default_event_delivery_delivered_max_rows() -> u32 {
    10_000
}

fn default_event_delivery_prune_batch() -> u32 {
    100
}

fn is_default_event_delivery(e: &EventDeliveryConfig) -> bool {
    e == &EventDeliveryConfig::default()
}

/// A single replication rule: copy objects from `source` to `destination`
/// on `interval`. The cross-encryption/cross-backend/cross-compression
/// transparency comes from routing the copy through
/// `engine.retrieve` → `engine.store`, not through raw storage layer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ReplicationRule {
    /// Rule name. Unique within the config, ASCII `[A-Za-z0-9_.-]{1,64}`.
    /// Used as the key in the `replication_state` DB table.
    pub name: String,

    /// Per-rule toggle. `false` keeps the rule declared but inert — the
    /// scheduler skips it. Operator-facing pause/resume (via the admin
    /// API) is stored in the DB separately and takes precedence.
    #[serde(default = "default_rule_enabled")]
    pub enabled: bool,

    pub source: ReplicationEndpoint,
    pub destination: ReplicationEndpoint,

    /// How often the **full reconcile sweep** runs for this rule. Replication
    /// is event-driven — object mutations are replicated in near-real time by
    /// the event consumer — so this interval is the slow self-healing safety
    /// net (full source list-and-diff that catches anything a dropped event
    /// missed), NOT the primary trigger. Humantime-parsed (`"24h"`, `"6h"`,
    /// ...); minimum enforced at config load (`30s`). Defaults to `24h`.
    #[serde(default = "default_reconcile_interval")]
    pub interval: String,

    /// Objects per scheduler yield. The worker copies this many objects
    /// then yields to the tokio scheduler so other due rules can
    /// interleave on the same worker task. Defaults to 100.
    #[serde(default = "default_batch_size")]
    pub batch_size: u32,

    /// When `true`, keys present on destination but NOT on source are
    /// deleted after the forward-copy pass. Opt-in by design — default
    /// `false` — because "did my delete replicate" is a footgun.
    #[serde(default)]
    pub replicate_deletes: bool,

    /// Policy for handling objects that exist on both sides.
    #[serde(default)]
    pub conflict: ConflictPolicy,

    /// ContentDiff only: when `true`, a same-size object with NO comparable
    /// hash (both SHAs absent, or mismatched multipart-etag shapes) resolves to
    /// COPY instead of the default same-size SKIP. Correctness-over-convergence:
    /// guarantees a foreign same-size object can't leave stale bytes forever, at
    /// the cost of re-copying it every sweep. Default `false` (fast convergence).
    #[serde(default)]
    pub strict_content_diff: bool,

    /// Optional globset: if non-empty, ONLY keys matching at least one
    /// of these patterns are replicated. Applied in addition to
    /// `exclude_globs`.
    #[serde(default)]
    pub include_globs: Vec<String>,

    /// Optional globset: keys matching any of these patterns are
    /// skipped. Defaults exclude DeltaGlider-managed config-sync prefix
    /// (`.deltaglider/**`).
    #[serde(default = "default_exclude_globs")]
    pub exclude_globs: Vec<String>,
}

fn default_rule_enabled() -> bool {
    true
}

fn default_batch_size() -> u32 {
    100
}

/// Default reconcile-sweep cadence. Events are the primary trigger, so the
/// full list-and-diff only needs to run infrequently as a safety net.
fn default_reconcile_interval() -> String {
    "24h".to_string()
}

fn default_exclude_globs() -> Vec<String> {
    vec![".deltaglider/**".to_string()]
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ReplicationEndpoint {
    pub bucket: String,
    #[serde(default)]
    pub prefix: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ConflictPolicy {
    /// Copy only if source is strictly newer than destination (default).
    /// On a tie (equal timestamps, or clocks that can't be compared across
    /// storage tiers) it SKIPS — so the rule converges (a healthy reconcile
    /// sweep eventually copies nothing).
    #[default]
    NewerWins,
    /// Copy only when the content actually differs: size differs, or both
    /// sides carry a logical SHA-256 and those differ. Byte-identical objects
    /// are skipped. This is the "keep the destination an exact mirror of the
    /// source" policy — and unlike the removed `source-wins`, it CONVERGES
    /// (matches what Verify/parity calls "in sync"), so it's safe on a
    /// recurring rule.
    ContentDiff,
    /// Never copy when the destination already exists. Useful for a one-shot
    /// "seed once" rule (an empty destination is still populated via the
    /// dest-missing path).
    SkipIfDestExists,
}

impl StorageSection {
    /// Expand shorthand forms (`s3:` / `filesystem:`) into a full
    /// [`BackendConfig`]. Leaves the canonical `backend:` untouched when
    /// no shorthand is present.
    ///
    /// Errors when multiple shorthand+backend combinations are
    /// ambiguous — the operator should set exactly one. Also validates
    /// shorthand inputs at the cheap points (non-empty URL, syntactic
    /// `http[s]://` prefix) so typos surface as load errors rather than
    /// opaque AWS SDK failures much later. The long-form
    /// `backend: { type: S3, endpoint }` has no such validation today
    /// for back-compat; Phase 6 can tighten it symmetrically.
    pub fn normalize(&mut self) -> Result<(), String> {
        let has_s3 = self.s3.is_some();
        let has_fs = self.filesystem.is_some();
        let has_backend = !is_backend_default(&self.backend);

        match (has_s3, has_fs, has_backend) {
            (false, false, _) => {
                // No shorthand — nothing to expand. `backend` may or may
                // not be default; either is fine.
            }
            (true, false, false) => {
                // S3 shorthand, no explicit backend. Validate endpoint
                // then expand.
                validate_s3_endpoint(self.s3.as_deref().expect("has_s3 asserted above"))?;
                self.backend = BackendConfig::S3 {
                    session_token: None,
                    endpoint: self.s3.take(),
                    region: self
                        .region
                        .take()
                        .unwrap_or_else(|| "us-east-1".to_string()),
                    force_path_style: self.force_path_style.take().unwrap_or(true),
                    access_key_id: self.access_key_id.take(),
                    secret_access_key: self.secret_access_key.take(),
                    allow_local: false,
                };
            }
            (false, true, false) => {
                // Filesystem shorthand, no explicit backend. Validate
                // path then expand.
                validate_filesystem_path(self.filesystem.as_ref().expect("has_fs asserted above"))?;
                self.backend = BackendConfig::Filesystem {
                    path: self.filesystem.take().expect("has_fs asserted above"),
                };
            }
            (true, true, _) => {
                return Err(
                    "storage: `s3:` and `filesystem:` cannot both be set — a single backend \
                     shorthand must pick one"
                        .to_string(),
                );
            }
            (_, _, true) => {
                return Err(format!(
                    "storage: shorthand ({}) cannot be combined with an explicit `backend:` \
                     — pick one form",
                    if has_s3 { "`s3:`" } else { "`filesystem:`" }
                ));
            }
        }

        // Stray companion fields without the anchor are operator error —
        // `region:` alone, for instance, has nothing to attach to.
        if self.region.is_some()
            || self.access_key_id.is_some()
            || self.secret_access_key.is_some()
            || self.force_path_style.is_some()
        {
            return Err(
                "storage: S3 companion fields (region / access_key_id / secret_access_key / \
                 force_path_style) can only be set together with `s3:`"
                    .to_string(),
            );
        }
        Ok(())
    }
}

/// Reject obviously-wrong S3 endpoint URLs at load time. The full
/// URL shape is validated later by the AWS SDK — here we only cheaply
/// rule out the mistakes a human most often makes:
///
/// - empty string (template interpolation left a hole),
/// - missing scheme (copy-paste of "minio:9000" without the scheme),
/// - pathological length (>= 4096 chars — no legitimate endpoint hits this).
fn validate_s3_endpoint(url: &str) -> Result<(), String> {
    if url.is_empty() {
        return Err("storage: `s3:` endpoint is empty — this usually means an \
                    environment variable substitution left a hole. Set a concrete URL."
            .to_string());
    }
    if url.len() > 4096 {
        return Err(format!(
            "storage: `s3:` endpoint is {}-chars long; refusing (legitimate endpoints are <1 KB)",
            url.len()
        ));
    }
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err(format!(
            "storage: `s3:` endpoint `{}` must start with http:// or https:// — AWS SDK \
             rejects scheme-less URLs later in the stack anyway; failing loudly here instead",
            url
        ));
    }
    Ok(())
}

/// Reject obviously-wrong filesystem paths. We do NOT require the path
/// to exist at load time — startup may precede the mount — but we
/// reject empty paths (template interpolation hole) and block relative
/// `..` escapes that usually indicate a template-variable mixup.
fn validate_filesystem_path(path: &std::path::Path) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Err(
            "storage: `filesystem:` path is empty — this usually means an \
                    environment variable substitution left a hole"
                .to_string(),
        );
    }
    // Block `..` anywhere in the path. An operator with a legitimate
    // symlink-escape use-case can pre-resolve in their deployment
    // tooling; here we default-closed.
    for component in path.components() {
        if component.as_os_str() == ".." {
            return Err(format!(
                "storage: `filesystem:` path `{}` contains a `..` component — refusing as a \
                 probable template-variable mixup; use an absolute path without `..`",
                path.display()
            ));
        }
    }
    Ok(())
}

/// Process-level tunables: listener, TLS, log level, caches, and the
/// infrastructure-only secret (`bootstrap_password_hash`,
/// `config_sync_bucket`, `config_sync_object_key`).
///
/// Per-backend encryption lives under `storage.backends[*].encryption`
/// (and `storage.backend_encryption` for the singleton path), NOT here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct AdvancedSection {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listen_addr: Option<SocketAddr>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_delta_ratio: Option<f32>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_object_size: Option<crate::config::limits::BytesOrAuto>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_passthrough_object_size: Option<u64>,

    /// Seconds a verified reconstruction of a large delta object stays
    /// cached for more range reads of it (`0` = off, default 60).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range_spool_ttl_secs: Option<u64>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_size_mb: Option<usize>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_cache_mb: Option<usize>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filtered_list_max_engine_pages: Option<usize>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec_concurrency: Option<usize>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocking_threads: Option<usize>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_level: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_sync_bucket: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_sync_object_key: Option<String>,

    /// Public base URL of the proxy; pins the OAuth callback URI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_url: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls: Option<TlsConfig>,

    /// Bcrypt hash of the bootstrap password. An infra secret: stripped
    /// by the same redactor that powers `to_canonical_yaml`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bootstrap_password_hash: Option<String>,

    /// Background delivery for durable object events. Disabled by default;
    /// when enabled, workers deliver outbox rows to an HTTP webhook without
    /// blocking S3 operations.
    #[serde(default, skip_serializing_if = "is_default_event_delivery")]
    pub event_delivery: EventDeliveryConfig,

    /// One lease setting for the job leases (see [`JobsConfig`]).
    #[serde(default, skip_serializing_if = "is_default_jobs")]
    pub jobs: JobsConfig,
}

// ══ skip_serializing_if helpers — any non-default value surfaces. ══════

fn is_access_default(s: &AccessSection) -> bool {
    s == &AccessSection::default()
}

fn is_storage_default(s: &StorageSection) -> bool {
    s == &StorageSection::default()
}

fn is_advanced_default(s: &AdvancedSection) -> bool {
    s == &AdvancedSection::default()
}

fn is_backend_default(b: &BackendConfig) -> bool {
    b == &BackendConfig::default()
}

/// THE field map between the flat [`Config`](crate::config::Config) and the
/// four sections (docs/plan/config-model.md). Each flat field is named once,
/// under its section. `same`: one type on both sides. `elided`: `T` flat,
/// `Option<T>` sectioned, `None` when it equals `Config::default()`. The
/// fields with their own rule (`admission_blocks`, `buckets`, the storage
/// shorthands, `external_identities`, the runtime-only fields) are written
/// in the body. Both projections destructure their input with no `..`, so
/// a field missing here, on either side, does not compile.
macro_rules! config_projection {
    (
        root: [$($root:ident),* $(,)?],
        access: [$($acc:ident),* $(,)?],
        storage: [$($sto:ident),* $(,)?],
        advanced same: [$($adv:ident),* $(,)?],
        advanced elided: [$($eli:ident),* $(,)?] $(,)?
    ) => {
        /// The root keys of the FLAT shape: any of them at the root makes a
        /// document flat (`defaults` is shape-neutral, so it is not here).
        pub(crate) const FLAT_ROOT_KEYS: &[&str] = &[
            $(stringify!($acc),)*
            $(stringify!($sto),)*
            $(stringify!($adv),)*
            $(stringify!($eli),)*
            "buckets",
            "admission_blocks",
        ];

        impl SectionedConfig {
            /// Build a `SectionedConfig` from a flat [`Config`](crate::config::Config).
            ///
            /// This is the canonical exporter — called by `to_canonical_yaml`.
            /// We deliberately keep default-valued `Option<T>` fields as `None`
            /// so the serialized YAML omits them (cleaner GitOps diffs).
            ///
            /// # Shorthand exporting policy
            ///
            /// - **Bucket-level `public: true`** IS collapsed from
            ///   `public_prefixes: [""]` when unambiguous. The shorthand is an
            ///   exact 1:1 with the expanded form (exactly one prefix, exactly
            ///   the empty string), so round-tripping is lossless and the GUI's
            ///   "Public read" toggle maps directly to the YAML.
            /// - **Storage-level `s3:` / `filesystem:`** are NOT collapsed.
            ///   Reason: the expanded `backend: { type: S3, endpoint, region,
            ///   force_path_style, ... }` form carries fields (`force_path_style`,
            ///   named backends, etc.) that the shorthand can't express without
            ///   ambiguity, and collapsing selectively would make the exporter
            ///   non-deterministic. Operators who want the compact form should
            ///   keep it in their GitOps source-of-truth file; the server's
            ///   persisted artifact is explicit by contract.
            ///
            /// This asymmetry is intentional. Don't "fix" it by adding a
            /// `collapse_backend_to_shorthand()` without a hard contract that
            /// the collapse is lossless for ALL current and future backend
            /// fields.
            pub fn from_flat(flat: &crate::config::Config) -> Self {
                let defaults = crate::config::Config::default();
                let crate::config::Config {
                    $($root,)*
                    $($acc,)*
                    $($sto,)*
                    $($adv,)*
                    $($eli,)*
                    buckets,
                    admission_blocks,
                    env_refs: _,
                    env_shadow: _,
                    tuning: _,
                } = flat.clone();
                Self {
                    $($root,)*
                    // Only emit `admission:` when the operator actually
                    // authored blocks — keeps default-config exports empty.
                    admission: if admission_blocks.is_empty() {
                        None
                    } else {
                        Some(AdmissionSection {
                            blocks: admission_blocks,
                        })
                    },
                    access: AccessSection {
                        $($acc,)*
                        // Not represented in the flat Config — the flat shape
                        // is operator-authored YAML; bindings only ride the
                        // full-IAM import path (document_level.rs parses the
                        // sectioned shape directly).
                        external_identities: Vec::new(),
                    },
                    storage: StorageSection {
                        $($sto,)*
                        // Prefer the compact shorthand form (`public: true`)
                        // when the canonical expansion is unambiguous.
                        buckets: buckets
                            .into_iter()
                            .map(|(name, policy)| (name, policy.collapse_to_shorthand()))
                            .collect(),
                        // Shorthand fields never appear in the canonical
                        // export — the expanded `backend:` carries them.
                        s3: None,
                        filesystem: None,
                        region: None,
                        access_key_id: None,
                        secret_access_key: None,
                        force_path_style: None,
                    },
                    advanced: AdvancedSection {
                        $($adv,)*
                        $($eli: some_if_nondefault($eli, defaults.$eli),)*
                    },
                }
            }

            /// Internal: flat projection without any shorthand expansion. Used
            /// by tests and by the exporter's round-trip verification where
            /// shorthands have already been resolved.
            fn into_flat_unchecked(self) -> crate::config::Config {
                let defaults = crate::config::Config::default();
                let SectionedConfig {
                    $($root,)*
                    admission,
                    access: AccessSection {
                        $($acc,)*
                        // `into_flat` refuses a non-empty list (#71).
                        external_identities: _,
                    },
                    storage: StorageSection {
                        $($sto,)*
                        buckets,
                        // Expanded into `backend` by `StorageSection::normalize`.
                        s3: _,
                        filesystem: _,
                        region: _,
                        access_key_id: _,
                        secret_access_key: _,
                        force_path_style: _,
                    },
                    advanced: AdvancedSection {
                        $($adv,)*
                        $($eli,)*
                    },
                } = self;
                crate::config::Config {
                    $($root,)*
                    $($acc,)*
                    $($sto,)*
                    $($adv,)*
                    $($eli: $eli.unwrap_or(defaults.$eli),)*
                    buckets,
                    admission_blocks: admission.map(|s| s.blocks).unwrap_or_default(),
                    env_refs: Default::default(),
                    env_shadow: Default::default(),
                    tuning: Default::default(),
                }
            }
        }
    };
}

config_projection! {
    root: [defaults_version],
    access: [
        iam_mode,
        authentication,
        access_key_id,
        secret_access_key,
        iam_users,
        iam_groups,
        auth_providers,
        group_mapping_rules,
    ],
    storage: [
        backend,
        backend_encryption,
        backends,
        default_backend,
        replication,
        lifecycle,
    ],
    advanced same: [
        codec_concurrency,
        blocking_threads,
        config_sync_bucket,
        config_sync_object_key,
        public_url,
        tls,
        bootstrap_password_hash,
        event_delivery,
        jobs,
    ],
    advanced elided: [
        listen_addr,
        max_delta_ratio,
        max_object_size,
        max_passthrough_object_size,
        range_spool_ttl_secs,
        cache_size_mb,
        metadata_cache_mb,
        filtered_list_max_engine_pages,
        log_level,
    ],
}

impl SectionedConfig {
    /// Collapse a `SectionedConfig` back into a flat [`Config`](crate::config::Config). The
    /// inverse of [`SectionedConfig::from_flat`].
    ///
    /// Missing scalars fall back to their `Config::default()` values —
    /// which is the whole point of the `Option<T>` wrapping in
    /// `AdvancedSection`: authors only set the fields they care about.
    ///
    /// Shorthand storage forms (`s3:`, `filesystem:`) are expanded in
    /// place before the flat Config is assembled. Bucket-level
    /// shorthands (`public: true`) are expanded later by
    /// `Config::normalize_shorthands`.
    pub fn into_flat(mut self) -> Result<crate::config::Config, String> {
        self.storage.normalize()?;
        // Validate operator-authored admission blocks semantically
        // (duplicate names, invalid Reject status). Structural errors
        // already surfaced via serde; this runs the cross-field checks.
        if let Some(section) = self.admission.as_ref() {
            let spec = crate::admission::AdmissionSpec {
                blocks: section.blocks.clone(),
            };
            spec.validate()?;
        }
        // #71: bindings belong ONLY to the full-IAM import artifact. A main
        // config file carrying them means someone pasted a full-IAM export
        // into deltaglider_proxy.yaml — reject loudly instead of silently
        // dropping them in the flat projection (into_flat_unchecked).
        if !self.access.external_identities.is_empty() {
            return Err(format!(
                "access.external_identities is only valid in a full-IAM import file \
                 (POST /_/api/admin/config/declarative-iam-validate|apply) — the main \
                 config file does not manage OAuth bindings ({} found)",
                self.access.external_identities.len()
            ));
        }
        Ok(self.into_flat_unchecked())
    }
}

/// Helper: return `Some(value)` unless it equals the default, in which
/// case `None` (which `skip_serializing_if` then omits).
fn some_if_nondefault<T: PartialEq>(value: T, default: T) -> Option<T> {
    if value == default {
        None
    } else {
        Some(value)
    }
}

// ────────────────────────────────────────────────────────────────────────
// Replication config validation — pure, unit-testable, no I/O.
// ────────────────────────────────────────────────────────────────────────

/// Rule-name regex: `[A-Za-z0-9_.-]{1,64}`. ASCII-only, no whitespace,
/// no slashes. Matches the SQLite column used as primary key in
/// `replication_state`.
fn is_valid_replication_rule_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// Minimum legal `interval` per rule. Anything tighter would thrash
/// the scheduler and the destination backend's rate limits.
const MIN_RULE_INTERVAL_SECS: u64 = 30;

/// Minimum legal global `tick_interval`. The scheduler wakes up every
/// tick; too-frequent ticks burn CPU for no benefit.
const MIN_TICK_INTERVAL_SECS: u64 = 5;
const MIN_LEASE_TTL_SECS: u64 = 15;
const MIN_HEARTBEAT_INTERVAL_SECS: u64 = 5;

/// Maximum batch size per rule. Above this and the worker's yield
/// becomes coarse enough that other due rules get starved.
const MAX_BATCH_SIZE: u32 = 10_000;

/// Validate the replication config and return human-readable warnings
/// (empty = all-good). NOT hard errors — the existing `Config::check`
/// contract is warnings-only; the worker refuses to act on rules that
/// this validator flagged.
/// Duplicate replication rule names, each reported once. FATAL, not advisory:
/// replication_state / cursor / lease are keyed by rule.name, so two same-named
/// rules corrupt each other's resume cursor (mirrors the lifecycle rule, #13).
pub fn replication_duplicate_rule_names(cfg: &ReplicationConfig) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut dups = Vec::new();
    for rule in &cfg.rules {
        if !seen.insert(rule.name.as_str()) && !dups.contains(&rule.name) {
            dups.push(rule.name.clone());
        }
    }
    dups
}

/// Changed-only fatal gate for replication (mirrors `lifecycle_gate`): a
/// duplicate rule name is fatal, but a config whose replication section is
/// UNCHANGED from `old` is let through (so a pre-existing dup can't brick an
/// unrelated edit — the operator fixes it on the next replication edit).
///
/// A rule whose destination contains its own source
/// ([`replication_scope_overlap_errors`]) is fatal when the write makes it:
/// a bucket edit (a new `alias`) can make one too, so this check compares
/// the resolved errors of both configs, not the replication sections.
pub fn replication_gate(
    old: &ReplicationConfig,
    new: &ReplicationConfig,
    old_storage: StorageOf<'_>,
    new_storage: StorageOf<'_>,
) -> Result<(), Vec<String>> {
    let standing = replication_scope_overlap_errors(&old.rules, old_storage);
    let mut errors: Vec<String> = replication_scope_overlap_errors(&new.rules, new_storage)
        .into_iter()
        .filter(|e| !standing.contains(e))
        .collect();
    if old == new {
        return if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        };
    }
    errors.extend(
        replication_duplicate_rule_names(new)
            .into_iter()
            .map(|n| format!("replication rule name '{n}' is duplicated — rename one copy")),
    );
    errors.extend(replication_nesting_errors(&new.rules));
    // A glob that does not compile fails every run of the rule: refuse it
    // now, as lifecycle does.
    for rule in &new.rules {
        if let Err(e) = crate::replication::planner::compile_rule_globs(rule) {
            errors.push(format!("replication rule '{}': {e}", rule.name));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// Resolves a virtual bucket name to its storage ([`crate::config::Config::storage_key_of`]).
pub type StorageOf<'a> = &'a dyn Fn(&str) -> crate::config::StorageKey;

/// Rules whose destination contains their own source on one storage
/// ([`crate::replication::destination_covers_source`]), one error each.
/// Pure. The storage comes from `storage_of`, so two virtual names that
/// alias one real bucket count as one storage. Every rule counts, also a
/// disabled one: run-now runs it. Fatal in [`replication_gate`]; a warning
/// in `Config::check`, so a config that already holds one still loads, and
/// the worker refuses to run the rule.
pub fn replication_scope_overlap_errors(
    rules: &[ReplicationRule],
    storage_of: StorageOf<'_>,
) -> Vec<String> {
    rules
        .iter()
        .filter_map(|r| replication_scope_overlap_error(r, storage_of))
        .collect()
}

/// The error of one rule for [`replication_scope_overlap_errors`].
pub fn replication_scope_overlap_error(
    rule: &ReplicationRule,
    storage_of: StorageOf<'_>,
) -> Option<String> {
    let src = storage_of(&rule.source.bucket);
    let dest = storage_of(&rule.destination.bucket);
    let src_prefix = crate::replication::normalize_prefix(&rule.source.prefix);
    let dest_prefix = crate::replication::normalize_prefix(&rule.destination.prefix);
    crate::replication::destination_covers_source(src == dest, &src_prefix, &dest_prefix).then(
        || {
            format!(
                "replication rule '{}': the destination {}/{} contains the source {}/{} \
                 (both are the storage {src}). The rule would find its own source objects \
                 in the destination, and a mirror run would delete them. Use a destination \
                 prefix outside the source, or another bucket.",
                rule.name, rule.destination.bucket, dest_prefix, rule.source.bucket, src_prefix,
            )
        },
    )
}

/// Enabled rules whose output is copied again with a LONGER key, without end:
/// `b/` → `b/backup/` writes `backup/x`, then `backup/backup/x`, … (also via a
/// chain of rules). Pure. Found by pushing a probe key through the rules; the
/// key only grows when a rule's destination lies inside a source scope, and
/// a glob that excludes the rewritten key stops it. A rule with include globs
/// is not a starting point (its probe key is ambiguous). A plain A↔B mirror
/// revisits the same key and is not reported here (`detect_replication_cycles`
/// warns about it).
pub fn replication_nesting_errors(rules: &[ReplicationRule]) -> Vec<String> {
    use crate::replication::planner::compile_rule_globs;
    use crate::replication::{normalize_prefix, rewrite_key};
    const MAX_KEY_LEN: usize = 1024; // the S3 key limit
    const MAX_STATES: usize = 10_000;

    struct Hop<'a> {
        name: &'a str,
        src_bucket: &'a str,
        src_prefix: String,
        dst_bucket: &'a str,
        dst_prefix: String,
        include: globset::GlobSet,
        exclude: globset::GlobSet,
    }
    let hops: Vec<Hop> = rules
        .iter()
        .filter(|r| r.enabled)
        .filter_map(|r| {
            let (include, exclude) = compile_rule_globs(r).ok()?;
            Some(Hop {
                name: &r.name,
                src_bucket: &r.source.bucket,
                src_prefix: normalize_prefix(&r.source.prefix),
                dst_bucket: &r.destination.bucket,
                dst_prefix: normalize_prefix(&r.destination.prefix),
                include,
                exclude,
            })
        })
        .collect();
    let applies = |h: &Hop, bucket: &str, key: &str| {
        h.src_bucket == bucket
            && key.starts_with(&h.src_prefix)
            && (h.include.is_empty() || h.include.is_match(key))
            && !h.exclude.is_match(key)
    };

    let mut errors = Vec::new();
    for start in hops.iter().filter(|h| h.include.is_empty()) {
        let probe = format!("{}probe", start.src_prefix);
        let mut stack: Vec<(String, String, Vec<&str>)> =
            vec![(start.src_bucket.to_string(), probe, Vec::new())];
        let mut seen = std::collections::HashSet::new();
        'search: while let Some((bucket, key, path)) = stack.pop() {
            if seen.len() >= MAX_STATES {
                break;
            }
            if !seen.insert((bucket.clone(), key.clone())) {
                continue;
            }
            for h in hops.iter().filter(|h| applies(h, &bucket, &key)) {
                let Ok(next) = rewrite_key(&h.src_prefix, &h.dst_prefix, &key) else {
                    continue;
                };
                let mut next_path = path.clone();
                next_path.push(h.name);
                if next.len() > MAX_KEY_LEN {
                    errors.push(format!(
                        "replication rule(s) {} copy their own output into a deeper \
                         prefix without end (e.g. a destination inside the source \
                         prefix) — move the destination out of the source scope, or \
                         exclude it with exclude_globs",
                        next_path
                            .iter()
                            .map(|n| format!("'{n}'"))
                            .collect::<Vec<_>>()
                            .join(" -> ")
                    ));
                    break 'search;
                }
                stack.push((h.dst_bucket.to_string(), next, next_path));
            }
        }
    }
    errors.sort();
    errors.dedup();
    errors
}

pub fn validate_replication(cfg: &ReplicationConfig) -> Vec<String> {
    let mut warnings = Vec::new();

    // tick_interval parses as humantime.
    match humantime::parse_duration(&cfg.tick_interval) {
        Ok(d) => {
            let secs: u64 = d.as_secs();
            if secs < MIN_TICK_INTERVAL_SECS {
                warnings.push(format!(
                    "replication.tick_interval={} is below the minimum {}s",
                    cfg.tick_interval, MIN_TICK_INTERVAL_SECS
                ));
            }
        }
        Err(e) => {
            warnings.push(format!(
                "replication.tick_interval={} is not a valid humantime duration: {}",
                cfg.tick_interval, e
            ));
        }
    }

    let lease_ttl = match humantime::parse_duration(&cfg.lease_ttl) {
        Ok(d) => {
            let secs = d.as_secs();
            if secs < MIN_LEASE_TTL_SECS {
                warnings.push(format!(
                    "replication.lease_ttl={} is below the minimum {}s",
                    cfg.lease_ttl, MIN_LEASE_TTL_SECS
                ));
            }
            Some(secs)
        }
        Err(e) => {
            warnings.push(format!(
                "replication.lease_ttl={} is not a valid humantime duration: {}",
                cfg.lease_ttl, e
            ));
            None
        }
    };

    let heartbeat = match humantime::parse_duration(&cfg.heartbeat_interval) {
        Ok(d) => {
            let secs = d.as_secs();
            if secs < MIN_HEARTBEAT_INTERVAL_SECS {
                warnings.push(format!(
                    "replication.heartbeat_interval={} is below the minimum {}s",
                    cfg.heartbeat_interval, MIN_HEARTBEAT_INTERVAL_SECS
                ));
            }
            Some(secs)
        }
        Err(e) => {
            warnings.push(format!(
                "replication.heartbeat_interval={} is not a valid humantime duration: {}",
                cfg.heartbeat_interval, e
            ));
            None
        }
    };

    if let (Some(lease_ttl), Some(heartbeat)) = (lease_ttl, heartbeat) {
        if heartbeat >= lease_ttl {
            warnings.push(format!(
                "replication.heartbeat_interval={} must be lower than replication.lease_ttl={}",
                cfg.heartbeat_interval, cfg.lease_ttl
            ));
        }
    }

    // Concurrency knobs: warn on out-of-range, the worker clamps at use.
    if cfg.transfers == 0 || cfg.transfers > 64 {
        warnings.push(format!(
            "replication.transfers={} out of range [1,64]; clamped at runtime",
            cfg.transfers
        ));
    }
    if cfg.upload_concurrency == 0 || cfg.upload_concurrency > 16 {
        warnings.push(format!(
            "replication.upload_concurrency={} out of range [1,16]; clamped at runtime",
            cfg.upload_concurrency
        ));
    }
    if cfg.dir_concurrency == 0 || cfg.dir_concurrency > 16 {
        warnings.push(format!(
            "replication.dir_concurrency={} out of range [1,16]; clamped at runtime",
            cfg.dir_concurrency
        ));
    }

    // Per-rule checks.
    let mut seen_names = std::collections::HashSet::new();
    for rule in &cfg.rules {
        let source_norm = crate::replication::normalize_prefix(&rule.source.prefix);
        if source_norm != rule.source.prefix {
            warnings.push(format!(
                "replication rule '{}' source.prefix {:?} will be normalized to {:?}",
                rule.name, rule.source.prefix, source_norm
            ));
        }
        let dest_norm = crate::replication::normalize_prefix(&rule.destination.prefix);
        if dest_norm != rule.destination.prefix {
            warnings.push(format!(
                "replication rule '{}' destination.prefix {:?} will be normalized to {:?}",
                rule.name, rule.destination.prefix, dest_norm
            ));
        }

        if !is_valid_replication_rule_name(&rule.name) {
            warnings.push(format!(
                "replication rule name '{}' is invalid (must match [A-Za-z0-9_.-]{{1,64}})",
                rule.name
            ));
            continue;
        }
        if crate::replication::state_store::RESERVED_STATE_KEYS.contains(&rule.name.as_str()) {
            warnings.push(format!(
                "replication rule name '{}' is reserved for the proxy's own state — rename the rule",
                rule.name
            ));
            continue;
        }
        if !seen_names.insert(rule.name.clone()) {
            warnings.push(format!(
                "replication rule name '{}' is duplicated — the first entry wins",
                rule.name
            ));
            continue;
        }

        // Interval parses + meets minimum.
        match humantime::parse_duration(&rule.interval) {
            Ok(d) => {
                let secs: u64 = d.as_secs();
                if secs < MIN_RULE_INTERVAL_SECS {
                    warnings.push(format!(
                        "replication rule '{}' interval={} below minimum {}s",
                        rule.name, rule.interval, MIN_RULE_INTERVAL_SECS
                    ));
                }
            }
            Err(e) => {
                warnings.push(format!(
                    "replication rule '{}' interval={} invalid: {}",
                    rule.name, rule.interval, e
                ));
            }
        }

        if rule.batch_size == 0 || rule.batch_size > MAX_BATCH_SIZE {
            warnings.push(format!(
                "replication rule '{}' batch_size={} outside [1, {}]",
                rule.name, rule.batch_size, MAX_BATCH_SIZE
            ));
        }

        // A self-loop (source == destination) is a case of a destination
        // that contains its source: `replication_scope_overlap_errors`,
        // which needs the bucket routing (`Config::check`).

        // A glob that does not compile is fatal: `replication_gate`.
    }

    // Cycle detection across rules. A 2-hop cycle (A→B, B→A with
    // overlapping prefixes) would cause pathological write-amplification
    // because each tick finds objects to copy back.
    warnings.extend(detect_replication_cycles(&cfg.rules));
    // Fatal in `replication_gate` (on change); a warning here so a config that
    // already had it still loads and says so.
    warnings.extend(replication_nesting_errors(&cfg.rules));

    warnings
}

// ────────────────────────────────────────────────────────────────────────
// Lifecycle config validation — pure, unit-testable, no I/O.
// ────────────────────────────────────────────────────────────────────────

const MIN_LIFECYCLE_TICK_INTERVAL_SECS: u64 = 60;
const MAX_LIFECYCLE_BATCH_SIZE: u32 = 10_000;

/// Validate delete-only lifecycle config. Warning-only to preserve the
/// existing `Config::check` contract; runtime run-now still refuses disabled
/// global/rule switches before deleting anything.
pub fn validate_lifecycle(cfg: &LifecycleConfig) -> Vec<String> {
    let mut warnings = Vec::new();

    match humantime::parse_duration(&cfg.tick_interval) {
        Ok(d) => {
            if d.as_secs() < MIN_LIFECYCLE_TICK_INTERVAL_SECS {
                warnings.push(format!(
                    "lifecycle.tick_interval={} is below the minimum {}s",
                    cfg.tick_interval, MIN_LIFECYCLE_TICK_INTERVAL_SECS
                ));
            }
        }
        Err(e) => warnings.push(format!(
            "lifecycle.tick_interval={} is not a valid humantime duration: {}",
            cfg.tick_interval, e
        )),
    }

    if cfg.max_failures_retained == 0 {
        warnings.push(
            "lifecycle.max_failures_retained=0 hides lifecycle run failures from API responses"
                .to_string(),
        );
    }

    let mut seen_names = std::collections::HashSet::new();
    for rule in &cfg.rules {
        if !is_valid_replication_rule_name(&rule.name) {
            warnings.push(format!(
                "lifecycle rule name '{}' is invalid (must match [A-Za-z0-9_.-]{{1,64}})",
                rule.name
            ));
            continue;
        }
        if !seen_names.insert(rule.name.clone()) {
            warnings.push(format!(
                "lifecycle rule name '{}' is duplicated — the first entry wins",
                rule.name
            ));
            continue;
        }

        let prefix_norm = crate::replication::normalize_prefix(&rule.prefix);
        if prefix_norm != rule.prefix {
            warnings.push(format!(
                "lifecycle rule '{}' prefix {:?} will be normalized to {:?}",
                rule.name, rule.prefix, prefix_norm
            ));
        }

        if let LifecycleAction::Transition(action) = &rule.action {
            if action.destination.bucket.trim().is_empty() {
                warnings.push(format!(
                    "lifecycle rule '{}' transition destination bucket is empty",
                    rule.name
                ));
            }
            let dest_prefix_norm = crate::replication::normalize_prefix(&action.destination.prefix);
            if dest_prefix_norm != action.destination.prefix {
                warnings.push(format!(
                    "lifecycle rule '{}' transition destination prefix {:?} will be normalized to {:?}",
                    rule.name, action.destination.prefix, dest_prefix_norm
                ));
            }
            if action.delete_source_after_success
                && action.destination.bucket == rule.bucket
                && dest_prefix_norm == prefix_norm
            {
                warnings.push(format!(
                    "lifecycle rule '{}' transition deletes source after copying to the same bucket/prefix",
                    rule.name
                ));
            }
        }

        // expire_after vs. action: age-based actions (delete/transition) REQUIRE a
        // valid expire_after; retain-newest selects by count and ignores it.
        match &rule.action {
            LifecycleAction::RetainNewest(action) => {
                if action.count == 0 {
                    warnings.push(format!(
                        "lifecycle rule '{}' retain-newest count=0 would delete everything — use a delete rule if that is intended",
                        rule.name
                    ));
                }
                if let Some(min_age) = &action.qualify.min_age {
                    if let Err(e) = humantime::parse_duration(min_age) {
                        warnings.push(format!(
                            "lifecycle rule '{}' qualify.min_age={} invalid: {}",
                            rule.name, min_age, e
                        ));
                    }
                }
                if let Some(protect) = &action.protect_younger_than {
                    if let Err(e) = humantime::parse_duration(protect) {
                        warnings.push(format!(
                            "lifecycle rule '{}' protect_younger_than={} invalid: {}",
                            rule.name, protect, e
                        ));
                    }
                }
                if rule.expire_after.is_some() {
                    warnings.push(format!(
                        "lifecycle rule '{}' sets expire_after but uses retain-newest — expire_after is ignored for count-based rules",
                        rule.name
                    ));
                }
            }
            LifecycleAction::Delete | LifecycleAction::Transition(_) => {
                match rule.expire_after.as_deref() {
                    None => warnings.push(format!(
                        "lifecycle rule '{}' {} action requires expire_after",
                        rule.name,
                        rule.action.kind()
                    )),
                    Some(expire_after) => match humantime::parse_duration(expire_after) {
                        Ok(d) if d.as_secs() == 0 => warnings.push(format!(
                            "lifecycle rule '{}' expire_after={} would expire everything immediately",
                            rule.name, expire_after
                        )),
                        Ok(_) => {}
                        Err(e) => warnings.push(format!(
                            "lifecycle rule '{}' expire_after={} invalid: {}",
                            rule.name, expire_after, e
                        )),
                    },
                }
            }
        }

        if rule.batch_size == 0 || rule.batch_size > MAX_LIFECYCLE_BATCH_SIZE {
            warnings.push(format!(
                "lifecycle rule '{}' batch_size={} outside [1, {}]",
                rule.name, rule.batch_size, MAX_LIFECYCLE_BATCH_SIZE
            ));
        }

        for glob in rule.include_globs.iter().chain(rule.exclude_globs.iter()) {
            if globset::Glob::new(glob).is_err() {
                warnings.push(format!(
                    "lifecycle rule '{}' glob pattern {:?} is invalid",
                    rule.name, glob
                ));
            }
        }
    }

    warnings
}

/// Validate event-delivery config. Warning-only to match `Config::check`;
/// the dispatcher still treats invalid/missing webhook config as inactive.
pub fn validate_event_delivery(cfg: &EventDeliveryConfig) -> Vec<String> {
    let mut warnings = Vec::new();
    if cfg.enabled && cfg.webhook_endpoints().is_empty() && !cfg.uses_slack_bot_token() {
        warnings.push(
            "event_delivery.enabled=true but no webhook endpoint (or Slack bot token) is configured; dispatcher will stay inactive"
                .to_string(),
        );
    }

    // The SAME policy the dispatcher enforces at delivery time. An apply that
    // ADDS such a URL is refused; one already in the config (an older
    // version accepted it) is only warned about, so the proxy still boots.
    for (label, url, e) in cfg.refused_webhook_urls() {
        warnings.push(format!(
            "{label} {url:?} will be refused when events are delivered: {e}. \
             Set event_delivery.allow_local: true for a receiver on http:// or a private address"
        ));
    }

    for (name, value) in &cfg.webhook_headers {
        if reqwest::header::HeaderName::from_bytes(name.as_bytes()).is_err() {
            warnings.push(format!(
                "event_delivery.webhook_headers has invalid header name {name:?}"
            ));
        }
        if reqwest::header::HeaderValue::from_str(value).is_err() {
            warnings.push(format!(
                "event_delivery.webhook_headers[{name:?}] is not a valid HTTP header value"
            ));
        }
    }

    for (label, value) in [
        ("event_delivery.tick_interval", &cfg.tick_interval),
        ("event_delivery.request_timeout", &cfg.request_timeout),
        ("event_delivery.retry_base", &cfg.retry_base),
        ("event_delivery.retry_max", &cfg.retry_max),
        ("event_delivery.stale_claim_after", &cfg.stale_claim_after),
        (
            "event_delivery.delivered_retention",
            &cfg.delivered_retention,
        ),
    ] {
        if let Err(e) = humantime::parse_duration(value) {
            warnings.push(format!(
                "{label}={value:?} is not a valid humantime duration: {e}"
            ));
        }
    }

    if cfg.batch_size == 0 || cfg.batch_size > 500 {
        warnings.push(format!(
            "event_delivery.batch_size={} outside [1, 500]; dispatcher will clamp it",
            cfg.batch_size
        ));
    }
    if cfg.max_attempts == 0 {
        warnings.push("event_delivery.max_attempts=0; dispatcher will treat it as 1".to_string());
    }
    if cfg.prune_batch == 0 {
        warnings.push("event_delivery.prune_batch=0 disables delivered-row pruning".to_string());
    }
    if cfg.delivered_max_rows == 0 {
        warnings.push(
            "event_delivery.delivered_max_rows=0 prunes delivered rows on the next dispatcher tick"
                .to_string(),
        );
    }

    // Slack-format validation.
    if cfg.format == EventDeliveryFormat::Slack {
        // A bot-token config needs SOME destination: either per-route channels
        // OR the single slack_channel fallback.
        let has_single_channel = cfg
            .slack_channel
            .as_deref()
            .map(|c| !c.trim().is_empty())
            .unwrap_or(false);
        if cfg.uses_slack_bot_token() && cfg.slack_routes.is_empty() && !has_single_channel {
            warnings.push(
                "event_delivery: Slack bot-token mode needs either slack_channel or slack_routes; messages will fail until one is set"
                    .to_string(),
            );
        }
        if !cfg.slack_routes.is_empty() && !cfg.uses_slack_bot_token() {
            warnings.push(
                "event_delivery.slack_routes only applies in bot-token mode (Incoming Webhook URLs are bound to one channel); routes will be ignored"
                    .to_string(),
            );
        }
        for (i, route) in cfg.slack_routes.iter().enumerate() {
            if route.channel.trim().is_empty() {
                warnings.push(format!(
                    "event_delivery.slack_routes[{i}] has an empty channel"
                ));
            }
            for p in &route.prefix_globs {
                if globset::Glob::new(p).is_err() {
                    warnings.push(format!(
                        "event_delivery.slack_routes[{i}].prefix_globs has invalid glob {p:?}"
                    ));
                }
            }
        }
        for (label, patterns) in [
            ("slack_include_globs", &cfg.slack_include_globs),
            ("slack_exclude_globs", &cfg.slack_exclude_globs),
        ] {
            for p in patterns {
                if globset::Glob::new(p).is_err() {
                    warnings.push(format!("event_delivery.{label} has invalid glob {p:?}"));
                }
            }
        }
        const KNOWN_KINDS: [&str; 6] = [
            "ObjectCreated",
            "ObjectDeleted",
            "ObjectCopied",
            "ReplicationObjectCopied",
            "LifecycleTransitioned",
            "LifecycleExpired",
        ];
        for k in &cfg.slack_notify_kinds {
            if !KNOWN_KINDS.contains(&k.as_str()) {
                warnings.push(format!(
                    "event_delivery.slack_notify_kinds has unknown kind {k:?}"
                ));
            }
        }
    }

    warnings
}

/// Pure cycle detection: report all rules that form a cycle with another.
/// A cycle exists when there's a chain of rules whose source+prefix
/// graph returns to the starting bucket+prefix.
///
/// Exposed `pub(crate)` so unit tests can pin the behaviour.
pub(crate) fn detect_replication_cycles(rules: &[ReplicationRule]) -> Vec<String> {
    use std::collections::{HashMap, HashSet};

    /// `(bucket, prefix)` identifies a node in the replication graph.
    type Node = (String, String);

    // Edge list: source node -> list of (dest node, rule_name).
    let mut edges: HashMap<Node, Vec<(Node, String)>> = HashMap::new();
    for rule in rules {
        let src: Node = (
            rule.source.bucket.clone(),
            crate::replication::normalize_prefix(&rule.source.prefix),
        );
        let dst: Node = (
            rule.destination.bucket.clone(),
            crate::replication::normalize_prefix(&rule.destination.prefix),
        );
        edges.entry(src).or_default().push((dst, rule.name.clone()));
    }

    let mut warnings = Vec::new();
    let mut seen_cycles: HashSet<String> = HashSet::new();

    // For each node, run a bounded DFS looking for a return.
    for start in edges.keys() {
        let mut stack: Vec<(Node, Vec<String>)> = vec![(start.clone(), Vec::new())];
        let mut visited: HashSet<Node> = HashSet::new();
        while let Some((node, path)) = stack.pop() {
            if !visited.insert(node.clone()) {
                continue;
            }
            if let Some(targets) = edges.get(&node) {
                for (next, rule_name) in targets {
                    let mut next_path = path.clone();
                    next_path.push(rule_name.clone());
                    if next == start {
                        // Cycle found! Deduplicate by the sorted rule-names
                        // set so the warnings list stays clean.
                        let mut sorted = next_path.clone();
                        sorted.sort();
                        let key = sorted.join("|");
                        if seen_cycles.insert(key) {
                            warnings.push(format!(
                                "replication rules form a cycle: {}",
                                next_path.join(" -> ")
                            ));
                        }
                        continue;
                    }
                    stack.push((next.clone(), next_path));
                }
            }
        }
    }

    warnings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_added_refused_webhook_urls_block_an_apply() {
        let local = |allow_local| EventDeliveryConfig {
            enabled: true,
            webhook_urls: vec!["http://127.0.0.1:5056/hook".into()],
            allow_local,
            ..Default::default()
        };
        let empty = EventDeliveryConfig::default();
        assert_eq!(local(false).newly_refused_webhook_urls(&empty).len(), 1);
        assert!(local(true).newly_refused_webhook_urls(&empty).is_empty());
        // Already there before: warned about, not refused.
        assert!(local(false)
            .newly_refused_webhook_urls(&local(false))
            .is_empty());
        // Turning allow_local off makes it newly refused.
        assert_eq!(
            local(false).newly_refused_webhook_urls(&local(true)).len(),
            1
        );
        // Metadata is refused even with allow_local.
        let imds = EventDeliveryConfig {
            webhook_url: Some("http://169.254.169.254/x".into()),
            allow_local: true,
            ..Default::default()
        };
        assert_eq!(imds.newly_refused_webhook_urls(&empty).len(), 1);
    }

    /// Validation must agree with the delivery-time URL policy: an http:// or
    /// loopback webhook applied cleanly and then failed every event.
    #[test]
    fn event_delivery_warns_about_urls_the_dispatcher_refuses() {
        let cfg = EventDeliveryConfig {
            enabled: true,
            webhook_urls: vec![
                "http://hooks.example.com/x".into(),
                "https://127.0.0.1/x".into(),
                "https://hooks.example.com/ok".into(),
            ],
            ..Default::default()
        };
        let w = validate_event_delivery(&cfg);
        assert!(
            w.iter()
                .any(|m| m.contains("http://hooks.example.com/x") && m.contains("scheme 'http'")),
            "{w:?}"
        );
        assert!(w.iter().any(|m| m.contains("https://127.0.0.1/x")), "{w:?}");
        assert!(
            !w.iter().any(|m| m.contains("/ok")),
            "a valid https URL is fine: {w:?}"
        );
    }
    /// R7: one `advanced.jobs` setting. Unset keeps each subsystem's own
    /// default; a TTL alone gives a third of it as heartbeat; the heartbeat
    /// always stays below the TTL; a bad value is ignored.
    #[test]
    fn jobs_lease_timing_truth_table() {
        let t = |ttl: Option<&str>, hb: Option<&str>, d: LeaseTiming| {
            let r = JobsConfig {
                lease_ttl: ttl.map(str::to_string),
                heartbeat_interval: hb.map(str::to_string),
            }
            .lease_timing(d);
            (r.ttl_secs, r.heartbeat_secs)
        };
        use LeaseTiming as L;
        assert_eq!(t(None, None, L::MAINTENANCE), (60, 20));
        assert_eq!(t(None, None, L::LIFECYCLE), (300, 60));
        assert_eq!(t(None, None, L::PARITY), (1800, 600));
        assert_eq!(t(None, None, L::RULE_DELETE), (60, 20));
        for d in [L::MAINTENANCE, L::LIFECYCLE, L::PARITY, L::RULE_DELETE] {
            assert_eq!(t(Some("2m"), None, d), (120, 40));
            assert_eq!(t(Some("2m"), Some("30s"), d), (120, 30));
        }
        // Heartbeat alone keeps the subsystem TTL; at or above it → TTL/2.
        assert_eq!(t(None, Some("30s"), L::LIFECYCLE), (300, 30));
        assert_eq!(t(None, Some("90s"), L::MAINTENANCE), (60, 30));
        assert_eq!(t(Some("30s"), Some("30s"), L::PARITY), (30, 15));
        // Unparseable or below the minimum: ignored.
        assert_eq!(t(Some("soon"), None, L::LIFECYCLE), (300, 60));
        assert_eq!(t(Some("10s"), Some("1s"), L::MAINTENANCE), (60, 20));
    }

    #[test]
    fn jobs_validation_names_each_ignored_value() {
        assert!(validate_jobs(&JobsConfig::default()).is_empty());
        let w = validate_jobs(&JobsConfig {
            lease_ttl: Some("10s".into()),
            heartbeat_interval: Some("x".into()),
        });
        assert_eq!(w.len(), 2, "{w:?}");
        assert!(w[0].contains("advanced.jobs.lease_ttl") && w[0].contains("minimum"));
        assert!(w[1].contains("advanced.jobs.heartbeat_interval"));
        let w = validate_jobs(&JobsConfig {
            lease_ttl: Some("30s".into()),
            heartbeat_interval: Some("30s".into()),
        });
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].contains("must be lower"), "{w:?}");
    }

    /// `advanced.jobs` parses from the sectioned YAML, reaches the flat
    /// config, and a default config exports no `jobs` key.
    #[test]
    fn advanced_jobs_round_trips_through_yaml() {
        let cfg = Config::from_yaml_str(
            "advanced:\n  jobs:\n    lease_ttl: 2m\n    heartbeat_interval: 30s\n",
        )
        .unwrap();
        assert_eq!(cfg.jobs.lease_ttl.as_deref(), Some("2m"));
        assert_eq!(cfg.jobs.heartbeat_interval.as_deref(), Some("30s"));
        let back = SectionedConfig::from_flat(&cfg);
        assert_eq!(back.advanced.jobs, cfg.jobs);
        let yaml = serde_yaml::to_string(&SectionedConfig::from_flat(&Config::default())).unwrap();
        assert!(!yaml.contains("jobs"), "{yaml}");
    }

    use crate::config::Config;

    #[test]
    fn round_trips_default_config() {
        let flat = Config::default();
        let sectioned = SectionedConfig::from_flat(&flat);
        let back = sectioned.into_flat().unwrap();
        assert_eq!(flat, back, "default Config must round-trip losslessly");
    }

    #[test]
    fn round_trips_populated_config() {
        let flat = Config {
            max_delta_ratio: 0.42,
            cache_size_mb: 512,
            access_key_id: Some("AKIA".into()),
            secret_access_key: Some("secret".into()),
            log_level: "info".into(),
            ..Config::default()
        };
        let sectioned = SectionedConfig::from_flat(&flat);
        let back = sectioned.into_flat().unwrap();
        assert_eq!(flat, back);
    }

    #[test]
    fn omits_default_scalars_from_advanced() {
        let flat = Config::default();
        let sectioned = SectionedConfig::from_flat(&flat);
        // All AdvancedSection Option<T>s should be None for a default Config,
        // so the emitted YAML has no `advanced:` section at all.
        assert_eq!(sectioned.advanced, AdvancedSection::default());
        // AccessSection also defaults empty when Config has no creds.
        assert_eq!(sectioned.access, AccessSection::default());
        // StorageSection's backend is the default Filesystem, so it's
        // omitted from serialisation. Non-default scalars (buckets,
        // backends) are also empty collections — hence StorageSection
        // equals its Default.
        assert_eq!(sectioned.storage, StorageSection::default());
    }

    #[test]
    fn yaml_sectioned_shape_emits_four_sections_only_when_non_default() {
        let flat = Config {
            max_delta_ratio: 0.25,
            ..Config::default()
        };
        let sectioned = SectionedConfig::from_flat(&flat);
        let yaml = serde_yaml::to_string(&sectioned).unwrap();
        assert!(
            yaml.contains("advanced:"),
            "overridden max_delta_ratio should surface an advanced section, got: {yaml}"
        );
        assert!(
            !yaml.contains("access:"),
            "default access should be omitted, got: {yaml}"
        );
        assert!(
            !yaml.contains("storage:"),
            "default storage should be omitted, got: {yaml}"
        );
    }

    // ── Phase 3b.1: storage shorthand ─────────────────────────────────

    #[test]
    fn storage_s3_shorthand_expands_to_s3_backend() {
        let mut storage = StorageSection {
            s3: Some("https://minio.example.com".into()),
            region: Some("eu-central-1".into()),
            access_key_id: Some("AKIA".into()),
            secret_access_key: Some("secret".into()),
            ..Default::default()
        };
        storage.normalize().unwrap();
        match &storage.backend {
            BackendConfig::S3 {
                endpoint,
                region,
                access_key_id,
                secret_access_key,
                force_path_style,
                ..
            } => {
                assert_eq!(endpoint.as_deref(), Some("https://minio.example.com"));
                assert_eq!(region, "eu-central-1");
                assert_eq!(access_key_id.as_deref(), Some("AKIA"));
                assert_eq!(secret_access_key.as_deref(), Some("secret"));
                assert!(*force_path_style, "force_path_style default is true");
            }
            other => panic!("expected S3 backend, got {other:?}"),
        }
        // Shorthand fields must be drained after expansion.
        assert!(storage.s3.is_none());
        assert!(storage.region.is_none());
        assert!(storage.access_key_id.is_none());
        assert!(storage.secret_access_key.is_none());
    }

    #[test]
    fn storage_s3_shorthand_uses_us_east_1_when_region_absent() {
        let mut storage = StorageSection {
            s3: Some("https://example.com".into()),
            ..Default::default()
        };
        storage.normalize().unwrap();
        match &storage.backend {
            BackendConfig::S3 { region, .. } => assert_eq!(region, "us-east-1"),
            other => panic!("expected S3 backend, got {other:?}"),
        }
    }

    #[test]
    fn storage_filesystem_shorthand_expands_to_fs_backend() {
        let mut storage = StorageSection {
            filesystem: Some("/var/dgp".into()),
            ..Default::default()
        };
        storage.normalize().unwrap();
        match &storage.backend {
            BackendConfig::Filesystem { path } => {
                assert_eq!(path.to_str(), Some("/var/dgp"));
            }
            other => panic!("expected Filesystem backend, got {other:?}"),
        }
        assert!(storage.filesystem.is_none());
    }

    #[test]
    fn storage_shorthand_mixed_s3_and_filesystem_is_error() {
        let mut storage = StorageSection {
            s3: Some("https://example.com".into()),
            filesystem: Some("/var/dgp".into()),
            ..Default::default()
        };
        let err = storage
            .normalize()
            .expect_err("s3: and filesystem: together must be rejected");
        assert!(
            err.contains("s3") && err.contains("filesystem"),
            "error must name both fields, got: {err}"
        );
    }

    #[test]
    fn storage_shorthand_combined_with_explicit_backend_is_error() {
        let mut storage = StorageSection {
            s3: Some("https://example.com".into()),
            backend: BackendConfig::Filesystem {
                path: "/explicit".into(),
            },
            ..Default::default()
        };
        let err = storage
            .normalize()
            .expect_err("s3: together with explicit backend: must be rejected");
        assert!(
            err.contains("shorthand") && err.contains("backend"),
            "error must explain the conflict, got: {err}"
        );
    }

    #[test]
    fn storage_shorthand_companion_without_anchor_is_error() {
        // `region:` alone has nothing to attach to — it's not valid on
        // the canonical `backend: { type: S3, ... }` form either. Make
        // sure the operator sees a clear error.
        let mut storage = StorageSection {
            region: Some("eu-central-1".into()),
            ..Default::default()
        };
        let err = storage
            .normalize()
            .expect_err("region without s3: must be rejected");
        assert!(
            err.contains("region") || err.contains("companion"),
            "error must name the orphaned field, got: {err}"
        );
    }

    #[test]
    fn storage_no_shorthand_is_noop() {
        // A storage section with only the canonical `backend:` must not
        // be modified by normalize. This is the hot path for legacy
        // configs.
        let original = StorageSection {
            backend: BackendConfig::Filesystem {
                path: "/data".into(),
            },
            ..Default::default()
        };
        let mut storage = original.clone();
        storage.normalize().unwrap();
        assert_eq!(storage, original);
    }

    // ── Phase 3b.1 hardening: input validation ────────────────────────

    #[test]
    fn storage_s3_empty_endpoint_rejected() {
        let mut storage = StorageSection {
            s3: Some(String::new()),
            ..Default::default()
        };
        let err = storage
            .normalize()
            .expect_err("empty s3 endpoint must be rejected");
        assert!(
            err.contains("empty"),
            "error must name the problem, got: {err}"
        );
    }

    #[test]
    fn storage_s3_missing_scheme_rejected() {
        let mut storage = StorageSection {
            s3: Some("minio:9000".into()),
            ..Default::default()
        };
        let err = storage
            .normalize()
            .expect_err("scheme-less s3 endpoint must be rejected");
        assert!(
            err.contains("http") && err.contains("minio:9000"),
            "error must guide the operator, got: {err}"
        );
    }

    #[test]
    fn storage_s3_scheme_case_insensitive() {
        // HTTP:// and HTTPS:// should be accepted — the AWS SDK is case-
        // insensitive on schemes.
        let mut storage = StorageSection {
            s3: Some("HTTPS://example.com".into()),
            ..Default::default()
        };
        storage.normalize().unwrap();
    }

    #[test]
    fn storage_s3_pathological_length_rejected() {
        let huge = "http://".to_string() + &"a".repeat(5000);
        let mut storage = StorageSection {
            s3: Some(huge),
            ..Default::default()
        };
        let err = storage
            .normalize()
            .expect_err("pathologically long URL must be rejected");
        assert!(
            err.contains("chars"),
            "error must mention length, got: {err}"
        );
    }

    #[test]
    fn storage_filesystem_empty_path_rejected() {
        let mut storage = StorageSection {
            filesystem: Some(std::path::PathBuf::new()),
            ..Default::default()
        };
        let err = storage
            .normalize()
            .expect_err("empty filesystem path must be rejected");
        assert!(
            err.contains("empty"),
            "error must name the problem, got: {err}"
        );
    }

    #[test]
    fn storage_filesystem_parent_escape_rejected() {
        let mut storage = StorageSection {
            filesystem: Some("/var/lib/dgp/../../etc".into()),
            ..Default::default()
        };
        let err = storage
            .normalize()
            .expect_err("path with `..` components must be rejected");
        assert!(
            err.contains(".."),
            "error must name the problem, got: {err}"
        );
    }

    #[test]
    fn storage_filesystem_relative_parent_also_rejected() {
        let mut storage = StorageSection {
            filesystem: Some("../oops".into()),
            ..Default::default()
        };
        let err = storage
            .normalize()
            .expect_err("relative path with `..` must be rejected");
        assert!(err.contains(".."));
    }

    // ────────────────────────────────────────────────────────────────
    // Replication validation + cycle detection tests
    // ────────────────────────────────────────────────────────────────

    /// Every bucket is its own storage on one backend.
    fn plain(bucket: &str) -> crate::config::StorageKey {
        crate::config::StorageKey {
            backend: "default".into(),
            real_bucket: bucket.into(),
        }
    }

    /// [`replication_gate`] with no aliases on either side.
    fn gate(old: &ReplicationConfig, new: &ReplicationConfig) -> Result<(), Vec<String>> {
        replication_gate(old, new, &plain, &plain)
    }

    fn rule(name: &str, src: (&str, &str), dst: (&str, &str), interval: &str) -> ReplicationRule {
        ReplicationRule {
            name: name.to_string(),
            enabled: true,
            source: ReplicationEndpoint {
                bucket: src.0.to_string(),
                prefix: src.1.to_string(),
            },
            destination: ReplicationEndpoint {
                bucket: dst.0.to_string(),
                prefix: dst.1.to_string(),
            },
            interval: interval.to_string(),
            batch_size: 100,
            replicate_deletes: false,
            conflict: ConflictPolicy::NewerWins,
            strict_content_diff: false,
            include_globs: Vec::new(),
            exclude_globs: default_exclude_globs(),
        }
    }

    #[test]
    fn replication_validation_accepts_default() {
        let warnings = validate_replication(&ReplicationConfig::default());
        assert!(
            warnings.is_empty(),
            "default should be valid: {:?}",
            warnings
        );
    }

    #[test]
    fn replication_validation_rejects_bad_rule_name() {
        let cfg = ReplicationConfig {
            rules: vec![rule("has spaces!", ("a", ""), ("b", ""), "1h")],
            ..Default::default()
        };
        let warnings = validate_replication(&cfg);
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("invalid") && w.contains("has spaces!")),
            "{:?}",
            warnings
        );
    }

    #[test]
    fn replication_validation_flags_duplicate_rule_name() {
        let cfg = ReplicationConfig {
            rules: vec![
                rule("r1", ("a", ""), ("b", ""), "1h"),
                rule("r1", ("c", ""), ("d", ""), "1h"),
            ],
            ..Default::default()
        };
        let warnings = validate_replication(&cfg);
        assert!(warnings.iter().any(|w| w.contains("duplicated")));
    }

    /// D18: a rule whose destination lies inside its own source scope copies
    /// its own output again on every run: `b/` → `b/backup/` writes
    /// `backup/x`, then `backup/backup/x`, and so on. Same for a chain of rules
    /// whose composed rewrite grows the key. Unambiguous → a fatal gate error.
    #[test]
    fn replication_gate_rejects_unbounded_nesting() {
        let clean = ReplicationConfig::default();
        let nest = |rules: Vec<ReplicationRule>| ReplicationConfig {
            rules,
            ..Default::default()
        };
        // Self-nesting.
        let err = gate(
            &clean,
            &nest(vec![rule("self", ("b", ""), ("b", "backup/"), "1h")]),
        )
        .expect_err("b/ -> b/backup/ must be fatal");
        assert!(err.iter().any(|e| e.contains("self")), "{err:?}");
        // Two rules that together grow the key: a/ -> c/x/, c/ -> a/y/.
        assert!(gate(
            &clean,
            &nest(vec![
                rule("r1", ("a", ""), ("c", "x/"), "1h"),
                rule("r2", ("c", ""), ("a", "y/"), "1h"),
            ])
        )
        .is_err());
        // An exclude glob that stops the recursion makes it safe.
        let mut guarded = rule("guarded", ("b", ""), ("b", "backup/"), "1h");
        guarded.exclude_globs.push("backup/**".into());
        assert!(gate(&clean, &nest(vec![guarded])).is_ok());
        // Disjoint prefixes in one bucket are fine.
        assert!(gate(
            &clean,
            &nest(vec![rule("ok", ("b", "src/"), ("b", "dst/"), "1h")])
        )
        .is_ok());
        // A plain A<->B mirror does not grow keys: not fatal (still warned).
        assert!(gate(
            &clean,
            &nest(vec![
                rule("ab", ("a", ""), ("b", ""), "1h"),
                rule("ba", ("b", ""), ("a", ""), "1h"),
            ])
        )
        .is_ok());
        // A disabled rule does not run: not fatal.
        let mut off = rule("off", ("b", ""), ("b", "backup/"), "1h");
        off.enabled = false;
        assert!(gate(&clean, &nest(vec![off])).is_ok());
    }

    #[test]
    fn replication_gate_rejects_a_glob_that_does_not_compile() {
        // A bad glob used to be a warning: the rule saved, then every run
        // failed. Lifecycle already refused it at config time.
        let mut bad = rule("r1", ("a", ""), ("b", ""), "1h");
        bad.exclude_globs.push("tmp/[".into());
        let err = gate(
            &ReplicationConfig::default(),
            &ReplicationConfig {
                rules: vec![bad],
                ..Default::default()
            },
        )
        .expect_err("a bad glob is fatal");
        assert!(
            err.iter().any(|e| e.contains("tmp/[") && e.contains("r1")),
            "{err:?}"
        );
    }

    #[test]
    fn replication_gate_is_fatal_on_changed_dup_but_lets_unchanged_through() {
        let clean = ReplicationConfig {
            rules: vec![rule("r1", ("a", ""), ("b", ""), "1h")],
            ..Default::default()
        };
        let dup = ReplicationConfig {
            rules: vec![
                rule("r1", ("a", ""), ("b", ""), "1h"),
                rule("r1", ("c", ""), ("d", ""), "1h"),
            ],
            ..Default::default()
        };
        // Introducing a dup is FATAL.
        assert!(gate(&clean, &dup).is_err());
        // A clean config is fine.
        assert!(gate(&clean, &clean).is_ok());
        // A PRE-EXISTING dup that is UNCHANGED downgrades (can't block an
        // unrelated edit) — old == new short-circuits to Ok.
        assert!(gate(&dup, &dup).is_ok());
        // Each dup name reported once.
        assert_eq!(
            replication_duplicate_rule_names(&dup),
            vec!["r1".to_string()]
        );
    }

    #[test]
    fn replication_validation_rejects_too_short_interval() {
        let cfg = ReplicationConfig {
            rules: vec![rule("r1", ("a", ""), ("b", ""), "5s")],
            ..Default::default()
        };
        let warnings = validate_replication(&cfg);
        assert!(warnings.iter().any(|w| w.contains("below minimum")));
    }

    #[test]
    fn replication_validation_flags_a_reserved_rule_name() {
        let cfg = ReplicationConfig {
            rules: vec![rule("__event_consumer__", ("a", ""), ("b", ""), "1h")],
            ..Default::default()
        };
        let warnings = validate_replication(&cfg);
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("'__event_consumer__' is reserved")),
            "{warnings:?}"
        );
    }

    #[test]
    fn replication_validation_rejects_bad_interval() {
        let cfg = ReplicationConfig {
            rules: vec![rule("r1", ("a", ""), ("b", ""), "not-a-duration")],
            ..Default::default()
        };
        let warnings = validate_replication(&cfg);
        assert!(warnings.iter().any(|w| w.contains("invalid")));
    }

    #[test]
    fn replication_validation_flags_bad_lease_timing() {
        let cfg = ReplicationConfig {
            lease_ttl: "10s".to_string(),
            heartbeat_interval: "10s".to_string(),
            ..Default::default()
        };
        let warnings = validate_replication(&cfg);
        assert!(warnings.iter().any(|w| w.contains("lease_ttl")));
        assert!(warnings.iter().any(|w| w.contains("heartbeat_interval")));
    }

    /// NEW-09: a destination that contains its source (equal, or a parent
    /// prefix, on one storage) makes the walk find the source objects as
    /// destination keys with no source twin, and a mirror deletes them.
    /// Fatal in the gate, also through an alias and after normalization.
    #[test]
    fn replication_gate_rejects_a_destination_that_contains_its_source() {
        let clean = ReplicationConfig::default();
        let one = |r: ReplicationRule| ReplicationConfig {
            rules: vec![r],
            ..Default::default()
        };
        for (src, dst) in [
            (("releases", "builds/nightly/"), ("releases", "builds/")),
            (("releases", "builds/"), ("releases", "")),
            (("releases", "pfx"), ("releases", "pfx")),
            (("releases", "/pfx//"), ("releases", "pfx/")),
        ] {
            let err = gate(&clean, &one(rule("loop", src, dst, "1h")))
                .expect_err(&format!("{src:?} -> {dst:?} must be fatal"));
            assert!(
                err.iter()
                    .any(|e| e.contains("'loop'") && e.contains("contains the source")),
                "{err:?}"
            );
        }
        // Another bucket, or a destination inside the source, is not this case.
        assert!(gate(
            &clean,
            &one(rule(
                "ok",
                ("releases", "builds/"),
                ("downloads", "builds/"),
                "1h"
            ))
        )
        .is_ok());
        // A disabled rule counts: run-now runs it.
        let mut off = rule("off", ("releases", "a/"), ("releases", ""), "1h");
        off.enabled = false;
        assert!(gate(&clean, &one(off)).is_err());
    }

    #[test]
    fn replication_gate_rejects_an_aliased_destination_that_contains_its_source() {
        // `releases` and `downloads` both route to hetzner-fsn1/releases.
        let aliased = |b: &str| crate::config::StorageKey {
            backend: "hetzner-fsn1".into(),
            real_bucket: if b == "downloads" {
                "releases".into()
            } else {
                b.into()
            },
        };
        let cfg = ReplicationConfig {
            rules: vec![rule(
                "alias",
                ("releases", "builds/nightly/"),
                ("downloads", "builds/"),
                "1h",
            )],
            ..Default::default()
        };
        let clean = ReplicationConfig::default();
        assert!(replication_gate(&clean, &cfg, &plain, &aliased).is_err());
        // Without the alias the two names are two storages.
        assert!(replication_gate(&clean, &cfg, &plain, &plain).is_ok());
        // An unchanged replication section with a NEW alias is still fatal:
        // the bucket edit makes the overlap.
        assert!(replication_gate(&cfg, &cfg, &plain, &aliased).is_err());
        // A standing overlap does not block an unrelated edit.
        assert!(replication_gate(&cfg, &cfg, &aliased, &aliased).is_ok());
    }

    #[test]
    fn replication_validation_detects_two_hop_cycle() {
        let cfg = ReplicationConfig {
            rules: vec![
                rule("a-to-b", ("bkt_a", ""), ("bkt_b", ""), "1h"),
                rule("b-to-a", ("bkt_b", ""), ("bkt_a", ""), "1h"),
            ],
            ..Default::default()
        };
        let warnings = validate_replication(&cfg);
        let cycle_warns: Vec<_> = warnings.iter().filter(|w| w.contains("cycle")).collect();
        assert!(
            !cycle_warns.is_empty(),
            "expected cycle warning: {:?}",
            warnings
        );
    }

    #[test]
    fn replication_cycle_detection_uses_normalized_prefixes() {
        let cfg = ReplicationConfig {
            rules: vec![
                rule("a-to-b", ("bkt_a", "/pfx//"), ("bkt_b", "mirror"), "1h"),
                rule("b-to-a", ("bkt_b", "mirror/"), ("bkt_a", "pfx/"), "1h"),
            ],
            ..Default::default()
        };
        let warnings = validate_replication(&cfg);
        assert!(
            warnings.iter().any(|w| w.contains("cycle")),
            "expected normalized cycle warning: {:?}",
            warnings
        );
    }

    #[test]
    fn replication_validation_non_cycle_fan_out_is_ok() {
        let cfg = ReplicationConfig {
            rules: vec![
                rule("a-to-b", ("a", ""), ("b", ""), "1h"),
                rule("a-to-c", ("a", ""), ("c", ""), "1h"),
                rule("a-to-d", ("a", ""), ("d", ""), "1h"),
            ],
            ..Default::default()
        };
        let warnings = validate_replication(&cfg);
        assert!(
            warnings.iter().all(|w| !w.contains("cycle")),
            "fan-out is not a cycle: {:?}",
            warnings
        );
    }

    #[test]
    fn replication_validation_rejects_bad_glob() {
        let mut cfg = ReplicationConfig {
            rules: vec![rule("r", ("a", ""), ("b", ""), "1h")],
            ..Default::default()
        };
        cfg.rules[0].include_globs = vec!["[badbracket".to_string()];
        // The gate refuses it (an error, not a warning).
        assert!(gate(&ReplicationConfig::default(), &cfg).is_err());
    }

    #[test]
    fn replication_validation_flags_batch_size_zero() {
        let mut cfg = ReplicationConfig {
            rules: vec![rule("r", ("a", ""), ("b", ""), "1h")],
            ..Default::default()
        };
        cfg.rules[0].batch_size = 0;
        let warnings = validate_replication(&cfg);
        assert!(warnings.iter().any(|w| w.contains("batch_size")));
    }

    #[test]
    fn replication_roundtrip_serde() {
        let cfg = ReplicationConfig {
            enabled: true,
            tick_interval: "30s".to_string(),
            lease_ttl: "60s".to_string(),
            heartbeat_interval: "20s".to_string(),
            max_failures_retained: 100,
            object_timeout: "30m".to_string(),
            object_skip_after_failures: 5,
            transfers: 4,
            upload_concurrency: 4,
            dir_concurrency: 4,
            rules: vec![rule("r", ("a", ""), ("b", ""), "1h")],
        };
        let yaml = serde_yaml::to_string(&cfg).unwrap();
        let back: ReplicationConfig = serde_yaml::from_str(&yaml).unwrap();
        assert_eq!(cfg, back);
    }

    // ───────────────────── retain-newest config (serde + validation) ─────────────

    fn lifecycle_rule_retain(action: LifecycleAction) -> LifecycleRule {
        LifecycleRule {
            name: "keep-last".to_string(),
            enabled: true,
            bucket: "db-archive".to_string(),
            prefix: "nightly/".to_string(),
            action,
            expire_after: None,
            include_globs: vec![],
            exclude_globs: default_lifecycle_exclude_globs(),
            batch_size: default_lifecycle_batch_size(),
        }
    }

    #[test]
    fn retain_newest_action_yaml_roundtrip() {
        let action = LifecycleAction::RetainNewest(LifecycleRetainNewestAction {
            count: 2,
            qualify: LifecycleQualifySpec {
                min_size_bytes: Some(1024 * 1024),
                min_age: Some("1h".to_string()),
            },
            protect_younger_than: Some("7d".to_string()),
        });
        let yaml = serde_yaml::to_string(&action).unwrap();
        assert!(yaml.contains("retain-newest"), "yaml: {yaml}");
        let back: LifecycleAction = serde_yaml::from_str(&yaml).unwrap();
        assert_eq!(action, back);
    }

    #[test]
    fn retain_newest_action_minimal_yaml_parses() {
        // Only count — qualify defaults to empty, protect absent.
        let yaml = "type: retain-newest\ncount: 3\n";
        let action: LifecycleAction = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(
            action,
            LifecycleAction::RetainNewest(LifecycleRetainNewestAction {
                count: 3,
                qualify: LifecycleQualifySpec::default(),
                protect_younger_than: None,
            })
        );
    }

    #[test]
    fn the_removed_archive_action_names_transition() {
        for yaml in ["archive", "type: archive\ndestination: { bucket: b }\n"] {
            let err = serde_yaml::from_str::<LifecycleAction>(yaml)
                .unwrap_err()
                .to_string();
            assert!(
                err.contains("removed") && err.contains("transition"),
                "{err}"
            );
        }
    }

    #[test]
    fn retain_newest_string_form_is_rejected() {
        // Bare "retain-newest" string has no count → explicit error, not a panic.
        let err = serde_yaml::from_str::<LifecycleAction>("retain-newest")
            .unwrap_err()
            .to_string();
        assert!(err.contains("count"), "err: {err}");
    }

    #[test]
    fn retain_newest_map_without_count_is_rejected() {
        let err = serde_yaml::from_str::<LifecycleAction>("type: retain-newest\n")
            .unwrap_err()
            .to_string();
        assert!(err.contains("count"), "err: {err}");
    }

    #[test]
    fn retain_newest_count_zero_is_hard_rejected_at_parse() {
        // count: 0 would delete the WHOLE prefix — it must fail the config LOAD
        // loudly, not slip through as an advisory warning (the apply path does
        // not block on warnings). This is the config-file/GitOps safety net.
        let err = serde_yaml::from_str::<LifecycleAction>("type: retain-newest\ncount: 0\n")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("must be >= 1") || err.contains(">= 1"),
            "count:0 must be rejected at parse, err: {err}"
        );
    }

    #[test]
    fn retain_newest_unknown_field_is_rejected() {
        // deny_unknown_fields on the qualify spec guards typos: a misspelled
        // `min_sized` must NOT silently parse as "no size filter" (which would
        // let junk poison the keep set). The untagged Wire enum surfaces this as
        // a generic "did not match any variant" rather than a field-specific
        // message — acceptable: the safety property is that it's REJECTED, not
        // silently accepted. (A `min_sized` that parsed would be the dangerous bug.)
        let res = serde_yaml::from_str::<LifecycleAction>(
            "type: retain-newest\ncount: 2\nqualify:\n  min_sized: 5\n",
        );
        assert!(
            res.is_err(),
            "a typo'd qualify field must be rejected, got: {res:?}"
        );
    }

    #[test]
    fn validate_retain_newest_count_zero_warns() {
        let cfg = LifecycleConfig {
            rules: vec![lifecycle_rule_retain(LifecycleAction::RetainNewest(
                LifecycleRetainNewestAction {
                    count: 0,
                    qualify: LifecycleQualifySpec::default(),
                    protect_younger_than: None,
                },
            ))],
            ..Default::default()
        };
        let warnings = validate_lifecycle(&cfg);
        assert!(
            warnings.iter().any(|w| w.contains("count=0")),
            "warnings: {warnings:?}"
        );
    }

    #[test]
    fn validate_retain_newest_bad_min_age_warns() {
        let cfg = LifecycleConfig {
            rules: vec![lifecycle_rule_retain(LifecycleAction::RetainNewest(
                LifecycleRetainNewestAction {
                    count: 2,
                    qualify: LifecycleQualifySpec {
                        min_size_bytes: None,
                        min_age: Some("not-a-duration".to_string()),
                    },
                    protect_younger_than: None,
                },
            ))],
            ..Default::default()
        };
        let warnings = validate_lifecycle(&cfg);
        assert!(
            warnings.iter().any(|w| w.contains("min_age")),
            "warnings: {warnings:?}"
        );
    }

    #[test]
    fn validate_delete_action_without_expire_after_warns() {
        // The flip side: a delete rule MUST carry expire_after.
        let cfg = LifecycleConfig {
            rules: vec![lifecycle_rule_retain(LifecycleAction::Delete)],
            ..Default::default()
        };
        let warnings = validate_lifecycle(&cfg);
        assert!(
            warnings.iter().any(|w| w.contains("requires expire_after")),
            "warnings: {warnings:?}"
        );
    }

    #[test]
    fn validate_retain_newest_valid_rule_is_clean() {
        let cfg = LifecycleConfig {
            rules: vec![lifecycle_rule_retain(LifecycleAction::RetainNewest(
                LifecycleRetainNewestAction {
                    count: 2,
                    qualify: LifecycleQualifySpec {
                        min_size_bytes: Some(1_048_576),
                        min_age: Some("1h".to_string()),
                    },
                    protect_younger_than: Some("7d".to_string()),
                },
            ))],
            ..Default::default()
        };
        let warnings = validate_lifecycle(&cfg);
        assert!(
            warnings.is_empty(),
            "expected no warnings, got: {warnings:?}"
        );
    }
}

/// The GUI builds a new replication or lifecycle rule from its own constants
/// (`replicationPayload.ts`, `lifecyclePayload.ts`) and sends every field, so
/// a drifted constant becomes the saved value. They must be the serde
/// defaults above.
#[cfg(test)]
mod ui_rule_default_parity_tests {
    use super::*;

    fn quoted(v: &str) -> String {
        format!("'{v}'")
    }

    #[test]
    fn gui_replication_defaults_are_the_server_defaults() {
        let src = include_str!("../demo/s3-browser/ui/src/components/replicationPayload.ts");
        for (field, value) in [
            ("tick_interval", default_tick_interval()),
            ("lease_ttl", default_lease_ttl()),
            ("heartbeat_interval", default_heartbeat_interval()),
            ("interval", default_reconcile_interval()),
        ] {
            let want = format!("  {field}: {},", quoted(&value));
            assert!(src.contains(&want), "replicationPayload.ts lacks `{want}`");
        }
        let globs = default_exclude_globs()
            .iter()
            .map(|g| quoted(g))
            .collect::<Vec<_>>()
            .join(", ");
        assert!(
            src.contains(&format!("exclude_globs: [{globs}],")),
            "replicationPayload.ts: exclude_globs must default to [{globs}]"
        );
        assert!(!src.contains("'.dg/*'"), "a stale '.dg/*' default is left");
    }

    #[test]
    fn gui_lifecycle_defaults_are_the_server_defaults() {
        let src = include_str!("../demo/s3-browser/ui/src/components/lifecyclePayload.ts");
        let want = format!(
            "  tick_interval: {},",
            quoted(&default_lifecycle_tick_interval())
        );
        assert!(src.contains(&want), "lifecyclePayload.ts lacks `{want}`");
        let globs = default_lifecycle_exclude_globs()
            .iter()
            .map(|g| quoted(g))
            .collect::<Vec<_>>()
            .join(", ");
        assert!(src.contains(&format!("exclude_globs: [{globs}],")));
    }
}
