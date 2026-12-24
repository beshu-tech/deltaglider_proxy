// SPDX-License-Identifier: BUSL-1.1

//! The job rewrites and the reference heal hold their bodies before the
//! first lock: a busy budget is waited for with no lock held, and the write
//! under the lock lands only on the version that was held.

use super::*;
use crate::config::Config;
use crate::deltaglider::ReferenceHeal;
use crate::maintenance::gate::Admitted;
use crate::storage::{DynStorageBackend, FilesystemBackend, ObjectVariant};
use std::collections::HashMap;
use std::time::Duration;

const MIB: u64 = 1024 * 1024;
const SPOOL: u64 = 256 * MIB;

async fn engine() -> (tempfile::TempDir, Arc<DynEngine>) {
    let dir = tempfile::tempdir().unwrap();
    let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(
        FilesystemBackend::new(dir.path().join("data"))
            .await
            .unwrap(),
    );
    let mut engine =
        DeltaGliderEngine::new_with_backend(Arc::new(backend), &Config::default(), None);
    engine.spool = Arc::new(
        crate::deltaglider::spool::SpoolDir::new(dir.path().join("spool"), SPOOL).unwrap(),
    );
    engine.create_bucket("b").await.unwrap();
    (dir, Arc::new(engine))
}

/// A body above the spool threshold: it is held in a spool file.
fn large(engine: &DynEngine, seed: u8) -> Vec<u8> {
    vec![seed; (engine.spool_threshold() + MIB) as usize]
}

async fn put(engine: &DynEngine, key: &str, body: &[u8]) {
    engine
        .store(Admitted::for_test(), "b", key, body, None, HashMap::new())
        .await
        .unwrap();
}

/// The whole spool budget, the kept reference files dropped first.
fn hog_spool(engine: &DynEngine) -> crate::deltaglider::spool::Spool {
    engine.forget_reference_files("b", "r");
    // A spool file that the store keeps (a cached reference) may hold some.
    (0..SPOOL / MIB)
        .find_map(|i| engine.spool.try_acquire(SPOOL - i * MIB).ok())
        .expect("some spool is free")
}

fn busy<T: std::fmt::Debug>(r: Result<T, EngineError>) {
    match r {
        Err(EngineError::Overloaded(m)) => {
            assert_eq!(m.to_string(), crate::deltaglider::held::BUDGET_BUSY)
        }
        other => panic!("want Overloaded after the backoff, got {other:?}"),
    }
}

/// The wait for a lock that a held body must leave free.
const LOCK_WAIT: Duration = Duration::from_secs(1);
/// Inside the first backoff of the rewrite (250 ms).
const IN_BACKOFF: Duration = Duration::from_millis(150);

#[tokio::test]
async fn a_busy_object_rewrite_holds_no_lock_while_it_waits() {
    let (_dir, engine) = engine().await;
    put(&engine, "big.jpg", &large(&engine, 1)).await;
    let read = engine.head("b", "big.jpg").await.unwrap();
    let hog = hog_spool(&engine);
    let rewrite = tokio::spawn({
        let engine = engine.clone();
        async move {
            engine
                .rewrite_object_if_unchanged(
                    Admitted::for_test(),
                    "b",
                    "big.jpg",
                    ObjectVariant::Passthrough,
                    &read,
                    Unconditional::Allowed,
                )
                .await
        }
    });
    tokio::time::sleep(IN_BACKOFF).await;
    let lock = tokio::time::timeout(
        LOCK_WAIT,
        engine.lock_object_write(
            Admitted::for_test(),
            "b",
            "big.jpg",
            crate::types::WriteOrigin::Client,
        ),
    )
    .await
    .expect("the rewrite holds the object lock while it waits for the spool");
    drop(lock);
    busy(rewrite.await.unwrap());
    drop(hog);
}

