// SPDX-License-Identifier: BUSL-1.1

//! Replication worker: executes one full run of a single rule against
//! a live engine + jobs DB.
//!
//! What `run_rule` does (H1+H2+H3+M1 fixes wave):
//!
//! 1. Loops engine `list_objects` pages until exhaustion. After each
//!    page the worker persists the run cursor (`job_runs.cursor`)
//!    so a crash mid-run resumes on the next tick instead of starting
//!    over from page 1.
//! 2. Per-object: HEAD destination, consult planner, copy through
//!    `crate::transfer` (engine-routed).
//!    Preserves the H1 multipart-ETag identity across replication.
//! 3. After the forward-copy pass, when `replicate_deletes` is true,
//!    paginates the destination prefix and deletes any key not present
//!    on source.
//! 4. Records per-object failures into the failure ring.
//! 5. Final status: `"failed"` when ANY copy/delete errored, else
//!    `"completed"`. Pre-fix the status was only flipped to failed when
//!    EVERY copy failed, so dashboards reading `last_status` got a
//!    silent partial failure.
//!
//! Resumability: after a successful complete pass the
//! `continuation_token` is cleared. If the worker crashes mid-pass,
//! `reconcile_on_boot` flips the running row to `failed` but the token
//! stays — next legitimate run resumes from the saved cursor.

use super::planner::{normalize_prefix, rule_selector};
use super::walk;
use super::{current_unix_seconds, RunTotals};
use crate::config_db::job_store::{FailureInsert, RuleKind, RunStatus};
use crate::config_db::JobsDb;
use crate::config_sections::ReplicationRule;
use crate::deltaglider::DynEngine;
use crate::event_outbox::{EventKind, EventSource, NewEvent};
use crate::job_loop::MAX_JOB_PAGES;
use crate::jobs::{RuleLease, RunCtx, Stop};
use crate::metrics::{bump_peak, Metrics};
use crate::transfer::{
    CopyStrategy, ObjectTransferRequest, TransferProvenance, REPLICATION_RULE_METADATA_KEY,
};
use crate::types::FileMetadata;
use futures::stream::StreamExt;
use std::sync::Arc;
use tokio::sync::Mutex;
use tracing::{debug, info, warn};

mod driver;

/// One object currently being copied — feeds the Jobs UI so a slow-moving
/// counter is explained ("copying big.tar.gz · 4.2 GB"). In-memory and
/// node-local by design: this is LIVE progress, not durable state (a restart
/// or kill simply clears it via the RAII guards).
#[derive(Clone, serde::Serialize)]
pub struct InFlightCopy {
    pub key: String,
    pub size: u64,
    pub started_unix: i64,
}

static INFLIGHT: std::sync::LazyLock<
    parking_lot::Mutex<std::collections::HashMap<String, Vec<InFlightCopy>>>,
> = std::sync::LazyLock::new(Default::default);

/// Snapshot of a rule's in-flight copies for the admin jobs API,
/// largest-first (the big file is the one that explains the wait).
pub fn inflight_snapshot(rule: &str) -> Vec<InFlightCopy> {
    let map = INFLIGHT.lock();
    let mut v = map.get(rule).cloned().unwrap_or_default();
    v.sort_by_key(|e| std::cmp::Reverse(e.size));
    v
}

/// RAII registration of one in-flight copy: inserted on construction, removed
/// on drop — a killed page (its collect future dropped) cleans up implicitly.
struct InFlightGuard {
    rule: String,
    key: String,
}

impl InFlightGuard {
    fn new(rule: &str, key: &str, size: u64) -> Self {
        INFLIGHT
            .lock()
            .entry(rule.to_string())
            .or_default()
            .push(InFlightCopy {
                key: key.to_string(),
                size,
                started_unix: current_unix_seconds(),
            });
        Self {
            rule: rule.to_string(),
            key: key.to_string(),
        }
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let mut map = INFLIGHT.lock();
        if let Some(v) = map.get_mut(&self.rule) {
            if let Some(pos) = v.iter().position(|e| e.key == self.key) {
                v.remove(pos);
            }
            if v.is_empty() {
                map.remove(&self.rule);
            }
        }
    }
}

/// Live walk progress for the Jobs UI, updated at each driver checkpoint.
/// In-memory and node-local by design — live progress, not durable state.
#[derive(Clone, Default)]
pub struct WalkProgress {
    pub dirs_completed: u64,
    pub dirs_pending: u64,
    /// The directory currently being scanned (ABSOLUTE — rule prefix
    /// re-applied for display), or None between checkpoints / at the end.
    pub scanning: Option<String>,
}

static WALK_PROGRESS: std::sync::LazyLock<
    parking_lot::Mutex<std::collections::HashMap<String, WalkProgress>>,
> = std::sync::LazyLock::new(Default::default);

/// Snapshot of a rule's walk progress for the admin jobs API.
pub fn walk_snapshot(rule: &str) -> Option<WalkProgress> {
    WALK_PROGRESS.lock().get(rule).cloned()
}

/// RAII: clears the walk-progress entry when the run ends, however it ends.
struct WalkProgressGuard(String);

impl Drop for WalkProgressGuard {
    fn drop(&mut self) {
        WALK_PROGRESS.lock().remove(&self.0);
    }
}

/// One completed driver operation, fed back into the WalkMachine (plus the
/// driver-side bookkeeping the machine doesn't need: totals, abort flags).
enum DriverDone {
    List {
        req_id: u64,
        result: Result<walk::RelListing, String>,
    },
    Heads {
        req_id: u64,
        side: walk::Side,
        results: Vec<(String, walk::HeadResult)>,
        /// Fresh HEADs to remember in the parity cache: (rel key, stored
        /// version of its listing, metadata).
        fresh: Vec<(String, String, FileMetadata)>,
    },
    Copy {
        item_id: u64,
        rel_key: String,
        res: Box<PerObjectResult>,
    },
    /// One batch of deletes: per item, (item, deleted, error). `deferred`:
    /// the maintenance gate refused the items left out of `results`
    /// (F9): they stay unsettled and the run stops as deferred.
    Deletes {
        sent: usize,
        results: Vec<(u64, bool, Option<String>)>,
        deferred: Option<String>,
    },
}

/// (bucket, normalized rule prefix) for one side of the walk.
fn side_target(
    rule: &ReplicationRule,
    source_prefix: &str,
    dest_prefix: &str,
    side: walk::Side,
) -> (String, String) {
    match side {
        walk::Side::Src => (rule.source.bucket.clone(), source_prefix.to_string()),
        walk::Side::Dest => (rule.destination.bucket.clone(), dest_prefix.to_string()),
    }
}

/// Convert an engine listing page into the machine's relative form: strip the
/// side prefix VERBATIM (never normalize — `a//x` stays distinct from `a/x`)
/// and interleave objects + collapsed prefixes in engine (lexicographic)
/// order. Engine continuation tokens are user-visible keys under the listing
/// prefix on every backend, so they strip the same way; a key outside the
/// prefix is an engine bug and fails the listing loudly (safe direction).
fn to_rel_listing(
    page: crate::deltaglider::ListObjectsPage,
    side_prefix: &str,
) -> Result<walk::RelListing, String> {
    let strip = |k: &str| -> Result<String, String> {
        k.strip_prefix(side_prefix)
            .map(str::to_string)
            .ok_or_else(|| format!("listing entry {k:?} outside prefix {side_prefix:?}"))
    };
    let mut entries: Vec<walk::RelEntry> =
        Vec::with_capacity(page.objects.len() + page.common_prefixes.len());
    let mut objs = page.objects.into_iter().peekable();
    let mut dirs = page.common_prefixes.into_iter().peekable();
    loop {
        let take_obj = match (objs.peek(), dirs.peek()) {
            (Some((ok, _)), Some(dp)) => ok.as_str() <= dp.as_str(),
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => break,
        };
        if take_obj {
            let (k, meta) = objs.next().expect("peeked");
            entries.push(walk::RelEntry {
                path: strip(&k)?,
                kind: walk::EntryKind::Obj(Box::new(meta)),
            });
        } else {
            let d = dirs.next().expect("peeked");
            entries.push(walk::RelEntry {
                path: strip(&d)?,
                kind: walk::EntryKind::Dir,
            });
        }
    }
    let next_token = match page.next_continuation_token {
        Some(t) => Some(strip(&t)?),
        None => None,
    };
    Ok(walk::RelListing {
        entries,
        truncated: page.is_truncated,
        next_token,
    })
}

/// The delete pipeline (faithful mirror) for a batch of destination-only
/// keys: their source keys are re-checked absent, folder by folder (one
/// listing each, not one HEAD per key; delete ONLY when absent, preserve on
/// any error), then the destination deletes go through
/// `DeltaGliderEngine::delete_batch` (one reclaim check per folder, not per
/// key). No provenance check — the destination is dedicated to this rule,
/// so any key absent at source is removed regardless of who wrote it.
/// DB-FREE by contract (see `copy_one_object`) — failure text rides back in
/// `DriverDone::Deletes` for the driver to persist.
async fn execute_deletes(
    engine: &Arc<DynEngine>,
    gate: Option<&Arc<crate::maintenance::gate::WriteGate>>,
    src_bucket: &str,
    dst_bucket: &str,
    items: Vec<(u64, super::mirror_delete::MirrorDelete)>,
) -> DriverDone {
    // Same test-only stall as the copy path: lets a kill land
    // deterministically mid-delete (inert in prod).
    maybe_pass_stall().await;
    let deletes: Vec<super::mirror_delete::MirrorDelete> =
        items.iter().map(|(_, d)| d.clone()).collect();
    let outcomes =
        super::mirror_delete::delete_mirrored(engine, gate, src_bucket, dst_bucket, &deletes).await;
    let mut deferred = None;
    let results = items
        .iter()
        .zip(outcomes)
        .filter_map(|((item_id, _), outcome)| {
            use super::mirror_delete::MirrorOutcome;
            Some(match outcome {
                MirrorOutcome::Deleted { existed } => (*item_id, existed, None),
                // The source reappeared — nothing to replicate.
                MirrorOutcome::SourceBack => (*item_id, false, None),
                MirrorOutcome::Failed(f) => (*item_id, false, Some(f.message)),
                MirrorOutcome::Deferred(why) => {
                    deferred.get_or_insert_with(|| why.into_reason());
                    return None;
                }
            })
        })
        .collect();
    DriverDone::Deletes {
        sent: items.len(),
        results,
        deferred,
    }
}

/// RAII guard for one in-flight replication object. Increments
/// `objects_inflight` (+peak) on construction and decrements on drop so the
/// gauge always settles, even on an early return/abort.
struct ObjectGuard {
    metrics: Arc<Metrics>,
}

impl ObjectGuard {
    fn new(metrics: Arc<Metrics>) -> Self {
        metrics.replication_objects_inflight.inc();
        bump_peak(
            &metrics.replication_objects_inflight,
            &metrics.replication_objects_inflight_peak,
        );
        Self { metrics }
    }
}

impl Drop for ObjectGuard {
    fn drop(&mut self) {
        self.metrics.replication_objects_inflight.dec();
    }
}

/// Test seam: when `DGP_TEST_OBJECT_BARRIER=1`, async-sleep a fixed delay
/// (`DGP_TEST_OBJECT_DELAY_MS`, default 150ms) so >=`transfers` objects are
/// co-resident → the objects-inflight peak deterministically reaches the
/// configured object concurrency. Inert in prod.
async fn maybe_object_barrier() {
    if let Some(ms) = crate::config::test_seams::test_seams().object_delay_ms {
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
    }
}

/// Test-only per-object stall, called in BOTH the forward-copy pass (inside the
/// per-object timeout scope, so the object-timeout Elapsed arm is testable) AND
/// the delete pass (so a kill lands deterministically mid-delete). Sleeps
/// `DGP_TEST_COPY_STALL_MS` ms when set (>0) — the env var keeps its historical
/// name. Inert in prod (unset → no-op).
async fn maybe_pass_stall() {
    let ms = crate::config::test_seams::test_seams().copy_stall_ms;
    if ms > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
    }
}

