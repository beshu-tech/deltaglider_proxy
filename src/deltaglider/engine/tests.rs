// SPDX-License-Identifier: BUSL-1.1

use super::construction::{
    native_encryption_for, resolve_legacy_shim, wrap_backend_with_encryption, KeyIdCollisionCheck,
};
use super::metadata::reference_integrity_ok;
use super::*;
use crate::storage::DynStorageBackend;

// ──────────────────────────────────────────────────────────────
// Step 2: per-backend wrapping + key_id collision detection
// ──────────────────────────────────────────────────────────────

/// Fake inner backend that records nothing — used only to check
/// that `wrap_backend_with_encryption` constructs without error
/// for every mode. Actual put/get semantics are covered by the
/// CountingBackend tests in `storage::encrypting::tests::wrapper_tests`.
struct NullInner;

impl crate::storage::StorageBackend for NullInner {
    fn presents_stored_etag(&self, _bucket: &str) -> bool {
        false
    }

    async fn needs_legacy_ref_key_conversion(
        &self,
        bucket: &str,
        prefix: &str,
        filename: &str,
    ) -> Result<bool, StorageError> {
        let _ = (bucket, prefix, filename);
        Ok(false)
    }

    async fn convert_legacy_ref_key(
        &self,
        bucket: &str,
        prefix: &str,
        filename: &str,
    ) -> Result<Option<crate::types::FileMetadata>, StorageError> {
        let _ = (bucket, prefix, filename);
        Ok(None)
    }
    async fn copy_within(
        &self,
        v: crate::storage::ObjectVariant,
        s: crate::storage::ObjectAt<'_>,
        d: crate::storage::ObjectAt<'_>,
        src: &crate::types::FileMetadata,
        m: &crate::types::FileMetadata,
    ) -> Result<crate::storage::CopyOutcome, crate::storage::StorageError> {
        let _ = (v, s, d, src, m);
        Ok(crate::storage::CopyOutcome::Unsupported)
    }

    async fn reference_fence(
        &self,
        b: &str,
        p: &str,
    ) -> Result<crate::storage::RefFence, crate::storage::StorageError> {
        crate::storage::unfenced_reference_fence(self, b, p).await
    }
    async fn reference_fence_with_metadata(
        &self,
        b: &str,
        p: &str,
    ) -> Result<
        (crate::storage::RefFence, Option<crate::types::FileMetadata>),
        crate::storage::StorageError,
    > {
        crate::storage::unfenced_reference_fence_with_metadata(self, b, p).await
    }
    async fn write_reference(
        &self,
        _: &str,
        _: &str,
        _: crate::storage::RefWrite<'_>,
        _proof: &crate::deltaglider::RefWriteProof,
    ) -> Result<(), crate::storage::StorageError> {
        Ok(())
    }
    async fn write_reference_fenced(
        &self,
        b: &str,
        p: &str,
        op: crate::storage::RefWrite<'_>,
        _: &crate::storage::RefFence,
        proof: &crate::deltaglider::RefWriteProof,
    ) -> Result<crate::storage::RefFence, crate::storage::StorageError> {
        crate::storage::unfenced_reference_write(self, b, p, op, proof).await
    }
    async fn create_bucket(&self, _: &str) -> Result<(), crate::storage::StorageError> {
        Ok(())
    }
    async fn delete_bucket(&self, _: &str) -> Result<(), crate::storage::StorageError> {
        Ok(())
    }
    async fn list_buckets(&self) -> Result<Vec<String>, crate::storage::StorageError> {
        Ok(vec![])
    }
    async fn list_buckets_with_dates(
        &self,
    ) -> Result<Vec<(String, chrono::DateTime<chrono::Utc>)>, crate::storage::StorageError> {
        Ok(vec![])
    }
    async fn head_bucket(&self, _: &str) -> Result<bool, crate::storage::StorageError> {
        Ok(true)
    }
    async fn confirm_reachable(&self, _: &str) -> Result<(), crate::storage::StorageError> {
        Ok(())
    }
    async fn get_object(
        &self,
        _: &str,
        _: &str,
        _: crate::storage::StoredObject<'_>,
    ) -> Result<Vec<u8>, crate::storage::StorageError> {
        Ok(vec![])
    }

