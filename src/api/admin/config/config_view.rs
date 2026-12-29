// SPDX-License-Identifier: BUSL-1.1

//! `GET /api/admin/config`: a flat, sanitized snapshot of the runtime config
//! (no secrets). Config writes go through the section and document surfaces.

use axum::extract::State;
use axum::response::IntoResponse;
use axum::Json;
use serde::Serialize;
use std::sync::Arc;

use super::super::AdminState;
use super::active_config_path;

#[derive(Serialize)]
pub struct ConfigResponse {
    listen_addr: String,
    /// Restart-only settings (`listen_addr`, `tls`, ...) that are saved but not live: this process runs with the old value.
    restart_pending: Vec<&'static str>,
    // Compression
    max_delta_ratio: f32,
    /// The effective `max_object_size` in bytes (for `auto`, the derived one).
    max_object_size: u64,
    /// The effective limits (spool budget, per-upload, total multipart,
    /// `max_object_size`), each with its value, its source (`auto`,
    /// `explicit`, `env`) and the inputs in words, plus the disk facts and
    /// the warnings of the derivation. `null` before the spool measured its
    /// disk at boot.
    limits: Option<crate::config::limits::LimitsReport>,
    cache_size_mb: usize,
    metadata_cache_mb: usize,
    codec_concurrency: usize,
    codec_timeout_secs: u64,
    // Limits
    request_timeout_secs: u64,
    max_concurrent_requests: usize,
    max_multipart_uploads: usize,
    // Auth
    auth_enabled: bool,
    access_key_id: Option<String>,
    // Security
    clock_skew_seconds: u64,
    replay_window_secs: u64,
    rate_limit_max_attempts: u32,
    rate_limit_window_secs: u64,
    rate_limit_lockout_secs: u64,
    session_ttl_hours: u64,
    trust_proxy_headers: bool,
    secure_cookies: bool,
    debug_headers: bool,
    // Sync
    config_sync_bucket: Option<String>,
    // Per-bucket policies (BTreeMap for deterministic JSON ordering, matching
    // the canonical YAML export).
    bucket_policies: std::collections::BTreeMap<String, crate::bucket_policy::BucketPolicyConfig>,
    // The built-in delta-eligible file types that a bucket's
    // `delta_extensions` changes. The GUI shows them on the bucket card and
    // explains a passthrough object with them.
    delta_extensions_default: &'static [&'static str],
    // Log level
    log_level: String,
    // Multi-backend
    backends: Vec<BackendInfoResponse>,
    default_backend: Option<String>,
    // Operator-authored admission blocks (Phase 3b.2). The UI uses
    // this for the new Admission tab; empty vec when no blocks are
    // authored.
    admission_blocks: Vec<crate::admission::AdmissionBlockSpec>,
    // IAM source-of-truth mode (Phase 3c.1). `"gui"` or `"declarative"`.
    // The UI uses this to render a banner when declarative mode is
    // active (IAM edits blocked) and to drive a toggle.
    iam_mode: crate::config_sections::IamMode,
    // Fields whose value a `DGP_*` environment variable currently controls
    // (secrets carry no value). The GUI shows them read-only with a
    // "from env" badge instead of an empty, editable-looking input.
    env_overrides: Vec<crate::config::env_overrides::EnvOverride>,
    // Whether the config file can be written (an apply persists to it). A
    // read-only file (Docker `:ro`, a Kubernetes `subPath`) keeps an apply
    // live only until the next restart; the GUI warns about it.
    config_file_writable: bool,
    // The OAuth callback URI that `advanced.public_url` pins; `None` when
    // unset (the URI then follows the request's host). The SSO page shows
    // it so the operator registers the URI the proxy really sends.
    oauth_callback_url: Option<String>,
    // `advanced.public_url`: the endpoint the client setup snippets name.
    public_url: Option<String>,
}

