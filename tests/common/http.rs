// SPDX-License-Identifier: BUSL-1.1

//! HTTP helpers: the logged-in admin client, raw S3 requests, quick setup,
//! and `/_/metrics` scraping.

use super::*;

/// Create a reqwest client that is logged in to the admin API.
/// Uses the known [`TEST_BOOTSTRAP_PASSWORD`] to authenticate.
pub async fn admin_http_client(endpoint: &str) -> reqwest::Client {
    admin_http_client_with_password(endpoint, TEST_BOOTSTRAP_PASSWORD).await
}

/// Like [`admin_http_client`] but with an explicit bootstrap password.
/// Used by HA-sync tests that spawn a replica with a non-default
/// password via [`TestServerBuilder::bootstrap_password`].
pub async fn admin_http_client_with_password(endpoint: &str, password: &str) -> reqwest::Client {
    let jar = std::sync::Arc::new(reqwest::cookie::Jar::default());
    let client = reqwest::Client::builder()
        .cookie_provider(jar)
        .build()
        .unwrap();

    let resp = client
        .post(format!("{}/_/api/admin/login", endpoint))
        .json(&serde_json::json!({ "password": password }))
        .send()
        .await
        .expect("Admin login request failed");
    assert!(
        resp.status().is_success(),
        "Admin login failed: {}",
        resp.status()
    );
    client
}

