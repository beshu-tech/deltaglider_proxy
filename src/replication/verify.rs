// SPDX-License-Identifier: BUSL-1.1

//! The `verify` job kind: the parity audit of one replication rule
//! (`parity.rs`) as a one-off run of the job spine.
//!
//! `POST /jobs {kind: "verify", params: {rule, scope}}` queues the run; the
//! maintenance worker claims it, holds its lease (`_dgp/leases/verify/<rule>`
//! with a coordination bucket) and stops it through its `Control`. The run
//! row carries the phase and its count while the audit runs. The outcome of
//! a completed run is kept per rule in `verify_results` (`parity_store`):
//! the rule page shows it, and a re-check of the unread objects folds into
//! it. Retention may drop the run row; the kept result stays until the next
//! completed verify of the rule replaces it.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use super::parity::{ParityOutcome, ParityPhase, ParityProgress};
use crate::config::SharedConfig;
use crate::config_db::job_store::{JobRun, RunCounters, RunStatus};
use crate::config_db::JobsDb;
use crate::config_sections::ReplicationRule;
use crate::jobs::{RunCtx, Stop};

/// The job kind word (`job_runs.kind`).
pub const KIND: &str = "verify";

/// What a verify reads: the whole mirror, or only the objects the last
/// audit could not read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerifyScope {
    #[default]
    All,
    Unresolved,
}

/// The `params` of a verify job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifyParams {
    pub rule: String,
    #[serde(default)]
    pub scope: VerifyScope,
}

/// The `scope` JSON of a verify run: the source bucket (the Jobs page and
/// the backend gate read it) and the rule.
pub fn run_scope(rule: &ReplicationRule) -> String {
    serde_json::json!({ "bucket": rule.source.bucket.to_ascii_lowercase(), "rule": rule.name })
        .to_string()
}

pub fn parse_params(p: Option<&str>) -> Result<VerifyParams, String> {
    serde_json::from_str(p.ok_or("the verify job has no params")?)
        .map_err(|e| format!("bad verify params: {e}"))
}

