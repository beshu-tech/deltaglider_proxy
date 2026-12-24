// SPDX-License-Identifier: BUSL-1.1

//! Unit tests of the filesystem backend.

use super::*;
use crate::storage::StorageBackendExt;

#[cfg(test)]
mod backend_tests {
    //! Unit tests for the filesystem backend guards that don't need a
    //! running proxy. Integration tests live in
    //! `tests/bucket_existence_test.rs`.
    use super::*;
    use crate::types::FileMetadata;

    /// Build a minimal FileMetadata for testing the put_* paths. The
    /// content is never read because put_* should fail before touching it.
    /// The pending set is process-wide: tests that assert on it or flush
    /// it run one at a time.
    static PENDING_TESTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    fn dummy_metadata(filename: &str) -> FileMetadata {
        FileMetadata::new_passthrough(
            filename.to_string(),
            "0".repeat(64), // sha256 hex
            "0".repeat(32), // md5 hex
            0,
            None,
        )
    }

    /// Direct StorageBackend test: put_passthrough to a missing bucket
    /// must fail with BucketNotFound, NOT silently create a bucket root.
    #[tokio::test]
    async fn test_require_bucket_exists_rejects_put_passthrough() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .expect("new backend");

        // Attempt to write without ever calling create_bucket.
        let err = backend
            .put_passthrough(
                "missing-bucket",
                "prefix",
                "file.bin",
                bytes::Bytes::from_static(b"payload"),
                &dummy_metadata("file.bin"),
            )
            .await
            .expect_err("must refuse");

        match err {
            StorageError::BucketNotFound(b) => assert_eq!(b, "missing-bucket"),
            other => panic!("expected BucketNotFound, got {:?}", other),
        }

