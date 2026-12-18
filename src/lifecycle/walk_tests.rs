// SPDX-License-Identifier: BUSL-1.1

//! The walk of a lifecycle run: page order, cursor, resume, a refused
//! cursor, per-object failures and the retain-newest collect.

use std::sync::Arc;

use crate::background::LeaseAlive;
use crate::config::Config;
use crate::config_db::job_store::{RuleKind, RunStatus};
use crate::config_db::JobsDb;
use crate::config_sections::{
    BucketPrefix, LifecycleAction, LifecycleRetainNewestAction, LifecycleRule,
    LifecycleTransitionAction,
};
use crate::deltaglider::{DeltaGliderEngine, DynEngine};
use crate::jobs::Control;
use crate::storage::{DynStorageBackend, FilesystemBackend};
use tokio::sync::Mutex;

async fn fs_engine(dir: &std::path::Path) -> Arc<DynEngine> {
    let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(
        FilesystemBackend::new(crate::storage::marked_root(dir))
            .await
            .unwrap(),
    );
    let engine = DeltaGliderEngine::new_with_backend(Arc::new(backend), &Config::default(), None);
    engine.create_bucket("b").await.ok();
    Arc::new(engine)
}

fn rule(name: &str) -> LifecycleRule {
    LifecycleRule {
        name: name.to_string(),
        enabled: true,
        bucket: "b".to_string(),
        prefix: String::new(),
        action: Default::default(),
        expire_after: Some("1ms".to_string()),
        include_globs: vec![],
        exclude_globs: vec![],
        // Two objects per page: five objects are three pages.
        batch_size: 2,
    }
}

const KEYS: [&str; 5] = ["x/1.bin", "x/2.bin", "x/3.bin", "x/4.bin", "x/5.bin"];

/// Store `keys` a few milliseconds apart (retain-newest ranks by age).
async fn store(engine: &DynEngine, keys: &[&str]) {
    for key in keys {
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                key,
                b"payload",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
}

fn db() -> Arc<Mutex<JobsDb>> {
    Arc::new(Mutex::new(JobsDb::in_memory("t").unwrap()))
}

async fn ensure(db: &Arc<Mutex<JobsDb>>, rule: &LifecycleRule, cursor: Option<(&str, &str)>) {
    let db = db.lock().await;
    db.jobs()
        .rule_ensure(RuleKind::Lifecycle, &rule.name, 0)
        .unwrap();
    if let Some((cursor, scope)) = cursor {
        db.jobs()
            .rule_seed_cursor(RuleKind::Lifecycle, &rule.name, cursor, Some(scope))
            .unwrap();
    }
}

async fn run(
    db: &Arc<Mutex<JobsDb>>,
    engine: &Arc<DynEngine>,
    rule: &LifecycleRule,
) -> super::LifecycleRunOutcome {
    super::run_rule(db.clone(), engine, rule, 10, "test", 3600, None, None)
        .await
        .unwrap()
}

async fn cursor(db: &Arc<Mutex<JobsDb>>, rule: &str) -> Option<String> {
    db.lock()
        .await
        .jobs()
        .rule_state(RuleKind::Lifecycle, rule)
        .unwrap()
        .unwrap()
        .cursor
}

async fn failures(db: &Arc<Mutex<JobsDb>>, rule: &str) -> Vec<(String, String)> {
    let mut rows = db
        .lock()
        .await
        .jobs()
        .rule_failures(RuleKind::Lifecycle, rule, None, 100)
        .unwrap();
    rows.reverse();
    rows.into_iter().map(|f| (f.object_key, f.error)).collect()
}

async fn present(engine: &DynEngine, keys: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for key in keys {
        if engine.head("b", key).await.is_ok() {
            out.push(key.to_string());
        }
    }
    out
}

/// Every page of the scope, in key order; a complete pass clears the
/// cursor, so the next run starts at the top.
#[tokio::test]
async fn a_run_walks_every_page_and_clears_its_cursor() {
    let dir = tempfile::tempdir().unwrap();
    let engine = fs_engine(dir.path()).await;
    store(&engine, &KEYS).await;
    let (db, rule) = (db(), rule("all"));
    ensure(&db, &rule, None).await;
    let out = run(&db, &engine, &rule).await;
    assert_eq!(out.status, "completed", "{out:?}");
    assert_eq!(
        (out.objects_scanned, out.objects_deleted),
        (5, 5),
        "{out:?}"
    );
    assert!(present(&engine, &KEYS).await.is_empty());
    assert_eq!(cursor(&db, "all").await, None);
}

/// A run resumes after the saved cursor (a key): the keys up to it stay.
/// A cursor of another scope (a redefined rule) is dropped.
#[tokio::test]
async fn a_run_resumes_after_its_cursor_of_the_same_scope() {
    let dir = tempfile::tempdir().unwrap();
    let engine = fs_engine(dir.path()).await;
    store(&engine, &KEYS).await;
    let (db, resume) = (db(), rule("resume"));
    ensure(&db, &resume, Some(("x/2.bin", "b|"))).await;
    let out = run(&db, &engine, &resume).await;
    assert_eq!((out.status.as_str(), out.objects_scanned), ("completed", 3));
    assert_eq!(present(&engine, &KEYS).await, ["x/1.bin", "x/2.bin"]);

    let other = rule("redefined");
    ensure(&db, &other, Some(("x/2.bin", "b|old/"))).await;
    let out = run(&db, &engine, &other).await;
    assert_eq!(out.objects_scanned, 2, "from the top: {out:?}");
    assert!(present(&engine, &KEYS).await.is_empty());
}

/// Each object that fails is one failure row with its key, in key order
/// across pages; the run ends `failed` and keeps no cursor.
#[tokio::test]
async fn each_failed_object_is_recorded_in_key_order() {
    let dir = tempfile::tempdir().unwrap();
    let engine = fs_engine(dir.path()).await;
    store(&engine, &KEYS).await;
    let mut rule = rule("to-missing");
    rule.action = LifecycleAction::Transition(LifecycleTransitionAction {
        destination: BucketPrefix {
            bucket: "missing".into(),
            prefix: "cold/".into(),
        },
        delete_source_after_success: true,
    });
    let db = db();
    ensure(&db, &rule, None).await;
    let out = run(&db, &engine, &rule).await;
    assert_eq!(out.status, "failed", "{out:?}");
    assert_eq!((out.errors, out.write_failures), (5, 5), "{out:?}");
    let rows = failures(&db, "to-missing").await;
    let keys: Vec<&str> = rows.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(keys, KEYS);
    assert!(
        rows[0].1.contains("copy to missing/cold/x/1.bin failed"),
        "{rows:?}"
    );
    assert_eq!(present(&engine, &KEYS).await, KEYS, "no source deleted");
    assert_eq!(cursor(&db, "to-missing").await, None);
}

/// A listing that the engine refuses on the first page of a resumed run
/// drops the cursor and starts again at the top; refused there too (here:
/// an invalid prefix), it is one failure row and the run ends `failed`.
#[tokio::test]
async fn a_refused_listing_of_a_resumed_run_drops_the_cursor() {
    let dir = tempfile::tempdir().unwrap();
    let engine = fs_engine(dir.path()).await;
    let mut rule = rule("gone");
    rule.prefix = "x/../".into();
    let db = db();
    ensure(&db, &rule, Some(("x/2.bin", "b|x/../"))).await;
    let out = run(&db, &engine, &rule).await;
    assert_eq!((out.status.as_str(), out.errors), ("failed", 1), "{out:?}");
    let rows = failures(&db, "gone").await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].0, "");
    assert!(
        rows[0].1.starts_with("list lifecycle page 0 failed"),
        "{rows:?}"
    );
    assert_eq!(cursor(&db, "gone").await, None);
    // A preview answers the listing error.
    let err = super::preview_rule(None, &engine, &rule, 10, true)
        .await
        .unwrap_err();
    assert!(err.starts_with("list lifecycle page 0 failed"), "{err}");
}

