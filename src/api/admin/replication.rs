// SPDX-License-Identifier: BUSL-1.1

//! Per-rule replication actions (run-now / pause / resume), consumed by
//! the unified jobs API (`api/admin/jobs.rs`) under
//! `POST /_/api/admin/jobs/replication:<rule>/{run-now,pause,resume}`, and
//! the start and view of a rule's `verify` job. Listing, runs, and failures
//! live in the jobs module.

use super::{AdminError, AdminState};
use crate::config_db::job_store::RuleKind;
use crate::config_sections::{ReplicationConfig, ReplicationRule};
use crate::coordination::CoordinationLease;
use crate::replication;
use crate::replication::verify::{self, VerifyParams, VerifyScope, VerifyView};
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
            crate::jobs::Kind::Replication,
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
            .release(crate::jobs::Kind::Replication, &rule.name, &lease_owner)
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
            Some(crate::jobs::RuleLease {
                coordination: lease.clone(),
                owner: lease_owner.clone(),
                ttl_secs: lease_ttl_secs,
                heartbeat_secs,
            }),
            concurrency,
            Some(write_gate),
            Some(health),
        )
        .await;
        let _ = lease
            .release(
                crate::jobs::Kind::Replication,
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

/// Kind `verify`: queue the parity audit of one rule as a job run
/// (`POST /jobs {kind: "verify", params: {rule, scope}}`). One verify of a
/// rule is active at a time; none starts while a replication run of the
/// rule holds its lease (the destination is mid-sync).
pub(crate) async fn start_verify(
    state: &Arc<AdminState>,
    headers: &HeaderMap,
    params: VerifyParams,
) -> Result<(StatusCode, axum::Json<super::objects::JobStarted>), AdminError> {
    let (_repl, rule) = snapshot_and_find_rule(state, &params.rule).await?;
    let plane = state.job_plane()?.clone();
    let now = replication::current_unix_seconds();
    let mid_sync = || {
        AdminError::conflict(
            "a replication run is in progress for this rule — verify after it settles",
        )
    };
    let local_run = plane
        .db
        .lock()
        .await
        .jobs()
        .rule_lease_held(RuleKind::Replication, &rule.name, now)
        .unwrap_or(false);
    // A run under the coordination (S3) lease is invisible to the SQLite row.
    if local_run
        || plane
            .lease
            .is_held(crate::jobs::Kind::Replication, &rule.name, now)
            .await
            .unwrap_or(false)
    {
        return Err(mid_sync());
    }
    let job_id = {
        let db = plane.db.lock().await;
        if db
            .jobs()
            .oneoff_latest_by(crate::jobs::Kind::Verify, &rule.name, true)?
            .is_some()
        {
            return Err(AdminError::conflict(
                "a verify of this rule is already active — cancel it or wait for its end",
            ));
        }
        if params.scope == VerifyScope::Unresolved {
            let kept = verify::kept_outcome(&db, &rule.name).map(|(o, _)| o);
            verify::recheck_base(kept.as_ref(), &rule).map_err(AdminError::conflict)?;
        }
        let params_json = serde_json::to_string(&params).expect("params serialize");
        db.jobs()
            .oneoff_create_scoped(
                verify::KIND,
                &verify::run_scope(&rule),
                "",
                Some(&params_json),
                "admin",
                now,
            )?
            .ok_or_else(|| AdminError::conflict("the verify could not be queued"))?
    };
    crate::maintenance::wake_workers(&state.s3_state.maintenance_notify);
    let action = match params.scope {
        VerifyScope::All => "replication_verify",
        VerifyScope::Unresolved => "replication_verify_unresolved",
    };
    crate::audit::audit_log(
        action,
        "admin",
        &rule.name,
        headers,
        &rule.source.bucket,
        &rule.source.prefix,
    );
    info!(
        "Replication verify queued: rule='{}' job #{job_id}",
        rule.name
    );
    Ok(super::objects::JobStarted::accepted(job_id))
}

/// GET `/jobs/replication:<rule>/verify`: the rule's newest verify run and
/// its kept result. Starts nothing.
pub async fn verify_status(state: Arc<AdminState>, name: String) -> Result<VerifyView, AdminError> {
    let _ = snapshot_and_find_rule(&state, &name).await?;
    let Some(db) = &state.jobs_db else {
        return Ok(verify::verify_view(None, None));
    };
    let db = db.lock().await;
    let run = db
        .jobs()
        .oneoff_latest_by(crate::jobs::Kind::Verify, &name, false)?;
    Ok(verify::verify_view(
        run.as_ref(),
        verify::kept_outcome(&db, &name),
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
