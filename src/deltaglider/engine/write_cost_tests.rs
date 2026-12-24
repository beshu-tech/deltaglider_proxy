// SPDX-License-Identifier: BUSL-1.1

//! What a PUT costs in backend requests, on a fake S3 with a usage counter
//! (the counter is what makes a PUT read the key it replaces).

use super::*;
use crate::census::Census;
use crate::storage::{DynStorageBackend, FakeS3};

/// An engine on a fake S3 with bucket `b` and a usage counter.
pub(super) async fn counted_s3_engine() -> (Arc<DynEngine>, Arc<FakeS3>) {
    let (engine, fake, _) = counted_s3_engine_and_endpoint().await;
    (engine, fake)
}

/// [`counted_s3_engine`], and the fake's endpoint (for a peer engine).
async fn counted_s3_engine_and_endpoint() -> (Arc<DynEngine>, Arc<FakeS3>, String) {
    let (endpoint, fake) = crate::storage::fake_s3::start().await;
    let engine = s3_engine_at(&endpoint).with_census(Some(Arc::new(Census::in_memory().unwrap())));
    engine.create_bucket("b").await.unwrap();
    (Arc::new(engine), fake, endpoint)
}

/// An engine with no counter on the fake S3 at `endpoint`.
fn s3_engine_at(endpoint: &str) -> DynEngine {
    let s3 = crate::storage::s3_test_support::for_test_endpoint(endpoint);
    let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(s3);
    DeltaGliderEngine::new_with_backend(Arc::new(backend), &Config::default(), None)
}

/// The object requests (not the background listing-facts upkeep under
/// `.dg/facts`), by method.
pub(super) fn count(fake: &FakeS3, method: &str) -> usize {
    object_requests(fake)
        .iter()
        .filter(|r| r.starts_with(&format!("{method} ")))
        .count()
}

/// Every request except the background listing-facts upkeep.
pub(super) fn object_requests(fake: &FakeS3) -> Vec<String> {
    fake.requests()
        .into_iter()
        .filter(|r| !r.contains(".dg/facts") && !r.contains("prefix=.dg"))
        .collect()
}

/// A folder marker (`dir/`) never has a `.delta` form: its prior read
/// HEADs the marker only. 3 requests before (2 HEADs + PUT), 2 now; a
/// marker HEAD 2 -> 1.
#[tokio::test]
async fn a_folder_marker_put_reads_one_form() {
    let (engine, fake) = counted_s3_engine().await;
    fake.clear();
    engine
        .store(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            "dir/",
            b"",
            None,
            Default::default(),
        )
        .await
        .unwrap();
    let reqs = object_requests(&fake);
    assert_eq!(count(&fake, "HEAD"), 1, "{reqs:#?}");
    assert_eq!(reqs.len(), 2, "{reqs:#?}");
    // The overwrite of a marker reads it as present (counted once).
    fake.clear();
    let again = engine
        .store(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            "dir/",
            b"",
            None,
            Default::default(),
        )
        .await
        .unwrap();
    assert!(again.replaced.is_some(), "the overwrite saw the marker");
    assert_eq!(object_requests(&fake).len(), 2);
    // HEAD of a marker shares the lookup: one request.
    fake.clear();
    engine.head("b", "dir/").await.unwrap();
    assert_eq!(object_requests(&fake).len(), 1);
}

