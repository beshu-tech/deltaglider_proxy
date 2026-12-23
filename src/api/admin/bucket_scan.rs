// SPDX-License-Identifier: BUSL-1.1

//! The `scan` job kind: a walk of one bucket or folder. `what` names the
//! result: `totals` (objects, original and stored bytes, references
//! included) or `delta_efficiency` (the compression health of each folder
//! of the whole bucket).
//!
//! `POST /jobs {kind: "scan", params: {bucket, what, prefix}}` queues the
//! run, or joins the active scan of that bucket, folder and `what`. The
//! maintenance worker claims it in the parallel lane, holds its lease
//! (`_dgp/leases/scan/<lease key>` with a coordination bucket) and stops it
//! through its `Control`. The run row carries the running counts.
//!
//! A totals scan keeps its numbers in the census (`census::scan::measure`):
//! a snapshot of its folder and of each folder below it, and for the whole
//! bucket the census row. `GET /usage` and `GET /usage/{bucket}` read them.
//! A delta-efficiency scan keeps its report in `scan_results` (`JobStore`),
//! read by `GET /diagnostics/delta-efficiency`. A cancelled or failed run
//! keeps the previous numbers.
//!
//! The quota check is the second starter ([`request_quota_scan`]): while a
//! bucket with a quota has no trusted census row, it queues a whole-bucket
//! scan that writes the row only when no write changed the bucket.

use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use chrono::{DateTime, Utc};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::Digest as _;
use tokio::sync::Mutex;
use tracing::info;

use super::path_guard::{AdminBucket, AdminObjectPath};
use super::{AdminError, AdminState};
use crate::api::handlers::AppState;
use crate::census::scan::{CounterUpdate, MeasureSpec, STAMP_REPEAT_WAIT};
use crate::config_db::job_store::{JobRun, RunCounters, RunStatus};
use crate::config_db::JobsDb;
use crate::jobs::{Kind, RunCtx, Stop};

/// The job kind word (`job_runs.kind`).
pub const KIND: &str = "scan";

/// The `origin` of a scan that the quota check queued.
pub const QUOTA_ORIGIN: &str = "quota";

/// The phase of a running scan.
const LISTING: &str = "listing";

/// How often a running scan writes its counts to its run row and reads its
/// stop requests.
const FLUSH_EVERY: Duration = Duration::from_millis(250);

/// What a scan collects.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanWhat {
    /// Objects, original bytes and stored bytes of a bucket or folder.
    #[default]
    Totals,
    /// The delta sizes of each folder against its reference.
    DeltaEfficiency,
}

impl ScanWhat {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Totals => "totals",
            Self::DeltaEfficiency => "delta_efficiency",
        }
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// The `params` of a scan job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScanParams {
    pub bucket: String,
    #[serde(default)]
    pub what: ScanWhat,
    /// The folder of a totals scan; `""` = the whole bucket.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prefix: String,
    /// The quota check's scan (see `MeasureSpec::quiet_only`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub quiet_only: bool,
}

impl ScanParams {
    /// A scan of the whole bucket.
    pub fn of(bucket: &str, what: ScanWhat) -> Self {
        Self {
            bucket: bucket.to_string(),
            what,
            prefix: String::new(),
            quiet_only: false,
        }
    }

    /// The shared lease of the run, and the `$.scan` field of its scope:
    /// one active scan per bucket, folder and what it collects. A folder is
    /// named by a hash: the key names an S3 object.
    pub fn lease_key(&self) -> String {
        lease_key(&self.bucket, self.what, &self.prefix)
    }

    fn scope(&self) -> String {
        let mut scope = serde_json::json!({
            "bucket": self.bucket,
            "what": self.what,
            "scan": self.lease_key(),
        });
        if !self.prefix.is_empty() {
            scope["prefix"] = self.prefix.clone().into();
        }
        scope.to_string()
    }
}

