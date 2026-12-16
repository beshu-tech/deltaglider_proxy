// SPDX-License-Identifier: BUSL-1.1

//! A commit task that a client write spawns runs on the clock of its request
//! (`DGP_REQUEST_TIMEOUT_SECS`): the backend write pauses it, so a slow
//! backend never ends the request with `504` while its write runs. Each test
//! runs the verb under the production deadline middleware and holds the
//! backend write until it has outlasted the whole budget.

use super::multipart::adapter_test_support::{request, service};
use super::*;
use std::time::Duration;

const BUDGET: Duration = Duration::from_millis(1_000);
// Each test has its own key: the object locks are process-wide, so a test
// that holds a write on a shared key makes the others wait on the budget.

/// Run `work` under the deadline middleware with its backend write (`op` on a
/// path with `path`) held until the write was seen and the budget passed. Only
/// the work around the write runs on the budget, which leaves it a full second.
pub(super) async fn status_with_write_held<F>(
    fake: &crate::storage::fake_s3::FakeS3,
    op: &str,
    path: &str,
    work: F,
) -> axum::http::StatusCode
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    fake.stall(op, path);
    let request = crate::request_deadline::status_under_budget(BUDGET, work);
    let hold = async {
        fake.until_stalled(&[op], path).await;
        tokio::time::sleep(BUDGET + Duration::from_millis(300)).await;
        fake.release_stalls();
    };
    let (status, ()) = tokio::join!(request, hold);
    status
}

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
    let status = status_with_write_held(&fake, "PUT", "clock-put/photo.jpg", async move {
        let _ =
            super::object::put_object(&svc, put_request("clock-put/photo.jpg", vec![1u8; 1024]))
                .await;
    })
    .await;
    assert_eq!(status, 200, "the write of a slow backend ended the request");
    assert!(state
        .engine
        .load()
        .head("b", "clock-put/photo.jpg")
        .await
        .is_ok());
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
            "clock-copy/src.jpg",
            &[2u8; 1024],
            None,
            Default::default(),
        )
        .await
        .unwrap();
    let input = s3s::dto::CopyObjectInput::builder()
        .bucket("b".into())
        .key("clock-copy/copy.jpg".into())
        .copy_source(s3s::dto::CopySource::Bucket {
            bucket: "b".into(),
            key: "clock-copy/src.jpg".into(),
            version_id: None,
        })
        .build()
        .unwrap();
    let status = status_with_write_held(&fake, "COPY", "clock-copy/copy.jpg", async move {
        let _ = super::copy::copy_object(&svc, request(input)).await;
    })
    .await;
    assert_eq!(status, 200, "the write of a slow backend ended the request");
    assert!(state
        .engine
        .load()
        .head("b", "clock-copy/copy.jpg")
        .await
        .is_ok());
}
