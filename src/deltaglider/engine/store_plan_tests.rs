// SPDX-License-Identifier: BUSL-1.1

//! The store decision, pinned for BOTH delta-eligible PUT paths: the buffered
//! `store` and the streaming `store_spooled_delta`. Every case runs through
//! both and expects the same outcome (strategy, baseline, stored variants,
//! metadata, usage accounting).

use super::*;
use crate::census::{Census, CensusRow};
use crate::config::Config;
use crate::deltaglider::RelayPart;
use md5::{Digest, Md5};
use sha2::Sha256;

#[derive(Clone, Copy, Debug)]
enum Path {
    Buffered,
    Spooled,
}

const PATHS: [Path; 2] = [Path::Buffered, Path::Spooled];

struct Harness {
    _tmp: tempfile::TempDir,
    usage: Arc<Census>,
    engine: DynEngine,
}

/// Bucket `b` compresses; bucket `nocomp` has `compression: false`.
async fn harness() -> Harness {
    harness_with(|engine| engine).await
}

/// [`harness`] with its engine changed by `adapt` (another spool).
async fn harness_with(adapt: impl FnOnce(DynEngine) -> DynEngine) -> Harness {
    let tmp = tempfile::tempdir().unwrap();
    let yaml = format!(
        r#"
storage:
  backends:
    - name: local-disk
      type: filesystem
      path: {}
  buckets:
    bkt:
      backend: local-disk
    nocomp:
      backend: local-disk
      compression: false
"#,
        crate::storage::marked_root(tmp.path()).display()
    );
    let cfg = Config::from_yaml_str(&yaml).unwrap();
    let usage = Arc::new(Census::in_memory().unwrap());
    let engine = DeltaGliderEngine::new(&cfg, None)
        .await
        .unwrap()
        .with_census(Some(usage.clone()));
    let engine = adapt(engine);
    engine.create_bucket("bkt").await.unwrap();
    engine.create_bucket("nocomp").await.unwrap();
    Harness {
        _tmp: tmp,
        usage,
        engine,
    }
}

fn noise(seed: u64, n: usize) -> Vec<u8> {
    let mut x = seed;
    (0..n)
        .map(|_| {
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            (x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 56) as u8
        })
        .collect()
}

fn near(v: &[u8]) -> Vec<u8> {
    let mut v = v.to_vec();
    v[1000..1100].fill(0xAB);
    v
}

fn user_meta() -> HashMap<String, String> {
    HashMap::from([("owner".to_string(), "ci-uploader".to_string())])
}

async fn put_as(
    h: &Harness,
    path: Path,
    bucket: &str,
    key: &str,
    data: &[u8],
    multipart_etag: Option<&str>,
) -> Result<StoreResult, EngineError> {
    let ct = Some("application/zip".to_string());
    match path {
        Path::Buffered => match multipart_etag {
            None => {
                h.engine
                    .store(
                        crate::maintenance::gate::Admitted::for_test(),
                        bucket,
                        key,
                        data,
                        ct,
                        user_meta(),
                    )
                    .await
            }
            Some(e) => {
                let lock = h
                    .engine
                    .lock_object_write(
                        crate::maintenance::gate::Admitted::for_test(),
                        bucket,
                        key,
                        crate::types::WriteOrigin::Client,
                    )
                    .await;
                h.engine
                    .store_with_multipart_etag(
                        &lock,
                        bucket,
                        key,
                        data,
                        ct,
                        user_meta(),
                        e.to_string(),
                    )
                    .await
            }
        },
        Path::Spooled => {
            let spool = h.engine.spool_acquire_ungated(data.len() as u64).await?;
            tokio::fs::write(spool.path(), data).await.unwrap();
            h.engine
                .store_spooled_delta(
                    &h.engine
                        .lock_object_write(
                            crate::maintenance::gate::Admitted::for_test(),
                            bucket,
                            key,
                            crate::types::WriteOrigin::Client,
                        )
                        .await,
                    bucket,
                    key,
                    &spool,
                    data.len() as u64,
                    ct,
                    user_meta(),
                    multipart_etag.map(str::to_string),
                    None,
                )
                .await
        }
    }
}

