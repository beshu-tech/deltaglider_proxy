// SPDX-License-Identifier: BUSL-1.1

//! Integration tests for admin login-as (IAM user impersonation).

use crate::common;

use common::{admin_http_client, row_if_match, TestServer};
use reqwest::StatusCode;
use serde_json::json;

/// Create an IAM user via the admin API and return (access_key_id, secret_access_key).
async fn create_user(
    admin: &reqwest::Client,
    endpoint: &str,
    name: &str,
    permissions: serde_json::Value,
) -> (String, String) {
    let resp = admin
        .post(format!("{}/_/api/admin/users", endpoint))
        .json(&json!({ "name": name, "permissions": permissions }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let body: serde_json::Value = resp.json().await.unwrap();
    (
        body["access_key_id"].as_str().unwrap().to_string(),
        body["secret_access_key"].as_str().unwrap().to_string(),
    )
}

fn admin_perms() -> serde_json::Value {
    json!([{ "actions": ["*"], "resources": ["*"] }])
}

fn readonly_perms() -> serde_json::Value {
    json!([{ "actions": ["read", "list"], "resources": ["*"] }])
}

#[tokio::test]
async fn test_login_as_admin_succeeds() {
    let server = TestServer::builder()
        .auth("BOOTSTRAP", "BOOTSTRAPSECRET")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Create an IAM admin user
    let (ak, sk) = create_user(&admin, &server.endpoint(), "test-admin", admin_perms()).await;

    // Login-as that user
    let login_client = reqwest::Client::builder()
        .cookie_store(true)
        .no_proxy()
        .build()
        .unwrap();
    let resp = login_client
        .post(format!("{}/_/api/admin/login-as", server.endpoint()))
        .json(&json!({ "access_key_id": ak, "secret_access_key": sk }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Verify admin session works — can access config
    let resp = login_client
        .get(format!("{}/_/api/admin/config", server.endpoint()))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_login_as_non_admin_rejected() {
    let server = TestServer::builder()
        .auth("BOOTSTRAP2", "BOOTSTRAPSECRET2")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Create a read-only user (not admin)
    let (ak, sk) = create_user(&admin, &server.endpoint(), "reader", readonly_perms()).await;

    // Login-as should be rejected (not admin)
    let resp = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(format!("{}/_/api/admin/login-as", server.endpoint()))
        .json(&json!({ "access_key_id": ak, "secret_access_key": sk }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn test_login_as_wrong_secret_rejected() {
    let server = TestServer::builder()
        .auth("BOOTSTRAP3", "BOOTSTRAPSECRET3")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    let (ak, _sk) = create_user(&admin, &server.endpoint(), "admin2", admin_perms()).await;

    let resp = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(format!("{}/_/api/admin/login-as", server.endpoint()))
        .json(&json!({ "access_key_id": ak, "secret_access_key": "wrong-secret" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn test_login_as_unknown_key_rejected() {
    let server = TestServer::builder()
        .auth("BOOTSTRAP4", "BOOTSTRAPSECRET4")
        .build()
        .await;

    let resp = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(format!("{}/_/api/admin/login-as", server.endpoint()))
        .json(&json!({ "access_key_id": "nonexistent", "secret_access_key": "anything" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn test_login_as_disabled_user_rejected() {
    let server = TestServer::builder()
        .auth("BOOTSTRAP5", "BOOTSTRAPSECRET5")
        .build()
        .await;
    let admin = admin_http_client(&server.endpoint()).await;

    // Create admin user
    let (ak, sk) = create_user(&admin, &server.endpoint(), "to-disable", admin_perms()).await;

    // Get user ID from list
    let resp = admin
        .get(format!("{}/_/api/admin/users", server.endpoint()))
        .send()
        .await
        .unwrap();
    let users: Vec<serde_json::Value> = resp.json().await.unwrap();
    let user_id = users
        .iter()
        .find(|u| u["access_key_id"].as_str() == Some(&ak))
        .unwrap()["id"]
        .as_i64()
        .unwrap();

    // Disable the user
    admin
        .put(format!(
            "{}/_/api/admin/users/{}",
            server.endpoint(),
            user_id
        ))
        .header("if-match", "*")
        .json(&json!({ "enabled": false }))
        .send()
        .await
        .unwrap();

    // Login-as should fail
    let resp = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(format!("{}/_/api/admin/login-as", server.endpoint()))
        .json(&json!({ "access_key_id": ak, "secret_access_key": sk }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
}

/// S23: admin audit entries carried the literal actor "admin" whoever made
/// the change. An IAM admin's mutation must be attributed to that user.
#[tokio::test]
async fn test_audit_entry_names_the_iam_admin() {
    let server = TestServer::builder()
        .auth("BOOTSTRAP3", "BOOTSTRAPSECRET3")
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let (ak, sk) = create_user(&admin, &ep, "dana", admin_perms()).await;
    let dana = reqwest::Client::builder()
        .cookie_store(true)
        .no_proxy()
        .build()
        .unwrap();
    let resp = dana
        .post(format!("{ep}/_/api/admin/login-as"))
        .json(&json!({ "access_key_id": ak, "secret_access_key": sk }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = dana
        .post(format!("{ep}/_/api/admin/groups"))
        .json(&json!({ "name": "Engineering", "permissions": [] }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let audit: serde_json::Value = admin
        .get(format!("{ep}/_/api/admin/audit?limit=50"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let entries = audit
        .as_array()
        .or_else(|| audit["entries"].as_array())
        .expect("audit list");
    let e = entries
        .iter()
        .find(|e| e["action"] == "create_group")
        .expect("create_group entry");
    assert_eq!(e["user"], "dana", "{e}");
}

/// A full backup and a full-IAM export with secrets hand out every
/// credential in plain text, and neither left an audit entry. Both must be
/// audited and attributed to the admin who took them.
#[tokio::test]
async fn test_secret_exports_are_audited() {
    let server = TestServer::builder()
        .auth("BOOTSTRAP4", "BOOTSTRAPSECRET4")
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let (ak, sk) = create_user(&admin, &ep, "dana", admin_perms()).await;
    let dana = reqwest::Client::builder()
        .cookie_store(true)
        .no_proxy()
        .build()
        .unwrap();
    let resp = dana
        .post(format!("{ep}/_/api/admin/login-as"))
        .json(&json!({ "access_key_id": ak, "secret_access_key": sk }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    for path in [
        "backup",
        "config/declarative-iam-export?include_secrets=true",
    ] {
        let resp = dana
            .get(format!("{ep}/_/api/admin/{path}"))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "{path}");
    }
    let audit: serde_json::Value = admin
        .get(format!("{ep}/_/api/admin/audit?limit=50"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let entries = audit
        .as_array()
        .or_else(|| audit["entries"].as_array())
        .expect("audit list");
    for action in ["export_backup", "export_iam_with_secrets"] {
        let e = entries
            .iter()
            .find(|e| e["action"] == action)
            .unwrap_or_else(|| panic!("no {action} entry in {audit}"));
        assert_eq!(e["user"], "dana", "{e}");
    }
}

/// IAM audit entries named deleted users, groups, members, providers and
/// mapping rules by their numeric id only, which says nothing once the row
/// is gone. Every target must carry the name (and the id).
#[tokio::test]
async fn test_iam_audit_targets_carry_names() {
    let server = TestServer::builder()
        .auth("BOOTSTRAP5", "BOOTSTRAPSECRET5")
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let users: serde_json::Value = {
        create_user(&admin, &ep, "dana", readonly_perms()).await;
        admin
            .get(format!("{ep}/_/api/admin/users"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    };
    let dana_id = users
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["name"] == "dana")
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    let group: serde_json::Value = admin
        .post(format!("{ep}/_/api/admin/groups"))
        .json(&json!({ "name": "Engineering", "permissions": [] }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let gid = group["id"].as_i64().unwrap();
    let ok = |r: reqwest::Response| assert!(r.status().is_success(), "{}", r.status());
    let version = row_if_match(&admin, &ep, "groups", gid).await;
    ok(admin
        .post(format!("{ep}/_/api/admin/groups/{gid}/members"))
        .header("if-match", &version)
        .json(&json!({ "user_id": dana_id }))
        .send()
        .await
        .unwrap());
    let version = row_if_match(&admin, &ep, "groups", gid).await;
    ok(admin
        .delete(format!("{ep}/_/api/admin/groups/{gid}/members/{dana_id}"))
        .header("if-match", &version)
        .send()
        .await
        .unwrap());
    let rule: serde_json::Value = admin
        .post(format!("{ep}/_/api/admin/ext-auth/mappings"))
        .json(
            &json!({ "match_type": "email_domain", "match_value": "example.com", "group_id": gid }),
        )
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let rid = rule["id"].as_i64().unwrap();
    let provider: serde_json::Value = admin
        .post(format!("{ep}/_/api/admin/ext-auth/providers"))
        .json(&json!({
            "name": "corp-sso",
            "provider_type": "oidc",
            "enabled": false,
            "client_id": "client",
            "client_secret": "secret",
            "issuer_url": "https://accounts.google.com",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let pid = provider["id"].as_i64().unwrap();
    for path in [
        format!("ext-auth/providers/{pid}"),
        format!("ext-auth/mappings/{rid}"),
        format!("groups/{gid}"),
        format!("users/{dana_id}"),
    ] {
        ok(admin
            .delete(format!("{ep}/_/api/admin/{path}"))
            .header("if-match", "*")
            .send()
            .await
            .unwrap());
    }
    let audit: serde_json::Value = admin
        .get(format!("{ep}/_/api/admin/audit?limit=50"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let target = |action: &str| {
        audit["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["action"] == action)
            .unwrap_or_else(|| panic!("no {action} in {audit}"))["target"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(
        target("add_member"),
        format!("user dana (id {dana_id}) to group Engineering (id {gid})")
    );
    assert_eq!(
        target("remove_member"),
        format!("user dana (id {dana_id}) from group Engineering (id {gid})")
    );
    assert_eq!(
        target("delete_mapping_rule"),
        format!("rule {rid}: email_domain example.com -> group Engineering (id {gid})")
    );
    assert_eq!(target("delete_group"), format!("Engineering (id {gid})"));
    assert_eq!(
        target("delete_auth_provider"),
        format!("corp-sso (id {pid})")
    );
    assert_eq!(target("delete_user"), format!("dana (id {dana_id})"));
}

/// A restore that carries another bootstrap password changes it only for a
/// session that logged in with the bootstrap password. An IAM admin keeps it.
#[tokio::test]
async fn an_iam_admin_restore_keeps_the_bootstrap_password() {
    let src_password = "source-instance-password-1";
    let source = TestServer::builder()
        .auth("BKSRC2", "BKSRC2SECRET")
        .bootstrap_password(src_password)
        .build()
        .await;
    let zip = common::admin_http_client_with_password(&source.endpoint(), src_password)
        .await
        .get(format!("{}/_/api/admin/backup", source.endpoint()))
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();

    let target = TestServer::builder()
        .auth("BKDST2", "BKDST2SECRET")
        .build()
        .await;
    let ep = target.endpoint();
    let boot = admin_http_client(&ep).await;
    let (ak, sk) = create_user(&boot, &ep, "iam-root", admin_perms()).await;
    let iam_admin = reqwest::Client::builder()
        .cookie_store(true)
        .no_proxy()
        .build()
        .unwrap();
    let r = iam_admin
        .post(format!("{ep}/_/api/admin/login-as"))
        .json(&json!({ "access_key_id": ak, "secret_access_key": sk }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);

    let resp = crate::common::restore_confirmed(
        &iam_admin,
        &format!("{ep}/_/api/admin/backup?mode=full"),
        zip.to_vec(),
    )
    .await;
    let status = resp.status();
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    let note = body["bootstrap_password"].as_str().unwrap_or_default();
    assert!(
        note.contains("kept") && note.contains("bootstrap password"),
        "the response must say that the password was kept and why: {body}"
    );

    let login = |pw: &'static str| {
        let ep = ep.clone();
        async move {
            reqwest::Client::new()
                .post(format!("{ep}/_/api/admin/login"))
                .json(&json!({ "password": pw }))
                .send()
                .await
                .unwrap()
                .status()
        }
    };
    assert!(login(common::TEST_BOOTSTRAP_PASSWORD).await.is_success());
    assert!(!login("source-instance-password-1").await.is_success());

    // The bootstrap session still adopts it (disaster recovery).
    let resp = boot
        .post(format!("{ep}/_/api/admin/backup?mode=full"))
        .header("content-type", "application/zip")
        .body(zip.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(login("source-instance-password-1").await.is_success());
}

/// A "config only" or "keep this admin password" restore of a backup with another
/// bootstrap password keeps the local password, also for a bootstrap session.
#[tokio::test]
async fn a_restore_that_keeps_the_admin_password_keeps_it() {
    let src_password = "source-instance-password-2";
    let source = TestServer::builder()
        .auth("BKSRC3", "BKSRC3SECRET")
        .bootstrap_password(src_password)
        .build()
        .await;
    let zip = common::admin_http_client_with_password(&source.endpoint(), src_password)
        .await
        .get(format!("{}/_/api/admin/backup", source.endpoint()))
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();

    let target = TestServer::builder()
        .auth("BKDST3", "BKDST3SECRET")
        .build()
        .await;
    let ep = target.endpoint();
    let boot = admin_http_client(&ep).await;
    for mode in ["config-only", "preserve-bootstrap"] {
        let resp = crate::common::restore_confirmed(
            &boot,
            &format!("{ep}/_/api/admin/backup?mode={mode}"),
            zip.to_vec(),
        )
        .await;
        let status = resp.status();
        let body = resp.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{mode}: {body}");
        let login = |pw: &str| {
            let (ep, pw) = (ep.clone(), pw.to_string());
            async move {
                reqwest::Client::new()
                    .post(format!("{ep}/_/api/admin/login"))
                    .json(&json!({ "password": pw }))
                    .send()
                    .await
                    .unwrap()
                    .status()
            }
        };
        assert!(
            login(common::TEST_BOOTSTRAP_PASSWORD).await.is_success(),
            "{mode}: the local password must still work"
        );
        assert!(
            !login(src_password).await.is_success(),
            "{mode}: the password of the backup must not be set"
        );
    }
}

// ── A delete job follows the live admin rule of the admin who started it ──

/// Objects under `big/`: more than one page (1,000 keys) of a delete job.
const JOB_OBJECTS: usize = 1_100;

async fn put_job_objects(server: &TestServer) {
    let http = server.http();
    let (ep, bucket) = (server.endpoint(), server.bucket().to_string());
    let puts = (0..JOB_OBJECTS).map(|i| {
        http.put(format!("{ep}/{bucket}/big/f{i:05}.txt"))
            .body(b"x".to_vec())
            .send()
    });
    for r in futures::future::join_all(puts).await {
        assert!(r.unwrap().status().is_success());
    }
}

async fn login_as(ep: &str, ak: &str, sk: &str) -> reqwest::Client {
    let client = reqwest::Client::builder()
        .cookie_store(true)
        .no_proxy()
        .build()
        .unwrap();
    let resp = client
        .post(format!("{ep}/_/api/admin/login-as"))
        .json(&json!({ "access_key_id": ak, "secret_access_key": sk }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    client
}

/// Start a delete job of `big/` as `who`; returns the job's row id.
async fn start_delete_job(who: &reqwest::Client, server: &TestServer) -> String {
    let resp = who
        .post(format!("{}/_/api/admin/jobs", server.endpoint()))
        .json(&serde_json::json!({ "kind": "delete", "params": json!({
            "bucket": server.bucket(),
            "prefixes": ["big/"],
            "expected": JOB_OBJECTS,
        }) }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 202);
    let id = resp.json::<serde_json::Value>().await.unwrap()["job_id"]
        .as_i64()
        .unwrap();
    format!("maintenance:{id}")
}

async fn job_row(admin: &reqwest::Client, ep: &str, id: &str) -> serde_json::Value {
    let all: serde_json::Value = admin
        .get(format!("{ep}/_/api/admin/jobs"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    all["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|j| j["id"] == id)
        .unwrap_or_else(|| panic!("job {id} not listed: {all}"))
        .clone()
}

/// Poll the row until `done(row)`; panics after 240 s (a page of 500 copies is slow at host load 40+).
async fn wait_for_job(
    admin: &reqwest::Client,
    ep: &str,
    id: &str,
    done: impl Fn(&serde_json::Value) -> bool,
) -> serde_json::Value {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(240);
    loop {
        let row = job_row(admin, ep, id).await;
        if done(&row) {
            return row;
        }
        assert!(std::time::Instant::now() < deadline, "job stuck: {row}");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

async fn user_id(admin: &reqwest::Client, ep: &str, ak: &str) -> i64 {
    let users: Vec<serde_json::Value> = admin
        .get(format!("{ep}/_/api/admin/users"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    users
        .iter()
        .find(|u| u["access_key_id"].as_str() == Some(ak))
        .unwrap()["id"]
        .as_i64()
        .unwrap()
}

/// An IAM admin starts a delete job of more than one page. During the pause
/// after the first page the admin is disabled (case 1) or demoted (case 2):
/// the job settles failed with the admin reason and keeps the rest of the
/// objects. Fails if the job stored the bootstrap marker for every admin.
#[tokio::test]
async fn a_delete_job_stops_when_its_admin_is_disabled_or_demoted() {
    for (case, change) in [
        ("disabled", json!({ "enabled": false })),
        (
            "demoted",
            json!({ "permissions": [{ "actions": ["read", "list"], "resources": ["*"] }] }),
        ),
    ] {
        let server = TestServer::builder()
            .auth("BOOTSTRAPJ", "BOOTSTRAPJSECRET")
            .env("DGP_TEST_MAINTENANCE_OBJECT_STALL_MS", "3000")
            .build()
            .await;
        let ep = server.endpoint();
        let admin = admin_http_client(&ep).await;
        put_job_objects(&server).await;
        let (ak, sk) = create_user(&admin, &ep, "dana", admin_perms()).await;
        let dana = login_as(&ep, &ak, &sk).await;
        let id = start_delete_job(&dana, &server).await;
        // The first page is deleted; the job now pauses before page two.
        wait_for_job(&admin, &ep, &id, |r| {
            r["progress"]["processed"].as_i64().unwrap_or(0) >= 1_000
        })
        .await;
        let resp = admin
            .put(format!(
                "{ep}/_/api/admin/users/{}",
                user_id(&admin, &ep, &ak).await
            ))
            .header("if-match", "*")
            .json(&change)
            .send()
            .await
            .unwrap();
        assert!(resp.status().is_success(), "{case}: {}", resp.status());
        let row = wait_for_job(&admin, &ep, &id, |r| r["status"] == "failed").await;
        let why = row["last_error"].as_str().unwrap_or_default();
        assert!(
            why.contains("no longer an enabled admin"),
            "{case}: the reason names the admin: {row}"
        );
        let left: serde_json::Value = admin
            .get(format!(
                "{ep}/_/api/admin/objects/list?bucket={}&prefix=big/",
                server.bucket()
            ))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            left["keys"].as_array().map(Vec::len),
            Some(JOB_OBJECTS - 1_000),
            "{case}: the rest stays"
        );
    }
}

/// R65-2: an admin is demoted after the last page was deleted, while the job
/// pauses before its trailing empty page. Every object is gone, so the job
/// is `completed`, not `failed`. Fails when the walk judges the principal for a page with no work.
#[tokio::test]
async fn a_delete_job_that_deleted_everything_is_not_failed_by_a_later_demotion() {
    let server = TestServer::builder()
        .auth("BOOTSTRAPL", "BOOTSTRAPLSECRET")
        .env("DGP_TEST_MAINTENANCE_OBJECT_STALL_MS", "3000")
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    put_job_objects(&server).await;
    let (ak, sk) = create_user(&admin, &ep, "dana", admin_perms()).await;
    let dana = login_as(&ep, &ak, &sk).await;
    let id = start_delete_job(&dana, &server).await;
    wait_for_job(&admin, &ep, &id, |r| {
        r["progress"]["processed"].as_i64().unwrap_or(0) >= JOB_OBJECTS as i64
    })
    .await;
    let resp = admin
        .put(format!(
            "{ep}/_/api/admin/users/{}",
            user_id(&admin, &ep, &ak).await
        ))
        .header("if-match", "*")
        .json(&json!({ "enabled": false }))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success(), "{}", resp.status());
    let row = wait_for_job(&admin, &ep, &id, |r| {
        matches!(r["status"].as_str(), Some("completed" | "failed"))
    })
    .await;
    assert_eq!(
        row["status"], "completed",
        "nothing was left to delete: {row}"
    );
    assert_eq!(row["progress"]["processed"], JOB_OBJECTS, "{row}");
    assert!(row["last_error"].is_null(), "no error: {row}");
}

/// Controls: the job of an admin who stays an enabled admin, and the job of
/// a bootstrap session, both run to the end across pages.
#[tokio::test]
async fn a_delete_job_of_a_live_admin_and_of_the_bootstrap_session_completes() {
    let server = TestServer::builder()
        .auth("BOOTSTRAPK", "BOOTSTRAPKSECRET")
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let (ak, sk) = create_user(&admin, &ep, "dana", admin_perms()).await;
    let dana = login_as(&ep, &ak, &sk).await;
    for (who, label) in [(&dana, "iam admin"), (&admin, "bootstrap")] {
        put_job_objects(&server).await;
        let id = start_delete_job(who, &server).await;
        let row = wait_for_job(&admin, &ep, &id, |r| {
            matches!(r["status"].as_str(), Some("completed" | "failed"))
        })
        .await;
        assert_eq!(row["status"], "completed", "{label}: {row}");
        assert_eq!(row["progress"]["processed"], JOB_OBJECTS, "{label}: {row}");
    }
}

/// A browser session of a non-admin IAM user (the file browser's session).
async fn browser_connect(ep: &str, ak: &str, sk: &str) -> reqwest::Client {
    let client = reqwest::Client::builder()
        .cookie_store(true)
        .no_proxy()
        .build()
        .unwrap();
    let resp = client
        .post(format!("{ep}/_/api/admin/session/browser-connect"))
        .json(&json!({
            "access_key_id": ak, "secret_access_key": sk, "endpoint": ep,
            "bucket": "", "region": "us-east-1",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    client
}

/// Start a copy or move job of every `big/` object into `out/` as `who`.
async fn start_transfer_job(who: &reqwest::Client, server: &TestServer, kind: &str) -> String {
    let items: Vec<_> = (0..JOB_OBJECTS)
        .map(|i| json!({ "source_key": format!("big/f{i:05}.txt"), "relative": format!("f{i:05}.txt") }))
        .collect();
    let id = common::start_job_ok(
        who,
        &server.endpoint(),
        kind,
        json!({
            "source_bucket": server.bucket(), "dest_bucket": server.bucket(),
            "dest_prefix": "out/", "items": items,
        }),
    )
    .await;
    format!("maintenance:{id}")
}

async fn count_under(admin: &reqwest::Client, server: &TestServer, prefix: &str) -> usize {
    let v: serde_json::Value = admin
        .get(format!(
            "{}/_/api/admin/objects/list?bucket={}&prefix={prefix}",
            server.endpoint(),
            server.bucket()
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    v["keys"].as_array().map_or(0, Vec::len)
}

/// A copy job of an IAM admin and a move job of a browser user, each of
/// three pages: after the first page the principal is disabled or demoted,
/// and no object of page two or three is copied: a gone or demoted admin and
/// a disabled user fail the job; a demoted user fails each later item.
/// Fails if a copy or move job judged its principal only at the start.
#[tokio::test]
async fn a_transfer_job_stops_when_its_principal_is_disabled_or_demoted() {
    let user_perms =
        json!([{ "actions": ["read", "write", "delete", "list"], "resources": ["*"] }]);
    for (kind, admin_user, case, change, reason) in [
        (
            "copy",
            true,
            "disabled",
            json!({ "enabled": false }),
            "no longer an enabled admin",
        ),
        (
            "copy",
            true,
            "demoted",
            json!({ "permissions": readonly_perms() }),
            "no longer an enabled admin",
        ),
        (
            "move",
            false,
            "disabled",
            json!({ "enabled": false }),
            "disabled, gone or changed",
        ),
        (
            "move",
            false,
            "demoted",
            json!({ "permissions": readonly_perms() }),
            "AccessDenied",
        ),
    ] {
        let label = format!("{kind} {case}");
        let server = TestServer::builder()
            .auth("BOOTSTRAPT", "BOOTSTRAPTSECRET")
            .env("DGP_TEST_MAINTENANCE_OBJECT_STALL_MS", "3000")
            .build()
            .await;
        let ep = server.endpoint();
        let admin = admin_http_client(&ep).await;
        put_job_objects(&server).await;
        let perms = if admin_user {
            admin_perms()
        } else {
            user_perms.clone()
        };
        let (ak, sk) = create_user(&admin, &ep, "dana", perms).await;
        let dana = if admin_user {
            login_as(&ep, &ak, &sk).await
        } else {
            browser_connect(&ep, &ak, &sk).await
        };
        let id = start_transfer_job(&dana, &server, kind).await;
        // The first page is done; the job now pauses before page two.
        wait_for_job(&admin, &ep, &id, |r| {
            r["progress"]["processed"].as_i64().unwrap_or(0) >= 500
        })
        .await;
        let resp = admin
            .put(format!(
                "{ep}/_/api/admin/users/{}",
                user_id(&admin, &ep, &ak).await
            ))
            .header("if-match", "*")
            .json(&change)
            .send()
            .await
            .unwrap();
        assert!(resp.status().is_success(), "{label}: {}", resp.status());
        let row = wait_for_job(&admin, &ep, &id, |r| {
            matches!(r["status"].as_str(), Some("completed" | "failed"))
        })
        .await;
        let per_item = !admin_user && case == "demoted";
        let status = if per_item { "completed" } else { "failed" };
        assert_eq!(row["status"], status, "{label}: {row}");
        if per_item {
            assert_eq!(row["failed_total"], JOB_OBJECTS - 500, "{label}: {row}");
        }
        let why = if per_item {
            let v: serde_json::Value = job_failures_of(&admin, &ep, &id).await;
            v.to_string()
        } else {
            row["last_error"].as_str().unwrap_or_default().to_string()
        };
        assert!(
            why.contains(reason),
            "{label}: the reason names the principal: {row}"
        );
        assert_eq!(
            count_under(&admin, &server, "out/").await,
            500,
            "{label}: one page copied"
        );
        let sources = if kind == "move" {
            JOB_OBJECTS - 500
        } else {
            JOB_OBJECTS
        };
        assert_eq!(
            count_under(&admin, &server, "big/").await,
            sources,
            "{label}: sources"
        );
    }
}

async fn job_failures_of(admin: &reqwest::Client, ep: &str, id: &str) -> serde_json::Value {
    admin
        .get(format!("{ep}/_/api/admin/jobs/{id}/failures"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

// ── A credential with an unusable secret never authenticates ──

/// An IAM backup (legacy JSON shape) whose `admin` user has `secret`, plus
/// one user with a real secret, so the restore leaves a credential.
fn backup_with_admin_secret(secret: &str) -> serde_json::Value {
    let perms = json!([{ "id": 0, "effect": "Allow", "actions": ["*"], "resources": ["*"] }]);
    json!({
        "version": 2,
        "users": [
            { "id": 1, "name": "admin", "access_key_id": "AKNOSECRET01",
              "secret_access_key": secret, "enabled": true, "permissions": perms, "group_ids": [] },
            { "id": 2, "name": "ci-uploader", "access_key_id": "AKCIUPLOADER1",
              "secret_access_key": "ci-uploader-secret-0001", "enabled": true,
              "permissions": perms, "group_ids": [] }
        ],
        "groups": []
    })
}

/// Every entry path refuses the key pair (`AKNOSECRET01`, `secret`).
async fn assert_pair_refused(server: &TestServer, secret: &str, label: &str) {
    let ep = server.endpoint();
    let s3 = server.s3_client_with_creds("AKNOSECRET01", secret).await;
    assert!(
        s3.list_buckets().send().await.is_err(),
        "{label}: a SigV4 request signed with the secret must be refused"
    );
    let presigned = s3
        .get_object()
        .bucket(server.bucket())
        .key("any.txt")
        .presigned(
            aws_sdk_s3::presigning::PresigningConfig::expires_in(std::time::Duration::from_secs(
                300,
            ))
            .unwrap(),
        )
        .await
        .unwrap();
    let r = reqwest::Client::new()
        .get(presigned.uri())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN, "{label}: presigned GET");
    for path in [
        "admin/login-as",
        "admin/session/browser-connect",
        "iam/identity",
    ] {
        let r = reqwest::Client::new()
            .post(format!("{ep}/_/api/{path}"))
            .json(&json!({ "access_key_id": "AKNOSECRET01", "secret_access_key": secret }))
            .send()
            .await
            .unwrap();
        assert!(
            r.status().is_client_error(),
            "{label}: {path} answered {}",
            r.status()
        );
    }
}

/// A restore of users whose secret is empty or an unresolved `${env:…}` ref
/// imports them disabled, names them, and no entry path accepts the pair.
#[tokio::test]
async fn a_restored_user_without_a_usable_secret_never_authenticates() {
    for secret in ["", "${env:ADMIN_SK}"] {
        let server = TestServer::builder()
            .auth("BOOTNS01", "BOOTNS01SECRET")
            .build()
            .await;
        let ep = server.endpoint();
        let admin = admin_http_client(&ep).await;
        let resp = admin
            .post(format!("{ep}/_/api/admin/backup?mode=iam-only"))
            .header("content-type", "application/json")
            .body(backup_with_admin_secret(secret).to_string())
            .send()
            .await
            .unwrap();
        let status = resp.status();
        let body: serde_json::Value = resp.json().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{secret:?}: {body}");
        assert_pair_refused(&server, secret, secret).await;
        assert_eq!(
            body["users_need_secret"],
            json!(["admin"]),
            "{secret:?}: the result names the user: {body}"
        );

        let users: serde_json::Value = admin
            .get(format!("{ep}/_/api/admin/users"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let row = users
            .as_array()
            .unwrap()
            .iter()
            .find(|u| u["name"] == "admin")
            .unwrap_or_else(|| panic!("{users}"))
            .clone();
        assert_eq!(row["enabled"], json!(false), "{row}");
        assert_eq!(row["needs_new_secret"], json!(true), "{row}");

        // Enabling it without a new secret is refused.
        let id = row["id"].as_i64().unwrap();
        let r = admin
            .put(format!("{ep}/_/api/admin/users/{id}"))
            .header("if-match", "*")
            .json(&json!({ "enabled": true }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::BAD_REQUEST, "{secret:?}: enable");

        // A new secret in the same edit makes it usable.
        let r = admin
            .put(format!("{ep}/_/api/admin/users/{id}"))
            .header("if-match", "*")
            .json(&json!({ "enabled": true, "secret_access_key": "admin-new-secret-0001" }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK, "{secret:?}: enable + rotate");
        let s3 = server
            .s3_client_with_creds("AKNOSECRET01", "admin-new-secret-0001")
            .await;
        assert!(s3.list_buckets().send().await.is_ok(), "{secret:?}");
    }
}

/// The admin API refuses to store an empty or blank secret.
#[tokio::test]
async fn a_user_with_a_blank_secret_is_refused() {
    let server = TestServer::builder()
        .auth("BOOTNS02", "BOOTNS02SECRET")
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    for secret in ["", "   ", "${env:X}"] {
        let r = admin
            .post(format!("{ep}/_/api/admin/users"))
            .json(&json!({
                "name": "admin", "access_key_id": "AKNOSECRET01",
                "secret_access_key": secret, "permissions": admin_perms()
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::BAD_REQUEST, "{secret:?}");
    }
    assert_pair_refused(&server, "", "after refused creates").await;
}

/// A replace restore that would leave only users that cannot sign (the
/// bootstrap pair is already an IAM user here) is refused, and nothing
/// changes: the existing users still sign.
#[tokio::test]
async fn a_restore_that_leaves_no_user_that_can_sign_is_refused() {
    let server = TestServer::builder()
        .auth("BOOTLK01", "BOOTLK01SECRET")
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let (ak, sk) = create_user(&admin, &ep, "dana", admin_perms()).await;
    let perms = json!([{ "id": 0, "effect": "Allow", "actions": ["*"], "resources": ["*"] }]);
    let backup = json!({
        "version": 2,
        "users": [
            { "id": 1, "name": "admin", "access_key_id": "AKNOSECRET01",
              "secret_access_key": "", "enabled": true, "permissions": perms, "group_ids": [] },
            { "id": 2, "name": "backup-bot", "access_key_id": "AKOFF0001",
              "secret_access_key": "backup-bot-secret-0001", "enabled": false,
              "permissions": perms, "group_ids": [] }
        ],
        "groups": []
    });
    let r = admin
        .post(format!("{ep}/_/api/admin/backup?mode=iam-only"))
        .header("content-type", "application/json")
        .body(backup.to_string())
        .send()
        .await
        .unwrap();
    let status = r.status();
    let body = r.text().await.unwrap();
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    for (key, secret) in [(ak.as_str(), sk.as_str()), ("BOOTLK01", "BOOTLK01SECRET")] {
        let s3 = server.s3_client_with_creds(key, secret).await;
        assert!(
            s3.list_buckets().send().await.is_ok(),
            "{key} must still sign"
        );
    }
}

/// On an instance with only the bootstrap pair, a restore whose users are
/// all disabled (one holds the name the pair takes as a user) keeps the
/// pair working: the restore stores it as an admin user under a free name.
#[tokio::test]
async fn the_bootstrap_pair_still_signs_after_a_restore_of_disabled_users() {
    let server = TestServer::builder()
        .auth("BOOTLK02", "BOOTLK02SECRET")
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let perms = json!([{ "id": 0, "effect": "Allow", "actions": ["*"], "resources": ["*"] }]);
    let backup = json!({
        "version": 2,
        "users": [
            { "id": 1, "name": "legacy-admin", "access_key_id": "AKOLDADMIN01",
              "secret_access_key": "old-admin-secret-0001", "enabled": false,
              "permissions": perms, "group_ids": [] }
        ],
        "groups": []
    });
    let r = admin
        .post(format!("{ep}/_/api/admin/backup?mode=iam-only"))
        .header("content-type", "application/json")
        .body(backup.to_string())
        .send()
        .await
        .unwrap();
    let status = r.status();
    let body = r.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    let s3 = server
        .s3_client_with_creds("BOOTLK02", "BOOTLK02SECRET")
        .await;
    assert!(
        s3.list_buckets().send().await.is_ok(),
        "the bootstrap pair must still sign"
    );
}

// ── The Jobs page names the administrator who started a job ──

/// A delete that an IAM administrator starts shows that administrator on the Jobs list and on the job
/// detail, not "admin" (UX r7 #2): one place decides the name for both answers.
#[tokio::test]
async fn a_job_started_by_an_iam_admin_names_that_admin_on_the_jobs_list_and_detail() {
    let server = TestServer::builder()
        .auth("BOOTJOBNAME", "BOOTJOBNAMESECRET")
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let (ak, sk) = create_user(&admin, &ep, "ux-admin", admin_perms()).await;
    let session = reqwest::Client::builder()
        .cookie_store(true)
        .no_proxy()
        .build()
        .unwrap();
    let resp = session
        .post(format!("{ep}/_/api/admin/login-as"))
        .json(&json!({ "access_key_id": ak, "secret_access_key": sk }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bucket = server.bucket().to_string();
    let put = server
        .http()
        .put(format!("{ep}/{bucket}/gone/a.txt"))
        .body(b"x".to_vec())
        .send()
        .await;
    assert!(put.is_ok());
    let resp = session
        .post(format!("{ep}/_/api/admin/jobs"))
        .json(&json!({ "kind": "delete", "params": {
            "bucket": bucket, "prefixes": [], "keys": ["gone/a.txt"], "expected": 1
        } }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 202);
    let id = resp.json::<serde_json::Value>().await.unwrap()["id"]
        .as_str()
        .expect("the start answer names the job")
        .to_string();
    let runs: serde_json::Value = session
        .get(format!("{ep}/_/api/admin/jobs/runs?kind=delete"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let listed = runs["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == id.as_str())
        .unwrap_or_else(|| panic!("{id} in {runs}"));
    assert_eq!(listed["started_by"], "ux-admin", "{listed}");
    let detail: serde_json::Value = session
        .get(format!("{ep}/_/api/admin/jobs/{id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detail["started_by"], "ux-admin", "{detail}");
}

/// An admin session whose user is demoted or disabled answers 403 `not_admin`
/// on admin routes, not `admin_session_required` (a browser-only session); an
/// admin whose rule allows other addresses only gets its own kind. `whoami`
/// reports `is_admin` and `enabled` as they are now.
#[tokio::test]
async fn a_demoted_or_disabled_admin_gets_not_admin_and_whoami_tells_why() {
    let not_admin = ("not_admin", "Your account is no longer an administrator.");
    let elsewhere = (
        "admin_address_not_allowed",
        "Your account can use the admin pages only from other network addresses.",
    );
    for (case, change, enabled, (code, message)) in [
        (
            "demoted",
            json!({ "permissions": [{ "actions": ["read", "list"], "resources": ["*"] }] }),
            true,
            not_admin,
        ),
        ("disabled", json!({ "enabled": false }), false, not_admin),
        (
            "other address",
            json!({ "permissions": [{
                "actions": ["*"], "resources": ["*"],
                "conditions": { "IpAddress": { "aws:SourceIp": "10.0.0.0/8" } }
            }] }),
            true,
            elsewhere,
        ),
    ] {
        let server = TestServer::builder()
            .auth("BOOTSTRAPN", "BOOTSTRAPNSECRET")
            .build()
            .await;
        let ep = server.endpoint();
        let admin = admin_http_client(&ep).await;
        let (ak, sk) = create_user(&admin, &ep, "dana", admin_perms()).await;
        let dana = login_as(&ep, &ak, &sk).await;
        let who: serde_json::Value = dana
            .get(format!("{ep}/_/api/whoami"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(who["user"]["enabled"], true, "{case}: {who}");
        let resp = admin
            .put(format!(
                "{ep}/_/api/admin/users/{}",
                user_id(&admin, &ep, &ak).await
            ))
            .header("if-match", "*")
            .json(&change)
            .send()
            .await
            .unwrap();
        assert!(resp.status().is_success(), "{case}: {}", resp.status());

        let resp = dana
            .get(format!("{ep}/_/api/admin/config"))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{case}");
        let body: serde_json::Value = resp.json().await.unwrap();
        assert_eq!(body["error"], code, "{case}: {body}");
        assert_eq!(body["message"], message, "{case}");

        let who: serde_json::Value = dana
            .get(format!("{ep}/_/api/whoami"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(who["user"]["is_admin"], false, "{case}: {who}");
        assert_eq!(who["user"]["enabled"], enabled, "{case}: {who}");
    }
}

/// A secret that an admin chooses has at least 16 characters: create,
/// rotate and an edit that sets keys refuse a shorter one with a sentence
/// that names the rule; a generated secret and a 16-character one pass.
#[tokio::test]
async fn a_chosen_secret_has_at_least_16_characters() {
    let server = TestServer::builder()
        .auth("BOOTNS03", "BOOTNS03SECRET")
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let rule = "The secret access key must have at least 16 characters.";
    let short = "fifteen-chars-x";
    assert_eq!(short.len(), 15);
    let r = admin
        .post(format!("{ep}/_/api/admin/users"))
        .json(&json!({
            "name": "dana", "access_key_id": "AKSHORTSECRET001",
            "secret_access_key": short, "permissions": readonly_perms()
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["message"], rule, "{body}");

    let r = admin
        .post(format!("{ep}/_/api/admin/users"))
        .json(&json!({
            "name": "dana", "access_key_id": "AKSHORTSECRET001",
            "secret_access_key": "sixteen-chars-xx", "permissions": readonly_perms()
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::CREATED);
    let id = r.json::<serde_json::Value>().await.unwrap()["id"]
        .as_i64()
        .unwrap();

    let rotate = admin
        .post(format!("{ep}/_/api/admin/users/{id}/rotate-keys"))
        .header("if-match", "*")
        .json(&json!({ "secret_access_key": short }))
        .send()
        .await
        .unwrap();
    assert_eq!(rotate.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        rotate.json::<serde_json::Value>().await.unwrap()["message"],
        rule
    );
    let edit = admin
        .put(format!("{ep}/_/api/admin/users/{id}"))
        .header("if-match", "*")
        .json(&json!({ "secret_access_key": short }))
        .send()
        .await
        .unwrap();
    assert_eq!(edit.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        edit.json::<serde_json::Value>().await.unwrap()["message"],
        rule
    );
    let generated = admin
        .post(format!("{ep}/_/api/admin/users/{id}/rotate-keys"))
        .header("if-match", "*")
        .send()
        .await
        .unwrap();
    assert_eq!(generated.status(), StatusCode::OK);
}