fn noise(seed: u64, n: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

fn no_delta() -> HashMap<String, String> {
    HashMap::from([("dg-no-delta".to_string(), "true".to_string())])
}

/// An overwrite in the same stored form sends no DELETE for the other
/// form: the prior read saw it absent. The DELETE also queued a
/// listing-facts cleanup. Passthrough overwrite 4 -> 3 requests (2 HEADs +
/// PUT); delta overwrite 5 -> 4 (+ the facts traffic each).
#[tokio::test]
async fn a_same_form_overwrite_deletes_nothing() {
    let (engine, fake) = counted_s3_engine().await;
    let base = noise(7, 64 * 1024);
    let mut v2 = base.clone();
    v2[5000..5100].fill(1);
    let mut v3 = base.clone();
    v3[9000..9100].fill(2);

    engine
        .store(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            "img/a.jpg",
            &base,
            None,
            HashMap::new(),
        )
        .await
        .unwrap();
    fake.clear();
    engine
        .store(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            "img/a.jpg",
            &v2,
            None,
            HashMap::new(),
        )
        .await
        .unwrap();
    let reqs = object_requests(&fake);
    assert_eq!(count(&fake, "DELETE"), 0, "passthrough: {reqs:#?}");
    assert_eq!(reqs.len(), 3, "passthrough overwrite: {reqs:#?}");

    engine
        .store(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            "rel/a.zip",
            &base,
            None,
            HashMap::new(),
        )
        .await
        .unwrap();
    engine
        .store(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            "rel/b.zip",
            &v2,
            None,
            HashMap::new(),
        )
        .await
        .unwrap();
    fake.clear();
    let r = engine
        .store(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            "rel/b.zip",
            &v3,
            None,
            HashMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(r.metadata.storage_info.label(), "delta");
    let reqs = object_requests(&fake);
    assert_eq!(count(&fake, "DELETE"), 0, "delta: {reqs:#?}");
    assert_eq!(reqs.len(), 4, "delta overwrite: {reqs:#?}");
}

/// An overwrite in the OTHER stored form still drops the old form, and
/// an unknown prior (a failed read) still sends the DELETE.
#[tokio::test]
async fn an_other_form_overwrite_or_an_unknown_prior_still_deletes() {
    let (engine, fake) = counted_s3_engine().await;
    let base = noise(3, 64 * 1024);
    engine
        .store(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            "rel/k.zip",
            &base,
            None,
            no_delta(),
        )
        .await
        .unwrap();
    fake.clear();
    let r = engine
        .store(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            "rel/k.zip",
            &base,
            None,
            HashMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(r.metadata.storage_info.label(), "delta");
    assert!(
        object_requests(&fake)
            .iter()
            .any(|r| r.starts_with("DELETE /b/rel/k.zip?")),
        "{:#?}",
        object_requests(&fake)
    );

    // A prior read that fails: the write deletes as before.
    engine
        .store(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            "img/u.jpg",
            b"one",
            None,
            HashMap::new(),
        )
        .await
        .unwrap();
    fake.fail("HEAD", "u.jpg", 503, "SlowDown", u32::MAX);
    fake.clear();
    engine
        .store(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            "img/u.jpg",
            b"two",
            None,
            HashMap::new(),
        )
        .await
        .unwrap();
    fake.clear_faults();
    assert_eq!(count(&fake, "DELETE"), 1, "{:#?}", object_requests(&fake));
}

/// The fast-path delta write (`put_delta_raw`) drops the passthrough form
/// through the same helper: no DELETE when the prior read found the key
/// absent; a DELETE when the prior is unknown (the heal path).
#[tokio::test]
async fn a_raw_delta_write_drops_the_other_form_through_the_helper() {
    let (engine, fake) = counted_s3_engine().await;
    let keys = crate::deltaglider::store_deltas(&engine, "run", 1).await;
    let (_, filename) = keys[0].rsplit_once('/').unwrap();
    let object = crate::storage::StoredObject::Delta(filename);
    let bytes: Vec<u8> = {
        use futures::TryStreamExt;
        let read = engine.open_raw_stream("b", "run", object).await.unwrap();
        // small: a test delta of a few bytes.
        read.stream
            .try_fold(Vec::new(), |mut acc, c| async move {
                acc.extend_from_slice(&c);
                Ok(acc)
            })
            .await
            .unwrap()
    };
    let meta = engine.delta_meta("b", "run", filename).await.unwrap();
    for (prior, deletes) in [(CounterPrior::Absent, 0), (CounterPrior::Unknown, 1)] {
        fake.clear();
        let lock = engine
            .lock_object_write(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "run/copy.zip",
                crate::types::WriteOrigin::Client,
            )
            .await;
        let res: Result<(), EngineError> = engine
            .with_dest_prefix_lock("b", "run", || async {
                let gate = engine.gate_write(&lock)?;
                Ok(engine
                    .put_delta_raw(
                        &crate::transfer::CommitTicket::for_test(),
                        &gate,
                        crate::storage::PutBody::Bytes(
                            bytes::Bytes::copy_from_slice(&bytes).into(),
                        ),
                        &meta,
                        &prior,
                    )
                    .await?)
            })
            .await;
        res.unwrap();
        assert_eq!(
            count(&fake, "DELETE"),
            deletes,
            "{prior:?}: {:#?}",
            object_requests(&fake)
        );
    }
}

/// `reference_meta` reads reference.bin with one HEAD (it sent two:
/// `has_reference`, then the metadata).
#[tokio::test]
async fn reference_meta_heads_once() {
    let (engine, fake) = counted_s3_engine().await;
    crate::deltaglider::store_deltas(&engine, "run", 1).await;
    for (prefix, found) in [("run", true), ("none", false)] {
        fake.clear();
        assert_eq!(
            engine.reference_meta("b", prefix).await.unwrap().is_some(),
            found
        );
        assert_eq!(count(&fake, "HEAD"), 1, "{:#?}", object_requests(&fake));
    }
}

/// The race documented on `drop_other_form`: a peer (another instance, a
/// writer without this process's object write lock) adds the other form
/// after our prior read and before our write. Our write skips that form's
/// DELETE (the read saw it absent), so both forms stay. A read resolves
/// the newer (ours); the key's next write reads both forms and drops the
/// older one.
#[tokio::test]
async fn a_form_a_peer_adds_after_the_read_is_dropped_by_the_next_write() {
    let (engine, fake, endpoint) = counted_s3_engine_and_endpoint().await;
    // A peer engine on the same storage, with no counter (no prior read).
    let peer = s3_engine_at(&endpoint);
    let key = "rel/app.zip";
    let ours = noise(11, 64 * 1024);
    engine
        .store(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            key,
            &ours,
            None,
            no_delta(),
        )
        .await
        .unwrap();

    // Our read: the key holds the passthrough form only.
    let prior = engine.prior_for_counter("b", key).await;
    assert!(!prior.may_hold(crate::storage::ObjectVariant::Delta));
    // The peer writes the delta form now (and drops our passthrough).
    let theirs = noise(12, 64 * 1024);
    let stored = peer
        .store(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            key,
            &theirs,
            None,
            HashMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(stored.metadata.storage_info.label(), "delta");
    // Our passthrough write, with the read from before the peer's write.
    fake.clear();
    engine
        .store_inner(
            &engine
                .lock_object_write(
                    crate::maintenance::gate::Admitted::for_test(),
                    "b",
                    key,
                    crate::types::WriteOrigin::Client,
                )
                .await,
            "b",
            key,
            &Bytes::from(ours.clone()),
            None,
            no_delta(),
            None,
            Some(prior),
            None,
        )
        .await
        .unwrap();
    assert_eq!(count(&fake, "DELETE"), 0, "{:#?}", object_requests(&fake));

    // Both forms exist; GET resolves the newer one: ours.
    let (_, forms) = engine.head_with_forms("b", key).await.unwrap();
    assert!(forms.delta && forms.passthrough, "{forms:?}");
    let head = engine.head("b", key).await.unwrap();
    assert_eq!(head.storage_info.label(), "passthrough");
    assert_eq!(head.file_sha256, hex::encode(Sha256::digest(&ours)));

    // The next write reads both forms and drops the stale delta.
    fake.clear();
    engine
        .store(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            key,
            &ours,
            None,
            no_delta(),
        )
        .await
        .unwrap();
    assert!(
        object_requests(&fake)
            .iter()
            .any(|r| r.starts_with("DELETE /b/rel/app.zip.delta?")),
        "{:#?}",
        object_requests(&fake)
    );
    let (_, forms) = engine.head_with_forms("b", key).await.unwrap();
    assert!(!forms.delta && forms.passthrough, "{forms:?}");
}

/// A cross-instance lock that always grants, with no requests of its own.
struct GrantingLock;

impl crate::coordination::ReferenceLock for GrantingLock {
    async fn try_acquire(
        &self,
        _: &str,
        _: &str,
        _: i64,
    ) -> Result<bool, crate::coordination::LeaseError> {
        Ok(true)
    }
    async fn release(&self, _: &str, _: &str) -> Result<(), crate::coordination::LeaseError> {
        Ok(())
    }
    async fn renew(&self, _: &str, _: &str, _: i64) -> Result<(), crate::coordination::LeaseError> {
        Ok(())
    }
    fn ttl_secs(&self) -> i64 {
        120
    }
    fn renew_interval(&self) -> Duration {
        Duration::from_secs(30)
    }
    fn acquire_timeout(&self) -> Duration {
        Duration::from_secs(1)
    }
}

/// Under the cross-instance lock, one HEAD of reference.bin gives the
/// fence and the metadata that the PUT encodes against. It sent two (the
/// fence, then the metadata). The third HEAD is the fence check after the
/// delta write. Delta PUT into a folder with a baseline: 3 -> 2 HEADs of
/// reference.bin.
#[tokio::test]
async fn a_locked_delta_put_heads_the_reference_for_fence_and_metadata_once() {
    let (endpoint, fake) = crate::storage::fake_s3::start().await;
    let engine = s3_engine_at(&endpoint).with_reference_lock(Some(
        crate::coordination::DynReferenceLock::from_arc(Arc::new(GrantingLock)),
    ));
    engine.create_bucket("b").await.unwrap();
    crate::deltaglider::store_deltas(&engine, "run", 1).await;
    fake.clear();
    crate::deltaglider::store_deltas(&engine, "run", 2).await;
    // The second call stores build-000 again and build-001: two PUTs.
    let heads = fake
        .requests()
        .iter()
        .filter(|r| r.starts_with("HEAD /b/run/reference.bin"))
        .count();
    assert_eq!(heads, 4, "two locked delta PUTs: {:#?}", fake.requests());
}

/// Fix the class: a buffered PUT body is one `Bytes` from the S3 adapter
/// to the storage write. The encode copied it (`data.to_vec()`), the S3
/// PUT copied it per attempt (`ByteStream::from(data.to_vec())`), and the
/// first delta copied it into the reference cache
/// (`Bytes::copy_from_slice`): up to 3 copies of a body of up to
/// `max_object_size`. The storage write methods take `Bytes`, so a copy
/// can come back only as an explicit one here.
#[test]
fn buffered_put_bodies_are_not_copied() {
    let mut sites = Vec::new();
    for file in [
        "src/deltaglider/engine/store.rs",
        "src/deltaglider/engine/conditional.rs",
        "src/deltaglider/ingest.rs",
        "src/api/body_ingest.rs",
        "src/api/handlers/object_helpers.rs",
        "src/s3_adapter_s3s/object.rs",
        "src/s3_adapter_s3s/copy.rs",
        "src/storage/encrypting/mod.rs",
        "src/storage/s3/objects.rs",
        "src/storage/s3/mod.rs",
        "src/storage/traits.rs",
    ] {
        let text = std::fs::read_to_string(file).unwrap();
        let lines = crate::source_scan::prod_lines(&text);
        for (i, (n, line)) in lines.iter().enumerate() {
            // The slice API (`store`, `store_with_multipart_etag`) copies
            // once at its entry, and says so on the line above.
            if i > 0 && lines[i - 1].1.contains("One copy: the slice API") {
                continue;
            }
            if line.contains("data.to_vec()")
                || line.contains("Bytes::copy_from_slice(data)")
                || line.contains("ByteStream::from(data.to_vec())")
            {
                sites.push(format!("{file}:{n}: {}", line.trim()));
            }
        }
    }
    assert!(sites.is_empty(), "body copies: {sites:#?}");
}

/// The first delta PUT into a folder makes its body the baseline: the
/// reference cache holds the client's buffer, not a copy of it.
#[tokio::test]
async fn the_baseline_in_the_reference_cache_is_the_client_buffer() {
    let (engine, _fake) = counted_s3_engine().await;
    let body = Bytes::from(noise(21, 64 * 1024));
    let r = engine
        .store_conditional(
            crate::maintenance::gate::Admitted::for_test(),
            &crate::transfer::CommitTicket::for_test(),
            "b",
            "rel/a.zip",
            crate::deltaglider::ingest::IngestedBody::hashed_from_bytes(body.clone()),
            None,
            HashMap::new(),
            &crate::deltaglider::Precondition::none(),
        )
        .await
        .unwrap();
    assert_eq!(r.metadata.storage_info.label(), "delta");
    let cached = engine
        .cache
        .get(&engine.cache_key("b", "rel"))
        .expect("the baseline is cached");
    assert_eq!(cached.as_ptr(), body.as_ptr(), "the cache copied the body");
}

/// The body of a client write, as its ingest reads it: above the
/// engine's spool threshold into a spool file, with its hashes.
async fn ingested(
    engine: &DynEngine,
    data: Vec<u8>,
    known: Option<crate::deltaglider::KnownSha256>,
) -> crate::deltaglider::ingest::IngestedBody {
    crate::deltaglider::ingest::ingest_bytes(engine, "b", Bytes::from(data), u64::MAX, known)
        .await
        .unwrap()
}

/// A client body above the spool threshold is hashed by its ingest while
/// it is written to the spool: the store never reads the spool back to
/// hash it (it read the whole body back, once per PUT).
#[tokio::test]
async fn a_large_client_put_is_hashed_by_its_ingest_not_from_the_spool() {
    let (endpoint, _fake) = crate::storage::fake_s3::start().await;
    let mut config = Config::default();
    config.tuning.spool_threshold_bytes = Some(1024);
    let s3 = crate::storage::s3_test_support::for_test_endpoint(&endpoint);
    let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(s3);
    let engine = DeltaGliderEngine::new_with_backend(Arc::new(backend), &config, None)
        .with_census(Some(Arc::new(Census::in_memory().unwrap())));
    engine.create_bucket("b").await.unwrap();
    super::store::SPOOL_HASH_READS.with(|n| n.set(0));
    let base = noise(31, 64 * 1024);
    let mut v2 = base.clone();
    v2[100..200].fill(9);
    for (key, body) in [("rel/a.zip", &base), ("rel/b.zip", &v2)] {
        let r = engine
            .store_conditional(
                crate::maintenance::gate::Admitted::for_test(),
                &crate::transfer::CommitTicket::for_test(),
                "b",
                key,
                ingested(&engine, body.clone(), None).await,
                None,
                HashMap::new(),
                &crate::deltaglider::Precondition::none(),
            )
            .await
            .unwrap();
        assert_eq!(r.metadata.storage_info.label(), "delta", "{key}");
        assert_eq!(
            r.metadata.file_sha256,
            hex::encode(Sha256::digest(body)),
            "{key}"
        );
        assert_eq!(r.metadata.file_size, body.len() as u64, "{key}");
    }
    assert_eq!(
        super::store::SPOOL_HASH_READS.with(|n| n.get()),
        0,
        "the spool was read back to hash"
    );
}

/// A client body whose SHA-256 the S3 adapter proved (s3s verified the
/// signed `x-amz-content-sha256` while the body streamed in) is not hashed
/// again for it: the engine stores the digest it was given. The test gives
/// the digest of OTHER bytes, so a re-hash would show. Buffered and spooled
/// stores, passthrough and delta-eligible.
#[tokio::test]
async fn a_proven_sha256_is_stored_not_recomputed() {
    let (endpoint, _fake) = crate::storage::fake_s3::start().await;
    let mut config = Config::default();
    config.tuning.spool_threshold_bytes = Some(1024);
    let s3 = crate::storage::s3_test_support::for_test_endpoint(&endpoint);
    let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(s3);
    let engine = DeltaGliderEngine::new_with_backend(Arc::new(backend), &config, None);
    engine.create_bucket("b").await.unwrap();
    let proven = crate::deltaglider::KnownSha256::of(b"not the body");
    for (key, size) in [
        ("small/a.jpg", 512),             // buffered passthrough
        ("small/a.zip", 512),             // buffered, delta-eligible
        ("large/a.zip", 64 * 1024),       // spooled, delta-eligible
        ("large/a.jpg", 2 * 1024 * 1024), // above the blocking-hash threshold
    ] {
        let r = engine
            .store_conditional(
                crate::maintenance::gate::Admitted::for_test(),
                &crate::transfer::CommitTicket::for_test(),
                "b",
                key,
                ingested(&engine, noise(41, size), Some(proven)).await,
                None,
                HashMap::new(),
                &crate::deltaglider::Precondition::none(),
            )
            .await
            .unwrap();
        assert_eq!(r.metadata.file_sha256, proven.to_hex(), "{key}");
        // The MD5 (the ETag of a single-part PUT) is still the body's.
        assert_eq!(
            r.metadata.md5,
            hex::encode(md5::Md5::digest(noise(41, size))),
            "{key}"
        );
    }
}

/// An engine on the fake S3 at `endpoint` whose PUTs above 1 KiB take the
/// streaming (spooled) path.
fn spooling_engine_at(endpoint: &str) -> DynEngine {
    let mut config = Config::default();
    config.tuning.spool_threshold_bytes = Some(1024);
    let s3 = crate::storage::s3_test_support::for_test_endpoint(endpoint);
    let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(s3);
    DeltaGliderEngine::new_with_backend(Arc::new(backend), &config, None)
}

/// The reference downloads of a run (GETs of `reference.bin`).
fn reference_gets(fake: &FakeS3) -> usize {
    fake.requests()
        .iter()
        .filter(|r| r.starts_with("GET ") && r.contains("reference.bin"))
        .count()
}

async fn put_large(engine: &DynEngine, key: &str, body: &[u8]) -> StoreResult {
    engine
        .store_conditional(
            crate::maintenance::gate::Admitted::for_test(),
            &crate::transfer::CommitTicket::for_test(),
            "b",
            key,
            ingested(engine, body.to_vec(), None).await,
            None,
            HashMap::new(),
            &crate::deltaglider::Precondition::none(),
        )
        .await
        .unwrap()
}

/// Variant `n` of a 64 KiB base: a delta of it.
fn variant(base: &[u8], n: u8) -> Vec<u8> {
    let mut v = base.to_vec();
    v[100 * n as usize..100 * n as usize + 50].fill(n);
    v
}

/// P2.7: streaming delta PUTs into one folder share ONE verified download
/// of the reference (the GET path's `range_spools` entry). Each PUT
/// downloaded the whole reference.bin: 2 reference GETs for 2 PUTs, now 1.
#[tokio::test]
async fn back_to_back_large_puts_download_the_reference_once() {
    crate::deltaglider::spool::as_background(async {
        let (endpoint, fake) = crate::storage::fake_s3::start().await;
        let base = noise(51, 64 * 1024);
        let seeder = spooling_engine_at(&endpoint);
        seeder.create_bucket("b").await.unwrap();
        put_large(&seeder, "rel/a.zip", &base).await;
        // Another engine (another node, or after the cache TTL): nothing cached.
        let engine = spooling_engine_at(&endpoint);
        fake.clear();
        for n in 1..=2 {
            let r = put_large(&engine, &format!("rel/v{n}.zip"), &variant(&base, n)).await;
            assert_eq!(r.metadata.storage_info.label(), "delta");
        }
        assert_eq!(reference_gets(&fake), 1, "{:#?}", fake.requests());
        // The deltas decode against the reference they were encoded with.
        for n in 1..=2u8 {
            let (got, _) = engine
                .retrieve("b", &format!("rel/v{n}.zip"))
                .await
                .unwrap();
            assert_eq!(got, variant(&base, n));
        }
    })
    .await
}

/// P2.7: the PUT that creates a reference keeps its body as the folder's
/// verified reference file, so the next large PUT downloads nothing: 1
/// reference GET before, 0 now.
#[tokio::test]
async fn the_put_that_creates_the_reference_seeds_the_spool_cache() {
    let (endpoint, fake) = crate::storage::fake_s3::start().await;
    let engine = spooling_engine_at(&endpoint);
    engine.create_bucket("b").await.unwrap();
    let base = noise(52, 64 * 1024);
    put_large(&engine, "rel/a.zip", &base).await;
    fake.clear();
    let r = put_large(&engine, "rel/v1.zip", &variant(&base, 1)).await;
    assert_eq!(r.metadata.storage_info.label(), "delta");
    assert_eq!(reference_gets(&fake), 0, "{:#?}", fake.requests());
}

/// P2.7 edge case: a reference whose bytes no longer match its sha256 is
/// not encoded against. The large PUT fails (500, as a GET of a delta of
/// it does) and stores nothing over the corrupt baseline.
#[tokio::test]
async fn a_large_put_refuses_a_corrupt_reference() {
    let (endpoint, fake) = crate::storage::fake_s3::start().await;
    let seeder = spooling_engine_at(&endpoint);
    seeder.create_bucket("b").await.unwrap();
    let base = noise(53, 64 * 1024);
    put_large(&seeder, "rel/a.zip", &base).await;
    let ref_path = fake
        .requests()
        .iter()
        .find(|r| r.starts_with("PUT ") && r.contains("reference.bin"))
        .map(|r| {
            let path = r.split_whitespace().nth(1).unwrap();
            path.split('?')
                .next()
                .unwrap()
                .trim_start_matches('/')
                .to_string()
        })
        .expect("the first PUT wrote the reference");
    fake.replace_body(&ref_path, &noise(54, 64 * 1024));
    let engine = spooling_engine_at(&endpoint);
    let err = engine
        .store_conditional(
            crate::maintenance::gate::Admitted::for_test(),
            &crate::transfer::CommitTicket::for_test(),
            "b",
            "rel/v1.zip",
            ingested(&engine, variant(&base, 1), None).await,
            None,
            HashMap::new(),
            &crate::deltaglider::Precondition::none(),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            crate::deltaglider::ConditionalError::Engine(EngineError::ChecksumMismatch { .. })
        ),
        "{err:?}"
    );
    assert!(
        engine.head("b", "rel/v1.zip").await.is_err(),
        "nothing stored"
    );
}

/// A kept delta of a streaming PUT commits from the encode's spool file:
/// the backend gets a file body and streams it. Before, the engine read the
/// whole delta file into memory (up to `max_delta_ratio` x the object) and
/// passed the bytes. A buffered PUT keeps its small delta in memory.
#[tokio::test]
async fn a_kept_streaming_delta_commits_from_its_spool_file() {
    crate::deltaglider::spool::as_background(async {
        let dir = tempfile::tempdir().unwrap();
        let faulty = crate::storage::FaultyFs::new(
            crate::storage::FilesystemBackend::new(crate::storage::marked_root(dir.path()))
                .await
                .unwrap(),
        );
        let faults = faulty.faults.clone();
        let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(faulty);
        let mut config = Config::default();
        config.tuning.spool_threshold_bytes = Some(1024);
        let engine = DeltaGliderEngine::new_with_backend(Arc::new(backend), &config, None);
        engine.create_bucket("b").await.unwrap();
        let base = noise(61, 64 * 1024);
        // The first PUT is the baseline and a delta against itself.
        for (n, key) in [(1, "rel/a.zip"), (2, "rel/v1.zip")] {
            let body = if n == 1 {
                base.clone()
            } else {
                variant(&base, 1)
            };
            let r = put_large(&engine, key, &body).await;
            assert_eq!(r.metadata.storage_info.label(), "delta");
            assert_eq!(faults.delta_file_writes(), n, "the delta went as a file");
        }
        let (got, _) = engine.retrieve("b", "rel/v1.zip").await.unwrap();
        assert_eq!(got, variant(&base, 1));
        // The buffered PUT (below the threshold) writes its delta from memory.
        let small = noise(62, 900);
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "small/a.zip",
                &small,
                None,
                HashMap::new(),
            )
            .await
            .unwrap();
        let mut v = small.clone();
        v[10] ^= 1;
        let r = engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "small/b.zip",
                &v,
                None,
                HashMap::new(),
            )
            .await
            .unwrap();
        assert_eq!(r.metadata.storage_info.label(), "delta");
        assert_eq!(faults.delta_file_writes(), 2, "a buffered delta is bytes");
    })
    .await
}

/// Issue #130: in a proxy-encrypted S3 bucket with `opaque_etag: true`, a
/// passthrough write keeps NO `!!2` listing token (one backend request less)
/// and a cold LIST reads neither `.dg/facts/` nor HEAD, inverting the
/// ciphertext length for the size and showing the stored ETag. A delta still
/// keeps its token for the plaintext size, while showing its stored ETag.
#[tokio::test]
async fn a_passthrough_in_an_opaque_bucket_writes_no_listing_token() {
    use crate::storage::encrypting::{EncryptingBackend, EncryptionConfig};
    use crate::storage::EncryptionKey;

    let enc_engine = |endpoint: &str, opaque: bool| -> (DynEngine, crate::storage::FactsWriter) {
        let s3 = crate::storage::s3_test_support::for_test_endpoint(endpoint);
        let fw = s3.facts_writer();
        let cfg = Arc::new(arc_swap::ArcSwap::from_pointee(EncryptionConfig {
            key: Some(EncryptionKey([0x5a; 32])),
            key_id: Some("k1".into()),
            opaque_etag: opaque,
            ..Default::default()
        }));
        let wrapped = EncryptingBackend::new(s3, cfg);
        let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(wrapped);
        (
            DeltaGliderEngine::new_with_backend(Arc::new(backend), &Config::default(), None),
            fw,
        )
    };

    let facts_puts = |fake: &FakeS3| -> usize {
        fake.requests()
            .into_iter()
            .filter(|r| r.starts_with("PUT ") && r.contains(".dg/facts/"))
            .count()
    };
    let facts_lists = |fake: &FakeS3| -> usize {
        fake.requests()
            .into_iter()
            .filter(|r| r.starts_with("GET ") && r.contains("list-type=2") && r.contains("facts"))
            .count()
    };

    let body = noise(99, 4096);
    let plain_md5 = format!(
        "\"{}\"",
        hex::encode(<md5::Md5 as md5::Digest>::digest(&body))
    );

    // Control: opaque_etag = false writes one !!2 token on passthrough PUT.
    let (ep_plain, fake_plain) = crate::storage::fake_s3::start().await;
    let (e_plain, fw_plain) = enc_engine(&ep_plain, false);
    e_plain.create_bucket("b").await.unwrap();
    fake_plain.clear();
    let r_plain = e_plain
        .store(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            "img/a.jpg",
            &body,
            None,
            HashMap::new(),
        )
        .await
        .unwrap();
    fw_plain.settle("b").await;
    assert_eq!(
        facts_puts(&fake_plain),
        1,
        "non-opaque passthrough writes one listing token: {:#?}",
        fake_plain.requests()
    );
    assert_eq!(
        e_plain.written_etag("b", &r_plain.metadata).unwrap(),
        plain_md5
    );

    // Opaque: passthrough writes ZERO !!2 tokens (one request less).
    let (ep_op, fake_op) = crate::storage::fake_s3::start().await;
    let (e_op, fw_op) = enc_engine(&ep_op, true);
    e_op.create_bucket("b").await.unwrap();
    fake_op.clear();
    let r_op = e_op
        .store(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            "img/a.jpg",
            &body,
            None,
            HashMap::new(),
        )
        .await
        .unwrap();
    fw_op.settle("b").await;
    assert_eq!(
        facts_puts(&fake_op),
        0,
        "opaque passthrough must write no listing token: {:#?}",
        fake_op.requests()
    );
    let written_etag = e_op.written_etag("b", &r_op.metadata).unwrap();
    assert_ne!(
        written_etag, plain_md5,
        "opaque ETag is not the plaintext MD5"
    );

    // Cold LIST on a peer engine: zero .dg/facts/ LISTs, zero HEADs, exact size + stored ETag.
    let (peer, _) = enc_engine(&ep_op, true);
    fake_op.clear();
    let page = peer
        .list_objects_for_client("b", "img/", None, 100, None, false)
        .await
        .unwrap();
    assert_eq!(
        facts_lists(&fake_op),
        0,
        "no token scan: {:#?}",
        fake_op.requests()
    );
    assert_eq!(
        count(&fake_op, "HEAD"),
        0,
        "no HEAD on list: {:#?}",
        fake_op.requests()
    );
    assert_eq!(page.objects.len(), 1);
    assert_eq!(page.objects[0].1.file_size, body.len() as u64);
    assert_eq!(page.objects[0].1.etag(), written_etag);

    // Delta pair in the opaque bucket: delta keeps its token for logical size, shows stored ETag.
    let base = noise(101, 64 * 1024);
    let mut v2 = base.clone();
    v2[1000..1100].fill(7);
    let r1 = e_op
        .store(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            "rel/v1.zip",
            &base,
            None,
            HashMap::new(),
        )
        .await
        .unwrap();
    fw_op.settle("b").await;
    fake_op.clear();
    let r2 = e_op
        .store(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            "rel/v2.zip",
            &v2,
            None,
            HashMap::new(),
        )
        .await
        .unwrap();
    fw_op.settle("b").await;
    assert_eq!(r1.metadata.storage_info.label(), "delta");
    assert_eq!(r2.metadata.storage_info.label(), "delta");
    assert_eq!(
        facts_puts(&fake_op),
        1,
        "opaque delta still writes its listing token: {:#?}",
        fake_op.requests()
    );
    let delta_etag = e_op.written_etag("b", &r2.metadata).unwrap();
    let v2_md5 = format!(
        "\"{}\"",
        hex::encode(<md5::Md5 as md5::Digest>::digest(&v2))
    );
    assert_ne!(delta_etag, v2_md5);
    let page = peer
        .list_objects_for_client("b", "rel/", None, 100, None, false)
        .await
        .unwrap();
    let listed_v2 = page
        .objects
        .iter()
        .find(|(k, _)| k == "rel/v2.zip")
        .expect("v2 listed");
    assert_eq!(listed_v2.1.file_size, v2.len() as u64);
    assert_eq!(listed_v2.1.etag(), delta_etag);
}
