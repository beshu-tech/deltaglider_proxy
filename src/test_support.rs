// SPDX-License-Identifier: BUSL-1.1

//! Entry points of the memory-bound test binary (`tests/memory_bound.rs`):
//! an engine over an encrypting filesystem backend and the server-side
//! copy paths it measures. Built only with the `test-support` feature.

use std::sync::Arc;

use crate::config::Config;
use crate::deltaglider::{DeltaGliderEngine, DynEngine};
use crate::maintenance::gate::{Admitted, NO_GATE_FOR_TEST};
use crate::storage::DynStorageBackend;
use crate::transfer::ObjectTransferRequest;

/// An engine whose buckets the proxy encrypts, with a small spool threshold.
pub struct Rig {
    engine: Arc<DynEngine>,
    admitted: Admitted,
    _dir: tempfile::TempDir,
}

/// A rig with buckets `src` and `dst` and the spool threshold `threshold`.
pub async fn encrypted_rig(threshold: u64) -> Rig {
    #[allow(clippy::disallowed_methods)] // the rig's data root, as a lib test's
    let dir = tempfile::tempdir().expect("temp dir");
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).expect("data dir");
    let fs = crate::storage::FilesystemBackend::new(crate::storage::marked_root(&data))
        .await
        .expect("filesystem backend");
    let keys = Arc::new(arc_swap::ArcSwap::new(Arc::new(
        crate::storage::EncryptionConfig {
            key: Some(crate::storage::EncryptionKey::from_hex(&"cd".repeat(32)).expect("key")),
            key_id: Some("rig".into()),
            ..Default::default()
        },
    )));
    let backend: Box<DynStorageBackend<'static>> =
        DynStorageBackend::new_box(crate::storage::EncryptingBackend::new(fs, keys));
    let mut config = Config::default();
    config.tuning.spool_threshold_bytes = Some(threshold);
    let spool = crate::deltaglider::spool::SpoolDir::new(dir.path().join("spool"), 4 << 30)
        .expect("spool dir");
    let engine = Arc::new(
        DeltaGliderEngine::new_with_backend(Arc::new(backend), &config, None).with_spool_dir(spool),
    );
    for b in ["src", "dst"] {
        engine.create_bucket(b).await.expect("bucket");
    }
    Rig {
        engine,
        admitted: Admitted::for_test_buckets(&["src", "dst"]),
        _dir: dir,
    }
}

fn request<'a>(
    permit: &'a Admitted,
    (source_bucket, source_key): (&'a str, &'a str),
    (destination_bucket, destination_key): (&'a str, &'a str),
) -> ObjectTransferRequest<'a> {
    ObjectTransferRequest {
        permit,
        source_bucket,
        source_key,
        destination_bucket,
        destination_key,
        provenance: None,
        strip_user_metadata_keys: &[],
        operation: "admin bulk copy",
        upload_concurrency: None,
        keep_created_at: false,
        commit_count: &NO_GATE_FOR_TEST,
        origin: crate::types::WriteOrigin::Job,
    }
}

impl Rig {
    /// Store `data` as a client PUT does; the storage label it got.
    pub async fn put(&self, bucket: &str, key: &str, data: &[u8]) -> &'static str {
        self.engine
            .store(&self.admitted, bucket, key, data, None, Default::default())
            .await
            .expect("store");
        self.label(bucket, key).await
    }

    /// The storage label of an object (`delta`, `passthrough`, ...).
    pub async fn label(&self, bucket: &str, key: &str) -> &'static str {
        self.engine
            .head(bucket, key)
            .await
            .expect("head")
            .storage_info
            .label()
    }

    /// The backend's version of the stored delta at `key`.
    pub async fn version(&self, bucket: &str, key: &str) -> Option<String> {
        let k = crate::types::ObjectKey::parse(bucket, key);
        let m = self.engine.delta_meta(bucket, &k.prefix, &k.filename).await;
        m.expect("delta head").backend_version
    }

    /// The object's bytes.
    pub async fn get(&self, bucket: &str, key: &str) -> Vec<u8> {
        let read = self.engine.retrieve(bucket, key);
        crate::deltaglider::spool::as_principal("rig", read)
            .await
            .expect("get")
            .0
    }

    /// A background copy (copy and move jobs, replication, lifecycle,
    /// migrate); the strategy it took.
    pub async fn copy(&self, source: (&str, &str), destination: (&str, &str)) -> String {
        let copy = crate::transfer::copy_object_with_retries(
            &self.engine,
            request(&self.admitted, source, destination),
        );
        let outcome = crate::deltaglider::spool::as_background(copy)
            .await
            .expect("copy");
        format!("{:?}", outcome.strategy)
    }

    /// A client CopyObject of a delta source through the fast path; true
    /// when the delta shipped.
    pub async fn client_copy(&self, source: (&str, &str), destination: (&str, &str)) -> bool {
        let head = self.engine.head(source.0, source.1).await.expect("head");
        let precondition = crate::deltaglider::Precondition::none();
        let copy = crate::transfer::client_delta_copy(
            &self.engine,
            (&self.admitted, &precondition),
            source,
            destination,
            &head,
            None,
            Default::default(),
            &NO_GATE_FOR_TEST,
        );
        crate::deltaglider::spool::as_principal("rig", copy)
            .await
            .map_err(|e| format!("{e:?}"))
            .expect("client copy")
            .is_some()
    }

    /// The re-encrypt rewrite of the stored delta at `key`; its plaintext size.
    pub async fn rewrite_delta(&self, bucket: &str, key: &str) -> u64 {
        let k = crate::types::ObjectKey::parse(bucket, key);
        let read = self
            .engine
            .delta_meta(bucket, &k.prefix, &k.filename)
            .await
            .expect("delta head");
        let rewrite = self.engine.rewrite_object_if_unchanged(
            &self.admitted,
            bucket,
            key,
            crate::storage::ObjectVariant::Delta,
            &read,
            crate::deltaglider::Unconditional::Refused,
        );
        match crate::deltaglider::spool::as_background(rewrite).await {
            Ok(crate::deltaglider::Rewritten::Done { bytes }) => bytes,
            other => panic!("delta rewrite: {other:?}"),
        }
    }

    /// The re-encrypt rewrite of the reference of folder `prefix`; its plaintext size.
    pub async fn rewrite_reference(&self, bucket: &str, prefix: &str) -> u64 {
        let rewrite = self.engine.rewrite_reference_if_unchanged(
            &self.admitted,
            bucket,
            prefix,
            |_| true,
            crate::deltaglider::Unconditional::Refused,
        );
        match crate::deltaglider::spool::as_background(rewrite).await {
            Ok(Some((crate::deltaglider::Rewritten::Done { bytes }, _))) => bytes,
            other => panic!("reference rewrite: {:?}", other.map(|o| o.map(|(r, _)| r))),
        }
    }

    /// The re-stamp of a destination delta whose metadata a backend
    /// stripped, run on the stored delta at `key`.
    pub async fn heal(&self, bucket: &str, key: &str) {
        let head = self.engine.head(bucket, key).await.expect("head");
        assert_eq!(head.storage_info.label(), "delta", "{bucket}/{key}");
        let request = request(&self.admitted, (bucket, key), (bucket, key));
        let heal = crate::transfer::fast_path::heal_in_place(&self.engine, request, &head);
        crate::deltaglider::spool::as_background(heal)
            .await
            .expect("heal");
    }
}