        // The bucket directory must NOT have been created.
        assert!(
            !tmp.path().join("missing-bucket").exists(),
            "put_passthrough must not create the bucket root on failure"
        );
    }

    /// Same guard covers put_delta.
    #[tokio::test]
    async fn test_require_bucket_exists_rejects_put_delta() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .expect("new backend");

        let err = backend
            .put_delta(
                "ghost",
                "ns",
                "f.delta",
                crate::storage::PutBody::Bytes(bytes::Bytes::from_static(b"x").into()),
                &dummy_metadata("f.delta"),
                crate::deltaglider::RefWriteProof::for_tests(),
            )
            .await
            .expect_err("must refuse");

        assert!(matches!(err, StorageError::BucketNotFound(_)));
        assert!(!tmp.path().join("ghost").exists());
    }

    /// Same guard covers put_reference.
    /// #63: a bucket DECLARED in config is pre-created at startup via
    /// ensure_declared_bucket, so its first write no longer 404s. This is
    /// declared intent only — the write path itself still refuses to create a
    /// bucket implicitly (test_require_bucket_exists_rejects_put_reference).
    #[tokio::test]
    async fn test_ensure_declared_bucket_creates_dir_then_write_succeeds() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .expect("new backend");

        // Before: writing to an undeclared bucket 404s.
        assert!(matches!(
            backend
                .put_reference(
                    "declared",
                    "ns",
                    bytes::Bytes::from_static(b"x"),
                    &dummy_metadata("reference.bin"),
                    crate::deltaglider::RefWriteProof::for_tests()
                )
                .await,
            Err(StorageError::BucketNotFound(_))
        ));

        // Declare it (what startup does for each storage.buckets entry).
        backend
            .ensure_declared_bucket("declared")
            .await
            .expect("ensure_declared_bucket");
        assert!(tmp.path().join("declared").is_dir());

        // Now the first write succeeds — no explicit CreateBucket needed.
        backend
            .put_reference(
                "declared",
                "ns",
                bytes::Bytes::from_static(b"x"),
                &dummy_metadata("reference.bin"),
                crate::deltaglider::RefWriteProof::for_tests(),
            )
            .await
            .expect("write into declared bucket");

        // Idempotent: a second call is fine.
        backend
            .ensure_declared_bucket("declared")
            .await
            .expect("idempotent");
    }

    #[tokio::test]
    async fn test_require_bucket_exists_rejects_put_reference() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .expect("new backend");

        let err = backend
            .put_reference(
                "ghost",
                "ns",
                bytes::Bytes::from_static(b"ref"),
                &dummy_metadata("reference.bin"),
                crate::deltaglider::RefWriteProof::for_tests(),
            )
            .await
            .expect_err("must refuse");

        assert!(matches!(err, StorageError::BucketNotFound(_)));
        assert!(!tmp.path().join("ghost").exists());
    }

    /// C-P0-1 regression: `ensure_dir` must NOT silently recreate the
    /// bucket root if a parallel `delete_bucket` removed it between
    /// `require_bucket_exists` and the actual write. Pre-fix,
    /// `ensure_dir` called `fs::create_dir_all(parent)` which happily
    /// resurrected `<root>/<bucket>/...` and the operator's deletion
    /// was silently undone.
    ///
    /// We exercise the race directly: create the bucket, remove it
    /// behind the backend's back, then call a put_* path. The
    /// `require_bucket_exists` precheck catches some races (race-A:
    /// delete BEFORE precheck), but here we simulate race-B: delete
    /// AFTER precheck. The check happens at the start of `put_*`; we
    /// run delete *after* `require_bucket_exists` would have passed.
    /// In practice the first race window is precheck → ensure_dir; the
    /// second is ensure_dir → atomic_write_with_metadata. This test
    /// pins the precheck → ensure_dir window.
    #[tokio::test]
    async fn test_ensure_dir_does_not_resurrect_deleted_bucket() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .expect("new backend");
        backend.create_bucket("racy").await.expect("create bucket");

        // Simulate: between require_bucket_exists and the write, the
        // bucket dir disappears. We can do that by removing it
        // directly with std::fs (the backend doesn't know).
        std::fs::remove_dir_all(tmp.path().join("racy")).unwrap();

        // Now put_passthrough — `require_bucket_exists` will catch this
        // because it's the first thing it checks. So this path proves
        // race-A is closed.
        let err = backend
            .put_passthrough(
                "racy",
                "ns",
                "f.bin",
                bytes::Bytes::from_static(b"payload"),
                &dummy_metadata("f.bin"),
            )
            .await
            .expect_err("must refuse");
        assert!(matches!(err, StorageError::BucketNotFound(_)));
        assert!(
            !tmp.path().join("racy").exists(),
            "must not have resurrected the bucket"
        );
    }

    /// Direct unit test of `ensure_dir`: when the bucket root is
    /// missing, even if something else points us at a path inside the
    /// bucket subtree, we must NOT create the bucket root. Pre-fix the
    /// `create_dir_all(parent)` path would happily build the whole
    /// tree from root downward.
    #[tokio::test]
    async fn test_ensure_dir_refuses_when_bucket_missing() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .expect("new backend");

        let bogus_path = tmp
            .path()
            .join("phantom-bucket")
            .join("deltaspaces")
            .join("p")
            .join("file.bin");
        // `ensure_dir` does no I/O; the write's temp file makes the folder.
        let err = backend
            .served_now()
            .ensure_dir("phantom-bucket", &bogus_path)
            .expect("no I/O")
            .temp()
            .expect_err("must refuse to create dirs in a missing bucket");

        match err {
            StorageError::BucketNotFound(b) => assert_eq!(b, "phantom-bucket"),
            other => panic!("expected BucketNotFound, got {:?}", other),
        }
        assert!(
            !tmp.path().join("phantom-bucket").exists(),
            "ensure_dir must not silently materialise the bucket root"
        );
    }

    /// Same guard covers put_passthrough_chunked.
    #[tokio::test]
    async fn test_require_bucket_exists_rejects_put_passthrough_chunked() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .expect("new backend");

        let chunks = vec![Bytes::from_static(b"hello"), Bytes::from_static(b"world")];
        let err = backend
            .put_passthrough_chunked(
                "ghost",
                "ns",
                "chunky.bin",
                &chunks,
                &dummy_metadata("chunky.bin"),
            )
            .await
            .expect_err("must refuse");

        assert!(matches!(err, StorageError::BucketNotFound(_)));
        assert!(!tmp.path().join("ghost").exists());
    }

    /// After create_bucket, put_passthrough should succeed.
    #[tokio::test]
    async fn test_put_after_create_bucket_succeeds() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .expect("new backend");

        backend.create_bucket("real-bucket").await.expect("create");

        backend
            .put_passthrough(
                "real-bucket",
                "",
                "file.bin",
                bytes::Bytes::from_static(b"payload"),
                &dummy_metadata("file.bin"),
            )
            .await
            .expect("put after create should succeed");

        // File is under deltaspaces/ inside the bucket dir.
        assert!(tmp
            .path()
            .join("real-bucket")
            .join("deltaspaces")
            .join("file.bin")
            .exists());
    }

    #[tokio::test]
    async fn test_delete_delta_prunes_empty_nested_prefix_dirs() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .expect("new backend");
        backend.create_bucket("bucket").await.expect("create");

        backend
            .put_delta(
                "bucket",
                "a/b",
                "file.bin",
                crate::storage::PutBody::Bytes(bytes::Bytes::from_static(b"delta").into()),
                &dummy_metadata("file.bin"),
                crate::deltaglider::RefWriteProof::for_tests(),
            )
            .await
            .expect("put delta");
        backend
            .delete_delta("bucket", "a/b", "file.bin")
            .await
            .expect("delete delta");

        assert!(!tmp
            .path()
            .join("bucket")
            .join("deltaspaces")
            .join("a")
            .exists());
        assert!(tmp.path().join("bucket").join("deltaspaces").exists());
    }

    #[tokio::test]
    async fn test_delete_reference_prunes_reference_only_prefix_dirs() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .expect("new backend");
        backend.create_bucket("bucket").await.expect("create");
        let meta = FileMetadata::new_reference(
            "reference.bin".into(),
            "source.bin".into(),
            "0".repeat(64),
            "0".repeat(32),
            3,
            None,
        );

        backend
            .put_reference(
                "bucket",
                "only/ref",
                bytes::Bytes::from_static(b"ref"),
                &meta,
                crate::deltaglider::RefWriteProof::for_tests(),
            )
            .await
            .expect("put reference");
        backend
            .delete_reference(
                "bucket",
                "only/ref",
                crate::deltaglider::RefWriteProof::for_tests(),
            )
            .await
            .expect("delete reference");

        assert!(!tmp
            .path()
            .join("bucket")
            .join("deltaspaces")
            .join("only")
            .exists());
    }

    /// S3 prefixes are strings, not directories: a prefix that ends inside a
    /// name (`n`, `nightly/pg`) must still match the keys below it.
    #[tokio::test]
    async fn test_bulk_list_matches_prefixes_that_end_inside_a_name() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .expect("new backend");
        backend.create_bucket("bucket").await.expect("create");
        for (prefix, name) in [("nightly", "pg-01.sql"), ("", "notes.txt"), ("", "top.txt")] {
            let meta =
                FileMetadata::new_passthrough(name.into(), "0".repeat(64), "0".repeat(32), 3, None);
            backend
                .put_passthrough(
                    "bucket",
                    prefix,
                    name,
                    bytes::Bytes::from_static(b"abc"),
                    &meta,
                )
                .await
                .expect("put");
        }

        let keys = |listed: Vec<(String, FileMetadata)>| {
            let mut k: Vec<String> = listed.into_iter().map(|(k, _)| k).collect();
            k.sort();
            k
        };
        let list = |p: &'static str| {
            let backend = &backend;
            async move { backend.bulk_list_objects("bucket", p).await.expect("list") }
        };
        // Callers filter by prefix; the backend must not drop matching keys.
        let n = keys(list("n").await);
        assert!(n.contains(&"nightly/pg-01.sql".to_string()), "{n:?}");
        assert!(n.contains(&"notes.txt".to_string()), "{n:?}");
        let pg = keys(list("nightly/pg").await);
        assert!(pg.contains(&"nightly/pg-01.sql".to_string()), "{pg:?}");
        assert!(keys(list("nightly/x").await)
            .iter()
            .all(|k| !k.starts_with("nightly/x")));
        assert!(keys(list("missing/").await).is_empty());
    }

    /// The folder-size scan reads baselines from the same walk as the
    /// objects (no per-folder lookup), with the same prefix rule.
    #[tokio::test]
    async fn bulk_listing_reports_baselines_with_the_object_prefix_rule() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .expect("new backend");
        backend.create_bucket("bucket").await.expect("create");
        let meta = FileMetadata::new_reference(
            "reference.bin".into(),
            "source.bin".into(),
            "0".repeat(64),
            "0".repeat(32),
            3,
            None,
        );
        for ds in ["fw/v1", "fw2", "other"] {
            backend
                .put_reference(
                    "bucket",
                    ds,
                    bytes::Bytes::from_static(b"ref"),
                    &meta,
                    crate::deltaglider::RefWriteProof::for_tests(),
                )
                .await
                .expect("put reference");
        }
        let listing = backend
            .bulk_list_objects_with_baselines("bucket", "fw", None, None)
            .await
            .expect("list");
        let mut keys: Vec<(String, u64)> = listing.baselines;
        keys.sort();
        assert_eq!(
            keys,
            [
                ("fw/v1/reference.bin".to_string(), 3),
                ("fw2/reference.bin".to_string(), 3)
            ]
        );
        assert!(listing.objects.is_empty(), "a baseline is never an object");
    }

    #[tokio::test]
    async fn test_delegated_list_hides_empty_and_reference_only_prefixes() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .expect("new backend");
        backend.create_bucket("bucket").await.expect("create");
        fs::create_dir_all(
            tmp.path()
                .join("bucket")
                .join("deltaspaces")
                .join("empty/child"),
        )
        .await
        .expect("create empty prefix");
        let meta = FileMetadata::new_reference(
            "reference.bin".into(),
            "source.bin".into(),
            "0".repeat(64),
            "0".repeat(32),
            3,
            None,
        );
        backend
            .put_reference(
                "bucket",
                "ghost",
                bytes::Bytes::from_static(b"ref"),
                &meta,
                crate::deltaglider::RefWriteProof::for_tests(),
            )
            .await
            .expect("put reference");

        let listed = backend
            .list_objects_delegated("bucket", "", Some("/"), 100, None)
            .await
            .expect("list")
            .expect("delegated");

        assert!(listed.objects.is_empty());
        assert!(listed.common_prefixes.is_empty());
    }

    /// Dot-DIRS with real content are legitimate user prefixes and must show up
    /// in delimiter listings (S3-backend + flat-listing parity). Only `.dg` is
    /// internal; dot-FILES remain hidden (atomic-write temp namespace).
    /// The OS path join resolves `.`/`..`/empty segments, so every path this
    /// backend builds — object reads and writes, raw delta/reference writes,
    /// and listings — refuses them instead of reaching another key's file.
    #[tokio::test]
    async fn aliasing_key_segments_are_refused_on_every_path() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .expect("new backend");
        backend.create_bucket("bucket").await.expect("create");
        backend
            .put_passthrough(
                "bucket",
                "a",
                "secret.txt",
                bytes::Bytes::from_static(b"s"),
                &dummy_metadata("secret.txt"),
            )
            .await
            .expect("put");
        fn invalid<T>(r: Result<T, StorageError>) -> bool {
            matches!(r, Err(StorageError::InvalidKey(_)))
        }
        for prefix in ["a/.", "./a", "a/", "a/..", "x/../a"] {
            assert!(
                invalid(
                    backend
                        .get_passthrough_metadata("bucket", prefix, "secret.txt")
                        .await
                ),
                "read through {prefix:?}"
            );
            assert!(
                invalid(
                    backend
                        .put_delta(
                            "bucket",
                            prefix,
                            "x.zip",
                            crate::storage::PutBody::Bytes(bytes::Bytes::from_static(b"d").into()),
                            &dummy_metadata("x.zip"),
                            crate::deltaglider::RefWriteProof::for_tests()
                        )
                        .await
                ),
                "raw delta write through {prefix:?}"
            );
        }
        for filename in [".", ".."] {
            assert!(invalid(
                backend
                    .get_passthrough_metadata("bucket", "a", filename)
                    .await
            ));
        }
        for prefix in ["a/./", "a//", "./a/", "a/./s"] {
            assert!(
                invalid(
                    backend
                        .list_objects_delegated("bucket", prefix, Some("/"), 100, None)
                        .await
                ),
                "delimited list of {prefix:?}"
            );
        }
        for prefix in ["a/./", "./a/", "a//", "a/./s"] {
            assert!(
                invalid(backend.bulk_list_objects("bucket", prefix).await),
                "bulk list of {prefix:?}"
            );
        }
        // Plain and dot-leading names stay valid.
        assert!(backend
            .get_passthrough_metadata("bucket", "a", "secret.txt")
            .await
            .is_ok());
        assert!(backend
            .list_objects_delegated("bucket", "a/.hid", Some("/"), 100, None)
            .await
            .is_ok());
        assert!(backend.bulk_list_objects("bucket", "a/").await.is_ok());
    }

    /// The boot sweep deletes `.dg-tmp.*` files that are old enough. That is
    /// safe only because no client can store a key with such a file name: the backend refuses it on every write path (passthrough
    /// and delta-eligible names alike).
    #[tokio::test]
    async fn a_key_with_a_temp_file_name_is_refused() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .expect("new backend");
        backend.create_bucket("bucket").await.expect("create");
        for filename in [".dg-tmp.x", ".dg-tmp.x.zip"] {
            let put = backend
                .put_passthrough(
                    "bucket",
                    "a",
                    filename,
                    bytes::Bytes::from_static(b"x"),
                    &dummy_metadata(filename),
                )
                .await;
            assert!(
                matches!(put, Err(StorageError::InvalidKey(_))),
                "passthrough {filename}: {put:?}"
            );
        }
        let delta = backend
            .put_delta(
                "bucket",
                "a",
                ".dg-tmp.x.zip",
                crate::storage::traits::PutBody::Bytes(bytes::Bytes::from_static(b"d").into()),
                &dummy_metadata(".dg-tmp.x.zip"),
                crate::deltaglider::RefWriteProof::for_tests(),
            )
            .await;
        assert!(
            matches!(delta, Err(StorageError::InvalidKey(_))),
            "delta: {delta:?}"
        );
        assert!(!tmp.path().join("bucket/a").exists(), "nothing was written");
    }

    #[tokio::test]
    async fn test_delegated_list_shows_dot_dirs_hides_dg_and_temp_files() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .expect("new backend");
        backend.create_bucket("bucket").await.expect("create");

        backend
            .put_passthrough(
                "bucket",
                ".well-known",
                "cert.txt",
                bytes::Bytes::from_static(b"pem"),
                &dummy_metadata("cert.txt"),
            )
            .await
            .expect("put dot-dir object");
        backend
            .put_passthrough(
                "bucket",
                "",
                "top.txt",
                bytes::Bytes::from_static(b"x"),
                &dummy_metadata("top.txt"),
            )
            .await
            .expect("put root object");
        // Internal residue at the bucket root: a `.dg` dir and a temp file.
        let ds = tmp.path().join("bucket").join("deltaspaces");
        fs::create_dir_all(ds.join(".dg")).await.expect("mk .dg");
        fs::write(ds.join(".dg").join("reference.bin"), b"ref")
            .await
            .expect("write ref");
        fs::write(ds.join(".dg-tmp.upload"), b"partial")
            .await
            .expect("write temp");

        let listed = backend
            .list_objects_delegated("bucket", "", Some("/"), 100, None)
            .await
            .expect("list")
            .expect("delegated");

        assert_eq!(
            listed.common_prefixes,
            vec![".well-known/".to_string()],
            "dot-dir with data must list; .dg must stay hidden"
        );
        let keys: Vec<&str> = listed.objects.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, vec!["top.txt"], "temp files must stay hidden");

        // And the dot-dir's own level lists its content.
        let inner = backend
            .list_objects_delegated("bucket", ".well-known/", Some("/"), 100, None)
            .await
            .expect("list inner")
            .expect("delegated inner");
        let inner_keys: Vec<&str> = inner.objects.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(inner_keys, vec![".well-known/cert.txt"]);
    }

    /// The storage keeps a reference.bin: only the engine deletes one,
    /// under its deltaspace lock (a PUT in flight may encode against it).
    /// Temp files and empty folders go.
    #[tokio::test]
    async fn test_delete_bucket_keeps_a_reference_and_removes_empty_dirs() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .expect("new backend");
        backend.create_bucket("bucket").await.expect("create");
        let meta = FileMetadata::new_reference(
            "reference.bin".into(),
            "source.bin".into(),
            "0".repeat(64),
            "0".repeat(32),
            3,
            None,
        );
        backend
            .put_reference(
                "bucket",
                "ghost",
                bytes::Bytes::from_static(b"ref"),
                &meta,
                crate::deltaglider::RefWriteProof::for_tests(),
            )
            .await
            .expect("put reference");
        let hidden = tmp
            .path()
            .join("bucket")
            .join("deltaspaces")
            .join("ghost")
            .join(".dg-tmp.St4le0");
        fs::write(hidden, b"tmp").await.expect("write hidden");
        fs::create_dir_all(
            tmp.path()
                .join("bucket")
                .join("deltaspaces")
                .join("empty/child"),
        )
        .await
        .expect("create empty prefix");

        let kept = backend.delete_bucket("bucket").await;
        assert!(
            matches!(kept, Err(StorageError::BucketNotEmpty(_))),
            "{kept:?}"
        );
        assert!(backend.has_reference("bucket", "ghost").await.unwrap());
        backend
            .delete_reference(
                "bucket",
                "ghost",
                crate::deltaglider::RefWriteProof::for_tests(),
            )
            .await
            .expect("delete reference");
        backend
            .delete_bucket("bucket")
            .await
            .expect("delete bucket");
        assert!(!tmp.path().join("bucket").exists());
    }

    /// S-P1-3 regression: zero-byte unmanaged files get the canonical
    /// empty-content MD5, NOT an empty string.
    #[test]
    fn unmanaged_etag_zero_size_is_canonical_empty_md5() {
        let mtime = chrono::Utc::now();
        assert_eq!(
            synthesise_unmanaged_etag(0, &mtime),
            "d41d8cd98f00b204e9800998ecf8427e",
            "empty unmanaged files must map to the canonical empty MD5"
        );
    }

    /// Pre-fix this test would have asserted `etag() == "\""` because
    /// `md5 = String::new()` rendered as a quoted empty string.
    /// Post-fix: stable, non-empty, hex-32 — looks like a real ETag
    /// to SDK consumers.
    #[test]
    fn unmanaged_etag_nonempty_is_stable_hex32() {
        let mtime = chrono::Utc::now();
        let a = synthesise_unmanaged_etag(1024, &mtime);
        let b = synthesise_unmanaged_etag(1024, &mtime);
        assert_eq!(a, b, "same (size, mtime) must produce same etag");
        assert_eq!(a.len(), 32, "must be hex-32 like a real MD5");
        assert!(
            a.chars().all(|c| c.is_ascii_hexdigit()),
            "must be valid hex"
        );
        assert_ne!(
            a, "d41d8cd98f00b204e9800998ecf8427e",
            "non-empty file must NOT collide with the empty-MD5 sentinel"
        );
    }

    /// Any change to size or mtime invalidates the etag — that's the
    /// property change-detection clients rely on.
    #[test]
    fn unmanaged_etag_size_change_invalidates() {
        let mtime = chrono::Utc::now();
        let a = synthesise_unmanaged_etag(1024, &mtime);
        let b = synthesise_unmanaged_etag(1025, &mtime);
        assert_ne!(a, b);
    }

    #[test]
    fn unmanaged_etag_mtime_change_invalidates() {
        let now = chrono::Utc::now();
        let later = now + chrono::Duration::seconds(1);
        let a = synthesise_unmanaged_etag(1024, &now);
        let b = synthesise_unmanaged_etag(1024, &later);
        assert_ne!(a, b);
    }

    #[tokio::test]
    async fn test_delete_bucket_removes_root_internal_residue() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .expect("new backend");
        backend.create_bucket("bucket").await.expect("create");

        let bucket_dir = tmp.path().join("bucket");
        fs::write(bucket_dir.join(".tmp-lock"), b"stale")
            .await
            .unwrap();
        fs::create_dir_all(bucket_dir.join("tmp-work/subdir"))
            .await
            .expect("create tmp dir");
        fs::write(bucket_dir.join("tmp-work/subdir/cache.bin"), b"stale")
            .await
            .expect("write tmp payload");

        backend
            .delete_bucket("bucket")
            .await
            .expect("delete bucket with root residue");
        assert!(!tmp.path().join("bucket").exists());
    }

    #[tokio::test]
    async fn test_delete_bucket_rejects_visible_data() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .expect("new backend");
        backend.create_bucket("bucket").await.expect("create");
        backend
            .put_passthrough(
                "bucket",
                "visible",
                "file.bin",
                bytes::Bytes::from_static(b"payload"),
                &dummy_metadata("file.bin"),
            )
            .await
            .expect("put passthrough");
        let meta = FileMetadata::new_reference(
            "reference.bin".into(),
            "source.bin".into(),
            "0".repeat(64),
            "0".repeat(32),
            3,
            None,
        );
        backend
            .put_reference(
                "bucket",
                "visible",
                bytes::Bytes::from_static(b"ref"),
                &meta,
                crate::deltaglider::RefWriteProof::for_tests(),
            )
            .await
            .expect("put reference");

        let err = backend
            .delete_bucket("bucket")
            .await
            .expect_err("non-empty bucket must be rejected");

        assert!(matches!(err, StorageError::BucketNotEmpty(_)));
        assert!(tmp.path().join("bucket").exists());
        assert!(tmp
            .path()
            .join("bucket")
            .join("deltaspaces")
            .join("visible")
            .join("reference.bin")
            .exists());
    }

    #[tokio::test]
    async fn get_reference_to_file_is_byte_identical() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .expect("new backend");
        backend.create_bucket("bucket").await.expect("create");
        let payload: Vec<u8> = (0..50_000u32).flat_map(|n| n.to_le_bytes()).collect();
        let meta = FileMetadata::new_reference(
            "reference.bin".into(),
            "source.bin".into(),
            "0".repeat(64),
            "0".repeat(32),
            payload.len() as u64,
            None,
        );
        backend
            .put_reference(
                "bucket",
                "deltas",
                bytes::Bytes::copy_from_slice(&payload),
                &meta,
                crate::deltaglider::RefWriteProof::for_tests(),
            )
            .await
            .expect("put reference");

        let dest = tmp.path().join("spool_ref.bin");
        let n = backend
            .get_reference_to_file("bucket", "deltas", &dest)
            .await
            .expect("reference to file");
        assert_eq!(n, payload.len() as u64);
        let back = fs::read(&dest).await.expect("read dest");
        assert_eq!(
            back, payload,
            "materialised reference must be byte-identical"
        );

        // dest pre-existing (e.g. a pre-created spool temp) must be overwritten,
        // not error.
        let n2 = backend
            .get_reference_to_file("bucket", "deltas", &dest)
            .await
            .expect("reference to file over existing dest");
        assert_eq!(n2, payload.len() as u64);

        // Missing reference → NotFound (not a silent empty file).
        let err = backend
            .get_reference_to_file("bucket", "absent", &dest)
            .await
            .expect_err("missing reference must error");
        assert!(matches!(err, StorageError::NotFound(_)));
    }

    fn spool_of(tmp: &tempfile::TempDir) -> crate::deltaglider::spool::SpoolDir {
        crate::deltaglider::spool::SpoolDir::new(tmp.path().join("spool"), 64 << 20).unwrap()
    }

    fn unheld(
        sd: &crate::deltaglider::spool::SpoolDir,
    ) -> crate::deltaglider::spool::SpoolBudget<'_> {
        crate::deltaglider::spool::SpoolBudget::new(sd, None, None)
    }

    fn ref_meta(len: usize) -> FileMetadata {
        FileMetadata::new_reference(
            "reference.bin".into(),
            "source.bin".into(),
            "0".repeat(64),
            "0".repeat(32),
            len as u64,
            None,
        )
    }

    /// D2: a failed replace must leave the old reference intact. Before, the
    /// old file was deleted first, then the copy failed (or stopped short on
    /// a full disk across filesystems) and the deltaspace lost its baseline.
    #[tokio::test]
    async fn put_reference_from_file_failure_keeps_old_reference() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .expect("new backend");
        backend.create_bucket("bucket").await.expect("create");
        backend
            .put_reference(
                "bucket",
                "d",
                bytes::Bytes::from_static(b"old-baseline"),
                &ref_meta(12),
                crate::deltaglider::RefWriteProof::for_tests(),
            )
            .await
            .expect("put reference");
        let missing = tmp.path().join("no-such-spool-file");
        backend
            .put_reference_from_file(
                "bucket",
                "d",
                &missing,
                &ref_meta(3),
                unheld(&spool_of(&tmp)),
                crate::deltaglider::RefWriteProof::for_tests(),
            )
            .await
            .expect_err("unreadable source must fail");
        assert_eq!(
            backend
                .get_reference("bucket", "d")
                .await
                .expect("still there"),
            b"old-baseline"
        );
    }

    /// D2: the stored reference must be its own file. A hardlink shared the
    /// inode with the source, so a later write to the source (or the xattr
    /// write for the reference) changed both.
    #[tokio::test]
    async fn put_reference_from_file_does_not_share_the_source_inode() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .expect("new backend");
        backend.create_bucket("bucket").await.expect("create");
        let src = tmp.path().join("spool.bin");
        fs::write(&src, b"baseline").await.expect("write src");
        backend
            .put_reference_from_file(
                "bucket",
                "d",
                &src,
                &ref_meta(8),
                unheld(&spool_of(&tmp)),
                crate::deltaglider::RefWriteProof::for_tests(),
            )
            .await
            .expect("put from file");
        // Overwrite the source in place (same inode).
        {
            use std::io::{Seek, Write};
            let mut f = std::fs::OpenOptions::new().write(true).open(&src).unwrap();
            f.seek(std::io::SeekFrom::Start(0)).unwrap();
            f.write_all(b"XXXXXXXX").unwrap();
        }
        assert_eq!(
            backend.get_reference("bucket", "d").await.expect("get"),
            b"baseline"
        );
        assert!(
            xattr::get(&src, xattr_meta::XATTR_NAME).unwrap().is_none(),
            "reference metadata must not land on the source file"
        );
    }

    /// D4: a client key whose file name starts with `.` is a user object.
    /// LIST hid it and DeleteBucket deleted it as temp residue. Only this
    /// backend's own temp files are internal.
    #[tokio::test]
    async fn dot_prefixed_user_objects_are_listed_and_block_delete_bucket() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .expect("new backend");
        backend.create_bucket("bucket").await.expect("create");
        let meta = |name: &str| {
            FileMetadata::new_passthrough(name.into(), "0".repeat(64), "0".repeat(32), 1, None)
        };
        backend
            .put_passthrough(
                "bucket",
                "",
                ".env",
                bytes::Bytes::from_static(b"x"),
                &meta(".env"),
            )
            .await
            .expect("put .env");
        backend
            .put_passthrough(
                "bucket",
                "cfg",
                ".gitignore",
                bytes::Bytes::from_static(b"x"),
                &meta(".gitignore"),
            )
            .await
            .expect("put cfg/.gitignore");
        // Temp residue of an interrupted atomic write.
        let ds = tmp.path().join("bucket").join("deltaspaces");
        fs::write(ds.join("cfg").join(".dg-tmp.Zz99xx"), b"t")
            .await
            .unwrap();

        let mut flat: Vec<String> = backend
            .bulk_list_objects("bucket", "")
            .await
            .unwrap()
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        flat.sort();
        assert_eq!(flat, vec![".env".to_string(), "cfg/.gitignore".to_string()]);

        let delegated = backend
            .list_objects_delegated("bucket", "cfg/", Some("/"), 1000, None)
            .await
            .unwrap()
            .expect("filesystem delegates");
        let keys: Vec<&str> = delegated.objects.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, vec!["cfg/.gitignore"]);

        let err = backend
            .delete_bucket("bucket")
            .await
            .expect_err("dot-file objects are data");
        assert!(matches!(err, StorageError::BucketNotEmpty(_)));
        assert!(ds.join(".env").exists());
        assert!(ds.join("cfg").join(".gitignore").exists());
    }

    #[test]
    fn internal_temp_names() {
        for n in [".dg-tmp.x", ".dg-tmp.Zz99xx"] {
            assert!(is_internal_temp_name(n), "{n}");
        }
        for n in [
            ".tmpAb12Cd",
            ".tmp000000",
            ".env",
            ".gitignore",
            ".tmp",
            ".tmpfile.txt",
            ".tmp-lock",
            "a.tmpAb12Cd",
        ] {
            assert!(!is_internal_temp_name(n), "{n}");
        }
    }

    fn pending_has(path: &Path) -> bool {
        super::PENDING_FSYNC.lock().iter().any(|p| p == path)
    }

    /// Only an object write inside `with_deferred_fsync` defers its fsync;
    /// the flush makes it durable and empties the set. A reference write
    /// in the same scope, and any write outside it, fsync at once.
    #[tokio::test]
    async fn only_scoped_object_writes_defer_their_fsync() {
        let _serial = PENDING_TESTS.lock().await;
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .expect("new backend");
        backend.create_bucket("bucket").await.expect("create");
        let meta = |n: &str| {
            FileMetadata::new_passthrough(n.into(), "0".repeat(64), "0".repeat(32), 1, None)
        };
        let path = |n: &str| {
            backend
                .served_now()
                .passthrough_path("bucket", "d", n)
                .unwrap()
        };

        backend
            .put_passthrough(
                "bucket",
                "d",
                "plain.bin",
                bytes::Bytes::from_static(b"x"),
                &meta("plain.bin"),
            )
            .await
            .unwrap();
        assert!(!pending_has(&path("plain.bin")), "outside the scope: fsync");

        crate::storage::with_deferred_fsync(async {
            backend
                .put_passthrough(
                    "bucket",
                    "d",
                    "copy.bin",
                    bytes::Bytes::from_static(b"x"),
                    &meta("copy.bin"),
                )
                .await
                .unwrap();
            backend
                .put_passthrough_chunked(
                    "bucket",
                    "d",
                    "chunked.bin",
                    &[Bytes::from_static(b"x")],
                    &meta("chunked.bin"),
                )
                .await
                .unwrap();
            backend
                .put_reference(
                    "bucket",
                    "d",
                    bytes::Bytes::from_static(b"ref"),
                    &ref_meta(3),
                    crate::deltaglider::RefWriteProof::for_tests(),
                )
                .await
                .unwrap();
        })
        .await;
        assert!(pending_has(&path("copy.bin")));
        assert!(pending_has(&path("chunked.bin")));
        let reference = backend.served_now().reference_path("bucket", "d").unwrap();
        assert!(
            !pending_has(&reference),
            "a reference write keeps its fsync"
        );

        backend.flush_pending().await.unwrap();
        assert!(!pending_has(&path("copy.bin")));
        assert!(!pending_has(&path("chunked.bin")));
    }

    /// The pending set stays bounded: the write that fills it flushes it.
    #[tokio::test]
    async fn the_pending_fsync_set_is_bounded() {
        let _serial = PENDING_TESTS.lock().await;
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .expect("new backend");
        backend.create_bucket("bucket").await.expect("create");
        crate::storage::with_deferred_fsync(async {
            for i in 0..super::PENDING_FSYNC_MAX + 10 {
                let name = format!("f{i}.bin");
                let meta = FileMetadata::new_passthrough(
                    name.clone(),
                    "0".repeat(64),
                    "0".repeat(32),
                    1,
                    None,
                );
                backend
                    .put_passthrough("bucket", "d", &name, bytes::Bytes::from_static(b"x"), &meta)
                    .await
                    .unwrap();
                assert!(super::PENDING_FSYNC.lock().len() < super::PENDING_FSYNC_MAX);
            }
        })
        .await;
        backend.flush_pending().await.unwrap();
    }

    /// storage-1: a DELETE of the last object of `a/b/c` prunes the empty
    /// ancestors while a PUT into another deltaspace (`a/b`, or the nested
    /// `a/b/c/d`) runs under a different engine lock, between its mkdir
    /// and its temp-file create. The PUT must still succeed.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_prune_never_fails_a_concurrent_put_in_another_deltaspace() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = std::sync::Arc::new(
            FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
                .await
                .expect("new backend"),
        );
        backend.create_bucket("bucket").await.expect("create");
        let meta = dummy_metadata("x.bin");
        let mut failures = Vec::new();
        for i in 0..600 {
            let put_prefix = if i % 2 == 0 { "a/b" } else { "a/b/c/d" };
            backend
                .put_passthrough(
                    "bucket",
                    "a/b/c",
                    "x.bin",
                    bytes::Bytes::from_static(b"x"),
                    &meta,
                )
                .await
                .expect("seed");
            let (b1, b2, m) = (backend.clone(), backend.clone(), meta.clone());
            let del =
                tokio::spawn(
                    async move { b1.delete_passthrough("bucket", "a/b/c", "x.bin").await },
                );
            let put = tokio::spawn(async move {
                b2.put_passthrough(
                    "bucket",
                    put_prefix,
                    "y.bin",
                    bytes::Bytes::from_static(b"y"),
                    &m,
                )
                .await
            });
            del.await.unwrap().expect("delete");
            if let Err(e) = put.await.unwrap() {
                failures.push(format!("{put_prefix}: {e}"));
            }
            let _ = backend
                .delete_passthrough("bucket", put_prefix, "y.bin")
                .await;
        }
        assert!(
            failures.is_empty(),
            "{} failed PUTs, first: {:?}",
            failures.len(),
            failures.first()
        );
    }

    /// storage-12: a write creates its directories only through
    /// `ensure_dir`, which never re-creates a deleted bucket. A
    /// `create_dir_all` in a write path (as `put_reference_from_file` had)
    /// brings back a bucket deleted after `require_bucket_exists`. Only the
    /// adoption of a new backend root may call it.
    #[test]
    fn only_root_adoption_calls_create_dir_all() {
        crate::source_scan::subject::require_defined(
            "only_root_adoption_calls_create_dir_all",
            &["ensure_dir"],
        );
        let prod = [
            crate::source_scan::prod_text(include_str!("mod.rs")),
            crate::source_scan::prod_text(include_str!("write.rs")),
            crate::source_scan::prod_text(include_str!("root.rs")),
        ]
        .concat();
        let calls = prod
            .lines()
            .filter(|l| !l.trim_start().starts_with("//") && l.contains("create_dir_all("))
            .count();
        assert_eq!(
            calls, 1,
            "a write path calls create_dir_all; use ensure_dir"
        );
    }

    /// The backend forwards every trait method that [`Served`] implements:
    /// a method it left out would run the trait default, not the served root.
    #[test]
    fn the_backend_forwards_every_method_of_the_served_root() {
        let prod = crate::source_scan::prod_text(include_str!("mod.rs"));
        let methods = |head: &str| {
            let at = prod.find(head).expect(head);
            let mut depth = 0i32;
            let mut names = std::collections::BTreeSet::new();
            for line in prod[at..].lines() {
                let fn_at = line.trim_start().trim_start_matches("async ");
                if depth == 1 && line.starts_with("    ") && fn_at.starts_with("fn ") {
                    let name = fn_at[3..].split(['(', '<']).next().unwrap();
                    names.insert(name.to_string());
                }
                depth += line.matches('{').count() as i32 - line.matches('}').count() as i32;
                if depth == 0 && !names.is_empty() {
                    break;
                }
            }
            names
        };
        let served = methods("impl StorageBackend for Served {");
        assert!(served.len() > 40, "{served:?}");
        assert_eq!(
            served,
            methods("impl StorageBackend for FilesystemBackend {")
        );
    }

    /// storage-2: a range past the object's end (the caller's size can be
    /// stale) underflowed `end - start + 1` or declared more bytes than the
    /// body has. Out-of-range is `InvalidRange`; an end past the object is
    /// clamped, so the declared length matches the body.
    #[tokio::test]
    async fn range_reads_out_of_bounds_are_an_error_and_ends_are_clamped() {
        use futures::StreamExt;
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .expect("new backend");
        backend.create_bucket("bucket").await.expect("create");
        backend
            .put_passthrough(
                "bucket",
                "p",
                "o.bin",
                bytes::Bytes::from_static(b"0123456789"),
                &dummy_metadata("o.bin"),
            )
            .await
            .unwrap();
        for (start, end) in [(20, 25), (10, 10), (8, 2)] {
            let res = backend
                .open_passthrough_range("bucket", "p", "o.bin", start, end)
                .await;
            assert!(
                matches!(res, Err(StorageError::InvalidRange(_))),
                "({start},{end}) must be InvalidRange"
            );
        }
        let crate::storage::RangeRead { stream, len, .. } = backend
            .open_passthrough_range("bucket", "p", "o.bin", 5, 100)
            .await
            .unwrap();
        let body: Vec<u8> = stream.map(|c| c.unwrap().to_vec()).concat().await;
        assert_eq!((len, body.as_slice()), (5, &b"56789"[..]));
    }

    /// Issue #120: a range read names the file's total length, and the
    /// filesystem keeps no listing tokens.
    #[tokio::test]
    async fn a_range_read_names_the_stored_total() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .expect("new backend");
        backend.create_bucket("bucket").await.expect("create");
        backend
            .put_passthrough(
                "bucket",
                "p",
                "o.bin",
                bytes::Bytes::from_static(b"0123456789"),
                &dummy_metadata("o.bin"),
            )
            .await
            .unwrap();
        let read = backend
            .open_passthrough_range("bucket", "p", "o.bin", 2, 4)
            .await
            .unwrap();
        assert_eq!((read.len, read.stored_total), (3, 10));
        let listed = backend.bulk_list_objects("bucket", "p/").await.unwrap();
        assert_eq!(
            backend.listing_tokens("bucket", &listed).await,
            vec![None; listed.len()]
        );
    }

    /// storage-5: a write is durable only when its directory entry is: the
    /// Sync path fsyncs the parent directory after the rename, and the
    /// deferred path queues the parent for `flush_pending`.
    #[tokio::test]
    async fn a_write_fsyncs_its_parent_directory() {
        let _serial = PENDING_TESTS.lock().await;
        let tmp = tempfile::tempdir().expect("tempdir");
        let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .expect("new backend");
        backend.create_bucket("bucket").await.expect("create");
        let synced = |dir: &Path| super::SYNCED.lock().iter().any(|p| p == dir);

        backend
            .put_passthrough(
                "bucket",
                "s",
                "f.bin",
                bytes::Bytes::from_static(b"x"),
                &dummy_metadata("f.bin"),
            )
            .await
            .unwrap();
        let sync_dir = backend.served_now().deltaspace_dir("bucket", "s").unwrap();
        assert!(synced(&sync_dir), "the Sync path must fsync the parent dir");

        let deferred_dir = backend.served_now().deltaspace_dir("bucket", "d").unwrap();
        crate::storage::with_deferred_fsync(async {
            for name in ["a.bin", "b.bin"] {
                backend
                    .put_passthrough(
                        "bucket",
                        "d",
                        name,
                        bytes::Bytes::from_static(b"x"),
                        &dummy_metadata(name),
                    )
                    .await
                    .unwrap();
            }
        })
        .await;
        let queued = super::PENDING_FSYNC
            .lock()
            .iter()
            .filter(|p| **p == deferred_dir)
            .count();
        // At most once (dedup); a concurrent test's flush may take it early.
        assert!(queued <= 1, "the parent dir is queued once, got {queued}");
        backend.flush_pending().await.unwrap();
        assert!(
            synced(&deferred_dir),
            "flush_pending must fsync the parent dir"
        );
    }
}