/// User-metadata key stamped on objects created by replication so the
/// delete pass (H2 fix) can tell its own copies apart from objects
/// written by other rules or operators sharing the same destination
/// prefix. Value is the rule name.
///
/// Why a user-metadata key (not a system-managed marker): user-metadata
/// round-trips through both backends without any DG-specific plumbing,
/// survives encryption (per-backend SSE doesn't encrypt user-metadata),
/// and is visible to operators auditing what wrote a given object.
/// Outcome of a single run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOutcome {
    /// The terminal status of the run.
    pub status: RunStatus,
    pub totals: RunTotals,
}

/// Per-run concurrency knobs (Phase B+). `transfers` = concurrent objects
/// per page; `upload_concurrency` = in-flight parts per streaming object;
/// `dir_concurrency` = concurrent directory listings in the reconcile walk.
#[derive(Debug, Clone, Copy)]
pub struct RunConcurrency {
    pub transfers: u32,
    pub upload_concurrency: u32,
    pub dir_concurrency: u32,
}

impl Default for RunConcurrency {
    fn default() -> Self {
        Self {
            transfers: crate::transfer_plan::TRANSFERS as u32,
            upload_concurrency: crate::transfer_plan::UPLOAD_CONCURRENCY as u32,
            dir_concurrency: 4,
        }
    }
}

/// [`run_rule_gated`] without the backend health gate.
#[allow(clippy::too_many_arguments)]
pub async fn run_rule(
    db: Arc<Mutex<JobsDb>>,
    engine: &Arc<DynEngine>,
    rule: &ReplicationRule,
    max_failures_retained: u32,
    object_timeout: Option<std::time::Duration>,
    object_skip_after_failures: u32,
    triggered_by: &str,
    lease: Option<RuleLease>,
    concurrency: RunConcurrency,
    write_gate: Option<Arc<crate::maintenance::gate::WriteGate>>,
) -> Result<(i64, RunOutcome), crate::config_db::ConfigDbError> {
    run_rule_gated(
        db,
        engine,
        rule,
        max_failures_retained,
        object_timeout,
        object_skip_after_failures,
        triggered_by,
        lease,
        concurrency,
        write_gate,
        None,
    )
    .await
}

/// One run of `rule`. With `health`, the run defers (stops, cursor kept)
/// at a control boundary where the backend of its source or destination is
/// gated, as for a maintenance job on its destination.
#[allow(clippy::too_many_arguments)]
pub async fn run_rule_gated(
    db: Arc<Mutex<JobsDb>>,
    engine: &Arc<DynEngine>,
    rule: &ReplicationRule,
    max_failures_retained: u32,
    object_timeout: Option<std::time::Duration>,
    object_skip_after_failures: u32,
    triggered_by: &str,
    lease: Option<RuleLease>,
    concurrency: RunConcurrency,
    write_gate: Option<Arc<crate::maintenance::gate::WriteGate>>,
    health: Option<super::backend_gate::RunHealthGate>,
) -> Result<(i64, RunOutcome), crate::config_db::ConfigDbError> {
    let transfers = concurrency.transfers.clamp(1, 64) as usize;
    let upload_concurrency = concurrency.upload_concurrency.clamp(1, 16) as usize;
    let started_at = current_unix_seconds();

    // Look up the saved continuation token to resume from a prior tick.
    // Cleared at the end of a successful complete pass.
    let (run_id, continuation, after_pause_stop) = {
        let db = db.lock().await;
        db.jobs()
            .rule_ensure(RuleKind::Replication, &rule.name, started_at)?;
        let state = db.jobs().rule_state(RuleKind::Replication, &rule.name)?;
        let paused_at_start = state.as_ref().is_some_and(|s| s.paused);
        // The previous run stopped on a pause (its cursor is kept).
        let after_pause_stop = state
            .as_ref()
            .is_some_and(|s| s.last_status == Some(PAUSED_STOP_STATUS));
        let resume_token = state.and_then(|s| s.cursor);
        let id = db.jobs().rule_run_begin(
            RuleKind::Replication,
            &rule.name,
            started_at,
            triggered_by,
        )?;
        // A run-now is a deliberate ONE-OFF: it runs even a rule that is
        // paused when it starts. A pause clicked after a resume stops it.
        if triggered_by == "run-now" && paused_at_start {
            db.jobs().rule_run_waive_pause(id)?;
        }
        (id, resume_token, after_pause_stop)
    };

    info!(
        "Replication run starting: rule='{}' src={}/{} dst={}/{} resuming={}",
        rule.name,
        rule.source.bucket,
        rule.source.prefix,
        rule.destination.bucket,
        rule.destination.prefix,
        continuation.is_some(),
    );

    let mut totals = RunTotals::default();
    let mut flags = driver::RunFlags::default();
    let cap = rule.batch_size.clamp(1, 10_000);
    let source_prefix = normalize_prefix(&rule.source.prefix);
    let dest_prefix = normalize_prefix(&rule.destination.prefix);
    let ctrl = RunControl {
        run: RunCtx::rule(
            db.clone(),
            RuleKind::Replication,
            &rule.name,
            run_id,
            lease,
            crate::jobs::RuleDefinition::replication(rule),
        ),
        db: db.clone(),
        rule_name: rule.name.clone(),
        run_id,
        max_failures_retained,
        dest_bucket: rule.destination.bucket.clone(),
        replicate_deletes: rule.replicate_deletes,
        write_gate,
        health: health.map(|gate| (gate, engine.clone(), rule.clone())),
    };
    let events_sink: EventSink = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));

    // ── Fused directory-scoped tree walk ──
    //
    // The pure WalkMachine (`replication::walk`) owns every decision: per-dir
    // src/dest merge, policy/regime-driven HEAD resolution (PureMirror ⇒ zero
    // HEADs), per-dir deletes of source-absent keys, the resume watermark, the page
    // budget, and the flat-sweep degrade. This driver only executes commands
    // against the engine and feeds results back — copies start with the first
    // directory, no discovery pre-pass.
    let scope = walk::cursor_scope(
        &rule.source.bucket,
        &source_prefix,
        &rule.destination.bucket,
        &dest_prefix,
    );
    let resume = walk::load_cursor(continuation.as_deref(), &scope);
    let was_resumed = resume.is_some();
    if continuation.is_some() && !was_resumed {
        info!(
            "replication rule '{}': stale/legacy cursor discarded — starting a fresh walk",
            rule.name
        );
    }
    let regime = walk::FactRegime {
        src_lite_authoritative: engine.lite_list_carries_logical_facts(&rule.source.bucket),
        dest_lite_authoritative: engine.lite_list_carries_logical_facts(&rule.destination.bucket),
    };
    let max_pages = crate::config::test_seams::test_seams()
        .max_job_pages
        .unwrap_or(MAX_JOB_PAGES);
    let dir_workers = concurrency.dir_concurrency.clamp(1, 16) as usize;
    let same_storage = engine.same_storage(&rule.source.bucket, &rule.destination.bucket);
    // NEW-09: a destination that contains its own source never runs. The
    // config gate refuses the shape on change; a config that already held
    // it still loads (with a warning), so the run refuses it here too.
    let overlap = super::destination_covers_source(same_storage, &source_prefix, &dest_prefix)
        .then(|| overlap_refusal(rule));
    if let Some(msg) = &overlap {
        warn!("{msg}");
        let _ = log_failure(&db, &rule.name, run_id, "", "", msg, max_failures_retained).await;
    }
    let mut machine = match rule_selector(rule) {
        _ if overlap.is_some() => {
            totals.errors += 1;
            flags.hit_fatal_error = true;
            None
        }
        Ok(selector) => Some(walk::WalkMachine::new(
            walk::WalkConfig {
                scope,
                rule_name: rule.name.clone(),
                src_prefix: source_prefix.clone(),
                dest_prefix: dest_prefix.clone(),
                conflict: rule.conflict,
                strict_content_diff: rule.strict_content_diff,
                replicate_deletes: rule.replicate_deletes,
                same_storage,
                selector,
                regime,
                page_size: cap,
                max_pages,
                max_requests: walk::MAX_RUN_REQUESTS,
                dir_workers,
                head_batch: 100,
                max_child_dirs_per_dir: 10_000,
                max_pending_dirs: 500_000,
                action_buffer: (transfers * 8).max(64),
            },
            resume,
        )),
        Err(e) => {
            warn!("replication rule '{}' glob compile failed: {e}", rule.name);
            totals.errors += 1;
            flags.hit_fatal_error = true;
            None
        }
    };

    let _progress_guard = WalkProgressGuard(rule.name.clone());

    if let Some(machine) = machine.as_mut() {
        let scope = driver::RunScope {
            db: &db,
            engine,
            rule,
            run_id,
            source_prefix: &source_prefix,
            dest_prefix: &dest_prefix,
            max_failures_retained,
            object_timeout,
            object_skip_after_failures,
            upload_concurrency,
            transfers,
            dir_workers,
            page_size: cap,
            events_sink: &events_sink,
            ctrl: &ctrl,
            was_resumed,
        };
        driver::drive_walk(&scope, machine, &mut totals, &mut flags).await;
        let held = machine.stats().deletes_held;
        if held > 0 {
            let note = deletes_held_note(rule, held);
            warn!("{note}");
            let _ = log_failure(
                &db,
                &rule.name,
                run_id,
                "",
                "",
                &note,
                max_failures_retained,
            )
            .await;
        }
    }

    // Unconditional flush: covers EVERY break path (kill, pause, lease,
    // dest-fatal) — events pushed by durably-completed copies must survive.
    flush_event_sink(&db, &rule.name, &events_sink).await;
    // Walk ran out of page budget (or stopped short of completion for any
    // non-terminal reason): the cursor stays persisted so the next tick
    // resumes the tail (never reported as a clean pass).
    let truncated = machine.as_ref().is_some_and(|m| {
        m.truncated_by_budget()
            || (!flags.killed
                && !flags.stopped_paused
                && !flags.stopped_deferred
                && !flags.hit_fatal_error
                && !m.is_done())
    });
    let final_cursor_json = if flags.poison_cleared_any {
        // The poison guard already cleared the stale cursor inline — never
        // write it back (machine.cursor() falls back to the resume position).
        None
    } else {
        machine
            .as_ref()
            .and_then(|m| m.cursor())
            .map(|c| c.to_json())
    };

    // Deletes are fused into the walk: each directory's source-absent
    // candidates flush when THAT directory completes cleanly (per-dir gate,
    // strictly narrower blast radius than the old whole-run clean-pass gate).

    // Final status, three-way:
    // - "failed": a FATAL error (couldn't list source), OR the sweep errored
    //   AND copied NOTHING — it accomplished nothing reliable.
    // - "completed" with errors > 0: the sweep made PARTIAL progress — it copied
    //   some objects but ≥1 errored (e.g. a transient destination 500). The run
    //   still copied everything else; flagging it "failed" cried wolf on
    //   99.99%-good runs and buried real fatal failures in the noise.
    // - "completed": clean pass, zero errors.
    // A pause stop settles as "paused" — NOT failed/completed (the sweep was
    // intentionally interrupted, not broken). It outranks the error-derived
    // states because the partial-progress that's left is by operator request.
    // Final authoritative kill check: a kill requested while the LAST page was
    // draining wouldn't have flipped `killed` (the select! race resolved to the
    // results arm). The DB `cancelling` row is the source of truth — honor it so
    // the operator's kill is never silently overwritten by a success status.
    let finished_at = current_unix_seconds();
    // Settle under ONE lock: re-read the DB cancel flag, derive the terminal
    // status, and write finish_run without releasing in between (H1 fix); the
    // finish UPDATE is ALSO guarded `status IN ('running','cancelling')` in SQL.
    // Errors inside settle must NOT skip the heartbeat abort below — capture,
    // abort, then propagate.
    let settle_result: Result<RunStatus, crate::config_db::ConfigDbError> = async {
        let db = db.lock().await;
        // Authoritative final kill check (see the select! race comment above):
        // the DB `cancelling` row is the source of truth for a kill that arrived
        // while the last page drained.
        if !flags.killed && db.jobs().run_cancel_requested(run_id).unwrap_or(false) {
            flags.killed = true;
        }

        let decision = settle_run(SettleInput {
            killed: flags.killed,
            stopped_paused: flags.stopped_paused,
            stopped_deferred: flags.stopped_deferred,
            hit_fatal_error: flags.hit_fatal_error,
            had_any_error: flags.had_any_error,
            objects_copied: totals.objects_copied,
            truncated,
        });
        // The failed runs just before this one (from the run history, so a restart keeps the count).
        let failed_before = db
            .jobs()
            .rule_recent_runs(RuleKind::Replication, &rule.name, FAILED_STREAK_WINDOW)
            .map(|runs| consecutive_failed_before(&runs, run_id))
            .unwrap_or(0);
        let mut next_due = next_due_after(&flags, truncated, rule, finished_at, failed_before);
        // A run that continued from a pause stop saw nothing written during
        // the pause below its cursor (the consumer drops a paused rule's
        // events): once it finishes the pass, the rule is due again at once,
        // and that full walk catches those keys.
        if was_resumed && after_pause_stop && decision.clear_cursor {
            next_due = finished_at;
        }

        if decision.clear_cursor {
            db.jobs()
                .rule_set_cursor(RuleKind::Replication, &rule.name, None, None)?;
        } else if let Some(json) = final_cursor_json.as_deref() {
            // Persist the FINAL watermark (checkpoints may lag it) so the
            // resumed run redoes as little as possible.
            db.jobs()
                .rule_set_cursor(RuleKind::Replication, &rule.name, Some(json), None)?;
        }
        if !db.jobs().rule_run_finish(
            run_id,
            decision.status,
            finished_at,
            totals.into(),
            next_due,
        )? {
            warn!(
                "replication rule '{}' run {} already terminal; settle to '{}' skipped",
                rule.name, run_id, decision.status
            );
        }
        Ok(decision.status)
    }
    .await;
    ctrl.run.finish();
    let status = settle_result?;

    info!(
        "Replication run finished: rule='{}' status={} scanned={} copied={} skipped={} deleted={} errors={} bytes={}",
        rule.name,
        status,
        totals.objects_scanned,
        totals.objects_copied,
        totals.objects_skipped,
        totals.objects_deleted,
        totals.errors,
        totals.bytes_copied,
    );
    Ok((run_id, RunOutcome { status, totals }))
}