/// PURE: the lease key of a scan of `bucket/prefix`.
pub fn lease_key(bucket: &str, what: ScanWhat, prefix: &str) -> String {
    if prefix.is_empty() {
        return format!("{}:{bucket}", what.as_str());
    }
    let digest = sha2::Sha256::digest(prefix.as_bytes());
    format!("{}:{bucket}:{}", what.as_str(), hex::encode(&digest[..8]))
}

pub fn parse_params(p: Option<&str>) -> Result<ScanParams, String> {
    serde_json::from_str(p.ok_or("the scan job has no params")?)
        .map_err(|e| format!("bad scan params: {e}"))
}

/// The counts of an active scan, from its run row.
#[derive(Debug, Clone, Serialize)]
pub struct ScanProgress {
    pub job_id: i64,
    /// `queued`, `running` or `cancelling`.
    pub status: String,
    pub objects: u64,
    pub original_bytes: u64,
    pub stored_bytes: u64,
    pub pages_done: u32,
    pub started_at: DateTime<Utc>,
}

/// PURE: the progress of active scan run `run`.
pub(crate) fn progress_of(run: &JobRun) -> ScanProgress {
    let c = &run.counters;
    let at = run.started_at.unwrap_or(run.created_at);
    ScanProgress {
        job_id: run.id,
        status: run.status.as_str().to_string(),
        objects: c.processed.max(0) as u64,
        original_bytes: c.bytes.max(0) as u64,
        stored_bytes: c.stored_bytes.max(0) as u64,
        pages_done: c.pages.clamp(0, i64::from(u32::MAX)) as u32,
        started_at: DateTime::from_timestamp(at, 0).unwrap_or_default(),
    }
}

/// PURE: the counters of a scan after `pages` pages.
fn counters(objects: u64, original: u64, stored: u64, pages: u32) -> RunCounters {
    RunCounters {
        processed: objects as i64,
        bytes: original as i64,
        stored_bytes: stored as i64,
        pages: i64::from(pages),
        ..Default::default()
    }
}

/// PURE: `3314` as `3,314`, like every count the UI shows.
fn with_thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// PURE: the note of a completed totals scan.
fn totals_note(objects: u64, savings: Option<f64>, counter: CounterUpdate) -> String {
    let objects = format!(
        "{} {}",
        with_thousands(objects),
        if objects == 1 { "object" } else { "objects" }
    );
    let saved = format!("{objects}, {:.1}% saved", savings.unwrap_or(0.0));
    match counter {
        CounterUpdate::KeptForEstimate => format!(
            "{objects}; an estimate: some sizes could not be read, so the usage counter kept its value"
        ),
        CounterUpdate::WrittenUnstamped => {
            format!("{saved}; the bucket changed during the scan, so the quota does not trust the counter yet")
        }
        CounterUpdate::Declined => {
            format!("{saved}; the bucket changed during every pass, so the usage counter kept its value")
        }
        CounterUpdate::None | CounterUpdate::Stamped => saved,
    }
}

// ─── The start ───────────────────────────────────────────────────────

/// The body of `POST /jobs {kind: "scan"}`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartScan {
    pub bucket: AdminBucket,
    #[serde(default)]
    pub what: ScanWhat,
    /// A folder of a totals scan (ends in `/`); the whole bucket if absent.
    #[serde(default)]
    pub prefix: AdminObjectPath,
}

/// Kind `scan`: queue a scan of the bucket or folder, or join its active one.
pub(crate) async fn start_scan(
    state: &Arc<AdminState>,
    headers: &HeaderMap,
    req: StartScan,
) -> Result<(StatusCode, Json<super::objects::JobStarted>), AdminError> {
    let bucket = req.bucket.admit(state)?.into_string();
    super::require_bucket(state, &bucket).await?;
    let prefix = req.prefix.into_string();
    if !prefix.is_empty() && req.what != ScanWhat::Totals {
        return Err(AdminError::invalid(
            "a delta-efficiency scan covers the whole bucket: leave out the prefix",
        ));
    }
    if !prefix.is_empty() && !prefix.ends_with('/') {
        return Err(AdminError::invalid(
            "a scan prefix is a folder: it ends in /",
        ));
    }
    let params = ScanParams {
        prefix,
        ..ScanParams::of(&bucket, req.what)
    };
    let plane = state.job_plane()?;
    let id = start_or_join(
        &plane.db,
        &state.s3_state.maintenance_notify,
        &params,
        "admin",
    )
    .await?;
    crate::audit::audit_log(
        "bucket_scan",
        "admin",
        &params.lease_key(),
        headers,
        &bucket,
        &params.prefix,
    );
    Ok(super::objects::JobStarted::accepted(id))
}

