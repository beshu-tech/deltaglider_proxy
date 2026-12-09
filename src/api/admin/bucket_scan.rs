// SPDX-License-Identifier: BUSL-1.1

//! The `scan` job kind: a walk of one whole bucket. `what` names the
//! result: `totals` (objects, original and stored bytes, references
//! included) or `delta_efficiency` (the compression health of each folder).
//!
//! `POST /jobs {kind: "scan", params: {bucket, what}}` queues the run, or
//! joins the active scan of that bucket and `what`. The maintenance worker
//! claims it in the parallel lane, holds its lease
//! (`_dgp/leases/scan/<what>:<bucket>` with a coordination bucket) and stops
//! it through its `Control`. The run row carries the running counts. A
//! completed run keeps its result per bucket and `what` in `scan_results`
//! (`JobStore`): the dashboard reads the totals through
//! `GET /diagnostics/scan/status`, the compression-health panel reads its
//! result through `GET /diagnostics/delta-efficiency`. A cancelled or failed
//! run keeps the previous result.
//!
//! A totals scan is also THE usage Refresh (`POST /usage/refresh` starts or
//! joins it): a completed scan whose sizes are all known overwrites the
//! bucket's usage counter. An `estimated` scan (some size unknown) never does.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::Json;
use chrono::{DateTime, Utc};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tracing::{info, warn};

use super::extract::AdminQuery;
use super::path_guard::AdminBucket;
use super::{AdminError, AdminState};
use crate::api::handlers::AppState;
use crate::config_db::job_store::{JobRun, RunCounters, RunStatus};
use crate::config_db::JobsDb;
use crate::jobs::{Kind, RunCtx, Stop};

/// The job kind word (`job_runs.kind`).
pub const KIND: &str = "scan";

/// The phase of a running scan.
const LISTING: &str = "listing";

/// How often a running scan writes its counts to its run row and reads its
/// stop requests.
const FLUSH_EVERY: Duration = Duration::from_millis(250);

/// What a scan collects.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanWhat {
    /// Objects, original bytes and stored bytes of the whole bucket.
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

/// The `params` of a scan job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScanParams {
    pub bucket: String,
    #[serde(default)]
    pub what: ScanWhat,
}

impl ScanParams {
    /// The shared lease of the run, and the `$.scan` field of its scope:
    /// one active scan per bucket and what it collects.
    pub fn lease_key(&self) -> String {
        format!("{}:{}", self.what.as_str(), self.bucket)
    }

    fn scope(&self) -> String {
        serde_json::json!({
            "bucket": self.bucket,
            "what": self.what,
            "scan": self.lease_key(),
        })
        .to_string()
    }
}

pub fn parse_params(p: Option<&str>) -> Result<ScanParams, String> {
    serde_json::from_str(p.ok_or("the scan job has no params")?)
        .map_err(|e| format!("bad scan params: {e}"))
}

/// The kept result of a completed totals scan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanResult {
    pub bucket: String,
    pub total_objects: u64,
    pub total_original_bytes: u64,
    pub total_stored_bytes: u64,
    /// Bytes of the `reference.bin` files; included in `total_stored_bytes`.
    pub total_reference_bytes: u64,
    pub savings_percentage: f64,
    pub started_at: DateTime<Utc>,
    pub completed_at: DateTime<Utc>,
    pub duration_ms: u64,
    /// Some objects counted their stored size: their logical size was not
    /// known and a HEAD did not answer. The usage counter kept its value.
    pub estimated: bool,
    /// The scan run that made it (`maintenance:<job_id>` in the jobs API).
    pub job_id: i64,
}

