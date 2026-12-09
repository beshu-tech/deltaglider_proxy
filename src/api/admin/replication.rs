// SPDX-License-Identifier: BUSL-1.1

//! Per-rule replication actions (run-now / pause / resume), consumed by
//! the unified jobs API (`api/admin/jobs.rs`) under
//! `POST /_/api/admin/jobs/replication:<rule>/{run-now,pause,resume}`.
//! Listing, runs, and failures live in the jobs module.

use super::{AdminError, AdminState};
use crate::config_db::job_store::RuleKind;
use crate::config_sections::{LeaseTiming, ReplicationConfig, ReplicationRule};
use crate::coordination::CoordinationLease;
use crate::replication;
use axum::http::{HeaderMap, StatusCode};
use serde::Serialize;
use std::sync::Arc;
use tracing::{info, warn};

/// Response for run-now.
#[derive(Debug, Serialize)]
pub struct RunNowResponse {
    pub run_id: i64,
    pub status: String,
    pub objects_scanned: i64,
    pub objects_copied: i64,
    pub objects_skipped: i64,
    pub bytes_copied: i64,
    pub errors: i64,
}

/// Snapshot the replication config (lock released immediately) and find the
/// named rule, or 404. Returns the whole `repl` too — callers need its flags.
async fn snapshot_and_find_rule(
    state: &Arc<AdminState>,
    name: &str,
) -> Result<(ReplicationConfig, ReplicationRule), AdminError> {
    let repl = { state.config.read().await.replication.clone() };
    let rule = repl
        .rules
        .iter()
        .find(|r| r.name == name)
        .cloned()
        .ok_or_else(|| AdminError::not_found("rule not found"))?;
    Ok((repl, rule))
}

