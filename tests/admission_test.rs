// SPDX-License-Identifier: BUSL-1.1

//! Integration tests for the Phase 2 admission chain.
//!
//! Two test surfaces:
//! 1. **Trace endpoint** (`POST /_/api/admin/config/trace`) — admin-API
//!    unit-test of the evaluator: does a synthetic request reach the right
//!    decision against a live chain?
//! 2. **End-to-end S3 path** — does admission produce the same 200/403
//!    outcomes the old inline public-prefix code did, across the refactor?
//!    The dedicated `public_prefix_test` suite already exercises this
//!    exhaustively; these tests add trace-vs-live parity checks so the
//!    trace endpoint never lies.

use crate::common;

use common::{admin_http_client, metrics_text, prometheus_counter_has_labels, TestServer};
use reqwest::StatusCode;
use serde_json::json;

// ═══════════════════════════════════════════════════
// /config/trace — basic plumbing
// ═══════════════════════════════════════════════════

#[tokio::test]
async fn test_trace_echoes_resolved_inputs() {
    let server = TestServer::builder().auth("TRACEK", "TRACES").build().await;
    let admin = admin_http_client(&server.endpoint()).await;

    let resp = admin
        .post(format!("{}/_/api/admin/config/trace", server.endpoint()))
        .json(&json!({
            "method": "get",
            "path": "/My-Bucket/some%20key",
            "query": "prefix=releases%2F",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = resp.json().await.unwrap();

    // Bucket is lowercased; key is percent-decoded; prefix is percent-
    // decoded. This mirrors what the live middleware would do.
    assert_eq!(body["resolved"]["method"], "GET");
    assert_eq!(body["resolved"]["bucket"], "my-bucket");
    assert_eq!(body["resolved"]["key"], "some key");
    assert_eq!(body["resolved"]["list_prefix"], "releases/");
    assert_eq!(body["resolved"]["authenticated"], false);
}

#[tokio::test]
async fn test_trace_continue_when_no_admission_rules() {
    // Default deployment: no public_prefixes configured → admission chain
    // is empty → every request gets Continue { matched: null }.
    let server = TestServer::builder()
        .auth("TRACEK2", "TRACES2")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    let resp = admin
        .post(format!("{}/_/api/admin/config/trace", server.endpoint()))
        .json(&json!({
            "method": "GET",
            "path": "/any-bucket/any-key",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["admission"]["decision"], "continue");
    assert!(body["admission"]["matched"].is_null());
}

// ═══════════════════════════════════════════════════
// Phase 2 acceptance scenarios (from the plan)
// ═══════════════════════════════════════════════════

/// Scenario 1: anonymous GET on a public-prefixed bucket → admission emits
/// AllowAnonymous, and the live S3 path serves the object without SigV4.
#[tokio::test]
async fn test_acceptance_anonymous_get_on_public_bucket_allowed() {
    let server = TestServer::builder()
        .auth("ACCEPT1K", "ACCEPT1S")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Configure a public prefix on `mybucket`.
    let resp = common::open_access_confirmed(|| {
        admin
            .put(format!(
                "{}/_/api/admin/config/section/storage",
                server.endpoint()
            ))
            .json(&json!({
                "buckets": {
                    "mybucket": {
                        "public_prefixes": ["releases/"]
                    }
                }
            }))
    })
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    // Trace confirms admission produces AllowAnonymous.
    let trace: serde_json::Value = admin
        .post(format!("{}/_/api/admin/config/trace", server.endpoint()))
        .json(&json!({
            "method": "GET",
            "path": "/mybucket/releases/v1.zip",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        trace["admission"]["decision"], "allow-anonymous",
        "trace should emit allow-anonymous for anonymous GET on public path"
    );
    assert_eq!(trace["admission"]["matched"], "public-prefix:mybucket");
}

/// Scenario 2: anonymous GET on a private bucket → admission emits
/// Continue, and SigV4 then rejects with 403.
#[tokio::test]
async fn test_acceptance_anonymous_get_on_private_bucket_denied() {
    let server = TestServer::builder()
        .auth("ACCEPT2K", "ACCEPT2S")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Trace against the default empty chain.
    let trace: serde_json::Value = admin
        .post(format!("{}/_/api/admin/config/trace", server.endpoint()))
        .json(&json!({
            "method": "GET",
            "path": "/private-bucket/secret.txt",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(trace["admission"]["decision"], "continue");

    // Live path: an unauthenticated GET is rejected by SigV4.
    let live = reqwest::Client::new()
        .get(format!("{}/private-bucket/secret.txt", server.endpoint()))
        .send()
        .await
        .unwrap();
    assert!(
        live.status() == StatusCode::FORBIDDEN || live.status() == StatusCode::UNAUTHORIZED,
        "expected 403/401, got {}",
        live.status()
    );
}

/// Scenario 3: authenticated PUT to a public-prefixed bucket → admission
/// emits Continue (write methods never ride a public-prefix grant). SigV4
/// verifies the signature, and the write proceeds normally.
#[tokio::test]
async fn test_acceptance_authenticated_put_on_public_bucket_goes_through_auth() {
    let server = TestServer::builder()
        .auth("ACCEPT3K", "ACCEPT3S")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Configure public prefix on `mybucket` (same as scenario 1).
    let resp = common::open_access_confirmed(|| {
        admin
            .put(format!(
                "{}/_/api/admin/config/section/storage",
                server.endpoint()
            ))
            .json(&json!({
                "buckets": {
                    "mybucket": { "public_prefixes": ["releases/"] }
                }
            }))
    })
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    // Trace: PUT on the public path must Continue (not AllowAnonymous).
    // This is the critical invariant — public-prefix grants are read-only.
    let trace: serde_json::Value = admin
        .post(format!("{}/_/api/admin/config/trace", server.endpoint()))
        .json(&json!({
            "method": "PUT",
            "path": "/mybucket/releases/v1.zip",
            "headers": { "authorization": "AWS4-HMAC-SHA256 Credential=AK/20260101/us-east-1/s3/aws4_request, SignedHeaders=host, Signature=0" }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        trace["admission"]["decision"], "continue",
        "PUT must never ride a public-prefix grant, even authenticated"
    );
}

/// Hot-reload coverage: after a bucket policy update, the admission chain
/// must reflect the new state on the very next trace. If the rebuild site
/// drifts between `rebuild_bucket_derived_snapshots` and some forgotten
/// bucket-policies mutator, this test catches it.
#[tokio::test]
async fn test_chain_rebuilds_on_bucket_policy_hot_reload() {
    let server = TestServer::builder().auth("HOTK", "HOTS").build().await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Pre-configuration: chain is empty → trace returns Continue.
    let before: serde_json::Value = admin
        .post(format!("{}/_/api/admin/config/trace", server.endpoint()))
        .json(&json!({
            "method": "GET",
            "path": "/rolling/releases/a.zip",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(before["admission"]["decision"], "continue");

    // Configure a public prefix.
    common::open_access_confirmed(|| {
        admin
            .put(format!(
                "{}/_/api/admin/config/section/storage",
                server.endpoint()
            ))
            .json(&json!({
                "buckets": {
                    "rolling": { "public_prefixes": ["releases/"] }
                }
            }))
    })
    .await;

    // Same trace: chain has rebuilt and the block fires.
    let after: serde_json::Value = admin
        .post(format!("{}/_/api/admin/config/trace", server.endpoint()))
        .json(&json!({
            "method": "GET",
            "path": "/rolling/releases/a.zip",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after["admission"]["decision"], "allow-anonymous");
    assert_eq!(after["admission"]["matched"], "public-prefix:rolling");
}

/// Trace-vs-live parity: trace's bucket/key parsing must match what the
/// live middleware does for every path shape we care about. If they drift,
/// trace would lie about what the live path decides.
#[tokio::test]
async fn test_trace_parses_path_components_same_as_middleware() {
    let server = TestServer::builder().auth("PARSEK", "PARSES").build().await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Configure a public prefix with a specific bucket case / encoded key
    // to exercise the normalisation edge cases.
    common::open_access_confirmed(|| {
        admin
            .put(format!(
                "{}/_/api/admin/config/section/storage",
                server.endpoint()
            ))
            .json(&json!({
                "buckets": {
                    "parse-bucket": { "public_prefixes": ["deep/path/"] }
                }
            }))
    })
    .await;

    // Trace with a mixed-case bucket and percent-encoded key.
    let trace: serde_json::Value = admin
        .post(format!("{}/_/api/admin/config/trace", server.endpoint()))
        .json(&json!({
            "method": "HEAD",
            "path": "/PARSE-BUCKET/deep/path/file%20name.txt",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    assert_eq!(trace["resolved"]["bucket"], "parse-bucket");
    assert_eq!(trace["resolved"]["key"], "deep/path/file name.txt");
    assert_eq!(trace["admission"]["decision"], "allow-anonymous");
}

// ═══════════════════════════════════════════════════
// Phase 3b.2.b — operator-authored block dispatch
// ═══════════════════════════════════════════════════

/// Apply an admission YAML block to a running server and verify the
/// trace endpoint reports the resulting decision. Exercises the full
/// pipeline: `/apply` → spec→runtime compile → chain rebuild → trace.
///
/// The server's existing config (backend path, credentials) must be
/// preserved — the engine rebuilds on every apply, so a bare admission
/// YAML would try to spin up a default filesystem backend that doesn't
/// match the test's tempdir. We fetch the canonical export, splice the
/// operator's admission section in, and apply the merged document.
async fn apply_admission_yaml(
    admin: &reqwest::Client,
    endpoint: &str,
    admission_yaml_fragment: &str,
) {
    // Fetch the existing config as the base.
    let base_yaml: String = admin
        .get(format!("{}/_/api/admin/config/export", endpoint))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();

    // Parse the fragment for its `admission:` section, then splice.
    let fragment: serde_yaml::Value = serde_yaml::from_str(admission_yaml_fragment).unwrap();
    let frag_admission = fragment
        .get("admission")
        .cloned()
        .expect("fragment must have an `admission:` top-level key");

    let mut base: serde_yaml::Value = serde_yaml::from_str(&base_yaml)
        .unwrap_or(serde_yaml::Value::Mapping(serde_yaml::Mapping::new()));
    let root = base
        .as_mapping_mut()
        .expect("base config must be a mapping");
    root.insert("admission".into(), frag_admission);
    let merged = serde_yaml::to_string(&base).unwrap();

    let resp = common::open_access_confirmed(|| {
        admin
            .post(format!("{}/_/api/admin/config/apply", endpoint))
            .json(&json!({ "yaml": merged }))
    })
    .await;
    let status = resp.status();
    let text = resp.text().await.unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "apply must succeed, got status {status}, body: {text}"
    );
}

#[tokio::test]
async fn test_operator_deny_block_produces_deny_decision() {
    let server = TestServer::builder().auth("DENYK1", "DENYS1").build().await;
    let admin = admin_http_client(&server.endpoint()).await;

    apply_admission_yaml(
        &admin,
        &server.endpoint(),
        r#"
admission:
  blocks:
    - name: deny-bad-ips
      match:
        source_ip_list:
          - "203.0.113.0/24"
      action: deny
"#,
    )
    .await;

    // Trace from a blocked IP.
    let trace: serde_json::Value = admin
        .post(format!("{}/_/api/admin/config/trace", server.endpoint()))
        .json(&json!({
            "method": "GET",
            "path": "/any-bucket/any-key",
            "source_ip": "203.0.113.42"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(trace["admission"]["decision"], "deny");
    assert_eq!(trace["admission"]["matched"], "deny-bad-ips");

    // Trace from an IP outside the blocked range — not denied.
    let trace: serde_json::Value = admin
        .post(format!("{}/_/api/admin/config/trace", server.endpoint()))
        .json(&json!({
            "method": "GET",
            "path": "/any-bucket/any-key",
            "source_ip": "198.51.100.1"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(trace["admission"]["decision"], "continue");
}

#[tokio::test]
async fn test_operator_reject_block_produces_reject_with_status() {
    let server = TestServer::builder().auth("REJK1", "REJS1").build().await;
    let admin = admin_http_client(&server.endpoint()).await;

    apply_admission_yaml(
        &admin,
        &server.endpoint(),
        r#"
admission:
  blocks:
    - name: maint-reject
      match: {}
      action:
        type: reject
        status: 503
        message: "maintenance underway"
"#,
    )
    .await;

    let trace: serde_json::Value = admin
        .post(format!("{}/_/api/admin/config/trace", server.endpoint()))
        .json(&json!({
            "method": "GET",
            "path": "/b/k",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(trace["admission"]["decision"], "reject");
    assert_eq!(trace["admission"]["matched"], "maint-reject");
    assert_eq!(trace["admission"]["status"], 503);
    assert_eq!(trace["admission"]["message"], "maintenance underway");
}

#[tokio::test]
async fn test_operator_deny_short_circuits_live_s3_path() {
    // End-to-end dispatch check: an operator-authored deny block must
    // stop a live S3 request at the admission middleware — 403 with no
    // SigV4 attempt. We don't have easy ConnectInfo wiring, but
    // DGP_TRUST_PROXY_HEADERS=true makes the rate-limiter's
    // `extract_client_ip` honor X-Forwarded-For, which admission reuses.
    //
    // Because the test server won't have that env set, this test
    // exercises the path_glob + authenticated predicates instead — they
    // don't need source_ip to fire.
    let server = TestServer::builder().auth("DENYLK", "DENYLS").build().await;
    let admin = admin_http_client(&server.endpoint()).await;

    apply_admission_yaml(
        &admin,
        &server.endpoint(),
        r#"
admission:
  blocks:
    - name: block-unauth-put
      match:
        method: [PUT, POST, DELETE]
        authenticated: false
      action: deny
"#,
    )
    .await;

    // Hit an unauthenticated PUT on an arbitrary bucket/key. The
    // admission middleware should return 403 before SigV4 runs.
    let resp = reqwest::Client::new()
        .put(format!("{}/testbkt/somekey", server.endpoint()))
        .body(b"some data".to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::FORBIDDEN,
        "unauthenticated PUT must be denied by admission"
    );
    // Body is the S3-style XML error shape.
    let body = resp.text().await.unwrap();
    assert!(
        body.contains("AccessDenied"),
        "expected S3 AccessDenied XML, got: {body}"
    );
    // The client gets a plain text; the rule name stays in the log and the admin trace.
    assert!(
        body.contains("<Message>Access Denied</Message>") && !body.contains("block-unauth-put"),
        "the message must not name the matched block: {body}"
    );

    let metrics = metrics_text(&server.endpoint()).await;
    assert!(
        prometheus_counter_has_labels(
            &metrics,
            "deltaglider_http_requests_total",
            &[
                "method=\"PUT\"",
                "status=\"403\"",
                "operation=\"put_object\""
            ],
        ),
        "admission short-circuit denial should increment sanitized PUT/403/put_object metrics"
    );
}

#[tokio::test]
async fn test_operator_reject_short_circuits_live_s3_path() {
    let server = TestServer::builder().auth("REJLK", "REJLS").build().await;
    let admin = admin_http_client(&server.endpoint()).await;

    apply_admission_yaml(
        &admin,
        &server.endpoint(),
        r#"
admission:
  blocks:
    - name: maint
      match: {}
      action:
        type: reject
        status: 503
        message: "maintenance window"
"#,
    )
    .await;

    // Any request — authenticated or not — should bounce with 503.
    let resp = reqwest::Client::new()
        .get(format!("{}/any-bucket/any-key", server.endpoint()))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    // An S3 XML error, so an S3 SDK reads the operator's message (a
    // plain-text body failed its XML parse and lost the message).
    assert!(resp.headers().contains_key("x-amz-request-id"));
    let body = resp.text().await.unwrap();
    assert!(body.contains("<Code>SlowDown</Code>"), "{body}");
    assert!(
        body.contains("<Message>maintenance window</Message>"),
        "{body}"
    );
    // A HEAD answer has no body: the text rides in a header.
    let head = reqwest::Client::new()
        .head(format!("{}/any-bucket/any-key", server.endpoint()))
        .send()
        .await
        .unwrap();
    assert_eq!(head.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        head.headers()["x-deltaglider-reject-message"],
        "maintenance%20window"
    );
}

#[tokio::test]
async fn test_operator_path_glob_predicate_via_trace() {
    let server = TestServer::builder().auth("PGK1", "PGS1").build().await;
    let admin = admin_http_client(&server.endpoint()).await;

    apply_admission_yaml(
        &admin,
        &server.endpoint(),
        r#"
admission:
  blocks:
    - name: allow-public-zips
      match:
        method: [GET, HEAD]
        bucket: releases
        path_glob: "*.zip"
      action: allow-anonymous
"#,
    )
    .await;

    // Matches the glob → allow-anonymous.
    let trace: serde_json::Value = admin
        .post(format!("{}/_/api/admin/config/trace", server.endpoint()))
        .json(&json!({
            "method": "GET",
            "path": "/releases/v1.zip",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(trace["admission"]["decision"], "allow-anonymous");

    // Doesn't match the glob → continue.
    let trace: serde_json::Value = admin
        .post(format!("{}/_/api/admin/config/trace", server.endpoint()))
        .json(&json!({
            "method": "GET",
            "path": "/releases/v1.tar.gz",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(trace["admission"]["decision"], "continue");
}

#[tokio::test]
async fn test_admission_blocks_roundtrip_through_export_apply() {
    // GitOps dogfood for Phase 3b.2.b: apply a block, export the
    // canonical YAML, re-apply it, trace once more — behavior
    // unchanged on the second apply.
    let server = TestServer::builder().auth("RTK1", "RTS1").build().await;
    let admin = admin_http_client(&server.endpoint()).await;

    let original_yaml = r#"
admission:
  blocks:
    - name: deny-bad
      match:
        source_ip_list: ["203.0.113.5"]
      action: deny
"#;

    apply_admission_yaml(&admin, &server.endpoint(), original_yaml).await;

    // Export and verify the block survived.
    let exported: String = admin
        .get(format!("{}/_/api/admin/config/export", server.endpoint()))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        exported.contains("deny-bad"),
        "exported YAML must contain the operator block: {exported}"
    );
    assert!(
        exported.contains("203.0.113.5"),
        "exported YAML must preserve the IP: {exported}"
    );

    // Re-apply the full export verbatim — must succeed (idempotent).
    // Note: we POST `exported` directly here (not through the
    // apply_admission_yaml splicer) because the export is already the
    // full, merged config.
    let resp = common::open_access_confirmed(|| {
        admin
            .post(format!("{}/_/api/admin/config/apply", server.endpoint()))
            .json(&json!({ "yaml": exported }))
    })
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    // Trace: decision still the same.
    let trace: serde_json::Value = admin
        .post(format!("{}/_/api/admin/config/trace", server.endpoint()))
        .json(&json!({
            "method": "GET",
            "path": "/any/any",
            "source_ip": "203.0.113.5"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(trace["admission"]["decision"], "deny");
    assert_eq!(trace["admission"]["matched"], "deny-bad");
}

/// Bucket `public: true`
/// AND an operator-authored admission block referencing that same
/// bucket. Operator block should fire BEFORE the synthesised
/// public-prefix block; both should coexist in the chain without
/// name collision (the operator block cannot be named
/// `public-prefix:...` — H3 guards that).
#[tokio::test]
async fn test_operator_block_coexists_with_bucket_public_shorthand() {
    let server = TestServer::builder().auth("COEXK", "COEXS").build().await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Fetch current config and merge: add a public bucket AND an
    // operator deny block for a subset of its IPs.
    let exported: String = admin
        .get(format!("{}/_/api/admin/config/export", server.endpoint()))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let mut doc: serde_yaml::Value = serde_yaml::from_str(&exported)
        .unwrap_or(serde_yaml::Value::Mapping(serde_yaml::Mapping::new()));
    let root = doc.as_mapping_mut().unwrap();

    // storage.buckets.docs = { public: true }
    let storage = root
        .entry(serde_yaml::Value::String("storage".into()))
        .or_insert_with(|| serde_yaml::Value::Mapping(serde_yaml::Mapping::new()))
        .as_mapping_mut()
        .unwrap();
    let buckets = storage
        .entry(serde_yaml::Value::String("buckets".into()))
        .or_insert_with(|| serde_yaml::Value::Mapping(serde_yaml::Mapping::new()))
        .as_mapping_mut()
        .unwrap();
    let mut bucket_policy = serde_yaml::Mapping::new();
    bucket_policy.insert("public".into(), true.into());
    buckets.insert("docs".into(), serde_yaml::Value::Mapping(bucket_policy));

    // admission.blocks[0] = deny range 203.0.113.0/24 targeting `docs`
    let admission_yaml = serde_yaml::from_str::<serde_yaml::Value>(
        r#"
blocks:
  - name: deny-bad-ips-from-docs
    match:
      bucket: docs
      source_ip_list: ["203.0.113.0/24"]
    action: deny
"#,
    )
    .unwrap();
    root.insert("admission".into(), admission_yaml);

    let merged = serde_yaml::to_string(&doc).unwrap();
    let resp = common::open_access_confirmed(|| {
        admin
            .post(format!("{}/_/api/admin/config/apply", server.endpoint()))
            .json(&json!({ "yaml": merged }))
    })
    .await;
    let status = resp.status();
    let body = resp.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "apply failed: {body}");

    // Blocked IP: operator deny wins.
    let trace: serde_json::Value = admin
        .post(format!("{}/_/api/admin/config/trace", server.endpoint()))
        .json(&json!({
            "method": "GET",
            "path": "/docs/readme.md",
            "source_ip": "203.0.113.5"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(trace["admission"]["decision"], "deny");
    assert_eq!(trace["admission"]["matched"], "deny-bad-ips-from-docs");

    // Unblocked IP: synthesised public-prefix block admits.
    let trace: serde_json::Value = admin
        .post(format!("{}/_/api/admin/config/trace", server.endpoint()))
        .json(&json!({
            "method": "GET",
            "path": "/docs/readme.md",
            "source_ip": "198.51.100.7"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(trace["admission"]["decision"], "allow-anonymous");
    assert_eq!(trace["admission"]["matched"], "public-prefix:docs");
}

// ── regression tests ──────────────────────

/// Admission uses the resolved client IP. A client
/// that is not a trusted proxy writes its own `X-Forwarded-For`, so one
/// forged header must not escape a `source_ip` deny block.
#[tokio::test]
async fn source_ip_deny_not_bypassed_by_forged_xff() {
    let bucket = "xffdeny";
    let server = TestServer::builder()
        .bucket(bucket)
        .auth("XFFK", "XFFS")
        // The loopback client is no trusted proxy here.
        .env("DGP_TRUSTED_PROXY_CIDRS", "192.0.2.1/32")
        .bucket_policy(bucket, "public: true")
        .build()
        .await;
    server
        .s3_client()
        .await
        .put_object()
        .bucket(bucket)
        .key("k.txt")
        .body(aws_sdk_s3::primitives::ByteStream::from_static(b"x"))
        .send()
        .await
        .unwrap();
    let admin = admin_http_client(&server.endpoint()).await;
    apply_admission_yaml(
        &admin,
        &server.endpoint(),
        r#"
admission:
  blocks:
    - name: deny-loopback
      match:
        source_ip_list: ["127.0.0.1/32"]
      action: deny
"#,
    )
    .await;
    let url = format!("{}/{}/k.txt", server.endpoint(), bucket);
    let http = reqwest::Client::new();
    assert_eq!(
        http.get(&url).send().await.unwrap().status(),
        StatusCode::FORBIDDEN,
        "precondition: the deny block matches the loopback client"
    );
    let spoofed = http
        .get(&url)
        .header("x-forwarded-for", "198.51.100.1")
        .send()
        .await
        .unwrap();
    assert_eq!(
        spoofed.status(),
        StatusCode::FORBIDDEN,
        "a forged X-Forwarded-For escaped a source_ip deny block"
    );
}

/// A browser form POST names its bucket in the path. For admission (and for
/// s3s) `//bucket` has an EMPTY bucket, so a block on `bucket` does not fire.
/// The router must then not serve it as an upload into `bucket`: that upload
/// skipped every admission block on the bucket. Found by the
/// middleware-vs-s3s contract test (`api::s3s_contract_tests`).
#[tokio::test]
async fn form_post_to_an_empty_leading_segment_does_not_skip_admission() {
    let server = TestServer::builder().open_access().build().await;
    let admin = admin_http_client(&server.endpoint()).await;
    let bucket = server.bucket().to_string();
    apply_admission_yaml(
        &admin,
        &server.endpoint(),
        &format!(
            r#"
admission:
  blocks:
    - name: freeze-uploads
      match:
        bucket: {bucket}
        method: [POST]
      action: deny
"#
        ),
    )
    .await;
    let form = |key: &str| {
        reqwest::multipart::Form::new()
            .text("key", key.to_string())
            .part(
                "file",
                reqwest::multipart::Part::bytes(b"payload".to_vec())
                    .file_name("f.txt")
                    .mime_str("text/plain")
                    .unwrap(),
            )
    };
    let http = reqwest::Client::new();

    // Control: the plain form POST meets the block.
    let resp = http
        .post(format!("{}/{bucket}", server.endpoint()))
        .multipart(form("plain.txt"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    let resp = http
        .post(format!("{}//{bucket}", server.endpoint()))
        .multipart(form("escaped.txt"))
        .send()
        .await
        .unwrap();
    assert!(
        !resp.status().is_success(),
        "a form POST to //{bucket} must not be served, got {}",
        resp.status()
    );
    let resp = http
        .get(format!("{}/{bucket}/escaped.txt", server.endpoint()))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::NOT_FOUND,
        "the form POST to //{bucket} stored an object past the admission block"
    );
}

async fn trace_anon(
    admin: &reqwest::Client,
    endpoint: &str,
    method: &str,
    path: &str,
    query: &str,
) -> serde_json::Value {
    admin
        .post(format!("{endpoint}/_/api/admin/config/trace"))
        .json(&json!({ "method": method, "path": path, "query": query }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

/// Explore #8: an operator `allow-anonymous` block on a bucket without
/// public prefixes admitted the request, then authorization refused it
/// (403) while the trace said `allow-anonymous`. Now the decision grants
/// exactly that read-class request; a write is never granted; the trace
/// reports the same grant.
#[tokio::test]
async fn test_operator_allow_anonymous_grants_the_matched_read() {
    let server = TestServer::builder()
        .auth("ANONOPK", "ANONOPS")
        .bucket("releases")
        .build()
        .await;
    let endpoint = server.endpoint();
    let http = server.http();
    for key in ["builds/app.zip", "builds/app.tar.gz"] {
        common::put_object(
            &http,
            &endpoint,
            "releases",
            key,
            b"payload".to_vec(),
            "application/octet-stream",
        )
        .await;
    }
    let admin = admin_http_client(&endpoint).await;
    apply_admission_yaml(
        &admin,
        &endpoint,
        r#"
admission:
  blocks:
    - name: allow-public-zips
      match:
        method: [GET, HEAD]
        bucket: releases
        path_glob: "*.zip"
      action: allow-anonymous
    - name: allow-list-builds
      match:
        method: [GET]
        bucket: releases
        path_glob: "builds/"
      action: allow-anonymous
    - name: never-a-write
      match:
        method: [PUT, DELETE]
        bucket: releases
      action: allow-anonymous
"#,
    )
    .await;

    let anon = reqwest::Client::new();
    // The matched read goes through, as the trace says.
    let trace = trace_anon(&admin, &endpoint, "GET", "/releases/builds/app.zip", "").await;
    assert_eq!(trace["admission"]["decision"], "allow-anonymous");
    assert_eq!(trace["anonymous_grant"]["action"], "read", "{trace}");
    let r = anon
        .get(format!("{endpoint}/releases/builds/app.zip"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(r.bytes().await.unwrap().as_ref(), b"payload");
    let r = anon
        .head(format!("{endpoint}/releases/builds/app.zip"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);

    // A key the block does not match stays private.
    let r = anon
        .get(format!("{endpoint}/releases/builds/app.tar.gz"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);

    // The matched LIST: exactly that prefix.
    let trace = trace_anon(
        &admin,
        &endpoint,
        "GET",
        "/releases",
        "list-type=2&prefix=builds/",
    )
    .await;
    assert_eq!(trace["anonymous_grant"]["action"], "list", "{trace}");
    let r = anon
        .get(format!("{endpoint}/releases?list-type=2&prefix=builds/"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let body = r.text().await.unwrap();
    // The LIST shows only the keys a block admits: `*.zip` admits app.zip,
    // no block admits app.tar.gz.
    assert!(
        body.contains("builds/app.zip") && !body.contains("builds/app.tar.gz"),
        "{body}"
    );

    // A write is never granted, even when an allow-anonymous block matches.
    let trace = trace_anon(&admin, &endpoint, "PUT", "/releases/builds/evil.zip", "").await;
    assert_eq!(trace["admission"]["decision"], "allow-anonymous");
    assert!(trace["anonymous_grant"].is_null(), "{trace}");
    let r = anon
        .put(format!("{endpoint}/releases/builds/evil.zip"))
        .body("x")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    let r = anon
        .delete(format!("{endpoint}/releases/builds/app.zip"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
}

/// Admission runs before SigV4, so `authenticated: true` means "carries an
/// Authorization header", never "verified". An `allow-anonymous` block with it
/// is refused, and two `Authorization` headers (s3s verifies neither) get 501
/// before admission grants anything.
#[tokio::test]
async fn junk_credentials_never_get_an_anonymous_read() {
    let server = TestServer::builder()
        .auth("ANONTWOK", "ANONTWOS")
        .bucket("releases")
        .build()
        .await;
    let endpoint = server.endpoint();
    common::put_object(
        &server.http(),
        &endpoint,
        "releases",
        "private/report.txt",
        b"secret".to_vec(),
        "text/plain",
    )
    .await;
    let admin = admin_http_client(&endpoint).await;
    let mut doc: serde_yaml::Value = serde_yaml::from_str(
        &admin
            .get(format!("{endpoint}/_/api/admin/config/export"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
    )
    .unwrap();
    doc.as_mapping_mut().unwrap().insert(
        "admission".into(),
        serde_yaml::from_str(
            "blocks: [{name: signed-anon, match: {bucket: releases, authenticated: true}, action: allow-anonymous}]",
        )
        .unwrap(),
    );
    let r = common::open_access_confirmed(|| {
        admin
            .post(format!("{endpoint}/_/api/admin/config/apply"))
            .json(&json!({ "yaml": serde_yaml::to_string(&doc).unwrap() }))
    })
    .await;
    let status = r.status();
    let body = r.text().await.unwrap();
    assert!(status.is_client_error(), "{status}: {body}");
    assert!(body.contains("authenticated: true"), "{body}");

    apply_admission_yaml(
        &admin,
        &endpoint,
        r#"
admission:
  blocks:
    - name: anon-releases
      match:
        bucket: releases
      action: allow-anonymous
"#,
    )
    .await;
    let r = reqwest::Client::new()
        .get(format!("{endpoint}/releases/private/report.txt"))
        .header("authorization", "junk-one")
        .header("authorization", "junk-two")
        .send()
        .await
        .unwrap();
    let status = r.status();
    let body = r.text().await.unwrap();
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{body}");
    assert!(body.contains("<Code>NotImplemented</Code>"), "{body}");
}

// ═══════════════════════════════════════════════════
// A `path_glob` decides keys: every resource a request touches
// ═══════════════════════════════════════════════════

fn status_of<T, E: aws_sdk_s3::error::ProvideErrorMetadata>(
    r: Result<T, aws_sdk_s3::error::SdkError<E, aws_sdk_s3::config::http::HttpResponse>>,
) -> u16 {
    match r {
        Ok(_) => 200,
        Err(e) => e.raw_response().map(|r| r.status().as_u16()).unwrap_or(0),
    }
}

async fn put_keys(s3: &aws_sdk_s3::Client, bucket: &str, keys: &[&str]) {
    for key in keys {
        s3.put_object()
            .bucket(bucket)
            .key(*key)
            .body(aws_sdk_s3::primitives::ByteStream::from_static(b"payload"))
            .send()
            .await
            .unwrap();
    }
}

async fn listed(
    s3: &aws_sdk_s3::Client,
    bucket: &str,
    prefix: &str,
    delimiter: Option<&str>,
) -> (Vec<String>, Vec<String>) {
    let mut req = s3.list_objects_v2().bucket(bucket).prefix(prefix);
    if let Some(d) = delimiter {
        req = req.delimiter(d);
    }
    let out = req.send().await.unwrap();
    (
        out.contents()
            .iter()
            .map(|o| o.key().unwrap().to_string())
            .collect(),
        out.common_prefixes()
            .iter()
            .map(|p| p.prefix().unwrap().to_string())
            .collect(),
    )
}

/// An operator `deny` + `path_glob` refuses the key on the request line AND
/// the copy source, each DeleteObjects key, the UploadPartCopy source, and
/// every key and folder that a LIST returns.
#[tokio::test]
async fn a_deny_with_a_glob_covers_every_resource_of_a_request() {
    let server = TestServer::builder().auth("RRK1", "RRS1").build().await;
    let endpoint = server.endpoint();
    let bucket = server.bucket().to_string();
    let s3 = server.s3_client().await;
    put_keys(
        &s3,
        &bucket,
        &[
            "secret/s1.txt",
            "secret/s2.txt",
            "team/ok.txt",
            "team/bye.txt",
        ],
    )
    .await;
    let admin = admin_http_client(&endpoint).await;
    apply_admission_yaml(
        &admin,
        &endpoint,
        &format!(
            r#"
admission:
  blocks:
    - name: no-secret
      match:
        bucket: {bucket}
        path_glob: "secret/**"
      action: deny
"#
        ),
    )
    .await;

    // Control: the request line.
    assert_eq!(
        status_of(
            s3.get_object()
                .bucket(&bucket)
                .key("secret/s1.txt")
                .send()
                .await
        ),
        403
    );

    // The trace says the chain also decides per resource, and that a LIST narrows.
    let trace = trace_anon(
        &admin,
        &endpoint,
        "GET",
        &format!("/{bucket}"),
        "list-type=2",
    )
    .await;
    assert_eq!(trace["per_resource_rules"], true, "{trace}");
    assert_eq!(trace["listing_filtered"], true, "{trace}");
    let trace = trace_anon(
        &admin,
        &endpoint,
        "GET",
        &format!("/{bucket}/team/ok.txt"),
        "",
    )
    .await;
    assert_eq!(trace["listing_filtered"], false, "{trace}");

    // CopyObject source.
    let copy = s3
        .copy_object()
        .bucket(&bucket)
        .key("team/copied.txt")
        .copy_source(format!("{bucket}/secret/s1.txt"))
        .send()
        .await;
    assert_eq!(status_of(copy), 403, "CopyObject source");
    assert_eq!(
        status_of(
            s3.get_object()
                .bucket(&bucket)
                .key("team/copied.txt")
                .send()
                .await
        ),
        404,
        "nothing was copied"
    );
    // An allowed source still copies.
    let copy = s3
        .copy_object()
        .bucket(&bucket)
        .key("team/copied-ok.txt")
        .copy_source(format!("{bucket}/team/ok.txt"))
        .send()
        .await;
    assert_eq!(status_of(copy), 200);

    // UploadPartCopy source.
    let upload = s3
        .create_multipart_upload()
        .bucket(&bucket)
        .key("team/mpu.bin")
        .send()
        .await
        .unwrap();
    let part = s3
        .upload_part_copy()
        .bucket(&bucket)
        .key("team/mpu.bin")
        .upload_id(upload.upload_id().unwrap())
        .part_number(1)
        .copy_source(format!("{bucket}/secret/s1.txt"))
        .send()
        .await;
    assert_eq!(status_of(part), 403, "UploadPartCopy source");

    // DeleteObjects: the denied key is an error, the others go.
    let ids: Vec<_> = ["secret/s1.txt", "team/bye.txt"]
        .into_iter()
        .map(|k| {
            aws_sdk_s3::types::ObjectIdentifier::builder()
                .key(k)
                .build()
                .unwrap()
        })
        .collect();
    let out = s3
        .delete_objects()
        .bucket(&bucket)
        .delete(
            aws_sdk_s3::types::Delete::builder()
                .set_objects(Some(ids))
                .build()
                .unwrap(),
        )
        .send()
        .await
        .unwrap();
    let errors: Vec<_> = out
        .errors()
        .iter()
        .map(|e| (e.key().unwrap(), e.code().unwrap()))
        .collect();
    assert_eq!(errors, vec![("secret/s1.txt", "AccessDenied")], "{out:?}");
    let deleted: Vec<_> = out.deleted().iter().map(|d| d.key().unwrap()).collect();
    assert_eq!(deleted, vec!["team/bye.txt"], "{out:?}");

    // LIST: a prefix without a slash, no prefix, a delimiter.
    let (keys, _) = listed(&s3, &bucket, "secret", None).await;
    assert!(keys.is_empty(), "{keys:?}");
    let (keys, _) = listed(&s3, &bucket, "", None).await;
    assert!(keys.iter().all(|k| !k.starts_with("secret/")), "{keys:?}");
    assert!(keys.contains(&"team/ok.txt".to_string()), "{keys:?}");
    let (keys, prefixes) = listed(&s3, &bucket, "", Some("/")).await;
    assert!(
        keys.is_empty() && prefixes == vec!["team/".to_string()],
        "{keys:?} {prefixes:?}"
    );
    // A delimiter that cuts inside the folder name: `sec` would name `secret/`.
    let (_, prefixes) = listed(&s3, &bucket, "", Some("c")).await;
    assert!(
        prefixes.iter().all(|p| !p.starts_with("sec")),
        "{prefixes:?}"
    );

    // Lifting the rule lifts everything: nothing was lost.
    apply_admission_yaml(&admin, &endpoint, "admission:\n  blocks: []\n").await;
    assert_eq!(
        status_of(
            s3.get_object()
                .bucket(&bucket)
                .key("secret/s1.txt")
                .send()
                .await
        ),
        200
    );
    assert_eq!(
        status_of(
            s3.get_object()
                .bucket(&bucket)
                .key("secret/s2.txt")
                .send()
                .await
        ),
        200
    );
}

/// The deny also meets the key of a browser form POST, which the request
/// line (`POST /bucket`) does not name.
#[tokio::test]
async fn a_deny_with_a_glob_covers_the_form_post_key() {
    let server = TestServer::builder().open_access().build().await;
    let admin = admin_http_client(&server.endpoint()).await;
    let bucket = server.bucket().to_string();
    apply_admission_yaml(
        &admin,
        &server.endpoint(),
        &format!(
            r#"
admission:
  blocks:
    - name: no-secret
      match:
        bucket: {bucket}
        path_glob: "secret/**"
      action: deny
"#
        ),
    )
    .await;
    let form = |key: &str| {
        reqwest::multipart::Form::new()
            .text("key", key.to_string())
            .part(
                "file",
                reqwest::multipart::Part::bytes(b"payload".to_vec())
                    .file_name("f.txt")
                    .mime_str("text/plain")
                    .unwrap(),
            )
    };
    let http = reqwest::Client::new();
    let denied = http
        .post(format!("{}/{bucket}", server.endpoint()))
        .multipart(form("secret/x.txt"))
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    let ok = http
        .post(format!("{}/{bucket}", server.endpoint()))
        .multipart(form("team/x.txt"))
        .send()
        .await
        .unwrap();
    assert!(ok.status().is_success(), "{}", ok.status());
    let s3 = server.s3_client().await;
    apply_admission_yaml(&admin, &server.endpoint(), "admission:\n  blocks: []\n").await;
    let head = s3
        .head_object()
        .bucket(&bucket)
        .key("secret/x.txt")
        .send()
        .await;
    assert_eq!(status_of(head), 404, "the denied form POST stored nothing");
}

/// With `allow-anonymous` + `path_glob: "*.zip"` an anonymous LIST shows
/// the keys that glob matches, and the folders that hold one.
#[tokio::test]
async fn an_anonymous_list_shows_only_the_keys_the_glob_matches() {
    let server = TestServer::builder().auth("RRK2", "RRS2").build().await;
    let endpoint = server.endpoint();
    let bucket = server.bucket().to_string();
    let s3 = server.s3_client().await;
    put_keys(
        &s3,
        &bucket,
        &[
            "app.zip",
            "app.zip.bak",
            "release.zip.d/internal-roadmap.txt",
            "d/x.zip",
            "notes/a.txt",
        ],
    )
    .await;
    let admin = admin_http_client(&endpoint).await;
    apply_admission_yaml(
        &admin,
        &endpoint,
        &format!(
            r#"
admission:
  blocks:
    - name: public-zips
      match:
        method: [GET, HEAD]
        bucket: {bucket}
        path_glob: "*.zip"
      action: allow-anonymous
"#
        ),
    )
    .await;
    let anon = reqwest::Client::new();
    let list = |query: &str| {
        let url = format!("{endpoint}/{bucket}?list-type=2&{query}");
        let anon = anon.clone();
        async move { anon.get(url).send().await.unwrap() }
    };
    let r = list("prefix=app.zip").await;
    assert_eq!(r.status(), StatusCode::OK);
    let body = r.text().await.unwrap();
    assert!(body.contains("<Key>app.zip</Key>"), "{body}");
    assert!(!body.contains("app.zip.bak"), "{body}");

    let r = list("prefix=release.zip").await;
    assert_eq!(r.status(), StatusCode::OK);
    let body = r.text().await.unwrap();
    assert!(!body.contains("internal-roadmap"), "{body}");

    let r = list("delimiter=%2F").await;
    assert_eq!(r.status(), StatusCode::OK);
    let body = r.text().await.unwrap();
    assert!(body.contains("<Key>app.zip</Key>"), "{body}");
    assert!(
        body.contains("<Prefix>d/</Prefix>"),
        "the folder holds d/x.zip: {body}"
    );
    assert!(!body.contains("release.zip.d/"), "{body}");
    assert!(!body.contains("notes/"), "{body}");
    assert!(!body.contains("app.zip.bak"), "{body}");

    // A prefix that no matching key can start with: no grant.
    let r = list("prefix=notes%2F").await;
    assert_eq!(r.status(), StatusCode::OK);
    assert!(!r.text().await.unwrap().contains("a.txt"));

    // GET of a key the glob does not match stays refused.
    let r = anon
        .get(format!("{endpoint}/{bucket}/app.zip.bak"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    let r = anon
        .get(format!("{endpoint}/{bucket}/app.zip"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
}

// ═══════════════════════════════════════════════════
// `method` is the EFFECT on the resource
// ═══════════════════════════════════════════════════

/// A `method` in a block that decides per resource names what the request does
/// to that resource: a copy source, a listed key and a download entry are
/// read (GET; a block that names HEAD matches a read too), a DeleteObjects key
/// is deleted (DELETE), a form POST key is written (PUT).
#[tokio::test]
async fn method_in_a_per_resource_rule_is_the_effect_on_the_resource() {
    let server = TestServer::builder().auth("EFK1", "EFS1").build().await;
    let endpoint = server.endpoint();
    let bucket = server.bucket().to_string();
    let s3 = server.s3_client().await;
    put_keys(
        &s3,
        &bucket,
        &[
            "secret/s1.txt",
            "secret/s2.txt",
            "team/ok.txt",
            "team/bye.txt",
        ],
    )
    .await;
    let admin = admin_http_client(&endpoint).await;
    let rule = |methods: &str| {
        format!(
            r#"
admission:
  blocks:
    - name: no-secret
      match:
        bucket: {bucket}
        path_glob: "secret/**"
        method: [{methods}]
      action: deny
"#
        )
    };
    let copy = |source: &str, dest: &str| {
        s3.copy_object()
            .bucket(&bucket)
            .key(dest.to_string())
            .copy_source(format!("{bucket}/{source}"))
            .send()
    };
    let part_copy = |source: &str| {
        let s3 = s3.clone();
        let bucket = bucket.clone();
        let source = source.to_string();
        async move {
            let upload = s3
                .create_multipart_upload()
                .bucket(&bucket)
                .key("team/mpu.bin")
                .send()
                .await
                .unwrap();
            let part = s3
                .upload_part_copy()
                .bucket(&bucket)
                .key("team/mpu.bin")
                .upload_id(upload.upload_id().unwrap())
                .part_number(1)
                .copy_source(format!("{bucket}/{source}"))
                .send()
                .await;
            s3.abort_multipart_upload()
                .bucket(&bucket)
                .key("team/mpu.bin")
                .upload_id(upload.upload_id().unwrap())
                .send()
                .await
                .ok();
            status_of(part)
        }
    };
    let delete_keys = |keys: &[&str]| {
        let s3 = s3.clone();
        let bucket = bucket.clone();
        let ids: Vec<_> = keys
            .iter()
            .map(|k| {
                aws_sdk_s3::types::ObjectIdentifier::builder()
                    .key(*k)
                    .build()
                    .unwrap()
            })
            .collect();
        async move {
            let out = s3
                .delete_objects()
                .bucket(&bucket)
                .delete(
                    aws_sdk_s3::types::Delete::builder()
                        .set_objects(Some(ids))
                        .build()
                        .unwrap(),
                )
                .send()
                .await
                .unwrap();
            out.errors()
                .iter()
                .map(|e| e.key().unwrap().to_string())
                .collect::<Vec<_>>()
        }
    };

    // GET-only deny ("nobody reads secret/"): a copy source and a part-copy
    // source are reads, and so are the listed keys.
    apply_admission_yaml(&admin, &endpoint, &rule("GET")).await;
    assert_eq!(
        status_of(
            s3.get_object()
                .bucket(&bucket)
                .key("secret/s1.txt")
                .send()
                .await
        ),
        403,
        "request line"
    );
    assert_eq!(
        status_of(copy("secret/s1.txt", "team/c1.txt").await),
        403,
        "CopyObject source"
    );
    assert_eq!(
        part_copy("secret/s1.txt").await,
        403,
        "UploadPartCopy source"
    );
    let (keys, _) = listed(&s3, &bucket, "", None).await;
    assert!(keys.iter().all(|k| !k.starts_with("secret/")), "{keys:?}");
    // Controls: a read of an allowed key, a write and a delete of a secret key.
    assert_eq!(status_of(copy("team/ok.txt", "team/c2.txt").await), 200);
    assert_eq!(
        delete_keys(&["secret/s2.txt"]).await,
        Vec::<String>::new(),
        "DELETE is not named"
    );
    put_keys(&s3, &bucket, &["secret/s2.txt"]).await;

    // HEAD-only deny: a block that names HEAD matches a read of a copy source.
    apply_admission_yaml(&admin, &endpoint, &rule("HEAD")).await;
    assert_eq!(
        status_of(copy("secret/s1.txt", "team/c3.txt").await),
        403,
        "HEAD matches a read"
    );
    assert_eq!(
        status_of(
            s3.get_object()
                .bucket(&bucket)
                .key("secret/s1.txt")
                .send()
                .await
        ),
        403,
        "GET and HEAD are one read for a rule with a glob"
    );

    // DELETE-only deny: a DeleteObjects key is a delete.
    apply_admission_yaml(&admin, &endpoint, &rule("DELETE")).await;
    assert_eq!(
        delete_keys(&["secret/s1.txt", "team/bye.txt"]).await,
        vec!["secret/s1.txt"]
    );
    assert_eq!(
        status_of(copy("secret/s1.txt", "team/c4.txt").await),
        200,
        "a read is not a delete"
    );

    // PUT-only deny: the destination of a copy is a write; a read of the source is not.
    apply_admission_yaml(&admin, &endpoint, &rule("PUT")).await;
    assert_eq!(
        status_of(copy("team/ok.txt", "secret/new.txt").await),
        403,
        "copy destination"
    );
    assert_eq!(
        status_of(copy("secret/s1.txt", "team/c5.txt").await),
        200,
        "source is a read"
    );
}

/// A `method: [PUT]` deny also refuses the key of a browser form POST (a write).
#[tokio::test]
async fn a_put_only_deny_covers_the_form_post_key() {
    let server = TestServer::builder().open_access().build().await;
    let admin = admin_http_client(&server.endpoint()).await;
    let bucket = server.bucket().to_string();
    let rule = |methods: &str| {
        format!(
            r#"
admission:
  blocks:
    - name: no-secret
      match:
        bucket: {bucket}
        path_glob: "secret/**"
        method: [{methods}]
      action: deny
"#
        )
    };
    let form = |key: &str| {
        reqwest::multipart::Form::new()
            .text("key", key.to_string())
            .part(
                "file",
                reqwest::multipart::Part::bytes(b"payload".to_vec())
                    .file_name("f.txt")
                    .mime_str("text/plain")
                    .unwrap(),
            )
    };
    let http = reqwest::Client::new();
    let post = |key: &'static str| {
        let http = http.clone();
        let url = format!("{}/{bucket}", server.endpoint());
        let form = form(key);
        async move {
            http.post(url)
                .multipart(form)
                .send()
                .await
                .unwrap()
                .status()
        }
    };
    apply_admission_yaml(&admin, &server.endpoint(), &rule("PUT")).await;
    assert_eq!(post("secret/x.txt").await, StatusCode::FORBIDDEN);
    assert!(post("team/x.txt").await.is_success(), "control");
    // A GET-only deny does not name a write.
    apply_admission_yaml(&admin, &server.endpoint(), &rule("GET")).await;
    assert!(
        post("secret/y.txt").await.is_success(),
        "a GET-only deny does not cover a write"
    );
}

// ═══════════════════════════════════════════════════
// Keyless requests meet the blocks that cover every key below their prefix
// ═══════════════════════════════════════════════════

/// A maintenance `reject` on `db/**` answers a LIST of `db/` with its status,
/// not with an empty list (a `sync --delete` client would delete its copies).
#[tokio::test]
async fn a_reject_on_a_folder_answers_a_list_of_that_folder() {
    common::expect_server_errors("the maintenance reject answers 503 by design");
    let server = TestServer::builder().auth("KLK1", "KLS1").build().await;
    let endpoint = server.endpoint();
    let bucket = server.bucket().to_string();
    let s3 = server.s3_client().await;
    put_keys(&s3, &bucket, &["db/a.sql", "db/sub/b.sql", "docs/c.txt"]).await;
    let admin = admin_http_client(&endpoint).await;
    apply_admission_yaml(
        &admin,
        &endpoint,
        &format!(
            r#"
admission:
  blocks:
    - name: maintenance
      match:
        bucket: {bucket}
        path_glob: "db/**"
      action:
        type: reject
        status: 503
        message: back soon
"#
        ),
    )
    .await;
    let list = |prefix: &str| s3.list_objects_v2().bucket(&bucket).prefix(prefix).send();
    for prefix in ["db/", "db/sub/", "db/a"] {
        assert_eq!(status_of(list(prefix).await), 503, "LIST prefix={prefix}");
    }
    // Controls: a prefix outside. A LIST that reaches the folder only
    // partly still shows its keys: only a `deny` hides a key from a listing,
    // so a `sync --delete` client never deletes its copies of them.
    assert_eq!(status_of(list("docs/").await), 200);
    let want: Vec<String> = ["db/a.sql", "db/sub/b.sql", "docs/c.txt"]
        .map(String::from)
        .to_vec();
    let (keys, _) = listed(&s3, &bucket, "", None).await;
    assert_eq!(keys, want, "root LIST under a reject: {keys:?}");
    let (keys, folders) = listed(&s3, &bucket, "", Some("/")).await;
    assert!(keys.is_empty());
    assert_eq!(folders, vec!["db/".to_string(), "docs/".to_string()]);
    // The refused keys answer the rule's status for GET, copy source and delete.
    let get = s3.get_object().bucket(&bucket).key("db/a.sql").send().await;
    assert_eq!(status_of(get), 503);
    let copy = s3
        .copy_object()
        .bucket(&bucket)
        .key("docs/copy.txt")
        .copy_source(format!("{bucket}/db/a.sql"))
        .send()
        .await;
    assert_eq!(status_of(copy), 503);
    let del = s3
        .delete_object()
        .bucket(&bucket)
        .key("db/a.sql")
        .send()
        .await;
    assert_eq!(status_of(del), 503);
    // ListMultipartUploads shows the upload of a key that only a reject refuses.
    let mp = s3
        .create_multipart_upload()
        .bucket(&bucket)
        .key("docs/mp.bin")
        .send()
        .await
        .unwrap();
    let _ = mp;
    let uploads = s3
        .list_multipart_uploads()
        .bucket(&bucket)
        .send()
        .await
        .unwrap();
    assert_eq!(uploads.uploads().len(), 1);
}

/// Only a `deny` hides a key or a folder from a listing; the same glob as a
/// `deny` hides the db/ keys from the root LIST.
#[tokio::test]
async fn only_a_deny_hides_keys_from_a_listing() {
    let server = TestServer::builder().auth("KLK4", "KLS4").build().await;
    let endpoint = server.endpoint();
    let bucket = server.bucket().to_string();
    let s3 = server.s3_client().await;
    put_keys(&s3, &bucket, &["db/a.sql", "db/sub/b.sql", "docs/c.txt"]).await;
    let admin = admin_http_client(&endpoint).await;
    apply_admission_yaml(
        &admin,
        &endpoint,
        &format!(
            r#"
admission:
  blocks:
    - name: no-db
      match:
        bucket: {bucket}
        path_glob: "db/**"
      action: deny
"#
        ),
    )
    .await;
    let (keys, _) = listed(&s3, &bucket, "", None).await;
    assert_eq!(keys, vec!["docs/c.txt".to_string()], "{keys:?}");
    let (_, folders) = listed(&s3, &bucket, "", Some("/")).await;
    assert_eq!(folders, vec!["docs/".to_string()]);
}

/// A `continue` on `public/**` ends the walk for a LIST of `public/`, so the
/// catch-all `deny` below it does not fire; any other LIST meets the deny.
#[tokio::test]
async fn a_continue_on_a_folder_ends_the_walk_of_a_list_of_that_folder() {
    let server = TestServer::builder().auth("KLK2", "KLS2").build().await;
    let endpoint = server.endpoint();
    let bucket = server.bucket().to_string();
    let s3 = server.s3_client().await;
    put_keys(&s3, &bucket, &["public/a.txt", "private/b.txt"]).await;
    let admin = admin_http_client(&endpoint).await;
    apply_admission_yaml(
        &admin,
        &endpoint,
        &format!(
            r#"
admission:
  blocks:
    - name: public-ok
      match:
        bucket: {bucket}
        path_glob: "public/**"
      action: continue
    - name: catch-all
      match:
        bucket: {bucket}
      action: deny
"#
        ),
    )
    .await;
    let list = |prefix: &str| s3.list_objects_v2().bucket(&bucket).prefix(prefix).send();
    let (keys, _) = listed(&s3, &bucket, "public/", None).await;
    assert_eq!(keys, vec!["public/a.txt".to_string()]);
    assert_eq!(status_of(list("private/").await), 403);
    assert_eq!(
        status_of(list("").await),
        403,
        "a LIST of the whole bucket is not inside the glob"
    );
}

/// A `deny` of `**` for a network blocks the bucket-level requests of that
/// network (CreateBucket, HeadBucket, DeleteObjects, ListMultipartUploads).
#[tokio::test]
async fn a_whole_bucket_glob_with_a_source_network_blocks_bucket_level_requests() {
    let server = TestServer::builder().auth("KLK3", "KLS3").build().await;
    let endpoint = server.endpoint();
    let bucket = server.bucket().to_string();
    let fresh = format!("{bucket}-new");
    let s3 = server.s3_client().await;
    let admin = admin_http_client(&endpoint).await;
    let rules = |network: &str| {
        format!(
            r#"
admission:
  blocks:
    - name: no-net-existing
      match:
        bucket: {bucket}
        path_glob: "**"
        source_ip_list: ["{network}"]
      action: deny
    - name: no-net-fresh
      match:
        bucket: {fresh}
        path_glob: "**"
        source_ip_list: ["{network}"]
      action: deny
"#
        )
    };
    let delete_one = || {
        s3.delete_objects()
            .bucket(&bucket)
            .delete(
                aws_sdk_s3::types::Delete::builder()
                    .objects(
                        aws_sdk_s3::types::ObjectIdentifier::builder()
                            .key("k.txt")
                            .build()
                            .unwrap(),
                    )
                    .build()
                    .unwrap(),
            )
            .send()
    };
    // The network of the client is blocked.
    apply_admission_yaml(&admin, &endpoint, &rules("127.0.0.0/8")).await;
    assert_eq!(
        status_of(s3.create_bucket().bucket(&fresh).send().await),
        403,
        "CreateBucket"
    );
    assert_eq!(
        status_of(s3.head_bucket().bucket(&bucket).send().await),
        403,
        "HeadBucket"
    );
    assert_eq!(status_of(delete_one().await), 403, "DeleteObjects");
    assert_eq!(
        status_of(s3.list_multipart_uploads().bucket(&bucket).send().await),
        403,
        "ListMultipartUploads"
    );
    // Control: another network is not blocked.
    apply_admission_yaml(&admin, &endpoint, &rules("10.0.0.0/8")).await;
    assert_eq!(
        status_of(s3.head_bucket().bucket(&bucket).send().await),
        200
    );
    assert_eq!(status_of(delete_one().await), 200);
    assert_eq!(
        status_of(s3.create_bucket().bucket(&fresh).send().await),
        200
    );
}

/// A `deny` with only `method` and a network, and no other block, covers each
/// DeleteObjects key and the form POST key, as it does once any other block
/// exists. The request line of both is POST; the effect on the key is DELETE or PUT.
#[tokio::test]
async fn a_method_only_deny_covers_deleted_and_posted_keys() {
    let server = TestServer::builder().open_access().build().await;
    let endpoint = server.endpoint();
    let bucket = server.bucket().to_string();
    let s3 = server.s3_client().await;
    put_keys(&s3, &bucket, &["a/one.txt", "a/two.txt"]).await;
    let admin = admin_http_client(&endpoint).await;
    apply_admission_yaml(
        &admin,
        &endpoint,
        r#"
admission:
  blocks:
    - name: no-mutation
      match:
        method: [PUT, DELETE]
        source_ip_list: ["127.0.0.0/8"]
      action: deny
"#,
    )
    .await;
    let ids: Vec<_> = ["a/one.txt", "a/two.txt"]
        .iter()
        .map(|k| {
            aws_sdk_s3::types::ObjectIdentifier::builder()
                .key(*k)
                .build()
                .unwrap()
        })
        .collect();
    let out = s3
        .delete_objects()
        .bucket(&bucket)
        .delete(
            aws_sdk_s3::types::Delete::builder()
                .set_objects(Some(ids))
                .build()
                .unwrap(),
        )
        .send()
        .await;
    match out {
        Ok(o) => {
            assert!(o.deleted().is_empty(), "deleted: {:?}", o.deleted());
            assert_eq!(o.errors().len(), 2, "{:?}", o.errors());
        }
        Err(e) => assert_eq!(status_of::<(), _>(Err(e)), 403),
    }
    let http = reqwest::Client::new();
    let form = reqwest::multipart::Form::new()
        .text("key", "a/posted.txt")
        .part(
            "file",
            reqwest::multipart::Part::bytes(b"payload".to_vec())
                .file_name("f.txt")
                .mime_str("text/plain")
                .unwrap(),
        );
    let status = http
        .post(format!("{endpoint}/{bucket}"))
        .multipart(form)
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, StatusCode::FORBIDDEN, "form POST key");
    let get = s3
        .get_object()
        .bucket(&bucket)
        .key("a/one.txt")
        .send()
        .await;
    assert!(get.is_ok(), "reads and the objects stay: {:?}", get.err());
}

/// GET and HEAD are one read: `deny {path_glob: secret/**, method: [GET]}`
/// refuses `HEAD secret/x` too (size, ETag, metadata); a HEAD of another key works.
#[tokio::test]
async fn a_get_rule_with_a_glob_also_refuses_head() {
    let server = TestServer::builder().auth("HDK1", "HDS1").build().await;
    let endpoint = server.endpoint();
    let bucket = server.bucket().to_string();
    let s3 = server.s3_client().await;
    put_keys(&s3, &bucket, &["secret/x", "team/x"]).await;
    let admin = admin_http_client(&endpoint).await;
    apply_admission_yaml(
        &admin,
        &endpoint,
        &format!(
            r#"
admission:
  blocks:
    - name: no-secret-read
      match:
        bucket: {bucket}
        path_glob: "secret/**"
        method: [GET]
      action: deny
"#
        ),
    )
    .await;
    let head = |k: &str| s3.head_object().bucket(&bucket).key(k).send();
    assert_eq!(status_of(head("secret/x").await), 403, "HEAD secret/x");
    assert_eq!(status_of(head("team/x").await), 200, "HEAD team/x");
    let get = s3.get_object().bucket(&bucket).key("secret/x").send().await;
    assert_eq!(status_of(get), 403);
}

/// The storage facts of a write (storage type, stored size, reference hash)
/// depend on the other objects of the folder: a compression oracle. A writer
/// gets them only when no admission rule refuses a key that lies directly in
/// the folder, as for an IAM user that may not read the whole folder.
#[tokio::test]
async fn delta_facts_are_withheld_from_a_folder_with_a_refused_key() {
    let server = TestServer::builder().auth("DFK1", "DFS1").build().await;
    let endpoint = server.endpoint();
    let bucket = server.bucket().to_string();
    let http = server.http();
    let admin = admin_http_client(&endpoint).await;
    apply_admission_yaml(
        &admin,
        &endpoint,
        &format!(
            r#"
admission:
  blocks:
    - name: no-hidden
      match:
        bucket: {bucket}
        path_glob: "secret/hidden*"
      action: deny
"#
        ),
    )
    .await;
    let facts = |r: &reqwest::Response| r.headers().contains_key("x-amz-storage-type");
    let beside = common::put_object(
        &http,
        &endpoint,
        &bucket,
        "secret/ok.txt",
        b"payload".to_vec(),
        "text/plain",
    )
    .await;
    assert!(beside.status().is_success(), "{}", beside.status());
    assert!(
        !facts(&beside),
        "a refused key lies in the folder: no facts"
    );
    let elsewhere = common::put_object(
        &http,
        &endpoint,
        &bucket,
        "team/ok.txt",
        b"payload".to_vec(),
        "text/plain",
    )
    .await;
    assert!(elsewhere.status().is_success());
    assert!(
        facts(&elsewhere),
        "no refused key in the folder: facts kept"
    );
    // A sibling folder that no rule reaches keeps them too.
    let sibling = common::put_object(
        &http,
        &endpoint,
        &bucket,
        "secret-docs/ok.txt",
        b"payload".to_vec(),
        "text/plain",
    )
    .await;
    assert!(facts(&sibling));
}

// ═══════════════════════════════════════════════════
// The trace outcome is the answer of the real request (#220)
// ═══════════════════════════════════════════════════

/// `POST /config/trace` with `body`; the answer, which must be 200.
async fn trace_of(
    admin: &reqwest::Client,
    endpoint: &str,
    body: serde_json::Value,
) -> serde_json::Value {
    let r = admin
        .post(format!("{endpoint}/_/api/admin/config/trace"))
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = r.status();
    let text = r.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "trace {body}: {text}");
    serde_json::from_str(&text).unwrap()
}

/// The status of a real request with no signature.
async fn real_status(
    method: reqwest::Method,
    url: String,
    headers: &[(&str, &str)],
    body: Option<reqwest::multipart::Form>,
) -> u16 {
    let method_has_body = method == reqwest::Method::PUT;
    let mut req = reqwest::Client::new().request(method, url);
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    if let Some(form) = body {
        req = req.multipart(form);
    } else if method_has_body {
        req = req.body("x");
    }
    req.send().await.unwrap().status().as_u16()
}

/// The trace answers what the real request gets: the status it names, or,
/// with no status, the S3 operation, which answers 2xx here.
fn assert_outcome_is(trace: &serde_json::Value, real: u16, what: &str) {
    let outcome = &trace["outcome"];
    if outcome["status"].is_null() {
        assert_eq!(
            outcome["stage"], "operation",
            "{what}: real {real}, trace {trace}"
        );
        assert!(
            (200..300).contains(&real),
            "{what}: real {real}, trace {trace}"
        );
    } else {
        assert_eq!(outcome["status"], real, "{what}: trace {trace}");
    }
}

/// T2: the anonymous principal runs only GetObject, HeadObject and the two
/// LISTs (the s3s access hook), and a public prefix grants a LIST only
/// inside it (`list_decision`). The trace answers what live answers.
#[tokio::test]
async fn trace_outcome_is_the_final_anonymous_verdict() {
    let server = TestServer::builder()
        .bucket("releases")
        .auth("T2ADMINK", "T2ADMINS")
        .bucket_policy("releases", "public_prefixes: [\"pub/\"]")
        .build()
        .await;
    let endpoint = server.endpoint();
    common::put_object(
        &server.http(),
        &endpoint,
        "releases",
        "pub/a.txt",
        b"x".to_vec(),
        "text/plain",
    )
    .await;
    let admin = admin_http_client(&endpoint).await;
    for (method, path, query) in [
        ("HEAD", "/releases", ""),
        ("GET", "/releases", "location"),
        ("GET", "/releases", "versions"),
        ("GET", "/releases/pub/a.txt", "acl"),
        ("GET", "/releases", "list-type=2"),
        ("GET", "/releases", ""),
        ("GET", "/releases/pub/a.txt", ""),
        ("GET", "/releases", "list-type=2&prefix=pub/"),
    ] {
        let trace = trace_of(
            &admin,
            &endpoint,
            json!({ "method": method, "path": path, "query": query }),
        )
        .await;
        let url = if query.is_empty() {
            format!("{endpoint}{path}")
        } else {
            format!("{endpoint}{path}?{query}")
        };
        let real = real_status(method.parse().unwrap(), url, &[], None).await;
        assert_outcome_is(&trace, real, &format!("{method} {path}?{query}"));
    }
}

/// T3: under open access the proxy checks no signature and no user rule;
/// the trace reads the mode from the server.
#[tokio::test]
async fn trace_outcome_follows_open_access() {
    let server = TestServer::builder().open_access().build().await;
    let endpoint = server.endpoint();
    let bucket = server.bucket().to_string();
    common::put_object(
        &reqwest::Client::new(),
        &endpoint,
        &bucket,
        "a.txt",
        b"x".to_vec(),
        "text/plain",
    )
    .await;
    let admin = admin_http_client(&endpoint).await;
    for (method, path) in [
        ("GET", format!("/{bucket}/a.txt")),
        ("HEAD", format!("/{bucket}/a.txt")),
        ("PUT", format!("/{bucket}/b.txt")),
        ("GET", format!("/{bucket}")),
    ] {
        let trace = trace_of(&admin, &endpoint, json!({ "method": method, "path": path })).await;
        let real = real_status(
            method.parse().unwrap(),
            format!("{endpoint}{path}"),
            &[],
            None,
        )
        .await;
        assert_outcome_is(&trace, real, &format!("{method} {path}"));
    }
    // The same request under bootstrap credentials is refused at the signature.
    let signed = TestServer::builder().auth("T3K", "T3S").build().await;
    let endpoint = signed.endpoint();
    let bucket = signed.bucket().to_string();
    let admin = admin_http_client(&endpoint).await;
    let path = format!("/{bucket}/a.txt");
    let trace = trace_of(&admin, &endpoint, json!({ "method": "GET", "path": path })).await;
    let real = real_status(reqwest::Method::GET, format!("{endpoint}{path}"), &[], None).await;
    assert_eq!(real, 403);
    assert_outcome_is(&trace, real, "unsigned GET under bootstrap credentials");
}

/// T4: the CORS layer answers every OPTIONS before the admission rules.
#[tokio::test]
async fn trace_outcome_of_options_is_the_cors_answer() {
    let server = TestServer::builder().auth("T4K", "T4S").build().await;
    let endpoint = server.endpoint();
    let bucket = server.bucket().to_string();
    let admin = admin_http_client(&endpoint).await;
    apply_admission_yaml(
        &admin,
        &endpoint,
        "admission:\n  blocks:\n    - name: deny-all\n      match: {}\n      action: deny\n",
    )
    .await;
    let path = format!("/{bucket}/k");
    for method in ["OPTIONS", "GET"] {
        let trace = trace_of(&admin, &endpoint, json!({ "method": method, "path": path })).await;
        let real = real_status(
            method.parse().unwrap(),
            format!("{endpoint}{path}"),
            &[
                ("origin", "https://example.com"),
                ("access-control-request-method", "GET"),
            ],
            None,
        )
        .await;
        assert_outcome_is(&trace, real, method);
    }
}

fn upload_form(key: &str) -> reqwest::multipart::Form {
    reqwest::multipart::Form::new()
        .text("key", key.to_string())
        .part(
            "file",
            reqwest::multipart::Part::bytes(b"payload".to_vec())
                .file_name("f.txt")
                .mime_str("text/plain")
                .unwrap(),
        )
}

/// T5: a browser form upload is judged by the form handler on the key of
/// the form, not as a write on key "" of the request line; a signed
/// multipart POST is refused before any rule.
#[tokio::test]
async fn trace_outcome_of_a_form_upload_is_the_form_handler_answer() {
    let server = TestServer::builder().open_access().build().await;
    let endpoint = server.endpoint();
    let bucket = server.bucket().to_string();
    let admin = admin_http_client(&endpoint).await;
    apply_admission_yaml(
        &admin,
        &endpoint,
        &format!(
            "admission:\n  blocks:\n    - name: no-secret\n      match:\n        bucket: {bucket}\n        path_glob: \"secret/*\"\n      action: deny\n"
        ),
    )
    .await;
    let path = format!("/{bucket}");
    let form_type = "multipart/form-data; boundary=x";
    for key in ["ok.txt", "secret/x.txt"] {
        let trace = trace_of(
            &admin,
            &endpoint,
            json!({ "method": "POST", "path": path, "headers": { "content-type": form_type, "content-length": "400" }, "form_key": key }),
        )
        .await;
        let real = real_status(
            reqwest::Method::POST,
            format!("{endpoint}{path}"),
            &[],
            Some(upload_form(key)),
        )
        .await;
        assert_outcome_is(&trace, real, key);
    }
    // A multipart POST with an Authorization header is no form upload: 400.
    let auth = "AWS4-HMAC-SHA256 Credential=AK/20260101/us-east-1/s3/aws4_request, SignedHeaders=host, Signature=00";
    let trace = trace_of(
        &admin,
        &endpoint,
        json!({ "method": "POST", "path": path, "headers": { "content-type": form_type, "authorization": auth } }),
    )
    .await;
    let real = real_status(
        reqwest::Method::POST,
        format!("{endpoint}{path}"),
        &[("authorization", auth)],
        Some(upload_form("ok.txt")),
    )
    .await;
    assert_eq!(real, 400);
    assert_outcome_is(&trace, real, "signed multipart POST");
    // Under bootstrap credentials a form with no signature fields is refused.
    let signed = TestServer::builder().auth("T5K", "T5S").build().await;
    let endpoint = signed.endpoint();
    let path = format!("/{}", signed.bucket());
    let admin = admin_http_client(&endpoint).await;
    let trace = trace_of(
        &admin,
        &endpoint,
        json!({ "method": "POST", "path": path, "headers": { "content-type": form_type, "content-length": "400" }, "form_key": "ok.txt" }),
    )
    .await;
    let real = real_status(
        reqwest::Method::POST,
        format!("{endpoint}{path}"),
        &[],
        Some(upload_form("ok.txt")),
    )
    .await;
    assert_eq!(real, 403);
    assert_outcome_is(&trace, real, "unsigned form under bootstrap credentials");
}

/// The trace judges a form upload by the same checks as the live handler, in
/// its order: the declared length (411, too large), the boundary, then the key.
#[tokio::test]
async fn trace_of_a_form_upload_judges_the_length_and_the_key_like_live() {
    let server = TestServer::builder()
        .open_access()
        .max_object_size(1000)
        .build()
        .await;
    let endpoint = server.endpoint();
    let path = format!("/{}", server.bucket());
    let admin = admin_http_client(&endpoint).await;
    let form_type = "multipart/form-data; boundary=x";
    let url = format!("{endpoint}{path}");

    // No Content-Length.
    let trace = trace_of(
        &admin,
        &endpoint,
        json!({ "method": "POST", "path": path, "headers": { "content-type": form_type }, "form_key": "ok.txt" }),
    )
    .await;
    // Raw requests: the handler refuses on the declared length before it
    // reads a byte, so the body need not be sent.
    let raw = |extra: &'static str| {
        let addr = endpoint.trim_start_matches("http://").to_string();
        let request = format!(
            "POST {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: {form_type}\r\n{extra}Connection: close\r\n\r\n"
        );
        async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut sock = tokio::net::TcpStream::connect(&addr).await.unwrap();
            sock.write_all(request.as_bytes()).await.unwrap();
            let mut answer = String::new();
            sock.read_to_string(&mut answer).await.unwrap();
            answer
                .split_whitespace()
                .nth(1)
                .unwrap()
                .parse::<u16>()
                .unwrap()
        }
    };
    let real = raw("").await;
    assert_eq!(real, 411, "live: no Content-Length");
    assert_outcome_is(&trace, real, "no Content-Length");

    // A form longer than the largest object plus the form overhead (4 MiB).
    let big = 5 * 1024 * 1024;
    let trace = trace_of(
        &admin,
        &endpoint,
        json!({ "method": "POST", "path": path, "headers": { "content-type": form_type, "content-length": big.to_string() }, "form_key": "ok.txt" }),
    )
    .await;
    let real = raw("Content-Length: 5242880\r\n").await;
    assert!(
        (400..500).contains(&real) && real != 411,
        "live: too large, got {real}"
    );
    assert_outcome_is(&trace, real, "form over the largest object");

    // A key of the reserved space is refused before the file is read.
    let trace = trace_of(
        &admin,
        &endpoint,
        json!({ "method": "POST", "path": path, "headers": { "content-type": form_type, "content-length": "400" }, "form_key": ".dg/x.txt" }),
    )
    .await;
    let real = real_status(
        reqwest::Method::POST,
        url.clone(),
        &[],
        Some(upload_form(".dg/x.txt")),
    )
    .await;
    assert!(real >= 400, "live: reserved key, got {real}");
    assert_outcome_is(&trace, real, "key under .dg/");

    // Control: a small form with a plain key reaches the operation in both.
    let trace = trace_of(
        &admin,
        &endpoint,
        json!({ "method": "POST", "path": path, "headers": { "content-type": form_type, "content-length": "400" }, "form_key": "ok.txt" }),
    )
    .await;
    let real = real_status(reqwest::Method::POST, url, &[], Some(upload_form("ok.txt"))).await;
    assert_outcome_is(&trace, real, "plain form");
}

/// The trace endpoint refuses what it cannot judge as the live path does:
/// `user_id` with credentials of the request, and a `form_key` that still
/// holds the `${filename}` token (live fills it in before the key check).
#[tokio::test]
async fn trace_refuses_inputs_it_cannot_judge_like_live() {
    let server = TestServer::builder().auth("T5BK", "T5BS").build().await;
    let endpoint = server.endpoint();
    let admin = admin_http_client(&endpoint).await;
    let created = admin
        .post(format!("{endpoint}/_/api/admin/users"))
        .json(&json!({ "name": "t5b", "permissions": [{ "actions": ["*"], "resources": ["*"] }] }))
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    let id = created.json::<serde_json::Value>().await.unwrap()["id"].clone();
    let post = |body: serde_json::Value| {
        let admin = admin.clone();
        let url = format!("{endpoint}/_/api/admin/config/trace");
        async move { admin.post(url).json(&body).send().await.unwrap().status() }
    };
    let path = format!("/{}/k", server.bucket());
    // Control: the same user_id with no credentials is judged.
    assert_eq!(
        post(json!({ "method": "GET", "path": path, "user_id": id })).await,
        StatusCode::OK
    );
    let presigned = "X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=AK%2F20260101%2Fus-east-1%2Fs3%2Faws4_request&X-Amz-Signature=00";
    assert_eq!(
        post(json!({ "method": "GET", "path": path, "query": presigned, "user_id": id })).await,
        StatusCode::BAD_REQUEST,
        "user_id + presigned query"
    );
    let auth = "AWS4-HMAC-SHA256 Credential=AK/20260101/us-east-1/s3/aws4_request, SignedHeaders=host, Signature=00";
    assert_eq!(
        post(json!({ "method": "GET", "path": path, "headers": { "authorization": auth }, "user_id": id })).await,
        StatusCode::BAD_REQUEST,
        "user_id + Authorization"
    );
    let form = json!({ "content-type": "multipart/form-data; boundary=x" });
    let form_path = format!("/{}", server.bucket());
    assert_eq!(
        post(json!({ "method": "POST", "path": form_path, "headers": form, "form_key": "up/${filename}" })).await,
        StatusCode::BAD_REQUEST,
        "form_key with the filename token"
    );
    assert_eq!(
        post(
            json!({ "method": "POST", "path": form_path, "headers": form, "form_key": "up/f.txt" })
        )
        .await,
        StatusCode::OK
    );
}

/// T6: a real request always has a client address; so has the trace: the
/// one given, else the caller's.
#[tokio::test]
async fn trace_always_has_a_client_address() {
    let server = TestServer::builder().auth("T6K", "T6S").build().await;
    let endpoint = server.endpoint();
    let admin = admin_http_client(&endpoint).await;
    let trace = trace_of(
        &admin,
        &endpoint,
        json!({ "method": "GET", "path": "/b/k" }),
    )
    .await;
    assert_eq!(trace["resolved"]["source_ip"], "127.0.0.1", "{trace}");
    let trace = trace_of(
        &admin,
        &endpoint,
        json!({ "method": "GET", "path": "/b/k", "source_ip": "203.0.113.5" }),
    )
    .await;
    assert_eq!(trace["resolved"]["source_ip"], "203.0.113.5", "{trace}");
}

/// T8: `authenticated` is what live derives: an Authorization header or a
/// presigned query. The body cannot claim it.
#[tokio::test]
async fn trace_derives_authenticated_from_the_request() {
    let server = TestServer::builder().auth("T8K", "T8S").build().await;
    let endpoint = server.endpoint();
    let admin = admin_http_client(&endpoint).await;
    let trace = trace_of(
        &admin,
        &endpoint,
        json!({ "method": "GET", "path": "/b/k", "headers": { "authorization": "AWS4-HMAC-SHA256 Credential=x" } }),
    )
    .await;
    assert_eq!(trace["resolved"]["authenticated"], true, "{trace}");
    let trace = trace_of(
        &admin,
        &endpoint,
        json!({ "method": "GET", "path": "/b/k", "query": "X-Amz-Signature=ab" }),
    )
    .await;
    assert_eq!(trace["resolved"]["authenticated"], true, "{trace}");
    let r = admin
        .post(format!("{endpoint}/_/api/admin/config/trace"))
        .json(&json!({ "method": "GET", "path": "/b/k", "authenticated": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        r.status(),
        StatusCode::BAD_REQUEST,
        "the body claimed a signature"
    );
}

/// T9: the `HEAD /` probe and the input limits answer before the rules.
#[tokio::test]
async fn trace_outcome_of_the_probe_and_the_input_limits() {
    let server = TestServer::builder().auth("T9K", "T9S").build().await;
    let endpoint = server.endpoint();
    let bucket = server.bucket().to_string();
    let admin = admin_http_client(&endpoint).await;
    let long = "k".repeat(1025);
    for (method, path) in [
        ("HEAD", "/".to_string()),
        ("GET", format!("/{bucket}/{long}")),
    ] {
        let trace = trace_of(&admin, &endpoint, json!({ "method": method, "path": path })).await;
        let real = real_status(
            method.parse().unwrap(),
            format!("{endpoint}{path}"),
            &[],
            None,
        )
        .await;
        assert_outcome_is(
            &trace,
            real,
            &format!("{method} {}", &path[..path.len().min(40)]),
        );
    }
}

/// The body of an anonymous request.
async fn anonymous_body(url: String) -> String {
    reqwest::Client::new()
        .get(url)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap()
}

/// A listing ignores `reject` rules: a `reject` rule in front of a globbed `allow-anonymous` rule shows no more keys
/// to an anonymous listing (ListObjects v1 and v2, with and without a delimiter).
#[tokio::test]
async fn an_added_reject_rule_shows_no_more_keys_to_an_anonymous_listing() {
    let server = TestServer::builder().auth("RVK1", "RVS1").build().await;
    let endpoint = server.endpoint();
    let bucket = server.bucket().to_string();
    let s3 = server.s3_client().await;
    put_keys(&s3, &bucket, &["app.zip", "notes/plan.txt"]).await;
    let admin = admin_http_client(&endpoint).await;
    apply_admission_yaml(
        &admin,
        &endpoint,
        &format!(
            r#"
admission:
  blocks:
    - name: maint
      match: {{ bucket: {bucket}, path_glob: "notes/**" }}
      action: {{ type: reject, status: 503 }}
    - name: public-zips
      match: {{ method: [GET, HEAD], bucket: {bucket}, path_glob: "*.zip" }}
      action: allow-anonymous
"#
        ),
    )
    .await;
    for query in [
        "list-type=2",
        "list-type=2&delimiter=%2F",
        "",
        "delimiter=%2F",
    ] {
        let body = anonymous_body(format!("{endpoint}/{bucket}?{query}")).await;
        assert!(body.contains("app.zip"), "{query}: {body}");
        assert!(!body.contains("notes/"), "{query}: {body}");
    }
}

/// An added `reject` rule, also in front of a globbed `allow-anonymous` rule, asks no open-access confirmation.
#[tokio::test]
async fn an_added_reject_rule_asks_no_open_access_confirmation() {
    let server = TestServer::builder().auth("RWK1", "RWS1").build().await;
    let endpoint = server.endpoint();
    let bucket = server.bucket().to_string();
    let admin = admin_http_client(&endpoint).await;
    let allow = json!({ "name": "public-zips", "match": { "method": ["GET", "HEAD"], "bucket": bucket, "path_glob": "*.zip" }, "action": "allow-anonymous" });
    let reject = json!({ "name": "maint", "match": { "bucket": bucket, "path_glob": "notes/**" }, "action": { "type": "reject", "status": 503 } });
    let put = |blocks: serde_json::Value| {
        let admin = admin.clone();
        let url = format!("{endpoint}/_/api/admin/config/section/admission");
        move || {
            admin
                .put(url.clone())
                .json(&json!({ "blocks": blocks.clone() }))
        }
    };
    assert!(common::open_access_confirmed(put(json!([allow])))
        .await
        .status()
        .is_success());
    let added = put(json!([reject, allow]))().send().await.unwrap();
    let status = added.status();
    assert!(
        status.is_success(),
        "{status}: {}",
        added.text().await.unwrap()
    );
}

/// A `reject` rule in front of a `deny` rule shows none of the keys that the `deny` rule hides: ListObjects v1 and
/// v2, a folder name, ListMultipartUploads and the admin object listing of a user.
#[tokio::test]
async fn a_reject_rule_in_front_of_a_deny_rule_hides_what_the_deny_rule_hides() {
    common::expect_server_errors("the reject rule answers 503 by design");
    let server = TestServer::builder().auth("RDK1", "RDS1").build().await;
    let endpoint = server.endpoint();
    let bucket = server.bucket().to_string();
    let s3 = server.s3_client().await;
    put_keys(&s3, &bucket, &["db/a.sql", "db/secret/k.txt"]).await;
    for key in ["db/mp.bin", "db/secret/mp.bin"] {
        s3.create_multipart_upload()
            .bucket(&bucket)
            .key(key)
            .send()
            .await
            .unwrap();
    }
    let admin = admin_http_client(&endpoint).await;
    apply_admission_yaml(
        &admin,
        &endpoint,
        &format!(
            r#"
admission:
  blocks:
    - name: maint
      match: {{ bucket: {bucket}, path_glob: "db/secret/**" }}
      action: {{ type: reject, status: 503 }}
    - name: no-secret
      match: {{ bucket: {bucket}, path_glob: "db/secret/**" }}
      action: deny
"#
        ),
    )
    .await;
    let (keys, _) = listed(&s3, &bucket, "", None).await;
    assert_eq!(keys, vec!["db/a.sql".to_string()], "ListObjectsV2");
    let (keys, folders) = listed(&s3, &bucket, "db/", Some("/")).await;
    assert_eq!(keys, vec!["db/a.sql".to_string()]);
    assert!(folders.is_empty(), "folder name: {folders:?}");
    let v1 = s3.list_objects().bucket(&bucket).send().await.unwrap();
    let v1: Vec<&str> = v1.contents().iter().filter_map(|o| o.key()).collect();
    assert_eq!(v1, vec!["db/a.sql"], "ListObjects");
    let uploads = s3
        .list_multipart_uploads()
        .bucket(&bucket)
        .send()
        .await
        .unwrap();
    let uploads: Vec<&str> = uploads.uploads().iter().filter_map(|u| u.key()).collect();
    assert_eq!(uploads, vec!["db/mp.bin"], "ListMultipartUploads");
    // The reject decides the key itself: it comes first.
    let get = s3
        .get_object()
        .bucket(&bucket)
        .key("db/secret/k.txt")
        .send()
        .await;
    assert_eq!(status_of(get), 503);
    // The admin object listing of a user (an admin session is not held to the rules).
    let user: serde_json::Value = admin
        .post(format!("{endpoint}/_/api/admin/users"))
        .json(&json!({ "name": "dana", "permissions": [{ "actions": ["read", "list"], "resources": ["*"] }] }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let dana = reqwest::Client::builder()
        .cookie_store(true)
        .no_proxy()
        .build()
        .unwrap();
    let login = dana
        .post(format!("{endpoint}/_/api/admin/session/browser-connect"))
        .json(&json!({
            "access_key_id": user["access_key_id"],
            "secret_access_key": user["secret_access_key"],
            "endpoint": endpoint,
            "bucket": "",
            "region": "us-east-1",
        }))
        .send()
        .await
        .unwrap();
    assert!(login.status().is_success(), "{}", login.status());
    let browse: serde_json::Value = dana
        .get(format!(
            "{endpoint}/_/api/admin/objects/list?bucket={bucket}&prefix=db/"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        browse["keys"],
        json!(["db/a.sql"]),
        "admin listing: {browse}"
    );
    let search: serde_json::Value = dana
        .get(format!("{endpoint}/_/api/admin/objects/search"))
        .query(&[("bucket", bucket.as_str()), ("prefix", "db/"), ("q", ".")])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let found: Vec<&str> = search["matches"]
        .as_array()
        .expect("matches")
        .iter()
        .filter_map(|m| m["key"].as_str())
        .collect();
    assert_eq!(found, vec!["db/a.sql"], "object search: {search}");
    assert_eq!(search["complete"], true, "{search}");
}

/// An anonymous listing that an operator `allow-anonymous` rule admits hides the keys that a `continue` rule
/// matches, with or without a refusing rule for another bucket.
#[tokio::test]
async fn an_anonymous_listing_hides_continue_keys_without_any_refusing_rule() {
    let server = TestServer::builder().auth("RCK1", "RCS1").build().await;
    let endpoint = server.endpoint();
    let bucket = server.bucket().to_string();
    let s3 = server.s3_client().await;
    put_keys(&s3, &bucket, &["a.txt", "db/x.txt"]).await;
    let admin = admin_http_client(&endpoint).await;
    let base = format!(
        r#"
admission:
  blocks:
    - name: hide-db
      match: {{ bucket: {bucket}, path_glob: "db/**" }}
      action: continue
    - name: pub
      match: {{ method: [GET, HEAD], bucket: {bucket} }}
      action: allow-anonymous
"#
    );
    let elsewhere = r#"    - name: elsewhere
      match: { bucket: other-bucket, path_glob: "x/**" }
      action: { type: reject, status: 503 }
"#;
    for yaml in [format!("{base}{elsewhere}"), base.clone()] {
        apply_admission_yaml(&admin, &endpoint, &yaml).await;
        for query in ["list-type=2", "list-type=2&delimiter=%2F"] {
            let body = anonymous_body(format!("{endpoint}/{bucket}?{query}")).await;
            assert!(body.contains("a.txt"), "{query}: {body}");
            assert!(!body.contains("db/"), "{yaml}\n{query}: {body}");
        }
    }
}

/// The anonymous listing of a public prefix: a `reject` rule in front of a `deny` rule shows none of the keys that
/// the `deny` rule hides.
#[tokio::test]
async fn a_public_prefix_listing_ignores_a_reject_rule_in_front_of_a_deny_rule() {
    common::expect_server_errors("the reject rule answers 503 by design");
    let server = TestServer::builder()
        .bucket("releases")
        .auth("RPK1", "RPS1")
        .bucket_policy("releases", "public_prefixes: [\"pub/\"]")
        .build()
        .await;
    let endpoint = server.endpoint();
    let s3 = server.s3_client().await;
    put_keys(
        &s3,
        "releases",
        &["pub/a.txt", "pub/x/b.txt", "pub/x/secret/k.txt"],
    )
    .await;
    let admin = admin_http_client(&endpoint).await;
    apply_admission_yaml(
        &admin,
        &endpoint,
        r#"
admission:
  blocks:
    - name: maint
      match: { bucket: releases, path_glob: "pub/x/**" }
      action: { type: reject, status: 503 }
    - name: no-secret
      match: { bucket: releases, path_glob: "pub/x/secret/**" }
      action: deny
"#,
    )
    .await;
    let body = anonymous_body(format!("{endpoint}/releases?list-type=2&prefix=pub/")).await;
    assert!(
        body.contains("pub/a.txt") && body.contains("pub/x/b.txt"),
        "{body}"
    );
    assert!(!body.contains("secret"), "{body}");
    // A LIST wholly inside the reject rule answers its status.
    let refused = reqwest::Client::new()
        .get(format!("{endpoint}/releases?list-type=2&prefix=pub/x/"))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status().as_u16(), 503);
}

/// A `continue` rule that names only `HEAD` does not decide what an anonymous listing shows: the listing shows what
/// a GET of each key gets, so a public bucket keeps its listing.
#[tokio::test]
async fn a_head_only_continue_rule_keeps_a_public_bucket_listing() {
    let server = TestServer::builder().auth("RHK1", "RHS1").build().await;
    let endpoint = server.endpoint();
    let bucket = server.bucket().to_string();
    let s3 = server.s3_client().await;
    put_keys(&s3, &bucket, &["a.txt", "d/b.txt"]).await;
    let admin = admin_http_client(&endpoint).await;
    apply_admission_yaml(
        &admin,
        &endpoint,
        &format!(
            r#"
admission:
  blocks:
    - name: head-only
      match: {{ method: [HEAD] }}
      action: continue
    - name: pub
      match: {{ method: [GET, HEAD], bucket: {bucket} }}
      action: allow-anonymous
"#
        ),
    )
    .await;
    let body = anonymous_body(format!("{endpoint}/{bucket}?list-type=2")).await;
    assert!(body.contains("a.txt") && body.contains("d/b.txt"), "{body}");
    let body = anonymous_body(format!("{endpoint}/{bucket}?list-type=2&delimiter=%2F")).await;
    assert!(
        body.contains("a.txt") && body.contains("<Prefix>d/</Prefix>"),
        "{body}"
    );
    let get = reqwest::Client::new()
        .get(format!("{endpoint}/{bucket}/a.txt"))
        .send()
        .await
        .unwrap();
    assert_eq!(get.status().as_u16(), 200);
}

/// A chain with no bucket, glob or method on its deny block still refuses a
/// copy whose source a GET may not read; nothing lands at the destination.
#[tokio::test]
async fn a_copy_needs_the_chain_to_admit_a_get_of_its_source() {
    let server = TestServer::builder().auth("RRK1", "RRS1").build().await;
    let endpoint = server.endpoint();
    let bucket = server.bucket().to_string();
    let s3 = server.s3_client().await;
    put_keys(&s3, &bucket, &["src/a.txt"]).await;
    let admin = admin_http_client(&endpoint).await;
    apply_admission_yaml(
        &admin,
        &endpoint,
        r#"
admission:
  blocks:
    - name: puts-only
      match:
        method: [PUT]
      action: continue
    - name: rest
      match: {}
      action: deny
"#,
    )
    .await;
    assert_eq!(
        status_of(
            s3.get_object()
                .bucket(&bucket)
                .key("src/a.txt")
                .send()
                .await
        ),
        403,
        "control: a GET of the source is refused"
    );
    let copy = s3
        .copy_object()
        .bucket(&bucket)
        .key("dst/a.txt")
        .copy_source(format!("{bucket}/src/a.txt"))
        .send()
        .await;
    assert_eq!(
        status_of(copy),
        403,
        "the copy must be refused as its GET is"
    );
    apply_admission_yaml(&admin, &endpoint, "admission:\n  blocks: []\n").await;
    assert_eq!(
        status_of(
            s3.head_object()
                .bucket(&bucket)
                .key("dst/a.txt")
                .send()
                .await
        ),
        404,
        "nothing lands at the destination"
    );
}
