// SPDX-License-Identifier: BUSL-1.1

//! Epic #142 (F43): small list/metadata inconsistencies, on the filesystem
//! backend and on MinIO.

use crate::common;
use common::TestServer;

async fn servers() -> Vec<(&'static str, TestServer, String)> {
    let mut out = vec![(
        "filesystem",
        TestServer::builder().build().await,
        String::new(),
    )];
    if common::minio_available().await {
        let s3 = TestServer::builder()
            .s3_endpoint(&common::minio_endpoint_url())
            .bucket(common::MINIO_BUCKET)
            .build()
            .await;
        // Keep the shared MinIO bucket apart between runs.
        let root = format!("edges-{}/", uuid::Uuid::new_v4().simple());
        out.push(("minio", s3, root));
    }
    out
}

/// `prefix=/` names no key: no stored key starts with `/`. The flat listing
/// said 0 keys; the `/` delimiter listed the whole root.
#[tokio::test]
async fn a_prefix_of_a_slash_lists_nothing_with_or_without_a_delimiter() {
    for (name, server, root) in servers().await {
        let client = server.s3_client().await;
        let bucket = server.bucket();
        client
            .put_object()
            .bucket(bucket)
            .key(format!("{root}top.txt"))
            .body(b"x".to_vec().into())
            .send()
            .await
            .unwrap();
        for delimiter in [None, Some("/"), Some("_")] {
            let mut req = client.list_objects_v2().bucket(bucket).prefix("/");
            if let Some(d) = delimiter {
                req = req.delimiter(d);
            }
            let out = req.send().await.unwrap();
            assert!(
                out.contents().is_empty() && out.common_prefixes().is_empty(),
                "{name} delimiter {delimiter:?}: {:?} {:?}",
                out.contents(),
                out.common_prefixes()
            );
        }
    }
}

/// `max-uploads=0` answers no uploads and echoes 0 (it echoed 1).
#[tokio::test]
async fn max_uploads_of_zero_is_echoed_as_zero() {
    let server = TestServer::builder().build().await;
    let client = server.s3_client().await;
    client
        .create_multipart_upload()
        .bucket(server.bucket())
        .key("mp/a.bin")
        .send()
        .await
        .unwrap();
    let out = client
        .list_multipart_uploads()
        .bucket(server.bucket())
        .max_uploads(0)
        .send()
        .await
        .unwrap();
    assert_eq!(out.max_uploads(), Some(0));
    assert!(out.uploads().is_empty(), "{:?}", out.uploads());
    assert_eq!(out.is_truncated(), Some(false));
}

/// An empty user-metadata value is metadata: HEAD returns the header with
/// an empty value (it was dropped).
#[tokio::test]
async fn an_empty_metadata_value_is_kept() {
    for (name, server, root) in servers().await {
        let client = server.s3_client().await;
        let key = format!("{root}meta.txt");
        client
            .put_object()
            .bucket(server.bucket())
            .key(&key)
            .metadata("e", "")
            .metadata("f", "v")
            .body(b"x".to_vec().into())
            .send()
            .await
            .unwrap();
        let head = client
            .head_object()
            .bucket(server.bucket())
            .key(&key)
            .send()
            .await
            .unwrap();
        let meta = head.metadata().cloned().unwrap_or_default();
        assert_eq!(meta.get("f").map(String::as_str), Some("v"), "{name}");
        assert_eq!(
            meta.get("e").map(String::as_str),
            Some(""),
            "{name}: {meta:?}"
        );
    }
}

/// The same with a raw request (`x-amz-meta-e:` with nothing after it).
#[tokio::test]
async fn an_empty_raw_metadata_header_is_kept() {
    for (name, server, root) in servers().await {
        let http = server.http();
        let url = format!("{}/{}/{root}raw.txt", server.endpoint(), server.bucket());
        let put = http
            .put(&url)
            .header("x-amz-meta-e", "")
            .body("x")
            .send()
            .await
            .unwrap();
        assert!(put.status().is_success(), "{name} {}", put.status());
        let head = http.head(&url).send().await.unwrap();
        assert_eq!(
            head.headers()
                .get("x-amz-meta-e")
                .map(|v| v.to_str().unwrap()),
            Some(""),
            "{name}: {:?}",
            head.headers()
        );
    }
}

