// SPDX-License-Identifier: BUSL-1.1

//! The delayed delete of the new interface (#216): a delete job that waits
//! `delay_secs` before it runs, so that Undo (a cancel of the job) can stop
//! it. Each key may carry the ETag the browser saw: an object written again
//! during the delay is kept and reported as changed. S3 client deletes stay
//! immediate.

use crate::common;

use common::{admin_http_client, TestServer};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

async fn put(http: &common::S3Http, ep: &str, bucket: &str, key: &str, body: Vec<u8>) -> String {
    let r = http
        .put(format!("{ep}/{bucket}/{key}"))
        .body(body)
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success(), "PUT {key}: {}", r.status());
    etag_of(http, ep, bucket, key)
        .await
        .expect("the object exists")
}

/// The object's ETag, `None` when it does not exist.
async fn etag_of(http: &common::S3Http, ep: &str, bucket: &str, key: &str) -> Option<String> {
    let r = http
        .head(format!("{ep}/{bucket}/{key}"))
        .send()
        .await
        .unwrap();
    match r.status().as_u16() {
        404 => None,
        200 => Some(r.headers()["etag"].to_str().unwrap().to_string()),
        s => panic!("HEAD {key}: {s}"),
    }
}

/// The LastModified a LIST shows for `key`, in unix ms (what the browser sends).
async fn listed_modified_ms(server: &TestServer, key: &str) -> i64 {
    let page = server
        .s3_client()
        .await
        .list_objects_v2()
        .bucket(server.bucket())
        .prefix(key)
        .send()
        .await
        .unwrap();
    let obj = page
        .contents()
        .iter()
        .find(|o| o.key() == Some(key))
        .expect("listed");
    obj.last_modified().unwrap().to_millis().unwrap()
}

/// Start a delayed delete of `keys` as `client`: the start answer.
async fn start_delayed(client: &reqwest::Client, ep: &str, params: Value) -> (u16, Value) {
    let resp = common::start_job(client, ep, "delete", params).await;
    let status = resp.status().as_u16();
    let body: Value = resp.json().await.unwrap_or(Value::Null);
    (status, body)
}

