// SPDX-License-Identifier: BUSL-1.1

//! Engine accessors, spool acquisition, codec permits and cache stats.

use super::*;

/// The spool threshold without `DGP_SPOOL_THRESHOLD_BYTES`: large enough that
/// small objects keep the cheap buffered path, small enough that the spool
/// paths (bounded-memory GET, range-spool cache, streaming PUT) run under the
/// defaults.
pub const DEFAULT_SPOOL_THRESHOLD_BYTES: u64 = 16 * 1024 * 1024;

/// [`DEFAULT_SPOOL_THRESHOLD_BYTES`], capped at `max_object_size` (no object
/// is larger than that). Pure.
pub fn default_spool_threshold(max_object_size: u64) -> u64 {
    DEFAULT_SPOOL_THRESHOLD_BYTES.min(max_object_size)
}

/// A spool acquisition error as the engine reports it: a reservation
/// refused without a wait ([`crate::deltaglider::spool::CONTENDED`]: a
/// holder never waits, or a no-wait caller found no free budget) is a
/// retryable `Overloaded`; anything else is a storage error.
pub(super) fn spool_error(e: std::io::Error) -> EngineError {
    if e.kind() == crate::deltaglider::spool::CONTENDED {
        let disk_full = e
            .get_ref()
            .is_some_and(|inner| inner.is::<crate::disk_watch::DiskFullRefusal>());
        EngineError::Overloaded(if disk_full {
            Overload::DiskFull
        } else {
            Overload::Busy(e.to_string())
        })
    } else {
        EngineError::Storage(StorageError::from(e))
    }
}

/// The disk gate's verdict for a new spool write: made only by
/// `admit_new_spool_write`, taken by value by the reserving wrappers (one
/// verdict, one reservation). It names the budget the op holds already.
#[derive(Debug)]
pub(crate) struct SpoolWriteAdmission {
    held: crate::deltaglider::spool::HeldSpool,
}

/// Whether a spool reservation may queue for the budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SpoolWait {
    /// Queue for the budget, up to the acquire timeout.
    Queue,
    /// Take free budget now, or fail `Overloaded`.
    Now,
}

impl<S: StorageBackend> DeltaGliderEngine<S> {
    /// Access the underlying storage backend (for operations that bypass the delta engine)
    pub fn storage(&self) -> &S {
        &self.storage
    }

    /// Access the bucket policy registry (for quota checks, compression settings, etc.)
    pub fn bucket_policy_registry(&self) -> &crate::bucket_policy::BucketPolicyRegistry {
        &self.bucket_policies
    }

    /// Return a reference to the metadata cache (for handler-level access).
    pub fn metadata_cache(&self) -> &MetadataCache {
        &self.metadata_cache
    }

    /// Returns whether the xdelta3 CLI binary is available for legacy delta decoding.
    pub fn is_cli_available(&self) -> bool {
        self.codec.is_cli_available()
    }

    /// The installed xdelta3 version line (e.g. "Xdelta version 3.0.11..."), if any.
    pub fn cli_version(&self) -> Option<&str> {
        self.codec.cli_version()
    }

    /// Bytes above which a delta object goes through the spool: a delta-eligible
    /// PUT uses the streaming spool store (`store_spooled_delta`), and a delta
    /// GET (full or ranged) reconstructs to a spool file. `DGP_SPOOL_THRESHOLD_BYTES`
    /// overrides `default_spool_threshold`.
    pub fn spool_threshold(&self) -> u64 {
        self.tuning
            .spool_threshold_bytes
            .unwrap_or_else(|| default_spool_threshold(self.max_object_size))
    }

    /// `data` as an in-memory write body: at most the spool threshold.
    pub(crate) fn small_body(
        &self,
        data: Bytes,
    ) -> Result<crate::storage::SmallBody, StorageError> {
        crate::storage::SmallLimit::new(self.spool_threshold()).body(data)
    }

    /// The RAM budget of request bodies.
    pub fn memory_budget(&self) -> &crate::deltaglider::memory_budget::MemoryBudget {
        &self.memory
    }

