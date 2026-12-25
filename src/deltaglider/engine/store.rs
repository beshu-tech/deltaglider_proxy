// SPDX-License-Identifier: BUSL-1.1

//! Store pipeline — delta encoding, passthrough, and baseline management.

use super::conditional::ObjectWriteGuard;
use super::usage::CounterPrior;
use super::*;
use crate::deltaglider::ingest::BodyHashes;
use crate::deltaglider::spool::{HeldSpool, SpoolBudget};
use crate::storage::mpu_guard::MpuAbortGuard;
use crate::storage::{MultipartUpload, ObjectVariant, StorageBackend, UploadedPart};
use crate::types::PassthroughReason;
use md5::{Digest, Md5};
use sha2::Sha256;
use std::path::{Path, PathBuf};
use std::time::Instant;
use tokio::io::AsyncReadExt;

/// In-progress streaming passthrough multipart upload (Phase B). Its caller
/// holds the key's write lock for the upload's lifetime. The handle is IMMUTABLE
/// during part uploads so the caller can drive parts concurrently; it
/// collects the small [`UploadedPart`] receipts itself. Whole-object hashes
/// are taken from the copy source (a copy doesn't recompute them), so no
/// in-order hashing is needed and memory stays O(in-flight parts).
pub struct PassthroughMultipartHandle {
    bucket: String,
    key: String,
    deltaspace_id: String,
    filename: String,
    total_size: u64,
    /// The object's final metadata, stored when the upload is created.
    metadata: FileMetadata,
    upload: MultipartUpload,
}

/// The facts of an object that a streaming multipart copy writes, all known
/// from the copy source before the first part. The backend must store them
/// when it creates the upload: a native S3 complete stores no metadata.
pub struct MultipartObjectFacts {
    pub total_size: u64,
    pub content_type: Option<String>,
    pub user_metadata: HashMap<String, String>,
    pub sha256: String,
    pub md5: String,
    pub multipart_etag: Option<String>,
}

/// A body spool with the hashes that the streaming PUT computed from it
/// (and checked against the declared size), so no later step reads the
/// body again to hash it.
#[derive(Clone, Copy)]
struct HashedSpool<'a> {
    spool: &'a crate::deltaglider::spool::Spool,
    sha256: &'a str,
    md5: &'a str,
    /// The reservation the ingest of this body took for its storage writes.
    storage: Option<&'a crate::deltaglider::spool::SpoolReservation>,
}

/// One part of a multipart upload, kept in a relay file: its path and the
/// MD5 and size recorded when the part arrived. The store checks both in a
/// read of the files of its own (`read_relay_parts`): a file that changed
/// on disk between UploadPart and Complete fails the store, and nothing is
/// stored. That check is a separate read from the one that uploads the
/// files (`put_passthrough_parts` opens them again; on S3 it checks only
/// their size), so a file replaced between the two reads would be stored.
/// The spool root is private to the proxy's user (`SpoolDir::new` creates
/// it 0700 and refuses one that other users can write to), so only that
/// user can replace a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayPart {
    pub path: PathBuf,
    pub md5: [u8; 16],
    pub size: u64,
}

impl RelayPart {
    /// The relay part of the file at `path` as it is now (tests).
    #[cfg(test)]
    pub(crate) fn of_file(path: &Path) -> Self {
        // small: test fixture parts.
        let data = std::fs::read(path).unwrap();
        Self {
            path: path.to_path_buf(),
            md5: Md5::digest(&data).into(),
            size: data.len() as u64,
        }
    }
}

/// Read the relay `parts` in order, ONCE, through a 1 MiB buffer: hash the
/// object (SHA-256 and MD5), check each part against the MD5 and size it
/// was received with and the total against `expected`, and copy the bytes
/// to `sink` when there is one (the join of a delta candidate).
async fn read_relay_parts(
    parts: &[RelayPart],
    expected: u64,
    mut sink: Option<&mut tokio::fs::File>,
) -> Result<BodyHashes, EngineError> {
    use tokio::io::AsyncWriteExt;
    let io = |e: std::io::Error| EngineError::Storage(StorageError::from(e));
    let mut whole = crate::deltaglider::ingest::BodyHasher::new(None);
    let mut buf = vec![0u8; 1024 * 1024];
    let mut total = 0u64;
    for (i, part) in parts.iter().enumerate() {
        let mut file = tokio::fs::File::open(&part.path).await.map_err(io)?;
        let mut md5 = Md5::new();
        let mut size = 0u64;
        loop {
            let n = file.read(&mut buf).await.map_err(io)?;
            if n == 0 {
                break;
            }
            let chunk = &buf[..n];
            md5.update(chunk);
            whole.update(chunk);
            size = size.saturating_add(n as u64);
            if let Some(sink) = sink.as_deref_mut() {
                sink.write_all(chunk).await.map_err(io)?;
            }
        }
        let md5: [u8; 16] = md5.finalize().into();
        if size != part.size || md5 != part.md5 {
            return Err(EngineError::Storage(StorageError::Other(format!(
                "multipart relay part {} failed its integrity check: the file changed on \
                 disk since UploadPart",
                i + 1
            ))));
        }
        total = total.saturating_add(size);
    }
    if let Some(sink) = sink {
        sink.flush().await.map_err(io)?;
    }
    if total != expected {
        return Err(EngineError::Storage(StorageError::Other(format!(
            "Multipart relay size mismatch: expected {expected}, observed {total}"
        ))));
    }
    Ok(whole.finish())
}

/// The spool reservation of one storage write's temp files: the one the
/// ingest of the body carried, or one taken for this write.
enum StorageSpool<'a> {
    Carried(&'a crate::deltaglider::spool::SpoolReservation),
    Own(Option<crate::deltaglider::spool::SpoolReservation>),
}

impl StorageSpool<'_> {
    fn get(&self) -> Option<&crate::deltaglider::spool::SpoolReservation> {
        match self {
            StorageSpool::Carried(r) => Some(r),
            StorageSpool::Own(r) => r.as_ref(),
        }
    }
}

impl PassthroughMultipartHandle {
    /// Whether the backend writes parts durably & incrementally (S3) — the
    /// caller may drop part bytes after each `upload_passthrough_part`.
    pub fn native(&self) -> bool {
        self.upload.native
    }
}

/// What the encode of a delta-eligible PUT produced, as [`StorePlan::decide`]
/// sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EncodeOutcome {
    /// A complete delta of `delta_len` bytes.
    Encoded { delta_len: u64 },
    /// The streaming encode stopped at the ratio cap: the delta loses.
    OverCap,
    /// No spool budget for the streaming encode now (a holder never waits).
    NoSpool,
}

/// How a PUT is stored. Pure: both delta-eligible PUT paths (buffered and
/// streaming) decide through [`Self::decline_reason`] and [`Self::decide`], and
/// commit through one pipeline (`store_delta_eligible`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StorePlan {
    /// Keep the delta.
    Delta,
    /// Store the body as it is. `remove_fresh_baseline`: this PUT created
    /// the baseline, and no delta uses it.
    Passthrough {
        remove_fresh_baseline: bool,
        /// Why the delta was not kept (the `dg-passthrough-reason`).
        reason: PassthroughReason,
    },
}

/// The longest file name that a backend stores (bytes).
const MAX_FILE_NAME_BYTES: usize = 255;

/// Pure: does the delta form of this file name (`name.delta`) fit in a file
/// name of a backend? `filename` is the last segment of the key.
pub(crate) fn delta_name_fits(filename: &str) -> bool {
    filename.len() + ".delta".len() <= MAX_FILE_NAME_BYTES
}

impl StorePlan {
    /// Whether a PUT tries a delta at all: `None` = it tries one, else why
    /// it stores whole. `fits_delta_limit`: the object is at most
    /// `max_object_size`, the limit of a delta. A larger object of an
    /// eligible type is stored whole on every path, never refused for being
    /// too large for a delta. One rule for the answer and the stored reason,
    /// so they cannot differ. The order is the order of the checks: a
    /// disabled bucket outranks a hint, and a hint outranks a file type.
    ///
    /// `delta_name_fits`: the file name plus `.delta` is within the 255
    /// bytes that a name may have on a filesystem backend and on MinIO
    /// ([`delta_name_fits`]). A key whose name is too long for a delta is
    /// stored whole, so a PUT never fails because the second upload of a
    /// name could be a delta (F43).
    pub(crate) fn decline_reason(
        compression_enabled: bool,
        delta_eligible: bool,
        no_delta_requested: bool,
        fits_delta_limit: bool,
        delta_name_fits: bool,
    ) -> Option<PassthroughReason> {
        if !compression_enabled {
            Some(PassthroughReason::CompressionDisabled)
        } else if no_delta_requested {
            Some(PassthroughReason::NoDeltaRequested)
        } else if !delta_eligible {
            Some(PassthroughReason::NotDeltaEligible)
        } else if !fits_delta_limit {
            Some(PassthroughReason::OverMaxObjectSize)
        } else if !delta_name_fits {
            Some(PassthroughReason::DeltaNameTooLong)
        } else {
            None
        }
    }

    /// After the encode. S-P1-1: the ratio is checked on EVERY PUT, not only
    /// the first one in the deltaspace. A poor delta is stored passthrough;
    /// a baseline that other deltas use stays, and a baseline this PUT
    /// created is removed (the next PUT may bring a useful one).
    pub(crate) fn decide(
        size: u64,
        outcome: EncodeOutcome,
        max_ratio: f32,
        fresh_baseline: bool,
    ) -> Self {
        let (keep, reason) = match outcome {
            EncodeOutcome::Encoded { delta_len } => (
                // A delta not smaller than its body never pays, whatever `max_ratio` says.
                delta_len < size
                    && DeltaCodec::compression_ratio(size as usize, delta_len as usize) < max_ratio,
                PassthroughReason::DeltaRatioOverLimit,
            ),
            EncodeOutcome::OverCap => (false, PassthroughReason::DeltaRatioOverLimit),
            EncodeOutcome::NoSpool => (false, PassthroughReason::DeltaUnavailable),
        };
        if keep {
            StorePlan::Delta
        } else {
            StorePlan::Passthrough {
                remove_fresh_baseline: fresh_baseline,
                reason,
            }
        }
    }
}

/// Bodies above this size hash on a blocking thread, not on the runtime.
pub const BLOCKING_HASH_THRESHOLD: usize = 1024 * 1024;

/// The SHA-256 of a client body, proven for these exact bytes before the
/// engine sees them. The engine then stores it as the body's `sha256` and
/// does not hash the body again for it.
///
/// Only two things make one: the S3 adapter, from a signed
/// `x-amz-content-sha256` that the SigV4 layer verified against the bytes
/// it delivered, and [`KnownSha256::of`], which hashes the bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KnownSha256([u8; 32]);

impl KnownSha256 {
    /// Hash `data`.
    pub fn of(data: &[u8]) -> Self {
        Self(Sha256::digest(data).into())
    }

    /// A digest that the caller PROVED matches the body: a lowercase or
    /// uppercase 64-character hex string. `None` for anything else.
    pub fn from_verified_hex(hex_digest: &str) -> Option<Self> {
        let mut out = [0u8; 32];
        hex::decode_to_slice(hex_digest, &mut out).ok()?;
        Some(Self(out))
    }

    /// The lowercase hex form, as stored in object metadata.
    pub fn to_hex(&self) -> String {
        hex::encode(self.0)
    }
}

/// A reference read and hashed, ready to be written back under repaired metadata.
struct Restamp {
    spool: crate::deltaglider::spool::Spool,
    healed: FileMetadata,
    reserved: Option<crate::deltaglider::spool::SpoolReservation>,
}

/// A reference re-stamp that the heal job read and holds before its locks.
struct HeldRestamp {
    reservation: crate::deltaglider::spool::SpoolReservation,
    file: crate::deltaglider::spool::Spool,
    healed: FileMetadata,
    /// The metadata of the version that was read.
    head: FileMetadata,
}

/// Pure: is `again` (a read under the locks) still the version `held`?
/// The backend version AND the stored facts: on S3 the version is the
/// ETag, which a write of the same bytes keeps.
fn same_reference_version(held: &FileMetadata, again: &FileMetadata) -> bool {
    held.backend_version == again.backend_version
        && crate::storage::same_stored_version(held, again)
}

/// What [`DeltaGliderEngine::heal_reference_metadata`] did.
#[derive(Debug, Clone)]
pub enum ReferenceHeal {
    /// No reference in the deltaspace.
    Absent,
    /// The metadata is complete: nothing written.
    Healthy,
    /// Re-stamped from the bytes.
    Healed(Box<FileMetadata>),
    /// The bytes do not match the recorded SHA-256: left as they are.
    Mismatch { recorded: String, actual: String },
    /// Written by another writer after the heal read it: left as it is.
    Changed,
}

#[cfg(test)]
thread_local! {
    /// How many times this thread hashed a body by reading its spool file
    /// back (`hash_spool_file`), for the P2.6 cost test.
    pub(super) static SPOOL_HASH_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A PUT body: in RAM (the buffered PUT) or on a spool file that the caller
/// holds (the streaming PUT).
#[derive(Clone, Copy)]
enum PutBody<'a> {
    Buffered(&'a Bytes),
    Spooled(&'a crate::deltaglider::spool::Spool),
}

impl PutBody<'_> {
    /// The spool this op holds already, if any.
    fn held(&self) -> Option<&crate::deltaglider::spool::Spool> {
        match self {
            PutBody::Spooled(s) => Some(s),
            PutBody::Buffered(_) => None,
        }
    }
}

/// One delta-eligible PUT through the store pipeline.
struct PutObject<'a> {
    /// The write lock of the key: the proof that no other write of this
    /// process writes it in between.
    lock: &'a ObjectWriteGuard,
    bucket: &'a str,
    key: &'a str,
    obj_key: &'a ObjectKey,
    deltaspace_id: &'a str,
    body: PutBody<'a>,
    size: u64,
    sha256: String,
    md5: String,
    content_type: Option<String>,
    user_metadata: HashMap<String, String>,
    /// When `Some`, the persisted `FileMetadata.multipart_etag` is stamped
    /// with this value so later HEAD/GET/LIST return the ETag that the
    /// CompleteMultipartUpload response gave (H1). A single PUT passes
    /// `None` and gets the full-body-MD5 ETag.
    multipart_etag: Option<String>,
    /// What the key held before: the commit records the counter against it.
    prior: &'a CounterPrior,
    /// The reservation the ingest of a spooled body took for its storage
    /// writes (see [`HashedSpool::storage`]).
    storage: Option<&'a crate::deltaglider::spool::SpoolReservation>,
}

impl PutObject<'_> {
    fn passthrough_write(&self, reason: PassthroughReason) -> PassthroughWrite<'_> {
        PassthroughWrite {
            lock: self.lock,
            bucket: self.bucket,
            key: self.key,
            deltaspace_id: self.deltaspace_id,
            prior: self.prior,
            metadata: passthrough_metadata(
                &self.obj_key.filename,
                self.sha256.clone(),
                self.md5.clone(),
                self.size,
                self.content_type.clone(),
                self.user_metadata.clone(),
                self.multipart_etag.clone(),
                reason,
            ),
            source: match self.body {
                PutBody::Buffered(data) => PassthroughSource::Bytes(data),
                PutBody::Spooled(spool) => PassthroughSource::File {
                    path: spool.path(),
                    held: Some(spool),
                },
            },
        }
    }
}

/// The metadata of a passthrough object.
#[allow(clippy::too_many_arguments)]
fn passthrough_metadata(
    filename: &str,
    sha256: String,
    md5: String,
    size: u64,
    content_type: Option<String>,
    user_metadata: HashMap<String, String>,
    multipart_etag: Option<String>,
    reason: PassthroughReason,
) -> FileMetadata {
    let mut metadata =
        FileMetadata::new_passthrough(filename.to_string(), sha256, md5, size, content_type)
            .with_passthrough_reason(reason);
    metadata.set_user_metadata(user_metadata);
    metadata.multipart_etag = multipart_etag;
    metadata
}

/// Where a passthrough write reads its bytes.
#[derive(Clone, Copy)]
enum PassthroughSource<'a> {
    Bytes(&'a Bytes),
    /// A file; `held` is the spool it lives on when the op holds one.
    File {
        path: &'a Path,
        held: Option<&'a crate::deltaglider::spool::Spool>,
    },
}

/// One passthrough write (`write_passthrough_locked`).
struct PassthroughWrite<'a> {
    lock: &'a ObjectWriteGuard,
    bucket: &'a str,
    key: &'a str,
    deltaspace_id: &'a str,
    /// What the key held before (see [`PutObject::prior`]).
    prior: &'a CounterPrior,
    metadata: FileMetadata,
    source: PassthroughSource<'a>,
}

/// The delta the encode produced, where it lives until the commit.
enum EncodedDelta {
    /// The buffered encode's delta (its body is at most the spool
    /// threshold, so the delta is too).
    InRam(Bytes),
    /// On the delta spool of the (ref, delta) pair.
    Spooled {
        _ref_spool: crate::deltaglider::spool::Spool,
        delta_spool: crate::deltaglider::spool::Spool,
    },
    /// No delta to keep.
    None,
}

impl EncodedDelta {
    /// Spool budget this delta holds (the pair's one permit).
    fn held_spool(&self) -> HeldSpool {
        match self {
            EncodedDelta::Spooled { delta_spool, .. } => HeldSpool::of(delta_spool),
            EncodedDelta::InRam(_) | EncodedDelta::None => HeldSpool::NOTHING,
        }
    }

    /// The delta as a storage body: the buffer, or its spool file, which
    /// the backend streams (never read into memory). `dir` and `reserved`
    /// serve the storage write's own temp file (the encrypting wrapper's
    /// ciphertext), as for every file write.
    fn body<'a>(
        &'a self,
        limit: crate::storage::SmallLimit,
        dir: &'a crate::deltaglider::spool::SpoolDir,
        reserved: Option<&'a crate::deltaglider::spool::SpoolReservation>,
    ) -> Result<crate::storage::PutBody<'a>, EngineError> {
        match self {
            EncodedDelta::InRam(delta) => {
                Ok(crate::storage::PutBody::Bytes(limit.body(delta.clone())?))
            }
            EncodedDelta::Spooled { delta_spool, .. } => Ok(crate::storage::PutBody::File {
                path: delta_spool.path(),
                spool: SpoolBudget::new(dir, Some(delta_spool), reserved),
            }),
            EncodedDelta::None => Err(Self::missing()),
        }
    }

    /// The store plan kept a delta that the encode did not produce.
    fn missing() -> EngineError {
        EngineError::Storage(StorageError::Other(
            "store plan kept a delta that the encode did not produce".into(),
        ))
    }
}

