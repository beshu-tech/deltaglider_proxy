// SPDX-License-Identifier: BUSL-1.1

//! AWS answers to GET and HEAD with each malformed or unusual conditional
//! header, on signed requests (issue #167). The table was measured on AWS S3;
//! a header that AWS ignores must not turn into a 400 here.

use crate::common;

use common::{put_object, signed_setup, TestServer};

const BODY: &[u8] = b"hello world 0123456789";

fn status_of(resp: &reqwest::Response) -> u16 {
    resp.status().as_u16()
}

async fn seeded() -> (TestServer, common::S3Http, String) {
    let (server, http) = signed_setup().await;
    let url = format!("{}/{}/obj.txt", server.endpoint(), server.bucket());
    put_object(
        &http,
        &server.endpoint(),
        server.bucket(),
        "obj.txt",
        BODY.to_vec(),
        "text/plain",
    )
    .await;
    (server, http, url)
}

/// `(header value, status, Content-Range when 206)`.
const RANGES: &[(&str, u16, Option<&str>)] = &[
    ("bytes=0-5", 206, Some("bytes 0-5/22")),
    ("bytes=-5", 206, Some("bytes 17-21/22")),
    ("bytes=5-", 206, Some("bytes 5-21/22")),
    ("bytes=0-99999", 206, Some("bytes 0-21/22")),
    ("bytes=22-", 416, None),
    ("bytes=99999999-", 416, None),
    ("bytes=-0", 416, None),
    // AWS ignores every header below and answers 200 with the whole object.
    ("bytes=abc", 200, None),
    ("bytes=0-1,3-4", 200, None),
    ("bytes=5-2", 200, None),
    ("items=0-5", 200, None),
    ("BYTES=0-5", 200, None),
    ("bytes=18446744073709551615-", 200, None),
];

#[tokio::test]
async fn range_header_answers_match_aws_on_get_and_head() {
    let (_server, http, url) = seeded().await;
    for (value, want, content_range) in RANGES {
        for method in ["GET", "HEAD"] {
            let req = if method == "GET" {
                http.get(&url)
            } else {
                http.head(&url)
            };
            let resp = req.header("range", *value).send().await.unwrap();
            assert_eq!(status_of(&resp), *want, "{method} Range: {value}");
            let got = resp
                .headers()
                .get("content-range")
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            if let Some(cr) = content_range {
                assert_eq!(got.as_deref(), Some(*cr), "{method} Range: {value}");
            }
            if *want == 200 {
                assert!(got.is_none(), "{method} Range: {value} ignored");
            }
            if method == "GET" && *want == 200 {
                assert_eq!(resp.bytes().await.unwrap().as_ref(), BODY, "Range: {value}");
            }
        }
    }
}

/// `(header, value, status)`; a date AWS cannot parse is ignored.
const DATES: &[(&str, &str, u16)] = &[
    ("if-modified-since", "garbage", 200),
    ("if-modified-since", "2099-01-01T00:00:00Z", 200),
    ("if-modified-since", "4102444800", 200),
    ("if-modified-since", "Sun, 06 Nov 2094 08:49:37 GMT", 304),
    // A two-digit year of RFC 850 means 1994 (RFC 9110 sliding window): a past date.
    ("if-modified-since", "Sunday, 06-Nov-94 08:49:37 GMT", 200),
    ("if-modified-since", "Sun Nov  6 08:49:37 2094", 304),
    ("if-unmodified-since", "garbage", 200),
    ("if-unmodified-since", "2000-01-01T00:00:00Z", 200),
    ("if-unmodified-since", "946684800", 200),
    ("if-unmodified-since", "Sat, 01 Jan 2000 00:00:00 GMT", 412),
    (
        "if-unmodified-since",
        "Saturday, 01-Jan-00 00:00:00 GMT",
        412,
    ),
    ("if-unmodified-since", "Sat Jan  1 00:00:00 2000", 412),
];

#[tokio::test]
async fn date_header_answers_match_aws_on_get_and_head() {
    let (_server, http, url) = seeded().await;
    for (name, value, want) in DATES {
        for method in ["GET", "HEAD"] {
            let req = if method == "GET" {
                http.get(&url)
            } else {
                http.head(&url)
            };
            let resp = req.header(*name, *value).send().await.unwrap();
            assert_eq!(status_of(&resp), *want, "{method} {name}: {value}");
        }
    }
}

#[tokio::test]
async fn entity_tag_lists_are_judged_as_lists_on_the_wire() {
    let (_server, http, url) = seeded().await;
    let etag = http
        .head(&url)
        .send()
        .await
        .unwrap()
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .expect("ETag");
    let cases: &[(&str, String, u16)] = &[
        ("if-none-match", format!("\"zzz\", {etag}"), 304),
        ("if-none-match", format!("{etag}, \"zzz\""), 304),
        ("if-none-match", "\"zzz\",\"yyy\"".to_string(), 200),
        ("if-match", format!("\"zzz\", {etag}"), 200),
        ("if-match", "\"zzz\",\"yyy\"".to_string(), 412),
    ];
    for (name, value, want) in cases {
        for method in ["GET", "HEAD"] {
            let req = if method == "GET" {
                http.get(&url)
            } else {
                http.head(&url)
            };
            let resp = req.header(*name, value.as_str()).send().await.unwrap();
            assert_eq!(status_of(&resp), *want, "{method} {name}: {value}");
        }
    }
}

/// The aws-chunked body of a declared length that the stream does not reach is
/// a client error (400 IncompleteBody), never a 500.
#[tokio::test]
async fn a_broken_aws_chunked_body_is_a_client_error() {
    let server = TestServer::builder().open_access().build().await;
    let http = server.http();
    let url = format!("{}/{}/chunked.bin", server.endpoint(), server.bucket());
    // (wire body, declared decoded length, why)
    let cases: &[(&[u8], &str, &str)] = &[
        (b"5\r\nhello\r\n0\r\n\r\n", "10", "declared 10, sent 5"),
        (b"5\r\nhello\r\n", "5", "no final chunk"),
    ];
    for (wire, declared, why) in cases {
        let resp = http
            .put(&url)
            .header("x-amz-content-sha256", "STREAMING-UNSIGNED-PAYLOAD-TRAILER")
            .header("x-amz-decoded-content-length", *declared)
            .header("content-length", wire.len().to_string())
            .body(wire.to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(status_of(&resp), 400, "{why}");
    }
    let get = http.get(&url).send().await.unwrap();
    assert_eq!(status_of(&get), 404, "nothing stored");
}