impl PerObjectResult {
    /// What the walk learns from this copy: the one place that decides if the cursor may pass it.
    fn walk_event(&self, item_id: u64) -> walk::Event {
        // A throttle says nothing about the object: it stays open, so the cursor never passes it.
        if self.throttled {
            return walk::Event::CopyDeferred { item_id };
        }
        walk::Event::CopySettled {
            item_id,
            ok: !self.had_error,
        }
    }
}

/// Outcome of one concurrent per-object copy unit. Totals deltas are
/// folded by the caller; DB failure/clear writes already happened inside.
#[derive(Default)]
struct PerObjectResult {
    objects_copied: i64,
    objects_skipped: i64,
    bytes_copied: i64,
    errors: i64,
    had_error: bool,
    // The error means the DESTINATION is unusable for the whole run (bucket
    // missing / over quota) — the caller aborts the run instead of retrying
    // every remaining object against a dead dest.
    dest_fatal: bool,
    // The error was a backend throttle (503 SlowDown / 429): the caller
    // aborts the run when a whole page throttles instead of grinding the
    // remaining key list against a backend that is shedding load.
    throttled: bool,
    // This node refuses writes to the destination (the encryption witness):
    // the driver stops the run as deferred, cursor kept.
    gated: bool,
    // Of `gated`: the refusal is a full destination disk (level critical).
    // Only this copy waits; the walk goes on and its deletes still run.
    disk_full: bool,
    // Error text for the driver to persist (failure ring + poison ledger).
    // In-flight futures are DB-FREE by contract — the driver owns all DB
    // effects (see the walk-driver notes on the fair-mutex deadlock).
    error_message: Option<String>,
    // Events go straight to the run's EventSink (not through this result):
    // a kill dropping the page's collect future must not lose them.
    // Fast-path attribution for the successful copy (zero otherwise).
    delta_passthrough: i64,
    bytes_egress_saved: i64,
    // Object was decompressed + re-stored (recompress/re-encrypt).
    reconstructed: i64,
    // On a DURABLE success, the source key whose failure ledger must be cleared.
    // Deferred to the page's post-copy DB critical section (NOT cleared inside
    // copy_one_object) so a kill dropping the collect future while an object is
    // parked on db.lock().await can't lose the clear — which would leave a stale
    // consecutive-failure count that later poison-skips a healthy object (H15).
    clear_failure_key: Option<String>,
}

/// Copy one object: poison-skip check → bounded copy → record/clear the
/// per-object failure. Runs concurrently with up to `transfers` siblings;
/// all DB writes serialize through the shared `Arc<Mutex<JobsDb>>`.
#[allow(clippy::too_many_arguments)]
/// DB-FREE by contract: this future is parked inside the driver's `select!`
/// and may go unpolled while the driver itself awaits the config-DB mutex.
/// A queued `db.lock()` here would be GRANTED to this unpolled future by
/// tokio's fair semaphore and deadlock the whole proxy. All DB effects
/// (poison-skip check, failure ring) live on the driver side.
async fn copy_one_object(
    engine: &Arc<DynEngine>,
    admitted: &crate::maintenance::gate::Admitted,
    rule_name: &str,
    src_bucket: &str,
    dst_bucket: &str,
    src_key: &str,
    dest_key: &str,
    object_timeout: Option<std::time::Duration>,
    upload_concurrency: usize,
    events: &EventSink,
    src_meta: Option<&FileMetadata>,
) -> PerObjectResult {
    let mut out = PerObjectResult::default();

    // Test-only barrier: force >=transfers objects co-resident (inert in prod).
    maybe_object_barrier().await;

    let transfer = ObjectTransferRequest {
        source_bucket: src_bucket,
        source_key: src_key,
        destination_bucket: dst_bucket,
        destination_key: dest_key,
        provenance: Some(TransferProvenance {
            metadata_key: REPLICATION_RULE_METADATA_KEY,
            metadata_value: rule_name,
        }),
        strip_user_metadata_keys: &[],
        operation: "replication",
        upload_concurrency: Some(upload_concurrency),
        keep_created_at: true,
        commit_count: &crate::maintenance::gate::BY_ADMISSION,
        origin: crate::types::WriteOrigin::Job,
        permit: admitted,
    };
    // Bound the copy: a stalled object fails fast instead of hanging until
    // lease lapse. `Elapsed` routes into the Err arm below.
    let copy_fut = async {
        // Test-only stall INSIDE the timeout scope (inert in prod) so the
        // object-timeout Elapsed arm is deterministically exercisable.
        maybe_pass_stall().await;
        // The walk bounds the copy itself (below, with its stall seam).
        crate::transfer::admitted::copy_from(None, engine, transfer, src_meta).await
    };
    let copy_result = crate::transfer::admitted::bounded(object_timeout, admitted, copy_fut).await;

    match copy_result {
        Ok(outcome) => {
            out.objects_copied = 1;
            // LOGICAL bytes (the object's size), whatever the strategy moved:
            // a server-side copy moves 0 bytes through the proxy and a delta
            // passthrough moves only the delta, and the run would report 0 B
            // for objects it did copy. The egress saving is its own counter.
            out.bytes_copied = outcome.content_length() as i64;
            // Only the fast path is counted; bytes_egress_saved is computed once
            // on the outcome (non-zero only for DeltaPassthrough).
            out.bytes_egress_saved = outcome.bytes_egress_saved as i64;
            if outcome.strategy == CopyStrategy::DeltaPassthrough {
                out.delta_passthrough = 1;
            } else if outcome.strategy == CopyStrategy::Reconstructed {
                out.reconstructed = 1;
            }
            // Push the event BEFORE any further await: the copy is durable, so
            // a kill dropping this future from here on must not lose it.
            events.lock().push(NewEvent::new(
                EventKind::ReplicationObjectCopied,
                dst_bucket,
                dest_key,
                EventSource::Replication,
                current_unix_seconds(),
                serde_json::json!({
                    "rule_name": rule_name,
                    "source_bucket": src_bucket,
                    "source_key": src_key,
                    "destination_bucket": dst_bucket,
                    "destination_key": dest_key,
                    "content_length": outcome.content_length(),
                    "strategy": outcome.strategy.as_str(),
                    "source_storage_type": outcome.source_storage_label,
                }),
            ));
            // Defer the failure-ledger clear to the page's post-copy DB batch
            // (durable against a mid-object kill — see clear_failure_key).
            out.clear_failure_key = Some(src_key.to_string());
        }
        Err(e) => {
            out.errors = 1;
            out.had_error = true;
            let err_msg = format!("{}", e);
            // A backend THROTTLE is not an object-specific fault — the driver
            // must not count it toward the poison-skip ledger, or a throttling
            // backend would mass-poison healthy objects into permanent skip.
            out.throttled = e.class == crate::transfer::CopyClass::Throttled;
            // A refusal and a cut by a maintenance job are not about the
            // object: it stays unsettled and the run defers.
            out.gated = matches!(
                e.class,
                crate::transfer::CopyClass::Refused | crate::transfer::CopyClass::Cut
            );
            // A dead destination (bucket gone, access refused, cap used up)
            // fails every object; the page-level zero-success gate aborts the
            // run instead of grinding through the rest (the prod B2-over-cap
            // case).
            out.dest_fatal = e.class == crate::transfer::CopyClass::DestinationFatal;
            debug!(
                "replication rule '{}' object failure src={:?} dst={:?}: {}",
                rule_name, src_key, dest_key, e
            );
            out.error_message = Some(err_msg);
        }
    }
    out
}

