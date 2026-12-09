// SPDX-License-Identifier: BUSL-1.1

//! The v1 -> v2 step on real v1 files: built by the DDL of the v1 release,
//! opened the way that release opened them.

use super::super::JobsDb;
use super::{active_oneoffs_refusal, V1_RUN_TABLES};
use crate::config_db::job_store::RuleKind;
use crate::config_db::{ConfigDbError, ConfigDbKeys};
use rusqlite::types::Value;
use rusqlite::Connection;
use std::path::{Path, PathBuf};

const KEY: &str = "jobs-db-v1-to-v2-test-key-0123456789abcdef";

/// A jobs DB file as the v1 release leaves it, with `seed` SQL run in it.
fn v1_file(dir: &Path, seed: &str) -> PathBuf {
    let path = dir.join("deltaglider_jobs.db");
    {
        let (conn, _) = crate::config_db::open_encrypted(&path, KEY, "v1 fixture").unwrap();
        conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")
            .unwrap();
        let mode: String = conn
            .pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        let tx = conn.unchecked_transaction().unwrap();
        tx.execute_batch(V1_DDL).unwrap();
        tx.pragma_update(None, "user_version", 1).unwrap();
        tx.commit().unwrap();
        conn.execute_batch(V1_JOBS_ONLY_DDL).unwrap();
        conn.execute_batch(
            "ALTER TABLE maintenance_jobs ADD COLUMN objects_adopted INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE maintenance_jobs ADD COLUMN objects_changed INTEGER NOT NULL DEFAULT 0;",
        )
        .unwrap();
        conn.execute_batch(seed).unwrap();
    }
    path
}

/// Rows of every v1 table, rules paused and running, every history kind.
const SEED: &str = "
INSERT INTO replication_state (rule_name, last_run_at, next_due_at, last_status,
    objects_copied_lifetime, bytes_copied_lifetime, paused, continuation_token,
    leader_instance_id, leader_expires_at)
    VALUES ('mirror', 50, 777, 'paused', 10, 2000, 1, '{\"cursor\":1}', 'node-a', 99999999999);
INSERT INTO replication_state (rule_name, next_due_at, last_status, paused)
    VALUES ('__event_consumer__', 0, 'idle', 0);
INSERT INTO replication_run_history (rule_name, started_at, finished_at, objects_copied, status)
    VALUES ('mirror', 40, 45, 3, 'succeeded');
INSERT INTO replication_failures (rule_name, run_id, occurred_at, source_key, dest_key, error_message)
    VALUES ('mirror', 1, 41, 's', 'd', 'boom');
INSERT INTO replication_object_failures (rule_name, source_key, consecutive_failures, last_error, last_failed_at)
    VALUES ('mirror', 's', 2, 'boom', 41);
INSERT INTO replication_parity (rule_name, status, progress_total) VALUES ('mirror', 'done', 9);
INSERT INTO replication_parity_objects (rule_name, side, dest_key, size, updated_at)
    VALUES ('mirror', 'source', 'k', 5, 1);
INSERT INTO event_outbox (kind, bucket, object_key, source, occurred_at)
    VALUES ('object.put', 'releases', 'k', 's3', 1);
INSERT INTO listener_cursors (listener_name, last_event_id) VALUES ('replication', 1);
INSERT INTO lifecycle_state (rule_name, last_run_at, next_due_at, last_status,
    objects_affected_lifetime, bytes_affected_lifetime, paused, continuation_token, cursor_scope)
    VALUES ('expire', 60, 888, 'succeeded', 4, 400, 0, 'build-9', 'releases|');
INSERT INTO lifecycle_run_history (rule_name, started_at, finished_at, objects_affected, status)
    VALUES ('expire', 55, 60, 4, 'succeeded');
INSERT INTO lifecycle_run_counts (run_id, objects_deleted) VALUES (1, 4);
INSERT INTO lifecycle_failures (rule_name, run_id, occurred_at, bucket, object_key, error_message)
    VALUES ('expire', 1, 56, 'releases', 'k', 'boom');
INSERT INTO maintenance_jobs (kind, bucket, status, phase, created_at, updated_at, finished_at)
    VALUES ('reencrypt', 'releases', 'completed', 'rewrite', 1, 2, 2);
INSERT INTO maintenance_failures (job_id, object_key, error, created_at) VALUES (1, 'k', 'boom', 1);
INSERT INTO lifecycle_scan_cache (bucket, key, etag, size, last_modified_ms, meta_json, seen_at)
    VALUES ('releases', 'k', 'e', 1, 1, '{}', 1);
