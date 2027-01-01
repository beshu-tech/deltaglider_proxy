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
//! `cfg.max_delta_ratio`, `cfg.backends`, etc.
//!
//! # How it works
//!
//! `Config::from_yaml_str` loads only the sectioned shape; a field of the
//! removed flat shape at the root is a load error that names its section
//! (`config/upgrade.rs`). Serialization emits the sectioned shape (via
//! [`SectionedConfig::from_flat`]). One field map (`config_projection!`)
//! generates both projections.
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
/// The section accepts two compact forms in addition to the `backends:`
/// list. Operators who run a single backend can write:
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
/// A shorthand expands at load time into the one backend `default`
/// ([`StorageSection::normalize`]). Only one of `backends:` / `s3:` /
/// `filesystem:` may be set; mixing them is rejected as operator error.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct StorageSection {
    /// The storage backends. Empty (and no shorthand): the one backend
    /// `default`, a filesystem backend in `./data`.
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
    // expanding into [`backends`].
    /// Shorthand: S3 endpoint URL. Expanding this makes the backend
    /// `default` a `BackendConfig::S3` with this endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub s3: Option<String>,

    /// Shorthand: filesystem path. Expanding this makes the backend
    /// `default` a `BackendConfig::Filesystem` with this path.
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
/// jobs (verify included), lifecycle rules and rule deletes take. A field left
/// unset keeps each subsystem's own default ([`LeaseTiming`]). Replication
/// keeps its own `replication.lease_ttl` / `heartbeat_interval`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JobsConfig {
    /// How long one renewal holds a job lease (humantime, min `15s`). A dead
    /// runner's job becomes claimable after this. Unset: 60s for maintenance
    /// jobs and rule deletes, 5m for lifecycle.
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
    /// A rule delete only bounds a crash mid-purge (a persist plus a few
    /// DB deletes); it never renews.
    pub const RULE_DELETE: Self = Self {
        ttl_secs: 60,
        heartbeat_secs: 20,
    };
}

/// Pure: a job-lease duration in whole seconds, or `None` when the value
/// does not parse or is outside `range` (`validate_jobs` warns for both).
fn job_lease_secs(value: Option<&str>, range: DurationRange) -> Option<i64> {
    let d = humantime::parse_duration(value?).ok()?;
    range
        .contains(d)
        .then(|| d.as_secs().min(i64::MAX as u64) as i64)
}

impl JobsConfig {
    /// Pure: the lease timing of a subsystem whose own default is `default`.
    /// The heartbeat always stays below the TTL (else half the TTL).
    pub fn lease_timing(&self, default: LeaseTiming) -> LeaseTiming {
        let ttl = job_lease_secs(self.lease_ttl.as_deref(), ranges::LEASE_TTL);
        let ttl_secs = ttl.unwrap_or(default.ttl_secs);
        let heartbeat_secs = job_lease_secs(self.heartbeat_interval.as_deref(), ranges::HEARTBEAT)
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
    for (label, value, range) in [
        ("advanced.jobs.lease_ttl", &cfg.lease_ttl, ranges::LEASE_TTL),
        (
            "advanced.jobs.heartbeat_interval",
            &cfg.heartbeat_interval,
            ranges::HEARTBEAT,
        ),
    ] {
        let Some(v) = value.as_deref() else { continue };
        if let Some(problem) = duration_problem(label, v, range) {
            warnings.push(format!("{problem} The default applies."));
        }
    }
    if let (Some(ttl), Some(hb)) = (
        job_lease_secs(cfg.lease_ttl.as_deref(), ranges::LEASE_TTL),
        job_lease_secs(cfg.heartbeat_interval.as_deref(), ranges::HEARTBEAT),
    ) {
        if hb >= ttl {
            warnings.push(format!(
                "{} Half the lease TTL ({}s) applies.",
                must_be_lower(
                    "advanced.jobs.heartbeat_interval",
                    cfg.heartbeat_interval.as_deref().unwrap_or_default(),
                    "advanced.jobs.lease_ttl",
                    cfg.lease_ttl.as_deref().unwrap_or_default(),
                ),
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

    /// Per-object copy limit: `auto` (default; no total, the body stall rule
    /// of the copy stream ends a stalled copy) or a humantime total. `0s` =
    /// no limit at all.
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
    "auto".to_string()
}

/// What `replication.object_timeout` asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectTimeout {
    /// No total: the stall rule of the copy stream bounds the copy.
    Auto,
    /// A total for one copy.
    Total(std::time::Duration),
    /// `0s`: no limit.
    Off,
}

/// Pure: parse `replication.object_timeout` (`auto` or a humantime).
pub fn parse_object_timeout(text: &str) -> Result<ObjectTimeout, String> {
    let text = text.trim();
    if text.eq_ignore_ascii_case("auto") {
        return Ok(ObjectTimeout::Auto);
    }
    match parse_duration_setting("replication.object_timeout", text, ranges::OBJECT_TIMEOUT) {
        Ok(d) if d.is_zero() => Ok(ObjectTimeout::Off),
        Ok(d) => Ok(ObjectTimeout::Total(d)),
        // A duration that parses is outside the range: say so.
        Err(problem) if humantime::parse_duration(text).is_ok() => Err(problem),
        Err(_) => Err(format!(
            "The {} is \"{text}\". Write auto, or a number and a unit, for example 30s or 10m.",
            setting_words("replication.object_timeout")
        )),
    }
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
    pub destination: BucketPrefix,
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

/// A bucket and a key prefix: a replication source or destination, a
/// lifecycle transition destination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BucketPrefix {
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
    destination: Option<BucketPrefix>,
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
    destination: &'a BucketPrefix,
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
        let destination = gen.subschema_for::<BucketPrefix>();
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

    /// Optional globset: keys matching any pattern are skipped. Empty by
    /// default: config-sync files are never selected (`is_user_object_key`).
    #[serde(default)]
    pub exclude_globs: Vec<String>,

    /// Objects per listing page / worker batch. Defaults to 100.
    #[serde(default = "default_lifecycle_batch_size")]
    pub batch_size: u32,
}

fn default_lifecycle_batch_size() -> u32 {
    100
}

/// Disabled-by-default delivery for rows in the durable `event_outbox`.
///
/// The request path only appends rows; when this config is active a background
/// worker claims due rows and posts each one to every destination that selects
/// it, with at-least-once semantics. Empty/default config preserves the
/// persistence-only behavior.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EventDeliveryConfig {
    /// Master switch. Delivery is inactive unless this is true AND at least one
    /// destination is on.
    #[serde(default)]
    pub enabled: bool,

    /// Where events go. Each destination selects its own events and objects;
    /// an event goes to every destination that selects it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub destinations: Vec<EventDestination>,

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

    /// Per-request HTTP timeout. Defaults to `5s`.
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
}

/// One place that events go to: a webhook that gets the `{schema, event}`
/// JSON envelope, or Slack (an Incoming Webhook URL, or a channel through a
/// bot token).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EventDestination {
    /// Unique name (`[A-Za-z0-9_.-]`, max 64). The delivery state of an
    /// event is kept by this name: a renamed destination is a new one.
    pub name: String,

    /// `webhook` or `slack`.
    #[serde(rename = "type")]
    pub kind: DestinationType,

    /// `false` turns this destination off: no event goes to it, and none is
    /// kept for it. A test event still goes to it. Default `true`.
    #[serde(
        default = "crate::types::default_true",
        skip_serializing_if = "is_true"
    )]
    pub enabled: bool,

    /// The receiver URL: a webhook endpoint, or a Slack Incoming Webhook URL.
    /// A SECRET of every type (masked on export): a path, query or userinfo
    /// can hold a token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,

    /// Static HTTP headers of every webhook request (webhook only). The
    /// values are SECRETS: masked on export, kept on an untouched round-trip.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,

    /// Slack channel (id like `C0123` or `#name`), posted to with `bot_token`
    /// through `chat.postMessage`. Slack only, instead of `url`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,

    /// Slack bot token (`xoxb-…`) for `channel`. SECRET.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_token: Option<String>,

    /// Sender name of a Slack Incoming Webhook message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,

    /// Icon emoji of a Slack Incoming Webhook message, e.g. `:package:`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_emoji: Option<String>,

    /// The event kinds this destination gets. Empty = every kind.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<crate::event_outbox::EventKind>,

    /// The objects whose events this destination gets. Empty = every object.
    #[serde(
        default,
        skip_serializing_if = "crate::glob_filter::ObjectSelector::is_empty"
    )]
    pub select: crate::glob_filter::ObjectSelector,
}

/// What an [`EventDestination`] posts to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum DestinationType {
    /// A webhook that gets the `{schema, event}` JSON envelope.
    Webhook,
    /// Slack: a Block Kit message.
    Slack,
}

