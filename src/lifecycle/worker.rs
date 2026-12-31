// SPDX-License-Identifier: BUSL-1.1

//! Lifecycle execution through the DeltaGlider engine.

use super::planner::{
    earlier_due, lifecycle_prefix, plan_object, plan_retain_newest, rule_selector, selector_skip,
    Candidate, Decision, PlannedLifecycleAction, QualifySpec, SkipReason,
};
use super::LifecycleRunTotals;
use crate::config_db::job_store::{FailureInsert, RuleKind, RunStatus};
use crate::config_db::JobsDb;
use crate::config_sections::{
    chrono_duration_setting, LifecycleAction, LifecycleRetainNewestAction, LifecycleRule,
};
use crate::deltaglider::{DeleteHooks, DeleteItem, DeleteOutcome, DynEngine};
use crate::event_outbox::{EventKind, EventSource, NewEvent};
use crate::jobs::{
    Control, Gate, ListError, ObjectWalk, OnBudget, Page, RuleLease, RunCtx, Stop, WalkStep,
};
use crate::transfer::{ObjectTransferRequest, TransferProvenance, LIFECYCLE_RULE_METADATA_KEY};
use chrono::{Duration as ChronoDuration, Utc};
use serde::Serialize;
use std::sync::Arc;
use tokio::sync::Mutex;
use tracing::{debug, info, warn};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PreviewObject {
    pub bucket: String,
    pub key: String,
    pub action: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destination_bucket: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destination_key: Option<String>,
    pub delete_source_after_success: bool,
    pub created_at: String,
    /// Logical (uncompressed) size.
    pub size: u64,
    /// Bytes on the backend: a delta is much smaller than `size`.
    pub stored_size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LifecycleFailure {
    pub key: String,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct LifecycleRunOutcome {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<i64>,
    pub rule_name: String,
    pub status: String,
    pub objects_scanned: i64,
    pub objects_affected: i64,
    pub objects_skipped: i64,
    pub bytes_affected: i64,
    pub errors: i64,
    /// retain-newest only: candidates excluded by `qualify` (too small / too
    /// young) — never kept, never deleted. Default 0 for age rules.
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub objects_ignored: i64,
    /// retain-newest only: candidates spared by `protect_younger_than` this run.
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub objects_protected: i64,
    /// Of `objects_skipped`: kept out of the rule by an include/exclude
    /// glob, an internal key or a folder marker.
    #[serde(default)]
    pub objects_excluded: i64,
    /// Of `objects_skipped`: not old enough yet.
    #[serde(default)]
    pub objects_not_due: i64,
    /// Of `objects_affected`: deleted (a preview: would delete).
    #[serde(default)]
    pub objects_deleted: i64,
    /// Of `objects_affected`: transitioned, and the source deleted.
    #[serde(default)]
    pub objects_moved: i64,
    /// Of `objects_affected`: transitioned, and the source kept.
    #[serde(default)]
    pub objects_copied: i64,
    /// Bytes on the backend of the affected objects (`bytes_affected` is
    /// their logical size). Deltas make it much smaller.
    #[serde(default)]
    pub stored_bytes_affected: i64,
    pub candidates: Vec<PreviewObject>,
    pub failures: Vec<LifecycleFailure>,
    /// Writes (copies and deletes) tried and failed so far: a run whose
    /// first writes all fail stops early.
    #[serde(skip)]
    pub(crate) write_attempts: i64,
    #[serde(skip)]
    pub(crate) write_failures: i64,
    /// A preview only: when the walk that answers ended (RFC 3339). A
    /// preview can answer from an earlier walk, so the GUI shows this,
    /// not the time it received the answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computed_at: Option<String>,
    /// The earliest moment (RFC 3339) at which a scanned object that the
    /// rule does not match now will match: its `created_at` plus
    /// `expire_after`. Absent when no scanned object will ever match, and
    /// for a rule without an age condition (retain-newest).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_due_at: Option<String>,
}

fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

impl LifecycleRunOutcome {
    /// The totals of the run-history row.
    pub(crate) fn totals(&self) -> LifecycleRunTotals {
        LifecycleRunTotals {
            objects_scanned: self.objects_scanned,
            objects_affected: self.objects_affected,
            objects_skipped: self.objects_skipped,
            bytes_affected: self.bytes_affected,
            errors: self.errors,
            objects_deleted: self.objects_deleted,
            objects_moved: self.objects_moved,
            objects_copied: self.objects_copied,
            objects_excluded: self.objects_excluded,
            objects_not_due: self.objects_not_due,
        }
    }
}

/// How many writes a run tries before it judges them: when the first
/// [`EARLY_STOP_WRITES`] copies and deletes ALL failed, the destination or
/// the backend is broken, and going on only repeats the same error for
/// every object of the scope.
const EARLY_STOP_WRITES: i64 = 20;

/// PURE: must the run stop because every write so far failed?
fn every_write_failing(attempts: i64, failures: i64) -> bool {
    attempts >= EARLY_STOP_WRITES && failures == attempts
}

/// The failure a run records when it stops because every write failed.
fn every_write_failed_message(attempts: i64, last: Option<&LifecycleFailure>) -> String {
    let last = last.map_or_else(String::new, |f| {
        if f.key.is_empty() {
            format!(" The last error: {}", f.error)
        } else {
            format!(" The last error ({}): {}", f.key, f.error)
        }
    });
    format!(
        "The run stopped early: all of its first {attempts} writes failed, so the \
         destination or the backend cannot accept writes. Fix that, then run the rule \
         again.{last}"
    )
}

/// How long a preview answers again without a new walk of the rule's
/// scope.
const PREVIEW_TTL: std::time::Duration = std::time::Duration::from_secs(60);

/// One preview: the walk (shared by every caller that asks while it runs)
/// and, once it ended, when.
type PreviewCell =
    Arc<tokio::sync::OnceCell<(std::time::Instant, Result<LifecycleRunOutcome, String>)>>;

/// What a preview answers for: rule name, rule definition, candidate cap
/// and engine.
type PreviewKey = (String, String, usize, usize);

/// The previews of the last [`PREVIEW_TTL`], each with the live counters
/// of its walk.
static PREVIEWS: std::sync::Mutex<Vec<(PreviewKey, PreviewCell, Arc<PreviewProgress>)>> =
    std::sync::Mutex::new(Vec::new());

/// The live counters of a preview walk, updated after each page, so the
/// GUI can show the walk advance while the preview request waits.
#[derive(Debug, Default)]
struct PreviewProgress {
    /// A walk runs now. A walk whose request went away stops (its future
    /// is dropped) and a later request starts it again, so this is not
    /// the same as "the cell has no result yet".
    running: std::sync::atomic::AtomicBool,
    /// When the running walk started (Unix milliseconds).
    started_ms: std::sync::atomic::AtomicI64,
    scanned: std::sync::atomic::AtomicI64,
    affected: std::sync::atomic::AtomicI64,
}

/// Marks a walk as running until it ends or its future is dropped.
struct WalkRunning<'a>(&'a PreviewProgress);

impl Drop for WalkRunning<'_> {
    fn drop(&mut self) {
        self.0
            .running
            .store(false, std::sync::atomic::Ordering::Relaxed);
    }
}

impl PreviewProgress {
    /// Start a walk: counters from zero, running until the guard drops.
    fn start(&self) -> WalkRunning<'_> {
        use std::sync::atomic::Ordering::Relaxed;
        self.scanned.store(0, Relaxed);
        self.affected.store(0, Relaxed);
        self.started_ms
            .store(Utc::now().timestamp_millis(), Relaxed);
        self.running.store(true, Relaxed);
        WalkRunning(self)
    }

    /// Publish the counters of the walk so far.
    fn publish(&self, out: &LifecycleRunOutcome) {
        use std::sync::atomic::Ordering::Relaxed;
        self.scanned.store(out.objects_scanned, Relaxed);
        self.affected.store(out.objects_affected, Relaxed);
    }
}

/// `GET /jobs/lifecycle:<rule>/preview`: the preview walk of a rule that
/// runs now, if any.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PreviewStatus {
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    pub objects_scanned: i64,
    /// Matches so far. A retain-newest rule knows its matches only at the
    /// end of the walk, so this stays 0 for it while the walk runs.
    pub objects_affected: i64,
}

/// The progress of the running preview walk of `rule_name`. When several
/// walks of the rule run (an edit of its definition while one walks), the
/// newest one answers.
pub fn preview_status(rule_name: &str) -> PreviewStatus {
    use std::sync::atomic::Ordering::Relaxed;
    let previews = PREVIEWS.lock().unwrap_or_else(|e| e.into_inner());
    previews
        .iter()
        .filter(|((name, ..), _, progress)| name == rule_name && progress.running.load(Relaxed))
        .map(|(_, _, progress)| progress)
        .max_by_key(|progress| progress.started_ms.load(Relaxed))
        .map_or(
            PreviewStatus {
                running: false,
                started_at: None,
                objects_scanned: 0,
                objects_affected: 0,
            },
            |progress| PreviewStatus {
                running: true,
                started_at: chrono::DateTime::from_timestamp_millis(
                    progress.started_ms.load(Relaxed),
                )
                .map(|at| at.to_rfc3339()),
                objects_scanned: progress.scanned.load(Relaxed),
                objects_affected: progress.affected.load(Relaxed),
            },
        )
}

/// The read-only estimate of a run of `rule`. The Jobs drawer asks for it
/// when it opens the Preview tab and again in the Run-now confirmation,
/// and each request walked the whole scope (a HEAD per delta). A preview
/// of the same definition on the same engine now answers from the last
/// walk for a minute (`PREVIEW_TTL`), and callers that ask while a walk runs wait
/// for that walk instead of starting another. A run of the rule drops its
/// previews. The run itself reuses the preview's metadata (the scan
/// cache), so Run-now right after a preview sends no HEAD for an object
/// that did not change.
///
/// `fresh` (the GUI's "Refresh preview"): never answer from a walk that
/// already ended; a walk that is still running is joined, not doubled.
pub async fn preview_rule(
    jobs_db: Option<Arc<Mutex<JobsDb>>>,
    engine: &Arc<DynEngine>,
    rule: &LifecycleRule,
    max_candidates: usize,
    fresh: bool,
) -> Result<LifecycleRunOutcome, String> {
    let key = (
        rule.name.clone(),
        serde_json::to_string(rule).unwrap_or_default(),
        max_candidates,
        Arc::as_ptr(engine) as usize,
    );
    let (cell, progress) = {
        let mut previews = PREVIEWS.lock().unwrap_or_else(|e| e.into_inner());
        previews.retain(|(k, cell, _)| {
            cell.get().is_none_or(|(at, result)| {
                result.is_ok() && at.elapsed() < PREVIEW_TTL && !(fresh && *k == key)
            })
        });
        match previews.iter().find(|(k, ..)| *k == key) {
            Some((_, cell, progress)) => (cell.clone(), progress.clone()),
            None => {
                let cell = PreviewCell::default();
                let progress = Arc::new(PreviewProgress::default());
                previews.push((key, cell.clone(), progress.clone()));
                (cell, progress)
            }
        }
    };
    let (_, result) = cell
        .get_or_init(|| async {
            let _running = progress.start();
            // Preview never writes → no maintenance gate needed.
            let result = run_or_preview(
                None,
                jobs_db,
                engine,
                rule,
                max_candidates,
                false,
                None,
                None,
                Some(&progress),
            )
            .await
            .map(|mut out| {
                out.computed_at = Some(chrono::Utc::now().to_rfc3339());
                out
            });
            (std::time::Instant::now(), result)
        })
        .await;
    result.clone()
}

/// Drop the previews of `rule_name`: a run changed what they show.
fn forget_previews(rule_name: &str) {
    let mut previews = PREVIEWS.lock().unwrap_or_else(|e| e.into_inner());
    previews.retain(|((name, ..), ..)| name != rule_name);
}

/// How often a running rule run reads its stop requests (pause, kill).
const STOP_POLL: std::time::Duration = std::time::Duration::from_millis(250);

/// How often a running run writes its counters to its row between pages.
const PROGRESS_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

#[allow(clippy::too_many_arguments)]
pub async fn run_rule(
    db: Arc<Mutex<JobsDb>>,
    engine: &Arc<DynEngine>,
    rule: &LifecycleRule,
    max_failures_retained: u32,
    triggered_by: &str,
    next_due_delay_secs: i64,
    lease: Option<RuleLease>,
    write_gate: Option<Arc<crate::maintenance::gate::WriteGate>>,
) -> Result<LifecycleRunOutcome, String> {
    let run_id = begin_run(&db, rule, triggered_by).await?;
    run_begun_rule(
        db,
        engine,
        rule,
        max_failures_retained,
        run_id,
        next_due_delay_secs,
        lease,
        write_gate,
    )
    .await
}

/// Open the run-history row (`running`) and return its id. Split from the run
/// so an async caller (admin run-now) can answer with the id before the run.
pub async fn begin_run(
    db: &Arc<Mutex<JobsDb>>,
    rule: &LifecycleRule,
    triggered_by: &str,
) -> Result<i64, String> {
    let started_at = super::current_unix_seconds();
    let db = db.lock().await;
    db.jobs()
        .rule_ensure(RuleKind::Lifecycle, &rule.name, started_at)
        .map_err(|err| err.to_string())?;
    db.jobs()
        .rule_run_begin(RuleKind::Lifecycle, &rule.name, started_at, triggered_by)
        .map_err(|err| err.to_string())
}

/// Execute a run whose history row `begin_run` opened, and settle that row.
/// The caller took `lease` and releases it after the run.
#[allow(clippy::too_many_arguments)]
pub async fn run_begun_rule(
    db: Arc<Mutex<JobsDb>>,
    engine: &Arc<DynEngine>,
    rule: &LifecycleRule,
    max_failures_retained: u32,
    run_id: i64,
    next_due_delay_secs: i64,
    lease: Option<RuleLease>,
    write_gate: Option<Arc<crate::maintenance::gate::WriteGate>>,
) -> Result<LifecycleRunOutcome, String> {
    // A run that starts clears the rule's deferral.
    crate::jobs::deferral::set(RuleKind::Lifecycle, &rule.name, None);
    let mut run = RunCtx::rule(
        db.clone(),
        RuleKind::Lifecycle,
        &rule.name,
        run_id,
        lease,
        crate::jobs::RuleDefinition::lifecycle(rule),
    );
    run.control.watch(STOP_POLL).await;
    let progress = RunProgress::new(db.clone(), run_id);
    let ctx = RunContext {
        run_id,
        max_failures_retained,
        control: &run.control,
        progress: &progress,
    };
    let outcome_result = run_or_preview(
        Some(db.clone()),
        Some(db.clone()),
        engine,
        rule,
        max_failures_retained as usize,
        true,
        Some(ctx),
        write_gate.clone(),
        None,
    )
    .await;
    // Normal exit: stop renewing. The caller releases the lease it took.
    run.finish();
    forget_previews(&rule.name);

    let mut outcome = match outcome_result {
        Ok(outcome) => outcome,
        // A graceful shutdown leaves the run unsettled, as a killed process
        // does: the boot reconcile marks it crashed.
        Err(err) if crate::shutdown::is_shutting_down() => return Err(err),
        Err(err) => {
            let db = db.lock().await;
            db.jobs()
                .rule_record_failure(
                    RuleKind::Lifecycle,
                    &rule.name,
                    FailureInsert {
                        run_id: Some(run_id),
                        at: super::current_unix_seconds(),
                        object_key: "",
                        detail: Some(&rule.bucket),
                        error: &err,
                    },
                    max_failures_retained,
                )
                .map_err(|db_err| db_err.to_string())?;
            let finished_at = super::current_unix_seconds();
            db.jobs()
                .rule_run_finish(
                    run_id,
                    RunStatus::Failed,
                    finished_at,
                    LifecycleRunTotals {
                        errors: 1,
                        ..LifecycleRunTotals::default()
                    }
                    .into(),
                    finished_at.saturating_add(next_due_delay_secs.max(1)),
                )
                .map_err(|db_err| db_err.to_string())?;
            return Err(err);
        }
    };
    outcome.run_id = Some(run_id);

    let totals = outcome.totals();
    let finished_at = super::current_unix_seconds();
    let db = db.lock().await;
    let status = RunStatus::parse(&outcome.status)
        .ok_or_else(|| format!("a lifecycle run cannot end as '{}'", outcome.status))?;
    db.jobs()
        .rule_run_finish(
            run_id,
            status,
            finished_at,
            totals.into(),
            finished_at.saturating_add(next_due_delay(&outcome.status, next_due_delay_secs)),
        )
        .map_err(|err| err.to_string())?;

    Ok(outcome)
}

/// Writes a running run's counters to its row (`GET /jobs` reads them).
struct RunProgress {
    db: Arc<Mutex<JobsDb>>,
    run_id: i64,
    last: parking_lot::Mutex<Option<std::time::Instant>>,
}

impl RunProgress {
    fn new(db: Arc<Mutex<JobsDb>>, run_id: i64) -> Self {
        Self {
            db,
            run_id,
            last: parking_lot::Mutex::new(None),
        }
    }

