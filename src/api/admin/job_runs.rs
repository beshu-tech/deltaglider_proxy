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
    lifecycle_live_progress, lifecycle_record_progress, lifecycle_scope, maintenance_job_view,
    replication_row_progress, replication_scope, JobView,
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

/// How a run started: `schedule`, `run-now`, `file-browser` (a bulk delete),
/// `admin` (a one-off started in the admin UI or API).
pub(super) fn run_origin(kind: &str, triggered_by: &str) -> String {
    match (kind, triggered_by) {
        ("replication" | "lifecycle", "scheduler") => "schedule".into(),
        ("replication" | "lifecycle", t) => t.to_string(),
        (crate::maintenance::delete::KIND, _) => "file-browser".into(),
        _ => "admin".into(),
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct RunsQuery {
    /// `all` (default), `active`, `failed`.
    #[serde(default)]
    pub status: Option<String>,
    /// `replication`, `lifecycle`, or a one-off kind (`delete`, `reencrypt`,
    /// `migrate`, `backfill-metadata`).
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<i64>,
    pub origin: String,
    /// Who started a one-off (`admin`, or the IAM user name).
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

/// The kinds of one-off job.
const ONEOFF_KINDS: &[&str] = &[
    crate::maintenance::delete::KIND,
    "reencrypt",
    "migrate",
    "backfill-metadata",
];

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
        Some(k) if ONEOFF_KINDS.contains(&k) => {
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

    let rows = {
        let db = state
            .jobs_db
            .as_ref()
            .ok_or_else(AdminError::no_jobs_db)?
            .lock()
            .await;
        db.jobs().runs_page(&filter)?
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
        .filter_map(|r| run_view(r, &repl_rules, &lc_rules))
        .collect();
    Ok(Json(RunsPage {
        runs,
        next_cursor: next.map(Cursor::format),
    }))
}

/// The list entry of one run; `None` for a rule run whose rule is gone.
fn run_view(
    r: JobRun,
    repl_rules: &[crate::config_sections::ReplicationRule],
    lc_rules: &[crate::config_sections::LifecycleRule],
) -> Option<RunView> {
    let Some(rule_name) = r.rule.clone() else {
        let job = maintenance_job_view(&r);
        return Some(RunView {
            job_id: job.id.clone(),
            run_id: None,
            origin: run_origin(&r.kind, &r.origin),
            started_by: Some(r.origin.clone()),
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
            // The run in progress in this process: its live counters (the
            // run row gets its totals only at the end).
            let live = crate::lifecycle::live::running(&rule_name)
                .filter(|l| l.run_id == Some(r.id) && r.finished_at.is_none())
                .map(|l| l.counters());
            let progress = match &live {
                Some(c) => lifecycle_live_progress(c),
                None => lifecycle_record_progress(&r),
            };
            (
                lifecycle_scope(rule),
                "scheduled",
                progress,
                live.map_or(r.counters.failed, |c| c.errors),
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
        detail,
    };
    Some(RunView {
        origin: run_origin(&r.kind, &r.origin),
        started_by: None,
        run_id: Some(r.id),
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

    #[test]
    fn origins() {
        assert_eq!(run_origin("replication", "scheduler"), "schedule");
        assert_eq!(run_origin("lifecycle", "run-now"), "run-now");
        assert_eq!(run_origin("delete", "dana"), "file-browser");
        assert_eq!(run_origin("reencrypt", "admin"), "admin");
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
