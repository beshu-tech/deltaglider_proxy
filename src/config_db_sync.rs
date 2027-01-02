// SPDX-License-Identifier: BUSL-1.1

//! S3 sync for the IAM config database.
//!
//! When `DGP_CONFIG_SYNC_BUCKET` is set, the encrypted config DB file is
//! synchronized to/from S3 (default key `.deltaglider/config.db`, override
//! with `DGP_CONFIG_SYNC_KEY`). This enables
//! multi-instance deployments to share IAM state.
//!
//! - On startup: download from S3 if the ETag differs from the local copy.
//! - After IAM mutations: upload the local DB to S3.
//! - Every 5 minutes: poll S3 ETag and download if changed.

use aws_credential_types::Credentials;
use aws_sdk_s3::config::BehaviorVersion;
use aws_sdk_s3::primitives::ByteStream;
use aws_sdk_s3::Client;
use rand::RngExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::{Mutex, RwLock};
use tracing::{debug, info, warn};

// The classifier input lives next to the classifier (coordination::cas).
pub(crate) use crate::coordination::cas::{is_not_implemented, is_object_absent, sdk_error_signal};

use crate::config::BackendConfig;
use crate::config_db::ConfigDb;
use crate::iam::external_auth::ExternalAuthManager;
use crate::iam::{IamIndex, IamState, SharedIamState};

/// Default S3 object key for the config database file (override with `DGP_CONFIG_SYNC_KEY`).
pub const DEFAULT_CONFIG_SYNC_OBJECT_KEY: &str = ".deltaglider/config.db";

/// Synchronizes the encrypted config DB file to/from S3.
/// A validated, downloaded peer DB awaiting an IAM merge. The caller merges the
/// IAM tables out of `temp_path`, deletes it, and — only on success — calls
/// `commit_downloaded_etag(etag)` so a failed merge re-downloads next poll.
pub struct DownloadedDb {
    pub temp_path: std::path::PathBuf,
    pub etag: Option<String>,
    /// The copy opened only with a fallback key and was re-encrypted for the
    /// merge: the synced object is still under the old key, so it must be
    /// uploaded again (under the primary key) after the merge.
    pub migrated: bool,
}

/// The schema version of a downloaded copy as the peer wrote it, read with
/// the keys a synced copy may open with, before any migration. `None` when
/// none of them opens it.
pub(crate) fn peer_schema_version(
    path: &std::path::Path,
    keys: &crate::config_db::ConfigDbKeys,
) -> Result<Option<i32>, crate::config_db::ConfigDbError> {
    for k in std::iter::once(&keys.primary).chain(keys.fallbacks.iter().map(|(_, k)| k)) {
        if let Some(v) = crate::config_db::probe_schema_version(path, k.expose())? {
            return Ok(Some(v));
        }
    }
    Ok(None)
}

/// Why an upload failed: a CAS conflict (peer wrote concurrently — reconcile
/// and retry) vs anything else (transport, permissions, empty DB, ...).
#[derive(Debug)]
pub enum UploadError {
    Conflict,
    /// This node synced before and knows no copy: it reads the bucket and never creates one.
    NoCopyKnown,
    /// The copy that `If-Match` named is gone: no retry until the copy is back.
    CopyGone(String),
    Other(String),
}

/// The precondition of the one upload PUT: a create needs a [`FirstCopy`].
mod put_condition {
    /// What the PUT replaces: the copy this node last read, or nothing (the first copy).
    pub(super) enum PutCondition {
        Replace(String),
        Create(FirstCopy),
    }

    /// Proof that this node never synced with the target; only [`FirstCopy::of`] makes one.
    pub(super) struct FirstCopy(());

    impl FirstCopy {
        /// Pure: a node with a merge base, or a record that it synced, never creates the copy.
        pub(super) fn of(base_present: bool, synced_before: bool) -> Option<Self> {
            (!base_present && !synced_before).then_some(FirstCopy(()))
        }
    }
}
use put_condition::{FirstCopy, PutCondition};

impl std::fmt::Display for UploadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UploadError::Conflict => {
                write!(
                    f,
                    "upload conflict: remote config DB changed since last sync"
                )
            }
            UploadError::NoCopyKnown => write!(
                f,
                "this instance synced before and knows no synced copy: it writes no new copy"
            ),
            UploadError::CopyGone(e) | UploadError::Other(e) => write!(f, "{e}"),
        }
    }
}

/// `1` while the config sync is healthy (see [`SyncStatus::healthy`]), `0`
/// while a pull or a push fails or an upload is parked. Registered on
/// `/_/metrics` by `Metrics::new`.
pub static SYNC_HEALTHY: std::sync::LazyLock<prometheus::IntGauge> =
    std::sync::LazyLock::new(|| {
        let g = prometheus::IntGauge::new(
            "deltaglider_config_sync_healthy",
            "1 when the config DB sync last pulled and pushed without error and no upload \
             is parked (always 1 without a sync bucket)",
        )
        .expect("valid metric");
        // Without a sync bucket there is nothing to diverge.
        g.set(1);
        g
    });

/// What the sync saw last; `GET /_/api/admin/config/sync` reads it.
#[derive(Debug, Clone, Default)]
struct SyncHealth {
    last_pull_ok_at: Option<i64>,
    last_push_ok_at: Option<i64>,
    pull_error: Option<String>,
    push_error: Option<String>,
    last_error_at: Option<i64>,
    /// When a pull that the store answered but this node refuses was last
    /// logged as an error ([`refusal_log_due`]).
    last_refusal_log_at: Option<i64>,
    iam_mode_conflict: Option<String>,
    /// The ETag of the copy whose IAM mode conflict was last audited: one
    /// entry per copy, not one per poll.
    iam_mode_conflict_etag: Option<String>,
}

/// Why a pull did not merge a copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullFailure {
    /// The store did not answer, or its answer was no copy (a transport
    /// error, a refusal of the request, a read that failed).
    NoAnswer,
    /// The copy in the store comes from a newer release (after a downgrade).
    RemoteSchemaNewer,
    /// The copy in the store is below schema v29 (a release before 2.2). A
    /// v29, v30 or v31 copy moves to v32 on the downloaded temp file and merges.
    RemoteSchemaOlder,
    /// The copy is older than the last one this node merged.
    RefusedAsRollback,
    /// The copy cannot be read or opened, or the merge failed.
    Other,
}

/// Pure: does this pull outcome CONFIRM the local IAM database? Yes when the
/// store answered and this release can do nothing better with its copy than
/// keep the local database: a copy from a newer or an older release, or one
/// refused as a rollback. Then the local database is the best one this release has, and
/// holding the node unready would keep the whole fleet out of service for a
/// copy that no retry changes. No answer from the store, a copy that cannot
/// be read, a wrong key and a failed merge all leave it unconfirmed.
pub fn pull_failure_confirms_local_db(failure: PullFailure) -> bool {
    matches!(
        failure,
        PullFailure::RemoteSchemaNewer
            | PullFailure::RemoteSchemaOlder
            | PullFailure::RefusedAsRollback
    )
}

/// Pure: the kind of a merge error. A copy refused by SYNC GENERATION is a
/// rollback that confirms the local database.
pub fn merge_failure_kind(error: &crate::config_db::ConfigDbError) -> PullFailure {
    use crate::config_db::ConfigDbError;
    match error {
        ConfigDbError::RollbackRefused { .. } => PullFailure::RefusedAsRollback,
        _ => PullFailure::Other,
    }
}

/// Why `reopen_and_rebuild_iam` did not apply a downloaded copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeError {
    pub failure: PullFailure,
    pub message: String,
}

impl std::fmt::Display for MergeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Any other failure of the rebuild is not a verdict on the copy.
impl From<String> for MergeError {
    fn from(message: String) -> Self {
        Self {
            failure: PullFailure::Other,
            message,
        }
    }
}

/// How often a refusal that confirms the local database is logged as an
/// error (it repeats at every poll).
const REFUSAL_LOG_EVERY_SECS: i64 = 10 * 60;

/// How long a HEAD of the synced copy stands in for a new one ([`ConfigDbSync::upload_can_land`]).
const COPY_SEEN_FRESH: std::time::Duration = std::time::Duration::from_secs(10);

/// Pure: is the next error log of a refused copy due?
pub fn refusal_log_due(last: Option<i64>, now: i64) -> bool {
    last.is_none_or(|t| now.saturating_sub(t) >= REFUSAL_LOG_EVERY_SECS)
}

/// The sync state an operator needs to see that multi-instance IAM diverges.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SyncStatus {
    /// Unix time of the last pull that ended current (merged, or no change).
    pub last_pull_ok_at: Option<i64>,
    /// Unix time of the last successful upload.
    pub last_push_ok_at: Option<i64>,
    /// Why the last pull failed (a download error, or a merge that refused
    /// or failed); `None` after a successful pull.
    pub pull_error: Option<String>,
    /// Why the last upload failed after its retries; `None` after a success.
    pub push_error: Option<String>,
    pub last_error_at: Option<i64>,
    /// A local change that the peers do not have is parked for the next poll.
    pub pending_upload: bool,
    /// The merge base exists (without it, the next merge is a union).
    pub base_present: bool,
    /// The last merged copy was written by a node in the other IAM mode
    /// ([`iam_mode_conflict`]); `None` when the modes agree or one is unknown.
    pub iam_mode_conflict: Option<String>,
    pub healthy: bool,
}

/// Pure: healthy = no pull or push error, nothing parked, and no copy of the
/// other IAM mode.
fn sync_is_healthy(
    pull_error: bool,
    push_error: bool,
    pending_upload: bool,
    iam_mode_conflict: bool,
) -> bool {
    !pull_error && !push_error && !pending_upload && !iam_mode_conflict
}

/// Pure: the status text when the copy's writer recorded another IAM mode than
/// this node. A mode that one side did not record (a copy from v32 or older, a
/// node that did not record its mode yet) gives none.
pub fn iam_mode_conflict(
    local: Option<crate::config_sections::IamMode>,
    remote: Option<crate::config_sections::IamMode>,
) -> Option<String> {
    use crate::config_sections::IamMode;
    let name = |m: IamMode| match m {
        IamMode::Gui => "GUI",
        IamMode::Declarative => "declarative",
    };
    match (local, remote) {
        (Some(local), Some(remote)) if local != remote => Some(format!(
            "The sync bucket is also used by instances in {} mode. This instance is {}. All \
             instances that share a sync bucket must run the same IAM mode; rows from the \
             other mode take effect here.",
            name(remote),
            name(local)
        )),
        _ => None,
    }
}

#[path = "upload_coalescer.rs"]
mod upload_coalescer;

/// What the upload worker needs, owned: the worker runs in a task of its own.
pub struct UploadCtx {
    config_db: Option<Arc<Mutex<ConfigDb>>>,
    db_key: String,
    iam_state: SharedIamState,
    external_auth: Option<Arc<ExternalAuthManager>>,
    sessions: Option<Arc<crate::session::SessionStore>>,
}

impl UploadCtx {
    pub fn new(
        config_db: &Option<Arc<Mutex<ConfigDb>>>,
        db_key: &str,
        iam_state: &SharedIamState,
        external_auth: &Option<Arc<ExternalAuthManager>>,
        sessions: Option<&Arc<crate::session::SessionStore>>,
    ) -> Self {
        Self {
            config_db: config_db.clone(),
            db_key: db_key.to_string(),
            iam_state: iam_state.clone(),
            external_auth: external_auth.clone(),
            sessions: sessions.cloned(),
        }
    }
}

pub struct ConfigDbSync {
    /// The one upload worker of this node ([`upload_coalescer`]).
    uploads: Arc<upload_coalescer::UploadCoalescer>,
    s3_client: Client,
    bucket: String,
    object_key: String,
    local_path: PathBuf,
    last_etag: Arc<RwLock<Option<String>>>,
    /// The keys that may open a downloaded copy ([`ConfigDbKeys::for_synced_copy`]).
    /// A download under a fallback key is re-encrypted with the primary key
    /// before the merge.
    db_keys: crate::config_db::ConfigDbKeys,
    /// Set when an upload exhausted its retries; the periodic poll flushes it.
    needs_upload: AtomicBool,
    /// Wakes the periodic sync when an upload is parked ([`run_poll_loop`]).
    park_wake: tokio::sync::Notify,
    /// The parked upload waits for a deleted copy: the poll checks the bucket soon.
    waiting_for_copy: AtomicBool,
    /// The last HEAD of the copy: present or not, and when.
    copy_seen: parking_lot::Mutex<Option<(bool, std::time::Instant)>>,
    /// Serialises this node's own uploads. Two concurrent same-node uploads
    /// (e.g. create-user X then create-user Y in quick succession) each
    /// tokio::spawn `upload_with_reconcile`; without this, they read the DB
    /// file + expected etag independently, one wins the CAS, the other 412s and
    /// its reconcile whole-table-replaces the local IAM with the older remote
    /// blob — silently deleting the just-committed row (X-ray H10). Held across
    /// the whole read→PUT→reconcile→retry sequence so same-node uploads are
    /// strictly ordered; cross-node conflicts still use the reconcile path.
    upload_lock: tokio::sync::Mutex<()>,
    health: parking_lot::Mutex<SyncHealth>,
    /// The process's coordination status ([`Self::with_status`]).
    status: crate::coordination::CoordinationStatus,
    /// What the coordination-bucket validation proved ([`Self::use_profile`]),
    /// shared with the other coordination writers: the upload's
    /// compare-and-swap uses its `If-Match` form. While it is unknown, the
    /// upload fails closed and stays parked.
    profile: crate::coordination::if_match::ProfileCell,
    /// The node-local jobs DB that keeps the generation floor
    /// ([`Self::with_jobs_db`]); `None`: no floor.
    jobs_db: Option<Arc<Mutex<crate::config_db::JobsDb>>>,
    /// What the floor belongs to: endpoint, bucket and object key of this sync.
    floor_target: String,
}

impl ConfigDbSync {
    /// Record a change to upload; the one upload worker (in a task of its own) uploads it.
    pub fn request_upload(self: &Arc<Self>, ctx: UploadCtx, context: &'static str) {
        if let Some(worker) = self.uploads.trigger() {
            upload_coalescer::spawn(self, worker, ctx, context);
        }
    }

    /// Create a new sync instance from the backend config and sync bucket name.
    ///
    /// Uses the same S3 credentials as the storage backend (DGP_BE_AWS_ACCESS_KEY_ID etc).
    /// Returns `None` if the backend is not S3 or credentials are missing.
    pub async fn new(
        backend_config: &BackendConfig,
        sync_bucket: String,
        object_key: String,
        local_path: PathBuf,
        db_keys: crate::config_db::ConfigDbKeys,
    ) -> Result<Self, String> {
        let client = Self::build_client(backend_config).await?;

        // Clean up orphaned .db.tmp* files from previous interrupted downloads
        // (per-download unique suffixes — see download_if_newer).
        if let (Some(dir), Some(stem)) = (local_path.parent(), local_path.file_name()) {
            let prefix = format!("{}.tmp", stem.to_string_lossy());
            if let Ok(entries) = std::fs::read_dir(dir) {
                for e in entries.flatten() {
                    if e.file_name().to_string_lossy().starts_with(&prefix) {
                        let _ = std::fs::remove_file(e.path());
                    }
                }
            }
        }

        // A synced copy opens only with a real key (primary or previous).
        let db_keys = db_keys.for_synced_copy();

        // A park from before a restart comes back with the ETag its change
        // was based on, so the flush can still CAS on top of it.
        let pending = read_pending_marker(&pending_marker_path(&local_path));
        if pending.is_some() {
            warn!(
                "Config DB S3 sync: an upload parked before the restart is pending — \
                 it is flushed before any download"
            );
        }
        let floor_target = format!(
            "{}\0{sync_bucket}\0{object_key}",
            match backend_config {
                BackendConfig::S3 { endpoint, .. } => endpoint.as_deref().unwrap_or(""),
                _ => "",
            }
        );
        let last_etag = Arc::new(RwLock::new(
            pending.as_ref().and_then(|p| p.base_etag.clone()),
        ));
        Ok(Self {
            uploads: Arc::new(upload_coalescer::UploadCoalescer::with_park(
                pending_marker_path(&local_path),
                Arc::clone(&last_etag),
            )),
            s3_client: client,
            bucket: sync_bucket,
            object_key,
            last_etag,
            local_path,
            db_keys,
            needs_upload: AtomicBool::new(pending.is_some()),
            park_wake: tokio::sync::Notify::new(),
            waiting_for_copy: AtomicBool::new(false),
            copy_seen: parking_lot::Mutex::new(None),
            upload_lock: tokio::sync::Mutex::new(()),
            health: parking_lot::Mutex::new(SyncHealth::default()),
            status: Default::default(),
            profile: Default::default(),
            jobs_db: None,
            floor_target,
        })
        .inspect(|s: &Self| s.publish_health())
    }

    /// Use what the validation of the bucket found: the upload sends its
    /// `If-Match` in that dialect.
    pub fn use_profile(&self, profile: crate::coordination::if_match::ConditionalProfile) {
        self.profile.prove(profile);
    }

    /// Read the profile from the process-wide `cell` on every upload (the
    /// production wiring: the background re-probe proves the cell later).
    pub fn with_profile_cell(mut self, cell: crate::coordination::if_match::ProfileCell) -> Self {
        self.profile = cell;
        self
    }

    /// Share the process's coordination status: a pull or an upload that
    /// ends well confirms the local IAM database in it.
    pub fn with_status(mut self, status: crate::coordination::CoordinationStatus) -> Self {
        self.status = status;
        self
    }

    /// Keep the generation floor in the node-local jobs DB: per sync target, the
    /// last generation this node confirmed. It outlives `.sync-base`, never syncs.
    pub fn with_jobs_db(mut self, db: Option<Arc<Mutex<crate::config_db::JobsDb>>>) -> Self {
        self.jobs_db = db;
        self
    }

    /// The generation floor (`0`: none). An unreadable floor fails the pull
    /// instead of reading as "no floor".
    async fn generation_floor(&self) -> Result<i64, String> {
        match &self.jobs_db {
            Some(db) => db
                .lock()
                .await
                .sync_floor(&self.floor_target)
                .map_err(|e| format!("the sync generation floor could not be read: {e}")),
            None => Ok(0),
        }
    }

    /// Raise the floor to `generation` after this node accepted or uploaded it.
    async fn raise_generation_floor(&self, generation: i64) {
        let Some(db) = &self.jobs_db else { return };
        if let Err(e) = db
            .lock()
            .await
            .raise_sync_floor(&self.floor_target, generation)
        {
            warn!("Config DB sync: the generation floor could not be raised to {generation}: {e}");
        }
    }

