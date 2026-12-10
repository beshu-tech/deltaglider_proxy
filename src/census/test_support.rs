// SPDX-License-Identifier: BUSL-1.1

//! Request-count fixtures for the scans: an engine on a fake S3, and raw
//! objects written straight into the fake (no proxy metadata, no listing
//! facts, unknown to the listing-size cache).

use crate::deltaglider::{DeltaGliderEngine, DynEngine};
use crate::storage::{DynStorageBackend, FakeS3};
use futures::StreamExt;
use std::sync::Arc;

/// An engine on a new fake S3 with bucket `b`, and the fake's endpoint.
pub(crate) async fn fake_s3_engine() -> (DynEngine, Arc<FakeS3>, String) {
    let (endpoint, fake) = crate::storage::fake_s3::start().await;
    let s3 = crate::storage::s3_test_support::for_test_endpoint(&endpoint);
    let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(s3);
    let engine = DeltaGliderEngine::new_with_backend(
        Arc::new(backend),
        &crate::config::Config::default(),
        None,
    );
    engine.create_bucket("b").await.unwrap();
    (engine, fake, endpoint)
}

/// An app state on a fake S3 with bucket `b` and a usage counter.
pub(crate) async fn counted_state() -> (
    Arc<crate::api::handlers::AppState>,
    Arc<FakeS3>,
    String,
    Arc<crate::census::Census>,
) {
    let (engine, fake, endpoint) = fake_s3_engine().await;
    let usage = Arc::new(crate::census::Census::in_memory().unwrap());
    let engine = engine.with_census(Some(usage.clone()));
    let mut state = Arc::try_unwrap(crate::api::handlers::AppState::for_tests(engine))
        .ok()
        .expect("a new state has one owner");
    state.census = Some(usage.clone());
    (Arc::new(state), fake, endpoint, usage)
}

/// PUT `b/<key>` straight into the fake, past the proxy write path.
pub(crate) async fn put_raw(endpoint: &str, key: &str, body: &[u8]) {
    put_raw_with(&reqwest::Client::new(), endpoint, key, body).await
}

async fn put_raw_with(http: &reqwest::Client, endpoint: &str, key: &str, body: &[u8]) {
    let status = http
        .put(format!("{endpoint}/b/{key}"))
        .body(body.to_vec())
        .send()
        .await
        .unwrap()
        .status();
    assert!(status.is_success(), "raw PUT {key}: {status}");
}

/// [`put_raw`] for many keys, 32 at a time, each with a 10-byte body.
pub(crate) async fn put_raw_many(endpoint: &str, keys: impl IntoIterator<Item = String>) {
    // One client for all: `Client::new()` loads the TLS roots, about
    // 50 ms of CPU per PUT.
    let http = &reqwest::Client::new();
    futures::stream::iter(keys)
        .map(|key| async move { put_raw_with(http, endpoint, &key, b"0123456789").await })
        .buffer_unordered(32)
        .collect::<Vec<()>>()
        .await;
}

/// The LIST requests outside the listing-facts namespace.
pub(crate) fn scope_lists(fake: &FakeS3) -> Vec<String> {
    fake.requests()
        .into_iter()
        .filter(|r| {
            r.starts_with("GET ")
                && r.contains("list-type=2")
                && !crate::storage::fake_s3::list_prefix(r).starts_with(".dg/")
        })
        .collect()
}

/// The LIST requests that read listing facts.
pub(crate) fn facts_lists(fake: &FakeS3) -> usize {
    fake.requests()
        .iter()
        .filter(|r| {
            r.contains("list-type=2") && crate::storage::fake_s3::list_prefix(r).starts_with(".dg/")
        })
        .count()
}

/// The object HEAD requests in bucket `b`.
pub(crate) fn heads(fake: &FakeS3) -> usize {
    fake.requests()
        .iter()
        .filter(|r| r.starts_with("HEAD /b/"))
        .count()
}