/// The `If-Match` of IAM row `id` in admin list `list` (`users`, `groups`) as the proxy answers it now.
pub async fn row_if_match(admin: &reqwest::Client, endpoint: &str, list: &str, id: i64) -> String {
    let rows: serde_json::Value = admin
        .get(format!("{endpoint}/_/api/admin/{list}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let row = rows
        .as_array()
        .and_then(|r| r.iter().find(|r| r["id"] == id))
        .unwrap_or_else(|| panic!("no {list} row {id}: {rows}"));
    format!("\"{}\"", row["version"].as_str().unwrap())
}

/// Send an admin config write; a refusal that names an `open_access` token is
/// sent again with that token, as the GUI does after the tick.
pub async fn open_access_confirmed(req: impl Fn() -> reqwest::RequestBuilder) -> reqwest::Response {
    let resp = req().send().await.unwrap();
    let status = resp.status();
    if status != reqwest::StatusCode::UNPROCESSABLE_ENTITY
        && status != reqwest::StatusCode::CONFLICT
    {
        return resp;
    }
    let bytes = resp.bytes().await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_default();
    match body["open_access"]["token"].as_str() {
        Some(token) => req()
            .header("x-dgp-confirm-open-access", token)
            .send()
            .await
            .unwrap(),
        None => ::http::Response::builder()
            .status(status)
            .body(bytes)
            .unwrap()
            .into(),
    }
}

/// A storage-section body that sets the fields of `encryption` on the backend
/// `default`, as the running config holds it. A `null` field stays in the body
/// (the server reads it as "clear"); a new `mode` replaces the block.
pub async fn default_encryption_patch(
    admin: &reqwest::Client,
    endpoint: &str,
    encryption: serde_json::Value,
) -> serde_json::Value {
    let mut section: serde_json::Value = admin
        .get(format!("{endpoint}/_/api/admin/config/section/storage"))
        .send()
        .await
        .expect("storage section GET")
        .json()
        .await
        .expect("storage section JSON");
    let mut backends = section["backends"].take();
    let entry = backends
        .as_array_mut()
        .expect("a backend list")
        .iter_mut()
        .find(|b| b["name"] == "default")
        .expect("the backend `default`");
    let retag = encryption
        .get("mode")
        .is_some_and(|m| *m != entry["encryption"]["mode"]);
    if retag || !entry["encryption"].is_object() {
        entry["encryption"] = serde_json::json!({});
    }
    for (k, v) in encryption.as_object().expect("an encryption object") {
        entry["encryption"][k] = v.clone();
    }
    serde_json::json!({ "backends": backends })
}

// === Shared HTTP helpers (raw S3 requests) ===
//
// Each takes `&impl S3Requests`: `server.http()` (signed when auth is on) or
// a plain reqwest client (unsigned, open-access servers only).

/// Build an S3 object URL from endpoint, bucket, and key.
fn object_url(endpoint: &str, bucket: &str, key: &str) -> String {
    format!("{}/{}/{}", endpoint, bucket, key)
}

/// PUT an object via reqwest and return the response.
pub async fn put_object(
    client: &impl S3Requests,
    endpoint: &str,
    bucket: &str,
    key: &str,
    data: Vec<u8>,
    content_type: &str,
) -> reqwest::Response {
    let url = object_url(endpoint, bucket, key);
    let resp = client
        .s3_request(reqwest::Method::PUT, &url)
        .header("content-type", content_type)
        .header("content-length", data.len().to_string())
        .body(data)
        .send()
        .await
        .expect("PUT failed");
    if !resp.status().is_success() {
        let st = resp.status();
        let body = resp.text().await.unwrap_or_default();
        panic!("PUT {} failed: {} body={}", key, st, body);
    }
    resp
}

/// PUT an object and return the x-amz-storage-type header value.
pub async fn put_and_get_storage_type(
    client: &impl S3Requests,
    endpoint: &str,
    bucket: &str,
    key: &str,
    data: Vec<u8>,
    content_type: &str,
) -> String {
    let resp = put_object(client, endpoint, bucket, key, data, content_type).await;
    resp.headers()
        .get("x-amz-storage-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("unknown")
        .to_string()
}

/// GET an object and return the body bytes.
pub async fn get_bytes(
    client: &impl S3Requests,
    endpoint: &str,
    bucket: &str,
    key: &str,
) -> Vec<u8> {
    let url = object_url(endpoint, bucket, key);
    let resp = client
        .s3_request(reqwest::Method::GET, &url)
        .send()
        .await
        .expect("GET failed");
    assert!(
        resp.status().is_success(),
        "GET {} failed: {}",
        key,
        resp.status()
    );
    resp.bytes().await.unwrap().to_vec()
}

/// HEAD an object and return response headers.
pub async fn head_headers(
    client: &impl S3Requests,
    endpoint: &str,
    bucket: &str,
    key: &str,
) -> reqwest::header::HeaderMap {
    let url = object_url(endpoint, bucket, key);
    let resp = client
        .s3_request(reqwest::Method::HEAD, &url)
        .send()
        .await
        .expect("HEAD failed");
    assert!(
        resp.status().is_success(),
        "HEAD {} failed: {}",
        key,
        resp.status()
    );
    resp.headers().clone()
}

/// DELETE an object via reqwest (tolerates 204 and 404).
pub async fn delete_object(client: &impl S3Requests, endpoint: &str, bucket: &str, key: &str) {
    let url = object_url(endpoint, bucket, key);
    let resp = client
        .s3_request(reqwest::Method::DELETE, &url)
        .send()
        .await
        .expect("DELETE failed");
    assert!(
        resp.status().is_success()
            || resp.status().as_u16() == 204
            || resp.status().as_u16() == 404,
        "DELETE {} failed: {}",
        key,
        resp.status()
    );
}

/// Make a raw ListObjectsV2 request and return the XML body.
pub async fn list_objects_raw(
    client: &impl S3Requests,
    endpoint: &str,
    bucket: &str,
    params: &str,
) -> String {
    let url = format!("{}/{}?list-type=2&{}", endpoint, bucket, params);
    let resp = client
        .s3_request(reqwest::Method::GET, &url)
        .send()
        .await
        .unwrap();
    assert!(
        resp.status().is_success(),
        "ListObjects failed: {}",
        resp.status()
    );
    resp.text().await.unwrap()
}

// === Quick-setup helpers (reduce test boilerplate) ===

/// Quick setup: filesystem server (auth on) + a client that signs with its
/// credentials.
pub async fn signed_setup() -> (TestServer, S3Http) {
    let server = TestServer::filesystem().await;
    let http = server.http();
    (server, http)
}

/// Upload a simple test file, return its bytes
pub async fn upload_test_data(
    http: &impl S3Requests,
    endpoint: &str,
    bucket: &str,
    key: &str,
    size: usize,
) -> Vec<u8> {
    let data = generate_binary(size, 42);
    put_object(
        http,
        endpoint,
        bucket,
        key,
        data.clone(),
        "application/octet-stream",
    )
    .await;
    data
}

/// Parsed snapshot of the un-labelled streaming-copy metrics scraped from
/// `GET /_/metrics`. Fields map 1:1 to the `deltaglider_*` series; absent
/// lines default to 0.
#[derive(Debug, Clone, Default)]
pub struct MetricsSnapshot {
    pub part_bytes_resident: u64,
    pub part_bytes_resident_peak: u64,
    pub parts_inflight: u64,
    pub parts_inflight_peak: u64,
    pub objects_inflight: u64,
    pub objects_inflight_peak: u64,
    pub multipart_parts_total: u64,
    pub part_retries_total: u64,
    pub bytes_streamed_total: u64,
    pub delta_bytes_saved_total: u64,
    pub delta_passthrough_bytes_saved_total: u64,
    pub list_calls_total: u64,
    pub head_calls_total: u64,
    pub dirs_completed_total: u64,
    pub process_peak_rss_bytes: u64,
}

/// Scrape `GET /_/metrics` and parse the un-labelled Prometheus lines
/// (`name value`) into a [`MetricsSnapshot`]. Snapshot ONCE after a
/// synchronous run-now returns 200 (peaks have settled).
pub async fn metrics_snapshot(endpoint: &str) -> MetricsSnapshot {
    let client = reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("metrics client");
    let url = format!("{}/_/metrics", endpoint);
    let body = client
        .get(&url)
        .send()
        .await
        .expect("GET /_/metrics failed")
        .text()
        .await
        .expect("read /_/metrics body");

    let mut snap = MetricsSnapshot::default();
    for line in body.lines() {
        if line.starts_with('#') {
            continue;
        }
        // Un-labelled series: `name value`. Skip labelled lines (name{..}).
        let Some((name, value)) = line.rsplit_once(' ') else {
            continue;
        };
        if name.contains('{') {
            continue;
        }
        let parsed = value.trim().parse::<f64>().unwrap_or(0.0) as u64;
        match name {
            "deltaglider_replication_list_calls_total" => snap.list_calls_total = parsed,
            "deltaglider_replication_head_calls_total" => snap.head_calls_total = parsed,
            "deltaglider_replication_dirs_completed_total" => snap.dirs_completed_total = parsed,
            "deltaglider_replication_part_bytes_resident" => snap.part_bytes_resident = parsed,
            "deltaglider_replication_part_bytes_resident_peak" => {
                snap.part_bytes_resident_peak = parsed
            }
            "deltaglider_replication_parts_inflight" => snap.parts_inflight = parsed,
            "deltaglider_replication_parts_inflight_peak" => snap.parts_inflight_peak = parsed,
            "deltaglider_replication_objects_inflight" => snap.objects_inflight = parsed,
            "deltaglider_replication_objects_inflight_peak" => snap.objects_inflight_peak = parsed,
            "deltaglider_replication_multipart_parts_total" => snap.multipart_parts_total = parsed,
            "deltaglider_replication_part_retries_total" => snap.part_retries_total = parsed,
            "deltaglider_replication_bytes_streamed_total" => snap.bytes_streamed_total = parsed,
            "deltaglider_delta_bytes_saved_total" => snap.delta_bytes_saved_total = parsed,
            "deltaglider_replication_delta_passthrough_bytes_saved_total" => {
                snap.delta_passthrough_bytes_saved_total = parsed
            }
            "process_peak_rss_bytes" => snap.process_peak_rss_bytes = parsed,
            _ => {}
        }
    }
    snap
}

pub async fn metrics_text(endpoint: &str) -> String {
    let client = reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("metrics client");
    let url = format!("{}/_/metrics", endpoint);
    client
        .get(&url)
        .send()
        .await
        .expect("GET /_/metrics failed")
        .text()
        .await
        .expect("read /_/metrics body")
}

pub fn prometheus_counter_has_labels(metrics: &str, name: &str, labels: &[&str]) -> bool {
    metrics.lines().any(|line| {
        if !line.starts_with(name) || labels.iter().any(|label| !line.contains(label)) {
            return false;
        }
        line.rsplit_once(' ')
            .and_then(|(_, value)| value.trim().parse::<f64>().ok())
            .map(|value| value > 0.0)
            .unwrap_or(false)
    })
}

/// Whether a SigV4-signed request reaches `listener` within `wait`. Other
/// local software (a dev-server port scanner) may open unsigned
/// connections to any new port; only a signed request is the proxy's.
pub async fn signed_request_arrives(
    listener: tokio::net::TcpListener,
    wait: std::time::Duration,
) -> bool {
    use tokio::io::AsyncReadExt;
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let Ok(Ok((mut conn, _))) = tokio::time::timeout_at(deadline, listener.accept()).await
        else {
            return false;
        };
        let mut head = vec![0u8; 8192];
        let n = tokio::time::timeout(std::time::Duration::from_secs(1), conn.read(&mut head))
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(0);
        if String::from_utf8_lossy(&head[..n]).contains("AWS4-HMAC-SHA256") {
            return true;
        }
    }
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    use hmac::Mac;
    let mut mac = <hmac::Hmac<sha2::Sha256> as hmac::KeyInit>::new_from_slice(key).unwrap();
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

/// The signed fields of a browser form POST (PostObject) of the key
/// `post/x.txt`, in the order a browser sends them before the file. The
/// policy is valid and allows a file of `1..=max_len` bytes, so a refusal
/// comes from a gate of the handler and never from the policy.
pub fn signed_form_fields(
    bucket: &str,
    (access_key, secret): (&str, &str),
    max_len: u64,
) -> Vec<(&'static str, String)> {
    use base64::Engine;
    let (date, amz_date) = ("20260507", "20260507T120000Z");
    let credential = format!("{access_key}/{date}/us-east-1/s3/aws4_request");
    let policy = serde_json::json!({
        "expiration": "2099-01-01T00:00:00.000Z",
        "conditions": [
            { "bucket": bucket },
            ["starts-with", "$key", "post/"],
            { "x-amz-algorithm": "AWS4-HMAC-SHA256" },
            { "x-amz-credential": credential },
            { "x-amz-date": amz_date },
            ["content-length-range", 1, max_len]
        ]
    });
    let policy_b64 = base64::engine::general_purpose::STANDARD.encode(policy.to_string());
    let k = hmac_sha256(format!("AWS4{secret}").as_bytes(), date.as_bytes());
    let k = hmac_sha256(
        &hmac_sha256(&hmac_sha256(&k, b"us-east-1"), b"s3"),
        b"aws4_request",
    );
    let signature = hex::encode(hmac_sha256(&k, policy_b64.as_bytes()));
    vec![
        ("key", "post/x.txt".to_string()),
        ("policy", policy_b64),
        ("x-amz-algorithm", "AWS4-HMAC-SHA256".to_string()),
        ("x-amz-credential", credential),
        ("x-amz-date", amz_date.to_string()),
        ("x-amz-signature", signature),
    ]
}

/// A browser form POST (PostObject) of the key `post/x.txt`, signed with
/// `(access key, secret)` ([`signed_form_fields`], a file of up to 1 MiB).
pub fn signed_form_post(
    endpoint: &str,
    bucket: &str,
    creds: (&str, &str),
) -> reqwest::RequestBuilder {
    let mut form = reqwest::multipart::Form::new();
    for (name, value) in signed_form_fields(bucket, creds, 1048576) {
        form = form.text(name, value);
    }
    let form = form.part(
        "file",
        reqwest::multipart::Part::bytes(b"hi".to_vec())
            .file_name("x.txt")
            .mime_str("text/plain")
            .unwrap(),
    );
    reqwest::Client::new()
        .post(format!("{endpoint}/{bucket}"))
        .multipart(form)
}
