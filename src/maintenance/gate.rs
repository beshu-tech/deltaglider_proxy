// SPDX-License-Identifier: BUSL-1.1

//! Per-bucket WRITE gate for maintenance jobs.
//!
//! While a bucket has an active job, S3 **write** requests
//! (PUT/POST/DELETE — uploads, multipart ops, deletes) are rejected with
//! `503 SlowDown` so SDKs back off and retry after the job finishes.
//! **Reads stay up**: the engine's read path serves mixed
//! encrypted/plaintext state transparently, and keeping GET/HEAD/LIST
//! available means public download buckets see zero downtime.
//!
//! Blocking writes is a CORRECTNESS requirement, not UX: the worker
//! rewrites objects via retrieve→store, and a client PUT landing between
//! those two steps would be silently overwritten with stale bytes.
//!
//! ## Why not the admission chain
//!
//! The admission chain is an immutable artifact compiled from config and
//! rebuilt WHOLESALE by `rebuild_bucket_derived_snapshots` on every
//! config apply — a dynamic per-bucket block injected there would
//! silently vanish on the next unrelated apply mid-job. This gate is a
//! separate, permanent middleware layer on the S3 router whose CONTENTS
//! (the busy set) are swapped lock-free; config applies cannot disturb
//! it. The admin router never passes through it, so the job's own engine
//! calls and the admin API stay unblocked (admin object WRITE endpoints
//! check the gate explicitly instead).
//!
//! ## In-flight write draining
//!
//! A write admitted moments BEFORE the gate armed could still land after
//! the worker rewrote that key. The gate therefore counts in-flight writes
//! per bucket: S3 write requests, admin bulk loops, and the background
//! writers (replication, lifecycle: [`admit_all`]). The worker waits for
//! the gated bucket's counter to reach zero before scanning anything,
//! bounded by the server's request timeout. No client request outlives
//! it, so a drain stuck on client writes fails the job; a background write
//! has no request deadline, so a drain that times out while one is in
//! flight defers the job (`maintenance::worker::drain_inflight_writes`).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use arc_swap::ArcSwap;
use axum::body::Body;
use axum::http::{Method, Request};
use axum::middleware::Next;
use axum::response::Response;
use dashmap::DashMap;

use crate::config_db::job_store::GateArm;
use crate::config_db::JobsDb;

/// Lock-free busy-bucket set (reads) + per-bucket in-flight write counters.
///
/// The busy set is DERIVED: [`WriteGate::sync_from`] recomputes it
/// from the active job rows (`JobsDb::maintenance_gate_arms`) after every
/// row transition, at boot, and on every worker poll tick. There is no hand
/// `set_busy`/`clear` outside tests, so a missed or reordered call can
/// neither strand a finished bucket busy nor open a bucket whose row is
/// still active. The one early release is [`WriteGate::release_for_unwind`].
#[derive(Debug)]
pub struct WriteGate {
    /// Busy key (lowercased) → the kind of the job that holds it.
    busy: ArcSwap<HashMap<String, String>>,
    /// Serialises the recompute-and-store of `busy`, and holds the ids of
    /// the jobs whose pre-flip unwind released their source bucket. Without
    /// it two concurrent writers both build from their own view and the
    /// last store wins (H36). Reads stay lock-free.
    unwinding: parking_lot::Mutex<HashSet<i64>>,
    inflight_writes: DashMap<String, i64>,
    /// Of `inflight_writes`, the background writes ([`admit_all`]): a
    /// replication copy has no request deadline, so a drain that waits for
    /// one past its ceiling defers instead of failing.
    inflight_background: DashMap<String, i64>,
    /// The encryption witness of this node (multi-instance only): why it
    /// refuses writes to a bucket now. Set once at boot.
    write_refusal: std::sync::OnceLock<ProbeCell>,
    /// The disk monitor's verdict (`disk_watch`): why a STORING write into
    /// a bucket is refused now (the disk of its filesystem backend is at
    /// level critical). A write that frees space never asks it
    /// ([`WriteKind::FreesSpace`]). Set once at boot.
    disk_refusal: std::sync::OnceLock<ProbeCell>,
    /// Why requests to a bucket are refused now: its backend is unhealthy
    /// (`coordination::health`). Set once at boot; asked by [`AppState::admit`](crate::api::handlers::AppState::admit).
    health_refusal: std::sync::OnceLock<ProbeCell>,
    /// The job that arms each busy key (same keys as `busy`).
    busy_job: ArcSwap<HashMap<String, i64>>,
    /// Jobs that wait for DISK space, with the unix second at which the wait
    /// ends: while a job waits, a delete into its bucket is not refused (the
    /// only way to free space on that disk besides a cancel). Memory only: a
    /// restart arms everything again. The worker sets it
    /// ([`WriteGate::mark_disk_deferred`]) and clears it before the job
    /// runs again ([`WriteGate::clear_disk_deferred`]).
    disk_deferred: DashMap<i64, i64>,
    /// Woken when the busy set changes: a background copy waits on it to
    /// learn that a job armed its bucket ([`Admitted::cut`]).
    armed: tokio::sync::Notify,
}

/// Pure: the run-level verdict of one refusal ([`WriteGate::run_blocked`]).
pub fn run_verdict(refusal: Option<WriteRefusal>, replicate_deletes: bool) -> Option<String> {
    match refusal {
        None => None,
        Some(WriteRefusal::Disk(_)) if replicate_deletes => None,
        Some(other) => Some(other.into_reason()),
    }
}

/// What a background write does to the disk of its bucket. The disk
/// refusal ([`WriteGate::set_disk_refusal_probe`]) applies to
/// [`WriteKind::Store`] only: reads and deletes must work at level critical.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteKind {
    /// Puts bytes on the disk: a copy, a transition, a rewrite.
    Store,
    /// Frees space or moves no bytes: a delete.
    FreesSpace,
}

/// Why this node refuses writes to a bucket (memory only).
pub type WriteRefusalProbe = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

struct ProbeCell(WriteRefusalProbe);

impl std::fmt::Debug for ProbeCell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WriteRefusalProbe")
    }
}

impl Default for WriteGate {
    fn default() -> Self {
        Self {
            busy: ArcSwap::from_pointee(HashMap::new()),
            unwinding: parking_lot::Mutex::new(HashSet::new()),
            inflight_writes: DashMap::new(),
            inflight_background: DashMap::new(),
            write_refusal: std::sync::OnceLock::new(),
            disk_refusal: std::sync::OnceLock::new(),
            health_refusal: std::sync::OnceLock::new(),
            busy_job: ArcSwap::from_pointee(HashMap::new()),
            disk_deferred: DashMap::new(),
            armed: tokio::sync::Notify::new(),
        }
    }
}

/// Pure: the busy set for these arms, each key with the kind of its job. A
/// job in `unwinding` keeps every key except its migrate source bucket.
/// Keys compare lowercased.
pub(crate) fn busy_set(arms: &[GateArm], unwinding: &HashSet<i64>) -> HashMap<String, String> {
    arms.iter()
        .filter(|a| !(a.migrate_source && unwinding.contains(&a.job_id)))
        .map(|a| (a.key.to_ascii_lowercase(), a.kind.clone()))
        .collect()
}

/// Pure: the job that arms each key of [`busy_set`].
pub(crate) fn busy_jobs(arms: &[GateArm], unwinding: &HashSet<i64>) -> HashMap<String, i64> {
    arms.iter()
        .filter(|a| !(a.migrate_source && unwinding.contains(&a.job_id)))
        .map(|a| (a.key.to_ascii_lowercase(), a.job_id))
        .collect()
}

/// Pure: is this request one that frees space (a delete)? `DeleteObject`,
/// `DeleteBucket` and `AbortMultipartUpload` are `DELETE`; `DeleteObjects` is
/// `POST ?delete`. The rest of a write method stores bytes.
pub fn request_frees_space(method: &Method, path: &str, query: Option<&str>) -> bool {
    match *method {
        Method::DELETE => true,
        // As s3s routes it (`RequestTarget`): `?delete` on a BUCKET path only.
        Method::POST => crate::api::request_target::RequestTarget::parse(path, query)
            .is_ok_and(|target| target.is_batch_delete(method)),
        _ => false,
    }
}

/// Pure: the words for a job kind in the gate's 503 text.
pub fn kind_words(kind: &str) -> &'static str {
    match kind {
        "reencrypt" => "a re-encryption",
        "migrate" => "a migration to another backend",
        "backfill-metadata" => "a metadata backfill",
        _ => "a maintenance job",
    }
}

/// Pure: the 503 SlowDown text for a write to a gated bucket.
pub fn refusal_message(bucket: &str, kind: &str) -> String {
    format!(
        "bucket '{bucket}' is read-only until {} ends, which can take hours for a large bucket. Reads still work. The progress is in the admin UI, under Storage > Jobs.",
        kind_words(kind)
    )
}

