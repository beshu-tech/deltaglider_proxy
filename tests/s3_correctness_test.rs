// SPDX-License-Identifier: BUSL-1.1

//! Regression tests for the second-wave correctness findings
//! (H2 / M1 / M2 / M3 / M4 / L1). Each finding has its own
//! `test_*` function; see the CHANGELOG for the full context.

use crate::common;

use aws_sdk_s3::primitives::ByteStream;
use common::TestServer;

// ────────────────────────────────────────────────────────────────────────
// H2 — DeleteBucket handles multipart residue deterministically
// ────────────────────────────────────────────────────────────────────────

/// Object-empty buckets should self-heal MPU residue and delete successfully.
#[tokio::test]
async fn test_delete_bucket_purges_active_multipart_uploads_when_object_empty() {
    let server = TestServer::filesystem().await;
    let client = server.s3_client().await;

    // Seed a bucket with no objects but an in-progress MPU.
    let bucket = "h2-bucket";
    client
        .create_bucket()
        .bucket(bucket)
        .send()
        .await
        .expect("create bucket");
    let create = client
        .create_multipart_upload()
        .bucket(bucket)
        .key("pending.bin")
        .send()
        .await
        .expect("initiate mpu");
    let upload_id = create.upload_id().expect("upload id").to_string();

    // Delete must self-heal MPU residue and succeed.
    client
        .delete_bucket()
        .bucket(bucket)
        .send()
        .await
        .expect("delete must purge mpu residue");

    // The upload state must be gone deterministically.
    let uploads = client.list_multipart_uploads().bucket(bucket).send().await;
    assert!(
        uploads.is_err(),
        "bucket should be deleted, list_multipart_uploads must fail"
    );

    let abort = client
        .abort_multipart_upload()
        .bucket(bucket)
        .key("pending.bin")
        .upload_id(&upload_id)
        .send()
        .await;
    assert!(
        abort.is_err(),
        "purged upload id must no longer be abortable after delete"
    );
}

#[tokio::test]
async fn test_delete_bucket_succeeds_with_internal_residue_only() {
    let server = TestServer::filesystem().await;
    let client = server.s3_client().await;
    let bucket = "h2-dirty-fs-bucket";

    client
        .create_bucket()
        .bucket(bucket)
        .send()
        .await
        .expect("create bucket");

    let bucket_dir = server.data_dir().expect("fs data dir").join(bucket);
    std::fs::create_dir_all(bucket_dir.join("tmp-residue/subdir")).expect("create residue dirs");
    std::fs::write(bucket_dir.join("tmp-residue/subdir/work.bin"), b"junk")
        .expect("write residue file");
    // An orphan reference.bin, made by the write path: a delete cut before
    // its reclaim leaves the reference alone in its folder. The engine
    // reclaims it under the deltaspace lock (the storage never deletes a
    // reference on its own).
    client
        .put_object()
        .bucket(bucket)
        .key("ghost/app.zip")
        .body(vec![7u8; 4096].into())
        .send()
        .await
        .expect("put");
    let ghost = bucket_dir.join("deltaspaces/ghost");
    assert!(ghost.join("reference.bin").exists(), "fixture: a reference");
    std::fs::remove_file(ghost.join("app.zip.delta")).expect("orphan the reference");
    // A temp file of an interrupted atomic write (a plain dot-file such as
    // `.env` is a user object and blocks the delete).
    std::fs::write(bucket_dir.join("deltaspaces/ghost/.dg-tmp.Stale0"), b"tmp")
        .expect("write temp residue");

    client
        .delete_bucket()
        .bucket(bucket)
        .send()
        .await
        .expect("delete must self-heal internal residue");
}

#[tokio::test]
async fn test_delete_bucket_error_reports_object_and_mpu_blockers() {
    let server = TestServer::builder().build().await;
    let client = server.s3_client().await;
    let bucket = "h2-blockers-bucket";

    client
        .create_bucket()
        .bucket(bucket)
        .send()
        .await
        .expect("create bucket");
    client
        .put_object()
        .bucket(bucket)
        .key("keep.bin")
        .body(ByteStream::from_static(b"x"))
        .send()
        .await
        .expect("seed object");
    let create = client
        .create_multipart_upload()
        .bucket(bucket)
        .key("pending.bin")
        .send()
        .await
        .expect("initiate mpu");
    let upload_id = create.upload_id().unwrap().to_string();

    let http = server.http();
    let raw = http
        .delete(format!("{}/{}", server.endpoint(), bucket))
        .send()
        .await
        .unwrap();
    assert_eq!(raw.status().as_u16(), 409);
    let body = raw.text().await.unwrap();
    assert!(
        body.contains("visible object remains")
            && body.contains("multipart_uploads=1")
            && body.contains("action: delete user objects first"),
        "expected actionable object+mpu blocker text, got: {}",
        body
    );

    client
        .abort_multipart_upload()
        .bucket(bucket)
        .key("pending.bin")
        .upload_id(&upload_id)
        .send()
        .await
        .expect("abort");
}

