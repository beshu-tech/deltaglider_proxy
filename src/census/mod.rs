// SPDX-License-Identifier: BUSL-1.1

//! The bucket census: per-bucket running totals, the O(1) "how big is
//! this bucket".
//!
//! S3 has no protocol call for bucket size; the only primitive is an O(n)
//! `ListObjectsV2` sweep. Ceph/B2 show a precise number instantly because
//! the backend keeps a *running counter* updated on every write/delete. DGP
//! is the only layer that sees every mutation, so it keeps the same counter
//! here, and in LOGICAL (pre-delta) bytes too, which a backend cannot report.
//!
//! Maintained inline at the engine `store()`/`delete()` choke point. A
//! `scan` job overwrites a bucket's row with a full-scan ground truth.
//!
//! ## Where it lives
//!
//! In the node-local jobs DB (`deltaglider_jobs.db`, table `census`), never
//! in the synced config DB: increments on two instances do not compose
//! under the whole-file compare-and-swap of the config sync. Per instance,
//! approximate across a fleet, reconciled by a scan. The census has its own
//! connection to that file, so a write never waits for a job's statement
//! and the lock order below stays local. No jobs DB (its key does not open
//! it): no census, and the quota is not enforced.

use crate::deltaglider::savings::SavingsTotals;
use crate::types::{FileMetadata, StorageInfo};
use dashmap::DashMap;
use rusqlite::{params, Connection};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tracing::{debug, warn};

pub mod scan;
mod snapshot;
#[cfg(test)]
pub(crate) mod test_support;
pub(crate) use snapshot::SNAPSHOT_SCHEMA;
pub use snapshot::{Measured, Snapshot};

/// The census table, in the jobs DB. `last_scan_at`: see [`CensusRow`];
/// `baselined`: a scan ever set the row (a negative column is a miscount).
pub(crate) const CENSUS_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS census (
    bucket        TEXT PRIMARY KEY,
    object_count  INTEGER NOT NULL DEFAULT 0,
    logical_bytes INTEGER NOT NULL DEFAULT 0,
    stored_bytes  INTEGER NOT NULL DEFAULT 0,
    last_scan_at  INTEGER,
    baselined     INTEGER NOT NULL DEFAULT 0
);";

/// The usage DB of releases before the census, beside the jobs DB. Its
/// rows move into the census once, then the file goes.
fn legacy_usage_db_path(jobs_db: &Path) -> std::path::PathBuf {
    jobs_db.with_file_name("deltaglider_usage.db")
}

/// One bucket's running totals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CensusRow {
    pub object_count: u64,
    pub logical_bytes: u64,
    pub stored_bytes: u64,
    /// Unix secs of the last full scan during which the bucket did not
    /// change (the counter is then exact, and the quota gate trusts it).
    /// `None`: never scanned, the last scan was busy, or a write since then
    /// changed the bucket by an unknown amount.
    pub last_scan_at: Option<i64>,
}

/// Savings % from a logical/stored pair — the ONE clamp (0..=99.99, "100%"
/// never reaches the UI). Mirrors `SavingsTotals::savings_percentage`; `None`
/// when nothing is measurable. Used by both the per-bucket counter endpoint and
/// the aggregate `/_/stats`.
pub fn savings_pct(logical_bytes: u64, stored_bytes: u64) -> Option<f64> {
    if logical_bytes == 0 {
        return None;
    }
    Some(((1.0 - stored_bytes as f64 / logical_bytes as f64) * 100.0).clamp(0.0, 99.99))
}

/// What the quota check of a bucket counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuotaUse {
    /// The stored bytes; `None` = nothing known, the write goes through.
    pub used: Option<u64>,
    /// No trusted row, and no snapshot younger than the TTL: ask for a scan.
    pub wants_scan: bool,
}

/// PURE: THE quota rule. A stamped row is the count. Otherwise the row
/// holds only the writes since the counter started (data from before is
/// missing), so the larger of the row and the newest whole-bucket snapshot
/// counts, and a scan is due when the snapshot is missing or older than
/// `ttl_secs`.
pub fn quota_used_from(
    row: Option<&CensusRow>,
    snapshot: Option<&Snapshot>,
    now: i64,
    ttl_secs: i64,
) -> QuotaUse {
    if let Some(r) = row.filter(|r| r.last_scan_at.is_some()) {
        return QuotaUse {
            used: Some(r.stored_bytes),
            wants_scan: false,
        };
    }
    let counted = row.map(|r| r.stored_bytes);
    let scanned = snapshot.map(|s| s.totals.stored_bytes);
    QuotaUse {
        used: counted.max(scanned),
        wants_scan: snapshot.is_none_or(|s| now.saturating_sub(s.scanned_at) >= ttl_secs),
    }
}

impl CensusRow {
    /// This row's savings % (see [`savings_pct`]).
    pub fn savings_pct(&self) -> Option<f64> {
        savings_pct(self.logical_bytes, self.stored_bytes)
    }
}

/// The (count, logical, stored) delta a single object contributes, signed.
///
/// Mirrors [`SavingsTotals::accumulate`] EXACTLY so the inline counter and the
/// whole-bucket scan can never diverge by interpretation: a Reference is on-disk
/// bytes only (not user-visible → no count, no logical); a Delta stores its
/// `delta_size`; a Passthrough stores its `file_size`. `sign` is +1 on create,
/// -1 on delete.
pub fn usage_delta_for(meta: &FileMetadata, sign: i8) -> (i64, i64, i64) {
    let s = sign as i64;
    match &meta.storage_info {
        // reference.bin is internal: stored bytes only, never counted/logical.
        StorageInfo::Reference { .. } => (0, 0, s * meta.file_size as i64),
        StorageInfo::Delta { delta_size, .. } => {
            (s, s * meta.file_size as i64, s * *delta_size as i64)
        }
        StorageInfo::Passthrough => (s, s * meta.file_size as i64, s * meta.file_size as i64),
    }
}

/// The per-instance usage counter DB.
///
/// Writes never touch SQLite from the caller's thread. Each `apply_*` folds
/// its delta into a sharded in-process pending map (`DashMap` — per-bucket
/// shard lock, never a global lock), so the S3 PUT/DELETE path cannot block
/// on the DB (#85). A background flush (`spawn_periodic_blocking` in
/// `main.rs`) drains the pending map into SQLite; `overwrite_from_scan`
/// and reads synchronise against pending explicitly:
///
/// - `read`/`read_all` merge pending deltas OVER the stored row, so a read
///   is exact even before a flush.
/// - `overwrite_from_scan` (Rescan) replaces the row with the scan totals
///   plus the deltas journaled since `begin_scan`: stale deltas from before
///   the scan are superseded, writes during the scan are kept.
///
/// Durability is unchanged from the old write-through shape: this DB is a
/// best-effort derived counter (WAL + `synchronous=NORMAL`, failures are
/// warn-and-continue, drift is repairable by Rescan). A crash now loses at
/// most the un-flushed pending map — the same class of loss a power cut
/// already caused, just with a slightly larger window.
pub struct Census {
    conn: Mutex<Connection>,
    /// Un-flushed net deltas keyed by bucket, plus the journal of each
    /// whole-bucket scan that runs on the bucket.
    pending: DashMap<String, Pending>,
    /// Source of [`ScanTicket`] ids.
    next_scan: AtomicU64,
    /// Woken when a [`WriteWindow`] ends ([`Self::wait_windows_closed`]).
    window_closed: tokio::sync::Notify,
    /// When the quota check last asked for a scan of each bucket.
    quota_scans: Mutex<std::collections::HashMap<String, std::time::Instant>>,
}

/// A signed (count, logical, stored) delta — the triple `apply_delta` takes.
type Triple = (i64, i64, i64);

fn add(t: &mut Triple, (c, l, s): Triple) {
    t.0 += c;
    t.1 += l;
    t.2 += s;
}

/// One bucket's entry in the pending map.
#[derive(Default)]
struct Pending {
    /// Not yet flushed to SQLite.
    delta: Triple,
    /// A write with an unknown net change skipped its delta: the row needs
    /// a Rescan. Not yet flushed (the flush clears `last_scan_at`).
    recount: bool,
    /// Per running scan (ticket id): every change since that scan started,
    /// flushed or not. One shard lock guards all fields, so a change can
    /// never reach one and miss the other.
    scans: Vec<(u64, Journal)>,
    /// Writes of this bucket between their first storage write and the
    /// record of their change ([`WriteWindow`]). In the same entry as the
    /// delta and the journals, so a scan reads it in the same critical
    /// section that cuts them.
    windows: u32,
}

impl Pending {
    /// Nothing in the entry: it can go.
    fn is_idle(&self) -> bool {
        self.scans.is_empty() && self.delta == (0, 0, 0) && !self.recount && self.windows == 0
    }
}

/// The changes of a bucket since one whole-bucket scan started.
#[derive(Debug, Default, Clone, Copy)]
struct Journal {
    delta: Triple,
    /// A change was recorded. A put and a delete of one key net to zero,
    /// but the listing may have seen the object between them.
    changed: bool,
    /// A write during the scan skipped its delta: the scan result cannot
    /// be stamped as a full count.
    recount: bool,
}

/// A whole-bucket scan in flight, from [`Census::begin_scan`]. Consumed by
/// [`Census::overwrite_from_scan`]; a dropped ticket (failed scan)
/// removes its journal.
pub struct ScanTicket<'a> {
    db: &'a Census,
    bucket: String,
    id: u64,
    consumed: bool,
}

