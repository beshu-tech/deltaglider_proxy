// SPDX-License-Identifier: BUSL-1.1

//! The job store against a real (in-memory) jobs DB.

use super::oneoffs::ONEOFF_RETENTION_SECS;
use super::rules::{RUN_HISTORY_MAX_PER_RULE, RUN_NOOP_RETENTION_SECS};
use super::status::{transition, RunEvent};
use super::*;
use crate::config_db::JobsDb;
use crate::lifecycle::{first_due_at, LifecycleRunTotals};
use crate::replication::{RunTotals, CONSUMER_LEASE_KEY};
use rusqlite::params;

const R: RuleKind = RuleKind::Replication;
const L: RuleKind = RuleKind::Lifecycle;

fn db() -> JobsDb {
    JobsDb::in_memory("testpass").expect("open in-memory db")
}

fn state(db: &JobsDb, kind: RuleKind, name: &str) -> RuleState {
    db.jobs().rule_state(kind, name).unwrap().unwrap()
}

fn failure<'a>(run_id: Option<i64>, at: i64, key: &'a str, error: &'a str) -> FailureInsert<'a> {
    FailureInsert {
        run_id,
        at,
        object_key: key,
        detail: None,
        error,
    }
}

/// A finished run of `rule` that processed `processed` objects at `t`.
fn finished_run(
    db: &JobsDb,
    kind: RuleKind,
    rule: &str,
    t: i64,
    processed: i64,
    status: RunStatus,
) -> i64 {
    let id = db
        .jobs()
        .rule_run_begin(kind, rule, t, "scheduler")
        .unwrap();
    let counters = RunCounters {
        processed,
        ..Default::default()
    };
    db.jobs()
        .rule_run_finish(id, status, t + 1, counters, t + 100)
        .unwrap();
    id
}

fn count(db: &JobsDb, sql: &str) -> i64 {
    db.conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

// ───────────────────────────── rules ─────────────────────────────

/// The tables with a `rule_name` column: the kind's own rule tables.
fn rule_name_tables(db: &JobsDb) -> Vec<String> {
    let mut stmt = db
        .conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
        .unwrap();
    let tables: Vec<String> = stmt
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let mut out: Vec<String> = tables
        .into_iter()
        .filter(|t| {
            let mut s = db.conn.prepare(&format!("PRAGMA table_info({t})")).unwrap();
            let cols: Vec<String> = s
                .query_map([], |r| r.get::<_, String>(1))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            cols.iter().any(|c| c == "rule_name")
        })
        .collect();
    out.sort();
    out
}

/// A deleted rule's rows go from EVERY table that names rules: the job
/// spine and the kind's own tables (the object failure ledger once
/// outlived its rule and poison-skipped a new rule of the same name).
#[test]
fn reconcile_rules_purges_every_rule_keyed_table() {
    let db = db();
    let jobs = db.jobs();
    jobs.rule_ensure(R, "gone", 100).unwrap();
    let run = jobs.rule_run_begin(R, "gone", 100, "scheduler").unwrap();
    jobs.rule_record_failure(R, "gone", failure(Some(run), 100, "k", "boom"), 10)
        .unwrap();
    db.replication_record_object_failure("gone", "k", "boom", 100)
        .unwrap();
    db.verify_result_save("gone", 1, true, "{}", 100).unwrap();
    assert_eq!(
        rule_name_tables(&db),
        vec![
            "replication_object_failures",
            "replication_parity_objects",
            "verify_results"
        ],
        "a new rule-keyed table must join RuleKind::own_rule_tables"
    );
    assert_eq!(jobs.rules_reconcile(R, &[]).unwrap(), 1);
    for table in rule_name_tables(&db) {
        let n = count(
            &db,
            &format!("SELECT count(*) FROM {table} WHERE rule_name = 'gone'"),
        );
        assert_eq!(n, 0, "{table} kept rows of a deleted rule");
    }
    for (table, col) in [
        ("job_rules", "name"),
        ("job_runs", "rule"),
        ("job_failures", "rule"),
    ] {
        let n = count(
            &db,
            &format!("SELECT count(*) FROM {table} WHERE {col} = 'gone'"),
        );
        assert_eq!(n, 0, "{table} kept rows of a deleted rule");
    }
}

#[test]
fn ensure_is_idempotent() {
    let db = db();
    for kind in [R, L] {
        db.jobs().rule_ensure(kind, "r1", 100).unwrap();
        db.jobs().rule_ensure(kind, "r1", 200).unwrap();
        let s = state(&db, kind, "r1");
        assert_eq!(s.next_due_at, 100);
        assert_eq!(s.last_status, None, "a rule that never ran has no status");
        assert!(!s.paused);
    }
}

#[test]
fn set_paused_round_trips() {
    let db = db();
    let jobs = db.jobs();
    jobs.rule_ensure(R, "r", 100).unwrap();
    assert!(jobs.rule_set_paused(R, "r", true).unwrap());
    assert!(state(&db, R, "r").paused);
    assert!(jobs.rule_set_paused(R, "r", false).unwrap());
    assert!(!state(&db, R, "r").paused);
    assert!(!jobs.rule_set_paused(R, "ghost", true).unwrap());
    // The kinds never share a rule row.
    assert!(!jobs.rule_set_paused(L, "r", true).unwrap());
}

#[test]
fn resume_unpauses_and_makes_the_rule_due_now() {
    let db = db();
    let jobs = db.jobs();
    jobs.rule_ensure(R, "r", 100).unwrap();
    jobs.rule_set_paused(R, "r", true).unwrap();
    // A pause stopped the run at "releases/m".
    let run = jobs.rule_run_begin(R, "r", 100, "scheduler").unwrap();
    jobs.rule_set_cursor(R, "r", Some("releases/m"), None)
        .unwrap();
    jobs.rule_run_finish(run, RunStatus::Paused, 101, RunCounters::default(), 99_999)
        .unwrap();
    assert!(jobs.rule_resume(R, "r", 500).unwrap());
    let st = state(&db, R, "r");
    assert!(!st.paused);
    assert_eq!(st.next_due_at, 500);
    assert_eq!(
        st.cursor.as_deref(),
        Some("releases/m"),
        "the next run continues where the paused run stopped"
    );
    // An earlier due time is kept.
    jobs.rule_set_paused(R, "r", true).unwrap();
    jobs.rule_set_next_due(R, "r", 10).unwrap();
    jobs.rule_resume(R, "r", 500).unwrap();
    assert_eq!(state(&db, R, "r").next_due_at, 10);
    assert!(!jobs.rule_resume(R, "ghost", 500).unwrap());
    // Resuming a LIVE rule does not force a run or drop its cursor.
    jobs.rule_set_next_due(R, "r", 99_999).unwrap();
    jobs.rule_set_cursor(R, "r", Some("keep"), None).unwrap();
    jobs.rule_resume(R, "r", 500).unwrap();
    let st = state(&db, R, "r");
    assert_eq!(st.next_due_at, 99_999);
    assert_eq!(st.cursor.as_deref(), Some("keep"));
}

/// A resume continues a run that a pause stopped at once; a rule paused
/// while idle keeps its schedule.
#[test]
fn a_resume_makes_a_pause_stopped_rule_due_now() {
    let db = db();
    let jobs = db.jobs();
    jobs.rule_ensure(L, "stopped", 100).unwrap();
    let run = jobs.rule_run_begin(L, "stopped", 10, "run-now").unwrap();
    jobs.rule_run_finish(run, RunStatus::Paused, 20, RunCounters::default(), 5_000)
        .unwrap();
    assert!(jobs
        .rule_due_now_if_stopped_by_pause(L, "stopped", 30)
        .unwrap());
    assert_eq!(state(&db, L, "stopped").next_due_at, 30);
    jobs.rule_ensure(L, "idle", 5_000).unwrap();
    assert!(!jobs
        .rule_due_now_if_stopped_by_pause(L, "idle", 30)
        .unwrap());
    assert_eq!(state(&db, L, "idle").next_due_at, 5_000);
}

/// A new rule first runs one tick after the proxy sees it, never on the
/// next check.
#[test]
fn a_new_rule_is_first_due_one_tick_later() {
    assert_eq!(first_due_at(1_000, 3_600), 4_600);
    assert_eq!(first_due_at(1_000, 0), 1_001, "never due at once");
    let db = db();
    db.jobs()
        .rule_ensure(L, "new", first_due_at(1_000, 3_600))
        .unwrap();
    assert_eq!(state(&db, L, "new").next_due_at, 4_600);
}

#[test]
fn lease_acquire_rejects_second_owner_until_expiry() {
    let db = db();
    let jobs = db.jobs();
    for kind in [R, L] {
        jobs.rule_ensure(kind, "r", 100).unwrap();
        assert!(jobs
            .rule_lease_acquire(kind, "r", "owner-a", 100, 30)
            .unwrap());
        assert!(!jobs
            .rule_lease_acquire(kind, "r", "owner-b", 120, 30)
            .unwrap());
        let st = state(&db, kind, "r");
        assert_eq!(st.lease_owner.as_deref(), Some("owner-a"));
        assert_eq!(st.lease_expires_at, Some(130));
        // AT exact expiry the owner still wins (renew and steal tile);
        // strictly past it the steal succeeds.
        assert!(!jobs
            .rule_lease_acquire(kind, "r", "owner-b", 130, 30)
            .unwrap());
        assert!(jobs
            .rule_lease_acquire(kind, "r", "owner-b", 131, 30)
            .unwrap());
        let st = state(&db, kind, "r");
        assert_eq!(st.lease_owner.as_deref(), Some("owner-b"));
        assert_eq!(st.lease_expires_at, Some(161));
        // Same owner while held: refused (callers renew instead).
        assert!(!jobs
            .rule_lease_acquire(kind, "r", "owner-b", 131, 30)
            .unwrap());
    }
    // No rule row: nothing to hold.
    assert!(!jobs.rule_lease_acquire(R, "zz", "w", 0, 60).unwrap());
}

#[test]
fn lease_release_only_by_current_owner() {
    let db = db();
    let jobs = db.jobs();
    jobs.rule_ensure(R, "r", 100).unwrap();
    assert!(jobs.rule_lease_acquire(R, "r", "owner-a", 100, 30).unwrap());
    assert!(!jobs.rule_lease_release(R, "r", "owner-b").unwrap());
    assert!(state(&db, R, "r").lease_owner.is_some());
    assert!(jobs.rule_lease_release(R, "r", "owner-a").unwrap());
    let st = state(&db, R, "r");
    assert!(st.lease_owner.is_none());
    assert!(st.lease_expires_at.is_none());
}

#[test]
fn lease_renew_only_by_current_owner_and_never_past_expiry() {
    let db = db();
    let jobs = db.jobs();
    jobs.rule_ensure(R, "r", 100).unwrap();
    assert!(jobs.rule_lease_acquire(R, "r", "owner-a", 100, 30).unwrap());
    assert!(!jobs.rule_lease_renew(R, "r", "owner-b", 110, 30).unwrap());
    assert!(jobs.rule_lease_renew(R, "r", "owner-a", 110, 30).unwrap());
    let st = state(&db, R, "r");
    assert_eq!(st.lease_owner.as_deref(), Some("owner-a"));
    assert_eq!(st.lease_expires_at, Some(140));

    jobs.rule_ensure(L, "r", 100).unwrap();
    assert!(jobs.rule_lease_acquire(L, "r", "owner-a", 100, 10).unwrap());
    // expires 110; a tick before expiry renews.
    assert!(jobs.rule_lease_renew(L, "r", "owner-a", 109, 10).unwrap());
    // expires 119; AT the expiry instant it is still the owner's (`>=`).
    assert!(jobs.rule_lease_renew(L, "r", "owner-a", 119, 10).unwrap());
    // expires 129; one tick past it the lease is gone.
    assert!(!jobs.rule_lease_renew(L, "r", "owner-a", 130, 10).unwrap());
    let st = state(&db, L, "r");
    assert_eq!(st.lease_owner.as_deref(), Some("owner-a"));
    assert_eq!(st.lease_expires_at, Some(129));
}

#[test]
fn lease_held_sees_any_unexpired_owner() {
    let db = db();
    let jobs = db.jobs();
    jobs.rule_ensure(R, "r", 0).unwrap();
    assert!(!jobs.rule_lease_held(R, "r", 100).unwrap());
    jobs.rule_lease_acquire(R, "r", "w", 100, 30).unwrap();
    assert!(jobs.rule_lease_held(R, "r", 130).unwrap());
    assert!(!jobs.rule_lease_held(R, "r", 131).unwrap());
}

#[test]
fn keeper_step_truth_table() {
    use crate::coordination::LeaseError;
    let secs = std::time::Duration::from_secs;
    let (hb, ttl) = (secs(60), secs(300));
    let err = Err(LeaseError::Backend("busy".into()));
    assert_eq!(keeper_step(&Ok(()), secs(999), hb, ttl), KeeperStep::Held);
    assert_eq!(
        keeper_step(&Err(LeaseError::Lost), secs(0), hb, ttl),
        KeeperStep::Lost
    );
    assert_eq!(keeper_step(&err, secs(60), hb, ttl), KeeperStep::Retry);
    assert_eq!(keeper_step(&err, secs(239), hb, ttl), KeeperStep::Retry);
    // The next retry would land at the expiry: lost now.
    assert_eq!(keeper_step(&err, secs(240), hb, ttl), KeeperStep::Lost);
}

#[test]
fn begin_and_finish_run_update_the_run_and_the_rule() {
    let db = db();
    let jobs = db.jobs();
    jobs.rule_ensure(R, "r", 100).unwrap();
    let id = jobs.rule_run_begin(R, "r", 200, "run-now").unwrap();
    assert!(id > 0);
    assert_eq!(state(&db, R, "r").last_status, Some(RunStatus::Running));

    let totals = RunTotals {
        objects_scanned: 10,
        objects_copied: 7,
        objects_skipped: 3,
        objects_deleted: 0,
        bytes_copied: 1024,
        errors: 0,
        delta_passthrough: 4,
        reconstructed: 2,
        ..Default::default()
    };
    assert!(jobs
        .rule_run_finish(id, RunStatus::Completed, 300, totals.into(), 900)
        .unwrap());
    // An ended run stays as it is.
    assert!(!jobs
        .rule_run_finish(id, RunStatus::Failed, 301, RunCounters::default(), 1)
        .unwrap());
    assert!(jobs
        .rule_run_finish(id, RunStatus::Running, 301, RunCounters::default(), 1)
        .is_err());

    let done = state(&db, R, "r");
    assert_eq!(done.last_status, Some(RunStatus::Completed));
    assert_eq!(done.last_run_at, Some(300));
    assert_eq!(done.next_due_at, 900);
    assert_eq!(done.objects_lifetime, 7);
    assert_eq!(done.bytes_lifetime, 1024);

    let runs = jobs.rule_recent_runs(R, "r", 10).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].origin, "run-now");
    assert_eq!(runs[0].status, RunStatus::Completed);
    assert_eq!(runs[0].counters.processed, 7);
    assert_eq!(runs[0].counters.bytes, 1024);
    assert_eq!(runs[0].counters.delta_passthrough, 4);
    assert_eq!(runs[0].counters.reconstructed, 2);
}

