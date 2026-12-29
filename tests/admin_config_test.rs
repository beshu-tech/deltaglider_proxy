// SPDX-License-Identifier: BUSL-1.1

//! Integration tests for admin config hot-reload and backend CRUD.
//! All tests spawn a real proxy process and make real HTTP requests.

use crate::common;

use common::{admin_http_client, TestServer};
use reqwest::StatusCode;
use serde_json::json;

// ═══════════════════════════════════════════════════
// Config hot-reload
// ═══════════════════════════════════════════════════

#[tokio::test]
async fn test_config_get_returns_current_state() {
    let server = TestServer::builder()
        .auth("CFGKEY1", "CFGSECRET1")
        .max_delta_ratio(0.75)
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    let resp = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let cfg: serde_json::Value = resp.json().await.unwrap();
    assert!(cfg["max_delta_ratio"].is_number());
    assert!(cfg["backends"].is_array());
    assert!(cfg["auth_enabled"].is_boolean());
    assert!(cfg["bucket_policies"].is_object());
    assert!(cfg.get("tainted_fields").is_none(), "{cfg}");

    // The field-level PUT is gone: config writes are section or document writes.
    let put = admin
        .put(format!("{}/_/api/admin/config", server.endpoint()))
        .json(&json!({ "max_delta_ratio": 0.5 }))
        .send()
        .await
        .unwrap();
    assert_eq!(put.status(), StatusCode::METHOD_NOT_ALLOWED);
}