/// THE rule for a scan result to be stamped as the trusted counter
/// (`last_scan_at`): the bucket did not change while the scan ran (the
/// journal is empty), AND no write sits between its storage write and the
/// record of its change when the scan ends (`writes_in_window`).
///
/// A write stores its object first and records its change a moment later.
/// A scan that lists in between sees the object, finds an empty journal, and
/// would be stamped; the writer's change then lands on top and the object
/// is counted twice (or, for a delete, the change lands after a scan that
/// no longer lists the object, and it is counted too few), with no later
/// scan to repair it.
///
/// Only that window matters. The window is the whole hold of the object
/// write lock or the deltaspace lock (a copy holds the lock of its
/// destination while it reads its source). A client write that is still
/// receiving its body holds no lock and has stored nothing, and a write
/// that has recorded its change is in the pending delta or the journal;
/// neither blocks a stamp. A write that
/// entered and left the window during the scan recorded its change during
/// the scan, so the journal has it. The count is read in the same critical
/// section that cuts the journal ([`Census::cut_scan`]), so a write
/// cannot record between the two.
pub(crate) fn scan_is_quiet(journal_is_empty: bool, writes_in_window: u32) -> bool {
    journal_is_empty && writes_in_window == 0
}

/// A write between its first storage write and the record of its change.
/// Made by [`Census::open_write_window`] BEFORE the storage write (the
/// object is visible to a listing from the write on), and dropped after the
/// record. The engine holds one inside every object write lock and every
/// deltaspace lock, which is where every storage write and its record sit.
/// It spans the whole hold of the lock, so it is wider than the span from
/// the storage write to the record: a copy holds its destination lock while
/// it reads its source, and counts for that time too.
#[must_use = "the window ends when the guard drops"]
pub struct WriteWindow {
    /// `None`: a bucket the counter skips.
    open: Option<(Arc<Census>, String)>,
}

impl Drop for WriteWindow {
    fn drop(&mut self) {
        let Some((db, bucket)) = self.open.take() else {
            return;
        };
        if let Some(mut p) = db.pending.get_mut(&bucket) {
            p.windows = p.windows.saturating_sub(1);
        }
        db.pending.remove_if(&bucket, |_, p| p.is_idle());
        db.window_closed.notify_waiters();
    }
}

/// A test hook at the two ends of the cut of a scan.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CutStep {
    BeforeCut,
    AfterCut,
}

