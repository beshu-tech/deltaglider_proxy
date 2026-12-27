// SPDX-License-Identifier: BUSL-1.1

//! The node-local job database (`deltaglider_jobs.db`).
//!
//! The job plane of a node — the job spine (rules, runs and failure rings of
//! every kind, see `job_store`), the parity cache, the event outbox and
//! its delivery rows and listener cursors — lives here, NOT in the synced
//! config DB. The config DB is uploaded to the sync bucket after every IAM
//! change; these rows are per node and grow with the object count (a prod
//! config DB reached 338 MB with them), so they stay on the node.
//!
//! Same SQLCipher key as the config DB ([`ConfigDbKeys`]), opened through the
//! same keyed open (`config_db::open_keyed`), so a key rotation moves both.
//!
//! The config DB holds no job table (schema v30 dropped the empty ones that
//! v29 kept for 2.2.x peers). See `docs/plan/node-local-db-split.md`.

use super::{open_encrypted, open_keyed, ConfigDbError, ConfigDbKeys, OpenedWith};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use tracing::{info, warn};

/// Schema version of the jobs DB (independent of the config DB's). v2: the
/// job spine (`job_rules`, `job_runs`, `job_failures`) replaced the run
/// tables of each subsystem (see `v1_to_v2`).
pub(crate) const JOBS_SCHEMA_VERSION: i32 = 2;

/// Every table of the jobs DB but `jobs_meta`. Tests read it: the table
/// check and the node-local SQL source guard.
#[cfg(test)]
pub(crate) const JOBS_TABLES: &[&str] = &[
    "replication_object_failures",
    "replication_parity_objects",
    "event_outbox",
    "event_deliveries",
    "listener_cursors",
    "job_rules",
    "job_runs",
    "job_failures",
    "lifecycle_scan_cache",
    "encrypts_record",
    "sync_floors",
    "verify_results",
    "scan_results",
    "rule_memory",
    "census",
    "census_prefix",
];

/// The most a `-wal` file keeps after a checkpoint (`journal_size_limit`).
/// Without it the file keeps the size of its largest transaction (a
/// parity-cache clear) until the process stops.
pub(crate) const JOURNAL_SIZE_LIMIT_BYTES: i64 = 16 * 1024 * 1024;

/// The node-local job database. Shared as `Arc<tokio::sync::Mutex<JobsDb>>`;
/// its own lock, so a job write never waits for an IAM read.
pub struct JobsDb {
    /// `pub(crate)` for the in-tree stores of the jobs DB (`job_store`,
    /// `event_outbox`, `replication::parity_store`, `lifecycle::scan_store`).
    pub(crate) conn: Connection,
    local_path: PathBuf,
    /// Unique in this process for each opened handle (memory only).
    pub(crate) uid: u64,
    /// The rules of the live config, published by
    /// `config_apply::reconcile_job_rules` (memory only): a run compares
    /// the rule it started with. `None` until the first publish.
    pub(crate) live_rules: std::cell::RefCell<Option<crate::jobs::LiveRules>>,
    /// The rows of a renamed rule did not move: the next reconcile compares
    /// with the rules of the last good one.
    pub(crate) rename_failed: std::cell::Cell<bool>,
    /// Wakes the round of `coordination::peers` when the live rules changed.
    pub(crate) rules_changed: std::sync::Arc<tokio::sync::Notify>,
    /// The rules whose shared pause is in this DB (`S3Lease::after_pauses`).
    pub pauses_settled: crate::jobs::RuleSet,
    /// How many commits ran through [`JobsDb::durable`] (tests: the proof
    /// that a save runs with `synchronous = FULL`).
    #[cfg(test)]
    pub(crate) durable_runs: std::sync::atomic::AtomicU64,
}

fn next_uid() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Count the commits of a connection (tests): SQLite calls the hook once
/// per commit, in WAL mode and out of it.
#[cfg(test)]
pub(crate) struct CommitCount(std::sync::Arc<std::sync::atomic::AtomicI64>);

#[cfg(test)]
impl CommitCount {
    pub(crate) fn get(&self) -> i64 {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }
}