async fn start_delayed_ok(client: &reqwest::Client, ep: &str, params: Value) -> (i64, i64) {
    let (status, body) = start_delayed(client, ep, params).await;
    assert_eq!(status, 202, "{body}");
    (
        body["job_id"].as_i64().expect("job_id"),
        body["not_before"].as_i64().expect("not_before"),
    )
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// Wait until `key` is gone; panics after `secs`.
async fn wait_gone(http: &common::S3Http, ep: &str, bucket: &str, key: &str, secs: u64) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while etag_of(http, ep, bucket, key).await.is_some() {
        assert!(
            Instant::now() < deadline,
            "{key} was not deleted in {secs}s"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn deleted_events(outbox: &Value, key: &str) -> usize {
    outbox["rows"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter(|e| e["kind"] == "ObjectDeleted" && e["key"] == key)
                .count()
        })
        .unwrap_or(0)
}

/// IAM user `dana` (read, write, delete, list on `<bucket>/dana/*`) and a
/// browser session of hers: the client and the created user.
async fn dana_session(admin: &reqwest::Client, ep: &str, bucket: &str) -> (reqwest::Client, Value) {
    let resp = admin
        .post(format!("{ep}/_/api/admin/users"))
        .json(&json!({
            "name": "dana",
            "permissions": [{
                "actions": ["read", "write", "delete", "list"],
                "resources": [format!("{bucket}/dana/*")]
            }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 201);
    let user: Value = resp.json().await.unwrap();
    let dana = reqwest::Client::builder()
        .cookie_store(true)
        .no_proxy()
        .build()
        .unwrap();
    let resp = dana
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
    assert_eq!(resp.status().as_u16(), 200);
    (dana, user)
}

/// The bucket status `bulk` list as `client`: `(job id, own)` per job.
async fn bulk_own(client: &reqwest::Client, ep: &str, bucket: &str) -> Vec<(i64, Value)> {
    let v: Value = client
        .get(format!("{ep}/_/api/admin/jobs/bucket/{bucket}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    v["bulk"]
        .as_array()
        .unwrap_or_else(|| panic!("no bulk list: {v}"))
        .iter()
        .map(|j| (j["id"].as_i64().unwrap(), j["own"].clone()))
        .collect()
}

/// A job is `own` only for the browser session that started it: an admin
/// may cancel every job, but its own notice and Undo are for its own
/// deletes, and two bootstrap sessions (one principal) are two owners.
#[tokio::test]
async fn only_the_session_that_started_a_delete_sees_it_as_its_own() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let bucket = server.bucket();
    let http = server.http();
    let admin = admin_http_client(&ep).await;
    let other_admin = admin_http_client(&ep).await;
    let (dana, _) = dana_session(&admin, &ep, bucket).await;
    for key in ["dana/a.txt", "b.txt"] {
        put(&http, &ep, bucket, key, b"x".to_vec()).await;
    }
    let (danas, _) = start_delayed_ok(
        &dana,
        &ep,
        json!({ "bucket": bucket, "keys": ["dana/a.txt"], "delay_secs": 60 }),
    )
    .await;
    let (admins, _) = start_delayed_ok(
        &admin,
        &ep,
        json!({ "bucket": bucket, "keys": ["b.txt"], "delay_secs": 60 }),
    )
    .await;
    assert_eq!(bulk_own(&dana, &ep, bucket).await, [(danas, json!(true))]);
    assert_eq!(
        bulk_own(&admin, &ep, bucket).await,
        [(danas, json!(false)), (admins, json!(true))]
    );
    assert_eq!(
        bulk_own(&other_admin, &ep, bucket).await,
        [(danas, json!(false)), (admins, json!(false))]
    );
}

/// The bucket status `bulk` list as `client`: `(job id, request_id)` per job.
async fn bulk_request_ids(client: &reqwest::Client, ep: &str, bucket: &str) -> Vec<(i64, Value)> {
    let v: Value = client
        .get(format!("{ep}/_/api/admin/jobs/bucket/{bucket}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    v["bulk"]
        .as_array()
        .unwrap_or_else(|| panic!("no bulk list: {v}"))
        .iter()
        .map(|j| (j["id"].as_i64().unwrap(), j["request_id"].clone()))
        .collect()
}

/// A start carries the browser's request id: a repeat of it (a Retry after
/// no answer) gets the job of the first start, never a second job; the job
/// view gives the id back to its own session only.
#[tokio::test]
async fn a_repeated_request_id_gets_the_first_job() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let bucket = server.bucket();
    let http = server.http();
    let admin = admin_http_client(&ep).await;
    let other_admin = admin_http_client(&ep).await;
    put(&http, &ep, bucket, "a.txt", b"x".to_vec()).await;
    let params =
        json!({ "bucket": bucket, "keys": ["a.txt"], "delay_secs": 60, "request_id": "press-1" });
    let (status, made) = start_delayed(&admin, &ep, params.clone()).await;
    assert_eq!(status, 202, "{made}");
    assert_eq!(made.get("repeat"), None, "a new job is no repeat: {made}");
    let (first, not_before) = (
        made["job_id"].as_i64().unwrap(),
        made["not_before"].as_i64().unwrap(),
    );
    let (status, again) = start_delayed(&admin, &ep, params.clone()).await;
    assert_eq!(status, 200, "a repeat answers the job it made: {again}");
    assert_eq!(again["repeat"], true, "{again}");
    assert_eq!(again["job_id"], first, "{again}");
    assert_eq!(again["not_before"], not_before, "{again}");
    assert_eq!(
        bulk_request_ids(&admin, &ep, bucket).await,
        [(first, json!("press-1"))]
    );
    // Another session's id is its own: the same text makes another job.
    let (second, _) = start_delayed_ok(&other_admin, &ep, params).await;
    assert_ne!(second, first);
    assert_eq!(
        bulk_request_ids(&admin, &ep, bucket).await,
        [(first, json!("press-1")), (second, Value::Null)]
    );
    for bad in ["", "has space", &"x".repeat(65)] {
        let (status, body) = start_delayed(
            &admin,
            &ep,
            json!({ "bucket": bucket, "keys": ["a.txt"], "request_id": bad }),
        )
        .await;
        assert_eq!(status, 400, "request_id {bad:?}: {body}");
    }
}

/// A repeat of a start is answered before the gates: a Retry after a lost
/// answer gets the waiting job even when a gate now refuses new deletes,
/// so the browser never says "nothing was deleted" while that job waits.
#[tokio::test]
async fn a_repeated_request_id_gets_its_job_even_when_a_gate_now_refuses() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let bucket = server.bucket();
    let http = server.http();
    let admin = admin_http_client(&ep).await;
    put(&http, &ep, bucket, "a.txt", b"x".to_vec()).await;
    let params = json!({ "bucket": bucket, "keys": ["a.txt"], "delay_secs": 60, "request_id": "press-gate" });
    let (first, not_before) = start_delayed_ok(&admin, &ep, params.clone()).await;
    let resp = admin
        .put(format!("{ep}/_/api/admin/config/section/storage"))
        .json(&json!({ "buckets": { bucket: { "replication_target_only": true } } }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status().as_u16(),
        200,
        "{}",
        resp.text().await.unwrap()
    );
    // A new delete is refused now; the repeat of the first one is not.
    let (status, body) = start_delayed(
        &admin,
        &ep,
        json!({ "bucket": bucket, "keys": ["a.txt"], "delay_secs": 60, "request_id": "press-new" }),
    )
    .await;
    assert_eq!(status, 403, "the gate refuses a new delete: {body}");
    let (status, again) = start_delayed(&admin, &ep, params).await;
    assert_eq!(status, 200, "the repeat gets the waiting job: {again}");
    assert_eq!(again["job_id"], first, "{again}");
    assert_eq!(again["not_before"], not_before, "{again}");
}

/// A request id names one selection: a start that reuses it for other keys,
/// ETags, times or folders is refused (409), never answered with the job of
/// another selection.
#[tokio::test]
async fn a_request_id_reused_for_another_selection_is_refused() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let bucket = server.bucket();
    let http = server.http();
    let admin = admin_http_client(&ep).await;
    for key in ["a.txt", "b.txt"] {
        put(&http, &ep, bucket, key, b"x".to_vec()).await;
    }
    let start = |over: Value| {
        let mut p = json!({
            "bucket": bucket, "keys": ["a.txt"], "etags": { "a.txt": "\"e1\"" },
            "modified": { "a.txt": 1000 }, "delay_secs": 60, "request_id": "press-sel"
        });
        for (k, v) in over.as_object().unwrap() {
            p[k] = v.clone();
        }
        p
    };
    let (first, _) = start_delayed_ok(&admin, &ep, start(json!({}))).await;
    for other in [
        json!({ "keys": ["b.txt"], "etags": {}, "modified": {} }),
        json!({ "etags": { "a.txt": "\"e2\"" } }),
        json!({ "modified": { "a.txt": 2000 } }),
        json!({ "prefixes": ["dir/"] }),
    ] {
        let (status, body) = start_delayed(&admin, &ep, start(other.clone())).await;
        assert_eq!(status, 409, "{other}: {body}");
    }
    let (status, again) = start_delayed(&admin, &ep, start(json!({}))).await;
    assert_eq!(status, 200, "{again}");
    assert_eq!(again["job_id"], first, "{again}");
}

/// The start validates the delay: a delay above the limit is refused, and a
/// delay answers the time before which the job does not run.
#[tokio::test]
async fn a_delayed_delete_answers_its_not_before_and_refuses_a_long_delay() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let bucket = server.bucket();
    let http = server.http();
    let admin = admin_http_client(&ep).await;
    put(&http, &ep, bucket, "a.txt", b"x".to_vec()).await;
    let (status, body) = start_delayed(
        &admin,
        &ep,
        json!({ "bucket": bucket, "keys": ["a.txt"], "delay_secs": 100_000 }),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    let (status, body) = start_delayed(
        &admin,
        &ep,
        json!({ "bucket": bucket, "keys": ["a.txt"], "etags": { "other.txt": "\"x\"" } }),
    )
    .await;
    assert_eq!(status, 400, "an ETag of a key that is not selected: {body}");
    let before = unix_now();
    let (id, not_before) = start_delayed_ok(
        &admin,
        &ep,
        json!({ "bucket": bucket, "keys": ["a.txt"], "delay_secs": 30 }),
    )
    .await;
    assert!(
        (before + 30..=unix_now() + 30).contains(&not_before),
        "{not_before}"
    );
    let job: Value = admin
        .get(format!("{ep}/_/api/admin/objects/jobs/{id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(job["job"]["status"], "queued", "{job}");
    assert_eq!(job["job"]["not_before"], not_before, "{job}");
}

/// Acceptance 1: Undo inside the delay. The object keeps its ETag and no
/// `ObjectDeleted` event is recorded, also after the delay has passed.
#[tokio::test]
async fn undo_inside_the_delay_keeps_the_object_and_records_no_event() {
    let server = TestServer::builder()
        .extra_yaml_section("advanced", common::OUTBOX_READER_YAML)
        .build()
        .await;
    let ep = server.endpoint();
    let bucket = server.bucket();
    let http = server.http();
    let admin = admin_http_client(&ep).await;
    let etag = put(&http, &ep, bucket, "keep/a.txt", b"payload".to_vec()).await;
    let (id, not_before) = start_delayed_ok(
        &admin,
        &ep,
        json!({ "bucket": bucket, "keys": ["keep/a.txt"], "etags": { "keep/a.txt": etag }, "delay_secs": 2, "expected": 1 }),
    )
    .await;
    let undo = admin
        .post(format!("{ep}/_/api/admin/objects/jobs/{id}/cancel"))
        .send()
        .await
        .unwrap();
    assert_eq!(undo.status().as_u16(), 200);
    let undo: Value = undo.json().await.unwrap();
    assert_eq!(undo["status"], "cancelled", "{undo}");

    // A control delete that starts after the delay and ends: the worker ran
    // past `not_before` and did not run the cancelled job.
    put(&http, &ep, bucket, "control.txt", b"c".to_vec()).await;
    while unix_now() <= not_before + 1 {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let control = common::start_job_ok(
        &admin,
        &ep,
        "delete",
        json!({ "bucket": bucket, "keys": ["control.txt"] }),
    )
    .await;
    common::wait_for_bulk_job(&admin, &ep, control).await;
    let outbox = common::wait_for_outbox(&admin, &ep, |rows| {
        rows.iter()
            .any(|e| e["kind"] == "ObjectDeleted" && e["key"] == "control.txt")
    })
    .await;

    assert_eq!(etag_of(&http, &ep, bucket, "keep/a.txt").await, Some(etag));
    assert_eq!(deleted_events(&outbox, "keep/a.txt"), 0, "{outbox}");
    let job = common::wait_for_bulk_job(&admin, &ep, id).await;
    assert_eq!(job["job"]["status"], "cancelled", "{job}");
    assert_eq!(job["job"]["started_at"], Value::Null, "{job}");
}

/// Acceptance 2: no Undo. The object exists during the delay; after it the
/// object is gone, and the folder's `reference.bin` is reclaimed with its
/// last delta.
#[tokio::test]
async fn without_undo_the_delete_runs_after_the_delay_and_reclaims_the_reference() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let bucket = server.bucket();
    let http = server.http();
    let admin = admin_http_client(&ep).await;
    let base = common::generate_binary(64 * 1024, 7);
    let mut keys = Vec::new();
    let mut etags = serde_json::Map::new();
    for i in 0..3 {
        let key = format!("rel/v{i}.zip");
        let body = common::mutate_binary(&base, 0.01 * (i + 1) as f64);
        let etag = put(&http, &ep, bucket, &key, body).await;
        etags.insert(key.clone(), json!(etag));
        keys.push(key);
    }
    let data = server.data_dir().expect("filesystem backend").to_path_buf();
    let references = || {
        walk(&data)
            .into_iter()
            .filter(|p| p.ends_with("reference.bin") && p.to_string_lossy().contains("/rel/"))
            .count()
    };
    assert_eq!(references(), 1, "the deltas share one reference");

    let (id, not_before) = start_delayed_ok(
        &admin,
        &ep,
        json!({ "bucket": bucket, "keys": keys, "etags": etags, "delay_secs": 2, "expected": 3 }),
    )
    .await;
    for key in &keys {
        assert!(
            etag_of(&http, &ep, bucket, key).await.is_some(),
            "{key} is deleted only after the delay"
        );
    }
    let job = common::wait_for_bulk_job(&admin, &ep, id).await;
    assert_eq!(job["job"]["status"], "completed", "{job}");
    assert_eq!(job["job"]["objects_done"], 3, "{job}");
    assert!(
        job["job"]["started_at"].as_i64().unwrap() >= not_before,
        "the job started before not_before: {job}"
    );
    for key in &keys {
        assert_eq!(etag_of(&http, &ep, bucket, key).await, None, "{key}");
    }
    assert_eq!(
        references(),
        0,
        "the empty folder's reference.bin is reclaimed"
    );
}

fn walk(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.push(p);
            }
        }
    }
    out
}

/// Acceptance 3: the client that started the delete goes away during the
/// delay (a closed tab). The delete still runs on the server.
#[tokio::test]
async fn the_delete_runs_when_the_client_is_gone() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let bucket = server.bucket();
    let http = server.http();
    let etag = put(&http, &ep, bucket, "gone.txt", b"x".to_vec()).await;
    {
        let tab = admin_http_client(&ep).await;
        start_delayed_ok(
            &tab,
            &ep,
            json!({ "bucket": bucket, "keys": ["gone.txt"], "etags": { "gone.txt": etag }, "delay_secs": 1 }),
        )
        .await;
        // The client and its connections end here.
    }
    wait_gone(&http, &ep, bucket, "gone.txt", 30).await;
}

/// Acceptance 4: the proxy restarts during the delay. The job is kept: it
/// does not run before `not_before`, and it runs once.
#[tokio::test]
async fn a_restart_during_the_delay_keeps_the_job_and_runs_it_once() {
    let mut server = TestServer::builder()
        .extra_yaml_section("advanced", common::OUTBOX_READER_YAML)
        .build()
        .await;
    let ep = server.endpoint();
    let bucket = server.bucket().to_string();
    let http = server.http();
    let etag = put(&http, &ep, &bucket, "r/a.txt", b"x".to_vec()).await;
    let admin = admin_http_client(&ep).await;
    let (id, not_before) = start_delayed_ok(
        &admin,
        &ep,
        json!({ "bucket": bucket, "keys": ["r/a.txt"], "etags": { "r/a.txt": etag }, "delay_secs": 6, "expected": 1 }),
    )
    .await;
    server.respawn_with_env(&[]).await;
    let http = server.http();
    if unix_now() < not_before {
        assert!(
            etag_of(&http, &ep, &bucket, "r/a.txt").await.is_some(),
            "the delete ran before not_before"
        );
    }
    wait_gone(&http, &ep, &bucket, "r/a.txt", 30).await;
    let admin = admin_http_client(&ep).await;
    let job = common::wait_for_bulk_job(&admin, &ep, id).await;
    assert_eq!(job["job"]["status"], "completed", "{job}");
    assert_eq!(job["job"]["objects_done"], 1, "{job}");
    assert!(
        job["job"]["started_at"].as_i64().unwrap() >= not_before,
        "{job}"
    );
    let outbox = common::wait_for_outbox(&admin, &ep, |rows| {
        rows.iter()
            .any(|e| e["kind"] == "ObjectDeleted" && e["key"] == "r/a.txt")
    })
    .await;
    assert_eq!(deleted_events(&outbox, "r/a.txt"), 1, "ran once: {outbox}");
    // One run row: the restart neither copied the job nor started it again.
    let runs: Value = admin
        .get(format!("{ep}/_/api/admin/jobs/runs?kind=delete"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let runs = runs["runs"].as_array().expect("runs");
    assert_eq!(runs.len(), 1, "{runs:?}");
}

/// Acceptance 5: the key is written again during the delay. The new object
/// survives, and the job reports the key as changed.
#[tokio::test]
async fn an_overwrite_during_the_delay_survives_and_is_reported_as_changed() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let bucket = server.bucket();
    let http = server.http();
    let admin = admin_http_client(&ep).await;
    let old = put(&http, &ep, bucket, "w/a.txt", b"old".to_vec()).await;
    let other = put(&http, &ep, bucket, "w/b.txt", b"b".to_vec()).await;
    let (id, _) = start_delayed_ok(
        &admin,
        &ep,
        json!({ "bucket": bucket, "keys": ["w/a.txt", "w/b.txt"], "etags": { "w/a.txt": old, "w/b.txt": other }, "delay_secs": 2, "expected": 2 }),
    )
    .await;
    let new = put(&http, &ep, bucket, "w/a.txt", b"new bytes".to_vec()).await;
    assert_ne!(new, old);
    let job = common::wait_for_bulk_job(&admin, &ep, id).await;
    assert_eq!(etag_of(&http, &ep, bucket, "w/a.txt").await, Some(new));
    assert_eq!(etag_of(&http, &ep, bucket, "w/b.txt").await, None);
    assert_eq!(job["job"]["objects_done"], 1, "{job}");
    assert_eq!(job["job"]["objects_skipped_changed"], 1, "{job}");
    let failures = job["failures"].as_array().unwrap();
    assert!(
        failures
            .iter()
            .any(|f| f["key"] == "w/a.txt" && f["error"].as_str().unwrap().contains("changed")),
        "{job}"
    );
}

/// A same-bytes write during the delay keeps the ETag but not the
/// LastModified the browser saw: the new object survives as changed (#216).
#[tokio::test]
async fn a_same_bytes_rewrite_during_the_delay_survives_and_is_reported_as_changed() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let bucket = server.bucket();
    let http = server.http();
    let admin = admin_http_client(&ep).await;
    let etag = put(&http, &ep, bucket, "s/a.txt", b"same".to_vec()).await;
    let seen = listed_modified_ms(&server, "s/a.txt").await;
    let other = put(&http, &ep, bucket, "s/b.txt", b"b".to_vec()).await;
    let other_seen = listed_modified_ms(&server, "s/b.txt").await;
    let (id, _) = start_delayed_ok(
        &admin,
        &ep,
        json!({ "bucket": bucket, "keys": ["s/a.txt", "s/b.txt"],
                "etags": { "s/a.txt": etag, "s/b.txt": other },
                "modified": { "s/a.txt": seen, "s/b.txt": other_seen },
                "delay_secs": 2, "expected": 2 }),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    let again = put(&http, &ep, bucket, "s/a.txt", b"same".to_vec()).await;
    assert_eq!(again, etag, "same bytes, same ETag");
    let job = common::wait_for_bulk_job(&admin, &ep, id).await;
    assert_eq!(
        etag_of(&http, &ep, bucket, "s/a.txt").await,
        Some(etag),
        "{job}"
    );
    assert_eq!(etag_of(&http, &ep, bucket, "s/b.txt").await, None, "{job}");
    assert_eq!(job["job"]["objects_done"], 1, "{job}");
    assert_eq!(job["job"]["objects_skipped_changed"], 1, "{job}");
}

/// Acceptance 6: the user loses the delete permission during the delay. No
/// key is deleted.
#[tokio::test]
async fn a_lost_delete_permission_during_the_delay_deletes_nothing() {
    let server = TestServer::builder().build().await;
    let ep = server.endpoint();
    let bucket = server.bucket();
    let http = server.http();
    let admin = admin_http_client(&ep).await;
    let (dana, user) = dana_session(&admin, &ep, bucket).await;
    let keys = ["dana/a.txt", "dana/b.txt"];
    let mut etags = serde_json::Map::new();
    for key in keys {
        etags.insert(
            key.into(),
            json!(put(&http, &ep, bucket, key, b"x".to_vec()).await),
        );
    }
    let (id, not_before) = start_delayed_ok(
        &dana,
        &ep,
        json!({ "bucket": bucket, "keys": keys, "etags": etags, "delay_secs": 5, "expected": 2 }),
    )
    .await;
    let before = common::get_iam_version(&admin, &ep).await;
    let resp = admin
        .put(format!("{ep}/_/api/admin/users/{}", user["id"]))
        .header("if-match", "*")
        .json(&json!({ "permissions": [{
            "actions": ["read", "list"],
            "resources": [format!("{bucket}/dana/*")]
        }] }))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success(), "{}", resp.status());
    common::wait_for_iam_rebuild(&admin, &ep, before).await;
    // The check is valid only when the new rules are live before the job runs.
    assert!(
        unix_now() < not_before,
        "the IAM rebuild ended after not_before; the run may use the old rules"
    );

    let job = common::wait_for_bulk_job(&admin, &ep, id).await;
    for key in keys {
        assert!(
            etag_of(&http, &ep, bucket, key).await.is_some(),
            "{key} was deleted: {job}"
        );
    }
    assert_eq!(job["job"]["objects_done"], 0, "{job}");
}

/// Acceptance 7: at disk level critical the delayed delete still runs (a
/// delete frees space).
#[tokio::test]
async fn at_disk_level_critical_the_delayed_delete_runs() {
    common::expect_server_errors("level critical refuses the write that this test tries");
    let spool = tempfile::TempDir::new().unwrap();
    let mut server = TestServer::builder()
        .env("DGP_SPOOL_DIR", &spool.path().display().to_string())
        .build()
        .await;
    let ep = server.endpoint();
    let bucket = server.bucket().to_string();
    let etag = put(&server.http(), &ep, &bucket, "full/a.txt", b"data".to_vec()).await;
    server
        .respawn_with_env(&[("DGP_TEST_DISK_MONITOR_FREE_PERCENT", "3")])
        .await;
    let http = server.http();
    let refused = http
        .put(format!("{ep}/{bucket}/full/new.jpg"))
        .body(vec![0u8; 100])
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status().as_u16(), 503, "the disk is critical");
    let admin = admin_http_client(&ep).await;
    let (id, _) = start_delayed_ok(
        &admin,
        &ep,
        json!({ "bucket": bucket, "keys": ["full/a.txt"], "etags": { "full/a.txt": etag }, "delay_secs": 1, "expected": 1 }),
    )
    .await;
    let job = common::wait_for_bulk_job(&admin, &ep, id).await;
    assert_eq!(job["job"]["status"], "completed", "{job}");
    assert_eq!(etag_of(&http, &ep, &bucket, "full/a.txt").await, None);
}

/// Acceptance 8: S3 client deletes stay immediate and final: the object is
/// gone when the response comes, and no job is queued.
#[tokio::test]
async fn s3_client_deletes_stay_immediate() {
    let server = TestServer::filesystem().await;
    let ep = server.endpoint();
    let bucket = server.bucket();
    let http = server.http();
    let admin = admin_http_client(&ep).await;
    put(&http, &ep, bucket, "s3/a.txt", b"x".to_vec()).await;
    put(&http, &ep, bucket, "s3/b.txt", b"x".to_vec()).await;
    let del = http
        .delete(format!("{ep}/{bucket}/s3/a.txt"))
        .send()
        .await
        .unwrap();
    assert_eq!(del.status().as_u16(), 204);
    assert_eq!(etag_of(&http, &ep, bucket, "s3/a.txt").await, None);
    let s3 = server.s3_client().await;
    let out = s3
        .delete_objects()
        .bucket(bucket)
        .delete(
            aws_sdk_s3::types::Delete::builder()
                .objects(
                    aws_sdk_s3::types::ObjectIdentifier::builder()
                        .key("s3/b.txt")
                        .build()
                        .unwrap(),
                )
                .build()
                .unwrap(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(out.deleted().len(), 1);
    assert_eq!(etag_of(&http, &ep, bucket, "s3/b.txt").await, None);
    let status: Value = admin
        .get(format!("{ep}/_/api/admin/jobs/bucket/{bucket}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["bulk"], json!([]), "no job: {status}");
}

/// The version check on the S3 backend (MinIO): a plain and a multipart
/// object listed as they are go; a same-bytes rewrite is kept (#216).
#[tokio::test]
async fn on_s3_the_version_check_matches_plain_and_multipart_objects() {
    skip_unless_minio!();
    version_check_on_s3(TestServer::s3().await).await;
}

/// The same on a proxy-encrypted S3 bucket: the listing shows the logical
/// ETag and the time of the sealed object, which the check compares.
#[tokio::test]
async fn on_an_encrypted_s3_bucket_the_version_check_matches_too() {
    skip_unless_minio!();
    let server = TestServer::builder()
        .bucket(&common::unique_bucket("vc-enc"))
        .s3_endpoint(&common::minio_endpoint_url())
        .encryption_key("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
        .build()
        .await;
    let (bucket, dir) = version_check_on_s3(server).await;
    // What MinIO holds under the folder is sealed: the bucket really encrypts.
    let minio = common::minio_client().await;
    let listed = minio
        .list_objects_v2()
        .bucket(&bucket)
        .prefix(format!("{dir}/"))
        .send()
        .await
        .unwrap();
    assert!(!listed.contents().is_empty());
    for o in listed.contents() {
        let raw = minio
            .get_object()
            .bucket(&bucket)
            .key(o.key().unwrap())
            .send()
            .await
            .unwrap();
        let stored = raw.body.collect().await.unwrap().into_bytes();
        assert_ne!(&stored[..], b"same", "{:?} is stored as plaintext", o.key());
    }
}

/// Runs the check; returns the bucket and the folder it used.
async fn version_check_on_s3(server: TestServer) -> (String, String) {
    let ep = server.endpoint();
    let bucket = server.bucket().to_string();
    let http = server.http();
    let s3 = server.s3_client().await;
    let dir = format!("vc-{}", unix_now());
    let (plain, multi, same) = (
        format!("{dir}/a.txt"),
        format!("{dir}/m.bin"),
        format!("{dir}/s.txt"),
    );
    put(&http, &ep, &bucket, &plain, b"plain".to_vec()).await;
    put(&http, &ep, &bucket, &same, b"same".to_vec()).await;
    let upload_id = s3
        .create_multipart_upload()
        .bucket(&bucket)
        .key(&multi)
        .send()
        .await
        .unwrap()
        .upload_id()
        .unwrap()
        .to_string();
    let part = s3
        .upload_part()
        .bucket(&bucket)
        .key(&multi)
        .upload_id(&upload_id)
        .part_number(1)
        .body(aws_sdk_s3::primitives::ByteStream::from(
            b"multipart".to_vec(),
        ))
        .send()
        .await
        .unwrap()
        .e_tag()
        .unwrap()
        .to_string();
    s3.complete_multipart_upload()
        .bucket(&bucket)
        .key(&multi)
        .upload_id(&upload_id)
        .multipart_upload(
            aws_sdk_s3::types::CompletedMultipartUpload::builder()
                .parts(
                    aws_sdk_s3::types::CompletedPart::builder()
                        .part_number(1)
                        .e_tag(part)
                        .build(),
                )
                .build(),
        )
        .send()
        .await
        .unwrap();
    // What the browser sends: the ETag and LastModified of the listing.
    let page = s3
        .list_objects_v2()
        .bucket(&bucket)
        .prefix(format!("{dir}/"))
        .send()
        .await
        .unwrap();
    let mut etags = serde_json::Map::new();
    let mut modified = serde_json::Map::new();
    for o in page.contents() {
        let key = o.key().unwrap().to_string();
        etags.insert(key.clone(), json!(o.e_tag().unwrap()));
        modified.insert(key, json!(o.last_modified().unwrap().to_millis().unwrap()));
    }
    assert_eq!(etags.len(), 3, "{etags:?}");
    assert!(
        etags[&multi].as_str().unwrap().contains('-'),
        "a multipart ETag: {etags:?}"
    );
    let admin = admin_http_client(&ep).await;
    let (id, _) = start_delayed_ok(
        &admin,
        &ep,
        json!({ "bucket": bucket, "keys": [plain, multi, same], "etags": etags, "modified": modified, "delay_secs": 2, "expected": 3 }),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(1_100)).await;
    put(&http, &ep, &bucket, &same, b"same".to_vec()).await;
    let job = common::wait_for_bulk_job(&admin, &ep, id).await;
    assert_eq!(etag_of(&http, &ep, &bucket, &plain).await, None, "{job}");
    assert_eq!(etag_of(&http, &ep, &bucket, &multi).await, None, "{job}");
    assert!(etag_of(&http, &ep, &bucket, &same).await.is_some(), "{job}");
    assert_eq!(job["job"]["objects_done"], 2, "{job}");
    assert_eq!(job["job"]["objects_skipped_changed"], 1, "{job}");
    (bucket, dir)
}

/// A proxy with a filesystem backend `local-disk` and a MinIO backend
/// `minio`, `default` the default, and the bucket `other` that exists only
/// on the other backend and has no route: the router finds it there.
async fn two_backends(default: &str, other: &str) -> (TestServer, tempfile::TempDir) {
    let data = tempfile::TempDir::new().unwrap();
    let local = data.path().join("local");
    let first = common::unique_bucket("dd-first");
    if default == "local-disk" {
        let minio = common::minio_client().await;
        minio.create_bucket().bucket(other).send().await.unwrap();
    } else {
        std::fs::create_dir_all(local.join(other)).unwrap();
    }
    let doc = format!(
        "access:\n  access_key_id: {ak}\n  secret_access_key: {sk}\n\
         storage:\n  backends:\n    - name: local-disk\n      type: filesystem\n      path: {local}\n    \
         - name: minio\n      type: s3\n      endpoint: \"{ep}\"\n      region: us-east-1\n      \
         force_path_style: true\n      access_key_id: {mak}\n      secret_access_key: {msk}\n  \
         default_backend: {default}\n\
         advanced:\n  listen_addr: {listen}\n  bootstrap_password_hash: \"{hash}\"\n",
        ak = common::TEST_ACCESS_KEY,
        sk = common::TEST_SECRET_KEY,
        local = local.display(),
        ep = common::minio_endpoint_url(),
        mak = common::MINIO_ACCESS_KEY,
        msk = common::MINIO_SECRET_KEY,
        listen = common::LISTEN_ADDR_PLACEHOLDER,
        hash = common::TEST_BOOTSTRAP_PASSWORD_HASH,
    );
    let server = TestServer::from_config_document(
        &doc,
        tempfile::TempDir::new().unwrap(),
        (common::TEST_ACCESS_KEY, common::TEST_SECRET_KEY),
        &first,
        Vec::new(),
    )
    .await;
    (server, data)
}

/// What the browser sends for `keys` of `bucket`: the listed ETags and times.
async fn listed_versions(server: &TestServer, bucket: &str, keys: &[&str]) -> (Value, Value) {
    let page = server
        .s3_client()
        .await
        .list_objects_v2()
        .bucket(bucket)
        .send()
        .await
        .unwrap();
    let (mut etags, mut modified) = (serde_json::Map::new(), serde_json::Map::new());
    for o in page.contents() {
        let key = o.key().unwrap();
        if keys.contains(&key) {
            etags.insert(key.into(), json!(o.e_tag().unwrap()));
            modified.insert(
                key.into(),
                json!(o.last_modified().unwrap().to_millis().unwrap()),
            );
        }
    }
    assert_eq!(etags.len(), keys.len(), "{etags:?}");
    (Value::Object(etags), Value::Object(modified))
}

/// The version check follows the backend that really holds the bucket, not
/// the default: a bucket on MinIO behind a filesystem default compares
/// MinIO's LastModified, so a listed object goes (#216).
#[tokio::test]
async fn the_version_check_follows_the_bucket_on_s3_behind_a_filesystem_default() {
    skip_unless_minio!();
    let bucket = common::unique_bucket("dd-on-s3");
    let (server, _data) = two_backends("local-disk", &bucket).await;
    let ep = server.endpoint();
    let http = server.http();
    put(&http, &ep, &bucket, "a.txt", b"a".to_vec()).await;
    let (etags, modified) = listed_versions(&server, &bucket, &["a.txt"]).await;
    let admin = admin_http_client(&ep).await;
    let (id, _) = start_delayed_ok(
        &admin,
        &ep,
        json!({ "bucket": bucket, "keys": ["a.txt"], "etags": etags, "modified": modified, "delay_secs": 1, "expected": 1 }),
    )
    .await;
    let job = common::wait_for_bulk_job(&admin, &ep, id).await;
    assert_eq!(etag_of(&http, &ep, &bucket, "a.txt").await, None, "{job}");
    assert_eq!(job["job"]["objects_skipped_changed"], 0, "{job}");
}

/// The other way: a bucket on the filesystem behind a MinIO default compares
/// `created_at` to the millisecond, so a same-bytes rewrite in the same
/// second as the listed version is kept (#216).
#[tokio::test]
async fn the_version_check_follows_the_bucket_on_the_filesystem_behind_an_s3_default() {
    skip_unless_minio!();
    let bucket = common::unique_bucket("dd-on-fs");
    let (server, _data) = two_backends("minio", &bucket).await;
    let ep = server.endpoint();
    let http = server.http();
    // Two writes in one second: start early in a second.
    let (etags, modified) = loop {
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_millis();
        if ms > 300 {
            tokio::time::sleep(Duration::from_millis(u64::from(1_010 - ms))).await;
        }
        put(&http, &ep, &bucket, "a.txt", b"same".to_vec()).await;
        let seen = listed_versions(&server, &bucket, &["a.txt"]).await;
        put(&http, &ep, &bucket, "a.txt", b"same".to_vec()).await;
        let now = listed_versions(&server, &bucket, &["a.txt"]).await;
        let (was, is) = (
            seen.1["a.txt"].as_i64().unwrap(),
            now.1["a.txt"].as_i64().unwrap(),
        );
        assert_ne!(was, is, "the listing shows created_at to the millisecond");
        if was / 1000 == is / 1000 {
            break seen;
        }
    };
    let admin = admin_http_client(&ep).await;
    let (id, _) = start_delayed_ok(
        &admin,
        &ep,
        json!({ "bucket": bucket, "keys": ["a.txt"], "etags": etags, "modified": modified, "delay_secs": 1, "expected": 1 }),
    )
    .await;
    let job = common::wait_for_bulk_job(&admin, &ep, id).await;
    assert!(
        etag_of(&http, &ep, &bucket, "a.txt").await.is_some(),
        "the rewrite was deleted: {job}"
    );
    assert_eq!(job["job"]["objects_skipped_changed"], 1, "{job}");
}

/// Delta objects on S3: the listing shows each object's own ETag and time
/// (its listing facts), so a listed delta goes and a same-bytes rewrite of
/// one during the delay is kept (#216).
#[tokio::test]
async fn on_s3_the_version_check_matches_delta_objects() {
    skip_unless_minio!();
    let server = TestServer::s3().await;
    let ep = server.endpoint();
    let bucket = server.bucket().to_string();
    let http = server.http();
    let dir = format!("dd-delta-{}", unix_now());
    let base = common::generate_binary(100_000, 42);
    let variant = common::mutate_binary(&base, 0.01);
    let (first, second) = (format!("{dir}/base.zip"), format!("{dir}/v1.zip"));
    for (key, body) in [(&first, base), (&second, variant.clone())] {
        let resp = http
            .put(format!("{ep}/{bucket}/{key}"))
            .body(body)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        assert_eq!(resp.headers()["x-amz-storage-type"], "delta", "{key}");
    }
    let (etags, modified) = listed_versions(&server, &bucket, &[&first, &second]).await;
    let admin = admin_http_client(&ep).await;
    let (id, _) = start_delayed_ok(
        &admin,
        &ep,
        json!({ "bucket": bucket, "keys": [first, second], "etags": etags, "modified": modified, "delay_secs": 2, "expected": 2 }),
    )
    .await;
    // A later second: S3's LastModified of the rewrite is not the listed second.
    tokio::time::sleep(Duration::from_millis(1_100)).await;
    put(&http, &ep, &bucket, &second, variant).await;
    let job = common::wait_for_bulk_job(&admin, &ep, id).await;
    assert_eq!(etag_of(&http, &ep, &bucket, &first).await, None, "{job}");
    assert!(
        etag_of(&http, &ep, &bucket, &second).await.is_some(),
        "{job}"
    );
    assert_eq!(job["job"]["objects_done"], 1, "{job}");
    assert_eq!(job["job"]["objects_skipped_changed"], 1, "{job}");
}
