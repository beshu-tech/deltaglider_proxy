// SPDX-License-Identifier: BUSL-1.1

//! `GET /_/api/admin/storage/status`: two views behind one admin check.

use crate::common;

use common::{admin_http_client, TestServer};
use reqwest::StatusCode;
use serde_json::{json, Value};

const URL: &str = "/_/api/admin/storage/status";

/// A lift session of a read-only IAM user.
async fn lift_client(ep: &str, admin: &reqwest::Client) -> reqwest::Client {
    let resp = admin
        .post(format!("{ep}/_/api/admin/users"))
        .json(&json!({
            "name": "status-reader",
            "permissions": [{ "actions": ["read", "list"], "resources": ["*"] }],
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let user: Value = resp.json().await.unwrap();
    let lift = reqwest::Client::builder()
        .cookie_store(true)
        .no_proxy()
        .build()
        .unwrap();
    let resp = lift
        .post(format!("{ep}/_/api/admin/session/browser-connect"))
        .json(&json!({
            "access_key_id": user["access_key_id"],
            "secret_access_key": user["secret_access_key"],
            "endpoint": ep,
            "bucket": "",
            "region": "us-east-1",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    lift
}

async fn body(client: &reqwest::Client, ep: &str) -> (String, Value) {
    let resp = client.get(format!("{ep}{URL}")).send().await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let text = resp.text().await.unwrap();
    let v = serde_json::from_str(&text).unwrap();
    (text, v)
}

/// Poll until the first disk tick has run (`state != "checking"`).
async fn settled(client: &reqwest::Client, ep: &str) -> (String, Value) {
    for _ in 0..100 {
        let (text, v) = body(client, ep).await;
        if v["state"] != "checking" {
            return (text, v);
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("the disk monitor never ticked");
}

const BROWSER_KEYS: [&str; 2] = ["largest_file", "uploads_paused"];

fn sorted_keys(v: &Value) -> Vec<String> {
    let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
    k.sort();
    k
}

#[tokio::test]
async fn no_session_gets_401_and_a_healthy_disk_shows_two_views() {
    let server = TestServer::builder()
        .auth("SST1", "SST1SECRET")
        .build()
        .await;
    let ep = server.endpoint();
    let anon = reqwest::Client::builder().no_proxy().build().unwrap();
    let resp = anon.get(format!("{ep}{URL}")).send().await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    let admin = admin_http_client(&ep).await;
    let (_, full) = settled(&admin, &ep).await;
    assert_eq!(full["state"], "healthy", "{full}");
    assert!(full["largest_file"].as_u64().unwrap() > 0, "{full}");

    let lift = lift_client(&ep, &admin).await;
    let (text, view) = body(&lift, &ep).await;
    assert_eq!(sorted_keys(&view), BROWSER_KEYS, "{text}");
    assert_eq!(view["uploads_paused"], false);
    assert_eq!(view["largest_file"], full["largest_file"]);
}

/// 25% free is level low (the byte floors lift the percent thresholds), 8% high, 3% critical (default thresholds 15/10/5).
#[tokio::test]
async fn an_admin_sees_the_path_and_a_browser_session_does_not() {
    for (percent, state, paused) in [
        ("25", "filling_up", false),
        ("8", "large_paused", true),
        // A full backend disk alone never pauses the browser view.
        ("3", "backend_paused", false),
    ] {
        let spool = tempfile::TempDir::new().unwrap();
        let spool_path = spool.path().display().to_string();
        let server = TestServer::builder()
            .auth("SST2", "SST2SECRET")
            .env("DGP_SPOOL_DIR", &spool_path)
            .env("DGP_SPOOL_THRESHOLD_BYTES", "1024")
            .env("DGP_TEST_DISK_MONITOR_FREE_PERCENT", percent)
            .build()
            .await;
        let ep = server.endpoint();
        let admin = admin_http_client(&ep).await;
        let (text, full) = settled(&admin, &ep).await;
        assert_eq!(full["state"], state, "{percent}%: {text}");
        match state {
            "filling_up" => assert_eq!(full["disk"]["path"], spool_path.as_str(), "{text}"),
            "large_paused" => {
                assert!(full.get("paused_above").is_none(), "{text}");
                assert_eq!(full["disk"]["path"], spool_path.as_str(), "{text}");
            }
            _ => {
                let b = &full["backends"][0];
                assert!(b["name"].is_string() && b["path"].is_string(), "{text}");
                assert!(b["free_bytes"].is_u64(), "{text}");
                assert_eq!(full["large_uploads_paused"], true, "{text}");
            }
        }

        let lift = lift_client(&ep, &admin).await;
        let (text, view) = body(&lift, &ep).await;
        assert_eq!(sorted_keys(&view), BROWSER_KEYS, "{text}");
        // backend_paused here also has the spool refusing (same disk), so the view is paused.
        let want = paused || state == "backend_paused";
        assert_eq!(view["uploads_paused"], want, "{text}");
        assert!(!text.contains(&spool_path) && !text.contains('/'), "{text}");
    }
}

async fn create_admin_user(
    ep: &str,
    admin: &reqwest::Client,
    name: &str,
) -> (Value, reqwest::Client) {
    let resp = admin
        .post(format!("{ep}/_/api/admin/users"))
        .json(&json!({
            "name": name,
            "permissions": [{ "actions": ["*"], "resources": ["*"] }],
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let user: Value = resp.json().await.unwrap();
    let c = reqwest::Client::builder()
        .cookie_store(true)
        .no_proxy()
        .build()
        .unwrap();
    let resp = c
        .post(format!("{ep}/_/api/admin/login-as"))
        .json(&json!({
            "access_key_id": user["access_key_id"],
            "secret_access_key": user["secret_access_key"],
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    (user, c)
}

/// An admin who is demoted or disabled after login drops to the browser view.
#[tokio::test]
async fn an_admin_demoted_or_disabled_after_login_gets_the_browser_view() {
    let server = TestServer::builder()
        .auth("SST3", "SST3SECRET")
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    for (name, change) in [
        (
            "demoted",
            json!({ "permissions": [{ "actions": ["read", "list"], "resources": ["*"] }] }),
        ),
        ("disabled", json!({ "enabled": false })),
    ] {
        let (user, c) = create_admin_user(&ep, &admin, name).await;
        let (_, full) = settled(&c, &ep).await;
        assert_eq!(full["state"], "healthy", "{name}: {full}");
        let resp = admin
            .put(format!("{ep}/_/api/admin/users/{}", user["id"]))
            .header("if-match", "*")
            .json(&change)
            .send()
            .await
            .unwrap();
        assert!(resp.status().is_success(), "{name}: {}", resp.status());
        let resp = c.get(format!("{ep}{URL}")).send().await.unwrap();
        // A disabled user may lose the session; any answer must be the browser view or a refusal.
        if resp.status() == StatusCode::OK {
            let v: Value = resp.json().await.unwrap();
            assert_eq!(sorted_keys(&v), BROWSER_KEYS, "{name}: {v}");
        } else {
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{name}");
        }
    }
}

/// An open-mode browser session never gets the admin view.
#[tokio::test]
async fn an_open_mode_browser_session_gets_the_browser_view() {
    let server = TestServer::builder().open_access().build().await;
    let ep = server.endpoint();
    let c = reqwest::Client::builder()
        .cookie_store(true)
        .no_proxy()
        .build()
        .unwrap();
    let r = c
        .post(format!("{ep}/_/api/admin/session/open-browser-connect"))
        .json(&json!({ "endpoint": ep, "bucket": "" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let (text, v) = settled(&c, &ep).await;
    assert_eq!(sorted_keys(&v), BROWSER_KEYS, "{text}");
    assert!(!text.contains('/'), "{text}");
}

const CLEAN_UPLOADS: &str = "/_/api/admin/storage/cleanup/uploads";
const CLEAN_CACHE: &str = "/_/api/admin/storage/cleanup/cache";

/// Both cleanup routes are admin-only: no session is 401, a browser session 403.
#[tokio::test]
async fn the_cleanup_routes_are_admin_only() {
    let server = TestServer::builder()
        .auth("SST4", "SST4SECRET")
        .build()
        .await;
    let ep = server.endpoint();
    let anon = reqwest::Client::builder().no_proxy().build().unwrap();
    let admin = admin_http_client(&ep).await;
    let lift = lift_client(&ep, &admin).await;
    for route in [CLEAN_UPLOADS, CLEAN_CACHE] {
        let r = anon.post(format!("{ep}{route}")).send().await.unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED, "{route}");
        let r = lift.post(format!("{ep}{route}")).send().await.unwrap();
        assert_eq!(r.status(), StatusCode::FORBIDDEN, "{route}");
        let r = admin.post(format!("{ep}{route}")).send().await.unwrap();
        assert_eq!(r.status(), StatusCode::OK, "{route}");
    }
}

async fn mpu_with_part(
    s3: &aws_sdk_s3::Client,
    bucket: &str,
    key: &str,
) -> (String, aws_sdk_s3::operation::upload_part::UploadPartOutput) {
    let up = s3
        .create_multipart_upload()
        .bucket(bucket)
        .key(key)
        .send()
        .await
        .unwrap();
    let id = up.upload_id().unwrap().to_string();
    let part = s3
        .upload_part()
        .bucket(bucket)
        .key(key)
        .upload_id(&id)
        .part_number(1)
        .body(vec![5u8; 1000].into())
        .send()
        .await
        .unwrap();
    (id, part)
}

/// An upload that idled less than an hour stays; the admin view counts what
/// the button would remove and the POST removes exactly that, with an audit row.
#[tokio::test]
async fn remove_unfinished_uploads_takes_only_the_idle_ones_and_audits() {
    // One server with the production hour: nothing is idle.
    let server = TestServer::builder()
        .auth("SST5", "SST5SECRET")
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let s3 = server.s3_client().await;
    let (id, part) = mpu_with_part(&s3, server.bucket(), "fresh.bin").await;
    let (_, full) = settled(&admin, &ep).await;
    assert_eq!(full["cleanup"]["unfinished_uploads"]["count"], 0, "{full}");
    let r: Value = admin
        .post(format!("{ep}{CLEAN_UPLOADS}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r["removed"], 0, "{r}");
    s3.upload_part()
        .bucket(server.bucket())
        .key("fresh.bin")
        .upload_id(&id)
        .part_number(2)
        .body(vec![5u8; 10].into())
        .send()
        .await
        .expect("a fresh upload takes parts after the click");
    drop(part);

    // One server where one second counts as idle.
    let server = TestServer::builder()
        .auth("SST6", "SST6SECRET")
        .env("DGP_TEST_UNFINISHED_IDLE_SECS", "1")
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let s3 = server.s3_client().await;
    let (id, _) = mpu_with_part(&s3, server.bucket(), "old.bin").await;
    let mut shown = Value::Null;
    for _ in 0..50 {
        let (_, full) = settled(&admin, &ep).await;
        shown = full["cleanup"]["unfinished_uploads"].clone();
        if shown["count"] == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(shown["count"], 1, "{shown}");
    assert_eq!(shown["bytes"], 1024 * 1024, "one MiB of spool: {shown}");
    let done: Value = admin
        .post(format!("{ep}{CLEAN_UPLOADS}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(done["removed"], 1, "{done}");
    assert_eq!(done["freed_bytes"], shown["bytes"], "{done}");
    let err = s3
        .upload_part()
        .bucket(server.bucket())
        .key("old.bin")
        .upload_id(&id)
        .part_number(2)
        .body(vec![5u8; 10].into())
        .send()
        .await
        .expect_err("the removed upload is gone");
    assert!(format!("{err:?}").contains("NoSuchUpload"), "{err:?}");
    let (_, full) = settled(&admin, &ep).await;
    assert_eq!(full["cleanup"]["unfinished_uploads"]["count"], 0, "{full}");
    let audit: Value = admin
        .get(format!("{ep}/_/api/admin/audit?limit=100"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let rows = audit["entries"].as_array().or(audit.as_array()).unwrap();
    assert!(
        rows.iter()
            .any(|e| e["action"] == "storage_remove_unfinished_uploads"),
        "{audit}"
    );
}

/// Clearing the cache with nothing cached frees nothing and still audits.
#[tokio::test]
async fn clear_cached_files_with_an_empty_cache_frees_nothing() {
    let server = TestServer::builder()
        .auth("SST7", "SST7SECRET")
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let (_, full) = settled(&admin, &ep).await;
    assert_eq!(full["cleanup"]["cached_bytes"], 0, "{full}");
    let r: Value = admin
        .post(format!("{ep}{CLEAN_CACHE}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r["freed_bytes"], 0, "{r}");
    let audit: Value = admin
        .get(format!("{ep}/_/api/admin/audit?limit=100"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let rows = audit["entries"].as_array().or(audit.as_array()).unwrap();
    assert!(
        rows.iter()
            .any(|e| e["action"] == "storage_clear_cached_files"),
        "{audit}"
    );
}

/// R33-5: a spool directory that cannot take a file is its own state, for the admin and the browser view.
#[cfg(unix)]
#[tokio::test]
async fn an_unwritable_spool_directory_is_its_own_state() {
    use std::os::unix::fs::PermissionsExt;
    if common::running_as_root() {
        common::root_skip("an_unwritable_spool_directory_is_its_own_state");
        return;
    }
    let spool = tempfile::TempDir::new().unwrap();
    let spool_path = spool.path().display().to_string();
    let server = TestServer::builder()
        .auth("SST5", "SST5SECRET")
        .env("DGP_SPOOL_DIR", &spool_path)
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let (_, full) = settled(&admin, &ep).await;
    assert_eq!(full["state"], "healthy", "{full}");
    std::fs::set_permissions(spool.path(), std::fs::Permissions::from_mode(0o000)).unwrap();
    // The probe answers for a few seconds from its last verdict.
    let mut seen = Value::Null;
    for _ in 0..60 {
        let (_, v) = body(&admin, &ep).await;
        seen = v;
        if seen["state"] == "spool_unusable" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    std::fs::set_permissions(spool.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(seen["state"], "spool_unusable", "{seen}");
    assert_eq!(seen["path"], spool_path, "{seen}");
}