/// Per-backend encryption status summary. Exposed in
/// `BackendInfoResponse.encryption` so admin UI can render the
/// encryption badge per backend without peeking at secrets. Every
/// field here is non-secret:
///
///   * `mode` — string tag (`none`/`aes256-gcm-proxy`/`sse-kms`/`sse-s3`).
///   * `has_key` — does the backend carry key material? (For
///     aes256-gcm-proxy: true when `key` is set. For native modes:
///     true when AWS handles encryption — always true for sse-kms
///     since `kms_key_id` is required; always true for sse-s3.)
///   * `key_id` — non-secret id. For aes256-gcm-proxy this is the
///     operator's explicit id or the derived SHA-256-based one.
///   * `kms_key_id` — KMS ARN or alias. Non-secret; operators need
///     to see WHICH KMS key a backend uses.
///   * `shim_active` — decrypt-only shim flag. True when
///     `legacy_key` is configured (the backend can still decrypt
///     objects stamped with the pre-transition key).
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct BackendEncryptionSummary {
    pub mode: String,
    pub has_key: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kms_key_id: Option<String>,
    pub shim_active: bool,
    /// Id of the decrypt-only legacy key (the id that a removal must confirm).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub legacy_key_id: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub opaque_etag: bool,
}

impl BackendEncryptionSummary {
    /// Build a summary from a config variant + backend name.
    /// Non-secret-only extraction — `key`/`legacy_key` are NOT
    /// surfaced here. A `key_id` the operator left implicit is the key's
    /// fingerprint id (`fp-<hex>`), the one the engine presents.
    pub fn from_config(backend_name: &str, enc: &crate::config::BackendEncryptionConfig) -> Self {
        let legacy_key_id =
            crate::config::resolve_site_keys(crate::config::KeyScope::Backend(backend_name), enc)
                .legacy_id()
                .map(str::to_string);
        Self {
            legacy_key_id,
            ..Self::without_legacy_id(backend_name, enc)
        }
    }

    fn without_legacy_id(backend_name: &str, enc: &crate::config::BackendEncryptionConfig) -> Self {
        use crate::config::BackendEncryptionConfig as E;
        match enc {
            E::None { legacy_key, .. } => Self {
                mode: "none".into(),
                has_key: false,
                key_id: None,
                kms_key_id: None,
                shim_active: legacy_key.is_some(),
                legacy_key_id: None,
                opaque_etag: false,
            },
            E::Aes256GcmProxy {
                key,
                key_id,
                legacy_key,
                opaque_etag,
                ..
            } => {
                // Surface the same id the engine stamps on written
                // objects: THE key resolution (config::resolve_site_keys).
                // With no key, the explicit id still shows.
                let resolved_kid: Option<String> = crate::config::resolve_site_keys(
                    crate::config::KeyScope::Backend(backend_name),
                    enc,
                )
                .primary_id()
                .map(str::to_string)
                .or_else(|| key_id.clone());
                Self {
                    mode: "aes256-gcm-proxy".into(),
                    has_key: key.is_some(),
                    key_id: resolved_kid,
                    kms_key_id: None,
                    shim_active: legacy_key.is_some(),
                    legacy_key_id: None,
                    opaque_etag: *opaque_etag,
                }
            }
            E::SseKms {
                kms_key_id,
                legacy_key,
                ..
            } => Self {
                mode: "sse-kms".into(),
                has_key: true,
                key_id: None,
                kms_key_id: Some(kms_key_id.clone()),
                shim_active: legacy_key.is_some(),
                legacy_key_id: None,
                opaque_etag: false,
            },
            E::SseS3 { legacy_key, .. } => Self {
                mode: "sse-s3".into(),
                has_key: true,
                key_id: None,
                kms_key_id: None,
                shim_active: legacy_key.is_some(),
                legacy_key_id: None,
                opaque_etag: false,
            },
        }
    }
}