fn retain(name: &str, count: u32) -> LifecycleRule {
    LifecycleRule {
        action: LifecycleAction::RetainNewest(LifecycleRetainNewestAction {
            count,
            qualify: Default::default(),
            protect_younger_than: None,
        }),
        expire_after: None,
        ..rule(name)
    }
}

/// retain-newest collects every page, then keeps the newest `count`.
#[tokio::test]
async fn retain_newest_collects_every_page_before_it_ranks() {
    let dir = tempfile::tempdir().unwrap();
    let engine = fs_engine(dir.path()).await;
    store(&engine, &KEYS).await;
    let (db, rule) = (db(), retain("keep2", 2));
    ensure(&db, &rule, None).await;
    let out = run(&db, &engine, &rule).await;
    assert_eq!(out.status, "completed", "{out:?}");
    assert_eq!(
        (out.objects_scanned, out.objects_deleted),
        (5, 3),
        "{out:?}"
    );
    assert_eq!(present(&engine, &KEYS).await, ["x/4.bin", "x/5.bin"]);
}

/// A collect that a lost lease or a busy write bucket stops deletes
/// nothing: a lost lease is `failed`, a busy bucket `deferred`.
#[tokio::test]
async fn a_stopped_retain_newest_collect_deletes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let engine = fs_engine(dir.path()).await;
    store(&engine, &KEYS).await;
    let (db, rule) = (db(), retain("stopped", 1));
    ensure(&db, &rule, None).await;
    let run_id = db
        .lock()
        .await
        .jobs()
        .rule_run_begin(RuleKind::Lifecycle, &rule.name, 0, "test")
        .unwrap();
    let mut control = Control::of_rule(
        db.clone(),
        run_id,
        RuleKind::Lifecycle,
        &rule.name,
        LeaseAlive::already_lost(),
        None,
    );
    control.watch(super::STOP_POLL).await;
    let progress = super::RunProgress::new(db.clone(), run_id);
    let ctx = super::RunContext {
        run_id,
        max_failures_retained: 10,
        control: &control,
        progress: &progress,
    };
    let out = super::run_or_preview(
        Some(db.clone()),
        None,
        &engine,
        &rule,
        10,
        true,
        Some(ctx),
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(out.status, "failed", "{out:?}");
    assert_eq!(out.failures[0].error, super::LEASE_LOST);
    assert_eq!(present(&engine, &KEYS).await, KEYS);

    let gate = Arc::new(crate::maintenance::gate::WriteGate::new());
    gate.set_busy("b");
    let out = super::run_rule(
        db.clone(),
        &engine,
        &rule,
        10,
        "test",
        3600,
        None,
        Some(gate),
    )
    .await
    .unwrap();
    assert_eq!(out.status, "deferred", "{out:?}");
    assert_eq!(present(&engine, &KEYS).await, KEYS);
    let state = db
        .lock()
        .await
        .jobs()
        .rule_state(RuleKind::Lifecycle, "stopped")
        .unwrap()
        .unwrap();
    assert_eq!(state.last_status, Some(RunStatus::Deferred));
}
