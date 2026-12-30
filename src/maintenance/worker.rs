// SPDX-License-Identifier: BUSL-1.1

//! The maintenance runner: a single background task that claims queued
//! jobs (oldest first, one at a time — bounded resource usage) and
//! executes the canned re-encryption procedure:
//!
//! 1. **drain** — wait for the gated bucket's in-flight S3 writes to
//!    reach zero (the gate rejects NEW writes, but one admitted moments
//!    before it armed could otherwise land mid-rewrite and be lost).
//! 2. **counting** — no listing: the total is the bucket's usage counter
//!    when a full scan stamped it, else unknown (an indeterminate bar)
//!    until the objects walk ends with the exact count.
//! 3. **objects** — per object: `engine.head_listed` (one HEAD of the
//!    stored form that the page's listing proved) → [`needs_rewrite`]? then
//!    rewrite in place via `transfer::copy_object_known` (that HEAD is the
//!    copy's source and the write's prior)
//!    (source == destination; the engine's store path encrypts/decrypts
//!    per the CURRENT backend mode; stale markers stripped). Failures are
//!    recorded per object and the job continues.
//! 4. **references** — the deltaspaces whose `reference.bin` the objects
//!    walk read (a resumed job lists them). These blobs are shared
//!    storage-level artifacts the object sweep never rewrites; re-store
//!    them through the (encrypting) storage wrapper when their state
//!    doesn't match.
//!
//! Progress + the continuation token are persisted after every page, so
//! a crash/restart resumes mid-bucket (boot reconcile re-queues the job
//! with its cursor intact). Cancellation is checked per page.
//!
//! [`needs_rewrite`]: super::needs_rewrite

use crate::storage::StorageBackend;
use std::sync::Arc;

use tokio::sync::Mutex;
use tracing::{debug, error, info, warn};

use crate::api::handlers::AppState;
use crate::config::SharedConfig;
use crate::config_apply::ConfigMutator;
use crate::config_db::JobsDb;
use crate::config_sections::LeaseTiming;
use crate::coordination::{CoordinationLease, DynCoordinationLease};
use crate::deltaglider::Rewritten;
use crate::jobs::{stop_if_shutting_down, Control, JobKind, Kind, OneoffLease, RunCtx, Stop};
use crate::storage::ObjectVariant;

use super::paged::{
    list_job_keys, list_job_keys_healing_facts, phase_walk, BackgroundCount, KeyPage,
    PAGE_CONCURRENCY,
};
use super::{needs_rewrite, resolve_desired, DesiredEncryption};
use crate::config_db::job_store::{current_unix_seconds, CursorTally, JobRun, Lane, RunStatus};
use crate::jobs::{ListError, ObjectWalk, OnBudget, Page, WalkStep};

/// How long a job whose backend is gated waits before a worker claims it
/// again (about one health re-probe interval).
const BACKEND_DEFER_SECS: i64 = 30;
/// How many times a job that a backend's transient failure stopped (a
/// timeout, a 5xx or a throttle, after the in-place retries) goes back to
/// the queue with its cursor, without progress in between, before it
/// settles `failed`.
pub(crate) const TRANSIENT_RETRIES: u32 = 5;
/// The wait before the first such retry; it doubles each time.
const TRANSIENT_RETRY_SECS: i64 = 60;
pub(crate) const PAGE_SIZE: u32 = 1000;
/// Browser jobs (delete, copy, move) that run at the same time.
pub const PARALLEL_JOBS: usize = 4;
pub(crate) const MAX_FAILURES_RETAINED: usize = 200;
const DRAIN_POLL_MS: u64 = 250;
/// Objects of a page that the re-encrypt job converts at once (the cursor
/// is saved after the whole page).
pub(crate) const REENCRYPT_CONCURRENCY: usize = 8;

/// The conversion job's read rule (`storage/encrypting/conversion.rs`):
/// its reads serve every unsealed object of the bucket, also those that a
/// client may not read, and report them. A [`ConversionReadProof`] opens
/// that scope, and only this module makes one (source guard
/// `only_the_conversion_job_reads_as_the_job`). Two jobs enter it: the
/// re-encrypt job, and the migrate job (the way out of a read-only bucket
/// whose plaintext history no client may read).
mod conversion_reads {
    /// Proof that the reads in a scope are the re-encrypt job's.
    #[derive(Debug)]
    pub struct ConversionReadProof {
        _private: (),
    }

    pub(super) const PROOF: &ConversionReadProof = &ConversionReadProof { _private: () };

    impl ConversionReadProof {
        /// For lib tests that drive the encrypting wrapper directly.
        #[cfg(test)]
        pub(crate) fn for_tests() -> &'static ConversionReadProof {
            PROOF
        }
    }
}

pub use conversion_reads::ConversionReadProof;

/// Who holds a job's lease, and its timing (`advanced.jobs`, read at
/// claim). The claim and the run's keeper renew with the same TTL.
#[derive(Clone, Copy)]
pub(crate) struct Holder<'a> {
    pub id: &'a str,
    pub lease: LeaseTiming,
    /// THE stop path of the run (cancel, lost lease); `run_job` sets it.
    pub control: Option<&'a Control>,
    /// The job's backend-health check (`None`: never gated).
    pub backend: Option<&'a super::gate::BackendCheck>,
    /// What a delete job needs (`None` in tests that run no delete).
    pub deletes: Option<&'a super::delete::DeleteDeps>,
    /// Seconds that a deferred job waits (`None`: [`BACKEND_DEFER_SECS`], or
    /// the test seam `DGP_TEST_MAINTENANCE_DEFER_SECS`).
    pub defer_secs: Option<i64>,
}

impl Holder<'_> {
    /// `Err` with the reason to stop now: a cancel or a lost lease.
    pub(crate) async fn check(&self) -> Result<(), Stop> {
        match self.control {
            Some(c) => c.check().await,
            None => Ok(()),
        }
    }

    /// Whether the operator asked to cancel (a lost lease is not a cancel).
    pub(crate) async fn cancel_requested(&self) -> bool {
        match self.control {
            Some(c) => c.cancel_requested().await,
            None => false,
        }
    }

    /// The last stop that the control's watcher read (no DB read).
    pub(crate) fn stop_now(&self) -> Option<Stop> {
        self.control.and_then(Control::stop_now)
    }

    /// `Err(Deferred)` while a backend of the job is gated: the job waits
    /// instead of sending its requests to a backend that cannot answer.
    pub(crate) fn check_backend(&self) -> Result<(), Stop> {
        match self.backend.and_then(super::gate::BackendCheck::gated) {
            Some(why) => Err(Stop::Deferred(why)),
            None => Ok(()),
        }
    }
}

/// The gate of a job's walk: its backends.
impl crate::jobs::Gate for Holder<'_> {
    fn check(&self) -> Result<(), Stop> {
        self.check_backend()
    }
}

#[cfg(test)]
impl<'a> Holder<'a> {
    pub(crate) fn test(id: &'a str) -> Self {
        Self {
            id,
            lease: LeaseTiming::MAINTENANCE,
            control: None,
            backend: None,
            deletes: None,
            defer_secs: None,
        }
    }
}

/// Spawn the maintenance worker: two lanes over one queue. The serial lane
/// runs the kinds that hold their bucket, one job at a time (a re-encryption
/// or a migration rewrites a whole bucket). The parallel lane runs the
/// browser jobs (delete, copy, move), [`PARALLEL_JOBS`] at a time: jobs on
/// buckets of different backends go in parallel, and a long re-encryption
/// never holds them up.
///
/// Each lane drains every job it may claim, then waits for
/// `state.maintenance_notify` (every job creation sends it), for the time
/// at which a deferred, backed-off or abandoned row comes due, or at most
/// half a lease TTL (`idle_wait_secs`). It drains at once on start: a job
/// that the previous process left queued resumes at boot.
pub fn spawn_worker(
    mutator: ConfigMutator,
    db: Arc<Mutex<JobsDb>>,
    coordination: Arc<DynCoordinationLease<'static>>,
    deletes: super::delete::DeleteDeps,
) -> tokio::task::JoinHandle<()> {
    crate::background::spawn_supervised("maintenance-worker", move || {
        let (mutator, db, coordination, deletes) = (
            mutator.clone(),
            db.clone(),
            coordination.clone(),
            deletes.clone(),
        );
        async move {
            // One task: aborting the worker stops both lanes.
            tokio::join!(
                run_lane(
                    mutator.clone(),
                    db.clone(),
                    coordination.clone(),
                    deletes.clone(),
                    Lane::Serial,
                    1
                ),
                run_lane(
                    mutator,
                    db,
                    coordination,
                    deletes,
                    Lane::Parallel,
                    PARALLEL_JOBS,
                ),
            );
        }
    })
}

async fn run_lane(
    mutator: ConfigMutator,
    db: Arc<Mutex<JobsDb>>,
    coordination: Arc<DynCoordinationLease<'static>>,
    deletes: super::delete::DeleteDeps,
    lane: Lane,
    parallel: usize,
) {
    let config: SharedConfig = mutator.config.clone();
    let state: Arc<AppState> = mutator.app.clone();
    let instance_id: Arc<str> = format!("maintenance:{}", uuid::Uuid::new_v4()).into();
    let slots = Arc::new(tokio::sync::Semaphore::new(parallel.max(1)));
    {
        info!(
            "Maintenance worker lane {:?} started: instance_id={}, parallel={}",
            lane, instance_id, parallel
        );
        loop {
            // Drain every claimable job before waiting again.
            let (lease, next_due) = loop {
                // A free slot first: a lane with every slot busy claims
                // nothing, so the row stays for a peer or for later.
                let Ok(slot) = slots.clone().acquire_owned().await else {
                    return;
                };
                if crate::shutdown::is_shutting_down() {
                    // The jobs of this lane run in their own tasks: wait until
                    // each one has handed its row back (`ReleaseForResume`),
                    // so the next boot resumes it at once instead of waiting
                    // for its lease to lapse. main bounds the wait.
                    drop(slot);
                    let _ = slots.acquire_many(parallel.max(1) as u32).await;
                    info!(
                        "Maintenance worker lane {:?} stopped: the process shuts down",
                        lane
                    );
                    return;
                }
                let lease = config
                    .read()
                    .await
                    .jobs
                    .lease_timing(LeaseTiming::MAINTENANCE);
                let (claimed, next_due) = {
                    let db = db.lock().await;
                    // Re-queue abandoned rows first (lease-aware): a job
                    // whose runner died mid-run becomes claimable within
                    // one lease TTL instead of waiting for the next boot.
                    if let Err(e) = db.jobs().oneoff_requeue_abandoned() {
                        warn!("maintenance: requeue scan failed: {}", e);
                    }
                    if let Err(e) = db.jobs().oneoff_prune_finished(current_unix_seconds()) {
                        warn!("maintenance: job retention failed: {}", e);
                    }
                    let claimed = db.jobs().oneoff_claim_next(
                        Some(lane),
                        &instance_id,
                        current_unix_seconds(),
                        lease.ttl_secs,
                    );
                    // Every tick re-derives the gate: the claim (a migrate
                    // resumed in `cleanup` gates nothing), the requeue, and
                    // any transition a crashed path did not sync.
                    state.write_gate.sync_from(&db);
                    let next_due = match claimed {
                        Ok(None) => db
                            .jobs()
                            .oneoff_next_due_at(current_unix_seconds())
                            .unwrap_or_else(|e| {
                                warn!("maintenance: next due time unknown: {}", e);
                                None
                            }),
                        _ => None,
                    };
                    (claimed, next_due)
                };
                match claimed {
                    Ok(Some(job)) => {
                        let (mutator, config, db, state, deletes, id, coordination) = (
                            mutator.clone(),
                            config.clone(),
                            db.clone(),
                            state.clone(),
                            deletes.clone(),
                            instance_id.clone(),
                            coordination.clone(),
                        );
                        tokio::spawn(crate::deltaglider::spool::as_background(async move {
                            let holder = Holder {
                                id: &id,
                                lease,
                                control: None,
                                backend: None,
                                deletes: Some(&deletes),
                                defer_secs: None,
                            };
                            let deps = JobDeps {
                                mutator: &mutator,
                                config: &config,
                                db: &db,
                                state: &state,
                                coordination: Some(&coordination),
                            };
                            run_job(deps, holder, job).await;
                            drop(slot);
                        }));
                    }
                    Ok(None) => break (lease, next_due),
                    Err(e) => {
                        warn!("maintenance: claim failed: {}", e);
                        break (lease, None);
                    }
                }
            };
            let wait = idle_wait_secs(lease.ttl_secs, next_due, current_unix_seconds());
            tokio::select! {
                _ = state.maintenance_notify.notified() => {}
                _ = tokio::time::sleep(std::time::Duration::from_secs(wait)) => {}
                _ = crate::shutdown::started() => {}
            }
        }
    }
}

/// A job that waited for disk space may run again. FIRST the gate is whole
/// (a delete is refused from this moment), THEN the deletes that it admitted
/// meanwhile are drained, so no phase races one. A drain that times out
/// defers the job again.
pub(crate) async fn resume_after_disk_wait(
    gate: &crate::maintenance::gate::WriteGate,
    job_id: i64,
    bucket: &str,
    ceiling: std::time::Duration,
) -> Result<(), Stop> {
    gate.close_disk_deferred(job_id);
    drain_inflight_writes_within(gate, bucket, ceiling).await?;
    // The mark ends only now. A drain that gave up leaves it (closed): the
    // next claim drains again.
    gate.clear_disk_deferred(job_id);
    Ok(())
}

/// Why a job that STORES bytes waits for disk space now: the spool disk, or
/// the disk of the bucket that it writes into (the migrate's staging bucket on
/// the target backend; the re-encrypt's own bucket). `None`: it does not.
/// Seconds that a deferred job waits: [`BACKEND_DEFER_SECS`], or the debug
/// seam `DGP_TEST_MAINTENANCE_DEFER_SECS` (a test sees the resume).
fn defer_secs() -> i64 {
    crate::config::test_seams::test_seams()
        .maintenance_defer_secs
        .unwrap_or(BACKEND_DEFER_SECS)
}

/// The bucket that a job STORES into: the migrate's staging bucket on the
/// target backend, the re-encrypt's own bucket. `None`: the job stores
/// nothing.
fn job_store_bucket(job: &JobRun) -> Option<String> {
    match job.kind.as_str() {
        "migrate" => Some(
            super::migrate::parse_params(job.params.as_deref()?)
                .ok()?
                .transient_key,
        ),
        "reencrypt" => Some(job.bucket.clone()),
        _ => None,
    }
}

/// Why a job that STORES bytes waits for the disk of its backend now:
/// `Some` only while that disk is at level critical. THE refusal of both
/// kinds, at every check: before each object, at the end of a wait, and when
/// a deferral is marked. Neither kind asks the spool disk as a whole: most of
/// their objects need no spool file, and an object that does meets the spool
/// gate in its own turn ([`Visit::Deferred`], the migrate's `CopyDone::Deferred`).
fn job_backend_refusal(state: &AppState, job: &JobRun) -> Option<String> {
    super::probes::backend_store_refusal(state, &job_store_bucket(job)?)
}

/// Is this stop a wait for DISK space, so that deletes may pass? The disk of
/// the job's backend is critical, or an object that needs a spool file met
/// the spool gate (the stop carries the gate's own message). Any other
/// deferral (a backend that does not answer) is not.
fn deferral_waits_for_disk(state: &AppState, job: &JobRun, stop: &Result<(), Stop>) -> bool {
    if job_backend_refusal(state, job).is_some() {
        return true;
    }
    if !matches!(stop, Err(Stop::Deferred(_))) {
        return false;
    }
    // The spool refuses a new write now (level or use): the job's deferral
    // is the spool's. The message of a refusal by use moves with the bytes in
    // use, so the test is the refusal itself, not its text.
    state.engine.load().spool_dir().write_refusal().is_some()
}

