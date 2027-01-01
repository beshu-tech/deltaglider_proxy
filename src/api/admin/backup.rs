// SPDX-License-Identifier: BUSL-1.1

//! Full-state export/import (backup & restore).
//!
//! ## Export shape
//!
//! The default `GET /_/api/admin/backup` returns a **zip** containing
//! the four artefacts needed to reconstitute an instance byte-for-byte:
//!
//!   * `manifest.json` — version, capture timestamp, source host,
//!     content summary. Cheap for scripts to sanity-check.
//!   * `config.yaml`   — canonical YAML config (secrets in backend /
//!     access sections are still redacted to `null` here; their real
//!     values live in `secrets.json`). Applying just this file is a
//!     no-op for secrets — the import path consumes both and merges.
//!   * `iam.json`      — users + groups + OAuth providers + mapping
//!     rules + external identities. Same shape as the legacy
//!     IAM-only JSON response (`?format=json`), for backwards compat
//!     with any script that was post-processing it.
//!   * `secrets.json`  — the things the operator would otherwise have
//!     to harvest from platform env vars by hand:
//!       - `bootstrap_password_hash`
//!       - `storage.access_key_id` / `storage.secret_access_key`
//!       - `oauth_client_secrets[provider_name]`
//!       - `iam_user_secrets[user_name]` (declarative `access.iam_users`)
//!
//! Operators commit the first two to git; `secrets.json` + any zip
//! that contains it is a keystore.
//!
//! The legacy `?format=json` query parameter still returns just the
//! IAM-only JSON for backwards compat with pre-Full-Backup scripts.
//!
//! ## Import shape
//!
//! `POST /_/api/admin/backup` sniffs `Content-Type`:
//!   - `application/zip`  → unpacks + applies parts according to
//!     `?mode=full|iam-only|config-only` (`full` is the default).
//!   - `application/json` → today's IAM-only flow (unchanged).

use crate::api::admin::extract::AdminQuery;
use crate::config_db::{ConfigDbError, Unattended, WriteActor};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{Cursor, Write};
use std::sync::Arc;

use crate::config::{BackendConfig, Config};

use super::config::password::BootstrapAuthority;
use super::config::PutBack;
use super::row_version::CheckedRow;
use super::users::{after_iam_write, rebuild_iam_index};
use super::{audit_log, trigger_config_sync, AdminError, AdminState};

#[derive(Serialize)]
struct ImportErrorBody {
    error: String,
    stage: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    context: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    upstream_status: Option<u16>,
    /// The confirmable rows of a refused restore, with the `/config/apply` names.
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    lists: Option<ConfirmLists>,
}

/// The rows a client confirms to resend a refused restore (same names as `/config/apply`).
#[derive(Debug, Serialize)]
struct ConfirmLists {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    encryption_downgrades: Vec<crate::config::EncryptionDowngrade>,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    storage: Option<crate::config::StorageRefusal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    open_access: Option<crate::config::OpenAccessChange>,
}

#[derive(Debug)]
pub struct BackupImportError {
    status: StatusCode,
    stage: String,
    context: Option<String>,
    detail: Option<String>,
    upstream_status: Option<u16>,
    /// Boxed: the error rides in `Result`s.
    lists: Option<Box<ConfirmLists>>,
}

impl std::fmt::Display for BackupImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} [{}{}]: {}",
            self.status,
            self.stage,
            self.context
                .as_ref()
                .map(|c| format!(" {c}"))
                .unwrap_or_default(),
            self.detail.as_deref().unwrap_or("(no detail)"),
        )
    }
}

impl std::error::Error for BackupImportError {}

/// Query params for `POST /_/api/admin/backup`.
#[derive(Deserialize, Default)]
pub struct ImportQuery {
    #[serde(default)]
    mode: ImportMode,
    /// `replace` (default: point-in-time) or `merge` (keep existing rows).
    #[serde(default)]
    iam: IamRestoreMode,
    /// `keep` (default) or `backup`: which bind settings (listen address, TLS, threads, sync bucket) apply.
    #[serde(default)]
    node_settings: NodeSettings,
    /// A backup before version 3: keep the memberships of external users that no restored rule gives.
    #[serde(default)]
    keep_external_memberships: bool,
}

/// Whose bind settings a config restore applies. A node keeps its own by default: the listen
/// address of a backup from another node can fail the next start with "Address already in use".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
enum NodeSettings {
    #[default]
    Keep,
    Backup,
}

/// Explicit restore scope for zip imports.
///
/// `full` remains the default and means "restore config + secrets + IAM,
/// including the bootstrap password hash" (adopted unless an env var pins
/// it). `preserve-bootstrap` is the prod-to-local/test path: restore
/// everything except the local admin password.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
enum ImportMode {
    #[default]
    Full,
    /// Restore config + secrets + IAM, but keep local bootstrap_password_hash.
    PreserveBootstrap,
    /// Restore IAM/OAuth only; leave config and secrets untouched.
    IamOnly,
    /// Restore config + secrets, not IAM; keep local bootstrap_password_hash.
    ConfigOnly,
}

impl ImportMode {
    fn restores_config(self) -> bool {
        matches!(
            self,
            ImportMode::Full | ImportMode::PreserveBootstrap | ImportMode::ConfigOnly
        )
    }

    fn restores_iam(self) -> bool {
        matches!(
            self,
            ImportMode::Full | ImportMode::PreserveBootstrap | ImportMode::IamOnly
        )
    }

    fn restores_bootstrap(self) -> bool {
        matches!(self, ImportMode::Full)
    }
}

impl BackupImportError {
    fn new(
        status: StatusCode,
        stage: impl Into<String>,
        context: impl Into<Option<String>>,
        detail: impl Into<Option<String>>,
    ) -> Self {
        Self {
            status,
            stage: stage.into(),
            context: context.into(),
            detail: detail.into().map(sanitize_error_detail),
            upstream_status: None,
            lists: None,
        }
    }

    fn with_upstream_status(mut self, upstream_status: StatusCode) -> Self {
        self.upstream_status = Some(upstream_status.as_u16());
        self
    }

    fn message(&self) -> String {
        match (&self.context, &self.detail) {
            (Some(context), Some(detail)) => format!("{}: {}: {}", self.stage, context, detail),
            (Some(context), None) => format!("{}: {}", self.stage, context),
            (None, Some(detail)) => format!("{}: {}", self.stage, detail),
            (None, None) => self.stage.clone(),
        }
    }
}

impl From<StatusCode> for BackupImportError {
    fn from(status: StatusCode) -> Self {
        Self::new(
            status,
            "backup_import",
            None,
            Some(
                status
                    .canonical_reason()
                    .unwrap_or("backup import failed")
                    .to_string(),
            ),
        )
    }
}

impl IntoResponse for BackupImportError {
    fn into_response(self) -> Response {
        let body = ImportErrorBody {
            error: self.message(),
            stage: self.stage,
            context: self.context,
            detail: self.detail,
            upstream_status: self.upstream_status,
            lists: self.lists.map(|l| *l),
        };
        (self.status, Json(body)).into_response()
    }
}

fn sanitize_error_detail(detail: impl AsRef<str>) -> String {
    detail
        .as_ref()
        .chars()
        .map(|c| {
            if c.is_control() && !c.is_whitespace() {
                ' '
            } else {
                c
            }
        })
        .take(1000)
        .collect::<String>()
        .trim()
        .to_string()
}

fn import_fail(
    status: StatusCode,
    stage: &'static str,
    context: impl Into<String>,
    detail: impl Into<String>,
) -> BackupImportError {
    let context = context.into();
    let detail = sanitize_error_detail(detail.into());
    tracing::warn!(
        stage,
        context = %context,
        status = status.as_u16(),
        detail = %detail,
        "backup import stage failed"
    );
    BackupImportError::new(status, stage, Some(context), Some(detail))
}

/// A failed IAM restore as the import's error. A refusal (4xx: a lockout,
/// a bootstrap-key collision) carries its reason, so the operator reads
/// why; a server error carries only the status text (its detail is
/// logged, as every scrubbed [`AdminError`] is).
fn restore_iam_failure(e: AdminError, context: &str) -> BackupImportError {
    // The only confirmable refusal of an IAM restore: it removes the last user while access is open.
    let lists = e.asks_open_access().then(|| {
        Box::new(ConfirmLists {
            encryption_downgrades: Vec::new(),
            storage: None,
            open_access: Some(crate::config::OpenAccessChange::users_removed()),
        })
    });
    let status = e.status_code();
    let detail = if status.is_client_error() {
        e.message().to_string()
    } else {
        status
            .canonical_reason()
            .unwrap_or("IAM backup import failed")
            .to_string()
    };
    let mut out = import_fail(status, "restore_iam", context, detail);
    out.lists = lists;
    out
}

/// Hex-encoded SHA-256 of a byte slice. Used in three places in this
/// module (manifest write on export, manifest verify on import) so
/// it lives at module scope instead of as a closure repeated at each
/// call site.
fn sha_hex(b: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(b);
    hex::encode(h.finalize())
}

pub use crate::config_db::restore::{
    BackupGroup, BackupUser, IamBackup, IamRestoreMode, ImportResult, RestoredParts,
};

/// Query params for `GET /_/api/admin/backup`.
#[derive(Deserialize)]
pub struct ExportQuery {
    /// `zip` (default) or `json`. Any other value returns 400.
    #[serde(default)]
    pub format: Option<String>,
}

/// Human-readable top-level description of what's in a backup zip.
/// Serialised as `manifest.json` inside the archive so scripts can
/// inspect a bundle without unzipping + parsing every part.
#[derive(Serialize)]
struct BackupManifest {
    /// Bumped when the zip layout changes in a breaking way.
    /// Readers should refuse unknown versions rather than silently
    /// mis-import. Version 1 = this layout (4 files: manifest.json,
    /// config.yaml, iam.json, secrets.json).
    version: u32,
    /// ISO-8601 UTC timestamp when the archive was produced.
    captured_at: String,
    /// Self-reported deltaglider_proxy version (from Cargo.toml).
    server_version: String,
    /// Top-level file listing + byte counts so an operator can sanity-
    /// check that `unzip -l` matches what they expect.
    files: Vec<ManifestEntry>,
}

#[derive(Serialize)]
struct ManifestEntry {
    name: String,
    bytes: usize,
    sha256: String,
}

/// Parses `secrets.json`; the single-backend fields of older backups are refused.
fn parse_backup_secrets(bytes: &[u8]) -> Result<BackupSecrets, String> {
    let doc: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|e| crate::config_db::restore::json_file_error("secrets.json", "", &e))?;
    for (old, new) in [
        ("storage", "storage_backends"),
        ("backend_encryption", "backend_encryption_named"),
    ] {
        if doc.get(old).is_some() {
            return Err(format!(
                "`{old}` was removed with `storage.backend`: move its value to \
                 `{new}.default`, and convert config.yaml with `deltaglider_proxy config lint`"
            ));
        }
    }
    serde_json::from_value(doc).map_err(|e| format!("malformed JSON: {e}"))
}

/// Plaintext secrets that the server intentionally redacts from
/// `config.yaml` / `iam.json` exports. Written to `secrets.json`
/// inside the zip so a zip-import can round-trip a fully-functional
/// instance with one file.
///
/// Treat the containing zip as a keystore: encrypt at rest, never
/// commit to a public repo, never ship over unencrypted channels.
#[derive(Serialize, Deserialize, Default)]
struct BackupSecrets {
    /// Bcrypt hash (same format as `DGP_BOOTSTRAP_PASSWORD_HASH`)
    /// when in bootstrap mode. `None` if the server can't self-report
    /// (e.g. the hash came from env and was never persisted to state).
    #[serde(skip_serializing_if = "Option::is_none")]
    bootstrap_password_hash: Option<String>,
    /// The operator-authored SigV4 bootstrap pair from
    /// `access.access_key_id` / `access.secret_access_key` in YAML.
    #[serde(skip_serializing_if = "Option::is_none")]
    access: Option<SecretsAccess>,
    /// S3 backend credentials, keyed by backend name (other backend types
    /// have no secrets to restore).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    storage_backends: BTreeMap<String, SecretsStorage>,
    /// Per-OAuth-provider client secret, keyed by provider `name`.
    /// The IAM JSON already carries these too, but we duplicate them
    /// here so the import flow can skip the IAM file (e.g. to re-seed
    /// secrets without replacing users / groups).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    oauth_client_secrets: std::collections::BTreeMap<String, String>,
    /// Event-destination secrets (`EventDestination::secrets_mut`: header
    /// values, bot tokens, URLs), by destination name and field. The
    /// backup's `config.yaml` masks them, so without them a cross-instance /
    /// DR restore — where the running instance has nothing to preserve from —
    /// would lose them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    event_destinations: BTreeMap<String, BTreeMap<String, String>>,
    /// Proxy AES keys per backend, keyed by backend name — D13. config.yaml
    /// has them redacted, so without these a DR restore leaves encrypted
    /// objects unreadable.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    backend_encryption_named: BTreeMap<String, SecretsEncryption>,
    /// Same, per bucket `encryption` override (issue #116), keyed by bucket
    /// name. Absent in older backups; older servers ignore it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    bucket_encryption: BTreeMap<String, SecretsEncryption>,
    /// Declarative IAM (`access.iam_users`): each user's secret access key,
    /// keyed by user name. config.yaml has them redacted, so without these a
    /// restore onto a fresh instance refuses the users. (iam.json already
    /// carries the same keys.)
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    iam_user_secrets: BTreeMap<String, String>,
}

#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
struct SecretsEncryption {
    /// `aes256-gcm-proxy` key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<String>,
    /// Decrypt-only key of any mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    legacy_key: Option<String>,
}

impl SecretsEncryption {
    fn harvest(e: &crate::config::BackendEncryptionConfig) -> Option<Self> {
        use crate::config::BackendEncryptionConfig as E;
        let (key, legacy_key) = match e {
            E::Aes256GcmProxy {
                key, legacy_key, ..
            } => (key.clone(), legacy_key.clone()),
            E::None { legacy_key, .. }
            | E::SseKms { legacy_key, .. }
            | E::SseS3 { legacy_key, .. } => (None, legacy_key.clone()),
        };
        let s = Self {
            key: literal(&key),
            legacy_key: literal(&legacy_key),
        };
        (s != Self::default()).then_some(s)
    }

    /// Fill only the slots the restored config leaves empty (redacted), and
    /// only where its mode has such a slot.
    fn hydrate(&self, e: &mut crate::config::BackendEncryptionConfig) {
        use crate::config::BackendEncryptionConfig as E;
        let legacy = match e {
            E::Aes256GcmProxy {
                key, legacy_key, ..
            } => {
                if key.is_none() {
                    key.clone_from(&self.key);
                }
                legacy_key
            }
            E::None { legacy_key, .. }
            | E::SseKms { legacy_key, .. }
            | E::SseS3 { legacy_key, .. } => legacy_key,
        };
        if legacy.is_none() {
            legacy.clone_from(&self.legacy_key);
        }
    }
}

#[derive(Serialize, Deserialize, Default)]
struct SecretsAccess {
    #[serde(skip_serializing_if = "Option::is_none")]
    access_key_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    secret_access_key: Option<String>,
}

#[derive(Serialize, Deserialize, Default)]
struct SecretsStorage {
    #[serde(skip_serializing_if = "Option::is_none")]
    access_key_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    secret_access_key: Option<String>,
}

/// Build the IamBackup struct from current DB state. Used by both
/// the JSON and zip export paths.
async fn build_iam_backup(state: &Arc<AdminState>) -> Result<IamBackup, AdminError> {
    let db = state
        .config_db
        .as_ref()
        .ok_or_else(AdminError::no_config_db)?;
    iam_backup_of(&*db.lock().await)
}

/// A user deleted by the reconcile that follows a restore: one that the
/// restore created counts as no creation, any other as a deletion.
fn count_reconcile_deletes(result: &mut ImportResult, deleted: &[String]) {
    for name in deleted {
        match result.created_user_names.iter().position(|n| n == name) {
            Some(i) => {
                result.created_user_names.swap_remove(i);
                result.users_created -= 1;
            }
            None => result.users_deleted += 1,
        }
    }
}

/// The IAM rows of `db` as a backup.
fn iam_backup_of(db: &crate::config_db::ConfigDb) -> Result<IamBackup, AdminError> {
    let users = db.load_users().inspect_err(|e| {
        tracing::error!("Failed to load users for backup: {}", e);
    })?;

    let groups = db.load_groups().inspect_err(|e| {
        tracing::error!("Failed to load groups for backup: {}", e);
    })?;

    // A missing part would make the backup (or a put-back) delete those rows.
    let auth_providers = db.load_auth_providers()?;
    let mapping_rules = db.load_group_mapping_rules()?;
    let external_identities = db.list_external_identities()?;
    let user_uids = db.uids_by_id("users")?;
    let group_uids = db.uids_by_id("groups")?;
    let provider_uids = db.uids_by_id("auth_providers")?;

    Ok(IamBackup {
        version: crate::config_db::restore::IAM_BACKUP_VERSION,
        users: users
            .into_iter()
            .map(|u| BackupUser {
                id: u.id,
                name: u.name,
                access_key_id: u.access_key_id,
                secret_access_key: u.secret_access_key,
                enabled: u.enabled,
                permissions: u.permissions,
                group_ids: u.group_ids,
                auth_source: u.auth_source,
                uid: user_uids.get(&u.id).cloned(),
            })
            .collect(),
        groups: groups
            .into_iter()
            .map(|g| BackupGroup {
                id: g.id,
                name: g.name,
                description: g.description,
                permissions: g.permissions,
                member_ids: g.member_ids,
                uid: group_uids.get(&g.id).cloned(),
            })
            .collect(),
        auth_providers,
        mapping_rules,
        external_identities,
        provider_uids,
        keep_external_memberships: false,
    })
}