/// Where a valid destination sends its requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DestinationTarget<'a> {
    /// A webhook endpoint (`{schema, event}` envelope).
    Webhook(&'a str),
    /// A Slack Incoming Webhook URL.
    SlackWebhook(&'a str),
    /// A Slack channel through the bot token.
    SlackChannel {
        channel: &'a str,
        bot_token: &'a str,
    },
}

/// What a message calls the URL of a destination.
fn url_label(d: &EventDestination) -> String {
    format!("The URL of event destination '{}'", d.name)
}

/// Pure: what to do about the refused URL `u` of `who` ("destination 'x'").
/// One text for the URL that a change adds and for the setting it turns off.
pub(crate) fn refused_url_advice(who: &str, u: &str) -> String {
    use crate::security::{validate_outbound_url, UrlKind};
    if u == crate::config::REDACTED_SENTINEL {
        "The field holds the export mask, not a URL: enter the real URL".to_string()
    } else if validate_outbound_url(u, UrlKind::BackendDev).is_err() {
        format!("No setting allows this URL: change or remove {who}")
    } else {
        format!(
            "This URL works only when event delivery allows local addresses: change or remove \
             {who}, or turn that setting on"
        )
    }
}

fn is_true(v: &bool) -> bool {
    *v
}

fn non_blank(v: &Option<String>) -> Option<&str> {
    v.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

impl EventDestination {
    /// A destination with only a name and a type.
    pub fn new(name: &str, kind: DestinationType) -> Self {
        Self {
            name: name.to_string(),
            kind,
            enabled: true,
            url: None,
            headers: BTreeMap::new(),
            channel: None,
            bot_token: None,
            username: None,
            icon_emoji: None,
            events: Vec::new(),
            select: crate::glob_filter::ObjectSelector::default(),
        }
    }

    /// A webhook destination.
    pub fn webhook(name: &str, url: &str) -> Self {
        Self {
            url: Some(url.to_string()),
            ..Self::new(name, DestinationType::Webhook)
        }
    }

    /// Pure: where this destination posts, or why it cannot.
    pub fn target(&self) -> Result<DestinationTarget<'_>, String> {
        let name = &self.name;
        let url = non_blank(&self.url);
        let channel = non_blank(&self.channel);
        let token = non_blank(&self.bot_token);
        match self.kind {
            DestinationType::Webhook => {
                if channel.is_some() || token.is_some() {
                    return Err(format!(
                        "event destination '{name}': `channel` and `bot_token` are for type slack"
                    ));
                }
                url.map(DestinationTarget::Webhook)
                    .ok_or_else(|| format!("event destination '{name}' (webhook) needs a `url`"))
            }
            DestinationType::Slack => {
                if !self.headers.is_empty() {
                    return Err(format!(
                        "event destination '{name}': `headers` are for type webhook"
                    ));
                }
                match (url, channel, token) {
                    (Some(u), None, None) => Ok(DestinationTarget::SlackWebhook(u)),
                    (None, Some(channel), Some(bot_token)) => {
                        Ok(DestinationTarget::SlackChannel { channel, bot_token })
                    }
                    _ => Err(format!(
                        "event destination '{name}' (slack) needs either a `url` (Incoming \
                         Webhook) or a `channel` with a `bot_token`"
                    )),
                }
            }
        }
    }

    /// Every secret of this destination, by field: header values, the bot
    /// token, and the URL of every type (its path, query or userinfo can hold
    /// a token). THE list that export masks, config writes restore and
    /// backups carry.
    pub fn secrets_mut(&mut self) -> Vec<(String, &mut String)> {
        let mut out: Vec<(String, &mut String)> = self
            .headers
            .iter_mut()
            .map(|(k, v)| (format!("headers.{k}"), v))
            .collect();
        out.extend(
            self.bot_token
                .as_mut()
                .map(|t| ("bot_token".to_string(), t)),
        );
        out.extend(self.url.as_mut().map(|u| ("url".to_string(), u)));
        out
    }

    /// The secrets of [`Self::secrets_mut`] as owned values.
    pub fn secrets(&self) -> Vec<(String, String)> {
        self.clone()
            .secrets_mut()
            .into_iter()
            .map(|(k, v)| (k, v.clone()))
            .collect()
    }

    /// Pure: whether this destination gets events of `kind`.
    pub fn wants_kind(&self, kind: &str) -> bool {
        self.events.is_empty() || self.events.iter().any(|k| k.as_str() == kind)
    }
}

impl EventDeliveryConfig {
    pub fn is_active(&self) -> bool {
        self.enabled && self.enabled_destinations().any(|d| d.target().is_ok())
    }

    /// The destinations that get events.
    pub fn enabled_destinations(&self) -> impl Iterator<Item = &EventDestination> {
        self.destinations.iter().filter(|d| d.enabled)
    }

    /// `true` when a Slack destination is on: posts then go one at a
    /// time (Slack rate limits, message order).
    pub fn has_slack_destination(&self) -> bool {
        self.enabled_destinations()
            .any(|d| d.kind == DestinationType::Slack)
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

    /// Pure: the faults that make a destination list unusable (bad or
    /// duplicate names, no target, a glob that does not compile).
    pub fn destination_errors(&self) -> Vec<String> {
        let mut errors = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for d in &self.destinations {
            let name = &d.name;
            if name.is_empty()
                || name.len() > 64
                || !name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
            {
                errors.push(format!(
                    "event destination name {name:?} must be 1-64 characters of [A-Za-z0-9_.-]"
                ));
            }
            if !seen.insert(name.as_str()) {
                errors.push(format!(
                    "event destination name '{name}' is duplicated — rename one copy"
                ));
            }
            if let Err(e) = d.target() {
                errors.push(e);
            }
            if let Err(e) = d.select.compile() {
                errors.push(format!("event destination '{name}': {e}"));
            }
            for (header, value) in &d.headers {
                if reqwest::header::HeaderName::from_bytes(header.as_bytes()).is_err() {
                    errors.push(format!(
                        "event destination '{name}': invalid header name {header:?}"
                    ));
                }
                if reqwest::header::HeaderValue::from_str(value).is_err() {
                    errors.push(format!(
                        "event destination '{name}': header {header:?} is not a valid HTTP header value"
                    ));
                }
            }
        }
        errors
    }

    /// Changed-only fatal gate: an apply that changes the destination list
    /// must leave none of [`Self::destination_errors`].
    pub fn destination_gate(&self, old: &Self) -> Vec<String> {
        if self.destinations == old.destinations {
            Vec::new()
        } else {
            self.destination_errors()
        }
    }

    /// Every destination whose webhook or Slack Incoming Webhook URL the SSRF
    /// policy refuses, with its URL and the reason. A URL is a secret: only
    /// the matching below reads it, no message prints it.
    fn refused_urls(&self) -> Vec<(&EventDestination, &str, String)> {
        self.destinations
            .iter()
            .filter_map(|d| non_blank(&d.url).map(|u| (d, u)))
            .filter_map(|(d, u)| {
                crate::security::validate_outbound_url(u, self.webhook_url_kind())
                    .err()
                    .map(|e| (d, u, e.reason_without_host()))
            })
            .collect()
    }

    /// The destination names whose URL turning `allow_local` off would refuse
    /// (the strict policy refuses it, the local one does not). Names only: a URL is a secret.
    pub fn needs_allow_local(&self) -> Vec<String> {
        use crate::security::{validate_outbound_url, UrlKind};
        self.destinations
            .iter()
            .filter_map(|d| non_blank(&d.url).map(|u| (d, u)))
            .filter(|(_, u)| {
                validate_outbound_url(u, UrlKind::Webhook).is_err()
                    && validate_outbound_url(u, UrlKind::BackendDev).is_ok()
            })
            .map(|(d, _)| d.name.clone())
            .collect()
    }

    /// The refused URLs of `refused_urls` as `(yaml path, reason and advice)`.
    /// The dispatcher refuses them at delivery time; an apply that adds one is
    /// refused (see `apply_config_transition`).
    pub fn refused_webhook_urls(&self) -> Vec<(String, String)> {
        self.refused_urls()
            .into_iter()
            .map(|(d, u, e)| {
                let advice = refused_url_advice(&format!("destination '{}'", d.name), u);
                (url_label(d), format!("{e}. {advice}"))
            })
            .collect()
    }

    /// Pure: the refused webhook URLs that `self` ADDS over `old` (the same
    /// destination name with the same URL refused in `old` is a pre-existing
    /// one: it only gets a warning, so an unrelated apply is not blocked by it).
    pub fn newly_refused_webhook_urls(&self, old: &Self) -> Vec<String> {
        let before: std::collections::HashSet<(&str, &str)> = old
            .refused_urls()
            .into_iter()
            .map(|(d, u, _)| (d.name.as_str(), u))
            .collect();
        self.refused_urls()
            .into_iter()
            .filter(|(d, u, _)| !before.contains(&(d.name.as_str(), *u)))
            .map(|(d, u, e)| {
                format!(
                    "{} is refused by the outbound-URL policy: {e}. {}",
                    url_label(d),
                    refused_url_advice(&format!("destination '{}'", d.name), u)
                )
            })
            .collect()
    }
}

impl Default for EventDeliveryConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            destinations: Vec::new(),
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
    /// The rule's name in the `job_rules` table.
    pub name: String,

    /// Per-rule toggle. `false` keeps the rule declared but inert — the
    /// scheduler skips it. Operator-facing pause/resume (via the admin
    /// API) is stored in the DB separately and takes precedence.
    #[serde(default = "default_rule_enabled")]
    pub enabled: bool,

    pub source: BucketPrefix,
    pub destination: BucketPrefix,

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
    /// skipped. Empty by default: config-sync files are never selected
    /// (`listing_facts::is_user_object_key`).
    #[serde(default)]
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
    /// Expand a shorthand (`s3:` / `filesystem:`) into the one backend
    /// `default`. Errors when a shorthand meets `backends:` or the other
    /// shorthand. Also validates shorthand inputs at the cheap points
    /// (non-empty URL, syntactic `http[s]://` prefix) so typos surface as
    /// load errors rather than opaque AWS SDK failures much later.
    pub fn normalize(&mut self) -> Result<(), String> {
        let backend = match (self.s3.is_some(), self.filesystem.is_some()) {
            (false, false) => None,
            (true, true) => {
                return Err(
                    "storage: `s3:` and `filesystem:` cannot both be set — a single backend \
                     shorthand must pick one"
                        .to_string(),
                );
            }
            (true, false) => {
                validate_s3_endpoint(self.s3.as_deref().expect("s3 is set"))?;
                Some(BackendConfig::S3 {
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
                })
            }
            (false, true) => {
                validate_filesystem_path(self.filesystem.as_ref().expect("filesystem is set"))?;
                Some(BackendConfig::Filesystem {
                    path: self.filesystem.take().expect("filesystem is set"),
                })
            }
        };
        if let Some(backend) = backend {
            if !self.backends.is_empty() {
                return Err(format!(
                    "storage: the shorthand ({}) cannot be combined with `backends:` — pick one \
                     form",
                    match backend {
                        BackendConfig::S3 { .. } => "`s3:`",
                        BackendConfig::Filesystem { .. } => "`filesystem:`",
                    }
                ));
            }
            self.backends.push(NamedBackendConfig {
                name: crate::config::default_backend(),
                backend,
                encryption: Default::default(),
            });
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
/// Per-backend encryption lives under `storage.backends[*].encryption`,
/// NOT here.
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
    pub max_passthrough_object_size: Option<crate::config::limits::BytesOrAuto>,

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
        /// Every field of the removed flat shape and its sectioned path:
        /// the load error names it and `config lint` moves it.
        pub(crate) const MOVED_ROOT_FIELDS: &[(&str, &str, &str)] = &[
            $((stringify!($acc), "access", stringify!($acc)),)*
            $((stringify!($sto), "storage", stringify!($sto)),)*
            $((stringify!($adv), "advanced", stringify!($adv)),)*
            $((stringify!($eli), "advanced", stringify!($eli)),)*
            ("buckets", "storage", "buckets"),
            ("backends", "storage", "backends"),
            ("admission_blocks", "admission", "blocks"),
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
            /// - **Storage-level `s3:` / `filesystem:`** are NOT collapsed: the
            ///   export writes the `backends:` list. The implicit list (the one
            ///   backend `default` in `./data`) is omitted.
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
                    backends,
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
                        // Not in `Config`: bindings ride only the full-IAM
                        // import path (document_level.rs).
                        external_identities: Vec::new(),
                    },
                    storage: StorageSection {
                        $($sto,)*
                        backends: if flat.default_backend.is_none()
                            && backends == crate::config::default_backends()
                        {
                            Vec::new()
                        } else {
                            backends
                        },
                        // Prefer the compact shorthand form (`public: true`)
                        // when the canonical expansion is unambiguous.
                        buckets: buckets
                            .into_iter()
                            .map(|(name, policy)| (name, policy.collapse_to_shorthand()))
                            .collect(),
                        // Shorthand fields never appear in the canonical
                        // export — `backends:` carries them.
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
                        backends,
                        // Expanded into `backends` by `StorageSection::normalize`.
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
                    backends: if backends.is_empty() {
                        crate::config::default_backends()
                    } else {
                        backends
                    },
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
                "External identities (OAuth bindings) belong only in a full-IAM import file. The main \
                 config file does not manage them ({} found)",
                self.access.external_identities.len()
            ));
        }
        if let Some(why) = external_user_entry_refusal(&self.access.iam_users) {
            return Err(why);
        }
        Ok(self.into_flat_unchecked())
    }
}

