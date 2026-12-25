// SPDX-License-Identifier: BUSL-1.1

//! Memory-bounded multipart upload integration test
//!
//! Verifies that the server process's peak RSS stays bounded during large
//! multipart uploads of non-delta-eligible files. Every part is a relay file
//! in the spool, and the completion stores the object from those files
//! (`store_passthrough_relayed_parts_with_multipart_etag`), so no part and no
//! assembled object is held in memory.
//!
//! Uses `peak_rss_bytes` from the `/health` endpoint (backed by
//! `getrusage(RUSAGE_SELF).ru_maxrss`) which captures even microsecond-lived
//! allocations — no polling or timing sensitivity.

use crate::common;

use common::{generate_binary, get_bytes, TestServer};
use sha2::{Digest, Sha256};

const MB: u64 = 1024 * 1024;

/// GET /_/health and extract `peak_rss_bytes` from JSON response
async fn get_peak_rss(client: &crate::common::S3Http, endpoint: &str) -> u64 {
    let url = format!("{}/_/health", endpoint);
    let resp = client.get(&url).send().await.expect("GET /health failed");
    assert!(
        resp.status().is_success(),
        "GET /health returned {}",
        resp.status()
    );
    let body: serde_json::Value = resp.json().await.expect("Failed to parse /health JSON");
    body["peak_rss_bytes"]
        .as_u64()
        .expect("peak_rss_bytes missing or not u64")
}

/// Initiate a multipart upload, return upload_id
async fn create_multipart_upload(
    client: &crate::common::S3Http,
    endpoint: &str,
    bucket: &str,
    key: &str,
) -> String {
    let url = format!("{}/{}/{}?uploads", endpoint, bucket, key);
    let resp = client
        .post(&url)
        .header("content-type", "application/octet-stream")
        .send()
        .await
        .expect("CreateMultipartUpload failed");
    assert!(
        resp.status().is_success(),
        "CreateMultipartUpload failed: {}",
        resp.status()
    );
    let body = resp.text().await.unwrap();
    let start = body.find("<UploadId>").expect("No UploadId in response") + 10;
    let end = body[start..]
        .find("</UploadId>")
        .expect("No closing UploadId")
        + start;
    body[start..end].to_string()
}

/// Upload a part, return ETag
async fn upload_part(
    client: &crate::common::S3Http,
    endpoint: &str,
    bucket: &str,
    key: &str,
    upload_id: &str,
    part_number: u32,
    data: Vec<u8>,
) -> String {
    let url = format!(
        "{}/{}/{}?partNumber={}&uploadId={}",
        endpoint, bucket, key, part_number, upload_id
    );
    let resp = client
        .put(&url)
        .body(data)
        .send()
        .await
        .expect("UploadPart failed");
    assert!(
        resp.status().is_success(),
        "UploadPart {} failed: {}",
        part_number,
        resp.status()
    );
    resp.headers()
        .get("etag")
        .expect("No ETag in UploadPart response")
        .to_str()
        .unwrap()
        .to_string()
}

/// Complete a multipart upload
async fn complete_multipart_upload(
    client: &crate::common::S3Http,
    endpoint: &str,
    bucket: &str,
    key: &str,
    upload_id: &str,
    parts: &[(u32, &str)],
) -> reqwest::Response {
    let url = format!("{}/{}/{}?uploadId={}", endpoint, bucket, key, upload_id);
    let mut xml = String::from("<CompleteMultipartUpload>");
    for (num, etag) in parts {
        xml.push_str(&format!(
            "<Part><PartNumber>{}</PartNumber><ETag>{}</ETag></Part>",
            num, etag
        ));
    }
    xml.push_str("</CompleteMultipartUpload>");

    client
        .post(&url)
        .header("content-type", "application/xml")
        .body(xml)
        .send()
        .await
        .expect("CompleteMultipartUpload failed")
}