/// THE start of a scan (an operator's, or the quota check's): the id of the
/// active scan of the same bucket, folder and `what`, else of a new one.
/// The check and the insert run under one lock of the jobs DB.
pub(crate) async fn start_or_join(
    db: &Arc<Mutex<JobsDb>>,
    notify: &tokio::sync::Notify,
    params: &ScanParams,
    origin: &str,
) -> Result<i64, AdminError> {
    let key = params.lease_key();
    let id = {
        let db = db.lock().await;
        if let Some(active) = db.jobs().oneoff_latest_by(Kind::Scan, &key, true)? {
            return Ok(active.id);
        }
        let params_json = serde_json::to_string(params).expect("params serialize");
        db.jobs()
            .oneoff_create_scoped(
                KIND,
                &params.scope(),
                LISTING,
                Some(&params_json),
                origin,
                crate::replication::current_unix_seconds(),
            )?
            .ok_or_else(|| AdminError::conflict("the scan could not be queued"))?
    };
    crate::maintenance::wake_workers(notify);
    info!(
        "Scan queued ({origin}): '{}/{}' job #{id}",
        params.bucket, params.prefix
    );
    Ok(id)
}

/// The quota check of a write into `bucket` found no trusted census row:
/// queue a whole-bucket scan that writes the row only when it is quiet, or
/// join the active one. Never waits; the census throttles the requests
/// (`Census::quota_scan_due`).
pub(crate) fn request_quota_scan(state: &Arc<AppState>, bucket: &str) {
    let Some(db) = state.jobs_db.clone() else {
        return;
    };
    let params = ScanParams {
        quiet_only: true,
        ..ScanParams::of(bucket, ScanWhat::Totals)
    };
    let notify = state.maintenance_notify.clone();
    tokio::spawn(async move {
        if let Err(e) = start_or_join(&db, &notify, &params, QUOTA_ORIGIN).await {
            tracing::warn!(bucket = %params.bucket, "the quota scan could not be queued: {e:?}");
        }
    });
}

// ─── The run ─────────────────────────────────────────────────────────

/// Run scan job `job` to its end. A completed run settles its row itself
/// (the note is the summary); every other end goes back to the worker as a
/// [`Stop`].
pub(crate) async fn run_scan(
    state: &Arc<AppState>,
    db: &Arc<Mutex<JobsDb>>,
    run: &RunCtx,
    job: &JobRun,
) -> Result<(), Stop> {
    let params = parse_params(job.params.as_deref())?;
    // Test seam: hold the run before its walk, so a test can act on it.
    let stall = crate::maintenance::paged::object_stall_ms();
    if stall > 0 {
        let end = std::time::Instant::now() + Duration::from_millis(stall);
        while std::time::Instant::now() < end {
            run.control.check().await?;
            tokio::time::sleep(FLUSH_EVERY).await;
        }
    }
    match params.what {
        ScanWhat::Totals => run_totals(state, db, run, job, &params).await,
        ScanWhat::DeltaEfficiency => run_efficiency(state, db, run, job, &params.bucket).await,
    }
}

