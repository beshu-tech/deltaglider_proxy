// SPDX-License-Identifier: BUSL-1.1

//! Unified jobs API — ONE read+action surface over the three job
//! subsystems (replication rules, lifecycle rules, maintenance one-offs).
//!
//! The operator-facing model is a single concept: a **job** with a kind
//! (`replication` / `lifecycle` / `reencrypt` / `migrate`), a scope, a
//! trigger (`continuous` / `scheduled` / `oneoff`), one status vocabulary,
//! progress, runs, and failures. Per-kind action semantics stay in the
//! per-subsystem handlers; this module routes to them by job id.
//!
//! Routes (admin tier unless noted):
//! - `GET  /_/api/admin/jobs` — every job, one row shape.
//! - `GET  /_/api/admin/jobs/:id/runs` · `GET …/failures`
//! - `POST /_/api/admin/jobs/:id/{pause,resume,run-now,preview,cancel}`
//! - `POST /_/api/admin/jobs` `{kind, params}` — start a one-off job
//!   (`job_start.rs`; browser-session tier, an admin kind needs an admin).
//! - `GET  /_/api/admin/jobs/bucket/:bucket` — SESSION-LIGHT (browser
//!   busy banner; non-admin sessions included).
//!
//! Job ids are `"<subsystem>:<key>"` — `replication:<rule>`,
//! `lifecycle:<rule>`, `maintenance:<row-id>`. The id names the
//! SUBSYSTEM (stable even as maintenance grows more kinds); `kind` is
//! reported separately.

use super::extract::AdminPath;
use crate::api::admin::extract::AdminQuery;
use crate::coordination::CoordinationLease;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use super::{AdminError, AdminState};
use crate::config_db::job_store::{current_unix_seconds, JobFailure, JobRun, RuleKind, RunStatus};
use crate::jobs::{Action, Kind};
use crate::maintenance::migrate;

// ─────────────────────────── pure decision logic ───────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobSubsystem {
    Replication,
    Lifecycle,
    Maintenance,
}

/// Parse `"replication:nightly"` / `"lifecycle:expire"` /
/// `"maintenance:42"` (the numeric key is validated for maintenance).
pub fn parse_job_id(id: &str) -> Option<(JobSubsystem, &str)> {
    let (sub, key) = id.split_once(':')?;
    if key.is_empty() {
        return None;
    }
    match sub {
        "replication" => Some((JobSubsystem::Replication, key)),
        "lifecycle" => Some((JobSubsystem::Lifecycle, key)),
        "maintenance" => key
            .parse::<i64>()
            .ok()
            .map(|_| (JobSubsystem::Maintenance, key)),
        _ => None,
    }
}

/// PURE: the status of a rule's Jobs row: its newest run's status
/// ([`RunStatus`]), `idle` when it never ran, and `deferred` when a gate holds
/// a rule that is otherwise idle.
pub fn rule_row_status(newest_run: Option<RunStatus>, held_by_gate: bool) -> &'static str {
    match newest_run {
        Some(s) => s.as_str(),
        None if held_by_gate => RunStatus::Deferred.as_str(),
        None => "idle",
    }
}

/// The kinds of a subsystem's jobs (a one-off row names its own kind).
fn kinds_of(sub: JobSubsystem) -> &'static [Kind] {
    match sub {
        JobSubsystem::Replication => &[Kind::Replication],
        JobSubsystem::Lifecycle => &[Kind::Lifecycle],
        JobSubsystem::Maintenance => &[
            Kind::Reencrypt,
            Kind::Migrate,
            Kind::Backfill,
            Kind::Delete,
            Kind::Copy,
            Kind::Move,
            Kind::Verify,
            Kind::Scan,
        ],
    }
}

impl JobSubsystem {
    /// The rule kind of the subsystem; `None` for the one-offs.
    fn rule_kind(self) -> Option<RuleKind> {
        match self {
            Self::Replication => Some(RuleKind::Replication),
            Self::Lifecycle => Some(RuleKind::Lifecycle),
            Self::Maintenance => None,
        }
    }
}

/// What each subsystem's jobs support: their kind's capabilities (every
/// one-off kind has the same).
pub fn supported_actions(sub: JobSubsystem) -> &'static [Action] {
    kinds_of(sub)[0].caps()
}

/// The handler of an action on a job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    ReplicationPause,
    ReplicationResume,
    ReplicationRunNow,
    ReplicationKill,
    LifecyclePause,
    LifecycleResume,
    LifecycleRunNow,
    LifecyclePreview,
    LifecycleKill,
    RuleDelete,
    OneoffCancel,
    OneoffDelete,
}

/// PURE: the handler of `action` on a job of `sub`; `None` exactly when the
/// subsystem's kinds do not offer it (test `every_capability_has_a_route`).
fn route(sub: JobSubsystem, action: Action) -> Option<Route> {
    use Action as A;
    use JobSubsystem as S;
    Some(match (sub, action) {
        (S::Replication, A::Pause) => Route::ReplicationPause,
        (S::Replication, A::Resume) => Route::ReplicationResume,
        (S::Replication, A::RunNow) => Route::ReplicationRunNow,
        (S::Replication, A::Kill) => Route::ReplicationKill,
        (S::Lifecycle, A::Pause) => Route::LifecyclePause,
        (S::Lifecycle, A::Resume) => Route::LifecycleResume,
        (S::Lifecycle, A::RunNow) => Route::LifecycleRunNow,
        (S::Lifecycle, A::Preview) => Route::LifecyclePreview,
        (S::Lifecycle, A::Kill) => Route::LifecycleKill,
        (S::Replication | S::Lifecycle, A::Delete) => Route::RuleDelete,
        (S::Maintenance, A::Cancel) => Route::OneoffCancel,
        (S::Maintenance, A::Delete) => Route::OneoffDelete,
        _ => return None,
    })
}

// ─────────────────────────── response shapes ───────────────────────────

#[derive(Debug, Serialize)]
pub struct JobScope {
    pub bucket: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// The prefix inside `target` that a rule writes under.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_prefix: Option<String>,
}

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct JobProgress {
    pub processed: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<i64>,
    pub bytes: i64,
    pub failed: i64,
    pub skipped: i64,
    /// Objects the job deleted (replication mirror deletes).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deleted: Option<i64>,
    /// Lifecycle: of `skipped`, the objects an include/exclude glob keeps
    /// out of the rule. `None` when the run did not store the split.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub excluded: Option<i64>,
    /// Lifecycle: of `skipped`, the objects not old enough yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_due: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct JobLifetime {
    pub objects: i64,
    pub bytes: i64,
}

/// The job that a waiting job queues behind (`waiting_for` of a job row).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct JobWaitsFor {
    pub id: String,
    pub kind: String,
}

/// The blocker of each queued one-off in a set of runs, by run id.
pub(super) type Blockers = std::collections::HashMap<i64, JobRun>;

/// Pure read: the job that each queued one-off of a held kind waits behind.
pub(super) fn blockers_of(
    db: &crate::config_db::JobsDb,
    runs: &[JobRun],
) -> Result<Blockers, crate::config_db::ConfigDbError> {
    let mut out = Blockers::new();
    for r in runs {
        if let Some(b) = db.jobs().oneoff_blocker(r)? {
            out.insert(r.id, b);
        }
    }
    Ok(out)
}

#[derive(Debug, Serialize)]
pub struct JobView {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub scope: JobScope,
    pub trigger: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paused: Option<bool>,
    /// A [`RunStatus`] word, or `idle` (a rule that never ran).
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub percent: Option<u8>,
    pub progress: JobProgress,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lifetime: Option<JobLifetime>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_run_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_due_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// Failures recorded for the latest run (the ring may keep fewer).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed_total: Option<i64>,
    /// A queued one-off does not start before this time (unix seconds).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_before: Option<i64>,
    /// The job that this queued one-off waits behind on the one-at-a-time lane.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_for: Option<JobWaitsFor>,
    /// The run that the status and the progress are of: the newest run of a
    /// rule. A kill names it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<i64>,
    /// This active run goes on although its rule is paused: run-now started
    /// it on a paused rule.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pause_waived: bool,
    /// Active runs of this rule on other proxy instances, as they reported
    /// them to the coordination bucket.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub peer_runs: Vec<crate::coordination::peers::PeerRun>,
    pub detail: serde_json::Value,
}