async fn put(h: &Harness, path: Path, key: &str, data: &[u8]) -> StoreResult {
    put_as(h, path, "bkt", key, data, None)
        .await
        .unwrap_or_else(|e| panic!("{path:?} {key}: {e}"))
}

async fn has_reference(h: &Harness, bucket: &str, dsid: &str) -> bool {
    h.engine
        .storage()
        .has_reference(bucket, dsid)
        .await
        .unwrap()
}

/// Which stored variants exist at a key: (delta, passthrough).
async fn variants(h: &Harness, dsid: &str, filename: &str) -> (bool, bool) {
    let s = h.engine.storage();
    (
        s.get_delta_metadata("bkt", dsid, filename).await.is_ok(),
        s.get_passthrough_metadata("bkt", dsid, filename)
            .await
            .is_ok(),
    )
}

async fn read_back(h: &Harness, bucket: &str, key: &str) -> Vec<u8> {
    h.engine.retrieve(bucket, key).await.unwrap().0
}

fn row(h: &Harness, bucket: &str) -> (u64, u64, u64) {
    h.usage.flush_pending();
    let r = h.usage.read(bucket).unwrap().unwrap_or(CensusRow {
        object_count: 0,
        logical_bytes: 0,
        stored_bytes: 0,
        last_scan_at: None,
    });
    (r.object_count, r.logical_bytes, r.stored_bytes)
}

#[tokio::test]
async fn a_key_that_is_not_delta_eligible_is_passthrough_without_a_baseline() {
    for path in PATHS {
        let h = harness().await;
        let v = noise(1, 200_000);
        let r = put(&h, path, "img/a.jpg", &v).await;
        assert_eq!(r.metadata.storage_info.label(), "passthrough", "{path:?}");
        assert_eq!(r.stored_size, v.len() as u64, "{path:?}");
        assert_eq!(r.reference_created_bytes, 0, "{path:?}");
        assert!(!has_reference(&h, "bkt", "img").await, "{path:?}");
        assert_eq!(read_back(&h, "bkt", "img/a.jpg").await, v, "{path:?}");
    }
}

#[tokio::test]
async fn a_bucket_with_compression_off_is_passthrough_without_a_baseline() {
    for path in PATHS {
        let h = harness().await;
        let v = noise(1, 200_000);
        let r = put_as(&h, path, "nocomp", "rel/a.zip", &v, None)
            .await
            .unwrap();
        assert_eq!(r.metadata.storage_info.label(), "passthrough", "{path:?}");
        assert!(!has_reference(&h, "nocomp", "rel").await, "{path:?}");
        assert_eq!(read_back(&h, "nocomp", "rel/a.zip").await, v, "{path:?}");
    }
}

/// The first member creates the baseline and stores a self-delta; a close
/// sibling is a delta; an unrelated sibling loses the ratio and is
/// passthrough, and the baseline stays for the deltas that need it.
#[tokio::test]
async fn baseline_then_delta_then_passthrough_sibling() {
    for path in PATHS {
        let h = harness().await;
        let v1 = noise(1, 200_000);
        let r1 = put(&h, path, "rel/a.zip", &v1).await;
        assert_eq!(r1.metadata.storage_info.label(), "delta", "{path:?}");
        assert_eq!(r1.reference_created_bytes, v1.len() as u64, "{path:?}");
        assert!(has_reference(&h, "bkt", "rel").await, "{path:?}");

        let v2 = near(&v1);
        let r2 = put(&h, path, "rel/b.zip", &v2).await;
        assert_eq!(r2.metadata.storage_info.label(), "delta", "{path:?}");
        assert!(r2.stored_size < 10_000, "{path:?}: {}", r2.stored_size);
        assert_eq!(r2.reference_created_bytes, 0, "{path:?}");

        let v3 = noise(3, 200_000);
        let r3 = put(&h, path, "rel/c.zip", &v3).await;
        assert_eq!(r3.metadata.storage_info.label(), "passthrough", "{path:?}");
        assert!(has_reference(&h, "bkt", "rel").await, "{path:?}");

        for (key, v) in [("rel/a.zip", &v1), ("rel/b.zip", &v2), ("rel/c.zip", &v3)] {
            assert_eq!(&read_back(&h, "bkt", key).await, v, "{path:?} {key}");
        }
    }
}