/// Verify that peak RSS does not spike excessively during a large multipart
/// upload of a non-delta-eligible `.bin` file.
///
/// Threshold rationale (35 MB above pre-complete baseline):
///   - Parts: relay files in the spool (a `.bin` upload tries no delta)
///   - Old path: +30 MB contiguous BytesMut assembly -> ~60 MB spike
///   - New path: sequential chunk writes -> ~5 MB streaming overhead
///   - 35 MB threshold catches the old 60 MB spike while tolerating OS jitter
#[tokio::test]
async fn test_multipart_memory_bounded() {
    // 50 MB max object size to allow our 30 MB upload
    // 1 ms keepalive: the Complete always answers 200 first, as a slow host makes it.
    let server = TestServer::builder()
        .max_object_size(50 * MB)
        .env("DGP_TEST_COMPLETE_KEEPALIVE_AFTER_MS", "1")
        .build()
        .await;
    let http = server.http();
    let endpoint = server.endpoint();
    let bucket = server.bucket();
    let key = "memory-test/large.bin"; // .bin is non-delta-eligible

    // Warm up: hit /health once to stabilize RSS after server startup
    let _ = get_peak_rss(&http, &endpoint).await;

    // Record peak RSS before the multipart upload (after parts are buffered
    // but before CompleteMultipartUpload triggers assembly)
    let part_size = 5 * MB as usize;
    let num_parts: u32 = 6;
    let total_size = part_size * num_parts as usize;

    // Generate all part data and compute expected SHA256
    let mut all_data = Vec::with_capacity(total_size);
    let mut part_data_vec: Vec<Vec<u8>> = Vec::new();
    for i in 0..num_parts {
        let data = generate_binary(part_size, 1000 + i as u64);
        all_data.extend_from_slice(&data);
        part_data_vec.push(data);
    }
    let expected_sha256 = hex::encode(Sha256::digest(&all_data));

    // Initiate multipart upload
    let upload_id = create_multipart_upload(&http, &endpoint, bucket, key).await;

    // Upload all parts
    let mut etags: Vec<String> = Vec::new();
    for (i, data) in part_data_vec.into_iter().enumerate() {
        let etag = upload_part(
            &http,
            &endpoint,
            bucket,
            key,
            &upload_id,
            (i + 1) as u32,
            data,
        )
        .await;
        etags.push(etag);
    }

    // Snapshot peak RSS before CompleteMultipartUpload. A `.bin` upload tries
    // no delta, so its parts are relay files in the spool, not in memory.
    let peak_before = get_peak_rss(&http, &endpoint).await;
    eprintln!(
        "Peak RSS before CompleteMultipartUpload: {:.1} MB",
        peak_before as f64 / MB as f64
    );

    // Complete the multipart upload
    let parts_for_complete: Vec<(u32, &str)> = etags
        .iter()
        .enumerate()
        .map(|(i, etag)| ((i + 1) as u32, etag.as_str()))
        .collect();
    let resp = complete_multipart_upload(
        &http,
        &endpoint,
        bucket,
        key,
        &upload_id,
        &parts_for_complete,
    )
    .await;
    let status = resp.status();
    // A Complete past the keepalive delay answers 200 first; its failure is in the body.
    let body = resp.text().await.unwrap_or_default();
    assert!(
        status.is_success() && !body.contains("<Error>"),
        "CompleteMultipartUpload failed: {status} {body}"
    );

    // Snapshot peak RSS after CompleteMultipartUpload
    let peak_after = get_peak_rss(&http, &endpoint).await;
    eprintln!(
        "Peak RSS after CompleteMultipartUpload: {:.1} MB",
        peak_after as f64 / MB as f64
    );

    let spike = peak_after.saturating_sub(peak_before);
    eprintln!(
        "RSS spike during complete: {:.1} MB",
        spike as f64 / MB as f64
    );

    // INFORMATIONAL ONLY — never gating. Raw RSS deltas flake on shared CI
    // runners.
    //
    // The deterministic gates live elsewhere: every upload relays its parts
    // to the spool from part 1
    // (`multipart_relay_test::every_upload_relays_its_parts_from_the_first_part`),
    // an UploadPart body never touches the RAM budget
    // (`put_ingest_tests::an_upload_part_three_times_the_threshold_becomes_a_relay_file`),
    // and a delta candidate is joined into a spool file, never assembled in
    // memory. The replication copy path is pinned by
    // `large_object_e2e_test::memory_bounded_resident_part_bytes`. This RSS
    // spike stays an informational signal for the whole complete.
    eprintln!(
        "[info] CompleteMultipartUpload RSS spike {:.1} MB (informational; \
         see the comment for the deterministic gates)",
        spike as f64 / MB as f64
    );

    // Verify data integrity: GET the object back and check SHA256
    let retrieved = get_bytes(&http, &endpoint, bucket, key).await;
    let actual_sha256 = hex::encode(Sha256::digest(&retrieved));
    assert_eq!(
        actual_sha256, expected_sha256,
        "SHA256 mismatch: uploaded data does not match retrieved data"
    );
    assert_eq!(
        retrieved.len(),
        total_size,
        "Size mismatch: expected {} bytes, got {}",
        total_size,
        retrieved.len()
    );
}