impl WriteGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Is this bucket currently gated against a STORE? (Bucket names compare
    /// lowercased — the same normalization the routing layer uses.) A write
    /// that frees space asks [`Self::is_busy_for`]: a job that waits for disk
    /// space lets it pass.
    pub fn is_busy(&self, bucket: &str) -> bool {
        self.busy.load().contains_key(&bucket.to_ascii_lowercase())
    }

    /// [`Self::is_busy`] for a write of `kind`: THE per-item question of the
    /// bulk loops, one rule with the page check of a delete job
    /// ([`Self::write_blocked`]) and the request gate
    /// ([`write_gate_refusal_q`]): a write that frees space passes a bucket
    /// whose job waits for disk space.
    pub fn is_busy_for(&self, bucket: &str, kind: WriteKind) -> bool {
        self.busy_kind_for(bucket, kind).is_some()
    }

    /// Install the write-refusal probe: the encryption witness and the key
    /// sentinel (boot).
    pub fn set_write_refusal_probe(&self, probe: WriteRefusalProbe) {
        let _ = self.write_refusal.set(ProbeCell(probe));
    }

    /// Install the disk refusal probe (boot): see [`Self::store_blocked`].
    pub fn set_disk_refusal_probe(&self, probe: WriteRefusalProbe) {
        let _ = self.disk_refusal.set(ProbeCell(probe));
    }

    /// Install the backend-health probe (boot): see [`AppState::admit`](crate::api::handlers::AppState::admit).
    pub fn set_health_refusal_probe(&self, probe: WriteRefusalProbe) {
        let _ = self.health_refusal.set(ProbeCell(probe));
    }

    /// The job that holds `bucket`, as the maintenance fact of [`verdict`].
    pub fn busy_job(&self, bucket: &str) -> Option<BusyJob> {
        let key = bucket.to_ascii_lowercase();
        let kind = self.busy.load().get(&key).cloned()?;
        let waits_for_disk = self
            .busy_job
            .load()
            .get(&key)
            .is_some_and(|id| self.is_disk_deferred(*id));
        Some(BusyJob {
            kind,
            waits_for_disk,
        })
    }

    /// The facts of a background write into `bucket`, from memory: the
    /// job that holds it, the write probe and (a store) the disk probe.
    fn background_facts(&self, bucket: &str, kind: WriteKind) -> GateFacts {
        let ask =
            |cell: &std::sync::OnceLock<ProbeCell>| cell.get().and_then(|probe| (probe.0)(bucket));
        GateFacts {
            maintenance: self.busy_job(bucket),
            witness: ask(&self.write_refusal),
            disk: match kind {
                WriteKind::Store => ask(&self.disk_refusal),
                WriteKind::FreesSpace => None,
            },
            ..GateFacts::default()
        }
    }

    /// THE check of a background writer that FREES space or stores no
    /// bytes (a delete) before it writes into `bucket`: why it must stop as
    /// deferred (a maintenance job rewrites the bucket, or the encryption
    /// witness refuses this node's writes to it), or `None`. Memory only.
    /// It never reports a full disk. A writer that stores bytes asks
    /// [`Self::store_blocked`] (source guard
    /// `background_writers_ask_write_blocked`).
    pub fn write_blocked(&self, bucket: &str) -> Option<String> {
        self.blocked(bucket, WriteKind::FreesSpace)
    }

    /// [`Self::write_blocked`] for a writer that stores bytes (a copy, a
    /// transition): it also stops while the disk of the bucket's filesystem
    /// backend is at level critical.
    pub fn store_blocked(&self, bucket: &str) -> Option<String> {
        self.blocked(bucket, WriteKind::Store)
    }

    /// [`Self::write_blocked`] or [`Self::store_blocked`] by `kind`.
    pub fn blocked(&self, bucket: &str, kind: WriteKind) -> Option<String> {
        self.refusal_of(bucket, kind).map(WriteRefusal::into_reason)
    }

    /// Why a replication RUN into `bucket` must not start (or must stop) as
    /// deferred, or `None`. A maintenance job or the encryption witness
    /// defers the whole run. A full disk (level critical) defers it only when
    /// the rule has nothing but copies to do: a rule that replicates deletes
    /// still has work that frees space, so its run goes on, and each COPY
    /// is refused on its own ([`admit_stores`], the walk's
    /// `Event::CopyDeferred`).
    pub fn run_blocked(&self, bucket: &str, replicate_deletes: bool) -> Option<String> {
        run_verdict(self.refusal_of(bucket, WriteKind::Store), replicate_deletes)
    }

    /// [`Self::blocked`], with the cause kept apart.
    fn refusal_of(&self, bucket: &str, kind: WriteKind) -> Option<WriteRefusal> {
        let facts = self.background_facts(bucket, kind);
        verdict(bucket, &facts, Writer::Background, Access::Write(kind)).err()
    }

    /// THE admission of one background write that STORES bytes (a
    /// replication copy) into `bucket`: count it as in flight FIRST, then
    /// ask [`Self::store_blocked`]. A maintenance job that arms at any
    /// moment either sees the count (its drain waits for the write) or the
    /// write sees the job (the guard drops, the caller defers). Checking
    /// first and counting after left a window where the drain saw 0 and
    /// the write still landed (F9). Hold the guard until the write ends.
    /// Source guard `background_writers_are_admitted`.
    pub fn admit_background_write(
        self: &Arc<Self>,
        bucket: &str,
    ) -> Result<Admitted, WriteRefusal> {
        admit_stores(Some(self), &[bucket])
    }

    /// [`Self::admit_background_write`] for an action of a known kind: the
    /// event consumer asks it per action, so a delete (it frees space) is
    /// never refused for a full disk.
    pub fn admit_background(
        self: &Arc<Self>,
        bucket: &str,
        kind: WriteKind,
    ) -> Result<Admitted, WriteRefusal> {
        admit_buckets(Some(self), &[(bucket, kind)])
    }

    /// The page admission of a job whose batches count themselves and ask
    /// the gate again before each item (a delete job): every background
    /// gate of `targets`, no count.
    pub fn admit_page(&self, targets: &[(&str, WriteKind)]) -> Result<Admitted, WriteRefusal> {
        if let Some(refusal) = targets.iter().find_map(|(b, k)| self.refusal_of(b, *k)) {
            return Err(refusal);
        }
        Ok(Admitted::new(
            targets,
            targets.iter().map(|_| None).collect(),
        ))
    }

    /// The kind of the job that gates this bucket, if one does.
    pub fn busy_kind(&self, bucket: &str) -> Option<String> {
        self.busy.load().get(&bucket.to_ascii_lowercase()).cloned()
    }

    /// Recompute the busy set from the active job rows. Call it with the DB
    /// guard of the row transition still held, so two syncs store in the
    /// order of the transitions. A DB that cannot be read changes nothing
    /// (fail closed: the keys stay armed until the next sync).
    pub fn sync_from(&self, db: &JobsDb) {
        let arms = match db.jobs().oneoff_gate_arms() {
            Ok(arms) => arms,
            Err(e) => {
                tracing::warn!("maintenance: write gate not synced (the DB read failed): {e}");
                return;
            }
        };
        let mut unwinding = self.unwinding.lock();
        // A settled job leaves no unwind release behind.
        unwinding.retain(|id| arms.iter().any(|a| a.job_id == *id));
        // A job that settled (or was cancelled while it waited) leaves no wait.
        self.disk_deferred
            .retain(|id, _| arms.iter().any(|a| a.job_id == *id));
        self.busy.store(Arc::new(busy_set(&arms, &unwinding)));
        self.busy_job.store(Arc::new(busy_jobs(&arms, &unwinding)));
        self.armed.notify_waiters();
    }

    /// Does the gate hold a bucket for this job now? A re-encrypt whose
    /// rewrites are conditional holds none: client writes go on, so it has no
    /// wait to open for deletes and nothing to drain.
    pub fn arms_job(&self, job_id: i64) -> bool {
        self.busy_job.load().values().any(|id| *id == job_id)
    }

    /// The job `job_id` waits for disk space until `until` (unix seconds):
    /// deletes into its bucket pass meanwhile. See `disk_deferred`.
    pub fn mark_disk_deferred(&self, job_id: i64, until: i64) {
        self.disk_deferred.insert(job_id, until);
    }

    /// The job runs again (or is gone): the gate is whole.
    pub fn clear_disk_deferred(&self, job_id: i64) {
        self.disk_deferred.remove(&job_id);
    }

    /// Did the job wait for disk space, whatever the time now? A job is
    /// claimed only AFTER its wait ended (`until` is past), so this ignores
    /// the time: the deletes that the wait admitted may still be running.
    pub fn has_disk_mark(&self, job_id: i64) -> bool {
        self.disk_deferred.contains_key(&job_id)
    }

    /// Close the wait NOW (a delete is refused from this moment) but keep the
    /// mark: it ends only after the deletes that the wait admitted were
    /// drained ([`Self::clear_disk_deferred`]).
    pub fn close_disk_deferred(&self, job_id: i64) {
        if let Some(mut until) = self.disk_deferred.get_mut(&job_id) {
            *until = 0;
        }
    }

    /// Does the job wait for disk space now?
    pub fn is_disk_deferred(&self, job_id: i64) -> bool {
        self.disk_deferred
            .get(&job_id)
            .is_some_and(|until| *until > crate::config_db::job_store::current_unix_seconds())
    }

    /// [`Self::busy_kind`] for a write of `kind`: a job that waits for disk
    /// space does not hold back a write that frees space.
    pub fn busy_kind_for(&self, bucket: &str, kind: WriteKind) -> Option<String> {
        let key = bucket.to_ascii_lowercase();
        let busy = self.busy.load().get(&key).cloned()?;
        if kind == WriteKind::FreesSpace {
            let waiting = self
                .busy_job
                .load()
                .get(&key)
                .is_some_and(|id| self.is_disk_deferred(*id));
            if waiting {
                return None;
            }
        }
        Some(busy)
    }

    /// A migrate that stops before its flip (cancel or failure) makes the
    /// source authoritative again, so clients may write to it at once, not
    /// after the staged-copy cleanup. The row is still active until the
    /// worker settles it; this is the one release that its row does not
    /// drive. The staging route stays gated until the row settles.
    pub fn release_for_unwind(&self, job_id: i64, db: &JobsDb) {
        self.unwinding.lock().insert(job_id);
        self.sync_from(db);
    }

    /// Test-only: add a bucket by hand. Production code derives the set.
    #[cfg(test)]
    pub fn set_busy(&self, bucket: &str) {
        let _g = self.unwinding.lock();
        let mut next = HashMap::clone(&self.busy.load());
        next.insert(bucket.to_ascii_lowercase(), "reencrypt".to_string());
        self.busy.store(Arc::new(next));
        self.armed.notify_waiters();
    }

    /// Test-only: a re-encrypt of `bucket` that WAITS FOR DISK SPACE holds
    /// it: a write that frees space passes, a write that stores does not.
    #[cfg(test)]
    pub fn hold_for_disk(&self, bucket: &str) {
        let db = JobsDb::in_memory("t").unwrap();
        let id = db
            .jobs()
            .oneoff_create("reencrypt", bucket, "counting", None, "admin", 1)
            .unwrap()
            .unwrap();
        self.sync_from(&db);
        self.mark_disk_deferred(
            id,
            crate::config_db::job_store::current_unix_seconds() + 600,
        );
        assert!(self.is_busy(bucket));
    }

    /// Test-only: remove a bucket by hand. Production code derives the set.
    #[cfg(test)]
    pub fn clear(&self, bucket: &str) {
        let _g = self.unwinding.lock();
        let mut next = HashMap::clone(&self.busy.load());
        next.remove(&bucket.to_ascii_lowercase());
        self.busy.store(Arc::new(next));
    }

    /// Number of S3 write requests currently in flight for `bucket`.
    pub fn inflight_writes(&self, bucket: &str) -> i64 {
        // SeqCst fence: a drain arms the gate (`busy` store), then reads the
        // counts; a request counts, then reads `busy`
        // ([`check_verified_request`], with the same fence). Each side
        // writes one location and reads the other, so without both fences
        // each could miss the other's write. With them, one side sees the
        // other: the drain sees the count, or the request sees the gate.
        std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
        self.inflight_writes
            .get(&bucket.to_ascii_lowercase())
            .map(|v| *v)
            .unwrap_or(0)
    }

    /// Public because long-running ADMIN write loops (bulk copy/move/
    /// delete) must participate in the drain alongside the S3 middleware.
    pub fn write_started(&self, bucket: &str) {
        *self
            .inflight_writes
            .entry(bucket.to_ascii_lowercase())
            .or_insert(0) += 1;
    }

    pub fn write_finished(&self, bucket: &str) {
        let key = bucket.to_ascii_lowercase();
        if let Some(mut v) = self.inflight_writes.get_mut(&key) {
            *v -= 1;
            if *v <= 0 {
                drop(v);
                // Best-effort cleanup; a racing increment simply re-creates
                // the entry, counts stay correct because entry() starts at 0.
                self.inflight_writes.remove_if(&key, |_, v| *v <= 0);
            }
        }
    }

    /// RAII in-flight-write registration. Increments the counter now and
    /// decrements on drop, so a cancelled request future (client disconnect
    /// mid-body → hyper drops the handler) still releases its slot. Straight-
    /// line `write_started`/`write_finished` leaks the counter on cancellation,
    /// permanently marking the bucket busy and failing every later drain (H12).
    pub fn begin_write(self: &Arc<Self>, bucket: &str) -> WriteGuard {
        self.write_started(bucket);
        WriteGuard {
            gate: Arc::clone(self),
            bucket: bucket.to_ascii_lowercase(),
            background: false,
        }
    }

    /// [`Self::begin_write`] for a background writer (counted apart too).
    ///
    /// Order (review of #166): the background count goes up BEFORE the
    /// total and down AFTER it (`WriteGuard::drop`), so a drain that reads
    /// the total, then the background count, never sees a background
    /// write in the total that the background count misses.
    fn begin_background_write(self: &Arc<Self>, bucket: &str) -> WriteGuard {
        let key = bucket.to_ascii_lowercase();
        bump(&self.inflight_background, &key, 1);
        self.write_started(&key);
        WriteGuard {
            gate: Arc::clone(self),
            bucket: key,
            background: true,
        }
    }

    /// A write that a response body runs (the store of a long
    /// CompleteMultipartUpload): no request deadline bounds it, so the drain
    /// counts it as background (a drain that times out on it defers its job
    /// instead of failing).
    pub fn begin_body_write(self: &Arc<Self>, bucket: &str) -> WriteGuard {
        self.begin_background_write(bucket)
    }

    /// Of [`Self::inflight_writes`], the background writes.
    pub fn inflight_background_writes(&self, bucket: &str) -> i64 {
        self.inflight_background
            .get(&bucket.to_ascii_lowercase())
            .map(|v| *v)
            .unwrap_or(0)
    }
}

/// Proof that background writes into some buckets are admitted: each
/// bucket counted as in flight, then checked ([`admit_all`]). Only the
/// admission makes one, and the background writers' copy and delete
/// (`crate::transfer::admitted`) take it by reference, so a write cannot run without a
/// live admission of its bucket (dropping the guard before the write does
/// not compile). The counts end when it drops.
#[derive(Debug)]
#[must_use = "dropping the admission ends the in-flight-write window"]
pub struct Admitted {
    /// Each admitted bucket with the kind of write it passed.
    targets: Vec<(String, WriteKind)>,
    /// `None` per bucket without a gate (no maintenance job can exist).
    guards: Vec<Option<WriteGuard>>,
    /// A background admission ([`admit_buckets`]): every commit of its
    /// writes holds a count of it ([`Self::commit_counted`]).
    background: bool,
}

/// The bucket of [`Admitted::for_test`]: no bucket name can be it.
#[cfg(test)]
const ANY_BUCKET_FOR_TEST: &str = "\0any";

impl Clone for Admitted {
    /// The same admission, with another count of each counted bucket: a
    /// commit task that owns the clone keeps the count to its end.
    fn clone(&self) -> Self {
        Self {
            targets: self.targets.clone(),
            guards: self
                .guards
                .iter()
                .map(|g| g.as_ref().map(WriteGuard::another))
                .collect(),
            background: self.background,
        }
    }
}

/// A second count of an admission's writes, for a commit that runs in its
/// own task ([`Admitted::commit_count`]). It ends when the task drops it,
/// whatever became of the admission.
#[derive(Debug)]
pub struct CommitCount {
    _guards: Vec<WriteGuard>,
    /// A share of the request's slots (global cap, backend share): a client
    /// commit that outlives its request keeps them to its end.
    _slots: Option<HeldSlots>,
}

/// The request slots of one request (the global cap and the backend share),
/// as a shared handle: the permits go back when the last handle drops.
#[derive(Clone)]
pub struct HeldSlots(Arc<dyn std::any::Any + Send + Sync>);

impl std::fmt::Debug for HeldSlots {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HeldSlots")
    }
}

impl HeldSlots {
    pub fn new<T: Send + Sync + 'static>(permits: T) -> Self {
        Self(Arc::new(permits))
    }

    /// What the request's extensions carry: it cannot keep the slots by
    /// itself, so a response body that holds the request does not hold them.
    pub fn offer(&self) -> SlotsOffer {
        SlotsOffer(Arc::downgrade(&self.0))
    }
}

/// A request extension: the slots of the request while it holds them. A
/// commit task that takes a share ([`CommitCount::holding`]) keeps them.
#[derive(Clone)]
pub struct SlotsOffer(std::sync::Weak<dyn std::any::Any + Send + Sync>);

impl CommitCount {
    /// A count of no bucket: a request that no gate counts (a read, or a
    /// bucket without a gate) still passes a [`Counted`].
    pub fn none() -> Self {
        Self {
            _guards: vec![],
            _slots: None,
        }
    }

    /// Hold a share of the request's slots to this count's end, when the
    /// request still holds them.
    pub fn holding(mut self, extensions: &axum::http::Extensions) -> Self {
        self._slots = extensions
            .get::<SlotsOffer>()
            .and_then(|offer| offer.0.upgrade())
            .map(HeldSlots);
        self
    }

    /// The count of one body write ([`WriteGate::begin_body_write`]).
    pub fn of_body_write(guard: WriteGuard) -> Self {
        Self {
            _guards: vec![guard],
            _slots: None,
        }
    }

    /// Does it hold a background (maintenance) write count?
    pub fn is_background(&self) -> bool {
        self._guards.iter().any(|g| g.background)
    }
}

/// The count a write holds while it runs, passed to every write point (a
/// client or admin write, a copy, a delete): required, so a path cannot
/// leave it out. A server request path passes [`request_counted`]; only
/// the maintenance jobs can say [`Counted::NoGate`] (source guard
/// `no_gate_is_named_only_by_the_jobs`).
#[derive(Debug, Clone)]
pub enum Counted {
    /// The write runs in a task that holds this count to its end.
    By(Arc<CommitCount>),
    /// No gate can see this writer.
    NoGate(NoGateReason),
}