#[test]
fn a_lifecycle_run_keeps_its_split() {
    let db = db();
    let jobs = db.jobs();
    jobs.rule_ensure(L, "r", 100).unwrap();
    let run_id = jobs.rule_run_begin(L, "r", 200, "run-now").unwrap();
    assert_eq!(state(&db, L, "r").last_status, Some(RunStatus::Running));
    let totals = LifecycleRunTotals {
        objects_scanned: 10,
        objects_affected: 2,
        objects_skipped: 8,
        bytes_affected: 1234,
        errors: 0,
        objects_deleted: 1,
        objects_moved: 1,
        objects_not_due: 5,
        objects_excluded: 3,
        ..LifecycleRunTotals::default()
    };
    jobs.rule_run_finish(run_id, RunStatus::Completed, 300, totals.into(), 900)
        .unwrap();
    let done = state(&db, L, "r");
    assert_eq!(done.last_status, Some(RunStatus::Completed));
    assert_eq!(done.last_run_at, Some(300));
    assert_eq!(done.next_due_at, 900);
    assert_eq!(done.objects_lifetime, 2);
    assert_eq!(done.bytes_lifetime, 1234);

    let runs = jobs.rule_recent_runs(L, "r", 10).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].origin, "run-now");
    assert!(runs[0].counters_written, "the split is stored with the run");
    let c = runs[0].counters;
    assert_eq!(
        (
            c.processed,
            c.deleted,
            c.moved,
            c.copied,
            c.excluded,
            c.not_due
        ),
        (2, 1, 1, 0, 3, 5)
    );
    // A running run has no counters yet; a removed rule takes its runs.
    jobs.rule_run_begin(L, "r", 400, "scheduler").unwrap();
    assert!(!jobs.rule_recent_runs(L, "r", 1).unwrap()[0].counters_written);
    jobs.rules_reconcile(L, &[]).unwrap();
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM job_runs WHERE kind = 'lifecycle'"
        ),
        0
    );
}

#[test]
fn runs_page_filters_hides_noops_and_pages_by_keyset() {
    let db = db();
    let jobs = db.jobs();
    jobs.rule_ensure(R, "a", 0).unwrap();
    jobs.rule_ensure(R, "b", 0).unwrap();
    let a1 = finished_run(&db, R, "a", 100, 5, RunStatus::Completed);
    let _noop = finished_run(&db, R, "a", 200, 0, RunStatus::Completed);
    let b1 = finished_run(&db, R, "b", 300, 0, RunStatus::Failed);
    let running = jobs.rule_run_begin(R, "a", 400, "run-now").unwrap();
    let ids = |f: &RunPageFilter| {
        jobs.runs_page(f)
            .unwrap()
            .iter()
            .map(|r| r.id)
            .collect::<Vec<_>>()
    };
    let rules = |names: &[&str]| RunSelector::Rules {
        kind: R,
        names: names.iter().map(|n| n.to_string()).collect(),
    };
    let all = RunPageFilter {
        select: vec![rules(&["a", "b"])],
        hide_noop: true,
        limit: 10,
        ..Default::default()
    };
    // The completed no-op hides; a failed no-op and a running run stay.
    assert_eq!(ids(&all), vec![running, b1, a1]);
    let only_a = RunPageFilter {
        select: vec![rules(&["a"])],
        ..all.clone()
    };
    assert_eq!(ids(&only_a), vec![running, a1]);
    let active = RunPageFilter {
        status: RunStatusFilter::Active,
        ..all.clone()
    };
    assert_eq!(ids(&active), vec![running]);
    let failed = RunPageFilter {
        status: RunStatusFilter::Failed,
        ..all.clone()
    };
    assert_eq!(ids(&failed), vec![b1]);
    let next = RunPageFilter {
        before: Some((300, b1)),
        ..all.clone()
    };
    assert_eq!(ids(&next), vec![a1]);
    // Another kind's runs of the same name are not this rule's.
    assert!(ids(&RunPageFilter {
        select: vec![RunSelector::Rules {
            kind: L,
            names: vec!["a".into()]
        }],
        ..all
    })
    .is_empty());
}

