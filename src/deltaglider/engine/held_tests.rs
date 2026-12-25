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

/// Deterministic bytes that compress poorly.
fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

/// `d/v1.zip` and `d/v2.zip`, the second a delta of about `len / 2` bytes.
async fn put_delta_pair(engine: &DynEngine, len: usize) -> FileMetadata {
    let base = noise(1, len);
    let mut second = base.clone();
    let other = noise(2, len);
    let block = 64 * 1024;
    let mut at = 0;
    while at + block <= len {
        second[at..at + block].copy_from_slice(&other[at..at + block]);
        at += 2 * block;
    }
    put(engine, "d/v1.zip", &base).await;
    put(engine, "d/v2.zip", &second).await;
    let read = engine.delta_meta("b", "d", "v2.zip").await.unwrap();
    assert!(read.is_delta(), "fixture: v2.zip is a delta");
    read
}

fn delta_size(m: &FileMetadata) -> u64 {
    match &m.storage_info {
        crate::types::StorageInfo::Delta { delta_size, .. } => *delta_size,
        other => panic!("not a delta: {other:?}"),
    }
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
    engine.forget_reference_files("b", "d");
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

#[tokio::test]
async fn a_busy_delta_rewrite_holds_no_lock_while_it_waits() {
    let (_dir, engine) = engine().await;
    let len = (4 * engine.spool_threshold()) as usize;
    let read = put_delta_pair(&engine, len).await;
    assert!(
        delta_size(&read) > engine.spool_threshold(),
        "fixture: the delta is held in a spool file"
    );
    let hog = hog_spool(&engine);
    let rewrite = tokio::spawn({
        let engine = engine.clone();
        async move {
            engine
                .rewrite_object_if_unchanged(
                    Admitted::for_test(),
                    "b",
                    "d/v2.zip",
                    ObjectVariant::Delta,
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
            "d/v2.zip",
            crate::types::WriteOrigin::Client,
        ),
    )
    .await
    .expect("the rewrite holds the object lock while it waits for the spool");
    let prefix = tokio::time::timeout(LOCK_WAIT, engine.acquire_prefix_lock("b", "d"))
        .await
        .expect("the rewrite holds the deltaspace lock while it waits for the spool");
    drop((lock, prefix));
    busy(rewrite.await.unwrap());
    drop(hog);
}

/// A delta whose metadata records no size may be larger than its object:
/// its bound is its stored size, not the object's size.
#[tokio::test]
async fn a_delta_with_no_recorded_size_is_bounded_by_its_stored_size() {
    let (_dir, engine) = engine().await;
    let mut read = put_delta_pair(&engine, (2 * MIB) as usize).await;
    let size = delta_size(&read);
    if let crate::types::StorageInfo::Delta { delta_size, .. } = &mut read.storage_info {
        *delta_size = 0;
    }
    read.file_size = 1;
    let out = engine
        .rewrite_object_if_unchanged(
            Admitted::for_test(),
            "b",
            "d/v2.zip",
            ObjectVariant::Delta,
            &read,
            Unconditional::Allowed,
        )
        .await;
    assert!(
        matches!(out, Ok(Rewritten::Done { bytes }) if bytes == size),
        "{out:?}"
    );
}

/// The heal holds a reference, then the reference is written again (still
/// with no metadata): the heal stores nothing and says `Changed`.
#[tokio::test]
async fn a_reference_written_after_the_heal_hold_is_changed() {
    let (dir, engine) = engine().await;
    put(&engine, "r/v1.zip", &large(&engine, 7)).await;
    strip_reference_metadata(&dir);
    let held = Arc::new(tokio::sync::Notify::new());
    let go = Arc::new(tokio::sync::Notify::new());
    let heal = tokio::spawn({
        let engine = engine.clone();
        let hooks = (held.clone(), go.clone());
        async move {
            rewrite::AFTER_HOLD
                .scope(
                    hooks,
                    engine.heal_reference_metadata(Admitted::for_test(), "b", "r"),
                )
                .await
        }
    });
    held.notified().await;
    // The same bytes in a new file (a new version), no metadata.
    let files = walk(&dir.path().join("data"));
    let path = files
        .iter()
        .find(|p| p.ends_with("deltaspaces/r/reference.bin"))
        .unwrap();
    let copy = path.with_extension("copy");
    std::fs::copy(path, &copy).unwrap();
    std::fs::rename(&copy, path).unwrap();
    go.notify_one();
    let out = heal.await.unwrap();
    assert!(matches!(out, Ok(ReferenceHeal::Changed)), "{out:?}");
    let now = engine.storage.get_reference_metadata("b", "r").await;
    assert!(
        now.as_ref().is_ok_and(
            DeltaGliderEngine::<crate::storage::FilesystemBackend>::reference_metadata_is_corrupt
        ),
        "the heal wrote: {now:?}"
    );
}

/// The 501 version check of a delta: the same delta bytes with other
/// metadata, written between the hold and the lock, are not overwritten.
#[tokio::test]
async fn an_unconditional_delta_rewrite_checks_the_version_under_the_lock() {
    let (engine, fake) = super::delete_cost_tests::s3_engine().await;
    let engine = Arc::new(engine);
    let base = noise(3, 64 * 1024);
    let mut second = base.clone();
    second[1000..1064].fill(7);
    let meta = |v: &str| HashMap::from([("owner".to_string(), v.to_string())]);
    for (key, body, who) in [("d/v1.zip", &base, "first"), ("d/v2.zip", &second, "first")] {
        engine
            .store(Admitted::for_test(), "b", key, body, None, meta(who))
            .await
            .unwrap();
    }
    let read = engine.delta_meta("b", "d", "v2.zip").await.unwrap();
    assert!(read.is_delta(), "fixture: v2.zip is a delta");
    fake.set_put_if_match_unsupported(true);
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
                        "d/v2.zip",
                        ObjectVariant::Delta,
                        &read,
                        Unconditional::Allowed,
                    ),
                )
                .await
        }
    });
    held.notified().await;
    engine
        .store(
            Admitted::for_test(),
            "b",
            "d/v2.zip",
            &second,
            None,
            meta("client"),
        )
        .await
        .unwrap();
    go.notify_one();
    let out = rewrite.await.unwrap();
    assert!(matches!(out, Ok(Rewritten::Changed)), "{out:?}");
    engine.metadata_cache.invalidate("b", "d/v2.zip");
    let now = engine.head("b", "d/v2.zip").await.unwrap();
    assert_eq!(
        now.user_metadata.get("owner").map(String::as_str),
        Some("client"),
        "the client's write was overwritten"
    );
}