// ────────────────────────────────────────────────────────────────────────
// M1 — UploadPart and UploadPartCopy check destination bucket existence
// ────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn test_upload_part_to_deleted_bucket_returns_nosuchbucket() {
    let server = TestServer::filesystem().await;
    let client = server.s3_client().await;

    // Initiate on a real bucket, force-delete the bucket dir under the
    // proxy's feet, then UploadPart — which must 404 rather than
    // silently accepting bytes.
    let bucket = server.bucket();
    let create = client
        .create_multipart_upload()
        .bucket(bucket)
        .key("part.bin")
        .send()
        .await
        .expect("initiate");
    let upload_id = create.upload_id().unwrap().to_string();

    // Remove the bucket directory directly (simulating a racey admin).
    let data_dir = server.data_dir().expect("fs data dir");
    let _ = std::fs::remove_dir_all(data_dir.join(bucket));

    let part_body = vec![0u8; 5 * 1024 * 1024];
    let res = client
        .upload_part()
        .bucket(bucket)
        .key("part.bin")
        .upload_id(&upload_id)
        .part_number(1)
        .body(ByteStream::from(part_body))
        .send()
        .await;

    // CreateMultipartUpload found the bucket a moment ago, and the proxy
    // trusts a found bucket for 5 s (one HeadBucket per bucket, not per
    // request). A bucket deleted outside the proxy in that window can take
    // the part (it stays in memory); the completion must then fail, so no
    // object lands in a missing bucket.
    let res = match res {
        Ok(part) => {
            let parts = aws_sdk_s3::types::CompletedMultipartUpload::builder()
                .parts(
                    aws_sdk_s3::types::CompletedPart::builder()
                        .part_number(1)
                        .e_tag(part.e_tag().unwrap_or_default())
                        .build(),
                )
                .build();
            client
                .complete_multipart_upload()
                .bucket(bucket)
                .key("part.bin")
                .upload_id(&upload_id)
                .multipart_upload(parts)
                .send()
                .await
                .map(|_| ())
                .map_err(|e| format!("{e:?}"))
        }
        Err(e) => Err(format!("{e:?}")),
    };
    assert!(
        res.is_err(),
        "a part upload into a missing bucket must not land"
    );
    let err_msg = res.unwrap_err();
    // The proxy may surface the rejection two equally-valid ways, and which one
    // the client observes is a timing race on a multi-MB body: (a) it drains the
    // request and replies `404 NoSuchBucket`, or (b) it rejects and closes the
    // connection before consuming the whole body, so the client's in-flight body
    // write fails at the transport layer (`DispatchFailure` / `BrokenPipe` /
    // connection reset). Both mean "the missing bucket was NOT silently accepted"
    // — which is the property under test (guaranteed by `res.is_err()` above; a
    // silent accept would make `res` Ok). Accept either surface so this test is
    // not flaky. See nightly run 31242363756 (BrokenPipe surfaced instead of 404).
    let rejected_cleanly = err_msg.contains("NoSuchBucket") || err_msg.contains("404");
    let rejected_at_transport = err_msg.contains("DispatchFailure")
        || err_msg.contains("BrokenPipe")
        || err_msg.contains("broken pipe")
        || err_msg.contains("connection")
        || err_msg.contains("reset");
    assert!(
        rejected_cleanly || rejected_at_transport,
        "expected NoSuchBucket/404 or a transport-level rejection, got {}",
        err_msg
    );
}

// ────────────────────────────────────────────────────────────────────────
// M2 — CopyObject honours x-amz-copy-source-if-* preconditions
// ────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn test_copy_source_if_match_rejects_wrong_etag() {
    let server = TestServer::filesystem().await;
    let client = server.s3_client().await;

    // Seed source.
    client
        .put_object()
        .bucket(server.bucket())
        .key("src.bin")
        .body(ByteStream::from(b"hello world".to_vec()))
        .send()
        .await
        .unwrap();

    // Copy with an intentionally-wrong If-Match.
    let res = client
        .copy_object()
        .bucket(server.bucket())
        .key("dst.bin")
        .copy_source(format!("{}/{}", server.bucket(), "src.bin"))
        .copy_source_if_match("\"definitely-not-the-real-etag\"")
        .send()
        .await;
    assert!(res.is_err(), "CopyObject must honor If-Match");
    let msg = format!("{:?}", res.unwrap_err());
    assert!(
        msg.contains("PreconditionFailed") || msg.contains("412"),
        "expected 412, got {}",
        msg
    );
}

#[tokio::test]
async fn test_copy_source_if_none_match_star_rejects() {
    let server = TestServer::filesystem().await;
    let client = server.s3_client().await;

    client
        .put_object()
        .bucket(server.bucket())
        .key("src.bin")
        .body(ByteStream::from(b"x".to_vec()))
        .send()
        .await
        .unwrap();

    let res = client
        .copy_object()
        .bucket(server.bucket())
        .key("dst.bin")
        .copy_source(format!("{}/{}", server.bucket(), "src.bin"))
        .copy_source_if_none_match("*")
        .send()
        .await;
    assert!(
        res.is_err(),
        "CopyObject with If-None-Match: * must fail when source exists"
    );
}