/// An overwrite that changes the strategy removes the other variant.
#[tokio::test]
async fn an_overwrite_that_changes_strategy_removes_the_old_variant() {
    for path in PATHS {
        let h = harness().await;
        let v1 = noise(1, 200_000);
        put(&h, path, "rel/a.zip", &v1).await;
        put(&h, path, "rel/b.zip", &near(&v1)).await;
        assert_eq!(
            variants(&h, "rel", "b.zip").await,
            (true, false),
            "{path:?}"
        );
        let other = noise(9, 200_000);
        put(&h, path, "rel/b.zip", &other).await;
        assert_eq!(
            variants(&h, "rel", "b.zip").await,
            (false, true),
            "{path:?}"
        );
        put(&h, path, "rel/b.zip", &near(&v1)).await;
        assert_eq!(
            variants(&h, "rel", "b.zip").await,
            (true, false),
            "{path:?}"
        );
        assert_eq!(
            read_back(&h, "bkt", "rel/b.zip").await,
            near(&v1),
            "{path:?}"
        );
    }
}

/// Content type, user metadata, hashes and the multipart ETag reach the
/// stored object, whatever the strategy.
#[tokio::test]
async fn metadata_is_stored_on_every_strategy() {
    for path in PATHS {
        let h = harness().await;
        let v1 = noise(1, 200_000);
        let mpe = "\"0123456789abcdef0123456789abcdef-2\"";
        for (key, data, label) in [
            ("rel/a.zip", v1.clone(), "delta"),
            ("rel/c.zip", noise(3, 200_000), "passthrough"),
            ("img/a.jpg", noise(4, 1000), "passthrough"),
        ] {
            let r = put_as(&h, path, "bkt", key, &data, Some(mpe))
                .await
                .unwrap();
            let head = h.engine.head("bkt", key).await.unwrap();
            assert_eq!(head.storage_info.label(), label, "{path:?} {key}");
            assert_eq!(r.metadata.storage_info.label(), label, "{path:?} {key}");
            assert_eq!(head.file_size, data.len() as u64, "{path:?} {key}");
            assert_eq!(head.md5, hex::encode(Md5::digest(&data)), "{path:?} {key}");
            assert_eq!(
                head.file_sha256,
                hex::encode(Sha256::digest(&data)),
                "{path:?} {key}"
            );
            assert_eq!(head.content_type.as_deref(), Some("application/zip"));
            assert_eq!(
                head.user_metadata.get("owner").map(String::as_str),
                Some("ci-uploader"),
                "{path:?} {key}"
            );
            assert_eq!(head.etag(), mpe, "{path:?} {key}");
        }
    }
}

/// Without a multipart ETag the ETag is the body MD5, on every strategy.
#[tokio::test]
async fn a_single_put_etag_is_the_body_md5() {
    for path in PATHS {
        let h = harness().await;
        let v1 = noise(1, 200_000);
        for (key, data) in [
            ("rel/a.zip", v1.clone()),
            ("rel/c.zip", noise(3, 200_000)),
            ("img/a.jpg", noise(4, 1000)),
        ] {
            put(&h, path, key, &data).await;
            let head = h.engine.head("bkt", key).await.unwrap();
            let md5 = hex::encode(Md5::digest(&data));
            assert_eq!(head.etag(), format!("\"{md5}\""), "{path:?} {key}");
        }
    }
}

/// The usage counter after a sequence of PUTs is the same on both paths.
#[tokio::test]
async fn usage_accounting_is_the_same_on_both_paths() {
    let (a, b) = (harness().await, harness().await);
    let v1 = noise(1, 200_000);
    let seq = [
        ("rel/a.zip", v1.clone()),
        ("rel/b.zip", near(&v1)),
        ("rel/c.zip", noise(3, 200_000)),
        ("rel/b.zip", noise(5, 200_000)),
        ("img/a.jpg", noise(4, 1000)),
    ];
    for (key, data) in &seq {
        put(&a, Path::Buffered, key, data).await;
        put(&b, Path::Spooled, key, data).await;
    }
    assert_eq!(row(&a, "bkt").0, 4);
    assert_eq!(row(&a, "bkt"), row(&b, "bkt"));
}

// ---- One rollback rule for both paths (R11). These failed on the streaming
// path before StorePlan: it kept a fresh baseline that no delta used.