/// The 501 version check of a reference: a new reference written between
/// the hold and the lock is not overwritten by the held one.
#[tokio::test]
async fn an_unconditional_reference_rewrite_checks_the_version_under_the_lock() {
    let (engine, fake) = super::delete_cost_tests::s3_engine().await;
    let engine = Arc::new(engine);
    let old = noise(4, 64 * 1024);
    let new = noise(5, 64 * 1024);
    put(&engine, "r/v1.zip", &old).await;
    fake.set_put_if_match_unsupported(true);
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
                        Unconditional::Allowed,
                    ),
                )
                .await
        }
    });
    held.notified().await;
    // The folder's only object goes, then comes back with other bytes:
    // a new reference.
    engine
        .delete(
            Admitted::for_test(),
            "b",
            "r/v1.zip",
            crate::maintenance::gate::Counted::for_test(),
        )
        .await
        .unwrap();
    put(&engine, "r/v1.zip", &new).await;
    go.notify_one();
    let out = rewrite.await.unwrap().unwrap();
    assert!(
        matches!(out, Some((Rewritten::Changed, _))),
        "{:?}",
        out.map(|(o, _)| o)
    );
    let (now, _) = crate::deltaglider::spool::as_principal("t", engine.retrieve("b", "r/v1.zip"))
        .await
        .unwrap();
    assert!(
        now == new,
        "the held reference was written over the new one"
    );
}