#[cfg(test)]
impl JobsDb {
    /// Start counting this connection's commits from now.
    pub(crate) fn count_commits(&self) -> CommitCount {
        extern "C" fn hook(arg: *mut std::ffi::c_void) -> std::ffi::c_int {
            // SAFETY: `arg` is the `Arc` pointer leaked below: it is valid
            // for the life of the process.
            let n = unsafe { &*(arg as *const std::sync::atomic::AtomicI64) };
            n.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            0
        }
        let counter = std::sync::Arc::new(std::sync::atomic::AtomicI64::new(0));
        let leaked = std::sync::Arc::into_raw(counter.clone());
        // SAFETY: the connection handle is open; `hook` only reads `leaked`.
        unsafe {
            rusqlite::ffi::sqlite3_commit_hook(
                self.conn.handle(),
                Some(hook),
                leaked as *mut std::ffi::c_void,
            );
        }
        CommitCount(counter)
    }
}

/// Rolls the `dg_atomic` savepoint back unless it was released (the way
/// rusqlite's `Transaction` does): an error, a panic, or a `RELEASE` that
/// failed (the savepoint stays open then) must not leave the shared
/// connection inside a savepoint.
struct SavepointGuard<'a> {
    conn: &'a Connection,
    released: bool,
}

impl Drop for SavepointGuard<'_> {
    fn drop(&mut self) {
        if self.released {
            return;
        }
        if let Err(e) = self
            .conn
            .execute_batch("ROLLBACK TO dg_atomic; RELEASE dg_atomic")
        {
            warn!("Jobs DB: cannot roll back a savepoint: {e}");
        }
    }
}

/// The path of the jobs DB: next to the config DB.
pub fn jobs_db_path() -> PathBuf {
    super::config_db_path().with_file_name("deltaglider_jobs.db")
}

impl JobsDb {
    /// Open an existing jobs DB or create a new one at `local_path`.
    pub fn open_or_create(local_path: &Path, passphrase: &str) -> Result<Self, ConfigDbError> {
        let (conn, schema_objects) = open_encrypted(
            local_path,
            passphrase,
            "Cannot decrypt the jobs database (wrong DGP_CONFIG_DB_KEY or key file?)",
        )?;
        // Before any write (WAL included): a refused v1 file stays as it is.
        v1_to_v2::refuse_active_oneoffs(&conn)?;
        if schema_objects == 0 {
            conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
        }
        // After auto_vacuum: the mode of a new file is fixed by its first page.
        Self::enable_wal(&conn, local_path);
        Self::migrate(&conn)?;
        Ok(Self {
            conn,
            local_path: local_path.to_path_buf(),
            uid: next_uid(),
            live_rules: Default::default(),
            rename_failed: Default::default(),
            rules_changed: Default::default(),
            pauses_settled: Default::default(),
            #[cfg(test)]
            durable_runs: Default::default(),
        })
    }