    /// Write `out` now (`force`) or when the last write is older than
    /// [`PROGRESS_EVERY`]. A failed write is retried by the next one.
    async fn publish(&self, out: &LifecycleRunOutcome, force: bool) {
        {
            let mut last = self.last.lock();
            if !force && last.is_some_and(|at| at.elapsed() < PROGRESS_EVERY) {
                return;
            }
            *last = Some(std::time::Instant::now());
        }
        let _ = self
            .db
            .lock()
            .await
            .jobs()
            .rule_run_progress(self.run_id, out.totals().into());
    }
}

#[derive(Clone, Copy)]
struct RunContext<'a> {
    run_id: i64,
    max_failures_retained: u32,
    /// THE stop path of the run: pause, kill, lost lease.
    control: &'a Control,
    progress: &'a RunProgress,
}

impl RunContext<'_> {
    async fn publish(&self, out: &LifecycleRunOutcome, force: bool) {
        self.progress.publish(out, force).await;
    }
}

/// Why the run of `ctx` must stop now (pause, kill, lost lease), if any.
fn stop_of(ctx: Option<&RunContext<'_>>) -> Option<Stop> {
    ctx.and_then(|c| c.control.stop_now())
}

/// `db`: the run's state (none for a preview); `scan_db`: where the scan
/// cache persists (the jobs DB, also for a preview); `progress`: where a
/// preview publishes its counters after each page.
#[allow(clippy::too_many_arguments)]
async fn run_or_preview(
    db: Option<Arc<Mutex<JobsDb>>>,
    scan_db: Option<Arc<Mutex<JobsDb>>>,
    engine: &Arc<DynEngine>,
    rule: &LifecycleRule,
    response_cap: usize,
    execute: bool,
    ctx: Option<RunContext<'_>>,
    write_gate: Option<Arc<crate::maintenance::gate::WriteGate>>,
    progress: Option<&PreviewProgress>,
) -> Result<LifecycleRunOutcome, String> {
    // retain-newest is SET-RELATIVE (it ranks the whole prefix) and takes a
    // dedicated collect→rank→act path — it must never touch the per-object age
    // machinery below (which would parse a nonexistent expire_after and apply a
    // per-object decision that can't express "keep newest N").
    if let LifecycleAction::RetainNewest(action) = &rule.action {
        return run_or_preview_retain_newest(
            db,
            scan_db,
            engine,
            rule,
            action,
            response_cap,
            execute,
            ctx,
            write_gate,
            progress,
        )
        .await;
    }

    let expire_after_str = rule.expire_after.as_deref().ok_or_else(|| {
        format!(
            "lifecycle rule '{}' {} action requires expire_after",
            rule.name,
            rule.action.kind()
        )
    })?;
    let expire_after = chrono_duration_setting(
        &format!("lifecycle rule '{}' expire_after", rule.name),
        expire_after_str,
    )?;
    let expire_before = Utc::now() - expire_after;
    let selector = rule_selector(rule).map_err(|err| err.to_string())?;
    let prefix = lifecycle_prefix(rule);
    let page_size = rule.batch_size.clamp(1, 10_000);
    // EXECUTE runs resume from the persisted cursor (a crash/restart no
    // longer re-lists a huge bucket from page 0). Previews always start
    // fresh — they are read-only estimates of a full pass.
    // The cursor is scope-stamped: a token issued against one
    // bucket/prefix is meaningless (or worse, silently skips keys) on
    // another, so a redefined same-named rule starts fresh.
    let cursor_scope = format!("{}|{}", rule.bucket, prefix);
    let mut resume_token: Option<String> = None;
    if execute {
        if let Some(db) = db.as_ref() {
            let db = db.lock().await;
            let state = db
                .jobs()
                .rule_state(RuleKind::Lifecycle, &rule.name)
                .map_err(|err| err.to_string())?;
            match state {
                Some(st) if st.cursor_scope.as_deref() == Some(cursor_scope.as_str()) => {
                    resume_token = st.cursor;
                }
                Some(st) if st.cursor.is_some() => {
                    tracing::info!(
                        "Lifecycle rule '{}' was redefined ({} -> {}) — dropping the \
                         stale resume cursor",
                        rule.name,
                        st.cursor_scope.as_deref().unwrap_or("<none>"),
                        cursor_scope
                    );
                    let _ = db.jobs().rule_set_cursor(
                        RuleKind::Lifecycle,
                        &rule.name,
                        None,
                        Some(&cursor_scope),
                    );
                }
                _ => {}
            }
        }
    }
    let out = LifecycleRunOutcome {
        run_id: ctx.as_ref().map(|c| c.run_id),
        rule_name: rule.name.clone(),
        status: if execute {
            RunStatus::Completed.as_str()
        } else {
            "preview"
        }
        .to_string(),
        ..LifecycleRunOutcome::default()
    };
    let scan = super::scan_cache::ScanCache::of(engine, scan_db);
    let mut step = AgeStep {
        db: &db,
        engine,
        rule,
        scan: &scan,
        prefix: &prefix,
        page_size,
        cursor_scope: &cursor_scope,
        response_cap,
        execute,
        ctx,
        write_gate: write_gate.as_ref(),
        progress,
        expire_before,
        expire_after,
        selector: &selector,
        out,
        next_due: None,
        deletes: Vec::new(),
        deferred: false,
        page: 0,
        next_page: 0,
        halt: None,
        page_len: 0,
        page_settled: 0,
        throttled_left: None,
    };
    let name = format!("lifecycle rule '{}'", rule.name);
    let walk = ObjectWalk {
        control: ctx.as_ref().map(|c| c.control),
        resume: resume_token,
        stall_ms: if execute {
            crate::config::test_seams::test_seams().lifecycle_object_stall_ms
        } else {
            0
        },
        tries: execute.then(|| format!("lifecycle:{}", rule.name)),
        ..ObjectWalk::new(&name, OnBudget::Report)
    };
    let walked = erased(walk.run(&mut step)).await;
    // Set when an operator pause or kill stopped the run.
    let mut stopped_by = None;
    match (step.halt.take(), walked) {
        (Some(Halt::Db(err)), _) => return Err(err),
        // A budget overrun keeps the last saved cursor: the next run goes on.
        (Some(Halt::Done), _) | (None, Ok(_)) => {}
        (None, Err(Stop::ShuttingDown)) => return Err(Stop::ShuttingDown.to_string()),
        (
            None,
            Err(stop @ (Stop::Paused | Stop::RuleChanged | Stop::Cancelled | Stop::LeaseLost)),
        ) => {
            stopped_by = Some(stop);
        }
        (None, Err(Stop::Deferred(_))) => step.deferred = true,
        (None, Err(Stop::Failed(err) | Stop::FailedTransient(err))) => {
            if !execute {
                return Err(err);
            }
            // The cursor stays: a transient error was retried with the same
            // token, and a refused resume token restarted the walk.
            let err = match step.throttled_left {
                Some(left) => format!(
                    "{}. Last error: {err}",
                    crate::jobs::throttle_abort_note(1, Some(left))
                ),
                None => err,
            };
            step.out.errors += 1;
            push_failure(
                &mut step.out.failures,
                response_cap,
                String::new(),
                err.clone(),
            );
            record_failure(&db, rule, ctx.as_ref(), "", &err).await?;
        }
    }
    let AgeStep {
        mut out,
        next_due,
        deferred,
        ..
    } = step;

    out.next_due_at = next_due.map(|at| at.to_rfc3339());
    if out.errors > 0 {
        out.status = "failed".to_string();
    } else if deferred {
        out.status = DEFERRED_RUN_STATUS.to_string();
    }
    if let Some(stop) = stopped_by {
        settle_stopped(
            &db,
            rule,
            ctx.as_ref(),
            Some(&cursor_scope),
            stop,
            &mut out,
            response_cap,
        )
        .await?;
    }
    Ok(out)
}

/// A walk's future behind a box: its full type is too deep for the
/// `Send` proof of the admin routes that run a preview.
fn erased<'f>(
    walk: impl std::future::Future<Output = Result<crate::jobs::WalkEnd, Stop>> + Send + 'f,
) -> std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<crate::jobs::WalkEnd, Stop>> + Send + 'f>,
> {
    Box::pin(walk)
}

/// Why a lifecycle step stopped its walk: the walk returns [`halted`],
/// and the run reads this instead.
enum Halt {
    /// A jobs DB error: the run ends with it.
    Db(String),
    /// The step settled the outcome (a recorded failure, a deferral).
    Done,
}

/// The stop that a step returns with its [`Halt`] set.
fn halted() -> Stop {
    Stop::Deferred("lifecycle step halted".into())
}

/// What a page's object came to (the I/O part of an age run).
struct AgeDone {
    decision: Result<Decision, String>,
    /// For an object to act on, in a run (not a preview).
    acted: Option<Acted>,
}

enum Acted {
    Planned(Box<Planned>),
    Failed(String),
    /// The backend could not answer now: no failure of the object, never settled
    /// ([`WalkStep::unfinished`]).
    Unanswered {
        why: String,
        throttled: bool,
    },
    /// A write bucket is gated: the run defers before the next object.
    Deferred(String),
}

/// An age-based run (delete or transition) as a walk: one object at a time
/// is planned (a transition copies now), the page's deletes run as one
/// batch after its objects, the cursor is saved after each page.
struct AgeStep<'a, 'c> {
    db: &'a Option<Arc<Mutex<JobsDb>>>,
    engine: &'a Arc<DynEngine>,
    rule: &'a LifecycleRule,
    scan: &'a super::scan_cache::Scan,
    prefix: &'a str,
    page_size: u32,
    cursor_scope: &'a str,
    response_cap: usize,
    execute: bool,
    ctx: Option<RunContext<'c>>,
    write_gate: Option<&'a Arc<crate::maintenance::gate::WriteGate>>,
    progress: Option<&'a PreviewProgress>,
    expire_before: chrono::DateTime<Utc>,
    expire_after: ChronoDuration,
    selector: &'a crate::glob_filter::CompiledSelector,
    out: LifecycleRunOutcome,
    next_due: Option<chrono::DateTime<Utc>>,
    /// This page's deletes, run as ONE engine batch after its objects.
    deletes: Vec<PlannedDelete>,
    /// A maintenance job stopped the run: it did not finish its scan.
    deferred: bool,
    /// The page in progress, and the next one (0 again after a restart).
    page: u32,
    next_page: u32,
    halt: Option<Halt>,
    /// Items of the page in progress, and how many of them settled.
    page_len: usize,
    page_settled: usize,
    /// The run stopped on a throttled copy: the objects after it on its page.
    throttled_left: Option<usize>,
}

impl AgeStep<'_, '_> {
    fn halt(&mut self, halt: Halt) -> Stop {
        self.halt = Some(halt);
        halted()
    }

    async fn record(&mut self, key: &str, msg: &str) -> Result<(), Stop> {
        match record_failure(self.db, self.rule, self.ctx.as_ref(), key, msg).await {
            Ok(()) => Ok(()),
            Err(e) => Err(self.halt(Halt::Db(e))),
        }
    }

    /// The run defers: the cursor stays before this page, so the resume
    /// plans it again.
    fn defer(&mut self, what: &str) -> Stop {
        info!("lifecycle rule '{}' deferring {what}", self.rule.name);
        self.deferred = true;
        self.halt(Halt::Done)
    }

    fn fail_object(&mut self, key: &str, msg: &str) {
        self.out.errors += 1;
        push_failure(
            &mut self.out.failures,
            self.response_cap,
            key.to_string(),
            msg.to_string(),
        );
    }
}

impl WalkStep for AgeStep<'_, '_> {
    type Item = (String, crate::types::FileMetadata);
    type Done = AgeDone;

    async fn begin_page(&mut self) -> Result<(), Stop> {
        self.page = self.next_page;
        self.next_page += 1;
        Ok(())
    }

    async fn list(&mut self, token: Option<&str>) -> Result<Page<Self::Item>, ListError> {
        let page = self
            .scan
            .list_page(
                self.engine,
                &self.rule.bucket,
                self.prefix,
                self.page_size,
                token,
            )
            .await
            .map_err(|err| {
                ListError::engine(&format!("list lifecycle page {} failed", self.page), &err)
            })?;
        self.page_len = page.objects.len();
        self.page_settled = 0;
        Ok(Page {
            items: page.objects,
            is_truncated: page.is_truncated,
            next_token: page.next_continuation_token,
        })
    }

    async fn restart(&mut self) -> Result<(), Stop> {
        self.next_page = 0;
        self.save(None).await
    }

    /// The resumable cursor after every page (`None` on a complete pass:
    /// the next run starts from the top). A preview saves nothing.
    async fn save(&mut self, token: Option<&str>) -> Result<(), Stop> {
        let (true, Some(db)) = (self.execute, self.db.as_ref()) else {
            return Ok(());
        };
        let saved = db.lock().await.jobs().rule_set_cursor(
            RuleKind::Lifecycle,
            &self.rule.name,
            token,
            Some(self.cursor_scope),
        );
        saved.map_err(|err| self.halt(Halt::Db(err.to_string())))
    }

    async fn object(&self, (key, meta): &Self::Item) -> AgeDone {
        let decision = plan_object(self.rule, key, meta, self.expire_before, self.selector)
            .map_err(|err| err.to_string());
        let acted = match &decision {
            Ok(Decision::Apply { action }) if self.execute => {
                // ONE admission per object (counted, then the gate asked): a
                // maintenance job that arms during the page waits for at most
                // this object's copy, and the next object defers the run.
                Some(
                    match admit_write_windows(self.rule, self.write_gate, true) {
                        Err(why) => Acted::Deferred(why),
                        Ok(windows) => {
                            let db = self.db.as_ref();
                            match plan_action(
                                db,
                                self.engine,
                                &windows,
                                self.rule,
                                key,
                                meta,
                                action,
                            )
                            .await
                            {
                                Ok(planned) => Acted::Planned(Box::new(planned)),
                                // A job armed the destination: no failure.
                                Err(err) if err.is::<CutByJob>() => {
                                    Acted::Deferred(err.to_string())
                                }
                                Err(err) if err.is::<BackendUnanswered>() => Acted::Unanswered {
                                    throttled: err
                                        .downcast_ref::<BackendUnanswered>()
                                        .is_some_and(|u| u.throttled),
                                    why: err.to_string(),
                                },
                                Err(err) => Acted::Failed(err.to_string()),
                            }
                        }
                    },
                )
            }
            _ => None,
        };
        AgeDone { decision, acted }
    }

    fn stops(done: &AgeDone) -> bool {
        matches!(done.acted, Some(Acted::Deferred(_)))
    }

    fn tries_id(&self, (key, _): &Self::Item) -> Option<String> {
        Some(key.clone())
    }

    fn give_up(mut done: AgeDone, why: &str) -> Result<AgeDone, AgeDone> {
        let Some(Acted::Unanswered { .. }) = done.acted else {
            return Err(done);
        };
        done.acted = Some(Acted::Failed(format!(
            "{why} (the backend did not answer in {} tries)",
            crate::jobs::MAX_UNFINISHED_TRIES
        )));
        Ok(done)
    }

    fn unfinished(done: &AgeDone) -> Option<String> {
        match &done.acted {
            Some(Acted::Unanswered { why, .. }) => Some(why.clone()),
            _ => None,
        }
    }

    async fn keep_unfinished(&mut self, _item: &Self::Item, done: AgeDone) -> Result<(), Stop> {
        if let Some(Acted::Unanswered {
            throttled: true, ..
        }) = done.acted
        {
            // The walk runs one object at a time: the rest of the page never started.
            self.throttled_left = Some(self.page_len.saturating_sub(self.page_settled + 1));
        }
        Ok(())
    }

    async fn settle(&mut self, (key, meta): &Self::Item, done: AgeDone) -> Result<(), Stop> {
        self.page_settled += 1;
        self.out.objects_scanned += 1;
        if let Ok(decision) = &done.decision {
            self.next_due =
                earlier_due(self.next_due, decision, meta.created_at, self.expire_after);
        }
        match done.decision {
            Err(msg) => {
                self.fail_object(key, &msg);
                if self.execute {
                    self.record(key, &msg).await?;
                }
            }
            Ok(Decision::Skip { reason }) => {
                self.out.objects_skipped += 1;
                if matches!(reason, SkipReason::NotExpired) {
                    self.out.objects_not_due += 1;
                } else {
                    self.out.objects_excluded += 1;
                    debug!(
                        "lifecycle rule '{}' skipped key {:?}: {:?}",
                        self.rule.name, key, reason
                    );
                }
            }
            Ok(Decision::Apply { action }) => {
                if self.out.candidates.len() < self.response_cap {
                    let (action_name, destination_bucket, destination_key, delete_source) =
                        preview_action_fields(&action);
                    self.out.candidates.push(PreviewObject {
                        bucket: self.rule.bucket.clone(),
                        key: key.clone(),
                        action: action_name.to_string(),
                        destination_bucket,
                        destination_key,
                        delete_source_after_success: delete_source,
                        created_at: meta.created_at.to_rfc3339(),
                        size: meta.file_size,
                        stored_size: meta.stored_size(),
                    });
                }
                let out = &mut self.out;
                match done.acted {
                    Some(Acted::Deferred(why)) => {
                        return Err(self.defer(&format!("mid-page: {why}")))
                    }
                    Some(Acted::Planned(planned)) => match *planned {
                        Planned::Delete(delete) => self.deletes.push(delete),
                        Planned::Copied { bytes, delete } => {
                            out.write_attempts += 1;
                            out.objects_affected += 1;
                            out.bytes_affected += bytes as i64;
                            out.stored_bytes_affected += meta.stored_size() as i64;
                            // Copy mode: done. Move mode: a move once its
                            // source delete (in the batch) succeeds.
                            if delete.is_none() {
                                out.objects_copied += 1;
                            }
                            self.deletes.extend(delete);
                        }
                        Planned::Skipped => out.objects_skipped += 1,
                    },
                    Some(Acted::Unanswered { why, .. }) => return Err(Stop::FailedTransient(why)),
                    Some(Acted::Failed(msg)) => {
                        out.write_attempts += 1;
                        out.write_failures += 1;
                        self.fail_object(key, &msg);
                        self.record(key, &msg).await?;
                    }
                    None => {
                        out.objects_affected += 1;
                        out.bytes_affected += meta.file_size as i64;
                        out.stored_bytes_affected += meta.stored_size() as i64;
                        match &action {
                            PlannedLifecycleAction::Delete => out.objects_deleted += 1,
                            PlannedLifecycleAction::Transition {
                                delete_source_after_success: true,
                                ..
                            } => out.objects_moved += 1,
                            PlannedLifecycleAction::Transition { .. } => out.objects_copied += 1,
                        }
                    }
                }
            }
        }
        if let Some(ctx) = self.ctx.as_ref() {
            ctx.publish(&self.out, false).await;
        }
        Ok(())
    }

