// SPDX-License-Identifier: BUSL-1.1

//! `GET /_/api/admin/jobs/runs`: every run on one list, newest first — the
//! runs of replication and lifecycle rules, and the one-off jobs (a one-off
//! is a run without a rule). The Jobs page reads it; the rule pages read
//! `GET /jobs` for the rule definitions.
//!
//! ONE query over `job_runs` makes a page ([`JobStore::runs_page`]). The page
//! order is start time DESC, then id DESC; the cursor is that pair.
//!
//! [`JobStore::runs_page`]: crate::config_db::job_store::JobStore::runs_page

use std::sync::Arc;

use axum::extract::State;
use axum::Json;
use serde::{Deserialize, Serialize};

use super::extract::AdminQuery;
use super::jobs::{
    blockers_of, lifecycle_record_progress, lifecycle_scope, maintenance_job_view,
    replication_row_progress, replication_scope, Blockers, JobView,
};
use super::path_guard::AdminBucket;
use super::{AdminError, AdminState};
use crate::config_db::job_store::{JobRun, RuleKind, RunPageFilter, RunSelector, RunStatusFilter};

/// Page size: default and ceiling.
const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 200;

/// Where a page ends: the sort key of its last run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cursor {
    time: i64,
    id: i64,
}

impl Cursor {
    fn parse(s: &str) -> Option<Self> {
        let (time, id) = s.split_once('.')?;
        Some(Cursor {
            time: time.parse().ok()?,
            id: id.parse().ok()?,
        })
    }

    fn format(self) -> String {
        format!("{}.{}", self.time, self.id)
    }

    fn of(run: &JobRun) -> Self {
        Cursor {
            time: run.started_at.unwrap_or(run.created_at),
            id: run.id,
        }
    }
}