// ────────────────────────────────────────────────────────────────────────
// M3 — invalid x-amz-metadata-directive is rejected, not silently COPY'd
// ────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn test_invalid_metadata_directive_rejected() {
    let server = TestServer::builder().build().await;
    let http = server.http();

    // Seed source.
    let put_url = format!("{}/{}/src.bin", server.endpoint(), server.bucket());
    http.put(&put_url)
        .body(b"payload".to_vec())
        .send()
        .await
        .unwrap();

    // Copy with an invalid directive via raw HTTP (SDK enforces enum on client side).
    let copy_url = format!("{}/{}/dst.bin", server.endpoint(), server.bucket());
    let resp = http
        .put(&copy_url)
        .header("x-amz-copy-source", format!("/{}/src.bin", server.bucket()))
        .header("x-amz-metadata-directive", "REPLAC") // typo
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status().as_u16(),
        400,
        "invalid metadata-directive must 400"
    );
    let body = resp.text().await.unwrap();
    assert!(
        body.contains("InvalidArgument") && body.contains("REPLAC"),
        "response should cite InvalidArgument + the bad value, got: {}",
        body
    );
}

// ────────────────────────────────────────────────────────────────────────
// M4 — tagging stubs return 501 NotImplemented (not fake 200 OK)
// ────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn test_object_tagging_get_returns_501() {
    let server = TestServer::builder().build().await;
    let http = server.http();

    // Seed the object first so the handler reaches the tagging branch.
    let put_url = format!("{}/{}/t.bin", server.endpoint(), server.bucket());
    http.put(&put_url).body(b"x".to_vec()).send().await.unwrap();

    let get_url = format!("{}/{}/t.bin?tagging", server.endpoint(), server.bucket());
    let resp = http.get(&get_url).send().await.unwrap();
    assert_eq!(resp.status().as_u16(), 501);
    let body = resp.text().await.unwrap();
    assert!(body.contains("NotImplemented"), "{}", body);
}

#[tokio::test]
async fn test_object_tagging_put_returns_501() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    let put_url = format!("{}/{}/u.bin", server.endpoint(), server.bucket());
    http.put(&put_url).body(b"x".to_vec()).send().await.unwrap();

    let tag_url = format!("{}/{}/u.bin?tagging", server.endpoint(), server.bucket());
    let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<Tagging><TagSet><Tag><Key>k</Key><Value>v</Value></Tag></TagSet></Tagging>"#;
    let resp = http.put(&tag_url).body(body).send().await.unwrap();
    assert_eq!(resp.status().as_u16(), 501);
}

#[tokio::test]
async fn test_bucket_tagging_returns_501() {
    let server = TestServer::builder().build().await;
    let http = server.http();

    let url = format!("{}/{}?tagging", server.endpoint(), server.bucket());
    let resp = http.get(&url).send().await.unwrap();
    assert_eq!(resp.status().as_u16(), 501);
}

// ────────────────────────────────────────────────────────────────────────
// L1 — ListParts and ListMultipartUploads honour pagination params
// ────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn test_list_parts_honours_max_parts_and_marker() {
    let server = TestServer::filesystem().await;
    let client = server.s3_client().await;

    // Initiate multipart + upload 4 parts.
    let bucket = server.bucket();
    let create = client
        .create_multipart_upload()
        .bucket(bucket)
        .key("multi.bin")
        .send()
        .await
        .unwrap();
    let upload_id = create.upload_id().unwrap().to_string();

    // Each part must be >= 5 MiB except the last (S3 multipart rules).
    for n in 1..=4u32 {
        let body = vec![n as u8; 5 * 1024 * 1024];
        client
            .upload_part()
            .bucket(bucket)
            .key("multi.bin")
            .upload_id(&upload_id)
            .part_number(n as i32)
            .body(ByteStream::from(body))
            .send()
            .await
            .unwrap();
    }

    // Request a page of 2.
    let page1 = client
        .list_parts()
        .bucket(bucket)
        .key("multi.bin")
        .upload_id(&upload_id)
        .max_parts(2)
        .send()
        .await
        .unwrap();
    assert!(page1.is_truncated().unwrap_or(false), "page 1 truncated");
    assert_eq!(page1.parts().len(), 2);
    assert_eq!(page1.max_parts(), Some(2));
    let next = page1
        .next_part_number_marker()
        .expect("next marker")
        .to_string();
    assert_eq!(next.parse::<u32>().unwrap(), 2);

    // Request page 2 with that marker.
    let page2 = client
        .list_parts()
        .bucket(bucket)
        .key("multi.bin")
        .upload_id(&upload_id)
        .max_parts(2)
        .part_number_marker(&next)
        .send()
        .await
        .unwrap();
    assert!(!page2.is_truncated().unwrap_or(true), "page 2 complete");
    assert_eq!(page2.parts().len(), 2);
    let nums: Vec<i32> = page2
        .parts()
        .iter()
        .filter_map(|p| p.part_number())
        .collect();
    assert_eq!(nums, vec![3, 4]);

    // Cleanup
    client
        .abort_multipart_upload()
        .bucket(bucket)
        .key("multi.bin")
        .upload_id(&upload_id)
        .send()
        .await
        .ok();
}