/// The client setup of the new UI points clients at `advanced.public_url`:
/// the admin config reports it, and a caller with no admin session gets
/// nothing (#213).
#[tokio::test]
async fn config_get_reports_the_public_url_to_admins_only() {
    let server = TestServer::builder()
        .auth("CFGKEY2", "CFGSECRET2")
        .env("DGP_PUBLIC_URL", "https://s3.example.test")
        .build()
        .await;
    let url = format!("{}/_/api/admin/config", server.endpoint());
    let admin = admin_http_client(&server.endpoint()).await;
    let cfg: serde_json::Value = admin.get(&url).send().await.unwrap().json().await.unwrap();
    assert_eq!(cfg["public_url"], "https://s3.example.test", "{cfg}");

    let anonymous = reqwest::Client::new().get(&url).send().await.unwrap();
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
    let body = anonymous.text().await.unwrap();
    assert!(!body.contains("s3.example.test"), "{body}");

    // Unset: null, and the UI uses the page origin.
    let plain = TestServer::builder()
        .auth("CFGKEY3", "CFGSECRET3")
        .build()
        .await;
    let admin = admin_http_client(&plain.endpoint()).await;
    let cfg: serde_json::Value = admin
        .get(format!("{}/_/api/admin/config", plain.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(cfg["public_url"].is_null(), "{cfg}");
}

#[tokio::test]
async fn test_config_update_bucket_policies_with_quota() {
    let server = TestServer::builder()
        .auth("CFGKEY3", "CFGSECRET3")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Set a bucket policy with quota
    let resp = admin
        .put(format!(
            "{}/_/api/admin/config/section/storage",
            server.endpoint()
        ))
        .json(&json!({
            "buckets": {
                "testbucket": {
                    "compression": false,
                    "quota_bytes": 1073741824
                }
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Verify
    let resp = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap();
    let cfg: serde_json::Value = resp.json().await.unwrap();
    let policies = &cfg["bucket_policies"]["testbucket"];
    assert_eq!(policies["compression"], false);
    assert_eq!(policies["quota_bytes"], 1073741824u64);
}

#[tokio::test]
async fn test_section_put_rejects_conflicting_public_and_prefixes() {
    let server = TestServer::builder()
        .auth("PUBCFK", "PUBCFSECRET")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    let resp = admin
        .put(format!(
            "{}/_/api/admin/config/section/storage",
            server.endpoint()
        ))
        .json(&json!({
            "buckets": {
                "conflict": {
                    "public": true,
                    "public_prefixes": ["releases/"]
                }
            }
        }))
        .send()
        .await
        .unwrap();
    // A section write refuses a policy that the YAML loader refuses.
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body = resp.text().await.unwrap();
    assert!(
        body.contains("conflict") && body.contains("public"),
        "the error must name the bucket and the conflict: {body}"
    );
    let cfg: serde_json::Value = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        cfg["bucket_policies"]["conflict"].is_null(),
        "the refused policy must not be stored: {cfg}"
    );
}

#[tokio::test]
async fn test_config_update_restart_required() {
    let server = TestServer::builder()
        .auth("CFGKEY4", "CFGSECRET4")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    let resp = admin
        .put(format!(
            "{}/_/api/admin/config/section/advanced",
            server.endpoint()
        ))
        .json(&json!({ "listen_addr": "0.0.0.0:9999" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["requires_restart"], true, "{body}");
    assert!(
        !body["restart_reasons"].as_array().unwrap().is_empty(),
        "{body}"
    );
}

/// A restart-only value is compared with the value the process runs with, not with the live
/// config: a change back to the running address needs no restart, and a pending one is listed.
#[tokio::test]
async fn test_restart_check_compares_with_the_running_value() {
    let server = TestServer::builder()
        .auth("CFGKEY4B", "CFGSECRET4B")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;
    let base = format!("{}/_/api/admin/config", server.endpoint());
    let config = || async {
        admin
            .get(&base)
            .send()
            .await
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap()
    };
    let put = |addr: String| {
        let admin = admin.clone();
        let url = format!("{base}/section/advanced");
        async move {
            let resp = admin
                .put(url)
                .json(&json!({ "listen_addr": addr }))
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            resp.json::<serde_json::Value>().await.unwrap()
        }
    };
    let before = config().await;
    let running = before["listen_addr"].as_str().unwrap().to_string();

    let first = put("0.0.0.0:9999".into()).await;
    assert_eq!(first["requires_restart"], true, "{first}");
    let pending = config().await["restart_pending"].clone();
    // Still pending: the same value again still needs the restart.
    assert_eq!(put("0.0.0.0:9999".into()).await["requires_restart"], true);

    let back = put(running).await;
    assert_eq!(back["requires_restart"], false, "{back}");
    assert_eq!(before["restart_pending"], json!([]));
    assert_eq!(pending, json!(["listen_addr"]));
    assert_eq!(config().await["restart_pending"], json!([]));
}

/// The engine is rebuilt on a cache_size_mb change, so the new reference
/// cache is live at once and the apply must not ask for a restart.
#[tokio::test]
async fn test_cache_size_change_is_live_without_restart() {
    let server = TestServer::builder()
        .auth("CFGKEY5", "CFGSECRET5")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    let resp = admin
        .put(format!(
            "{}/_/api/admin/config/section/advanced",
            server.endpoint()
        ))
        .json(&json!({ "cache_size_mb": 321 }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["requires_restart"], false, "{body}");

    let health: serde_json::Value = reqwest::get(format!("{}/_/health", server.endpoint()))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["cache_max_bytes"], 321u64 * 1024 * 1024, "{health}");
}

// ═══════════════════════════════════════════════════
// Backend CRUD
// ═══════════════════════════════════════════════════

#[tokio::test]
async fn test_backend_list() {
    let server = TestServer::builder()
        .auth("BEKEY1", "BESECRET1")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    let resp = admin
        .get(format!("{}/_/api/admin/backends", server.endpoint()))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let body: serde_json::Value = resp.json().await.unwrap();
    assert!(body["backends"].is_array());
}

/// A name in use is refused before the path and the probe are judged: the answer is "name exists", not the probe failure.
#[tokio::test]
async fn a_backend_name_in_use_is_refused_before_the_probe() {
    let server = TestServer::builder()
        .auth("BEKEY3", "BESECRET3")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;
    let url = format!("{}/_/api/admin/backends", server.endpoint());
    let tmp = tempfile::tempdir().unwrap();
    let first = admin
        .post(&url)
        .json(
            &json!({ "name": "twin", "type": "filesystem", "path": tmp.path().to_str().unwrap() }),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(first.status(), StatusCode::CREATED);
    // The same name, a path that the probe refuses (it holds no data directory).
    let empty = tempfile::tempdir().unwrap();
    std::fs::write(empty.path().join("x"), b"x").unwrap();
    let second = admin
        .post(&url)
        .json(&json!({ "name": "twin", "type": "filesystem", "path": empty.path().to_str().unwrap() }))
        .send()
        .await
        .unwrap();
    assert_eq!(second.status(), StatusCode::CONFLICT);
    let body: serde_json::Value = second.json().await.unwrap();
    assert_eq!(body["error"], "Backend 'twin' already exists.", "{body}");
}

#[tokio::test]
async fn test_backend_create_and_delete_filesystem() {
    let server = TestServer::builder()
        .auth("BEKEY2", "BESECRET2")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().to_str().unwrap();

    // Create
    let resp = admin
        .post(format!("{}/_/api/admin/backends", server.endpoint()))
        .json(&json!({
            "name": "test-fs-backend",
            "type": "filesystem",
            "path": path
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);

    // Verify in list
    let resp = admin
        .get(format!("{}/_/api/admin/backends", server.endpoint()))
        .send()
        .await
        .unwrap();
    let body: serde_json::Value = resp.json().await.unwrap();
    let backends = body["backends"].as_array().unwrap();
    assert!(
        backends.iter().any(|b| b["name"] == "test-fs-backend"),
        "Created backend should appear in list"
    );

    // Create a second backend so the first isn't the only/default one
    let tmp2 = tempfile::tempdir().unwrap();
    let path2 = tmp2.path().to_str().unwrap();
    let resp = admin
        .post(format!("{}/_/api/admin/backends", server.endpoint()))
        .json(&json!({
            "name": "test-fs-backend-2",
            "type": "filesystem",
            "path": path2,
            "set_default": true
        }))
        .header("x-dgp-confirm-storage-change", "route:default")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);

    // Now delete the first (non-default) backend
    let resp = admin
        .delete(format!(
            "{}/_/api/admin/backends/test-fs-backend",
            server.endpoint()
        ))
        .header("x-dgp-confirm-storage-change", "backend:test-fs-backend")
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "Should be able to delete non-default backend"
    );

    // Verify removed
    let resp = admin
        .get(format!("{}/_/api/admin/backends", server.endpoint()))
        .send()
        .await
        .unwrap();
    let body: serde_json::Value = resp.json().await.unwrap();
    let backends = body["backends"].as_array().unwrap();
    assert!(
        !backends.iter().any(|b| b["name"] == "test-fs-backend"),
        "Deleted backend should not appear in list"
    );
}

// ═══════════════════════════════════════════════════
// Phase 1 — Document-level config operations
// ═══════════════════════════════════════════════════

#[tokio::test]
async fn test_config_export_returns_yaml_with_secrets_redacted() {
    let server = TestServer::builder()
        .auth("EXPORTKEY", "EXPORTSECRETVALUE")
        .max_delta_ratio(0.42)
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    let resp = admin
        .get(format!("{}/_/api/admin/config/export", server.endpoint()))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let ct = resp.headers().get("content-type").unwrap();
    assert!(
        ct.to_str().unwrap().contains("yaml"),
        "content-type should indicate YAML, got {:?}",
        ct
    );
    let body = resp.text().await.unwrap();

    // Non-secret fields survive
    assert!(body.contains("0.42"), "max_delta_ratio should be present");
    // SigV4 creds must be redacted.
    assert!(
        !body.contains("EXPORTSECRETVALUE"),
        "SigV4 secret must be redacted from export, got: {body}"
    );
    // The access key id is an identifier, not a secret: it stays visible.
    assert!(
        body.contains("EXPORTKEY"),
        "the SigV4 access key id should be in the export, got: {body}"
    );
}

#[tokio::test]
async fn test_config_defaults_returns_schema() {
    let server = TestServer::builder()
        .auth("DEFKEY", "DEFSECRET")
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
    // The canonical (sectioned) document, like the export.
    assert_eq!(schema["title"], "SectionedConfig");
    assert!(
        schema["properties"]["advanced"].is_object(),
        "schema must describe the advanced section"
    );
    assert!(
        schema["properties"]["listen_addr"].is_null(),
        "flat root key"
    );
}

#[tokio::test]
async fn test_config_validate_accepts_valid_yaml() {
    let server = TestServer::builder()
        .auth("VALKEY", "VALSECRET")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    let yaml = r#"
storage:
  filesystem: /tmp/dgp-validate-test
advanced:
  listen_addr: "127.0.0.1:9999"
  max_delta_ratio: 0.5
"#;

    // The document moves the default backend: the request confirms that row.
    let resp = admin
        .post(format!("{}/_/api/admin/config/validate", server.endpoint()))
        .header("x-dgp-confirm-storage-change", "backend:default")
        .json(&json!({ "yaml": yaml }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["ok"], true);
    assert!(body["error"].is_null());
}

#[tokio::test]
async fn test_config_validate_rejects_malformed_yaml() {
    let server = TestServer::builder()
        .auth("VALKEY2", "VALSECRET2")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Structurally invalid: max_delta_ratio must be a number, not a mapping.
    let resp = admin
        .post(format!("{}/_/api/admin/config/validate", server.endpoint()))
        .json(&json!({ "yaml": "advanced:\n  max_delta_ratio:\n    not: a number\n" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["ok"], false);
    assert!(body["error"].is_string());
}

#[tokio::test]
async fn test_config_validate_reports_warnings_for_suspicious_values() {
    let server = TestServer::builder()
        .auth("VALKEY3", "VALSECRET3")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Valid YAML but max_delta_ratio out of [0, 1] — should warn, not fail.
    let yaml = r#"
storage:
  filesystem: /tmp/dgp-warn-test
advanced:
  listen_addr: "127.0.0.1:9000"
  max_delta_ratio: 1.5
"#;
    let resp = admin
        .post(format!("{}/_/api/admin/config/validate", server.endpoint()))
        .header("x-dgp-confirm-storage-change", "backend:default")
        .json(&json!({ "yaml": yaml }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["ok"], true);
    let warnings = body["warnings"].as_array().unwrap();
    assert!(
        warnings
            .iter()
            .any(|w| w.as_str().unwrap().contains("max_delta_ratio")),
        "expected warning about out-of-range max_delta_ratio, got {warnings:?}"
    );
}

#[tokio::test]
async fn test_config_validate_rejects_lifecycle_delete_without_expire_after() {
    // Root-cause fix: a delete-action lifecycle rule missing `expire_after` can
    // NEVER run, so it's a fatal config error — /validate and /apply must
    // reject with 400 (not accept it as a warning and then fail every scheduler
    // tick → the Jobs FAILED row → the preview 500 the user hit). See
    // lifecycle::planner::lifecycle_rule_errors + parse_and_validate_yaml.
    let server = TestServer::builder()
        .auth("LCPREVIEW", "LCSECRET")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    let yaml = r#"
advanced:
  listen_addr: "127.0.0.1:9000"
storage:
  filesystem: /tmp/dgp-lifecycle-validate-test
  lifecycle:
    enabled: true
    tick_interval: "1h"
    rules:
      - name: expire-old
        enabled: true
        bucket: bucket-b
        prefix: ""
        # delete action, NO expire_after — fatal.
        batch_size: 100
        include_globs: ["old/**"]
        exclude_globs: []
"#;

    // /validate: dry-run → 400 + error naming the missing field.
    let resp = admin
        .post(format!("{}/_/api/admin/config/validate", server.endpoint()))
        .json(&json!({ "yaml": yaml }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "validate must reject delete rule missing expire_after with 400"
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

    // /apply: same rejection — the bad rule never enters running config.
    let resp = admin
        .post(format!("{}/_/api/admin/config/apply", server.endpoint()))
        .json(&json!({ "yaml": yaml }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "apply must reject delete rule missing expire_after with 400"
    );
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["applied"], false);
    assert!(
        body["error"]
            .as_str()
            .unwrap_or("")
            .contains("requires expire_after"),
        "error must name the missing field: {body}"
    );
}

/// A document that the lifecycle gate refuses still reports its parse-time
/// warnings, and `/validate` reports the same ones as `/apply`.
#[tokio::test]
async fn test_config_validate_refusal_keeps_the_apply_warnings() {
    let server = TestServer::builder()
        .auth("VALWARN", "VALWARNSECRET")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;
    let yaml = r#"
advanced:
  listen_addr: "127.0.0.1:9000"
  max_delta_ratio: 1.5
storage:
  filesystem: /tmp/dgp-validate-warn-refusal
  lifecycle:
    enabled: true
    tick_interval: "1h"
    rules:
      - name: expire-old
        enabled: true
        bucket: bucket-b
        prefix: ""
        batch_size: 100
        include_globs: ["old/**"]
        exclude_globs: []
"#;
    let mut answers = Vec::new();
    for route in ["validate", "apply"] {
        let resp = admin
            .post(format!("{}/_/api/admin/config/{route}", server.endpoint()))
            .json(&json!({ "yaml": yaml }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{route}");
        let body: serde_json::Value = resp.json().await.unwrap();
        answers.push(body["warnings"].clone());
    }
    assert!(
        answers[1]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w.as_str().unwrap_or("").contains("max_delta_ratio")),
        "apply warns: {:?}",
        answers[1]
    );
    assert_eq!(answers[0], answers[1], "validate = apply");
}

#[tokio::test]
async fn test_config_apply_hot_reloads_ratio() {
    let server = TestServer::builder()
        .auth("APPLYKEY", "APPLYSECRET")
        .max_delta_ratio(0.75)
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // First export to get a canonical full doc (with secrets redacted).
    let exported = admin
        .get(format!("{}/_/api/admin/config/export", server.endpoint()))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();

    // Flip max_delta_ratio to 0.3. The canonical exporter nests it under
    // `advanced:` in the Phase 3 sectioned shape, so we parse→mutate
    // →reserialize via serde_yaml::Value rather than doing fragile
    // line-prefix matching.
    let mut doc: serde_yaml::Value = serde_yaml::from_str(&exported).unwrap();
    let map = doc.as_mapping_mut().unwrap();
    let advanced_key = serde_yaml::Value::String("advanced".into());
    let advanced = map
        .entry(advanced_key)
        .or_insert_with(|| serde_yaml::Value::Mapping(serde_yaml::Mapping::new()));
    advanced.as_mapping_mut().unwrap().insert(
        "max_delta_ratio".into(),
        serde_yaml::Value::Number(serde_yaml::Number::from(0.3)),
    );
    let modified = serde_yaml::to_string(&doc).unwrap();

    let resp = admin
        .post(format!("{}/_/api/admin/config/apply", server.endpoint()))
        .json(&json!({ "yaml": modified }))
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let text = resp.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "apply should succeed, body: {text}");
    let body: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["applied"], true);
    assert!(body["error"].is_null());

    // GET /config now reflects the new ratio.
    let cfg: serde_json::Value = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        (cfg["max_delta_ratio"].as_f64().unwrap() - 0.3).abs() < 1e-6,
        "max_delta_ratio should be 0.3 after apply, got {}",
        cfg["max_delta_ratio"]
    );
}

#[tokio::test]
async fn test_config_apply_rejects_bad_yaml_without_state_change() {
    let server = TestServer::builder()
        .auth("APPLY2KEY", "APPLY2SECRET")
        .max_delta_ratio(0.77)
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // max_delta_ratio needs to be a number; feeding a map here makes this
    // YAML syntactically legal but structurally invalid for Config → parse
    // fails at typed-deserialization time.
    let resp = admin
        .post(format!("{}/_/api/admin/config/apply", server.endpoint()))
        .json(&json!({ "yaml": "advanced:\n  max_delta_ratio:\n    not: a number\n" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["applied"], false);

    // State must be unchanged.
    let cfg: serde_json::Value = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        (cfg["max_delta_ratio"].as_f64().unwrap() - 0.77).abs() < 1e-6,
        "max_delta_ratio should be unchanged after failed apply"
    );
}

/// X-ray H8/H19: a config-apply that would PUBLISH a public prefix AND fails a
/// declarative-IAM gate must publish NEITHER. Before the pre-commit gate,
/// apply_config_transition published the new public-prefix + admission snapshot
/// (step 4) BEFORE the declarative reconcile gate (step 4c) could fail — so a
/// "rejected" apply left the just-refused prefix LIVE and anonymously readable,
/// while cfg/disk reverted (a security-relevant split-brain reported as "no
/// state changed"). Here the applied doc marks a prefix public AND flips
/// iam_mode→declarative with empty IAM against a non-empty DB (trips the
/// empty-YAML gate). The apply must be rejected AND an anonymous GET under the
/// would-be-public prefix must STILL be denied — proving the snapshot never
/// published.
#[tokio::test]
async fn test_config_apply_rejected_iam_gate_does_not_publish_public_prefix() {
    let bucket = "h8bucket";
    let server = TestServer::builder()
        .bucket(bucket)
        .auth("H8KEY", "H8SECRETKEY1234567890")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Seed an object under the prefix we'll try to make public, using signed creds.
    let signed = aws_sdk_s3::Client::from_conf(
        aws_sdk_s3::Config::builder()
            .retry_config(aws_sdk_s3::config::retry::RetryConfig::disabled())
            .credentials_provider(aws_sdk_s3::config::Credentials::new(
                "H8KEY",
                "H8SECRETKEY1234567890",
                None,
                None,
                "test",
            ))
            .region(aws_sdk_s3::config::Region::new("us-east-1"))
            .endpoint_url(server.endpoint())
            .force_path_style(true)
            .behavior_version(aws_sdk_s3::config::BehaviorVersion::latest())
            .build(),
    );
    signed
        .put_object()
        .bucket(bucket)
        .key("downloads/pub.txt")
        .body(aws_sdk_s3::primitives::ByteStream::from_static(
            b"secret-bytes",
        ))
        .send()
        .await
        .expect("seed PUT");

    // Seed a GUI user so the DB is non-empty — the empty-YAML gate only fires
    // when a gui→declarative flip would wipe existing rows.
    let resp = admin
        .post(format!("{}/_/api/admin/users", server.endpoint()))
        .json(&json!({
            "name": "seed-user",
            "access_key_id": "AKIASEED00000001",
            "secret_access_key": "seed-secret-0001",
            "permissions": [{ "effect": "Allow", "actions": ["read"], "resources": ["*"] }]
        }))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success(), "seed user must be created");

    // Export the canonical doc, then mutate it: mark downloads/ public on the
    // bucket AND flip access.iam_mode→declarative with NO iam_users.
    let exported = admin
        .get(format!("{}/_/api/admin/config/export", server.endpoint()))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let mut doc: serde_yaml::Value = serde_yaml::from_str(&exported).unwrap();
    let map = doc.as_mapping_mut().unwrap();
    let storage = map
        .entry(serde_yaml::Value::String("storage".into()))
        .or_insert_with(|| serde_yaml::Value::Mapping(serde_yaml::Mapping::new()));
    let buckets = storage
        .as_mapping_mut()
        .unwrap()
        .entry(serde_yaml::Value::String("buckets".into()))
        .or_insert_with(|| serde_yaml::Value::Mapping(serde_yaml::Mapping::new()));
    let mut policy = serde_yaml::Mapping::new();
    policy.insert(
        "public_prefixes".into(),
        serde_yaml::Value::Sequence(vec![serde_yaml::Value::String("downloads/".into())]),
    );
    buckets
        .as_mapping_mut()
        .unwrap()
        .insert(bucket.into(), serde_yaml::Value::Mapping(policy));
    let access = map
        .entry(serde_yaml::Value::String("access".into()))
        .or_insert_with(|| serde_yaml::Value::Mapping(serde_yaml::Mapping::new()));
    access.as_mapping_mut().unwrap().insert(
        "iam_mode".into(),
        serde_yaml::Value::String("declarative".into()),
    );
    let modified = serde_yaml::to_string(&doc).unwrap();

    let resp = admin
        .post(format!("{}/_/api/admin/config/apply", server.endpoint()))
        .json(&json!({ "yaml": modified }))
        .send()
        .await
        .unwrap();
    assert!(
        !resp.status().is_success(),
        "apply must be rejected by the empty-YAML declarative gate"
    );

    // The would-be-public prefix must NOT be live: an anonymous GET is denied.
    let anon = reqwest::Client::new();
    let resp = anon
        .get(format!(
            "{}/{}/downloads/pub.txt",
            server.endpoint(),
            bucket
        ))
        .send()
        .await
        .unwrap();
    assert!(
        resp.status().as_u16() == 401 || resp.status().as_u16() == 403,
        "a rejected apply must not publish the public prefix — anonymous GET must \
         stay denied (H8/H19), got {}",
        resp.status()
    );
}

#[tokio::test]
async fn test_config_export_apply_export_is_idempotent() {
    // Plan's Phase 1 acceptance criterion: export → apply → export must
    // produce byte-identical YAML. Any drift here means apply is not truly
    // atomic-full-document semantics and operators can't trust round-trips.
    let server = TestServer::builder()
        .auth("IDEMKEY", "IDEMSECRET")
        .max_delta_ratio(0.55)
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    let first_export = admin
        .get(format!("{}/_/api/admin/config/export", server.endpoint()))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();

    // Apply it unchanged. Must succeed without touching anything semantically.
    let resp = admin
        .post(format!("{}/_/api/admin/config/apply", server.endpoint()))
        .json(&json!({ "yaml": first_export }))
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let text = resp.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "apply should succeed, body: {text}");

    let second_export = admin
        .get(format!("{}/_/api/admin/config/export", server.endpoint()))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();

    assert_eq!(
        first_export, second_export,
        "export → apply → export must be byte-identical"
    );
}

#[tokio::test]
async fn test_config_apply_preserves_sigv4_secret_on_redacted_roundtrip() {
    // Critical safety invariant: exported YAML has secrets redacted; when
    // POSTed back via apply, the server MUST preserve the runtime secret
    // rather than clearing it. Otherwise every "Copy as YAML → edit → apply"
    // round-trip would silently break auth.
    let server = TestServer::builder()
        .auth("PRESERVEKEY", "PRESERVESECRETVALUE")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Export (secrets redacted in the YAML).
    let exported = admin
        .get(format!("{}/_/api/admin/config/export", server.endpoint()))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        !exported.contains("PRESERVESECRETVALUE"),
        "precondition: export should redact the secret"
    );

    // Apply the exported-as-is YAML — no edits, secrets still absent.
    let resp = admin
        .post(format!("{}/_/api/admin/config/apply", server.endpoint()))
        .json(&json!({ "yaml": exported }))
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let text = resp.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "apply should succeed, body: {text}");
    let body: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["applied"], true);

    // auth_enabled must still be true and access_key_id preserved.
    let cfg: serde_json::Value = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cfg["auth_enabled"], true);
    assert_eq!(cfg["access_key_id"], "PRESERVEKEY");
}

/// Document-level apply must preserve webhook header secrets across a redacted
/// export → apply round-trip — the same contract as SigV4 above, for the
/// event-destination header values masked by `redact_all_secrets`.
/// Without the `preserve_event_delivery_secrets` call in `preserve_runtime_secrets`,
/// "Export YAML → Import YAML" (or any GitOps round-trip) would persist the
/// literal sentinel as the bearer token.
#[tokio::test]
async fn test_config_apply_preserves_webhook_header_secret_on_redacted_roundtrip() {
    let server = TestServer::builder()
        .auth("WHDOCKEY", "WHDOCSECRET")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Seed a webhook with a secret header via the section API.
    let put = admin
        .put(format!(
            "{}/_/api/admin/config/section/advanced",
            server.endpoint()
        ))
        .json(&json!({
            "event_delivery": {
                "enabled": true,
                "destinations": [{
                    "name": "ops", "type": "webhook", "url": "https://hooks.example.com/dg",
                    "headers": { "Authorization": "Bearer WEBHOOK-DOC-TOKEN" }
                }]
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(put.status(), StatusCode::OK, "seed PUT must succeed");

    // Export the full document — the header value must be redacted.
    let exported = admin
        .get(format!("{}/_/api/admin/config/export", server.endpoint()))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        !exported.contains("WEBHOOK-DOC-TOKEN"),
        "precondition: export must redact the webhook header secret, got:\n{exported}"
    );
    assert!(
        exported.contains("__redacted__"),
        "precondition: export should carry the redaction sentinel"
    );

    // Apply the exported-as-is YAML (the Export→Import round-trip).
    let resp = admin
        .post(format!("{}/_/api/admin/config/apply", server.endpoint()))
        .json(&json!({ "yaml": exported }))
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let text = resp.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "apply should succeed, body: {text}");

    // The real token must survive in the persisted config (NOT clobbered with
    // "__redacted__"). Re-export and confirm the sentinel is still a *mask* over
    // a real value by checking the persisted YAML on disk holds the real token.
    let persisted = std::fs::read_to_string(server.config_path()).expect("read persisted config");
    assert!(
        persisted.contains("Bearer WEBHOOK-DOC-TOKEN"),
        "real webhook token must survive document apply, persisted config:\n{persisted}"
    );
    assert!(
        !persisted.contains("__redacted__"),
        "persisted config must NOT contain the sentinel (it would mean the token was clobbered)"
    );
}

// ═══════════════════════════════════════════════════
// Phase 1 — audit-driven correctness regressions
// ═══════════════════════════════════════════════════

#[tokio::test]
async fn test_apply_rejects_empty_yaml_body() {
    let server = TestServer::builder()
        .auth("EMPTYK", "EMPTYS")
        .max_delta_ratio(0.42)
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Empty YAML would silently deserialize to Config::default() without this
    // guard — catastrophic for any non-default deployment.
    for body in ["", "   ", "\n\n", "\t  \n  "] {
        let resp = admin
            .post(format!("{}/_/api/admin/config/apply", server.endpoint()))
            .json(&json!({ "yaml": body }))
            .send()
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "empty YAML {body:?} should be rejected"
        );
    }

    // State unchanged.
    let cfg: serde_json::Value = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!((cfg["max_delta_ratio"].as_f64().unwrap() - 0.42).abs() < 1e-6);
}

#[tokio::test]
async fn test_apply_rejects_invalid_log_level_before_swap() {
    let server = TestServer::builder()
        .auth("LOGFK", "LOGFS")
        .max_delta_ratio(0.42)
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    let exported = admin
        .get(format!("{}/_/api/admin/config/export", server.endpoint()))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();

    // Inject an EnvFilter-rejecting log_level. The canonical exporter
    // elides `log_level:` when it equals default, so we parse the exported
    // YAML as a serde_yaml::Value, splice log_level into the advanced
    // section (creating it if absent), and reserialize. This survives
    // whether `advanced:` already exists (merged) or not (created).
    let mut doc: serde_yaml::Value = serde_yaml::from_str(&exported).unwrap();
    let map = doc.as_mapping_mut().unwrap();
    let advanced_key = serde_yaml::Value::String("advanced".into());
    let advanced = map
        .entry(advanced_key)
        .or_insert_with(|| serde_yaml::Value::Mapping(serde_yaml::Mapping::new()));
    advanced
        .as_mapping_mut()
        .unwrap()
        .insert("log_level".into(), "!!!not-a-valid-filter".into());
    let modified = serde_yaml::to_string(&doc).unwrap();

    let resp = admin
        .post(format!("{}/_/api/admin/config/apply", server.endpoint()))
        .json(&json!({ "yaml": modified }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    // Runtime max_delta_ratio unchanged — apply must have refused BEFORE any state swap.
    let cfg: serde_json::Value = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!((cfg["max_delta_ratio"].as_f64().unwrap() - 0.42).abs() < 1e-6);
}

#[tokio::test]
async fn test_apply_rejects_bootstrap_password_hash_change() {
    let server = TestServer::builder().auth("BOOTFK", "BOOTFS").build().await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Build a YAML with an unrelated bcrypt hash. The real hash is server-
    // generated and not exposed via any read endpoint, so any operator-
    // provided hash is by definition different from the runtime one.
    let yaml = r#"
storage:
  filesystem: /tmp/dgp-bootstrap-reject
advanced:
  listen_addr: "127.0.0.1:9000"
  max_delta_ratio: 0.5
  bootstrap_password_hash: "$2b$12$abcdefghijklmnopqrstuvAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
  log_level: "info"
"#;

    let resp = admin
        .post(format!("{}/_/api/admin/config/apply", server.endpoint()))
        .json(&json!({ "yaml": yaml }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::FORBIDDEN,
        "apply must refuse bootstrap password changes"
    );
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["applied"], false);
    assert_eq!(body["persisted"], false);
    assert!(body["error"]
        .as_str()
        .unwrap()
        .contains("bootstrap password hash"));
}

#[tokio::test]
async fn test_apply_response_has_persisted_field() {
    // Happy path: persisted must be true and the HTTP status must be 200.
    let server = TestServer::builder()
        .auth("PERSFK", "PERSFS")
        .max_delta_ratio(0.55)
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    let exported = admin
        .get(format!("{}/_/api/admin/config/export", server.endpoint()))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();

    let resp = admin
        .post(format!("{}/_/api/admin/config/apply", server.endpoint()))
        .json(&json!({ "yaml": exported }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["applied"], true);
    assert_eq!(
        body["persisted"], true,
        "happy-path apply must set persisted: true"
    );
}

#[tokio::test]
async fn test_apply_refuses_asymmetric_sigv4_credentials_without_iam_users() {
    // The operator sets only a NEW access_key_id on the incoming YAML. We
    // must NOT cross-wire the runtime secret_access_key with it — that would
    // produce a plausibly-authenticated state that silently fails at
    // signature verification. With no IAM users, the result has no pair at
    // all, so the apply is refused (it used to turn S3 auth off).
    let server = TestServer::builder()
        .auth("ASYMK", "ASYMSECRET")
        .max_delta_ratio(0.5)
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    let exported = admin
        .get(format!("{}/_/api/admin/config/export", server.endpoint()))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();

    // Set only access_key_id; leave secret_access_key absent (= redacted None).
    // The canonical exporter nests SigV4 creds under `access:` (Phase 3+
    // sectioned shape), so we parse→mutate→reserialize instead of
    // line-prefix matching.
    let mut doc: serde_yaml::Value = serde_yaml::from_str(&exported).unwrap();
    let map = doc.as_mapping_mut().unwrap();
    let access_key = serde_yaml::Value::String("access".into());
    let access = map
        .entry(access_key)
        .or_insert_with(|| serde_yaml::Value::Mapping(serde_yaml::Mapping::new()));
    let access_map = access.as_mapping_mut().unwrap();
    access_map.insert("access_key_id".into(), "NEWKEY".into());
    // Drop the redacted secret key sibling if any test framework left it.
    access_map.remove(serde_yaml::Value::String("secret_access_key".into()));
    let modified = serde_yaml::to_string(&doc).unwrap();

    let resp = admin
        .post(format!("{}/_/api/admin/config/apply", server.endpoint()))
        .json(&json!({ "yaml": modified }))
        .send()
        .await
        .unwrap();
    // Without IAM users the half pair would turn authentication off (the
    // secret is not cross-wired, so no pair is left): the apply is refused
    // and the running pair stays.
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = resp.text().await.unwrap();
    assert!(body.contains("without authentication"), "{body}");
    let cfg: serde_json::Value = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cfg["auth_enabled"], true);
    assert_eq!(cfg["access_key_id"], "ASYMK");
}

/// Review 4 config-1: an apply refused at the auth step must not leave the
/// engine it rebuilt serving. The document changes an engine field
/// (`max_object_size`) AND removes the SigV4 pair: the auth refusal came
/// after the engine store, so the 1 KiB limit went live over a config that
/// still said the old limit.
#[tokio::test]
async fn test_refused_apply_leaves_the_running_engine_unchanged() {
    let server = TestServer::builder().build().await;
    let admin = admin_http_client(&server.endpoint()).await;
    let s3 = server.s3_client().await;
    let put_4k = |key: &'static str| {
        s3.put_object()
            .bucket(server.bucket())
            .key(key)
            .body(aws_sdk_s3::primitives::ByteStream::from(vec![7u8; 4096]))
            .send()
    };
    put_4k("before.bin").await.expect("4 KiB PUT before apply");

    let exported = admin
        .get(format!("{}/_/api/admin/config/export", server.endpoint()))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let mut doc: serde_yaml::Value = serde_yaml::from_str(&exported).unwrap();
    let map = doc.as_mapping_mut().unwrap();
    let advanced = map
        .entry("advanced".into())
        .or_insert_with(|| serde_yaml::Value::Mapping(Default::default()));
    advanced
        .as_mapping_mut()
        .unwrap()
        .insert("max_object_size".into(), 1024.into());
    let access = map
        .entry("access".into())
        .or_insert_with(|| serde_yaml::Value::Mapping(Default::default()));
    access
        .as_mapping_mut()
        .unwrap()
        .insert("access_key_id".into(), "".into());
    let modified = serde_yaml::to_string(&doc).unwrap();

    let resp = admin
        .post(format!("{}/_/api/admin/config/apply", server.endpoint()))
        .json(&json!({ "yaml": modified }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["applied"], false, "{body}");

    let cfg: serde_json::Value = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_ne!(cfg["max_object_size"], 1024, "{cfg}");
    put_4k("after.bin")
        .await
        .expect("the refused apply must not install its 1 KiB limit");
}

#[tokio::test]
async fn test_backend_mutations_persist_to_configured_file_not_cwd_default() {
    // Regression coverage for a latent bug in `api/admin/backends.rs`:
    // two `persist_to_file` sites used a hardcoded CWD-relative filename
    // instead of `active_config_path(&state)`. When the operator had
    // launched with `--config /some/other/path`, admin-API backend
    // creations silently wrote to the wrong file — the in-memory config
    // had the new backend, the file the server reloaded from on restart
    // did not. This test verifies the fix: a backend create made via the
    // admin API is readable back from the SAME config file the server
    // was spawned with.
    let server = TestServer::builder()
        .auth("PERSISTKEY", "PERSISTSECRET")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    let tmp = tempfile::tempdir().unwrap();
    let backend_path = tmp.path().to_str().unwrap();

    // Create a backend via the admin API. This mutates state.config AND
    // must persist to the configured file.
    let resp = admin
        .post(format!("{}/_/api/admin/backends", server.endpoint()))
        .json(&json!({
            "name": "persist-regression-backend",
            "type": "filesystem",
            "path": backend_path
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);

    // Read the config file the server was spawned with — the new backend
    // must appear here. If the fix regresses, the file will not contain
    // the backend (it went to a CWD-relative default instead).
    let on_disk = std::fs::read_to_string(server.config_path()).unwrap();
    assert!(
        on_disk.contains("persist-regression-backend"),
        "backend must be persisted to the configured file ({}); instead its contents are: {}",
        server.config_path().display(),
        on_disk
    );
}

// ═══════════════════════════════════════════════════
// Hygiene pass #2 — audit-driven regression coverage
// ═══════════════════════════════════════════════════

#[tokio::test]
async fn test_section_put_rejects_invalid_log_level() {
    // A bad filter must never reach `cfg.log_level` or the file.
    let server = TestServer::builder()
        .auth("PATCHLL", "PATCHLLSECRET")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Baseline log level before the attempt.
    let before: serde_json::Value = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let baseline = before["log_level"].as_str().unwrap().to_string();

    let resp = admin
        .put(format!(
            "{}/_/api/admin/config/section/advanced",
            server.endpoint()
        ))
        .json(&json!({ "log_level": "!!!invalid filter!!!" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body = resp.text().await.unwrap();
    assert!(body.contains("log_level"), "{body}");

    // Invalid filter must NOT have been stored.
    let after: serde_json::Value = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        after["log_level"].as_str().unwrap(),
        baseline,
        "bad filter must not be persisted to runtime config"
    );
}

// ═══════════════════════════════════════════════════
// Phase 3a — sectioned YAML dogfood
// ═══════════════════════════════════════════════════

/// End-to-end GitOps dogfood: the server's own canonical YAML export,
/// when POSTed back to /apply, is a no-op. The exporter is sectioned
/// (Phase 3), and the apply handler routes through the dual-shape
/// deserializer — this test verifies both sides stay in sync.
#[tokio::test]
async fn test_export_apply_roundtrip_is_noop_sectioned_shape() {
    let server = TestServer::builder()
        .auth("DOGFOOD", "DOGSECRET")
        .max_delta_ratio(0.42)
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Export the live config.
    let exported = admin
        .get(format!("{}/_/api/admin/config/export", server.endpoint()))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();

    // Must be the sectioned shape — has at least one section key at
    // the top, no flat top-level config field.
    let doc: serde_yaml::Value = serde_yaml::from_str(&exported).unwrap();
    let map = doc.as_mapping().expect("root must be a mapping");
    let root_keys: std::collections::BTreeSet<&str> =
        map.keys().filter_map(|k| k.as_str()).collect();
    let section_keys: std::collections::BTreeSet<&str> =
        ["admission", "access", "storage", "advanced"]
            .into_iter()
            .collect();
    assert!(
        !root_keys.is_disjoint(&section_keys),
        "exported YAML must include at least one section key (admission/access/storage/advanced); got keys: {root_keys:?}"
    );
    assert!(
        !root_keys.contains("listen_addr"),
        "exported YAML must not have flat `listen_addr:` at the root — it should be under `advanced:`. Got keys: {root_keys:?}"
    );

    // Apply the exported YAML back. This must be a clean no-op on
    // in-memory state.
    let resp = admin
        .post(format!("{}/_/api/admin/config/apply", server.endpoint()))
        .json(&json!({ "yaml": exported }))
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let text = resp.text().await.unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "sectioned-shape apply must succeed, body: {text}"
    );
    let body: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["applied"], true);

    // Verify runtime state is unchanged.
    let cfg: serde_json::Value = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        (cfg["max_delta_ratio"].as_f64().unwrap() - 0.42).abs() < 1e-6,
        "max_delta_ratio must survive export→apply round-trip, got {}",
        cfg["max_delta_ratio"]
    );
}

/// The apply refuses a document in the removed flat shape and names the
/// section of each root field; the running config stays.
#[tokio::test]
async fn test_apply_refuses_the_flat_shape() {
    let server = TestServer::builder()
        .auth("LEGACY", "LEGACYSECRET")
        .max_delta_ratio(0.75)
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;
    let flat_yaml = r#"
max_delta_ratio: 0.2
access_key_id: "LEGACY"
secret_access_key: "LEGACYSECRET"
"#;
    let resp = admin
        .post(format!("{}/_/api/admin/config/apply", server.endpoint()))
        .json(&json!({ "yaml": flat_yaml }))
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let text = resp.text().await.unwrap();
    assert_eq!(status, StatusCode::BAD_REQUEST, "{text}");
    assert!(
        text.contains("`max_delta_ratio` → `advanced.max_delta_ratio`")
            && text.contains("`access_key_id` → `access.access_key_id`"),
        "{text}"
    );
    let cfg: serde_json::Value = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!((cfg["max_delta_ratio"].as_f64().unwrap() - 0.75).abs() < 1e-6);
}

/// Full-document validate and apply split warnings like the section
/// endpoints: a standing problem of the running config is "existing", not a
/// warning of the imported document (issue #92).
#[tokio::test]
async fn document_validate_and_apply_report_standing_warnings_apart() {
    let server = TestServer::builder()
        .auth("SPLITKEY", "SPLITSECRET")
        .max_delta_ratio(1.5)
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;
    let yaml = std::fs::read_to_string(server.config_path()).unwrap();

    for path in ["validate", "apply"] {
        let body: serde_json::Value = admin
            .post(format!("{}/_/api/admin/config/{path}", server.endpoint()))
            .json(&serde_json::json!({ "yaml": yaml }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let text = |k: &str| body[k].to_string();
        assert!(
            text("existing_warnings").contains("max_delta_ratio"),
            "{path}: standing warning must be existing: {body}"
        );
        assert!(
            !text("warnings").contains("max_delta_ratio"),
            "{path}: standing warning reported as new: {body}"
        );
    }
}

/// D15: with DGP_BOOTSTRAP_PASSWORD_HASH set, the env hash wins at every
/// boot, so a GUI password change would be lost at the next start. The
/// change must be refused while the env var controls the hash.
#[tokio::test]
async fn password_change_refused_when_hash_comes_from_env() {
    let server = common::TestServer::builder()
        .env(
            "DGP_BOOTSTRAP_PASSWORD_HASH",
            common::TEST_BOOTSTRAP_PASSWORD_HASH,
        )
        .build()
        .await;
    let admin = common::admin_http_client(&server.endpoint()).await;
    let r = admin
        .put(format!("{}/_/api/admin/password", server.endpoint()))
        .json(&serde_json::json!({
            "current_password": common::TEST_BOOTSTRAP_PASSWORD,
            "new_password": "a-new-Password-123!"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 409);
    let body = r.text().await.unwrap();
    assert!(body.contains("DGP_BOOTSTRAP_PASSWORD_HASH"), "{body}");
}

// ── review second pass (failing tests for findings) ──────────────────────

/// Review-2 (D15): the 409 must give a safe path. Since S8 the config DB key
/// does not depend on the bootstrap hash, so `--set-bootstrap-password` plus
/// a new env hash is that path, and the IAM database is not affected.
#[tokio::test]
async fn review2_d15_refusal_gives_a_safe_path() {
    let server = common::TestServer::builder()
        .env(
            "DGP_BOOTSTRAP_PASSWORD_HASH",
            common::TEST_BOOTSTRAP_PASSWORD_HASH,
        )
        .build()
        .await;
    let admin = common::admin_http_client(&server.endpoint()).await;
    let r = admin
        .put(format!("{}/_/api/admin/password", server.endpoint()))
        .json(&serde_json::json!({
            "current_password": common::TEST_BOOTSTRAP_PASSWORD,
            "new_password": "a-new-Password-123!"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 409);
    let body = r.text().await.unwrap();
    assert!(
        body.contains("IAM database is not affected"),
        "the refusal must say the IAM DB is safe: {body}"
    );
}

/// S8: every instance that shares a sync bucket needs the same
/// DGP_CONFIG_DB_KEY (the boot refuses a sync bucket without it). The admin
/// API must not enable one either: after the restart this node would run on
/// its own key file, and its uploads would be unreadable to the peers.
#[tokio::test]
async fn enabling_config_sync_without_the_db_key_is_refused() {
    let server = TestServer::builder()
        .auth("SYNCKEYAK", "SYNCKEYSECRET")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;
    let resp = admin
        .put(format!(
            "{}/_/api/admin/config/section/advanced",
            server.endpoint()
        ))
        .json(&json!({ "config_sync_bucket": "dgp-sync" }))
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let body = resp.text().await.unwrap();
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body.contains("DGP_CONFIG_DB_KEY"), "{body}");
    let cfg: serde_json::Value = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        cfg["config_sync_bucket"].is_null(),
        "the refused bucket must not be applied: {cfg}"
    );
}

// ═══════════════════════════════════════════════════
// Write-surface contract (characterisation)
// ═══════════════════════════════════════════════════

/// Characterisation test for the config write surfaces (section
/// PUT/validate, document apply/validate): status, ETag presence and
/// the full JSON body of every main arm, compared with a golden file. It
/// pins what clients see while the write pipeline moves under them.
#[tokio::test]
async fn config_write_surfaces_answer_as_the_golden_file() {
    let server = TestServer::builder()
        .auth("GOLDKEY1", "GOLDSECRET1")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;
    let url = |p: &str| format!("{}/_/api/admin/config{p}", server.endpoint());
    let stale = "\"0000000000000000\"";
    let bootstrap = common::TEST_BOOTSTRAP_PASSWORD_HASH;

    let mut out = serde_json::Map::new();
    async fn record(
        out: &mut serde_json::Map<String, serde_json::Value>,
        name: &str,
        resp: reqwest::Response,
    ) {
        let status = resp.status().as_u16();
        let etag = resp.headers().contains_key("etag");
        let text = resp.text().await.unwrap();
        let body = serde_json::from_str::<serde_json::Value>(&text)
            .unwrap_or(serde_json::Value::String(text));
        out.insert(
            name.to_string(),
            json!({ "status": status, "etag": etag, "body": normalise(body) }),
        );
    }
    fn normalise(v: serde_json::Value) -> serde_json::Value {
        match v {
            serde_json::Value::Object(m) => m
                .into_iter()
                .map(|(k, v)| match k.as_str() {
                    "current_version" if !v.is_null() => (k, json!("<normalised>")),
                    _ => (k, normalise(v)),
                })
                .collect(),
            serde_json::Value::Array(a) => a.into_iter().map(normalise).collect(),
            other => other,
        }
    }

    // ── Section PUT / validate ──
    let adv = "/section/advanced";
    let r = admin
        .put(url(adv))
        .json(&json!({ "max_delta_ratio": 0.42 }));
    record(&mut out, "section_ok", r.send().await.unwrap()).await;
    let r = admin
        .put(url(adv))
        .header("if-match", stale)
        .json(&json!({ "max_delta_ratio": 0.41 }));
    record(&mut out, "section_409", r.send().await.unwrap()).await;
    let r = admin.put(url("/section/nope")).json(&json!({}));
    record(&mut out, "section_404", r.send().await.unwrap()).await;
    let r = admin
        .put(url(adv))
        .json(&json!({ "max_delta_ratio": "not a number" }));
    record(&mut out, "section_400", r.send().await.unwrap()).await;
    let r = admin
        .put(url(adv))
        .json(&json!({ "bootstrap_password_hash": "$2b$12$abcdefghijklmnopqrstuv" }));
    record(&mut out, "section_403", r.send().await.unwrap()).await;
    let r = admin
        .put(url("/section/access"))
        .json(&json!({ "access_key_id": "HALFKEY" }));
    record(&mut out, "section_key_only", r.send().await.unwrap()).await;
    let r = admin.put(url(adv)).json(&json!({
        "event_delivery": { "enabled": true, "destinations": [
            { "name": "local", "type": "webhook", "url": "http://127.0.0.1:5056/x" }
        ] }
    }));
    record(&mut out, "section_local_webhook", r.send().await.unwrap()).await;
    let lifecycle = json!({ "lifecycle": { "enabled": true, "tick_interval": "1h", "rules": [{
        "name": "expire-old", "enabled": true, "bucket": "bucket-b", "prefix": "",
        "batch_size": 100, "include_globs": ["old/**"], "exclude_globs": []
    }] } });
    let r = admin.put(url("/section/storage")).json(&lifecycle);
    record(&mut out, "section_lifecycle_400", r.send().await.unwrap()).await;
    let r = admin
        .post(url(&format!("{adv}/validate")))
        .header("if-match", stale)
        .json(&json!({ "blocking_threads": 64 }));
    record(&mut out, "section_validate_ok", r.send().await.unwrap()).await;
    let r = admin
        .post(url("/section/admission/validate"))
        .json(&json!({ "blocks": [
            { "name": "dup", "match": {}, "action": "deny" },
            { "name": "dup", "match": {}, "action": "deny" }
        ] }));
    record(&mut out, "section_validate_400", r.send().await.unwrap()).await;

    // ── Document apply / validate ──
    let exported = admin.get(url("/export")).send().await.unwrap();
    let yaml = exported.text().await.unwrap();
    let r = admin.post(url("/apply")).json(&json!({ "yaml": yaml }));
    record(&mut out, "doc_apply_ok", r.send().await.unwrap()).await;
    let r = admin
        .post(url("/apply"))
        .header("if-match", stale)
        .json(&json!({ "yaml": yaml }));
    record(&mut out, "doc_apply_409", r.send().await.unwrap()).await;
    let r = admin
        .post(url("/apply"))
        .json(&json!({ "yaml": "advanced: [unclosed" }));
    record(&mut out, "doc_apply_400", r.send().await.unwrap()).await;
    let r = admin.post(url("/apply")).json(&json!({ "yaml": "  \n" }));
    record(&mut out, "doc_apply_empty", r.send().await.unwrap()).await;
    let changed_hash = yaml.replace(bootstrap, "$2b$12$abcdefghijklmnopqrstuv");
    let with_hash = if changed_hash == yaml {
        format!("{yaml}\n").replace(
            "advanced:\n",
            "advanced:\n  bootstrap_password_hash: \"$2b$12$abcdefghijklmnopqrstuv\"\n",
        )
    } else {
        changed_hash
    };
    let r = admin
        .post(url("/apply"))
        .json(&json!({ "yaml": with_hash }));
    record(&mut out, "doc_apply_403", r.send().await.unwrap()).await;
    let r = admin
        .post(url("/validate"))
        .json(&json!({ "yaml": with_hash }));
    record(&mut out, "doc_validate_403", r.send().await.unwrap()).await;
    let r = admin.post(url("/validate")).json(&json!({ "yaml": yaml }));
    record(&mut out, "doc_validate_ok", r.send().await.unwrap()).await;
    let mut doc: serde_yaml::Value = serde_yaml::from_str(&yaml).unwrap();
    doc["storage"]["lifecycle"] = serde_yaml::to_value(&lifecycle["lifecycle"]).unwrap();
    let lc_yaml = serde_yaml::to_string(&doc).unwrap();
    for (name, path) in [
        ("doc_apply_lifecycle_400", "/apply"),
        ("doc_validate_lifecycle_400", "/validate"),
    ] {
        let r = admin.post(url(path)).json(&json!({ "yaml": lc_yaml }));
        record(&mut out, name, r.send().await.unwrap()).await;
    }
    let mut doc: serde_yaml::Value = serde_yaml::from_str(&yaml).unwrap();
    doc["access"]["access_key_id"] = "OTHERKEY".into();
    if let Some(m) = doc["access"].as_mapping_mut() {
        m.remove("secret_access_key");
    }
    let half = serde_yaml::to_string(&doc).unwrap();
    let r = admin.post(url("/apply")).json(&json!({ "yaml": half }));
    record(&mut out, "doc_apply_422", r.send().await.unwrap()).await;
    let r = admin
        .post(url("/validate"))
        .json(&json!({ "yaml": "advanced:\n  log_level: \"not==valid\"\n" }));
    record(&mut out, "doc_validate_400", r.send().await.unwrap()).await;

    // A backend's legacy key leaves only with the confirmation of its id.
    let ep = server.endpoint();
    let k1 = "1".repeat(64);
    let k2 = "2".repeat(64);
    for key in [&k1, &k2] {
        let body = common::default_encryption_patch(
            &admin,
            &ep,
            json!({ "mode": "aes256-gcm-proxy", "key": key, "key_id": format!("k-{}", &key[..1]) }),
        )
        .await;
        let r = admin.put(url("/section/storage")).json(&body);
        assert!(r.send().await.unwrap().status().is_success());
    }
    let body = common::default_encryption_patch(
        &admin,
        &ep,
        json!({ "legacy_key": null, "legacy_key_id": null }),
    )
    .await;
    let r = admin.put(url("/section/storage")).json(&body);
    record(
        &mut out,
        "section_backend_legacy_key_422",
        r.send().await.unwrap(),
    )
    .await;
    // The diff holds the temp path of this run: keep the stable fields.
    out["section_backend_legacy_key_422"]["body"]
        .as_object_mut()
        .unwrap()
        .remove("diff");

    let got = serde_json::to_string_pretty(&serde_json::Value::Object(out)).unwrap();
    let golden_path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/admin_config_write_contract.json"
    );
    let Ok(golden) = std::fs::read_to_string(golden_path) else {
        // First run: record the golden file, then fail so it is reviewed.
        std::fs::write(golden_path, format!("{got}\n")).unwrap();
        panic!("golden file written to {golden_path}: review and commit it");
    };
    assert_eq!(
        golden.trim(),
        got.trim(),
        "the config write responses changed; if on purpose, update {golden_path}"
    );
}

/// Characterisation test for the other config surfaces (export, defaults,
/// section GET, declarative-IAM import/export, sync, bootstrap-credential
/// removal): status, content type and, for the error arms, the body,
/// compared with a golden file. It pins what clients see while the error
/// type of these handlers changes.
#[tokio::test]
async fn config_other_surfaces_answer_as_the_golden_file() {
    let server = TestServer::builder()
        .auth("GOLDKEY2", "GOLDSECRET2")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;
    let url = |p: &str| format!("{}/_/api/admin/config{p}", server.endpoint());

    let mut out = serde_json::Map::new();
    async fn record(
        out: &mut serde_json::Map<String, serde_json::Value>,
        name: &str,
        resp: reqwest::Response,
        keep_body: bool,
    ) {
        let status = resp.status().as_u16();
        let ct = resp
            .headers()
            .get("content-type")
            .map(|v| v.to_str().unwrap().to_string());
        let text = resp.text().await.unwrap();
        let body = if keep_body {
            serde_json::from_str::<serde_json::Value>(&text)
                .unwrap_or(serde_json::Value::String(text))
        } else {
            serde_json::Value::Null
        };
        out.insert(
            name.to_string(),
            json!({ "status": status, "content_type": ct, "body": body }),
        );
    }

    let r = admin.get(url("/export")).send().await.unwrap();
    record(&mut out, "export_ok", r, false).await;
    let r = admin
        .get(url("/export?section=storage"))
        .send()
        .await
        .unwrap();
    record(&mut out, "export_section_ok", r, false).await;
    let r = admin.get(url("/export?section=nope")).send().await.unwrap();
    record(&mut out, "export_404", r, true).await;
    let r = admin.get(url("/defaults")).send().await.unwrap();
    record(&mut out, "defaults_ok", r, false).await;
    let r = admin
        .get(url("/defaults?section=nope"))
        .send()
        .await
        .unwrap();
    record(&mut out, "defaults_404", r, true).await;
    let r = admin.get(url("/section/storage?format=yaml")).send().await;
    record(&mut out, "section_get_yaml_ok", r.unwrap(), false).await;
    let r = admin.get(url("/section/nope")).send().await.unwrap();
    record(&mut out, "section_get_404", r, true).await;

    let r = admin.get(url("/declarative-iam-export")).send().await;
    record(&mut out, "iam_export_ok", r.unwrap(), false).await;
    let bad_group = "access:\n  iam_users:\n    - name: dana\n      access_key_id: AKDANA\n      \
                     secret_access_key: SECRETDANA\n      groups: [\"Missing\"]\n";
    for (name, path) in [
        ("iam_validate", "/declarative-iam-validate"),
        ("iam_apply", "/declarative-iam-apply"),
    ] {
        let r = admin
            .post(url(path))
            .header("if-match", "*")
            .json(&json!({ "yaml": "access: [" }));
        record(
            &mut out,
            &format!("{name}_bad_yaml"),
            r.send().await.unwrap(),
            true,
        )
        .await;
        let r = admin
            .post(url(path))
            .header("if-match", "*")
            .json(&json!({ "yaml": bad_group }));
        record(
            &mut out,
            &format!("{name}_invalid"),
            r.send().await.unwrap(),
            true,
        )
        .await;
    }

    let r = admin.post(url("/sync-now")).send().await.unwrap();
    record(&mut out, "sync_now_404", r, true).await;
    let r = admin.get(url("/sync")).send().await.unwrap();
    record(&mut out, "sync_status_404", r, true).await;
    let r = admin.post(url("/sync-floor/reset")).send().await.unwrap();
    record(&mut out, "sync_floor_reset_404", r, true).await;

    let r = admin.delete(url("/bootstrap-credentials")).send().await;
    record(&mut out, "remove_bootstrap_409", r.unwrap(), true).await;

    let got = serde_json::to_string_pretty(&serde_json::Value::Object(out)).unwrap();
    let golden_path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/admin_config_other_contract.json"
    );
    let Ok(golden) = std::fs::read_to_string(golden_path) else {
        // First run: record the golden file, then fail so it is reviewed.
        std::fs::write(golden_path, format!("{got}\n")).unwrap();
        panic!("golden file written to {golden_path}: review and commit it");
    };
    assert_eq!(
        golden.trim(),
        got.trim(),
        "the config responses changed; if on purpose, update {golden_path}"
    );
}

/// A read-only config file (Docker `:ro`, a Kubernetes `subPath`) keeps a
/// section apply live but loses it at the next restart. The admin API says
/// so: `GET /config` reports `config_file_writable: false`, a section PUT
/// answers with `persist_error`, and a restore that includes the config is
/// refused before it changes anything. (A read-only directory stands in for
/// the read-only mount; root ignores mode bits, so the test skips as root.)
#[cfg(unix)]
#[tokio::test]
async fn test_read_only_config_file_is_reported() {
    use std::os::unix::fs::PermissionsExt;
    if common::running_as_root() {
        common::root_skip("test_read_only_config_file_is_reported");
        return;
    }
    let server = TestServer::builder()
        .auth("ROCFGKEY", "ROCFGSECRET")
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let config: serde_json::Value = admin
        .get(format!("{ep}/_/api/admin/config"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(config["config_file_writable"], true, "{config}");
    let zip = admin
        .get(format!("{ep}/_/api/admin/backup"))
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();

    let exported = admin
        .get(format!("{ep}/_/api/admin/config/export"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();

    let dir = server.config_path().parent().unwrap().to_path_buf();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let doc = admin
        .post(format!("{ep}/_/api/admin/config/apply"))
        .json(&json!({ "yaml": exported }))
        .send()
        .await
        .unwrap();
    let doc_status = doc.status();
    let doc_body: serde_json::Value = doc.json().await.unwrap();
    let config: serde_json::Value = admin
        .get(format!("{ep}/_/api/admin/config"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let put = admin
        .put(format!("{ep}/_/api/admin/config/section/advanced"))
        .json(&json!({ "filtered_list_max_engine_pages": 7 }))
        .send()
        .await
        .unwrap();
    let put_status = put.status();
    let put_body: serde_json::Value = put.json().await.unwrap();
    let restore = admin
        .post(format!("{ep}/_/api/admin/backup?mode=config-only"))
        .header("content-type", "application/zip")
        .body(zip)
        .send()
        .await
        .unwrap();
    let restore_status = restore.status();
    let restore_body = restore.text().await.unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();

    assert_eq!(config["config_file_writable"], false, "{config}");
    assert_eq!(put_status, StatusCode::INTERNAL_SERVER_ERROR, "{put_body}");
    assert_eq!(put_body["ok"], true, "applied in memory: {put_body}");
    assert!(
        put_body["persist_error"]
            .as_str()
            .is_some_and(|e| !e.is_empty()),
        "{put_body}"
    );
    assert_eq!(doc_status, StatusCode::INTERNAL_SERVER_ERROR, "{doc_body}");
    assert_eq!(doc_body["applied"], true, "{doc_body}");
    assert_eq!(doc_body["persisted"], false, "{doc_body}");
    assert!(
        doc_body["persist_error"]
            .as_str()
            .is_some_and(|e| !e.is_empty()),
        "{doc_body}"
    );
    assert_eq!(restore_status, StatusCode::CONFLICT, "{restore_body}");
    assert!(restore_body.contains("read-only"), "{restore_body}");
}

/// A section PUT whose body is not an object is refused with 400 and changes
/// nothing: `[]` used to answer `ok:true` and reset the section to its
/// defaults (the backend, and with `{"replication":[]}` the rules). An
/// explicit `0` for a count that stops the proxy (`blocking_threads` panics
/// tokio at the next start) is refused the same way.
#[tokio::test]
async fn section_put_refuses_a_reset_body_and_a_zero_count() {
    let server = TestServer::builder()
        .auth("SHAPEKEY", "SHAPESECRET")
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let export = || async {
        admin
            .get(format!("{ep}/_/api/admin/config/export"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    };
    // A configured nested struct: `event_delivery: []` would reset it.
    let seed = admin
        .put(format!("{ep}/_/api/admin/config/section/advanced"))
        .json(
            &json!({ "event_delivery": { "enabled": true, "destinations": [
            { "name": "ops", "type": "webhook", "url": "https://hooks.example.com/dg" }
        ] } }),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(seed.status(), StatusCode::OK, "seed PUT");
    let before = export().await;
    assert!(before.contains("name: ops"), "seeded: {before}");
    // A destination URL is a secret: neither the export nor the section GET holds any part of it.
    let section = admin
        .get(format!("{ep}/_/api/admin/config/section/advanced"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    for (surface, text) in [("export", &before), ("section GET", &section)] {
        assert!(!text.contains("hooks.example.com"), "{surface}: {text}");
    }
    for (section, body) in [
        ("storage", json!([])),
        ("storage", json!("none")),
        ("advanced", json!([])),
        ("advanced", json!({ "event_delivery": [] })),
        ("advanced", json!({ "blocking_threads": 0 })),
        ("advanced", json!({ "codec_concurrency": 0 })),
    ] {
        let resp = admin
            .put(format!("{ep}/_/api/admin/config/section/{section}"))
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = resp.status();
        let text = resp.text().await.unwrap();
        assert!(
            status.is_client_error() && !text.contains("\"ok\":true"),
            "PUT {section} {body} must be refused: {status} {text}"
        );
    }
    assert_eq!(export().await, before, "a refused PUT changed the config");
}

/// A duration or count that the proxy cannot use is refused with 400 and a plain
/// message, on every write path, and never stored; a value already there still loads.
#[tokio::test]
async fn an_unusable_duration_or_count_is_refused_and_never_stored() {
    let server = TestServer::builder()
        .auth("VALKEY", "VALSECRET")
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let export = || async {
        admin
            .get(format!("{ep}/_/api/admin/config/export"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    };
    let before = export().await;
    for (section, body, said) in [
        (
            "storage",
            json!({ "lifecycle": { "tick_interval": "banana" } }),
            "The lifecycle tick interval is \"banana\"",
        ),
        (
            "storage",
            json!({ "lifecycle": { "tick_interval": "10s" } }),
            "below the minimum of 1m",
        ),
        (
            "storage",
            json!({ "replication": { "tick_interval": "soon" } }),
            "The replication tick interval is \"soon\"",
        ),
        (
            "storage",
            json!({ "replication": { "transfers": 0 } }),
            "The replication transfer count is 0",
        ),
        (
            "advanced",
            json!({ "event_delivery": { "retry_base": "fast" } }),
            "The event delivery retry base is \"fast\"",
        ),
        (
            "storage",
            json!({ "lifecycle": { "rules": [{ "name": "r", "bucket": "bucket-b", "expire_after": "banana" }] } }),
            "The lifecycle rule 'r' expire after is \"banana\". Write a number and a unit, for example 30s, 5m or 1h.",
        ),
    ] {
        let resp = admin
            .put(format!("{ep}/_/api/admin/config/section/{section}"))
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = resp.status();
        let text = resp.text().await.unwrap();
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "PUT {section} {body}: {text}"
        );
        // The body is JSON: a quote of the message is escaped.
        let text = text.replace("\\\"", "\"");
        assert!(text.contains(said), "PUT {section} {body}: {text}");
        assert!(!text.contains("\"ok\":true"), "{text}");
        // The dry run says the same.
        let dry = admin
            .post(format!(
                "{ep}/_/api/admin/config/section/{section}/validate"
            ))
            .json(&body)
            .send()
            .await
            .unwrap();
        let (dry_status, dry_text) = (
            dry.status(),
            dry.text().await.unwrap().replace("\\\"", "\""),
        );
        assert!(
            dry_status == StatusCode::BAD_REQUEST && dry_text.contains(said),
            "validate {section} {body}: {dry_status} {dry_text}"
        );
    }
    // The document path (Import Settings) refuses it too.
    let doc = "storage:\n  lifecycle:\n    tick_interval: banana\n";
    for path in ["validate", "apply"] {
        let resp = admin
            .post(format!("{ep}/_/api/admin/config/{path}"))
            .json(&json!({ "yaml": doc }))
            .send()
            .await
            .unwrap();
        let (status, text) = (
            resp.status(),
            resp.text().await.unwrap().replace("\\\"", "\""),
        );
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {text}");
        assert!(
            text.contains("The lifecycle tick interval is \"banana\""),
            "{path}: {text}"
        );
    }
    assert_eq!(export().await, before, "a refused write changed the config");
}

/// B089: validate answers what the apply would: a change the apply refuses
/// (here a sync bucket without DGP_CONFIG_DB_KEY) is not `ok: true`.
#[tokio::test]
async fn validate_runs_the_apply_gates() {
    let server = TestServer::builder()
        .auth("SYNCKEYAK", "SYNCKEYSECRET")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;
    let resp = admin
        .post(format!(
            "{}/_/api/admin/config/section/advanced/validate",
            server.endpoint()
        ))
        .json(&json!({ "config_sync_bucket": "dgp-sync" }))
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let body = resp.text().await.unwrap();
    let ok = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| v["ok"].as_bool())
        .unwrap_or(false);
    assert!(
        !(status.is_success() && ok),
        "validate passed a change the apply refuses: {status} {body}"
    );
    assert!(body.contains("DGP_CONFIG_DB_KEY"), "{body}");
}

// ═══════════════════════════════════════════════════
// Auto-sized limits (#171, R7)
// ═══════════════════════════════════════════════════

const GIB: u64 = 1024 * 1024 * 1024;
const MIB: u64 = 1024 * 1024;
/// The one client text of a disk-full refusal.
const UPLOADS_PAUSED: &str = "Uploads are paused because the server's disk is full. Retry later.";
/// The same text as it is escaped in an XML body.
const UPLOADS_PAUSED_XML: &str =
    "Uploads are paused because the server&apos;s disk is full. Retry later.";

async fn get_limits(server: &TestServer) -> serde_json::Value {
    let admin = admin_http_client(&server.endpoint()).await;
    let cfg: serde_json::Value = admin
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    cfg
}

/// The `[limits]` lines of the proxy log (WARN and INFO), as one text, read
/// from the log ring of the running proxy.
async fn limit_log_lines(server: &TestServer) -> String {
    let admin = admin_http_client(&server.endpoint()).await;
    let logs: serde_json::Value = admin
        .get(format!(
            "{}/_/api/admin/logs?q=%5Blimits%5D&limit=500",
            server.endpoint()
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    logs["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            format!(
                "{} {}",
                e["level"].as_str().unwrap_or(""),
                e["message"].as_str().unwrap_or("")
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// With nothing set, every limit follows the free space of the spool
/// directory at boot, `GET /config` shows each value and its source, and the
/// boot log names the inputs. The free space is faked, so the numbers hold on
/// every host (the worked example of the upgrade notes, doubled).
#[tokio::test]
async fn auto_limits_follow_the_free_space_and_show_their_source() {
    let spool = tempfile::TempDir::new().unwrap();
    let server = TestServer::builder()
        .env("DGP_SPOOL_DIR", &spool.path().display().to_string())
        .env("DGP_TEST_DISK_FREE_BYTES", &(80 * GIB).to_string())
        // The harness logs warnings only; the boot line is INFO.
        .env("RUST_LOG", "deltaglider_proxy=info")
        .build()
        .await;
    let cfg = get_limits(&server).await;
    let l = &cfg["limits"];
    assert_eq!(l["spool_budget"]["bytes"], 40 * GIB, "{l}");
    assert_eq!(l["per_upload"]["bytes"], 20 * GIB, "{l}");
    assert_eq!(l["total_multipart"]["bytes"], 20 * GIB, "{l}");
    assert_eq!(l["max_object_size"]["bytes"], 15 * GIB, "{l}");
    for name in [
        "spool_budget",
        "per_upload",
        "total_multipart",
        "max_object_size",
    ] {
        assert_eq!(l[name]["source"], "auto", "{name}: {l}");
    }
    assert_eq!(l["free_bytes"], 80 * GIB);
    assert_eq!(l["warnings"], json!([]), "{l}");
    assert_eq!(cfg["max_object_size"], 15 * GIB, "the effective value");
    let out = limit_log_lines(&server).await;
    for needle in [
        "spool budget 40 GiB",
        "50% of 80 GiB free on",
        "per-upload limit 20 GiB",
        "max_object_size auto = 15 GiB",
    ] {
        assert!(out.contains(needle), "{needle} not in the boot log:\n{out}");
    }
}

/// A test server sizes its spool from the HARNESS (80 GiB free), never from the
/// disk of the host: its limits are the same on a 1 GiB host and on a 10 TiB
/// host. This test sets no seam itself, and holds on every host (it is run with
/// the outer variable at 1 GiB and at 10 TiB: the child never sees it).
#[tokio::test]
async fn a_test_server_sizes_its_limits_from_the_harness_not_the_host() {
    let spool = tempfile::TempDir::new().unwrap();
    let server = TestServer::builder()
        .env("DGP_SPOOL_DIR", &spool.path().display().to_string())
        .build()
        .await;
    let cfg = get_limits(&server).await;
    let l = &cfg["limits"];
    assert_eq!(l["free_bytes"], 80 * GIB, "{l}");
    assert_eq!(l["spool_budget"]["bytes"], 40 * GIB, "{l}");
    assert_eq!(l["max_object_size"]["bytes"], 15 * GIB, "{l}");
}

/// An explicit value always wins, `GET /config` says where it came from, and
/// the boot logs a warning (never fatal) that names the directory, the
/// numbers and the setting to change.
#[tokio::test]
async fn explicit_limits_win_and_warn_at_boot() {
    let spool = tempfile::TempDir::new().unwrap();
    let server = TestServer::builder()
        .env("DGP_SPOOL_DIR", &spool.path().display().to_string())
        .env("DGP_TEST_DISK_FREE_BYTES", &(100 * GIB).to_string())
        .env("DGP_SPOOL_MAX_BYTES", &(99 * GIB).to_string())
        .max_object_size(60 * GIB)
        .build()
        .await;
    let cfg = get_limits(&server).await;
    let l = &cfg["limits"];
    assert_eq!(l["spool_budget"]["bytes"], 99 * GIB, "{l}");
    assert_eq!(l["spool_budget"]["source"], "env", "{l}");
    assert_eq!(l["max_object_size"]["bytes"], 60 * GIB, "{l}");
    assert_eq!(l["max_object_size"]["source"], "explicit", "{l}");
    assert_eq!(l["per_upload"]["source"], "auto", "{l}");
    assert_eq!(l["per_upload"]["bytes"], 99 * GIB / 2, "{l}");
    let warnings = l["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 2, "{l}");
    let dir = spool.path().display().to_string();
    let out = limit_log_lines(&server).await;
    for needle in [
        "DGP_SPOOL_MAX_BYTES is 99 GiB",
        "100 GiB",
        "max_object_size is 60 GiB",
        dir.as_str(),
    ] {
        assert!(out.contains(needle), "{needle} not in the boot log:\n{out}");
    }
    assert!(
        warnings.iter().all(|w| w.as_str().unwrap().contains(&dir)),
        "each warning names the directory: {warnings:?}"
    );
}

/// A multipart upload past the DERIVED per-upload limit gets 400 EntityTooLarge, and the
/// message says that the limit is auto-derived and from what. The free space
/// is 2 GiB, so the budget is the 1 GiB floor and one upload may hold
/// 512 MiB.
#[tokio::test]
async fn a_multipart_upload_past_the_derived_limit_is_refused_with_its_origin() {
    let spool = tempfile::TempDir::new().unwrap();
    let server = TestServer::builder()
        .env("DGP_SPOOL_DIR", &spool.path().display().to_string())
        .env("DGP_TEST_DISK_FREE_BYTES", &(2 * GIB).to_string())
        // The total of all uploads must not be the limit that this test hits.
        .env("DGP_MAX_TOTAL_MULTIPART_BYTES", &(4 * GIB).to_string())
        // Six parts of 100 MiB take minutes on a host under load; the
        // default request limit (300 s) closed a connection in the middle
        // of a part.
        .env("DGP_REQUEST_TIMEOUT_SECS", "3600")
        // Past the per-upload limit on purpose (a warning at boot).
        .max_object_size(2 * GIB)
        .build()
        .await;
    let l = get_limits(&server).await["limits"].clone();
    assert_eq!(l["per_upload"]["bytes"], 512 * MIB, "{l}");
    assert_eq!(l["per_upload"]["source"], "auto", "{l}");

    let http = server.http();
    let url = format!("{}/{}/big.bin", server.endpoint(), server.bucket());
    let resp = http.post(format!("{url}?uploads")).send().await.unwrap();
    let body = resp.text().await.unwrap();
    let id = body
        .split("<UploadId>")
        .nth(1)
        .and_then(|s| s.split("</UploadId>").next())
        .unwrap()
        .to_string();
    // Five parts of 100 MiB and one of 12 MiB fill the 512 MiB. The last
    // part is tiny on purpose: the proxy refuses it and may close the
    // connection before a client has sent a large body to the end, and
    // then the client sees a broken pipe, not the answer. A body that
    // small always fits in the socket buffers, so the answer always arrives.
    let sizes = [
        100 * MIB,
        100 * MIB,
        100 * MIB,
        100 * MIB,
        100 * MIB,
        12 * MIB,
        1024,
    ];
    for (i, size) in sizes.into_iter().enumerate() {
        let n = i + 1;
        let resp = http
            .put(format!("{url}?partNumber={n}&uploadId={id}"))
            .body(vec![7u8; size as usize])
            .send()
            .await
            .unwrap();
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap();
        if n <= 6 {
            assert_eq!(status, 200, "part {n}: {text}");
        } else {
            // AWS answers EntityTooLarge with HTTP 400.
            assert_eq!(status, 400, "part {n}: {text}");
            for needle in [
                "EntityTooLarge",
                "DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES",
                "auto: half of the spool budget",
                "auto: 50% of 2 GiB free on",
            ] {
                assert!(text.contains(needle), "{needle} not in: {text}");
            }
        }
    }
    let _ = http.delete(format!("{url}?uploadId={id}")).send().await;
}

/// A config apply derives the limits again from the boot's measure: the
/// limits stay, a new `max_object_size` wins at once, and the spool budget
/// does not move.
#[tokio::test]
async fn a_config_apply_keeps_the_limits_and_takes_a_new_max_object_size() {
    let spool = tempfile::TempDir::new().unwrap();
    let server = TestServer::builder()
        .env("DGP_SPOOL_DIR", &spool.path().display().to_string())
        .env("DGP_TEST_DISK_FREE_BYTES", &(80 * GIB).to_string())
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;
    let put = |body: serde_json::Value| {
        let admin = admin.clone();
        let url = format!("{}/_/api/admin/config/section/advanced", server.endpoint());
        async move {
            let r = admin.put(url).json(&body).send().await.unwrap();
            assert_eq!(r.status(), StatusCode::OK, "{:?}", r.text().await);
        }
    };

    // An apply that does not touch the limits.
    put(json!({ "max_delta_ratio": 0.5 })).await;
    let l = get_limits(&server).await["limits"].clone();
    assert_eq!(l["spool_budget"]["bytes"], 40 * GIB, "{l}");
    assert_eq!(l["max_object_size"]["bytes"], 15 * GIB, "{l}");
    assert_eq!(l["max_object_size"]["source"], "auto", "{l}");

    // An apply that sets `max_object_size`: explicit wins, the budget stays.
    put(json!({ "max_object_size": GIB })).await;
    let cfg = get_limits(&server).await;
    let l = &cfg["limits"];
    assert_eq!(cfg["max_object_size"], GIB, "{cfg}");
    assert_eq!(l["max_object_size"]["bytes"], GIB, "{l}");
    assert_eq!(l["max_object_size"]["source"], "explicit", "{l}");
    assert_eq!(l["spool_budget"]["bytes"], 40 * GIB, "{l}");
    assert_eq!(l["per_upload"]["bytes"], 20 * GIB, "{l}");
}

/// A server whose disk monitor sees `free_percent` of a 100 GiB disk free
/// (the seam), with a spool threshold of 1 KiB so that an 8 KiB body needs a
/// spool reservation. The bodies stay below the socket buffers: a proxy that
/// answers 503 before it reads the body must not break the client's write.
async fn disk_server(free_percent: u8) -> (tempfile::TempDir, TestServer) {
    let spool = tempfile::TempDir::new().unwrap();
    let server = TestServer::builder()
        .env("DGP_SPOOL_DIR", &spool.path().display().to_string())
        .env("DGP_SPOOL_THRESHOLD_BYTES", "1024")
        .env(
            "DGP_TEST_DISK_MONITOR_FREE_PERCENT",
            &free_percent.to_string(),
        )
        .build()
        .await;
    (spool, server)
}

async fn put_status(server: &TestServer, key: &str, len: usize) -> (u16, String) {
    let url = format!("{}/{}/{key}", server.endpoint(), server.bucket());
    let resp = server
        .http()
        .put(url)
        .body(vec![7u8; len])
        .send()
        .await
        .unwrap();
    (resp.status().as_u16(), resp.text().await.unwrap())
}

/// At disk level high a NEW upload that needs spool space gets 503 SlowDown
/// with the level in the message. A small upload (held in memory), a read
/// and `/_/ready` are not affected, and the gauge says high. With the disk
/// at 50% free the same upload succeeds.
#[tokio::test]
async fn at_disk_level_high_a_new_large_upload_is_refused_and_reads_go_on() {
    common::expect_server_errors("the disk level high refuses a new upload that needs spool space");
    let (_spool, ok) = disk_server(50).await;
    let (status, body) = put_status(&ok, "large.bin", 8 * 1024).await;
    assert_eq!(status, 200, "a disk with room admits the upload: {body}");

    let (_spool, server) = disk_server(8).await;
    // The monitor measures at its first tick, which runs at the boot.
    let metrics = reqwest::get(format!("{}/_/metrics", server.endpoint()))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        metrics.contains("deltaglider_disk_level{path_role=\"spool\"} 2"),
        "{metrics}"
    );
    for name in [
        "deltaglider_spool_budget_bytes",
        "deltaglider_spool_dir_free_bytes",
        "deltaglider_spool_dir_total_bytes",
        "deltaglider_disk_free_bytes{path_role=\"data\"}",
    ] {
        assert!(metrics.contains(name), "{name} not in: {metrics}");
    }

    let (status, body) = put_status(&server, "large.bin", 8 * 1024).await;
    assert_eq!(status, 503, "{body}");
    assert!(body.contains("ServiceUnavailable"), "{body}");
    assert!(body.contains(UPLOADS_PAUSED_XML), "{body}");

    // The rule is "a body above the spool threshold goes to a spool file":
    // a small file of a delta-eligible type is admitted like a small image
    // (its codec source is at most the threshold).
    let (status, body) = put_status(&server, "small.bin", 512).await;
    assert_eq!(status, 200, "{body}");
    // A small body of a passthrough type needs no spool: the upload and the
    // read work.
    let (status, body) = put_status(&server, "small.jpg", 512).await;
    assert_eq!(status, 200, "{body}");
    let got = server
        .http()
        .get(format!(
            "{}/{}/small.jpg",
            server.endpoint(),
            server.bucket()
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(got.status().as_u16(), 200);
    assert_eq!(got.bytes().await.unwrap().len(), 512);

    // A full disk still serves reads, so the node stays ready.
    let ready = reqwest::get(format!("{}/_/ready", server.endpoint()))
        .await
        .unwrap();
    assert_eq!(ready.status(), StatusCode::OK);
}

/// At disk level critical a write to a bucket of the filesystem backend gets
/// 503 SlowDown that names the backend; a delete still works.
#[tokio::test]
async fn at_disk_level_critical_writes_to_the_backend_are_refused_and_deletes_work() {
    common::expect_server_errors("the disk level critical refuses writes to the backend");
    let (_spool, server) = disk_server(3).await;
    // A passthrough body needs no spool, so only the backend gate refuses it.
    let (status, body) = put_status(&server, "small.jpg", 1024).await;
    assert_eq!(status, 503, "{body}");
    assert!(body.contains("ServiceUnavailable"), "{body}");
    assert!(body.contains(UPLOADS_PAUSED_XML), "{body}");
    let del = server
        .http()
        .delete(format!(
            "{}/{}/small.jpg",
            server.endpoint(),
            server.bucket()
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(
        del.status().as_u16(),
        204,
        "a delete is not refused: it frees space"
    );
    let ready = reqwest::get(format!("{}/_/ready", server.endpoint()))
        .await
        .unwrap();
    assert_eq!(ready.status(), StatusCode::OK);
}

/// Seed a server at a healthy disk, then restart it with the disk at 3% free
/// (level critical): the data stays, the writes stop.
async fn critical_server() -> (tempfile::TempDir, TestServer) {
    let spool = tempfile::TempDir::new().unwrap();
    let mut server = TestServer::builder()
        .env("DGP_SPOOL_DIR", &spool.path().display().to_string())
        .build()
        .await;
    let http = server.http();
    let (ep, bucket) = (server.endpoint(), server.bucket().to_string());
    for key in ["a.txt", "b.txt", "big/f1.txt", "big/f2.txt"] {
        let r = http
            .put(format!("{ep}/{bucket}/{key}"))
            .body(b"data".to_vec())
            .send()
            .await
            .unwrap();
        assert!(r.status().is_success(), "{key}");
    }
    server
        .respawn_with_env(&[("DGP_TEST_DISK_MONITOR_FREE_PERCENT", "3")])
        .await;
    (spool, server)
}

/// Reads and deletes must work at level critical, in every form: a client
/// read, a client delete, and a bulk delete JOB (a job is a writer that frees
/// space: it must not stay queued behind the disk).
#[tokio::test]
async fn at_disk_level_critical_reads_deletes_and_the_delete_job_work() {
    common::expect_server_errors("level critical refuses the writes that this test tries");
    let (_spool, server) = critical_server().await;
    let http = server.http();
    let (ep, bucket) = (server.endpoint(), server.bucket().to_string());

    // The disk is critical: a write is refused ...
    let (status, body) = put_status(&server, "new.jpg", 100).await;
    assert_eq!(status, 503, "{body}");
    // ... a read is not ...
    let got = http
        .get(format!("{ep}/{bucket}/a.txt"))
        .send()
        .await
        .unwrap();
    assert_eq!(got.status().as_u16(), 200);
    assert_eq!(got.bytes().await.unwrap().as_ref(), b"data");
    // ... a client delete really deletes ...
    let del = http
        .delete(format!("{ep}/{bucket}/b.txt"))
        .send()
        .await
        .unwrap();
    assert_eq!(del.status().as_u16(), 204);
    let head = http
        .head(format!("{ep}/{bucket}/b.txt"))
        .send()
        .await
        .unwrap();
    assert_eq!(head.status().as_u16(), 404, "the delete took effect");

    // ... and a delete job runs to its end and removes the keys.
    let admin = admin_http_client(&ep).await;
    let resp = admin
        .post(format!("{ep}/_/api/admin/jobs"))
        .json(&serde_json::json!({ "kind": "delete", "params": json!({ "bucket": bucket, "prefixes": ["big/"], "keys": [], "expected": 2 }) }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 202);
    let started: serde_json::Value = resp.json().await.unwrap();
    let id = started["job_id"].as_i64().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let all: serde_json::Value = admin
            .get(format!("{ep}/_/api/admin/jobs"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let row = all["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|j| j["id"] == format!("maintenance:{id}"))
            .cloned();
        if let Some(row) = row {
            if row["status"] == "completed" {
                break;
            }
            assert_ne!(row["status"], "failed", "{row}");
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the delete job stayed queued at disk level critical: {all}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    for key in ["big/f1.txt", "big/f2.txt"] {
        let head = http
            .head(format!("{ep}/{bucket}/{key}"))
            .send()
            .await
            .unwrap();
        assert_eq!(head.status().as_u16(), 404, "{key} is gone");
    }
}

/// At level critical a bulk copy and a bulk move into the bucket are refused
/// with 503 (they store bytes), and so is every verb of a multipart upload
/// (the parts would be refused at Complete: refuse them at the start).
#[tokio::test]
async fn at_disk_level_critical_bulk_copy_move_and_multipart_are_refused() {
    common::expect_server_errors("level critical refuses the writes that this test tries");
    let (_spool, server) = critical_server().await;
    let (ep, bucket) = (server.endpoint(), server.bucket().to_string());
    let admin = admin_http_client(&ep).await;
    let body = json!({
        "source_bucket": bucket,
        "dest_bucket": bucket,
        "dest_prefix": "copy-of/",
        "items": [{ "source_key": "a.txt", "relative": "a.txt" }]
    });
    for route in ["copy", "move"] {
        let resp = common::start_job(&admin, &ep, route, body.clone()).await;
        assert_eq!(resp.status().as_u16(), 503, "bulk {route}");
        let json: serde_json::Value = resp.json().await.unwrap();
        assert_eq!(json["reason"], "uploads-paused", "{route}: {json}");
        assert_eq!(json["message"], UPLOADS_PAUSED, "{route}: {json}");
        assert!(!json.to_string().contains('/'), "no path in {json}");
    }
    let http = server.http();
    for (what, req) in [
        (
            "CreateMultipartUpload",
            http.post(format!("{ep}/{bucket}/mp.bin?uploads")),
        ),
        (
            "UploadPart",
            http.put(format!("{ep}/{bucket}/mp.bin?partNumber=1&uploadId=x"))
                .body(vec![1u8; 16]),
        ),
        (
            "CompleteMultipartUpload",
            http.post(format!("{ep}/{bucket}/mp.bin?uploadId=x")).body(
                "<CompleteMultipartUpload><Part><PartNumber>1</PartNumber>\
                 <ETag>\"x\"</ETag></Part></CompleteMultipartUpload>",
            ),
        ),
    ] {
        let resp = req.send().await.unwrap();
        assert_eq!(resp.status().as_u16(), 503, "{what}");
        let text = resp.text().await.unwrap();
        assert!(text.contains("ServiceUnavailable"), "{what}: {text}");
    }
}

/// The harness pins the disk monitor (a healthy 50% of a 100 GiB disk), so
/// no test depends on the free space of the machine that runs it: a host
/// with 19 GiB free sits at level high of the real thresholds, and every
/// large upload of every test would be refused.
#[tokio::test]
async fn a_test_server_sees_a_healthy_disk_whatever_the_host_has() {
    let server = TestServer::builder().build().await;
    let metrics = reqwest::get(format!("{}/_/metrics", server.endpoint()))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        metrics.contains(&format!("deltaglider_spool_dir_free_bytes {}", 50 * GIB)),
        "{metrics}"
    );
    assert!(
        metrics.contains("deltaglider_disk_level{path_role=\"spool\"} 0"),
        "{metrics}"
    );
}

/// A server with `POSTACCESSKEY` credentials that holds two seeded objects
/// (a large one and a small one), restarted with the disk at `free_percent`.
async fn refusal_server(free_percent: u8) -> (tempfile::TempDir, TestServer) {
    let spool = tempfile::TempDir::new().unwrap();
    let mut server = TestServer::builder()
        .auth("POSTACCESSKEY", "POSTSECRETKEY123")
        .env("DGP_SPOOL_DIR", &spool.path().display().to_string())
        .env("DGP_SPOOL_THRESHOLD_BYTES", "1024")
        .build()
        .await;
    for (key, len) in [("src.bin", 8 * 1024), ("src.jpg", 512)] {
        let (status, body) = put_status(&server, key, len).await;
        assert_eq!(status, 200, "{key}: {body}");
    }
    server
        .respawn_with_env(&[(
            "DGP_TEST_DISK_MONITOR_FREE_PERCENT",
            &free_percent.to_string(),
        )])
        .await;
    (spool, server)
}

/// A signed browser form POST of `len` bytes to `post/<key>`.
fn refusal_form_post(server: &TestServer, key: &str, len: usize) -> reqwest::RequestBuilder {
    use base64::Engine;
    use hmac::{Hmac, Mac};
    fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
        let mut mac = <Hmac<sha2::Sha256> as hmac::KeyInit>::new_from_slice(key).unwrap();
        mac.update(data);
        mac.finalize().into_bytes().to_vec()
    }
    let (date, scope) = ("20260507T120000Z", "20260507/us-east-1/s3/aws4_request");
    let credential = format!("POSTACCESSKEY/{scope}");
    let policy = json!({
        "expiration": "2099-01-01T00:00:00.000Z",
        "conditions": [
            { "bucket": server.bucket() },
            ["starts-with", "$key", ""],
            { "x-amz-algorithm": "AWS4-HMAC-SHA256" },
            { "x-amz-credential": credential },
            { "x-amz-date": date },
            ["content-length-range", 0, 1048576]
        ]
    });
    let policy_b64 = base64::engine::general_purpose::STANDARD.encode(policy.to_string());
    let k = hmac(b"AWS4POSTSECRETKEY123", b"20260507");
    let k = hmac(&hmac(&hmac(&k, b"us-east-1"), b"s3"), b"aws4_request");
    let form = reqwest::multipart::Form::new()
        .text("key", key.to_string())
        .text("policy", policy_b64.clone())
        .text("x-amz-algorithm", "AWS4-HMAC-SHA256")
        .text("x-amz-credential", credential)
        .text("x-amz-date", date)
        .text(
            "x-amz-signature",
            hex::encode(hmac(&k, policy_b64.as_bytes())),
        )
        .part(
            "file",
            reqwest::multipart::Part::bytes(vec![7u8; len])
                .file_name("x.bin")
                .mime_str("application/octet-stream")
                .unwrap(),
        );
    reqwest::Client::new()
        .post(format!("{}/{}", server.endpoint(), server.bucket()))
        .multipart(form)
}

/// The refusal of a full disk is the same on every client surface: 503
/// `ServiceUnavailable`, the fixed text, `x-deltaglider-reason`, and no path
/// or free-space figure in the body or the headers. 8% free refuses the
/// spool; 3% refuses the backend disk too.
#[tokio::test]
async fn a_disk_full_refusal_has_a_fixed_text_and_a_reason_on_every_write_verb() {
    common::expect_server_errors("a full disk refuses the writes that this test tries");
    let figure = regex_lite::Regex::new(r"\d\s?(B|KiB|MiB|GiB|TiB|bytes)\b").unwrap();
    for (free_percent, small) in [(8u8, false), (3u8, true)] {
        let (spool, server) = refusal_server(free_percent).await;
        let (ep, bucket) = (server.endpoint(), server.bucket().to_string());
        let http = server.http();
        // At 8% only a body above the spool threshold is refused; at 3% the
        // backend gate refuses a small passthrough body too.
        let (src, len) = if small {
            ("src.jpg", 512)
        } else {
            ("src.bin", 8192)
        };
        let upload_id = if small {
            "x".to_string()
        } else {
            let resp = http
                .post(format!("{ep}/{bucket}/mp.bin?uploads"))
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status().as_u16(), 200);
            let text = resp.text().await.unwrap();
            text.split("<UploadId>")
                .nth(1)
                .unwrap()
                .split('<')
                .next()
                .unwrap()
                .to_string()
        };
        let mut responses = Vec::new();
        for (verb, req) in [
            (
                "PutObject",
                http.put(format!("{ep}/{bucket}/new.bin"))
                    .body(vec![7u8; len]),
            ),
            (
                "UploadPart",
                http.put(format!(
                    "{ep}/{bucket}/mp.bin?partNumber=1&uploadId={upload_id}"
                ))
                .body(vec![7u8; len]),
            ),
        ] {
            responses.push((verb, req.send().await.unwrap()));
        }
        // A copy takes no spool at 8% (a small body is copied through
        // memory); the backend gate of 3% refuses it.
        if small {
            let copy = http
                .put(format!("{ep}/{bucket}/copy.bin"))
                .header("x-amz-copy-source", format!("/{bucket}/{src}"));
            responses.push(("CopyObject", copy.send().await.unwrap()));
        }
        responses.push((
            "form POST",
            refusal_form_post(&server, "post.bin", len)
                .send()
                .await
                .unwrap(),
        ));

        for (verb, resp) in responses {
            let what = format!("{verb} at {free_percent}% free");
            assert_eq!(resp.status().as_u16(), 503, "{what}");
            let headers = resp.headers().clone();
            assert_eq!(
                headers
                    .get("x-deltaglider-reason")
                    .and_then(|v| v.to_str().ok()),
                Some("uploads-paused"),
                "{what}"
            );
            assert!(headers.contains_key("retry-after"), "{what}: Retry-After");
            let body = resp.text().await.unwrap();
            assert!(
                body.contains("<Code>ServiceUnavailable</Code>"),
                "{what}: {body}"
            );
            assert!(body.contains(UPLOADS_PAUSED_XML), "{what}: {body}");
            let message = body
                .split("<Message>")
                .nth(1)
                .unwrap()
                .split("</Message>")
                .next()
                .unwrap();
            assert_eq!(message, UPLOADS_PAUSED_XML, "{what}");
            let mut all = body.clone();
            for (name, value) in &headers {
                if name != "content-type" {
                    all.push_str(value.to_str().unwrap_or(""));
                }
            }
            assert!(
                !all.contains(&spool.path().display().to_string()),
                "{what}: {all}"
            );
            assert!(!figure.is_match(&body), "{what}: {body}");
        }
    }
}

/// A browser page reads the reason and `Retry-After` of the refusal: the
/// permissive CORS layer exposes both on the real 503 and on a preflight.
#[tokio::test]
async fn the_disk_full_refusal_exposes_its_reason_headers_to_a_browser() {
    common::expect_server_errors("a full disk refuses the write that this test tries");
    let spool = tempfile::TempDir::new().unwrap();
    let server = TestServer::builder()
        .env("DGP_SPOOL_DIR", &spool.path().display().to_string())
        .env("DGP_CORS_PERMISSIVE", "true")
        .env("DGP_TEST_DISK_MONITOR_FREE_PERCENT", "3")
        .build()
        .await;
    let url = format!("{}/{}/cors.bin", server.endpoint(), server.bucket());
    let resp = server
        .http()
        .put(&url)
        .header("origin", "https://app.example")
        .body(vec![7u8; 512])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 503);
    let exposed = resp
        .headers()
        .get("access-control-expose-headers")
        .expect("expose list on the 503")
        .to_str()
        .unwrap()
        .to_ascii_lowercase();
    for name in ["x-deltaglider-reason", "retry-after"] {
        assert!(exposed.contains(name), "{name} not exposed: {exposed}");
    }
    let pre = reqwest::Client::new()
        .request(reqwest::Method::OPTIONS, &url)
        .header("origin", "https://app.example")
        .header("access-control-request-method", "PUT")
        .send()
        .await
        .unwrap();
    assert_eq!(
        pre.headers()
            .get("access-control-allow-origin")
            .and_then(|v| v.to_str().ok()),
        Some("*"),
        "{:?}",
        pre.headers()
    );
}

/// A backend name outside the shared name rule is a 400 on every write path, and nothing changes.
#[tokio::test]
async fn config_writes_refuse_a_backend_name_outside_the_rule() {
    let server = TestServer::builder()
        .auth("BENAME1", "BENAMESECRET1")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;
    let base = format!("{}/_/api/admin", server.endpoint());
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().to_str().unwrap();
    let backends = || async {
        let body: serde_json::Value = admin
            .get(format!("{base}/backends"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        body["backends"].clone()
    };
    let before = backends().await;
    let long = "b".repeat(65);
    for name in [
        "",
        "a:b/c?d#e%2F",
        "<img src=x>",
        "has space",
        "..",
        long.as_str(),
    ] {
        let refused = |what: &str, status: StatusCode, body: &str| {
            assert_eq!(status, StatusCode::BAD_REQUEST, "{what} {name:?}: {body}");
            assert!(body.contains("The backend name"), "{what} {name:?}: {body}");
        };
        let resp = admin
            .post(format!("{base}/backends"))
            .json(&json!({ "name": name, "type": "filesystem", "path": path }))
            .send()
            .await
            .unwrap();
        let status = resp.status();
        refused("create", status, &resp.text().await.unwrap());
        let section = json!({
            "backends": [{ "name": name, "type": "filesystem", "path": path }]
        });
        for (method, url) in [
            ("PUT", format!("{base}/config/section/storage")),
            ("POST", format!("{base}/config/section/storage/validate")),
        ] {
            let req = match method {
                "PUT" => admin.put(&url),
                _ => admin.post(&url),
            };
            let resp = req.json(&section).send().await.unwrap();
            let status = resp.status();
            refused(&url, status, &resp.text().await.unwrap());
        }
        let yaml = format!(
            "storage:\n  backends:\n    - name: {}\n      type: filesystem\n      path: {path}\n",
            serde_json::to_string(name).unwrap()
        );
        for route in ["validate", "apply"] {
            let resp = admin
                .post(format!("{base}/config/{route}"))
                .json(&json!({ "yaml": yaml }))
                .send()
                .await
                .unwrap();
            let status = resp.status();
            let body = resp.text().await.unwrap();
            refused(route, status, &body);
            assert!(body.contains("storage.backends[0].name: "), "{body}");
        }
    }
    assert_eq!(before, backends().await);

    // Two names inside the rule that read one DGP_BACKEND_<NAME>_* variable.
    let shared = "DGP_BACKEND_HETZNER_FSN1_ENCRYPTION_KEY";
    let second = tempfile::tempdir().unwrap();
    let mut pair: serde_json::Value = admin
        .get(format!("{base}/config/section/storage"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let list = pair["backends"]
        .as_array_mut()
        .expect("the storage section lists backends");
    list.push(json!({ "name": "hetzner-fsn1", "type": "filesystem", "path": path }));
    list.push(json!({ "name": "Hetzner.FSN1", "type": "filesystem", "path": second.path() }));
    let resp = admin
        .put(format!("{base}/config/section/storage"))
        .json(&pair)
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let body = resp.text().await.unwrap();
    assert!(!status.is_success(), "section PUT {status}: {body}");
    assert!(
        body.contains("'hetzner-fsn1' and 'Hetzner.FSN1'") && body.contains(shared),
        "{body}"
    );
    assert_eq!(before, backends().await);
    let create = |name: &'static str, dir: String| {
        admin
            .post(format!("{base}/backends"))
            .json(&json!({ "name": name, "type": "filesystem", "path": dir }))
            .send()
    };
    let resp = create("hetzner-fsn1", path.to_string()).await.unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::CREATED,
        "{}",
        resp.text().await.unwrap()
    );
    let resp = create("Hetzner.FSN1", second.path().display().to_string())
        .await
        .unwrap();
    let status = resp.status();
    let body = resp.text().await.unwrap();
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body.contains(shared) && body.contains("'hetzner-fsn1'"),
        "{body}"
    );
}
