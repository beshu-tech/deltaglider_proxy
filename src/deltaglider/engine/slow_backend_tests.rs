// SPDX-License-Identifier: BUSL-1.1

//! A backend that sends a body far below the rate rule ends the read with a
//! retryable error: a large delta GET and a streaming PUT that downloads its
//! reference never hold their slot, spool and locks for ever (issue #204).

use super::*;
use crate::config::Config;
use crate::storage::fake_s3::{self, FakeS3};
use crate::storage::s3_test_support as test_support;
use crate::storage::DynStorageBackend;
use std::collections::HashMap;
use std::time::{Duration, Instant};

const THRESHOLD: u64 = 64 * 1024;

/// Pieces of about 300 KB that differ in a few bytes: the second is a delta.
fn pair() -> (Vec<u8>, Vec<u8>) {
    let a: Vec<u8> = (0..300_000u32).map(|n| (n % 251) as u8).collect();
    let mut b = a.clone();
    b[1000] ^= 0xff;
    (a, b)
}

/// An engine on the fake S3 with a spool of its own (so it keeps no reference
/// file of another engine) and the rate rule of 1 s windows, 4 s hold.
async fn engine_on(endpoint: &str) -> (tempfile::TempDir, Arc<DynEngine>) {
    let dir = tempfile::tempdir().unwrap();
    let s3 = test_support::for_test_endpoint(endpoint).with_body_rule(1, 4);
    let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(s3);
    let mut config = Config::default();
    config.tuning.spool_threshold_bytes = Some(THRESHOLD);
    config.range_spool_ttl_secs = 0;
    let mut engine = DeltaGliderEngine::new_with_backend(Arc::new(backend), &config, None);
    engine.spool = Arc::new(
        crate::deltaglider::spool::SpoolDir::new(dir.path().join("spool"), 64 * 1024 * 1024)
            .unwrap(),
    );
    (dir, Arc::new(engine))
}

/// A streaming PUT of `data`: the ingest, then the store.
async fn put(engine: &DynEngine, key: &str, data: &[u8]) -> Result<(), EngineError> {
    let body = crate::deltaglider::ingest::ingest_bytes(
        engine,
        "b",
        bytes::Bytes::from(data.to_vec()),
        u64::MAX,
        None,
    )
    .await
    .unwrap();
    engine
        .store_conditional(
            crate::maintenance::gate::Admitted::for_test(),
            &crate::transfer::CommitTicket::for_test(),
            "b",
            key,
            body,
            None,
            HashMap::new(),
            &crate::deltaglider::Precondition::none(),
        )
        .await
        .map(|_| ())
        .map_err(|e| match e {
            super::conditional::ConditionalError::Engine(e) => e,
            other => panic!("an unconditional store failed as {other:?}"),
        })
}

/// A fake S3 that holds `a.zip` and its delta `b.zip` under `rel/`.
async fn stored() -> (String, Arc<FakeS3>) {
    let (endpoint, fake) = fake_s3::start().await;
    let (_dir, writer) = engine_on(&endpoint).await;
    writer.create_bucket("b").await.unwrap();
    let (a, b) = pair();
    crate::deltaglider::spool::as_background(async {
        put(&writer, "rel/a.zip", &a).await.unwrap();
        put(&writer, "rel/b.zip", &b).await.unwrap();
    })
    .await;
    (endpoint, fake)
}

fn is_retryable(err: &EngineError) -> bool {
    matches!(err, EngineError::Storage(StorageError::Transient(_)))
}

/// The reference and the delta of a large GET come one byte per 100 ms: the
/// read ends in a few windows, with a retryable error. Before the rate rule
/// it took hours for 300 KB.
#[tokio::test]
async fn a_large_delta_get_from_a_trickling_backend_ends_with_a_retryable_error() {
    let (endpoint, fake) = stored().await;
    let (_dir, reader) = engine_on(&endpoint).await;
    fake.trickle_gets("rel/", 100);
    let started = Instant::now();
    let got = crate::deltaglider::spool::as_background(async {
        tokio::time::timeout(
            Duration::from_secs(20),
            reader.retrieve_stream("b", "rel/b.zip"),
        )
        .await
    })
    .await
    .expect("the read has no end");
    let err = got.err().expect("a truncated body is never a success");
    assert!(is_retryable(&err), "{err:?}");
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "{:?}",
        started.elapsed()
    );
}

/// The same for a streaming PUT that downloads the reference of its folder.
#[tokio::test]
async fn a_streaming_put_against_a_trickling_backend_ends_with_a_retryable_error() {
    let (endpoint, fake) = stored().await;
    let (_dir, writer) = engine_on(&endpoint).await;
    fake.trickle_gets("reference.bin", 100);
    let (_, mut c) = pair();
    c[2000] ^= 0xff;
    let got = crate::deltaglider::spool::as_background(async {
        tokio::time::timeout(Duration::from_secs(20), put(&writer, "rel/c.zip", &c)).await
    })
    .await
    .expect("the PUT has no end");
    let err = got
        .err()
        .expect("a PUT that could not read its reference fails");
    assert!(is_retryable(&err), "{err:?}");
}