    /// The whole spool budget, in bytes (`DGP_SPOOL_MAX_BYTES`).
    pub fn spool_max_bytes(&self) -> u64 {
        self.spool.max_bytes()
    }

    /// The bytes that the backend scope of this request may hold of the
    /// spool; `None` outside a scope or without a share.
    pub fn spool_backend_share_bytes(&self) -> Option<u64> {
        self.spool.backend_share_bytes()
    }

    /// Can the engine make a spool file now? (Re-creates a removed spool
    /// directory.) Blocking: call it from `spawn_blocking`.
    pub fn spool_usable(&self) -> bool {
        self.spool.is_usable()
    }

    /// The env-only settings this engine was built with.
    pub fn tuning(&self) -> &crate::config::RuntimeTuning {
        &self.tuning
    }

    /// Run a spool acquisition under the configured timeout, mapping a timeout to
    /// SlowDown (don't park the request + its budget forever under contention).
    /// The ONE place the timeout/Overloaded policy lives — both PUT/POST
    /// (`spool_acquire`) and GET (`spool_acquire_group`) go through it.
    async fn with_spool_timeout<T, F>(&self, fut: F) -> Result<T, EngineError>
    where
        F: std::future::Future<Output = std::io::Result<T>>,
    {
        self.with_spool_timeout_io(fut).await?.map_err(spool_error)
    }

    /// [`Self::with_spool_timeout`] that hands back the acquisition's own
    /// `io::Result`, for a caller that acts on its error kind.
    async fn with_spool_timeout_io<T, F>(&self, fut: F) -> Result<std::io::Result<T>, EngineError>
    where
        F: std::future::Future<Output = std::io::Result<T>>,
    {
        let secs = self.tuning.spool_acquire_timeout_secs;
        tokio::time::timeout(std::time::Duration::from_secs(secs), fut)
            .await
            .map_err(|_| EngineError::Overloaded("spool budget exhausted; retry shortly".into()))
    }

    /// Acquire a spool file (timed). For the adapter to stage a large PUT/POST
    /// body before `store_spooled_delta`. Both ingest paths share it (B1.1).
    pub(crate) async fn spool_acquire(
        &self,
        bytes: u64,
        admission: SpoolWriteAdmission,
    ) -> Result<crate::deltaglider::spool::Spool, EngineError> {
        let SpoolWriteAdmission { held: _ } = admission;
        self.spool_acquire_ungated(bytes).await
    }

    /// `spool_acquire` without the disk gate: for reads
    /// and small codec sources.
    pub async fn spool_acquire_ungated(
        &self,
        bytes: u64,
    ) -> Result<crate::deltaglider::spool::Spool, EngineError> {
        self.with_spool_timeout(self.spool.acquire(bytes)).await
    }

    /// A spool file taken WITHOUT waiting (the encode under a deltaspace lock):
    /// no free budget is a retryable `Overloaded`.
    pub(crate) fn spool_acquire_now(
        &self,
        admission: SpoolWriteAdmission,
        bytes: u64,
    ) -> Result<crate::deltaglider::spool::Spool, EngineError> {
        let SpoolWriteAdmission { held: _ } = admission;
        self.spool.try_acquire(bytes).map_err(spool_error)
    }

    /// Acquire a deadlock-safe GROUP of spool files in one reservation
    /// (timed), in the order of `sizes` — the GET reconstruct path.
    pub async fn spool_acquire_group(
        &self,
        sizes: &[u64],
    ) -> Result<Vec<crate::deltaglider::spool::Spool>, EngineError> {
        self.with_spool_timeout(self.spool.acquire_group(sizes))
            .await
    }