/// A tiny first member loses the ratio even against itself (the delta
/// header is larger than the body). It is stored passthrough and the fresh
/// baseline is removed, so the next PUT picks a useful baseline.
#[tokio::test]
async fn a_fresh_baseline_whose_ratio_loses_is_removed() {
    for path in PATHS {
        let h = harness().await;
        let tiny = b"sixteen bytes!!!".to_vec();
        let r = put(&h, path, "rel/a.zip", &tiny).await;
        assert_eq!(r.metadata.storage_info.label(), "passthrough", "{path:?}");
        assert!(!has_reference(&h, "bkt", "rel").await, "{path:?}");
        assert_eq!(r.reference_created_bytes, 0, "{path:?}: removed baseline");
        assert_eq!(read_back(&h, "bkt", "rel/a.zip").await, tiny, "{path:?}");
        // The counter holds the one passthrough object, no baseline bytes.
        assert_eq!(
            row(&h, "bkt"),
            (1, tiny.len() as u64, tiny.len() as u64),
            "{path:?}"
        );
    }
}

/// A PUT that fails after it creates the baseline removes the baseline
/// (here: every codec slot is busy, a retryable SlowDown).
#[tokio::test]
async fn a_failed_put_removes_its_fresh_baseline() {
    for path in PATHS {
        let h = harness().await;
        let all = h.engine.codec_semaphore.available_permits() as u32;
        let busy = h.engine.codec_semaphore.acquire_many(all).await.unwrap();
        let v1 = noise(1, 200_000);
        let r = put_as(&h, path, "bkt", "rel/a.zip", &v1, None).await;
        assert!(
            matches!(r, Err(EngineError::Overloaded(_))),
            "{path:?}: {r:?}"
        );
        assert!(!has_reference(&h, "bkt", "rel").await, "{path:?}");
        drop(busy);
        put(&h, path, "rel/a.zip", &v1).await;
        assert_eq!(read_back(&h, "bkt", "rel/a.zip").await, v1, "{path:?}");
    }
}

/// A single PUT stores no multipart ETag, on every strategy (the streaming
/// passthrough stamped the body MD5 as one).
#[tokio::test]
async fn a_single_put_stores_no_multipart_etag() {
    for path in PATHS {
        let h = harness().await;
        let v1 = noise(1, 200_000);
        for (key, data) in [
            ("rel/a.zip", v1.clone()),
            ("rel/c.zip", noise(3, 200_000)),
            ("img/a.jpg", noise(4, 1000)),
        ] {
            put(&h, path, key, &data).await;
            let head = h.engine.head("bkt", key).await.unwrap();
            assert_eq!(head.multipart_etag, None, "{path:?} {key}");
        }
    }
}

// ---- The pure decision.

use super::store::{EncodeOutcome, StorePlan};

#[test]
fn a_put_tries_a_delta_only_when_compressing_an_eligible_key_that_fits_without_the_hint() {
    for compression in [false, true] {
        for eligible in [false, true] {
            for no_delta in [false, true] {
                for fits in [false, true] {
                    for name_fits in [false, true] {
                        let reason = StorePlan::decline_reason(
                            compression,
                            eligible,
                            no_delta,
                            fits,
                            name_fits,
                        );
                        assert_eq!(
                            reason.is_none(),
                            compression && eligible && !no_delta && fits && name_fits,
                            "compression={compression} eligible={eligible} no_delta={no_delta} \
                             fits={fits} name_fits={name_fits}"
                        );
                    }
                }
            }
        }
    }
}

/// The stored reason names the first failed check, in a fixed order.
#[test]
fn the_decline_reason_names_the_first_failed_check() {
    use crate::types::PassthroughReason as R;
    let why = StorePlan::decline_reason;
    assert_eq!(
        why(false, false, true, false, false),
        Some(R::CompressionDisabled)
    );
    assert_eq!(
        why(true, false, true, false, false),
        Some(R::NoDeltaRequested)
    );
    assert_eq!(
        why(true, false, false, false, false),
        Some(R::NotDeltaEligible)
    );
    assert_eq!(
        why(true, true, false, false, false),
        Some(R::OverMaxObjectSize)
    );
    assert_eq!(
        why(true, true, false, true, false),
        Some(R::DeltaNameTooLong)
    );
    assert_eq!(why(true, true, false, true, true), None);
}