/// May deletes into the bucket of `job` pass while the job waits for disk
/// space? Yes for a re-encrypt (every visit reads the object as it is when its
/// turn comes, so a delete before it is skipped and one after it stays) and for a
/// migrate in its COPY phase (a key that a client deleted after its copy is
/// removed from the destination by the verify phase: the job records the wait
/// and the verify prunes, `MigrateParams::disk_wait`). Not for a migrate in any
/// other phase: verify and the flip would not see the delete.
pub(crate) fn disk_wait_is_safe(job: &JobRun) -> bool {
    match job.kind.as_str() {
        "reencrypt" => true,
        "migrate" => job.phase == "copy",
        _ => false,
    }
}

/// Pure: how long the idle worker waits before it looks at the queue
/// again without a notify. Half a lease TTL at most (an abandoned row of a
/// peer becomes claimable within one TTL; a synced row that no notify
/// announces is seen within half of one); until `next_due` (the earliest
/// time at which a row comes due by time alone) when that is sooner; never
/// below one second.
pub(crate) fn idle_wait_secs(lease_ttl_secs: i64, next_due: Option<i64>, now: i64) -> u64 {
    const MIN_WAIT_SECS: i64 = 1;
    let poll = (lease_ttl_secs / 2).max(MIN_WAIT_SECS);
    let wait = match next_due {
        Some(at) => (at - now).clamp(MIN_WAIT_SECS, poll),
        None => poll,
    };
    wait as u64
}

/// How often a one-off's control reads its cancel for the sync checks of a
/// batch ([`Holder::stop_now`]).
const STOP_POLL: std::time::Duration = std::time::Duration::from_secs(1);

/// What `run_job` needs besides the job.
#[derive(Clone, Copy)]
pub(crate) struct JobDeps<'a> {
    pub mutator: &'a ConfigMutator,
    pub config: &'a SharedConfig,
    pub db: &'a Arc<Mutex<JobsDb>>,
    pub state: &'a Arc<AppState>,
    /// The job plane's lease (`None`: no bucket lease, as in a test).
    pub coordination: Option<&'a Arc<DynCoordinationLease<'static>>>,
}

type SharedLease = Option<(Arc<DynCoordinationLease<'static>>, Kind, String)>;

/// Pure: what the shared lease of a one-off names: the rule of a verify,
/// the bucket and what it collects of a scan, else the bucket.
fn lease_key(kind: Kind, job: &JobRun) -> String {
    match kind {
        Kind::Verify => crate::replication::verify::parse_params(job.params.as_deref())
            .map(|p| p.rule)
            .unwrap_or_default(),
        Kind::Scan => crate::api::admin::bucket_scan::parse_params(job.params.as_deref())
            .map(|p| p.lease_key())
            .unwrap_or_default(),
        _ => job.bucket.clone(),
    }
}

/// The shared lease of a kind that takes one ([`Kind::lease_namespace`]).
/// A peer that holds it defers this run; a store error is a transient
/// failure.
async fn take_shared_lease(
    kind: Option<Kind>,
    coordination: Option<&Arc<DynCoordinationLease<'static>>>,
    holder: Holder<'_>,
    job: &JobRun,
) -> Result<SharedLease, Stop> {
    let (Some(kind), Some(c)) = (kind.filter(|k| k.lease_namespace().is_some()), coordination)
    else {
        return Ok(None);
    };
    let key = lease_key(kind, job);
    let what = match kind {
        Kind::Verify => format!("the verify of rule '{key}'"),
        Kind::Scan => format!("the scan '{key}'"),
        _ => format!("a job on bucket '{key}'"),
    };
    let now = current_unix_seconds();
    match c
        .try_acquire(kind, &key, holder.id, now, holder.lease.ttl_secs)
        .await
    {
        Ok(true) => Ok(Some((c.clone(), kind, key))),
        Ok(false) => Err(Stop::Deferred(format!("another instance runs {what}"))),
        Err(e) => Err(Stop::FailedTransient(format!(
            "the lease of {what} could not be taken: {e}"
        ))),
    }
}

/// One claimed one-off and what its phases need.
struct OneoffJob<'a> {
    mutator: &'a ConfigMutator,
    config: &'a SharedConfig,
    db: &'a Arc<Mutex<JobsDb>>,
    state: &'a Arc<AppState>,
    holder: Holder<'a>,
    job: &'a JobRun,
}

struct ReencryptJob<'a>(OneoffJob<'a>);
struct MigrateJob<'a>(OneoffJob<'a>);
struct BackfillJob<'a>(OneoffJob<'a>);
struct DeleteJob<'a>(OneoffJob<'a>);
struct CopyJob<'a>(OneoffJob<'a>);
struct MoveJob<'a>(OneoffJob<'a>);
struct VerifyJob<'a>(OneoffJob<'a>);
struct ScanJob<'a>(OneoffJob<'a>);

impl JobKind for ReencryptJob<'_> {
    const KIND: Kind = Kind::Reencrypt;
    type Outcome = ();

    async fn run(&self, _: &RunCtx) -> Result<(), Stop> {
        let j = &self.0;
        // The conversion job reads every unsealed object of its bucket
        // (`storage/encrypting/conversion.rs`): only here.
        crate::storage::encrypting::conversion::as_conversion_job(
            conversion_reads::PROOF,
            run_pinned(j.config, j.db, j.state, j.holder, j.job),
        )
        .await
    }
}

impl JobKind for MigrateJob<'_> {
    const KIND: Kind = Kind::Migrate;
    type Outcome = ();

    async fn run(&self, _: &RunCtx) -> Result<(), Stop> {
        let j = &self.0;
        // A migrate reads its source as the job too: a read-only bucket
        // with plaintext history moves out (compatibility review C1); the
        // copy reports each unsealed object it encrypts on the target.
        crate::storage::encrypting::conversion::as_conversion_job(
            conversion_reads::PROOF,
            // Boxed: the migrate future is large, and the scope must not
            // carry it on the worker's stack (a debug build overflowed it).
            Box::pin(super::migrate::execute_migrate_phases(
                j.mutator, j.db, j.state, j.holder, j.job,
            )),
        )
        .await
    }
}

impl JobKind for BackfillJob<'_> {
    const KIND: Kind = Kind::Backfill;
    type Outcome = ();

    async fn run(&self, _: &RunCtx) -> Result<(), Stop> {
        let j = &self.0;
        super::backfill::execute_backfill_phases(j.db, j.state, j.holder, j.job).await
    }
}

impl JobKind for DeleteJob<'_> {
    const KIND: Kind = Kind::Delete;
    type Outcome = ();

    async fn run(&self, _: &RunCtx) -> Result<(), Stop> {
        let j = &self.0;
        super::delete::execute_delete_phases(j.config, j.db, j.state, j.holder, j.job).await
    }
}

impl JobKind for CopyJob<'_> {
    const KIND: Kind = Kind::Copy;
    type Outcome = ();

    async fn run(&self, _: &RunCtx) -> Result<(), Stop> {
        let j = &self.0;
        // Boxed: a page's future is large (see the migrate above).
        Box::pin(super::bulk_copy::execute_transfer_phases(
            j.db, j.state, j.holder, j.job,
        ))
        .await
    }
}

impl JobKind for MoveJob<'_> {
    const KIND: Kind = Kind::Move;
    type Outcome = ();

    async fn run(&self, _: &RunCtx) -> Result<(), Stop> {
        let j = &self.0;
        // Boxed: a page's future is large (see the migrate above).
        Box::pin(super::bulk_copy::execute_transfer_phases(
            j.db, j.state, j.holder, j.job,
        ))
        .await
    }
}

impl JobKind for VerifyJob<'_> {
    const KIND: Kind = Kind::Verify;
    type Outcome = ();

    async fn run(&self, ctx: &RunCtx) -> Result<(), Stop> {
        let j = &self.0;
        let engine = j.state.engine.load().clone();
        Box::pin(crate::replication::verify::run_verify(
            j.config, &engine, j.db, ctx, j.job,
        ))
        .await
    }
}

impl JobKind for ScanJob<'_> {
    const KIND: Kind = Kind::Scan;
    type Outcome = ();

    async fn run(&self, ctx: &RunCtx) -> Result<(), Stop> {
        let j = &self.0;
        Box::pin(crate::api::admin::bucket_scan::run_scan(
            j.state, j.db, ctx, j.job,
        ))
        .await
    }
}

/// Runs one kind's phases under its run context.
async fn run_kind<K: JobKind<Outcome = ()>>(kind: K, run: &RunCtx, id: i64) -> Result<(), Stop> {
    debug!("maintenance job {id}: {} phases start", K::KIND);
    kind.run(run).await
}

/// One audit entry of a one-off job: a record, or traffic for a kind that any browser session can start.
/// It names the session that started the job and its address; a job that no session started names its origin.
fn audit_job(job: &JobRun, action: &str, bucket: &str) {
    audit_job_with(job, action, bucket, &[]);
}

/// [`audit_job`] with more `(name, value)` fields.
fn audit_job_with(job: &JobRun, action: &str, bucket: &str, extra: &[(&str, &str)]) {
    let record = Kind::parse(&job.kind).is_none_or(Kind::audits_as_record);
    let (user, ip) = job
        .started_by
        .as_ref()
        .map_or((job.origin.as_str(), "unknown"), |s| {
            (s.user.as_str(), s.ip.as_str())
        });
    let target = format!("job:{}", job.id);
    let event = crate::audit::AuditEvent {
        action,
        user,
        target: &target,
        ip,
        bucket,
        extra,
        ..Default::default()
    };
    if record {
        crate::audit::audit_event(&event);
    } else {
        crate::audit::audit_traffic_event(&event);
    }
}

/// The audit of the keys a page of `job` refused: `maintenance_<kind>_refused`
/// with the count and the admission rules (the WARN line names them too).
pub(crate) fn refusal_report(job: &JobRun) -> crate::api::admin::objects::RefusalReport {
    let job = job.clone();
    Box::new(move |refused, rules| {
        let count = refused.to_string();
        let mut extra = vec![("refused", count.as_str())];
        if let Some(rules) = rules {
            extra.push(("rules", rules));
        }
        let action = format!("maintenance_{}_refused", job.kind);
        audit_job_with(&job, &action, &job.bucket, &extra);
    })
}

/// Execute one claimed job to a terminal state. Never panics the loop:
/// every failure path settles the row and releases the gate.
pub(crate) async fn run_job(deps: JobDeps<'_>, holder: Holder<'_>, job: JobRun) {
    let JobDeps {
        mutator,
        config,
        db,
        state,
        coordination,
    } = deps;
    let bucket = job.bucket.clone();
    // The write gate needs nothing here: the claim above synced it from the
    // rows (armed since creation; a migrate resumed in `cleanup` is not).

    info!(
        "maintenance: job #{} ({}) starting on bucket '{}' (phase={}, resuming={})",
        job.id,
        job.kind,
        bucket,
        job.phase,
        job.cursor.is_some()
    );
    audit_job(&job, &format!("maintenance_{}_start", job.kind), &bucket);

    let kind = Kind::parse(&job.kind);
    let bucket_lease = take_shared_lease(kind, coordination, holder, &job).await;
    let mut run = RunCtx::oneoff(
        db.clone(),
        job.id,
        OneoffLease {
            owner: holder.id.to_string(),
            timing: holder.lease,
            bucket: bucket_lease.clone().ok().flatten(),
        },
    );
    run.control.watch(STOP_POLL).await;
    let check = backend_check(config, state, &job);
    // The holder outside the run: the settle below runs after `run` ends.
    let outer = holder;
    let holder = Holder {
        control: Some(&run.control),
        backend: Some(&check),
        ..holder
    };
    // A row on the coordination bucket (queued by an older release, which
    // admitted it) fails before any phase touches that bucket (review B3).
    let reserved = state
        .engine
        .load()
        .bucket_policy_registry()
        .client_bucket(&bucket)
        .err();
    // A gated backend: wait before any phase sends a request.
    let gated = holder.check_backend();
    // A job that waited for DISK space: while the disk is still full it waits
    // on (its mark stays, deletes keep passing). Once it may run, the mark is
    // cleared FIRST (a delete is refused from then on) and the deletes that
    // the gate admitted meanwhile are drained, so no phase races one.
    let resumed_from_disk_wait = state.write_gate.has_disk_mark(job.id);
    // An operator's cancel or kill does not wait for the disk: the unwind of
    // a migrate deletes its staged copies, which frees space. The mark still
    // ends in order (close, drain, clear) before the phases run.
    let cancel_asked = holder.cancel_requested().await;
    let disk_still_full = if resumed_from_disk_wait && !cancel_asked {
        job_backend_refusal(state, &job)
    } else {
        None
    };
    let drained = if resumed_from_disk_wait && disk_still_full.is_none() {
        let ceiling =
            std::time::Duration::from_secs(state.engine.load().tuning().request_timeout_secs);
        resume_after_disk_wait(&state.write_gate, job.id, &bucket, ceiling).await
    } else {
        Ok(())
    };
    let one = OneoffJob {
        mutator,
        config,
        db,
        state,
        holder,
        job: &job,
    };
    let outcome = match kind {
        _ if reserved.is_some() => Err(reserved.unwrap_or_default().into()),
        _ if bucket_lease.is_err() => bucket_lease.map(|_| ()),
        _ if gated.is_err() => gated,
        _ if disk_still_full.is_some() => Err(Stop::Deferred(disk_still_full.unwrap_or_default())),
        _ if drained.is_err() => drained,
        Some(Kind::Reencrypt) => run_kind(ReencryptJob(one), &run, job.id).await,
        Some(Kind::Migrate) => run_kind(MigrateJob(one), &run, job.id).await,
        Some(Kind::Backfill) => run_kind(BackfillJob(one), &run, job.id).await,
        Some(Kind::Delete) => run_kind(DeleteJob(one), &run, job.id).await,
        Some(Kind::Copy) => run_kind(CopyJob(one), &run, job.id).await,
        Some(Kind::Move) => run_kind(MoveJob(one), &run, job.id).await,
        Some(Kind::Verify) => run_kind(VerifyJob(one), &run, job.id).await,
        Some(Kind::Scan) => run_kind(ScanJob(one), &run, job.id).await,
        _ => Err(format!("unknown maintenance job kind '{}'", job.kind).into()),
    };
    // Stop renewing; release the bucket lease.
    run.end().await;

    let row = current_row(db, &job).await;
    let action = after_run(
        &outcome,
        crate::shutdown::is_shutting_down(),
        transient_retry_left(&row),
    );
    if action == AfterRun::Defer {
        // A backend of the job is gated, or did not answer. The row goes
        // back to `queued` with its cursor, and no worker claims it for a
        // while: the job sends nothing to the backend meanwhile. The row
        // stays active, so its write gate stays armed.
        let (wait, why) = match &outcome {
            Err(Stop::FailedTransient(e)) => {
                let n = note_transient_stop(&row);
                (
                    TRANSIENT_RETRY_SECS << (n - 1).min(6),
                    format!(
                        "{e} — the job runs again where it stopped (retry {n} of \
                         {TRANSIENT_RETRIES})"
                    ),
                )
            }
            other => (
                outer.defer_secs.unwrap_or_else(defer_secs),
                other
                    .as_ref()
                    .err()
                    .map(Stop::to_string)
                    .unwrap_or_default(),
            ),
        };
        // A wait for DISK space lets deletes into the bucket pass (see
        // `disk_wait_is_safe`); the mark ends with the wait.
        // `row` is the row NOW (the phase moved since the claim).
        // Only a job that holds its bucket has a wait to open for deletes: one
        // that does not (conditional rewrites) has nothing to drain either.
        let waits_for_disk = disk_wait_is_safe(&row)
            && state.write_gate.arms_job(job.id)
            && deferral_waits_for_disk(state, &row, &outcome);
        let until = current_unix_seconds().saturating_add(wait);
        let deferred = {
            let db = db.lock().await;
            if waits_for_disk {
                // Durable BEFORE the gate opens for deletes: a migrate that
                // saw one prunes its destination at the verify.
                if let Err(e) = db.jobs().oneoff_note_disk_wait(job.id) {
                    warn!(
                        "maintenance: job #{} could not record its disk wait: {e}",
                        job.id
                    );
                } else {
                    state.write_gate.mark_disk_deferred(job.id, until);
                }
            }
            let deferred = db.jobs().oneoff_defer(job.id, outer.id, until, &why);
            state.write_gate.sync_from(&db);
            deferred
        };
        info!(
            "maintenance: job #{} on '{}' waits {wait}s ({why}) (deferred: {:?})",
            job.id, bucket, deferred
        );
        return;
    }
    if action == AfterRun::ReleaseForResume {
        // A graceful shutdown (SIGTERM on every rolling deploy) stopped the
        // job, or made its work fail. Neither says anything about the data:
        // never settle. Hand the row back with its cursor, so the next boot
        // resumes it at once instead of after one lease TTL.
        // The row goes back to `queued`, still active, so its gate stays
        // armed until the next run settles it.
        let released = {
            let db = db.lock().await;
            let released = db.jobs().oneoff_release_for_resume(job.id, outer.id);
            state.write_gate.sync_from(&db);
            released
        };
        warn!(
            "maintenance: job #{} on '{}' stopped by shutdown ({}) — left resumable \
             (released: {:?})",
            job.id,
            bucket,
            outcome
                .as_ref()
                .err()
                .map(Stop::to_string)
                .unwrap_or_default(),
            released
        );
        return;
    }

    if action == AfterRun::LeaveToLeaseHolder {
        // Do NOT settle the row: losing the lease means it lapsed (the
        // requeue scan will hand it to the next claimer with its cursor
        // intact) or another instance already claimed it — settling here
        // would terminate THAT run's row out from under it. Just stop; the
        // gate stays armed for as long as the row is active.
        warn!(
            "maintenance: job #{} on '{}' lost its lease — stopping without settling \
             (the job resumes under the next claimer)",
            job.id, bucket
        );
        state.write_gate.sync_from(&*db.lock().await);
        return;
    }

    forget_transient_stops(&job);
    let (status, last_error) = match &outcome {
        Ok(()) => {
            // Per-object failures do not stop a job; they decide its status.
            let row = db.lock().await.jobs().run(job.id).ok().flatten();
            row.map(|j| super::settle_status(&j.counters))
                .unwrap_or((RunStatus::Completed, None))
        }
        Err(Stop::Cancelled) => (RunStatus::Cancelled, None),
        Err(e) => (RunStatus::Failed, Some(e.to_string())),
    };
    // A phase can pre-settle its row (migrate cleanup, with a note);
    // `oneoff_finish` then leaves it alone,
    // and the log + audit must report the row's status, not the recomputed one.
    let status = {
        let db = db.lock().await;
        if let Err(e) = db
            .jobs()
            .oneoff_finish(job.id, status, last_error.as_deref())
        {
            warn!("maintenance: failed to settle job #{}: {}", job.id, e);
        }
        state.write_gate.sync_from(&db);
        let row = db.jobs().run(job.id).ok().flatten();
        (
            settled_status(status, row.as_ref().map(|j| j.status)).to_string(),
            row.map(|r| r.counters),
        )
    };
    let (status, counters) = status;
    if kind == Some(Kind::Verify) {
        crate::replication::parity::bump_parity_version();
    }
    info!(
        "maintenance: job #{} on '{}' finished: {}{}",
        job.id,
        bucket,
        status,
        last_error
            .as_deref()
            .map(|e| format!(" ({e})"))
            .unwrap_or_default()
    );
    let counts = counters
        .map(|c| {
            [c.processed, c.failed, c.skipped]
                .map(|n| n.to_string())
                .to_vec()
        })
        .unwrap_or_default();
    let extra: Vec<(&str, &str)> = ["processed", "failed", "skipped"]
        .into_iter()
        .zip(counts.iter().map(String::as_str))
        .collect();
    audit_job_with(
        &job,
        &format!("maintenance_{}_{status}", job.kind),
        &bucket,
        &extra,
    );
}

