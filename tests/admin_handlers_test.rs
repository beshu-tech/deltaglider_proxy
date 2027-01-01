// SPDX-License-Identifier: BUSL-1.1

//! Admin API handlers that the rest of the suite drives only on the happy
//! path (or not at all): sessions, backends, the bootstrap password, config
//! DB recovery, groups, the usage scanner, user keys, external-auth
//! authorize, and the browser form-POST policy checks. Every case asserts
//! the status, the body shape, the side effect, and the audit entry.

use crate::common;

use common::{admin_http_client, admin_http_client_with_password, row_if_match, TestServer};
use reqwest::StatusCode;
use serde_json::{json, Value};

/// Newest-first `(action, target)` pairs of the audit ring.
async fn audit(admin: &reqwest::Client, ep: &str) -> Vec<(String, String)> {
    let v: Value = admin
        .get(format!("{ep}/_/api/admin/audit?limit=500"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    v["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["action"].as_str().unwrap_or("").to_string(),
                e["target"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect()
}

/// The audit ring is process-global per proxy, so an entry is identified by
/// its action and target.
async fn assert_audited(admin: &reqwest::Client, ep: &str, action: &str, target_part: &str) {
    let entries = audit(admin, ep).await;
    assert!(
        entries
            .iter()
            .any(|(a, t)| a == action && t.contains(target_part)),
        "no audit entry {action} ~ {target_part:?} in {entries:?}"
    );
}

async fn json_of(resp: reqwest::Response) -> (StatusCode, Value) {
    let code = resp.status();
    let text = resp.text().await.unwrap_or_default();
    (
        code,
        serde_json::from_str(&text).unwrap_or(Value::String(text)),
    )
}

async fn create_user(admin: &reqwest::Client, ep: &str, name: &str, perms: Value) -> Value {
    let (code, v) = json_of(
        admin
            .post(format!("{ep}/_/api/admin/users"))
            .json(&json!({ "name": name, "permissions": perms }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::CREATED, "create user {name}: {v}");
    v
}

fn admin_perms() -> Value {
    json!([{ "actions": ["*"], "resources": ["*"] }])
}

fn cookie_client() -> reqwest::Client {
    reqwest::Client::builder()
        .cookie_provider(std::sync::Arc::new(reqwest::cookie::Jar::default()))
        .build()
        .unwrap()
}

// ── Sessions ────────────────────────────────────────────────────────────

async fn sessions(admin: &reqwest::Client, ep: &str) -> Vec<Value> {
    let v: Value = admin
        .get(format!("{ep}/_/api/admin/sessions"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    v["sessions"].as_array().unwrap().clone()
}

async fn session_valid(client: &reqwest::Client, ep: &str) -> bool {
    let v: Value = client
        .get(format!("{ep}/_/api/admin/session"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap_or_default();
    v["valid"] == true
}

#[tokio::test]
async fn sessions_list_and_force_logout() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let me = admin_http_client(&ep).await;
    let other = admin_http_client(&ep).await;

    let list = sessions(&me, &ep).await;
    assert_eq!(list.len(), 2, "two admin sessions: {list:?}");
    let own: Vec<&Value> = list.iter().filter(|s| s["current"] == true).collect();
    assert_eq!(
        own.len(),
        1,
        "exactly one session is the caller's: {list:?}"
    );
    assert_eq!(own[0]["auth"], "bootstrap");
    assert_eq!(own[0]["admin_gui"], true);
    let own_id = own[0]["id"].as_str().unwrap().to_string();
    let other_id = list.iter().find(|s| s["current"] == false).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Revoking one's own session is refused (use logout).
    let (code, v) = json_of(
        me.delete(format!("{ep}/_/api/admin/sessions/{own_id}"))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{v}");
    assert!(session_valid(&me, &ep).await, "own session survives");

    let (code, v) = json_of(
        me.delete(format!("{ep}/_/api/admin/sessions/no-such-id"))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::NOT_FOUND, "{v}");

    let (code, v) = json_of(
        me.delete(format!("{ep}/_/api/admin/sessions/{other_id}"))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["revoked"], true);
    assert!(
        !session_valid(&other, &ep).await,
        "the revoked session is dead"
    );
    assert_eq!(sessions(&me, &ep).await.len(), 1);
    assert_audited(&me, &ep, "session_revoke", &other_id).await;
}

#[tokio::test]
async fn sessions_revoke_user_kills_every_session_of_an_identity() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let u = create_user(&admin, &ep, "sess-admin", admin_perms()).await;
    let (ak, sk) = (
        u["access_key_id"].as_str().unwrap().to_string(),
        u["secret_access_key"].as_str().unwrap().to_string(),
    );
    let mut clients = Vec::new();
    for _ in 0..2 {
        let c = cookie_client();
        let r = c
            .post(format!("{ep}/_/api/admin/login-as"))
            .json(&json!({ "access_key_id": ak, "secret_access_key": sk }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert!(session_valid(&c, &ep).await);
        clients.push(c);
    }
    let listed = sessions(&admin, &ep).await;
    assert_eq!(
        listed
            .iter()
            .filter(|s| s["identity"] == ak.as_str())
            .count(),
        2,
        "the list names the identity: {listed:?}"
    );

    let (code, v) = json_of(
        admin
            .post(format!("{ep}/_/api/admin/sessions/revoke-user"))
            .json(&json!({}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "identity is required: {v}");

    // The legacy field name still works.
    let (code, v) = json_of(
        admin
            .post(format!("{ep}/_/api/admin/sessions/revoke-user"))
            .json(&json!({ "access_key_id": ak }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["revoked"], 2, "{v}");
    assert_eq!(v["persisted"], true, "{v}");
    assert_eq!(v["pushed"], false, "no sync bucket: {v}");
    assert!(
        v["propagation_bound_secs"].is_null(),
        "no cross-instance bound: {v}"
    );
    for c in &clients {
        assert!(
            !session_valid(c, &ep).await,
            "every session of {ak} is dead"
        );
    }
    assert!(
        session_valid(&admin, &ep).await,
        "other identities keep theirs"
    );
    assert_audited(&admin, &ep, "session_revoke_user", &ak).await;
}

// ── Backends ────────────────────────────────────────────────────────────

fn two_backends(a: &std::path::Path, b: &std::path::Path) -> String {
    format!(
        "backends:\n  - name: src\n    type: filesystem\n    path: \"{}\"\n  - name: dst\n    type: filesystem\n    path: \"{}\"\ndefault_backend: src\n",
        a.display(),
        b.display()
    )
}

/// The bucket names that ListBuckets returns.
async fn listed_buckets(server: &TestServer) -> Vec<String> {
    let out = server
        .s3_client()
        .await
        .list_buckets()
        .send()
        .await
        .unwrap();
    let mut names: Vec<String> = out
        .buckets()
        .iter()
        .filter_map(|b| b.name().map(str::to_string))
        .collect();
    names.sort();
    names
}

/// The checks of [`second_backend_case`].
async fn first_backend_buckets_still_served(
    server: &TestServer,
    before: &[String],
    default: &str,
    when: &str,
) {
    assert_eq!(listed_buckets(server).await, before, "{when}: ListBuckets");
    let got = server
        .s3_client()
        .await
        .get_object()
        .bucket("releases")
        .key("v1/app.zip")
        .send()
        .await
        .unwrap_or_else(|e| panic!("{when}: GET releases/v1/app.zip: {e:?}"));
    let body = got.body.collect().await.unwrap().into_bytes();
    assert_eq!(&body[..], b"payload", "{when}");
    let ep = server.endpoint();
    let list: Value = admin_http_client(&ep)
        .await
        .get(format!("{ep}/_/api/admin/backends"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let names: Vec<&str> = list["backends"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["default", "local-disk"], "{when}: {list}");
    assert_eq!(list["default_backend"], default, "{when}: {list}");
}

/// A second backend added to a proxy with one backend `default` must not
/// hide its buckets: `default` stays the default, in the running config, in
/// the persisted YAML and after a restart. With `set_default` the new
/// backend takes the default, and the old buckets are still served.
async fn second_backend_case(set_default: bool) {
    let extra = crate::common::data_dir();
    let mut server = TestServer::builder().build().await;
    let ep = server.endpoint();
    let s3 = server.s3_client().await;
    for bucket in ["releases", "db-archive"] {
        s3.create_bucket().bucket(bucket).send().await.unwrap();
        s3.put_object()
            .bucket(bucket)
            .key("v1/app.zip")
            .body(b"payload".to_vec().into())
            .send()
            .await
            .unwrap();
    }
    let before = listed_buckets(&server).await;
    assert!(before.contains(&"releases".to_string()), "{before:?}");

    let admin = admin_http_client(&ep).await;
    let mut create = admin
        .post(format!("{ep}/_/api/admin/backends"))
        .json(&json!({
            "name": "local-disk",
            "type": "filesystem",
            "path": extra.path().display().to_string(),
            "set_default": set_default,
        }));
    if set_default {
        create = create.header("x-dgp-confirm-storage-change", "route:default");
    }
    let (code, v) = json_of(create.send().await.unwrap()).await;
    assert_eq!(code, StatusCode::CREATED, "{v}");
    let default = if set_default { "local-disk" } else { "default" };

    first_backend_buckets_still_served(&server, &before, default, "after the create").await;
    let persisted = std::fs::read_to_string(server.config_path()).unwrap();
    assert!(
        persisted.contains("local-disk") && persisted.contains("name: default"),
        "both backends are persisted:\n{persisted}"
    );
    // Persist strips `bootstrap_password_hash` from the YAML, so the restart
    // gets it from the environment.
    server
        .respawn_with_env(&[(
            "DGP_BOOTSTRAP_PASSWORD_HASH",
            common::TEST_BOOTSTRAP_PASSWORD_HASH,
        )])
        .await;
    first_backend_buckets_still_served(&server, &before, default, "after a restart").await;
}

#[tokio::test]
async fn a_second_backend_keeps_the_first_backends_buckets() {
    second_backend_case(false).await;
}

#[tokio::test]
async fn a_second_default_backend_keeps_the_first_backends_buckets() {
    second_backend_case(true).await;
}

#[tokio::test]
async fn backends_create_probe_route_and_delete() {
    let (a, b, extra) = (
        crate::common::data_dir(),
        crate::common::data_dir(),
        crate::common::data_dir(),
    );
    let server = TestServer::builder()
        .extra_yaml_storage_section(&two_backends(a.path(), b.path()))
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let post = |body: Value| {
        admin
            .post(format!("{ep}/_/api/admin/backends"))
            .json(&body)
            .send()
    };

    // Refused shapes: nothing changes.
    for (body, want) in [
        (
            json!({ "name": " ", "type": "filesystem", "path": "/x" }),
            "The backend name \" \" can contain only letters",
        ),
        (
            json!({ "name": "rel", "type": "filesystem", "path": "relative/dir" }),
            "absolute path",
        ),
        (
            json!({ "name": "odd", "type": "ftp" }),
            "Unknown backend type",
        ),
        (
            json!({ "name": "nokeys", "type": "s3", "endpoint": "https://s3.example.com" }),
            "access_key_id",
        ),
        (
            json!({ "name": "imds", "type": "s3", "endpoint": "http://169.254.169.254",
                    "access_key_id": "a", "secret_access_key": "b" }),
            "",
        ),
    ] {
        let (code, v) = json_of(post(body.clone()).await.unwrap()).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{body}: {v}");
        assert_eq!(v["success"], false, "{v}");
        assert!(
            v["error"].as_str().unwrap_or("").contains(want),
            "{body}: error names the cause: {v}"
        );
    }

    let extra_path = extra.path().display().to_string();
    let (code, v) = json_of(
        post(json!({ "name": "extra", "type": "filesystem", "path": extra_path }))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::CREATED, "{v}");
    assert_eq!(v["success"], true);
    let (code, v) = json_of(
        post(json!({ "name": "extra", "type": "filesystem", "path": extra_path }))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::CONFLICT, "duplicate name: {v}");
    let list: Value = admin
        .get(format!("{ep}/_/api/admin/backends"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let names: Vec<&str> = list["backends"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["src", "dst", "extra"], "{list}");
    assert_eq!(list["default_backend"], "src");
    let persisted = std::fs::read_to_string(server.config_path()).unwrap();
    assert!(persisted.contains("extra"), "the new backend is persisted");
    assert_audited(&admin, &ep, "backend_create", "extra").await;

    // Probe.
    let (code, v) = json_of(
        admin
            .post(format!("{ep}/_/api/admin/backends/extra/probe"))
            .header("user-agent", "probe-client/1.0")
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["status"], "healthy", "{v}");
    assert!(v["probed_at"].as_i64().unwrap() > 0);
    assert_audited(&admin, &ep, "backend_probe", "extra").await;
    // The entry names the client that asked for the probe.
    let ring: Value = admin
        .get(format!("{ep}/_/api/admin/audit?limit=500"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let probe = ring["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["action"] == "backend_probe")
        .unwrap()
        .clone();
    assert_eq!(probe["ua"], "probe-client/1.0", "{probe}");
    assert_eq!(probe["ip"], "127.0.0.1", "{probe}");
    let code = admin
        .post(format!("{ep}/_/api/admin/backends/ghost/probe"))
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(code, StatusCode::NOT_FOUND);

    // Create a bucket pinned to a backend.
    let mk = |body: Value| {
        admin
            .post(format!("{ep}/_/api/admin/buckets"))
            .json(&body)
            .send()
    };
    assert_eq!(
        mk(json!({ "name": " ", "backend_name": "dst" }))
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    // A valid name on a backend that does not exist: the 404 of a missing backend.
    let (code, v) = json_of(
        mk(json!({ "name": "bucket-b1", "backend_name": "ghost" }))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::NOT_FOUND, "{v}");
    assert_eq!(v["entity"], "backend", "{v}");
    assert_eq!(
        mk(json!({ "name": "b1", "backend_name": "dst" }))
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    for bad in ["a.-b", "xn--abc", "sthree-x", "x-s3alias", "127.1"] {
        let (code, v) = json_of(
            mk(json!({ "name": bad, "backend_name": "dst" }))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{bad}: {v}");
    }
    let (code, v) = json_of(
        mk(json!({ "name": "Routed-B", "backend_name": "dst" }))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["bucket"], "routed-b", "the name is normalised: {v}");
    assert!(
        b.path().join("routed-b").is_dir(),
        "the bucket exists on the chosen backend"
    );
    assert!(
        !a.path().join("routed-b").exists(),
        "and not on the default"
    );
    let origins: Value = admin
        .get(format!("{ep}/_/api/admin/buckets"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let routed = origins["buckets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["name"] == "routed-b")
        .cloned()
        .unwrap_or_else(|| panic!("routed-b listed: {origins}"));
    assert_eq!(routed["backend_name"], "dst");
    assert_eq!(routed["backend_type"], "filesystem");
    assert_audited(&admin, &ep, "admin_create_bucket", "routed-b@dst").await;

    // Delete: refused while default or routed, fine otherwise.
    let del = |name: &str| {
        admin
            .delete(format!("{ep}/_/api/admin/backends/{name}"))
            .send()
    };
    let (code, v) = json_of(del("src").await.unwrap()).await;
    assert_eq!(code, StatusCode::CONFLICT, "the default: {v}");
    let (code, v) = json_of(del("dst").await.unwrap()).await;
    assert_eq!(code, StatusCode::CONFLICT, "a routed backend: {v}");
    assert!(v["error"].as_str().unwrap().contains("routed-b"), "{v}");
    let (code, _) = json_of(del("ghost").await.unwrap()).await;
    assert_eq!(code, StatusCode::NOT_FOUND);
    let confirmed = admin
        .delete(format!("{ep}/_/api/admin/backends/extra"))
        .header("x-dgp-confirm-storage-change", "backend:extra");
    let (code, v) = json_of(confirmed.send().await.unwrap()).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert!(
        !std::fs::read_to_string(server.config_path())
            .unwrap()
            .contains("name: extra"),
        "the removal is persisted"
    );
    assert_audited(&admin, &ep, "backend_delete", "extra").await;
}

/// Characterisation test for the backend, bucket-route and job-rule
/// writers of the admin API: status and body of every arm, compared with a
/// golden file, plus the side effects of the refused arms. It pins what
/// clients see while these writers move onto the config write pipeline.
#[tokio::test]
async fn backend_and_rule_writes_answer_as_the_golden_file() {
    let (a, b, c) = (
        crate::common::data_dir(),
        crate::common::data_dir(),
        crate::common::data_dir(),
    );
    let yaml = format!(
        "backends:\n  - name: hetzner-fsn1\n    type: filesystem\n    path: \"{}\"\n  - name: local-disk\n    type: filesystem\n    path: \"{}\"\ndefault_backend: hetzner-fsn1\nreplication:\n  enabled: true\n  tick_interval: \"1h\"\n  rules:\n    - name: releases-dr\n      enabled: true\n      source:\n        bucket: releases\n        prefix: \"\"\n      destination:\n        bucket: db-archive\n        prefix: \"\"\n      interval: \"1h\"\nlifecycle:\n  enabled: true\n  tick_interval: \"1h\"\n  rules:\n    - name: expire-downloads\n      enabled: true\n      bucket: downloads\n      prefix: \"\"\n      expire_after: \"30d\"\n",
        a.path().display(),
        b.path().display()
    );
    let server = TestServer::builder()
        .extra_yaml_storage_section(&yaml)
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let mut out = serde_json::Map::new();
    async fn record(out: &mut serde_json::Map<String, Value>, name: &str, resp: reqwest::Response) {
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap();
        let body = serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text));
        out.insert(name.to_string(), json!({ "status": status, "body": body }));
    }
    let backends = format!("{ep}/_/api/admin/backends");
    let buckets = format!("{ep}/_/api/admin/buckets");
    let aws_dr = c.path().display().to_string();

    // 'aws-dr' sorts before the kept 'local-disk': the create confirms its row.
    let r = admin
        .post(&backends)
        .header("x-dgp-confirm-storage-change", "backend:aws-dr")
        .json(&json!({ "name": "aws-dr", "type": "filesystem", "path": aws_dr }));
    record(&mut out, "backend_create_ok", r.send().await.unwrap()).await;
    let r = admin
        .post(&backends)
        .json(&json!({ "name": "aws-dr", "type": "filesystem", "path": aws_dr }));
    record(&mut out, "backend_create_dup", r.send().await.unwrap()).await;
    let r = admin
        .post(&backends)
        .json(&json!({ "name": "", "type": "filesystem", "path": "/x" }));
    record(&mut out, "backend_create_empty", r.send().await.unwrap()).await;

    let r = admin
        .post(&buckets)
        .json(&json!({ "name": "Releases", "backend_name": "local-disk" }));
    record(&mut out, "bucket_create_ok", r.send().await.unwrap()).await;
    let r = admin
        .post(&buckets)
        .json(&json!({ "name": "downloads", "backend_name": "ghost" }));
    record(
        &mut out,
        "bucket_create_unknown_backend",
        r.send().await.unwrap(),
    )
    .await;
    // A file sits where the bucket directory goes: the create fails, and
    // the route it added is taken back.
    std::fs::write(c.path().join("db-archive"), b"not a directory").unwrap();
    let r = admin
        .post(&buckets)
        .json(&json!({ "name": "db-archive", "backend_name": "aws-dr" }));
    record(&mut out, "bucket_create_fails", r.send().await.unwrap()).await;
    let live = admin
        .get(format!("{ep}/_/api/admin/config/export?section=storage"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!live.contains("db-archive:"), "route reverted: {live}");
    let on_disk = std::fs::read_to_string(server.config_path()).unwrap();
    assert!(!on_disk.contains("db-archive:"), "{on_disk}");
    assert!(on_disk.contains("releases:"), "{on_disk}");

    let del = |n: &str| admin.delete(format!("{backends}/{n}")).send();
    record(
        &mut out,
        "backend_delete_default",
        del("hetzner-fsn1").await.unwrap(),
    )
    .await;
    record(
        &mut out,
        "backend_delete_routed",
        del("local-disk").await.unwrap(),
    )
    .await;
    record(
        &mut out,
        "backend_delete_missing",
        del("ghost").await.unwrap(),
    )
    .await;
    let r = admin
        .delete(format!("{backends}/aws-dr"))
        .header("x-dgp-confirm-storage-change", "backend:aws-dr");
    record(&mut out, "backend_delete_ok", r.send().await.unwrap()).await;

    let rule = |id: &str| {
        admin
            .post(format!("{ep}/_/api/admin/jobs/{id}/delete"))
            .send()
    };
    record(
        &mut out,
        "rule_delete_replication_ok",
        rule("replication:releases-dr").await.unwrap(),
    )
    .await;
    record(
        &mut out,
        "rule_delete_replication_missing",
        rule("replication:releases-dr").await.unwrap(),
    )
    .await;
    record(
        &mut out,
        "rule_delete_lifecycle_ok",
        rule("lifecycle:expire-downloads").await.unwrap(),
    )
    .await;
    let on_disk = std::fs::read_to_string(server.config_path()).unwrap();
    assert!(
        !on_disk.contains("releases-dr") && !on_disk.contains("expire-downloads"),
        "{on_disk}"
    );
    assert!(!on_disk.contains("aws-dr"), "{on_disk}");
    assert_audited(&admin, &ep, "replication_delete", "releases-dr").await;
    assert_audited(&admin, &ep, "lifecycle_delete", "expire-downloads").await;
    assert_audited(&admin, &ep, "backend_delete", "aws-dr").await;

    // The warnings of the confirmed rows name the temp directory.
    let got = serde_json::to_string_pretty(&Value::Object(out))
        .unwrap()
        .replace(&aws_dr, "<aws-dr path>");
    let golden_path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/admin_backend_rule_writes_contract.json"
    );
    let Ok(golden) = std::fs::read_to_string(golden_path) else {
        // First run: record the golden file, then fail so it is reviewed.
        std::fs::write(golden_path, format!("{got}\n")).unwrap();
        panic!("golden file written to {golden_path}: review and commit it");
    };
    assert_eq!(
        golden.trim(),
        got.trim(),
        "the backend / rule write responses changed; if on purpose, update {golden_path}"
    );
}

/// A rule delete whose config file write fails changes nothing: the rule
/// stays live and on disk, and no audit entry claims the delete.
#[cfg(unix)]
#[tokio::test]
async fn rule_delete_that_cannot_persist_changes_nothing() {
    use std::os::unix::fs::PermissionsExt;
    if common::running_as_root() {
        // Root ignores the directory mode: nothing to test here.
        common::root_skip("rule_delete_that_cannot_persist_changes_nothing");
        return;
    }
    let server = TestServer::builder()
        .extra_yaml_storage_section(
            "lifecycle:\n  enabled: true\n  tick_interval: \"1h\"\n  rules:\n    - name: expire-downloads\n      enabled: true\n      bucket: downloads\n      prefix: \"\"\n      expire_after: \"30d\"\n",
        )
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let dir = server.config_path().parent().unwrap().to_path_buf();
    let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let resp = admin
        .post(format!(
            "{ep}/_/api/admin/jobs/lifecycle:expire-downloads/delete"
        ))
        .send()
        .await
        .unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
    let (code, v) = json_of(resp).await;
    assert_eq!(code, StatusCode::INTERNAL_SERVER_ERROR, "{v}");
    assert_eq!(v["error"], "internal", "{v}");
    let message = v["message"].as_str().unwrap();
    assert!(message.contains("rolled back, no change"), "{v}");
    assert!(
        !message.contains(&dir.display().to_string()),
        "no path: {v}"
    );
    let jobs: Value = admin
        .get(format!("{ep}/_/api/admin/jobs"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        jobs["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|j| j["id"] == "lifecycle:expire-downloads"),
        "the rule stays live: {jobs}"
    );
    assert!(std::fs::read_to_string(server.config_path())
        .unwrap()
        .contains("expire-downloads"));
    assert!(!audit(&admin, &ep)
        .await
        .iter()
        .any(|(a, _)| a == "lifecycle_delete"));
}

#[tokio::test]
async fn backends_the_default_backend_cannot_be_deleted() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let list: Value = admin
        .get(format!("{ep}/_/api/admin/backends"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(list["backends"][0]["name"], "default", "{list}");
    let (code, v) = json_of(
        admin
            .delete(format!("{ep}/_/api/admin/backends/default"))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::CONFLICT, "{v}");
    assert!(
        v["error"].as_str().unwrap().contains("default backend"),
        "{v}"
    );
}

// ── Bootstrap password and config DB recovery ───────────────────────────

#[tokio::test]
async fn password_change_verifies_validates_persists_and_audits() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let put = |cur: &str, new: &str| {
        admin
            .put(format!("{ep}/_/api/admin/password"))
            .json(&json!({ "current_password": cur, "new_password": new }))
            .send()
    };
    let (code, v) = json_of(
        put("wrong-password", "a-new-strong-password-1")
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::FORBIDDEN, "{v}");
    let (code, v) = json_of(put(common::TEST_BOOTSTRAP_PASSWORD, "short").await.unwrap()).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"].as_str().unwrap().contains("12"), "{v}");
    let (code, v) = json_of(
        put(common::TEST_BOOTSTRAP_PASSWORD, "password1234")
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "a common password: {v}");

    let new_pw = "a-new-strong-password-1";
    let (code, v) = json_of(put(common::TEST_BOOTSTRAP_PASSWORD, new_pw).await.unwrap()).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["ok"], true);

    let old = cookie_client()
        .post(format!("{ep}/_/api/admin/login"))
        .json(&json!({ "password": common::TEST_BOOTSTRAP_PASSWORD }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        old.status(),
        StatusCode::UNAUTHORIZED,
        "the old password fails"
    );
    let fresh = admin_http_client_with_password(&ep, new_pw).await;
    assert!(session_valid(&fresh, &ep).await, "the new password logs in");

    let hash_file = server
        .config_path()
        .parent()
        .unwrap()
        .join(".deltaglider_bootstrap_hash");
    let hash = std::fs::read_to_string(&hash_file).expect("the new hash is persisted");
    assert!(bcrypt::verify(new_pw, hash.trim()).unwrap(), "{hash}");
    assert_audited(&fresh, &ep, "change_password", "").await;
}

/// F8: the password endpoint is a password oracle like login. It shares the
/// login lockout and audits each failure (never the password).
#[tokio::test]
async fn password_change_is_throttled_audited_and_ends_other_sessions() {
    let server = TestServer::builder()
        .env("DGP_RATE_LIMIT_MAX_ATTEMPTS", "3")
        .env("DGP_RATE_LIMIT_WINDOW_SECS", "60")
        .env("DGP_RATE_LIMIT_LOCKOUT_SECS", "60")
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let put = |cur: &str| {
        admin
            .put(format!("{ep}/_/api/admin/password"))
            .json(&json!({ "current_password": cur, "new_password": "a-new-strong-password-1" }))
            .send()
    };
    let mut codes = Vec::new();
    for i in 0..6 {
        codes.push(put(&format!("wrong-guess-{i}")).await.unwrap().status());
    }
    assert_eq!(codes[0], StatusCode::FORBIDDEN, "{codes:?}");
    assert!(
        codes.contains(&StatusCode::TOO_MANY_REQUESTS),
        "guesses are throttled: {codes:?}"
    );
    let entries = audit(&admin, &ep).await;
    assert!(
        entries.iter().any(|(a, _)| a == "change_password_failed"),
        "a failed guess is audited: {entries:?}"
    );
    assert!(
        entries.iter().all(|(_, t)| !t.contains("wrong-guess")),
        "the guess never reaches the audit log: {entries:?}"
    );
}

#[tokio::test]
async fn password_rotation_ends_the_other_bootstrap_sessions() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let other = admin_http_client(&ep).await;
    assert!(session_valid(&other, &ep).await);
    let resp = admin
        .put(format!("{ep}/_/api/admin/password"))
        .json(&json!({
            "current_password": common::TEST_BOOTSTRAP_PASSWORD,
            "new_password": "a-new-strong-password-1"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        session_valid(&admin, &ep).await,
        "the session that rotated stays"
    );
    assert!(
        !session_valid(&other, &ep).await,
        "another bootstrap session ends at the rotation"
    );
}

#[tokio::test]
async fn recover_db_answers_only_under_a_mismatch() {
    const KEY_GOOD: &str = "recover-good-key-0123456789abcdef0123456789ab";
    const KEY_WRONG: &str = "recover-wrong-key-0123456789abcdef012345678a";
    let mut server = TestServer::builder()
        .env("DGP_CONFIG_DB_KEY", KEY_GOOD)
        .build()
        .await;
    let ep = server.endpoint();
    let recover = |c: &reqwest::Client, candidate: &str| {
        c.post(format!("{ep}/_/api/admin/recover-db"))
            .json(&json!({ "config_db_key": candidate }))
            .send()
    };
    let admin = admin_http_client(&ep).await;
    create_user(&admin, &ep, "keeper", admin_perms()).await;
    let (code, v) = json_of(recover(&admin, KEY_GOOD).await.unwrap()).await;
    assert_eq!(code, StatusCode::NOT_FOUND, "no mismatch, no recovery: {v}");
    // The field's earlier name gets its new name.
    let (code, v) = json_of(
        admin
            .post(format!("{ep}/_/api/admin/recover-db"))
            .json(&json!({ "candidate_password": KEY_GOOD }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{v}");
    let said = v.to_string();
    assert!(
        said.contains("candidate_password")
            && said.contains("renamed")
            && said.contains("config_db_key"),
        "{v}"
    );

    server
        .respawn_with_env(&[("DGP_CONFIG_DB_KEY", KEY_WRONG)])
        .await;
    let admin = admin_http_client(&ep).await;
    let (code, v) = json_of(recover(&admin, "  ").await.unwrap()).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{v}");
    let (code, v) = json_of(recover(&admin, "not-the-key-0123456789").await.unwrap()).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED, "{v}");
    assert_eq!(v["success"], false);
    let resp = recover(&admin, KEY_GOOD).await.unwrap();
    assert_eq!(
        resp.headers()["cache-control"].to_str().unwrap(),
        "no-store, no-cache, must-revalidate, private"
    );
    let (code, v) = json_of(resp).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["success"], true);
    assert_eq!(v["restart_required"], true, "{v}");
    assert!(
        !v.to_string().contains(KEY_GOOD),
        "a typed key is never echoed: {v}"
    );
    assert_audited(&admin, &ep, "recover_db_success", "").await;
}

/// Wrong config DB keys share the sign-in attempt limit: per address, with
/// a lockout that answers 429 and `Retry-After`, and no key in the audit.
#[tokio::test]
async fn recover_db_guesses_share_the_sign_in_attempt_limit() {
    const KEY_GOOD: &str = "recover-good-key-0123456789abcdef0123456789ab";
    const KEY_WRONG: &str = "recover-wrong-key-0123456789abcdef012345678a";
    let mut server = TestServer::builder()
        .env("DGP_CONFIG_DB_KEY", KEY_GOOD)
        .env("DGP_RATE_LIMIT_MAX_ATTEMPTS", "3")
        .env("DGP_RATE_LIMIT_WINDOW_SECS", "60")
        .env("DGP_RATE_LIMIT_LOCKOUT_SECS", "60")
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    create_user(&admin, &ep, "keeper", admin_perms()).await;
    server
        .respawn_with_env(&[("DGP_CONFIG_DB_KEY", KEY_WRONG)])
        .await;
    let anon = reqwest::Client::new();
    let mut codes = Vec::new();
    let mut retry_after = None;
    for i in 0..5 {
        let r = anon
            .post(format!("{ep}/_/api/admin/recover-db"))
            .json(&json!({ "config_db_key": format!("wrong-guess-{i}-0123456789") }))
            .send()
            .await
            .unwrap();
        if r.status() == StatusCode::TOO_MANY_REQUESTS {
            retry_after = r.headers().get("retry-after").cloned();
        }
        codes.push(r.status());
    }
    assert_eq!(codes[0], StatusCode::UNAUTHORIZED, "{codes:?}");
    assert_eq!(
        codes[3..],
        [StatusCode::TOO_MANY_REQUESTS, StatusCode::TOO_MANY_REQUESTS],
        "guesses stop at the limit: {codes:?}"
    );
    assert!(retry_after.is_some(), "a lockout names its wait");
    // The right key waits for the lockout too.
    let r = anon
        .post(format!("{ep}/_/api/admin/recover-db"))
        .json(&json!({ "config_db_key": KEY_GOOD }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::TOO_MANY_REQUESTS);
}

// ── Groups ──────────────────────────────────────────────────────────────

#[tokio::test]
async fn groups_crud_members_clone_and_errors() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let perms = json!([{ "actions": ["read", "list"], "resources": ["bucket/team/*"] }]);
    let alice = create_user(&admin, &ep, "g-alice", json!([])).await;
    let alice_id = alice["id"].as_i64().unwrap();

    let create = |body: Value| {
        admin
            .post(format!("{ep}/_/api/admin/groups"))
            .json(&body)
            .send()
    };
    let (code, g) = json_of(
        create(
            json!({ "name": "team", "description": "d", "permissions": perms,
                       "member_ids": [alice_id, 999_999] }),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::CREATED, "{g}");
    assert_eq!(
        g["member_ids"],
        json!([alice_id]),
        "an unknown member is skipped: {g}"
    );
    let gid = g["id"].as_i64().unwrap();
    assert_audited(&admin, &ep, "create_group", "team").await;

    let (code, v) = json_of(create(json!({ "name": "team" })).await.unwrap()).await;
    assert_eq!(code, StatusCode::CONFLICT, "duplicate name: {v}");
    let (code, v) = json_of(
        create(
            json!({ "name": "bad", "permissions": [{ "actions": ["fly"], "resources": ["*"] }] }),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "invalid action: {v}");
    // The refusal carries its reason, so the UI can show it.
    assert!(
        v["message"]
            .as_str()
            .is_some_and(|e| e.starts_with("Invalid permissions:")),
        "the 400 names the bad permission: {v}"
    );
    let (code, v) = json_of(create(json!({ "name": "" })).await.unwrap()).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "an empty group name: {v}");
    assert_eq!(v["message"], "Group name cannot be blank.", "{v}");

    // Update.
    let put = |id: i64, body: Value| {
        admin
            .put(format!("{ep}/_/api/admin/groups/{id}"))
            .header("if-match", "*")
            .json(&body)
            .send()
    };
    let (code, v) = json_of(put(gid, json!({ "description": "updated" })).await.unwrap()).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["description"], "updated");
    assert_eq!(v["name"], "team", "an absent field is kept");
    assert_audited(&admin, &ep, "update_group", "team").await;
    let (code, _) = json_of(
        put(
            gid,
            json!({ "permissions": [{ "actions": ["fly"], "resources": ["*"] }] }),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    let (code, _) = json_of(put(gid, json!({ "name": " " })).await.unwrap()).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "a rename to a blank name");
    let (code, _) = json_of(put(999_999, json!({ "description": "x" })).await.unwrap()).await;
    assert_eq!(code, StatusCode::NOT_FOUND);
    let (_, other) = json_of(create(json!({ "name": "other" })).await.unwrap()).await;
    let (code, _) = json_of(
        put(other["id"].as_i64().unwrap(), json!({ "name": "team" }))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::CONFLICT, "a rename onto a taken name");

    // Clone.
    let team = row_if_match(&admin, &ep, "groups", gid).await;
    let clone = |id: i64, version: &str, body: Value| {
        admin
            .post(format!("{ep}/_/api/admin/groups/{id}/clone"))
            .header("if-match", version)
            .json(&body)
            .send()
    };
    let (code, c) = json_of(
        clone(gid, &team, json!({ "copy_members": true }))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::CREATED, "{c}");
    assert_ne!(c["name"], "team", "a fresh name: {c}");
    assert_eq!(c["member_ids"], json!([alice_id]), "members copied: {c}");
    assert_eq!(c["permissions"].as_array().unwrap().len(), 1);
    assert_audited(&admin, &ep, "clone_group", "team ->").await;
    let (code, _) = json_of(clone(999_999, "*", json!({})).await.unwrap()).await;
    assert_eq!(code, StatusCode::NOT_FOUND);
    let (code, _) = json_of(clone(gid, &team, json!({ "name": "other" })).await.unwrap()).await;
    assert_eq!(code, StatusCode::CONFLICT);

    // Members.
    let bob = create_user(&admin, &ep, "g-bob", json!([])).await;
    let bob_id = bob["id"].as_i64().unwrap();
    let add = |uid: i64, version: String| {
        admin
            .post(format!("{ep}/_/api/admin/groups/{gid}/members"))
            .header("if-match", version)
            .json(&json!({ "user_id": uid }))
            .send()
    };
    let (code, added) = json_of(
        add(bob_id, row_if_match(&admin, &ep, "groups", gid).await)
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{added}");
    let team_version = format!("\"{}\"", added["version"].as_str().unwrap());
    assert_eq!(team_version, row_if_match(&admin, &ep, "groups", gid).await);
    // A member or group that does not exist is the caller's 404 (the
    // DB's FOREIGN KEY check), not a 400 or a 500.
    assert_eq!(
        add(999_999, team_version.clone()).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let code = admin
        .post(format!("{ep}/_/api/admin/groups/999999/members"))
        .header("if-match", "*")
        .json(&json!({ "user_id": bob_id }))
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(code, StatusCode::NOT_FOUND, "a member of a missing group");
    assert_audited(&admin, &ep, "add_member", "g-bob").await;
    let groups: Value = admin
        .get(format!("{ep}/_/api/admin/groups"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let team = groups
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == gid)
        .unwrap()
        .clone();
    let mut members: Vec<i64> = team["member_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m.as_i64().unwrap())
        .collect();
    members.sort();
    assert_eq!(members, [alice_id, bob_id]);
    let (code, removed) = json_of(
        admin
            .delete(format!("{ep}/_/api/admin/groups/{gid}/members/{bob_id}"))
            .header("if-match", &team_version)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{removed}");
    assert_eq!(removed["member_ids"], json!([alice_id]), "{removed}");
    assert_audited(&admin, &ep, "remove_member", "g-bob").await;

    // Delete.
    let del = |id: i64| {
        admin
            .delete(format!("{ep}/_/api/admin/groups/{id}"))
            .header("if-match", "*")
            .send()
    };
    assert_eq!(del(gid).await.unwrap().status(), StatusCode::NO_CONTENT);
    assert_eq!(del(gid).await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_audited(&admin, &ep, "delete_group", "team").await;
}

// ── Users ───────────────────────────────────────────────────────────────

async fn s3_status(server: &TestServer, ak: &str, sk: &str) -> u16 {
    common::S3Http::signed(ak, sk)
        .get(format!(
            "{}/{}?list-type=2",
            server.endpoint(),
            server.bucket()
        ))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

#[tokio::test]
async fn users_rotate_clone_delete_and_empty_name() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let u = create_user(&admin, &ep, "rot-user", admin_perms()).await;
    let id = u["id"].as_i64().unwrap();
    let (ak, sk) = (
        u["access_key_id"].as_str().unwrap().to_string(),
        u["secret_access_key"].as_str().unwrap().to_string(),
    );
    assert_eq!(s3_status(&server, &ak, &sk).await, 200);

    // Rotate to explicit keys: the old pair stops working at once.
    let (code, v) = json_of(
        admin
            .post(format!("{ep}/_/api/admin/users/{id}/rotate-keys"))
.header("if-match", "*")
            .json(&json!({ "access_key_id": "ROTATEDKEY000001", "secret_access_key": "rotated-secret-0001" }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["access_key_id"], "ROTATEDKEY000001");
    assert_eq!(v["secret_access_key"], "rotated-secret-0001", "shown once");
    assert_eq!(
        s3_status(&server, &ak, &sk).await,
        403,
        "the old key is dead"
    );
    assert_eq!(
        s3_status(&server, "ROTATEDKEY000001", "rotated-secret-0001").await,
        200
    );
    assert_audited(&admin, &ep, "rotate_keys", "rot-user").await;
    // Generated keys when the body is absent.
    let (code, v) = json_of(
        admin
            .post(format!("{ep}/_/api/admin/users/{id}/rotate-keys"))
            .header("if-match", "*")
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_ne!(v["access_key_id"], "ROTATEDKEY000001");
    let code = admin
        .post(format!("{ep}/_/api/admin/users/999999/rotate-keys"))
        .header("if-match", "*")
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(code, StatusCode::NOT_FOUND);
    // A key id that a SigV4 request cannot carry is refused, as on create,
    // and the current key stays.
    let current = v["access_key_id"].as_str().unwrap().to_string();
    for bad in ["", "HAS SPACE", "AKé", "AB"] {
        let (code, v) = json_of(
            admin
                .post(format!("{ep}/_/api/admin/users/{id}/rotate-keys"))
                .header("if-match", "*")
                .json(&json!({ "access_key_id": bad, "secret_access_key": "s3cr3t-value" }))
                .send()
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{bad:?}: {v}");
    }
    // An empty secret is refused on this path too.
    let (code, v) = json_of(
        admin
            .post(format!("{ep}/_/api/admin/users/{id}/rotate-keys"))
            .header("if-match", "*")
            .json(&json!({ "secret_access_key": "" }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{v}");
    let (code, v) = json_of(
        admin
            .put(format!("{ep}/_/api/admin/users/{id}"))
            .header("if-match", "*")
            .json(&json!({ "secret_access_key": "" }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{v}");
    let users: Value = admin
        .get(format!("{ep}/_/api/admin/users"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        users.to_string().contains(&current),
        "a refused rotation keeps the key: {users}"
    );

    // Clone: fresh credentials, same permissions.
    let (code, c) = json_of(
        admin
            .post(format!("{ep}/_/api/admin/users/{id}/clone"))
            .header("if-match", row_if_match(&admin, &ep, "users", id).await)
            .json(&json!({ "name": "rot-user-copy" }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::CREATED, "{c}");
    assert_eq!(c["name"], "rot-user-copy");
    assert_ne!(c["access_key_id"], v["access_key_id"], "fresh credentials");
    let code = admin
        .post(format!("{ep}/_/api/admin/users/999999/clone"))
        .header("if-match", "*")
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(code, StatusCode::NOT_FOUND);

    // Delete: the credentials stop working, and a second delete is 404.
    let (cak, csk) = (
        c["access_key_id"].as_str().unwrap().to_string(),
        c["secret_access_key"].as_str().unwrap().to_string(),
    );
    assert_eq!(s3_status(&server, &cak, &csk).await, 200);
    let cid = c["id"].as_i64().unwrap();
    let del = |i: i64| {
        admin
            .delete(format!("{ep}/_/api/admin/users/{i}"))
            .header("if-match", "*")
            .send()
    };
    assert_eq!(del(cid).await.unwrap().status(), StatusCode::NO_CONTENT);
    assert_eq!(s3_status(&server, &cak, &csk).await, 403);
    assert_eq!(del(cid).await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_audited(&admin, &ep, "delete_user", "rot-user-copy").await;

    let code = admin
        .put(format!("{ep}/_/api/admin/users/{id}"))
        .header("if-match", "*")
        .json(&json!({ "name": "" }))
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(code, StatusCode::BAD_REQUEST, "a rename to a blank name");

    // A name another user has is a 409 on create, clone and rename.
    let code = admin
        .post(format!("{ep}/_/api/admin/users"))
        .json(&json!({ "name": "rot-user", "permissions": [] }))
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(code, StatusCode::CONFLICT, "a duplicate user name");
    let code = admin
        .post(format!("{ep}/_/api/admin/users/{id}/clone"))
        .header("if-match", row_if_match(&admin, &ep, "users", id).await)
        .json(&json!({ "name": "rot-user" }))
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(code, StatusCode::CONFLICT, "a clone onto a taken name");
    let code = admin
        .put(format!("{ep}/_/api/admin/users/999999"))
        .header("if-match", "*")
        .json(&json!({ "name": "nobody" }))
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(code, StatusCode::NOT_FOUND, "update of a missing user");

    // Reserved and empty names.
    for (name, reason) in [
        ("$anonymous", "User name cannot start with '$'."),
        ("", "User name cannot be blank."),
    ] {
        let (code, v) = json_of(
            admin
                .post(format!("{ep}/_/api/admin/users"))
                .json(&json!({ "name": name, "permissions": [] }))
                .send()
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "user name {name:?}");
        assert_eq!(v["message"], reason, "the 400 carries its reason: {v}");
    }
    let policies: Value = admin
        .get(format!("{ep}/_/api/admin/policies"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        !policies.as_array().unwrap().is_empty(),
        "canned policies: {policies}"
    );
}

// ── Usage scanner ───────────────────────────────────────────────────────

/// F23 (epic #146): a user edit is ONE request. A change of the access key
/// rides on the same `PUT`, and a refusal of any part leaves the whole user
/// as it was; the refusal names the access key, never the name.
#[tokio::test]
async fn user_edit_with_new_keys_is_one_atomic_request() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let a = create_user(&admin, &ep, "edit-a", admin_perms()).await;
    let b = create_user(&admin, &ep, "edit-b", admin_perms()).await;
    let id = a["id"].as_i64().unwrap();
    let (ak, sk) = (
        a["access_key_id"].as_str().unwrap().to_string(),
        a["secret_access_key"].as_str().unwrap().to_string(),
    );
    let put = |body: Value| {
        admin
            .put(format!("{ep}/_/api/admin/users/{id}"))
            .header("if-match", "*")
            .json(&body)
            .send()
    };

    // The new access key is another user's: 409 about the key, nothing applied.
    let (code, v) = json_of(
        put(json!({
            "name": "edit-a-renamed",
            "enabled": false,
            "access_key_id": b["access_key_id"],
        }))
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::CONFLICT, "{v}");
    let text = v["message"].as_str().unwrap_or_default().to_string();
    assert!(
        text.contains("access key"),
        "the text names the access key: {text}"
    );
    assert!(
        !text.starts_with("the name"),
        "the text does not blame the name: {text}"
    );
    let users: Value = admin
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
        .find(|u| u["id"].as_i64() == Some(id))
        .unwrap();
    assert_eq!(row["name"], "edit-a", "the rename was not applied");
    assert_eq!(row["enabled"], true, "the disable was not applied");
    assert_eq!(
        s3_status(&server, &ak, &sk).await,
        200,
        "the old key still works"
    );

    // The whole edit in one request: rename, disable-free, new key and secret.
    let (code, v) = json_of(
        put(json!({
            "name": "edit-a2",
            "access_key_id": "EDITEDKEY0000001",
            "secret_access_key": "edited-secret-0001",
        }))
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["name"], "edit-a2");
    assert_eq!(v["access_key_id"], "EDITEDKEY0000001");
    assert_eq!(
        v["secret_access_key"], "edited-secret-0001",
        "shown once, as on rotate"
    );
    assert_eq!(
        s3_status(&server, &ak, &sk).await,
        403,
        "the old key is dead"
    );
    assert_eq!(
        s3_status(&server, "EDITEDKEY0000001", "edited-secret-0001").await,
        200
    );
    assert_audited(&admin, &ep, "update_user", "edit-a2").await;
    assert_audited(&admin, &ep, "rotate_keys", "edit-a2").await;

    // An edit without keys does not show the secret and keeps the keys.
    let (code, v) = json_of(put(json!({ "name": "edit-a3" })).await.unwrap()).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["access_key_id"], "EDITEDKEY0000001");
    assert_ne!(
        v["secret_access_key"].as_str(),
        Some("edited-secret-0001"),
        "the secret is not shown again"
    );

    // A bad access key id is a 400 and applies nothing.
    let (code, _) = json_of(
        put(json!({ "name": "edit-a4", "access_key_id": "HAS SPACE" }))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    let (code, v) = json_of(put(json!({})).await.unwrap()).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["name"], "edit-a3", "the refused edit changed nothing");
}

/// F23 (epic #146), groups: the membership change rides on the same `PUT` as
/// the rest of the edit, as users to add and to remove (never the whole list:
/// other writers change members too); a member that does not exist applies
/// nothing.
#[tokio::test]
async fn group_edit_with_members_is_one_atomic_request() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let u1 = create_user(&admin, &ep, "gm-one", json!([])).await["id"]
        .as_i64()
        .unwrap();
    let u2 = create_user(&admin, &ep, "gm-two", json!([])).await["id"]
        .as_i64()
        .unwrap();
    let (code, g) = json_of(
        admin
            .post(format!("{ep}/_/api/admin/groups"))
            .json(&json!({ "name": "gm-team", "member_ids": [u1] }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::CREATED, "{g}");
    let gid = g["id"].as_i64().unwrap();
    let put = |body: Value| {
        admin
            .put(format!("{ep}/_/api/admin/groups/{gid}"))
            .header("if-match", "*")
            .json(&body)
            .send()
    };

    // One request: rename, drop one member, add another.
    let (code, v) = json_of(
        put(json!({ "name": "gm-team2", "add_member_ids": [u2], "remove_member_ids": [u1] }))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["name"], "gm-team2");
    assert_eq!(v["member_ids"], json!([u2]));
    assert_audited(&admin, &ep, "add_member", "gm-two").await;
    assert_audited(&admin, &ep, "remove_member", "gm-one").await;

    // A member that does not exist: refused, and the rename is not applied.
    let (code, v) = json_of(
        put(json!({ "name": "gm-team3", "add_member_ids": [999_999] }))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::NOT_FOUND, "{v}");
    assert_eq!(v["entity"], "user", "{v}");
    let (code, v) = json_of(put(json!({})).await.unwrap()).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["name"], "gm-team2", "the refused edit changed nothing");
    assert_eq!(v["member_ids"], json!([u2]));

    // A bulk add (#213): one missing user refuses the request, and the others are not added.
    let (code, v) = json_of(
        put(json!({ "add_member_ids": [u1, u2, 999_999] }))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::NOT_FOUND, "{v}");
    assert_eq!(v["entity"], "user", "{v}");
    let (_, v) = json_of(put(json!({})).await.unwrap()).await;
    assert_eq!(v["member_ids"], json!([u2]), "a refusal adds none");
    let (code, v) = json_of(put(json!({ "add_member_ids": [u1, u2] })).await.unwrap()).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["member_ids"], json!([u1, u2]));
    let (code, v) = json_of(put(json!({ "remove_member_ids": [u1] })).await.unwrap()).await;
    assert_eq!(code, StatusCode::OK, "{v}");

    // No member field: the members stay.
    let (code, v) = json_of(put(json!({ "description": "d" })).await.unwrap()).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["member_ids"], json!([u2]));

    // A user in both lists is a 400 and applies nothing.
    let (code, v) = json_of(
        put(json!({ "name": "gm-team4", "add_member_ids": [u1], "remove_member_ids": [u1] }))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{v}");
    let (_, v) = json_of(put(json!({})).await.unwrap()).await;
    assert_eq!(v["name"], "gm-team2", "{v}");
}

/// The form of a group edit opens with the members it read. Another writer
/// (an admin, a peer node, an OIDC login) changes the members after that. An
/// edit that did not touch the members must keep that change, and an edit
/// that toggled one member must change only that member.
#[tokio::test]
async fn group_edit_keeps_a_member_change_that_another_writer_made() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let id_of = |v: &Value| v["id"].as_i64().unwrap();
    let dana = id_of(&create_user(&admin, &ep, "cm-dana", json!([])).await);
    let bob = id_of(&create_user(&admin, &ep, "cm-bob", json!([])).await);
    let carol = id_of(&create_user(&admin, &ep, "cm-carol", json!([])).await);
    let (code, g) = json_of(
        admin
            .post(format!("{ep}/_/api/admin/groups"))
            .json(&json!({ "name": "cm-team", "member_ids": [dana, bob] }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::CREATED, "{g}");
    let gid = g["id"].as_i64().unwrap();
    // The form reads [dana, bob]. Another writer then removes dana and adds carol.
    let other = row_if_match(&admin, &ep, "groups", gid).await;
    let (code, v) = json_of(
        admin
            .delete(format!("{ep}/_/api/admin/groups/{gid}/members/{dana}"))
            .header("if-match", &other)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v}");
    let other = format!("\"{}\"", v["version"].as_str().unwrap());
    let code = admin
        .post(format!("{ep}/_/api/admin/groups/{gid}/members"))
        .header("if-match", &other)
        .json(&json!({ "user_id": carol }))
        .send()
        .await
        .unwrap()
        .status();
    assert!(code.is_success(), "{code}");

    // The stale form saves a description only: no member field.
    let (code, v) = json_of(
        admin
            .put(format!("{ep}/_/api/admin/groups/{gid}"))
            .header("if-match", "*")
            .json(&json!({ "description": "edited" }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v}");
    let mut members: Vec<i64> = v["member_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m.as_i64().unwrap())
        .collect();
    members.sort();
    let mut expected = vec![bob, carol];
    expected.sort();
    assert_eq!(members, expected, "dana stays removed, carol stays: {v}");

    // The stale form toggled bob off: only bob goes.
    let (code, v) = json_of(
        admin
            .put(format!("{ep}/_/api/admin/groups/{gid}"))
            .header("if-match", "*")
            .json(&json!({ "remove_member_ids": [bob] }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["member_ids"], json!([carol]), "{v}");
}

#[tokio::test]
async fn usage_scans_and_reads_and_legacy_migrate() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let http = server.http();
    let b = server.bucket().to_string();
    for (i, size) in [100usize, 250, 4000].into_iter().enumerate() {
        common::put_object(
            &http,
            &ep,
            &b,
            &format!("use/o{i}.bin"),
            vec![7u8; size],
            "application/octet-stream",
        )
        .await;
    }

    let v = common::usage_of(&admin, &ep, &b, "use/").await;
    assert!(
        v["scan"].is_null() && v["last_run"].is_null(),
        "no scan yet: {v}"
    );

    let v = common::scan_and_wait(&admin, &ep, &b, "use/").await;
    assert_eq!(v["scan"]["object_count"], 3, "{v}");
    assert_eq!(v["scan"]["logical_bytes"], 4350, "{v}");

    let v = common::scan_and_wait(&admin, &ep, &b, "").await;
    assert_eq!(v["object_count"], 3, "{v}");
    assert_eq!(v["logical_bytes"], 4350, "{v}");
    assert_eq!(v["never_scanned"], false, "{v}");
    assert_eq!(v["scan"]["object_count"], 3, "{v}");
    let (_, all) = json_of(
        admin
            .get(format!("{ep}/_/api/admin/usage"))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let row = all["buckets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["bucket"] == b.as_str())
        .unwrap_or_else(|| panic!("{all}"))
        .clone();
    assert_eq!(row["object_count"], 3, "{row}");
    assert_eq!(row["scan"]["job_id"], v["scan"]["job_id"], "{row}");
    server
        .s3_client()
        .await
        .create_bucket()
        .bucket("never-used")
        .send()
        .await
        .unwrap();
    let v = common::usage_of(&admin, &ep, "never-used", "").await;
    assert_eq!(v["never_scanned"], true, "{v}");
    assert_eq!(v["object_count"], 0, "{v}");

    // The old routes are gone.
    for (method, path) in [
        ("POST", "usage/scan"),
        ("POST", "usage/refresh"),
        ("GET", "deltaspace/savings"),
        ("GET", "diagnostics/scan/status"),
    ] {
        let url = format!("{ep}/_/api/admin/{path}?bucket={b}");
        let r = match method {
            "POST" => admin.post(url),
            _ => admin.get(url),
        };
        let code = r.send().await.unwrap().status();
        assert!(
            code == StatusCode::NOT_FOUND || code == StatusCode::METHOD_NOT_ALLOWED,
            "{method} {path}: {code}"
        );
    }

    // The old-reference migration route is gone.
    let code = admin
        .post(format!("{ep}/_/api/admin/migrate"))
        .json(&json!({ "bucket": b }))
        .send()
        .await
        .unwrap()
        .status();
    assert!(
        code == StatusCode::NOT_FOUND || code == StatusCode::METHOD_NOT_ALLOWED,
        "{code}"
    );
}

// ── External auth ───────────────────────────────────────────────────────

#[tokio::test]
async fn oauth_authorize_reports_an_unreachable_provider_and_crud_errors() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let (code, p) = json_of(
        admin
            .post(format!("{ep}/_/api/admin/ext-auth/providers"))
            .json(&json!({
                "name": "dead-idp", "provider_type": "oidc", "enabled": true,
                "client_id": "c", "client_secret": "s",
                "issuer_url": "https://idp.does-not-exist.invalid",
            }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::CREATED, "{p}");
    let pid = p["id"].as_i64().unwrap();

    let anon = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let resp = anon
        .get(format!("{ep}/_/api/admin/oauth/authorize/dead-idp"))
        .send()
        .await
        .unwrap();
    // A DNS failure can be a resolver blip, so it stays retryable: 503 with
    // Retry-After while the background task retries. The cause goes to the
    // log, not to the visitor.
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(resp.headers().contains_key("retry-after"));
    let body = resp.text().await.unwrap();
    assert!(
        body.contains("Sign-In Not Ready") && body.contains("not ready yet"),
        "{body}"
    );
    assert!(!body.contains("does-not-exist.invalid"), "{body}");
    // An unknown provider: a plain page, never JSON.
    let resp = anon
        .get(format!("{ep}/_/api/admin/oauth/authorize/ghost"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body = resp.text().await.unwrap();
    assert!(body.contains("Sign-In Not Available"), "{body}");

    let provider = json!({ "name": "x" });
    let no_dependants = json!({ "mapping_rules": [], "identities": [] });
    let mapping = json!({ "match_type": "email_exact", "match_field": "email",
                          "match_value": "a@b.c", "group_id": 1 });
    for (method, path, body) in [
        (reqwest::Method::PUT, "providers/999999", &provider),
        (reqwest::Method::DELETE, "providers/999999", &no_dependants),
        (reqwest::Method::PUT, "mappings/999999", &mapping),
        (reqwest::Method::DELETE, "mappings/999999", &mapping),
    ] {
        let code = admin
            .request(method.clone(), format!("{ep}/_/api/admin/ext-auth/{path}"))
            .header("if-match", "*")
            .json(body)
            .send()
            .await
            .unwrap()
            .status();
        assert_eq!(code, StatusCode::NOT_FOUND, "{method} {path}");
    }
    let code = admin
        .delete(format!("{ep}/_/api/admin/ext-auth/providers/{pid}"))
        .header("if-match", "*")
        .send()
        .await
        .unwrap()
        .status();
    assert!(code.is_success(), "delete provider: {code}");
    assert_audited(&admin, &ep, "delete_auth_provider", "dead-idp").await;
}

// ── Browser form POST ───────────────────────────────────────────────────

mod form {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;

    fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
        let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(key).unwrap();
        mac.update(data);
        mac.finalize().into_bytes().to_vec()
    }

    /// Base64 policy and its SigV4 POST signature.
    pub fn sign(policy: &serde_json::Value, secret: &str, date: &str) -> (String, String) {
        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD.encode(policy.to_string());
        let k = hmac(format!("AWS4{secret}").as_bytes(), date.as_bytes());
        let k = hmac(&k, b"us-east-1");
        let k = hmac(&k, b"s3");
        let k = hmac(&k, b"aws4_request");
        (b64.clone(), hex::encode(hmac(&k, b64.as_bytes())))
    }
}

/// A table of policies and forms through the real handler: each refused
/// case answers its S3 error code and stores nothing.
#[tokio::test]
async fn form_post_policy_table() {
    let (ak, sk) = ("FORMKEY", "FORMSECRET0123");
    let server = TestServer::builder().auth(ak, sk).build().await;
    let ep = server.endpoint();
    let bucket = server.bucket().to_string();
    let date = "20260507";
    let amz_date = "20260507T120000Z";
    let credential = format!("{ak}/{date}/us-east-1/s3/aws4_request");
    let base = |extra: Vec<serde_json::Value>| {
        let mut c = vec![
            json!({ "bucket": bucket }),
            json!(["starts-with", "$key", "up/"]),
            json!({ "x-amz-algorithm": "AWS4-HMAC-SHA256" }),
            json!({ "x-amz-credential": credential }),
            json!({ "x-amz-date": amz_date }),
        ];
        c.extend(extra);
        json!({ "expiration": "2099-01-01T00:00:00.000Z", "conditions": c })
    };
    // (name, policy, extra form fields, key, file bytes, expected status, S3 code)
    type Case<'a> = (
        &'a str,
        Value,
        Vec<(&'a str, &'a str)>,
        &'a str,
        usize,
        u16,
        &'a str,
    );
    let cases: Vec<Case> = vec![
        (
            "ok",
            base(vec![json!(["content-length-range", 1, 100])]),
            vec![],
            "up/ok.txt",
            10,
            204,
            "",
        ),
        (
            "too big",
            base(vec![json!(["content-length-range", 1, 5])]),
            vec![],
            "up/big.txt",
            10,
            403,
            "AccessDenied",
        ),
        (
            "key outside",
            base(vec![]),
            vec![],
            "down/x.txt",
            3,
            403,
            "AccessDenied",
        ),
        (
            "expired",
            json!({ "expiration": "2001-01-01T00:00:00.000Z", "conditions": base(vec![])["conditions"] }),
            vec![],
            "up/exp.txt",
            3,
            403,
            "AccessDenied",
        ),
        (
            "bad expiration",
            json!({ "expiration": "soon", "conditions": [] }),
            vec![],
            "up/e.txt",
            3,
            400,
            "InvalidArgument",
        ),
        (
            "no conditions",
            json!({ "expiration": "2099-01-01T00:00:00Z" }),
            vec![],
            "up/n.txt",
            3,
            400,
            "InvalidArgument",
        ),
        (
            "unknown operator",
            base(vec![json!(["gt", "$key", "a"])]),
            vec![],
            "up/o.txt",
            3,
            501,
            "NotImplemented",
        ),
        (
            "unknown condition",
            base(vec![json!({ "tagging": "x" })]),
            vec![],
            "up/t.txt",
            3,
            501,
            "NotImplemented",
        ),
        (
            "public acl",
            base(vec![json!({ "acl": "public-read" })]),
            vec![("acl", "public-read")],
            "up/a.txt",
            3,
            501,
            "NotImplemented",
        ),
        (
            "private acl",
            base(vec![json!({ "acl": "private" })]),
            vec![("acl", "private")],
            "up/p.txt",
            3,
            204,
            "",
        ),
        (
            "acl mismatch",
            base(vec![json!({ "acl": "private" })]),
            vec![("acl", "bucket-owner-read")],
            "up/m.txt",
            3,
            403,
            "AccessDenied",
        ),
        (
            "redirect",
            base(vec![]),
            vec![("success_action_redirect", "https://x")],
            "up/r.txt",
            3,
            501,
            "NotImplemented",
        ),
        (
            "security token",
            base(vec![]),
            vec![("x-amz-security-token", "t")],
            "up/s.txt",
            3,
            501,
            "NotImplemented",
        ),
        (
            "bad range",
            base(vec![json!(["content-length-range", 1])]),
            vec![],
            "up/br.txt",
            3,
            400,
            "InvalidArgument",
        ),
        (
            "eq meta",
            base(vec![json!(["eq", "$x-amz-meta-team", "ops"])]),
            vec![("x-amz-meta-team", "ops")],
            "up/meta.txt",
            3,
            204,
            "",
        ),
        (
            "eq meta wrong",
            base(vec![json!(["eq", "$x-amz-meta-team", "ops"])]),
            vec![("x-amz-meta-team", "dev")],
            "up/mw.txt",
            3,
            403,
            "AccessDenied",
        ),
        (
            "missing field",
            base(vec![json!(["eq", "$x-amz-meta-team", "ops"])]),
            vec![],
            "up/mf.txt",
            3,
            400,
            "InvalidArgument",
        ),
        (
            "unsupported var",
            base(vec![]),
            vec![],
            "up/${uuid}.txt",
            3,
            501,
            "NotImplemented",
        ),
    ];
    let client = reqwest::Client::new();
    let s3 = server.s3_client().await;
    let mut wrong = Vec::new();
    for (name, policy, extra, key, len, want, code) in cases {
        let (b64, sig) = form::sign(&policy, sk, date);
        let mut f = reqwest::multipart::Form::new()
            .text("key", key.to_string())
            .text("policy", b64)
            .text("x-amz-algorithm", "AWS4-HMAC-SHA256")
            .text("x-amz-credential", credential.clone())
            .text("x-amz-date", amz_date)
            .text("x-amz-signature", sig);
        for (k, v) in extra {
            f = f.text(k.to_string(), v.to_string());
        }
        let f = f.part(
            "file",
            reqwest::multipart::Part::bytes(vec![b'x'; len]).file_name("f.txt"),
        );
        let resp = client
            .post(format!("{ep}/{bucket}"))
            .multipart(f)
            .send()
            .await
            .unwrap();
        let got = resp.status().as_u16();
        let body = resp.text().await.unwrap_or_default();
        let stored = s3
            .head_object()
            .bucket(&bucket)
            .key(key)
            .send()
            .await
            .is_ok();
        if got != want || !body.contains(code) || stored != (want == 204) {
            wrong.push(format!(
                "{name}: want {want} {code}, got {got} stored={stored} {body}"
            ));
        }
    }
    assert!(wrong.is_empty(), "form POST table:\n{}", wrong.join("\n"));
}

// ── Event outbox ────────────────────────────────────────────────────────

async fn outbox(admin: &reqwest::Client, ep: &str, query: &str) -> (StatusCode, Value) {
    json_of(
        admin
            .get(format!("{ep}/_/api/admin/event-outbox?{query}"))
            .send()
            .await
            .unwrap(),
    )
    .await
}

/// A CompleteMultipartUpload records the same `ObjectCreated` payload as a
/// PutObject: size, storage type and ETag. The multipart event had no
/// `content_length`.
#[tokio::test]
async fn object_created_payload_is_the_same_for_put_and_multipart() {
    use aws_sdk_s3::types::{CompletedMultipartUpload, CompletedPart};
    let server = TestServer::builder()
        .extra_yaml_section("advanced", common::OUTBOX_READER_YAML)
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let s3 = server.s3_client().await;
    let bucket = server.bucket();
    let body = vec![7u8; 1234];
    let put = s3
        .put_object()
        .bucket(bucket)
        .key("ev/put.dat")
        .body(body.clone().into())
        .send()
        .await
        .unwrap();
    let up = s3
        .create_multipart_upload()
        .bucket(bucket)
        .key("ev/mpu.dat")
        .send()
        .await
        .unwrap();
    let id = up.upload_id().unwrap();
    let part = s3
        .upload_part()
        .bucket(bucket)
        .key("ev/mpu.dat")
        .upload_id(id)
        .part_number(1)
        .body(body.clone().into())
        .send()
        .await
        .unwrap();
    let done = s3
        .complete_multipart_upload()
        .bucket(bucket)
        .key("ev/mpu.dat")
        .upload_id(id)
        .multipart_upload(
            CompletedMultipartUpload::builder()
                .parts(
                    CompletedPart::builder()
                        .part_number(1)
                        .e_tag(part.e_tag().unwrap())
                        .build(),
                )
                .build(),
        )
        .send()
        .await
        .unwrap();
    let v = common::wait_for_outbox(&admin, &ep, |rows| {
        ["ev/put.dat", "ev/mpu.dat"].iter().all(|k| {
            rows.iter()
                .any(|r| r["kind"] == "ObjectCreated" && r["key"] == *k)
        })
    })
    .await;
    let rows = v["rows"].as_array().expect("outbox rows");
    for (key, etag) in [
        ("ev/put.dat", put.e_tag().unwrap()),
        ("ev/mpu.dat", done.e_tag().unwrap()),
    ] {
        let row = rows
            .iter()
            .find(|r| r["kind"] == "ObjectCreated" && r["key"] == key)
            .unwrap_or_else(|| panic!("no ObjectCreated for {key}: {v}"));
        let p = &row["payload"];
        assert_eq!(p["content_length"], 1234, "{key}: {p}");
        assert_eq!(p["etag"], etag, "{key}: {p}");
        assert_eq!(p["storage_type"], "passthrough", "{key}: {p}");
    }
}

/// P4.2: with nothing reading the outbox (the default: no delivery, no
/// replication) a write records no event. Once delivery is on, the next
/// write does. The writer appends in order, so when "on.txt" is in, an
/// event of "off.txt" would be in too.
#[tokio::test]
async fn object_events_are_recorded_only_while_something_reads_them() {
    let server = TestServer::builder().build().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let http = server.http();
    let bucket = server.bucket();
    common::put_object(&http, &ep, bucket, "off.txt", b"x".to_vec(), "text/plain").await;
    let r = admin
        .put(format!("{ep}/_/api/admin/config/section/advanced"))
        .json(&serde_json::json!({
            "event_delivery": {
                "enabled": true,
                "allow_local": true,
                "destinations": [
                    { "name": "never", "type": "webhook", "url": "http://127.0.0.1:9/never" }
                ],
                "tick_interval": "1h"
            }
        }))
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success(), "{}", r.text().await.unwrap());
    common::put_object(&http, &ep, bucket, "on.txt", b"x".to_vec(), "text/plain").await;
    let v = common::wait_for_outbox(&admin, &ep, |rows| {
        rows.iter().any(|r| r["key"] == "on.txt")
    })
    .await;
    let rows = v["rows"].as_array().unwrap();
    assert!(
        rows.iter().all(|r| r["key"] != "off.txt"),
        "an event was recorded with no reader: {v}"
    );
}

/// Two webhook endpoints that fail at once (one refused by the SSRF guard,
/// one unresolvable), one attempt each: every event ends `failed` with a
/// per-endpoint view, is requeued, fails again, and is purged.
/// An event that no destination selects is consumed, not sent: its own status, not `delivered`.
#[tokio::test]
async fn an_event_no_destination_selects_is_not_sent() {
    let server = TestServer::builder()
        .extra_yaml_section(
            "advanced",
            "event_delivery:\n  enabled: true\n  destinations:\n    - name: hook\n      type: webhook\n      url: \"https://hooks.dgp-test.invalid/in\"\n      select:\n        exclude: [\"**/*.zip\"]\n  tick_interval: 1s\n",
        )
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let http = server.http();
    common::put_object(
        &http,
        &ep,
        server.bucket(),
        "ev/b.zip",
        b"x".to_vec(),
        "application/zip",
    )
    .await;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let v = loop {
        let (_, v) = outbox(&admin, &ep, "limit=100").await;
        if v["counts"]["not_sent"].as_i64() == Some(1) {
            break v;
        }
        assert!(std::time::Instant::now() < deadline, "never settled: {v}");
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    };
    assert_eq!(v["counts"]["delivered"], 0, "{v}");
    assert_eq!(v["rows"][0]["status"], "not_sent", "{v}");
    assert!(v["rows"][0]["deliveries"].as_array().unwrap().is_empty());
    let (code, only) = outbox(&admin, &ep, "status=not_sent").await;
    assert_eq!(code, StatusCode::OK, "{only}");
    assert_eq!(only["total"], 1, "{only}");
    let (_, delivered) = outbox(&admin, &ep, "status=delivered").await;
    assert_eq!(delivered["total"], 0, "{delivered}");
}

#[tokio::test]
async fn event_outbox_list_filters_requeue_and_purge() {
    let server = TestServer::builder()
        .extra_yaml_section("advanced", 
            "event_delivery:\n  enabled: true\n  destinations:\n    - name: remote\n      type: webhook\n      url: \"https://hooks.dgp-test.invalid/in?token=s3cr3t-token\"\n    - name: local\n      type: webhook\n      url: \"http://127.0.0.1:9/local\"\n  tick_interval: 1s\n  max_attempts: 1\n  retry_base: 1s\n",
        )
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let http = server.http();
    for k in ["ev/a.txt", "ev/b.txt", "ev/c.txt"] {
        common::put_object(&http, &ep, server.bucket(), k, b"x".to_vec(), "text/plain").await;
    }

    let wait_failed = |want: i64| {
        let admin = admin.clone();
        let ep = ep.clone();
        async move {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            loop {
                let (_, v) = outbox(&admin, &ep, "limit=100").await;
                if v["counts"]["failed"].as_i64() == Some(want) {
                    return v;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "rows never failed: {v}"
                );
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        }
    };
    let v = wait_failed(3).await;
    assert_eq!(v["delivery_enabled"], true);
    assert_eq!(v["delivery_active"], true);
    assert_eq!(v["total"], 3, "{v}");
    // allow_local is off: the http:// receiver is named, its URL is not.
    assert_eq!(v["needs_allow_local"], serde_json::json!(["local"]), "{v}");

    // Filters, sort, pagination and the per-endpoint view.
    let (code, page) = outbox(
        &admin,
        &ep,
        "status=failed&sort=key&order=asc&limit=1&offset=1",
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{page}");
    assert_eq!(page["rows"].as_array().unwrap().len(), 1);
    assert_eq!(page["total"], 3);
    let row = &page["rows"][0];
    assert_eq!(row["key"], "ev/b.txt", "sorted by key, second row: {row}");
    assert_eq!(row["status"], "failed");
    let deliveries = row["deliveries"].as_array().unwrap();
    assert_eq!(deliveries.len(), 2, "one view per endpoint: {row}");
    for d in deliveries {
        assert_eq!(d["status"], "failed", "{d}");
        assert!(d["attempts"].as_i64().unwrap() >= 1, "{d}");
        assert!(!d["last_error"].as_str().unwrap_or("").is_empty(), "{d}");
        let label = d["label"].as_str().unwrap_or("");
        assert!(["webhook remote", "webhook local"].contains(&label), "{d}");
        let error = d["last_error"].as_str().unwrap_or("");
        assert!(
            error.trim_start_matches("[permanent] ").starts_with(label),
            "{d}"
        );
        for part in ["s3cr3t-token", "dgp-test.invalid", "127.0.0.1"] {
            assert!(
                !error.contains(part),
                "no part of the URL in the error: {d}"
            );
        }
    }
    let (_, delivered) = outbox(&admin, &ep, "status=delivered").await;
    assert!(delivered["rows"].as_array().unwrap().is_empty());
    for bad in ["status=bogus", "sort=bogus", "order=sideways"] {
        let (code, v) = outbox(&admin, &ep, bad).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{bad}: {v}");
    }

    // Requeue one: it becomes claimable and fails again. The row's attempts start
    // again at 0; the count of each endpoint grows, which shows the retry.
    let id = row["id"].as_i64().unwrap();
    let attempts = row["attempts"].as_i64().unwrap();
    let posts = |r: &Value| -> i64 {
        let list = r["deliveries"].as_array().unwrap();
        list.iter().map(|d| d["attempts"].as_i64().unwrap()).sum()
    };
    let posts_before = posts(row);
    let (code, v) = json_of(
        admin
            .post(format!("{ep}/_/api/admin/event-outbox/{id}/requeue"))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["requeued"], 1);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let (_, v) = outbox(&admin, &ep, "limit=100").await;
        let r = v["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .unwrap()
            .clone();
        if r["status"] == "failed" && posts(&r) > posts_before {
            assert_eq!(r["attempts"], attempts, "a full set of attempts again: {r}");
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "requeued row never retried: {r}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    let (code, _) = json_of(
        admin
            .post(format!("{ep}/_/api/admin/event-outbox/999999/requeue"))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        code,
        StatusCode::NOT_FOUND,
        "a missing row is gone, not conflicting"
    );

    // Requeue many.
    let many = |ids: Value| {
        admin
            .post(format!("{ep}/_/api/admin/event-outbox/requeue"))
            .json(&json!({ "ids": ids }))
            .send()
    };
    let (code, v) = json_of(many(json!([])).await.unwrap()).await;
    assert_eq!((code, v["requeued"].as_i64()), (StatusCode::OK, Some(0)));
    let too_many: Vec<i64> = (1..=501).collect();
    let (code, _) = json_of(many(json!(too_many)).await.unwrap()).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    wait_failed(3).await;
    let ids: Vec<i64> = outbox(&admin, &ep, "limit=100").await.1["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_i64().unwrap())
        .collect();
    let (code, v) = json_of(many(json!(ids)).await.unwrap()).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert!(v["requeued"].as_i64().unwrap() >= 1, "{v}");

    // Purge: no replication rules, so failed rows are purgeable.
    wait_failed(3).await;
    let (code, v) = json_of(
        admin
            .post(format!("{ep}/_/api/admin/event-outbox/purge-failed"))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["purged"], 3, "{v}");
    let (_, after) = outbox(&admin, &ep, "limit=100").await;
    assert_eq!(after["total"], 0, "{after}");
    assert_audited(&admin, &ep, "event_outbox_purge_failed", "").await;
}

/// Only `oidc` exists. Another type was saved and then silently skipped by
/// the provider map, so its sign-in button never worked. Create and update
/// refuse it with 422 and name `oidc`; nothing is written.
#[tokio::test]
async fn a_provider_type_other_than_oidc_is_refused() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let base = json!({
        "name": "corp", "provider_type": "google", "enabled": true,
        "client_id": "c", "client_secret": "s",
        "issuer_url": "https://accounts.google.com",
    });
    let (code, body) = json_of(
        admin
            .post(format!("{ep}/_/api/admin/ext-auth/providers"))
            .json(&base)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body.to_string().contains("'oidc'"), "{body}");
    let (_, list) = json_of(
        admin
            .get(format!("{ep}/_/api/admin/ext-auth/providers"))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(list.as_array().map(Vec::len), Some(0), "{list}");

    let mut ok = base.clone();
    ok["provider_type"] = json!("oidc");
    let (code, p) = json_of(
        admin
            .post(format!("{ep}/_/api/admin/ext-auth/providers"))
            .json(&ok)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::CREATED, "{p}");
    let (code, body) = json_of(
        admin
            .put(format!("{ep}/_/api/admin/ext-auth/providers/{}", p["id"]))
            .header("if-match", "*")
            .json(&json!({ "provider_type": "okta" }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body.to_string().contains("'oidc'"), "{body}");
}

// ── Error body shapes ───────────────────────────────────────────────────

/// What a client reads from an admin error. Every admin error is JSON
/// `{error: <code>, message}`; the other variants catch a regression.
#[derive(Debug, PartialEq)]
enum ErrorBody {
    /// Status only: no body and no content type.
    Empty,
    /// `text/plain` with this text.
    Text(String),
    /// `application/json` with this value.
    Json(Value),
}

async fn error_body(resp: reqwest::Response) -> (StatusCode, ErrorBody) {
    let status = resp.status();
    let ct = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .map(|v| v.to_str().unwrap().to_string());
    let text = resp.text().await.unwrap();
    let body = match ct.as_deref() {
        None => {
            assert!(text.is_empty(), "a body without a content type: {text:?}");
            ErrorBody::Empty
        }
        Some(ct) if ct.starts_with("text/plain") => ErrorBody::Text(text),
        Some(ct) if ct.starts_with("application/json") => {
            ErrorBody::Json(serde_json::from_str(&text).unwrap())
        }
        Some(ct) => panic!("unexpected content type {ct}: {text}"),
    };
    (status, body)
}

/// One error of each admin module, pinned by status, content type and
/// body: every module answers the one admin error body.
#[tokio::test]
async fn admin_error_bodies_keep_their_shape() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let api = |p: &str| format!("{ep}/_/api/admin{p}");
    let err =
        |code: &str, message: &str| ErrorBody::Json(json!({ "error": code, "message": message }));
    let gone = |entity: &str, noun: &str| {
        ErrorBody::Json(json!({
            "error": "not_found",
            "message": format!("This {noun} no longer exists."),
            "entity": entity,
        }))
    };

    // Set-up for the conflict cases.
    for _ in 0..2 {
        admin
            .post(api("/groups"))
            .json(&json!({ "name": "shape-dup" }))
            .send()
            .await
            .unwrap();
    }
    for _ in 0..2 {
        admin
            .post(api("/users"))
            .json(&json!({ "name": "shape-dup-user", "permissions": [] }))
            .send()
            .await
            .unwrap();
    }

    let cases: Vec<(&str, reqwest::RequestBuilder, StatusCode, ErrorBody)> =
        vec![
        (
            "group duplicate",
            admin
                .post(api("/groups"))
                .json(&json!({ "name": "shape-dup" })),
            StatusCode::CONFLICT,
            err("conflict", "A group with this name exists."),
        ),
        (
            "user duplicate",
            admin
                .post(api("/users"))
                .json(&json!({ "name": "shape-dup-user", "permissions": [] })),
            StatusCode::CONFLICT,
            err("conflict", "A user with this name exists."),
        ),
        (
            "group blank name",
            admin.post(api("/groups")).json(&json!({ "name": "" })),
            StatusCode::BAD_REQUEST,
            err("invalid_request", "Group name cannot be blank."),
        ),
        (
            "group name with a space",
            admin
                .post(api("/groups"))
                .json(&json!({ "name": "qa group with spaces!" })),
            StatusCode::BAD_REQUEST,
            err(
                "invalid_request",
                "Group name can contain only letters, digits and these characters: - _ . , + = @.",
            ),
        ),
        (
            "user missing",
            admin
                .put(api("/users/999999"))
                .header("if-match", "*")
                .json(&json!({ "name": "x" })),
            StatusCode::NOT_FOUND,
            gone("user", "user"),
        ),
        (
            "user reserved name",
            admin
                .post(api("/users"))
                .json(&json!({ "name": "$x", "permissions": [] })),
            StatusCode::BAD_REQUEST,
            err("invalid_request", "User name cannot start with '$'."),
        ),
        (
            "user name with a space",
            admin
                .post(api("/users"))
                .json(&json!({ "name": "a b", "permissions": [] })),
            StatusCode::BAD_REQUEST,
            err(
                "invalid_request",
                "User name can contain only letters, digits and these characters: - _ . , + = @.",
            ),
        ),
        (
            "mapping missing",
            admin
                .delete(api("/ext-auth/mappings/999999"))
                .header("if-match", "*"),
            StatusCode::NOT_FOUND,
            gone("mapping_rule", "mapping rule"),
        ),
        (
            "provider test missing",
            admin.post(api("/ext-auth/providers/999999/test")),
            StatusCode::NOT_FOUND,
            gone("provider", "provider"),
        ),
        (
            "outbox bad status",
            admin.get(api("/event-outbox?status=bogus")),
            StatusCode::BAD_REQUEST,
            err("invalid_request", "Unknown outbox status: bogus."),
        ),
        (
            "outbox requeue missing",
            admin.post(api("/event-outbox/999999/requeue")),
            StatusCode::NOT_FOUND,
            gone("event", "event"),
        ),
        (
            "job id unknown",
            admin.post(api("/jobs/nope:x/pause")),
            StatusCode::NOT_FOUND,
            gone("job", "job"),
        ),
        (
            "job action unknown",
            admin.post(api("/jobs/replication:x/bogus")),
            StatusCode::NOT_FOUND,
            err("not_found", "Unknown action 'bogus'."),
        ),
        (
            "replication rule missing",
            admin.post(api("/jobs/replication:missing/pause")),
            StatusCode::NOT_FOUND,
            gone("rule", "rule"),
        ),
        (
            "lifecycle rule missing",
            admin.post(api("/jobs/lifecycle:missing/run-now")),
            StatusCode::NOT_FOUND,
            gone("rule", "rule"),
        ),
        (
            "maintenance runs of a bad id",
            admin.get(api("/jobs/maintenance:abc/runs")),
            StatusCode::NOT_FOUND,
            gone("job", "job"),
        ),
        (
            "reencrypt without buckets",
            admin.post(api("/jobs")).json(
                &serde_json::json!({ "kind": "reencrypt", "params": json!({ "buckets": [] }) }),
            ),
            StatusCode::BAD_REQUEST,
            err("invalid_request", "No buckets given."),
        ),
        (
            "backend missing",
            admin.post(api("/backends/nope/probe")),
            StatusCode::NOT_FOUND,
            gone("backend", "backend"),
        ),
        (
            "copy without items",
            admin
                .post(api("/jobs"))
                .json(&serde_json::json!({ "kind": "copy", "params": json!({
                "source_bucket": "src", "dest_bucket": "dst", "items": []
            }) })),
            StatusCode::BAD_REQUEST,
            err("invalid_request", "No items to copy."),
        ),
        (
            "revoke-user without identity",
            admin.post(api("/sessions/revoke-user")).json(&json!({})),
            StatusCode::BAD_REQUEST,
            err("invalid_request", "Identity (or access_key_id) is required."),
        ),
        (
            "session missing",
            admin.delete(api("/sessions/nope")),
            StatusCode::NOT_FOUND,
            gone("session", "session"),
        ),
    ];
    let mut wrong = Vec::new();
    for (what, req, status, body) in cases {
        let got = error_body(req.send().await.unwrap()).await;
        if got != (status, body) {
            wrong.push(format!("{what}: got {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// THE class test of a missing item: every admin route that acts on one answers 404 `not_found` with
/// its `entity` and "This <noun> no longer exists.", and every entity has a route in the table.
#[tokio::test]
async fn every_admin_route_that_acts_on_a_missing_item_answers_gone() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let api = |p: &str| format!("{ep}/_/api/admin{p}");
    const NO: i64 = 999_999;
    let user = create_user(&admin, &ep, "gone-user", json!([])).await;
    let uid = user["id"].as_i64().unwrap();
    let gid = {
        let r = admin
            .post(api("/groups"))
            .json(&json!({ "name": "gone-group" }))
            .send()
            .await
            .unwrap();
        r.json::<Value>().await.unwrap()["id"].as_i64().unwrap()
    };
    let star = |b: reqwest::RequestBuilder| b.header("if-match", "*");
    // (what, entity, request)
    let table: Vec<(&str, &str, reqwest::RequestBuilder)> = vec![
        (
            "update user",
            "user",
            star(admin.put(api(&format!("/users/{NO}")))).json(&json!({ "name": "x" })),
        ),
        (
            "delete user",
            "user",
            star(admin.delete(api(&format!("/users/{NO}")))),
        ),
        (
            "rotate keys",
            "user",
            star(admin.post(api(&format!("/users/{NO}/rotate-keys")))),
        ),
        (
            "clone user",
            "user",
            star(admin.post(api(&format!("/users/{NO}/clone")))).json(&json!({})),
        ),
        (
            "enable users",
            "user",
            admin.patch(api("/users")).json(
                &json!({ "users": [{ "id": NO, "version": "0".repeat(32) }], "enabled": true }),
            ),
        ),
        (
            "add a missing member",
            "user",
            star(admin.post(api(&format!("/groups/{gid}/members"))))
                .json(&json!({ "user_id": NO })),
        ),
        (
            "update group",
            "group",
            star(admin.put(api(&format!("/groups/{NO}")))).json(&json!({ "description": "x" })),
        ),
        (
            "delete group",
            "group",
            star(admin.delete(api(&format!("/groups/{NO}")))),
        ),
        (
            "clone group",
            "group",
            star(admin.post(api(&format!("/groups/{NO}/clone")))).json(&json!({})),
        ),
        (
            "add a member to a missing group",
            "group",
            star(admin.post(api(&format!("/groups/{NO}/members"))))
                .json(&json!({ "user_id": uid })),
        ),
        (
            "update provider",
            "provider",
            star(admin.put(api(&format!("/ext-auth/providers/{NO}"))))
                .json(&json!({ "enabled": false })),
        ),
        (
            "delete provider",
            "provider",
            star(admin.delete(api(&format!("/ext-auth/providers/{NO}")))),
        ),
        (
            "test provider",
            "provider",
            admin.post(api(&format!("/ext-auth/providers/{NO}/test"))),
        ),
        (
            "update mapping rule",
            "mapping_rule",
            star(admin.put(api(&format!("/ext-auth/mappings/{NO}"))))
                .json(&json!({ "priority": 1 })),
        ),
        (
            "delete mapping rule",
            "mapping_rule",
            star(admin.delete(api(&format!("/ext-auth/mappings/{NO}")))),
        ),
        (
            "revoke session",
            "session",
            admin.delete(api("/sessions/nope")),
        ),
        (
            "delete backend",
            "backend",
            admin.delete(api("/backends/nope")),
        ),
        (
            "probe backend",
            "backend",
            admin.post(api("/backends/nope/probe")),
        ),
        (
            "probe capability",
            "backend",
            admin.post(api("/backends/nope/capability-probe")),
        ),
        (
            "job of a bad id",
            "job",
            admin.get(api("/jobs/maintenance:abc")),
        ),
        (
            "job runs of an unknown job",
            "job",
            admin.get(api(&format!("/jobs/maintenance:{NO}/runs"))),
        ),
        (
            "cancel an unknown job",
            "job",
            admin.post(api(&format!("/jobs/maintenance:{NO}/cancel"))),
        ),
        (
            "delete an unknown job",
            "job",
            admin.post(api(&format!("/jobs/maintenance:{NO}/delete"))),
        ),
        (
            "bulk job",
            "job",
            admin.get(api(&format!("/objects/jobs/{NO}"))),
        ),
        (
            "pause a replication rule",
            "rule",
            admin.post(api("/jobs/replication:missing/pause")),
        ),
        (
            "resume a replication rule",
            "rule",
            admin.post(api("/jobs/replication:missing/resume")),
        ),
        (
            "run a replication rule",
            "rule",
            admin.post(api("/jobs/replication:missing/run-now")),
        ),
        (
            "run a lifecycle rule",
            "rule",
            admin.post(api("/jobs/lifecycle:missing/run-now")),
        ),
        (
            "preview a lifecycle rule",
            "rule",
            admin.get(api("/jobs/lifecycle:missing/preview")),
        ),
        (
            "usage of a missing bucket",
            "bucket",
            admin.get(api("/usage/ghostbucket")),
        ),
        (
            "requeue an event",
            "event",
            admin.post(api(&format!("/event-outbox/{NO}/requeue"))),
        ),
        (
            "test a destination",
            "destination",
            admin
                .post(api("/event-delivery/test"))
                .json(&json!({ "destination": "nope" })),
        ),
        (
            "restore a kept-aside change",
            "held_row",
            admin.post(api("/iam/held/groups:nope/restore")),
        ),
        (
            "discard a kept-aside change",
            "held_row",
            admin.delete(api("/iam/held/groups:nope")),
        ),
    ];
    let mut covered = std::collections::BTreeSet::new();
    let mut wrong = Vec::new();
    for (what, entity, req) in table {
        covered.insert(entity);
        let got = error_body(req.send().await.unwrap()).await;
        let noun = deltaglider_proxy::admin_entity::AdminEntity::ALL
            .iter()
            .find(|e| e.slug() == entity)
            .expect("a known entity")
            .noun();
        let want = ErrorBody::Json(json!({
            "error": "not_found",
            "message": format!("This {noun} no longer exists."),
            "entity": entity,
        }));
        if got != (StatusCode::NOT_FOUND, want) {
            wrong.push(format!("{what}: got {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // Every entity of the server table has a route here (the external identity has no route).
    for e in deltaglider_proxy::admin_entity::AdminEntity::ALL {
        let slug = e.slug();
        assert!(
            covered.contains(slug) || slug == "external_identity",
            "no route in the table for {slug}"
        );
    }
}

/// The session gates' error bodies: the SPA signs in again on a 401, or a
/// 403 whose code is `admin_session_required`.
#[tokio::test]
async fn session_gate_error_bodies_keep_their_shape() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let api = |p: &str| format!("{ep}/_/api/admin{p}");
    let reader = create_user(
        &admin,
        &ep,
        "gate-reader",
        json!([{ "actions": ["read", "list"], "resources": ["*"] }]),
    )
    .await;
    let unauthorized = || {
        ErrorBody::Json(json!({
            "error": "unauthorized",
            "message": "Sign in to use the admin API.",
        }))
    };

    let anon = reqwest::Client::builder().no_proxy().build().unwrap();
    for (what, req) in [
        ("admin gui gate", anon.get(api("/users"))),
        ("session gate", anon.get(api("/jobs/bucket/releases"))),
        (
            "bulk gate",
            anon.post(api("/jobs"))
                .json(&serde_json::json!({ "kind": "delete", "params": json!({}) })),
        ),
    ] {
        let got = error_body(req.send().await.unwrap()).await;
        assert_eq!(got, (StatusCode::UNAUTHORIZED, unauthorized()), "{what}");
    }

    let lift = reqwest::Client::builder()
        .cookie_store(true)
        .no_proxy()
        .build()
        .unwrap();
    let resp = lift
        .post(api("/session/browser-connect"))
        .json(&json!({
            "access_key_id": reader["access_key_id"],
            "secret_access_key": reader["secret_access_key"],
            "endpoint": ep, "bucket": "", "region": "us-east-1",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let got = error_body(lift.get(api("/config")).send().await.unwrap()).await;
    assert_eq!(
        got,
        (
            StatusCode::FORBIDDEN,
            ErrorBody::Json(json!({
                "error": "admin_session_required",
                "message": "This session can use only the object browser; sign in as an admin to use the admin API.",
            }))
        )
    );
    let cleared = lift
        .delete(api("/session/s3-credentials"))
        .send()
        .await
        .unwrap();
    assert_eq!(cleared.status(), StatusCode::OK);
    // No stored keys is an expected answer, not an error: 204, no body.
    let none = lift
        .get(api("/session/s3-credentials"))
        .send()
        .await
        .unwrap();
    assert_eq!(none.status(), StatusCode::NO_CONTENT);
    assert!(none.bytes().await.unwrap().is_empty());
}

/// B042: "create bucket here" on a bucket that already exists on another
/// backend must not re-route it (its objects would vanish for clients).
#[tokio::test]
async fn creating_an_existing_bucket_on_another_backend_is_refused() {
    let (a, b) = (crate::common::data_dir(), crate::common::data_dir());
    let yaml = format!(
        "backends:\n  - name: hetzner-fsn1\n    type: filesystem\n    path: \"{}\"\n  - name: local-disk\n    type: filesystem\n    path: \"{}\"\ndefault_backend: hetzner-fsn1\n",
        a.path().display(),
        b.path().display()
    );
    let server = TestServer::builder()
        .extra_yaml_storage_section(&yaml)
        .build()
        .await;
    let ep = server.endpoint();
    let http = server.http();
    let admin = admin_http_client(&ep).await;
    http.put(format!("{ep}/releases")).send().await.unwrap();
    let r = http
        .put(format!("{ep}/releases/a.txt"))
        .body(b"keep".to_vec())
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success());

    let r = admin
        .post(format!("{ep}/_/api/admin/buckets"))
        .json(&json!({ "name": "releases", "backend_name": "local-disk" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 409, "an existing bucket was re-routed");
    let got = http
        .get(format!("{ep}/releases/a.txt"))
        .send()
        .await
        .unwrap();
    assert_eq!(got.status().as_u16(), 200, "the bucket's objects vanished");
}

// ── One job by id ───────────────────────────────────────────────────────

/// `GET /jobs/:id` answers for a rule and for a one-off, so a deep link to a
/// one-off that the list no longer carries still opens it.
#[tokio::test]
async fn one_job_reads_by_id() {
    let server = TestServer::builder()
        .extra_yaml_storage_section(
            "lifecycle:\n  enabled: false\n  rules:\n    - name: expire-downloads\n      enabled: true\n      bucket: downloads\n      prefix: \"\"\n      expire_after: \"30d\"\n",
        )
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let get = |id: &str| admin.get(format!("{ep}/_/api/admin/jobs/{id}")).send();

    let (code, rule) = json_of(get("lifecycle:expire-downloads").await.unwrap()).await;
    assert_eq!(code, StatusCode::OK, "{rule}");
    assert_eq!(rule["kind"], "lifecycle", "{rule}");
    assert_eq!(rule["scope"]["bucket"], "downloads", "{rule}");

    let (code, started) = json_of(
        admin
            .post(format!("{ep}/_/api/admin/jobs"))
            .json(&serde_json::json!({ "kind": "backfill-metadata", "params": json!({ "buckets": [server.bucket()] }) }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{started}");
    let job_id = started["started"][0]["job_id"].as_i64().expect("job id");
    let (code, job) = json_of(get(&format!("maintenance:{job_id}")).await.unwrap()).await;
    assert_eq!(code, StatusCode::OK, "{job}");
    assert_eq!(job["id"], format!("maintenance:{job_id}"), "{job}");
    assert_eq!(job["kind"], "backfill-metadata", "{job}");
    assert_eq!(job["trigger"], "oneoff", "{job}");

    for missing in [
        "maintenance:999999",
        "lifecycle:nope",
        "maintenance:x",
        "nocolon",
    ] {
        let code = get(missing).await.unwrap().status();
        assert_eq!(code, StatusCode::NOT_FOUND, "{missing}");
    }
}

/// A misspelled query parameter is a 400 that names it: `iam_mode=merge` never
/// restores with the default `replace`, and `runid` never stops another run.
#[tokio::test]
async fn a_misspelled_query_parameter_is_refused() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let zip = admin
        .get(format!("{ep}/_/api/admin/backup"))
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let restore = admin
        .post(format!("{ep}/_/api/admin/backup?mode=full&iam_mode=merge"))
        .header("content-type", "application/zip")
        .body(zip)
        .send()
        .await
        .unwrap();
    assert_eq!(restore.status(), StatusCode::BAD_REQUEST);
    let body: serde_json::Value = restore.json().await.unwrap();
    assert_eq!(
        body["message"], "The query parameter \"iam_mode\" is not known here.",
        "{body}"
    );
    let kill = admin
        .post(format!("{ep}/_/api/admin/jobs/maintenance:1/kill?runid=3"))
        .send()
        .await
        .unwrap();
    assert_eq!(kill.status(), StatusCode::BAD_REQUEST);
    let body: serde_json::Value = kill.json().await.unwrap();
    assert_eq!(
        body["message"], "The query parameter \"runid\" is not known here.",
        "{body}"
    );
}

/// An optional body sent without `Content-Type: application/json` is 415 on
/// every route that takes one: rotate-keys never swaps the chosen keys for
/// random ones, and the current key stays.
#[tokio::test]
async fn an_optional_body_without_a_json_content_type_is_refused() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let u = create_user(&admin, &ep, "ct-user", admin_perms()).await;
    let id = u["id"].as_i64().unwrap();
    let (ak, sk) = (
        u["access_key_id"].as_str().unwrap().to_string(),
        u["secret_access_key"].as_str().unwrap().to_string(),
    );
    let chosen = r#"{"access_key_id":"CHOSENKEY0000001","secret_access_key":"chosen-secret-0001"}"#;
    for (path, body) in [
        (format!("users/{id}/rotate-keys"), chosen),
        (format!("users/{id}/clone"), r#"{"name":"ct-copy"}"#),
    ] {
        let r = admin
            .post(format!("{ep}/_/api/admin/{path}"))
            .header("if-match", "*")
            .body(body)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE, "{path}");
    }
    assert_eq!(
        s3_status(&server, &ak, &sk).await,
        200,
        "the current key stays"
    );
}

/// A backup restore that brings back another admin password ends the other
/// sessions of the bootstrap password. The session that restores stays.
#[tokio::test]
async fn backup_restore_of_another_password_ends_the_other_sessions() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let zip = admin
        .get(format!("{ep}/_/api/admin/backup"))
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    // Rotate to P2: the backup now holds the old hash.
    let p2 = "a-new-strong-password-1";
    let r = admin
        .put(format!("{ep}/_/api/admin/password"))
        .json(&json!({ "current_password": common::TEST_BOOTSTRAP_PASSWORD, "new_password": p2 }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let second = admin_http_client_with_password(&ep, p2).await;
    assert!(session_valid(&second, &ep).await);
    let restore = admin
        .post(format!("{ep}/_/api/admin/backup?mode=full"))
        .header("content-type", "application/zip")
        .body(zip)
        .send()
        .await
        .unwrap();
    assert_eq!(
        restore.status(),
        StatusCode::OK,
        "{:?}",
        restore.text().await
    );
    let cfg = second
        .get(format!("{ep}/_/api/admin/config"))
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(cfg, StatusCode::UNAUTHORIZED, "the other session must end");
    // The acting session stays: it chose the restore.
    assert!(session_valid(&admin, &ep).await);
}

/// The running `listen_addr` and the pending-restart list of the admin config view.
async fn bind_view(admin: &reqwest::Client, ep: &str) -> (String, Value) {
    let v: Value = admin
        .get(format!("{ep}/_/api/admin/config"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    (
        v["listen_addr"].as_str().unwrap().to_string(),
        v["restart_pending"].clone(),
    )
}

/// A backup of this node with another `listen_addr`, as another node would make it.
async fn backup_with_other_listen_addr(
    admin: &reqwest::Client,
    ep: &str,
    other: &str,
) -> (Vec<u8>, String) {
    let (own, _) = bind_view(admin, ep).await;
    let zip = admin
        .get(format!("{ep}/_/api/admin/backup"))
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let edited = common::edited_backup(&zip, |name, bytes| {
        if name != "config.yaml" {
            return bytes;
        }
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains(&own), "the backup names {own}: {text}");
        text.replace(&own, other).into_bytes()
    });
    (edited, own)
}

/// R35-1: a restore keeps the bind settings of this node. The listen address of
/// the backup would stop the node at its next start ("Address already in use").
#[tokio::test]
async fn restore_keeps_the_listen_address_of_this_node() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let (zip, own) = backup_with_other_listen_addr(&admin, &ep, "127.0.0.1:59981").await;
    let resp =
        common::restore_confirmed(&admin, &format!("{ep}/_/api/admin/backup?mode=full"), zip).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = resp.json().await.unwrap();
    let (after, pending) = bind_view(&admin, &ep).await;
    assert_eq!(after, own, "the node keeps its own listen address");
    assert_eq!(pending, json!([]), "nothing waits for a restart");
    let kept = body["node_settings"].to_string();
    assert!(
        kept.contains("listen address") && kept.contains(&own) && kept.contains("127.0.0.1:59981"),
        "the result says what was kept and what the backup had: {body}"
    );
    assert!(
        !body["warnings"].to_string().contains("restart required"),
        "{body}"
    );
}

/// R36-4: a backup with a config section that this proxy does not know is refused in
/// plain words that name both versions.
#[tokio::test]
async fn restore_of_a_backup_with_an_unknown_section_names_both_versions() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let zip = admin
        .get(format!("{ep}/_/api/admin/backup"))
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let newer = common::edited_backup(&zip, |name, bytes| match name {
        "config.yaml" => {
            let mut text = String::from_utf8(bytes).unwrap();
            text.push_str("\nfuture_section:\n  on: true\n");
            text.into_bytes()
        }
        "manifest.json" => {
            let mut m: Value = serde_json::from_slice(&bytes).unwrap();
            m["server_version"] = json!("9.9.0");
            serde_json::to_vec(&m).unwrap()
        }
        _ => bytes,
    });
    let resp = admin
        .post(format!("{ep}/_/api/admin/backup"))
        .header("content-type", "application/zip")
        .body(newer)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let text = resp.text().await.unwrap();
    assert!(text.contains("future_section"), "{text}");
    assert!(text.contains("9.9.0"), "the version of the backup: {text}");
    assert!(
        text.contains(env!("CARGO_PKG_VERSION")),
        "the version of this proxy: {text}"
    );
    assert!(!text.contains("hydration"), "{text}");
}

/// R36-5: the result names only the parts that the restore applied.
#[tokio::test]
async fn restore_result_names_only_the_parts_that_it_applied() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let zip = admin
        .get(format!("{ep}/_/api/admin/backup"))
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap()
        .to_vec();
    let restore = |query: &'static str, zip: Vec<u8>| {
        let admin = admin.clone();
        let ep = ep.clone();
        async move {
            let resp =
                common::restore_confirmed(&admin, &format!("{ep}/_/api/admin/backup{query}"), zip)
                    .await;
            assert_eq!(resp.status(), StatusCode::OK);
            resp.json::<Value>().await.unwrap()["restored"].clone()
        }
    };
    let all = json!({ "config": true, "secrets": true, "users": true });
    assert_eq!(restore("?mode=full", zip.clone()).await, all);
    assert_eq!(
        restore("?mode=config-only", zip.clone()).await,
        json!({ "config": true, "secrets": true, "users": false })
    );
    assert_eq!(
        restore("?mode=iam-only", zip.clone()).await,
        json!({ "config": false, "secrets": false, "users": true })
    );
    let older = common::backup_without(&common::backup_without(&zip, "secrets.json"), "iam.json");
    assert_eq!(
        restore("?mode=full", older.clone()).await,
        json!({ "config": true, "secrets": false, "users": false })
    );
    assert_eq!(
        restore("?mode=iam-only", older).await,
        json!({ "config": false, "secrets": false, "users": false }),
        "users only, and the zip has no users section: nothing is restored"
    );
}

/// R35-1 + R35-7: the admin asks for the settings of the backup; the result says
/// so in plain words ("The listen address", never the setting name).
#[tokio::test]
async fn restore_can_take_the_listen_address_of_the_backup() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let (zip, own) = backup_with_other_listen_addr(&admin, &ep, "127.0.0.1:59982").await;
    let resp = common::restore_confirmed(
        &admin,
        &format!("{ep}/_/api/admin/backup?mode=full&node_settings=backup"),
        zip,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = resp.json().await.unwrap();
    let (after, pending) = bind_view(&admin, &ep).await;
    assert_eq!(after, "127.0.0.1:59982");
    assert_ne!(after, own);
    assert_eq!(pending, json!(["listen_addr"]));
    let warnings = body["warnings"].to_string();
    assert!(
        warnings.contains("listen address changed to 127.0.0.1:59982")
            && !warnings.contains("listen_addr"),
        "{body}"
    );
}

/// R35-2: a restore that takes the admin password of the backup says so.
#[tokio::test]
async fn restore_says_when_the_admin_password_changed() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let zip = admin
        .get(format!("{ep}/_/api/admin/backup"))
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let r = admin
        .put(format!("{ep}/_/api/admin/password"))
        .json(&json!({ "current_password": common::TEST_BOOTSTRAP_PASSWORD, "new_password": "a-new-strong-password-1" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let resp = admin
        .post(format!("{ep}/_/api/admin/backup?mode=full"))
        .header("content-type", "application/zip")
        .body(zip)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(
        body["bootstrap_password"], "The admin password is now the password of the backup.",
        "{body}"
    );
}

/// The stored version of each user; an id the proxy does not know gets a version no row has.
async fn versions_of(client: &reqwest::Client, ep: &str, ids: &[i64]) -> Value {
    let users: Value = client
        .get(format!("{ep}/_/api/admin/users"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let version = |id: i64| {
        users
            .as_array()
            .unwrap()
            .iter()
            .find(|u| u["id"] == id)
            .map_or_else(|| json!("0".repeat(32)), |u| u["version"].clone())
    };
    ids.iter()
        .map(|&id| json!({ "id": id, "version": version(id) }))
        .collect()
}

/// PATCH /users with the versions the proxy stores now.
async fn set_enabled(
    client: &reqwest::Client,
    ep: &str,
    ids: &[i64],
    enabled: bool,
) -> (StatusCode, Value) {
    let users = versions_of(client, ep, ids).await;
    patch_users(client, ep, json!({ "users": users, "enabled": enabled })).await
}

async fn patch_users(client: &reqwest::Client, ep: &str, body: Value) -> (StatusCode, Value) {
    json_of(
        client
            .patch(format!("{ep}/_/api/admin/users"))
            .json(&body)
            .send()
            .await
            .unwrap(),
    )
    .await
}

/// Two admins (#r49 X2): a batch enable sends each row's version; one stale
/// row refuses the whole batch, names the user, and writes none.
#[tokio::test]
async fn users_batch_enable_refuses_a_stale_row_and_writes_none() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let reader = json!([{ "actions": ["read"], "resources": ["*"] }]);
    let id = |u: &Value| u["id"].as_i64().unwrap();
    let r1 = id(&create_user(&admin, &ep, "batch-r1", reader.clone()).await);
    let r2 = id(&create_user(&admin, &ep, "batch-r2", reader).await);
    let seen = versions_of(&admin, &ep, &[r1, r2]).await;

    // Another admin widens batch-r2 after the page read it.
    let r = admin
        .put(format!("{ep}/_/api/admin/users/{r2}"))
        .header(
            "if-match",
            format!("\"{}\"", seen[1]["version"].as_str().unwrap()),
        )
        .json(&json!({ "permissions": admin_perms() }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK, "{}", r.text().await.unwrap());
    let before = enabled_of(&admin, &ep).await;

    let (code, v) = patch_users(&admin, &ep, json!({ "users": seen, "enabled": false })).await;
    assert_eq!(code, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["error"], "stale_version", "{v}");
    let text = v["message"].as_str().unwrap();
    assert!(
        text.contains("batch-r2") && !text.contains("batch-r1"),
        "{text}"
    );
    assert_eq!(
        enabled_of(&admin, &ep).await,
        before,
        "a refused batch wrote a row"
    );

    // A body without versions is refused: the old shape names no version.
    let (code, v) = patch_users(&admin, &ep, json!({ "user_ids": [r1], "enabled": false })).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{v}");
    let (code, v) = patch_users(
        &admin,
        &ep,
        json!({ "users": [{ "id": r1, "version": "x" }], "enabled": false }),
    )
    .await;
    assert_eq!(
        (code, v["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_version")),
        "{v}"
    );
    assert_eq!(enabled_of(&admin, &ep).await, before);

    // The current versions go through; the answer carries the new ones.
    let (code, v) = set_enabled(&admin, &ep, &[r1, r2], false).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["changed"], json!([r1, r2]));
    assert_eq!(v["users"], versions_of(&admin, &ep, &[r1, r2]).await, "{v}");
}

/// Two admins (#r49 X2): a membership write sends the version of the group;
/// a change of the group by another admin refuses it. A member change does
/// not move the group version, so two member changes never refuse each other.
/// The names of the stored users, sorted.
async fn user_names(admin: &reqwest::Client, ep: &str) -> Vec<String> {
    let v: Value = admin
        .get(format!("{ep}/_/api/admin/users"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mut names: Vec<String> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["name"].as_str().unwrap().to_string())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn a_user_copy_against_a_changed_source_or_group_is_refused() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let api = |p: &str| format!("{ep}/_/api/admin{p}");
    let read = json!([{ "actions": ["read"], "resources": ["releases/*"] }]);
    let dana = create_user(&admin, &ep, "dana", read.clone()).await["id"]
        .as_i64()
        .unwrap();
    let group = |name: &'static str| {
        let req = admin
            .post(api("/groups"))
            .json(&json!({ "name": name, "permissions": read.clone(), "member_ids": [dana] }));
        async move {
            json_of(req.send().await.unwrap()).await.1["id"]
                .as_i64()
                .unwrap()
        }
    };
    let eng = group("Engineering").await;
    let shown_dana = row_if_match(&admin, &ep, "users", dana).await;
    let shown_eng = row_if_match(&admin, &ep, "groups", eng).await;
    let bare = |tag: &str| tag.trim_matches('"').to_string();
    let copy = |if_match: String, body: Value| {
        let req = admin
            .post(api(&format!("/users/{dana}/clone")))
            .header("if-match", if_match)
            .json(&body);
        async move { json_of(req.send().await.unwrap()).await }
    };
    let names = user_names(&admin, &ep).await;
    let refused = |(code, v): (StatusCode, Value), what: &str| {
        assert_eq!(
            (code, v["error"].as_str()),
            (StatusCode::CONFLICT, Some("stale_version")),
            "{what}: {v}"
        );
        v["message"].as_str().unwrap_or_default().to_string()
    };

    // Another admin widens dana's own rules: a copy on the shown version is refused.
    let r = admin
        .put(api(&format!("/users/{dana}")))
        .header("if-match", &shown_dana)
        .json(&json!({ "permissions": admin_perms() }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    refused(
        copy(shown_dana.clone(), json!({ "name": "dana-copy" })).await,
        "stale source",
    );
    let shown_dana = row_if_match(&admin, &ep, "users", dana).await;

    // Another admin widens the rules of Engineering: the copy would join it, so it is refused.
    let r = admin
        .put(api(&format!("/groups/{eng}")))
        .header("if-match", &shown_eng)
        .json(&json!({ "permissions": admin_perms() }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let text = refused(
        copy(
            shown_dana.clone(),
            json!({ "name": "dana-copy", "groups": [{ "id": eng, "version": bare(&shown_eng) }] }),
        )
        .await,
        "stale group",
    );
    assert!(text.contains("Engineering"), "{text}");
    let shown_eng = row_if_match(&admin, &ep, "groups", eng).await;

    // Another admin adds dana to Ops (no change of dana's version): the copy's groups changed.
    let ops = group("Ops").await;
    let text = refused(
        copy(
            shown_dana.clone(),
            json!({ "name": "dana-copy", "groups": [{ "id": eng, "version": bare(&shown_eng) }] }),
        )
        .await,
        "moved membership",
    );
    assert!(text.contains("Ops"), "{text}");
    assert_eq!(
        user_names(&admin, &ep).await,
        names,
        "a refused copy wrote a user"
    );

    // The current versions of the source and of every group it is in: the copy joins them.
    let shown_ops = row_if_match(&admin, &ep, "groups", ops).await;
    let (code, c) = copy(
        shown_dana,
        json!({ "name": "dana-copy", "groups": [
            { "id": eng, "version": bare(&shown_eng) },
            { "id": ops, "version": bare(&shown_ops) },
        ] }),
    )
    .await;
    assert_eq!(code, StatusCode::CREATED, "{c}");
    let mut joined: Vec<i64> = c["group_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g.as_i64().unwrap())
        .collect();
    joined.sort();
    assert_eq!(joined, [eng, ops]);
}

#[tokio::test]
async fn a_group_copy_against_a_changed_source_or_member_set_is_refused() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let api = |p: &str| format!("{ep}/_/api/admin{p}");
    let dana = create_user(&admin, &ep, "dana", json!([])).await["id"]
        .as_i64()
        .unwrap();
    let mallory = create_user(&admin, &ep, "mallory", json!([])).await["id"]
        .as_i64()
        .unwrap();
    let (_, g) = json_of(
        admin
            .post(api("/groups"))
            .json(&json!({ "name": "Engineering", "member_ids": [dana],
                           "permissions": [{ "actions": ["read"], "resources": ["releases/*"] }] }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let eng = g["id"].as_i64().unwrap();
    let shown = row_if_match(&admin, &ep, "groups", eng).await;
    let copy = |if_match: String, body: Value| {
        let req = admin
            .post(api(&format!("/groups/{eng}/clone")))
            .header("if-match", if_match)
            .json(&body);
        async move { json_of(req.send().await.unwrap()).await }
    };
    let group_count = || async {
        let v: Value = admin
            .get(api("/groups"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        v.as_array().unwrap().len()
    };
    let stale = |(code, v): &(StatusCode, Value)| {
        (*code, v["error"].as_str().map(str::to_string))
            == (StatusCode::CONFLICT, Some("stale_version".to_string()))
    };

    // Another admin widens the rules of Engineering: a copy on the shown version is refused.
    let r = admin
        .put(api(&format!("/groups/{eng}")))
        .header("if-match", &shown)
        .json(&json!({ "permissions": admin_perms() }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let got = copy(shown.clone(), json!({ "name": "eng-copy" })).await;
    assert!(stale(&got), "stale source: {got:?}");
    let shown = row_if_match(&admin, &ep, "groups", eng).await;

    // Another admin adds mallory: the group version moves, so the copy with the members is refused.
    let r = admin
        .post(api(&format!("/groups/{eng}/members")))
        .header("if-match", &shown)
        .json(&json!({ "user_id": mallory }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let answered: Value = r.json().await.unwrap();
    let now = row_if_match(&admin, &ep, "groups", eng).await;
    assert_ne!(now, shown, "a member change moves the group version");
    assert_eq!(
        now,
        format!("\"{}\"", answered["version"].as_str().unwrap())
    );
    let before = group_count().await;
    let got = copy(
        shown.clone(),
        json!({ "name": "eng-copy", "copy_members": true }),
    )
    .await;
    assert!(stale(&got), "moved members: {got:?}");
    assert_eq!(group_count().await, before, "a refused copy wrote a group");

    // The current version: the copy gets the stored members.
    let (code, c) = copy(now, json!({ "name": "eng-copy", "copy_members": true })).await;
    assert_eq!(code, StatusCode::CREATED, "{c}");
    let mut members: Vec<i64> = c["member_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m.as_i64().unwrap())
        .collect();
    members.sort();
    assert_eq!(members, [dana, mallory]);
}

#[tokio::test]
async fn a_group_write_on_a_version_from_before_a_member_change_is_refused() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let api = |p: &str| format!("{ep}/_/api/admin{p}");
    let id = |u: &Value| u["id"].as_i64().unwrap();
    let ua = id(&create_user(&admin, &ep, "r53-ua", json!([])).await);
    create_user(&admin, &ep, "r53-keep", json!([])).await;
    let (code, g) = json_of(
        admin
            .post(api("/groups"))
            .json(&json!({ "name": "r53-g2" }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::CREATED, "{g}");
    let gid = id(&g);
    let group = format!("/groups/{gid}");
    let stale = |code: StatusCode, v: &Value, what: &str| {
        assert_eq!(
            (code, v["error"].as_str()),
            (StatusCode::CONFLICT, Some("stale_version")),
            "{what}: {v}"
        );
    };
    let put = |version: &str, body: Value| {
        admin
            .put(api(&group))
            .header("if-match", version)
            .json(&body)
            .send()
    };
    let del = |version: &str| {
        admin
            .delete(api(&group))
            .header("if-match", version)
            .json(&json!({ "mapping_rules": [] }))
            .send()
    };

    // A shows "Delete Group r53-g2?" (no members); B adds r53-ua.
    let shown = row_if_match(&admin, &ep, "groups", gid).await;
    let (code, v) = json_of(
        put(&shown, json!({ "add_member_ids": [ua] }))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v}");
    let (code, v) = json_of(del(&shown).await.unwrap()).await;
    stale(code, &v, "a delete that did not see the new member");
    let (code, v) = json_of(put(&shown, json!({ "name": "r53-g3" })).await.unwrap()).await;
    stale(code, &v, "a rename");
    let clone = |version: &str, body: Value| {
        admin
            .post(api(&format!("{group}/clone")))
            .header("if-match", version)
            .json(&body)
            .send()
    };
    let (code, v) = json_of(
        clone(&shown, json!({ "copy_members": true }))
            .await
            .unwrap(),
    )
    .await;
    stale(code, &v, "a copy with the members");
    let now = row_if_match(&admin, &ep, "groups", gid).await;
    let (code, v) = json_of(clone(&now, json!({ "member_ids": [ua] })).await.unwrap()).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "member_ids is gone: {v}");
    let (code, c) = json_of(clone(&now, json!({ "copy_members": true })).await.unwrap()).await;
    assert_eq!(code, StatusCode::CREATED, "{c}");
    assert_eq!(c["member_ids"], json!([ua]), "{c}");

    // B removes the only member: the delete of the read before is refused.
    let (code, v) = json_of(
        put(&now, json!({ "remove_member_ids": [ua] }))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v}");
    let (code, v) = json_of(del(&now).await.unwrap()).await;
    stale(code, &v, "a delete that did not see the member leave");

    // A user delete removes its memberships: it moves the group version too.
    let current = row_if_match(&admin, &ep, "groups", gid).await;
    let (code, v) = json_of(
        put(&current, json!({ "add_member_ids": [ua] }))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v}");
    let with_member = format!("\"{}\"", v["version"].as_str().unwrap());
    let r = admin
        .delete(api(&format!("/users/{ua}")))
        .header("if-match", "*")
        .send()
        .await
        .unwrap();
    assert_eq!(
        r.status(),
        StatusCode::NO_CONTENT,
        "{}",
        r.text().await.unwrap()
    );
    let (code, v) = json_of(del(&with_member).await.unwrap()).await;
    stale(code, &v, "a delete that did not see the user delete");

    // The second press, on the stored version, deletes.
    let stored = row_if_match(&admin, &ep, "groups", gid).await;
    assert_eq!(del(&stored).await.unwrap().status(), StatusCode::NO_CONTENT);
}

/// A delete names the rows that go with it; a change to one of them since the read
/// refuses the delete.
#[tokio::test]
async fn a_delete_is_refused_when_the_rows_it_takes_with_it_changed() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let api = |p: &str| format!("{ep}/_/api/admin{p}");
    let post = |path: &str, body: Value| {
        let req = admin.post(api(path)).json(&body);
        async move {
            let (code, v) = json_of(req.send().await.unwrap()).await;
            assert_eq!(code, StatusCode::CREATED, "{v}");
            v["id"].as_i64().unwrap()
        }
    };
    let list = |path: &str| {
        let req = admin.get(api(path));
        async move { req.send().await.unwrap().json::<Value>().await.unwrap() }
    };
    let rule_ref = |rules: &Value, id: i64| {
        let r = rules
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .unwrap();
        json!({ "id": id, "version": r["version"] })
    };
    let del = |path: String, version: String, body: Option<Value>| {
        let mut req = admin.delete(api(&path)).header("if-match", version);
        if let Some(b) = body {
            req = req.json(&b);
        }
        async move { json_of(req.send().await.unwrap()).await }
    };
    let stale = |(code, v): (StatusCode, Value), what: &str| {
        assert_eq!(
            (code, v["error"].as_str()),
            (StatusCode::CONFLICT, Some("stale_version")),
            "{what}: {v}"
        );
        v["message"].as_str().unwrap().to_string()
    };

    let g1 = post("/groups", json!({ "name": "r54-g1" })).await;
    let pid = post(
        "/ext-auth/providers",
        json!({ "name": "r54-idp", "provider_type": "oidc", "enabled": false,
                "client_id": "c", "client_secret": "secret-0123456789",
                "issuer_url": "https://idp.example.com" }),
    )
    .await;

    // A opens "Delete Group r54-g1?" with no rules; B adds a rule that gives the group.
    let shown = row_if_match(&admin, &ep, "groups", g1).await;
    let r1 = post(
        "/ext-auth/mappings",
        json!({ "provider_id": pid, "match_type": "email_domain",
                "match_value": "r54.example", "group_id": g1 }),
    )
    .await;
    let group = format!("/groups/{g1}");
    let text = stale(
        del(
            group.clone(),
            shown.clone(),
            Some(json!({ "mapping_rules": [] })),
        )
        .await,
        "a delete that did not see the new rule",
    );
    assert!(text.contains("email domain r54.example"), "{text}");
    assert_eq!(
        list("/ext-auth/mappings").await.as_array().unwrap().len(),
        1
    );
    // A version with no body names nothing: refused before anything is deleted.
    let (code, v) = del(group.clone(), shown.clone(), None).await;
    assert_eq!(
        (code, v["error"].as_str()),
        (
            StatusCode::PRECONDITION_REQUIRED,
            Some("dependants_required")
        ),
        "{v}"
    );
    // An edit of the group is not refused by the rule.
    let (code, v) = json_of(
        admin
            .put(api(&group))
            .header("if-match", &shown)
            .json(&json!({ "description": "kept" }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v}");
    // B edits the rule after A read it.
    let shown = row_if_match(&admin, &ep, "groups", g1).await;
    let seen = rule_ref(&list("/ext-auth/mappings").await, r1);
    let (code, v) = json_of(
        admin
            .put(api(&format!("/ext-auth/mappings/{r1}")))
            .header(
                "if-match",
                format!("\"{}\"", seen["version"].as_str().unwrap()),
            )
            .json(&json!({ "match_value": "r54b.example" }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v}");
    stale(
        del(
            group.clone(),
            shown.clone(),
            Some(json!({ "mapping_rules": [seen] })),
        )
        .await,
        "a delete that did not see the rule edit",
    );
    let now = rule_ref(&list("/ext-auth/mappings").await, r1);
    let (code, v) = del(group, shown, Some(json!({ "mapping_rules": [now] }))).await;
    assert_eq!(code, StatusCode::NO_CONTENT, "{v}");
    assert_eq!(list("/ext-auth/mappings").await, json!([]));

    // A provider with a rule and a sign-in link; a user in a group with two links.
    let g2 = post("/groups", json!({ "name": "r54-g2" })).await;
    let p2 = post(
        "/ext-auth/providers",
        json!({ "name": "r54-idp2", "provider_type": "oidc", "enabled": false,
                "client_id": "c", "client_secret": "secret-0123456789",
                "issuer_url": "https://idp2.example.com" }),
    )
    .await;
    let uid = create_user(&admin, &ep, "r54-dana", json!([])).await["id"]
        .as_i64()
        .unwrap();
    let (code, v) = json_of(
        admin
            .put(api(&format!("/groups/{g2}")))
            .header("if-match", row_if_match(&admin, &ep, "groups", g2).await)
            .json(&json!({ "add_member_ids": [uid] }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v}");
    let r2 = post(
        "/ext-auth/mappings",
        json!({ "provider_id": pid, "match_type": "email_exact",
                "match_value": "dana@r54.example", "group_id": g2 }),
    )
    .await;
    config_db_batch(
        &server,
        &format!(
            "INSERT INTO external_identities (user_id, provider_id, external_sub, email, issuer) \
             VALUES ({uid}, {pid}, 'sub-1', 'dana@r54.example', ''), \
             ({uid}, {p2}, 'sub-2', 'dana@idp2.example', '');"
        ),
    );
    let links = list("/ext-auth/identities").await;
    let link_of = |p: i64| {
        links
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["provider_id"] == p)
            .unwrap()["id"]
            .as_i64()
            .unwrap()
    };
    let (l1, l2) = (link_of(pid), link_of(p2));

    let provider = format!("/ext-auth/providers/{pid}");
    let pv = row_if_match(&admin, &ep, "ext-auth/providers", pid).await;
    let rules = list("/ext-auth/mappings").await;
    let text = stale(
        del(
            provider.clone(),
            pv.clone(),
            Some(json!({ "mapping_rules": [rule_ref(&rules, r2)], "identities": [] })),
        )
        .await,
        "a provider delete that did not see the sign-in link",
    );
    assert!(text.contains("dana@r54.example"), "{text}");
    stale(
        del(
            provider.clone(),
            pv.clone(),
            Some(json!({ "mapping_rules": [], "identities": [l1] })),
        )
        .await,
        "a provider delete that did not see the rule",
    );
    let (code, v) = del(
        provider,
        pv,
        Some(json!({ "mapping_rules": [rule_ref(&rules, r2)], "identities": [l1] })),
    )
    .await;
    assert_eq!(code, StatusCode::NO_CONTENT, "{v}");

    let user = format!("/users/{uid}");
    let uv = row_if_match(&admin, &ep, "users", uid).await;
    let text = stale(
        del(
            user.clone(),
            uv.clone(),
            Some(json!({ "groups": [], "identities": [l2] })),
        )
        .await,
        "a user delete that did not see the group",
    );
    assert!(text.contains("r54-g2"), "{text}");
    stale(
        del(
            user.clone(),
            uv.clone(),
            Some(json!({ "groups": [g2], "identities": [] })),
        )
        .await,
        "a user delete that did not see the link",
    );
    let (code, v) = del(
        user,
        uv,
        Some(json!({ "groups": [g2], "identities": [l2] })),
    )
    .await;
    assert_eq!(code, StatusCode::NO_CONTENT, "{v}");
    assert_eq!(list("/ext-auth/identities").await, json!([]));
}

/// Run SQL on the running server's config DB, as a write that skips the admin API would.
fn config_db_batch(server: &TestServer, sql: &str) {
    let dir = server.config_path().parent().unwrap().to_path_buf();
    let key = std::fs::read_to_string(dir.join("deltaglider_config.db.key")).unwrap();
    let c = rusqlite::Connection::open(dir.join("deltaglider_config.db")).unwrap();
    c.pragma_update(None, "key", key.trim()).unwrap();
    c.busy_timeout(std::time::Duration::from_secs(10)).unwrap();
    c.execute_batch(sql).unwrap();
}

/// The ids of the groups that the stored user is in (the users list reads no group row).
async fn groups_of_user(admin: &reqwest::Client, ep: &str, user: i64) -> Vec<i64> {
    let users: Value = admin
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
        .find(|u| u["id"] == user)
        .unwrap();
    row["group_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g.as_i64().unwrap())
        .collect()
}

/// A member write that fails to read the group it leaves is one failed commit: the answer is an error only when the change is not saved.
#[tokio::test]
async fn a_member_write_that_cannot_read_its_group_back_saves_nothing() {
    common::expect_server_errors("a member write whose read of the group back fails");
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let api = |p: &str| format!("{ep}/_/api/admin{p}");
    let id = |u: &Value| u["id"].as_i64().unwrap();
    let ua = id(&create_user(&admin, &ep, "r53c-ua", json!([])).await);
    let ub = id(&create_user(&admin, &ep, "r53c-ub", json!([])).await);
    let (code, g) = json_of(
        admin
            .post(api("/groups"))
            .json(&json!({ "name": "r53c-g", "member_ids": [ub] }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::CREATED, "{g}");
    let gid = id(&g);
    // A group row that no read can load: a permission with a blob where the text goes.
    let broken = |event: &str, row: &str| {
        format!(
            "CREATE TRIGGER r53c_{event} AFTER {event} ON group_members BEGIN INSERT INTO group_permissions (group_id, actions, resources, effect) VALUES ({row}.group_id, x'00', '[]', 'Allow'); END;"
        )
    };

    config_db_batch(&server, &broken("INSERT", "NEW"));
    let shown = row_if_match(&admin, &ep, "groups", gid).await;
    let r = admin
        .post(api(&format!("/groups/{gid}/members")))
        .header("if-match", &shown)
        .json(&json!({ "user_id": ua }))
        .send()
        .await
        .unwrap();
    let (answered, saved) = (r.status(), groups_of_user(&admin, &ep, ua).await);
    assert!(
        answered.is_success() || saved.is_empty(),
        "add: answered {answered}, and the user is in {saved:?}"
    );

    config_db_batch(&server, &broken("DELETE", "OLD"));
    let r = admin
        .delete(api(&format!("/groups/{gid}/members/{ub}")))
        .header("if-match", &shown)
        .send()
        .await
        .unwrap();
    let (answered, saved) = (r.status(), groups_of_user(&admin, &ep, ub).await);
    assert!(
        answered.is_success() || saved == [gid],
        "remove: answered {answered}, and the user is in {saved:?}"
    );
}

#[tokio::test]
async fn a_member_write_against_a_changed_group_is_refused() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let api = |p: &str| format!("{ep}/_/api/admin{p}");
    let id = |u: &Value| u["id"].as_i64().unwrap();
    let x = id(&create_user(&admin, &ep, "member-x", json!([])).await);
    let y = id(&create_user(&admin, &ep, "member-y", json!([])).await);
    let (code, g) = json_of(
        admin
            .post(api("/groups"))
            .json(&json!({ "name": "Engineering", "permissions": [{ "actions": ["read"], "resources": ["releases/*"] }] }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::CREATED, "{g}");
    let gid = id(&g);
    let tag = |v: &Value| format!("\"{}\"", v["version"].as_str().unwrap());
    let v1 = tag(&g);
    let group = || async {
        let all: Value = admin
            .get(api("/groups"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        all.as_array()
            .unwrap()
            .iter()
            .find(|g| g["id"] == gid)
            .unwrap()
            .clone()
    };

    // A member change moves the version: a second change on the shown version is refused.
    let add = |version: &str, who: i64| {
        admin
            .put(api(&format!("/groups/{gid}")))
            .header("if-match", version)
            .json(&json!({ "add_member_ids": [who] }))
            .send()
    };
    let (code, v) = json_of(add(&v1, x).await.unwrap()).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    let (code, refused) = json_of(add(&v1, y).await.unwrap()).await;
    assert_eq!(
        (code, refused["error"].as_str()),
        (StatusCode::CONFLICT, Some("stale_version")),
        "{refused}"
    );
    let (code, v) = json_of(add(&tag(&v), y).await.unwrap()).await;
    assert_eq!(
        code,
        StatusCode::OK,
        "the press on the answered version: {v}"
    );
    let v1 = tag(&group().await);

    // Another admin widens the rules: every membership write on v1 is refused.
    let r = admin
        .put(api(&format!("/groups/{gid}")))
        .header("if-match", &v1)
        .json(&json!({ "permissions": [{ "actions": ["*"], "resources": ["*"] }] }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK, "{}", r.text().await.unwrap());
    let v2 = tag(&group().await);
    let stale = [
        admin
            .put(api(&format!("/groups/{gid}")))
            .json(&json!({ "remove_member_ids": [x] })),
        admin
            .post(api(&format!("/groups/{gid}/members")))
            .json(&json!({ "user_id": x })),
        admin.delete(api(&format!("/groups/{gid}/members/{x}"))),
    ];
    for req in stale {
        let (code, v) = json_of(req.header("if-match", &v1).send().await.unwrap()).await;
        assert_eq!(
            (code, v["error"].as_str()),
            (StatusCode::CONFLICT, Some("stale_version")),
            "{v}"
        );
    }
    assert_eq!(group().await["member_ids"], json!([x, y]));

    // The per-member routes check the version too: none, then the current one; each answers the new one.
    let r = admin
        .delete(api(&format!("/groups/{gid}/members/{x}")))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::PRECONDITION_REQUIRED);
    let (code, v) = json_of(
        admin
            .delete(api(&format!("/groups/{gid}/members/{x}")))
            .header("if-match", &v2)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v}");
    let (code, v) = json_of(
        admin
            .post(api(&format!("/groups/{gid}/members")))
            .header("if-match", &v2)
            .json(&json!({ "user_id": x }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        (code, v["error"].as_str()),
        (StatusCode::CONFLICT, Some("stale_version")),
        "the remove moved the version: {v}"
    );
    let (code, v) = json_of(
        admin
            .post(api(&format!("/groups/{gid}/members")))
            .header("if-match", tag(&group().await))
            .json(&json!({ "user_id": x }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["member_ids"], json!([x, y]));
    assert_eq!(tag(&v), tag(&group().await));
}

async fn enabled_of(admin: &reqwest::Client, ep: &str) -> Vec<(String, bool)> {
    let v: Value = admin
        .get(format!("{ep}/_/api/admin/users"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mut out: Vec<(String, bool)> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|u| {
            (
                u["name"].as_str().unwrap().to_string(),
                u["enabled"] == true,
            )
        })
        .collect();
    out.sort();
    out
}

/// The batch enable/disable (#213): one transaction, one index rebuild, an
/// audit line per user; a refusal (unknown id, own identity, last admin)
/// applies none of the batch.
#[tokio::test]
async fn users_batch_enable_disable_is_atomic_and_guarded() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let reader = json!([{ "actions": ["read", "list"], "resources": ["*"] }]);
    let r1 = create_user(&admin, &ep, "batch-r1", reader.clone()).await;
    let r2 = create_user(&admin, &ep, "batch-r2", reader).await;
    let a1 = create_user(&admin, &ep, "batch-a1", admin_perms()).await;
    let id = |u: &Value| u["id"].as_i64().unwrap();
    let (ak1, sk1) = (
        r1["access_key_id"].as_str().unwrap().to_string(),
        r1["secret_access_key"].as_str().unwrap().to_string(),
    );
    assert_eq!(s3_status(&server, &ak1, &sk1).await, 200);

    // Two users in one request: ONE index rebuild, both audited.
    let v0 = common::get_iam_version(&admin, &ep).await;
    let (code, v) = set_enabled(&admin, &ep, &[id(&r2), id(&r1)], false).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["changed"], json!([id(&r1), id(&r2)]));
    assert_eq!(common::get_iam_version(&admin, &ep).await, v0 + 1);
    assert_eq!(s3_status(&server, &ak1, &sk1).await, 403);
    assert_audited(&admin, &ep, "disable_user", "batch-r1").await;
    assert_audited(&admin, &ep, "disable_user", "batch-r2").await;
    let after_disable = enabled_of(&admin, &ep).await;

    // Refusals apply nothing: an unknown id, the last enabled admin, an empty list.
    let (code, v) = set_enabled(&admin, &ep, &[id(&a1), 999_999], false).await;
    assert_eq!(code, StatusCode::NOT_FOUND, "{v}");
    // Every enabled user at once (the seeded admin included): the last admin goes.
    let users: Value = admin
        .get(format!("{ep}/_/api/admin/users"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let all: Vec<i64> = users
        .as_array()
        .unwrap()
        .iter()
        .filter(|u| u["enabled"] == true)
        .map(id)
        .collect();
    assert!(all.contains(&id(&a1)), "{users}");
    let (code, v) = set_enabled(&admin, &ep, &all, false).await;
    assert_eq!(code, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["error"], "last_admin");
    let (code, v) = set_enabled(&admin, &ep, &[], false).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(enabled_of(&admin, &ep).await, after_disable);

    // The caller's own identity: 409, also when another admin stays.
    let a2 = create_user(&admin, &ep, "batch-a2", admin_perms()).await;
    let me = cookie_client();
    let r = me
        .post(format!("{ep}/_/api/admin/login-as"))
        .json(&json!({ "access_key_id": a1["access_key_id"], "secret_access_key": a1["secret_access_key"] }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let before = enabled_of(&admin, &ep).await;
    let (code, v) = set_enabled(&me, &ep, &[id(&a2), id(&a1)], false).await;
    assert_eq!(code, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["error"], "own_identity");
    assert!(v["message"].as_str().unwrap().contains("batch-a1"), "{v}");
    assert_eq!(enabled_of(&admin, &ep).await, before);

    // Enabling again: only the users that change, one rebuild.
    let v1 = common::get_iam_version(&admin, &ep).await;
    let (code, v) = set_enabled(&admin, &ep, &[id(&r1), id(&r2), id(&a1)], true).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["changed"], json!([id(&r1), id(&r2)]));
    assert_eq!(common::get_iam_version(&admin, &ep).await, v1 + 1);
    assert_audited(&admin, &ep, "enable_user", "batch-r2").await;
    assert_eq!(s3_status(&server, &ak1, &sk1).await, 200);
}

async fn trace_as(admin: &reqwest::Client, ep: &str, body: Value) -> (StatusCode, Value) {
    json_of(
        admin
            .post(format!("{ep}/_/api/admin/config/trace"))
            .json(&body)
            .send()
            .await
            .unwrap(),
    )
    .await
}

/// Effective access (#213): the trace with a `user_id` gives the decision
/// of the live path and the rule that made it, with its source.
#[tokio::test]
async fn trace_with_a_user_names_the_deciding_rule_and_its_source() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let b = server.bucket();
    let admin = admin_http_client(&ep).await;
    let u = create_user(
        &admin,
        &ep,
        "trace-dana",
        json!([{ "effect": "Deny", "actions": ["read"], "resources": [format!("{b}/secret/*")] }]),
    )
    .await;
    let id = u["id"].as_i64().unwrap();
    let (code, g) = json_of(
        admin
            .post(format!("{ep}/_/api/admin/groups"))
            .json(&json!({ "name": "trace-readers", "permissions": [{ "actions": ["read", "list"], "resources": [format!("{b}/*")] }] }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::CREATED, "{g}");
    let gid = g["id"].as_i64().unwrap();
    let (code, v) = json_of(
        admin
            .put(format!("{ep}/_/api/admin/groups/{gid}"))
            .header("if-match", "*")
            .json(&json!({ "add_member_ids": [id] }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v}");

    // Allowed by the group's rule.
    let (code, t) = trace_as(&admin, &ep, json!({ "method": "GET", "path": format!("/{b}/docs/a.txt"), "user_id": id, "source_ip": "127.0.0.1" })).await;
    assert_eq!(code, StatusCode::OK, "{t}");
    assert_eq!(t["resolved"]["authenticated"], true);
    assert_eq!(t["iam"]["allowed"], true, "{t}");
    assert_eq!(t["iam"]["reason"], "allow_matched");
    assert_eq!(t["iam"]["action"], "read");
    assert_eq!(
        t["iam"]["rules"][0]["source"],
        json!({ "kind": "group", "id": gid, "name": "trace-readers" })
    );

    // Denied by the user's own Deny.
    let (_, t) = trace_as(
        &admin,
        &ep,
        json!({ "method": "GET", "path": format!("/{b}/secret/k"), "user_id": id }),
    )
    .await;
    assert_eq!(t["iam"]["allowed"], false, "{t}");
    assert_eq!(t["iam"]["reason"], "explicit_deny");
    assert_eq!(t["iam"]["rules"][0]["effect"], "Deny");
    assert_eq!(t["iam"]["rules"][0]["source"], json!({ "kind": "own" }));

    // A LIST of the bucket: allowed, every key filtered.
    let (_, t) = trace_as(
        &admin,
        &ep,
        json!({ "method": "GET", "path": format!("/{b}"), "query": "list-type=2", "user_id": id }),
    )
    .await;
    assert_eq!(t["iam"]["allowed"], true, "{t}");
    assert_eq!(t["iam"]["list_scope"], "filtered");

    // Disabled: refused at the identity step, as SigV4 refuses it.
    let (code, v) = json_of(
        admin
            .put(format!("{ep}/_/api/admin/users/{id}"))
            .header("if-match", "*")
            .json(&json!({ "enabled": false }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v}");
    let (_, t) = trace_as(
        &admin,
        &ep,
        json!({ "method": "GET", "path": format!("/{b}/docs/a.txt"), "user_id": id }),
    )
    .await;
    assert_eq!(
        (t["iam"]["allowed"].clone(), t["iam"]["stage"].clone()),
        (json!(false), json!("identity")),
        "{t}"
    );

    // An unknown user: 404. No user_id: no `iam` section.
    let (code, _) = trace_as(
        &admin,
        &ep,
        json!({ "method": "GET", "path": "/x", "user_id": 999_999 }),
    )
    .await;
    assert_eq!(code, StatusCode::NOT_FOUND);
    let (_, t) = trace_as(&admin, &ep, json!({ "method": "GET", "path": "/x" })).await;
    assert!(t.get("iam").is_none(), "{t}");
}

/// UX r9 #15: the delete of the caller's own user is refused like its disable
/// (409 own_identity); another admin's delete is allowed.
#[tokio::test]
async fn user_delete_refuses_the_callers_own_user() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let a1 = create_user(&admin, &ep, "del-a1", admin_perms()).await;
    let a2 = create_user(&admin, &ep, "del-a2", admin_perms()).await;
    let id = |u: &Value| u["id"].as_i64().unwrap();
    let me = cookie_client();
    let r = me
        .post(format!("{ep}/_/api/admin/login-as"))
        .json(&json!({ "access_key_id": a1["access_key_id"], "secret_access_key": a1["secret_access_key"] }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let (code, v) = json_of(
        me.delete(format!("{ep}/_/api/admin/users/{}", id(&a1)))
            .header("if-match", "*")
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["error"], "own_identity");
    assert!(v["message"].as_str().unwrap().contains("del-a1"), "{v}");
    // The session is still good, and the user is still there.
    let r = me
        .delete(format!("{ep}/_/api/admin/users/{}", id(&a2)))
        .header("if-match", "*")
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success(), "{}", r.status());
}

/// The one-user PUT refuses what the batch refuses (#213): disabling the
/// caller's own user, and the last enabled admin, with the same codes.
#[tokio::test]
async fn user_put_refuses_self_disable_and_the_last_admin() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let a1 = create_user(&admin, &ep, "put-a1", admin_perms()).await;
    let a2 = create_user(&admin, &ep, "put-a2", admin_perms()).await;
    let id = |u: &Value| u["id"].as_i64().unwrap();
    let put = |c: &reqwest::Client, uid: i64| {
        c.put(format!("{ep}/_/api/admin/users/{uid}"))
            .header("if-match", "*")
            .json(&json!({ "enabled": false }))
            .send()
    };

    let me = cookie_client();
    let r = me
        .post(format!("{ep}/_/api/admin/login-as"))
        .json(&json!({ "access_key_id": a1["access_key_id"], "secret_access_key": a1["secret_access_key"] }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let (code, v) = json_of(put(&me, id(&a1)).await.unwrap()).await;
    assert_eq!(code, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["error"], "own_identity");

    // Disable every other admin one by one; the last one is refused.
    let (code, v) = json_of(put(&admin, id(&a2)).await.unwrap()).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    let users: Value = admin
        .get(format!("{ep}/_/api/admin/users"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mut last = None;
    for u in users
        .as_array()
        .unwrap()
        .iter()
        .filter(|u| u["enabled"] == true)
    {
        let (code, v) = json_of(put(&admin, id(u)).await.unwrap()).await;
        if code == StatusCode::CONFLICT {
            assert_eq!(v["error"], "last_admin", "{v}");
            last = Some(u["name"].clone());
        }
    }
    assert!(last.is_some(), "no PUT was refused as the last admin");
    // A PUT that does not disable is not judged: a rename of the last admin works.
    let (code, v) = json_of(
        admin
            .put(format!("{ep}/_/api/admin/users/{}", id(&a1)))
            .header("if-match", "*")
            .json(&json!({ "enabled": true }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v}");
}

/// Effective access without a `source_ip` (#213): the live path always has
/// a client address, so the trace takes the caller's, and says which.
#[tokio::test]
async fn trace_without_an_ip_uses_the_callers_address() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let b = server.bucket();
    let admin = admin_http_client(&ep).await;
    let u = create_user(
        &admin,
        &ep,
        "trace-local",
        json!([{ "actions": ["read"], "resources": [format!("{b}/*")], "conditions": { "IpAddress": { "aws:SourceIp": "127.0.0.0/8" } } }]),
    )
    .await;
    let id = u["id"].as_i64().unwrap();
    let (code, t) = trace_as(
        &admin,
        &ep,
        json!({ "method": "GET", "path": format!("/{b}/k"), "user_id": id }),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{t}");
    assert_eq!(t["resolved"]["source_ip"], "127.0.0.1", "{t}");
    assert_eq!(t["iam"]["allowed"], true, "{t}");
    // A given address wins.
    let (_, t) = trace_as(&admin, &ep, json!({ "method": "GET", "path": format!("/{b}/k"), "user_id": id, "source_ip": "203.0.113.9" })).await;
    assert_eq!(t["resolved"]["source_ip"], "203.0.113.9", "{t}");
    assert_eq!(t["iam"]["allowed"], false, "{t}");
}

/// Signs in as `user` (an IAM admin) on a new cookie client.
async fn signed_in_as(ep: &str, user: &Value) -> reqwest::Client {
    let c = cookie_client();
    let r = c
        .post(format!("{ep}/_/api/admin/login-as"))
        .json(&json!({ "access_key_id": user["access_key_id"], "secret_access_key": user["secret_access_key"] }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    c
}

async fn login_as_status(ep: &str, ak: &Value, sk: &Value) -> StatusCode {
    cookie_client()
        .post(format!("{ep}/_/api/admin/login-as"))
        .json(&json!({ "access_key_id": ak, "secret_access_key": sk }))
        .send()
        .await
        .unwrap()
        .status()
}

/// Rotating your own keys (the edit with a new secret, and rotate-keys) shows
/// the new keys and the same browser stays signed in with them; the old
/// secret and every other session of the old keys stop working.
#[tokio::test]
async fn rotating_your_own_keys_keeps_you_signed_in_with_the_new_keys() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    for (name, rotate) in [("own-put", false), ("own-post", true)] {
        let me_user = create_user(&admin, &ep, name, admin_perms()).await;
        let uid = me_user["id"].as_i64().unwrap();
        let me = signed_in_as(&ep, &me_user).await;
        let other_tab = signed_in_as(&ep, &me_user).await;
        let req = if rotate {
            me.post(format!("{ep}/_/api/admin/users/{uid}/rotate-keys"))
                .header("if-match", "*")
        } else {
            me.put(format!("{ep}/_/api/admin/users/{uid}"))
                .header("if-match", "*")
                .json(&json!({ "secret_access_key": "own-rotated-secret-0123456789abcdef" }))
        };
        let (code, rotated) = json_of(req.send().await.unwrap()).await;
        assert_eq!(code, StatusCode::OK, "{name}: {rotated}");
        let (new_ak, new_sk) = (&rotated["access_key_id"], &rotated["secret_access_key"]);
        assert!(
            new_sk.as_str().is_some_and(|s| !s.is_empty()),
            "{name}: {rotated}"
        );
        assert_ne!(new_sk, &me_user["secret_access_key"]);

        assert!(
            session_valid(&me, &ep).await,
            "{name}: the caller was signed out"
        );
        let r = me
            .get(format!("{ep}/_/api/admin/config"))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK, "{name}");
        let creds: Value = me
            .get(format!("{ep}/_/api/admin/session/s3-credentials"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(&creds["access_key_id"], new_ak, "{name}");
        assert_eq!(&creds["secret_access_key"], new_sk, "{name}");

        assert!(
            !session_valid(&other_tab, &ep).await,
            "{name}: an old session lives"
        );
        let old = (&me_user["access_key_id"], &me_user["secret_access_key"]);
        assert_eq!(
            login_as_status(&ep, old.0, old.1).await,
            StatusCode::FORBIDDEN
        );
        assert_eq!(login_as_status(&ep, new_ak, new_sk).await, StatusCode::OK);
    }
}

/// An admin who rotates the keys of ANOTHER user keeps its own session as it
/// is (no new cookie), and the other user's sessions end.
#[tokio::test]
async fn rotating_another_users_keys_ends_only_that_users_sessions() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let a1 = create_user(&admin, &ep, "rot-a1", admin_perms()).await;
    let a2 = create_user(&admin, &ep, "rot-a2", admin_perms()).await;
    let me = signed_in_as(&ep, &a1).await;
    let them = signed_in_as(&ep, &a2).await;
    let r = me
        .post(format!("{ep}/_/api/admin/users/{}/rotate-keys", a2["id"]))
        .header("if-match", "*")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert!(
        r.headers().get("set-cookie").is_none(),
        "a new cookie for a rotation of another user"
    );
    assert!(session_valid(&me, &ep).await);
    assert!(!session_valid(&them, &ep).await);
}

const GHOST: &str = "ghostbucket";

/// Every admin request that names a bucket, with `bucket` as the bucket.
fn requests_that_name_a_bucket(bucket: &str) -> Vec<(&'static str, String, Option<Value>)> {
    let job = |kind: &str, params: Value| Some(json!({ "kind": kind, "params": params }));
    let a = "/_/api/admin";
    vec![
        ("GET", format!("{a}/usage/{bucket}"), None),
        ("GET", format!("{a}/jobs/bucket/{bucket}"), None),
        (
            "GET",
            format!("{a}/objects/list?bucket={bucket}&prefix=p/"),
            None,
        ),
        (
            "GET",
            format!("{a}/objects/search?bucket={bucket}&q=x"),
            None,
        ),
        (
            "GET",
            format!("{a}/objects/zip?bucket={bucket}&keys=%5B%22a%22%5D"),
            None,
        ),
        (
            "GET",
            format!("{a}/diagnostics/delta-efficiency?bucket={bucket}"),
            None,
        ),
        (
            "POST",
            format!("{a}/diagnostics/delta-efficiency/verify"),
            Some(json!({ "bucket": bucket, "prefix": "p/" })),
        ),
        (
            "GET",
            format!("{a}/backends/default/legacy-key-usage?bucket={bucket}"),
            None,
        ),
        (
            "POST",
            format!("{a}/jobs/filter-preview"),
            Some(json!({ "bucket": bucket, "include_globs": ["*.zip"] })),
        ),
        (
            "POST",
            format!("{a}/jobs/lifecycle:ghost-rule/preview"),
            None,
        ),
        (
            "POST",
            format!("{a}/jobs"),
            job("scan", json!({ "bucket": bucket })),
        ),
        (
            "POST",
            format!("{a}/jobs"),
            job("delete", json!({ "bucket": bucket, "keys": ["a"] })),
        ),
        (
            "POST",
            format!("{a}/jobs"),
            job(
                "migrate",
                json!({ "bucket": bucket, "target_backend": "default" }),
            ),
        ),
        (
            "POST",
            format!("{a}/jobs"),
            job(
                "copy",
                json!({
                    "source_bucket": bucket,
                    "dest_bucket": bucket,
                    "items": [{ "source_key": "a", "relative": "a" }]
                }),
            ),
        ),
    ]
}

/// A bucket that the backend does not have is the caller's 404 on every admin route that names one, never a 500.
async fn assert_every_bucket_route_answers_404_for_a_missing_bucket(server: &TestServer) {
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let mut wrong = Vec::new();
    for (method, path, body) in requests_that_name_a_bucket(GHOST) {
        let url = format!("{ep}{path}");
        let req = match method {
            "POST" => admin.post(url),
            _ => admin.get(url),
        };
        let req = match body {
            Some(b) => req.json(&b),
            None => req,
        };
        let resp = req.send().await.unwrap();
        let status = resp.status();
        let text = resp.text().await.unwrap();
        if status != StatusCode::NOT_FOUND
            || !text.contains("This bucket no longer exists.")
            || !text.contains("\"entity\":\"bucket\"")
        {
            wrong.push(format!("{method} {path} -> {status} {text}"));
        }
    }
    assert!(wrong.is_empty(), "not 404:\n{}", wrong.join("\n"));
    // By design: the create dialog previews a bucket that does not exist yet.
    let preview = admin
        .get(format!(
            "{ep}/_/api/admin/buckets/{GHOST}/encryption-preview?backend=default"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(preview.status(), StatusCode::OK);
    // By design: a job for several buckets answers per bucket.
    for kind in ["reencrypt", "backfill-metadata"] {
        let body: Value = admin
            .post(format!("{ep}/_/api/admin/jobs"))
            .json(&json!({ "kind": kind, "params": { "buckets": [GHOST] } }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            body["errors"][0]["error"], "bucket not found",
            "{kind}: {body}"
        );
    }
}

/// A bucket name that no backend takes is the caller's plain 400 on every admin route that names one, never a 404 or a 500.
#[tokio::test]
async fn every_bucket_route_answers_a_plain_400_for_a_bad_bucket_name() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let mut wrong = Vec::new();
    for (method, path, body) in requests_that_name_a_bucket("ab") {
        // The rule routes name a rule, not a bucket.
        if path.contains("/preview") {
            continue;
        }
        let url = format!("{ep}{path}");
        let req = match method {
            "POST" => admin.post(url),
            _ => admin.get(url),
        };
        let req = match body {
            Some(b) => req.json(&b),
            None => req,
        };
        let resp = req.send().await.unwrap();
        let status = resp.status();
        let text = resp.text().await.unwrap();
        if status != StatusCode::BAD_REQUEST
            || !text.contains("3 to 63 characters (this one has 2).")
            || text.contains("internal")
        {
            wrong.push(format!("{method} {path} -> {status} {text}"));
        }
    }
    assert!(wrong.is_empty(), "not a plain 400:\n{}", wrong.join("\n"));
}

/// A lifecycle rule on a bucket that does not exist (a save accepts it with a warning).
const GHOST_RULE_YAML: &str = r#"
lifecycle:
  enabled: true
  tick_interval: "1h"
  rules:
    - name: ghost-rule
      enabled: true
      bucket: ghostbucket
      prefix: ""
      action:
        type: delete
      expire_after: "1d"
      batch_size: 100
      include_globs: []
      exclude_globs: []
"#;

#[tokio::test]
async fn every_bucket_route_answers_404_for_a_missing_bucket_on_the_filesystem() {
    let server = TestServer::builder()
        .extra_yaml_storage_section(GHOST_RULE_YAML)
        .build()
        .await;
    assert_every_bucket_route_answers_404_for_a_missing_bucket(&server).await;
}

/// Needs MinIO.
#[tokio::test]
async fn every_bucket_route_answers_404_for_a_missing_bucket_on_s3() {
    skip_unless_minio!();
    let server = TestServer::builder()
        .s3_endpoint(&common::minio_endpoint_url())
        .env("DGP_BACKEND_ALLOW_LOCAL", "true")
        .extra_yaml_storage_section(GHOST_RULE_YAML)
        .build()
        .await;
    assert_every_bucket_route_answers_404_for_a_missing_bucket(&server).await;
}

const BAD_NAME_RULE_YAML: &str = r#"
lifecycle:
  enabled: true
  tick_interval: "1h"
  rules:
    - name: lc-ab
      enabled: true
      bucket: ab
      prefix: ""
      action:
        type: delete
      expire_after: "1d"
      batch_size: 100
      include_globs: []
      exclude_globs: []
"#;

/// A rule that names a bucket no backend takes (it was written before the save refused it): its preview is a plain 400, never the scrubbed 500.
#[tokio::test]
async fn the_preview_of_a_rule_with_a_bad_bucket_name_is_a_plain_400() {
    let server = TestServer::builder()
        .extra_yaml_storage_section(BAD_NAME_RULE_YAML)
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let resp = admin
        .post(format!(
            "{ep}/_/api/admin/jobs/lifecycle:lc-ab/preview?fresh=true"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(
        body["message"],
        "The bucket name \"ab\" is not valid. A bucket name has 3 to 63 characters (this one has 2).",
        "{body}"
    );
}

/// A refused admin body is a 400 with one plain sentence that names the field and the rule: no serde text, no `invalid ...` fragment.
#[tokio::test]
async fn a_refused_user_body_says_the_field_and_the_rule() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let cases = [
        (json!({ "name": "" }), "User name cannot be blank."),
        (
            json!({ "name": "", "access_key_id": "" }),
            "User name cannot be blank.",
        ),
        (json!({ "name": "  " }), "User name cannot be blank."),
        (
            json!({ "name": "ok-name", "access_key_id": "" }),
            "The access key ID must not be empty, and must use ASCII characters and no spaces.",
        ),
        (
            json!({ "name": "ok-name", "access_key_id": "has space" }),
            "The access key ID must not be empty, and must use ASCII characters and no spaces.",
        ),
        (
            json!({ "name": "ok-name", "access_key_id": "AB" }),
            "The access key ID must have at least 16 characters, use ASCII characters and have no spaces, \
             and must not start with ext: or DISABLED-DUPLICATE-.",
        ),
        (json!({ "name": 123 }), "The field \"name\" must be text."),
        (
            json!({ "name": "ok-name", "enabled": "yes" }),
            "The field \"enabled\" must be true or false.",
        ),
        (
            json!({ "name": "ok-name", "permissions": "all" }),
            "The field \"permissions\" must be a list.",
        ),
        (json!({}), "The field \"name\" is required."),
    ];
    for (body, expected) in cases {
        let resp = admin
            .post(format!("{ep}/_/api/admin/users"))
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{body}");
        let answer: Value = resp.json().await.unwrap();
        let message = answer["message"].as_str().unwrap();
        assert!(message.contains(expected), "{body}: {message}");
        assert!(
            !message.contains("invalid type")
                && !message.contains("expected ")
                && !message.contains('`'),
            "{body}: {message}"
        );
    }
}

/// A path id that is no number is a 400 with a JSON body and a plain sentence, as for the body and the query.
#[tokio::test]
async fn a_path_id_that_is_no_number_is_a_plain_400() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    for (method, path) in [
        ("PUT", "users/abc"),
        ("DELETE", "groups/abc"),
        ("POST", "event-outbox/abc/requeue"),
    ] {
        let resp = admin
            .request(method.parse().unwrap(), format!("{ep}/_/api/admin/{path}"))
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{method} {path}");
        let answer: Value = resp
            .json()
            .await
            .unwrap_or_else(|e| panic!("{method} {path}: not JSON: {e}"));
        let message = answer["message"].as_str().unwrap();
        assert!(
            message.contains("must be a whole number") && !message.contains('`'),
            "{method} {path}: {message}"
        );
    }
}

/// Every versioned write (the list `src/api/admin/row_version.rs` pins as
/// `VERSIONED_WRITES`) refuses a missing version (428), a version of the
/// wrong type in the header or any `version` field in the body (400) and a
/// stale version (409), and writes nothing in each case.
#[tokio::test]
async fn every_versioned_write_needs_a_current_version() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let api = |p: &str| format!("{ep}/_/api/admin{p}");
    let dana = create_user(
        &admin,
        &ep,
        "dana",
        json!([{ "actions": ["read"], "resources": ["*"] }]),
    )
    .await;
    let uid = dana["id"].as_i64().unwrap();
    let post = |p: &str, body: Value| {
        let req = admin.post(api(p)).json(&body);
        async move {
            let r = req.send().await.unwrap();
            assert_eq!(
                r.status(),
                StatusCode::CREATED,
                "{}",
                r.text().await.unwrap()
            );
            r.json::<Value>().await.unwrap()
        }
    };
    let gid = post("/groups", json!({ "name": "Engineering" })).await["id"]
        .as_i64()
        .unwrap();
    let pid = post(
        "/ext-auth/providers",
        json!({ "name": "corp-sso", "provider_type": "oidc", "enabled": false,
                "client_id": "client", "client_secret": "secret-0123456789",
                "issuer_url": "https://idp.example.com" }),
    )
    .await["id"]
        .as_i64()
        .unwrap();
    let rid = post(
        "/ext-auth/mappings",
        json!({ "match_type": "email_domain", "match_value": "example.com", "group_id": gid }),
    )
    .await["id"]
        .as_i64()
        .unwrap();
    let export = admin
        .get(api("/config/declarative-iam-export?include_secrets=true"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let yaml = serde_json::from_str::<Value>(&export)
        .ok()
        .and_then(|v| v["yaml"].as_str().map(str::to_string))
        .unwrap_or(export);

    use reqwest::Method;
    let routes: Vec<(Method, String, Option<Value>)> = vec![
        (
            Method::PUT,
            format!("/users/{uid}"),
            Some(json!({ "name": "dana2" })),
        ),
        (
            Method::POST,
            format!("/users/{uid}/rotate-keys"),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/users/{uid}/clone"),
            Some(json!({ "name": "dana-copy" })),
        ),
        (Method::DELETE, format!("/users/{uid}"), None),
        (
            Method::POST,
            format!("/groups/{gid}/clone"),
            Some(json!({ "name": "eng-copy" })),
        ),
        (
            Method::PUT,
            format!("/groups/{gid}"),
            Some(json!({ "description": "x" })),
        ),
        (
            Method::POST,
            format!("/groups/{gid}/members"),
            Some(json!({ "user_id": uid })),
        ),
        (Method::DELETE, format!("/groups/{gid}/members/{uid}"), None),
        (Method::DELETE, format!("/groups/{gid}"), None),
        (
            Method::PUT,
            format!("/ext-auth/providers/{pid}"),
            Some(json!({ "display_name": "x" })),
        ),
        (Method::DELETE, format!("/ext-auth/providers/{pid}"), None),
        (
            Method::PUT,
            format!("/ext-auth/mappings/{rid}"),
            Some(json!({ "priority": 5 })),
        ),
        (Method::DELETE, format!("/ext-auth/mappings/{rid}"), None),
        (
            Method::POST,
            "/config/declarative-iam-apply".into(),
            Some(json!({ "yaml": yaml })),
        ),
    ];
    let state = || async {
        let mut all = Vec::new();
        for p in [
            "/users",
            "/groups",
            "/ext-auth/providers",
            "/ext-auth/mappings",
        ] {
            all.push(
                admin
                    .get(api(p))
                    .send()
                    .await
                    .unwrap()
                    .text()
                    .await
                    .unwrap(),
            );
        }
        all
    };
    let before = state().await;
    let stale = "0".repeat(32);
    let mut wrong = Vec::new();
    for (method, path, body) in &routes {
        type Case<'a> = (&'a str, Option<String>, Option<Value>, StatusCode, &'a str);
        let mut cases: Vec<Case> = vec![
            (
                "no version",
                None,
                body.clone(),
                StatusCode::PRECONDITION_REQUIRED,
                "version_required",
            ),
            (
                "number",
                Some("123".into()),
                body.clone(),
                StatusCode::BAD_REQUEST,
                "invalid_version",
            ),
            (
                "bool",
                Some("true".into()),
                body.clone(),
                StatusCode::BAD_REQUEST,
                "invalid_version",
            ),
            (
                "stale",
                Some(format!("\"{stale}\"")),
                body.clone(),
                StatusCode::CONFLICT,
                "stale_version",
            ),
        ];
        if let Some(b) = body {
            for v in [json!(5), json!(true), json!(stale)] {
                let mut with = b.clone();
                with["version"] = v;
                cases.push((
                    "body version",
                    Some("*".into()),
                    Some(with),
                    StatusCode::BAD_REQUEST,
                    "invalid_version",
                ));
            }
        }
        for (what, header, body, status, code) in cases {
            let mut req = admin.request(method.clone(), api(path));
            if let Some(h) = header {
                req = req.header("if-match", h);
            }
            if let Some(b) = body {
                req = req.json(&b);
            }
            let r = req.send().await.unwrap();
            let got = r.status();
            let v: Value = r.json().await.unwrap_or(Value::Null);
            if got != status || v["error"] != code {
                wrong.push(format!("{method} {path} {what}: {got} {v}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert_eq!(state().await, before, "a refused write changed a row");
}

/// Test Connection of an endpoint that the proxy refuses says so in a plain
/// sentence with the kind `endpoint`, not `credentials`, and names no setting.
#[tokio::test]
async fn test_connection_of_a_refused_endpoint_is_an_endpoint_error() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let v: Value = admin
        .post(format!("{ep}/_/api/admin/test-s3"))
        .json(&json!({
            "endpoint": "http://169.254.169.254",
            "access_key_id": "AKTEST", "secret_access_key": "secret-0123456789",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["success"], false, "{v}");
    assert_eq!(v["error_kind"], "endpoint", "{v}");
    let text = v["error"].as_str().unwrap();
    assert!(text.contains("server configuration"), "{text}");
    assert!(
        !text.contains("allow_local") && !text.contains("DGP_"),
        "{text}"
    );
}

/// One IAM write of the table below: method, path and body.
struct OwnAdminCase {
    name: &'static str,
    /// The caller's admin right comes from a group (`grp`), not from its own rules.
    via_group: bool,
    request: fn(me: i64, grp: i64, deny: i64) -> (reqwest::Method, String, Value),
}

/// The users and groups as the bootstrap admin reads them.
async fn iam_rows(admin: &reqwest::Client, ep: &str) -> (Value, Value) {
    let get = |p: &'static str| async move {
        admin
            .get(format!("{ep}/_/api/admin/{p}"))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };
    (get("users").await, get("groups").await)
}

/// An IAM admin's own write that would remove its own admin right is
/// refused (409 `own_identity`) and changes nothing; the same write by the
/// bootstrap admin is accepted. One row per write path that can do it.
#[tokio::test]
async fn an_iam_write_that_removes_the_callers_own_admin_right_is_refused() {
    use reqwest::Method;
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let read_only = json!([{ "actions": ["read"], "resources": ["*"] }]);
    let cases: Vec<OwnAdminCase> = vec![
        OwnAdminCase {
            name: "user PUT with read-only rules",
            via_group: false,
            request: |me, _, _| {
                let body = json!({ "permissions": [{ "actions": ["read"], "resources": ["*"] }] });
                (Method::PUT, format!("users/{me}"), body)
            },
        },
        OwnAdminCase {
            name: "user PUT with an admin rule for other addresses",
            via_group: false,
            request: |me, _, _| {
                let rule = json!({ "actions": ["*"], "resources": ["*"],
                    "conditions": { "IpAddress": { "aws:SourceIp": "203.0.113.0/24" } } });
                (
                    Method::PUT,
                    format!("users/{me}"),
                    json!({ "permissions": [rule] }),
                )
            },
        },
        OwnAdminCase {
            name: "user PUT disable",
            via_group: false,
            request: |me, _, _| {
                (
                    Method::PUT,
                    format!("users/{me}"),
                    json!({ "enabled": false }),
                )
            },
        },
        OwnAdminCase {
            name: "users PATCH disable",
            via_group: false,
            request: |me, _, _| {
                // `versioned` fills in the stored version before the send.
                let body = json!({ "users": [{ "id": me }], "enabled": false });
                (Method::PATCH, "users".into(), body)
            },
        },
        OwnAdminCase {
            name: "user DELETE",
            via_group: false,
            request: |me, _, _| (Method::DELETE, format!("users/{me}"), Value::Null),
        },
        OwnAdminCase {
            name: "group create with the caller in a deny group",
            via_group: false,
            request: |me, _, _| {
                let body = json!({ "name": format!("deny-new-{me}"), "member_ids": [me],
                    "permissions": [{ "effect": "Deny", "actions": ["*"], "resources": ["*"] }] });
                (Method::POST, "groups".into(), body)
            },
        },
        OwnAdminCase {
            name: "member add to a deny group",
            via_group: false,
            request: |me, _, deny| {
                let body = json!({ "user_id": me });
                (Method::POST, format!("groups/{deny}/members"), body)
            },
        },
        OwnAdminCase {
            name: "group PUT adds the caller to a deny group",
            via_group: false,
            request: |me, _, deny| {
                let body = json!({ "add_member_ids": [me] });
                (Method::PUT, format!("groups/{deny}"), body)
            },
        },
        OwnAdminCase {
            name: "group PUT with read-only rules",
            via_group: true,
            request: |_, grp, _| {
                let body = json!({ "permissions": [{ "actions": ["read"], "resources": ["*"] }] });
                (Method::PUT, format!("groups/{grp}"), body)
            },
        },
        OwnAdminCase {
            name: "group PUT removes the caller",
            via_group: true,
            request: |me, grp, _| {
                let body = json!({ "remove_member_ids": [me] });
                (Method::PUT, format!("groups/{grp}"), body)
            },
        },
        OwnAdminCase {
            name: "group DELETE",
            via_group: true,
            request: |_, grp, _| (Method::DELETE, format!("groups/{grp}"), Value::Null),
        },
        OwnAdminCase {
            name: "member remove",
            via_group: true,
            request: |me, grp, _| {
                (
                    Method::DELETE,
                    format!("groups/{grp}/members/{me}"),
                    Value::Null,
                )
            },
        },
    ];
    let group = |name: String, perms: Value, members: Vec<i64>| {
        let admin = admin.clone();
        let ep = ep.clone();
        async move {
            let (code, g) = json_of(
                admin
                    .post(format!("{ep}/_/api/admin/groups"))
                    .json(&json!({ "name": name, "permissions": perms, "member_ids": members }))
                    .send()
                    .await
                    .unwrap(),
            )
            .await;
            assert_eq!(code, StatusCode::CREATED, "{g}");
            g["id"].as_i64().unwrap()
        }
    };
    let send = |c: &reqwest::Client, (method, path, body): (Method, String, Value)| {
        let req = c
            .request(method, format!("{ep}/_/api/admin/{path}"))
            .header("if-match", "*");
        let req = if body.is_null() { req } else { req.json(&body) };
        req.send()
    };
    let mut failed = Vec::new();
    for (i, case) in cases.iter().enumerate() {
        let name = case.name;
        let mine = if case.via_group {
            json!([])
        } else {
            admin_perms()
        };
        let me_user = create_user(&admin, &ep, &format!("self-{i}"), mine).await;
        let me = me_user["id"].as_i64().unwrap();
        let members = if case.via_group { vec![me] } else { vec![] };
        let grp = group(format!("adm-{i}"), admin_perms(), members).await;
        let deny_rule = json!([{ "effect": "Deny", "actions": ["*"], "resources": ["*"] }]);
        let deny = group(format!("deny-{i}"), deny_rule, vec![]).await;
        let client = signed_in_as(&ep, &me_user).await;

        let (admin_ref, ep_ref) = (&admin, &ep);
        let versioned = |(m, p, mut b): (Method, String, Value)| async move {
            if p == "users" {
                b["users"] = versions_of(admin_ref, ep_ref, &[me]).await;
            }
            (m, p, b)
        };
        let before = iam_rows(&admin, &ep).await;
        let req = versioned((case.request)(me, grp, deny)).await;
        let (code, v) = json_of(send(&client, req).await.unwrap()).await;
        let refused = code == StatusCode::CONFLICT
            && v["error"] == "own_identity"
            && v["message"]
                .as_str()
                .is_some_and(|m| m.contains(&format!("self-{i}")));
        if !refused {
            failed.push(format!("{name}: {code} {v}"));
            continue;
        }
        if iam_rows(&admin, &ep).await != before {
            failed.push(format!("{name}: a row changed"));
        }
        let r = client
            .get(format!("{ep}/_/api/admin/config"))
            .send()
            .await
            .unwrap();
        if r.status() != StatusCode::OK {
            failed.push(format!("{name}: the caller lost the admin pages"));
        }
        let req = versioned((case.request)(me, grp, deny)).await;
        let (code, v) = json_of(send(&admin, req).await.unwrap()).await;
        if !code.is_success() {
            failed.push(format!("{name} by the bootstrap admin: {code} {v}"));
        }
    }
    assert!(
        failed.is_empty(),
        "rows that failed:\n{}",
        failed.join("\n")
    );
    // A write that keeps the caller's admin right goes through.
    let me_user = create_user(&admin, &ep, "self-keeps", admin_perms()).await;
    let me = me_user["id"].as_i64().unwrap();
    let client = signed_in_as(&ep, &me_user).await;
    let keep = json!({ "name": "self-kept", "permissions": [
        { "actions": ["*"], "resources": ["*"] }, { "actions": ["read"], "resources": ["*"] }] });
    let (code, v) = json_of(
        send(&client, (Method::PUT, format!("users/{me}"), keep))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v}");
    let (code, v) = json_of(
        send(
            &client,
            (
                Method::PUT,
                format!("users/{me}"),
                json!({ "permissions": read_only }),
            ),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::CONFLICT, "{v}");
    assert!(v["message"].as_str().unwrap().contains("self-kept"), "{v}");
}

// ── IAM bodies refuse an unknown field ─────────────────────────────────

/// One row per IAM body path: a body with a field the proxy does not know
/// (a misspelled one included) is refused, and the answer names the field.
#[tokio::test]
async fn every_iam_body_refuses_an_unknown_field() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let user = create_user(&admin, &ep, "strict-u", json!([])).await;
    let uid = user["id"].as_i64().unwrap();
    let (code, g) = json_of(
        admin
            .post(format!("{ep}/_/api/admin/groups"))
            .json(&json!({ "name": "strict-g" }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::CREATED, "{g}");
    let gid = g["id"].as_i64().unwrap();
    let (code, p) = json_of(
        admin
            .post(format!("{ep}/_/api/admin/ext-auth/providers"))
            .json(&json!({ "name": "strict-p", "provider_type": "oidc",
                           "issuer_url": "https://idp.example.com" }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::CREATED, "{p}");
    let pid = p["id"].as_i64().unwrap();
    let (code, r) = json_of(
        admin
            .post(format!("{ep}/_/api/admin/ext-auth/mappings"))
            .json(
                &json!({ "match_type": "email_domain", "match_value": "example.com",
                           "group_id": gid }),
            )
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(code, StatusCode::CREATED, "{r}");
    let rid = r["id"].as_i64().unwrap();

    let misspelled = json!([{ "actions": ["read"], "resources": ["b/*"],
                              "conditoins": { "IpAddress": { "aws:SourceIp": "10.0.0.0/8" } } }]);
    let bad_key = json!([{ "actions": ["read"], "resources": ["b/*"],
                           "conditions": { "StringNotLike": { "s3:prefx": "secret/*" } } }]);
    let yaml_perm = "access:\n  iam_users:\n    - name: y\n      access_key_id: AKIAYSTRICT\n      \
                     secret_access_key: ysecret-ysecret\n      permissions:\n        - actions: [read]\n          \
                     resources: ['b/*']\n          conditoins: {}\n";
    // The running document with one user whose permission has the misspelled field.
    let exported = admin
        .get(format!("{ep}/_/api/admin/config/export"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let mut doc: serde_yaml::Value = serde_yaml::from_str(&exported).unwrap();
    let access = doc
        .as_mapping_mut()
        .unwrap()
        .entry("access".into())
        .or_insert_with(|| serde_yaml::Value::Mapping(Default::default()));
    access.as_mapping_mut().unwrap().insert(
        "iam_users".into(),
        serde_yaml::from_str::<serde_yaml::Value>(yaml_perm).unwrap()["access"]["iam_users"]
            .clone(),
    );
    let config_doc = serde_yaml::to_string(&doc).unwrap();
    let (code, v) = json_of(
        admin
            .post(format!("{ep}/_/api/admin/config/validate"))
            .json(&json!({ "yaml": config_doc.replace("conditoins", "conditions") }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert!(
        code.is_success() && v["ok"] == true,
        "the control document validates: {code} {v}"
    );
    let backup = json!({ "version": 2, "groups": [], "users": [{
        "id": 7, "name": "bk", "access_key_id": "AKIABKSTRICT", "secret_access_key": "bksecret-bksecret",
        "enabled": true, "group_ids": [], "permissions": misspelled }] });
    let rows: Vec<(&str, reqwest::Method, String, Value, &str)> = vec![
        (
            "create user: top",
            reqwest::Method::POST,
            "/users".into(),
            json!({ "name": "n1", "enabld": true }),
            "enabld",
        ),
        (
            "create user: permission",
            reqwest::Method::POST,
            "/users".into(),
            json!({ "name": "n2", "permissions": misspelled }),
            "conditoins",
        ),
        (
            "create user: condition key",
            reqwest::Method::POST,
            "/users".into(),
            json!({ "name": "n3", "permissions": bad_key }),
            "s3:prefx",
        ),
        (
            "update user: top",
            reqwest::Method::PUT,
            format!("/users/{uid}"),
            json!({ "permissons": [] }),
            "permissons",
        ),
        (
            "update user: permission",
            reqwest::Method::PUT,
            format!("/users/{uid}"),
            json!({ "permissions": misspelled }),
            "conditoins",
        ),
        (
            "rotate keys",
            reqwest::Method::POST,
            format!("/users/{uid}/rotate-keys"),
            json!({ "access_key": "AKIAX" }),
            "access_key",
        ),
        (
            "clone user",
            reqwest::Method::POST,
            format!("/users/{uid}/clone"),
            json!({ "copy_groups": false }),
            "copy_groups",
        ),
        (
            "create group: permission",
            reqwest::Method::POST,
            "/groups".into(),
            json!({ "name": "g2", "permissions": misspelled }),
            "conditoins",
        ),
        (
            "update group: top",
            reqwest::Method::PUT,
            format!("/groups/{gid}"),
            json!({ "members": [uid] }),
            "members",
        ),
        (
            "update group: permission",
            reqwest::Method::PUT,
            format!("/groups/{gid}"),
            json!({ "permissions": misspelled }),
            "conditoins",
        ),
        (
            "clone group",
            reqwest::Method::POST,
            format!("/groups/{gid}/clone"),
            json!({ "copy_member": true }),
            "copy_member",
        ),
        (
            "add member",
            reqwest::Method::POST,
            format!("/groups/{gid}/members"),
            json!({ "user_id": uid, "role": "x" }),
            "role",
        ),
        (
            "create provider",
            reqwest::Method::POST,
            "/ext-auth/providers".into(),
            json!({ "name": "p2", "provider_type": "oidc", "client_secrte": "x" }),
            "client_secrte",
        ),
        (
            "update provider",
            reqwest::Method::PUT,
            format!("/ext-auth/providers/{pid}"),
            json!({ "issuer": "https://x" }),
            "issuer",
        ),
        (
            "create mapping",
            reqwest::Method::POST,
            "/ext-auth/mappings".into(),
            json!({ "match_type": "email_exact", "match_value": "a@b.c", "group_id": gid, "provider": "x" }),
            "provider",
        ),
        (
            "update mapping",
            reqwest::Method::PUT,
            format!("/ext-auth/mappings/{rid}"),
            json!({ "match_typ": "email_exact" }),
            "match_typ",
        ),
        (
            "preview mapping",
            reqwest::Method::POST,
            "/ext-auth/mappings/preview".into(),
            json!({ "email": "a@b.c", "provider": "x" }),
            "provider",
        ),
        (
            "declarative validate: body",
            reqwest::Method::POST,
            "/config/declarative-iam-validate".into(),
            json!({ "yaml": "access: {}\n", "dry": true }),
            "dry",
        ),
        (
            "declarative validate: permission",
            reqwest::Method::POST,
            "/config/declarative-iam-validate".into(),
            json!({ "yaml": yaml_perm }),
            "conditoins",
        ),
        (
            "config validate: permission",
            reqwest::Method::POST,
            "/config/validate".into(),
            json!({ "yaml": config_doc }),
            "conditoins",
        ),
        (
            "section validate: permission",
            reqwest::Method::POST,
            "/config/section/access/validate".into(),
            json!({ "iam_users": [{ "name": "y", "access_key_id": "AKIAYSTRICT", "secret_access_key": "ysecret-ysecret",
                                    "permissions": misspelled }] }),
            "conditoins",
        ),
        (
            "backup restore: permission",
            reqwest::Method::POST,
            "/backup".into(),
            backup,
            "conditoins",
        ),
        (
            "backup restore: top",
            reqwest::Method::POST,
            "/backup".into(),
            json!({ "version": 2, "users": [], "groups": [], "mapping_rule": [] }),
            "mapping_rule",
        ),
    ];
    let mut wrong = Vec::new();
    for (name, method, path, body, field) in rows {
        let (code, v) = json_of(
            admin
                .request(method, format!("{ep}/_/api/admin{path}"))
                .header("if-match", "*")
                .json(&body)
                .send()
                .await
                .unwrap(),
        )
        .await;
        let text = v.to_string();
        // The name as a whole word (`access_key` must not match `access_key_id`).
        let named = text.match_indices(field).any(|(i, _)| {
            let ident = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == ':';
            !text[..i].ends_with(ident) && !text[i + field.len()..].starts_with(ident)
        });
        if code.is_success() || !named {
            wrong.push(format!("{name}: {code} {text}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "accepted or unnamed:\n{}",
        wrong.join("\n")
    );
    // Nothing of the refused bodies was stored.
    let users: Value = admin
        .get(format!("{ep}/_/api/admin/users"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let names: Vec<&str> = users
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|u| u["name"].as_str())
        .collect();
    assert!(
        !names.iter().any(|n| ["n1", "n2", "n3", "bk"].contains(n)),
        "{names:?}"
    );
}

/// Rows a sync merge kept aside: listed with a named line, a restore waits
/// for the held group of its uid, then puts the rule back; a discard drops a
/// row; a session without admin rights reaches neither.
#[tokio::test]
async fn kept_aside_rows_are_listed_restored_and_discarded() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let api = |p: &str| format!("{ep}/_/api/admin{p}");
    let g_uid = "57575757575757575757575757575757";
    let group = json!({
        "table": "groups",
        "row": { "uid": g_uid, "name": "s57-g", "description": "" },
        "children": [],
    });
    let rule = json!({
        "table": "group_mapping_rules",
        "row": {
            "group_id": g_uid, "match_field": "email", "match_type": "email_domain",
            "match_value": "s57.example", "priority": 0, "provider_id": null, "rule_uid": "u57",
        },
        "children": [],
    });
    let member = json!({
        "table": "group_members",
        "row": { "group_id": g_uid, "origin": "admin", "user_id": "75757575757575757575757575757575" },
        "children": [],
    });
    config_db_batch(
        &server,
        &format!(
            "INSERT INTO iam_held_rows (hold_key, source_table, payload) VALUES \
             ('groups:k0', 'groups', '{group}'), \
             ('group_mapping_rules:k1', 'group_mapping_rules', '{rule}'), \
             ('group_members:k2', 'group_members', '{member}'), \
             ('later_table:k3', 'later_table', '{{}}');"
        ),
    );
    let (code, v) = json_of(admin.get(api("/iam/held")).send().await.unwrap()).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    let rows = v["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 4, "{v}");
    // A row of a table this release does not know: listed, never restored, discarded.
    let odd = rows.iter().find(|r| r["key"] == "later_table:k3").unwrap();
    assert_eq!(odd["kind"], "unreadable", "{v}");
    assert!(
        odd["blocked_by"]
            .as_str()
            .unwrap()
            .contains("cannot restore"),
        "{v}"
    );
    let odd_restore = admin.post(api("/iam/held/later_table:k3/restore"));
    let (code, v) = json_of(odd_restore.send().await.unwrap()).await;
    assert_eq!(code, StatusCode::CONFLICT, "{v}");
    let odd_discard = admin.delete(api("/iam/held/later_table:k3"));
    assert_eq!(
        odd_discard.send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    let first = rows.iter().find(|r| r["kind"] == "mapping_rule").unwrap();
    assert_eq!(
        first["label"],
        "Sign-in mapping rule email domain s57.example → group s57-g"
    );
    assert_eq!(
        first["blocked_by"],
        "Group s57-g (the one this change was for) no longer exists. Restore it first, or \
         discard this change."
    );

    let restore = || admin.post(api("/iam/held/group_mapping_rules:k1/restore"));
    let (code, v) = json_of(restore().send().await.unwrap()).await;
    assert_eq!(code, StatusCode::CONFLICT, "{v}");
    assert!(
        v["message"].as_str().unwrap().contains("Restore it first"),
        "{v}"
    );
    let group_restore = admin.post(api("/iam/held/groups:k0/restore"));
    let (code, v) = json_of(group_restore.send().await.unwrap()).await;
    assert_eq!(code, StatusCode::NO_CONTENT, "{v}");
    let (code, v) = json_of(restore().send().await.unwrap()).await;
    assert_eq!(code, StatusCode::NO_CONTENT, "{v}");
    let (_, rules) = json_of(admin.get(api("/ext-auth/mappings")).send().await.unwrap()).await;
    assert!(rules.to_string().contains("s57.example"), "{rules}");
    assert_audited(&admin, &ep, "iam_held_restore", "s57.example").await;
    let (code, v) = json_of(restore().send().await.unwrap()).await;
    assert_eq!(code, StatusCode::NOT_FOUND, "{v}");
    assert_eq!(v["error"], "not_found", "{v}");
    assert_eq!(v["entity"], "held_row", "{v}");

    let reader = create_user(
        &admin,
        &ep,
        "s57-reader",
        json!([{ "actions": ["read", "list"], "resources": ["*"] }]),
    )
    .await;
    let lift = reqwest::Client::builder()
        .cookie_store(true)
        .no_proxy()
        .build()
        .unwrap();
    let resp = lift
        .post(api("/session/browser-connect"))
        .json(&json!({
            "access_key_id": reader["access_key_id"],
            "secret_access_key": reader["secret_access_key"],
            "endpoint": ep, "bucket": "", "region": "us-east-1",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    for req in [
        lift.get(api("/iam/held")),
        lift.delete(api("/iam/held/group_members:k2")),
        lift.post(api("/iam/held/group_members:k2/restore")),
    ] {
        assert_eq!(req.send().await.unwrap().status(), StatusCode::FORBIDDEN);
    }

    let discard = || admin.delete(api("/iam/held/group_members:k2"));
    let (code, v) = json_of(discard().send().await.unwrap()).await;
    assert_eq!(code, StatusCode::NO_CONTENT, "{v}");
    assert_audited(
        &admin,
        &ep,
        "iam_held_discard",
        "a deleted user in group s57-g",
    )
    .await;
    let (code, _) = json_of(discard().send().await.unwrap()).await;
    assert_eq!(code, StatusCode::NOT_FOUND);
    let (_, v) = json_of(admin.get(api("/iam/held")).send().await.unwrap()).await;
    assert_eq!(v["rows"], json!([]));
}