/// Sanitized backend info (no secrets) for the admin API.
#[derive(Serialize, Clone)]
pub struct BackendInfoResponse {
    pub name: String,
    pub backend_type: String,
    pub path: Option<String>,
    pub endpoint: Option<String>,
    pub region: Option<String>,
    pub force_path_style: Option<bool>,
    pub has_credentials: bool,
    /// The S3 access key id: an identifier, not a secret, so the operator
    /// sees which key the backend uses. The secret is never returned.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub access_key_id: Option<String>,
    /// Per-backend encryption status. Step 6.
    pub encryption: BackendEncryptionSummary,
    /// Conditional-write verdict from the startup capability gate. `None`
    /// when the gate didn't assess this backend (single-instance, or a
    /// backend with no client-writable routed buckets). Populated by
    /// `GET /backends` only — drives the BackendsPanel capability banner.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capability: Option<crate::coordination::CapabilityVerdict>,
    /// Connectivity/auth health from the boot probe + re-probe loop.
    /// `None` = never probed (DGP_BOOT_BACKEND_PROBE=off). Populated by
    /// `GET /backends` only — drives the BackendsPanel health column.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub health: Option<crate::coordination::health::HealthEntry>,
    /// The modes that a bucket's own `encryption` block accepts on this
    /// backend (issue #116): the create-bucket dialog offers these.
    /// Populated by `GET /backends` only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bucket_encryption_modes: Option<Vec<&'static str>>,
    /// The configured buckets on this backend that are read-only because
    /// they encrypt with the proxy and the backend has no proven atomic
    /// writes (N2). Populated by `GET /backends` only; omitted when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read_only_buckets: Vec<String>,
    /// The atomic-writes verdict in plain words (the server's wording, the
    /// UI shows it as is). `GET /backends` only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capability_words: Option<String>,
    /// Why a bucket on this backend cannot take proxy AES (the verdict does
    /// not prove atomic writes), or `None`. `GET /backends` only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proxy_unavailable: Option<String>,
    /// The backend stores buckets that encrypt with the proxy and has no
    /// verdict yet: writes to them answer 503 until the check ends.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub atomic_writes_checking: bool,
    /// The probe's verdict on a conditional CompleteMultipartUpload (S3
    /// backends; `GET /backends` only). `true`: an object above 5 GiB can be
    /// written with a condition. `false` or absent: such a write is refused.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conditional_complete: Option<bool>,
    /// [`Self::conditional_complete`] in plain words (also "not proven").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conditional_complete_words: Option<String>,
}

impl From<&crate::config::NamedBackendConfig> for BackendInfoResponse {
    fn from(named: &crate::config::NamedBackendConfig) -> Self {
        let encryption = BackendEncryptionSummary::from_config(&named.name, &named.encryption);
        match &named.backend {
            crate::config::BackendConfig::Filesystem { path } => Self {
                name: named.name.to_string(),
                backend_type: "filesystem".into(),
                path: Some(path.display().to_string()),
                endpoint: None,
                region: None,
                force_path_style: None,
                has_credentials: false,
                access_key_id: None,
                encryption,
                capability: None,
                health: None,
                bucket_encryption_modes: None,
                read_only_buckets: Vec::new(),
                capability_words: None,
                proxy_unavailable: None,
                atomic_writes_checking: false,
                conditional_complete: None,
                conditional_complete_words: None,
            },
            crate::config::BackendConfig::S3 {
                endpoint,
                region,
                force_path_style,
                access_key_id,
                ..
            } => Self {
                name: named.name.to_string(),
                backend_type: "s3".into(),
                path: None,
                endpoint: endpoint.clone(),
                region: Some(region.clone()),
                force_path_style: Some(*force_path_style),
                has_credentials: access_key_id.is_some(),
                access_key_id: access_key_id.clone(),
                encryption,
                capability: None,
                health: None,
                bucket_encryption_modes: None,
                read_only_buckets: Vec::new(),
                capability_words: None,
                proxy_unavailable: None,
                atomic_writes_checking: false,
                conditional_complete: None,
                conditional_complete_words: None,
            },
        }
    }
}

