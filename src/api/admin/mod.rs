// SPDX-License-Identifier: BUSL-1.1

//! Admin GUI API handlers (separate from S3 SigV4 auth).

mod audit;
mod auth;
pub(crate) mod backends;
mod backup;
pub(crate) mod bucket_encryption_view;
pub(crate) mod bucket_scan;
mod config;
pub mod csrf;
mod delta_efficiency;
mod error;
mod event_outbox;
pub mod external_auth;
pub(crate) mod extract;
pub(crate) mod filter_preview;
mod job_runs;
pub(crate) mod job_start;
pub use filter_preview::filter_preview as jobs_filter_preview;
pub use job_runs::list_runs as jobs_run_list;
#[cfg(test)]
mod bodies_tests;
mod groups;
mod held;
#[cfg(test)]
mod iam_bodies_tests;
pub(crate) mod jobs;
mod lifecycle;
mod logs;
pub(crate) mod maintenance;
pub(crate) mod object_search;
pub(crate) mod objects;
mod path_guard;
pub(crate) use path_guard::AdminObjectPath;
pub(crate) mod replication;
pub(crate) mod row_version;
mod scanner;
mod sessions;
#[cfg(test)]
mod staging_route_restore_tests;
pub(crate) mod storage;
#[cfg(test)]
mod transient_listing_tests;
pub(crate) mod users;
mod versions;

use parking_lot::RwLock;
use std::sync::Arc;
use tracing_subscriber::EnvFilter;

use crate::api::handlers::AppState;
use crate::config::SharedConfig;
use crate::config_db::{ConfigDb, JobsDb};
use crate::config_db_sync::ConfigDbSync;
use crate::iam::external_auth::ExternalAuthManager;
use crate::iam::SharedIamState;
use crate::rate_limiter::RateLimiter;
use crate::session::SessionStore;

pub use error::AdminError;

// Re-export everything so external code doesn't need import changes.
pub use audit::{get_audit, get_encryption_witness, publish_encryption_witness};
pub use auth::SessionActor;
pub(crate) use auth::SessionWriter;
pub use auth::{
    browser_session_connect, check_session, clear_s3_session_creds, get_s3_session_creds, login,
    login_as, logout, open_browser_connect, require_admin_gui_session, require_bulk_session,
    require_metrics_access, require_not_declarative, require_session, resolve_iam_identity,
    set_s3_session_creds, whoami, BrowserSessionConnectRequest, LoginAsRequest, LoginResponse,
    OpenBrowserConnectRequest, ResolveIamIdentityRequest, SessionResponse, WhoamiResponse,
};
pub use backends::{
    bucket_encryption_preview, create_backend, create_bucket_on_backend, delete_backend,
    legacy_key_usage, list_backends, list_bucket_origins, probe_backend, probe_backend_capability,
};
pub use backup::{export_backup, import_backup, MAX_IMPORT_BODY_BYTES};
pub use config::{
    apply_config_doc, apply_declarative_iam, apply_setup, change_password, config_defaults,
    export_config, export_declarative_iam, get_config, get_section, install_config_version_key,
    put_section, recover_db, remove_bootstrap_credentials, reset_sync_floor, sync_now, sync_status,
    test_s3_connection, trace_config, trace_config_get, validate_config_doc,
    validate_declarative_iam, validate_section, validate_setup, BackendInfoResponse,
    ConfigApplyResponse, ConfigDocumentRequest, ConfigResponse, ConfigValidateResponse,
    PasswordChangeRequest, PasswordChangeResponse, SectionApplyResponse, SyncFloorResetResponse,
    SyncNowResponse, TestS3Request, TestS3Response, TraceRequest, TraceResolved, TraceResponse,
};
pub(crate) use config::{apply_config_transition, TransitionCtx};
pub use delta_efficiency::{
    classify_deltaspace, get_delta_efficiency, verify_delta_efficiency, Efficiency,
};
pub use event_outbox::{
    delivery_test as event_delivery_test, list as event_outbox_list,
    purge_failed as event_outbox_purge_failed, requeue_many as event_outbox_requeue_many,
    requeue_one as event_outbox_requeue_one, EventOutboxQuery, EventOutboxResponse,
    RequeueEventOutboxRequest, RequeueEventOutboxResponse,
};
pub use groups::{
    add_group_member, clone_group, create_group, delete_group, list_groups, remove_group_member,
    update_group, AddGroupMemberRequest, CloneGroupRequest, CreateGroupRequest, UpdateGroupRequest,
};
pub use held::{discard_held_row, list_held_rows, restore_held_row};
pub use job_start::{start_job as jobs_start, MAX_JOB_START_BODY_BYTES};
pub use jobs::{
    get_job as jobs_get, job_action as jobs_action, job_failures as jobs_failures,
    job_preview as jobs_preview, job_preview_status as jobs_preview_status, job_runs as jobs_runs,
    job_verify_status as jobs_verify_status, list_jobs as jobs_list,
};
pub use logs::{get_logs, get_logs_stream};
pub use maintenance::bucket_status as maintenance_bucket_status;
pub use object_search::search_objects;
pub use objects::{cancel_bulk_job, download_zip, get_bulk_job, list_all as list_all_objects};
pub use scanner::{get_all_usage, get_bucket_usage};
pub use sessions::{list_sessions, revoke_session, revoke_user_sessions};
pub use storage::{cleanup_cache, cleanup_uploads, storage_status};
pub use users::{
    clone_user, create_user, delete_user, get_canned_policies, list_users, rotate_user_keys,
    set_users_enabled, update_user, CloneUserRequest, CreateUserRequest, RotateKeysRequest,
    UpdateUserRequest,
};
pub use versions::versions;