/// Store an object with automatic delta compression
impl<S: StorageBackend> DeltaGliderEngine<S> {
    #[instrument(skip(self, data, user_metadata))]
    pub async fn store(
        &self,
        admitted: &crate::maintenance::gate::Admitted,
        bucket: &str,
        key: &str,
        data: &[u8],
        content_type: Option<String>,
        user_metadata: std::collections::HashMap<String, String>,
    ) -> Result<StoreResult, EngineError> {
        // The counter is recorded where the object commits (`record_commit`).
        // One copy: the slice API. The client write passes its `Bytes`.
        let body = Bytes::copy_from_slice(data);
        if body.len() as u64 > self.spool_threshold() {
            // Above the threshold: ingested into a spool file first, as a client PUT is.
            let ingested =
                crate::deltaglider::ingest::ingest_bytes(self, bucket, body, u64::MAX, None)
                    .await
                    .map_err(|e| match e {
                        crate::deltaglider::ingest::IngestError::Engine(e) => e,
                        other => EngineError::InvalidArgument(other.to_string()),
                    })?;
            let lock = self
                .lock_object_write(admitted, bucket, key, crate::types::WriteOrigin::Client)
                .await;
            return self
                .store_ingested_body(
                    &lock,
                    bucket,
                    key,
                    ingested,
                    content_type,
                    user_metadata,
                    None,
                )
                .await;
        }
        // The one store that takes the object write lock itself: a caller
        // that holds it calls a method that asks for the guard.
        let lock = self
            .lock_object_write(admitted, bucket, key, crate::types::WriteOrigin::Client)
            .await;
        self.store_inner(
            &lock,
            bucket,
            key,
            &body,
            content_type,
            user_metadata,
            None,
            None,
            None,
        )
        .await
    }