/// The row of `job` as the DB holds it now (the claimed row when the DB
/// cannot answer).
pub(crate) async fn current_row(db: &Arc<Mutex<JobsDb>>, job: &JobRun) -> JobRun {
    db.lock()
        .await
        .jobs()
        .run(job.id)
        .ok()
        .flatten()
        .unwrap_or_else(|| job.clone())
}

/// What a job's row shows of its progress.
type ProgressMark = (String, Option<String>, i64);

fn progress_mark(row: &JobRun) -> ProgressMark {
    (
        row.phase.clone(),
        row.cursor.clone(),
        row.counters.processed + row.counters.skipped,
    )
}

/// A job, as the transient-stop count knows it: the id, and what makes a
/// row with a reused id (a restored DB, the in-memory DBs of tests) another
/// job.
type JobIdentity = (u64, i64, String, String, i64);

fn identity(row: &JobRun) -> JobIdentity {
    (
        row.db_uid,
        row.id,
        row.kind.clone(),
        row.bucket.clone(),
        row.created_at,
    )
}

/// The transient stops of each job in this process: how many since the
/// job last made progress, and its progress at the last one.
type TransientStops = std::collections::BTreeMap<JobIdentity, (u32, ProgressMark)>;

static TRANSIENT_STOPS: std::sync::Mutex<TransientStops> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

fn transient_stops() -> std::sync::MutexGuard<'static, TransientStops> {
    TRANSIENT_STOPS.lock().unwrap_or_else(|e| e.into_inner())
}

/// May a transient stop of the job whose row is now `row` send the job
/// back to the queue? Yes for the first [`TRANSIENT_RETRIES`] stops
/// without progress in between: a backend that times out now and then
/// must not end a long job, and one that never answers must not keep it
/// (and its write gate) forever.
pub(crate) fn transient_retry_left(row: &JobRun) -> bool {
    match transient_stops().get(&identity(row)) {
        Some((n, mark)) if *mark == progress_mark(row) => *n < TRANSIENT_RETRIES,
        _ => true,
    }
}

/// Count a transient stop of the job whose row is now `row`; returns the
/// stops since its last progress.
fn note_transient_stop(row: &JobRun) -> u32 {
    let mark = progress_mark(row);
    let mut stops = transient_stops();
    let entry = stops.entry(identity(row)).or_insert((0, mark.clone()));
    if entry.1 != mark {
        *entry = (0, mark);
    }
    entry.0 += 1;
    entry.0
}

fn forget_transient_stops(row: &JobRun) {
    transient_stops().remove(&identity(row));
    // The count of stops after a flip ends with the job as well.
    post_flip_save_stops().lock().remove(&(row.db_uid, row.id));
}

/// Record `n` transient stops of `row` without progress (tests).
#[cfg(test)]
pub(crate) fn set_transient_stops(row: &JobRun, n: u32) {
    transient_stops().insert(identity(row), (n, progress_mark(row)));
}

/// The backend-health check of `job`: its bucket's backend, and for a
/// migrate the source and target backends by name.
fn backend_check(
    config: &SharedConfig,
    state: &Arc<AppState>,
    job: &JobRun,
) -> super::gate::BackendCheck {
    let migrate = (job.kind == "migrate")
        .then(|| {
            job.params
                .as_deref()
                .and_then(|p| super::migrate::parse_params(p).ok())
        })
        .flatten();
    let backends = migrate
        .as_ref()
        .map(|p| vec![p.from_backend.clone(), p.target_backend.clone()])
        .unwrap_or_default();
    // A migrate writes its copies through the staging route (the target
    // storage): the encryption witness is asked about it too.
    let mut buckets = vec![job.bucket.clone()];
    // A migrate writes past a read-only bucket; a verify and a scan only read.
    let past_read_only = matches!(
        job.kind.as_str(),
        "migrate" | crate::replication::verify::KIND | crate::api::admin::bucket_scan::KIND
    );
    buckets.extend(migrate.map(|p| p.transient_key));
    let check = super::gate::BackendCheck::new(state.clone(), config.clone(), buckets, backends);
    if past_read_only {
        check.ignoring_read_only()
    } else {
        check
    }
}

/// Pure: whether a re-encrypt run writes conditionally (`Ok(true)`) or
/// behind the write gate (`Ok(false)`), after it tried to save a changed
/// gate decision (`now_conditional`) in the job row (`saved`). The gate
/// follows the ROW (`maintenance_gate_arms`). A save that failed while
/// switching to conditional leaves the row gated: the run goes on gated.
/// One that failed while switching to GATED leaves the row ungated, so
/// no gate arms: the run must stop (retried), never write unconditionally
/// while clients write.
fn settle_gate_switch(now_conditional: bool, saved: Result<(), String>) -> Result<bool, String> {
    match saved {
        Ok(()) => Ok(now_conditional),
        Err(_) if now_conditional => Ok(false),
        Err(e) => Err(format!(
            "the switch to the bucket's write gate was not saved ({e}); the run stops and \
             is retried"
        )),
    }
}

/// The place of the job's bucket now ([`crate::config::BucketPlace::resolve`]),
/// checked against the backend the job was queued with (`recorded`). Any other
/// answer stops the run before it writes: retried, never settled.
async fn checked_place(
    config: &SharedConfig,
    state: &AppState,
    bucket: &str,
    recorded: Option<&super::conversion::RecordedPlace>,
) -> Result<crate::config::BucketPlace, Stop> {
    let Some(recorded) = recorded else {
        return Err(Stop::Failed(format!(
            "the job has no recorded backend for bucket '{bucket}'; start the re-encrypt again"
        )));
    };
    let cfg = config.read().await.clone();
    let engine = state.engine.load_full();
    let place = crate::config::BucketPlace::resolve(engine.storage(), &cfg, bucket)
        .await
        .map_err(|e| Stop::FailedTransient(format!("{e}; the run stops and is retried")))?;
    if super::conversion::RecordedPlace::of(&place) != *recorded {
        return Err(Stop::FailedTransient(format!(
            "bucket '{bucket}' is now bucket '{}' on backend '{}', not bucket '{}' on backend \
             '{}' where the job started; the run stops and is retried",
            place.real_bucket(),
            place.backend(),
            recorded.real_bucket,
            recorded.backend,
        )));
    }
    Ok(place)
}

/// A re-encrypt run whose requests for its bucket go to the place that the
/// job was queued with ([`crate::storage::routing::pinned_to`]), whatever
/// the router answers meanwhile; each step still checks that place.
async fn run_pinned(
    config: &SharedConfig,
    db: &Arc<Mutex<JobsDb>>,
    state: &Arc<AppState>,
    holder: Holder<'_>,
    job: &JobRun,
) -> Result<(), Stop> {
    let params = super::conversion::ReencryptParams::of(job.params.as_deref());
    let pin = params
        .place
        .as_ref()
        .map(|p| crate::storage::routing::PlacePin::new(&job.bucket, &p.backend, &p.real_bucket));
    // Boxed: the scope must not carry the large phases future on the worker's stack.
    let phases = Box::pin(execute_phases(config, db, state, holder, job));
    crate::storage::routing::pinned_to(pin, phases).await
}

/// The three phases, resumable at page granularity. Returns Err(reason)
/// only for job-fatal conditions (per-object failures are recorded and
/// skipped over instead).
async fn execute_phases(
    config: &SharedConfig,
    db: &Arc<Mutex<JobsDb>>,
    state: &Arc<AppState>,
    holder: Holder<'_>,
    job: &JobRun,
) -> Result<(), Stop> {
    let bucket = &job.bucket;

    // ── The write gate of this run: none when every rewrite is
    // conditional on what the job read (judged again now: a backend
    // definition can change while a job waits). ──
    let mut params = super::conversion::ReencryptParams::of(job.params.as_deref());
    let recorded = params.place.clone();
    let place = checked_place(config, state, bucket, recorded.as_ref()).await?;
    // ── Encryption needs atomic writes (N2): a run that encrypts with a
    // proxy key starts only on a backend with a CAS verdict for its
    // current definition, else after a fresh probe that proves them (a
    // queued job of an older release, a backend redefined meanwhile). ──
    {
        let cfg = config.read().await.clone();
        if matches!(
            resolve_desired(&cfg, &place),
            Ok(super::DesiredEncryption::Proxy { .. })
        ) {
            let what = format!("the re-encrypt job of bucket '{bucket}'");
            if let Err(r) =
                crate::coordination::atomicity::proven_for_bucket(state, &cfg, &place, &what).await
            {
                return Err(match r.verdict {
                    crate::coordination::CapabilityVerdict::Unknown { .. } => {
                        Stop::FailedTransient(r.message())
                    }
                    _ => Stop::Failed(r.message()),
                });
            }
        }
    }
    let conditional = {
        let cfg = config.read().await.clone();
        super::conversion::rewrites_are_conditional(state, &cfg, &place).await
    };
    if conditional != params.conditional_writes {
        params.conditional_writes = conditional;
        let db = db.lock().await;
        let saved = db
            .jobs()
            .oneoff_set_params(job.id, params.to_json().as_deref())
            .map_err(|e| e.to_string());
        if let Err(e) = &saved {
            warn!("maintenance: job #{} params not saved: {e}", job.id);
        }
        state.write_gate.sync_from(&db);
        params.conditional_writes =
            settle_gate_switch(conditional, saved).map_err(Stop::FailedTransient)?;
    }
    let unconditional = if params.conditional_writes {
        crate::deltaglider::Unconditional::Refused
    } else {
        // ── Drain in-flight writes admitted before the gate armed. ──
        drain_inflight_writes(state, job.id, bucket).await?;
        crate::deltaglider::Unconditional::Allowed
    };
    info!(
        "maintenance: job #{} rewrites '{bucket}' {}",
        job.id,
        if params.conditional_writes {
            "with conditional writes; client writes go on during the run"
        } else {
            "behind the bucket's write gate (no proven conditional writes)"
        }
    );

    // ── The conversion marker of this job's run: a resume extends its
    // deadline (a job without a run never writes a marker). ──
    let marker = super::conversion::begin(&state.engine.load(), bucket, params.run)
        .await
        .map_err(Stop::FailedTransient)?;
    let adoptions = super::conversion::Adoptions::default();

    let mut visitor = Reencrypt {
        config,
        place: PlaceCheck::Live {
            config,
            state,
            recorded: recorded.as_ref(),
        },
        bucket,
        desired: None,
        writes_plaintext: false,
        marker: &marker,
        adoptions: &adoptions,
        unconditional,
    };
    let walked = run_count_then_walk(db, state, holder, job, "rewrite", &mut visitor).await?;
    let mut c = walked.c;
    let mut phase = job.phase.clone();
    if phase == "counting" || phase == "objects" {
        phase = "references".to_string();
        persist(db, job, &phase, &c, None).await;
    }

    // ── Phase: references (deltaspace reference.bin blobs) ──
    if phase == "references" {
        holder.check().await?;
        let place = checked_place(config, state, bucket, recorded.as_ref()).await?;
        let (desired, writes_plaintext) = {
            let cfg = config.read().await;
            let desired = resolve_desired(&cfg, &place)
                .map_err(|e| format!("config changed mid-run: {e}"))?;
            (desired, super::bucket_writes_plaintext(&cfg, &place))
        };
        let engine = state.engine.load().clone();
        // The objects walk read them (one listing of the bucket, not two);
        // a resumed job lists them.
        let deltaspaces: Vec<String> = match walked.references {
            Some(seen) => seen.into_iter().collect(),
            None => engine
                .storage()
                .list_reference_prefixes(bucket, "")
                .await
                .map_err(|e| format!("list references failed: {e}"))?,
        };
        // A busy reference is tried once more after the others; the phase
        // has no cursor (a resume redoes it), so its count lands at the end.
        let mut busy = Vec::new();
        for (round, prefixes) in [deltaspaces, Vec::new()].into_iter().enumerate() {
            let prefixes = if round == 0 {
                prefixes
            } else {
                std::mem::take(&mut busy)
            };
            for prefix in prefixes {
                // A graceful stop waits for the end of the current object only.
                stop_if_shutting_down()?;
                holder.check().await?;
                let key = format!("{prefix}/.dg/reference.bin");
                let adopted = |meta: &crate::types::FileMetadata| {
                    super::conversion::adopted(&marker, writes_plaintext, &key, meta)
                };
                let rewrite = rewrite_reference_if_needed(
                    &engine,
                    (bucket, &prefix),
                    &desired,
                    adopted,
                    unconditional,
                );
                match rewrite.await {
                    Ok(ReferenceRewrite::Kept | ReferenceRewrite::Done { adopted: false }) => {}
                    Ok(ReferenceRewrite::Done { adopted: true }) => {
                        adoptions.add();
                        record_adoption(db, job, &key, "converted").await?;
                    }
                    // A client re-wrote (or a delete reclaimed) the reference
                    // after the job read it: it stays as it is now.
                    Ok(ReferenceRewrite::Changed) => record_changed(db, job, &key).await?,
                    Err(e) => {
                        let refusal = engine.spool_dir().write_refusal();
                        let failed =
                            || Visit::Failed(format!("{}: {e}", super::conversion::REWRITE_FAILED));
                        match rewrite_error_visit(&e, refusal, failed) {
                            Visit::Deferred(why) => return Err(Stop::Deferred(why)),
                            Visit::Busy(_) => busy.push(prefix),
                            Visit::Unanswered(why) => return Err(Stop::FailedTransient(why)),
                            Visit::Failed(reason) => {
                                record_failure(db, job.id, &key, &reason).await?;
                                c.failed += 1;
                            }
                            _ => unreachable!("an error visit is deferred, busy or failed"),
                        }
                    }
                }
                holder.check().await?;
            }
        }
        c.deferred += busy.len() as i64;
        // Final counters (the per-reference failure increments above).
        persist(db, job, "references", &c, None).await;
    }

    // ── Phase: purge-versions (optional; before the close) ──
    let mut notes = Vec::new();
    let mut purge_failed = 0u64;
    if params.purge_plaintext_versions {
        if phase == "references" {
            phase = super::conversion::PURGE_PHASE.to_string();
            persist(db, job, &phase, &c, None).await;
        }
        let row = current_row(db, job).await;
        let unconverted = unconverted(&row.counters);
        if unconverted > 0 {
            notes.push(format!(
                "the noncurrent plaintext versions were not deleted, because {unconverted} \
                 object(s) were not converted: a run that converts every object deletes them"
            ));
        } else {
            checked_place(config, state, bucket, recorded.as_ref()).await?;
            let place = PlaceCheck::Live {
                config,
                state,
                recorded: recorded.as_ref(),
            };
            let (deleted, given_up) =
                purge_plaintext_versions(state, db, holder, job, &Counters::of(&row), place)
                    .await?;
            notes.push(format!("{deleted} noncurrent plaintext version(s) deleted"));
            if given_up > 0 {
                // They are old history, not unconverted objects: the close below still runs.
                purge_failed = given_up;
                notes.push(format!(
                    "{given_up} noncurrent plaintext version(s) were not deleted, because the \
                     backend did not answer in {} tries (the job's failures name them): a run \
                     that purges again deletes them",
                    crate::jobs::MAX_UNFINISHED_TRIES
                ));
            }
        }
    }

    // ── Close the conversion: only when nothing failed, by identity. ──
    checked_place(config, state, bucket, recorded.as_ref()).await?;
    let row = current_row(db, job).await;
    // Every adoption of the job, a resumed run's included (the row counts
    // them; the in-memory count is this process's run only).
    let adopted = row.counters.adopted.max(adoptions.count());
    let closed = super::conversion::finish(
        &state.engine.load(),
        bucket,
        &marker,
        unconverted(&row.counters),
        adopted,
    )
    .await;
    if let super::conversion::Closed::Blocked(why) = &closed {
        // Never a silent success: the run settles with an error.
        record_failure(db, job.id, super::conversion::MARKER_KEY, why).await?;
        let mut c = Counters::of(&row);
        c.failed += 1;
        persist(db, job, &row.phase, &c, None).await;
    }
    if purge_failed > 0 {
        // Counted after the close, which only unconverted objects block.
        let row = current_row(db, job).await;
        let mut c = Counters::of(&row);
        c.failed += purge_failed as i64;
        persist(db, job, &row.phase, &c, None).await;
    }
    if adopted > 0 {
        notes.insert(
            0,
            format!(
                "{adopted} object(s) adopted after the conversion's cutoff: clients could not \
                 read them, the job converted them (the job's failures list names up to {} of them)",
                crate::config_db::job_store::ADOPTED_SAMPLES
            ),
        );
    }
    if row.counters.changed > 0 {
        notes.push(format!(
            "{} object(s) skipped as changed: a client wrote them after the job read them, \
             and they keep the client's version",
            row.counters.changed
        ));
    }
    if !notes.is_empty() {
        // The run summary names the adoptions and the purge (the generic
        // settle that follows leaves a settled row alone).
        let row = current_row(db, job).await;
        let (status, summary) = super::settle_status(&row.counters);
        notes.extend(summary);
        let note = notes.join("; ");
        let db = db.lock().await;
        if let Err(e) = db.jobs().oneoff_finish(job.id, status, Some(&note)) {
            warn!("maintenance: failed to settle job #{}: {}", job.id, e);
        }
    }

    Ok(())
}