    async fn delete_object(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: crate::storage::ObjectVariant,
    ) -> Result<(), crate::storage::StorageError> {
        Ok(())
    }

    async fn put_object(
        &self,
        _: &str,
        _: &str,
        _: crate::storage::StoredWrite<'_>,
        body: crate::storage::PutBody<'_>,
        _: &crate::types::FileMetadata,
    ) -> Result<(), crate::storage::StorageError> {
        body.read_all_for_test().await?;
        Ok(())
    }

    async fn put_if_unchanged(
        &self,
        _: &str,
        _: &str,
        _: crate::storage::RewriteTarget<'_>,
        body: crate::storage::PutBody<'_>,
        _: &crate::types::FileMetadata,
        _: &str,
    ) -> Result<crate::storage::WriteIf, crate::storage::StorageError> {
        body.read_all_for_test().await?;
        Ok(crate::storage::WriteIf::Written)
    }

    async fn head_object(
        &self,
        _: &str,
        _: &str,
        _: crate::storage::StoredObject<'_>,
    ) -> Result<crate::types::FileMetadata, crate::storage::StorageError> {
        Err(crate::storage::StorageError::Other("null".into()))
    }

    async fn has_reference(&self, _: &str, _: &str) -> Result<bool, StorageError> {
        Ok(false)
    }
    async fn get_passthrough_metadata_for_rewrite(
        &self,
        _: &str,
        _: &str,
        _: &str,
    ) -> Result<
        (crate::types::FileMetadata, crate::storage::RewriteBasis),
        crate::storage::StorageError,
    > {
        Err(crate::storage::StorageError::Other("null".into()))
    }
    async fn flush_pending(&self) -> Result<(), crate::storage::StorageError> {
        Ok(())
    }
    async fn open_object(
        &self,
        b: &str,
        p: &str,
        o: crate::storage::StoredObject<'_>,
    ) -> Result<crate::storage::ObjectRead, crate::storage::StorageError> {
        crate::storage::open_object_by_parts(self, b, p, o).await
    }

    async fn open_reference_source(
        &self,
        b: &str,
        p: &str,
    ) -> Result<crate::storage::ReferenceSource, crate::storage::StorageError> {
        crate::storage::open_reference_source_by_parts(self, b, p).await
    }

    async fn open_passthrough_range(
        &self,
        b: &str,
        p: &str,
        f: &str,
        start: u64,
        end: u64,
    ) -> Result<crate::storage::RangeRead, crate::storage::StorageError> {
        crate::storage::open_passthrough_range_by_parts(self, b, p, f, start, end).await
    }
    async fn listing_tokens(
        &self,
        _: &str,
        objects: &[(String, crate::types::FileMetadata)],
    ) -> Vec<Option<crate::storage::ListedToken>> {
        vec![None; objects.len()]
    }
    async fn keep_listing_token(&self, _: &str, _: &crate::storage::ListedToken) {}
    async fn read_key_claim(
        &self,
        _: &str,
    ) -> Result<Option<crate::storage::KeyClaim>, crate::storage::StorageError> {
        Ok(None)
    }
    async fn write_key_claim(
        &self,
        _: &str,
        _: crate::storage::ClaimWrite<'_>,
    ) -> Result<crate::storage::ClaimOutcome, crate::storage::StorageError> {
        Ok(crate::storage::ClaimOutcome::Written)
    }
    async fn read_conversion_marker(
        &self,
        _: &str,
    ) -> Result<crate::storage::MarkerRead, crate::storage::StorageError> {
        Ok(crate::storage::MarkerRead {
            marker: None,
            server_now: None,
        })
    }
    async fn write_conversion_marker(
        &self,
        _: &str,
        _: crate::storage::MarkerWrite<'_>,
    ) -> Result<crate::storage::ClaimOutcome, crate::storage::StorageError> {
        Ok(crate::storage::ClaimOutcome::Written)
    }
    async fn conversion(
        &self,
        _bucket: &str,
        _op: crate::storage::encrypting::conversion::ConversionOp,
    ) -> Result<crate::storage::encrypting::conversion::ConversionReply, crate::storage::StorageError>
    {
        Ok(crate::storage::encrypting::conversion::ConversionReply::NotEncrypted)
    }
    async fn purge_plaintext_versions(
        &self,
        _bucket: &str,
        _cursor: Option<&str>,
    ) -> Result<crate::storage::VersionPurgePage, crate::storage::StorageError> {
        Ok(crate::storage::VersionPurgePage::default())
    }
    async fn scan_deltaspace(
        &self,
        _: &str,
        _: &str,
    ) -> Result<Vec<crate::types::FileMetadata>, crate::storage::StorageError> {
        Ok(vec![])
    }
    async fn list_deltaspaces(&self, _: &str) -> Result<Vec<String>, crate::storage::StorageError> {
        Ok(vec![])
    }
    async fn list_reference_prefixes(
        &self,
        _: &str,
        _: &str,
    ) -> Result<Vec<String>, crate::storage::StorageError> {
        Ok(vec![])
    }
    async fn total_size(&self, _: Option<&str>) -> Result<u64, crate::storage::StorageError> {
        Ok(0)
    }
    async fn put_directory_marker(
        &self,
        _: &str,
        _: &str,
    ) -> Result<(), crate::storage::StorageError> {
        Ok(())
    }
    async fn bulk_list_objects(
        &self,
        _: &str,
        _: &str,
    ) -> Result<Vec<(String, crate::types::FileMetadata)>, crate::storage::StorageError> {
        Ok(vec![])
    }
    async fn enrich_list_metadata(
        &self,
        _: &str,
        o: Vec<(String, crate::types::FileMetadata)>,
    ) -> Result<Vec<(String, crate::types::FileMetadata)>, crate::storage::StorageError> {
        Ok(o)
    }
}