#[cfg(test)]
thread_local! {
    /// Counter changes recorded on this thread with no write in a window.
    /// The engine tests assert that it stays 0 across the write paths
    /// (`every_counter_change_of_the_engine_is_recorded_in_a_window`).
    pub(crate) static UNWINDOWED_CHANGES: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn note_unwindowed(windows: u32) {
    if windows == 0 {
        UNWINDOWED_CHANGES.with(|c| c.set(c.get() + 1));
    }
}

#[cfg(test)]
type CutHook = Box<dyn FnMut(CutStep)>;

#[cfg(test)]
thread_local! {
    static CUT_HOOK: std::cell::RefCell<Option<CutHook>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn cut_hook(step: CutStep) {
    // Taken out while it runs: a hook that scans again does not re-enter.
    if let Some(mut hook) = CUT_HOOK.with(|h| h.borrow_mut().take()) {
        hook(step);
        CUT_HOOK.with(|h| *h.borrow_mut() = Some(hook));
    }
}

impl Drop for ScanTicket<'_> {
    fn drop(&mut self) {
        if !self.consumed {
            self.db.end_scan(&self.bucket, self.id);
        }
    }
}

impl Census {
    fn with_conn(conn: Connection) -> Self {
        Self {
            conn: Mutex::new(conn),
            pending: DashMap::new(),
            next_scan: AtomicU64::new(0),
            window_closed: tokio::sync::Notify::new(),
            quota_scans: Mutex::default(),
        }
    }

    /// Open the census on the jobs DB at `jobs_db` (already opened and
    /// migrated by `JobsDb::open_live`, so `key` is its key now), and move
    /// the rows of the old usage DB in once.
    ///
    /// PERF: every object PUT/DELETE folds a delta into the pending map, and
    /// the flush commits them. The jobs DB is in WAL mode; this connection
    /// commits with `synchronous = NORMAL`, like the job tables: a power
    /// loss can drop the last flush, which the next scan repairs.
    pub fn open(jobs_db: &Path, key: &str) -> Result<Self, crate::config_db::ConfigDbError> {
        let (conn, _) = crate::config_db::open_encrypted(
            jobs_db,
            key,
            "Cannot decrypt the jobs database for the census",
        )?;
        let _ = conn.pragma_update(None, "synchronous", "NORMAL");
        conn.execute_batch(CENSUS_SCHEMA)?;
        conn.execute_batch(snapshot::SNAPSHOT_SCHEMA)?;
        adopt_legacy_usage_db(&conn, &legacy_usage_db_path(jobs_db));
        Ok(Self::with_conn(conn))
    }

    /// In-memory instance for tests.
    #[cfg(test)]
    pub fn in_memory() -> Result<Self, rusqlite::Error> {
        let conn = crate::sqlite_open::open_in_memory()?;
        conn.execute_batch(CENSUS_SCHEMA)?;
        conn.execute_batch(snapshot::SNAPSHOT_SCHEMA)?;
        Ok(Self::with_conn(conn))
    }

    /// Apply a signed delta to a bucket's counters (upsert: creates the row on
    /// first flush). Counters are stored signed and clamped at 0 on read so a
    /// transient out-of-order delta can never surface a negative size.
    ///
    /// PERF (#85): folds into the pending map — a per-bucket shard lock, never
    /// a global mutex and never SQLite — so the S3 PUT/DELETE path cannot
    /// block. The background flush persists it (see `flush_pending`).
    pub fn apply_delta(&self, bucket: &str, d_count: i64, d_logical: i64, d_stored: i64) {
        if d_count == 0 && d_logical == 0 && d_stored == 0 {
            return;
        }
        let d = (d_count, d_logical, d_stored);
        let mut e = self.pending.entry(bucket.to_string()).or_default();
        #[cfg(test)]
        note_unwindowed(e.windows);
        add(&mut e.delta, d);
        for (_, journal) in e.scans.iter_mut() {
            add(&mut journal.delta, d);
            journal.changed = true;
        }
    }

    /// Mark a bucket's row for a Rescan: a write changed the bucket by an
    /// unknown amount (its prior-object read failed) and recorded no delta.
    /// The flush clears `last_scan_at`, so the row reads as not scanned: the
    /// UI asks for a Rescan and the quota gate stops trusting the row.
    /// Like `apply_delta`, never touches SQLite.
    pub fn mark_for_recount(&self, bucket: &str) {
        if is_transient_bucket(bucket) {
            return;
        }
        let mut e = self.pending.entry(bucket.to_string()).or_default();
        #[cfg(test)]
        note_unwindowed(e.windows);
        e.recount = true;
        for (_, journal) in e.scans.iter_mut() {
            journal.recount = true;
        }
    }

    /// Apply one object's create (+1) or delete (-1) via [`usage_delta_for`].
    pub fn apply_object(&self, bucket: &str, meta: &FileMetadata, sign: i8) {
        let (dc, dl, ds) = usage_delta_for(meta, sign);
        self.apply_delta(bucket, dc, dl, ds);
    }

    /// Drain the pending map into SQLite. Called by the background flush task
    /// (main.rs) and by [`Self::overwrite_from_scan`] before it replaces a
    /// row — the scan is ground truth, so stale deltas must land first and
    /// then be superseded, not lost or double-applied.
    ///
    /// Each drained bucket is one `INSERT ... ON CONFLICT DO UPDATE` under the
    /// connection mutex — the same statement the write-through path used, so
    /// the negative-detection WARN fires exactly as before. Failures are
    /// warn-and-drop per the best-effort contract... EXCEPT here the delta is
    /// re-queued (pushed back into pending) so a transient SQLite error does
    /// not silently lose counts a caller believed applied.
    pub fn flush_pending(&self) {
        // Hold the connection lock ACROSS the drain and the upserts. A
        // concurrent `read` takes the same lock first, so it can never
        // observe the interval where a delta has left `pending` but has not
        // yet landed in SQLite. Lock order is conn → pending everywhere
        // (`read`, `read_all`, this), so there is no inverse to deadlock on.
        let conn = self.conn.lock().unwrap();
        // Two-phase drain: a DashMap iterator holds each shard's READ lock, so
        // calling remove() on the same key inside the iteration deadlocks.
        // Collect keys first (locks released after the collect), then remove
        // each — a delta folded in between phases is simply flushed early,
        // which is harmless (flush is only the point deltas become durable).
        let keys: Vec<String> = self.pending.iter().map(|e| e.key().clone()).collect();
        let drained: Vec<(String, Triple, bool)> = keys
            .into_iter()
            .filter_map(|k| self.take_delta(&k).map(|(d, recount)| (k, d, recount)))
            .filter(|(_, d, recount)| *d != (0, 0, 0) || *recount)
            .collect();
        if drained.is_empty() {
            return;
        }
        let drained_len = drained.len();
        let mut flushed_ok = 0usize;
        for (bucket, delta, recount) in drained {
            match Self::flush_one(&conn, &bucket, delta, recount) {
                Ok(()) => flushed_ok += 1,
                Err(e) => {
                    // Re-queue: the caller's apply_delta already "succeeded"
                    // in-memory; dropping here would silently lose it.
                    warn!("census: flush failed for '{}': {} (re-queued)", bucket, e);
                    // Not through apply_delta: the scan journals hold
                    // this delta already.
                    let mut e = self.pending.entry(bucket).or_default();
                    add(&mut e.delta, delta);
                    e.recount |= recount;
                }
            }
        }
        debug!(
            "census: flush drained {} bucket delta(s), {} re-queued on failure, {} still pending",
            drained_len,
            drained_len - flushed_ok,
            self.pending.len()
        );
    }

    /// One drained bucket: the recount mark, then the delta upsert (with
    /// the negative-detection WARN). In this order a failure re-queues
    /// nothing that landed: the mark is idempotent, and the upsert is last.
    fn flush_one(
        conn: &Connection,
        bucket: &str,
        (d_count, d_logical, d_stored): Triple,
        recount: bool,
    ) -> Result<(), rusqlite::Error> {
        if recount {
            conn.execute(
                "UPDATE census SET last_scan_at = NULL WHERE bucket = ?1",
                params![bucket],
            )?;
        }
        if (d_count, d_logical, d_stored) != (0, 0, 0) {
            let (oc, lb, sb, scanned) = conn.query_row(
                "INSERT INTO census (bucket, object_count, logical_bytes, stored_bytes)
                     VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(bucket) DO UPDATE SET
                     object_count  = object_count  + excluded.object_count,
                     logical_bytes = logical_bytes + excluded.logical_bytes,
                     stored_bytes  = stored_bytes  + excluded.stored_bytes
                 RETURNING object_count, logical_bytes, stored_bytes, baselined",
                params![bucket, d_count, d_logical, d_stored],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, bool>(3)?,
                    ))
                },
            )?;
            // A row that a scan ever set has a baseline (`baselined`, kept
            // when `last_scan_at` is cleared), so a negative column there is a
            // miscount. A row with no scan ever holds only the deltas since
            // counting began: deleting an older object makes it negative by
            // design. The read path clamps at 0 for display.
            if scanned && (oc < 0 || lb < 0 || sb < 0) {
                warn!(
                    "census: counter for '{}' went negative (count={}, logical={}, stored={}) — \
                     an upstream mutation was miscounted; run a Rescan to reconcile",
                    bucket, oc, lb, sb
                );
            }
        }
        Ok(())
    }

    /// Pending (un-flushed) net delta and recount mark for one bucket.
    fn pending_for(&self, bucket: &str) -> (Triple, bool) {
        self.pending
            .get(bucket)
            .map(|e| (e.delta, e.recount))
            .unwrap_or(((0, 0, 0), false))
    }

    /// Move one bucket's un-flushed delta and recount mark out; the entry
    /// stays while a scan journal needs it.
    fn take_delta(&self, bucket: &str) -> Option<(Triple, bool)> {
        let removed = self
            .pending
            .remove_if(bucket, |_, p| p.scans.is_empty() && p.windows == 0)
            .map(|(_, p)| (p.delta, p.recount));
        removed.or_else(|| {
            self.pending
                .get_mut(bucket)
                .map(|mut p| (std::mem::take(&mut p.delta), std::mem::take(&mut p.recount)))
        })
    }

    /// Remove one scan's journal and return it; drop the entry when nothing
    /// is left in it.
    fn end_scan(&self, bucket: &str, id: u64) -> Option<Journal> {
        let journal = {
            let mut p = self.pending.get_mut(bucket)?;
            let i = p.scans.iter().position(|(sid, _)| *sid == id)?;
            p.scans.swap_remove(i).1
        };
        self.pending.remove_if(bucket, |_, p| p.is_idle());
        Some(journal)
    }

    /// Start a whole-bucket scan of `bucket`: from now on every delta of the
    /// bucket is also journaled for this scan, so
    /// [`Self::overwrite_from_scan`] can keep the writes that land while
    /// the scan runs.
    pub fn begin_scan(&self, bucket: &str) -> ScanTicket<'_> {
        let id = self.next_scan.fetch_add(1, Ordering::Relaxed);
        self.pending
            .entry(bucket.to_string())
            .or_default()
            .scans
            .push((id, Journal::default()));
        ScanTicket {
            db: self,
            bucket: bucket.to_string(),
            id,
            consumed: false,
        }
    }

    /// The writes of `bucket` in their window now.
    pub(crate) fn writes_in_window(&self, bucket: &str) -> u32 {
        self.pending.get(bucket).map_or(0, |p| p.windows)
    }

    /// Wait until no write of `bucket` is in its window, at most `max`.
    /// A scan that ended inside a window is repeated after this, so that
    /// the repeat does not meet the same write.
    pub(crate) async fn wait_windows_closed(&self, bucket: &str, max: std::time::Duration) {
        let deadline = tokio::time::Instant::now() + max;
        loop {
            let closed = self.window_closed.notified();
            tokio::pin!(closed);
            // Armed before the check: a window that ends in between wakes us.
            closed.as_mut().enable();
            if self.writes_in_window(bucket) == 0 {
                return;
            }
            if tokio::time::timeout_at(deadline, closed).await.is_err() {
                return;
            }
        }
    }

    /// A write of `bucket` is about to store an object: open its
    /// [`WriteWindow`]. Call it BEFORE the first storage write; drop the
    /// guard after the record of the change.
    pub fn open_write_window(self: &Arc<Self>, bucket: &str) -> WriteWindow {
        if is_transient_bucket(bucket) {
            return WriteWindow { open: None };
        }
        self.pending.entry(bucket.to_string()).or_default().windows += 1;
        WriteWindow {
            open: Some((Arc::clone(self), bucket.to_string())),
        }
    }

    /// End a scan, in ONE critical section of the bucket's entry: cut its
    /// journal, read the writes in their window, and (unless the scan is
    /// not going to replace the row) take the un-flushed delta. Returns
    /// the journal and whether the scan is quiet ([`scan_is_quiet`]).
    ///
    /// One section, because a writer's `apply_delta` takes this same lock,
    /// so a write records its change either wholly before the section or
    /// wholly after it:
    /// - before: its change is in the journal or in the delta that the
    ///   replace supersedes;
    /// - after: its change lands on the new row, and the write is still in
    ///   its window while the section reads it (the window ends after the
    ///   record), so a write that the scan may have listed makes the scan
    ///   not quiet.
    ///
    /// Read in two steps, a write that began after the listing could record
    /// between them, and its change would be dropped with the old delta.
    fn cut_scan(&self, bucket: &str, id: u64, quiet_only: bool) -> (Journal, bool) {
        let (journal, quiet) = match self.pending.get_mut(bucket) {
            None => (Journal::default(), true),
            Some(mut p) => {
                let journal = p
                    .scans
                    .iter()
                    .position(|(sid, _)| *sid == id)
                    .map(|i| p.scans.swap_remove(i).1)
                    .unwrap_or_default();
                let quiet = scan_is_quiet(!journal.changed && !journal.recount, p.windows);
                // A scan that will not replace the row keeps the delta.
                if !(quiet_only && !quiet) {
                    p.delta = (0, 0, 0);
                    p.recount = false;
                }
                (journal, quiet)
            }
        };
        self.pending.remove_if(bucket, |_, p| p.is_idle());
        (journal, quiet)
    }

    /// Read one bucket's counters (clamped at 0), merging any un-flushed
    /// pending delta. `None` only when the bucket has neither a stored row
    /// NOR pending activity.
    ///
    /// Holds the connection lock across the pending read: `flush_pending`
    /// takes the same lock before draining, so this ordering (conn → pending)
    /// makes it impossible to read a stored row that predates a flush and
    /// then miss the delta that flush just moved out of `pending` (#85
    /// review). No site takes `pending → conn`, so there is no deadlock.
    pub fn read(&self, bucket: &str) -> Result<Option<CensusRow>, rusqlite::Error> {
        let conn = self.conn.lock().unwrap();
        let stored = conn
            .query_row(
                "SELECT object_count, logical_bytes, stored_bytes, last_scan_at
                   FROM census WHERE bucket = ?1",
                params![bucket],
                |r| Self::map_row_at(r, 0),
            )
            .map(Some)
            .or_else(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                other => Err(other),
            })?;
        let ((dc, dl, ds), recount) = self.pending_for(bucket);
        drop(conn);
        let Some(mut row) = stored else {
            if dc == 0 && dl == 0 && ds == 0 {
                return Ok(None);
            }
            return Ok(Some(CensusRow {
                object_count: dc.max(0) as u64,
                logical_bytes: dl.max(0) as u64,
                stored_bytes: ds.max(0) as u64,
                last_scan_at: None,
            }));
        };
        // Saturating adds: the pending delta belongs to the stored row.
        row.object_count = row.object_count.saturating_add_signed(dc);
        row.logical_bytes = row.logical_bytes.saturating_add_signed(dl);
        row.stored_bytes = row.stored_bytes.saturating_add_signed(ds);
        if recount {
            row.last_scan_at = None;
        }
        Ok(Some(row))
    }

    /// Read every bucket's counters (for the aggregate `/_/stats`), merging
    /// un-flushed pending deltas over the stored rows. Holds the connection
    /// across the pending read for the same reason as [`Self::read`].
    pub fn read_all(&self) -> Result<Vec<(String, CensusRow)>, rusqlite::Error> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT bucket, object_count, logical_bytes, stored_bytes, last_scan_at
               FROM census",
        )?;
        let mut rows = stmt
            .query_map([], |r| {
                Ok((r.get::<_, String>(0)?, Self::map_row_at(r, 1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);
        // Merge pending while still holding `conn` (see `read`).
        for (bucket, row) in rows.iter_mut() {
            let ((dc, dl, ds), recount) = self.pending_for(bucket);
            row.object_count = row.object_count.saturating_add_signed(dc);
            row.logical_bytes = row.logical_bytes.saturating_add_signed(dl);
            row.stored_bytes = row.stored_bytes.saturating_add_signed(ds);
            if recount {
                row.last_scan_at = None;
            }
        }
        // Buckets pending-only (no stored row yet — flush hasn't run): surface
        // them so a freshly-written bucket shows up immediately.
        for e in self.pending.iter() {
            let bucket = e.key();
            if rows.iter().any(|(b, _)| b == bucket) {
                continue;
            }
            let (dc, dl, ds) = e.delta;
            if dc == 0 && dl == 0 && ds == 0 {
                continue;
            }
            rows.push((
                bucket.clone(),
                CensusRow {
                    object_count: dc.max(0) as u64,
                    logical_bytes: dl.max(0) as u64,
                    stored_bytes: ds.max(0) as u64,
                    last_scan_at: None,
                },
            ));
        }
        Ok(rows)
    }

    /// Overwrite a bucket's row with full-scan ground truth, and stamp
    /// `last_scan_at` only when the scan was quiet: no write changed the
    /// bucket while it ran (see below, and [`Self::mark_for_recount`]).
    ///
    /// The row becomes the scan totals PLUS every delta since the scan
    /// started (the ticket's journal): a PUT or DELETE that lands while the
    /// scan runs is kept, also when a periodic flush already moved it into
    /// the row that this REPLACE overwrites. The bucket's un-flushed delta
    /// is dropped: its part from before the scan is superseded, its part
    /// from during the scan is in the journal. A write whose key the scan
    /// passes after the write can count twice; a Rescan repairs it, which
    /// is better than losing writes on every Rescan of a busy bucket. So
    /// a busy scan leaves `last_scan_at` empty: its totals show, but the
    /// quota gate (`quota_used`) and the job progress total
    /// (`trusted_object_count`) do not trust them. Before, a busy Rescan
    /// stamped the row, and its double count held the bucket over its quota
    /// with no further scan. `Ok(true)`: stamped.
    pub fn overwrite_from_scan(
        &self,
        ticket: ScanTicket<'_>,
        totals: &SavingsTotals,
        now: i64,
    ) -> Result<bool, rusqlite::Error> {
        self.overwrite_from_scan_inner(ticket, totals, now, false)
    }

    /// `quiet_only`: write nothing (and keep the un-flushed delta) when the
    /// bucket changed while the scan ran. `Ok(true)`: the scan was quiet, so
    /// the row is stamped.
    fn overwrite_from_scan_inner(
        &self,
        mut ticket: ScanTicket<'_>,
        totals: &SavingsTotals,
        now: i64,
        quiet_only: bool,
    ) -> Result<bool, rusqlite::Error> {
        // conn → pending, the lock order of flush and read: no flush can run
        // between the journal take and the REPLACE.
        let conn = self.conn.lock().unwrap();
        let bucket = std::mem::take(&mut ticket.bucket);
        #[cfg(test)]
        cut_hook(CutStep::BeforeCut);
        // Quiet: the bucket did not change while the scan ran, and no write
        // sits between its storage write and its record ([`scan_is_quiet`]).
        // Only a quiet scan stamps `last_scan_at`, the mark that the quota
        // gate trusts. The journal, the writes in their window and the
        // un-flushed delta are read in ONE critical section.
        let (journal, quiet) = self.cut_scan(&bucket, ticket.id, quiet_only);
        ticket.consumed = true;
        #[cfg(test)]
        cut_hook(CutStep::AfterCut);
        if quiet_only && !quiet {
            return Ok(false);
        }
        let (jc, jl, js) = journal.delta;
        let scanned_at = quiet.then_some(now);
        // object_count = user-visible only (delta + passthrough); logical =
        // original_bytes; stored = stored_bytes (incl references). Same
        // interpretation as usage_delta_for, so inline + scan agree.
        let object_count = (totals.delta_count + totals.passthrough_count) as i64;
        conn.execute(
            "INSERT OR REPLACE INTO census
                (bucket, object_count, logical_bytes, stored_bytes, last_scan_at, baselined)
             VALUES (?1, ?2, ?3, ?4, ?5, 1)",
            params![
                bucket,
                object_count + jc,
                totals.original_bytes as i64 + jl,
                totals.stored_bytes as i64 + js,
                scanned_at
            ],
        )?;
        Ok(quiet)
    }

    /// [`Self::overwrite_from_scan`] for a scan that nobody repeats: the
    /// quota check's own scan of a bucket (a `scan` job with the origin `quota`).
    ///
    /// A write that lands while the scan lists can count twice in
    /// `overwrite_from_scan` (the scan may list the key AND the journal
    /// adds its delta). An operator's Rescan repairs that. A quota scan
    /// stamps a row that the quota check then trusts with no further scan,
    /// so a double count would hold a bucket over its quota for good. This
    /// variant stamps only a QUIET scan, one with no change of the bucket
    /// while it ran; otherwise it writes nothing, and the next quota scan
    /// (after `DGP_USAGE_CACHE_TTL_SECS`) tries again. `Ok(true)`: stamped.
    pub fn overwrite_from_quiet_scan(
        &self,
        ticket: ScanTicket<'_>,
        totals: &SavingsTotals,
        now: i64,
    ) -> Result<bool, rusqlite::Error> {
        self.overwrite_from_scan_inner(ticket, totals, now, true)
    }

    /// The stored bytes that the quota check of `bucket` counts, and
    /// whether it should ask for a scan (see [`quota_used_from`]).
    pub fn quota_used(&self, bucket: &str, now: i64, ttl_secs: i64) -> QuotaUse {
        let row = self.read(bucket).ok().flatten();
        let snapshot = match row {
            Some(r) if r.last_scan_at.is_some() => None,
            _ => self.snapshot(bucket, "").ok().flatten(),
        };
        quota_used_from(row.as_ref(), snapshot.as_ref(), now, ttl_secs)
    }

    /// Whether the quota check of `bucket` may ask for a scan now: at most
    /// once per `every`, so a burst of writes queues one scan.
    pub fn quota_scan_due(
        &self,
        bucket: &str,
        now: std::time::Instant,
        every: std::time::Duration,
    ) -> bool {
        let mut asked = self.quota_scans.lock().unwrap();
        match asked.get(bucket) {
            Some(at) if now.saturating_duration_since(*at) < every => false,
            _ => {
                asked.insert(bucket.to_string(), now);
                true
            }
        }
    }

    /// Forget a bucket (DeleteBucket): its row, its snapshots and its
    /// un-flushed changes go. `/_/stats` sums every row, and a bucket created again under the
    /// same name must start at zero, not scanned. A Rescan still running
    /// on the bucket keeps its journal.
    pub fn forget(&self, bucket: &str) -> Result<(), rusqlite::Error> {
        // conn → pending, the lock order of flush and read: no flush can
        // write the dropped delta back.
        let conn = self.conn.lock().unwrap();
        let _ = self.take_delta(bucket);
        self.pending
            .remove_if(bucket, |_, p| p.scans.is_empty() && p.windows == 0);
        conn.execute("DELETE FROM census WHERE bucket = ?1", params![bucket])?;
        conn.execute(
            "DELETE FROM census_prefix WHERE bucket = ?1",
            params![bucket],
        )?;
        Ok(())
    }

    /// Map a row whose count/logical/stored/last_scan_at columns start at
    /// `base` (counters clamped at 0 — a negative is a bug, never a real size).
    /// `read` selects from offset 0; `read_all` puts `bucket` first so offset 1.
    fn map_row_at(r: &rusqlite::Row<'_>, base: usize) -> Result<CensusRow, rusqlite::Error> {
        Ok(CensusRow {
            object_count: r.get::<_, i64>(base)?.max(0) as u64,
            logical_bytes: r.get::<_, i64>(base + 1)?.max(0) as u64,
            stored_bytes: r.get::<_, i64>(base + 2)?.max(0) as u64,
            last_scan_at: r.get::<_, Option<i64>>(base + 3)?,
        })
    }
}

/// Move the rows of the usage DB of an older release (`legacy`, plain
/// SQLite) into the census once, then delete the file. A row the census
/// has already wins. A file that does not read is deleted too: the next
/// scan of each bucket repairs its totals.
fn adopt_legacy_usage_db(census: &Connection, legacy: &Path) {
    if !legacy.exists() {
        return;
    }
    let moved = read_legacy_rows(legacy).and_then(|rows| {
        let tx = census.unchecked_transaction()?;
        for r in &rows {
            tx.execute(
                "INSERT OR IGNORE INTO census
                    (bucket, object_count, logical_bytes, stored_bytes, last_scan_at, baselined)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![r.0, r.1, r.2, r.3, r.4, r.5],
            )?;
        }
        tx.commit()?;
        Ok(rows.len())
    });
    match moved {
        Ok(n) => tracing::info!(
            "census: moved {n} bucket row(s) from {} into the jobs DB",
            legacy.display()
        ),
        Err(e) => warn!(
            "census: could not read {} ({e}); it is deleted, and a scan repairs the totals",
            legacy.display()
        ),
    }
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut p = legacy.as_os_str().to_owned();
        p.push(suffix);
        let _ = std::fs::remove_file(std::path::PathBuf::from(p));
    }
}

/// A row of the old usage DB: bucket, count, logical, stored, last scan, baselined.
type LegacyRow = (String, i64, i64, i64, Option<i64>, bool);

fn read_legacy_rows(legacy: &Path) -> Result<Vec<LegacyRow>, rusqlite::Error> {
    let conn =
        crate::sqlite_open::open_with_flags(legacy, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    // A stamped row has a baseline (schema v1 had no `baselined`).
    let has_baselined: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM pragma_table_info('bucket_usage') WHERE name = 'baselined'",
        [],
        |r| r.get(0),
    )?;
    let sql = if has_baselined {
        "SELECT bucket, object_count, logical_bytes, stored_bytes, last_scan_at,
                baselined OR last_scan_at IS NOT NULL
           FROM bucket_usage"
    } else {
        "SELECT bucket, object_count, logical_bytes, stored_bytes, last_scan_at,
                last_scan_at IS NOT NULL
           FROM bucket_usage"
    };
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })?
        .collect();
    rows
}

