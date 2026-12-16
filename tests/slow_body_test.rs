// SPDX-License-Identifier: BUSL-1.1

//! Request bodies and the total time of a request (issue #204, S3a): a body
//! above the spool threshold is cut only when it stalls, never because it is
//! large; a small body keeps the total.

use crate::common::TestServer;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const KIB: usize = 1024;

/// A server with a 2 s total, a 1 s stall window and a 64 KiB spool threshold.
async fn server() -> TestServer {
    TestServer::builder()
        .open_access()
        .env("DGP_REQUEST_TIMEOUT_SECS", "2")
        .env("DGP_RESPONSE_STALL_SECS", "1")
        .env("DGP_SPOOL_THRESHOLD_BYTES", "65536")
        .build()
        .await
}

/// A request that sends `first`, then `pieces` (each a size, then a pause
/// before the next one), then `last`, and reads the answer. `declared` is
/// the Content-Length. `None`: the connection broke. The time is when the
/// server answered, not when the sender ended.
async fn send_slowly(
    server: &TestServer,
    request_line: &str,
    content_type: &str,
    declared: usize,
    (first, pieces, last): (Vec<u8>, &[(usize, Duration)], Vec<u8>),
) -> (Option<String>, Duration) {
    let started = Instant::now();
    let sock = TcpStream::connect(server.endpoint().trim_start_matches("http://").to_string())
        .await
        .unwrap();
    let head = format!(
        "{request_line} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {declared}\r\n\
         Content-Type: {content_type}\r\nConnection: close\r\n\r\n"
    );
    let (mut rd, mut wr) = sock.into_split();
    wr.write_all(head.as_bytes()).await.unwrap();
    let reader = tokio::spawn(async move {
        let mut answer = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(15), rd.read_to_end(&mut answer)).await;
        (answer, Instant::now())
    });
    let sender = async {
        // The server may answer and close before the body ends.
        if wr.write_all(&first).await.is_ok() {
            for (len, pause) in pieces {
                if wr.write_all(&vec![7u8; *len]).await.is_err() {
                    break;
                }
                tokio::time::sleep(*pause).await;
            }
            let _ = wr.write_all(&last).await;
        }
        std::future::pending::<()>().await
    };
    let (answer, ended) = tokio::select! {
        r = reader => r.unwrap(),
        () = sender => unreachable!(),
    };
    let text = String::from_utf8_lossy(&answer).to_string();
    ((!text.is_empty()).then_some(text), ended - started)
}

/// A PUT of `declared` bytes that sends `pieces`.
async fn put_slowly(
    server: &TestServer,
    key: &str,
    declared: usize,
    pieces: &[(usize, Duration)],
) -> (Option<String>, Duration) {
    let line = format!("PUT /{}/{key}", server.bucket());
    send_slowly(
        server,
        &line,
        "application/octet-stream",
        declared,
        (Vec::new(), pieces, Vec::new()),
    )
    .await
}

/// A body that arrives steadily takes more than twice the total and ends 200.
/// Before the stall rule the request ended `504` at 2 s.
#[tokio::test]
async fn a_slow_but_steady_large_body_outlives_the_total() {
    let server = server().await;
    // 80 KiB every half second for 5 s: above the 64 KiB per window the rule asks.
    let pieces = vec![(80 * KIB, Duration::from_millis(500)); 10];
    let (answer, took) = put_slowly(&server, "steady.bin", 800 * KIB, &pieces).await;
    let answer = answer.expect("an answer");
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(
        took > Duration::from_secs(4),
        "it ran past the total: {took:?}"
    );
}

/// A body that goes silent is cut after one window, with a 400.
#[tokio::test]
async fn a_silent_large_body_is_cut_after_one_window() {
    let server = server().await;
    let pieces = [(10 * KIB, Duration::from_secs(6))];
    let (answer, took) = put_slowly(&server, "silent.bin", 800 * KIB, &pieces).await;
    let answer = answer.expect("an answer");
    assert!(answer.starts_with("HTTP/1.1 400"), "{answer}");
    assert!(answer.contains("RequestTimeout"), "{answer}");
    assert!(
        took < Duration::from_secs(4),
        "cut at the window, not at the end of the pause: {took:?}"
    );
}

