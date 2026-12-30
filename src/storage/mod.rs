// SPDX-License-Identifier: BUSL-1.1

//! Storage backend abstraction

pub mod encrypting;
mod facts_cleanup;
#[cfg(test)]
pub(crate) use facts_cleanup::FactsWriter;
#[cfg(test)]
pub(crate) mod fake_s3;
#[cfg(test)]
pub(crate) use fake_s3::{backend as fake_s3_backend, FakeS3};
mod filesystem;
pub mod list_size_cache;
pub mod listing_facts;
pub mod mpu_guard;
pub(crate) mod routing;
mod s3;

/// Lock for tests that toggle `DGP_BACKEND_ALLOW_LOCAL` (the SSRF guard's
/// legacy env override), so parallel test threads do not race on it.
/// Held across `.await`: the env window must include the async
/// `build_client` call.
#[cfg(test)]
pub(crate) static SSRF_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
mod traits;
#[cfg(unix)]
pub(crate) mod xattr_meta;

pub use encrypting::AtomicityGate;
pub use encrypting::{
    BucketKeys, EncryptingBackend, EncryptionConfig, EncryptionKey, EncryptionPolicies, PolicySlot,
    WitnessGate, WitnessGateState, WriteMode, WITNESS_BACKEND_DEFAULT, WITNESS_CLIENT_REFUSAL,
};
pub use encrypting::{LISTING_TOKEN_MISSES, PREVIOUS_LOCATION_READS};
#[cfg(test)]
pub(crate) use filesystem::data_dir;
#[cfg(test)]
pub(crate) use filesystem::fault::{fail_io, Fault, FaultPoint, Faults, FaultyFs, Hook};
#[cfg(any(test, feature = "test-support"))]
pub(crate) use filesystem::marked_root;
pub use filesystem::{probe_root, sweep_stale_temp_files, FilesystemBackend, STALE_TEMP_MAX_AGE};
pub use routing::{ListingEpoch, RoutingBackend};
#[cfg(test)]
pub(crate) use s3::backend_request_samples;
#[cfg(test)]
pub(crate) use s3::test_support as s3_test_support;
pub(crate) use s3::{
    check_s3_endpoint, guard_s3_endpoint, s3_endpoint_kind_with, BackendLabel, RequestTimer,
    CAPABILITY_PROBE, COORDINATION, HEALTH_PROBE,
};
pub use s3::{
    NativeEncryptionConfig, NativeEncryptionPolicy, NativeOverrides, S3Backend,
    BACKEND_GET_BODY_RESUMES, BACKEND_HEAD_REQUESTS, BACKEND_REQUEST_ATTEMPTS,
    BACKEND_REQUEST_DURATION, DELEGATED_LIST_PROBE_REQUESTS, DELEGATED_LIST_UPSTREAM_PAGES,
    LISTING_FACTS_MISSES, LISTING_FACTS_QUEUE_DROPPED, LISTING_FACTS_READ_ERRORS,
    LISTING_FACTS_REQUESTS,
};
pub use traits::{
    claim_label, clamp_range, copy_keeps_encryption, io_error_is_disk_full,
    io_error_is_name_too_long, io_error_is_path_type_conflict, is_lost_race, live_answer,
    open_object_by_parts, open_passthrough_range_by_parts, open_reference_source_by_parts,
    reference_fence_lost, same_stored_generation, same_stored_version, unfenced_reference_fence,
    unfenced_reference_fence_with_metadata, unfenced_reference_write, BucketHolder, BucketHome,
    BucketListing, BulkListing, ByteStream, ClaimOutcome, ClaimWrite, ConversionMarker,
    CopyOutcome, DelegatedListResult, DynStorageBackend, KeyClaim, ListedForms, ListedToken,
    LiveAnswer, LiveFailure, MarkerRead, MarkerWrite, MultipartUpload, ObjectAt, ObjectRead,
    ObjectVariant, PutBody, RangeRead, RefFence, RefWrite, ReferenceSource, RewriteBasis,
    RewriteTarget, SmallBody, SmallLimit, StorageBackend, StorageBackendExt, StorageError,
    StoredObject, StoredWrite, UnansweredVersion, UploadedPart, VersionPurgePage, WriteIf,
    MAX_BUCKET_OBJECT_BYTES, UNAVAILABLE_TEXT,
};

tokio::task_local! {
    /// See [`with_deferred_fsync`].
    static DEFERRED_FSYNC: ();
}