    /// THE never-fits rule of a storage write that needs spool beside what
    /// the op holds (`held`: its body, its delta or its relay parts): the
    /// bytes it needs (`0`: none), or a final `SpoolTooSmall` when they can
    /// never fit the budget or the share of the backend beside `held`. Past
    /// either, the clamp of a reservation would over-commit the disk and no
    /// retry helps. Pure of waits: a caller asks it BEFORE it reads a body.
    pub(crate) async fn storage_spool_fits(
        &self,
        bucket: &str,
        bytes: u64,
        parts: bool,
        held: crate::deltaglider::spool::HeldSpool,
    ) -> Result<u64, EngineError> {
        let need = self.storage_spool_bytes(bucket, bytes, parts).await;
        if need == 0 || !(parts || held.mib() > 0) {
            return Ok(need);
        }
        let max_bytes = self.spool.max_bytes();
        let held_mib = held.mib();
        if !crate::deltaglider::ingest::spool_admits(need, max_bytes, held_mib) {
            return Err(EngineError::SpoolTooSmall(format!(
                "this request holds {held_mib} MiB of spool (its body or its relay parts), and its \
                 storage write needs {need} more bytes (the encrypted copy of the object, which \
                 the proxy builds beside them). That does not fit the spool budget \
                 (DGP_SPOOL_MAX_BYTES = {max_bytes}, {})",
                crate::deltaglider::spool::shared_budget_note()
            )));
        }
        if let Some(share) = self.spool.backend_share_bytes() {
            if !crate::deltaglider::ingest::spool_admits(need, share, held_mib) {
                return Err(EngineError::SpoolTooSmall(
                    crate::deltaglider::ingest::IngestError::<String>::BackendShareTooSmall {
                        declared: need,
                        held_mib,
                        share,
                        max_bytes,
                    }
                    .to_string(),
                ));
            }
        }
        Ok(need)
    }

    /// Reserve, BEFORE the deltaspace lock, the spool that a file-streaming
    /// storage write needs for its own temp files (the encrypting wrapper's
    /// ciphertext). Waiting for budget under the lock is hold-and-wait: a
    /// streaming PUT that holds its body spool can wait for the same lock.
    /// `held`: spool budget the op holds already (its body spool, or its
    /// relay parts); a holder never waits. `None`: no spool needed.
    pub(crate) async fn reserve_storage_spool(
        &self,
        bucket: &str,
        bytes: u64,
        parts: bool,
        held: crate::deltaglider::spool::HeldSpool,
    ) -> Result<Option<crate::deltaglider::spool::SpoolReservation>, EngineError> {
        let need = self.storage_spool_fits(bucket, bytes, parts, held).await?;
        if need == 0 {
            return Ok(None);
        }
        // Asked only when a spool is needed: a write without one is no spool write.
        let admission = self.admit_new_spool_write(held)?;
        self.with_spool_timeout(self.spool.reserve_beside(admission.held.mib(), need))
            .await
            .map(Some)
    }

    /// The spool reservation of an ingested body: `bytes` is the body's
    /// file plus the temp files its storage write needs
    /// ([`Self::storage_spool_extra`]), in ONE reservation, so the write
    /// later uses it and never waits under a lock. [`SpoolWait::Queue`]:
    /// queue for the budget (timed); [`SpoolWait::Now`]: take free budget
    /// now, whatever the queue, or `Overloaded` (a small body never waits
    /// behind a large one). `admission` names the budget the op holds
    /// already; a holder never waits.
    pub(crate) async fn reserve_ingest_spool(
        &self,
        bytes: u64,
        admission: SpoolWriteAdmission,
        wait: SpoolWait,
    ) -> Result<crate::deltaglider::spool::SpoolReservation, EngineError> {
        let held_mib = admission.held.mib();
        match wait {
            SpoolWait::Queue => {
                self.with_spool_timeout(self.spool.reserve_beside(held_mib, bytes))
                    .await
            }
            SpoolWait::Now => self.spool.try_reserve(bytes, held_mib).map_err(spool_error),
        }
    }

    /// The spool bytes that the storage write of a body of `bytes` for
    /// `destination` in `bucket` needs beside the body: the ciphertext
    /// file of an object in a bucket that the proxy encrypts. `0` for a
    /// multipart part (its completion reserves for its own write) and
    /// for a bucket without proxy encryption.
    pub(crate) async fn storage_spool_extra(
        &self,
        bucket: &str,
        destination: crate::deltaglider::ingest::Destination,
        bytes: u64,
    ) -> u64 {
        match destination {
            crate::deltaglider::ingest::Destination::Object => {
                self.storage_spool_bytes(bucket, bytes, false).await
            }
            crate::deltaglider::ingest::Destination::MultipartPart => 0,
        }
    }

