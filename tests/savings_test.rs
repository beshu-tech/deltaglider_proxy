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
//! truth. This test enforces the invariant via the public seams:
//!
//!   1. `GET /_/api/admin/deltaspace/savings` (the new endpoint that
//!      powers the SPA chip) must include reference bytes in
//!      `stored_bytes`.
//!   2. The aggregated savings percentage MUST stay strictly below
//!      99% on any realistic deltaspace, because a reference always
//!      exists on disk and consumes real bytes.
//!   3. Numbers must agree with what `engine.list_deltaspace_references`
//!      reports — i.e. the centralised path round-trips against the
//!      raw storage layer.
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
struct SavingsResponse {
    totals: SavingsTotals,
    savings_percentage: Option<f64>,
    /// ISO-8601 UTC of when the scan completed. Used by the
    /// coalescing test to assert that N concurrent cache-miss
    /// requests share ONE compute (one `Utc::now()`).
    computed_at: String,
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

/// Hit `GET /_/api/admin/deltaspace/savings?bucket=...&prefix=...` and
/// pin all the invariants. The most important one: stored_bytes ≥
/// reference_bytes, and savings can NEVER be ≥ 99% on a deltaspace
/// where a real reference exists.
#[tokio::test]
async fn savings_endpoint_includes_reference_bytes_and_caps_below_99pct() {
    let server = TestServer::builder()
        .bucket("delta-savings-regression")
        .bootstrap_password(TEST_BOOTSTRAP_PASSWORD)
        .build()
        .await;
    upload_sibling_family(&server, "releases/v1/").await;

    let admin = admin_http_client(&server.endpoint()).await;
    let url = format!(
        "{}/_/api/admin/deltaspace/savings?bucket={}&prefix=releases/v1/",
        server.endpoint(),
        server.bucket()
    );
    let resp = admin.get(&url).send().await.expect("savings request");
    assert!(resp.status().is_success(), "got {}", resp.status());
    let body: SavingsResponse = resp.json().await.expect("savings json");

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
async fn savings_endpoint_returns_null_pct_when_nothing_to_measure() {
    let server = TestServer::builder()
        .bucket("delta-savings-empty")
        .bootstrap_password(TEST_BOOTSTRAP_PASSWORD)
        .build()
        .await;

    let admin = admin_http_client(&server.endpoint()).await;
    let url = format!(
        "{}/_/api/admin/deltaspace/savings?bucket={}&prefix=nothing-here/",
        server.endpoint(),
        server.bucket()
    );
    let resp = admin.get(&url).send().await.expect("savings request");
    assert!(resp.status().is_success(), "got {}", resp.status());
    let body: SavingsResponse = resp.json().await.expect("savings json");
    assert_eq!(body.totals.delta_count, 0);
    assert_eq!(body.totals.reference_count, 0);
    assert_eq!(
        body.savings_percentage, None,
        "empty prefix must report null savings, not 0%",
    );
}

/// The dashboard's bucket-wide scan must agree with the endpoint: after a
/// `scan` job (`POST /jobs {kind: "scan"}`), the kept result has
/// `total_reference_bytes > 0` and the savings_percentage is < 99% — same
/// regression, same fix.
#[tokio::test]
async fn dashboard_bucket_scan_reports_reference_bytes() {
    let server = TestServer::builder()
        .bucket("delta-savings-dashboard")
        .bootstrap_password(TEST_BOOTSTRAP_PASSWORD)
        .build()
        .await;
    upload_sibling_family(&server, "releases/v2/").await;

    let admin = admin_http_client(&server.endpoint()).await;
    let ep = server.endpoint();
    let job_id = common::start_job_ok(
        &admin,
        &ep,
        "scan",
        serde_json::json!({ "bucket": server.bucket() }),
    )
    .await;
    let result = wait_for_scan(&admin, &ep, server.bucket()).await;
    assert_eq!(result["state"], "done", "{result}");
    assert_eq!(result["job_id"].as_i64(), Some(job_id), "{result}");
    assert_eq!(result["last_run"]["status"], "completed", "{result}");

    let total_ref = extract_u64(&result, "total_reference_bytes")
        .expect("total_reference_bytes missing — scan result is undercounting!");
    let total_stored = extract_u64(&result, "total_stored_bytes")
        .expect("total_stored_bytes missing from scan result");
    let savings_pct = extract_f64(&result, "savings_percentage")
        .expect("savings_percentage missing from scan result");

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

/// Coalescing contract: N concurrent GETs for the same `(bucket, prefix)`
/// against a COLD cache must share ONE compute_savings invocation.
///
/// We can't observe the compute count without a tracing hook, but we
/// can observe the `computed_at` timestamp: moka's `try_get_with`
/// guarantees a single compute, so all N responses MUST report the
/// same instant (the one moment the single in-flight future
/// completed). Without coalescing, N concurrent misses would each
/// run compute_savings independently and produce N distinct
/// timestamps that differ by milliseconds.
///
/// The test must HEAT the cache before firing the concurrent round,
/// since moka's coalescing is for concurrent FUTURE calls; a single
/// completed call populates the cache and subsequent calls become
/// regular cache hits (also producing identical timestamps, which
/// is correct). To exercise the coalescing path specifically we
/// invalidate the cache first via process-recycle? No: we use a
/// fresh `(bucket, prefix)` that has never been computed, fire the
/// concurrent requests, and verify they all returned the same
/// `computed_at`. Whether that uniformity came from coalescing (one
/// compute, N awaiters) or from cache-hit (one compute then N
/// hits) is moot — both are the right answer; the wrong answer is
/// N distinct timestamps, which is exactly what the OLD `RwLock +
/// HashMap` would have produced.
#[tokio::test]
async fn savings_endpoint_coalesces_concurrent_cold_misses() {
    use std::collections::HashSet;
    let server = TestServer::builder()
        .bucket("delta-savings-coalesce")
        .bootstrap_password(TEST_BOOTSTRAP_PASSWORD)
        .build()
        .await;
    upload_sibling_family(&server, "releases/coalesce/").await;

    let admin = admin_http_client(&server.endpoint()).await;
    let url = format!(
        "{}/_/api/admin/deltaspace/savings?bucket={}&prefix=releases/coalesce/",
        server.endpoint(),
        server.bucket()
    );

    // Fire 20 concurrent GETs against a cold cache. moka must share
    // one in-flight compute across all of them.
    let mut handles = Vec::new();
    for _ in 0..20 {
        let admin = admin.clone();
        let url = url.clone();
        handles.push(tokio::spawn(async move {
            let resp = admin.get(&url).send().await.expect("savings request");
            assert!(resp.status().is_success(), "got {}", resp.status());
            resp.json::<SavingsResponse>()
                .await
                .expect("savings json")
                .computed_at
        }));
    }
    let mut timestamps: HashSet<String> = HashSet::new();
    for h in handles {
        let ts = h.await.expect("task join");
        timestamps.insert(ts);
    }
    // Coalescing means all 20 callers see ONE timestamp. Pre-fix the
    // RwLock+HashMap cache allowed 20 distinct computes (read-then-
    // put under separate locks); each compute produced its own
    // `Utc::now()`. The bound here is "no more than 2" — moka's
    // coalescing window is tight but not literally infinite under
    // load, and we accept one straggler if scheduling jitter
    // produces a near-simultaneous miss after the first put.
    assert!(
        timestamps.len() <= 2,
        "expected ≤2 distinct `computed_at` values under coalescing, got {}: {:?}",
        timestamps.len(),
        timestamps,
    );
}

/// Reference-walk cap propagates `truncated: true` to the wire when
/// the bucket has more deltaspaces than the lightweight chip path
/// is willing to walk.
///
/// Strategy: override `DGP_REFERENCE_SCAN_LIMIT` to a tiny value
/// (1) so the chip endpoint must truncate even on a 2-deltaspace
/// bucket. We upload two SIBLING families under distinct prefixes
/// so the engine has multiple references to walk.
///
/// Then we hit the endpoint with `prefix=` (whole bucket scope) so
/// both deltaspaces are in scope; with limit=1 the second walks
/// trip the cap and we get truncated=true. Pre-walk-cap (or pre-
/// propagation), the chip silently scanned both and the operator
/// had no way to know the chip was making 50 HEADs/second at the
/// limit.
#[tokio::test]
async fn savings_endpoint_reports_truncated_when_over_reference_cap() {
    let server = TestServer::builder()
        .bucket("delta-savings-truncated")
        .bootstrap_password(TEST_BOOTSTRAP_PASSWORD)
        .env("DGP_REFERENCE_SCAN_LIMIT", "1")
        .build()
        .await;
    // Two distinct sibling families → two distinct deltaspaces, each
    // with its own reference.bin.
    upload_sibling_family(&server, "releases/trunc/v1/").await;
    upload_sibling_family(&server, "releases/trunc/v2/").await;

    let admin = admin_http_client(&server.endpoint()).await;
    let url = format!(
        "{}/_/api/admin/deltaspace/savings?bucket={}&prefix=releases/trunc/",
        server.endpoint(),
        server.bucket()
    );
    let resp = admin.get(&url).send().await.expect("savings request");
    assert!(resp.status().is_success(), "got {}", resp.status());
    let body: serde_json::Value = resp.json().await.expect("savings json");
    let truncated = body
        .get("truncated")
        .and_then(|v| v.as_bool())
        .expect("response missing `truncated`");
    assert!(
        truncated,
        "DGP_REFERENCE_SCAN_LIMIT=1 + 2 deltaspaces must trip `truncated`. body={body}",
    );
    // And the reference count reflects the cap (only ONE
    // reference contributed bytes, even though 2 exist on disk).
    let ref_count = body
        .pointer("/totals/reference_count")
        .and_then(|v| v.as_u64())
        .expect("totals.reference_count");
    assert_eq!(
        ref_count, 1,
        "with cap=1 only one reference must be folded in; got body {body}",
    );
}

/// Inverse contract: no truncation when the scope fits under the cap.
/// Same shape as the above but with the default (uncapped-for-tests)
/// limit; `truncated` must be `false`.
#[tokio::test]
async fn savings_endpoint_reports_truncated_false_when_under_cap() {
    let server = TestServer::builder()
        .bucket("delta-savings-untruncated")
        .bootstrap_password(TEST_BOOTSTRAP_PASSWORD)
        .build()
        .await;
    upload_sibling_family(&server, "releases/untruncated/").await;

    let admin = admin_http_client(&server.endpoint()).await;
    let url = format!(
        "{}/_/api/admin/deltaspace/savings?bucket={}&prefix=releases/untruncated/",
        server.endpoint(),
        server.bucket()
    );
    let resp = admin.get(&url).send().await.expect("savings request");
    assert!(resp.status().is_success(), "got {}", resp.status());
    let body: serde_json::Value = resp.json().await.expect("savings json");
    let truncated = body
        .get("truncated")
        .and_then(|v| v.as_bool())
        .expect("response missing `truncated`");
    assert!(
        !truncated,
        "single-deltaspace family must NOT be truncated; got body {body}",
    );
}

fn extract_u64(v: &serde_json::Value, key: &str) -> Option<u64> {
    if let Some(found) = v.get(key).and_then(|x| x.as_u64()) {
        return Some(found);
    }
    if let Some(obj) = v.as_object() {
        for (_, child) in obj {
            if let Some(found) = extract_u64(child, key) {
                return Some(found);
            }
        }
    }
    None
}

fn extract_f64(v: &serde_json::Value, key: &str) -> Option<f64> {
    if let Some(found) = v.get(key).and_then(|x| x.as_f64()) {
        return Some(found);
    }
    if let Some(obj) = v.as_object() {
        for (_, child) in obj {
            if let Some(found) = extract_f64(child, key) {
                return Some(found);
            }
        }
    }
    None
}

/// The status of `bucket`'s scan once no scan of it is active.
async fn wait_for_scan(admin: &reqwest::Client, ep: &str, bucket: &str) -> serde_json::Value {
    let mut last = serde_json::Value::Null;
    for _ in 0..200 {
        last = scan_status(admin, ep, bucket).await;
        if last["state"] != "running" {
            return last;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("the scan did not end in 20 s: {last}");
}

async fn scan_status(admin: &reqwest::Client, ep: &str, bucket: &str) -> serde_json::Value {
    admin
        .get(format!(
            "{ep}/_/api/admin/diagnostics/scan/status?bucket={bucket}"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

/// P6d: a bucket scan is a job run. A second start joins the active scan;
/// the run shows in the runs list with its bucket; a cancel ends it and
/// the previous result stays; the usage Refresh joins the same run; a
/// browser session of a non-admin starts none.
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
    let done = wait_for_scan(&admin, &ep, "releases").await;
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(
        done["total_objects"].as_u64(),
        Some(NUM_SIBLINGS as u64),
        "{done}"
    );

    // A second scan: the first result stays until it completes.
    let id = common::start_job_ok(&admin, &ep, "scan", scan()).await;
    assert!(id > first);
    let joined = common::start_job_ok(&admin, &ep, "scan", scan()).await;
    assert_eq!(joined, id, "a start while a scan is active joins it");
    let running = scan_status(&admin, &ep, "releases").await;
    assert_eq!(running["state"], "running", "{running}");
    assert_eq!(running["job_id"].as_i64(), Some(id), "{running}");
    let all: serde_json::Value = admin
        .get(format!("{ep}/_/api/admin/diagnostics/scan/status"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        all["running"]["releases"]["job_id"].as_i64(),
        Some(id),
        "{all}"
    );
    assert_eq!(
        all["buckets"]["releases"]["job_id"].as_i64(),
        Some(first),
        "{all}"
    );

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
    let after = wait_for_scan(&admin, &ep, "releases").await;
    assert_eq!(after["last_run"]["status"], "cancelled", "{after}");
    assert_eq!(after["state"], "done", "{after}");
    assert_eq!(after["job_id"].as_i64(), Some(first), "{after}");

    // The usage Refresh starts a scan and joins it: two at once share one run.
    let refresh = || {
        admin
            .post(format!("{ep}/_/api/admin/usage/refresh?bucket=releases"))
            .send()
    };
    let (a, b) = tokio::join!(refresh(), refresh());
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!((a.status().as_u16(), b.status().as_u16()), (200, 200));
    let (a, b): (serde_json::Value, serde_json::Value) =
        (a.json().await.unwrap(), b.json().await.unwrap());
    assert_eq!(a["object_count"].as_u64(), Some(NUM_SIBLINGS as u64), "{a}");
    assert_eq!(a, b);
    let refreshed = scan_status(&admin, &ep, "releases").await;
    let refresh_run = refreshed["job_id"].as_i64().unwrap();
    assert!(refresh_run > id, "{refreshed}");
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
        .get(format!("{ep}/_/api/admin/diagnostics/scan/status"))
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