";

fn tables(conn: &Connection) -> Vec<String> {
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
        .unwrap();
    stmt.query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

/// Every row of every table, for before/after comparisons.
fn dump(conn: &Connection) -> Vec<(String, Vec<Vec<Value>>)> {
    tables(conn)
        .into_iter()
        .map(|t| {
            let mut stmt = conn
                .prepare(&format!("SELECT * FROM {t} ORDER BY 1"))
                .unwrap();
            let n = stmt.column_count();
            let rows = stmt
                .query_map([], |r| (0..n).map(|i| r.get::<_, Value>(i)).collect())
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            (t, rows)
        })
        .collect()
}

fn version(conn: &Connection) -> i32 {
    conn.pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap()
}

fn raw(path: &Path) -> Connection {
    crate::config_db::open_encrypted(path, KEY, "raw")
        .unwrap()
        .0
}

fn files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut v: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            (
                e.file_name().to_string_lossy().into_owned(),
                std::fs::read(e.path()).unwrap(),
            )
        })
        .collect();
    v.sort();
    v
}

#[test]
fn rules_keep_pause_schedule_and_counters_and_history_goes() {
    let dir = tempfile::tempdir().unwrap();
    let path = v1_file(dir.path(), SEED);
    let db = JobsDb::open_live(&path, &ConfigDbKeys::primary_only(KEY)).unwrap();
    assert_eq!(version(&db.conn), 2);

    let jobs = db.jobs();
    let mirror = jobs
        .rule_state(RuleKind::Replication, "mirror")
        .unwrap()
        .unwrap();
    assert!(mirror.paused, "a paused rule stays paused");
    assert_eq!(mirror.next_due_at, 777);
    assert_eq!((mirror.objects_lifetime, mirror.bytes_lifetime), (10, 2000));
    assert_eq!(mirror.cursor, None, "the cursor of the old table is gone");
    assert_eq!(mirror.last_status, None, "the run history is gone");
    assert_eq!(mirror.lease_owner, None, "the lease is gone");
    assert!(jobs
        .rule_state(RuleKind::Replication, "__event_consumer__")
        .unwrap()
        .is_some());

    let expire = jobs
        .rule_state(RuleKind::Lifecycle, "expire")
        .unwrap()
        .unwrap();
    assert!(!expire.paused);
    assert_eq!(expire.next_due_at, 888);
    assert_eq!((expire.objects_lifetime, expire.bytes_lifetime), (4, 400));
    assert_eq!((expire.cursor, expire.cursor_scope), (None, None));

    for (kind, name) in [
        (RuleKind::Replication, "mirror"),
        (RuleKind::Lifecycle, "expire"),
    ] {
        assert!(jobs.rule_recent_runs(kind, name, 10).unwrap().is_empty());
        assert_eq!(jobs.rule_failure_count(kind, name, None).unwrap(), 0);
    }
    assert_eq!(jobs.oneoff_count().unwrap(), 0, "ended one-offs are gone");

    let left = tables(&db.conn);
    for t in V1_RUN_TABLES {
        assert!(!left.contains(&t.to_string()), "{t} is still there");
    }
    // The tables outside the job spine keep their rows.
    let count = |t: &str| -> i64 {
        db.conn
            .query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get(0))
            .unwrap()
    };
    for t in [
        "replication_object_failures",
        "replication_parity",
        "replication_parity_objects",
        "event_outbox",
        "listener_cursors",
        "lifecycle_scan_cache",
    ] {
        assert_eq!(count(t), 1, "{t}");
    }
}

#[test]
fn an_active_oneoff_refuses_the_boot_and_leaves_the_file() {
    for status in ["queued", "running", "cancelling"] {
        let dir = tempfile::tempdir().unwrap();
        let seed = format!(
            "{SEED}
             INSERT INTO maintenance_jobs (kind, bucket, status, phase, created_at, updated_at, params)
                 VALUES ('migrate', 'db-archive', '{status}', 'cleanup', 1, 2, '{{}}');"
        );
        let path = v1_file(dir.path(), &seed);
        let before = files(dir.path());
        let err = JobsDb::open_live(&path, &ConfigDbKeys::primary_only(KEY))
            .err()
            .expect("an active one-off must refuse the boot");
        let ConfigDbError::Refused(msg) = &err else {
            panic!("{status}: {err}");
        };
        assert!(msg.contains("#2 migrate on bucket 'db-archive'"), "{msg}");
        assert!(msg.contains(&format!("({status}, phase cleanup)")), "{msg}");
        assert!(msg.contains("previous release"), "{msg}");
        assert!(msg.contains("Nothing was changed on disk"), "{msg}");
        assert_eq!(files(dir.path()), before, "{status}: the files changed");
        let conn = raw(&path);
        assert_eq!(version(&conn), 1);
    }
}