/// Why a writer holds no count. Built only in the maintenance jobs (see
/// [`Counted`]).
#[derive(Debug, Clone, Copy)]
pub struct NoGateReason(NoGate);

#[derive(Debug, Clone, Copy)]
enum NoGate {
    JobRun,
}

impl NoGateReason {
    /// A maintenance job whose admission supplies the count
    /// (`transfer::admitted`) or that holds the bucket itself.
    pub(crate) fn maintenance_job() -> Self {
        Self(NoGate::JobRun)
    }

    /// Who runs without a count, for a log line.
    pub fn label(&self) -> &'static str {
        match self.0 {
            NoGate::JobRun => "a maintenance job",
        }
    }
}

/// The placeholder of a background copy's request: `transfer::admitted`
/// replaces it with the admission's count before the copy runs.
pub static BY_ADMISSION: Counted = Counted::NoGate(NoGateReason(NoGate::JobRun));

/// [`Counted::for_test`] as a place a request can borrow.
#[cfg(any(test, feature = "test-support"))]
pub(crate) static NO_GATE_FOR_TEST: Counted = Counted::NoGate(NoGateReason(NoGate::JobRun));

impl Counted {
    /// A writer under test that no gate counts.
    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        Self::NoGate(NoGateReason::maintenance_job())
    }

    /// Do background copies read the source before the commit task (a cut
    /// then cancels the reads)? Only a maintenance admission counts so.
    pub fn reads_ahead(&self) -> bool {
        matches!(self, Self::By(c) if c.is_background())
    }
}

impl Admitted {
    /// One more count of every bucket this admission counts. A commit that
    /// must land after its caller is dropped holds it until the commit
    /// returns, so a drain never reads 0 while that write is pending.
    pub fn commit_count(&self) -> CommitCount {
        CommitCount {
            _guards: self
                .guards
                .iter()
                .flatten()
                .map(WriteGuard::another)
                .collect(),
            _slots: None,
        }
    }

    /// Has a maintenance job armed a bucket of this admission since it was
    /// made? The admission passed the gate, so a bucket that the gate holds
    /// now (for the kind of this write) was armed after it. An admission with
    /// no counted bucket (a job hold, a page, a test) is never cut.
    pub fn is_cut(&self) -> bool {
        let Some(gate) = self.gate() else {
            return false;
        };
        self.targets
            .iter()
            .any(|(bucket, kind)| gate.is_busy_for(bucket, *kind))
    }

    /// Resolves when [`Self::is_cut`] holds; never for an admission that
    /// cannot be cut. A copy races its prepare phase against it
    /// (`transfer::admitted::bounded`).
    pub async fn cut(&self) {
        let Some(gate) = self.gate() else {
            return std::future::pending().await;
        };
        loop {
            // Armed before the check: an arm in between wakes this wait.
            let armed = gate.armed.notified();
            if self.is_cut() {
                return;
            }
            armed.await;
        }
    }

    /// The gate that counts this admission, when one does.
    fn gate(&self) -> Option<&Arc<WriteGate>> {
        self.guards.iter().flatten().map(|g| &g.gate).next()
    }

    /// The count that a commit of a background admission's write holds to
    /// its end; `None` for a request's or a job hold's (the writer passes its own).
    pub fn commit_counted(&self) -> Option<Counted> {
        self.background
            .then(|| Counted::By(Arc::new(self.commit_count())))
    }

    /// Does this admission cover writes into `bucket`?
    /// Names compare trimmed and case-insensitive, as the rule's write
    /// buckets are built (`lifecycle::planner::rule_write_buckets` trims).
    pub fn covers(&self, bucket: &str) -> bool {
        self.kind_for(bucket).is_some()
    }

    /// The kind of write admitted into `bucket`: a store covers a delete too
    /// (its verdict asks every gate a delete asks).
    pub fn kind_for(&self, bucket: &str) -> Option<WriteKind> {
        #[cfg(test)]
        if self.targets.iter().any(|(b, _)| b == ANY_BUCKET_FOR_TEST) {
            return Some(WriteKind::Store);
        }
        let mut found = None;
        for (b, kind) in &self.targets {
            if b.trim().eq_ignore_ascii_case(bucket.trim()) {
                found = Some(match (found, kind) {
                    (Some(WriteKind::Store), _) | (_, WriteKind::Store) => WriteKind::Store,
                    _ => WriteKind::FreesSpace,
                });
            }
        }
        found
    }

    /// Does this admission cover a write of `kind` into `bucket`?
    pub fn covers_write(&self, bucket: &str, kind: WriteKind) -> bool {
        matches!(
            (self.kind_for(bucket), kind),
            (Some(WriteKind::Store), _) | (Some(WriteKind::FreesSpace), WriteKind::FreesSpace)
        )
    }

    /// THE check of an engine write: a write outside its admission is a bug,
    /// loud in tests and logged in production (refusing it there would lose
    /// data that the caller believes written).
    pub fn check(&self, bucket: &str, kind: WriteKind) {
        let ok = self.covers_write(bucket, kind);
        debug_assert!(
            ok,
            "a {kind:?} write into '{bucket}' outside its admission {self:?}"
        );
        if !ok {
            tracing::error!("{kind:?} write into '{bucket}' outside its admission {self:?}");
        }
    }
}

/// THE admission of background writes into `buckets`: each is counted,
/// THEN checked, so a maintenance job that arms at any moment either sees
/// the count or is seen (all counts drop, `Err`). Without a gate (`None`:
/// tests, a node with no maintenance plane) the writes are admitted
/// uncounted.
///
/// `admit_all` is for writes that free space or store no bytes (deletes):
/// it never reports a full disk. [`admit_stores`] is for writes that store
/// bytes; [`admit_buckets`] takes the kind per bucket.
pub fn admit_all(
    gate: Option<&Arc<WriteGate>>,
    buckets: &[&str],
) -> Result<Admitted, WriteRefusal> {
    let kinds: Vec<(&str, WriteKind)> = buckets
        .iter()
        .map(|b| (*b, WriteKind::FreesSpace))
        .collect();
    admit_buckets(gate, &kinds)
}

/// [`admit_all`] for writes that STORE bytes into `buckets`: the gate also
/// refuses while the disk of a bucket's filesystem backend is at level
/// critical.
pub fn admit_stores(
    gate: Option<&Arc<WriteGate>>,
    buckets: &[&str],
) -> Result<Admitted, WriteRefusal> {
    let kinds: Vec<(&str, WriteKind)> = buckets.iter().map(|b| (*b, WriteKind::Store)).collect();
    admit_buckets(gate, &kinds)
}

/// THE admission, with the kind of write per bucket (a lifecycle transition
/// stores into its destination and only deletes from its source).
pub fn admit_buckets(
    gate: Option<&Arc<WriteGate>>,
    buckets: &[(&str, WriteKind)],
) -> Result<Admitted, WriteRefusal> {
    let mut guards = Vec::with_capacity(buckets.len());
    for (bucket, _) in buckets {
        guards.push(gate.map(|g| g.begin_background_write(bucket)));
    }
    if let Some(gate) = gate {
        if let Some(refusal) = buckets
            .iter()
            .find_map(|(b, kind)| gate.refusal_of(b, *kind))
        {
            return Err(refusal); // `guards` drop: no longer counted.
        }
    }
    let mut admitted = Admitted::new(buckets, guards);
    admitted.background = true;
    Ok(admitted)
}

impl Admitted {
    /// THE constructor (source guard `admitted_has_one_constructor`).
    fn new(targets: &[(&str, WriteKind)], guards: Vec<Option<WriteGuard>>) -> Self {
        Admitted {
            targets: targets.iter().map(|(b, k)| (b.to_string(), *k)).collect(),
            guards,
            background: false,
        }
    }

    /// The writes of a maintenance job (re-encrypt, migrate, backfill) into
    /// the bucket that its own row holds: the gate refuses every admission
    /// there, so the job's walk asks what refuses it (`WalkStep::refused`).
    /// Source guard `job_holds_are_named_only_by_the_holding_jobs`.
    pub(crate) fn job_hold(targets: &[(&str, WriteKind)]) -> Self {
        Self::new(targets, targets.iter().map(|_| None).collect())
    }

    /// The quota gate of a write of `incoming` bytes of `key` into
    /// `bucket`, which this admission must cover. See
    /// [`crate::api::handlers::object_helpers::check_quota_for_write`].
    pub(crate) async fn reserve_bytes(
        &self,
        state: &Arc<crate::api::handlers::AppState>,
        bucket: &str,
        key: &str,
        incoming: u64,
    ) -> Result<
        crate::api::handlers::object_helpers::QuotaVerdict,
        crate::api::handlers::object_helpers::QuotaStop,
    > {
        debug_assert!(self.covers(bucket), "a quota check outside the admission");
        crate::api::handlers::object_helpers::check_quota_for_write(state, bucket, key, incoming)
            .await
    }

    /// THE admission of test code: every bucket, every kind, counted by
    /// nothing (leaked, so a detached test future may hold it).
    #[cfg(test)]
    pub(crate) fn for_test() -> &'static Self {
        static ANY: std::sync::OnceLock<Admitted> = std::sync::OnceLock::new();
        ANY.get_or_init(|| Self::new(&[(ANY_BUCKET_FOR_TEST, WriteKind::Store)], vec![None]))
    }

    /// The admission of the memory-bound test binary: stores into `buckets`.
    #[cfg(feature = "test-support")]
    pub(crate) fn for_test_buckets(buckets: &[&str]) -> Self {
        let targets: Vec<_> = buckets.iter().map(|b| (*b, WriteKind::Store)).collect();
        Self::new(&targets, buckets.iter().map(|_| None).collect())
    }
}

/// Who writes into a bucket: [`verdict`] asks a different set of gates for
/// each. JobKind arrives with the job spine (P6b); until then every job is
/// `Background`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Writer {
    /// An S3 request: the s3s handlers and the form POST.
    Client,
    /// An admin API write: a bulk copy or move, the start of a delete job.
    Admin,
    /// A job: replication, lifecycle, maintenance. Not refused by
    /// `replication_target_only` (replication is the single writer of a
    /// mirror); backend health is its job-level check (`BackendCheck`).
    Background,
}

/// What a request does to its bucket. A read asks only the gates that
/// refuse every request (reserved bucket, backend health).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    Write(WriteKind),
}

/// The job that holds a bucket ([`GateFacts::maintenance`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusyJob {
    /// Its kind (`reencrypt`, `migrate`, …), for the refusal's words.
    pub kind: String,
    /// It waits for disk space: a write that frees space passes.
    pub waits_for_disk: bool,
}

/// What the gates know about one bucket now; `None` = that gate passes.
/// Who gathers which fact: the hook ([`check_verified_request_q`]),
/// [`AppState::admit`](crate::api::handlers::AppState::admit) (client and admin) and the background admission.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GateFacts {
    /// A maintenance job holds the bucket.
    pub maintenance: Option<BusyJob>,
    /// The coordination bucket: the reason.
    pub reserved: Option<String>,
    /// A name that a bucket lists in `previous_locations`: the reason. It
    /// refuses a store only; reads and deletes keep working.
    pub reserved_name: Option<String>,
    /// The bucket's backend is unhealthy: the message.
    pub unhealthy: Option<String>,
    /// The encryption witness or the key sentinel refuses this node's
    /// writes (background writers; it also carries the atomic-write block).
    pub witness: Option<String>,
    /// The write rule of proxy-encrypted buckets (N2).
    pub atomic: Option<crate::coordination::atomicity::WriteBlock>,
    /// `replication_target_only`: the reason.
    pub target_only: Option<String>,
    /// The disk of the bucket's filesystem backend is at level critical.
    pub disk: Option<String>,
}

impl GateFacts {
    /// Only the facts of the configuration (reserved bucket, the
    /// atomic-write block, `replication_target_only`): what refuses the
    /// START of a job that waits out the others (a delete job).
    pub fn lasting(self) -> Self {
        Self {
            reserved: self.reserved,
            atomic: self.atomic,
            target_only: self.target_only,
            ..Self::default()
        }
    }
}

/// THE refusal vocabulary: every refused write names one of these, as
/// `x-deltaglider-reason` on the S3 wire and as `reason` in the admin error.
/// In gate order ([`verdict`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RefusalReason {
    Maintenance,
    ReservedBucket,
    BackendUnavailable,
    WritesRefused,
    EncryptionUnverified,
    ReadOnly,
    ReplicationTargetOnly,
    UploadsPaused,
}

impl RefusalReason {
    /// The wire name.
    pub fn slug(self) -> &'static str {
        match self {
            Self::Maintenance => "maintenance",
            Self::ReservedBucket => "reserved-bucket",
            Self::BackendUnavailable => "backend-unavailable",
            Self::WritesRefused => "writes-refused",
            Self::EncryptionUnverified => "encryption-unverified",
            Self::ReadOnly => "read-only",
            Self::ReplicationTargetOnly => "replication-target-only",
            Self::UploadsPaused => crate::disk_watch::UPLOADS_PAUSED_REASON,
        }
    }
}