const HEX32_KEY_A: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const HEX32_KEY_B: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

#[test]
fn test_wrap_backend_with_none_mode_wraps_anyway() {
    // Even mode:none gets wrapped — the sniffer defense
    // (xattr-strip case, B9 from the earlier audit) needs the
    // wrapper in the pipeline to fire. This test just verifies
    // construction succeeds; the sniffer behaviour itself is
    // covered in `storage::encrypting::tests::wrapper_tests::test_stripped_xattr_*`.
    let inner: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(NullInner);
    let mut coll = KeyIdCollisionCheck::new();
    let wrapped = wrap_backend_with_encryption(
        "some-backend",
        inner,
        &crate::config::BackendEncryptionConfig::default(),
        &[],
        &mut coll,
    );
    assert!(wrapped.is_ok());
}

#[test]
fn test_wrap_backend_with_aes_mode_accepts_hex_key() {
    let inner: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(NullInner);
    let mut coll = KeyIdCollisionCheck::new();
    let wrapped = wrap_backend_with_encryption(
        "enc-backend",
        inner,
        &crate::config::BackendEncryptionConfig::Aes256GcmProxy {
            previous_locations: Vec::new(),
            opaque_etag: false,
            key: Some(HEX32_KEY_A.into()),
            key_id: Some("abc".into()),
            legacy_key: None,
            legacy_key_id: None,
        },
        &[],
        &mut coll,
    );
    assert!(
        wrapped.is_ok(),
        "well-formed hex key + id must wrap cleanly"
    );
}

#[test]
fn test_wrap_backend_with_aes_mode_rejects_malformed_hex() {
    let inner: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(NullInner);
    let mut coll = KeyIdCollisionCheck::new();
    let result = wrap_backend_with_encryption(
        "bad",
        inner,
        &crate::config::BackendEncryptionConfig::Aes256GcmProxy {
            previous_locations: Vec::new(),
            opaque_etag: false,
            key: Some("not-hex!".into()),
            key_id: None,
            legacy_key: None,
            legacy_key_id: None,
        },
        &[],
        &mut coll,
    );
    // Box<DynStorageBackend<'static>> doesn't impl Debug, so we can't use
    // `.unwrap_err()`; destructure by hand.
    let err = match result {
        Ok(_) => panic!("malformed hex must error"),
        Err(e) => e,
    };
    let msg = format!("{err}");
    assert!(
        msg.contains("hex") || msg.contains("32 bytes"),
        "malformed hex must produce a hex-shaped error, got: {msg}"
    );
}