/// R34-3: a lifecycle run that only moved or copied objects changed something: the no-op filter and retention keep it.
#[test]
fn a_lifecycle_run_that_moved_objects_is_not_a_no_op() {
    let db = db();
    let jobs = db.jobs();
    jobs.rule_ensure(L, "r", 0).unwrap();
    let run = |t: i64, c: RunCounters| {
        let id = jobs.rule_run_begin(L, "r", t, "scheduler").unwrap();
        jobs.rule_run_finish(id, RunStatus::Completed, t + 1, c, t + 100)
            .unwrap();
        id
    };
    let moved = run(
        100,
        RunCounters {
            moved: 85,
            ..Default::default()
        },
    );
    let copied = run(
        200,
        RunCounters {
            copied: 3,
            ..Default::default()
        },
    );
    let nothing = run(
        300,
        RunCounters {
            not_due: 15,
            ..Default::default()
        },
    );
    let filter = RunPageFilter {
        select: vec![RunSelector::Rules {
            kind: L,
            names: vec!["r".into()],
        }],
        hide_noop: true,
        limit: 10,
        ..Default::default()
    };
    let ids: Vec<i64> = jobs
        .runs_page(&filter)
        .unwrap()
        .iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(
        ids,
        vec![copied, moved],
        "the run of 15 not due is the only no-op ({nothing})"
    );
}

/// A run that ended with failed objects is `completed`; the Failed filter
/// still finds it.
#[test]
fn the_failed_filter_takes_a_completed_run_with_failures() {
    let db = db();
    let jobs = db.jobs();
    jobs.rule_ensure(R, "r", 0).unwrap();
    let clean = finished_run(&db, R, "r", 100, 3, RunStatus::Completed);
    let id = jobs.rule_run_begin(R, "r", 200, "scheduler").unwrap();
    let counters = RunCounters {
        processed: 3,
        failed: 1,
        ..Default::default()
    };
    jobs.rule_run_finish(id, RunStatus::Completed, 201, counters, 0)
        .unwrap();
    let f = RunPageFilter {
        select: vec![RunSelector::Rules {
            kind: R,
            names: vec!["r".into()],
        }],
        status: RunStatusFilter::Failed,
        limit: 10,
        ..Default::default()
    };
    let ids: Vec<i64> = jobs.runs_page(&f).unwrap().iter().map(|r| r.id).collect();
    assert_eq!(ids, vec![id]);
    assert!(!ids.contains(&clean));
}

#[test]
fn retention_drops_old_noop_runs_with_their_failures() {
    let db = db();
    let jobs = db.jobs();
    jobs.rule_ensure(R, "r", 0).unwrap();
    let old_noop = finished_run(&db, R, "r", 1_000, 0, RunStatus::Completed);
    let old_work = finished_run(&db, R, "r", 1_100, 3, RunStatus::Completed);
    let old_failed = jobs.rule_run_begin(R, "r", 1_200, "scheduler").unwrap();
    jobs.rule_record_failure(R, "r", failure(Some(old_failed), 1_200, "k", "boom"), 100)
        .unwrap();
    let counters = RunCounters {
        failed: 1,
        ..Default::default()
    };
    jobs.rule_run_finish(old_failed, RunStatus::Failed, 1_201, counters, 0)
        .unwrap();
    // A run that ends past the window prunes the old no-op only.
    let late = 1_000 + RUN_NOOP_RETENTION_SECS + 10;
    let new = finished_run(&db, R, "r", late, 0, RunStatus::Completed);
    let kept: Vec<i64> = jobs
        .rule_recent_runs(R, "r", 10)
        .unwrap()
        .iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(kept, vec![new, old_failed, old_work]);
    assert!(!kept.contains(&old_noop));
    assert_eq!(
        jobs.rule_failure_count(R, "r", Some(old_failed)).unwrap(),
        1
    );
}

#[test]
fn retention_keeps_at_most_the_newest_runs_of_a_rule() {
    let db = db();
    db.jobs().rule_ensure(R, "r", 0).unwrap();
    let first = finished_run(&db, R, "r", 10, 1, RunStatus::Completed);
    for t in 0..RUN_HISTORY_MAX_PER_RULE {
        finished_run(&db, R, "r", 20 + t, 1, RunStatus::Completed);
    }
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM job_runs"),
        RUN_HISTORY_MAX_PER_RULE
    );
    assert!(db
        .jobs()
        .rule_recent_runs(R, "r", 2_000)
        .unwrap()
        .iter()
        .all(|r| r.id != first));
}

#[test]
fn a_kill_request_flips_the_running_run_and_is_observable() {
    let db = db();
    let jobs = db.jobs();
    jobs.rule_ensure(R, "r", 100).unwrap();
    let id = jobs.rule_run_begin(R, "r", 200, "scheduler").unwrap();
    assert!(!jobs.run_cancel_requested(id).unwrap());
    assert!(jobs.rule_run_request_kill(R, "r", id).unwrap());
    assert!(jobs.run_cancel_requested(id).unwrap());
    // The jobs list reads the run's live status.
    assert_eq!(
        jobs.rule_latest_run(R, "r").unwrap().unwrap().status,
        RunStatus::Cancelling
    );
    assert_eq!(state(&db, R, "r").last_status, Some(RunStatus::Cancelling));
    jobs.rule_run_finish(id, RunStatus::Cancelled, 300, RunCounters::default(), 900)
        .unwrap();
    assert!(!jobs.rule_run_request_kill(R, "r", id).unwrap());
    assert_eq!(
        jobs.rule_latest_run(R, "r").unwrap().unwrap().status,
        RunStatus::Cancelled
    );
}

#[test]
fn record_failure_rings_by_max_retained_and_keeps_the_run_id() {
    let db = db();
    let jobs = db.jobs();
    for kind in [R, L] {
        jobs.rule_ensure(kind, "r", 100).unwrap();
        let run = jobs.rule_run_begin(kind, "r", 200, "scheduler").unwrap();
        for i in 0..5 {
            jobs.rule_record_failure(
                kind,
                "r",
                FailureInsert {
                    run_id: Some(run),
                    at: 100 + i,
                    object_key: &format!("k-{i}"),
                    detail: Some("b"),
                    error: &format!("err-{i}"),
                },
                3,
            )
            .unwrap();
        }
        let recent = jobs.rule_failures(kind, "r", None, 10).unwrap();
        assert_eq!(recent.len(), 3);
        assert!(recent.iter().all(|f| f.run_id == Some(run)));
        assert!(recent.iter().all(|f| f.detail.as_deref() == Some("b")));
        let msgs: Vec<_> = recent.iter().map(|f| f.error.as_str()).collect();
        assert_eq!(msgs, vec!["err-4", "err-3", "err-2"]);
        let keys: Vec<_> = recent.iter().map(|f| f.object_key.as_str()).collect();
        assert_eq!(keys, vec!["k-4", "k-3", "k-2"]);
    }
    // The ring of one rule never evicts another's.
    assert_eq!(jobs.rule_failure_count(R, "r", None).unwrap(), 3);
}

/// A key that the event consumer retries keeps ONE failure row (the
/// newest), so its retries cannot push every other failure out of the
/// ring. A run's failures of the same key are never folded.
#[test]
fn event_failures_keep_one_row_per_key() {
    let db = db();
    let jobs = db.jobs();
    jobs.rule_ensure(R, "r", 100).unwrap();
    let run7 = jobs.rule_run_begin(R, "r", 100, "scheduler").unwrap();
    let run8 = jobs.rule_run_begin(R, "r", 100, "scheduler").unwrap();
    let in_run = |key: &str, msg: &str| {
        jobs.rule_record_failure(R, "r", failure(Some(run7), 100, key, msg), 50)
            .unwrap()
    };
    in_run("a", "run-1");
    in_run("a", "run-2");
    for i in 0..10 {
        jobs.rule_record_event_failure(
            R,
            "r",
            failure(None, 200 + i, "hot", &format!("ev-{i}")),
            50,
        )
        .unwrap();
    }
    jobs.rule_record_event_failure(R, "r", failure(None, 300, "cold", "ev-cold"), 50)
        .unwrap();
    let all = jobs.rule_failures(R, "r", None, 100).unwrap();
    let hot: Vec<_> = all.iter().filter(|f| f.object_key == "hot").collect();
    assert_eq!(hot.len(), 1, "one row per retried key");
    assert_eq!(hot[0].error, "ev-9", "the newest attempt wins");
    assert_eq!(all.iter().filter(|f| f.object_key == "a").count(), 2);
    assert_eq!(jobs.rule_failure_count(R, "r", None).unwrap(), 4);
    // The run's summary counts only its own rows.
    assert_eq!(
        jobs.rule_run_failure_summary(R, "r", run7).unwrap(),
        (2, Some("run-2".to_string()))
    );
    assert_eq!(
        jobs.rule_run_failure_summary(R, "r", run8).unwrap(),
        (0, None)
    );
}

#[test]
fn reconcile_rules_removes_orphans() {
    let db = db();
    let jobs = db.jobs();
    for kind in [R, L] {
        jobs.rule_ensure(kind, "r1", 100).unwrap();
        jobs.rule_ensure(kind, "r2", 100).unwrap();
        jobs.rule_ensure(kind, "r3", 100).unwrap();
    }
    let removed = jobs
        .rules_reconcile(R, &["r1".to_string(), "r2".to_string()])
        .unwrap();
    assert_eq!(removed, 1);
    assert!(jobs.rule_state(R, "r3").unwrap().is_none());
    assert!(
        jobs.rule_state(L, "r3").unwrap().is_some(),
        "a reconcile of one kind leaves the other kind's rules"
    );
}