/// THE decision of every write gate, in ONE fixed order: maintenance,
/// reserved bucket (a listed old name, for a store), backend health, encryption (witness, then the
/// atomic-write block), `replication_target_only`, disk. The first gate
/// that refuses answers. A read asks only the reserved bucket and backend
/// health; a write that frees space never asks the disk, and passes a job
/// that waits for disk space. The spool level is asked at each spool
/// reservation (`SpoolDir::write_refusal`), not here: only a write that
/// needs a spool file asks it. Pure.
pub fn verdict(
    bucket: &str,
    facts: &GateFacts,
    writer: Writer,
    access: Access,
) -> Result<(), WriteRefusal> {
    let request = writer != Writer::Background;
    let write = match access {
        Access::Read => None,
        Access::Write(kind) => Some(kind),
    };
    if let (Some(kind), Some(job)) = (write, &facts.maintenance) {
        if !(kind == WriteKind::FreesSpace && job.waits_for_disk) {
            return Err(WriteRefusal::Maintenance {
                bucket: bucket.to_string(),
                job: job.kind.clone(),
            });
        }
    }
    if let (Some(WriteKind::Store), Some(reason)) = (write, &facts.reserved_name) {
        return Err(WriteRefusal::Reserved(reason.clone()));
    }
    if request {
        if let Some(reason) = &facts.reserved {
            return Err(WriteRefusal::Reserved(reason.clone()));
        }
        if let Some(message) = &facts.unhealthy {
            return Err(WriteRefusal::Unhealthy(message.clone()));
        }
    }
    let Some(kind) = write else {
        return Ok(());
    };
    if let Some(why) = &facts.witness {
        return Err(WriteRefusal::Refused(why.clone()));
    }
    if let Some(block) = &facts.atomic {
        return Err(WriteRefusal::Atomic {
            bucket: bucket.to_string(),
            block: block.clone(),
        });
    }
    if request {
        if let Some(reason) = &facts.target_only {
            return Err(WriteRefusal::TargetOnly(reason.clone()));
        }
    }
    if kind == WriteKind::Store {
        if let Some(why) = &facts.disk {
            return Err(WriteRefusal::Disk(why.clone()));
        }
    }
    Ok(())
}

impl crate::api::handlers::AppState {
    /// THE admission of a client or admin write: every gate of [`verdict`]
    /// for each `(bucket, kind)`, the first refusal in gate order. A
    /// client's in-flight count is its request's ([`RequestWriteCount`]);
    /// an admin bulk loop counts each item. So the permit holds no count.
    pub async fn admit(
        &self,
        writer: Writer,
        targets: &[(&str, WriteKind)],
    ) -> Result<Admitted, WriteRefusal> {
        debug_assert!(writer != Writer::Background, "a job asks admit_buckets");
        for (bucket, kind) in targets {
            let facts = self.write_facts(bucket, *kind).await;
            if let Err(refusal) = verdict(bucket, &facts, writer, Access::Write(*kind)) {
                // A refusal before any handler logs (#187).
                tracing::warn!(
                    "{} write to bucket {bucket} refused: {}",
                    if writer == Writer::Client {
                        "client"
                    } else {
                        "admin"
                    },
                    refusal.reason()
                );
                return Err(refusal);
            }
        }
        Ok(Admitted::new(
            targets,
            targets.iter().map(|_| None).collect(),
        ))
    }

    /// The facts of a client or admin write into `bucket`. The router
    /// resolves a bucket whose home it does not know yet (one HeadBucket
    /// round), so the atomic-write block and the disk judge its real backend.
    pub async fn write_facts(&self, bucket: &str, kind: WriteKind) -> GateFacts {
        let engine = self.engine.load_full();
        let registry = engine.bucket_policy_registry();
        let gate = &self.write_gate;
        GateFacts {
            maintenance: gate.busy_job(bucket),
            reserved: registry.reserved_bucket_reason(bucket),
            reserved_name: match kind {
                WriteKind::Store => engine.reserved_name(bucket).await,
                WriteKind::FreesSpace => None,
            },
            unhealthy: gate
                .health_refusal
                .get()
                .and_then(|probe| (probe.0)(bucket)),
            witness: None,
            atomic: self.atomic_write_block(bucket).await,
            target_only: registry.client_write_block_reason(bucket),
            disk: match kind {
                WriteKind::Store => crate::disk_watch::bucket_write_refusal(&engine, bucket).await,
                WriteKind::FreesSpace => None,
            },
        }
    }
}

/// Why a write was refused: one [`RefusalReason`] and what its answer
/// needs. A background writer defers (the key waits), it never records a
/// failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteRefusal {
    /// A maintenance job rewrites the bucket: it ends on its own.
    Maintenance { bucket: String, job: String },
    /// The coordination bucket: no client or admin write, ever.
    Reserved(String),
    /// The bucket's backend is unhealthy.
    Unhealthy(String),
    /// This node refuses writes to the bucket (the encryption witness, the
    /// key sentinel): it may last.
    Refused(String),
    /// The write rule of proxy-encrypted buckets: pending or read-only.
    Atomic {
        bucket: String,
        block: crate::coordination::atomicity::WriteBlock,
    },
    /// `replication_target_only`: replication is the single writer.
    TargetOnly(String),
    /// The disk of the bucket's filesystem backend is at level critical: a
    /// copy waits, a delete does not (it frees space), so the writer defers
    /// the ITEM and goes on with what frees space.
    Disk(String),
}

impl WriteRefusal {
    /// The reason of [`RefusalReason`]'s list.
    pub fn reason_kind(&self) -> RefusalReason {
        match self {
            Self::Maintenance { .. } => RefusalReason::Maintenance,
            Self::Reserved(_) => RefusalReason::ReservedBucket,
            Self::Unhealthy(_) => RefusalReason::BackendUnavailable,
            Self::Refused(_) => RefusalReason::WritesRefused,
            Self::Atomic { block, .. } if block.is_read_only() => RefusalReason::ReadOnly,
            Self::Atomic { .. } => RefusalReason::EncryptionUnverified,
            Self::TargetOnly(_) => RefusalReason::ReplicationTargetOnly,
            Self::Disk(_) => RefusalReason::UploadsPaused,
        }
    }

    /// The words for a log line or a job's run history.
    pub fn reason(&self) -> String {
        match self {
            Self::Maintenance { bucket, job } => {
                format!("bucket '{bucket}' has an active maintenance job ({job})")
            }
            Self::Atomic { bucket, block } => block.admin_message(bucket),
            Self::Reserved(r)
            | Self::Unhealthy(r)
            | Self::Refused(r)
            | Self::TargetOnly(r)
            | Self::Disk(r) => r.clone(),
        }
    }

    pub fn into_reason(self) -> String {
        self.reason()
    }

    pub fn is_maintenance(&self) -> bool {
        matches!(self, WriteRefusal::Maintenance { .. })
    }

    /// A full disk and nothing else: the refusal of a copy only.
    pub fn is_disk(&self) -> bool {
        matches!(self, WriteRefusal::Disk(_))
    }

    /// The S3 answer: fixed phrases (the admin texts name backends) and
    /// the reason as `x-deltaglider-reason`.
    pub fn to_s3_error(&self) -> crate::api::errors::S3Error {
        use crate::api::errors::S3Error;
        let error = match self {
            Self::Maintenance { bucket, job } => S3Error::SlowDown(refusal_message(bucket, job)),
            Self::Reserved(r) | Self::TargetOnly(r) => S3Error::AccessDeniedReason(r.clone()),
            Self::Unhealthy(m) => S3Error::ServiceUnavailable(m.clone()),
            Self::Refused(m) => S3Error::SlowDown(m.clone()),
            Self::Atomic { bucket, block } => block.to_s3_error(bucket, false),
            // Carries its reason already.
            Self::Disk(_) => return S3Error::UploadsPaused,
        };
        S3Error::Gated {
            reason: self.reason_kind().slug(),
            error: Box::new(error),
        }
    }

    /// The admin answer: 409 for a maintenance job, 403 for a refusal by
    /// configuration, 503 for a state that passes; `reason` names it.
    pub fn to_admin_error(&self) -> crate::api::admin::AdminError {
        use crate::api::admin::AdminError;
        let error = match self {
            Self::Maintenance { bucket, job } => AdminError::conflict(refusal_message(bucket, job)),
            Self::Reserved(r) | Self::TargetOnly(r) => AdminError::forbidden(r.clone()),
            Self::Unhealthy(m) | Self::Refused(m) => AdminError::unavailable(m.clone()),
            Self::Atomic { bucket, block } => AdminError::write_block(block, bucket),
            Self::Disk(_) => AdminError::uploads_paused(),
        };
        error.with_reason(self.reason_kind().slug())
    }
}

/// Decrements the gate's in-flight-write counter on drop — cancellation-safe.
#[must_use = "dropping the guard immediately ends the in-flight-write window"]
#[derive(Debug)]
pub struct WriteGuard {
    gate: Arc<WriteGate>,
    bucket: String,
    background: bool,
}

impl WriteGuard {
    /// A second count of the same bucket and kind, taken while this one
    /// lives, so the total never dips between them.
    fn another(&self) -> WriteGuard {
        if self.background {
            self.gate.begin_background_write(&self.bucket)
        } else {
            self.gate.begin_write(&self.bucket)
        }
    }

    /// A second count of this write's bucket, for a commit that must land
    /// after the caller is dropped (see [`CommitCount`]).
    pub fn commit_count(&self) -> CommitCount {
        CommitCount {
            _guards: vec![self.another()],
            _slots: None,
        }
    }

    /// The proof of a write into `bucket`, if this count covers it
    /// (case-insensitive). A writer that takes a [`DestWrite`] cannot run
    /// outside the count of its destination bucket.
    pub fn proof_for<'a>(&'a self, bucket: &'a str) -> Option<DestWrite<'a>> {
        self.bucket
            .eq_ignore_ascii_case(bucket)
            .then_some(DestWrite { bucket })
    }
}

/// See [`WriteGuard::proof_for`].
#[derive(Clone, Copy)]
pub struct DestWrite<'a> {
    bucket: &'a str,
}

impl DestWrite<'_> {
    pub fn bucket(&self) -> &str {
        self.bucket
    }
}

impl Drop for WriteGuard {
    fn drop(&mut self) {
        // The total first, then the background count (see
        // `begin_background_write`).
        self.gate.write_finished(&self.bucket);
        if self.background {
            bump(&self.gate.inflight_background, &self.bucket, -1);
        }
    }
}

/// The in-flight count of one S3 write request, shared with the request's
/// extensions. A request is counted only when it is VERIFIED and ADMITTED:
/// [`check_verified_request`] counts it, then asks the gate (count first,
/// so a job that arms at any moment either sees the count or refuses the
/// request), and ends the count at once on a refusal. The middleware only
/// puts the empty slot into the request. Nothing that is not yet verified
/// is in flight: once a bucket is gated, every request that is not yet
/// verified will be refused, so a drain ignores it, and a caller that
/// trickles a request head cannot hold a drain.
#[derive(Clone, Default)]
pub struct RequestWriteCount(Arc<parking_lot::Mutex<Option<WriteGuard>>>);

impl RequestWriteCount {
    /// Count the write now (once).
    fn admit(&self, gate: &Arc<WriteGate>, bucket: &str) {
        let mut slot = self.0.lock();
        if slot.is_none() {
            *slot = Some(gate.begin_write(bucket));
        }
    }

    /// A request's count as the verified-request check makes it (tests).
    #[cfg(test)]
    pub(crate) fn admitted_for_test(gate: &Arc<WriteGate>, bucket: &str) -> Self {
        let count = Self::default();
        count.admit(gate, bucket);
        count
    }

    /// A second count of this request's write, held by a commit task until
    /// the write returns, so a dropped request never ends it early. `None`:
    /// the request is not counted (a read, or no gate).
    pub fn commit_count(&self) -> Option<CommitCount> {
        self.0.lock().as_ref().map(WriteGuard::commit_count)
    }

    /// End the count (idempotent).
    pub fn release(&self) {
        self.0.lock().take();
    }
}

/// The request's second write count, for a commit task. A request that no
/// gate counts (a read, or no gate) gets a count of nothing: the write
/// still runs in its own task.
pub fn request_counted(extensions: &axum::http::Extensions) -> Counted {
    Counted::By(Arc::new(
        extensions
            .get::<RequestWriteCount>()
            .and_then(RequestWriteCount::commit_count)
            .unwrap_or_else(CommitCount::none)
            .holding(extensions),
    ))
}

/// Add `by` to `map[key]` (lowercased already); a count at 0 goes.
fn bump(map: &DashMap<String, i64>, key: &str, by: i64) {
    let mut entry = map.entry(key.to_string()).or_insert(0);
    *entry += by;
    if *entry <= 0 {
        drop(entry);
        map.remove_if(key, |_, v| *v <= 0);
    }
}

/// First path segment of an S3 request = the bucket (lowercased), decoded
/// as s3s decodes it (`/rele%61ses/k` is bucket `releases`). Root-level
/// requests (ListBuckets, health) have no bucket. A path that does not
/// decode has none either: s3s rejects it with `InvalidURI`.
/// Shared with the backend-health gate (`coordination::health`).
pub(crate) fn bucket_from_path(path: &str) -> Option<String> {
    crate::api::request_target::RequestTarget::parse(path, None)
        .ok()?
        .bucket()
        .map(str::to_ascii_lowercase)
}

fn is_write_method(method: &Method) -> bool {
    matches!(*method, Method::PUT | Method::POST | Method::DELETE)
}

/// Axum middleware on the S3 router: gives each write request its empty
/// [`RequestWriteCount`]. It counts and refuses NOTHING: it runs before s3s
/// verifies the signature, and the refusal names the background job, so an
/// unverified caller would learn which buckets are busy. The count and the
/// refusal are [`check_verified_request`]. RAII ends the count when the
/// request ends, also on a mid-body disconnect (H12).
pub async fn write_gate_middleware(request: Request<Body>, next: Next) -> Response {
    if !is_write_method(request.method()) {
        return next.run(request).await;
    }
    let count = RequestWriteCount::default();
    let mut request = request;
    request.extensions_mut().insert(count.clone());
    let response = next.run(request).await;
    // Held to here: the guard drops with the last clone.
    drop(count);
    response
}