/// Type alias for the tracing reload handle.
pub type LogReloadHandle =
    tracing_subscriber::reload::Handle<EnvFilter, tracing_subscriber::Registry>;

/// Shared state for admin API routes.
pub struct AdminState {
    pub password_hash: RwLock<String>,
    pub sessions: Arc<SessionStore>,
    pub config: SharedConfig,
    /// Absolute path of the config file the server was started with, if any.
    /// When present, this is the authoritative target for config persistence —
    /// the admin API must not silently write to a different file resolved via
    /// `DGP_CONFIG` or the default-search-paths list. `None` means the server
    /// started with neither `--config` nor any file found on the search path,
    /// and any persist attempt should fall back to the canonical default.
    pub config_file_path: Option<String>,
    pub log_reload: LogReloadHandle,
    pub s3_state: Arc<AppState>,
    pub iam_state: SharedIamState,
    /// Encrypted config database for IAM users (None in legacy/open-access mode).
    pub config_db: Option<Arc<tokio::sync::Mutex<ConfigDb>>>,
    /// The node-local jobs database (job state, run history, outbox). Not
    /// synced. `None` when the config DB is `None` or has a key mismatch.
    pub jobs_db: Option<Arc<tokio::sync::Mutex<JobsDb>>>,
    /// Per-IP rate limiter for login endpoints and auth failures.
    pub rate_limiter: RateLimiter,
    /// S3 sync for the config database (None if DGP_CONFIG_SYNC_BUCKET is not set).
    pub config_sync: Option<Arc<ConfigDbSync>>,
    /// True if the bootstrap password hash doesn't match the existing config DB.
    /// When set, config sync is blocked and a recovery wizard is shown in the GUI.
    pub config_db_mismatch: bool,
    /// External authentication manager (OAuth/OIDC). None if no providers configured.
    pub external_auth: Option<Arc<ExternalAuthManager>>,
    /// Public prefix snapshot for unauthenticated read-only access. Hot-swappable.
    pub public_prefix_snapshot: crate::bucket_policy::SharedPublicPrefixSnapshot,
    /// Admission chain — pre-auth request gating. Hot-swappable via
    /// `arc_swap::ArcSwap`; readers call `load_full()` lock-free. Rebuilt
    /// whenever the bucket policy set changes (which is what the chain is
    /// currently derived from). See [`crate::admission`] for the type
    /// shape and evaluator.
    pub admission_chain: crate::admission::SharedAdmissionChain,
    /// The job plane (jobs DB + coordination lease), `Some` exactly when
    /// `jobs_db` is. See [`JobPlane`].
    pub job_plane: Option<JobPlane>,
}

/// What the job handlers (run-now, verify start, delete, kill) need: the jobs DB
/// that holds the job rows AND the coordination lease the schedulers take
/// (S3 when a coordination bucket is configured, else node-local SQLite).
/// One value, so a handler never holds one without the other and never
/// builds its own `LocalLease` fallback: the node-local SQLite check alone is
/// blind to a scheduler that holds the S3 lease (H14/H29/H48). Built once at
/// startup; `db` is the same `Arc` as [`AdminState::jobs_db`].
#[derive(Clone)]
pub struct JobPlane {
    pub db: Arc<tokio::sync::Mutex<JobsDb>>,
    pub lease: Arc<crate::coordination::DynCoordinationLease<'static>>,
    /// Pauses and kills across instances, `Some` exactly with an S3 lease.
    pub peers: Option<Arc<crate::coordination::PeerControl>>,
}