#[tokio::test]
async fn a_busy_reference_rewrite_holds_no_lock_while_it_waits() {
    let (_dir, engine) = engine().await;
    put(&engine, "r/v1.zip", &large(&engine, 2)).await;
    let hog = hog_spool(&engine);
    let rewrite = tokio::spawn({
        let engine = engine.clone();
        async move {
            engine
                .rewrite_reference_if_unchanged(
                    Admitted::for_test(),
                    "b",
                    "r",
                    |_| true,
                    Unconditional::Allowed,
                )
                .await
        }
    });
    tokio::time::sleep(IN_BACKOFF).await;
    let lock = tokio::time::timeout(LOCK_WAIT, engine.acquire_prefix_lock("b", "r"))
        .await
        .expect("the rewrite holds the deltaspace lock while it waits for the spool");
    drop(lock);
    busy(rewrite.await.unwrap());
    drop(hog);
}

/// The reference file of folder `r`, with its DG metadata stripped.
fn strip_reference_metadata(dir: &tempfile::TempDir) {
    let files = walk(&dir.path().join("data"));
    let path = files
        .iter()
        .find(|p| p.ends_with("deltaspaces/r/reference.bin"))
        .unwrap_or_else(|| panic!("no reference.bin of r/ in {files:?}"));
    xattr::remove(path, "user.dg.metadata").unwrap();
}

fn walk(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let mut todo = vec![root.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                todo.push(p);
            } else {
                out.push(p);
            }
        }
    }
    out
}

#[tokio::test]
async fn a_busy_heal_holds_no_lock_while_it_waits() {
    let (dir, engine) = engine().await;
    put(&engine, "r/v1.zip", &large(&engine, 3)).await;
    strip_reference_metadata(&dir);
    let hog = hog_spool(&engine);
    let heal = tokio::spawn({
        let engine = engine.clone();
        async move {
            engine
                .heal_reference_metadata(Admitted::for_test(), "b", "r")
                .await
        }
    });
    tokio::time::sleep(IN_BACKOFF).await;
    let lock = tokio::time::timeout(LOCK_WAIT, engine.acquire_prefix_lock("b", "r"))
        .await
        .expect("the heal holds the deltaspace lock while it waits for the spool");
    drop(lock);
    busy(heal.await.unwrap().map(|_| ()));
    drop(hog);
    // With room, the same heal lands.
    let healed = engine
        .heal_reference_metadata(Admitted::for_test(), "b", "r")
        .await
        .unwrap();
    assert!(matches!(healed, ReferenceHeal::Healed(_)), "{healed:?}");
}

/// A client write between the hold and the lock: the rewrite stores nothing
/// (`Changed`) and the client's bytes stay, with and without the condition.
#[tokio::test]
async fn a_write_after_the_hold_is_never_overwritten() {
    for unconditional in [Unconditional::Refused, Unconditional::Allowed] {
        let (_dir, engine) = engine().await;
        let key = "big.jpg";
        put(&engine, key, &large(&engine, 4)).await;
        let read = engine.head("b", key).await.unwrap();
        let held = Arc::new(tokio::sync::Notify::new());
        let go = Arc::new(tokio::sync::Notify::new());
        let rewrite = tokio::spawn({
            let engine = engine.clone();
            let hooks = (held.clone(), go.clone());
            async move {
                rewrite::AFTER_HOLD
                    .scope(
                        hooks,
                        engine.rewrite_object_if_unchanged(
                            Admitted::for_test(),
                            "b",
                            key,
                            ObjectVariant::Passthrough,
                            &read,
                            unconditional,
                        ),
                    )
                    .await
            }
        });
        held.notified().await;
        let client = large(&engine, 5);
        put(&engine, key, &client).await;
        go.notify_one();
        let out = rewrite.await.unwrap();
        assert!(
            matches!(out, Ok(Rewritten::Changed)),
            "{unconditional:?}: {out:?}"
        );
        let (now, _) = crate::deltaglider::spool::as_principal("t", engine.retrieve("b", key))
            .await
            .unwrap();
        assert!(
            now == client,
            "{unconditional:?}: the client's bytes were overwritten"
        );
    }
}