// ────────────────────────────────────────────────────────────────────────
// M2 — PUT Object honours conditional headers
// ────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn test_put_if_none_match_star_idempotent_create() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    let url = format!("{}/{}/idempotent.txt", server.endpoint(), server.bucket());

    // First PUT with If-None-Match: * succeeds (object doesn't exist).
    let resp = http
        .put(&url)
        .header("If-None-Match", "*")
        .body(b"first".to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);

    // Second PUT with If-None-Match: * → 412 (object now exists).
    let resp = http
        .put(&url)
        .header("If-None-Match", "*")
        .body(b"second".to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status().as_u16(),
        412,
        "M2: idempotent-create must reject second PUT"
    );

    // Sanity: original content unchanged.
    let body = http.get(&url).send().await.unwrap().bytes().await.unwrap();
    assert_eq!(&body[..], b"first");
}

#[tokio::test]
async fn test_put_if_match_compare_and_swap() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    let url = format!("{}/{}/cas.txt", server.endpoint(), server.bucket());

    // Seed.
    http.put(&url).body(b"v1".to_vec()).send().await.unwrap();
    let etag_v1 = http
        .head(&url)
        .send()
        .await
        .unwrap()
        .headers()
        .get("etag")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();

    // Wrong If-Match → 412.
    let resp = http
        .put(&url)
        .header("If-Match", "\"definitely-not-the-etag\"")
        .body(b"hijack".to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 412);

    // Correct If-Match → 200.
    let resp = http
        .put(&url)
        .header("If-Match", &etag_v1)
        .body(b"v2".to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);

    // Verify v2 landed.
    let body = http.get(&url).send().await.unwrap().bytes().await.unwrap();
    assert_eq!(&body[..], b"v2");
}

// ────────────────────────────────────────────────────────────────────────
// M3 — bucket subresources check bucket existence
// ────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn test_get_bucket_location_on_missing_bucket_returns_404() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    let resp = http
        .get(format!("{}/ghost-bucket?location", server.endpoint()))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 404);
    let body = resp.text().await.unwrap();
    assert!(body.contains("NoSuchBucket"), "got: {}", body);
}

#[tokio::test]
async fn test_get_bucket_versioning_on_missing_bucket_returns_404() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    let resp = http
        .get(format!("{}/ghost-bucket?versioning", server.endpoint()))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 404);
}

#[tokio::test]
async fn test_list_multipart_uploads_on_missing_bucket_returns_404() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    let resp = http
        .get(format!("{}/ghost-bucket?uploads", server.endpoint()))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 404);
}

// ────────────────────────────────────────────────────────────────────────
// M4 — tagging precedence: 404 wins over 501 when target is missing
// ────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn test_tagging_on_missing_object_returns_404_not_501() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    let url = format!(
        "{}/{}/does-not-exist?tagging",
        server.endpoint(),
        server.bucket()
    );
    let resp = http.get(&url).send().await.unwrap();
    assert_eq!(
        resp.status().as_u16(),
        404,
        "M4: missing-object should win over 501 NotImplemented"
    );
}

#[tokio::test]
async fn test_tagging_on_missing_bucket_returns_404_not_501() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    let resp = http
        .get(format!("{}/ghost-bucket?tagging", server.endpoint()))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status().as_u16(),
        404,
        "M4: missing-bucket should win over 501 NotImplemented"
    );
}

// ────────────────────────────────────────────────────────────────────────
// L1 — zero-byte managed objects emit Content-Length: 0
// ────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn test_zero_byte_managed_object_emits_content_length_zero() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    let url = format!("{}/{}/empty.bin", server.endpoint(), server.bucket());

    // PUT a zero-byte object.
    let resp = http
        .put(&url)
        .header("content-length", "0")
        .body(b"".to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);

    // HEAD must report Content-Length: 0.
    let resp = http.head(&url).send().await.unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let cl = resp
        .headers()
        .get("content-length")
        .map(|v| v.to_str().unwrap().to_string());
    assert_eq!(
        cl,
        Some("0".to_string()),
        "L1: HEAD on a known zero-byte object must return Content-Length: 0"
    );

    // GET must ALSO report Content-Length: 0 (strengthened: pre-fix
    // the size_is_known discriminator was set by md5/file_size
    // independently — only HEAD was tested originally).
    let resp = http.get(&url).send().await.unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let cl = resp
        .headers()
        .get("content-length")
        .map(|v| v.to_str().unwrap().to_string());
    assert_eq!(
        cl,
        Some("0".to_string()),
        "L1: GET on a known zero-byte object must return Content-Length: 0"
    );
    let body = resp.bytes().await.unwrap();
    assert!(body.is_empty(), "GET body should be empty, got {:?}", body);
}