    /// The operator's reset: drop the floor of this sync target to 0 and delete the merge base,
    /// so the next pull accepts the bucket's copy. The record that this node synced stays (or is
    /// written), so the node still never creates the copy. Returns the floor it dropped.
    pub async fn reset_generation_floor(&self) -> Result<i64, String> {
        let Some(db) = &self.jobs_db else {
            return Err("this instance has no jobs database, so it keeps no floor".to_string());
        };
        // An upload or a pull in flight must not raise the floor or write the base after it.
        let _guard = self.upload_lock.lock().await;
        let dropped = {
            let db = db.lock().await;
            let dropped = db
                .sync_floor(&self.floor_target)
                .map_err(|e| format!("the floor could not be read: {e}"))?;
            db.reset_sync_floor(&self.floor_target)
                .map_err(|e| format!("the floor could not be reset: {e}"))?;
            dropped
        };
        match tokio::fs::remove_file(sync_base_path(&self.local_path)).await {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("the merge base could not be deleted: {e}")),
        }
        Ok(dropped)
    }

    /// Raise the floor of this sync target to the generation of the readable merge base:
    /// a node upgraded to this release has a floor before its first sync event.
    pub async fn seed_generation_floor(&self, config_db: &Option<Arc<Mutex<ConfigDb>>>) {
        let Some(db) = config_db else { return };
        let _guard = self.upload_lock.lock().await;
        let base = db
            .lock()
            .await
            .base_generation(&sync_base_path(&self.local_path), self.db_key());
        if let Some(generation) = base.filter(|g| *g > 0) {
            self.raise_generation_floor(generation).await;
        }
    }

    /// THE precondition of the next upload. Without a known copy, only a node that never
    /// synced (no merge base, no sync record) may create one: an older node's copy can
    /// make a peer's merge read the peer's newer rows as deletes.
    async fn put_condition(&self) -> Result<PutCondition, UploadError> {
        if let Some(etag) = self.last_etag.read().await.clone() {
            return Ok(PutCondition::Replace(etag));
        }
        // An unknown answer counts as "synced": the create fails closed.
        let base_present = tokio::fs::try_exists(sync_base_path(&self.local_path))
            .await
            .unwrap_or(true);
        let synced_before = match &self.jobs_db {
            Some(db) => db
                .lock()
                .await
                .synced_before(&self.floor_target)
                .map_err(|e| {
                    UploadError::Other(format!("the sync record could not be read: {e}"))
                })?,
            None => false,
        };
        FirstCopy::of(base_present, synced_before)
            .map(PutCondition::Create)
            .ok_or(UploadError::NoCopyKnown)
    }

    /// Can an upload land now? `Err(why)` while the copy is gone and `put_condition` asks for
    /// it or cannot answer; then the poll checks the bucket soon ([`poll_wait`]).
    async fn upload_can_land(&self) -> Result<(), String> {
        // A HEAD of the last seconds (the pull of this round) answers with no new request.
        let seen = match *self.copy_seen.lock() {
            Some((present, at)) if at.elapsed() < COPY_SEEN_FRESH => Some(present),
            _ => None,
        };
        let present = match seen {
            Some(present) => Ok(present),
            None => self.copy_exists().await,
        };
        let landing = match present {
            Ok(false) => match self.put_condition().await {
                Ok(PutCondition::Create(_)) => Ok(()),
                Ok(PutCondition::Replace(_)) | Err(UploadError::NoCopyKnown) => {
                    Err(copy_gone_text(&self.bucket, &self.object_key, None))
                }
                // The copy is gone and the sync record cannot be read: its own text, no PUT.
                Err(e) => Err(e.to_string()),
            },
            // Present, or unknown: the upload itself reports the error.
            Ok(true) | Err(_) => Ok(()),
        };
        self.waiting_for_copy
            .store(landing.is_err(), Ordering::SeqCst);
        landing
    }

    fn note_copy(&self, present: bool) {
        *self.copy_seen.lock() = Some((present, std::time::Instant::now()));
    }

    /// Is the synced object in the bucket? (One HEAD.)
    async fn copy_exists(&self) -> Result<bool, String> {
        crate::storage::BACKEND_HEAD_REQUESTS.inc();
        match self
            .s3_client
            .head_object()
            .bucket(&self.bucket)
            .key(&self.object_key)
            .send()
            .await
        {
            Ok(_) => {
                self.note_copy(true);
                Ok(true)
            }
            Err(e) if head_error_is_absent(&e) => {
                self.note_copy(false);
                Ok(false)
            }
            Err(e) => Err(describe_sdk_error(&e)),
        }
    }

    /// Did this process confirm the local IAM database against the bucket?
    pub fn iam_confirmed(&self) -> bool {
        !matches!(
            self.status.iam_sync(),
            crate::coordination::status::IamSync::Unconfirmed
                | crate::coordination::status::IamSync::Overridden
        )
    }

    /// The primary config DB key (the key of the local DB after boot).
    pub fn db_key(&self) -> &str {
        self.db_keys.primary.expose()
    }

    /// Queue an upload for the next poll tick (set after retry exhaustion).
    /// Persisted next to the DB (with the base ETag), so a restart does not
    /// drop the change: the boot flushes it instead of downloading over it.
    pub async fn mark_needs_upload(&self) {
        self.needs_upload.store(true, Ordering::SeqCst);
        self.park_wake.notify_one();
        self.publish_health();
        let marker = PendingUpload {
            base_etag: self.last_etag.read().await.clone(),
        };
        let path = pending_marker_path(&self.local_path);
        let written = {
            let path = path.clone();
            tokio::task::spawn_blocking(move || write_pending_marker(&path, &marker, false))
                .await
                .unwrap_or_else(|e| Err(std::io::Error::other(e)))
        };
        if let Err(e) = written {
            warn!(
                "Config DB S3 sync: could not persist the pending upload marker {}: {e}",
                path.display()
            );
        }
    }

    /// True while an upload is parked (in memory or from before a restart).
    pub fn has_pending_upload(&self) -> bool {
        self.needs_upload.load(Ordering::SeqCst)
    }

    /// Clear the park: only a successful upload (it carries every change) calls it.
    fn clear_pending_upload(&self) -> bool {
        let taken = self.needs_upload.swap(false, Ordering::SeqCst);
        if taken {
            let _ = std::fs::remove_file(pending_marker_path(&self.local_path));
            self.publish_health();
        }
        taken
    }

    /// Record how a pull ended: `Ok` = the local copy is current.
    pub fn record_pull(&self, outcome: Result<(), String>) {
        let now = crate::event_outbox::current_unix_seconds();
        {
            let mut h = self.health.lock();
            match outcome {
                Ok(()) => {
                    self.status.confirm_iam();
                    h.last_pull_ok_at = Some(now);
                    h.pull_error = None;
                }
                Err(e) => {
                    h.pull_error = Some(e);
                    h.last_error_at = Some(now);
                }
            }
        }
        self.publish_health();
    }

    /// Record a pull that did not merge a copy. A failure that
    /// [`pull_failure_confirms_local_db`] confirms the local IAM database
    /// in the process status, with a rate-limited error that names the
    /// cause; any other failure only records its text.
    pub fn record_pull_failure(&self, failure: PullFailure, cause: String) {
        if pull_failure_confirms_local_db(failure) {
            let now = crate::event_outbox::current_unix_seconds();
            let due = {
                let mut h = self.health.lock();
                let due = refusal_log_due(h.last_refusal_log_at, now);
                if due {
                    h.last_refusal_log_at = Some(now);
                }
                due
            };
            if due {
                tracing::error!(
                    "Config DB S3 sync (bucket={}): the copy in the store is not merged ({cause}). \
                     The store answered and this release cannot use the copy: the local IAM \
                     database is served and the sync is not in step with the store",
                    self.bucket
                );
            }
            self.status.confirm_iam();
        }
        self.record_pull(Err(cause));
    }

    /// Record the IAM modes of a merged copy (etag `etag`). A conflict is kept in
    /// the status and audited once per copy; a copy without one clears it.
    pub fn record_iam_modes(
        &self,
        local: Option<crate::config_sections::IamMode>,
        remote: Option<crate::config_sections::IamMode>,
        etag: Option<&str>,
    ) {
        let conflict = iam_mode_conflict(local, remote);
        let audit = {
            let mut h = self.health.lock();
            let audit = match &conflict {
                Some(_) => {
                    let first = etag.is_none() || h.iam_mode_conflict_etag.as_deref() != etag;
                    h.iam_mode_conflict_etag = etag.map(str::to_string);
                    first
                }
                None => {
                    h.iam_mode_conflict_etag = None;
                    false
                }
            };
            h.iam_mode_conflict = conflict.clone();
            audit
        };
        if let (true, Some(text)) = (audit, &conflict) {
            warn!("Config DB S3 sync (bucket={}): {text}", self.bucket);
            crate::audit::audit_log(
                "iam_sync_mode_mismatch",
                "config-sync",
                text,
                &axum::http::HeaderMap::new(),
                &self.bucket,
                &self.object_key,
            );
        }
        self.publish_health();
    }

    /// Forget a recorded IAM mode conflict: this node's own mode changed.
    pub fn clear_iam_mode_conflict(&self) {
        {
            let mut h = self.health.lock();
            h.iam_mode_conflict = None;
            h.iam_mode_conflict_etag = None;
        }
        self.publish_health();
    }

    /// Record how an upload (with its retries) ended.
    pub fn record_push(&self, outcome: Result<(), String>) {
        let now = crate::event_outbox::current_unix_seconds();
        {
            let mut h = self.health.lock();
            match outcome {
                Ok(()) => {
                    self.status.confirm_iam();
                    h.last_push_ok_at = Some(now);
                    h.push_error = None;
                }
                Err(e) => {
                    h.push_error = Some(e);
                    h.last_error_at = Some(now);
                }
            }
        }
        self.publish_health();
    }

    pub fn status(&self) -> SyncStatus {
        let h = self.health.lock().clone();
        let pending_upload = self.has_pending_upload();
        SyncStatus {
            healthy: sync_is_healthy(
                h.pull_error.is_some(),
                h.push_error.is_some(),
                pending_upload,
                h.iam_mode_conflict.is_some(),
            ),
            iam_mode_conflict: h.iam_mode_conflict,
            last_pull_ok_at: h.last_pull_ok_at,
            last_push_ok_at: h.last_push_ok_at,
            pull_error: h.pull_error,
            push_error: h.push_error,
            last_error_at: h.last_error_at,
            pending_upload,
            base_present: sync_base_path(&self.local_path).exists(),
        }
    }

    fn publish_health(&self) {
        SYNC_HEALTHY.set(i64::from(self.status().healthy));
    }

    /// Build an S3 client from BackendConfig, reusing the same credentials.
    /// `pub` so the coordination-lease builder (in the binary crate's startup)
    /// shares the exact same client construction as the config sync.
    ///
    /// THE coordination client: config sync, leases, reference locks and
    /// the capability probes. Each request has the data path's request
    /// deadline (`DGP_BACKEND_REQUEST_TIMEOUT_SECS`, retries included), so a
    /// coordination bucket that never answers fails a request instead of
    /// holding it (a sync, a lock request) for ever. An upload of the config
    /// DB adds time for its body (`db_upload_deadline`). The SDK retry
    /// partition is the backend definition's own coordination partition:
    /// the coordination clients no longer spend the retry quota (and feed
    /// the rate limiter) of the region's default partition. Its requests
    /// are timed under the backend label `coordination`
    /// (`deltaglider_backend_request_duration_seconds`).
    pub async fn build_client(config: &BackendConfig) -> Result<Client, String> {
        Self::build_client_with(config, crate::storage::S3Backend::request_timeout()).await
    }

    /// [`Self::build_client`] with the deadline `operation_timeout` (`None`:
    /// no deadline).
    pub(crate) async fn build_client_with(
        config: &BackendConfig,
        operation_timeout: Option<std::time::Duration>,
    ) -> Result<Client, String> {
        Self::build_client_labelled(config, operation_timeout, crate::storage::COORDINATION).await
    }

    /// [`Self::build_client_with`], timed under the `backend` label
    /// `label`: the health and capability probes build their clients here
    /// and are not coordination requests.
    pub(crate) async fn build_client_labelled(
        config: &BackendConfig,
        operation_timeout: Option<std::time::Duration>,
        label: &'static str,
    ) -> Result<Client, String> {
        let (endpoint, region, force_path_style, access_key_id, secret_access_key, allow_local) =
            match config {
                BackendConfig::S3 {
                    endpoint,
                    region,
                    force_path_style,
                    access_key_id,
                    secret_access_key,
                    allow_local,
                    ..
                } => (
                    endpoint.clone(),
                    region.clone(),
                    *force_path_style,
                    access_key_id.clone(),
                    secret_access_key.clone(),
                    *allow_local,
                ),
                BackendConfig::Filesystem { .. } => {
                    return Err("Config DB S3 sync requires an S3 backend. \
                     Set DGP_CONFIG_SYNC_BUCKET only when using the S3 backend."
                        .to_string());
                }
            };

        let credentials = match (access_key_id, secret_access_key) {
            (Some(ref key_id), Some(ref secret)) => {
                Credentials::new(key_id, secret, None, None, "deltaglider_proxy-config-sync")
            }
            _ => {
                return Err("Config DB S3 sync requires backend S3 credentials \
                     (DGP_BE_AWS_ACCESS_KEY_ID and DGP_BE_AWS_SECRET_ACCESS_KEY)"
                    .to_string());
            }
        };

        let mut builder = aws_sdk_s3::config::Builder::new()
            .behavior_version(BehaviorVersion::latest())
            .region(aws_sdk_s3::config::Region::new(region))
            .credentials_provider(credentials)
            .force_path_style(force_path_style)
            .retry_partition(coordination_retry_partition(config))
            .request_checksum_calculation(
                aws_sdk_s3::config::RequestChecksumCalculation::WhenRequired,
            )
            .response_checksum_validation(
                aws_sdk_s3::config::ResponseChecksumValidation::WhenRequired,
            );
        if let Some(t) = operation_timeout {
            // The SDK merges this into its defaults (the connect timeout).
            builder = builder.timeout_config(
                aws_sdk_s3::config::timeout::TimeoutConfig::builder()
                    .operation_timeout(t)
                    .build(),
            );
        }

        if let Some(ref ep) = endpoint {
            // The same SSRF guard as the engine's backends: this client
            // sends signed requests to the endpoint too.
            builder = crate::storage::guard_s3_endpoint(builder, ep, allow_local)?;
        }

        // Timed like the engine's backends, under `label`.
        let timer =
            crate::storage::RequestTimer::from_tuning(crate::storage::BackendLabel::named(label));
        Ok(timer.client(builder))
    }

    /// Check S3 for a newer config DB file and download it if the ETag differs.
    ///
    /// Returns `Some(DownloadedDb)` when a new version was downloaded + validated.
    /// The caller MUST merge its IAM tables into the live DB via
    /// `ConfigDb::merge_iam_from` (NOT a file swap — that would clobber per-node
    /// coordination state; see B3), delete the temp file, and — ONLY on a
    /// successful merge — call `commit_downloaded_etag(dl.etag)`. The ETag is
    /// deliberately NOT advanced here so a failed merge re-downloads next poll.
    /// Returns `None` when the local copy is already current.
    pub async fn download_if_newer(&self) -> Result<Option<DownloadedDb>, String> {
        // HEAD to get current ETag
        crate::storage::BACKEND_HEAD_REQUESTS.inc();
        let head_result = self
            .s3_client
            .head_object()
            .bucket(&self.bucket)
            .key(&self.object_key)
            .send()
            .await;

        let remote_etag = match head_result {
            Ok(head) => {
                self.note_copy(true);
                head.e_tag().map(|s| s.to_string())
            }
            Err(e) => {
                if head_error_is_absent(&e) {
                    self.note_copy(false);
                    debug!(
                        "Config DB not found in S3 (bucket={}) — using local copy",
                        self.bucket
                    );
                    self.record_pull(Ok(()));
                    return Ok(None);
                }
                return Err(format!(
                    "Failed to HEAD config DB in S3: {}",
                    describe_sdk_error(&e)
                ));
            }
        };

        // Compare with our last known ETag
        let current_etag = self.last_etag.read().await;
        if *current_etag == remote_etag {
            debug!("Config DB S3 ETag unchanged — no download needed");
            drop(current_etag);
            self.record_pull(Ok(()));
            return Ok(None);
        }
        drop(current_etag);

        // Download the file
        let get_result = self
            .s3_client
            .get_object()
            .bucket(&self.bucket)
            .key(&self.object_key)
            .send()
            .await
            .map_err(|e| {
                format!(
                    "Failed to download config DB from S3: {}",
                    describe_sdk_error(&e)
                )
            })?;

        let get_etag = get_result.e_tag().map(|s| s.to_string());
        if get_etag != remote_etag {
            return Err(format!(
                "Config DB changed during download (HEAD etag={:?}, GET etag={:?}); retry later",
                remote_etag, get_etag
            ));
        }

        let body = get_result
            .body
            .collect()
            .await
            .map_err(|e| format!("Failed to read config DB body from S3: {}", e))?;

        let data = body.into_bytes();
        if data.is_empty() {
            return Err("Downloaded config DB from S3 is empty".to_string());
        }

        // Write to a per-download UNIQUE temp file (concurrent poll / sync-now /
        // conflict-reconcile downloads must never clobber each other's tmp),
        // then validate before the caller merges from it.
        let tmp_path = self
            .local_path
            .with_extension(format!("db.tmp.{}", uuid::Uuid::new_v4().simple()));
        tokio::fs::write(&tmp_path, &data)
            .await
            .map_err(|e| format!("Failed to write temp config DB: {}", e))?;

        // Validate that the downloaded DB opens with our config DB key. A DB
        // under another key must NOT reach the merge — it would be unreadable.
        // A DB under DGP_CONFIG_DB_KEY_PREVIOUS is
        // re-encrypted with our key here, so the merge attaches it with the
        // primary key.
        // Read the peer's schema version BEFORE the open below migrates the
        // copy: after that, every copy reads as the current version.
        let peer_schema = match peer_schema_version(&tmp_path, &self.db_keys) {
            Ok(v) => v,
            Err(e) => {
                let _ = tokio::fs::remove_file(&tmp_path).await;
                warn!("Config DB downloaded from S3 cannot be read — NOT merging it: {e}");
                self.record_pull(Err(format!("the synced copy cannot be read: {e}")));
                return Ok(None);
            }
        };
        match peer_schema {
            Some(v) if v > crate::config_db::SCHEMA_VERSION => {
                let _ = tokio::fs::remove_file(&tmp_path).await;
                warn!(
                    "Config DB downloaded from S3 has schema v{v}, newer than this binary's \
                     v{} (rolling upgrade in progress?) — NOT merging it",
                    crate::config_db::SCHEMA_VERSION
                );
                self.record_pull_failure(
                    PullFailure::RemoteSchemaNewer,
                    format!(
                        "the synced copy has schema v{v}, newer than this binary's v{}: upgrade \
                         this instance",
                        crate::config_db::SCHEMA_VERSION
                    ),
                );
                return Ok(None);
            }
            Some(v) if v < crate::config_db::OLDEST_SCHEMA_VERSION => {
                let _ = tokio::fs::remove_file(&tmp_path).await;
                warn!(
                    "Config DB in the sync bucket has schema v{v}, older than v{} (a release \
                     before 2.2): NOT merging it. The local DB replaces it at the next upload",
                    crate::config_db::OLDEST_SCHEMA_VERSION
                );
                crate::audit::audit_log(
                    "config_sync_replace_old_copy",
                    "config-sync",
                    &format!("bucket copy at schema v{v}"),
                    &axum::http::HeaderMap::new(),
                    "",
                    "",
                );
                self.record_pull_failure(
                    PullFailure::RemoteSchemaOlder,
                    format!(
                        "the synced copy has schema v{v}, older than v{}: it is replaced by the \
                         local DB at the next upload",
                        crate::config_db::OLDEST_SCHEMA_VERSION
                    ),
                );
                // Take its ETag as the base of the next upload (If-Match), so the
                // upload overwrites it instead of failing with 412 forever.
                *self.last_etag.write().await = remote_etag;
                self.mark_needs_upload().await;
                return Ok(None);
            }
            _ => {}
        }
        let migrated = match ConfigDb::open_with_keys(&tmp_path, &self.db_keys) {
            Ok((_, opened)) => {
                debug!("Downloaded config DB passed key validation");
                matches!(opened, crate::config_db::OpenedWith::Migrated(_))
            }
            Err(e) => {
                let _ = tokio::fs::remove_file(&tmp_path).await;
                return match e {
                    crate::config_db::ConfigDbError::WrongPassphrase(_) => {
                        let msg = format!(
                            "the config DB in s3://{}/{} is encrypted with a different config \
                             DB key — NOT merging it. Set {} to the same value on every \
                             instance that shares this sync bucket",
                            self.bucket,
                            self.object_key,
                            crate::config_db::key::CONFIG_DB_KEY_ENV
                        );
                        tracing::error!("{msg}");
                        Err(msg)
                    }
                    crate::config_db::ConfigDbError::SchemaTooNew { .. } => {
                        tracing::warn!(
                            "Config DB downloaded from S3 comes from a newer binary (rolling \
                             upgrade in progress?) — NOT merging into the local copy: {e}"
                        );
                        self.record_pull_failure(
                            PullFailure::RemoteSchemaNewer,
                            format!("the synced copy comes from a newer binary: {e}"),
                        );
                        Ok(None)
                    }
                    _ => {
                        tracing::warn!(
                            "Config DB downloaded from S3 cannot be opened — NOT merging into \
                             the local copy: {e}"
                        );
                        self.record_pull(Err(format!("the synced copy cannot be opened: {e}")));
                        Ok(None)
                    }
                };
            }
        };

        // B3: do NOT rename over the live DB (that wholesale-clobbers per-node
        // coordination tables) and do NOT advance the ETag yet. The caller merges
        // ONLY the IAM tables out of the temp file, and ONLY on a SUCCESSFUL merge
        // calls `commit_downloaded_etag` — so a failed merge leaves the ETag
        // behind and the next poll retries (review fix: previously the ETag was
        // advanced here, stranding the node with stale IAM on a merge failure).
        info!(
            "Config DB downloaded from S3 (bucket={}, size={} bytes) — IAM merge pending",
            self.bucket,
            data.len()
        );
        Ok(Some(DownloadedDb {
            temp_path: tmp_path,
            etag: remote_etag,
            migrated,
        }))
    }

    /// Record that a downloaded version was successfully applied (IAM merged),
    /// so the next poll doesn't re-download it. Call ONLY after the merge
    /// succeeds — a failed merge must leave the ETag behind so the poll retries.
    pub async fn commit_downloaded_etag(&self, etag: Option<String>) {
        *self.last_etag.write().await = etag;
    }

    /// Upload the local config DB file to S3.
    ///
    /// Uses a conditional (compare-and-swap) PUT so two instances mutating
    /// IAM concurrently can't silently clobber each other's writes:
    ///   - if we've previously synced this object (`last_etag` is `Some`),
    ///     send `If-Match: <etag>` so the PUT fails with 412 when a peer
    ///     changed the remote copy since we last saw it;
    ///   - if we've never seen the remote object (`last_etag` is `None`) and this
    ///     node never synced (`FirstCopy`), send `If-None-Match: *` so the PUT fails
    ///     with 412 if a peer created it concurrently (instead of overwriting their copy);
    ///   - a node that synced before and knows no copy sends nothing: [`UploadError::NoCopyKnown`];
    ///   - a 404 to `If-Match` (copy gone) fails the upload: a new copy could undo a peer's rows.
    ///
    /// On a precondition failure the upload is reported as
    /// [`UploadError::Conflict`]; `upload_with_reconcile` pulls the peer's
    /// version, merges, and retries on top of the reconciled DB.
    /// `data` is a consistent snapshot of the DB file: read it with
    /// `read_db_snapshot` (under the DB lock), never straight from disk while
    /// the connection may be mid-commit (a torn upload).
    pub async fn upload(&self, data: Vec<u8>) -> Result<(), UploadError> {
        if data.is_empty() {
            return Err(UploadError::Other(
                "Local config DB is empty — refusing to upload".to_string(),
            ));
        }

        // No conditional write on a guess: until a probe proved the bucket,
        // the upload is refused (the caller parks it and retries later).
        let profile = self
            .profile
            .proven()
            .map_err(|e| UploadError::Other(e.to_string()))?;

        // The compare half of the compare-and-swap: the copy we last saw, or a first copy.
        let condition = self.put_condition().await?;
        let expected_etag = match &condition {
            PutCondition::Replace(etag) => Some(etag.clone()),
            PutCondition::Create(_) => None,
        };

        let mut put = self
            .s3_client
            .put_object()
            .bucket(&self.bucket)
            .key(&self.object_key)
            .body(ByteStream::from(data.clone()))
            .content_type("application/octet-stream");
        put = match &condition {
            PutCondition::Replace(etag) => {
                use crate::coordination::if_match::IfMatchRequest;
                put.if_match_etag(etag, profile.if_match)
            }
            PutCondition::Create(_) => put.if_none_match("*"),
        };
        // The client's request deadline, plus time for the DB's bytes.
        let deadline = db_upload_deadline(
            self.s3_client
                .config()
                .timeout_config()
                .and_then(|t| t.operation_timeout()),
            data.len() as u64,
        );
        let sent = match deadline {
            Some(t) => {
                put.customize()
                    .config_override(
                        aws_sdk_s3::config::Builder::new().timeout_config(
                            aws_sdk_s3::config::timeout::TimeoutConfig::builder()
                                .operation_timeout(t)
                                .build(),
                        ),
                    )
                    .send()
                    .await
            }
            None => put.send().await,
        };

        let put_result = match sent {
            Ok(result) => result,
            Err(e) => {
                let signal = sdk_error_signal(&e);
                match classify_upload_error(&signal) {
                    UploadError::Conflict => {
                        // A peer instance updated the remote config DB since we
                        // last synced. Forget our stale ETag so the next download
                        // forces a fresh HEAD+GET, then surface the conflict.
                        *self.last_etag.write().await = None;
                        warn!(
                            "Config DB S3 upload conflict (bucket={}): remote copy changed since last sync \
                             (expected etag={:?}) — a peer instance wrote concurrently",
                            self.bucket, expected_etag
                        );
                        return Err(UploadError::Conflict);
                    }
                    UploadError::Other(_) | UploadError::NoCopyKnown | UploadError::CopyGone(_) => {
                        if expected_etag.is_some()
                            && crate::coordination::cas::if_match_target_gone(&signal)
                        {
                            self.waiting_for_copy.store(true, Ordering::SeqCst);
                            return Err(UploadError::CopyGone(copy_gone_text(
                                &self.bucket,
                                &self.object_key,
                                Some(&describe_sdk_error(&e)),
                            )));
                        }
                        return Err(UploadError::Other(upload_failure_text(&self.bucket, &e)));
                    }
                }
            }
        };

        // Store the ETag from the PUT response
        if let Some(etag) = put_result.e_tag() {
            *self.last_etag.write().await = Some(etag.to_string());
        }
        // The current copy is this node's own now: no copy of the other IAM mode.
        self.clear_iam_mode_conflict();
        self.waiting_for_copy.store(false, Ordering::SeqCst);

        info!(
            "Config DB uploaded to S3 (bucket={}, size={} bytes)",
            self.bucket,
            data.len()
        );
        Ok(())
    }

    /// Download the raw config DB bytes from S3 without passphrase validation.
    /// Used by the recovery endpoint to try candidate passwords against the S3 copy.
    pub async fn download_raw(&self) -> Result<Vec<u8>, String> {
        let get_result = self
            .s3_client
            .get_object()
            .bucket(&self.bucket)
            .key(&self.object_key)
            .send()
            .await
            .map_err(|e| {
                format!(
                    "Failed to download config DB from S3: {}",
                    describe_sdk_error(&e)
                )
            })?;

        let body = get_result
            .body
            .collect()
            .await
            .map_err(|e| format!("Failed to read config DB body from S3: {}", e))?;

        let data = body.into_bytes().to_vec();
        if data.is_empty() {
            return Err("Config DB in S3 is empty".to_string());
        }

        Ok(data)
    }

    /// Boot-time gate: PROVE the coordination bucket enforces atomic
    /// conditional writes (`If-None-Match: *`) before any HA feature hinges on
    /// it. Returns `Err` on a bucket that can't be trusted. The boot judges it
    /// (`settle_coordination` in `startup.rs`): `NonCas` crashes the
    /// process (a silent-clobber coordination bucket is a data-loss trap);
    /// `Indeterminate` (the probe could not run) boots with every
    /// coordination writer closed until a background re-probe
    /// ([`reprobe_step`]) proves the bucket.
    ///
    /// Design (simple + 16-node-concurrency-safe):
    ///  1. WITNESS fast-path — if `.deltaglider/coordination-witness.json` exists
    ///     and is fresh, a prior boot already proved this bucket. Skip the probe.
    ///     (One cheap GET on the normal boot path.)
    ///  2. PROBE on a RANDOM key (uuid) — so 16 nodes booting at once each run a
    ///     self-contained probe that no peer's cleanup can disturb (a shared
    ///     probe key would race into false negatives → spurious crashes). The
    ///     probe is fail-closed: it demands a real `412`, the one signal a
    ///     silent-ignore backend can't fake.
    ///  3. WITNESS write — create-if-absent (`If-None-Match: *`). With 16 nodes,
    ///     exactly one wins the write and 15 get `412`; that lost race is itself
    ///     a free live-fire CAS test, and either way the witness now exists. A
    ///     STALE witness is refreshed with a plain overwrite (CAS already proven
    ///     in step 2; the timestamp bump isn't CAS-critical).
    pub async fn validate_coordination_bucket(
        &self,
    ) -> Result<CoordinationValidation, CasValidationFailure> {
        let validation = validate_coordination_bucket_at_boot(&self.s3_client, &self.bucket).await;
        if let Ok(v) = &validation {
            self.use_profile(v.profile());
        }
        validation
    }
}

/// How long the boot waits before it takes a refusal that can be a
/// propagation delay (a bucket or an access key made a moment ago) as final.
pub const BOOT_REFUSAL_GRACE: std::time::Duration = std::time::Duration::from_secs(30);
/// The pause between two tries inside that window.
pub const BOOT_REFUSAL_STEP: std::time::Duration = std::time::Duration::from_secs(5);

/// Pure: does the boot try again? Only for a refusal that can propagate
/// ([`crate::coordination::cas_probe::code_may_propagate`]), and only while
/// `waited` is inside `window`.
pub fn boot_retries_refusal(
    failure: &CasValidationFailure,
    waited: std::time::Duration,
    window: std::time::Duration,
) -> bool {
    matches!(
        failure,
        CasValidationFailure::Misconfigured {
            propagates: true,
            ..
        }
    ) && waited < window
}

/// Run `validate` at boot: a refusal that can be a propagation delay is
/// tried again every `step` for up to `window` (each try is logged), then
/// it is final. Any other answer returns at once.
pub async fn validate_with_grace<F, Fut>(
    mut validate: F,
    window: std::time::Duration,
    step: std::time::Duration,
) -> Result<CoordinationValidation, CasValidationFailure>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<CoordinationValidation, CasValidationFailure>>,
{
    let started = std::time::Instant::now();
    loop {
        let verdict = validate().await;
        match &verdict {
            Err(failure) if boot_retries_refusal(failure, started.elapsed(), window) => {
                warn!(
                    "Coordination bucket refused the probe's write; trying again in {step:?} \
                     (a new bucket or key can take a moment to propagate): {failure:?}"
                );
                tokio::time::sleep(step).await;
            }
            _ => return verdict,
        }
    }
}

/// [`validate_coordination_bucket_with`] for the boot: with the grace of
/// [`validate_with_grace`].
pub async fn validate_coordination_bucket_at_boot(
    client: &Client,
    bucket: &str,
) -> Result<CoordinationValidation, CasValidationFailure> {
    validate_with_grace(
        || validate_coordination_bucket_with(client, bucket),
        BOOT_REFUSAL_GRACE,
        BOOT_REFUSAL_STEP,
    )
    .await
}