/// The purge phase: delete the noncurrent plaintext versions of the
/// bucket's encrypted keys, one backend page at a time (8 requests at once
/// inside a page), the cursor and the count saved after each page. A
/// bucket without versions is a no-op. Returns the versions deleted in
/// this run, a resumed phase included, and the versions that it gave up: a
/// version that the backend does not answer for in 5 tries fails alone.
async fn purge_plaintext_versions(
    state: &Arc<AppState>,
    db: &Arc<Mutex<JobsDb>>,
    holder: Holder<'_>,
    job: &JobRun,
    c: &Counters,
    place: PlaceCheck<'_>,
) -> Result<(u64, u64), Stop> {
    use super::conversion::{PurgeCursor, PURGE_PHASE};
    let engine = state.engine.load().clone();
    let storage = engine.storage();
    // A read error stops the phase (retried): a purge that the job was
    // asked for never ends as "not versioned" by mistake.
    let versioned = storage
        .bucket_versioning(&job.bucket)
        .await
        .map_err(|e| Stop::FailedTransient(format!("the purge could not start: {e}")))?;
    if !versioned {
        return Ok((0, 0));
    }
    let cursor = PurgeCursor::parse(resumable_in(job, PURGE_PHASE).as_deref());
    let mut step = Purge {
        page: |at: Option<String>| {
            let storage = engine.storage();
            let bucket = job.bucket.clone();
            async move {
                storage
                    .purge_plaintext_versions(&bucket, at.as_deref())
                    .await
            }
        },
        deleted: cursor.deleted,
        given_up: cursor.given_up,
        counted: Default::default(),
        save: |cursor: PurgeCursor| async move {
            persist(db, job, PURGE_PHASE, c, Some(&cursor.token())).await;
        },
        db,
        scope: format!("purge:{}", super::walk_scope(job)),
        job_id: job.id,
        bucket: &job.bucket,
        place,
    };
    let name = format!("maintenance: job #{} {PURGE_PHASE}", job.id);
    ObjectWalk {
        control: holder.control,
        resume: cursor.at,
        // The backend's version cursor: no page budget, as before the driver.
        max_pages: u32::MAX,
        ..ObjectWalk::new(&name, OnBudget::Report)
    }
    .run(&mut step)
    .await?;
    crate::jobs::forget_tries(&step.scope);
    Ok((step.deleted, step.given_up))
}

/// The purge as a walk: one backend request lists AND deletes a page of
/// versions, so a page holds no item.
struct Purge<'a, P, S> {
    /// One purge page from a cursor.
    page: P,
    /// Versions deleted so far (a resumed phase included).
    deleted: u64,
    /// The versions given up so far (a resumed phase included).
    given_up: u64,
    /// The tries of each version as this run first counted them: the walk lists a page up to 5
    /// times in one run, and that is one try, so the tries spread over the job's runs.
    counted: std::collections::HashMap<String, u32>,
    /// Saves the cursor.
    save: S,
    db: &'a Arc<Mutex<JobsDb>>,
    /// Names the tries of the versions in [`crate::jobs::count_try`].
    scope: String,
    job_id: i64,
    bucket: &'a str,
    /// Checked before each page: a moved bucket stops the purge first.
    place: PlaceCheck<'a>,
}

impl<P, PF, S, SF> WalkStep for Purge<'_, P, S>
where
    P: Fn(Option<String>) -> PF,
    PF: std::future::Future<
        Output = Result<crate::storage::VersionPurgePage, crate::storage::StorageError>,
    >,
    S: Fn(super::conversion::PurgeCursor) -> SF,
    SF: std::future::Future<Output = ()>,
{
    type Item = ();
    type Done = ();

    async fn begin_page(&mut self) -> Result<(), Stop> {
        match self.place {
            PlaceCheck::Live {
                config,
                state,
                recorded,
            } => checked_place(config, state, self.bucket, recorded)
                .await
                .map(drop),
            #[cfg(test)]
            PlaceCheck::Fixed => Ok(()),
        }
    }

    async fn list(&mut self, token: Option<&str>) -> Result<Page<()>, ListError> {
        let page = (self.page)(token.map(str::to_string))
            .await
            .map_err(|e| ListError {
                failure: crate::job_loop::ListFailure::of_storage(&e),
                message: format!("the purge of noncurrent plaintext versions failed: {e}"),
            })?;
        self.deleted += page.deleted;
        if page.deleted > 0 {
            super::conversion::audit(
                "encryption_conversion_versions_purged",
                "system",
                &format!(
                    "job:{}: {} noncurrent plaintext version(s) deleted",
                    self.job_id, page.deleted
                ),
                self.bucket,
            );
        }
        // A version that the backend did not answer for stays: the page is listed again (what it
        // deleted is gone then), and after 5 tries that version fails alone.
        let mut open = None;
        let mut given = Vec::new();
        for u in &page.unanswered {
            let id = format!("{}\0{}", u.key, u.version);
            let text = format!(
                "version '{}' of '{}' was not deleted: {}",
                u.version, u.key, u.code
            );
            let tries = *self
                .counted
                .entry(id.clone())
                .or_insert_with(|| crate::jobs::count_try(&self.scope, &id));
            if tries < crate::jobs::MAX_UNFINISHED_TRIES {
                open.get_or_insert(text);
                continue;
            }
            let why = format!(
                "{text} (the backend did not answer in {} tries)",
                crate::jobs::MAX_UNFINISHED_TRIES
            );
            // A refused record (a shutdown) leaves the version open: it is not counted or audited.
            if record_failure(self.db, self.job_id, &u.key, &why)
                .await
                .is_err()
            {
                open.get_or_insert(text);
                continue;
            }
            given.push(why);
        }
        if let Some(message) = open {
            // What this page deleted counts although the page is listed again.
            (self.save)(super::conversion::PurgeCursor {
                at: token.map(str::to_string),
                deleted: self.deleted,
                given_up: self.given_up,
            })
            .await;
            return Err(ListError {
                failure: crate::job_loop::ListFailure::Transient,
                message,
            });
        }
        // The page passes: its given-up versions count once, here.
        self.given_up += given.len() as u64;
        for why in given {
            super::conversion::audit(
                "encryption_conversion_version_not_purged",
                "system",
                &format!("job:{}: {why}", self.job_id),
                self.bucket,
            );
        }
        Ok(Page {
            items: Vec::new(),
            is_truncated: page.next.is_some(),
            next_token: page.next,
        })
    }

    /// The cursor of each next page; none at the end (the phase that
    /// follows saves its own).
    async fn save(&mut self, token: Option<&str>) -> Result<(), Stop> {
        if let Some(at) = token {
            (self.save)(super::conversion::PurgeCursor {
                at: Some(at.to_string()),
                deleted: self.deleted,
                given_up: self.given_up,
            })
            .await;
        }
        Ok(())
    }

    async fn object(&self, _item: &()) {}

    fn unfinished(_: &Self::Done) -> Option<String> {
        None
    }

    async fn settle(&mut self, _item: &(), _done: ()) -> Result<(), Stop> {
        Ok(())
    }
}

/// How a re-encrypt page finds the place of its bucket.
#[derive(Clone, Copy)]
enum PlaceCheck<'a> {
    /// [`checked_place`] against the backend the job was queued with.
    Live {
        config: &'a SharedConfig,
        state: &'a AppState,
        recorded: Option<&'a super::conversion::RecordedPlace>,
    },
    /// Unit tests of a visit: the config's only backend.
    #[cfg(test)]
    Fixed,
}

/// The reencrypt per-object step: rewrite an object whose at-rest state
/// does not match the backend's current mode.
struct Reencrypt<'a> {
    config: &'a SharedConfig,
    place: PlaceCheck<'a>,
    bucket: &'a str,
    desired: Option<DesiredEncryption>,
    /// The bucket writes plaintext (its rule serves plaintext): its
    /// unsealed objects are never adopted.
    writes_plaintext: bool,
    /// The bucket's conversion marker for this run.
    marker: &'a super::conversion::JobMarker,
    adoptions: &'a super::conversion::Adoptions,
    /// Whether a rewrite may be unconditional on a backend that answers
    /// 501 to a condition: only behind the bucket's write gate.
    unconditional: crate::deltaglider::Unconditional,
}

impl ObjectVisitor for Reencrypt<'_> {
    const CONCURRENCY: usize = REENCRYPT_CONCURRENCY;
    const WRITES_BYTES: bool = true;

    async fn begin_page(&mut self) -> Result<(), Stop> {
        // Re-resolve the desired state every page: a config apply mid-run
        // swaps the engine; the job must follow (or abort if the mode
        // became unsupported).
        let place = match self.place {
            PlaceCheck::Live {
                config,
                state,
                recorded,
            } => checked_place(config, state, self.bucket, recorded).await?,
            #[cfg(test)]
            PlaceCheck::Fixed => {
                crate::config::BucketPlace::fixed(&*self.config.read().await, self.bucket)
                    .expect("a test bucket on the only backend")
            }
        };
        let cfg = self.config.read().await;
        self.desired = Some(
            resolve_desired(&cfg, &place).map_err(|e| format!("config changed mid-run: {e}"))?,
        );
        self.writes_plaintext = super::bucket_writes_plaintext(&cfg, &place);
        Ok(())
    }

    async fn visit(
        &self,
        engine: &Arc<crate::deltaglider::DynEngine>,
        key: &str,
        listed: Option<crate::storage::ObjectVariant>,
    ) -> Visit {
        let desired = self.desired.as_ref().expect("begin_page runs first");
        let failed = |e: &dyn std::fmt::Display| {
            Visit::Failed(format!("{}: {e}", super::conversion::REWRITE_FAILED))
        };
        let unread = |e: &crate::deltaglider::EngineError| {
            Visit::of_engine_error(
                e,
                &format!(
                    "{}: could not read object metadata",
                    super::conversion::REWRITE_FAILED
                ),
            )
        };
        // A key that is gone since the listing: a client deleted it (or
        // replaced it in a way the listing did not see). Nothing to do.
        let (meta, forms) = match engine.head_listed(self.bucket, key, listed).await {
            Ok(read) => read,
            Err(crate::deltaglider::EngineError::NotFound(_)) => return Visit::Changed,
            Err(e) => return unread(&e),
        };
        // The newest stored form (the object), and the other one when a
        // crash between a write and its other-form DELETE left both: each
        // is rewritten in place, so no plaintext form stays behind.
        let newest = form_of(&meta);
        let mut targets = vec![(newest, meta)];
        let other = match newest {
            ObjectVariant::Delta => ObjectVariant::Passthrough,
            ObjectVariant::Passthrough => ObjectVariant::Delta,
        };
        if forms.has_form(other) {
            match engine.stored_form(self.bucket, key, other).await {
                Ok(Some(m)) => targets.push((other, m)),
                Ok(None) => {}
                Err(e) => return unread(&e),
            }
        }
        let mut bytes = 0i64;
        let mut wrote = false;
        let mut changed = false;
        for (i, (form, read)) in targets.iter().enumerate() {
            if !needs_rewrite(&read.user_metadata, desired) {
                continue;
            }
            let hold =
                super::gate::Admitted::job_hold(&[(self.bucket, super::gate::WriteKind::Store)]);
            let rewrite = engine.rewrite_object_if_unchanged(
                &hold,
                self.bucket,
                key,
                *form,
                read,
                self.unconditional,
            );
            match rewrite.await {
                // The count and the bytes are the object's (the newest form).
                Ok(Rewritten::Done { bytes: b }) if i == 0 => {
                    wrote = true;
                    bytes = b as i64;
                }
                Ok(Rewritten::Done { .. }) => {}
                // The object is a client's newer write now, sealed by the
                // proxy that took it: it stays as the client wrote it.
                Ok(Rewritten::Changed) if i == 0 => changed = true,
                // A stale other form that a client write replaced.
                Ok(Rewritten::Changed) => {}
                Err(e) => {
                    let refusal = engine.spool_dir().write_refusal();
                    return rewrite_error_visit(&e, refusal, || failed(&e));
                }
            }
        }
        if changed {
            return Visit::Changed;
        }
        if !wrote {
            return Visit::Skipped;
        }
        // Judged on this read (the backend's metadata, never a cache).
        if super::conversion::adopted(self.marker, self.writes_plaintext, key, &targets[0].1) {
            self.adoptions.add();
            return Visit::Adopted { bytes };
        }
        if super::opened_at_previous_location(&targets[0].1.user_metadata) {
            return Visit::Relocated { bytes };
        }
        Visit::Done { bytes }
    }
}