    /// THE spool need of a file-streaming storage write of `bytes` into
    /// `bucket` (`parts`: from relay parts).
    async fn storage_spool_bytes(&self, bucket: &str, bytes: u64, parts: bool) -> u64 {
        self.storage
            .file_put_spool_bytes(bucket, bytes, parts)
            .await
    }

    /// The spool file for the buffered codec's source, taken WITHOUT waiting:
    /// the buffered PUT encodes under the deltaspace lock. A full budget is a
    /// retryable SlowDown. The buffered codec works on a reference of at most
    /// the spool threshold (16 MiB by default), so this file is small and the
    /// disk level does not gate it: the rule of the disk gate is "a body, a
    /// ciphertext or a reference LARGER than the threshold goes to a spool
    /// file".
    pub(crate) fn codec_source_spool_now(
        &self,
        bytes: usize,
    ) -> Result<crate::deltaglider::spool::Spool, EngineError> {
        self.spool.try_acquire(bytes as u64).map_err(spool_error)
    }

    /// THE disk-level gate of a write that wants spool space: at disk level
    /// high or critical (`disk_watch`), or with the budget nearly all
    /// reserved where the free space is no proof, an op that holds no spool
    /// yet (`held_mib` = 0) is refused with a retryable `Overloaded` that
    /// names the level. An op that holds a spool already runs to its end,
    /// and reads and deletes never ask. The reserving wrappers take the
    /// [`SpoolWriteAdmission`] this returns, so no write reserves without
    /// the gate's verdict; `held` is made from a spool, never from a number.
    pub(crate) fn admit_new_spool_write(
        &self,
        held: crate::deltaglider::spool::HeldSpool,
    ) -> Result<SpoolWriteAdmission, EngineError> {
        if held.mib() == 0 {
            self.spool.admit_new_write().map_err(spool_error)?;
        }
        Ok(SpoolWriteAdmission { held })
    }

    /// `spool_acquire` for an op that holds the admission's budget already
    /// (the relay parts of a multipart upload): it never waits for its own
    /// budget, and a budget that other requests use is `Overloaded`.
    pub(crate) async fn spool_acquire_beside_mib(
        &self,
        admission: SpoolWriteAdmission,
        bytes: u64,
    ) -> Result<crate::deltaglider::spool::Spool, EngineError> {
        self.with_spool_timeout(self.spool.acquire_beside_mib(admission.held.mib(), bytes))
            .await
    }

    /// `spool_acquire` for an op that may already hold a spool (`held`).
    pub(crate) async fn spool_acquire_beside(
        &self,
        admission: SpoolWriteAdmission,
        held: Option<&crate::deltaglider::spool::Spool>,
        bytes: u64,
    ) -> Result<crate::deltaglider::spool::Spool, EngineError> {
        let SpoolWriteAdmission { held: _ } = admission;
        self.with_spool_timeout(self.spool.acquire_beside(held, bytes))
            .await
    }

    /// A pair of spools in one permit for an op that already holds `held` (the streaming
    /// PUT's body spool): the pair is clamped so the op never waits for budget
    /// it holds itself. `None`: the budget is not free now, and a holder
    /// never waits (hold-and-wait deadlock, see `SpoolDir::reserve_within`);
    /// the caller goes on without the pair.
    pub(crate) async fn spool_acquire_pair_beside(
        &self,
        admission: SpoolWriteAdmission,
        held: &crate::deltaglider::spool::Spool,
        a: u64,
        b: u64,
    ) -> Result<
        Option<(
            crate::deltaglider::spool::Spool,
            crate::deltaglider::spool::Spool,
        )>,
        EngineError,
    > {
        let SpoolWriteAdmission { held: _ } = admission;
        match self
            .with_spool_timeout_io(self.spool.acquire_pair_beside(Some(held), a, b))
            .await?
        {
            Ok(pair) => Ok(Some(pair)),
            Err(e) if e.kind() == crate::deltaglider::spool::CONTENDED => Ok(None),
            Err(e) => Err(EngineError::Storage(StorageError::from(e))),
        }
    }

