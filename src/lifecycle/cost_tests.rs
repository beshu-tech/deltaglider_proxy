// SPDX-License-Identifier: BUSL-1.1

//! What a lifecycle run and a preview cost in backend requests (jobs.md
//! finding 7, ui.md finding E), on a fake S3 that counts them.

use std::sync::Arc;

use tokio::sync::Mutex;

use crate::config_db::job_store::RuleKind;
use crate::config_db::JobsDb;
use crate::config_sections::LifecycleRule;
use crate::deltaglider::{s3_engine, store_deltas, DynEngine};
use crate::storage::FakeS3;

fn rule(name: &str, expire_after: &str) -> LifecycleRule {
    LifecycleRule {
        name: name.to_string(),
        enabled: true,
        bucket: "b".to_string(),
        prefix: String::new(),
        action: Default::default(),
        expire_after: Some(expire_after.to_string()),
        include_globs: vec![],
        exclude_globs: vec![],
        batch_size: 1000,
    }
}

async fn engine() -> (Arc<DynEngine>, Arc<FakeS3>) {
    let (engine, fake) = s3_engine().await;
    (Arc::new(engine), fake)
}

fn count(fake: &FakeS3, method: &str) -> usize {
    fake.requests()
        .iter()
        .filter(|r| r.starts_with(method))
        .count()
}

/// The LIST requests of the bucket listing itself (not the listing facts
/// under `.dg/`, not a folder's reclaim check).
fn scope_lists(fake: &FakeS3) -> usize {
    fake.requests()
        .iter()
        .filter(|r| {
            r.contains("list-type=2") && !r.contains("prefix=.dg") && !r.contains("delimiter=")
        })
        .count()
}

/// The reclaim checks of `folder`: a one-level LIST of it.
fn reclaim_checks(fake: &FakeS3, folder: &str) -> usize {
    fake.requests()
        .iter()
        .filter(|r| {
            r.contains("delimiter=%2F") && crate::storage::fake_s3::list_prefix(r) == folder
        })
        .count()
}

async fn run(
    engine: &Arc<DynEngine>,
    rule: &LifecycleRule,
) -> crate::lifecycle::LifecycleRunOutcome {
    let db = Arc::new(tokio::sync::Mutex::new(
        crate::config_db::JobsDb::in_memory("t").unwrap(),
    ));
    crate::lifecycle::run_rule(db, engine, rule, 10, "test", 60, None, None)
        .await
        .unwrap()
}

/// jobs-7: every hourly rescan sent a HEAD for every delta, because the
/// engine's metadata cache keeps an answer for 10 minutes only. A rescan
/// of objects whose stored version did not change sends none.
#[tokio::test]
async fn a_rescan_sends_no_head_for_unchanged_objects() {
    let (engine, fake) = engine().await;
    store_deltas(&engine, "run", 200).await;
    let keep = rule("keep-all", "30d");
    run(&engine, &keep).await;

    // An hour later: the engine's metadata cache has expired.
    engine.metadata_cache().invalidate_all();
    fake.clear();
    let out = run(&engine, &keep).await;
    assert_eq!(out.objects_scanned, 200, "{out:?}");
    assert_eq!(out.objects_affected, 0, "{out:?}");
    assert_eq!(
        count(&fake, "HEAD"),
        0,
        "the rescan sent a HEAD per unchanged object"
    );
    assert_eq!(scope_lists(&fake), 1, "{:#?}", fake.requests());
}

/// An overwrite changes the stored object: the rescan reads it again.
#[tokio::test]
async fn a_rescan_reads_an_overwritten_object_again() {
    let (engine, fake) = engine().await;
    let keys = store_deltas(&engine, "run", 3).await;
    let keep = rule("keep-all", "30d");
    run(&engine, &keep).await;
    engine
        .store(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            &keys[1],
            b"a new generation",
            None,
            Default::default(),
        )
        .await
        .unwrap();
    engine.metadata_cache().invalidate_all();
    fake.clear();
    run(&engine, &keep).await;
    let heads: Vec<String> = fake
        .requests()
        .into_iter()
        .filter(|r| r.starts_with("HEAD"))
        .collect();
    assert!(
        !heads.is_empty() && heads.iter().all(|r| r.contains("build-001")),
        "{heads:?}"
    );
}