/// Non-ASCII metadata is returned in the one form that S3 uses
/// (`=?UTF-8?B?…?=`), whichever backend stored it (the filesystem backend
/// answered `B`, MinIO `q`).
#[tokio::test]
async fn non_ascii_metadata_comes_back_in_one_form() {
    let mut forms = Vec::new();
    for (name, server, root) in servers().await {
        let http = server.http();
        let url = format!("{}/{}/{root}enc.txt", server.endpoint(), server.bucket());
        let put = http
            .put(&url)
            .header("x-amz-meta-note", "=?UTF-8?B?w6k=?=")
            .body("x")
            .send()
            .await
            .unwrap();
        assert!(put.status().is_success(), "{name} {}", put.status());
        let head = http.head(&url).send().await.unwrap();
        let raw = head
            .headers()
            .get("x-amz-meta-note")
            .map(|v| v.to_str().unwrap().to_string())
            .unwrap_or_default();
        forms.push((name, raw));
    }
    for (name, raw) in &forms {
        assert_eq!(raw, "=?UTF-8?B?w6k=?=", "{name}: {forms:?}");
    }
}

/// A file name of 250 to 254 bytes is stored whole on every backend: a
/// delta-eligible key whose `.delta` name is above 255 bytes falls back to
/// a whole object instead of failing the second upload.
#[tokio::test]
async fn a_long_name_stores_whether_or_not_it_would_be_a_delta() {
    for (name, server, root) in servers().await {
        let client = server.s3_client().await;
        let base: Vec<u8> = (0..60_000u32).map(|i| (i * 31 % 251) as u8).collect();
        let mut next = base.clone();
        next[100] ^= 0xff;
        for len in [249usize, 250, 254, 255] {
            let file = format!("{}.zip", "n".repeat(len - 4));
            let key = format!("{root}long/{file}");
            for body in [&base, &next] {
                let put = client
                    .put_object()
                    .bucket(server.bucket())
                    .key(&key)
                    .body(body.clone().into())
                    .send()
                    .await;
                assert!(put.is_ok(), "{name} name of {len} bytes: {put:?}");
            }
            let got = client
                .get_object()
                .bucket(server.bucket())
                .key(&key)
                .send()
                .await
                .unwrap()
                .body
                .collect()
                .await
                .unwrap()
                .into_bytes();
            assert_eq!(got.as_ref(), next.as_slice(), "{name} {len}");
        }
    }
}

/// Pure: is `text` made only of characters that XML 1.0 allows?
fn is_xml10(text: &str) -> bool {
    text.chars().all(|c| {
        matches!(c, '\t' | '\n' | '\r')
            || ('\u{20}'..='\u{D7FF}').contains(&c)
            || ('\u{E000}'..='\u{FFFD}').contains(&c)
            || ('\u{10000}'..='\u{10FFFF}').contains(&c)
    })
}

/// F39 (epic #142). S3 stores a key with a control character, and so does
/// the filesystem backend, so the proxy does not refuse it. A default LIST
/// body then holds the raw character, as S3's does, and a strict XML parser
/// rejects it; the AWS SDKs ask for `encoding-type=url` by themselves, and
/// then every body is well-formed XML 1.0. This test holds the safe mode to
/// that, for keys of every class of XML-invalid character.
#[tokio::test]
async fn an_encoding_type_url_listing_is_well_formed_for_any_key() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    let keys = [
        "ctl/a%01b",
        "ctl/c%08d",
        "ctl/e%0Bf",
        "ctl/g%1Fh",
        "ctl/i%7Fj",
        "ctl/k%EF%BF%BFl", // U+FFFF
        "ctl/m%EF%BF%BEn", // U+FFFE
        "ctl/plain",
        "ctl/%C3%A9",
        "ctl/%F0%9F%98%80",
    ];
    for key in keys {
        let put = http
            .put(format!("{}/{}/{key}", server.endpoint(), server.bucket()))
            .body("x")
            .send()
            .await
            .unwrap();
        assert!(put.status().is_success(), "{key}: {}", put.status());
    }
    for query in [
        "list-type=2&encoding-type=url&prefix=ctl%2F",
        "list-type=2&encoding-type=url&prefix=ctl%2F&delimiter=%2F",
        "encoding-type=url&prefix=ctl%2F",
        "list-type=2&encoding-type=url&prefix=ctl%2F&max-keys=1&start-after=ctl%2Fa",
    ] {
        let body = http
            .get(format!("{}/{}?{query}", server.endpoint(), server.bucket()))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(is_xml10(&body), "{query}: {body:?}");
    }
}