/// A listing of a bucket that is not there is `BucketNotFound`, as on the S3 backend, in every listing shape.
#[tokio::test]
async fn a_listing_of_a_missing_bucket_is_bucket_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let fs = FilesystemBackend::new(dir.path().join("data"))
        .await
        .unwrap();
    fs.create_bucket("here").await.unwrap();
    for delimiter in [None, Some("/"), Some("-")] {
        let listed = fs
            .list_objects_delegated("nope", "", delimiter, 100, None)
            .await
            .map(|_| "a listing");
        assert!(
            matches!(listed, Err(StorageError::BucketNotFound(_))),
            "{delimiter:?}: {listed:?}"
        );
        let empty = fs
            .list_objects_delegated("here", "", delimiter, 100, None)
            .await
            .map(|_| "a listing");
        assert!(empty.is_ok(), "an empty bucket lists empty: {empty:?}");
    }
}

/// R3-09: a backend whose data directory is gone is unavailable, never "no such bucket".
#[tokio::test]
async fn a_missing_data_directory_is_unavailable_not_a_missing_bucket() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("data");
    let fs = FilesystemBackend::new(root.clone()).await.unwrap();
    fs.create_bucket("b").await.unwrap();
    assert!(fs.head_bucket("b").await.unwrap());
    assert!(!fs.head_bucket("nope").await.unwrap());
    fs.confirm_reachable("b").await.unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    for bucket in ["b", "nope"] {
        assert!(
            matches!(
                fs.head_bucket(bucket).await,
                Err(StorageError::Unavailable(_))
            ),
            "{bucket}"
        );
        let down = fs.confirm_reachable(bucket).await;
        assert!(
            matches!(down, Err(StorageError::Unavailable(_))),
            "{down:?}"
        );
        let listed = fs
            .list_objects_delegated(bucket, "", Some("/"), 100, None)
            .await;
        let listed = listed.map(|_| "a listing");
        assert!(
            matches!(listed, Err(StorageError::Unavailable(_))),
            "{listed:?}"
        );
        let deleted = fs.delete_bucket(bucket).await;
        assert!(
            matches!(deleted, Err(StorageError::Unavailable(_))),
            "{deleted:?}"
        );
        let put = fs.put_directory_marker(bucket, "d/").await;
        assert!(matches!(put, Err(StorageError::Unavailable(_))), "{put:?}");
        let spaces = fs.list_deltaspaces(bucket).await;
        assert!(
            matches!(spaces, Err(StorageError::Unavailable(_))),
            "{spaces:?}"
        );
        let refs = fs.list_reference_prefixes(bucket, "").await;
        assert!(
            matches!(refs, Err(StorageError::Unavailable(_))),
            "{refs:?}"
        );
    }
    let buckets = fs.list_buckets().await;
    assert!(
        matches!(buckets, Err(StorageError::Unavailable(_))),
        "{buckets:?}"
    );
}