/// Blank every IAM-database secret that equals a value the config file gives
/// to the environment (a frozen IAM user or OIDC provider secret), whatever
/// the name of its row: `iam.json` would hold that value. A secret changed
/// in the GUI after the load differs, and the backup keeps it.
fn without_frozen_secrets(cfg: &Config, iam: &mut IamBackup) {
    let frozen = &cfg.env_refs.frozen;
    let users = cfg
        .iam_users
        .iter()
        .filter(|c| frozen.holds_item("iam_users", &c.name, "secret_access_key"))
        .map(|c| c.secret_access_key.as_str());
    let providers = cfg
        .auth_providers
        .iter()
        .filter(|c| frozen.holds_item("auth_providers", &c.name, "client_secret"))
        .filter_map(|c| c.client_secret.as_deref());
    let from_env: std::collections::HashSet<&str> =
        users.chain(providers).filter(|v| !v.is_empty()).collect();
    for p in &mut iam.auth_providers {
        if p.client_secret
            .as_deref()
            .is_some_and(|v| from_env.contains(v))
        {
            p.client_secret = None;
        }
    }
    for u in &mut iam.users {
        if from_env.contains(u.secret_access_key.as_str()) {
            u.secret_access_key.clear();
        }
    }
}

/// GET /api/admin/backup[?format=zip|json]
///
/// Default is **zip** (contains config.yaml + iam.json +
/// secrets.json + manifest.json). Set `?format=json` for the legacy
/// IAM-only JSON body (kept for backwards compat with pre-v0.8.4
/// scripts; operators should migrate to zip).
pub async fn export_backup(
    State(state): State<Arc<AdminState>>,
    AdminQuery(q): AdminQuery<ExportQuery>,
    headers: axum::http::HeaderMap,
) -> Result<Response, AdminError> {
    let mut iam = build_iam_backup(&state).await?;
    without_frozen_secrets(&*state.config.read().await, &mut iam);

    let format = q.format.as_deref().unwrap_or("zip");
    // Both formats carry live secrets (user keys; zip adds backend creds), so
    // taking one is an auditable event like any change.
    if matches!(format, "json" | "zip") {
        audit_log("export_backup", "admin", format, &headers);
    }
    match format {
        "json" => Ok(Json(iam).into_response()),
        "zip" => export_zip(&state, &iam).await.map(|(body, filename)| {
            let mut resp = body.into_response();
            resp.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/zip"),
            );
            resp.headers_mut().insert(
                header::CONTENT_DISPOSITION,
                HeaderValue::from_str(&format!("attachment; filename=\"{}\"", filename))
                    .unwrap_or_else(|_| HeaderValue::from_static("attachment")),
            );
            resp
        }),
        _ => Err(AdminError::invalid(format!(
            "unknown backup format {format:?}"
        ))),
    }
}

/// Assemble the zip body + suggested filename (`dgp-backup-<version>-<utc>.zip`).
async fn export_zip(
    state: &Arc<AdminState>,
    iam: &IamBackup,
) -> Result<(Bytes, String), AdminError> {
    // We hold the read lock for the entire inspection of config so
    // a concurrent apply can't tear the YAML + secrets harvest apart.
    let cfg = state.config.read().await;

    // ── canonical YAML — FULLY redacted (X-ray HIGH #1 fix) ────────
    //    `to_canonical_yaml()` by itself only strips infra secrets
    //    (bootstrap hash + encryption key), NOT the SigV4/S3 creds —
    //    so the zip's config.yaml used to leak plaintext S3 access
    //    keys AND the legacy SigV4 bootstrap pair. The doc at the
    //    top of this module and the manifest UI both promise
    //    "config.yaml redacted" and "secrets.json is the keystore";
    //    we have to honour that so operators who git-commit the
    //    config.yaml entry (standard practice) don't silently leak
    //    credentials through a public repo.
    //
    //    The real secret values go into `secrets.json` below, so
    //    a zip-import can still round-trip functionality.
    let redacted = cfg.redact_all_secrets();
    let yaml = redacted.to_canonical_yaml().map_err(|e| {
        tracing::error!("Full-backup: YAML serialise failed: {}", e);
        AdminError::internal(e.to_string())
    })?;

    // ── secrets.json — harvest real plaintext values that YAML
    //    export would redact ────────────────────────────────────
    let secrets = {
        let mut s = harvest_config_secrets(&cfg).map_err(|e| {
            tracing::error!("Full-backup: config file view failed: {}", e);
            AdminError::internal(e.to_string())
        })?;
        harvest_iam_secrets(&cfg, iam, &mut s);
        s
    };

    // Done with config read lock — drop it before the (CPU-bound)
    // zip write so a concurrent apply doesn't block on us.
    drop(cfg);

    // ── Serialise all three parts ──────────────────────────────
    let iam_bytes = serde_json::to_vec_pretty(&iam).map_err(|e| {
        tracing::error!("Full-backup: iam.json serialise failed: {}", e);
        AdminError::internal(e.to_string())
    })?;
    let secrets_bytes = serde_json::to_vec_pretty(&secrets).map_err(|e| {
        tracing::error!("Full-backup: secrets.json serialise failed: {}", e);
        AdminError::internal(e.to_string())
    })?;
    let yaml_bytes = yaml.into_bytes();

    // ── Manifest (hashes + sizes of each file) ─────────────────
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let manifest = BackupManifest {
        version: 1,
        captured_at: now.clone(),
        server_version: env!("CARGO_PKG_VERSION").to_string(),
        files: vec![
            ManifestEntry {
                name: "config.yaml".into(),
                bytes: yaml_bytes.len(),
                sha256: sha_hex(&yaml_bytes),
            },
            ManifestEntry {
                name: "iam.json".into(),
                bytes: iam_bytes.len(),
                sha256: sha_hex(&iam_bytes),
            },
            ManifestEntry {
                name: "secrets.json".into(),
                bytes: secrets_bytes.len(),
                sha256: sha_hex(&secrets_bytes),
            },
        ],
    };
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).map_err(|e| {
        tracing::error!("Full-backup: manifest.json serialise failed: {}", e);
        AdminError::internal(e.to_string())
    })?;

    // ── Write zip (in-memory) ──────────────────────────────────
    let mut buf = Cursor::new(Vec::<u8>::with_capacity(
        manifest_bytes.len() + yaml_bytes.len() + iam_bytes.len() + secrets_bytes.len() + 2048,
    ));
    {
        let mut zw = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, bytes) in [
            ("manifest.json", manifest_bytes.as_slice()),
            ("config.yaml", yaml_bytes.as_slice()),
            ("iam.json", iam_bytes.as_slice()),
            ("secrets.json", secrets_bytes.as_slice()),
        ] {
            zw.start_file(name, opts).map_err(|e| {
                tracing::error!("Full-backup: zip start_file({}) failed: {}", name, e);
                AdminError::internal(e.to_string())
            })?;
            zw.write_all(bytes).map_err(|e| {
                tracing::error!("Full-backup: zip write({}) failed: {}", name, e);
                AdminError::internal(e.to_string())
            })?;
        }
        zw.finish().map_err(|e| {
            tracing::error!("Full-backup: zip finish failed: {}", e);
            AdminError::internal(e.to_string())
        })?;
    }
    let bytes = Bytes::from(buf.into_inner());
    let filename = format!(
        "dgp-backup-v{}-{}.zip",
        env!("CARGO_PKG_VERSION"),
        now.replace([':', '-'], "")
    );
    Ok((bytes, filename))
}

/// Sniff the Content-Type and route zip uploads to the full-backup
/// import path. Defaults to JSON if the header is missing so legacy
/// scripts keep working unchanged.
///
/// Wave 11.1 Full Backup: POST /_/api/admin/backup now accepts
///   * `application/zip` — zip produced by GET `?format=zip`
///     (or no format): unpacks manifest.json + config.yaml +
///     iam.json + secrets.json, applies them atomically (a failed phase
///     puts the earlier phases back).
///   * `application/json` (and all other content-types) — the
///     legacy IAM-only flow (same shape as v0.8.0).
pub async fn import_backup(
    State(state): State<Arc<AdminState>>,
    crate::api::admin::extract::PeerInfo(connect_info): crate::api::admin::extract::PeerInfo,
    AdminQuery(query): AdminQuery<ImportQuery>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<ImportResult>, BackupImportError> {
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/json")
        .split(';') // strip charset= etc.
        .next()
        .unwrap_or("application/json")
        .trim()
        .to_ascii_lowercase();

    if ct == "application/zip" || ct == "application/x-zip-compressed" {
        let client_ip = crate::rate_limiter::extract_client_ip_with_peer(
            &headers,
            connect_info.as_ref().map(|ci| ci.0.ip()),
        );
        let authority = BootstrapAuthority::of_request(&state, &headers, client_ip);
        return import_zip_full_backup(
            state,
            headers,
            body,
            (query.mode, query.iam, query.node_settings),
            query.keep_external_memberships,
            authority,
        )
        .await;
    }

    if query.mode == ImportMode::ConfigOnly {
        return Err(import_fail(
            StatusCode::BAD_REQUEST,
            "parse_legacy_json",
            "mode=config-only",
            "legacy JSON backups only contain IAM data; upload a zip backup for config restore",
        ));
    }

    // Legacy JSON body — deserialise then run the existing flow.
    let mut backup = crate::config_db::restore::parse_iam_backup(&body).map_err(|e| {
        tracing::warn!("import_backup: refused JSON body: {}", e);
        import_fail(
            StatusCode::BAD_REQUEST,
            "parse_legacy_json",
            "request body",
            e,
        )
    })?;
    backup.keep_external_memberships = query.keep_external_memberships;
    let mut result = import_backup_iam(state, headers, backup, query.iam, false)
        .await
        .map_err(|e| restore_iam_failure(e, "legacy JSON backup"))?;
    result.0.restored = RestoredParts {
        config: false,
        secrets: false,
        users: true,
    };
    Ok(result)
}

/// Per-entry cap for zip unpack. 8 MiB is generous for the three
/// config artefacts we ship (YAML + two JSONs); anything larger
/// almost certainly means a malicious or corrupted archive.
/// See x-ray MED #1 — unbounded `Vec::with_capacity(f.size())`
/// was an easy OOM vector for a single crafted entry.
const MAX_ENTRY_BYTES: u64 = 8 * 1024 * 1024;

/// Aggregate cap for a zip backup. A malicious archive can sit inside
/// the per-entry limit and still bloat us via N×7.99 MiB. 64 MiB is
/// well above any realistic backup we'd produce.
const MAX_BACKUP_TOTAL_BYTES: u64 = 64 * 1024 * 1024;

/// Cap on the number of entries we'll process in one archive — even
/// at sub-cap sizes, a zip of 100k tiny entries can chew CPU.
const MAX_BACKUP_ENTRIES: usize = 1024;

/// Hard cap on the request body for the admin import endpoint —
/// applied BEFORE we try to parse JSON or unpack the zip. Anything
/// larger than the zip cap is a request-shape bug or an attack.
pub const MAX_IMPORT_BODY_BYTES: usize = MAX_BACKUP_TOTAL_BYTES as usize;

/// Unpack a backup zip with strict caps on entry count, per-entry
/// uncompressed size, and aggregate uncompressed size. Pure-ish: no
/// I/O or shared state, just bytes-in → files-out (or a structured
/// error). Lives outside the handler so the cap policy is unit-
/// testable without a full TestServer + AdminState.
fn unzip_bounded(
    body: &[u8],
) -> Result<std::collections::HashMap<String, Vec<u8>>, BackupImportError> {
    let reader = Cursor::new(body);
    let mut archive = zip::ZipArchive::new(reader).map_err(|e| {
        import_fail(
            StatusCode::BAD_REQUEST,
            "parse_zip",
            "archive",
            format!("not a valid zip: {e}"),
        )
    })?;

    if archive.len() > MAX_BACKUP_ENTRIES {
        return Err(import_fail(
            StatusCode::BAD_REQUEST,
            "parse_zip",
            "archive",
            format!(
                "archive has {} entries (cap {MAX_BACKUP_ENTRIES}) — refusing",
                archive.len()
            ),
        ));
    }

    let mut files: std::collections::HashMap<String, Vec<u8>> = std::collections::HashMap::new();
    let mut total_bytes: u64 = 0;
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).map_err(|e| {
            import_fail(
                StatusCode::BAD_REQUEST,
                "parse_zip",
                format!("entry index {i}"),
                format!("zip entry unreadable: {e}"),
            )
        })?;
        let name = f
            .name()
            .map_err(|e| {
                import_fail(
                    StatusCode::BAD_REQUEST,
                    "parse_zip",
                    format!("entry index {i}"),
                    format!("zip entry name unreadable: {e}"),
                )
            })?
            .into_owned();

        // Zip-slip: reject any entry whose name traverses out of the
        // archive root. We don't write to disk — but a future caller
        // who lifts this helper into a writer-shaped flow shouldn't
        // get the trapdoor for free.
        if name.contains("..")
            || name.starts_with('/')
            || name.contains('\\')
            || name.contains('\0')
        {
            return Err(import_fail(
                StatusCode::BAD_REQUEST,
                "parse_zip",
                format!("entry {name}"),
                "zip-slip / unsafe entry name",
            ));
        }

        // `size()` is header-declared uncompressed length; clamp
        // capacity to foil a zip that lies about its size to force a
        // huge upfront allocation.
        let declared = f.size();
        if declared > MAX_ENTRY_BYTES {
            return Err(import_fail(
                StatusCode::BAD_REQUEST,
                "parse_zip",
                format!("entry {name}"),
                format!("declared size {declared} exceeds cap {MAX_ENTRY_BYTES}"),
            ));
        }
        let cap = std::cmp::min(declared, MAX_ENTRY_BYTES) as usize;
        let mut buf = Vec::with_capacity(cap);
        // Bounded read — a zip that underdeclares `size` (decompression
        // bomb) is cut off at the cap.
        let mut bounded = std::io::Read::take(&mut f, MAX_ENTRY_BYTES + 1);
        std::io::Read::read_to_end(&mut bounded, &mut buf).map_err(|e| {
            import_fail(
                StatusCode::BAD_REQUEST,
                "parse_zip",
                format!("entry {name}"),
                format!("read failed: {e}"),
            )
        })?;
        if buf.len() as u64 > MAX_ENTRY_BYTES {
            return Err(import_fail(
                StatusCode::BAD_REQUEST,
                "parse_zip",
                format!("entry {name}"),
                format!("decompressed size exceeded cap {MAX_ENTRY_BYTES}"),
            ));
        }
        total_bytes = total_bytes.saturating_add(buf.len() as u64);
        if total_bytes > MAX_BACKUP_TOTAL_BYTES {
            return Err(import_fail(
                StatusCode::BAD_REQUEST,
                "parse_zip",
                "archive",
                format!(
                    "aggregate decompressed size {total_bytes} exceeds cap {MAX_BACKUP_TOTAL_BYTES}"
                ),
            ));
        }
        files.insert(name, buf);
    }

    Ok(files)
}

/// Harvest the config secrets for `secrets.json` from the FILE view of the
/// config: a value that an environment variable supplies (for example
/// `DGP_SECRET_ACCESS_KEY` or `DGP_BOOTSTRAP_PASSWORD_HASH`) stays out of the
/// backup, so a restore never writes it into another instance's YAML file.
/// The restored instance takes such values from its own environment.
/// OAuth client secrets come from the IAM DB and are added by the caller.
/// A slot's value worth carrying in secrets.json: not empty, and not a
/// `${env:…}` ref. A ref travels as text in config.yaml; its
/// value belongs to the host's environment, never to a backup file.
fn literal(v: &Option<String>) -> Option<String> {
    v.clone()
        .filter(|s| !s.is_empty() && !crate::config::holds_env_ref(s))
}

fn harvest_config_secrets(
    runtime: &crate::config::Config,
) -> Result<BackupSecrets, crate::config::ConfigError> {
    // The file TEXT view: an env-sourced slot holds its `${env:…}` ref, the
    // same text config.yaml carries.
    let file = crate::maintenance::migrate::without_transient_routes(runtime)
        .file_view()?
        .with_file_text(crate::config::env_template::Escape::None);
    let cfg = &file;
    let mut s = BackupSecrets {
        bootstrap_password_hash: cfg.bootstrap_password_hash.clone(),
        access: None,
        storage_backends: Default::default(),
        oauth_client_secrets: Default::default(),
        event_destinations: Default::default(),
        iam_user_secrets: Default::default(),
        backend_encryption_named: Default::default(),
        bucket_encryption: Default::default(),
    };
    // Every encryption config (backends AND bucket overrides), through the
    // one visitor so a new site cannot be skipped.
    for (site, enc) in cfg.encryption_sites() {
        let Some(secrets) = SecretsEncryption::harvest(enc) else {
            continue;
        };
        match site {
            crate::config::EncryptionSite::Backend(name) => {
                s.backend_encryption_named.insert(name, secrets);
            }
            crate::config::EncryptionSite::Bucket(name) => {
                s.bucket_encryption.insert(name, secrets);
            }
        }
    }
    // Access-section bootstrap SigV4 pair.
    let (ak, sk) = (literal(&cfg.access_key_id), literal(&cfg.secret_access_key));
    if ak.is_some() || sk.is_some() {
        s.access = Some(SecretsAccess {
            access_key_id: ak,
            secret_access_key: sk,
        });
    }
    // Backend credentials (S3 only — filesystem backends have no secrets
    // to round-trip).
    for named in &cfg.backends {
        if let crate::config::BackendConfig::S3 {
            access_key_id,
            secret_access_key,
            ..
        } = &named.backend
        {
            let (ak, sk) = (literal(access_key_id), literal(secret_access_key));
            if ak.is_some() || sk.is_some() {
                s.storage_backends.insert(
                    named.name.to_string(),
                    SecretsStorage {
                        access_key_id: ak,
                        secret_access_key: sk,
                    },
                );
            }
        }
    }
    // Event-destination secrets — masked in config.yaml, so captured here
    // for a cross-instance restore. A `${env:…}` ref stays in config.yaml.
    for d in &cfg.event_delivery.destinations {
        let saved: BTreeMap<String, String> = d
            .secrets()
            .into_iter()
            .filter(|(_, v)| !v.is_empty() && !crate::config::holds_env_ref(v))
            .collect();
        if !saved.is_empty() {
            s.event_destinations.insert(d.name.clone(), saved);
        }
    }
    Ok(s)
}