pub async fn run_now(
    state: Arc<AdminState>,
    name: String,
    headers: &HeaderMap,
) -> Result<(StatusCode, RunNowResponse), AdminError> {
    let (repl, rule) = snapshot_and_find_rule(&state, &name).await?;

    // The GLOBAL kill-switch (`replication.enabled`) stays a hard block — it's
    // the master off-switch (e.g. frozen during a migration).
    if !repl.enabled {
        return Err(AdminError::conflict(
            "replication is globally disabled (storage.replication.enabled = false)",
        ));
    }
    // A manual run-now is a deliberate ONE-OFF: it runs the rule once even when
    // the rule is `enabled: false` or paused. It does NOT flip either flag — the
    // scheduler stays off, so this is a single operator-triggered sync, not a
    // silent re-enable. (The per-rule disabled/paused 409s are intentionally
    // gone; the operator asked for exactly this affordance.)

    // Same deferral the scheduler and event consumer apply: run-now must
    // not write into a destination a maintenance job is rewriting.
    if let Some(why) = state
        .s3_state
        .write_gate
        .run_blocked(&rule.destination.bucket, rule.replicate_deletes)
    {
        return Err(AdminError::conflict(format!(
            "the rule cannot write into its destination now: {why}. Run the rule again \
             when that ends"
        )));
    }

    // A backend of the rule that the health check closed: the run would
    // send its whole volume to a backend that cannot answer, and keep its
    // probe failing. The run re-checks the gate at its control boundaries.
    let health = replication::RunHealthGate {
        health: state.s3_state.backend_health.clone(),
        config: state.config.clone(),
    };
    if let Some(why) = health
        .gated(&state.s3_state.engine.load_full(), &rule)
        .await
    {
        return Err(AdminError::unavailable(format!(
            "{why} — run the rule again when the backend recovers"
        )));
    }

    // The run takes the SAME per-rule lease as the scheduler and the event
    // consumer (the job plane's), so a run-now never overlaps a scheduled run
    // or a consumer drain on any instance.
    let super::JobPlane { db: db_arc, lease } = state.job_plane()?.clone();

    let lease_owner = format!("run-now:{}", uuid::Uuid::new_v4());
    {
        let now = replication::current_unix_seconds();
        // The state row must exist before the SQLite lease can target it.
        let _ = db_arc
            .lock()
            .await
            .jobs()
            .rule_ensure(RuleKind::Replication, &rule.name, now);
        let acquired = crate::coordination::lease::try_acquire_one_shot(
            &*lease,
            crate::coordination::LeaseSubsystem::Replication,
            &rule.name,
            &lease_owner,
            now,
            replication::scheduler::lease_ttl_secs(&repl),
        )
        .await
        .map_err(|e| AdminError::internal(e.to_string()))?;
        if !acquired {
            return Err(AdminError::conflict(
                "rule is already running; wait for the current run to finish",
            ));
        }
        // NOTE: no paused check — a manual run-now is a deliberate one-off that
        // runs even a paused rule once (see the header comment). The lease we
        // just took serializes it against a concurrent run; the run settles and
        // releases the lease normally, leaving `paused` untouched.
    }

    // Post-acquire re-check: delete_rule holds this same lease through its
    // purge, so a rule that is gone here was deleted before we took it — back
    // out.
    if !state
        .config
        .read()
        .await
        .replication
        .rules
        .iter()
        .any(|r| r.name == rule.name)
    {
        let _ = lease
            .release(
                crate::coordination::LeaseSubsystem::Replication,
                &rule.name,
                &lease_owner,
            )
            .await;
        return Err(AdminError::not_found("rule was deleted"));
    }

    info!("Replication run-now via admin API: rule='{}'", name);

    crate::audit::audit_log(
        "replication_run_now",
        "admin",
        &name,
        headers,
        &rule.source.bucket,
        &rule.source.prefix,
    );

    // Run in the BACKGROUND and return immediately. A replication run can copy
    // many GB (streaming multipart) and take minutes — blocking the HTTP request
    // until it finishes hangs the admin AJAX for the whole sync. We already hold
    // the rule lease (a second run-now, the scheduler or a consumer drain gets
    // "busy", and a double run-now 409s); the spawned task owns the run and
    // releases the lease when done. The
    // run appears in the jobs list as `running` with live progress via the
    // existing run-history polling — the client polls, it does not wait here.
    let engine = state.s3_state.engine.load().clone();
    let write_gate = state.s3_state.write_gate.clone();
    let max_failures_retained = repl.max_failures_retained;
    let object_timeout = replication::scheduler::object_timeout(&repl);
    let object_skip_after_failures = repl.object_skip_after_failures;
    let lease_ttl_secs = replication::scheduler::lease_ttl_secs(&repl);
    let heartbeat_secs = replication::scheduler::heartbeat_secs(&repl);
    let concurrency = replication::RunConcurrency {
        transfers: repl.transfers,
        upload_concurrency: repl.upload_concurrency,
        dir_concurrency: repl.dir_concurrency,
    };
    let rule_owned = rule.clone();
    tokio::spawn(crate::deltaglider::spool::as_background(async move {
        let result = replication::run_rule_gated(
            db_arc.clone(),
            &engine,
            &rule_owned,
            max_failures_retained,
            object_timeout,
            object_skip_after_failures,
            "run-now",
            Some(replication::RunLease {
                owner: lease_owner.clone(),
                ttl_secs: lease_ttl_secs,
                heartbeat_secs,
            }),
            concurrency,
            Some(write_gate),
            lease.clone(),
            Some(health),
        )
        .await;
        let _ = lease
            .release(
                crate::coordination::LeaseSubsystem::Replication,
                &rule_owned.name,
                &lease_owner,
            )
            .await;
        if let Err(e) = result {
            warn!(
                "Replication run-now background task failed: rule='{}': {}",
                rule_owned.name, e
            );
        }
    }));

    // 202 Accepted — the run started; poll the jobs list / run history for
    // progress and the final outcome. Totals are 0 here (not yet known).
    Ok((
        StatusCode::ACCEPTED,
        RunNowResponse {
            run_id: 0,
            status: "running".to_string(),
            objects_scanned: 0,
            objects_copied: 0,
            objects_skipped: 0,
            bytes_copied: 0,
            errors: 0,
        },
    ))
}