    /// Put the file in WAL mode with `synchronous = NORMAL` (E6/F20).
    ///
    /// This DB is node-local and never synced, so the extra `-wal`/`-shm`
    /// files cost nothing (the config DB is uploaded as ONE file: it stays on
    /// the rollback journal). A commit in WAL mode is one append and one
    /// fsync at most; the rollback journal with `FULL` took about 10 ms.
    ///
    /// `NORMAL` does not fsync the WAL at each commit. A process crash loses
    /// nothing. A power loss or kernel panic can lose the last commits
    /// (never corrupts the file). Every table that commits with `NORMAL`
    /// tolerates that:
    /// * leases and cursors: a lost renewal lapses and is taken again; a lost
    ///   cursor re-reads a page of an idempotent copy;
    /// * outbox settle, run history, failure rings: a lost settle is a
    ///   re-delivery (at-least-once); a history row is missing.
    ///
    /// A lost APPEND to the outbox is a lost event, so no post leaves the
    /// host before the claim commit of its batch (which is `FULL`, see
    /// [`Self::durable`]) has synced every earlier frame, appends included.
    ///
    /// A commit that comes BEFORE an effect that cannot be undone, in
    /// another place (a file, the config DB, a backend delete, a Slack
    /// post), must be `FULL` too, or a power loss can repeat or undo that
    /// effect. These commits use [`Self::durable`]:
    /// * the outbox claim (before the posts of a batch);
    /// * the Slack delivery record (Slack cannot deduplicate);
    /// * every migrate phase save (the flip and the source delete come
    ///   after it, see `maintenance::migrate`);
    ///
    /// The `-wal` file keeps the size of its largest transaction until the
    /// process stops, unless `journal_size_limit` cuts it after a
    /// checkpoint ([`JOURNAL_SIZE_LIMIT_BYTES`]).
    ///
    /// A file system without shared memory cannot do WAL: the DB stays on the
    /// rollback journal (with `FULL`), and the boot logs a warning.
    fn enable_wal(conn: &Connection, path: &Path) {
        let mode: Result<String, _> =
            conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get(0));
        match mode {
            Ok(m) if m.eq_ignore_ascii_case("wal") => {
                if let Err(e) = conn.pragma_update(None, "synchronous", "NORMAL") {
                    warn!(
                        "Jobs DB {}: cannot set synchronous=NORMAL: {e}",
                        path.display()
                    );
                }
                if let Err(e) = conn.pragma_update_and_check(
                    None,
                    "journal_size_limit",
                    JOURNAL_SIZE_LIMIT_BYTES,
                    |_| Ok(()),
                ) {
                    warn!(
                        "Jobs DB {}: cannot set journal_size_limit: {e}",
                        path.display()
                    );
                }
            }
            Ok(m) => warn!(
                "Jobs DB {}: WAL is not available here (journal_mode={m}); \
                 commits stay slow",
                path.display()
            ),
            Err(e) => warn!(
                "Jobs DB {}: cannot switch to WAL ({e}); commits stay slow",
                path.display()
            ),
        }
    }

    /// Run `f` (one commit) with `synchronous = FULL`: the commit is on disk
    /// before it returns, even after a power loss. For the commits that
    /// must be, see [`Self::enable_wal`]. Back to the connection's own level
    /// after.
    ///
    /// SQLite refuses to change `synchronous` inside a transaction, so inside
    /// [`Self::atomic`] (or any open transaction) this returns an error
    /// instead of a commit that is silently `NORMAL`. A save that must be
    /// durable therefore cannot be a part of a page: commit the page first.
    pub(crate) fn durable<T>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, ConfigDbError>,
    ) -> Result<T, ConfigDbError> {
        if !self.conn.is_autocommit() {
            return Err(ConfigDbError::Other(
                "durable commit inside an open transaction: synchronous=FULL cannot be \
                 set there, so the commit would not be durable"
                    .into(),
            ));
        }
        let level: i64 = self
            .conn
            .pragma_query_value(None, "synchronous", |r| r.get(0))?;
        self.conn.pragma_update(None, "synchronous", 2)?;
        #[cfg(test)]
        self.durable_runs
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let out = f(&self.conn);
        if let Err(e) = self.conn.pragma_update(None, "synchronous", level) {
            // The commit is done; the connection stays on FULL, which is
            // safe (slower) and not worth failing the caller for.
            warn!(
                "Jobs DB {}: cannot restore synchronous={level}: {e}",
                self.local_path.display()
            );
        }
        out
    }

    /// Open the LIVE jobs DB with the config DB keys: the primary key, then
    /// every fallback of the keyring (a fallback-key file is re-encrypted
    /// with the primary key). A file that no key opens is an error
    /// ([`ConfigDbError::WrongPassphrase`]) and stays as it is: it holds the
    /// running jobs, and without it their write gates would open and the
    /// boot would delete their `__dgmigrate_*` routes. The boot stops with
    /// [`no_key_opens_the_jobs_db`].
    pub fn open_live(local_path: &Path, keys: &ConfigDbKeys) -> Result<Self, ConfigDbError> {
        match open_keyed(local_path, keys, Self::open_or_create, |_| Ok(())) {
            Ok((db, OpenedWith::Created)) => {
                info!("Jobs database created: {}", local_path.display());
                Ok(db)
            }
            Ok((db, _)) => Ok(db),
            Err(e) => Err(e),
        }
    }

    /// A jobs DB in memory, for tests.
    pub fn in_memory(passphrase: &str) -> Result<Self, ConfigDbError> {
        let conn = crate::sqlite_open::open_in_memory()?;
        conn.pragma_update(None, "key", passphrase)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
        Self::migrate(&conn)?;
        Ok(Self {
            conn,
            local_path: PathBuf::from(":memory:"),
            uid: next_uid(),
            live_rules: Default::default(),
            rename_failed: Default::default(),
            rules_changed: Default::default(),
            pauses_settled: Default::default(),
            #[cfg(test)]
            durable_runs: Default::default(),
        })
    }

    pub fn local_path(&self) -> &Path {
        &self.local_path
    }

    /// Run `f` as ONE commit: a savepoint, released when `f` succeeds and
    /// rolled back when it fails, panics, or when the release fails. Inside
    /// an open transaction or another `atomic` it nests, and the outermost
    /// one commits. A job page that settles many rows (failures, cursor,
    /// state) wraps them in one call: a commit costs one WAL append, N
    /// commits cost N.
    ///
    /// `f` must not open a transaction of its own (`unchecked_transaction`
    /// fails inside a savepoint): use `atomic` there too. A commit that must
    /// be `FULL` ([`Self::durable`]) cannot run inside it.
    pub(crate) fn atomic<T>(
        &self,
        f: impl FnOnce(&Self) -> Result<T, ConfigDbError>,
    ) -> Result<T, ConfigDbError> {
        self.conn.execute_batch("SAVEPOINT dg_atomic")?;
        let mut guard = SavepointGuard {
            conn: &self.conn,
            released: false,
        };
        let value = f(self)?;
        self.conn.execute_batch("RELEASE dg_atomic")?;
        guard.released = true;
        Ok(value)
    }

    fn migrate(conn: &Connection) -> Result<(), ConfigDbError> {
        let version: i32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version > JOBS_SCHEMA_VERSION {
            return Err(ConfigDbError::SchemaTooNew {
                found: version,
                supported: JOBS_SCHEMA_VERSION,
            });
        }
        if version < JOBS_SCHEMA_VERSION {
            // One transaction: a power loss leaves the file at its old version.
            let tx = conn.unchecked_transaction()?;
            if version < 1 {
                tx.execute_batch(SCHEMA_V2_BASE)?;
                tx.execute_batch(SCHEMA_JOB_SPINE)?;
            } else {
                v1_to_v2::step(&tx)?;
            }
            tx.pragma_update(None, "user_version", JOBS_SCHEMA_VERSION)?;
            tx.commit()?;
        }
        add_outbox_failed_at(conn)?;
        conn.execute_batch(SCHEMA_JOBS_ONLY)?;
        conn.execute_batch(crate::census::CENSUS_SCHEMA)?;
        conn.execute_batch(crate::census::SNAPSHOT_SCHEMA)?;
        Ok(())
    }
}