    /// The page's deletes, then the checks that end the run before the
    /// cursor passes this page.
    async fn end_page(&mut self) -> Result<(), Stop> {
        if let Some(progress) = self.progress {
            progress.publish(&self.out);
        }
        if let Some(ctx) = self.ctx.as_ref() {
            ctx.publish(&self.out, true).await;
        }
        let deletes = std::mem::take(&mut self.deletes);
        if !deletes.is_empty() {
            // `proceed` asks the gate again before each key, so a job that
            // arms meanwhile waits for one key's delete.
            let windows = match admit_write_windows(self.rule, self.write_gate, false) {
                Ok(windows) => windows,
                Err(why) => return Err(self.defer(&format!("before its deletes: {why}"))),
            };
            let (rule, gate, ctx) = (self.rule, self.write_gate, self.ctx);
            let proceed =
                || !maintenance_write_bucket_busy(rule, gate) && stop_of(ctx.as_ref()).is_none();
            let stopped = delete_planned(
                self.db.as_ref(),
                self.engine,
                &windows,
                rule,
                deletes,
                &proceed,
                ctx.as_ref(),
                &mut self.out,
                self.response_cap,
            )
            .await;
            let stopped = stopped.map_err(|err| self.halt(Halt::Db(err)))?;
            if let Some(ctx) = ctx.as_ref() {
                ctx.publish(&self.out, true).await;
            }
            if stopped {
                // The page is not done: the cursor stays where it was.
                return Err(match stop_of(ctx.as_ref()) {
                    Some(stop) => stop,
                    None => self.defer("during its deletes: a write bucket is blocked"),
                });
            }
        }
        if self.execute && every_write_failing(self.out.write_attempts, self.out.write_failures) {
            let msg = every_write_failed_message(self.out.write_attempts, self.out.failures.last());
            warn!("lifecycle rule '{}': {msg}", self.rule.name);
            self.fail_object("", &msg);
            self.record("", &msg).await?;
            return Err(self.halt(Halt::Done));
        }
        // A write bucket that became blocked during the page (a maintenance
        // job, or the encryption witness) defers the run BEFORE the cursor
        // passes this page: the objects it held back are done on resume.
        if self.execute && maintenance_write_bucket_busy(self.rule, self.write_gate) {
            return Err(self.defer("after a page: a write bucket is blocked"));
        }
        Ok(())
    }
}

/// The status of a run that a maintenance job stopped (a write bucket
/// became gated): nobody paused the rule, and the run did not finish.
/// Same word as replication's (`DEFERRED_STOP_STATUS`).
pub(crate) const DEFERRED_RUN_STATUS: &str =
    crate::replication::worker::DEFERRED_STOP_STATUS.as_str();

/// Why retain-newest stopped its collect when a maintenance job started.
const MAINTENANCE_DEFER_REASON: &str = "a write bucket is under maintenance";

/// A deferred run is due again a minute later: the scheduler checks the
/// gate before it runs the rule, so a closed gate defers it again at no
/// cost. Any other run waits the rule's delay.
fn next_due_delay(status: &str, delay_secs: i64) -> i64 {
    if status == DEFERRED_RUN_STATUS {
        DEFERRED_RETRY_SECS
    } else {
        delay_secs.max(1)
    }
}

const DEFERRED_RETRY_SECS: i64 = 60;

/// A run that its control stopped: `paused` (the cursor stays, a resume
/// continues there), `deferred` (the rule changed: the cursor stays too),
/// `cancelled` (a kill: the cursor is dropped, the next
/// run starts from the top) or `failed` (the lease was lost).
async fn settle_stopped(
    db: &Option<Arc<Mutex<JobsDb>>>,
    rule: &LifecycleRule,
    ctx: Option<&RunContext<'_>>,
    cursor_scope: Option<&str>,
    stop: Stop,
    out: &mut LifecycleRunOutcome,
    response_cap: usize,
) -> Result<(), String> {
    info!(
        "lifecycle rule '{}' stopped ({stop}) after {} object(s)",
        rule.name, out.objects_scanned
    );
    match stop {
        Stop::Paused => out.status = RunStatus::Paused.as_str().to_string(),
        Stop::RuleChanged => out.status = RunStatus::Deferred.as_str().to_string(),
        Stop::Cancelled => {
            out.status = RunStatus::Cancelled.as_str().to_string();
            if let (Some(db), Some(scope)) = (db.as_ref(), cursor_scope) {
                let _ = db.lock().await.jobs().rule_set_cursor(
                    RuleKind::Lifecycle,
                    &rule.name,
                    None,
                    Some(scope),
                );
            }
        }
        other => {
            let msg = match other {
                Stop::LeaseLost => LEASE_LOST.to_string(),
                other => other.to_string(),
            };
            out.errors += 1;
            out.status = RunStatus::Failed.as_str().to_string();
            push_failure(&mut out.failures, response_cap, String::new(), msg.clone());
            record_failure(db, rule, ctx, "", &msg).await?;
        }
    }
    Ok(())
}

const LEASE_LOST: &str = "lost lifecycle lease; stopping run before more work";

/// Upper bound on objects collected for a single retain-newest pass. The decision
/// is set-relative, so we must hold the whole candidate set in memory. Backup
/// prefixes are tiny; this cap only fires on a pathological prefix, and when it
/// does we FAIL the run rather than rank a truncated set (which could delete an
/// object that is actually in the newest N). ~200k candidates ≈ a few MB.
const MAX_RETAIN_NEWEST_CANDIDATES: usize = 200_000;

/// Dedicated collect→rank→act path for `retain-newest` rules.
///
/// Unlike the age path this is NOT resumable mid-prefix: the keep/delete decision
/// needs the COMPLETE candidate set, so a half-collected set is meaningless. The
/// collect phase is read-only, so restarting it after a crash is free and correct;
/// only the act phase mutates, and `engine.delete` is idempotent.
#[allow(clippy::too_many_arguments)]
async fn run_or_preview_retain_newest(
    db: Option<Arc<Mutex<JobsDb>>>,
    scan_db: Option<Arc<Mutex<JobsDb>>>,
    engine: &Arc<DynEngine>,
    rule: &LifecycleRule,
    action: &LifecycleRetainNewestAction,
    response_cap: usize,
    execute: bool,
    ctx: Option<RunContext<'_>>,
    write_gate: Option<Arc<crate::maintenance::gate::WriteGate>>,
    progress: Option<&PreviewProgress>,
) -> Result<LifecycleRunOutcome, String> {
    // Defensive guard: a count-0 retain rule would delete every qualifying
    // object in the prefix. The Deserialize impl and validate_lifecycle already
    // reject it, but a delete path gets belt-and-suspenders — refuse to run,
    // delete nothing, regardless of how the rule was constructed.
    if action.count == 0 {
        return Err(format!(
            "lifecycle rule '{}' retain-newest count is 0 — refusing to run (would delete the \
             whole prefix)",
            rule.name
        ));
    }

    let selector = rule_selector(rule).map_err(|err| err.to_string())?;
    let prefix = lifecycle_prefix(rule);
    let page_size = rule.batch_size.clamp(1, 10_000);

    let qualify = QualifySpec {
        min_size_bytes: action.qualify.min_size_bytes,
        min_age: parse_chrono_duration_opt(
            action.qualify.min_age.as_deref(),
            &format!("lifecycle rule '{}' qualify.min_age", rule.name),
        )?,
    };
    let protect_younger_than = parse_chrono_duration_opt(
        action.protect_younger_than.as_deref(),
        &format!("lifecycle rule '{}' protect_younger_than", rule.name),
    )?;

    let out = LifecycleRunOutcome {
        run_id: ctx.as_ref().map(|c| c.run_id),
        rule_name: rule.name.clone(),
        status: if execute {
            RunStatus::Completed.as_str()
        } else {
            "preview"
        }
        .to_string(),
        ..LifecycleRunOutcome::default()
    };
    let scan = super::scan_cache::ScanCache::of(engine, scan_db);

    // ── Collect phase (read-only): the full candidate set, structurally filtered ──
    // retain-newest is SET-RELATIVE and has NO resume cursor: ranking over a
    // partial collect would delete objects that are globally in the newest N.
    // ANY early end of the collect (maintenance defer, lease loss) must
    // therefore ABORT before rank/act — never delete over a partial set.
    let mut collect = Collect {
        scan: &scan,
        engine,
        rule,
        prefix: &prefix,
        page_size,
        db: &db,
        ctx,
        progress,
        selector: &selector,
        response_cap,
        out,
        metas: std::collections::HashMap::new(),
        candidates: Vec::new(),
        page: 0,
        halt: None,
    };
    let busy = BusyGate {
        rule,
        write_gate: write_gate.as_ref(),
    };
    let name = format!("lifecycle rule '{}' (collect)", rule.name);
    let walk = ObjectWalk {
        control: ctx.as_ref().map(|c| c.control).filter(|_| execute),
        // Mid-run maintenance defer: a write bucket (source or transition
        // dest) became gated. Execute-only (a preview never writes).
        gate: execute.then_some(&busy as &dyn Gate),
        ..ObjectWalk::new(&name, OnBudget::Report)
    };
    let walked = erased(walk.run(&mut collect)).await;
    let mut incomplete_collect: Option<&'static str> = None;
    // The stop (pause, kill, lost lease) that ended the collect.
    let mut collect_stop = None;
    let mut budget_truncated = false;
    match (collect.halt.take(), walked) {
        (Some(Halt::Db(err)), _) => return Err(err),
        (Some(Halt::Done), _) => {
            collect.out.status = "failed".to_string();
            return Ok(collect.out);
        }
        (None, Ok(end)) => budget_truncated = end.budget_spent,
        (None, Err(Stop::ShuttingDown)) => return Err(Stop::ShuttingDown.to_string()),
        (None, Err(Stop::Deferred(_))) => {
            info!(
                "lifecycle rule '{}' deferring mid-run — a write bucket is under maintenance",
                rule.name
            );
            incomplete_collect = Some(MAINTENANCE_DEFER_REASON);
        }
        (
            None,
            Err(stop @ (Stop::Paused | Stop::RuleChanged | Stop::Cancelled | Stop::LeaseLost)),
        ) => {
            incomplete_collect = Some("stopped");
            collect_stop = Some(stop);
        }
        (None, Err(Stop::Failed(err) | Stop::FailedTransient(err))) => return Err(err),
    }
    let Collect {
        mut out,
        metas,
        candidates,
        ..
    } = collect;

    // An early break (maintenance defer / lease loss) left the candidate set
    // PARTIAL — abort before rank/act. retain-newest can't resume a partial set
    // (set-relative, no cursor), so it just doesn't run this tick; the next full
    // collect handles it. A maintenance defer is NOT an error (status stays
    // succeeded, no work done); a lease loss already stamped errors above.
    if !retain_newest_may_delete(incomplete_collect.is_some(), budget_truncated) {
        // Partial collect — abort before rank/act (never delete over a partial
        // set). An early break (defer/lease) is handled here; a budget overrun
        // falls into the loud failure below.
        if let Some(reason) = incomplete_collect {
            info!(
                "lifecycle rule '{}' retain-newest deferred before ranking ({}) — no objects \
                 deleted this run (a full re-collect will run next tick)",
                rule.name, reason
            );
            if out.errors > 0 {
                out.status = "failed".to_string();
            } else if reason == MAINTENANCE_DEFER_REASON {
                out.status = DEFERRED_RUN_STATUS.to_string();
            }
            if let Some(stop) = collect_stop {
                settle_stopped(&db, rule, ctx.as_ref(), None, stop, &mut out, response_cap).await?;
            }
            return Ok(out);
        }
    }

    // Page-budget truncation is the SAME data-loss hazard as the candidate cap:
    // ranking "keep newest N" over a listing that stopped at MAX_JOB_PAGES could
    // delete an object that is actually in the newest N. Refuse rather than
    // delete over a partial set (retain-newest is set-relative — see #4).
    if budget_truncated {
        let msg = format!(
            "retain-newest listing hit the page budget ({} pages) for prefix {:?}; refusing to \
             rank a truncated set — narrow the prefix or add include_globs",
            crate::job_loop::MAX_JOB_PAGES,
            prefix
        );
        warn!("lifecycle rule '{}': {}", rule.name, msg);
        out.errors += 1;
        push_failure(&mut out.failures, response_cap, String::new(), msg.clone());
        record_failure(&db, rule, ctx.as_ref(), "", &msg).await?;
        out.status = "failed".to_string();
        return Ok(out);
    }

    // ── Rank phase (pure): the entire data-loss-sensitive decision ──
    let plan = plan_retain_newest(
        &candidates,
        action.count,
        &qualify,
        protect_younger_than,
        now(),
    );

    out.objects_ignored = plan.ignored.len() as i64;
    out.objects_protected = plan.protected.len() as i64;

    // Preview rows = the would-delete set (what the operator most needs to see).
    for c in &plan.delete {
        if out.candidates.len() >= response_cap {
            break;
        }
        out.candidates.push(PreviewObject {
            bucket: rule.bucket.clone(),
            key: c.key.clone(),
            action: "delete".to_string(),
            destination_bucket: None,
            destination_key: None,
            delete_source_after_success: false,
            created_at: c.created_at.to_rfc3339(),
            size: c.size,
            stored_size: stored_size_of(&metas, &c.key, c.size),
        });
    }

    // ── Act phase ──
    if !execute {
        out.objects_affected = plan.delete.len() as i64;
        out.objects_deleted = out.objects_affected;
        out.bytes_affected = plan.delete.iter().map(|c| c.size as i64).sum();
        out.stored_bytes_affected = plan
            .delete
            .iter()
            .map(|c| stored_size_of(&metas, &c.key, c.size) as i64)
            .sum();
        return Ok(out);
    }

    // Admit the delete window through the gate for the whole act loop so a
    // reencrypt/migrate drain waits for it instead of racing our deletes
    // (H22). If a job armed between collect and here, defer the entire act
    // phase rather than delete into a bucket being rewritten.
    let windows = match admit_write_windows(rule, write_gate.as_ref(), false) {
        Ok(windows) => windows,
        Err(why) => {
            info!(
                "lifecycle rule '{}' retain-newest deferring act phase — {why}; no objects \
                 deleted this run",
                rule.name
            );
            return Ok(out);
        }
    };

    // TOCTOU guard: the ranking used a snapshot taken during collect. An
    // overwrite since then is a new object that might rank in the KEEP set,
    // so each delete is conditional on the snapshot. One batch: one
    // reclaim check per folder, several folders at once.
    let deletes = plan
        .delete
        .iter()
        .map(|c| PlannedDelete {
            key: c.key.clone(),
            snapshot: match metas.get(&c.key) {
                Some(meta) => Snapshot::of(meta),
                None => Snapshot {
                    created_at: c.created_at,
                    etags: Vec::new(),
                    size: c.size,
                },
            },
            size: c.size,
            stored_size: stored_size_of(&metas, &c.key, c.size),
            action: "retain-newest",
            counted: true,
            dest_check: None,
        })
        .collect();
    let proceed = || {
        !maintenance_write_bucket_busy(rule, write_gate.as_ref()) && stop_of(ctx.as_ref()).is_none()
    };
    delete_planned(
        db.as_ref(),
        engine,
        &windows,
        rule,
        deletes,
        &proceed,
        ctx.as_ref(),
        &mut out,
        response_cap,
    )
    .await?;

    if out.errors > 0 {
        out.status = "failed".to_string();
    }
    if let Some(stop) = stop_of(ctx.as_ref()) {
        settle_stopped(&db, rule, ctx.as_ref(), None, stop, &mut out, response_cap).await?;
    }
    Ok(out)
}

/// The write gate of a retain-newest collect: a write bucket of the rule
/// under maintenance defers it.
struct BusyGate<'a> {
    rule: &'a LifecycleRule,
    write_gate: Option<&'a Arc<crate::maintenance::gate::WriteGate>>,
}

impl Gate for BusyGate<'_> {
    fn check(&self) -> Result<(), Stop> {
        if maintenance_write_bucket_busy(self.rule, self.write_gate) {
            return Err(Stop::Deferred(MAINTENANCE_DEFER_REASON.into()));
        }
        Ok(())
    }
}