/// Add the IAM secrets that config.yaml redacts to `s`.
///
/// OAuth client secrets come from the IAM DB, keyed by provider name (not
/// id), so a restore is robust across id reshuffles. Declarative users
/// (`access.iam_users`) get their secret keyed by user name: the YAML value
/// when it has one, else the DB's (a declarative apply with a blank secret
/// keeps the DB's key, so the DB can be its only home). A `${env:NAME}` ref
/// stays in config.yaml, so it needs no copy here.
fn harvest_iam_secrets(cfg: &Config, iam: &IamBackup, s: &mut BackupSecrets) {
    // A provider or user whose secret the frozen set holds keeps its DB copy
    // out of the backup, whatever the file says now.
    let frozen = &cfg.env_refs.frozen;
    for p in &iam.auth_providers {
        if frozen.holds_item("auth_providers", &p.name, "client_secret") {
            continue;
        }
        if let Some(cs) = &p.client_secret {
            s.oauth_client_secrets
                .insert(p.name.to_string(), cs.clone());
        }
    }
    // No env var sets an IAM user, so the running config is the file view.
    for u in &cfg
        .with_file_text(crate::config::env_template::Escape::None)
        .iam_users
    {
        if frozen.holds_item("iam_users", &u.name, "secret_access_key")
            || crate::config::holds_env_ref(&u.secret_access_key)
        {
            continue;
        }
        let secret = Some(u.secret_access_key.as_str())
            .filter(|v| !v.is_empty())
            .or_else(|| {
                iam.users
                    .iter()
                    .find(|d| d.name == u.name)
                    .map(|d| d.secret_access_key.as_str())
            });
        if let Some(sk) = secret.filter(|v| !v.is_empty()) {
            s.iam_user_secrets.insert(u.name.clone(), sk.to_string());
        }
    }
}

/// Write the harvested secrets onto `cfg` (the restore half).
fn hydrate_config_secrets(
    cfg: &mut crate::config::Config,
    secrets: &BackupSecrets,
    restore_bootstrap_hash: bool,
) {
    if restore_bootstrap_hash {
        if let Some(h) = &secrets.bootstrap_password_hash {
            cfg.bootstrap_password_hash = Some(h.clone());
        }
    }
    // A slot that the file gave to the environment keeps its reference (NEW-1);
    // it is judged by path, because the write pipeline's view holds a placeholder.
    let refs = cfg.env_refs.clone();
    let from_env = |label: &str| refs.template_at(label).is_some();
    if let Some(a) = &secrets.access {
        if let Some(ak) = a
            .access_key_id
            .as_ref()
            .filter(|_| !from_env("/access_key_id"))
        {
            cfg.access_key_id = Some(ak.clone());
        }
        if let Some(sk) = a
            .secret_access_key
            .as_ref()
            .filter(|_| !from_env("/secret_access_key"))
        {
            cfg.secret_access_key = Some(sk.clone());
        }
    }
    for named in &mut cfg.backends {
        let env_sourced = ["access_key_id", "secret_access_key"]
            .iter()
            .any(|field| from_env(&format!("/backends/[{}]/{field}", named.name)));
        if let Some(s) = secrets
            .storage_backends
            .get(named.name.as_str())
            .filter(|_| !env_sourced)
        {
            hydrate_s3_backend_credentials(&mut named.backend, s);
        }
    }
}

/// R2 of the restore: fill a slot only where the export
/// masked it (`None` or empty for a cleared field). A `${env:…}` ref or a
/// literal in config.yaml is the truth and stays.
fn fill_cleared(slot: &mut Option<String>, saved: &Option<String>) {
    if slot.as_deref().is_none_or(str::is_empty) {
        if let Some(v) = saved {
            *slot = Some(v.clone());
        }
    }
}

/// [`fill_cleared`] for an S3 backend's two credential slots.
fn fill_s3_backend_credentials(backend: &mut BackendConfig, secrets: &SecretsStorage) {
    if let BackendConfig::S3 {
        access_key_id,
        secret_access_key,
        ..
    } = backend
    {
        fill_cleared(access_key_id, &secrets.access_key_id);
        fill_cleared(secret_access_key, &secrets.secret_access_key);
    }
}

fn hydrate_s3_backend_credentials(backend: &mut BackendConfig, secrets: &SecretsStorage) {
    if let BackendConfig::S3 {
        access_key_id,
        secret_access_key,
        ..
    } = backend
    {
        if let Some(ak) = &secrets.access_key_id {
            *access_key_id = Some(ak.clone());
        }
        if let Some(sk) = &secrets.secret_access_key {
            *secret_access_key = Some(sk.clone());
        }
    }
}

fn hydrate_config_with_backup_secrets(cfg: &mut Config, secrets: &BackupSecrets) {
    // config.yaml here is the export text: a secret the export masked is
    // empty (or the sentinel), an env-sourced one is its `${env:…}` ref.
    // Only the masks are filled (the hydrate wrote backup
    // values over the refs).
    if let Some(a) = &secrets.access {
        fill_cleared(&mut cfg.access_key_id, &a.access_key_id);
        fill_cleared(&mut cfg.secret_access_key, &a.secret_access_key);
    }

    for named in &mut cfg.backends {
        if let Some(s) = secrets.storage_backends.get(named.name.as_str()) {
            fill_s3_backend_credentials(&mut named.backend, s);
        }
    }

    for (site, enc) in cfg.encryption_sites_mut() {
        let saved = match &site {
            crate::config::EncryptionSite::Backend(name) => {
                secrets.backend_encryption_named.get(name)
            }
            crate::config::EncryptionSite::Bucket(name) => secrets.bucket_encryption.get(name),
        };
        if let Some(e) = saved {
            e.hydrate(enc);
        }
    }

    // Declarative IAM: fill only the slots the redacted export left empty.
    for u in &mut cfg.iam_users {
        if u.secret_access_key.is_empty() {
            if let Some(sk) = secrets.iam_user_secrets.get(&u.name) {
                u.secret_access_key.clone_from(sk);
            }
        }
    }
    for p in &mut cfg.auth_providers {
        if p.client_secret.as_deref().unwrap_or("").is_empty() {
            if let Some(cs) = secrets.oauth_client_secrets.get(p.name.as_str()) {
                p.client_secret = Some(cs.clone());
            }
        }
    }

    // Event-destination secrets: fill the masks of config.yaml back, by
    // destination name and field. A ref or a value in config.yaml is the truth.
    let sentinel = crate::config::REDACTED_SENTINEL;
    for d in &mut cfg.event_delivery.destinations {
        let Some(saved) = secrets.event_destinations.get(&d.name) else {
            continue;
        };
        for (field, slot) in d.secrets_mut() {
            if slot == sentinel {
                if let Some(v) = saved.get(&field) {
                    slot.clone_from(v);
                }
            }
        }
    }
}

/// The hydrated YAML under an EMPTY environment: a unit test never reads the
/// runner's variables (source guard `test_modules_do_not_read_process_env`).
#[cfg(test)]
fn config_yaml_hydrated_for_restore(
    yaml_str: &str,
    secrets: Option<&BackupSecrets>,
    running: &crate::config::EnvRefs,
) -> Result<String, String> {
    hydrate_restore_doc(yaml_str, secrets, &|_| None, running).map(|(yaml, _)| yaml)
}

/// The backup's config.yaml with its secrets.json values put back, ready for
/// the apply pipeline, plus the `${env:NAME}` provenance it now carries.
///
/// The backup's text is judged like any admin document (S7): a reference in
/// it stands only where the running config (`running`) has the same one. A
/// hydrated value that a secret env var of this host already supplies (the
/// normal DR setup: the AES key comes from
/// `DGP_BACKEND_<NAME>_ENCRYPTION_KEY`) becomes a `${env:NAME}` template at
/// its field, so the file never holds the env's secret and the restore is
/// not refused. The returned provenance lets the apply pipeline resolve
/// exactly those references: each value is one the backup itself carried,
/// so no other env value becomes readable.
fn hydrate_restore_doc(
    yaml_str: &str,
    secrets: Option<&BackupSecrets>,
    env: crate::config::EnvLookup,
    running: &crate::config::EnvRefs,
) -> Result<(String, crate::config::EnvRefs), String> {
    let allowed = crate::config::admin_env_allowed;
    let (tree, added) =
        crate::config::env_template::admit_document(yaml_str, running, &allowed, env)
            .map_err(|e| format!("config.yaml: {e}"))?;
    let text = serde_yaml::to_string(&tree)
        .map_err(|e| format!("config.yaml could not be re-serialized: {e}"))?;
    let mut cfg =
        Config::from_yaml_str(&text).map_err(|e| format!("config.yaml cannot be read: {e}"))?;
    cfg.env_refs = running.clone();
    cfg.env_refs.merge(added);
    if let Some(secrets) = secrets {
        hydrate_config_with_backup_secrets(&mut cfg, secrets);
    }
    let flat = serde_yaml::to_value(&cfg)
        .map_err(|e| format!("config.yaml could not be re-serialized: {e}"))?;
    let mut restore = crate::config::EnvRefs::default();
    for (name, value) in crate::config::env_overrides::secret_env_values(&cfg, env) {
        if value.len() >= 4 && crate::config::tree_has_string(&flat, &value) {
            crate::config::env_template::record_secret_env_templates(
                &flat,
                &name,
                &value,
                &mut restore,
            );
            restore.insert(name, value);
        }
    }
    cfg.env_refs.merge(restore.clone());
    // The persist serializer, not the export one: export strips the AES keys
    // just hydrated (D13). It writes a template where the config has one and
    // escapes every other `$`, so apply's pass returns the hydrated values
    // unchanged (only those references expand).
    let yaml = cfg.to_canonical_yaml_for_persist_with(env).map_err(|e| {
        format!("config.yaml could not be written back after the secrets were put in: {e}")
    })?;
    Ok((yaml, restore))
}

/// The proxy version that made the backup (`manifest.json`), when it names one.
fn manifest_server_version(files: &std::collections::HashMap<String, Vec<u8>>) -> Option<String> {
    let manifest: serde_json::Value = serde_json::from_slice(files.get("manifest.json")?).ok()?;
    Some(manifest.get("server_version")?.as_str()?.to_string())
}

/// `error` with the two versions when the backup comes from another proxy version. Pure.
fn with_version_note(error: String, backup_version: Option<&str>, own_version: &str) -> String {
    match backup_version {
        Some(v) if v != own_version => format!(
            "{}. The backup was made by proxy version {v}; this proxy is version {own_version}.",
            error.trim_end_matches('.')
        ),
        _ => error,
    }
}

/// What a zip restore applied: a part counts only when the zip holds it and the mode writes it. Pure.
fn restored_parts(mode: ImportMode, parts: &BackupParts) -> RestoredParts {
    let config = mode.restores_config();
    RestoredParts {
        config: config && parts.yaml.as_deref().is_some_and(|y| !y.trim().is_empty()),
        secrets: config && parts.secrets.is_some(),
        users: mode.restores_iam() && parts.iam.is_some(),
    }
}

/// What a full/config-only restore does with the backup's bootstrap hash.
#[derive(Debug, PartialEq, Eq)]
enum BootstrapRestore {
    /// No hash in the backup, or the same hash: nothing to do.
    Keep,
    /// Adopt the backup's hash (the admin password of the source instance).
    /// Since S8 the hash no longer encrypts the config DB, so a different
    /// hash is safe to restore.
    Adopt(String),
    /// A `DGP_BOOTSTRAP_PASSWORD_HASH` env var sets the hash at every start,
    /// so the restored hash would be lost on restart: keep the running one
    /// (env wins, like every env-controlled field) and say so.
    EnvPinned(&'static str),
    /// The session did not log in with the bootstrap password, so it may not
    /// replace that password: keep the running hash and say so.
    NotAuthorised,
}

impl BootstrapRestore {
    /// The sentence for the import answer when the admin password changed or the backup's hash was kept.
    fn note(&self) -> Option<String> {
        match self {
            BootstrapRestore::Keep => None,
            BootstrapRestore::Adopt(_) => {
                Some("The admin password is now the password of the backup.".to_string())
            }
            BootstrapRestore::EnvPinned(var) => Some(format!(
                "The bootstrap password was kept: {var} sets it at every start."
            )),
            BootstrapRestore::NotAuthorised => Some(
                "The bootstrap password was kept: only a session that logged in with the \
                 bootstrap password may replace it, and this session did not. To restore the \
                 bootstrap password of the backup, import the backup again from a session \
                 that logged in with the bootstrap password."
                    .to_string(),
            ),
        }
    }
}

/// Pure restore decision for the bootstrap hash.
fn plan_bootstrap_restore(
    current: Option<&str>,
    backup: Option<&str>,
    env_pinned: Option<&'static str>,
    authorised: bool,
) -> BootstrapRestore {
    match backup {
        None => BootstrapRestore::Keep,
        Some(b) if Some(b) == current => BootstrapRestore::Keep,
        Some(_) if env_pinned.is_some() => BootstrapRestore::EnvPinned(env_pinned.unwrap()),
        Some(_) if !authorised => BootstrapRestore::NotAuthorised,
        Some(b) => BootstrapRestore::Adopt(b.to_string()),
    }
}

/// The IAM database before a restore, so a failed restore can put it back. Taken
/// only when the running config is GUI-mode (a declarative running config
/// reconciles the DB itself when it is put back), and before the config lock:
/// the restore takes no DB lock under the config lock (config OUTER, DB INNER).
struct IamSnapshot {
    /// The IAM mode this snapshot saw: the restore's write refuses when it changed.
    mode: crate::config_sections::IamMode,
    iam: Option<IamBackup>,
}

impl IamSnapshot {
    /// `Err` when the IAM database cannot be read: a restore with no way back does not start.
    async fn take(state: &Arc<AdminState>) -> Result<Self, AdminError> {
        let mode = state.config.read().await.iam_mode;
        let gui = matches!(mode, crate::config_sections::IamMode::Gui);
        let iam = if gui && state.config_db.is_some() {
            Some(build_iam_backup(state).await?)
        } else {
            None
        };
        Ok(Self { mode, iam })
    }
}

/// Pure: does a failed restore put the IAM database back? Yes when the IAM step
/// wrote it, or when the commit made a GUI config declarative (its reconcile
/// rewrote the DB, and a config put-back does not undo that). Decided from the
/// pair the restore committed, never from the live mode.
fn iam_rollback_needed(
    old: crate::config_sections::IamMode,
    new: crate::config_sections::IamMode,
    iam_written: bool,
) -> bool {
    use crate::config_sections::IamMode;
    iam_written || (old == IamMode::Gui && new == IamMode::Declarative)
}

/// Pure: the hash a failed restore puts back: the one its install replaced
/// (`installed` = (installed, replaced)), only while the live hash is still the
/// installed one.
fn password_put_back<'a>(installed: Option<&'a (String, String)>, live: &str) -> Option<&'a str> {
    installed
        .filter(|(hash, _)| hash == live)
        .map(|(_, replaced)| replaced.as_str())
}

/// Why the restore's config write did not commit.
enum RestoreFailure {
    /// Nothing live changed.
    Before(BackupImportError),
    /// The commit happened and its file write failed; the config is live again
    /// unless `still_live` says the put-back failed too. The rest of the
    /// rollback is the caller's.
    PersistFailed {
        error: BackupImportError,
        old: crate::config_sections::IamMode,
        new: crate::config_sections::IamMode,
        still_live: Option<Box<crate::api::admin::config::StillLive>>,
    },
}

/// What a rollback after the commit does with the config.
enum ConfigBack {
    /// No config write happened (the zip held neither config.yaml nor secrets.json).
    Untouched,
    /// The commit's own file write failed: the config is already back. The IAM
    /// modes of the commit decide the IAM rollback.
    AlreadyBack {
        old: crate::config_sections::IamMode,
        new: crate::config_sections::IamMode,
    },
    /// Put the committed restore back (only while it is still live).
    PutBack(Box<crate::api::admin::config::RestoreCommitted>),
    /// The commit's file write and its put-back failed: the restored config
    /// (IAM mode `mode`) stays live in memory.
    StillLive {
        mode: crate::config_sections::IamMode,
        kept: Box<crate::api::admin::config::StillLive>,
    },
}

/// The re-encrypt jobs queued for `conversions`, one sentence each. Pure.
fn job_sentences(conversions: &[crate::api::admin::config::ConversionStarted]) -> Vec<String> {
    conversions
        .iter()
        .filter_map(|c| {
            c.job
                .as_ref()
                .ok()
                .map(|id| format!("a re-encrypt job (job {id}) runs for bucket '{}'", c.bucket))
        })
        .collect()
}

/// The `warnings` of a successful restore's answer: its jobs, then every warning. Pure.
fn restored_warnings(
    conversions: &[crate::api::admin::config::ConversionStarted],
    warnings: Vec<String>,
) -> Vec<String> {
    let mut out = job_sentences(conversions);
    out.extend(warnings);
    out
}

/// What runs for the conversions of a restored config that stays live. Pure.
fn kept_job_sentences(
    conversions: &[crate::api::admin::config::ConversionStarted],
    warnings: &[String],
) -> Vec<String> {
    let mut out = job_sentences(conversions);
    out.extend(
        warnings
            .iter()
            .filter(|w| w.contains("re-encrypt job"))
            .cloned(),
    );
    out
}