/// Add `event_outbox.failed_at` (when a row became dead) to a file without
/// it, outside the schema version. Rows that are dead now count from now.
fn add_outbox_failed_at(conn: &Connection) -> Result<(), ConfigDbError> {
    let has: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM pragma_table_info('event_outbox') WHERE name = 'failed_at')",
        [],
        |r| r.get(0),
    )?;
    let tx = conn.unchecked_transaction()?;
    if !has {
        tx.execute_batch(
            "ALTER TABLE event_outbox ADD COLUMN failed_at INTEGER;
             DROP INDEX IF EXISTS idx_event_outbox_failed;",
        )?;
    }
    // At every open: an older binary on this file leaves the column NULL, and no prune sees NULL.
    tx.execute_batch(
        "UPDATE event_outbox SET failed_at = CAST(strftime('%s', 'now') AS INTEGER)
          WHERE status = 'failed' AND failed_at IS NULL;",
    )?;
    tx.commit()?;
    Ok(())
}

/// Pure: the boot error when no config DB key opens the jobs DB at `path`
/// (`why`: the open error). The usual cause is a key rotation: the config
/// DB moved to the new key, and the jobs DB did not (a crash between the
/// two, or `DGP_CONFIG_DB_KEY_PREVIOUS` removed before a boot moved it).
pub fn no_key_opens_the_jobs_db(path: &Path, why: &str) -> String {
    format!(
        "FATAL: no config DB key opens the jobs database {path} ({why}). It holds the \
         state of running jobs (re-encrypt and migrate write gates, migration routes), \
         so the proxy does not start without it, and the file is left untouched. If you \
         rotated DGP_CONFIG_DB_KEY, set DGP_CONFIG_DB_KEY_PREVIOUS to the old key again \
         and restart: the boot moves the jobs database to the new key. If the file comes \
         from another install, move it away and restart: the boot creates a new, empty \
         jobs database.",
        path = path.display()
    )
}