/// R3-09: every walk of a dead root fails; none answers an empty result
/// (a usage scan saved 0 bytes for a backend that was down).
#[tokio::test]
async fn every_walk_of_a_missing_data_directory_fails() {
    use futures::StreamExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("data");
    let fs = FilesystemBackend::new(root.clone()).await.unwrap();
    fs.create_bucket("b").await.unwrap();
    assert!(fs
        .bulk_list_objects_with_baselines("b", "", None, None)
        .await
        .is_ok());
    std::fs::remove_dir_all(&root).unwrap();
    let down = |r: Result<(), StorageError>| matches!(r, Err(StorageError::Unavailable(_)));
    let bulk = fs
        .bulk_list_objects_with_baselines("b", "x/", None, None)
        .await;
    assert!(down(bulk.map(|_| ())), "bulk listing");
    assert!(down(fs.scan_deltaspace("b", "x").await.map(|_| ())), "scan");
    assert!(
        down(fs.holds_only_reference("b", "x").await.map(|_| ())),
        "reference"
    );
    let refs = match fs.list_reference_prefix_stream("b", "").await {
        Ok(mut stream) => stream.next().await.unwrap_or(Ok(String::new())).map(|_| ()),
        Err(e) => Err(e),
    };
    assert!(down(refs), "reference stream");
    assert!(down(fs.total_size(None).await.map(|_| ())), "total size");
    assert!(
        down(fs.total_size(Some("b")).await.map(|_| ())),
        "bucket size"
    );
}