/// The collect of a retain-newest run as a walk: every page's candidates,
/// structurally filtered, with their metadata (the act phase emits the
/// delete event without a second fetch).
struct Collect<'a, 'c> {
    scan: &'a super::scan_cache::Scan,
    engine: &'a Arc<DynEngine>,
    rule: &'a LifecycleRule,
    prefix: &'a str,
    page_size: u32,
    db: &'a Option<Arc<Mutex<JobsDb>>>,
    ctx: Option<RunContext<'c>>,
    progress: Option<&'a PreviewProgress>,
    selector: &'a crate::glob_filter::CompiledSelector,
    response_cap: usize,
    out: LifecycleRunOutcome,
    metas: std::collections::HashMap<String, crate::types::FileMetadata>,
    candidates: Vec<Candidate>,
    page: u32,
    halt: Option<Halt>,
}

impl WalkStep for Collect<'_, '_> {
    type Item = (String, crate::types::FileMetadata);
    type Done = ();

    async fn list(&mut self, token: Option<&str>) -> Result<Page<Self::Item>, ListError> {
        let page = self
            .scan
            .list_page(
                self.engine,
                &self.rule.bucket,
                self.prefix,
                self.page_size,
                token,
            )
            .await
            .map_err(|err| {
                ListError::engine(&format!("list lifecycle page {} failed", self.page), &err)
            })?;
        self.page += 1;
        self.out.objects_scanned += page.objects.len() as i64;
        Ok(Page {
            items: page.objects,
            is_truncated: page.is_truncated,
            next_token: page.next_continuation_token,
        })
    }

    /// No cursor: a collect always starts from the top.
    async fn save(&mut self, _token: Option<&str>) -> Result<(), Stop> {
        Ok(())
    }

    async fn object(&self, _item: &Self::Item) {}

    fn unfinished(_: &Self::Done) -> Option<String> {
        None
    }

    async fn settle(&mut self, (key, meta): &Self::Item, _done: ()) -> Result<(), Stop> {
        // Same structural guards as the age path (the pure plan_object's
        // first three checks), BEFORE the size/age qualify ranking.
        if selector_skip(self.selector, key).is_some() {
            self.out.objects_skipped += 1;
            self.out.objects_excluded += 1;
            return Ok(());
        }
        if self.candidates.len() >= MAX_RETAIN_NEWEST_CANDIDATES {
            // Truncating the set could delete an object that is actually in
            // the newest N — never silently keep the wrong set.
            let msg = format!(
                "retain-newest candidate cap ({MAX_RETAIN_NEWEST_CANDIDATES}) exceeded for \
                 prefix {:?}; refusing to rank a truncated set — narrow the prefix or add \
                 include_globs",
                self.prefix
            );
            warn!("lifecycle rule '{}': {}", self.rule.name, msg);
            self.out.errors += 1;
            push_failure(
                &mut self.out.failures,
                self.response_cap,
                String::new(),
                msg.clone(),
            );
            let recorded = record_failure(self.db, self.rule, self.ctx.as_ref(), "", &msg).await;
            self.halt = Some(match recorded {
                Ok(()) => Halt::Done,
                Err(err) => Halt::Db(err),
            });
            return Err(halted());
        }
        self.candidates.push(Candidate {
            key: key.clone(),
            created_at: meta.created_at,
            size: meta.file_size,
        });
        self.metas.insert(key.clone(), meta.clone());
        Ok(())
    }

    async fn end_page(&mut self) -> Result<(), Stop> {
        if let Some(progress) = self.progress {
            progress.publish(&self.out);
        }
        if let Some(ctx) = self.ctx.as_ref() {
            ctx.publish(&self.out, true).await;
        }
        Ok(())
    }
}

/// The bytes on the backend of a collected candidate (its logical size
/// when the listing did not keep its metadata).
fn stored_size_of(
    metas: &std::collections::HashMap<String, crate::types::FileMetadata>,
    key: &str,
    size: u64,
) -> u64 {
    metas.get(key).map_or(size, |m| m.stored_size())
}

/// Parse an optional humantime string into a chrono Duration, mapping errors to
/// the run-failure string with the field name for context.
fn parse_chrono_duration_opt(
    value: Option<&str>,
    field: &str,
) -> Result<Option<ChronoDuration>, String> {
    match value {
        None => Ok(None),
        Some(s) => chrono_duration_setting(field, s).map(Some),
    }
}

/// `Utc::now()` indirection so the retain path uses a single timestamp for the
/// whole pass (consistent qualify/protect cutoffs across the candidate set).
fn now() -> chrono::DateTime<Utc> {
    Utc::now()
}

fn preview_action_fields(
    action: &PlannedLifecycleAction,
) -> (&'static str, Option<String>, Option<String>, bool) {
    match action {
        PlannedLifecycleAction::Delete => ("delete", None, None, false),
        PlannedLifecycleAction::Transition {
            destination_bucket,
            destination_key,
            delete_source_after_success,
        } => (
            "transition",
            Some(destination_bucket.clone()),
            Some(destination_key.clone()),
            *delete_source_after_success,
        ),
    }
}

/// Result of re-checking an object right before a delete.
#[derive(Debug, PartialEq, Eq)]
enum DeleteCheck {
    /// Same generation as the snapshot: delete.
    Proceed,
    /// Overwritten since the snapshot: a new object the rule never judged.
    Changed,
    /// Already deleted by another writer.
    Gone,
    /// HEAD failed: fail closed (never delete what we cannot see).
    HeadFailed(String),
}

/// What the listing saw of an object: enough to tell a fresh HEAD of the
/// SAME upload from an overwrite.
#[derive(Debug, Clone)]
struct Snapshot {
    created_at: chrono::DateTime<Utc>,
    /// Every ETag that named the object (`FileMetadata::identity_etags`).
    etags: Vec<String>,
    size: u64,
}

impl Snapshot {
    fn of(meta: &crate::types::FileMetadata) -> Self {
        Self {
            created_at: meta.created_at,
            etags: meta.identity_etags(),
            size: meta.file_size,
        }
    }
}

/// How far apart two clocks may stamp one upload: the proxy's
/// `dg-created-at` (before the upload) and the backend's LastModified (at
/// its end). The SigV4 clock-skew default.
const STAMP_SKEW_SECS: i64 = 900;

/// Pure: compare the snapshot with a fresh HEAD. `created_at` is the
/// generation marker: every overwrite stamps a new one. But the two sides
/// can read it from different clocks: on S3 with a cold metadata cache the
/// lite LIST entry has the BACKEND's LastModified (end of the upload), and
/// the HEAD has `dg-created-at`, which the PROXY stamped before the upload.
/// Those never matched, and lifecycle never deleted such an object. So one
/// upload is also the same ETag and size with stamps within
/// [`STAMP_SKEW_SECS`]. An overwrite with the SAME bytes inside that window
/// counts as the same object (it holds exactly what the rule judged).
fn classify_delete_check(
    snapshot: &Snapshot,
    head: Result<&crate::types::FileMetadata, &crate::deltaglider::EngineError>,
) -> DeleteCheck {
    match head {
        Ok(current) if same_object(snapshot, current) => DeleteCheck::Proceed,
        Ok(_) => DeleteCheck::Changed,
        Err(crate::deltaglider::EngineError::NotFound(_)) => DeleteCheck::Gone,
        Err(e) => DeleteCheck::HeadFailed(format!("re-check before delete failed: {e}")),
    }
}

fn same_object(snapshot: &Snapshot, current: &crate::types::FileMetadata) -> bool {
    same_generation(snapshot.created_at, current.created_at)
        || (current
            .identity_etags()
            .iter()
            .any(|e| snapshot.etags.contains(e))
            && current.file_size == snapshot.size
            && (current.created_at - snapshot.created_at)
                .num_seconds()
                .abs()
                <= STAMP_SKEW_SECS)
}

/// Pure: do two `created_at` values name one generation? Backends report it
/// at different precisions: on S3 the lite LIST entry has milliseconds,
/// HEAD's `dg-created-at` microseconds, and a Last-Modified header whole
/// seconds. An exact compare called every such object overwritten, and
/// lifecycle never deleted it. Both values are truncated to the COARSER
/// precision of the two; equal precision still compares exactly, so an
/// overwrite within one second on a precise backend counts as a change.
fn same_generation(a: chrono::DateTime<Utc>, b: chrono::DateTime<Utc>) -> bool {
    use chrono::Timelike;
    // Nanoseconds per unit of a value's precision (1 ns .. 1 s).
    let unit = |t: chrono::DateTime<Utc>| {
        let n = t.nanosecond() % 1_000_000_000;
        [1_000_000_000u32, 1_000_000, 1_000]
            .into_iter()
            .find(|u| n.is_multiple_of(*u))
            .unwrap_or(1)
    };
    let u = unit(a).max(unit(b));
    let trunc = |t: chrono::DateTime<Utc>| (t.timestamp(), (t.nanosecond() % 1_000_000_000) / u);
    trunc(a) == trunc(b)
}

/// One planned delete of a lifecycle run. Every lifecycle delete is
/// conditional: the plan was made on a listing snapshot, and a delete by
/// key would remove a newer overwrite. The engine checks the object under
/// the object's write lock that every write holds, so no overwrite lands between
/// the check and the delete (a HEAD, then a delete by key, lost one).
#[derive(Debug)]
struct PlannedDelete {
    key: String,
    /// What the listing saw: the delete goes only while the object is
    /// still this one.
    snapshot: Snapshot,
    /// The size the run reports for it (logical).
    size: u64,
    /// Its bytes on the backend.
    stored_size: u64,
    /// The `action` of its delete event.
    action: &'static str,
    /// Counted as an affected object. A transition's source delete is not:
    /// its copy was.
    counted: bool,
    /// The copy of this move was skipped because its destination already
    /// held the object: the destination is read again right before the
    /// source delete, and the delete goes only while it still holds it.
    dest_check: Option<DestCheck>,
}

/// What a skipped copy relied on (see `PlannedDelete::dest_check`).
#[derive(Debug)]
struct DestCheck {
    bucket: String,
    key: String,
    source: crate::types::FileMetadata,
}

impl PlannedDelete {
    fn of(
        key: &str,
        meta: &crate::types::FileMetadata,
        action: &'static str,
        counted: bool,
    ) -> Self {
        Self {
            key: key.to_string(),
            snapshot: Snapshot::of(meta),
            size: meta.file_size,
            stored_size: meta.stored_size(),
            action,
            counted,
            dest_check: None,
        }
    }
}

/// Pure: does the destination object stand for the source, so that a move
/// may skip its copy and delete its source? The content is the same
/// (`content_verdict`), and so are the content type and the user metadata
/// that a client set (the `dg-` keys and the rule's own provenance key
/// are the proxy's, not the object's).
fn destination_holds_it(
    source: &crate::types::FileMetadata,
    dest: &crate::types::FileMetadata,
) -> bool {
    let client_metadata =
        |m: &crate::types::FileMetadata| -> std::collections::BTreeMap<String, String> {
            m.user_metadata
                .iter()
                .filter(|(k, _)| {
                    !k.to_ascii_lowercase().starts_with("dg-")
                        && !k.eq_ignore_ascii_case(LIFECYCLE_RULE_METADATA_KEY)
                })
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        };
    crate::transfer::content_verdict(source, Some(dest)) == crate::transfer::ContentVerdict::Same
        && source.content_type == dest.content_type
        && client_metadata(source) == client_metadata(dest)
}

/// The deletes that may go: a delete whose copy was skipped goes only
/// while its destination still holds the object (read now, not at plan
/// time). The others are dropped; the next run plans them again.
async fn verified_deletes(
    engine: &DynEngine,
    deletes: Vec<PlannedDelete>,
    out: &mut LifecycleRunOutcome,
) -> Vec<PlannedDelete> {
    let mut kept = Vec::with_capacity(deletes.len());
    for delete in deletes {
        if let Some(check) = &delete.dest_check {
            let holds = match engine.head(&check.bucket, &check.key).await {
                Ok(dest) => destination_holds_it(&check.source, &dest),
                Err(_) => false,
            };
            if !holds {
                out.objects_skipped += 1;
                continue;
            }
        }
        kept.push(delete);
    }
    kept
}

/// What a run does with one planned object before its page's deletes.
#[derive(Debug)]
enum Planned {
    /// Delete it in the page's batch.
    Delete(PlannedDelete),
    /// Transitioned (copied this many bytes); `delete` is its source
    /// delete, for the page's batch.
    Copied {
        bytes: u64,
        delete: Option<PlannedDelete>,
    },
    /// Nothing to do: the destination of a copy-mode transition already
    /// holds the object.
    Skipped,
}

async fn plan_action(
    db: Option<&Arc<Mutex<JobsDb>>>,
    engine: &Arc<DynEngine>,
    windows: &crate::maintenance::gate::Admitted,
    rule: &LifecycleRule,
    key: &str,
    meta: &crate::types::FileMetadata,
    action: &PlannedLifecycleAction,
) -> Result<Planned, Box<dyn std::error::Error + Send + Sync>> {
    match action {
        PlannedLifecycleAction::Delete => Ok(Planned::Delete(PlannedDelete::of(
            key, meta, "delete", true,
        ))),
        PlannedLifecycleAction::Transition {
            destination_bucket,
            destination_key,
            delete_source_after_success,
        } => {
            // A reserved name takes no write: refuse BEFORE the shortcut below, or the identical
            // copies of a restore would let a move delete its sources.
            if let Some(why) = engine.reserved_name(destination_bucket).await {
                return Err(copy_failure_message(destination_bucket, destination_key, &why).into());
            }
            // A transition meets the same expired objects again: a copy-mode
            // run on every run, a move-mode run after a deferral that kept
            // the page's source deletes back. The destination already holds
            // the object: no second copy and no second event. A copy
            // skips it; a move goes on to delete its source.
            if let Ok(dest) = engine.head(destination_bucket, destination_key).await {
                if destination_holds_it(meta, &dest) {
                    return Ok(if *delete_source_after_success {
                        let mut delete =
                            PlannedDelete::of(key, meta, "transition-source-delete", false);
                        delete.dest_check = Some(DestCheck {
                            bucket: destination_bucket.clone(),
                            key: destination_key.clone(),
                            source: meta.clone(),
                        });
                        Planned::Delete(delete)
                    } else {
                        Planned::Skipped
                    });
                }
            }
            // The encryption witness refuses this node's writes to the
            // destination: no copy (no failure either). The page-end check
            // defers the run and the page is done again on resume.
            if engine.write_refusal(destination_bucket).is_some() {
                return Ok(Planned::Skipped);
            }
            // Bounded like a replication copy: the admission keeps the
            // destination counted until the copy ends.
            let copied = crate::transfer::admitted::copy_with_retries(
                crate::transfer::DEFAULT_OBJECT_TIMEOUT,
                engine,
                ObjectTransferRequest {
                    source_bucket: &rule.bucket,
                    source_key: key,
                    destination_bucket,
                    destination_key,
                    provenance: Some(TransferProvenance {
                        metadata_key: LIFECYCLE_RULE_METADATA_KEY,
                        metadata_value: &rule.name,
                    }),
                    strip_user_metadata_keys: &[],
                    operation: "lifecycle transition",
                    upload_concurrency: None,
                    keep_created_at: true,
                    commit_count: &crate::maintenance::gate::BY_ADMISSION,
                    origin: crate::types::WriteOrigin::Job,
                    permit: windows,
                },
            )
            .await
            .map_err(|err| -> Box<dyn std::error::Error + Send + Sync> {
                let message = copy_failure_message(destination_bucket, destination_key, &err);
                if err.class == crate::transfer::CopyClass::Cut {
                    Box::new(CutByJob(message))
                } else if err.class.backend_unanswered() {
                    Box::new(BackendUnanswered {
                        message,
                        throttled: err.class == crate::transfer::CopyClass::Throttled,
                    })
                } else {
                    message.into()
                }
            })?;
            append_lifecycle_transition_event(
                db,
                rule,
                key,
                meta,
                destination_bucket,
                destination_key,
                copied.content_length(),
                *delete_source_after_success,
            )
            .await;
            // Overwritten since the listing: the copy is done, but the new
            // source is not ours to delete (the batch's condition).
            // The LOGICAL size: a server-side copy moves no bytes through
            // the proxy (`bytes_copied` is 0), and the run reports what
            // it archived, not what it streamed.
            Ok(Planned::Copied {
                bytes: copied.content_length(),
                delete: delete_source_after_success
                    .then(|| PlannedDelete::of(key, meta, "transition-source-delete", false)),
            })
        }
    }
}

/// A transition copy that the backend could not answer now: the object is not failed.
#[derive(Debug)]
struct BackendUnanswered {
    message: String,
    /// The backend answered 503 SlowDown or 429 (not a 5xx or a timeout).
    throttled: bool,
}

impl std::fmt::Display for BackendUnanswered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for BackendUnanswered {}

/// A transition copy that a maintenance job cut: the object is not failed,
/// the run defers (the copy is `CopyClass::Cut`).
#[derive(Debug)]
struct CutByJob(String);

impl std::fmt::Display for CutByJob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CutByJob {}