#[test]
fn test_key_id_collision_detected_at_construction() {
    // Two backends with the SAME explicit key_id but DIFFERENT
    // keys must fail at construction time. The read-side check
    // in EncryptingBackend.decrypt_if_needed would then fire on
    // every cross-backend read; surfacing it at startup beats
    // silent per-read failures in production.
    let mut coll = KeyIdCollisionCheck::new();
    let first = wrap_backend_with_encryption(
        "a",
        DynStorageBackend::new_box(NullInner),
        &crate::config::BackendEncryptionConfig::Aes256GcmProxy {
            previous_locations: Vec::new(),
            opaque_etag: false,
            key: Some(HEX32_KEY_A.into()),
            key_id: Some("shared-id".into()),
            legacy_key: None,
            legacy_key_id: None,
        },
        &[],
        &mut coll,
    );
    assert!(first.is_ok());
    let second = wrap_backend_with_encryption(
        "b",
        DynStorageBackend::new_box(NullInner),
        &crate::config::BackendEncryptionConfig::Aes256GcmProxy {
            previous_locations: Vec::new(),
            opaque_etag: false,
            key: Some(HEX32_KEY_B.into()),
            key_id: Some("shared-id".into()),
            legacy_key: None,
            legacy_key_id: None,
        },
        &[],
        &mut coll,
    );
    let err = match second {
        Ok(_) => panic!("collision must error"),
        Err(e) => e,
    };
    let msg = format!("{err}");
    assert!(
        msg.contains("shared-id") && msg.contains("DIFFERENT"),
        "expected collision error citing key_id + 'DIFFERENT', got: {msg}"
    );
}

#[test]
fn test_key_id_collision_allowed_with_same_key() {
    // The documented escape hatch: two backends with the same
    // key_id AND the same key bytes are legal — used by operators
    // who want cross-backend portability (e.g. two aliases for
    // the same physical bucket). This must NOT error.
    let mut coll = KeyIdCollisionCheck::new();
    let first = wrap_backend_with_encryption(
        "primary",
        DynStorageBackend::new_box(NullInner),
        &crate::config::BackendEncryptionConfig::Aes256GcmProxy {
            previous_locations: Vec::new(),
            opaque_etag: false,
            key: Some(HEX32_KEY_A.into()),
            key_id: Some("portable".into()),
            legacy_key: None,
            legacy_key_id: None,
        },
        &[],
        &mut coll,
    );
    assert!(first.is_ok());
    let second = wrap_backend_with_encryption(
        "replica",
        DynStorageBackend::new_box(NullInner),
        &crate::config::BackendEncryptionConfig::Aes256GcmProxy {
            previous_locations: Vec::new(),
            opaque_etag: false,
            key: Some(HEX32_KEY_A.into()),
            key_id: Some("portable".into()),
            legacy_key: None,
            legacy_key_id: None,
        },
        &[],
        &mut coll,
    );
    match second {
        Ok(_) => { /* expected */ }
        Err(e) => {
            panic!("same id + same key must be allowed (portability escape hatch), got: {e}")
        }
    }
}

#[test]
fn test_wrap_backend_sse_modes_wrap_for_sniffer_defense() {
    // Step 4: SSE-KMS and SSE-S3 delegate encryption to AWS (see
    // `native_encryption_for` + `S3Backend::new`). The proxy
    // wrapper is STILL constructed for those modes — it holds no
    // proxy key, but it keeps the sniffer defense in the read
    // path for the xattr-strip scenario.
    let mut coll = KeyIdCollisionCheck::new();
    let wrapped = wrap_backend_with_encryption(
        "s3-kms",
        DynStorageBackend::new_box(NullInner),
        &crate::config::BackendEncryptionConfig::SseKms {
            kms_key_id: "arn:aws:kms:us-east-1:1:key/x".into(),
            bucket_key_enabled: true,
            legacy_key: None,
            legacy_key_id: None,
        },
        &[],
        &mut coll,
    );
    assert!(wrapped.is_ok());

    let wrapped2 = wrap_backend_with_encryption(
        "s3-aes",
        DynStorageBackend::new_box(NullInner),
        &crate::config::BackendEncryptionConfig::SseS3 {
            legacy_key: None,
            legacy_key_id: None,
        },
        &[],
        &mut coll,
    );
    assert!(wrapped2.is_ok());
}