/// Review B11: a stat error on a bucket or listing directory is an error,
/// never "no bucket" or "no objects". An empty listing made a mirror tool
/// delete every copy; a missing bucket made the router pick another backend.
#[tokio::test]
async fn a_stat_error_never_reads_as_absent() {
    let dir = tempfile::tempdir().unwrap();
    let fs = FilesystemBackend::new(crate::storage::marked_root(dir.path()))
        .await
        .unwrap();
    fs.create_bucket("b").await.unwrap();
    let meta = FileMetadata::new_passthrough("k".into(), "s".into(), "m".into(), 1, None);
    fs.put_passthrough("b", "d", "k", bytes::Bytes::from_static(b"x"), &meta)
        .await
        .unwrap();
    let bucket = fault::fail_io(&dir.path().join("b"), libc::EIO);
    assert!(fs.head_bucket("b").await.is_err());
    assert!(matches!(
        fs.put_passthrough("b", "d", "k2", bytes::Bytes::from_static(b"x"), &meta)
            .await,
        Err(StorageError::Io(_))
    ));
    assert!(fs.delete_bucket("b").await.is_err());
    assert!(bucket.fired() >= 3);
    drop(bucket);
    let listing = fault::fail_io(&dir.path().join("b/deltaspaces"), libc::EIO);
    assert!(fs.bulk_list_objects("b", "").await.is_err());
    assert!(fs.list_deltaspaces("b").await.is_err());
    assert!(fs.list_reference_prefixes("b", "").await.is_err());
    assert!(fs
        .list_objects_delegated("b", "", Some("/"), 1000, None)
        .await
        .is_err());
    drop(listing);
    let object = fault::fail_io(&dir.path().join("b/deltaspaces/d/k"), libc::EIO);
    assert!(matches!(
        fs.get_passthrough("b", "d", "k").await,
        Err(StorageError::Io(_))
    ));
    assert!(fs
        .open_object("b", "d", StoredObject::Passthrough("k"))
        .await
        .is_err());
    // The metadata read goes through the same rule: an error, not absent.
    assert!(matches!(
        fs.get_passthrough_metadata("b", "d", "k").await,
        Err(StorageError::Io(_))
    ));
    drop(object);
    assert_eq!(fs.bulk_list_objects("b", "").await.unwrap().len(), 1);
}

