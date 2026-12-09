// SPDX-License-Identifier: BUSL-1.1

//! DeltaGlider engine - main orchestrator for delta-based storage

use crate::storage::DynStorageBackend;

use super::cache::ReferenceCache;
use super::codec::{CodecError, DeltaCodec};
use crate::config::{BackendConfig, Config};
use crate::metadata_cache::MetadataCache;
use crate::metrics::Metrics;
use crate::storage::{
    FilesystemBackend, S3Backend, StorageBackend, StorageBackendExt, StorageError,
};
use crate::types::{FileMetadata, ObjectKey, StorageInfo, StoreResult};
use bytes::Bytes;
use dashmap::DashMap;
use futures::stream::BoxStream;
use md5::Digest;
use sha2::Sha256;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::sync::Semaphore;
use tracing::{debug, info, instrument, warn};

mod buckets;
pub(crate) mod conditional;
mod construction;
mod delete;
mod list;
mod locking;
mod metadata;
mod plaintext_scan;
mod raw;
mod resources;
mod retrieve;
mod rewrite;
mod server_copy;
pub(crate) mod store;
mod usage;

use locking::*;

pub(crate) use construction::{build_raw_backend, effective_legacy_key_id};
pub use delete::{
    DeleteHooks, DeleteItem, DeleteOutcome, PostCommitDelete, BULK_DELETE_CONCURRENCY,
};
pub(crate) use list::{collapse_by_delimiter, common_prefix_of, interleave_and_paginate};

pub use locking::RefWriteProof;
pub use metadata::{ListedPageForms, StoredForms};
pub use plaintext_scan::{PlaintextScan, ScanScope};
pub(crate) use resources::SpoolWait;
pub use rewrite::{Rewritten, Unconditional};
pub(crate) use usage::CounterPrior;

/// Errors from the DeltaGlider engine
#[derive(Debug, Error)]
pub enum EngineError {
    #[error("Storage error: {0}")]
    Storage(#[from] StorageError),

    #[error("Codec error: {0}")]
    Codec(#[from] CodecError),

    #[error("Object not found: {0}")]
    NotFound(String),

    #[error("Checksum mismatch for {key}: expected {expected}, got {actual}")]
    ChecksumMismatch {
        key: String,
        expected: String,
        actual: String,
    },

    #[error("Missing reference for deltaspace: {0}")]
    MissingReference(String),

    /// The reference of `deltaspace` is above the spool threshold: it is
    /// read to a spool file, never into the RAM reference cache. The
    /// engine's callers of that cache answer it with their file path.
    #[error("Reference of deltaspace {deltaspace} ({size} bytes) is too large for memory")]
    ReferenceNotInMemory { deltaspace: String, size: u64 },

    #[error("Object too large: {size} bytes (max: {max} bytes)")]
    TooLarge { size: u64, max: u64 },

    #[error("InvalidArgument: {0}")]
    InvalidArgument(String),

    /// A write refused the key by its write gate (`WriteOrigin`): a client
    /// key with a reserved name, or a copy of an existing key whose name
    /// really collides on the destination. The S3 answer is `InvalidArgument`.
    #[error("InvalidArgument: {0}")]
    KeyRefused(String),

    #[error("Service overloaded: {0}")]
    Overloaded(Overload),
}

/// Why a request met `EngineError::Overloaded`. Both are retryable and both
/// make a job DEFER; only a client answer tells them apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Overload {
    /// No spool budget or codec slot now (the text is for logs and jobs).
    Busy(String),
    /// The disk gate refuses new writes. The text is fixed and path-free.
    DiskFull,
}

impl std::fmt::Display for Overload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy(why) => f.write_str(why),
            Self::DiskFull => f.write_str(crate::disk_watch::UPLOADS_PAUSED_MESSAGE),
        }
    }
}

impl From<String> for Overload {
    fn from(why: String) -> Self {
        Self::Busy(why)
    }
}

impl From<&str> for Overload {
    fn from(why: &str) -> Self {
        Self::Busy(why.to_string())
    }
}