#[cfg(test)]
impl AdminState {
    /// An admin state over a filesystem engine in `dir`: no config DB, no jobs
    /// DB, no external auth, open access. For a test that calls a handler.
    pub(crate) async fn for_tests(dir: &std::path::Path) -> Arc<Self> {
        let cfg = crate::config::Config::from_yaml_str(&format!(
            "storage:\n  filesystem: {}\n",
            dir.display()
        ))
        .unwrap();
        let engine = crate::deltaglider::DynEngine::new(&cfg, None)
            .await
            .unwrap();
        let (_layer, log_reload) = tracing_subscriber::reload::Layer::<
            EnvFilter,
            tracing_subscriber::Registry,
        >::new(EnvFilter::new("off"));
        let rate_limiter = RateLimiter::from_tuning(&cfg.tuning);
        Arc::new(Self {
            password_hash: RwLock::new(String::new()),
            sessions: Arc::new(SessionStore::new()),
            config_file_path: None,
            log_reload,
            s3_state: AppState::for_tests(engine),
            iam_state: Arc::new(arc_swap::ArcSwap::from_pointee(
                crate::iam::IamState::Disabled,
            )),
            config_db: None,
            jobs_db: None,
            rate_limiter,
            config_sync: None,
            config_db_mismatch: false,
            external_auth: None,
            public_prefix_snapshot: Arc::new(arc_swap::ArcSwap::from_pointee(
                crate::bucket_policy::PublicPrefixSnapshot::from_config(&cfg.buckets),
            )),
            admission_chain: crate::admission::build_shared_chain_from_parts(
                &Default::default(),
                &[],
            ),
            job_plane: None,
            config: cfg.into_shared(),
        })
    }
}

impl AdminState {
    /// The gate on the IAM index for the admin surface
    /// ([`crate::coordination::CoordinationStatus::credential_view`]): a
    /// credential, a login or a principal is judged only against the view.
    pub(crate) fn credential_view<'a>(
        &self,
        iam: &'a crate::iam::IamState,
    ) -> Result<&'a crate::iam::IamState, crate::coordination::status::IamUnconfirmed> {
        self.s3_state.coordination.credential_view(iam)
    }

    /// The job plane, or 503 when this instance has no jobs DB.
    pub(crate) fn job_plane(&self) -> Result<&JobPlane, AdminError> {
        self.job_plane.as_ref().ok_or_else(AdminError::no_jobs_db)
    }
}

/// Outcome of an awaited config-sync push (see [`push_config_sync_now`]).
pub(crate) enum SyncPush {
    /// No sync bucket configured on this instance.
    Disabled,
    /// Blocked: config DB key mismatch (recovery required).
    BlockedMismatch,
    /// The local DB is durably in S3 (possibly after reconcile retries).
    Uploaded,
    Failed(String),
}

/// Push the config DB to S3 NOW, awaited, with reconcile-then-retry on CAS
/// conflicts. Callers that must report durability (session revocation) await
/// this; fire-and-forget callers go through [`trigger_config_sync`].
pub(crate) async fn push_config_sync_now(state: &Arc<AdminState>) -> SyncPush {
    if state.config_db_mismatch {
        tracing::warn!("Config sync blocked — the config DB key does not open the config DB (recovery required)");
        return SyncPush::BlockedMismatch;
    }
    let Some(sync) = state.config_sync.as_ref() else {
        return SyncPush::Disabled;
    };
    match crate::config_db_sync::upload_with_reconcile(
        sync,
        &state.config_db,
        sync.db_key(),
        &state.iam_state,
        &state.external_auth,
        Some(&state.sessions),
        "admin push",
    )
    .await
    {
        Ok(()) => SyncPush::Uploaded,
        Err(e) => SyncPush::Failed(e.to_string()),
    }
}

