// SPDX-License-Identifier: BUSL-1.1

//! Rules (`job_rules`) and the runs of a rule.

use rusqlite::{params, OptionalExtension};

use super::status::{case_sql, from_sql, RunEvent, RunStatus};
use super::{
    current_unix_seconds, row_to_run, ConfigDbError, FailureInsert, JobRun, JobStore, LeaseRow,
    RunCounters, RUN_COLUMNS,
};

/// The kinds of job that a YAML rule defines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuleKind {
    Replication,
    Lifecycle,
}

impl RuleKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Replication => "replication",
            Self::Lifecycle => "lifecycle",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "replication" => Some(Self::Replication),
            "lifecycle" => Some(Self::Lifecycle),
            _ => None,
        }
    }

    /// Rule rows that belong to no rule: a reconcile keeps them, and no rule
    /// may take their names.
    pub fn reserved_names(self) -> &'static [&'static str] {
        match self {
            Self::Replication => &[crate::replication::CONSUMER_LEASE_KEY],
            Self::Lifecycle => &[],
        }
    }

    /// The kind's own tables with a `rule_name` column (outside the job
    /// spine): a rule delete purges them too.
    fn own_rule_tables(self) -> &'static [&'static str] {
        match self {
            Self::Replication => &[
                "replication_parity_objects",
                "replication_parity",
                "replication_object_failures",
            ],
            Self::Lifecycle => &[],
        }
    }

    /// The failure text of a run whose process died.
    fn crash_note(self, started_at: i64) -> String {
        match self {
            Self::Replication => {
                format!("proxy process died mid-run (was running since unix={started_at})")
            }
            Self::Lifecycle => format!(
                "proxy process died mid-lifecycle-run (was running since unix={started_at})"
            ),
        }
    }
}

/// The state of one rule: its row, and what its newest runs say.
#[derive(Debug, Clone, PartialEq)]
pub struct RuleState {
    pub name: String,
    pub paused: bool,
    pub next_due_at: i64,
    /// Objects the rule changed, over every run.
    pub objects_lifetime: i64,
    pub bytes_lifetime: i64,
    pub lease_owner: Option<String>,
    pub lease_expires_at: Option<i64>,
    /// The status of the newest run; `None`: the rule never ran.
    pub last_status: Option<RunStatus>,
    /// When the newest finished run ended.
    pub last_run_at: Option<i64>,
    /// The cursor of the newest run: where the next run starts.
    pub cursor: Option<String>,
    /// The listing scope the cursor was issued against (lifecycle).
    pub cursor_scope: Option<String>,
}

/// The newest run of rule (?1, ?2), and the newest finished one.
const NEWEST_RUN: &str =
    "SELECT id FROM job_runs WHERE kind = ?1 AND rule = ?2 ORDER BY id DESC LIMIT 1";

/// A rule run that changed and failed nothing: retention drops it first.
pub(super) const RULE_RUN_NOOP: &str = "COALESCE(json_extract(counters, '$.processed'), 0) = 0 \
     AND COALESCE(json_extract(counters, '$.deleted'), 0) = 0 \
     AND COALESCE(json_extract(counters, '$.failed'), 0) = 0";

/// Retention keeps a finished run that changed nothing this long.
pub(crate) const RUN_NOOP_RETENTION_SECS: i64 = 30 * 86_400;
/// Retention keeps at most this many runs of one rule.
pub(crate) const RUN_HISTORY_MAX_PER_RULE: i64 = 1_000;