/// The event consumer keeps its lease in a rule row of its own name. The
/// reconcile after every config apply and at boot deleted it as an orphan
/// rule, and cut a lease that was held.
#[test]
fn reconcile_rules_keeps_the_event_consumer_lease() {
    let db = db();
    let jobs = db.jobs();
    jobs.rule_ensure(R, "r1", 100).unwrap();
    jobs.rule_ensure(R, "gone", 100).unwrap();
    jobs.rule_ensure(R, CONSUMER_LEASE_KEY, 100).unwrap();
    assert!(jobs
        .rule_lease_acquire(R, CONSUMER_LEASE_KEY, "consumer-1", 100, 60)
        .unwrap());
    assert_eq!(
        jobs.rules_reconcile(R, &["r1".to_string()]).unwrap(),
        1,
        "only the removed rule"
    );
    assert!(jobs.rule_state(R, "gone").unwrap().is_none());
    assert!(jobs.rule_state(R, CONSUMER_LEASE_KEY).unwrap().is_some());
    assert!(
        !jobs
            .rule_lease_acquire(R, CONSUMER_LEASE_KEY, "consumer-2", 101, 60)
            .unwrap(),
        "the held lease survives the reconcile"
    );
}

#[test]
fn boot_reconcile_fails_a_running_run_and_keeps_its_cursor() {
    for (kind, note) in [(R, "died mid-run"), (L, "died mid-lifecycle-run")] {
        let db = db();
        let jobs = db.jobs();
        jobs.rule_ensure(kind, "r", 100).unwrap();
        // A budget-stopped run left a cursor; the next run takes it over.
        let first = jobs.rule_run_begin(kind, "r", 10, "scheduler").unwrap();
        jobs.rule_set_cursor(kind, "r", Some("page-3"), Some("b|"))
            .unwrap();
        jobs.rule_run_finish(first, RunStatus::Deferred, 11, RunCounters::default(), 0)
            .unwrap();
        let run = jobs.rule_run_begin(kind, "r", 200, "scheduler").unwrap();
        assert_eq!(
            jobs.run(run).unwrap().unwrap().cursor.as_deref(),
            Some("page-3")
        );

        assert_eq!(jobs.rules_reconcile_on_boot(kind, 100).unwrap(), 1);
        let runs = jobs.rule_recent_runs(kind, "r", 10).unwrap();
        assert_eq!((runs[0].id, runs[0].status), (run, RunStatus::Failed));
        assert!(runs[0].finished_at.is_some());
        let fails = jobs.rule_failures(kind, "r", None, 10).unwrap();
        assert_eq!(fails.len(), 1);
        assert_eq!(fails[0].run_id, Some(run));
        assert!(fails[0].error.contains(note), "{}", fails[0].error);
        let st = state(&db, kind, "r");
        assert_eq!(st.last_status, Some(RunStatus::Failed));
        // The cursor survives: the next tick resumes mid-bucket.
        assert_eq!(st.cursor.as_deref(), Some("page-3"));
        assert_eq!(st.cursor_scope.as_deref(), Some("b|"));
    }
}

/// A crash mid-kill: the operator's kill wins, the run is cancelled.
#[test]
fn boot_reconcile_settles_a_cancelling_run_as_cancelled() {
    let db = db();
    let jobs = db.jobs();
    jobs.rule_ensure(R, "r", 0).unwrap();
    let run = jobs.rule_run_begin(R, "r", 10, "scheduler").unwrap();
    jobs.rule_run_request_kill(R, "r", run).unwrap();
    assert_eq!(jobs.rules_reconcile_on_boot(R, 10).unwrap(), 1);
    assert_eq!(jobs.run(run).unwrap().unwrap().status, RunStatus::Cancelled);
}

/// The process died INSIDE its lease TTL: at boot the lease still looks
/// live, but it can only belong to a dead process of this node. Boot lapses
/// it, then settles the run.
#[test]
fn boot_reconcile_lapses_the_leases_of_this_node() {
    let db = db();
    let jobs = db.jobs();
    let now = current_unix_seconds();
    jobs.rule_ensure(R, "r", 0).unwrap();
    assert!(jobs
        .rule_lease_acquire(R, "r", "dead-prior-self", now, 9_999)
        .unwrap());
    let run = jobs.rule_run_begin(R, "r", now, "scheduler").unwrap();
    assert_eq!(jobs.rules_reconcile_on_boot(R, 10).unwrap(), 1);
    assert_eq!(jobs.run(run).unwrap().unwrap().status, RunStatus::Failed);
    let st = state(&db, R, "r");
    assert_eq!((st.lease_owner, st.lease_expires_at), (None, None));
    assert!(jobs.rule_lease_acquire(R, "r", "me", now, 60).unwrap());
}

#[test]
fn boot_reconcile_prunes_the_failure_ring_per_rule() {
    // A rapid-restart loop inserts a failure row per zombie run; the ring
    // stays bounded to `max_failures_retained` per rule.
    for (kind, note) in [(R, "died mid-run"), (L, "died mid-lifecycle-run")] {
        let db = db();
        let jobs = db.jobs();
        jobs.rule_ensure(kind, "r", 100).unwrap();
        const MAX: u32 = 3;
        for _ in 0..(MAX as usize + 5) {
            jobs.rule_run_begin(kind, "r", 200, "scheduler").unwrap();
        }
        let running = jobs
            .rule_recent_runs(kind, "r", 100)
            .unwrap()
            .iter()
            .filter(|r| r.status == RunStatus::Running)
            .count();
        assert_eq!(running, MAX as usize + 5);
        assert_eq!(
            jobs.rules_reconcile_on_boot(kind, MAX).unwrap(),
            MAX as usize + 5
        );
        let fails = jobs.rule_failures(kind, "r", None, 100).unwrap();
        assert_eq!(
            fails.len(),
            MAX as usize,
            "boot reconcile must prune the failure ring to max_failures_retained"
        );
        assert!(fails.iter().all(|f| f.error.contains(note)));
    }
}

/// The cursor lives on the rule's newest run.
#[test]
fn cursor_round_trips_on_the_newest_run() {
    let db = db();
    let jobs = db.jobs();
    jobs.rule_ensure(L, "r", 100).unwrap();
    let st = state(&db, L, "r");
    assert!(!st.paused);
    assert_eq!(st.cursor, None);
    // No run yet: nothing to hold a cursor.
    jobs.rule_set_cursor(L, "r", Some("lost"), Some("b|"))
        .unwrap();
    assert_eq!(state(&db, L, "r").cursor, None);

    jobs.rule_run_begin(L, "r", 100, "scheduler").unwrap();
    assert!(jobs.rule_set_paused(L, "r", true).unwrap());
    jobs.rule_set_cursor(L, "r", Some("page-7"), Some("b|logs/"))
        .unwrap();
    let st = state(&db, L, "r");
    assert!(st.paused);
    assert_eq!(st.cursor.as_deref(), Some("page-7"));
    assert_eq!(st.cursor_scope.as_deref(), Some("b|logs/"));

    assert!(jobs.rule_set_paused(L, "r", false).unwrap());
    jobs.rule_set_cursor(L, "r", None, Some("b|logs/")).unwrap();
    let st = state(&db, L, "r");
    assert!(!st.paused);
    assert_eq!(st.cursor, None);
    assert_eq!(st.cursor_scope, None, "a cleared cursor carries no scope");
}

// ──────────────────────────── one-offs ────────────────────────────

fn create(
    db: &JobsDb,
    kind: &str,
    bucket: &str,
    phase: &str,
    params_json: Option<&str>,
    now: i64,
) -> Option<i64> {
    db.jobs()
        .oneoff_create(kind, bucket, phase, params_json, "admin", now)
        .unwrap()
}

fn job(db: &JobsDb, id: i64) -> JobRun {
    db.jobs().run(id).unwrap().unwrap()
}

fn holder(db: &JobsDb, bucket: &str) -> Option<JobRun> {
    db.jobs().oneoff_holder_of_bucket(bucket).unwrap()
}

fn arm_keys(db: &JobsDb) -> Vec<String> {
    let mut keys: Vec<String> = db
        .jobs()
        .oneoff_gate_arms()
        .unwrap()
        .into_iter()
        .map(|a| a.key)
        .collect();
    keys.sort();
    keys
}

fn claim(db: &JobsDb, owner: &str, now: i64) -> Option<JobRun> {
    db.jobs().oneoff_claim_next(None, owner, now, 60).unwrap()
}

fn progress(
    total: Option<i64>,
    processed: i64,
    skipped: i64,
    failed: i64,
    bytes: i64,
) -> RunCounters {
    RunCounters {
        total,
        processed,
        skipped,
        failed,
        bytes,
        ..Default::default()
    }
}

fn lease_cols(db: &JobsDb, id: i64) -> (Option<String>, Option<i64>) {
    let j = job(db, id);
    (j.lease_owner, j.lease_expires_at)
}

/// A lease or `not_before` already in the past is not a time to wake at:
/// the claim did not take that row, so time alone does not make it
/// claimable.
#[test]
fn next_due_ignores_times_already_past() {
    let db = db();
    let now = 10_000;
    let past = create(&db, "reencrypt", "a", "counting", None, 100).unwrap();
    db.conn
        .execute(
            "UPDATE job_runs SET status = 'running', lease_owner = 'peer', lease_expires_at = ?
              WHERE id = ?",
            params![now - 100, past],
        )
        .unwrap();
    assert_eq!(db.jobs().oneoff_next_due_at(now).unwrap(), None);
    let future = create(&db, "reencrypt", "b", "counting", None, 101).unwrap();
    db.conn
        .execute(
            "UPDATE job_runs SET lease_owner = 'deferred', lease_expires_at = ? WHERE id = ?",
            params![now + 30, future],
        )
        .unwrap();
    assert_eq!(db.jobs().oneoff_next_due_at(now).unwrap(), Some(now + 30));
    // The claim takes a row only once its time is BEFORE `now`: a time equal
    // to `now` is still a time to wake at.
    assert_eq!(
        db.jobs().oneoff_next_due_at(now + 30).unwrap(),
        Some(now + 30)
    );
}