/// L1 (#171): a key below `.dg` that an older release left on disk is the
/// proxy's own. LIST hides it for every delimiter, no request reads, deletes
/// or copies it, and DeleteBucket removes it.
#[tokio::test]
async fn a_key_below_dg_is_hidden_refused_and_removed_with_the_bucket() {
    let server = TestServer::builder().build().await;
    let client = server.s3_client().await;
    let bucket = server.bucket();
    let legacy = server
        .data_dir()
        .unwrap()
        .join(bucket)
        .join("deltaspaces/old/.dg");
    std::fs::create_dir_all(&legacy).unwrap();
    std::fs::write(legacy.join("keep.jpg"), b"legacy").unwrap();
    client
        .put_object()
        .bucket(bucket)
        .key("old/live.txt")
        .body(b"x".to_vec().into())
        .send()
        .await
        .unwrap();

    for delimiter in [None, Some("/"), Some("."), Some("g")] {
        for prefix in ["", "old/", "old/.dg/"] {
            let mut req = client.list_objects_v2().bucket(bucket).prefix(prefix);
            if let Some(d) = delimiter {
                req = req.delimiter(d);
            }
            let out = req.send().await.unwrap();
            let mut seen: Vec<String> = out
                .contents()
                .iter()
                .filter_map(|o| o.key().map(String::from))
                .collect();
            seen.extend(
                out.common_prefixes()
                    .iter()
                    .filter_map(|p| p.prefix().map(String::from)),
            );
            assert!(
                seen.iter().all(|k| !k.contains(".dg")),
                "{delimiter:?} {prefix:?}: {seen:?}"
            );
        }
    }
    fn status<E: std::fmt::Debug>(e: aws_sdk_s3::error::SdkError<E>) -> u16 {
        e.raw_response()
            .unwrap_or_else(|| panic!("{e:?}"))
            .status()
            .as_u16()
    }
    let key = "old/.dg/keep.jpg";
    let got = client.get_object().bucket(bucket).key(key).send().await;
    assert_eq!(status(got.err().unwrap()), 400);
    let head = client.head_object().bucket(bucket).key(key).send().await;
    assert_eq!(status(head.err().unwrap()), 400);
    let del = client.delete_object().bucket(bucket).key(key).send().await;
    assert_eq!(status(del.err().unwrap()), 400);
    let copy = client
        .copy_object()
        .bucket(bucket)
        .key("old/copy.jpg")
        .copy_source(format!("{bucket}/{key}"))
        .send()
        .await;
    assert_eq!(status(copy.err().unwrap()), 400);
    assert!(legacy.join("keep.jpg").exists());

    client
        .delete_object()
        .bucket(bucket)
        .key("old/live.txt")
        .send()
        .await
        .unwrap();
    client.delete_bucket().bucket(bucket).send().await.unwrap();
    assert!(!legacy.exists(), "DeleteBucket removed the leftover");
}

/// The status and the body of a raw request.
async fn raw(req: common::S3RequestBuilder) -> (u16, String) {
    let resp = req.send().await.unwrap();
    let status = resp.status().as_u16();
    (status, resp.text().await.unwrap())
}