/// [`ConfigDbSync::validate_coordination_bucket`] with a caller's client:
/// the reference-lock builder has no `ConfigDbSync`.
pub async fn validate_coordination_bucket_with(
    client: &Client,
    bucket: &str,
) -> Result<CoordinationValidation, CasValidationFailure> {
    validate_cas_bucket(client, bucket, COORDINATION_WITNESS_KEY).await
}

/// How many no-conditional-writes verdicts in a row the background re-probe
/// takes as final. One could be a mixed answer of a bucket behind a flapping proxy;
/// two in a row is a verdict.
pub const REPROBE_NONCAS_LIMIT: u32 = 2;

/// What the background re-probe does with its latest verdict (pure).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReprobeStep {
    /// The bucket is proven: enable the coordination writers and stop.
    Proven,
    /// Not decided yet: wait, then probe again. `noncas_streak` is the
    /// number of definitive failures in a row, this one included.
    Again { noncas_streak: u32 },
    /// No conditional writes, twice in a row: HA coordination is unsafe.
    /// Shut down gracefully with a failure exit code. (A refused write is
    /// never a reason to stop a running node.)
    Shutdown,
}

/// THE re-probe rule for the coordination bucket (pure). `streak` is the
/// number of definitive failures in a row BEFORE this one. An
/// `Indeterminate` verdict resets the streak: the probe could not run, so it
/// says nothing.
pub fn reprobe_step(
    verdict: &Result<CoordinationValidation, CasValidationFailure>,
    streak: u32,
) -> ReprobeStep {
    match verdict {
        Ok(_) => ReprobeStep::Proven,
        Err(CasValidationFailure::Indeterminate(_)) => ReprobeStep::Again { noncas_streak: 0 },
        // A refused write never stops a RUNNING node: only the boot exits on
        // a definitive answer. The node stays not ready and the re-probe logs.
        Err(CasValidationFailure::Misconfigured { .. }) => ReprobeStep::Again { noncas_streak: 0 },
        Err(CasValidationFailure::NonCas) if streak + 1 >= REPROBE_NONCAS_LIMIT => {
            ReprobeStep::Shutdown
        }
        Err(CasValidationFailure::NonCas) => ReprobeStep::Again {
            noncas_streak: streak + 1,
        },
    }
}

/// After this many probes without a log line, a bucket that stays unproven
/// is logged again (about 10 minutes at the longest wait).
pub const REPROBE_RELOG_EVERY: u32 = 10;

/// Pure: does the re-probe log its failed verdict now? At each change of
/// the verdict word, and at a low rate while it stays the same, so a node
/// that stays unproven keeps saying so.
pub fn reprobe_log_due(word_changed: bool, probes_since_log: u32) -> bool {
    word_changed || probes_since_log >= REPROBE_RELOG_EVERY
}

/// One word for a verdict on the coordination bucket (pure): the re-probe
/// logs a line each time the word changes.
pub fn verdict_word(
    verdict: &Result<CoordinationValidation, CasValidationFailure>,
) -> &'static str {
    match verdict {
        Ok(_) => "proven",
        Err(CasValidationFailure::NonCas) => "no_conditional_writes",
        Err(CasValidationFailure::Misconfigured { .. }) => "write_refused",
        Err(CasValidationFailure::Indeterminate(_)) => "unreachable",
    }
}

impl CasValidationFailure {
    /// The operator-facing text of a failed validation of `bucket`.
    pub fn describe_for_coordination(&self, bucket: &str) -> String {
        match self {
            CasValidationFailure::NonCas => format!(
                "Coordination bucket '{bucket}' does NOT enforce atomic conditional writes \
                 (If-None-Match). HA coordination (leases, single-writer locks) would be \
                 UNSAFE — refusing to start. Use a coordination bucket on AWS S3, MinIO \
                 (>=2024-09), or Ceph/Hetzner; Backblaze B2 (501) and old MinIO/SeaweedFS \
                 (silent overwrite) are NOT supported."
            ),
            CasValidationFailure::Misconfigured { detail: e, .. } => format!(
                "Coordination bucket '{bucket}' (config_sync_bucket / DGP_CONFIG_SYNC_BUCKET) \
                 refused the probe's write. Check that the bucket exists on the coordination \
                 backend and that the backend's credentials may write to it: {e}"
            ),
            CasValidationFailure::Indeterminate(e) => {
                format!(
                    "Coordination bucket '{bucket}' (config_sync_bucket) could not be probed: {e}"
                )
            }
        }
    }
}

/// Why a CAS validation did not pass.
///
/// - `NonCas` is DEFINITIVE: the backend accepted an `If-None-Match:*`
///   re-PUT it should have 412'd.
/// - `Misconfigured` is DEFINITIVE too: the backend answered the probe's
///   plain write with a refusal that no retry changes (missing bucket,
///   wrong key, no right to write).
///   [`crate::coordination::cas_probe::classify_write_refusal`] is the rule.
/// - `Indeterminate`: the probe could not run (no answer, timeout, 5xx).
///
/// For the coordination bucket both definitive kinds end the boot; an
/// indeterminate one boots not ready, with every coordination writer closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CasValidationFailure {
    NonCas,
    /// `propagates`: a new bucket or key can still explain it (the boot
    /// waits a short time before it takes it as final).
    Misconfigured {
        detail: String,
        propagates: bool,
    },
    Indeterminate(String),
}

impl From<crate::coordination::cas_probe::ProbeError> for CasValidationFailure {
    fn from(e: crate::coordination::cas_probe::ProbeError) -> Self {
        use crate::coordination::cas_probe::ProbeErrorKind;
        match e.kind {
            ProbeErrorKind::Misconfigured => Self::Misconfigured {
                detail: e.detail,
                propagates: e.propagates,
            },
            ProbeErrorKind::Indeterminate => Self::Indeterminate(e.detail),
        }
    }
}

/// Generalized boot-time CAS validation of an arbitrary (client, bucket):
/// witness fast-path → random-key fail-closed probe → best-effort witness
/// write. The single implementation behind BOTH the coordination-bucket gate
/// and the per-backend write-capability gate (they differ only in witness key
/// and in how the caller treats failure).
pub async fn validate_cas_bucket(
    client: &Client,
    bucket: &str,
    witness_key: &str,
) -> Result<CoordinationValidation, CasValidationFailure> {
    validate_cas_bucket_as(client, bucket, witness_key, node_id).await
}

/// [`validate_cas_bucket`] with the witness writer's id from `node`.
async fn validate_cas_bucket_as(
    client: &Client,
    bucket: &str,
    witness_key: &str,
    node: fn() -> String,
) -> Result<CoordinationValidation, CasValidationFailure> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    // ── 1. Witness fast-path ──
    // `refreshing_stale` = we saw an EXISTING witness that aged out. It
    // matters for step 3: a stale witness must be OVERWRITTEN (its key already
    // exists, so a create-if-absent write would 412 and never bump the stamp).
    // A witness that does not parse (a field missing) counts as stale: the
    // probe runs once more and its write overwrites it.
    let mut refreshing_stale = false;
    match read_witness(client, bucket, witness_key).await {
        Ok(WitnessRead::Parsed(Witness {
            validated_at_unix,
            validated_by,
            conditional_delete,
            if_match,
            ..
        })) if witness_is_fresh(validated_at_unix, now, WITNESS_MAX_AGE_SECS) => {
            return Ok(CoordinationValidation::CachedWitness {
                validated_at_unix,
                validated_by,
                profile: crate::coordination::if_match::ConditionalProfile {
                    if_match,
                    conditional_delete,
                    ..Default::default()
                },
            });
        }
        Ok(WitnessRead::Parsed(_) | WitnessRead::Unparsed) => refreshing_stale = true, // aged out or unreadable → overwrite
        Ok(WitnessRead::Absent) => {} // absent → create-if-absent
        Err(e) => {
            // A read error is not itself a validation failure (transient), but
            // don't fail on it — fall through to the probe, the real gate.
            tracing::debug!("CAS witness read failed on '{bucket}' (will probe): {e}");
        }
    }

    // ── 2. Isolated probe on a random key (fail-closed) ──
    crate::coordination::cas_probe::sweep_stale_probes(
        client,
        bucket,
        tokio::time::Instant::now() + std::time::Duration::from_secs(5),
    )
    .await;
    let probe_key = crate::coordination::cas_probe::new_probe_key();
    let profile = match crate::coordination::cas_probe::probe_cas(client, bucket, &probe_key).await
    {
        Ok(p) if p.cas => p.profile(),
        Ok(_) => return Err(CasValidationFailure::NonCas),
        Err(e) => return Err(e.into()),
    };

    // ── 3. Witness write (create-if-absent; overwrite if refreshing stale) ──
    write_witness(
        client,
        bucket,
        witness_key,
        now,
        node(),
        profile,
        refreshing_stale,
    )
    .await; // best-effort
    Ok(CoordinationValidation::Probed { profile })
}

/// What a read of the witness object found.
enum WitnessRead {
    Absent,
    /// The object exists but is not a witness of this shape.
    Unparsed,
    Parsed(Witness),
}

/// Read + parse a witness object.
async fn read_witness(client: &Client, bucket: &str, key: &str) -> Result<WitnessRead, String> {
    match client.get_object().bucket(bucket).key(key).send().await {
        Ok(out) => {
            let bytes = out
                .body
                .collect()
                .await
                .map_err(|e| format!("witness body read: {e}"))?
                .into_bytes();
            Ok(serde_json::from_slice::<Witness>(&bytes)
                .map_or(WitnessRead::Unparsed, WitnessRead::Parsed))
        }
        Err(e) => {
            if is_object_absent(&sdk_error_signal(&e)) {
                Ok(WitnessRead::Absent)
            } else {
                Err(format!("{e:?}"))
            }
        }
    }
}

/// Best-effort witness write. Never fatal — the probe already proved the
/// bucket; a missing witness just re-probes next boot.
///
/// `overwrite` picks the mode:
///  - `false` (absent witness): create-if-absent (`If-None-Match:*`) so 16
///    concurrent nodes don't clobber — exactly one wins, the rest 412
///    harmlessly (a free live-fire CAS test).
///  - `true` (refreshing a STALE witness): plain overwrite — the key already
///    exists, so create-if-absent would 412 forever and never bump the stamp.
async fn write_witness(
    client: &Client,
    bucket: &str,
    key: &str,
    now: i64,
    validated_by: String,
    profile: crate::coordination::if_match::ConditionalProfile,
    overwrite: bool,
) {
    let body = serde_json::to_vec(&Witness {
        version: 1,
        validated_at_unix: now,
        validated_by,
        primitive: "if-none-match-cas".to_string(),
        conditional_delete: profile.conditional_delete,
        if_match: profile.if_match,
    })
    .unwrap_or_default();
    let mut put = client
        .put_object()
        .bucket(bucket)
        .key(key)
        .body(ByteStream::from(body))
        .content_type("application/json");
    if !overwrite {
        put = put.if_none_match("*");
    }
    // Ignore the result: 412 (peer won the create race) and any transient
    // error are both non-fatal — validation already succeeded via the probe.
    let _ = put.send().await;
}

/// Fixed object key for the coordination-bucket validation witness.
const COORDINATION_WITNESS_KEY: &str = ".deltaglider/coordination-witness.json";
/// Re-validate a witnessed bucket only after this age — a huge default so normal
/// boots always take the cheap fast-path, while still catching a backend that
/// silently REGRESSED (e.g. versioning toggled) within a season.
const WITNESS_MAX_AGE_SECS: i64 = 30 * 24 * 3600;

/// Outcome of a coordination-bucket validation (for logging provenance).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoordinationValidation {
    /// A prior boot's fresh witness let us skip the probe.
    CachedWitness {
        validated_at_unix: i64,
        validated_by: String,
        profile: crate::coordination::if_match::ConditionalProfile,
    },
    /// We ran the live probe this boot (and it passed).
    Probed {
        profile: crate::coordination::if_match::ConditionalProfile,
    },
}

impl CoordinationValidation {
    /// Does the bucket enforce `If-Match` on DELETE? When it does not, a
    /// lock or lease release reads the object before it deletes it.
    pub fn conditional_delete(&self) -> bool {
        self.profile().conditional_delete
    }

    /// What the probe found: the `If-Match` dialect and the DELETE verdict.
    pub fn profile(&self) -> crate::coordination::if_match::ConditionalProfile {
        match self {
            Self::CachedWitness { profile, .. } | Self::Probed { profile } => *profile,
        }
    }
}

/// The witness object written after a successful validation.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct Witness {
    version: u32,
    validated_at_unix: i64,
    validated_by: String,
    primitive: String,
    /// The conditional-DELETE verdict of the probe.
    conditional_delete: bool,
    /// The `If-Match` dialect the probe found.
    if_match: crate::coordination::if_match::IfMatchDialect,
}

/// Pure freshness check — extracted so the TTL decision is unit-testable.
fn witness_is_fresh(validated_at: i64, now: i64, max_age: i64) -> bool {
    now >= validated_at && now - validated_at < max_age
}

/// The SDK retry partition of the coordination clients of one backend
/// definition, named by a hash (the definition holds the secret). Apart
/// from the data clients' (`dgp-backend-…`) and the health probe's
/// (`dgp-health-…`).
fn coordination_retry_partition(
    config: &BackendConfig,
) -> aws_sdk_s3::config::retry::RetryPartition {
    use sha2::Digest;
    let fp = crate::coordination::capability::fingerprint(config);
    let hash = hex::encode(sha2::Sha256::digest(fp.as_bytes()));
    aws_sdk_s3::config::retry::RetryPartition::custom(format!("dgp-coordination-{}", &hash[..12]))
        .build()
}

/// Pure: the deadline of a config DB upload of `bytes`: the request
/// deadline `base`, plus one second per MiB of body (the floor of the data
/// path's uploads). `None` (no request deadline) leaves the upload without
/// one.
fn db_upload_deadline(
    base: Option<std::time::Duration>,
    bytes: u64,
) -> Option<std::time::Duration> {
    const FLOOR_BYTES_PER_SEC: u64 = 1024 * 1024;
    base.map(|b| {
        b.saturating_add(std::time::Duration::from_secs(
            bytes.div_ceil(FLOOR_BYTES_PER_SEC),
        ))
    })
}

/// Node identifier for witness provenance: the node id the leases and locks
/// use (`DGP_NODE_ID`, `HOSTNAME`, else the persisted id), so a witness names
/// the same node they do. Purely diagnostic, so it only READS the persisted
/// id: the leases' startup path creates it, and a probe that runs before (or
/// without) it never writes into the working directory.
fn node_id() -> String {
    let db = crate::config_db::config_db_path();
    crate::coordination::node_id_label(db.parent().unwrap_or_else(|| std::path::Path::new(".")))
}

/// Is this HeadObject error "the config DB object does not exist yet"?
fn head_error_is_absent<E>(e: &aws_sdk_s3::error::SdkError<E>) -> bool
where
    E: aws_sdk_s3::error::ProvideErrorMetadata,
{
    // Classify on status + code: `SdkError`'s Display for a service error is
    // only "service error", with no status or code in it.
    is_object_absent(&sdk_error_signal(e))
}

/// THE text of an SDK error: `HTTP <status> <code>: <message>` plus the request id and the
/// bucket region of a store answer (never the raw response); the source chain when no answer came.
pub(crate) fn describe_sdk_error<E>(e: &aws_sdk_s3::error::SdkError<E>) -> String
where
    E: aws_sdk_s3::error::ProvideErrorMetadata + std::error::Error + 'static,
{
    use aws_sdk_s3::error::ProvideErrorMetadata;
    let aws_sdk_s3::error::SdkError::ServiceError(svc) = e else {
        tracing::debug!(
            "store request failed: {}",
            aws_sdk_s3::error::DisplayErrorContext(e)
        );
        return transport_failure_text(e).to_string();
    };
    let raw = svc.raw();
    let header = |name: &str| {
        raw.headers()
            .get(name)
            .map(str::trim)
            .filter(|v| !v.is_empty())
    };
    let mut text = format!("HTTP {}", raw.status().as_u16());
    // Without an error code, a short cut of the body is the only hint.
    let body = raw.body().bytes().map(String::from_utf8_lossy);
    match (
        e.code(),
        e.message().map(str::trim).filter(|m| !m.is_empty()),
    ) {
        (Some(code), Some(m)) => text += &format!(" {code}: {}", cut_store_text(m)),
        (Some(code), None) => text += &format!(" {code}"),
        (None, m) => match m.or(body.as_deref().map(str::trim).filter(|b| !b.is_empty())) {
            Some(hint) => text += &format!(" (no error code): {}", cut_store_text(hint)),
            None => text += " (no error code)",
        },
    }
    if let Some(region) = header("x-amz-bucket-region") {
        text += &format!(" (bucket region {region})");
    }
    if let Some(id) = header("x-amz-request-id") {
        text += &format!(" (request id {id})");
    }
    text
}

/// A request that got no S3 answer, in one plain sentence (the SDK detail goes to the debug log).
fn transport_failure_text<E>(e: &aws_sdk_s3::error::SdkError<E>) -> &'static str {
    use aws_sdk_s3::error::SdkError;
    match e {
        SdkError::TimeoutError(_) => "the store did not answer in time",
        SdkError::DispatchFailure(d) if d.is_timeout() => "the store did not answer in time",
        SdkError::DispatchFailure(d) if d.is_io() => {
            "the store does not answer: the connection to it failed"
        }
        SdkError::DispatchFailure(_) => "the request did not reach the store",
        SdkError::ResponseError(_) => "the store sent an answer that is not valid S3",
        SdkError::ConstructionFailure(_) => "the proxy could not build the request",
        _ => "the request to the store failed",
    }
}

/// One line of store text, at most [`STORE_MESSAGE_MAX`] characters (`…` when cut).
fn cut_store_text(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = line.chars().take(STORE_MESSAGE_MAX).collect();
    if cut.len() < line.len() {
        format!("{cut}…")
    } else {
        cut
    }
}

/// The longest store message (in characters) that an error text keeps.
const STORE_MESSAGE_MAX: usize = 200;

/// The text of a failed upload: the step, the bucket and the store's answer.
fn upload_failure_text<E>(bucket: &str, e: &aws_sdk_s3::error::SdkError<E>) -> String
where
    E: aws_sdk_s3::error::ProvideErrorMetadata + std::error::Error + 'static,
{
    format!(
        "Upload of the config DB to the sync bucket '{bucket}' failed: {}",
        describe_sdk_error(e)
    )
}

/// The parked state of a node that synced before and finds no copy: what happened and
/// what the operator does next. `detail`: the store's answer, when one came.
fn copy_gone_text(bucket: &str, key: &str, detail: Option<&str>) -> String {
    let detail = detail.map(|d| format!(" ({d})")).unwrap_or_default();
    format!(
        "The synced copy '{key}' is not in the sync bucket '{bucket}'{detail}. This instance \
         keeps its changes and writes no new copy, because a new copy can undo changes that \
         another instance made. If you moved the sync bucket, copy the object from the old \
         bucket; otherwise put the deleted object back, for example its last version if the \
         bucket keeps versions. The next upload then goes on"
    )
}

/// Pure: `Conflict` for a lost conditional write (412, or AWS's 409
/// ConditionalRequestConflict); everything else, a 404 included, is `Other`.
fn classify_upload_error(err_str: &str) -> UploadError {
    if crate::coordination::cas::conditional_write_lost(err_str) {
        UploadError::Conflict
    } else {
        UploadError::Other(err_str.to_string())
    }
}

/// Read the DB file for an upload. First takes the next `sync_generation`,
/// so the copy outranks every copy this node merged (peers order copies by
/// it).
///
/// The file is read WITHOUT the DB lock: reading 338 MB (prod) under it
/// stalled every request that needs the config DB for seconds. Every write
/// goes through the one locked connection, so the bytes are a whole DB when
/// no write landed during the read: the [`ConfigDb::change_token`] taken
/// under the lock before the read must equal the one taken after it.
/// Otherwise the read is repeated; after [`SNAPSHOT_TRIES`] the last try
/// reads under the lock, as before.
async fn read_db_snapshot(
    sync: &ConfigDbSync,
    config_db: &Option<Arc<Mutex<ConfigDb>>>,
) -> Result<Vec<u8>, String> {
    read_db_snapshot_with(sync, config_db, tokio::fs::read).await
}

/// Reads of the DB file without the lock before [`read_db_snapshot`] reads
/// it under the lock.
const SNAPSHOT_TRIES: usize = 3;

/// [`read_db_snapshot`] with the file read injected (a test watches the
/// DB lock while the file is read, or writes during the read).
async fn read_db_snapshot_with<R, F>(
    sync: &ConfigDbSync,
    config_db: &Option<Arc<Mutex<ConfigDb>>>,
    mut read: R,
) -> Result<Vec<u8>, String>
where
    R: FnMut(PathBuf) -> F,
    F: std::future::Future<Output = std::io::Result<Vec<u8>>>,
{
    let read_err = |e: std::io::Error| format!("Failed to read local config DB: {e}");
    let token_err = |e: crate::config_db::ConfigDbError| {
        format!("Failed to read the config DB change token: {e}")
    };
    let Some(db) = config_db else {
        return read(sync.local_path.clone()).await.map_err(read_err);
    };
    let before = {
        let guard = db.lock().await;
        guard
            .next_sync_generation(Some(&sync_base_path(&sync.local_path)), sync.db_key())
            .map_err(|e| format!("Failed to take the next sync generation: {e}"))?;
        guard.change_token().map_err(token_err)?
    };
    let mut before = before;
    for _ in 0..SNAPSHOT_TRIES {
        let data = read(sync.local_path.clone()).await.map_err(read_err)?;
        let guard = db.lock().await;
        let after = guard.change_token().map_err(token_err)?;
        if after == before {
            return Ok(data);
        }
        debug!("Config DB sync: a write landed while the DB was read; reading it again");
        before = after;
    }
    let _guard = db.lock().await;
    read(sync.local_path.clone()).await.map_err(read_err)
}

/// On-disk park of an upload that exhausted its retries.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct PendingUpload {
    /// The remote ETag the parked change was based on (`None` after a
    /// conflict: the flush then reconciles, last-writer-wins).
    base_etag: Option<String>,
}

/// The DB this node last agreed with the sync bucket: the base of the
/// three-way IAM merge (`ConfigDb::merge_iam_from`).
pub fn sync_base_path(local_path: &std::path::Path) -> PathBuf {
    local_path.with_extension("db.sync-base")
}

/// Record `data` (the DB bytes the bucket now holds) as the merge base.
/// Written to a temp file and renamed, so a crash never leaves half a base.
async fn write_sync_base(local_path: &std::path::Path, data: &[u8]) {
    let base = sync_base_path(local_path);
    let tmp = base.with_extension("sync-base.tmp");
    let res = async {
        tokio::fs::write(&tmp, data).await?;
        tokio::fs::rename(&tmp, &base).await
    }
    .await;
    if let Err(e) = res {
        // A missing base only costs precision: the next merge lets the remote win.
        let _ = tokio::fs::remove_file(&base).await;
        warn!("Config DB S3 sync: could not record the merge base: {e}");
    }
}

/// Park an upload for the next boot's sync start (before any
/// `ConfigDbSync` exists). No base ETag: the flush 412s, merges the remote
/// copy, and uploads on top of it.
pub fn park_upload(local_path: &std::path::Path) -> std::io::Result<()> {
    write_pending_marker(
        &pending_marker_path(local_path),
        &PendingUpload { base_etag: None },
        false,
    )
}

/// Write the park marker, fsync it and its directory; `keep_existing` leaves a marker that is there.
fn write_pending_marker(
    marker: &std::path::Path,
    pending: &PendingUpload,
    keep_existing: bool,
) -> std::io::Result<()> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true);
    if keep_existing {
        opts.create_new(true);
    } else {
        opts.create(true).truncate(true);
    }
    let mut f = match opts.open(marker) {
        Err(e) if keep_existing && e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(()),
        opened => opened?,
    };
    f.write_all(&serde_json::to_vec(pending).unwrap_or_default())?;
    f.sync_all()?;
    crate::config_db::recovery::sync_parent_dir(marker)
}

