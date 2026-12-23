// SPDX-License-Identifier: BUSL-1.1

//! Integration tests for the one-off bucket re-encryption maintenance job
//! (`src/maintenance/`): durable job rows, the per-bucket WRITE gate
//! (503 SlowDown on writes, reads stay up), idempotent skip, deltaspace
//! reference re-encryption, and the decrypt-on-disable marker-stripping
//! regression.
//!
//! Filesystem backend only — no MinIO needed.

use crate::common;

use common::{
    admin_http_client, generate_binary, get_bytes, mutate_binary, put_object, TestServer,
};

const KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const KEY_ID: &str = "maint-test-key-1";
const PLAINTEXT_MARKER: &[u8] = b"MAINT_PLAINTEXT_MARKER_0123456789";

// ── Admin API helpers ──────────────────────────────────────────────────────

async fn put_storage_encryption(
    admin: &reqwest::Client,
    endpoint: &str,
    body: serde_json::Value,
) -> serde_json::Value {
    let (status, text) = send_storage_encryption(admin, endpoint, body, None).await;
    assert!(
        status.is_success(),
        "storage section PUT failed: {status} {text}"
    );
    serde_json::from_str(&text).unwrap_or_default()
}

/// The storage section PUT; `remove` confirms the removal of that key id.
async fn send_storage_encryption(
    admin: &reqwest::Client,
    endpoint: &str,
    body: serde_json::Value,
    remove: Option<&str>,
) -> (reqwest::StatusCode, String) {
    let mut req = admin
        .put(format!("{endpoint}/_/api/admin/config/section/storage"))
        // A disable is a downgrade: confirmed (issue #116 P3). The header
        // changes nothing for a change that is not one.
        .header("X-DGP-Confirm-Encryption-Downgrade", "backend:default");
    if let Some(id) = remove {
        req = req.header("X-DGP-Confirm-Key-Removal", id);
    }
    let resp = req
        .json(&common::default_encryption_patch(admin, endpoint, body).await)
        .send()
        .await
        .expect("section PUT failed");
    let status = resp.status();
    (status, resp.text().await.unwrap_or_default())
}

/// Turn on proxy AES for the default backend (issue #120). A bucket with
/// plaintext objects starts its conversion: the apply opens the bucket's
/// conversion window (clients read the history) and queues the re-encrypt
/// job. Returns those jobs in the shape of [`start_reencrypt`]
/// (`started[].bucket`, `started[].job_id`); none for empty buckets.
async fn enable_encryption(admin: &reqwest::Client, endpoint: &str) -> serde_json::Value {
    let v = put_storage_encryption(
        admin,
        endpoint,
        serde_json::json!({ "mode": "aes256-gcm-proxy", "key": KEY, "key_id": KEY_ID }),
    )
    .await;
    serde_json::json!({ "started": v["conversions"].as_array().cloned().unwrap_or_default() })
}

async fn start_reencrypt(
    admin: &reqwest::Client,
    endpoint: &str,
    bucket: &str,
) -> serde_json::Value {
    let resp = admin
        .post(format!("{endpoint}/_/api/admin/jobs"))
        .json(&serde_json::json!({ "kind": "reencrypt", "params": serde_json::json!({ "buckets": [bucket] }) }))
        .send()
        .await
        .expect("reencrypt POST failed");
    assert!(
        resp.status().is_success(),
        "reencrypt POST failed: {}",
        resp.status()
    );
    resp.json().await.expect("reencrypt response not JSON")
}

/// Poll the session-light bucket endpoint until no job is active.
async fn wait_job_done(admin: &reqwest::Client, endpoint: &str, bucket: &str) {
    wait_job_done_within(admin, endpoint, bucket, 600).await;
}