/// The failure of a transition copy names where it went: the source key
/// alone does not say which destination refused it.
fn copy_failure_message(
    destination_bucket: &str,
    destination_key: &str,
    err: &dyn std::fmt::Display,
) -> String {
    format!("copy to {destination_bucket}/{destination_key} failed: {err}")
}

/// Run `deletes` as ONE engine batch (`DeltaGliderEngine::delete_batch`):
/// each one conditional on its snapshot, one reclaim check per folder,
/// several folders at once. A per-key delete paid 7 HEAD requests and a
/// LIST of its folder per key, one key at a time. Each deleted key's event
/// is buffered as soon as the key ends, and the page's events are stored in
/// one outbox insert after the batch. `proceed` stops the batch between
/// keys; the result is `true` when it did (the caller stops the run).
#[allow(clippy::too_many_arguments)]
async fn delete_planned(
    db: Option<&Arc<Mutex<JobsDb>>>,
    engine: &DynEngine,
    windows: &crate::maintenance::gate::Admitted,
    rule: &LifecycleRule,
    deletes: Vec<PlannedDelete>,
    proceed: &(dyn Fn() -> bool + Send + Sync),
    ctx: Option<&RunContext<'_>>,
    out: &mut LifecycleRunOutcome,
    response_cap: usize,
) -> Result<bool, String> {
    let deletes = verified_deletes(engine, deletes, out).await;
    if deletes.is_empty() {
        return Ok(false);
    }
    let events = Arc::new(DeleteEvents {
        db: db.cloned(),
        rule_name: rule.name.clone(),
        bucket: rule.bucket.clone(),
        expire_after: rule.expire_after.clone(),
        actions: deletes.iter().map(|d| (d.key.clone(), d.action)).collect(),
        pending: Default::default(),
    });
    // Buffered inside each key's detached unit: a run cut mid-batch still
    // publishes the key in flight (`DeleteEvents::drop` stores what is left).
    let publisher = events.clone();
    let post_commit: Arc<crate::deltaglider::PostCommitDelete> =
        Arc::new(move |key: &str, outcome: &DeleteOutcome| publisher.publish(key, outcome));
    let items = deletes
        .iter()
        .map(|d| {
            let snapshot = d.snapshot.clone();
            DeleteItem::only_if(
                d.key.as_str(),
                move |current: &crate::types::FileMetadata| {
                    classify_delete_check(&snapshot, Ok(current)) == DeleteCheck::Proceed
                },
            )
        })
        .collect();
    let outcomes = engine
        .delete_batch(
            windows,
            &rule.bucket,
            items,
            DeleteHooks {
                proceed: Some(proceed),
                on_outcome: None,
                post_commit: Some(post_commit),
                // The engine takes the admission's count from `windows`.
                counted: crate::maintenance::gate::BY_ADMISSION.clone(),
            },
        )
        .await;
    events.flush().await;
    let mut stopped = false;
    for (d, outcome) in deletes.iter().zip(outcomes) {
        match outcome {
            DeleteOutcome::Deleted(_) if d.counted => {
                out.write_attempts += 1;
                out.objects_affected += 1;
                out.objects_deleted += 1;
                out.bytes_affected += d.size as i64;
                out.stored_bytes_affected += d.stored_size as i64;
            }
            DeleteOutcome::Deleted(_) => {
                // A move's source delete. A copy of this run was counted already;
                // a destination that held the object has no copy to count.
                out.write_attempts += 1;
                out.objects_moved += 1;
                if d.dest_check.is_some() {
                    out.objects_affected += 1;
                    out.bytes_affected += d.size as i64;
                    out.stored_bytes_affected += d.stored_size as i64;
                }
            }
            DeleteOutcome::Skipped => {
                // Not tried: the run stops (lease, gate, pause or kill),
                // and the next run plans this key again.
                stopped = true;
                if !d.counted && d.dest_check.is_none() {
                    out.objects_copied += 1;
                }
            }
            DeleteOutcome::Changed | DeleteOutcome::NotFound => {
                if d.counted || d.dest_check.is_some() {
                    out.objects_skipped += 1;
                } else {
                    // The copy stands; the source changed, so it stays.
                    out.objects_copied += 1;
                }
                debug!(
                    "lifecycle rule '{}' did not delete {:?}: {outcome:?}",
                    rule.name, d.key
                );
            }
            DeleteOutcome::Failed(err) => {
                out.write_attempts += 1;
                out.write_failures += 1;
                if !d.counted && d.dest_check.is_none() {
                    out.objects_copied += 1;
                }
                out.errors += 1;
                let msg = if d.counted {
                    format!("delete failed: {err}")
                } else {
                    format!("the copy succeeded, but the source delete failed: {err}")
                };
                push_failure(&mut out.failures, response_cap, d.key.clone(), msg.clone());
                record_failure(&db.cloned(), rule, ctx, &d.key, &msg).await?;
            }
        }
    }
    if stopped && stop_of(ctx).is_none() {
        info!(
            "lifecycle rule '{}' deferring mid-run — a write bucket is under maintenance",
            rule.name
        );
    }
    Ok(stopped)
}

/// The delete events of one batch: its `on_outcome` hook buffers each
/// deleted key's event (in its post-commit step), and [`DeleteEvents::flush`] stores the page's
/// events in one outbox insert (one commit, not one per key).
struct DeleteEvents {
    db: Option<Arc<Mutex<JobsDb>>>,
    rule_name: String,
    bucket: String,
    expire_after: Option<String>,
    /// key → the event's `action`.
    actions: std::collections::HashMap<String, &'static str>,
    /// Events of keys already deleted, not stored yet.
    pending: parking_lot::Mutex<Vec<NewEvent>>,
}

impl Drop for DeleteEvents {
    /// A run dropped in the middle of a batch (an abort) never reached
    /// `flush`: the keys it deleted still get their events, through the
    /// batched writer.
    fn drop(&mut self) {
        let pending = std::mem::take(&mut *self.pending.lock());
        if let (Some(db), false) = (self.db.clone(), pending.is_empty()) {
            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                rt.spawn(async move { crate::event_outbox::append_events(&db, pending).await });
            }
        }
    }
}

impl DeleteEvents {
    fn publish(
        &self,
        key: &str,
        outcome: &DeleteOutcome,
    ) -> futures::future::BoxFuture<'static, ()> {
        let (Some(db), DeleteOutcome::Deleted(meta)) = (&self.db, outcome) else {
            return Box::pin(async {});
        };
        if !crate::event_outbox::outbox_has_readers(db) {
            return Box::pin(async {});
        }
        let event = NewEvent::new(
            EventKind::LifecycleExpired,
            self.bucket.as_str(),
            key,
            EventSource::Lifecycle,
            super::current_unix_seconds(),
            serde_json::json!({
                "rule_name": &self.rule_name,
                "action": self.actions.get(key).copied().unwrap_or("delete"),
                "expire_after": &self.expire_after,
                "created_at": meta.created_at.to_rfc3339(),
                "content_length": meta.file_size,
            }),
        );
        self.pending.lock().push(event);
        Box::pin(async {})
    }

    /// Store the buffered events in one insert.
    async fn flush(&self) {
        let events = std::mem::take(&mut *self.pending.lock());
        let (Some(db), false) = (&self.db, events.is_empty()) else {
            return;
        };
        if let Err(err) = db.lock().await.event_outbox_insert_many(&events) {
            warn!(
                "lifecycle rule '{}' could not append {} delete event(s): {err}",
                self.rule_name,
                events.len()
            );
        }
    }
}

/// One planned action, its delete run as a batch of one (tests).
#[cfg(test)]
#[derive(Debug, PartialEq, Eq)]
enum ActionOutcome {
    /// Deleted and/or copied this many bytes.
    Acted(u64),
    /// The object changed or vanished since the listing: nothing done.
    Skipped,
}

#[cfg(test)]
async fn execute_action(
    db: Option<&Arc<Mutex<JobsDb>>>,
    engine: &Arc<DynEngine>,
    rule: &LifecycleRule,
    key: &str,
    meta: &crate::types::FileMetadata,
    action: &PlannedLifecycleAction,
) -> Result<ActionOutcome, Box<dyn std::error::Error + Send + Sync>> {
    let mut out = LifecycleRunOutcome::default();
    // One action of a test: THE test admission.
    let windows = crate::maintenance::gate::Admitted::for_test();
    let delete = match plan_action(db, engine, windows, rule, key, meta, action).await? {
        Planned::Skipped => return Ok(ActionOutcome::Skipped),
        Planned::Delete(d) => Some(d),
        Planned::Copied { bytes, delete } => {
            out.objects_affected = 1;
            out.bytes_affected = bytes as i64;
            delete
        }
    };
    if let Some(d) = delete {
        delete_planned(
            db,
            engine,
            windows,
            rule,
            vec![d],
            &|| true,
            None,
            &mut out,
            10,
        )
        .await?;
    }
    if let Some(f) = out.failures.first() {
        return Err(f.error.clone().into());
    }
    Ok(match out.objects_affected {
        0 => ActionOutcome::Skipped,
        _ => ActionOutcome::Acted(out.bytes_affected as u64),
    })
}

/// True when any bucket this rule WRITES to (source-for-deletes + transition
/// destination) is under a maintenance write-gate. Used to defer a lifecycle
/// run mid-sweep so it never writes into a bucket being migrated/re-encrypted.
/// PURE: may a retain-newest run proceed to rank + DELETE? Only when the
/// candidate collect saw the WHOLE prefix — a partial collect (early break
/// from a maintenance defer / lease loss, or a page-budget overrun) would rank
/// "keep newest N" over an incomplete set and delete objects that are globally
/// in the newest N. retain-newest is set-relative with no resume cursor, so a
/// partial set is NEVER safe to act on.
fn retain_newest_may_delete(collect_incomplete: bool, budget_truncated: bool) -> bool {
    !collect_incomplete && !budget_truncated
}

fn maintenance_write_bucket_busy(
    rule: &LifecycleRule,
    gate: Option<&Arc<crate::maintenance::gate::WriteGate>>,
) -> bool {
    let Some(gate) = gate else {
        return false;
    };
    super::planner::rule_write_targets(rule)
        .into_iter()
        .any(|(b, kind)| gate.blocked(b, kind).is_some())
}

/// Admit this rule's write buckets through the maintenance gate for the
/// duration of a write window, so a reencrypt/migrate job that arms concurrently
/// has its drain_inflight_writes WAIT for our in-flight writes instead of racing
/// engine.store/delete on the same key (H22). `admit_background_write` counts
/// BEFORE it asks the gate, so either our +1 is visible to the drain, or the
/// check sees the job and we defer (`Err`) with every guard dropped.
pub(crate) fn admit_write_windows(
    rule: &LifecycleRule,
    gate: Option<&Arc<crate::maintenance::gate::WriteGate>>,
    storing: bool,
) -> Result<crate::maintenance::gate::Admitted, String> {
    // `storing`: the window of copies (a transition stores into its
    // destination). A window of deletes asks no disk refusal: they free space.
    let result = if storing {
        crate::maintenance::gate::admit_buckets(gate, &super::planner::rule_write_targets(rule))
    } else {
        crate::maintenance::gate::admit_all(gate, &super::planner::rule_write_buckets(rule))
    };
    result.map_err(|refusal| refusal.into_reason())
}

async fn record_failure(
    db: &Option<Arc<Mutex<JobsDb>>>,
    rule: &LifecycleRule,
    ctx: Option<&RunContext<'_>>,
    key: &str,
    error_message: &str,
) -> Result<(), String> {
    let Some(db) = db.as_ref() else {
        return Ok(());
    };
    let Some(ctx) = ctx else {
        return Ok(());
    };
    let run_id = ctx.run_id;
    // The UI shows a plain cause; the full chain stays here and in the failure row.
    info!(
        "lifecycle rule '{}': failure on '{key}': {error_message}",
        rule.name
    );
    let db = db.lock().await;
    db.jobs()
        .rule_record_failure(
            RuleKind::Lifecycle,
            &rule.name,
            FailureInsert {
                run_id: Some(run_id),
                at: super::current_unix_seconds(),
                object_key: key,
                detail: Some(&rule.bucket),
                error: error_message,
            },
            ctx.max_failures_retained,
        )
        .map_err(|err| err.to_string())
}

#[allow(clippy::too_many_arguments)]
async fn append_lifecycle_transition_event(
    db: Option<&Arc<Mutex<JobsDb>>>,
    rule: &LifecycleRule,
    key: &str,
    meta: &crate::types::FileMetadata,
    destination_bucket: &str,
    destination_key: &str,
    content_length: u64,
    delete_source_after_success: bool,
) {
    let Some(db) = db.filter(|db| crate::event_outbox::outbox_has_readers(db)) else {
        return;
    };
    let event = NewEvent::new(
        EventKind::LifecycleTransitioned,
        destination_bucket,
        destination_key,
        EventSource::Lifecycle,
        super::current_unix_seconds(),
        serde_json::json!({
            "rule_name": &rule.name,
            "action": "transition",
            "source_bucket": &rule.bucket,
            "source_key": key,
            "destination_bucket": destination_bucket,
            "destination_key": destination_key,
            "expire_after": &rule.expire_after,
            "created_at": meta.created_at.to_rfc3339(),
            "content_length": content_length,
            "delete_source_after_success": delete_source_after_success,
        }),
    );
    let db = db.lock().await;
    if let Err(err) = db.event_outbox_insert(&event) {
        warn!(
            "lifecycle rule '{}' could not append transition event for {:?}: {}",
            rule.name, key, err
        );
    }
}

fn push_failure(failures: &mut Vec<LifecycleFailure>, cap: usize, key: String, error: String) {
    if failures.len() < cap {
        failures.push(LifecycleFailure { key, error });
    }
}

#[cfg(test)]
mod tests {
    use super::retain_newest_may_delete;
    use super::{execute_action, PlannedLifecycleAction};

    /// A throttled transition copy leaves its object unsettled; a failed one does not.
    #[test]
    fn a_throttled_transition_is_unfinished_and_a_failed_one_is_not() {
        use crate::jobs::WalkStep;
        let done = |acted| super::AgeDone {
            decision: Err("planned".into()),
            acted: Some(acted),
        };
        let unfinished = |acted| <super::AgeStep<'_, '_> as WalkStep>::unfinished(&done(acted));
        assert_eq!(
            unfinished(super::Acted::Unanswered {
                why: "SlowDown".into(),
                throttled: true
            }),
            Some("SlowDown".to_string())
        );
        assert_eq!(unfinished(super::Acted::Failed("denied".into())), None);
    }
    use crate::config::Config;
    use crate::config_db::job_store::{RuleKind, RunStatus};
    use crate::config_sections::LifecycleRule;
    use crate::deltaglider::{DeltaGliderEngine, DynEngine};
    use crate::storage::DynStorageBackend;
    use crate::storage::FilesystemBackend;
    use std::sync::Arc;

    async fn fs_engine(dir: &std::path::Path) -> Arc<DynEngine> {
        let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(
            FilesystemBackend::new(crate::storage::marked_root(dir))
                .await
                .unwrap(),
        );
        let engine =
            DeltaGliderEngine::new_with_backend(Arc::new(backend), &Config::default(), None);
        engine.create_bucket("b").await.ok();
        engine.create_bucket("dst").await.ok();
        Arc::new(engine)
    }

    fn rule() -> LifecycleRule {
        LifecycleRule {
            name: "r".to_string(),
            enabled: true,
            bucket: "b".to_string(),
            prefix: String::new(),
            action: Default::default(),
            expire_after: Some("1d".to_string()),
            include_globs: vec![],
            exclude_globs: vec![],
            batch_size: 100,
        }
    }

    /// Store `key`, snapshot its metadata (what the listing saw), then overwrite
    /// it: the snapshot is now stale.
    async fn stale_snapshot(engine: &DynEngine, key: &str) -> crate::types::FileMetadata {
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                key,
                b"old generation",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        let snapshot = engine.head("b", key).await.unwrap();
        // created_at must differ between the two generations.
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                key,
                b"new generation!",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        snapshot
    }

    /// D6: an age delete acts on a listing snapshot. An overwrite after the
    /// listing is a NEW object that the rule never judged; it must survive.
    #[tokio::test]
    async fn age_delete_spares_an_object_overwritten_after_listing() {
        let dir = crate::storage::data_dir();
        let engine = fs_engine(dir.path()).await;
        let snapshot = stale_snapshot(&engine, "k.bin").await;
        let _ = execute_action(
            None,
            &engine,
            &rule(),
            "k.bin",
            &snapshot,
            &PlannedLifecycleAction::Delete,
        )
        .await
        .unwrap();
        assert!(
            engine.head("b", "k.bin").await.is_ok(),
            "the newer overwrite was deleted"
        );
    }

    /// D6: the transition source delete must also spare a newer overwrite.
    #[tokio::test]
    async fn transition_source_delete_spares_an_overwrite() {
        let dir = crate::storage::data_dir();
        let engine = fs_engine(dir.path()).await;
        let snapshot = stale_snapshot(&engine, "t.bin").await;
        let _ = execute_action(
            None,
            &engine,
            &rule(),
            "t.bin",
            &snapshot,
            &PlannedLifecycleAction::Transition {
                destination_bucket: "dst".to_string(),
                destination_key: "t.bin".to_string(),
                delete_source_after_success: true,
            },
        )
        .await
        .unwrap();
        assert!(
            engine.head("b", "t.bin").await.is_ok(),
            "the newer overwrite was deleted after the transition copy"
        );
    }

