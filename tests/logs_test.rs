// SPDX-License-Identifier: BUSL-1.1

//! Integration coverage for the in-GUI operational log viewer
//! (`GET /_/api/admin/logs`). Proves: the endpoint is admin-session-gated, it
//! returns INFO+ entries captured from the running process, and the level /
//! target / q filters narrow server-side. The pure filter logic itself is
//! unit-tested in `src/logs.rs`; this covers the HTTP + capture-layer seam.

use crate::common;

use common::{admin_http_client, TestServer};

#[derive(serde::Deserialize, Debug)]
struct LogEntry {
    level: String,
    target: String,
    #[allow(dead_code)]
    message: String,
}

#[derive(serde::Deserialize, Debug)]
struct LogsResponse {
    entries: Vec<LogEntry>,
}

async fn get_logs(admin: &reqwest::Client, endpoint: &str, query: &str) -> LogsResponse {
    let url = format!("{}/_/api/admin/logs?{}", endpoint, query);
    let resp = admin.get(&url).send().await.expect("logs request");
    assert!(resp.status().is_success(), "logs GET got {}", resp.status());
    resp.json().await.expect("logs json")
}

#[tokio::test]
async fn logs_endpoint_is_admin_gated_and_returns_captured_events() {
    let server = TestServer::builder().bucket("logs-basic").build().await;
    let endpoint = server.endpoint();

    // 1. Session-gated: a plain (no admin session) client must be rejected.
    let anon = reqwest::Client::new();
    let anon_resp = anon
        .get(format!("{}/_/api/admin/logs", endpoint))
        .send()
        .await
        .expect("anon logs request");
    assert!(
        anon_resp.status() == 401 || anon_resp.status() == 403,
        "logs endpoint must require an admin session, got {}",
        anon_resp.status()
    );

    // 2. With an admin session, the ring has captured INFO+ events from startup
    //    (the proxy logs "Starting…", scheduler start, etc. at INFO).
    let admin = admin_http_client(&endpoint).await;
    let all = get_logs(&admin, &endpoint, "limit=500").await;
    assert!(
        !all.entries.is_empty(),
        "the log ring should have captured startup INFO events"
    );
    // INFO floor: nothing below INFO should be present by default.
    assert!(
        all.entries
            .iter()
            .all(|e| matches!(e.level.as_str(), "ERROR" | "WARN" | "INFO")),
        "default capture floor is INFO+ — no DEBUG/TRACE: {:?}",
        all.entries.iter().map(|e| &e.level).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn logs_filters_narrow_server_side() {
    let server = TestServer::builder().bucket("logs-filter").build().await;
    let endpoint = server.endpoint();
    let admin = admin_http_client(&endpoint).await;

    // target filter: only deltaglider_proxy::* events (there are always some).
    let scoped = get_logs(&admin, &endpoint, "target=deltaglider_proxy&limit=500").await;
    assert!(
        scoped
            .entries
            .iter()
            .all(|e| e.target.contains("deltaglider_proxy")),
        "target filter must constrain results"
    );
    assert!(
        !scoped.entries.is_empty(),
        "expected some dgp-targeted logs"
    );

    // A target that matches nothing yields an empty (but valid) result.
    let none = get_logs(&admin, &endpoint, "target=zzz-no-such-module&limit=500").await;
    assert!(
        none.entries.is_empty(),
        "a non-matching target filter must return no entries, got {}",
        none.entries.len()
    );

    // level=error floor: at most error-level entries (likely zero in a clean run,
    // but never an INFO/WARN).
    let errors = get_logs(&admin, &endpoint, "level=error&limit=500").await;
    assert!(
        errors.entries.iter().all(|e| e.level == "ERROR"),
        "level=error must exclude WARN/INFO: {:?}",
        errors.entries.iter().map(|e| &e.level).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn an_invalid_query_value_answers_400_on_the_logs_and_audit_routes() {
    let server = TestServer::builder().bucket("logs-400").build().await;
    let endpoint = server.endpoint();
    let admin = admin_http_client(&endpoint).await;
    for path in [
        "logs?level=warning",
        "logs?limit=many",
        "logs/stream?level=warning",
        "logs/stream?after=-1",
        "audit?limit=many",
    ] {
        let resp = admin
            .get(format!("{endpoint}/_/api/admin/{path}"))
            .send()
            .await
            .expect("request");
        assert_eq!(resp.status(), 400, "{path} must answer 400");
        let body: serde_json::Value = resp.json().await.expect("json error body");
        assert!(body["message"].is_string(), "{path}: {body}");
    }
    // A valid level (any case) is still accepted.
    let ok = admin
        .get(format!("{endpoint}/_/api/admin/logs?level=WARN"))
        .send()
        .await
        .expect("request");
    assert!(ok.status().is_success());
}

#[tokio::test]
async fn the_backlog_carries_seq_truncated_and_last_seq() {
    let server = TestServer::builder().bucket("logs-seq").build().await;
    let endpoint = server.endpoint();
    let admin = admin_http_client(&endpoint).await;
    let url = format!("{endpoint}/_/api/admin/logs?limit=1");
    let body: serde_json::Value = admin.get(&url).send().await.unwrap().json().await.unwrap();
    let entries = body["entries"].as_array().expect("entries");
    assert_eq!(entries.len(), 1);
    let seq = entries[0]["seq"].as_u64().expect("an entry has a seq");
    assert_eq!(body["last_seq"].as_u64(), Some(seq), "{body}");
    assert_eq!(
        body["truncated"], true,
        "startup logs exceed limit=1: {body}"
    );
}

#[tokio::test]
async fn the_stream_continues_after_the_last_seq_of_a_backlog() {
    let server = TestServer::builder().bucket("logs-stream").build().await;
    let endpoint = server.endpoint();
    let admin = admin_http_client(&endpoint).await;
    let body: serde_json::Value = admin
        .get(format!("{endpoint}/_/api/admin/logs?limit=1"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let last = body["last_seq"].as_u64().unwrap();
    assert!(last >= 2, "startup logs exist: {body}");
    // The client holds everything up to `last - 1`: the first frame is `last`, no gap.
    let mut resp = admin
        .get(format!(
            "{endpoint}/_/api/admin/logs/stream?after={}",
            last - 1
        ))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success());
    let mut text = String::new();
    while !text.contains("event: log") {
        let chunk = tokio::time::timeout(std::time::Duration::from_secs(10), resp.chunk())
            .await
            .expect("a frame within 10 s")
            .unwrap()
            .expect("a frame");
        text.push_str(&String::from_utf8_lossy(&chunk));
    }
    // The first event names the process and its newest seq.
    assert!(text.starts_with("event: hello\n"), "{text}");
    let boot_id = body["boot_id"].as_str().expect("the backlog has a boot_id");
    assert!(
        text.contains(&format!("\"boot_id\":\"{boot_id}\"")) && text.contains("\"last_seq\":"),
        "{text}"
    );
    assert!(!text.contains("event: gap"), "{text}");
    assert!(text.contains(&format!("\"seq\":{last},")), "{text}");
}

/// Read `resp` until `want` is in the text; `None` when the stream ends first.
async fn read_until(resp: &mut reqwest::Response, want: &str) -> Option<String> {
    let mut text = String::new();
    while !text.contains(want) {
        let chunk = tokio::time::timeout(std::time::Duration::from_secs(30), resp.chunk())
            .await
            .expect("a frame within 30 s");
        match chunk {
            Ok(Some(bytes)) => text.push_str(&String::from_utf8_lossy(&bytes)),
            Ok(None) | Err(_) => return None,
        }
    }
    Some(text)
}

/// A restart under an open stream: the stream ends, and the next one names
/// another process (`boot_id`), so the client drops its old `seq`.
#[tokio::test]
async fn a_restart_under_an_open_stream_ends_it_and_changes_the_boot_id() {
    let mut server = TestServer::builder().bucket("logs-restart").build().await;
    let endpoint = server.endpoint();
    let boot_id = |hello: &str| {
        let (_, rest) = hello.split_once("\"boot_id\":\"").expect("a boot_id");
        rest.split('"').next().unwrap().to_string()
    };
    let url = format!("{endpoint}/_/api/admin/logs/stream");
    let admin = admin_http_client(&endpoint).await;
    let mut open = admin.get(&url).send().await.unwrap();
    let before = read_until(&mut open, "\n\n").await.expect("a hello");
    assert!(before.starts_with("event: hello\n"), "{before}");

    server.respawn_with_env(&[]).await;
    assert_eq!(read_until(&mut open, "no such line").await, None);

    let admin = admin_http_client(&endpoint).await;
    let mut next = admin
        .get(format!("{url}?after=1000000"))
        .send()
        .await
        .unwrap();
    let after = read_until(&mut next, "\n\n").await.expect("a hello");
    assert!(after.starts_with("event: hello\n"), "{after}");
    assert_ne!(boot_id(&before), boot_id(&after));
}