/// A small body (at or under the threshold) keeps the total: `504` at 2 s.
#[tokio::test]
async fn a_small_silent_body_keeps_the_total() {
    let server = server().await;
    let pieces = [(100, Duration::from_secs(6))];
    let (answer, took) = put_slowly(&server, "small.bin", 4 * KIB, &pieces).await;
    let answer = answer.expect("an answer");
    assert!(answer.starts_with("HTTP/1.1 504"), "{answer}");
    assert!(
        took > Duration::from_millis(1500) && took < Duration::from_secs(4),
        "{took:?}"
    );
}

/// The slot and the spool of a cut body are free again.
#[tokio::test]
async fn a_cut_body_leaves_the_server_usable() {
    let server = server().await;
    let (answer, _) = put_slowly(
        &server,
        "cut.bin",
        800 * KIB,
        &[(10 * KIB, Duration::from_secs(3))],
    )
    .await;
    assert!(answer.expect("an answer").starts_with("HTTP/1.1 400"));
    let (answer, _) = put_slowly(&server, "after.bin", 1000, &[(1000, Duration::ZERO)]).await;
    assert!(answer.expect("an answer").starts_with("HTTP/1.1 200"));
}

/// A server where a body of 2 MiB must move at 512 KiB per 1 s window.
async fn strict_server() -> TestServer {
    TestServer::builder()
        .open_access()
        .env("DGP_REQUEST_TIMEOUT_SECS", "2")
        .env("DGP_RESPONSE_STALL_SECS", "1")
        .env("DGP_RESPONSE_MAX_HOLD_SECS", "4")
        .env("DGP_SPOOL_THRESHOLD_BYTES", "65536")
        .build()
        .await
}

const OPEN_CREDS: (&str, &str) = ("openkey", "openkey");
const BOUNDARY: &str = "dgp-boundary";

/// A form POST of a file of `file_len` bytes, sent in `pieces`. The form
/// holds the signed fields, then the file.
async fn form_slowly(
    server: &TestServer,
    file_len: usize,
    pieces: &[(usize, Duration)],
) -> (Option<String>, Duration) {
    let mut first = String::new();
    for (name, value) in crate::common::signed_form_fields(server.bucket(), OPEN_CREDS, 4 << 20) {
        first.push_str(&format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
        ));
    }
    first.push_str(&format!(
        "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"x.bin\"\r\n\
         Content-Type: application/octet-stream\r\n\r\n"
    ));
    let last = format!("\r\n--{BOUNDARY}--\r\n");
    let declared = first.len() + file_len + last.len();
    let line = format!("POST /{}", server.bucket());
    send_slowly(
        server,
        &line,
        &format!("multipart/form-data; boundary={BOUNDARY}"),
        declared,
        (first.into_bytes(), pieces, last.into_bytes()),
    )
    .await
}

/// A form file follows the rate rule of its size, as a PUT does: 2 MiB at
/// 80 KiB/s is cut after one window although it sends more than 64 KiB.
#[tokio::test]
async fn a_slow_form_file_is_cut_by_the_rate_of_its_size() {
    let server = strict_server().await;
    let pieces = vec![(80 * KIB, Duration::from_secs(1)); 26];
    let (answer, took) = form_slowly(&server, 2080 * KIB, &pieces).await;
    let answer = answer.expect("an answer");
    assert!(answer.starts_with("HTTP/1.1 400"), "{answer}");
    assert!(answer.contains("RequestTimeout"), "{answer}");
    assert!(took < Duration::from_secs(5), "{took:?}");
}

/// The same form at a rate above the minimum is stored.
#[tokio::test]
async fn a_form_file_above_the_rate_is_stored() {
    let server = strict_server().await;
    // 2 MiB in 4 pieces of 512 KiB, 0.4 s apart: above 512 KiB per second.
    let pieces = vec![(512 * KIB, Duration::from_millis(400)); 4];
    let (answer, _) = form_slowly(&server, 2048 * KIB, &pieces).await;
    let answer = answer.expect("an answer");
    assert!(answer.starts_with("HTTP/1.1 2"), "{answer}");
}