#[test]
fn test_native_encryption_for_maps_modes_correctly() {
    use crate::config::BackendEncryptionConfig as E;
    use crate::storage::NativeEncryptionConfig as N;

    // Non-native modes produce N::None; the S3Backend gets no
    // SSE headers, and `EncryptingBackend` handles encryption
    // at the wrapper layer (or nothing, for mode:none).
    assert!(matches!(native_encryption_for(&E::default()), N::None));
    assert!(matches!(
        native_encryption_for(&E::Aes256GcmProxy {
            previous_locations: Vec::new(),
            opaque_etag: false,
            key: Some("hex".into()),
            key_id: None,
            legacy_key: None,
            legacy_key_id: None,
        }),
        N::None
    ));

    // SseS3 → N::SseS3 — AES256 headers, no KMS.
    assert!(matches!(
        native_encryption_for(&E::SseS3 {
            legacy_key: None,
            legacy_key_id: None,
        }),
        N::SseS3
    ));

    // SseKms → N::SseKms with the ARN and bucket_key_enabled
    // threaded through verbatim.
    match native_encryption_for(&E::SseKms {
        kms_key_id: "arn:aws:kms:us-east-1:111:key/abc".into(),
        bucket_key_enabled: false,
        legacy_key: None,
        legacy_key_id: None,
    }) {
        N::SseKms {
            kms_key_id,
            bucket_key_enabled,
        } => {
            assert_eq!(kms_key_id, "arn:aws:kms:us-east-1:111:key/abc");
            assert!(!bucket_key_enabled);
        }
        other => panic!("expected SseKms, got {other:?}"),
    }
}

// ──────────────────────────────────────────────────────────────
// Step 5: decrypt-only shim resolution
// ──────────────────────────────────────────────────────────────

#[test]
fn test_resolve_legacy_shim_absent_is_none_none() {
    // A mode with no legacy_* fields set returns (None, None).
    // The wrapper treats (None, None) as "no shim" — the
    // one-sided case (legacy_key without legacy_key_id or vice
    // versa) is silently ignored here, matching the bilateral
    // check in `pick_decrypt_key`.
    let (k, kid) = resolve_legacy_shim(
        "b",
        &crate::config::BackendEncryptionConfig::Aes256GcmProxy {
            previous_locations: Vec::new(),
            opaque_etag: false,
            key: Some(HEX32_KEY_A.into()),
            key_id: None,
            legacy_key: None,
            legacy_key_id: None,
        },
    )
    .unwrap();
    assert!(k.is_none());
    assert!(kid.is_none());
}

#[test]
fn one_key_has_one_id_on_a_backend() {
    let a = crate::storage::EncryptionKey::from_hex(HEX32_KEY_A).unwrap();
    let b = crate::storage::EncryptionKey::from_hex(&"cd".repeat(32)).unwrap();
    assert!(super::construction::one_id_per_key("b", [("x", &a), ("y", &b)].into_iter()).is_ok());
    assert!(super::construction::one_id_per_key("b", [("x", &a), ("x", &a)].into_iter()).is_ok());
    let err = super::construction::one_id_per_key("b", [("x", &a), ("y", &a)].into_iter())
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("two ids") && err.contains("'x'") && err.contains("'y'"),
        "{err}"
    );
}