/// Pure: the refusal of `auth_source: external` entries in the main config,
/// with the conversion step of each entry. Only a sign-in creates such a user.
fn external_user_entry_refusal(users: &[crate::iam::DeclarativeUser]) -> Option<String> {
    let steps: Vec<String> = users
        .iter()
        .filter(|u| u.auth_source.as_deref() == Some("external"))
        .map(|u| {
            if u.secret_access_key.is_empty() {
                format!(
                    "user '{}': the secret exists only in the DB, and the upgrade deletes it. Before the \
                     upgrade, on the old release, copy it from a full-IAM export with secrets (or an env \
                     reference) and delete the `auth_source` line. Otherwise delete the entry; its key \
                     stops working",
                    u.name
                )
            } else {
                format!(
                    "user '{}': delete the `auth_source` line; the entry becomes a local user with the \
                     same key",
                    u.name
                )
            }
        })
        .collect();
    (!steps.is_empty()).then(|| {
        format!(
            "The main config file cannot declare a user with `auth_source: external`: only a sign-in \
             creates one. {}",
            steps.join(". ")
        )
    })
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
/// no slashes. Matches the rule name column of `job_rules`.
fn is_valid_replication_rule_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.chars().all(is_rule_name_char)
}

/// Why a rule name cannot be stored, as a plain sentence; `None` for a valid name. `kind` is "lifecycle" or "replication".
pub fn rule_name_error(kind: &str, name: &str) -> Option<String> {
    if is_valid_replication_rule_name(name) {
        return None;
    }
    Some(if name.is_empty() {
        format!("A {kind} rule needs a name.")
    } else if name.len() > 64 && name.chars().all(is_rule_name_char) {
        format!(
            "The {kind} rule name '{name}' is too long: the limit is 64 characters, and this name has {}.",
            name.len()
        )
    } else {
        format!(
            "The {kind} rule name '{name}' is not allowed: use letters, digits, dots, dashes and underscores only (64 characters at most)."
        )
    })
}

fn is_rule_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')
}

/// Maximum batch size per rule. Above this and the worker's yield
/// becomes coarse enough that other due rules get starved.
const MAX_BATCH_SIZE: u32 = 10_000;