// ────────────────────────────────────────────────────────────────────────
// M4 — ACL/versioning PUT stubs return 501 instead of fake 200
// ────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn test_put_bucket_acl_returns_501_not_fake_200() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    let resp = http
        .put(format!("{}/{}?acl", server.endpoint(), server.bucket()))
        .body("<AccessControlPolicy/>")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 501);
    assert!(resp.text().await.unwrap().contains("NotImplemented"));
}

#[tokio::test]
async fn test_put_bucket_acl_on_missing_bucket_404_wins() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    let resp = http
        .put(format!("{}/no-such-bucket?acl", server.endpoint()))
        .body("<AccessControlPolicy/>")
        .send()
        .await
        .unwrap();
    // 404 NoSuchBucket wins over 501.
    assert_eq!(resp.status().as_u16(), 404);
}

#[tokio::test]
async fn test_put_bucket_versioning_returns_501() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    let resp = http
        .put(format!(
            "{}/{}?versioning",
            server.endpoint(),
            server.bucket()
        ))
        .body("<VersioningConfiguration><Status>Enabled</Status></VersioningConfiguration>")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 501);
}

#[tokio::test]
async fn test_put_object_acl_returns_501() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    // Seed the object so we exercise the 501 path, not 404.
    http.put(format!("{}/{}/o.bin", server.endpoint(), server.bucket()))
        .body(b"x".to_vec())
        .send()
        .await
        .unwrap();

    let resp = http
        .put(format!(
            "{}/{}/o.bin?acl",
            server.endpoint(),
            server.bucket()
        ))
        .body("<AccessControlPolicy/>")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 501);
}

#[tokio::test]
async fn test_put_object_acl_on_missing_object_404_wins() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    let resp = http
        .put(format!(
            "{}/{}/missing.bin?acl",
            server.endpoint(),
            server.bucket()
        ))
        .body("<AccessControlPolicy/>")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 404);
}

// ────────────────────────────────────────────────────────────────────────
// L1 — tagging PUT/DELETE precedence (404 wins over 501 for missing target)
// ────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn test_put_tagging_on_missing_object_returns_404() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    let resp = http
        .put(format!(
            "{}/{}/missing.bin?tagging",
            server.endpoint(),
            server.bucket()
        ))
        .body(
            r#"<?xml version="1.0"?><Tagging><TagSet><Tag><Key>k</Key><Value>v</Value></Tag></TagSet></Tagging>"#,
        )
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 404);
}

#[tokio::test]
async fn test_put_tagging_on_missing_bucket_returns_404() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    let resp = http
        .put(format!("{}/ghost-bucket?tagging", server.endpoint()))
        .body("<Tagging><TagSet/></Tagging>")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 404);
}

#[tokio::test]
async fn test_delete_tagging_on_missing_object_returns_404() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    let resp = http
        .delete(format!(
            "{}/{}/missing.bin?tagging",
            server.endpoint(),
            server.bucket()
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 404);
}

#[tokio::test]
async fn test_delete_tagging_on_existing_object_returns_501() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    http.put(format!(
        "{}/{}/seed.bin",
        server.endpoint(),
        server.bucket()
    ))
    .body(b"x".to_vec())
    .send()
    .await
    .unwrap();

    let resp = http
        .delete(format!(
            "{}/{}/seed.bin?tagging",
            server.endpoint(),
            server.bucket()
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 501);
}

// ────────────────────────────────────────────────────────────────────────
// L2 — copy-source conditional precedence
// ────────────────────────────────────────────────────────────────────────

/// AWS rule: if-match passing exempts if-unmodified-since from
/// evaluation. Pre-fix our linear evaluator would have rejected this
/// request when if-unmodified-since said "no" even though if-match
/// said "yes".
#[tokio::test]
async fn test_copy_source_if_match_pass_overrides_if_unmodified_since() {
    let server = TestServer::filesystem().await;
    let client = server.s3_client().await;

    client
        .put_object()
        .bucket(server.bucket())
        .key("src.bin")
        .body(ByteStream::from(b"hello".to_vec()))
        .send()
        .await
        .unwrap();
    let head = client
        .head_object()
        .bucket(server.bucket())
        .key("src.bin")
        .send()
        .await
        .unwrap();
    let etag = head.e_tag().unwrap().to_string();

    // Use a date in the past so if-unmodified-since alone would fail.
    let past = "Mon, 01 Jan 1990 00:00:00 GMT";

    // if-match passes (correct ETag) → AWS short-circuit ignores
    // the if-unmodified-since failure → copy succeeds.
    let res = client
        .copy_object()
        .bucket(server.bucket())
        .key("dst.bin")
        .copy_source(format!("{}/{}", server.bucket(), "src.bin"))
        .copy_source_if_match(etag)
        .copy_source_if_unmodified_since(
            aws_smithy_types::DateTime::from_str(
                past,
                aws_smithy_types::date_time::Format::HttpDate,
            )
            .unwrap(),
        )
        .send()
        .await;
    assert!(
        res.is_ok(),
        "L2: if-match passing must override if-unmodified-since failing, got {:?}",
        res.err()
    );
}