#[test]
fn create_and_load_active_job() {
    let db = db();
    let id = create(&db, "reencrypt", "pippo", "counting", None, 100).unwrap();
    let job = holder(&db, "pippo").unwrap();
    assert_eq!(job.id, id);
    assert_eq!(job.status, RunStatus::Queued);
    assert_eq!(job.phase, "counting");
    assert_eq!(job.kind, "reencrypt");
    assert_eq!(job.bucket, "pippo");
    assert_eq!(job.rule, None);
    assert_eq!(job.origin, "admin");
    assert_eq!(job.counters.total, None);
    assert_eq!(arm_keys(&db), vec!["pippo"]);
}

/// A delete job holds no bucket: it runs next to a job that does and next
/// to other deletes, arms no write gate, and only the delete lane claims it.
#[test]
fn delete_jobs_hold_no_bucket_and_run_in_their_own_lane() {
    use crate::maintenance::delete::{KIND, PHASE};
    let db = db();
    let now = current_unix_seconds();
    let r = create(&db, "reencrypt", "b", "counting", None, 1).unwrap();
    let d1 =
        create(&db, KIND, "b", PHASE, Some("{}"), 1).expect("a delete next to a re-encryption");
    let d2 = create(&db, KIND, "b", PHASE, Some("{}"), 1).expect("two deletes on one bucket");
    assert!(
        create(&db, "backfill-metadata", "b", "counting", None, 1).is_none(),
        "a second job that holds the bucket is still refused"
    );
    assert_eq!(arm_keys(&db), vec!["b"]);
    assert!(db
        .jobs()
        .oneoff_gate_arms()
        .unwrap()
        .iter()
        .all(|a| a.job_id == r));
    assert_eq!(holder(&db, "b").map(|j| j.id), Some(r));
    assert_eq!(db.jobs().oneoff_active_for_bucket("b").unwrap().len(), 3);
    let claim = |lane| {
        db.jobs()
            .oneoff_claim_next(Some(lane), "w", now, 60)
            .unwrap()
            .map(|j| j.id)
    };
    assert_eq!(claim(Lane::Parallel), Some(d1));
    assert_eq!(claim(Lane::Parallel), Some(d2));
    assert_eq!(claim(Lane::Parallel), None);
    assert_eq!(claim(Lane::Serial), Some(r));
    assert_eq!(claim(Lane::Serial), None);
}

/// R20-3: a held-kind job on another bucket waits behind the running one, else behind the oldest one queued before it.
#[test]
fn a_queued_held_job_names_the_job_it_waits_behind() {
    use crate::maintenance::delete::{KIND, PHASE};
    let db = db();
    let now = current_unix_seconds();
    let blocker = |id: i64| {
        db.jobs()
            .oneoff_blocker(&job(&db, id))
            .unwrap()
            .map(|j| j.id)
    };
    let first = create(&db, "reencrypt", "a", "counting", None, 1).unwrap();
    let second = create(&db, "backfill-metadata", "b", "counting", None, 2).unwrap();
    let third = create(&db, "backfill-metadata", "c", "counting", None, 3).unwrap();
    let delete = create(&db, KIND, "b", PHASE, Some("{}"), 4).unwrap();
    // Nothing runs yet: the oldest waits for nothing, the next ones wait for the one before.
    assert_eq!(blocker(first), None, "the oldest job is next in line");
    assert_eq!(blocker(second), Some(first));
    assert_eq!(
        blocker(third),
        Some(first),
        "the oldest queued job comes first"
    );
    assert_eq!(blocker(delete), None, "a browser job runs in its own lane");
    // The first runs: it blocks both others.
    assert_eq!(claim(&db, "w", now).map(|j| j.id), Some(first));
    assert_eq!(blocker(second), Some(first));
    assert_eq!(blocker(third), Some(first));
    // The running job itself waits for nothing.
    assert_eq!(blocker(first), None);
}

#[test]
fn gate_arm_keys_are_kind_and_phase_aware() {
    let db = db();
    // Pre-flip migrate: bucket AND transient are gated.
    let params = r#"{"target_backend":"hz","delete_source":false,
        "transient_key":"__dgmigrate_m_0","from_backend":"local"}"#;
    let m = create(&db, "migrate", "m", "copy", Some(params), 1).unwrap();
    assert_eq!(arm_keys(&db), vec!["__dgmigrate_m_0", "m"]);
    claim(&db, "w", current_unix_seconds()).unwrap();
    // FLIP phase MUST stay gated: a crash can persist phase="flip" BEFORE the
    // flip runs (bucket still routed to source), so a resume must gate the
    // bucket or client writes land on the abandoned backend and are lost.
    db.jobs()
        .oneoff_update_progress(m, "flip", &RunCounters::default(), None)
        .unwrap();
    assert_eq!(
        arm_keys(&db),
        vec!["__dgmigrate_m_0", "m"],
        "flip phase must keep the bucket gated"
    );
    // Post-flip (cleanup): the flipped bucket is live — gate NOTHING.
    db.jobs()
        .oneoff_update_progress(m, "cleanup", &RunCounters::default(), None)
        .unwrap();
    assert!(arm_keys(&db).is_empty());
}

#[test]
fn second_active_job_for_same_bucket_conflicts() {
    let db = db();
    create(&db, "reencrypt", "b", "counting", None, 1).unwrap();
    assert!(
        create(&db, "reencrypt", "b", "counting", None, 2).is_none(),
        "active job must block a second one"
    );
    // A terminal job frees the slot.
    let job = holder(&db, "b").unwrap();
    db.jobs()
        .oneoff_finish(job.id, RunStatus::Completed, None)
        .unwrap();
    assert!(create(&db, "reencrypt", "b", "counting", None, 3).is_some());
}

#[test]
fn claim_marks_running_and_takes_lease() {
    let db = db();
    let id = create(&db, "reencrypt", "b", "counting", None, 1).unwrap();
    let job = claim(&db, "worker-1", 10).unwrap();
    assert_eq!(job.id, id);
    assert_eq!(job.status, RunStatus::Running);
    assert_eq!(job.started_at, Some(10));
    assert_eq!(lease_cols(&db, id), (Some("worker-1".into()), Some(70)));
    // Nothing left to claim.
    assert!(claim(&db, "worker-2", 11).is_none());
}

/// A peer already holds an unexpired lease on a row that still reads
/// `queued` (it took the lease, it did not flip the status yet): the claim
/// loses and changes nothing.
#[test]
fn claim_when_row_already_leased_loses_and_changes_nothing() {
    let db = db();
    let id = create(&db, "reencrypt", "b", "counting", None, 1).unwrap();
    db.conn
        .execute(
            "UPDATE job_runs SET lease_owner = 'peer-a', lease_expires_at = 9999 WHERE id = ?",
            params![id],
        )
        .unwrap();
    assert!(
        claim(&db, "inst-b", 100).is_none(),
        "claim must lose to the live peer lease"
    );
    assert_eq!(job(&db, id).status, RunStatus::Queued);
    assert_eq!(lease_cols(&db, id), (Some("peer-a".into()), Some(9999)));
}

#[test]
fn two_real_threads_claim_same_row_exactly_one_wins() {
    // Two OS threads, two connections to ONE on-disk DB, race to claim the
    // same queued row: exactly one winner, one clean loser.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("jobs-race.db");
    let setup = JobsDb::open_or_create(&path, "testpass").unwrap();
    let id = create(&setup, "reencrypt", "b", "counting", None, 1).unwrap();
    drop(setup);

    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let handles: Vec<_> = ["inst-a", "inst-b"]
        .into_iter()
        .map(|inst| {
            let p = path.clone();
            let b = barrier.clone();
            std::thread::spawn(move || {
                let db = JobsDb::open_or_create(&p, "testpass").unwrap();
                b.wait();
                db.jobs().oneoff_claim_next(None, inst, 100, 60).unwrap()
            })
        })
        .collect();
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert_eq!(
        results.iter().filter(|r| r.is_some()).count(),
        1,
        "exactly one thread may claim the row"
    );
    let verify = JobsDb::open_or_create(&path, "testpass").unwrap();
    assert_eq!(job(&verify, id).status, RunStatus::Running);
    let (leader, _) = lease_cols(&verify, id);
    assert!(
        leader.as_deref() == Some("inst-a") || leader.as_deref() == Some("inst-b"),
        "lease held by exactly one racer: {leader:?}"
    );
}

#[test]
fn reclaim_after_lease_expiry_succeeds_for_another_instance() {
    let db = db();
    let id = create(&db, "reencrypt", "b", "counting", None, 1).unwrap();
    claim(&db, "inst-a", 100).unwrap();
    assert_eq!(lease_cols(&db, id).1, Some(160));
    // The claim takes only queued rows: not this running one.
    assert!(claim(&db, "inst-b", 160).is_none());
    // A lapsed lease is never renewed (`>=` renew / `<` steal).
    assert!(!db.jobs().oneoff_heartbeat(id, "inst-a", 161, 60).unwrap());
    // The real clock is past 160: the row is queued again, then claimable.
    assert_eq!(db.jobs().oneoff_requeue_abandoned().unwrap(), 1);
    let reclaimed = claim(&db, "inst-b", 200).unwrap();
    assert_eq!(reclaimed.id, id);
    assert_eq!(reclaimed.status, RunStatus::Running);
    assert_eq!(lease_cols(&db, id), (Some("inst-b".into()), Some(260)));
}