impl JobStore<'_> {
    /// Create the row of a rule that has none, due at `next_due_at`. An
    /// existing row (pause flag, counters) is unchanged.
    pub fn rule_ensure(
        &self,
        kind: RuleKind,
        name: &str,
        next_due_at: i64,
    ) -> Result<(), ConfigDbError> {
        self.conn().execute(
            "INSERT OR IGNORE INTO job_rules (kind, name, next_due_at) VALUES (?, ?, ?)",
            params![kind.as_str(), name, next_due_at],
        )?;
        Ok(())
    }

    pub fn rule_state(
        &self,
        kind: RuleKind,
        name: &str,
    ) -> Result<Option<RuleState>, ConfigDbError> {
        let state = self
            .conn()
            .query_row(
                &format!(
                    "SELECT r.name, r.paused, r.next_due_at, r.objects_lifetime, r.bytes_lifetime,
                            r.lease_owner, r.lease_expires_at, n.status, n.cursor, n.cursor_scope,
                            (SELECT MAX(finished_at) FROM job_runs
                              WHERE kind = ?1 AND rule = ?2 AND finished_at IS NOT NULL)
                       FROM job_rules r
                       LEFT JOIN job_runs n ON n.id = ({NEWEST_RUN})
                      WHERE r.kind = ?1 AND r.name = ?2"
                ),
                params![kind.as_str(), name],
                |r| {
                    Ok(RuleState {
                        name: r.get(0)?,
                        paused: r.get::<_, i64>(1)? != 0,
                        next_due_at: r.get(2)?,
                        objects_lifetime: r.get(3)?,
                        bytes_lifetime: r.get(4)?,
                        lease_owner: r.get(5)?,
                        lease_expires_at: r.get(6)?,
                        last_status: r.get(7)?,
                        cursor: r.get(8)?,
                        cursor_scope: r.get(9)?,
                        last_run_at: r.get(10)?,
                    })
                },
            )
            .optional()?;
        Ok(state)
    }

    /// Set the operator pause flag. True when the rule row exists.
    pub fn rule_set_paused(
        &self,
        kind: RuleKind,
        name: &str,
        paused: bool,
    ) -> Result<bool, ConfigDbError> {
        let n = self.conn().execute(
            "UPDATE job_rules SET paused = ? WHERE kind = ? AND name = ?",
            params![paused as i64, kind.as_str(), name],
        )?;
        Ok(n > 0)
    }

    /// Make the rule due no later than `now`. True when the row exists.
    pub fn rule_make_due(
        &self,
        kind: RuleKind,
        name: &str,
        now: i64,
    ) -> Result<bool, ConfigDbError> {
        let n = self.conn().execute(
            "UPDATE job_rules SET next_due_at = MIN(next_due_at, ?1) WHERE kind = ?2 AND name = ?3",
            params![now, kind.as_str(), name],
        )?;
        Ok(n > 0)
    }

    /// Set the rule due at `next_due_at` (tests and the scheduler's seed).
    pub fn rule_set_next_due(
        &self,
        kind: RuleKind,
        name: &str,
        next_due_at: i64,
    ) -> Result<bool, ConfigDbError> {
        let n = self.conn().execute(
            "UPDATE job_rules SET next_due_at = ?1 WHERE kind = ?2 AND name = ?3",
            params![next_due_at, kind.as_str(), name],
        )?;
        Ok(n > 0)
    }

    /// Resume a paused rule and make it due no later than `now`; a rule that
    /// is not paused keeps its schedule. True when the row exists.
    pub fn rule_resume(&self, kind: RuleKind, name: &str, now: i64) -> Result<bool, ConfigDbError> {
        let n = self.conn().execute(
            "UPDATE job_rules
                SET next_due_at = CASE WHEN paused = 1 THEN MIN(next_due_at, ?1) ELSE next_due_at END,
                    paused = 0
              WHERE kind = ?2 AND name = ?3",
            params![now, kind.as_str(), name],
        )?;
        Ok(n > 0)
    }

    /// A resume after a pause that STOPPED a run (its newest run is
    /// `paused`): the rule is due now. A rule paused while idle keeps its
    /// schedule.
    pub fn rule_due_now_if_stopped_by_pause(
        &self,
        kind: RuleKind,
        name: &str,
        now: i64,
    ) -> Result<bool, ConfigDbError> {
        let n = self.conn().execute(
            &format!(
                "UPDATE job_rules SET next_due_at = MIN(next_due_at, ?3)
                  WHERE kind = ?1 AND name = ?2
                    AND (SELECT status FROM job_runs WHERE id = ({NEWEST_RUN})) = 'paused'"
            ),
            params![kind.as_str(), name, now],
        )?;
        Ok(n > 0)
    }

    /// Delete the rows of rules the YAML no longer names: rule rows, their
    /// runs and failures, and the kind's own rule tables. One transaction.
    /// Returns the number of rule rows removed.
    pub fn rules_reconcile(
        &self,
        kind: RuleKind,
        known: &[String],
    ) -> Result<usize, ConfigDbError> {
        let k = kind.as_str();
        let keep: std::collections::HashSet<&str> = known
            .iter()
            .map(|s| s.as_str())
            .chain(kind.reserved_names().iter().copied())
            .collect();
        let names = |sql: &str| -> Result<Vec<String>, ConfigDbError> {
            let mut stmt = self.conn().prepare(sql)?;
            let rows = stmt
                .query_map(params![k], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        };
        let mut gone: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        let rule_rows = names("SELECT name FROM job_rules WHERE kind = ?")?;
        gone.extend(
            rule_rows
                .iter()
                .filter(|n| !keep.contains(n.as_str()))
                .cloned(),
        );
        gone.extend(
            names("SELECT DISTINCT rule FROM job_runs WHERE kind = ? AND rule IS NOT NULL")?
                .into_iter()
                .filter(|n| !keep.contains(n.as_str())),
        );
        gone.extend(
            names("SELECT DISTINCT rule FROM job_failures WHERE kind = ? AND rule IS NOT NULL")?
                .into_iter()
                .filter(|n| !keep.contains(n.as_str())),
        );
        for table in kind.own_rule_tables() {
            let mut stmt = self
                .conn()
                .prepare(&format!("SELECT DISTINCT rule_name FROM {table}"))?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            gone.extend(rows.into_iter().filter(|n| !keep.contains(n.as_str())));
        }
        if gone.is_empty() {
            return Ok(0);
        }
        let mut removed = 0;
        self.db.atomic(|db| {
            let conn = &db.conn;
            for name in &gone {
                conn.execute(
                    "DELETE FROM job_failures WHERE kind = ? AND rule = ?",
                    params![k, name],
                )?;
                conn.execute(
                    "DELETE FROM job_runs WHERE kind = ? AND rule = ?",
                    params![k, name],
                )?;
                removed += conn.execute(
                    "DELETE FROM job_rules WHERE kind = ? AND name = ?",
                    params![k, name],
                )?;
                for table in kind.own_rule_tables() {
                    conn.execute(
                        &format!("DELETE FROM {table} WHERE rule_name = ?"),
                        params![name],
                    )?;
                }
            }
            Ok(())
        })?;
        super::super::reclaim_free_pages(self.conn());
        Ok(removed)
    }

    /// Boot reconcile of one rule kind: every lease of this node belongs to
    /// a dead process, so they all lapse; every run left running is then
    /// [`RunEvent::Crashed`] with a failure row (the ring pruned per rule).
    /// The cursor stays on the run: the next run continues from it.
    /// Returns the runs settled.
    pub fn rules_reconcile_on_boot(
        &self,
        kind: RuleKind,
        max_failures_retained: u32,
    ) -> Result<usize, ConfigDbError> {
        let now = current_unix_seconds();
        let k = kind.as_str();
        self.db.atomic(|db| {
            let conn = &db.conn;
            conn.execute(
                "UPDATE job_rules SET lease_expires_at = 0
                  WHERE kind = ? AND lease_expires_at IS NOT NULL",
                params![k],
            )?;
            let zombies: Vec<(i64, String, i64)> = {
                let mut stmt = conn.prepare(&format!(
                    "SELECT id, rule, COALESCE(started_at, created_at) FROM job_runs
                      WHERE kind = ? AND rule IS NOT NULL AND status IN {}",
                    from_sql(RunEvent::Crashed)
                ))?;
                let rows = stmt
                    .query_map(params![k], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                    .collect::<Result<Vec<_>, _>>()?;
                rows
            };
            let mut rules: Vec<&str> = Vec::new();
            for (id, rule, started_at) in &zombies {
                conn.execute(
                    &format!(
                        "UPDATE job_runs SET status = {}, finished_at = ?1, updated_at = ?1
                          WHERE id = ?2 AND status IN {}",
                        case_sql(RunEvent::Crashed),
                        from_sql(RunEvent::Crashed)
                    ),
                    params![now, id],
                )?;
                db.jobs().insert_failure(
                    k,
                    Some(rule),
                    &FailureInsert {
                        run_id: Some(*id),
                        at: now,
                        object_key: "",
                        detail: None,
                        error: &kind.crash_note(*started_at),
                    },
                )?;
                if !rules.contains(&rule.as_str()) {
                    rules.push(rule);
                }
            }
            for rule in rules {
                db.jobs()
                    .prune_rule_failures(kind, rule, max_failures_retained)?;
            }
            conn.execute(
                "UPDATE job_rules SET lease_owner = NULL, lease_expires_at = NULL
                  WHERE kind = ? AND lease_expires_at IS NOT NULL AND lease_expires_at < ?",
                params![k, now],
            )?;
            Ok(zombies.len())
        })
    }

    /// Take the rule's single-flight lease (free or expired). The rule row
    /// must exist.
    pub fn rule_lease_acquire(
        &self,
        kind: RuleKind,
        name: &str,
        owner: &str,
        now: i64,
        ttl_secs: i64,
    ) -> Result<bool, ConfigDbError> {
        super::try_acquire_lease(
            self.conn(),
            &LeaseRow::rule(kind, name),
            owner,
            now,
            ttl_secs,
        )
    }

    /// Extend the rule lease `owner` still holds; a lapsed lease is lost.
    pub fn rule_lease_renew(
        &self,
        kind: RuleKind,
        name: &str,
        owner: &str,
        now: i64,
        ttl_secs: i64,
    ) -> Result<bool, ConfigDbError> {
        super::renew_lease(
            self.conn(),
            &LeaseRow::rule(kind, name),
            owner,
            now,
            ttl_secs,
        )
    }

    pub fn rule_lease_release(
        &self,
        kind: RuleKind,
        name: &str,
        owner: &str,
    ) -> Result<bool, ConfigDbError> {
        super::release_lease(self.conn(), &LeaseRow::rule(kind, name), owner)
    }

    /// True when any owner holds an unexpired lease on the rule: a lease is
    /// taken BEFORE the run row exists, so a run check alone races it.
    pub fn rule_lease_held(
        &self,
        kind: RuleKind,
        name: &str,
        now: i64,
    ) -> Result<bool, ConfigDbError> {
        super::lease_is_held(self.conn(), &LeaseRow::rule(kind, name), now)
    }

    /// Begin a run of a rule: `running`, starting at the cursor of the
    /// rule's newest run. Returns the run id.
    pub fn rule_run_begin(
        &self,
        kind: RuleKind,
        name: &str,
        started_at: i64,
        origin: &str,
    ) -> Result<i64, ConfigDbError> {
        self.conn().execute(
            &format!(
                "INSERT INTO job_runs
                    (kind, rule, origin, status, created_at, started_at, updated_at, cursor, cursor_scope)
                 SELECT ?1, ?2, ?3, 'running', ?4, ?4, ?4, p.cursor, p.cursor_scope
                   FROM (SELECT 1) LEFT JOIN job_runs p ON p.id = ({NEWEST_RUN})"
            ),
            params![kind.as_str(), name, origin, started_at],
        )?;
        Ok(self.conn().last_insert_rowid())
    }

    /// End a rule run with a terminal status and its counters, add them to
    /// the rule's lifetime counters and set when it is due next. A run that
    /// already ended is left as it is (false).
    pub fn rule_run_finish(
        &self,
        run_id: i64,
        status: RunStatus,
        finished_at: i64,
        counters: RunCounters,
        next_due_at: i64,
    ) -> Result<bool, ConfigDbError> {
        if !status.is_terminal() {
            return Err(ConfigDbError::Other(format!(
                "a run cannot end as {status}"
            )));
        }
        let ev = RunEvent::Settle(status);
        let changed = self.conn().execute(
            &format!(
                "UPDATE job_runs SET status = ?1, finished_at = ?2, updated_at = ?2, counters = ?3
                  WHERE id = ?4 AND rule IS NOT NULL AND status IN {}",
                from_sql(ev)
            ),
            params![status, finished_at, counters.to_json(), run_id],
        )?;
        if changed == 0 {
            return Ok(false);
        }
        let (kind, rule): (String, String) = self.conn().query_row(
            "SELECT kind, rule FROM job_runs WHERE id = ?",
            params![run_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        self.conn().execute(
            "UPDATE job_rules
                SET next_due_at = ?1,
                    objects_lifetime = objects_lifetime + ?2,
                    bytes_lifetime = bytes_lifetime + ?3
              WHERE kind = ?4 AND name = ?5",
            params![next_due_at, counters.processed, counters.bytes, kind, rule],
        )?;
        // Retention: a finished run is the moment the rule's history grows.
        if let Err(e) = self.prune_rule_runs(&kind, &rule, finished_at) {
            tracing::warn!("{kind}: run-history retention for '{rule}' failed: {e}");
        }
        Ok(true)
    }

    /// Write the live counters of a running rule run (the UI shows them).
    pub fn rule_run_progress(
        &self,
        run_id: i64,
        counters: RunCounters,
    ) -> Result<(), ConfigDbError> {
        self.conn().execute(
            "UPDATE job_runs SET counters = ?, updated_at = ?
              WHERE id = ? AND status = 'running'",
            params![counters.to_json(), current_unix_seconds(), run_id],
        )?;
        Ok(())
    }

    /// Operator kill: the rule's running run is asked to stop
    /// ([`RunEvent::Cancel`]). True when a running run was asked.
    pub fn rule_run_request_kill(&self, kind: RuleKind, name: &str) -> Result<bool, ConfigDbError> {
        let n = self.conn().execute(
            &format!(
                "UPDATE job_runs SET status = {}, updated_at = ?
                  WHERE kind = ? AND rule = ? AND status = 'running'",
                case_sql(RunEvent::Cancel)
            ),
            params![current_unix_seconds(), kind.as_str(), name],
        )?;
        Ok(n > 0)
    }

    /// Store the cursor of the rule's newest run (`None`: the pass is
    /// complete). `scope` is kept only with a cursor.
    pub fn rule_set_cursor(
        &self,
        kind: RuleKind,
        name: &str,
        cursor: Option<&str>,
        scope: Option<&str>,
    ) -> Result<(), ConfigDbError> {
        self.conn().execute(
            &format!(
                "UPDATE job_runs SET cursor = ?3, cursor_scope = ?4 WHERE id = ({NEWEST_RUN})"
            ),
            params![kind.as_str(), name, cursor, cursor.and(scope)],
        )?;
        Ok(())
    }

    /// Tests: leave `cursor` on a deferred run of the rule, as a run that a
    /// page budget stopped leaves it. Returns the run id.
    #[cfg(test)]
    pub(crate) fn rule_seed_cursor(
        &self,
        kind: RuleKind,
        name: &str,
        cursor: &str,
        scope: Option<&str>,
    ) -> Result<i64, ConfigDbError> {
        self.conn().execute(
            "INSERT INTO job_runs
                (kind, rule, origin, status, created_at, started_at, finished_at, updated_at,
                 cursor, cursor_scope)
             VALUES (?, ?, 'scheduler', 'deferred', 0, 0, 0, 0, ?, ?)",
            params![kind.as_str(), name, cursor, scope],
        )?;
        Ok(self.conn().last_insert_rowid())
    }

    /// The newest run of a rule (running or ended), if any.
    pub fn rule_latest_run(
        &self,
        kind: RuleKind,
        name: &str,
    ) -> Result<Option<JobRun>, ConfigDbError> {
        Ok(self.rule_recent_runs(kind, name, 1)?.into_iter().next())
    }

    /// The newest runs of a rule, newest first.
    pub fn rule_recent_runs(
        &self,
        kind: RuleKind,
        name: &str,
        limit: u32,
    ) -> Result<Vec<JobRun>, ConfigDbError> {
        let mut stmt = self.conn().prepare(&format!(
            "SELECT {RUN_COLUMNS} FROM job_runs
              WHERE kind = ? AND rule = ?
              ORDER BY id DESC LIMIT ?"
        ))?;
        let rows = stmt
            .query_map(params![kind.as_str(), name, limit], row_to_run)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Retention of one rule: its ended runs that changed nothing and are
    /// older than [`RUN_NOOP_RETENTION_SECS`], and those beyond the newest
    /// [`RUN_HISTORY_MAX_PER_RULE`], with their failures. The newest run
    /// (it holds the cursor) and the newest ended run stay.
    fn prune_rule_runs(&self, kind: &str, rule: &str, now: i64) -> Result<usize, ConfigDbError> {
        let doomed = format!(
            "SELECT id FROM job_runs
              WHERE kind = ?1 AND rule = ?2 AND finished_at IS NOT NULL
                AND id != (SELECT MAX(id) FROM job_runs WHERE kind = ?1 AND rule = ?2)
                AND id != (SELECT id FROM job_runs WHERE kind = ?1 AND rule = ?2
                            AND finished_at IS NOT NULL ORDER BY finished_at DESC, id DESC LIMIT 1)
                AND ((started_at < ?3 AND status IN ('completed','deferred') AND ({RULE_RUN_NOOP}))
                     OR id NOT IN (SELECT id FROM job_runs WHERE kind = ?1 AND rule = ?2
                                   ORDER BY id DESC LIMIT ?4))"
        );
        let cutoff = now - RUN_NOOP_RETENTION_SECS;
        let args = params![kind, rule, cutoff, RUN_HISTORY_MAX_PER_RULE];
        self.conn().execute(
            &format!("DELETE FROM job_failures WHERE run_id IN ({doomed})"),
            args,
        )?;
        let n = self.conn().execute(
            &format!("DELETE FROM job_runs WHERE id IN ({doomed})"),
            args,
        )?;
        if n > 0 {
            super::super::reclaim_free_pages(self.conn());
        }
        Ok(n)
    }
}