/// The counts of an active scan, from its run row.
#[derive(Debug, Clone, Serialize)]
pub struct ScanProgress {
    pub bucket: String,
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
fn progress_of(run: &JobRun, bucket: &str) -> ScanProgress {
    let c = &run.counters;
    let at = run.started_at.unwrap_or(run.created_at);
    ScanProgress {
        bucket: bucket.to_string(),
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

/// PURE: the note of a completed scan.
fn result_note(r: &ScanResult) -> String {
    let objects = format!(
        "{} {}",
        r.total_objects,
        if r.total_objects == 1 {
            "object"
        } else {
            "objects"
        }
    );
    if r.estimated {
        format!("{objects}; an estimate: some sizes could not be read, so the usage counter kept its value")
    } else {
        format!("{objects}, {:.1}% saved", r.savings_percentage)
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
}

/// Kind `scan`: queue a scan of the bucket, or join its active one.
pub(crate) async fn start_scan(
    state: &Arc<AdminState>,
    headers: &HeaderMap,
    req: StartScan,
) -> Result<(StatusCode, Json<super::objects::JobStarted>), AdminError> {
    let bucket = req.bucket.admit(state)?.into_string();
    let params = ScanParams {
        bucket,
        what: req.what,
    };
    let id = start_or_join(state, headers, &params).await?;
    Ok(super::objects::JobStarted::accepted(id))
}

/// THE start of a scan (the job start and the usage Refresh): the id of
/// the active scan of the same bucket and `what`, else of a new one. The
/// check and the insert run under one lock of the jobs DB.
async fn start_or_join(
    state: &Arc<AdminState>,
    headers: &HeaderMap,
    params: &ScanParams,
) -> Result<i64, AdminError> {
    let plane = state.job_plane()?;
    let key = params.lease_key();
    let id = {
        let db = plane.db.lock().await;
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
                "admin",
                crate::replication::current_unix_seconds(),
            )?
            .ok_or_else(|| AdminError::conflict("the scan could not be queued"))?
    };
    crate::maintenance::wake_workers(&state.s3_state.maintenance_notify);
    crate::audit::audit_log("bucket_scan", "admin", &key, headers, &params.bucket, "");
    info!("Bucket scan queued: '{}' job #{id}", params.bucket);
    Ok(id)
}

/// How a scan that a Refresh waited for ended.
pub(crate) enum ScanEnd {
    Completed(Option<ScanResult>),
    Failed(String),
}

/// Start or join the totals scan of `bucket` and wait for its end (the
/// usage Refresh). The scan runs on the worker: a caller that goes away
/// does not stop it.
pub(crate) async fn run_to_end(
    state: &Arc<AdminState>,
    headers: &HeaderMap,
    bucket: &str,
) -> Result<ScanEnd, AdminError> {
    let params = ScanParams {
        bucket: bucket.to_string(),
        what: ScanWhat::Totals,
    };
    let id = start_or_join(state, headers, &params).await?;
    let db = state.job_plane()?.db.clone();
    loop {
        let run = db.lock().await.jobs().run(id)?;
        match run {
            Some(r) if r.status.is_active() => tokio::time::sleep(FLUSH_EVERY).await,
            Some(r) if r.status == RunStatus::Completed => {
                let db = db.lock().await;
                return Ok(ScanEnd::Completed(kept_result(
                    &db,
                    bucket,
                    ScanWhat::Totals,
                )));
            }
            Some(r) => {
                return Ok(ScanEnd::Failed(r.note.unwrap_or_else(|| {
                    format!("the scan ended as {}", r.status.as_str())
                })))
            }
            None => return Ok(ScanEnd::Failed("the scan run was removed".into())),
        }
    }
}

// ─── The run ─────────────────────────────────────────────────────────

/// Run scan job `job` to its end. A completed run keeps its result and
/// settles its row itself (the note is the summary); every other end goes
/// back to the worker as a [`Stop`].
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
        ScanWhat::Totals => run_totals(state, db, run, job, &params.bucket).await,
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

/// The result a completed scan keeps.
struct Kept<'a, R> {
    what: ScanWhat,
    result: &'a R,
    completed_at: DateTime<Utc>,
}

/// Keep `kept` as the result of `bucket` and settle the run as completed
/// with `final_counters` and `note`.
async fn complete<R: Serialize>(
    db: &Arc<Mutex<JobsDb>>,
    job: &JobRun,
    bucket: &str,
    kept: Kept<'_, R>,
    final_counters: &RunCounters,
    note: &str,
) -> Result<(), Stop> {
    let Kept {
        what,
        result,
        completed_at,
    } = kept;
    let json = serde_json::to_string(result)
        .map_err(|e| format!("could not serialize the scan result: {e}"))?;
    let db = db.lock().await;
    let jobs = db.jobs();
    jobs.scan_result_save(
        bucket,
        what.as_str(),
        job.id,
        completed_at.timestamp(),
        &json,
    )
    .map_err(|e| Stop::FailedTransient(format!("could not keep the scan result: {e}")))?;
    let _ = jobs.oneoff_update_progress(job.id, LISTING, final_counters, None);
    jobs.oneoff_finish(job.id, RunStatus::Completed, Some(note))
        .map_err(|e| Stop::FailedTransient(format!("could not settle the scan run: {e}")))?;
    Ok(())
}

/// The totals scan of `bucket`.
async fn run_totals(
    state: &Arc<AppState>,
    db: &Arc<Mutex<JobsDb>>,
    run: &RunCtx,
    job: &JobRun,
    bucket: &str,
) -> Result<(), Stop> {
    let started_at = Utc::now();
    let started = std::time::Instant::now();
    // The ticket marks the scan start: a write that lands while the scan
    // runs is kept on top of the scan result (H14b).
    let usage = state.bucket_usage.clone();
    let ticket = usage.as_deref().map(|u| u.begin_scan(bucket));
    let latest = Arc::new(parking_lot::Mutex::new(None::<RunCounters>));
    let opts = super::savings::TotalsScanOpts {
        prefix: "",
        key_cap: None,
        ref_limit: None,
        head_unknown: true,
        folder_totals: false,
        cancel: None,
    };
    let on_page = {
        let latest = latest.clone();
        move |t: &crate::deltaglider::SavingsTotals, pages: u32, _more: bool| {
            *latest.lock() = Some(counters(
                t.user_visible_count(),
                t.original_bytes,
                t.stored_bytes,
                pages,
            ));
        }
    };
    let walk = super::savings::scan_totals(state, bucket, opts, on_page);
    let scan = match drive(db, run, job.id, walk, || latest.lock().take()).await? {
        Ok(s) => s,
        Err(e) => {
            return Err(Stop::Failed(match e {
                super::savings::TotalsScanError::Failed(e) => e,
                super::savings::TotalsScanError::Cancelled => {
                    "the scan stopped before its end".into()
                }
            }))
        }
    };
    // A cancel that landed after the walk's last check still wins, before
    // the usage counter changes.
    run.control.check().await?;
    let totals = scan.totals;
    if let (Some(usage), Some(ticket)) = (usage.as_deref(), ticket) {
        if scan.estimated {
            // An estimate never replaces the counter: the ticket drops.
            warn!("Bucket scan of '{bucket}' is an estimate (unknown object sizes); the usage counter is kept");
        } else {
            usage
                .overwrite_from_scan(ticket, &totals, crate::replication::current_unix_seconds())
                .map_err(|e| Stop::Failed(format!("usage counter: {e}")))?;
        }
    }
    let completed_at = Utc::now();
    let result = ScanResult {
        bucket: bucket.to_string(),
        total_objects: totals.user_visible_count(),
        total_original_bytes: totals.original_bytes,
        total_stored_bytes: totals.stored_bytes,
        total_reference_bytes: totals.reference_bytes,
        savings_percentage: totals.savings_percentage().unwrap_or(0.0),
        started_at,
        completed_at,
        duration_ms: started.elapsed().as_millis() as u64,
        estimated: scan.estimated,
        job_id: job.id,
    };
    let pages = latest.lock().take().map_or(job.counters.pages, |c| c.pages);
    let last = counters(
        result.total_objects,
        result.total_original_bytes,
        result.total_stored_bytes,
        pages.clamp(0, i64::from(u32::MAX)) as u32,
    );
    let note = result_note(&result);
    let kept = Kept {
        what: ScanWhat::Totals,
        result: &result,
        completed_at,
    };
    complete(db, job, bucket, kept, &last, &note).await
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
    let kept = Kept {
        what: ScanWhat::DeltaEfficiency,
        result: &result,
        completed_at: result.computed_at,
    };
    complete(db, job, bucket, kept, &last, &note).await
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

/// The newest run of a bucket's scan, for a client that follows one.
#[derive(Debug, Serialize)]
pub struct RunRef {
    pub job_id: i64,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// PURE: one bucket's status: `running` while a scan is active, else
/// `done` with the kept result, else `idle`. `last_run` is the newest run.
fn bucket_status(
    bucket: &str,
    run: Option<&JobRun>,
    kept: Option<ScanResult>,
) -> serde_json::Value {
    let mut body = match (run.filter(|r| r.status.is_active()), kept) {
        (Some(active), _) => {
            let mut v = serde_json::to_value(progress_of(active, bucket)).unwrap_or_default();
            v["state"] = "running".into();
            v
        }
        (None, Some(result)) => {
            let mut v = serde_json::to_value(result).unwrap_or_default();
            v["state"] = "done".into();
            v
        }
        (None, None) => serde_json::json!({ "state": "idle", "bucket": bucket }),
    };
    if let Some(r) = run {
        body["last_run"] = serde_json::to_value(RunRef {
            job_id: r.id,
            status: r.status.as_str().to_string(),
            note: r.note.clone(),
        })
        .unwrap_or_default();
    }
    body
}

/// `GET /diagnostics/scan/status` with no bucket.
#[derive(Serialize)]
pub struct AllStatusResponse {
    /// The kept result of each bucket.
    pub buckets: HashMap<String, ScanResult>,
    /// The buckets with an active scan, with its counts.
    pub running: HashMap<String, ScanProgress>,
}

#[derive(Deserialize)]
pub struct OptionalBucketQuery {
    pub bucket: Option<AdminBucket>,
}

/// `GET /_/api/admin/diagnostics/scan/status[?bucket=X]`: one bucket's
/// status, or every kept result and every active scan.
pub async fn get_scan_status(
    State(state): State<Arc<AdminState>>,
    AdminQuery(q): AdminQuery<OptionalBucketQuery>,
) -> Result<axum::response::Response, AdminError> {
    let what = ScanWhat::Totals;
    if let Some(bucket) = q.bucket {
        let bucket = bucket.admit(&state)?;
        let Some(db) = &state.jobs_db else {
            return Ok(Json(bucket_status(&bucket, None, None)).into_response());
        };
        let db = db.lock().await;
        let key = ScanParams {
            bucket: bucket.to_string(),
            what,
        }
        .lease_key();
        let run = db.jobs().oneoff_latest_by(Kind::Scan, &key, false)?;
        let kept = kept_result(&db, &bucket, what);
        return Ok(Json(bucket_status(&bucket, run.as_ref(), kept)).into_response());
    }
    let mut all = AllStatusResponse {
        buckets: HashMap::new(),
        running: HashMap::new(),
    };
    if let Some(db) = &state.jobs_db {
        // The coordination bucket stays out of sight (review B3).
        let engine = state.s3_state.engine.load();
        let registry = engine.bucket_policy_registry();
        let db = db.lock().await;
        for row in db.jobs().scan_results(what.as_str())? {
            if registry.is_reserved(&row.bucket) {
                continue;
            }
            if let Ok(r) = serde_json::from_str::<ScanResult>(&row.result_json) {
                all.buckets.insert(row.bucket, r);
            }
        }
        for run in db.jobs().oneoff_active_of_kind(Kind::Scan)? {
            match parse_params(run.params.as_deref()) {
                Ok(p) if p.what == what && !registry.is_reserved(&p.bucket) => {
                    all.running
                        .insert(p.bucket.clone(), progress_of(&run, &p.bucket));
                }
                _ => {}
            }
        }
    }
    Ok(Json(all).into_response())
}

// ─── Tests ───────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn run(status: RunStatus) -> JobRun {
        let mut r = JobRun::oneoff_for_test(KIND, "releases", status, LISTING);
        r.counters = counters(3, 300, 30, 2);
        r.started_at = Some(1_700_000_000);
        r.note = Some("why".into());
        r
    }

    fn result(n: u64) -> ScanResult {
        ScanResult {
            bucket: "releases".into(),
            total_objects: n,
            total_original_bytes: 10 * n,
            total_stored_bytes: n,
            total_reference_bytes: 0,
            savings_percentage: 90.0,
            started_at: Utc::now(),
            completed_at: Utc::now(),
            duration_ms: 0,
            estimated: false,
            job_id: 7,
        }
    }

    #[test]
    fn the_kind_word_is_the_kind() {
        assert_eq!(Kind::Scan.as_str(), KIND);
        let p = parse_params(Some(r#"{"bucket":"releases"}"#)).unwrap();
        assert_eq!(p.what, ScanWhat::Totals);
        assert_eq!(p.lease_key(), "totals:releases");
        let scope: serde_json::Value = serde_json::from_str(&p.scope()).unwrap();
        assert_eq!(scope["bucket"], "releases");
        assert_eq!(scope["scan"], "totals:releases");
        assert!(parse_params(Some(r#"{"bucket":"b","what":"all"}"#)).is_err());
        assert!(parse_params(Some(r#"{"bucket":"b","x":1}"#)).is_err());
    }

    /// While a scan is active the bucket shows its counts; once it ended,
    /// the kept result (a cancelled or failed run keeps the previous one).
    #[test]
    fn a_bucket_shows_the_active_scan_else_the_kept_result() {
        for st in [RunStatus::Queued, RunStatus::Running, RunStatus::Cancelling] {
            let v = bucket_status("releases", Some(&run(st)), Some(result(9)));
            assert_eq!(v["state"], "running", "{st}");
            assert_eq!(v["objects"], 3);
            assert_eq!(v["original_bytes"], 300);
            assert_eq!(v["stored_bytes"], 30);
            assert_eq!(v["pages_done"], 2);
            assert_eq!(v["status"], st.as_str());
            assert_eq!(v["last_run"]["job_id"], 1);
        }
        for st in [
            RunStatus::Completed,
            RunStatus::Failed,
            RunStatus::Cancelled,
        ] {
            let v = bucket_status("releases", Some(&run(st)), Some(result(9)));
            assert_eq!(v["state"], "done", "{st}");
            assert_eq!(v["total_objects"], 9);
            assert_eq!(v["last_run"]["status"], st.as_str());
            assert_eq!(v["last_run"]["note"], "why");
        }
        let v = bucket_status("releases", Some(&run(RunStatus::Failed)), None);
        assert_eq!(v["state"], "idle");
        assert_eq!(v["last_run"]["status"], "failed");
        let v = bucket_status("releases", None, None);
        assert_eq!(
            v,
            serde_json::json!({"state": "idle", "bucket": "releases"})
        );
    }

    #[test]
    fn the_note_says_when_the_result_is_an_estimate() {
        assert_eq!(result_note(&result(1)), "1 object, 90.0% saved");
        let mut r = result(4);
        r.estimated = true;
        assert!(result_note(&r).starts_with("4 objects; an estimate"));
    }

    // ── The run, on a fake S3 ──

    use crate::config_sections::LeaseTiming;
    use crate::jobs::OneoffLease;
    use crate::usage_scanner::test_support::{counted_state, put_raw};

    /// A claimed totals scan of bucket `b`, and its run context.
    fn claimed_scan() -> (Arc<Mutex<JobsDb>>, JobRun, RunCtx) {
        claimed(ScanWhat::Totals)
    }

    /// A claimed `what` scan of bucket `b`, and its run context.
    fn claimed(what: ScanWhat) -> (Arc<Mutex<JobsDb>>, JobRun, RunCtx) {
        let db = JobsDb::in_memory("testpass").unwrap();
        let p = ScanParams {
            bucket: "b".into(),
            what,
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

    /// A completed scan overwrites the usage counter, keeps its result and
    /// settles its run with the counts.
    #[tokio::test]
    async fn a_completed_scan_overwrites_the_counter_and_keeps_its_result() {
        let (state, _fake, _, usage) = counted_state().await;
        let engine = state.engine.load_full();
        crate::deltaglider::store_deltas(&engine, "r", 3).await;
        engine
            .store("b", "r/notes.txt", b"plain", None, Default::default())
            .await
            .unwrap();
        usage.apply_delta("b", 99, 1, 1);
        usage.flush_pending();
        let (db, job, run) = claimed_scan();
        run_scan(&state, &db, &run, &job).await.unwrap();
        let counter = usage.read("b").unwrap().unwrap();
        assert_eq!(counter.object_count, 4, "the scan replaced the counter");
        let kept = kept_result::<ScanResult>(&*db.lock().await, "b", ScanWhat::Totals).unwrap();
        assert_eq!((kept.total_objects, kept.job_id), (4, job.id));
        assert!(kept.total_reference_bytes > 0 && !kept.estimated);
        let r = row(&db, job.id).await;
        assert_eq!(r.status, RunStatus::Completed);
        assert_eq!(r.counters.processed, 4);
        assert_eq!(r.counters.bytes as u64, kept.total_original_bytes);
        assert_eq!(r.counters.stored_bytes as u64, kept.total_stored_bytes);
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
        let kept = kept_result::<ScanResult>(&*db.lock().await, "b", ScanWhat::Totals).unwrap();
        assert!(kept.estimated);
        assert_eq!(kept.total_objects, 5);
        assert!(row(&db, job.id).await.note.unwrap().contains("an estimate"));
    }

    /// Review A10: a failed listing fails the run with its error, and the
    /// previous result stays.
    #[tokio::test]
    async fn a_failed_listing_fails_the_run_and_keeps_the_previous_result() {
        let (state, fake, endpoint, _) = counted_state().await;
        put_raw(&endpoint, "a.txt", b"x").await;
        let (db, job, run) = claimed_scan();
        db.lock()
            .await
            .jobs()
            .scan_result_save(
                "b",
                "totals",
                0,
                1,
                &serde_json::to_string(&result(9)).unwrap(),
            )
            .unwrap();
        fake.fail("LIST", "", 500, "InternalError", u32::MAX);
        let stop = run_scan(&state, &db, &run, &job).await.unwrap_err();
        assert!(matches!(stop, Stop::Failed(_)), "{stop:?}");
        let kept = kept_result::<ScanResult>(&*db.lock().await, "b", ScanWhat::Totals).unwrap();
        assert_eq!(kept.total_objects, 9, "the previous result stays");
    }

    /// A cancel of the run stops the walk mid-listing: the run ends as
    /// cancelled, no result is kept and the counter keeps its value.
    #[tokio::test]
    async fn a_cancel_stops_the_walk() {
        let (state, fake, endpoint, usage) = counted_state().await;
        put_raw(&endpoint, "a.txt", b"x").await;
        usage.apply_delta("b", 7, 70, 7);
        usage.flush_pending();
        fake.set_delay_ms("LIST", 2_000);
        let (db, job, mut run) = claimed_scan();
        run.control.watch(Duration::from_millis(20)).await;
        db.lock()
            .await
            .jobs()
            .oneoff_request_cancel(job.id)
            .unwrap();
        let at = std::time::Instant::now();
        let stop = run_scan(&state, &db, &run, &job).await.unwrap_err();
        assert!(matches!(stop, Stop::Cancelled), "{stop:?}");
        assert!(
            at.elapsed() < Duration::from_millis(1_500),
            "the walk ran on"
        );
        assert!(kept_result::<ScanResult>(&*db.lock().await, "b", ScanWhat::Totals).is_none());
        assert_eq!(usage.read("b").unwrap().unwrap().object_count, 7);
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
        assert!(kept_result::<ScanResult>(&db, "b", ScanWhat::Totals).is_none());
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
        fake.set_delay_ms("LIST", 2_000);
        let (db, job, mut run) = claimed(ScanWhat::DeltaEfficiency);
        run.control.watch(Duration::from_millis(20)).await;
        db.lock()
            .await
            .jobs()
            .oneoff_request_cancel(job.id)
            .unwrap();
        let at = std::time::Instant::now();
        let stop = run_scan(&state, &db, &run, &job).await.unwrap_err();
        assert!(matches!(stop, Stop::Cancelled), "{stop:?}");
        assert!(
            at.elapsed() < Duration::from_millis(1_500),
            "the walk ran on"
        );
    }
}