/// Transient internal buckets/routes the counter must IGNORE — migration
/// staging (`__dgmigrate_*`) writes/deletes real objects under throwaway bucket
/// names that are filtered out of every listing and torn down at flip. Counting
/// them would leak orphan rows that inflate the global `/_/stats` aggregate
/// forever. Matches the engine/maintenance convention (these prefixes are
/// already gated from creation and hidden from listings).
pub fn is_transient_bucket(bucket: &str) -> bool {
    crate::maintenance::migrate::is_transient_route(bucket)
}

impl Census {
    /// The ONE counter mutation every write path goes through. Applies a single
    /// net delta: subtract `removed`'s contribution (the prior object on an
    /// overwrite, or the deleted object), add `added`'s (the new object), and
    /// adjust `stored_bytes` by `ref_bytes_delta` (a seeded reference is `+`, a
    /// reclaimed one `-`). Best-effort — log-and-drop so a counter hiccup never
    /// fails the S3 path (mirrors `enqueue_object_event`). Skips transient
    /// internal buckets (`__dgmigrate_*`).
    ///
    /// Folding the whole net delta here is deliberate: three hand-maintained
    /// copies of "subtract old, add new, adjust ref" is exactly how the
    /// overwrite over-count bug crept in originally.
    pub fn apply_net(
        &self,
        bucket: &str,
        removed: Option<&FileMetadata>,
        added: Option<&FileMetadata>,
        ref_bytes_delta: i64,
    ) {
        if is_transient_bucket(bucket) {
            return;
        }
        let (mut dc, mut dl, mut ds) = (0i64, 0i64, ref_bytes_delta);
        if let Some(m) = removed {
            let (c, l, s) = usage_delta_for(m, -1);
            dc += c;
            dl += l;
            ds += s;
        }
        if let Some(m) = added {
            let (c, l, s) = usage_delta_for(m, 1);
            dc += c;
            dl += l;
            ds += s;
        }
        if dc == 0 && dl == 0 && ds == 0 {
            return;
        }
        // apply_delta is infallible now — it only touches the pending map.
        self.apply_delta(bucket, dc, dl, ds);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::FileMetadata;

    fn mk(size: u64, storage_info: StorageInfo) -> FileMetadata {
        FileMetadata::fallback(
            "k".into(),
            size,
            String::new(),
            chrono::Utc::now(),
            None,
            storage_info,
        )
    }
    fn meta_passthrough(size: u64) -> FileMetadata {
        mk(size, StorageInfo::Passthrough)
    }
    fn meta_delta(logical: u64, delta: u64) -> FileMetadata {
        mk(
            logical,
            StorageInfo::Delta {
                ref_path: "reference.bin".into(),
                ref_sha256: "x".into(),
                delta_size: delta,
                delta_cmd: "xdelta3".into(),
            },
        )
    }
    fn meta_reference(size: u64) -> FileMetadata {
        mk(
            size,
            StorageInfo::Reference {
                source_name: "k".into(),
            },
        )
    }

    // ── pure truth table ──────────────────────────────────────────────
    #[test]
    fn delta_for_passthrough() {
        assert_eq!(usage_delta_for(&meta_passthrough(100), 1), (1, 100, 100));
        assert_eq!(
            usage_delta_for(&meta_passthrough(100), -1),
            (-1, -100, -100)
        );
    }
    #[test]
    fn delta_for_delta() {
        // logical 1000, delta 30: counts as one object, 1000 logical, 30 stored.
        assert_eq!(usage_delta_for(&meta_delta(1000, 30), 1), (1, 1000, 30));
        assert_eq!(usage_delta_for(&meta_delta(1000, 30), -1), (-1, -1000, -30));
    }
    #[test]
    fn delta_for_reference() {
        // reference.bin: stored bytes only, never counted, never logical.
        assert_eq!(usage_delta_for(&meta_reference(8000), 1), (0, 0, 8000));
        assert_eq!(usage_delta_for(&meta_reference(8000), -1), (0, 0, -8000));
    }

    // ── store roundtrip ───────────────────────────────────────────────
    #[test]
    fn apply_read_and_clamp() {
        let db = Census::in_memory().unwrap();
        db.apply_object("b", &meta_delta(1000, 30), 1);
        db.apply_object("b", &meta_passthrough(100), 1);
        let row = db.read("b").unwrap().unwrap();
        assert_eq!(row.object_count, 2);
        assert_eq!(row.logical_bytes, 1100);
        assert_eq!(row.stored_bytes, 130);
        assert_eq!(row.last_scan_at, None);

        // Over-delete cannot go negative on read.
        db.apply_object("b", &meta_delta(1000, 30), -1);
        db.apply_object("b", &meta_passthrough(100), -1);
        db.apply_object("b", &meta_passthrough(100), -1);
        let row = db.read("b").unwrap().unwrap();
        assert_eq!(row.object_count, 0, "clamped at 0, not negative");
        assert_eq!(row.logical_bytes, 0);
    }

    /// The whole truth table of the stamp rule: a scan is trusted only when
    /// the journal is empty AND no write sits in its window at the end.
    #[test]
    fn a_scan_is_quiet_only_without_journal_and_without_writes_in_the_window() {
        for (journal_is_empty, writes, quiet) in [
            (true, 0, true),
            (true, 1, false),
            (true, 7, false),
            (false, 0, false),
            (false, 1, false),
        ] {
            assert_eq!(
                scan_is_quiet(journal_is_empty, writes),
                quiet,
                "journal empty: {journal_is_empty}, writes in their window: {writes}"
            );
        }
    }

    /// Run `f` as the hook of the next scan cut on this thread.
    fn with_cut_hook<R>(hook: impl FnMut(CutStep) + 'static, f: impl FnOnce() -> R) -> R {
        CUT_HOOK.with(|h| *h.borrow_mut() = Some(Box::new(hook)));
        let out = f();
        CUT_HOOK.with(|h| *h.borrow_mut() = None);
        out
    }

    fn totals_of(metas: &[FileMetadata]) -> SavingsTotals {
        let mut totals = SavingsTotals::default();
        for m in metas {
            totals.accumulate(m);
        }
        totals
    }

    /// Stress: three writers store (S) and record (R) inside a window while
    /// a scanner lists and asks for a quiet stamp, over and over. After
    /// every stamp, with the writers parked, the row must equal what was
    /// stored: a stamp never loses a write and never counts one twice.
    /// Red when the cut reads the window count in a second step.
    #[test]
    fn a_stamp_is_exact_under_concurrent_writers() {
        use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst};
        const WRITERS: usize = 3;
        let db = Arc::new(Census::in_memory().unwrap());
        // Objects stored so far (what a listing sees).
        let visible = Arc::new(AtomicU64::new(0));
        let pause = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let parked = Arc::new(AtomicUsize::new(0));
        let writers: Vec<_> = (0..WRITERS)
            .map(|_| {
                let (db, visible, pause, stop, parked) = (
                    db.clone(),
                    visible.clone(),
                    pause.clone(),
                    stop.clone(),
                    parked.clone(),
                );
                std::thread::spawn(move || {
                    let meta = meta_passthrough(10);
                    while !stop.load(SeqCst) {
                        if pause.load(SeqCst) {
                            parked.fetch_add(1, SeqCst);
                            while pause.load(SeqCst) && !stop.load(SeqCst) {
                                std::thread::yield_now();
                            }
                            parked.fetch_sub(1, SeqCst);
                            continue;
                        }
                        let window = db.open_write_window("b");
                        visible.fetch_add(1, SeqCst); // the storage write
                        db.apply_object("b", &meta, 1); // its record
                        drop(window);
                        std::thread::yield_now();
                    }
                })
            })
            .collect();
        // Counts, not a time box: enough stamped scans, or a cap on the tries.
        const STAMPS: u32 = 100;
        const MAX_TRIES: u32 = 100_000;
        let (mut tries, mut stamps, mut wrong) = (0u32, 0u32, 0u32);
        while stamps < STAMPS && tries < MAX_TRIES && wrong == 0 {
            tries += 1;
            let ticket = db.begin_scan("b");
            let listed = visible.load(SeqCst);
            let totals = SavingsTotals {
                original_bytes: 10 * listed,
                stored_bytes: 10 * listed,
                passthrough_bytes: 10 * listed,
                passthrough_count: listed,
                ..Default::default()
            };
            if db.overwrite_from_quiet_scan(ticket, &totals, 5).unwrap() {
                stamps += 1;
                pause.store(true, SeqCst);
                while parked.load(SeqCst) < WRITERS {
                    std::thread::yield_now();
                }
                let row = db.read("b").unwrap().unwrap();
                if row.object_count != visible.load(SeqCst) {
                    wrong += 1;
                    eprintln!(
                        "stamped row {} != stored {}",
                        row.object_count,
                        visible.load(SeqCst)
                    );
                }
                pause.store(false, SeqCst);
            }
        }
        stop.store(true, SeqCst);
        for w in writers {
            w.join().unwrap();
        }
        assert_eq!(wrong, 0, "a stamped scan disagrees with what was stored");
        assert!(stamps > 0, "no scan was stamped in {tries} tries");
    }

