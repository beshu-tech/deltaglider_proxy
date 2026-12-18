// SPDX-License-Identifier: BUSL-1.1

//! Per-bucket write policy and keyring of the encrypting wrapper (issue
//! #116): one wrapper per raw backend, a write key per REAL bucket, and
//! reads that pick the key by the id stamped on the object.

use super::*;
use crate::storage::filesystem::FilesystemBackend;
use crate::storage::RewriteBasis;
use crate::storage::{ObjectAt, ObjectVariant};
use std::collections::HashMap;

fn key(byte: u8) -> EncryptionKey {
    EncryptionKey::from_hex(&format!("{byte:02x}").repeat(32)).unwrap()
}

/// Passthrough metadata as the engine writes it (a seal needs the hashes;
/// the wrapper does not check them against the body).
fn meta(name: &str, size: u64) -> FileMetadata {
    FileMetadata::new_passthrough(name.into(), "ab".repeat(32), "cd".repeat(16), size, None)
}

/// The backend key `a` (id `local-a`), and `db-archive` with its own key
/// `b` (id `db-archive-b`).
fn two_keys() -> EncryptionConfig {
    EncryptionConfig {
        key: Some(key(0xaa)),
        key_id: Some("local-a".into()),
        buckets: HashMap::from([(
            "db-archive".to_string(),
            BucketKeys {
                key: Some(key(0xbb)),
                key_id: Some("db-archive-b".into()),
                ..Default::default()
            },
        )]),
        keyring: HashMap::from([("db-archive-b".to_string(), key(0xbb))]),
        ..Default::default()
    }
}

struct Rig {
    _dir: tempfile::TempDir,
    wrapper: EncryptingBackend<FilesystemBackend>,
    cfg: Arc<ArcSwap<EncryptionConfig>>,
}

async fn rig(cfg: EncryptionConfig) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let fs = FilesystemBackend::new(crate::storage::marked_root(dir.path()))
        .await
        .unwrap();
    let cfg = Arc::new(ArcSwap::new(Arc::new(cfg)));
    let wrapper = EncryptingBackend::new(fs, cfg.clone());
    // Raw: a test config may list a bucket that exists (the wrapper refuses to create one).
    for b in ["releases", "db-archive"] {
        wrapper.inner.create_bucket(b).await.unwrap();
    }
    Rig {
        _dir: dir,
        wrapper,
        cfg,
    }
}

impl Rig {
    async fn put(&self, bucket: &str, name: &str, body: &'static [u8]) -> Result<(), StorageError> {
        self.wrapper
            .put_passthrough(
                bucket,
                "",
                name,
                bytes::Bytes::from_static(body),
                &meta(name, body.len() as u64),
            )
            .await
    }

    async fn get(&self, bucket: &str, name: &str) -> Vec<u8> {
        self.wrapper
            .get_passthrough(bucket, "", name)
            .await
            .unwrap()
    }

    /// The id of the key that encrypted the object, as the wrapper
    /// presents it (`None`: plaintext).
    async fn stamp(&self, bucket: &str, name: &str) -> Option<String> {
        let shown = self
            .wrapper
            .get_passthrough_metadata(bucket, "", name)
            .await
            .unwrap();
        (shown
            .user_metadata
            .get(ENCRYPTION_MARKER_KEY)
            .map(String::as_str)
            == Some(PRESENTED_MARKER_VALUE))
        .then(|| shown.user_metadata[ENCRYPTION_KEY_ID_KEY].clone())
    }
}

#[tokio::test]
async fn each_bucket_writes_with_its_own_key() {
    let r = rig(two_keys()).await;
    r.put("releases", "x", b"backend key").await.unwrap();
    r.put("db-archive", "x", b"bucket key").await.unwrap();
    assert_eq!(r.stamp("releases", "x").await.as_deref(), Some("local-a"));
    assert_eq!(
        r.stamp("db-archive", "x").await.as_deref(),
        Some("db-archive-b")
    );
    assert_eq!(r.get("releases", "x").await, b"backend key");
    assert_eq!(r.get("db-archive", "x").await, b"bucket key");
}