/// The poll envelope for the parity audit (a background job). `status` is
/// idle | running | done | failed. `outcome` is the last completed verdict
/// (kept while a new scan runs). The frontend polls `GET verify`.
#[derive(serde::Serialize)]
pub struct ParityStatusResponse {
    pub status: String,
    /// Objects done in the current `phase`.
    pub progress_scanned: i64,
    /// Objects of the current `phase` (0 = unknown → indeterminate bar). A
    /// listing phase starts from the previous audit's count (an estimate).
    pub progress_total: i64,
    /// What a running audit does now (absent when none runs here).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<replication::parity::ParityPhase>,
    /// While an audit runs: the result of the previous one, which the UI
    /// shows dimmed so the operator keeps the last verdict in view. Never in
    /// `outcome`, which a reader takes for the current result.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_outcome: Option<replication::ParityOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_scanned_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scanned_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<replication::ParityOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn parity_status_from_row(
    row: Option<crate::replication::ParityResultRow>,
    phase: Option<replication::parity::ParityPhase>,
) -> ParityStatusResponse {
    let Some(row) = row else {
        return ParityStatusResponse {
            status: "idle".into(),
            progress_scanned: 0,
            progress_total: 0,
            phase: None,
            previous_outcome: None,
            previous_scanned_at: None,
            scanned_at: None,
            outcome: None,
            error: None,
        };
    };
    // While a scan is IN FLIGHT, the persisted `outcome_json` (and its
    // scanned_at) belong to the PREVIOUS completed audit. Surfacing it makes a
    // running/cancelling verify look like it already found those (stale)
    // differences — the exact confusion that got a slow run killed. Suppress the
    // stale outcome until the current scan settles; the UI then shows live
    // progress (its `running && !outcome` guard) instead of a phantom verdict.
    let in_flight = matches!(row.status.as_str(), "running" | "cancelling");
    let persisted: Option<replication::ParityOutcome> = row
        .outcome_json
        .as_deref()
        .and_then(|j| serde_json::from_str(j).ok());
    let (outcome, previous_outcome) = if in_flight {
        (None, persisted)
    } else {
        (persisted, None)
    };
    ParityStatusResponse {
        status: row.status,
        progress_scanned: row.progress_scanned,
        progress_total: row.progress_total,
        phase: if in_flight { phase } else { None },
        previous_scanned_at: if previous_outcome.is_some() {
            row.scanned_at
        } else {
            None
        },
        previous_outcome,
        // scanned_at also describes the PREVIOUS result — hide it while in flight
        // so the UI never pairs a live scan with a stale timestamp.
        scanned_at: if in_flight { None } else { row.scanned_at },
        outcome,
        error: row.last_error,
    }
}

/// What a verify reads: the whole mirror, or only the objects the last
/// audit could not read (`?scope=unresolved`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerifyScope {
    #[default]
    All,
    Unresolved,
}

/// PURE: the previous outcome a `scope=unresolved` re-check folds into, or
/// the reason it cannot run (a 409). `row` is the persisted parity row.
fn recheck_base(
    row: Option<&crate::replication::ParityResultRow>,
    rule: &ReplicationRule,
) -> Result<replication::ParityOutcome, String> {
    let Some(row) = row else {
        return Err("no audit has run for this rule yet — run a full audit".to_string());
    };
    if matches!(row.status.as_str(), "running" | "cancelling") {
        return Err("an audit is already running for this rule".to_string());
    }
    let Some(prev) = row
        .outcome_json
        .as_deref()
        .and_then(|j| serde_json::from_str::<replication::ParityOutcome>(j).ok())
    else {
        return Err("no audit result to re-check — run a full audit".to_string());
    };
    if prev.unresolved_keys.is_empty() {
        return Err(if prev.unresolved > 0 {
            "the last audit did not keep the list of unread objects — run a full audit"
        } else {
            "the last audit read every object — there is nothing to re-check"
        }
        .to_string());
    }
    if prev.source_bucket != rule.source.bucket || prev.dest_bucket != rule.destination.bucket {
        return Err(
            "the rule's buckets changed since the last audit — run a full audit".to_string(),
        );
    }
    Ok(prev)
}

