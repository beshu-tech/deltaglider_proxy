// SPDX-License-Identifier: BUSL-1.1

//! What every run shares: the run by id, the runs list, the failure ring.

use rusqlite::{params, OptionalExtension};

use super::rules::{RuleKind, RULE_RUN_NOOP};
use super::status::active_sql;
use super::{
    row_to_failure, row_to_run, ConfigDbError, FailureInsert, JobFailure, JobRun, JobStore,
    FAILURE_COLUMNS, RUN_COLUMNS,
};

/// Which statuses a page of the runs list keeps.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RunStatusFilter {
    #[default]
    All,
    /// Queued, running or cancelling.
    Active,
    /// Failed, or ended with failed objects.
    Failed,
}

/// Runs that one part of a page takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunSelector {
    /// The runs of these rules of one kind.
    Rules { kind: RuleKind, names: Vec<String> },
    /// One-off runs of these kinds (`None`: every kind), on this bucket
    /// (`None`: any bucket).
    OneOffs {
        kinds: Option<Vec<String>>,
        bucket: Option<String>,
    },
}

/// One page of the runs list, newest first (`COALESCE(started_at,
/// created_at) DESC, id DESC`).
#[derive(Debug, Clone, Default)]
pub struct RunPageFilter {
    /// A run shows when one selector takes it.
    pub select: Vec<RunSelector>,
    pub status: RunStatusFilter,
    /// Hide rule runs that ended without changing or failing anything.
    pub hide_noop: bool,
    /// Keyset: only runs before `(time, id)` in the page order.
    pub before: Option<(i64, i64)>,
    pub limit: usize,
}

/// The sort time of a run: a queued one-off by its creation.
const RUN_TIME: &str = "COALESCE(started_at, created_at)";