/// The maintenance refusal for one request: 503 SlowDown for a write to a
/// busy bucket. Reads always pass.
pub fn write_gate_refusal(
    gate: &WriteGate,
    method: &Method,
    path: &str,
) -> Option<crate::api::errors::S3Error> {
    write_gate_refusal_q(gate, method, path, None)
}

/// [`write_gate_refusal`] with the query, which tells `DeleteObjects` (`POST
/// ?delete`) from a write: a delete into a bucket whose job waits for disk
/// space is not refused ([`WriteGate::busy_kind_for`]).
pub fn write_gate_refusal_q(
    gate: &WriteGate,
    method: &Method,
    path: &str,
    query: Option<&str>,
) -> Option<crate::api::errors::S3Error> {
    let bucket = bucket_from_path(path)?;
    let facts = GateFacts {
        maintenance: gate.busy_job(&bucket),
        ..GateFacts::default()
    };
    verdict(
        &bucket,
        &facts,
        Writer::Client,
        request_access(method, path, query),
    )
    .err()
    .map(|r| r.to_s3_error())
}

/// Pure: what a request of `method` does to its bucket.
fn request_access(method: &Method, path: &str, query: Option<&str>) -> Access {
    if !is_write_method(method) {
        Access::Read
    } else if request_frees_space(method, path, query) {
        Access::Write(WriteKind::FreesSpace)
    } else {
        Access::Write(WriteKind::Store)
    }
}

/// The request gates whose refusal reveals internal state (a busy bucket,
/// an unhealthy backend and its cause). Run them ONLY once the caller's
/// credentials are verified: from the s3s access hook, and from the
/// form-POST handler after its policy signature check. A forged signature
/// then gets 403, never the gate's 503. The gates come from the request
/// extensions the S3 router installs; a missing one never blocks.
pub fn check_verified_request(
    extensions: &axum::http::Extensions,
    method: &Method,
    path: &str,
) -> Result<(), crate::api::errors::S3Error> {
    check_verified_request_q(extensions, method, path, None)
}

/// [`check_verified_request`] with the query of the request (see
/// [`write_gate_refusal_q`]). A caller that has none gets the strict answer.
pub fn check_verified_request_q(
    extensions: &axum::http::Extensions,
    method: &Method,
    path: &str,
    query: Option<&str>,
) -> Result<(), crate::api::errors::S3Error> {
    // Count FIRST, then ask the gates (acquire-then-recheck, H37): a job
    // that arms later either sees this count or refuses the request.
    let count = extensions.get::<RequestWriteCount>();
    if let (Some(gate), true) = (extensions.get::<Arc<WriteGate>>(), is_write_method(method)) {
        if let Some(bucket) = bucket_from_path(path) {
            match count {
                Some(count) => count.admit(gate, &bucket),
                // Fail closed: a write that has no slot to be counted in
                // would be invisible to a drain.
                None => {
                    tracing::error!(
                        "write request to '{bucket}' has no in-flight count slot; refused"
                    );
                    return Err(crate::api::errors::S3Error::SlowDown(
                        "the request could not be counted; retry".to_string(),
                    ));
                }
            }
            // Pairs with the fence in `inflight_writes`: the count is
            // visible before the gate is read.
            std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
        }
    }
    let verdict = verified_request_refusal(extensions, method, path, query);
    if verdict.is_err() {
        if let Some(count) = count {
            count.release();
        }
    }
    verdict
}

fn verified_request_refusal(
    extensions: &axum::http::Extensions,
    method: &Method,
    path: &str,
    query: Option<&str>,
) -> Result<(), crate::api::errors::S3Error> {
    let Some(bucket) = bucket_from_path(path) else {
        return Ok(());
    };
    let health = extensions.get::<crate::coordination::health::BackendHealthGate>();
    let facts = GateFacts {
        maintenance: extensions
            .get::<Arc<WriteGate>>()
            .and_then(|gate| gate.busy_job(&bucket)),
        reserved: health.and_then(|h| {
            h.app
                .engine
                .load()
                .bucket_policy_registry()
                .reserved_bucket_reason(&bucket)
        }),
        unhealthy: health
            .and_then(|h| crate::coordination::health::bucket_health_refusal(h, &bucket)),
        ..GateFacts::default()
    };
    verdict(
        &bucket,
        &facts,
        Writer::Client,
        request_access(method, path, query),
    )
    .map_err(|r| r.to_s3_error())
}

/// The backend-health check of background work (lifecycle, maintenance).
/// Client requests to a bucket whose backend is gated (unreachable, or its
/// credentials refused) get a fast 503. A background job sent its whole
/// volume to that backend anyway: every request waited out its timeout,
/// fed the passive health signal, and kept the backend gated. Each job
/// asks this check before it starts and before each page, and defers while
/// the answer is `Some`.
pub(crate) struct BackendCheck {
    state: Arc<crate::api::handlers::AppState>,
    config: crate::config::SharedConfig,
    /// Buckets whose backend the job uses (resolved at each check: a
    /// config apply can move a bucket).
    buckets: Vec<String>,
    /// Backends the job uses by name (a migrate's source and target).
    backends: Vec<String>,
    /// Wait while a bucket of the job is read-only (N2: encrypted, on a
    /// backend without atomic writes). Off for a migrate: moving the
    /// bucket to another backend is the way out of that state.
    read_only_waits: bool,
}

impl BackendCheck {
    pub(crate) fn new(
        state: Arc<crate::api::handlers::AppState>,
        config: crate::config::SharedConfig,
        buckets: Vec<String>,
        backends: Vec<String>,
    ) -> Self {
        Self {
            state,
            config,
            buckets,
            backends,
            read_only_waits: true,
        }
    }

    /// A check that does not wait for a read-only bucket (a migrate).
    pub(crate) fn ignoring_read_only(mut self) -> Self {
        self.read_only_waits = false;
        self
    }

    /// Why the job must wait: the first gated backend and its cause, or
    /// `None`. Fail-open like the request gate: no unhealthy backend, a
    /// config that an apply holds, an unknown backend or no verdict.
    pub(crate) fn gated(&self) -> Option<String> {
        // The encryption witness refuses this node's writes into a bucket of
        // the job: wait like for a gated backend (memory only).
        if let Some(why) = self.buckets.iter().find_map(|b| {
            use crate::storage::StorageBackend;
            self.state.engine.load().storage().write_refusal(b)
        }) {
            return Some(why);
        }
        if self.read_only_waits {
            if let Some(why) = self.buckets.iter().find_map(|b| {
                self.state
                    .atomic_write_block_now(b)
                    .map(|w| w.admin_message(b))
            }) {
                return Some(why);
            }
        }
        self.backend_down()
    }

