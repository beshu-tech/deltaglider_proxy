// SPDX-License-Identifier: BUSL-1.1

//! Integration tests for Wave 1 of the admin UI revamp:
//!
//! - `GET  /api/admin/config/section/:name[?format=yaml]`
//! - `PUT  /api/admin/config/section/:name`
//! - `POST /api/admin/config/section/:name/validate`
//! - `GET  /api/admin/config/export?section=<name>`
//! - `GET  /api/admin/config/defaults?section=<name>`
//! - `GET  /api/admin/config/trace?method=&path=&...` (query-param variant)
//!
//! The section endpoints overlap with the document-level APPLY surface
//! tested in `admin_config_test.rs`. Tests here
//! cover only the behaviours unique to the section scope:
//!   * section-specific serialization shape,
//!   * section-body validation errors,
//!   * diff computation (§5.3 of the UI revamp plan),
//!   * dry-run (`/validate`) leaves runtime state unchanged,
//!   * YAML-format response for the UI's per-section Copy-as-YAML button,
//!   * trace GET variant produces identical output to POST.

use crate::common;

use common::{admin_http_client, TestServer};
use reqwest::StatusCode;
use serde_json::json;

// ═══════════════════════════════════════════════════
// GET /config/section/:name
// ═══════════════════════════════════════════════════