/// jobs-7: an expiry wave deleted key by key, each delete checking its
/// folder for a reference to reclaim (a LIST per key). The page's deletes
/// now go in one batch: one check per folder, folders in parallel.
#[tokio::test]
async fn expired_objects_are_deleted_in_one_batch_per_page() {
    let (engine, fake) = engine().await;
    store_deltas(&engine, "run", 25).await;
    store_deltas(&engine, "rel", 25).await;
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    fake.clear();
    // Each DELETE waits until a DELETE in each folder is in flight: the two
    // folders delete together, whatever the host load. (A 20 ms delay and
    // a peak count raced the load, and also counted the DELETEs of the
    // facts cleanup, so folders one after another could pass it.)
    fake.rendezvous("DELETE", &["b/run/", "b/rel/"]);
    let out = run(&engine, &rule("expire", "1ms")).await;
    assert_eq!(out.objects_affected, 50, "{out:?}");
    assert_eq!(out.errors, 0, "{out:?}");
    assert_eq!(reclaim_checks(&fake, "run/"), 1, "{:#?}", fake.requests());
    assert_eq!(reclaim_checks(&fake, "rel/"), 1);
    assert!(
        fake.rendezvous_met("DELETE"),
        "the folders were deleted one after another"
    );
    let left = engine
        .list_objects("b", "", None, 1000, None, false)
        .await
        .unwrap();
    assert!(left.objects.is_empty(), "{:?}", left.objects);
}

/// ui-E: each open of the Preview tab and each Run-now confirmation
/// walked the rule's scope again. A preview of the same definition
/// answers from the last walk for a short time.
#[tokio::test]
async fn a_second_preview_answers_from_the_first() {
    let (engine, fake) = engine().await;
    store_deltas(&engine, "run", 20).await;
    let r = rule("preview-twice", "1ms");
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let first = crate::lifecycle::preview_rule(None, &engine, &r, 100, false)
        .await
        .unwrap();
    assert_eq!(first.objects_affected, 20, "{first:?}");
    fake.clear();
    let second = crate::lifecycle::preview_rule(None, &engine, &r, 100, false)
        .await
        .unwrap();
    assert_eq!(first, second);
    assert!(fake.requests().is_empty(), "{:#?}", fake.requests());

    // Another definition walks again.
    let other = rule("preview-twice", "2ms");
    crate::lifecycle::preview_rule(None, &engine, &other, 100, false)
        .await
        .unwrap();
    assert_eq!(scope_lists(&fake), 1);
}

/// "Refresh preview" walks again: a fresh preview never answers from a
/// walk that ended, and its answer names when it was computed.
#[tokio::test]
async fn a_fresh_preview_walks_again() {
    let (engine, fake) = engine().await;
    store_deltas(&engine, "run", 5).await;
    let r = rule("preview-fresh", "30d");
    let first = crate::lifecycle::preview_rule(None, &engine, &r, 100, false)
        .await
        .unwrap();
    assert!(first.computed_at.is_some());
    fake.clear();
    let again = crate::lifecycle::preview_rule(None, &engine, &r, 100, true)
        .await
        .unwrap();
    assert_eq!(scope_lists(&fake), 1, "{:#?}", fake.requests());
    assert!(again.computed_at >= first.computed_at);
    // The fresh walk is the one that later previews answer from.
    fake.clear();
    let cached = crate::lifecycle::preview_rule(None, &engine, &r, 100, false)
        .await
        .unwrap();
    assert_eq!(cached, again);
    assert!(fake.requests().is_empty(), "{:#?}", fake.requests());
}

/// Previews asked while one walks wait for that walk (single-flight).
#[tokio::test]
async fn previews_asked_at_once_walk_once() {
    let (engine, fake) = engine().await;
    store_deltas(&engine, "run", 10).await;
    let r = rule("preview-at-once", "30d");
    fake.clear();
    fake.set_delay_ms("LIST", 50);
    let (a, b, c) = tokio::join!(
        crate::lifecycle::preview_rule(None, &engine, &r, 100, false),
        crate::lifecycle::preview_rule(None, &engine, &r, 100, false),
        crate::lifecycle::preview_rule(None, &engine, &r, 100, false),
    );
    assert_eq!(a.unwrap(), b.unwrap());
    assert!(c.is_ok());
    assert_eq!(scope_lists(&fake), 1, "{:#?}", fake.requests());
}