impl EngineError {
    /// A second error of the same variant and text, for an error that one
    /// single flight hands to each of its waiters (`crate::single_flight`).
    /// The match is exhaustive, so a new variant must say how it is copied.
    pub(crate) fn duplicate(&self) -> Self {
        match self {
            Self::Storage(e) => Self::Storage(e.duplicate()),
            Self::Codec(e) => Self::Codec(e.duplicate()),
            Self::NotFound(s) => Self::NotFound(s.clone()),
            Self::ChecksumMismatch {
                key,
                expected,
                actual,
            } => Self::ChecksumMismatch {
                key: key.clone(),
                expected: expected.clone(),
                actual: actual.clone(),
            },
            Self::MissingReference(s) => Self::MissingReference(s.clone()),
            Self::ReferenceNotInMemory { deltaspace, size } => Self::ReferenceNotInMemory {
                deltaspace: deltaspace.clone(),
                size: *size,
            },
            Self::TooLarge { size, max } => Self::TooLarge {
                size: *size,
                max: *max,
            },
            Self::InvalidArgument(s) => Self::InvalidArgument(s.clone()),
            Self::KeyRefused(s) => Self::KeyRefused(s.clone()),
            Self::Overloaded(o) => Self::Overloaded(o.clone()),
        }
    }

    /// The disk gate refused a new write ([`Overload::DiskFull`]).
    pub fn is_disk_full(&self) -> bool {
        matches!(self, Self::Overloaded(Overload::DiskFull))
    }

    /// The object does not exist. The engine reports a missing object as
    /// EITHER a top-level `NotFound` OR a storage-level `NotFound` (a stale
    /// cached storage type reads the wrong path), so callers must accept both.
    /// Decide on the variant, never on the Display text.
    pub fn is_not_found(&self) -> bool {
        matches!(
            self,
            EngineError::NotFound(_) | EngineError::Storage(StorageError::NotFound(_))
        )
    }
}

#[derive(Debug, Clone)]
pub struct ListObjectsPage {
    /// Direct objects at this level (after delimiter collapsing, if delimiter was provided)
    pub objects: Vec<(String, FileMetadata)>,
    /// CommonPrefixes produced by delimiter collapsing (empty if no delimiter)
    pub common_prefixes: Vec<String>,
    pub is_truncated: bool,
    pub next_continuation_token: Option<String>,
    /// Keys in `objects` that show only their STORED size: neither this
    /// process nor the durable listing facts knew the logical size, and no
    /// HEAD ran. `DGP_DEBUG_HEADERS` reports the count on the response.
    pub facts_missing_keys: Vec<String>,
}

/// Result of [`DeltaGliderEngine::list_deltaspace_references`] — the
/// reference baselines found within a scope, plus a flag telling the
/// caller whether they're seeing the full set or a bounded prefix.
///
/// `truncated == true` means the helper hit [`REFERENCE_SCAN_LIMIT`]
/// before exhausting the scope. Callers folding these into a savings
/// total MUST propagate `truncated` to the wire so the UI can render
/// "scope truncated" rather than implying the number is exact.
#[derive(Debug, Clone, Default)]
pub struct ReferenceScan {
    /// `(deltaspace prefix, reference metadata)`. The prefix has no trailing
    /// slash (`""` is the bucket root), so callers can attribute each baseline
    /// to the folder that holds it.
    pub references: Vec<(String, FileMetadata)>,
    pub truncated: bool,
}

/// Default of `DGP_REFERENCE_SCAN_LIMIT`: the most `reference.bin`
/// baselines that one savings chip (the file browser's figure for a
/// folder) counts. The chip finds the baselines on the pages of its
/// listing of the folder, so a baseline costs no request of its own; past
/// the cap the figure is a lower bound (`truncated`). The admin dashboard
/// scan and the Refresh count every baseline.
///
/// [`DeltaGliderEngine::list_deltaspace_references`] takes it as its
/// recommended cap: that walk sends one `get_reference_metadata` (a HEAD
/// on S3) per baseline. The CLI `stats` command passes no cap.
///
/// Module-level (rather than associated const on `DeltaGliderEngine`)
/// so callers can refer to it without specifying the storage backend
/// type parameter `<S>`.
pub const REFERENCE_SCAN_LIMIT: usize = 1000;

/// What [`DeltaGliderEngine::delete_if`] did.
#[derive(Debug)]
pub enum ConditionalDelete {
    /// The object passed the check and is deleted.
    Deleted(Box<FileMetadata>),
    /// The object failed the check (e.g. overwritten): the object is
    /// unchanged. A stale older variant of it may be gone.
    Changed,
    /// No such object: nothing deleted.
    Gone,
}

