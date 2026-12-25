// SPDX-License-Identifier: BUSL-1.1

//! A config change that may move where a bucket's stored objects are served
//! names each such change in its refusal, and applies only when the request
//! confirms every row (`X-DGP-Confirm-Storage-Change`).

use crate::common::{self, admin_http_client, put_object, TestServer};
use reqwest::StatusCode;
use serde_json::{json, Value};

const HEADER: &str = "x-dgp-confirm-storage-change";
const KEY_ID: &str = "MOVEKEY0001";
const SECRET: &str = "move-secret-0001";

async fn send(req: reqwest::RequestBuilder) -> (StatusCode, Value) {
    let resp = req.send().await.unwrap();
    let status = resp.status();
    (status, resp.json().await.unwrap_or(Value::Null))
}

fn tokens(body: &Value) -> Vec<String> {
    body["storage_changes"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|r| r["token"].as_str().unwrap().to_string())
                .collect()
        })
        .unwrap_or_default()
}

/// Backends `a` (default) and `b` on two directories of `data`; `bucket` = the `buckets:` lines.
fn two_backends(data: &std::path::Path, bucket: &str) -> String {
    format!(
        "access:\n  access_key_id: {KEY_ID}\n  secret_access_key: {SECRET}\n\
         storage:\n  default_backend: a\n  backends:\n\
         \x20   - name: a\n      type: filesystem\n      path: {}\n\
         \x20   - name: b\n      type: filesystem\n      path: {}\n{bucket}\
         advanced:\n  listen_addr: {}\n  bootstrap_password_hash: \"{}\"\n",
        data.join("a").display(),
        data.join("b").display(),
        common::LISTEN_ADDR_PLACEHOLDER,
        common::TEST_BOOTSTRAP_PASSWORD_HASH
    )
}

async fn two_backend_server(route: Option<&str>) -> (TestServer, std::path::PathBuf) {
    let bucket = route.map_or(String::new(), |b| {
        format!("  buckets:\n    releases:\n      backend: {b}\n")
    });
    server_with_buckets(&bucket).await
}

async fn server_with_buckets(bucket: &str) -> (TestServer, std::path::PathBuf) {
    let data = common::data_dir();
    let root = data.path().to_path_buf();
    for d in ["a", "b"] {
        std::fs::create_dir_all(root.join(d)).unwrap();
        common::mark_root(&root.join(d));
    }
    let doc = two_backends(&root, bucket);
    let server =
        TestServer::from_config_document(&doc, data, (KEY_ID, SECRET), "releases", vec![]).await;
    (server, root)
}