#[tokio::test]
async fn test_list_multipart_uploads_honours_max_uploads_and_markers() {
    let server = TestServer::filesystem().await;
    let client = server.s3_client().await;

    let bucket = server.bucket();
    // Initiate 3 uploads on different keys so the tuple-cursor pagination has work to do.
    let mut ids = Vec::new();
    for name in ["a.bin", "b.bin", "c.bin"] {
        let c = client
            .create_multipart_upload()
            .bucket(bucket)
            .key(name)
            .send()
            .await
            .unwrap();
        ids.push((name, c.upload_id().unwrap().to_string()));
    }

    // First page: 2 uploads.
    let page1 = client
        .list_multipart_uploads()
        .bucket(bucket)
        .max_uploads(2)
        .send()
        .await
        .unwrap();
    assert!(page1.is_truncated().unwrap_or(false));
    assert_eq!(page1.uploads().len(), 2);
    let next_key = page1.next_key_marker().unwrap_or_default().to_string();
    let next_id = page1
        .next_upload_id_marker()
        .unwrap_or_default()
        .to_string();
    assert!(!next_key.is_empty(), "next key marker should be populated");

    // Second page with marker.
    let page2 = client
        .list_multipart_uploads()
        .bucket(bucket)
        .max_uploads(2)
        .key_marker(&next_key)
        .upload_id_marker(&next_id)
        .send()
        .await
        .unwrap();
    assert!(!page2.is_truncated().unwrap_or(true));
    assert_eq!(page2.uploads().len(), 1, "third upload should land alone");

    // Cleanup
    for (name, id) in ids {
        client
            .abort_multipart_upload()
            .bucket(bucket)
            .key(name)
            .upload_id(&id)
            .send()
            .await
            .ok();
    }
}

/// X2: a CopyObject above the spool threshold streams its source through
/// a spool file instead of reading it into memory. The answer is the same
/// as the buffered copy's: the bytes, the metadata directive, the ETag.
#[tokio::test]
async fn test_copy_object_above_the_spool_threshold() {
    let server = TestServer::builder()
        .env("DGP_SPOOL_THRESHOLD_BYTES", "65536")
        .build()
        .await;
    let client = server.s3_client().await;
    let bucket = server.bucket();
    let body: Vec<u8> = (0..300 * 1024u32).map(|i| (i * 31 % 251) as u8).collect();
    for key in ["big/blob.bin", "big/app.zip"] {
        client
            .put_object()
            .bucket(bucket)
            .key(key)
            .content_type("application/x-test")
            .metadata("owner", "dana")
            .body(ByteStream::from(body.clone()))
            .send()
            .await
            .unwrap();
        for (dest, directive) in [("copy", "COPY"), ("replace", "REPLACE")] {
            let dest_key = format!("{dest}/{}", key.rsplit('/').next().unwrap());
            let mut req = client
                .copy_object()
                .bucket(bucket)
                .key(&dest_key)
                .copy_source(format!("{bucket}/{key}"))
                .metadata_directive(directive.into());
            if directive == "REPLACE" {
                req = req
                    .content_type("text/plain")
                    .metadata("owner", "ci-uploader");
            }
            let out = req
                .send()
                .await
                .unwrap_or_else(|e| panic!("{key} {directive}: {e:?}"));
            let got = client
                .get_object()
                .bucket(bucket)
                .key(&dest_key)
                .send()
                .await
                .unwrap();
            assert_eq!(
                out.copy_object_result().and_then(|r| r.e_tag()),
                got.e_tag(),
                "{key} {directive}"
            );
            let (want_type, want_owner) = if directive == "COPY" {
                ("application/x-test", "dana")
            } else {
                ("text/plain", "ci-uploader")
            };
            assert_eq!(got.content_type(), Some(want_type), "{key} {directive}");
            assert_eq!(
                got.metadata()
                    .and_then(|m| m.get("owner"))
                    .map(String::as_str),
                Some(want_owner),
                "{key} {directive}"
            );
            let bytes = got.body.collect().await.unwrap().into_bytes();
            assert_eq!(bytes.as_ref(), body.as_slice(), "{key} {directive}");
        }
    }
}

// ────────────────────────────────────────────────────────────────────────
// A1 (#171) — CopyObject judges the destination's If-Match / If-None-Match
// ────────────────────────────────────────────────────────────────────────