    /// [`Self::store`] that persists `multipart_etag` with the object, so
    /// HEAD/GET/LIST return it verbatim. Tests only: production writes
    /// with a multipart ETag go through [`Self::store_known_prior`] or the
    /// relayed-parts stores.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn store_with_multipart_etag(
        &self,
        lock: &ObjectWriteGuard,
        bucket: &str,
        key: &str,
        data: &[u8],
        content_type: Option<String>,
        user_metadata: std::collections::HashMap<String, String>,
        multipart_etag: String,
    ) -> Result<StoreResult, EngineError> {
        // One copy: the slice API.
        let body = Bytes::copy_from_slice(data);
        self.store_inner(
            lock,
            bucket,
            key,
            &body,
            content_type,
            user_metadata,
            Some(multipart_etag),
            None,
            None,
        )
        .await
    }

    /// [`Self::store`], with an optional `multipart_etag`, for a caller that read what the key holds already: `known_prior`
    /// replaces the write's own prior read (`CounterPrior`), so the write
    /// sends no HEAD for it and no DELETE for a stored form that the read
    /// found absent. `None` reads it here. A plain prior only from a
    /// caller whose key no one else writes in between: a conditional write
    /// under the object's write lock, or a maintenance job behind its
    /// bucket's write gate. A read taken before the lock while others
    /// write is a `CounterPrior::ReadAhead`: it counts, and the write
    /// still deletes the other form.
    #[instrument(skip(self, lock, body, user_metadata, multipart_etag, known_prior))]
    #[allow(clippy::too_many_arguments)]
    pub async fn store_known_prior(
        &self,
        _ticket: &crate::transfer::CommitTicket,
        lock: &ObjectWriteGuard,
        bucket: &str,
        key: &str,
        body: &Bytes,
        content_type: Option<String>,
        user_metadata: std::collections::HashMap<String, String>,
        multipart_etag: Option<String>,
        known_prior: Option<CounterPrior>,
    ) -> Result<StoreResult, EngineError> {
        self.store_inner(
            lock,
            bucket,
            key,
            body,
            content_type,
            user_metadata,
            multipart_etag,
            known_prior,
            None,
        )
        .await
    }

    /// `PUT photos/` with an empty body (review D3): a zero-byte folder
    /// marker, the object S3 clients create for an empty folder. The backend
    /// stores it as-is (never encrypted, never a delta), so an S3 listing
    /// still shows it as a zero-byte `photos/`.
    async fn store_directory_marker(
        &self,
        lock: &ObjectWriteGuard,
        bucket: &str,
        key: &str,
        known_prior: Option<CounterPrior>,
    ) -> Result<StoreResult, EngineError> {
        // The data PUT's ingest gate (reserved namespaces, `//`), minus its
        // refusal of marker keys.
        self.gate_marker(lock)?;
        let obj_key = ObjectKey::parse(bucket, key);
        let deltaspace_id = obj_key.deltaspace_id();
        lock.covers(bucket, &deltaspace_id, &obj_key.filename)?;
        let prior = self.prior_or_read(bucket, key, known_prior).await;
        let _guard = self.acquire_prefix_lock(bucket, &deltaspace_id).await;
        self.storage
            .put_directory_marker(bucket, &obj_key.full_key())
            .await?;
        let metadata = FileMetadata::directory_marker(&obj_key.full_key());
        self.record_commit(lock, bucket, &prior, &metadata);
        self.metadata_cache.insert(bucket, key, metadata.clone());
        Ok(StoreResult::new(metadata, 0).with_accounting(prior.replaced(), 0))
    }

    /// The buffered store. `known_prior`: what the key holds, when the
    /// caller read it already under the object's write lock (the
    /// precondition check of a conditional write); `None` reads it here.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn store_inner(
        &self,
        lock: &ObjectWriteGuard,
        bucket: &str,
        key: &str,
        data: &Bytes,
        content_type: Option<String>,
        user_metadata: std::collections::HashMap<String, String>,
        multipart_etag: Option<String>,
        known_prior: Option<CounterPrior>,
        known: Option<BodyHashes>,
    ) -> Result<StoreResult, EngineError> {
        // Invalidate stale metadata on overwrite (before the write, so concurrent
        // readers don't see outdated metadata during the write window).
        self.metadata_cache.invalidate(bucket, key);

        // Check size limit
        if data.len() as u64 > self.max_object_size {
            return Err(EngineError::TooLarge {
                size: data.len() as u64,
                max: self.max_object_size,
                limit: crate::config::limits::SizeLimit::MaxObjectSize,
            });
        }

        if data.is_empty() && ObjectKey::parse(bucket, key).is_directory_marker() {
            return self
                .store_directory_marker(lock, bucket, key, known_prior)
                .await;
        }
        let (obj_key, deltaspace_id) = self.validated_key_ingest(lock, bucket, key)?;

        // Usage-counter accounting: capture the PRIOR object metadata (S3 PUT is
        // an upsert) so the counter nets an overwrite to +0 instead of double-
        // counting. Small TOCTOU window vs the write below is acceptable — the
        // counter is best-effort and reconciled by a Rescan.
        let prior = self.prior_or_read(bucket, key, known_prior).await;

        // The hashes of the body: from its ingest, else computed here.
        let (sha256, md5) = match known {
            Some(hashes) => hashes,
            None => {
                BodyHashes::compute(data, crate::deltaglider::ingest::Sha256Need::Compute).await?
            }
        }
        .into_parts();

        info!(
            "Storing {}/{} ({} bytes, sha256={})",
            bucket,
            key,
            data.len(),
            &sha256[..8]
        );

        let put = PutObject {
            lock,
            bucket,
            key,
            obj_key: &obj_key,
            deltaspace_id: &deltaspace_id,
            body: PutBody::Buffered(data),
            size: data.len() as u64,
            sha256,
            md5,
            content_type,
            user_metadata,
            multipart_etag,
            prior: &prior,
            storage: None,
        };
        if let Some(reason) = self.decline_reason(bucket, key, &put.user_metadata, put.size) {
            // The key's write lock only (P7.4): see `write_passthrough_locked`.
            let result = self
                .write_passthrough_locked(put.passthrough_write(reason), None)
                .await?;
            self.count_decision("passthrough");
            // Passthrough creates no reference baseline; only overwrite-net.
            return Ok(result.with_accounting(prior.replaced(), 0));
        }
        self.store_delta_eligible(put).await
    }

    /// Whether a write of `size` bytes to `key` in `bucket` with
    /// `user_metadata` tries a delta (the `StorePlan::decline_reason` rule).
    /// Multipart completion asks before it assembles the parts; counts nothing.
    pub fn write_tries_delta(
        &self,
        bucket: &str,
        key: &str,
        user_metadata: &HashMap<String, String>,
        size: u64,
    ) -> bool {
        self.write_decline_reason(bucket, key, user_metadata, size)
            .is_none()
    }

    /// Why a write of `size` bytes to `key` in `bucket` tries no delta, or
    /// `None` when it tries one: the reason that the object then stores as
    /// `dg-passthrough-reason`.
    pub fn write_decline_reason(
        &self,
        bucket: &str,
        key: &str,
        user_metadata: &HashMap<String, String>,
        size: u64,
    ) -> Option<PassthroughReason> {
        StorePlan::decline_reason(
            self.bucket_policies.compression_enabled(bucket),
            self.is_delta_eligible(bucket, key),
            crate::types::no_delta_requested(user_metadata),
            size <= self.max_object_size,
            delta_name_fits(key.rsplit('/').next().unwrap_or(key)),
        )
    }

    /// The reason of a passthrough write that a multipart store makes from
    /// its parts: the reason the write tries no delta, else the one that
    /// only a multipart upload has (it tries a delta but is larger than
    /// `DGP_MPU_DELTA_RECONSTRUCT_MAX_BYTES`, or the spool is busy).
    fn parts_passthrough_reason(
        &self,
        bucket: &str,
        key: &str,
        user_metadata: &HashMap<String, String>,
        size: u64,
        fallback: PassthroughReason,
    ) -> PassthroughReason {
        self.write_decline_reason(bucket, key, user_metadata, size)
            .unwrap_or(fallback)
    }

    /// [`Self::write_decline_reason`] of a store, logged. The caller
    /// counts the passthrough decision once the write commits.
    fn decline_reason(
        &self,
        bucket: &str,
        key: &str,
        user_metadata: &HashMap<String, String>,
        size: u64,
    ) -> Option<PassthroughReason> {
        let reason = self.write_decline_reason(bucket, key, user_metadata, size);
        if let Some(reason) = reason {
            debug!(
                "No delta for {bucket}/{key} ({size} bytes): {}; storing as passthrough",
                reason.slug()
            );
        }
        reason
    }

    /// `known` when the caller read the key already, else the read of
    /// [`Self::prior_for_counter`].
    async fn prior_or_read(
        &self,
        bucket: &str,
        key: &str,
        known: Option<CounterPrior>,
    ) -> CounterPrior {
        match known {
            Some(prior) => prior,
            None => self.prior_for_counter(bucket, key).await,
        }
    }

    fn count_decision(&self, decision: &str) {
        self.with_metrics(|m| m.delta_decisions_total.with_label_values(&[decision]).inc());
    }

    /// STREAMING delta PUT (Phase 4): store a large delta-eligible object whose
    /// body is already on a seekable spool file, WITHOUT buffering it in RAM.
    ///
    /// Memory is bounded by the codec pump (Spike C: 2MB RSS on a 1.5GB target).
    /// Flow:
    /// 1. Hash the body by streaming the spool (sha256 + md5) — no full-RAM read.
    /// 2. If not delta-eligible / compression off → passthrough straight from
    ///    the body spool (store_passthrough_file).
    /// 3. Else: the same pipeline as the buffered PUT
    ///    (`Self::store_delta_eligible`), with the encode reading the body
    ///    spool, capped at `ratio_threshold × size`.
    ///
    /// The caller owns `body` (a `Spool`); it lives until this returns.
    /// `known_hashes`: the hashes of the body, from the fill that wrote the
    /// spool ([`crate::deltaglider::spool::Spool::fill_from_stream`]); with
    /// them the spool is not read back to hash it. `None` hashes the file.
    #[allow(clippy::too_many_arguments)]
    pub async fn store_spooled_delta(
        &self,
        lock: &ObjectWriteGuard,
        bucket: &str,
        key: &str,
        body: &crate::deltaglider::spool::Spool,
        size: u64,
        content_type: Option<String>,
        user_metadata: std::collections::HashMap<String, String>,
        multipart_etag: Option<String>,
        known_hashes: Option<BodyHashes>,
    ) -> Result<StoreResult, EngineError> {
        self.store_spooled_delta_inner(
            lock,
            bucket,
            key,
            body,
            size,
            content_type,
            user_metadata,
            multipart_etag,
            None,
            known_hashes,
            None,
        )
        .await
    }

    /// Body of [`Self::store_spooled_delta`]. The commit records the counter;
    /// this attaches the accounting to the result. `known_prior`: as for
    /// [`Self::store_inner`]. `storage`: the reservation the ingest of the
    /// body took for its storage writes; the writes use it before they
    /// reserve anything.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn store_spooled_delta_inner(
        &self,
        lock: &ObjectWriteGuard,
        bucket: &str,
        key: &str,
        body: &crate::deltaglider::spool::Spool,
        size: u64,
        content_type: Option<String>,
        user_metadata: std::collections::HashMap<String, String>,
        multipart_etag: Option<String>,
        known_prior: Option<CounterPrior>,
        known_hashes: Option<BodyHashes>,
        storage: Option<&crate::deltaglider::spool::SpoolReservation>,
    ) -> Result<StoreResult, EngineError> {
        self.metadata_cache.invalidate(bucket, key);
        let (obj_key, deltaspace_id) = self.validated_key_ingest(lock, bucket, key)?;
        // An object above max_object_size never tries a delta (`decline_reason`):
        // it is stored whole, so the one ceiling here is the passthrough one.
        if size > self.max_passthrough_object_size {
            return Err(EngineError::TooLarge {
                size,
                max: self.max_passthrough_object_size,
                limit: crate::config::limits::SizeLimit::MaxPassthroughObjectSize,
            });
        }
        let prior = self.prior_or_read(bucket, key, known_prior).await;

        // (1) Hash the body by streaming the spool — bounded memory. Also count
        // the observed bytes and reject a spool that doesn't match the declared
        // `size` (source overwritten mid-stream, or a stale/corrupt xattr
        // file_size on a filesystem source) — else we'd stamp file_size=declared
        // over a sha256 of DIFFERENT bytes. Matches the multipart-relay guard.
        // A caller that hashed the body from RAM while it wrote the spool
        // passes the hashes: the spool is not read back (it was, in full,
        // per PUT). The size check then reads the file's length.
        let (sha256, md5, observed) = match known_hashes.map(BodyHashes::into_parts) {
            Some((sha256, md5)) => (
                sha256,
                md5,
                tokio::fs::metadata(body.path())
                    .await
                    .map_err(|e| EngineError::Storage(StorageError::from(e)))?
                    .len(),
            ),
            None => Self::hash_spool_file(body.path()).await?,
        };
        if observed != size {
            return Err(EngineError::Storage(StorageError::Other(format!(
                "Spooled object size mismatch: declared {size}, observed {observed}"
            ))));
        }

        // (2) Not delta-eligible → passthrough from the body spool.
        if let Some(reason) = self.decline_reason(bucket, key, &user_metadata, size) {
            let result = self
                .store_passthrough_file_inner(
                    lock,
                    bucket,
                    key,
                    HashedSpool {
                        spool: body,
                        sha256: &sha256,
                        md5: &md5,
                        storage,
                    },
                    size,
                    content_type,
                    user_metadata,
                    multipart_etag,
                    &prior,
                    reason,
                )
                .await?;
            self.count_decision("passthrough");
            return Ok(result.with_accounting(prior.replaced(), 0));
        }

        // (3) The pipeline the buffered PUT uses, reading the body spool.
        let put = PutObject {
            lock,
            bucket,
            key,
            obj_key: &obj_key,
            deltaspace_id: &deltaspace_id,
            body: PutBody::Spooled(body),
            size,
            sha256,
            md5,
            content_type,
            user_metadata,
            multipart_etag,
            prior: &prior,
            storage,
        };
        self.store_delta_eligible(put).await
    }

    /// THE delta-eligible PUT, for both body forms: under both deltaspace
    /// locks it finds or creates the baseline, encodes, lets
    /// [`StorePlan::decide`] choose, and commits. One rule for a baseline
    /// that this PUT created (S-P1-2): it stays only when the PUT commits a
    /// delta against it. A lost ratio or a failure removes it, under the
    /// same locks, so no other PUT can have used it in between.
    async fn store_delta_eligible(&self, put: PutObject<'_>) -> Result<StoreResult, EngineError> {
        let (bucket, deltaspace_id, prior) = (put.bucket, put.deltaspace_id, put.prior);
        // The critical section: has_reference check → set_reference → store_delta
        // must be atomic per-prefix to avoid two writers both creating a reference.
        // The in-process mutex serializes same-node threads; the cross-instance
        // lock (multi-instance only, inert otherwise) serializes across nodes
        // (B1, see CLAUDE.md HA contract). The passthrough write below runs
        // under the same locks: it never re-acquires them.
        let _guard = self.acquire_prefix_lock(bucket, deltaspace_id).await;
        let xnode = self.acquire_reference_lock(bucket, deltaspace_id).await?;

        // A backend error here must ABORT the PUT — never fall through to the
        // "create baseline" branch, which would overwrite a reference.bin that
        // may exist and orphan every sibling delta. One read (a HEAD on S3)
        // answers both "is there one" and "which": a cross-instance hold
        // read both with its fence.
        let existing = match xnode.observed_reference() {
            Some(observed) => observed,
            None => {
                self.reference_metadata_if_present(bucket, deltaspace_id)
                    .await?
            }
        };
        let fresh_baseline = existing.is_none();
        let ref_meta = match existing {
            // Heal a stripped-metadata reference in place (same bytes) so the
            // delta we write next carries a valid ref_sha256 and replication
            // stops re-copying this deltaspace. No-op (zero I/O) when healthy.
            Some(read) => {
                self.heal_reference_if_corrupt(bucket, deltaspace_id, read, &put, &xnode)
                    .await?
            }
            None => {
                debug!("No reference in deltaspace, creating baseline");
                match self.write_baseline(&put, &xnode).await {
                    Ok(meta) => meta,
                    // A first baseline above the single-PUT limit, written
                    // under the cross-instance lock (a condition), on a
                    // backend not proven to enforce a condition on its
                    // multipart Complete. Nothing was sent: the object is
                    // stored whole, as when no delta is possible.
                    Err(EngineError::Storage(StorageError::ConditionalMultipartRefused(why))) => {
                        warn!(
                            "{bucket}/{} is stored whole, without a delta baseline: {why}",
                            put.key
                        );
                        // Boxed: the future of this rare branch stays out of the
                        // frame of every delta-eligible PUT.
                        return Box::pin(self.store_whole_without_baseline(put)).await;
                    }
                    Err(e) => return Err(e),
                }
            }
        };

        match self
            .encode_and_commit(put, &ref_meta, fresh_baseline, &xnode)
            .await
        {
            Ok((result, baseline_kept)) => {
                // A seeded reference's bytes count (symmetric with delete's
                // reclamation subtraction); a removed one does not. The
                // counter has both already: each write recorded its own.
                let created = if fresh_baseline && baseline_kept {
                    ref_meta.file_size
                } else {
                    0
                };
                Ok(result
                    .with_accounting(prior.replaced(), created)
                    .with_baseline_created(fresh_baseline && baseline_kept))
            }
            Err(e) => {
                if fresh_baseline {
                    debug!("S-P1-2: store failed ({e}); removing the fresh baseline");
                    if self
                        .remove_fresh_baseline(bucket, deltaspace_id, &xnode)
                        .await
                    {
                        self.record_reference(bucket, -(ref_meta.file_size as i64));
                    }
                }
                Err(e)
            }
        }
    }

    /// Store the PUT's body as a passthrough object because no baseline
    /// could be written for it (`delta-unavailable`), under the locks that
    /// the caller holds. The same write as the passthrough branch of
    /// [`Self::encode_and_commit`], without a baseline to remove.
    async fn store_whole_without_baseline(
        &self,
        put: PutObject<'_>,
    ) -> Result<StoreResult, EngineError> {
        let reserved = match put.body {
            PutBody::Spooled(body) => {
                self.storage_spool(put.storage, put.bucket, put.size, HeldSpool::of(body))
                    .await?
            }
            PutBody::Buffered(_) => StorageSpool::Own(None),
        };
        let prior = put.prior;
        let result = self
            .write_passthrough_locked(
                put.passthrough_write(PassthroughReason::DeltaUnavailable),
                reserved.get(),
            )
            .await?;
        self.count_decision("passthrough");
        Ok(result.with_accounting(prior.replaced(), 0))
    }

    /// Encode against the reference, decide, commit. Returns the result and
    /// whether the baseline is still in place.
    async fn encode_and_commit(
        &self,
        put: PutObject<'_>,
        ref_meta: &FileMetadata,
        fresh_baseline: bool,
        xnode: &super::ReferenceLockGuard,
    ) -> Result<(StoreResult, bool), EngineError> {
        let max_ratio = self.bucket_policies.max_delta_ratio(put.bucket);
        let (outcome, delta) = match put.body {
            // The reference is too large for the RAM reference cache: the
            // decision uses the size that the lock's read gave, no request.
            PutBody::Buffered(data) if ref_meta.file_size > self.spool_threshold() => {
                self.encode_memory_body_spooled(&put, data, ref_meta, max_ratio)
                    .await?
            }
            PutBody::Buffered(data) => self.encode_buffered(&put, data, ref_meta).await?,
            PutBody::Spooled(body) => {
                self.encode_spooled(&put, body, ref_meta, fresh_baseline, max_ratio)
                    .await?
            }
        };
        if let EncodeOutcome::Encoded { delta_len } = outcome {
            let ratio = DeltaCodec::compression_ratio(put.size as usize, delta_len as usize);
            self.with_metrics(|m| m.delta_compression_ratio.observe(ratio as f64));
            info!(
                "Delta computed: {} bytes -> {} bytes (ratio: {:.2}%)",
                put.size,
                delta_len,
                ratio * 100.0
            );
        }
        match StorePlan::decide(put.size, outcome, max_ratio, fresh_baseline) {
            StorePlan::Delta => {
                let EncodeOutcome::Encoded { delta_len } = outcome else {
                    return Err(EncodedDelta::missing());
                };
                // A spooled delta exists only beside a held body spool, so
                // this reservation for the storage write's temp file never
                // waits under the lock (a holder never waits).
                let reserved = match &delta {
                    EncodedDelta::Spooled { .. } => {
                        let held = put
                            .body
                            .held()
                            .map_or(HeldSpool::NOTHING, HeldSpool::of)
                            .plus(delta.held_spool());
                        self.storage_spool(put.storage, put.bucket, delta_len, held)
                            .await?
                    }
                    EncodedDelta::InRam(_) | EncodedDelta::None => StorageSpool::Own(None),
                };
                let limit = crate::storage::SmallLimit::new(self.spool_threshold());
                let body = delta.body(limit, &self.spool, reserved.get())?;
                let result = self
                    .commit_delta(&put, ref_meta, body, delta_len, fresh_baseline, xnode)
                    .await?;
                if let (true, PutBody::Spooled(body)) = (fresh_baseline, &put.body) {
                    self.seed_shared_reference(put.bucket, put.deltaspace_id, body, ref_meta)
                        .await;
                }
                Ok((result, true))
            }
            StorePlan::Passthrough {
                remove_fresh_baseline,
                reason,
            } => {
                debug!(
                    "Delta for {}/{} not kept ({outcome:?}, max ratio {max_ratio:.2}); storing as passthrough",
                    put.bucket, put.key
                );
                // Free the (ref, delta) spools before the write reserves its own.
                drop(delta);
                // The streaming PUT holds its body spool, so this reservation
                // never waits (a holder never waits): safe under the lock.
                let reserved = match put.body {
                    PutBody::Spooled(body) => {
                        self.storage_spool(put.storage, put.bucket, put.size, HeldSpool::of(body))
                            .await?
                    }
                    PutBody::Buffered(_) => StorageSpool::Own(None),
                };
                // Write passthrough FIRST, then clean up. This prevents
                // transient 404s on concurrent GETs during strategy
                // transition.
                let result = self
                    .write_passthrough_locked(put.passthrough_write(reason), reserved.get())
                    .await?;
                self.count_decision("passthrough");
                let removed = remove_fresh_baseline
                    && self
                        .remove_fresh_baseline(put.bucket, put.deltaspace_id, xnode)
                        .await;
                if removed {
                    self.record_reference(put.bucket, -(ref_meta.file_size as i64));
                }
                Ok((result, !removed))
            }
        }
    }

    /// A streaming PUT that created the deltaspace's reference: its body
    /// spool IS the reference (storage-9), and its sha256 is the one the
    /// reference was stored with. Keep a hard link of it as the folder's
    /// verified shared reference file (`range_spools`), so the next large
    /// PUT or delta GET of the folder downloads nothing. Best effort and
    /// never waits: no budget beside the body, a failed link, or the cache
    /// off all skip it. The entry is matched on the content sha256, so a
    /// later reference with other bytes never reads it.
    async fn seed_shared_reference(
        &self,
        bucket: &str,
        deltaspace_id: &str,
        body: &crate::deltaglider::spool::Spool,
        ref_meta: &FileMetadata,
    ) {
        if !self.range_spools.caches() || ref_meta.file_sha256.is_empty() {
            return;
        }
        let Ok(seed) = self
            .spool
            .acquire_beside(Some(body), ref_meta.file_size)
            .await
        else {
            return;
        };
        // The spool's own empty file makes way for a second name of the body.
        let linked = async {
            tokio::fs::remove_file(seed.path()).await?;
            tokio::fs::hard_link(body.path(), seed.path()).await
        }
        .await;
        if let Err(e) = linked {
            debug!("reference seed for {bucket}/{deltaspace_id} skipped: {e}");
            return;
        }
        let key = self.reference_file_key(bucket, deltaspace_id, &ref_meta.file_sha256);
        let _ = self
            .range_spools
            .get_or_fill(key, || async { Ok::<_, std::convert::Infallible>(seed) })
            .await;
    }

    /// The buffered encode: the reference from the cache, the body in RAM.
    async fn encode_buffered(
        &self,
        put: &PutObject<'_>,
        data: &Bytes,
        ref_meta: &FileMetadata,
    ) -> Result<(EncodeOutcome, EncodedDelta), EngineError> {
        let (reference, _cache_hit) = self
            .get_reference_cached(put.bucket, put.deltaspace_id, &ref_meta.file_sha256)
            .await?;
        // PERF: try_acquire instead of acquire — fail fast with 503 when all codec
        // slots are busy rather than queuing unbounded requests in memory (each
        // holding a full object body while waiting for a permit).
        // The source file first (spool before codec slot, as on every path).
        let source_file = self.codec_source_spool_now(reference.len())?;
        let _codec_permit = self.try_acquire_codec()?;
        // spawn_blocking: xdelta3 is CPU-bound; data must be owned ('static):
        // a refcount clone of the body, not a copy.
        let data_owned = data.clone();
        let codec = self.codec.clone();
        let encode_start = Instant::now();
        let delta = tokio::task::spawn_blocking(move || {
            codec.encode_spooled(&source_file, &reference, &data_owned)
        })
        .await
        .map_err(|e| {
            tracing::error!("Delta encode task panicked: {}", e);
            EngineError::Storage(StorageError::Other(format!("codec task panicked: {}", e)))
        })??;
        self.with_metrics(|m| {
            m.delta_encode_duration_seconds
                .observe(encode_start.elapsed().as_secs_f64())
        });
        let delta_len = delta.len() as u64;
        Ok((
            EncodeOutcome::Encoded { delta_len },
            EncodedDelta::InRam(Bytes::from(delta)),
        ))
    }

    /// A body in memory against a reference above the spool threshold: the
    /// body goes to a spool file and the streaming encode reads both from
    /// files (the reference through the folder's verified shared file).
    /// This runs under the deltaspace lock, so the body spool is taken
    /// without waiting; with no budget free now the PUT keeps no delta
    /// (`NoSpool`: stored whole as `delta-unavailable`).
    async fn encode_memory_body_spooled(
        &self,
        put: &PutObject<'_>,
        data: &Bytes,
        ref_meta: &FileMetadata,
        max_ratio: f32,
    ) -> Result<(EncodeOutcome, EncodedDelta), EngineError> {
        // A body above the threshold goes to a spool file: a new write. The
        // disk gate says no like a full budget does: this PUT keeps no delta
        // (`NoSpool`: the body is stored whole as `delta-unavailable`, which
        // needs no spool). The write itself goes on.
        let Ok(admission) = self.admit_new_spool_write(HeldSpool::NOTHING) else {
            debug!(
                "PUT {}/{}: the spool disk is nearly full; no delta for the large-reference encode",
                put.bucket, put.key
            );
            return Ok((EncodeOutcome::NoSpool, EncodedDelta::None));
        };
        let body = match self.spool_acquire_now(admission, put.size) {
            Ok(body) => body,
            Err(EngineError::Overloaded(why)) => {
                debug!(
                    "PUT {}/{}: no spool for the large-reference encode: {why}",
                    put.bucket, put.key
                );
                return Ok((EncodeOutcome::NoSpool, EncodedDelta::None));
            }
            Err(e) => return Err(e),
        };
        tokio::fs::write(body.path(), data)
            .await
            .map_err(StorageError::from)?;
        self.encode_spooled(put, &body, ref_meta, false, max_ratio)
            .await
    }

    /// The streaming encode: body spool → delta spool, stopped at the ratio
    /// cap. A fresh baseline IS the body (storage-9), so the encode reads it
    /// from the body spool and the ref spool stays empty.
    async fn encode_spooled(
        &self,
        put: &PutObject<'_>,
        body: &crate::deltaglider::spool::Spool,
        ref_meta: &FileMetadata,
        fresh_baseline: bool,
        max_ratio: f32,
    ) -> Result<(EncodeOutcome, EncodedDelta), EngineError> {
        // A backend body ends at its rate rule (`body_stream`, `StallPolicy::for_transfer`): the
        // request's total clock waits.
        let _total_clock = crate::request_deadline::pause();
        let stall = crate::config::test_seams::test_seams().store_stall_ms;
        if stall > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(stall)).await;
        }
        // ONE timed, combined reservation for both spools (ref + delta) — two raw
        // sequential acquire()s self-deadlock when 2×size > budget, the exact
        // class the GET path uses acquire_pair to prevent (mega-review finding).
        // The ref spool holds the REFERENCE, which can be larger than this object
        // — reserve it at the reference's actual size so the byte-budget isn't
        // under-accounted under concurrency (→ ENOSPC).
        // The reference through the deltaspace's verified shared file
        // (`range_spools`): one download, checked against the reference's
        // sha256, serves this PUT, the next PUTs and the large delta GETs of
        // the folder until the entry's TTL. The download takes its spool
        // beside the body without waiting; on no room this PUT downloads
        // its own copy below.
        let shared_reference =
            if !fresh_baseline && !ref_meta.file_sha256.is_empty() && self.range_spools.caches() {
                let key =
                    self.reference_file_key(put.bucket, put.deltaspace_id, &ref_meta.file_sha256);
                match self
                    .range_spools
                    .get_or_fill(key, || {
                        self.download_verified_reference(
                            put.bucket,
                            put.deltaspace_id,
                            &ref_meta.file_sha256,
                            body,
                            super::retrieve::Charge::None,
                        )
                    })
                    .await
                {
                    Ok(file) => Some(file),
                    Err(super::retrieve::SharedReferenceError::NoRoom) => None,
                    // A baseline that does not match its sha256 is never encoded
                    // against: the PUT fails, as a GET of a delta of it does.
                    Err(super::retrieve::SharedReferenceError::Engine(e)) => {
                        tracing::error!(
                            "streaming PUT {}/{}: reference not usable: {e}",
                            put.bucket,
                            put.key
                        );
                        return Err(e);
                    }
                }
            } else {
                None
            };
        let ref_size = if fresh_baseline || shared_reference.is_some() {
            1
        } else {
            ref_meta.file_size
        };
        // Clamped beside the body spool this op already holds (else body +
        // pair > budget waited on itself for the whole acquire timeout).
        let admission = self.admit_new_spool_write(HeldSpool::of(body))?;
        let Some((ref_spool, delta_spool)) = self
            .spool_acquire_pair_beside(admission, body, ref_size, put.size)
            .await?
        else {
            // No budget free now. Waiting while this PUT holds its body could
            // deadlock with another PUT that waits on ours.
            debug!("streaming PUT {}/{}: spool contended", put.bucket, put.key);
            return Ok((EncodeOutcome::NoSpool, EncodedDelta::None));
        };
        let ref_path = if fresh_baseline {
            // Reading the reference back would cost a second transfer of
            // the object on S3.
            body.path().to_path_buf()
        } else if let Some(shared) = &shared_reference {
            shared.path().to_path_buf()
        } else {
            self.storage
                .get_reference_to_file(put.bucket, put.deltaspace_id, ref_spool.path())
                .await?;
            ref_spool.path().to_path_buf()
        };

        let cap = ((put.size as f64) * (max_ratio as f64)).ceil() as u64;
        let _permit = self.try_acquire_codec()?;
        let codec = self.codec.clone();
        let body_path = body.path().to_path_buf();
        let delta_path = delta_spool.path().to_path_buf();
        let encode_start = Instant::now();

        // Encode body→delta spool, aborting if the delta exceeds the cap (ratio
        // loses — Spike C). A capped-write error signals "passthrough wins".
        let encoded = tokio::task::spawn_blocking(move || -> Result<Option<u64>, EngineError> {
            use std::io::Write;
            struct CapWriter<W: Write> {
                inner: W,
                written: u64,
                cap: u64,
                capped: bool,
            }
            impl<W: Write> Write for CapWriter<W> {
                fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                    self.written = self.written.saturating_add(buf.len() as u64);
                    if self.written > self.cap {
                        self.capped = true;
                        return Err(std::io::Error::other("delta exceeded ratio cap"));
                    }
                    self.inner.write_all(buf)?;
                    Ok(buf.len())
                }
                fn flush(&mut self) -> std::io::Result<()> {
                    self.inner.flush()
                }
            }
            let body = std::fs::File::open(&body_path)
                .map_err(|e| EngineError::Storage(StorageError::from(e)))?;
            let out = std::fs::OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&delta_path)
                .map_err(|e| EngineError::Storage(StorageError::from(e)))?;
            let mut sink = CapWriter {
                inner: std::io::BufWriter::new(out),
                written: 0,
                cap,
                capped: false,
            };
            match codec.encode_from_reader(&ref_path, body, &mut sink) {
                Ok(n) => {
                    sink.flush()
                        .map_err(|e| EngineError::Storage(StorageError::from(e)))?;
                    Ok(Some(n))
                }
                // Cap tripped → ratio loses; signal passthrough (None).
                Err(_) if sink.capped => Ok(None),
                Err(e) => Err(EngineError::Codec(e)),
            }
        })
        .await
        .map_err(|e| EngineError::Storage(StorageError::Other(format!("encode task: {e}"))))??;
        drop(_permit);
        self.with_metrics(|m| {
            m.delta_encode_duration_seconds
                .observe(encode_start.elapsed().as_secs_f64())
        });
        Ok(match encoded {
            Some(delta_len) => (
                EncodeOutcome::Encoded { delta_len },
                EncodedDelta::Spooled {
                    _ref_spool: ref_spool,
                    delta_spool,
                },
            ),
            None => (EncodeOutcome::OverCap, EncodedDelta::None),
        })
    }

    /// The spool reservation of a storage write of `bytes`: the one the
    /// ingest of the body `carried`, else a new one. The op holds
    /// `held` already, so that one never waits (a holder never waits):
    /// safe under the locks.
    async fn storage_spool<'r>(
        &self,
        carried: Option<&'r crate::deltaglider::spool::SpoolReservation>,
        bucket: &str,
        bytes: u64,
        held: HeldSpool,
    ) -> Result<StorageSpool<'r>, EngineError> {
        if let Some(r) = carried {
            return Ok(StorageSpool::Carried(r));
        }
        Ok(StorageSpool::Own(
            self.reserve_storage_spool(bucket, bytes, false, held)
                .await?,
        ))
    }

    /// Write this PUT's body as the deltaspace baseline.
    async fn write_baseline(
        &self,
        put: &PutObject<'_>,
        xnode: &super::ReferenceLockGuard,
    ) -> Result<FileMetadata, EngineError> {
        let metadata = FileMetadata::new_reference(
            Self::INTERNAL_REFERENCE_NAME.to_string(),
            put.obj_key.full_key(),
            put.sha256.clone(),
            put.md5.clone(),
            put.size,
            put.content_type.clone(),
        );
        let cache_key = self.cache_key(put.bucket, put.deltaspace_id);
        put.lock.begin_commit();
        match put.body {
            PutBody::Buffered(data) => {
                let body = self.small_body(data.clone())?;
                xnode
                    .put_reference(
                        &*self.storage,
                        put.bucket,
                        put.deltaspace_id,
                        &body,
                        &metadata,
                    )
                    .await?;
                self.record_reference(put.bucket, put.size as i64);
                // The cache shares the body's buffer.
                self.cache.put(&cache_key, data.clone(), &put.sha256);
            }
            PutBody::Spooled(body) => {
                // Streamed into place from the spool (no heap-load — M1.4).
                // The body spool makes this op a holder, so the reservation
                // for the storage write's own temp file never waits.
                let reserved = self
                    .storage_spool(put.storage, put.bucket, put.size, HeldSpool::of(body))
                    .await?;
                xnode
                    .put_reference_from_file(
                        &*self.storage,
                        put.bucket,
                        put.deltaspace_id,
                        body.path(),
                        &metadata,
                        SpoolBudget::new(&self.spool, Some(body), reserved.get()),
                    )
                    .await?;
                self.record_reference(put.bucket, put.size as i64);
                // Not pre-cached; the next GET loads it fresh.
                self.cache.invalidate(&cache_key);
            }
        }
        // A kept file of the reference that this one replaces is of no use.
        self.forget_reference_files(put.bucket, put.deltaspace_id);
        // The `reference` decision counts when a delta commits against it.
        Ok(metadata)
    }

    /// Best-effort removal of the baseline this PUT created. Errors are
    /// logged and do not mask the PUT's outcome. Returns whether it went.
    async fn remove_fresh_baseline(
        &self,
        bucket: &str,
        deltaspace_id: &str,
        xnode: &super::ReferenceLockGuard,
    ) -> bool {
        self.cache
            .invalidate(&self.cache_key(bucket, deltaspace_id));
        self.forget_reference_files(bucket, deltaspace_id);
        match xnode
            .delete_reference(&*self.storage, bucket, deltaspace_id)
            .await
        {
            Ok(()) => true,
            Err(e) => {
                warn!("S-P1-2: fresh baseline of {bucket}/{deltaspace_id} not removed: {e}");
                false
            }
        }
    }

    /// Commit the encoded delta: write it (only valid against the reference
    /// we locked), then drop an older passthrough variant of the key.
    /// `delta`: in memory or the encode's spool file, `delta_len` bytes.
    /// `fresh_baseline`: this PUT created the reference the delta uses.
    async fn commit_delta(
        &self,
        put: &PutObject<'_>,
        ref_meta: &FileMetadata,
        delta: crate::storage::PutBody<'_>,
        delta_len: u64,
        fresh_baseline: bool,
        xnode: &super::ReferenceLockGuard,
    ) -> Result<StoreResult, EngineError> {
        let mut metadata = FileMetadata::new_delta(
            put.obj_key.filename.clone(),
            put.sha256.clone(),
            put.md5.clone(),
            put.size,
            "reference.bin".to_string(),
            ref_meta.file_sha256.clone(),
            delta_len,
            put.content_type.clone(),
        );
        metadata.set_user_metadata(put.user_metadata.clone());
        metadata.multipart_etag = put.multipart_etag.clone();
        put.lock.begin_commit();
        xnode
            .put_delta(
                &*self.storage,
                put.bucket,
                put.deltaspace_id,
                &put.obj_key.filename,
                delta,
                &metadata,
            )
            .await?;
        // Committed: count it before the next await. The metrics count only
        // a delta that committed (a failed commit counted its savings).
        self.record_commit(put.lock, put.bucket, put.prior, &metadata);
        self.with_metrics(|m| {
            m.delta_decisions_total.with_label_values(&["delta"]).inc();
            if fresh_baseline {
                m.delta_decisions_total
                    .with_label_values(&["reference"])
                    .inc();
            }
            m.delta_bytes_saved_total
                .inc_by(put.size.saturating_sub(delta_len));
        });
        self.drop_other_form(
            put.lock,
            put.bucket,
            put.deltaspace_id,
            &put.obj_key.filename,
            ObjectVariant::Delta,
            put.prior,
        )
        .await;
        self.metadata_cache
            .insert(put.bucket, put.key, metadata.clone());
        Ok(StoreResult::new(metadata, delta_len))
    }

    /// Write a passthrough object, then drop an older delta variant of the
    /// key. Under the key's write lock (`write.lock`) only, not the
    /// deltaspace lock (P7.4): a passthrough object neither reads nor
    /// writes reference.bin, so the folder's other keys write at the same
    /// time. The key lock is what keeps a delta write of the SAME key out:
    /// without it each could drop the form the other wrote. A delete of a
    /// sibling can prune the folder on the filesystem backend under the
    /// write: the write makes it again (`WriteDir::temp`). A reference
    /// reclaim can delete reference.bin beside the new object: nothing
    /// that the object needs. The delta path calls this under the
    /// deltaspace lock that it holds already, and never takes it here.
    /// `reserved`: the spool the storage write uses, reserved by the caller
    /// before the lock, or under it when the op holds a spool already (a
    /// holder never waits).
    async fn write_passthrough_locked(
        &self,
        write: PassthroughWrite<'_>,
        reserved: Option<&crate::deltaglider::spool::SpoolReservation>,
    ) -> Result<StoreResult, EngineError> {
        let PassthroughWrite {
            lock,
            bucket,
            key,
            deltaspace_id,
            prior,
            metadata,
            source,
        } = write;
        let filename = metadata.original_name.clone();
        lock.begin_commit();
        match source {
            PassthroughSource::Bytes(data) => {
                let body = self.small_body(data.clone())?;
                self.storage
                    .put_passthrough(bucket, deltaspace_id, &filename, body, &metadata)
                    .await?
            }
            PassthroughSource::File { path, held } => {
                self.storage
                    .put_passthrough_file(
                        bucket,
                        deltaspace_id,
                        &filename,
                        path,
                        &metadata,
                        SpoolBudget::new(&self.spool, held, reserved),
                    )
                    .await?
            }
        }
        // Committed: count it before the next await.
        self.record_commit(lock, bucket, prior, &metadata);
        self.drop_other_form(
            lock,
            bucket,
            deltaspace_id,
            &filename,
            ObjectVariant::Passthrough,
            prior,
        )
        .await;
        let size = metadata.file_size;
        self.metadata_cache.insert(bucket, key, metadata.clone());
        Ok(StoreResult::new(metadata, size))
    }

    /// True iff a read reference's DG metadata is missing/corrupt (its S3
    /// `x-amz-meta-dg-*` headers / xattr were stripped — the classic "copied
    /// without --metadata" damage). Both conditions matter: a fully-stripped
    /// reference reads back as a `Passthrough` fallback (fails `is_reference`),
    /// and a partially-stripped one that kept `dg-note=reference` but lost its
    /// SHA reads as a Reference with an empty `file_sha256`. A HEALTHY reference
    /// always carries a non-empty `file_sha256`. NB: a transient backend error
    /// surfaces as `Err` from `get_reference_metadata`, never as this shape —
    /// so this can never mistake a 503/timeout for corruption. A size of `0`
    /// is a missing `dg-file-size` (#187).
    pub(crate) fn reference_metadata_is_corrupt(m: &FileMetadata) -> bool {
        !m.is_reference() || m.file_sha256.is_empty() || m.file_size == 0
    }

    /// Heal a reference whose DG metadata was stripped, RE-STAMPING it (same
    /// bytes, correct headers) so future reads resolve it and content-diff
    /// replication stops re-copying the whole deltaspace every run. Returns the
    /// (possibly re-stamped) reference metadata to encode against.
    ///
    /// Bytes are UNCHANGED — every existing sibling delta was encoded against
    /// these bytes and must still reconstruct (the decode uses the reference
    /// bytes, not its `ref_sha256`). Caller MUST hold the per-deltaspace prefix
    /// lock. `original_name` is pinned to `INTERNAL_REFERENCE_NAME`.
    async fn heal_reference_if_corrupt(
        &self,
        bucket: &str,
        deltaspace_id: &str,
        ref_meta: FileMetadata,
        // The store that heals: its body spool is held, its commit flag is set.
        put: &PutObject<'_>,
        xnode: &super::ReferenceLockGuard,
    ) -> Result<FileMetadata, EngineError> {
        if !Self::reference_metadata_is_corrupt(&ref_meta) {
            return Ok(ref_meta); // healthy — zero extra I/O
        }
        warn!(
            "Reference {}/{} has stripped DG metadata — re-stamping (bytes unchanged) \
             so replication stops re-copying this deltaspace",
            bucket, deltaspace_id
        );
        let plan = self
            .restamp_prepare(bucket, deltaspace_id, &ref_meta, put.body.held())
            .await?;
        put.lock.begin_commit();
        // counter: unchanged (the same bytes under repaired metadata).
        xnode
            .put_reference_from_file(
                &*self.storage,
                bucket,
                deltaspace_id,
                plan.spool.path(),
                &plan.healed,
                SpoolBudget::new(&self.spool, Some(&plan.spool), plan.reserved.as_ref()),
            )
            .await?;
        self.cache
            .invalidate(&self.cache_key(bucket, deltaspace_id));
        self.forget_reference_files(bucket, deltaspace_id);
        Ok(plan.healed)
    }

    /// Read a reference and hash it: the bytes to re-stamp and the metadata
    /// to stamp them with. It writes nothing.
    async fn restamp_prepare(
        &self,
        bucket: &str,
        deltaspace_id: &str,
        ref_meta: &FileMetadata,
        held: Option<&crate::deltaglider::spool::Spool>,
    ) -> Result<Box<Restamp>, EngineError> {
        // A backend body ends at its rate rule (`body_stream`, `StallPolicy::for_transfer`): the
        // request's total clock waits.
        let _total_clock = crate::request_deadline::pause();
        // The size from the read itself: a broken reference may record none.
        let source = self
            .storage
            .open_reference_source(bucket, deltaspace_id)
            .await?;
        let admission =
            self.admit_new_spool_write(held.map_or(HeldSpool::NOTHING, HeldSpool::of))?;
        let spool = self
            .spool_acquire_beside(admission, held, source.size.max(1))
            .await?;
        // What the heal holds is its spool and the body of the client store that it runs
        // under; the ciphertext file must fit beside both, decided BEFORE the download.
        let held_all = held
            .map_or(HeldSpool::NOTHING, HeldSpool::of)
            .plus(HeldSpool::of(&spool));
        self.storage_spool_fits(bucket, source.size, false, held_all)
            .await?;
        source.write_to(spool.path()).await?;
        let (sha256, md5, size) = Self::hash_spool_file(spool.path()).await?;
        let healed = FileMetadata::new_reference(
            Self::INTERNAL_REFERENCE_NAME.to_string(),
            // source_name is cosmetic (display/label only; not used by decode,
            // verify, or replication compare). A stable placeholder that equals
            // the read-side default keeps re-reads idempotent.
            Self::INTERNAL_REFERENCE_NAME.to_string(),
            sha256,
            md5,
            size,
            ref_meta.content_type.clone(),
        );
        // The heal holds its spool, so this reservation never waits.
        let reserved = self
            .reserve_storage_spool(bucket, size, false, held_all)
            .await?;
        Ok(Box::new(Restamp {
            spool,
            healed,
            reserved,
        }))
    }

    /// The metadata heal job's step for one deltaspace: re-stamp a reference
    /// whose type, SHA-256 or size is missing, from its own bytes. The bytes
    /// are read, held in a spool file and hashed BEFORE the deltaspace
    /// locks; under them, the write lands only while the reference is still
    /// the version that was read. A reference whose bytes do not match its
    /// recorded SHA-256 stays as it is (its deltas may not decode against it).
    pub async fn heal_reference_metadata(
        &self,
        admitted: &crate::maintenance::gate::Admitted,
        bucket: &str,
        deltaspace_id: &str,
    ) -> Result<ReferenceHeal, EngineError> {
        admitted.check(bucket, crate::maintenance::gate::WriteKind::FreesSpace);
        let held = match self.restamp_hold(bucket, deltaspace_id).await? {
            Ok(held) => held,
            Err(outcome) => return Ok(outcome),
        };
        super::rewrite::after_hold(deltaspace_id).await;
        // From the first lock on, nothing waits for a budget.
        crate::deltaglider::spool::commit_scope(async {
            let _lock = self.acquire_prefix_lock(bucket, deltaspace_id).await;
            let xnode = self.acquire_reference_lock(bucket, deltaspace_id).await?;
            let read = match xnode.observed_reference() {
                Some(observed) => observed,
                None => {
                    self.reference_metadata_if_present(bucket, deltaspace_id)
                        .await?
                }
            };
            let Some(read) = read else {
                return Ok(ReferenceHeal::Absent);
            };
            if !Self::reference_metadata_is_corrupt(&read) {
                return Ok(ReferenceHeal::Healthy);
            }
            if !same_reference_version(&held.head, &read) {
                return Ok(ReferenceHeal::Changed);
            }
            // The job awaits this write to its end under its own locks and no
            // client waits on it: it has no store to cut.
            // counter: unchanged (the same bytes under repaired metadata).
            xnode
                .put_reference_from_file(
                    &*self.storage,
                    bucket,
                    deltaspace_id,
                    held.file.path(),
                    &held.healed,
                    SpoolBudget::new(&self.spool, None, Some(&held.reservation)),
                )
                .await?;
            self.cache
                .invalidate(&self.cache_key(bucket, deltaspace_id));
            self.forget_reference_files(bucket, deltaspace_id);
            Ok(ReferenceHeal::Healed(Box::new(held.healed)))
        })
        .await
    }

    /// With no lock held: read a corrupt reference into a spool file of one
    /// reservation (its write's temp file included) and hash it. A busy
    /// spool is tried again after a short sleep, the source closed in
    /// between; then `Overloaded`. `Err(outcome)`: nothing to write.
    async fn restamp_hold(
        &self,
        bucket: &str,
        deltaspace_id: &str,
    ) -> Result<Result<HeldRestamp, ReferenceHeal>, EngineError> {
        let mut backoff = crate::deltaglider::held::Backoff::new();
        loop {
            // A HEAD filters the healthy ones (no GET of their bytes).
            match self
                .reference_metadata_if_present(bucket, deltaspace_id)
                .await?
            {
                None => return Ok(Err(ReferenceHeal::Absent)),
                Some(m) if !Self::reference_metadata_is_corrupt(&m) => {
                    return Ok(Err(ReferenceHeal::Healthy))
                }
                Some(_) => {}
            }
            // One read decides: its metadata, its size and its bytes are one version.
            let source = match self
                .storage
                .open_reference_source(bucket, deltaspace_id)
                .await
            {
                Ok(source) => source,
                Err(StorageError::NotFound(_)) => return Ok(Err(ReferenceHeal::Absent)),
                Err(e) => return Err(e.into()),
            };
            let head = source.metadata.clone();
            if !Self::reference_metadata_is_corrupt(&head) {
                return Ok(Err(ReferenceHeal::Healthy));
            }
            let object = crate::deltaglider::ingest::Destination::Object;
            let extra = self.storage_spool_extra(bucket, object, source.size).await;
            let plan = source.size.max(1) + extra;
            crate::deltaglider::held::plan_fits(
                plan,
                self.spool.max_bytes(),
                self.spool.backend_share_bytes(),
            )
            .map_err(|why| {
                EngineError::SpoolTooSmall(format!(
                    "reference {bucket}/{deltaspace_id} cannot be healed: {why}"
                ))
            })?;
            let admission = self.admit_new_spool_write(HeldSpool::NOTHING)?;
            let reserved = self
                .reserve_ingest_spool(plan, admission, super::resources::SpoolWait::Now)
                .await;
            let reservation = match reserved {
                Ok(r) => r,
                Err(_) => {
                    drop(source);
                    if backoff.wait().await {
                        continue;
                    }
                    return Err(EngineError::Overloaded(
                        crate::deltaglider::held::BUDGET_BUSY.into(),
                    ));
                }
            };
            let file = reservation.file().map_err(StorageError::Io)?;
            // A backend body ends at its rate rule: the request's total clock waits.
            let _total_clock = crate::request_deadline::pause();
            source.write_to(file.path()).await?;
            let (sha256, md5, size) = Self::hash_spool_file(file.path()).await?;
            if !head.file_sha256.is_empty() && head.file_sha256 != sha256 {
                return Ok(Err(ReferenceHeal::Mismatch {
                    recorded: head.file_sha256.clone(),
                    actual: sha256,
                }));
            }
            let healed = FileMetadata::new_reference(
                Self::INTERNAL_REFERENCE_NAME.to_string(),
                Self::INTERNAL_REFERENCE_NAME.to_string(),
                sha256,
                md5,
                size,
                head.content_type.clone(),
            );
            return Ok(Ok(HeldRestamp {
                reservation,
                file,
                healed,
                head,
            }));
        }
    }

    /// Stream-hash a spool file → (sha256_hex, md5_hex, byte_len). Bounded
    /// memory (256KiB chunks). Shared by the store hash path and the reference
    /// heal.
    pub(super) async fn hash_spool_file(path: &Path) -> Result<(String, String, u64), EngineError> {
        #[cfg(test)]
        SPOOL_HASH_READS.with(|n| n.set(n.get() + 1));
        let path = path.to_path_buf();
        tokio::task::spawn_blocking(move || -> std::io::Result<(String, String, u64)> {
            let mut hasher = crate::deltaglider::ingest::BodyHasher::new(None);
            let observed =
                crate::deltaglider::spool::for_each_chunk_blocking(&path, |c| hasher.update(c))?;
            let (sha256, md5) = hasher.finish().into_parts();
            Ok((sha256, md5, observed))
        })
        .await
        .map_err(|e| EngineError::Storage(StorageError::Other(format!("hash task: {e}"))))?
        .map_err(|e| EngineError::Storage(StorageError::from(e)))
    }

    /// Whether `key`'s file type is one that `bucket` tries to store as a delta.
    pub fn is_delta_eligible(&self, bucket: &str, key: &str) -> bool {
        self.bucket_policies.is_delta_eligible(bucket, key)
    }

    /// Guard a PASSTHROUGH store against the passthrough ceiling (64 GiB
    /// default), NOT the much smaller delta `max_object_size`. Every
    /// passthrough sink shares this — a new one that forgets the check would
    /// let an object past the wrong limit. (The delta path uses its own
    /// strategy-aware ceiling in `store_spooled_delta`; don't route it here.)
    pub(super) fn ensure_within_passthrough_ceiling(
        &self,
        total_size: u64,
    ) -> Result<(), EngineError> {
        if total_size > self.max_passthrough_object_size {
            return Err(EngineError::TooLarge {
                size: total_size,
                max: self.max_passthrough_object_size,
                limit: crate::config::limits::SizeLimit::MaxPassthroughObjectSize,
            });
        }
        Ok(())
    }

    /// Store a passthrough object from the relay part files of a multipart
    /// upload, without joining them into one file.
    #[instrument(skip(self, lock, parts, user_metadata, multipart_etag))]
    #[allow(clippy::too_many_arguments)]
    pub async fn store_passthrough_relayed_parts_with_multipart_etag(
        &self,
        lock: &ObjectWriteGuard,
        bucket: &str,
        key: &str,
        parts: &[RelayPart],
        total_size: u64,
        content_type: Option<String>,
        user_metadata: HashMap<String, String>,
        multipart_etag: String,
    ) -> Result<StoreResult, EngineError> {
        let prior = self.prior_for_counter(bucket, key).await;
        let result = self
            .store_passthrough_relayed_parts_inner(
                lock,
                bucket,
                key,
                parts,
                total_size,
                content_type,
                user_metadata,
                multipart_etag,
                &prior,
                PassthroughReason::MultipartOverDeltaCap,
            )
            .await?;
        Ok(result.with_accounting(prior.replaced(), 0))
    }

    /// Store a multipart upload that tries a delta, WITHOUT holding the
    /// object in RAM. The relay parts join into ONE spool file (a 1 MiB
    /// buffer, so memory does not grow with the object), and the streaming
    /// delta store runs on that file, as it does for a large PutObject.
    /// Spool use peaks at twice the object: the relay parts and the joined
    /// file. The join hashes the object, so the delta store does not read
    /// the joined file again for its hashes.
    ///
    /// The delta is optional work. When other requests use the spool budget
    /// (the relay parts are this upload's own share, so it never waits for
    /// that), or the budget cannot hold the joined file beside the parts,
    /// the object is stored whole from its parts with the reason
    /// `delta-unavailable`.
    #[instrument(skip(self, lock, parts, user_metadata, multipart_etag))]
    #[allow(clippy::too_many_arguments)]
    pub async fn store_relayed_parts_delta_with_multipart_etag(
        &self,
        lock: &ObjectWriteGuard,
        bucket: &str,
        key: &str,
        parts: &[RelayPart],
        total_size: u64,
        content_type: Option<String>,
        user_metadata: HashMap<String, String>,
        multipart_etag: String,
    ) -> Result<StoreResult, EngineError> {
        // Completion decided this before the call; the config can change
        // between the decision and now, and a write that tries no delta must
        // not reach the delta pipeline.
        if !self.write_tries_delta(bucket, key, &user_metadata, total_size) {
            return self
                .store_passthrough_relayed_parts_with_multipart_etag(
                    lock,
                    bucket,
                    key,
                    parts,
                    total_size,
                    content_type,
                    user_metadata,
                    multipart_etag,
                )
                .await;
        }
        let parts_mib = crate::deltaglider::spool::mib_ceil(total_size);
        let held = HeldSpool::of_relay_parts(parts.iter().map(|p| p.size));
        let acquired = match self.admit_new_spool_write(held) {
            Ok(admission) => self.spool_acquire_beside_mib(admission, total_size).await,
            Err(e) => Err(e),
        };
        let joined = match acquired {
            // The reservation is clamped to what the budget holds beside the
            // parts: never write a joined file larger than it.
            Ok(joined) if joined.reserved_mib() >= parts_mib => Some(joined),
            Ok(_) => {
                debug!("The spool cannot hold a joined {bucket}/{key} beside its parts; storing it whole");
                None
            }
            Err(EngineError::Overloaded(why)) => {
                debug!("No spool for a delta of {bucket}/{key} ({why}); storing it whole");
                None
            }
            Err(e) => return Err(e),
        };
        let Some(joined) = joined else {
            let prior = self.prior_for_counter(bucket, key).await;
            let result = self
                .store_passthrough_relayed_parts_inner(
                    lock,
                    bucket,
                    key,
                    parts,
                    total_size,
                    content_type,
                    user_metadata,
                    multipart_etag,
                    &prior,
                    PassthroughReason::DeltaUnavailable,
                )
                .await?;
            return Ok(result.with_accounting(prior.replaced(), 0));
        };
        let hashes = Self::join_parts_into(joined.path(), parts, total_size).await?;
        self.store_spooled_delta(
            lock,
            bucket,
            key,
            &joined,
            total_size,
            content_type,
            user_metadata,
            Some(multipart_etag),
            Some(hashes),
        )
        .await
    }

    /// Append `parts`, in order, to the file at `out` (see
    /// [`read_relay_parts`]); the object's hashes.
    async fn join_parts_into(
        out: &Path,
        parts: &[RelayPart],
        expected: u64,
    ) -> Result<BodyHashes, EngineError> {
        let mut sink = tokio::fs::OpenOptions::new()
            .write(true)
            .open(out)
            .await
            .map_err(|e| EngineError::Storage(StorageError::from(e)))?;
        read_relay_parts(parts, expected, Some(&mut sink)).await
    }

    /// Body of [`Self::store_passthrough_relayed_parts_with_multipart_etag`]; its commit records the counter.
    #[allow(clippy::too_many_arguments)]
    async fn store_passthrough_relayed_parts_inner(
        &self,
        lock: &ObjectWriteGuard,
        bucket: &str,
        key: &str,
        parts: &[RelayPart],
        total_size: u64,
        content_type: Option<String>,
        user_metadata: HashMap<String, String>,
        multipart_etag: String,
        prior: &CounterPrior,
        fallback_reason: PassthroughReason,
    ) -> Result<StoreResult, EngineError> {
        self.ensure_within_passthrough_ceiling(total_size)?;

        self.metadata_cache.invalidate(bucket, key);
        let (obj_key, deltaspace_id) = self.validated_key_ingest(lock, bucket, key)?;

        let (sha256, md5) = read_relay_parts(parts, total_size, None)
            .await?
            .into_parts();
        // The relay parts hold spool budget (the multipart store reserves it
        // per part), so this op is a holder and never waits.
        let reserved = self
            .reserve_storage_spool(
                bucket,
                total_size,
                true,
                HeldSpool::of_relay_parts(parts.iter().map(|p| p.size)),
            )
            .await?;
        // The key's write lock only (P7.4): see `write_passthrough_locked`.
        let reason =
            self.parts_passthrough_reason(bucket, key, &user_metadata, total_size, fallback_reason);
        let mut metadata = FileMetadata::new_passthrough(
            obj_key.filename.clone(),
            sha256,
            md5,
            total_size,
            content_type,
        )
        .with_passthrough_reason(reason);
        metadata.set_user_metadata(user_metadata);
        metadata.multipart_etag = Some(multipart_etag);

        let paths: Vec<PathBuf> = parts.iter().map(|p| p.path.clone()).collect();
        lock.begin_commit();
        self.storage
            .put_passthrough_parts(
                bucket,
                &deltaspace_id,
                &obj_key.filename,
                &paths,
                &metadata,
                SpoolBudget::new(&self.spool, None, reserved.as_ref()),
            )
            .await?;
        // Committed: count it before the next await.
        self.record_commit(lock, bucket, prior, &metadata);
        self.drop_other_form(
            lock,
            bucket,
            &deltaspace_id,
            &obj_key.filename,
            ObjectVariant::Passthrough,
            prior,
        )
        .await;

        let result = StoreResult::new(metadata, total_size);
        self.metadata_cache
            .insert(bucket, key, result.metadata.clone());
        Ok(result)
    }

    /// The passthrough store of a spooled body that
    /// [`Self::store_spooled_delta_inner`] declined to delta (`reason`);
    /// its commit records the counter.
    #[allow(clippy::too_many_arguments)]
    async fn store_passthrough_file_inner(
        &self,
        lock: &ObjectWriteGuard,
        bucket: &str,
        key: &str,
        // The body spool this op holds, hashed and size-checked already.
        held: HashedSpool<'_>,
        total_size: u64,
        content_type: Option<String>,
        user_metadata: HashMap<String, String>,
        multipart_etag: Option<String>,
        prior: &CounterPrior,
        reason: PassthroughReason,
    ) -> Result<StoreResult, EngineError> {
        self.ensure_within_passthrough_ceiling(total_size)?;

        self.metadata_cache.invalidate(bucket, key);
        let (obj_key, deltaspace_id) = self.validated_key_ingest(lock, bucket, key)?;

        // storage-9: the streaming PUT hashed its body already.
        let (sha256, md5) = (held.sha256.to_string(), held.md5.to_string());
        let source_path = held.spool.path();
        let reserved = self
            .storage_spool(held.storage, bucket, total_size, HeldSpool::of(held.spool))
            .await?;
        // The key's write lock only (P7.4): see `write_passthrough_locked`.
        let write = PassthroughWrite {
            lock,
            bucket,
            key,
            deltaspace_id: &deltaspace_id,
            prior,
            metadata: passthrough_metadata(
                &obj_key.filename,
                sha256,
                md5,
                total_size,
                content_type,
                user_metadata,
                multipart_etag,
                reason,
            ),
            source: PassthroughSource::File {
                path: source_path,
                held: Some(held.spool),
            },
        };
        self.write_passthrough_locked(write, reserved.get()).await
    }

    /// Begin a streaming passthrough multipart upload (Phase B). Gated on
    /// `max_passthrough_object_size`. The caller holds the key's write lock
    /// (`lock`) until it finishes or aborts; like every passthrough write,
    /// the upload takes no deltaspace lock. The caller drives parts via
    /// [`Self::upload_passthrough_part`] then finalizes with
    /// [`Self::finish_passthrough_multipart`].
    ///
    /// The upload comes with its [`MpuAbortGuard`]: armed until the caller
    /// disarms it after Complete returned `Ok`. A future that is dropped
    /// on the way (a timeout, a kill) aborts the upload through the guard.
    pub async fn begin_passthrough_multipart(
        self: &Arc<Self>,
        lock: &ObjectWriteGuard,
        bucket: &str,
        key: &str,
        facts: MultipartObjectFacts,
    ) -> Result<(Arc<PassthroughMultipartHandle>, MpuAbortGuard), EngineError>
    where
        S: 'static,
    {
        let total_size = facts.total_size;
        self.ensure_within_passthrough_ceiling(total_size)?;

        self.metadata_cache.invalidate(bucket, key);
        let (obj_key, deltaspace_id) = self.validated_key_ingest(lock, bucket, key)?;

        // The FINAL metadata, hashes included: a native S3 backend stores
        // object metadata only at create time (its complete takes none), so
        // empty hashes here made every reader fall back to a foreign-object
        // HEAD (no Content-Type, no user metadata, the `<md5>-N` ETag).
        let reason = self.parts_passthrough_reason(
            bucket,
            key,
            &facts.user_metadata,
            total_size,
            PassthroughReason::MultipartOverDeltaCap,
        );
        let mut metadata = FileMetadata::new_passthrough(
            obj_key.filename.clone(),
            facts.sha256,
            facts.md5,
            total_size,
            facts.content_type,
        )
        .with_passthrough_reason(reason);
        metadata.set_user_metadata(facts.user_metadata);
        metadata.multipart_etag = facts.multipart_etag;

        let upload = self
            .storage
            .create_multipart_upload(bucket, &deltaspace_id, &obj_key.filename, &metadata)
            .await?;

        let handle = Arc::new(PassthroughMultipartHandle {
            bucket: bucket.to_string(),
            key: key.to_string(),
            deltaspace_id,
            filename: obj_key.filename,
            total_size,
            metadata,
            upload,
        });
        let guard = {
            let engine = Arc::clone(self);
            let handle = Arc::clone(&handle);
            MpuAbortGuard::new(move || {
                let (engine, handle) = (Arc::clone(&engine), Arc::clone(&handle));
                async move {
                    engine.abort_passthrough_multipart_ref(&handle).await;
                }
            })
        };
        Ok((handle, guard))
    }

    /// Upload one part of an in-progress passthrough multipart upload.
    /// IMMUTABLE in the handle so the caller can drive parts CONCURRENTLY.
    /// Returns the [`UploadedPart`] receipt (the caller collects + sorts
    /// them). Memory stays O(in-flight parts) — the bytes are owned by the
    /// caller's bounded `buffer_unordered` and dropped after this returns.
    pub async fn upload_passthrough_part(
        &self,
        handle: &PassthroughMultipartHandle,
        part_number: i32,
        data: Bytes,
    ) -> Result<UploadedPart, EngineError> {
        let part = self
            .storage
            .upload_part(
                &handle.upload,
                &handle.deltaspace_id,
                &handle.filename,
                part_number,
                data,
            )
            .await?;
        Ok(part)
    }

    /// Finalize a passthrough multipart upload: complete on the backend
    /// (a buffering backend writes the handle's metadata now), and clean the
    /// old delta variant. `parts` and `assembled` must be in part-number
    /// order; `assembled` is empty for native backends. A failed Complete
    /// does not abort here: the caller's [`MpuAbortGuard`] does, and the
    /// same guard covers a drop during the Complete request.
    pub async fn finish_passthrough_multipart(
        &self,
        _ticket: &crate::transfer::CommitTicket,
        lock: &ObjectWriteGuard,
        handle: &PassthroughMultipartHandle,
        mut parts: Vec<UploadedPart>,
        assembled: Vec<Bytes>,
    ) -> Result<StoreResult, EngineError> {
        // `parts` must be part-number-ordered for the multipart complete;
        // `assembled` (buffering backends only) is already caller-ordered.
        parts.sort_by_key(|p| p.part_number);

        // Overwrite-net accounting for the usage counter (see store_inner). The
        // caller holds the key's write lock, so this is race-safe.
        let prior = self.prior_for_counter(&handle.bucket, &handle.key).await;

        let metadata = handle.metadata.clone();

        if let Err(e) = self
            .storage
            .complete_multipart_upload(
                &handle.upload,
                &handle.deltaspace_id,
                &handle.filename,
                &parts,
                &assembled,
                &metadata,
            )
            .await
        {
            return Err(e.into());
        }
        // Committed: count it before the next await.
        self.record_commit(lock, &handle.bucket, &prior, &metadata);
        self.drop_other_form(
            lock,
            &handle.bucket,
            &handle.deltaspace_id,
            &handle.filename,
            ObjectVariant::Passthrough,
            &prior,
        )
        .await;

        // Streaming multipart (large replication/lifecycle copies). Every
        // store entry point records exactly once, at its commit;
        // `counter_tests` pins the accounting against the buffered `store()`
        // oracle.
        let result =
            StoreResult::new(metadata, handle.total_size).with_accounting(prior.replaced(), 0);
        self.metadata_cache
            .insert(&handle.bucket, &handle.key, result.metadata.clone());
        Ok(result)
    }

    /// Abort an in-progress passthrough multipart upload (best-effort)
    /// WITHOUT consuming the handle — callers holding it behind an Arc can
    /// abort at any strong count.
    pub async fn abort_passthrough_multipart_ref(&self, handle: &PassthroughMultipartHandle) {
        if let Err(e) = self
            .storage
            .abort_multipart_upload(&handle.upload, &handle.deltaspace_id, &handle.filename)
            .await
        {
            warn!(
                "Failed to abort multipart upload {}/{}: {}",
                handle.bucket, handle.key, e
            );
        }
    }

    /// After a write of `written`, drop the other stored form of `filename`
    /// (`k` after a delta write, `k.delta` after a passthrough write): an
    /// overwrite of the other kind leaves it stale, and a later read could
    /// resolve it (H33). Best effort: a failure is logged.
    ///
    /// No request when `prior` says the key did not hold the other form:
    /// the read before the write found it absent
    /// ([`CounterPrior::may_hold`]). Each write sent this DELETE for a form
    /// that read had just found absent (a same-form overwrite too). No
    /// read, a failed one, or one taken before the object write lock
    /// ([`CounterPrior::ReadAhead`]) still sends it. A form that a writer
    /// without this process's object write lock (a peer instance) adds
    /// after that read stays beside the new object; a read resolves the
    /// newer of the two, and the key's next write or delete drops the
    /// older one (`a_form_a_peer_adds_after_the_read_is_dropped_by_the_next_write`).
    ///
    /// THE way an engine write drops the other form (source guard
    /// `writes_drop_the_other_form_through_one_helper`).
    ///
    /// `lock`: the write lock of the key. Without it, a passthrough write
    /// and a delta write of one key could each drop the form that the
    /// other just wrote: both answer 200 and the object is gone.
    pub(super) async fn drop_other_form(
        &self,
        lock: &ObjectWriteGuard,
        bucket: &str,
        deltaspace_id: &str,
        filename: &str,
        written: ObjectVariant,
        prior: &CounterPrior,
    ) {
        if let Err(e) = lock.covers(bucket, deltaspace_id, filename) {
            // Every caller checked its guard at its entry: unreachable.
            warn!("the other form of {bucket}/{deltaspace_id}/{filename} stays: {e}");
            return;
        }
        let other_form = match written {
            ObjectVariant::Delta => ObjectVariant::Passthrough,
            ObjectVariant::Passthrough => ObjectVariant::Delta,
        };
        if !prior.may_hold(other_form) {
            return;
        }
        let (other, result) = match written {
            ObjectVariant::Delta => (
                "passthrough",
                self.delete_passthrough_idempotent(bucket, deltaspace_id, filename)
                    .await,
            ),
            ObjectVariant::Passthrough => (
                "delta",
                self.delete_delta_idempotent(bucket, deltaspace_id, filename)
                    .await,
            ),
        };
        if let Err(e) = result {
            warn!("Failed to clean up the old {other} form of {bucket}/{deltaspace_id}/{filename} after a write: {e}");
        }
    }

    /// Delete a storage object, ignoring NotFound errors (idempotent delete).
    /// Swallow NotFound errors from a storage delete — the object is already gone.
    fn delete_ignoring_not_found(result: Result<(), StorageError>) -> Result<(), EngineError> {
        match result {
            Ok(()) | Err(StorageError::NotFound(_)) => Ok(()),
            Err(other) => Err(other.into()),
        }
    }

    /// Delete a delta file, ignoring NotFound (idempotent).
    async fn delete_delta_idempotent(
        &self,
        bucket: &str,
        deltaspace_id: &str,
        filename: &str,
    ) -> Result<(), EngineError> {
        Self::delete_ignoring_not_found(
            self.storage
                .delete_delta(bucket, deltaspace_id, filename)
                .await,
        )
    }

    /// Delete a passthrough file, ignoring NotFound (idempotent).
    pub(crate) async fn delete_passthrough_idempotent(
        &self,
        bucket: &str,
        deltaspace_id: &str,
        filename: &str,
    ) -> Result<(), EngineError> {
        Self::delete_ignoring_not_found(
            self.storage
                .delete_passthrough(bucket, deltaspace_id, filename)
                .await,
        )
    }
}

