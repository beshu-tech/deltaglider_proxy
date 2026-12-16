// SPDX-License-Identifier: BUSL-1.1

//! A commit task that a client write spawns runs on the clock of its request
//! (`DGP_REQUEST_TIMEOUT_SECS`): the backend write pauses it, so a slow
//! backend never ends the request with `504` while its write runs. Each test
//! runs the verb under the production deadline middleware with a budget that
//! is shorter than the backend write.

use super::multipart::adapter_test_support::{request, service};
use super::*;
use std::time::Duration;

const BUDGET: Duration = Duration::from_millis(300);
const SLOW_PUT_MS: u64 = 1_200;

async fn state() -> (Arc<AppState>, Arc<crate::storage::fake_s3::FakeS3>) {
    let (engine, fake) = crate::deltaglider::s3_engine().await;
    (AppState::for_tests(engine), fake)
}

fn put_request(key: &str, body: Vec<u8>) -> s3s::S3Request<s3s::dto::PutObjectInput> {
    let len = body.len();
    let input = s3s::dto::PutObjectInput::builder()
        .bucket("b".into())
        .key(key.into())
        .body(Some(s3s::dto::StreamingBlob::from(s3s::Body::from(body))))
        .build()
        .unwrap();
    let mut req = request(input);
    req.headers
        .append("content-length", len.to_string().parse().unwrap());
    req
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_commit_task_of_a_put_pauses_the_clock_of_its_request() {
    let (state, fake) = state().await;
    let svc = service(state.clone());
    fake.set_delay_ms("PUT", SLOW_PUT_MS);
    let started = std::time::Instant::now();
    let status = crate::request_deadline::status_under_budget(BUDGET, async move {
        let _ = super::object::put_object(&svc, put_request("a/photo.jpg", vec![1u8; 1024])).await;
    })
    .await;
    assert_eq!(status, 200, "the write of a slow backend ended the request");
    assert!(
        started.elapsed() >= Duration::from_millis(SLOW_PUT_MS),
        "the backend write was not slow"
    );
    assert!(state.engine.load().head("b", "a/photo.jpg").await.is_ok());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_commit_task_of_a_copy_pauses_the_clock_of_its_request() {
    let (state, fake) = state().await;
    let svc = service(state.clone());
    state
        .engine
        .load()
        .store(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            "a/src.jpg",
            &[2u8; 1024],
            None,
            Default::default(),
        )
        .await
        .unwrap();
    fake.set_delay_ms("COPY", SLOW_PUT_MS);
    let input = s3s::dto::CopyObjectInput::builder()
        .bucket("b".into())
        .key("a/copy.jpg".into())
        .copy_source(s3s::dto::CopySource::Bucket {
            bucket: "b".into(),
            key: "a/src.jpg".into(),
            version_id: None,
        })
        .build()
        .unwrap();
    let started = std::time::Instant::now();
    let status = crate::request_deadline::status_under_budget(BUDGET, async move {
        let _ = super::copy::copy_object(&svc, request(input)).await;
    })
    .await;
    assert_eq!(status, 200, "the write of a slow backend ended the request");
    assert!(
        started.elapsed() >= Duration::from_millis(SLOW_PUT_MS),
        "the backend write was not slow"
    );
    assert!(state.engine.load().head("b", "a/copy.jpg").await.is_ok());
}