/// Like [`wait_job_done`] but with an explicit poll budget (×100ms). The
/// crash-resume path needs a longer budget: the killed job's lease must LAPSE
/// (LEASE_TTL_SECS = 60s) before the boot reconcile requeues it — the HA safety
/// that a live peer's job is never resurrected — so the resume can't even start
/// for ~60s after the crash.
async fn wait_job_done_within(
    admin: &reqwest::Client,
    endpoint: &str,
    bucket: &str,
    max_polls: usize,
) {
    for _ in 0..max_polls {
        let v: serde_json::Value = admin
            .get(format!("{endpoint}/_/api/admin/jobs/bucket/{bucket}"))
            .send()
            .await
            .expect("status GET failed")
            .json()
            .await
            .expect("status not JSON");
        if v["active"].is_null() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!(
        "maintenance job on '{bucket}' did not finish within {}s",
        max_polls / 10
    );
}

/// `DGP_TEST_MAINTENANCE_OBJECT_STALL_MS` for a gate test: each object of
/// the job waits this long, so a 40-object job runs for about 3 s (4
/// objects at a time) and is still running when the gated request goes out.
const GATE_TEST_STALL: (&str, &str) = ("DGP_TEST_MAINTENANCE_OBJECT_STALL_MS", "300");

/// A gate test keeps the write gate (`DGP_TEST_KEEP_WRITE_GATE`): on the
/// filesystem every rewrite is conditional and the job runs without it.
/// Encryption runs only on backends with atomic writes (N2), so the gate
/// is kept in production only by a decrypt job on a backend without them;
/// the seam lets these tests use the same gate mechanics with an encrypt
/// job (`tests/conditional_rewrite_test.rs` covers both sides).
const GATE_KEPT: (&str, &str) = ("DGP_TEST_KEEP_WRITE_GATE", "true");

/// Fail unless a maintenance job holds `bucket` busy now. A gate test calls
/// it right before its gated request: a job that already ended would make
/// the request pass the gate, and the test would prove nothing.
async fn assert_bucket_busy(admin: &reqwest::Client, endpoint: &str, bucket: &str) {
    let v: serde_json::Value = admin
        .get(format!("{endpoint}/_/api/admin/jobs/bucket/{bucket}"))
        .send()
        .await
        .expect("status GET failed")
        .json()
        .await
        .expect("status not JSON");
    assert!(
        !v["active"].is_null(),
        "the job on '{bucket}' must still run when the gated request goes out: {v}"
    );
}

/// Newest job row from the admin list.
async fn newest_job(admin: &reqwest::Client, endpoint: &str) -> serde_json::Value {
    let v: serde_json::Value = admin
        .get(format!("{endpoint}/_/api/admin/jobs"))
        .send()
        .await
        .expect("jobs GET failed")
        .json()
        .await
        .expect("jobs not JSON");
    v["jobs"][0].clone()
}

async fn outbox_total(admin: &reqwest::Client, endpoint: &str) -> i64 {
    let v: serde_json::Value = admin
        .get(format!("{endpoint}/_/api/admin/event-outbox?limit=1"))
        .send()
        .await
        .expect("outbox GET failed")
        .json()
        .await
        .expect("outbox not JSON");
    v["total"].as_i64().unwrap_or(0)
}

/// Seed: `n` plaintext text objects (each embedding the marker) + a
/// similar .zip pair under `rel/` so the bucket grows a deltaspace with
/// a reference.bin.
async fn seed_bucket(
    http: &crate::common::S3Http,
    endpoint: &str,
    bucket: &str,
    n: usize,
) -> Vec<u8> {
    for i in 0..n {
        let body = [PLAINTEXT_MARKER, format!(" object {i}").as_bytes()].concat();
        put_object(
            http,
            endpoint,
            bucket,
            &format!("plain-{i:02}.json"),
            body,
            "application/json",
        )
        .await;
    }
    let base = generate_binary(100_000, 42);
    // mutate_binary is rng-based, NOT deterministic — return the exact
    // bytes so the post-job roundtrip can compare against them.
    let variant = mutate_binary(&base, 0.01);
    put_object(
        http,
        endpoint,
        bucket,
        "rel/base.zip",
        base,
        "application/zip",
    )
    .await;
    put_object(
        http,
        endpoint,
        bucket,
        "rel/v1.zip",
        variant.clone(),
        "application/zip",
    )
    .await;
    variant
}

fn assert_file_lacks_marker(path: &std::path::Path) {
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("read {path:?}: {e}"));
    assert!(
        !bytes
            .windows(PLAINTEXT_MARKER.len())
            .any(|w| w == PLAINTEXT_MARKER),
        "{path:?} still contains plaintext marker — not encrypted at rest"
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// Full enable → re-encrypt cycle
// ═══════════════════════════════════════════════════════════════════════════

/// S23: the maintenance gate runs after SigV4, so an unauthenticated
/// caller cannot learn that a bucket is busy. Before, the gate ran first
/// and answered an unsigned PUT with a 503 naming the background job.
#[tokio::test]
async fn test_gate_state_hidden_from_unauthenticated_writers() {
    let bucket = "maintauth";
    let server = TestServer::builder()
        .bucket(bucket)
        .auth("gatekey", "gatesecret")
        .env(GATE_TEST_STALL.0, GATE_TEST_STALL.1)
        .env(GATE_KEPT.0, GATE_KEPT.1)
        .build()
        .await;
    let endpoint = server.endpoint();
    let s3 = server.s3_client().await;
    for i in 0..40 {
        s3.put_object()
            .bucket(bucket)
            .key(format!("rel/f{i:02}.json"))
            .body(aws_sdk_s3::primitives::ByteStream::from(
                PLAINTEXT_MARKER.to_vec(),
            ))
            .send()
            .await
            .expect("seed PUT");
    }
    let admin = admin_http_client(&endpoint).await;
    let res = enable_encryption(&admin, &endpoint).await;
    assert_eq!(
        res["started"][0]["bucket"], bucket,
        "job should start: {res}"
    );

    assert_bucket_busy(&admin, &endpoint, bucket).await;
    let resp = reqwest::Client::new()
        .put(format!("{endpoint}/{bucket}/gate-probe.txt"))
        .body("anonymous")
        .send()
        .await
        .expect("unsigned PUT failed to send");
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    assert_eq!(status, 403, "unsigned write must fail auth first: {body}");
    assert!(
        !body.contains("background job"),
        "gate state leaked: {body}"
    );

    wait_job_done(&admin, &endpoint, bucket).await;
}

#[tokio::test]
async fn test_reencrypt_full_cycle() {
    crate::common::expect_server_errors("a maintenance write gate answers 503 (asserted)");
    let bucket = "maintbkt";
    // The outbox has a reader, so it records object events and keeps them
    // for the whole test.
    let server = TestServer::builder()
        .bucket(bucket)
        .extra_yaml_section("advanced", crate::common::OUTBOX_READER_YAML)
        .env(GATE_TEST_STALL.0, GATE_TEST_STALL.1)
        .env(GATE_KEPT.0, GATE_KEPT.1)
        .build()
        .await;
    let http = server.http();
    let endpoint = server.endpoint();

    let v1_expected = seed_bucket(&http, &endpoint, bucket, 40).await;

    let admin = admin_http_client(&endpoint).await;
    // The writer appends in order: the last seeded key means all are in.
    crate::common::wait_for_outbox(&admin, &endpoint, |rows| {
        rows.iter().any(|r| r["key"] == "rel/v1.zip")
    })
    .await;
    let outbox_before = outbox_total(&admin, &endpoint).await;
    assert!(outbox_before >= 42, "the seed's events are recorded");

    // Flip the backend to proxy-AES. New writes encrypt; the 42 seeded
    // objects are still plaintext on disk, and the apply starts the job
    // that converts them.
    let res = enable_encryption(&admin, &endpoint).await;
    assert_eq!(
        res["started"][0]["bucket"], bucket,
        "job should start: {res}"
    );

    // ── While the job runs: writes 503-SlowDown, reads stay up. ──
    // The gate arms synchronously inside the POST handler, and the object
    // stall seam keeps the job running while the PUT goes out.
    assert_bucket_busy(&admin, &endpoint, bucket).await;
    let put_resp = http
        .put(format!("{endpoint}/{bucket}/gate-probe.txt"))
        .body("blocked?")
        .send()
        .await
        .expect("gated PUT request failed to send");
    assert_eq!(
        put_resp.status(),
        503,
        "writes must be gated during the job"
    );
    // The gate answers from the s3s access hook: the 503 keeps its XML
    // Content-Type and RequestId, and tells the client when to retry.
    let header = |name: &str| {
        put_resp
            .headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string()
    };
    assert_eq!(header("retry-after"), "5", "a 503 says when to retry");
    assert!(
        header("content-type").contains("xml"),
        "the 503 body is S3 XML: {:?}",
        header("content-type")
    );
    let put_body = put_resp.text().await.unwrap_or_default();
    assert!(
        put_body.contains("SlowDown"),
        "gated write should be an S3 SlowDown error, got: {put_body}"
    );
    assert!(
        put_body.contains("<RequestId>"),
        "the 503 body names its request: {put_body}"
    );
    assert!(
        put_body.contains("temporarily read-only while a re-encryption finishes"),
        "the 503 says why the bucket refuses writes, naming the job kind: {put_body}"
    );
    let read_back = get_bytes(&http, &endpoint, bucket, "plain-00.json").await;
    assert!(
        read_back.starts_with(PLAINTEXT_MARKER),
        "reads must keep working during the job"
    );

    wait_job_done(&admin, &endpoint, bucket).await;

    // ── Job row: completed, everything rewritten, nothing failed. ──
    let job = newest_job(&admin, &endpoint).await;
    assert_eq!(job["status"], "completed", "job: {job}");
    assert_eq!(job["progress"]["failed"], 0, "job: {job}");
    assert_eq!(job["progress"]["total"], 42, "job: {job}");
    assert_eq!(
        job["progress"]["processed"], 42,
        "all objects were plaintext: {job}"
    );
    assert_eq!(job["percent"], 100, "job: {job}");

    // The dg-encrypted / dg-encryption-key-id markers are INTERNAL —
    // the S3 adapter strips dg-* from client responses (transparency),
    // so they are asserted behaviorally: the second run below skipping
    // every object proves each one carries the marker WITH the matching
    // key id (that's exactly the `needs_rewrite` predicate).

    // ── On-disk ciphertext: objects AND the deltaspace reference. ──
    let data_dir = server
        .data_dir()
        .expect("filesystem backend has a data dir");
    assert_file_lacks_marker(
        &data_dir
            .join(bucket)
            .join("deltaspaces")
            .join("plain-00.json"),
    );
    assert_file_lacks_marker(
        &data_dir
            .join(bucket)
            .join("deltaspaces")
            .join("plain-39.json"),
    );
    let reference = data_dir
        .join(bucket)
        .join("deltaspaces")
        .join("rel")
        .join("reference.bin");
    assert!(reference.exists(), "deltaspace reference should exist");
    let ref_bytes = std::fs::read(&reference).unwrap();
    let probe = &generate_binary(100_000, 42)[..64];
    assert!(
        !ref_bytes.windows(64).any(|w| w == probe),
        "reference.bin should be ciphertext after the references phase"
    );

    // ── Reads reconstruct everything transparently. ──
    for key in [
        "plain-00.json",
        "plain-39.json",
        "rel/base.zip",
        "rel/v1.zip",
    ] {
        let bytes = get_bytes(&http, &endpoint, bucket, key).await;
        assert!(!bytes.is_empty(), "GET {key} should round-trip");
    }
    let v1 = get_bytes(&http, &endpoint, bucket, "rel/v1.zip").await;
    assert_eq!(v1, v1_expected, "delta reconstruction after re-encryption");

    // ── No spurious object events from the rewrite. ──
    assert_eq!(
        outbox_total(&admin, &endpoint).await,
        outbox_before,
        "the maintenance job must not enqueue outbox events"
    );

    // ── Gate released: writes work again. ──
    put_object(
        &http,
        &endpoint,
        bucket,
        "after.txt",
        b"after".to_vec(),
        "text/plain",
    )
    .await;

    // ── Second run is a pure no-op (idempotency). ──
    start_reencrypt(&admin, &endpoint, bucket).await;
    wait_job_done(&admin, &endpoint, bucket).await;
    let job2 = newest_job(&admin, &endpoint).await;
    assert_eq!(job2["status"], "completed", "job2: {job2}");
    assert_eq!(
        job2["progress"]["processed"], 0,
        "everything already encrypted: {job2}"
    );
    assert_eq!(
        job2["progress"]["skipped"], 43,
        "42 seeded + after.txt: {job2}"
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// Disable → decrypt (the stale-marker corruption regression)
// ═══════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn test_decrypt_after_disable_strips_markers() {
    let bucket = "maintdec";
    let server = TestServer::builder().bucket(bucket).build().await;
    let http = server.http();
    let endpoint = server.endpoint();
    let admin = admin_http_client(&endpoint).await;

    // Write objects while encryption is ON — they land encrypted.
    enable_encryption(&admin, &endpoint).await;
    let body = [PLAINTEXT_MARKER, b" secret"].concat();
    put_object(
        &http,
        &endpoint,
        bucket,
        "doc.json",
        body.clone(),
        "text/plain",
    )
    .await;
    let data_dir = server.data_dir().unwrap();
    assert_file_lacks_marker(&data_dir.join(bucket).join("deltaspaces").join("doc.json"));

    // Disable encryption, keeping the legacy shim so the job (and any
    // client) can still READ the old objects during the transition.
    put_storage_encryption(
        &admin,
        &endpoint,
        serde_json::json!({ "mode": "none", "legacy_key": KEY, "legacy_key_id": KEY_ID }),
    )
    .await;

    start_reencrypt(&admin, &endpoint, bucket).await;
    wait_job_done(&admin, &endpoint, bucket).await;
    let job = newest_job(&admin, &endpoint).await;
    assert_eq!(job["status"], "completed", "job: {job}");
    assert_eq!(job["progress"]["failed"], 0, "job: {job}");
    assert_eq!(job["progress"]["processed"], 1, "job: {job}");

    // The marker must be GONE — a decrypted object that kept its
    // dg-encrypted metadata would fail AEAD on every read. The GET below
    // succeeding IS the regression assertion (adapter strips dg-* from
    // responses, so it can't be checked via HEAD).
    // Plaintext on disk, readable through the API.
    let disk = std::fs::read(data_dir.join(bucket).join("deltaspaces").join("doc.json")).unwrap();
    assert!(
        disk.windows(PLAINTEXT_MARKER.len())
            .any(|w| w == PLAINTEXT_MARKER),
        "object should be plaintext on disk after decrypt"
    );
    assert_eq!(get_bytes(&http, &endpoint, bucket, "doc.json").await, body);
}

// ═══════════════════════════════════════════════════════════════════════════
// Validation + cancel
// ═══════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn test_reencrypt_validation_errors() {
    let bucket = "maintval";
    let server = TestServer::builder()
        .bucket(bucket)
        .env(GATE_TEST_STALL.0, GATE_TEST_STALL.1)
        .env(GATE_KEPT.0, GATE_KEPT.1)
        .build()
        .await;
    let endpoint = server.endpoint();
    let admin = admin_http_client(&endpoint).await;

    let res = start_reencrypt(&admin, &endpoint, "nosuchbucket").await;
    assert!(res["started"].as_array().unwrap().is_empty(), "{res}");
    assert!(
        res["errors"][0]["error"]
            .as_str()
            .unwrap()
            .contains("not found"),
        "{res}"
    );

    // Duplicate-active-job conflict.
    let http = server.http();
    let _ = seed_bucket(&http, &endpoint, bucket, 30).await;
    let admin2 = admin_http_client(&endpoint).await;
    let first = enable_encryption(&admin2, &endpoint).await;
    assert_eq!(first["started"][0]["bucket"], bucket, "{first}");
    assert_bucket_busy(&admin2, &endpoint, bucket).await;
    let dup = start_reencrypt(&admin2, &endpoint, bucket).await;
    assert!(
        dup["errors"][0]["error"]
            .as_str()
            .unwrap()
            .contains("already active"),
        "{dup}"
    );
    wait_job_done(&admin2, &endpoint, bucket).await;
}

#[tokio::test]
async fn test_cancel_releases_gate() {
    let bucket = "maintcan";
    let server = TestServer::builder().bucket(bucket).build().await;
    let http = server.http();
    let endpoint = server.endpoint();
    let admin = admin_http_client(&endpoint).await;

    let _ = seed_bucket(&http, &endpoint, bucket, 60).await;
    let res = enable_encryption(&admin, &endpoint).await;
    let job_id = res["started"][0]["job_id"].as_i64().expect("job id");

    let cancel = admin
        .post(format!(
            "{endpoint}/_/api/admin/jobs/maintenance:{job_id}/cancel"
        ))
        .send()
        .await
        .expect("cancel POST failed");
    // Either the job was still active (200: cancelled/cancelling) or it
    // already completed on a fast machine (409). Both are valid ends.
    assert!(
        cancel.status().is_success() || cancel.status() == 409,
        "cancel: {}",
        cancel.status()
    );

    wait_job_done(&admin, &endpoint, bucket).await;
    let job = newest_job(&admin, &endpoint).await;
    let status = job["status"].as_str().unwrap();
    assert!(
        status == "cancelled" || status == "completed",
        "terminal state expected, got {job}"
    );

    // Whatever the outcome, the gate must be released.
    put_object(
        &http,
        &endpoint,
        bucket,
        "post-cancel.txt",
        b"ok".to_vec(),
        "text/plain",
    )
    .await;
}

// ═══════════════════════════════════════════════════════════════════════════
// Key ROTATION A → B (the headline correctness path)
// ═══════════════════════════════════════════════════════════════════════════

const KEY_B: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
const KEY_B_ID: &str = "maint-test-key-2";

/// The subsystem's whole reason to exist: rotate a bucket's encryption key from
/// A to B (A retained as the legacy decrypt shim), re-encrypt, and prove every
/// object is (a) readable byte-identical, (b) re-stamped with B's key-id on
/// disk, (c) idempotent on a second run, and (d) STILL readable after A is
/// retired (legacy shim removed) — i.e. fully migrated off A.
#[tokio::test]
async fn test_reencrypt_key_rotation_a_to_b() {
    let bucket = "maintrot";
    let server = TestServer::builder().bucket(bucket).build().await;
    let http = server.http();
    let endpoint = server.endpoint();
    let admin = admin_http_client(&endpoint).await;

    // Encrypt under key A, seed passthrough + a delta pair (all stamped A).
    enable_encryption(&admin, &endpoint).await;
    let v1_expected = seed_bucket(&http, &endpoint, bucket, 8).await;
    let data_dir = server.data_dir().unwrap();

    // Every encrypted object on disk is sealed under A. At rest, format v2
    // names the key by its fingerprint only (issue #120).
    let stamped_kids = |dir: &std::path::Path| -> Vec<String> {
        common::read_xattr_metadata(dir)
            .into_iter()
            .filter_map(|(_, v)| common::sealed_fp_label(v["user_metadata"]["dg-sealed"].as_str()))
            .collect()
    };
    let before = stamped_kids(data_dir);
    assert!(
        !before.is_empty(),
        "objects must be encrypted before rotation"
    );
    assert!(
        before.iter().all(|k| *k == common::key_fp_label(KEY)),
        "all objects sealed under A before rotation: {before:?}"
    );

    // ── Rotate: B primary, A retained as legacy decrypt shim. ──
    put_storage_encryption(
        &admin,
        &endpoint,
        serde_json::json!({
            "mode": "aes256-gcm-proxy",
            "key": KEY_B, "key_id": KEY_B_ID,
            "legacy_key": KEY, "legacy_key_id": KEY_ID,
        }),
    )
    .await;

    start_reencrypt(&admin, &endpoint, bucket).await;
    wait_job_done(&admin, &endpoint, bucket).await;
    let job = newest_job(&admin, &endpoint).await;
    assert_eq!(job["status"], "completed", "rotation job: {job}");
    assert_eq!(job["progress"]["failed"], 0, "rotation job: {job}");

    // (a) readable byte-identical under B; (b) re-stamped to B on disk.
    assert_eq!(
        get_bytes(&http, &endpoint, bucket, "plain-00.json").await,
        [PLAINTEXT_MARKER, b" object 0"].concat()
    );
    assert_eq!(
        get_bytes(&http, &endpoint, bucket, "rel/v1.zip").await,
        v1_expected,
        "delta object must reconstruct byte-identical under B"
    );
    let after = stamped_kids(data_dir);
    assert!(
        !after.is_empty() && after.iter().all(|k| *k == common::key_fp_label(KEY_B)),
        "all objects re-sealed under B after rotation: {after:?}"
    );

    // (c) idempotent: a 2nd rotation re-encrypt skips everything.
    start_reencrypt(&admin, &endpoint, bucket).await;
    wait_job_done(&admin, &endpoint, bucket).await;
    let job2 = newest_job(&admin, &endpoint).await;
    assert_eq!(
        job2["progress"]["processed"], 0,
        "2nd run no rewrites: {job2}"
    );

    // (d) retire A (drop the legacy shim) — everything still readable under B.
    put_storage_encryption(
        &admin,
        &endpoint,
        serde_json::json!({ "mode": "aes256-gcm-proxy", "key": KEY_B, "key_id": KEY_B_ID }),
    )
    .await;
    assert_eq!(
        get_bytes(&http, &endpoint, bucket, "plain-00.json").await,
        [PLAINTEXT_MARKER, b" object 0"].concat(),
        "object must stay readable after A is retired"
    );
    assert_eq!(
        get_bytes(&http, &endpoint, bucket, "rel/v1.zip").await,
        v1_expected,
        "delta must stay readable after A is retired"
    );
}

/// Explore finding 2: the admin UI "Rotate key" sends only the new key (it
/// never sees the old one). The server must keep the old key as the
/// decrypt-only shim, with the id the old objects carry, so they stay
/// readable and the re-encrypt job can rewrite them.
#[tokio::test]
async fn test_rotation_without_legacy_in_body_keeps_old_objects_readable() {
    let bucket = "maintuirot";
    let server = TestServer::builder().bucket(bucket).build().await;
    let http = server.http();
    let endpoint = server.endpoint();
    let admin = admin_http_client(&endpoint).await;

    // Enable the way the UI does: a key, no explicit key_id (derived id).
    put_storage_encryption(
        &admin,
        &endpoint,
        serde_json::json!({ "mode": "aes256-gcm-proxy", "key": KEY }),
    )
    .await;
    let body = [PLAINTEXT_MARKER, b" old"].concat();
    put_object(
        &http,
        &endpoint,
        bucket,
        "old.json",
        body.clone(),
        "text/plain",
    )
    .await;

    put_storage_encryption(
        &admin,
        &endpoint,
        serde_json::json!({ "mode": "aes256-gcm-proxy", "key": KEY_B }),
    )
    .await;
    assert_eq!(
        get_bytes(&http, &endpoint, bucket, "old.json").await,
        body,
        "object written under the old key must stay readable after rotation"
    );

    let lm_etag = |h: reqwest::header::HeaderMap| {
        let v = |n: &str| h.get(n).map(|v| v.to_str().unwrap().to_string());
        (v("last-modified"), v("etag"))
    };
    let before = lm_etag(common::head_headers(&http, &endpoint, bucket, "old.json").await);
    // Last-Modified has 1 s resolution: a rewrite in the same second would
    // look unchanged even if it restamped the time.
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;

    start_reencrypt(&admin, &endpoint, bucket).await;
    wait_job_done(&admin, &endpoint, bucket).await;
    let job = newest_job(&admin, &endpoint).await;
    assert_eq!(job["status"], "completed", "rotation job: {job}");
    assert_eq!(job["progress"]["failed"], 0, "rotation job: {job}");
    assert_eq!(job["progress"]["processed"], 1, "rotation job: {job}");
    assert_eq!(get_bytes(&http, &endpoint, bucket, "old.json").await, body);
    // The re-encrypt proposal promises sync tools see no change.
    assert_eq!(
        lm_etag(common::head_headers(&http, &endpoint, bucket, "old.json").await),
        before,
        "re-encryption keeps Last-Modified and ETag"
    );

    // A second rotation while the shim still holds the first key is refused:
    // the one legacy slot cannot hold two keys.
    const KEY_C: &str = "ccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc1";
    let resp = admin
        .put(format!("{endpoint}/_/api/admin/config/section/storage"))
        .json(
            &common::default_encryption_patch(
                &admin,
                &endpoint,
                serde_json::json!({ "mode": "aes256-gcm-proxy", "key": KEY_C }),
            )
            .await,
        )
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
    assert!(resp.text().await.unwrap().contains("legacy"));
}

/// A rotation to B WITHOUT the legacy shim, run against a bucket that still has
/// A-stamped objects: reading an un-rewritten A object must HARD-FAIL (never
/// serve ciphertext) with the rotation-hint error — pins pick_decrypt_key.
#[tokio::test]
async fn test_read_after_rotation_without_shim_hard_fails() {
    let bucket = "maintnoshim";
    let server = TestServer::builder().bucket(bucket).build().await;
    let http = server.http();
    let endpoint = server.endpoint();
    let admin = admin_http_client(&endpoint).await;

    enable_encryption(&admin, &endpoint).await;
    let body = [PLAINTEXT_MARKER, b" secret"].concat();
    put_object(&http, &endpoint, bucket, "a.json", body, "text/plain").await;

    // Rotate to B and DISCARD A (explicit `legacy_key: null`; without it the
    // server keeps A as the shim), and DON'T re-encrypt — a.json stays A.
    let discard = serde_json::json!({
        "mode": "aes256-gcm-proxy", "key": KEY_B, "key_id": KEY_B_ID, "legacy_key": null,
    });
    // The active key never leaves in one step, confirmed or not.
    let (status, text) =
        send_storage_encryption(&admin, &endpoint, discard.clone(), Some(KEY_ID)).await;
    assert_eq!(status, reqwest::StatusCode::UNPROCESSABLE_ENTITY, "{text}");
    assert!(text.contains("leave the legacy key out"), "{text}");
    // Two steps: rotate (A moves to the legacy slot), then clear A with its id.
    put_storage_encryption(
        &admin,
        &endpoint,
        serde_json::json!({ "mode": "aes256-gcm-proxy", "key": KEY_B, "key_id": KEY_B_ID }),
    )
    .await;
    let clear = serde_json::json!({ "legacy_key": null, "legacy_key_id": null });
    let (status, text) = send_storage_encryption(&admin, &endpoint, clear.clone(), None).await;
    assert_eq!(status, reqwest::StatusCode::UNPROCESSABLE_ENTITY, "{text}");
    assert!(
        text.contains(&format!("X-DGP-Confirm-Key-Removal: {KEY_ID}")),
        "{text}"
    );
    let (status, text) = send_storage_encryption(&admin, &endpoint, clear, Some(KEY_ID)).await;
    assert!(status.is_success(), "{status} {text}");

    // GET must fail (wrong/absent key), never return ciphertext.
    let resp = http
        .get(format!("{endpoint}/{bucket}/a.json"))
        .send()
        .await
        .expect("GET sent");
    assert!(
        resp.status().is_server_error() || resp.status().is_client_error(),
        "read of an A-stamped object under B-with-no-shim must fail, got {}",
        resp.status()
    );
}

/// Crash-resume: a re-encrypt job interrupted by a process restart must resume
/// from its cursor on boot (running→queued reconcile) and finish encrypting
/// EVERY object — no half-encrypted bucket, no lost work. The boot reconcile +
/// resume_token machinery is unit-tested; this pins the observable contract
/// end-to-end across a real restart.
#[tokio::test]
async fn test_reencrypt_resumes_after_restart() {
    let bucket = "maintresume";
    let mut server = TestServer::builder().bucket(bucket).build().await;
    let http = server.http();
    let endpoint = server.endpoint();
    let admin = admin_http_client(&endpoint).await;

    // Seed a large-ish plaintext set so the job is genuinely mid-flight when we
    // restart (each object is a small copy — enough pages to interrupt).
    const N: usize = 60;
    for i in 0..N {
        let body = [PLAINTEXT_MARKER, format!(" obj {i}").as_bytes()].concat();
        put_object(
            &http,
            &endpoint,
            bucket,
            &format!("plain-{i:03}.json"),
            body,
            "application/json",
        )
        .await;
    }

    let res = enable_encryption(&admin, &endpoint).await;
    assert_eq!(res["started"][0]["bucket"], bucket, "{res}");

    // Give the job a beat to start chewing pages, then kill + restart mid-run.
    // Re-inject the bootstrap hash: a prior storage section-PUT re-persists the
    // config and may not round-trip bootstrap_password_hash, so the fresh boot
    // would otherwise auto-generate a new one and 401 the admin login.
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    server
        .respawn_with_env(&[(
            "DGP_BOOTSTRAP_PASSWORD_HASH",
            common::TEST_BOOTSTRAP_PASSWORD_HASH,
        )])
        .await;
    let endpoint = server.endpoint();
    let admin = admin_http_client(&endpoint).await;

    // Boot reconcile requeues the interrupted job AFTER its lease lapses
    // (LEASE_TTL_SECS = 60s), then the worker resumes it. Budget 150s to cover
    // the lease-lapse wait + the resumed sweep on a slow CI runner.
    wait_job_done_within(&admin, &endpoint, bucket, 1500).await;

    // Every object is ciphertext on disk (no plaintext marker survives) — the
    // resume finished the work the crash interrupted.
    let data_dir = server.data_dir().unwrap();
    for i in 0..N {
        let p = data_dir
            .join(bucket)
            .join("deltaspaces")
            .join(format!("plain-{i:03}.json"));
        if p.exists() {
            assert_file_lacks_marker(&p);
        }
    }
    // And every object still reads back correctly through the API.
    for i in [0usize, N / 2, N - 1] {
        assert_eq!(
            get_bytes(&http, &endpoint, bucket, &format!("plain-{i:03}.json")).await,
            [PLAINTEXT_MARKER, format!(" obj {i}").as_bytes()].concat(),
        );
    }
}

/// How many of the seeded `plain-NNN.json` files still hold plaintext on disk.
fn plaintext_count(data_dir: &std::path::Path, bucket: &str, n: usize) -> usize {
    (0..n)
        .filter(|i| {
            let p = data_dir
                .join(bucket)
                .join("deltaspaces")
                .join(format!("plain-{i:03}.json"));
            std::fs::read(p).is_ok_and(|b| {
                b.windows(PLAINTEXT_MARKER.len())
                    .any(|w| w == PLAINTEXT_MARKER)
            })
        })
        .count()
}

/// A GRACEFUL stop (SIGTERM — what Kubernetes sends on every rolling deploy)
/// in the middle of a re-encrypt page must leave the job resumable: the next
/// boot finishes it, and it settles `completed` with no failures. Before, the
/// runtime teardown could make every remaining copy fail, and the worker
/// settled the job `completed` with failures and part of the bucket still
/// plaintext (nightly coverage run, where every stop is a SIGTERM). The
/// worker now stops at an object boundary and hands the row back, so the
/// resume also starts at once, not after the 60 s lease TTL of a crash.
#[tokio::test]
async fn test_reencrypt_resumes_after_graceful_shutdown() {
    let bucket = "maintsigterm";
    let mut server = TestServer::builder().bucket(bucket).build().await;
    let http = server.http();
    let endpoint = server.endpoint();
    let admin = admin_http_client(&endpoint).await;

    // One page (< PAGE_SIZE), large enough that the SIGTERM lands mid-page.
    const N: usize = 300;
    for i in 0..N {
        let body = [PLAINTEXT_MARKER, format!(" obj {i}").as_bytes()].concat();
        put_object(
            &http,
            &endpoint,
            bucket,
            &format!("plain-{i:03}.json"),
            body,
            "application/json",
        )
        .await;
    }
    let res = enable_encryption(&admin, &endpoint).await;
    assert_eq!(res["started"][0]["bucket"], bucket, "{res}");

    // Wait until the rewrite is visibly mid-page on disk, then SIGTERM.
    let data_dir = server.data_dir().unwrap().to_path_buf();
    let mut left = N;
    for _ in 0..2000 {
        left = plaintext_count(&data_dir, bucket, N);
        if left < N {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(
        left > 0 && left < N,
        "SIGTERM must land mid-job ({left} of {N} still plaintext)"
    );
    server.terminate();
    let left_at_stop = plaintext_count(&data_dir, bucket, N);

    server
        .respawn_with_env(&[(
            "DGP_BOOTSTRAP_PASSWORD_HASH",
            common::TEST_BOOTSTRAP_PASSWORD_HASH,
        )])
        .await;
    let endpoint = server.endpoint();
    let admin = admin_http_client(&endpoint).await;
    let after_boot = newest_job(&admin, &endpoint).await;
    // 30 s: well inside LEASE_TTL_SECS (60 s). Only a released lease lets
    // the job resume this soon.
    wait_job_done_within(&admin, &endpoint, bucket, 300).await;

    let job = newest_job(&admin, &endpoint).await;
    assert_eq!(
        plaintext_count(&data_dir, bucket, N),
        0,
        "the job must resume and finish ({left_at_stop} plaintext at stop); \
         row after boot: {after_boot}; final row: {job}"
    );
    assert_eq!(job["status"], "completed", "job: {job}");
    assert_eq!(job["progress"]["failed"], 0, "job: {job}");
    for i in [0usize, N / 2, N - 1] {
        assert_eq!(
            get_bytes(&http, &endpoint, bucket, &format!("plain-{i:03}.json")).await,
            [PLAINTEXT_MARKER, format!(" obj {i}").as_bytes()].concat(),
        );
    }
}

// ── review second pass (failing tests for findings) ──────────────────────

async fn review2_busy_bucket(bucket: &str) -> (TestServer, reqwest::Client) {
    let server = TestServer::builder()
        .bucket(bucket)
        .auth("gatekey", "gatesecret")
        .env(GATE_TEST_STALL.0, GATE_TEST_STALL.1)
        .env(GATE_KEPT.0, GATE_KEPT.1)
        .build()
        .await;
    let endpoint = server.endpoint();
    let s3 = server.s3_client().await;
    for i in 0..40 {
        s3.put_object()
            .bucket(bucket)
            .key(format!("rel/f{i:02}.json"))
            .body(aws_sdk_s3::primitives::ByteStream::from(
                PLAINTEXT_MARKER.to_vec(),
            ))
            .send()
            .await
            .expect("seed PUT");
    }
    let admin = admin_http_client(&endpoint).await;
    let res = enable_encryption(&admin, &endpoint).await;
    assert_eq!(
        res["started"][0]["bucket"], bucket,
        "job should start: {res}"
    );
    (server, admin)
}

/// Review-2 (b003703d): an unsigned multipart form POST passes the SigV4
/// middleware (it carries its policy in the body), so the maintenance gate
/// answers it first: anonymous callers still learn which bucket is busy.
#[tokio::test]
async fn review2_form_post_does_not_reveal_gate_state_unauthenticated() {
    let bucket = "maintform";
    let (server, admin) = review2_busy_bucket(bucket).await;
    let endpoint = server.endpoint();
    assert_bucket_busy(&admin, &endpoint, bucket).await;
    let resp = reqwest::Client::new()
        .post(format!("{endpoint}/{bucket}"))
        .header("content-type", "multipart/form-data; boundary=x")
        .body("--x--\r\n")
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    wait_job_done(&admin, &endpoint, bucket).await;
    assert_ne!(
        status.as_u16(),
        503,
        "form POST reached the gate unauthenticated: {body}"
    );
    assert!(
        !body.contains("background job"),
        "gate state leaked: {body}"
    );
}

/// Review-2 (b003703d): the gate runs after identity RESOLUTION but before
/// s3s verifies the signature. A caller who knows only an access key id
/// gets the gate 503 (and the job text) with a forged signature.
#[tokio::test]
async fn review2_forged_signature_fails_auth_before_the_gate() {
    let bucket = "maintforge";
    let (server, admin) = review2_busy_bucket(bucket).await;
    let endpoint = server.endpoint();
    let bad = server.s3_client_with_creds("gatekey", "WRONG-secret").await;
    // One attempt: a retry would reuse the signature and hit the replay guard.
    let bad = aws_sdk_s3::Client::from_conf(
        bad.config()
            .to_builder()
            .retry_config(aws_sdk_s3::config::retry::RetryConfig::disabled())
            .build(),
    );
    assert_bucket_busy(&admin, &endpoint, bucket).await;
    let err = bad
        .put_object()
        .bucket(bucket)
        .key("x.txt")
        .body(aws_sdk_s3::primitives::ByteStream::from_static(b"x"))
        .send()
        .await
        .expect_err("a forged signature must fail");
    let status = err.raw_response().map(|r| r.status().as_u16());
    wait_job_done(&admin, &endpoint, bucket).await;
    assert_eq!(
        status,
        Some(403),
        "a forged signature must fail auth, not reach the gate"
    );
}

/// Review-2 (b003703d): the gate now runs AFTER the SigV4 middleware, which
/// records the signature in the replay cache. An SDK retries a 503 SlowDown
/// within the same signing second with a byte-identical signature, so the
/// retry is refused as a replay (400 InvalidArgument, not retryable). A
/// legitimate writer to a busy bucket gets a hard error instead of backoff.
#[tokio::test]
async fn review2_sdk_retry_of_a_gated_write_is_not_refused_as_replay() {
    crate::common::expect_server_errors("a maintenance write gate answers 503 (asserted)");
    let bucket = "maintretry";
    let (server, admin) = review2_busy_bucket(bucket).await;
    let endpoint = server.endpoint();
    let s3 = server.s3_client().await;
    assert_bucket_busy(&admin, &endpoint, bucket).await;
    let res = s3
        .put_object()
        .bucket(bucket)
        .key("during-job.txt")
        .body(aws_sdk_s3::primitives::ByteStream::from_static(b"x"))
        .send()
        .await;
    let status = res
        .as_ref()
        .err()
        .and_then(|e| e.raw_response())
        .map(|r| r.status().as_u16());
    let detail = format!("{res:?}");
    wait_job_done(&admin, &endpoint, bucket).await;
    assert_ne!(
        status,
        Some(400),
        "the SDK retry of a gated write was refused as a replay: {detail}"
    );
}

/// The gate moved after the form-POST policy check (review-2 #2). A
/// correctly signed form POST to a busy bucket must still be gated.
#[tokio::test]
async fn test_signed_form_post_to_busy_bucket_is_gated() {
    crate::common::expect_server_errors("a maintenance write gate answers 503 (asserted)");
    use base64::Engine;
    use hmac::{Hmac, Mac};
    fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
        let mut mac = <Hmac<sha2::Sha256> as hmac::KeyInit>::new_from_slice(key).unwrap();
        mac.update(data);
        mac.finalize().into_bytes().to_vec()
    }
    let bucket = "maintsignedform";
    let (server, admin) = review2_busy_bucket(bucket).await;
    let endpoint = server.endpoint();
    let (amz_date, credential) = (
        "20260507T120000Z",
        "gatekey/20260507/us-east-1/s3/aws4_request",
    );
    let policy = serde_json::json!({
        "expiration": "2099-01-01T00:00:00.000Z",
        "conditions": [
            { "bucket": bucket },
            ["starts-with", "$key", "post/"],
            { "x-amz-algorithm": "AWS4-HMAC-SHA256" },
            { "x-amz-credential": credential },
            { "x-amz-date": amz_date },
            ["content-length-range", 1, 1048576]
        ]
    });
    let policy_b64 = base64::engine::general_purpose::STANDARD.encode(policy.to_string());
    let mut key = hmac(b"AWS4gatesecret", b"20260507");
    for part in [&b"us-east-1"[..], b"s3", b"aws4_request"] {
        key = hmac(&key, part);
    }
    let form = reqwest::multipart::Form::new()
        .text("key", "post/x.txt")
        .text("policy", policy_b64.clone())
        .text("x-amz-algorithm", "AWS4-HMAC-SHA256")
        .text("x-amz-credential", credential)
        .text("x-amz-date", amz_date)
        .text(
            "x-amz-signature",
            hex::encode(hmac(&key, policy_b64.as_bytes())),
        )
        .part(
            "file",
            reqwest::multipart::Part::bytes(b"x".to_vec())
                .file_name("x.txt")
                .mime_str("text/plain")
                .unwrap(),
        );
    assert_bucket_busy(&admin, &endpoint, bucket).await;
    let resp = reqwest::Client::new()
        .post(format!("{endpoint}/{bucket}"))
        .multipart(form)
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    wait_job_done(&admin, &endpoint, bucket).await;
    assert_eq!(status, 503, "a signed form POST must be gated: {body}");
    assert!(body.contains("SlowDown"), "{body}");
}

/// Flip one byte in the middle of every on-disk file named `name`.
fn corrupt_files_named(root: &std::path::Path, name: &str) -> usize {
    let mut n = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.file_name().is_some_and(|f| f == name) {
                let mut bytes = std::fs::read(&p).unwrap();
                let mid = bytes.len() / 2;
                bytes[mid] ^= 0xff;
                std::fs::write(&p, bytes).unwrap();
                n += 1;
            }
        }
    }
    n
}

/// Explore #6: a job whose objects fail used to settle clean. Now a job
/// with failures is `completed` with a failure count when some objects went
/// through, and `failed` when none did; the row carries the count.
#[tokio::test]
async fn test_job_with_failures_reports_them() {
    let (mixed, broken) = ("maintmixed", "maintbroken");
    let server = TestServer::builder().bucket(mixed).build().await;
    let http = server.http();
    let endpoint = server.endpoint();
    let admin = admin_http_client(&endpoint).await;
    http.put(format!("{endpoint}/{broken}"))
        .send()
        .await
        .unwrap();

    enable_encryption(&admin, &endpoint).await;
    let body = [PLAINTEXT_MARKER, b" secret"].concat();
    put_object(
        &http,
        &endpoint,
        mixed,
        "good.json",
        body.clone(),
        "application/json",
    )
    .await;
    put_object(
        &http,
        &endpoint,
        mixed,
        "bad.json",
        body.clone(),
        "application/json",
    )
    .await;
    put_object(
        &http,
        &endpoint,
        broken,
        "bad.json",
        body,
        "application/json",
    )
    .await;
    // Corrupt the ciphertext: the rewrite cannot decrypt these objects.
    let data_dir = server.data_dir().unwrap();
    assert_eq!(corrupt_files_named(data_dir, "bad.json"), 2);

    put_storage_encryption(
        &admin,
        &endpoint,
        serde_json::json!({
            "mode": "aes256-gcm-proxy",
            "key": KEY_B, "key_id": KEY_B_ID,
            "legacy_key": KEY, "legacy_key_id": KEY_ID,
        }),
    )
    .await;

    start_reencrypt(&admin, &endpoint, mixed).await;
    wait_job_done(&admin, &endpoint, mixed).await;
    let job = newest_job(&admin, &endpoint).await;
    assert_eq!(job["progress"]["failed"], 1, "job: {job}");
    assert_eq!(job["progress"]["processed"], 1, "job: {job}");
    assert_eq!(job["status"], "completed", "job: {job}");
    assert!(
        job["last_error"]
            .as_str()
            .unwrap_or_default()
            .contains("1 object(s) failed"),
        "job: {job}"
    );

    start_reencrypt(&admin, &endpoint, broken).await;
    wait_job_done(&admin, &endpoint, broken).await;
    let job = newest_job(&admin, &endpoint).await;
    assert_eq!(job["progress"]["processed"], 0, "job: {job}");
    assert_eq!(job["status"], "failed", "every object failed: {job}");
}

async fn legacy_key_usage(
    admin: &reqwest::Client,
    endpoint: &str,
    query: &str,
) -> serde_json::Value {
    let resp = admin
        .get(format!(
            "{endpoint}/_/api/admin/backends/default/legacy-key-usage{query}"
        ))
        .send()
        .await
        .expect("legacy-key-usage GET failed");
    assert!(
        resp.status().is_success(),
        "legacy-key-usage: {}",
        resp.status()
    );
    resp.json().await.expect("legacy-key-usage not JSON")
}

/// U3: the admin UI enables "Clear legacy key" only when nothing still
/// needs the legacy key. The endpoint counts the objects AND the delta
/// references stamped with the legacy key id; after a re-encrypt job the
/// count is zero and `safe_to_clear` is true. A scan stopped by `limit`
/// is never safe.
#[tokio::test]
async fn test_legacy_key_usage_counts_until_reencrypted() {
    let bucket = "maintlegacy";
    let server = TestServer::builder().bucket(bucket).build().await;
    let http = server.http();
    let endpoint = server.endpoint();
    let admin = admin_http_client(&endpoint).await;

    // Before any legacy key: nothing to clear.
    let none = legacy_key_usage(&admin, &endpoint, "").await;
    assert!(none["legacy_key_id"].is_null(), "{none}");
    assert_eq!(none["safe_to_clear"], false, "{none}");

    enable_encryption(&admin, &endpoint).await;
    seed_bucket(&http, &endpoint, bucket, 4).await;
    put_storage_encryption(
        &admin,
        &endpoint,
        serde_json::json!({
            "mode": "aes256-gcm-proxy",
            "key": KEY_B, "key_id": KEY_B_ID,
            "legacy_key": KEY, "legacy_key_id": KEY_ID,
        }),
    )
    .await;

    let before = legacy_key_usage(&admin, &endpoint, "").await;
    assert_eq!(before["legacy_key_id"], KEY_ID, "{before}");
    assert_eq!(before["buckets"], serde_json::json!([bucket]), "{before}");
    assert_eq!(before["complete"], true, "{before}");
    // 4 JSON objects + 2 zips, all written under A; one delta reference.
    assert_eq!(before["objects_scanned"], 6, "{before}");
    assert_eq!(before["objects_under_legacy_key"], 6, "{before}");
    assert_eq!(before["references_under_legacy_key"], 1, "{before}");
    assert_eq!(before["safe_to_clear"], false, "{before}");

    let capped = legacy_key_usage(&admin, &endpoint, "?limit=2").await;
    assert_eq!(capped["complete"], false, "{capped}");
    assert_eq!(capped["objects_scanned"], 2, "{capped}");
    assert_eq!(capped["safe_to_clear"], false, "{capped}");

    start_reencrypt(&admin, &endpoint, bucket).await;
    wait_job_done(&admin, &endpoint, bucket).await;

    // The proxy keeps a check for 60 s; a re-check after the job asks for a
    // fresh one, like the UI's "Check again".
    let after = legacy_key_usage(&admin, &endpoint, "?fresh=true").await;
    assert_eq!(after["objects_under_legacy_key"], 0, "{after}");
    assert_eq!(after["references_under_legacy_key"], 0, "{after}");
    assert_eq!(after["complete"], true, "{after}");
    assert_eq!(after["safe_to_clear"], true, "{after}");

    // The UI's clear: a merge-patch that nulls only the legacy fields keeps
    // the mode and the current key, and the shim is gone.
    let (status, text) = send_storage_encryption(
        &admin,
        &endpoint,
        serde_json::json!({ "legacy_key": null, "legacy_key_id": null }),
        Some(KEY_ID),
    )
    .await;
    assert!(status.is_success(), "{status} {text}");
    let cleared = legacy_key_usage(&admin, &endpoint, "").await;
    assert!(cleared["legacy_key_id"].is_null(), "{cleared}");
    assert_eq!(
        get_bytes(&http, &endpoint, bucket, "plain-00.json").await,
        [PLAINTEXT_MARKER, b" object 0"].concat(),
        "objects read under the current key after the clear"
    );
}

/// Maint M3: a re-encrypt saved its progress, and checked for a cancel,
/// once per 1000-object page: a page of large objects showed no progress
/// for minutes and could not be cancelled. Now it does both every few
/// objects, with a total from the count next to the walk; a new job then
/// finishes the rest and skips what the cancelled one rewrote.
/// A 20-object batch (4 at once) takes 2 s, longer than the 1 s cancel
/// poll, so the cancel stops the job inside a batch, after its last save.
#[tokio::test]
async fn test_reencrypt_cancels_mid_page_and_a_new_job_finishes_the_rest() {
    let bucket = "maintmid";
    let server = TestServer::builder()
        .bucket(bucket)
        .env("DGP_TEST_MAINTENANCE_OBJECT_STALL_MS", "400")
        .build()
        .await;
    let http = server.http();
    let endpoint = server.endpoint();
    let admin = admin_http_client(&endpoint).await;
    const N: i64 = 60;
    for i in 0..N {
        let body = [PLAINTEXT_MARKER, format!(" obj {i}").as_bytes()].concat();
        put_object(
            &http,
            &endpoint,
            bucket,
            &format!("plain-{i:03}.json"),
            body,
            "application/json",
        )
        .await;
    }
    let job_id = enable_encryption(&admin, &endpoint).await["started"][0]["job_id"]
        .as_i64()
        .expect("job id");

    // Progress before the page (all 60 objects) ends, with the total.
    let mut seen = serde_json::Value::Null;
    for _ in 0..500 {
        seen = newest_job(&admin, &endpoint).await;
        if seen["progress"]["processed"].as_i64().unwrap_or(0) >= 20
            && seen["progress"]["total"] == N
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let processed = seen["progress"]["processed"].as_i64().unwrap_or(0);
    assert!((20..N).contains(&processed), "mid-page progress: {seen}");
    assert_eq!(seen["progress"]["total"], N, "{seen}");
    assert!(seen["percent"].is_u64(), "{seen}");

    let cancel = admin
        .post(format!(
            "{endpoint}/_/api/admin/jobs/maintenance:{job_id}/cancel"
        ))
        .send()
        .await
        .expect("cancel POST failed");
    assert!(cancel.status().is_success(), "cancel: {}", cancel.status());
    wait_job_done(&admin, &endpoint, bucket).await;
    let job = newest_job(&admin, &endpoint).await;
    assert_eq!(job["status"], "cancelled", "{job}");
    let rewritten = job["progress"]["processed"].as_i64().unwrap_or(0);
    assert!(
        (20..N).contains(&rewritten),
        "the cancel stopped the job inside its one page: {job}"
    );

    // A new job rewrites the rest and skips what the cancelled one did.
    // It takes over the conversion window (Resume), so the rest is
    // history, not adopted.
    let resumed = admin
        .post(format!("{endpoint}/_/api/admin/jobs"))
        .json(&serde_json::json!({ "kind": "reencrypt", "params": serde_json::json!({ "buckets": [bucket], "open_window": true }) }))
        .send()
        .await
        .expect("resume POST failed");
    assert!(
        resumed.status().is_success(),
        "resume: {}",
        resumed.status()
    );
    wait_job_done(&admin, &endpoint, bucket).await;
    let job = newest_job(&admin, &endpoint).await;
    assert_eq!(job["status"], "completed", "{job}");
    assert_eq!(job["progress"]["skipped"], rewritten, "{job}");
    assert_eq!(job["progress"]["processed"], N - rewritten, "{job}");
    assert_eq!(job["progress"]["total"], N, "{job}");
    let data_dir = server.data_dir().unwrap();
    assert_eq!(plaintext_count(data_dir, bucket, N as usize), 0);
}