/// F43 (epic #142): the `.delta` form of a name is 6 bytes longer. A name
/// of 250 bytes or more is stored whole, so the same name never succeeds
/// as a whole object and then fails as a delta.
#[test]
fn a_name_too_long_for_a_delta_file_is_stored_whole() {
    use super::store::delta_name_fits;
    assert!(delta_name_fits(&"a".repeat(249)));
    assert!(!delta_name_fits(&"a".repeat(250)));
    assert!(!delta_name_fits(&"a".repeat(255)));
    // Bytes, not characters.
    assert!(!delta_name_fits(&"é".repeat(125)));
    assert!(delta_name_fits(&"é".repeat(124)));
}

#[test]
fn no_delta_hint_is_true_in_any_case_only() {
    use crate::types::no_delta_requested;
    let m = |k: &str, v: &str| HashMap::from([(k.to_string(), v.to_string())]);
    assert!(no_delta_requested(&m("dg-no-delta", "true")));
    assert!(no_delta_requested(&m("DG-No-Delta", " TRUE ")));
    assert!(!no_delta_requested(&m("dg-no-delta", "false")));
    assert!(!no_delta_requested(&m("dg-no-delta", "")));
    assert!(!no_delta_requested(&m("no-delta", "true")));
    assert!(!no_delta_requested(&HashMap::new()));
}

/// Every persisted user-metadata map goes through
/// `FileMetadata::set_user_metadata`, which drops the store hints.
#[test]
fn store_pipeline_sets_user_metadata_through_the_hint_filter() {
    crate::source_scan::subject::require_defined(
        "store_pipeline_sets_user_metadata_through_the_hint_filter",
        &["set_user_metadata", "user_metadata"],
    );
    let src = include_str!("store.rs");
    let production = crate::source_scan::prod_head(src);
    assert!(
        !production.contains(".user_metadata = "),
        "assign user metadata with FileMetadata::set_user_metadata"
    );
}

#[test]
fn decide_truth_table() {
    let encoded = |delta_len| EncodeOutcome::Encoded { delta_len };
    use crate::types::PassthroughReason as R;
    let pass = |remove_fresh_baseline| StorePlan::Passthrough {
        remove_fresh_baseline,
        reason: R::DeltaRatioOverLimit,
    };
    for fresh in [false, true] {
        assert_eq!(
            StorePlan::decide(1000, encoded(10), 0.75, fresh),
            StorePlan::Delta
        );
        assert_eq!(
            StorePlan::decide(1000, encoded(749), 0.75, fresh),
            StorePlan::Delta
        );
        // At the threshold the delta loses, as it always did on the
        // buffered PUT (`ratio >= max` is passthrough).
        assert_eq!(
            StorePlan::decide(1000, encoded(750), 0.75, fresh),
            pass(fresh)
        );
        assert_eq!(
            StorePlan::decide(1000, encoded(2000), 0.75, fresh),
            pass(fresh)
        );
        assert_eq!(
            StorePlan::decide(1000, EncodeOutcome::OverCap, 0.75, fresh),
            pass(fresh)
        );
        // A busy spool is not a poor delta: the reason says which.
        assert_eq!(
            StorePlan::decide(1000, EncodeOutcome::NoSpool, 0.75, fresh),
            StorePlan::Passthrough {
                remove_fresh_baseline: fresh,
                reason: R::DeltaUnavailable
            }
        );
        // An empty body never keeps a delta (ratio 1.0).
        assert_eq!(StorePlan::decide(0, encoded(0), 0.75, fresh), pass(fresh));
        // A ratio limit above 1.0 never keeps a delta that is not smaller than its body.
        assert_eq!(
            StorePlan::decide(1000, encoded(999), 1.5, fresh),
            StorePlan::Delta
        );
        assert_eq!(
            StorePlan::decide(1000, encoded(1000), 1.5, fresh),
            pass(fresh)
        );
        assert_eq!(
            StorePlan::decide(1000, encoded(1200), 1.5, fresh),
            pass(fresh)
        );
    }
}