/// Admit a bucket name for an admin request (the name came as a raw
/// string, not an [`path_guard::AdminBucket`]): `403` when it is the
/// coordination bucket (`config_sync_bucket`). It holds the synced IAM
/// database, the leases and the locks, so no admin job, scan or bulk
/// operation may read or rewrite it. Admin endpoints bypass the S3 request
/// gate; `AdminBucket::admit` and this are their one way to a bucket name.
pub(crate) fn admit_bucket(
    state: &AdminState,
    bucket: &str,
) -> Result<crate::bucket_policy::ClientBucket, AdminError> {
    state
        .s3_state
        .engine
        .load()
        .bucket_policy_registry()
        .client_bucket(bucket)
        .map_err(AdminError::forbidden)
}

/// THE existence check of an admin request that names a bucket: a bucket that no backend has is the
/// caller's 404 (the one mapping of [`crate::storage::StorageError::BucketNotFound`]), never a 500.
pub(crate) async fn require_bucket(state: &AdminState, bucket: &str) -> Result<(), AdminError> {
    use crate::storage::StorageBackend;
    // A name no backend takes is the request's fault: a plain 400, no backend request.
    if let Err(why) = crate::security::validate_bucket_name(bucket) {
        return Err(AdminError::invalid(format!(
            "The bucket name \"{bucket}\" is not valid. {why}"
        )));
    }
    let engine = state.s3_state.engine.load_full();
    match engine.storage().head_bucket(bucket).await {
        Ok(true) => Ok(()),
        Ok(false) => Err(crate::storage::StorageError::BucketNotFound(bucket.to_string()).into()),
        Err(e) => Err(e.into()),
    }
}

/// Middleware: a state-changing admin request runs to its end even when the
/// client disconnects. hyper drops the handler future with the connection,
/// and a mutation cut halfway (a config persisted but neither committed nor
/// rolled back, a DB change without its sync push or audit entry, a rebuilt
/// DB without the live provider set) is worse than a finished one that
/// nobody reads. The request runs in a spawned task; this future only waits
/// for it. Reads (and the SSE streams) are not spawned.
pub async fn run_to_completion(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::http::Method;
    use axum::response::IntoResponse;
    if matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS) {
        return next.run(req).await;
    }
    match crate::audit::spawn_in_request_scope(next.run(req)).await {
        Ok(response) => response,
        Err(e) => AdminError::internal(format!("admin request task failed: {e}")).into_response(),
    }
}

/// Trigger an async config DB upload to S3 if sync is enabled.
/// Spawns a background task so the caller is not blocked.
/// No-op when config_db_mismatch is true (prevents overwriting good DB with empty one).
pub(crate) fn trigger_config_sync(state: &Arc<AdminState>) {
    if state.config_db_mismatch {
        tracing::warn!("Config sync blocked — the config DB key does not open the config DB (recovery required)");
        return;
    }
    let Some(sync) = state.config_sync.as_ref() else {
        return;
    };
    // A running worker uploads this change after its current upload.
    let Some(worker) = sync.trigger_upload() else {
        return;
    };
    let (state, sync) = (Arc::clone(state), Arc::clone(sync));
    tokio::spawn(async move {
        let _ = crate::config_db_sync::run_upload_worker(
            worker,
            &sync,
            &state.config_db,
            sync.db_key(),
            &state.iam_state,
            &state.external_auth,
            Some(&state.sessions),
            "admin push",
        )
        .await;
    });
}

/// Run a synchronous operation against the locked config DB.
///
/// Wraps the boilerplate that otherwise repeats in every admin IAM
/// handler: "pull the Option<Arc<Mutex<ConfigDb>>> out of the state
/// or return 404, lock it, run the op, on error log it and return its
/// status (`From<ConfigDbError>` for [`AdminError`])."
///
/// Post-mutation hooks (`rebuild_external_auth`, `rebuild_iam_index`,
/// `trigger_config_sync`, `audit_log`) stay explicit at the handler
/// level — they're called AFTER the lock is released and the order
/// between them matters, so hiding them behind this helper would
/// trade one kind of boilerplate for another. The important gain
/// here is a uniform "no DB" / "DB error" contract.
///
/// `op_label` is the noun that appears in the error log if the
/// closure returns `Err` — e.g. `"load auth providers"` produces
/// `Failed to load auth providers: <err>`.
///
/// # Example
///
/// ```ignore
/// pub async fn list_providers(
///     State(state): State<Arc<AdminState>>,
/// ) -> Result<impl IntoResponse, AdminError> {
///     let providers = with_config_db(&state, "load auth providers", |db| {
///         db.load_auth_providers()
///     })
///     .await?;
///     Ok(Json(providers))
/// }
/// ```
pub(crate) async fn with_config_db<T, F>(
    state: &Arc<AdminState>,
    op_label: &str,
    f: F,
) -> Result<T, AdminError>
where
    F: FnOnce(&ConfigDb) -> Result<T, crate::config_db::ConfigDbError>,
{
    let db = state
        .config_db
        .as_ref()
        .ok_or_else(AdminError::no_config_db)?;
    let db = db.lock().await;
    f(&db).map_err(|e| {
        let e = AdminError::from(e);
        if e.status_code().is_server_error() {
            tracing::error!("Failed to {op_label}: {}", e.message());
        } else {
            tracing::warn!("Failed to {op_label}: {}", e.message());
        }
        e
    })
}