/// Drive `walk` to its end, writing `progress()` to the run row every
/// [`FLUSH_EVERY`]. A stop or the shutdown drops the walk: `Err(Stop)`.
async fn drive<T>(
    db: &Arc<Mutex<JobsDb>>,
    run: &RunCtx,
    job_id: i64,
    walk: impl Future<Output = T>,
    progress: impl Fn() -> Option<RunCounters>,
) -> Result<T, Stop> {
    tokio::pin!(walk);
    let mut tick = tokio::time::interval(FLUSH_EVERY);
    loop {
        tokio::select! {
            r = &mut walk => return Ok(r),
            _ = tick.tick() => {
                if let Some(c) = progress() {
                    let _ = db.lock().await.jobs().oneoff_update_progress(job_id, LISTING, &c, None);
                }
                if run.control.stop_now().is_some() || crate::shutdown::is_shutting_down() {
                    break;
                }
            }
        }
    }
    run.control.check().await?;
    crate::jobs::stop_if_shutting_down()?;
    Err(Stop::Failed("the scan stopped before its end".into()))
}

/// Settle the run as completed with `final_counters` and `note`.
async fn settle(
    db: &Arc<Mutex<JobsDb>>,
    job: &JobRun,
    final_counters: &RunCounters,
    note: &str,
) -> Result<(), Stop> {
    let db = db.lock().await;
    let jobs = db.jobs();
    let _ = jobs.oneoff_update_progress(job.id, LISTING, final_counters, None);
    jobs.oneoff_finish(job.id, RunStatus::Completed, Some(note))
        .map_err(|e| Stop::FailedTransient(format!("could not settle the scan run: {e}")))?;
    Ok(())
}

/// The totals scan of `params.bucket/params.prefix`.
async fn run_totals(
    state: &Arc<AppState>,
    db: &Arc<Mutex<JobsDb>>,
    run: &RunCtx,
    job: &JobRun,
    params: &ScanParams,
) -> Result<(), Stop> {
    let latest = Arc::new(parking_lot::Mutex::new(None::<RunCounters>));
    let on_page = {
        let latest = latest.clone();
        move |t: &crate::deltaglider::SavingsTotals, pages: u32| {
            *latest.lock() = Some(counters(
                t.user_visible_count(),
                t.original_bytes,
                t.stored_bytes,
                pages,
            ));
        }
    };
    let spec = MeasureSpec {
        bucket: &params.bucket,
        prefix: &params.prefix,
        quiet_only: params.quiet_only,
        repeat_wait: STAMP_REPEAT_WAIT,
        run_id: job.id,
    };
    let walk = crate::census::scan::measure(state, &spec, on_page);
    let m = drive(db, run, job.id, walk, || latest.lock().take())
        .await?
        .map_err(Stop::Failed)?;
    let pages = latest.lock().take().map_or(job.counters.pages, |c| c.pages);
    let objects = m.totals.user_visible_count();
    let last = counters(
        objects,
        m.totals.original_bytes,
        m.totals.stored_bytes,
        pages.clamp(0, i64::from(u32::MAX)) as u32,
    );
    let note = totals_note(objects, m.totals.savings_percentage(), m.counter);
    settle(db, job, &last, &note).await
}

/// The compression-health scan of `bucket`. `processed` counts the listed keys.
async fn run_efficiency(
    state: &Arc<AppState>,
    db: &Arc<Mutex<JobsDb>>,
    run: &RunCtx,
    job: &JobRun,
    bucket: &str,
) -> Result<(), Stop> {
    let listed = Arc::new(AtomicU64::new(0));
    let flushed = AtomicU64::new(u64::MAX);
    let progress = || {
        let n = listed.load(Ordering::Relaxed);
        (flushed.swap(n, Ordering::Relaxed) != n).then(|| counters(n, 0, 0, 0))
    };
    let walk = super::delta_efficiency::scan_bucket(state, bucket, &listed);
    let result = drive(db, run, job.id, walk, progress)
        .await?
        .map_err(Stop::Failed)?;
    run.control.check().await?;
    let last = counters(listed.load(Ordering::Relaxed), 0, 0, 0);
    let note = super::delta_efficiency::result_note(&result);
    let json = serde_json::to_string(&result)
        .map_err(|e| format!("could not serialize the scan result: {e}"))?;
    db.lock()
        .await
        .jobs()
        .scan_result_save(
            bucket,
            ScanWhat::DeltaEfficiency.as_str(),
            job.id,
            result.computed_at.timestamp(),
            &json,
        )
        .map_err(|e| Stop::FailedTransient(format!("could not keep the scan result: {e}")))?;
    settle(db, job, &last, &note).await
}