    #[test]
    fn delete_check_truth_table() {
        use super::{classify_delete_check, DeleteCheck};
        use crate::deltaglider::EngineError;
        let mut meta = crate::types::FileMetadata::fallback(
            "k".into(),
            1,
            "e".into(),
            chrono::Utc::now(),
            None,
            crate::types::StorageInfo::Passthrough,
        );
        let t = super::Snapshot::of(&meta);
        assert_eq!(classify_delete_check(&t, Ok(&meta)), DeleteCheck::Proceed);
        // An overwrite: new bytes, a new stamp.
        meta.md5 = "f".into();
        meta.created_at = t.created_at + chrono::Duration::milliseconds(1);
        assert_eq!(classify_delete_check(&t, Ok(&meta)), DeleteCheck::Changed);
        meta.created_at = t.created_at + chrono::Duration::seconds(1);
        assert_eq!(classify_delete_check(&t, Ok(&meta)), DeleteCheck::Changed);
        assert_eq!(
            classify_delete_check(&t, Err(&EngineError::NotFound("k".into()))),
            DeleteCheck::Gone
        );
        assert!(matches!(
            classify_delete_check(&t, Err(&EngineError::InvalidArgument("boom".into()))),
            DeleteCheck::HeadFailed(_)
        ));
    }

    /// S3 LIST reports LastModified in milliseconds; HEAD's Last-Modified
    /// header has whole seconds. A passthrough object without DG metadata
    /// therefore always looked overwritten, and lifecycle never deleted it.
    #[test]
    fn delete_check_compares_at_the_coarser_precision() {
        use super::{classify_delete_check, DeleteCheck};
        use chrono::TimeZone;
        // Another ETag: only the stamp decides here.
        let snap = |t| super::Snapshot {
            created_at: t,
            etags: vec!["\"other\"".into()],
            size: 1,
        };
        let listed = chrono::Utc.timestamp_millis_opt(1_700_000_000_123).unwrap();
        let headed = crate::types::FileMetadata::fallback(
            "k".into(),
            1,
            "e".into(),
            chrono::Utc.timestamp_opt(1_700_000_000, 0).unwrap(),
            None,
            crate::types::StorageInfo::Passthrough,
        );
        assert_eq!(
            classify_delete_check(&snap(listed), Ok(&headed)),
            DeleteCheck::Proceed
        );
        // LIST milliseconds vs HEAD `dg-created-at` microseconds.
        let micros = crate::types::FileMetadata::fallback(
            "k".into(),
            1,
            "e".into(),
            chrono::Utc.timestamp_micros(1_700_000_000_123_456).unwrap(),
            None,
            crate::types::StorageInfo::Passthrough,
        );
        assert_eq!(
            classify_delete_check(&snap(listed), Ok(&micros)),
            DeleteCheck::Proceed
        );
        let later = chrono::Utc.timestamp_millis_opt(1_700_000_000_124).unwrap();
        assert_eq!(
            classify_delete_check(&snap(later), Ok(&micros)),
            DeleteCheck::Changed
        );
    }

    /// Issue #130: a bucket with `opaque_etag` has no listing token for a
    /// passthrough, so a cold LIST names its stored (ciphertext) ETag in `md5`
    /// while the re-HEAD names the plaintext MD5. One object, two ETags: the
    /// stored one must still tie them, also from a persisted scan row (which
    /// keeps no `opaque_etag`).
    #[test]
    fn delete_check_ties_a_listed_and_a_headed_object_by_the_stored_etag() {
        use super::{classify_delete_check, DeleteCheck, Snapshot};
        let at = |s: &str| chrono::DateTime::parse_from_rfc3339(s).unwrap().to_utc();
        let meta = |created: &str, md5: &str, opaque: Option<&str>| {
            let mut m = crate::types::FileMetadata::fallback(
                "app.log".into(),
                10,
                md5.into(),
                at(created),
                None,
                crate::types::StorageInfo::Passthrough,
            );
            m.opaque_etag = opaque.map(str::to_string);
            m
        };
        // The LIST stamp is the backend's; the HEAD stamp is the proxy's.
        let listed = meta(
            "2026-09-25T20:45:26.889+00:00",
            "c1p4e7e8",
            Some("\"c1p4e7e8\""),
        );
        let persisted = meta("2026-09-25T20:45:26.889+00:00", "c1p4e7e8", None);
        let head = meta(
            "2026-09-25T20:45:22.100+00:00",
            "9dd4e461268c8034f5c8564e155c67a6",
            Some("\"c1p4e7e8\""),
        );
        for (what, snapshot) in [
            ("listed", Snapshot::of(&listed)),
            ("persisted", Snapshot::of(&persisted)),
        ] {
            assert_eq!(
                classify_delete_check(&snapshot, Ok(&head)),
                DeleteCheck::Proceed,
                "{what}"
            );
        }
        // An overwrite stores other bytes: another stored ETag.
        let overwritten = meta(
            "2026-09-25T20:45:22.100+00:00",
            "0123456789abcdef0123456789abcdef",
            Some("\"f00d\""),
        );
        assert_eq!(
            classify_delete_check(&Snapshot::of(&listed), Ok(&overwritten)),
            DeleteCheck::Changed
        );
    }

    /// CI on MinIO: an object PUT through the proxy, cold metadata cache.
    /// The lite LIST entry carries the BACKEND's LastModified (end of the
    /// upload, 20:45:26.889); the re-HEAD returns `dg-created-at`, which the
    /// PROXY stamped before the upload (20:45:26.8412345, or even the
    /// previous second). Two clocks, two instants: no precision rule makes
    /// them equal, and lifecycle never deleted the object.
    #[test]
    fn delete_check_accepts_the_backend_and_proxy_stamps_of_one_upload() {
        use super::{classify_delete_check, DeleteCheck, Snapshot};
        let at = |s: &str| chrono::DateTime::parse_from_rfc3339(s).unwrap().to_utc();
        let head = |created: &str, md5: &str| {
            crate::types::FileMetadata::fallback(
                "app.log".into(),
                1,
                md5.into(),
                at(created),
                None,
                crate::types::StorageInfo::Passthrough,
            )
        };
        let listed = Snapshot {
            created_at: at("2026-09-25T20:45:26.889+00:00"),
            etags: head(
                "2026-09-25T20:45:26.889+00:00",
                "9dd4e461268c8034f5c8564e155c67a6",
            )
            .identity_etags(),
            size: 1,
        };
        for stamp in [
            "2026-09-25T20:45:26.841234500Z",
            "2026-09-25T20:45:25.999999Z",
        ] {
            assert_eq!(
                classify_delete_check(
                    &listed,
                    Ok(&head(stamp, "9dd4e461268c8034f5c8564e155c67a6"))
                ),
                DeleteCheck::Proceed,
                "{stamp}"
            );
        }
        // An overwrite: new bytes, or the same bytes stamped well after.
        assert_eq!(
            classify_delete_check(&listed, Ok(&head("2026-09-25T20:45:26.900Z", "ffff"))),
            DeleteCheck::Changed
        );
        assert_eq!(
            classify_delete_check(
                &listed,
                Ok(&head(
                    "2026-09-25T21:45:26Z",
                    "9dd4e461268c8034f5c8564e155c67a6"
                ))
            ),
            DeleteCheck::Changed
        );
    }

    /// A copy-mode transition (source kept) acts on the same expired objects
    /// on every run. When the destination already holds the same content,
    /// the run must not copy it again.
    #[tokio::test]
    async fn copy_mode_transition_does_not_recopy_an_up_to_date_destination() {
        use super::ActionOutcome;
        let dir = crate::storage::data_dir();
        let engine = fs_engine(dir.path()).await;
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "c.bin",
                b"payload",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        let meta = engine.head("b", "c.bin").await.unwrap();
        let action = PlannedLifecycleAction::Transition {
            destination_bucket: "dst".to_string(),
            destination_key: "c.bin".to_string(),
            delete_source_after_success: false,
        };
        let first = execute_action(None, &engine, &rule(), "c.bin", &meta, &action)
            .await
            .unwrap();
        assert!(matches!(first, ActionOutcome::Acted(_)), "{first:?}");
        let second = execute_action(None, &engine, &rule(), "c.bin", &meta, &action)
            .await
            .unwrap();
        assert_eq!(
            second,
            ActionOutcome::Skipped,
            "the second run copied again"
        );
    }

    /// #5: a transition reports the LOGICAL size it archived. A copy inside
    /// one backend is server-side and streams no byte through the proxy
    /// (`bytes_copied` is 0), and the run, the row and the lifetime total
    /// all said 0 B.
    #[tokio::test]
    async fn a_transition_reports_the_logical_bytes() {
        use super::ActionOutcome;
        let dir = crate::storage::data_dir();
        let engine = fs_engine(dir.path()).await;
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "m.bin",
                b"0123456789",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        let meta = engine.head("b", "m.bin").await.unwrap();
        let action = PlannedLifecycleAction::Transition {
            destination_bucket: "dst".to_string(),
            destination_key: "m.bin".to_string(),
            delete_source_after_success: true,
        };
        let out = execute_action(None, &engine, &rule(), "m.bin", &meta, &action)
            .await
            .unwrap();
        assert_eq!(out, ActionOutcome::Acted(10));
    }

    #[test]
    fn a_run_stops_early_only_when_every_write_failed() {
        use super::{every_write_failing, EARLY_STOP_WRITES};
        assert!(!every_write_failing(0, 0));
        assert!(!every_write_failing(
            EARLY_STOP_WRITES - 1,
            EARLY_STOP_WRITES - 1
        ));
        assert!(every_write_failing(EARLY_STOP_WRITES, EARLY_STOP_WRITES));
        assert!(!every_write_failing(
            EARLY_STOP_WRITES,
            EARLY_STOP_WRITES - 1
        ));
        assert!(!every_write_failing(500, 499), "one success: go on");
    }

    /// #12: a failed transition copy names its destination.
    #[test]
    fn a_copy_failure_names_the_destination_key() {
        let msg = super::copy_failure_message("archive", "old/a.bin", &"403 AccessDenied");
        assert_eq!(msg, "copy to archive/old/a.bin failed: 403 AccessDenied");
    }

    async fn store_all(engine: &DynEngine, keys: &[&str]) {
        for key in keys {
            engine
                .store(
                    crate::maintenance::gate::Admitted::for_test(),
                    "b",
                    key,
                    b"payload",
                    None,
                    Default::default(),
                )
                .await
                .unwrap();
        }
    }

    fn jobs_db() -> Arc<tokio::sync::Mutex<crate::config_db::JobsDb>> {
        Arc::new(tokio::sync::Mutex::new(
            crate::config_db::JobsDb::in_memory("t").unwrap(),
        ))
    }

    /// #9 + #10: a run (and a preview) tells the objects kept out by a glob
    /// from the ones not old enough yet, and counts its deletes; the run
    /// history keeps the split.
    #[tokio::test]
    async fn a_run_splits_its_skips_and_counts_its_deletes() {
        let dir = crate::storage::data_dir();
        let engine = fs_engine(dir.path()).await;
        store_all(&engine, &["old/a.bin", "old/b.bin", "keep/c.bin"]).await;
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        store_all(&engine, &["young.bin"]).await;
        let rule = LifecycleRule {
            expire_after: Some("1s".into()),
            exclude_globs: vec!["keep/**".into()],
            ..rule()
        };
        let preview = super::preview_rule(None, &engine, &rule, 10, true)
            .await
            .unwrap();
        assert_eq!(
            (
                preview.objects_deleted,
                preview.objects_excluded,
                preview.objects_not_due
            ),
            (2, 1, 1),
            "{preview:?}"
        );
        assert_eq!(preview.stored_bytes_affected, 14);
        let db = jobs_db();
        let out = super::run_rule(db.clone(), &engine, &rule, 10, "test", 3600, None, None)
            .await
            .unwrap();
        assert_eq!(
            (
                out.objects_deleted,
                out.objects_excluded,
                out.objects_not_due,
                out.bytes_affected
            ),
            (2, 1, 1, 14),
            "{out:?}"
        );
        let runs = db
            .lock()
            .await
            .jobs()
            .rule_recent_runs(RuleKind::Lifecycle, "r", 1)
            .unwrap();
        assert!(runs[0].counters_written, "the split is stored");
        let split = runs[0].counters;
        assert_eq!((split.deleted, split.excluded, split.not_due), (2, 1, 1));
    }

    /// #2: a run that a pause, a kill or a lost lease stops ends at the next
    /// object, deletes nothing more, and says so in its status. A pause and
    /// a lost lease keep the cursor; a kill drops it.
    #[tokio::test]
    async fn a_pause_kill_or_lost_lease_stops_the_run_at_the_next_object() {
        use crate::background::LeaseAlive;
        use crate::jobs::Control;
        for status in ["paused", "deferred", "cancelled", "failed"] {
            let dir = crate::storage::data_dir();
            let engine = fs_engine(dir.path()).await;
            store_all(&engine, &["x/1.bin", "x/2.bin"]).await;
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            let rule = LifecycleRule {
                name: format!("stop-{status}"),
                expire_after: Some("1ms".into()),
                ..rule()
            };
            let db = jobs_db();
            let run_id = {
                let db = db.lock().await;
                db.jobs()
                    .rule_ensure(RuleKind::Lifecycle, &rule.name, 0)
                    .unwrap();
                let id = db
                    .jobs()
                    .rule_run_begin(RuleKind::Lifecycle, &rule.name, 0, "test")
                    .unwrap();
                db.jobs()
                    .rule_seed_cursor(RuleKind::Lifecycle, &rule.name, "tok", Some("b|"))
                    .unwrap();
                match status {
                    "paused" => assert!(db
                        .jobs()
                        .rule_set_paused(RuleKind::Lifecycle, &rule.name, true)
                        .unwrap()),
                    "cancelled" => assert!(db
                        .jobs()
                        .rule_run_request_kill(RuleKind::Lifecycle, &rule.name, id)
                        .unwrap()),
                    // An apply removed the rule.
                    "deferred" => *db.live_rules.borrow_mut() = Some(Default::default()),
                    _ => {}
                }
                id
            };
            let lease = match status {
                "failed" => LeaseAlive::already_lost(),
                _ => LeaseAlive::always(),
            };
            let mut control = Control::of_rule(
                db.clone(),
                run_id,
                RuleKind::Lifecycle,
                &rule.name,
                lease,
                Some(crate::jobs::RuleDefinition::lifecycle(&rule)),
            );
            control.watch(super::STOP_POLL).await;
            let progress = super::RunProgress::new(db.clone(), run_id);
            let ctx = super::RunContext {
                run_id,
                max_failures_retained: 10,
                control: &control,
                progress: &progress,
            };
            let out = super::run_or_preview(
                Some(db.clone()),
                None,
                &engine,
                &rule,
                10,
                true,
                Some(ctx),
                None,
                None,
            )
            .await
            .unwrap();
            assert_eq!(out.status, status);
            assert_eq!(out.objects_deleted, 0);
            assert!(
                engine.head("b", "x/1.bin").await.is_ok(),
                "{status}: deleted"
            );
            let cursor = db
                .lock()
                .await
                .jobs()
                .rule_state(RuleKind::Lifecycle, &rule.name)
                .unwrap()
                .unwrap()
                .cursor;
            assert_eq!(
                cursor.is_some(),
                status != "cancelled",
                "{status}: cursor {cursor:?}"
            );
            if status == "failed" {
                assert_eq!(out.failures[0].error, super::LEASE_LOST);
            }
        }
    }

    /// A run that a maintenance job stops is `deferred`, not `succeeded`:
    /// it did not finish its scan. It keeps its cursor and is due again a
    /// minute later, not one rule delay later.
    /// Owner decision (#10 of the P3 review): a transition whose destination
    /// the encryption witness refuses stops the run as DEFERRED (cursor
    /// kept, no failure), not one failed copy per object. The page is done
    /// again on the next run, after the gate opens.
    #[tokio::test]
    async fn a_witness_refused_destination_defers_the_run() {
        let dir = crate::storage::data_dir();
        let cfg = Config::from_yaml_str(&format!(
            "storage:\n  filesystem: {}\n",
            dir.path().display()
        ))
        .unwrap();
        let engine = Arc::new(DynEngine::new(&cfg, None).await.unwrap());
        for b in ["b", "dst"] {
            engine.create_bucket(b).await.unwrap();
        }
        store_all(&engine, &["x/1.bin", "x/2.bin", "x/3.bin"]).await;
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let rule = LifecycleRule {
            name: "to-dst".into(),
            expire_after: Some("1ms".into()),
            action: crate::config_sections::LifecycleAction::Transition(
                crate::config_sections::LifecycleTransitionAction {
                    destination: crate::config_sections::BucketPrefix {
                        bucket: "dst".into(),
                        prefix: "cold/".into(),
                    },
                    delete_source_after_success: false,
                },
            ),
            ..rule()
        };
        let witness = engine.encryption_policies().witness_gate();
        witness.activate(std::time::Duration::from_secs(60));
        witness.synced();
        witness.set(crate::storage::WitnessGateState {
            refused: std::collections::HashMap::from([(
                ("default".to_string(), "dst".to_string()),
                "witness mismatch".to_string(),
            )]),
            witnessed: Default::default(),
        });
        let gate = Arc::new(crate::maintenance::gate::WriteGate::new());
        let probe = engine.clone();
        gate.set_write_refusal_probe(Arc::new(move |b: &str| probe.write_refusal(b)));
        let db = jobs_db();
        db.lock()
            .await
            .jobs()
            .rule_ensure(RuleKind::Lifecycle, &rule.name, 0)
            .unwrap();
        let run = |gate| {
            let (db, engine, rule) = (db.clone(), engine.clone(), rule.clone());
            async move {
                super::run_rule(db, &engine, &rule, 10, "scheduler", 3600, None, gate)
                    .await
                    .unwrap()
            }
        };
        let out = run(Some(gate.clone())).await;
        assert_eq!(out.status, "deferred", "{out:?}");
        assert_eq!((out.objects_copied, out.errors), (0, 0), "{out:?}");
        // The gate opens: the next run does the deferred page.
        witness.set(Default::default());
        let out = run(Some(gate)).await;
        assert_eq!(out.status, "completed", "{out:?}");
        assert_eq!(out.objects_copied, 3, "{out:?}");
    }