/// A lifecycle engine on the fake S3 at `endpoint`: a node that knows
/// nothing in memory (a restart, or a config apply that built a new
/// engine).
async fn engine_at(endpoint: &str) -> Arc<DynEngine> {
    let s3 = crate::storage::s3_test_support::for_test_endpoint(endpoint);
    let backend: Box<crate::storage::DynStorageBackend<'static>> =
        crate::storage::DynStorageBackend::new_box(s3);
    Arc::new(crate::deltaglider::DeltaGliderEngine::new_with_backend(
        Arc::new(backend),
        &crate::config::Config::default(),
        None,
    ))
}

/// Prod: the scan cache lived in memory only, so the first preview or run
/// after a deploy or a config apply sent a HEAD per delta or
/// delta-eligible object (12k on prod). It persists in the jobs DB: a cold
/// preview of unchanged objects sends none.
#[tokio::test]
async fn a_cold_preview_after_a_restart_sends_no_head() {
    let (endpoint, fake) = crate::storage::fake_s3::start().await;
    let db = Arc::new(Mutex::new(JobsDb::in_memory("k").unwrap()));
    let before = engine_at(&endpoint).await;
    before.create_bucket("b").await.unwrap();
    store_deltas(&before, "run", 30).await;
    let r = rule("cold-preview", "30d");
    crate::lifecycle::preview_rule(Some(db.clone()), &before, &r, 100, false)
        .await
        .unwrap();
    drop(before);

    let after = engine_at(&endpoint).await;
    fake.clear();
    // `fresh`: a walk, never a remembered preview of an engine that a
    // new one may reuse the address of.
    let out = crate::lifecycle::preview_rule(Some(db.clone()), &after, &r, 100, true)
        .await
        .unwrap();
    assert_eq!(out.objects_scanned, 30, "{out:?}");
    assert_eq!(scope_lists(&fake), 1, "{:#?}", fake.requests());
    assert_eq!(count(&fake, "HEAD"), 0, "{:#?}", fake.requests());

    // An overwrite (a new stored object) is read again; only it.
    let keys = store_deltas(&after, "run", 1).await;
    after
        .store(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            &keys[0],
            b"a new generation",
            None,
            Default::default(),
        )
        .await
        .unwrap();
    let again = engine_at(&endpoint).await;
    fake.clear();
    crate::lifecycle::run_rule(db.clone(), &again, &r, 10, "test", 60, None, None)
        .await
        .unwrap();
    let heads: Vec<String> = fake
        .requests()
        .into_iter()
        .filter(|r| r.starts_with("HEAD"))
        .collect();
    assert!(
        !heads.is_empty() && heads.iter().all(|h| h.contains("build-000")),
        "{heads:?}"
    );
}

/// Run-now after a preview: the run plans from what the preview read, so
/// it sends no HEAD for an object that did not change.
#[tokio::test]
async fn a_run_after_a_preview_sends_no_head() {
    let (engine, fake) = engine().await;
    store_deltas(&engine, "run", 30).await;
    let r = rule("preview-then-run", "30d");
    engine.metadata_cache().invalidate_all();
    crate::lifecycle::preview_rule(None, &engine, &r, 100, false)
        .await
        .unwrap();
    engine.metadata_cache().invalidate_all();
    fake.clear();
    let out = run(&engine, &r).await;
    assert_eq!(out.objects_scanned, 30);
    assert_eq!(count(&fake, "HEAD"), 0, "{:#?}", fake.requests());
}