/// The override arrives after the bucket's history: the old objects read
/// under the backend key; the new ones use the bucket key.
#[tokio::test]
async fn a_bucket_reads_its_history_under_the_backend_key() {
    let mut before = two_keys();
    before.buckets.clear();
    before.keyring.clear();
    let r = rig(before).await;
    r.put("db-archive", "old", b"history").await.unwrap();
    assert_eq!(
        r.stamp("db-archive", "old").await.as_deref(),
        Some("local-a")
    );
    r.cfg.store(Arc::new(two_keys()));
    assert_eq!(r.get("db-archive", "old").await, b"history");
    r.put("db-archive", "new", b"after").await.unwrap();
    assert_eq!(
        r.stamp("db-archive", "new").await.as_deref(),
        Some("db-archive-b")
    );
}

/// The override is gone from the write policy (mode none), its key stays
/// in the keyring: the ciphertext still reads, new writes are plaintext.
#[tokio::test]
async fn a_retired_bucket_key_still_reads_from_the_keyring() {
    let r = rig(two_keys()).await;
    r.put("db-archive", "old", b"under b").await.unwrap();
    let mut after = two_keys();
    after.key = None;
    after.key_id = None;
    after.buckets.insert(
        "db-archive".into(),
        BucketKeys {
            legacy_key_id: Some("db-archive-b".into()),
            ..Default::default()
        },
    );
    r.cfg.store(Arc::new(after));
    assert_eq!(r.get("db-archive", "old").await, b"under b");
    r.put("db-archive", "new", b"plain").await.unwrap();
    assert_eq!(r.stamp("db-archive", "new").await, None);
    // A range read takes the keyed path for this bucket.
    let crate::storage::RangeRead { stream, len, .. } = r
        .wrapper
        .open_passthrough_range("db-archive", "", "old", 0, 2)
        .await
        .unwrap();
    use futures::StreamExt;
    let body: Vec<u8> = stream.map(|c| c.unwrap().to_vec()).concat().await;
    assert_eq!((len, body.as_slice()), (3, &b"und"[..]));
}

/// A bucket with its own override decides with its own write policy, not
/// the backend's: an unsealed object is served only where the bucket
/// writes plaintext.
#[tokio::test]
async fn a_bucket_override_decides_whether_plaintext_is_served() {
    for (backend_serves, bucket_serves) in [(false, false), (true, false), (false, true)] {
        let mut cfg = two_keys();
        if backend_serves {
            (cfg.key, cfg.key_id) = (None, None);
        }
        if bucket_serves {
            let b = cfg.buckets.get_mut("db-archive").unwrap();
            (b.key, b.key_id) = (None, None);
        }
        let r = rig(cfg).await;
        for b in ["releases", "db-archive"] {
            r.wrapper
                .inner
                .put_passthrough(
                    b,
                    "",
                    "plain",
                    bytes::Bytes::from_static(b"p"),
                    &meta("plain", 1),
                )
                .await
                .unwrap();
        }
        let label = format!("backend {backend_serves} bucket {bucket_serves}");
        let w = &r.wrapper;
        let read = |b| async move {
            (
                w.get_passthrough(b, "", "plain").await.is_ok(),
                w.get_passthrough_metadata(b, "", "plain").await.is_ok(),
                w.open_passthrough_range(b, "", "plain", 0, 0).await.is_ok(),
            )
        };
        let s = backend_serves;
        assert_eq!(read("releases").await, (s, s, s), "{label}");
        let s = bucket_serves;
        assert_eq!(read("db-archive").await, (s, s, s), "{label}");
    }
}

#[tokio::test]
async fn a_keyless_bucket_refuses_writes_and_names_itself() {
    let mut cfg = two_keys();
    cfg.buckets.insert(
        "db-archive".into(),
        BucketKeys {
            write_mode: WriteMode::Refuse,
            ..Default::default()
        },
    );
    let r = rig(cfg).await;
    let err = r.put("db-archive", "x", b"no").await.unwrap_err();
    assert!(err.to_string().contains("bucket 'db-archive'"), "{err}");
    r.put("releases", "x", b"yes").await.unwrap();
}