/// The stored form whose metadata `meta` is.
fn form_of(meta: &crate::types::FileMetadata) -> ObjectVariant {
    match meta.storage_info {
        crate::types::StorageInfo::Delta { .. } => ObjectVariant::Delta,
        _ => ObjectVariant::Passthrough,
    }
}

/// What one object of an `objects` phase ended in.
pub(crate) enum Visit {
    Done {
        bytes: i64,
    },
    /// Converted, although clients could not read it (stored after the
    /// conversion's cutoff): counted as done, and listed in the failure
    /// ring as information.
    Adopted {
        bytes: i64,
    },
    /// Rewritten: its seal opened at a previous location, and it is sealed
    /// for the current one now. Counted as done and as `relocated`.
    Relocated {
        bytes: i64,
    },
    Skipped,
    /// Not rewritten: a client wrote (or deleted) the object after the job
    /// read it, and it stays as the client left it. Counted as skipped and
    /// as changed (`skipped_changed`); never a failure.
    Changed,
    /// Recorded in the failure ring and counted; the phase goes on.
    Failed(String),
    /// Not rewritten: the object needs a spool file and the spool disk is at
    /// level high or critical. No failure: the job waits and does the object
    /// again (a rewrite is idempotent).
    Deferred(String),
    /// Not rewritten: the spool or memory budget stayed busy. The object
    /// is counted as deferred and tried once more at the end of the walk;
    /// the job goes on.
    Busy(String),
    /// The backend could not answer now: no failure of the object, never settled
    /// ([`crate::jobs::WalkStep::unfinished`]).
    Unanswered(String),
}

impl Visit {
    /// The visit that ends in `error`: unanswered leaves the object unsettled, any other is its failure.
    pub(crate) fn of_engine_error(error: &crate::deltaglider::EngineError, what: &str) -> Self {
        Self::of_class(
            crate::transfer::CopyClass::of_engine(error),
            format!("{what}: {error}"),
        )
    }

    /// [`Visit::of_engine_error`] for a storage error.
    pub(crate) fn of_storage_error(error: &crate::storage::StorageError, what: &str) -> Self {
        Self::of_class(
            crate::transfer::CopyClass::of_storage(error),
            format!("{what}: {error}"),
        )
    }

    fn of_class(class: crate::transfer::CopyClass, text: String) -> Self {
        if class.backend_unanswered() {
            Self::Unanswered(text)
        } else {
            Self::Failed(text)
        }
    }
}

/// Pure: what a failed rewrite means for the visit. A retryable refusal of
/// the spool disk gate (`disk_refusal`: the gate says no NOW) defers the job;
/// any other error is the object's failure.
pub(crate) fn rewrite_error_visit(
    error: &crate::deltaglider::EngineError,
    disk_refusal: Option<String>,
    failed: impl FnOnce() -> Visit,
) -> Visit {
    match (error, disk_refusal) {
        (crate::deltaglider::EngineError::Overloaded(_), Some(why)) => Visit::Deferred(why),
        (crate::deltaglider::EngineError::Overloaded(m), None) => Visit::Busy(m.to_string()),
        _ if crate::transfer::CopyClass::of_engine(error).backend_unanswered() => {
            Visit::Unanswered(format!("{}: {error}", super::conversion::REWRITE_FAILED))
        }
        _ => failed(),
    }
}

/// The per-object work of a count-then-walk job kind (reencrypt,
/// backfill-metadata). [`run_count_then_walk`] owns the rest.
pub(crate) trait ObjectVisitor {
    /// Objects of a page in flight at once.
    const CONCURRENCY: usize = PAGE_CONCURRENCY;
    /// Also write the missing listing facts of each page's deltas
    /// ([`list_job_keys_healing_facts`]).
    const HEALS_LISTING_FACTS: bool = false;
    /// Does a visit STORE bytes into the bucket (a re-encrypt rewrite)? Then
    /// the walk defers while the disk it writes to is at level critical
    /// ([`crate::maintenance::probes::backend_store_refusal`]). A backfill stamps
    /// metadata in place and writes no object bytes: `false`.
    const WRITES_BYTES: bool = false;
    /// Runs before each listing page.
    async fn begin_page(&mut self) -> Result<(), Stop> {
        Ok(())
    }
    /// One user object, and the one stored form of it that the page's
    /// listing proved (`None`: not proved). The visitor reads the object
    /// ([`read_listed`], or a read that its write reuses). Up to
    /// [`ObjectVisitor::CONCURRENCY`] objects run at once.
    async fn visit(
        &self,
        engine: &Arc<crate::deltaglider::DynEngine>,
        key: &str,
        listed: Option<crate::storage::ObjectVariant>,
    ) -> Visit;
}

/// One HEAD of the stored form of `key` that the listing proved (the write
/// gate freezes the bucket), not one per form; both forms when `listed` is
/// `None`. Its error is the object's failed visit.
pub(crate) async fn read_listed(
    engine: &crate::deltaglider::DynEngine,
    bucket: &str,
    key: &str,
    listed: Option<crate::storage::ObjectVariant>,
) -> Result<(crate::types::FileMetadata, crate::deltaglider::StoredForms), Visit> {
    engine
        .head_listed(bucket, key, listed)
        .await
        .map_err(|e| Visit::of_engine_error(&e, "could not read object metadata"))
}

/// A job's counters, as its row stores them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Counters {
    pub total: Option<i64>,
    pub done: i64,
    pub skipped: i64,
    pub failed: i64,
    pub bytes: i64,
    /// Items left for a later run: their budget stayed busy.
    pub deferred: i64,
    /// While a walk runs: the counts that its saved cursor covers.
    at_cursor: Option<CursorTally>,
    /// Done and skipped outcomes that a resumed page meets again: they add nothing.
    redo: i64,
}

impl Counters {
    fn tally(&self) -> CursorTally {
        CursorTally {
            processed: self.done,
            skipped: self.skipped,
            failed: self.failed,
            bytes: self.bytes,
            deferred: self.deferred,
        }
    }

    fn restore(&mut self, t: CursorTally) {
        self.done = t.processed;
        self.skipped = t.skipped;
        self.failed = t.failed;
        self.bytes = t.bytes;
        self.deferred = t.deferred;
    }

    /// A walk starts or resumes. It redoes the page at its cursor: the done and skipped counts that
    /// the stopped run saved for that page stay, and the same number of outcomes of the redo add nothing.
    pub(crate) fn begin_walk(&mut self) {
        self.redo = 0;
        let Some(t) = self.at_cursor else {
            self.at_cursor = Some(self.tally());
            return;
        };
        self.redo = (self.done - t.processed).max(0) + (self.skipped - t.skipped).max(0);
        self.failed = t.failed;
        self.deferred = t.deferred;
    }

    /// The walk saved `token` as its cursor: the counts so far are covered.
    /// `None`: the walk is complete.
    pub(crate) fn pass_cursor(&mut self, token: Option<&str>) {
        self.redo = 0;
        self.at_cursor = token.map(|_| self.tally());
    }

    /// One object done, with its bytes. `redone`: a redo meets an object that it did before as done
    /// again (a migrate copies the page again), so it adds nothing while `redo` lasts.
    pub(crate) fn count_done(&mut self, bytes: i64, redone: bool) {
        if redone && self.redo > 0 {
            self.redo -= 1;
        } else {
            self.done += 1;
            self.bytes += bytes;
        }
    }

    /// One object skipped (not counted again when a redo meets it).
    pub(crate) fn count_skipped(&mut self) {
        if self.redo > 0 {
            self.redo -= 1;
        } else {
            self.skipped += 1;
        }
    }

    /// The walk starts again at page 0: every object counts anew.
    pub(crate) fn restart_walk(&mut self) {
        self.redo = 0;
        self.restore(CursorTally::default());
        self.at_cursor = Some(CursorTally::default());
    }

    /// The run counters this save writes.
    pub(crate) fn run_counters(&self) -> crate::config_db::job_store::RunCounters {
        crate::config_db::job_store::RunCounters {
            total: self.total,
            processed: self.done,
            skipped: self.skipped,
            failed: self.failed,
            bytes: self.bytes,
            deferred: self.deferred,
            at_cursor: self.at_cursor,
            ..Default::default()
        }
    }

    /// The counters the row holds now.
    pub(crate) fn of(job: &JobRun) -> Self {
        Self {
            total: job.counters.total,
            done: job.counters.processed,
            skipped: job.counters.skipped,
            failed: job.counters.failed,
            bytes: job.counters.bytes,
            deferred: job.counters.deferred,
            at_cursor: job.counters.at_cursor,
            redo: 0,
        }
    }
}

/// What [`run_count_then_walk`] ends with.
pub(crate) struct Walked {
    /// The counters at the end of `objects` (the row's, for a job
    /// persisted in a later phase).
    pub c: Counters,
    /// The deltaspaces whose reference.bin the walk read, when it read
    /// every page from the first one and each page reported them; `None`:
    /// list them.
    pub references: Option<std::collections::BTreeSet<String>>,
}

/// The `objects` phase that the reencrypt and backfill kinds share, on
/// the walk driver: per-object failures recorded and skipped over. One
/// listing of the bucket: the total comes from the bucket's usage counter
/// when a full scan stamped it ([`trusted_object_count`]), else it stays
/// unknown (the bar is indeterminate) until the walk ends; the walk ends
/// with the exact total, and it collects the deltaspaces whose
/// reference.bin it read. A job persisted in a later phase gets its row's
/// counters back untouched. `what` names the job in the page-budget error.
pub(crate) async fn run_count_then_walk<V: ObjectVisitor>(
    db: &Arc<Mutex<JobsDb>>,
    state: &Arc<AppState>,
    holder: Holder<'_>,
    job: &JobRun,
    what: &str,
    visitor: &mut V,
) -> Result<Walked, Stop> {
    let mut phase = job.phase.clone();
    let mut c = Counters::of(job);

    // ── Phase: counting ── (the initial phase of a job; a job that a
    // previous release persisted mid-count drops its partial count)
    if phase == "counting" {
        c = Counters {
            total: trusted_object_count(state, &job.bucket),
            ..Counters::default()
        };
        phase = "objects".to_string();
        persist(db, job, &phase, &c, None).await;
    }

    // ── Phase: objects ──
    if phase != "objects" {
        return Ok(Walked {
            c,
            references: None,
        });
    }
    let budget = format!(
        "{what} stopped at the page budget with more pages pending — bucket \
         too large for one pass; job left resumable in phase 'objects' \
         (cursor persisted)"
    );
    // Resume only when the job was persisted IN this phase (a fresh
    // transition from counting starts at page 0).
    let resume = resumable_in(job, "objects");
    // No trusted total: count the bucket next to the walk.
    let count = c.total.is_none().then(|| {
        BackgroundCount::spawn(
            state.engine.load().clone(),
            job.bucket.clone(),
            super::live::JobKey::of(job),
        )
    });
    c.begin_walk();
    let mut step = ObjectsStep {
        db,
        state,
        job,
        visitor,
        engine: None,
        forms: Default::default(),
        // A resumed walk misses the pages before its cursor.
        references: resume.is_none().then(Default::default),
        // A resume keeps the deferred count of the pages before its cursor:
        // those objects wait for the next run, which walks them again.
        c,
        count,
        busy: Vec::new(),
    };
    let name = format!("maintenance: job #{} objects", job.id);
    crate::jobs::ObjectWalk {
        concurrency: V::CONCURRENCY,
        tries: Some(super::walk_scope(job)),
        ..phase_walk(&holder, &name, resume, &budget)
    }
    .run(&mut step)
    .await?;
    step.retry_busy().await?;
    let mut c = step.c;
    // Every listed object ended done, skipped, failed or deferred: the exact total.
    c.total = Some(c.done + c.skipped + c.failed + c.deferred);
    persist(db, job, "objects", &c, None).await;
    Ok(Walked {
        c,
        references: step.references,
    })
}

/// The objects that a re-encrypt run did not convert: a failed or a deferred
/// one keeps the conversion open and the plaintext versions in place.
pub(crate) fn unconverted(c: &crate::config_db::job_store::RunCounters) -> i64 {
    c.failed + c.deferred
}

/// The object count of `bucket` from the usage counter, when a full scan
/// stamped its row (the quota gate's trust rule): the job's progress
/// total without a counting listing. `None`: unknown until the walk ends.
pub(crate) fn trusted_object_count(state: &AppState, bucket: &str) -> Option<i64> {
    let row = state.census.as_ref()?.read(bucket).ok().flatten()?;
    row.last_scan_at?;
    i64::try_from(row.object_count).ok()
}

/// The saved cursor of a job persisted IN `phase` (else a fresh start).
pub(crate) fn resumable_in(job: &JobRun, phase: &str) -> Option<String> {
    if job.phase == phase {
        job.cursor.clone()
    } else {
        None
    }
}

/// The `objects` phase: HEAD each object, hand it to the visitor.
struct ObjectsStep<'a, V> {
    db: &'a Arc<Mutex<JobsDb>>,
    state: &'a Arc<AppState>,
    job: &'a JobRun,
    visitor: &'a mut V,
    /// The page's engine (one per page: an apply mid-page swaps it).
    engine: Option<Arc<crate::deltaglider::DynEngine>>,
    /// The stored forms that the page's listing proved.
    forms: crate::deltaglider::ListedPageForms,
    /// The deltaspaces whose reference.bin the pages read so far; `None`
    /// once the walk cannot vouch for all of them ([`Walked::references`]).
    references: Option<std::collections::BTreeSet<String>>,
    c: Counters,
    /// The bucket's object count, made next to the walk (`None`: the total
    /// was known at the start).
    count: Option<BackgroundCount>,
    /// The objects of this process's walk that met a busy budget, tried
    /// again after the walk.
    busy: Vec<String>,
}

impl<V: ObjectVisitor> ObjectsStep<'_, V> {
    /// The audit row and the row count of an adopted object (a redo does not find it again).
    async fn keep_adoption(&self, key: &str) -> Result<(), Stop> {
        record_adoption(self.db, self.job, key, "converted").await
    }

    async fn keep_relocation(&self) {
        if let Err(e) = self
            .db
            .lock()
            .await
            .jobs()
            .oneoff_count_relocated(self.job.id)
        {
            warn!(
                "maintenance: relocated count failed for job #{}: {e}",
                self.job.id
            );
        }
    }

    /// Save the counters with `token`, the total from the count once known.
    async fn save_at(&mut self, token: Option<&str>) {
        if self.c.total.is_none() {
            self.c.total = self.count.as_ref().and_then(BackgroundCount::get);
        }
        persist(self.db, self.job, "objects", &self.c, token).await;
    }

    /// After the walk: each busy object once more. One that is still busy
    /// stays deferred for a later run.
    async fn retry_busy(&mut self) -> Result<(), Stop> {
        let keys = std::mem::take(&mut self.busy);
        if keys.is_empty() {
            return Ok(());
        }
        self.c.deferred -= keys.len() as i64;
        self.engine = Some(self.state.engine.load().clone());
        self.visitor.begin_page().await?;
        for key in keys {
            stop_if_shutting_down()?;
            let visit = self.object(&key).await;
            if let Visit::Busy(_) = visit {
                self.c.deferred += 1;
                continue;
            }
            self.settle(&key, visit).await?;
        }
        Ok(())
    }
}