/// Undo what a restore changed after its config write committed, and say what
/// happened in `e`'s detail. Best effort: every step runs.
async fn roll_back_after_commit(
    state: &Arc<AdminState>,
    headers: &HeaderMap,
    authority: Option<&BootstrapAuthority>,
    mut e: BackupImportError,
    config: ConfigBack,
    snapshot: IamSnapshot,
    installed: Option<(String, String)>,
) -> BackupImportError {
    let was = e
        .detail
        .clone()
        .unwrap_or_else(|| "restore failed".to_string());
    let iam_written = e.stage == "restore_iam";
    let mut problems: Vec<String> = Vec::new();
    let (old_mode, new_mode) = match config {
        ConfigBack::Untouched => (snapshot.mode, snapshot.mode),
        ConfigBack::AlreadyBack { old, new } => (old, new),
        ConfigBack::PutBack(mut c) => {
            let modes = (c.old.iam_mode, c.new_iam_mode);
            match crate::api::admin::config::put_back_config(
                state,
                headers,
                c.old.clone(),
                &c.version_after,
                &c.opened_by,
                &c.conversions,
            )
            .await
            {
                PutBack::Restored { file: Ok(()) } => {}
                PutBack::Restored { file: Err(f) } => problems.push(f),
                PutBack::Kept(why) => {
                    // The config that opened the conversion windows stays live: queue their jobs.
                    crate::api::admin::config::finish_applied(
                        state,
                        headers,
                        true,
                        &mut c.conversions,
                        &mut c.warnings,
                    )
                    .await;
                    problems.push(why);
                    problems.extend(kept_job_sentences(&c.conversions, &c.warnings));
                }
            }
            modes
        }
        ConfigBack::StillLive { mode, mut kept } => {
            let mut warnings = Vec::new();
            crate::api::admin::config::finish_applied(
                state,
                headers,
                true,
                &mut kept.conversions,
                &mut warnings,
            )
            .await;
            problems.push(format!(
                "the configuration was not put back, because the put-back failed ({}): the \
                 restored configuration stays live until the next restart, and the config file \
                 keeps the configuration from before the restore",
                kept.why
            ));
            problems.extend(kept_job_sentences(&kept.conversions, &warnings));
            // The IAM database follows the config that stays live.
            (mode, mode)
        }
    };
    let live = state.password_hash.read().clone();
    if let Some(replaced) = password_put_back(installed.as_ref(), &live) {
        // A hash was installed only with the authority.
        match authority {
            Some(authority) => {
                if let Err(err) = super::config::password::install_bootstrap_hash(
                    state, replaced, headers, authority,
                )
                .await
                {
                    problems.push(format!("admin password not restored: {err}"));
                }
            }
            None => problems.push("admin password not restored: no authority".into()),
        }
    }
    if let Some(iam) = snapshot
        .iam
        .filter(|_| iam_rollback_needed(old_mode, new_mode, iam_written))
    {
        if let Err(err) = import_backup_iam(
            state.clone(),
            headers.clone(),
            iam,
            IamRestoreMode::Replace,
            true,
        )
        .await
        {
            problems.push(format!("IAM DB not restored: {err}"));
        }
    }
    let detail = if problems.is_empty() {
        audit_log("restore_rollback", "admin", "full backup", headers);
        format!(
            "{was}; the restore was rolled back: the config, the admin password and the IAM \
             database are as they were before it"
        )
    } else {
        let rb = problems.join("; ");
        tracing::error!("Full-backup import: rollback incomplete: {rb}");
        format!("{was}; the rollback of the earlier phases is incomplete: {rb}")
    };
    e.detail = Some(sanitize_error_detail(detail));
    e
}

/// Unpack a Full Backup zip and apply all four parts atomically.
///
/// Two-phase flow (x-ray MED #3: validate first, side-effect second):
///   Phase A — unpack + parse every part + verify manifest sha256
///             ([`verify_manifest`], [`parse_backup_parts`]), and check
///             that a config DB exists when OAuth secrets need one. No
///             state change. Any failure returns before we've touched the
///             DB or config.
///   Phase B — apply in order: config.yaml ([`apply_backup_config`]),
///             then secrets.json ([`apply_backup_secrets`]: storage
///             creds + bootstrap hash), then iam.json
///             ([`apply_backup_iam`], one DB transaction). Secrets land
///             before IAM so the post-IAM S3-sync push uses the restored
///             storage creds. When any of the three fails, a
///             [`RestoreSnapshot`] taken before Phase B puts the config
///             (memory and file), the admin password and, if needed, the
///             IAM DB back (H14c).
///   Phase B.4 — the OAuth client secrets
///             ([`apply_oauth_client_secrets`]), which cannot fail.
async fn import_zip_full_backup(
    state: Arc<AdminState>,
    headers: HeaderMap,
    body: Bytes,
    (mode, iam_mode, node_settings): (ImportMode, IamRestoreMode, NodeSettings),
    keep_external_memberships: bool,
    authority: Option<BootstrapAuthority>,
) -> Result<Json<ImportResult>, BackupImportError> {
    tracing::info!(
        bytes = body.len(),
        mode = ?mode,
        "Full-backup import: starting zip restore"
    );
    // ── Phase A.1: unpack, bounded per-entry / aggregate / count
    let files = unzip_bounded(body.as_ref())?;
    tracing::info!(
        entries = files.len(),
        has_manifest = files.contains_key("manifest.json"),
        has_config = files.contains_key("config.yaml"),
        has_secrets = files.contains_key("secrets.json"),
        has_iam = files.contains_key("iam.json"),
        "Full-backup import: zip unpacked"
    );
    verify_manifest(&files)?;
    let backup_version = manifest_server_version(&files);
    let mut parts = parse_backup_parts(&files)?;
    if let Some(iam) = parts.iam.as_mut() {
        iam.keep_external_memberships = keep_external_memberships;
    }
    let restored = restored_parts(mode, &parts);
    // A config restore must be saved to the file, or it reverts at the
    // next restart: refuse it up front, before anything changes.
    if mode.restores_config() {
        let path = crate::api::admin::config::active_config_path(&state);
        if !crate::config::config_file_writable(std::path::Path::new(&path)) {
            return Err(import_fail(
                StatusCode::CONFLICT,
                "config_file_read_only",
                "config.yaml",
                "the config file is read-only, so a restore that includes the \
                 config cannot be saved and nothing is restored. Make the file writable, \
                 or restore only users and groups (mode=iam-only).",
            ));
        }
    }
    let oauth_secrets = mode.restores_config()
        && parts
            .secrets
            .as_ref()
            .is_some_and(|s| !s.oauth_client_secrets.is_empty());
    if oauth_secrets && state.config_db.is_none() {
        let e = AdminError::no_config_db();
        return Err(import_fail(
            e.status_code(),
            "apply_secrets",
            "secrets.json",
            e.message(),
        ));
    }

    if !mode.restores_config() {
        // IAM only: no config write, nothing to judge, nothing to roll back.
        tracing::info!("Full-backup import: skipping config.yaml and secrets.json (IAM-only)");
        let mut result = apply_backup_iam(&state, &headers, mode, parts.iam, iam_mode).await?;
        result.0.restored = restored;
        audit_log(
            "import_full_backup",
            "admin",
            &format!("zip applied ({mode:?})"),
            &headers,
        );
        return Ok(result);
    }
    let snapshot = IamSnapshot::take(&state).await.map_err(|e| {
        tracing::error!("Full-backup import: no rollback snapshot: {}", e.message());
        import_fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "snapshot",
            "IAM database",
            "the IAM database cannot be read, so the restore cannot be undone; nothing changed",
        )
    })?;
    // Phase B.1: config.yaml and secrets.json, ONE judged write.
    let mut hash_plan = BootstrapRestore::Keep;
    let writes_users = mode.restores_iam() && parts.iam.is_some();
    let committed = match restore_config(
        &state,
        &headers,
        (mode, writes_users),
        node_settings,
        parts.yaml,
        parts.secrets.as_ref(),
        authority.as_ref(),
        snapshot.mode,
        &mut hash_plan,
        backup_version.as_deref(),
    )
    .await
    {
        Ok(c) => c,
        Err(RestoreFailure::Before(e)) => return Err(e),
        Err(RestoreFailure::PersistFailed {
            error,
            old,
            new,
            still_live,
        }) => {
            let config = match still_live {
                None => ConfigBack::AlreadyBack { old, new },
                Some(kept) => ConfigBack::StillLive { mode: new, kept },
            };
            return Err(roll_back_after_commit(
                &state,
                &headers,
                authority.as_ref(),
                error,
                config,
                snapshot,
                None,
            )
            .await);
        }
    };
    // Phases B.2 (the admin password) and B.3 (iam.json), after the config guard is dropped.
    let mut installed = None;
    let applied: Result<Json<ImportResult>, BackupImportError> = async {
        crate::config::test_seams::restore_iam_barrier().await;
        let note = install_restored_hash(
            &state,
            &headers,
            &hash_plan,
            authority.as_ref(),
            &mut installed,
        )
        .await?;
        let mut result = apply_backup_iam(&state, &headers, mode, parts.iam, iam_mode).await?;
        result.0.bootstrap_password = note;
        result.0.restored = restored;
        Ok(result)
    }
    .await;
    let mut iam_result = match applied {
        Ok(r) => r,
        Err(e) => {
            let config = match committed {
                Some(c) => ConfigBack::PutBack(Box::new(c)),
                None => ConfigBack::Untouched,
            };
            return Err(roll_back_after_commit(
                &state,
                &headers,
                authority.as_ref(),
                e,
                config,
                snapshot,
                installed,
            )
            .await);
        }
    };
    if let Some(secrets) = parts.secrets.as_ref() {
        apply_oauth_client_secrets(&state, secrets).await;
    }
    // The restore is final: the job rows learn its rules, and its conversions get their jobs.
    if let Some(mut c) = committed {
        crate::api::admin::config::finish_applied(
            &state,
            &headers,
            true,
            &mut c.conversions,
            &mut c.warnings,
        )
        .await;
        for w in &c.warnings {
            tracing::info!("Full-backup import: {w}");
        }
        iam_result.0.warnings = restored_warnings(&c.conversions, c.warnings);
        iam_result.0.node_settings = c.kept_node_settings;
    }

    audit_log(
        "import_full_backup",
        "admin",
        &format!("zip applied ({mode:?})"),
        &headers,
    );

    Ok(iam_result)
}

/// Phase A.2 + A.3 of [`import_zip_full_backup`]: the manifest is present,
/// of a known version, and every file it lists is in the zip with the
/// listed sha256. Pure.
fn verify_manifest(
    files: &std::collections::HashMap<String, Vec<u8>>,
) -> Result<(), BackupImportError> {
    // ── Phase A.2: manifest is required (LOW #1) ───────────────
    let m_bytes = files.get("manifest.json").ok_or_else(|| {
        import_fail(
            StatusCode::BAD_REQUEST,
            "parse_manifest",
            "manifest.json",
            "required file is missing",
        )
    })?;
    let manifest: serde_json::Value = serde_json::from_slice(m_bytes).map_err(|e| {
        import_fail(
            StatusCode::BAD_REQUEST,
            "parse_manifest",
            "manifest.json",
            crate::config_db::restore::json_file_error("manifest.json", "", &e),
        )
    })?;
    let ver = manifest
        .get("version")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    if ver != 1 {
        return Err(import_fail(
            StatusCode::BAD_REQUEST,
            "parse_manifest",
            "manifest.json",
            format!("unsupported manifest version {ver}"),
        ));
    }
    tracing::info!(
        version = ver,
        manifest_entries = manifest
            .get("files")
            .and_then(|v| v.as_array())
            .map_or(0, Vec::len),
        "Full-backup import: manifest parsed"
    );

    // ── Phase A.3: verify manifest sha256 entries (LOW #2) ─────
    //    For each entry the manifest claims, recompute sha256 on
    //    the unpacked bytes and refuse mismatches. Missing files
    //    listed in the manifest are a corruption signal — fail.
    //    Files present in the zip but not listed in the manifest
    //    are ignored (forward-compat: older servers shouldn't
    //    choke on newer zips adding non-sensitive metadata).
    if let Some(entries) = manifest.get("files").and_then(|v| v.as_array()) {
        for entry in entries {
            let name = entry.get("name").and_then(|v| v.as_str()).ok_or_else(|| {
                import_fail(
                    StatusCode::BAD_REQUEST,
                    "verify_manifest",
                    "manifest entry",
                    "entry missing name",
                )
            })?;
            let expected_sha = entry
                .get("sha256")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    import_fail(
                        StatusCode::BAD_REQUEST,
                        "verify_manifest",
                        format!("manifest entry {name}"),
                        "entry missing sha256",
                    )
                })?;
            let bytes = files.get(name).ok_or_else(|| {
                import_fail(
                    StatusCode::BAD_REQUEST,
                    "verify_manifest",
                    format!("manifest entry {name}"),
                    "manifest lists file but zip has no such entry",
                )
            })?;
            let actual_sha = sha_hex(bytes);
            if actual_sha != expected_sha {
                return Err(import_fail(
                    StatusCode::BAD_REQUEST,
                    "verify_manifest",
                    format!("manifest entry {name}"),
                    format!("sha256 mismatch (expected {expected_sha}, got {actual_sha})"),
                ));
            }
        }
    }
    tracing::info!("Full-backup import: manifest hashes verified");
    Ok(())
}

/// The parts of a backup zip, parsed (Phase A.4 of [`import_zip_full_backup`]).
struct BackupParts {
    yaml: Option<String>,
    secrets: Option<BackupSecrets>,
    iam: Option<IamBackup>,
}

/// Phase A.4 of [`import_zip_full_backup`]. Pure.
fn parse_backup_parts(
    files: &std::collections::HashMap<String, Vec<u8>>,
) -> Result<BackupParts, BackupImportError> {
    // ── Phase A.4: pre-parse every part (MED #3) ───────────────
    //    Build owned typed values for everything that might be
    //    applied, so Phase B only hits side-effect paths once the
    //    archive is fully understood. A malformed iam.json used to
    //    surface AFTER config + secrets had been applied, leaving
    //    the server in a partially-restored state.
    let yaml_str: Option<String> = if let Some(yaml_bytes) = files.get("config.yaml") {
        let s = std::str::from_utf8(yaml_bytes)
            .map_err(|_| {
                import_fail(
                    StatusCode::BAD_REQUEST,
                    "parse_config_yaml",
                    "config.yaml",
                    "file is not UTF-8",
                )
            })?
            .to_string();
        // Actual YAML shape is validated by apply_config_doc itself
        // (validate → apply → persist). Empty-string means "no-op".
        Some(s)
    } else {
        None
    };
    let secrets: Option<BackupSecrets> = if let Some(sec_bytes) = files.get("secrets.json") {
        Some(parse_backup_secrets(sec_bytes).map_err(|e| {
            import_fail(StatusCode::BAD_REQUEST, "parse_secrets", "secrets.json", e)
        })?)
    } else {
        None
    };
    let iam_backup: Option<IamBackup> = if let Some(iam_bytes) = files.get("iam.json") {
        Some(
            crate::config_db::restore::parse_iam_backup(iam_bytes)
                .map_err(|e| import_fail(StatusCode::BAD_REQUEST, "parse_iam", "iam.json", e))?,
        )
    } else {
        None
    };
    tracing::info!(
        has_config = yaml_str.as_ref().is_some_and(|s| !s.trim().is_empty()),
        has_secrets = secrets.is_some(),
        users = iam_backup.as_ref().map_or(0, |b| b.users.len()),
        groups = iam_backup.as_ref().map_or(0, |b| b.groups.len()),
        auth_providers = iam_backup.as_ref().map_or(0, |b| b.auth_providers.len()),
        mapping_rules = iam_backup.as_ref().map_or(0, |b| b.mapping_rules.len()),
        external_identities = iam_backup
            .as_ref()
            .map_or(0, |b| b.external_identities.len()),
        "Full-backup import: backup parts parsed"
    );
    Ok(BackupParts {
        yaml: yaml_str,
        secrets,
        iam: iam_backup,
    })
}