#[derive(Debug, Serialize)]
pub struct JobsOverview {
    pub workers: serde_json::Value,
    pub jobs: Vec<JobView>,
    /// Finished one-off jobs older than the ones listed (`GET /jobs/:id`
    /// still answers for them). Omitted when 0.
    #[serde(skip_serializing_if = "is_zero")]
    pub older_oneoffs: i64,
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

/// Unified run entry. Maintenance jobs synthesize ONE run from the job
/// row (a one-off job IS its run) so the frontend loop stays uniform.
#[derive(Debug, Serialize)]
pub struct JobRunEntry {
    pub id: i64,
    pub triggered_by: String,
    pub started_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<i64>,
    pub status: RunStatus,
    pub objects_scanned: i64,
    pub objects_processed: i64,
    pub objects_skipped: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub objects_deleted: Option<i64>,
    pub bytes: i64,
    pub errors: i64,
    /// Objects that shipped their `.delta` verbatim on the fast path
    /// (replication only; 0 for other subsystems). The rest = copied −
    /// delta_passthrough. Egress saved = Σ(logical − delta).
    pub delta_passthrough: i64,
    pub bytes_egress_saved: i64,
    /// Objects decompressed + re-stored (recompress/re-encrypt). Straight
    /// passthrough = copied − delta_passthrough − reconstructed.
    pub reconstructed: i64,
    /// Re-encrypt only: of `objects_skipped`, the objects that a client
    /// wrote after the job read them (`skipped_changed`); each keeps the
    /// client's version.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub objects_skipped_changed: Option<i64>,
    /// Re-encrypt only: of `objects_processed`, the objects whose seal
    /// opened at a `previous_locations` bucket and that the job sealed for
    /// the current one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub objects_relocated: Option<i64>,
}

/// Unified failure entry — field union; `object_key` is always set
/// (replication mirrors its source_key into it).
#[derive(Debug, Serialize)]
pub struct JobFailureEntry {
    pub id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<i64>,
    pub occurred_at: i64,
    pub object_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bucket: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dest_key: Option<String>,
    /// The bucket of `dest_key`, when the job writes into another one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dest_bucket: Option<String>,
    pub error: String,
    /// What recorded the failure: `run` (a run of the rule) or `event` (the
    /// event-driven path, which copies between runs). Replication only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger: Option<&'static str>,
}

/// The scope of a replication rule: its source, and its destination bucket.
pub(super) fn replication_scope(rule: &crate::config_sections::ReplicationRule) -> JobScope {
    JobScope {
        bucket: rule.source.bucket.clone(),
        prefix: (!rule.source.prefix.is_empty()).then(|| rule.source.prefix.clone()),
        target: Some(rule.destination.bucket.clone()),
        target_prefix: (!rule.destination.prefix.is_empty())
            .then(|| rule.destination.prefix.clone()),
    }
}

/// The scope of a lifecycle rule: its bucket and prefix, and where a
/// transition moves objects.
pub(super) fn lifecycle_scope(rule: &crate::config_sections::LifecycleRule) -> JobScope {
    JobScope {
        bucket: rule.bucket.clone(),
        prefix: (!rule.prefix.is_empty()).then(|| rule.prefix.clone()),
        target: match &rule.action {
            crate::config_sections::LifecycleAction::Transition(t) => {
                Some(t.destination.bucket.clone())
            }
            _ => None,
        },
        target_prefix: match &rule.action {
            crate::config_sections::LifecycleAction::Transition(t) => {
                (!t.destination.prefix.is_empty()).then(|| t.destination.prefix.clone())
            }
            _ => None,
        },
    }
}

/// PURE: the live progress of a replication rule's row, from its newest run
/// (its counters are written at each checkpoint while it runs). No run yet:
/// zeros. `bytes` is the logical size of the objects copied.
pub(super) fn replication_row_progress(run: Option<&JobRun>) -> JobProgress {
    match run {
        None => JobProgress::default(),
        Some(r) => JobProgress {
            processed: r.counters.processed,
            total: None,
            bytes: r.counters.bytes,
            failed: r.counters.failed,
            skipped: r.counters.skipped,
            deleted: Some(r.counters.deleted),
            excluded: None,
            not_due: None,
        },
    }
}

pub(super) fn maintenance_job_view(j: &JobRun, blocker: Option<&JobRun>) -> JobView {
    let percent = crate::maintenance::display_percent(j);
    let (target, mut detail) = match (j.kind.as_str(), j.params.as_deref()) {
        ("migrate", Some(p)) => match migrate::parse_params(p) {
            Ok(mp) => (
                Some(mp.target_backend.clone()),
                serde_json::json!({
                    "target_backend": mp.target_backend,
                    "from_backend": mp.from_backend,
                    "delete_source": mp.delete_source,
                    "target": mp.target.as_str(),
                }),
            ),
            Err(_) => (None, serde_json::json!({})),
        },
        ("backfill-metadata", Some(p)) => match crate::maintenance::backfill::parse_params(p) {
            Ok(bp) => (
                None,
                serde_json::json!({ "refresh_last_modified": bp.refresh_last_modified }),
            ),
            Err(_) => (None, serde_json::json!({})),
        },
        (crate::maintenance::delete::KIND, Some(p)) => {
            match crate::maintenance::delete::parse_params(p) {
                // The folders by name; the objects selected directly by count
                // (up to 10,000 of them).
                Ok(dp) => (
                    None,
                    serde_json::json!({ "prefixes": dp.prefixes, "objects": dp.keys.len() }),
                ),
                Err(_) => (None, serde_json::json!({})),
            }
        }
        (crate::maintenance::bulk_copy::COPY | crate::maintenance::bulk_copy::MOVE, Some(p)) => {
            match crate::maintenance::bulk_copy::parse_params(p) {
                // The destination by name; the items by count (up to 10,000).
                Ok(tp) => (
                    Some(tp.dest_bucket.clone()),
                    serde_json::json!({
                        "dest_bucket": tp.dest_bucket,
                        "dest_prefix": tp.dest_prefix,
                        "objects": tp.items.len(),
                        "no_overwrite": tp.no_overwrite,
                        "in_place": j.counters.in_place,
                    }),
                ),
                Err(_) => (None, serde_json::json!({})),
            }
        }
        (crate::replication::verify::KIND, p) => {
            match crate::replication::verify::parse_params(p) {
                Ok(vp) => (
                    None,
                    serde_json::json!({ "rule": vp.rule, "scope": vp.scope }),
                ),
                Err(_) => (None, serde_json::json!({})),
            }
        }
        (super::bucket_scan::KIND, p) => match super::bucket_scan::parse_params(p) {
            Ok(sp) => (None, serde_json::json!({ "what": sp.what })),
            Err(_) => (None, serde_json::json!({})),
        },
        _ => (None, serde_json::json!({})),
    };
    if j.kind == "reencrypt" {
        // The objects that the job sealed for the current bucket name.
        detail["relocated"] = j.counters.relocated.into();
    }
    if j.counters.deferred > 0 {
        // Items whose budget stayed busy: a later run does them.
        detail["deferred"] = j.counters.deferred.into();
    }
    // A verify is named after its rule; every other one-off after its bucket.
    let name = detail
        .get("rule")
        .and_then(|r| r.as_str())
        .map_or_else(|| j.bucket.clone(), str::to_string);
    JobView {
        id: format!("maintenance:{}", j.id),
        kind: j.kind.clone(),
        name,
        scope: JobScope {
            bucket: j.bucket.clone(),
            prefix: None,
            target,
            target_prefix: None,
        },
        trigger: "oneoff",
        enabled: None,
        paused: None,
        status: j.status.as_str(),
        phase: maintenance_phase(j),
        percent,
        progress: JobProgress {
            processed: j.counters.processed,
            total: crate::maintenance::live::total_of(j),
            bytes: j.counters.bytes,
            failed: j.counters.failed,
            skipped: j.counters.skipped,
            deleted: (j.kind == crate::maintenance::bulk_copy::MOVE).then_some(j.counters.deleted),
            excluded: None,
            not_due: None,
        },
        lifetime: None,
        last_run_at: None,
        next_due_at: None,
        created_at: Some(j.created_at),
        started_at: j.started_at,
        finished_at: j.finished_at,
        last_error: j.note.clone(),
        // A one-off job is its one run: every failed object of it.
        failed_total: Some(j.counters.failed),
        not_before: j.not_before(),
        waiting_for: blocker.map(|b| JobWaitsFor {
            id: format!("maintenance:{}", b.id),
            kind: b.kind.clone(),
        }),
        run_id: None,
        pause_waived: false,
        peer_runs: Vec::new(),
        detail,
    }
}

/// The Jobs row of a lifecycle rule. `progress` is its newest run's
/// counters (a running run writes them as it goes).
fn lifecycle_job_view(
    db: &crate::config_db::JobsDb,
    rule: &crate::config_sections::LifecycleRule,
    lc_cfg: &crate::config_sections::LifecycleConfig,
) -> JobView {
    let st = db
        .jobs()
        .rule_state(RuleKind::Lifecycle, &rule.name)
        .ok()
        .flatten();
    let deferred = crate::jobs::deferral::get(RuleKind::Lifecycle, &rule.name);
    let status = rule_row_status(st.as_ref().and_then(|s| s.last_status), deferred.is_some());
    let latest = db
        .jobs()
        .rule_recent_runs(RuleKind::Lifecycle, &rule.name, 1)
        .ok()
        .and_then(|mut runs| runs.pop());
    let progress = match &latest {
        Some(r) => lifecycle_record_progress(r),
        None => JobProgress {
            deleted: Some(0),
            ..JobProgress::default()
        },
    };
    // The latest run's last failure, so a failed row says why.
    let (last_error, failed_total) = match &latest {
        Some(r) if r.counters.failed > 0 => (
            db.jobs()
                .rule_failures(RuleKind::Lifecycle, &rule.name, Some(r.id), 1)
                .ok()
                .and_then(|f| f.into_iter().next())
                .map(|f| lifecycle_failure_text(&f.object_key, &f.error)),
            Some(r.counters.failed),
        ),
        _ => (None, None),
    };
    let started_at = latest.as_ref().and_then(|r| r.started_at);
    JobView {
        id: format!("lifecycle:{}", rule.name),
        kind: "lifecycle".into(),
        name: rule.name.clone(),
        scope: lifecycle_scope(rule),
        trigger: "scheduled",
        enabled: Some(rule.enabled),
        paused: Some(st.as_ref().map(|s| s.paused).unwrap_or(false)),
        status,
        phase: None,
        percent: None,
        progress,
        lifetime: Some(JobLifetime {
            objects: st.as_ref().map(|s| s.objects_lifetime).unwrap_or(0),
            bytes: st.as_ref().map(|s| s.bytes_lifetime).unwrap_or(0),
        }),
        last_run_at: st.as_ref().and_then(|s| s.last_run_at),
        next_due_at: st.as_ref().map(|s| s.next_due_at),
        created_at: None,
        started_at,
        finished_at: latest.as_ref().and_then(|r| r.finished_at),
        last_error,
        failed_total,
        not_before: None,
        waiting_for: None,
        run_id: latest.as_ref().map(|r| r.id),
        pause_waived: latest.as_ref().is_some_and(JobRun::pause_waived),
        peer_runs: Vec::new(),
        detail: serde_json::json!({
            "action": rule.action.kind(),
            "expire_after": rule.expire_after,
            "retain_count": match &rule.action {
                crate::config_sections::LifecycleAction::RetainNewest(a) => Some(a.count),
                _ => None,
            },
            "delete_source_after_success": match &rule.action {
                crate::config_sections::LifecycleAction::Transition(t) => {
                    Some(t.delete_source_after_success)
                }
                _ => None,
            },
            "include_globs": rule.include_globs,
            "exclude_globs": rule.exclude_globs,
            // How often the rule runs: `next_due_at` is the end of its
            // last run plus this.
            "tick_interval": lc_cfg.tick_interval,
            // Why the scheduler did not run the due rule (a maintenance
            // job, or an unhealthy backend); absent when nothing holds it.
            "deferred": deferred,
        }),
    }
}

/// One lifecycle run entry: the shared shape, plus `objects_deleted`,
/// `objects_moved`, `objects_copied`, `objects_excluded` and
/// `objects_not_due`.
fn lifecycle_run_entry(r: JobRun) -> serde_json::Value {
    let c = r.counters;
    // A run that has not stored its counters yet: unknown, not 0.
    let known = r.counters_written;
    let entry = JobRunEntry {
        id: r.id,
        triggered_by: r.origin,
        started_at: r.started_at.unwrap_or(r.created_at),
        finished_at: r.finished_at,
        status: r.status,
        objects_scanned: c.scanned,
        objects_processed: c.processed,
        objects_skipped: c.skipped,
        objects_deleted: known.then_some(c.deleted),
        bytes: c.bytes,
        errors: c.failed,
        delta_passthrough: 0,
        bytes_egress_saved: 0,
        reconstructed: 0,
        objects_skipped_changed: None,
        objects_relocated: None,
    };
    let mut v = serde_json::to_value(entry).unwrap_or_default();
    if let (true, Some(obj)) = (known, v.as_object_mut()) {
        obj.insert("objects_moved".into(), c.moved.into());
        obj.insert("objects_copied".into(), c.copied.into());
        obj.insert("objects_excluded".into(), c.excluded.into());
        obj.insert("objects_not_due".into(), c.not_due.into());
    }
    v
}

/// The progress of a lifecycle run from its row. A run that has not stored
/// its counters yet has no `excluded` / `not_due`.
pub(super) fn lifecycle_record_progress(r: &JobRun) -> JobProgress {
    let known = r.counters_written;
    JobProgress {
        processed: r.counters.processed,
        total: None,
        bytes: r.counters.bytes,
        failed: r.counters.failed,
        skipped: r.counters.skipped,
        deleted: Some(r.counters.deleted),
        excluded: known.then_some(r.counters.excluded),
        not_due: known.then_some(r.counters.not_due),
    }
}

/// A lifecycle failure as one line: the key, then the error.
fn lifecycle_failure_text(key: &str, error: &str) -> String {
    if key.is_empty() {
        error.to_string()
    } else {
        format!("{key}: {error}")
    }
}

/// The phase a one-off row reports: the phase it is in while active, the
/// phase it stopped in when it failed or was cancelled, none once it
/// completed (a finished migrate read "Phase: cleanup").
fn maintenance_phase(j: &JobRun) -> Option<String> {
    match j.status {
        RunStatus::Completed => None,
        _ => Some(j.phase.clone()),
    }
}

/// A one-off job IS its run: the one run entry of `GET /jobs/:id/runs`.
/// Scanned counts every object the job reached, failed ones included.
fn maintenance_run_entry(job: &JobRun) -> JobRunEntry {
    JobRunEntry {
        id: job.id,
        triggered_by: job.starter_name().to_string(),
        started_at: job.started_at.unwrap_or(job.created_at),
        finished_at: job.finished_at,
        status: job.status,
        objects_scanned: job.counters.processed + job.counters.skipped + job.counters.failed,
        objects_processed: job.counters.processed,
        objects_skipped: job.counters.skipped,
        objects_deleted: None,
        bytes: job.counters.bytes,
        errors: job.counters.failed,
        delta_passthrough: 0,
        bytes_egress_saved: 0,
        reconstructed: 0,
        objects_skipped_changed: (job.kind == "reencrypt").then_some(job.counters.changed),
        objects_relocated: (job.kind == "reencrypt").then_some(job.counters.relocated),
    }
}

/// The one-off job of `maintenance:<key>`; 404 also for the id of a rule run.
fn oneoff(db: &crate::config_db::JobsDb, key: &str) -> Result<JobRun, AdminError> {
    let id: i64 = key.parse().map_err(|_| not_found())?;
    db.jobs().oneoff(id)?.ok_or(not_found())
}

/// The bucket that a copy or move job writes into.
fn oneoff_dest_bucket(job: &JobRun) -> Option<String> {
    use crate::maintenance::bulk_copy as bc;
    if ![bc::COPY, bc::MOVE].contains(&job.kind.as_str()) {
        return None;
    }
    let params = bc::parse_params(job.params.as_deref()?).ok()?;
    Some(params.dest_bucket)
}

/// PURE: one failure of a one-off. The row's `detail` is the destination key
/// of a copy or move, and the source key of a verify (whose `object_key` is
/// the key on the destination, so its `bucket` is not known here).
fn oneoff_failure_entry(job: &JobRun, dest_bucket: Option<&str>, f: JobFailure) -> JobFailureEntry {
    use crate::maintenance::bulk_copy as bc;
    let verify = job.kind == crate::replication::verify::KIND;
    let transfer = [bc::COPY, bc::MOVE].contains(&job.kind.as_str());
    JobFailureEntry {
        id: f.id,
        run_id: None,
        occurred_at: f.at,
        bucket: (!verify).then(|| job.bucket.clone()),
        source_key: if verify {
            f.detail.clone()
        } else {
            transfer.then(|| f.object_key.clone())
        },
        dest_key: if verify {
            Some(f.object_key.clone())
        } else {
            f.detail.filter(|_| transfer)
        },
        dest_bucket: dest_bucket.map(str::to_string),
        object_key: f.object_key,
        error: f.error,
        trigger: None,
    }
}

/// One-off rows that `GET /jobs` lists: every active one and this many of
/// the newest. The answer counts the older ones it leaves out.
const ONEOFF_LIST_LIMIT: usize = 200;

// ─────────────────────────── handlers ───────────────────────────

/// GET /_/api/admin/jobs
pub async fn list_jobs(
    State(state): State<Arc<AdminState>>,
) -> Result<Json<JobsOverview>, AdminError> {
    let cfg = state.config.read().await;
    let repl_cfg = cfg.replication.clone();
    let lc_cfg = cfg.lifecycle.clone();
    drop(cfg);

    let mut jobs: Vec<JobView> = Vec::new();
    let mut last_event_applied_at: Option<i64> = None;
    let mut older_oneoffs = 0i64;

    if let Some(db) = state.jobs_db.as_ref() {
        let db = db.lock().await;

        for rule in &repl_cfg.rules {
            // Read-only: absent state rows render as defaults below.
            // ensure_state belongs to the scheduler/run paths — doing it
            // here would put N writes behind every 2s UI poll.
            let st = db
                .jobs()
                .rule_state(RuleKind::Replication, &rule.name)
                .ok()
                .flatten();
            // The newest run: its status (a kill shows `cancelling` at once),
            // its live counters (written at each checkpoint) and its failures.
            let latest = db
                .jobs()
                .rule_latest_run(RuleKind::Replication, &rule.name)
                .ok()
                .flatten();
            let (failed_total, last_error) = match latest.as_ref() {
                Some(r) => db
                    .jobs()
                    .rule_run_failure_summary(RuleKind::Replication, &rule.name, r.id)
                    .unwrap_or((0, None)),
                None => (0, None),
            };
            let events = crate::replication::event_consumer::event_activity(&rule.name);
            // Why the rule does not write now (its destination refuses
            // writes, or a backend is gated): `deferred`, not `idle`.
            let deferred = crate::replication::deferral::deferred(&rule.name);
            let status = rule_row_status(latest.as_ref().map(|r| r.status), deferred.is_some());
            jobs.push(JobView {
                id: format!("replication:{}", rule.name),
                kind: "replication".into(),
                name: rule.name.clone(),
                scope: replication_scope(rule),
                trigger: "continuous",
                enabled: Some(rule.enabled),
                paused: Some(st.as_ref().map(|s| s.paused).unwrap_or(false)),
                status,
                phase: None,
                percent: None,
                progress: replication_row_progress(latest.as_ref()),
                lifetime: Some(JobLifetime {
                    objects: st.as_ref().map(|s| s.objects_lifetime).unwrap_or(0),
                    bytes: st.as_ref().map(|s| s.bytes_lifetime).unwrap_or(0),
                }),
                last_run_at: st.as_ref().and_then(|s| s.last_run_at),
                next_due_at: st.as_ref().map(|s| s.next_due_at),
                created_at: None,
                started_at: latest.as_ref().and_then(|r| r.started_at),
                finished_at: latest.as_ref().and_then(|r| r.finished_at),
                last_error,
                failed_total: Some(failed_total),
                not_before: None,
                waiting_for: None,
                run_id: latest.as_ref().map(|r| r.id),
                pause_waived: latest.as_ref().is_some_and(JobRun::pause_waived),
                peer_runs: Vec::new(),
                detail: serde_json::json!({
                    "interval": rule.interval,
                    "destination_prefix": rule.destination.prefix,
                    "deferred": deferred,
                    // What the event-driven path did between runs, since the
                    // proxy started (node-local): copies and deletes it
                    // applied, its failures, and when it last applied one.
                    "last_event_applied_at": events.as_ref().and_then(|e| e.last_applied_at),
                    "events": events,
                    // Live "currently copying" objects (largest first, top 3)
                    // so a slow-moving counter is explained in the UI — a
                    // 4 GB tarball at 10 MB/s is work, not a hang.
                    "in_flight": crate::replication::worker::inflight_snapshot(&rule.name)
                        .into_iter()
                        .take(3)
                        .collect::<Vec<_>>(),
                    // Live walk progress ("scanning ror/builds/… · 1,234 dirs
                    // done · 87 pending") for a running reconcile; absent when
                    // no walk is running. dirs_pending is NOT a percent basis
                    // (it grows-then-drains during tree discovery) — the UI
                    // shows it as an activity indicator, not a progress %.
                    "walk": crate::replication::worker::walk_snapshot(&rule.name)
                        .map(|w| serde_json::json!({
                            "dirs_completed": w.dirs_completed,
                            "dirs_pending": w.dirs_pending,
                            "scanning": w.scanning,
                        })),
                }),
            });
        }

        for rule in &lc_cfg.rules {
            jobs.push(lifecycle_job_view(&db, rule, &lc_cfg));
        }

        let oneoffs = db.jobs().oneoff_list(ONEOFF_LIST_LIMIT)?;
        older_oneoffs = (db.jobs().oneoff_count()? - oneoffs.len() as i64).max(0);
        let blockers = blockers_of(&db, &oneoffs)?;
        for j in &oneoffs {
            jobs.push(maintenance_job_view(j, blockers.get(&j.id)));
        }

        last_event_applied_at = db
            .listener_cursor_load_full(crate::replication::event_consumer::REPLICATION_LISTENER)
            .ok()
            .flatten()
            .map(|c| c.updated_at);
    }
    if let Some(peers) = state.job_plane.as_ref().and_then(|p| p.peers.as_ref()) {
        for j in &mut jobs {
            if let Some(kind) = RuleKind::parse(&j.kind) {
                j.peer_runs = peers.runs_of(kind, &j.name);
            }
        }
    }

    Ok(Json(JobsOverview {
        workers: serde_json::json!({
            "replication": {
                "enabled": repl_cfg.enabled,
                "tick_interval": repl_cfg.tick_interval,
                "last_event_applied_at": last_event_applied_at,
            },
            "lifecycle": {
                "enabled": lc_cfg.enabled,
                "tick_interval": lc_cfg.tick_interval,
            },
        }),
        jobs,
        older_oneoffs,
    }))
}

/// GET /_/api/admin/jobs/:id — one job row. The list carries the most
/// recent one-offs only, so a link to an older one-off reads it here. A
/// one-off and a rule run (`<rule job id>#<run id>`) answer as in
/// `GET /jobs/runs`, with their origin.
pub async fn get_job(
    AdminPath(id): AdminPath<String>,
    State(state): State<Arc<AdminState>>,
) -> Result<Response, AdminError> {
    use super::job_runs::run_view;
    let (sub, key) = parse_job_id(&id).ok_or(not_found())?;
    let Some(kind) = sub.rule_kind() else {
        let db = state
            .jobs_db
            .as_ref()
            .ok_or_else(AdminError::no_jobs_db)?
            .lock()
            .await;
        let run = oneoff(&db, key)?;
        let blockers = blockers_of(&db, std::slice::from_ref(&run))?;
        let view = run_view(run, &[], &[], &blockers).ok_or(not_found())?;
        return Ok(Json(view).into_response());
    };
    // A rule name holds no `#`.
    if let Some((rule, run)) = key.split_once('#') {
        let run_id: i64 = run.parse().map_err(|_| not_found())?;
        let (repl, lc) = {
            let cfg = state.config.read().await;
            (cfg.replication.rules.clone(), cfg.lifecycle.rules.clone())
        };
        let run = state
            .jobs_db
            .as_ref()
            .ok_or_else(AdminError::no_jobs_db)?
            .lock()
            .await
            .jobs()
            .run(run_id)?
            .filter(|r| r.kind == kind.as_str() && r.rule.as_deref() == Some(rule))
            .ok_or(not_found())?;
        let view = run_view(run, &repl, &lc, &Blockers::new()).ok_or(not_found())?;
        return Ok(Json(view).into_response());
    }
    // A rule row is built from config + state exactly as the list builds it.
    let Json(all) = list_jobs(State(state)).await?;
    all.jobs
        .into_iter()
        .find(|j| j.id == id)
        .map(|j| Json(j).into_response())
        .ok_or(not_found())
}

/// Options of a job action. `fresh` (preview): never answer from a walk
/// that already ended.
#[derive(Debug, Default, Deserialize)]
pub struct ActionQuery {
    #[serde(default)]
    pub fresh: bool,
    /// `kill`: the run to stop (required).
    pub run_id: Option<i64>,
    /// `kill`: the proxy instance of the run, from `peer_runs`; absent: the
    /// one that answers.
    pub instance: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct RuleRunsQuery {
    pub limit: Option<u32>,
    /// Only runs with a lower id: the `next_before` of the page before.
    pub before: Option<i64>,
}

/// GET /_/api/admin/jobs/:id/verify — the newest verify run of a
/// replication rule and its kept result (`replication::verify::VerifyView`).
/// A verify starts at `POST /jobs` and stops like every one-off run.
pub async fn job_verify_status(
    AdminPath(id): AdminPath<String>,
    State(state): State<Arc<AdminState>>,
) -> Result<Json<serde_json::Value>, AdminError> {
    let (sub, key) = parse_job_id(&id).ok_or(not_found())?;
    if sub != JobSubsystem::Replication {
        return Err(not_found());
    }
    let resp = super::replication::verify_status(state, key.to_string()).await?;
    Ok(Json(serde_json::to_value(resp).map_err(internal)?))
}

/// GET /_/api/admin/jobs/:id/preview — the progress of the preview walk of a
/// lifecycle rule that runs now (`running: false` when none runs). The GUI
/// polls it while its `POST …/preview` waits. No walk is started.
pub async fn job_preview_status(
    AdminPath(id): AdminPath<String>,
    State(state): State<Arc<AdminState>>,
) -> Result<Json<crate::lifecycle::PreviewStatus>, AdminError> {
    let (sub, key) = parse_job_id(&id).ok_or(not_found())?;
    if sub != JobSubsystem::Lifecycle {
        return Err(not_found());
    }
    let known = {
        let cfg = state.config.read().await;
        cfg.lifecycle.rules.iter().any(|r| r.name == key)
    };
    if !known {
        return Err(AdminError::gone(crate::admin_entity::AdminEntity::Rule));
    }
    Ok(Json(crate::lifecycle::preview_status(key)))
}

/// POST /_/api/admin/jobs/:id/preview — the `preview` action. The literal
/// `preview` route carries the GET above, and a literal segment shadows the
/// `:action` param at this path, so it carries this POST too.
pub async fn job_preview(
    AdminPath(id): AdminPath<String>,
    state: State<Arc<AdminState>>,
    query: AdminQuery<ActionQuery>,
    headers: HeaderMap,
) -> Result<Response, AdminError> {
    job_action(
        AdminPath((id, "preview".to_string())),
        state,
        query,
        headers,
    )
    .await
}

/// GET /_/api/admin/jobs/:id/runs — newest first, at most 100 per page;
/// `next_before` is there when older runs follow.
pub async fn job_runs(
    AdminPath(id): AdminPath<String>,
    AdminQuery(q): AdminQuery<RuleRunsQuery>,
    State(state): State<Arc<AdminState>>,
) -> Result<Json<serde_json::Value>, AdminError> {
    let (sub, key) = parse_job_id(&id).ok_or(not_found())?;
    let limit = q.limit.unwrap_or(20).clamp(1, 100);
    let db = state
        .jobs_db
        .as_ref()
        .ok_or_else(AdminError::no_jobs_db)?
        .lock()
        .await;
    let Some(kind) = sub.rule_kind() else {
        let entry = maintenance_run_entry(&oneoff(&db, key)?);
        return Ok(Json(serde_json::json!({ "runs": [entry] })));
    };
    // One more than the page: says whether another page follows.
    let mut rows = db.jobs().rule_runs_before(kind, key, q.before, limit + 1)?;
    drop(db);
    let more = rows.len() > limit as usize;
    rows.truncate(limit as usize);
    let next_before = rows.last().filter(|_| more).map(|r| r.id);
    let runs: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|r| match kind {
            RuleKind::Replication => {
                serde_json::to_value(replication_run_entry(r)).unwrap_or_default()
            }
            // Lifecycle entries carry more than the shared shape (the
            // copy/move split and why objects were skipped).
            RuleKind::Lifecycle => lifecycle_run_entry(r),
        })
        .collect();
    let mut body = serde_json::json!({ "runs": runs });
    if let Some(next) = next_before {
        body["next_before"] = next.into();
    }
    Ok(Json(body))
}

/// One replication run entry.
fn replication_run_entry(r: JobRun) -> JobRunEntry {
    JobRunEntry {
        id: r.id,
        started_at: r.started_at.unwrap_or(r.created_at),
        triggered_by: r.origin,
        finished_at: r.finished_at,
        status: r.status,
        objects_scanned: r.counters.scanned,
        objects_processed: r.counters.processed,
        objects_skipped: r.counters.skipped,
        objects_deleted: Some(r.counters.deleted),
        bytes: r.counters.bytes,
        errors: r.counters.failed,
        delta_passthrough: r.counters.delta_passthrough,
        bytes_egress_saved: r.counters.bytes_egress_saved,
        reconstructed: r.counters.reconstructed,
        objects_skipped_changed: None,
        objects_relocated: None,
    }
}

/// Query of `GET /jobs/:id/failures`: how many, and optionally only the
/// failures of one run of a rule.
#[derive(Debug, Deserialize)]
pub struct FailuresQuery {
    pub limit: Option<u32>,
    pub run_id: Option<i64>,
}

/// GET /_/api/admin/jobs/:id/failures
pub async fn job_failures(
    AdminPath(id): AdminPath<String>,
    AdminQuery(q): AdminQuery<FailuresQuery>,
    State(state): State<Arc<AdminState>>,
) -> Result<Json<serde_json::Value>, AdminError> {
    let (sub, key) = parse_job_id(&id).ok_or(not_found())?;
    let limit = q.limit.unwrap_or(20).clamp(1, 100);
    let db = state
        .jobs_db
        .as_ref()
        .ok_or_else(AdminError::no_jobs_db)?
        .lock()
        .await;
    // How many failures there are in all, so the UI can say "20 most
    // recent of 500".
    let mut total = None;
    let failures: Vec<JobFailureEntry> = match sub {
        JobSubsystem::Replication => db
            .jobs()
            .rule_failures(RuleKind::Replication, key, q.run_id, limit)?
            .into_iter()
            .map(|f| JobFailureEntry {
                id: f.id,
                run_id: f.run_id,
                occurred_at: f.at,
                object_key: f.object_key.clone(),
                bucket: None,
                source_key: Some(f.object_key),
                dest_key: Some(f.detail.unwrap_or_default()),
                dest_bucket: None,
                error: f.error,
                trigger: Some(if f.run_id.is_some() { "run" } else { "event" }),
            })
            .collect(),
        JobSubsystem::Lifecycle => db
            .jobs()
            .rule_failures(RuleKind::Lifecycle, key, q.run_id, limit)?
            .into_iter()
            .map(|f| JobFailureEntry {
                id: f.id,
                run_id: f.run_id,
                occurred_at: f.at,
                object_key: f.object_key,
                bucket: Some(f.detail.unwrap_or_default()),
                source_key: None,
                dest_key: None,
                dest_bucket: None,
                error: f.error,
                trigger: None,
            })
            .collect(),
        JobSubsystem::Maintenance => {
            let job = oneoff(&db, key)?;
            total = Some(job.failure_rows());
            let dest_bucket = oneoff_dest_bucket(&job);
            db.jobs()
                .oneoff_failures(job.id, limit as usize)?
                .into_iter()
                .map(|f| oneoff_failure_entry(&job, dest_bucket.as_deref(), f))
                .collect()
        }
    };
    let total = match (total, sub.rule_kind()) {
        (Some(total), _) => total,
        (None, Some(kind)) => db.jobs().rule_failure_count(kind, key, q.run_id)?,
        (None, None) => 0,
    };
    Ok(Json(
        serde_json::json!({ "failures": failures, "total": total }),
    ))
}

/// POST /_/api/admin/jobs/:id/:action — uniform action dispatch. A 204
/// has no body (source guard `no_content_responses_carry_no_body`).
pub async fn job_action(
    AdminPath((id, action)): AdminPath<(String, String)>,
    State(state): State<Arc<AdminState>>,
    AdminQuery(q): AdminQuery<ActionQuery>,
    headers: HeaderMap,
) -> Result<Response, AdminError> {
    let (sub, key) = parse_job_id(&id).ok_or(not_found())?;
    let action =
        Action::parse(&action).ok_or(AdminError::no_match(format!("unknown action '{action}'")))?;
    let Some(route) = route(sub, action) else {
        let available = supported_actions(sub)
            .iter()
            .map(|a| a.wire_name())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(AdminError::invalid(format!(
            "this action isn't available for this job kind (available: {available})"
        )));
    };
    let name = key.to_string();
    match route {
        Route::ReplicationPause => {
            super::replication::pause(state, name, &headers).await?;
            Ok(StatusCode::NO_CONTENT.into_response())
        }
        Route::ReplicationResume => {
            super::replication::resume(state, name, &headers).await?;
            Ok(StatusCode::NO_CONTENT.into_response())
        }
        Route::ReplicationRunNow => {
            // Background run — returns 202 + the (running) status immediately.
            let (code, resp) = super::replication::run_now(state, name, &headers).await?;
            Ok((code, Json(serde_json::to_value(resp).map_err(internal)?)).into_response())
        }
        Route::LifecyclePause => {
            super::lifecycle::pause(state, name, &headers).await?;
            Ok(StatusCode::NO_CONTENT.into_response())
        }
        Route::LifecycleResume => {
            super::lifecycle::resume(state, name, &headers).await?;
            Ok(StatusCode::NO_CONTENT.into_response())
        }
        Route::LifecycleRunNow => {
            // Background run — returns 202 + the run id immediately.
            let (code, resp) = super::lifecycle::run_now(state, name, &headers).await?;
            Ok((code, Json(serde_json::to_value(resp).map_err(internal)?)).into_response())
        }
        Route::LifecyclePreview => {
            let resp = super::lifecycle::preview(state, name, q.fresh).await?;
            Ok((
                StatusCode::OK,
                Json(serde_json::to_value(resp).map_err(internal)?),
            )
                .into_response())
        }
        Route::OneoffCancel => {
            let job_id: i64 = name.parse().map_err(|_| not_found())?;
            let Json(resp) =
                super::maintenance::cancel_job(State(state), AdminPath(job_id), headers).await?;
            Ok((StatusCode::OK, Json(resp)).into_response())
        }
        Route::OneoffDelete => {
            let job_id: i64 = name.parse().map_err(|_| not_found())?;
            super::maintenance::delete_finished_job(&state, job_id, &headers).await?;
            Ok(StatusCode::NO_CONTENT.into_response())
        }
        Route::RuleDelete => {
            delete_rule(&state, sub, &name, &headers).await?;
            Ok(StatusCode::NO_CONTENT.into_response())
        }
        Route::LifecycleKill => {
            kill_run(
                &state,
                RuleKind::Lifecycle,
                &name,
                q.run_id,
                q.instance.as_deref(),
                &headers,
            )
            .await
        }
        Route::ReplicationKill => {
            kill_run(
                &state,
                RuleKind::Replication,
                &name,
                q.run_id,
                q.instance.as_deref(),
                &headers,
            )
            .await
        }
    }
}

/// Kill run `run_id` of a rule: it stops at its next check and drops its
/// cursor, so the next run starts from the top. The rule keeps its schedule.
/// The id is required: a stop that arrives late must not reach a newer run.
/// `instance` names the proxy of a `peer_runs` entry; absent: this one.
async fn kill_run(
    state: &Arc<AdminState>,
    kind: RuleKind,
    name: &str,
    run_id: Option<i64>,
    instance: Option<&str>,
    headers: &HeaderMap,
) -> Result<Response, AdminError> {
    let run_id = run_id
        .ok_or_else(|| AdminError::invalid("The request must name the run to stop (run_id)."))?;
    let in_config = {
        let cfg = state.config.read().await;
        match kind {
            RuleKind::Replication => cfg.replication.rules.iter().any(|r| r.name == name),
            RuleKind::Lifecycle => cfg.lifecycle.rules.iter().any(|r| r.name == name),
        }
    };
    if !in_config {
        return Err(AdminError::gone(crate::admin_entity::AdminEntity::Rule));
    }
    let plane = state.job_plane()?;
    let killed = match (instance, plane.peers.as_ref()) {
        (None, _) => plane
            .db
            .lock()
            .await
            .jobs()
            .rule_run_request_kill(kind, name, run_id)?,
        (Some(i), Some(peers)) => peers
            .kill(kind, name, i, run_id)
            .await
            .map_err(peers_unavailable)?,
        (Some(_), None) => false,
    };
    let on = instance.map_or(String::new(), |i| format!(" on instance {i}"));
    if !killed {
        return Err(AdminError::conflict(run_ended_text(&on)));
    }
    let action = format!("{}_kill", kind.as_str());
    let target = format!("{name} (run {run_id}{on})");
    crate::audit::audit_log(&action, "admin", &target, headers, "", "");
    let mut body = serde_json::json!({"killing": true, "run_id": run_id});
    if let Some(i) = instance {
        body["instance"] = i.into();
    }
    Ok((StatusCode::ACCEPTED, Json(body)).into_response())
}

/// The 409 of a stop for a run that does not run: plain words, no run number (the UIs show it as it is).
fn run_ended_text(on: &str) -> String {
    format!("The run already ended{on}, so nothing was stopped.")
}

fn peers_unavailable(e: String) -> AdminError {
    tracing::warn!("a pause or kill did not reach the coordination bucket: {e}");
    AdminError::unavailable(
        "the coordination bucket did not confirm the request. It can still take effect within a \
         minute: look at the rule before you try again. The server log has the details",
    )
}

/// Pause or resume a rule of the live config on every proxy instance. The
/// flag stops the scheduler and, at its next object, the run in progress.
pub(super) async fn set_rule_paused(
    state: &Arc<AdminState>,
    kind: RuleKind,
    name: &str,
    paused: bool,
    first_due: i64,
    headers: &HeaderMap,
) -> Result<StatusCode, AdminError> {
    let plane = state.job_plane()?;
    let local = |rev: Option<String>| async move {
        let db = plane.db.lock().await;
        // An apply can rename or remove the rule while this request waits.
        let gone = matches!(&*db.live_rules.borrow(), Some(live) if !live.has(kind, name));
        if gone {
            return Err(AdminError::conflict(format!(
                "rule '{name}' was renamed or removed during this request. Look at the rules, \
                 then try again"
            )));
        }
        let _ = db.jobs().rule_ensure(kind, name, first_due);
        let now = current_unix_seconds();
        crate::coordination::peers::set_local_pause(&db, kind, name, paused, now)?;
        if let Some(rev) = rev {
            db.jobs().rule_set_pause_rev(kind, name, &rev)?;
        }
        Ok(())
    };
    let does = crate::coordination::peers::local_rule(&*plane.db.lock().await, kind, name);
    match plane.peers.as_ref() {
        Some(peers) => peers
            .set_pause(kind, name, paused, does, |rev| local(Some(rev)))
            .await
            .map_err(peers_unavailable)?,
        None => local(None).await,
    }?;
    let word = if paused { "pause" } else { "resume" };
    let action = format!("{}_{word}", kind.as_str());
    crate::audit::audit_log(&action, "admin", name, headers, "", "");
    Ok(StatusCode::NO_CONTENT)
}

/// Delete a replication/lifecycle rule: remove it from the YAML config,
/// rebuild the engine, persist, then purge its DB state/history/failure rows.
/// `reconcile_rules` is the existing orphan-prune — calling it with the
/// REMAINING rule names drops exactly the deleted rule's rows.
async fn delete_rule(
    state: &Arc<AdminState>,
    sub: JobSubsystem,
    name: &str,
    headers: &HeaderMap,
) -> Result<(), AdminError> {
    // H29: TAKE the rule's lease — the same coordination lease the
    // scheduler, run-now and the event consumer take (S3 when a coordination
    // bucket is configured, else SQLite) — and hold it through the purge. A
    // check-only `is_held` raced them: a run could take the lease between the
    // check and the purge. Taken BEFORE the config/db locks, because the S3
    // lease does I/O we must not run under those locks.
    let kind = match sub {
        JobSubsystem::Replication => Some(crate::jobs::Kind::Replication),
        JobSubsystem::Lifecycle => Some(crate::jobs::Kind::Lifecycle),
        JobSubsystem::Maintenance => None,
    };
    let delete_lease = if let Some(kind) = kind {
        match state.job_plane.as_ref() {
            Some(super::JobPlane { lease, .. }) => {
                let owner = format!("delete:{}", uuid::Uuid::new_v4());
                let now = current_unix_seconds();
                let ttl_secs = state
                    .config
                    .read()
                    .await
                    .jobs
                    .lease_timing(crate::config_sections::LeaseTiming::RULE_DELETE)
                    .ttl_secs;
                let held = crate::coordination::lease::try_acquire_one_shot(
                    &**lease, kind, name, &owner, now, ttl_secs,
                )
                .await
                .map_err(|e| {
                    tracing::warn!("rule '{name}' delete: could not take the rule lease: {e}");
                    AdminError::unavailable(
                        "could not take the rule lease; the server log has the details",
                    )
                })?;
                if !held {
                    return Err(AdminError::conflict(format!(
                        "rule '{name}' has a run or verify in progress — stop it before deleting"
                    )));
                }
                Some((lease.clone(), kind, owner))
            }
            None => None,
        }
    } else {
        None
    };
    let result = delete_rule_locked(state, sub, name, headers, delete_lease.is_some()).await;
    if let Some((lease, kind, owner)) = delete_lease {
        let _ = lease.release(kind, name, &owner).await;
    }
    result
}

/// The locked part of [`delete_rule`]. `holds_rule_lease`: the caller holds
/// the rule's coordination lease, so no run holds it (and the SQLite lease
/// check would see the caller's own lease).
///
/// ONE critical section (config.write OUTER → db.lock INNER, the codebase
/// order): liveness check, config retain + persist (the config write
/// pipeline, which also audits) and the DB row purge, all under the same
/// guards. The caller's rule lease is the liveness anchor (it exists
/// before any run row); the run-row check covers a run whose lease lapsed.
async fn delete_rule_locked(
    state: &Arc<AdminState>,
    sub: JobSubsystem,
    name: &str,
    headers: &HeaderMap,
    holds_rule_lease: bool,
) -> Result<(), AdminError> {
    use super::config::{HeldRefusal, Internal, InternalRefusal, OnPersistError, RunningRules};
    let hold = async {
        let db = match state.jobs_db.as_ref() {
            Some(db) => Some(db.lock().await),
            None => None,
        };
        (db, Vec::<String>::new())
    };
    let applied = super::config::run_internal_held(
        state,
        Internal {
            headers,
            action: match sub {
                JobSubsystem::Replication => "replication_delete",
                _ => "lifecycle_delete",
            },
            target: name,
            // A persist failure rolls back, so memory and disk never
            // diverge (a divergence would resurrect the rule on the next
            // restart).
            on_persist_error: OnPersistError::RollBack,
            running_rules: RunningRules::CheckedByCaller,
            judge: super::config::StorageJudge::judged(),
        },
        hold,
        |cfg, (db, remaining)| {
            // H2: refuse to delete a rule with a LIVE run: a running/cancelling
            // row, an unexpired run lease, or an active verify run (replication).
            if let Some(db) = db.as_ref() {
                let now = current_unix_seconds();
                let blocked = match sub {
                    JobSubsystem::Replication => {
                        let run_status = db
                            .jobs()
                            .rule_latest_run(RuleKind::Replication, name)
                            .ok()
                            .flatten()
                            .map(|r| r.status);
                        let run_lease_live = !holds_rule_lease
                            && db
                                .jobs()
                                .rule_lease_held(RuleKind::Replication, name, now)
                                .unwrap_or(false);
                        let verify_live = db
                            .jobs()
                            .oneoff_latest_by(Kind::Verify, name, true)
                            .ok()
                            .flatten()
                            .is_some();
                        let lease_live = run_lease_live || verify_live;
                        delete_blocked_by_live_run(run_status, lease_live)
                    }
                    JobSubsystem::Lifecycle => {
                        let run_status = db
                            .jobs()
                            .rule_latest_run(RuleKind::Lifecycle, name)
                            .ok()
                            .flatten()
                            .map(|r| r.status);
                        let lease_live = !holds_rule_lease
                            && db
                                .jobs()
                                .rule_lease_held(RuleKind::Lifecycle, name, now)
                                .unwrap_or(false);
                        delete_blocked_by_live_run(run_status, lease_live)
                    }
                    JobSubsystem::Maintenance => false,
                };
                if blocked {
                    return Err(AdminError::conflict(format!(
                        "rule '{name}' has a run or verify in progress — stop it before deleting"
                    )));
                }
            }
            let (before, names): (usize, Vec<String>) = match sub {
                JobSubsystem::Replication => {
                    let before = cfg.replication.rules.len();
                    cfg.replication.rules.retain(|r| r.name != name);
                    let rules = &cfg.replication.rules;
                    (before, rules.iter().map(|r| r.name.clone()).collect())
                }
                JobSubsystem::Lifecycle => {
                    let before = cfg.lifecycle.rules.len();
                    cfg.lifecycle.rules.retain(|r| r.name != name);
                    let rules = &cfg.lifecycle.rules;
                    (before, rules.iter().map(|r| r.name.clone()).collect())
                }
                JobSubsystem::Maintenance => unreachable!(),
            };
            if names.len() == before {
                return Err(AdminError::gone(crate::admin_entity::AdminEntity::Rule));
            }
            *remaining = names;
            Ok(())
        },
        // Purge the deleted rule's DB rows under the SAME db guard as the
        // liveness check — no window for a run to start in between.
        |(db, remaining)| async move {
            if let Some(db) = db.as_ref() {
                if let Some(live) = db.live_rules.borrow_mut().as_mut() {
                    let kind = match sub {
                        JobSubsystem::Replication => RuleKind::Replication,
                        _ => RuleKind::Lifecycle,
                    };
                    live.forget(kind, name);
                    db.pauses_settled.remove(kind, name);
                }
                let res = match sub {
                    JobSubsystem::Replication => {
                        db.jobs().rules_reconcile(RuleKind::Replication, &remaining)
                    }
                    JobSubsystem::Lifecycle => {
                        db.jobs().rules_reconcile(RuleKind::Lifecycle, &remaining)
                    }
                    JobSubsystem::Maintenance => unreachable!(),
                };
                if let Err(e) = res {
                    // Config is already deleted+persisted; orphan rows are
                    // harmless and get pruned on next boot. Log, don't fail.
                    tracing::warn!("rule '{name}' deleted but DB row purge failed: {e}");
                }
            }
            Ok(())
        },
    )
    .await;
    match applied {
        Ok(_) => Ok(()),
        Err(HeldRefusal::Edit(e)) => Err(e),
        Err(HeldRefusal::Persist { error }) => Err(AdminError::internal_explained(
            "the rule delete could not be saved to the config file (rolled back, no change)",
            format_args!("persist: {error}"),
        )),
        Err(HeldRefusal::Pipeline(InternalRefusal::Invalid { status, error })) => {
            Err(AdminError::status(status, error))
        }
        Err(HeldRefusal::Pipeline(r)) => Err(AdminError::internal(r.to_string())),
    }
}

/// Pure H2 liveness predicate: a rule is delete-blocked when its latest run
/// row is live OR any unexpired lease is held — the lease exists BEFORE the
/// run row, so checking the row alone races the acquire-then-spawn gap.
fn delete_blocked_by_live_run(latest_run_status: Option<RunStatus>, lease_held: bool) -> bool {
    lease_held || latest_run_status.is_some_and(RunStatus::is_active)
}

fn not_found() -> AdminError {
    AdminError::gone(crate::admin_entity::AdminEntity::Job)
}
fn internal<E: std::fmt::Display>(e: E) -> AdminError {
    AdminError::internal(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_job_id_table() {
        assert_eq!(
            parse_job_id("replication:nightly"),
            Some((JobSubsystem::Replication, "nightly"))
        );
        assert_eq!(
            parse_job_id("lifecycle:expire-old"),
            Some((JobSubsystem::Lifecycle, "expire-old"))
        );
        assert_eq!(
            parse_job_id("maintenance:42"),
            Some((JobSubsystem::Maintenance, "42"))
        );
        assert_eq!(parse_job_id("maintenance:abc"), None, "non-numeric key");
        assert_eq!(parse_job_id("replication:"), None, "empty key");
        assert_eq!(parse_job_id("unknown:x"), None);
        assert_eq!(parse_job_id("noseparator"), None);
        // Rule names may themselves contain ':'? They can't (config charset
        // is [A-Za-z0-9_.-]) — but split_once keeps the remainder intact
        // anyway, so a hypothetical 'a:b' rule still round-trips.
        assert_eq!(
            parse_job_id("replication:a:b"),
            Some((JobSubsystem::Replication, "a:b"))
        );
    }

    /// R10-5: the scope of a replication rule names the destination prefix too.
    #[test]
    fn replication_scope_keeps_the_destination_prefix() {
        let rule: crate::config_sections::ReplicationRule = serde_yaml::from_str(
            "name: r\nsource: {bucket: releases, prefix: apps/}\ndestination: {bucket: releases, prefix: copies/}\ninterval: 24h\n",
        )
        .unwrap();
        let v = serde_json::to_value(replication_scope(&rule)).unwrap();
        assert_eq!(v["prefix"], "apps/");
        assert_eq!(v["target"], "releases");
        assert_eq!(v["target_prefix"], "copies/");
    }

    #[test]
    fn delete_liveness_predicate() {
        use RunStatus::*;
        // The lease alone blocks (the acquire-to-run-row gap)...
        assert!(delete_blocked_by_live_run(None, true));
        assert!(delete_blocked_by_live_run(Some(Completed), true));
        // ...as does a live run row without a visible lease.
        assert!(delete_blocked_by_live_run(Some(Running), false));
        assert!(delete_blocked_by_live_run(Some(Cancelling), false));
        // Settled/no history + no lease = deletable.
        assert!(!delete_blocked_by_live_run(None, false));
        assert!(!delete_blocked_by_live_run(Some(Completed), false));
        assert!(!delete_blocked_by_live_run(Some(Failed), false));
        assert!(!delete_blocked_by_live_run(Some(Cancelled), false));
    }

    #[test]
    fn rule_row_status_table() {
        use RunStatus::*;
        for (newest, gated, want) in [
            (None, false, "idle"),
            // A gate holds an idle rule: the proxy, not an operator, stopped it.
            (None, true, "deferred"),
            (Some(Running), true, "running"),
            (Some(Cancelling), false, "cancelling"),
            (Some(Completed), false, "completed"),
            (Some(Paused), false, "paused"),
            (Some(Deferred), false, "deferred"),
            (Some(Failed), true, "failed"),
        ] {
            assert_eq!(rule_row_status(newest, gated), want, "{newest:?} {gated}");
        }
    }

    fn run(kind: &str, rule: Option<&str>, status: RunStatus, phase: &str) -> JobRun {
        JobRun {
            id: 7,
            kind: kind.into(),
            rule: rule.map(String::from),
            origin: "run-now".into(),
            via: None,
            bucket: if rule.is_some() { "" } else { "releases" }.into(),
            params: None,
            started_by: None,
            status,
            phase: phase.into(),
            counters: Default::default(),
            counters_written: true,
            cursor: None,
            cursor_scope: None,
            lease_owner: None,
            lease_expires_at: None,
            created_at: 1,
            started_at: Some(2),
            finished_at: Some(3),
            updated_at: 3,
            note: None,
            db_uid: 0,
        }
    }

    #[test]
    fn lifecycle_progress_splits_the_skipped_objects() {
        let mut run = run("lifecycle", Some("purge"), RunStatus::Completed, "");
        run.counters = crate::config_db::job_store::RunCounters {
            scanned: 15,
            processed: 4,
            skipped: 11,
            bytes: 100,
            deleted: 4,
            excluded: 9,
            not_due: 2,
            ..Default::default()
        };
        let p = lifecycle_record_progress(&run);
        assert_eq!(
            (p.skipped, p.excluded, p.not_due, p.deleted),
            (11, Some(9), Some(2), Some(4))
        );
        // A run that has not stored its counters: unknown, not zero.
        run.counters = Default::default();
        run.counters_written = false;
        let p = lifecycle_record_progress(&run);
        assert_eq!((p.excluded, p.not_due, p.deleted), (None, None, Some(0)));
    }

    /// A replication rule's row carries the live counters of its newest run
    /// (copied, in sync, failed, logical bytes, deleted) — not zeros.
    #[test]
    fn replication_row_progress_reads_the_newest_run() {
        assert_eq!(replication_row_progress(None), JobProgress::default());
        let mut run = run("replication", Some("r"), RunStatus::Running, "");
        run.counters = crate::config_db::job_store::RunCounters {
            scanned: 9,
            processed: 5,
            skipped: 3,
            deleted: 2,
            bytes: 4096,
            failed: 1,
            ..Default::default()
        };
        assert_eq!(
            replication_row_progress(Some(&run)),
            JobProgress {
                processed: 5,
                total: None,
                bytes: 4096,
                failed: 1,
                skipped: 3,
                deleted: Some(2),
                excluded: None,
                not_due: None,
            }
        );
    }

    /// Every capability of every kind reaches a handler, and no handler
    /// serves an action that its kind does not offer.
    #[test]
    fn every_capability_has_a_route() {
        for sub in [
            JobSubsystem::Replication,
            JobSubsystem::Lifecycle,
            JobSubsystem::Maintenance,
        ] {
            for kind in kinds_of(sub) {
                for action in Action::ALL {
                    assert_eq!(
                        route(sub, action).is_some(),
                        kind.caps().contains(&action),
                        "{kind} {}",
                        action.wire_name()
                    );
                }
            }
        }
    }

    #[test]
    fn action_matrix() {
        use Action::*;
        assert_eq!(
            supported_actions(JobSubsystem::Replication),
            &[Pause, Resume, RunNow, Delete, Kill]
        );
        assert_eq!(
            supported_actions(JobSubsystem::Lifecycle),
            &[Pause, Resume, RunNow, Preview, Delete, Kill]
        );
        assert_eq!(
            supported_actions(JobSubsystem::Maintenance),
            &[Cancel, Delete]
        );
        assert_eq!(Action::parse("run-now"), Some(RunNow));
        // A verify is a job run of its own (kind `verify`), not an action.
        assert_eq!(Action::parse("verify"), None);
        assert_eq!(Action::parse("delete"), Some(Delete));
        assert_eq!(Action::parse("nope"), None);
    }

    fn oneoff(status: RunStatus, phase: &str) -> JobRun {
        let mut j = run("backfill-metadata", None, status, phase);
        j.counters = crate::config_db::job_store::RunCounters {
            total: Some(7),
            processed: 4,
            skipped: 2,
            failed: 1,
            bytes: 99,
            ..Default::default()
        };
        j
    }

    /// R23-14: a running migrate shows the object count as soon as the
    /// background count ends, before its first saved page.
    #[test]
    fn a_running_migrate_shows_the_early_count() {
        let mut j = run("migrate", None, RunStatus::Running, "copy");
        j.id = 987_655;
        let view = maintenance_job_view(&j, None);
        assert_eq!((view.progress.total, view.percent), (None, None));
        crate::maintenance::live::set_total(crate::maintenance::live::JobKey::of(&j), 12);
        let view = maintenance_job_view(&j, None);
        assert_eq!(view.progress.total, Some(12));
        assert!(view.percent.is_some(), "the bar turns determinate");
        crate::maintenance::live::clear_total(crate::maintenance::live::JobKey::of(&j));
    }

    /// Overview B5: a backfill with 1 failure of 7 read "6 scanned, 6
    /// copied, 1 error". Scanned counts the failed object too.
    #[test]
    fn a_oneoff_run_entry_counts_failed_objects_as_scanned() {
        let e = maintenance_run_entry(&oneoff(RunStatus::Completed, "objects"));
        assert_eq!(e.objects_scanned, 7);
        assert_eq!(e.objects_processed, 4);
        assert_eq!(e.objects_skipped, 2);
        assert_eq!(e.errors, 1);
        assert_eq!(e.status, RunStatus::Completed);
    }

    /// R20-3: a queued job says which job it waits behind; a job that waits for nothing has no field.
    #[test]
    fn a_waiting_job_row_names_its_blocker() {
        let waiting = oneoff(RunStatus::Queued, "counting");
        let mut running = oneoff(RunStatus::Running, "objects");
        running.id = 3;
        running.kind = "reencrypt".to_string();
        let v = serde_json::to_value(maintenance_job_view(&waiting, Some(&running))).unwrap();
        assert_eq!(
            v["waiting_for"],
            serde_json::json!({ "id": "maintenance:3", "kind": "reencrypt" })
        );
        let v = serde_json::to_value(maintenance_job_view(&waiting, None)).unwrap();
        assert!(v.get("waiting_for").is_none(), "{v}");
    }

    /// Maint M1: a finished migrate read "Phase: cleanup".
    #[test]
    fn a_completed_oneoff_reports_no_phase() {
        assert_eq!(
            maintenance_phase(&oneoff(RunStatus::Completed, "cleanup")),
            None
        );
        assert_eq!(
            maintenance_phase(&oneoff(RunStatus::Failed, "copy")).as_deref(),
            Some("copy"),
            "a failure keeps the phase it stopped in"
        );
        assert_eq!(
            maintenance_phase(&oneoff(RunStatus::Running, "verify")).as_deref(),
            Some("verify")
        );
    }

    #[test]
    fn a_stop_of_an_ended_run_says_so_with_no_internal_number() {
        assert_eq!(
            run_ended_text(""),
            "The run already ended, so nothing was stopped."
        );
        assert_eq!(
            run_ended_text(" on instance 2"),
            "The run already ended on instance 2, so nothing was stopped."
        );
        assert!(!run_ended_text("").contains("not running"));
    }
}
