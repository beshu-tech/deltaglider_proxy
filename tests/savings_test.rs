// SPDX-License-Identifier: BUSL-1.1

//! Regression suite for the "savings math" centralization.
//!
//! Today's discovery: three places in the codebase computed delta-
//! compression savings independently (admin dashboard scan, CLI stats,
//! SPA chip), and all three undercounted by ignoring the per-prefix
//! `reference.bin` bytes. That made the dashboard headline report up
//! to "99.95% saved" on prefixes whose true savings was ~80% — and
//! made the new SPA chip read "100% smaller", which is what surfaced
//! the bug.
//!
//! The fix landed `src/deltaglider/savings.rs` as the single source of
//! truth. This test enforces the invariant via the public seams: a `scan`
//! job's snapshot (`GET /_/api/admin/usage/{bucket}?prefix=`) includes the
//! reference bytes in `stored_bytes`, and its savings stay strictly below
//! 99% on any realistic deltaspace, because a reference always exists on
//! disk and consumes real bytes.
//!
//! The shape is "ROR-like": N near-identical ZIP-style blobs in the
//! same prefix. Same family as the smoke uploads that surfaced the
//! original bug.

use crate::common;

use common::{admin_http_client, put_object, TestServer, TEST_BOOTSTRAP_PASSWORD};

const NUM_SIBLINGS: usize = 8;
const SIBLING_SIZE: usize = 256 * 1024; // 256 KB each — keeps the test fast.

fn generate_sibling(seed: u8, base: &[u8]) -> Vec<u8> {
    // 99.9%-identical to `base`, differing only in the first 16
    // bytes. xdelta3 will produce a tiny delta for siblings.
    let mut v = base.to_vec();
    for (i, b) in v.iter_mut().enumerate().take(16) {
        *b = b.wrapping_add(seed).wrapping_add(i as u8);
    }
    v
}

#[derive(serde::Deserialize, Debug)]
#[allow(dead_code)] // Debug prints them in assertion failure messages.
struct SavingsTotals {
    original_bytes: u64,
    stored_bytes: u64,
    reference_bytes: u64,
    delta_stored_bytes: u64,
    delta_count: u64,
    reference_count: u64,
}

#[derive(serde::Deserialize, Debug)]
struct Snapshot {
    totals: SavingsTotals,
    savings_percentage: Option<f64>,
}

/// Scan `prefix` and return its snapshot.
async fn scan_snapshot(server: &TestServer, prefix: &str) -> Snapshot {
    let admin = admin_http_client(&server.endpoint()).await;
    let v = common::scan_and_wait(&admin, &server.endpoint(), server.bucket(), prefix).await;
    serde_json::from_value(v["scan"].clone()).unwrap_or_else(|e| panic!("{e}: {v}"))
}

async fn upload_sibling_family(server: &TestServer, prefix: &str) -> Vec<u8> {
    let http = server.http();
    // Compressible base: lots of identical bytes so xdelta3's
    // sliding-window finder has something to latch onto. This is the
    // SAME shape as production data — a ZIP file's central directory
    // and shared deflate streams between sibling builds have long
    // matched runs even though the on-disk file is otherwise
    // incompressible to general-purpose tools. We mimic that here by
    // using 64-byte repeated runs.
    let block = b"DGP_SAVINGS_REGRESSION_TEST_PAYLOAD_______________________0xDEAD";
    let mut base = Vec::with_capacity(SIBLING_SIZE);
    while base.len() < SIBLING_SIZE {
        base.extend_from_slice(block);
    }
    base.truncate(SIBLING_SIZE);

    for i in 0..NUM_SIBLINGS {
        let key = format!("{}sibling-v{}.zip", prefix, i);
        let body = generate_sibling(i as u8, &base);
        put_object(
            &http,
            &server.endpoint(),
            server.bucket(),
            &key,
            body,
            "application/zip",
        )
        .await;
    }
    base
}