impl JobStore<'_> {
    /// One run by id (any kind, any status).
    pub fn run(&self, id: i64) -> Result<Option<JobRun>, ConfigDbError> {
        Ok(self
            .conn()
            .query_row(
                &format!("SELECT {RUN_COLUMNS} FROM job_runs WHERE id = ?"),
                params![id],
                row_to_run,
            )
            .optional()?)
    }

    /// One one-off job by id; `None` for the id of a rule run.
    pub fn oneoff(&self, id: i64) -> Result<Option<JobRun>, ConfigDbError> {
        Ok(self.run(id)?.filter(|r| r.rule.is_none()))
    }

    /// True when an operator asked the run to stop (cancelling, or already
    /// cancelled).
    pub fn run_cancel_requested(&self, id: i64) -> Result<bool, ConfigDbError> {
        Ok(matches!(
            self.run(id)?.map(|r| r.status),
            Some(super::RunStatus::Cancelling | super::RunStatus::Cancelled)
        ))
    }

    /// One page of the runs list: ONE query over every kind.
    pub fn runs_page(&self, f: &RunPageFilter) -> Result<Vec<JobRun>, ConfigDbError> {
        use rusqlite::types::Value;
        let mut args: Vec<Value> = Vec::new();
        let list = |n: usize| vec!["?"; n].join(",");
        let mut parts: Vec<String> = Vec::new();
        for s in &f.select {
            match s {
                RunSelector::Rules { kind, names } => {
                    parts.push(format!("(kind = ? AND rule IN ({}))", list(names.len())));
                    args.push(Value::Text(kind.as_str().into()));
                    args.extend(names.iter().cloned().map(Value::Text));
                }
                RunSelector::OneOffs { kinds, bucket } => {
                    let mut p = vec!["rule IS NULL".to_string()];
                    if let Some(kinds) = kinds {
                        p.push(format!("kind IN ({})", list(kinds.len())));
                        args.extend(kinds.iter().cloned().map(Value::Text));
                    }
                    if let Some(b) = bucket {
                        p.push("bucket = ?".into());
                        args.push(Value::Text(b.clone()));
                    }
                    parts.push(format!("({})", p.join(" AND ")));
                }
            }
        }
        if parts.is_empty() {
            return Ok(Vec::new());
        }
        let mut clauses = vec![format!("({})", parts.join(" OR "))];
        match f.status {
            RunStatusFilter::All => {}
            RunStatusFilter::Active => clauses.push(format!("status IN {}", active_sql())),
            RunStatusFilter::Failed => clauses.push(
                "(status = 'failed' OR (status = 'completed' \
                  AND COALESCE(json_extract(counters, '$.failed'), 0) > 0))"
                    .into(),
            ),
        }
        if f.hide_noop {
            clauses.push(format!(
                "NOT (rule IS NOT NULL AND status IN ('completed','deferred') AND ({RULE_RUN_NOOP}))"
            ));
        }
        if let Some((t, i)) = f.before {
            clauses.push(format!("({RUN_TIME} < ? OR ({RUN_TIME} = ? AND id < ?))"));
            args.extend([Value::Integer(t), Value::Integer(t), Value::Integer(i)]);
        }
        args.push(Value::Integer(f.limit as i64));
        let mut stmt = self.conn().prepare(&format!(
            "SELECT {RUN_COLUMNS} FROM job_runs WHERE {}
              ORDER BY {RUN_TIME} DESC, id DESC LIMIT ?",
            clauses.join(" AND ")
        ))?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(args), row_to_run)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub(super) fn insert_failure(
        &self,
        kind: &str,
        rule: Option<&str>,
        f: &FailureInsert<'_>,
    ) -> Result<(), ConfigDbError> {
        self.conn().execute(
            "INSERT INTO job_failures (run_id, kind, rule, object_key, detail, error, at)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
            params![f.run_id, kind, rule, f.object_key, f.detail, f.error, f.at],
        )?;
        Ok(())
    }

    /// Bound the ring of a rule: keep its newest `max` failures.
    pub(super) fn prune_rule_failures(
        &self,
        kind: RuleKind,
        rule: &str,
        max: u32,
    ) -> Result<(), ConfigDbError> {
        let deleted = self.conn().execute(
            "DELETE FROM job_failures
              WHERE kind = ?1 AND rule = ?2
                AND id NOT IN (SELECT id FROM job_failures WHERE kind = ?1 AND rule = ?2
                               ORDER BY id DESC LIMIT ?3)",
            params![kind.as_str(), rule, max],
        )?;
        if deleted > 0 {
            super::super::reclaim_free_pages(self.conn());
        }
        Ok(())
    }

    /// Record a failure of a rule (a run's, or with no run), keeping the
    /// newest `max_retained` of the rule. One commit.
    pub fn rule_record_failure(
        &self,
        kind: RuleKind,
        rule: &str,
        failure: FailureInsert<'_>,
        max_retained: u32,
    ) -> Result<(), ConfigDbError> {
        self.db.atomic(|db| {
            db.jobs()
                .insert_failure(kind.as_str(), Some(rule), &failure)?;
            db.jobs().prune_rule_failures(kind, rule, max_retained)
        })
    }

    /// Record a failure of the replication EVENT path (no run). One key
    /// keeps ONE event row: the newest attempt replaces the older one.
    pub fn rule_record_event_failure(
        &self,
        kind: RuleKind,
        rule: &str,
        failure: FailureInsert<'_>,
        max_retained: u32,
    ) -> Result<(), ConfigDbError> {
        self.db.atomic(|db| {
            db.conn.execute(
                "DELETE FROM job_failures
                  WHERE kind = ? AND rule = ? AND run_id IS NULL AND object_key = ?",
                params![kind.as_str(), rule, failure.object_key],
            )?;
            db.jobs().rule_record_failure(
                kind,
                rule,
                FailureInsert {
                    run_id: None,
                    ..failure
                },
                max_retained,
            )
        })
    }

    /// The newest failures of a rule, or of one of its runs.
    pub fn rule_failures(
        &self,
        kind: RuleKind,
        rule: &str,
        run_id: Option<i64>,
        limit: u32,
    ) -> Result<Vec<JobFailure>, ConfigDbError> {
        let mut stmt = self.conn().prepare(&format!(
            "SELECT {FAILURE_COLUMNS} FROM job_failures
              WHERE kind = ?1 AND rule = ?2 AND (?3 IS NULL OR run_id = ?3)
              ORDER BY at DESC, id DESC LIMIT ?4"
        ))?;
        let rows = stmt
            .query_map(params![kind.as_str(), rule, run_id, limit], row_to_failure)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// How many failures the ring keeps for a rule, or for one of its runs.
    pub fn rule_failure_count(
        &self,
        kind: RuleKind,
        rule: &str,
        run_id: Option<i64>,
    ) -> Result<i64, ConfigDbError> {
        Ok(self.conn().query_row(
            "SELECT COUNT(*) FROM job_failures
              WHERE kind = ?1 AND rule = ?2 AND (?3 IS NULL OR run_id = ?3)",
            params![kind.as_str(), rule, run_id],
            |r| r.get(0),
        )?)
    }

    /// The failures of one run of a rule: how many the ring keeps, and the
    /// text of the newest.
    pub fn rule_run_failure_summary(
        &self,
        kind: RuleKind,
        rule: &str,
        run_id: i64,
    ) -> Result<(i64, Option<String>), ConfigDbError> {
        let count = self.rule_failure_count(kind, rule, Some(run_id))?;
        let last = self
            .conn()
            .query_row(
                "SELECT error FROM job_failures
                  WHERE kind = ? AND rule = ? AND run_id = ? ORDER BY id DESC LIMIT 1",
                params![kind.as_str(), rule, run_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok((count, last))
    }
}