    /// Whether the codec passes `-a` (armor disabled) to xdelta3 (3.1+ only).
    pub fn codec_armor_disabled(&self) -> bool {
        self.codec.armor_disabled()
    }

    /// Does `bucket` show the backend's stored ETag as the ETag of its objects?
    pub fn presents_stored_etag(&self, bucket: &str) -> bool {
        self.storage.presents_stored_etag(bucket)
    }

    /// The ETag that the response of a write of `meta` into `bucket` names.
    /// A bucket that shows the stored ETag and a write that left no receipt
    /// is a bug: the answer is an error, never the MD5 that the bucket hides.
    pub fn written_etag(&self, bucket: &str, meta: &FileMetadata) -> Result<String, EngineError> {
        meta.written_etag(self.storage.presents_stored_etag(bucket))
            .ok_or_else(|| {
                EngineError::Storage(StorageError::S3(format!(
                    "the backend returned no ETag for the write of {bucket}/{}",
                    meta.original_name
                )))
            })
    }

    /// Returns the maximum object size in bytes.
    pub fn max_object_size(&self) -> u64 {
        self.max_object_size
    }

    /// Streaming-passthrough size ceiling (Phase B).
    pub fn max_passthrough_object_size(&self) -> u64 {
        self.max_passthrough_object_size
    }

    /// Encryption-mode label of the backend serving `bucket`
    /// (`transfer_plan::backend_supports_native_multipart` consumes this).
    pub fn multipart_storage_label(&self, bucket: &str) -> &'static str {
        self.storage.multipart_storage_label(bucket)
    }

    /// True when a streaming multipart copy to `bucket` stays memory-bounded:
    /// the backend must (a) NOT be a whole-object proxy-AES backend (the label
    /// gate) AND (b) write parts durably+incrementally (native multipart).
    /// A filesystem/buffering destination fails (b) and would otherwise retain
    /// the whole object in RAM on the "streaming" path — route it to spool.
    pub fn destination_supports_native_multipart(&self, bucket: &str) -> bool {
        crate::transfer_plan::backend_supports_native_multipart(
            self.storage.multipart_storage_label(bucket),
        ) && self.storage.supports_native_multipart(bucket)
    }

    /// True when a lite LIST of `bucket` carries trustworthy logical facts
    /// (real user_metadata + plaintext size/etag). False → parity must HEAD
    /// every key for ownership + logical size (S3, or an encrypting backend).
    pub fn lite_list_carries_logical_facts(&self, bucket: &str) -> bool {
        self.storage.lite_list_carries_logical_facts(bucket)
    }

    /// True when the two virtual buckets store into one real bucket (the
    /// router's storage identity: one name, or two names that alias one
    /// real bucket on one backend).
    pub fn same_storage(&self, a: &str, b: &str) -> bool {
        self.storage.storage_identity(a) == self.storage.storage_identity(b)
    }

    /// The fixed text when the name of `bucket` is listed in some bucket's
    /// `previous_locations` on any backend with a proxy key: no write to it
    /// ever succeeds (see [`crate::storage::StorageBackend::reserved_name`]).
    pub async fn reserved_name(&self, bucket: &str) -> Option<String> {
        self.storage.reserved_name(bucket).await
    }

    /// Why this node refuses writes to `bucket` now (the encryption
    /// witness), from memory; `None` when it writes.
    pub fn write_refusal(&self, bucket: &str) -> Option<String> {
        self.storage.write_refusal(bucket)
    }

    /// Return the number of entries in the reference cache (O(1) atomic read).
    pub fn cache_entry_count(&self) -> u64 {
        self.cache.entry_count()
    }

    /// Return the weighted size of the reference cache in bytes (O(1) atomic read).
    pub fn cache_weighted_size(&self) -> u64 {
        self.cache.weighted_size()
    }

    /// Return the configured maximum cache capacity in bytes.
    pub fn cache_max_capacity(&self) -> u64 {
        self.cache.max_capacity_bytes()
    }

    /// Return available codec semaphore permits.
    pub fn codec_available_permits(&self) -> usize {
        self.codec_semaphore.available_permits()
    }

    /// Borrow the metrics handle (None in tests). Lets transfer/replication
    /// code clone the `Arc<Metrics>` into part/object closures for counters.
    #[inline]
    pub fn metrics(&self) -> Option<&Arc<Metrics>> {
        self.metrics.as_ref()
    }

    /// Run a closure with the metrics if enabled (no-op in tests).
    #[inline]
    pub(super) fn with_metrics(&self, f: impl FnOnce(&Metrics)) {
        if let Some(m) = &self.metrics {
            f(m);
        }
    }

    /// Try to acquire a codec permit, returning `Overloaded` if all slots are busy.
    /// Use for PUT (fail fast — don't queue uploads holding large bodies in memory).
    pub(super) fn try_acquire_codec(
        &self,
    ) -> Result<tokio::sync::SemaphorePermit<'_>, EngineError> {
        self.codec_semaphore.try_acquire().map_err(|_| {
            EngineError::Overloaded("all delta codec slots busy — try again later".into())
        })
    }

    /// Wait for a codec permit with a timeout. Use for GET (users expect downloads to
    /// work even if they queue briefly behind other reconstructions).
    pub(super) async fn acquire_codec_timeout(
        &self,
        timeout: std::time::Duration,
    ) -> Result<tokio::sync::SemaphorePermit<'_>, EngineError> {
        if crate::deltaglider::spool::in_commit_scope() {
            debug_assert!(false, "a codec wait under a transfer's lock");
            return self.codec_semaphore.try_acquire().map_err(|_| {
                EngineError::Overloaded("no codec slot free — server too busy".into())
            });
        }
        match tokio::time::timeout(timeout, self.codec_semaphore.acquire()).await {
            Ok(Ok(permit)) => Ok(permit),
            Ok(Err(_closed)) => Err(EngineError::Overloaded("codec semaphore closed".into())),
            Err(_elapsed) => Err(EngineError::Overloaded(
                "timed out waiting for codec slot — server too busy".into(),
            )),
        }
    }
}