    /// A never-scanned row holds only deltas since counting began, so a delete
    /// of an older object makes it negative by design: no warning. A scanned
    /// row has a baseline, so there a negative count is a miscount: warn.
    #[test]
    fn only_a_scanned_row_warns_when_it_goes_negative() {
        let log = crate::test_log_capture::capture("warn");
        let db = Arc::new(Census::in_memory().unwrap());
        db.apply_object("fresh", &meta_passthrough(10), -1);
        db.flush_pending();
        assert!(
            !log.text().contains("went negative"),
            "a never-scanned row warned:\n{}",
            log.text()
        );

        let ticket = db.begin_scan("scanned");
        let totals = totals_of(&[meta_passthrough(10)]);
        assert!(db.overwrite_from_quiet_scan(ticket, &totals, 5).unwrap());
        db.apply_object("scanned", &meta_passthrough(10), -1);
        db.apply_object("scanned", &meta_passthrough(10), -1);
        db.flush_pending();
        assert!(
            log.text().contains("went negative"),
            "a scanned row did not warn:\n{}",
            log.text()
        );
    }

    /// A row that a scan set keeps its baseline when `last_scan_at` is empty
    /// (a busy scan stamps none; a recount mark clears it): a negative
    /// count there is a miscount, so it warns.
    #[test]
    fn a_row_with_a_baseline_warns_without_a_scan_stamp() {
        let totals = totals_of(&[meta_passthrough(10)]);
        for how in ["busy scan", "recount mark"] {
            let log = crate::test_log_capture::capture("warn");
            let db = Arc::new(Census::in_memory().unwrap());
            let ticket = db.begin_scan("b");
            if how == "busy scan" {
                db.apply_object("b", &meta_passthrough(10), 1);
                db.overwrite_from_scan(ticket, &totals, 5).unwrap();
            } else {
                db.overwrite_from_scan(ticket, &totals, 5).unwrap();
                db.mark_for_recount("b");
                db.flush_pending();
            }
            assert_eq!(db.read("b").unwrap().unwrap().last_scan_at, None, "{how}");
            for _ in 0..3 {
                db.apply_object("b", &meta_passthrough(10), -1);
            }
            db.flush_pending();
            assert!(
                log.text().contains("went negative"),
                "{how}: a row with a baseline did not warn:\n{}",
                log.text()
            );
        }
    }