/// R23-3. A control character in a value that an answer echoes is `400
/// InvalidArgument`, never `500` (the s3s serializer refuses it). Every
/// echoed field of every answer is one row. A LIST field that
/// `encoding-type=url` encodes is served with it; every other field stays a 400.
#[tokio::test]
async fn a_control_character_in_an_echoed_request_value_is_a_400_never_a_500() {
    // (query, encoded by encoding-type=url)
    let lists = [
        ("prefix=%01", true),
        ("delimiter=%01", true),
        ("marker=%01", true),
        ("list-type=2&prefix=%01", true),
        ("list-type=2&delimiter=%01", true),
        ("list-type=2&start-after=%01", true),
        ("list-type=2&continuation-token=%01", false),
        ("list-type=2&max-keys=%01", false),
        ("list-type=2&fetch-owner=%01", false),
        ("uploads&prefix=%01", true),
        ("uploads&delimiter=%01", true),
        ("uploads&key-marker=%01", true),
        ("uploads&upload-id-marker=%01", false),
        ("uploads&max-uploads=%01", false),
    ];
    for (name, server, root) in servers().await {
        let http = server.http();
        let bucket_url = format!("{}/{}", server.endpoint(), server.bucket());
        for (query, encoded) in lists {
            for with_encoding in [false, true] {
                let q = if with_encoding {
                    format!("{query}&encoding-type=url")
                } else {
                    query.to_string()
                };
                let (status, body) = raw(http.get(format!("{bucket_url}?{q}"))).await;
                let served = with_encoding && encoded;
                let want = if served { 200 } else { 400 };
                assert_eq!(status, want, "{name} {q}: {body}");
                assert!(!body.contains('\u{1}'), "{name} {q}: {body}");
                if !served {
                    assert!(body.contains("InvalidArgument"), "{name} {q}: {body}");
                }
            }
        }
        // The key of a multipart answer has no encoding: the whole request is refused.
        let key = format!("{bucket_url}/{root}k%01x");
        let sent = [
            ("CreateMultipartUpload", http.post(format!("{key}?uploads"))),
            ("ListParts", http.get(format!("{key}?uploadId=u1"))),
            (
                "CompleteMultipartUpload",
                http.post(format!("{key}?uploadId=u1")).body(
                    "<CompleteMultipartUpload><Part><PartNumber>1</PartNumber>\
                     <ETag>\"a\"</ETag></Part></CompleteMultipartUpload>",
                ),
            ),
            (
                "UploadPart id",
                http.put(format!("{bucket_url}/{root}k?partNumber=1&uploadId=u%01"))
                    .body("x"),
            ),
            (
                "AbortMultipartUpload id",
                http.delete(format!("{bucket_url}/{root}k?uploadId=u%01")),
            ),
        ];
        for (op, request) in sent {
            let (status, body) = raw(request).await;
            assert_eq!(status, 400, "{name} {op}: {body}");
            assert!(body.contains("InvalidArgument"), "{name} {op}: {body}");
            assert!(!body.contains('\u{1}'), "{name} {op}: {body}");
        }
    }
}

/// R23-3. DeleteObjects names every key in its answer: a key or a version
/// id with a control character refuses the whole request before any delete.
#[tokio::test]
async fn delete_objects_with_a_control_character_deletes_nothing() {
    for (name, server, root) in servers().await {
        let http = server.http();
        let bucket_url = format!("{}/{}", server.endpoint(), server.bucket());
        let kept = format!("{root}kept.txt");
        let put = http
            .put(format!("{bucket_url}/{kept}"))
            .body("x")
            .send()
            .await
            .unwrap();
        assert!(put.status().is_success(), "{name}");
        for object in [
            format!("<Key>{kept}</Key><VersionId>v\u{1}</VersionId>"),
            format!("<Key>{root}a\u{1}b</Key>"),
        ] {
            let xml = format!(
                "<Delete><Object><Key>{kept}</Key></Object><Object>{object}</Object></Delete>"
            );
            let (status, body) = raw(http.post(format!("{bucket_url}?delete")).body(xml)).await;
            assert_eq!(status, 400, "{name}: {body}");
            assert!(body.contains("InvalidArgument"), "{name}: {body}");
            let head = http
                .head(format!("{bucket_url}/{kept}"))
                .send()
                .await
                .unwrap();
            assert_eq!(head.status().as_u16(), 200, "{name}: nothing was deleted");
        }
    }
}