#[test]
fn progress_and_cursor_round_trip() {
    let db = db();
    let id = create(&db, "reencrypt", "b", "counting", None, 1).unwrap();
    claim(&db, "w", 2).unwrap();
    db.jobs()
        .oneoff_update_progress(
            id,
            "objects",
            &progress(Some(100), 40, 10, 1, 12_345),
            Some("tok"),
        )
        .unwrap();
    let job = holder(&db, "b").unwrap();
    assert_eq!(job.phase, "objects");
    assert_eq!(job.counters.total, Some(100));
    assert_eq!(job.counters.processed, 40);
    assert_eq!(job.counters.skipped, 10);
    assert_eq!(job.counters.failed, 1);
    assert_eq!(job.counters.bytes, 12_345);
    assert_eq!(job.cursor.as_deref(), Some("tok"));
    // A move's deleted sources and items in place are kept too.
    let moved = RunCounters {
        deleted: 7,
        in_place: 2,
        ..progress(Some(100), 40, 10, 1, 12_345)
    };
    db.jobs()
        .oneoff_update_progress(id, "objects", &moved, Some("tok"))
        .unwrap();
    let job = holder(&db, "b").unwrap();
    assert_eq!((job.counters.deleted, job.counters.in_place), (7, 2));
    // The durable twin writes the same row.
    db.jobs()
        .oneoff_update_progress_durable(id, "verify", &progress(Some(100), 50, 10, 1, 1), None)
        .unwrap();
    let job = holder(&db, "b").unwrap();
    assert_eq!(
        (job.phase.as_str(), job.counters.processed, job.cursor),
        ("verify", 50, None)
    );
}

#[test]
fn cancel_queued_is_immediate_running_is_deferred() {
    let db = db();
    let q = create(&db, "reencrypt", "a", "counting", None, 1).unwrap();
    assert_eq!(
        db.jobs().oneoff_request_cancel(q).unwrap(),
        CancelOutcome::CancelledImmediately
    );
    assert!(job(&db, q).finished_at.is_some());
    let r = create(&db, "reencrypt", "b", "counting", None, 2).unwrap();
    claim(&db, "w", 3).unwrap();
    assert_eq!(
        db.jobs().oneoff_request_cancel(r).unwrap(),
        CancelOutcome::CancelRequested
    );
    assert!(db.jobs().run_cancel_requested(r).unwrap());
    assert_eq!(
        db.jobs().oneoff_request_cancel(r).unwrap(),
        CancelOutcome::NotActive
    );
    // Worker settles it.
    db.jobs()
        .oneoff_finish(r, RunStatus::Cancelled, None)
        .unwrap();
    assert!(holder(&db, "b").is_none());
}

#[test]
fn requeue_abandoned_respects_live_leases_and_preserves_cursor() {
    let db = db();
    let id = create(&db, "reencrypt", "b", "counting", None, 1).unwrap();
    let wall = current_unix_seconds();
    claim(&db, "w", wall).unwrap();
    db.jobs()
        .oneoff_update_progress(
            id,
            "objects",
            &progress(Some(50), 20, 5, 0, 999),
            Some("page-3"),
        )
        .unwrap();
    // A LIVE lease is never resurrected.
    assert_eq!(db.jobs().oneoff_requeue_abandoned().unwrap(), 0);
    // Lapse the lease (renew with a tiny ttl in the past), then the row
    // re-queues with phase + cursor preserved.
    assert!(db.jobs().oneoff_heartbeat(id, "w", 5, 1).unwrap());
    assert_eq!(db.jobs().oneoff_requeue_abandoned().unwrap(), 1);
    let job = holder(&db, "b").unwrap();
    assert_eq!(job.status, RunStatus::Queued);
    assert_eq!(job.phase, "objects");
    assert_eq!(job.cursor.as_deref(), Some("page-3"));
    assert_eq!(job.counters.processed, 20);
    // Claimable again, keeping the original started_at.
    let claimed = claim(&db, "w2", current_unix_seconds()).unwrap();
    assert_eq!(claimed.id, id);
    assert_eq!(claimed.started_at, Some(wall));
}

#[test]
fn release_for_resume_requeues_our_running_job_with_its_cursor() {
    let db = db();
    let id = create(&db, "reencrypt", "b", "counting", None, 1).unwrap();
    claim(&db, "w", current_unix_seconds()).unwrap();
    db.jobs()
        .oneoff_update_progress(
            id,
            "objects",
            &progress(Some(50), 20, 5, 0, 999),
            Some("page-3"),
        )
        .unwrap();
    // Another instance's release must not touch our row.
    assert!(!db.jobs().oneoff_release_for_resume(id, "other").unwrap());
    assert!(db.jobs().oneoff_release_for_resume(id, "w").unwrap());
    let job = holder(&db, "b").unwrap();
    assert_eq!(job.status, RunStatus::Queued);
    assert_eq!(job.phase, "objects");
    assert_eq!(job.cursor.as_deref(), Some("page-3"));
    // Claimable at once: no wait for the lease to lapse.
    assert_eq!(claim(&db, "w2", current_unix_seconds()).unwrap().id, id);
}

#[test]
fn release_for_resume_keeps_a_cancel_and_ignores_terminal_rows() {
    let db = db();
    let id = create(&db, "reencrypt", "b", "counting", None, 1).unwrap();
    claim(&db, "w", current_unix_seconds()).unwrap();
    db.jobs().oneoff_request_cancel(id).unwrap();
    assert!(db.jobs().oneoff_release_for_resume(id, "w").unwrap());
    // The operator's cancel outranks resume: the scan settles it.
    assert_eq!(db.jobs().oneoff_requeue_abandoned().unwrap(), 0);
    assert_eq!(job(&db, id).status, RunStatus::Cancelled);
    // Terminal rows are immutable.
    assert!(!db.jobs().oneoff_release_for_resume(id, "w").unwrap());
}

#[test]
fn requeue_abandoned_settles_lapsed_cancelling_as_cancelled() {
    let db = db();
    let id = create(&db, "reencrypt", "b", "counting", None, 1).unwrap();
    claim(&db, "w", 2).unwrap();
    // Operator cancels, then the runner dies (lease 62 << wall clock).
    assert_eq!(
        db.jobs().oneoff_request_cancel(id).unwrap(),
        CancelOutcome::CancelRequested
    );
    // Requeue must NOT resurrect the cancelled job as 'queued'.
    assert_eq!(db.jobs().oneoff_requeue_abandoned().unwrap(), 0);
    let j = job(&db, id);
    assert_eq!(j.status, RunStatus::Cancelled);
    assert!(j.finished_at.is_some(), "settled rows stamp finished_at");
    // Terminal: not claimable, no longer arms the write gate.
    assert!(claim(&db, "w2", current_unix_seconds()).is_none());
    assert!(holder(&db, "b").is_none());
}

/// A migrate's cancel must run its pre-flip unwind, so an abandoned
/// `cancelling` migrate is not settled by the scan: the next claim takes
/// it, with its status kept, and the worker runs the cancel.
#[test]
fn an_abandoned_cancelling_migrate_is_claimed_to_run_its_cancel() {
    let db = db();
    let id = create(&db, "migrate", "b", "copy", None, 1).unwrap();
    claim(&db, "w", current_unix_seconds()).unwrap();
    db.jobs().oneoff_request_cancel(id).unwrap();
    assert!(db.jobs().oneoff_release_for_resume(id, "w").unwrap());
    assert_eq!(db.jobs().oneoff_requeue_abandoned().unwrap(), 0);
    assert_eq!(job(&db, id).status, RunStatus::Cancelling);
    let claimed = claim(&db, "w2", current_unix_seconds()).expect("the cancel is resumable");
    assert_eq!((claimed.id, claimed.status), (id, RunStatus::Cancelling));
    // A live lease is never taken.
    assert!(claim(&db, "w3", current_unix_seconds()).is_none());
}

/// A migrate that waits for its backend (deferred: `queued` again, its
/// phase and cursor kept) cancelled at once: no worker ran its unwind, so
/// the staging route and its copies stayed. It must go through
/// `cancelling`, which the claim takes.
#[test]
fn a_cancel_of_a_migrate_that_ran_waits_for_its_unwind() {
    let db = db();
    let now = current_unix_seconds();
    let id = create(&db, "migrate", "b", "stage", None, now).unwrap();
    claim(&db, "w", now).unwrap();
    db.jobs()
        .oneoff_update_progress(id, "copy", &progress(Some(10), 5, 0, 0, 0), Some("k5"))
        .unwrap();
    assert!(db
        .jobs()
        .oneoff_defer(id, "w", now - 1, "backend gated")
        .unwrap());
    assert_eq!(job(&db, id).status, RunStatus::Queued);
    assert_eq!(
        db.jobs().oneoff_request_cancel(id).unwrap(),
        CancelOutcome::CancelRequested
    );
    let claimed = claim(&db, "w2", now).expect("the worker claims the cancel");
    assert_eq!(
        (claimed.id, claimed.status, claimed.phase.as_str()),
        (id, RunStatus::Cancelling, "copy")
    );
}

/// A job that never ran, and a deferred job of a kind with nothing to
/// unwind, still cancel at once.
#[test]
fn a_cancel_of_a_job_with_nothing_to_unwind_settles_at_once() {
    let db = db();
    let now = current_unix_seconds();
    let fresh = create(&db, "migrate", "a", "stage", None, now).unwrap();
    assert_eq!(
        db.jobs().oneoff_request_cancel(fresh).unwrap(),
        CancelOutcome::CancelledImmediately
    );
    let reencrypt = create(&db, "reencrypt", "b", "counting", None, now).unwrap();
    claim(&db, "w", now).unwrap();
    assert!(db
        .jobs()
        .oneoff_defer(reencrypt, "w", now + 300, "gated")
        .unwrap());
    assert_eq!(
        db.jobs().oneoff_request_cancel(reencrypt).unwrap(),
        CancelOutcome::CancelledImmediately
    );
    assert_eq!(job(&db, reencrypt).status, RunStatus::Cancelled);
}