impl<V: ObjectVisitor> WalkStep for ObjectsStep<'_, V> {
    type Item = String;
    type Done = Visit;

    fn refused(&self) -> Option<String> {
        if !V::WRITES_BYTES {
            return None;
        }
        // The disk of the backend only: the objects that need a spool file
        // meet the spool gate in their own rewrite ([`Visit::Deferred`]).
        super::probes::backend_store_refusal(self.state, &self.job.bucket)
    }

    fn stops(done: &Visit) -> bool {
        matches!(done, Visit::Deferred(_))
    }

    fn unfinished(done: &Visit) -> Option<String> {
        match done {
            Visit::Unanswered(why) => Some(why.clone()),
            _ => None,
        }
    }

    fn tries_id(&self, key: &String) -> Option<String> {
        Some(key.clone())
    }

    fn give_up(done: Visit, why: &str) -> Result<Visit, Visit> {
        match done {
            Visit::Unanswered(_) => Ok(Visit::Failed(format!(
                "{why} (the backend did not answer in {} tries)",
                crate::jobs::MAX_UNFINISHED_TRIES
            ))),
            other => Err(other),
        }
    }

    async fn settle_aside(&mut self, key: &String, done: Visit) -> Result<(), Stop> {
        // The redo meets these objects as skipped: they count now, and the redo adds nothing.
        match done {
            Visit::Adopted { bytes } => {
                self.c.count_done(bytes, false);
                self.keep_adoption(key).await
            }
            Visit::Relocated { bytes } => {
                self.c.count_done(bytes, false);
                self.keep_relocation().await;
                Ok(())
            }
            Visit::Done { bytes } => {
                self.c.count_done(bytes, false);
                Ok(())
            }
            Visit::Skipped => {
                self.c.count_skipped();
                Ok(())
            }
            _ => Ok(()),
        }
    }

    async fn begin_page(&mut self) -> Result<(), Stop> {
        self.visitor.begin_page().await?;
        self.engine = Some(self.state.engine.load().clone());
        Ok(())
    }

    async fn list(&mut self, token: Option<&str>) -> Result<KeyPage, ListError> {
        let engine = self.engine.as_ref().expect("begin_page runs first");
        let (page, forms, references) = if V::HEALS_LISTING_FACTS {
            list_job_keys_healing_facts(engine, &self.job.bucket, token, "object list failed")
                .await?
        } else {
            list_job_keys(engine, &self.job.bucket, token, "object list failed").await?
        };
        self.forms = forms;
        match (self.references.as_mut(), references) {
            (Some(seen), Some(page_refs)) => seen.extend(page_refs),
            // A page that does not report them: list them at the end.
            (_, None) => self.references = None,
            (None, Some(_)) => {}
        }
        Ok(page)
    }

    /// The walk starts again at page 0: it reads every reference again.
    async fn restart(&mut self) -> Result<(), Stop> {
        self.references = Some(Default::default());
        // Page 0 again: every object is met again, and counts anew.
        self.c.restart_walk();
        self.busy.clear();
        self.save_at(None).await;
        Ok(())
    }

    // A restart re-scans from page 0: the visitor skips objects already
    // done, so the re-scan is idempotent. Counters are NOT reset:
    // re-encountered objects tally as `skipped` again — display drift only,
    // never a second rewrite.

    async fn save(&mut self, token: Option<&str>) -> Result<(), Stop> {
        self.c.pass_cursor(token);
        self.save_at(token).await;
        Ok(())
    }

    /// Mid-page: the counters so far, with the cursor of the page in
    /// progress (a resume redoes the page; done objects then skip).
    async fn mid_page(&mut self, page_token: Option<&str>) -> Result<(), Stop> {
        self.save_at(page_token).await;
        Ok(())
    }

    async fn object(&self, key: &String) -> Visit {
        let engine = self.engine.as_ref().expect("begin_page runs first");
        self.visitor.visit(engine, key, self.forms.of(key)).await
    }

    async fn settle(&mut self, key: &String, visit: Visit) -> Result<(), Stop> {
        match visit {
            Visit::Done { bytes } => self.c.count_done(bytes, false),
            Visit::Adopted { bytes } => {
                self.c.count_done(bytes, false);
                self.keep_adoption(key).await?;
            }
            Visit::Relocated { bytes } => {
                self.c.count_done(bytes, false);
                self.keep_relocation().await;
            }
            Visit::Skipped => self.c.count_skipped(),
            Visit::Changed => {
                self.c.count_skipped();
                record_changed(self.db, self.job, key).await?;
            }
            Visit::Failed(reason) => {
                record_failure(self.db, self.job.id, key, &reason).await?;
                self.c.failed += 1;
            }
            // The job waits for the spool disk: the objects before this one
            // are settled, the page is not saved, the job does this one again.
            Visit::Deferred(why) => return Err(Stop::Deferred(why)),
            Visit::Unanswered(why) => return Err(Stop::FailedTransient(why)),
            Visit::Busy(why) => {
                tracing::debug!("maintenance: job #{} defers {key}: {why}", self.job.id);
                self.c.deferred += 1;
                self.busy.push(key.clone());
            }
        }
        Ok(())
    }
}

/// Re-store a deltaspace's reference blob through the (encrypting)
/// storage wrapper when its at-rest state doesn't match. The reference's
/// PLAINTEXT bytes are unchanged, so the engine's in-memory
/// ReferenceCache (keyed by content) stays valid. The check and the
/// rewrite run under the deltaspace's prefix lock AND the cross-instance
/// reference lock (taken by the engine after its read), like every reference write,
/// and the write is conditional on the version that the job read
/// ([`crate::deltaglider::DynEngine::rewrite_reference_if_unchanged`]).
async fn rewrite_reference_if_needed(
    engine: &crate::deltaglider::DynEngine,
    (bucket, prefix): (&str, &str),
    desired: &DesiredEncryption,
    adopted: impl Fn(&crate::types::FileMetadata) -> bool,
    unconditional: crate::deltaglider::Unconditional,
) -> Result<ReferenceRewrite, crate::deltaglider::EngineError> {
    let hold = super::gate::Admitted::job_hold(&[(bucket, super::gate::WriteKind::Store)]);
    let res = engine
        .rewrite_reference_if_unchanged(
            &hold,
            bucket,
            prefix,
            |meta| needs_rewrite(&meta.user_metadata, desired),
            unconditional,
        )
        .await;
    match res? {
        None => Ok(ReferenceRewrite::Kept),
        Some((Rewritten::Changed, _)) => Ok(ReferenceRewrite::Changed),
        Some((Rewritten::Done { .. }, read)) => Ok(ReferenceRewrite::Done {
            adopted: adopted(&read),
        }),
    }
}

/// What the references phase did with one reference.bin.
enum ReferenceRewrite {
    /// None there, or it is in the desired state already.
    Kept,
    /// Rewritten; `adopted`: the job's read of it was adopted (a client
    /// could not read it: it is reported like an object).
    Done { adopted: bool },
    /// A client re-wrote or reclaimed it after the job read it.
    Changed,
}

/// Count one object (or reference) `key` that the job did not rewrite
/// because a client wrote it after the job read it.
pub(crate) async fn record_changed(
    db: &Arc<Mutex<JobsDb>>,
    job: &JobRun,
    key: &str,
) -> Result<(), Stop> {
    stop_if_shutting_down()?;
    if let Err(e) = db.lock().await.jobs().oneoff_count_changed(job.id) {
        warn!("maintenance: changed count failed for job #{}: {e}", job.id);
    }
    tracing::debug!(
        "maintenance: job #{} left {}/{key} as a client wrote it after the job read it",
        job.id,
        job.bucket
    );
    Ok(())
}

/// Wait for the gated bucket's in-flight writes to reach zero: the S3
/// writes admitted before the gate armed, and the writes that run on
/// without a request (background writers: replication copies and mirror
/// deletes, lifecycle acts, `admit_all`; the store of a long
/// CompleteMultipartUpload, `begin_body_write`). The
/// wait is bounded by the server's request timeout. A request that is
/// still open cannot outlive it, so a drain that times out on request
/// writes alone fails the job. The writes that run on without a request
/// have no request deadline (a replication copy is bounded by its object
/// timeout, 30 min by default): a drain that times out while one is in
/// flight DEFERS the job (`Stop::Deferred`: the row goes back to
/// `queued`, the gate stays armed, the drain runs again later) and warns
/// once, naming the job, the bucket and the writes in flight.
pub(crate) async fn drain_inflight_writes(
    state: &Arc<AppState>,
    job_id: i64,
    bucket: &str,
) -> Result<(), Stop> {
    let ceiling = std::time::Duration::from_secs(state.engine.load().tuning().request_timeout_secs);
    let drained = drain_inflight_writes_within(&state.write_gate, bucket, ceiling).await;
    if let Err(Stop::Deferred(why)) = &drained {
        warn!("maintenance: job #{job_id} deferred: {why}; it retries once they end");
    }
    drained
}

/// [`drain_inflight_writes`] with its ceiling.
pub(crate) async fn drain_inflight_writes_within(
    gate: &crate::maintenance::gate::WriteGate,
    bucket: &str,
    ceiling: std::time::Duration,
) -> Result<(), Stop> {
    let deadline = std::time::Instant::now() + ceiling;
    while gate.inflight_writes(bucket) > 0 {
        if std::time::Instant::now() > deadline {
            // Sample three times, 20 ms apart. A write that ends between
            // the reads, or a background admission that the gate refuses a
            // moment after it counted, shows up in one sample only: a
            // drained sample (total 0) ends the wait, and background
            // writes in ANY sample defer the job. Only request writes in
            // every sample fail it (no open request outlives the request
            // timeout).
            let mut stop = None;
            for sample in 0..3 {
                let total = gate.inflight_writes(bucket);
                let background = gate.inflight_background_writes(bucket);
                match drain_timeout_stop(bucket, ceiling, total, background) {
                    None => return Ok(()),
                    Some(Stop::Deferred(why)) => stop = Some(Stop::Deferred(why)),
                    Some(other) => stop = stop.or(Some(other)),
                }
                if sample < 2 {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            }
            return Err(stop.expect("three samples"));
        }
        tokio::time::sleep(std::time::Duration::from_millis(DRAIN_POLL_MS)).await;
    }
    Ok(())
}

/// Pure: how a drain that timed out stops its job, from the in-flight
/// counts read after the deadline (one sample; the drain takes three). Nothing
/// in flight on the re-read: no stop (`None`). Background
/// or body writes in flight: deferred (they end on their own, the job
/// retries later). Request writes only: failed (no open request outlives
/// the request timeout).
pub(crate) fn drain_timeout_stop(
    bucket: &str,
    ceiling: std::time::Duration,
    total_inflight: i64,
    background_inflight: i64,
) -> Option<Stop> {
    if total_inflight <= 0 {
        None
    } else if background_inflight > 0 {
        Some(Stop::Deferred(format!(
            "{background_inflight} background write(s) to '{bucket}' (replication, lifecycle, \
             a long CompleteMultipartUpload) still in flight after {}s",
            ceiling.as_secs()
        )))
    } else {
        Some(Stop::Failed(format!(
            "in-flight writes to '{bucket}' did not drain within {}s",
            ceiling.as_secs()
        )))
    }
}

/// What the worker does with a finished phase run.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AfterRun {
    /// Settle the row (completed / failed / cancelled).
    Settle,
    /// The lease lapsed or moved: leave the row to whoever holds it now.
    LeaveToLeaseHolder,
    /// Shutdown: never settle, never unwind; hand the row back to resume.
    ReleaseForResume,
    /// A backend of the job is gated, or a transient failure stopped it
    /// with retries left: hand the row back, claimable later.
    Defer,
}

/// The decision for [`AfterRun`]. Any error while the process shuts down
/// counts as the shutdown: the runtime teardown makes healthy work fail
/// (a refused `spawn_blocking`), and settling on it leaves a half-done
/// bucket marked finished. An operator cancel stays a cancel.
pub(crate) fn after_run(
    outcome: &Result<(), Stop>,
    shutting_down: bool,
    retry_transient: bool,
) -> AfterRun {
    match outcome {
        Ok(()) => AfterRun::Settle,
        Err(Stop::LeaseLost) => AfterRun::LeaveToLeaseHolder,
        Err(Stop::ShuttingDown) => AfterRun::ReleaseForResume,
        Err(Stop::Cancelled) => AfterRun::Settle,
        // A one-off has no pause; a pause would hand the row back like a defer.
        Err(Stop::Deferred(_) | Stop::Paused | Stop::RuleChanged) => AfterRun::Defer,
        Err(Stop::Failed(_) | Stop::FailedTransient(_)) if shutting_down => {
            AfterRun::ReleaseForResume
        }
        Err(Stop::FailedTransient(_)) if retry_transient => AfterRun::Defer,
        Err(Stop::Failed(_) | Stop::FailedTransient(_)) => AfterRun::Settle,
    }
}

/// Save the job's progress. The migrate phases save through
/// [`persist_flushed`] instead, which takes the proof that their deferred
/// copies are durable; a delete is durable per key.
pub(crate) async fn persist(
    db: &Arc<Mutex<JobsDb>>,
    job: &JobRun,
    phase: &str,
    c: &Counters,
    token: Option<&str>,
) {
    let db = db.lock().await;
    if let Err(e) = db
        .jobs()
        .oneoff_update_progress(job.id, phase, &c.run_counters(), token)
    {
        warn!(
            "maintenance: progress persist failed for job #{}: {}",
            job.id, e
        );
    }
}

/// Proof that the job's row is durable at the phase that the holder of the
/// proof is about to run. Only a successful [`persist_flushed`] makes one,
/// or [`Durable::of_stored_row`] for a row that was read back from the
/// database (what a restart reads is, by definition, what is stored). The
/// flip of a migrate and its source cleanup take one: a save that failed
/// leaves no proof, so a failed save stops the job before the flip or the
/// delete and never after it.
#[derive(Debug)]
pub(crate) struct Durable(());

impl Durable {
    /// The row `job` was read from the database: its phase is stored.
    pub(crate) fn of_stored_row(_job: &JobRun) -> Self {
        Durable(())
    }

    /// A proof for a test that has no row.
    #[cfg(test)]
    pub(crate) fn for_tests() -> Self {
        Durable(())
    }
}

/// [`persist`] for a phase that writes without the per-object fsync: only
/// a [`super::migrate::Flushed`] (made by a successful flush) opens it, so
/// a saved cursor never points past a copy that a crash can lose.
///
/// The commit is `synchronous = FULL`. The flip and the source delete come
/// after a migrate phase save: a power loss that reverts the row to an
/// earlier phase, with the YAML already flipped, would let a cancel or a
/// failure of the resumed job unwind (delete) the live data on the target.
/// One fsync per page or phase costs nothing next to the page's copies.
///
/// A save that fails (the disk is full, the file is read-only) stops the
/// phase and gives no proof. How it stops depends on where the job is
/// ([`save_failure_stop`]).
pub(crate) async fn persist_flushed(
    _proof: super::migrate::Flushed,
    db: &Arc<Mutex<JobsDb>>,
    job: &JobRun,
    phase: &str,
    c: &Counters,
    token: Option<&str>,
) -> Result<Durable, Stop> {
    let db = db.lock().await;
    let saved = db
        .jobs()
        .oneoff_update_progress_durable(job.id, phase, &c.run_counters(), token);
    match saved {
        Ok(()) => {
            post_flip_save_stops().lock().remove(&(job.db_uid, job.id));
            Ok(Durable(()))
        }
        Err(e) => {
            let detail =
                format!("the job's progress could not be saved durably (phase '{phase}'): {e}");
            if save_failure_is_post_flip(phase) {
                let n = {
                    let mut stops = post_flip_save_stops().lock();
                    let n = stops.entry((job.db_uid, job.id)).or_insert(0);
                    *n += 1;
                    *n
                };
                if post_flip_stop_is_error(n) {
                    error!(
                        "maintenance: job #{} cannot save its progress after the flip (stop {n}); \
                         the bucket stays write-gated until the jobs database recovers: {detail}",
                        job.id
                    );
                } else {
                    warn!("maintenance: job #{} (stop {n}): {detail}", job.id);
                }
            } else {
                warn!("maintenance: job #{}: {detail}", job.id);
            }
            Err(save_failure_stop(phase, detail))
        }
    }
}