/// One bucket `b` with, under `x/`: a passthrough `a.txt`, a delta
/// `app-2.zip` without its xattr, a delta `app-3.zip` whose xattr names
/// another file (a copy that cloned the source metadata), a delta
/// `app-4.zip` whose xattr is not JSON, and the folder marker `x/`.
async fn listing_fixture() -> (tempfile::TempDir, FilesystemBackend) {
    let dir = tempfile::tempdir().unwrap();
    let fs = FilesystemBackend::new(crate::storage::marked_root(dir.path()))
        .await
        .unwrap();
    fs.create_bucket("b").await.unwrap();
    let pass = FileMetadata::new_passthrough("a.txt".into(), "s".into(), "m".into(), 1, None);
    fs.put_passthrough("b", "x", "a.txt", bytes::Bytes::from_static(b"a"), &pass)
        .await
        .unwrap();
    let delta = |name: &str| {
        FileMetadata::new_delta(
            name.into(),
            "s".into(),
            "m".into(),
            100,
            "x/reference.bin".into(),
            "r".into(),
            3,
            None,
        )
    };
    let proof = crate::deltaglider::RefWriteProof::for_tests();
    for (file, named) in [
        ("app-2.zip", "app-2.zip"),
        ("app-3.zip", "app-1.zip"),
        ("app-4.zip", "app-4.zip"),
    ] {
        fs.put_delta(
            "b",
            "x",
            file,
            crate::storage::PutBody::Bytes(bytes::Bytes::from_static(b"ddd").into()),
            &delta(named),
            proof,
        )
        .await
        .unwrap();
    }
    let deltas = dir.path().join("b/deltaspaces/x");
    xattr::remove(deltas.join("app-2.zip.delta"), xattr_meta::XATTR_NAME).unwrap();
    xattr::set(
        deltas.join("app-4.zip.delta"),
        xattr_meta::XATTR_NAME,
        b"not json {{{",
    )
    .unwrap();
    fs.put_directory_marker("b", "x/").await.unwrap();
    (dir, fs)
}

/// Review D4: both listing forms name each object by its stored file. The
/// flat listing named a delta without an xattr `x/app-2.zip.delta`, and a
/// delta with a cloned xattr by the SOURCE's name.
#[tokio::test]
async fn flat_and_delimited_listings_name_the_same_keys() {
    let (_dir, fs) = listing_fixture().await;
    let flat: std::collections::BTreeSet<String> = fs
        .bulk_list_objects("b", "x/")
        .await
        .unwrap()
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    let delimited: std::collections::BTreeSet<String> = fs
        .list_objects_delegated("b", "x/", Some("/"), 1000, None)
        .await
        .unwrap()
        .unwrap()
        .objects
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    let want: std::collections::BTreeSet<String> =
        ["x/", "x/a.txt", "x/app-2.zip", "x/app-3.zip", "x/app-4.zip"]
            .into_iter()
            .map(String::from)
            .collect();
    assert_eq!(flat, want, "flat listing");
    assert_eq!(delimited, want, "delimited listing");
}

/// Review D3: an object whose metadata cannot be read is still listed
/// (from its stat, as a delta when its name says so), and the deltaspace
/// scan counts it. A listing that dropped it let a mirror tool delete the
/// copies.
#[tokio::test]
async fn list_keeps_an_object_whose_metadata_cannot_be_read() {
    let (_dir, fs) = listing_fixture().await;
    let flat = fs.bulk_list_objects("b", "x/").await.unwrap();
    let (_, meta) = flat.iter().find(|(k, _)| k == "x/app-4.zip").unwrap();
    assert!(meta.is_unresolved_delta_stub(), "{:?}", meta.storage_info);
    assert_eq!(meta.file_size, 3, "the stored size");
    assert_eq!(meta.original_name, "app-4.zip");
    let scan = fs.scan_deltaspace("b", "x").await.unwrap();
    let mut names: Vec<&str> = scan.iter().map(|m| m.original_name.as_str()).collect();
    names.sort();
    assert_eq!(names, ["", "a.txt", "app-2.zip", "app-3.zip", "app-4.zip"]);
}

