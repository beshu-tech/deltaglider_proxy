// SPDX-License-Identifier: BUSL-1.1

//! Integration coverage for the replication parity audit: the `verify` job
//! kind (`POST /_/api/admin/jobs {kind: verify}`) and the rule's view of it
//! (`GET /_/api/admin/jobs/replication:<rule>/verify`).
//!
//! TIGHT by design — the verdict truth table is exhaustively covered by
//! the pure tests in `src/replication/parity.rs`. This exercises only the
//! request-pipeline seam: replicate N → verify in_sync, then mutate the
//! destination out-of-band (relative to replication) into each unhappy
//! state and assert the count flips.
//!
//! Uses `.bin` passthrough objects so no delta seeding (xdelta3) is
//! involved — sha256 parity is the dominant verifier here.

use crate::common;

use aws_sdk_s3::primitives::ByteStream;
use common::{admin_http_client, minio_endpoint_url, wait_for_run, TestServer, MINIO_BUCKET};
use serde_json::Value;

// Replication rule + a lifecycle rule (the latter only to assert that a
// verify names a replication rule). One fragment because
// `extra_yaml_storage_section` is single-valued.
const PARITY_RULE_YAML: &str = "
replication:
  enabled: true
  tick_interval: \"30s\"
  rules:
    - name: parity-a-to-b
      enabled: true
      source:
        bucket: parity-src
        prefix: \"\"
      destination:
        bucket: parity-dst
        prefix: \"\"
      interval: \"1h\"
      batch_size: 100
lifecycle:
  enabled: true
  tick_interval: \"30s\"
  rules:
    - name: lc-expire
      enabled: true
      bucket: parity-src
      prefix: \"\"
      expire_after: \"30d\"
";

async fn parity_version(client: &reqwest::Client, endpoint: &str) -> u64 {
    common::get_version(client, endpoint, "parity").await
}

/// `POST /jobs {kind: verify}` for `rule` (scope `all` when `None`).
async fn start_verify(
    admin: &reqwest::Client,
    endpoint: &str,
    rule: &str,
    scope: Option<&str>,
) -> reqwest::Response {
    let mut params = serde_json::json!({ "rule": rule });
    if let Some(scope) = scope {
        params["scope"] = scope.into();
    }
    admin
        .post(format!("{endpoint}/_/api/admin/jobs"))
        .json(&serde_json::json!({ "kind": "verify", "params": params }))
        .send()
        .await
        .expect("verify start")
}

/// The rule's verify view (`GET /jobs/replication:<rule>/verify`).
async fn verify_view(admin: &reqwest::Client, endpoint: &str, rule: &str) -> Value {
    admin
        .get(format!(
            "{endpoint}/_/api/admin/jobs/replication:{rule}/verify"
        ))
        .send()
        .await
        .expect("verify GET")
        .json()
        .await
        .unwrap()
}

async fn verify(admin: &reqwest::Client, endpoint: &str) -> Value {
    verify_rule(admin, endpoint, "parity-a-to-b").await
}