/// Open the LIVE config DB with the config DB keys. EVERY path that opens it
/// (boot, recovery promotion, `--set-bootstrap-password`) goes through here:
/// when the DB moved to the primary key, the synced copy is still under the
/// old key, so one upload is parked for the sync start, while the old key is
/// still a fallback on the other nodes. With `sync_enabled`, a file older than its
/// merge base (put back from a copy, or new next to a kept base) is rebased onto
/// the base here, before any write or upload; a marked placeholder is not.
/// `sync_enabled = false` parks and rebases nothing (no sync bucket).
///
/// The open can re-encrypt the file, and a running server keeps its own
/// handle on the old file. So the caller must hold the state directory lock
/// (`state_lock` is that proof, and it must be the lock of the DB's own directory): no second process can swap the file.
pub fn open_live_db(
    path: &std::path::Path,
    keys: &crate::config_db::ConfigDbKeys,
    sync_enabled: bool,
    state_lock: &crate::data_dir_lock::DataDirLock,
) -> Result<(ConfigDb, crate::config_db::OpenedWith), crate::config_db::ConfigDbError> {
    if !state_lock.covers(path) {
        return Err(crate::config_db::ConfigDbError::Other(format!(
            "the state directory lock '{}' is not the lock of the directory of '{}'",
            state_lock.path().display(),
            path.display()
        )));
    }
    let (db, opened) = ConfigDb::open_with_keys(path, keys)?;
    if sync_enabled && matches!(opened, crate::config_db::OpenedWith::Migrated(_)) {
        if let Err(e) = park_upload(path) {
            warn!("Could not queue the re-encrypted config DB for upload: {e}");
        }
    }
    // A file older than its base (put back from a copy, or new) is rebased before any write or upload.
    if sync_enabled && !db.is_placeholder()? {
        let base = sync_base_path(path);
        let rebased = db
            .rebase_if_older_than_base(&base, keys.primary.expose())
            .map_err(|e| {
                crate::config_db::ConfigDbError::Other(format!(
                    "the rebase onto the merge base {} failed: {e}. To start without it, \
                     move {} away: the next sync merge is then a union",
                    base.display(),
                    base.display()
                ))
            })?;
        if let Some(report) = rebased {
            log_merge_report(&report, "open");
            if report.changed {
                if let Err(e) = park_upload(path) {
                    warn!("Could not queue the rebased config DB for upload: {e}");
                }
            }
        }
    }
    Ok((db, opened))
}

fn pending_marker_path(local_path: &std::path::Path) -> PathBuf {
    local_path.with_extension("db.sync-pending")
}

fn read_pending_marker(path: &std::path::Path) -> Option<PendingUpload> {
    let bytes = std::fs::read(path).ok()?;
    // An unreadable marker still means "an upload is pending".
    Some(serde_json::from_slice(&bytes).unwrap_or(PendingUpload { base_etag: None }))
}

/// Maximum upload attempts before parking the work on the poll flush.
const MAX_UPLOAD_ATTEMPTS: u32 = 3;

/// Upload the config DB with reconcile-then-retry CAS-conflict handling.
///
/// Converges because each retry merges peer state FIRST (revocations are
/// monotonic MAX-upserts), so the re-upload carries both sides' facts.
/// On exhaustion the upload is queued (`mark_needs_upload`) so the periodic
/// poll flushes it — a revocation is never silently dropped.
#[allow(clippy::too_many_arguments)]
pub async fn upload_with_reconcile(
    sync: &ConfigDbSync,
    config_db: &Option<Arc<Mutex<ConfigDb>>>,
    db_key: &str,
    iam_state: &SharedIamState,
    external_auth: &Option<Arc<ExternalAuthManager>>,
    sessions: Option<&Arc<crate::session::SessionStore>>,
    context: &str,
) -> Result<(), UploadError> {
    // Serialise this node's own uploads: two concurrent same-node uploads that
    // interleave read-then-PUT let the loser's reconcile whole-table-replace the
    // local IAM with an older remote blob, deleting a just-committed row (H10).
    let _guard = sync.upload_lock.lock().await;
    let mut last_err = UploadError::Other("upload never attempted".to_string());
    for attempt in 1..=MAX_UPLOAD_ATTEMPTS {
        // Re-read per attempt: a reconcile below changes the file.
        let data = match read_db_snapshot(sync, config_db).await {
            Ok(d) => d,
            Err(e) => {
                warn!("Config DB sync ({context}): {e}");
                last_err = UploadError::Other(e);
                break;
            }
        };
        match sync.upload(data.clone()).await {
            Ok(()) => {
                write_sync_base(&sync.local_path, &data).await;
                // Under the upload lock the local generation is the uploaded one.
                if let Some(db) = config_db {
                    if let Ok(generation) = db.lock().await.sync_generation() {
                        sync.raise_generation_floor(generation).await;
                    }
                }
                sync.clear_pending_upload();
                sync.record_push(Ok(()));
                return Ok(());
            }
            Err(UploadError::Conflict) => {
                last_err = UploadError::Conflict;
                // Pull + three-way merge the peer's version so the retried
                // upload carries both sides' changes. Only a row changed on
                // BOTH sides resolves last-writer-wins (audited).
                warn!("Config DB sync ({context}): CAS conflict — merging peer state before retry");
                if let Err(e) = pull_locked(
                    sync,
                    config_db,
                    db_key,
                    iam_state,
                    external_auth,
                    sessions,
                    context,
                )
                .await
                {
                    warn!("Config DB sync ({context}): reconcile download failed: {e}");
                }
            }
            Err(UploadError::NoCopyKnown) => {
                // Read the bucket: a copy there is replaced on the next try; none parks the upload.
                if let Err(e) = pull_locked(
                    sync,
                    config_db,
                    db_key,
                    iam_state,
                    external_auth,
                    sessions,
                    context,
                )
                .await
                {
                    warn!("Config DB sync ({context}): download of the synced copy failed: {e}");
                }
                if sync.last_etag.read().await.is_some() {
                    // The copy is known now: the next try (or the poll flush) sends `If-Match`.
                    last_err = UploadError::Conflict;
                } else {
                    last_err = UploadError::Other(match sync.copy_exists().await {
                        Ok(false) => {
                            sync.waiting_for_copy.store(true, Ordering::SeqCst);
                            copy_gone_text(&sync.bucket, &sync.object_key, None)
                        }
                        Ok(true) => format!(
                            "The synced copy '{}' in the sync bucket '{}' is not merged yet. This \
                             instance writes no copy until it merges one; the next poll tries \
                             again (a pull error, when there is one, says why)",
                            sync.object_key, sync.bucket
                        ),
                        Err(e) => format!(
                            "The synced copy '{}' in the sync bucket '{}' could not be read: {e}",
                            sync.object_key, sync.bucket
                        ),
                    });
                    break;
                }
            }
            Err(UploadError::CopyGone(e)) => {
                // Another `If-Match` PUT can only get the same 404: park now.
                warn!("Config DB sync ({context}): upload attempt {attempt} failed: {e}");
                last_err = UploadError::CopyGone(e);
                break;
            }
            Err(UploadError::Other(e)) => {
                warn!("Config DB sync ({context}): upload attempt {attempt} failed: {e}");
                last_err = UploadError::Other(e);
            }
        }
        if attempt < MAX_UPLOAD_ATTEMPTS {
            let jitter_ms = rand::rng().random_range(100..=300);
            tokio::time::sleep(std::time::Duration::from_millis(jitter_ms)).await;
        }
    }
    sync.mark_needs_upload().await;
    sync.record_push(Err(last_err.to_string()));
    warn!("Config DB sync ({context}): upload retries exhausted — queued for next poll tick");
    Err(last_err)
}

/// Download the remote DB when it changed and merge its IAM into the live DB.
/// Returns `Ok(None)` when the local copy is current, `Ok(Some(applied))`
/// after a download. Holds the upload lock: a merge and an upload never
/// interleave, so the merge base always matches what the bucket held.
#[allow(clippy::too_many_arguments)]
pub async fn pull_and_merge(
    sync: &ConfigDbSync,
    config_db: &Option<Arc<Mutex<ConfigDb>>>,
    db_key: &str,
    iam_state: &SharedIamState,
    external_auth: &Option<Arc<ExternalAuthManager>>,
    sessions: Option<&Arc<crate::session::SessionStore>>,
    context: &str,
) -> Result<Option<bool>, String> {
    let _guard = sync.upload_lock.lock().await;
    pull_locked(
        sync,
        config_db,
        db_key,
        iam_state,
        external_auth,
        sessions,
        context,
    )
    .await
}

/// What the periodic sync waits before its next round.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PollWait {
    /// The regular 5-minute tick.
    Tick,
    /// The IAM database is not confirmed: try again soon.
    Backoff(std::time::Duration),
}

/// THE wait of the periodic sync (pure): the 5-minute tick once `settled` (IAM confirmed, no
/// park that waits for a deleted copy), else 5 s doubling to 60 s (`rounds` = unsettled rounds).
pub fn poll_wait(settled: bool, rounds: u32) -> PollWait {
    if settled {
        PollWait::Tick
    } else {
        PollWait::Backoff(crate::coordination::atomicity::unknown_recheck_delay(
            rounds,
        ))
    }
}

/// One round of the periodic sync: pull and merge, then flush an upload
/// that exhausted its retries earlier ([`flush_owed_upload`]; a parked
/// revocation or mutation must not wait for the next admin action). A pull
/// that ends well confirms the IAM database in the process status.
pub async fn poll_round(
    sync: &Arc<ConfigDbSync>,
    config_db: &Option<Arc<Mutex<ConfigDb>>>,
    db_key: &str,
    iam_state: &SharedIamState,
    external_auth: &Option<Arc<ExternalAuthManager>>,
    sessions: Option<&Arc<crate::session::SessionStore>>,
) {
    match pull_and_merge(
        sync,
        config_db,
        db_key,
        iam_state,
        external_auth,
        sessions,
        "periodic poll",
    )
    .await
    {
        Ok(Some(_)) => {}
        Ok(None) => tracing::debug!("Config DB S3 sync poll: no changes"),
        Err(e) => warn!(
            "Config DB S3 sync poll failed (bucket '{}', config_sync_bucket): {}",
            sync.bucket, e
        ),
    }
    flush_owed_upload(
        sync,
        config_db,
        db_key,
        iam_state,
        external_auth,
        sessions,
        "poll flush",
    )
    .await;
}

/// How [`flush_owed_upload`] ended.
#[derive(Debug)]
pub enum Flush {
    /// No upload is parked.
    NotOwed,
    /// The synced copy is gone and no upload can land (the push error says why): the park stays.
    CopyGone,
    /// The worker run that uploads the parked change ended; `Err` = the push error after it.
    Ran(Result<(), String>),
}

/// THE flush of a parked upload: through the node's one upload worker, which runs
/// in its own task; this waits for the end of the run that uploads the change, and a
/// dropped wait cancels nothing. The park stays until an upload succeeds.
#[allow(clippy::too_many_arguments)]
pub async fn flush_owed_upload(
    sync: &Arc<ConfigDbSync>,
    config_db: &Option<Arc<Mutex<ConfigDb>>>,
    db_key: &str,
    iam_state: &SharedIamState,
    external_auth: &Option<Arc<ExternalAuthManager>>,
    sessions: Option<&Arc<crate::session::SessionStore>>,
    context: &'static str,
) -> Flush {
    if !sync.has_pending_upload() {
        return Flush::NotOwed;
    }
    // While the copy is gone, a PUT of the whole DB can only fail: send none.
    if let Err(why) = sync.upload_can_land().await {
        sync.record_push(Err(why));
        return Flush::CopyGone;
    }
    let (worker, end) = sync.uploads.trigger_with_end();
    if let Some(worker) = worker {
        let ctx = UploadCtx::new(config_db, db_key, iam_state, external_auth, sessions);
        upload_coalescer::spawn(sync, worker, ctx, context);
    }
    end.wait().await;
    Flush::Ran(match sync.status().push_error {
        Some(e) => Err(e),
        None => Ok(()),
    })
}

/// THE periodic sync: for ever, wait ([`poll_wait`]), then one round
/// ([`poll_round`]). Used by the boot's sync and by the one that the boot
/// builds later when its first build failed.
pub async fn run_poll_loop(
    sync: Arc<ConfigDbSync>,
    config_db: Option<Arc<Mutex<ConfigDb>>>,
    db_key: String,
    iam_state: SharedIamState,
    external_auth: Option<Arc<ExternalAuthManager>>,
    sessions: Arc<crate::session::SessionStore>,
) {
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(300));
    // A slow round delays the next tick; it does not start a burst of
    // catch-up rounds.
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // The first tick is immediate: the startup sync already ran.
    tick.tick().await;
    let mut rounds: u32 = 0;
    loop {
        // A park polls soon only while it waits for a deleted copy to come back.
        let waits_for_copy =
            sync.has_pending_upload() && sync.waiting_for_copy.load(Ordering::SeqCst);
        let settled = sync.iam_confirmed() && !waits_for_copy;
        rounds = if settled { 0 } else { rounds.saturating_add(1) };
        match poll_wait(settled, rounds) {
            PollWait::Tick => {
                tokio::select! {
                    _ = tick.tick() => {}
                    // A new park ends the tick wait: the backoff polls for the copy.
                    _ = sync.park_wake.notified() => continue,
                }
            }
            PollWait::Backoff(wait) => tokio::time::sleep(wait).await,
        }
        poll_round(
            &sync,
            &config_db,
            &db_key,
            &iam_state,
            &external_auth,
            Some(&sessions),
        )
        .await;
    }
}

/// `pull_and_merge` for a caller that already holds the upload lock.
async fn pull_locked(
    sync: &ConfigDbSync,
    config_db: &Option<Arc<Mutex<ConfigDb>>>,
    db_key: &str,
    iam_state: &SharedIamState,
    external_auth: &Option<Arc<ExternalAuthManager>>,
    sessions: Option<&Arc<crate::session::SessionStore>>,
    context: &str,
) -> Result<Option<bool>, String> {
    let dl = match sync.download_if_newer().await {
        Ok(Some(dl)) => dl,
        Ok(None) => return Ok(None),
        Err(e) => {
            sync.record_pull(Err(e.clone()));
            return Err(e);
        }
    };
    let floor = match sync.generation_floor().await {
        Ok(f) => f,
        Err(e) => {
            let _ = tokio::fs::remove_file(&dl.temp_path).await;
            sync.record_pull(Err(e.clone()));
            return Err(e);
        }
    };
    let merged = reopen_and_rebuild_iam(
        config_db,
        db_key,
        iam_state,
        external_auth,
        sessions,
        &dl.temp_path,
        floor,
        context,
    )
    .await;
    let applied = merged.is_ok();
    if let Ok(copy) = &merged {
        sync.raise_generation_floor(copy.generation).await;
    }
    match &merged {
        Ok(copy) => {
            sync.record_iam_modes(
                copy.local_iam_mode,
                copy.remote_iam_mode,
                dl.etag.as_deref(),
            );
            sync.record_pull(Ok(()));
        }
        Err(e) => {
            sync.record_pull_failure(e.failure, format!("the IAM merge failed: {}", e.message))
        }
    }
    // Commit the ETag only on a successful merge so a failure retries.
    if applied {
        sync.commit_downloaded_etag(dl.etag).await;
        // The synced object is under a fallback key (a rotation's previous
        // key): queue an upload so it moves to the
        // primary key while the old key is still accepted.
        if dl.migrated {
            sync.mark_needs_upload().await;
        }
    }
    Ok(Some(applied))
}

/// The log lines and audit entries of one IAM merge (rebase, union, each conflict).
fn log_merge_report(report: &crate::config_db::iam_merge::MergeReport, context: &str) {
    if report.live_older_than_base {
        warn!(
            "Config DB S3 sync ({context}): the config DB is older than its merge base (put \
             back from a copy?) — rebased onto the base; rows only the old file holds are kept aside"
        );
        crate::audit::audit_log(
            "iam_sync_rebased",
            "config-sync",
            "config DB older than its merge base: rebased, old-only rows kept aside",
            &axum::http::HeaderMap::new(),
            "",
            "",
        );
    } else if !report.base_used {
        info!(
            "Config DB S3 sync ({context}): no merge base yet — merged as a union, so a \
             delete that was not synced yet comes back (first sync or upgrade)"
        );
    }
    for c in &report.conflicts {
        warn!(
            "Config DB S3 sync ({context}): {} '{}' changed on this node and a peer; kept {}",
            c.table, c.target, c.resolution
        );
        let action = if c.resolution == "held" {
            "iam_sync_held"
        } else if c.resolution == crate::config_db::iam_merge::LINK_CONFLICT {
            "iam_external_link_conflict"
        } else {
            "iam_sync_conflict"
        };
        crate::audit::audit_log(
            action,
            "config-sync",
            &format!("{}:{} -> {}", c.table, c.target, c.resolution),
            &axum::http::HeaderMap::new(),
            "",
            "",
        );
    }
}

/// Reopen the config DB file after an S3-sync download has replaced it
/// on disk, and rebuild the in-memory IAM index from the new content.
///
/// Moved into `config_db_sync` so it can be shared by:
///   - startup sync (`init_config_sync`)
///   - the periodic poll task (`spawn_config_sync_poll`)
///   - the operator-triggered `POST /api/admin/config/sync-now` endpoint
///
/// Previously lived in `src/startup.rs`, which is a binary-only module
/// (not re-exported by `lib.rs`), so the admin handler couldn't reach
/// it. Keeping this function in the library side preserves the "one
/// path for config-sync state application" invariant — any future
/// trigger mounts on top without re-implementing IAM index + external
/// auth rebuild.
///
/// Gracefully no-ops when `config_db` is `None` (legacy/open-access
/// mode, no IAM DB to reopen).
/// Returns the sync generation of the accepted copy (and the IAM modes) if the IAM merge was
/// applied (so the caller can commit the downloaded ETag and raise the
/// generation floor); `Err(why)` on any failure, so the next poll retries.
/// `floor`: the generation floor of the node (`ConfigDb::merge_iam_from`).
#[allow(clippy::too_many_arguments)]
pub async fn reopen_and_rebuild_iam(
    config_db: &Option<Arc<Mutex<ConfigDb>>>,
    db_key: &str,
    iam_state: &SharedIamState,
    external_auth: &Option<Arc<ExternalAuthManager>>,
    sessions: Option<&Arc<crate::session::SessionStore>>,
    downloaded: &std::path::Path,
    floor: i64,
    context: &str,
) -> Result<AppliedCopy, MergeError> {
    let Some(db_arc) = config_db else {
        // No live DB (legacy/open mode) — nothing to merge into. Drop the temp.
        // Treat as applied (there's no IAM to converge), so we don't re-download.
        let _ = tokio::fs::remove_file(downloaded).await;
        return Ok(AppliedCopy::default());
    };
    let db = db_arc.lock().await;
    // B3: merge ONLY the IAM tables out of the downloaded peer DB into the live
    // connection. Job state lives in the jobs DB (`config_db::jobs_db`); a
    // copy from an older peer still carries job tables, and nothing reads
    // them. D16: a three-way merge
    // against the last synced DB, so a change on either side survives.
    let base = sync_base_path(db.local_path());
    let merge = db.merge_iam_from(downloaded, Some(&base), db_key, floor);
    let report = match merge {
        Ok(report) => {
            // The downloaded copy is what the bucket holds now: the next base.
            if let Err(e) = tokio::fs::rename(downloaded, &base).await {
                warn!("Config DB S3 sync ({context}): could not record the merge base: {e}");
                let _ = tokio::fs::remove_file(downloaded).await;
                let _ = tokio::fs::remove_file(&base).await;
            }
            report
        }
        Err(e) => {
            let _ = tokio::fs::remove_file(downloaded).await;
            warn!(
                "Config DB S3 sync ({}): failed to merge IAM after download: {}",
                context, e
            );
            if let crate::config_db::ConfigDbError::MergeRefused { row } = &e {
                let action = if row.starts_with(crate::config_db::iam_merge::LINK_CONFLICT_REFUSED)
                {
                    "iam_external_link_conflict"
                } else {
                    "iam_sync_merge_refused"
                };
                crate::audit::audit_log(
                    action,
                    "config-sync",
                    row,
                    &axum::http::HeaderMap::new(),
                    "",
                    "",
                );
            }
            return Err(MergeError {
                failure: merge_failure_kind(&e),
                message: e.to_string(),
            });
        }
    };
    log_merge_report(&report, context);
    if let Some(sessions) = sessions {
        let ended = sessions.revoke_external_user_ids(&report.stale_user_ids);
        if ended > 0 {
            info!(
                "Config DB S3 sync ({context}): ended {ended} external session(s) whose user id moved"
            );
        }
    }

    // Read the providers before anything changes: a read error keeps the
    // current IAM index and providers (see `rebuild_iam_index`).
    let providers = match external_auth {
        Some(_) => Some(db.load_auth_providers().map_err(|e| {
            let why = format!("the OAuth providers could not be read from the merged DB: {e}");
            warn!("Config DB S3 sync ({context}): IAM state kept as it was: {why}");
            why
        })?),
        None => None,
    };
    // Rebuild IAM index from the new DB
    rebuild_iam_index(&db, iam_state, context)?;

    // Refresh the session-revocation snapshot from the just-merged table so a
    // revoke performed on another instance takes effect here (the cross-instance
    // stolen-cookie escape hatch).
    if let Some(sessions) = sessions {
        if let Ok(rows) = db.load_session_revocations() {
            sessions.set_revocations(rows);
        }
    }

    // Rebuild ExternalAuthManager from the new DB. Discovery runs in the
    // background and is never awaited here: this path runs at the boot of
    // an HA node and under `upload_lock`, and a hanging identity provider
    // must stall neither.
    if let (Some(ext_auth), Some(providers)) = (external_auth.as_ref(), providers) {
        // ALWAYS rebuild — an EMPTY list means every provider was deleted on the
        // peer, and skipping the rebuild would leave the deleted provider's live
        // discovery/client config in memory, so OAuth logins through it keep
        // succeeding here indefinitely. Only the async discovery round is skipped
        // when empty (nothing to discover).
        let is_empty = providers.is_empty();
        ext_auth.rebuild(&providers);
        drop(db);
        if !is_empty {
            ext_auth.spawn_discovery();
        }
        info!(
            "External auth providers rebuilt from S3-synced DB ({} providers) [{}]",
            ext_auth.provider_names().len(),
            context
        );
    }
    Ok(AppliedCopy {
        generation: report.remote_generation,
        local_iam_mode: report.local_iam_mode,
        remote_iam_mode: report.remote_iam_mode,
    })
}

/// What [`reopen_and_rebuild_iam`] applied: the copy's sync generation and the
/// IAM modes of this node and of the copy's writer.
#[derive(Debug, Default, Clone, Copy)]
pub struct AppliedCopy {
    pub generation: i64,
    pub local_iam_mode: Option<crate::config_sections::IamMode>,
    pub remote_iam_mode: Option<crate::config_sections::IamMode>,
}

/// Rebuild the in-memory IAM index from `db` (after a sync merge). A read
/// error keeps the current index: an empty read is not "no users", and an
/// index with nobody in it refuses every IAM client. The `Err` keeps the
/// downloaded ETag uncommitted, so the next poll merges and rebuilds again.
fn rebuild_iam_index(
    db: &ConfigDb,
    iam_state: &SharedIamState,
    context: &str,
) -> Result<(), String> {
    let read = |what: &str, e: crate::config_db::ConfigDbError| {
        let why = format!("the {what} could not be read from the merged DB: {e}");
        warn!("Config DB S3 sync ({context}): IAM index kept as it was: {why}");
        why
    };
    let snapshot = db.load_iam_snapshot().map_err(|e| read("IAM users", e))?;
    let count = snapshot.users.len();
    let group_count = snapshot.groups.len();
    if let Ok(rules) = db.load_group_mapping_rules() {
        crate::iam::external_auth::mapping::warn_stored_rules(&rules);
    }
    // An empty synced DB applies THIS node's empty-set outcome (its own
    // config: pair, `authentication: none`, or deny all).
    let current = iam_state.load();
    let when_empty = current.when_empty();
    let emptied = snapshot.users.is_empty() && current.has_iam_users();
    let state = IamIndex::build_bound_state(snapshot, when_empty.clone());
    if emptied {
        // A peer emptied the DB: it cannot be refused (the peers converge),
        // so it is recorded where the operator looks.
        warn!(
            "Config DB S3 sync ({context}): the synced DB holds no IAM user; now {}",
            when_empty.describe()
        );
        crate::audit::audit_log(
            "iam_sync_emptied",
            "config-sync",
            when_empty.describe(),
            &axum::http::HeaderMap::new(),
            "",
            "",
        );
    }
    if matches!(&state, IamState::Iam(_)) {
        info!(
            "IAM index rebuilt from S3-synced DB ({} users, {} groups) [{}]",
            count, group_count, context
        );
    }
    iam_state.store(Arc::new(state));
    Ok(())
}

#[cfg(test)]
mod iam_rebuild_tests {
    use super::*;