/// P6.1: a flat page reports the keys it saw in both stored forms (a
/// crash between a write and its other-form DELETE leaves both).
#[tokio::test]
async fn a_flat_page_reports_the_keys_it_saw_in_both_forms() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let backend = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
        .await
        .expect("new backend");
    backend.create_bucket("bucket").await.expect("bucket");
    let dir = tmp.path().join("bucket").join("deltaspaces").join("d");
    std::fs::create_dir_all(&dir).unwrap();
    for name in ["a", "a.delta", "b.delta", "c"] {
        std::fs::write(dir.join(name), b"x").unwrap();
    }
    let listed = backend
        .list_objects_delegated("bucket", "", None, 100, None)
        .await
        .expect("list")
        .expect("delegated");
    let keys: Vec<&str> = listed.objects.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(keys, ["d/a", "d/b", "d/c"]);
    assert_eq!(
        listed.forms,
        crate::storage::ListedForms::Reported {
            ambiguous: vec!["d/a".into()]
        }
    );
}

/// P7.3: the filesystem syscalls of one GET and one PUT.
#[cfg(test)]
mod syscall_cost_tests {
    use super::*;

    fn meta(name: &str) -> FileMetadata {
        FileMetadata::new_passthrough(name.into(), "0".repeat(64), "0".repeat(32), 1, None)
    }

    fn stats_under(root: &Path) -> usize {
        fsio::STATS
            .lock()
            .iter()
            .filter(|p| p.starts_with(root))
            .count()
    }

    fn mkdirs_under(root: &Path) -> usize {
        write::MKDIRS
            .lock()
            .iter()
            .filter(|p| p.starts_with(root))
            .count()
    }

    async fn backend() -> (tempfile::TempDir, FilesystemBackend) {
        let tmp = tempfile::tempdir().unwrap();
        let b = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .unwrap();
        b.create_bucket("releases").await.unwrap();
        (tmp, b)
    }

    /// A GET of a passthrough object HEADs its `.delta` form, which is
    /// absent: the xattr read's ENOENT says so, no stat follows. A file
    /// without the xattr (ENODATA) still falls back to its stat.
    #[tokio::test]
    async fn a_missing_form_costs_no_stat() {
        let (tmp, b) = backend().await;
        b.put_passthrough(
            "releases",
            "p",
            "a.png",
            Bytes::from_static(b"x"),
            &meta("a.png"),
        )
        .await
        .unwrap();
        let before = stats_under(tmp.path());
        let miss = b.get_delta_metadata("releases", "p", "a.png").await;
        assert!(matches!(miss, Err(StorageError::NotFound(_))), "{miss:?}");
        assert_eq!(
            stats_under(tmp.path()) - before,
            0,
            "a missing form was stat'ed"
        );

        // An unmanaged file (no xattr) is described from its stat.
        let plain = tmp.path().join("releases/deltaspaces/p/plain.bin");
        std::fs::write(&plain, b"abc").unwrap();
        let m = b
            .get_passthrough_metadata("releases", "p", "plain.bin")
            .await
            .unwrap();
        assert_eq!(m.file_size, 3);
        // A directory is no object.
        std::fs::create_dir(tmp.path().join("releases/deltaspaces/p/d")).unwrap();
        assert!(matches!(
            b.get_passthrough_metadata("releases", "p", "d").await,
            Err(StorageError::NotFound(_))
        ));
    }

    /// `open_object` reads the metadata from the file it opened: no path
    /// stat, and the bytes and the metadata are one file's.
    #[tokio::test]
    async fn open_object_reads_metadata_from_the_opened_file() {
        use futures::StreamExt;
        let (tmp, b) = backend().await;
        b.put_passthrough(
            "releases",
            "p",
            "a.png",
            Bytes::from_static(b"xyz"),
            &meta("a.png"),
        )
        .await
        .unwrap();
        let before = stats_under(tmp.path());
        let read = b
            .open_object("releases", "p", StoredObject::Passthrough("a.png"))
            .await
            .unwrap();
        let (mut stream, m) = (read.stream, read.metadata);
        assert_eq!(m.original_name, "a.png");
        assert_eq!(read.stored_total, 3);
        assert_eq!(stream.next().await.unwrap().unwrap().as_ref(), b"xyz");
        assert_eq!(stats_under(tmp.path()) - before, 0);
        // Unmanaged and missing files keep their answers.
        std::fs::write(tmp.path().join("releases/deltaspaces/p/plain.bin"), b"abcd").unwrap();
        let m = b
            .open_object("releases", "p", StoredObject::Passthrough("plain.bin"))
            .await
            .unwrap()
            .metadata;
        assert_eq!(m.file_size, 4);
        assert!(matches!(
            b.open_object("releases", "p", StoredObject::Delta("gone.zip"))
                .await,
            Err(StorageError::NotFound(_))
        ));
    }

    /// A PUT stats the bucket once, and a second PUT into a folder that
    /// this process made asks for no directory.
    #[tokio::test]
    async fn a_put_into_a_known_folder_makes_no_directory() {
        let (tmp, b) = backend().await;
        b.put_passthrough(
            "releases",
            "p/q",
            "a.png",
            Bytes::from_static(b"x"),
            &meta("a.png"),
        )
        .await
        .unwrap();
        let (stats, mkdirs) = (stats_under(tmp.path()), mkdirs_under(tmp.path()));
        b.put_passthrough(
            "releases",
            "p/q",
            "b.png",
            Bytes::from_static(b"y"),
            &meta("b.png"),
        )
        .await
        .unwrap();
        assert_eq!(
            stats_under(tmp.path()) - stats,
            1,
            "one bucket stat per PUT"
        );
        assert_eq!(
            mkdirs_under(tmp.path()) - mkdirs,
            0,
            "a known folder was made again"
        );
    }

    /// A known folder that a DELETE pruned is made again by the next write
    /// (the cache never makes a write fail).
    #[tokio::test]
    async fn a_pruned_known_folder_is_made_again() {
        let (tmp, b) = backend().await;
        b.put_passthrough(
            "releases",
            "p/q",
            "a.png",
            Bytes::from_static(b"x"),
            &meta("a.png"),
        )
        .await
        .unwrap();
        b.delete_passthrough("releases", "p/q", "a.png")
            .await
            .unwrap();
        assert!(
            !tmp.path().join("releases/deltaspaces/p").exists(),
            "pruned"
        );
        // Removed behind the backend's back too: the cache does not know.
        b.put_passthrough(
            "releases",
            "p/q",
            "b.png",
            Bytes::from_static(b"y"),
            &meta("b.png"),
        )
        .await
        .unwrap();
        std::fs::remove_dir_all(tmp.path().join("releases/deltaspaces/p")).unwrap();
        b.put_passthrough(
            "releases",
            "p/q",
            "c.png",
            Bytes::from_static(b"z"),
            &meta("c.png"),
        )
        .await
        .unwrap();
        assert!(tmp.path().join("releases/deltaspaces/p/q/c.png").exists());
    }

    /// A deleted bucket stays deleted: a write into a folder that the cache
    /// knows gets BucketNotFound and never re-creates the bucket (C-P0-1).
    #[tokio::test]
    async fn a_known_folder_of_a_deleted_bucket_is_not_made_again() {
        let (tmp, b) = backend().await;
        b.put_passthrough(
            "releases",
            "p",
            "a.png",
            Bytes::from_static(b"x"),
            &meta("a.png"),
        )
        .await
        .unwrap();
        b.delete_passthrough("releases", "p", "a.png")
            .await
            .unwrap();
        b.delete_bucket("releases").await.unwrap();
        let err = b
            .put_passthrough(
                "releases",
                "p",
                "b.png",
                Bytes::from_static(b"y"),
                &meta("b.png"),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, StorageError::BucketNotFound(_)), "{err:?}");
        assert!(!tmp.path().join("releases").exists());
    }
}

/// `FileMetadata::stored_last_modified` on the filesystem: the file's
/// mtime, for a managed (xattr) and an unmanaged file, on HEAD, GET and
/// the stat-based listing entry. It survives the metadata cache.
#[cfg(test)]
mod stored_last_modified_tests {
    use super::*;

    const OLD: i64 = 1_000_000_000;

    fn set_mtime(path: &Path, unix: i64) {
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(unix as u64);
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(t)
            .unwrap();
    }

    fn old() -> Option<chrono::DateTime<chrono::Utc>> {
        chrono::DateTime::from_timestamp(OLD, 0)
    }