/// R23-3. An error text that names a key shows its control character, so the
/// 400 reaches the client (it was a 500 from the serializer).
#[tokio::test]
async fn an_error_text_that_names_a_key_shows_the_control_character() {
    for (name, server, root) in servers().await {
        let http = server.http();
        let bucket_url = format!("{}/{}", server.endpoint(), server.bucket());
        let (status, body) = raw(http.get(format!("{bucket_url}/{root}a%01/.dg/x"))).await;
        assert_eq!(status, 400, "{name}: {body}");
        assert!(body.contains("⟨U+0001⟩"), "{name}: {body}");
        let (status, body) = raw(http
            .put(format!("{bucket_url}/{root}a%01/reference.bin"))
            .body("x"))
        .await;
        assert_eq!(status, 400, "{name}: {body}");
        assert!(!body.contains('\u{1}'), "{name}: {body}");
    }
}

/// R23-3. A key that the backend stores with a control character (F39: the
/// filesystem backend does) cannot be echoed in a plain LIST: 400 that names
/// `encoding-type=url`, not 500. With the url encoding the LIST answers.
#[tokio::test]
async fn a_stored_key_with_a_control_character_needs_the_url_encoding() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    let bucket_url = format!("{}/{}", server.endpoint(), server.bucket());
    let put = http
        .put(format!("{bucket_url}/stored/c%01k.txt"))
        .body("x")
        .send()
        .await
        .unwrap();
    assert_eq!(put.status().as_u16(), 200);
    for query in [
        "list-type=2&prefix=stored%2F",
        "prefix=stored%2F",
        "list-type=2&prefix=stored%2F&delimiter=%2F&encoding-type=nope",
    ] {
        let (status, body) = raw(http.get(format!("{bucket_url}?{query}"))).await;
        assert_eq!(status, 400, "{query}: {body}");
        assert!(body.contains("encoding-type=url"), "{query}: {body}");
    }
    let (status, body) = raw(http.get(format!(
        "{bucket_url}?list-type=2&prefix=stored%2F&encoding-type=url"
    )))
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("stored/c%01k.txt"), "{body}");
}

/// R23-6. `deltaglider_build_info{backend_type}` follows a config apply (the
/// wizard moves a filesystem proxy to S3), in both directions.
#[tokio::test]
async fn build_info_backend_type_follows_a_config_apply() {
    if !common::minio_available().await {
        return;
    }
    let server = TestServer::builder()
        .auth("BIKEY", "BISECRET")
        .build()
        .await;
    let admin = common::admin_http_client(&server.endpoint()).await;
    let backend_type = || async {
        let text = reqwest::get(format!("{}/_/metrics", server.endpoint()))
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        let lines: Vec<String> = text
            .lines()
            .filter(|l| l.starts_with("deltaglider_build_info{"))
            .map(str::to_string)
            .collect();
        assert_eq!(lines.len(), 1, "one series only: {lines:?}");
        lines[0].clone()
    };
    assert!(backend_type().await.contains("backend_type=\"filesystem\""));
    let created = admin
        .post(format!("{}/_/api/admin/backends", server.endpoint()))
        .json(&serde_json::json!({
            "name": "wizard-s3",
            "type": "s3",
            "endpoint": common::minio_endpoint_url(),
            "region": "us-east-1",
            "force_path_style": true,
            "access_key_id": common::MINIO_ACCESS_KEY,
            "secret_access_key": common::MINIO_SECRET_KEY,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(created.status().as_u16(), 201, "{:?}", created.text().await);
    assert!(
        backend_type().await.contains("backend_type=\"mixed\""),
        "{}",
        backend_type().await
    );
    let removed = admin
        .delete(format!(
            "{}/_/api/admin/backends/wizard-s3",
            server.endpoint()
        ))
        // A removed backend is a storage change: the request confirms it.
        .header("x-dgp-confirm-storage-change", "backend:wizard-s3")
        .send()
        .await
        .unwrap();
    assert_eq!(removed.status().as_u16(), 200);
    assert!(backend_type().await.contains("backend_type=\"filesystem\""));
}