#[test]
fn the_refusal_lists_every_active_job() {
    let msg = active_oneoffs_refusal(&["#1 a".into(), "#2 b".into()]);
    assert!(msg.starts_with("the jobs database holds 2 active"), "{msg}");
    assert!(msg.contains("#1 a; #2 b"), "{msg}");
}

#[test]
fn a_second_boot_is_a_no_op() {
    let dir = tempfile::tempdir().unwrap();
    let path = v1_file(dir.path(), SEED);
    let keys = ConfigDbKeys::primary_only(KEY);
    let first = {
        let db = JobsDb::open_live(&path, &keys).unwrap();
        dump(&db.conn)
    };
    let db = JobsDb::open_live(&path, &keys).unwrap();
    assert_eq!(version(&db.conn), 2);
    assert_eq!(dump(&db.conn), first);
}

/// A step that fails half way leaves the v1 file: the job spine that it
/// created first is rolled back with the rest.
#[test]
fn a_step_that_fails_half_way_leaves_a_v1_file() {
    let dir = tempfile::tempdir().unwrap();
    // `job_failures` is created after `job_rules` and `job_runs`.
    let path = v1_file(
        dir.path(),
        &format!("{SEED} CREATE TABLE job_failures (x);"),
    );
    let before = {
        let conn = raw(&path);
        dump(&conn)
    };
    let err = JobsDb::open_live(&path, &ConfigDbKeys::primary_only(KEY))
        .err()
        .expect("the step must fail");
    assert!(err.to_string().contains("job_failures"), "{err}");
    let conn = raw(&path);
    assert_eq!(version(&conn), 1);
    assert_eq!(dump(&conn), before, "a half step stayed");
}

/// Power loss: the files as a crash during the step leaves them (the WAL
/// holds the step's uncommitted pages) open as the v1 file.
#[test]
fn a_power_loss_during_the_step_leaves_a_v1_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = v1_file(dir.path(), SEED);
    let before = dump(&raw(&path));
    let crashed = tempfile::tempdir().unwrap();
    {
        let conn = raw(&path);
        // A tiny cache: the step's pages spill into the WAL before the commit.
        conn.pragma_update(None, "cache_size", 1).unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        super::step(&tx).unwrap();
        tx.pragma_update(None, "user_version", 2).unwrap();
        let wal = path.with_extension("db-wal");
        assert!(
            std::fs::metadata(&wal).unwrap().len() > 0,
            "the uncommitted step is in the WAL"
        );
        for p in [&path, &wal] {
            std::fs::copy(p, crashed.path().join(p.file_name().unwrap())).unwrap();
        }
        drop(tx);
    }
    let copy = crashed.path().join("deltaglider_jobs.db");
    let conn = raw(&copy);
    assert_eq!(version(&conn), 1);
    assert_eq!(dump(&conn), before);
}

/// The DDL of the v1 release (`jobs_db.rs` at schema v1).
const V1_DDL: &str = "
CREATE TABLE IF NOT EXISTS jobs_meta (
    id      INTEGER PRIMARY KEY CHECK (id = 1),
    adopted INTEGER NOT NULL DEFAULT 0
);
-- adopted = 1: a rollback to 2.2.3 must not run its adopt_from (it clears the jobs tables).
INSERT OR IGNORE INTO jobs_meta (id, adopted) VALUES (1, 1);

CREATE TABLE IF NOT EXISTS replication_state (
    rule_name               TEXT PRIMARY KEY,
    last_run_at             INTEGER,
    next_due_at             INTEGER NOT NULL,
    last_status             TEXT NOT NULL,
    objects_copied_lifetime INTEGER NOT NULL DEFAULT 0,
    bytes_copied_lifetime   INTEGER NOT NULL DEFAULT 0,
    paused                  INTEGER NOT NULL DEFAULT 0,
    continuation_token      TEXT,
    leader_instance_id      TEXT,
    leader_expires_at       INTEGER
);