    /// A DB read error during the rebuild after a sync merge (a locked or
    /// damaged table) was read as "no users": the node stored an IAM index
    /// with nobody in it, and every IAM client got 403 until the next
    /// change on a peer.
    #[test]
    fn a_db_read_error_keeps_the_current_iam_state() {
        let db = ConfigDb::in_memory("iam-rebuild-test-key").unwrap();
        db.test_iam()
            .create_user("alice", "AKALICE0000000000001", "alice-secret", true, &[])
            .unwrap();
        let iam_state: SharedIamState =
            Arc::new(arc_swap::ArcSwap::from_pointee(IamIndex::build_iam_state(
                db.load_users().unwrap(),
                db.load_groups().unwrap(),
                crate::iam::EmptyIamOutcome::DenyAll,
            )));
        assert!(iam_state.load().has_iam_users());
        db.conn.execute_batch("DROP TABLE group_members").unwrap();

        let rebuilt = rebuild_iam_index(&db, &iam_state, "test");
        assert!(
            iam_state.load().has_iam_users(),
            "a read error emptied the IAM index"
        );
        assert!(rebuilt.is_err(), "the caller must not commit the ETag");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A TCP front for `target` that drops every connection while `up` is
    /// false and forwards it while true: the shape of a coordination
    /// store that is down, then back.
    async fn flaky_front(target: String, up: Arc<AtomicBool>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let target = target.trim_start_matches("http://").to_string();
        tokio::spawn(async move {
            loop {
                let Ok((mut inbound, _)) = listener.accept().await else {
                    return;
                };
                if !up.load(Ordering::SeqCst) {
                    continue; // dropped
                }
                let target = target.clone();
                tokio::spawn(async move {
                    if let Ok(mut outbound) = tokio::net::TcpStream::connect(target).await {
                        let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                    }
                });
            }
        });
        format!("http://{addr}")
    }

    /// The node recovers alone. The pulls fail while the coordination
    /// store is down: the IAM database stays unconfirmed (the wait is the
    /// short backoff, the node is not ready, an IAM user gets the 503).
    /// When the store is back, the next round of the periodic sync confirms
    /// the database: the node is ready again, with no restart and no manual
    /// confirmation.
    #[tokio::test]
    async fn the_periodic_sync_confirms_the_iam_database_when_the_store_returns() {
        use crate::coordination::{if_match::ProfileCell, CoordinationStatus};
        use crate::iam::{IamIndex, IamState};
        let (fake_endpoint, _fake) = crate::storage::fake_s3::start().await;
        let up = Arc::new(AtomicBool::new(false));
        let endpoint = flaky_front(fake_endpoint, up.clone()).await;
        let status = CoordinationStatus::with_bucket(ProfileCell::unknown(), false);
        let iam: SharedIamState = Arc::new(arc_swap::ArcSwap::from_pointee(IamState::Iam(
            IamIndex::from_users(vec![]),
        )));
        status.attach_iam(iam.clone());
        let dir = tempfile::tempdir().unwrap();
        let sync = ConfigDbSync::new(
            &BackendConfig::S3 {
                endpoint: Some(endpoint),
                region: "us-east-1".into(),
                force_path_style: true,
                access_key_id: Some("k".into()),
                secret_access_key: Some("s".into()),
                allow_local: true,
                session_token: None,
            },
            "b".into(),
            "k.db".into(),
            dir.path().join("deltaglider_config.db"),
            crate::config_db::ConfigDbKeys::primary_only(&"k".repeat(40)),
        )
        .await
        .unwrap()
        .with_status(status.clone());
        let sync = Arc::new(sync);
        let sessions = Arc::new(crate::session::SessionStore::new());
        let key = "k".repeat(40);
        let round = || poll_round(&sync, &None, &key, &iam, &None, Some(&sessions));

        round().await;
        assert!(!sync.iam_confirmed(), "a failed pull confirms nothing");
        assert!(status.refuses_iam_users());
        assert!(status.credential_view(&iam.load()).is_err());
        assert_eq!(
            poll_wait(sync.iam_confirmed(), 1),
            PollWait::Backoff(std::time::Duration::from_secs(5))
        );

        up.store(true, Ordering::SeqCst);
        round().await;
        assert!(sync.iam_confirmed(), "the next round confirms the database");
        assert!(!status.refuses_iam_users());
        assert!(status.credential_view(&iam.load()).is_ok());
        assert_eq!(poll_wait(sync.iam_confirmed(), 0), PollWait::Tick);
    }

    /// Which pull outcomes confirm the local IAM database: the ones where
    /// the store answered and this release cannot use its copy.
    #[test]
    fn a_copy_this_release_cannot_use_confirms_the_local_database() {
        use PullFailure::*;
        // (failure, confirms)
        for (failure, confirms) in [
            (NoAnswer, false),
            (RemoteSchemaNewer, true),
            (RemoteSchemaOlder, true),
            (RefusedAsRollback, true),
            (Other, false),
        ] {
            assert_eq!(
                pull_failure_confirms_local_db(failure),
                confirms,
                "{failure:?}"
            );
        }
    }

    /// A merge error confirms the local database only when the copy is
    /// refused by sync GENERATION. Any other error keeps it unconfirmed.
    #[test]
    fn only_a_refusal_by_generation_is_a_rollback_that_confirms() {
        use crate::config_db::ConfigDbError;
        use PullFailure::*;
        let refused = ConfigDbError::RollbackRefused {
            detail: "old".into(),
        };
        // (error, failure kind, confirms)
        for (error, kind, confirms) in [
            (refused, RefusedAsRollback, true),
            (ConfigDbError::Other("disk full".into()), Other, false),
            (ConfigDbError::Refused("no".into()), Other, false),
        ] {
            assert_eq!(merge_failure_kind(&error), kind, "{error}");
            assert_eq!(pull_failure_confirms_local_db(kind), confirms, "{error}");
        }
        // The kind travels with the error: no text is matched.
        let from_text = MergeError::from("synced copy refused as a rollback".to_string());
        assert_eq!(from_text.failure, Other);
    }

    /// A refused copy confirms the database at its first pull, and its error
    /// log is rate limited.
    #[tokio::test]
    async fn a_refused_copy_confirms_once_and_logs_rarely() {
        use crate::coordination::status::IamSync;
        use crate::coordination::{if_match::ProfileCell, CoordinationStatus};
        assert!(refusal_log_due(None, 1_000));
        assert!(!refusal_log_due(Some(1_000), 1_000 + 599));
        assert!(refusal_log_due(Some(1_000), 1_000 + 600));

        let (endpoint, _fake) = crate::storage::fake_s3::start().await;
        let status = CoordinationStatus::with_bucket(ProfileCell::unknown(), false);
        let dir = tempfile::tempdir().unwrap();
        let sync = ConfigDbSync::new(
            &BackendConfig::S3 {
                endpoint: Some(endpoint),
                region: "us-east-1".into(),
                force_path_style: true,
                access_key_id: Some("k".into()),
                secret_access_key: Some("s".into()),
                allow_local: true,
                session_token: None,
            },
            "b".into(),
            "k.db".into(),
            dir.path().join("deltaglider_config.db"),
            crate::config_db::ConfigDbKeys::primary_only(&"k".repeat(40)),
        )
        .await
        .unwrap()
        .with_status(status.clone());
        // No answer, and a copy that cannot be opened: still unconfirmed.
        sync.record_pull_failure(PullFailure::NoAnswer, "timeout".into());
        sync.record_pull_failure(PullFailure::Other, "cannot be opened".into());
        assert_eq!(status.iam_sync(), IamSync::Unconfirmed);
        // The store answered with a copy from a newer release: confirmed.
        sync.record_pull_failure(PullFailure::RemoteSchemaNewer, "schema v99".into());
        assert_eq!(status.iam_sync(), IamSync::Confirmed);
        assert!(
            sync.health.lock().pull_error.is_some(),
            "the cause stays visible"
        );
    }

    #[test]
    fn the_reprobe_logs_at_a_change_and_then_at_a_low_rate() {
        assert!(reprobe_log_due(true, 0));
        assert!(!reprobe_log_due(false, 0));
        assert!(!reprobe_log_due(false, REPROBE_RELOG_EVERY - 1));
        assert!(reprobe_log_due(false, REPROBE_RELOG_EVERY));
    }

    #[test]
    fn the_poll_wait_backs_off_while_unconfirmed() {
        use std::time::Duration;
        let secs = |s| PollWait::Backoff(Duration::from_secs(s));
        assert_eq!(poll_wait(true, 0), PollWait::Tick);
        assert_eq!(poll_wait(true, 9), PollWait::Tick);
        for (rounds, want) in [(1, 5), (2, 10), (3, 20), (4, 40), (5, 60), (50, 60)] {
            assert_eq!(poll_wait(false, rounds), secs(want), "round {rounds}");
        }
    }

    fn proven() -> Result<CoordinationValidation, CasValidationFailure> {
        Ok(CoordinationValidation::Probed {
            profile: Default::default(),
        })
    }

    #[test]
    fn the_reprobe_step_table() {
        let unknown = || Err(CasValidationFailure::Indeterminate("timeout".into()));
        let noncas = || Err(CasValidationFailure::NonCas);
        let refused = || {
            Err(CasValidationFailure::Misconfigured {
                detail: "NoSuchBucket".into(),
                propagates: true,
            })
        };
        let again = |noncas_streak| ReprobeStep::Again { noncas_streak };
        // (verdict, streak before, want)
        let cases = [
            (proven(), 0, ReprobeStep::Proven),
            (proven(), 1, ReprobeStep::Proven),
            (unknown(), 0, again(0)),
            // an unknown verdict between two definitive ones breaks the streak
            (unknown(), 1, again(0)),
            (noncas(), 0, again(1)),
            (noncas(), 1, ReprobeStep::Shutdown),
            (refused(), 0, again(0)),
            // a refused write never stops a running node
            (refused(), 1, again(0)),
            (refused(), 5, again(0)),
        ];
        for (verdict, streak, want) in cases {
            assert_eq!(reprobe_step(&verdict, streak), want, "{verdict:?} {streak}");
        }
    }

    /// The boot waits only for a refusal that can propagate, only inside the
    /// window, and stops at the first answer that is not one.
    #[tokio::test]
    async fn the_boot_waits_only_for_a_refusal_that_can_propagate() {
        use std::time::Duration;
        let refusal = |propagates| CasValidationFailure::Misconfigured {
            detail: "d".into(),
            propagates,
        };
        let secs = Duration::from_secs;
        assert!(boot_retries_refusal(&refusal(true), secs(0), secs(30)));
        assert!(boot_retries_refusal(&refusal(true), secs(29), secs(30)));
        assert!(!boot_retries_refusal(&refusal(true), secs(30), secs(30)));
        assert!(!boot_retries_refusal(&refusal(false), secs(0), secs(30)));
        assert!(!boot_retries_refusal(
            &CasValidationFailure::NonCas,
            secs(0),
            secs(30)
        ));

        // Two refusals, then the bucket is there: the boot goes on.
        let calls = std::sync::atomic::AtomicU32::new(0);
        let out = validate_with_grace(
            || async {
                if calls.fetch_add(1, Ordering::SeqCst) < 2 {
                    Err(refusal(true))
                } else {
                    proven()
                }
            },
            secs(30),
            Duration::from_millis(1),
        )
        .await;
        assert!(out.is_ok());
        assert_eq!(calls.load(Ordering::SeqCst), 3);

        // A refusal that stays is final once the window ends.
        let calls = std::sync::atomic::AtomicU32::new(0);
        let out = validate_with_grace(
            || async {
                calls.fetch_add(1, Ordering::SeqCst);
                Err(refusal(true))
            },
            Duration::from_millis(20),
            Duration::from_millis(5),
        )
        .await;
        assert!(matches!(
            out,
            Err(CasValidationFailure::Misconfigured { .. })
        ));
        assert!(calls.load(Ordering::SeqCst) >= 2);

        // A refusal that cannot propagate is not retried.
        let calls = std::sync::atomic::AtomicU32::new(0);
        let out = validate_with_grace(
            || async {
                calls.fetch_add(1, Ordering::SeqCst);
                Err(refusal(false))
            },
            secs(30),
            Duration::from_millis(1),
        )
        .await;
        assert!(out.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn each_verdict_has_its_own_word() {
        let words = [
            verdict_word(&proven()),
            verdict_word(&Err(CasValidationFailure::NonCas)),
            verdict_word(&Err(CasValidationFailure::Misconfigured {
                detail: "x".into(),
                propagates: false,
            })),
            verdict_word(&Err(CasValidationFailure::Indeterminate("x".into()))),
        ];
        let distinct: std::collections::HashSet<_> = words.iter().collect();
        assert_eq!(distinct.len(), words.len(), "{words:?}");
    }

    /// The probe's kinds map one to one: only a refused write names the
    /// configuration.
    #[test]
    fn a_probe_error_keeps_its_kind() {
        use crate::coordination::cas_probe::{ProbeError, ProbeErrorKind};
        let of = |kind| {
            CasValidationFailure::from(ProbeError {
                kind,
                detail: "d".into(),
                propagates: false,
            })
        };
        assert_eq!(
            of(ProbeErrorKind::Misconfigured),
            CasValidationFailure::Misconfigured {
                detail: "d".into(),
                propagates: false
            }
        );
        assert_eq!(
            of(ProbeErrorKind::Indeterminate),
            CasValidationFailure::Indeterminate("d".into())
        );
        let text = of(ProbeErrorKind::Misconfigured).describe_for_coordination("dgp-sync");
        assert!(
            text.contains("'dgp-sync'") && text.contains("config_sync_bucket"),
            "{text}"
        );
    }

    /// A writer with no proven profile refuses (retryable); a proven cell
    /// writes. The upload sends nothing before the check.
    #[tokio::test]
    async fn an_upload_with_an_unknown_profile_refuses_and_a_proven_one_writes() {
        let dir = tempfile::tempdir().unwrap();
        let cell = crate::coordination::if_match::ProfileCell::unknown();
        let sync = ConfigDbSync::new(
            &dead_s3_backend(),
            "coord".into(),
            "db".into(),
            dir.path().join("config.db"),
            crate::config_db::ConfigDbKeys::primary_only(&"k".repeat(40)),
        )
        .await
        .unwrap()
        .with_profile_cell(cell.clone());
        match sync.upload(vec![1, 2, 3]).await {
            Err(UploadError::Other(e)) => {
                assert_eq!(e, crate::coordination::if_match::NOT_PROVEN)
            }
            other => panic!("an unknown profile must refuse: {other:?}"),
        }
        cell.prove(Default::default());
        // Proven: the write is attempted, and fails on the dead endpoint.
        match sync.upload(vec![1, 2, 3]).await {
            Err(UploadError::Other(e)) => {
                assert_ne!(e, crate::coordination::if_match::NOT_PROVEN);
                // The text names the step, the bucket and the cause, not only "service error".
                assert!(
                    e.starts_with("Upload of the config DB to the sync bucket 'coord' failed: ")
                        && e.contains("the store"),
                    "{e}"
                );
            }
            other => panic!("the dead endpoint must fail the write: {other:?}"),
        }
    }

    /// The sync path (boot of an HA node, the poller) publishes the providers
    /// of the merged DB and never waits for their discovery: an identity
    /// provider that accepts a connection and never answers must not hold
    /// `upload_lock` or the boot.
    #[tokio::test]
    async fn the_sync_rebuild_does_not_wait_for_a_hanging_identity_provider() {
        // An IdP that accepts connections and never answers.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let issuer = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let mut held = Vec::new();
            for stream in listener.incoming().flatten() {
                held.push(stream);
            }
        });
        const PASS: &str = "sync-test-pass";
        let dir = tempfile::tempdir().unwrap();
        let live_path = dir.path().join("live.db");
        let remote_path = dir.path().join("remote.db");
        let live = ConfigDb::open_or_create(&live_path, PASS).unwrap();
        {
            let remote = ConfigDb::open_or_create(&remote_path, PASS).unwrap();
            remote
                .test_iam()
                .create_auth_provider(
                    &crate::config_db::auth_providers::CreateAuthProviderRequest {
                        name: "corp".parse().unwrap(),
                        provider_type: "oidc".into(),
                        enabled: true,
                        priority: 0,
                        display_name: None,
                        client_id: Some("c".into()),
                        client_secret: Some("s".into()),
                        issuer_url: Some(issuer),
                        scopes: "openid".into(),
                        extra_config: Some(
                            crate::iam::external_auth::settings::ProviderSettings::of(
                                serde_json::json!({ "allow_local": true }),
                            ),
                        ),
                    },
                )
                .unwrap();
        }
        let config_db = Some(Arc::new(Mutex::new(live)));
        let iam: SharedIamState = Arc::new(arc_swap::ArcSwap::from_pointee(
            crate::iam::IamState::Disabled,
        ));
        let ext = Arc::new(ExternalAuthManager::new(Default::default()));
        // Below the 10 s request timeout of the discovery, which would end a
        // rebuild that waits for it.
        tokio::time::timeout(
            std::time::Duration::from_secs(8),
            reopen_and_rebuild_iam(
                &config_db,
                PASS,
                &iam,
                &Some(ext.clone()),
                None,
                &remote_path,
                0,
                "test",
            ),
        )
        .await
        .expect("the sync rebuild waited on discovery")
        .expect("the merge applies");
        assert!(ext.get_provider("corp").is_some());
        assert!(ext.discovery_running(), "discovery runs in the background");
    }

    /// Only `settle_coordination` may end the process on a coordination
    /// verdict, and the re-probe never does: it asks for a graceful
    /// shutdown. A hand-written `process::exit` in the coordination section
    /// of `startup.rs` would bring F12 back (a transient blip kills the
    /// pod), and an exit in the re-probe would skip the drain.
    #[test]
    fn only_settle_coordination_exits_the_process_on_a_coordination_verdict() {
        crate::source_scan::subject::require_defined(
            "only_settle_coordination_exits_the_process_on_a_coordination_verdict",
            &[
                "settle_coordination",
                "exit_with_boot_error",
                "validate_coordination_once",
                "build_coordination_lease",
                "build_reference_lock",
                "build_encryption_witness",
                "init_config_sync",
            ],
        );
        let startup = include_str!("startup.rs");
        let from = startup
            .find("// ---- coordination boot (guarded) ----")
            .expect("section start marker");
        let to = startup
            .find("// ---- end coordination boot ----")
            .expect("section end marker");
        let section = &startup[from..to];
        let settle = section
            .find("fn settle_coordination(")
            .expect("settle_coordination");
        let settle_end = section[settle..]
            // A closing brace at column 0 (written as an escape: the source
            // scan counts braces, even in strings).
            .find(&format!("\n{}\n", '\u{7d}'))
            .map(|i| settle + i)
            .expect("end of settle_coordination");
        let outside = format!("{}{}", &section[..settle], &section[settle_end..]);
        assert!(
            !outside.contains("exit_with_boot_error(") && !outside.contains("process::exit("),
            "a coordination verdict ends the process only in settle_coordination"
        );
        assert_eq!(
            section.matches("exit_with_boot_error(").count()
                + section.matches("process::exit(").count(),
            1,
            "settle_coordination holds the one exit"
        );
        // The section holds every coordination builder: a builder outside it
        // would escape the scan.
        for builder in [
            "fn validate_coordination_once(",
            "fn build_coordination_lease(",
            "fn build_reference_lock(",
            "fn build_encryption_witness(",
            "fn init_config_sync(",
        ] {
            assert!(
                section.contains(builder),
                "{builder} is outside the section"
            );
        }
        assert!(section.contains("shutdown::request_exit"));
    }

    /// Every boot site judges the coordination verdict through
    /// `settle_coordination`.
    #[test]
    fn boot_sites_judge_the_coordination_bucket_through_one_rule() {
        let startup = include_str!("startup.rs");
        assert!(startup.contains("settle_coordination(&validation, boot, \"lease build\""));
        assert!(startup.contains("settle_coordination(&validation, boot, \"config sync\""));
        assert_eq!(
            startup
                .matches("coordination bucket validation failed")
                .count(),
            1,
            "only settle_coordination exits on a failed validation"
        );
    }

    /// Every coordination writer is built over the one shared profile cell
    /// (a writer with a private copy never sees the re-probe's verdict).
    #[test]
    fn every_coordination_writer_reads_the_shared_profile_cell() {
        let startup = include_str!("startup.rs");
        assert!(
            startup
                .matches(".with_profile_cell(boot.profile.clone())")
                .count()
                >= 4,
            "S3Lease, S3ReferenceLock, EncryptionWitness and ConfigDbSync each take the cell"
        );
        assert!(!startup.contains(".with_profile(profile)"));
        assert!(!startup.contains("with_if_match"));
    }

    fn dead_s3_backend() -> BackendConfig {
        BackendConfig::S3 {
            // Port 1: connection refused, so every upload fails fast.
            endpoint: Some("http://127.0.0.1:1".into()),
            region: "us-east-1".into(),
            force_path_style: true,
            access_key_id: Some("k".into()),
            secret_access_key: Some("s".into()),
            allow_local: true,
            session_token: None,
        }
    }

    /// The coordination clients (config sync, leases, reference locks,
    /// capability probes) have the request deadline and an SDK retry
    /// partition of their own. They had no deadline (a hung coordination
    /// bucket held a sync or a lock request for ever) and shared the
    /// region's default partition, so its throttles spent one retry quota.
    #[tokio::test]
    async fn coordination_clients_have_a_deadline_and_their_own_retry_partition() {
        let client = ConfigDbSync::build_client(&dead_s3_backend())
            .await
            .unwrap();
        let deadline = client
            .config()
            .timeout_config()
            .and_then(|t| t.operation_timeout());
        assert_eq!(deadline, crate::storage::S3Backend::request_timeout());
        let partition = client.config().retry_partition().map(|p| p.to_string());
        assert!(
            partition
                .as_deref()
                .is_some_and(|p| p.starts_with("dgp-coordination-")),
            "{partition:?}"
        );
    }

    /// A coordination request to a bucket that does not answer ends at
    /// its deadline.
    #[tokio::test]
    async fn a_coordination_request_to_a_hung_bucket_ends() {
        let (endpoint, fake) = crate::storage::fake_s3::start().await;
        fake.set_delay_ms("GET", 10_000);
        let config = BackendConfig::S3 {
            endpoint: Some(endpoint),
            region: "us-east-1".into(),
            force_path_style: true,
            access_key_id: Some("k".into()),
            secret_access_key: Some("s".into()),
            allow_local: true,
            session_token: None,
        };
        let client =
            ConfigDbSync::build_client_with(&config, Some(std::time::Duration::from_millis(300)))
                .await
                .unwrap();
        let get = client.get_object().bucket("b").key("k").send();
        let ended = tokio::time::timeout(std::time::Duration::from_secs(5), get).await;
        assert!(
            matches!(ended, Ok(Err(_))),
            "the request did not end at its deadline"
        );
    }

    #[test]
    fn a_db_upload_deadline_adds_a_second_per_mib() {
        let s = std::time::Duration::from_secs;
        assert_eq!(db_upload_deadline(None, 1 << 30), None);
        assert_eq!(db_upload_deadline(Some(s(30)), 0), Some(s(30)));
        assert_eq!(db_upload_deadline(Some(s(30)), 1), Some(s(31)));
        assert_eq!(db_upload_deadline(Some(s(30)), 300 << 20), Some(s(330)));
    }

    /// The upload snapshot reads the DB file without the DB lock: reading a
    /// 338 MB file under it stalled every request that needs the config DB
    /// (the outbox append of each client PUT/DELETE among them). The bytes
    /// still are one consistent DB.
    #[tokio::test]
    async fn the_upload_snapshot_reads_the_file_without_the_db_lock() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("deltaglider_config.db");
        let key = "k".repeat(40);
        let db = ConfigDb::open_or_create(&db_path, &key).unwrap();
        db.test_iam()
            .create_user("u1", "AKU1000000001", "s1", true, &[])
            .unwrap();
        let sync = ConfigDbSync::new(
            &dead_s3_backend(),
            "sync".into(),
            "k.db".into(),
            db_path.clone(),
            crate::config_db::ConfigDbKeys::primary_only(&key),
        )
        .await
        .unwrap();
        let config_db = Some(Arc::new(Mutex::new(db)));
        let lock = config_db.clone().unwrap();
        let data = read_db_snapshot_with(&sync, &config_db, |path| {
            let free = lock.try_lock().is_ok();
            async move {
                assert!(free, "the DB lock is held while the file is read");
                tokio::fs::read(path).await
            }
        })
        .await
        .unwrap();
        let copy = dir.path().join("uploaded.db");
        std::fs::write(&copy, &data).unwrap();
        let opened = ConfigDb::open_or_create(&copy, &key).unwrap();
        assert_eq!(opened.load_users().unwrap().len(), 1);
        assert_eq!(opened.sync_generation().unwrap(), 1);
        let mut left: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(
            left,
            ["deltaglider_config.db", "uploaded.db"],
            "a snapshot file was left behind"
        );
    }