/// Scan a folder and pin the invariants of its snapshot. The most important one: stored_bytes ≥
/// reference_bytes, and savings can NEVER be ≥ 99% on a deltaspace
/// where a real reference exists.
#[tokio::test]
async fn a_snapshot_includes_reference_bytes_and_caps_below_99pct() {
    let server = TestServer::builder()
        .bucket("delta-savings-regression")
        .bootstrap_password(TEST_BOOTSTRAP_PASSWORD)
        .build()
        .await;
    upload_sibling_family(&server, "releases/v1/").await;
    let body = scan_snapshot(&server, "releases/v1/").await;

    // Sanity: we actually exercised the delta path.
    assert!(
        body.totals.delta_count >= 1,
        "no deltas produced — test setup is broken; got {:?}",
        body.totals
    );
    assert!(
        body.totals.reference_count >= 1,
        "no reference produced — engine should have pinned one",
    );

    // CORE INVARIANT: reference bytes must be IN stored_bytes.
    //
    // Pre-fix: stored_bytes = sum(delta_size) and silently undercount-
    // ed by `reference_bytes`. The chip read "100% smaller" because
    // the deltas were ~1 KB each against 256 KB originals, while the
    // 256 KB reference was nowhere in the math.
    assert!(
        body.totals.stored_bytes >= body.totals.reference_bytes,
        "stored_bytes ({}) must include reference_bytes ({})",
        body.totals.stored_bytes,
        body.totals.reference_bytes,
    );
    let expected_stored_lb = body.totals.reference_bytes + body.totals.delta_stored_bytes;
    assert_eq!(
        body.totals.stored_bytes, expected_stored_lb,
        "stored_bytes ({}) must equal reference_bytes + delta_stored_bytes ({}+{})",
        body.totals.stored_bytes, body.totals.reference_bytes, body.totals.delta_stored_bytes,
    );

    // CORE INVARIANT: savings percentage stays under 99% because the
    // reference itself costs an entire payload of bytes. A ROR-shaped
    // deltaspace with 8 siblings of 256 KB each (2 MB user-visible)
    // and one shared 256 KB reference + ~tiny deltas is at most ~87%
    // saved. "≥ 99%" would mean the proxy somehow stored less than 1%
    // of the original — physically impossible while a reference exists.
    let pct = body.savings_percentage.expect("savings_pct present");
    assert!(
        pct < 99.0,
        "savings ({}%) must be < 99% — anything higher means the \
         reference bytes are still being ignored (regression). totals = {:?}",
        pct,
        body.totals,
    );
    // Lower bound: a near-identical family MUST achieve at least
    // 50% savings, otherwise the engine is no longer compressing.
    assert!(
        pct >= 50.0,
        "savings ({}%) is too low — the engine should be hitting ≥50% \
         for a near-identical family. totals = {:?}",
        pct,
        body.totals,
    );
}

/// Empty / no-deltas case: a prefix with no compressible content must
/// report null savings (not "0%"), so the UI hides the chip rather
/// than showing a misleading 0.
#[tokio::test]
async fn an_empty_folder_reports_null_savings() {
    let server = TestServer::builder()
        .bucket("delta-savings-empty")
        .bootstrap_password(TEST_BOOTSTRAP_PASSWORD)
        .build()
        .await;

    let body = scan_snapshot(&server, "nothing-here/").await;

    assert_eq!(body.totals.delta_count, 0);
    assert_eq!(body.totals.reference_count, 0);
    assert_eq!(
        body.savings_percentage, None,
        "empty prefix must report null savings, not 0%",
    );
}

/// The whole-bucket snapshot of a `scan` job has `reference_bytes > 0`
/// and a savings percentage below 99% — same regression, same fix.
#[tokio::test]
async fn dashboard_bucket_scan_reports_reference_bytes() {
    let server = TestServer::builder()
        .bucket("delta-savings-dashboard")
        .bootstrap_password(TEST_BOOTSTRAP_PASSWORD)
        .build()
        .await;
    upload_sibling_family(&server, "releases/v2/").await;

    let admin = admin_http_client(&server.endpoint()).await;
    let result = common::scan_and_wait(&admin, &server.endpoint(), server.bucket(), "").await;
    let result = &result["scan"];
    let total_ref = result["reference_bytes"]
        .as_u64()
        .expect("reference_bytes missing — the snapshot is undercounting!");
    let total_stored = result["stored_bytes"].as_u64().expect("stored_bytes");
    let savings_pct = result["savings_percentage"]
        .as_f64()
        .expect("savings_percentage");

    assert!(
        total_ref > 0,
        "bucket scan reports zero reference bytes — engine pinned no reference for the sibling family? result = {}",
        result,
    );
    assert!(
        total_stored >= total_ref,
        "bucket scan total_stored_bytes ({}) must include total_reference_bytes ({})",
        total_stored,
        total_ref,
    );
    assert!(
        savings_pct < 99.0,
        "dashboard savings ({}%) ≥ 99% — reference bytes are still being ignored somewhere. result = {}",
        savings_pct,
        result,
    );
}