/// [`with_config_db`] for the node-local jobs DB.
pub(crate) async fn with_jobs_db<T, F>(
    state: &Arc<AdminState>,
    op_label: &str,
    f: F,
) -> Result<T, AdminError>
where
    F: FnOnce(&JobsDb) -> Result<T, crate::config_db::ConfigDbError>,
{
    let db = state.jobs_db.as_ref().ok_or_else(AdminError::no_jobs_db)?;
    let db = db.lock().await;
    f(&db).map_err(|e| {
        let e = AdminError::from(e);
        if e.status_code().is_server_error() {
            tracing::error!("Failed to {op_label}: {}", e.message());
        } else {
            tracing::warn!("Failed to {op_label}: {}", e.message());
        }
        e
    })
}

/// Admin audit log helper — delegates to `crate::audit::audit_log` with empty bucket/path.
/// Exists to avoid passing `"", ""` at every admin API call site.
pub(crate) fn audit_log(
    action: &str,
    admin_user: &str,
    target: &str,
    headers: &axum::http::HeaderMap,
) {
    crate::audit::audit_log(action, admin_user, target, headers, "", "");
}

/// [`audit_log`] for an admin-API event without a verified admin GUI session
/// (a failed login, a refused connect): anyone can repeat it, so it is
/// traffic and never evicts a record. `user` is the real name when one is known.
pub(crate) fn audit_log_traffic(
    action: &str,
    user: &str,
    target: &str,
    headers: &axum::http::HeaderMap,
) {
    crate::audit::audit_traffic(action, user, target, headers, "", "");
}

/// [`audit_log`] for a bulk object route: a record for an admin GUI session,
/// traffic for a browser or open-access session (see `auth::bulk_is_record`).
pub(crate) fn audit_log_bulk(
    session: &auth::BulkSession,
    action: &str,
    user: &str,
    target: &str,
    headers: &axum::http::HeaderMap,
) {
    if auth::bulk_is_record(session) {
        audit_log(action, user, target, headers);
    } else {
        audit_log_traffic(action, user, target, headers);
    }
}

/// Audit target for an IAM row: `name (id N)`, or `id N` when the name is
/// unknown. A bare id says nothing once the row is deleted.
pub(crate) fn named_target(name: Option<&str>, id: i64) -> String {
    match name {
        Some(n) => format!("{n} (id {id})"),
        None => format!("id {id}"),
    }
}

/// Common password validation for both admin API and CLI.
/// Returns `Ok(())` if valid, `Err(message)` if invalid.
pub fn validate_password(password: &str) -> Result<(), &'static str> {
    if password.len() < 12 {
        return Err("Password must be at least 12 characters");
    }
    if password.len() > 128 {
        return Err("Password too long (max 128 characters)");
    }

    // Top 20 common passwords (12+ chars to match minimum length)
    const COMMON_PASSWORDS: &[&str] = &[
        "password1234",
        "123456789012",
        "admin1234567",
        "admin123456!",
        "password1234!",
        "qwerty123456",
        "letmein12345",
        "welcome12345",
        "monkey1234567",
        "dragon1234567",
        "master1234567",
        "1234567890ab",
        "changeme1234",
        "password12345",
        "adminadminadmin",
        "abcdefghijkl",
        "aaaaaaaaaaaa",
        "123456789abc",
        "passw0rd1234",
        "p@ssword1234",
    ];

    let lower = password.to_lowercase();
    if COMMON_PASSWORDS.iter().any(|p| lower == *p) {
        return Err("Password is too common");
    }

    Ok(())
}