    /// A write that lands while the file is read could tear the bytes: the
    /// read is repeated, and the upload carries the write.
    #[tokio::test]
    async fn a_write_during_the_snapshot_read_reads_the_file_again() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("deltaglider_config.db");
        let key = "k".repeat(40);
        let db = ConfigDb::open_or_create(&db_path, &key).unwrap();
        let sync = ConfigDbSync::new(
            &dead_s3_backend(),
            "sync".into(),
            "k.db".into(),
            db_path.clone(),
            crate::config_db::ConfigDbKeys::primary_only(&key),
        )
        .await
        .unwrap();
        let config_db = Some(Arc::new(Mutex::new(db)));
        let lock = config_db.clone().unwrap();
        let mut reads = 0;
        let data = read_db_snapshot_with(&sync, &config_db, |path| {
            reads += 1;
            if reads == 1 {
                lock.try_lock()
                    .unwrap()
                    .test_iam()
                    .create_user("u1", "AKU1000000001", "s1", true, &[])
                    .unwrap();
            }
            tokio::fs::read(path)
        })
        .await
        .unwrap();
        assert_eq!(reads, 2, "the torn read was kept");
        let copy = dir.path().join("uploaded.db");
        std::fs::write(&copy, &data).unwrap();
        let opened = ConfigDb::open_or_create(&copy, &key).unwrap();
        assert_eq!(opened.load_users().unwrap().len(), 1);
    }

    /// A peer copy below v29 reads as its own version and does not open: the
    /// download refuses it instead of migrating it.
    #[test]
    fn an_older_peer_copy_is_read_and_not_migrated() {
        let dir = tempfile::tempdir().unwrap();
        let copy = dir.path().join("peer.db");
        let key = "k".repeat(40);
        {
            let db = ConfigDb::open_or_create(&copy, &key).unwrap();
            db.conn.pragma_update(None, "user_version", 25).unwrap();
        }
        let keys = crate::config_db::ConfigDbKeys::primary_only(&key);
        assert_eq!(peer_schema_version(&copy, &keys).unwrap(), Some(25));
        assert!(matches!(
            ConfigDb::open_with_keys(&copy, &keys),
            Err(crate::config_db::ConfigDbError::SchemaTooOld { found: 25 })
        ));
        assert_eq!(peer_schema_version(&copy, &keys).unwrap(), Some(25));
        let other = crate::config_db::ConfigDbKeys::primary_only(&"x".repeat(40));
        assert_eq!(peer_schema_version(&copy, &other).unwrap(), None);
    }

    /// Every migration of the live DB queues the upload that moves the synced
    /// copy to the new key (only with a sync bucket).
    #[test]
    fn a_live_db_that_moves_key_parks_one_upload() {
        const HASH: &str = "old-config-db-key-0123456789abcdef0123456789";
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("deltaglider_config.db");
        let keys = crate::config_db::ConfigDbKeys::primary_only(&"k".repeat(40))
            .with_fallback(crate::config_db::FallbackKind::PreviousKey, HASH);
        drop(ConfigDb::open_or_create(&db_path, HASH).unwrap());
        let marker = pending_marker_path(&db_path);
        let lock = crate::data_dir_lock::acquire(dir.path(), std::time::Duration::ZERO, || {})
            .expect("state lock");
        drop(open_live_db(&db_path, &keys, true, &lock).unwrap());
        assert!(marker.exists(), "the migrated DB must be queued for upload");
        std::fs::remove_file(&marker).unwrap();
        drop(open_live_db(&db_path, &keys, true, &lock).unwrap());
        assert!(!marker.exists(), "a DB already on the key queues nothing");
        let other = dir.path().join("single.db");
        drop(ConfigDb::open_or_create(&other, HASH).unwrap());
        drop(open_live_db(&other, &keys, false, &lock).unwrap());
        assert!(
            !pending_marker_path(&other).exists(),
            "no sync bucket, no park"
        );
    }

    /// `open_live_db` accepts only the lock of the DB's own directory.
    #[test]
    fn open_live_db_refuses_the_lock_of_another_directory() {
        let db_dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let lock = crate::data_dir_lock::acquire(other.path(), std::time::Duration::ZERO, || {})
            .expect("state lock");
        let keys = crate::config_db::ConfigDbKeys::primary_only(&"k".repeat(40));
        let err = open_live_db(
            &db_dir.path().join("deltaglider_config.db"),
            &keys,
            false,
            &lock,
        )
        .err()
        .expect("a foreign lock must be refused");
        assert!(
            err.to_string().contains("not the lock of the directory"),
            "{err}"
        );
    }

    /// D16: an upload that exhausts its retries (S3 down) is parked for the
    /// poll flush. The park must survive a restart, together with the ETag
    /// the change was based on: otherwise the next boot downloads the remote
    /// copy over the local change, and the change (already answered 200) is
    /// lost on every node.
    #[tokio::test]
    async fn a_boot_park_is_flushed_by_the_next_sync_start() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("deltaglider_config.db");
        park_upload(&db_path).unwrap();
        let sync = ConfigDbSync::new(
            &dead_s3_backend(),
            "sync".into(),
            "k.db".into(),
            db_path.clone(),
            crate::config_db::ConfigDbKeys::primary_only("pw"),
        )
        .await
        .unwrap();
        assert!(sync.has_pending_upload());
        assert_eq!(sync.last_etag.read().await.as_deref(), None);
    }

    /// A refused merge, a failed push and a parked
    /// upload are visible in the status, and a later success clears them.
    #[tokio::test]
    async fn sync_status_shows_a_wedge_until_it_clears() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("deltaglider_config.db");
        let sync = ConfigDbSync::new(
            &dead_s3_backend(),
            "sync".into(),
            "k.db".into(),
            db_path.clone(),
            crate::config_db::ConfigDbKeys::primary_only("pw"),
        )
        .await
        .unwrap();
        let s = sync.status();
        assert!(s.healthy && !s.pending_upload && !s.base_present);

        sync.record_pull(Err("the IAM merge failed: rollback".into()));
        let s = sync.status();
        assert!(!s.healthy);
        assert_eq!(
            s.pull_error.as_deref(),
            Some("the IAM merge failed: rollback")
        );
        assert!(s.last_error_at.is_some() && s.last_pull_ok_at.is_none());

        sync.record_push(Err("upload conflict".into()));
        sync.mark_needs_upload().await;
        sync.record_pull(Ok(()));
        let s = sync.status();
        assert!(s.pull_error.is_none() && s.last_pull_ok_at.is_some());
        assert!(!s.healthy, "a push error and a park stay visible");
        assert!(s.pending_upload);

        assert!(sync.clear_pending_upload());
        sync.record_push(Ok(()));
        let s = sync.status();
        assert!(s.healthy && s.last_push_ok_at.is_some() && s.push_error.is_none());
    }

    #[test]
    fn sync_health_truth_table() {
        assert!(sync_is_healthy(false, false, false, false));
        assert!(!sync_is_healthy(true, false, false, false));
        assert!(!sync_is_healthy(false, true, false, false));
        assert!(!sync_is_healthy(false, false, true, false));
        assert!(!sync_is_healthy(false, false, false, true));
    }

    #[tokio::test]
    async fn parked_upload_survives_a_restart_with_its_base_etag() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("deltaglider_config.db");
        let db = Arc::new(Mutex::new(
            ConfigDb::open_or_create(&db_path, "pw").unwrap(),
        ));
        let sync = ConfigDbSync::new(
            &dead_s3_backend(),
            "sync".into(),
            "k.db".into(),
            db_path.clone(),
            crate::config_db::ConfigDbKeys::primary_only("pw"),
        )
        .await
        .unwrap();
        sync.commit_downloaded_etag(Some("\"base\"".into())).await;
        let iam: SharedIamState = Arc::new(arc_swap::ArcSwap::from_pointee(IamState::Disabled));
        let res =
            upload_with_reconcile(&sync, &Some(db.clone()), "pw", &iam, &None, None, "test").await;
        assert!(res.is_err(), "the dead endpoint must fail the upload");
        assert!(
            !sync.waiting_for_copy.load(Ordering::SeqCst),
            "a park for another reason keeps the 5-minute tick"
        );
        drop(sync);

        let restarted = ConfigDbSync::new(
            &dead_s3_backend(),
            "sync".into(),
            "k.db".into(),
            db_path.clone(),
            crate::config_db::ConfigDbKeys::primary_only("pw"),
        )
        .await
        .unwrap();
        assert!(
            restarted.has_pending_upload(),
            "the parked upload was lost on restart"
        );
        assert_eq!(
            restarted.last_etag.read().await.as_deref(),
            Some("\"base\""),
            "the base ETag must come back, or the flush 412s and loses the change"
        );
        assert!(restarted.clear_pending_upload());
        assert!(!restarted.has_pending_upload(), "an upload clears the park");
        drop(restarted);
        let again = ConfigDbSync::new(
            &dead_s3_backend(),
            "sync".into(),
            "k.db".into(),
            db_path,
            crate::config_db::ConfigDbKeys::primary_only("pw"),
        )
        .await
        .unwrap();
        assert!(
            !again.has_pending_upload(),
            "a cleared park must not come back"
        );
    }

    fn head_error(
        status: u16,
    ) -> aws_sdk_s3::error::SdkError<aws_sdk_s3::operation::head_object::HeadObjectError> {
        use aws_smithy_runtime_api::http::{Response, StatusCode};
        let inner = aws_sdk_s3::operation::head_object::HeadObjectError::NotFound(
            aws_sdk_s3::types::error::NotFound::builder().build(),
        );
        let resp = Response::new(
            StatusCode::try_from(status).unwrap(),
            aws_smithy_types::body::SdkBody::empty(),
        );
        aws_sdk_s3::error::SdkError::service_error(inner, resp)
    }

    /// A first boot against an empty sync bucket gets HeadObject 404. The
    /// SDK's Display for a service error is just "service error", so the
    /// decision must come from the status and code, not the message.
    #[test]
    fn head_404_is_absent_and_403_is_not() {
        assert!(head_error_is_absent(&head_error(404)));
        assert!(!head_error_is_absent(&head_error(403)));
    }

    #[test]
    fn witness_freshness_truth_table() {
        let max = WITNESS_MAX_AGE_SECS;
        // Just written → fresh.
        assert!(witness_is_fresh(1000, 1000, max));
        // One second short of the TTL → fresh.
        assert!(witness_is_fresh(1000, 1000 + max - 1, max));
        // Exactly at the TTL → stale (re-validate).
        assert!(!witness_is_fresh(1000, 1000 + max, max));
        // Well past → stale.
        assert!(!witness_is_fresh(1000, 1000 + max + 999_999, max));
        // Clock skew: witness "from the future" → treated as stale, not fresh
        // (guards against a bad clock making a bogus witness look eternally valid).
        assert!(!witness_is_fresh(2000, 1000, max));
    }

    /// A fresh witness from a release before the conditional-DELETE step
    /// carries no verdict for it: the boot probes again and rewrites it.
    /// A witness with the verdict is the fast path (one GET).
    #[tokio::test]
    async fn a_witness_without_a_delete_verdict_is_probed_again() {
        let (endpoint, fake) = crate::storage::fake_s3::start().await;
        fake.set_delete_if_match_ignored(true);
        let client = ConfigDbSync::build_client(&crate::config::BackendConfig::S3 {
            endpoint: Some(endpoint),
            region: "us-east-1".into(),
            force_path_style: true,
            access_key_id: Some("k".into()),
            secret_access_key: Some("s".into()),
            allow_local: true,
            session_token: None,
        })
        .await
        .unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let old = serde_json::json!({"version": 1, "validated_at_unix": now,
            "validated_by": "old-node", "primitive": "if-none-match-cas"});
        client
            .put_object()
            .bucket("coord")
            .key(COORDINATION_WITNESS_KEY)
            .body(ByteStream::from(serde_json::to_vec(&old).unwrap()))
            .send()
            .await
            .unwrap();
        let validate = || {
            validate_cas_bucket_as(&client, "coord", COORDINATION_WITNESS_KEY, || {
                "test-node".into()
            })
        };
        let first = validate().await;
        assert_eq!(
            first,
            Ok(CoordinationValidation::Probed {
                profile: crate::coordination::if_match::ConditionalProfile {
                    if_match: crate::coordination::if_match::IfMatchDialect::Quoted,
                    conditional_delete: false,
                    ..Default::default()
                }
            })
        );
        fake.clear();
        let second = validate().await.unwrap();
        assert!(
            matches!(
                second,
                CoordinationValidation::CachedWitness {
                    profile: crate::coordination::if_match::ConditionalProfile {
                        conditional_delete: false,
                        ..
                    },
                    ..
                }
            ),
            "{second:?}"
        );
        assert_eq!(fake.requests().len(), 1, "{:?}", fake.requests());
    }

    #[test]
    fn witness_json_round_trips() {
        let w = Witness {
            version: 1,
            validated_at_unix: 1_783_000_000,
            validated_by: "node-abc".into(),
            primitive: "if-none-match-cas".into(),
            conditional_delete: false,
            if_match: crate::coordination::if_match::IfMatchDialect::Unquoted,
        };
        let bytes = serde_json::to_vec(&w).unwrap();
        let back: Witness = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(back.validated_at_unix, w.validated_at_unix);
        assert_eq!(back.primitive, "if-none-match-cas");
    }

    #[test]
    fn a_witness_without_a_verdict_does_not_parse() {
        let old = br#"{"version":1,"validated_at_unix":1,"validated_by":"n","primitive":"p"}"#;
        assert!(serde_json::from_slice::<Witness>(old).is_err());
    }

    #[test]
    fn upload_error_classification() {
        // CAS precondition shapes → Conflict (reconcile-then-retry path).
        assert!(matches!(
            classify_upload_error("service error: PreconditionFailed"),
            UploadError::Conflict
        ));
        assert!(matches!(
            classify_upload_error("dispatch failure: response status: 412"),
            UploadError::Conflict
        ));
        // Everything else → Other, carrying the original message.
        match classify_upload_error("dispatch failure: connection refused") {
            UploadError::Other(e) => assert!(e.contains("connection refused")),
            other => panic!("transport error misclassified: {other:?}"),
        }
        assert!(matches!(classify_upload_error(""), UploadError::Other(_)));
        // AWS answers two racing conditional writes with 409: the peer won,
        // so it is a conflict to reconcile, not a failed upload.
        assert!(matches!(
            classify_upload_error("status=409 code=ConditionalRequestConflict"),
            UploadError::Conflict
        ));
        assert!(matches!(
            classify_upload_error("status=409 code=BucketNotEmpty"),
            UploadError::Other(_)
        ));
        // A gone copy is no conflict: a create after it could undo a peer's rows.
        assert!(matches!(
            classify_upload_error("status=404 code=NoSuchKey"),
            UploadError::Other(_)
        ));
        assert!(matches!(
            classify_upload_error("status=404 code=NoSuchBucket"),
            UploadError::Other(_)
        ));
    }

    /// A synced copy of another schema: its bucket object, a node with a v32
    /// DB and a sync base.
    async fn node_and_bucket_copy(
        schema: i32,
    ) -> (
        Arc<crate::storage::fake_s3::FakeS3>,
        ConfigDbSync,
        tempfile::TempDir,
        Vec<u8>,
    ) {
        let (endpoint, fake) = crate::storage::fake_s3::start().await;
        let dir = tempfile::tempdir().unwrap();
        let key = "k".repeat(40);
        let db_path = dir.path().join("deltaglider_config.db");
        {
            let db = ConfigDb::open_or_create(&db_path, &key).unwrap();
            db.test_iam()
                .create_user("local", "AKLOCAL00001", "s1", true, &[])
                .unwrap();
        }
        std::fs::write(sync_base_path(&db_path), b"base-bytes").unwrap();
        let copy = dir.path().join("bucket-copy.db");
        {
            let db = ConfigDb::open_or_create(&copy, &key).unwrap();
            db.conn.pragma_update(None, "user_version", schema).unwrap();
        }
        let copy_bytes = std::fs::read(&copy).unwrap();
        let cell = crate::coordination::if_match::ProfileCell::unknown();
        cell.prove(Default::default());
        let sync = ConfigDbSync::new(
            &BackendConfig::S3 {
                endpoint: Some(endpoint),
                region: "us-east-1".into(),
                force_path_style: true,
                access_key_id: Some("k".into()),
                secret_access_key: Some("s".into()),
                allow_local: true,
                session_token: None,
            },
            "b".into(),
            "k.db".into(),
            db_path,
            crate::config_db::ConfigDbKeys::primary_only(&key),
        )
        .await
        .unwrap()
        .with_profile_cell(cell);
        sync.s3_client
            .put_object()
            .bucket("b")
            .key("k.db")
            .body(ByteStream::from(copy_bytes.clone()))
            .send()
            .await
            .unwrap();
        (fake, sync, dir, copy_bytes)
    }

    async fn bucket_bytes(sync: &ConfigDbSync) -> Vec<u8> {
        bucket_bytes_of(sync, "b").await
    }

    async fn bucket_bytes_of(sync: &ConfigDbSync, bucket: &str) -> Vec<u8> {
        sync.s3_client
            .get_object()
            .bucket(bucket)
            .key("k.db")
            .send()
            .await
            .unwrap()
            .body
            .collect()
            .await
            .unwrap()
            .into_bytes()
            .to_vec()
    }

    fn only_the_node_files(dir: &std::path::Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n != "bucket-copy.db")
            .collect();
        v.sort();
        v
    }

    /// A bucket copy below v29 is not merged and changes nothing locally; the
    /// next upload replaces it with the local v32 DB (If-Match its ETag).
    #[tokio::test]
    async fn the_local_db_replaces_a_bucket_copy_below_v29() {
        let (_fake, sync, dir, old_bytes) = node_and_bucket_copy(28).await;
        let db_path = dir.path().join("deltaglider_config.db");
        let local_before = std::fs::read(&db_path).unwrap();
        let files_before = only_the_node_files(dir.path());
        assert!(sync.download_if_newer().await.unwrap().is_none());
        assert_eq!(std::fs::read(&db_path).unwrap(), local_before);
        assert_eq!(
            std::fs::read(sync_base_path(&db_path)).unwrap(),
            b"base-bytes"
        );
        assert_eq!(only_the_node_files(dir.path()), {
            let mut f = files_before;
            f.push("deltaglider_config.db.sync-pending".into());
            f.sort();
            f
        });
        assert!(sync.needs_upload.load(Ordering::SeqCst));
        assert_eq!(bucket_bytes(&sync).await, old_bytes);
        // The upload is conditional on the old copy's ETag, and wins.
        sync.upload(local_before.clone()).await.unwrap();
        let replaced = bucket_bytes(&sync).await;
        assert_eq!(replaced, local_before);
        let copy = dir.path().join("replaced.db");
        std::fs::write(&copy, &replaced).unwrap();
        let opened = ConfigDb::open_or_create(&copy, &"k".repeat(40)).unwrap();
        assert_eq!(opened.load_users().unwrap()[0].name, "local");
    }

    /// The twin: a bucket copy from a NEWER release is refused, nothing
    /// changes, and it is never overwritten.
    #[tokio::test]
    async fn a_bucket_copy_from_a_newer_release_is_refused_and_never_overwritten() {
        let (_fake, sync, dir, new_bytes) =
            node_and_bucket_copy(crate::config_db::SCHEMA_VERSION + 1).await;
        let db_path = dir.path().join("deltaglider_config.db");
        let local_before = std::fs::read(&db_path).unwrap();
        let files_before = only_the_node_files(dir.path());
        assert!(sync.download_if_newer().await.unwrap().is_none());
        assert_eq!(std::fs::read(&db_path).unwrap(), local_before);
        assert_eq!(
            std::fs::read(sync_base_path(&db_path)).unwrap(),
            b"base-bytes"
        );
        assert_eq!(only_the_node_files(dir.path()), files_before);
        assert!(!sync.needs_upload.load(Ordering::SeqCst));
        assert_eq!(bucket_bytes(&sync).await, new_bytes);
    }

    /// A v29 bucket copy (2.2.x, 2.3.x) and a v29 merge base against a v32
    /// node: the download moves the temp copy to v32, the merge reads the base
    /// (a delete on the peer side propagates), and the IAM rows of both sides
    /// survive. The leftover job row of the copy reaches nothing.
    #[tokio::test]
    async fn a_v29_bucket_copy_and_base_merge_into_a_current_node() {
        let (_fake, sync, dir, _) = node_and_bucket_copy(crate::config_db::SCHEMA_VERSION).await;
        let key = "k".repeat(40);
        let db_path = dir.path().join("deltaglider_config.db");
        let db = ConfigDb::open_or_create(&db_path, &key).unwrap();
        db.test_iam()
            .create_user("gone", "AKGONE000001", "s2", true, &[])
            .unwrap();
        // An upgraded node holds the backfilled uid and the generation of its base.
        db.conn
            .execute(
                "UPDATE users SET uid = ?1 WHERE name = 'gone'",
                [crate::config_db::iam_merge::n_uid("users", "gone")],
            )
            .unwrap();
        db.conn
            .execute("UPDATE sync_state SET sync_generation = 1", [])
            .unwrap();
        let v29 = |name: &str, users: &[&str], generation: i64| -> Vec<u8> {
            let path = dir.path().join(name);
            let old = ConfigDb::create_v29_for_test(&path, &key);
            for (i, u) in users.iter().enumerate() {
                old.test_iam()
                    .create_user(u, &format!("AK{}{i:08}", u.to_uppercase()), "s", true, &[])
                    .unwrap();
            }
            old.conn
                .execute("UPDATE sync_state SET sync_generation = ?1", [generation])
                .unwrap();
            old.conn
                .execute(
                    "INSERT INTO event_outbox (kind, bucket, object_key, source, occurred_at) \
                     VALUES ('put', 'releases', 'a', 's3', 1)",
                    [],
                )
                .unwrap();
            drop(old);
            std::fs::read(&path).unwrap()
        };
        let base = v29("base.db", &["local", "gone"], 1);
        std::fs::write(sync_base_path(&db_path), &base).unwrap();
        let copy = v29("copy.db", &["local", "peer"], 2);
        sync.s3_client
            .put_object()
            .bucket("b")
            .key("k.db")
            .body(ByteStream::from(copy))
            .send()
            .await
            .unwrap();
        let dl = sync
            .download_if_newer()
            .await
            .unwrap()
            .expect("a v29 copy is merged, not refused");
        let keys = crate::config_db::ConfigDbKeys::primary_only(&key);
        assert_eq!(
            peer_schema_version(&dl.temp_path, &keys).unwrap(),
            Some(crate::config_db::SCHEMA_VERSION)
        );
        let report = db
            .merge_iam_from(&dl.temp_path, Some(&sync_base_path(&db_path)), &key, 0)
            .unwrap();
        assert!(report.base_used, "the v29 base was read");
        let mut names: Vec<String> = db
            .load_users()
            .unwrap()
            .into_iter()
            .map(|u| u.name)
            .collect();
        names.sort();
        assert_eq!(names, ["local", "peer"]);
        assert_eq!(
            peer_schema_version(&sync_base_path(&db_path), &keys).unwrap(),
            Some(crate::config_db::SCHEMA_VERSION),
            "reading the base moved it to the current schema"
        );
        assert!(!sync.needs_upload.load(Ordering::SeqCst));
    }

    /// The live file of a node put back from an older copy (no `zed`, generation 1)
    /// next to a newer base (with `zed`, generation 2). Returns the base bytes.
    fn rewound_live_file(db_path: &std::path::Path, key: &str) -> Vec<u8> {
        let old = db_path.with_extension("db.old");
        {
            let db = ConfigDb::open_or_create(db_path, key).unwrap();
            db.test_iam()
                .create_user("dana", "AKDANA0000000001", "s", true, &[])
                .unwrap();
            db.conn
                .execute("UPDATE sync_state SET sync_generation = 1", [])
                .unwrap();
        }
        std::fs::copy(db_path, &old).unwrap();
        {
            let db = ConfigDb::open_or_create(db_path, key).unwrap();
            db.test_iam()
                .create_user("zed", "AKZED00000000001", "s", true, &[])
                .unwrap();
            db.conn
                .execute("UPDATE sync_state SET sync_generation = 2", [])
                .unwrap();
        }
        std::fs::copy(db_path, sync_base_path(db_path)).unwrap();
        std::fs::copy(&old, db_path).unwrap();
        std::fs::read(sync_base_path(db_path)).unwrap()
    }

    fn user_names_in(bytes: &[u8], key: &str) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("copy.db");
        std::fs::write(&path, bytes).unwrap();
        let db = ConfigDb::open_or_create(&path, key).unwrap();
        let mut names: Vec<String> = db
            .load_users()
            .unwrap()
            .into_iter()
            .map(|u| u.name)
            .collect();
        names.sort();
        names
    }

    /// The open rebases a live file older than its base before any upload
    /// attempt can take a newer generation and hide that it is older.
    #[test]
    fn opening_a_live_file_older_than_its_base_rebases_it_before_any_upload() {
        let dir = tempfile::tempdir().unwrap();
        let key = "k".repeat(40);
        let db_path = dir.path().join("deltaglider_config.db");
        rewound_live_file(&db_path, &key);
        let base = sync_base_path(&db_path);
        let lock = crate::data_dir_lock::acquire(dir.path(), std::time::Duration::ZERO, || {})
            .expect("state lock");
        let keys = crate::config_db::ConfigDbKeys::primary_only(&key);
        let (db, _) = open_live_db(&db_path, &keys, true, &lock).unwrap();
        let open_gen = db.sync_generation().unwrap();
        // An upload attempt takes the next generation; its 412 reconcile merges the bucket copy.
        db.next_sync_generation(Some(&base), &key).unwrap();
        db.merge_iam_from(&base, Some(&base), &key, 0).unwrap();
        let mut names: Vec<String> = db
            .load_users()
            .unwrap()
            .into_iter()
            .map(|u| u.name)
            .collect();
        names.sort();
        assert_eq!(
            names,
            ["dana", "zed"],
            "zed must not read as a local delete"
        );
        assert_eq!(
            open_gen, 2,
            "the open gives the live file the base generation"
        );
    }

    /// The DB file was deleted and its base kept: the open makes a new file.
    /// Returns the open DB, the base path and a bucket copy equal to the base.
    fn open_new_live_file_next_to_a_base(
        dir: &std::path::Path,
        key: &str,
    ) -> (ConfigDb, std::path::PathBuf, std::path::PathBuf) {
        let db_path = dir.join("deltaglider_config.db");
        rewound_live_file(&db_path, key);
        std::fs::remove_file(&db_path).unwrap();
        let base = sync_base_path(&db_path);
        let bucket = dir.join("bucket.db");
        std::fs::copy(&base, &bucket).unwrap();
        let lock = crate::data_dir_lock::acquire(dir, std::time::Duration::ZERO, || {})
            .expect("state lock");
        let keys = crate::config_db::ConfigDbKeys::primary_only(key);
        let (db, opened) = open_live_db(&db_path, &keys, true, &lock).unwrap();
        assert!(matches!(opened, crate::config_db::OpenedWith::Created));
        (db, base, bucket)
    }

    fn sorted_user_names(db: &ConfigDb) -> Vec<String> {
        let mut names: Vec<String> = db
            .load_users()
            .unwrap()
            .into_iter()
            .map(|u| u.name)
            .collect();
        names.sort();
        names
    }

    /// A new live file next to a base takes the base at the open, so an upload
    /// attempt before the first merge does not turn every base row into a delete.
    #[test]
    fn a_new_live_file_next_to_a_base_keeps_the_base_rows_after_an_upload_attempt() {
        let dir = tempfile::tempdir().unwrap();
        let key = "k".repeat(40);
        let (db, base, bucket) = open_new_live_file_next_to_a_base(dir.path(), &key);
        db.next_sync_generation(Some(&base), &key).unwrap();
        db.merge_iam_from(&bucket, Some(&base), &key, 0).unwrap();
        assert_eq!(sorted_user_names(&db), ["dana", "zed"]);
    }

    /// A write to a new live file next to a base (the declarative boot
    /// reconcile, a GUI create) stays live at the first merge: it is not held.
    #[test]
    fn a_write_to_a_new_live_file_next_to_a_base_stays_live_after_the_first_merge() {
        let dir = tempfile::tempdir().unwrap();
        let key = "k".repeat(40);
        let (db, base, bucket) = open_new_live_file_next_to_a_base(dir.path(), &key);
        db.test_iam()
            .create_user("yaml", "AKYAML0000000001", "s", true, &[])
            .unwrap();
        db.merge_iam_from(&bucket, Some(&base), &key, 0).unwrap();
        assert_eq!(sorted_user_names(&db), ["dana", "yaml", "zed"]);
        let held: i64 = db
            .conn
            .query_row("SELECT count(*) FROM iam_held_rows", [], |r| r.get(0))
            .unwrap();
        assert_eq!(held, 0);
    }

    /// A parked upload whose ETag still matches the bucket is flushed with no
    /// merge: the open must rebase the old file first, or the flush uploads it.
    #[tokio::test]
    async fn a_parked_upload_never_sends_a_live_file_older_than_its_base() {
        let (endpoint, _fake) = crate::storage::fake_s3::start().await;
        let dir = tempfile::tempdir().unwrap();
        let key = "k".repeat(40);
        let db_path = dir.path().join("deltaglider_config.db");
        let base_bytes = rewound_live_file(&db_path, &key);
        let backend = BackendConfig::S3 {
            endpoint: Some(endpoint),
            region: "us-east-1".into(),
            force_path_style: true,
            access_key_id: Some("k".into()),
            secret_access_key: Some("s".into()),
            allow_local: true,
            session_token: None,
        };
        let cell = crate::coordination::if_match::ProfileCell::unknown();
        cell.prove(Default::default());
        let new_sync = || async {
            ConfigDbSync::new(
                &backend,
                "b".into(),
                "k.db".into(),
                db_path.clone(),
                crate::config_db::ConfigDbKeys::primary_only(&key),
            )
            .await
            .unwrap()
            .with_profile_cell(cell.clone())
        };
        let etag = {
            let sync = new_sync().await;
            sync.s3_client
                .put_object()
                .bucket("b")
                .key("k.db")
                .body(ByteStream::from(base_bytes))
                .send()
                .await
                .unwrap()
                .e_tag
                .expect("etag")
        };
        let marker = serde_json::to_vec(&PendingUpload {
            base_etag: Some(etag),
        })
        .unwrap();
        std::fs::write(pending_marker_path(&db_path), marker).unwrap();
        let lock = crate::data_dir_lock::acquire(dir.path(), std::time::Duration::ZERO, || {})
            .expect("state lock");
        let keys = crate::config_db::ConfigDbKeys::primary_only(&key);
        let (db, _) = open_live_db(&db_path, &keys, true, &lock).unwrap();
        let db = Some(Arc::new(Mutex::new(db)));
        let sync = Arc::new(new_sync().await);
        assert!(sync.has_pending_upload());
        let iam: SharedIamState = Arc::new(arc_swap::ArcSwap::from_pointee(IamState::Disabled));
        poll_round(&sync, &db, &key, &iam, &None, None).await;
        assert!(!sync.has_pending_upload(), "the park is flushed");
        assert_eq!(
            user_names_in(&bucket_bytes(&sync).await, &key),
            ["dana", "zed"],
            "the bucket copy keeps zed"
        );
    }

    /// The floor lives in the node-local jobs DB: after the base file and the local
    /// generation are gone, a pull of an older copy is still refused. (Fake S3.)
    #[tokio::test]
    async fn the_floor_outlives_the_base_file_and_refuses_an_old_copy() {
        let (endpoint, _fake) = crate::storage::fake_s3::start().await;
        let dir = tempfile::tempdir().unwrap();
        let key = "k".repeat(40);
        let db_path = dir.path().join("deltaglider_config.db");
        let db = Arc::new(Mutex::new(
            ConfigDb::open_or_create(&db_path, &key).unwrap(),
        ));
        let jobs = Arc::new(Mutex::new(
            crate::config_db::JobsDb::in_memory(&key).unwrap(),
        ));
        let cell = crate::coordination::if_match::ProfileCell::unknown();
        cell.prove(Default::default());
        let sync = ConfigDbSync::new(
            &BackendConfig::S3 {
                endpoint: Some(endpoint),
                region: "us-east-1".into(),
                force_path_style: true,
                access_key_id: Some("k".into()),
                secret_access_key: Some("s".into()),
                allow_local: true,
                session_token: None,
            },
            "b".into(),
            "k.db".into(),
            db_path.clone(),
            crate::config_db::ConfigDbKeys::primary_only(&key),
        )
        .await
        .unwrap()
        .with_profile_cell(cell)
        .with_jobs_db(Some(jobs.clone()));
        let iam: SharedIamState = Arc::new(arc_swap::ArcSwap::from_pointee(IamState::Disabled));
        let some_db = Some(db.clone());
        // Two uploads: the floor follows the uploaded generation.
        for _ in 0..2 {
            upload_with_reconcile(&sync, &some_db, &key, &iam, &None, None, "test")
                .await
                .unwrap();
        }
        let uploaded = db.lock().await.sync_generation().unwrap();
        assert!(uploaded >= 2, "two uploads take two generations");
        assert_eq!(
            jobs.lock().await.sync_floor(&sync.floor_target).unwrap(),
            uploaded
        );

        // The node loses its base file and its own generation, but keeps its jobs DB.
        let _ = std::fs::remove_file(sync_base_path(&db_path));
        db.lock()
            .await
            .conn
            .execute("UPDATE sync_state SET sync_generation = 0", [])
            .unwrap();
        // A writer on the bucket puts back an older copy (generation 1).
        let old = dir.path().join("old.db");
        {
            let old_db = ConfigDb::open_or_create(&old, &key).unwrap();
            old_db
                .test_iam()
                .create_user("ghost", "AKGHOST00001", "s", true, &[])
                .unwrap();
            old_db
                .conn
                .execute("UPDATE sync_state SET sync_generation = 1", [])
                .unwrap();
        }
        sync.s3_client
            .put_object()
            .bucket("b")
            .key("k.db")
            .body(ByteStream::from(std::fs::read(&old).unwrap()))
            .send()
            .await
            .unwrap();
        let applied = pull_and_merge(&sync, &some_db, &key, &iam, &None, None, "test")
            .await
            .unwrap();
        assert_eq!(
            applied,
            Some(false),
            "the old copy is refused as a rollback"
        );
        assert!(
            db.lock()
                .await
                .load_users()
                .unwrap()
                .iter()
                .all(|u| u.name != "ghost"),
            "the old copy's user must not come back"
        );
    }

    /// A sync of the fake S3 bucket `bucket` that keeps its floor in `jobs`.
    async fn fake_sync(
        endpoint: &str,
        bucket: &str,
        db_path: &std::path::Path,
        key: &str,
        jobs: &Arc<Mutex<crate::config_db::JobsDb>>,
    ) -> ConfigDbSync {
        let cell = crate::coordination::if_match::ProfileCell::unknown();
        cell.prove(Default::default());
        ConfigDbSync::new(
            &BackendConfig::S3 {
                endpoint: Some(endpoint.to_string()),
                region: "us-east-1".into(),
                force_path_style: true,
                access_key_id: Some("k".into()),
                secret_access_key: Some("s".into()),
                allow_local: true,
                session_token: None,
            },
            bucket.into(),
            "k.db".into(),
            db_path.to_path_buf(),
            crate::config_db::ConfigDbKeys::primary_only(key),
        )
        .await
        .unwrap()
        .with_profile_cell(cell)
        .with_jobs_db(Some(jobs.clone()))
    }

    /// Put a copy of the config DB at `generation` (with the user `name`) into the bucket of `sync`.
    async fn put_copy(
        sync: &ConfigDbSync,
        dir: &std::path::Path,
        key: &str,
        generation: i64,
        name: &str,
    ) {
        let copy = dir.join(format!("copy-{generation}-{name}.db"));
        {
            let db = ConfigDb::open_or_create(&copy, key).unwrap();
            db.test_iam()
                .create_user(name, &format!("AK{name}0001"), "s", true, &[])
                .unwrap();
            db.conn
                .execute("UPDATE sync_state SET sync_generation = ?1", [generation])
                .unwrap();
        }
        sync.s3_client
            .put_object()
            .bucket(&sync.bucket)
            .key("k.db")
            .body(ByteStream::from(std::fs::read(&copy).unwrap()))
            .send()
            .await
            .unwrap();
    }

    /// The floor belongs to ONE sync target: another bucket has its own floor. (Fake S3.)
    #[tokio::test]
    async fn the_floor_belongs_to_one_sync_target() {
        let (endpoint, _fake) = crate::storage::fake_s3::start().await;
        let dir = tempfile::tempdir().unwrap();
        let key = "k".repeat(40);
        let db_path = dir.path().join("deltaglider_config.db");
        let db = Arc::new(Mutex::new(
            ConfigDb::open_or_create(&db_path, &key).unwrap(),
        ));
        let jobs = Arc::new(Mutex::new(
            crate::config_db::JobsDb::in_memory(&key).unwrap(),
        ));
        let iam: SharedIamState = Arc::new(arc_swap::ArcSwap::from_pointee(IamState::Disabled));
        let some_db = Some(db.clone());
        let old_target = fake_sync(&endpoint, "b", &db_path, &key, &jobs).await;
        for _ in 0..3 {
            upload_with_reconcile(&old_target, &some_db, &key, &iam, &None, None, "test")
                .await
                .unwrap();
        }
        // The operator points the node at another bucket whose copy is at generation 1.
        let _ = std::fs::remove_file(sync_base_path(&db_path));
        let new_target = fake_sync(&endpoint, "b2", &db_path, &key, &jobs).await;
        put_copy(&new_target, dir.path(), &key, 1, "other").await;
        let applied = pull_and_merge(&new_target, &some_db, &key, &iam, &None, None, "test")
            .await
            .unwrap();
        assert_eq!(applied, Some(true), "another target has its own floor");
        // The old target still refuses a copy below its floor.
        let _ = std::fs::remove_file(sync_base_path(&db_path));
        put_copy(&old_target, dir.path(), &key, 1, "ghost").await;
        let applied = pull_and_merge(&old_target, &some_db, &key, &iam, &None, None, "test")
            .await
            .unwrap();
        assert_eq!(applied, Some(false), "its own floor still holds");
        // The operator's explicit reset drops the floor: the copy is accepted.
        assert_eq!(old_target.reset_generation_floor().await, Ok(3));
        let applied = pull_and_merge(&old_target, &some_db, &key, &iam, &None, None, "test")
            .await
            .unwrap();
        assert_eq!(applied, Some(true), "no floor, no base: the copy is taken");
    }

    /// An upgraded node has a merge base but no floor: the start raises the floor to the base's
    /// generation, so the floor still holds after the base file is gone. (Fake S3.)
    #[tokio::test]
    async fn the_start_seeds_the_floor_from_the_merge_base() {
        let (endpoint, _fake) = crate::storage::fake_s3::start().await;
        let dir = tempfile::tempdir().unwrap();
        let key = "k".repeat(40);
        let db_path = dir.path().join("deltaglider_config.db");
        let db = Arc::new(Mutex::new(
            ConfigDb::open_or_create(&db_path, &key).unwrap(),
        ));
        let jobs = Arc::new(Mutex::new(
            crate::config_db::JobsDb::in_memory(&key).unwrap(),
        ));
        let iam: SharedIamState = Arc::new(arc_swap::ArcSwap::from_pointee(IamState::Disabled));
        let some_db = Some(db.clone());
        {
            let base = ConfigDb::open_or_create(&sync_base_path(&db_path), &key).unwrap();
            base.conn
                .execute("UPDATE sync_state SET sync_generation = 5", [])
                .unwrap();
        }
        let sync = fake_sync(&endpoint, "b", &db_path, &key, &jobs).await;
        assert_eq!(jobs.lock().await.sync_floor(&sync.floor_target).unwrap(), 0);
        sync.seed_generation_floor(&some_db).await;
        assert_eq!(jobs.lock().await.sync_floor(&sync.floor_target).unwrap(), 5);
        // The base file goes, and a writer on the bucket puts back an older copy.
        std::fs::remove_file(sync_base_path(&db_path)).unwrap();
        put_copy(&sync, dir.path(), &key, 3, "ghost").await;
        let applied = pull_and_merge(&sync, &some_db, &key, &iam, &None, None, "test")
            .await
            .unwrap();
        assert_eq!(applied, Some(false), "the seeded floor refuses the copy");
        // No readable base, no seed: a node without a base keeps the floor it has.
        sync.seed_generation_floor(&some_db).await;
        assert_eq!(jobs.lock().await.sync_floor(&sync.floor_target).unwrap(), 5);
    }

    /// The reset holds the upload lock: an upload or a pull in flight cannot raise the floor
    /// or write the base right after it.
    #[tokio::test]
    async fn the_floor_reset_waits_for_the_upload_lock() {
        let (endpoint, _fake) = crate::storage::fake_s3::start().await;
        let dir = tempfile::tempdir().unwrap();
        let key = "k".repeat(40);
        let db_path = dir.path().join("deltaglider_config.db");
        let _db = ConfigDb::open_or_create(&db_path, &key).unwrap();
        let jobs = Arc::new(Mutex::new(
            crate::config_db::JobsDb::in_memory(&key).unwrap(),
        ));
        let sync = fake_sync(&endpoint, "b", &db_path, &key, &jobs).await;
        sync.raise_generation_floor(3).await;
        let busy = sync.upload_lock.lock().await;
        let mut reset = Box::pin(sync.reset_generation_floor());
        let waited = tokio::time::timeout(std::time::Duration::from_millis(200), &mut reset).await;
        assert!(
            waited.is_err(),
            "the reset ran while an upload held the lock"
        );
        assert_eq!(jobs.lock().await.sync_floor(&sync.floor_target).unwrap(), 3);
        drop(busy);
        assert_eq!(reset.await, Ok(3));
        assert_eq!(jobs.lock().await.sync_floor(&sync.floor_target).unwrap(), 0);
    }

    /// A node with its DB, a sync of bucket `b` and a jobs DB of its own. (Fake S3.)
    async fn fake_node(
        endpoint: &str,
        dir: &std::path::Path,
        key: &str,
    ) -> (Arc<ConfigDbSync>, Option<Arc<Mutex<ConfigDb>>>) {
        let db_path = dir.join("deltaglider_config.db");
        let db = ConfigDb::open_or_create(&db_path, key).unwrap();
        let jobs = Arc::new(Mutex::new(
            crate::config_db::JobsDb::in_memory(key).unwrap(),
        ));
        let sync = fake_sync(endpoint, "b", &db_path, key, &jobs).await;
        (Arc::new(sync), Some(Arc::new(Mutex::new(db))))
    }

    /// A node whose live file records `mode` (`None`: records none), on bucket `bucket`.
    async fn mode_node(
        endpoint: &str,
        dir: &std::path::Path,
        key: &str,
        bucket: &str,
        mode: Option<crate::config_sections::IamMode>,
    ) -> (Arc<ConfigDbSync>, Option<Arc<Mutex<ConfigDb>>>) {
        let db_path = dir.join("deltaglider_config.db");
        let db = ConfigDb::open_or_create(&db_path, key).unwrap();
        if let Some(mode) = mode {
            assert!(db.record_iam_mode(mode).unwrap());
        }
        let jobs = Arc::new(Mutex::new(
            crate::config_db::JobsDb::in_memory(key).unwrap(),
        ));
        let sync = fake_sync(endpoint, bucket, &db_path, key, &jobs).await;
        (Arc::new(sync), Some(Arc::new(Mutex::new(db))))
    }

    fn mode_alarms_on(bucket: &str) -> usize {
        crate::audit::recent_audit(usize::MAX)
            .iter()
            .filter(|e| e.action == "iam_sync_mode_mismatch" && e.bucket == bucket)
            .count()
    }

    /// A writer in `writer` mode uploads; a reader in `reader` mode polls 3 times.
    async fn poll_a_copy_of(
        bucket: &str,
        writer: Option<crate::config_sections::IamMode>,
        reader: Option<crate::config_sections::IamMode>,
    ) -> (
        Arc<ConfigDbSync>,
        Option<Arc<Mutex<ConfigDb>>>,
        tempfile::TempDir,
    ) {
        let (endpoint, _fake) = crate::storage::fake_s3::start().await;
        let (dir_w, dir_r) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let key = "k".repeat(40);
        let iam: SharedIamState = Arc::new(arc_swap::ArcSwap::from_pointee(IamState::Disabled));
        let (sync_w, db_w) = mode_node(&endpoint, dir_w.path(), &key, bucket, writer).await;
        let (sync_r, db_r) = mode_node(&endpoint, dir_r.path(), &key, bucket, reader).await;
        add_user(&db_w, "gui-u").await;
        upload_with_reconcile(&sync_w, &db_w, &key, &iam, &None, None, "writer")
            .await
            .unwrap();
        for _ in 0..3 {
            poll_round(&sync_r, &db_r, &key, &iam, &None, None).await;
        }
        assert!(
            local_names(&db_r).await.contains(&"gui-u".to_string()),
            "the merge itself does not change"
        );
        (sync_r, db_r, dir_r)
    }

    /// R60-S1: a declarative node that merges a copy written in GUI mode says so in
    /// its sync status, counts as unhealthy, and audits it once for that copy.
    #[tokio::test]
    async fn a_gui_copy_pulled_by_a_declarative_node_raises_the_alarm_once() {
        use crate::config_sections::IamMode;
        let bucket = "mode-mismatch";
        let (sync, _db, _dir) =
            poll_a_copy_of(bucket, Some(IamMode::Gui), Some(IamMode::Declarative)).await;
        let status = sync.status();
        let text = status.iam_mode_conflict.expect("the alarm");
        assert!(
            text.starts_with(
                "The sync bucket is also used by instances in GUI mode. This instance is \
                 declarative."
            ),
            "{text}"
        );
        assert!(!status.healthy);
        assert!(status.pull_error.is_none(), "the pull itself worked");
        assert_eq!(mode_alarms_on(bucket), 1, "one audit entry over 3 polls");
        // The same copy seen again (a download whose ETag was not committed) audits nothing.
        let etag = sync.last_etag.read().await.clone();
        sync.record_iam_modes(
            Some(IamMode::Declarative),
            Some(IamMode::Gui),
            etag.as_deref(),
        );
        assert_eq!(mode_alarms_on(bucket), 1, "one audit entry per copy");
        // A copy in this node's mode clears it.
        sync.record_iam_modes(
            Some(IamMode::Declarative),
            Some(IamMode::Declarative),
            Some("other"),
        );
        assert!(sync.status().iam_mode_conflict.is_none());
        assert!(sync.status().healthy);
    }

    #[tokio::test]
    async fn a_copy_of_the_same_iam_mode_raises_no_alarm() {
        use crate::config_sections::IamMode;
        let bucket = "mode-same";
        let (sync, _db, _dir) =
            poll_a_copy_of(bucket, Some(IamMode::Gui), Some(IamMode::Gui)).await;
        assert!(sync.status().iam_mode_conflict.is_none());
        assert!(sync.status().healthy);
        assert_eq!(mode_alarms_on(bucket), 0);
    }

    /// A copy whose writer recorded no mode (v32 or older, or not recorded yet) is quiet.
    #[tokio::test]
    async fn a_copy_with_no_recorded_iam_mode_raises_no_alarm() {
        use crate::config_sections::IamMode;
        let bucket = "mode-none";
        let (sync, _db, _dir) = poll_a_copy_of(bucket, None, Some(IamMode::Declarative)).await;
        assert!(sync.status().iam_mode_conflict.is_none());
        assert!(sync.status().healthy);
        assert_eq!(mode_alarms_on(bucket), 0);
    }

    /// R61-4: the alarm shows while a copy of the other mode is current, clears when
    /// this node's own upload replaces it, and comes back with the next such copy.
    #[tokio::test]
    async fn the_mode_alarm_follows_the_current_copy() {
        use crate::config_sections::IamMode;
        let bucket = "mode-own-upload";
        let (endpoint, _fake) = crate::storage::fake_s3::start().await;
        let (dir_g, dir_d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let key = "k".repeat(40);
        let iam: SharedIamState = Arc::new(arc_swap::ArcSwap::from_pointee(IamState::Disabled));
        let (sync_g, db_g) =
            mode_node(&endpoint, dir_g.path(), &key, bucket, Some(IamMode::Gui)).await;
        let (sync_d, db_d) = mode_node(
            &endpoint,
            dir_d.path(),
            &key,
            bucket,
            Some(IamMode::Declarative),
        )
        .await;
        add_user(&db_g, "gui-u").await;
        upload_with_reconcile(&sync_g, &db_g, &key, &iam, &None, None, "gui")
            .await
            .unwrap();
        poll_round(&sync_d, &db_d, &key, &iam, &None, None).await;
        assert!(sync_d.status().iam_mode_conflict.is_some(), "a GUI copy");

        // Its own upload replaces the GUI copy: the alarm clears, also after a poll.
        add_user(&db_d, "decl-a").await;
        upload_with_reconcile(&sync_d, &db_d, &key, &iam, &None, None, "decl")
            .await
            .unwrap();
        let status = sync_d.status();
        assert!(status.iam_mode_conflict.is_none(), "{status:?}");
        assert!(status.healthy, "{status:?}");
        poll_round(&sync_d, &db_d, &key, &iam, &None, None).await;
        assert!(sync_d.status().iam_mode_conflict.is_none());

        // A GUI node writes again: the alarm is back, audited for that copy.
        poll_round(&sync_g, &db_g, &key, &iam, &None, None).await;
        assert!(
            sync_g.status().iam_mode_conflict.is_some(),
            "a declarative copy"
        );
        let alarms = mode_alarms_on(bucket);
        add_user(&db_g, "gui-v").await;
        upload_with_reconcile(&sync_g, &db_g, &key, &iam, &None, None, "gui")
            .await
            .unwrap();
        assert!(sync_g.status().iam_mode_conflict.is_none(), "its own copy");
        poll_round(&sync_d, &db_d, &key, &iam, &None, None).await;
        assert!(
            sync_d.status().iam_mode_conflict.is_some(),
            "a new GUI copy"
        );
        assert_eq!(mode_alarms_on(bucket), alarms + 1);
    }

    /// A dropped wait for a flush (Sync Now client gone) never loses a change queued on its worker.
    #[tokio::test]
    async fn a_dropped_flush_wait_keeps_a_queued_change() {
        let bucket = "review-drop";
        let (endpoint, _fake) = crate::storage::fake_s3::start().await;
        let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let key = "k".repeat(40);
        let iam: SharedIamState = Arc::new(arc_swap::ArcSwap::from_pointee(IamState::Disabled));
        let (sync_a, db_a) = mode_node(&endpoint, dir_a.path(), &key, bucket, None).await;
        let (sync_b, db_b) = mode_node(&endpoint, dir_b.path(), &key, bucket, None).await;
        add_user(&db_a, "first").await;
        upload_with_reconcile(&sync_a, &db_a, &key, &iam, &None, None, "a")
            .await
            .unwrap();
        poll_round(&sync_b, &db_b, &key, &iam, &None, None).await;
        // A parked upload, then Sync Now starts the worker (in the request future).
        {
            let _g = sync_a.upload_lock.lock().await;
            sync_a.mark_needs_upload().await;
        }
        let g = sync_a.upload_lock.lock().await;
        let (s, d, k, i) = (sync_a.clone(), db_a.clone(), key.clone(), iam.clone());
        let f = tokio::spawn(async move {
            flush_owed_upload(&s, &d, &k, &i, &None, None, "sync-now endpoint").await
        });
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        add_user(&db_a, "m1").await;
        assert!(
            sync_a.uploads.trigger().is_none(),
            "queued on the running worker"
        );
        drop(g);
        let g2 = sync_a.upload_lock.lock().await; // FIFO: iteration 1 ran first
        assert!(!sync_a.has_pending_upload(), "iteration 1 cleared the park");
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        add_user(&db_a, "m2-late").await;
        assert!(
            sync_a.uploads.trigger().is_none(),
            "queued on the running worker"
        );
        f.abort(); // the client disconnects: the handler future is dropped
        let _ = f.await;
        drop(g2);
        for _ in 0..3 {
            poll_round(&sync_a, &db_a, &key, &iam, &None, None).await;
        }
        poll_round(&sync_b, &db_b, &key, &iam, &None, None).await;
        let names = local_names(&db_b).await;
        assert!(names.contains(&"m1".to_string()), "{names:?}");
        assert!(
            names.contains(&"m2-late".to_string()),
            "m2-late never uploaded; peer has {names:?}, park={}",
            sync_a.has_pending_upload()
        );
    }

    /// A "present" HEAD under 10 s old after a delete: the flush sends one `If-Match` PUT, never a create.
    #[tokio::test]
    async fn a_fresh_present_head_after_a_delete_sends_one_put() {
        let bucket = "fresh-head";
        let (endpoint, fake) = crate::storage::fake_s3::start().await;
        let dir = tempfile::tempdir().unwrap();
        let key = "k".repeat(40);
        let iam: SharedIamState = Arc::new(arc_swap::ArcSwap::from_pointee(IamState::Disabled));
        let (sync, db) = mode_node(&endpoint, dir.path(), &key, bucket, None).await;
        add_user(&db, "first").await;
        upload_with_reconcile(&sync, &db, &key, &iam, &None, None, "a")
            .await
            .unwrap();
        poll_round(&sync, &db, &key, &iam, &None, None).await;
        assert_eq!(fake.remove_prefix(&format!("{bucket}/k.db")), 1);
        add_user(&db, "x").await;
        {
            let _g = sync.upload_lock.lock().await;
            sync.mark_needs_upload().await;
        }
        let before = fake.requests().len();
        let r = flush_owed_upload(&sync, &db, &key, &iam, &None, None, "t").await;
        assert!(matches!(&r, Flush::Ran(Err(_))), "{r:?}");
        let puts = fake.requests()[before..]
            .iter()
            .filter(|r| r.starts_with("PUT "))
            .count();
        assert_eq!(puts, 1, "{:?}", &fake.requests()[before..]);
        assert_eq!(
            fake.stored_count(&format!("{bucket}/k.db")),
            0,
            "no copy created"
        );
        assert!(sync.has_pending_upload());
        assert!(sync.waiting_for_copy.load(Ordering::SeqCst));
    }

    /// The copy is gone and the sync record cannot be read: that error, no PUT, and the poll checks soon.
    #[tokio::test]
    async fn an_unreadable_sync_record_with_the_copy_gone_reports_itself_and_polls_soon() {
        let bucket = "record-error";
        let (endpoint, fake) = crate::storage::fake_s3::start().await;
        let dir = tempfile::tempdir().unwrap();
        let key = "k".repeat(40);
        let iam: SharedIamState = Arc::new(arc_swap::ArcSwap::from_pointee(IamState::Disabled));
        let (sync, db) = mode_node(&endpoint, dir.path(), &key, bucket, None).await;
        add_user(&db, "first").await;
        upload_with_reconcile(&sync, &db, &key, &iam, &None, None, "a")
            .await
            .unwrap();
        assert_eq!(fake.remove_prefix(&format!("{bucket}/k.db")), 1);
        *sync.last_etag.write().await = None;
        sync.jobs_db
            .as_ref()
            .unwrap()
            .lock()
            .await
            .conn
            .execute_batch("DROP TABLE sync_floors")
            .unwrap();
        add_user(&db, "x").await;
        {
            let _g = sync.upload_lock.lock().await;
            sync.mark_needs_upload().await;
        }
        let before = fake.requests().len();
        let r = flush_owed_upload(&sync, &db, &key, &iam, &None, None, "t").await;
        assert!(matches!(r, Flush::CopyGone), "{r:?}");
        let err = sync.status().push_error.expect("a push error");
        assert!(err.contains("the sync record could not be read"), "{err}");
        assert!(!err.contains("is not in the sync bucket"), "{err}");
        let puts = fake.requests()[before..]
            .iter()
            .filter(|r| r.starts_with("PUT "))
            .count();
        assert_eq!(puts, 0);
        assert!(sync.has_pending_upload());
        assert!(
            sync.waiting_for_copy.load(Ordering::SeqCst),
            "the poll checks the bucket soon"
        );
    }

    /// A flush that waits on a run that panics reports the failure; the park is written first.
    #[tokio::test]
    async fn a_flush_on_a_panicking_run_reports_the_failure() {
        let (endpoint, _fake) = crate::storage::fake_s3::start().await;
        let dir = tempfile::tempdir().unwrap();
        let key = "k".repeat(40);
        let iam: SharedIamState = Arc::new(arc_swap::ArcSwap::from_pointee(IamState::Disabled));
        let (sync, db) = mode_node(&endpoint, dir.path(), &key, "panic-flush", None).await;
        add_user(&db, "first").await;
        upload_with_reconcile(&sync, &db, &key, &iam, &None, None, "a")
            .await
            .unwrap();
        add_user(&db, "owed").await;
        {
            let _g = sync.upload_lock.lock().await;
            sync.mark_needs_upload().await;
        }
        sync.uploads.panic_next.store(true, Ordering::SeqCst);
        let r = flush_owed_upload(&sync, &db, &key, &iam, &None, None, "sync-now endpoint").await;
        assert!(matches!(&r, Flush::Ran(Err(_))), "{r:?}");
        assert!(
            sync.has_pending_upload(),
            "parked before the flush returned"
        );
        assert!(pending_marker_path(&sync.local_path).exists());
        let r = flush_owed_upload(&sync, &db, &key, &iam, &None, None, "sync-now endpoint").await;
        assert!(matches!(&r, Flush::Ran(Ok(()))), "{r:?}");
        assert!(!sync.has_pending_upload());
    }

    /// A worker task cancelled at runtime shutdown parks its change on disk: the restart owes it.
    #[test]
    fn a_worker_cancelled_at_shutdown_parks_its_change_for_the_restart() {
        let dir = tempfile::tempdir().unwrap();
        let key = "k".repeat(40);
        let db_path = dir.path().join("deltaglider_config.db");
        let marker = pending_marker_path(&db_path);
        let iam: SharedIamState = Arc::new(arc_swap::ArcSwap::from_pointee(IamState::Disabled));
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let (sync, db) = rt.block_on(async {
            let (endpoint, _fake) = crate::storage::fake_s3::start().await;
            let (sync, db) = mode_node(&endpoint, dir.path(), &key, "cancel-park", None).await;
            add_user(&db, "first").await;
            upload_with_reconcile(&sync, &db, &key, &iam, &None, None, "a")
                .await
                .unwrap();
            (sync, db)
        });
        assert!(!marker.exists());
        let held = rt.block_on(sync.upload_lock.lock());
        rt.block_on(async {
            add_user(&db, "owed").await;
            sync.request_upload(UploadCtx::new(&db, &key, &iam, &None, None), "admin push");
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        });
        drop(rt);
        drop(held);
        assert!(marker.exists(), "the owed change has no park marker");
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let restarted = rt
            .block_on(ConfigDbSync::new(
                &dead_s3_backend(),
                "sync".into(),
                "k.db".into(),
                db_path.clone(),
                crate::config_db::ConfigDbKeys::primary_only(&key),
            ))
            .unwrap();
        assert!(
            restarted.has_pending_upload(),
            "the restart owes the change"
        );
    }

    #[test]
    fn the_iam_mode_conflict_table() {
        use crate::config_sections::IamMode::{Declarative, Gui};
        assert!(iam_mode_conflict(Some(Gui), Some(Gui)).is_none());
        assert!(iam_mode_conflict(Some(Declarative), Some(Declarative)).is_none());
        assert!(iam_mode_conflict(None, Some(Gui)).is_none());
        assert!(iam_mode_conflict(Some(Gui), None).is_none());
        assert!(iam_mode_conflict(None, None).is_none());
        let text = iam_mode_conflict(Some(Gui), Some(Declarative)).unwrap();
        assert!(
            text.starts_with(
                "The sync bucket is also used by instances in declarative mode. This instance \
                 is GUI."
            ),
            "{text}"
        );
    }

    async fn add_user(db: &Option<Arc<Mutex<ConfigDb>>>, name: &str) {
        db.as_ref()
            .unwrap()
            .lock()
            .await
            .test_iam()
            .create_user(name, &format!("AK{name}0001"), "s", true, &[])
            .unwrap();
    }

    async fn local_names(db: &Option<Arc<Mutex<ConfigDb>>>) -> Vec<String> {
        let mut names: Vec<String> = db
            .as_ref()
            .unwrap()
            .lock()
            .await
            .load_users()
            .unwrap()
            .into_iter()
            .map(|u| u.name)
            .collect();
        names.sort();
        names
    }

    /// R60-2: a node whose synced copy is gone (404 to `If-Match`) writes no new copy.
    /// It stays parked across a restart, and the parked state says what to do. (Fake S3.)
    #[tokio::test]
    async fn a_node_whose_synced_copy_is_gone_stays_parked_and_says_why() {
        let (endpoint, fake) = crate::storage::fake_s3::start().await;
        let dir = tempfile::tempdir().unwrap();
        let key = "k".repeat(40);
        let iam: SharedIamState = Arc::new(arc_swap::ArcSwap::from_pointee(IamState::Disabled));
        let (sync, db) = fake_node(&endpoint, dir.path(), &key).await;
        add_user(&db, "dana").await;
        upload_with_reconcile(&sync, &db, &key, &iam, &None, None, "test")
            .await
            .unwrap();
        assert_eq!(fake.remove_prefix("b/k.db"), 1);
        add_user(&db, "zed").await;
        assert!(
            upload_with_reconcile(&sync, &db, &key, &iam, &None, None, "test")
                .await
                .is_err()
        );
        assert_eq!(fake.stored_count("b/k.db"), 0, "no new copy");
        assert!(sync.has_pending_upload());
        let error = sync.status().push_error.unwrap_or_default();
        assert!(
            error.starts_with("The synced copy 'k.db' is not in the sync bucket 'b'")
                && error.contains("put the deleted object back"),
            "{error}"
        );
        drop(sync);
        let jobs = Arc::new(Mutex::new(
            crate::config_db::JobsDb::in_memory(&key).unwrap(),
        ));
        let db_path = dir.path().join("deltaglider_config.db");
        let restarted = Arc::new(fake_sync(&endpoint, "b", &db_path, &key, &jobs).await);
        let before = fake.requests().len();
        poll_round(&restarted, &db, &key, &iam, &None, None).await;
        assert_eq!(
            fake.requests()[before..],
            ["HEAD /b/k.db".to_string()],
            "one HEAD per round while the copy is gone, no PUT"
        );
        assert!(restarted.has_pending_upload(), "still parked");
        assert!(
            restarted.waiting_for_copy.load(Ordering::SeqCst),
            "the fast poll"
        );
        let error = restarted.status().push_error.unwrap_or_default();
        assert!(error.contains("put the deleted object back"), "{error}");
        // While the copy is gone, a flush sends no PUT of the DB.
        assert!(matches!(
            flush_owed_upload(&restarted, &db, &key, &iam, &None, None, "test").await,
            Flush::CopyGone
        ));
        assert_eq!(
            fake.stored_count("b/k.db"),
            0,
            "no new copy after a restart"
        );
        assert_eq!(local_names(&db).await, ["dana", "zed"], "nothing lost");
    }

    /// Review r602 B1, on both dialects: node A never pulled B's last copy (with
    /// `xavier`) when the copy was deleted. AWS answers A's `If-Match` with 404, RGW
    /// with 412 (then A's pull finds no copy). A writes no copy that B's merge reads
    /// as a delete of `xavier`; after the last version is put back, every node goes on.
    async fn stale_node_after_the_copy_is_gone(rgw: bool) {
        let (endpoint, fake) = crate::storage::fake_s3::start().await;
        let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let key = "k".repeat(40);
        let iam: SharedIamState = Arc::new(arc_swap::ArcSwap::from_pointee(IamState::Disabled));
        let (sync_a, db_a) = fake_node(&endpoint, dir_a.path(), &key).await;
        let (sync_b, db_b) = fake_node(&endpoint, dir_b.path(), &key).await;
        if rgw {
            fake.set_rgw_conditions(true);
            let profile = crate::coordination::if_match::ConditionalProfile {
                if_match: crate::coordination::if_match::IfMatchDialect::Unquoted,
                ..Default::default()
            };
            sync_a.use_profile(profile);
            sync_b.use_profile(profile);
        }
        add_user(&db_a, "dana").await;
        upload_with_reconcile(&sync_a, &db_a, &key, &iam, &None, None, "a")
            .await
            .unwrap();
        pull_and_merge(&sync_b, &db_b, &key, &iam, &None, None, "b")
            .await
            .unwrap();
        add_user(&db_b, "xavier").await;
        upload_with_reconcile(&sync_b, &db_b, &key, &iam, &None, None, "b")
            .await
            .unwrap();
        let last_version = bucket_bytes(&sync_b).await;
        assert_eq!(fake.remove_prefix("b/k.db"), 1);

        add_user(&db_a, "yan").await;
        let a_upload = upload_with_reconcile(&sync_a, &db_a, &key, &iam, &None, None, "a").await;
        pull_and_merge(&sync_b, &db_b, &key, &iam, &None, None, "b")
            .await
            .unwrap();
        assert!(
            local_names(&db_b).await.contains(&"xavier".to_string()),
            "B keeps xavier"
        );
        assert!(a_upload.is_err(), "A writes no new copy");
        assert_eq!(fake.stored_count("b/k.db"), 0, "no new copy");
        let error = sync_a.status().push_error.unwrap_or_default();
        assert!(
            error.starts_with("The synced copy 'k.db' is not in the sync bucket 'b'"),
            "{error}"
        );

        // The operator puts the last version back; both parked uploads go on.
        fake.insert_object("b/k.db", &last_version, &[]);
        poll_round(&sync_a, &db_a, &key, &iam, &None, None).await;
        assert!(!sync_a.has_pending_upload(), "A's parked change lands");
        add_user(&db_b, "zoe").await;
        upload_with_reconcile(&sync_b, &db_b, &key, &iam, &None, None, "b")
            .await
            .unwrap();
        assert_eq!(
            user_names_in(&bucket_bytes(&sync_b).await, &key),
            ["dana", "xavier", "yan", "zoe"]
        );
    }

    #[tokio::test]
    async fn a_stale_node_never_undoes_a_peer_row_after_the_copy_is_gone() {
        stale_node_after_the_copy_is_gone(false).await;
    }

    #[tokio::test]
    async fn a_stale_node_never_undoes_a_peer_row_on_the_rgw_dialect() {
        stale_node_after_the_copy_is_gone(true).await;
    }

    /// A node that never synced (no merge base, no sync record) creates the first copy.
    #[tokio::test]
    async fn a_node_that_never_synced_creates_the_first_copy() {
        let (endpoint, fake) = crate::storage::fake_s3::start().await;
        let dir = tempfile::tempdir().unwrap();
        let key = "k".repeat(40);
        let iam: SharedIamState = Arc::new(arc_swap::ArcSwap::from_pointee(IamState::Disabled));
        let (sync, db) = fake_node(&endpoint, dir.path(), &key).await;
        add_user(&db, "dana").await;
        upload_with_reconcile(&sync, &db, &key, &iam, &None, None, "first")
            .await
            .unwrap();
        assert_eq!(fake.stored_count("b/k.db"), 1);
        assert_eq!(user_names_in(&bucket_bytes(&sync).await, &key), ["dana"]);
    }

    /// A node that synced, restarted (no known ETag) and had its merge base reset
    /// never creates the copy: the sync record outlives both. The copy put back lands it.
    #[tokio::test]
    async fn a_restart_or_a_floor_reset_never_makes_a_node_that_synced_create_the_copy() {
        let (endpoint, fake) = crate::storage::fake_s3::start().await;
        let dir = tempfile::tempdir().unwrap();
        let key = "k".repeat(40);
        let iam: SharedIamState = Arc::new(arc_swap::ArcSwap::from_pointee(IamState::Disabled));
        let jobs = Arc::new(Mutex::new(
            crate::config_db::JobsDb::in_memory(&key).unwrap(),
        ));
        let db_path = dir.path().join("deltaglider_config.db");
        let db = Some(Arc::new(Mutex::new(
            ConfigDb::open_or_create(&db_path, &key).unwrap(),
        )));
        let sync = fake_sync(&endpoint, "b", &db_path, &key, &jobs).await;
        add_user(&db, "dana").await;
        upload_with_reconcile(&sync, &db, &key, &iam, &None, None, "a")
            .await
            .unwrap();
        let last_version = bucket_bytes(&sync).await;
        drop(sync);
        assert_eq!(fake.remove_prefix("b/k.db"), 1);

        let restarted = Arc::new(fake_sync(&endpoint, "b", &db_path, &key, &jobs).await);
        restarted.reset_generation_floor().await.unwrap();
        assert!(
            !sync_base_path(&db_path).exists(),
            "the reset deletes the base"
        );
        add_user(&db, "zed").await;
        assert!(
            upload_with_reconcile(&restarted, &db, &key, &iam, &None, None, "a")
                .await
                .is_err()
        );
        assert_eq!(fake.stored_count("b/k.db"), 0, "no new copy");
        assert!(restarted
            .status()
            .push_error
            .unwrap_or_default()
            .contains("is not in the sync bucket"));

        fake.insert_object("b/k.db", &last_version, &[]);
        poll_round(&restarted, &db, &key, &iam, &None, None).await;
        assert!(!restarted.has_pending_upload());
        assert_eq!(
            user_names_in(&bucket_bytes(&restarted).await, &key),
            ["dana", "zed"]
        );
    }

    /// Two new nodes race the first create: one creates it, the other merges it and lands its row.
    #[tokio::test]
    async fn two_new_nodes_that_race_the_first_create_both_land_their_rows() {
        let (endpoint, fake) = crate::storage::fake_s3::start().await;
        let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let key = "k".repeat(40);
        let iam: SharedIamState = Arc::new(arc_swap::ArcSwap::from_pointee(IamState::Disabled));
        let (sync_a, db_a) = fake_node(&endpoint, dir_a.path(), &key).await;
        let (sync_b, db_b) = fake_node(&endpoint, dir_b.path(), &key).await;
        add_user(&db_a, "anna").await;
        add_user(&db_b, "bert").await;
        let (ra, rb) = tokio::join!(
            upload_with_reconcile(&sync_a, &db_a, &key, &iam, &None, None, "a"),
            upload_with_reconcile(&sync_b, &db_b, &key, &iam, &None, None, "b"),
        );
        ra.unwrap();
        rb.unwrap();
        assert_eq!(fake.stored_count("b/k.db"), 1);
        poll_round(&sync_a, &db_a, &key, &iam, &None, None).await;
        poll_round(&sync_b, &db_b, &key, &iam, &None, None).await;
        assert_eq!(
            user_names_in(&bucket_bytes(&sync_a).await, &key),
            ["anna", "bert"]
        );
        assert_eq!(local_names(&db_a).await, ["anna", "bert"]);
        assert_eq!(local_names(&db_b).await, ["anna", "bert"]);
    }

    /// A node that synced with bucket `b` and restarts on an empty bucket `c` creates no
    /// copy there, also after a floor reset, and says what to do. The copied object lands it.
    #[tokio::test]
    async fn a_moved_sync_bucket_parks_a_node_that_synced_until_the_object_is_copied() {
        let (endpoint, fake) = crate::storage::fake_s3::start().await;
        let dir = tempfile::tempdir().unwrap();
        let key = "k".repeat(40);
        let iam: SharedIamState = Arc::new(arc_swap::ArcSwap::from_pointee(IamState::Disabled));
        let jobs = Arc::new(Mutex::new(
            crate::config_db::JobsDb::in_memory(&key).unwrap(),
        ));
        let db_path = dir.path().join("deltaglider_config.db");
        let db = Some(Arc::new(Mutex::new(
            ConfigDb::open_or_create(&db_path, &key).unwrap(),
        )));
        let sync = fake_sync(&endpoint, "b", &db_path, &key, &jobs).await;
        add_user(&db, "dana").await;
        upload_with_reconcile(&sync, &db, &key, &iam, &None, None, "a")
            .await
            .unwrap();
        let old_copy = bucket_bytes(&sync).await;
        drop(sync);

        let moved = Arc::new(fake_sync(&endpoint, "c", &db_path, &key, &jobs).await);
        moved.seed_generation_floor(&db).await;
        add_user(&db, "zed").await;
        for step in ["first upload", "upload after a floor reset"] {
            assert!(
                upload_with_reconcile(&moved, &db, &key, &iam, &None, None, "a")
                    .await
                    .is_err(),
                "{step}"
            );
            assert_eq!(fake.stored_count("c/k.db"), 0, "{step}: no new copy");
            let error = moved.status().push_error.unwrap_or_default();
            assert!(
                error.starts_with("The synced copy 'k.db' is not in the sync bucket 'c'")
                    && error.contains("If you moved the sync bucket, copy the object"),
                "{step}: {error}"
            );
            moved.reset_generation_floor().await.unwrap();
        }

        fake.insert_object("c/k.db", &old_copy, &[]);
        poll_round(&moved, &db, &key, &iam, &None, None).await;
        assert!(!moved.has_pending_upload(), "the parked change lands");
        assert_eq!(
            user_names_in(&bucket_bytes_of(&moved, "c").await, &key),
            ["dana", "zed"]
        );
    }

    /// Pure: only a node with no merge base and no sync record may create the copy.
    #[test]
    fn only_a_node_that_never_synced_may_create_the_copy() {
        assert!(FirstCopy::of(false, false).is_some());
        assert!(FirstCopy::of(true, false).is_none());
        assert!(FirstCopy::of(false, true).is_none());
        assert!(FirstCopy::of(true, true).is_none());
    }

    fn put_error(
        status: u16,
        code: Option<&str>,
        message: Option<&str>,
        body: &'static str,
        headers: &[(&'static str, &'static str)],
    ) -> aws_sdk_s3::error::SdkError<aws_sdk_s3::operation::put_object::PutObjectError> {
        use aws_smithy_runtime_api::http::{Response, StatusCode};
        let mut meta = aws_sdk_s3::error::ErrorMetadata::builder();
        if let Some(c) = code {
            meta = meta.code(c);
        }
        if let Some(m) = message {
            meta = meta.message(m);
        }
        let inner = aws_sdk_s3::operation::put_object::PutObjectError::generic(meta.build());
        let mut resp = Response::new(
            StatusCode::try_from(status).unwrap(),
            aws_smithy_types::body::SdkBody::from(body),
        );
        for (k, v) in headers {
            resp.headers_mut().insert(*k, *v);
        }
        aws_sdk_s3::error::SdkError::service_error(inner, resp)
    }

    /// A request with no S3 answer reads as one plain sentence, never the SDK debug text.
    #[test]
    fn a_request_with_no_store_answer_is_one_plain_sentence() {
        use aws_sdk_s3::error::SdkError;
        use aws_sdk_s3::operation::put_object::PutObjectError;
        use aws_smithy_runtime_api::client::result::ConnectorError;
        use aws_smithy_runtime_api::http::Response;
        let refused: SdkError<PutObjectError, Response> = SdkError::dispatch_failure(
            ConnectorError::io("client error (Connect): Connection refused".into()),
        );
        assert_eq!(
            describe_sdk_error(&refused),
            "the store does not answer: the connection to it failed"
        );
        let slow: SdkError<PutObjectError, Response> =
            SdkError::dispatch_failure(ConnectorError::timeout("read timed out".into()));
        assert_eq!(
            describe_sdk_error(&slow),
            "the store did not answer in time"
        );
        let slow: SdkError<PutObjectError, Response> = SdkError::timeout_error("operation timeout");
        assert_eq!(
            describe_sdk_error(&slow),
            "the store did not answer in time"
        );
        for e in [&refused, &slow] {
            let text = describe_sdk_error(e);
            assert!(
                !text.contains("DispatchFailure") && !text.contains("code="),
                "{text}"
            );
        }
    }

    /// A store error reads as status, code, message, region hint and request id; the raw
    /// response never goes in, and a long message is cut at 200 characters.
    #[test]
    fn the_text_of_a_store_error_is_short_and_keeps_its_hints() {
        let e = put_error(
            403,
            Some("AccessDenied"),
            Some("Access Denied"),
            "<Error>secret-looking body</Error>",
            &[("x-amz-request-id", "RID123"), ("date", "Thu")],
        );
        assert_eq!(
            describe_sdk_error(&e),
            "HTTP 403 AccessDenied: Access Denied (request id RID123)"
        );
        let e = put_error(
            301,
            Some("PermanentRedirect"),
            None,
            "",
            &[("x-amz-bucket-region", "eu-west-1")],
        );
        assert_eq!(
            describe_sdk_error(&e),
            "HTTP 301 PermanentRedirect (bucket region eu-west-1)"
        );
        let e = put_error(502, None, None, "<html>\n  Bad   gateway\n</html>", &[]);
        assert_eq!(
            describe_sdk_error(&e),
            "HTTP 502 (no error code): <html> Bad gateway </html>"
        );
        let long = "é".repeat(250);
        let e = put_error(400, Some("InvalidRequest"), Some(&long), "", &[]);
        let text = describe_sdk_error(&e);
        assert_eq!(
            text,
            format!("HTTP 400 InvalidRequest: {}…", "é".repeat(200))
        );
        let e = put_error(400, Some("InvalidRequest"), Some(&"é".repeat(200)), "", &[]);
        assert!(
            !describe_sdk_error(&e).ends_with('…'),
            "no mark when nothing is cut"
        );
    }
}
