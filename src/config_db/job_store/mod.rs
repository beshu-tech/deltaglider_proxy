// SPDX-License-Identifier: BUSL-1.1

//! THE job store: every rule, run and failure row of the job plane, for
//! every kind (replication and lifecycle rules, one-off jobs), in the three
//! tables of jobs DB schema v2:
//!
//! - `job_rules` (kind, name): the operator pause, when the rule is due, its
//!   lifetime counters, and its single-flight lease (taken before its run
//!   row exists; the replication event consumer holds one under a reserved
//!   name).
//! - `job_runs`: one row per run. A rule run has `rule`; a one-off job is a
//!   run without a rule. Kind-specific data lives in `params` and
//!   `counters` (JSON); the cursor of a rule lives on its newest run, and a
//!   new run of the rule starts with it.
//! - `job_failures`: the per-object failure ring. Bounded per rule for a
//!   rule (event failures of replication have no run), per run for a
//!   one-off.
//!
//! The status of a run moves only through [`status::transition`]. No other
//! module has SQL on these tables (source guard
//! `job_tables_have_sql_only_in_the_job_store`).
//!
//! ## Lease semantics
//!
//! * Renew uses the conservative `>=`-expiry guard: a worker whose lease
//!   has already lapsed must not resurrect it.
//! * Failure rings prune by `id DESC` (insertion order).

mod oneoffs;
mod rules;
mod runs;
mod scans;
pub mod status;

pub use oneoffs::{CancelOutcome, GateArm, Lane, ADOPTED_SAMPLES, HELD_KINDS_SQL};
pub use rules::{RuleKind, RuleState};
pub use runs::{RunPageFilter, RunSelector, RunStatusFilter};
pub use scans::ScanResultRow;
pub use status::RunStatus;

use rusqlite::{Connection, ToSql};
use serde::{Deserialize, Serialize};

use super::{ConfigDbError, JobsDb};

pub fn current_unix_seconds() -> i64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    #[cfg(test)]
    let now = now + test_clock::skew();
    now
}

/// Test seam: a test moves the clock of the job plane forward on ITS thread
/// (a test runs on one thread), so a lease or a wait ends with no sleep.
#[cfg(test)]
pub(crate) mod test_clock {
    thread_local! {
        static SKEW: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
    }

    pub(crate) fn skew() -> i64 {
        SKEW.with(|s| s.get())
    }

    /// Move this thread's job-plane clock forward by `secs`.
    pub(crate) fn advance(secs: i64) {
        SKEW.with(|s| s.set(s.get() + secs));
    }
}

/// The job store of a jobs DB: `db.jobs()`.
#[derive(Clone, Copy)]
pub struct JobStore<'a> {
    pub(crate) db: &'a JobsDb,
}

impl<'a> JobStore<'a> {
    /// Reads a run row and stamps it with this DB's handle.
    pub(crate) fn run_row(&self) -> impl Fn(&rusqlite::Row<'_>) -> rusqlite::Result<JobRun> {
        let uid = self.db.uid;
        move |r| row_to_run(r, uid)
    }
}

impl JobsDb {
    /// The job store of this DB.
    pub fn jobs(&self) -> JobStore<'_> {
        JobStore { db: self }
    }
}

impl<'a> JobStore<'a> {
    fn conn(&self) -> &'a Connection {
        &self.db.conn
    }
}

/// What a run counted. One shape for every kind; a kind leaves the fields
/// it does not use at 0. Stored as JSON in `job_runs.counters`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RunCounters {
    /// Objects the run looked at.
    pub scanned: i64,
    /// Objects the run changed: copied (replication), acted on (lifecycle),
    /// done (one-off).
    pub processed: i64,
    pub skipped: i64,
    pub failed: i64,
    /// Bytes of the processed objects.
    pub bytes: i64,
    /// Objects deleted (replication mirror deletes, lifecycle expiry).
    pub deleted: i64,
    /// One-off: the objects the job will reach, once counted.
    pub total: Option<i64>,
    /// Replication: objects that shipped their `.delta` verbatim.
    pub delta_passthrough: i64,
    /// Replication: Σ(logical − delta) of the fast-path copies.
    pub bytes_egress_saved: i64,
    /// Replication: objects decompressed and stored again.
    pub reconstructed: i64,
    /// Lifecycle: objects moved, copied, kept out by a glob, not due yet.
    pub moved: i64,
    pub copied: i64,
    pub excluded: i64,
    pub not_due: i64,
    /// Re-encrypt: objects converted although a client could not read them.
    pub adopted: i64,
    /// Re-encrypt, delete: objects a client changed after the job (or the
    /// browser) read them.
    pub changed: i64,
    /// Re-encrypt: objects whose seal opened at a previous location and
    /// that the job sealed for the current one.
    pub relocated: i64,
    /// Move: items whose destination is their own source.
    pub in_place: i64,
    /// Re-encrypt, backfill: items whose budget stayed busy; a later run
    /// does them.
    pub deferred: i64,
    /// Scan: the stored bytes of the scanned objects (`bytes` = their
    /// original size) and the listing pages read.
    pub stored_bytes: i64,
    pub pages: i64,
    /// A paged walk in progress: the counts before its saved cursor (a resume starts from them).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at_cursor: Option<CursorTally>,
}

