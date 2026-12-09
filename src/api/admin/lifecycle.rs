// SPDX-License-Identifier: BUSL-1.1

//! Admin API endpoints for delete-only lifecycle rules.

use super::{AdminError, AdminState};
use crate::config_db::job_store::RuleKind;
use crate::lifecycle;
use axum::http::{HeaderMap, StatusCode};
use std::sync::Arc;
use tracing::{info, warn};

/// The rule gate that preview and run-now share: a rule with fatal config
/// errors is refused, and so is a name that two rules share (same-named
/// rules share one name-keyed state row, so running "the first match"
/// would corrupt the other rule's cursor and lease; the scheduler skips
/// them the same way).
fn check_rule_runnable(
    rule: &crate::config_sections::LifecycleRule,
    rules: &[crate::config_sections::LifecycleRule],
) -> Result<(), AdminError> {
    let fatal = lifecycle::planner::lifecycle_rule_errors(rule);
    if !fatal.is_empty() {
        let msg = fatal.join("; ");
        return Err(AdminError::status(
            lifecycle::classify_lifecycle_run_error(&msg),
            msg,
        ));
    }
    if lifecycle::planner::duplicate_rule_names(rules.iter()).contains(&rule.name) {
        return Err(AdminError::conflict(format!(
            "rule name '{}' is duplicated in the config — rename one of the copies first",
            rule.name
        )));
    }
    Ok(())
}

pub async fn preview(
    state: Arc<AdminState>,
    name: String,
    fresh: bool,
) -> Result<lifecycle::LifecycleRunOutcome, AdminError> {
    let lifecycle_cfg = { state.config.read().await.lifecycle.clone() };
    let rule = lifecycle_cfg
        .rules
        .iter()
        .find(|rule| rule.name == name)
        .cloned()
        .ok_or_else(|| AdminError::not_found("rule not found"))?;

    // Symmetry with run_now: a fatal-config rule 400s up front rather than
    // surfacing the same error deeper in preview_rule.
    check_rule_runnable(&rule, &lifecycle_cfg.rules)?;

    let engine = state.s3_state.engine.load().clone();
    lifecycle::preview_rule(
        state.jobs_db.clone(),
        &engine,
        &rule,
        lifecycle_cfg.max_failures_retained as usize,
        fresh,
    )
    .await
    .map_err(|err| AdminError::status(lifecycle::classify_lifecycle_run_error(&err), err))
}

/// Pause a lifecycle rule (scheduler skips it; run-now 409s). A run in
/// progress stops at the next object and keeps its cursor: Resume
/// continues it at the scheduler's next check.
pub async fn pause(
    state: Arc<AdminState>,
    name: String,
    headers: &HeaderMap,
) -> Result<StatusCode, AdminError> {
    set_paused(&state, &name, true, "lifecycle_pause", headers).await
}

/// Resume a paused lifecycle rule.
pub async fn resume(
    state: Arc<AdminState>,
    name: String,
    headers: &HeaderMap,
) -> Result<StatusCode, AdminError> {
    set_paused(&state, &name, false, "lifecycle_resume", headers).await
}

async fn set_paused(
    state: &Arc<AdminState>,
    name: &str,
    paused: bool,
    audit_action: &str,
    headers: &HeaderMap,
) -> Result<StatusCode, AdminError> {
    let tick = {
        let cfg = state.config.read().await;
        if !cfg.lifecycle.rules.iter().any(|r| r.name == name) {
            return Err(AdminError::not_found("rule not found"));
        }
        lifecycle::scheduler::scheduler_tick(&cfg.lifecycle).as_secs() as i64
    };
    let db = state
        .jobs_db
        .as_ref()
        .ok_or_else(AdminError::no_jobs_db)?
        .lock()
        .await;
    let now = lifecycle::current_unix_seconds();
    let _ = db.jobs().rule_ensure(
        RuleKind::Lifecycle,
        name,
        lifecycle::first_due_at(now, tick),
    );
    db.jobs()
        .rule_set_paused(RuleKind::Lifecycle, name, paused)?;
    if paused {
        // The flag stops the scheduler; this stops the run in progress.
        lifecycle::live::request_stop(name, lifecycle::live::StopRequest::Pause);
    } else {
        db.jobs()
            .rule_due_now_if_stopped_by_pause(RuleKind::Lifecycle, name, now)?;
    }
    crate::audit::audit_log(audit_action, "admin", name, headers, "", "");
    Ok(StatusCode::NO_CONTENT)
}