/// Usage-counter accounting across every public store entry point. The
/// buffered `store()` path is the oracle: any other path that stores the same
/// bytes under the same keys must leave the counter in the same state.
#[cfg(test)]
mod counter_tests {
    use super::*;
    use crate::census::{Census, CensusRow};
    use crate::config::Config;
    use crate::storage::FilesystemBackend;

    pub(super) const BUCKET: &str = "counter-bkt";

    pub(super) struct Harness {
        _tmp: tempfile::TempDir,
        usage: Arc<Census>,
        pub(super) engine: DeltaGliderEngine<FilesystemBackend>,
    }

    pub(super) async fn harness() -> Harness {
        let tmp = tempfile::tempdir().unwrap();
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .unwrap();
        backend.create_bucket(BUCKET).await.unwrap();
        let usage = Arc::new(Census::in_memory().unwrap());
        let engine =
            DeltaGliderEngine::new_with_backend(Arc::new(backend), &Config::default(), None)
                .with_census(Some(usage.clone()));
        Harness {
            _tmp: tmp,
            usage,
            engine,
        }
    }

    fn row(h: &Harness) -> (u64, u64, u64) {
        h.usage.flush_pending();
        let r: CensusRow = h.usage.read(BUCKET).unwrap().unwrap_or(CensusRow {
            object_count: 0,
            logical_bytes: 0,
            stored_bytes: 0,
            last_scan_at: None,
        });
        (r.object_count, r.logical_bytes, r.stored_bytes)
    }

