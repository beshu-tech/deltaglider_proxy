// SPDX-License-Identifier: BUSL-1.1

//! Background usage scanner — computes prefix sizes asynchronously and caches results.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use parking_lot::RwLock;
use serde::Serialize;
use tracing::{debug, warn};

use crate::api::handlers::AppState;
use crate::storage::list_size_cache::ListedSize;
use crate::storage::StorageBackend as _;

/// Monotonic counter bumped after every completed usage-scan cache insert.
/// Sibling of `iam::IAM_VERSION` / `EXT_AUTH_VERSION`: lets integration tests
/// poll ``usage_scan` of GET /_/api/admin/versions` for a deterministic scan-refresh
/// barrier instead of blind `sleep(500ms)` polls (CLAUDE.md testability rule:
/// "future async state changes … should follow the same pattern: a monotonic
/// counter bumped after the new state is published"). Process-local: the
/// scanner is a per-instance cache (per the HA contract).
static USAGE_SCAN_VERSION: AtomicU64 = AtomicU64::new(0);

/// Bump the scan-refresh counter. Called after a scan's result is inserted
/// into the cache (success OR truncated — both are a settled cache entry).
/// Returns the new version.
pub fn bump_usage_scan_version() -> u64 {
    USAGE_SCAN_VERSION.fetch_add(1, Ordering::SeqCst) + 1
}

/// Current scan-refresh counter. Poll this to detect a completed scan.
pub fn current_usage_scan_version() -> u64 {
    USAGE_SCAN_VERSION.load(Ordering::SeqCst)
}

/// Cache TTL in seconds (5 minutes).
/// Cache TTL for usage-scan results. Default 5 minutes; quota tests
/// (and any operator who wants tighter enforcement) can shorten via
/// `DGP_USAGE_CACHE_TTL_SECS`. Lower values mean more frequent
/// re-scans on PUT/COPY but tighter quota enforcement after writes.
/// Read once, when the scanner is built.
fn cache_ttl_secs() -> i64 {
    crate::config::tuning::current().usage_cache_ttl_secs
}

/// Maximum number of entries in the usage cache. When exceeded, the oldest
/// entry (by `computed_at`) is evicted before inserting a new one.
const MAX_CACHE_ENTRIES: usize = 1000;

/// Maximum number of objects to process in a single scan. If the prefix
/// contains more objects than this, the result is truncated and marked
/// accordingly. The listing itself stops one key past the cap, so the cap
/// bounds the LIST requests and the memory of a scan, not only its result.
const MAX_SCAN_OBJECTS: usize = 100_000;

/// Usage scans that list at once, across every bucket and prefix. A
/// "Compute size" click per folder (or the quota fallback) waits for a slot
/// instead of starting one more recursive walk next to the others.
const MAX_CONCURRENT_SCANS: usize = 2;

/// How long a failed scan is remembered. A poll in this window gets the
/// failure instead of "no result yet", and the quota fallback does not start
/// the same failing scan again. It is longer than any client poll interval.
const FAILURE_TTL: std::time::Duration = std::time::Duration::from_secs(60);

/// The recent failures of background scans, by scan key. A failed scan
/// caches no result, so without this a poll could not tell a failure from
/// a scan that did not start yet: the client polled until its timeout, and
/// a poll that starts a scan when there is no result started a new full
/// scan on every poll. Shared by [`UsageScanner`] and the delta-efficiency
/// scanner.
pub(crate) struct ScanFailures {
    inner: RwLock<HashMap<String, (String, std::time::Instant)>>,
    ttl: std::time::Duration,
}

impl Default for ScanFailures {
    fn default() -> Self {
        Self::with_ttl(FAILURE_TTL)
    }
}

impl ScanFailures {
    pub(crate) fn with_ttl(ttl: std::time::Duration) -> Self {
        Self {
            inner: RwLock::new(HashMap::new()),
            ttl,
        }
    }

    /// Remember that the scan of `key` failed with `error`. Expired
    /// failures go at the same time, so the map stays small.
    pub(crate) fn record(&self, key: &str, error: String) {
        let now = std::time::Instant::now();
        let mut inner = self.inner.write();
        inner.retain(|_, (_, at)| now.duration_since(*at) < self.ttl);
        inner.insert(key.to_string(), (error, now));
    }

    /// Forget the failure of `key` (a new scan of it starts, or one ended well).
    pub(crate) fn clear(&self, key: &str) {
        self.inner.write().remove(key);
    }

    /// The error of the last scan of `key`, while it is recent.
    pub(crate) fn get(&self, key: &str) -> Option<String> {
        let inner = self.inner.read();
        let (error, at) = inner.get(key)?;
        (at.elapsed() < self.ttl).then(|| error.clone())
    }
}

/// Result of a prefix usage scan — sizes grouped by immediate child prefix.
///
/// Sizes follow the rule the rest of the UI uses for files: `total_size` and
/// `ChildUsage::size` are LOGICAL bytes — the original, pre-delta size a
/// client downloads. `stored_size` is the separate on-backend footprint
/// (deltas, passthrough objects and the `reference.bin` baselines).
#[derive(Clone, Serialize)]
pub struct UsageEntry {
    pub prefix: String,
    pub bucket: String,
    /// Logical (original) bytes of every object under the prefix.
    pub total_size: u64,
    /// Bytes stored on the backend, delta baselines included.
    pub stored_size: u64,
    pub total_objects: u64,
    pub children: HashMap<String, ChildUsage>,
    pub computed_at: DateTime<Utc>,
    /// Seconds since the entry was computed. Populated on read.
    pub age_seconds: i64,
    /// Seconds the entry is past its TTL; `0` while it is still fresh (never
    /// negative). Populated on read.
    pub stale_seconds: i64,
    /// True if the scan was truncated because the prefix contained more than
    /// `MAX_SCAN_OBJECTS` objects. The totals represent a lower bound.
    #[serde(default)]
    pub truncated: bool,
    /// True when the original size of some objects is not known to this
    /// proxy (a delta, or an encrypted object, that no request through this
    /// proxy has read or written since it started), so those objects count
    /// their stored size instead: smaller for a delta, slightly larger for an
    /// encrypted object. `total_size` is then approximate. The scan never
    /// sends a metadata request per object to find out.
    #[serde(default)]
    pub sizes_estimated: bool,
}

/// Size and object count for an immediate child prefix.
#[derive(Clone, Default, Debug, PartialEq, Serialize)]
pub struct ChildUsage {
    /// Logical (original) bytes.
    pub size: u64,
    /// Bytes stored on the backend, delta baselines included.
    pub stored_size: u64,
    pub objects: u64,
    /// Same meaning as [`UsageEntry::sizes_estimated`], for this child.
    pub sizes_estimated: bool,
}

/// Totals of one scan, before they become a cache entry. Pure output of
/// [`aggregate_usage`].
#[derive(Default, Debug, PartialEq)]
pub(crate) struct UsageTotals {
    pub total_size: u64,
    pub stored_size: u64,
    pub total_objects: u64,
    pub sizes_estimated: bool,
    pub children: HashMap<String, ChildUsage>,
}

/// The immediate child folder of `prefix` that `key` lives in, or `None`
/// when `key` sits directly under `prefix` (or outside it).
fn child_prefix_of(prefix: &str, key: &str) -> Option<String> {
    let relative = key.strip_prefix(prefix)?;
    let slash = relative.find('/')?;
    Some(format!("{}{}/", prefix, &relative[..slash]))
}