/// Additive tables and indexes of the jobs DB, created at every open
/// (`IF NOT EXISTS`) outside the schema version.
pub(super) const SCHEMA_JOBS_ONLY: &str = "
CREATE TABLE IF NOT EXISTS lifecycle_scan_cache (
    bucket           TEXT NOT NULL,
    key              TEXT NOT NULL,
    etag             TEXT NOT NULL,
    size             INTEGER NOT NULL,
    last_modified_ms INTEGER NOT NULL,
    meta_json        TEXT NOT NULL,
    seen_at          INTEGER NOT NULL,
    PRIMARY KEY (bucket, key)
);
CREATE INDEX IF NOT EXISTS lifecycle_scan_cache_seen ON lifecycle_scan_cache (seen_at);
-- A repeated delete start finds its job by request id (#216). Only valid
-- JSON is indexed: a malformed params row never fails a write or the open.
CREATE INDEX IF NOT EXISTS idx_job_runs_request
    ON job_runs (bucket, json_extract(params, '$.request_id'))
    WHERE rule IS NULL AND json_valid(params);
-- E6/F46: the delivered and failed prunes of every dispatcher tick read in
-- index order instead of sorting the backlog.
CREATE INDEX IF NOT EXISTS idx_event_outbox_delivered
    ON event_outbox (delivered_at, id) WHERE status = 'delivered';
CREATE INDEX IF NOT EXISTS idx_event_outbox_failed_at
    ON event_outbox (failed_at, id) WHERE status = 'failed';
-- Facts about the storage that the proxy keeps outside it (`node_facts.rs`).
CREATE TABLE IF NOT EXISTS encrypts_record (
    identity TEXT PRIMARY KEY,
    noted_at INTEGER NOT NULL,
    why      TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS sync_floors (
    target     TEXT PRIMARY KEY,
    generation INTEGER NOT NULL
);
-- The kept result of the newest completed verify job of each replication
-- rule (`replication::parity_store`); progress and status live on the run.
CREATE TABLE IF NOT EXISTS verify_results (
    rule_name    TEXT PRIMARY KEY,
    run_id       INTEGER NOT NULL,
    scanned_at   INTEGER NOT NULL,
    in_sync      INTEGER NOT NULL,
    outcome_json TEXT NOT NULL
);
-- The kept result of the newest completed scan job of each bucket and
-- what it collects (`job_store::scans`).
CREATE TABLE IF NOT EXISTS scan_results (
    bucket       TEXT NOT NULL,
    what         TEXT NOT NULL,
    run_id       INTEGER NOT NULL,
    completed_at INTEGER NOT NULL,
    result_json  TEXT NOT NULL,
    PRIMARY KEY (bucket, what)
);
-- What each rule did at the last reconcile (a rename while the proxy was
-- down is found with it), and the shared pause it last obeyed (peers.rs).
CREATE TABLE IF NOT EXISTS rule_memory (
    kind       TEXT NOT NULL,
    name       TEXT NOT NULL,
    definition TEXT,
    pause_rev  TEXT,
    -- The name before a rename, until a round read the pause of that name.
    was        TEXT,
    PRIMARY KEY (kind, name)
);
";

/// The job spine of schema v2 (see `job_store`). The v1 -> v2 step creates
/// it too.
pub(super) const SCHEMA_JOB_SPINE: &str = "
CREATE TABLE job_rules (
    kind             TEXT NOT NULL,
    name             TEXT NOT NULL,
    paused           INTEGER NOT NULL DEFAULT 0,
    next_due_at      INTEGER NOT NULL,
    objects_lifetime INTEGER NOT NULL DEFAULT 0,
    bytes_lifetime   INTEGER NOT NULL DEFAULT 0,
    lease_owner      TEXT,
    lease_expires_at INTEGER,
    PRIMARY KEY (kind, name)
);

CREATE TABLE job_runs (
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    kind             TEXT NOT NULL,
    rule             TEXT,
    origin           TEXT NOT NULL,
    scope            TEXT NOT NULL DEFAULT '{}',
    params           TEXT,
    status           TEXT NOT NULL,
    phase            TEXT NOT NULL DEFAULT '',
    counters         TEXT,
    cursor           TEXT,
    cursor_scope     TEXT,
    lease_owner      TEXT,
    lease_expires_at INTEGER,
    created_at       INTEGER NOT NULL,
    started_at       INTEGER,
    finished_at      INTEGER,
    updated_at       INTEGER NOT NULL,
    note             TEXT,
    bucket           TEXT GENERATED ALWAYS AS (json_extract(scope, '$.bucket')) VIRTUAL
);
CREATE INDEX idx_job_runs_rule ON job_runs(kind, rule, id) WHERE rule IS NOT NULL;
CREATE INDEX idx_job_runs_order ON job_runs(COALESCE(started_at, created_at), id);
CREATE INDEX idx_job_runs_oneoff_bucket ON job_runs(bucket, id) WHERE rule IS NULL;
-- One active one-off holds a bucket; a browser job (delete, copy, move) holds none.
CREATE UNIQUE INDEX idx_job_runs_bucket_holder ON job_runs(bucket)
    WHERE rule IS NULL AND kind IN ('reencrypt','migrate','backfill-metadata')
      AND status IN ('queued','running','cancelling');

CREATE TABLE job_failures (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id     INTEGER REFERENCES job_runs(id) ON DELETE CASCADE,
    kind       TEXT NOT NULL,
    rule       TEXT,
    object_key TEXT NOT NULL,
    detail     TEXT,
    error      TEXT NOT NULL,
    at         INTEGER NOT NULL
);
CREATE INDEX idx_job_failures_rule ON job_failures(kind, rule, id) WHERE rule IS NOT NULL;
CREATE INDEX idx_job_failures_run ON job_failures(run_id, id);
";

/// A new jobs DB: `jobs_meta`, the parity, outbox and cursor tables (shaped
/// as in jobs DB v1), and then the job spine.
const SCHEMA_V2_BASE: &str = "
CREATE TABLE jobs_meta (
    id      INTEGER PRIMARY KEY CHECK (id = 1),
    adopted INTEGER NOT NULL DEFAULT 0
);
-- adopted = 1: a rollback to 2.2.3 must not run its adopt_from (it clears the jobs tables).
INSERT INTO jobs_meta (id, adopted) VALUES (1, 1);

CREATE TABLE replication_object_failures (
    rule_name            TEXT NOT NULL,
    source_key           TEXT NOT NULL,
    consecutive_failures INTEGER NOT NULL DEFAULT 0,
    last_error           TEXT,
    last_failed_at       INTEGER,
    PRIMARY KEY (rule_name, source_key)
);

CREATE TABLE replication_parity_objects (
    rule_name   TEXT NOT NULL,
    side        TEXT NOT NULL,
    dest_key    TEXT NOT NULL,
    sha256      TEXT,
    size        INTEGER NOT NULL,
    etag        TEXT,
    stored_etag TEXT,
    updated_at  INTEGER NOT NULL,
    created_at  INTEGER,
    PRIMARY KEY (rule_name, side, dest_key)
);

CREATE TABLE event_outbox (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    kind            TEXT NOT NULL,
    bucket          TEXT NOT NULL,
    object_key      TEXT NOT NULL,
    source          TEXT NOT NULL,
    occurred_at     INTEGER NOT NULL,
    payload_json    TEXT NOT NULL DEFAULT '{}',
    status          TEXT NOT NULL DEFAULT 'pending',
    attempts        INTEGER NOT NULL DEFAULT 0,
    next_attempt_at INTEGER,
    claimed_by      TEXT,
    claimed_at      INTEGER,
    delivered_at    INTEGER,
    last_error      TEXT,
    created_at      INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX idx_event_outbox_status_due
    ON event_outbox(status, next_attempt_at, occurred_at, id);
CREATE INDEX idx_event_outbox_recent
    ON event_outbox(occurred_at DESC, id DESC);
CREATE INDEX idx_event_outbox_object
    ON event_outbox(bucket, object_key, occurred_at DESC);

CREATE TABLE event_deliveries (
    outbox_id   INTEGER NOT NULL REFERENCES event_outbox(id) ON DELETE CASCADE,
    endpoint_id TEXT NOT NULL,
    status      TEXT NOT NULL,
    attempts    INTEGER NOT NULL DEFAULT 0,
    last_error  TEXT,
    updated_at  INTEGER NOT NULL,
    PRIMARY KEY (outbox_id, endpoint_id)
);

CREATE TABLE listener_cursors (
    listener_name TEXT PRIMARY KEY,
    last_event_id INTEGER NOT NULL DEFAULT 0,
    updated_at    INTEGER NOT NULL DEFAULT (unixepoch())
);
";

pub(crate) mod v1_to_v2;

#[cfg(test)]
mod tests;