/// A server-side copy keeps the stored bytes, so it is valid only when the
/// DESTINATION bucket would store them the same way.
#[tokio::test]
async fn copy_within_follows_the_destination_buckets_policy() {
    let r = rig(two_keys()).await;
    r.put("releases", "x", b"under a").await.unwrap();
    let source = r
        .wrapper
        .get_passthrough_metadata("releases", "", "x")
        .await
        .unwrap();
    let at = |bucket| ObjectAt {
        bucket,
        prefix: "",
        filename: "x",
    };
    let into_override = r
        .wrapper
        .copy_within(
            ObjectVariant::Passthrough,
            at("releases"),
            ObjectAt {
                filename: "y",
                ..at("db-archive")
            },
            &source,
            &meta("y", 7),
        )
        .await
        .unwrap();
    assert_eq!(
        into_override,
        crate::storage::CopyOutcome::Unsupported,
        "db-archive writes under its own key: the bytes under 'local-a' must be re-encrypted"
    );
}

/// The write policy at COMPLETE decides: buffered parts into a bucket that
/// encrypts are encrypted; native parts (already stored in plaintext) are
/// refused.
#[tokio::test]
async fn multipart_complete_follows_the_buckets_policy() {
    let mut before = two_keys();
    before.key = None;
    before.key_id = None;
    before.buckets.clear();
    let r = rig(before).await;
    let upload = r
        .wrapper
        .create_multipart_upload("db-archive", "", "big", &meta("big", 6))
        .await
        .unwrap();
    assert!(!upload.native);
    // A config apply gives the bucket a key during the upload.
    let mut after = two_keys();
    after.key = None;
    after.key_id = None;
    r.cfg.store(Arc::new(after));
    r.wrapper
        .complete_multipart_upload(
            &upload,
            "",
            "big",
            &[],
            &[
                bytes::Bytes::from_static(b"abc"),
                bytes::Bytes::from_static(b"def"),
            ],
            &meta("big", 6),
        )
        .await
        .unwrap();
    assert_eq!(
        r.stamp("db-archive", "big").await.as_deref(),
        Some("db-archive-b")
    );
    assert_eq!(r.get("db-archive", "big").await, b"abcdef");

    let native = MultipartUpload {
        native: true,
        ..upload
    };
    let err = r
        .wrapper
        .complete_multipart_upload(&native, "", "big", &[], &[], &meta("big", 6))
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("changed during the upload"),
        "{err}"
    );
}

/// Review of P3: the witness gate lived in `write_key`, so the writes that
/// do not encrypt (a folder marker, a metadata rewrite: on S3 a self-copy
/// with this node's SSE headers) went through on a refused bucket.
#[tokio::test]
async fn a_witness_refusal_stops_every_write_also_a_folder_marker() {
    let dir = tempfile::tempdir().unwrap();
    let fs = FilesystemBackend::new(crate::storage::marked_root(dir.path()))
        .await
        .unwrap();
    let gate = Arc::new(WitnessGate::default());
    let wrapper = EncryptingBackend::new(fs, Arc::new(ArcSwap::new(Arc::new(two_keys()))))
        .with_witness("local-disk", gate.clone());
    wrapper.create_bucket("releases").await.unwrap();
    gate.activate(std::time::Duration::from_secs(60));
    gate.synced();
    gate.set(WitnessGateState {
        refused: HashMap::from([(
            ("local-disk".to_string(), "releases".to_string()),
            "bucket 'releases' on backend 'local-disk': key id 'k9' set by 'node-z'".to_string(),
        )]),
        witnessed: Default::default(),
    });
    // The gate holds the detail; the caller reads one fixed text, also the
    // job gate (`write_refusal`): no backend, bucket, key id or node name.
    let marker = wrapper.put_directory_marker("releases", "dir/").await;
    assert!(
        matches!(marker, Err(StorageError::WritesRefused(ref m)) if m == WITNESS_CLIENT_REFUSAL),
        "{marker:?}"
    );
    assert_eq!(
        wrapper.write_refusal("releases").as_deref(),
        Some(WITNESS_CLIENT_REFUSAL)
    );
    let shown = format!("{marker:?}{}", marker.as_ref().unwrap_err());
    assert!(
        !["releases", "local-disk", "k9", "node-z"]
            .iter()
            .any(|t| shown.contains(t)),
        "{shown}"
    );
    let put = wrapper
        .put_passthrough(
            "releases",
            "",
            "x.txt",
            bytes::Bytes::from_static(b"x"),
            &meta("x.txt", 1),
        )
        .await;
    assert!(
        matches!(put, Err(StorageError::WritesRefused(_))),
        "{put:?}"
    );
}