/// Fold listed objects and delta baselines into logical + stored totals,
/// grouped by immediate child prefix. Pure; unit-tested.
///
/// * `stored[i]` is the stored size of `objects[i]` as LISTED, taken before
///   the listing-size cache replaced `file_size` with the logical size (for
///   an encrypted object `stored_size()` would then report the plaintext).
/// * `sizes[i]` says whether the logical size of `objects[i]` is known. An
///   object whose size is not known counts its stored size for both totals
///   and sets `sizes_estimated` (on the total and on its child).
/// * A baseline (`(stored key, stored size)`, e.g. `fw/v1/reference.bin`) is
///   not a user object: it adds stored bytes, but no logical bytes and no
///   object. Objects and baselines follow the SAME prefix rule (plain string
///   prefix, like the listing that produced both).
/// * Additions saturate: a corrupt size near `u64::MAX` must not wrap a total
///   to a tiny value (the quota fallback compares against it).
pub(crate) fn aggregate_usage(
    prefix: &str,
    objects: &[(String, crate::types::FileMetadata)],
    stored: &[u64],
    sizes: &[ListedSize],
    baselines: &[(String, u64)],
) -> UsageTotals {
    let mut t = UsageTotals::default();
    for (i, (key, meta)) in objects.iter().enumerate() {
        if !key.starts_with(prefix) {
            continue;
        }
        let stored = stored.get(i).copied().unwrap_or_else(|| meta.stored_size());
        // A missing entry (callers pass one per object) is treated as unknown.
        let known = sizes.get(i).is_some_and(|s| s.is_known());
        let logical = if known { meta.file_size } else { stored };
        t.total_size = t.total_size.saturating_add(logical);
        t.stored_size = t.stored_size.saturating_add(stored);
        t.total_objects = t.total_objects.saturating_add(1);
        t.sizes_estimated |= !known;
        if let Some(child) = child_prefix_of(prefix, key) {
            let c = t.children.entry(child).or_default();
            c.size = c.size.saturating_add(logical);
            c.stored_size = c.stored_size.saturating_add(stored);
            c.objects = c.objects.saturating_add(1);
            c.sizes_estimated |= !known;
        }
    }
    for (key, size) in baselines {
        if !key.starts_with(prefix) {
            continue;
        }
        t.stored_size = t.stored_size.saturating_add(*size);
        // `fw/reference.bin` under `fw/` belongs to the scanned folder itself,
        // which the total already counts; it forms no child.
        if let Some(child) = child_prefix_of(prefix, key) {
            let c = t.children.entry(child).or_default();
            c.stored_size = c.stored_size.saturating_add(*size);
        }
    }
    t
}

/// The [`crate::deltaglider::SavingsTotals`] of a whole-bucket listing,
/// folded as the Refresh's walk (`api::admin::savings::scan_totals`) folds
/// them: every listed object (logical sizes resolved), and every
/// `reference.bin` baseline as stored bytes.
pub(crate) fn savings_totals(
    objects: &[(String, crate::types::FileMetadata)],
    baselines: &[(String, u64)],
) -> crate::deltaglider::SavingsTotals {
    let mut totals = crate::deltaglider::SavingsTotals::default();
    for (_, meta) in objects {
        totals.accumulate(meta);
    }
    for (key, size) in baselines {
        totals.accumulate(&crate::api::admin::savings::reference_metadata(key, *size));
    }
    totals
}

/// Seconds past the TTL for an entry of age `age`: `0` while fresh.
fn stale_seconds_for(age: i64, ttl: i64) -> i64 {
    (age - ttl).max(0)
}

/// Background usage scanner with in-memory cache and scan deduplication.
pub struct UsageScanner {
    cache: Arc<RwLock<HashMap<String, UsageEntry>>>,
    scanning: Arc<RwLock<HashSet<String>>>,
    /// Scans that failed a short time ago (see [`ScanFailures`]).
    failures: ScanFailures,
    /// `DGP_USAGE_CACHE_TTL_SECS`.
    ttl_secs: i64,
    /// [`MAX_CONCURRENT_SCANS`] permits; a scan lists only while it holds one.
    scan_slots: Arc<tokio::sync::Semaphore>,
}

impl Default for UsageScanner {
    fn default() -> Self {
        Self::new()
    }
}

/// RAII guard that removes a (bucket, prefix) key from
/// `UsageScanner.scanning` on drop, including drop on panic unwind.
/// Pre-fix the cleanup was an explicit `.remove()` at the end of the
/// scan future — unreachable on panic, leaving the dedup key stuck
/// permanently (E-P1-2).
struct ScanInProgressGuard {
    scanner: Arc<UsageScanner>,
    key: String,
}

impl Drop for ScanInProgressGuard {
    fn drop(&mut self) {
        self.scanner.scanning.write().remove(&self.key);
    }
}