/// POST: kick off a parity audit as a BACKGROUND job and return immediately
/// (202). If an audit is already running, just report its status. The result
/// is persisted server-side so it survives navigation + restart; poll
/// `GET verify`. Gated only on rule existence (auditing a disabled rule is
/// valid). Idempotent under the lease — a second POST won't double-scan.
///
/// `VerifyScope::Unresolved` re-reads only the objects the last audit could
/// not read and merges the answer into that result. It is refused (409) when
/// there is no previous result, nothing to re-check, or an audit running.
pub async fn verify(
    state: Arc<AdminState>,
    name: String,
    headers: &HeaderMap,
    scope: VerifyScope,
) -> Result<(StatusCode, ParityStatusResponse), AdminError> {
    let (_repl, rule) = snapshot_and_find_rule(&state, &name).await?;
    let Some(plane) = state.job_plane.clone() else {
        if scope == VerifyScope::Unresolved {
            return Err(AdminError::conflict(
                "no audit result is kept without a jobs database — run a full audit",
            ));
        }
        // No jobs DB → fall back to a synchronous in-request audit (dev/no-DB).
        let engine = state.s3_state.engine.load().clone();
        let outcome = replication::parity_audit(
            &engine,
            &rule,
            replication::parity::max_parity_objects(),
            None,
            None,
        )
        .await
        .map_err(AdminError::internal)?;
        return Ok((
            StatusCode::OK,
            ParityStatusResponse {
                status: "done".into(),
                progress_scanned: outcome.source_objects as i64,
                progress_total: outcome.source_objects as i64,
                phase: None,
                previous_outcome: None,
                previous_scanned_at: None,
                scanned_at: Some(outcome.scanned_at),
                outcome: Some(outcome),
                error: None,
            },
        ));
    };

    let db_arc = plane.db;
    let owner = format!("verify:{}", uuid::Uuid::new_v4());
    let now = crate::replication::current_unix_seconds();
    // The outcome a targeted re-check folds into — read before the lease,
    // and again under it below (a full audit may settle in between).
    if scope == VerifyScope::Unresolved {
        let db = db_arc.lock().await;
        let row = db.parity_result_load(&rule.name).ok().flatten();
        recheck_base(row.as_ref(), &rule).map_err(AdminError::conflict)?;
    }
    // A verify DURING a replication run of the same rule is meaningless — the
    // dest is expected to be mid-sync — and the UI's "fix then verify" flow
    // (run-now → verify) would otherwise race a false 'not in sync' verdict.
    // Refuse with 409 while the run lease is held (finding #17).
    {
        let db = db_arc.lock().await;
        if db
            .jobs()
            .rule_lease_held(RuleKind::Replication, &rule.name, now)
            .unwrap_or(false)
        {
            return Err(AdminError::conflict(
                "a replication run is in progress for this rule — verify after it settles"
                    .to_string(),
            ));
        }
    }
    // Cross-backend liveness gate (H48): a scheduled run under a coordination
    // (S3) lease is invisible to the SQLite check above — consult the active
    // lease too so verify doesn't run a parity audit against a mid-sync dest.
    if plane
        .lease
        .is_held(
            crate::coordination::LeaseSubsystem::Replication,
            &rule.name,
            now,
        )
        .await
        .unwrap_or(false)
    {
        return Err(AdminError::conflict(
            "a replication run is in progress for this rule — verify after it settles".to_string(),
        ));
    }
    // Acquire the lease; if someone else holds it, just report current status.
    let lease = state
        .config
        .read()
        .await
        .jobs
        .lease_timing(LeaseTiming::PARITY);
    let acquired = {
        let db = db_arc.lock().await;
        db.parity_try_acquire_lease(&rule.name, &owner, now, lease.ttl_secs)?
    };
    if !acquired && scope == VerifyScope::Unresolved {
        return Err(AdminError::conflict(
            "an audit is already running for this rule",
        ));
    }
    if !acquired {
        // Someone else holds the lease → a scan IS in flight. Report 'running'
        // even if the winner hasn't written its set_running row yet (a small
        // race window) — otherwise the loser would see 'idle' and never poll.
        let row = {
            let db = db_arc.lock().await;
            db.parity_result_load(&rule.name).ok().flatten()
        };
        let mut resp = parity_status_from_row(row, replication::parity::parity_phase(&rule.name));
        if resp.status == "idle" || resp.status == "failed" {
            resp.status = "running".to_string();
        }
        return Ok((StatusCode::ACCEPTED, resp));
    }

    let (recheck_of, estimate) = {
        let db = db_arc.lock().await;
        let row = db.parity_result_load(&rule.name).ok().flatten();
        let recheck_of = match scope {
            VerifyScope::All => None,
            VerifyScope::Unresolved => match recheck_base(row.as_ref(), &rule) {
                Ok(prev) => Some(prev),
                Err(msg) => {
                    let _ = db.parity_release_lease(&rule.name, &owner);
                    return Err(AdminError::conflict(msg));
                }
            },
        };
        // Seed each listing phase with the PRIOR audit's object count of that
        // side, so the bar goes determinate at once (kills the "looked frozen"
        // indeterminate span during listing). First-ever audit: no prior → 0 →
        // indeterminate. A re-check counts the objects it reads.
        let estimate = row
            .and_then(|r| r.outcome_json)
            .and_then(|j| serde_json::from_str::<replication::ParityOutcome>(&j).ok())
            .map(|o| (o.source_objects, o.dest_objects))
            .unwrap_or((0, 0));
        let first_total = match &recheck_of {
            Some(prev) => prev.unresolved_keys.len() as i64,
            None => estimate.0 as i64,
        };
        let _ = db.parity_result_set_running(&rule.name, first_total, now);
        (recheck_of, estimate)
    };
    // NOTE: no sync push — coordination tables (leases, parity, run history)
    // are NODE-LOCAL (dropped from the IAM sync set in B3), so a push cannot
    // make a peer see this lease. Two instances CAN double-scan; see CLAUDE.md.

    info!(
        "Replication verify (background) started: rule='{}' scope={:?}",
        name, scope
    );
    crate::audit::audit_log(
        match scope {
            VerifyScope::All => "replication_verify",
            VerifyScope::Unresolved => "replication_verify_unresolved",
        },
        "admin",
        &name,
        headers,
        &rule.source.bucket,
        &rule.source.prefix,
    );

    // In-process cancel flag for a fast (lock-free) abort. Registered for the
    // duration of the scan; removed on settle. The durable 'cancelling' DB row
    // stays the cross-instance / post-restart signal.
    let cancel_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let mut map = state.parity_cancels.lock().unwrap();
        map.insert(rule.name.clone(), cancel_flag.clone());
    }

    // Detach the audit. It persists its own result + releases the lease.
    // ponytail: this one-shot detached + keeper + catch_unwind + settle
    // orchestration is the ONLY instance of its shape (the lease keeper is the
    // shared background::LeaseKeeper). Don't extract a BackgroundJob driver
    // until a genuine 2nd one-shot task lands.
    let engine = state.s3_state.engine.load().clone();
    let rule_clone = rule.clone();
    let db_for_task = db_arc.clone();
    let cancels = state.parity_cancels.clone();
    tokio::spawn(crate::deltaglider::spool::as_background(async move {
        // Catch a panic in the audit so the lease + 'running' status are ALWAYS
        // settled — otherwise a panicked task would leave the lease stuck for the
        // full TTL and the UI polling a never-ending 'running' forever.
        let progress = replication::parity::ParityProgress {
            db: &db_for_task,
            rule: &rule_clone.name,
            cancel: &cancel_flag,
            estimate,
        };
        let audit = std::panic::AssertUnwindSafe(async {
            match &recheck_of {
                Some(prev) => {
                    replication::parity_recheck_unresolved(
                        &engine,
                        &rule_clone,
                        prev,
                        Some(&db_for_task),
                        Some(progress),
                    )
                    .await
                }
                None => {
                    replication::parity_audit(
                        &engine,
                        &rule_clone,
                        replication::parity::max_parity_objects(),
                        Some(&db_for_task),
                        Some(progress),
                    )
                    .await
                }
            }
        });
        let audit = futures::FutureExt::catch_unwind(audit);
        // Keeper: renew the lease every heartbeat so a scan that runs longer
        // than the TTL doesn't let a concurrent POST acquire + double-scan. It stops
        // (drop) the moment the audit completes.
        let keeper = {
            let (db, rule, owner) = (db_for_task.clone(), rule_clone.name.clone(), owner.clone());
            crate::background::LeaseKeeper::spawn(
                format!("parity audit '{rule}'"),
                std::time::Duration::from_secs(lease.heartbeat_secs.max(1) as u64),
                std::time::Duration::from_secs(lease.ttl_secs as u64),
                move || {
                    let (db, rule, owner) = (db.clone(), rule.clone(), owner.clone());
                    async move {
                        let now = crate::replication::current_unix_seconds();
                        let db = db.lock().await;
                        crate::coordination::LeaseError::from_renewal(db.parity_renew_lease(
                            &rule,
                            &owner,
                            now,
                            lease.ttl_secs,
                        ))
                    }
                },
            )
        };
        let lease_alive = keeper.alive();
        let result = tokio::select! {
            r = audit => match r {
                Ok(r) => r,
                Err(_) => Err("parity audit panicked".to_string()),
            },
            _ = lease_alive.lost() => Err("parity audit lease lost".to_string()),
        };
        drop(keeper);
        let now = crate::replication::current_unix_seconds();
        let db = db_for_task.lock().await;
        // Honour a cancel that landed in the final window (after the audit's
        // last in-scan check but before this terminal write): if the row is
        // 'cancelling', settle it 'cancelled' rather than overwriting with
        // 'done'. Read under the held lock so it's atomic with the write.
        let cancel_pending = matches!(
            db.parity_status(&rule_clone.name).ok().flatten(),
            Some(s) if s == "cancelling"
        );
        match result {
            Ok(_) if cancel_pending => {
                let _ = db.parity_result_cancelled(&rule_clone.name, now);
            }
            // Persist 'failed' (not a hollow 'done') if the outcome won't
            // serialize — a 'done' with empty outcome_json reads as no result.
            Ok(outcome) => match serde_json::to_string(&outcome) {
                Ok(json) => {
                    // `scanned_at` of the outcome, not `now`: a re-check keeps
                    // the time of the full scan it merged into.
                    let _ = db.parity_result_done(
                        &rule_clone.name,
                        outcome.in_sync,
                        &json,
                        outcome.scanned_at,
                    );
                }
                Err(e) => {
                    let _ = db.parity_result_failed(
                        &rule_clone.name,
                        &format!("could not serialize parity result: {e}"),
                        now,
                    );
                }
            },
            Err(e) if e == replication::parity::CANCELLED => {
                let _ = db.parity_result_cancelled(&rule_clone.name, now);
            }
            Err(e) => {
                let _ = db.parity_result_failed(&rule_clone.name, &e, now);
            }
        }
        let _ = db.parity_release_lease(&rule_clone.name, &owner);
        drop(db);
        replication::parity::clear_parity_phase(&rule_clone.name);
        // Bump AFTER the terminal row is written, so a test polling the `parity` counter
        // that sees the new count also sees the settled row.
        replication::parity::bump_parity_version();
        // Deregister this run's cancel flag (only if it's still ours — a new run
        // may have replaced it). Removing a flag the registry no longer points to
        // is harmless; guard on identity to avoid evicting a successor's flag.
        let mut map = cancels.lock().unwrap();
        if map
            .get(&rule_clone.name)
            .is_some_and(|f| Arc::ptr_eq(f, &cancel_flag))
        {
            map.remove(&rule_clone.name);
        }
    }));

    // Return the (now 'running') status immediately.
    let row = {
        let db = db_arc.lock().await;
        db.parity_result_load(&rule.name).ok().flatten()
    };
    Ok((
        StatusCode::ACCEPTED,
        parity_status_from_row(row, replication::parity::parity_phase(&rule.name)),
    ))
}

