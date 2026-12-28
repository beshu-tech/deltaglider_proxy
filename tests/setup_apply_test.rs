// SPDX-License-Identifier: BUSL-1.1

//! The setup wizard's apply (`POST /config/setup`) changes only the
//! settings it asks for; every other section and key stays as it was.

use crate::common::{admin_http_client, TestServer};
use reqwest::StatusCode;
use serde_json::{json, Value};

const SECTIONS: [&str; 4] = ["admission", "access", "storage", "advanced"];

async fn sections(admin: &reqwest::Client, ep: &str) -> Value {
    let mut out = serde_json::Map::new();
    for name in SECTIONS {
        let v: Value = admin
            .get(format!("{ep}/_/api/admin/config/section/{name}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        out.insert(name.to_string(), v);
    }
    Value::Object(out)
}

async fn setup(admin: &reqwest::Client, ep: &str, path: &str, body: Value) -> (StatusCode, Value) {
    let resp = crate::common::open_access_confirmed(|| {
        admin
            .post(format!("{ep}/_/api/admin/config/{path}"))
            .json(&body)
    })
    .await;
    let status = resp.status();
    (status, resp.json().await.unwrap_or(Value::Null))
}

fn configured() -> crate::common::TestServerBuilder {
    TestServer::builder()
        .auth("SETUPKEY0001", "setup-secret-0001")
        .max_delta_ratio(0.42)
        .bucket_policy("keepme", "compression: false")
        .extra_yaml_section("advanced", "cache_size_mb: 300\nlog_level: debug")
}

/// A re-run on a configured proxy keeps every setting it does not ask for,
/// the listen address and the admin password included, also after a restart.
#[tokio::test]
async fn a_setup_apply_keeps_every_setting_it_does_not_edit() {
    let mut server = configured().build().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let before = sections(&admin, &ep).await;
    let data = server.data_dir().unwrap().to_string_lossy().to_string();

    let body = json!({
        "access_key_id": "WIZKEY0002",
        "secret_access_key": "wizard-secret-0002",
        "backend": { "type": "filesystem", "path": data },
        "public_bucket": "pub.bkt.example",
    });
    let (status, dry) = setup(&admin, &ep, "setup/validate", body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{dry}");
    assert_eq!(dry["applied"], false);
    assert_eq!(
        sections(&admin, &ep).await,
        before,
        "a validate changes nothing"
    );

    let (status, applied) = setup(&admin, &ep, "setup", body).await;
    assert_eq!(status, StatusCode::OK, "{applied}");
    assert_eq!(applied["applied"], true, "{applied}");
    assert_eq!(applied["requires_restart"], false, "{applied}");
    let want = json!([
        { "setting": "access_key_id" },
        { "setting": "secret_access_key" },
        { "setting": "public_bucket", "bucket": "pub.bkt.example" }
    ]);
    assert_eq!(applied["bootstrap_keys_sign"], true, "{applied}");
    assert_eq!(applied["changes"], want);
    assert_eq!(
        dry["changes"], want,
        "the validate names what the apply changes"
    );

    let after = sections(&admin, &ep).await;
    for name in ["admission", "advanced"] {
        assert_eq!(after[name], before[name], "section {name} changed");
    }
    let mut storage = after["storage"].clone();
    storage["buckets"]
        .as_object_mut()
        .unwrap()
        .remove("pub.bkt.example");
    assert_eq!(storage, before["storage"]);
    let mut access = after["access"].as_object().unwrap().clone();
    for key in ["access_key_id", "secret_access_key"] {
        match before["access"].get(key) {
            Some(v) => access.insert(key.to_string(), v.clone()),
            None => access.remove(key),
        };
    }
    assert_eq!(Value::Object(access), before["access"]);
    assert_eq!(after["access"]["access_key_id"], "WIZKEY0002");

    // The restart reads the file: the same listen address and the same admin password.
    server.respawn_with_env(&[]).await;
    let admin = admin_http_client(&ep).await;
    let restarted = sections(&admin, &ep).await;
    assert_eq!(restarted["advanced"], before["advanced"]);
    assert_eq!(restarted["admission"], before["admission"]);
}

/// A wizard apply on a file the proxy wrote changes only the lines of the answers.
#[tokio::test]
async fn a_setup_apply_rewrites_only_the_lines_it_changes() {
    let server = configured().build().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let (status, r) = setup(
        &admin,
        &ep,
        "setup",
        json!({ "access_key_id": "WIZKEY0003" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{r}");
    let first = std::fs::read_to_string(server.config_path()).unwrap();
    let (status, r) = setup(
        &admin,
        &ep,
        "setup",
        json!({ "access_key_id": "WIZKEY0004" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{r}");
    assert_eq!(r["changes"], json!([{ "setting": "access_key_id" }]));
    let second = std::fs::read_to_string(server.config_path()).unwrap();
    let a: Vec<&str> = first.lines().collect();
    let b: Vec<&str> = second.lines().collect();
    assert_eq!(a.len(), b.len(), "{first}\n---\n{second}");
    let changed: Vec<(&&str, &&str)> = a.iter().zip(&b).filter(|(x, y)| x != y).collect();
    assert_eq!(changed.len(), 1, "{changed:?}");
    assert!(changed[0].1.contains("WIZKEY0004"), "{changed:?}");
}

/// A setup body names the wizard's answers only: another setting is refused
/// and nothing changes, the admin password included.
#[tokio::test]
async fn a_setup_body_with_another_setting_changes_nothing() {
    let server = configured().build().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let before = sections(&admin, &ep).await;
    for body in [
        json!({ "bootstrap_password_hash": "$2b$12$abcdefghijklmnopqrstuuJ1V1y1e3Yb1d0R6kq5o1J7m0gk3w6Xy" }),
        json!({ "advanced": { "listen_addr": "0.0.0.0:9000" } }),
        json!({ "access_key_id": "WIZKEY0005", "iam_mode": "declarative" }),
    ] {
        let (status, r) = setup(&admin, &ep, "setup", body.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {r}");
    }
    assert_eq!(sections(&admin, &ep).await, before);
    admin_http_client(&ep).await;
}

/// While IAM users exist, S3 clients sign with IAM keys: the setup says the bootstrap pair does not sign.
#[tokio::test]
async fn a_setup_with_iam_users_says_the_bootstrap_keys_do_not_sign() {
    let server = configured().build().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let body = json!({ "access_key_id": "WIZKEY0006" });
    let (status, r) = setup(&admin, &ep, "setup/validate", body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{r}");
    assert_eq!(r["bootstrap_keys_sign"], true, "{r}");
    let before = crate::common::get_iam_version(&admin, &ep).await;
    let resp = admin
        .post(format!("{ep}/_/api/admin/users"))
        .json(&json!({ "name": "dana", "permissions": [{ "actions": ["read"], "resources": ["*"] }] }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    crate::common::wait_for_iam_rebuild(&admin, &ep, before).await;
    let (status, r) = setup(&admin, &ep, "setup/validate", body).await;
    assert_eq!(status, StatusCode::OK, "{r}");
    assert_eq!(r["bootstrap_keys_sign"], false, "{r}");
}