/// A delayed one-off (#216) is queued, shows its `not_before`, is not
/// claimed before it, comes due at it, and cancels at once while it waits.
#[test]
fn a_delayed_oneoff_waits_for_its_not_before() {
    let db = db();
    let now = 1_000;
    let id = db
        .jobs()
        .oneoff_create_browser(
            "delete",
            "b",
            "deleting",
            None,
            "dana",
            StartedVia::Api,
            now,
            Some(now + 10),
        )
        .unwrap()
        .unwrap();
    let row = job(&db, id);
    assert_eq!(row.status, RunStatus::Queued);
    assert_eq!(row.not_before(), Some(now + 10));
    assert!(claim(&db, "w", now).is_none());
    assert!(claim(&db, "w", now + 10).is_none(), "not before not_before");
    assert_eq!(db.jobs().oneoff_next_due_at(now).unwrap(), Some(now + 10));
    assert_eq!(db.jobs().oneoff_requeue_abandoned().unwrap(), 0);
    let claimed = claim(&db, "w", now + 11).expect("due after not_before");
    assert_eq!((claimed.id, claimed.status), (id, RunStatus::Running));
    assert_eq!(
        claimed.not_before(),
        None,
        "a running job waits for nothing"
    );

    let undo = db
        .jobs()
        .oneoff_create_browser(
            "delete",
            "b",
            "deleting",
            None,
            "dana",
            StartedVia::Api,
            now,
            Some(now + 10),
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        db.jobs().oneoff_request_cancel(undo).unwrap(),
        CancelOutcome::CancelledImmediately
    );
    assert_eq!(job(&db, undo).status, RunStatus::Cancelled);
    assert!(
        claim(&db, "w", now + 60).is_none(),
        "a cancelled job never runs"
    );
}

/// An Undo is a cancel that stops an irreversible delete, so its commit
/// is durable (FULL), not only WAL-ordered (#216).
#[test]
fn a_cancel_is_one_durable_commit() {
    use std::sync::atomic::Ordering::Relaxed;
    let db = db();
    let id = db
        .jobs()
        .oneoff_create_browser(
            "delete",
            "b",
            "deleting",
            None,
            "dana",
            StartedVia::Api,
            1,
            Some(11),
        )
        .unwrap()
        .unwrap();
    let before = db.durable_runs.load(Relaxed);
    assert_eq!(
        db.jobs().oneoff_request_cancel(id).unwrap(),
        CancelOutcome::CancelledImmediately
    );
    assert_eq!(db.durable_runs.load(Relaxed) - before, 1, "one FULL commit");
    assert_eq!(job(&db, id).status, RunStatus::Cancelled);
}

#[test]
fn finish_is_terminal_and_immutable() {
    let db = db();
    let id = create(&db, "migrate", "b", "stage", None, 1).unwrap();
    claim(&db, "w", 2).unwrap();
    // Pre-settle with a note (migrate's cleanup-incomplete path) …
    db.jobs()
        .oneoff_finish(id, RunStatus::Completed, Some("source cleanup incomplete"))
        .unwrap();
    // … the worker's generic settle afterwards must be a NO-OP.
    db.jobs()
        .oneoff_finish(id, RunStatus::Completed, None)
        .unwrap();
    let j = job(&db, id);
    assert_eq!(j.status, RunStatus::Completed);
    assert_eq!(
        j.note.as_deref(),
        Some("source cleanup incomplete"),
        "the operator note must survive the double-settle"
    );
    assert_eq!(lease_cols(&db, id), (None, None));
    // A terminal row can't be flipped to another terminal state.
    db.jobs()
        .oneoff_finish(id, RunStatus::Failed, Some("nope"))
        .unwrap();
    assert_eq!(job(&db, id).status, RunStatus::Completed);
}

#[test]
fn oneoff_failures_ring_is_bounded() {
    let db = db();
    let id = create(&db, "reencrypt", "b", "counting", None, 1).unwrap();
    for i in 0..10 {
        db.jobs()
            .oneoff_record_failure(id, &format!("k{i}"), None, "boom", 3)
            .unwrap();
    }
    let rows = db.jobs().oneoff_failures(id, 50).unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].object_key, "k9"); // newest first
    assert!(rows
        .iter()
        .all(|f| f.run_id == Some(id) && f.kind == "reencrypt"));
}

#[test]
fn params_round_trip_and_active_transient_keys() {
    let db = db();
    let params = r#"{"target_backend":"hz","delete_source":false,"transient_key":"__dgmigrate_b_1","from_backend":"local"}"#;
    let id = create(&db, "migrate", "b", "stage", Some(params), 1).unwrap();
    let j = job(&db, id);
    assert_eq!(j.kind, "migrate");
    assert_eq!(j.phase, "stage");
    assert_eq!(j.params.as_deref(), Some(params));
    assert_eq!(
        db.jobs().oneoff_active_transient_keys().unwrap(),
        vec!["__dgmigrate_b_1"]
    );
    // Terminal job no longer counts; malformed params tolerated.
    db.jobs()
        .oneoff_finish(id, RunStatus::Completed, None)
        .unwrap();
    create(&db, "migrate", "c", "stage", Some("not-json"), 2).unwrap();
    assert!(db.jobs().oneoff_active_transient_keys().unwrap().is_empty());
}

#[test]
fn list_jobs_newest_first() {
    let db = db();
    create(&db, "reencrypt", "a", "counting", None, 1).unwrap();
    let b = create(&db, "reencrypt", "b", "counting", None, 2).unwrap();
    // A rule run is not a one-off.
    db.jobs().rule_ensure(R, "r", 0).unwrap();
    db.jobs().rule_run_begin(R, "r", 3, "scheduler").unwrap();
    let jobs = db.jobs().oneoff_list(10).unwrap();
    assert_eq!(jobs.len(), 2);
    assert_eq!(jobs[0].id, b);
    assert_eq!(db.jobs().oneoff_count().unwrap(), 2);
}

/// The worker runs the OLDEST queued job first, so with more jobs than the
/// listing limit the running one fell off a newest-N list (and its Cancel
/// control with it). Active jobs are always listed.
#[test]
fn list_jobs_always_includes_the_active_ones() {
    let db = db();
    for i in 0..60 {
        create(&db, "reencrypt", &format!("b{i:02}"), "counting", None, 1).unwrap();
    }
    let running = claim(&db, "w", current_unix_seconds()).unwrap();
    let rows = db.jobs().oneoff_list(50).unwrap();
    assert!(
        rows.iter().any(|j| j.id == running.id),
        "the running job is not listed"
    );
    assert!(rows.windows(2).all(|w| w[0].id > w[1].id), "newest first");
}

#[test]
fn runs_page_filters_one_offs_by_kind_and_bucket() {
    let db = db();
    let del = create(&db, "delete", "a", "counting", None, 10).unwrap();
    let re = create(&db, "reencrypt", "b", "counting", None, 20).unwrap();
    db.jobs().rule_ensure(R, "r", 0).unwrap();
    let rule_run = db.jobs().rule_run_begin(R, "r", 30, "scheduler").unwrap();
    let ids = |select: Vec<RunSelector>, before: Option<(i64, i64)>| {
        db.jobs()
            .runs_page(&RunPageFilter {
                select,
                hide_noop: true,
                before,
                limit: 10,
                ..Default::default()
            })
            .unwrap()
            .iter()
            .map(|j| j.id)
            .collect::<Vec<_>>()
    };
    let oneoffs =
        |kinds: Option<Vec<String>>, bucket: Option<String>| RunSelector::OneOffs { kinds, bucket };
    assert_eq!(
        ids(vec![oneoffs(None, None)], None),
        vec![re, del],
        "a one-off is never a no-op"
    );
    assert_eq!(
        ids(vec![oneoffs(Some(vec!["delete".into()]), None)], None),
        vec![del]
    );
    assert_eq!(ids(vec![oneoffs(None, Some("b".into()))], None), vec![re]);
    assert_eq!(ids(vec![oneoffs(None, None)], Some((20, re))), vec![del]);
    // ONE query over rules and one-offs, in one order.
    let both = vec![
        RunSelector::Rules {
            kind: R,
            names: vec!["r".into()],
        },
        oneoffs(None, None),
    ];
    assert_eq!(ids(both, None), vec![rule_run, re, del]);
    assert!(ids(Vec::new(), None).is_empty(), "no selector, no runs");
}

#[test]
fn retention_drops_one_offs_long_finished() {
    let db = db();
    let old = create(&db, "delete", "a", "counting", None, 1).unwrap();
    db.jobs()
        .oneoff_finish(old, RunStatus::Completed, None)
        .unwrap();
    let active = create(&db, "delete", "a", "counting", None, 2).unwrap();
    let finished_at = job(&db, old).finished_at.unwrap();
    assert_eq!(
        db.jobs().oneoff_prune_finished(finished_at).unwrap(),
        0,
        "too young"
    );
    let later = finished_at + ONEOFF_RETENTION_SECS + 1;
    assert_eq!(db.jobs().oneoff_prune_finished(later).unwrap(), 1);
    assert!(db.jobs().run(old).unwrap().is_none());
    assert!(db.jobs().run(active).unwrap().is_some(), "active jobs stay");
}

#[test]
fn only_a_finished_job_is_deleted_with_its_failures() {
    let db = db();
    let id = create(&db, "delete", "a", "counting", None, 1).unwrap();
    assert!(!db.jobs().oneoff_delete_finished(id).unwrap(), "queued");
    db.jobs()
        .oneoff_record_failure(id, "k", None, "boom", 10)
        .unwrap();
    db.jobs()
        .oneoff_finish(id, RunStatus::Completed, None)
        .unwrap();
    assert!(db.jobs().oneoff_delete_finished(id).unwrap());
    assert!(db.jobs().run(id).unwrap().is_none());
    assert!(db.jobs().oneoff_failures(id, 10).unwrap().is_empty());
    assert!(!db.jobs().oneoff_delete_finished(id).unwrap(), "gone");
}

// ────────────────────── the transition rule, in SQL ──────────────────────

/// What a test drives on one stored one-off.
#[derive(Debug, Clone, Copy)]
enum Op {
    Claim,
    Cancel,
    Settle(RunStatus),
    HandBack,
    Abandoned,
}