impl UsageScanner {
    pub fn new() -> Self {
        Self {
            cache: Arc::new(RwLock::new(HashMap::new())),
            scanning: Arc::new(RwLock::new(HashSet::new())),
            failures: ScanFailures::default(),
            ttl_secs: cache_ttl_secs(),
            scan_slots: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_SCANS)),
        }
    }

    /// Build the cache key for a bucket/prefix pair.
    fn cache_key(bucket: &str, prefix: &str) -> String {
        format!("{}/{}", bucket, prefix)
    }

    /// Get a cached entry if it exists.
    /// Returns `None` if not cached.
    /// `age_seconds` / `stale_seconds` are filled in from the entry's age.
    pub fn get(&self, bucket: &str, prefix: &str) -> Option<UsageEntry> {
        let key = Self::cache_key(bucket, prefix);
        let cache = self.cache.read();
        if let Some(entry) = cache.get(&key) {
            let age = Utc::now()
                .signed_duration_since(entry.computed_at)
                .num_seconds();
            let mut result = entry.clone();
            result.age_seconds = age.max(0);
            result.stale_seconds = stale_seconds_for(age, self.ttl_secs);
            Some(result)
        } else {
            None
        }
    }

    /// Returns true if a scan for this bucket/prefix is already in progress.
    pub fn is_scanning(&self, bucket: &str, prefix: &str) -> bool {
        let key = Self::cache_key(bucket, prefix);
        self.scanning.read().contains(&key)
    }

    /// The error of the last scan of this bucket/prefix, when it failed a
    /// short time ago and no new scan runs.
    pub fn failure(&self, bucket: &str, prefix: &str) -> Option<String> {
        if self.is_scanning(bucket, prefix) {
            return None;
        }
        self.failures.get(&Self::cache_key(bucket, prefix))
    }

    /// Insert an entry into the cache, evicting the oldest entry if the cache
    /// exceeds `MAX_CACHE_ENTRIES`. Also removes entries older than 2x TTL
    /// to prevent stale data from lingering.
    fn insert_with_eviction(scanner: &UsageScanner, key: String, entry: UsageEntry) {
        let mut cache = scanner.cache.write();
        let stale_cutoff = Utc::now() - chrono::Duration::seconds(scanner.ttl_secs * 2);

        // Periodic cleanup: remove entries older than 2x TTL (10 minutes)
        cache.retain(|_, v| v.computed_at > stale_cutoff);

        // If still over capacity, evict the oldest entry by computed_at
        if cache.len() >= MAX_CACHE_ENTRIES {
            if let Some(oldest_key) = cache
                .iter()
                .min_by_key(|(_, v)| v.computed_at)
                .map(|(k, _)| k.clone())
            {
                cache.remove(&oldest_key);
            }
        }

        cache.insert(key, entry);
    }

    /// Get cached usage for a bucket/prefix. If not cached, triggers a background
    /// scan and returns `None` (the scan result will be available on next call).
    /// Used by quota checks — returns stale data rather than blocking on a scan.
    pub fn get_or_scan(
        self: &Arc<Self>,
        s3_state: &Arc<AppState>,
        bucket: &str,
        prefix: &str,
    ) -> Option<UsageEntry> {
        let cached = self.get(bucket, prefix);
        let needs_scan = cached.is_none() || cached.as_ref().is_some_and(|e| e.stale_seconds > 0);
        // A scan that failed a short time ago is not started again on every
        // write: the next one starts after the failure expires.
        if needs_scan && self.failure(bucket, prefix).is_none() {
            // Trigger background scan when no cache or cache is stale
            self.enqueue_scan(bucket.to_string(), prefix.to_string(), s3_state.clone());
        }
        cached
    }

    /// Enqueue a background scan for the given bucket/prefix.
    /// Returns `true` if a new scan was started, `false` if one is already running.
    pub fn enqueue_scan(
        self: &Arc<Self>,
        bucket: String,
        prefix: String,
        s3_state: Arc<AppState>,
    ) -> bool {
        let key = Self::cache_key(&bucket, &prefix);

        // Dedup: skip if already scanning this prefix
        {
            let mut scanning = self.scanning.write();
            if !scanning.insert(key.clone()) {
                debug!(
                    bucket = %bucket,
                    prefix = %prefix,
                    "Usage scan already in progress, skipping duplicate"
                );
                return false;
            }
        }
        self.failures.clear(&key);

        let scanner = Arc::clone(self);
        tokio::spawn(async move {
            debug!(bucket = %bucket, prefix = %prefix, "Starting usage scan");

            // E-P1-2: ensure the dedup key is removed from
            // `scanning` even if `do_scan` panics. Pre-fix the
            // cleanup at the bottom of this block was unreachable on
            // a panic unwind, so ANY panic anywhere in the scan
            // pipeline (storage backend, future poll, allocation
            // failure) left the (bucket, prefix) tuple permanently
            // marked as "in progress" until process restart. Future
            // calls returned None and never re-tried.
            //
            // The RAII guard runs `remove` on drop regardless of
            // whether the future completed normally, returned an
            // error, or unwound from a panic.
            let _scan_guard = ScanInProgressGuard {
                scanner: scanner.clone(),
                key: key.clone(),
            };
            Self::scan_and_publish(
                &scanner,
                &s3_state,
                &key,
                &bucket,
                &prefix,
                STAMP_REPEAT_WAIT,
            )
            .await;
            // _scan_guard drops here, removing the dedup key. Same
            // semantics as the pre-fix explicit `remove` call but
            // panic-safe.
        });

        true
    }

    /// The body of a scan task: scan, publish the snapshot at once, and
    /// when the scan was complete but not trusted (it ended inside a write,
    /// see [`crate::bucket_usage::scan_is_quiet`]) scan again after the
    /// writes in their window ended, publishing each result. The scan
    /// starts inside the write request that asked for it, so such a scan is
    /// common; the repeat gives a bucket with one writer after the other a
    /// trusted counter. A repeat is a full listing: at most
    /// [`STAMP_REPEATS`] extra listings per scan that a quota check
    /// triggers. A bucket that always has a write in its window keeps the
    /// first snapshot, as before.
    ///
    /// The scan slot is held for one listing only, never across the wait for
    /// the writes: other buckets' scans are not blocked by it. The caller
    /// holds the dedup key for the whole task.
    async fn scan_and_publish(
        scanner: &Arc<Self>,
        s3_state: &AppState,
        key: &str,
        bucket: &str,
        prefix: &str,
        repeat_wait: std::time::Duration,
    ) {
        let mut repeats = 0;
        loop {
            // Queued scans stay "scanning" (deduplicated) while they wait.
            let Ok(slot) = scanner.scan_slots.clone().acquire_owned().await else {
                return; // the semaphore is never closed
            };
            let result = Self::do_scan_stamping(s3_state, bucket, prefix, MAX_SCAN_OBJECTS).await;
            drop(slot);
            match result {
                Ok((entry, stamp)) => {
                    debug!(
                        bucket = %bucket,
                        prefix = %prefix,
                        total_size = entry.total_size,
                        total_objects = entry.total_objects,
                        children = entry.children.len(),
                        truncated = entry.truncated,
                        "Usage scan complete"
                    );
                    Self::insert_with_eviction(scanner, key.to_string(), entry);
                    // Publish: a scan settled (success OR truncated) — bump the
                    // refresh counter so test barriers (and future operators)
                    // can detect it deterministically instead of blind-sleeping.
                    crate::usage_scanner::bump_usage_scan_version();
                    let Some(usage) = s3_state.bucket_usage.as_deref() else {
                        return;
                    };
                    if stamp != Stamp::Declined || repeats >= STAMP_REPEATS {
                        return;
                    }
                    repeats += 1;
                    usage.wait_windows_closed(bucket, repeat_wait).await;
                }
                Err(e) => {
                    warn!(
                        bucket = %bucket,
                        prefix = %prefix,
                        error = %e,
                        "Usage scan failed"
                    );
                    // Recorded BEFORE the guard clears the dedup key, so a
                    // poll never sees "not scanning" without the failure.
                    scanner.failures.record(key, e);
                    crate::usage_scanner::bump_usage_scan_version();
                    return;
                }
            }
        }
    }

    /// Perform the actual scan: list the objects under the prefix and group by
    /// immediate child prefix. The listing stops one key past
    /// `MAX_SCAN_OBJECTS` (requests and memory stay bounded), and the result
    /// is then `truncated`.
    ///
    /// One lite listing of the prefix and nothing else: no request per
    /// object, no request per folder. The listing carries the baselines too.
    /// Logical sizes come from the listing (filesystem: exact, from the
    /// xattrs it reads anyway) or from the listing-size cache (S3); an object
    /// neither knows counts its stored size and marks the result estimated.
    #[cfg(test)]
    async fn do_scan(
        s3_state: &AppState,
        bucket: &str,
        prefix: &str,
    ) -> Result<UsageEntry, String> {
        Self::do_scan_capped(s3_state, bucket, prefix, MAX_SCAN_OBJECTS).await
    }

    /// [`Self::do_scan`] with the object cap as a parameter (tests lower it).
    #[cfg(test)]
    async fn do_scan_capped(
        s3_state: &AppState,
        bucket: &str,
        prefix: &str,
        max_objects: usize,
    ) -> Result<UsageEntry, String> {
        Ok(
            Self::do_scan_stamping(s3_state, bucket, prefix, max_objects)
                .await?
                .0,
        )
    }

    /// [`Self::do_scan_capped`], and whether the scan stamped the counter.
    async fn do_scan_stamping(
        s3_state: &AppState,
        bucket: &str,
        prefix: &str,
        max_objects: usize,
    ) -> Result<(UsageEntry, Stamp), String> {
        let engine = s3_state.engine.load();
        // A scan of the whole bucket can stamp the usage counter (below).
        // The ticket marks the scan start: a write that lands while the
        // scan runs is kept on top of the scan result.
        let usage = s3_state
            .bucket_usage
            .as_deref()
            .filter(|_| prefix.is_empty());
        let ticket = usage.map(|u| u.begin_scan(bucket));
        // One key past the cap tells whether the prefix goes on.
        let listing = engine
            .storage()
            .bulk_list_objects_with_baselines(bucket, prefix, None, Some(max_objects + 1))
            .await
            .map_err(|e| format!("bulk_list_objects failed: {e}"))?;
        let mut objects = listing.objects;

        let truncated = objects.len() > max_objects || listing.next_start_after.is_some();
        if truncated {
            warn!(
                bucket = %bucket,
                prefix = %prefix,
                total = objects.len(),
                limit = max_objects,
                "Scan truncated: prefix contains more objects than MAX_SCAN_OBJECTS"
            );
            objects.truncate(max_objects);
        }
        // Stored sizes as listed, before the cache swaps in logical sizes.
        let stored: Vec<u64> = objects.iter().map(|(_, m)| m.stored_size()).collect();
        let sizes = engine
            .storage()
            .resolve_listed_sizes(bucket, &mut objects, Default::default())
            .await;

        let totals = aggregate_usage(prefix, &objects, &stored, &sizes, &listing.baselines);
        let mut stamp = Stamp::NotApplicable;
        if let (Some(usage), Some(ticket)) = (usage, ticket) {
            // Only a complete, exact scan replaces the counter, as a
            // Refresh does: the quota check then trusts the counter (O(1))
            // instead of scanning the bucket again every TTL.
            if !truncated && !totals.sizes_estimated {
                let now = crate::replication::current_unix_seconds();
                let savings = savings_totals(&objects, &listing.baselines);
                // Only a quiet scan: a write that it may count twice must
                // not stamp the counter.
                match usage.overwrite_from_quiet_scan(ticket, &savings, now) {
                    Ok(true) => stamp = Stamp::Stamped,
                    Ok(false) => {
                        stamp = Stamp::Declined;
                        debug!(bucket = %bucket, "usage counter not stamped: a write changed the bucket or sat between its storage write and its record")
                    }
                    Err(e) => {
                        warn!(bucket = %bucket, error = %e, "usage counter not stamped by the scan")
                    }
                }
            }
        }
        let entry = UsageEntry {
            prefix: prefix.to_string(),
            bucket: bucket.to_string(),
            total_size: totals.total_size,
            stored_size: totals.stored_size,
            total_objects: totals.total_objects,
            children: totals.children,
            computed_at: Utc::now(),
            age_seconds: 0,
            stale_seconds: 0,
            truncated,
            sizes_estimated: totals.sizes_estimated,
        };
        Ok((entry, stamp))
    }
}