/// Run `fut` with its OBJECT writes (delta and passthrough data files) made
/// without the per-object fsync: a backend that defers records the file,
/// and [`StorageBackend::flush_pending`] makes it durable. Reference writes
/// and directory markers keep their fsync. A caller MUST flush before it
/// records any progress that assumes the writes survive a crash. Only the
/// bucket migration opts in (source test `only_migrate_defers_fsync`).
/// A write outside this task (a `tokio::spawn`) is not in scope: it fsyncs.
pub async fn with_deferred_fsync<F: std::future::Future>(fut: F) -> F::Output {
    DEFERRED_FSYNC.scope((), fut).await
}

/// True inside [`with_deferred_fsync`]. Read it in the async context, not
/// in a `spawn_blocking` closure (the task-local does not cross it).
pub(crate) fn fsync_deferred() -> bool {
    DEFERRED_FSYNC.try_with(|_| ()).is_ok()
}

/// Convert an io::Error into StorageError, detecting disk-full and not-found.
pub(crate) fn io_to_storage_error(e: std::io::Error) -> StorageError {
    if io_error_is_disk_full(&e) {
        StorageError::DiskFull
    } else if e.kind() == std::io::ErrorKind::NotFound {
        StorageError::NotFound(e.to_string())
    } else if io_error_is_name_too_long(&e) {
        StorageError::KeyTooLong(crate::api::errors::KEY_TOO_LONG_FS.to_string())
    } else {
        StorageError::Io(e)
    }
}

/// Convert a `tokio::task::JoinError` from `spawn_blocking` into `StorageError`.
pub(crate) fn join_error(e: tokio::task::JoinError) -> StorageError {
    StorageError::Other(format!("spawn_blocking join failed: {}", e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_too_long_is_a_key_error_on_every_path() {
        let e = std::io::Error::from_raw_os_error(libc::ENAMETOOLONG);
        assert!(io_error_is_name_too_long(&e));
        assert!(matches!(
            io_to_storage_error(e),
            StorageError::KeyTooLong(_)
        ));
        // The #[from] Io path (a `?` on a raw io::Error) maps the same.
        let s3: crate::api::S3Error =
            StorageError::Io(std::io::Error::from_raw_os_error(libc::ENAMETOOLONG)).into();
        assert_eq!(s3.code(), "KeyTooLongError");
        assert_eq!(s3.status_code(), axum::http::StatusCode::BAD_REQUEST);
        assert!(!io_error_is_name_too_long(&std::io::Error::other("x")));
    }

    #[test]
    fn test_io_to_storage_error_not_found() {
        let e = std::io::Error::new(std::io::ErrorKind::NotFound, "file not found");
        let se = io_to_storage_error(e);
        assert!(
            matches!(se, StorageError::NotFound(_)),
            "ENOENT should map to StorageError::NotFound, got: {:?}",
            se
        );
    }

    #[test]
    fn test_io_to_storage_error_permission_denied() {
        let e = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "access denied");
        let se = io_to_storage_error(e);
        assert!(
            matches!(se, StorageError::Io(_)),
            "EACCES should map to StorageError::Io, got: {:?}",
            se
        );
    }

    #[test]
    fn test_io_to_storage_error_disk_full() {
        let e = std::io::Error::from_raw_os_error(libc::ENOSPC);
        let se = io_to_storage_error(e);
        assert!(
            matches!(se, StorageError::DiskFull),
            "ENOSPC should map to StorageError::DiskFull, got: {:?}",
            se
        );
    }

    #[test]
    fn test_io_to_storage_error_generic() {
        let e = std::io::Error::new(std::io::ErrorKind::ConnectionRefused, "refused");
        let se = io_to_storage_error(e);
        assert!(
            matches!(se, StorageError::Io(_)),
            "Other errors should map to StorageError::Io, got: {:?}",
            se
        );
    }

    /// Only the bucket migration writes without the per-object fsync: any
    /// other caller of `with_deferred_fsync` would have to flush before it
    /// records progress, and nothing checks that it does.
    #[test]
    fn only_migrate_defers_fsync() {
        crate::source_scan::subject::require_defined(
            "only_migrate_defers_fsync",
            &["with_deferred_fsync"],
        );
        use crate::source_scan::{prod_sources, prod_text};
        let needle = ["with_deferred_", "fsync("].concat();
        let mut users: Vec<String> = prod_sources("src")
            .into_iter()
            .filter(|(_, text)| prod_text(text).contains(needle.as_str()))
            .map(|(rel, _)| rel)
            .collect();
        users.sort();
        assert_eq!(
            users,
            ["src/maintenance/migrate.rs"],
            "a new caller of with_deferred_fsync"
        );
    }
}