/// Start a verify of `rule`, wait for its run to settle (the `parity`
/// settle counter) and return the kept `outcome`.
async fn verify_rule(admin: &reqwest::Client, endpoint: &str, rule: &str) -> Value {
    // The versions route is public: the barrier needs no session.
    let barrier = reqwest::Client::new();
    let before = parity_version(&barrier, endpoint).await;
    let resp = start_verify(admin, endpoint, rule, None).await;
    assert_eq!(resp.status().as_u16(), 202, "verify start");
    let start: Value = resp.json().await.expect("verify start body");
    let job_id = start["job_id"].as_i64().expect("job_id");
    assert_eq!(start["id"], format!("maintenance:{job_id}"), "{start}");
    for _ in 0..300 {
        if parity_version(&barrier, endpoint).await > before {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let s = verify_view(admin, endpoint, rule).await;
    assert_eq!(s["job_id"].as_i64(), Some(job_id), "{s}");
    match s.get("status").and_then(|v| v.as_str()) {
        Some("completed") => s.get("outcome").cloned().expect("completed has outcome"),
        Some("failed") => panic!("parity audit failed: {:?}", s.get("error")),
        other => panic!("parity audit did not complete; status={other:?}: {s}"),
    }
}

#[tokio::test]
async fn test_parity_audit_lifecycle() {
    const N: i64 = 4;

    let server = TestServer::builder()
        .auth("bootstrap_key", "bootstrap_secret")
        .extra_yaml_storage_section(PARITY_RULE_YAML)
        .build()
        .await;

    let client = server.s3_client().await;
    for b in ["parity-src", "parity-dst"] {
        client.create_bucket().bucket(b).send().await.ok();
    }

    // Seed N passthrough objects on source.
    for i in 0..N {
        client
            .put_object()
            .bucket("parity-src")
            .key(format!("obj-{i}.bin"))
            .body(ByteStream::from(format!("payload-{i}").into_bytes()))
            .send()
            .await
            .expect("seed source object");
    }

    let admin = admin_http_client(&server.endpoint()).await;

    // Replicate. run-now is fire-and-forget (202); poll the settled run.
    let resp = admin
        .post(format!(
            "{}/_/api/admin/jobs/replication:parity-a-to-b/run-now",
            server.endpoint()
        ))
        .send()
        .await
        .expect("run-now");
    assert_eq!(resp.status().as_u16(), 202);
    let run = wait_for_run(&admin, &server.endpoint(), "parity-a-to-b").await;
    assert_eq!(run["status"].as_str(), Some("completed"), "{run}");
    assert_eq!(run["objects_processed"].as_i64(), Some(N), "{run}");

    // 1. Fully in sync.
    let out = verify(&admin, &server.endpoint()).await;
    assert_eq!(
        out["in_sync"].as_bool(),
        Some(true),
        "expected in_sync: {out}"
    );
    assert_eq!(out["matched"].as_u64(), Some(N as u64), "{out}");
    assert_eq!(out["missing_on_dest"].as_u64(), Some(0), "{out}");
    assert_eq!(out["orphan_on_dest"].as_u64(), Some(0), "{out}");
    assert_eq!(out["checksum_mismatch"].as_u64(), Some(0), "{out}");
    assert_eq!(out["truncated"].as_bool(), Some(false), "{out}");
    // Plaintext filesystem both sides + same compression → PureMirror path
    // (stored size+etag from the lite list, no HEAD burst).
    assert_eq!(out["regime"].as_str(), Some("pure_mirror"), "{out}");
    assert_eq!(
        out["verdict_summary"].as_str(),
        Some("All 4 objects are present and verified identical."),
        "{out}"
    );

    // 2. Delete one dest object out-of-band → missing_on_dest == 1.
    client
        .delete_object()
        .bucket("parity-dst")
        .key("obj-0.bin")
        .send()
        .await
        .expect("delete dest object");
    let out = verify(&admin, &server.endpoint()).await;
    assert_eq!(out["missing_on_dest"].as_u64(), Some(1), "{out}");
    assert_eq!(out["in_sync"].as_bool(), Some(false), "{out}");
    assert_eq!(
        out["missing_samples"][0]["key"].as_str(),
        Some("obj-0.bin"),
        "{out}"
    );

    // 3. Add an extra object directly to the dest prefix → orphan_on_dest == 1
    //    (and the deleted obj-0 still counts as missing).
    client
        .put_object()
        .bucket("parity-dst")
        .key("extra.bin")
        .body(ByteStream::from(b"i am foreign".to_vec()))
        .send()
        .await
        .expect("put orphan dest object");
    let out = verify(&admin, &server.endpoint()).await;
    assert_eq!(out["orphan_on_dest"].as_u64(), Some(1), "{out}");
    assert_eq!(
        out["orphan_samples"][0]["key"].as_str(),
        Some("extra.bin"),
        "{out}"
    );
    assert_eq!(out["in_sync"].as_bool(), Some(false), "{out}");

    // 4. Overwrite a still-present dest object with different bytes →
    //    different sha256 → checksum_mismatch == 1.
    client
        .put_object()
        .bucket("parity-dst")
        .key("obj-1.bin")
        .body(ByteStream::from(b"TAMPERED DIFFERENT BYTES".to_vec()))
        .send()
        .await
        .expect("overwrite dest object");
    let out = verify(&admin, &server.endpoint()).await;
    assert_eq!(out["checksum_mismatch"].as_u64(), Some(1), "{out}");
    assert_eq!(
        out["mismatch_samples"][0]["key"].as_str(),
        Some("obj-1.bin"),
        "{out}"
    );
    assert_eq!(out["in_sync"].as_bool(), Some(false), "{out}");

    // 5. A verify names a replication rule: a lifecycle rule is not one (404).
    let lc = start_verify(&admin, &server.endpoint(), "lc-expire", None).await;
    assert_eq!(lc.status().as_u16(), 404, "lifecycle rules have no verify");
    let lc_view = admin
        .get(format!(
            "{}/_/api/admin/jobs/lifecycle:lc-expire/verify",
            server.endpoint()
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(lc_view.status().as_u16(), 404);

    // 6. The old start and cancel routes are gone.
    for path in ["verify", "verify/cancel"] {
        let old = admin
            .post(format!(
                "{}/_/api/admin/jobs/replication:parity-a-to-b/{path}",
                server.endpoint()
            ))
            .send()
            .await
            .unwrap();
        assert!(
            matches!(old.status().as_u16(), 404 | 405),
            "{path}: {}",
            old.status()
        );
    }

    // 7. Targeted re-check: the last audit read every object, so there is
    //    nothing to re-check (409); an unknown scope is a 400.
    let recheck = start_verify(
        &admin,
        &server.endpoint(),
        "parity-a-to-b",
        Some("unresolved"),
    )
    .await;
    assert_eq!(recheck.status().as_u16(), 409);
    let body = recheck.text().await.unwrap();
    assert!(body.contains("nothing to re-check"), "{body}");
    let bogus = start_verify(
        &admin,
        &server.endpoint(),
        "parity-a-to-b",
        Some("everything"),
    )
    .await;
    assert_eq!(bogus.status().as_u16(), 400);
    let st = verify_view(&admin, &server.endpoint(), "parity-a-to-b").await;
    assert_eq!(
        st["status"].as_str(),
        Some("completed"),
        "a refusal leaves the result"
    );
}

/// On an S3 backend the lite LIST carries no user_metadata, so parity resolves
/// dest facts via HEAD. This plants a rule-copied orphan (source deleted after
/// copy) AND a directly-placed object on the dest, and asserts BOTH are detected
/// as orphans on the Transforming path. Under the faithful-mirror contract both
/// carry the same remediation (`rule_owned_orphan_source_deleted`) regardless of
/// provenance — ownership no longer downgrades one to a "foreign, hands-off"
/// finding.
#[tokio::test]
async fn test_parity_orphan_source_absence_on_s3() {
    skip_unless_minio!();
    let uniq = format!("{}", std::process::id());
    let src = format!("parity-s3-src-{uniq}");
    let dst = format!("parity-s3-dst-{uniq}");
    let rule_yaml = format!(
        "
replication:
  enabled: true
  tick_interval: \"30s\"
  rules:
    - name: parity-s3
      enabled: true
      source: {{ bucket: {src}, prefix: \"\" }}
      destination: {{ bucket: {dst}, prefix: \"\" }}
      interval: \"1h\"
      batch_size: 100
      replicate_deletes: false
"
    );
    let server = TestServer::builder()
        .auth("bootstrap_key", "bootstrap_secret")
        .s3_endpoint(&minio_endpoint_url())
        .bucket(MINIO_BUCKET)
        .extra_yaml_storage_section(&rule_yaml)
        .build()
        .await;
    let client = server.s3_client().await;
    for b in [&src, &dst] {
        client.create_bucket().bucket(b).send().await.ok();
    }

    // Seed 2 source objects and replicate (stamps the provenance marker).
    for i in 0..2 {
        client
            .put_object()
            .bucket(&src)
            .key(format!("obj-{i}.bin"))
            .body(aws_sdk_s3::primitives::ByteStream::from(
                format!("v{i}").into_bytes(),
            ))
            .send()
            .await
            .expect("seed");
    }
    let admin = admin_http_client(&server.endpoint()).await;
    let resp = admin
        .post(format!(
            "{}/_/api/admin/jobs/replication:parity-s3/run-now",
            server.endpoint()
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 202);
    let run = wait_for_run(&admin, &server.endpoint(), "parity-s3").await;
    assert_eq!(run["status"].as_str(), Some("completed"), "{run}");

    // A FOREIGN object placed directly on the dest (no provenance marker).
    client
        .put_object()
        .bucket(&dst)
        .key("foreign.bin")
        .body(aws_sdk_s3::primitives::ByteStream::from(
            b"not ours".to_vec(),
        ))
        .send()
        .await
        .expect("foreign");

    // A rule-OWNED orphan: delete one source object so its replicated copy is
    // now source-less but still carries the provenance marker.
    client
        .delete_object()
        .bucket(&src)
        .key("obj-0.bin")
        .send()
        .await
        .expect("delete source");

    let out = verify_rule(&admin, &server.endpoint(), "parity-s3").await;
    // S3 both sides → lite list is non-authoritative → Transforming path (the
    // orphan-ownership HEAD still runs; the regime split must NOT take the pure
    // shortcut here or ownership would degrade to all-foreign).
    assert_eq!(out["regime"].as_str(), Some("transforming"), "{out}");
    // Both dest-extras are orphans (not on source): the foreign one AND the
    // owned orphan. The KEY assertion is that ownership was HEAD-resolved on
    // S3 (lite has no user_metadata) — the owned orphan is NOT misreported as
    // foreign. Parity exposes the owned/foreign split in the orphan samples.
    assert_eq!(
        out["orphan_on_dest"].as_u64(),
        Some(2),
        "both extras are orphans: {out}"
    );
    // Faithful mirror: BOTH orphans carry the same remediation regardless of
    // provenance — the deleted-source copy AND the directly-placed object are
    // both `rule_owned_orphan_source_deleted`; none are downgraded to foreign.
    let samples = out["orphan_samples"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let reason = |s: &serde_json::Value| {
        s["remediation"]["reason"]
            .as_str()
            .unwrap_or("")
            .to_string()
    };
    let owned = samples
        .iter()
        .filter(|s| reason(s) == "rule_owned_orphan_source_deleted")
        .count();
    let foreign = samples
        .iter()
        .filter(|s| reason(s) == "foreign_orphan")
        .count();
    assert_eq!(
        owned, 2,
        "both dest-extras are source-absent orphans (no foreign downgrade): {out}"
    );
    assert_eq!(foreign, 0, "no orphan is classified as foreign now: {out}");

    // SECOND verify (regression for the verify-swarm's finding #1): the first
    // verify cached logical facts for the dest orphans. A cache HIT must NOT
    // skip the ownership HEAD-overlay — otherwise the rule-owned orphan reverts
    // to the provisional not-owned and is re-misdiagnosed as foreign. On a
    // non-lite-authoritative (S3) dest the fix bypasses the cache for ownership.
    let out2 = verify_rule(&admin, &server.endpoint(), "parity-s3").await;
    let samples2 = out2["orphan_samples"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let owned2 = samples2
        .iter()
        .filter(|s| reason(s) == "rule_owned_orphan_source_deleted")
        .count();
    let foreign2 = samples2
        .iter()
        .filter(|s| reason(s) == "foreign_orphan")
        .count();
    assert_eq!(
        owned2, 2,
        "SECOND verify must STILL see both source-absent orphans (no cache regression): {out2}"
    );
    assert_eq!(
        foreign2, 0,
        "SECOND verify: still no foreign downgrade: {out2}"
    );
}

/// The rule's filters bound a Verify through the whole request path: a
/// destination object outside the include globs is no orphan, and a source
/// object outside them is not missing.
#[tokio::test]
async fn test_parity_audit_follows_the_rule_filters() {
    const RULE: &str = "
replication:
  enabled: true
  tick_interval: \"30s\"
  rules:
    - name: parity-filtered
      enabled: true
      source: { bucket: pf-src, prefix: \"\" }
      destination: { bucket: pf-dst, prefix: \"\" }
      include_globs: [\"keep/**\"]
      interval: \"1h\"
      batch_size: 100
";
    let server = TestServer::builder()
        .auth("bootstrap_key", "bootstrap_secret")
        .extra_yaml_storage_section(RULE)
        .build()
        .await;
    let client = server.s3_client().await;
    for b in ["pf-src", "pf-dst"] {
        client.create_bucket().bucket(b).send().await.ok();
    }
    for key in ["keep/a.bin", "keep/b.bin", "skip/c.bin"] {
        client
            .put_object()
            .bucket("pf-src")
            .key(key)
            .body(ByteStream::from(key.as_bytes().to_vec()))
            .send()
            .await
            .expect("seed source");
    }
    let admin = admin_http_client(&server.endpoint()).await;
    let resp = admin
        .post(format!(
            "{}/_/api/admin/jobs/replication:parity-filtered/run-now",
            server.endpoint()
        ))
        .send()
        .await
        .expect("run-now");
    assert_eq!(resp.status().as_u16(), 202);
    let run = wait_for_run(&admin, &server.endpoint(), "parity-filtered").await;
    assert_eq!(run["status"].as_str(), Some("completed"), "{run}");
    // An object outside the filters on the destination: not the rule's.
    client
        .put_object()
        .bucket("pf-dst")
        .key("other/x.bin")
        .body(ByteStream::from(b"outside".to_vec()))
        .send()
        .await
        .expect("put outside object");

    let out = verify_rule(&admin, &server.endpoint(), "parity-filtered").await;
    assert_eq!(out["in_sync"].as_bool(), Some(true), "{out}");
    assert_eq!(out["matched"].as_u64(), Some(2), "{out}");
    assert_eq!(out["source_objects"].as_u64(), Some(2), "{out}");
    assert_eq!(out["orphan_on_dest"].as_u64(), Some(0), "{out}");
    assert_eq!(out["missing_on_dest"].as_u64(), Some(0), "{out}");
}

/// A verify is a job run: it shows in the runs list under its rule's name,
/// one runs per rule at a time, a cancel stops it like any run, the rule
/// page keeps the last result in view while it runs, and only an admin
/// session starts it.
#[tokio::test]
async fn test_verify_is_a_job_run() {
    let server = TestServer::builder()
        .auth("bootstrap_key", "bootstrap_secret")
        .extra_yaml_storage_section(PARITY_RULE_YAML)
        // Each listing page of a verify waits: the run stays active.
        .env("DGP_TEST_MAINTENANCE_OBJECT_STALL_MS", "1500")
        .build()
        .await;
    let ep = server.endpoint();
    let client = server.s3_client().await;
    for b in ["parity-src", "parity-dst"] {
        client.create_bucket().bucket(b).send().await.ok();
    }
    for i in 0..2 {
        client
            .put_object()
            .bucket("parity-src")
            .key(format!("obj-{i}.bin"))
            .body(ByteStream::from(format!("payload-{i}").into_bytes()))
            .send()
            .await
            .expect("seed source object");
    }
    let admin = admin_http_client(&ep).await;
    let resp = admin
        .post(format!(
            "{ep}/_/api/admin/jobs/replication:parity-a-to-b/run-now"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 202);
    let run = wait_for_run(&admin, &ep, "parity-a-to-b").await;
    assert_eq!(run["status"].as_str(), Some("completed"), "{run}");
    let first = verify(&admin, &ep).await;
    assert_eq!(first["matched"].as_u64(), Some(2), "{first}");

    // A second verify: the rule page shows the last result as previous.
    let resp = start_verify(&admin, &ep, "parity-a-to-b", None).await;
    assert_eq!(resp.status().as_u16(), 202);
    let job_id = resp.json::<Value>().await.unwrap()["job_id"]
        .as_i64()
        .unwrap();
    let view = verify_view(&admin, &ep, "parity-a-to-b").await;
    assert!(
        matches!(view["status"].as_str(), Some("queued" | "running")),
        "{view}"
    );
    assert!(view.get("outcome").is_none(), "{view}");
    assert_eq!(
        view["previous_outcome"]["matched"].as_u64(),
        Some(2),
        "{view}"
    );

    // One active verify per rule.
    let again = start_verify(&admin, &ep, "parity-a-to-b", None).await;
    assert_eq!(again.status().as_u16(), 409);
    assert!(again.text().await.unwrap().contains("already active"));

    // The runs list and the job row name the rule.
    let runs: Value = admin
        .get(format!("{ep}/_/api/admin/jobs/runs?kind=verify"))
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
        vec![
            format!("maintenance:{job_id}"),
            format!("maintenance:{}", job_id - 1)
        ],
        "{runs}"
    );
    let row: Value = admin
        .get(format!("{ep}/_/api/admin/jobs/maintenance:{job_id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(row["kind"], "verify", "{row}");
    assert_eq!(row["name"], "parity-a-to-b", "{row}");
    assert_eq!(row["detail"]["scope"], "all", "{row}");

    // A cancel stops it; the kept result stays the rule's result.
    let cancel = admin
        .post(format!("{ep}/_/api/admin/jobs/maintenance:{job_id}/cancel"))
        .send()
        .await
        .unwrap();
    assert_eq!(cancel.status().as_u16(), 200);
    let mut view = Value::Null;
    for _ in 0..100 {
        view = verify_view(&admin, &ep, "parity-a-to-b").await;
        if view["status"] == "cancelled" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(view["status"], "cancelled", "{view}");
    assert_eq!(view["outcome"]["matched"].as_u64(), Some(2), "{view}");

    // A browser session of a non-admin cannot start one.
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
    let dana: Value = resp.json().await.unwrap();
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
    let refused = start_verify(&lift, &ep, "parity-a-to-b", None).await;
    assert_eq!(refused.status().as_u16(), 403);
    assert!(refused
        .text()
        .await
        .unwrap()
        .contains("admin_session_required"));
    let hidden = lift
        .get(format!(
            "{ep}/_/api/admin/jobs/replication:parity-a-to-b/verify"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(hidden.status().as_u16(), 403);
}