/// Kill the run of a lifecycle rule in progress: it stops at the next
/// object and drops its cursor, so the next run starts from the top. The
/// rule keeps its schedule. Reaches only the run of THIS instance (the
/// lifecycle lease is node-local), like a replication kill.
pub async fn kill(
    state: Arc<AdminState>,
    name: String,
    headers: &HeaderMap,
) -> Result<StatusCode, AdminError> {
    let in_config = {
        let cfg = state.config.read().await;
        cfg.lifecycle.rules.iter().any(|r| r.name == name)
    };
    if !in_config {
        return Err(AdminError::not_found("rule not found"));
    }
    if !lifecycle::live::request_stop(&name, lifecycle::live::StopRequest::Kill) {
        return Err(AdminError::conflict("no running run to kill"));
    }
    crate::audit::audit_log("lifecycle_kill", "admin", &name, headers, "", "");
    Ok(StatusCode::ACCEPTED)
}

/// Why run-now refuses a lifecycle rule, or `None` when it may run. Names
/// the GUI switch as well as the YAML key: a GUI-only operator has no YAML.
fn run_now_refusal(global_enabled: bool, rule_enabled: bool, rule: &str) -> Option<String> {
    if !global_enabled {
        return Some(
            "lifecycle is globally disabled (storage.lifecycle.enabled = false). Turn on \
             \"Run lifecycle rules on schedule\" on the Jobs page, or set \
             storage.lifecycle.enabled: true"
                .to_string(),
        );
    }
    (!rule_enabled).then(|| {
        format!(
            "rule '{rule}' is disabled. Turn on its Enabled switch in the rule's Definition \
             tab on the Jobs page, or set enabled: true on the rule in YAML"
        )
    })
}