// ─── The status ──────────────────────────────────────────────────────

/// The kept `what` result of `bucket`, if one parses.
pub(crate) fn kept_result<T: DeserializeOwned>(
    db: &JobsDb,
    bucket: &str,
    what: ScanWhat,
) -> Option<T> {
    let row = db
        .jobs()
        .scan_result(bucket, what.as_str())
        .ok()
        .flatten()?;
    serde_json::from_str(&row.result_json).ok()
}

/// The newest run of a scan, for a client that follows one.
#[derive(Debug, Serialize)]
pub struct RunRef {
    pub job_id: i64,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl RunRef {
    pub(crate) fn of(r: &JobRun) -> Self {
        Self {
            job_id: r.id,
            status: r.status.as_str().to_string(),
            note: r.note.clone(),
        }
    }
}

// ─── Tests ───────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kind_word_is_the_kind() {
        assert_eq!(Kind::Scan.as_str(), KIND);
        let p = parse_params(Some(r#"{"bucket":"releases"}"#)).unwrap();
        assert_eq!(p, ScanParams::of("releases", ScanWhat::Totals));
        assert_eq!(p.lease_key(), "totals:releases");
        let scope: serde_json::Value = serde_json::from_str(&p.scope()).unwrap();
        assert_eq!(scope["bucket"], "releases");
        assert_eq!(scope["scan"], "totals:releases");
        assert!(scope.get("prefix").is_none());
        assert!(parse_params(Some(r#"{"bucket":"b","what":"all"}"#)).is_err());
        assert!(parse_params(Some(r#"{"bucket":"b","x":1}"#)).is_err());
        // The params of a whole-bucket scan are as before.
        assert_eq!(
            serde_json::to_string(&p).unwrap(),
            r#"{"bucket":"releases","what":"totals"}"#
        );
    }

    /// A folder has its own lease, one per folder; the bucket's stays.
    #[test]
    fn a_folder_scan_has_its_own_lease() {
        let folder = |prefix: &str| ScanParams {
            prefix: prefix.into(),
            ..ScanParams::of("releases", ScanWhat::Totals)
        };
        let a = folder("v1/");
        let key = a.lease_key();
        assert!(key.starts_with("totals:releases:"), "{key}");
        assert_eq!(key.len(), "totals:releases:".len() + 16);
        assert_ne!(key, folder("v2/").lease_key());
        assert_eq!(key, folder("v1/").lease_key());
        let scope: serde_json::Value = serde_json::from_str(&a.scope()).unwrap();
        assert_eq!(scope["prefix"], "v1/");
        let quota = ScanParams {
            quiet_only: true,
            ..ScanParams::of("releases", ScanWhat::Totals)
        };
        assert_eq!(
            quota.lease_key(),
            "totals:releases",
            "the quota joins the bucket scan"
        );
    }

    #[test]
    fn the_note_says_what_happened_to_the_counter() {
        let note = |c| totals_note(4, Some(90.0), c);
        assert_eq!(
            totals_note(1, Some(90.0), CounterUpdate::Stamped),
            "1 object, 90.0% saved"
        );
        assert_eq!(note(CounterUpdate::None), "4 objects, 90.0% saved");
        assert_eq!(
            totals_note(3314, Some(71.7), CounterUpdate::None),
            "3,314 objects, 71.7% saved"
        );
        assert_eq!(with_thousands(1_000_000), "1,000,000");
        assert_eq!(with_thousands(999), "999");
        assert!(note(CounterUpdate::KeptForEstimate).starts_with("4 objects; an estimate"));
        assert!(note(CounterUpdate::WrittenUnstamped).contains("changed during the scan"));
        assert!(note(CounterUpdate::Declined).contains("kept its value"));
    }

    // ── The run, on a fake S3 ──

    use crate::census::test_support::{counted_state, put_raw};
    use crate::config_sections::LeaseTiming;
    use crate::jobs::OneoffLease;

    /// A claimed totals scan of bucket `b`, and its run context.
    fn claimed_scan() -> (Arc<Mutex<JobsDb>>, JobRun, RunCtx) {
        claimed(ScanWhat::Totals)
    }

    /// A claimed `what` scan of bucket `b`, and its run context.
    fn claimed(what: ScanWhat) -> (Arc<Mutex<JobsDb>>, JobRun, RunCtx) {
        let db = JobsDb::in_memory("testpass").unwrap();
        let p = ScanParams::of("b", what);
        let json = serde_json::to_string(&p).unwrap();
        db.jobs()
            .oneoff_create_scoped(KIND, &p.scope(), LISTING, Some(&json), "admin", 1)
            .unwrap()
            .unwrap();
        let now = crate::replication::current_unix_seconds();
        let job = db
            .jobs()
            .oneoff_claim_next(None, "inst", now, 60)
            .unwrap()
            .expect("claim");
        let db = Arc::new(Mutex::new(db));
        let run = RunCtx::oneoff(
            db.clone(),
            job.id,
            OneoffLease {
                owner: "inst".into(),
                timing: LeaseTiming {
                    ttl_secs: 60,
                    heartbeat_secs: 1,
                },
                bucket: None,
            },
        );
        (db, job, run)
    }

    async fn row(db: &Arc<Mutex<JobsDb>>, id: i64) -> JobRun {
        db.lock().await.jobs().run(id).unwrap().unwrap()
    }

    /// A completed scan overwrites the usage counter, keeps its snapshots and
    /// settles its run with the counts.
    #[tokio::test]
    async fn a_completed_scan_overwrites_the_counter_and_keeps_its_snapshots() {
        let (state, _fake, _, usage) = counted_state().await;
        let engine = state.engine.load_full();
        crate::deltaglider::store_deltas(&engine, "r", 3).await;
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "r/notes.txt",
                b"plain",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        usage.apply_delta("b", 99, 1, 1);
        usage.flush_pending();
        let (db, job, run) = claimed_scan();
        run_scan(&state, &db, &run, &job).await.unwrap();
        let counter = usage.read("b").unwrap().unwrap();
        assert_eq!(counter.object_count, 4, "the scan replaced the counter");
        assert!(counter.last_scan_at.is_some());
        let kept = usage.snapshot("b", "").unwrap().unwrap();
        assert_eq!((kept.totals.user_visible_count(), kept.run_id), (4, job.id));
        assert!(kept.totals.reference_bytes > 0 && !kept.estimated);
        assert_eq!(
            usage.snapshot("b", "r/").unwrap().unwrap().totals,
            kept.totals
        );
        let r = row(&db, job.id).await;
        assert_eq!(r.status, RunStatus::Completed);
        assert_eq!(r.counters.processed, 4);
        assert_eq!(r.counters.bytes as u64, kept.totals.original_bytes);
        assert_eq!(r.counters.stored_bytes as u64, kept.totals.stored_bytes);
        assert!(r.counters.pages >= 1);
        assert!(r.note.unwrap().starts_with("4 objects,"));
    }

    /// Cockroach scan (accounting.md "Refresh saves HEAD-failure stubs"): a
    /// scan whose HEADs failed wrote the stored sizes of the deltas as their
    /// logical sizes, over a counter that was roughly right.
    #[tokio::test]
    async fn a_scan_that_cannot_read_sizes_keeps_the_counter() {
        let (state, fake, endpoint, usage) = counted_state().await;
        // Deltas this process never wrote: no listing-size cache entry and
        // no listing facts, so only a HEAD knows their logical size.
        for i in 0..5 {
            put_raw(&endpoint, &format!("x/build-{i}.zip.delta"), &[1u8; 100]).await;
        }
        usage.apply_delta("b", 5, 5_000_000, 500);
        usage.flush_pending();
        let before = usage.read("b").unwrap().unwrap();
        fake.fail("HEAD", "", 503, "SlowDown", u32::MAX);
        let (db, job, run) = claimed_scan();
        run_scan(&state, &db, &run, &job).await.unwrap();
        let after = usage.read("b").unwrap().unwrap();
        assert_eq!(
            (after.object_count, after.logical_bytes, after.stored_bytes),
            (
                before.object_count,
                before.logical_bytes,
                before.stored_bytes
            ),
            "an estimate overwrote the counter"
        );
        let kept = usage.snapshot("b", "").unwrap().unwrap();
        assert!(kept.estimated);
        assert_eq!(kept.totals.user_visible_count(), 5);
        assert!(row(&db, job.id).await.note.unwrap().contains("an estimate"));
    }

    /// Review A10: a failed listing fails the run with its error, and the
    /// previous result stays.
    #[tokio::test]
    async fn a_failed_listing_fails_the_run_and_keeps_the_previous_result() {
        let (state, fake, endpoint, usage) = counted_state().await;
        put_raw(&endpoint, "a.txt", b"x").await;
        let (db, job, run) = claimed_scan();
        run_scan(&state, &db, &run, &job).await.unwrap();
        let (db, job, run) = claimed_scan();
        put_raw(&endpoint, "b.txt", b"x").await;
        fake.fail("LIST", "", 500, "InternalError", u32::MAX);
        let stop = run_scan(&state, &db, &run, &job).await.unwrap_err();
        assert!(matches!(stop, Stop::Failed(_)), "{stop:?}");
        let kept = usage.snapshot("b", "").unwrap().unwrap();
        assert_eq!(
            kept.totals.user_visible_count(),
            1,
            "the previous result stays"
        );
    }

    /// A cancel of the run stops the walk mid-listing: the run ends as
    /// cancelled, no result is kept and the counter keeps its value.
    #[tokio::test]
    async fn a_cancel_stops_the_walk() {
        let (state, fake, endpoint, usage) = counted_state().await;
        put_raw(&endpoint, "a.txt", b"x").await;
        usage.apply_delta("b", 7, 70, 7);
        usage.flush_pending();
        fake.stall("LIST", "");
        let (db, job, mut run) = claimed_scan();
        run.control.watch(Duration::from_millis(20)).await;
        db.lock()
            .await
            .jobs()
            .oneoff_request_cancel(job.id)
            .unwrap();
        // The LIST never answers, so only a cancel can end the walk.
        let stop = tokio::time::timeout(Duration::from_secs(30), run_scan(&state, &db, &run, &job))
            .await
            .expect("the walk ran on")
            .unwrap_err();
        fake.release_stalls();
        assert!(matches!(stop, Stop::Cancelled), "{stop:?}");
        assert!(usage.snapshot("b", "").unwrap().is_none());
        assert_eq!(usage.read("b").unwrap().unwrap().object_count, 7);
    }

    /// A folder scan keeps the snapshots of its folder and leaves the
    /// census row alone; a quota scan writes a quiet row only.
    #[tokio::test]
    async fn a_folder_scan_keeps_its_snapshots_and_not_the_counter() {
        let (state, _fake, _, usage) = counted_state().await;
        let engine = state.engine.load_full();
        crate::deltaglider::store_deltas(&engine, "r/v1", 2).await;
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "top.txt",
                b"plain",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        usage.apply_delta("b", 40, 400, 40);
        usage.flush_pending();
        let db = JobsDb::in_memory("testpass").unwrap();
        let p = ScanParams {
            prefix: "r/".into(),
            ..ScanParams::of("b", ScanWhat::Totals)
        };
        let json = serde_json::to_string(&p).unwrap();
        db.jobs()
            .oneoff_create_scoped(KIND, &p.scope(), LISTING, Some(&json), "admin", 1)
            .unwrap()
            .unwrap();
        let now = crate::replication::current_unix_seconds();
        let job = db
            .jobs()
            .oneoff_claim_next(None, "inst", now, 60)
            .unwrap()
            .unwrap();
        let db = Arc::new(Mutex::new(db));
        let run = RunCtx::oneoff(
            db.clone(),
            job.id,
            OneoffLease {
                owner: "inst".into(),
                timing: LeaseTiming {
                    ttl_secs: 60,
                    heartbeat_secs: 1,
                },
                bucket: None,
            },
        );
        run_scan(&state, &db, &run, &job).await.unwrap();
        assert_eq!(
            usage
                .snapshot("b", "r/")
                .unwrap()
                .unwrap()
                .totals
                .delta_count,
            2
        );
        assert!(usage.snapshot("b", "r/v1/").unwrap().is_some());
        assert!(usage.snapshot("b", "").unwrap().is_none());
        let row = usage.read("b").unwrap().unwrap();
        assert_eq!((row.object_count, row.last_scan_at), (43, None), "{row:?}");
    }

    /// A compression-health scan keeps its report per bucket, apart from
    /// the totals, and settles its run with the listed keys and a note.
    #[tokio::test]
    async fn a_completed_efficiency_scan_keeps_its_report() {
        let (state, _fake, _, usage) = counted_state().await;
        let engine = state.engine.load_full();
        crate::deltaglider::store_deltas(&engine, "r", 3).await;
        usage.apply_delta("b", 7, 70, 7);
        usage.flush_pending();
        let before = usage.read("b").unwrap().unwrap().object_count;
        let (db, job, run) = claimed(ScanWhat::DeltaEfficiency);
        run_scan(&state, &db, &run, &job).await.unwrap();
        let db = db.lock().await;
        let kept: super::super::delta_efficiency::EfficiencyResponse =
            kept_result(&db, "b", ScanWhat::DeltaEfficiency).expect("the report is kept");
        assert_eq!(kept.reported_deltaspaces, 1, "{kept:?}");
        assert_eq!(kept.reports[0].deltas, 3, "{kept:?}");
        assert!(usage.snapshot("b", "").unwrap().is_none());
        let r = db.jobs().run(job.id).unwrap().unwrap();
        assert_eq!(r.status, RunStatus::Completed);
        assert!(r.counters.processed >= 3, "{:?}", r.counters);
        assert_eq!(
            r.note.as_deref(),
            Some("1 of 1 folder holds deltas; 0 need a new reference")
        );
        let after = usage.read("b").unwrap().unwrap().object_count;
        assert_eq!(after, before, "the counter is not its business");
    }

    /// A failed listing fails the compression-health run and keeps no report.
    #[tokio::test]
    async fn a_failed_efficiency_listing_fails_the_run() {
        let (state, fake, endpoint, _) = counted_state().await;
        put_raw(&endpoint, "a.txt", b"x").await;
        fake.fail("LIST", "", 503, "SlowDown", u32::MAX);
        let (db, job, run) = claimed(ScanWhat::DeltaEfficiency);
        let stop = run_scan(&state, &db, &run, &job).await.unwrap_err();
        assert!(
            matches!(stop, Stop::Failed(ref e) if !e.is_empty()),
            "{stop:?}"
        );
        let db = db.lock().await;
        assert!(
            kept_result::<super::super::delta_efficiency::EfficiencyResponse>(
                &db,
                "b",
                ScanWhat::DeltaEfficiency
            )
            .is_none()
        );
    }

    /// A cancel stops the compression-health walk mid-listing.
    #[tokio::test]
    async fn a_cancel_stops_the_efficiency_walk() {
        let (state, fake, endpoint, _) = counted_state().await;
        put_raw(&endpoint, "a.txt", b"x").await;
        fake.stall("LIST", "");
        let (db, job, mut run) = claimed(ScanWhat::DeltaEfficiency);
        run.control.watch(Duration::from_millis(20)).await;
        db.lock()
            .await
            .jobs()
            .oneoff_request_cancel(job.id)
            .unwrap();
        // The LIST never answers, so only a cancel can end the walk.
        let stop = tokio::time::timeout(Duration::from_secs(30), run_scan(&state, &db, &run, &job))
            .await
            .expect("the walk ran on")
            .unwrap_err();
        fake.release_stalls();
        assert!(matches!(stop, Stop::Cancelled), "{stop:?}");
    }
}