/// The same for a reference: a reference written again between the hold and
/// the lock is not overwritten by the held one.
#[tokio::test]
async fn a_reference_written_after_the_hold_is_never_overwritten() {
    for unconditional in [Unconditional::Refused, Unconditional::Allowed] {
        let (_dir, engine) = engine().await;
        put(&engine, "r/v1.zip", &large(&engine, 6)).await;
        let before = engine
            .storage
            .get_reference_metadata("b", "r")
            .await
            .unwrap();
        let held = Arc::new(tokio::sync::Notify::new());
        let go = Arc::new(tokio::sync::Notify::new());
        let rewrite = tokio::spawn({
            let engine = engine.clone();
            let hooks = (held.clone(), go.clone());
            async move {
                rewrite::AFTER_HOLD
                    .scope(
                        hooks,
                        engine.rewrite_reference_if_unchanged(
                            Admitted::for_test(),
                            "b",
                            "r",
                            |_| true,
                            unconditional,
                        ),
                    )
                    .await
            }
        });
        held.notified().await;
        // Another job rewrites the reference first (same bytes, a new version).
        let first = engine
            .rewrite_reference_if_unchanged(
                Admitted::for_test(),
                "b",
                "r",
                |_| true,
                Unconditional::Allowed,
            )
            .await
            .unwrap();
        assert!(
            matches!(first, Some((Rewritten::Done { .. }, _))),
            "{first:?}"
        );
        let after_first = engine
            .storage
            .get_reference_metadata("b", "r")
            .await
            .unwrap();
        assert_ne!(
            before.backend_version, after_first.backend_version,
            "fixture: a rewrite makes a new version"
        );
        go.notify_one();
        let out = rewrite.await.unwrap().unwrap();
        assert!(
            matches!(out, Some((Rewritten::Changed, _))),
            "{unconditional:?}: {:?}",
            out.map(|(o, _)| o)
        );
        let now = engine
            .storage
            .get_reference_metadata("b", "r")
            .await
            .unwrap();
        assert_eq!(now.backend_version, after_first.backend_version);
    }
}

/// On a backend with no conditional writes, an unconditional rewrite checks
/// the version under the lock: a client write of the same bytes with other
/// metadata (same ETag) between the hold and the lock is not overwritten.
#[tokio::test]
async fn an_unconditional_rewrite_checks_the_version_under_the_lock() {
    let (engine, fake) = super::delete_cost_tests::s3_engine().await;
    let engine = Arc::new(engine);
    fake.set_put_if_match_unsupported(true);
    let key = "p.jpg";
    let body = vec![9u8; 4096];
    let meta = |v: &str| HashMap::from([("owner".to_string(), v.to_string())]);
    engine
        .store(Admitted::for_test(), "b", key, &body, None, meta("first"))
        .await
        .unwrap();
    let read = engine.head("b", key).await.unwrap();
    let held = Arc::new(tokio::sync::Notify::new());
    let go = Arc::new(tokio::sync::Notify::new());
    let rewrite = tokio::spawn({
        let engine = engine.clone();
        let hooks = (held.clone(), go.clone());
        async move {
            rewrite::AFTER_HOLD
                .scope(
                    hooks,
                    engine.rewrite_object_if_unchanged(
                        Admitted::for_test(),
                        "b",
                        key,
                        ObjectVariant::Passthrough,
                        &read,
                        Unconditional::Allowed,
                    ),
                )
                .await
        }
    });
    held.notified().await;
    engine
        .store(Admitted::for_test(), "b", key, &body, None, meta("client"))
        .await
        .unwrap();
    go.notify_one();
    let out = rewrite.await.unwrap();
    assert!(matches!(out, Ok(Rewritten::Changed)), "{out:?}");
    engine.metadata_cache.invalidate("b", key);
    let now = engine.head("b", key).await.unwrap();
    assert_eq!(
        now.user_metadata.get("owner").map(String::as_str),
        Some("client"),
        "the client's write was overwritten"
    );
}