/// An UploadPart body follows the same rule.
#[tokio::test]
async fn a_slow_upload_part_is_cut_by_the_rate_of_its_size() {
    let server = strict_server().await;
    let base = server.endpoint();
    let created = reqwest::Client::new()
        .post(format!("{base}/{}/mpu.bin?uploads", server.bucket()))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let id = created
        .split("<UploadId>")
        .nth(1)
        .and_then(|t| t.split("</UploadId>").next())
        .unwrap_or_else(|| panic!("no upload id in {created}"))
        .to_string();
    let line = format!(
        "PUT /{}/mpu.bin?partNumber=1&uploadId={id}",
        server.bucket()
    );
    let pieces = vec![(80 * KIB, Duration::from_secs(1)); 26];
    let (answer, took) = send_slowly(
        &server,
        &line,
        "application/octet-stream",
        2080 * KIB,
        (Vec::new(), &pieces, Vec::new()),
    )
    .await;
    let answer = answer.expect("an answer");
    assert!(answer.starts_with("HTTP/1.1 400"), "{answer}");
    assert!(answer.contains("RequestTimeout"), "{answer}");
    assert!(took < Duration::from_secs(5), "{took:?}");
}

/// The store of a PutObject runs in a spawned task. Its streamed encode
/// phase has its own bound, so it outlasts the 2 s total and the answer is
/// 200. Before the spawned task took the clock of its request, the pause was
/// lost and the request ended `504`.
#[tokio::test]
async fn a_store_phase_longer_than_the_total_answers_200() {
    let server = TestServer::builder()
        .open_access()
        .env("DGP_REQUEST_TIMEOUT_SECS", "2")
        .env("DGP_SPOOL_THRESHOLD_BYTES", "65536")
        .env("DGP_TEST_STORE_STALL_MS", "3500")
        .build()
        .await;
    let url = format!("{}/{}/builds/app.zip", server.endpoint(), server.bucket());
    let started = Instant::now();
    let response = reqwest::Client::new()
        .put(url)
        .body(vec![9u8; 100 * KIB])
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200, "{:?}", response.text().await);
    assert!(
        started.elapsed() > Duration::from_secs(3),
        "the store ran past the total: {:?}",
        started.elapsed()
    );
}

/// Two GETs of one large delta: the second waits for the fill that the first
/// runs, and that fill is longer than the 2 s total. Both answer 200. Before
/// the wait paused the clock, the second ended `504`.
#[tokio::test]
async fn a_get_that_waits_for_a_fill_outlives_the_total() {
    let server = TestServer::builder()
        .open_access()
        .env("DGP_REQUEST_TIMEOUT_SECS", "2")
        .env("DGP_SPOOL_THRESHOLD_BYTES", "65536")
        .env("DGP_TEST_FILL_STALL_MS", "3500")
        .build()
        .await;
    let client = reqwest::Client::new();
    let base: Vec<u8> = (0..100 * KIB as u32).map(|n| (n % 251) as u8).collect();
    let mut next = base.clone();
    next[500] ^= 0xff;
    let url = |name: &str| format!("{}/{}/builds/{name}", server.endpoint(), server.bucket());
    for (name, body) in [("a.zip", &base), ("b.zip", &next)] {
        let put = client
            .put(url(name))
            .body(body.clone())
            .send()
            .await
            .unwrap();
        assert_eq!(put.status(), 200);
    }
    let get = || async {
        let response = client.get(url("b.zip")).send().await.unwrap();
        let status = response.status();
        (status, response.bytes().await.map(|b| b.len()))
    };
    let (first, second) = tokio::join!(get(), get());
    assert_eq!(first.0, 200, "{first:?}");
    assert_eq!(second.0, 200, "{second:?}");
    assert_eq!(first.1.unwrap(), next.len());
    assert_eq!(second.1.unwrap(), next.len());
}