    /// Two versions of a delta-eligible artifact: v2 is v1 with a small edit.
    pub(super) fn versions() -> (Vec<u8>, Vec<u8>) {
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        let v1: Vec<u8> = (0..200_000)
            .map(|_| {
                x ^= x >> 12;
                x ^= x << 25;
                x ^= x >> 27;
                (x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 56) as u8
            })
            .collect();
        let mut v2 = v1.clone();
        v2[100_000..100_100].fill(0xAB);
        (v1, v2)
    }

    async fn buffered(h: &Harness, key: &str, data: &[u8]) {
        h.engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                BUCKET,
                key,
                data,
                None,
                HashMap::new(),
            )
            .await
            .unwrap();
    }

    async fn spooled(h: &Harness, key: &str, data: &[u8]) {
        let spool = h
            .engine
            .spool_acquire_ungated(data.len() as u64)
            .await
            .unwrap();
        tokio::fs::write(spool.path(), data).await.unwrap();
        h.engine
            .store_spooled_delta(
                &h.engine
                    .lock_object_write(
                        crate::maintenance::gate::Admitted::for_test(),
                        BUCKET,
                        key,
                        crate::types::WriteOrigin::Client,
                    )
                    .await,
                BUCKET,
                key,
                &spool,
                data.len() as u64,
                None,
                HashMap::new(),
                None,
                None,
            )
            .await
            .unwrap();
    }

    async fn relayed(h: &Harness, key: &str, data: &[u8]) {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = data.split_at(data.len() / 2);
        let paths = [dir.path().join("p1"), dir.path().join("p2")];
        tokio::fs::write(&paths[0], a).await.unwrap();
        tokio::fs::write(&paths[1], b).await.unwrap();
        let parts: Vec<RelayPart> = paths.iter().map(|p| RelayPart::of_file(p)).collect();
        h.engine
            .store_passthrough_relayed_parts_with_multipart_etag(
                &h.engine
                    .lock_object_write(
                        crate::maintenance::gate::Admitted::for_test(),
                        BUCKET,
                        key,
                        crate::types::WriteOrigin::Client,
                    )
                    .await,
                BUCKET,
                key,
                &parts,
                data.len() as u64,
                None,
                HashMap::new(),
                "\"0123456789abcdef0123456789abcdef-2\"".to_string(),
            )
            .await
            .unwrap();
    }

    /// Streaming delta PUTs: a fresh baseline, a sibling delta, then an
    /// overwrite. Pre-fix the delta-win branch never recorded (count 0).
    #[tokio::test]
    async fn spooled_delta_matches_buffered() {
        let (v1, v2) = versions();
        let (oracle, h) = (harness().await, harness().await);
        for (key, data) in [("rel/a.zip", &v1), ("rel/b.zip", &v2), ("rel/b.zip", &v1)] {
            buffered(&oracle, key, data).await;
            spooled(&h, key, data).await;
        }
        assert_eq!(row(&oracle).0, 2, "oracle: two keys");
        assert_eq!(row(&h), row(&oracle));
    }

    /// Streaming PUT of a non-delta-eligible key, then an overwrite. Pre-fix
    /// the overwrite counted a second object.
    #[tokio::test]
    async fn spooled_passthrough_overwrite_matches_buffered() {
        let (v1, v2) = versions();
        let (oracle, h) = (harness().await, harness().await);
        for data in [&v1, &v2] {
            buffered(&oracle, "img/a.jpg", data).await;
            spooled(&h, "img/a.jpg", data).await;
        }
        assert_eq!(row(&oracle).0, 1);
        assert_eq!(row(&h), row(&oracle));
    }

    /// The multipart passthrough sink must net an overwrite to +0 objects.
    #[tokio::test]
    async fn multipart_sinks_overwrite_counts_one_object() {
        let (v1, v2) = versions();
        let h = harness().await;
        for data in [&v1, &v2] {
            relayed(&h, "img/a.jpg", data).await;
        }
        let (count, logical, _) = row(&h);
        assert_eq!(count, 1, "overwrite must not add an object");
        assert_eq!(logical, v2.len() as u64, "logical bytes of v2 only");
    }
}