/// The census of `bucket` (the whole bucket) once no scan of it is active.
async fn wait_idle(admin: &reqwest::Client, ep: &str, bucket: &str) -> serde_json::Value {
    let mut last = serde_json::Value::Null;
    for _ in 0..200 {
        last = common::usage_of(admin, ep, bucket, "").await;
        if last["running"].is_null() {
            return last;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("the scan did not end in 20 s: {last}");
}

/// P6d: a bucket scan is a job run. A second start joins the active scan;
/// the run shows in the runs list with its bucket; a cancel ends it and
/// the previous snapshot stays; two concurrent starts share one run; a
/// browser session of a non-admin starts none and reads none.
#[tokio::test]
async fn test_scan_is_a_job_run() {
    let server = TestServer::builder()
        .bucket("releases")
        .bootstrap_password(TEST_BOOTSTRAP_PASSWORD)
        // The scan waits before its walk: the run stays active.
        .env("DGP_TEST_MAINTENANCE_OBJECT_STALL_MS", "1500")
        .build()
        .await;
    upload_sibling_family(&server, "v1/").await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let scan = || serde_json::json!({ "bucket": "releases" });

    let first = common::start_job_ok(&admin, &ep, "scan", scan()).await;
    let done = wait_idle(&admin, &ep, "releases").await;
    assert_eq!(done["scan"]["job_id"].as_i64(), Some(first), "{done}");
    assert_eq!(
        done["scan"]["object_count"].as_u64(),
        Some(NUM_SIBLINGS as u64),
        "{done}"
    );

    // A second scan: the first result stays until it completes.
    let id = common::start_job_ok(&admin, &ep, "scan", scan()).await;
    assert!(id > first);
    let joined = common::start_job_ok(&admin, &ep, "scan", scan()).await;
    assert_eq!(joined, id, "a start while a scan is active joins it");
    let running = common::usage_of(&admin, &ep, "releases", "").await;
    assert_eq!(running["running"]["job_id"].as_i64(), Some(id), "{running}");
    assert_eq!(running["scan"]["job_id"].as_i64(), Some(first), "{running}");
    let all: serde_json::Value = admin
        .get(format!("{ep}/_/api/admin/usage"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let row = all["buckets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["bucket"] == "releases")
        .unwrap_or_else(|| panic!("{all}"));
    assert_eq!(row["running"]["job_id"].as_i64(), Some(id), "{all}");
    assert_eq!(row["scan"]["job_id"].as_i64(), Some(first), "{all}");

    let runs: serde_json::Value = admin
        .get(format!("{ep}/_/api/admin/jobs/runs?kind=scan"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ids: Vec<&str> = runs["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        vec![format!("maintenance:{id}"), format!("maintenance:{first}")],
        "{runs}"
    );
    let row: serde_json::Value = admin
        .get(format!("{ep}/_/api/admin/jobs/maintenance:{id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(row["kind"], "scan", "{row}");
    assert_eq!(row["name"], "releases", "{row}");
    assert_eq!(row["detail"]["what"], "totals", "{row}");

    // A cancel ends it; the previous result stays.
    let cancel = admin
        .post(format!("{ep}/_/api/admin/jobs/maintenance:{id}/cancel"))
        .send()
        .await
        .unwrap();
    assert_eq!(cancel.status().as_u16(), 200);
    let after = wait_idle(&admin, &ep, "releases").await;
    assert_eq!(after["last_run"]["status"], "cancelled", "{after}");
    assert_eq!(after["scan"]["job_id"].as_i64(), Some(first), "{after}");

    // Two starts at once share one run.
    let (a, b) = tokio::join!(
        common::start_job_ok(&admin, &ep, "scan", scan()),
        common::start_job_ok(&admin, &ep, "scan", scan())
    );
    assert_eq!(a, b, "two starts at once share one run");
    assert!(a > id);
    let refreshed = wait_idle(&admin, &ep, "releases").await;
    assert_eq!(refreshed["scan"]["job_id"].as_i64(), Some(a), "{refreshed}");
    assert_eq!(
        refreshed["object_count"].as_u64(),
        Some(NUM_SIBLINGS as u64),
        "{refreshed}"
    );
    assert_eq!(refreshed["never_scanned"], false, "{refreshed}");
    let runs: serde_json::Value = admin
        .get(format!("{ep}/_/api/admin/jobs/runs?kind=scan"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        runs["runs"].as_array().unwrap().len(),
        3,
        "one run for both: {runs}"
    );

    // A browser session of a non-admin starts no scan.
    let resp = admin
        .post(format!("{ep}/_/api/admin/users"))
        .json(&serde_json::json!({
            "name": "dana",
            "permissions": [{ "actions": ["read", "list"], "resources": ["*"] }],
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 201);
    let dana: serde_json::Value = resp.json().await.unwrap();
    let lift = reqwest::Client::builder()
        .cookie_store(true)
        .no_proxy()
        .build()
        .unwrap();
    let resp = lift
        .post(format!("{ep}/_/api/admin/session/browser-connect"))
        .json(&serde_json::json!({
            "access_key_id": dana["access_key_id"],
            "secret_access_key": dana["secret_access_key"],
            "endpoint": ep, "bucket": "", "region": "us-east-1",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let refused = common::start_job(&lift, &ep, "scan", scan()).await;
    assert_eq!(refused.status().as_u16(), 403);
    assert!(refused
        .text()
        .await
        .unwrap()
        .contains("admin_session_required"));
    let hidden = lift
        .get(format!("{ep}/_/api/admin/usage"))
        .send()
        .await
        .unwrap();
    assert_eq!(hidden.status().as_u16(), 403);
}

/// P6d: the compression-health scan is a `scan` job (`what:
/// delta_efficiency`). The GET reads and never starts a scan; the start
/// joins an active scan; the GET serves the kept report when the run ends;
/// the old start route is gone.
#[tokio::test]
async fn test_delta_efficiency_scan_is_a_job_run() {
    let server = TestServer::builder()
        .bucket("releases")
        .bootstrap_password(TEST_BOOTSTRAP_PASSWORD)
        .env("DGP_TEST_MAINTENANCE_OBJECT_STALL_MS", "1000")
        .build()
        .await;
    upload_sibling_family(&server, "v1/").await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let get = || async {
        let resp = admin
            .get(format!(
                "{ep}/_/api/admin/diagnostics/delta-efficiency?bucket=releases&min_deltas=1"
            ))
            .send()
            .await
            .unwrap();
        let code = resp.status().as_u16();
        (code, resp.json::<serde_json::Value>().await.unwrap())
    };
    let (code, idle) = get().await;
    assert_eq!(
        (code, idle["status"].as_str()),
        (202, Some("idle")),
        "{idle}"
    );
    let (_, still) = get().await;
    assert_eq!(still["status"], "idle", "a GET started a scan: {still}");

    let params = serde_json::json!({ "bucket": "releases", "what": "delta_efficiency" });
    let id = common::start_job_ok(&admin, &ep, "scan", params.clone()).await;
    let joined = common::start_job_ok(&admin, &ep, "scan", params).await;
    assert_eq!(joined, id, "a start while the scan is active joins it");
    let (code, running) = get().await;
    assert_eq!(code, 202, "{running}");
    assert_eq!(running["status"], "scan_running", "{running}");
    assert_eq!(running["job_id"].as_i64(), Some(id), "{running}");
    // A totals scan of the same bucket is another run.
    let totals = common::start_job_ok(
        &admin,
        &ep,
        "scan",
        serde_json::json!({ "bucket": "releases" }),
    )
    .await;
    assert_ne!(totals, id);

    let mut report = serde_json::Value::Null;
    for _ in 0..200 {
        let (code, body) = get().await;
        if code == 200 {
            report = body;
            break;
        }
        assert_eq!(body["status"], "scan_running", "{body}");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(report["reported_deltaspaces"].as_u64(), Some(1), "{report}");
    assert_eq!(report["reports"][0]["prefix"], "v1", "{report}");
    let row: serde_json::Value = admin
        .get(format!("{ep}/_/api/admin/jobs/maintenance:{id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(row["detail"]["what"], "delta_efficiency", "{row}");
    assert_eq!(row["status"], "completed", "{row}");

    let old = admin
        .post(format!(
            "{ep}/_/api/admin/diagnostics/delta-efficiency/scan"
        ))
        .json(&serde_json::json!({ "bucket": "releases" }))
        .send()
        .await
        .unwrap();
    assert!(
        matches!(old.status().as_u16(), 404 | 405),
        "the old start route answered {}",
        old.status()
    );
}