/// PURE: the previous outcome a `scope: unresolved` re-check folds into, or
/// the reason it cannot run (a 409 at the start, a failed run later).
pub fn recheck_base(
    kept: Option<&ParityOutcome>,
    rule: &ReplicationRule,
) -> Result<ParityOutcome, String> {
    let Some(prev) = kept else {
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
    Ok(prev.clone())
}

/// The kept outcome of `rule`, if one parses.
pub fn kept_outcome(db: &JobsDb, rule: &str) -> Option<(ParityOutcome, i64)> {
    let kept = db.verify_result_load(rule).ok().flatten()?;
    let outcome = serde_json::from_str(&kept.outcome_json).ok()?;
    Some((outcome, kept.scanned_at))
}

/// Run verify job `job` to its end. A completed run keeps its outcome and
/// settles its row itself (the note is the verdict); every other end goes
/// back to the worker as a [`Stop`].
pub(crate) async fn run_verify(
    config: &SharedConfig,
    engine: &crate::deltaglider::DynEngine,
    db: &Arc<Mutex<JobsDb>>,
    run: &RunCtx,
    job: &JobRun,
) -> Result<(), Stop> {
    let params = parse_params(job.params.as_deref())?;
    let rule = config
        .read()
        .await
        .replication
        .rules
        .iter()
        .find(|r| r.name == params.rule)
        .cloned()
        .ok_or_else(|| format!("the replication rule '{}' no longer exists", params.rule))?;
    let kept = kept_outcome(&*db.lock().await, &rule.name).map(|(o, _)| o);
    let recheck_of = match params.scope {
        VerifyScope::All => None,
        VerifyScope::Unresolved => Some(recheck_base(kept.as_ref(), &rule)?),
    };
    // Each listing phase starts from the previous audit's count of its side.
    let estimate = kept
        .as_ref()
        .map(|o| (o.source_objects, o.dest_objects))
        .unwrap_or((0, 0));
    let progress = ParityProgress::new(db, job.id, &run.control, estimate);
    let audit = match &recheck_of {
        Some(prev) => {
            super::parity_recheck_unresolved(engine, &rule, prev, Some(db), Some(progress)).await
        }
        None => {
            super::parity_audit(
                engine,
                &rule,
                super::parity::max_parity_objects(),
                Some(db),
                Some(progress),
            )
            .await
        }
    };
    let outcome = match audit {
        Ok(o) => o,
        Err(e) => {
            // A stop of the run comes back as the sentinel: ask its Control why.
            run.control.check().await?;
            crate::jobs::stop_if_shutting_down()?;
            return Err(Stop::Failed(if e == super::parity::CANCELLED {
                "the audit stopped before its end".to_string()
            } else {
                e
            }));
        }
    };
    // A cancel that landed after the audit's last check still wins.
    run.control.check().await?;
    let json = serde_json::to_string(&outcome)
        .map_err(|e| format!("could not serialize the audit result: {e}"))?;
    let db = db.lock().await;
    db.verify_result_save(
        &rule.name,
        job.id,
        outcome.in_sync,
        &json,
        outcome.scanned_at,
    )
    .map_err(|e| Stop::FailedTransient(format!("could not keep the audit result: {e}")))?;
    let jobs = db.jobs();
    let _ = jobs.oneoff_update_progress(
        job.id,
        ParityPhase::Comparing.as_str(),
        &result_counters(&outcome),
        None,
    );
    for k in outcome
        .unresolved_keys
        .iter()
        .take(crate::maintenance::worker::MAX_FAILURES_RETAINED)
    {
        let _ = jobs.oneoff_record_failure(
            job.id,
            &k.dest_key,
            k.source_key.as_deref(),
            k.error
                .as_deref()
                .unwrap_or("the audit could not read this object"),
            crate::maintenance::worker::MAX_FAILURES_RETAINED,
        );
    }
    jobs.oneoff_finish(job.id, RunStatus::Completed, Some(&outcome.verdict_summary))
        .map_err(|e| Stop::FailedTransient(format!("could not settle the verify run: {e}")))?;
    Ok(())
}

/// PURE: the counters of a completed verify: the source objects it compared
/// (`total`), the ones that match (`processed`), the ones it could not read
/// (`skipped`). The differences are in the kept result and the note.
pub fn result_counters(o: &ParityOutcome) -> RunCounters {
    RunCounters {
        total: Some(o.source_objects as i64),
        processed: o.matched as i64,
        skipped: o.unresolved as i64,
        ..Default::default()
    }
}

/// The view of a rule's Verify that the rule page reads
/// (`GET /jobs/replication:<rule>/verify`).
#[derive(Debug, Serialize)]
pub struct VerifyView {
    /// The status of the newest verify run of the rule (`RunStatus` words),
    /// `idle` when none exists.
    pub status: String,
    /// That run (`maintenance:<job_id>` in the jobs API).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<VerifyScope>,
    /// Objects done in the current `phase`.
    pub progress_scanned: i64,
    /// Objects of the current `phase` (0 = unknown → indeterminate bar). A
    /// listing phase starts from the previous audit's count (an estimate).
    pub progress_total: i64,
    /// What an active run does now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<ParityPhase>,
    /// While a run is active: the kept result of the previous one, which
    /// the UI shows dimmed. Never in `outcome`, which reads as the current
    /// result.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_outcome: Option<ParityOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_scanned_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scanned_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<ParityOutcome>,
    /// The note of a failed run, or why a queued run waits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// PURE: the view from the newest verify run of the rule and its kept result.
pub fn verify_view(run: Option<&JobRun>, kept: Option<(ParityOutcome, i64)>) -> VerifyView {
    let active = run.is_some_and(|r| r.status.is_active());
    let (outcome, previous) = if active { (None, kept) } else { (kept, None) };
    VerifyView {
        status: run.map_or("idle", |r| r.status.as_str()).to_string(),
        job_id: run.map(|r| r.id),
        scope: run.and_then(|r| parse_params(r.params.as_deref()).ok().map(|p| p.scope)),
        progress_scanned: run.filter(|_| active).map_or(0, |r| r.counters.processed),
        progress_total: run
            .filter(|_| active)
            .and_then(|r| r.counters.total)
            .unwrap_or(0),
        phase: run
            .filter(|_| active)
            .and_then(|r| ParityPhase::parse(&r.phase)),
        previous_scanned_at: previous.as_ref().map(|(_, at)| *at),
        previous_outcome: previous.map(|(o, _)| o),
        scanned_at: outcome.as_ref().map(|(_, at)| *at),
        outcome: outcome.map(|(o, _)| o),
        error: run
            .filter(|r| r.status == RunStatus::Failed || r.status == RunStatus::Queued)
            .and_then(|r| r.note.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replication::parity::{Regime, UnresolvedKey, Verdict};

    fn outcome(matched: u64, unresolved: &[&str]) -> ParityOutcome {
        serde_json::from_value(serde_json::json!({
            "rule_name": "r", "source_bucket": "releases", "dest_bucket": "downloads",
            "source_objects": matched + unresolved.len() as u64, "dest_objects": matched,
            "matched": matched, "missing_on_dest": 0, "orphan_on_dest": 0,
            "checksum_mismatch": 0, "unverifiable": 0, "truncated": !unresolved.is_empty(),
            "unresolved": unresolved.len(),
            "unresolved_keys": unresolved.iter().map(|k| UnresolvedKey {
                dest_key: k.to_string(), source_key: None, source_version: None,
                dest_version: None, error: Some("timeout".into()),
            }).collect::<Vec<_>>(),
            "in_sync": unresolved.is_empty(), "scanned_at": 50,
            "regime": Regime::PureMirror,
            "conflict_policy": crate::config_sections::ConflictPolicy::default(),
            "replicate_deletes": true,
            "actionable": {"rerun_fixes": 0, "rerun_conditional": 0, "needs_manual": 0, "copy_failing": 0},
            "missing_samples": [], "orphan_samples": [], "mismatch_samples": [],
            "verdict": Verdict::Safe, "verdict_summary": "fine",
        }))
        .unwrap()
    }

    fn rule() -> ReplicationRule {
        serde_yaml::from_str(
            "name: r\nsource: { bucket: releases }\ndestination: { bucket: downloads }",
        )
        .unwrap()
    }

    fn run(status: RunStatus, phase: &str) -> JobRun {
        let mut r = JobRun::oneoff_for_test(KIND, "releases", status, phase);
        r.params = Some(r#"{"rule":"r","scope":"unresolved"}"#.into());
        r.counters.processed = 3;
        r.counters.total = Some(9);
        r.note = Some("why".into());
        r
    }

    #[test]
    fn the_kind_word_is_the_kind() {
        assert_eq!(crate::jobs::Kind::Verify.as_str(), KIND);
        assert_eq!(
            parse_params(Some(r#"{"rule":"r"}"#)).unwrap().scope,
            VerifyScope::All
        );
        assert!(parse_params(Some(r#"{"rule":"r","scope":"every"}"#)).is_err());
        assert!(parse_params(Some(r#"{"rule":"r","x":1}"#)).is_err());
    }

    #[test]
    fn recheck_base_refusals() {
        let r = rule();
        assert!(recheck_base(None, &r)
            .unwrap_err()
            .contains("run a full audit"));
        assert!(recheck_base(Some(&outcome(4, &[])), &r)
            .unwrap_err()
            .contains("nothing to re-check"));
        let mut lost = outcome(4, &[]);
        lost.unresolved = 2;
        assert!(recheck_base(Some(&lost), &r)
            .unwrap_err()
            .contains("did not keep the list"));
        let mut moved = outcome(4, &["k"]);
        moved.dest_bucket = "elsewhere".into();
        assert!(recheck_base(Some(&moved), &r)
            .unwrap_err()
            .contains("buckets changed"));
        assert_eq!(
            recheck_base(Some(&outcome(4, &["k"])), &r)
                .unwrap()
                .unresolved_keys
                .len(),
            1
        );
    }

    /// While a run is active the kept result is the PREVIOUS one (shown
    /// dimmed); once it ended it is the result.
    #[test]
    fn the_kept_result_is_previous_while_a_run_is_active() {
        let kept = || Some((outcome(4, &[]), 50));
        let idle = verify_view(None, kept());
        assert_eq!(idle.status, "idle");
        assert_eq!(idle.outcome.map(|o| o.matched), Some(4));
        assert_eq!(idle.scanned_at, Some(50));
        assert!(idle.previous_outcome.is_none() && idle.job_id.is_none());

        for st in [RunStatus::Queued, RunStatus::Running, RunStatus::Cancelling] {
            let v = verify_view(Some(&run(st, "reading")), kept());
            assert!(v.outcome.is_none() && v.scanned_at.is_none(), "{st}");
            assert_eq!(v.previous_outcome.map(|o| o.matched), Some(4), "{st}");
            assert_eq!(v.previous_scanned_at, Some(50));
            assert_eq!(v.phase, Some(ParityPhase::Reading));
            assert_eq!((v.progress_scanned, v.progress_total), (3, 9));
            assert_eq!(v.scope, Some(VerifyScope::Unresolved));
            assert_eq!(v.job_id, Some(1));
        }
        for st in [
            RunStatus::Completed,
            RunStatus::Failed,
            RunStatus::Cancelled,
        ] {
            let v = verify_view(Some(&run(st, "reading")), kept());
            assert_eq!(v.status, st.as_str());
            assert_eq!(v.outcome.map(|o| o.matched), Some(4), "{st}");
            assert!(v.previous_outcome.is_none() && v.phase.is_none(), "{st}");
            assert_eq!((v.progress_scanned, v.progress_total), (0, 0));
            assert_eq!(v.error.is_some(), st == RunStatus::Failed, "{st}");
        }
    }

    #[test]
    fn a_completed_verify_counts_compared_matched_and_unread() {
        let c = result_counters(&outcome(4, &["a", "b"]));
        assert_eq!(
            (c.total, c.processed, c.skipped, c.failed),
            (Some(6), 4, 2, 0)
        );
    }
}
