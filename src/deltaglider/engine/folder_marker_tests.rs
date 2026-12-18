// SPDX-License-Identifier: BUSL-1.1

//! Review D3: a key that ends in `/` is a folder marker, an object of its
//! own. `PUT photos/` stores it, and `DELETE photos/` deletes only it.

use super::*;
use crate::config::Config;
use crate::storage::DynStorageBackend;
use crate::storage::{EncryptingBackend, EncryptionConfig, EncryptionKey, FilesystemBackend};
use arc_swap::ArcSwap;

async fn engines() -> Vec<(tempfile::TempDir, DynEngine)> {
    let mut out = Vec::new();
    for encrypted in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let fs = FilesystemBackend::new(crate::storage::marked_root(dir.path()))
            .await
            .unwrap();
        let backend: Box<DynStorageBackend<'static>> = if encrypted {
            let key = EncryptionKey::from_hex(
                "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            )
            .unwrap();
            let cfg = Arc::new(ArcSwap::new(Arc::new(EncryptionConfig {
                key: Some(key),
                key_id: Some("kid-1".to_string()),
                ..Default::default()
            })));
            DynStorageBackend::new_box(EncryptingBackend::new(fs, cfg))
        } else {
            DynStorageBackend::new_box(fs)
        };
        let engine: DynEngine =
            DeltaGliderEngine::new_with_backend(Arc::new(backend), &Config::default(), None);
        engine.create_bucket("b").await.unwrap();
        out.push((dir, engine));
    }
    out
}

async fn keys(engine: &DynEngine, prefix: &str, delimiter: Option<&str>) -> Vec<String> {
    let page = engine
        .list_objects("b", prefix, delimiter, 1000, None, false)
        .await
        .unwrap();
    let mut out: Vec<String> = page.objects.into_iter().map(|(k, _)| k).collect();
    out.extend(page.common_prefixes);
    out.sort();
    out
}

#[tokio::test]
async fn a_folder_marker_is_an_object_of_its_own() {
    for (_dir, engine) in engines().await {
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "photos/",
                b"",
                None,
                Default::default(),
            )
            .await
            .expect("PUT photos/ stores a zero-byte marker");
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "photos/a.txt",
                b"hello",
                None,
                Default::default(),
            )
            .await
            .unwrap();

        let meta = engine.head("b", "photos/").await.unwrap();
        assert_eq!(meta.file_size, 0);
        let (body, _) = engine.retrieve("b", "photos/").await.unwrap();
        assert!(body.is_empty());
        assert_eq!(keys(&engine, "", Some("/")).await, vec!["photos/"]);
        assert_eq!(
            keys(&engine, "photos/", Some("/")).await,
            vec!["photos/", "photos/a.txt"]
        );
        assert_eq!(
            keys(&engine, "", None).await,
            vec!["photos/", "photos/a.txt"]
        );

        // DELETE photos/ removes the marker and nothing under it.
        engine
            .delete(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "photos/",
                crate::maintenance::gate::Counted::for_test(),
            )
            .await
            .unwrap();
        assert!(matches!(
            engine.head("b", "photos/").await,
            Err(EngineError::NotFound(_))
        ));
        assert_eq!(keys(&engine, "", None).await, vec!["photos/a.txt"]);
        assert!(matches!(
            engine
                .delete(
                    crate::maintenance::gate::Admitted::for_test(),
                    "b",
                    "photos/",
                    crate::maintenance::gate::Counted::for_test()
                )
                .await,
            Err(EngineError::NotFound(_))
        ));
    }
}

#[tokio::test]
async fn an_empty_folder_keeps_its_marker_and_the_bucket_is_not_empty() {
    for (_dir, engine) in engines().await {
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "empty/sub/",
                b"",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        assert_eq!(keys(&engine, "", None).await, vec!["empty/sub/"]);
        assert_eq!(keys(&engine, "empty/", Some("/")).await, vec!["empty/sub/"]);
        assert!(engine
            .delete_bucket(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                &crate::maintenance::gate::Counted::for_test()
            )
            .await
            .is_err());
        // Deleting a child object must not prune the marker's directory.
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "empty/sub/x.txt",
                b"x",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        engine
            .delete(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "empty/sub/x.txt",
                crate::maintenance::gate::Counted::for_test(),
            )
            .await
            .unwrap();
        assert_eq!(keys(&engine, "", None).await, vec!["empty/sub/"]);
        engine
            .delete(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "empty/sub/",
                crate::maintenance::gate::Counted::for_test(),
            )
            .await
            .unwrap();
        assert!(keys(&engine, "", None).await.is_empty());
        engine
            .delete_bucket(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                &crate::maintenance::gate::Counted::for_test(),
            )
            .await
            .unwrap();
    }
}

/// Only a zero-byte body makes a marker; every other ingest path refuses a
/// marker key, so no data object is ever written under a marker's name.
#[tokio::test]
async fn a_marker_key_with_a_body_is_refused() {
    for (_dir, engine) in engines().await {
        assert!(matches!(
            engine
                .store(
                    crate::maintenance::gate::Admitted::for_test(),
                    "b",
                    "photos/",
                    b"data",
                    None,
                    Default::default()
                )
                .await,
            Err(EngineError::KeyRefused(_))
        ));
        let relay = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(relay.path(), b"data").unwrap();
        assert!(matches!(
            engine
                .store_passthrough_relayed_parts_with_multipart_etag(
                    &engine
                        .lock_object_write(
                            crate::maintenance::gate::Admitted::for_test(),
                            "b",
                            "photos/",
                            crate::types::WriteOrigin::Client
                        )
                        .await,
                    "b",
                    "photos/",
                    &[crate::deltaglider::RelayPart::of_file(relay.path())],
                    4,
                    None,
                    Default::default(),
                    "\"0123456789abcdef0123456789abcdef-1\"".to_string(),
                )
                .await,
            Err(EngineError::KeyRefused(_))
        ));
        assert!(keys(&engine, "", None).await.is_empty());
    }
}