    /// A move rule into a name that a bucket lists in `previous_locations` fails its objects
    /// BEFORE the "destination already holds it" shortcut: the identical copies that a restore
    /// left there must never let the run delete the sources.
    #[tokio::test]
    async fn a_move_into_a_reserved_name_keeps_every_source() {
        const K: &str = "5555555555555555555555555555555555555555555555555555555555555555";
        let dir = crate::storage::data_dir();
        let make = |listing: &str| {
            Config::from_yaml_str(&format!(
                "storage:\n  filesystem: {}\n  buckets:\n    new:\n      encryption: {{ mode: aes256-gcm-proxy, key: \"{K}\", key_id: new-k{listing} }}\n",
                dir.path().display()
            ))
            .unwrap()
        };
        let transition = |delete_source_after_success| LifecycleRule {
            name: "to-dst".into(),
            expire_after: Some("1ms".into()),
            action: crate::config_sections::LifecycleAction::Transition(
                crate::config_sections::LifecycleTransitionAction {
                    destination: crate::config_sections::BucketPrefix {
                        bucket: "dst".into(),
                        prefix: String::new(),
                    },
                    delete_source_after_success,
                },
            ),
            ..rule()
        };
        // First engine: the destination holds identical copies (a restore).
        let first = Arc::new(DynEngine::new(&make(""), None).await.unwrap());
        for b in ["b", "dst"] {
            first.create_bucket(b).await.unwrap();
        }
        store_all(&first, &["x/1.bin", "x/2.bin"]).await;
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let db = jobs_db();
        let copy_rule = transition(false);
        db.lock()
            .await
            .jobs()
            .rule_ensure(RuleKind::Lifecycle, &copy_rule.name, 0)
            .unwrap();
        let out = super::run_rule(
            db.clone(),
            &first,
            &copy_rule,
            10,
            "scheduler",
            3600,
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(out.objects_copied, 2, "{out:?}");
        drop(first);
        // Second engine: `new` lists `dst`. The move rule must not delete a source.
        let engine = Arc::new(
            DynEngine::new(&make(", previous_locations: [dst]"), None)
                .await
                .unwrap(),
        );
        let db = jobs_db();
        let move_rule = transition(true);
        db.lock()
            .await
            .jobs()
            .rule_ensure(RuleKind::Lifecycle, &move_rule.name, 0)
            .unwrap();
        let out = super::run_rule(
            db.clone(),
            &engine,
            &move_rule,
            10,
            "scheduler",
            3600,
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!((out.objects_deleted, out.objects_moved), (0, 0), "{out:?}");
        assert!(out.errors >= 1, "{out:?}");
        for k in ["x/1.bin", "x/2.bin"] {
            assert!(engine.head("b", k).await.is_ok(), "{k} was deleted");
        }
    }

    #[tokio::test]
    async fn a_run_that_maintenance_stops_is_deferred_and_due_soon() {
        let dir = crate::storage::data_dir();
        let engine = fs_engine(dir.path()).await;
        store_all(&engine, &["x/1.bin", "x/2.bin"]).await;
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let rule = LifecycleRule {
            name: "gated".into(),
            expire_after: Some("1ms".into()),
            ..rule()
        };
        let db = jobs_db();
        {
            let db = db.lock().await;
            db.jobs()
                .rule_ensure(RuleKind::Lifecycle, &rule.name, 0)
                .unwrap();
            db.jobs()
                .rule_seed_cursor(RuleKind::Lifecycle, &rule.name, "tok", Some("b|"))
                .unwrap();
        }
        let gate = Arc::new(crate::maintenance::gate::WriteGate::new());
        gate.set_busy("b");
        let before = crate::lifecycle::current_unix_seconds();

        let out = super::run_rule(
            db.clone(),
            &engine,
            &rule,
            10,
            "scheduler",
            3600,
            None,
            Some(gate),
        )
        .await
        .unwrap();

        assert_eq!(out.status, "deferred");
        assert_eq!(out.objects_deleted, 0);
        assert!(engine.head("b", "x/1.bin").await.is_ok());
        let state = db
            .lock()
            .await
            .jobs()
            .rule_state(RuleKind::Lifecycle, &rule.name)
            .unwrap()
            .unwrap();
        assert_eq!(state.last_status, Some(RunStatus::Deferred));
        assert!(state.cursor.is_some(), "the cursor is kept");
        assert!(
            state.next_due_at <= before + 120,
            "due again soon, not one delay later: {}",
            state.next_due_at - before
        );
    }

    /// A maintenance job that arms while a page is copied waits for ONE
    /// object's copy: every object has its own admission, so the object
    /// after the arm defers the run. The gate here refuses from the
    /// third object on (a job armed in the middle of the page).
    #[tokio::test]
    async fn a_gate_armed_mid_page_stops_the_run_at_the_next_object() {
        let dir = crate::storage::data_dir();
        let engine = fs_engine(dir.path()).await;
        let keys = ["x/1.bin", "x/2.bin", "x/3.bin", "x/4.bin", "x/5.bin"];
        store_all(&engine, &keys).await;
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let rule = LifecycleRule {
            name: "mid-page".into(),
            expire_after: Some("1ms".into()),
            action: crate::config_sections::LifecycleAction::Transition(
                crate::config_sections::LifecycleTransitionAction {
                    destination: crate::config_sections::BucketPrefix {
                        bucket: "dst".into(),
                        prefix: "cold/".into(),
                    },
                    delete_source_after_success: false,
                },
            ),
            ..rule()
        };
        let copied = |engine: Arc<DynEngine>| async move {
            let mut n = 0;
            for key in keys {
                n += usize::from(engine.head("dst", &format!("cold/{key}")).await.is_ok());
            }
            n
        };
        let gate = Arc::new(crate::maintenance::gate::WriteGate::new());
        // Each object asks the gate once for "dst" (its admission): the
        // third ask is the one after the job armed.
        let asks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        gate.set_write_refusal_probe(Arc::new(move |bucket: &str| {
            (bucket == "dst" && asks.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1 >= 3)
                .then(|| "a job armed mid-page".to_string())
        }));
        let db = jobs_db();
        db.lock()
            .await
            .jobs()
            .rule_ensure(RuleKind::Lifecycle, &rule.name, 0)
            .unwrap();
        let out = super::run_rule(
            db.clone(),
            &engine,
            &rule,
            10,
            "scheduler",
            3600,
            None,
            Some(gate.clone()),
        )
        .await
        .unwrap();
        assert_eq!(out.status, "deferred", "{out:?}");
        assert_eq!(
            copied(engine.clone()).await,
            2,
            "no object is copied after the gate armed: {out:?}"
        );
        assert_eq!((out.objects_copied, out.errors), (2, 0), "{out:?}");
        assert_eq!(
            gate.inflight_writes("dst"),
            0,
            "no admission outlives the run"
        );
    }

    fn transition_rule(name: &str, delete_source: bool) -> LifecycleRule {
        LifecycleRule {
            name: name.into(),
            expire_after: Some("1ms".into()),
            action: crate::config_sections::LifecycleAction::Transition(
                crate::config_sections::LifecycleTransitionAction {
                    destination: crate::config_sections::BucketPrefix {
                        bucket: "dst".into(),
                        prefix: "cold/".into(),
                    },
                    delete_source_after_success: delete_source,
                },
            ),
            ..rule()
        }
    }

    /// Every bucket's disk is at level critical (the disk probe of the
    /// maintenance gate refuses a store anywhere).
    fn full_disk_gate() -> Arc<crate::maintenance::gate::WriteGate> {
        let gate = Arc::new(crate::maintenance::gate::WriteGate::new());
        gate.set_disk_refusal_probe(Arc::new(|b: &str| {
            Some(format!("the disk of '{b}' is full"))
        }));
        gate
    }

    /// Lifecycle expiry works at level critical: a delete frees space, so the
    /// run is neither deferred nor refused.
    #[tokio::test]
    async fn an_expiry_run_deletes_at_a_full_disk() {
        let dir = crate::storage::data_dir();
        let engine = fs_engine(dir.path()).await;
        store_all(&engine, &["x/1.bin", "x/2.bin"]).await;
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let rule = LifecycleRule {
            expire_after: Some("1ms".into()),
            ..rule()
        };
        let db = jobs_db();
        db.lock()
            .await
            .jobs()
            .rule_ensure(RuleKind::Lifecycle, &rule.name, 0)
            .unwrap();
        let gate = full_disk_gate();
        let out = super::run_rule(
            db,
            &engine,
            &rule,
            10,
            "scheduler",
            3600,
            None,
            Some(gate.clone()),
        )
        .await
        .unwrap();
        assert_ne!(out.status, "deferred", "{out:?}");
        assert_eq!(out.errors, 0, "{out:?}");
        for key in ["x/1.bin", "x/2.bin"] {
            assert!(engine.head("b", key).await.is_err(), "{key} expired");
        }
        assert_eq!(gate.inflight_writes("b"), 0);
    }

    /// A transition STORES into its destination: at level critical its run is
    /// deferred, nothing is copied and the source stays; the same rule with
    /// space moves its objects.
    #[tokio::test]
    async fn a_transition_run_waits_at_a_full_disk() {
        let dir = crate::storage::data_dir();
        let engine = fs_engine(dir.path()).await;
        store_all(&engine, &["x/1.bin", "x/2.bin"]).await;
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let rule = transition_rule("move", true);
        let db = jobs_db();
        db.lock()
            .await
            .jobs()
            .rule_ensure(RuleKind::Lifecycle, &rule.name, 0)
            .unwrap();
        let run = |gate: Arc<crate::maintenance::gate::WriteGate>| {
            super::run_rule(
                db.clone(),
                &engine,
                &rule,
                10,
                "scheduler",
                3600,
                None,
                Some(gate),
            )
        };
        let out = run(full_disk_gate()).await.unwrap();
        assert_eq!(out.status, "deferred", "{out:?}");
        assert_eq!((out.objects_copied, out.objects_moved), (0, 0), "{out:?}");
        assert!(engine.head("dst", "cold/x/1.bin").await.is_err());
        assert!(
            engine.head("b", "x/1.bin").await.is_ok(),
            "the source stays"
        );
        let out = run(Arc::new(crate::maintenance::gate::WriteGate::new()))
            .await
            .unwrap();
        assert_eq!(out.objects_moved, 2, "{out:?}");
        assert!(engine.head("dst", "cold/x/1.bin").await.is_ok());
    }

    /// R34-3: a move whose objects are at the destination already (the state after a stopped
    /// run) removes the sources and counts them: as moved AND as affected.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_move_that_found_its_objects_at_the_destination_counts_them() {
        let dir = crate::storage::data_dir();
        let engine = fs_engine(dir.path()).await;
        store_all(&engine, &["x/1.bin", "x/2.bin"]).await;
        for key in ["x/1.bin", "x/2.bin"] {
            engine
                .store(
                    crate::maintenance::gate::Admitted::for_test(),
                    "dst",
                    &format!("cold/{key}"),
                    b"payload",
                    None,
                    Default::default(),
                )
                .await
                .unwrap();
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let rule = transition_rule("move", true);
        let db = jobs_db();
        db.lock()
            .await
            .jobs()
            .rule_ensure(RuleKind::Lifecycle, &rule.name, 0)
            .unwrap();
        let out = super::run_rule(
            db.clone(),
            &engine,
            &rule,
            10,
            "scheduler",
            3600,
            None,
            None,
        )
        .await
        .unwrap();
        assert!(
            engine.head("b", "x/1.bin").await.is_err(),
            "the source is gone"
        );
        assert_eq!(out.objects_moved, 2, "{out:?}");
        assert_eq!(out.objects_affected, 2, "{out:?}");
        assert!(out.bytes_affected > 0, "{out:?}");
        assert!(
            out.objects_moved <= out.objects_affected,
            "moved is a part of affected"
        );
    }

    /// A maintenance job that arms the destination while a transition copy
    /// waits for its key lock cuts the copy: the object is no failure, the
    /// run defers, and the next run copies it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_transition_copy_cut_by_a_job_defers_the_run() {
        let dir = crate::storage::data_dir();
        let engine = fs_engine(dir.path()).await;
        store_all(&engine, &["x/1.bin"]).await;
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let rule = transition_rule("copy", false);
        let db = jobs_db();
        db.lock()
            .await
            .jobs()
            .rule_ensure(RuleKind::Lifecycle, &rule.name, 0)
            .unwrap();
        let held = engine
            .lock_object_write(
                crate::maintenance::gate::Admitted::for_test(),
                "dst",
                "cold/x/1.bin",
                crate::types::WriteOrigin::Client,
            )
            .await;
        let gate = Arc::new(crate::maintenance::gate::WriteGate::new());
        let run = |gate: Arc<crate::maintenance::gate::WriteGate>| {
            super::run_rule(
                db.clone(),
                &engine,
                &rule,
                10,
                "scheduler",
                3600,
                None,
                Some(gate),
            )
        };
        let first = run(gate.clone());
        let mut first = std::pin::pin!(first);
        tokio::select! {
            _ = &mut first => panic!("the run ended while its key lock was held"),
            () = crate::test_wait::until("the copy is counted and waits", || {
                gate.inflight_writes("dst") > 0
            }) => {}
        }
        gate.set_busy("dst");
        let out = tokio::time::timeout(std::time::Duration::from_secs(30), first)
            .await
            .expect("an armed job waited for a copy that waits for its lock")
            .unwrap();
        drop(held);
        assert_eq!(out.status, "deferred", "{out:?}");
        assert_eq!((out.objects_copied, out.errors), (0, 0), "{out:?}");
        assert!(engine.head("dst", "cold/x/1.bin").await.is_err());
        gate.clear("dst");
        let out = run(gate).await.unwrap();
        assert_eq!(out.objects_copied, 1, "{out:?}");
        assert!(engine.head("dst", "cold/x/1.bin").await.is_ok());
    }

    /// A move-mode run that a mid-page deferral stopped keeps the page's
    /// source deletes back while its copies stand. The next run meets the
    /// same objects: the destination already holds them, so it makes no
    /// second copy and sends no second event, and it deletes the source.
    #[tokio::test]
    async fn a_move_run_after_a_mid_page_deferral_copies_and_announces_once() {
        let dir = crate::storage::data_dir();
        let engine = fs_engine(dir.path()).await;
        let keys = ["x/1.bin", "x/2.bin", "x/3.bin", "x/4.bin", "x/5.bin"];
        store_all(&engine, &keys).await;
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let rule = transition_rule("move", true);
        let db = jobs_db();
        let mut config = Config::default();
        config.event_delivery.enabled = true;
        config.event_delivery.destinations =
            vec![crate::config_sections::EventDestination::webhook(
                "hook",
                "https://hook.example/x",
            )];
        crate::event_outbox::set_config_readers(&db, &config);
        db.lock()
            .await
            .jobs()
            .rule_ensure(RuleKind::Lifecycle, &rule.name, 0)
            .unwrap();

        let gate = Arc::new(crate::maintenance::gate::WriteGate::new());
        let asks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        gate.set_write_refusal_probe(Arc::new(move |bucket: &str| {
            (bucket == "dst" && asks.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1 >= 3)
                .then(|| "a job armed mid-page".to_string())
        }));
        let first = super::run_rule(
            db.clone(),
            &engine,
            &rule,
            10,
            "scheduler",
            3600,
            None,
            Some(gate),
        )
        .await
        .unwrap();
        assert_eq!(first.status, "deferred", "{first:?}");
        assert_eq!(first.objects_scanned, 3, "{first:?}");
        for key in keys {
            assert!(
                engine.head("b", key).await.is_ok(),
                "{key}: the page's deletes wait for the resume"
            );
        }

        let second = super::run_rule(
            db.clone(),
            &engine,
            &rule,
            10,
            "scheduler",
            3600,
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(second.errors, 0, "{second:?}");
        crate::event_outbox::flush_appends(&db).await;
        for key in keys {
            assert!(
                engine.head("b", key).await.is_err(),
                "{key}: source deleted"
            );
            assert!(
                engine.head("dst", &format!("cold/{key}")).await.is_ok(),
                "{key}: destination holds it"
            );
        }
        let rows = db.lock().await.event_outbox_since(0, 100).unwrap();
        let mut announced: Vec<String> = rows
            .iter()
            .filter(|r| r.kind == "LifecycleTransitioned")
            .map(|r| r.key.clone())
            .collect();
        announced.sort();
        let expected: Vec<String> = keys.iter().map(|k| format!("cold/{k}")).collect();
        assert_eq!(announced, expected, "one transition event for each object");
    }

    fn meta_of(
        sha: &str,
        content_type: Option<&str>,
        user: &[(&str, &str)],
    ) -> crate::types::FileMetadata {
        let mut m = crate::types::FileMetadata::fallback(
            "k".into(),
            7,
            "md5".into(),
            chrono::Utc::now(),
            content_type.map(str::to_string),
            crate::types::StorageInfo::Passthrough,
        );
        m.file_sha256 = sha.into();
        m.user_metadata = user
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        m
    }

    /// A move skips its copy, and deletes its source, only for a
    /// destination that is the same object: the same bytes, the same
    /// content type and the same user metadata. The proxy's own keys (`dg-`
    /// and the rule's provenance key) are not the object's.
    #[test]
    fn a_destination_stands_for_its_source_only_when_it_is_the_same_object() {
        let source = meta_of("aa", Some("text/plain"), &[("owner", "dana")]);
        let ours = meta_of(
            "aa",
            Some("text/plain"),
            &[
                ("owner", "dana"),
                (crate::transfer::LIFECYCLE_RULE_METADATA_KEY, "r"),
                ("dg-extra", "1"),
                ("DG-Upper", "2"),
            ],
        );
        assert!(super::destination_holds_it(&source, &ours));
        for (why, other) in [
            (
                "bytes",
                meta_of("bb", Some("text/plain"), &[("owner", "dana")]),
            ),
            (
                "content type",
                meta_of("aa", Some("image/png"), &[("owner", "dana")]),
            ),
            ("no content type", meta_of("aa", None, &[("owner", "dana")])),
            (
                "user metadata",
                meta_of("aa", Some("text/plain"), &[("owner", "bob")]),
            ),
            ("missing metadata", meta_of("aa", Some("text/plain"), &[])),
        ] {
            assert!(!super::destination_holds_it(&source, &other), "{why}");
        }
    }

    /// A delete whose copy was skipped re-reads its destination right
    /// before the source delete: a destination that is gone or changed
    /// since the plan keeps the source (the next run copies again).
    #[tokio::test]
    async fn a_skipped_copy_deletes_its_source_only_while_the_destination_holds_it() {
        let dir = crate::storage::data_dir();
        let engine = fs_engine(dir.path()).await;
        store_all(&engine, &["x/1.bin", "x/2.bin", "x/3.bin"]).await;
        let source = engine.head("b", "x/1.bin").await.unwrap();
        // 1: the destination holds it; 2: it was overwritten after the
        // plan; 3: it is gone.
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "dst",
                "cold/x/1.bin",
                b"payload",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "dst",
                "cold/x/2.bin",
                b"changed!",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        let planned = |key: &str| {
            let mut d = super::PlannedDelete::of(key, &source, "transition-source-delete", false);
            d.dest_check = Some(super::DestCheck {
                bucket: "dst".into(),
                key: format!("cold/{key}"),
                source: source.clone(),
            });
            d
        };
        let mut out = super::LifecycleRunOutcome::default();
        let kept = super::verified_deletes(
            &engine,
            vec![planned("x/1.bin"), planned("x/2.bin"), planned("x/3.bin")],
            &mut out,
        )
        .await;
        let keys: Vec<&str> = kept.iter().map(|d| d.key.as_str()).collect();
        assert_eq!(keys, ["x/1.bin"]);
        assert_eq!(out.objects_skipped, 2);

        // And the batch itself runs the re-check: its delete of an object
        // whose destination is gone deletes nothing.
        let mut out = super::LifecycleRunOutcome::default();
        let windows = crate::maintenance::gate::admit_all(None, &["b"]).unwrap();
        let stopped = super::delete_planned(
            None,
            &engine,
            &windows,
            &rule(),
            vec![planned("x/3.bin")],
            &|| true,
            None,
            &mut out,
            10,
        )
        .await
        .unwrap();
        assert!(!stopped);
        assert!(
            engine.head("b", "x/3.bin").await.is_ok(),
            "the source stays while its destination is gone"
        );
        assert_eq!(out.objects_affected, 0);
    }

    /// The page's delete batch is admitted again before it runs: a job that
    /// armed after the page's objects were planned stops it. The gate here
    /// refuses the fourth ask, which is the batch's (three objects ask once
    /// each).
    #[tokio::test]
    async fn the_delete_batch_of_a_page_is_admitted_again() {
        let dir = crate::storage::data_dir();
        let engine = fs_engine(dir.path()).await;
        let keys = ["x/1.bin", "x/2.bin", "x/3.bin"];
        store_all(&engine, &keys).await;
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let rule = LifecycleRule {
            name: "batch".into(),
            expire_after: Some("1ms".into()),
            ..rule()
        };
        let db = jobs_db();
        db.lock()
            .await
            .jobs()
            .rule_ensure(RuleKind::Lifecycle, &rule.name, 0)
            .unwrap();
        let gate = Arc::new(crate::maintenance::gate::WriteGate::new());
        let asks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        gate.set_write_refusal_probe(Arc::new(move |bucket: &str| {
            (bucket == "b" && asks.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1 >= 4)
                .then(|| "a job armed before the batch".to_string())
        }));
        let out = super::run_rule(
            db,
            &engine,
            &rule,
            10,
            "scheduler",
            3600,
            None,
            Some(gate.clone()),
        )
        .await
        .unwrap();
        assert_eq!(out.status, "deferred", "{out:?}");
        for key in keys {
            assert!(engine.head("b", key).await.is_ok(), "{key}: not deleted");
        }
        assert_eq!(
            gate.inflight_writes("b"),
            0,
            "no admission outlives the run"
        );
    }

    #[test]
    fn only_a_deferred_run_is_due_again_soon() {
        assert_eq!(super::next_due_delay("deferred", 3600), 60);
        assert_eq!(super::next_due_delay("completed", 3600), 3600);
        assert_eq!(super::next_due_delay("paused", 0), 1);
    }

    /// An unchanged object is still deleted (the guard must not block the rule).
    #[tokio::test]
    async fn age_delete_removes_an_unchanged_object() {
        let dir = crate::storage::data_dir();
        let engine = fs_engine(dir.path()).await;
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "u.bin",
                b"x",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        let snapshot = engine.head("b", "u.bin").await.unwrap();
        let _ = execute_action(
            None,
            &engine,
            &rule(),
            "u.bin",
            &snapshot,
            &PlannedLifecycleAction::Delete,
        )
        .await
        .unwrap();
        assert!(engine.head("b", "u.bin").await.is_err());
    }

    /// retain-newest may rank+delete ONLY over a complete, non-truncated
    /// collect — a partial set (early defer/lease break OR budget overrun)
    /// must never be acted on (set-relative, no resume cursor → data loss).
    /// P4.3: the delete events of one page are one outbox insert (one
    /// commit), not one per deleted object.
    /// Review of #166: the admission is built from the trimmed write
    /// buckets (`rule_write_buckets`), while the delete checks the rule's
    /// raw `bucket`: a name with spaces around it tripped the check. Both
    /// sides compare trimmed now.
    #[test]
    fn a_bucket_name_with_spaces_is_covered_by_its_admission() {
        let mut r = rule();
        r.bucket = " b ".into();
        let windows = super::admit_write_windows(&r, None, false).unwrap();
        assert!(windows.covers(&r.bucket), "{windows:?}");
        assert!(windows.covers("B"));
        assert!(!windows.covers("other"));
    }

    #[tokio::test]
    async fn a_page_of_deletes_appends_its_events_in_one_commit() {
        let dir = crate::storage::data_dir();
        let engine = fs_engine(dir.path()).await;
        let dbdir = crate::storage::data_dir();
        let db = Arc::new(tokio::sync::Mutex::new(
            crate::config_db::JobsDb::open_or_create(&dbdir.path().join("c.db"), "pw").unwrap(),
        ));
        let mut deletes = Vec::new();
        for i in 0..20 {
            let key = format!("k{i:02}.bin");
            engine
                .store(
                    crate::maintenance::gate::Admitted::for_test(),
                    "b",
                    &key,
                    b"x",
                    None,
                    Default::default(),
                )
                .await
                .unwrap();
            let meta = engine.head("b", &key).await.unwrap();
            deletes.push(super::PlannedDelete::of(&key, &meta, "delete", true));
        }
        let before = crate::event_outbox::pages_written(&*db.lock().await);
        let mut out = super::LifecycleRunOutcome::default();
        let windows = crate::maintenance::gate::admit_all(None, &["b"]).unwrap();
        let stopped = super::delete_planned(
            Some(&db),
            &engine,
            &windows,
            &rule(),
            deletes,
            &|| true,
            None,
            &mut out,
            10,
        )
        .await
        .unwrap();
        assert!(!stopped);
        assert_eq!(out.objects_affected, 20);
        let pages = crate::event_outbox::pages_written(&*db.lock().await) - before;
        let rows = db.lock().await.event_outbox_since(0, 100).unwrap();
        assert_eq!(rows.len(), 20, "every deleted key has its event");
        assert!(
            rows.iter().all(|r| r.kind == "LifecycleExpired"),
            "{rows:?}"
        );
        assert!(pages <= 10, "one commit for the page, wrote {pages} pages");
    }

    /// A run dropped after some keys were deleted and before the page's
    /// flush still stores their events (through the batched writer).
    #[tokio::test]
    async fn a_dropped_batch_still_stores_its_buffered_events() {
        let db = Arc::new(tokio::sync::Mutex::new(
            crate::config_db::JobsDb::in_memory("pw").unwrap(),
        ));
        let events = super::DeleteEvents {
            db: Some(db.clone()),
            rule_name: "r".into(),
            bucket: "b".into(),
            expire_after: None,
            actions: Default::default(),
            pending: Default::default(),
        };
        let meta = crate::types::FileMetadata::fallback(
            "k".into(),
            1,
            "e".into(),
            chrono::Utc::now(),
            None,
            crate::types::StorageInfo::Passthrough,
        );
        events
            .publish(
                "k",
                &crate::deltaglider::DeleteOutcome::Deleted(Box::new(meta)),
            )
            .await;
        drop(events);
        tokio::task::yield_now().await; // the spawned append queues
        crate::event_outbox::flush_appends(&db).await;
        let rows = db.lock().await.event_outbox_since(0, 10).unwrap();
        assert_eq!(rows.len(), 1, "the deleted key lost its event");
    }

    /// A run cut while a key's DELETE is in flight: the key still goes (its
    /// own task) and so does its `LifecycleExpired` event (D1, #171).
    #[tokio::test]
    async fn a_run_cut_in_a_delete_still_stores_that_keys_event() {
        let (engine, fake) = crate::deltaglider::s3_engine().await;
        let keys = crate::deltaglider::store_deltas(&engine, "run", 3).await;
        let db = Arc::new(tokio::sync::Mutex::new(
            crate::config_db::JobsDb::in_memory("pw").unwrap(),
        ));
        let mut deletes = Vec::new();
        for key in &keys {
            let meta = engine.head("b", key).await.unwrap();
            deletes.push(super::PlannedDelete::of(key, &meta, "delete", true));
        }
        fake.set_delete_delay_ms(300);
        let mut out = super::LifecycleRunOutcome::default();
        let windows = crate::maintenance::gate::admit_all(None, &["b"]).unwrap();
        let rule = rule();
        let run = super::delete_planned(
            Some(&db),
            &engine,
            &windows,
            &rule,
            deletes,
            &|| true,
            None,
            &mut out,
            10,
        );
        assert!(fake.cut_at(run, |r| r.starts_with("DELETE /b/run/")).await);
        crate::test_wait::until_async("the deleted key got its event", || async {
            crate::event_outbox::flush_appends(&db).await;
            db.lock().await.event_outbox_count(None).unwrap() > 0
        })
        .await;
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
        crate::event_outbox::flush_appends(&db).await;
        let rows = db.lock().await.event_outbox_since(0, 10).unwrap();
        assert_eq!(rows.len(), 1, "one event, for the one key that went");
        assert_eq!(rows[0].key, keys[0]);
    }

    #[test]
    fn retain_newest_delete_gate() {
        assert!(
            retain_newest_may_delete(false, false),
            "complete collect → may delete"
        );
        assert!(
            !retain_newest_may_delete(true, false),
            "incomplete collect → abort"
        );
        assert!(
            !retain_newest_may_delete(false, true),
            "budget-truncated → abort"
        );
        assert!(!retain_newest_may_delete(true, true), "both → abort");
    }
}

/// A rule lease of `owner` held through the node-local store.
#[cfg(test)]
fn local_lease(
    db: &Arc<Mutex<JobsDb>>,
    owner: &str,
    ttl_secs: i64,
    heartbeat_secs: i64,
) -> RuleLease {
    RuleLease {
        coordination: crate::coordination::DynCoordinationLease::new_arc(
            crate::coordination::LocalLease::new(db.clone()),
        ),
        owner: owner.into(),
        ttl_secs,
        heartbeat_secs,
    }
}

#[cfg(test)]
mod aborted_run_lease_tests {
    use super::*;
    use crate::config::Config;
    use crate::deltaglider::DeltaGliderEngine;
    use crate::storage::DynStorageBackend;
    use crate::storage::FilesystemBackend;

    /// The run's lease heartbeat is a detached task, aborted only on the
    /// normal return. A run that unwinds (panic in the spawned run-now task)
    /// or whose future is dropped leaves the heartbeat renewing the lease
    /// forever: run-now, the scheduler and rule delete are refused until a
    /// restart. The future drop stands in for the unwind here.
    #[tokio::test]
    async fn an_aborted_run_does_not_keep_its_lease_alive() {
        let dir = crate::storage::data_dir();
        let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(
            FilesystemBackend::new(crate::storage::marked_root(dir.path()))
                .await
                .unwrap(),
        );
        let engine: Arc<DynEngine> = Arc::new(DeltaGliderEngine::new_with_backend(
            Arc::new(backend),
            &Config::default(),
            None,
        ));
        engine.create_bucket("b").await.unwrap();
        for i in 0..50 {
            engine
                .store(
                    crate::maintenance::gate::Admitted::for_test(),
                    "b",
                    &format!("k{i}.bin"),
                    b"x",
                    None,
                    Default::default(),
                )
                .await
                .unwrap();
        }
        let db = Arc::new(Mutex::new(JobsDb::in_memory("k").unwrap()));
        let rule = crate::config_sections::LifecycleRule {
            name: "r".to_string(),
            enabled: true,
            bucket: "b".to_string(),
            prefix: String::new(),
            action: Default::default(),
            expire_after: Some("1d".to_string()),
            include_globs: vec![],
            exclude_globs: vec![],
            batch_size: 100,
        };
        let now = crate::lifecycle::current_unix_seconds();
        {
            let d = db.lock().await;
            d.jobs().rule_ensure(RuleKind::Lifecycle, "r", now).unwrap();
            assert!(d
                .jobs()
                .rule_lease_acquire(RuleKind::Lifecycle, "r", "X", now, 2)
                .unwrap());
        }
        let run_id = begin_run(&db, &rule, "run-now").await.unwrap();
        let fut = run_begun_rule(
            db.clone(),
            &engine,
            &rule,
            10,
            run_id,
            60,
            Some(local_lease(&db, "X", 2, 1)),
            None,
        );
        let _ = tokio::time::timeout(std::time::Duration::ZERO, fut).await;
        tokio::time::sleep(std::time::Duration::from_millis(3500)).await;
        let now = crate::lifecycle::current_unix_seconds();
        assert!(
            db.lock()
                .await
                .jobs()
                .rule_lease_acquire(RuleKind::Lifecycle, "r", "Y", now, 2)
                .unwrap(),
            "the lease of a run that is gone is still renewed"
        );
    }
}

#[cfg(test)]
mod heartbeat_db_error_tests {
    use super::*;

    /// A DB error on one renew (a locked or busy DB) is not a lost lease:
    /// the lease is still ours until its TTL. The heartbeat read the error
    /// as "lost" and stopped the run.
    #[tokio::test]
    async fn a_db_error_on_one_renew_does_not_lose_the_lease() {
        let db = Arc::new(Mutex::new(JobsDb::in_memory("k").unwrap()));
        let now = crate::lifecycle::current_unix_seconds();
        {
            let d = db.lock().await;
            d.jobs().rule_ensure(RuleKind::Lifecycle, "r", now).unwrap();
            assert!(d
                .jobs()
                .rule_lease_acquire(RuleKind::Lifecycle, "r", "X", now, 30)
                .unwrap());
            // Every statement on the table fails until it is renamed back.
            d.conn
                .execute_batch("ALTER TABLE job_rules RENAME TO job_rules_off")
                .unwrap();
        }
        let run = RunCtx::rule(
            db.clone(),
            RuleKind::Lifecycle,
            "r",
            1,
            Some(local_lease(&db, "X", 30, 1)),
            crate::jobs::RuleDefinition::for_test(),
        );
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        db.lock()
            .await
            .conn
            .execute_batch("ALTER TABLE job_rules_off RENAME TO job_rules")
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
        let alive = run.control.lease_alive();
        run.finish();
        assert!(alive, "one failed renew marked a live lease lost");
    }
}

#[cfg(test)]
#[path = "walk_tests.rs"]
mod walk_tests;