/// The dg-ref-key conversion write-checks only what it converts: on a
/// refused bucket an object that needs no conversion is skipped, not failed.
#[tokio::test]
async fn a_refused_bucket_skips_an_object_that_needs_no_conversion() {
    let dir = tempfile::tempdir().unwrap();
    let fs = FilesystemBackend::new(crate::storage::marked_root(dir.path()))
        .await
        .unwrap();
    let gate = Arc::new(WitnessGate::default());
    let wrapper = EncryptingBackend::new(fs, Arc::new(ArcSwap::new(Arc::new(two_keys()))))
        .with_witness("local-disk", gate.clone());
    wrapper.create_bucket("releases").await.unwrap();
    gate.activate(std::time::Duration::from_secs(60));
    gate.synced();
    gate.set(WitnessGateState {
        refused: HashMap::from([(
            ("local-disk".to_string(), "releases".to_string()),
            "mismatch".to_string(),
        )]),
        witnessed: Default::default(),
    });
    let out = wrapper
        .convert_legacy_ref_key("releases", "p", "v1.zip.delta")
        .await;
    assert!(matches!(out, Ok(None)), "{out:?}");
}

/// Source guard: every write method of `StorageBackend` is overridden by
/// the encrypting wrapper and calls the witness check in its first
/// statement. A new write method fails here until it does.
/// (`StorageBackendExt` only delegates to checked methods.)
#[test]
fn every_write_method_checks_the_witness() {
    let traits = std::fs::read_to_string("src/storage/traits.rs").unwrap();
    let traits = &traits[traits.find("pub trait StorageBackend:").unwrap()..];
    let traits = &traits[..traits.find("\n}\n").unwrap()];
    let wrapper = std::fs::read_to_string("src/storage/encrypting/mod.rs").unwrap();
    // Trait defaults that only delegate to a checked method,
    // `write_refusal`, the witness query itself (it writes nothing), and
    // `write_key_claim`, which the wrapper's own check sends to the raw
    // backend below it (nothing above the wrapper writes a claim).
    let delegating = ["write_refusal", "write_key_claim"];
    let prefixes = [
        "put_",
        "write_",
        "copy_",
        "create_multipart",
        "upload_part",
        "complete_multipart",
    ];
    let mut missing = Vec::new();
    for line in traits.lines() {
        let t = line.trim_start();
        let Some(rest) = t
            .strip_prefix("fn ")
            .or_else(|| t.strip_prefix("async fn "))
        else {
            continue;
        };
        let name: String = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if !prefixes.iter().any(|p| name.starts_with(p)) || delegating.contains(&name.as_str()) {
            continue;
        }
        let Some(at) = wrapper.find(&format!("    async fn {name}(")) else {
            missing.push(format!("{name}: not overridden"));
            continue;
        };
        let body_start = wrapper[at..].find("{\n").map(|i| at + i).unwrap();
        let fn_text = &wrapper[body_start + 2..];
        let first = &fn_text[..fn_text.find(';').unwrap_or(fn_text.len())];
        if !first.contains("self.check_write(") && !first.contains("self.check_write_unless(") {
            missing.push(format!("{name}: first statement is `{}`", first.trim()));
        }
    }
    assert!(missing.is_empty(), "{missing:?}");
}