impl Op {
    fn event(self) -> RunEvent {
        match self {
            Op::Claim => RunEvent::Claim,
            Op::Cancel => RunEvent::Cancel,
            Op::Settle(s) => RunEvent::Settle(s),
            Op::HandBack => RunEvent::HandBack,
            Op::Abandoned => RunEvent::Abandoned,
        }
    }
}

fn op() -> impl proptest::strategy::Strategy<Value = Op> {
    use proptest::prelude::*;
    prop_oneof![
        Just(Op::Claim),
        Just(Op::Cancel),
        prop::sample::select(RunStatus::ALL.to_vec()).prop_map(Op::Settle),
        Just(Op::HandBack),
        Just(Op::Abandoned),
    ]
}

/// Drive `op` through the store; the status the row has after it.
fn drive(db: &JobsDb, id: i64, op: Op) -> RunStatus {
    let jobs = db.jobs();
    let now = current_unix_seconds();
    match op {
        Op::Claim => {
            jobs.oneoff_claim_next(None, "w", now, 3_600).unwrap();
        }
        Op::Cancel => {
            jobs.oneoff_request_cancel(id).unwrap();
        }
        Op::Settle(s) => jobs.oneoff_finish(id, s, None).unwrap(),
        Op::HandBack => {
            jobs.oneoff_release_for_resume(id, "w").unwrap();
        }
        Op::Abandoned => {
            db.conn
                .execute(
                    "UPDATE job_runs SET lease_expires_at = 0 WHERE id = ?",
                    params![id],
                )
                .unwrap();
            jobs.oneoff_requeue_abandoned().unwrap();
        }
    }
    job(db, id).status
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(48))]
    /// Model: the store's status after any sequence of operations is what
    /// `transition` says; an ended row has `finished_at` and arms no gate.
    #[test]
    fn the_store_follows_the_transition_rule(
        ops in proptest::collection::vec(op(), 0..24),
    ) {
        let db = db();
        let id = create(&db, "reencrypt", "b", "counting", None, 1).unwrap();
        let mut model = RunStatus::Queued;
        for op in ops {
            let stored = drive(&db, id, op);
            model = transition(model, op.event()).unwrap_or(model);
            proptest::prop_assert_eq!(stored, model, "{:?}", op);
            let j = job(&db, id);
            proptest::prop_assert_eq!(j.finished_at.is_some(), model.is_terminal());
            let armed = db.jobs().oneoff_gate_arms().unwrap().iter().any(|a| a.job_id == id);
            proptest::prop_assert_eq!(armed, model.is_active());
        }
    }
}

/// A repeated start finds its job through an index on the request id, not
/// by reading the params of every one-off of the bucket under the jobs-DB
/// lock (#216).
#[test]
fn the_request_id_look_up_uses_its_index() {
    let db = db();
    let sql = format!("EXPLAIN QUERY PLAN {}", super::oneoffs::by_request_sql());
    let mut stmt = db.conn.prepare(&sql).unwrap();
    let plan: Vec<String> = stmt
        .query_map(rusqlite::params!["delete", "b", "o", "r"], |r| {
            r.get::<_, String>(3)
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(
        plan.iter().any(|l| l.contains("idx_job_runs_request")),
        "{plan:#?}"
    );
    // A malformed params row is not indexed: no write, look-up or rebuild fails on it.
    create(&db, "delete", "b", "delete", Some("{not json"), 1).unwrap();
    let ok = Some(r#"{"request_id":"r","owner_session":"o"}"#);
    let id = create(&db, "delete", "b", "delete", ok, 2).unwrap();
    db.conn
        .execute_batch("DROP INDEX idx_job_runs_request")
        .unwrap();
    db.conn
        .execute_batch(super::super::jobs_db::SCHEMA_JOBS_ONLY)
        .unwrap();
    let found = db
        .jobs()
        .oneoff_by_request("delete", "b", "o", "r")
        .unwrap();
    assert_eq!(found.map(|j| j.id), Some(id));
}

/// #219: a stop sent for an ended run never reaches the run after it.
#[test]
fn a_kill_stops_only_the_run_it_names() {
    let db = db();
    let jobs = db.jobs();
    jobs.rule_ensure(R, "r", 0).unwrap();
    let old = jobs.rule_run_begin(R, "r", 10, "scheduler").unwrap();
    jobs.rule_run_finish(old, RunStatus::Completed, 20, RunCounters::default(), 30)
        .unwrap();
    let new = jobs.rule_run_begin(R, "r", 40, "scheduler").unwrap();
    assert!(!jobs.rule_run_request_kill(R, "r", old).unwrap());
    assert!(!jobs.rule_run_request_kill(R, "other", new).unwrap());
    assert!(!jobs.rule_run_request_kill(L, "r", new).unwrap());
    assert_eq!(jobs.run(new).unwrap().unwrap().status, RunStatus::Running);
    assert!(jobs.rule_run_request_kill(R, "r", new).unwrap());
}

/// #219: the runs of a rule page back to the first one.
#[test]
fn the_runs_of_a_rule_page_by_id() {
    let db = db();
    let jobs = db.jobs();
    jobs.rule_ensure(R, "r", 0).unwrap();
    let ids: Vec<i64> = (0..5)
        .map(|i| jobs.rule_run_begin(R, "r", i, "scheduler").unwrap())
        .collect();
    let page = |before| -> Vec<i64> {
        let runs = jobs.rule_runs_before(R, "r", before, 2).unwrap();
        runs.iter().map(|r| r.id).collect()
    };
    assert_eq!(page(None), [ids[4], ids[3]]);
    assert_eq!(page(Some(ids[3])), [ids[2], ids[1]]);
    assert_eq!(page(Some(ids[1])), [ids[0]]);
    assert!(page(Some(ids[0])).is_empty());
}

/// A key that a job fails again (its page runs again after a transient stop) keeps ONE failure
/// row, the newest; an adoption sample of the same key and a key-less failure are not folded
/// into it.
#[test]
fn a_job_keeps_one_failure_row_per_key() {
    let db = db();
    let jobs = db.jobs();
    let id = create(&db, "reencrypt", "b", "objects", None, 1).unwrap();
    let adopted = crate::maintenance::conversion::ADOPTED_AFTER_CUTOFF;
    jobs.oneoff_record_adoption(id, "k", adopted).unwrap();
    for error in ["first", "second"] {
        jobs.oneoff_record_failure(id, "k", None, error, 10)
            .unwrap();
        jobs.oneoff_record_failure(id, "", None, "list failed", 10)
            .unwrap();
    }
    let rows: Vec<_> = jobs
        .oneoff_failures(id, 10)
        .unwrap()
        .into_iter()
        .map(|f| (f.object_key, f.error))
        .collect();
    let want = |k: &str, e: &str| (k.to_string(), e.to_string());
    assert_eq!(
        rows,
        [
            want("", "list failed"),
            want("k", "second"),
            want("k", adopted)
        ],
        "{rows:?}"
    );
}

/// #219: the total is the number of recorded rows. A delete records a row per
/// changed object, a re-encrypt only counts them.
#[test]
fn the_failure_total_is_the_number_of_recorded_rows() {
    let db = db();
    let jobs = db.jobs();
    let check = |id: i64, want: i64| {
        assert_eq!(jobs.run(id).unwrap().unwrap().failure_rows(), want);
        assert_eq!(jobs.oneoff_failures(id, 1_000).unwrap().len() as i64, want);
    };
    let delete = create(&db, "delete", "b", "objects", None, 1).unwrap();
    for key in ["a", "b"] {
        jobs.oneoff_count_changed(delete).unwrap();
        jobs.oneoff_record_failure(delete, key, None, "changed", 10)
            .unwrap();
    }
    check(delete, 2);
    let adopted = crate::maintenance::conversion::ADOPTED_AFTER_CUTOFF;
    let reencrypt = create(&db, "reencrypt", "b", "objects", None, 1).unwrap();
    jobs.oneoff_count_changed(reencrypt).unwrap();
    for _ in 0..ADOPTED_SAMPLES + 5 {
        jobs.oneoff_record_adoption(reencrypt, "k", adopted)
            .unwrap();
    }
    check(reencrypt, ADOPTED_SAMPLES);
}

#[test]
fn a_browser_job_keeps_where_it_started() {
    let db = db();
    let id = db
        .jobs()
        .oneoff_create_browser(
            "copy",
            "b",
            "copying",
            None,
            "dana",
            StartedVia::FileBrowser,
            1,
            None,
        )
        .unwrap()
        .unwrap();
    let j = job(&db, id);
    assert_eq!(
        (j.via, j.not_before()),
        (Some(StartedVia::FileBrowser), None)
    );
    let rule = {
        db.jobs().rule_ensure(R, "r", 0).unwrap();
        db.jobs().rule_run_begin(R, "r", 1, "scheduler").unwrap()
    };
    assert!(
        db.jobs().oneoff(rule).unwrap().is_none(),
        "a rule run is no one-off"
    );
    assert!(db.jobs().oneoff(id).unwrap().is_some());
}

/// A browser job made inside a session keeps that session's name; one made outside a session names its origin.
#[tokio::test]
async fn a_browser_job_shows_the_session_that_started_it() {
    let db = db();
    let make = |origin: &str| {
        let id = db
            .jobs()
            .oneoff_create_browser(
                "delete",
                "b",
                "deleting",
                None,
                origin,
                StartedVia::FileBrowser,
                1,
                None,
            )
            .unwrap()
            .unwrap();
        job(&db, id)
    };
    let starter = crate::audit::Starter {
        user: "ux-admin".into(),
        ip: "127.0.0.1".into(),
    };
    let row = crate::audit::with_actor(starter, async { make("admin") }).await;
    assert_eq!(row.starter_name(), "ux-admin");
    assert_eq!(make("admin").starter_name(), "admin");
}