/// GET: poll the current parity audit status / last result (server-side, so it
/// survives navigation + restart). No scan is started here.
pub async fn verify_status(
    state: Arc<AdminState>,
    name: String,
) -> Result<ParityStatusResponse, AdminError> {
    let _ = snapshot_and_find_rule(&state, &name).await?;
    let row = match &state.jobs_db {
        Some(db_arc) => {
            let db = db_arc.lock().await;
            // Self-heal a zombie 'running' row (dead task, no boot since) before
            // the read, so the UI doesn't poll a stuck spinner forever.
            let now = crate::replication::current_unix_seconds();
            let _ = db.parity_reap_if_dead(&name, now);
            db.parity_result_load(&name).ok().flatten()
        }
        None => None,
    };
    Ok(parity_status_from_row(
        row,
        replication::parity::parity_phase(&name),
    ))
}

/// POST: request cancellation of a running parity audit. Flips the row to
/// 'cancelling'; the background scan polls this between LIST pages and bails,
/// settling the row to 'cancelled'. Returns the current status either way
/// (idempotent — cancelling an idle/done audit is a no-op).
pub async fn verify_cancel(
    state: Arc<AdminState>,
    name: String,
) -> Result<ParityStatusResponse, AdminError> {
    let _ = snapshot_and_find_rule(&state, &name).await?;
    // Fast in-process signal: a local scan checks this every page without a lock.
    if let Some(flag) = state.parity_cancels.lock().unwrap().get(&name) {
        flag.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    let row = match &state.jobs_db {
        Some(db_arc) => {
            let db = db_arc.lock().await;
            let now = crate::replication::current_unix_seconds();
            // Durable signal — survives restart + reaches another instance.
            let _ = db.parity_request_cancel(&name, now);
            db.parity_result_load(&name).ok().flatten()
        }
        None => None,
    };
    Ok(parity_status_from_row(
        row,
        replication::parity::parity_phase(&name),
    ))
}

/// Check whether a rule with the given name exists in the live config.
/// M1 fix: previously pause/resume called `replication_ensure_state`
/// before this check, leaving an orphan DB row for ghost rules even
/// though the response was 404. This snapshot-and-find is now the
/// FIRST thing pause/resume do.
async fn rule_in_config(state: &AdminState, name: &str) -> bool {
    let cfg = state.config.read().await;
    cfg.replication.rules.iter().any(|r| r.name == name)
}

pub async fn pause(
    state: Arc<AdminState>,
    name: String,
    headers: &HeaderMap,
) -> Result<StatusCode, AdminError> {
    if !rule_in_config(&state, &name).await {
        return Err(AdminError::not_found("rule not found"));
    }
    let db = state
        .jobs_db
        .as_ref()
        .ok_or_else(AdminError::no_jobs_db)?
        .lock()
        .await;
    let _ = db.jobs().rule_ensure(
        RuleKind::Replication,
        &name,
        replication::current_unix_seconds(),
    );
    db.jobs()
        .rule_set_paused(RuleKind::Replication, &name, true)?;
    crate::audit::audit_log("replication_pause", "admin", &name, headers, "", "");
    Ok(StatusCode::NO_CONTENT)
}

pub async fn resume(
    state: Arc<AdminState>,
    name: String,
    headers: &HeaderMap,
) -> Result<StatusCode, AdminError> {
    if !rule_in_config(&state, &name).await {
        return Err(AdminError::not_found("rule not found"));
    }
    let db = state
        .jobs_db
        .as_ref()
        .ok_or_else(AdminError::no_jobs_db)?
        .lock()
        .await;
    let now = replication::current_unix_seconds();
    let _ = db.jobs().rule_ensure(RuleKind::Replication, &name, now);
    db.jobs().rule_resume(RuleKind::Replication, &name, now)?;
    crate::audit::audit_log("replication_resume", "admin", &name, headers, "", "");
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replication::parity::{ParityOutcome, Regime};
    use crate::replication::ParityResultRow;

    /// Any valid serialized outcome — the suppression test only cares that a
    /// non-None outcome exists, not its contents. Built from the typed struct so
    /// a field change breaks at compile time, not via a hand-edited JSON literal.
    fn some_outcome_json() -> String {
        let o = ParityOutcome {
            rule_name: "r".into(),
            source_bucket: "s".into(),
            dest_bucket: "d".into(),
            source_objects: 0,
            dest_objects: 0,
            matched: 1,
            missing_on_dest: 0,
            orphan_on_dest: 0,
            checksum_mismatch: 0,
            unverifiable: 0,
            truncated: false,
            cap_hit: false,
            unresolved: 0,
            unresolved_keys: vec![],
            unresolved_keys_capped: false,
            rechecked_at: None,
            in_sync: true,
            scanned_at: 1000,
            regime: Regime::Transforming,
            conflict_policy: crate::config_sections::ConflictPolicy::ContentDiff,
            replicate_deletes: false,
            actionable: Default::default(),
            missing_samples: vec![],
            orphan_samples: vec![],
            mismatch_samples: vec![],
            verdict: crate::replication::parity::Verdict::Safe,
            verdict_summary: "All 1 objects are present and verified identical.".into(),
        };
        serde_json::to_string(&o).expect("serialize test outcome")
    }

    fn row(status: &str, has_outcome: bool) -> ParityResultRow {
        ParityResultRow {
            status: status.to_string(),
            scanned_at: Some(1000),
            progress_scanned: 5,
            progress_total: 10,
            outcome_json: has_outcome.then(some_outcome_json),
            last_error: None,
        }
    }

    #[test]
    fn stale_outcome_is_suppressed_while_scan_in_flight() {
        // A settled scan surfaces its outcome + timestamp.
        let phase = Some(replication::parity::ParityPhase::Reading);
        let done = parity_status_from_row(Some(row("done", true)), phase);
        assert!(done.outcome.is_some(), "done → outcome shown");
        assert_eq!(done.scanned_at, Some(1000));
        assert!(done.previous_outcome.is_none() && done.phase.is_none());

        // A running/cancelling scan must NOT surface the PREVIOUS outcome or its
        // timestamp as the current result — else the UI renders a phantom
        // verdict mid-scan. It hands it over as `previous_outcome`, which the
        // UI shows dimmed, so the last verdict stays in view.
        for st in ["running", "cancelling"] {
            let r = parity_status_from_row(Some(row(st, true)), phase);
            assert!(r.outcome.is_none(), "{st}: stale outcome must be hidden");
            assert_eq!(r.scanned_at, None, "{st}: stale timestamp must be hidden");
            assert!(r.previous_outcome.is_some(), "{st}: previous verdict kept");
            assert_eq!(r.previous_scanned_at, Some(1000));
            assert_eq!(r.phase, phase);
            // Progress still flows so the UI shows a live bar.
            assert_eq!(r.progress_scanned, 5);
            assert_eq!(r.progress_total, 10);
        }
    }

    /// A re-check needs a settled result that kept the keys it could not read.
    #[test]
    fn recheck_base_refusals() {
        let rule: ReplicationRule = serde_yaml::from_str(
            "name: r\nenabled: true\nsource: {bucket: s}\ndestination: {bucket: d}\n",
        )
        .unwrap();
        let with = |f: &dyn Fn(&mut ParityOutcome)| {
            let mut o: ParityOutcome = serde_json::from_str(&some_outcome_json()).unwrap();
            f(&mut o);
            ParityResultRow {
                outcome_json: Some(serde_json::to_string(&o).unwrap()),
                ..row("done", false)
            }
        };
        let key = crate::replication::parity::UnresolvedKey {
            dest_key: "k".into(),
            source_key: Some("k".into()),
            source_version: None,
            dest_version: None,
            error: None,
        };
        let unread = |o: &mut ParityOutcome| {
            o.unresolved = 1;
            o.unresolved_keys = vec![key.clone()];
        };
        let err = |r: Option<&ParityResultRow>| recheck_base(r, &rule).unwrap_err();

        assert!(err(None).contains("no audit"));
        assert!(err(Some(&row("done", false))).contains("no audit result"));
        assert!(err(Some(&with(&|_| {}))).contains("nothing to re-check"));
        assert!(err(Some(&with(&|o| o.unresolved = 5))).contains("did not keep"));
        for st in ["running", "cancelling"] {
            let r = ParityResultRow {
                status: st.into(),
                ..with(&unread)
            };
            assert!(err(Some(&r)).contains("already running"));
        }
        let moved = with(&|o| {
            unread(o);
            o.dest_bucket = "elsewhere".into();
        });
        assert!(err(Some(&moved)).contains("buckets changed"));
        // A failed or cancelled re-check keeps the result: it can run again.
        for st in ["done", "failed", "cancelled"] {
            let r = ParityResultRow {
                status: st.into(),
                ..with(&unread)
            };
            let prev = recheck_base(Some(&r), &rule).unwrap();
            assert_eq!(prev.unresolved_keys, vec![key.clone()]);
        }
    }
}