/// Conversion marker P1: the presented metadata keeps the backend's
/// `stored_last_modified` (the read rule of a later phase judges it), for
/// a sealed object and for plaintext that the bucket serves.
#[tokio::test]
async fn presentation_keeps_the_stored_last_modified() {
    let mut cfg = two_keys();
    cfg.buckets
        .insert("downloads".into(), BucketKeys::default());
    let r = rig(cfg).await;
    r.wrapper.create_bucket("downloads").await.unwrap();
    r.put("releases", "x", b"sealed").await.unwrap();
    r.put("downloads", "y", b"plain").await.unwrap();
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    for (bucket, name) in [("releases", "x"), ("downloads", "y")] {
        let path = r._dir.path().join(bucket).join("deltaspaces").join(name);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(old)
            .unwrap();
        let shown = r
            .wrapper
            .get_passthrough_metadata(bucket, "", name)
            .await
            .unwrap();
        assert_eq!(
            shown.stored_last_modified,
            chrono::DateTime::from_timestamp(1_000_000_000, 0),
            "{bucket}"
        );
    }
    assert_eq!(r.stamp("releases", "x").await.as_deref(), Some("local-a"));
    assert_eq!(r.stamp("downloads", "y").await, None);
}

/// Which buckets can hold a sealed object under a config: only a bucket
/// that has a key or a legacy key (its own, or the backend's when it has no
/// override). The LIST trusts `!!1` facts of the others only.
#[test]
fn a_bucket_may_hold_sealed_objects_only_with_a_configured_key() {
    let a = key(0xaa);
    let none = EncryptionConfig::default();
    assert!(!none.bucket_may_hold_sealed("any"));
    // Backend key: every bucket without an override may.
    let backend = EncryptionConfig {
        key: Some(a.clone()),
        key_id: Some("a".into()),
        ..Default::default()
    };
    assert!(backend.bucket_may_hold_sealed("any"));
    let backend_legacy = EncryptionConfig {
        legacy_key: Some(a.clone()),
        legacy_key_id: Some("a".into()),
        ..Default::default()
    };
    assert!(backend_legacy.bucket_may_hold_sealed("any"));
    // Overrides: its own key, its legacy key, or neither (plaintext, even
    // on a backend that holds a key).
    let overrides = EncryptionConfig {
        key: Some(a.clone()),
        buckets: HashMap::from([
            (
                "keyed".to_string(),
                BucketKeys {
                    key: Some(key(0xbb)),
                    key_id: Some("b".into()),
                    ..Default::default()
                },
            ),
            (
                "stopped".to_string(),
                BucketKeys {
                    legacy_key_id: Some("b".into()),
                    ..Default::default()
                },
            ),
            ("plain".to_string(), BucketKeys::default()),
        ]),
        ..Default::default()
    };
    assert!(overrides.bucket_may_hold_sealed("keyed"));
    assert!(overrides.bucket_may_hold_sealed("stopped"));
    // A plaintext override on a backend that holds a key may hold objects
    // that were sealed under that key before the override.
    assert!(overrides.bucket_may_hold_sealed("plain"));
    // A bucket on a backend that holds keys only for other buckets.
    let others = EncryptionConfig {
        buckets: HashMap::from([
            (
                "keyed".to_string(),
                BucketKeys {
                    key: Some(key(0xbb)),
                    key_id: Some("b".into()),
                    ..Default::default()
                },
            ),
            ("plain".to_string(), BucketKeys::default()),
        ]),
        ..Default::default()
    };
    assert!(!others.bucket_may_hold_sealed("beshu"));
    assert!(!others.bucket_may_hold_sealed("plain"));
    assert!(others.bucket_may_hold_sealed("keyed"));
}

/// `releases` holds the history; `restored` is the new name of the bucket
/// and lists `releases` as a previous location. Both use the backend key.
fn restore_config(previous: &[&str]) -> EncryptionConfig {
    EncryptionConfig {
        key: Some(key(0xaa)),
        key_id: Some("local-a".into()),
        buckets: HashMap::from([(
            "db-archive".to_string(),
            BucketKeys {
                key: Some(key(0xaa)),
                key_id: Some("local-a".into()),
                previous_locations: previous.iter().map(|s| s.to_string()).collect(),
                ..Default::default()
            },
        )]),
        ..Default::default()
    }
}

impl Rig {
    /// Copy the stored object of `from` to `to` on the raw backend: the
    /// restore of a bucket's files under another name.
    async fn copy_raw(&self, from: &str, to: &str, name: &str) {
        let inner = &self.wrapper.inner;
        let raw = inner
            .get_passthrough_metadata(from, "", name)
            .await
            .unwrap();
        let body = inner.get_passthrough(from, "", name).await.unwrap();
        inner
            .put_passthrough(to, "", name, bytes::Bytes::from(body), &raw)
            .await
            .unwrap();
    }