#[test]
fn a_derived_key_id_is_the_keys_fingerprint() {
    // `fp-` + 16 lowercase hex chars; the key alone decides it, so two
    // backends with one key share it and a rename changes nothing.
    let key = crate::storage::EncryptionKey::from_hex(&"ab".repeat(32)).unwrap();
    let id = crate::storage::encrypting::fingerprint_label(&key);
    let hex = id.strip_prefix("fp-").expect("fp- prefix");
    assert_eq!(hex.len(), 16, "{id}");
    assert!(hex
        .chars()
        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    assert_eq!(id, crate::storage::encrypting::fingerprint_label(&key));
    let other = crate::storage::EncryptionKey::from_hex(&"cd".repeat(32)).unwrap();
    assert_ne!(id, crate::storage::encrypting::fingerprint_label(&other));
}

#[test]
fn test_reference_integrity_empty_expected_is_pass() {
    // Out-of-band / CLI-uploaded references carry no recorded checksum.
    // We cannot verify, so this must pass (the downstream per-object
    // checksum is the safety net) — NOT regress the passthrough case.
    assert!(reference_integrity_ok("deadbeef", "").is_ok());
    assert!(reference_integrity_ok("", "").is_ok());
}

#[test]
fn test_reference_integrity_match_is_pass() {
    assert!(reference_integrity_ok("abc123", "abc123").is_ok());
}

#[test]
fn test_reference_integrity_mismatch_returns_expected() {
    // A present-but-disagreeing checksum means the on-disk reference is
    // corrupt; the caller must fail fast and skip caching.
    let err = reference_integrity_ok("actual_hash", "expected_hash")
        .expect_err("mismatch must be rejected");
    assert_eq!(err, "expected_hash");
}

#[test]
fn test_resolve_legacy_shim_explicit_kid_wins() {
    // Operator pinned both legacy_key AND legacy_key_id; the
    // resolver uses the explicit id verbatim.
    let (k, kid) = resolve_legacy_shim(
        "b",
        &crate::config::BackendEncryptionConfig::SseKms {
            kms_key_id: "arn".into(),
            bucket_key_enabled: true,
            legacy_key: Some(HEX32_KEY_B.into()),
            legacy_key_id: Some("explicit-legacy".into()),
        },
    )
    .unwrap();
    assert!(k.is_some());
    assert_eq!(kid.as_deref(), Some("explicit-legacy"));
}

#[test]
fn test_resolve_legacy_shim_works_on_mode_none() {
    // Regression for correctness x-ray C2: before the fix,
    // BackendEncryptionConfig::None was a unit variant with no
    // legacy_key field. Serde would silently drop legacy_key +
    // legacy_key_id from `{mode: none, legacy_key: ..., legacy_key_id: ...}`,
    // and recipe (D) in the docs (disable encryption but keep
    // reading historical objects) was dead-on-arrival.
    //
    // The fix promoted `None` to a struct variant with the same
    // legacy_* fields as the other modes. This test pins the
    // end-to-end shape — parsing + shim resolution — to make
    // sure a future refactor doesn't regress recipe (D).
    let yaml = r#"
mode: none
legacy_key: "0101010101010101010101010101010101010101010101010101010101010101"
legacy_key_id: "old-kid"
"#;
    let enc: crate::config::BackendEncryptionConfig =
        serde_yaml::from_str(yaml).expect("mode:none with legacy_key must parse");
    assert_eq!(
        enc.legacy_key().map(str::to_string),
        Some("0101010101010101010101010101010101010101010101010101010101010101".to_string())
    );
    assert_eq!(enc.legacy_key_id(), Some("old-kid"));
    let (key, kid) = resolve_legacy_shim("b", &enc).unwrap();
    assert!(
        key.is_some(),
        "mode:none + legacy_key must activate the decrypt-only shim"
    );
    assert_eq!(kid.as_deref(), Some("old-kid"));
}

#[test]
fn a_legacy_key_without_an_id_gets_its_fingerprint() {
    // One key, one id: a legacy key with the primary's bytes has the
    // primary's id, so an object of that key reads with either slot.
    let key = crate::storage::EncryptionKey::from_hex(HEX32_KEY_A).unwrap();
    let (_, legacy_id) = resolve_legacy_shim(
        "b",
        &crate::config::BackendEncryptionConfig::SseS3 {
            legacy_key: Some(HEX32_KEY_A.into()),
            legacy_key_id: None,
        },
    )
    .unwrap();
    assert_eq!(
        legacy_id,
        Some(crate::storage::encrypting::fingerprint_label(&key))
    );
}

#[test]
fn test_resolve_legacy_shim_rejects_bad_hex() {
    // Bad hex in legacy_key surfaces at construction time with
    // the backend name in the error message.
    let result = resolve_legacy_shim(
        "my-backend",
        &crate::config::BackendEncryptionConfig::Aes256GcmProxy {
            previous_locations: Vec::new(),
            opaque_etag: false,
            key: None,
            key_id: None,
            legacy_key: Some("not-hex".into()),
            legacy_key_id: None,
        },
    );
    // EncryptionKey doesn't impl Debug (to prevent key leakage
    // via panic messages), so we destructure by hand.
    let err = match result {
        Ok(_) => panic!("bad legacy_key hex must error"),
        Err(e) => e,
    };
    let msg = format!("{err}");
    assert!(
        msg.contains("my-backend") && (msg.contains("hex") || msg.contains("32 bytes")),
        "bad legacy_key hex must cite backend name + hex/length, got: {msg}"
    );
}

#[test]
fn test_local_prefix_could_match() {
    // Empty prefix matches everything
    assert!(DeltaGliderEngine::<FilesystemBackend>::local_prefix_could_match("releases/v1.0", ""));
    assert!(DeltaGliderEngine::<FilesystemBackend>::local_prefix_could_match("", ""));

    // Prefix drills into a deltaspace
    assert!(
        DeltaGliderEngine::<FilesystemBackend>::local_prefix_could_match(
            "releases/v1.0",
            "releases/v1.0/"
        )
    );
    assert!(
        DeltaGliderEngine::<FilesystemBackend>::local_prefix_could_match(
            "releases/v1.0",
            "releases/v1.0/app"
        )
    );

    // Prefix is broader than deltaspace
    assert!(
        DeltaGliderEngine::<FilesystemBackend>::local_prefix_could_match(
            "releases/v1.0",
            "releases/"
        )
    );
    assert!(
        DeltaGliderEngine::<FilesystemBackend>::local_prefix_could_match("releases/v1.0", "rel")
    );

    // No match — disjoint paths
    assert!(
        !DeltaGliderEngine::<FilesystemBackend>::local_prefix_could_match(
            "releases/v1.0",
            "backups/"
        )
    );
    assert!(
        !DeltaGliderEngine::<FilesystemBackend>::local_prefix_could_match(
            "releases/v1.0",
            "staging/"
        )
    );

    // Root local prefix (empty) — matches only prefixes without '/'
    assert!(DeltaGliderEngine::<FilesystemBackend>::local_prefix_could_match("", "app"));
    assert!(!DeltaGliderEngine::<FilesystemBackend>::local_prefix_could_match("", "releases/"));
}

/// `metadata=true` (D1): a listed entry needs a HEAD only when the listing
/// does not know its logical size (a facts miss). A delta, or a
/// delta-eligible key stored as passthrough, lists its facts as it is.
#[test]
fn list_entry_needs_head_only_for_a_facts_miss() {
    use crate::storage::list_size_cache::ListedSize;
    let needs = DeltaGliderEngine::<FilesystemBackend>::list_entry_needs_head;
    assert!(needs(ListedSize::StoredOnly));
    assert!(!needs(ListedSize::Listed));
    assert!(!needs(ListedSize::Cached));
}

/// X-ray H3: a throttle-aborted HEAD sweep returns delta STUBS (empty
/// ref_sha256, stored delta_size). Those must be detected so the caller
/// skips caching them — else a later HEAD/GET serves the stub's wrong
/// (stored, not original) size from the poisoned cache.
#[test]
fn unresolved_delta_stub_is_detected() {
    use crate::types::StorageInfo;
    let stub = {
        let mut m = FileMetadata::fallback(
            "app.zip".to_string(),
            123,
            "etag".to_string(),
            chrono::Utc::now(),
            None,
            StorageInfo::delta_stub(123),
        );
        m.storage_info = StorageInfo::delta_stub(123);
        m
    };
    assert!(
        DeltaGliderEngine::<FilesystemBackend>::is_unresolved_delta_stub(&stub),
        "empty-ref_sha256 delta must be recognised as an unresolved stub"
    );
    // A genuinely HEAD-resolved delta (populated ref_sha256) is cacheable.
    let mut resolved = stub.clone();
    resolved.storage_info = StorageInfo::Delta {
        ref_path: "reference.bin".into(),
        ref_sha256: "realsha".into(),
        delta_size: 123,
        delta_cmd: "xdelta3".into(),
    };
    assert!(
        !DeltaGliderEngine::<FilesystemBackend>::is_unresolved_delta_stub(&resolved),
        "resolved delta must be cacheable"
    );
    // Passthrough is never a stub.
    let pt = FileMetadata::fallback(
        "x.png".into(),
        10,
        "e".into(),
        chrono::Utc::now(),
        None,
        StorageInfo::Passthrough,
    );
    assert!(!DeltaGliderEngine::<FilesystemBackend>::is_unresolved_delta_stub(&pt));
}

/// Issue #116 P0.1: a backend in `aes256-gcm-proxy` mode with no key must
/// never store plaintext. Every object write fails closed; reads (of a
/// plaintext object written before, here) keep working.
#[tokio::test]
async fn a_proxy_backend_without_a_key_refuses_writes_and_keeps_reads() {
    use crate::storage::StorageBackend;
    let tmp = tempfile::tempdir().unwrap();
    let fs = crate::storage::FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
        .await
        .unwrap();
    fs.create_bucket("b").await.unwrap();
    let meta = crate::types::FileMetadata::fallback(
        "old.bin".into(),
        3,
        "md5".into(),
        chrono::Utc::now(),
        None,
        crate::types::StorageInfo::Passthrough,
    );
    // An object stored before the key went missing (plaintext).
    fs.put_passthrough("b", "", "old.bin", bytes::Bytes::from_static(b"old"), &meta)
        .await
        .unwrap();
    let mut coll = KeyIdCollisionCheck::new();
    let wrapped = match wrap_backend_with_encryption(
        "keyless",
        DynStorageBackend::new_box(fs),
        &crate::config::BackendEncryptionConfig::Aes256GcmProxy {
            previous_locations: Vec::new(),
            opaque_etag: false,
            key: None,
            key_id: None,
            legacy_key: None,
            legacy_key_id: None,
        },
        &[],
        &mut coll,
    ) {
        Ok(w) => w,
        Err(e) => panic!("construction must succeed (reads stay available): {e}"),
    };
    let put = wrapped
        .put_passthrough(
            "b",
            "",
            "new.bin",
            bytes::Bytes::from_static(b"secret"),
            &meta,
        )
        .await;
    let err = put.expect_err("a keyless proxy backend must refuse the write");
    assert!(
        format!("{err}").contains("no key"),
        "the error must name the cause: {err}"
    );
    let chunked = wrapped
        .put_passthrough_chunked(
            "b",
            "",
            "new2.bin",
            &[bytes::Bytes::from_static(b"s")],
            &meta,
        )
        .await;
    assert!(chunked.is_err(), "the chunked write must be refused too");
    assert!(
        !tmp.path().join("b").join("new.bin").exists(),
        "no plaintext object may reach the disk"
    );
    // The bucket encrypts, so its plaintext history is refused (#120)
    // outside a conversion window (`read_rule_tests`).
    assert!(wrapped.get_passthrough("b", "", "old.bin").await.is_err());
}

/// Final review: the refusal of a native SSE bucket on a filesystem
/// backend had a broken string continuation ("is a              filesystem").
#[test]
fn a_native_bucket_on_a_filesystem_backend_names_it_in_one_sentence() {
    let cfg = crate::config::Config::from_yaml_str(
        "storage:\n  filesystem: /tmp/dgp-native-fs\n  buckets:\n    db-archive: { encryption: { mode: sse-s3 } }\n",
    )
    .unwrap();
    let err = super::construction::refuse_native_overrides_off_s3(
        "default",
        cfg.backend_by_name("default").unwrap(),
        &cfg.bucket_encryption_overrides(),
    )
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("backend 'default' is a filesystem backend: native modes need S3"),
        "{err}"
    );
}

/// R3-09: a HEAD of a key on a filesystem backend whose data directory is
/// gone is no "not found": internal readers (event replication, Verify)
/// would drop the key or report it missing.
#[tokio::test]
async fn a_head_on_a_vanished_data_directory_is_not_a_miss() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("data");
    let cfg = crate::config::Config::from_yaml_str(&format!(
        "storage:\n  filesystem: {}\n",
        root.display()
    ))
    .unwrap();
    let engine = DynEngine::new(&cfg, None).await.unwrap();
    std::fs::create_dir_all(root.join("b")).unwrap();
    assert!(engine.head("b", "k").await.unwrap_err().is_not_found());
    std::fs::remove_dir_all(&root).unwrap();
    let err = engine.head("b", "k").await.unwrap_err();
    assert!(
        matches!(err, EngineError::Storage(StorageError::Unavailable(_))),
        "{err:?}"
    );
}