    #[tokio::test]
    async fn every_read_carries_the_file_mtime() {
        let tmp = tempfile::tempdir().unwrap();
        let b = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .unwrap();
        b.create_bucket("releases").await.unwrap();
        let meta =
            FileMetadata::new_passthrough("a.txt".into(), "0".repeat(64), "0".repeat(32), 1, None);
        b.put_passthrough("releases", "p", "a.txt", Bytes::from_static(b"x"), &meta)
            .await
            .unwrap();
        let managed = b
            .served_now()
            .passthrough_path("releases", "p", "a.txt")
            .unwrap();
        set_mtime(&managed, OLD);
        let foreign = managed.with_file_name("foreign.bin");
        std::fs::write(&foreign, b"xyz").unwrap();
        set_mtime(&foreign, OLD + 7);

        let head = b
            .head_object("releases", "p", StoredObject::Passthrough("a.txt"))
            .await
            .unwrap();
        assert_eq!(head.stored_last_modified, old());
        let read = b
            .open_object("releases", "p", StoredObject::Passthrough("a.txt"))
            .await
            .unwrap();
        assert_eq!(read.metadata.stored_last_modified, old());
        let head = b
            .head_object("releases", "p", StoredObject::Passthrough("foreign.bin"))
            .await
            .unwrap();
        assert_eq!(
            head.stored_last_modified,
            chrono::DateTime::from_timestamp(OLD + 7, 0)
        );
        let listed = b.bulk_list_objects("releases", "p/").await.unwrap();
        let foreign = listed.iter().find(|(k, _)| k == "p/foreign.bin").unwrap();
        assert_eq!(
            foreign.1.stored_last_modified,
            chrono::DateTime::from_timestamp(OLD + 7, 0)
        );

        // The metadata cache keeps it (it is never stored, only cloned).
        let cache = crate::metadata_cache::MetadataCache::new(1 << 20);
        cache.insert("releases", "p/a.txt", head.clone());
        assert_eq!(
            cache
                .get("releases", "p/a.txt")
                .unwrap()
                .stored_last_modified,
            head.stored_last_modified
        );
    }
}

/// `put_if_unchanged` on the filesystem: the file's version (inode, mtime,
/// size) from a read; a write or a delete after the read makes the rewrite
/// `Changed` and nothing is written.
#[cfg(test)]
mod put_if_unchanged_tests {
    use super::*;
    use crate::storage::{RewriteTarget, WriteIf};

    fn meta(body: &[u8]) -> FileMetadata {
        FileMetadata::new_passthrough(
            "a.txt".into(),
            "0".repeat(64),
            "0".repeat(32),
            body.len() as u64,
            None,
        )
    }

    async fn rewrite(b: &FilesystemBackend, version: &str) -> WriteIf {
        b.put_if_unchanged(
            "releases",
            "p",
            RewriteTarget::Passthrough { name: "a.txt" },
            PutBody::Bytes(Bytes::from_static(b"job").into()),
            &meta(b"job"),
            version,
        )
        .await
        .unwrap()
    }

    async fn read_version(b: &FilesystemBackend) -> String {
        let head = b
            .head_object("releases", "p", StoredObject::Passthrough("a.txt"))
            .await
            .unwrap();
        let read = b
            .open_object("releases", "p", StoredObject::Passthrough("a.txt"))
            .await
            .unwrap();
        assert_eq!(head.backend_version, read.metadata.backend_version);
        head.backend_version.expect("a version")
    }

    async fn body(b: &FilesystemBackend) -> Vec<u8> {
        b.get_passthrough("releases", "p", "a.txt").await.unwrap()
    }

    #[tokio::test]
    async fn a_write_after_the_read_makes_the_rewrite_changed() {
        let tmp = tempfile::tempdir().unwrap();
        let b = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .unwrap();
        b.create_bucket("releases").await.unwrap();
        b.put_passthrough(
            "releases",
            "p",
            "a.txt",
            Bytes::from_static(b"old"),
            &meta(b"old"),
        )
        .await
        .unwrap();
        let v = read_version(&b).await;
        b.put_passthrough(
            "releases",
            "p",
            "a.txt",
            Bytes::from_static(b"cli"),
            &meta(b"cli"),
        )
        .await
        .unwrap();
        assert_eq!(rewrite(&b, &v).await, WriteIf::Changed);
        assert_eq!(body(&b).await, b"cli");

        let v = read_version(&b).await;
        assert_eq!(rewrite(&b, &v).await, WriteIf::Written);
        assert_eq!(body(&b).await, b"job");

        b.delete_passthrough("releases", "p", "a.txt")
            .await
            .unwrap();
        assert_eq!(rewrite(&b, &v).await, WriteIf::Changed);
        assert!(b.get_passthrough("releases", "p", "a.txt").await.is_err());
    }

    fn delta_meta(body: &[u8]) -> FileMetadata {
        FileMetadata::new_delta(
            "app.zip".into(),
            "0".repeat(64),
            "0".repeat(32),
            body.len() as u64 + 100,
            "reference.bin".into(),
            "1".repeat(64),
            body.len() as u64,
            None,
        )
    }

    /// A delta and the reference from a local file of any size: copied
    /// into place with their metadata (never loaded into memory), on a
    /// plain write and on a conditional rewrite. The version check is the
    /// same as for a body in memory.
    #[tokio::test]
    async fn deltas_and_the_reference_are_written_from_files() {
        use crate::deltaglider::RefWriteProof;
        let tmp = tempfile::tempdir().unwrap();
        let b = FilesystemBackend::new(tmp.path().join("data"))
            .await
            .unwrap();
        b.create_bucket("releases").await.unwrap();
        let sd =
            crate::deltaglider::spool::SpoolDir::new(tmp.path().join("spool"), 64 << 20).unwrap();
        let spool = crate::deltaglider::spool::SpoolBudget::new(&sd, None, None);
        let src = tmp.path().join("src");
        let first: Vec<u8> = (0..300_000u32).map(|n| (n % 251) as u8).collect();
        std::fs::write(&src, &first).unwrap();
        let proof = RefWriteProof::for_tests();

        let target = crate::storage::StoredWrite::Delta {
            name: "app.zip",
            proof,
        };
        let body = PutBody::File { path: &src, spool };
        b.put_object("releases", "p", target, body, &delta_meta(&first))
            .await
            .unwrap();
        assert_eq!(
            b.get_delta("releases", "p", "app.zip").await.unwrap(),
            first
        );
        let stored = b
            .get_delta_metadata("releases", "p", "app.zip")
            .await
            .unwrap();
        assert_eq!(stored.file_size, delta_meta(&first).file_size);

        let version = b
            .head_object("releases", "p", StoredObject::Delta("app.zip"))
            .await
            .unwrap()
            .backend_version
            .unwrap();
        let second = b"the second delta".to_vec();
        std::fs::write(&src, &second).unwrap();
        let target = RewriteTarget::Delta {
            name: "app.zip",
            proof,
        };
        let body = || PutBody::File { path: &src, spool };
        let meta = delta_meta(&second);
        let w = b.put_if_unchanged("releases", "p", target, body(), &meta, &version);
        assert_eq!(w.await.unwrap(), WriteIf::Written);
        assert_eq!(
            b.get_delta("releases", "p", "app.zip").await.unwrap(),
            second
        );
        let w = b.put_if_unchanged("releases", "p", target, body(), &meta, &version);
        assert_eq!(w.await.unwrap(), WriteIf::Changed, "the version is gone");

        let rmeta = FileMetadata::new_reference(
            "reference.bin".into(),
            "app.zip".into(),
            "0".repeat(64),
            "0".repeat(32),
            second.len() as u64,
            None,
        );
        b.put_reference_from_file("releases", "p", &src, &rmeta, spool, proof)
            .await
            .unwrap();
        let version = b
            .head_object("releases", "p", StoredObject::Reference)
            .await
            .unwrap()
            .backend_version
            .unwrap();
        std::fs::write(&src, &first).unwrap();
        let target = RewriteTarget::Reference { proof };
        let w = b.put_if_unchanged("releases", "p", target, body(), &rmeta, &version);
        assert_eq!(w.await.unwrap(), WriteIf::Written);
        assert_eq!(b.get_reference("releases", "p").await.unwrap(), first);
        assert_eq!(sd.free_mib(), 64, "no spool is used on the filesystem");
    }

    /// A file body is never loaded into memory: `into_small_bytes` refuses
    /// it, so a backend that has no streaming write for it fails instead
    /// of buffering an object of any size.
    #[tokio::test]
    async fn a_file_body_is_not_small_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let sd =
            crate::deltaglider::spool::SpoolDir::new(tmp.path().join("spool"), 1 << 20).unwrap();
        let spool = crate::deltaglider::spool::SpoolBudget::new(&sd, None, None);
        let path = tmp.path().join("f");
        std::fs::write(&path, b"x").unwrap();
        let paths = [path.clone()];
        assert!(PutBody::File { path: &path, spool }
            .into_small_bytes()
            .is_err());
        assert!(PutBody::Parts {
            paths: &paths,
            spool
        }
        .into_small_bytes()
        .is_err());
        let chunks = [Bytes::from_static(b"a"), Bytes::from_static(b"b")];
        assert_eq!(
            &PutBody::Chunks(&chunks).into_small_bytes().unwrap()[..],
            b"ab"
        );
    }
}