pub async fn run_now(
    state: Arc<AdminState>,
    name: String,
    headers: &HeaderMap,
) -> Result<(StatusCode, lifecycle::LifecycleRunOutcome), AdminError> {
    let (lifecycle_cfg, lease) = {
        let cfg = state.config.read().await;
        (
            cfg.lifecycle.clone(),
            lifecycle::scheduler::lease_timing(&cfg.jobs),
        )
    };
    let rule = lifecycle_cfg
        .rules
        .iter()
        .find(|rule| rule.name == name)
        .cloned()
        .ok_or_else(|| AdminError::not_found("rule not found"))?;

    if let Some(why) = run_now_refusal(lifecycle_cfg.enabled, rule.enabled, &rule.name) {
        return Err(AdminError::conflict(why));
    }

    // Pre-gate: a fatal-config rule (missing expire_after, empty transition
    // dest, …) must 400 BEFORE we take a lease / open a run — otherwise the
    // worker errors mid-run and records a spurious FAILED run row (the exact
    // recurring-FAILED noise the config gate + scheduler-skip exist to stop).
    check_rule_runnable(&rule, &lifecycle_cfg.rules)?;

    // Same deferral the scheduler applies: run-now must not write into a
    // bucket a maintenance job (re-encrypt / migrate) is rewriting.
    if let Some(why) = lifecycle::planner::rule_write_targets(&rule)
        .into_iter()
        .find_map(|(b, kind)| state.s3_state.write_gate.blocked(b, kind))
    {
        return Err(AdminError::conflict(format!(
            "the rule cannot write now: {why}. Run the rule again when that ends"
        )));
    }

    // A backend of the rule that the health check closed: the run would
    // send its whole scan to a backend that cannot answer.
    let check = crate::maintenance::gate::BackendCheck::new(
        state.s3_state.clone(),
        state.config.clone(),
        lifecycle::planner::rule_write_buckets(&rule)
            .into_iter()
            .map(String::from)
            .collect(),
        Vec::new(),
    );
    if let Some(why) = check.gated() {
        return Err(AdminError::unavailable(format!(
            "{why} — run the rule again when the backend recovers"
        )));
    }

    let Some(guard) = lifecycle::try_acquire_rule(&rule.name) else {
        return Err(AdminError::conflict(
            "rule is already running; wait for the current run to finish",
        ));
    };

    let db_arc = state
        .jobs_db
        .as_ref()
        .ok_or_else(AdminError::no_jobs_db)?
        .clone();
    let lease_owner = format!("run-now:{}", uuid::Uuid::new_v4());
    let now = lifecycle::current_unix_seconds();
    {
        let db = db_arc.lock().await;
        // The run's end sets the next due time; this only creates the row.
        db.jobs()
            .rule_ensure(RuleKind::Lifecycle, &rule.name, now)?;
        // Paused beats run-now (same contract as replication): the operator
        // paused the rule for a reason; an explicit run must not sidestep it.
        let paused = db
            .jobs()
            .rule_state(RuleKind::Lifecycle, &rule.name)?
            .map(|st| st.paused)
            .unwrap_or(false);
        if paused {
            return Err(AdminError::conflict(format!(
                "rule '{}' is paused — resume it first",
                rule.name
            )));
        }
        let acquired = db.jobs().rule_lease_acquire(
            RuleKind::Lifecycle,
            &rule.name,
            &lease_owner,
            now,
            lease.ttl_secs,
        )?;
        if !acquired {
            return Err(AdminError::conflict(
                "rule is already running; wait for the current run to finish",
            ));
        }
    }
    // The rule was read before the lease, and only the lease makes a rule
    // delete refuse: a delete in between removed the rule (and purged its
    // state) already. Read it again now that it cannot go.
    let current = {
        let cfg = state.config.read().await;
        lifecycle::planner::claimed_rule_is_current(&rule, &cfg.lifecycle.rules)
    };
    if !current {
        let _ = db_arc.lock().await.jobs().rule_lease_release(
            RuleKind::Lifecycle,
            &rule.name,
            &lease_owner,
        );
        return Err(AdminError::conflict(format!(
            "rule '{}' changed or was deleted while run-now started; retry",
            rule.name
        )));
    }

    info!("Lifecycle run-now via admin API: rule='{}'", name);
    // Open the run-history row now, so the 202 carries the run id the UI and
    // clients poll (GET /jobs/lifecycle:<rule>/runs).
    let run_id = match lifecycle::begin_run(Some(&db_arc), &rule, "run-now").await {
        Ok(id) => id,
        Err(err) => {
            let _ = db_arc.lock().await.jobs().rule_lease_release(
                RuleKind::Lifecycle,
                &rule.name,
                &lease_owner,
            );
            return Err(AdminError::internal(err));
        }
    };
    crate::audit::audit_log(
        "lifecycle_run_now",
        "admin",
        &name,
        headers,
        &rule.bucket,
        &rule.prefix,
    );

    // Run in the BACKGROUND, like replication run-now: a rule can sweep a large
    // bucket, and the admin request must not hang on it. The task owns the
    // lease and the process-local single-flight guard until the run settles.
    let engine = state.s3_state.engine.load().clone();
    let gate = state.s3_state.write_gate.clone();
    let rule_owned = rule.clone();
    tokio::spawn(crate::deltaglider::spool::as_background(async move {
        let _guard = guard;
        let result = lifecycle::run_begun_rule(
            Some(db_arc.clone()),
            &engine,
            &rule_owned,
            lifecycle_cfg.max_failures_retained,
            run_id,
            lifecycle::scheduler::scheduler_tick(&lifecycle_cfg).as_secs() as i64,
            Some(lifecycle::RunLease {
                owner: lease_owner.clone(),
                ttl_secs: lease.ttl_secs,
                heartbeat_secs: lease.heartbeat_secs,
            }),
            Some(gate),
        )
        .await;
        let _ = db_arc.lock().await.jobs().rule_lease_release(
            RuleKind::Lifecycle,
            &rule_owned.name,
            &lease_owner,
        );
        if let Err(e) = result {
            warn!(
                "Lifecycle run-now background task failed: rule='{}': {}",
                rule_owned.name, e
            );
        }
    }));

    Ok((
        StatusCode::ACCEPTED,
        lifecycle::LifecycleRunOutcome {
            run_id,
            rule_name: rule.name.clone(),
            status: "running".to_string(),
            ..Default::default()
        },
    ))
}

#[cfg(test)]
mod run_now_refusal_tests {
    use super::run_now_refusal;

    #[test]
    fn names_the_gui_switch_and_the_yaml_key() {
        assert_eq!(run_now_refusal(true, true, "expire-old"), None);
        let global = run_now_refusal(false, true, "expire-old").unwrap();
        assert!(
            global.starts_with("lifecycle is globally disabled"),
            "{global}"
        );
        assert!(
            global.contains("Turn on \"Run lifecycle rules on schedule\" on the Jobs page")
                && global.contains("storage.lifecycle.enabled: true"),
            "{global}"
        );
        // The master switch is reported first: turning on the rule alone
        // would not make it run.
        assert_eq!(run_now_refusal(false, false, "expire-old"), Some(global));
        let rule = run_now_refusal(true, false, "expire-old").unwrap();
        assert!(
            rule.contains("rule 'expire-old' is disabled")
                && rule.contains("Enabled switch")
                && rule.contains("enabled: true"),
            "{rule}"
        );
    }
}
