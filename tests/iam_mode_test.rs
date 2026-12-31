// SPDX-License-Identifier: BUSL-1.1

//! Integration tests for Phase 3c.2 — `access.iam_mode: declarative`
//! gates admin-API IAM mutation routes.
//!
//! Setup: spin up a server with `iam_mode: gui` (default), verify
//! user create/update works; flip to `declarative` via `/apply`,
//! verify the same calls return 403. Then flip back to `gui` and
//! verify CRUD is restored. This covers:
//!
//! 1. The middleware is correctly layered on IAM routes only.
//! 2. The guard reads the CURRENT config (hot-reloadable) — not a
//!    cached flag.
//! 3. Read endpoints (GET /users, GET /groups) keep working in
//!    declarative mode.
//! 4. Non-IAM routes (config, backend, session) are unaffected.

use crate::common;

use common::{admin_http_client, TestServer};
use reqwest::StatusCode;
use serde_json::json;

/// Gui→declarative flip requires non-empty YAML IAM; `declarative-iam-export`
/// comes from the encrypted DB — bootstrap-only instances have **no** IAM rows,
/// so create a minimal anchor user first.
async fn ensure_db_has_iam_row_for_declarative_export(admin: &reqwest::Client, endpoint: &str) {
    let resp = admin
        .get(format!("{}/_/api/admin/users", endpoint))
        .send()
        .await
        .unwrap();
    let users: Vec<serde_json::Value> = resp.json().await.unwrap();
    if !users.is_empty() {
        return;
    }
    let resp = admin
        .post(format!("{}/_/api/admin/users", endpoint))
        .json(&json!({
            "name": "declarative-flip-anchor",
            "permissions": [{
                "actions": ["read", "write", "delete", "list", "admin"],
                "resources": ["*"]
            }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::CREATED,
        "anchor IAM user for declarative flip"
    );
}

/// Set the server's iam_mode via /apply. Merges into the existing
/// export so other config (backend, credentials) is preserved.
///
/// Flipping to **declarative** requires non-empty `access.iam_users` (etc.) in the
/// YAML so the server does not wipe the DB — use `declarative-iam-export`, which
/// projects the live IAM DB into that shape.
async fn set_iam_mode(admin: &reqwest::Client, endpoint: &str, mode: &str) {
    let exported: String = admin
        .get(format!("{}/_/api/admin/config/export", endpoint))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();

    let mut doc: serde_yaml::Value = serde_yaml::from_str(&exported)
        .unwrap_or(serde_yaml::Value::Mapping(serde_yaml::Mapping::new()));
    let root = doc.as_mapping_mut().unwrap();
    let access = root
        .entry(serde_yaml::Value::String("access".into()))
        .or_insert_with(|| serde_yaml::Value::Mapping(serde_yaml::Mapping::new()));

    if mode == "declarative" {
        ensure_db_has_iam_row_for_declarative_export(admin, endpoint).await;
        let decl_yaml: String = admin
            .get(format!(
                "{}/_/api/admin/config/declarative-iam-export",
                endpoint
            ))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        let decl: serde_yaml::Value =
            serde_yaml::from_str(&decl_yaml).expect("declarative-iam-export YAML");
        let decl_access = decl
            .get(serde_yaml::Value::String("access".into()))
            .expect("declarative-iam-export must contain access:")
            .as_mapping()
            .expect("access must be a mapping");
        let access_map = access.as_mapping_mut().unwrap();
        for (k, v) in decl_access {
            access_map.insert(k.clone(), v.clone());
        }
    } else {
        access
            .as_mapping_mut()
            .unwrap()
            .insert(serde_yaml::Value::String("iam_mode".into()), mode.into());
    }
    let merged = serde_yaml::to_string(&doc).unwrap();

    let resp = admin
        .post(format!("{}/_/api/admin/config/apply", endpoint))
        .json(&json!({ "yaml": merged }))
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let body = resp.text().await.unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "setting iam_mode={mode} must succeed, body: {body}"
    );
}

#[tokio::test]
async fn test_declarative_mode_returns_403_on_user_create() {
    let server = TestServer::builder().auth("IAMMK1", "IAMMS1").build().await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Flip to declarative.
    set_iam_mode(&admin, &server.endpoint(), "declarative").await;

    let resp = admin
        .post(format!("{}/_/api/admin/users", server.endpoint()))
        .json(&json!({ "name": "alice" }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::FORBIDDEN,
        "user create in declarative mode must be 403"
    );
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["error"], "iam_declarative");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("apply the full document"),
        "error body must point to the declarative workflow: {body}"
    );
}

/// The batch enable/disable (#213) is an IAM mutation like the others.
#[tokio::test]
async fn test_declarative_mode_refuses_batch_enable() {
    let server = TestServer::builder()
        .auth("IAMMK10", "IAMMS10")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;
    set_iam_mode(&admin, &server.endpoint(), "declarative").await;
    let resp = admin
        .patch(format!("{}/_/api/admin/users", server.endpoint()))
        .json(&json!({ "users": [{ "id": 1, "version": "0".repeat(32) }], "enabled": false }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["error"], "iam_declarative");
}

/// In declarative mode the YAML config owns IAM. The full-IAM YAML import
/// (`declarative-iam-apply`) reconciles the DB from an uploaded file, so it
/// must refuse like every other IAM mutation: else the DB drifts from the
/// config file until the next config apply silently undoes the import. The
/// dry run (`declarative-iam-validate`) changes nothing and stays open.
#[tokio::test]
async fn test_declarative_mode_refuses_full_iam_import() {
    let server = TestServer::builder().auth("IAMMK9", "IAMMS9").build().await;
    let admin = admin_http_client(&server.endpoint()).await;
    set_iam_mode(&admin, &server.endpoint(), "declarative").await;

    let users_before: serde_json::Value = admin
        .get(format!("{}/_/api/admin/users", server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let yaml = "access:\n  iam_users:\n    - name: dana\n      access_key_id: AKDANAIMPORT\n      \
                secret_access_key: SECRETDANAIMPORT\n      permissions:\n        - actions: [read]\n          \
                resources: [\"releases/*\"]\n";

    let resp = admin
        .post(format!(
            "{}/_/api/admin/config/declarative-iam-validate",
            server.endpoint()
        ))
        .json(&json!({ "yaml": yaml }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "the dry run stays open");

    let resp = admin
        .post(format!(
            "{}/_/api/admin/config/declarative-iam-apply",
            server.endpoint()
        ))
        .header("if-match", "*")
        .json(&json!({ "yaml": yaml }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["error"], "iam_declarative");

    let users_after: serde_json::Value = admin
        .get(format!("{}/_/api/admin/users", server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        users_before, users_after,
        "the refused import changes nothing"
    );
}

#[tokio::test]
async fn test_declarative_mode_allows_user_list() {
    let server = TestServer::builder().auth("IAMMK2", "IAMMS2").build().await;
    let admin = admin_http_client(&server.endpoint()).await;

    set_iam_mode(&admin, &server.endpoint(), "declarative").await;

    // Read routes stay allowed — the GUI must still display state.
    let resp = admin
        .get(format!("{}/_/api/admin/users", server.endpoint()))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "list users in declarative mode must still work"
    );
}

#[tokio::test]
async fn test_declarative_mode_blocks_group_mutations() {
    let server = TestServer::builder().auth("IAMMK3", "IAMMS3").build().await;
    let admin = admin_http_client(&server.endpoint()).await;

    set_iam_mode(&admin, &server.endpoint(), "declarative").await;

    // Group create blocked.
    let resp = admin
        .post(format!("{}/_/api/admin/groups", server.endpoint()))
        .json(&json!({ "name": "admins", "permissions": [] }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // Group list allowed.
    let resp = admin
        .get(format!("{}/_/api/admin/groups", server.endpoint()))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_declarative_mode_blocks_ext_auth_provider_mutations() {
    let server = TestServer::builder().auth("IAMMK4", "IAMMS4").build().await;
    let admin = admin_http_client(&server.endpoint()).await;

    set_iam_mode(&admin, &server.endpoint(), "declarative").await;

    let resp = admin
        .post(format!(
            "{}/_/api/admin/ext-auth/providers",
            server.endpoint()
        ))
        .json(&json!({
            "name": "corp-sso",
            "provider_type": "oidc",
            "oidc_issuer_url": "https://example.com",
            "client_id": "x",
            "client_secret": "y",
            "redirect_uri": "http://localhost/cb"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn test_declarative_mode_does_not_block_config_routes() {
    let server = TestServer::builder().auth("IAMMK5", "IAMMS5").build().await;
    let admin = admin_http_client(&server.endpoint()).await;

    set_iam_mode(&admin, &server.endpoint(), "declarative").await;

    // Config PUT still works — declarative mode only blocks IAM
    // mutations.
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

    // And /apply still works (it's how operators flip BACK to gui).
    // The helper above already exercised this.
}

#[tokio::test]
async fn test_declarative_to_gui_toggle_hot_restores_crud() {
    let server = TestServer::builder().auth("IAMMK6", "IAMMS6").build().await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Start in gui: create works (201 Created per REST conventions).
    let resp = admin
        .post(format!("{}/_/api/admin/users", server.endpoint()))
        .json(&json!({ "name": "bob" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);

    // Flip to declarative: create blocked.
    set_iam_mode(&admin, &server.endpoint(), "declarative").await;
    let resp = admin
        .post(format!("{}/_/api/admin/users", server.endpoint()))
        .json(&json!({ "name": "charlie" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // Flip back to gui: create works again.
    set_iam_mode(&admin, &server.endpoint(), "gui").await;
    let resp = admin
        .post(format!("{}/_/api/admin/users", server.endpoint()))
        .json(&json!({ "name": "diana" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
}

/// Exercise the "declarative → gui →
/// declarative" flip sequence end-to-end. Catches any regression
/// where session state (bootstrap-password hash verification, rate
/// limiter, admission chain) drifts during mode transitions.
#[tokio::test]
async fn test_mode_flip_cycle_preserves_session_and_chain() {
    let server = TestServer::builder()
        .auth("FLIP", "FLIPSECRET")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Initial: gui mode, write allowed.
    let resp = admin
        .post(format!("{}/_/api/admin/users", server.endpoint()))
        .json(&json!({ "name": "alice-before" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);

    // Flip to declarative; the SAME session must still authenticate for
    // reads (middleware reads session before iam_mode gate runs).
    set_iam_mode(&admin, &server.endpoint(), "declarative").await;
    let resp = admin
        .get(format!("{}/_/api/admin/users", server.endpoint()))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "existing session must survive a gui→declarative flip for reads"
    );

    // Flip back to gui; writes restored.
    set_iam_mode(&admin, &server.endpoint(), "gui").await;
    let resp = admin
        .post(format!("{}/_/api/admin/users", server.endpoint()))
        .json(&json!({ "name": "alice-after" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);

    // Flip AGAIN (declarative); write blocked.
    set_iam_mode(&admin, &server.endpoint(), "declarative").await;
    let resp = admin
        .post(format!("{}/_/api/admin/users", server.endpoint()))
        .json(&json!({ "name": "should-be-blocked" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // Config PUT is still allowed even after multiple flips.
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
}

/// H9: Test Connection mutates nothing, so it answers in declarative mode
/// too (the GUI keeps the button live there).
#[tokio::test]
async fn provider_test_connection_works_in_declarative_mode() {
    let server = TestServer::builder().auth("IAMMK9", "IAMMS9").build().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    set_iam_mode(&admin, &ep, "declarative").await;
    let resp = admin
        .post(format!("{ep}/_/api/admin/ext-auth/providers/test"))
        .json(&json!({
            "client_id": "cid",
            "issuer_url": "https://this-does-not-exist.invalid",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let result: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(result["success"], false, "{result}");
}

/// The mapping preview is a POST that reads only, so it answers in
/// declarative mode; the membership sync writes the DB, so it stays 403.
#[tokio::test]
async fn mapping_preview_works_in_declarative_mode_and_sync_does_not() {
    let server = TestServer::builder()
        .auth("IAMMK10", "IAMMS10")
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    set_iam_mode(&admin, &ep, "declarative").await;
    let resp = admin
        .post(format!("{ep}/_/api/admin/ext-auth/mappings/preview"))
        .json(&json!({ "email": "dana@example.com" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let result: serde_json::Value = resp.json().await.unwrap();
    assert!(result["group_names"].is_array(), "{result}");
    let resp = admin
        .post(format!("{ep}/_/api/admin/ext-auth/sync-memberships"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
}

/// The full-IAM import deletes what its YAML leaves out. A user created
/// after the check is not in the counts that the operator reviewed, so the
/// apply that carries the version of the check is refused (409
/// `stale_version`) and deletes nothing.
#[tokio::test]
async fn test_full_iam_import_refuses_a_set_that_changed_after_its_check() {
    let server = TestServer::builder()
        .auth("IAMMK10", "IAMMS10")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;
    let base = format!("{}/_/api/admin/config", server.endpoint());
    let yaml = "access:\n  iam_users:\n    - name: dana\n      access_key_id: AKDANAIMPORT\n      \
                secret_access_key: SECRETDANAIMPORT\n      permissions:\n        - actions: [read]\n          \
                resources: [\"releases/*\"]\n";
    let check = |yaml: &str| {
        let admin = admin.clone();
        let url = format!("{base}/declarative-iam-validate");
        let yaml = yaml.to_string();
        async move {
            let body: serde_json::Value = admin
                .post(url)
                .json(&json!({ "yaml": yaml }))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            body["version"]
                .as_str()
                .expect("the dry run names the version")
                .to_string()
        }
    };
    let apply = |yaml: &str, version: Option<String>| {
        let admin = admin.clone();
        let url = format!("{base}/declarative-iam-apply");
        let yaml = yaml.to_string();
        async move {
            let mut req = admin.post(url).json(&json!({ "yaml": yaml }));
            req = match version {
                Some(v) => req.header("If-Match", format!("\"{v}\"")),
                None => req.header("If-Match", "*"),
            };
            req.send().await.unwrap()
        }
    };
    let names = || {
        let admin = admin.clone();
        let url = format!("{}/_/api/admin/users", server.endpoint());
        async move {
            let users: Vec<serde_json::Value> =
                admin.get(url).send().await.unwrap().json().await.unwrap();
            let mut names: Vec<String> = users
                .iter()
                .map(|u| u["name"].as_str().unwrap().to_string())
                .collect();
            names.sort();
            names
        }
    };

    let checked = check(yaml).await;
    let resp = admin
        .post(format!("{}/_/api/admin/users", server.endpoint()))
        .json(&json!({ "name": "late-user", "permissions": [{ "actions": ["read"], "resources": ["releases/*"] }] }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let with_late = names().await;
    assert!(with_late.contains(&"late-user".to_string()));

    let resp = apply(yaml, Some(checked)).await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    let body = resp.text().await.unwrap();
    assert!(body.contains("stale_version"), "{body}");
    assert_eq!(
        names().await,
        with_late,
        "the refused import changes nothing"
    );

    // The new check names the new version, and its apply goes through.
    let again = check(yaml).await;
    let resp = apply(yaml, Some(again)).await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "{}",
        resp.text().await.unwrap()
    );
    assert_eq!(
        names().await,
        vec!["dana"],
        "the import of the new check replaces the set"
    );
}

/// Group memberships and external identities are part of the IAM set version:
/// a membership or binding change after the check refuses the import (409
/// `stale_version`) and leaves the change intact.
#[tokio::test]
async fn test_full_iam_import_refuses_membership_and_identity_changes_after_check() {
    let server = TestServer::builder()
        .auth("IAMMK11", "IAMMS11")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;
    let base = format!("{}/_/api/admin/config", server.endpoint());

    let check = |yaml: &str| {
        let admin = admin.clone();
        let url = format!("{base}/declarative-iam-validate");
        let yaml = yaml.to_string();
        async move {
            let resp = admin
                .post(url)
                .json(&json!({ "yaml": yaml }))
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let body: serde_json::Value = resp.json().await.unwrap();
            body["version"]
                .as_str()
                .expect("the dry run names the version")
                .to_string()
        }
    };
    let apply = |yaml: &str, version: Option<String>| {
        let admin = admin.clone();
        let url = format!("{base}/declarative-iam-apply");
        let yaml = yaml.to_string();
        async move {
            let mut req = admin.post(url).json(&json!({ "yaml": yaml }));
            req = match version {
                Some(v) => req.header("If-Match", format!("\"{v}\"")),
                None => req.header("If-Match", "*"),
            };
            req.send().await.unwrap()
        }
    };

    // Seed a user, a group, and an OIDC provider.
    let seed = "\
access:
  iam_groups:
    - name: Engineering
      permissions:
        - actions: [read]
          resources: [\"releases/*\"]
  auth_providers:
    - name: corp
      provider_type: oidc
      issuer_url: \"https://idp.example.com\"
      client_id: cid
      client_secret: cs
  iam_users:
    - name: dana
      access_key_id: AKDANAMEM1
      secret_access_key: SECRETDANAMEM1
      permissions:
        - actions: [read]
          resources: [\"releases/*\"]
";
    let resp = apply(seed, None).await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "{}",
        resp.text().await.unwrap()
    );

    // Look up dana and Engineering ids.
    let users: Vec<serde_json::Value> = admin
        .get(format!("{}/_/api/admin/users", server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let dana_id = users.iter().find(|u| u["name"] == "dana").unwrap()["id"]
        .as_i64()
        .unwrap();
    let groups: Vec<serde_json::Value> = admin
        .get(format!("{}/_/api/admin/groups", server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let eng_id = groups.iter().find(|g| g["name"] == "Engineering").unwrap()["id"]
        .as_i64()
        .unwrap();

    // 1. Validate while dana is not a member, then add dana to Engineering.
    let v_before_member = check(seed).await;
    let resp = admin
        .post(format!(
            "{}/_/api/admin/groups/{eng_id}/members",
            server.endpoint()
        ))
        .header(
            "if-match",
            common::row_if_match(&admin, &server.endpoint(), "groups", eng_id).await,
        )
        .json(&json!({ "user_id": dana_id }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // The stale apply must be refused and must NOT revert the membership.
    let resp = apply(seed, Some(v_before_member)).await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    let body = resp.text().await.unwrap();
    assert!(body.contains("stale_version"), "{body}");
    let groups_after: Vec<serde_json::Value> = admin
        .get(format!("{}/_/api/admin/groups", server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let eng = groups_after
        .iter()
        .find(|g| g["name"] == "Engineering")
        .unwrap();
    let member_ids: Vec<i64> = eng["member_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_i64().unwrap())
        .collect();
    assert_eq!(
        member_ids,
        vec![dana_id],
        "the refused import must not revert the membership"
    );

    // 2. Validate, then mutate only an external identity via a concurrent import.
    let seed_with_member = "\
access:
  iam_groups:
    - name: Engineering
      permissions:
        - actions: [read]
          resources: [\"releases/*\"]
  auth_providers:
    - name: corp
      provider_type: oidc
      issuer_url: \"https://idp.example.com\"
      client_id: cid
      client_secret: cs
  iam_users:
    - name: dana
      access_key_id: AKDANAMEM1
      secret_access_key: SECRETDANAMEM1
      groups: [Engineering]
      permissions:
        - actions: [read]
          resources: [\"releases/*\"]
";
    let with_old_ident = format!(
        "{seed_with_member}  external_identities:\n    - user: dana\n      provider: corp\n      issuer: https://idp.example.com\n      subject: sub-dana\n      email: old@example.com\n"
    );
    let with_new_ident = format!(
        "{seed_with_member}  external_identities:\n    - user: dana\n      provider: corp\n      issuer: https://idp.example.com\n      subject: sub-dana\n      email: fresh@example.com\n"
    );
    let v_before_ident = check(&with_old_ident).await;
    let resp = apply(&with_new_ident, None).await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "{}",
        resp.text().await.unwrap()
    );

    // The stale apply must be refused and leave the external identity untouched.
    let resp = apply(&with_old_ident, Some(v_before_ident)).await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    let body = resp.text().await.unwrap();
    assert!(body.contains("stale_version"), "{body}");
    let exported = admin
        .get(format!(
            "{base}/declarative-iam-export?include_secrets=true"
        ))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(exported.contains("fresh@example.com"), "{exported}");
    assert!(!exported.contains("old@example.com"), "{exported}");
}