/// The counts of the objects before a walk's saved cursor.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CursorTally {
    pub processed: i64,
    pub skipped: i64,
    pub failed: i64,
    pub bytes: i64,
    pub deferred: i64,
}

impl RunCounters {
    fn to_json(self) -> String {
        serde_json::to_string(&self).unwrap_or_else(|_| "{}".into())
    }
}

impl JobRun {
    /// How many failure rows a one-off recorded in all (the ring keeps the
    /// newest): one per failed object, a sample of the adopted ones, and the
    /// changed ones of a delete (a re-encrypt only counts those).
    pub fn failure_rows(&self) -> i64 {
        let c = &self.counters;
        let changed = if self.kind == "delete" { c.changed } else { 0 };
        c.failed + changed + c.adopted.min(ADOPTED_SAMPLES)
    }
}

/// Where a browser job was started: the client says so in its `POST /jobs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StartedVia {
    FileBrowser,
    Api,
}

impl StartedVia {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FileBrowser => "file-browser",
            Self::Api => "api",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [Self::FileBrowser, Self::Api]
            .into_iter()
            .find(|v| v.as_str() == s)
    }
}

/// One run row: a rule run, or a one-off job.
#[derive(Debug, Clone, PartialEq)]
pub struct JobRun {
    pub id: i64,
    pub kind: String,
    /// The rule of a rule run; `None` for a one-off job.
    pub rule: Option<String>,
    /// How the run started: `scheduler`, `run-now` (rule runs), or who
    /// started a one-off.
    pub origin: String,
    /// Where a browser job (delete, copy, move) was started ([`StartedVia`]);
    /// `None` for every other run, and for a job of an older release.
    pub via: Option<StartedVia>,
    /// The bucket of a one-off ("" for a rule run).
    pub bucket: String,
    pub params: Option<String>,
    /// The admin session that started a one-off, from its scope; `None` for a job that no session started.
    pub started_by: Option<crate::audit::Starter>,
    pub status: RunStatus,
    /// The phase of a one-off ("" for a rule run).
    pub phase: String,
    pub counters: RunCounters,
    /// False until the run wrote its counters (a lifecycle run writes them
    /// when it ends).
    pub counters_written: bool,
    pub cursor: Option<String>,
    pub cursor_scope: Option<String>,
    pub lease_owner: Option<String>,
    pub lease_expires_at: Option<i64>,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub updated_at: i64,
    /// Why the run ended as it did (a one-off's last error or summary).
    pub note: Option<String>,
    /// The handle of the jobs DB that read the row (memory only): process-wide job tables include it, so two DBs never share a job.
    pub db_uid: u64,
}

/// The lease owner of a queued one-off that waits for a time: no worker
/// claims it before its `lease_expires_at`.
pub(crate) const DEFERRED_OWNER: &str = "deferred";

impl JobRun {
    /// The time before which no worker claims this queued one-off (a
    /// deferral, or a delayed delete); `None` when it waits for nothing.
    pub fn not_before(&self) -> Option<i64> {
        (self.rule.is_none()
            && self.status == RunStatus::Queued
            && self.lease_owner.as_deref() == Some(DEFERRED_OWNER))
        .then_some(self.lease_expires_at)
        .flatten()
    }

    /// A queued one-off of a kind that holds its bucket, with no time to wait for: it starts when the serial lane is free.
    pub fn waits_in_serial_lane(&self) -> bool {
        self.rule.is_none()
            && self.status == RunStatus::Queued
            && self.not_before().is_none()
            && crate::jobs::Kind::parse(&self.kind).is_some_and(crate::jobs::Kind::holds_bucket)
    }

    /// Who started the run, for display: the session that made the request, else the stored origin text.
    pub fn starter_name(&self) -> &str {
        self.started_by
            .as_ref()
            .map_or(self.origin.as_str(), |s| s.user.as_str())
    }

    /// This active rule run goes on although its rule is paused: run-now
    /// started it on the paused rule, and no resume came since.
    pub fn pause_waived(&self) -> bool {
        self.rule.is_some()
            && !self.status.is_terminal()
            && self
                .params
                .as_deref()
                .and_then(|p| serde_json::from_str::<serde_json::Value>(p).ok())
                .is_some_and(|p| p["pause_waived"] == true)
    }
}