/// With `max_delta_ratio` above 1.0, a body at the spool threshold whose
/// delta is larger than the body stores whole (its delta does not fit in
/// memory).
#[tokio::test]
async fn a_delta_larger_than_its_body_stores_the_body_whole() {
    let tmp = tempfile::tempdir().unwrap();
    let yaml = format!(
        "storage:\n  filesystem: {}\n",
        crate::storage::marked_root(tmp.path()).display()
    );
    let mut cfg = Config::from_yaml_str(&yaml).unwrap();
    cfg.max_delta_ratio = 1.5;
    let threshold = 64 * 1024;
    cfg.tuning.spool_threshold_bytes = Some(threshold);
    let engine = DeltaGliderEngine::new(&cfg, None).await.unwrap();
    engine.create_bucket("bkt").await.unwrap();
    let permit = crate::maintenance::gate::Admitted::for_test();
    let base = noise(1, threshold as usize);
    let first = engine.store(permit, "bkt", "r/a.zip", &base, None, user_meta());
    first.await.unwrap();
    let other = noise(2, threshold as usize);
    let stored = engine
        .store(permit, "bkt", "r/b.zip", &other, None, user_meta())
        .await
        .unwrap();
    assert_eq!(stored.metadata.storage_info.label(), "passthrough");
    assert_eq!(engine.retrieve("bkt", "r/b.zip").await.unwrap().0, other);
}

proptest::proptest! {
    /// Delta iff the encode finished, the delta is smaller than the body and
    /// the ratio is below the maximum; a passthrough removes exactly a
    /// baseline that this PUT created.
    #[test]
    fn decide_keeps_a_delta_only_below_the_ratio(
        size in 1u64..10_000_000,
        delta_len in 0u64..20_000_000,
        max_ratio in 0.01f32..1.5,
        fresh: bool,
    ) {
        let plan = StorePlan::decide(size, EncodeOutcome::Encoded { delta_len }, max_ratio, fresh);
        let ratio = DeltaCodec::compression_ratio(size as usize, delta_len as usize);
        if delta_len < size && ratio < max_ratio {
            proptest::prop_assert_eq!(plan, StorePlan::Delta);
        } else {
            proptest::prop_assert_eq!(
                plan,
                StorePlan::Passthrough {
                    remove_fresh_baseline: fresh,
                    reason: crate::types::PassthroughReason::DeltaRatioOverLimit,
                }
            );
        }
    }
}

// ---- Why an object was stored whole.

/// A passthrough object says why, on both PUT paths; a delta says nothing.
#[tokio::test]
async fn a_passthrough_object_stores_the_reason_for_it() {
    for path in PATHS {
        let h = harness().await;
        let reason_of = |bucket: &'static str, key: &'static str| {
            let engine = &h.engine;
            async move {
                let head = engine.head(bucket, key).await.unwrap();
                (head.storage_info.label(), head.passthrough_reason)
            }
        };
        put_as(&h, path, "bkt", "img/a.jpg", &noise(4, 1000), None)
            .await
            .unwrap();
        assert_eq!(
            reason_of("bkt", "img/a.jpg").await,
            ("passthrough", Some("not-delta-eligible".to_string())),
            "{path:?}"
        );
        put_as(&h, path, "nocomp", "rel/a.zip", &noise(5, 1000), None)
            .await
            .unwrap();
        assert_eq!(
            reason_of("nocomp", "rel/a.zip").await,
            ("passthrough", Some("compression-disabled".to_string())),
            "{path:?}"
        );
        // A delta, then a body that shares nothing with its baseline.
        let v1 = noise(1, 200_000);
        put(&h, path, "rel/a.zip", &v1).await;
        put(&h, path, "rel/b.zip", &near(&v1)).await;
        assert_eq!(
            reason_of("bkt", "rel/b.zip").await,
            ("delta", None),
            "{path:?}"
        );
        put(&h, path, "rel/c.zip", &noise(9, 200_000)).await;
        assert_eq!(
            reason_of("bkt", "rel/c.zip").await,
            ("passthrough", Some("delta-ratio-over-limit".to_string())),
            "{path:?}"
        );
    }
}

/// The reason is a stored fact: it survives the metadata map that the S3
/// headers are made from, and a delta never carries one.
#[tokio::test]
async fn the_reason_reaches_the_metadata_headers() {
    let h = harness().await;
    put(&h, Path::Buffered, "img/a.jpg", &noise(4, 1000)).await;
    let head = h.engine.head("bkt", "img/a.jpg").await.unwrap();
    let map = head.to_bare_metadata_map();
    assert_eq!(
        map.get(crate::types::meta_keys::PASSTHROUGH_REASON)
            .map(String::as_str),
        Some("not-delta-eligible")
    );
}