/// Validate the replication config and return human-readable warnings
/// (empty = all-good). NOT hard errors — the existing `Config::check`
/// contract is warnings-only; the worker refuses to act on rules that
/// this validator flagged.
/// Duplicate replication rule names, each reported once. FATAL, not advisory:
/// the rule row, cursor and lease are found by rule.name, so two same-named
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
    errors.extend(
        new.rules
            .iter()
            .filter_map(|r| rule_name_error("replication", &r.name)),
    );
    errors.extend(replication_nesting_errors(&new.rules));
    // A glob that does not compile fails every run of the rule: refuse it
    // now, as lifecycle does.
    for rule in &new.rules {
        if let Err(e) = crate::replication::planner::rule_selector(rule) {
            errors.push(format!("replication rule '{}': {e}", rule.name));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// Which bucket of a rule a write adds or changes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RuleSide {
    Source,
    Destination,
}

/// Buckets (sorted, one each) that a write adds to a rule on one side: a new
/// rule, or a rule that points that side at another bucket. Pure. A side that
/// a write leaves as it was is not judged, so a bucket that vanished later
/// cannot block an edit of another rule. The admin write refuses the ones
/// that no backend lists.
pub fn new_replication_buckets(
    old: &ReplicationConfig,
    new: &ReplicationConfig,
    side: RuleSide,
) -> Vec<String> {
    let bucket = |r: &ReplicationRule| match side {
        RuleSide::Source => r.source.bucket.clone(),
        RuleSide::Destination => r.destination.bucket.clone(),
    };
    let mut out: Vec<String> = new
        .rules
        .iter()
        .filter(|r| {
            !old.rules
                .iter()
                .any(|o| o.name == r.name && bucket(o) == bucket(r))
        })
        .map(bucket)
        .collect();
    out.sort();
    out.dedup();
    out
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
    crate::replication::destination_covers_source(src.may_share(&dest), &src_prefix, &dest_prefix)
        .then(|| {
            format!(
                "replication rule '{}': the destination {}/{} contains the source {}/{} \
                 (both are the storage {src}). The rule would find its own source objects \
                 in the destination, and a mirror run would delete them. Use a destination \
                 prefix outside the source, or another bucket.",
                rule.name, rule.destination.bucket, dest_prefix, rule.source.bucket, src_prefix,
            )
        })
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
    use crate::replication::planner::rule_selector;
    use crate::replication::{normalize_prefix, rewrite_key};
    const MAX_KEY_LEN: usize = 1024; // the S3 key limit
    const MAX_STATES: usize = 10_000;

    struct Hop<'a> {
        name: &'a str,
        src_bucket: &'a str,
        src_prefix: String,
        dst_bucket: &'a str,
        dst_prefix: String,
        /// The rule has include globs (its probe key is ambiguous).
        includes: bool,
        selector: crate::glob_filter::CompiledSelector,
    }
    let hops: Vec<Hop> = rules
        .iter()
        .filter(|r| r.enabled)
        .filter_map(|r| {
            let selector = rule_selector(r).ok()?;
            Some(Hop {
                name: &r.name,
                src_bucket: &r.source.bucket,
                src_prefix: normalize_prefix(&r.source.prefix),
                dst_bucket: &r.destination.bucket,
                dst_prefix: normalize_prefix(&r.destination.prefix),
                includes: !r.include_globs.is_empty(),
                selector,
            })
        })
        .collect();
    let applies = |h: &Hop, bucket: &str, key: &str| {
        h.src_bucket == bucket && key.starts_with(&h.src_prefix) && h.selector.selects_key(key)
    };

    let mut errors = Vec::new();
    for start in hops.iter().filter(|h| !h.includes) {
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
                    errors.push(nesting_error_message(&next_path));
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

/// The nesting error for the rules on a growing path. Each rule is named once
/// (sorted), and the list stops at `MAX_NAMES` so a long chain stays short.
fn nesting_error_message(path: &[&str]) -> String {
    const MAX_NAMES: usize = 5;
    let names: std::collections::BTreeSet<&str> = path.iter().copied().collect();
    let shown: Vec<String> = names
        .iter()
        .take(MAX_NAMES)
        .map(|n| format!("'{n}'"))
        .collect();
    let more = names.len().saturating_sub(MAX_NAMES);
    let list = if more > 0 {
        format!("{} and {more} more", shown.join(", "))
    } else {
        shown.join(", ")
    };
    let (noun, verb) = if names.len() == 1 {
        ("rule", "copies its")
    } else {
        ("rules", "copy their")
    };
    format!(
        "replication {noun} {list} {verb} own output into a deeper prefix without end \
         (e.g. a destination inside the source prefix) — move the destination out of the \
         source scope, or exclude it with exclude_globs"
    )
}

pub fn validate_replication(cfg: &ReplicationConfig) -> Vec<String> {
    let mut warnings = Vec::new();

    checked_secs(
        &mut warnings,
        "replication.tick_interval",
        &cfg.tick_interval,
        ranges::REPLICATION_TICK,
    );
    let lease_ttl = checked_secs(
        &mut warnings,
        "replication.lease_ttl",
        &cfg.lease_ttl,
        ranges::LEASE_TTL,
    );
    let heartbeat = checked_secs(
        &mut warnings,
        "replication.heartbeat_interval",
        &cfg.heartbeat_interval,
        ranges::HEARTBEAT,
    );

    if let (Some(lease_ttl), Some(heartbeat)) = (lease_ttl, heartbeat) {
        if heartbeat >= lease_ttl {
            warnings.push(must_be_lower(
                "replication.heartbeat_interval",
                &cfg.heartbeat_interval,
                "replication.lease_ttl",
                &cfg.lease_ttl,
            ));
        }
    }

    if let Err(message) = parse_object_timeout(&cfg.object_timeout) {
        warnings.push(message);
    }

    // Concurrency knobs: warn on out-of-range, the worker clamps at use.
    if cfg.transfers == 0 || cfg.transfers > 64 {
        warnings.push(format!(
            "{} Values outside it are clamped at run time.",
            count_problem("replication.transfers", cfg.transfers.into(), 1, 64)
        ));
    }
    if cfg.upload_concurrency == 0 || cfg.upload_concurrency > 16 {
        warnings.push(format!(
            "{} Values outside it are clamped at run time.",
            count_problem(
                "replication.upload_concurrency",
                cfg.upload_concurrency.into(),
                1,
                16
            )
        ));
    }
    if cfg.dir_concurrency == 0 || cfg.dir_concurrency > 16 {
        warnings.push(format!(
            "{} Values outside it are clamped at run time.",
            count_problem(
                "replication.dir_concurrency",
                cfg.dir_concurrency.into(),
                1,
                16
            )
        ));
    }

    // Per-rule checks.
    let mut seen_names = std::collections::HashSet::new();
    for rule in &cfg.rules {
        let source_norm = crate::replication::normalize_prefix(&rule.source.prefix);
        if source_norm != rule.source.prefix {
            warnings.push(format!(
                "The source prefix {:?} of replication rule '{}' will be normalized to {:?}",
                rule.source.prefix, rule.name, source_norm
            ));
        }
        let dest_norm = crate::replication::normalize_prefix(&rule.destination.prefix);
        if dest_norm != rule.destination.prefix {
            warnings.push(format!(
                "The destination prefix {:?} of replication rule '{}' will be normalized to {:?}",
                rule.destination.prefix, rule.name, dest_norm
            ));
        }

        if !is_valid_replication_rule_name(&rule.name) {
            warnings.push(format!(
                "replication rule name '{}' is invalid (must match [A-Za-z0-9_.-]{{1,64}})",
                rule.name
            ));
            continue;
        }
        if crate::config_db::job_store::RuleKind::Replication
            .reserved_names()
            .contains(&rule.name.as_str())
        {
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

        checked_secs(
            &mut warnings,
            &format!("replication rule '{}' interval", rule.name),
            &rule.interval,
            ranges::RULE_INTERVAL,
        );

        if rule.batch_size == 0 || rule.batch_size > MAX_BATCH_SIZE {
            warnings.push(count_problem(
                &format!("replication rule '{}' batch_size", rule.name),
                rule.batch_size.into(),
                1,
                MAX_BATCH_SIZE.into(),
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
// Operator-set durations and counts — THE list that a write is checked against.
// ────────────────────────────────────────────────────────────────────────

/// One operator-set duration or count, with what is wrong with it (if anything).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Setting {
    /// The name that the operator sees (a rule name is part of it).
    pub label: String,
    /// The value as written.
    pub text: String,
    /// The plain reason that the proxy cannot use the value, or `None`.
    pub problem: Option<String>,
}

/// What the proxy can use of one duration setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DurationRange {
    pub min: std::time::Duration,
    pub max: std::time::Duration,
}

impl DurationRange {
    const fn secs(min: u64, max: u64) -> Self {
        Self {
            min: std::time::Duration::from_secs(min),
            max: std::time::Duration::from_secs(max),
        }
    }

    const fn millis(min: u64, max: u64) -> Self {
        Self {
            min: std::time::Duration::from_millis(min),
            max: std::time::Duration::from_millis(max),
        }
    }

    /// Pure: `d` moved to the nearest end of the range.
    pub(crate) fn clamp(&self, d: std::time::Duration) -> std::time::Duration {
        d.clamp(self.min, self.max)
    }

    pub(crate) fn contains(&self, d: std::time::Duration) -> bool {
        (self.min..=self.max).contains(&d)
    }
}

/// THE table of the operator-set durations: every checker, the write gate and the run paths read it.
/// The UI holds a copy of each row (`LIMITS` in `humanDuration.ts`) that a test pins to its line here.
pub(crate) mod ranges {
    use super::DurationRange;

    pub(crate) const REPLICATION_TICK: DurationRange = DurationRange::secs(5, 86400);
    pub(crate) const LIFECYCLE_TICK: DurationRange = DurationRange::secs(60, 604800);
    pub(crate) const RULE_INTERVAL: DurationRange = DurationRange::secs(30, 31536000);
    pub(crate) const LEASE_TTL: DurationRange = DurationRange::secs(15, 86400);
    pub(crate) const HEARTBEAT: DurationRange = DurationRange::secs(5, 86400);
    pub(crate) const OBJECT_TIMEOUT: DurationRange = DurationRange::secs(0, 604800);
    pub(crate) const EVENT_TICK: DurationRange = DurationRange::secs(1, 3600);
    pub(crate) const EVENT_REQUEST_TIMEOUT: DurationRange = DurationRange::millis(500, 600000);
    pub(crate) const EVENT_RETRY: DurationRange = DurationRange::secs(1, 86400);
    pub(crate) const EVENT_STALE_CLAIM: DurationRange = DurationRange::secs(1, 86400);
    pub(crate) const EVENT_RETENTION: DurationRange = DurationRange::secs(0, 315360000);
    pub(crate) const AGE: DurationRange = DurationRange::secs(0, 3153600000);
}

/// Pure: a length of time in the shortest whole unit: `500ms`, `30s`, `1m`, `1h` or `7d`.
fn limit_text(d: std::time::Duration) -> String {
    if d.subsec_nanos() != 0 {
        return format!("{}ms", d.as_millis());
    }
    let secs = d.as_secs();
    for (unit, size) in [("d", 86400), ("h", 3600), ("m", 60)] {
        if secs != 0 && secs.is_multiple_of(size) {
            return format!("{}{unit}", secs / size);
        }
    }
    format!("{secs}s")
}

/// THE words of a setting in a message: `replication.heartbeat_interval` reads "replication
/// heartbeat interval". Text inside quotes (a rule name) stays as written. Pure.
pub(crate) fn setting_words(label: &str) -> String {
    if label == "replication.transfers" {
        return "replication transfer count".to_string();
    }
    let words: Vec<String> = label
        .split('\'')
        .enumerate()
        .map(|(i, part)| {
            if i % 2 == 1 {
                format!("'{part}'")
            } else {
                part.replace(['.', '_'], " ")
            }
        })
        .collect();
    let text = words.join("");
    let text = text.strip_prefix("advanced ").unwrap_or(&text);
    text.split(' ')
        .map(|w| if w == "ttl" { "TTL" } else { w })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The pair check of two durations: `low` must be lower than `high`. Pure.
fn must_be_lower(low_label: &str, low: &str, high_label: &str, high: &str) -> String {
    format!(
        "The {} ({low}) must be lower than the {} ({high}).",
        setting_words(low_label),
        setting_words(high_label)
    )
}

/// What every message about an unusable duration tells the operator to write.
pub(crate) const DURATION_EXAMPLE: &str = "Write a number and a unit, for example 30s, 5m or 1h.";

/// What a message says of a duration that is longer than the proxy can count.
pub(crate) const DURATION_TOO_LONG: &str = "which is longer than the proxy can use.";

/// THE parse of an operator-set duration: every checker and run path reads
/// it here, so no message shows the words of the parser. Pure.
pub(crate) fn parse_duration_setting(
    label: &str,
    text: &str,
    range: DurationRange,
) -> Result<std::time::Duration, String> {
    let words = setting_words(label);
    let d = humantime::parse_duration(text)
        .map_err(|_| format!("The {words} is \"{text}\". {DURATION_EXAMPLE}"))?;
    if d < range.min {
        return Err(format!(
            "The {words} is {text}, below the minimum of {}.",
            limit_text(range.min)
        ));
    }
    if d > range.max {
        return Err(format!(
            "The {words} is {text}, {DURATION_TOO_LONG} The most is {}.",
            limit_text(range.max)
        ));
    }
    Ok(d)
}

/// [`parse_duration_setting`] for the age of an object.
pub(crate) fn chrono_duration_setting(label: &str, text: &str) -> Result<chrono::Duration, String> {
    let d = parse_duration_setting(label, text, ranges::AGE)?;
    chrono::Duration::from_std(d).map_err(|_| {
        format!(
            "The {} is {text}, {DURATION_TOO_LONG}",
            setting_words(label)
        )
    })
}

/// The plain problem of a duration, or `None` when the proxy can use it.
pub(crate) fn duration_problem(label: &str, text: &str, range: DurationRange) -> Option<String> {
    parse_duration_setting(label, text, range).err()
}

/// Pure: the whole seconds of a duration that parses; its problem (if any) goes to `warnings`.
fn checked_secs(
    warnings: &mut Vec<String>,
    label: &str,
    text: &str,
    range: DurationRange,
) -> Option<u64> {
    warnings.extend(duration_problem(label, text, range));
    humantime::parse_duration(text).ok().map(|d| d.as_secs())
}

fn duration_setting(label: String, text: &str, range: DurationRange) -> Setting {
    let problem = duration_problem(&label, text, range);
    Setting {
        label,
        text: text.to_string(),
        problem,
    }
}

/// The plain problem of a count outside `min..=max`.
fn count_problem(label: &str, value: u64, min: u64, max: u64) -> String {
    format!(
        "The {} is {value}. Use a number from {min} to {max}.",
        setting_words(label)
    )
}

fn count_setting(label: String, value: u64, min: u64, max: u64) -> Setting {
    let problem = (value < min || value > max).then(|| count_problem(&label, value, min, max));
    Setting {
        label,
        text: value.to_string(),
        problem,
    }
}

/// Every duration and count of the replication, lifecycle, jobs and event
/// delivery sections, with the range that the proxy
/// can use. A value outside it was silently replaced at run time; a write
/// that introduces one is refused ([`refused_settings`]). Pure.
pub(crate) fn settings(cfg: &crate::config::Config) -> Vec<Setting> {
    let (repl, life, jobs, ev) = (
        &cfg.replication,
        &cfg.lifecycle,
        &cfg.jobs,
        &cfg.event_delivery,
    );
    let mut out = Vec::new();
    for (label, text, range) in [
        (
            "replication.tick_interval",
            &repl.tick_interval,
            ranges::REPLICATION_TICK,
        ),
        ("replication.lease_ttl", &repl.lease_ttl, ranges::LEASE_TTL),
        (
            "replication.heartbeat_interval",
            &repl.heartbeat_interval,
            ranges::HEARTBEAT,
        ),
        (
            "lifecycle.tick_interval",
            &life.tick_interval,
            ranges::LIFECYCLE_TICK,
        ),
        (
            "event_delivery.tick_interval",
            &ev.tick_interval,
            ranges::EVENT_TICK,
        ),
        (
            "event_delivery.request_timeout",
            &ev.request_timeout,
            ranges::EVENT_REQUEST_TIMEOUT,
        ),
        (
            "event_delivery.retry_base",
            &ev.retry_base,
            ranges::EVENT_RETRY,
        ),
        (
            "event_delivery.retry_max",
            &ev.retry_max,
            ranges::EVENT_RETRY,
        ),
        (
            "event_delivery.stale_claim_after",
            &ev.stale_claim_after,
            ranges::EVENT_STALE_CLAIM,
        ),
        (
            "event_delivery.delivered_retention",
            &ev.delivered_retention,
            ranges::EVENT_RETENTION,
        ),
    ] {
        out.push(duration_setting(label.to_string(), text, range));
    }
    for (label, text, range) in [
        (
            "advanced.jobs.lease_ttl",
            &jobs.lease_ttl,
            ranges::LEASE_TTL,
        ),
        (
            "advanced.jobs.heartbeat_interval",
            &jobs.heartbeat_interval,
            ranges::HEARTBEAT,
        ),
    ] {
        if let Some(text) = text {
            out.push(duration_setting(label.to_string(), text, range));
        }
    }
    let timeout = repl.object_timeout.trim();
    out.push(Setting {
        label: "replication.object_timeout".to_string(),
        text: timeout.to_string(),
        problem: parse_object_timeout(timeout).err(),
    });
    for (label, value, max) in [
        ("replication.transfers", repl.transfers, 64),
        (
            "replication.upload_concurrency",
            repl.upload_concurrency,
            16,
        ),
        ("replication.dir_concurrency", repl.dir_concurrency, 16),
        ("event_delivery.batch_size", ev.batch_size, 500),
        ("event_delivery.max_attempts", ev.max_attempts, u32::MAX),
    ] {
        out.push(count_setting(
            label.to_string(),
            value.into(),
            1,
            max.into(),
        ));
    }
    for rule in &repl.rules {
        let name = &rule.name;
        out.push(duration_setting(
            format!("replication rule '{name}' interval"),
            &rule.interval,
            ranges::RULE_INTERVAL,
        ));
        out.push(count_setting(
            format!("replication rule '{name}' batch_size"),
            rule.batch_size.into(),
            1,
            MAX_BATCH_SIZE.into(),
        ));
    }
    for rule in &life.rules {
        out.push(count_setting(
            format!("lifecycle rule '{}' batch_size", rule.name),
            rule.batch_size.into(),
            1,
            MAX_LIFECYCLE_BATCH_SIZE.into(),
        ));
    }
    out.extend(bucket_settings(cfg));
    out
}

/// The plain problem of a bucket name that no S3 backend takes, or `None`.
fn bucket_name_problem(label: &str, name: &str) -> Option<String> {
    crate::security::validate_bucket_name(name)
        .err()
        .map(|why| {
            format!(
                "The {} '{name}' is not a valid bucket name. {why}",
                setting_words(label)
            )
        })
}

/// Every bucket name of the replication and lifecycle rules, judged by THE bucket-name rule.
/// A transition destination is trimmed as the planner trims it; an empty one has its own error.
fn bucket_settings(cfg: &crate::config::Config) -> Vec<Setting> {
    let mut out = Vec::new();
    let mut push = |label: String, name: &str| {
        out.push(Setting {
            problem: bucket_name_problem(&label, name),
            label,
            text: name.to_string(),
        });
    };
    for rule in &cfg.replication.rules {
        push(
            format!("replication rule '{}' source bucket", rule.name),
            &rule.source.bucket,
        );
        push(
            format!("replication rule '{}' destination bucket", rule.name),
            &rule.destination.bucket,
        );
    }
    for rule in &cfg.lifecycle.rules {
        push(
            format!("lifecycle rule '{}' bucket", rule.name),
            &rule.bucket,
        );
        if let LifecycleAction::Transition(t) = &rule.action {
            let dest = t.destination.bucket.trim();
            if !dest.is_empty() {
                push(
                    format!("lifecycle rule '{}' destination bucket", rule.name),
                    dest,
                );
            }
        }
    }
    out
}

/// THE write gate of values: the problems of the settings that `new` sets
/// to something other than `old` had. A value that was already there stays
/// a warning, so an unrelated edit is not blocked. Pure.
pub(crate) fn refused_settings(
    old: &crate::config::Config,
    new: &crate::config::Config,
) -> Vec<String> {
    let before = settings(old);
    settings(new)
        .into_iter()
        .filter(|s| {
            s.problem.is_some()
                && !before
                    .iter()
                    .any(|b| b.label == s.label && b.text == s.text)
        })
        .filter_map(|s| s.problem)
        .collect()
}

// ────────────────────────────────────────────────────────────────────────
// Lifecycle config validation — pure, unit-testable, no I/O.
// ────────────────────────────────────────────────────────────────────────

const MAX_LIFECYCLE_BATCH_SIZE: u32 = 10_000;

/// Validate delete-only lifecycle config. Warning-only to preserve the
/// existing `Config::check` contract; runtime run-now still refuses disabled
/// global/rule switches before deleting anything.
pub fn validate_lifecycle(cfg: &LifecycleConfig) -> Vec<String> {
    let mut warnings = Vec::new();

    checked_secs(
        &mut warnings,
        "lifecycle.tick_interval",
        &cfg.tick_interval,
        ranges::LIFECYCLE_TICK,
    );

    if cfg.max_failures_retained == 0 {
        warnings.push(
            "The number of lifecycle failures kept is 0, so lifecycle run failures do not show in the API or on the Jobs page"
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
                        "lifecycle rule '{}' retain-newest count is 0 and would delete everything — use a delete rule if that is intended",
                        rule.name
                    ));
                }
                if let Some(min_age) = &action.qualify.min_age {
                    warnings.extend(duration_problem(
                        &format!("lifecycle rule '{}' qualify min age", rule.name),
                        min_age,
                        ranges::AGE,
                    ));
                }
                if let Some(protect) = &action.protect_younger_than {
                    warnings.extend(duration_problem(
                        &format!("lifecycle rule '{}' protect younger than", rule.name),
                        protect,
                        ranges::AGE,
                    ));
                }
                if rule.expire_after.is_some() {
                    warnings.push(format!(
                        "lifecycle rule '{}' sets expire_after but uses retain-newest: count-based rules ignore expire_after",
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
                    Some(expire_after) => {
                        let label = format!("lifecycle rule '{}' expire_after", rule.name);
                        match parse_duration_setting(&label, expire_after, ranges::AGE) {
                            Ok(d) if d.as_secs() == 0 => warnings.push(format!(
                                "The {} is {expire_after}, which would expire everything immediately.",
                                setting_words(&label)
                            )),
                            Ok(_) => {}
                            Err(problem) => warnings.push(problem),
                        }
                    }
                }
            }
        }

        if rule.batch_size == 0 || rule.batch_size > MAX_LIFECYCLE_BATCH_SIZE {
            warnings.push(count_problem(
                &format!("lifecycle rule '{}' batch_size", rule.name),
                rule.batch_size.into(),
                1,
                MAX_LIFECYCLE_BATCH_SIZE.into(),
            ));
        }

        for glob in rule.include_globs.iter().chain(rule.exclude_globs.iter()) {
            if crate::glob_filter::check(glob).is_err() {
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
    if cfg.enabled && cfg.destinations.is_empty() {
        warnings
            .push("Event delivery is on, but no destination is set. No event is sent".to_string());
    }
    if cfg.enabled && !cfg.destinations.is_empty() && cfg.enabled_destinations().next().is_none() {
        warnings.push(
            "Event delivery is on, but every destination is off. No event is sent or kept"
                .to_string(),
        );
    }
    // An apply that changes the destinations refuses these; a boot only warns.
    warnings.extend(cfg.destination_errors());

    // The SAME policy the dispatcher enforces at delivery time. An apply that
    // ADDS such a URL is refused; one already in the config (an older
    // version accepted it) is only warned about, so the proxy still boots.
    for (label, e) in cfg.refused_webhook_urls() {
        warnings.push(format!(
            "{label} will be refused when events are delivered: {e}"
        ));
    }

    for (label, value, range) in [
        (
            "event_delivery.tick_interval",
            &cfg.tick_interval,
            ranges::EVENT_TICK,
        ),
        (
            "event_delivery.request_timeout",
            &cfg.request_timeout,
            ranges::EVENT_REQUEST_TIMEOUT,
        ),
        (
            "event_delivery.retry_base",
            &cfg.retry_base,
            ranges::EVENT_RETRY,
        ),
        (
            "event_delivery.retry_max",
            &cfg.retry_max,
            ranges::EVENT_RETRY,
        ),
        (
            "event_delivery.stale_claim_after",
            &cfg.stale_claim_after,
            ranges::EVENT_STALE_CLAIM,
        ),
        (
            "event_delivery.delivered_retention",
            &cfg.delivered_retention,
            ranges::EVENT_RETENTION,
        ),
    ] {
        warnings.extend(duration_problem(label, value, range));
    }

    if cfg.batch_size == 0 || cfg.batch_size > 500 {
        warnings.push(format!(
            "{} The dispatcher uses the nearest limit.",
            count_problem("event_delivery.batch_size", cfg.batch_size.into(), 1, 500)
        ));
    }
    if cfg.max_attempts == 0 {
        warnings.push(
            "The maximum delivery attempts are 0. The dispatcher makes 1 attempt".to_string(),
        );
    }
    if cfg.prune_batch == 0 {
        warnings
            .push("The prune batch size is 0, so delivered events are never pruned".to_string());
    }
    if cfg.delivered_max_rows == 0 {
        warnings.push(
            "The maximum number of delivered events kept is 0, so the dispatcher prunes each delivered event on its next tick"
                .to_string(),
        );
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
    /// A message names a setting in words: no `key=value`, no dotted setting path (R16-3).
    #[test]
    fn every_config_message_names_settings_in_words() {
        let rule: ReplicationRule = serde_yaml::from_str(
            "name: r\nsource: {bucket: a, prefix: x}\ndestination: {bucket: b, prefix: y}\ninterval: 1s\nbatch_size: 0\n",
        )
        .unwrap();
        let repl = ReplicationConfig {
            tick_interval: "1s".into(),
            lease_ttl: "300s".into(),
            heartbeat_interval: "1.5h".into(),
            object_timeout: "soon".into(),
            transfers: 0,
            upload_concurrency: 99,
            dir_concurrency: 0,
            rules: vec![rule],
            ..Default::default()
        };
        let mut lifecycle_rule: LifecycleRule = serde_yaml::from_str(
            "name: l\nbucket: a\nprefix: x\naction: {type: retain-newest, count: 1, qualify: {min_age: zz}, protect_younger_than: yy}\nexpire_after: 1d\nbatch_size: 0\n",
        )
        .unwrap();
        if let LifecycleAction::RetainNewest(a) = &mut lifecycle_rule.action {
            a.count = 0;
        }
        let life = LifecycleConfig {
            tick_interval: "1s".into(),
            max_failures_retained: 0,
            rules: vec![lifecycle_rule],
            ..Default::default()
        };
        let events = EventDeliveryConfig {
            enabled: true,
            batch_size: 0,
            max_attempts: 0,
            prune_batch: 0,
            delivered_max_rows: 0,
            tick_interval: "x".into(),
            ..Default::default()
        };
        let jobs = JobsConfig {
            lease_ttl: Some("20s".into()),
            heartbeat_interval: Some("30s".into()),
        };
        let cfg = crate::config::Config {
            replication: repl.clone(),
            lifecycle: life.clone(),
            event_delivery: events.clone(),
            jobs: jobs.clone(),
            ..Default::default()
        };
        let mut all = validate_replication(&repl);
        all.extend(validate_lifecycle(&life));
        all.extend(validate_event_delivery(&events));
        all.extend(validate_jobs(&jobs));
        all.extend(refused_settings(&crate::config::Config::default(), &cfg));
        let key_value = regex_lite::Regex::new(r"[A-Za-z_]=\S").unwrap();
        let path = regex_lite::Regex::new(
            r"\b(replication|lifecycle|event_delivery|advanced|storage|access)\.[a-z_]+",
        )
        .unwrap();
        assert!(all.len() >= 20, "the config is bad enough: {all:#?}");
        for message in &all {
            assert!(!key_value.is_match(message), "key=value: {message}");
            assert!(!path.is_match(message), "setting path: {message}");
        }
        assert!(
            all.iter().any(|m| m
                == "The replication heartbeat interval (1.5h) must be lower than the replication lease TTL (300s)."),
            "{all:#?}"
        );
    }

    #[test]
    fn setting_words_reads_a_key_as_words() {
        for (key, words) in [
            (
                "replication.heartbeat_interval",
                "replication heartbeat interval",
            ),
            ("replication.lease_ttl", "replication lease TTL"),
            ("advanced.jobs.lease_ttl", "jobs lease TTL"),
            (
                "replication rule 'a.b_c' batch_size",
                "replication rule 'a.b_c' batch size",
            ),
        ] {
            assert_eq!(setting_words(key), words);
        }
    }

    /// A write that sets a duration or count the proxy cannot use is refused, with a plain
    /// message; the same value that was already there is not (it stays a warning).
    #[test]
    fn a_write_that_sets_an_unusable_value_is_refused() {
        use crate::config::Config;
        type Edit = Box<dyn Fn(&mut Config)>;
        let old = Config::default();
        let edits: Vec<(&str, Edit)> = vec![
            (
                "The lifecycle tick interval is \"banana\"",
                Box::new(|c| c.lifecycle.tick_interval = "banana".into()),
            ),
            (
                "The lifecycle tick interval is 10s, below the minimum of 1m",
                Box::new(|c| c.lifecycle.tick_interval = "10s".into()),
            ),
            (
                "The replication tick interval is \"\"",
                Box::new(|c| c.replication.tick_interval = String::new()),
            ),
            (
                "The replication lease TTL is \"1x\"",
                Box::new(|c| c.replication.lease_ttl = "1x".into()),
            ),
            (
                "The replication object timeout is \"soon\". Write auto",
                Box::new(|c| c.replication.object_timeout = "soon".into()),
            ),
            (
                "The replication transfer count is 0",
                Box::new(|c| c.replication.transfers = 0),
            ),
            (
                "The replication upload concurrency is 17",
                Box::new(|c| c.replication.upload_concurrency = 17),
            ),
            (
                "The event delivery retry base is \"fast\"",
                Box::new(|c| c.event_delivery.retry_base = "fast".into()),
            ),
            (
                "The event delivery batch size is 501",
                Box::new(|c| c.event_delivery.batch_size = 501),
            ),
            (
                "The event delivery max attempts is 0",
                Box::new(|c| c.event_delivery.max_attempts = 0),
            ),
            (
                "The jobs lease TTL is 1s, below the minimum of 15s",
                Box::new(|c| c.jobs.lease_ttl = Some("1s".into())),
            ),
            (
                "The jobs heartbeat interval is \"x\"",
                Box::new(|c| c.jobs.heartbeat_interval = Some("x".into())),
            ),
        ];
        for (said, edit) in &edits {
            let mut new = old.clone();
            edit(&mut new);
            let refused = refused_settings(&old, &new);
            assert!(
                refused.iter().any(|m| m.contains(said)),
                "{said}: {refused:?}"
            );
            // The gate of every write path refuses it too.
            assert!(
                matches!(
                    new.rule_gates(&old),
                    Err(crate::config::RuleGateRefusal::Values(_))
                ),
                "{said}"
            );
            // An unchanged value is not refused again.
            assert!(refused_settings(&new, &new).is_empty(), "{said}");
        }
    }

    /// Every duration setting has a most: a write of a huge value is refused with the same words, whatever the setting.
    #[test]
    fn a_huge_duration_is_refused_in_every_setting() {
        use crate::config::Config;
        type Edit = Box<dyn Fn(&mut Config, &str)>;
        let huge = "99999999999y";
        let old = Config::default();
        let edits: Vec<(&str, Edit)> = vec![
            (
                "replication.tick_interval",
                Box::new(|c, v| c.replication.tick_interval = v.into()),
            ),
            (
                "replication.lease_ttl",
                Box::new(|c, v| c.replication.lease_ttl = v.into()),
            ),
            (
                "replication.heartbeat_interval",
                Box::new(|c, v| c.replication.heartbeat_interval = v.into()),
            ),
            (
                "replication.object_timeout",
                Box::new(|c, v| c.replication.object_timeout = v.into()),
            ),
            (
                "lifecycle.tick_interval",
                Box::new(|c, v| c.lifecycle.tick_interval = v.into()),
            ),
            (
                "event_delivery.tick_interval",
                Box::new(|c, v| c.event_delivery.tick_interval = v.into()),
            ),
            (
                "event_delivery.request_timeout",
                Box::new(|c, v| c.event_delivery.request_timeout = v.into()),
            ),
            (
                "event_delivery.retry_base",
                Box::new(|c, v| c.event_delivery.retry_base = v.into()),
            ),
            (
                "event_delivery.retry_max",
                Box::new(|c, v| c.event_delivery.retry_max = v.into()),
            ),
            (
                "event_delivery.stale_claim_after",
                Box::new(|c, v| c.event_delivery.stale_claim_after = v.into()),
            ),
            (
                "event_delivery.delivered_retention",
                Box::new(|c, v| c.event_delivery.delivered_retention = v.into()),
            ),
            (
                "advanced.jobs.lease_ttl",
                Box::new(|c, v| c.jobs.lease_ttl = Some(v.into())),
            ),
            (
                "advanced.jobs.heartbeat_interval",
                Box::new(|c, v| c.jobs.heartbeat_interval = Some(v.into())),
            ),
        ];
        for (label, edit) in &edits {
            let mut new = old.clone();
            edit(&mut new, huge);
            let refused = refused_settings(&old, &new);
            assert!(
                refused.iter().any(|m| m.starts_with(&format!(
                    "The {} is {huge}, {DURATION_TOO_LONG} The most is ",
                    setting_words(label)
                ))),
                "{label}: {refused:?}"
            );
        }
        let mut new = old.clone();
        new.replication
            .rules
            .push(rule("mirror", ("a", ""), ("b", ""), huge));
        let refused = refused_settings(&old, &new);
        assert!(
            refused
                .iter()
                .any(|m| m.contains("replication rule 'mirror' interval")
                    && m.contains(DURATION_TOO_LONG)),
            "{refused:?}"
        );
        let mut delete = lifecycle_rule_retain(LifecycleAction::Delete);
        delete.expire_after = Some(huge.into());
        let said = validate_lifecycle(&LifecycleConfig {
            rules: vec![delete],
            ..LifecycleConfig::default()
        });
        assert!(
            said.iter().any(|m| m.contains(DURATION_TOO_LONG)),
            "{said:?}"
        );
    }

    /// The minimums of the event delivery durations are the ones that the dispatcher enforces: a write below one is refused.
    #[test]
    fn event_delivery_durations_below_the_minimum_are_refused() {
        use crate::config::Config;
        let old = Config::default();
        for (label, text, said) in [
            (
                "event_delivery.tick_interval",
                "0s",
                "below the minimum of 1s",
            ),
            (
                "event_delivery.request_timeout",
                "100ms",
                "below the minimum of 500ms",
            ),
            ("event_delivery.retry_base", "0", "below the minimum of 1s"),
            ("event_delivery.retry_max", "1ms", "below the minimum of 1s"),
            (
                "event_delivery.stale_claim_after",
                "0s",
                "below the minimum of 1s",
            ),
        ] {
            let mut new = old.clone();
            match label {
                "event_delivery.tick_interval" => new.event_delivery.tick_interval = text.into(),
                "event_delivery.request_timeout" => {
                    new.event_delivery.request_timeout = text.into()
                }
                "event_delivery.retry_base" => new.event_delivery.retry_base = text.into(),
                "event_delivery.retry_max" => new.event_delivery.retry_max = text.into(),
                _ => new.event_delivery.stale_claim_after = text.into(),
            }
            let refused = refused_settings(&old, &new);
            assert!(
                refused
                    .iter()
                    .any(|m| m
                        .starts_with(&format!("The {} is {text}, {said}", setting_words(label)))),
                "{label}: {refused:?}"
            );
        }
        // Zero retention is a choice: delivered rows stay until an operator prunes them.
        let mut new = old.clone();
        new.event_delivery.delivered_retention = "0s".into();
        assert!(refused_settings(&old, &new).is_empty());
    }

    /// The table is well formed, and its words are the ones that the messages use.
    #[test]
    fn the_range_table_reads_in_whole_units() {
        for (range, said) in [
            (ranges::EVENT_REQUEST_TIMEOUT.min, "500ms"),
            (ranges::EVENT_TICK.min, "1s"),
            (ranges::LIFECYCLE_TICK.min, "1m"),
            (ranges::EVENT_TICK.max, "1h"),
            (ranges::REPLICATION_TICK.max, "1d"),
            (ranges::OBJECT_TIMEOUT.min, "0s"),
        ] {
            assert_eq!(limit_text(range), said);
        }
        for r in [
            ranges::REPLICATION_TICK,
            ranges::LIFECYCLE_TICK,
            ranges::RULE_INTERVAL,
            ranges::LEASE_TTL,
            ranges::HEARTBEAT,
            ranges::OBJECT_TIMEOUT,
            ranges::EVENT_TICK,
            ranges::EVENT_REQUEST_TIMEOUT,
            ranges::EVENT_RETRY,
            ranges::EVENT_STALE_CLAIM,
            ranges::EVENT_RETENTION,
            ranges::AGE,
        ] {
            assert!(r.min <= r.max);
            // The most is below what an age counts in chrono and what a deadline adds to an instant.
            assert!(chrono::Duration::from_std(r.max).is_ok());
        }
    }

    /// The rules' own intervals and batch sizes are checked, by the rule's name.
    #[test]
    fn a_rule_with_an_unusable_value_is_refused_by_name() {
        use crate::config::Config;
        let old = Config::default();
        let mut new = old.clone();
        new.replication
            .rules
            .push(rule("mirror", ("src-a", ""), ("dst-b", ""), "banana"));
        new.replication.rules[0].batch_size = 0;
        let refused = refused_settings(&old, &new);
        assert_eq!(refused.len(), 2, "{refused:?}");
        assert!(refused[0].contains("The replication rule 'mirror' interval is \"banana\""));
        assert!(refused[1].contains("The replication rule 'mirror' batch size is 0"));
    }

    /// A bucket name that no S3 backend takes is refused in every rule field that names a bucket, with the rule's name and the reason.
    #[test]
    fn a_bucket_name_that_no_backend_takes_is_refused_in_every_rule_field() {
        use crate::config::Config;
        let old = Config::default();
        let mut new = old.clone();
        new.replication
            .rules
            .push(rule("mirror", ("ab", ""), ("Releases", ""), "24h"));
        let mut delete = lifecycle_rule_retain(LifecycleAction::Delete);
        delete.name = "expire".into();
        delete.expire_after = Some("30d".into());
        delete.bucket = "a_b".into();
        let mut transition = delete.clone();
        transition.name = "move".into();
        transition.bucket = "db-archive".into();
        transition.action = LifecycleAction::Transition(LifecycleTransitionAction {
            destination: BucketPrefix {
                bucket: " x ".into(),
                prefix: String::new(),
            },
            delete_source_after_success: false,
        });
        new.lifecycle.rules = vec![delete, transition];
        let refused = refused_settings(&old, &new);
        for (said, why) in [
            (
                "The replication rule 'mirror' source bucket 'ab' is not a valid bucket name.",
                "has 3 to 63 characters (this one has 2)",
            ),
            (
                "The replication rule 'mirror' destination bucket 'Releases' is not a valid bucket name.",
                "lowercase letters",
            ),
            (
                "The lifecycle rule 'expire' bucket 'a_b' is not a valid bucket name.",
                "lowercase letters",
            ),
            (
                "The lifecycle rule 'move' destination bucket 'x' is not a valid bucket name.",
                "has 3 to 63 characters (this one has 1)",
            ),
        ] {
            assert!(
                refused.iter().any(|m| m.contains(said) && m.contains(why)),
                "{said}: {refused:#?}"
            );
        }
        assert_eq!(refused.len(), 4, "{refused:#?}");
        // Every write path refuses it, with the same words.
        assert!(matches!(
            new.rule_gates(&old),
            Err(crate::config::RuleGateRefusal::Values(_))
        ));
        // A name that was there before stays a warning: an unrelated edit is not blocked.
        assert!(refused_settings(&new, &new).is_empty());
        // A good name passes, and an empty transition destination keeps its own error.
        let mut good = old.clone();
        good.replication
            .rules
            .push(rule("mirror", ("releases", ""), ("db-archive", ""), "24h"));
        assert!(refused_settings(&old, &good).is_empty());
    }

    /// Every `bucket` field of a rule section is judged by `bucket_settings`: a new one that is left out fails here.
    #[test]
    fn every_bucket_field_is_in_the_bucket_settings() {
        let src = include_str!("config_sections.rs");
        let prod = &src[..src.find("mod tests {").unwrap()];
        let fields: Vec<&str> = prod
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with("pub bucket: String,"))
            .collect();
        // `LifecycleRule::bucket` and `BucketPrefix::bucket` (a replication side, a transition destination).
        assert_eq!(fields.len(), 2, "a new bucket field needs a bucket setting");
        let list = &prod[prod.find("fn bucket_settings(").unwrap()
            ..prod.find("pub(crate) fn refused_settings(").unwrap()];
        for needle in [
            "rule.source.bucket",
            "rule.destination.bucket",
            "rule.bucket",
            "t.destination.bucket",
        ] {
            assert!(list.contains(needle), "{needle}");
        }
    }

    /// Every message about a duration, from every checker, says what to write and never shows the parser's words.
    #[test]
    fn a_bad_duration_reads_the_same_in_every_checker() {
        use crate::config::Config;
        use crate::lifecycle::planner::lifecycle_rule_errors;
        let mut cfg = Config::default();
        let bad = "banana";
        cfg.replication.tick_interval = bad.into();
        cfg.replication.lease_ttl = bad.into();
        cfg.replication.heartbeat_interval = bad.into();
        cfg.replication
            .rules
            .push(rule("mirror", ("a", ""), ("b", ""), bad));
        cfg.lifecycle.tick_interval = bad.into();
        cfg.jobs.lease_ttl = Some(bad.into());
        cfg.jobs.heartbeat_interval = Some(bad.into());
        cfg.event_delivery.retry_base = bad.into();
        let mut said = validate_replication(&cfg.replication);
        said.extend(validate_jobs(&cfg.jobs));
        said.extend(validate_event_delivery(&cfg.event_delivery));
        said.extend(parse_object_timeout(bad).err());
        let mut delete = lifecycle_rule_retain(LifecycleAction::Delete);
        delete.expire_after = Some(bad.into());
        let mut retain =
            lifecycle_rule_retain(LifecycleAction::RetainNewest(LifecycleRetainNewestAction {
                count: 2,
                qualify: LifecycleQualifySpec {
                    min_size_bytes: None,
                    min_age: Some(bad.into()),
                },
                protect_younger_than: Some(bad.into()),
            }));
        retain.name = "keep-two".into();
        cfg.lifecycle.rules = vec![delete, retain];
        said.extend(validate_lifecycle(&cfg.lifecycle));
        for r in &cfg.lifecycle.rules {
            said.extend(lifecycle_rule_errors(r));
        }
        assert!(said.len() >= 14, "{said:#?}");
        for m in &said {
            assert!(
                !m.contains("humantime") && !m.contains("expected number"),
                "{m}"
            );
            assert!(m.contains("a number and a unit, for example"), "{m}");
        }
    }

    /// Every duration field of a section struct is in [`settings`]: a new one that is left out fails here.
    #[test]
    fn every_duration_field_is_in_the_settings_list() {
        let src = include_str!("config_sections.rs");
        let list = &src[src.find("pub(crate) fn settings(").unwrap()
            ..src.find("pub(crate) fn refused_settings(").unwrap()];
        // Rule-level lifecycle durations have their own gate (`lifecycle_gate`).
        let own_gate = ["expire_after", "min_age", "protect_younger_than"];
        let mut missing = Vec::new();
        let mut doc = String::new();
        for line in src[..src.find("mod tests {").unwrap()].lines() {
            let t = line.trim();
            if let Some(d) = t.strip_prefix("///") {
                doc.push_str(d);
                continue;
            }
            if let Some(rest) = t.strip_prefix("pub ") {
                if let Some((name, ty)) = rest.split_once(": ") {
                    let is_text = ty.starts_with("String") || ty.starts_with("Option<String>");
                    let named = [
                        "interval",
                        "ttl",
                        "timeout",
                        "retention",
                        "_after",
                        "retry_",
                    ]
                    .iter()
                    .any(|k| name.contains(k));
                    if is_text
                        && (doc.contains("humantime") || named)
                        && !own_gate.contains(&name)
                        && !list.contains(name)
                    {
                        missing.push(name.to_string());
                    }
                }
            }
            if !t.starts_with("#[") {
                doc.clear();
            }
        }
        assert!(
            missing.is_empty(),
            "add to config_sections::settings: {missing:?}"
        );
    }

    use super::*;

    fn webhook(name: &str, url: &str) -> EventDestination {
        EventDestination::webhook(name, url)
    }

    #[test]
    fn only_added_refused_webhook_urls_block_an_apply() {
        let local = |allow_local| EventDeliveryConfig {
            enabled: true,
            destinations: vec![webhook("hook", "http://127.0.0.1:5056/hook")],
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
        let off = local(false).newly_refused_webhook_urls(&local(true));
        assert_eq!(off.len(), 1);
        // #221: refusal and warning name the destination, and never say to set what was just turned off.
        for text in [&off[0], &local(false).refused_webhook_urls()[0].1] {
            assert!(
                text.contains("change or remove destination 'hook', or turn that setting on"),
                "{text}"
            );
            assert!(!text.contains("Set event_delivery"), "{text}");
        }
        // Metadata is refused even with allow_local.
        let imds = EventDeliveryConfig {
            destinations: vec![webhook("imds", "http://169.254.169.254/x")],
            allow_local: true,
            ..Default::default()
        };
        let refused = imds.newly_refused_webhook_urls(&empty);
        assert_eq!(refused.len(), 1);
        assert!(refused[0].contains("No setting allows"), "{refused:?}");
    }

    /// The URL is a secret: a refusal names the YAML path and the reason, never the host, path or query.
    #[test]
    fn a_refused_url_message_names_no_part_of_the_url() {
        let cfg = EventDeliveryConfig {
            enabled: true,
            destinations: vec![
                webhook(
                    "lan",
                    "http://10.1.2.3:5056/hook/PATHTOKEN1?sig=QUERYTOKEN1",
                ),
                webhook(
                    "named",
                    "https://box.internal/hook/PATHTOKEN2?sig=QUERYTOKEN2",
                ),
                webhook(
                    "imds",
                    "http://169.254.169.254/latest/PATHTOKEN3?sig=QUERYTOKEN3",
                ),
            ],
            ..Default::default()
        };
        let mut texts: Vec<String> = cfg
            .refused_webhook_urls()
            .into_iter()
            .map(|(label, text)| format!("{label} {text}"))
            .collect();
        texts.extend(cfg.newly_refused_webhook_urls(&EventDeliveryConfig::default()));
        assert_eq!(texts.len(), 6, "{texts:?}");
        for text in &texts {
            for part in [
                "10.1.2.3",
                "5056",
                "box.internal",
                "169.254.169.254",
                "PATHTOKEN",
                "QUERYTOKEN",
            ] {
                assert!(!text.contains(part), "names {part}: {text}");
            }
            assert!(text.contains("event destination"), "{text}");
        }
    }

    #[test]
    fn a_destination_is_on_unless_the_file_says_off() {
        let parse = |yaml: &str| serde_yaml::from_str::<EventDestination>(yaml).unwrap();
        let on = parse("{name: a, type: webhook, url: 'https://h.example/x'}");
        assert!(on.enabled);
        assert!(!serde_yaml::to_string(&on).unwrap().contains("enabled"));
        let off = parse("{name: a, type: webhook, url: 'https://h.example/x', enabled: false}");
        assert_eq!(parse(&serde_yaml::to_string(&off).unwrap()), off);

        let cfg = |list: Vec<EventDestination>| EventDeliveryConfig {
            enabled: true,
            destinations: list,
            ..Default::default()
        };
        assert!(cfg(vec![off.clone(), on]).is_active());
        assert!(!cfg(vec![off.clone()]).is_active());
        let w = validate_event_delivery(&cfg(vec![off]));
        assert!(
            w.iter().any(|m| m.contains("every destination is off")),
            "{w:?}"
        );
    }

    /// Validation must agree with the delivery-time URL policy: an http:// or
    /// loopback webhook applied cleanly and then failed every event.
    #[test]
    fn event_delivery_warns_about_urls_the_dispatcher_refuses() {
        let cfg = EventDeliveryConfig {
            enabled: true,
            destinations: vec![
                webhook("a", "http://hooks.example.com/x"),
                webhook("b", "https://127.0.0.1/x"),
                webhook("c", "https://hooks.example.com/ok"),
            ],
            ..Default::default()
        };
        let w = validate_event_delivery(&cfg);
        // Each names the YAML path and the reason, never the URL (a secret).
        assert!(
            w.iter()
                .any(|m| m.contains("event destination 'a'") && m.contains("scheme 'http'")),
            "{w:?}"
        );
        assert!(
            w.iter().any(|m| m.contains("event destination 'b'")),
            "{w:?}"
        );
        assert!(!w.iter().any(|m| m.contains("/x")), "{w:?}");
        assert!(
            !w.iter().any(|m| m.contains("event destination 'c'")),
            "a valid https URL is fine: {w:?}"
        );
    }

    /// The names whose URL turning `allow_local` off would refuse: the strict policy
    /// refuses it, the local one does not. A URL both refuse, or a blank one, is not listed.
    #[test]
    fn needs_allow_local_names_what_turning_it_off_refuses() {
        let cfg = EventDeliveryConfig {
            enabled: true,
            allow_local: true,
            destinations: vec![
                webhook("plain", "http://hooks.example.com/x"),
                webhook("lan", "https://10.0.0.5/x"),
                webhook("public", "https://hooks.example.com/ok"),
                webhook("imds", "http://169.254.169.254/latest"),
                webhook("blank", ""),
                EventDestination {
                    url: Some("http://127.0.0.1/slack".into()),
                    ..EventDestination::new("local-slack", DestinationType::Slack)
                },
            ],
            ..Default::default()
        };
        assert_eq!(cfg.needs_allow_local(), ["plain", "lan", "local-slack"]);
        let off = EventDeliveryConfig {
            allow_local: false,
            ..cfg.clone()
        };
        assert_eq!(off.needs_allow_local(), cfg.needs_allow_local());
    }

    /// Each destination fault is named; a changed list with one is refused,
    /// an unchanged one is not.
    #[test]
    fn destination_errors_truth_table() {
        let slack =
            |url: Option<&str>, channel: Option<&str>, token: Option<&str>| EventDestination {
                kind: DestinationType::Slack,
                url: url.map(Into::into),
                channel: channel.map(Into::into),
                bot_token: token.map(Into::into),
                ..webhook("s", "")
            };
        let errs = |d: Vec<EventDestination>| {
            EventDeliveryConfig {
                destinations: d,
                ..Default::default()
            }
            .destination_errors()
        };
        assert!(errs(vec![webhook("ok", "https://h.example/x")]).is_empty());
        assert!(errs(vec![slack(Some("https://hooks.slack.com/x"), None, None)]).is_empty());
        assert!(errs(vec![slack(None, Some("#releases"), Some("xoxb-1"))]).is_empty());
        let cases: Vec<(Vec<EventDestination>, &str)> = vec![
            (vec![webhook("w", " ")], "needs a `url`"),
            (vec![slack(None, Some("#c"), None)], "either a `url`"),
            (
                vec![slack(Some("https://x"), Some("#c"), Some("t"))],
                "either a `url`",
            ),
            (vec![webhook("bad name", "https://x")], "must be 1-64"),
            (
                vec![webhook("d", "https://x"), webhook("d", "https://y")],
                "duplicated",
            ),
            (
                vec![EventDestination {
                    channel: Some("#c".into()),
                    ..webhook("w", "https://x")
                }],
                "are for type slack",
            ),
            (
                vec![EventDestination {
                    select: crate::glob_filter::ObjectSelector {
                        include: vec!["a[".into()],
                        ..Default::default()
                    },
                    ..webhook("g", "https://x")
                }],
                "a[",
            ),
        ];
        for (d, want) in cases {
            let e = errs(d.clone());
            assert!(e.iter().any(|m| m.contains(want)), "{d:?}: {e:?}");
        }
        let bad = EventDeliveryConfig {
            destinations: vec![webhook("w", "")],
            ..Default::default()
        };
        assert!(bad.destination_gate(&bad).is_empty());
        assert_eq!(bad.destination_gate(&Default::default()).len(), 1);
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
        assert_eq!(t(None, None, L::RULE_DELETE), (60, 20));
        for d in [L::MAINTENANCE, L::LIFECYCLE, L::RULE_DELETE] {
            assert_eq!(t(Some("2m"), None, d), (120, 40));
            assert_eq!(t(Some("2m"), Some("30s"), d), (120, 30));
        }
        // Heartbeat alone keeps the subsystem TTL; at or above it → TTL/2.
        assert_eq!(t(None, Some("30s"), L::LIFECYCLE), (300, 30));
        assert_eq!(t(None, Some("90s"), L::MAINTENANCE), (60, 30));
        assert_eq!(t(Some("30s"), Some("30s"), L::LIFECYCLE), (30, 15));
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
        assert!(w[0].contains("jobs lease TTL") && w[0].contains("minimum"));
        assert!(w[1].contains("jobs heartbeat interval"));
        let w = validate_jobs(&JobsConfig {
            lease_ttl: Some("30s".into()),
            heartbeat_interval: Some("30s".into()),
        });
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].contains("must be lower"), "{w:?}");
    }

    /// The main config refuses a user entry with `auth_source: external`, in
    /// either IAM mode, and names the step: with a secret, delete the line; with
    /// an empty secret, copy the secret before the upgrade or delete the entry.
    #[test]
    fn the_main_config_refuses_an_external_user_entry() {
        let doc = |secret: &str| {
            format!(
                "access:\n  iam_users:\n  - name: dana\n    access_key_id: AKDANA0000000001\n    \
                 secret_access_key: \"{secret}\"\n    auth_source: external\n"
            )
        };
        let with_secret = Config::from_yaml_str(&doc("DanaSecret00000000000")).unwrap_err();
        let text = with_secret.to_string();
        assert!(text.contains("auth_source: external"), "{text}");
        assert!(text.contains("delete the `auth_source` line"), "{text}");
        let redacted = Config::from_yaml_str(&doc("")).unwrap_err().to_string();
        assert!(
            redacted.contains("full-IAM export with secrets"),
            "{redacted}"
        );
        assert!(redacted.contains("delete the entry"), "{redacted}");
        // A local entry (no auth_source) still loads.
        let local =
            "access:\n  iam_users:\n  - name: dana\n    access_key_id: AKDANA0000000001\n    \
                     secret_access_key: DanaSecret00000000000\n";
        assert!(Config::from_yaml_str(local).is_ok());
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
        let names: Vec<&str> = storage.backends.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, ["default"]);
        match &storage.backends[0].backend {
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
        match &storage.backends[0].backend {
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
        match &storage.backends[0].backend {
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
    fn storage_shorthand_combined_with_backends_is_error() {
        let mut storage = StorageSection {
            s3: Some("https://example.com".into()),
            backends: crate::config::one_backend(BackendConfig::Filesystem {
                path: "/explicit".into(),
            }),
            ..Default::default()
        };
        let err = storage
            .normalize()
            .expect_err("s3: together with backends: must be rejected");
        assert!(
            err.contains("shorthand") && err.contains("backends"),
            "error must explain the conflict, got: {err}"
        );
    }

    #[test]
    fn storage_shorthand_companion_without_anchor_is_error() {
        // `region:` alone has nothing to attach to. Make sure the operator
        // sees a clear error.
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
        // A storage section with only `backends:` must not be modified by
        // normalize.
        let original = StorageSection {
            backends: crate::config::one_backend(BackendConfig::Filesystem {
                path: "/data".into(),
            }),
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
            backend: Some("default".into()),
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
            source: BucketPrefix {
                bucket: src.0.to_string(),
                prefix: src.1.to_string(),
            },
            destination: BucketPrefix {
                bucket: dst.0.to_string(),
                prefix: dst.1.to_string(),
            },
            interval: interval.to_string(),
            batch_size: 100,
            replicate_deletes: false,
            conflict: ConflictPolicy::NewerWins,
            strict_content_diff: false,
            include_globs: Vec::new(),
            exclude_globs: Vec::new(),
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
    fn a_replication_rule_name_over_the_limit_is_refused_with_a_plain_sentence() {
        let long = "n".repeat(71);
        let cfg = ReplicationConfig {
            rules: vec![rule(&long, ("a", ""), ("b", ""), "1h")],
            ..Default::default()
        };
        let errs = gate(&ReplicationConfig::default(), &cfg).expect_err("a long name is fatal");
        assert_eq!(
            errs,
            vec![format!(
                "The replication rule name '{long}' is too long: the limit is 64 characters, and this name has 71."
            )]
        );
        // A name with a space says what is allowed, and 64 characters pass.
        assert_eq!(
            rule_name_error("replication", "has spaces!").as_deref(),
            Some("The replication rule name 'has spaces!' is not allowed: use letters, digits, dots, dashes and underscores only (64 characters at most).")
        );
        assert_eq!(
            rule_name_error("replication", ""),
            Some("A replication rule needs a name.".to_string())
        );
        assert_eq!(rule_name_error("replication", &"n".repeat(64)), None);
        // An unchanged section stays through.
        assert!(gate(&cfg, &cfg).is_ok());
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
        // R10-1: each rule is named once; the message stays short.
        assert_eq!(err.len(), 1, "{err:?}");
        assert_eq!(err[0].matches("'self'").count(), 1, "{err:?}");
        assert!(err[0].len() < 300, "{err:?}");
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
        assert!(
            warnings
                .iter()
                .any(|w| w
                    .contains("replication rule 'r1' interval is 5s, below the minimum of 30s")),
            "{warnings:?}"
        );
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
        assert!(
            warnings.iter().any(|w| w.contains(
                "replication rule 'r1' interval is \"not-a-duration\". Write a number and a unit"
            )),
            "{warnings:?}"
        );
    }

    #[test]
    fn replication_validation_flags_bad_lease_timing() {
        let cfg = ReplicationConfig {
            lease_ttl: "10s".to_string(),
            heartbeat_interval: "10s".to_string(),
            ..Default::default()
        };
        let warnings = validate_replication(&cfg);
        assert!(warnings.iter().any(|w| w.contains("lease TTL")));
        assert!(warnings.iter().any(|w| w.contains("heartbeat interval")));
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

    /// R9-8: only a new rule, or a rule with another destination bucket, is judged.
    #[test]
    fn new_replication_destinations_names_only_what_the_write_adds() {
        let one = |rs: Vec<ReplicationRule>| ReplicationConfig {
            rules: rs,
            ..Default::default()
        };
        let old = one(vec![rule("a", ("src", ""), ("gone", "m/"), "1h")]);
        // Unchanged, or only its interval changed: nothing is judged.
        let same = one(vec![rule("a", ("src", ""), ("gone", "m/"), "2h")]);
        assert!(new_replication_buckets(&old, &same, RuleSide::Destination).is_empty());
        // A new rule, and a rule with a new destination bucket.
        let more = one(vec![
            rule("a", ("src", ""), ("other", "m/"), "1h"),
            rule("b", ("src", ""), ("nope", ""), "1h"),
            rule("c", ("src", ""), ("nope", ""), "1h"),
        ]);
        assert_eq!(
            new_replication_buckets(&old, &more, RuleSide::Destination),
            ["nope", "other"]
        );
        // R10-2: the source side is judged the same way.
        assert!(new_replication_buckets(&old, &same, RuleSide::Source).is_empty());
        let moved = one(vec![rule("a", ("elsewhere", ""), ("gone", "m/"), "1h")]);
        assert_eq!(
            new_replication_buckets(&old, &moved, RuleSide::Source),
            ["elsewhere"]
        );
        assert!(new_replication_buckets(&old, &moved, RuleSide::Destination).is_empty());
    }

    #[test]
    fn replication_gate_rejects_an_aliased_destination_that_contains_its_source() {
        // `releases` and `downloads` both route to hetzner-fsn1/releases.
        let aliased = |b: &str| crate::config::StorageKey {
            backend: Some("hetzner-fsn1".into()),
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
        assert!(warnings.iter().any(|w| w.contains("batch size")));
    }

    #[test]
    fn object_timeout_reads_auto_a_total_or_off() {
        use std::time::Duration;
        for (text, want) in [
            ("auto", Ok(ObjectTimeout::Auto)),
            (" AUTO ", Ok(ObjectTimeout::Auto)),
            ("30m", Ok(ObjectTimeout::Total(Duration::from_secs(1800)))),
            ("1h 5s", Ok(ObjectTimeout::Total(Duration::from_secs(3605)))),
            ("0s", Ok(ObjectTimeout::Off)),
        ] {
            assert_eq!(parse_object_timeout(text), want, "{text}");
        }
        for bad in ["", "soon", "-1", "30"] {
            assert!(parse_object_timeout(bad).is_err(), "{bad:?}");
        }
        assert_eq!(ReplicationConfig::default().object_timeout, "auto");
        let mut cfg = ReplicationConfig::default();
        assert!(validate_replication(&cfg)
            .iter()
            .all(|w| !w.contains("object timeout")));
        cfg.object_timeout = "soon".into();
        assert!(validate_replication(&cfg)
            .iter()
            .any(|w| w.contains("object timeout")));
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
            exclude_globs: Vec::new(),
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
            warnings.iter().any(|w| w.contains("count is 0")),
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
            warnings.iter().any(|w| w.contains("min age")),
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
        // The server default of `exclude_globs` is empty.
        assert!(
            src.contains("exclude_globs: [],"),
            "replicationPayload.ts: exclude_globs must default to []"
        );
        assert!(
            !src.contains("'.deltaglider/**'"),
            "a stale default is left"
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
        assert!(src.contains("exclude_globs: [],"));
        assert!(
            !src.contains("'.deltaglider/**'"),
            "a stale default is left"
        );
    }
}