CREATE TABLE IF NOT EXISTS replication_run_history (
    id                 INTEGER PRIMARY KEY AUTOINCREMENT,
    rule_name          TEXT NOT NULL,
    triggered_by       TEXT NOT NULL DEFAULT 'unknown',
    started_at         INTEGER NOT NULL,
    finished_at        INTEGER,
    objects_scanned    INTEGER NOT NULL DEFAULT 0,
    objects_copied     INTEGER NOT NULL DEFAULT 0,
    objects_skipped    INTEGER NOT NULL DEFAULT 0,
    objects_deleted    INTEGER NOT NULL DEFAULT 0,
    bytes_copied       INTEGER NOT NULL DEFAULT 0,
    errors             INTEGER NOT NULL DEFAULT 0,
    status             TEXT NOT NULL,
    delta_passthrough  INTEGER NOT NULL DEFAULT 0,
    bytes_egress_saved INTEGER NOT NULL DEFAULT 0,
    reconstructed      INTEGER NOT NULL DEFAULT 0,
    FOREIGN KEY (rule_name) REFERENCES replication_state(rule_name) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_run_history_rule
    ON replication_run_history(rule_name, started_at DESC);

CREATE TABLE IF NOT EXISTS replication_failures (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    rule_name     TEXT NOT NULL,
    run_id        INTEGER,
    occurred_at   INTEGER NOT NULL,
    source_key    TEXT NOT NULL,
    dest_key      TEXT NOT NULL,
    error_message TEXT NOT NULL,
    FOREIGN KEY (rule_name) REFERENCES replication_state(rule_name) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_failures_rule
    ON replication_failures(rule_name, occurred_at DESC);
CREATE INDEX IF NOT EXISTS idx_failures_run
    ON replication_failures(rule_name, run_id, occurred_at DESC);

CREATE TABLE IF NOT EXISTS replication_object_failures (
    rule_name            TEXT NOT NULL,
    source_key           TEXT NOT NULL,
    consecutive_failures INTEGER NOT NULL DEFAULT 0,
    last_error           TEXT,
    last_failed_at       INTEGER,
    PRIMARY KEY (rule_name, source_key)
);

CREATE TABLE IF NOT EXISTS replication_parity_objects (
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

CREATE TABLE IF NOT EXISTS replication_parity (
    rule_name           TEXT PRIMARY KEY,
    status              TEXT NOT NULL DEFAULT 'idle',
    scanned_at          INTEGER,
    progress_scanned    INTEGER NOT NULL DEFAULT 0,
    in_sync             INTEGER NOT NULL DEFAULT 0,
    outcome_json        TEXT,
    last_error          TEXT,
    leader_instance_id  TEXT,
    leader_expires_at   INTEGER,
    updated_at          INTEGER,
    progress_total      INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS event_outbox (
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
CREATE INDEX IF NOT EXISTS idx_event_outbox_status_due
    ON event_outbox(status, next_attempt_at, occurred_at, id);
CREATE INDEX IF NOT EXISTS idx_event_outbox_recent
    ON event_outbox(occurred_at DESC, id DESC);
CREATE INDEX IF NOT EXISTS idx_event_outbox_object
    ON event_outbox(bucket, object_key, occurred_at DESC);

CREATE TABLE IF NOT EXISTS event_deliveries (
    outbox_id   INTEGER NOT NULL REFERENCES event_outbox(id) ON DELETE CASCADE,
    endpoint_id TEXT NOT NULL,
    status      TEXT NOT NULL,
    attempts    INTEGER NOT NULL DEFAULT 0,
    last_error  TEXT,
    updated_at  INTEGER NOT NULL,
    PRIMARY KEY (outbox_id, endpoint_id)
);

CREATE TABLE IF NOT EXISTS listener_cursors (
    listener_name TEXT PRIMARY KEY,
    last_event_id INTEGER NOT NULL DEFAULT 0,
    updated_at    INTEGER NOT NULL DEFAULT (unixepoch())
);

CREATE TABLE IF NOT EXISTS lifecycle_state (
    rule_name                 TEXT PRIMARY KEY,
    last_run_at               INTEGER,
    next_due_at               INTEGER NOT NULL,
    last_status               TEXT NOT NULL,
    objects_affected_lifetime INTEGER NOT NULL DEFAULT 0,
    bytes_affected_lifetime   INTEGER NOT NULL DEFAULT 0,
    leader_instance_id        TEXT,
    leader_expires_at         INTEGER,
    continuation_token        TEXT,
    paused                    INTEGER NOT NULL DEFAULT 0,
    cursor_scope              TEXT
);

CREATE TABLE IF NOT EXISTS lifecycle_run_history (
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    rule_name        TEXT NOT NULL,
    triggered_by     TEXT NOT NULL DEFAULT 'unknown',
    started_at       INTEGER NOT NULL,
    finished_at      INTEGER,
    objects_scanned  INTEGER NOT NULL DEFAULT 0,
    objects_affected INTEGER NOT NULL DEFAULT 0,
    objects_skipped  INTEGER NOT NULL DEFAULT 0,
    bytes_affected   INTEGER NOT NULL DEFAULT 0,
    errors           INTEGER NOT NULL DEFAULT 0,
    status           TEXT NOT NULL,
    FOREIGN KEY (rule_name) REFERENCES lifecycle_state(rule_name) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_lifecycle_run_history_rule
    ON lifecycle_run_history(rule_name, started_at DESC);

CREATE TABLE IF NOT EXISTS lifecycle_failures (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    rule_name     TEXT NOT NULL,
    run_id        INTEGER,
    occurred_at   INTEGER NOT NULL,
    bucket        TEXT NOT NULL,
    object_key    TEXT NOT NULL,
    error_message TEXT NOT NULL,
    FOREIGN KEY (rule_name) REFERENCES lifecycle_state(rule_name) ON DELETE CASCADE,
    FOREIGN KEY (run_id) REFERENCES lifecycle_run_history(id) ON DELETE SET NULL
);
CREATE INDEX IF NOT EXISTS idx_lifecycle_failures_rule
    ON lifecycle_failures(rule_name, occurred_at DESC);
CREATE INDEX IF NOT EXISTS idx_lifecycle_failures_run
    ON lifecycle_failures(rule_name, run_id, occurred_at DESC);

CREATE TABLE IF NOT EXISTS maintenance_jobs (
    id                 INTEGER PRIMARY KEY AUTOINCREMENT,
    kind               TEXT NOT NULL DEFAULT 'reencrypt',
    bucket             TEXT NOT NULL,
    status             TEXT NOT NULL DEFAULT 'queued',
    phase              TEXT NOT NULL DEFAULT 'counting',
    objects_total      INTEGER,
    objects_done       INTEGER NOT NULL DEFAULT 0,
    objects_skipped    INTEGER NOT NULL DEFAULT 0,
    objects_failed     INTEGER NOT NULL DEFAULT 0,
    bytes_done         INTEGER NOT NULL DEFAULT 0,
    continuation_token TEXT,
    last_error         TEXT,
    triggered_by       TEXT,
    leader_instance_id TEXT,
    leader_expires_at  INTEGER,
    created_at         INTEGER NOT NULL,
    started_at         INTEGER,
    finished_at        INTEGER,
    updated_at         INTEGER NOT NULL,
    params             TEXT
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_maint_active_bucket
    ON maintenance_jobs(bucket)
    WHERE status IN ('queued','running','cancelling');

CREATE TABLE IF NOT EXISTS maintenance_failures (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    job_id      INTEGER NOT NULL,
    object_key  TEXT NOT NULL,
    error       TEXT NOT NULL,
    created_at  INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_maint_failures_job
    ON maintenance_failures(job_id, created_at DESC);
";

/// The additive DDL that the v1 release ran at every open.
const V1_JOBS_ONLY_DDL: &str = "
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
CREATE TABLE IF NOT EXISTS lifecycle_run_counts (
    run_id           INTEGER PRIMARY KEY
                     REFERENCES lifecycle_run_history(id) ON DELETE CASCADE,
    objects_deleted  INTEGER NOT NULL DEFAULT 0,
    objects_moved    INTEGER NOT NULL DEFAULT 0,
    objects_copied   INTEGER NOT NULL DEFAULT 0,
    objects_excluded INTEGER NOT NULL DEFAULT 0,
    objects_not_due  INTEGER NOT NULL DEFAULT 0
);
-- E6/F46: the delivered and failed prunes of every dispatcher tick read in
-- index order instead of sorting the backlog. Jobs DB only: an older binary
-- ignores them.
CREATE INDEX IF NOT EXISTS idx_event_outbox_delivered
    ON event_outbox (delivered_at, id) WHERE status = 'delivered';
CREATE INDEX IF NOT EXISTS idx_event_outbox_failed
    ON event_outbox (occurred_at, id) WHERE status = 'failed';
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
-- A delete job does not hold its bucket: several deletes, and a delete next
-- to a job that does, run on one bucket. The index of schema v1 counted
-- every kind.
DROP INDEX IF EXISTS idx_maint_active_bucket;
CREATE UNIQUE INDEX IF NOT EXISTS idx_maint_active_bucket_v2
    ON maintenance_jobs(bucket)
    WHERE status IN ('queued','running','cancelling') AND kind != 'delete';
";