/// Phase B.1 of [`import_zip_full_backup`]: config.yaml and secrets.json as ONE
/// config write ([`crate::api::admin::config::run_restore`]), judged as one
/// transition. `Ok(None)`: the zip holds neither part, nothing is written.
#[allow(clippy::too_many_arguments)]
async fn restore_config(
    state: &Arc<AdminState>,
    headers: &HeaderMap,
    (mode, writes_users): (ImportMode, bool),
    node_settings: NodeSettings,
    yaml: Option<String>,
    secrets: Option<&BackupSecrets>,
    authority: Option<&BootstrapAuthority>,
    iam_mode_seen: crate::config_sections::IamMode,
    hash_plan: &mut BootstrapRestore,
    backup_version: Option<&str>,
) -> Result<Option<crate::api::admin::config::RestoreCommitted>, RestoreFailure> {
    use crate::api::admin::config::{RestoreDocument, RestoreWrite, RestoreWriteError};
    // Exporters always emit at least `storage:`; an empty file is a deliberate-empty zip.
    let yaml = yaml.filter(|y| !y.trim().is_empty());
    if yaml.is_none() && secrets.is_none() {
        return Ok(None);
    }
    // Taken first: a `&dyn Fn` held across an await is not `Send`.
    let running = state.config.read().await.env_refs.clone();
    let hydrated = match &yaml {
        Some(y) => Some(
            hydrate_restore_doc(y, secrets, &crate::config::process_env, &running).map_err(
                |e| {
                    RestoreFailure::Before(import_fail(
                        StatusCode::BAD_REQUEST,
                        "parse_config_yaml",
                        "config.yaml",
                        with_version_note(e, backup_version, env!("CARGO_PKG_VERSION")),
                    ))
                },
            )?,
        ),
        None => None,
    };
    let doc = match &hydrated {
        Some((text, extra)) => {
            let mut known = running.clone();
            known.merge(extra.clone());
            let (incoming, warnings) =
                crate::api::admin::config::parse_restore_document(text, &known).map_err(|e| {
                    RestoreFailure::Before(
                        import_fail(
                            StatusCode::BAD_REQUEST,
                            "apply_config_yaml",
                            "config.yaml",
                            e,
                        )
                        .with_upstream_status(StatusCode::BAD_REQUEST),
                    )
                })?;
            tracing::info!(
                bytes = text.len(),
                "Full-backup import: applying config.yaml"
            );
            Some(RestoreDocument {
                yaml: text,
                incoming,
                warnings,
                extra_env: extra,
            })
        }
        None => None,
    };
    if let Some(secrets) = secrets {
        tracing::info!(
            bootstrap_hash = bootstrap_hash_log(mode, secrets),
            has_access = secrets.access.is_some(),
            named_storage_backends = secrets.storage_backends.len(),
            oauth_client_secret_count = secrets.oauth_client_secrets.len(),
            "Full-backup import: applying secrets.json"
        );
    }
    let bootstrap = mode.restores_bootstrap().then_some(authority);
    let edit =
        secrets.map(|secrets| |cfg: &mut Config| secrets_edit(cfg, secrets, bootstrap, hash_plan));
    let has_doc = doc.is_some();
    let write = RestoreWrite {
        headers,
        doc,
        env_refs_seen: &running,
        iam_mode_seen,
        keep_node_settings: node_settings == NodeSettings::Keep,
        writes_users,
    };
    match crate::api::admin::config::run_restore(state, write, edit).await {
        Ok(c) => {
            tracing::info!("Full-backup import: config.yaml and secrets.json applied");
            Ok(Some(c))
        }
        Err(RestoreWriteError::Refused(r)) => {
            Err(RestoreFailure::Before(refused_restore(r, has_doc)))
        }
        Err(RestoreWriteError::PersistFailed {
            error,
            old_iam_mode,
            new_iam_mode,
            still_live,
        }) => {
            tracing::error!("Full-backup import: persist of the restored config failed: {error}");
            let then = if still_live.is_some() {
                "so the restored configuration was not saved"
            } else {
                "so the restored configuration was not kept"
            };
            Err(RestoreFailure::PersistFailed {
                error: import_fail(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "apply_config_yaml",
                    "config.yaml",
                    format!("{error}, {then}"),
                ),
                old: old_iam_mode,
                new: new_iam_mode,
                still_live,
            })
        }
    }
}

/// The secrets.json step of a restore, over the config.yaml result: the bootstrap
/// decision (`bootstrap` = the session's authority, when the mode restores the hash),
/// then the credentials (an env-sourced slot keeps its reference).
fn secrets_edit(
    cfg: &mut Config,
    secrets: &BackupSecrets,
    bootstrap: Option<Option<&BootstrapAuthority>>,
    hash_plan: &mut BootstrapRestore,
) {
    if let Some(authority) = bootstrap {
        *hash_plan = plan_bootstrap_restore(
            cfg.bootstrap_password_hash.as_deref(),
            secrets.bootstrap_password_hash.as_deref(),
            cfg.tuning.bootstrap_hash_env,
            authority.is_some(),
        );
    }
    hydrate_config_secrets(cfg, secrets, false);
}

/// The import error of a refused restore write, with the rows a client confirms
/// (texts already env-scrubbed by the write).
fn refused_restore(
    r: crate::api::admin::config::RestoreRefusal,
    has_doc: bool,
) -> BackupImportError {
    use crate::api::admin::config::RestoreStep;
    let secrets_step = matches!(r.step, RestoreStep::Secrets)
        || (matches!(r.step, RestoreStep::Commit) && !has_doc);
    let (stage, context) = if secrets_step {
        ("apply_secrets", "secrets.json")
    } else {
        ("apply_config_yaml", "config.yaml")
    };
    let lists =
        (!r.downgrades.is_empty() || r.storage.is_some() || r.open_access.is_some()).then(|| {
            Box::new(ConfirmLists {
                encryption_downgrades: r.downgrades,
                storage: r.storage,
                open_access: r.open_access.map(|c| *c),
            })
        });
    let mut e = import_fail(r.status, stage, context, r.error);
    if !secrets_step {
        e = e.with_upstream_status(r.status);
    }
    e.lists = lists;
    e
}

/// Pure: what the restore does with the bootstrap hash of `secrets.json`, for the log.
fn bootstrap_hash_log(mode: ImportMode, secrets: &BackupSecrets) -> &'static str {
    match (
        secrets.bootstrap_password_hash.is_some(),
        mode.restores_bootstrap(),
    ) {
        (false, _) => "none in the backup",
        (true, true) => "in the backup, adopted when it differs",
        (true, false) => "in the backup, not restored: this mode keeps the local admin password",
    }
}

/// Phase B.2 of [`import_zip_full_backup`]: install the admin password of the
/// backup (`hash_plan`, decided inside the config write), after the config guard
/// is dropped (`install_bootstrap_hash` takes it). `installed` gets (installed,
/// replaced) for a rollback.
async fn install_restored_hash(
    state: &Arc<AdminState>,
    headers: &HeaderMap,
    hash_plan: &BootstrapRestore,
    authority: Option<&BootstrapAuthority>,
    installed: &mut Option<(String, String)>,
) -> Result<Option<String>, BackupImportError> {
    if let BootstrapRestore::EnvPinned(var) = hash_plan {
        tracing::warn!(
            "Full-backup import: {var} is set, so the admin password of the backup is not \
             restored (the env var sets it at every start)"
        );
    }
    if let (BootstrapRestore::Adopt(hash), Some(authority)) = (hash_plan, authority) {
        match super::config::password::install_bootstrap_hash(state, hash, headers, authority).await
        {
            Ok((replaced, _)) => *installed = Some((hash.clone(), replaced)),
            Err(e) => {
                tracing::error!("Full-backup import: bootstrap hash not restored: {e}");
                return Err(import_fail(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "apply_secrets",
                    "secrets.json",
                    format!("config restored, but the admin password could not be written: {e}"),
                ));
            }
        }
        super::audit_log("restore_bootstrap_password", "admin", "bootstrap", headers);
    }
    Ok(hash_plan.note())
}

/// Phase B.3 of [`import_zip_full_backup`]: apply iam.json.
async fn apply_backup_iam(
    state: &Arc<AdminState>,
    headers: &HeaderMap,
    mode: ImportMode,
    iam_backup: Option<IamBackup>,
    iam_mode: IamRestoreMode,
) -> Result<Json<ImportResult>, BackupImportError> {
    // ── Phase B.3: apply iam.json (same flow as legacy JSON import) ──
    let iam_result = if mode.restores_iam() {
        if let Some(backup) = iam_backup {
            tracing::info!(
                users = backup.users.len(),
                groups = backup.groups.len(),
                auth_providers = backup.auth_providers.len(),
                mapping_rules = backup.mapping_rules.len(),
                external_identities = backup.external_identities.len(),
                "Full-backup import: applying iam.json"
            );
            let Json(result) =
                import_backup_iam(state.clone(), headers.clone(), backup, iam_mode, false)
                    .await
                    .map_err(|e| restore_iam_failure(e, "iam.json"))?;
            tracing::info!(
                users_created = result.users_created,
                users_skipped = result.users_skipped,
                groups_created = result.groups_created,
                groups_skipped = result.groups_skipped,
                memberships_created = result.memberships_created,
                external_identities_created = result.external_identities_created,
                external_identities_skipped = result.external_identities_skipped,
                rules_created = result.rules_created,
                rules_skipped = result.rules_skipped,
                "Full-backup import: iam.json applied"
            );
            Json(result)
        } else {
            // Zip with no iam.json is valid — maybe operator only
            // wants to apply config+secrets. Emit an all-zero result.
            Json(ImportResult::default())
        }
    } else {
        tracing::info!("Full-backup import: skipping iam.json for config-only restore");
        Json(ImportResult::default())
    };
    Ok(iam_result)
}

/// Phase B.4 of [`import_zip_full_backup`]: the OAuth client secret of
/// every provider that `secrets.json` names, by provider name (robust to id
/// reshuffles across restores). Runs after the IAM phase, so a provider the
/// backup restores gets its secret too, and it cannot fail: a failed row
/// update is a warning. The config DB is checked before Phase B.
async fn apply_oauth_client_secrets(state: &Arc<AdminState>, secrets: &BackupSecrets) {
    if secrets.oauth_client_secrets.is_empty() {
        return;
    }
    let Some(db) = state.config_db.as_ref() else {
        return;
    };
    let db = db.lock().await;
    let providers = db.load_auth_providers().unwrap_or_default();
    let mut updated = 0usize;
    for p in &providers {
        if let Some(cs) = secrets.oauth_client_secrets.get(p.name.as_str()) {
            let req = crate::config_db::auth_providers::UpdateAuthProviderRequest {
                client_secret: Some(cs.clone()),
                ..Default::default()
            };
            let restore =
                crate::config_db::WriteActor::unattended(crate::config_db::Unattended::Replace);
            match db.iam_write(&restore, |tx| {
                tx.update_auth_provider(&CheckedRow::restore(p), &req)
            }) {
                Ok(_) => updated += 1,
                Err(e) => tracing::warn!(
                    "Full-backup: update client_secret for provider '{}' failed: {}",
                    p.name,
                    e
                ),
            }
        }
    }
    drop(db);
    if updated > 0 {
        trigger_config_sync(state);
        // The live providers hold the secret they were built with.
        if let Err(e) = super::external_auth::rebuild_external_auth(state).await {
            tracing::warn!("Full-backup: OAuth providers not rebuilt: {e}");
        }
    }
}

/// Restore `backup` into the IAM DB in one transaction: `Replace` makes it
/// point-in-time, `Merge` keeps the rows the backup does not hold.
async fn import_backup_iam(
    state: Arc<AdminState>,
    headers: HeaderMap,
    backup: IamBackup,
    mode: IamRestoreMode,
    restoring: bool,
) -> Result<Json<ImportResult>, AdminError> {
    let db = state
        .config_db
        .as_ref()
        .ok_or_else(AdminError::no_config_db)?;
    // The lock order: config OUTER, config DB INNER (as `commit_iam`). The config
    // guard is held until the DB is locked, so no config write comes in between.
    let cfg = state.config.read().await;
    let db = db.lock().await;
    // A declarative config owns the users: its reconcile below sets them.
    let declarative =
        matches!(cfg.iam_mode, crate::config_sections::IamMode::Declarative).then(|| {
            crate::iam::snapshot_from_access(
                &cfg.iam_users,
                &cfg.iam_groups,
                &cfg.auth_providers,
                &cfg.group_mapping_rules,
                &[],
            )
        });
    drop(cfg);

    let current = state.iam_state.load_full();
    let when_empty = current.when_empty();
    // A backup user with the bootstrap key would collide with the bootstrap
    // login. A GUI config stores the pair as a user in the restore itself.
    let bootstrap = match current.as_ref() {
        crate::iam::IamState::Legacy(auth) => Some(crate::config_db::restore::BootstrapPair {
            access_key_id: &auth.access_key_id,
            secret_access_key: &auth.secret_access_key,
            becomes_user: declarative.is_none(),
        }),
        _ => None,
    };
    // A14: a restore may not take S3 from a credential to none, nor open access unconfirmed. Not checked
    // for a rollback (it puts back what was live) or a declarative config
    // (the reconcile below sets the users from the YAML that its apply checked).
    let keep_credential = (!restoring && declarative.is_none()).then_some(
        crate::config_db::restore::KeepCredential {
            when_empty: &when_empty,
            opening_confirmed: crate::config::opening_confirmed(Some(&headers)),
        },
    );
    let replace = WriteActor::unattended(Unattended::Replace);
    let mut result = db
        .iam_write(&replace, |tx| {
            tx.restore_iam(&backup, mode, bootstrap.as_ref(), keep_credential)
        })
        .inspect_err(|e| {
            tracing::warn!("IAM restore rolled back: {e}");
        })?;

    // The backup holds no secret for a user whose key comes from the
    // environment: the running YAML puts those back, under the same lock.
    // A declarative config refuses `POST /backup`, so this runs only in a zip
    // restore that made the config declarative; on an error its
    // `RestoreSnapshot` puts the IAM database back.
    let mut refused: Option<String> = None;
    let rebuild_result = match &declarative {
        Some(yaml) => {
            let reconciled = db.iam_write(&replace, |tx| {
                crate::iam::reconcile_declarative_iam(
                    tx,
                    yaml,
                    crate::config_sections::IamMode::Declarative,
                )
                .map_err(ConfigDbError::Other)
            });
            match reconciled {
                Ok(stats) => {
                    count_reconcile_deletes(&mut result, &stats.users_deleted);
                    let users = db.load_users()?;
                    result.users_need_secret.retain(|name| {
                        users.iter().any(|u| {
                            &u.name == name && !crate::iam::secret::is_usable(&u.secret_access_key)
                        })
                    });
                    result.declarative_iam = true;
                }
                Err(e) => {
                    tracing::warn!("IAM restore: the declarative reconcile failed: {e}");
                    refused = Some(format!(
                        "the users of the config do not apply on top of the IAM restore: {e}"
                    ));
                }
            }
            super::users::rebuild_iam_index_declarative(&db, &state.iam_state, when_empty)
        }
        None => rebuild_iam_index(&db, &state.iam_state),
    };
    // Reload OAuth providers into memory (otherwise imported providers
    // won't work until restart). A replace can also leave none.
    if let Some(ref ext_auth) = state.external_auth {
        ext_auth.rebuild_from_db(&db, "IAM restore");
    }
    drop(db);
    // An OAuth session names a user id; one that now names nobody, or
    // another user, must end.
    let ended = state
        .sessions
        .revoke_external_user_ids(&result.stale_user_ids);
    if let Some(ref ext_auth) = state.external_auth {
        ext_auth.spawn_discovery();
    }
    let target = match &refused {
        Some(_) => format!("{mode:?}: the config users do not apply, {ended} sessions ended"),
        None => format!(
            "{mode:?}: {}u+{}g+{}ext_id created, {}u+{}g deleted, {ended} sessions ended{}",
            result.users_created,
            result.groups_created,
            result.external_identities_created,
            result.users_deleted,
            result.groups_deleted,
            match &result.bootstrap_user {
                Some(name) => format!(", bootstrap pair is user {name}"),
                None => String::new(),
            },
        ),
    };
    after_iam_write(
        rebuild_result,
        || trigger_config_sync(&state),
        || audit_log("import_backup", "admin", &target, &headers),
    )?;
    match refused {
        Some(why) => Err(AdminError::conflict(why)),
        None => Ok(Json(result)),
    }
}

#[cfg(test)]
mod tests {
    use crate::config_db::auth_providers::{
        AuthProviderConfig, ExternalIdentity, GroupMappingRule,
    };

    /// R36-4: the versions show only when the backup comes from another version.
    #[test]
    fn a_restore_error_names_both_versions_when_they_differ() {
        use super::with_version_note;
        let e = || "config.yaml cannot be read: unknown field `x`".to_string();
        assert_eq!(
            with_version_note(e(), Some("9.9.0"), "2.4.0"),
            "config.yaml cannot be read: unknown field `x`. The backup was made by proxy version 9.9.0; this proxy is version 2.4.0."
        );
        assert_eq!(with_version_note(e(), Some("2.4.0"), "2.4.0"), e());
        assert_eq!(with_version_note(e(), None, "2.4.0"), e());
    }

    /// R36-5: a part counts as restored only when the zip holds it and the mode writes it.
    #[test]
    fn restored_parts_follow_the_zip_and_the_mode() {
        use super::{restored_parts, BackupParts, ImportMode, RestoredParts};
        let none = BackupParts {
            yaml: Some("storage: {}".into()),
            secrets: None,
            iam: None,
        };
        let parts = |config, secrets, users| RestoredParts {
            config,
            secrets,
            users,
        };
        assert_eq!(
            restored_parts(ImportMode::Full, &none),
            parts(true, false, false)
        );
        assert_eq!(
            restored_parts(ImportMode::IamOnly, &none),
            parts(false, false, false)
        );
        let empty_yaml = BackupParts {
            yaml: Some("  \n".into()),
            ..none
        };
        assert_eq!(
            restored_parts(ImportMode::ConfigOnly, &empty_yaml),
            parts(false, false, false)
        );
    }

    /// A refused restore tells the operator why; a server error keeps its
    /// detail in the log.
    #[test]
    fn a_refused_restore_names_its_reason_and_a_500_does_not() {
        use super::{restore_iam_failure, AdminError};
        let refused = AdminError::conflict("The restore leaves no credential.");
        let e = restore_iam_failure(refused, "legacy JSON backup");
        assert_eq!(
            e.detail.as_deref(),
            Some("The restore leaves no credential.")
        );
        let e = restore_iam_failure(AdminError::internal("sqlite: /var/db"), "iam.json");
        assert_eq!(e.detail.as_deref(), Some("Internal Server Error"));
    }