/// Response from `retrieve_stream()` — either a streaming or buffered response.
pub enum RetrieveResponse {
    /// Passthrough file streamed from backend (zero-copy, constant memory).
    Streamed {
        stream: BoxStream<'static, Result<Bytes, StorageError>>,
        metadata: FileMetadata,
        /// Not applicable for streamed responses (no cache involved).
        cache_hit: Option<bool>,
        /// The spool budget, in MiB, that this stream holds while it lives
        /// (`NOTHING` for a stream of the backend). A body that holds some
        /// is guarded against a stalled client
        /// ([`crate::deltaglider::stall_guard`]), and a copy that reads it
        /// passes it as its held budget, so it never waits for more
        /// (hold-and-wait).
        held_spool: crate::deltaglider::spool::HeldSpool,
    },
    /// Delta-reconstructed file buffered in memory.
    Buffered {
        data: Vec<u8>,
        metadata: FileMetadata,
        /// Whether the reference was served from cache (true) or loaded from storage (false).
        cache_hit: Option<bool>,
    },
}

impl From<EngineError> for crate::api::S3Error {
    fn from(err: EngineError) -> Self {
        match err {
            EngineError::NotFound(key) => crate::api::S3Error::NoSuchKey(key),
            EngineError::TooLarge { size, max } => {
                crate::api::S3Error::EntityTooLarge { size, max }
            }
            EngineError::InvalidArgument(msg) | EngineError::KeyRefused(msg) => {
                crate::api::S3Error::InvalidArgument(msg)
            }
            EngineError::Overloaded(Overload::DiskFull) => crate::api::S3Error::UploadsPaused,
            EngineError::Overloaded(Overload::Busy(msg)) => crate::api::S3Error::SlowDown(msg),
            EngineError::Storage(e) => e.into(),
            EngineError::Codec(e) => e.into(),
            // E4: route opaque engine errors through the sanitiser so
            // computed/expected hashes don't escape to the client. Named
            // one by one: a new variant must choose its answer here.
            e @ (EngineError::ChecksumMismatch { .. }
            | EngineError::MissingReference(_)
            | EngineError::ReferenceNotInMemory { .. }) => {
                crate::api::S3Error::InternalError(crate::api::errors::sanitise_for_client(&e))
            }
        }
    }
}

/// Main DeltaGlider engine - generic over storage backend
pub struct DeltaGliderEngine<S: StorageBackend> {
    storage: Arc<S>,
    codec: Arc<DeltaCodec>,
    /// Per engine on purpose (unlike `prefix_locks`): every hit is checked
    /// against the stored reference sha, so an overlap with the old engine
    /// cannot serve stale bytes, and a rebuild may re-route a bucket to
    /// another backend, whose references a shared cache would mask.
    cache: Arc<ReferenceCache>,
    max_object_size: u64,
    /// Streaming-passthrough size ceiling (Phase B). Separate from
    /// `max_object_size` because multipart copies are O(part_size) memory.
    max_passthrough_object_size: u64,
    /// Limits concurrent xdelta3 subprocesses (configurable via `codec_concurrency`).
    codec_semaphore: Arc<Semaphore>,
    /// Per-deltaspace locks preventing concurrent reference overwrites.
    /// Uses DashMap for lock-free shard-level lookups (different prefixes never contend).
    /// Process-wide ([`shared_prefix_locks`]): a rebuilt engine and the one
    /// it replaces must exclude each other while the old one drains.
    prefix_locks: Arc<PrefixLocks>,
    /// Optional CROSS-INSTANCE per-deltaspace lock (multi-instance only; `None`
    /// single-instance → zero S3 round-trips). Held INSIDE `prefix_locks` around
    /// the reference read-modify-write so two nodes cannot both create a
    /// `reference.bin` baseline for the same deltaspace and corrupt it.
    reference_lock: Option<Arc<crate::coordination::DynReferenceLock<'static>>>,
    /// Optional Prometheus metrics (None in tests).
    metrics: Option<Arc<Metrics>>,
    /// In-memory cache for object metadata (eliminates HEAD requests).
    metadata_cache: MetadataCache,
    /// Per-bucket compression policy overrides.
    bucket_policies: Arc<crate::bucket_policy::BucketPolicyRegistry>,
    /// Per-instance running usage counter (None in tests / when unavailable).
    /// Updated best-effort after each successful store/delete.
    bucket_usage: Option<Arc<crate::bucket_usage::BucketUsage>>,
    /// Quota'd temp space for streaming delta reconstruction (Phase 3). Large
    /// delta GETs decode to a spool file here, then stream the file to the
    /// client — bounded memory regardless of object size.
    spool: Arc<crate::deltaglider::spool::SpoolDir>,
    /// Verified reconstructions of large delta objects, kept briefly for
    /// more range reads of the same object (storage-11).
    range_spools: Arc<crate::deltaglider::range_spool::RangeSpoolCache>,
    /// The encryption settings of this engine as one text
    /// (`construction::reference_policy`): the kept reference files belong
    /// to the settings of the installed engine.
    reference_policy: Arc<str>,
    /// The directory and the budget of the kept reference files that this
    /// engine asks for (`None`: the config has no limits of a boot).
    kept_plan: Option<(std::path::PathBuf, u64)>,
    /// Env-only settings, copied from the config at build (see
    /// [`crate::config::RuntimeTuning`]).
    tuning: crate::config::RuntimeTuning,
    /// The RAM budget of request bodies (`deltaglider::ingest`); the
    /// process's one budget, attached with [`Self::with_memory_budget`].
    memory: crate::deltaglider::memory_budget::MemoryBudget,
    /// The encryption-policy slots of the raw backends (issue #116 review
    /// D): shared with the engine this one replaces.
    encryption: Arc<construction::EngineEncryption>,
}