/// S3 answers a CopyObject whose `If-None-Match: *` meets an existing
/// destination with 412, and `If-Match` with another ETag with 412; the
/// destination stays as it was. s3s 0.14 drops these two headers, so the
/// adapter reads them itself. Both write paths: a passthrough key (the
/// backend copies) and a delta-eligible key (the store).
#[tokio::test]
async fn test_copy_object_judges_the_destination_conditionals() {
    let server = TestServer::filesystem().await;
    let client = server.s3_client().await;
    let bucket = server.bucket();
    let put = |key: &'static str, body: &'static [u8]| {
        let client = client.clone();
        let bucket = bucket.to_string();
        async move {
            client
                .put_object()
                .bucket(bucket)
                .key(key)
                .body(ByteStream::from_static(body))
                .send()
                .await
                .unwrap()
                .e_tag()
                .unwrap()
                .to_string()
        }
    };
    let read = |key: &'static str| {
        let client = client.clone();
        let bucket = bucket.to_string();
        async move {
            client
                .get_object()
                .bucket(bucket)
                .key(key)
                .send()
                .await
                .unwrap()
                .body
                .collect()
                .await
                .unwrap()
                .into_bytes()
        }
    };
    put("src.bin", b"NEW-SOURCE").await;
    for dest in ["dst.bin", "dst.zip"] {
        let dest_etag = put(dest, b"EXISTING-DEST").await;
        let copy = |if_match: Option<&str>, if_none_match: Option<&str>| {
            let mut req = client
                .copy_object()
                .bucket(bucket)
                .key(dest)
                .copy_source(format!("{bucket}/src.bin"));
            if let Some(v) = if_match {
                req = req.if_match(v);
            }
            if let Some(v) = if_none_match {
                req = req.if_none_match(v);
            }
            async move { req.send().await }
        };
        let code = |r: Result<_, aws_sdk_s3::error::SdkError<_>>| match r {
            Ok(_) => "ok".to_string(),
            Err(e) => e
                .raw_response()
                .map(|r| r.status().as_u16().to_string())
                .unwrap_or_else(|| format!("{e:?}")),
        };
        assert_eq!(code(copy(None, Some("*")).await), "412", "{dest}: *");
        assert_eq!(
            code(copy(Some("\"00000000000000000000000000000000\""), None).await),
            "412",
            "{dest}: wrong ETag"
        );
        assert_eq!(
            &read(if dest == "dst.bin" {
                "dst.bin"
            } else {
                "dst.zip"
            })
            .await[..],
            b"EXISTING-DEST",
            "{dest}: refused copies change nothing"
        );
        // The right ETag, then the copy goes through.
        assert_eq!(code(copy(Some(&dest_etag), None).await), "ok", "{dest}");
        assert_eq!(
            &read(if dest == "dst.bin" {
                "dst.bin"
            } else {
                "dst.zip"
            })
            .await[..],
            b"NEW-SOURCE"
        );
    }
    // A missing destination: `If-None-Match: *` creates it, `If-Match` is 404.
    let r = client
        .copy_object()
        .bucket(bucket)
        .key("fresh.bin")
        .copy_source(format!("{bucket}/src.bin"))
        .if_none_match("*")
        .send()
        .await;
    assert!(r.is_ok(), "{r:?}");
    let r = client
        .copy_object()
        .bucket(bucket)
        .key("never.bin")
        .copy_source(format!("{bucket}/src.bin"))
        .if_match("\"00000000000000000000000000000000\"")
        .send()
        .await;
    assert_eq!(
        r.unwrap_err().raw_response().map(|r| r.status().as_u16()),
        Some(404)
    );
}