    /// A jobs DB in `dir`, created as the boot creates it.
    fn jobs_db_in(dir: &std::path::Path) -> std::path::PathBuf {
        let path = dir.join("deltaglider_jobs.db");
        drop(crate::config_db::JobsDb::open_or_create(&path, "k").unwrap());
        path
    }

    /// A usage DB of an older release in `dir`: schema v1 (no `baselined`)
    /// or v2.
    fn legacy_db_in(dir: &std::path::Path, v2: bool) {
        let conn = crate::sqlite_open::open(&dir.join("deltaglider_usage.db")).unwrap();
        let extra = if v2 {
            ", baselined INTEGER NOT NULL DEFAULT 0"
        } else {
            ""
        };
        conn.execute_batch(&format!(
            "CREATE TABLE bucket_usage (
                bucket TEXT PRIMARY KEY,
                object_count INTEGER NOT NULL DEFAULT 0,
                logical_bytes INTEGER NOT NULL DEFAULT 0,
                stored_bytes INTEGER NOT NULL DEFAULT 0,
                last_scan_at INTEGER{extra});
             INSERT INTO bucket_usage (bucket, object_count, logical_bytes, stored_bytes, last_scan_at)
                VALUES ('scanned', 2, 20, 10, 7), ('fresh', 1, 5, 5, NULL);"
        ))
        .unwrap();
    }

    fn baselined(db: &Census, bucket: &str) -> i64 {
        db.conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT baselined FROM census WHERE bucket = ?1",
                params![bucket],
                |r| r.get(0),
            )
            .unwrap()
    }

    /// The rows of an older usage DB move into the census once, the stamp
    /// and the baseline mark with them, and the old file goes.
    #[test]
    fn the_old_usage_db_moves_into_the_census_once() {
        for v2 in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let jobs = jobs_db_in(dir.path());
            legacy_db_in(dir.path(), v2);
            let db = Census::open(&jobs, "k").unwrap();
            let row = db.read("scanned").unwrap().unwrap();
            assert_eq!(
                (
                    row.object_count,
                    row.logical_bytes,
                    row.stored_bytes,
                    row.last_scan_at
                ),
                (2, 20, 10, Some(7)),
                "v2={v2}"
            );
            assert_eq!(db.read("fresh").unwrap().unwrap().last_scan_at, None);
            assert_eq!((baselined(&db, "scanned"), baselined(&db, "fresh")), (1, 0));
            assert!(!dir.path().join("deltaglider_usage.db").exists(), "v2={v2}");
            drop(db);
            let db = Census::open(&jobs, "k").unwrap();
            assert_eq!(
                db.read_all().unwrap().len(),
                2,
                "a second open adds nothing"
            );
        }
    }

    /// A census row wins over the old file's row of the same bucket, and a
    /// file that does not read is deleted with a warning.
    #[test]
    fn a_census_row_wins_and_a_broken_old_file_goes() {
        let dir = tempfile::tempdir().unwrap();
        let jobs = jobs_db_in(dir.path());
        let db = Census::open(&jobs, "k").unwrap();
        db.apply_delta("scanned", 9, 9, 9);
        db.flush_pending();
        drop(db);
        legacy_db_in(dir.path(), true);
        let db = Census::open(&jobs, "k").unwrap();
        assert_eq!(db.read("scanned").unwrap().unwrap().object_count, 9);
        drop(db);
        std::fs::write(dir.path().join("deltaglider_usage.db"), b"not a database").unwrap();
        let log = crate::test_log_capture::capture("warn");
        drop(Census::open(&jobs, "k").unwrap());
        assert!(log.text().contains("could not read"), "{}", log.text());
        assert!(!dir.path().join("deltaglider_usage.db").exists());
    }

    /// The census is a table of the jobs DB file: a write through the
    /// census reads back through a second open with the same key.
    #[test]
    fn the_census_lives_in_the_jobs_db() {
        let dir = tempfile::tempdir().unwrap();
        let jobs = jobs_db_in(dir.path());
        let db = Census::open(&jobs, "k").unwrap();
        db.apply_delta("b", 1, 2, 3);
        db.flush_pending();
        let count: i64 = crate::config_db::JobsDb::open_or_create(&jobs, "k")
            .unwrap()
            .conn
            .query_row(
                "SELECT object_count FROM census WHERE bucket = 'b'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
        assert!(
            Census::open(&jobs, "wrong").is_err(),
            "another key does not open it"
        );
    }

    /// A window is a count in the bucket's entry: it blocks the stamp while
    /// open, a flush keeps it, and the entry goes with the last window.
    #[test]
    fn a_write_window_blocks_the_stamp_and_survives_a_flush() {
        let db = Arc::new(Census::in_memory().unwrap());
        let window = db.open_write_window("b");
        db.apply_object("b", &meta_passthrough(10), 1);
        db.flush_pending();
        assert_eq!(
            db.pending.get("b").map(|p| p.windows),
            Some(1),
            "the flush dropped the open window"
        );
        let two = db.open_write_window("b");
        assert_eq!(db.pending.get("b").map(|p| p.windows), Some(2));
        drop(two);
        let ticket = db.begin_scan("b");
        let totals = totals_of(&[meta_passthrough(10)]);
        assert!(
            !db.overwrite_from_quiet_scan(ticket, &totals, 5).unwrap(),
            "stamped with a write in its window"
        );
        drop(window);
        assert!(db.pending.is_empty(), "the last window leaves an entry");
        let ticket = db.begin_scan("b");
        assert!(db.overwrite_from_quiet_scan(ticket, &totals, 6).unwrap());
        assert!(
            db.open_write_window("__dgmigrate_x").open.is_none(),
            "a transient bucket has no window"
        );
    }

    /// A write that stores its object before the cut and records after it:
    /// the scan is not stamped (S2: the window is read in the cut, not
    /// before; here the write enters its window after the earliest point
    /// where a count could have been read).
    #[test]
    fn a_write_that_enters_its_window_before_the_cut_blocks_the_stamp() {
        let db = Arc::new(Census::in_memory().unwrap());
        let totals = totals_of(&[meta_passthrough(40)]); // the scan listed it
        let ticket = db.begin_scan("b");
        let writer = db.clone();
        let window: std::rc::Rc<std::cell::RefCell<Option<WriteWindow>>> = Default::default();
        let held = window.clone();
        let stamped = with_cut_hook(
            move |step| {
                if step == CutStep::BeforeCut {
                    *held.borrow_mut() = Some(writer.open_write_window("b"));
                }
            },
            || db.overwrite_from_quiet_scan(ticket, &totals, 9).unwrap(),
        );
        assert!(
            !stamped,
            "stamped a scan that ended inside a write's window"
        );
        // The writer records its change and leaves.
        db.apply_object("b", &meta_passthrough(40), 1);
        window.borrow_mut().take();
        let row = db.read("b").unwrap().unwrap();
        assert_eq!((row.object_count, row.logical_bytes), (1, 40), "{row:?}");
    }

    /// A write that starts after the listing and records right after the
    /// cut lands on the new row: the old delta goes with the cut, in the
    /// same critical section, not before or after it (S1: the windows
    /// between the cut and the take).
    #[test]
    fn a_write_that_records_right_after_the_cut_is_kept() {
        let db = Arc::new(Census::in_memory().unwrap());
        db.apply_object("b", &meta_passthrough(100), 1);
        let totals = totals_of(&[meta_passthrough(100)]);
        let ticket = db.begin_scan("b");
        let writer = db.clone();
        let stamped = with_cut_hook(
            move |step| {
                if step == CutStep::AfterCut {
                    // Not listed by the scan, recorded and finished.
                    let w = writer.open_write_window("b");
                    writer.apply_object("b", &meta_passthrough(7), 1);
                    drop(w);
                }
            },
            || db.overwrite_from_quiet_scan(ticket, &totals, 9).unwrap(),
        );
        assert!(stamped, "the scan was quiet at its cut");
        let row = db.read("b").unwrap().unwrap();
        assert_eq!(
            (row.object_count, row.logical_bytes, row.last_scan_at),
            (2, 107, Some(9)),
            "the late write was dropped or counted twice: {row:?}"
        );
    }

    /// The same write, recorded just BEFORE the cut and after the scan
    /// began: the journal has it, the scan is not stamped, the row is exact.
    #[test]
    fn a_write_that_records_right_before_the_cut_is_in_the_journal() {
        let db = Arc::new(Census::in_memory().unwrap());
        let totals = totals_of(&[meta_passthrough(100), meta_passthrough(7)]);
        let ticket = db.begin_scan("b");
        let writer = db.clone();
        let stamped = with_cut_hook(
            move |step| {
                if step == CutStep::BeforeCut {
                    let w = writer.open_write_window("b");
                    writer.apply_object("b", &meta_passthrough(7), 1);
                    drop(w);
                }
            },
            || db.overwrite_from_quiet_scan(ticket, &totals, 9).unwrap(),
        );
        assert!(!stamped);
        let row = db.read("b").unwrap().unwrap();
        assert_eq!(row.last_scan_at, None, "{row:?}");
    }

    #[test]
    fn read_missing_is_none() {
        let db = Census::in_memory().unwrap();
        assert_eq!(db.read("nope").unwrap(), None);
    }

    #[test]
    fn overwrite_from_scan_sets_truth_and_timestamp() {
        let db = Census::in_memory().unwrap();
        // drift the inline counter first
        db.apply_object("b", &meta_passthrough(5), 1);
        let mut totals = SavingsTotals::default();
        totals.accumulate(&meta_delta(1000, 30));
        totals.accumulate(&meta_passthrough(100));
        totals.accumulate(&meta_reference(8000));
        db.overwrite_from_scan(db.begin_scan("b"), &totals, 1234)
            .unwrap();
        let row = db.read("b").unwrap().unwrap();
        assert_eq!(
            row.object_count, 2,
            "delta + passthrough, reference excluded"
        );
        assert_eq!(row.logical_bytes, 1100);
        assert_eq!(row.stored_bytes, 30 + 100 + 8000);
        assert_eq!(row.last_scan_at, Some(1234));
    }

    #[test]
    fn read_all_returns_every_bucket() {
        let db = Census::in_memory().unwrap();
        db.apply_object("a", &meta_passthrough(10), 1);
        db.apply_object("b", &meta_passthrough(20), 1);
        let mut all = db.read_all().unwrap();
        all.sort_by(|x, y| x.0.cmp(&y.0));
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].0, "a");
        assert_eq!(all[0].1.logical_bytes, 10);
        assert_eq!(all[1].1.logical_bytes, 20);
    }

    // ── pending/flush semantics (#85) ────────────────────────────────
    #[test]
    fn read_merges_pending_before_flush() {
        let db = Census::in_memory().unwrap();
        // Pending-only bucket: visible BEFORE any flush ran.
        db.apply_object("fresh", &meta_passthrough(42), 1);
        assert_eq!(db.pending.len(), 1, "delta folded into pending, not SQL");
        let row = db.read("fresh").unwrap().unwrap();
        assert_eq!(row.object_count, 1);
        assert_eq!(row.logical_bytes, 42);
        assert_eq!(row.last_scan_at, None);
    }

    #[test]
    fn flush_persists_and_clears_pending() {
        let db = Census::in_memory().unwrap();
        db.apply_object("b", &meta_delta(1000, 30), 1);
        db.apply_object("b", &meta_passthrough(100), 1);
        db.flush_pending();
        assert!(db.pending.is_empty(), "flush drained the pending map");
        // Read straight from SQL now — same numbers.
        let row = db.read("b").unwrap().unwrap();
        assert_eq!(row.object_count, 2);
        assert_eq!(row.logical_bytes, 1100);
        assert_eq!(row.stored_bytes, 130);
        // Deltas AFTER a flush merge on top of the flushed row.
        db.apply_object("b", &meta_passthrough(5), 1);
        let row = db.read("b").unwrap().unwrap();
        assert_eq!(row.object_count, 3);
        assert_eq!(row.logical_bytes, 1105);
    }

    #[test]
    fn read_all_surfaces_pending_only_buckets() {
        let db = Census::in_memory().unwrap();
        // One flushed, one pending-only.
        db.apply_object("flushed", &meta_passthrough(10), 1);
        db.flush_pending();
        db.apply_object("pending", &meta_passthrough(20), 1);
        let mut all = db.read_all().unwrap();
        all.sort_by(|x, y| x.0.cmp(&y.0));
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].0, "flushed");
        assert_eq!(all[1].0, "pending");
        assert_eq!(all[1].1.logical_bytes, 20);
    }

    #[test]
    fn scan_overwrite_supersedes_pending_deltas() {
        let db = Census::in_memory().unwrap();
        // Stale inline drift + a scan that says otherwise: ground truth wins,
        // and nothing double-applies after the REPLACE.
        db.apply_object("b", &meta_passthrough(5), 1);
        let mut totals = SavingsTotals::default();
        totals.accumulate(&meta_delta(1000, 30));
        totals.accumulate(&meta_passthrough(100));
        db.overwrite_from_scan(db.begin_scan("b"), &totals, 99)
            .unwrap();
        assert!(
            db.pending.is_empty(),
            "scan must flush pending so stale deltas cannot double-apply later"
        );
        let row = db.read("b").unwrap().unwrap();
        assert_eq!(row.object_count, 2);
        assert_eq!(row.logical_bytes, 1100);
        assert_eq!(row.stored_bytes, 130);
        assert_eq!(row.last_scan_at, Some(99));
    }

    /// A write that reaches storage before a scan lists, but records its
    /// delta after the scan started, is in the listing AND in the journal.
    /// `overwrite_from_scan` (an operator's Rescan, which they can repeat)
    /// counts it twice, for display, but does not stamp the row: the quota
    /// gate trusts only a stamped row, and a double count must not hold a
    /// bucket over its quota (review 2d: the Rescan stamped it). The quota
    /// scan's `overwrite_from_quiet_scan` writes nothing instead. One rule
    /// for both: only a quiet scan stamps.
    #[test]
    fn a_quiet_scan_never_stamps_a_double_count() {
        let mut totals = SavingsTotals::default();
        totals.accumulate(&meta_passthrough(100));
        totals.accumulate(&meta_passthrough(50)); // the late write, listed

        let db = Census::in_memory().unwrap();
        db.apply_object("b", &meta_passthrough(100), 1);
        db.flush_pending();
        let ticket = db.begin_scan("b");
        db.apply_object("b", &meta_passthrough(50), 1); // its delta, late
        db.overwrite_from_scan(ticket, &totals, 7).unwrap();
        let row = db.read("b").unwrap().unwrap();
        assert_eq!(
            (row.logical_bytes, row.last_scan_at),
            (200, None),
            "a busy Rescan shows its totals but is not trusted"
        );

        let db = Census::in_memory().unwrap();
        db.apply_object("b", &meta_passthrough(100), 1);
        db.flush_pending();
        let ticket = db.begin_scan("b");
        db.apply_object("b", &meta_passthrough(50), 1);
        assert!(!db.overwrite_from_quiet_scan(ticket, &totals, 7).unwrap());
        let row = db.read("b").unwrap().unwrap();
        assert_eq!(
            (row.logical_bytes, row.last_scan_at),
            (150, None),
            "{row:?}"
        );
        db.flush_pending();
        assert_eq!(db.read("b").unwrap().unwrap().logical_bytes, 150);

        // A quiet scan stamps.
        let ticket = db.begin_scan("b");
        assert!(db.overwrite_from_quiet_scan(ticket, &totals, 8).unwrap());
        let row = db.read("b").unwrap().unwrap();
        assert_eq!(
            (row.logical_bytes, row.last_scan_at),
            (150, Some(8)),
            "{row:?}"
        );
    }

    /// H14b: a PUT or DELETE that lands while the whole-bucket scan runs is
    /// kept on top of the scan result, also when a periodic flush moves it
    /// into SQLite before the scan ends. A delta from BEFORE the scan is
    /// still superseded.
    #[test]
    fn scan_keeps_deltas_that_arrive_during_the_scan() {
        let db = Census::in_memory().unwrap();
        db.apply_object("b", &meta_passthrough(5), 1); // before: superseded
        let ticket = db.begin_scan("b");
        db.apply_object("b", &meta_passthrough(7), 1); // during, flushed
        db.flush_pending();
        db.apply_object("b", &meta_passthrough(11), 1); // during, pending
        db.apply_object("other", &meta_passthrough(3), 1);
        let mut totals = SavingsTotals::default();
        totals.accumulate(&meta_passthrough(100));
        db.overwrite_from_scan(ticket, &totals, 42).unwrap();
        let row = db.read("b").unwrap().unwrap();
        assert_eq!(row.object_count, 3, "scan (1) + two writes during it");
        assert_eq!(row.logical_bytes, 100 + 7 + 11);
        assert_eq!(row.last_scan_at, None, "writes ran during the scan");
        // Nothing double-applies at the next flush; other buckets keep theirs.
        db.flush_pending();
        let row = db.read("b").unwrap().unwrap();
        assert_eq!(row.logical_bytes, 118);
        assert_eq!(db.read("other").unwrap().unwrap().logical_bytes, 3);
        // A write after the overwrite counts once, as usual.
        db.apply_object("b", &meta_passthrough(1), 1);
        db.flush_pending();
        assert_eq!(db.read("b").unwrap().unwrap().logical_bytes, 119);
    }

    /// Two overlapping scans of one bucket: each keeps the deltas since
    /// its own start. An abandoned scan (dropped ticket) leaves nothing.
    #[test]
    fn overlapping_and_abandoned_scans() {
        let db = Census::in_memory().unwrap();
        let first = db.begin_scan("b");
        db.apply_object("b", &meta_passthrough(1), 1);
        let second = db.begin_scan("b");
        db.apply_object("b", &meta_passthrough(2), 1);
        let abandoned = db.begin_scan("b");
        drop(abandoned);
        let mut totals = SavingsTotals::default();
        totals.accumulate(&meta_passthrough(10));
        db.overwrite_from_scan(first, &totals, 1).unwrap();
        assert_eq!(db.read("b").unwrap().unwrap().logical_bytes, 13);
        db.overwrite_from_scan(second, &totals, 2).unwrap();
        assert_eq!(db.read("b").unwrap().unwrap().logical_bytes, 12);
        assert!(db.pending.is_empty(), "no scan journal left behind");
    }

    #[test]
    fn concurrent_apply_then_flush_is_lossless() {
        let db = Census::in_memory().unwrap();
        db.apply_object("b", &meta_passthrough(1), 1);
        std::thread::scope(|s| {
            let db = &db;
            for _t in 0..4u8 {
                s.spawn(move || {
                    for _ in 0..250 {
                        db.apply_object("b", &meta_passthrough(1), 1);
                    }
                });
            }
        });
        db.flush_pending();
        let row = db.read("b").unwrap().unwrap();
        assert_eq!(row.object_count, 1 + 4 * 250);
    }

    // ── recount marks and forget ─────────────────────────────────────
    /// A write with an unknown net change marks the row: read and flush
    /// both show it as not scanned until the next Rescan stamps it.
    #[test]
    fn a_recount_mark_clears_the_scan_stamp() {
        let db = Census::in_memory().unwrap();
        let mut totals = SavingsTotals::default();
        totals.accumulate(&meta_passthrough(10));
        db.overwrite_from_scan(db.begin_scan("b"), &totals, 7)
            .unwrap();
        db.mark_for_recount("b");
        assert_eq!(db.read("b").unwrap().unwrap().last_scan_at, None);
        assert_eq!(db.read_all().unwrap()[0].1.last_scan_at, None);
        db.flush_pending();
        assert!(db.pending.is_empty());
        let row = db.read("b").unwrap().unwrap();
        assert_eq!((row.object_count, row.last_scan_at), (1, None));
        db.overwrite_from_scan(db.begin_scan("b"), &totals, 8)
            .unwrap();
        assert_eq!(db.read("b").unwrap().unwrap().last_scan_at, Some(8));
        // Migration staging is never counted, so never marked.
        db.mark_for_recount("__dgmigrate_x__src");
        assert!(db.pending.is_empty());
    }

    /// A mark that arrives while a whole-bucket scans the bucket: the scan may
    /// have missed that write's change, so its result is not stamped.
    #[test]
    fn a_recount_mark_during_a_scan_leaves_the_row_unstamped() {
        let db = Census::in_memory().unwrap();
        db.mark_for_recount("b"); // before the scan: superseded
        let ticket = db.begin_scan("b");
        let mut totals = SavingsTotals::default();
        totals.accumulate(&meta_passthrough(10));
        let clean = db.begin_scan("b");
        db.overwrite_from_scan(clean, &totals, 1).unwrap();
        assert_eq!(db.read("b").unwrap().unwrap().last_scan_at, Some(1));
        db.mark_for_recount("b");
        db.flush_pending();
        db.overwrite_from_scan(ticket, &totals, 2).unwrap();
        assert_eq!(db.read("b").unwrap().unwrap().last_scan_at, None);
        assert!(db.pending.is_empty(), "no journal left behind");
    }

    /// DeleteBucket: the row and the un-flushed delta go, other buckets
    /// keep theirs, and a later write starts from zero.
    #[test]
    fn forget_drops_the_row_and_its_pending_delta() {
        let db = Census::in_memory().unwrap();
        db.apply_object("b", &meta_passthrough(10), 1);
        db.apply_object("other", &meta_passthrough(3), 1);
        db.flush_pending();
        db.apply_object("b", &meta_passthrough(5), 1);
        db.mark_for_recount("b");
        db.forget("b").unwrap();
        assert_eq!(db.read("b").unwrap(), None);
        db.flush_pending();
        assert_eq!(db.read("b").unwrap(), None, "the flush wrote it back");
        assert_eq!(db.read_all().unwrap().len(), 1);
        db.apply_object("b", &meta_passthrough(1), 1);
        db.flush_pending();
        assert_eq!(db.read("b").unwrap().unwrap().logical_bytes, 1);
    }
}