/// jobs-14: a resumed run whose first page times out (503) cleared its
/// cursor and failed; the next run started from the top. The page is
/// listed again with the same token.
#[tokio::test]
async fn a_transient_list_error_keeps_the_cursor() {
    let (engine, fake) = engine().await;
    store_deltas(&engine, "run", 30).await;
    let mut r = rule("resume", "30d");
    r.batch_size = 10;
    let db = Arc::new(Mutex::new(JobsDb::in_memory("k").unwrap()));
    {
        let db = db.lock().await;
        db.jobs()
            .rule_ensure(RuleKind::Lifecycle, "resume", 0)
            .unwrap();
        db.jobs()
            .rule_seed_cursor(
                RuleKind::Lifecycle,
                "resume",
                "run/build-009.zip",
                Some("b|"),
            )
            .unwrap();
    }
    fake.fail("LIST", "start-after=run", 503, "SlowDown", 1);
    let out = crate::lifecycle::run_rule(db.clone(), &engine, &r, 10, "test", 60, None, None)
        .await
        .unwrap();
    assert_eq!(out.errors, 0, "{out:?}");
    assert_eq!(out.objects_scanned, 20, "resumed at the cursor: {out:?}");
}

/// Prod: "Refresh preview" showed only a spinner for the whole walk. The
/// running walk publishes its counters after each page.
#[tokio::test]
async fn a_running_preview_publishes_its_progress() {
    let (engine, fake) = engine().await;
    store_deltas(&engine, "run", 30).await;
    let mut r = rule("preview-progress", "30d");
    r.batch_size = 10;
    assert!(!crate::lifecycle::preview_status("preview-progress").running);
    fake.set_delay_ms("LIST", 100);
    let walk = {
        let engine = engine.clone();
        let r = r.clone();
        tokio::spawn(async move {
            crate::lifecycle::preview_rule(None, &engine, &r, 100, true)
                .await
                .unwrap()
        })
    };
    let mut seen = Vec::new();
    while !walk.is_finished() {
        let status = crate::lifecycle::preview_status("preview-progress");
        if status.running {
            assert!(status.started_at.is_some(), "{status:?}");
            seen.push(status.objects_scanned);
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let out = walk.await.unwrap();
    assert_eq!(out.objects_scanned, 30, "{out:?}");
    assert!(
        seen.iter().any(|&n| n > 0 && n < 30),
        "no partial count while the walk ran: {seen:?}"
    );
    assert!(seen.windows(2).all(|w| w[0] <= w[1]), "{seen:?}");
    assert!(!crate::lifecycle::preview_status("preview-progress").running);
}

/// Prod: a preview said "nothing to do" without saying when something
/// will be. It names when the first object that does not match now will.
#[tokio::test]
async fn a_preview_names_when_the_next_object_becomes_due() {
    let (engine, _fake) = engine().await;
    store_deltas(&engine, "run", 3).await;
    let out = crate::lifecycle::preview_rule(None, &engine, &rule("next-due", "30d"), 100, true)
        .await
        .unwrap();
    assert_eq!(out.objects_affected, 0, "{out:?}");
    let next = chrono::DateTime::parse_from_rfc3339(out.next_due_at.as_deref().unwrap()).unwrap();
    let in_30d = chrono::Utc::now() + chrono::Duration::days(30);
    assert!(
        (in_30d - next.with_timezone(&chrono::Utc))
            .num_seconds()
            .abs()
            < 60,
        "{next} is not about 30 days from now"
    );
}

/// R38-2: a run that stops on a throttled backend says so like replication does: the note names the
/// throttle, the objects it did not try and what happens next, not only the one failed copy.
#[tokio::test]
async fn a_run_that_stops_on_a_throttle_says_so_and_counts_what_it_did_not_try() {
    use crate::config_sections::{BucketPrefix, LifecycleAction, LifecycleTransitionAction};
    let (engine, fake) = engine().await;
    engine.create_bucket("t").await.unwrap();
    for k in ["x/1.bin", "x/2.bin", "x/3.bin", "x/4.bin", "x/5.bin"] {
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                k,
                b"payload",
                None,
                Default::default(),
            )
            .await
            .unwrap();
    }
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let mut r = rule("throttle-note", "1ms");
    r.batch_size = 10;
    r.action = LifecycleAction::Transition(LifecycleTransitionAction {
        destination: BucketPrefix {
            bucket: "t".into(),
            prefix: "cold/".into(),
        },
        delete_source_after_success: false,
    });
    let db = Arc::new(Mutex::new(JobsDb::in_memory("n").unwrap()));
    db.lock()
        .await
        .jobs()
        .rule_ensure(RuleKind::Lifecycle, "throttle-note", 0)
        .unwrap();
    for op in ["PUT", "COPY"] {
        fake.fail(op, "t/cold/x/3", 503, "SlowDown", u32::MAX);
    }
    let out = crate::lifecycle::run_rule(db.clone(), &engine, &r, 10, "test", 60, None, None)
        .await
        .unwrap();
    assert_eq!((out.status.as_str(), out.errors), ("failed", 1), "{out:?}");
    let note = out
        .failures
        .iter()
        .find(|f| f.key.is_empty())
        .unwrap_or_else(|| panic!("no whole-run note: {out:?}"))
        .error
        .clone();
    for want in [
        "run aborted: backend throttled (1 SlowDown rejection);",
        "the 2 objects after it on this page",
        "the rule tries again at its next run",
        "x/3.bin",
    ] {
        assert!(note.contains(want), "{want:?} missing: {note}");
    }
    let ring = db
        .lock()
        .await
        .jobs()
        .rule_failures(RuleKind::Lifecycle, "throttle-note", None, 10)
        .unwrap();
    assert!(
        ring.iter().any(|f| f.error == note),
        "the ring keeps the same note: {ring:?}"
    );
}

/// A transition whose copy of one key always meets a throttling backend: the run stops at the key
/// and keeps its cursor for its tries, then the key fails alone, named, and the run goes on.
#[tokio::test]
async fn a_key_that_stays_throttled_fails_alone_after_its_tries() {
    use crate::config_sections::{BucketPrefix, LifecycleAction, LifecycleTransitionAction};
    let (engine, fake) = engine().await;
    engine.create_bucket("t").await.unwrap();
    let keys = ["x/1.bin", "x/2.bin", "x/3.bin", "x/4.bin", "x/5.bin"];
    for k in keys {
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                k,
                b"payload",
                None,
                Default::default(),
            )
            .await
            .unwrap();
    }
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let mut r = rule("stays-throttled", "1ms");
    r.batch_size = 2;
    r.action = LifecycleAction::Transition(LifecycleTransitionAction {
        destination: BucketPrefix {
            bucket: "t".into(),
            prefix: "cold/".into(),
        },
        delete_source_after_success: false,
    });
    let db = Arc::new(Mutex::new(JobsDb::in_memory("k").unwrap()));
    db.lock()
        .await
        .jobs()
        .rule_ensure(RuleKind::Lifecycle, "stays-throttled", 0)
        .unwrap();
    for op in ["PUT", "COPY"] {
        fake.fail(op, "t/cold/x/3", 503, "SlowDown", u32::MAX);
    }
    let tries = crate::jobs::MAX_UNFINISHED_TRIES;
    for run in 1..=tries {
        let out = crate::lifecycle::run_rule(db.clone(), &engine, &r, 10, "test", 60, None, None)
            .await
            .unwrap();
        if run < tries {
            assert_eq!(
                (out.status.as_str(), out.errors),
                ("failed", 1),
                "{run}: {out:?}"
            );
            assert!(
                engine.head("t", "cold/x/4.bin").await.is_err(),
                "{run}: stopped at the key"
            );
        } else {
            assert_eq!(out.errors, 1, "{out:?}");
            assert_eq!(out.objects_scanned, 3, "{out:?}");
        }
    }
    for k in [
        "cold/x/1.bin",
        "cold/x/2.bin",
        "cold/x/4.bin",
        "cold/x/5.bin",
    ] {
        assert!(engine.head("t", k).await.is_ok(), "{k} is copied");
    }
    let failures = db
        .lock()
        .await
        .jobs()
        .rule_failures(RuleKind::Lifecycle, "stays-throttled", None, 10)
        .unwrap();
    assert_eq!(
        failures
            .iter()
            .filter(|f| f.object_key == "x/3.bin")
            .count(),
        1,
        "{failures:?}"
    );
}