/// A1 (#171), every write path of a CopyObject: the passthrough server copy
/// (`.jpg` to `.jpg`: the backend copies the stored file), the delta fast
/// path (a stored delta to a `.zip` key: the `.delta` ships), a metadata
/// REPLACE self-copy, and the copy through the store (`.bin`, in the test
/// above). On each: `If-None-Match: *` on an existing destination, a wrong
/// ETag and a weak ETag give `412` and change nothing; the right ETag goes
/// through; `If-Match` on a missing destination gives `404`; `*` on a missing
/// one creates it.
#[tokio::test]
async fn test_copy_object_destination_conditionals_on_every_write_path() {
    use aws_sdk_s3::types::MetadataDirective;
    let server = TestServer::filesystem().await;
    let client = server.s3_client().await;
    let bucket = server.bucket().to_string();
    // Poorly compressible bytes, and a second version that differs a little,
    // so that the second PUT is stored as a delta.
    let mut x: u32 = 0x9E37_79B9;
    let base: Vec<u8> = (0..256 * 1024)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x >> 8) as u8
        })
        .collect();
    let mut v2 = base.clone();
    v2[1000..1100].fill(7);
    let put = |key: &str, body: Vec<u8>| {
        let (client, bucket, key) = (client.clone(), bucket.clone(), key.to_string());
        async move {
            client
                .put_object()
                .bucket(bucket)
                .key(key)
                .body(ByteStream::from(body))
                .send()
                .await
                .unwrap()
                .e_tag()
                .unwrap()
                .to_string()
        }
    };
    let etag_of = |key: &str| {
        let (client, bucket, key) = (client.clone(), bucket.clone(), key.to_string());
        async move {
            client
                .head_object()
                .bucket(bucket)
                .key(key)
                .send()
                .await
                .unwrap()
                .e_tag()
                .unwrap()
                .to_string()
        }
    };
    let status = |r: Result<_, aws_sdk_s3::error::SdkError<_>>| match r {
        Ok(_) => 200u16,
        Err(e) => e.raw_response().map(|r| r.status().as_u16()).unwrap_or(0),
    };
    let copy = |src: &str,
                dst: &str,
                replace: bool,
                if_match: Option<String>,
                none_match: Option<&str>| {
        let mut req = client
            .copy_object()
            .bucket(&bucket)
            .key(dst)
            .copy_source(format!("{bucket}/{src}"));
        if replace {
            req = req
                .metadata_directive(MetadataDirective::Replace)
                .metadata("note", "replaced");
        }
        if let Some(v) = if_match {
            req = req.if_match(v);
        }
        if let Some(v) = none_match {
            req = req.if_none_match(v);
        }
        async move { status(req.send().await) }
    };

    put("src.jpg", b"JPEG-SOURCE".to_vec()).await;
    put("v1.zip", base.clone()).await;
    put("v2.zip", v2).await;
    put("self.jpg", b"SELF".to_vec()).await;
    // (name, source, existing destination, REPLACE self-copy)
    let cases = [
        ("passthrough server copy", "src.jpg", "dst.jpg", false),
        ("delta fast path", "v2.zip", "dst.zip", false),
        ("metadata REPLACE self-copy", "self.jpg", "self.jpg", true),
    ];
    for (name, src, dst, replace) in cases {
        if src != dst {
            put(dst, b"EXISTING-DEST".to_vec()).await;
        }
        let before = etag_of(dst).await;
        assert_eq!(
            copy(src, dst, replace, None, Some("*")).await,
            412,
            "{name}: *"
        );
        assert_eq!(
            copy(
                src,
                dst,
                replace,
                Some("\"00000000000000000000000000000000\"".into()),
                None
            )
            .await,
            412,
            "{name}: wrong ETag"
        );
        let weak = format!("W/{before}");
        assert_eq!(
            copy(src, dst, replace, Some(weak), None).await,
            412,
            "{name}: weak ETag"
        );
        assert_eq!(
            etag_of(dst).await,
            before,
            "{name}: refused copies change nothing"
        );
        assert_eq!(
            copy(src, dst, replace, Some(before.clone()), None).await,
            200,
            "{name}: right ETag"
        );
        // A missing destination: `*` creates it, `If-Match` is 404.
        if src != dst {
            let fresh = format!("fresh-{dst}");
            assert_eq!(
                copy(src, &fresh, false, None, Some("*")).await,
                200,
                "{name}: create"
            );
            let never = format!("never-{dst}");
            assert_eq!(
                copy(
                    src,
                    &never,
                    false,
                    Some("\"00000000000000000000000000000000\"".into()),
                    None
                )
                .await,
                404,
                "{name}: If-Match on a missing destination"
            );
        }
    }
}

/// L2 (#171) on MinIO: a delimiter other than `/` over keys that start with a
/// dot or have a `/.x` segment. MinIO refuses a LIST whose prefix is `.` or
/// `a/.` (`XMinioInvalidResourceName`), so a check of such a prefix must never
/// fail the client's LIST (it answered `500`). The prefixes are shown.
#[tokio::test]
async fn test_a_delimiter_list_over_dot_keys_does_not_fail_on_minio() {
    skip_unless_minio!();
    let bucket = common::unique_bucket("dotlist");
    let server = TestServer::builder()
        .bucket(&bucket)
        .s3_endpoint(&common::minio_endpoint_url())
        .build()
        .await;
    let client = server.s3_client().await;
    for key in [".env", ".well-known/x", "a/.hidden", "top.txt", "a/x"] {
        client
            .put_object()
            .bucket(&bucket)
            .key(key)
            .body(ByteStream::from_static(b"x"))
            .send()
            .await
            .unwrap();
    }
    for (prefix, delimiter, want) in [
        ("", ".", vec![".", "a/.", "a/x", "top."]),
        ("a/", ".", vec!["a/.", "a/x"]),
        (
            "",
            "/.",
            vec![".env", ".well-known/x", "a/.", "a/x", "top.txt"],
        ),
    ] {
        let mut got: Vec<String> = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let page = client
                .list_objects_v2()
                .bucket(&bucket)
                .prefix(prefix)
                .delimiter(delimiter)
                .set_continuation_token(token.clone())
                .send()
                .await
                .unwrap_or_else(|e| panic!("{prefix:?} {delimiter:?}: {e:?}"));
            got.extend(
                page.contents()
                    .iter()
                    .filter_map(|o| o.key())
                    .map(String::from),
            );
            got.extend(
                page.common_prefixes()
                    .iter()
                    .filter_map(|p| p.prefix())
                    .map(String::from),
            );
            if page.is_truncated().unwrap_or(false) {
                token = page.next_continuation_token().map(String::from);
            } else {
                break;
            }
        }
        got.sort();
        let mut want: Vec<String> = want.into_iter().map(String::from).collect();
        want.sort();
        assert_eq!(got, want, "{prefix:?} {delimiter:?}");
    }
}