/// N1: `dg-no-delta: true` user metadata (`x-amz-meta-dg-no-delta` from an S3 client) stores a delta-eligible
/// object passthrough, and the hint itself is not stored.
#[cfg(test)]
mod no_delta_hint_tests {
    use super::counter_tests::{harness, versions, BUCKET};
    use super::*;

    fn with_hint() -> HashMap<String, String> {
        HashMap::from([
            ("dg-no-delta".to_string(), "true".to_string()),
            ("owner".to_string(), "ci".to_string()),
        ])
    }

    #[tokio::test]
    async fn the_hint_stores_passthrough_and_is_not_persisted() {
        let (v1, v2) = versions();
        let h = harness().await;
        // Control: without the hint, v2 is a delta against v1.
        h.engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                BUCKET,
                "ctl/v1.zip",
                &v1,
                None,
                HashMap::new(),
            )
            .await
            .unwrap();
        let ctl = h
            .engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                BUCKET,
                "ctl/v2.zip",
                &v2,
                None,
                HashMap::new(),
            )
            .await
            .unwrap();
        assert!(ctl.metadata.is_delta(), "control must delta-encode");

        for (key, data) in [("rel/v1.zip", &v1), ("rel/v2.zip", &v2)] {
            let r = h
                .engine
                .store(
                    crate::maintenance::gate::Admitted::for_test(),
                    BUCKET,
                    key,
                    data,
                    None,
                    with_hint(),
                )
                .await
                .unwrap();
            assert!(
                matches!(r.metadata.storage_info, StorageInfo::Passthrough),
                "{key}: buffered PUT with the hint must be passthrough"
            );
        }
        let spool = h
            .engine
            .spool_acquire_ungated(v2.len() as u64)
            .await
            .unwrap();
        tokio::fs::write(spool.path(), &v2).await.unwrap();
        let r = h
            .engine
            .store_spooled_delta(
                &h.engine
                    .lock_object_write(
                        crate::maintenance::gate::Admitted::for_test(),
                        BUCKET,
                        "rel/v3.zip",
                        crate::types::WriteOrigin::Client,
                    )
                    .await,
                BUCKET,
                "rel/v3.zip",
                &spool,
                v2.len() as u64,
                None,
                with_hint(),
                None,
                None,
            )
            .await
            .unwrap();
        assert!(
            matches!(r.metadata.storage_info, StorageInfo::Passthrough),
            "spooled PUT with the hint must be passthrough"
        );
        assert!(
            !h.engine.storage.has_reference(BUCKET, "rel").await.unwrap(),
            "the hint must not seed a baseline"
        );
        for key in ["rel/v1.zip", "rel/v2.zip", "rel/v3.zip"] {
            h.engine.metadata_cache.invalidate(BUCKET, key);
            let meta = h.engine.head(BUCKET, key).await.unwrap();
            assert_eq!(
                meta.user_metadata,
                HashMap::from([("owner".to_string(), "ci".to_string())]),
                "{key}: the hint is an instruction, not stored metadata"
            );
        }
    }
}

/// D8: the buffered encode must not trust a cached reference that no longer
/// matches the stored one (a peer node reseeded the deltaspace).
#[cfg(test)]
mod stale_reference_cache_tests {
    use super::*;
    use crate::config::Config;
    use crate::storage::FilesystemBackend;
    use crate::storage::StorageBackendExt;

    fn noise(seed: u64, n: usize) -> Vec<u8> {
        let mut x = seed;
        (0..n)
            .map(|_| {
                x ^= x >> 12;
                x ^= x << 25;
                x ^= x >> 27;
                (x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 56) as u8
            })
            .collect()
    }

    #[tokio::test]
    async fn buffered_store_reloads_a_reseeded_reference() {
        let tmp = tempfile::tempdir().unwrap();
        let backend = Arc::new(
            FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
                .await
                .unwrap(),
        );
        backend.create_bucket("b").await.unwrap();
        let engine = DeltaGliderEngine::new_with_backend(backend.clone(), &Config::default(), None);

        // v1 seeds the reference and the cache.
        let v1 = noise(1, 200_000);
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "rel/a.zip",
                &v1,
                None,
                HashMap::new(),
            )
            .await
            .unwrap();

        // A peer node reseeds reference.bin with different bytes + metadata.
        let r2 = noise(2, 200_000);
        let r2_meta = FileMetadata::new_reference(
            DeltaGliderEngine::<FilesystemBackend>::INTERNAL_REFERENCE_NAME.to_string(),
            "rel/other.zip".into(),
            hex::encode(Sha256::digest(&r2)),
            hex::encode(Md5::digest(&r2)),
            r2.len() as u64,
            None,
        );
        backend
            .put_reference(
                "b",
                "rel",
                bytes::Bytes::copy_from_slice(&r2),
                &r2_meta,
                crate::deltaglider::RefWriteProof::for_tests(),
            )
            .await
            .unwrap();

        // v2 is close to v1: against the STALE cached v1 it deltas well and
        // gets committed as a delta, stamped with r2's sha.
        let mut v2 = v1.clone();
        v2[1000..1100].fill(0xAB);
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "rel/b.zip",
                &v2,
                None,
                HashMap::new(),
            )
            .await
            .unwrap();
        // Another node (or this one after a restart) has no cached copy and
        // decodes against the stored reference.
        let fresh = DeltaGliderEngine::new_with_backend(backend, &Config::default(), None);
        let (back, _) = fresh.retrieve("b", "rel/b.zip").await.expect("readable");
        assert_eq!(back, v2);
    }
}

/// Tier 4: a streaming PUT holds its body spool while it needs the ref +
/// delta pair. Under a small budget it waited for its own budget until the
/// acquire timeout (120 s) and then failed.
#[cfg(test)]
mod spool_budget_tests {
    use super::*;
    use crate::config::Config;
    use crate::storage::FilesystemBackend;

    #[tokio::test]
    async fn streaming_put_does_not_wait_on_its_own_body_spool() {
        let tmp = tempfile::tempdir().unwrap();
        let backend = FilesystemBackend::new(tmp.path().join("data"))
            .await
            .unwrap();
        backend.create_bucket("b").await.unwrap();
        let mut engine =
            DeltaGliderEngine::new_with_backend(Arc::new(backend), &Config::default(), None);
        // 2 MiB budget; each object is 1.5 MiB, so body + pair > budget.
        engine.spool = Arc::new(
            crate::deltaglider::spool::SpoolDir::new(tmp.path().join("spool"), 2 * 1024 * 1024)
                .unwrap(),
        );
        let v1: Vec<u8> = (0..1_500_000u32).map(|n| (n % 251) as u8).collect();
        let mut v2 = v1.clone();
        v2[700_000..700_100].fill(0xAB);
        for (key, data) in [("rel/a.zip", &v1), ("rel/b.zip", &v2)] {
            let body = engine
                .spool_acquire_ungated(data.len() as u64)
                .await
                .unwrap();
            tokio::fs::write(body.path(), data).await.unwrap();
            let lock = engine
                .lock_object_write(
                    crate::maintenance::gate::Admitted::for_test(),
                    "b",
                    key,
                    crate::types::WriteOrigin::Client,
                )
                .await;
            let put = engine.store_spooled_delta(
                &lock,
                "b",
                key,
                &body,
                data.len() as u64,
                None,
                HashMap::new(),
                None,
                None,
            );
            tokio::time::timeout(std::time::Duration::from_secs(10), put)
                .await
                .unwrap_or_else(|_| panic!("{key}: streaming PUT stalled on its own spool"))
                .unwrap();
        }
        let (back, _) = engine.retrieve("b", "rel/b.zip").await.unwrap();
        assert_eq!(back, v2);
    }
}

/// The delta ceiling of a spool budget (`config::limits::delta_ceiling`):
/// the streaming encode holds the body, the reference and the delta output
/// in the spool at once, so an object above a third of the budget is stored
/// whole with the reason `delta-unavailable`. The formula in the limits
/// module comes from this measure.
#[cfg(test)]
mod delta_ceiling_tests {
    use super::*;
    use crate::config::Config;
    use crate::storage::FilesystemBackend;

    const MIB: u64 = 1024 * 1024;

    /// Store a baseline and then a near copy of `size` bytes; the second
    /// object's storage form and passthrough reason.
    async fn second_put(budget: u64, size: u64) -> (bool, Option<String>) {
        let tmp = tempfile::tempdir().unwrap();
        let backend = FilesystemBackend::new(tmp.path().join("data"))
            .await
            .unwrap();
        backend.create_bucket("b").await.unwrap();
        let mut engine =
            DeltaGliderEngine::new_with_backend(Arc::new(backend), &Config::default(), None);
        engine.spool = Arc::new(
            crate::deltaglider::spool::SpoolDir::new(tmp.path().join("spool"), budget).unwrap(),
        );
        let v1: Vec<u8> = (0..size as u32)
            .map(|n| (n.wrapping_mul(2654435761) >> 13) as u8)
            .collect();
        let mut v2 = v1.clone();
        v2[size as usize / 2..size as usize / 2 + 100].fill(0xAB);
        for (key, data) in [("rel/a.zip", &v1), ("rel/b.zip", &v2)] {
            let body = engine
                .spool_acquire_ungated(data.len() as u64)
                .await
                .unwrap();
            tokio::fs::write(body.path(), data).await.unwrap();
            let lock = engine
                .lock_object_write(
                    crate::maintenance::gate::Admitted::for_test(),
                    "b",
                    key,
                    crate::types::WriteOrigin::Client,
                )
                .await;
            engine
                .store_spooled_delta(
                    &lock,
                    "b",
                    key,
                    &body,
                    data.len() as u64,
                    None,
                    HashMap::new(),
                    None,
                    None,
                )
                .await
                .unwrap();
        }
        let meta = engine.head("b", "rel/b.zip").await.unwrap();
        (
            matches!(meta.storage_info, crate::types::StorageInfo::Delta { .. }),
            meta.passthrough_reason,
        )
    }

    #[tokio::test]
    async fn the_delta_ceiling_is_a_third_of_the_budget() {
        let budget = 30 * MIB;
        let ceiling = crate::config::limits::delta_ceiling(budget);
        assert_eq!(ceiling, 10 * MIB);
        let (delta, _) = second_put(budget, ceiling - MIB).await;
        assert!(delta, "an object below the ceiling is a delta");
        let (delta, reason) = second_put(budget, ceiling + 2 * MIB).await;
        assert!(!delta, "an object above the ceiling is stored whole");
        assert_eq!(reason.as_deref(), Some("delta-unavailable"));
    }

    /// The same two PUTs into a bucket that the proxy encrypts, through the
    /// ingest (which reserves the body AND its ciphertext file) and the
    /// conditional store, as a client PUT goes.
    async fn second_put_encrypted(budget: u64, size: u64) -> (bool, Option<String>) {
        let tmp = tempfile::tempdir().unwrap();
        let backend = FilesystemBackend::new(tmp.path().join("data"))
            .await
            .unwrap();
        backend.create_bucket("b").await.unwrap();
        let cfg = Arc::new(arc_swap::ArcSwap::new(Arc::new(
            crate::storage::EncryptionConfig {
                key: Some(crate::storage::EncryptionKey::from_hex(&"ab".repeat(32)).unwrap()),
                key_id: Some("kid".into()),
                ..Default::default()
            },
        )));
        let wrapper = crate::storage::EncryptingBackend::new(backend, cfg);
        let mut engine =
            DeltaGliderEngine::new_with_backend(Arc::new(wrapper), &Config::default(), None)
                .with_memory_budget(crate::deltaglider::memory_budget::MemoryBudget::new(0));
        engine.spool = Arc::new(
            crate::deltaglider::spool::SpoolDir::new(tmp.path().join("spool"), budget).unwrap(),
        );
        let v1: Vec<u8> = (0..size as u32)
            .map(|n| (n.wrapping_mul(2654435761) >> 13) as u8)
            .collect();
        let mut v2 = v1.clone();
        v2[size as usize / 2..size as usize / 2 + 100].fill(0xAB);
        for (key, data) in [("rel/a.zip", &v1), ("rel/b.zip", &v2)] {
            let body = crate::deltaglider::ingest::ingest_bytes(
                &engine,
                "b",
                Bytes::from(data.clone()),
                u64::MAX,
                None,
            )
            .await
            .unwrap();
            engine
                .store_conditional(
                    crate::maintenance::gate::Admitted::for_test(),
                    &crate::transfer::CommitTicket::for_test(),
                    "b",
                    key,
                    body,
                    None,
                    HashMap::new(),
                    &crate::deltaglider::Precondition::none(),
                )
                .await
                .unwrap();
        }
        let meta = engine.head("b", "rel/b.zip").await.unwrap();
        (
            matches!(meta.storage_info, crate::types::StorageInfo::Delta { .. }),
            meta.passthrough_reason,
        )
    }

    #[tokio::test]
    async fn the_delta_ceiling_of_an_encrypted_bucket_is_a_quarter_of_the_budget() {
        let budget = 32 * MIB;
        let ceiling = crate::config::limits::delta_ceiling_with_body_copy(budget);
        assert_eq!(ceiling, 8 * MIB);
        let (delta, _) = second_put_encrypted(budget, ceiling - MIB).await;
        assert!(delta, "an object below the quarter is a delta");
        // Above a quarter but below a third: a plain bucket takes a delta,
        // an encrypted one does not.
        let between = ceiling + MIB;
        assert!(between < crate::config::limits::delta_ceiling(budget));
        let (delta, reason) = second_put_encrypted(budget, between).await;
        assert!(
            !delta,
            "an encrypted object above the quarter is stored whole"
        );
        assert_eq!(reason.as_deref(), Some("delta-unavailable"));
        let (delta, _) = second_put(budget, between).await;
        assert!(delta, "the same size is a delta in a plain bucket");
    }