#[cfg(test)]
mod spool_threshold_tests {
    use super::*;

    #[test]
    fn the_default_is_16_mib_capped_at_max_object_size() {
        let mib = 1024 * 1024;
        assert_eq!(default_spool_threshold(100 * mib), 16 * mib);
        assert_eq!(default_spool_threshold(16 * mib), 16 * mib);
        assert_eq!(default_spool_threshold(8 * mib), 8 * mib);
    }

    /// The engine reads the env-only settings of the config it is built
    /// from (a rebuild takes a new snapshot), never the process env.
    #[tokio::test]
    async fn the_engine_takes_its_tuning_from_the_config() {
        use crate::storage::FilesystemBackend;
        let tmp = tempfile::tempdir().unwrap();
        let backend = Arc::new(
            FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
                .await
                .unwrap(),
        );
        let mut config = Config {
            max_object_size: (8 * 1024 * 1024).into(),
            ..Config::default()
        };
        let plain = DeltaGliderEngine::new_with_backend(backend.clone(), &config, None);
        assert_eq!(plain.spool_threshold(), 8 * 1024 * 1024);
        assert!(!plain.tuning().debug_headers);

        config.tuning = crate::config::RuntimeTuning::from_env(&|n: &str| match n {
            "DGP_SPOOL_THRESHOLD_BYTES" => Some("4096".into()),
            "DGP_DEBUG_HEADERS" => Some("true".into()),
            _ => None,
        });
        let tuned = DeltaGliderEngine::new_with_backend(backend, &config, None);
        assert_eq!(tuned.spool_threshold(), 4096);
        assert!(tuned.tuning().debug_headers);
    }
}