    /// A backup of a release with `storage.backend` keeps that backend's
    /// secrets under removed names: a restore that dropped them would lose
    /// the key of the encrypted objects.
    #[test]
    fn secrets_of_the_removed_single_backend_are_refused() {
        for (field, new) in [
            ("storage", "storage_backends"),
            ("backend_encryption", "backend_encryption_named"),
        ] {
            let json = format!(r#"{{"{field}": {{}}}}"#);
            let err = parse_backup_secrets(json.as_bytes())
                .err()
                .unwrap_or_else(|| panic!("{field} must be refused"));
            assert!(err.contains(&format!("`{new}.default`")), "{err}");
        }
        assert!(parse_backup_secrets(br#"{"storage_backends": {}}"#).is_ok());
    }

    /// D13: a full backup must carry the YAML-configured AES keys of every
    /// backend, and a restore must put them back into the applied config.
    /// Before, config.yaml had them redacted and secrets.json lacked them, so
    /// a DR restore left encrypted objects unreadable.
    #[test]
    fn full_backup_round_trips_encryption_keys() {
        const K1: &str = "1111111111111111111111111111111111111111111111111111111111111111";
        const K2: &str = "2222222222222222222222222222222222222222222222222222222222222222";
        const K3: &str = "3333333333333333333333333333333333333333333333333333333333333333";
        let yaml = format!(
            "storage:\n  backends:\n    - name: default\n      type: filesystem\n      path: /tmp/d13\n      encryption:\n        mode: aes256-gcm-proxy\n        key: \"{K1}\"\n    - name: hetzner-fsn1\n      type: filesystem\n      path: /tmp/d13b\n      encryption:\n        mode: none\n        legacy_key: \"{K2}\"\n    - name: local-disk\n      type: filesystem\n      path: /tmp/d13c\n      encryption:\n        mode: aes256-gcm-proxy\n        key: \"{K3}\"\n"
        );
        let cfg = crate::config::Config::from_yaml_str(&yaml).unwrap();
        let secrets = harvest_config_secrets(&cfg).unwrap();
        let json = serde_json::to_string(&secrets).unwrap();
        for k in [K1, K2, K3] {
            assert!(json.contains(k), "secrets.json lacks a key: {json}");
        }
        // The backup's config.yaml is the redacted export.
        let exported = cfg.redact_all_secrets().to_canonical_yaml().unwrap();
        assert!(!exported.contains(K1));
        let restored =
            config_yaml_hydrated_for_restore(&exported, Some(&secrets), &cfg.env_refs).unwrap();
        for k in [K1, K2, K3] {
            assert!(restored.contains(k), "restore lost a key:\n{restored}");
        }
        // Old secrets.json (no key fields) still parses.
        let old: BackupSecrets = serde_json::from_str("{}").unwrap();
        assert!(
            config_yaml_hydrated_for_restore(&exported, Some(&old), &Default::default()).is_ok()
        );
    }

    /// Issue #116: a bucket override's key and legacy key ride in
    /// secrets.json (`bucket_encryption`) and come back on restore.
    #[test]
    fn full_backup_round_trips_bucket_encryption_keys() {
        const K4: &str = "4444444444444444444444444444444444444444444444444444444444444444";
        const K5: &str = "5555555555555555555555555555555555555555555555555555555555555555";
        let yaml = format!(
            "storage:\n  filesystem: /tmp/d13\n  buckets:\n    db-archive:\n      encryption:\n        mode: aes256-gcm-proxy\n        key: \"{K4}\"\n        key_id: db-archive-2026\n        legacy_key: \"{K5}\"\n        legacy_key_id: db-archive-2025\n"
        );
        let cfg = crate::config::Config::from_yaml_str(&yaml).unwrap();
        let secrets = harvest_config_secrets(&cfg).unwrap();
        assert!(secrets.bucket_encryption.contains_key("db-archive"));
        let exported = cfg.redact_all_secrets().to_canonical_yaml().unwrap();
        assert!(
            !exported.contains(K4) && !exported.contains(K5),
            "{exported}"
        );
        let restored =
            config_yaml_hydrated_for_restore(&exported, Some(&secrets), &cfg.env_refs).unwrap();
        for k in [K4, K5] {
            assert!(
                restored.contains(k),
                "restore lost a bucket key:\n{restored}"
            );
        }
    }

    /// B039: a full backup restores destination URLs and header values. The
    /// export masks them (a URL path can be the credential), so secrets.json
    /// must carry them back.
    #[test]
    fn full_backup_round_trips_webhook_urls() {
        const URL: &str = "https://hooks.slack.com/services/T0/B0/SECRET0001";
        const URL2: &str = "https://hooks.example.com/hook/SECRET0002";
        let yaml = format!(
            "advanced:\n  event_delivery:\n    enabled: true\n    destinations:\n    - name: chat\n      type: slack\n      url: \"{URL}\"\n    - name: ops\n      type: webhook\n      url: https://hooks.example.com/hook/SECRET0003\n      headers:\n        Authorization: \"{URL2}\"\n"
        );
        let cfg = crate::config::Config::from_yaml_str(&yaml).unwrap();
        let secrets = harvest_config_secrets(&cfg).unwrap();
        let exported = cfg.redact_all_secrets().to_canonical_yaml().unwrap();
        for masked in ["SECRET0001", "SECRET0003"] {
            assert!(!exported.contains(masked), "export did not mask {masked}");
        }
        let restored =
            config_yaml_hydrated_for_restore(&exported, Some(&secrets), &cfg.env_refs).unwrap();
        assert!(
            restored.contains(URL),
            "restore lost the Slack url:\n{restored}"
        );
        assert!(
            restored.contains(URL2),
            "restore lost the header value:\n{restored}"
        );
        assert!(
            restored.contains("https://hooks.example.com/hook/SECRET0003"),
            "restore lost the webhook url:\n{restored}"
        );
    }

    /// A value that came from `${env:…}` stays a
    /// ref. secrets.json never holds it, and a restore never writes a backup
    /// value over the ref; a masked literal is filled back, also beside a
    /// destination whose secret is a ref.
    fn env_sourced_fixture() -> Config {
        let yaml = "access:\n  access_key_id: AKBOOTSTRAP00001\n  secret_access_key: ${env:PROXY_SK}\n\
storage:\n  backends:\n    - name: aws-dr\n      type: s3\n      endpoint: https://s3.example.test\n      access_key_id: AKDR\n      secret_access_key: ${env:DR_SK}\n\
advanced:\n  event_delivery:\n    enabled: true\n    destinations:\n    - name: env-hook\n      type: slack\n      url: \"${env:HOOK1}\"\n    - name: literal-hook\n      type: slack\n      url: \"https://hooks.slack.com/services/T/B/LITERAL0004\"\n    - name: ops\n      type: webhook\n      url: https://hooks.example.test/ops\n      headers:\n        X-From-Env: \"${env:HDR}\"\n        X-Literal: \"header-literal-value-0006\"\n";
        let env = |name: &str| {
            Some(
                match name {
                    "PROXY_SK" => "proxy-secret-from-env-0001",
                    "DR_SK" => "dr-secret-from-env-00000002",
                    "HOOK1" => "https://hooks.slack.com/services/T/A/FROMENV0003",
                    "HDR" => "header-value-from-env-0005",
                    _ => return None,
                }
                .to_string(),
            )
        };
        Config::from_template_with(yaml, &env).unwrap()
    }

    #[test]
    fn env_sourced_secrets_stay_out_of_secrets_json() {
        let cfg = env_sourced_fixture();
        let json = serde_json::to_string(&harvest_config_secrets(&cfg).unwrap()).unwrap();
        for v in [
            "proxy-secret-from-env-0001",
            "dr-secret-from-env-00000002",
            "FROMENV0003",
            "header-value-from-env-0005",
        ] {
            assert!(
                !json.contains(v),
                "secrets.json holds the env value {v}: {json}"
            );
        }
        assert!(
            json.contains("LITERAL0004") && json.contains("header-literal-value-0006"),
            "{json}"
        );
    }

    /// An allowlisted name lands only in a field that no read path returns: the
    /// export, sections, file, backup secrets and views hold the reference, never the value.
    #[test]
    fn an_allowlisted_backend_secret_and_key_reach_no_read_path() {
        const SK: &str = "allowlisted-backend-secret-0001";
        const KEY: &str = "7777777777777777777777777777777777777777777777777777777777777777";
        let yaml = "storage:\n  backends:\n  - name: hz\n    type: s3\n    endpoint: https://s3.example.test\n    region: eu\n    access_key_id: AKLITERAL\n    secret_access_key: ${env:ALLOW_SK}\n    encryption:\n      mode: aes256-gcm-proxy\n      key: ${env:ALLOW_KEY}\n";
        let env = |n: &str| match n {
            "ALLOW_SK" => Some(SK.to_string()),
            "ALLOW_KEY" => Some(KEY.to_string()),
            _ => None,
        };
        let (tree, added) = crate::config::env_template::admit_document(
            yaml,
            &Default::default(),
            &|n| n.starts_with("ALLOW_"),
            &env,
        )
        .expect("both slots take the allowlisted names");
        let mut cfg =
            crate::config::Config::from_yaml_str(&serde_yaml::to_string(&tree).unwrap()).unwrap();
        cfg.env_refs = added;
        let mut reads = vec![
            cfg.redact_all_secrets().to_canonical_yaml().unwrap(),
            cfg.to_canonical_yaml_for_persist_with(&|_| None).unwrap(),
            serde_json::to_string(&harvest_config_secrets(&cfg).unwrap()).unwrap(),
            serde_json::to_string(&crate::api::admin::config::BackendInfoResponse::from(
                &cfg.backends[0],
            ))
            .unwrap(),
        ];
        let sectioned =
            crate::config_sections::SectionedConfig::from_flat(&cfg.redact_all_secrets());
        reads.push(serde_json::to_string(&sectioned).unwrap());
        reads.push(
            serde_json::to_string(
                &crate::config::BucketPlace::recorded(&cfg, "releases", "hz").and_then(|p| {
                    crate::api::admin::bucket_encryption_view::effective_encryption(&cfg, &p)
                }),
            )
            .unwrap(),
        );
        for (i, read) in reads.iter().enumerate() {
            assert!(
                !read.contains(SK) && !read.contains(KEY),
                "read path {i}: {read}"
            );
        }
        // The file keeps the references, so a restart finds the variables.
        assert!(
            reads[1].contains("${env:ALLOW_SK}") && reads[1].contains("${env:ALLOW_KEY}"),
            "{}",
            reads[1]
        );
    }

    /// The restore's hydration judges a slot by its path: a slot of the environment
    /// keeps its value even when the config in hand holds a placeholder there.
    #[test]
    fn hydration_leaves_a_slot_of_the_environment_alone_whatever_it_holds() {
        let mut cfg = env_sourced_fixture();
        cfg.secret_access_key = Some("placeholder-in-the-view".into());
        let other = crate::config::Config::from_yaml_str(
            "access:\n  access_key_id: AKOTHER\n  secret_access_key: from-the-backup-0001\n",
        )
        .unwrap();
        let secrets = harvest_config_secrets(&other).unwrap();
        hydrate_config_secrets(&mut cfg, &secrets, false);
        assert_eq!(
            cfg.secret_access_key.as_deref(),
            Some("placeholder-in-the-view"),
            "the backup's value replaced a slot of the environment"
        );
    }

    #[test]
    fn restore_keeps_env_refs_and_fills_only_masks() {
        let cfg = env_sourced_fixture();
        let secrets = harvest_config_secrets(&cfg).unwrap();
        let exported = cfg.redact_all_secrets().to_canonical_yaml().unwrap();
        let (restored, _) =
            hydrate_restore_doc(&exported, Some(&secrets), &|_| None, &cfg.env_refs).unwrap();
        for want in [
            "${env:PROXY_SK}",
            "${env:DR_SK}",
            "${env:HOOK1}",
            "${env:HDR}",
            "LITERAL0004",
            "header-literal-value-0006",
        ] {
            assert!(
                restored.contains(want),
                "the restore lost {want}:\n{restored}"
            );
        }
        assert!(
            !restored.contains(crate::config::REDACTED_SENTINEL),
            "a mask stayed:\n{restored}"
        );

        // A secrets.json of an older release holds the resolved values: the
        // refs in config.yaml still win.
        let mut old = secrets;
        old.access = Some(SecretsAccess {
            access_key_id: Some("AKBOOTSTRAP00001".into()),
            secret_access_key: Some("proxy-secret-from-env-0001".into()),
        });
        let (restored, _) =
            hydrate_restore_doc(&exported, Some(&old), &|_| None, &cfg.env_refs).unwrap();
        assert!(
            restored.contains("${env:PROXY_SK}"),
            "an old backup's value replaced the ref:\n{restored}"
        );
        assert!(
            !restored.contains("proxy-secret-from-env-0001"),
            "{restored}"
        );
    }

    /// A restore whose file write and put-back both failed keeps its config live:
    /// the IAM database follows that config (no Replace), and the error says so.
    #[tokio::test]
    async fn a_restore_that_could_not_be_put_back_says_its_config_stays_live() {
        use super::{import_fail, roll_back_after_commit, ConfigBack, IamBackup, IamSnapshot};
        use crate::config_sections::IamMode;
        let dir = tempfile::tempdir().unwrap();
        let state = crate::api::admin::AdminState::for_tests(dir.path()).await;
        let iam: IamBackup =
            serde_json::from_str(r#"{"version":3,"users":[],"groups":[]}"#).unwrap();
        let failed = import_fail(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "apply_config_yaml",
            "config.yaml",
            "disk full, so the restored configuration was not saved",
        );
        let kept = Box::new(crate::api::admin::config::StillLive {
            why: "the key gate refused".into(),
            conversions: Vec::new(),
        });
        let e = roll_back_after_commit(
            &state,
            &axum::http::HeaderMap::new(),
            None,
            failed,
            ConfigBack::StillLive {
                mode: IamMode::Declarative,
                kept,
            },
            IamSnapshot {
                mode: IamMode::Gui,
                iam: Some(iam),
            },
            None,
        )
        .await;
        let d = e.detail.unwrap();
        assert!(d.contains("stays live until the next restart"), "{d}");
        assert!(d.contains("the key gate refused"), "{d}");
        assert!(!d.contains("IAM DB not restored"), "{d}");
    }

    /// A restore under a declarative config gives the YAML rows the uid of their
    /// name; an external user that the reconcile keeps keeps its backup uid.
    #[tokio::test]
    async fn a_declarative_restore_binds_yaml_rows_and_keeps_an_external_uid() {
        use crate::config_db::iam_merge::n_uid;
        use crate::config_db::restore::IamRestoreMode;
        const GUI_ALICE: &str = "0123456789abcdef0123456789abcdef";
        const GUI_OPS: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        const ALEX: &str = "e-fedcba9876543210fedcba9876543210";
        for mode in [IamRestoreMode::Replace, IamRestoreMode::Merge] {
            let dir = tempfile::tempdir().unwrap();
            let mut state = std::sync::Arc::into_inner(
                crate::api::admin::AdminState::for_tests(dir.path()).await,
            )
            .unwrap();
            let db = crate::config_db::ConfigDb::open_or_create(
                &dir.path().join("c.db"),
                &"k".repeat(40),
            )
            .unwrap();
            state.config_db = Some(std::sync::Arc::new(tokio::sync::Mutex::new(db)));
            let yaml = format!(
                "storage:\n  filesystem: {}\naccess:\n  iam_mode: declarative\n  iam_users:\n  - name: alice\n    access_key_id: AKALICE000000001\n    secret_access_key: secret-secret-0001\n    groups: [ops]\n  iam_groups:\n  - name: ops\n    permissions:\n    - actions: [read]\n      resources: [\"ops/*\"]\n  auth_providers:\n  - name: corp\n    provider_type: oidc\n    client_id: c\n    client_secret: s\n    issuer_url: https://id.example.com\n",
                dir.path().display()
            );
            *state.config.write().await = crate::config::Config::from_yaml_str(&yaml).unwrap();
            // Alex keeps a live link: a declarative reconcile keeps only a linked external user.
            let backup: IamBackup = serde_json::from_value(serde_json::json!({
                "version": 3,
                "auth_providers": [{"id":5,"name":"corp","provider_type":"oidc","enabled":true,"priority":0,
                    "client_id":"c","client_secret":"s","issuer_url":"https://id.example.com",
                    "created_at":"","updated_at":""}],
                "external_identities": [{"id":1,"user_id":2,"provider_id":5,"issuer":"https://id.example.com",
                    "external_sub":"sub-alex","email":null,"display_name":null,"last_login":null,
                    "raw_claims":null,"created_at":""}],
                "users": [
                    {"id":1,"name":"alice","access_key_id":"AKALICE000000001","secret_access_key":"secret-secret-0001",
                     "enabled":true,"permissions":[],"group_ids":[7],"uid":GUI_ALICE},
                    {"id":2,"name":"Alex","access_key_id":"AKALEX0000000001","secret_access_key":"secret-secret-0002",
                     "enabled":true,"permissions":[{"actions":["read"],"resources":["alex/*"]}],"group_ids":[],
                     "auth_source":"external","uid":ALEX}
                ],
                "groups": [
                    {"id":7,"name":"ops","permissions":[{"actions":["read"],"resources":["ops/*"]}],"member_ids":[1],"uid":GUI_OPS}
                ]
            }))
            .unwrap();
            let state = std::sync::Arc::new(state);
            let _imported = super::import_backup_iam(
                state.clone(),
                axum::http::HeaderMap::new(),
                backup,
                mode,
                false,
            )
            .await
            .unwrap();
            let db = state.config_db.as_ref().unwrap().lock().await;
            let uid = |table: &str, name: &str| -> String {
                db.conn
                    .query_row(
                        &format!("SELECT uid FROM {table} WHERE name = ?1"),
                        [name],
                        |r| r.get(0),
                    )
                    .unwrap()
            };
            assert_eq!(uid("users", "alice"), n_uid("users", "alice"), "{mode:?}");
            assert_eq!(uid("groups", "ops"), n_uid("groups", "ops"), "{mode:?}");
            assert_eq!(uid("users", "Alex"), ALEX, "{mode:?}");
            let members: i64 = db
                .conn
                .query_row(
                    "SELECT COUNT(*) FROM group_members m JOIN users u ON u.id = m.user_id \
                     JOIN groups g ON g.id = m.group_id WHERE u.name = 'alice' AND g.name = 'ops'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(members, 1, "{mode:?}");
        }
    }

    /// A user that the reconcile deletes after the restore created it is no
    /// creation; a deleted user that the restore did not create is a deletion.
    #[test]
    fn reconcile_deletes_correct_the_restore_counts() {
        let mut r = ImportResult {
            users_created: 2,
            created_user_names: vec!["ci-uploader".into(), "stale-bot".into()],
            ..ImportResult::default()
        };
        count_reconcile_deletes(&mut r, &["stale-bot".into(), "dana".into()]);
        assert_eq!((r.users_created, r.users_deleted), (1, 1));
        assert_eq!(r.created_user_names, ["ci-uploader"]);
    }

    /// A DB secret that equals the value of a `${env:…}` reference stays out
    /// of the backup, in any IAM mode and under any row name; one changed in
    /// the GUI after the load stays in it. The same holds for OIDC secrets.
    #[test]
    fn a_db_secret_equal_to_its_env_value_stays_out_of_the_backup() {
        const FROM_ENV: &str = "from-env-0002";
        const ROTATED: &str = "rotated-in-the-gui-0001";
        let env = |n: &str| matches!(n, "BOT_SK" | "OIDC_CS").then(|| FROM_ENV.to_string());
        for mode in ["gui", "declarative"] {
            let yaml = format!(
                "access:\n  iam_mode: {mode}\n  iam_users:\n    - name: backup-bot\n      access_key_id: AKBOT\n      secret_access_key: ${{env:BOT_SK}}\n  auth_providers:\n    - name: corp-oidc\n      provider_type: oidc\n      client_id: dgp\n      client_secret: ${{env:OIDC_CS}}\n      issuer_url: https://id.example.com\n"
            );
            let cfg = crate::config::Config::from_template_with(&yaml, &env).unwrap();
            for (db_value, blanked) in [(FROM_ENV, true), (ROTATED, false)] {
                let mut iam: IamBackup = serde_json::from_value(serde_json::json!({
                    "version": 2,
                    "users": [
                        {"id":1,"name":"backup-bot","access_key_id":"AKBOT","secret_access_key":db_value,"enabled":true,"permissions":[],"group_ids":[]},
                        {"id":2,"name":"renamed-bot","access_key_id":"AKBOT2","secret_access_key":db_value,"enabled":true,"permissions":[],"group_ids":[]}
                    ],
                    "groups": [],
                    "auth_providers": [
                        {"id":1,"name":"corp-oidc","provider_type":"oidc","enabled":true,"priority":0,"client_secret":db_value,"created_at":"","updated_at":""},
                        {"id":2,"name":"renamed-oidc","provider_type":"oidc","enabled":true,"priority":1,"client_secret":db_value,"created_at":"","updated_at":""}
                    ]
                }))
                .unwrap();
                without_frozen_secrets(&cfg, &mut iam);
                let (user, provider) = if blanked {
                    ("", None)
                } else {
                    (db_value, Some(db_value))
                };
                // A row under another name holds the same value: blanked too.
                for i in 0..2 {
                    assert_eq!(
                        iam.users[i].secret_access_key, user,
                        "{mode} {db_value} {i}"
                    );
                    assert_eq!(
                        iam.auth_providers[i].client_secret.as_deref(),
                        provider,
                        "{mode} {db_value} {i}"
                    );
                }
            }
        }
    }

    /// N7: a full backup of a declarative-IAM config carries the users' and
    /// the OIDC providers' secrets in secrets.json, and a restore fills them
    /// into the redacted config.yaml. A `${env:NAME}` ref stays a ref, and
    /// its value stays out of secrets.json.
    #[test]
    fn full_backup_round_trips_declarative_iam_secrets() {
        const USER_SK: &str = "user-secret-literal-0001";
        const REF_SK: &str = "user-secret-from-env-0002";
        const CLIENT_SECRET: &str = "oidc-client-secret-0003";
        const DB_ONLY_SK: &str = "dana-secret-in-db-only-0004";
        let yaml = format!(
            "access:\n  iam_mode: declarative\n  iam_users:\n    - name: ci-uploader\n      access_key_id: AKCIUPLOADER\n      secret_access_key: \"{USER_SK}\"\n    - name: backup-bot\n      access_key_id: AKBACKUPBOT\n      secret_access_key: ${{env:BACKUP_BOT_SK}}\n    - name: dana\n      access_key_id: AKDANA\n  auth_providers:\n    - name: corp-oidc\n      provider_type: oidc\n      client_id: dgp\n      client_secret: \"{CLIENT_SECRET}\"\n      issuer_url: https://id.example.com\n"
        );
        // backup-bot's key comes from `${env:BACKUP_BOT_SK}` at load.
        let env = |n: &str| (n == "BACKUP_BOT_SK").then(|| REF_SK.to_string());
        let cfg = crate::config::Config::from_template_with(&yaml, &env).unwrap();
        // The DB after the reconcile; dana's YAML secret is blank (a
        // declarative apply with a blank secret keeps the DB's key).
        let iam: IamBackup = serde_json::from_value(serde_json::json!({
            "version": 2,
            "users": [
                {"id":1,"name":"ci-uploader","access_key_id":"AKCIUPLOADER","secret_access_key":USER_SK,"enabled":true,"permissions":[],"group_ids":[]},
                {"id":2,"name":"backup-bot","access_key_id":"AKBACKUPBOT","secret_access_key":REF_SK,"enabled":true,"permissions":[],"group_ids":[]},
                {"id":3,"name":"dana","access_key_id":"AKDANA","secret_access_key":DB_ONLY_SK,"enabled":true,"permissions":[],"group_ids":[]}
            ],
            "groups": [],
            "auth_providers": [
                {"id":1,"name":"corp-oidc","provider_type":"oidc","enabled":true,"priority":0,"client_secret":CLIENT_SECRET,"created_at":"","updated_at":""}
            ]
        }))
        .unwrap();
        let mut secrets = harvest_config_secrets(&cfg).unwrap();
        harvest_iam_secrets(&cfg, &iam, &mut secrets);
        let json = serde_json::to_string(&secrets).unwrap();
        assert!(json.contains(USER_SK), "{json}");
        assert!(json.contains(CLIENT_SECRET), "{json}");
        assert!(json.contains(DB_ONLY_SK), "{json}");
        assert!(
            !json.contains(REF_SK),
            "an env value in secrets.json: {json}"
        );

        let exported = cfg.redact_all_secrets().to_canonical_yaml().unwrap();
        assert!(!exported.contains(USER_SK) && !exported.contains(CLIENT_SECRET));
        let restored =
            config_yaml_hydrated_for_restore(&exported, Some(&secrets), &cfg.env_refs).unwrap();
        let back = crate::config::Config::from_yaml_str(&restored).unwrap();
        let sk = |n: &str| {
            back.iam_users
                .iter()
                .find(|u| u.name == n)
                .unwrap()
                .secret_access_key
                .clone()
        };
        assert_eq!(sk("ci-uploader"), USER_SK, "{restored}");
        assert_eq!(sk("backup-bot"), "${env:BACKUP_BOT_SK}", "{restored}");
        assert_eq!(sk("dana"), DB_ONLY_SK, "{restored}");
        assert_eq!(
            back.auth_providers[0].client_secret.as_deref(),
            Some(CLIENT_SECRET),
            "{restored}"
        );
    }

    /// #92 M1: `secrets.json` never carries an env-supplied value, and a
    /// restore of it writes none into the YAML file.
    #[test]
    fn backup_secrets_leave_env_values_out() {
        use crate::api::admin::config::env_leak_probe::{assert_no_leak, running, sentinel_env};
        let (env, check) = sentinel_env();
        let run = running(&env);
        let secrets = harvest_config_secrets(&run).unwrap();
        let json = serde_json::to_string(&secrets).unwrap();
        for (name, value) in &check {
            assert!(
                !json.contains(value.as_str()),
                "{name} in secrets.json: {json}"
            );
        }
        // The file's own secrets are still backed up.
        assert!(json.contains("file-secret-0001"), "{json}");
        let mut restored = run.clone();
        hydrate_config_secrets(&mut restored, &secrets, true);
        assert_no_leak("backup restore", &run, restored, &env, &check);
    }
    use super::*;

    #[test]
    fn import_mode_accepts_explicit_scopes() {
        assert_eq!(
            serde_urlencoded::from_str::<ImportQuery>("mode=iam-only")
                .unwrap()
                .mode,
            ImportMode::IamOnly
        );
        assert_eq!(
            serde_urlencoded::from_str::<ImportQuery>("mode=config-only")
                .unwrap()
                .mode,
            ImportMode::ConfigOnly
        );
        assert_eq!(
            serde_urlencoded::from_str::<ImportQuery>("mode=preserve-bootstrap")
                .unwrap()
                .mode,
            ImportMode::PreserveBootstrap
        );
    }

    #[test]
    fn import_mode_scope_flags_match_product_contract() {
        assert!(ImportMode::Full.restores_config());
        assert!(ImportMode::Full.restores_iam());
        assert!(ImportMode::Full.restores_bootstrap());

        assert!(ImportMode::PreserveBootstrap.restores_config());
        assert!(ImportMode::PreserveBootstrap.restores_iam());
        assert!(!ImportMode::PreserveBootstrap.restores_bootstrap());

        assert!(!ImportMode::IamOnly.restores_config());
        assert!(ImportMode::IamOnly.restores_iam());
        assert!(!ImportMode::IamOnly.restores_bootstrap());

        // "Config only" keeps this instance's admin password: only "full"
        // (Everything, including the admin password) restores it.
        assert!(ImportMode::ConfigOnly.restores_config());
        assert!(!ImportMode::ConfigOnly.restores_iam());
        assert!(!ImportMode::ConfigOnly.restores_bootstrap());
    }

    /// The restore log says what happens to the hash of the backup in each mode.
    #[test]
    fn the_restore_log_says_what_happens_to_the_hash() {
        let with = |hash: Option<&str>| BackupSecrets {
            bootstrap_password_hash: hash.map(str::to_string),
            ..Default::default()
        };
        let say = |mode, hash| bootstrap_hash_log(mode, &with(hash));
        assert!(say(ImportMode::Full, Some("h")).contains("adopted when it differs"));
        for kept in [
            ImportMode::ConfigOnly,
            ImportMode::PreserveBootstrap,
            ImportMode::IamOnly,
        ] {
            let text = say(kept, Some("h"));
            assert!(text.contains("not restored"), "{kept:?}: {text}");
            assert!(
                text.contains("keeps the local admin password"),
                "{kept:?}: {text}"
            );
        }
        for mode in [ImportMode::Full, ImportMode::ConfigOnly] {
            assert_eq!(say(mode, None), "none in the backup");
        }
    }

    #[test]
    fn restore_hydrates_named_s3_backend_from_named_secret() {
        let yaml = r#"
storage:
  backends:
    - name: a
      type: s3
      endpoint: https://a.example.test
      region: eu-test-1
      force_path_style: true
    - name: b
      type: s3
      endpoint: https://b.example.test
      region: eu-test-1
      force_path_style: true
  default_backend: b
"#;
        let secrets = BackupSecrets {
            storage_backends: BTreeMap::from([(
                "b".into(),
                SecretsStorage {
                    access_key_id: Some("B_KEY".into()),
                    secret_access_key: Some("B_SECRET".into()),
                },
            )]),
            ..Default::default()
        };

        let hydrated =
            config_yaml_hydrated_for_restore(yaml, Some(&secrets), &Default::default()).unwrap();
        let cfg = Config::from_yaml_str(&hydrated).unwrap();
        let a = cfg.backends.iter().find(|b| b.name == "a").unwrap();
        let b = cfg.backends.iter().find(|b| b.name == "b").unwrap();
        match &a.backend {
            BackendConfig::S3 {
                access_key_id,
                secret_access_key,
                ..
            } => {
                assert!(access_key_id.is_none());
                assert!(secret_access_key.is_none());
            }
            other => panic!("expected S3 backend, got {other:?}"),
        }
        match &b.backend {
            BackendConfig::S3 {
                access_key_id,
                secret_access_key,
                ..
            } => {
                assert_eq!(access_key_id.as_deref(), Some("B_KEY"));
                assert_eq!(secret_access_key.as_deref(), Some("B_SECRET"));
            }
            other => panic!("expected S3 backend, got {other:?}"),
        }
    }

    #[test]
    fn bootstrap_restore_truth_table() {
        use BootstrapRestore::*;
        let f = |c, b, e| plan_bootstrap_restore(c, b, e, true);
        assert_eq!(f(Some("$2b$a"), None, None), Keep);
        assert_eq!(f(Some("$2b$a"), Some("$2b$a"), None), Keep);
        assert_eq!(f(Some("$2b$a"), Some("$2b$b"), None), Adopt("$2b$b".into()));
        assert_eq!(f(None, Some("$2b$b"), None), Adopt("$2b$b".into()));
        assert_eq!(
            f(
                Some("$2b$a"),
                Some("$2b$b"),
                Some("DGP_BOOTSTRAP_PASSWORD_HASH")
            ),
            EnvPinned("DGP_BOOTSTRAP_PASSWORD_HASH")
        );
        // The same hash under a pinned env is no conflict at all.
        assert_eq!(
            f(
                Some("$2b$a"),
                Some("$2b$a"),
                Some("DGP_BOOTSTRAP_PASSWORD_HASH")
            ),
            Keep
        );
    }

    /// Only a session with the bootstrap authority adopts another hash; any
    /// other session keeps the running one and the answer says why.
    #[test]
    fn a_session_without_authority_keeps_the_bootstrap_hash() {
        use BootstrapRestore::*;
        let f = |c, b, e| plan_bootstrap_restore(c, b, e, false);
        assert_eq!(f(Some("$2b$a"), Some("$2b$b"), None), NotAuthorised);
        assert_eq!(f(None, Some("$2b$b"), None), NotAuthorised);
        // Nothing to keep, nothing to say.
        assert_eq!(f(Some("$2b$a"), Some("$2b$a"), None), Keep);
        assert_eq!(f(Some("$2b$a"), None, None), Keep);
        assert!(NotAuthorised.note().unwrap().contains("bootstrap password"));
        assert!(Keep.note().is_none());
        assert_eq!(
            Adopt("x".into()).note().as_deref(),
            Some("The admin password is now the password of the backup.")
        );
    }

    #[test]
    fn test_v1_backup_deserializes_without_external_fields() {
        // v1 backups have no auth_providers/mapping_rules/external_identities
        let json = r#"{
            "version": 1,
            "users": [],
            "groups": []
        }"#;
        let backup: IamBackup = serde_json::from_str(json).unwrap();
        assert_eq!(backup.version, 1);
        assert!(backup.auth_providers.is_empty());
        assert!(backup.mapping_rules.is_empty());
        assert!(backup.external_identities.is_empty());
    }

    #[test]
    fn test_v2_backup_roundtrip() {
        let backup = IamBackup {
            provider_uids: Default::default(),
            keep_external_memberships: false,
            version: 2,
            users: vec![BackupUser {
                uid: None,
                id: 1,
                name: "alice".into(),
                access_key_id: "AK1".into(),
                secret_access_key: "SK1".into(),
                enabled: true,
                permissions: vec![],
                group_ids: vec![1],
                auth_source: "local".into(),
            }],
            groups: vec![BackupGroup {
                uid: None,
                id: 1,
                name: "devs".into(),
                description: "Dev team".into(),
                permissions: vec![],
                member_ids: vec![],
            }],
            auth_providers: vec![AuthProviderConfig {
                id: 1,
                name: "google".parse().unwrap(),
                provider_type: "oidc".into(),
                enabled: true,
                priority: 10,
                display_name: Some("Google".into()),
                client_id: Some("cid".into()),
                client_secret: Some("****".into()),
                issuer_url: Some("https://accounts.google.com".into()),
                scopes: "openid email".into(),
                extra_config: None,
                created_at: "2024-01-01".into(),
                updated_at: "2024-01-01".into(),
            }],
            mapping_rules: vec![GroupMappingRule {
                id: 1,
                provider_id: Some(1),
                priority: 0,
                match_type: "email_domain".into(),
                match_field: "email".into(),
                match_value: "company.com".into(),
                group_id: 1,
                created_at: "2024-01-01".into(),
            }],
            external_identities: vec![ExternalIdentity {
                id: 1,
                user_id: 1,
                provider_id: 1,
                issuer: "https://accounts.google.com".into(),
                external_sub: "google-123".into(),
                email: Some("alice@company.com".into()),
                display_name: Some("Alice".into()),
                last_login: None,
                raw_claims: Some(serde_json::json!({"sub": "google-123"})),
                created_at: "2024-01-01".into(),
                email_verified: true,
            }],
        };

        let json = serde_json::to_string(&backup).unwrap();
        let restored: IamBackup = serde_json::from_str(&json).unwrap();

        assert_eq!(restored.version, 2);
        assert_eq!(restored.users.len(), 1);
        assert_eq!(restored.groups.len(), 1);
        assert_eq!(restored.auth_providers.len(), 1);
        assert_eq!(restored.auth_providers[0].name, "google");
        assert_eq!(restored.mapping_rules.len(), 1);
        assert_eq!(restored.mapping_rules[0].match_value, "company.com");
        assert_eq!(restored.external_identities.len(), 1);
        assert_eq!(
            restored.external_identities[0].email.as_deref(),
            Some("alice@company.com")
        );
    }

    // ── unzip_bounded — security caps tested without a TestServer ──

    /// Build a deflate-compressed zip in memory containing the given
    /// (name, content) entries. Used by tests to exercise the cap
    /// policy without depending on any on-disk fixtures.
    fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buf = Vec::new();
        {
            let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for (n, c) in entries {
                w.start_file(*n, opts).unwrap();
                std::io::Write::write_all(&mut w, c).unwrap();
            }
            w.finish().unwrap();
        }
        buf
    }

    fn files(entries: &[(&str, &[u8])]) -> std::collections::HashMap<String, Vec<u8>> {
        entries
            .iter()
            .map(|(n, b)| (n.to_string(), b.to_vec()))
            .collect()
    }

    fn manifest(version: u64, entries: &[(&str, &str)]) -> Vec<u8> {
        let files: Vec<_> = entries
            .iter()
            .map(|(n, sha)| serde_json::json!({ "name": n, "sha256": sha }))
            .collect();
        serde_json::to_vec(&serde_json::json!({ "version": version, "files": files })).unwrap()
    }

    /// The stage and detail of a Phase A refusal.
    fn refusal(e: BackupImportError) -> (StatusCode, String, String) {
        (e.status, e.stage, e.detail.unwrap_or_default())
    }

    #[test]
    fn verify_manifest_accepts_listed_files_with_their_hash() {
        let yaml = b"storage: {}\n";
        let m = manifest(1, &[("config.yaml", &sha_hex(yaml))]);
        let fs = files(&[
            ("manifest.json", &m),
            ("config.yaml", yaml),
            ("extra.txt", b"x"),
        ]);
        assert!(verify_manifest(&fs).is_ok(), "an unlisted file is ignored");
    }

    #[test]
    fn verify_manifest_refusals() {
        let yaml = b"storage: {}\n";
        let bad = |fs: std::collections::HashMap<String, Vec<u8>>| {
            refusal(verify_manifest(&fs).unwrap_err())
        };
        let (st, stage, detail) = bad(files(&[("config.yaml", yaml)]));
        assert_eq!(
            (st, stage.as_str()),
            (StatusCode::BAD_REQUEST, "parse_manifest")
        );
        assert_eq!(detail, "required file is missing");

        let (_, stage, detail) = bad(files(&[("manifest.json", b"{")]));
        assert_eq!(stage, "parse_manifest");
        assert_eq!(detail, "manifest.json is not valid JSON.");

        let (_, stage, detail) = bad(files(&[("manifest.json", &manifest(2, &[]))]));
        assert_eq!(stage, "parse_manifest");
        assert_eq!(detail, "unsupported manifest version 2");

        let m = manifest(1, &[("iam.json", "00")]);
        let (_, stage, detail) = bad(files(&[("manifest.json", &m)]));
        assert_eq!(stage, "verify_manifest");
        assert_eq!(detail, "manifest lists file but zip has no such entry");

        let m = manifest(1, &[("config.yaml", "00")]);
        let (_, stage, detail) = bad(files(&[("manifest.json", &m), ("config.yaml", yaml)]));
        assert_eq!(stage, "verify_manifest");
        assert!(
            detail.starts_with("sha256 mismatch (expected 00, got "),
            "{detail}"
        );
    }

    #[test]
    fn parse_backup_parts_reads_what_is_there() {
        let parts = parse_backup_parts(&files(&[("config.yaml", b"storage: {}\n")])).unwrap();
        assert_eq!(parts.yaml.as_deref(), Some("storage: {}\n"));
        assert!(parts.secrets.is_none() && parts.iam.is_none());

        let parts = parse_backup_parts(&files(&[])).unwrap();
        assert!(parts.yaml.is_none() && parts.secrets.is_none() && parts.iam.is_none());
    }

    #[test]
    fn parse_backup_parts_refusals() {
        let bad =
            |entries: &[(&str, &[u8])]| refusal(parse_backup_parts(&files(entries)).err().unwrap());
        let (st, stage, detail) = bad(&[("config.yaml", &[0xff, 0xfe])]);
        assert_eq!(
            (st, stage.as_str()),
            (StatusCode::BAD_REQUEST, "parse_config_yaml")
        );
        assert_eq!(detail, "file is not UTF-8");
        let (_, stage, _) = bad(&[("secrets.json", b"[")]);
        assert_eq!(stage, "parse_secrets");
        let (_, stage, _) = bad(&[("iam.json", b"[")]);
        assert_eq!(stage, "parse_iam");
    }

    #[test]
    fn unzip_bounded_accepts_a_normal_backup_zip() {
        let zip = make_zip(&[
            ("manifest.json", b"{\"version\":2}"),
            ("config.yaml", b"foo: bar"),
            ("iam.json", b"{}"),
        ]);
        let files = unzip_bounded(&zip).expect("normal zip must unpack");
        assert_eq!(files.len(), 3);
        assert!(files.contains_key("manifest.json"));
    }

    #[test]
    fn unzip_bounded_rejects_entry_count_overflow() {
        // Exceed MAX_BACKUP_ENTRIES with cheap empty entries.
        let mut entries: Vec<(String, Vec<u8>)> = (0..(MAX_BACKUP_ENTRIES + 1))
            .map(|i| (format!("f{i}.txt"), vec![]))
            .collect();
        let refs: Vec<(&str, &[u8])> = entries
            .iter_mut()
            .map(|(n, c)| (n.as_str(), c.as_slice()))
            .collect();
        let zip = make_zip(&refs);
        let err = unzip_bounded(&zip).expect_err("must reject too many entries");
        let msg = format!("{err}");
        assert!(
            msg.contains("entries") && msg.contains("refusing"),
            "wrong error: {msg}"
        );
    }

    #[test]
    fn unzip_bounded_rejects_aggregate_overflow() {
        // Stay under MAX_ENTRY_BYTES per-entry but blow MAX_BACKUP_TOTAL_BYTES.
        // Use 12 entries × 6 MiB = 72 MiB > 64 MiB cap.
        let big = vec![0xAB_u8; 6 * 1024 * 1024];
        let mut entries: Vec<(String, &[u8])> = (0..12)
            .map(|i| (format!("blob{i}.bin"), big.as_slice()))
            .collect();
        let refs: Vec<(&str, &[u8])> = entries.iter_mut().map(|(n, c)| (n.as_str(), *c)).collect();
        let zip = make_zip(&refs);
        let err = unzip_bounded(&zip).expect_err("must reject aggregate overflow");
        let msg = format!("{err}");
        assert!(
            msg.contains("aggregate decompressed size"),
            "wrong error: {msg}"
        );
    }

    #[test]
    fn unzip_bounded_rejects_per_entry_overflow() {
        let huge = vec![0xCC_u8; (MAX_ENTRY_BYTES + 1) as usize];
        let zip = make_zip(&[("big.bin", huge.as_slice())]);
        let err = unzip_bounded(&zip).expect_err("must reject oversized entry");
        let msg = format!("{err}");
        assert!(
            msg.contains("declared size") || msg.contains("decompressed size"),
            "wrong error: {msg}"
        );
    }

    /// Zip-slip / unsafe-name rejection. We don't write to disk, but
    /// rejecting at the unzip boundary keeps a future writer-shaped
    /// caller safe and makes the policy testable.
    #[test]
    fn unzip_bounded_rejects_zip_slip_names() {
        for bad_name in [
            "../etc/passwd",
            "/absolute/path.txt",
            "subdir/../../etc/shadow",
            "back\\slash.txt",
        ] {
            let zip = make_zip(&[(bad_name, b"x")]);
            let err =
                unzip_bounded(&zip).expect_err(&format!("must reject zip-slip name: {bad_name}"));
            let msg = format!("{err}");
            assert!(
                msg.contains("zip-slip") || msg.contains("unsafe"),
                "wrong error for {bad_name}: {msg}"
            );
        }
    }

    #[test]
    fn unzip_bounded_rejects_non_zip_body() {
        let err = unzip_bounded(b"not a zip at all").expect_err("must reject garbage");
        assert!(format!("{err}").contains("not a valid zip"), "{err:?}");
    }
}

#[cfg(test)]
mod dr_restore_key_tests {
    use super::*;

    /// A DR restore hydrates the AES key from secrets.json,
    /// then persists with the env-leak guard. When the DR host supplies the
    /// same key through its env var (the normal DR setup), the guard calls
    /// that a leak and the restore fails.
    #[test]
    fn dr_restore_with_key_supplied_by_env_is_not_refused() {
        const K: &str = "4444444444444444444444444444444444444444444444444444444444444444";
        let yaml = format!(
            "storage:\n  backends:\n    - name: d13-dr-probe\n      type: filesystem\n      path: /tmp/d13r2\n      encryption:\n        mode: aes256-gcm-proxy\n        key: \"{K}\"\n"
        );
        let cfg = crate::config::Config::from_yaml_str(&yaml).unwrap();
        let secrets = harvest_config_secrets(&cfg).unwrap();
        let exported = cfg.redact_all_secrets().to_canonical_yaml().unwrap();
        // The DR host's env, injected (the process env is shared by every test).
        let dr_env =
            |n: &str| (n == "DGP_BACKEND_D13_DR_PROBE_ENCRYPTION_KEY").then(|| K.to_string());
        let r = hydrate_restore_doc(&exported, Some(&secrets), &dr_env, &Default::default());
        assert!(r.is_ok(), "{r:?}");
        // The file holds the ref, never the key; the apply pass resolves it.
        let (yaml, refs) = r.unwrap();
        assert!(!yaml.contains(K), "{yaml}");
        assert!(
            yaml.contains("${env:DGP_BACKEND_D13_DR_PROBE_ENCRYPTION_KEY}"),
            "{yaml}"
        );
        let (tree, _) =
            crate::config::env_template::admit_document(&yaml, &refs, &|_| false, &|_| None)
                .unwrap();
        let expanded = serde_yaml::to_string(&tree).unwrap();
        assert!(expanded.contains(K), "{expanded}");
    }

    /// The S3 credential pair of backend `name`.
    fn s3_pair(cfg: &Config, name: &str) -> (Option<String>, Option<String>) {
        match &cfg
            .backends
            .iter()
            .find(|b| b.name == name)
            .unwrap()
            .backend
        {
            BackendConfig::S3 {
                access_key_id,
                secret_access_key,
                ..
            } => (access_key_id.clone(), secret_access_key.clone()),
            other => panic!("expected S3, got {other:?}"),
        }
    }

    /// The merged restore (config.yaml, then secrets.json over it, in one
    /// prepare) keeps the precedence of the two writes it replaced: a literal in
    /// config.yaml that equals a secret env value stays (as that reference); any
    /// other literal yields to secrets.json; a masked slot takes secrets.json.
    #[test]
    fn the_merged_restore_keeps_the_two_step_precedence() {
        let s3 = |name: &str, pair: &str| {
            format!("    - {{ name: {name}, type: s3, endpoint: 'https://{name}.example.test', region: eu-test-1{pair} }}\n")
        };
        let doc = |b: &str, c: &str, d: &str| {
            format!(
                "storage:\n  default_backend: a\n  backends:\n    - {{ name: a, type: filesystem, path: /srv/a }}\n{}{}{}",
                s3("b", b),
                s3("c", c),
                s3("d", d)
            )
        };
        let running = Config::from_yaml_str(&doc(
            ", access_key_id: KB, secret_access_key: RUN-B",
            ", access_key_id: KC, secret_access_key: RUN-C",
            ", access_key_id: KD, secret_access_key: RUN-D",
        ))
        .unwrap();
        // b: a literal equal to a secret env value; c: another literal; d: masked.
        let backup = doc(
            ", access_key_id: KB, secret_access_key: ENV-SECRET-VALUE",
            ", access_key_id: KC, secret_access_key: LITERAL-C",
            ", access_key_id: KD",
        );
        let pair = |k: &str, s: &str| SecretsStorage {
            access_key_id: Some(k.into()),
            secret_access_key: Some(s.into()),
        };
        let secrets = BackupSecrets {
            storage_backends: BTreeMap::from([
                ("b".into(), pair("KB", "FILE-B")),
                ("c".into(), pair("KC", "FILE-C")),
                ("d".into(), pair("KD", "FILE-D")),
            ]),
            ..Default::default()
        };
        let env =
            |name: &str| (name == "DGP_SECRET_ACCESS_KEY").then(|| "ENV-SECRET-VALUE".to_string());
        let (text, extra) =
            hydrate_restore_doc(&backup, Some(&secrets), &env, &running.env_refs).unwrap();
        let mut known = running.env_refs.clone();
        known.merge(extra.clone());
        let (incoming, warnings) =
            crate::api::admin::config::parse_restore_document(&text, &known).unwrap();
        let doc = crate::api::admin::config::RestoreDocument {
            yaml: &text,
            incoming,
            warnings,
            extra_env: &extra,
        };
        let mut plan = BootstrapRestore::Keep;
        let merged = crate::api::admin::config::prepared_restore_config(
            &running,
            Some(doc),
            Some(|cfg: &mut Config| secrets_edit(cfg, &secrets, None, &mut plan)),
        )
        .unwrap();
        assert_eq!(
            s3_pair(&merged, "b").1.as_deref(),
            Some("ENV-SECRET-VALUE"),
            "the env-sourced literal stays"
        );
        assert!(
            merged
                .env_refs
                .template_at("/backends/[b]/secret_access_key")
                .is_some(),
            "and stays a reference"
        );
        assert_eq!(s3_pair(&merged, "c").1.as_deref(), Some("FILE-C"));
        assert_eq!(s3_pair(&merged, "d").1.as_deref(), Some("FILE-D"));
    }

    /// U3: the password a failed restore puts back.
    #[test]
    fn a_failed_restore_puts_back_only_the_hash_it_installed() {
        let installed = ("H-NEW".to_string(), "H-OLD".to_string());
        assert_eq!(password_put_back(Some(&installed), "H-NEW"), Some("H-OLD"));
        // A password change came after the install: it stays.
        assert_eq!(password_put_back(Some(&installed), "H-OTHER"), None);
        // Nothing installed (preserve-bootstrap, or the same hash): nothing put back.
        assert_eq!(password_put_back(None, "H-NEW"), None);
    }

    /// B6: the IAM rollback is decided by the modes the restore committed.
    #[test]
    fn the_iam_rollback_follows_the_committed_modes() {
        use crate::config_sections::IamMode::{Declarative, Gui};
        assert!(iam_rollback_needed(Gui, Declarative, false));
        assert!(iam_rollback_needed(Gui, Gui, true));
        assert!(!iam_rollback_needed(Gui, Gui, false));
        assert!(!iam_rollback_needed(Declarative, Declarative, false));
        assert!(!iam_rollback_needed(Declarative, Gui, false));
    }

    /// A backup taken during a job whose route key is a `${env:…}` reference restores
    /// after the job ended: the route is not applied, the bucket keeps its reference.
    #[test]
    fn a_backup_with_a_route_key_by_reference_restores_after_the_job() {
        const KEY: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
        let bucket = "    releases:\n      encryption:\n        mode: aes256-gcm-proxy\n        key: ${env:BUCKET_KEY}\n        key_id: x\n";
        let head = "storage:\n  filesystem: ./data\n  buckets:\n";
        let lookup = |n: &str| (n == "BUCKET_KEY").then(|| KEY.to_string());
        let running = Config::from_template_with(&format!("{head}{bucket}"), &lookup).unwrap();
        let backup = format!(
            "{head}{bucket}{}",
            bucket.replace("    releases:", "    __dgmigrate_releases_0:")
        );
        let (text, extra) = hydrate_restore_doc(&backup, None, &lookup, &running.env_refs)
            .expect("the route reference is admitted");
        let mut known = running.env_refs.clone();
        known.merge(extra.clone());
        let (incoming, warnings) =
            crate::api::admin::config::parse_restore_document(&text, &known).unwrap();
        let doc = crate::api::admin::config::RestoreDocument {
            yaml: &text,
            incoming,
            warnings,
            extra_env: &extra,
        };
        let merged = crate::api::admin::config::prepared_restore_config(
            &running,
            Some(doc),
            None::<fn(&mut Config)>,
        )
        .unwrap();
        assert!(!merged.buckets.contains_key("__dgmigrate_releases_0"));
        assert_eq!(merged.buckets["releases"], running.buckets["releases"]);
    }

    /// U2: a refused restore carries its rows under the `/config/apply` names, and
    /// a refusal without rows carries none.
    #[tokio::test]
    async fn a_refused_restore_names_its_rows_as_the_apply_does() {
        let row_cfg = |path: &str| {
            Config::from_yaml_str(&format!(
                "storage:\n  backends:\n    - {{ name: default, type: filesystem, path: {path} }}\n"
            ))
            .unwrap()
        };
        let rows = row_cfg("/srv/new").storage_changes(&row_cfg("/srv/old"));
        assert!(!rows.is_empty());
        let refusal = crate::api::admin::config::RestoreRefusal {
            step: crate::api::admin::config::RestoreStep::Commit,
            status: StatusCode::UNPROCESSABLE_ENTITY,
            error: "config refused".into(),
            downgrades: Vec::new(),
            storage: Some(crate::config::StorageRefusal {
                storage_changes: rows,
                storage_confirm_all: "all@abc".into(),
            }),
            open_access: Some(Box::new(crate::config::OpenAccessChange {
                token: "open-unless-restored-users".into(),
                level: Some("open-unless-restored-users"),
                before: "closed",
                after: "open",
                public: Vec::new(),
                admission: false,
            })),
        };
        let resp = refused_restore(refusal, true).into_response();
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let body = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["storage_confirm_all"], "all@abc", "{v}");
        assert_eq!(v["storage_changes"][0]["token"], "backend:default", "{v}");
        assert_eq!(v["stage"], "apply_config_yaml");
        assert_eq!(
            v["open_access"]["token"], "open-unless-restored-users",
            "{v}"
        );
        assert!(v.get("encryption_downgrades").is_none(), "{v}");
        let plain = crate::api::admin::config::RestoreRefusal {
            step: crate::api::admin::config::RestoreStep::Secrets,
            status: StatusCode::BAD_REQUEST,
            error: "config refused: x".into(),
            downgrades: Vec::new(),
            storage: None,
            open_access: None,
        };
        let resp = refused_restore(plain, true).into_response();
        let body = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(v.get("storage_changes").is_none(), "{v}");
        assert_eq!(v["stage"], "apply_secrets");
    }
}