#[tokio::test]
async fn section_get_unknown_returns_404() {
    let server = TestServer::builder()
        .auth("SECKEY1", "SECSECRET1")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    let resp = admin
        .get(format!(
            "{}/_/api/admin/config/section/nope",
            server.endpoint()
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["ok"], false);
    assert!(
        body["error"].as_str().unwrap().contains("unknown section"),
        "got: {}",
        body
    );
}

#[tokio::test]
async fn section_get_admission_defaults_to_empty_blocks() {
    let server = TestServer::builder()
        .auth("SECKEY2", "SECSECRET2")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    let resp = admin
        .get(format!(
            "{}/_/api/admin/config/section/admission",
            server.endpoint()
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = resp.json().await.unwrap();
    // `AdmissionSection` uses `skip_serializing_if = "Vec::is_empty"` on
    // `blocks`, so the default-shape response is either an empty object
    // or one with an empty array — both are valid "no operator-authored
    // blocks" signals. Normalise both into a `blocks` field the UI can
    // read.
    let blocks = body
        .get("blocks")
        .cloned()
        .unwrap_or_else(|| serde_json::Value::Array(vec![]));
    assert!(blocks.is_array());
    assert_eq!(blocks.as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn section_get_access_returns_iam_mode() {
    let server = TestServer::builder()
        .auth("SECKEY3", "SECSECRET3")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    let resp = admin
        .get(format!(
            "{}/_/api/admin/config/section/access",
            server.endpoint()
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = resp.json().await.unwrap();
    // iam_mode omits when it equals the default (`gui`), but the access_key_id
    // is set so we should see it come back redacted.
    assert!(
        body.get("access_key_id").is_some() || body.as_object().unwrap().is_empty(),
        "access section body shape: {}",
        body
    );
}

#[tokio::test]
async fn section_get_storage_yaml_format_emits_section_key() {
    let server = TestServer::builder()
        .auth("SECKEY4", "SECSECRET4")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    let resp = admin
        .get(format!(
            "{}/_/api/admin/config/section/storage?format=yaml",
            server.endpoint()
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let ct = resp.headers().get("content-type").unwrap();
    assert!(
        ct.to_str().unwrap().contains("yaml"),
        "content-type must indicate YAML, got {:?}",
        ct
    );
    let body = resp.text().await.unwrap();
    assert!(
        body.starts_with("storage:"),
        "YAML-format section must start with `<name>:`, got: {}",
        body
    );
}

// ═══════════════════════════════════════════════════
// PUT /config/section/:name
// ═══════════════════════════════════════════════════

/// No answer of the admin API names the server path of the config file; the audit says "config file".
#[tokio::test]
async fn an_applied_section_names_no_server_path() {
    let server = TestServer::builder()
        .auth("SECKEYP", "SECSECRETP")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;
    let base = format!("{}/_/api/admin", server.endpoint());
    let path = server.config_path().display().to_string();
    let dir = server.config_path().parent().unwrap().display().to_string();

    let put = admin
        .put(format!("{base}/config/section/advanced"))
        .json(&json!({ "max_delta_ratio": 0.42 }))
        .send()
        .await
        .unwrap();
    assert_eq!(put.status(), StatusCode::OK);
    let put = put.text().await.unwrap();
    let body: serde_json::Value = serde_json::from_str(&put).unwrap();
    assert_eq!(body["persisted"], true, "{put}");

    let apply = admin
        .post(format!("{base}/config/apply"))
        .json(&json!({ "yaml": std::fs::read_to_string(server.config_path()).unwrap() }))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let config = admin
        .get(format!("{base}/config"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let audit = admin
        .get(format!("{base}/audit?limit=200"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    for (what, text) in [
        ("section put", &put),
        ("document apply", &apply),
        ("config", &config),
        ("audit", &audit),
    ] {
        assert!(
            !text.contains(&path),
            "{what} names the config file: {text}"
        );
        // The runtime config reports the spool directory, which can share the folder.
        if what != "config" {
            assert!(!text.contains(&dir), "{what} names the config dir: {text}");
        }
    }
    assert!(
        audit.contains("\"target\":\"config file\""),
        "audit target: {audit}"
    );
}

#[tokio::test]
async fn section_put_advanced_max_delta_ratio_persists_and_diffs() {
    // Start from a non-default ratio so the diff has both `before` and
    // `after` populated — the `from_flat` serializer omits fields that
    // equal their default (intentional to keep exports minimal), which
    // would otherwise make `before: null`.
    let server = TestServer::builder()
        .auth("SECKEY5", "SECSECRET5")
        .max_delta_ratio(0.8)
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // PUT advanced with a new max_delta_ratio.
    let resp = admin
        .put(format!(
            "{}/_/api/admin/config/section/advanced",
            server.endpoint()
        ))
        .json(&json!({ "max_delta_ratio": 0.42 }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["ok"], true);
    assert_eq!(
        body["persisted"], true,
        "persisted must be set on PUT success, got: {body}"
    );

    // The diff must surface max_delta_ratio's before/after. f32 → JSON
    // round-trip loses precision; compare with an epsilon.
    let diff = &body["diff"]["advanced"]["max_delta_ratio"];
    assert!(
        diff.is_object(),
        "diff must contain the changed field path, got: {body}"
    );
    assert!((diff["before"].as_f64().unwrap() - 0.8).abs() < 1e-3);
    assert!((diff["after"].as_f64().unwrap() - 0.42).abs() < 1e-3);

    // `GET /config` must reflect the change (hot-reloaded).
    let resp = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap();
    let cfg: serde_json::Value = resp.json().await.unwrap();
    assert!((cfg["max_delta_ratio"].as_f64().unwrap() - 0.42).abs() < 1e-3);
}

#[tokio::test]
async fn section_put_invalid_body_returns_400_and_no_change() {
    let server = TestServer::builder()
        .auth("SECKEY6", "SECSECRET6")
        .max_delta_ratio(0.75)
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // `max_delta_ratio` expects a number; give it a string.
    let resp = admin
        .put(format!(
            "{}/_/api/admin/config/section/advanced",
            server.endpoint()
        ))
        .json(&json!({ "max_delta_ratio": "nope" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["ok"], false);
    assert_eq!(
        body["error"],
        "The field \"max_delta_ratio\" must be a number."
    );

    // Field-level GET still shows the original value — f32 round-trip
    // loses precision so compare with an epsilon.
    let resp = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap();
    let cfg: serde_json::Value = resp.json().await.unwrap();
    assert!((cfg["max_delta_ratio"].as_f64().unwrap() - 0.75).abs() < 1e-3);
}

// ═══════════════════════════════════════════════════
// Section PUT is a JSON Merge Patch, not a whole-section replace
// (regression caught during live browser testing against v0.8.0 —
// a single-field PUT was silently zeroing every other field in the
// section to its compile-time default).
// ═══════════════════════════════════════════════════

#[tokio::test]
async fn section_put_is_merge_not_replace() {
    // Seed a section with two overridden fields (cache_size_mb +
    // max_delta_ratio) plus the server's other defaults populated.
    let server = TestServer::builder()
        .auth("MERGEKEY", "MERGESECRETVALUE")
        .max_delta_ratio(0.65)
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Pre-seed cache_size_mb so we have two non-default fields in
    // `advanced`. TestServer doesn't take cache_size_mb directly.
    let resp = admin
        .put(format!(
            "{}/_/api/admin/config/section/advanced",
            server.endpoint()
        ))
        .json(&json!({ "cache_size_mb": 512 }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Now section-PUT only `max_delta_ratio`. Under merge semantics
    // cache_size_mb must survive untouched — under replace semantics
    // it would have reset to the 100 MB default.
    let resp = admin
        .put(format!(
            "{}/_/api/admin/config/section/advanced",
            server.endpoint()
        ))
        .json(&json!({ "max_delta_ratio": 0.33 }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Verify cache_size_mb still equals 512 (merge) and
    // max_delta_ratio now equals 0.33 (the edit).
    let cfg: serde_json::Value = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        cfg["cache_size_mb"].as_u64().unwrap(),
        512,
        "cache_size_mb must survive a PUT that doesn't include it"
    );
    assert!(
        (cfg["max_delta_ratio"].as_f64().unwrap() - 0.33).abs() < 1e-3,
        "max_delta_ratio must reflect the PUT"
    );
}

#[tokio::test]
async fn section_put_null_resets_field_to_default() {
    // RFC 7396 spec: `null` in the body explicitly clears the field,
    // letting it fall back to its default. Locks this in as a
    // contract — operators use `null` to revert without having to
    // know the default value.
    let server = TestServer::builder()
        .auth("NULLKEY", "NULLSECRETVALUE")
        .max_delta_ratio(0.33)
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Confirm the override is live.
    let cfg: serde_json::Value = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!((cfg["max_delta_ratio"].as_f64().unwrap() - 0.33).abs() < 1e-3);

    // PUT `max_delta_ratio: null`. Under merge semantics this means
    // "remove the override; use the default".
    let resp = admin
        .put(format!(
            "{}/_/api/admin/config/section/advanced",
            server.endpoint()
        ))
        .json(&json!({ "max_delta_ratio": null }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // max_delta_ratio now at the default (0.75).
    let cfg: serde_json::Value = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        (cfg["max_delta_ratio"].as_f64().unwrap() - 0.75).abs() < 1e-3,
        "max_delta_ratio must fall back to 0.75 default when body sets it to null"
    );
}

#[tokio::test]
async fn section_put_storage_preserves_other_buckets() {
    // Merge semantic for map-valued fields (storage.buckets):
    // updating one bucket entry must not wipe the others.
    let server = TestServer::builder()
        .auth("BUCKKEY", "BUCKSECRETVALUE")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Seed two buckets.
    admin
        .put(format!(
            "{}/_/api/admin/config/section/storage",
            server.endpoint()
        ))
        .json(&json!({
            "buckets": {
                "alpha": { "compression": false },
                "beta":  { "compression": true }
            }
        }))
        .send()
        .await
        .unwrap();

    // Section-PUT a change to only `alpha`.
    admin
        .put(format!(
            "{}/_/api/admin/config/section/storage",
            server.endpoint()
        ))
        .json(&json!({
            "buckets": {
                "alpha": { "compression": true, "quota_bytes": 1024 }
            }
        }))
        .send()
        .await
        .unwrap();

    // `beta` must still be there.
    let cfg: serde_json::Value = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let policies = &cfg["bucket_policies"];
    assert!(
        policies["beta"].is_object(),
        "beta must survive a merge-patch PUT that only touches alpha"
    );
    assert_eq!(policies["alpha"]["quota_bytes"].as_u64().unwrap(), 1024);
}

/// RFC 7396: `compression: null` clears an explicit `compression: false` override so the
/// bucket inherits default compression (`BucketPolicyRegistry::compression_enabled`).
/// The Buckets panel relies on this for "Default (on)". After merge, GET JSON may still
/// show `"compression": null` (serde `Option::None`) — that is inherit, not off.
#[tokio::test]
async fn section_put_storage_compression_null_clears_explicit_override() {
    let server = TestServer::builder()
        .auth("CLRKEY1", "CLRSECRET1")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    admin
        .put(format!(
            "{}/_/api/admin/config/section/storage",
            server.endpoint()
        ))
        .json(&json!({
            "buckets": {
                "alpha": { "compression": false }
            }
        }))
        .send()
        .await
        .unwrap();

    admin
        .put(format!(
            "{}/_/api/admin/config/section/storage",
            server.endpoint()
        ))
        .json(&json!({
            "buckets": {
                "alpha": { "compression": null }
            }
        }))
        .send()
        .await
        .unwrap();

    let cfg: serde_json::Value = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let v = &cfg["bucket_policies"]["alpha"]["compression"];
    assert_ne!(
        v.as_bool(),
        Some(false),
        "explicit compression:false must not survive after merge-patch sets compression:null (RFC 7396 clears the override). Still got: {v:?}"
    );
}

#[tokio::test]
async fn section_put_admission_blocks_replace_entire_list() {
    let server = TestServer::builder()
        .auth("SECKEY7", "SECSECRET7")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Seed with one block via PUT.
    let resp = admin
        .put(format!(
            "{}/_/api/admin/config/section/admission",
            server.endpoint()
        ))
        .json(&json!({
            "blocks": [{
                "name": "deny-test-ip",
                "match": { "source_ip_list": ["203.0.113.5"] },
                "action": "deny"
            }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["ok"], true);

    // GET confirms the block is live.
    let resp = admin
        .get(format!(
            "{}/_/api/admin/config/section/admission",
            server.endpoint()
        ))
        .send()
        .await
        .unwrap();
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["blocks"].as_array().unwrap().len(), 1);
    assert_eq!(body["blocks"][0]["name"], "deny-test-ip");

    // PUT an empty blocks list to replace the chain.
    let resp = admin
        .put(format!(
            "{}/_/api/admin/config/section/admission",
            server.endpoint()
        ))
        .json(&json!({ "blocks": [] }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // GET confirms the list is empty. Empty `blocks` is serde-skipped
    // so the response may be `{}`; the UI treats that as "no blocks"
    // and so do we.
    let resp = admin
        .get(format!(
            "{}/_/api/admin/config/section/admission",
            server.endpoint()
        ))
        .send()
        .await
        .unwrap();
    let body: serde_json::Value = resp.json().await.unwrap();
    let blocks = body
        .get("blocks")
        .cloned()
        .unwrap_or_else(|| serde_json::Value::Array(vec![]));
    assert_eq!(blocks.as_array().unwrap().len(), 0);
}

// ═══════════════════════════════════════════════════
// POST /config/section/:name/validate
// ═══════════════════════════════════════════════════

#[tokio::test]
async fn section_validate_is_dry_run_no_state_change() {
    let server = TestServer::builder()
        .auth("SECKEY8", "SECSECRET8")
        .max_delta_ratio(0.75)
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Dry-run a change.
    let resp = admin
        .post(format!(
            "{}/_/api/admin/config/section/advanced/validate",
            server.endpoint()
        ))
        .json(&json!({ "max_delta_ratio": 0.1 }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["ok"], true);
    // Diff must describe the would-be change (f32 round-trip precision).
    assert!(
        (body["diff"]["advanced"]["max_delta_ratio"]["after"]
            .as_f64()
            .unwrap()
            - 0.1)
            .abs()
            < 1e-3
    );
    // No persist happened.
    assert!(body["persisted"].is_null());

    // Field-level GET still shows the original value — state wasn't mutated.
    let resp = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap();
    let cfg: serde_json::Value = resp.json().await.unwrap();
    assert!((cfg["max_delta_ratio"].as_f64().unwrap() - 0.75).abs() < 1e-3);
}

#[tokio::test]
async fn section_validate_rejects_malformed_admission_block() {
    let server = TestServer::builder()
        .auth("SECKEY9", "SECSECRET9")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Reserved `public-prefix:*` name prefix — admission validator
    // rejects this at parse+validate time.
    let resp = admin
        .post(format!(
            "{}/_/api/admin/config/section/admission/validate",
            server.endpoint()
        ))
        .json(&json!({
            "blocks": [{
                "name": "public-prefix:not-allowed",
                "match": {},
                "action": "deny"
            }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["ok"], false);
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("public-prefix"),
        "error should name the reserved prefix, got: {body}"
    );
}

// ═══════════════════════════════════════════════════
// GET /config/export?section=...
// ═══════════════════════════════════════════════════

#[tokio::test]
async fn export_with_section_filter_returns_only_that_section() {
    let server = TestServer::builder()
        .auth("SECKEY10", "SECSECRET10")
        .max_delta_ratio(0.42)
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    let resp = admin
        .get(format!(
            "{}/_/api/admin/config/export?section=advanced",
            server.endpoint()
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.text().await.unwrap();
    // Only the `advanced:` section is present — other top-level keys are not.
    assert!(
        body.starts_with("advanced:"),
        "scoped export must begin with section name, got: {body}"
    );
    assert!(
        !body.contains("\nadmission:")
            && !body.contains("\naccess:")
            && !body.contains("\nstorage:"),
        "scoped export must not include other sections, got: {body}"
    );
    // The overridden field surfaces (f32→f64 via YAML emits 0.41999…
    // so we match on the stable prefix rather than the full literal).
    assert!(
        body.contains("max_delta_ratio:") && (body.contains("0.42") || body.contains("0.4199")),
        "scoped export must include overridden max_delta_ratio, got: {body}"
    );
}

#[tokio::test]
async fn export_with_unknown_section_returns_404() {
    let server = TestServer::builder()
        .auth("SECKEY11", "SECSECRET11")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    let resp = admin
        .get(format!(
            "{}/_/api/admin/config/export?section=nope",
            server.endpoint()
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let body = resp.text().await.unwrap();
    assert!(body.contains("Unknown section"));
}

// ═══════════════════════════════════════════════════
// GET /config/defaults?section=...
// ═══════════════════════════════════════════════════

#[tokio::test]
async fn defaults_with_section_filter_returns_section_schema() {
    let server = TestServer::builder()
        .auth("SECKEY12", "SECSECRET12")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    let resp = admin
        .get(format!(
            "{}/_/api/admin/config/defaults?section=advanced",
            server.endpoint()
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let schema: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(
        schema["title"], "AdvancedSection",
        "section-scoped schema must target the section's type, got: {}",
        schema
    );
    assert!(schema["properties"]["max_delta_ratio"].is_object());
    // The global Config-level field `buckets` is in Storage, not Advanced.
    assert!(schema["properties"]["buckets"].is_null());
}

#[tokio::test]
async fn defaults_without_section_returns_the_sectioned_document_schema() {
    let server = TestServer::builder()
        .auth("SECKEY13", "SECSECRET13")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    let resp = admin
        .get(format!("{}/_/api/admin/config/defaults", server.endpoint()))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let schema: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(schema["title"], "SectionedConfig");
}

// ═══════════════════════════════════════════════════
// GET /config/trace (query-param variant)
// ═══════════════════════════════════════════════════

#[tokio::test]
async fn trace_get_matches_post_output() {
    let server = TestServer::builder()
        .auth("SECKEY14", "SECSECRET14")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // POST with full body.
    let post_resp = admin
        .post(format!("{}/_/api/admin/config/trace", server.endpoint()))
        .json(&json!({
            "method": "GET",
            "path": "/my-bucket/key",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(post_resp.status(), StatusCode::OK);
    let post_body: serde_json::Value = post_resp.json().await.unwrap();

    // GET with the same inputs as query params.
    let get_resp = admin
        .get(format!(
            "{}/_/api/admin/config/trace?method=GET&path=/my-bucket/key",
            server.endpoint()
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(get_resp.status(), StatusCode::OK);
    let get_body: serde_json::Value = get_resp.json().await.unwrap();

    // Both responses must agree on the decision and resolved inputs.
    assert_eq!(
        post_body["admission"]["decision"], get_body["admission"]["decision"],
        "POST and GET trace must agree: post={:?}, get={:?}",
        post_body, get_body
    );
    assert_eq!(
        post_body["resolved"]["bucket"],
        get_body["resolved"]["bucket"]
    );
    assert_eq!(
        post_body["resolved"]["method"],
        get_body["resolved"]["method"]
    );
}

// ═══════════════════════════════════════════════════
// Section round-trip preserves redacted secrets
// ═══════════════════════════════════════════════════

#[tokio::test]
async fn section_put_access_round_trip_preserves_redacted_creds() {
    // Scenario: GET /section/access (shows access_key_id, which is an
    // identifier, and redacts secret_access_key), operator edits
    // something innocuous and PUTs the body back. The legacy SigV4
    // credential pair must still be live afterwards — the section API
    // preserves the redacted secret while the key id is unchanged.
    let server = TestServer::builder()
        .auth("PRESERVKEY", "PRESERVSECRET")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Baseline: `GET /config` confirms auth is enabled.
    let resp = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap();
    let cfg: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(cfg["auth_enabled"], true, "pre-PUT auth must be enabled");

    // GET section/access yields redacted body.
    let resp = admin
        .get(format!(
            "{}/_/api/admin/config/section/access",
            server.endpoint()
        ))
        .send()
        .await
        .unwrap();
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(
        body["access_key_id"], "PRESERVKEY",
        "section GET must show the access key id, got: {body}"
    );
    assert!(
        !body.to_string().contains("PRESERVSECRET"),
        "section GET must redact the secret, got: {body}"
    );

    // PUT the redacted body back verbatim. No-op from the operator's
    // viewpoint — only the redacted fields are in the body, and the
    // server should preserve them from runtime.
    let resp = admin
        .put(format!(
            "{}/_/api/admin/config/section/access",
            server.endpoint()
        ))
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Auth is STILL enabled — the creds survived.
    let resp = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap();
    let cfg: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(
        cfg["auth_enabled"], true,
        "post-PUT auth must still be enabled — redacted round-trip cleared creds"
    );
    assert_eq!(cfg["access_key_id"], "PRESERVKEY");
}

#[tokio::test]
async fn trace_get_with_missing_query_uses_defaults() {
    let server = TestServer::builder()
        .auth("SECKEY15", "SECSECRET15")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // No query params — handler must use `GET /` defaults rather than erroring.
    let resp = admin
        .get(format!("{}/_/api/admin/config/trace", server.endpoint()))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["resolved"]["method"].as_str().unwrap(), "GET");
}

// ═══════════════════════════════════════════════════
// Adversarial review fixes — secret preservation paths
// (coverage gap Y6 flagged; R2 bootstrap guard; Y1 shorthand)
// ═══════════════════════════════════════════════════

#[tokio::test]
async fn section_put_advanced_rejects_bootstrap_password_hash_change() {
    // R2: defense-in-depth. Even though the unconditional overwrite
    // after merge-patch would normally zero any attacker-supplied
    // hash, the explicit 403 guard must fire first so the security
    // contract isn't "just happens to be safe because of ordering".
    let server = TestServer::builder()
        .auth("R2KEY", "R2SECRETVALUE")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    let fake_hash = "$2b$12$aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let resp = admin
        .put(format!(
            "{}/_/api/admin/config/section/advanced",
            server.endpoint()
        ))
        .json(&json!({ "bootstrap_password_hash": fake_hash }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["ok"], false);
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("bootstrap password hash"),
        "error must name the rejected field, got: {body}"
    );
}

#[tokio::test]
async fn section_put_admission_is_merge_patch_regression_guard() {
    // Regression guard for the replace-vs-merge bug found in live
    // browser testing of v0.8.0. Although the admission section
    // currently has only one field (`blocks[]`), any future
    // extension of `AdmissionSection` with extra fields must preserve
    // them across a {blocks: [...]} PUT.
    let server = TestServer::builder()
        .auth("MPKEY", "MPSECRETVALUE")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Seed one block.
    let _ = admin
        .put(format!(
            "{}/_/api/admin/config/section/admission",
            server.endpoint()
        ))
        .json(&json!({
            "blocks": [{
                "name": "seed-block",
                "match": {},
                "action": "continue"
            }]
        }))
        .send()
        .await
        .unwrap();

    // GET the section, then PUT the exact body back (no edit). The
    // merge-patch path means we're asserting the round-trip is
    // idempotent on the server side.
    let get_resp = admin
        .get(format!(
            "{}/_/api/admin/config/section/admission",
            server.endpoint()
        ))
        .send()
        .await
        .unwrap();
    let body: serde_json::Value = get_resp.json().await.unwrap();
    let resp = admin
        .put(format!(
            "{}/_/api/admin/config/section/admission",
            server.endpoint()
        ))
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Section is still one block.
    let after: serde_json::Value = admin
        .get(format!(
            "{}/_/api/admin/config/section/admission",
            server.endpoint()
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after["blocks"].as_array().unwrap().len(), 1);
    assert_eq!(after["blocks"][0]["name"], "seed-block");
}

#[tokio::test]
async fn section_put_storage_public_shorthand_expands_on_apply() {
    // Y1: `public: true` on a bucket should expand to
    // `public_prefixes: [""]` after section PUT, not just after
    // from_yaml_str. Without the `normalize_shorthands()` call in
    // `apply_section` the bucket would keep `public: true` in memory
    // while `PublicPrefixSnapshot` misses the prefix.
    let server = TestServer::builder()
        .auth("Y1KEY", "Y1SECRETVALUE")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    let resp = common::open_access_confirmed(|| {
        admin
            .put(format!(
                "{}/_/api/admin/config/section/storage",
                server.endpoint()
            ))
            .json(&json!({
                "buckets": {
                    "shortcut": { "public": true }
                }
            }))
    })
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    // Field-level GET shows the expanded form (matches the server's
    // canonical representation after normalize_shorthands).
    let cfg: serde_json::Value = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let shortcut = &cfg["bucket_policies"]["shortcut"];
    let prefixes = shortcut["public_prefixes"].as_array();
    assert!(
        prefixes.is_some(),
        "normalize_shorthands must expand `public: true` to `public_prefixes`; got: {shortcut}"
    );
    assert!(
        prefixes.unwrap().iter().any(|v| v.as_str() == Some("")),
        "public_prefixes must contain the empty-string entry; got: {prefixes:?}"
    );
}

#[tokio::test]
async fn section_put_storage_buckets_are_merged_not_replaced() {
    // Reinforces section_put_storage_preserves_other_buckets: the
    // merge-patch semantic on map-valued fields means sending one
    // bucket entry must not silently drop sibling entries.
    // (Named-backend removal warning is harder to test without full
    // multi-backend builder support — covered by the document-level
    // tests in admin_config_test.rs via preserve_runtime_secrets.)
    let server = TestServer::builder()
        .auth("BKTKEY", "BKTSECRETVALUE")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Seed two buckets.
    admin
        .put(format!(
            "{}/_/api/admin/config/section/storage",
            server.endpoint()
        ))
        .json(&json!({
            "buckets": {
                "alpha": { "compression": true },
                "beta":  { "compression": false }
            }
        }))
        .send()
        .await
        .unwrap();

    // Section-PUT a third bucket; alpha + beta must survive.
    admin
        .put(format!(
            "{}/_/api/admin/config/section/storage",
            server.endpoint()
        ))
        .json(&json!({
            "buckets": {
                "gamma": { "quota_bytes": 2048 }
            }
        }))
        .send()
        .await
        .unwrap();
    let cfg: serde_json::Value = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let policies = &cfg["bucket_policies"];
    assert!(policies["alpha"].is_object(), "alpha must survive");
    assert!(policies["beta"].is_object(), "beta must survive");
    assert_eq!(policies["gamma"]["quota_bytes"].as_u64().unwrap(), 2048);
}

// -------------------------------------------------------------------------
// Cred-preservation parity with the document-PUT path. After the cred-
// preservation refactor (mod.rs::preserve_sigv4_pair +
// preserve_*_backend_creds), both write paths share the SAME primitives
// so behavior cannot drift.
//
// IMPORTANT scope note: section-PUT operates on a merge-patch starting
// from the FULL current config — unlike document-PUT, which operates on
// an operator-supplied full doc that may legitimately omit a secret.
// Consequence: section-PUT does NOT naturally hit the asymmetric-SigV4
// case from operator input alone; the runtime secret is already in the
// merge base. The shared helpers are still invoked so that if some
// future code path supplied a partial Config to section-PUT (e.g. via
// the body literally containing `secret_access_key: null`), the
// asymmetric warning would fire identically to the document path. That
// future-proofing is the value of the shared helpers; the asymmetric
// warning isn't reachable through the normal section-merge flow today.
// -------------------------------------------------------------------------

/// Webhook header secrets survive the GUI round-trip: GET masks header VALUES to
/// the redaction sentinel (keeping keys), PUT with the sentinel preserves the
/// real token, PUT with a real value overwrites, and a PUT without the header
/// deletes it (the destination list is replaced whole, RFC 7396). This is the
/// secret-safety contract behind the event-delivery panel.
#[tokio::test]
async fn section_webhook_headers_secret_roundtrip() {
    let ops = |headers: serde_json::Value| json!({ "name": "ops", "type": "webhook", "url": "https://hooks.example.com/in", "headers": headers });
    // Reference the library constant so a Rust-side rename of the sentinel
    // breaks this test immediately (instead of silently passing on a stale literal).
    const SENTINEL: &str = deltaglider_proxy::config::REDACTED_SENTINEL;
    let server = TestServer::builder()
        .auth("WHSEC1", "WHSECRET1")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;
    let url = format!("{}/_/api/admin/config/section/advanced", server.endpoint());

    // 1. Seed a webhook with a secret header.
    let resp = admin
        .put(&url)
        .json(&json!({
            "event_delivery": {
                "enabled": true,
                "destinations": [ops(json!({ "Authorization": "Bearer real-token-123" }))]
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "seed PUT must succeed");

    // 2. GET must MASK the value but KEEP the key.
    let resp = admin.get(&url).send().await.unwrap();
    let body: serde_json::Value = resp.json().await.unwrap();
    let hdrs = &body["event_delivery"]["destinations"][0]["headers"];
    assert_eq!(
        hdrs["Authorization"].as_str(),
        Some(SENTINEL),
        "GET must redact the header value, got: {body}"
    );

    // 3. PUT back the masked value (simulating an unedited round-trip) → the real
    //    token must be PRESERVED, not overwritten with the sentinel.
    let resp = admin
        .put(&url)
        .json(&json!({
            "event_delivery": {
                "destinations": [ops(json!({ "Authorization": SENTINEL }))]
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Prove preservation: the persisted config on disk must still hold the REAL
    // token, NOT the sentinel. (The GET always masks, so we read the persisted
    // YAML directly — same technique as the document-apply preserve test.)
    let persisted = std::fs::read_to_string(server.config_path()).expect("read persisted config");
    assert!(
        persisted.contains("Bearer real-token-123"),
        "unedited sentinel round-trip must preserve the real token, persisted:\n{persisted}"
    );
    assert!(
        !persisted.contains(SENTINEL),
        "persisted config must not contain the sentinel (would mean the token was clobbered)"
    );

    // 4. PUT a REAL new value → overwrites.
    let resp = admin
        .put(&url)
        .json(&json!({
            "event_delivery": {
                "destinations": [ops(json!({ "Authorization": "Bearer rotated-456" }))]
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    // GET still masks, so we can't read the value back; assert the key persists.
    let resp = admin.get(&url).send().await.unwrap();
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(
        body["event_delivery"]["destinations"][0]["headers"]["Authorization"].as_str(),
        Some(SENTINEL),
        "rotated header key must persist (value masked)"
    );

    // 5. PUT the destination without the header → it is deleted.
    let resp = admin
        .put(&url)
        .json(&json!({
            "event_delivery": { "destinations": [ops(json!({}))] }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = admin.get(&url).send().await.unwrap();
    let body: serde_json::Value = resp.json().await.unwrap();
    let hdrs = &body["event_delivery"]["destinations"][0]["headers"];
    assert!(
        hdrs.get("Authorization").is_none()
            || hdrs.is_null()
            || hdrs.as_object().map(|m| m.is_empty()).unwrap_or(true),
        "Authorization header must be deleted, got: {body}"
    );
}

#[tokio::test]
async fn section_put_storage_rejects_fatal_lifecycle_rule_with_400() {
    // C2: the GUI Jobs/Storage editor saves through the SECTION PUT path. A
    // delete lifecycle rule missing `expire_after` must be rejected here with
    // 400 (same gate the document-level /apply runs) — not accepted as a
    // warning and then failed every scheduler tick. Regression for the gap
    // where apply_section only ran the advisory check().
    let server = TestServer::builder()
        .auth("SECLC1", "SECLCSECRET")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    let resp = admin
        .put(format!(
            "{}/_/api/admin/config/section/storage",
            server.endpoint()
        ))
        .json(&json!({
            "lifecycle": {
                "enabled": true,
                "tick_interval": "1h",
                "rules": [{
                    "name": "expire-old",
                    "enabled": true,
                    "bucket": "bucket-b",
                    "prefix": "",
                    // delete action, NO expire_after — fatal.
                    "batch_size": 100,
                    "include_globs": ["old/**"],
                    "exclude_globs": []
                }]
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "section PUT must reject the fatal lifecycle rule with 400"
    );
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["ok"], false);
    assert!(
        body["error"]
            .as_str()
            .unwrap_or("")
            .contains("requires expire_after"),
        "error must name the missing field: {body}"
    );
}

#[tokio::test]
async fn section_put_storage_refuses_a_bucket_name_that_no_backend_takes() {
    // A rule on "ab" saved fine and failed at its first preview with a 500. One shared
    // bucket-name check refuses it at the save, in a lifecycle rule and a replication rule.
    let server = TestServer::builder()
        .auth("SECBN1", "SECBNSECRET")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;
    let put = |body: serde_json::Value| {
        admin
            .put(format!(
                "{}/_/api/admin/config/section/storage",
                server.endpoint()
            ))
            .json(&body)
            .send()
    };
    let lifecycle = put(json!({
        "lifecycle": {
            "enabled": true,
            "tick_interval": "1h",
            "rules": [{
                "name": "lc-ab", "enabled": true, "bucket": "ab", "prefix": "",
                "expire_after": "1d", "batch_size": 100,
                "include_globs": [], "exclude_globs": []
            }]
        }
    }))
    .await
    .unwrap();
    assert_eq!(lifecycle.status(), StatusCode::BAD_REQUEST);
    let body: serde_json::Value = lifecycle.json().await.unwrap();
    let error = body["error"].as_str().unwrap_or("");
    assert!(
        error.contains(
            "The lifecycle rule 'lc-ab' bucket 'ab' is not a valid bucket name. \
             A bucket name has 3 to 63 characters (this one has 2)."
        ),
        "{body}"
    );
    let replication = put(json!({
        "replication": {
            "enabled": true,
            "rules": [{
                "name": "rep-bad", "enabled": true,
                "source": { "bucket": "releases", "prefix": "" },
                "destination": { "bucket": "My_Bucket", "prefix": "" },
                "interval": "24h", "batch_size": 100
            }]
        }
    }))
    .await
    .unwrap();
    assert_eq!(replication.status(), StatusCode::BAD_REQUEST);
    let body: serde_json::Value = replication.json().await.unwrap();
    assert!(
        body["error"].as_str().unwrap_or("").contains(
            "The replication rule 'rep-bad' destination bucket 'My_Bucket' is not a valid bucket name."
        ),
        "{body}"
    );
}

/// A bucket key or alias that S3 refuses is a `400` on every config write path, and nothing changes.
#[tokio::test]
async fn config_writes_refuse_a_bucket_key_or_alias_that_is_not_a_bucket_name() {
    let server = TestServer::builder()
        .auth("SECBK1", "SECBKSECRET")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;
    let base = format!("{}/_/api/admin/config", server.endpoint());
    let before: serde_json::Value = admin.get(&base).send().await.unwrap().json().await.unwrap();
    let refusal = |body: &serde_json::Value| {
        body["error"]
            .as_str()
            .unwrap_or("")
            .contains("is not a valid bucket name")
    };
    for (key, alias) in [("Bad Name", None), ("good-name", Some("Bad_Alias"))] {
        let mut policy = json!({ "compression": false });
        if let Some(a) = alias {
            policy["backend"] = json!("default");
            policy["alias"] = json!(a);
        }
        let section = json!({ "buckets": { key: policy } });
        let resp = admin
            .put(format!("{base}/section/storage"))
            .json(&section)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "section PUT {key}");
        assert!(refusal(&resp.json().await.unwrap()), "section PUT {key}");
        let resp = admin
            .post(format!("{base}/section/storage/validate"))
            .json(&section)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "validate {key}");
        let mut yaml_policy = String::from("compression: false");
        if let Some(a) = alias {
            yaml_policy = format!("backend: default, alias: \"{a}\"");
        }
        let yaml = format!(
            "storage:\n  filesystem: /tmp/dgp-bucket-key-test\n  buckets:\n    \"{key}\": {{ {yaml_policy} }}\n"
        );
        for route in ["validate", "apply"] {
            let resp = admin
                .post(format!("{base}/{route}"))
                .header("x-dgp-confirm-storage-change", "backend:default")
                .json(&json!({ "yaml": yaml }))
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{route} {key}");
            assert!(refusal(&resp.json().await.unwrap()), "{route} {key}");
        }
    }
    let after: serde_json::Value = admin.get(&base).send().await.unwrap().json().await.unwrap();
    assert_eq!(before["bucket_policies"], after["bucket_policies"]);
}

/// Section PUT is a merge patch: a bucket left out of `buckets` stays, `null` removes it.
#[tokio::test]
async fn section_put_storage_keeps_an_omitted_bucket_and_null_removes_it() {
    let server = TestServer::builder()
        .auth("SECBK2", "SECBK2SECRET")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;
    let url = format!("{}/_/api/admin/config/section/storage", server.endpoint());
    let put = |body: serde_json::Value| {
        let admin = admin.clone();
        let url = url.clone();
        async move { admin.put(url).json(&body).send().await.unwrap() }
    };
    let policies = || async {
        let cfg: serde_json::Value = admin
            .get(format!("{}/_/api/admin/config", server.endpoint()))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        cfg["bucket_policies"].clone()
    };
    let resp = put(json!({ "buckets": { "alpha": { "compression": false }, "beta": { "compression": false } } })).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = put(json!({ "buckets": { "beta": { "compression": false } } })).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        policies().await["alpha"].is_object(),
        "an omitted bucket stays"
    );
    let resp = put(json!({ "buckets": { "alpha": null } })).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert!(
        !body["diff"].as_object().is_none_or(|d| d.is_empty()),
        "{body}"
    );
    let after = policies().await;
    assert!(
        after["alpha"].is_null() && after["beta"].is_object(),
        "{after}"
    );
}

// ═══════════════════════════════════════════════════
// Env-controlled fields never reach the YAML file
// ═══════════════════════════════════════════════════

/// `DGP_*` variables win over the file at load. Persisting the running
/// config after an unrelated section apply must write the value the FILE
/// had for every env-controlled field — never the env value, and above all
/// never a secret from the environment. The export follows the same rule.
#[tokio::test]
async fn section_put_never_persists_env_values_into_the_yaml_file() {
    let server = TestServer::builder()
        .auth("FILEKEY", "file-secret-value")
        .env("DGP_ACCESS_KEY_ID", "ENVKEY")
        .env("DGP_SECRET_ACCESS_KEY", "env-secret-must-not-leak")
        .env("DGP_CACHE_MB", "777")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // An unrelated section apply triggers a persist.
    let resp = admin
        .put(format!(
            "{}/_/api/admin/config/section/advanced",
            server.endpoint()
        ))
        .json(&json!({ "max_delta_ratio": 0.42 }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["ok"], true, "{body}");

    let on_disk = std::fs::read_to_string(server.config_path()).unwrap();
    assert!(
        !on_disk.contains("env-secret-must-not-leak"),
        "env secret persisted into the YAML file:\n{on_disk}"
    );
    assert!(
        !on_disk.contains("ENVKEY"),
        "env key id persisted:\n{on_disk}"
    );
    assert!(
        !on_disk.contains("777"),
        "env cache size persisted:\n{on_disk}"
    );
    // The file's own values survive, and the edit itself landed.
    assert!(on_disk.contains("FILEKEY"), "{on_disk}");
    assert!(on_disk.contains("file-secret-value"), "{on_disk}");
    let doc: serde_yaml::Value = serde_yaml::from_str(&on_disk).unwrap();
    let ratio = doc["advanced"]["max_delta_ratio"].as_f64().unwrap();
    assert!((ratio - 0.42).abs() < 1e-3, "{on_disk}");

    // The runtime still runs with the env values (env wins).
    let cfg: serde_json::Value = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cfg["cache_size_mb"], 777, "{cfg}");

    // Editing the env-controlled field changes the FILE only: the env value
    // keeps winning at runtime instead of until the next restart.
    let resp = admin
        .put(format!(
            "{}/_/api/admin/config/section/advanced",
            server.endpoint()
        ))
        .json(&json!({ "cache_size_mb": 555 }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let cfg: serde_json::Value = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cfg["cache_size_mb"], 777, "{cfg}");
    let on_disk = std::fs::read_to_string(server.config_path()).unwrap();
    assert!(on_disk.contains("cache_size_mb: 555"), "{on_disk}");
    assert!(!on_disk.contains("env-secret-must-not-leak"), "{on_disk}");

    // The downloadable export describes the file, not the environment.
    let export = admin
        .get(format!("{}/_/api/admin/config/export", server.endpoint()))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!export.contains("env-secret-must-not-leak"), "{export}");
    assert!(!export.contains("ENVKEY"), "{export}");
}

/// Browser review #9: an apply that adds a webhook URL the SSRF policy
/// refuses is itself refused (it would only fail every delivery), unless
/// `allow_local: true` opts in to http:// and private addresses.
#[tokio::test]
async fn apply_refuses_a_local_webhook_unless_allow_local() {
    let server = TestServer::builder()
        .auth("WHLOCAL1", "WHLOCALSECRET1")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;
    let url = format!("{}/_/api/admin/config/section/advanced", server.endpoint());

    let resp = admin
        .put(&url)
        .json(&json!({
            "event_delivery": {
                "enabled": true,
                "destinations": [
                    { "name": "local", "type": "webhook", "url": "http://127.0.0.1:5056/deltaglider" }
                ]
            }
        }))
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let body = resp.text().await.unwrap();
    assert!(status.is_client_error(), "must refuse: {status} {body}");
    assert!(
        body.contains("allows local addresses"),
        "says how to opt in: {body}"
    );

    let resp = admin
        .put(&url)
        .json(&json!({
            "event_delivery": {
                "enabled": true,
                "allow_local": true,
                "destinations": [
                    { "name": "local", "type": "webhook", "url": "http://127.0.0.1:5056/deltaglider" }
                ]
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "{}",
        resp.text().await.unwrap()
    );
    let body: serde_json::Value = admin.get(&url).send().await.unwrap().json().await.unwrap();
    assert_eq!(body["event_delivery"]["allow_local"], true, "{body}");
}

/// Browser review #4: two tabs editing one section. The section GET gives
/// an ETag; a PUT with a stale If-Match gets 409 and the current version,
/// instead of overwriting the other tab's edit. No If-Match: not checked.
#[tokio::test]
async fn stale_section_put_gets_409_with_the_current_version() {
    let server = TestServer::builder()
        .auth("ETAG1", "ETAGSECRET1")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;
    let url = format!("{}/_/api/admin/config/section/advanced", server.endpoint());
    let etag_of = |r: &reqwest::Response| {
        r.headers()
            .get("etag")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
            .expect("ETag header")
    };

    // Both tabs load the section.
    let tab = etag_of(&admin.get(&url).send().await.unwrap());

    // Tab A applies.
    let resp = admin
        .put(&url)
        .header("if-match", &tab)
        .json(&json!({ "max_delta_ratio": 0.42 }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let after_a = etag_of(&resp);
    assert_ne!(after_a, tab, "the version moves");

    // Tab B applies on the version it loaded: refused.
    let resp = admin
        .put(&url)
        .header("if-match", &tab)
        .json(&json!({ "max_delta_ratio": 0.33 }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(
        format!("\"{}\"", body["current_version"].as_str().unwrap()),
        after_a,
        "{body}"
    );
    let now: serde_json::Value = admin.get(&url).send().await.unwrap().json().await.unwrap();
    assert_eq!(now["max_delta_ratio"], 0.42, "tab A's edit survives");

    // Another section's version did not move with tab A's edit.
    let storage = format!("{}/_/api/admin/config/section/storage", server.endpoint());
    let s1 = etag_of(&admin.get(&storage).send().await.unwrap());
    let s2 = etag_of(&admin.get(&storage).send().await.unwrap());
    assert_eq!(s1, s2);

    // The whole-document apply checks the export's version the same way.
    let export = admin
        .get(format!("{}/_/api/admin/config/export", server.endpoint()))
        .send()
        .await
        .unwrap();
    let doc_etag = etag_of(&export);
    let yaml = export.text().await.unwrap();
    let resp = admin
        .put(&url)
        .json(&json!({ "max_delta_ratio": 0.5 }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "no If-Match: not checked");
    let resp = admin
        .post(format!("{}/_/api/admin/config/apply", server.endpoint()))
        .header("if-match", &doc_etag)
        .json(&json!({ "yaml": yaml }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CONFLICT);
}

/// #221: the `advanced` section is shared by unrelated editors. A delivery
/// save passes over another admin's log level change, its answer does not hide
/// that change from a sibling editor, and a concurrent delivery change still
/// gets the 409.
#[tokio::test]
async fn an_advanced_put_conflicts_only_on_the_fields_it_sends() {
    let server = TestServer::builder()
        .auth("ETAG2", "ETAGSECRET2")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;
    let url = format!("{}/_/api/admin/config/section/advanced", server.endpoint());
    let put = |if_match: Option<String>, body: serde_json::Value| {
        let mut req = admin.put(&url).json(&body);
        if let Some(tag) = if_match {
            req = req.header("if-match", tag);
        }
        async move {
            let resp = req.send().await.unwrap();
            let tag = resp.headers()["etag"].to_str().unwrap().to_string();
            (resp.status(), tag)
        }
    };
    let loaded = admin.get(&url).send().await.unwrap().headers()["etag"]
        .to_str()
        .unwrap()
        .to_string();
    let (status, _) = put(None, json!({ "max_delta_ratio": 0.42 })).await;
    assert_eq!(status, StatusCode::OK, "another admin");

    let delivery = |tick: &str| json!({ "event_delivery": { "tick_interval": tick } });
    let (status, saved) = put(Some(loaded.clone()), delivery("20s")).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = put(Some(saved.clone()), json!({ "max_delta_ratio": 0.33 })).await;
    assert_eq!(status, StatusCode::CONFLICT, "this tab never saw 0.42");
    let (status, _) = put(Some(loaded), delivery("30s")).await;
    assert_eq!(status, StatusCode::CONFLICT, "the delivery settings moved");
    let (status, _) = put(Some(saved), delivery("30s")).await;
    assert_eq!(status, StatusCode::OK);

    let now: serde_json::Value = admin.get(&url).send().await.unwrap().json().await.unwrap();
    assert_eq!(now["max_delta_ratio"], 0.42, "{now}");
    assert_eq!(now["event_delivery"]["tick_interval"], "30s", "{now}");
}

/// #221: the test route posts to a saved destination that is off, while
/// delivery is off, with its stored secrets; it writes no event.
#[tokio::test]
async fn a_delivery_test_reaches_a_saved_destination_that_is_off() {
    use axum::{extract::Request, http::StatusCode as Code, routing::post, Router};
    let server = TestServer::builder()
        .auth("DTEST", "DTESTSECRET")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let app = Router::new()
        .route(
            "/hook",
            post(move |req: Request| {
                let tx = tx.clone();
                async move {
                    let token = req.headers()["x-token"].to_str().unwrap().to_string();
                    let body = axum::body::to_bytes(req.into_body(), 65_536).await.unwrap();
                    let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
                    tx.send((token, body)).unwrap();
                    Code::NO_CONTENT
                }
            }),
        )
        .route("/down", post(|| async { Code::BAD_GATEWAY }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let resp = admin
        .put(format!(
            "{}/_/api/admin/config/section/advanced",
            server.endpoint()
        ))
        .json(
            &json!({ "event_delivery": { "allow_local": true, "destinations": [
            { "name": "ops", "type": "webhook", "enabled": false,
              "url": format!("{base}/hook"), "headers": { "x-token": "s3cret" } },
            { "name": "down", "type": "webhook", "url": format!("{base}/down") },
        ] } }),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let test = |body: serde_json::Value| {
        let req = admin
            .post(format!(
                "{}/_/api/admin/event-delivery/test",
                server.endpoint()
            ))
            .json(&body);
        async move {
            let resp = req.send().await.unwrap();
            let status = resp.status();
            (status, resp.json::<serde_json::Value>().await.unwrap())
        }
    };
    let (status, body) = test(json!({ "destination": "ops" })).await;
    assert_eq!((status, &body), (StatusCode::OK, &json!({ "ok": true })));
    let (token, event) = rx.recv().await.unwrap();
    assert_eq!(token, "s3cret");
    assert_eq!(event["schema"], "deltaglider.event.v2");
    assert_eq!(event["event"]["kind"], "DeliveryTest");
    assert_eq!(event["event"]["bucket"], "");

    let (status, body) = test(json!({ "destination": "down" })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], false);
    let error = body["error"].as_str().unwrap();
    assert!(error.contains("502"), "{body}");
    assert!(!error.contains("127.0.0.1"), "a URL is a secret: {body}");

    let (status, _) = test(json!({ "destination": "nobody" })).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // The route takes no address: a caller cannot send a secret elsewhere.
    let (status, _) = test(json!({ "destination": "ops", "url": format!("{base}/hook") })).await;
    assert!(status.is_client_error(), "{status}");

    let outbox: serde_json::Value = admin
        .get(format!("{}/_/api/admin/event-outbox", server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(outbox["total"], 0, "{outbox}");
    assert!(outbox["last_delivery_error"].is_null(), "{outbox}");
}

/// Lead review of #4: the config version survives a restart (it is keyed
/// with a key derived from the config DB key, not a per-process one), so a
/// tab left open across a restart gets no false conflict.
#[tokio::test]
async fn config_version_is_stable_across_restarts() {
    let mut server = TestServer::builder()
        .auth("ETAGBOOT", "ETAGBOOTSECRET")
        .build()
        .await;
    let etag = |r: &reqwest::Response| {
        r.headers()
            .get("etag")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
            .expect("ETag header")
    };
    let url = format!("{}/_/api/admin/config/section/advanced", server.endpoint());
    let admin = admin_http_client(&server.endpoint()).await;
    let before = etag(&admin.get(&url).send().await.unwrap());
    let export_url = format!("{}/_/api/admin/config/export", server.endpoint());
    let doc_before = etag(&admin.get(&export_url).send().await.unwrap());

    server.respawn_with_env(&[]).await;

    let admin = admin_http_client(&server.endpoint()).await;
    assert_eq!(etag(&admin.get(&url).send().await.unwrap()), before);
    assert_eq!(
        etag(&admin.get(&export_url).send().await.unwrap()),
        doc_before
    );
}

// ═══════════════════════════════════════════════════
// Removing the bootstrap SigV4 pair
// ═══════════════════════════════════════════════════

#[tokio::test]
async fn bootstrap_credentials_are_removed_explicitly_and_never_leave_auth_off() {
    let server = TestServer::builder()
        .auth("BOOTKEY", "BOOTSECRET")
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let remove = || admin.delete(format!("{ep}/_/api/admin/config/bootstrap-credentials"));

    // No IAM users: removing the pair would turn authentication off.
    let r = remove().send().await.unwrap();
    assert_eq!(r.status(), StatusCode::CONFLICT);
    let body: serde_json::Value = r.json().await.unwrap();
    assert!(body["message"].as_str().unwrap().contains("IAM"), "{body}");

    // Nulls in the access section keep the redacted pair: nothing changes.
    let r = admin
        .put(format!("{ep}/_/api/admin/config/section/access"))
        .json(&serde_json::json!({ "access_key_id": null, "secret_access_key": null }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["diff"], serde_json::json!({ "access": {} }), "{body}");
    let cfg: serde_json::Value = admin
        .get(format!("{ep}/_/api/admin/config"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        cfg["auth_enabled"], true,
        "clearing both fields turned auth off"
    );
    let unsigned = reqwest::Client::new()
        .get(format!("{ep}/{}/", server.bucket()))
        .send()
        .await
        .unwrap();
    assert_eq!(unsigned.status(), StatusCode::FORBIDDEN);

    // With an IAM user the pair can go.
    let r = admin
        .post(format!("{ep}/_/api/admin/users"))
        .json(&serde_json::json!({
            "name": "ops",
            "permissions": [{"effect": "Allow", "actions": ["*"], "resources": ["*"]}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::CREATED);
    let r = remove().send().await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let body: serde_json::Value = r.json().await.unwrap();
    // Pins the whole success body (R10 moves the handler onto the config
    // write pipeline; the body must not change).
    assert_eq!(
        body,
        serde_json::json!({
            "removed": true,
            "warnings": [
                "IAM mode is active: the bootstrap SigV4 pair is only the fallback for an \
                 empty IAM database. IAM users (including 'legacy-admin', which carries the old \
                 pair) are unchanged; manage them in the Users panel.",
                "the removed access key id is also IAM user 'legacy-admin', which still signs \
                 S3 requests: delete or disable that user in the Users panel to revoke the key"
            ]
        }),
    );
    let access: serde_json::Value = admin
        .get(format!("{ep}/_/api/admin/config/section/access"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(access.get("access_key_id").is_none(), "{access}");
    let on_disk = std::fs::read_to_string(server.config_path()).unwrap();
    assert!(!on_disk.contains("BOOTKEY"), "{on_disk}");

    // Idempotent.
    let body: serde_json::Value = remove().send().await.unwrap().json().await.unwrap();
    assert_eq!(body["removed"], false, "{body}");
}

/// Review 4 config-2 (S7): a `${env:NAME}` that the boot file resolves may
/// be typed into ANY string field of an admin write, for example a bucket
/// `alias`. Its VALUE must not come back in a warning, an error or the
/// section diff, on any of the four config write/validate endpoints.
#[tokio::test]
async fn env_ref_values_never_echo_in_config_write_responses() {
    const SECRET: &str = "supersecretvalue-rv4-config2";
    let data = tempfile::TempDir::new().unwrap();
    let doc = format!(
        "access:\n  access_key_id: RV4KEY\n  secret_access_key: ${{env:RV4_SECRET}}\n\
         storage:\n  filesystem: {}\n\
         advanced:\n  listen_addr: {}\n  bootstrap_password_hash: \"{}\"\n",
        data.path().join("fs").display(),
        common::LISTEN_ADDR_PLACEHOLDER,
        common::TEST_BOOTSTRAP_PASSWORD_HASH
    );
    let server = TestServer::from_config_document(
        &doc,
        data,
        ("RV4KEY", SECRET),
        "releases",
        vec![("RV4_SECRET".to_string(), SECRET.to_string())],
    )
    .await;
    let admin = admin_http_client(&server.endpoint()).await;
    let url = |p: &str| format!("{}/_/api/admin/config/{p}", server.endpoint());
    let alias = json!({ "buckets": { "releases": { "alias": "${env:RV4_SECRET}" } } });

    let mut bodies = Vec::new();
    for path in ["section/storage/validate", "section/storage"] {
        let method = if path.ends_with("validate") {
            admin.post(url(path))
        } else {
            admin.put(url(path))
        };
        let resp = method.json(&alias).send().await.unwrap();
        bodies.push((path, resp.text().await.unwrap()));
    }
    let exported = admin
        .get(url("export"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let mut yaml: serde_yaml::Value = serde_yaml::from_str(&exported).unwrap();
    yaml["storage"]["buckets"]["downloads"] =
        serde_yaml::from_str("alias: ${env:RV4_SECRET}\n").unwrap();
    let yaml = serde_yaml::to_string(&yaml).unwrap();
    for path in ["validate", "apply"] {
        let resp = admin
            .post(url(path))
            .json(&json!({ "yaml": yaml }))
            .send()
            .await
            .unwrap();
        bodies.push((path, resp.text().await.unwrap()));
    }
    for (path, body) in &bodies {
        assert!(
            body.contains("alias"),
            "{path}: the alias warning or diff is missing: {body}"
        );
        assert!(
            !body.contains(SECRET),
            "{path} echoes the env value: {body}"
        );
    }
}

/// B088: a value resolved through DGP_CONFIG_ENV_ALLOWLIST (a name the boot
/// file does not use) must not echo in a validate or refused-apply response
/// either.
#[tokio::test]
async fn allowlisted_env_values_never_echo_in_config_write_responses() {
    const SECRET: &str = "allowlisted-secret-value-b088";
    let server = TestServer::builder()
        .env("AWS_B088_SECRET", SECRET)
        .env("DGP_CONFIG_ENV_ALLOWLIST", "AWS_*")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;
    let url = |p: &str| format!("{}/_/api/admin/config/{p}", server.endpoint());
    let alias = json!({ "buckets": { "releases": { "alias": "${env:AWS_B088_SECRET}" } } });
    let resp = admin
        .post(url("section/storage/validate"))
        .json(&alias)
        .send()
        .await
        .unwrap();
    let body = resp.text().await.unwrap();
    assert!(
        body.contains("alias"),
        "the alias warning or diff is missing: {body}"
    );
    assert!(!body.contains(SECRET), "validate echoed the value: {body}");
}

/// Review B6 (c43f7aae fixed the section surface only): a DOCUMENT validate
/// or apply that resolves an allowlisted name echoed its value.
#[tokio::test]
async fn allowlisted_env_values_never_echo_in_document_writes() {
    const SECRET: &str = "allowlisted-secret-value-b6doc";
    let server = TestServer::builder()
        .env("AWS_B6_SECRET", SECRET)
        .env("DGP_CONFIG_ENV_ALLOWLIST", "AWS_*")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;
    let url = |p: &str| format!("{}/_/api/admin/config/{p}", server.endpoint());
    let export = admin
        .get(url("export"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let mut doc: serde_yaml::Value = serde_yaml::from_str(&export).unwrap();
    let storage = doc
        .as_mapping_mut()
        .unwrap()
        .entry("storage".into())
        .or_insert_with(|| serde_yaml::Value::Mapping(Default::default()));
    let buckets = storage
        .as_mapping_mut()
        .unwrap()
        .entry("buckets".into())
        .or_insert_with(|| serde_yaml::Value::Mapping(Default::default()));
    buckets.as_mapping_mut().unwrap().insert(
        "releases".into(),
        serde_yaml::from_str("alias: ${env:AWS_B6_SECRET}").unwrap(),
    );
    let yaml = serde_yaml::to_string(&doc).unwrap();
    for op in ["validate", "apply"] {
        let body = admin
            .post(url(op))
            .json(&json!({ "yaml": yaml }))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(
            body.contains("alias"),
            "{op}: the alias warning is missing: {body}"
        );
        assert!(!body.contains(SECRET), "{op} echoed the value: {body}");
    }
}

/// #220 T7: a change that leaves S3 with no credential is refused by the
/// apply, and the section and document validate answer the same refusal.
#[tokio::test]
async fn validate_answers_the_lockout_refusal_of_the_apply() {
    // Open access, no IAM user: dropping `authentication: none` locks S3.
    let server = TestServer::builder().open_access().build().await;
    let admin = admin_http_client(&server.endpoint()).await;
    let url = |p: &str| format!("{}/_/api/admin/config/{p}", server.endpoint());
    let export = admin
        .get(url("export"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let mut doc: serde_yaml::Value = serde_yaml::from_str(&export).unwrap();
    let access = doc
        .as_mapping_mut()
        .unwrap()
        .entry("access".into())
        .or_insert_with(|| serde_yaml::Value::Mapping(Default::default()));
    access
        .as_mapping_mut()
        .unwrap()
        .insert("authentication".into(), serde_yaml::Value::Null);
    let yaml = serde_yaml::to_string(&doc).unwrap();
    let section = json!({ "authentication": null });

    async fn answer(r: reqwest::Response) -> (StatusCode, serde_json::Value) {
        let status = r.status();
        let body: serde_json::Value = r.json().await.unwrap_or_default();
        (status, body)
    }
    let apply = answer(
        admin
            .put(url("section/access"))
            .json(&section)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(apply.0, StatusCode::UNPROCESSABLE_ENTITY, "{:?}", apply.1);
    let error = apply.1["error"].as_str().unwrap_or_default().to_string();
    assert!(error.contains("without authentication"), "{:?}", apply.1);

    let section_validate = answer(
        admin
            .post(url("section/access/validate"))
            .json(&section)
            .send()
            .await
            .unwrap(),
    )
    .await;
    let doc_validate = answer(
        admin
            .post(url("validate"))
            .json(&json!({ "yaml": yaml }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let doc_apply = answer(
        admin
            .post(url("apply"))
            .json(&json!({ "yaml": yaml }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        doc_apply.0,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{:?}",
        doc_apply.1
    );
    // Each surface wraps the reason in its own stage prefix on apply only.
    for (name, got, want) in [
        ("section validate", &section_validate, &apply),
        ("document validate", &doc_validate, &doc_apply),
    ] {
        assert_eq!(got.0, want.0, "{name}: {:?}", got.1);
        let reason = got.1["error"].as_str().unwrap();
        assert!(
            reason.contains("without authentication"),
            "{name}: {reason}"
        );
        let applied = want.1["error"].as_str().unwrap();
        assert!(applied.ends_with(reason), "{name}: {reason} vs {applied}");
    }
}