/// Model of the stamp rule: writers (window, storage write, record, close)
/// and a scan that lists one key per step, in any order. A stamped row with
/// no write in flight must equal the stored truth.
#[cfg(test)]
mod census_model_tests {
    use super::*;
    use proptest::prelude::*;
    use std::collections::BTreeMap;

    const KEYS: u8 = 4;

    #[derive(Debug, Clone)]
    enum Op {
        /// A write of `key` (`None`: a delete) opens its window.
        Start(u8, Option<u64>),
        /// The oldest write in flight takes its next step.
        Advance,
        BeginScan,
        /// The scan lists its next key; past the last key it ends.
        ListOrEnd {
            quiet_only: bool,
        },
        Flush,
    }

    fn op() -> impl Strategy<Value = Op> {
        prop_oneof![
            3 => (0..KEYS, proptest::option::of(1u64..50)).prop_map(|(k, s)| Op::Start(k, s)),
            4 => Just(Op::Advance),
            1 => Just(Op::BeginScan),
            3 => any::<bool>().prop_map(|quiet_only| Op::ListOrEnd { quiet_only }),
            1 => Just(Op::Flush),
        ]
    }

    fn meta(size: u64) -> FileMetadata {
        FileMetadata::fallback(
            "k".into(),
            size,
            String::new(),
            chrono::Utc::now(),
            None,
            StorageInfo::Passthrough,
        )
    }

