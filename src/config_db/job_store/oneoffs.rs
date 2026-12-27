// SPDX-License-Identifier: BUSL-1.1

//! One-off jobs: runs without a rule (re-encrypt, migrate, backfill,
//! delete, copy, move), started by an operator and claimed by the
//! maintenance worker.
//!
//! Restart semantics: a one-off whose runner died goes back to `queued`
//! with its phase and cursor ([`RunEvent::Abandoned`]); the worker resumes
//! it. Only rows whose lease lapsed are touched.

use rusqlite::{params, OptionalExtension};

use crate::jobs::Kind;

use super::status::{active_sql, case_sql, from_sql, RunEvent, RunStatus};
use super::{
    current_unix_seconds, row_to_failure, ConfigDbError, JobFailure, JobRun, JobStore, LeaseRow,
    RunCounters, FAILURE_COLUMNS, RUN_COLUMNS,
};

/// The look-up of a repeated start ([`JobStore::oneoff_by_request`]).
pub(super) fn by_request_sql() -> String {
    format!(
        "SELECT {RUN_COLUMNS} FROM job_runs
          WHERE {ONEOFF} AND json_valid(params) AND kind = ?1 AND bucket = ?2
            AND json_extract(params, '$.owner_session') = ?3
            AND json_extract(params, '$.request_id') = ?4
          ORDER BY id DESC LIMIT 1"
    )
}

/// A worker lane: which kinds it claims.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    /// The kinds that hold their bucket ([`HELD_KINDS_SQL`]), one job at a time.
    Serial,
    /// Every other one-off (the browser jobs), several at a time.
    Parallel,
}

/// The one-off kinds that hold their bucket (`jobs::Kind::holds_bucket`;
/// the test `the_held_kinds_sql_is_holds_bucket` keeps the two equal). The
/// unique index `idx_job_runs_bucket_holder` lists the same kinds.
pub const HELD_KINDS_SQL: &str = "('reencrypt','migrate','backfill-metadata')";

/// Outcome of a cancel request — the caller's follow-up differs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelOutcome {
    /// Job never ran: cancelled immediately, gate can be released.
    CancelledImmediately,
    /// Job is running, or is a migrate that ran: marked `cancelling`; the
    /// worker settles it to `cancelled` and releases the gate.
    CancelRequested,
    /// No active job with that id.
    NotActive,
}

/// Retention keeps a finished one-off job this long after it ended.
pub const ONEOFF_RETENTION_SECS: i64 = 90 * 86_400;

/// The adoption rows that the failure ring keeps per job: a sample of the
/// keys (the counters count them all). They never count toward the ring's
/// bound, so they never evict a rewrite failure.
pub const ADOPTED_SAMPLES: i64 = 100;

/// One write-gate key that an active job needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateArm {
    pub job_id: i64,
    pub key: String,
    /// The job kind: the 503 that the gate answers names it.
    pub kind: String,
    /// The source bucket of a migrate: the one key that a pre-flip unwind
    /// releases before its row settles.
    pub migrate_source: bool,
}

/// One-off rows only.
const ONEOFF: &str = "rule IS NULL";

/// `scope` plus `by`, the session that makes the request: THE place where a one-off learns its
/// starter, so the worker's audit entries name it. No session (a worker, a boot): unchanged.
fn with_starter(scope: &str) -> String {
    let Some(by) = crate::audit::current_starter() else {
        return scope.to_string();
    };
    match serde_json::from_str::<serde_json::Value>(scope) {
        Ok(serde_json::Value::Object(mut o)) => {
            o.insert("by".into(), serde_json::json!(by));
            serde_json::Value::Object(o).to_string()
        }
        _ => scope.to_string(),
    }
}