/// How a run started, and who started it (a person or a principal; `None`
/// when the proxy did). The origins: `schedule`, `run-now`; `file-browser` or
/// `api` (a delete, copy or move; `unknown` for one of an older release);
/// `admin` (another one-off of an admin); `quota` (the scan of a quota
/// check), `boot` (the re-encrypt that a boot queued), `config` (the
/// re-encrypt that a config apply queued).
fn run_origin(r: &JobRun) -> (&'static str, Option<String>) {
    let who = || Some(r.starter_name().to_string());
    if r.rule.is_some() {
        // A rule run starts by its schedule or by run-now only.
        return match r.origin.as_str() {
            "run-now" => ("run-now", None),
            _ => ("schedule", None),
        };
    }
    if super::objects::BULK_KINDS.contains(&r.kind.as_str()) {
        // The starting session, else the stored text (a principal's name).
        return (r.via.map_or("unknown", |v| v.as_str()), who());
    }
    match r.origin.as_str() {
        super::bucket_scan::QUOTA_ORIGIN => ("quota", None),
        crate::maintenance::conversion::BOOT_ORIGIN => ("boot", None),
        crate::maintenance::conversion::CONFIG_ORIGIN => ("config", None),
        _ => ("admin", who()),
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct RunsQuery {
    /// `all` (default), `active`, `failed`.
    #[serde(default)]
    pub status: Option<String>,
    /// `replication`, `lifecycle`, or a one-off kind (`delete`, `copy`,
    /// `move`, `reencrypt`, `migrate`, `backfill-metadata`).
    #[serde(default)]
    pub kind: Option<String>,
    /// `<kind>:<rule name>`: the runs of one rule.
    #[serde(default)]
    pub rule: Option<String>,
    /// Runs that read or write this bucket.
    #[serde(default)]
    pub bucket: Option<AdminBucket>,
    /// Also list finished rule runs that changed nothing.
    #[serde(default)]
    pub noop: bool,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// One run. The job fields are the row shape of `GET /jobs`, with `id` the
/// run's own id (`<job id>#<run id>` for a rule run, the job id for a
/// one-off).
#[derive(Debug, Serialize)]
pub struct RunView {
    #[serde(flatten)]
    pub job: JobView,
    /// The job that ran: `replication:<rule>`, `lifecycle:<rule>`,
    /// `maintenance:<n>`.
    pub job_id: String,
    pub origin: &'static str,
    /// Who started a one-off (`admin`, or the IAM user name); absent when
    /// the proxy started it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_by: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct RunsPage {
    pub runs: Vec<RunView>,
    /// Pass back as `cursor` for the next page; absent on the last page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// GET /_/api/admin/jobs/runs
pub async fn list_runs(
    State(state): State<Arc<AdminState>>,
    AdminQuery(q): AdminQuery<RunsQuery>,
) -> Result<Json<RunsPage>, AdminError> {
    let status = match q.status.as_deref() {
        None | Some("all") => RunStatusFilter::All,
        Some("active") => RunStatusFilter::Active,
        Some("failed") => RunStatusFilter::Failed,
        Some(other) => {
            return Err(AdminError::invalid(format!(
                "unknown status '{other}' (all, active, failed)"
            )))
        }
    };
    let cursor = match q.cursor.as_deref() {
        None => None,
        Some(c) => Some(Cursor::parse(c).ok_or_else(|| AdminError::invalid("invalid cursor"))?),
    };
    let limit = q.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let bucket = match q.bucket {
        Some(b) => Some(b.admit(&state)?.into_string()),
        None => None,
    };

    let cfg = state.config.read().await;
    let repl_rules = cfg.replication.rules.clone();
    let lc_rules = cfg.lifecycle.rules.clone();
    drop(cfg);

    // The rules of each kind that take part (only configured rules show).
    let mut repl_keys: Option<Vec<String>> = None;
    let mut lc_keys: Option<Vec<String>> = None;
    let mut oneoff_kinds: Option<Vec<String>> = None;
    let (mut repl_on, mut lc_on, mut oneoffs_on) = (true, true, true);
    match q.kind.as_deref() {
        None => {}
        Some("replication") => (lc_on, oneoffs_on) = (false, false),
        Some("lifecycle") => (repl_on, oneoffs_on) = (false, false),
        Some(k) if crate::jobs::Kind::parse(k).is_some_and(|k| k.rule_kind().is_none()) => {
            (repl_on, lc_on) = (false, false);
            oneoff_kinds = Some(vec![k.to_string()]);
        }
        Some(other) => return Err(AdminError::invalid(format!("unknown kind '{other}'"))),
    }
    if let Some(rule) = q.rule.as_deref() {
        match rule.split_once(':') {
            Some(("replication", name)) => {
                (lc_on, oneoffs_on) = (false, false);
                repl_keys = Some(vec![name.to_string()]);
            }
            Some(("lifecycle", name)) => {
                (repl_on, oneoffs_on) = (false, false);
                lc_keys = Some(vec![name.to_string()]);
            }
            _ => {
                return Err(AdminError::invalid(
                    "rule must be replication:<name> or lifecycle:<name>",
                ))
            }
        }
    }
    let touches = |scope: &super::jobs::JobScope| {
        bucket
            .as_deref()
            .is_none_or(|b| scope.bucket == b || scope.target.as_deref() == Some(b))
    };
    let repl: Vec<String> = repl_rules
        .iter()
        .filter(|r| touches(&replication_scope(r)))
        .map(|r| r.name.clone())
        .collect();
    let lc: Vec<String> = lc_rules
        .iter()
        .filter(|r| touches(&lifecycle_scope(r)))
        .map(|r| r.name.clone())
        .collect();
    let mut select = Vec::new();
    for (on, kind, keys, known) in [
        (repl_on, RuleKind::Replication, repl_keys, repl),
        (lc_on, RuleKind::Lifecycle, lc_keys, lc),
    ] {
        let names = intersect(keys, known);
        if on && !names.is_empty() {
            select.push(RunSelector::Rules { kind, names });
        }
    }
    if oneoffs_on {
        select.push(RunSelector::OneOffs {
            kinds: oneoff_kinds,
            bucket: bucket.clone(),
        });
    }
    let filter = RunPageFilter {
        select,
        status,
        hide_noop: !q.noop,
        before: cursor.map(|c| (c.time, c.id)),
        // One more than the page: says whether another page follows.
        limit: limit + 1,
    };

    let (rows, blockers, failures) = {
        let db = state
            .jobs_db
            .as_ref()
            .ok_or_else(AdminError::no_jobs_db)?
            .lock()
            .await;
        let rows = db.jobs().runs_page(&filter)?;
        let blockers = blockers_of(&db, &rows)?;
        let failures = active_run_failures(&db, &rows)?;
        (rows, blockers, failures)
    };
    let more = rows.len() > limit;
    let next = if more {
        rows.get(limit - 1).map(Cursor::of)
    } else {
        None
    };
    let runs = rows
        .into_iter()
        .take(limit)
        .filter_map(|r| listed_run(r, &repl_rules, &lc_rules, &blockers, &failures))
        .collect();
    Ok(Json(RunsPage {
        runs,
        next_cursor: next.map(Cursor::format),
    }))
}

/// The newest failure of each active rule run, by run id: a run in progress shows why its objects fail.
fn active_run_failures(
    db: &crate::config_db::JobsDb,
    rows: &[JobRun],
) -> Result<std::collections::HashMap<i64, String>, AdminError> {
    let mut out = std::collections::HashMap::new();
    for r in rows.iter().filter(|r| r.status.is_active()) {
        let (Some(rule), Some(kind)) = (r.rule.as_deref(), RuleKind::parse(&r.kind)) else {
            continue;
        };
        if let (_, Some(last)) = db.jobs().rule_run_failure_summary(kind, rule, r.id)? {
            out.insert(r.id, last);
        }
    }
    Ok(out)
}

/// The entry of the runs list: `run_view` plus the newest failure of an active rule run; a one-off keeps its own note.
fn listed_run(
    r: JobRun,
    repl_rules: &[crate::config_sections::ReplicationRule],
    lc_rules: &[crate::config_sections::LifecycleRule],
    blockers: &Blockers,
    failures: &std::collections::HashMap<i64, String>,
) -> Option<RunView> {
    let id = r.id;
    let mut view = run_view(r, repl_rules, lc_rules, blockers)?;
    if let Some(last) = failures.get(&id) {
        view.job.last_error = Some(last.clone());
    }
    Some(view)
}

/// The list entry of one run; `None` for a rule run whose rule is gone.
pub(super) fn run_view(
    r: JobRun,
    repl_rules: &[crate::config_sections::ReplicationRule],
    lc_rules: &[crate::config_sections::LifecycleRule],
    blockers: &Blockers,
) -> Option<RunView> {
    let (origin, started_by) = run_origin(&r);
    let Some(rule_name) = r.rule.clone() else {
        let job = maintenance_job_view(&r, blockers.get(&r.id));
        return Some(RunView {
            job_id: job.id.clone(),
            origin,
            started_by,
            job,
        });
    };
    let job_id = format!("{}:{rule_name}", r.kind);
    let (scope, trigger, progress, failed, detail) = match RuleKind::parse(&r.kind)? {
        RuleKind::Replication => {
            let rule = repl_rules.iter().find(|x| x.name == rule_name)?;
            (
                replication_scope(rule),
                "continuous",
                replication_row_progress(Some(&r)),
                r.counters.failed,
                serde_json::json!({}),
            )
        }
        RuleKind::Lifecycle => {
            let rule = lc_rules.iter().find(|x| x.name == rule_name)?;
            (
                lifecycle_scope(rule),
                "scheduled",
                lifecycle_record_progress(&r),
                r.counters.failed,
                serde_json::json!({ "action": rule.action.kind() }),
            )
        }
    };
    let job = JobView {
        id: format!("{job_id}#{}", r.id),
        kind: r.kind.clone(),
        name: rule_name,
        scope,
        trigger,
        enabled: None,
        paused: None,
        status: r.status.as_str(),
        phase: None,
        percent: None,
        progress,
        lifetime: None,
        last_run_at: None,
        next_due_at: None,
        created_at: None,
        started_at: r.started_at,
        finished_at: r.finished_at,
        last_error: None,
        failed_total: Some(failed),
        not_before: None,
        waiting_for: None,
        run_id: Some(r.id),
        pause_waived: r.pause_waived(),
        peer_runs: Vec::new(),
        detail,
    };
    Some(RunView {
        origin,
        started_by,
        job,
        job_id,
    })
}

/// Keep only the names in both lists (no first list: the second).
fn intersect(a: Option<Vec<String>>, b: Vec<String>) -> Vec<String> {
    match a {
        None => b,
        Some(a) => a.into_iter().filter(|n| b.contains(n)).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_round_trips_and_refuses_junk() {
        let c = Cursor {
            time: 1_700_000_000,
            id: 41,
        };
        assert_eq!(Cursor::parse(&c.format()), Some(c));
        for bad in ["", "1", "a.b", "1.x", "1.2.3"] {
            assert_eq!(Cursor::parse(bad), None, "{bad}");
        }
    }

    /// The proxy's own runs are never reported as an admin's, and a principal
    /// with the name of one of them stays a person.
    #[test]
    fn origins_tell_the_proxy_from_a_person() {
        use crate::config_db::job_store::{RunStatus, StartedVia};
        let one = |kind: &str, origin: &str, via| {
            let mut r = JobRun::oneoff_for_test(kind, "releases", RunStatus::Completed, "");
            (r.origin, r.via) = (origin.into(), via);
            r
        };
        let (fb, api) = (Some(StartedVia::FileBrowser), Some(StartedVia::Api));
        for (kind, origin, via, want, who) in [
            ("scan", "quota", None, "quota", None),
            ("reencrypt", "boot", None, "boot", None),
            ("reencrypt", "config", None, "config", None),
            ("reencrypt", "admin", None, "admin", Some("admin")),
            ("delete", "dana", fb, "file-browser", Some("dana")),
            ("copy", "admin", api, "api", Some("admin")),
            ("move", "quota", api, "api", Some("quota")),
            ("delete", "dana", None, "unknown", Some("dana")),
        ] {
            let got = run_origin(&one(kind, origin, via));
            assert_eq!(got, (want, who.map(String::from)), "{kind} by {origin}");
        }
        // The session that made the request names the starter, for every one-off kind.
        for kind in ["delete", "copy", "move", "scan", "reencrypt", "migrate"] {
            let mut r = one(kind, "admin", Some(StartedVia::FileBrowser));
            r.started_by = Some(crate::audit::Starter {
                user: "ux-admin".into(),
                ip: "127.0.0.1".into(),
            });
            assert_eq!(run_origin(&r).1.as_deref(), Some("ux-admin"), "{kind}");
            assert_eq!(r.starter_name(), "ux-admin", "{kind}");
        }
        for (origin, want) in [("scheduler", "schedule"), ("run-now", "run-now")] {
            let mut r = one("replication", origin, None);
            r.rule = Some("nightly".into());
            assert_eq!(run_origin(&r), (want, None));
        }
    }

    /// A run in progress carries its newest failure; a settled rule run carries none.
    #[test]
    fn an_active_rule_run_carries_its_newest_failure() {
        use crate::config_db::job_store::FailureInsert;
        let db = crate::config_db::JobsDb::in_memory("testpass").unwrap();
        let jobs = db.jobs();
        jobs.rule_ensure(RuleKind::Replication, "r", 100).unwrap();
        let run = jobs
            .rule_run_begin(RuleKind::Replication, "r", 100, "scheduler")
            .unwrap();
        let fail = |at: i64, error: &'static str| FailureInsert {
            run_id: Some(run),
            at,
            object_key: "k",
            detail: None,
            error,
        };
        jobs.rule_record_failure(RuleKind::Replication, "r", fail(101, "first"), 50)
            .unwrap();
        jobs.rule_record_failure(RuleKind::Replication, "r", fail(102, "second"), 50)
            .unwrap();
        let rows = jobs
            .rule_recent_runs(RuleKind::Replication, "r", 5)
            .unwrap();
        let got = active_run_failures(&db, &rows).unwrap();
        assert_eq!(got.get(&run).map(String::as_str), Some("second"));
        jobs.rule_run_finish(
            run,
            crate::config_db::job_store::RunStatus::Completed,
            200,
            Default::default(),
            300,
        )
        .unwrap();
        let rows = jobs
            .rule_recent_runs(RuleKind::Replication, "r", 5)
            .unwrap();
        assert!(active_run_failures(&db, &rows).unwrap().is_empty());
    }

    /// A stopped one-off shows the reason that the proxy stored on it (R61-2).
    #[test]
    fn a_stopped_one_off_keeps_its_reason_in_the_runs_list() {
        use crate::config_db::job_store::RunStatus;
        let mut r = JobRun::oneoff_for_test("delete", "releases", RunStatus::Failed, "");
        r.note = Some("AccessDenied: the user who started this job is disabled".into());
        let none = std::collections::HashMap::new();
        let v =
            listed_run(r, &[], &[], &Blockers::default(), &none).expect("a one-off always lists");
        assert_eq!(
            v.job.last_error.as_deref(),
            Some("AccessDenied: the user who started this job is disabled")
        );
    }

    #[test]
    fn intersect_keeps_the_common_names() {
        assert_eq!(intersect(None, vec!["a".into()]), vec!["a".to_string()]);
        assert_eq!(
            intersect(Some(vec!["a".into(), "b".into()]), vec!["b".into()]),
            vec!["b".to_string()]
        );
    }
}