    /// A write in flight: its window, and how far it got.
    struct Write {
        key: u8,
        size: Option<u64>,
        prior: Option<u64>,
        stored: bool,
        _window: WriteWindow,
    }

    fn truth(store: &BTreeMap<u8, u64>) -> (u64, u64) {
        (store.len() as u64, store.values().sum())
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]
        #[test]
        fn a_stamped_row_equals_the_stored_truth(ops in proptest::collection::vec(op(), 1..80)) {
            let db = Arc::new(Census::in_memory().unwrap());
            let mut store: BTreeMap<u8, u64> = BTreeMap::new();
            let mut writes: Vec<Write> = Vec::new();
            let mut scan: Option<(ScanTicket<'_>, u8, SavingsTotals)> = None;
            let db_ref: &Census = &db;
            for op in ops {
                match op {
                    Op::Start(key, size) => {
                        // The object write lock: one write per key at a time.
                        if writes.iter().all(|w| w.key != key) {
                            writes.push(Write {
                                key,
                                size,
                                prior: None,
                                stored: false,
                                _window: db.open_write_window("b"),
                            });
                        }
                    }
                    Op::Advance => {
                        if writes.is_empty() {
                            continue;
                        }
                        if !writes[0].stored {
                            let w = &mut writes[0];
                            w.prior = store.get(&w.key).copied();
                            match w.size {
                                Some(s) => store.insert(w.key, s),
                                None => store.remove(&w.key),
                            };
                            w.stored = true;
                        } else {
                            let w = writes.remove(0);
                            let (removed, added) = (w.prior.map(meta), w.size.map(meta));
                            db.apply_net("b", removed.as_ref(), added.as_ref(), 0);
                            // The window drops with `w`, after the record.
                        }
                    }
                    Op::BeginScan => {
                        if scan.is_none() {
                            scan = Some((db_ref.begin_scan("b"), 0, SavingsTotals::default()));
                        }
                    }
                    Op::ListOrEnd { quiet_only } => {
                        let Some((_, next, totals)) = scan.as_mut() else { continue };
                        if *next < KEYS {
                            if let Some(&s) = store.get(next) {
                                totals.accumulate(&meta(s));
                            }
                            *next += 1;
                            continue;
                        }
                        let (ticket, _, totals) = scan.take().unwrap();
                        if quiet_only {
                            db.overwrite_from_quiet_scan(ticket, &totals, 7).unwrap();
                        } else {
                            db.overwrite_from_scan(ticket, &totals, 7).unwrap();
                        }
                    }
                    Op::Flush => db.flush_pending(),
                }
                if writes.is_empty() {
                    if let Some(row) = db.read("b").unwrap().filter(|r| r.last_scan_at.is_some()) {
                        prop_assert_eq!(
                            (row.object_count, row.stored_bytes),
                            truth(&store),
                            "a stamped row disagrees with the store"
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod quota_rule_tests {
    use super::*;
    use proptest::prelude::*;

    fn row(stored: u64, stamped: bool) -> CensusRow {
        CensusRow {
            object_count: 1,
            logical_bytes: stored,
            stored_bytes: stored,
            last_scan_at: stamped.then_some(1),
        }
    }

    fn snap(stored: u64, scanned_at: i64) -> Snapshot {
        Snapshot {
            prefix: String::new(),
            totals: SavingsTotals {
                stored_bytes: stored,
                ..Default::default()
            },
            estimated: false,
            started_at: scanned_at,
            scanned_at,
            run_id: 1,
        }
    }

    #[test]
    fn the_quota_rule_table() {
        let q = |r: Option<CensusRow>, s: Option<Snapshot>| {
            quota_used_from(r.as_ref(), s.as_ref(), 1_000, 300)
        };
        let is = |used, wants_scan| QuotaUse { used, wants_scan };
        assert_eq!(q(None, None), is(None, true), "nothing known");
        assert_eq!(q(Some(row(5, true)), Some(snap(90, 0))), is(Some(5), false));
        assert_eq!(q(Some(row(20, false)), None), is(Some(20), true));
        assert_eq!(
            q(Some(row(20, false)), Some(snap(90, 900))),
            is(Some(90), false)
        );
        assert_eq!(
            q(Some(row(95, false)), Some(snap(90, 900))),
            is(Some(95), false)
        );
        assert_eq!(
            q(None, Some(snap(90, 700))),
            is(Some(90), true),
            "stale snapshot"
        );
    }

    proptest! {
        /// A stamped row is the count. Otherwise neither source is ever
        /// undercounted (the old rule: the larger of the row and the scan),
        /// and a scan is asked for exactly when no young snapshot exists.
        #[test]
        fn the_quota_never_counts_less_than_a_source(
            r in proptest::option::of((0u64..1 << 40, any::<bool>())),
            s in proptest::option::of((0u64..1 << 40, 0i64..2_000)),
        ) {
            let r = r.map(|(b, st)| row(b, st));
            let s = s.map(|(b, at)| snap(b, at));
            let q = quota_used_from(r.as_ref(), s.as_ref(), 1_000, 300);
            match r {
                Some(r) if r.last_scan_at.is_some() => {
                    prop_assert_eq!(q, QuotaUse { used: Some(r.stored_bytes), wants_scan: false });
                }
                _ => {
                    let sources = [r.map(|r| r.stored_bytes), s.as_ref().map(|s| s.totals.stored_bytes)];
                    for v in sources.into_iter().flatten() {
                        prop_assert!(q.used >= Some(v));
                    }
                    prop_assert_eq!(q.used.is_some(), sources.iter().any(Option::is_some));
                    let young = s.as_ref().is_some_and(|s| 1_000 - s.scanned_at < 300);
                    prop_assert_eq!(q.wants_scan, !young);
                }
            }
        }
    }

    #[test]
    fn a_burst_of_writes_asks_for_one_scan() {
        let c = Census::in_memory().unwrap();
        let t = std::time::Instant::now();
        let every = std::time::Duration::from_secs(60);
        assert!(c.quota_scan_due("b", t, every));
        assert!(!c.quota_scan_due("b", t + every / 2, every));
        assert!(c.quota_scan_due("other", t, every));
        assert!(c.quota_scan_due("b", t + every, every));
    }
}