impl JobStore<'_> {
    /// Queue a one-off job on `bucket`. `Ok(None)` when the bucket already
    /// has an active job that holds it (the unique index fires; a 409).
    pub fn oneoff_create(
        &self,
        kind: &str,
        bucket: &str,
        initial_phase: &str,
        params_json: Option<&str>,
        origin: &str,
        now: i64,
    ) -> Result<Option<i64>, ConfigDbError> {
        let scope = serde_json::json!({ "bucket": bucket }).to_string();
        self.oneoff_create_scoped(kind, &scope, initial_phase, params_json, origin, now)
    }

    /// [`JobStore::oneoff_create`] with the scope JSON (`bucket`, and `rule`
    /// for a verify).
    pub fn oneoff_create_scoped(
        &self,
        kind: &str,
        scope: &str,
        initial_phase: &str,
        params_json: Option<&str>,
        origin: &str,
        now: i64,
    ) -> Result<Option<i64>, ConfigDbError> {
        self.insert_oneoff(kind, scope, initial_phase, params_json, origin, now, None)
    }

    /// The one INSERT of a one-off; `not_before` fills the lease columns
    /// with the wait of [`JobStore::oneoff_create_browser`].
    #[allow(clippy::too_many_arguments)]
    fn insert_oneoff(
        &self,
        kind: &str,
        scope: &str,
        initial_phase: &str,
        params_json: Option<&str>,
        origin: &str,
        now: i64,
        not_before: Option<i64>,
    ) -> Result<Option<i64>, ConfigDbError> {
        use crate::config_db::{classify_sqlite_error, SqliteErrorClass};
        let owner = not_before.map(|_| super::DEFERRED_OWNER);
        let scope = &with_starter(scope);
        match self.conn().execute(
            "INSERT INTO job_runs
                (kind, origin, scope, params, status, phase, created_at, updated_at,
                 lease_owner, lease_expires_at)
             VALUES (?, ?, ?, ?, 'queued', ?, ?, ?, ?, ?)",
            params![
                kind,
                origin,
                scope,
                params_json,
                initial_phase,
                now,
                now,
                owner,
                not_before
            ],
        ) {
            Ok(_) => Ok(Some(self.conn().last_insert_rowid())),
            Err(e) if classify_sqlite_error(&e) == SqliteErrorClass::Conflict => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Queue a browser job (delete, copy, move) started `via`. No worker
    /// claims it before `not_before` (a delayed delete, #216): the lease
    /// columns hold the wait, as for a deferral ([`JobStore::oneoff_defer`]).
    #[allow(clippy::too_many_arguments)]
    pub fn oneoff_create_browser(
        &self,
        kind: &str,
        bucket: &str,
        initial_phase: &str,
        params_json: Option<&str>,
        origin: &str,
        via: super::StartedVia,
        now: i64,
        not_before: Option<i64>,
    ) -> Result<Option<i64>, ConfigDbError> {
        let scope = serde_json::json!({ "bucket": bucket, "via": via.as_str() }).to_string();
        self.insert_oneoff(
            kind,
            &scope,
            initial_phase,
            params_json,
            origin,
            now,
            not_before,
        )
    }

    /// Every active one-off, plus the newest `limit`, newest first.
    pub fn oneoff_list(&self, limit: usize) -> Result<Vec<JobRun>, ConfigDbError> {
        let mut stmt = self.conn().prepare(&format!(
            "SELECT {RUN_COLUMNS} FROM job_runs
              WHERE {ONEOFF} AND (status IN {active}
                 OR id IN (SELECT id FROM job_runs WHERE {ONEOFF} ORDER BY id DESC LIMIT ?))
              ORDER BY id DESC",
            active = active_sql()
        ))?;
        let rows = stmt
            .query_map(params![limit as i64], self.run_row())?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// How many one-off rows the table holds.
    pub fn oneoff_count(&self) -> Result<i64, ConfigDbError> {
        Ok(self.conn().query_row(
            &format!("SELECT COUNT(*) FROM job_runs WHERE {ONEOFF}"),
            [],
            |r| r.get(0),
        )?)
    }

    /// Retention: drop one-offs that ended more than
    /// `ONEOFF_RETENTION_SECS` before `now`, with their failures.
    pub fn oneoff_prune_finished(&self, now: i64) -> Result<usize, ConfigDbError> {
        let doomed = format!(
            "SELECT id FROM job_runs
              WHERE {ONEOFF} AND status NOT IN {} AND finished_at IS NOT NULL AND finished_at < ?1",
            active_sql()
        );
        let cutoff = now - ONEOFF_RETENTION_SECS;
        self.db.atomic(|db| {
            db.conn.execute(
                &format!("DELETE FROM job_failures WHERE run_id IN ({doomed})"),
                params![cutoff],
            )?;
            Ok(db.conn.execute(
                &format!("DELETE FROM job_runs WHERE id IN ({doomed})"),
                params![cutoff],
            )?)
        })
    }

    /// The bucket's active one-offs, oldest first: at most one that holds
    /// the bucket, and any number of browser jobs.
    pub fn oneoff_active_for_bucket(&self, bucket: &str) -> Result<Vec<JobRun>, ConfigDbError> {
        let mut stmt = self.conn().prepare(&format!(
            "SELECT {RUN_COLUMNS} FROM job_runs
              WHERE {ONEOFF} AND bucket = ? AND status IN {} ORDER BY id ASC",
            active_sql()
        ))?;
        let rows = stmt
            .query_map(params![bucket], self.run_row())?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// The newest one-off of `kind` on `bucket` that the browser session
    /// `owner` started with `request_id` (any status): a repeated start.
    pub fn oneoff_by_request(
        &self,
        kind: &str,
        bucket: &str,
        owner: &str,
        request_id: &str,
    ) -> Result<Option<JobRun>, ConfigDbError> {
        Ok(self
            .conn()
            .query_row(
                &by_request_sql(),
                params![kind, bucket, owner, request_id],
                self.run_row(),
            )
            .optional()?)
    }

    /// The bucket's active one-off that holds it.
    pub fn oneoff_holder_of_bucket(&self, bucket: &str) -> Result<Option<JobRun>, ConfigDbError> {
        Ok(self
            .conn()
            .query_row(
                &format!(
                    "SELECT {RUN_COLUMNS} FROM job_runs
                      WHERE {ONEOFF} AND bucket = ? AND status IN {} AND kind IN {HELD_KINDS_SQL}",
                    active_sql()
                ),
                params![bucket],
                self.run_row(),
            )
            .optional()?)
    }

    /// The job that a queued one-off of a held kind waits behind on the one-at-a-time
    /// lane: the running one, else the oldest one queued before it. `None` for any
    /// other job, and for one that waits for a time (`not_before`).
    pub fn oneoff_blocker(&self, job: &JobRun) -> Result<Option<JobRun>, ConfigDbError> {
        if !job.waits_in_serial_lane() {
            return Ok(None);
        }
        Ok(self
            .conn()
            .query_row(
                &format!(
                    "SELECT {RUN_COLUMNS} FROM job_runs
                      WHERE {ONEOFF} AND id != ?1 AND kind IN {HELD_KINDS_SQL}
                        AND (status IN ('running','cancelling')
                             OR (status = 'queued' AND id < ?1
                                 AND (lease_owner IS NULL OR lease_owner != '{deferred}')))
                      ORDER BY (status = 'queued') ASC, id ASC LIMIT 1",
                    deferred = super::DEFERRED_OWNER
                ),
                params![job.id],
                self.run_row(),
            )
            .optional()?)
    }

    /// The newest one-off of `kind` on `bucket` (any status).
    pub fn oneoff_latest_for_bucket(
        &self,
        bucket: &str,
        kind: &str,
    ) -> Result<Option<JobRun>, ConfigDbError> {
        Ok(self
            .conn()
            .query_row(
                &format!(
                    "SELECT {RUN_COLUMNS} FROM job_runs
                      WHERE {ONEOFF} AND bucket = ? AND kind = ? ORDER BY id DESC LIMIT 1"
                ),
                params![bucket, kind],
                self.run_row(),
            )
            .optional()?)
    }

    /// The newest run of `kind` whose shared lease is `key`
    /// ([`Kind::lease_scope_field`]: the rule of a verify, the scan of a
    /// scan); `active_only`: only a queued, running or cancelling one.
    pub fn oneoff_latest_by(
        &self,
        kind: Kind,
        key: &str,
        active_only: bool,
    ) -> Result<Option<JobRun>, ConfigDbError> {
        let Some(field) = kind.lease_scope_field() else {
            return Ok(None);
        };
        Ok(self
            .conn()
            .query_row(
                &format!(
                    "SELECT {RUN_COLUMNS} FROM job_runs
                      WHERE {ONEOFF} AND kind = ?1 AND json_extract(scope, ?2) = ?3
                        AND (?4 = 0 OR status IN {})
                      ORDER BY id DESC LIMIT 1",
                    active_sql()
                ),
                params![kind.as_str(), field, key, active_only],
                self.run_row(),
            )
            .optional()?)
    }

    /// The queued, running and cancelling runs of `kind`, oldest first.
    pub fn oneoff_active_of_kind(&self, kind: Kind) -> Result<Vec<JobRun>, ConfigDbError> {
        let mut stmt = self.conn().prepare(&format!(
            "SELECT {RUN_COLUMNS} FROM job_runs
              WHERE {ONEOFF} AND kind = ? AND status IN {} ORDER BY id",
            active_sql()
        ))?;
        let rows = stmt
            .query_map(params![kind.as_str()], self.run_row())?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// The write-gate arms of the active one-offs: the ONE input of
    /// `WriteGate::sync_from`. A delete never gates; a reencrypt gates
    /// unless its rewrites are conditional; a pre-flip migrate gates its
    /// bucket AND its transient staging route; a post-flip migrate
    /// (cleanup) gates nothing.
    pub fn oneoff_gate_arms(&self) -> Result<Vec<GateArm>, ConfigDbError> {
        let mut stmt = self.conn().prepare(&format!(
            "SELECT id, COALESCE(bucket, ''), kind, phase, params FROM job_runs
              WHERE {ONEOFF} AND status IN {}",
            active_sql()
        ))?;
        let rows: Vec<(i64, String, String, String, Option<String>)> = stmt
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut arms = Vec::new();
        for (job_id, bucket, kind, phase, params) in rows {
            if !crate::jobs::Kind::parse(&kind).is_some_and(crate::jobs::Kind::holds_bucket) {
                continue;
            }
            if kind == "reencrypt"
                && crate::maintenance::conversion::ReencryptParams::of(params.as_deref())
                    .conditional_writes
            {
                continue;
            }
            let migrate = kind == "migrate";
            if migrate {
                // `flip` stays gated: a crash can persist phase="flip" before
                // the flip runs, leaving the bucket routed to source.
                if !crate::maintenance::migrate::gate_armed_during(&phase) {
                    continue;
                }
                if let Some(t) = params
                    .as_deref()
                    .and_then(|p| crate::maintenance::migrate::parse_params(p).ok())
                {
                    arms.push(GateArm {
                        job_id,
                        key: t.transient_key,
                        kind: kind.clone(),
                        migrate_source: false,
                    });
                }
            }
            arms.push(GateArm {
                job_id,
                key: bucket,
                kind,
                migrate_source: migrate,
            });
        }
        Ok(arms)
    }

    /// Transient route keys (`__dgmigrate_*`) of ACTIVE migrate jobs: the
    /// boot reconcile leaves these for the resumed job.
    pub fn oneoff_active_transient_keys(&self) -> Result<Vec<String>, ConfigDbError> {
        let mut stmt = self.conn().prepare(&format!(
            "SELECT params FROM job_runs WHERE {ONEOFF} AND kind = 'migrate' AND status IN {}",
            active_sql()
        ))?;
        let rows: Vec<Option<String>> = stmt
            .query_map([], |r| r.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows
            .into_iter()
            .flatten()
            .filter_map(|p| {
                serde_json::from_str::<serde_json::Value>(&p)
                    .ok()
                    .and_then(|v| v.get("transient_key")?.as_str().map(String::from))
            })
            .collect())
    }

    /// Claim the oldest claimable one-off of `lane` (`None`: any kind): take
    /// its lease and apply [`RunEvent::Claim`], in ONE transaction. A
    /// `cancelling` migrate is claimable (its worker runs the unwind).
    pub fn oneoff_claim_next(
        &self,
        lane: Option<Lane>,
        owner: &str,
        now: i64,
        lease_ttl_secs: i64,
    ) -> Result<Option<JobRun>, ConfigDbError> {
        // NULL: any kind; 1: only the kinds that hold their bucket; 0: the others.
        let held: Option<bool> = lane.map(|l| l == Lane::Serial);
        let claimable = "(status = 'queued' OR (status = 'cancelling' AND kind = 'migrate'))";
        // Only narrows which row to try: the transaction re-checks it.
        let candidate: Option<i64> = self
            .conn()
            .query_row(
                &format!(
                    "SELECT id FROM job_runs
                      WHERE {ONEOFF} AND {claimable}
                        AND (lease_owner IS NULL OR lease_expires_at IS NULL OR lease_expires_at < ?1)
                        AND (?2 IS NULL OR (kind IN {HELD_KINDS_SQL}) = ?2)
                      ORDER BY id ASC LIMIT 1"
                ),
                params![now, held],
                |r| r.get(0),
            )
            .optional()?;
        let Some(id) = candidate else {
            return Ok(None);
        };
        let claimed = self.db.atomic(|db| {
            if !super::try_acquire_lease(&db.conn, &LeaseRow::run(id), owner, now, lease_ttl_secs)?
            {
                return Ok(false);
            }
            let n = db.conn.execute(
                &format!(
                    "UPDATE job_runs
                        SET status = {}, started_at = COALESCE(started_at, ?1), updated_at = ?1
                      WHERE id = ?2 AND lease_owner = ?3 AND {claimable}",
                    case_sql(RunEvent::Claim)
                ),
                params![now, id, owner],
            )?;
            if n == 0 {
                // Slipped out of 'queued' (cancelled): roll the lease back.
                return Err(ConfigDbError::Refused("claim lost".into()));
            }
            Ok(true)
        });
        match claimed {
            Ok(true) => self.run(id),
            Ok(false) | Err(ConfigDbError::Refused(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Renew the lease of a claimed one-off. False: it lapsed or another
    /// owner took it, and the worker MUST stop.
    pub fn oneoff_heartbeat(
        &self,
        id: i64,
        owner: &str,
        now: i64,
        lease_ttl_secs: i64,
    ) -> Result<bool, ConfigDbError> {
        super::renew_lease(self.conn(), &LeaseRow::run(id), owner, now, lease_ttl_secs)
    }

    /// Store the phase, cursor and progress of a running one-off (once per
    /// page). The adoption and changed counts stay as the DB has them.
    pub fn oneoff_update_progress(
        &self,
        id: i64,
        phase: &str,
        counters: &RunCounters,
        cursor: Option<&str>,
    ) -> Result<(), ConfigDbError> {
        update_progress(self.conn(), id, phase, counters, cursor)
    }

    /// [`Self::oneoff_update_progress`] as a `synchronous = FULL` commit: for
    /// a save an irreversible step depends on (a migrate phase).
    pub fn oneoff_update_progress_durable(
        &self,
        id: i64,
        phase: &str,
        counters: &RunCounters,
        cursor: Option<&str>,
    ) -> Result<(), ConfigDbError> {
        self.db
            .durable(|conn| update_progress(conn, id, phase, counters, cursor))
    }

    /// Request cancellation ([`RunEvent::Cancel`]). A queued migrate that
    /// already ran gets [`RunEvent::CancelUnwind`]: only its worker can
    /// remove its staging route and copies. One durable (FULL) commit:
    /// a lost cancel would let a delete run that its Undo stopped.
    pub fn oneoff_request_cancel(&self, id: i64) -> Result<CancelOutcome, ConfigDbError> {
        self.db
            .durable(|conn| request_cancel(self.db.uid, conn, id))
    }

    /// Remove an ENDED one-off and its failures. False when it is active or
    /// does not exist.
    pub fn oneoff_delete_finished(&self, id: i64) -> Result<bool, ConfigDbError> {
        self.db.atomic(|db| {
            let n = db.conn.execute(
                &format!(
                    "DELETE FROM job_runs WHERE id = ? AND {ONEOFF} AND status NOT IN {}",
                    active_sql()
                ),
                params![id],
            )?;
            if n > 0 {
                db.conn
                    .execute("DELETE FROM job_failures WHERE run_id = ?", params![id])?;
            }
            Ok(n > 0)
        })
    }

    /// Settle a one-off ([`RunEvent::Settle`]) and clear its lease. An
    /// ended row is immutable: a phase that settled with a note keeps it.
    pub fn oneoff_finish(
        &self,
        id: i64,
        status: RunStatus,
        note: Option<&str>,
    ) -> Result<(), ConfigDbError> {
        let now = current_unix_seconds();
        let n = self.conn().execute(
            &format!(
                "UPDATE job_runs
                    SET status = ?1, note = ?2, finished_at = ?3, updated_at = ?3,
                        lease_owner = NULL, lease_expires_at = NULL
                  WHERE id = ?4 AND {ONEOFF} AND status IN {}",
                from_sql(RunEvent::Settle(status))
            ),
            params![status, note, now, id],
        )?;
        if n > 0 {
            forget_ended(self.db.uid, self.conn(), id);
        }
        Ok(())
    }

    /// Hand back a one-off this owner stops because the process shuts down
    /// ([`RunEvent::HandBack`]) and release the lease, so the next boot
    /// resumes it at once.
    pub fn oneoff_release_for_resume(&self, id: i64, owner: &str) -> Result<bool, ConfigDbError> {
        let n = self.conn().execute(
            &format!(
                "UPDATE job_runs
                    SET status = {}, lease_owner = NULL, lease_expires_at = NULL, updated_at = ?1
                  WHERE id = ?2 AND {ONEOFF} AND status IN {} AND lease_owner = ?3",
                case_sql(RunEvent::HandBack),
                from_sql(RunEvent::HandBack)
            ),
            params![current_unix_seconds(), id, owner],
        )?;
        Ok(n > 0)
    }

    /// Hand back a one-off whose backend is gated ([`RunEvent::HandBack`]):
    /// no worker claims it before `not_before` (the lease columns hold the
    /// wait), and `note` says why. It stays active, so its gate stays armed.
    pub fn oneoff_defer(
        &self,
        id: i64,
        owner: &str,
        not_before: i64,
        why: &str,
    ) -> Result<bool, ConfigDbError> {
        let n = self.conn().execute(
            &format!(
                "UPDATE job_runs
                    SET status = {}, lease_owner = ?6, lease_expires_at = ?1,
                        note = ?2, updated_at = ?3
                  WHERE id = ?4 AND {ONEOFF} AND status IN {} AND lease_owner = ?5",
                case_sql(RunEvent::HandBack),
                from_sql(RunEvent::HandBack)
            ),
            params![
                not_before,
                why,
                current_unix_seconds(),
                id,
                owner,
                super::DEFERRED_OWNER
            ],
        )?;
        Ok(n > 0)
    }

    /// Record that a job waited for DISK space while deletes into its bucket
    /// passed: `params.disk_wait = true`.
    pub fn oneoff_note_disk_wait(&self, id: i64) -> Result<bool, ConfigDbError> {
        let n = self.conn().execute(
            "UPDATE job_runs
                SET params = json_set(COALESCE(params, '{}'), '$.disk_wait', json('true'))
              WHERE id = ?",
            params![id],
        )?;
        Ok(n > 0)
    }

    /// The earliest time at or after `now` when an active one-off comes due
    /// by time alone (a deferral's `not_before`, or a lease that lapses).
    pub fn oneoff_next_due_at(&self, now: i64) -> Result<Option<i64>, ConfigDbError> {
        Ok(self.conn().query_row(
            &format!(
                "SELECT MIN(lease_expires_at) FROM job_runs
                  WHERE {ONEOFF} AND status IN {} AND lease_expires_at >= ?",
                active_sql()
            ),
            params![now],
            |r| r.get(0),
        )?)
    }

    /// Record a per-object failure of a one-off, keeping its newest
    /// `max_retained` (the adoption samples are bounded on their own). One
    /// commit. A job keeps one row per key (a key-less failure: per text): a later record of the
    /// same key replaces the row. Returns `true` when the key had no row before.
    pub fn oneoff_record_failure(
        &self,
        id: i64,
        object_key: &str,
        detail: Option<&str>,
        error: &str,
        max_retained: usize,
    ) -> Result<bool, ConfigDbError> {
        let adopted = crate::maintenance::conversion::ADOPTED_AFTER_CUTOFF;
        self.db.atomic(|db| {
            let replaced = db.conn.execute(
                "DELETE FROM job_failures
                  WHERE run_id = ?1 AND object_key = ?2
                    AND (object_key != '' OR error = ?3)
                    AND substr(error, 1, length(?4)) != ?4",
                params![id, object_key, error, adopted],
            )?;
            insert_oneoff_failure(db, id, object_key, detail, error)?;
            let deleted = db.conn.execute(
                "DELETE FROM job_failures
                  WHERE run_id = ?1 AND substr(error, 1, length(?3)) != ?3
                    AND id NOT IN (SELECT id FROM job_failures
                                    WHERE run_id = ?1 AND substr(error, 1, length(?3)) != ?3
                                    ORDER BY id DESC LIMIT ?2)",
                params![id, max_retained as i64, adopted],
            )?;
            if deleted + replaced > 0 {
                crate::config_db::reclaim_free_pages(&db.conn);
            }
            Ok(replaced == 0)
        })
    }

    /// Count one object that a re-encrypt job did not rewrite because a
    /// client wrote it after the job read it.
    pub fn oneoff_count_changed(&self, id: i64) -> Result<(), ConfigDbError> {
        bump_counter(self.conn(), id, "changed")
    }

    /// Count one object that a re-encrypt job sealed for the current
    /// location after its seal opened at a previous one.
    pub fn oneoff_count_relocated(&self, id: i64) -> Result<(), ConfigDbError> {
        bump_counter(self.conn(), id, "relocated")
    }

    /// Replace the params JSON of a one-off.
    pub fn oneoff_set_params(&self, id: i64, params: Option<&str>) -> Result<(), ConfigDbError> {
        self.conn().execute(
            "UPDATE job_runs SET params = ? WHERE id = ?",
            params![params, id],
        )?;
        Ok(())
    }

    /// Count one object that a re-encrypt job converted although a client
    /// could not read it, and keep its key with `note` in the failure ring
    /// while the job has fewer than [`ADOPTED_SAMPLES`] such rows. One commit.
    pub fn oneoff_record_adoption(
        &self,
        id: i64,
        object_key: &str,
        note: &str,
    ) -> Result<(), ConfigDbError> {
        let prefix = crate::maintenance::conversion::ADOPTED_AFTER_CUTOFF;
        self.db.atomic(|db| {
            bump_counter(&db.conn, id, "adopted")?;
            if db.jobs().oneoff_count_failures_with_prefix(id, prefix)? < ADOPTED_SAMPLES {
                insert_oneoff_failure(db, id, object_key, None, note)?;
            }
            Ok(())
        })
    }

    /// How many failure rows of a one-off start with `prefix`.
    pub fn oneoff_count_failures_with_prefix(
        &self,
        id: i64,
        prefix: &str,
    ) -> Result<i64, ConfigDbError> {
        Ok(self.conn().query_row(
            "SELECT COUNT(*) FROM job_failures WHERE run_id = ?1 AND substr(error, 1, length(?2)) = ?2",
            params![id, prefix],
            |r| r.get(0),
        )?)
    }

    /// The newest failures of a one-off.
    pub fn oneoff_failures(&self, id: i64, limit: usize) -> Result<Vec<JobFailure>, ConfigDbError> {
        let mut stmt = self.conn().prepare(&format!(
            "SELECT {FAILURE_COLUMNS} FROM job_failures WHERE run_id = ? ORDER BY id DESC LIMIT ?"
        ))?;
        let rows = stmt
            .query_map(params![id, limit as i64], row_to_failure)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// One-offs whose runner died ([`RunEvent::Abandoned`]): a running one
    /// is queued again with phase and cursor; a cancelling one is cancelled,
    /// except a migrate (its next claim runs the unwind). Only rows whose
    /// lease lapsed: the worker calls this on every poll tick. Returns the
    /// number queued again.
    pub fn oneoff_requeue_abandoned(&self) -> Result<usize, ConfigDbError> {
        let now = current_unix_seconds();
        let lapsed = "(lease_owner IS NULL OR lease_expires_at IS NULL OR lease_expires_at < ?1)";
        let ev = RunEvent::Abandoned;
        let cancelling = ended_ids(
            self.conn(),
            &format!("{ONEOFF} AND status = 'cancelling' AND kind != 'migrate' AND {lapsed}"),
            now,
        );
        self.conn().execute(
            &format!(
                "UPDATE job_runs
                    SET status = {}, lease_owner = NULL, lease_expires_at = NULL,
                        finished_at = ?1, updated_at = ?1
                  WHERE {ONEOFF} AND status = 'cancelling' AND kind != 'migrate' AND {lapsed}",
                case_sql(ev)
            ),
            params![now],
        )?;
        for id in cancelling {
            forget_ended(self.db.uid, self.conn(), id);
        }
        let n = self.conn().execute(
            &format!(
                "UPDATE job_runs
                    SET status = {}, lease_owner = NULL, lease_expires_at = NULL, updated_at = ?1
                  WHERE {ONEOFF} AND status = 'running' AND {lapsed}",
                case_sql(ev)
            ),
            params![now],
        )?;
        Ok(n)
    }
}

fn insert_oneoff_failure(
    db: &crate::config_db::JobsDb,
    id: i64,
    object_key: &str,
    detail: Option<&str>,
    error: &str,
) -> Result<(), ConfigDbError> {
    db.conn.execute(
        "INSERT INTO job_failures (run_id, kind, rule, object_key, detail, error, at)
         SELECT id, kind, NULL, ?2, ?3, ?4, ?5 FROM job_runs WHERE id = ?1",
        params![id, object_key, detail, error, current_unix_seconds()],
    )?;
    Ok(())
}

/// Add one to a counter of a run's counters JSON.
fn bump_counter(
    conn: &rusqlite::Connection,
    id: i64,
    field: &'static str,
) -> Result<(), ConfigDbError> {
    let path = format!("$.{field}");
    conn.execute(
        "UPDATE job_runs
            SET counters = json_set(COALESCE(counters, '{}'), ?1,
                                    COALESCE(json_extract(counters, ?1), 0) + 1)
          WHERE id = ?2",
        params![path, id],
    )?;
    Ok(())
}

fn update_progress(
    conn: &rusqlite::Connection,
    id: i64,
    phase: &str,
    c: &RunCounters,
    cursor: Option<&str>,
) -> Result<(), ConfigDbError> {
    conn.execute(
        "UPDATE job_runs
            SET phase = ?1, cursor = ?2, updated_at = ?3,
                counters = json_set(COALESCE(counters, '{}'),
                                    '$.total', ?4, '$.processed', ?5, '$.skipped', ?6,
                                    '$.failed', ?7, '$.bytes', ?8, '$.deleted', ?9,
                                    '$.in_place', ?10, '$.stored_bytes', ?11, '$.pages', ?12,
                                    '$.deferred', ?13, '$.at_cursor', json(?14))
          WHERE id = ?15 AND rule IS NULL AND status IN ('running','cancelling')",
        params![
            phase,
            cursor,
            current_unix_seconds(),
            c.total,
            c.processed,
            c.skipped,
            c.failed,
            c.bytes,
            c.deleted,
            c.in_place,
            c.stored_bytes,
            c.pages,
            c.deferred,
            serde_json::to_string(&c.at_cursor).unwrap_or_else(|_| "null".into()),
            id
        ],
    )?;
    Ok(())
}

/// The ids of the rows that `condition` selects (`?1` = now).
fn ended_ids(conn: &rusqlite::Connection, condition: &str, now: i64) -> Vec<i64> {
    let Ok(mut stmt) = conn.prepare(&format!("SELECT id FROM job_runs WHERE {condition}")) else {
        return Vec::new();
    };
    stmt.query_map(params![now], |r| r.get(0))
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
}

/// A one-off ended: the process forgets what it kept of its walks.
fn forget_ended(db_uid: u64, conn: &rusqlite::Connection, id: i64) {
    let created = conn.query_row("SELECT created_at FROM job_runs WHERE id = ?", [id], |r| {
        r.get::<_, i64>(0)
    });
    if let Ok(created_at) = created {
        crate::maintenance::forget_ended_job(db_uid, id, created_at);
    }
}

/// The statements of [`JobStore::oneoff_request_cancel`].
fn request_cancel(
    db_uid: u64,
    conn: &rusqlite::Connection,
    id: i64,
) -> Result<CancelOutcome, ConfigDbError> {
    let now = current_unix_seconds();
    let ran_migrate = "kind = 'migrate' AND started_at IS NOT NULL";
    let n = conn.execute(
        &format!(
            "UPDATE job_runs SET status = {}, finished_at = ?1, updated_at = ?1
              WHERE id = ?2 AND {ONEOFF} AND status = 'queued' AND NOT ({ran_migrate})",
            case_sql(RunEvent::Cancel)
        ),
        params![now, id],
    )?;
    if n > 0 {
        forget_ended(db_uid, conn, id);
        return Ok(CancelOutcome::CancelledImmediately);
    }
    let n = conn.execute(
        &format!(
            "UPDATE job_runs SET status = 'cancelling', updated_at = ?1
              WHERE id = ?2 AND {ONEOFF}
                AND ((status IN {cancel} AND status != 'queued')
                     OR (status IN {unwind} AND {ran_migrate}))",
            cancel = from_sql(RunEvent::Cancel),
            unwind = from_sql(RunEvent::CancelUnwind),
        ),
        params![now, id],
    )?;
    if n > 0 {
        return Ok(CancelOutcome::CancelRequested);
    }
    Ok(CancelOutcome::NotActive)
}