/// GET /api/admin/config — return sanitized config (no secrets).
pub async fn get_config(State(state): State<Arc<AdminState>>) -> impl IntoResponse {
    let cfg = state.config.read().await;
    // The document's version, for a PATCH's `If-Match`.
    let etag = [(
        axum::http::header::ETAG,
        super::version::etag(&super::version::config_version(&cfg, None)),
    )];

    // Read the current log filter from the reload handle
    let log_level = state
        .log_reload
        .with_current(|f| f.to_string())
        .unwrap_or_else(|_| cfg.log_level.clone());

    // Env-only settings: the config's env snapshot, and the values the
    // running rate limiter, session store and multipart store hold.
    let tuning = &cfg.tuning;
    let (rate_limit_max_attempts, rate_limit_window, rate_limit_lockout) =
        state.rate_limiter.per_ip_policy();
    let config_file_writable =
        crate::config::config_file_writable(std::path::Path::new(&active_config_path(&state)));

    let backends_info: Vec<BackendInfoResponse> =
        cfg.backends.iter().map(BackendInfoResponse::from).collect();

    (
        etag,
        Json(ConfigResponse {
            listen_addr: cfg.listen_addr.to_string(),
            restart_pending: crate::config::StartupBinding::running(&cfg).pending(&cfg),
            // Compression
            max_delta_ratio: cfg.max_delta_ratio,
            max_object_size: cfg.max_object_size_bytes(),
            limits: cfg.tuning.limits.as_ref().map(|l| l.report()),
            cache_size_mb: cfg.cache_size_mb,
            metadata_cache_mb: cfg.metadata_cache_mb,
            codec_concurrency: cfg.effective_codec_concurrency(),
            codec_timeout_secs: tuning.codec_buffered_secs,
            // Limits
            request_timeout_secs: tuning.request_timeout_secs,
            max_concurrent_requests: tuning.max_concurrent_requests,
            max_multipart_uploads: state.s3_state.multipart.max_uploads(),
            // Auth
            auth_enabled: cfg.auth_enabled(),
            access_key_id: cfg.access_key_id.clone(),
            // Security
            clock_skew_seconds: u64::from(tuning.clock_skew_secs),
            replay_window_secs: tuning.replay_window_secs,
            rate_limit_max_attempts,
            rate_limit_window_secs: rate_limit_window.as_secs(),
            rate_limit_lockout_secs: rate_limit_lockout.as_secs(),
            session_ttl_hours: state.sessions.ttl().as_secs() / 3600,
            trust_proxy_headers: tuning.trust_proxy_headers,
            secure_cookies: tuning.secure_cookies.unwrap_or(true),
            debug_headers: tuning.debug_headers,
            // Sync
            config_sync_bucket: cfg.config_sync_bucket.clone(),
            // Bucket overrides carry keys (issue #116): redacted.
            bucket_policies: cfg.redacted_bucket_policies(),
            delta_extensions_default: crate::deltaglider::DEFAULT_DELTA_EXTENSIONS,
            // Logging
            log_level,
            backends: backends_info,
            default_backend: cfg.default_backend.clone(),
            // Admission chain (Phase 3b.2) — forwarded verbatim so the UI
            // can render an editor. Collapse the `[""]` sentinel on the
            // bucket-policy side is handled elsewhere; admission blocks
            // are operator-authored and round-trip without transformation.
            admission_blocks: cfg.admission_blocks.clone(),
            // IAM source-of-truth selector (Phase 3c.1). Included so the
            // UI can drive the `iam_mode: declarative` banner + toggle.
            iam_mode: cfg.iam_mode,
            env_overrides: crate::config::env_overrides::process_env_overrides(&cfg),
            config_file_writable,
            oauth_callback_url: crate::api::admin::external_auth::pinned_callback_uri(
                cfg.public_url.as_deref(),
            ),
            public_url: cfg.public_url.clone(),
            // Encryption status is now per-backend. Each `BackendInfoResponse`
            // in `backends` carries an `encryption: BackendEncryptionSummary`
            // non-secret summary. The former top-level `encryption_enabled`
            // boolean was removed in v0.9 alongside the per-backend
            // refactor — the UI drives the BackendsPanel and BucketsPanel
            // badges from the per-entry summaries instead.
        }),
    )
}