#[cfg(test)]
impl JobRun {
    /// A one-off row for a pure test (no DB).
    pub(crate) fn oneoff_for_test(
        kind: &str,
        bucket: &str,
        status: RunStatus,
        phase: &str,
    ) -> Self {
        Self {
            id: 1,
            kind: kind.into(),
            rule: None,
            origin: "admin".into(),
            via: None,
            bucket: bucket.into(),
            params: None,
            started_by: None,
            status,
            phase: phase.into(),
            counters: RunCounters::default(),
            counters_written: false,
            cursor: None,
            cursor_scope: None,
            lease_owner: None,
            lease_expires_at: None,
            created_at: 0,
            started_at: None,
            finished_at: None,
            updated_at: 0,
            note: None,
            db_uid: 0,
        }
    }
}

const RUN_COLUMNS: &str = "id, kind, rule, origin, COALESCE(bucket, ''), params, status, phase, \
     counters, cursor, cursor_scope, lease_owner, lease_expires_at, created_at, started_at, \
     finished_at, updated_at, note, json_extract(scope, '$.via'), json_extract(scope, '$.by')";

fn row_to_run(r: &rusqlite::Row<'_>, db_uid: u64) -> rusqlite::Result<JobRun> {
    let counters: Option<String> = r.get(8)?;
    Ok(JobRun {
        db_uid,
        id: r.get(0)?,
        kind: r.get(1)?,
        rule: r.get(2)?,
        origin: r.get(3)?,
        bucket: r.get(4)?,
        params: r.get(5)?,
        status: r.get(6)?,
        phase: r.get(7)?,
        counters_written: counters.is_some(),
        counters: counters
            .as_deref()
            .and_then(|c| serde_json::from_str(c).ok())
            .unwrap_or_default(),
        cursor: r.get(9)?,
        cursor_scope: r.get(10)?,
        lease_owner: r.get(11)?,
        lease_expires_at: r.get(12)?,
        created_at: r.get(13)?,
        started_at: r.get(14)?,
        finished_at: r.get(15)?,
        updated_at: r.get(16)?,
        note: r.get(17)?,
        via: r
            .get::<_, Option<String>>(18)?
            .as_deref()
            .and_then(StartedVia::parse),
        started_by: r
            .get::<_, Option<String>>(19)?
            .and_then(|j| serde_json::from_str(&j).ok()),
    })
}

/// One per-object failure.
#[derive(Debug, Clone, PartialEq)]
pub struct JobFailure {
    pub id: i64,
    /// `None`: the replication event path (no run).
    pub run_id: Option<i64>,
    pub kind: String,
    pub rule: Option<String>,
    /// The object (replication: the source key).
    pub object_key: String,
    /// Replication: the destination key; lifecycle: the bucket.
    pub detail: Option<String>,
    pub error: String,
    pub at: i64,
}

/// A failure to record.
pub struct FailureInsert<'a> {
    pub run_id: Option<i64>,
    pub at: i64,
    pub object_key: &'a str,
    pub detail: Option<&'a str>,
    pub error: &'a str,
}

const FAILURE_COLUMNS: &str = "id, run_id, kind, rule, object_key, detail, error, at";

fn row_to_failure(r: &rusqlite::Row<'_>) -> rusqlite::Result<JobFailure> {
    Ok(JobFailure {
        id: r.get(0)?,
        run_id: r.get(1)?,
        kind: r.get(2)?,
        rule: r.get(3)?,
        object_key: r.get(4)?,
        detail: r.get(5)?,
        error: r.get(6)?,
        at: r.get(7)?,
    })
}

// ─────────────────────────── leases ───────────────────────────

/// The row that holds a lease, and its lease columns.
pub(crate) struct LeaseRow {
    table: &'static str,
    owner_col: &'static str,
    expires_col: &'static str,
    /// `kind = ? AND name = ?`: one `?` per entry of `keys`.
    key_sql: &'static str,
    keys: Vec<rusqlite::types::Value>,
}

impl LeaseRow {
    pub(crate) fn rule(kind: RuleKind, name: &str) -> Self {
        Self {
            table: "job_rules",
            owner_col: "lease_owner",
            expires_col: "lease_expires_at",
            key_sql: "kind = ? AND name = ?",
            keys: vec![kind.as_str().to_string().into(), name.to_string().into()],
        }
    }

    pub(crate) fn run(id: i64) -> Self {
        Self {
            table: "job_runs",
            owner_col: "lease_owner",
            expires_col: "lease_expires_at",
            key_sql: "id = ?",
            keys: vec![id.into()],
        }
    }