/// What a whole-bucket scan did to the usage counter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stamp {
    /// The counter now holds the scan's numbers as the trusted count.
    Stamped,
    /// The scan was complete and exact, but not quiet (a write changed the
    /// bucket, or sat between its storage write and its record).
    Declined,
    /// Not a whole-bucket scan, a partial one, or no counter.
    NotApplicable,
}

/// How often the scan of the quota check is repeated when it ended inside a
/// write ([`UsageScanner::scan_and_publish`]), and how long each repeat
/// waits for the writes in their window to end.
const STAMP_REPEATS: u32 = 2;
const STAMP_REPEAT_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// Request-count fixtures for the admin scans: an engine on a fake S3, and
/// raw objects written straight into the fake (no proxy metadata, no
/// listing facts, unknown to the listing-size cache).
#[cfg(test)]
pub(crate) mod test_support {
    use crate::deltaglider::{DeltaGliderEngine, DynEngine};
    use crate::storage::{DynStorageBackend, FakeS3};
    use futures::StreamExt;
    use std::sync::Arc;

    /// An engine on a new fake S3 with bucket `b`, and the fake's endpoint.
    pub(crate) async fn fake_s3_engine() -> (DynEngine, Arc<FakeS3>, String) {
        let (endpoint, fake) = crate::storage::fake_s3::start().await;
        let s3 = crate::storage::s3_test_support::for_test_endpoint(&endpoint);
        let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(s3);
        let engine = DeltaGliderEngine::new_with_backend(
            Arc::new(backend),
            &crate::config::Config::default(),
            None,
        );
        engine.create_bucket("b").await.unwrap();
        (engine, fake, endpoint)
    }

    /// An app state on a fake S3 with bucket `b` and a usage counter.
    pub(crate) async fn counted_state() -> (
        Arc<crate::api::handlers::AppState>,
        Arc<FakeS3>,
        String,
        Arc<crate::bucket_usage::BucketUsage>,
    ) {
        let (engine, fake, endpoint) = fake_s3_engine().await;
        let usage = Arc::new(crate::bucket_usage::BucketUsage::in_memory().unwrap());
        let engine = engine.with_bucket_usage(Some(usage.clone()));
        let mut state = Arc::try_unwrap(crate::api::handlers::AppState::for_tests(engine))
            .ok()
            .expect("a new state has one owner");
        state.bucket_usage = Some(usage.clone());
        (Arc::new(state), fake, endpoint, usage)
    }

    /// PUT `b/<key>` straight into the fake, past the proxy write path.
    pub(crate) async fn put_raw(endpoint: &str, key: &str, body: &[u8]) {
        put_raw_with(&reqwest::Client::new(), endpoint, key, body).await
    }

    async fn put_raw_with(http: &reqwest::Client, endpoint: &str, key: &str, body: &[u8]) {
        let status = http
            .put(format!("{endpoint}/b/{key}"))
            .body(body.to_vec())
            .send()
            .await
            .unwrap()
            .status();
        assert!(status.is_success(), "raw PUT {key}: {status}");
    }

    /// [`put_raw`] for many keys, 32 at a time, each with a 10-byte body.
    pub(crate) async fn put_raw_many(endpoint: &str, keys: impl IntoIterator<Item = String>) {
        // One client for all: `Client::new()` loads the TLS roots, about
        // 50 ms of CPU per PUT.
        let http = &reqwest::Client::new();
        futures::stream::iter(keys)
            .map(|key| async move { put_raw_with(http, endpoint, &key, b"0123456789").await })
            .buffer_unordered(32)
            .collect::<Vec<()>>()
            .await;
    }

    /// The LIST requests outside the listing-facts namespace.
    pub(crate) fn scope_lists(fake: &FakeS3) -> Vec<String> {
        fake.requests()
            .into_iter()
            .filter(|r| {
                r.starts_with("GET ")
                    && r.contains("list-type=2")
                    && !crate::storage::fake_s3::list_prefix(r).starts_with(".dg/")
            })
            .collect()
    }

    /// The LIST requests that read listing facts.
    pub(crate) fn facts_lists(fake: &FakeS3) -> usize {
        fake.requests()
            .iter()
            .filter(|r| {
                r.contains("list-type=2")
                    && crate::storage::fake_s3::list_prefix(r).starts_with(".dg/")
            })
            .count()
    }

