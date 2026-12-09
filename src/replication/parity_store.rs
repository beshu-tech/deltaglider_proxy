// SPDX-License-Identifier: BUSL-1.1

//! The replication tables outside the job spine: the Verify (parity)
//! result and its per-object cache, and the consecutive-failure ledger that
//! poison-skips an object. Their rows are rule-keyed; a rule delete purges
//! them (`JobStore::rules_reconcile`).

use crate::config_db::job_store::{self, LeaseRow};
use crate::config_db::{ConfigDbError, JobsDb};
use rusqlite::{params, OptionalExtension};

pub use crate::config_db::job_store::current_unix_seconds;

/// One row of the consecutive-failure ledger (`replication_object_failures`).
/// Distinct from the failure ring of the job store (`job_failures`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectFailure {
    pub consecutive_failures: u32,
    pub last_error: String,
    pub last_failed_at: i64,
}

/// A poisoned object is retried once per this window so a transient cause can
/// recover automatically (1 hour).
pub(crate) const POISON_RETRY_SECS: i64 = 3600;

use std::sync::atomic::{AtomicU64, Ordering};

/// Counter bumped when an event-driven drain advances its cursor. Tests poll it
/// through `GET /_/api/admin/versions` instead of sleeping. Process-local.
static REPLICATION_EVENT_VERSION: AtomicU64 = AtomicU64::new(0);

pub fn bump_replication_event_version() -> u64 {
    REPLICATION_EVENT_VERSION.fetch_add(1, Ordering::SeqCst) + 1
}
pub fn current_replication_event_version() -> u64 {
    REPLICATION_EVENT_VERSION.load(Ordering::SeqCst)
}

impl JobsDb {
    /// Record one consecutive failure for a single (rule, source_key).
    /// Upserts, incrementing the consecutive counter, and returns the new
    /// count. Cleared by `replication_clear_object_failure` on any success.
    pub fn replication_record_object_failure(
        &self,
        rule: &str,
        key: &str,
        err: &str,
        now: i64,
    ) -> Result<u32, ConfigDbError> {
        self.atomic(|db| {
            db.conn.execute(
                "INSERT INTO replication_object_failures
                (rule_name, source_key, consecutive_failures, last_error, last_failed_at)
             VALUES (?, ?, 1, ?, ?)
             ON CONFLICT(rule_name, source_key) DO UPDATE SET
                consecutive_failures = consecutive_failures + 1,
                last_error           = excluded.last_error,
                last_failed_at       = excluded.last_failed_at",
                params![rule, key, err, now],
            )?;
            let count: i64 = db.conn.query_row(
                "SELECT consecutive_failures FROM replication_object_failures
             WHERE rule_name = ? AND source_key = ?",
                params![rule, key],
                |r| r.get(0),
            )?;
            Ok(count.max(0) as u32)
        })
    }

    /// Clear the consecutive-failure ledger row for a (rule, source_key).
    /// Called on a successful copy so a transient blip can't permanently
    /// skip the object.
    pub fn replication_clear_object_failure(
        &self,
        rule: &str,
        key: &str,
    ) -> Result<(), ConfigDbError> {
        self.conn.execute(
            "DELETE FROM replication_object_failures
             WHERE rule_name = ? AND source_key = ?",
            params![rule, key],
        )?;
        Ok(())
    }