/// Is the save of `phase` one that follows the flip? Only the save of
/// `cleanup` does: the flip is on disk, and the job can only go on.
fn save_failure_is_post_flip(phase: &str) -> bool {
    phase == "cleanup"
}

/// Pure: how a failed durable save of `phase` stops the job.
///
/// Before the flip the stop is a transient failure: the worker retries a
/// bounded number of times, then settles `failed`, which unwinds and opens
/// the write gate again. After the flip the stop is `Deferred` with no
/// bound: the job must finish, and a failed job there would be judged
/// against a flipped config. The bucket stays write-gated while it waits
/// (the log says so, and escalates, see [`post_flip_stop_is_error`]).
pub(crate) fn save_failure_stop(phase: &str, detail: String) -> Stop {
    if save_failure_is_post_flip(phase) {
        Stop::Deferred(detail)
    } else {
        Stop::FailedTransient(detail)
    }
}

/// Pure: is the `n`th stop in a row (counting from 1) after the flip logged
/// as an error? The first stops are warnings; every 10th is an error.
pub(crate) fn post_flip_stop_is_error(n: u32) -> bool {
    n >= 10 && n.is_multiple_of(10)
}

/// Consecutive post-flip save failures of each job (this process).
fn post_flip_save_stops() -> &'static parking_lot::Mutex<std::collections::HashMap<(u64, i64), u32>>
{
    static STOPS: std::sync::OnceLock<
        parking_lot::Mutex<std::collections::HashMap<(u64, i64), u32>>,
    > = std::sync::OnceLock::new();
    STOPS.get_or_init(Default::default)
}

/// Pure: the status to log and audit after the settle. The row's own
/// terminal status wins over the recomputed one (a phase may pre-settle).
pub(crate) fn settled_status(computed: RunStatus, row_status: Option<RunStatus>) -> RunStatus {
    match row_status {
        Some(s) if !s.is_active() => s,
        _ => computed,
    }
}