/// Pure: should the run abort this page as backend-throttled? True with ZERO
/// successes AND (≥3 throttled OR the whole page throttled). The whole-page
/// clause covers small batch_size (≤2) where `>= 3` is unsatisfiable (H16); the
/// ≥3 clause keeps a couple of stray 503s from aborting a large otherwise-idle
/// page. `attempted == 0` can't trip it (no throttles without attempts).
fn page_is_throttle_aborted(copied: i64, throttled: i64, attempted: i64) -> bool {
    copied == 0 && throttled > 0 && (throttled >= 3 || throttled >= attempted)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SettleInput {
    killed: bool,
    stopped_paused: bool,
    /// A maintenance job or a failed backend health check stopped the run.
    stopped_deferred: bool,
    hit_fatal_error: bool,
    had_any_error: bool,
    objects_copied: i64,
    /// Forward pass ran out of page budget with pages still pending.
    truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SettleDecision {
    status: RunStatus,
    clear_cursor: bool,
}

/// The terminal status of a run that an operator pause stopped. Its cursor
/// is kept, and the next run continues from it — unlike `cancelled` (kill).
pub(crate) const PAUSED_STOP_STATUS: RunStatus = RunStatus::Paused;

/// The terminal status of a run that the proxy itself stopped: a
/// maintenance job started on the destination, or its backend failed a
/// health check. Nobody paused the rule; the cursor is kept, and the next
/// run (about a minute later, once the gate is clear) continues from it.
pub(crate) const DEFERRED_STOP_STATUS: RunStatus = RunStatus::Deferred;

/// Terminal status + cursor decision, pure so the truth table is unit-tested.
/// Precedence: killed > paused > fatal > budget-truncation (`deferred`:
/// halted mid-sweep, cursor kept, next tick resumes the tail) > errors > clean.
/// The cursor survives ANY interrupted/truncated pass — clearing it on a
/// truncated "clean" run permanently orphaned objects past the page budget.
fn settle_run(i: SettleInput) -> SettleDecision {
    let status = if i.killed {
        RunStatus::Cancelled
    } else if i.stopped_paused {
        PAUSED_STOP_STATUS
    } else if i.stopped_deferred {
        DEFERRED_STOP_STATUS
    } else if i.hit_fatal_error || (i.had_any_error && i.objects_copied == 0) {
        RunStatus::Failed
    } else if i.truncated {
        DEFERRED_STOP_STATUS
    } else {
        // Errors with progress: `completed`, its failed counter > 0.
        RunStatus::Completed
    };
    let clear_cursor =
        !i.killed && !i.stopped_paused && !i.stopped_deferred && !i.hit_fatal_error && !i.truncated;
    SettleDecision {
        status,
        clear_cursor,
    }
}

/// What a run-control check decided. Precedence: Killed > LeaseLost > Paused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ControlVerdict {
    Continue,
    Killed,
    Paused,
    /// A maintenance job or a failed health check gates the destination, or
    /// a config apply changed the rule.
    Deferred,
    LeaseLost,
}

/// PURE: the run's stop decision ([`crate::jobs::control::verdict`], read
/// by [`crate::jobs::Control`]) plus the mid-run gate overlay. A dest bucket
/// that went write-gated mid-run defers like a pause (cursor kept), but ONLY
/// when nothing else fired: a kill or a lost lease MUST still win. A waived
/// pause does NOT waive the defer (a one-off must not write into a bucket
/// being rewritten either).
fn control_verdict_with_maintenance(stop: Option<&Stop>, maint_busy: bool) -> ControlVerdict {
    match stop {
        Some(Stop::Cancelled) => ControlVerdict::Killed,
        Some(Stop::LeaseLost) => ControlVerdict::LeaseLost,
        Some(Stop::Paused) => ControlVerdict::Paused,
        Some(Stop::RuleChanged) => ControlVerdict::Deferred,
        Some(_) | None if maint_busy => ControlVerdict::Deferred,
        Some(_) | None => ControlVerdict::Continue,
    }
}

/// Uniform run-control: kill / pause / lease evaluated identically at every
/// page boundary of every pass (forward copy, delete pass, oracle descent).
struct RunControl {
    /// The run: its stop requests and its lease.
    run: RunCtx,
    db: Arc<Mutex<JobsDb>>,
    rule_name: String,
    run_id: i64,
    max_failures_retained: u32,
    /// Destination bucket + the write-gate: if a maintenance job starts
    /// rewriting the dest MID-RUN, defer (stop, cursor preserved) instead of
    /// writing into a bucket being migrated/re-encrypted (finding #12).
    dest_bucket: String,
    /// Does the rule delete on the destination? Then a full destination disk
    /// does not defer the run: its deletes free space ([`WriteGate::run_blocked`]).
    replicate_deletes: bool,
    write_gate: Option<Arc<crate::maintenance::gate::WriteGate>>,
    /// The backend health gate, with the engine and rule it judges: a
    /// gated source or destination backend defers the run like the
    /// maintenance gate.
    health: Option<(
        super::backend_gate::RunHealthGate,
        Arc<DynEngine>,
        ReplicationRule,
    )>,
}

impl RunControl {
    fn maintenance_busy(&self) -> bool {
        match self
            .write_gate
            .as_ref()
            .and_then(|g| g.run_blocked(&self.dest_bucket, self.replicate_deletes))
        {
            Some(why) => {
                info!("replication rule '{}' defers: {why}", self.rule_name);
                true
            }
            None => false,
        }
    }

    async fn health_gated(&self) -> bool {
        let Some((gate, engine, rule)) = &self.health else {
            return false;
        };
        match gate.gated(engine, rule).await {
            Some(cause) => {
                info!("replication rule '{}' defers: {cause}", self.rule_name);
                true
            }
            None => false,
        }
    }

    /// The stop requests ([`crate::jobs::Control::check`]), then the gates.
    /// A lost lease is recorded as a run failure only on the `renew` variant
    /// so back-to-back checks don't double-log.
    async fn check(&self, renew: bool) -> Result<ControlVerdict, crate::config_db::ConfigDbError> {
        // The lease is renewed ONLY by the run's keeper (its verdict reaches
        // the control): a renew here cost one S3 GET + conditional PUT per
        // listing page and per 32 events.
        let stop = self.run.control.check().await.err();
        // Mid-run deferral: a dest bucket that became write-gated (migrate /
        // re-encrypt) or a gated backend stops the run, cursor kept, due again
        // a minute later (the scheduler re-checks the gate before it runs it).
        let gated = stop.is_none() && (self.maintenance_busy() || self.health_gated().await);
        let verdict = control_verdict_with_maintenance(stop.as_ref(), gated);
        if verdict == ControlVerdict::LeaseLost && renew {
            log_failure(
                &self.db,
                &self.rule_name,
                self.run_id,
                "",
                "",
                "lost replication lease; stopping run before more work",
                self.max_failures_retained,
            )
            .await?;
        }
        Ok(verdict)
    }
}

/// Per-run event sink: copy futures push events the moment a copy is durable,
/// so a kill that drops the page's collect future can't lose them.
type EventSink = std::sync::Arc<parking_lot::Mutex<Vec<NewEvent>>>;

/// Drain the sink and flush under a freshly-acquired DB lock.
async fn flush_event_sink(db: &Arc<Mutex<JobsDb>>, rule_name: &str, sink: &EventSink) {
    let mut drained: Vec<NewEvent> = std::mem::take(&mut *sink.lock());
    flush_page_events(db, rule_name, &mut drained).await;
}

/// Flush buffered copy events under a freshly-acquired DB lock, draining
/// `events`. Used on the lease-loss break path where there's no
/// already-held guard. A failure is logged, not propagated — event
/// append is non-critical (the copies themselves are durable).
async fn flush_page_events(db: &Arc<Mutex<JobsDb>>, rule_name: &str, events: &mut Vec<NewEvent>) {
    if events.is_empty() {
        return;
    }
    if !crate::event_outbox::outbox_has_readers(db) {
        events.clear();
        return;
    }
    let guard = db.lock().await;
    flush_page_events_locked(&guard, rule_name, events);
}

/// Flush buffered copy events through an already-held DB guard, draining
/// `events`. Batches the whole page into one `event_outbox_insert_many`
/// so a 10k-object run costs one insert per page instead of per object.
fn flush_page_events_locked(db: &JobsDb, rule_name: &str, events: &mut Vec<NewEvent>) {
    if events.is_empty() {
        return;
    }
    let count = events.len();
    if let Err(err) = db.event_outbox_insert_many(events) {
        warn!(
            "replication rule '{}' could not append {} copy event(s): {}",
            rule_name, count, err
        );
    }
    events.clear();
}

async fn log_failure(
    db: &Arc<Mutex<JobsDb>>,
    rule_name: &str,
    run_id: i64,
    source_key: &str,
    dest_key: &str,
    error_message: &str,
    max_failures_retained: u32,
) -> Result<(), crate::config_db::ConfigDbError> {
    let db = db.lock().await;
    db.jobs().rule_record_failure(
        RuleKind::Replication,
        rule_name,
        FailureInsert {
            run_id: Some(run_id),
            at: current_unix_seconds(),
            object_key: source_key,
            detail: Some(dest_key),
            error: error_message,
        },
        max_failures_retained,
    )
}

/// The run note of a run whose mirror deletes [`walk::deletes_held`] kept.
fn deletes_held_note(rule: &ReplicationRule, held: u64) -> String {
    format!(
        "replication rule '{}': deletes held — the source {}/{} listed no objects, \
         so the run deleted none of the {held} destination object(s) that it would \
         have deleted. Check the route of the source bucket. When the source is \
         empty on purpose, delete the destination objects by hand.",
        rule.name,
        rule.source.bucket,
        normalize_prefix(&rule.source.prefix),
    )
}

/// The run-start refusal of a rule whose destination contains its source.
fn overlap_refusal(rule: &ReplicationRule) -> String {
    format!(
        "replication rule '{}' refused: the destination {}/{} contains the source {}/{} \
         on one storage, so a mirror run would delete the source objects. Change the \
         destination prefix or bucket.",
        rule.name,
        rule.destination.bucket,
        normalize_prefix(&rule.destination.prefix),
        rule.source.bucket,
        normalize_prefix(&rule.source.prefix),
    )
}

/// The soonest that a rule whose copy waited for a full destination disk runs
/// again (5 minutes), however short its interval.
pub(crate) const DISK_RETRY_FLOOR_SECS: i64 = 300;

/// How many recent runs [`consecutive_failed_before`] reads; the backoff is at its cap long before.
const FAILED_STREAK_WINDOW: u32 = 32;

/// The soonest that a failed run is retried (the first step of the backoff).
const FAILED_RETRY_FLOOR_SECS: i64 = 60;

/// Pure: how many runs ended `failed` right before run `current` (newest
/// first in `runs`). Any other status ends the streak.
fn consecutive_failed_before(runs: &[crate::config_db::job_store::JobRun], current: i64) -> u32 {
    runs.iter()
        .filter(|r| r.id < current)
        .take_while(|r| r.status == RunStatus::Failed)
        .count() as u32
}

/// Pure: the wait after a failed run, when `failed_before` runs failed just
/// before it: 60 s, 2 min, 4 min, … doubling, never more than the rule's
/// interval (and never less than 60 s).
fn failed_run_backoff_secs(rule: &ReplicationRule, failed_before: u32) -> i64 {
    let interval = compute_next_due(rule, 0).max(FAILED_RETRY_FLOOR_SECS);
    FAILED_RETRY_FLOOR_SECS
        .saturating_mul(1i64 << failed_before.min(30))
        .min(interval)
}

/// Pure: when the rule is next due after this run.
fn next_due_after(
    flags: &driver::RunFlags,
    truncated: bool,
    rule: &ReplicationRule,
    finished_at: i64,
    failed_before: u32,
) -> i64 {
    if flags.disk_deferred {
        // A full destination disk does not recover in a minute, and each run
        // lists both sides from the first deferred key: the rule's own cadence,
        // and never faster than DISK_RETRY_FLOOR_SECS.
        compute_next_due(rule, finished_at).max(finished_at + DISK_RETRY_FLOOR_SECS)
    } else if flags.dest_unusable || flags.backend_throttled {
        // Dead dest won't recover in a minute, and a throttling backend
        // needs breathing room — back off to the rule's normal cadence
        // (but never faster than 60s) instead of hammering every minute.
        compute_next_due(rule, finished_at).max(finished_at + 60)
    } else if flags.hit_fatal_error {
        // A failed run backs off: a transient error retries soon, a dead
        // source settles at the rule's interval after a few hours.
        finished_at + failed_run_backoff_secs(rule, failed_before)
    } else if truncated || flags.stopped_deferred {
        // Tight retry on budget truncation AND a gate stop: the persisted
        // cursor resumes the tail promptly instead of waiting a full cadence
        // (a gate that is still closed defers the next run again before it
        // starts).
        finished_at + 60
    } else {
        compute_next_due(rule, finished_at)
    }
}

/// Compute when this rule should next be due. Falls back to a 1-hour
/// recovery window if the rule's `interval` is unparseable (should
/// never happen in practice — validated at Config::check time).
fn compute_next_due(rule: &ReplicationRule, finished_at: i64) -> i64 {
    match humantime::parse_duration(&rule.interval) {
        Ok(d) => finished_at + d.as_secs() as i64,
        Err(_) => finished_at + 3600,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config_sections::{BucketPrefix, ConflictPolicy, ReplicationRule};
    use crate::coordination::DynCoordinationLease;
    use crate::storage::DynStorageBackend;

    #[test]
    fn a_throttled_copy_is_not_settled_so_the_cursor_stays_before_it() {
        // R30-4: a settled copy lets the resume cursor pass it, and a run resumed after a throttle abort skips it.
        let throttled = PerObjectResult {
            had_error: true,
            throttled: true,
            ..Default::default()
        };
        assert!(matches!(
            throttled.walk_event(7),
            walk::Event::CopyDeferred { item_id: 7 }
        ));
        let failed = PerObjectResult {
            had_error: true,
            ..Default::default()
        };
        assert!(matches!(
            failed.walk_event(8),
            walk::Event::CopySettled {
                item_id: 8,
                ok: false
            }
        ));
        assert!(matches!(
            PerObjectResult::default().walk_event(9),
            walk::Event::CopySettled {
                item_id: 9,
                ok: true
            }
        ));
    }

    #[test]
    fn throttle_abort_fires_for_small_batch_full_page() {
        // H16: small batch_size (≤2) — a fully-throttling page must abort even
        // though throttled can never reach 3.
        assert!(page_is_throttle_aborted(0, 2, 2)); // whole 2-object page throttled
        assert!(page_is_throttle_aborted(0, 1, 1)); // whole 1-object page throttled
                                                    // A large page needs ≥3 (a stray 503 or two must NOT abort).
        assert!(!page_is_throttle_aborted(0, 2, 1000));
        assert!(page_is_throttle_aborted(0, 3, 1000));
        // Any success this page → never abort (backend is coping).
        assert!(!page_is_throttle_aborted(5, 100, 1000));
        // No throttles → never abort.
        assert!(!page_is_throttle_aborted(0, 0, 1000));
    }

    #[test]
    fn maintenance_overlay_defers_only_from_continue() {
        use ControlVerdict::*;
        let v = control_verdict_with_maintenance;
        // A gate turns a Continue into Deferred (mid-run defer, not an
        // operator pause), also for a run-now whose pause is waived.
        assert_eq!(v(None, true), Deferred);
        assert_eq!(v(None, false), Continue);
        // Stop requests are never masked by the overlay.
        assert_eq!(
            v(Some(&Stop::Cancelled), true),
            Killed,
            "kill beats a defer"
        );
        assert_eq!(v(Some(&Stop::LeaseLost), true), LeaseLost);
        assert_eq!(v(Some(&Stop::Paused), true), Paused);
        assert_eq!(v(Some(&Stop::Paused), false), Paused);
        assert_eq!(v(Some(&Stop::RuleChanged), false), Deferred);
    }

    #[test]
    fn settle_run_truth_table() {
        use RunStatus::*;
        let base = SettleInput {
            killed: false,
            stopped_paused: false,
            stopped_deferred: false,
            hit_fatal_error: false,
            had_any_error: false,
            objects_copied: 0,
            truncated: false,
        };
        let d = settle_run(base);
        assert_eq!((d.status, d.clear_cursor), (Completed, true));

        // Budget truncation: NEVER clear the cursor — the tail must resume.
        let d = settle_run(SettleInput {
            truncated: true,
            ..base
        });
        assert_eq!((d.status, d.clear_cursor), (Deferred, false));

        let d = settle_run(SettleInput {
            killed: true,
            truncated: true,
            ..base
        });
        assert_eq!((d.status, d.clear_cursor), (Cancelled, false));

        // A pause stop is "paused" (cursor kept), never "cancelled" (kill)
        // nor the budget's stop.
        let d = settle_run(SettleInput {
            stopped_paused: true,
            ..base
        });
        assert_eq!((d.status, d.clear_cursor), (Paused, false));

        // A gate stop is "deferred" (cursor kept): nobody paused the rule.
        let d = settle_run(SettleInput {
            stopped_deferred: true,
            ..base
        });
        assert_eq!((d.status, d.clear_cursor), (Deferred, false));
        let d = settle_run(SettleInput {
            stopped_paused: true,
            stopped_deferred: true,
            ..base
        });
        assert_eq!(d.status, Paused, "an operator pause names the stop");

        let d = settle_run(SettleInput {
            hit_fatal_error: true,
            ..base
        });
        assert_eq!((d.status, d.clear_cursor), (Failed, false));

        // Errors with zero progress = failed; with progress = partial.
        let d = settle_run(SettleInput {
            had_any_error: true,
            ..base
        });
        assert_eq!((d.status, d.clear_cursor), (Failed, true));
        let d = settle_run(SettleInput {
            had_any_error: true,
            objects_copied: 5,
            ..base
        });
        assert_eq!((d.status, d.clear_cursor), (Completed, true));

        // Truncated + nonfatal errors: still resumable, cursor kept.
        let d = settle_run(SettleInput {
            had_any_error: true,
            objects_copied: 5,
            truncated: true,
            ..base
        });
        assert_eq!((d.status, d.clear_cursor), (Deferred, false));
    }

    fn mk_rule() -> ReplicationRule {
        ReplicationRule {
            name: "r".to_string(),
            enabled: true,
            source: BucketPrefix {
                bucket: "a".into(),
                prefix: String::new(),
            },
            destination: BucketPrefix {
                bucket: "b".into(),
                prefix: String::new(),
            },
            interval: "1h".into(),
            batch_size: 100,
            replicate_deletes: false,
            conflict: ConflictPolicy::NewerWins,
            strict_content_diff: false,
            include_globs: Vec::new(),
            exclude_globs: vec![".dg/*".into()],
        }
    }

    /// jobs-4: with a coordination lease, every control boundary (each listing
    /// page, every 32 events) renewed the lease through the trait — an S3 GET
    /// + conditional PUT per listed directory. Only the heartbeat renews it.
    struct CountingLease(
        std::sync::atomic::AtomicUsize,
        std::sync::atomic::AtomicUsize,
    );
    impl crate::coordination::CoordinationLease for CountingLease {
        async fn try_acquire(
            &self,
            _s: crate::jobs::Kind,
            _r: &str,
            _o: &str,
            _n: i64,
            _t: i64,
        ) -> Result<bool, crate::coordination::LeaseError> {
            Ok(true)
        }
        async fn renew(
            &self,
            _s: crate::jobs::Kind,
            _r: &str,
            _o: &str,
            _n: i64,
            _t: i64,
        ) -> Result<(), crate::coordination::LeaseError> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
        async fn release(
            &self,
            _s: crate::jobs::Kind,
            _r: &str,
            _o: &str,
        ) -> Result<(), crate::coordination::LeaseError> {
            self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
        async fn is_held(
            &self,
            _s: crate::jobs::Kind,
            _r: &str,
            _n: i64,
        ) -> Result<bool, crate::coordination::LeaseError> {
            Ok(true)
        }
    }

    #[tokio::test]
    async fn control_check_does_not_renew_the_coordination_lease() {
        let data = tempfile::tempdir().unwrap();
        let config = crate::config::Config::default();
        let backend: Box<crate::storage::DynStorageBackend<'static>> = DynStorageBackend::new_box(
            crate::storage::FilesystemBackend::new(crate::storage::marked_root(data.path()))
                .await
                .unwrap(),
        );
        let engine = Arc::new(crate::deltaglider::DeltaGliderEngine::new_with_backend(
            Arc::new(backend),
            &config,
            None,
        ));
        engine.create_bucket("a").await.unwrap();
        engine.create_bucket("b").await.unwrap();
        let dirs = 40;
        for d in 0..dirs {
            engine
                .store(
                    crate::maintenance::gate::Admitted::for_test(),
                    "a",
                    &format!("d{d:03}/o.txt"),
                    b"x",
                    None,
                    Default::default(),
                )
                .await
                .unwrap();
        }
        let db = Arc::new(Mutex::new(JobsDb::in_memory("t").unwrap()));
        let lease = Arc::new(CountingLease(
            std::sync::atomic::AtomicUsize::new(0),
            std::sync::atomic::AtomicUsize::new(0),
        ));
        let (_, outcome) = run_rule(
            db,
            &engine,
            &mk_rule(),
            10,
            None,
            0,
            "scheduler",
            Some(RuleLease {
                coordination: DynCoordinationLease::from_arc(lease.clone()),
                owner: "w".into(),
                ttl_secs: 300,
                heartbeat_secs: 60,
            }),
            RunConcurrency::default(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(outcome.status, RunStatus::Completed);
        assert_eq!(outcome.totals.objects_copied, dirs);
        let renews = lease.0.load(std::sync::atomic::Ordering::SeqCst);
        assert!(
            renews < dirs as usize,
            "a run over {dirs} directories renewed the coordination lease {renews} times \
             (one S3 GET + PUT each) — the 60s heartbeat already keeps it"
        );
    }

    /// NEW-09: `releases/builds/nightly/` -> `releases/builds/` with deletes
    /// deleted the source objects (seen as destination keys) on run 1, then
    /// the copies on run 2. A config that already holds the shape still
    /// loads, so the run start refuses it: no copy, no delete, a note.
    #[tokio::test]
    async fn a_rule_whose_destination_contains_its_source_never_runs() {
        let data = tempfile::tempdir().unwrap();
        let config = crate::config::Config::default();
        let backend: Box<crate::storage::DynStorageBackend<'static>> = DynStorageBackend::new_box(
            crate::storage::FilesystemBackend::new(crate::storage::marked_root(data.path()))
                .await
                .unwrap(),
        );
        let engine = Arc::new(crate::deltaglider::DeltaGliderEngine::new_with_backend(
            Arc::new(backend),
            &config,
            None,
        ));
        engine.create_bucket("releases").await.unwrap();
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "releases",
                "builds/nightly/a.zip",
                b"x",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        let mut rule = mk_rule();
        rule.source = BucketPrefix {
            bucket: "releases".into(),
            prefix: "builds/nightly/".into(),
        };
        rule.destination = BucketPrefix {
            bucket: "releases".into(),
            prefix: "builds/".into(),
        };
        rule.replicate_deletes = true;
        let db = Arc::new(Mutex::new(JobsDb::in_memory("t").unwrap()));
        for _ in 0..2 {
            let (_, outcome) = run_rule(
                db.clone(),
                &engine,
                &rule,
                10,
                None,
                0,
                "scheduler",
                None,
                RunConcurrency::default(),
                None,
            )
            .await
            .unwrap();
            assert_eq!(outcome.status, RunStatus::Failed);
            assert_eq!(outcome.totals.objects_copied, 0);
            assert_eq!(outcome.totals.objects_deleted, 0);
        }
        engine
            .head("releases", "builds/nightly/a.zip")
            .await
            .expect("the source object stays");
        assert!(engine.head("releases", "builds/a.zip").await.is_err());
        let notes = db
            .lock()
            .await
            .jobs()
            .rule_failures(RuleKind::Replication, "r", None, 10)
            .unwrap();
        assert!(
            notes
                .iter()
                .any(|n| n.error.contains("contains the source")),
            "{notes:?}"
        );
    }

    /// NEW-11: a source that lists empty holds every mirror delete, and the
    /// run says so in the failure ring.
    #[tokio::test]
    async fn an_empty_source_holds_the_deletes_with_a_note() {
        let data = tempfile::tempdir().unwrap();
        let config = crate::config::Config::default();
        let backend: Box<crate::storage::DynStorageBackend<'static>> = DynStorageBackend::new_box(
            crate::storage::FilesystemBackend::new(crate::storage::marked_root(data.path()))
                .await
                .unwrap(),
        );
        let engine = Arc::new(crate::deltaglider::DeltaGliderEngine::new_with_backend(
            Arc::new(backend),
            &config,
            None,
        ));
        engine.create_bucket("a").await.unwrap();
        engine.create_bucket("b").await.unwrap();
        for k in ["x.txt", "d/y.txt"] {
            engine
                .store(
                    crate::maintenance::gate::Admitted::for_test(),
                    "b",
                    k,
                    b"copy",
                    None,
                    Default::default(),
                )
                .await
                .unwrap();
        }
        let mut rule = mk_rule();
        rule.replicate_deletes = true;
        let db = Arc::new(Mutex::new(JobsDb::in_memory("t").unwrap()));
        let (_, outcome) = run_rule(
            db.clone(),
            &engine,
            &rule,
            10,
            None,
            0,
            "scheduler",
            None,
            RunConcurrency::default(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(outcome.totals.objects_deleted, 0);
        for k in ["x.txt", "d/y.txt"] {
            engine.head("b", k).await.expect("the copy stays");
        }
        let notes = db
            .lock()
            .await
            .jobs()
            .rule_failures(RuleKind::Replication, "r", None, 10)
            .unwrap();
        assert!(
            notes
                .iter()
                .any(|n| n.error.contains("deletes held")
                    && n.error.contains("2 destination object")),
            "{notes:?}"
        );
    }

    /// jobs-9: a run whose future is dropped (a panic or an abort of the
    /// spawned run-now) releases its lease instead of leaving it renewed by a
    /// detached heartbeat. A normal exit leaves the release to the caller.
    #[tokio::test]
    async fn dropped_run_releases_its_lease() {
        let data = tempfile::tempdir().unwrap();
        let config = crate::config::Config::default();
        let backend: Box<crate::storage::DynStorageBackend<'static>> = DynStorageBackend::new_box(
            crate::storage::FilesystemBackend::new(crate::storage::marked_root(data.path()))
                .await
                .unwrap(),
        );
        let engine = Arc::new(crate::deltaglider::DeltaGliderEngine::new_with_backend(
            Arc::new(backend),
            &config,
            None,
        ));
        engine.create_bucket("a").await.unwrap();
        engine.create_bucket("b").await.unwrap();
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "a",
                "d/o.txt",
                b"x",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        let lease = Arc::new(CountingLease(
            std::sync::atomic::AtomicUsize::new(0),
            std::sync::atomic::AtomicUsize::new(0),
        ));
        let run = |db: Arc<Mutex<JobsDb>>| {
            let engine = engine.clone();
            let lease = lease.clone();
            async move {
                run_rule(
                    db,
                    &engine,
                    &mk_rule(),
                    10,
                    None,
                    0,
                    "run-now",
                    Some(RuleLease {
                        coordination: DynCoordinationLease::from_arc(lease),
                        owner: "w".into(),
                        ttl_secs: 300,
                        heartbeat_secs: 60,
                    }),
                    RunConcurrency::default(),
                    None,
                )
                .await
            }
        };
        let released = || lease.1.load(std::sync::atomic::Ordering::SeqCst);
        // Normal exit: no release from the run itself.
        let db = Arc::new(Mutex::new(JobsDb::in_memory("t").unwrap()));
        run(db).await.unwrap();
        assert_eq!(released(), 0);
        // Abnormal exit: dropping the run's guard (a panic or a dropped run
        // future) releases the lease. Tested on the guard itself: whether a
        // single poll of `run_rule` gets past the guard depends on which
        // storage I/O answers Pending first, which made a run-level version
        // of this test flaky.
        let rule_lease = RuleLease {
            coordination: DynCoordinationLease::from_arc(lease.clone()),
            owner: "w".into(),
            ttl_secs: 300,
            heartbeat_secs: 60,
        };
        let db = Arc::new(Mutex::new(JobsDb::in_memory("t").unwrap()));
        let ctx = |l: &RuleLease| {
            RunCtx::rule(
                db.clone(),
                RuleKind::Replication,
                "r",
                1,
                Some(l.clone()),
                crate::jobs::RuleDefinition::for_test(),
            )
        };
        drop(ctx(&rule_lease));
        crate::test_wait::within(|| released() > 0).await;
        assert_eq!(released(), 1, "the dropped run must release its lease");
        // finish() is the normal exit: the caller releases, the run does not.
        ctx(&rule_lease).finish();
        tokio::task::yield_now().await;
        assert_eq!(released(), 1, "finish() must not release");
    }

    /// jobs-4 drift: the replication heartbeat read ANY renew error (one S3
    /// blip past the lease's own retries) as a lost lease and stopped a
    /// healthy run. It now shares the keeper verdict: retry until the TTL.
    #[tokio::test(start_paused = true)]
    async fn one_failed_renewal_does_not_stop_the_run() {
        struct Flaky(std::sync::atomic::AtomicUsize);
        impl crate::coordination::CoordinationLease for Flaky {
            async fn try_acquire(
                &self,
                _: crate::jobs::Kind,
                _: &str,
                _: &str,
                _: i64,
                _: i64,
            ) -> Result<bool, crate::coordination::LeaseError> {
                Ok(true)
            }
            async fn renew(
                &self,
                _: crate::jobs::Kind,
                _: &str,
                _: &str,
                _: i64,
                _: i64,
            ) -> Result<(), crate::coordination::LeaseError> {
                if self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                    Err(crate::coordination::LeaseError::Backend("slow down".into()))
                } else {
                    Ok(())
                }
            }
            async fn release(
                &self,
                _: crate::jobs::Kind,
                _: &str,
                _: &str,
            ) -> Result<(), crate::coordination::LeaseError> {
                Ok(())
            }
            async fn is_held(
                &self,
                _: crate::jobs::Kind,
                _: &str,
                _: i64,
            ) -> Result<bool, crate::coordination::LeaseError> {
                Ok(true)
            }
        }
        let lease = Arc::new(Flaky(std::sync::atomic::AtomicUsize::new(0)));
        let ctx = RunCtx::rule(
            Arc::new(Mutex::new(JobsDb::in_memory("t").unwrap())),
            RuleKind::Replication,
            "r",
            1,
            Some(RuleLease {
                coordination: DynCoordinationLease::from_arc(lease.clone()),
                owner: "w".into(),
                ttl_secs: 300,
                heartbeat_secs: 60,
            }),
            crate::jobs::RuleDefinition::for_test(),
        );
        tokio::time::sleep(std::time::Duration::from_secs(150)).await;
        assert!(lease.0.load(std::sync::atomic::Ordering::SeqCst) >= 2);
        assert!(ctx.control.lease_alive(), "one failed renew lost the lease");
    }

    #[test]
    fn next_due_backs_off_a_dead_dest_and_retries_a_fatal_run_fast() {
        let rule = mk_rule(); // interval 1h
        let at = 1000;
        let clean = driver::RunFlags::default();
        assert_eq!(next_due_after(&clean, false, &rule, at, 0), at + 3600);
        assert_eq!(next_due_after(&clean, true, &rule, at, 0), at + 60);
        let fatal = driver::RunFlags {
            hit_fatal_error: true,
            ..Default::default()
        };
        // A failed run retries after 60 s first, then backs off (see the backoff test).
        assert_eq!(next_due_after(&fatal, false, &rule, at, 0), at + 60);
        let mut daily = mk_rule();
        daily.interval = "10s".into();
        assert_eq!(next_due_after(&fatal, false, &daily, at, 5), at + 60);
        let dead = driver::RunFlags {
            hit_fatal_error: true,
            dest_unusable: true,
            ..Default::default()
        };
        assert_eq!(next_due_after(&dead, false, &rule, at, 0), at + 3600);
        let throttled = driver::RunFlags {
            hit_fatal_error: true,
            backend_throttled: true,
            ..Default::default()
        };
        assert_eq!(next_due_after(&throttled, true, &rule, at, 0), at + 3600);
        // A gate stop is due again soon, not one interval later.
        let deferred = driver::RunFlags {
            stopped_deferred: true,
            ..Default::default()
        };
        assert_eq!(next_due_after(&deferred, false, &rule, at, 0), at + 60);
        // A full destination disk: the rule's own cadence, floor 5 minutes.
        let full_disk = driver::RunFlags {
            stopped_deferred: true,
            disk_deferred: true,
            ..Default::default()
        };
        assert_eq!(next_due_after(&full_disk, false, &rule, at, 0), at + 3600);
        let mut quick = mk_rule();
        quick.interval = "1m".into();
        assert_eq!(next_due_after(&full_disk, false, &quick, at, 0), at + 300);
        quick.interval = "1d".into();
        assert_eq!(
            next_due_after(&full_disk, false, &quick, at, 0),
            at + 86_400
        );
    }

    /// R10-2: consecutive failed runs retry after 60 s, 2 min, 4 min, …, never
    /// beyond the interval; a success resets the streak.
    #[test]
    fn failed_runs_back_off_by_doubling_up_to_the_interval() {
        let fatal = driver::RunFlags {
            hit_fatal_error: true,
            ..Default::default()
        };
        let at = 1000;
        let mut rule = mk_rule();
        rule.interval = "24h".into();
        let waits: Vec<i64> = (0..6)
            .map(|n| next_due_after(&fatal, false, &rule, at, n) - at)
            .collect();
        assert_eq!(waits, [60, 120, 240, 480, 960, 1920]);
        // The cap is the interval, also for a huge streak.
        assert_eq!(next_due_after(&fatal, false, &rule, at, 11) - at, 86_400);
        assert_eq!(next_due_after(&fatal, false, &rule, at, 500) - at, 86_400);
        rule.interval = "10m".into();
        assert_eq!(next_due_after(&fatal, false, &rule, at, 3) - at, 480);
        assert_eq!(next_due_after(&fatal, false, &rule, at, 4) - at, 600);
        // A truncated run or a gate stop is not a failure: 60 s, whatever the streak.
        let truncated = driver::RunFlags::default();
        assert_eq!(next_due_after(&truncated, true, &rule, at, 9) - at, 60);
    }

    #[test]
    fn the_failed_streak_comes_from_the_run_history_and_resets_after_a_success() {
        let db = JobsDb::in_memory("t").unwrap();
        let jobs = db.jobs();
        let end = |status: RunStatus, at: i64| {
            let id = jobs
                .rule_run_begin(RuleKind::Replication, "r", at, "scheduler")
                .unwrap();
            jobs.rule_run_finish(id, status, at + 1, Default::default(), at + 100)
                .unwrap();
            id
        };
        let streak = |current: i64| {
            let runs = jobs
                .rule_recent_runs(RuleKind::Replication, "r", FAILED_STREAK_WINDOW)
                .unwrap();
            consecutive_failed_before(&runs, current)
        };
        end(RunStatus::Failed, 10);
        end(RunStatus::Failed, 20);
        end(RunStatus::Failed, 30);
        let running = jobs
            .rule_run_begin(RuleKind::Replication, "r", 40, "scheduler")
            .unwrap();
        assert_eq!(streak(running), 3);
        // A completed run ends the streak.
        jobs.rule_run_finish(running, RunStatus::Completed, 41, Default::default(), 99)
            .unwrap();
        let next = jobs
            .rule_run_begin(RuleKind::Replication, "r", 50, "scheduler")
            .unwrap();
        assert_eq!(streak(next), 0);
    }

    #[test]
    fn compute_next_due_honours_interval() {
        let rule = mk_rule();
        assert_eq!(compute_next_due(&rule, 1000), 1000 + 3600);
    }

    #[test]
    fn compute_next_due_falls_back_on_invalid() {
        let mut rule = mk_rule();
        rule.interval = "garbage".into();
        assert_eq!(compute_next_due(&rule, 1000), 1000 + 3600);
    }

    #[test]
    fn running_progress_updates_history_before_finish() {
        let db = JobsDb::in_memory("testpass").unwrap();
        db.jobs()
            .rule_ensure(RuleKind::Replication, "r", 100)
            .unwrap();
        let run_id = db
            .jobs()
            .rule_run_begin(RuleKind::Replication, "r", 100, "scheduler")
            .unwrap();
        let totals = RunTotals {
            objects_scanned: 10,
            objects_copied: 4,
            objects_skipped: 6,
            objects_deleted: 0,
            bytes_copied: 1234,
            errors: 2,
            ..Default::default()
        };
        db.jobs().rule_run_progress(run_id, totals.into()).unwrap();

        let runs = db
            .jobs()
            .rule_recent_runs(RuleKind::Replication, "r", 1)
            .unwrap();
        assert_eq!(runs[0].status, RunStatus::Running);
        assert_eq!(runs[0].counters.scanned, 10);
        assert_eq!(runs[0].counters.processed, 4);
        assert_eq!(runs[0].counters.failed, 2);
    }
}

/// The reconcile run's requests on a fake S3: the delete pass, converged
/// pairs, and HEAD concurrency.
#[cfg(test)]
mod request_count_tests {
    use super::*;
    use crate::config_sections::{BucketPrefix, ConflictPolicy};
    use crate::storage::{DynStorageBackend, FakeS3};

    async fn s3_engine() -> (Arc<DynEngine>, Arc<FakeS3>) {
        let (s3, fake) = crate::storage::fake_s3_backend().await;
        let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(s3);
        let engine = Arc::new(crate::deltaglider::DeltaGliderEngine::new_with_backend(
            Arc::new(backend),
            &crate::config::Config::default(),
            None,
        ));
        for b in ["src", "dst"] {
            engine.create_bucket(b).await.unwrap();
        }
        (engine, fake)
    }

    fn rule(replicate_deletes: bool) -> ReplicationRule {
        ReplicationRule {
            name: "r".to_string(),
            enabled: true,
            source: BucketPrefix {
                bucket: "src".into(),
                prefix: String::new(),
            },
            destination: BucketPrefix {
                bucket: "dst".into(),
                prefix: String::new(),
            },
            interval: "1h".into(),
            batch_size: 1000,
            replicate_deletes,
            conflict: ConflictPolicy::NewerWins,
            strict_content_diff: false,
            include_globs: Vec::new(),
            exclude_globs: Vec::new(),
        }
    }

    async fn run(
        db: &Arc<Mutex<JobsDb>>,
        engine: &Arc<DynEngine>,
        rule: &ReplicationRule,
    ) -> RunOutcome {
        run_rule(
            db.clone(),
            engine,
            rule,
            10,
            None,
            0,
            "scheduler",
            None,
            RunConcurrency::default(),
            None,
        )
        .await
        .unwrap()
        .1
    }

    /// R38-8: the abort note of a throttled run counts in correct plurals and
    /// says what happens next, not "resuming" (the run ends Failed).
    #[tokio::test]
    async fn a_throttled_run_says_what_happens_next() {
        let (engine, fake) = s3_engine().await;
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "src",
                "a.bin",
                b"x",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        for op in ["PUT", "COPY"] {
            fake.fail(op, "dst/", 503, "SlowDown", u32::MAX);
        }
        let db = Arc::new(Mutex::new(JobsDb::in_memory("t").unwrap()));
        let outcome = run(&db, &engine, &rule(false)).await;
        assert_eq!(outcome.status, RunStatus::Failed);
        let notes = db
            .lock()
            .await
            .jobs()
            .rule_failures(RuleKind::Replication, "r", None, 10)
            .unwrap();
        let note = notes
            .iter()
            .find(|n| n.error.contains("backend throttled"))
            .unwrap_or_else(|| panic!("no throttle note: {notes:?}"));
        assert!(
            note.error.contains("(1 SlowDown rejection);")
                && note.error.contains("tries again at its next run")
                && !note.error.contains("resuming"),
            "{}",
            note.error
        );
    }

    /// One run of `rule` with `gate`, while every `op` request to `dst`
    /// stalls: true when the gate counted an in-flight write of `dst`
    /// during the stall.
    async fn counted_while_stalled(
        engine: &Arc<DynEngine>,
        fake: &FakeS3,
        rule: &ReplicationRule,
        gate: &Arc<crate::maintenance::gate::WriteGate>,
        op: &str,
    ) -> (bool, RunOutcome) {
        fake.stall(op, "dst/");
        let db = Arc::new(Mutex::new(JobsDb::in_memory("t").unwrap()));
        let run = run_rule(
            db,
            engine,
            rule,
            10,
            None,
            0,
            "scheduler",
            None,
            RunConcurrency::default(),
            Some(gate.clone()),
        );
        let mut run = std::pin::pin!(run);
        let ops = [op];
        // The held request is the event (no deadline); its count started
        // before it was sent. A run that ends with none counted nothing.
        let (seen, run) = tokio::select! {
            run = &mut run => (false, run),
            () = fake.until_stalled(&ops, "dst/") => {
                let counted = gate.inflight_writes("dst") > 0;
                fake.release_stalls();
                (counted, run.await)
            }
        };
        assert_eq!(gate.inflight_writes("dst"), 0, "the count is released");
        (seen, run.unwrap().1)
    }

    /// F9: the walk's mirror deletes are in-flight writes of the
    /// destination (its copies were; its deletes were not), so a
    /// maintenance job's drain waits for them.
    #[tokio::test]
    async fn a_walk_mirror_delete_is_an_inflight_write() {
        let (engine, fake) = s3_engine().await;
        // An empty source holds every mirror delete: keep one key there,
        // already replicated (no copy is in flight to count).
        for (bucket, key) in [
            ("src", "keep.bin"),
            ("dst", "keep.bin"),
            ("dst", "orphan.bin"),
        ] {
            engine
                .store(
                    crate::maintenance::gate::Admitted::for_test(),
                    bucket,
                    key,
                    b"x",
                    None,
                    Default::default(),
                )
                .await
                .unwrap();
        }
        let gate = Arc::new(crate::maintenance::gate::WriteGate::default());
        let (seen, outcome) =
            counted_while_stalled(&engine, &fake, &rule(true), &gate, "DELETE").await;
        assert!(
            seen,
            "a walk mirror delete was never counted as in flight: {:?}",
            fake.requests()
        );
        assert_eq!(outcome.totals.objects_deleted, 1);
        assert_eq!(outcome.totals.objects_copied, 0, "only the delete wrote");
    }

    /// F9: a walk copy is counted, and a copy that the gate refuses once it
    /// is counted stops the run as deferred (cursor kept), not failed.
    #[tokio::test]
    async fn a_walk_copy_is_admitted_and_a_refused_one_defers() {
        let (engine, fake) = s3_engine().await;
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "src",
                "k.bin",
                b"x",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        let gate = Arc::new(crate::maintenance::gate::WriteGate::default());
        let (seen, outcome) =
            counted_while_stalled(&engine, &fake, &rule(false), &gate, "PUT").await;
        assert!(seen, "a walk copy was never counted as in flight");
        assert_eq!(outcome.totals.objects_copied, 1);

        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "src",
                "j.bin",
                b"y",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        gate.set_busy("dst");
        let db = Arc::new(Mutex::new(JobsDb::in_memory("t").unwrap()));
        let (_, outcome) = run_rule(
            db,
            &engine,
            &rule(false),
            10,
            None,
            0,
            "scheduler",
            None,
            RunConcurrency::default(),
            Some(gate.clone()),
        )
        .await
        .unwrap();
        assert_eq!(outcome.status, RunStatus::Deferred);
        assert_eq!(outcome.totals.errors, 0, "a deferral is no failure");
        assert!(
            engine.head("dst", "j.bin").await.is_err(),
            "nothing written"
        );
        assert_eq!(gate.inflight_writes("dst"), 0);
    }

    /// A maintenance job that arms the destination while a walk copy still
    /// prepares (it waits for the key lock) cuts that copy. The cut is no
    /// failure of the object: no ledger entry, no failure row, the run is
    /// deferred, and the next run copies the object.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_walk_copy_cut_by_a_job_defers_and_leaves_no_failure() {
        let (engine, _fake) = s3_engine().await;
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "src",
                "k.bin",
                b"x",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        let held = engine
            .lock_object_write(
                crate::maintenance::gate::Admitted::for_test(),
                "dst",
                "k.bin",
                crate::types::WriteOrigin::Client,
            )
            .await;
        let gate = Arc::new(crate::maintenance::gate::WriteGate::default());
        let db = Arc::new(Mutex::new(JobsDb::in_memory("t").unwrap()));
        let the_rule = rule(false);
        let first = run_rule(
            db.clone(),
            &engine,
            &the_rule,
            10,
            None,
            0,
            "scheduler",
            None,
            RunConcurrency::default(),
            Some(gate.clone()),
        );
        let mut first = std::pin::pin!(first);
        tokio::select! {
            _ = &mut first => panic!("the run ended while its key lock was held"),
            () = crate::test_wait::until("the copy is counted and waits", || {
                gate.inflight_writes("dst") > 0
            }) => {}
        }
        gate.set_busy("dst");
        let (_, outcome) = tokio::time::timeout(std::time::Duration::from_secs(30), first)
            .await
            .expect("an armed job waited for a copy that waits for its lock")
            .unwrap();
        drop(held);
        assert_eq!(outcome.status, RunStatus::Deferred);
        assert_eq!(outcome.totals.errors, 0, "a cut is no failure");
        let guard = db.lock().await;
        assert!(
            guard
                .replication_object_failures_for_keys("r", &["k.bin"])
                .unwrap()
                .is_empty(),
            "the poison ledger holds the object"
        );
        assert!(
            guard
                .jobs()
                .rule_failures(RuleKind::Replication, "r", None, 10)
                .unwrap()
                .is_empty(),
            "the failure ring holds the object"
        );
        drop(guard);
        assert!(
            engine.head("dst", "k.bin").await.is_err(),
            "nothing written"
        );
        assert_eq!(gate.inflight_writes("dst"), 0);

        gate.clear("dst");
        let (_, outcome) = run_rule(
            db.clone(),
            &engine,
            &the_rule,
            10,
            None,
            0,
            "scheduler",
            None,
            RunConcurrency::default(),
            Some(gate),
        )
        .await
        .unwrap();
        assert_eq!(outcome.totals.objects_copied, 1, "the next run copies it");
        assert!(engine.head("dst", "k.bin").await.is_ok());
    }

    /// A filesystem engine (backend `default`, so its encrypting
    /// wrapper consults the witness gate) with buckets `src` and `dst`.
    async fn witnessed_engine() -> (Arc<DynEngine>, tempfile::TempDir) {
        witnessed_engine_with(None).await
    }

    async fn witnessed_engine_with(
        metrics: Option<Arc<crate::metrics::Metrics>>,
    ) -> (Arc<DynEngine>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let cfg = crate::config::Config::from_yaml_str(&format!(
            "storage:\n  filesystem: {}\n",
            crate::storage::marked_root(dir.path()).display()
        ))
        .unwrap();
        let engine = Arc::new(DynEngine::new(&cfg, metrics).await.unwrap());
        for b in ["src", "dst"] {
            engine.create_bucket(b).await.unwrap();
        }
        (engine, dir)
    }

    fn refuse_dst(engine: &DynEngine) -> Arc<crate::storage::WitnessGate> {
        let gate = engine.encryption_policies().witness_gate();
        gate.activate(std::time::Duration::from_secs(60));
        gate.synced();
        gate.set(crate::storage::WitnessGateState {
            refused: std::collections::HashMap::from([(
                ("default".to_string(), "dst".to_string()),
                "witness mismatch".to_string(),
            )]),
            witnessed: Default::default(),
        });
        gate
    }

    /// Owner decision (#10 of the P3 review): a witness refusal on the
    /// destination stops the run as DEFERRED at the first refused write
    /// (cursor kept, no poison entry), not object after object; the next
    /// run after the gate opens copies everything.
    #[tokio::test]
    async fn a_witness_refusal_defers_the_run_at_the_first_write() {
        let (engine, _dir) = witnessed_engine().await;
        for i in 0..20 {
            engine
                .store(
                    crate::maintenance::gate::Admitted::for_test(),
                    "src",
                    &format!("k{i:02}.txt"),
                    b"x",
                    None,
                    Default::default(),
                )
                .await
                .unwrap();
        }
        let gate = refuse_dst(&engine);
        let db = Arc::new(Mutex::new(JobsDb::in_memory("t").unwrap()));
        let outcome = run(&db, &engine, &rule(false)).await;
        assert_eq!(outcome.status, DEFERRED_STOP_STATUS, "{outcome:?}");
        assert_eq!(outcome.totals.objects_copied, 0, "{outcome:?}");
        assert!(
            outcome.totals.errors <= RunConcurrency::default().transfers as i64,
            "stopped at the first refusal, not after every object: {outcome:?}"
        );
        gate.set(Default::default());
        let outcome = run(&db, &engine, &rule(false)).await;
        assert_eq!(outcome.totals.objects_copied, 20, "{outcome:?}");
    }

    /// With the maintenance gate's witness probe (the production wiring),
    /// the control boundary defers the run before any write.
    #[tokio::test]
    async fn a_witness_refusal_defers_the_run_before_any_write() {
        let (engine, _dir) = witnessed_engine().await;
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "src",
                "k.txt",
                b"x",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        refuse_dst(&engine);
        let mgate = Arc::new(crate::maintenance::gate::WriteGate::new());
        let probe_engine = engine.clone();
        mgate.set_write_refusal_probe(Arc::new(move |b: &str| probe_engine.write_refusal(b)));
        let db = Arc::new(Mutex::new(JobsDb::in_memory("t").unwrap()));
        let (_, outcome) = run_rule(
            db.clone(),
            &engine,
            &rule(false),
            10,
            None,
            0,
            "scheduler",
            None,
            RunConcurrency::default(),
            Some(mgate),
        )
        .await
        .unwrap();
        assert_eq!(outcome.status, DEFERRED_STOP_STATUS, "{outcome:?}");
        assert_eq!(outcome.totals.errors, 0, "{outcome:?}");
        assert_eq!(outcome.totals.objects_copied, 0, "{outcome:?}");
    }

    /// A name that a bucket lists in `previous_locations` never takes a write, so a rule
    /// that replicates into it FAILS with the fixed text (like any lasting refusal). It
    /// does not defer at every tick: the production probe reports nothing for it.
    #[tokio::test]
    async fn a_reserved_destination_fails_the_run_and_never_defers_it() {
        const K: &str = "5555555555555555555555555555555555555555555555555555555555555555";
        let dir = tempfile::tempdir().unwrap();
        // First engine: the buckets exist. Second engine: `new` lists `dst`.
        let make = |listing: &str| {
            crate::config::Config::from_yaml_str(&format!(
                "storage:\n  filesystem: {}\n  buckets:\n    new:\n      encryption: {{ mode: aes256-gcm-proxy, key: \"{K}\", key_id: new-k{listing} }}\n",
                crate::storage::marked_root(dir.path()).display()
            ))
            .unwrap()
        };
        let first = DynEngine::new(&make(""), None).await.unwrap();
        for b in ["src", "dst"] {
            first.create_bucket(b).await.unwrap();
        }
        first
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "src",
                "k.txt",
                b"x",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        drop(first);
        let engine = Arc::new(
            DynEngine::new(&make(", previous_locations: [dst]"), None)
                .await
                .unwrap(),
        );
        let mgate = Arc::new(crate::maintenance::gate::WriteGate::new());
        let probe_engine = engine.clone();
        mgate.set_write_refusal_probe(Arc::new(move |b: &str| probe_engine.write_refusal(b)));
        let db = Arc::new(Mutex::new(JobsDb::in_memory("t").unwrap()));
        let outcome = run_with_gate(&db, &engine, &rule(false), &mgate).await;
        assert_ne!(outcome.status, DEFERRED_STOP_STATUS, "{outcome:?}");
        assert!(outcome.totals.errors >= 1, "{outcome:?}");
        assert_eq!(outcome.totals.objects_copied, 0, "{outcome:?}");
        assert!(engine.head("dst", "k.txt").await.is_err(), "nothing landed");
    }

    /// A gate whose disk probe says that the disk of `dst` is full (level
    /// critical): what the monitor installs at level critical.
    fn full_dst_gate() -> Arc<crate::maintenance::gate::WriteGate> {
        let gate = Arc::new(crate::maintenance::gate::WriteGate::new());
        gate.set_disk_refusal_probe(Arc::new(|b: &str| {
            (b == "dst").then(|| "the disk of 'dst' is full".to_string())
        }));
        gate
    }

    async fn run_with_gate(
        db: &Arc<Mutex<JobsDb>>,
        engine: &Arc<DynEngine>,
        rule: &ReplicationRule,
        gate: &Arc<crate::maintenance::gate::WriteGate>,
    ) -> RunOutcome {
        run_rule(
            db.clone(),
            engine,
            rule,
            10,
            None,
            0,
            "scheduler",
            None,
            RunConcurrency::default(),
            Some(gate.clone()),
        )
        .await
        .unwrap()
        .1
    }

    /// Mirror deletes work at level critical. A rule that replicates deletes
    /// is NOT deferred as a whole for a full destination disk: its walk goes
    /// on, the copy that needs space waits as one item (the run ends
    /// `deferred`, the cursor stays before it), and the stale key of a clean
    /// directory is deleted. The next run, with space, copies the item.
    #[tokio::test]
    async fn at_a_full_destination_disk_the_walk_still_deletes_and_defers_the_copy() {
        let metrics = Arc::new(crate::metrics::Metrics::new());
        let (engine, _dir) = witnessed_engine_with(Some(metrics.clone())).await;
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "src",
                "a/new.txt",
                b"new",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        // Many stale keys in `b/` and a small page: the walk of `b/` takes
        // several listing round trips, so a run that STOPS at the deferred
        // copy would never reach its deletes.
        for i in 0..7 {
            engine
                .store(
                    crate::maintenance::gate::Admitted::for_test(),
                    "dst",
                    &format!("b/stale{i}.txt"),
                    b"old",
                    None,
                    Default::default(),
                )
                .await
                .unwrap();
        }
        let db = Arc::new(Mutex::new(JobsDb::in_memory("t").unwrap()));
        let gate = full_dst_gate();
        let mut small_pages = rule(true);
        small_pages.batch_size = 2;
        let outcome = run_with_gate(&db, &engine, &small_pages, &gate).await;
        assert_eq!(outcome.status, DEFERRED_STOP_STATUS, "{outcome:?}");
        assert_eq!(outcome.totals.objects_copied, 0, "the copy waited");
        assert_eq!(
            outcome.totals.objects_deleted, 7,
            "every delete ran: {outcome:?}"
        );
        // The directory with the deferred copy is COMPLETED by the walk (the
        // driver sends `Event::CopyDeferred`): the root, `a/` and `b/`. A run
        // that never settled the item would leave `a/` open forever.
        assert_eq!(
            metrics.replication_dirs_completed_total.get(),
            3,
            "every directory completed: {outcome:?}"
        );
        // And the rule is due again at its own cadence (1 h here), not in a
        // minute: a walk lists both sides. The real clock, no faked `now`.
        let due = db
            .lock()
            .await
            .jobs()
            .rule_state(RuleKind::Replication, "r")
            .unwrap()
            .unwrap()
            .next_due_at;
        let now = current_unix_seconds();
        assert!(
            due >= now + 3500,
            "a full destination disk reschedules at the rule's cadence: due {due}, now {now}"
        );
        assert_eq!(
            outcome.totals.errors, 0,
            "a deferral is no failure: {outcome:?}"
        );
        assert!(engine.head("dst", "b/stale3.txt").await.is_err(), "deleted");
        assert!(engine.head("dst", "a/new.txt").await.is_err(), "not copied");
        assert_eq!(gate.inflight_writes("dst"), 0);
        // Space again: the item is done.
        let gate = Arc::new(crate::maintenance::gate::WriteGate::new());
        let outcome = run_with_gate(&db, &engine, &rule(true), &gate).await;
        assert_eq!(outcome.totals.objects_copied, 1, "{outcome:?}");
        assert!(engine.head("dst", "a/new.txt").await.is_ok());
    }

    /// A rule that only copies has nothing to do at a full destination disk:
    /// its run is deferred before any request, like for a busy bucket.
    #[tokio::test]
    async fn at_a_full_destination_disk_a_rule_without_deletes_defers_the_run() {
        let (engine, _dir) = witnessed_engine().await;
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "src",
                "a/new.txt",
                b"new",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        let db = Arc::new(Mutex::new(JobsDb::in_memory("t").unwrap()));
        let gate = full_dst_gate();
        let outcome = run_with_gate(&db, &engine, &rule(false), &gate).await;
        assert_eq!(outcome.status, DEFERRED_STOP_STATUS, "{outcome:?}");
        assert_eq!(outcome.totals.objects_copied, 0);
        assert_eq!(outcome.totals.errors, 0, "{outcome:?}");
        assert!(engine.head("dst", "a/new.txt").await.is_err());
    }

    fn count(fake: &FakeS3, pred: impl Fn(&str) -> bool) -> usize {
        fake.requests().iter().filter(|r| pred(r)).count()
    }

    use crate::storage::fake_s3::is_user_list as is_list;

    /// Jobs finding 6: the delete pass HEADed the source once per key and
    /// deleted each key alone, each delete listing the destination folder
    /// again. A finished folder now costs one source listing and one
    /// destination folder check.
    #[tokio::test]
    async fn a_reconcile_deletes_a_folder_with_one_source_listing() {
        let (engine, fake) = s3_engine().await;
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "src",
                "other.bin",
                b"x",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        for i in 0..50 {
            engine
                .store(
                    crate::maintenance::gate::Admitted::for_test(),
                    "dst",
                    &format!("f/k{i:02}.bin"),
                    b"x",
                    None,
                    Default::default(),
                )
                .await
                .unwrap();
        }
        let db = Arc::new(Mutex::new(JobsDb::in_memory("t").unwrap()));
        fake.clear();
        let outcome = run(&db, &engine, &rule(true)).await;
        assert_eq!(outcome.totals.objects_deleted, 50, "{outcome:?}");
        let src_heads = count(&fake, |r| r.starts_with("HEAD /src/f/"));
        let dst_lists = count(&fake, |r| is_list(r, "dst"));
        let src_lists = count(&fake, |r| is_list(r, "src"));
        assert_eq!(src_heads, 0, "the source was HEADed per deleted key");
        // The walk lists the root and f/ once each; then one folder check.
        assert!(
            dst_lists <= 3,
            "{dst_lists} destination listings: {:?}",
            fake.requests()
        );
        // The walk's root listing, then one re-check of f/.
        assert!(src_lists <= 2, "{src_lists} source listings");
    }

    /// A run reports the LOGICAL bytes of what it copied. A same-backend
    /// copy is server-side (no byte crosses the proxy), and the run said
    /// "0 B" for objects it did copy.
    #[tokio::test]
    async fn a_server_side_copy_counts_the_object_size() {
        let (engine, _fake) = s3_engine().await;
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "src",
                "a.bin",
                &[7u8; 1000],
                None,
                Default::default(),
            )
            .await
            .unwrap();
        let db = Arc::new(Mutex::new(JobsDb::in_memory("t").unwrap()));
        let outcome = run(&db, &engine, &rule(false)).await;
        assert_eq!(outcome.totals.objects_copied, 1, "{outcome:?}");
        assert_eq!(outcome.totals.bytes_copied, 1000, "{outcome:?}");
    }

    /// Jobs finding 8: on S3 every converged pair cost two engine HEADs
    /// (four requests) on every run, though the parity cache already held
    /// its logical facts. A pair whose stored ETag and size did not change
    /// now resolves from the cache.
    #[tokio::test]
    async fn a_converged_walk_sends_no_heads_on_its_next_run() {
        let (engine, fake) = s3_engine().await;
        for i in 0..100 {
            engine
                .store(
                    crate::maintenance::gate::Admitted::for_test(),
                    "src",
                    &format!("d/k{i:03}.bin"),
                    b"x",
                    None,
                    Default::default(),
                )
                .await
                .unwrap();
        }
        let db = Arc::new(Mutex::new(JobsDb::in_memory("t").unwrap()));
        let r = rule(false);
        assert_eq!(run(&db, &engine, &r).await.totals.objects_copied, 100);
        // The first converged walk resolves (and remembers) each pair.
        assert_eq!(run(&db, &engine, &r).await.totals.objects_copied, 0);
        fake.clear();
        let outcome = run(&db, &engine, &r).await;
        assert_eq!(outcome.totals.objects_copied, 0, "{outcome:?}");
        let heads = count(&fake, |r| r.starts_with("HEAD "));
        assert_eq!(heads, 0, "{heads} HEADs for 100 converged pairs");
    }

    /// Jobs finding 8: HEAD batches ran two at a time, each batch one key
    /// after another. The walk now HEADs `dir_workers` keys at a time.
    #[tokio::test]
    async fn the_walk_heads_dir_workers_keys_at_a_time() {
        let (engine, fake) = s3_engine().await;
        // Both sides hold each key (the destination's newer): every pair
        // needs its HEADs, and nothing copies.
        for bucket in ["src", "dst"] {
            for i in 0..100 {
                engine
                    .store(
                        crate::maintenance::gate::Admitted::for_test(),
                        bucket,
                        &format!("d/k{i:03}.bin"),
                        b"x",
                        None,
                        Default::default(),
                    )
                    .await
                    .unwrap();
            }
        }
        let db = Arc::new(Mutex::new(JobsDb::in_memory("t").unwrap()));
        fake.set_delay_ms("HEAD", 20);
        let outcome = run(&db, &engine, &rule(false)).await;
        assert_eq!(outcome.totals.objects_copied, 0, "{outcome:?}");
        let peak = fake.peak_in_flight("HEAD");
        // dir_workers (4) engine HEADs, two requests each.
        assert!(peak >= 6, "HEAD requests in flight peaked at {peak}");
    }
}