    async fn shown(&self, bucket: &str, name: &str) -> FileMetadata {
        self.wrapper
            .get_passthrough_metadata(bucket, "", name)
            .await
            .unwrap()
    }
}

fn at_previous(m: &FileMetadata) -> bool {
    m.user_metadata.get(SEAL_LOCATION_KEY).map(String::as_str) == Some(PREVIOUS_LOCATION_VALUE)
}

#[tokio::test]
async fn a_restored_bucket_reads_only_through_its_previous_locations() {
    let r = rig(restore_config(&[])).await;
    r.put("releases", "x", b"history").await.unwrap();
    r.copy_raw("releases", "db-archive", "x").await;
    // Without the entry the copy is refused, in every read.
    assert!(r
        .wrapper
        .get_passthrough("db-archive", "", "x")
        .await
        .is_err());
    assert!(r
        .wrapper
        .get_passthrough_metadata("db-archive", "", "x")
        .await
        .is_err());
    r.cfg.store(Arc::new(restore_config(&["releases"])));
    assert_eq!(r.get("db-archive", "x").await, b"history");
    assert!(at_previous(&r.shown("db-archive", "x").await));
    // The original is read at its own location: no marker.
    assert!(!at_previous(&r.shown("releases", "x").await));
    // Another entry does not open it.
    r.cfg.store(Arc::new(restore_config(&["other-old"])));
    assert!(r
        .wrapper
        .get_passthrough("db-archive", "", "x")
        .await
        .is_err());
}

#[tokio::test]
async fn a_listed_previous_location_is_never_created_as_a_bucket() {
    let r = rig(reserved_config(&["old-aaa"])).await;
    let err = r.wrapper.create_bucket("old-aaa").await.unwrap_err();
    assert!(matches!(err, StorageError::AlreadyExists(_)), "{err:?}");
    assert!(!r.wrapper.head_bucket("old-aaa").await.unwrap());
    r.wrapper.create_bucket("other").await.unwrap();
    // The entry is gone: the name is free.
    r.cfg.store(Arc::new(restore_config(&[])));
    r.wrapper.create_bucket("old-aaa").await.unwrap();
}

/// [`restore_config`] as the engine builds it: each listed name is reserved by `db-archive`.
fn reserved_config(previous: &[&str]) -> EncryptionConfig {
    EncryptionConfig {
        reserved: previous
            .iter()
            .map(|p| (p.to_string(), "db-archive".to_string()))
            .collect(),
        ..restore_config(previous)
    }
}

fn is_reserved_refusal<T>(r: &Result<T, StorageError>) -> bool {
    matches!(r, Err(StorageError::BucketReserved(m)) if m == RESERVED_CLIENT_REFUSAL)
}

/// The old bucket still exists and reads; no write reaches it, so nothing is sealed for its name.
#[tokio::test]
async fn a_reserved_bucket_stays_readable_and_takes_no_write() {
    let r = rig(restore_config(&[])).await;
    r.put("releases", "x", b"history").await.unwrap();
    r.copy_raw("releases", "db-archive", "x").await;
    r.cfg.store(Arc::new(reserved_config(&["releases"])));
    let shown = r.shown("releases", "x").await;
    let up = MultipartUpload {
        bucket: "releases".into(),
        upload_id: "u".into(),
        native: false,
        backend: None,
    };
    assert!(is_reserved_refusal(&r.put("releases", "y", b"new").await));
    assert!(is_reserved_refusal(
        &r.wrapper
            .copy_within(
                ObjectVariant::Passthrough,
                ObjectAt {
                    bucket: "db-archive",
                    prefix: "",
                    filename: "x"
                },
                ObjectAt {
                    bucket: "releases",
                    prefix: "",
                    filename: "z"
                },
                &shown,
                &meta("z", 7),
            )
            .await
    ));
    assert!(is_reserved_refusal(
        &r.wrapper
            .create_multipart_upload("releases", "", "big", &meta("big", 6))
            .await
    ));
    assert!(is_reserved_refusal(
        &r.wrapper
            .upload_part(&up, "", "big", 1, bytes::Bytes::from_static(b"abc"))
            .await
    ));
    assert!(is_reserved_refusal(
        &r.wrapper
            .complete_multipart_upload(&up, "", "big", &[], &[], &meta("big", 0))
            .await
    ));
    assert!(is_reserved_refusal(
        &r.wrapper
            .put_passthrough_metadata("releases", "", "x", &shown, &RewriteBasis::none())
            .await
    ));
    assert!(matches!(
        r.wrapper.create_bucket("releases").await,
        Err(StorageError::AlreadyExists(_))
    ));
    // Reads of both names work; a bucket that does not list the name still writes.
    assert_eq!(r.get("releases", "x").await, b"history");
    assert_eq!(r.get("db-archive", "x").await, b"history");
    r.put("db-archive", "new", b"here").await.unwrap();
    // The refusal is for writes only.
    r.wrapper
        .delete_passthrough("releases", "", "x")
        .await
        .unwrap();
}

