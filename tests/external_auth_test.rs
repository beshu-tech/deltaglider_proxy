// SPDX-License-Identifier: BUSL-1.1

//! Integration tests for external authentication: provider CRUD, group mapping,
//! whoami, preview, backup/restore, and sync memberships.
//!
//! These tests exercise the admin API endpoints via HTTP against a real TestServer.
//! The actual OAuth redirect flow (browser → IdP → callback) cannot be tested
//! without a real OIDC provider, but everything around it is covered.

use crate::common;

use common::{
    admin_http_client, get_ext_auth_version, get_iam_version, wait_for_ext_auth_rebuild,
    wait_for_iam_rebuild, TestServer,
};
use reqwest::StatusCode;
use serde_json::json;

// ── Helpers ──

async fn setup() -> (TestServer, reqwest::Client) {
    let server = TestServer::builder()
        .auth("test_key", "test_secret")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;
    (server, admin)
}

async fn create_provider(admin: &reqwest::Client, endpoint: &str, name: &str) -> serde_json::Value {
    let resp = admin
        .post(format!("{}/_/api/admin/ext-auth/providers", endpoint))
        .json(&json!({
            "name": name,
            "provider_type": "oidc",
            "enabled": true,
            "display_name": format!("{} Display", name),
            "client_id": "test-client-id.apps.googleusercontent.com",
            "client_secret": "test-secret-12345",
            "issuer_url": "https://accounts.google.com",
            "scopes": "openid email profile",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status().as_u16(),
        201,
        "create provider '{}' failed",
        name
    );
    resp.json().await.unwrap()
}

async fn create_group(admin: &reqwest::Client, endpoint: &str, name: &str) -> serde_json::Value {
    let resp = admin
        .post(format!("{}/_/api/admin/groups", endpoint))
        .json(&json!({
            "name": name,
            "description": format!("{} group", name),
            "permissions": [{"effect": "Allow", "actions": ["read", "list"], "resources": ["*"]}],
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status().as_u16(),
        201,
        "create group '{}' failed",
        name
    );
    resp.json().await.unwrap()
}

async fn create_mapping_rule(
    admin: &reqwest::Client,
    endpoint: &str,
    match_type: &str,
    match_value: &str,
    group_id: i64,
) -> serde_json::Value {
    let resp = admin
        .post(format!("{}/_/api/admin/ext-auth/mappings", endpoint))
        .json(&json!({
            "match_type": match_type,
            "match_value": match_value,
            "group_id": group_id,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 201, "create mapping rule failed");
    resp.json().await.unwrap()
}

// ============================================================================
// Provider CRUD
// ============================================================================

#[tokio::test]
async fn test_create_provider() {
    let (server, admin) = setup().await;
    let provider = create_provider(&admin, &server.endpoint(), "google-corp").await;

    assert_eq!(provider["name"], "google-corp");
    assert_eq!(provider["provider_type"], "oidc");
    assert_eq!(provider["enabled"], true);
    assert_eq!(provider["display_name"], "google-corp Display");
    assert!(provider["id"].as_i64().unwrap() > 0);
}

#[tokio::test]
async fn test_list_providers_masks_secrets() {
    let (server, admin) = setup().await;
    create_provider(&admin, &server.endpoint(), "prov1").await;

    let resp = admin
        .get(format!(
            "{}/_/api/admin/ext-auth/providers",
            server.endpoint()
        ))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success());
    let providers: Vec<serde_json::Value> = resp.json().await.unwrap();
    assert_eq!(providers.len(), 1);
    assert_eq!(
        providers[0]["client_secret"], "****",
        "Secret should be masked in list response"
    );
}

#[tokio::test]
async fn test_update_provider_partial() {
    let (server, admin) = setup().await;
    let provider = create_provider(&admin, &server.endpoint(), "prov1").await;
    let id = provider["id"].as_i64().unwrap();

    let resp = admin
        .put(format!(
            "{}/_/api/admin/ext-auth/providers/{}",
            server.endpoint(),
            id
        ))
        .header("if-match", "*")
        .json(&json!({"enabled": false}))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success());
    let updated: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(updated["enabled"], false);
    assert_eq!(updated["name"], "prov1", "Name should be unchanged");
}

#[tokio::test]
async fn test_delete_provider() {
    let (server, admin) = setup().await;
    let provider = create_provider(&admin, &server.endpoint(), "to-delete").await;
    let id = provider["id"].as_i64().unwrap();

    let resp = admin
        .delete(format!(
            "{}/_/api/admin/ext-auth/providers/{}",
            server.endpoint(),
            id
        ))
        .header("if-match", "*")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // Verify gone
    let resp = admin
        .get(format!(
            "{}/_/api/admin/ext-auth/providers",
            server.endpoint()
        ))
        .send()
        .await
        .unwrap();
    let providers: Vec<serde_json::Value> = resp.json().await.unwrap();
    assert!(providers.is_empty());
}

#[tokio::test]
async fn test_provider_requires_session() {
    let (server, _admin) = setup().await;
    // Use a client without session cookie
    let anon = reqwest::Client::new();
    let resp = anon
        .post(format!(
            "{}/_/api/admin/ext-auth/providers",
            server.endpoint()
        ))
        .json(&json!({"name": "x", "provider_type": "oidc"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_test_provider_bad_issuer() {
    let (server, admin) = setup().await;

    // Create with a bad issuer URL
    let resp = admin
        .post(format!(
            "{}/_/api/admin/ext-auth/providers",
            server.endpoint()
        ))
        .json(&json!({
            "name": "bad-issuer",
            "provider_type": "oidc",
            "enabled": true,
            "client_id": "cid",
            "client_secret": "csec",
            "issuer_url": "https://this-does-not-exist.invalid",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 201);
    let provider: serde_json::Value = resp.json().await.unwrap();
    let id = provider["id"].as_i64().unwrap();

    // Test connection — should fail
    let resp = admin
        .post(format!(
            "{}/_/api/admin/ext-auth/providers/{}/test",
            server.endpoint(),
            id
        ))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success()); // Endpoint returns 200 with success=false
    let result: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(result["success"], false);
    assert!(result["error"].as_str().is_some());
}

// ============================================================================
// Group Mapping Rules
// ============================================================================

#[tokio::test]
async fn test_create_mapping_rule() {
    let (server, admin) = setup().await;
    let group = create_group(&admin, &server.endpoint(), "employees").await;
    let gid = group["id"].as_i64().unwrap();

    let rule = create_mapping_rule(
        &admin,
        &server.endpoint(),
        "email_domain",
        "company.com",
        gid,
    )
    .await;
    assert_eq!(rule["match_type"], "email_domain");
    assert_eq!(rule["match_value"], "company.com");
    assert_eq!(rule["group_id"], gid);
}

#[tokio::test]
async fn test_create_mapping_invalid_match_type() {
    let (server, admin) = setup().await;
    let group = create_group(&admin, &server.endpoint(), "g").await;
    let gid = group["id"].as_i64().unwrap();

    let resp = admin
        .post(format!(
            "{}/_/api/admin/ext-auth/mappings",
            server.endpoint()
        ))
        .json(&json!({
            "match_type": "invalid_type",
            "match_value": "anything",
            "group_id": gid,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_create_mapping_invalid_regex() {
    let (server, admin) = setup().await;
    let group = create_group(&admin, &server.endpoint(), "g").await;
    let gid = group["id"].as_i64().unwrap();

    let resp = admin
        .post(format!(
            "{}/_/api/admin/ext-auth/mappings",
            server.endpoint()
        ))
        .json(&json!({
            "match_type": "email_regex",
            "match_value": "[invalid",
            "group_id": gid,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_update_and_delete_mapping_rule() {
    let (server, admin) = setup().await;
    let group = create_group(&admin, &server.endpoint(), "g").await;
    let gid = group["id"].as_i64().unwrap();
    let rule =
        create_mapping_rule(&admin, &server.endpoint(), "email_domain", "old.com", gid).await;
    let rule_id = rule["id"].as_i64().unwrap();

    // Update
    let resp = admin
        .put(format!(
            "{}/_/api/admin/ext-auth/mappings/{}",
            server.endpoint(),
            rule_id
        ))
        .header("if-match", "*")
        .json(&json!({"match_value": "new.com"}))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success());
    let updated: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(updated["match_value"], "new.com");

    // Delete
    let resp = admin
        .delete(format!(
            "{}/_/api/admin/ext-auth/mappings/{}",
            server.endpoint(),
            rule_id
        ))
        .header("if-match", "*")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
}

/// B1 regression: every mapping-rule mutation (create / update / delete)
/// MUST rebuild the IAM index. Pre-fix the mapping handlers only triggered
/// config-sync and skipped `rebuild_iam_index`, leaving stale group
/// resolution (and split-brain across HA instances). We observe the fix via
/// the monotonic `iam` counter, which is bumped INSIDE
/// `rebuild_iam_index` — if the handler skips the rebuild, the version never
/// advances and `wait_for_iam_rebuild` panics after its 5s deadline.
#[tokio::test]
async fn mapping_mutations_rebuild_iam_index() {
    let (server, admin) = setup().await;
    let endpoint = server.endpoint();
    let group = create_group(&admin, &endpoint, "mappers").await;
    let gid = group["id"].as_i64().unwrap();

    // CREATE bumps the IAM version.
    let before_create = get_iam_version(&admin, &endpoint).await;
    let rule = create_mapping_rule(&admin, &endpoint, "email_domain", "old.com", gid).await;
    let rule_id = rule["id"].as_i64().unwrap();
    wait_for_iam_rebuild(&admin, &endpoint, before_create).await;

    // UPDATE bumps the IAM version.
    let before_update = get_iam_version(&admin, &endpoint).await;
    let resp = admin
        .put(format!(
            "{}/_/api/admin/ext-auth/mappings/{}",
            endpoint, rule_id
        ))
        .header("if-match", "*")
        .json(&json!({"match_value": "new.com"}))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success(), "update mapping rule failed");
    wait_for_iam_rebuild(&admin, &endpoint, before_update).await;

    // DELETE bumps the IAM version.
    let before_delete = get_iam_version(&admin, &endpoint).await;
    let resp = admin
        .delete(format!(
            "{}/_/api/admin/ext-auth/mappings/{}",
            endpoint, rule_id
        ))
        .header("if-match", "*")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    wait_for_iam_rebuild(&admin, &endpoint, before_delete).await;
}

/// B2 regression: provider create/update/delete must run `rebuild_external_auth`
/// to completion and bump the ext-auth version counter ON SUCCESS. The counter
/// is bumped only at the END of `rebuild_external_auth` (after the rebuilt
/// provider set is live) — a skipped or errored rebuild would never advance it,
/// hanging `wait_for_ext_auth_rebuild` to its 5s panic. This proves the rebuild
/// is wired into the success path of each provider mutation.
#[tokio::test]
async fn provider_mutations_bump_ext_auth_version() {
    let (server, admin) = setup().await;
    let endpoint = server.endpoint();

    // CREATE bumps the ext-auth version.
    let before_create = get_ext_auth_version(&admin, &endpoint).await;
    let provider = create_provider(&admin, &endpoint, "acme").await;
    let pid = provider["id"].as_i64().unwrap();
    wait_for_ext_auth_rebuild(&admin, &endpoint, before_create).await;

    // UPDATE bumps the ext-auth version.
    let before_update = get_ext_auth_version(&admin, &endpoint).await;
    let resp = admin
        .put(format!(
            "{}/_/api/admin/ext-auth/providers/{}",
            endpoint, pid
        ))
        .header("if-match", "*")
        .json(&json!({"display_name": "ACME Updated"}))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success(), "update provider failed");
    wait_for_ext_auth_rebuild(&admin, &endpoint, before_update).await;

    // DELETE bumps the ext-auth version.
    let before_delete = get_ext_auth_version(&admin, &endpoint).await;
    let resp = admin
        .delete(format!(
            "{}/_/api/admin/ext-auth/providers/{}",
            endpoint, pid
        ))
        .header("if-match", "*")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    wait_for_ext_auth_rebuild(&admin, &endpoint, before_delete).await;
}

// ============================================================================
// Preview
// ============================================================================

#[tokio::test]
async fn test_preview_mapping_match() {
    let (server, admin) = setup().await;
    let group = create_group(&admin, &server.endpoint(), "employees").await;
    let gid = group["id"].as_i64().unwrap();
    create_mapping_rule(
        &admin,
        &server.endpoint(),
        "email_domain",
        "company.com",
        gid,
    )
    .await;

    let resp = admin
        .post(format!(
            "{}/_/api/admin/ext-auth/mappings/preview",
            server.endpoint()
        ))
        .json(&json!({"email": "alice@company.com"}))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success());
    let result: serde_json::Value = resp.json().await.unwrap();
    let group_names = result["group_names"].as_array().unwrap();
    assert_eq!(group_names.len(), 1);
    assert_eq!(group_names[0], "employees");
}

#[tokio::test]
async fn test_preview_mapping_no_match() {
    let (server, admin) = setup().await;
    let group = create_group(&admin, &server.endpoint(), "employees").await;
    let gid = group["id"].as_i64().unwrap();
    create_mapping_rule(
        &admin,
        &server.endpoint(),
        "email_domain",
        "company.com",
        gid,
    )
    .await;

    let resp = admin
        .post(format!(
            "{}/_/api/admin/ext-auth/mappings/preview",
            server.endpoint()
        ))
        .json(&json!({"email": "alice@other.com"}))
        .send()
        .await
        .unwrap();
    let result: serde_json::Value = resp.json().await.unwrap();
    assert!(result["group_names"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn test_preview_mapping_multiple_rules() {
    let (server, admin) = setup().await;
    let g1 = create_group(&admin, &server.endpoint(), "all-staff").await;
    let g2 = create_group(&admin, &server.endpoint(), "admins").await;

    create_mapping_rule(
        &admin,
        &server.endpoint(),
        "email_domain",
        "company.com",
        g1["id"].as_i64().unwrap(),
    )
    .await;
    create_mapping_rule(
        &admin,
        &server.endpoint(),
        "email_exact",
        "admin@company.com",
        g2["id"].as_i64().unwrap(),
    )
    .await;

    let resp = admin
        .post(format!(
            "{}/_/api/admin/ext-auth/mappings/preview",
            server.endpoint()
        ))
        .json(&json!({"email": "admin@company.com"}))
        .send()
        .await
        .unwrap();
    let result: serde_json::Value = resp.json().await.unwrap();
    let names = result["group_names"].as_array().unwrap();
    assert_eq!(names.len(), 2, "Should match both domain and exact rules");
}

// ============================================================================
// Whoami
// ============================================================================

#[tokio::test]
async fn test_whoami_no_providers() {
    let (server, _admin) = setup().await;
    let resp = reqwest::get(format!("{}/_/api/whoami", server.endpoint()))
        .await
        .unwrap();
    let body: serde_json::Value = resp.json().await.unwrap();

    // No external_providers field or empty
    let providers = body.get("external_providers");
    assert!(
        providers.is_none() || providers.unwrap().as_array().unwrap().is_empty(),
        "Should have no external providers on fresh server"
    );
}

#[tokio::test]
async fn test_whoami_with_provider() {
    let (server, admin) = setup().await;
    create_provider(&admin, &server.endpoint(), "google").await;

    let resp = reqwest::get(format!("{}/_/api/whoami", server.endpoint()))
        .await
        .unwrap();
    let body: serde_json::Value = resp.json().await.unwrap();
    let providers = body["external_providers"].as_array().unwrap();
    assert_eq!(providers.len(), 1);
    assert_eq!(providers[0]["name"], "google");
    assert_eq!(providers[0]["type"], "oidc");
}

#[tokio::test]
async fn test_whoami_disabled_provider_excluded() {
    let (server, admin) = setup().await;
    let provider = create_provider(&admin, &server.endpoint(), "disabled-prov").await;
    let id = provider["id"].as_i64().unwrap();

    // Disable it
    admin
        .put(format!(
            "{}/_/api/admin/ext-auth/providers/{}",
            server.endpoint(),
            id
        ))
        .header("if-match", "*")
        .json(&json!({"enabled": false}))
        .send()
        .await
        .unwrap();

    let resp = reqwest::get(format!("{}/_/api/whoami", server.endpoint()))
        .await
        .unwrap();
    let body: serde_json::Value = resp.json().await.unwrap();
    let providers = body
        .get("external_providers")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    assert!(
        providers.is_empty(),
        "Disabled provider should not appear in whoami"
    );
}

// ============================================================================
// External Identities & Sync
// ============================================================================

#[tokio::test]
async fn test_list_identities_empty() {
    let (server, admin) = setup().await;
    let resp = admin
        .get(format!(
            "{}/_/api/admin/ext-auth/identities",
            server.endpoint()
        ))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success());
    let ids: Vec<serde_json::Value> = resp.json().await.unwrap();
    assert!(ids.is_empty());
}

#[tokio::test]
async fn test_sync_memberships_no_changes() {
    let (server, admin) = setup().await;
    let resp = admin
        .post(format!(
            "{}/_/api/admin/ext-auth/sync-memberships",
            server.endpoint()
        ))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success());
    let result: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(result["users_updated"], 0);
    assert_eq!(result["memberships_changed"], 0);
}

// ============================================================================
// Backup includes external auth data
// ============================================================================

#[tokio::test]
async fn test_backup_includes_providers_and_rules() {
    let (server, admin) = setup().await;

    // Create provider + group + mapping rule
    create_provider(&admin, &server.endpoint(), "google").await;
    let group = create_group(&admin, &server.endpoint(), "employees").await;
    create_mapping_rule(
        &admin,
        &server.endpoint(),
        "email_domain",
        "company.com",
        group["id"].as_i64().unwrap(),
    )
    .await;

    // Export backup (legacy JSON; default response is application/zip)
    let resp = admin
        .get(format!(
            "{}/_/api/admin/backup?format=json",
            server.endpoint()
        ))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success());
    let backup: serde_json::Value = resp.json().await.unwrap();

    assert_eq!(backup["version"], 2);
    assert!(!backup["auth_providers"].as_array().unwrap().is_empty());
    assert!(!backup["mapping_rules"].as_array().unwrap().is_empty());
    assert_eq!(backup["auth_providers"][0]["name"], "google");
    assert_eq!(backup["mapping_rules"][0]["match_value"], "company.com");
}

// ============================================================================
// OAuth authorize (redirect behavior)
// ============================================================================

#[tokio::test]
async fn test_oauth_authorize_no_providers() {
    let (server, _admin) = setup().await;

    // No redirect-following client
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    let resp = client
        .get(format!(
            "{}/_/api/admin/oauth/authorize/nonexistent",
            server.endpoint()
        ))
        .send()
        .await
        .unwrap();
    // Should return 404 or error page (not a 302 redirect)
    assert_ne!(resp.status(), StatusCode::FOUND);
}

#[tokio::test]
async fn test_oauth_callback_missing_state() {
    let (server, _admin) = setup().await;

    let resp = reqwest::get(format!(
        "{}/_/api/admin/oauth/callback?code=test",
        server.endpoint()
    ))
    .await
    .unwrap();
    // A failure page: 400, never kept by a cache, one plain sentence.
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(resp.headers()["cache-control"], "no-store");
    let body = resp.text().await.unwrap();
    assert!(
        body.contains("answer was not complete. Start the sign-in again."),
        "{body}"
    );
}

#[tokio::test]
async fn test_oauth_callback_invalid_state() {
    let (server, _admin) = setup().await;

    let resp = reqwest::get(format!(
        "{}/_/api/admin/oauth/callback?code=test&state=bogus-state-token",
        server.endpoint()
    ))
    .await
    .unwrap();
    // No state cookie in this browser: the sign-in started elsewhere.
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(resp.headers()["cache-control"], "no-store");
    let body = resp.text().await.unwrap();
    assert!(
        body.contains("The sign-in was started in another browser or tab."),
        "{body}"
    );
}

#[tokio::test]
async fn test_oauth_callback_provider_error() {
    let (server, _admin) = setup().await;

    let resp = reqwest::get(format!(
        "{}/_/api/admin/oauth/callback?error=access_denied&error_description=User+cancelled",
        server.endpoint()
    ))
    .await
    .unwrap();
    // The provider's own words stay in the log; the page has one plain sentence.
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(resp.headers()["cache-control"], "no-store");
    let body = resp.text().await.unwrap();
    assert!(
        body.contains("The sign-in provider did not accept the sign-in."),
        "{body}"
    );
    assert!(
        !body.contains("access_denied") && !body.contains("User cancelled"),
        "{body}"
    );
}

/// The OAuth callback is reachable without a session. It logged the first 10
/// BYTES of `code` and `state`, and a byte slice inside a multi-byte
/// character panics: the handler died and the client saw a dropped
/// connection. Any query value must get an HTTP answer.
#[tokio::test]
async fn oauth_callback_answers_a_multibyte_code_and_state() {
    // The excerpt is built only when info is on; the default level is debug.
    let server = TestServer::builder()
        .auth("test_key", "test_secret")
        .env("RUST_LOG", "deltaglider_proxy=info")
        .build()
        .await;
    // "a" + five "é": byte 10 is inside the fifth "é".
    let multibyte = "a%C3%A9%C3%A9%C3%A9%C3%A9%C3%A9";
    let resp = reqwest::Client::new()
        .get(format!(
            "{}/_/api/admin/oauth/callback?code={multibyte}&state={multibyte}",
            server.endpoint()
        ))
        .send()
        .await;
    assert!(
        resp.is_ok(),
        "the callback dropped the connection instead of answering: {resp:?}"
    );
}

// ── A stored secret never follows a new destination ──

async fn stored_secret_is_set(admin: &reqwest::Client, endpoint: &str, name: &str) -> bool {
    let list: serde_json::Value = admin
        .get(format!("{}/_/api/admin/ext-auth/providers", endpoint))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    list.as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == name)
        .unwrap_or_else(|| panic!("provider {name} not listed: {list}"))
        .get("client_secret")
        .is_some_and(|v| !v.is_null())
}

async fn put_provider(
    admin: &reqwest::Client,
    endpoint: &str,
    id: i64,
    body: serde_json::Value,
) -> reqwest::Response {
    admin
        .put(format!(
            "{}/_/api/admin/ext-auth/providers/{}",
            endpoint, id
        ))
        .header("if-match", "*")
        .json(&body)
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn a_moved_issuer_with_no_new_secret_clears_the_stored_secret() {
    let (server, admin) = setup().await;
    let endpoint = server.endpoint();
    let created = create_provider(&admin, &endpoint, "dest-move").await;
    let id = created["id"].as_i64().unwrap();
    assert!(stored_secret_is_set(&admin, &endpoint, "dest-move").await);

    // Controls: an edit that moves nothing keeps the secret.
    for body in [
        json!({ "display_name": "Renamed display" }),
        json!({ "name": "dest-move-renamed" }),
        json!({ "issuer_url": "https://accounts.google.com" }),
        json!({ "extra_config": {} }),
    ] {
        let resp = put_provider(&admin, &endpoint, id, body.clone()).await;
        assert!(resp.status().is_success(), "{body}: {}", resp.status());
    }
    assert!(
        stored_secret_is_set(&admin, &endpoint, "dest-move-renamed").await,
        "an edit that moves no destination keeps the secret"
    );

    // The issuer moves and the request names no secret: the secret is gone.
    let resp = put_provider(
        &admin,
        &endpoint,
        id,
        json!({ "issuer_url": "https://login.example.org" }),
    )
    .await;
    assert!(resp.status().is_success(), "{}", resp.status());
    assert!(
        !stored_secret_is_set(&admin, &endpoint, "dest-move-renamed").await,
        "the stored secret followed the new issuer"
    );

    // A move together with a new secret stores the new secret.
    let resp = put_provider(
        &admin,
        &endpoint,
        id,
        json!({ "issuer_url": "https://login.example.net", "client_secret": "typed-again-777" }),
    )
    .await;
    assert!(resp.status().is_success(), "{}", resp.status());
    assert!(stored_secret_is_set(&admin, &endpoint, "dest-move-renamed").await);

    // Network policy lives in extra_config: moving it clears the secret too.
    let resp = put_provider(
        &admin,
        &endpoint,
        id,
        json!({ "extra_config": { "allow_local": true } }),
    )
    .await;
    assert!(resp.status().is_success(), "{}", resp.status());
    assert!(!stored_secret_is_set(&admin, &endpoint, "dest-move-renamed").await);
}

/// An `extra_config` key that has no effect is refused on create and update,
/// and the provider stays as it was.
#[tokio::test]
async fn an_unknown_extra_config_key_is_refused() {
    let (server, admin) = setup().await;
    let endpoint = server.endpoint();
    let resp = admin
        .post(format!("{}/_/api/admin/ext-auth/providers", endpoint))
        .json(&json!({
            "name": "domains", "provider_type": "oidc",
            "client_id": "c", "client_secret": "s",
            "issuer_url": "https://accounts.google.com",
            "extra_config": { "allowed_domains": ["example.com"] },
        }))
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let body = resp.text().await.unwrap();
    assert!(status.is_client_error(), "{status}: {body}");
    assert!(body.contains("allowed_domains"), "{body}");

    let created = create_provider(&admin, &endpoint, "domains").await;
    let id = created["id"].as_i64().unwrap();
    let resp = put_provider(
        &admin,
        &endpoint,
        id,
        json!({ "extra_config": { "provision_unmapped": true, "allow_locl": true } }),
    )
    .await;
    assert!(resp.status().is_client_error(), "{}", resp.status());
    let list: serde_json::Value = admin
        .get(format!("{}/_/api/admin/ext-auth/providers", endpoint))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let saved = list
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == id)
        .unwrap();
    assert!(
        saved.get("extra_config").is_none_or(|v| v.is_null()),
        "{saved}"
    );
}

// ============================================================================
// Conditional writes of the IAM rows (#222)
// ============================================================================

/// The row `id` as the list route answers it.
async fn listed(admin: &reqwest::Client, list_url: &str, id: i64) -> serde_json::Value {
    let rows: Vec<serde_json::Value> = admin
        .get(list_url)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    rows.into_iter()
        .find(|r| r["id"] == id)
        .unwrap_or_else(|| panic!("no row {id} at {list_url}"))
}

/// Two admins load one row. The first saves; the second's write is stale and
/// must change nothing, on every IAM write API that replaces a row.
#[tokio::test]
async fn a_stale_write_of_an_iam_row_is_refused_and_changes_nothing() {
    let (server, admin) = setup().await;
    let api = format!("{}/_/api/admin", server.endpoint());
    let group = create_group(&admin, &server.endpoint(), "Engineering").await;
    let provider = create_provider(&admin, &server.endpoint(), "corp").await;
    let rule = create_mapping_rule(
        &admin,
        &server.endpoint(),
        "email_domain",
        "acme.example",
        group["id"].as_i64().unwrap(),
    )
    .await;
    let user: serde_json::Value = admin
        .post(format!("{api}/users"))
        .json(&json!({"name": "dana", "permissions": []}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    for (route, created, field, theirs, mine) in [
        ("users", &user, "name", json!("dana-a"), json!("dana-b")),
        ("groups", &group, "description", json!("a"), json!("b")),
        (
            "ext-auth/providers",
            &provider,
            "scopes",
            json!("openid"),
            json!("email"),
        ),
        ("ext-auth/mappings", &rule, "priority", json!(5), json!(6)),
    ] {
        let list = format!("{api}/{route}");
        let id = created["id"].as_i64().unwrap();
        let row = format!("{list}/{id}");
        let seen = listed(&admin, &list, id).await["version"].clone();
        assert_eq!(seen, created["version"], "{route}: create and list agree");
        let if_match = format!("\"{}\"", seen.as_str().unwrap());
        let put = |value: &serde_json::Value, if_match: Option<&str>| {
            let req = admin.put(&row).json(&json!({ field: value }));
            match if_match {
                Some(v) => req.header("If-Match", v),
                None => req,
            }
            .send()
        };

        let first = put(&theirs, Some(&if_match)).await.unwrap();
        assert_eq!(first.status(), StatusCode::OK, "{route}");
        let first: serde_json::Value = first.json().await.unwrap();
        assert_ne!(
            first["version"], seen,
            "{route}: the answer moves the version"
        );

        let stale = put(&mine, Some(&if_match)).await.unwrap();
        assert_eq!(stale.status(), StatusCode::CONFLICT, "{route}");
        let stale: serde_json::Value = stale.json().await.unwrap();
        assert_eq!(stale["error"], "stale_version", "{route}");
        let delete = admin.delete(&row).header("If-Match", &if_match);
        assert_eq!(
            delete.send().await.unwrap().status(),
            StatusCode::CONFLICT,
            "{route}: a stale delete"
        );
        let stored = listed(&admin, &list, id).await;
        assert_eq!(stored[field], theirs, "{route}: the first edit is kept");
        assert_eq!(stored["version"], first["version"], "{route}");

        // No If-Match: refused; `*` writes over any version.
        let none = put(&mine, None).await.unwrap();
        assert_eq!(none.status(), StatusCode::PRECONDITION_REQUIRED, "{route}");
        assert_eq!(
            none.json::<serde_json::Value>().await.unwrap()["error"],
            "version_required"
        );
        assert_eq!(
            put(&mine, Some("*")).await.unwrap().status(),
            StatusCode::OK
        );
    }

    // A key rotation is checked too; a membership change is no edit of the row.
    let id = user["id"].as_i64().unwrap();
    let rotate = admin
        .post(format!("{api}/users/{id}/rotate-keys"))
        .header("If-Match", format!("\"{}\"", "0".repeat(32)));
    assert_eq!(rotate.send().await.unwrap().status(), StatusCode::CONFLICT);
    let users = format!("{api}/users");
    let before = listed(&admin, &users, id).await;
    let gv = common::row_if_match(
        &admin,
        &server.endpoint(),
        "groups",
        group["id"].as_i64().unwrap(),
    )
    .await;
    let joined = admin
        .post(format!("{api}/groups/{}/members", group["id"]))
        .header("if-match", gv)
        .json(&json!({ "user_id": id }))
        .send()
        .await
        .unwrap();
    assert_eq!(joined.status(), StatusCode::OK);
    let after = listed(&admin, &users, id).await;
    assert_ne!(after["group_ids"], before["group_ids"]);
    assert_eq!(after["version"], before["version"]);
}

/// A provider name outside the shared name rule is a 400 on every write path, and nothing is stored.
#[tokio::test]
async fn provider_writes_refuse_a_name_outside_the_rule() {
    let (server, admin) = setup().await;
    let base = format!("{}/_/api/admin", server.endpoint());
    let long = "p".repeat(65);
    let bad = [
        "",
        "a:b/c?d#e%2F",
        "<img src=x>",
        "has space",
        "..",
        long.as_str(),
    ];
    let names = || async {
        let list: Vec<serde_json::Value> = admin
            .get(format!("{base}/ext-auth/providers"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        list.iter()
            .map(|p| p["name"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    let refused = |what: &str, status: StatusCode, body: &str| {
        assert_eq!(status, StatusCode::BAD_REQUEST, "{what}: {body}");
        assert!(
            body.contains("The authentication provider name"),
            "{what}: {body}"
        );
    };
    for name in bad {
        // API create.
        let resp = admin
            .post(format!("{base}/ext-auth/providers"))
            .json(&json!({
                "name": name, "provider_type": "oidc",
                "client_id": "c", "client_secret": "s",
                "issuer_url": "https://accounts.google.com",
            }))
            .send()
            .await
            .unwrap();
        let status = resp.status();
        refused(
            &format!("create {name:?}"),
            status,
            &resp.text().await.unwrap(),
        );
        // Section PUT and YAML validate/apply of the access section.
        let provider = json!({ "name": name, "provider_type": "oidc" });
        let resp = admin
            .put(format!("{base}/config/section/access"))
            .json(&json!({ "auth_providers": [provider] }))
            .send()
            .await
            .unwrap();
        let status = resp.status();
        refused(
            &format!("section PUT {name:?}"),
            status,
            &resp.text().await.unwrap(),
        );
        let yaml = format!(
            "access:\n  auth_providers:\n    - name: {}\n      provider_type: oidc\n",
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
            refused(&format!("{route} {name:?}"), status, &body);
            assert!(body.contains("access.auth_providers[0].name: "), "{body}");
        }
    }
    // API rename and backup restore.
    let good = create_provider(&admin, &server.endpoint(), "corp").await;
    let id = good["id"].as_i64().unwrap();
    let resp = admin
        .put(format!("{base}/ext-auth/providers/{id}"))
        .header("if-match", "*")
        .json(&json!({ "name": "a:b" }))
        .send()
        .await
        .unwrap();
    let status = resp.status();
    refused("rename", status, &resp.text().await.unwrap());
    let mut backup: serde_json::Value = admin
        .get(format!("{base}/backup?format=json"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    backup["auth_providers"][0]["name"] = json!("a:b");
    let resp = admin
        .post(format!("{base}/backup"))
        .json(&backup)
        .send()
        .await
        .unwrap();
    let status = resp.status();
    refused("restore", status, &resp.text().await.unwrap());
    assert_eq!(names().await, ["corp"]);
}