    fn params<'p>(
        &'p self,
        before: &[&'p dyn ToSql],
        after: &[&'p dyn ToSql],
    ) -> Vec<&'p dyn ToSql> {
        let mut v: Vec<&dyn ToSql> = before.to_vec();
        v.extend(self.keys.iter().map(|k| k as &dyn ToSql));
        v.extend_from_slice(after);
        v
    }
}

/// Take the lease when it is free or expired. True when `owner` now holds
/// it. Renew succeeds while `expires >= now`, a steal needs `expires < now`:
/// the expiry instant is never both renewable and stealable.
pub(crate) fn try_acquire_lease(
    conn: &Connection,
    row: &LeaseRow,
    owner: &str,
    now: i64,
    ttl_secs: i64,
) -> Result<bool, ConfigDbError> {
    let LeaseRow {
        table,
        owner_col: o,
        expires_col: e,
        key_sql,
        ..
    } = row;
    let expires_at = now.saturating_add(ttl_secs.max(1));
    let n = conn.execute(
        &format!(
            "UPDATE {table} SET {o} = ?, {e} = ?
              WHERE {key_sql} AND ({o} IS NULL OR {e} IS NULL OR {e} < ?)"
        ),
        row.params(&[&owner, &expires_at], &[&now]).as_slice(),
    )?;
    Ok(n > 0)
}

/// What a background lease keeper does with one renewal's result.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum KeeperStep {
    /// Renewed: keep going.
    Held,
    /// Refused (lapsed, or another holder), or the store stayed unreadable
    /// until the lease runs out: stop renewing, the run must stop.
    Lost,
    /// The store errored: not a refusal. Try again next tick.
    Retry,
}

/// Pure: THE renewal verdict for timer-driven lease keepers (maintenance,
/// lifecycle, replication, parity). A refusal is lost. A store error is
/// not: the lease is still ours until its TTL, so retry while the next
/// retry still lands before the expiry (`since_ok` = age of the last good
/// renewal).
pub(crate) fn keeper_step(
    renewal: &Result<(), crate::coordination::LeaseError>,
    since_ok: std::time::Duration,
    interval: std::time::Duration,
    ttl: std::time::Duration,
) -> KeeperStep {
    use crate::coordination::LeaseError;
    match renewal {
        Ok(()) => KeeperStep::Held,
        Err(LeaseError::Lost) => KeeperStep::Lost,
        Err(LeaseError::Backend(_)) if since_ok.saturating_add(interval) < ttl => KeeperStep::Retry,
        Err(LeaseError::Backend(_)) => KeeperStep::Lost,
    }
}

/// Renew a lease `owner` still holds. False when another owner holds it,
/// or it already lapsed: a lapsed worker must stop, never resurrect.
pub(crate) fn renew_lease(
    conn: &Connection,
    row: &LeaseRow,
    owner: &str,
    now: i64,
    ttl_secs: i64,
) -> Result<bool, ConfigDbError> {
    let LeaseRow {
        table,
        owner_col: o,
        expires_col: e,
        key_sql,
        ..
    } = row;
    let expires_at = now.saturating_add(ttl_secs.max(1));
    let n = conn.execute(
        &format!(
            "UPDATE {table} SET {e} = ?
              WHERE {key_sql} AND {o} = ? AND ({e} IS NULL OR {e} >= ?)"
        ),
        row.params(&[&expires_at], &[&owner, &now]).as_slice(),
    )?;
    Ok(n > 0)
}

/// Release a lease `owner` holds (no-op for other owners).
pub(crate) fn release_lease(
    conn: &Connection,
    row: &LeaseRow,
    owner: &str,
) -> Result<bool, ConfigDbError> {
    let LeaseRow {
        table,
        owner_col: o,
        expires_col: e,
        key_sql,
        ..
    } = row;
    let n = conn.execute(
        &format!("UPDATE {table} SET {o} = NULL, {e} = NULL WHERE {key_sql} AND {o} = ?"),
        row.params(&[], &[&owner]).as_slice(),
    )?;
    Ok(n > 0)
}

/// True when some owner holds an unexpired lease (`expires >= now`).
pub(crate) fn lease_is_held(
    conn: &Connection,
    row: &LeaseRow,
    now: i64,
) -> Result<bool, ConfigDbError> {
    let LeaseRow {
        table,
        owner_col: o,
        expires_col: e,
        key_sql,
        ..
    } = row;
    let held: i64 = conn.query_row(
        &format!(
            "SELECT COUNT(*) FROM {table}
              WHERE {key_sql} AND {o} IS NOT NULL AND {e} IS NOT NULL AND {e} >= ?"
        ),
        row.params(&[], &[&now]).as_slice(),
        |r| r.get(0),
    )?;
    Ok(held > 0)
}

#[cfg(test)]
mod tests;