/// S23-2: the setup wizard moves the default backend to another directory.
/// The dry run names `backend:default`; with the token the apply passes, and
/// no warning calls the old objects readable.
#[tokio::test]
async fn a_setup_that_moves_the_default_backend_names_it() {
    let server = TestServer::builder().auth(KEY_ID, SECRET).build().await;
    let ep = server.endpoint();
    put_object(
        &server.http(),
        &ep,
        server.bucket(),
        "app.zip",
        b"v1".to_vec(),
        "application/zip",
    )
    .await;
    let admin = admin_http_client(&ep).await;
    let moved = server.data_dir().unwrap().join("moved");
    std::fs::create_dir_all(&moved).unwrap();
    common::mark_root(&moved);
    let body = json!({ "backend": { "type": "filesystem", "path": moved } });
    let url = |p: &str| format!("{ep}/_/api/admin/config/{p}");

    let (status, dry) = send(admin.post(url("setup/validate")).json(&body)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{dry}");
    assert_eq!(tokens(&dry), ["backend:default"], "{dry}");
    assert!(dry["storage_confirm_all"]
        .as_str()
        .unwrap()
        .starts_with("all@"));

    // The digest of the dry run is the one the apply accepts.
    let all = dry["storage_confirm_all"].as_str().unwrap().to_string();
    let (status, applied) = send(admin.post(url("setup")).header(HEADER, &all).json(&body)).await;
    assert_eq!(status, StatusCode::OK, "{applied}");
    let text = applied["warnings"].to_string();
    assert!(text.contains("backend 'default'"), "{applied}");
    assert!(!text.contains("stay readable"), "{applied}");
}

/// A re-route through the document apply needs its confirmation; the way back
/// is a change of its own; the section PUT refuses alike.
#[tokio::test]
async fn a_re_route_needs_its_confirmation_both_ways() {
    let (server, _root) = two_backend_server(Some("a")).await;
    let ep = server.endpoint();
    put_object(
        &server.http(),
        &ep,
        "releases",
        "app.zip",
        b"v1-bytes".to_vec(),
        "application/zip",
    )
    .await;
    let admin = admin_http_client(&ep).await;
    let url = |p: &str| format!("{ep}/_/api/admin/config/{p}");
    let export = |admin: &reqwest::Client| {
        let u = url("export");
        let a = admin.clone();
        async move { a.get(u).send().await.unwrap().text().await.unwrap() }
    };
    let original = export(&admin).await;
    let mut doc: serde_yaml::Value = serde_yaml::from_str(&original).unwrap();
    doc["storage"]["buckets"]["releases"]["backend"] = "b".into();
    let moved_doc = serde_yaml::to_string(&doc).unwrap();

    let (status, refused) =
        send(admin.post(url("apply")).json(&json!({ "yaml": moved_doc }))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert_eq!(tokens(&refused), ["bucket:releases"], "{refused}");
    let all = refused["storage_confirm_all"].as_str().unwrap().to_string();

    // The section PUT names the same row; its dry run gives the digest that the PUT checks.
    let section = json!({ "buckets": { "releases": { "backend": "b" } } });
    let (status, body) = send(admin.put(url("section/storage")).json(&section)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(tokens(&body), ["bucket:releases"], "{body}");
    let (status, dry) = send(admin.post(url("section/storage/validate")).json(&section)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{dry}");
    assert_eq!(
        dry["storage_confirm_all"], body["storage_confirm_all"],
        "{dry}"
    );
    let (status, dry) = send(
        admin
            .post(url("section/storage/validate"))
            .header(HEADER, dry["storage_confirm_all"].as_str().unwrap())
            .json(&section),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{dry}");
    // The document dry run gives the digest of the document apply.
    let (status, dry) = send(
        admin
            .post(url("validate"))
            .json(&json!({ "yaml": moved_doc })),
    )
    .await;
    assert_eq!(
        dry["storage_confirm_all"].as_str(),
        Some(all.as_str()),
        "{status} {dry}"
    );

    let (status, applied) = send(
        admin
            .post(url("apply"))
            .header(HEADER, &all)
            .json(&json!({ "yaml": moved_doc })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{applied}");

    // Back: the old digest does not cover it; the token does.
    let (status, back) = send(
        admin
            .post(url("apply"))
            .header(HEADER, &all)
            .json(&json!({ "yaml": original })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{back}");
    let (status, back) = send(
        admin
            .post(url("apply"))
            .header(HEADER, "bucket:releases")
            .json(&json!({ "yaml": original })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{back}");
    let head = server
        .http()
        .head(format!("{ep}/releases/app.zip"))
        .send()
        .await
        .unwrap();
    assert_eq!(head.status(), StatusCode::OK);
    assert_eq!(head.headers()["content-length"], "8");
}

/// Deleting a backend that holds an unrouted bucket names `backend:b`, also
/// when no route names it; the token lets it go.
#[tokio::test]
async fn deleting_a_backend_with_an_unrouted_bucket_names_it() {
    let (server, root) = two_backend_server(None).await;
    let ep = server.endpoint();
    std::fs::create_dir_all(root.join("b").join("logs")).unwrap();
    put_object(
        &server.http(),
        &ep,
        "logs",
        "day1.txt",
        b"line".to_vec(),
        "text/plain",
    )
    .await;
    let admin = admin_http_client(&ep).await;
    let url = format!("{ep}/_/api/admin/backends/b");

    let (status, refused) = send(admin.delete(&url)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(tokens(&refused), ["backend:b"], "{refused}");
    assert!(!refused.to_string().contains("route to it"), "{refused}");

    // The resend carries the digest of the refusal.
    let all = refused["storage_confirm_all"].as_str().unwrap();
    let (status, body) = send(admin.delete(&url).header(HEADER, all)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// A pin that makes an inert alias active is not a plain pin: the bucket view
/// says so, and the section names the bucket that the alias hides.
#[tokio::test]
async fn a_pin_that_activates_an_alias_is_not_confirmed_by_its_surface() {
    let (server, _root) = server_with_buckets("  buckets:\n    pics:\n      alias: logs\n").await;
    let ep = server.endpoint();
    put_object(
        &server.http(),
        &ep,
        "pics",
        "obj.txt",
        b"pic".to_vec(),
        "text/plain",
    )
    .await;
    let admin = admin_http_client(&ep).await;
    let api = |p: &str| format!("{ep}/_/api/admin/{p}");

    let (_, list) = send(admin.get(api("buckets"))).await;
    let pics = list["buckets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["name"] == "pics")
        .unwrap_or_else(|| panic!("{list}"));
    let eff = &pics["effective_encryption"];
    assert_eq!(
        (
            eff["pinned"].as_bool(),
            eff["pin_confirms_itself"].as_bool()
        ),
        (Some(false), Some(false)),
        "{pics}"
    );

    // The body that the bucket encryption screens send for an own block.
    let body =
        json!({ "buckets": { "pics": { "backend": "a", "encryption": { "mode": "none" } } } });
    let (status, dry) = send(
        admin
            .post(api("config/section/storage/validate"))
            .json(&body),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{dry}");
    assert_eq!(tokens(&dry), ["bucket:pics"], "{dry}");
    assert!(
        dry["storage_changes"][0]["covers"]
            .to_string()
            .contains("'logs' on 'a'"),
        "{dry}"
    );
}