    /// Skip a poisoned object — but NOT forever. Once an object crosses
    /// `threshold` consecutive failures we skip it on most runs, yet allow ONE
    /// retry every `POISON_RETRY_SECS` (via `last_failed_at` age at `now`) so a
    /// transient cause (a backend outage that mass-poisoned a page, a since-
    /// fixed permission) recovers automatically: the retry either succeeds and
    /// clears the ledger, or re-fails and re-arms the backoff. Without the age
    /// window a poisoned object was skipped permanently.
    pub fn replication_object_skipped(
        &self,
        rule: &str,
        key: &str,
        threshold: u32,
        now: i64,
    ) -> Result<bool, ConfigDbError> {
        if threshold == 0 {
            return Ok(false);
        }
        let row: Option<(i64, i64)> = self
            .conn
            .query_row(
                "SELECT consecutive_failures, last_failed_at
                   FROM replication_object_failures
                  WHERE rule_name = ? AND source_key = ?",
                params![rule, key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((count, last_failed_at)) = row else {
            return Ok(false);
        };
        if count < threshold as i64 {
            return Ok(false);
        }
        // Poisoned — but give it a retry once the backoff window has elapsed.
        Ok(now - last_failed_at < POISON_RETRY_SECS)
    }

    /// Bounded join over the per-object failure ledger for a fixed set of
    /// SAMPLED keys (≤300 from a parity audit). Chunks the `IN (…)` list at
    /// 500 params; empty `keys` returns an empty map WITHOUT touching the DB.
    pub fn replication_object_failures_for_keys(
        &self,
        rule: &str,
        keys: &[&str],
    ) -> Result<std::collections::HashMap<String, ObjectFailure>, ConfigDbError> {
        let mut out = std::collections::HashMap::new();
        if keys.is_empty() {
            return Ok(out);
        }
        for chunk in keys.chunks(500) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT source_key, consecutive_failures, last_error, last_failed_at
                 FROM replication_object_failures
                 WHERE rule_name = ? AND source_key IN ({placeholders})"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let mut binds: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(chunk.len() + 1);
            binds.push(&rule);
            for k in chunk {
                binds.push(k);
            }
            let rows = stmt.query_map(binds.as_slice(), |r| {
                let key: String = r.get(0)?;
                let count: i64 = r.get(1)?;
                Ok((
                    key,
                    ObjectFailure {
                        consecutive_failures: count.max(0) as u32,
                        last_error: r.get(2)?,
                        last_failed_at: r.get(3)?,
                    },
                ))
            })?;
            for row in rows {
                let (k, v) = row?;
                out.insert(k, v);
            }
        }
        Ok(out)
    }

    // ── Parity per-object logical-metadata cache (v18) ────────────────────────
    // The expensive part of a parity audit is recovering each DELTA object's
    // LOGICAL (sha256, size, etag) — only a per-object HEAD gives it, since the
    // lite LIST carries the delta-blob size/etag. This cache stores that logical
    // metadata keyed by the DEST-namespace key so a re-verify (and the first
    // verify of anything the replication worker copied) is HEAD-free.

    /// Bulk-lookup cached logical metadata for `dest_keys` under a rule.
    /// Returns only the keys present in the cache (a miss → HEAD needed).
    pub fn parity_cache_get_many(
        &self,
        rule: &str,
        side: ParitySide,
        dest_keys: &[&str],
    ) -> Result<std::collections::HashMap<String, ParityCacheEntry>, ConfigDbError> {
        let mut out = std::collections::HashMap::new();
        if dest_keys.is_empty() {
            return Ok(out);
        }
        let side = side.as_str();
        for chunk in dest_keys.chunks(500) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT dest_key, sha256, size, etag, stored_etag, created_at
                 FROM replication_parity_objects
                 WHERE rule_name = ? AND side = ? AND dest_key IN ({placeholders})"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let mut binds: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(chunk.len() + 2);
            binds.push(&rule);
            binds.push(&side);
            for k in chunk {
                binds.push(k);
            }
            let rows = stmt.query_map(binds.as_slice(), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    ParityCacheEntry {
                        sha256: r.get(1)?,
                        size: r.get::<_, i64>(2)? as u64,
                        etag: r.get(3)?,
                        stored_etag: r.get(4)?,
                        created_at: r.get(5)?,
                    },
                ))
            })?;
            for row in rows {
                let (k, v) = row?;
                out.insert(k, v);
            }
        }
        Ok(out)
    }

    /// Batch-upsert logical metadata for objects on ONE side of a rule (one
    /// transaction). Source and dest are SEPARATE rows (the `side` discriminator)
    /// — they must never share a cache row even when keys coincide (whole-bucket
    /// mirror where source.prefix == dest.prefix), or a source read would get the
    /// dest's metadata and vice versa (a structural false "in sync").
    pub fn parity_cache_put_many(
        &mut self,
        rule: &str,
        side: ParitySide,
        entries: &[(String, ParityCacheEntry)],
        now: i64,
    ) -> Result<(), ConfigDbError> {
        if entries.is_empty() {
            return Ok(());
        }
        let side = side.as_str();
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO replication_parity_objects
                    (rule_name, side, dest_key, sha256, size, etag, stored_etag, created_at, updated_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(rule_name, side, dest_key) DO UPDATE SET
                    sha256 = excluded.sha256,
                    size = excluded.size,
                    etag = excluded.etag,
                    stored_etag = excluded.stored_etag,
                    created_at = excluded.created_at,
                    updated_at = excluded.updated_at",
            )?;
            for (key, e) in entries {
                stmt.execute(rusqlite::params![
                    rule,
                    side,
                    key,
                    e.sha256,
                    e.size as i64,
                    e.etag,
                    e.stored_etag,
                    e.created_at,
                    now
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Drop the entire parity cache for a rule (both sides). Called on rule
    /// removal (orphan cleanup).
    pub fn parity_cache_clear(&self, rule: &str) -> Result<(), ConfigDbError> {
        self.conn.execute(
            "DELETE FROM replication_parity_objects WHERE rule_name = ?",
            [rule],
        )?;
        Ok(())
    }

    /// One page of a rule's cached keys on `side`, in key order, after
    /// `after` (from the start when `None`): the read half of a prune that
    /// holds the DB lock for at most `limit` rows at a time.
    pub fn parity_cache_keys_after(
        &self,
        rule: &str,
        side: ParitySide,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<String>, ConfigDbError> {
        let mut stmt = self.conn.prepare(
            "SELECT dest_key FROM replication_parity_objects
             WHERE rule_name = ? AND side = ? AND dest_key > ?
             ORDER BY dest_key LIMIT ?",
        )?;
        let rows = stmt.query_map(
            rusqlite::params![rule, side.as_str(), after.unwrap_or(""), limit as i64],
            |r| r.get::<_, String>(0),
        )?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// Delete a rule's cached rows of `keys` on `side`, then give the freed
    /// pages back to the disk (the sync uploads the whole file). Returns
    /// the rows deleted.
    pub fn parity_cache_delete(
        &mut self,
        rule: &str,
        side: ParitySide,
        keys: &[&str],
    ) -> Result<usize, ConfigDbError> {
        let side = side.as_str();
        let tx = self.conn.transaction()?;
        let mut removed = 0;
        for chunk in keys.chunks(500) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "DELETE FROM replication_parity_objects
                 WHERE rule_name = ? AND side = ? AND dest_key IN ({placeholders})"
            );
            let mut binds: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(chunk.len() + 2);
            binds.push(&rule);
            binds.push(&side);
            for k in chunk {
                binds.push(k);
            }
            removed += tx.execute(&sql, binds.as_slice())?;
        }
        tx.commit()?;
        crate::config_db::reclaim_free_pages(&self.conn);
        Ok(removed)
    }

    // ── Parity RESULT cache + background-job lease (v19) ──────────────────────

    /// Load the cached parity result row for a rule (status + last outcome).
    pub fn parity_result_load(&self, rule: &str) -> Result<Option<ParityResultRow>, ConfigDbError> {
        let row = self
            .conn
            .query_row(
                "SELECT status, scanned_at, progress_scanned, progress_total, outcome_json, last_error
                 FROM replication_parity WHERE rule_name = ?",
                [rule],
                |r| {
                    Ok(ParityResultRow {
                        status: r.get(0)?,
                        scanned_at: r.get(1)?,
                        progress_scanned: r.get(2)?,
                        progress_total: r.get(3)?,
                        outcome_json: r.get(4)?,
                        last_error: r.get(5)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    /// Mark a rule's parity audit as RUNNING (clears the prior outcome's error,
    /// keeps the last outcome_json visible while the new scan runs). `est_total`
    /// seeds `progress_total` with an ESTIMATE (the prior run's object count) so
    /// the bar goes determinate from the first poll instead of showing a rising
    /// count against a zero denominator (the "looked frozen" kill). Each phase
    /// then sets its own total (`parity_result_set_phase`). Pass
    /// 0 on a first-ever run (no prior estimate → indeterminate, as before).
    pub fn parity_result_set_running(
        &self,
        rule: &str,
        est_total: i64,
        now: i64,
    ) -> Result<(), ConfigDbError> {
        self.conn.execute(
            "INSERT INTO replication_parity (rule_name, status, progress_scanned, progress_total, updated_at)
             VALUES (?, 'running', 0, ?, ?)
             ON CONFLICT(rule_name) DO UPDATE SET
                status = 'running', progress_scanned = 0, progress_total = ?, last_error = NULL, updated_at = ?",
            params![rule, est_total, now, est_total, now],
        )?;
        Ok(())
    }

    /// Enter a new phase of a running parity audit: its count starts at 0
    /// against `total` (0 = unknown → indeterminate bar).
    pub fn parity_result_set_phase(
        &self,
        rule: &str,
        total: i64,
        now: i64,
    ) -> Result<(), ConfigDbError> {
        self.conn.execute(
            "UPDATE replication_parity SET progress_scanned = 0, progress_total = ?, updated_at = ?
             WHERE rule_name = ?",
            params![total, now, rule],
        )?;
        Ok(())
    }

    /// Update the live progress counter of a running parity audit.
    /// Called by the audit on a throttled cadence (every N list pages / HEAD
    /// completions) — feeds the live count + rate + x-of-y bar in the UI.
    pub fn parity_result_progress(
        &self,
        rule: &str,
        scanned: i64,
        now: i64,
    ) -> Result<(), ConfigDbError> {
        self.conn.execute(
            "UPDATE replication_parity SET progress_scanned = ?, updated_at = ?
             WHERE rule_name = ?",
            params![scanned, now, rule],
        )?;
        Ok(())
    }

    /// Persist a COMPLETED parity audit (the serialized outcome + verdict).
    pub fn parity_result_done(
        &self,
        rule: &str,
        in_sync: bool,
        outcome_json: &str,
        now: i64,
    ) -> Result<(), ConfigDbError> {
        self.conn.execute(
            "INSERT INTO replication_parity
                (rule_name, status, scanned_at, in_sync, outcome_json, last_error, updated_at)
             VALUES (?, 'done', ?, ?, ?, NULL, ?)
             ON CONFLICT(rule_name) DO UPDATE SET
                status = 'done', scanned_at = ?, in_sync = ?,
                outcome_json = ?, last_error = NULL, updated_at = ?",
            params![
                rule,
                now,
                in_sync as i64,
                outcome_json,
                now,
                now,
                in_sync as i64,
                outcome_json,
                now
            ],
        )?;
        Ok(())
    }

    /// Mark a parity audit FAILED with the error message.
    pub fn parity_result_failed(
        &self,
        rule: &str,
        error: &str,
        now: i64,
    ) -> Result<(), ConfigDbError> {
        self.conn.execute(
            "INSERT INTO replication_parity (rule_name, status, last_error, updated_at)
             VALUES (?, 'failed', ?, ?)
             ON CONFLICT(rule_name) DO UPDATE SET
                status = 'failed', last_error = ?, updated_at = ?",
            params![rule, error, now, error, now],
        )?;
        Ok(())
    }

    /// Request cancellation: flip a RUNNING audit to 'cancelling'. The scan loop
    /// polls this between pages and bails. No-op (returns false) if the row isn't
    /// currently running. Returns true if a running audit was signalled.
    pub fn parity_request_cancel(&self, rule: &str, now: i64) -> Result<bool, ConfigDbError> {
        let n = self.conn.execute(
            "UPDATE replication_parity SET status = 'cancelling', updated_at = ?
             WHERE rule_name = ? AND status = 'running'",
            params![now, rule],
        )?;
        Ok(n > 0)
    }

    /// Settle a cancelled audit to its terminal 'cancelled' state.
    pub fn parity_result_cancelled(&self, rule: &str, now: i64) -> Result<(), ConfigDbError> {
        self.conn.execute(
            "UPDATE replication_parity
             SET status = 'cancelled', last_error = NULL, updated_at = ?
             WHERE rule_name = ?",
            params![now, rule],
        )?;
        Ok(())
    }

    /// Try to acquire the parity background-job lease for a rule.
    pub fn parity_try_acquire_lease(
        &self,
        rule: &str,
        owner: &str,
        now: i64,
        ttl_secs: i64,
    ) -> Result<bool, ConfigDbError> {
        // Ensure a row exists so the lease UPDATE has a target.
        self.conn.execute(
            "INSERT OR IGNORE INTO replication_parity (rule_name, updated_at) VALUES (?, ?)",
            params![rule, now],
        )?;
        job_store::try_acquire_lease(&self.conn, &LeaseRow::parity(rule), owner, now, ttl_secs)
    }

    /// True when SOME owner holds an unexpired parity (verify) lease on the
    /// rule — an in-flight background verify. The delete-rule H2 guard consults
    /// it so a rule isn't purged out from under a running scan (finding #30).
    pub fn parity_lease_is_held(&self, rule: &str, now: i64) -> Result<bool, ConfigDbError> {
        job_store::lease_is_held(&self.conn, &LeaseRow::parity(rule), now)
    }

    /// Renew the parity lease this owner still holds (heartbeat during a long
    /// scan). Returns false if the owner lost it (lapsed / taken) — the caller
    /// should then stop, since another owner may have started a fresh scan.
    pub fn parity_renew_lease(
        &self,
        rule: &str,
        owner: &str,
        now: i64,
        ttl_secs: i64,
    ) -> Result<bool, ConfigDbError> {
        job_store::renew_lease(&self.conn, &LeaseRow::parity(rule), owner, now, ttl_secs)
    }

    /// Release the parity lease this owner holds.
    pub fn parity_release_lease(&self, rule: &str, owner: &str) -> Result<(), ConfigDbError> {
        job_store::release_lease(&self.conn, &LeaseRow::parity(rule), owner)?;
        Ok(())
    }

    /// Boot reconcile: mark any in-flight row ('running' OR 'cancelling') failed
    /// (a previous process died mid-audit) AND clear its lease UNCONDITIONALLY.
    /// A process restart means the holding process is gone, so the lease is dead
    /// even if it hasn't expired — leaving it would block re-verify for the full
    /// TTL; and a row stuck at 'cancelling' would make the UI poll forever.
    /// Returns rows reconciled.
    pub fn parity_reconcile_on_boot(&self) -> Result<usize, ConfigDbError> {
        let now = current_unix_seconds();
        let n = self.conn.execute(
            "UPDATE replication_parity
             SET status = 'failed',
                 last_error = 'proxy restarted mid-audit',
                 leader_instance_id = NULL,
                 leader_expires_at = NULL,
                 updated_at = ?
             WHERE status IN ('running', 'cancelling')",
            params![now],
        )?;
        // Also clear any other stale (expired) leases on non-running rows.
        job_store::clear_stale_parity_leases(&self.conn, now)?;
        Ok(n)
    }

    /// Read-time zombie reaper: settle a row stuck 'running'/'cancelling' whose
    /// lease has EXPIRED. A live audit renews its lease every TTL/3 (heartbeat),
    /// so an expired lease on a running row means the task/process is dead —
    /// boot reconcile handles restarts, but this heals the case where the audit
    /// died WITHOUT a subsequent boot (SIGKILL of the task, a re-launch that
    /// crashed again), which otherwise leaves the UI polling 'running' forever.
    /// Returns true if it reaped this row. `now`-driven so it's pure/testable.
    pub fn parity_reap_if_dead(&self, rule: &str, now: i64) -> Result<bool, ConfigDbError> {
        let n = self.conn.execute(
            "UPDATE replication_parity
                SET status = 'failed',
                    last_error = 'proxy died mid-audit (lease expired)',
                    leader_instance_id = NULL,
                    leader_expires_at = NULL,
                    updated_at = ?
              WHERE rule_name = ?
                AND status IN ('running', 'cancelling')
                AND (leader_expires_at IS NULL OR leader_expires_at < ?)",
            params![now, rule, now],
        )?;
        Ok(n > 0)
    }

    /// Cheap status-only read for the per-page cancel check — avoids loading the
    /// (possibly large) outcome_json just to compare the status string.
    pub fn parity_status(&self, rule: &str) -> Result<Option<String>, ConfigDbError> {
        Ok(self
            .conn
            .query_row(
                "SELECT status FROM replication_parity WHERE rule_name = ?",
                [rule],
                |r| r.get::<_, String>(0),
            )
            .optional()?)
    }
}

/// The cached parity result row (the background-job state the UI polls).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParityResultRow {
    pub status: String,
    pub scanned_at: Option<i64>,
    pub progress_scanned: i64,
    /// Compare-phase denominator (0 = unknown → indeterminate bar).
    pub progress_total: i64,
    pub outcome_json: Option<String>,
    pub last_error: Option<String>,
}

/// Which side of a replication rule a cached parity entry describes. Source and
/// dest rows are kept distinct so a whole-bucket mirror (source.prefix ==
/// dest.prefix) can't collide them into one row → false "in sync".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParitySide {
    Source,
    Dest,
}

impl ParitySide {
    fn as_str(self) -> &'static str {
        match self {
            ParitySide::Source => "src",
            ParitySide::Dest => "dst",
        }
    }
}

/// Cached logical metadata for one object (what a parity compare needs), plus
/// `stored_etag` — the etag/md5 of the STORED blob as the lite LIST reports it
/// (delta-blob etag for a delta object; the real etag for passthrough). It is
/// the cheap CONTENT-VERSION token: a cache hit is only trusted when the current
/// lite `stored_etag` still matches, so an in-place overwrite (new bytes → new
/// stored etag) misses the cache and is re-read instead of reporting stale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParityCacheEntry {
    pub sha256: Option<String>,
    pub size: u64,
    pub etag: Option<String>,
    pub stored_etag: Option<String>,
    /// True object creation time (epoch millis) from the resolving HEAD — NOT the
    /// lite list's created_at, which on S3 is last_modified (H49).
    pub created_at: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> JobsDb {
        JobsDb::in_memory("testpass").expect("open in-memory db")
    }

    #[test]
    fn object_failure_record_increments_and_returns_count() {
        let db = db();
        assert_eq!(
            db.replication_record_object_failure("r", "k", "boom", 100)
                .unwrap(),
            1
        );
        assert_eq!(
            db.replication_record_object_failure("r", "k", "boom-again", 101)
                .unwrap(),
            2
        );
        // A different key has its own independent counter.
        assert_eq!(
            db.replication_record_object_failure("r", "other", "x", 102)
                .unwrap(),
            1
        );
    }

    #[test]
    fn object_failure_clear_resets_count() {
        let db = db();
        db.replication_record_object_failure("r", "k", "boom", 100)
            .unwrap();
        db.replication_record_object_failure("r", "k", "boom", 101)
            .unwrap();
        db.replication_clear_object_failure("r", "k").unwrap();
        // After clear, the next failure starts fresh at 1.
        assert_eq!(
            db.replication_record_object_failure("r", "k", "boom", 102)
                .unwrap(),
            1
        );
    }

    #[test]
    fn object_skipped_honours_threshold_and_zero_never() {
        let db = db();
        // last_failed_at will be 102; probe "now" just after it (within window).
        let now = 103;
        // No row yet → never skipped.
        assert!(!db.replication_object_skipped("r", "k", 3, now).unwrap());

        for i in 0..3 {
            db.replication_record_object_failure("r", "k", "boom", 100 + i)
                .unwrap();
        }
        // 3 >= 3 AND still within the retry backoff → skipped; 3 < 4 → not yet.
        assert!(db.replication_object_skipped("r", "k", 3, now).unwrap());
        assert!(!db.replication_object_skipped("r", "k", 4, now).unwrap());

        // threshold 0 = never skip, even with failures recorded.
        assert!(!db.replication_object_skipped("r", "k", 0, now).unwrap());

        // Clearing resets the predicate.
        db.replication_clear_object_failure("r", "k").unwrap();
        assert!(!db.replication_object_skipped("r", "k", 3, now).unwrap());
    }

    /// X-ray H4: a poisoned object must NOT be skipped forever — once the retry
    /// backoff elapses it gets one attempt (so a transient/mass-poison cause
    /// recovers). Without the age window it was permanently skipped.
    #[test]
    fn poisoned_object_is_retried_after_backoff() {
        let db = db();
        for i in 0..3 {
            db.replication_record_object_failure("r", "k", "boom", 100 + i)
                .unwrap();
        }
        // Just after the last failure (t=102): still within backoff → skipped.
        assert!(db.replication_object_skipped("r", "k", 3, 200).unwrap());
        // Past POISON_RETRY_SECS (3600s) → retry allowed (not skipped).
        assert!(!db
            .replication_object_skipped("r", "k", 3, 102 + POISON_RETRY_SECS + 1)
            .unwrap());
    }

    #[test]
    fn object_failures_for_keys_returns_present_only() {
        let db = db();
        db.replication_record_object_failure("r", "a", "err-a", 10)
            .unwrap();
        db.replication_record_object_failure("r", "a", "err-a2", 20)
            .unwrap();
        db.replication_record_object_failure("r", "b", "err-b", 30)
            .unwrap();

        let got = db
            .replication_object_failures_for_keys("r", &["a", "b", "c"])
            .unwrap();
        assert_eq!(got.len(), 2, "absent key 'c' is omitted");
        let a = got.get("a").unwrap();
        assert_eq!(a.consecutive_failures, 2);
        assert_eq!(a.last_error, "err-a2");
        assert_eq!(a.last_failed_at, 20);
        assert_eq!(got.get("b").unwrap().consecutive_failures, 1);
        assert!(!got.contains_key("c"));
    }

    #[test]
    fn object_failures_for_keys_empty_skips_query() {
        let db = db();
        let got = db.replication_object_failures_for_keys("r", &[]).unwrap();
        assert!(got.is_empty());
    }

    #[test]
    fn parity_result_lifecycle_running_then_done() {
        let db = db();
        assert!(
            db.parity_result_load("r").unwrap().is_none(),
            "idle = no row"
        );
        // Seed with an ESTIMATE (prior run's object count) → determinate bar
        // from the first poll; scanned still resets to 0.
        db.parity_result_set_running("r", 8500, 100).unwrap();
        let row = db.parity_result_load("r").unwrap().unwrap();
        assert_eq!(row.status, "running");
        assert_eq!(row.progress_scanned, 0);
        assert_eq!(row.progress_total, 8500, "estimate seeds the denominator");

        db.parity_result_progress("r", 4200, 110).unwrap();
        let row = db.parity_result_load("r").unwrap().unwrap();
        assert_eq!(row.progress_scanned, 4200);
        // A new phase counts from 0 against its own total.
        db.parity_result_set_phase("r", 9000, 110).unwrap();
        let row = db.parity_result_load("r").unwrap().unwrap();
        assert_eq!((row.progress_scanned, row.progress_total), (0, 9000));
        // A new run resets scanned to 0 and re-seeds the denominator with the
        // new estimate (0 here = first-ever-style → indeterminate).
        db.parity_result_set_running("r", 0, 115).unwrap();
        let row = db.parity_result_load("r").unwrap().unwrap();
        assert_eq!((row.progress_scanned, row.progress_total), (0, 0));

        db.parity_result_done("r", true, "{\"in_sync\":true}", 120)
            .unwrap();
        let row = db.parity_result_load("r").unwrap().unwrap();
        assert_eq!(row.status, "done");
        assert_eq!(row.scanned_at, Some(120));
        assert_eq!(row.outcome_json.as_deref(), Some("{\"in_sync\":true}"));
        assert!(row.last_error.is_none());

        db.parity_result_failed("r", "boom", 130).unwrap();
        let row = db.parity_result_load("r").unwrap().unwrap();
        assert_eq!(row.status, "failed");
        assert_eq!(row.last_error.as_deref(), Some("boom"));
    }

    #[test]
    fn parity_cancel_flow_running_to_cancelled() {
        let db = db();
        // Cancelling an idle audit is a no-op.
        assert!(!db.parity_request_cancel("r", 100).unwrap());
        db.parity_result_set_running("r", 0, 100).unwrap();
        // Now a running audit can be signalled.
        assert!(db.parity_request_cancel("r", 110).unwrap());
        assert_eq!(
            db.parity_result_load("r").unwrap().unwrap().status,
            "cancelling"
        );
        // The scan settles it.
        db.parity_result_cancelled("r", 120).unwrap();
        let row = db.parity_result_load("r").unwrap().unwrap();
        assert_eq!(row.status, "cancelled");
        assert!(row.last_error.is_none());
        // Cancelling a non-running (cancelled) row is again a no-op.
        assert!(!db.parity_request_cancel("r", 130).unwrap());
    }

    #[test]
    fn parity_lease_serialises_and_boot_reconcile_clears_running() {
        let db = db();
        assert!(db
            .parity_try_acquire_lease("r", "owner-a", 100, 60)
            .unwrap());
        // A second owner can't take a live lease.
        assert!(!db
            .parity_try_acquire_lease("r", "owner-b", 110, 60)
            .unwrap());
        db.parity_result_set_running("r", 0, 110).unwrap();

        // Boot reconcile: stale-lease clear + mark a 'running' row failed.
        let n = db.parity_reconcile_on_boot().unwrap();
        assert_eq!(n, 1, "the running audit is reconciled to failed");
        assert_eq!(
            db.parity_result_load("r").unwrap().unwrap().status,
            "failed"
        );

        db.parity_release_lease("r", "owner-a").unwrap();
        // After release a fresh owner can acquire.
        assert!(db
            .parity_try_acquire_lease("r", "owner-c", 200, 60)
            .unwrap());
    }

    #[test]
    fn parity_reap_if_dead_settles_expired_lease_but_spares_live() {
        let db = db();
        // Live lease (expires at 100+60=160), running row.
        db.parity_try_acquire_lease("r", "owner-a", 100, 60)
            .unwrap();
        db.parity_result_set_running("r", 0, 100).unwrap();

        // Before expiry: NOT reaped, still running.
        assert!(!db.parity_reap_if_dead("r", 150).unwrap());
        assert_eq!(
            db.parity_result_load("r").unwrap().unwrap().status,
            "running"
        );

        // After expiry (now > 160): reaped to failed.
        assert!(db.parity_reap_if_dead("r", 200).unwrap());
        let row = db.parity_result_load("r").unwrap().unwrap();
        assert_eq!(row.status, "failed");
        assert!(row.last_error.unwrap().contains("lease expired"));

        // Idempotent — a settled row isn't re-reaped.
        assert!(!db.parity_reap_if_dead("r", 300).unwrap());
    }

    #[test]
    fn parity_cache_round_trips_and_isolates_by_rule() {
        let mut db = db();
        let e = |sha: Option<&str>, size: u64, etag: Option<&str>| ParityCacheEntry {
            sha256: sha.map(str::to_string),
            size,
            etag: etag.map(str::to_string),
            stored_etag: Some("blob-etag".to_string()),
            created_at: None,
        };
        let src = ParitySide::Source;
        db.parity_cache_put_many(
            "r1",
            src,
            &[
                ("a/x.zip".into(), e(Some("sha-a"), 100, Some("etag-a"))),
                ("a/y.zip".into(), e(None, 50, Some("etag-y-2"))),
            ],
            1000,
        )
        .unwrap();
        // Different rule must not see r1's entries.
        db.parity_cache_put_many(
            "r2",
            src,
            &[("a/x.zip".into(), e(Some("other"), 9, None))],
            1000,
        )
        .unwrap();

        let got = db
            .parity_cache_get_many("r1", src, &["a/x.zip", "a/y.zip", "missing"])
            .unwrap();
        assert_eq!(got.len(), 2, "only the two present keys, not the miss");
        assert_eq!(got["a/x.zip"], e(Some("sha-a"), 100, Some("etag-a")));
        assert_eq!(
            got["a/x.zip"].stored_etag.as_deref(),
            Some("blob-etag"),
            "the content-version token round-trips"
        );
        assert_eq!(got["a/y.zip"].size, 50);
        assert_eq!(
            db.parity_cache_get_many("r2", src, &["a/x.zip"]).unwrap()["a/x.zip"].size,
            9
        );
    }

    #[test]
    fn parity_cache_source_and_dest_never_collide() {
        // The structural false-"in-sync" guard: same rule + same key on both
        // sides (a whole-bucket mirror) must keep SEPARATE rows. If source read
        // dest's logical metadata they'd always "match".
        let mut db = db();
        let mk = |sha: &str| ParityCacheEntry {
            sha256: Some(sha.into()),
            size: 1,
            etag: None,
            stored_etag: Some("blob".into()),
            created_at: None,
        };
        db.parity_cache_put_many("r", ParitySide::Source, &[("k".into(), mk("SRC"))], 1)
            .unwrap();
        db.parity_cache_put_many("r", ParitySide::Dest, &[("k".into(), mk("DST"))], 1)
            .unwrap();
        assert_eq!(
            db.parity_cache_get_many("r", ParitySide::Source, &["k"])
                .unwrap()["k"]
                .sha256
                .as_deref(),
            Some("SRC")
        );
        assert_eq!(
            db.parity_cache_get_many("r", ParitySide::Dest, &["k"])
                .unwrap()["k"]
                .sha256
                .as_deref(),
            Some("DST"),
            "dest row must be distinct from the source row"
        );
    }

    #[test]
    fn parity_cache_delete_respects_side_and_pages_in_key_order() {
        let mut db = db();
        let mk = ParityCacheEntry {
            sha256: None,
            size: 1,
            etag: None,
            stored_etag: None,
            created_at: None,
        };
        let s = ParitySide::Source;
        db.parity_cache_put_many(
            "r",
            s,
            &[
                ("a".into(), mk.clone()),
                ("b".into(), mk.clone()),
                ("gone".into(), mk.clone()),
            ],
            1,
        )
        .unwrap();
        // Dest side has its own "gone" — must NOT be deleted by a source delete.
        db.parity_cache_put_many("r", ParitySide::Dest, &[("gone".into(), mk.clone())], 1)
            .unwrap();
        assert_eq!(
            db.parity_cache_keys_after("r", s, None, 2).unwrap(),
            ["a", "b"]
        );
        assert_eq!(
            db.parity_cache_keys_after("r", s, Some("b"), 2).unwrap(),
            ["gone"]
        );
        assert_eq!(db.parity_cache_delete("r", s, &["gone"]).unwrap(), 1);
        assert!(db
            .parity_cache_get_many("r", s, &["gone"])
            .unwrap()
            .is_empty());
        assert!(
            !db.parity_cache_get_many("r", ParitySide::Dest, &["gone"])
                .unwrap()
                .is_empty(),
            "dest side untouched by a source-side delete"
        );
    }

    #[test]
    fn parity_cache_upsert_overwrites_logical_metadata() {
        let mut db = db();
        let mk = |size| ParityCacheEntry {
            sha256: Some("h".into()),
            size,
            etag: None,
            stored_etag: None,
            created_at: None,
        };
        let s = ParitySide::Source;
        db.parity_cache_put_many("r", s, &[("k".into(), mk(10))], 1)
            .unwrap();
        db.parity_cache_put_many("r", s, &[("k".into(), mk(20))], 2)
            .unwrap();
        let got = db.parity_cache_get_many("r", s, &["k"]).unwrap();
        assert_eq!(got["k"].size, 20, "second write wins");
    }

    #[test]
    fn parity_cache_clear_and_empty_get() {
        let mut db = db();
        let e = ParityCacheEntry {
            sha256: None,
            size: 1,
            etag: None,
            stored_etag: None,
            created_at: None,
        };
        let s = ParitySide::Source;
        db.parity_cache_put_many("r", s, &[("k".into(), e)], 1)
            .unwrap();
        db.parity_cache_clear("r").unwrap();
        assert!(db.parity_cache_get_many("r", s, &["k"]).unwrap().is_empty());
        // Empty key list short-circuits without a query.
        assert!(db.parity_cache_get_many("r", s, &[]).unwrap().is_empty());
    }
}