    /// A multipart Complete as the multipart store makes it: the relay parts
    /// of the upload hold their spool reservations, then the Complete joins
    /// them into one file and encodes it. The second object's storage form
    /// and passthrough reason.
    async fn second_multipart(budget: u64, size: u64) -> (bool, Option<String>) {
        let tmp = tempfile::tempdir().unwrap();
        let backend = FilesystemBackend::new(tmp.path().join("data"))
            .await
            .unwrap();
        backend.create_bucket("b").await.unwrap();
        let mut engine =
            DeltaGliderEngine::new_with_backend(Arc::new(backend), &Config::default(), None);
        engine.spool = Arc::new(
            crate::deltaglider::spool::SpoolDir::new(tmp.path().join("spool"), budget).unwrap(),
        );
        let v1: Vec<u8> = (0..size as u32)
            .map(|n| (n.wrapping_mul(2654435761) >> 13) as u8)
            .collect();
        let mut v2 = v1.clone();
        v2[size as usize / 2..size as usize / 2 + 100].fill(0xAB);
        // The baseline, as a plain PUT (its reservations end with the call).
        let body = engine.spool_acquire_ungated(size).await.unwrap();
        tokio::fs::write(body.path(), &v1).await.unwrap();
        let lock = engine
            .lock_object_write(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "rel/a.zip",
                crate::types::WriteOrigin::Client,
            )
            .await;
        engine
            .store_spooled_delta(
                &lock,
                "b",
                "rel/a.zip",
                &body,
                size,
                None,
                HashMap::new(),
                None,
                None,
            )
            .await
            .unwrap();
        drop(lock);
        drop(body);
        // The upload: one relay file of 1 MiB per part, each holding its
        // reservation until the Complete ends.
        let mut held = Vec::new();
        let mut parts = Vec::new();
        for chunk in v2.chunks(MIB as usize) {
            let part = engine
                .spool_acquire_ungated(chunk.len() as u64)
                .await
                .unwrap();
            tokio::fs::write(part.path(), chunk).await.unwrap();
            parts.push(super::RelayPart::of_file(part.path()));
            held.push(part);
        }
        let lock = engine
            .lock_object_write(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "rel/b.zip",
                crate::types::WriteOrigin::Client,
            )
            .await;
        engine
            .store_relayed_parts_delta_with_multipart_etag(
                &lock,
                "b",
                "rel/b.zip",
                &parts,
                size,
                None,
                HashMap::new(),
                "\"0123456789abcdef0123456789abcdef-2\"".to_string(),
            )
            .await
            .unwrap();
        drop(lock);
        drop(held);
        let meta = engine.head("b", "rel/b.zip").await.unwrap();
        (
            matches!(meta.storage_info, crate::types::StorageInfo::Delta { .. }),
            meta.passthrough_reason,
        )
    }

    /// The Complete of a multipart upload holds the relay parts, the joined
    /// file, the reference and the delta output: four files, as
    /// `DELTA_FILES_WITH_BODY_COPY` says.
    #[tokio::test]
    async fn the_multipart_delta_ceiling_is_a_quarter_of_the_budget() {
        let budget = 32 * MIB;
        let ceiling = crate::config::limits::delta_ceiling_with_body_copy(budget);
        assert_eq!(ceiling, 8 * MIB);
        let (delta, _) = second_multipart(budget, ceiling - MIB).await;
        assert!(delta, "an upload below the quarter is a delta");
        // Above a quarter but below a third: a plain PUT takes a delta, a
        // multipart Complete does not.
        let between = ceiling + MIB;
        assert!(between < crate::config::limits::delta_ceiling(budget));
        let (delta, reason) = second_multipart(budget, between).await;
        assert!(!delta, "an upload above the quarter is stored whole");
        assert_eq!(reason.as_deref(), Some("delta-unavailable"));
        let (delta, _) = second_put(budget, between).await;
        assert!(delta, "the same size is a delta for a plain PUT");
    }
}

/// Tier 4: a GET served from the metadata cache must not re-insert the entry
/// (each insert restarts moka's TTL, so a hot key never expired).
#[cfg(test)]
mod metadata_cache_ttl_tests {
    use super::*;
    use crate::config::Config;
    use crate::storage::FilesystemBackend;

    #[tokio::test]
    async fn cache_hits_do_not_restart_the_ttl() {
        let tmp = tempfile::tempdir().unwrap();
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .unwrap();
        backend.create_bucket("b").await.unwrap();
        let engine =
            DeltaGliderEngine::new_with_backend(Arc::new(backend), &Config::default(), None);
        for key in ["rel/a.zip", "img/a.jpg"] {
            engine
                .store(
                    crate::maintenance::gate::Admitted::for_test(),
                    "b",
                    key,
                    b"payload bytes",
                    None,
                    HashMap::new(),
                )
                .await
                .unwrap();
            let after_put = engine.metadata_cache().insert_count();
            for _ in 0..3 {
                engine.retrieve("b", key).await.unwrap();
                let _ = engine.retrieve_stream_range("b", key, 0, 3, None).await;
            }
            assert_eq!(
                engine.metadata_cache().insert_count(),
                after_put,
                "{key}: cache hits re-inserted the entry"
            );
        }
    }
}

/// Tier 3: the per-deltaspace lock is per BUCKET too. Keyed by the prefix
/// alone, `a/releases` and `b/releases` shared one mutex.
#[cfg(test)]
mod prefix_lock_scope_tests {
    use super::*;
    use crate::config::Config;
    use crate::storage::FilesystemBackend;

    #[tokio::test]
    async fn same_prefix_in_two_buckets_does_not_contend() {
        let tmp = tempfile::tempdir().unwrap();
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .unwrap();
        let engine =
            DeltaGliderEngine::new_with_backend(Arc::new(backend), &Config::default(), None);
        let _held = engine.acquire_prefix_lock("bucket-a", "releases").await;
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            engine.acquire_prefix_lock("bucket-b", "releases"),
        )
        .await
        .expect("another bucket's deltaspace must not wait");
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(100),
                engine.acquire_prefix_lock("bucket-a", "releases"),
            )
            .await
            .is_err(),
            "the same deltaspace must still serialise"
        );
    }
}

/// A rebuilt engine (config reload) serves while the old one drains its
/// in-flight PUTs. Each built its own prefix-lock map, so the two engines'
/// writers to one deltaspace did not exclude each other.
#[cfg(test)]
mod prefix_lock_rebuild_tests {
    use super::*;
    use crate::config::Config;
    use crate::storage::FilesystemBackend;

    #[tokio::test]
    async fn rebuilt_engines_share_prefix_locks() {
        let tmp = tempfile::tempdir().unwrap();
        let backend = Arc::new(
            FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
                .await
                .unwrap(),
        );
        let old = DeltaGliderEngine::new_with_backend(backend.clone(), &Config::default(), None);
        let new = DeltaGliderEngine::new_with_backend(backend, &Config::default(), None);
        let bucket = format!("rebuild-{}", uuid::Uuid::new_v4());
        let _held = old.acquire_prefix_lock(&bucket, "releases").await;
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(100),
                new.acquire_prefix_lock(&bucket, "releases"),
            )
            .await
            .is_err(),
            "the new engine must wait for the old engine's writer"
        );
    }
}

/// The object and deltaspace locks are process-wide maps indexed by storage
/// identity: two filesystem roots are two storages and share no lock, so
/// lib tests on their own temp dirs never wait for each other.
#[cfg(test)]
mod storage_identity_lock_tests {
    use super::*;
    use crate::config::Config;
    use crate::storage::FilesystemBackend;
    use futures::FutureExt;

    async fn engine_on(root: &std::path::Path) -> DeltaGliderEngine<FilesystemBackend> {
        let backend = FilesystemBackend::new(root.to_path_buf()).await.unwrap();
        DeltaGliderEngine::new_with_backend(Arc::new(backend), &Config::default(), None)
    }

    #[tokio::test]
    async fn two_filesystem_roots_share_no_lock_and_one_root_shares_them() {
        let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (a, b) = (engine_on(one.path()).await, engine_on(two.path()).await);
        let admitted = crate::maintenance::gate::Admitted::for_test();
        let origin = crate::types::WriteOrigin::Client;
        let _object = a
            .lock_object_write(admitted, "b", "rel/x.zip", origin)
            .await;
        let _prefix = a.acquire_prefix_lock("b", "rel").await;
        assert!(
            b.lock_object_write(admitted, "b", "rel/x.zip", origin)
                .now_or_never()
                .is_some(),
            "another root must not wait for this root's object lock"
        );
        assert!(
            b.acquire_prefix_lock("b", "rel").now_or_never().is_some(),
            "another root must not wait for this root's deltaspace lock"
        );
        // A rebuilt backend on the same root is the same storage.
        let again = engine_on(one.path()).await;
        assert!(again
            .lock_object_write(admitted, "b", "rel/x.zip", origin)
            .now_or_never()
            .is_none());
        assert!(again
            .acquire_prefix_lock("b", "rel")
            .now_or_never()
            .is_none());
    }
}

/// A rebuilt engine (config reload) must share the spool budget with the
/// engine it replaces: each built its own, so a reload doubled the budget.
#[cfg(test)]
mod spool_singleton_tests {
    use super::*;
    use crate::config::Config;
    use crate::storage::FilesystemBackend;

    #[tokio::test]
    async fn rebuilt_engines_share_one_spool_budget() {
        let tmp = tempfile::tempdir().unwrap();
        let backend = Arc::new(
            FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
                .await
                .unwrap(),
        );
        let a = DeltaGliderEngine::new_with_backend(backend.clone(), &Config::default(), None);
        let b = DeltaGliderEngine::new_with_backend(backend, &Config::default(), None);
        assert!(a.spool.same_budget(&b.spool));
    }
}

#[cfg(test)]
mod review2_tests {
    use super::*;
    use crate::config::Config;
    use crate::storage::FilesystemBackend;