    /// The object HEAD requests in bucket `b`.
    pub(crate) fn heads(fake: &FakeS3) -> usize {
        fake.requests()
            .iter()
            .filter(|r| r.starts_with("HEAD /b/"))
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_scan_version_is_monotonic() {
        // The refresh counter must be strictly monotonic across bumps so a
        // `wait_for_usage_scan_refresh(baseline)` barrier can detect completion
        // by `current > baseline` without false positives.
        let a = bump_usage_scan_version();
        let b = bump_usage_scan_version();
        let c = bump_usage_scan_version();
        assert!(b > a, "bump must strictly increase: a={a} b={b}");
        assert!(c > b, "bump must strictly increase: b={b} c={c}");
        // `>=` not `==`: the counter is a process-global static, so a concurrent
        // test bumping it between our last bump and this read is benign — it can
        // only have advanced past `c`, never regressed.
        assert!(current_usage_scan_version() >= c);
    }

    fn make_entry(bucket: &str, prefix: &str, size: u64, objects: u64) -> UsageEntry {
        UsageEntry {
            prefix: prefix.to_string(),
            bucket: bucket.to_string(),
            total_size: size,
            stored_size: size,
            total_objects: objects,
            children: HashMap::new(),
            computed_at: Utc::now(),
            age_seconds: 0,
            stale_seconds: 0,
            truncated: false,
            sizes_estimated: false,
        }
    }

    #[test]
    fn stale_seconds_is_zero_while_fresh_never_negative() {
        // Issue #92: a fresh entry reported `stale_seconds: -290`.
        assert_eq!(stale_seconds_for(10, 300), 0);
        assert_eq!(stale_seconds_for(300, 300), 0);
        assert_eq!(stale_seconds_for(301, 300), 1);
        let scanner = UsageScanner::new();
        UsageScanner::insert_with_eviction(&scanner, "b/".to_string(), make_entry("b", "", 1, 1));
        let r = scanner.get("b", "").unwrap();
        assert_eq!(r.stale_seconds, 0);
        assert!(r.age_seconds >= 0);
    }

    use crate::types::{FileMetadata, StorageInfo};

    fn delta(key: &str, original: u64, delta_size: u64) -> (String, FileMetadata) {
        let mut m = FileMetadata::fallback(
            key.rsplit('/').next().unwrap().to_string(),
            original,
            "etag".into(),
            Utc::now(),
            None,
            StorageInfo::delta_stub(delta_size),
        );
        // A resolved delta has its reference hash.
        if let StorageInfo::Delta { ref_sha256, .. } = &mut m.storage_info {
            *ref_sha256 = "abc".into();
        }
        (key.to_string(), m)
    }

    fn stub(key: &str, delta_size: u64) -> (String, FileMetadata) {
        let m = FileMetadata::fallback(
            key.rsplit('/').next().unwrap().to_string(),
            delta_size,
            "etag".into(),
            Utc::now(),
            None,
            StorageInfo::delta_stub(delta_size),
        );
        (key.to_string(), m)
    }

    fn plain(key: &str, size: u64) -> (String, FileMetadata) {
        let m = FileMetadata::fallback(
            key.rsplit('/').next().unwrap().to_string(),
            size,
            "etag".into(),
            Utc::now(),
            None,
            StorageInfo::Passthrough,
        );
        (key.to_string(), m)
    }

    fn known(objects: &[(String, FileMetadata)]) -> Vec<ListedSize> {
        objects
            .iter()
            .map(|(_, m)| {
                if m.is_unresolved_delta_stub() {
                    ListedSize::StoredOnly
                } else {
                    ListedSize::Listed
                }
            })
            .collect()
    }

    fn listed(objects: &[(String, FileMetadata)]) -> Vec<u64> {
        objects.iter().map(|(_, m)| m.stored_size()).collect()
    }

    /// Round-2 review: on a cache hit an encrypted object's `file_size`
    /// becomes the plaintext, so `stored_size()` would count plaintext as
    /// stored bytes. The listed (ciphertext) size is used instead.
    #[test]
    fn stored_bytes_are_the_listed_ones_even_after_a_cache_hit() {
        let mut enc = plain("e/a.bin", 1_000);
        enc.1.file_size = 972; // plaintext, set by the listing-size cache
        let t = aggregate_usage("", &[enc], &[1_000], &[ListedSize::Cached], &[]);
        assert_eq!(t.total_size, 972);
        assert_eq!(t.stored_size, 1_000);
        assert!(!t.sizes_estimated);
    }

    fn child(size: u64, stored_size: u64, objects: u64, sizes_estimated: bool) -> ChildUsage {
        ChildUsage {
            size,
            stored_size,
            objects,
            sizes_estimated,
        }
    }

    #[test]
    fn folder_size_is_logical_and_stored_includes_baselines() {
        // Issue #92: `firmware/` showed 230 B (the deltas) while the bucket
        // held 9 objects of about 3 MB each.
        let objects = vec![
            delta("firmware/v1/fw.tar", 3_000_000, 46),
            delta("firmware/v2/fw.tar", 3_100_000, 28_000),
            plain("firmware/README.md", 36),
            plain("top.txt", 10),
        ];
        let sizes = known(&objects);
        let refs = vec![("firmware/v1/reference.bin".to_string(), 3_000_000)];
        let t = aggregate_usage("", &objects, &listed(&objects), &sizes, &refs);
        assert_eq!(t.total_size, 3_000_000 + 3_100_000 + 36 + 10);
        assert_eq!(t.stored_size, 46 + 28_000 + 36 + 10 + 3_000_000);
        assert_eq!(t.total_objects, 4);
        assert!(!t.sizes_estimated);
        assert_eq!(
            t.children.get("firmware/"),
            Some(&child(
                3_000_000 + 3_100_000 + 36,
                46 + 28_000 + 36 + 3_000_000,
                3,
                false
            ))
        );
        assert_eq!(t.children.len(), 1, "top-level file forms no child");

        let t = aggregate_usage("firmware/", &objects, &listed(&objects), &sizes, &refs);
        assert_eq!(t.total_size, 3_000_000 + 3_100_000 + 36);
        assert_eq!(t.total_objects, 3);
        assert_eq!(
            t.children.get("firmware/v1/"),
            Some(&child(3_000_000, 46 + 3_000_000, 1, false))
        );
        assert_eq!(
            t.children.get("firmware/v2/"),
            Some(&child(3_100_000, 28_000, 1, false))
        );
    }

    #[test]
    fn baseline_of_the_scanned_folder_is_not_a_child() {
        let objects = vec![delta("fw/a.tar", 100, 5)];
        let refs = vec![("fw/reference.bin".to_string(), 100)];
        let t = aggregate_usage("fw/", &objects, &listed(&objects), &known(&objects), &refs);
        assert_eq!(t.stored_size, 105);
        assert!(t.children.is_empty(), "{:?}", t.children);
        let objects = vec![delta("a.tar", 100, 5)];
        let refs = vec![("reference.bin".to_string(), 100)];
        let t = aggregate_usage("", &objects, &listed(&objects), &known(&objects), &refs);
        assert_eq!(t.stored_size, 105);
        assert!(t.children.is_empty());
    }

    /// Review finding (round 2): baselines used a folder rule while objects
    /// used a string-prefix rule. One rule now: the prefix `fw` (no slash)
    /// covers `fw/…` and `fw2/…` for objects AND baselines alike.
    #[test]
    fn objects_and_baselines_follow_the_same_prefix_rule() {
        let objects = vec![delta("fw/a.tar", 100, 5), delta("fw2/b.tar", 200, 7)];
        let refs = vec![
            ("fw/reference.bin".to_string(), 100),
            ("fw2/reference.bin".to_string(), 200),
            ("other/reference.bin".to_string(), 999),
        ];
        let t = aggregate_usage("fw", &objects, &listed(&objects), &known(&objects), &refs);
        assert_eq!(t.total_size, 300);
        assert_eq!(t.stored_size, 5 + 7 + 100 + 200);
    }

    #[test]
    fn unknown_sizes_count_stored_bytes_and_flag_the_estimate() {
        let objects = vec![stub("d/a.tar", 46), delta("e/b.tar", 1000, 9)];
        let t = aggregate_usage("", &objects, &listed(&objects), &known(&objects), &[]);
        assert_eq!(t.total_size, 46 + 1000);
        assert!(t.sizes_estimated);
        assert!(t.children["d/"].sizes_estimated);
        assert!(
            !t.children["e/"].sizes_estimated,
            "only the folder with the unknown size"
        );
        // An object the cache resolved counts its logical size.
        let mut resolved = stub("d/a.tar", 46);
        resolved.1.file_size = 3_000;
        let t = aggregate_usage("", &[resolved], &[46], &[ListedSize::Cached], &[]);
        assert_eq!(t.total_size, 3_000);
        assert_eq!(t.stored_size, 46);
        assert!(!t.sizes_estimated);
    }

    #[test]
    fn sizes_saturate_instead_of_wrapping() {
        let objects = vec![plain("a", u64::MAX), plain("b", 5)];
        let t = aggregate_usage("", &objects, &listed(&objects), &known(&objects), &[]);
        assert_eq!(t.total_size, u64::MAX);
        assert_eq!(t.stored_size, u64::MAX);
    }

    #[test]
    fn test_get_returns_none_when_empty() {
        let scanner = UsageScanner::new();
        assert!(scanner.get("bucket", "").is_none());
    }

    #[test]
    fn test_get_returns_cached_entry() {
        let scanner = UsageScanner::new();
        let entry = make_entry("mybucket", "", 1024, 5);
        UsageScanner::insert_with_eviction(&scanner, "mybucket/".to_string(), entry);

        let result = scanner.get("mybucket", "");
        assert!(result.is_some());
        let r = result.unwrap();
        assert_eq!(r.total_size, 1024);
        assert_eq!(r.total_objects, 5);
    }

    #[test]
    fn test_get_stale_seconds_positive_when_expired() {
        let scanner = UsageScanner::new();
        let mut entry = make_entry("mybucket", "", 100, 1);
        // Backdate to 10 minutes ago (TTL is 5 min = 300s)
        entry.computed_at = Utc::now() - chrono::Duration::seconds(600);
        UsageScanner::insert_with_eviction(&scanner, "mybucket/".to_string(), entry);

        let result = scanner.get("mybucket", "").unwrap();
        // stale_seconds = age(600) - TTL(300) = 300
        assert!(
            result.stale_seconds >= 290,
            "stale_seconds should be ~300, got {}",
            result.stale_seconds
        );
    }

    #[test]
    fn test_cache_eviction_beyond_max_entries() {
        let scanner = UsageScanner::new();
        // Fill cache beyond MAX_CACHE_ENTRIES
        for i in 0..MAX_CACHE_ENTRIES + 5 {
            let entry = make_entry(&format!("bucket-{}", i), "", i as u64, 1);
            UsageScanner::insert_with_eviction(&scanner, format!("bucket-{}/", i), entry);
        }
        let cache = scanner.cache.read();
        assert!(
            cache.len() <= MAX_CACHE_ENTRIES,
            "Cache should be at or below max: {} > {}",
            cache.len(),
            MAX_CACHE_ENTRIES
        );
    }

    #[test]
    fn test_is_scanning_dedup() {
        let scanner = UsageScanner::new();
        // Mark as scanning
        scanner
            .scanning
            .write()
            .insert("mybucket/prefix/".to_string());
        assert!(scanner.is_scanning("mybucket", "prefix/"));
        assert!(!scanner.is_scanning("mybucket", "other/"));
    }

    #[test]
    fn test_insert_cleans_stale_entries() {
        let scanner = UsageScanner::new();
        // Insert an entry backdated beyond 2x TTL (should be cleaned)
        let mut stale = make_entry("stale", "", 100, 1);
        stale.computed_at = Utc::now() - chrono::Duration::seconds(scanner.ttl_secs * 3);
        UsageScanner::insert_with_eviction(&scanner, "stale/".to_string(), stale);

        // Insert a fresh entry — the stale one should be cleaned
        let fresh = make_entry("fresh", "", 200, 2);
        UsageScanner::insert_with_eviction(&scanner, "fresh/".to_string(), fresh);

        let cache = scanner.cache.read();
        assert!(
            cache.get("stale/").is_none(),
            "Stale entry should be cleaned"
        );
        assert!(cache.get("fresh/").is_some(), "Fresh entry should exist");
    }

    /// E-P1-2 regression: even when the scan future panics, the
    /// dedup key must be removed from `scanning`. Pre-fix the
    /// cleanup line at the bottom of the spawned future was
    /// unreachable on panic; the (bucket, prefix) tuple stayed
    /// permanently marked as "in progress" and ALL subsequent
    /// scans of that prefix returned `false` from `enqueue_scan`
    /// until process restart.
    ///
    /// The fix is the `ScanInProgressGuard` Drop impl. Test it by
    /// constructing the guard, simulating a panic via
    /// `std::panic::catch_unwind`, and verifying the key is gone
    /// after the unwind.
    #[test]
    fn scan_in_progress_guard_clears_dedup_key_on_panic() {
        let scanner = Arc::new(UsageScanner::new());
        let key = "bucket/prefix/".to_string();

        // Seed the scanning set as enqueue_scan would have.
        scanner.scanning.write().insert(key.clone());
        assert!(scanner.scanning.read().contains(&key));

        // Now simulate the panic-unwind path. The guard owns the
        // arc + key; when the closure panics, Rust unwinds and
        // drops the guard, which calls `remove`.
        let scanner_for_panic = Arc::clone(&scanner);
        let key_for_panic = key.clone();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _guard = ScanInProgressGuard {
                scanner: scanner_for_panic,
                key: key_for_panic,
            };
            panic!("simulated do_scan panic — Drop must still run");
        }));
        assert!(result.is_err(), "panic must propagate (caught here)");

        // Post-condition: the dedup key is gone, so a future
        // enqueue_scan of the same (bucket, prefix) would proceed.
        assert!(
            !scanner.scanning.read().contains(&key),
            "ScanInProgressGuard must clear dedup key on panic unwind"
        );
    }

    use super::test_support::{fake_s3_engine, put_raw, put_raw_many, scope_lists};

    /// Cockroach scan (limits #7): the cap applied after the whole prefix
    /// was listed into memory, so it bounded neither requests nor memory.
    #[tokio::test]
    async fn the_usage_scan_stops_listing_at_its_cap() {
        let (engine, fake, endpoint) = fake_s3_engine().await;
        put_raw_many(&endpoint, (0..3000).map(|i| format!("p/k-{i:05}.bin"))).await;
        let state = AppState::for_tests(engine);
        fake.clear();
        let entry = UsageScanner::do_scan_capped(&state, "b", "p/", 1000)
            .await
            .unwrap();
        let lists = scope_lists(&fake);
        assert!(
            lists.len() <= 2,
            "{} LIST requests for a cap of 1000 keys: {lists:?}",
            lists.len()
        );
        assert!(entry.truncated);
        assert_eq!(entry.total_objects, 1000);
    }

    /// Cockroach scan (ui.md G): every "Compute size" click started its own
    /// recursive walk, with no bound across prefixes.
    #[tokio::test]
    async fn usage_scans_run_a_bounded_number_at_once() {
        let (engine, fake, endpoint) = fake_s3_engine().await;
        for d in 0..6 {
            put_raw(&endpoint, &format!("d{d}/a.bin"), b"x").await;
        }
        fake.set_delay_ms("LIST", 200);
        let state = AppState::for_tests(engine);
        let scanner = Arc::new(UsageScanner::new());
        for d in 0..6 {
            assert!(scanner.enqueue_scan("b".into(), format!("d{d}/"), state.clone()));
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while (0..6).any(|d| scanner.is_scanning("b", &format!("d{d}/"))) {
            assert!(
                std::time::Instant::now() < deadline,
                "the scans never ended"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(
            fake.peak_in_flight("LIST") <= 2,
            "{} usage scans listed at once",
            fake.peak_in_flight("LIST")
        );
        assert!((0..6).all(|d| scanner.get("b", &format!("d{d}/")).is_some()));
    }

    /// A failed scan cached nothing and cleared its dedup key, so a poll
    /// read "no result, not scanning" and the client polled until its
    /// 5-minute timeout. The failure is now kept and answered.
    #[tokio::test]
    async fn a_failed_scan_is_remembered_until_the_next_scan() {
        let (engine, fake, endpoint) = fake_s3_engine().await;
        put_raw(&endpoint, "p/a.bin", b"x").await;
        let state = AppState::for_tests(engine);
        let scanner = Arc::new(UsageScanner::new());
        fake.fail("LIST", "", 503, "SlowDown", u32::MAX);
        assert!(scanner.enqueue_scan("b".into(), "p/".into(), state.clone()));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while scanner.is_scanning("b", "p/") {
            assert!(std::time::Instant::now() < deadline, "the scan never ended");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(scanner.get("b", "p/").is_none());
        let error = scanner.failure("b", "p/").expect("the failure is kept");
        assert!(!error.is_empty());
        assert!(scanner.failure("b", "other/").is_none());
        // The quota fallback does not start the failing scan again.
        let lists = scope_lists(&fake).len();
        assert!(scanner.get_or_scan(&state, "b", "p/").is_none());
        assert!(!scanner.is_scanning("b", "p/"));
        assert_eq!(scope_lists(&fake).len(), lists);
        // An explicit scan starts again and forgets the failure.
        assert!(scanner.enqueue_scan("b".into(), "p/".into(), state.clone()));
        assert!(scanner
            .failures
            .get(&UsageScanner::cache_key("b", "p/"))
            .is_none());
    }

    #[test]
    fn scan_failures_expire() {
        let failures = ScanFailures::with_ttl(std::time::Duration::from_millis(0));
        failures.record("k", "boom".into());
        assert_eq!(failures.get("k"), None);
        let failures = ScanFailures::default();
        failures.record("k", "boom".into());
        assert_eq!(failures.get("k").as_deref(), Some("boom"));
        failures.clear("k");
        assert_eq!(failures.get("k"), None);
    }
}

/// P6.5: the quota check's fallback scan of a bucket stamps the usage
/// counter, as a Refresh does, so the check trusts the counter (O(1))
/// afterwards instead of listing the bucket every TTL.
#[cfg(test)]
mod stamp_tests {
    use super::*;
    use crate::bucket_usage::BucketUsage;
    use crate::storage::FakeS3;

    async fn state(n: usize) -> (Arc<AppState>, Arc<BucketUsage>, Arc<FakeS3>) {
        let (st, usage, fake, _endpoint) = state_at(n).await;
        (st, usage, fake)
    }

    /// [`state`], and the fake's endpoint (for a write past the proxy).
    async fn state_at(n: usize) -> (Arc<AppState>, Arc<BucketUsage>, Arc<FakeS3>, String) {
        let (engine, fake, endpoint) = test_support::fake_s3_engine().await;
        let usage = Arc::new(BucketUsage::in_memory().unwrap());
        let engine = engine.with_bucket_usage(Some(usage.clone()));
        for i in 0..n {
            engine
                .store(
                    "b",
                    &format!("d/k-{i}.txt"),
                    b"0123456789",
                    None,
                    Default::default(),
                )
                .await
                .unwrap();
        }
        let mut st = Arc::try_unwrap(AppState::for_tests(engine)).ok().unwrap();
        st.bucket_usage = Some(usage.clone());
        (Arc::new(st), usage, fake, endpoint)
    }

    /// A write stores its object first and records its counter change a
    /// moment later. A scan that lists in that moment sees the object, and
    /// the journal has no change yet. Stamped, the scan's count and the
    /// writer's change would add up to a double count that no later scan
    /// repairs (the quota stays closed after a delete). The write sits in
    /// its window (the engine's object write lock), so the scan is not
    /// stamped; the write counts once; the next scan, with no write in its
    /// window, stamps.
    #[tokio::test]
    async fn a_scan_between_a_writes_commit_and_its_record_is_not_stamped() {
        let (st, usage, _fake, endpoint) = state_at(0).await;

        // The writer: holds the engine's object write lock (its window),
        // object stored, change not recorded.
        let writer = st
            .engine
            .load()
            .lock_object_write("b", "d/first.txt", crate::types::WriteOrigin::Client)
            .await;
        test_support::put_raw(&endpoint, "d/first.txt", &[7u8; 12_000]).await;

        // The scan runs right then.
        let entry = UsageScanner::do_scan(&st, "b", "").await.unwrap();
        assert_eq!(entry.stored_size, 12_000, "the scan listed the object");
        assert_eq!(
            usage.read("b").unwrap().and_then(|r| r.last_scan_at),
            None,
            "a scan that ended inside a write's window was stamped"
        );

        // The writer records its change and ends.
        let meta = st.engine.load().head("b", "d/first.txt").await.unwrap();
        usage.apply_net("b", None, Some(&meta), 0);
        drop(writer);
        let row = usage.read("b").unwrap().unwrap();
        assert_eq!(
            (row.object_count, row.stored_bytes),
            (1, 12_000),
            "the object was counted twice: {row:?}"
        );

        // With no write in its window, the next scan stamps the true count.
        UsageScanner::do_scan(&st, "b", "").await.unwrap();
        let row = usage.read("b").unwrap().unwrap();
        assert!(row.last_scan_at.is_some(), "{row:?}");
        assert_eq!((row.object_count, row.stored_bytes), (1, 12_000), "{row:?}");
    }

    /// The scan of the quota check starts inside the write that asked for
    /// it, so it often ends inside that write's window: it is repeated
    /// after the write, and the repeat stamps the exact count, whichever way
    /// the write and the first listing interleave.
    #[tokio::test]
    async fn a_scan_that_ends_inside_a_write_is_repeated_until_it_stamps() {
        let (st, usage, fake, endpoint) = state_at(0).await;
        let engine = st.engine.load_full();
        let writer = engine
            .lock_object_write("b", "d/first.txt", crate::types::WriteOrigin::Client)
            .await;
        test_support::put_raw(&endpoint, "d/first.txt", &[7u8; 12_000]).await;
        let scan = {
            let st = st.clone();
            tokio::spawn(async move {
                UsageScanner::scan_and_publish(
                    &st.usage_scanner,
                    &st,
                    "b/",
                    "b",
                    "",
                    STAMP_REPEAT_WAIT,
                )
                .await
            })
        };
        // The first listing is on its way; the write records and ends.
        fake.wait_for(|r| r.contains("list-type=2")).await;
        let meta = engine.head("b", "d/first.txt").await.unwrap();
        usage.apply_net("b", None, Some(&meta), 0);
        drop(writer);
        scan.await.unwrap();
        let row = usage.read("b").unwrap().unwrap();
        assert!(row.last_scan_at.is_some(), "{row:?}");
        assert_eq!((row.object_count, row.stored_bytes), (1, 12_000), "{row:?}");
    }

    /// A bucket that always has a write in its window is not scanned
    /// again and again: the scan is repeated [`STAMP_REPEATS`] times, then
    /// it keeps the snapshot and the counter stays untrusted.
    #[tokio::test]
    async fn the_repeats_of_a_scan_are_bounded() {
        let (st, usage, fake, _endpoint) = state_at(1).await;
        let engine = st.engine.load_full();
        let _held = engine
            .lock_object_write("b", "d/never-ends.txt", crate::types::WriteOrigin::Client)
            .await;
        let before = test_support::scope_lists(&fake).len();
        UsageScanner::scan_and_publish(
            &st.usage_scanner,
            &st,
            "b/",
            "b",
            "",
            std::time::Duration::from_millis(20),
        )
        .await;
        assert_eq!(
            test_support::scope_lists(&fake).len() - before,
            1 + STAMP_REPEATS as usize,
            "the scan and its repeats"
        );
        assert_eq!(usage.read("b").unwrap().and_then(|r| r.last_scan_at), None);
    }

    /// A bucket that is never stamped (a write is always in its window)
    /// publishes its snapshot after ONE scan, as the single scan did, and
    /// the scan slot is free while the task waits for the writes: the
    /// quota check, and the scans of other buckets, do not wait for the
    /// repeats.
    #[tokio::test]
    async fn the_first_snapshot_is_published_after_one_scan_and_the_slot_is_free() {
        let (st, _usage, fake, _endpoint) = state_at(1).await;
        let engine = st.engine.load_full();
        let _held = engine
            .lock_object_write("b", "d/never-ends.txt", crate::types::WriteOrigin::Client)
            .await;
        let task = {
            let st = st.clone();
            tokio::spawn(async move {
                UsageScanner::scan_and_publish(
                    &st.usage_scanner,
                    &st,
                    "b/",
                    "b",
                    "",
                    // Far longer than the test: the task is waiting.
                    std::time::Duration::from_secs(600),
                )
                .await
            })
        };
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
        while st.usage_scanner.get("b", "").is_none() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "no snapshot after the first scan"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(
            test_support::scope_lists(&fake).len(),
            1,
            "the snapshot came after more than one listing"
        );
        // The task waits for the writes, with no scan slot in its hand.
        // (The permit goes back right after the listing; poll for it.)
        while st.usage_scanner.scan_slots.available_permits() < MAX_CONCURRENT_SCANS {
            assert!(tokio::time::Instant::now() < deadline, "the slot is held");
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(!task.is_finished(), "the task is waiting for the writes");
        task.abort();
    }

    /// One writer after the other (the quota check of each PUT starts a
    /// scan): every scan ends between two writes, so every scan is stamped
    /// and the count is exact, also with a baseline (a delta-eligible
    /// file: reference.bin + delta, written under the deltaspace lock).
    #[tokio::test]
    async fn a_serial_writer_gets_a_stamped_exact_counter() {
        let (st, usage, _fake) = state(0).await;
        let engine = st.engine.load_full();
        let mut stored = 0u64;
        for i in 0..3 {
            engine
                .store(
                    "b",
                    &format!("run/build-{i}.zip"),
                    &vec![i as u8; 12_000],
                    None,
                    Default::default(),
                )
                .await
                .unwrap();
            UsageScanner::do_scan(&st, "b", "").await.unwrap();
            let row = usage.read("b").unwrap().unwrap();
            assert!(
                row.last_scan_at.is_some(),
                "write {i} was not stamped: {row:?}"
            );
            assert_eq!(row.object_count, i + 1, "{row:?}");
            let truth = engine.storage().total_size(Some("b")).await.unwrap();
            stored = row.stored_bytes;
            assert_eq!(stored, truth, "{row:?}");
        }
        assert!(stored > 0);
    }

    /// A write that is still uploading its body has stored nothing: it is
    /// in flight (the gate counts it) but not in its window, so it never
    /// blocks a stamp, however long it takes. Its later commit and record
    /// land on top of the stamped row.
    #[tokio::test]
    async fn a_write_that_is_uploading_does_not_block_the_stamp() {
        let (st, usage, _fake, endpoint) = state_at(1).await;
        let uploading = st.write_gate.begin_write("b");
        for i in 0..3 {
            UsageScanner::do_scan(&st, "b", "").await.unwrap();
            let row = usage.read("b").unwrap().unwrap();
            assert!(
                row.last_scan_at.is_some(),
                "scan {i} was not stamped: {row:?}"
            );
            assert_eq!(row.object_count, 1, "{row:?}");
        }
        // The upload ends: the commit and the record land on the stamped row.
        let lock = st
            .engine
            .load()
            .lock_object_write("b", "d/late.txt", crate::types::WriteOrigin::Client)
            .await;
        test_support::put_raw(&endpoint, "d/late.txt", b"0123456789").await;
        let meta = st.engine.load().head("b", "d/late.txt").await.unwrap();
        usage.apply_net("b", None, Some(&meta), 0);
        drop(lock);
        drop(uploading);
        let row = usage.read("b").unwrap().unwrap();
        assert_eq!(row.object_count, 2, "{row:?}");
        assert!(row.last_scan_at.is_some(), "{row:?}");
        // And the next scan agrees with the counter.
        UsageScanner::do_scan(&st, "b", "").await.unwrap();
        let again = usage.read("b").unwrap().unwrap();
        assert_eq!(
            (again.object_count, again.stored_bytes),
            (row.object_count, row.stored_bytes)
        );
    }

    #[tokio::test]
    async fn a_whole_bucket_scan_stamps_the_counter() {
        let (st, usage, _fake) = state(3).await;
        assert_eq!(usage.read("b").unwrap().unwrap().last_scan_at, None);
        let entry = UsageScanner::do_scan(&st, "b", "").await.unwrap();
        assert!(!entry.truncated && !entry.sizes_estimated);
        let row = usage.read("b").unwrap().unwrap();
        assert!(row.last_scan_at.is_some(), "{row:?}");
        assert_eq!(row.object_count, 3, "{row:?}");
        assert_eq!(row.logical_bytes, entry.total_size, "{row:?}");
        assert_eq!(row.stored_bytes, entry.stored_size, "{row:?}");
    }

    /// A write that lands while the scan lists is kept on top of the
    /// scan's totals (the scan may or may not have listed it).
    #[tokio::test]
    async fn a_write_during_the_scan_is_kept() {
        let (st, usage, fake) = state(2).await;
        fake.set_delay_ms("LIST", 300);
        let scan = {
            let st = st.clone();
            tokio::spawn(async move { UsageScanner::do_scan(&st, "b", "").await })
        };
        // The scan holds its ticket before its LIST is answered.
        fake.wait_for(|r| r.contains("list-type=2")).await;
        st.engine
            .load()
            .store("b", "d/late.txt", b"0123456789", None, Default::default())
            .await
            .unwrap();
        scan.await.unwrap().unwrap();
        let row = usage.read("b").unwrap().unwrap();
        // The bucket changed during the scan: the scan may have counted the
        // write AND its delta, so it does not stamp the counter (the quota
        // check scans again after the TTL). The write is still counted once.
        assert_eq!(row.last_scan_at, None, "{row:?}");
        assert_eq!(
            row.object_count, 3,
            "the write was lost or counted twice: {row:?}"
        );
        // The next quiet scan stamps.
        UsageScanner::do_scan(&st, "b", "").await.unwrap();
        let row = usage.read("b").unwrap().unwrap();
        assert!(row.last_scan_at.is_some(), "{row:?}");
        assert_eq!(row.object_count, 3, "{row:?}");
    }

    /// A truncated scan, or one of a folder, never replaces the counter.
    #[tokio::test]
    async fn a_partial_scan_keeps_the_counter() {
        let (st, usage, _fake) = state(3).await;
        let entry = UsageScanner::do_scan_capped(&st, "b", "", 2).await.unwrap();
        assert!(entry.truncated);
        assert_eq!(usage.read("b").unwrap().unwrap().last_scan_at, None);
        UsageScanner::do_scan(&st, "b", "d/").await.unwrap();
        assert_eq!(usage.read("b").unwrap().unwrap().last_scan_at, None);
    }
}