/// An entry that is removed frees the name again.
#[tokio::test]
async fn a_name_nobody_lists_is_written_as_before() {
    let r = rig(reserved_config(&["releases"])).await;
    assert!(is_reserved_refusal(&r.put("releases", "y", b"new").await));
    r.cfg.store(Arc::new(restore_config(&[])));
    r.put("releases", "y", b"new").await.unwrap();
}

#[tokio::test]
async fn writes_seal_for_the_current_location_only() {
    let r = rig(restore_config(&["releases"])).await;
    r.put("db-archive", "new", b"written here").await.unwrap();
    assert!(!at_previous(&r.shown("db-archive", "new").await));
    // The entry is removed: the object still reads, and the copy of a
    // new object into `releases` does not (it was never sealed for it).
    r.cfg.store(Arc::new(restore_config(&[])));
    assert_eq!(r.get("db-archive", "new").await, b"written here");
    r.copy_raw("db-archive", "releases", "new").await;
    assert!(r
        .wrapper
        .get_passthrough("releases", "", "new")
        .await
        .is_err());
}

/// A metadata rewrite seals for the current location: the object leaves
/// the old one and reads with no entry.
#[tokio::test]
async fn a_reseal_moves_the_object_to_the_current_location() {
    let r = rig(restore_config(&["releases"])).await;
    r.put("releases", "x", b"history").await.unwrap();
    r.copy_raw("releases", "db-archive", "x").await;
    let shown = r.shown("db-archive", "x").await;
    assert!(at_previous(&shown));
    r.wrapper
        .put_passthrough_metadata("db-archive", "", "x", &shown, &RewriteBasis::none())
        .await
        .unwrap();
    assert!(!at_previous(&r.shown("db-archive", "x").await));
    r.cfg.store(Arc::new(restore_config(&[])));
    assert_eq!(r.get("db-archive", "x").await, b"history");
}

/// A caller's copy of the location marker is dropped on a write, and it
/// is not part of the digest of the clear metadata.
#[tokio::test]
async fn a_caller_cannot_plant_the_location_marker() {
    let r = rig(restore_config(&[])).await;
    let mut m = meta("x", 1);
    m.user_metadata
        .insert(SEAL_LOCATION_KEY.into(), PREVIOUS_LOCATION_VALUE.into());
    r.wrapper
        .put_passthrough("db-archive", "", "x", bytes::Bytes::from_static(b"p"), &m)
        .await
        .unwrap();
    let raw = r
        .wrapper
        .inner
        .get_passthrough_metadata("db-archive", "", "x")
        .await
        .unwrap();
    assert!(!raw.user_metadata.contains_key(SEAL_LOCATION_KEY));
    assert!(!at_previous(&r.shown("db-archive", "x").await));
}

/// A listed name never takes a write, so it is no TEMPORARY refusal: the job gates and rule runs
/// get no deferral from the probe. The write itself fails with the fixed error.
#[tokio::test]
async fn a_reserved_name_is_no_background_deferral() {
    let r = rig(restore_config(&[])).await;
    r.cfg.store(Arc::new(reserved_config(&["releases"])));
    assert_eq!(r.wrapper.write_refusal("releases"), None);
    assert!(is_reserved_refusal(&r.put("releases", "y", b"new").await));
}