#[cfg(test)]
thread_local! {
    /// A test makes [`record_failure_detail`] refuse on its thread, as a shutdown does.
    pub(crate) static REFUSE_FAILURES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Record a per-object failure. Refuses with `Err(ShuttingDown)` once the
/// process shuts down: a failure then is most likely the runtime teardown,
/// not the object, and counting it would settle a healthy job with errors.
/// Callers propagate the Err so the phase stops before its page persists.
pub(crate) async fn record_failure(
    db: &Arc<Mutex<JobsDb>>,
    job_id: i64,
    key: &str,
    error: &str,
) -> Result<bool, Stop> {
    record_failure_detail(db, job_id, key, None, error).await
}

/// [`record_failure`] with a detail (a copy's destination key). `true`: the job had no row of
/// the key yet. A counter that is saved with the cursor counts every call: a redone page restarts it.
pub(crate) async fn record_failure_detail(
    db: &Arc<Mutex<JobsDb>>,
    job_id: i64,
    key: &str,
    detail: Option<&str>,
    error: &str,
) -> Result<bool, Stop> {
    stop_if_shutting_down()?;
    // The UI shows a plain cause; the full chain stays here and in the failure row.
    info!("maintenance: job #{job_id} failed on '{key}': {error}");
    #[cfg(test)]
    if REFUSE_FAILURES.with(std::cell::Cell::get) {
        return Err(Stop::ShuttingDown);
    }
    let db = db.lock().await;
    match db
        .jobs()
        .oneoff_record_failure(job_id, key, detail, error, MAX_FAILURES_RETAINED)
    {
        Ok(fresh) => Ok(fresh),
        Err(e) => {
            warn!(
                "maintenance: failure record failed for job #{}: {}",
                job_id, e
            );
            Ok(true)
        }
    }
}

/// Report one object (or reference) `key` that the conversion job
/// converted (or the migrate job encrypted on its target) although a
/// client could not read it: counted in the job row, sampled in the
/// failure ring, audited. `did`: what the job did with it.
pub(crate) async fn record_adoption(
    db: &Arc<Mutex<JobsDb>>,
    job: &JobRun,
    key: &str,
    did: &str,
) -> Result<(), Stop> {
    stop_if_shutting_down()?;
    let note = format!(
        "{}: {did}, but clients could not read it (no conversion window of this job's run, \
         or the backend stored it after the conversion's cutoff, or names no time)",
        super::conversion::ADOPTED_AFTER_CUTOFF
    );
    if let Err(e) = db
        .lock()
        .await
        .jobs()
        .oneoff_record_adoption(job.id, key, &note)
    {
        warn!(
            "maintenance: adoption record failed for job #{}: {}",
            job.id, e
        );
    }
    super::conversion::audit_with(
        "encryption_conversion_adopted_after_cutoff",
        "system",
        &format!("job:{}", job.id),
        &job.bucket,
        key,
        None,
    );
    Ok(())
}

#[cfg(test)]
#[path = "worker_cost_tests.rs"]
pub(crate) mod cost_tests;

#[cfg(test)]
mod tests {
    /// R32-7: the UI shows a plain cause, so the log keeps the whole chain.
    #[tokio::test]
    async fn a_recorded_failure_keeps_its_full_chain_in_the_log() {
        let log = crate::test_log_capture::capture("info");
        let db = Arc::new(Mutex::new(
            JobsDb::in_memory("failure-log-test-key-0123456789abcdef").unwrap(),
        ));
        let chain = "rewrite_failed: could not read object metadata: Storage error: Backend \
                     throttled: head_object throttled (status=503): service error";
        record_failure(&db, 7, "data/e07.bin", chain).await.unwrap();
        let text = log.text();
        assert!(
            text.contains(chain) && text.contains("data/e07.bin"),
            "{text}"
        );
    }

    /// A refused record (a shutdown) still logs the chain: the row is not written then.
    #[tokio::test]
    async fn a_refused_failure_record_still_logs_the_chain() {
        let log = crate::test_log_capture::capture("info");
        let db = Arc::new(Mutex::new(
            JobsDb::in_memory("failure-log-test-key-0123456789abcdef").unwrap(),
        ));
        REFUSE_FAILURES.with(|r| r.set(true));
        let refused = record_failure(&db, 8, "v/e08.bin", "delete failed: chain-08").await;
        REFUSE_FAILURES.with(|r| r.set(false));
        assert!(refused.is_err());
        let text = log.text();
        assert!(
            text.contains("chain-08") && text.contains("v/e08.bin"),
            "{text}"
        );
    }

    /// A failed durable save stops a job before the flip with a bounded
    /// transient failure, and after the flip with `Deferred`.
    #[test]
    fn save_failure_stop_table() {
        for (phase, post_flip) in [
            ("copy", false),
            ("verify", false),
            ("flip", false),
            ("cleanup", true),
        ] {
            let stop = save_failure_stop(phase, "disk full".into());
            assert_eq!(
                matches!(stop, Stop::Deferred(_)),
                post_flip,
                "{phase}: {stop:?}"
            );
            assert_eq!(matches!(stop, Stop::FailedTransient(_)), !post_flip);
        }
    }

    /// The count of stops after the flip ends with the job.
    #[test]
    fn the_post_flip_stop_count_ends_with_the_job() {
        let db = JobsDb::in_memory("post-flip-count-test-key-0123456789abcdef").unwrap();
        let id = db
            .jobs()
            .oneoff_create("migrate", "m", "cleanup", Some("{}"), "admin", 1)
            .unwrap()
            .unwrap();
        db.jobs()
            .oneoff_claim_next(None, "w", current_unix_seconds(), 60)
            .unwrap()
            .unwrap();
        let job = db.jobs().run(id).unwrap().unwrap();
        post_flip_save_stops()
            .lock()
            .insert((job.db_uid, job.id), 3);
        forget_transient_stops(&job);
        assert!(!post_flip_save_stops()
            .lock()
            .contains_key(&(job.db_uid, job.id)));
    }

    /// Two jobs DBs hold a job with the same id, kind, bucket and second: the stops of one never
    /// count for the other, and the walk scope of one is not the scope of the other.
    #[test]
    fn two_dbs_never_share_a_jobs_stops_or_walk_scope() {
        let row = |db: &JobsDb| {
            let id = db
                .jobs()
                .oneoff_create("migrate", "b", "verify", Some("{}"), "admin", 1)
                .unwrap()
                .unwrap();
            db.conn
                .execute("UPDATE job_runs SET created_at = 4000000000", [])
                .unwrap();
            db.jobs().run(id).unwrap().unwrap()
        };
        let (da, db) = (
            JobsDb::in_memory("two-dbs-test-key-0123456789abcdef-a").unwrap(),
            JobsDb::in_memory("two-dbs-test-key-0123456789abcdef-b").unwrap(),
        );
        let (a, b) = (row(&da), row(&db));
        assert_eq!((a.id, a.created_at), (b.id, b.created_at));
        set_transient_stops(&a, TRANSIENT_RETRIES);
        assert!(!transient_retry_left(&a));
        assert!(
            transient_retry_left(&b),
            "a stop count crossed to another DB"
        );
        assert_ne!(super::super::walk_scope(&a), super::super::walk_scope(&b));
        forget_transient_stops(&a);
        forget_transient_stops(&b);
    }

    /// The start and end entries of a job name who started it, not the
    /// placeholder "admin" with no address.
    #[tokio::test]
    async fn a_job_audit_names_the_session_that_started_it() {
        let db = JobsDb::in_memory("job-audit-starter-test-key-0123456789abcdef").unwrap();
        let id = crate::audit::with_actor(
            crate::audit::Starter {
                user: "ux-admin".into(),
                ip: "127.0.0.1".into(),
            },
            async {
                db.jobs()
                    .oneoff_create("scan", "b-job-audit", "listing", None, "admin", 1)
                    .unwrap()
                    .unwrap()
            },
        )
        .await;
        let job = db.jobs().run(id).unwrap().unwrap();
        audit_job(&job, "maintenance_scan_start", "b-job-audit");
        let e = crate::audit::recent_audit(1000)
            .into_iter()
            .find(|e| e.bucket == "b-job-audit" && e.action == "maintenance_scan_start")
            .expect("in the ring");
        assert_eq!(e.user, "ux-admin");
        assert_eq!(e.ip, "127.0.0.1");
        // A job that no session started names its origin, with no address.
        let id = db
            .jobs()
            .oneoff_create("scan", "b-job-audit", "listing", None, "quota", 1)
            .unwrap()
            .unwrap();
        let job = db.jobs().run(id).unwrap().unwrap();
        assert_eq!(job.started_by, None);
    }

    #[test]
    fn post_flip_stops_escalate_every_tenth() {
        let errors: Vec<u32> = (1..=30).filter(|n| post_flip_stop_is_error(*n)).collect();
        assert_eq!(errors, [10, 20, 30]);
    }

    use super::*;

    /// Every step of a re-encrypt run that writes, deletes or closes runs
    /// after a place check: run start, each page, references, purge, close.
    #[test]
    fn every_step_of_a_reencrypt_run_checks_the_place_first() {
        crate::source_scan::subject::require_defined(
            "every_step_of_a_reencrypt_run_checks_the_place_first",
            &[
                "checked_place",
                "execute_phases",
                "worker::purge_plaintext_versions",
            ],
        );
        let body = crate::source_scan::fn_body(include_str!("worker.rs"), "execute_phases");
        let checks: Vec<usize> = body
            .match_indices("checked_place(")
            .map(|(i, _)| i)
            .collect();
        let before = |needle: &str| {
            let at = body
                .find(needle)
                .unwrap_or_else(|| panic!("execute_phases lost `{needle}`"));
            assert!(
                checks.iter().any(|c| *c < at),
                "no place check before `{needle}`"
            );
            at
        };
        let gate = before("rewrites_are_conditional(");
        let refs = before("rewrite_reference_if_needed(");
        let purge = before("purge_plaintext_versions(state");
        let close = before("conversion::finish(");
        // One check between each pair of steps, not one for all.
        for (from, to) in [(gate, refs), (refs, purge), (purge, close)] {
            assert!(checks.iter().any(|c| *c > from && *c < to), "{from}..{to}");
        }
        let text = include_str!("worker.rs");
        let visitor = &text[text.find("impl ObjectVisitor for Reencrypt<'_>").unwrap()..];
        let page = crate::source_scan::fn_body(visitor, "begin_page");
        assert!(
            page.contains("checked_place("),
            "each page checks the place"
        );
        let purge = &text[text.find("for Purge<'_, P, S>").unwrap()..];
        let page = crate::source_scan::fn_body(purge, "begin_page");
        assert!(
            page.contains("checked_place("),
            "each purge page checks the place"
        );
    }

    /// The drain's stop after its deadline, from the counts re-read then
    /// (background first, then the total; the guard lowers them in the
    /// other order). A write that ended between the reads fails nothing.
    #[test]
    fn drain_timeout_stop_truth_table() {
        let c = std::time::Duration::from_secs(1);
        assert!(
            drain_timeout_stop("b", c, 0, 0).is_none(),
            "drained on the re-read"
        );
        assert!(
            drain_timeout_stop("b", c, 0, 1).is_none(),
            "drained on the re-read"
        );
        assert!(matches!(
            drain_timeout_stop("b", c, 2, 1),
            Some(Stop::Deferred(_))
        ));
        assert!(matches!(
            drain_timeout_stop("b", c, 1, 0),
            Some(Stop::Failed(_))
        ));
    }

    /// The background count rises before the total and falls after it, so
    /// a reader that reads the background count first and the total second
    /// never finds more background writes in the total than it counted.
    /// Two phases keep one side of the guard still while a reader checks the
    /// other side: only guards starting (the count only rises), only guards
    /// ending (it only falls). A guard that moved the counts in the other
    /// order is caught by the reader.
    #[test]
    fn a_background_guard_moves_its_counts_in_order() {
        use std::sync::atomic::{AtomicBool, Ordering};
        const GUARDS: usize = 20_000;
        let gate = Arc::new(crate::maintenance::gate::WriteGate::new());

        // Reads (background, total) in the order of the drain; the total
        // holds nothing but background writes here.
        let reader = |gate: Arc<crate::maintenance::gate::WriteGate>, stop: Arc<AtomicBool>| {
            std::thread::spawn(move || {
                let mut broken = 0u32;
                while !stop.load(Ordering::Relaxed) {
                    let background = gate.inflight_background_writes("b");
                    let total = gate.inflight_writes("b");
                    // Falling: total(t2) <= background(t2) <= background(t1).
                    broken += u32::from(total > background);
                }
                broken
            })
        };
        // Rising: read the total first; every write in it has its
        // background count already, and the count only rises.
        let rising_reader = |gate: Arc<crate::maintenance::gate::WriteGate>,
                             stop: Arc<AtomicBool>| {
            std::thread::spawn(move || {
                let mut broken = 0u32;
                while !stop.load(Ordering::Relaxed) {
                    let total = gate.inflight_writes("b");
                    let background = gate.inflight_background_writes("b");
                    broken += u32::from(total > background);
                }
                broken
            })
        };

        // Phase 1: guards only start.
        let stop = Arc::new(AtomicBool::new(false));
        let watcher = rising_reader(gate.clone(), stop.clone());
        let guards: Vec<_> = (0..GUARDS).map(|_| gate.begin_body_write("b")).collect();
        stop.store(true, Ordering::Relaxed);
        assert_eq!(
            watcher.join().unwrap(),
            0,
            "a total above the background count: the total rose first"
        );
        assert_eq!(
            (
                gate.inflight_writes("b"),
                gate.inflight_background_writes("b")
            ),
            (GUARDS as i64, GUARDS as i64)
        );

        // Phase 2: guards only end.
        let stop = Arc::new(AtomicBool::new(false));
        let watcher = reader(gate.clone(), stop.clone());
        for guard in guards {
            drop(guard);
        }
        stop.store(true, Ordering::Relaxed);
        assert_eq!(
            watcher.join().unwrap(),
            0,
            "a total above the background count: the background count fell first"
        );
        assert_eq!(
            (
                gate.inflight_writes("b"),
                gate.inflight_background_writes("b")
            ),
            (0, 0)
        );
    }

    /// Review of #166: background writes are now counted, and a long
    /// replication copy has no request deadline, so a drain that waited
    /// past its ceiling for one FAILED the migrate / re-encrypt / backfill.
    /// It defers now; a drain stuck on client writes alone still fails.
    #[tokio::test]
    async fn a_drain_that_times_out_on_background_writes_defers() {
        let gate = Arc::new(crate::maintenance::gate::WriteGate::new());
        let ceiling = std::time::Duration::from_millis(60);
        let background = crate::maintenance::gate::admit_all(Some(&gate), &["b"]).unwrap();
        let client = gate.begin_write("b");
        let stop = drain_inflight_writes_within(&gate, "b", ceiling)
            .await
            .unwrap_err();
        assert!(matches!(stop, Stop::Deferred(_)), "{stop:?}");
        drop(background);
        assert_eq!(gate.inflight_background_writes("b"), 0);
        let stop = drain_inflight_writes_within(&gate, "b", ceiling)
            .await
            .unwrap_err();
        assert!(matches!(stop, Stop::Failed(_)), "{stop:?}");
        drop(client);
        drain_inflight_writes_within(&gate, "b", ceiling)
            .await
            .expect("nothing in flight drains at once");
        // After a deferral the job's next run drains once the copy ends.
        let w = crate::maintenance::gate::admit_all(Some(&gate), &["b"]).unwrap();
        let release = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            drop(w);
        });
        drain_inflight_writes_within(&gate, "b", std::time::Duration::from_secs(30))
            .await
            .expect("drains once the background write ends");
        release.await.unwrap();
    }
    use crate::storage::DynStorageBackend;

    /// Finding 4: a failed save of a switch to the gate stops the run; it
    /// never continues ungated with unconditional writes allowed.
    #[test]
    fn a_failed_switch_to_the_gate_stops_the_run() {
        assert_eq!(settle_gate_switch(true, Ok(())), Ok(true));
        assert_eq!(settle_gate_switch(false, Ok(())), Ok(false));
        assert_eq!(
            settle_gate_switch(true, Err("disk".into())),
            Ok(false),
            "the row stays gated: run gated"
        );
        assert!(
            settle_gate_switch(false, Err("disk".into())).is_err(),
            "the row stays ungated: no gate arms, so the run stops"
        );
    }

    fn claimed_job(ttl: i64) -> (Arc<Mutex<JobsDb>>, i64) {
        let db = JobsDb::in_memory("testpass").unwrap();
        let id = db
            .jobs()
            .oneoff_create("reencrypt", "b", "counting", None, "admin", 1)
            .unwrap()
            .unwrap();
        db.jobs()
            .oneoff_claim_next(None, "inst", current_unix_seconds(), ttl)
            .unwrap()
            .expect("claim");
        (Arc::new(Mutex::new(db)), id)
    }

    /// The run of `id` held by `owner`: its keeper renews every second.
    fn oneoff_run(db: &Arc<Mutex<JobsDb>>, id: i64, owner: &str, ttl: i64) -> RunCtx {
        RunCtx::oneoff(
            db.clone(),
            id,
            OneoffLease {
                owner: owner.to_string(),
                timing: LeaseTiming {
                    ttl_secs: ttl,
                    heartbeat_secs: 1,
                },
                bucket: None,
            },
        )
    }

    /// The lease expiry of run `id`: unix seconds.
    async fn lease_expiry(db: &Arc<Mutex<JobsDb>>, id: i64) -> i64 {
        db.lock()
            .await
            .conn
            .query_row(
                "SELECT lease_expires_at FROM job_runs WHERE id = ?1",
                [id],
                |r| r.get(0),
            )
            .unwrap()
    }

    /// Let the keeper's heartbeat run `beats` times (tokio's virtual time).
    /// The job-plane clock moves 25 s per beat, so with a TTL of 60 s a real
    /// stall of the host in seconds does not lapse a renewed lease.
    async fn pass(beats: u64) {
        for _ in 0..beats {
            crate::config_db::job_store::test_clock::advance(25);
            tokio::time::advance(std::time::Duration::from_secs(1)).await;
            for _ in 0..20 {
                tokio::task::yield_now().await;
            }
        }
    }

    /// D11: one listing page (1000 objects of copy work) can take longer than
    /// the lease TTL. Without a keeper the lease lapses, the requeue scan
    /// hands the job back to the queue and the write gate opens mid-job. The
    /// run's keeper renews on a timer for the whole job.
    #[tokio::test(start_paused = true)]
    async fn lease_keeper_holds_the_lease_through_a_long_page() {
        let ttl = 60;
        // Control: without the keeper, a 100 s "page" lapses a 60 s lease.
        let (db, _) = claimed_job(ttl);
        crate::config_db::job_store::test_clock::advance(100);
        assert_eq!(
            db.lock().await.jobs().oneoff_requeue_abandoned().unwrap(),
            1
        );

        let (db, id) = claimed_job(ttl);
        let _run = oneoff_run(&db, id, "inst", ttl);
        pass(4).await;
        assert_eq!(
            db.lock().await.jobs().oneoff_requeue_abandoned().unwrap(),
            0,
            "the lease lapsed while the keeper ran"
        );
        assert!(
            lease_expiry(&db, id).await >= current_unix_seconds(),
            "the keeper renewed"
        );
    }

    /// A renewal that ERRORS (a busy or briefly unreadable DB) is not a
    /// refusal: the keeper must try again, not stop for good and let the
    /// lease lapse mid-job.
    #[tokio::test(start_paused = true)]
    async fn lease_keeper_survives_a_transient_db_error() {
        // One missed renewal (25 s) leaves room for the retry.
        let ttl = 60;
        let (db, id) = claimed_job(ttl);
        let run = oneoff_run(&db, id, "inst", ttl);
        let sql = |q: &'static str| {
            let db = db.clone();
            async move { db.lock().await.conn.execute_batch(q).unwrap() }
        };
        sql("ALTER TABLE job_runs RENAME TO job_runs_away").await;
        pass(1).await;
        sql("ALTER TABLE job_runs_away RENAME TO job_runs").await;
        let before = lease_expiry(&db, id).await;
        pass(2).await;
        assert!(run.control.lease_alive(), "a DB error read as a lost lease");
        assert!(
            lease_expiry(&db, id).await > before,
            "the keeper stopped at a DB error"
        );
        assert_eq!(
            db.lock().await.jobs().oneoff_requeue_abandoned().unwrap(),
            0,
            "the keeper stopped at a DB error and the lease lapsed"
        );
    }

    /// A renewal that another holder refuses is a lost lease: the run's
    /// next check stops it, and the row is left to that holder.
    #[tokio::test]
    async fn a_refused_renewal_stops_the_run() {
        let (db, id) = claimed_job(60);
        let run = oneoff_run(&db, id, "other", 60);
        crate::test_wait::until("the refused renewal", || !run.control.lease_alive()).await;
        assert_eq!(run.control.check().await, Err(Stop::LeaseLost));
    }

    /// jobs-6: migrate cleanup pre-settles its row; the audit must report
    /// that, not the status that the row counters give.
    #[test]
    fn settled_status_prefers_the_rows_terminal_status() {
        use RunStatus::*;
        assert_eq!(settled_status(Failed, Some(Completed)), Completed);
        assert_eq!(settled_status(Failed, Some(Running)), Failed);
        assert_eq!(settled_status(Completed, None), Completed);
    }

    /// A `counting` phase resumed from a persisted cursor keeps the count
    /// of the pages before the cursor, so `objects_total` is the whole
    /// bucket (it restarted at 0, and the bar reached 99 % early).
    /// Review B3: a job row on the coordination bucket that an older
    /// release accepted resumes after the upgrade; it fails before any
    /// phase reads or rewrites that bucket.
    #[tokio::test]
    async fn a_resumed_job_on_the_coordination_bucket_fails() {
        let data = tempfile::tempdir().unwrap();
        let config = crate::config::Config {
            config_sync_bucket: Some("dgp-sync".into()),
            ..Default::default()
        };
        let backend: Box<crate::storage::DynStorageBackend<'static>> = DynStorageBackend::new_box(
            crate::storage::FilesystemBackend::new(crate::storage::marked_root(data.path()))
                .await
                .unwrap(),
        );
        let engine = crate::deltaglider::DeltaGliderEngine::new_with_backend(
            Arc::new(backend),
            &config,
            None,
        );
        engine.create_bucket("dgp-sync").await.unwrap();
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "dgp-sync",
                "lease.json",
                b"{}",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        let state = Arc::new(AppState {
            engine: arc_swap::ArcSwap::from_pointee(engine),
            multipart: Arc::new(crate::multipart::MultipartStore::new(
                config.max_object_size_bytes(),
                &config.tuning,
            )),
            metrics: Arc::new(crate::metrics::Metrics::new()),
            census: None,
            reference_lock: None,
            config_db: None,
            jobs_db: None,
            write_gate: Arc::new(crate::maintenance::gate::WriteGate::new()),
            maintenance_notify: Arc::new(tokio::sync::Notify::new()),
            backend_capabilities: Default::default(),
            backend_health: Default::default(),
            encryption_witness: None,
            config_db_key_mismatch: false,
            coordination: Default::default(),
        });
        let db = JobsDb::in_memory("testpass").unwrap();
        let id = db
            .jobs()
            .oneoff_create(
                super::super::backfill::KIND,
                "dgp-sync",
                "scanning",
                None,
                "admin",
                1,
            )
            .unwrap()
            .unwrap();
        let job = db
            .jobs()
            .oneoff_claim_next(None, "inst", current_unix_seconds(), 60)
            .unwrap()
            .unwrap();
        let db = Arc::new(Mutex::new(db));
        let shared: crate::config::SharedConfig = Arc::new(tokio::sync::RwLock::new(config));
        let mutator = crate::config_apply::ConfigMutator {
            config: shared.clone(),
            app: state.clone(),
            persist_path: data.path().join("cfg.yaml").display().to_string(),
        };
        run_job(
            JobDeps {
                mutator: &mutator,
                config: &shared,
                db: &db,
                state: &state,
                coordination: None,
            },
            Holder::test("inst"),
            job,
        )
        .await;
        let row = db.lock().await.jobs().run(id).unwrap().unwrap();
        assert_eq!(row.status, "failed", "{row:?}");
        assert!(
            row.note
                .as_deref()
                .unwrap_or("")
                .contains("coordination bucket"),
            "{:?}",
            row.note
        );
    }

    /// Which job kinds store bytes (and so defer on a critical disk): the
    /// re-encrypt rewrite does; a backfill stamps metadata in place and
    /// writes no object bytes. Each paged step that stores asks
    /// `probes::backend_store_refusal`.
    #[test]
    fn only_the_job_steps_that_store_bytes_ask_the_disk() {
        crate::source_scan::subject::require_defined(
            "only_the_job_steps_that_store_bytes_ask_the_disk",
            &["WalkStep::refused", "backend_store_refusal", "WRITES_BYTES"],
        );
        const { assert!(<Reencrypt<'static> as ObjectVisitor>::WRITES_BYTES) };
        const { assert!(!<super::super::backfill::Backfill<'static> as ObjectVisitor>::WRITES_BYTES) };
        let worker =
            crate::source_scan::prod_text(&crate::source_scan::read("src/maintenance/worker.rs"));
        let migrate =
            crate::source_scan::prod_text(&crate::source_scan::read("src/maintenance/migrate.rs"));
        let objects_refused =
            crate::source_scan::prod_fn_text("src/maintenance/worker.rs", "refused");
        assert!(objects_refused.contains("V::WRITES_BYTES"));
        assert!(objects_refused.contains("probes::backend_store_refusal("));
        assert!(worker.contains("const WRITES_BYTES: bool = true;"));
        let copy = crate::source_scan::prod_fn_text("src/maintenance/migrate.rs", "refused");
        assert!(copy.contains("probes::backend_store_refusal("), "{copy}");
        assert!(
            copy.contains("transient_key"),
            "the copy stores into the target"
        );
        // The prune and the verify store nothing: they keep the default.
        assert_eq!(migrate.matches("fn refused(").count(), 1);
    }

    /// THE question "would a new spool write be refused now" has one answer,
    /// `SpoolDir::write_refusal` (disk level AND use of the budget). A caller
    /// that reads the disk level alone (`gate().refusal()`) misses a refusal by
    /// use, so a refused object would be failed instead of deferred.
    #[test]
    fn nothing_but_the_spool_reads_the_disk_level_alone() {
        crate::source_scan::subject::require_defined(
            "nothing_but_the_spool_reads_the_disk_level_alone",
            &["SpoolDir::write_refusal"],
        );
        for file in crate::source_scan::rust_files("src") {
            let rel = crate::source_scan::rel(&file);
            if rel == "src/disk_watch.rs"
                || rel.starts_with("src/disk_watch/")
                || rel == "src/deltaglider/spool.rs"
            {
                continue;
            }
            let text = crate::source_scan::prod_text(&crate::source_scan::read(&rel));
            assert!(
                !text.contains(".gate().refusal()"),
                "{rel} reads the spool's disk level alone: ask `spool_dir().write_refusal()`"
            );
        }
    }

    /// The phases in which a job may wait for disk space with deletes passing:
    /// a re-encrypt always, a migrate in its copy phase only (the verify and
    /// the flip would not see a delete), no other kind.
    #[test]
    fn a_job_may_wait_for_disk_with_deletes_passing_only_where_it_is_safe() {
        let row =
            |kind: &str, phase: &str| JobRun::oneoff_for_test(kind, "b", RunStatus::Queued, phase);
        for (kind, phase, want) in [
            ("reencrypt", "counting", true),
            ("reencrypt", "objects", true),
            ("migrate", "copy", true),
            ("migrate", "stage", false),
            ("migrate", "verify", false),
            ("migrate", "flip", false),
            ("migrate", "cleanup", false),
            ("backfill-metadata", "objects", false),
            ("delete", "objects", false),
        ] {
            assert_eq!(disk_wait_is_safe(&row(kind, phase)), want, "{kind} {phase}");
        }
    }

    #[test]
    fn after_run_never_settles_on_a_shutdown() {
        use AfterRun::*;
        let failed = || Err(Stop::Failed("object list failed: x".into()));
        let transient = || Err(Stop::FailedTransient("list timed out".into()));
        // A transient failure goes back to the queue while it has retries
        // left; then it settles. A shutdown releases it either way.
        for (shutting_down, retry, want) in [
            (false, true, Defer),
            (false, false, Settle),
            (true, true, ReleaseForResume),
            (true, false, ReleaseForResume),
        ] {
            assert_eq!(after_run(&transient(), shutting_down, retry), want);
            assert_eq!(
                after_run(&failed(), shutting_down, retry),
                after_run(&failed(), shutting_down, false),
                "a definitive failure never retries"
            );
        }
        let cases: [(Result<(), Stop>, bool, AfterRun); 10] = [
            (Ok(()), false, Settle),
            (Ok(()), true, Settle),
            (failed(), false, Settle),
            (failed(), true, ReleaseForResume),
            (Err(Stop::ShuttingDown), false, ReleaseForResume),
            (Err(Stop::ShuttingDown), true, ReleaseForResume),
            (Err(Stop::LeaseLost), false, LeaveToLeaseHolder),
            (Err(Stop::LeaseLost), true, LeaveToLeaseHolder),
            (Err(Stop::Cancelled), false, Settle),
            (Err(Stop::Cancelled), true, Settle),
        ];
        for (outcome, shutting_down, want) in cases {
            assert_eq!(
                after_run(&outcome, shutting_down, false),
                want,
                "{outcome:?} shutting_down={shutting_down}"
            );
        }
    }

    /// The row's `last_error` is the failure text, unchanged.
    #[test]
    fn a_failed_stop_keeps_its_message() {
        let e: Stop = format!("copy of 'k' failed: {}", "boom").into();
        assert_eq!(e.to_string(), "copy of 'k' failed: boom");
        assert_eq!(Stop::from("x"), Stop::Failed("x".into()));
    }

    #[test]
    fn keeper_renews_three_times_per_default_ttl() {
        let t = LeaseTiming::MAINTENANCE;
        assert_eq!((t.ttl_secs, t.heartbeat_secs), (60, 20));
        let t = crate::config_sections::JobsConfig::default().lease_timing(t);
        assert_eq!((t.ttl_secs, t.heartbeat_secs), (60, 20));
    }
}