/// A multipart upload whose parts are relay files: a delta candidate is
/// joined into one spool file and delta-encoded; the multipart ETag stays.
#[tokio::test]
async fn relayed_parts_of_a_delta_candidate_are_stored_as_a_delta() {
    let h = harness().await;
    put(&h, Path::Buffered, "rel/a.zip", &noise(1, 200_000)).await;
    let body = near(&noise(1, 200_000));
    let dir = tempfile::tempdir().unwrap();
    let mut parts = Vec::new();
    for (i, chunk) in body.chunks(70_000).enumerate() {
        let path = dir.path().join(format!("part-{i}"));
        std::fs::write(&path, chunk).unwrap();
        parts.push(RelayPart::of_file(&path));
    }
    let mpe = "\"0123456789abcdef0123456789abcdef-3\"".to_string();
    let lock = h
        .engine
        .lock_object_write(
            crate::maintenance::gate::Admitted::for_test(),
            "bkt",
            "rel/b.zip",
            crate::types::WriteOrigin::Client,
        )
        .await;
    let stored = h
        .engine
        .store_relayed_parts_delta_with_multipart_etag(
            &lock,
            "bkt",
            "rel/b.zip",
            &parts,
            body.len() as u64,
            Some("application/zip".to_string()),
            user_meta(),
            mpe.clone(),
        )
        .await
        .unwrap();
    drop(lock);
    assert_eq!(stored.metadata.storage_info.label(), "delta");
    let head = h.engine.head("bkt", "rel/b.zip").await.unwrap();
    assert_eq!(head.storage_info.label(), "delta");
    assert_eq!(head.etag(), mpe);
    assert_eq!(head.file_size, body.len() as u64);
    assert_eq!(read_back(&h, "bkt", "rel/b.zip").await, body);
}

/// The two stored-whole reasons of a relayed multipart: a write that tries
/// no delta says why, and one that does but was sent past the delta cap
/// says that.
#[tokio::test]
async fn relayed_parts_stored_whole_say_why() {
    let h = harness().await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("part-0");
    let body = noise(7, 50_000);
    std::fs::write(&path, &body).unwrap();
    let paths = [RelayPart::of_file(&path)];
    let mpe = "\"0123456789abcdef0123456789abcdef-1\"".to_string();
    for (key, via_delta_store, expected) in [
        ("img/a.jpg", true, "not-delta-eligible"),
        ("rel/over.zip", false, "multipart-over-delta-cap"),
    ] {
        let lock = h
            .engine
            .lock_object_write(
                crate::maintenance::gate::Admitted::for_test(),
                "bkt",
                key,
                crate::types::WriteOrigin::Client,
            )
            .await;
        let size = body.len() as u64;
        let ct = Some("application/zip".to_string());
        if via_delta_store {
            h.engine
                .store_relayed_parts_delta_with_multipart_etag(
                    &lock,
                    "bkt",
                    key,
                    &paths,
                    size,
                    ct,
                    user_meta(),
                    mpe.clone(),
                )
                .await
                .unwrap();
        } else {
            h.engine
                .store_passthrough_relayed_parts_with_multipart_etag(
                    &lock,
                    "bkt",
                    key,
                    &paths,
                    size,
                    ct,
                    user_meta(),
                    mpe.clone(),
                )
                .await
                .unwrap();
        }
        drop(lock);
        let head = h.engine.head("bkt", key).await.unwrap();
        assert_eq!(head.storage_info.label(), "passthrough", "{key}");
        assert_eq!(head.passthrough_reason.as_deref(), Some(expected), "{key}");
    }
}

/// Relay `body` as parts of `chunk` bytes under `dir`.
fn relay(dir: &tempfile::TempDir, body: &[u8], chunk: usize) -> Vec<RelayPart> {
    body.chunks(chunk)
        .enumerate()
        .map(|(i, c)| {
            let path = dir.path().join(format!("part-{i}"));
            std::fs::write(&path, c).unwrap();
            RelayPart::of_file(&path)
        })
        .collect()
}