    /// The first gated backend of the job and its cause, or `None`: the
    /// health half of [`Self::gated`], for a read-only action (a preview).
    pub(crate) fn backend_down(&self) -> Option<String> {
        let health = &self.state.backend_health;
        if health.unhealthy_names().is_empty() {
            return None;
        }
        let cfg = self.config.try_read().ok()?;
        let by_bucket = self.buckets.iter().filter_map(|bucket| {
            use crate::storage::StorageBackend;
            let routed = self
                .state
                .engine
                .load()
                .storage()
                .resolved_backend_name(bucket);
            crate::coordination::health::gated_backend(&cfg, bucket, routed)
        });
        let by_name = self
            .backends
            .iter()
            .filter_map(|name| Some((name.clone(), cfg.backend_by_name(name)?.clone())));
        by_bucket.chain(by_name).find_map(|(name, def)| {
            let verdict = health.get(&name, &def)?;
            verdict
                .is_gating()
                .then(|| format!("backend '{name}' is unavailable: {}", verdict.cause()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The run-level verdict: a full disk defers a run that only copies, and
    /// never a run that also deletes; every other refusal defers either.
    #[test]
    fn a_full_disk_defers_only_a_run_that_has_nothing_to_delete() {
        let disk = || Some(WriteRefusal::Disk("full".into()));
        let witness = || Some(WriteRefusal::Refused("witness".into()));
        let job = || {
            Some(WriteRefusal::Maintenance {
                bucket: "b".into(),
                job: "job".into(),
            })
        };
        assert_eq!(run_verdict(None, false), None);
        assert_eq!(run_verdict(None, true), None);
        assert_eq!(run_verdict(disk(), false).as_deref(), Some("full"));
        assert_eq!(run_verdict(disk(), true), None, "its deletes free space");
        for deletes in [false, true] {
            assert_eq!(run_verdict(witness(), deletes).as_deref(), Some("witness"));
            assert_eq!(
                run_verdict(job(), deletes).as_deref(),
                Some("bucket 'b' has an active maintenance job (job)")
            );
        }
        // Through the gate.
        let g = WriteGate::new();
        g.set_disk_refusal_probe(Arc::new(|b: &str| (b == "full").then(|| "full".into())));
        assert_eq!(g.run_blocked("full", false).as_deref(), Some("full"));
        assert_eq!(g.run_blocked("full", true), None);
        assert_eq!(g.run_blocked("roomy", false), None);
        // The refusal of a copy is a disk refusal, apart from the others.
        assert!(matches!(
            admit_stores(Some(&Arc::new(g)), &["full"]),
            Err(r) if r.is_disk()
        ));
    }

    /// D1 S2b: an arm after the admission cuts a store of its bucket, and a
    /// write that frees space only when a job waits for disk. An admission
    /// with no count is never cut.
    #[tokio::test]
    async fn a_job_that_arms_cuts_the_admissions_of_its_bucket() {
        let gate = Arc::new(WriteGate::default());
        let store = admit_stores(Some(&gate), &["b"]).unwrap();
        let frees = admit_all(Some(&gate), &["b"]).unwrap();
        let other = admit_stores(Some(&gate), &["other"]).unwrap();
        let none = Admitted::for_test();
        for a in [&store, &frees, &other, none] {
            assert!(!a.is_cut(), "nothing is armed");
        }
        let wait = async { store.cut().await };
        let mut wait = std::pin::pin!(wait);
        assert!(
            futures::FutureExt::now_or_never(wait.as_mut()).is_none(),
            "a wait before the arm"
        );
        gate.set_busy("b");
        tokio::time::timeout(std::time::Duration::from_secs(10), wait)
            .await
            .expect("the arm did not wake the wait");
        assert!(store.is_cut() && frees.is_cut());
        assert!(!other.is_cut() && !none.is_cut());
        // A job that waits for disk lets a write that frees space pass.
        let disk = Arc::new(WriteGate::default());
        let store = admit_stores(Some(&disk), &["b"]).unwrap();
        let frees = admit_all(Some(&disk), &["b"]).unwrap();
        disk.hold_for_disk("b");
        assert!(store.is_cut(), "a store waits for the disk");
        assert!(!frees.is_cut(), "a delete frees space");
    }

    fn arm(job_id: i64, key: &str, kind: &str) -> GateArm {
        GateArm {
            job_id,
            key: key.into(),
            kind: kind.into(),
            migrate_source: false,
        }
    }

    fn gate_with(arms: &[GateArm]) -> WriteGate {
        let g = WriteGate::new();
        g.busy.store(Arc::new(busy_set(arms, &HashSet::new())));
        g.busy_job.store(Arc::new(busy_jobs(arms, &HashSet::new())));
        g
    }

    /// Which requests a job that waits for DISK space lets through: the
    /// ones that free space (`DELETE`, `POST ?delete`), and only while the
    /// wait lasts and only into the bucket of that job. A write, a part, a
    /// `CompleteMultipartUpload` (a `POST` without `?delete`) stay refused.
    #[test]
    fn a_job_that_waits_for_disk_lets_deletes_pass_and_nothing_else() {
        let now = crate::config_db::job_store::current_unix_seconds();
        let g = gate_with(&[arm(7, "b", "reencrypt"), arm(8, "other", "migrate")]);
        let refused = |m: &Method, path: &str, q: Option<&str>| {
            write_gate_refusal_q(&g, m, path, q).is_some()
        };
        let all = |expect_delete_refused: bool, label: &str| {
            assert_eq!(
                refused(&Method::DELETE, "/b/k", None),
                expect_delete_refused,
                "{label}: DeleteObject"
            );
            assert_eq!(
                refused(&Method::POST, "/b", Some("delete")),
                expect_delete_refused,
                "{label}: DeleteObjects"
            );
            assert!(refused(&Method::PUT, "/b/k", None), "{label}: PutObject");
            assert!(
                refused(&Method::PUT, "/b/k", Some("partNumber=1&uploadId=x")),
                "{label}: UploadPart"
            );
            assert!(
                refused(&Method::POST, "/b/k", Some("uploadId=x")),
                "{label}: Complete"
            );
            assert!(
                refused(&Method::POST, "/b/k", Some("uploads")),
                "{label}: Create"
            );
            assert!(!refused(&Method::GET, "/b/k", None), "{label}: a read");
        };
        // Not waiting: everything is refused.
        all(true, "armed");
        // Waiting for disk: deletes into `b` pass, nothing else does.
        g.mark_disk_deferred(7, now + 60);
        all(false, "waiting");
        assert!(g.write_blocked("b").is_none(), "a background delete passes");
        assert!(g.store_blocked("b").is_some(), "a background copy does not");
        assert!(
            refused(&Method::DELETE, "/other/k", None),
            "another job's bucket is still armed"
        );
        // The wait ends (its time passes): the gate is whole again.
        g.mark_disk_deferred(7, now - 1);
        all(true, "expired");
        // The job runs again: cleared.
        g.mark_disk_deferred(7, now + 60);
        g.clear_disk_deferred(7);
        all(true, "cleared");
    }

    #[test]
    fn the_frees_space_requests_by_table() {
        // (method, path, query, frees space): every shape of a POST and DELETE.
        let t = [
            (Method::DELETE, "/b/k", None, true),
            (Method::DELETE, "/b/k", Some("uploadId=x"), true),
            (Method::DELETE, "/b", None, true),
            // DeleteObjects: `?delete` on a bucket path.
            (Method::POST, "/b", Some("delete"), true),
            (Method::POST, "/b/", Some("delete"), true),
            (Method::POST, "/b", Some("delete="), true),
            (Method::POST, "/b", Some("x=1&delete"), true),
            // s3s reads these as writes: a part, a Complete, a Create.
            (Method::POST, "/b/k", Some("delete"), false),
            (Method::POST, "/b/k", Some("uploadId=X&delete"), false),
            (Method::POST, "/b/k", Some("uploadId=X"), false),
            (Method::POST, "/b/k", Some("uploads"), false),
            (Method::POST, "/b/k", Some("uploads&delete"), false),
            (Method::POST, "/b", Some("deleted"), false),
            (Method::POST, "/b", Some("uploads"), false),
            (Method::POST, "/b", None, false),
            (Method::POST, "/", Some("delete"), false),
            (Method::PUT, "/b", Some("delete"), false),
            (Method::PUT, "/b/k", Some("partNumber=1&uploadId=x"), false),
            (Method::GET, "/b", Some("delete"), false),
        ];
        for (m, path, q, want) in t {
            assert_eq!(request_frees_space(&m, path, q), want, "{m} {path} {q:?}");
        }
    }

    /// Reads and deletes must work at level critical: the disk refusal
    /// stops a write that STORES bytes, and no other.
    #[test]
    fn the_disk_refusal_stops_stores_and_never_a_delete() {
        let g = Arc::new(WriteGate::new());
        g.set_disk_refusal_probe(Arc::new(|b: &str| {
            (b == "full").then(|| "the disk is full".into())
        }));
        // A delete asks no disk: every way of asking for a delete passes.
        assert_eq!(g.write_blocked("full"), None);
        assert_eq!(g.blocked("full", WriteKind::FreesSpace), None);
        assert!(admit_all(Some(&g), &["full"]).is_ok());
        assert!(admit_buckets(Some(&g), &[("full", WriteKind::FreesSpace)]).is_ok());
        // A store asks it.
        assert_eq!(g.store_blocked("full").as_deref(), Some("the disk is full"));
        assert_eq!(
            g.blocked("full", WriteKind::Store).as_deref(),
            Some("the disk is full")
        );
        assert_eq!(g.store_blocked("roomy"), None);
        assert!(matches!(
            admit_stores(Some(&g), &["roomy", "full"]),
            Err(WriteRefusal::Disk(m)) if m == "the disk is full"
        ));
        assert!(admit_stores(Some(&g), &["roomy"]).is_ok());
        assert!(
            g.admit_background_write("full").is_err(),
            "a copy is a store"
        );
        // A transition: it deletes from `full` and stores into `roomy`.
        assert!(admit_buckets(
            Some(&g),
            &[("full", WriteKind::FreesSpace), ("roomy", WriteKind::Store)]
        )
        .is_ok());
        // ... and the other way round stops.
        assert!(admit_buckets(
            Some(&g),
            &[("roomy", WriteKind::FreesSpace), ("full", WriteKind::Store)]
        )
        .is_err());
        // A refused admission counts nothing (the guards dropped).
        assert_eq!(g.inflight_background_writes("full"), 0);
        // A maintenance job wins for both kinds.
        let arm = GateArm {
            job_id: 1,
            key: "roomy".into(),
            kind: "reencrypt".into(),
            migrate_source: false,
        };
        g.busy.store(Arc::new(busy_set(&[arm], &HashSet::new())));
        for kind in [WriteKind::Store, WriteKind::FreesSpace] {
            assert!(matches!(
                g.refusal_of("roomy", kind),
                Some(WriteRefusal::Maintenance { .. })
            ));
        }
    }

    /// Does the fn `name` of the source file `rel` take a `DestWrite`
    /// parameter? (Its signature text: the exemption holds only while the
    /// type is there.)
    fn takes_write_guard(rel: &str, name: &str) -> bool {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
        let Ok(text) = std::fs::read_to_string(path) else {
            return false;
        };
        let Some(at) = text.find(&format!("fn {name}(")) else {
            return false;
        };
        let signature = &text[at..];
        let end = signature.find(") ->").unwrap_or(signature.len());
        signature[..end].contains("DestWrite")
    }

    /// Request-scoped writers that take their count as a `DestWrite`
    /// parameter: the type proves it, the caller counts.
    const PROOF_PARAMETER: [(&str, &str, &str); 1] = [(
        "src/api/admin/objects.rs",
        "copy_one",
        "takes the bulk loop's DestWrite",
    )];

    /// Request-scoped writers whose batch runs in a detached task that holds
    /// the request's own count (`request_counted`) to its end.
    const REQUEST_COUNTED: [(&str, &str, &str); 1] = [(
        "src/s3_adapter_s3s/object.rs",
        "delete_objects",
        "the batch runs in a detached task that holds the request's count",
    )];

    /// Code exempt from [`request_writers_are_counted`], with why.
    const ADMISSION_EXEMPT: [(&str, &str); 4] = [
        ("src/deltaglider/", "the engine: its callers are admitted"),
        ("src/storage/", "the backends: below the engine"),
        (
            "src/transfer.rs",
            "the copy primitive: its callers are admitted",
        ),
        (
            "src/maintenance/",
            "the jobs that hold the gate and drain it",
        ),
    ];

    /// Is `name` a writer the gate must count: a `transfer::copy_object_*`
    /// fn or `delete_batch`?
    fn writer_name(name: &str) -> bool {
        name.starts_with("copy_object_") || name == "delete_batch"
    }

    /// The writers the gate must count, found in `src`: every call of a
    /// `transfer::copy_object_*` fn and every `delete_batch` (method, UFCS
    /// path, or a `use … as alias` of either), but the bounded copies of
    /// `transfer::admitted`.
    fn writer_calls(src: &crate::source_scan::ast::Source) -> Vec<&crate::source_scan::ast::Call> {
        let aliases: Vec<&str> = src
            .prod
            .paths
            .iter()
            .filter(|p| p.segs.last().is_some_and(|s| writer_name(s)))
            .filter_map(|p| p.alias.as_deref())
            .collect();
        src.prod
            .calls
            .iter()
            .filter(|c| {
                if c.method {
                    return c.name == "delete_batch";
                }
                if c.segs.iter().any(|s| s == "admitted") {
                    return false;
                }
                let last = c.segs.last().map(String::as_str).unwrap_or("");
                writer_name(last) || (c.segs.len() == 1 && aliases.contains(&last))
            })
            .collect()
    }

    /// `admit_all(None, …)` of a bucket: an uncounted proof. Only an
    /// admission of no bucket (`admit_all(None, &[])`, a preview that writes
    /// nothing) may pass `None` literally; a writer passes its gate.
    fn uncounted_admissions(src: &crate::source_scan::ast::Source) -> Vec<usize> {
        src.prod
            .calls
            .iter()
            .filter(|c| {
                !c.method
                    && (c.named("admit_all") || c.named("admit_stores") || c.named("admit_buckets"))
            })
            .filter(|c| c.arg_idents.first() == Some(&Some("None".to_string())))
            .filter(|c| {
                c.arg_idents_all.len() > 1 || !c.arg_strings.is_empty() || !c.arg_calls.is_empty()
            })
            .map(|c| c.line)
            .collect()
    }

    fn background(rel: &str) -> bool {
        rel.starts_with("src/replication/") || rel.starts_with("src/lifecycle/")
    }

    /// Offenders of the rule (see [`request_writers_are_counted`]).
    fn unadmitted(sources: &[crate::source_scan::ast::Source]) -> Vec<String> {
        let mut offenders = Vec::new();
        for src in sources {
            if ADMISSION_EXEMPT
                .iter()
                .any(|(prefix, _)| src.rel.starts_with(prefix))
            {
                continue;
            }
            let uncounted = uncounted_admissions(src);
            if !uncounted.is_empty() {
                offenders.push(format!(
                    "{}:{uncounted:?} admit_all(None, …) of a bucket makes an uncounted proof",
                    src.rel
                ));
            }
            // A background writer's permit carries its count (`commit_counted`,
            // `background_permits_are_counted`).
            if background(&src.rel) {
                continue;
            }
            let writers = writer_calls(src);
            // A request-scoped writer (S3 adapter, admin bulk loops, which
            // check the gate per item after counting) counts in the module
            // or one inside it.
            // The count is in the SAME function as the write, or the function
            // takes the caller's `DestWrite` (listed in `PROOF_PARAMETER`).
            let names = [
                "admit_background_write",
                "admit_all",
                "admit_stores",
                "admit_buckets",
                "begin_write",
                "begin_body_write",
            ];
            for call in writers {
                let counted =
                    src.prod.calls.iter().any(|other| {
                        other.func == call.func && names.iter().any(|n| other.named(n))
                    });
                let name = src.fn_name(call.func);
                let proven = PROOF_PARAMETER
                    .iter()
                    .any(|(rel, f, _)| *rel == src.rel && *f == name && takes_write_guard(rel, f));
                let request_counted = REQUEST_COUNTED
                    .iter()
                    .any(|(rel, f, _)| *rel == src.rel && *f == name);
                if !counted && !proven && !request_counted {
                    offenders.push(format!(
                        "{}:{} in {name} (needs one of {names:?} in the same function)",
                        src.rel, call.line
                    ));
                }
            }
        }
        offenders
    }

    /// A request's or an admin loop's count does not read the source ahead
    /// (it would pay an extra reference HEAD); an admission's does.
    #[test]
    fn only_an_admission_reads_ahead() {
        let gate = Arc::new(WriteGate::new());
        let request = Counted::By(Arc::new(gate.begin_write("b").commit_count()));
        assert!(!request.reads_ahead());
        assert!(!Counted::By(Arc::new(CommitCount::none())).reads_ahead());
        assert!(!Counted::for_test().reads_ahead());
        let admitted = admit_all(Some(&gate), &["b"]).expect("admitted");
        assert!(Counted::By(Arc::new(admitted.commit_count())).reads_ahead());
    }

    /// Source guard (D1, D2): only the background jobs build a
    /// `NoGateReason`, or name `BY_ADMISSION` or `inline_commit`; a server
    /// request path passes `request_counted` and `detached_commit`.
    #[test]
    fn no_gate_is_named_only_by_the_jobs() {
        const ALLOWED: [&str; 4] = [
            "src/maintenance/",
            "src/lifecycle/",
            "src/replication/",
            "src/transfer.rs",
        ];
        const NAMES: [&str; 2] = ["maintenance_job", "inline_commit"];
        let named = |src: &crate::source_scan::ast::Source| {
            NAMES
                .iter()
                .any(|n| src.prod.calls_named(n).next().is_some())
                || src
                    .prod
                    .paths
                    .iter()
                    .any(|p| p.segs.last().is_some_and(|s| s == "BY_ADMISSION"))
        };
        let offenders: Vec<&str> = crate::source_scan::ast::src()
            .iter()
            .filter(|s| named(s))
            .map(|s| s.rel.as_str())
            .filter(|rel| !ALLOWED.iter().any(|a| rel.starts_with(a)))
            .collect();
        assert!(
            offenders.is_empty(),
            "a request path says NoGate, BY_ADMISSION or inline_commit \
             (use request_counted and detached_commit): {offenders:?}"
        );
        // The scan sees the names it is about (not vacuous).
        let fixture = crate::source_scan::ast::parse(
            "src/api/x.rs",
            "fn f() { let c = BY_ADMISSION.clone(); inline_commit(|t| async {}).await; }",
        );
        assert!(
            named(&fixture),
            "the scan missed BY_ADMISSION / inline_commit"
        );
    }

    /// Source guard (F9): every request-scoped module that writes through
    /// `transfer::copy_object_*` or `delete_batch` is counted by the gate,
    /// so a maintenance job's `drain_inflight_writes` waits for it. A
    /// background writer (replication, lifecycle) is exempt: its permit
    /// carries the count (`background_permits_are_counted`). No admission
    /// of a bucket passes a literal `None` gate (an uncounted permit).
    #[test]
    fn request_writers_are_counted() {
        let sources = crate::source_scan::ast::src();
        let offenders = unadmitted(sources);
        assert!(
            offenders.is_empty(),
            "writers the maintenance gate does not count: {offenders:?}"
        );
        // The scan sees the writers it is about (not vacuous).
        let request_writers: Vec<&str> = sources
            .iter()
            .filter(|s| !writer_calls(s).is_empty())
            .map(|s| s.rel.as_str())
            .collect();
        for expected in ["src/api/admin/objects.rs", "src/s3_adapter_s3s/object.rs"] {
            assert!(
                request_writers.contains(&expected),
                "the scan missed {expected}: {request_writers:?}"
            );
        }
        // A request writer without a count is caught, an aliased import and
        // the UFCS form too; a background writer is not (its permit counts).
        let fixture = [
            crate::source_scan::ast::parse(
                "src/replication/x.rs",
                "async fn f(e: E, p: P) { crate::transfer::copy_object_from(e, r, None).await; }",
            ),
            crate::source_scan::ast::parse(
                "src/api/admin/z.rs",
                "async fn f(e: E) { e.delete_batch(p, b, v, h).await; }",
            ),
            crate::source_scan::ast::parse(
                "src/api/admin/ok.rs",
                "async fn f(e: E, g: G) { let _w = g.begin_write(b); \
                 e.delete_batch(p, b, v, h).await; }",
            ),
            crate::source_scan::ast::parse(
                "src/api/admin/alias.rs",
                "use crate::transfer::copy_object_known as cp; \
                 async fn f(e: E) { cp(e, r, None, None).await; }",
            ),
            crate::source_scan::ast::parse(
                "src/api/admin/ufcs.rs",
                "async fn f(e: E) { DynEngine::delete_batch(&e, p, b, v, h).await; }",
            ),
            // The count in ANOTHER function of the module does not cover
            // the write.
            crate::source_scan::ast::parse(
                "src/api/admin/w.rs",
                "async fn count(g: G) { let _w = g.begin_write(b); } \
                 async fn f(e: E) { e.delete_batch(p, b, v, h).await; }",
            ),
            // A literal `None` gate for a bucket is an uncounted permit; an
            // admission of no bucket is not.
            crate::source_scan::ast::parse(
                "src/replication/none.rs",
                "async fn f(e: E) { let p = admit_all(None, &buckets)?;\n\
                 let q = admit_all(None, &[\"b\"])?;\n let r = admit_all(None, &[])?; }",
            ),
        ];
        let caught = unadmitted(&fixture);
        let files: Vec<&str> = caught
            .iter()
            .map(|c| c.split(':').next().unwrap())
            .collect();
        assert_eq!(
            files,
            [
                "src/api/admin/z.rs",
                "src/api/admin/alias.rs",
                "src/api/admin/ufcs.rs",
                "src/api/admin/w.rs",
                "src/replication/none.rs",
            ],
            "{caught:?}"
        );
        assert!(
            caught[4].contains("[1, 2]"),
            "the two uncounted ones: {caught:?}"
        );
    }

    /// Calls in `src` that make an uncounted permit: a request admission
    /// (`.admit(..)`), a delete-job page (`admit_page`) or a job hold.
    fn uncounted_permits(src: &crate::source_scan::ast::Source) -> Vec<String> {
        src.prod
            .calls
            .iter()
            .filter(|c| {
                (c.method && c.name == "admit") || c.named("admit_page") || c.named("job_hold")
            })
            .map(|c| format!("{} {}", c.line, c.name))
            .collect()
    }

    /// Source guard: replication and lifecycle write only with a permit of
    /// `admit_buckets` (`admit_all`, `admit_stores`, `admit_background*`),
    /// whose count the engine and `transfer` hold to the end of every commit
    /// (`Admitted::commit_counted`). Replaces the call-site rule that they
    /// write only through `transfer::admitted` and never count bare.
    #[test]
    fn background_permits_are_counted() {
        let offenders: Vec<String> = crate::source_scan::ast::src()
            .iter()
            .filter(|s| background(&s.rel))
            .flat_map(|s| {
                uncounted_permits(s)
                    .into_iter()
                    .map(move |h| format!("{}:{h}", s.rel))
            })
            .collect();
        assert!(
            offenders.is_empty(),
            "a background writer makes an uncounted permit: {offenders:?}"
        );
        let fixture = crate::source_scan::ast::parse(
            "src/lifecycle/x.rs",
            "fn f(s: S) { let p = s.admit(Writer::Admin, &t)?; let q = admit_all(g, &[b])?;\n\
             let h = Admitted::job_hold(&t); }",
        );
        assert_eq!(
            uncounted_permits(&fixture),
            ["1 admit", "2 Admitted::job_hold"]
        );
    }

    /// Source guard: the named internal permits stay with the jobs they are
    /// for. A job hold (`Admitted::job_hold`) only in the maintenance jobs
    /// whose row holds the bucket's gate (re-encrypt, migrate, backfill); a
    /// page permit (`WriteGate::admit_page`) only in the delete job.
    #[test]
    fn job_holds_are_named_only_by_the_holding_jobs() {
        let named = |name: &'static str| {
            move |s: &crate::source_scan::ast::Source| -> Vec<String> {
                s.prod
                    .calls_named(name)
                    .map(|c| c.line.to_string())
                    .collect()
            }
        };
        let holds = crate::source_scan::ast::outside(
            &[
                "src/maintenance/gate.rs",
                "src/maintenance/worker.rs",
                "src/maintenance/migrate.rs",
                "src/maintenance/backfill.rs",
            ],
            named("job_hold"),
        );
        assert!(holds.is_empty(), "job_hold outside its jobs: {holds:?}");
        let pages = crate::source_scan::ast::outside(
            &["src/maintenance/gate.rs", "src/maintenance/delete.rs"],
            named("admit_page"),
        );
        assert!(
            pages.is_empty(),
            "admit_page outside the delete job: {pages:?}"
        );
        // The scan sees the holds it is about (not vacuous).
        let in_jobs: Vec<&str> = crate::source_scan::ast::src()
            .iter()
            .filter(|s| !named("job_hold")(s).is_empty() || !named("admit_page")(s).is_empty())
            .map(|s| s.rel.as_str())
            .collect();
        for expected in [
            "src/maintenance/worker.rs",
            "src/maintenance/migrate.rs",
            "src/maintenance/backfill.rs",
            "src/maintenance/delete.rs",
        ] {
            assert!(
                in_jobs.contains(&expected),
                "the scan missed {expected}: {in_jobs:?}"
            );
        }
    }

    /// The admission counts BEFORE it asks: a refusal leaves no count, an
    /// admitted write holds one until its guard drops.
    #[test]
    fn admit_background_write_counts_then_checks() {
        let g = Arc::new(WriteGate::new());
        let w = g.admit_background_write("b").expect("idle bucket");
        assert_eq!(g.inflight_writes("b"), 1);
        g.set_busy("b");
        let refusal = g.admit_background_write("B").unwrap_err();
        assert!(refusal.is_maintenance(), "{refusal:?}");
        assert_eq!(g.inflight_writes("b"), 1, "a refused write leaves no count");
        drop(w);
        assert_eq!(g.inflight_writes("b"), 0);
        g.clear("b");
        g.set_write_refusal_probe(Arc::new(|b: &str| (b == "w").then(|| "witness".into())));
        assert_eq!(
            g.admit_background_write("w").unwrap_err(),
            WriteRefusal::Refused("witness".into())
        );
        assert_eq!(g.inflight_writes("w"), 0);
    }

    /// Owner decision (#10 of the P3 review): a maintenance job (re-encrypt,
    /// migrate, backfill) whose bucket the encryption witness refuses waits
    /// like for a gated backend (the worker defers the row with its
    /// cursor), and the background writers' gate check names it.
    #[tokio::test]
    async fn a_witness_refusal_gates_jobs_and_background_writers() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = crate::config::Config::from_yaml_str(&format!(
            "storage:\n  filesystem: {}\n",
            dir.path().display()
        ))
        .unwrap();
        let engine = crate::deltaglider::DynEngine::new(&cfg, None)
            .await
            .unwrap();
        let witness = engine.encryption_policies().witness_gate();
        witness.activate(std::time::Duration::from_secs(60));
        witness.synced();
        witness.set(crate::storage::WitnessGateState {
            refused: HashMap::from([(
                ("default".to_string(), "b".to_string()),
                "witness mismatch".to_string(),
            )]),
            witnessed: Default::default(),
        });
        let state = crate::api::handlers::AppState::for_tests(engine);
        let check = BackendCheck::new(
            state.clone(),
            cfg.into_shared(),
            vec!["b".to_string()],
            Vec::new(),
        );
        assert_eq!(
            check.gated().as_deref(),
            Some(crate::storage::WITNESS_CLIENT_REFUSAL)
        );
        let gate = WriteGate::new();
        assert_eq!(gate.write_blocked("b"), None, "no probe: single instance");
        let probe_state = state.clone();
        gate.set_write_refusal_probe(Arc::new(move |b: &str| {
            probe_state.engine.load().write_refusal(b)
        }));
        assert_eq!(
            gate.write_blocked("b").as_deref(),
            Some(crate::storage::WITNESS_CLIENT_REFUSAL)
        );
        assert_eq!(gate.write_blocked("other"), None);
        gate.set_busy("other");
        assert!(gate
            .write_blocked("other")
            .unwrap()
            .contains("has an active maintenance job"));
    }

    use crate::config_db::job_store::current_unix_seconds;

    const MIGRATE_PARAMS: &str = r#"{"target_backend":"t","delete_source":false,"transient_key":"__dgmigrate_m_0","from_backend":"s"}"#;

    fn busy(g: &WriteGate) -> Vec<String> {
        let mut v: Vec<String> = g.busy.load().keys().cloned().collect();
        v.sort();
        v
    }

    /// R8: the busy set is the active rows, whatever the gate held before —
    /// a key armed by hand (or left over) goes, a key of an active row stays
    /// until its row settles or its phase stops gating it.
    /// A job that waited for disk space and was cancelled (a queued
    /// re-encrypt cancels at once) leaves no mark behind.
    #[test]
    fn a_cancelled_job_leaves_no_disk_mark() {
        let db = JobsDb::in_memory("testpass").unwrap();
        let g = WriteGate::new();
        let id = db
            .jobs()
            .oneoff_create("reencrypt", "Enc", "counting", None, "admin", 1)
            .unwrap()
            .unwrap();
        g.sync_from(&db);
        assert!(g.arms_job(id));
        g.mark_disk_deferred(id, current_unix_seconds() + 60);
        assert!(g.has_disk_mark(id));
        db.jobs().oneoff_request_cancel(id).unwrap();
        g.sync_from(&db);
        assert!(!g.arms_job(id));
        assert!(!g.has_disk_mark(id), "the cancelled job's mark is gone");
    }

    #[test]
    fn sync_from_derives_the_busy_set_from_active_rows() {
        let db = JobsDb::in_memory("testpass").unwrap();
        let g = WriteGate::new();
        g.set_busy("stale");
        let r = db
            .jobs()
            .oneoff_create("reencrypt", "Enc", "counting", None, "admin", 1)
            .unwrap()
            .unwrap();
        let m = db
            .jobs()
            .oneoff_create("migrate", "m", "copy", Some(MIGRATE_PARAMS), "admin", 1)
            .unwrap()
            .unwrap();
        g.sync_from(&db);
        assert_eq!(busy(&g), vec!["__dgmigrate_m_0", "enc", "m"]);

        // A row released back to `queued` (a graceful stop) is still active.
        for _ in [r, m] {
            db.jobs()
                .oneoff_claim_next(None, "w", current_unix_seconds(), 60)
                .unwrap()
                .unwrap();
        }
        db.jobs().oneoff_release_for_resume(r, "w").unwrap();
        g.sync_from(&db);
        assert!(g.is_busy("enc"), "a job left resumable keeps its gate");

        // Post-flip migrate gates nothing; a settled row gates nothing.
        db.jobs()
            .oneoff_update_progress(m, "cleanup", &Default::default(), None)
            .unwrap();
        g.sync_from(&db);
        assert_eq!(busy(&g), vec!["enc"]);
        db.jobs()
            .oneoff_finish(r, crate::config_db::job_store::RunStatus::Completed, None)
            .unwrap();
        g.sync_from(&db);
        assert!(busy(&g).is_empty());
    }

    /// A re-encrypt job whose rewrites are all conditional gates nothing;
    /// one that is not (or a row of an older release) gates its bucket. A
    /// run that judges the backend again moves the row between the two.
    #[test]
    fn a_reencrypt_with_conditional_rewrites_gates_nothing() {
        use crate::maintenance::conversion::ReencryptParams;
        let db = JobsDb::in_memory("testpass").unwrap();
        let g = WriteGate::new();
        let ungated = ReencryptParams {
            conditional_writes: true,
            ..Default::default()
        };
        let json = ungated.to_json();
        let id = db
            .jobs()
            .oneoff_create("reencrypt", "cas", "counting", json.as_deref(), "a", 1)
            .unwrap()
            .unwrap();
        db.jobs()
            .oneoff_create("reencrypt", "noncas", "counting", None, "a", 1)
            .unwrap()
            .unwrap();
        g.sync_from(&db);
        assert_eq!(busy(&g), vec!["noncas"]);
        db.jobs().oneoff_set_params(id, None).unwrap();
        g.sync_from(&db);
        assert_eq!(busy(&g), vec!["cas", "noncas"]);
    }

    #[test]
    fn sync_from_an_unreadable_db_changes_nothing() {
        let db = JobsDb::in_memory("testpass").unwrap();
        db.jobs()
            .oneoff_create("reencrypt", "b", "counting", None, "admin", 1)
            .unwrap()
            .unwrap();
        let g = WriteGate::new();
        g.sync_from(&db);
        db.conn
            .execute_batch("ALTER TABLE job_runs RENAME TO away")
            .unwrap();
        g.sync_from(&db);
        assert!(g.is_busy("b"), "a failed read must not open the gate");
    }

    /// jobs.md: a cancel or failure before the flip releases the source
    /// bucket at once; the staging route stays gated until the row settles,
    /// and the release does not outlive the row.
    #[test]
    fn release_for_unwind_opens_only_the_source_until_the_row_settles() {
        let db = JobsDb::in_memory("testpass").unwrap();
        let m = db
            .jobs()
            .oneoff_create("migrate", "m", "verify", Some(MIGRATE_PARAMS), "admin", 1)
            .unwrap()
            .unwrap();
        let g = WriteGate::new();
        g.sync_from(&db);
        g.release_for_unwind(m, &db);
        assert_eq!(busy(&g), vec!["__dgmigrate_m_0"]);
        g.sync_from(&db); // a poll tick mid-unwind keeps the release
        assert_eq!(busy(&g), vec!["__dgmigrate_m_0"]);
        db.jobs()
            .oneoff_finish(m, crate::config_db::job_store::RunStatus::Failed, Some("x"))
            .unwrap();
        g.sync_from(&db);
        assert!(busy(&g).is_empty());
        assert!(
            g.unwinding.lock().is_empty(),
            "the release ends with the row"
        );
        // A later job on the same bucket gates it again.
        db.jobs()
            .oneoff_create("reencrypt", "m", "counting", None, "admin", 2)
            .unwrap()
            .unwrap();
        g.sync_from(&db);
        assert!(g.is_busy("m"));
    }

    /// A reencrypt (or backfill) bucket is not a migrate source: an unwind
    /// id never opens it.
    #[test]
    fn busy_set_releases_only_a_migrate_source() {
        let arms = [
            GateArm {
                job_id: 1,
                key: "B".into(),
                kind: "reencrypt".into(),
                migrate_source: false,
            },
            GateArm {
                job_id: 2,
                key: "m".into(),
                kind: "migrate".into(),
                migrate_source: true,
            },
        ];
        let unwinding = HashSet::from([1, 2]);
        assert_eq!(
            busy_set(&arms, &unwinding),
            HashMap::from([("b".into(), "reencrypt".into())])
        );
        assert_eq!(busy_set(&arms, &HashSet::new()).len(), 2);
    }

    #[test]
    fn busy_set_round_trips_case_insensitively() {
        let g = WriteGate::new();
        assert!(!g.is_busy("pippo"));
        g.set_busy("Pippo");
        assert!(g.is_busy("pippo"));
        assert!(g.is_busy("PIPPO"));
        g.set_busy("pippo"); // idempotent
        g.clear("pipPO");
        assert!(!g.is_busy("pippo"));
        g.clear("pippo"); // idempotent
    }

    #[test]
    fn inflight_write_counter_tracks_and_cleans_up() {
        let g = WriteGate::new();
        assert_eq!(g.inflight_writes("b"), 0);
        g.write_started("b");
        g.write_started("B");
        assert_eq!(g.inflight_writes("b"), 2);
        g.write_finished("b");
        assert_eq!(g.inflight_writes("b"), 1);
        g.write_finished("b");
        assert_eq!(g.inflight_writes("b"), 0);
        assert!(g.inflight_writes.is_empty(), "zeroed entries are removed");
    }

    #[test]
    fn write_guard_decrements_on_drop_including_early_drop() {
        let g = Arc::new(WriteGate::new());
        assert_eq!(g.inflight_writes("b"), 0);
        {
            let _w = g.begin_write("b");
            assert_eq!(g.inflight_writes("b"), 1);
            // Guard drops at end of scope even if the surrounding future is
            // cancelled — this is the cancellation-safety H12 relies on.
        }
        assert_eq!(g.inflight_writes("b"), 0, "guard must decrement on drop");

        // Explicit early drop (mimics a request future dropped mid-body).
        let w = g.begin_write("b");
        assert_eq!(g.inflight_writes("b"), 1);
        drop(w);
        assert_eq!(g.inflight_writes("b"), 0);
        assert!(g.inflight_writes.is_empty(), "zeroed entries are removed");
    }

    #[test]
    fn concurrent_guards_stack_and_unwind_independently() {
        let g = Arc::new(WriteGate::new());
        let a = g.begin_write("b");
        let b = g.begin_write("b");
        assert_eq!(g.inflight_writes("b"), 2);
        drop(a);
        assert_eq!(g.inflight_writes("b"), 1);
        drop(b);
        assert_eq!(g.inflight_writes("b"), 0);
    }

    /// The H22 contract on the real drain: a background copy that holds an
    /// admission keeps `inflight_writes` above 0, so
    /// `drain_inflight_writes_within` WAITS until the admission drops. It
    /// cannot drain through and let the job rewrite the key mid-copy.
    #[tokio::test]
    async fn the_drain_waits_for_a_held_admission() {
        let g = Arc::new(WriteGate::new());
        let admission = admit_all(Some(&g), &["b"]).unwrap();
        assert_eq!(g.inflight_writes("b"), 1);

        let drain = tokio::spawn({
            let g = Arc::clone(&g);
            async move {
                crate::maintenance::worker::drain_inflight_writes_within(
                    &g,
                    "b",
                    std::time::Duration::from_secs(30),
                )
                .await
            }
        });
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(
            !drain.is_finished(),
            "the drain must block while a write is in flight"
        );

        drop(admission);
        tokio::time::timeout(std::time::Duration::from_secs(5), drain)
            .await
            .expect("the drain completes once the admission drops")
            .unwrap()
            .expect("drained");
        assert_eq!(g.inflight_writes("b"), 0);
    }

    /// A router around the gate: the middleware, and a handler that does
    /// what the s3s access hook does for every request. `entered` fires
    /// before the hook, `release` lets the handler go on; `seen` records
    /// `(admitted, in flight at the hook's verdict)`.
    fn gated_app(
        gate: Arc<WriteGate>,
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
        seen: Arc<parking_lot::Mutex<Vec<(bool, i64)>>>,
    ) -> axum::Router {
        axum::Router::new()
            .route(
                "/{bucket}/{key}",
                axum::routing::put({
                    let gate = gate.clone();
                    move |request: Request<Body>| {
                        let (gate, entered, release, seen) =
                            (gate.clone(), entered.clone(), release.clone(), seen.clone());
                        async move {
                            entered.notify_one();
                            release.notified().await;
                            let verdict = check_verified_request(
                                request.extensions(),
                                request.method(),
                                request.uri().path(),
                            );
                            seen.lock()
                                .push((verdict.is_ok(), gate.inflight_writes("b")));
                            "done"
                        }
                    }
                }),
            )
            .layer(axum::middleware::from_fn(write_gate_middleware))
            .layer(axum::Extension(gate))
    }

    fn put_request() -> Request<Body> {
        Request::builder()
            .method(Method::PUT)
            .uri("/b/k")
            .body(Body::empty())
            .unwrap()
    }

    /// A write request counts as in flight only when it is verified AND
    /// admitted: a refused request (503 on a busy bucket) never counts, an
    /// admitted one counts until its handler ends. A request that has not
    /// reached the verified check yet counts as nothing.
    #[tokio::test]
    async fn a_write_request_counts_only_when_verified_and_admitted() {
        use tower::ServiceExt;
        let gate = Arc::new(WriteGate::new());
        let (entered, release) = (
            Arc::new(tokio::sync::Notify::new()),
            Arc::new(tokio::sync::Notify::new()),
        );
        let seen = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let app = gated_app(gate.clone(), entered.clone(), release.clone(), seen.clone());

        // Not yet verified: in flight as nothing.
        let first = tokio::spawn(app.clone().oneshot(put_request()));
        entered.notified().await;
        assert_eq!(gate.inflight_writes("b"), 0, "unverified is not in flight");
        release.notify_one();
        first.await.unwrap().unwrap();

        gate.set_busy("b");
        let second = tokio::spawn(app.clone().oneshot(put_request()));
        entered.notified().await;
        release.notify_one();
        second.await.unwrap().unwrap();

        assert_eq!(
            *seen.lock(),
            vec![(true, 1), (false, 0)],
            "(admitted, counted in flight) per request"
        );
        assert_eq!(gate.inflight_writes("b"), 0, "nothing leaks");
    }

    /// A write request that has no count slot (it did not pass the
    /// middleware) fails closed: refused, never an uncounted write.
    #[test]
    fn a_write_without_a_count_slot_is_refused() {
        let gate = Arc::new(WriteGate::new());
        let mut ext = axum::http::Extensions::new();
        ext.insert(gate.clone());
        assert!(check_verified_request(&ext, &Method::PUT, "/b/k").is_err());
        assert_eq!(gate.inflight_writes("b"), 0);
        // A read needs no slot; a write with a slot passes.
        assert!(check_verified_request(&ext, &Method::GET, "/b/k").is_ok());
        ext.insert(RequestWriteCount::default());
        assert!(check_verified_request(&ext, &Method::PUT, "/b/k").is_ok());
        assert_eq!(gate.inflight_writes("b"), 1);
    }

    /// A caller that never finishes its request (a trickled head, a flood
    /// of bad signatures) cannot hold a drain: the gate is busy, the
    /// unverified request is in flight as nothing, and the drain completes.
    #[tokio::test]
    async fn an_unverified_request_does_not_hold_a_drain() {
        use tower::ServiceExt;
        let gate = Arc::new(WriteGate::new());
        let (entered, release) = (
            Arc::new(tokio::sync::Notify::new()),
            Arc::new(tokio::sync::Notify::new()),
        );
        let seen = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let app = gated_app(gate.clone(), entered.clone(), release, seen.clone());
        gate.set_busy("b");
        let pending = tokio::spawn(app.oneshot(put_request()));
        entered.notified().await;
        crate::maintenance::worker::drain_inflight_writes_within(
            &gate,
            "b",
            std::time::Duration::from_millis(200),
        )
        .await
        .expect("the drain completes with a request still unverified");
        pending.abort();
    }

    /// No instant exists where a verified write starts after the drain
    /// read zero: the count and the check are one step in the right order
    /// (count first). Writers loop on the real check while a job arms the
    /// gate and drains; a write that is admitted after the drain read zero
    /// is the failure.
    #[test]
    fn no_verified_write_starts_after_the_drain_read_zero() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        for _round in 0..300 {
            let gate = Arc::new(WriteGate::new());
            let zero_seen = Arc::new(AtomicBool::new(false));
            let stop = Arc::new(AtomicBool::new(false));
            let late = Arc::new(AtomicUsize::new(0));
            let writers: Vec<_> = (0..3)
                .map(|_| {
                    let (gate, zero_seen, stop, late) =
                        (gate.clone(), zero_seen.clone(), stop.clone(), late.clone());
                    std::thread::spawn(move || {
                        while !stop.load(Ordering::SeqCst) {
                            let mut ext = axum::http::Extensions::new();
                            ext.insert(gate.clone());
                            ext.insert(RequestWriteCount::default());
                            let admitted =
                                check_verified_request(&ext, &Method::PUT, "/b/k").is_ok();
                            if admitted && zero_seen.load(Ordering::SeqCst) {
                                late.fetch_add(1, Ordering::SeqCst);
                            }
                            // The write: held for a moment, then ends with ext.
                            std::hint::spin_loop();
                        }
                    })
                })
                .collect();
            std::thread::sleep(std::time::Duration::from_micros(200));
            gate.set_busy("b");
            while gate.inflight_writes("b") > 0 {
                std::hint::spin_loop();
            }
            zero_seen.store(true, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_micros(300));
            stop.store(true, Ordering::SeqCst);
            for w in writers {
                w.join().unwrap();
            }
            assert_eq!(late.load(Ordering::SeqCst), 0, "a write started after zero");
        }
    }

    #[test]
    fn bucket_from_path_shapes() {
        assert_eq!(bucket_from_path("/"), None);
        assert_eq!(bucket_from_path(""), None);
        assert_eq!(bucket_from_path("/Bucket"), Some("bucket".into()));
        assert_eq!(bucket_from_path("/rele%61ses/k"), Some("releases".into()));
        assert_eq!(bucket_from_path("/b%2Fk"), Some("b".into()));
        assert_eq!(
            bucket_from_path("/bucket/key/with/slashes"),
            Some("bucket".into())
        );
    }

    #[test]
    fn write_gate_refuses_only_writes_to_a_busy_bucket() {
        let g = WriteGate::new();
        g.set_busy("busy");
        assert!(write_gate_refusal(&g, &Method::PUT, "/busy/k").is_some());
        assert!(write_gate_refusal(&g, &Method::DELETE, "/Busy/k").is_some());
        assert!(write_gate_refusal(&g, &Method::POST, "/busy").is_some());
        assert!(write_gate_refusal(&g, &Method::GET, "/busy/k").is_none());
        assert!(write_gate_refusal(&g, &Method::PUT, "/idle/k").is_none());
        assert!(write_gate_refusal(&g, &Method::PUT, "/").is_none());
    }

    #[test]
    fn check_verified_request_without_gates_never_blocks() {
        let ext = axum::http::Extensions::new();
        assert!(check_verified_request(&ext, &Method::PUT, "/b/k").is_ok());
        let mut ext = axum::http::Extensions::new();
        let g = Arc::new(WriteGate::new());
        g.set_busy("b");
        ext.insert(g);
        assert!(check_verified_request(&ext, &Method::PUT, "/b/k").is_err());
        assert!(check_verified_request(&ext, &Method::HEAD, "/b/k").is_ok());
    }

    /// Overview B6: a write during a backfill read "(re-encryption or
    /// migration)". The 503 names the job that holds the bucket.
    #[test]
    fn the_refusal_names_the_job_kind_that_holds_the_bucket() {
        let db = JobsDb::in_memory("testpass").unwrap();
        db.jobs()
            .oneoff_create("backfill-metadata", "bf", "counting", None, "admin", 1)
            .unwrap()
            .unwrap();
        db.jobs()
            .oneoff_create("migrate", "m", "copy", Some(MIGRATE_PARAMS), "admin", 1)
            .unwrap()
            .unwrap();
        let g = WriteGate::new();
        g.sync_from(&db);
        let text = |path: &str| match write_gate_refusal(&g, &Method::PUT, path) {
            Some(crate::api::errors::S3Error::Gated { reason, error }) => match *error {
                crate::api::errors::S3Error::SlowDown(m) if reason == "maintenance" => m,
                other => panic!("expected SlowDown, got {other:?}"),
            },
            other => panic!("expected SlowDown, got {other:?}"),
        };
        assert!(
            text("/bf/k").contains("a metadata backfill"),
            "{}",
            text("/bf/k")
        );
        assert!(!text("/bf/k").contains("re-encryption"));
        assert!(text("/m/k").contains("a migration"));
        assert!(text("/__dgmigrate_m_0/k").contains("a migration"));
        assert_eq!(kind_words("reencrypt"), "a re-encryption");
        // The gate lasts the whole job: the text must not promise a short wait.
        let m = refusal_message("m", "migrate");
        assert!(
            m.contains("read-only until a migration to another backend ends"),
            "{m}"
        );
        assert!(m.contains("Storage > Jobs"), "{m}");
        assert!(!m.contains("shortly") && !m.contains("temporarily"), "{m}");
        assert_eq!(kind_words("future-kind"), "a maintenance job");
    }

    #[test]
    fn write_method_classification() {
        assert!(is_write_method(&Method::PUT));
        assert!(is_write_method(&Method::POST));
        assert!(is_write_method(&Method::DELETE));
        assert!(!is_write_method(&Method::GET));
        assert!(!is_write_method(&Method::HEAD));
        assert!(!is_write_method(&Method::OPTIONS));
    }
}
