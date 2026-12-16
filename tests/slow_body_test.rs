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

/// A PUT of `declared` bytes that sends `pieces` (each a size, then a pause
/// before the next one) and reads the answer. `None`: the connection broke.
async fn put_slowly(
    server: &TestServer,
    key: &str,
    declared: usize,
    pieces: &[(usize, Duration)],
) -> (Option<String>, Duration) {
    let started = Instant::now();
    let mut sock = TcpStream::connect(server.endpoint().trim_start_matches("http://").to_string())
        .await
        .unwrap();
    let head = format!(
        "PUT /{}/{key} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {declared}\r\n\
         Content-Type: application/octet-stream\r\nConnection: close\r\n\r\n",
        server.bucket()
    );
    let (mut rd, mut wr) = sock.into_split();
    wr.write_all(head.as_bytes()).await.unwrap();
    // The answer is timed when the server closes, not when the sender ends.
    let reader = tokio::spawn(async move {
        let mut answer = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(15), rd.read_to_end(&mut answer)).await;
        (answer, Instant::now())
    });
    let sender = async {
        for (len, pause) in pieces {
            // The server may answer and close before the body ends.
            if wr.write_all(&vec![7u8; *len]).await.is_err() {
                break;
            }
            tokio::time::sleep(*pause).await;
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