/// The join of a delta candidate is reserved beside its relay parts and
/// clamped to what the budget holds; a reservation below the object's size
/// would let the joined file outgrow it. Such an upload is stored whole
/// from its parts, with the reason `delta-unavailable`.
#[tokio::test]
async fn a_join_the_spool_cannot_hold_is_stored_whole() {
    let spool_dir = tempfile::tempdir().unwrap();
    // 4 MiB of budget; parts of 3 MiB leave 1 MiB for a 3 MiB join.
    let small =
        crate::deltaglider::spool::SpoolDir::new(spool_dir.path().to_path_buf(), 4 << 20).unwrap();
    let h = harness_with(|e| e.with_spool_dir(small.clone())).await;
    put(&h, Path::Buffered, "rel/a.zip", &noise(1, 200_000)).await;
    let engine = &h.engine;
    let mut body = noise(1, 3 << 20);
    body[1000..1100].fill(0xAB);
    let dir = tempfile::tempdir().unwrap();
    let parts = relay(&dir, &body, 1 << 20);
    let mpe = "\"0123456789abcdef0123456789abcdef-3\"".to_string();
    let lock = engine
        .lock_object_write(
            crate::maintenance::gate::Admitted::for_test(),
            "bkt",
            "rel/b.zip",
            crate::types::WriteOrigin::Client,
        )
        .await;
    let noted = lock.commit_flag();
    let stored = async {
        engine
            .store_relayed_parts_delta_with_multipart_etag(
                &lock,
                "bkt",
                "rel/b.zip",
                &parts,
                body.len() as u64,
                None,
                user_meta(),
                mpe.clone(),
            )
            .await
    }
    .await
    .unwrap();
    drop(lock);
    assert!(
        noted.load(std::sync::atomic::Ordering::SeqCst),
        "the delta-unavailable fallback notes its commit"
    );
    assert_eq!(stored.metadata.storage_info.label(), "passthrough");
    assert_eq!(
        stored.metadata.passthrough_reason.as_deref(),
        Some("delta-unavailable")
    );
    assert_eq!(small.free_mib(), 4, "the join reservation is released");
    assert_eq!(read_back(&h, "bkt", "rel/b.zip").await, body);
    assert_eq!(h.engine.head("bkt", "rel/b.zip").await.unwrap().etag(), mpe);
}

/// A relay part that changed on disk since UploadPart (a local attacker
/// on a shared host) fails the store in the one read pass the store makes,
/// for both completions, and nothing is stored.
#[tokio::test]
async fn a_tampered_relay_part_fails_the_store_and_nothing_is_stored() {
    let h = harness().await;
    put(&h, Path::Buffered, "rel/a.zip", &noise(1, 200_000)).await;
    let body = near(&noise(1, 200_000));
    for (key, delta) in [("rel/b.zip", true), ("img/b.jpg", false)] {
        let dir = tempfile::tempdir().unwrap();
        let parts = relay(&dir, &body, 70_000);
        // Same size, other bytes: only the MD5 can tell.
        let mut swapped = body[70_000..140_000].to_vec();
        swapped[0] ^= 0xFF;
        std::fs::write(&parts[1].path, &swapped).unwrap();
        let mpe = "\"0123456789abcdef0123456789abcdef-3\"".to_string();
        let lock = h
            .engine
            .lock_object_write(
                crate::maintenance::gate::Admitted::for_test(),
                "bkt",
                key,
                crate::types::WriteOrigin::Client,
            )
            .await;
        let size = body.len() as u64;
        let err = if delta {
            h.engine
                .store_relayed_parts_delta_with_multipart_etag(
                    &lock,
                    "bkt",
                    key,
                    &parts,
                    size,
                    None,
                    user_meta(),
                    mpe,
                )
                .await
        } else {
            h.engine
                .store_passthrough_relayed_parts_with_multipart_etag(
                    &lock,
                    "bkt",
                    key,
                    &parts,
                    size,
                    None,
                    user_meta(),
                    mpe,
                )
                .await
        }
        .expect_err("a tampered part must fail the store");
        drop(lock);
        assert!(err.to_string().contains("relay part 2"), "{key}: {err}");
        assert!(h.engine.head("bkt", key).await.is_err(), "{key}: stored");
    }
}