/// A marker PUT goes through `validated_key`, not the ingest gate, so a
/// zero-byte `PUT` writes into the reserved `.dg/facts/` namespace, which
/// `validate_ingest` refuses for every data PUT.
#[tokio::test]
async fn review3_a_marker_put_passes_the_ingest_gate() {
    for (_dir, engine) in engines().await {
        for key in [".dg/facts/x/"] {
            let err = engine
                .store(
                    crate::maintenance::gate::Admitted::for_test(),
                    "b",
                    key,
                    b"",
                    None,
                    Default::default(),
                )
                .await
                .err();
            assert!(
                matches!(err, Some(EngineError::KeyRefused(_))),
                "PUT {key} (empty body) must be refused like a data PUT, got {err:?}"
            );
        }
    }
}

/// B004: an empty delimiter (`delimiter=`, sent by mc, rclone and restic) is
/// no delimiter, as on AWS. It must not collapse every key into one
/// CommonPrefix.
#[tokio::test]
async fn an_empty_delimiter_is_no_delimiter() {
    for (_dir, engine) in engines().await {
        for key in ["a/b.txt", "c.txt"] {
            engine
                .store(
                    crate::maintenance::gate::Admitted::for_test(),
                    "b",
                    key,
                    b"x",
                    None,
                    Default::default(),
                )
                .await
                .unwrap();
        }
        assert_eq!(
            keys(&engine, "", Some("")).await,
            keys(&engine, "", None).await
        );
        assert_eq!(
            keys(&engine, "a/", Some("")).await,
            keys(&engine, "a/", None).await
        );
    }
}

/// The caller of a multipart Complete learns that the write committed from
/// the engine (the commit flag of its `ObjectWriteGuard`): every store path of a Complete notes it,
/// on a plain and on an encrypting backend. A path that lost the signal
/// would let a panic after the commit roll back a stored object.
#[tokio::test]
async fn every_multipart_store_path_notes_its_commit() {
    use std::sync::atomic::Ordering;
    for (_dir, engine) in engines().await {
        for (key, via_delta_store) in [
            ("img/a.jpg", false),
            ("rel/b.zip", true),
            ("rel/c.zip", false),
        ] {
            let relay = tempfile::NamedTempFile::new().unwrap();
            std::fs::write(relay.path(), b"multipart body").unwrap();
            let parts = [crate::deltaglider::RelayPart::of_file(relay.path())];
            let lock = engine
                .lock_object_write(
                    crate::maintenance::gate::Admitted::for_test(),
                    "b",
                    key,
                    crate::types::WriteOrigin::Client,
                )
                .await;
            let flag = lock.commit_flag();
            let mpe = "\"0123456789abcdef0123456789abcdef-1\"".to_string();
            let stored = async {
                if via_delta_store {
                    engine
                        .store_relayed_parts_delta_with_multipart_etag(
                            &lock,
                            "b",
                            key,
                            &parts,
                            14,
                            None,
                            Default::default(),
                            mpe.clone(),
                        )
                        .await
                } else {
                    engine
                        .store_passthrough_relayed_parts_with_multipart_etag(
                            &lock,
                            "b",
                            key,
                            &parts,
                            14,
                            None,
                            Default::default(),
                            mpe.clone(),
                        )
                        .await
                }
            }
            .await;
            drop(lock);
            stored.unwrap();
            assert!(
                flag.load(Ordering::SeqCst),
                "{key}: the commit was not noted"
            );
        }
    }
}

/// A store that runs in a task of its own still sets the commit flag: the
/// flag lives in the guard, not in the task that started the store (a
/// task-local did not cross `tokio::spawn`, and a Complete then rolled back
/// an object it had stored).
#[tokio::test]
async fn a_store_in_a_spawned_task_sets_the_commit_flag() {
    for (_dir, engine) in engines().await {
        let engine = Arc::new(engine);
        let relay = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(relay.path(), b"multipart body").unwrap();
        let path = relay.path().to_path_buf();
        let lock = engine
            .lock_object_write(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "img/s.jpg",
                crate::types::WriteOrigin::Client,
            )
            .await;
        let flag = lock.commit_flag();
        assert!(!flag.load(std::sync::atomic::Ordering::SeqCst));
        let task_engine = engine.clone();
        let lock = tokio::spawn(async move {
            let parts = [crate::deltaglider::RelayPart::of_file(&path)];
            task_engine
                .store_passthrough_relayed_parts_with_multipart_etag(
                    &lock,
                    "b",
                    "img/s.jpg",
                    &parts,
                    14,
                    None,
                    Default::default(),
                    "\"0123456789abcdef0123456789abcdef-1\"".to_string(),
                )
                .await
                .unwrap();
            lock
        })
        .await
        .unwrap();
        assert!(
            flag.load(std::sync::atomic::Ordering::SeqCst),
            "the commit of a spawned store was lost"
        );
        drop(lock);
    }
}