    /// Review-2 (7692271b): a streaming PUT no longer waits on its OWN body
    /// spool, but two PUTs still wait on EACH OTHER's (hold-and-wait): both
    /// hold a body reservation and ask for a pair that only fits once the
    /// other releases. Both stall until DGP_SPOOL_ACQUIRE_TIMEOUT_SECS, then 503.
    #[tokio::test]
    async fn review2_two_streaming_puts_do_not_deadlock_on_each_others_body_spool() {
        let tmp = tempfile::tempdir().unwrap();
        let backend = FilesystemBackend::new(tmp.path().join("data"))
            .await
            .unwrap();
        backend.create_bucket("b").await.unwrap();
        let mut engine =
            DeltaGliderEngine::new_with_backend(Arc::new(backend), &Config::default(), None);
        engine.spool = Arc::new(
            crate::deltaglider::spool::SpoolDir::new(tmp.path().join("spool"), 4 * 1024 * 1024)
                .unwrap(),
        );
        let v: Vec<u8> = (0..1_500_000u32).map(|n| (n % 251) as u8).collect();
        let body_a = engine.spool_acquire_ungated(v.len() as u64).await.unwrap();
        let body_b = engine.spool_acquire_ungated(v.len() as u64).await.unwrap();
        tokio::fs::write(body_a.path(), &v).await.unwrap();
        tokio::fs::write(body_b.path(), &v).await.unwrap();
        let (lock_a, lock_b) = (
            engine
                .lock_object_write(
                    crate::maintenance::gate::Admitted::for_test(),
                    "b",
                    "x/a.zip",
                    crate::types::WriteOrigin::Client,
                )
                .await,
            engine
                .lock_object_write(
                    crate::maintenance::gate::Admitted::for_test(),
                    "b",
                    "y/b.zip",
                    crate::types::WriteOrigin::Client,
                )
                .await,
        );
        let a = engine.store_spooled_delta(
            &lock_a,
            "b",
            "x/a.zip",
            &body_a,
            v.len() as u64,
            None,
            HashMap::new(),
            None,
            None,
        );
        let b = engine.store_spooled_delta(
            &lock_b,
            "b",
            "y/b.zip",
            &body_b,
            v.len() as u64,
            None,
            HashMap::new(),
            None,
            None,
        );
        let (ra, rb) = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            futures::future::join(a, b),
        )
        .await
        .expect("two streaming PUTs deadlocked on each other's body spool");
        ra.unwrap();
        rb.unwrap();
    }

    /// An engine over an encrypting filesystem backend with a small spool.
    async fn encrypted_engine(
        tmp: &tempfile::TempDir,
        spool_bytes: u64,
    ) -> DeltaGliderEngine<crate::storage::EncryptingBackend<FilesystemBackend>> {
        let backend = FilesystemBackend::new(tmp.path().join("data"))
            .await
            .unwrap();
        backend.create_bucket("b").await.unwrap();
        let cfg = Arc::new(arc_swap::ArcSwap::new(Arc::new(
            crate::storage::EncryptionConfig {
                key: Some(crate::storage::EncryptionKey::from_hex(&"ab".repeat(32)).unwrap()),
                key_id: Some("kid".into()),
                ..Default::default()
            },
        )));
        let wrapper = crate::storage::EncryptingBackend::new(backend, cfg);
        let mut engine =
            DeltaGliderEngine::new_with_backend(Arc::new(wrapper), &Config::default(), None);
        engine.spool = Arc::new(
            crate::deltaglider::spool::SpoolDir::new(tmp.path().join("spool"), spool_bytes)
                .unwrap(),
        );
        engine
    }

    /// Two streaming passthrough PUTs to an encrypting backend: each holds
    /// its body spool, and the encrypt needs as much again. Neither may wait
    /// for the other's body (hold-and-wait): each stores, or fails at once
    /// with a retryable SlowDown.
    #[tokio::test]
    async fn encrypted_streaming_puts_do_not_deadlock_on_each_others_body_spool() {
        let tmp = tempfile::tempdir().unwrap();
        let engine = encrypted_engine(&tmp, 4 * 1024 * 1024).await;
        let v = vec![3u8; 1_500_000];
        let body_a = engine.spool_acquire_ungated(v.len() as u64).await.unwrap();
        let body_b = engine.spool_acquire_ungated(v.len() as u64).await.unwrap();
        tokio::fs::write(body_a.path(), &v).await.unwrap();
        tokio::fs::write(body_b.path(), &v).await.unwrap();
        {
            let (engine, size) = (&engine, v.len() as u64);
            let put = move |key: &'static str, body| async move {
                let lock = engine
                    .lock_object_write(
                        crate::maintenance::gate::Admitted::for_test(),
                        "b",
                        key,
                        crate::types::WriteOrigin::Client,
                    )
                    .await;
                engine
                    .store_spooled_delta(
                        &lock,
                        "b",
                        key,
                        body,
                        size,
                        None,
                        HashMap::new(),
                        None,
                        None,
                    )
                    .await
            };
            let (ra, rb) = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                futures::future::join(put("x/a.png", &body_a), put("y/b.png", &body_b)),
            )
            .await
            .expect("two encrypted streaming PUTs deadlocked on each other's body spool");
            for r in [ra, rb] {
                match r {
                    Ok(_) | Err(EngineError::Overloaded(_)) => {}
                    Err(e) => panic!("unexpected error: {e:?}"),
                }
            }
        }
        // With room for both, both store and read back.
        drop((body_a, body_b));
        let body = engine.spool_acquire_ungated(v.len() as u64).await.unwrap();
        tokio::fs::write(body.path(), &v).await.unwrap();
        engine
            .store_spooled_delta(
                &engine
                    .lock_object_write(
                        crate::maintenance::gate::Admitted::for_test(),
                        "b",
                        "x/a.png",
                        crate::types::WriteOrigin::Client,
                    )
                    .await,
                "b",
                "x/a.png",
                &body,
                v.len() as u64,
                None,
                HashMap::new(),
                None,
                None,
            )
            .await
            .unwrap();
        let (got, _) = engine.retrieve("b", "x/a.png").await.unwrap();
        assert_eq!(got, v);
    }

    /// The ingest of a body reserves the storage write's temp files with the
    /// body, and the store uses that reservation: with the rest of the spool
    /// taken by others, an encrypted streaming PUT still stores (it no
    /// longer asks for new budget under its locks, where a full budget was
    /// a SlowDown).
    #[tokio::test]
    async fn an_ingested_body_carries_the_spool_of_its_storage_write() {
        let tmp = tempfile::tempdir().unwrap();
        let engine = encrypted_engine(&tmp, 4 * 1024 * 1024)
            .await
            .with_memory_budget(crate::deltaglider::memory_budget::MemoryBudget::new(0));
        let v = vec![5u8; 1_500_000];
        let body = crate::deltaglider::ingest::ingest_bytes(
            &engine,
            "b",
            Bytes::from(v.clone()),
            u64::MAX,
            None,
        )
        .await
        .unwrap();
        assert!(
            matches!(
                body,
                crate::deltaglider::ingest::IngestedBody::Spooled { .. }
            ),
            "{body:?}"
        );
        let others = engine
            .spool
            .try_acquire((engine.spool.free_mib() * 1024 * 1024) as u64)
            .unwrap();
        assert_eq!(engine.spool.free_mib(), 0, "the rest of the spool is taken");
        engine
            .store_conditional(
                crate::maintenance::gate::Admitted::for_test(),
                &crate::transfer::CommitTicket::for_test(),
                "b",
                "x/a.png",
                body,
                None,
                HashMap::new(),
                &crate::deltaglider::Precondition::none(),
            )
            .await
            .expect("the ciphertext temp uses the ingest's reservation");
        drop(others);
        assert_eq!(engine.spool.free_mib(), 4, "every reservation released");
        let (got, _) = engine.retrieve("b", "x/a.png").await.unwrap();
        assert_eq!(got, v);
    }

    /// A kept delta of a streaming PUT on an encrypting backend commits
    /// from its spool file: the wrapper encrypts the file into a spool
    /// file of its own (reserved without waiting, beside the body and the
    /// delta) and the delta reads back.
    #[tokio::test]
    async fn encrypted_streaming_delta_commits_from_its_file() {
        let tmp = tempfile::tempdir().unwrap();
        let engine = encrypted_engine(&tmp, 64 * 1024 * 1024).await;
        let base: Vec<u8> = (0..1_500_000u32).map(|n| (n % 251) as u8).collect();
        let mut v = base.clone();
        v[700_000..700_100].fill(9);
        for (key, body) in [("rel/a.zip", &base), ("rel/b.zip", &v)] {
            let spool = engine
                .spool_acquire_ungated(body.len() as u64)
                .await
                .unwrap();
            tokio::fs::write(spool.path(), body).await.unwrap();
            let lock = engine
                .lock_object_write(
                    crate::maintenance::gate::Admitted::for_test(),
                    "b",
                    key,
                    crate::types::WriteOrigin::Client,
                )
                .await;
            engine
                .store_spooled_delta(
                    &lock,
                    "b",
                    key,
                    &spool,
                    body.len() as u64,
                    None,
                    HashMap::new(),
                    None,
                    None,
                )
                .await
                .unwrap();
        }
        let head = engine.head("b", "rel/b.zip").await.unwrap();
        assert_eq!(head.storage_info.label(), "delta");
        let (got, _) = engine.retrieve("b", "rel/b.zip").await.unwrap();
        assert_eq!(got, v);
    }

    /// The buffered codec's source file is a spool file. A buffered PUT
    /// encodes under the deltaspace lock, so it never waits for budget (a
    /// full budget is SlowDown at once); a GET holds nothing and waits.
    #[tokio::test]
    async fn buffered_codec_source_is_a_spool_file() {
        let tmp = tempfile::tempdir().unwrap();
        let backend = FilesystemBackend::new(tmp.path().join("data"))
            .await
            .unwrap();
        backend.create_bucket("b").await.unwrap();
        let mut engine =
            DeltaGliderEngine::new_with_backend(Arc::new(backend), &Config::default(), None);
        let spool = Arc::new(
            crate::deltaglider::spool::SpoolDir::new(tmp.path().join("spool"), 4 * 1024 * 1024)
                .unwrap(),
        );
        engine.spool = spool.clone();
        let engine = Arc::new(engine);
        let v1: Vec<u8> = (0..300_000u32).map(|n| (n % 251) as u8).collect();
        let mut v2 = v1.clone();
        v2[1000] ^= 0xff;
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "rel/a.zip",
                &v1,
                None,
                HashMap::new(),
            )
            .await
            .unwrap();

        let full = engine.spool_acquire_ungated(4 * 1024 * 1024).await.unwrap();
        let r = crate::deltaglider::spool::without_waiting(
            &spool,
            "a buffered PUT must not wait for spool budget under the lock",
            engine.store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "rel/b.zip",
                &v2,
                None,
                HashMap::new(),
            ),
        )
        .await;
        assert!(matches!(r, Err(EngineError::Overloaded(_))), "got {r:?}");
        drop(full);
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "rel/b.zip",
                &v2,
                None,
                HashMap::new(),
            )
            .await
            .unwrap();

        // GET: waits for the budget, then decodes.
        let full = engine.spool_acquire_ungated(4 * 1024 * 1024).await.unwrap();
        let e = engine.clone();
        let get = tokio::spawn(async move { e.retrieve("b", "rel/b.zip").await });
        while spool.waiters() == 0 {
            assert!(!get.is_finished(), "the GET waits for spool budget");
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        drop(full);
        let (got, _) = get.await.unwrap().unwrap();
        assert_eq!(got, v2);
    }

    /// A relayed multipart store holds spool budget: its relay parts. So it
    /// never waits for more (two completing uploads would each wait for the
    /// other's parts); with the budget in use it is a SlowDown at once.
    #[tokio::test]
    async fn encrypted_relayed_store_never_waits_for_budget() {
        let tmp = tempfile::tempdir().unwrap();
        let engine = encrypted_engine(&tmp, 4 * 1024 * 1024).await;
        let path = tmp.path().join("part1");
        let v = vec![5u8; 1024 * 1024];
        tokio::fs::write(&path, &v).await.unwrap();
        let part = RelayPart::of_file(&path);
        let (engine_ref, part_ref, size) = (&engine, &part, v.len() as u64);
        let store = move || async move {
            let lock = engine_ref
                .lock_object_write(
                    crate::maintenance::gate::Admitted::for_test(),
                    "b",
                    "x/a.png",
                    crate::types::WriteOrigin::Client,
                )
                .await;
            engine_ref
                .store_passthrough_relayed_parts_with_multipart_etag(
                    &lock,
                    "b",
                    "x/a.png",
                    std::slice::from_ref(part_ref),
                    size,
                    None,
                    HashMap::new(),
                    "\"0123456789abcdef0123456789abcdef-1\"".to_string(),
                )
                .await
        };
        let full = engine.spool_acquire_ungated(4 * 1024 * 1024).await.unwrap();
        let r = crate::deltaglider::spool::without_waiting(
            &engine.spool,
            "a relayed store must not wait for spool budget",
            store(),
        )
        .await;
        assert!(matches!(r, Err(EngineError::Overloaded(_))), "got {r:?}");
        drop(full);
        store().await.unwrap();
        let (got, _) = engine.retrieve("b", "x/a.png").await.unwrap();
        assert_eq!(got, v);
    }

    /// The relay parts and the ciphertext file of a completion must fit the
    /// spool together: when they never can, it is a final SpoolTooSmall,
    /// where the clamp of the reservation used to over-commit the disk.
    #[tokio::test]
    async fn an_encrypted_completion_that_can_never_fit_the_spool_is_final() {
        let tmp = tempfile::tempdir().unwrap();
        // 1 MiB of parts + about 1 MiB of ciphertext do not fit 2 MiB beside each other.
        let engine = encrypted_engine(&tmp, 2 * 1024 * 1024).await;
        let path = tmp.path().join("part1");
        let v = vec![5u8; 1024 * 1024];
        tokio::fs::write(&path, &v).await.unwrap();
        let part = RelayPart::of_file(&path);
        let lock = engine
            .lock_object_write(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "x/a.png",
                crate::types::WriteOrigin::Client,
            )
            .await;
        let r = engine
            .store_passthrough_relayed_parts_with_multipart_etag(
                &lock,
                "b",
                "x/a.png",
                std::slice::from_ref(&part),
                v.len() as u64,
                None,
                HashMap::new(),
                "\"0123456789abcdef0123456789abcdef-1\"".to_string(),
            )
            .await;
        match r {
            Err(EngineError::SpoolTooSmall(text)) => {
                assert!(text.contains("DGP_SPOOL_MAX_BYTES"), "{text}");
                assert!(!text.contains("DGP_BACKEND_SHARE_PERCENT"), "{text}");
            }
            other => panic!("not a final SpoolTooSmall: {other:?}"),
        }
    }

    /// The same completion, with a budget that holds both and a backend
    /// share that does not: final too, and the text names the share setting.
    #[tokio::test]
    async fn an_encrypted_completion_that_never_fits_the_backend_share_names_it() {
        let tmp = tempfile::tempdir().unwrap();
        let mut engine = encrypted_engine(&tmp, 8 * 1024 * 1024).await;
        // 8 MiB budget, a share of 4 MiB: 3 MiB of parts + about 3 MiB of ciphertext.
        engine.spool = Arc::new(
            crate::deltaglider::spool::SpoolDir::new(tmp.path().join("spool2"), 8 * 1024 * 1024)
                .unwrap()
                .with_backend_share(50),
        );
        let path = tmp.path().join("part1");
        let v = vec![5u8; 3 * 1024 * 1024];
        tokio::fs::write(&path, &v).await.unwrap();
        let part = RelayPart::of_file(&path);
        let lock = engine
            .lock_object_write(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "x/a.png",
                crate::types::WriteOrigin::Client,
            )
            .await;
        let r = crate::deltaglider::spool::scoped(
            "backend-a",
            engine.store_passthrough_relayed_parts_with_multipart_etag(
                &lock,
                "b",
                "x/a.png",
                std::slice::from_ref(&part),
                v.len() as u64,
                None,
                HashMap::new(),
                "\"0123456789abcdef0123456789abcdef-1\"".to_string(),
            ),
        )
        .await;
        match r {
            Err(EngineError::SpoolTooSmall(text)) => {
                assert!(text.contains("DGP_BACKEND_SHARE_PERCENT"), "{text}");
                assert!(text.contains("share"), "{text}");
            }
            other => panic!("not a final SpoolTooSmall: {other:?}"),
        }
    }

    /// A holder of a body spool (the re-encrypt rewrite, the reference heal)
    /// whose ciphertext file can never fit beside the body gets a final
    /// SpoolTooSmall at once, not a wait that no release ends.
    #[tokio::test]
    async fn a_held_body_whose_ciphertext_can_never_fit_beside_it_is_final() {
        let tmp = tempfile::tempdir().unwrap();
        let engine = encrypted_engine(&tmp, 4 * 1024 * 1024).await;
        // 3 MiB held + about 3 MiB of ciphertext in a 4 MiB spool.
        let size = 3 * 1024 * 1024u64;
        let body = engine.spool_acquire_ungated(size).await.unwrap();
        let r = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            engine.reserve_storage_spool("b", size, false, HeldSpool::of(&body)),
        )
        .await
        .expect("the reservation waited for a budget that never comes");
        match r {
            Err(EngineError::SpoolTooSmall(text)) => {
                assert!(text.contains("DGP_SPOOL_MAX_BYTES"), "{text}")
            }
            other => panic!("not a final SpoolTooSmall: {:?}", other.map(|_| ())),
        }
    }

    /// The reference heal of an encrypted bucket: the ciphertext file must fit
    /// the spool beside the reference it copied AND the body of the client
    /// store that it runs under, decided before the download.
    #[tokio::test]
    async fn a_reference_heal_that_never_fits_beside_its_ciphertext_is_final() {
        const MIB: u64 = 1024 * 1024;
        for (spool_mib, client_body_mib) in [(4u64, 0u64), (7, 1)] {
            let tmp = tempfile::tempdir().unwrap();
            let mut engine = encrypted_engine(&tmp, 16 * MIB).await;
            let body: Vec<u8> = (0..3 * MIB as u32)
                .map(|i| (i.wrapping_mul(2654435761) >> 13) as u8)
                .collect();
            engine
                .store(
                    crate::maintenance::gate::Admitted::for_test(),
                    "b",
                    "x/a.zip",
                    &body,
                    None,
                    Default::default(),
                )
                .await
                .unwrap();
            engine.spool = Arc::new(
                crate::deltaglider::spool::SpoolDir::new(
                    tmp.path().join("spool2"),
                    spool_mib * MIB,
                )
                .unwrap(),
            );
            let client_body = if client_body_mib > 0 {
                Some(
                    engine
                        .spool_acquire_ungated(client_body_mib * MIB)
                        .await
                        .unwrap(),
                )
            } else {
                None
            };
            let ref_meta = FileMetadata::new_reference(
                DeltaGliderEngine::<FilesystemBackend>::INTERNAL_REFERENCE_NAME.to_string(),
                "a.zip".into(),
                String::new(),
                String::new(),
                body.len() as u64,
                None,
            );
            let plan = tokio::time::timeout(
                std::time::Duration::from_secs(3),
                engine.restamp_prepare("b", "x", &ref_meta, client_body.as_ref()),
            )
            .await
            .expect("the heal waited for a budget that never comes");
            match plan {
                Err(EngineError::SpoolTooSmall(text)) => {
                    assert!(text.contains("DGP_SPOOL_MAX_BYTES"), "{text}")
                }
                other => panic!(
                    "{spool_mib} MiB spool, client body {client_body_mib} MiB: not final: {:?}",
                    other.map(|_| ())
                ),
            }
        }
    }

    /// Review-2 (144b303b): the deltaspace lock is keyed by the VIRTUAL
    /// bucket. Two bucket names aliased onto one real bucket share one
    /// `reference.bin`, but take different locks, so two first PUTs can both
    /// create a baseline.
    #[tokio::test]
    async fn review2_two_virtual_names_of_one_storage_share_the_deltaspace_lock() {
        let tmp = tempfile::tempdir().unwrap();
        let yaml = format!(
            r#"
storage:
  backends:
    - name: local-disk
      type: filesystem
      path: {}
  buckets:
    releases:
      backend: local-disk
      alias: shared
    downloads:
      backend: local-disk
      alias: shared
"#,
            tmp.path().display()
        );
        let cfg = Config::from_yaml_str(&yaml).unwrap();
        let engine = DeltaGliderEngine::new(&cfg, None).await.unwrap();
        // The reference cache too: one entry for one reference.bin, so an
        // invalidation through one name reaches a read through the other.
        assert_eq!(
            engine.cache_key("releases", "fw"),
            engine.cache_key("downloads", "fw")
        );
        assert_ne!(
            engine.cache_key("releases", "fw"),
            engine.cache_key("releases", "fx")
        );
        let _held = engine.acquire_prefix_lock("releases", "fw").await;
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(200),
                engine.acquire_prefix_lock("downloads", "fw"),
            )
            .await
            .is_err(),
            "the same real deltaspace through two names must serialise"
        );
    }
}

/// What a write sends to drop the other stored form of its key (`k` for a
/// delta, `k.delta` for a passthrough object).
#[cfg(test)]
mod other_form_tests {
    use super::counter_tests::versions;
    use super::*;
    use crate::census::Census;
    use crate::storage::{DynStorageBackend, FakeS3};

    /// An engine on a fake S3 with bucket `b` and a usage counter, so each
    /// write reads the object it replaces.
    async fn counted_s3_engine() -> (DynEngine, Arc<FakeS3>) {
        let (s3, fake) = crate::storage::fake_s3_backend().await;
        let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(s3);
        let engine =
            DeltaGliderEngine::new_with_backend(Arc::new(backend), &Config::default(), None)
                .with_census(Some(Arc::new(Census::in_memory().unwrap())));
        engine.create_bucket("b").await.unwrap();
        (engine, fake)
    }

    fn deletes(fake: &FakeS3) -> Vec<String> {
        fake.requests()
            .into_iter()
            .filter(|r| r.starts_with("DELETE "))
            .collect()
    }

    /// A write of a key that held nothing sends no DELETE: the read of the
    /// object it replaces found no form of it. Each write sent one, for the
    /// other form that the read had just found absent. An overwrite still
    /// drops the other form.
    #[tokio::test]
    async fn a_write_of_an_absent_key_sends_no_delete() {
        let (engine, fake) = counted_s3_engine().await;
        let (v1, v2) = versions();
        fake.clear();
        // Passthrough, the first delta (with its baseline), a sibling delta.
        for (key, data) in [("img/a.jpg", &v1), ("rel/a.zip", &v1), ("rel/b.zip", &v2)] {
            engine
                .store(
                    crate::maintenance::gate::Admitted::for_test(),
                    "b",
                    key,
                    data,
                    None,
                    HashMap::new(),
                )
                .await
                .unwrap();
        }
        // The streaming store, and the passthrough sinks of multipart.
        let spool = engine.spool_acquire_ungated(v2.len() as u64).await.unwrap();
        tokio::fs::write(spool.path(), &v2).await.unwrap();
        engine
            .store_spooled_delta(
                &engine
                    .lock_object_write(
                        crate::maintenance::gate::Admitted::for_test(),
                        "b",
                        "img/s.jpg",
                        crate::types::WriteOrigin::Client,
                    )
                    .await,
                "b",
                "img/s.jpg",
                &spool,
                v2.len() as u64,
                None,
                HashMap::new(),
                None,
                None,
            )
            .await
            .unwrap();
        let relay = tempfile::NamedTempFile::new().unwrap();
        tokio::fs::write(relay.path(), &v1).await.unwrap();
        engine
            .store_passthrough_relayed_parts_with_multipart_etag(
                &engine
                    .lock_object_write(
                        crate::maintenance::gate::Admitted::for_test(),
                        "b",
                        "img/c.jpg",
                        crate::types::WriteOrigin::Client,
                    )
                    .await,
                "b",
                "img/c.jpg",
                &[RelayPart::of_file(relay.path())],
                v1.len() as u64,
                None,
                HashMap::new(),
                "\"0123456789abcdef0123456789abcdef-1\"".to_string(),
            )
            .await
            .unwrap();
        let d = deletes(&fake);
        eprintln!("5 writes of absent keys: {} DELETEs: {d:?}", d.len());
        assert!(d.is_empty(), "{} DELETEs for absent keys: {d:?}", d.len());

        // An overwrite of the delta as a passthrough object drops the delta.
        let no_delta = HashMap::from([("dg-no-delta".to_string(), "true".to_string())]);
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "rel/b.zip",
                &v2,
                None,
                no_delta,
            )
            .await
            .unwrap();
        let d = deletes(&fake);
        assert!(
            d.len() == 1 && d[0].starts_with("DELETE /b/rel/b.zip.delta"),
            "{d:?}"
        );
        let got = engine.head("b", "rel/b.zip").await.unwrap();
        assert_eq!(got.storage_info.label(), "passthrough");
    }

    /// Every write in the engine (`src/deltaglider/engine/*.rs`, the
    /// fast-path `put_delta_raw` included) drops the other form through
    /// `drop_other_form`, which skips the DELETE when the prior read found
    /// that form absent. `raw.rs` deleted the passthrough form on its own,
    /// with no prior read.
    #[test]
    fn writes_drop_the_other_form_through_one_helper() {
        let mut sites = Vec::new();
        for src in crate::source_scan::ast::src() {
            if !src.rel.starts_with("src/deltaglider/engine/") {
                continue;
            }
            // A call of either delete outside the fn `drop_other_form`, under
            // any layout (the old scan tracked "inside the helper" by lines of
            // text between its signature and the next `fn `).
            for name in ["delete_delta_idempotent", "delete_passthrough_idempotent"] {
                for c in src.prod.calls_named(name) {
                    if src.fn_name(c.func) != "drop_other_form" {
                        sites.push(format!("{}:{}", src.rel, c.line));
                    }
                }
            }
        }
        sites.sort();
        assert!(
            sites.is_empty(),
            "the engine deletes another form outside drop_other_form at {sites:?}"
        );
    }
}

/// Fixed request costs of a PUT.
#[cfg(test)]
mod put_cost_tests {
    use super::*;

    fn count(fake: &crate::storage::FakeS3, request: &str) -> usize {
        fake.requests()
            .iter()
            .filter(|r| r.as_str() == request || r.starts_with(&format!("{request}?")))
            .count()
    }

    /// A delta PUT reads the deltaspace reference with one HEAD. It sent
    /// two: one to see that reference.bin exists, one for its metadata.
    #[tokio::test]
    async fn a_delta_put_heads_the_reference_once() {
        let (engine, fake) = s3_engine().await;
        store_deltas(&engine, "run", 1).await;
        fake.clear();
        store_deltas(&engine, "run", 2).await;
        assert_eq!(
            count(&fake, "HEAD /b/run/reference.bin"),
            2,
            "two delta PUTs: {:?}",
            fake.requests()
        );
    }
}