/// A handle to the same engine: every field is shared, so a task that must
/// outlive its caller (a counted write, see `transfer::detached_commit`)
/// owns one.
impl<S: StorageBackend> Clone for DeltaGliderEngine<S> {
    fn clone(&self) -> Self {
        Self {
            storage: self.storage.clone(),
            codec: self.codec.clone(),
            cache: self.cache.clone(),
            max_object_size: self.max_object_size,
            max_passthrough_object_size: self.max_passthrough_object_size,
            codec_semaphore: self.codec_semaphore.clone(),
            prefix_locks: self.prefix_locks.clone(),
            reference_lock: self.reference_lock.clone(),
            metrics: self.metrics.clone(),
            metadata_cache: self.metadata_cache.clone(),
            bucket_policies: self.bucket_policies.clone(),
            bucket_usage: self.bucket_usage.clone(),
            spool: self.spool.clone(),
            range_spools: self.range_spools.clone(),
            reference_policy: self.reference_policy.clone(),
            kept_plan: self.kept_plan.clone(),
            tuning: self.tuning.clone(),
            memory: self.memory.clone(),
            encryption: self.encryption.clone(),
        }
    }
}

/// Type alias for engine with dynamic backend dispatch
pub type DynEngine = DeltaGliderEngine<Box<DynStorageBackend<'static>>>;

impl<S: StorageBackend> DeltaGliderEngine<S> {
    const INTERNAL_REFERENCE_NAME: &'static str = "__reference__";
}

#[cfg(test)]
mod encryption_publish_tests;
#[cfg(test)]
mod fault_tests;
#[cfg(test)]
mod folder_marker_tests;

#[cfg(test)]
mod tests;

/// What a delete costs in backend requests, and what it reclaims.
#[cfg(test)]
mod delete_cost_tests;
#[cfg(test)]
pub(crate) use delete_cost_tests::{s3_engine, store_deltas};

/// What a PUT costs in backend requests.
#[cfg(test)]
mod write_cost_tests;

#[cfg(test)]
mod ingest_tests;
/// Large objects on the read side stay out of memory.
#[cfg(test)]
mod read_spool_tests;

/// The disk-level gate of new spool reservations.
#[cfg(test)]
mod disk_gate_tests;

/// `delete_batch`: request costs and the per-key contract.
#[cfg(test)]
mod delete_batch_tests;

/// The store decision, pinned for the buffered and the streaming PUT.
#[cfg(test)]
mod store_plan_tests;

/// Cross-instance reference lock, engine side: loss detection before a
/// commit, renewal while held, and the reference writes that once skipped
/// the lock (delete-reclaim, sweep-reclaim, fast-path seed).
#[cfg(test)]
mod reference_lock_hold_tests;

/// The boot scan: its page walk, baselines, retries and working set.
#[cfg(test)]
mod plaintext_scan_tests;

/// The reference walk of the savings scans: a listing of the scope, and a
/// HEAD only where a reference is.
#[cfg(test)]
mod reference_scan_tests;

/// Model test of the cross-instance claim protocol (`coordination::claim`)
/// in both namespaces, the reference lock and the lease: the pure planners,
/// the CAS store they drive (create-if-absent, If-Match replace/delete) and the guard's trust
/// rule (`hold_check`). Every remote step is split into its read and its
/// conditional write, so peers interleave between them, as they do on S3.
///
/// `loom`/`shuttle` cannot run the guard itself without rebuilding it on
/// their primitives (it uses `tokio::spawn`, `tokio::time`, `tokio::sync`,
/// `parking_lot` and `std::time::Instant`); the guard's in-process
/// interplay (heartbeat vs commit renew, release vs a renew in flight) is
/// covered by the `reference_lock_hold_tests` above.
#[cfg(test)]
mod lock_protocol_model_tests;
