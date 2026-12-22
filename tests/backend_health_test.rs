// SPDX-License-Identifier: BUSL-1.1

//! Backend-health invariant tests (the beshu-b2 incident class).
//!
//! 1. A named backend that is UNREACHABLE at boot must not hide: the proxy
//!    starts DEGRADED and every request to a bucket routed there answers an
//!    honest 503 naming the backend and cause — while buckets on the healthy
//!    default backend keep working.
//! 2. When ALL configured backends fail the boot probe under the default
//!    `enforce` policy, the proxy refuses to start (exit code 1).
//!
//! No MinIO needed: the dead backend is a connection-refused local port.

use crate::common;

use common::TestServer;

/// Degraded boot: default filesystem backend healthy, named S3 backend dead.
/// The routed bucket 503s with the backend named; healthy buckets unaffected.
#[tokio::test]
async fn unhealthy_backend_gates_its_buckets_with_named_503() {
    crate::common::expect_server_errors(
        "the health gate answers 503 for a dead backend (asserted)",
    );
    // Absolute tempdir for the healthy filesystem backend — a relative path
    // would resolve against the spawned proxy's CWD (the repo root) and
    // leave litter behind.
    let good_dir = crate::common::data_dir();
    let server = TestServer::builder()
        .auth("bootstrap_key", "bootstrap_secret")
        .extra_yaml_storage_section(&format!(
            r#"
backends:
  - name: deadb2
    type: s3
    endpoint: "http://127.0.0.1:1"
    region: us-east-1
    access_key_id: x
    secret_access_key: y
    allow_local: true
  - name: gooddisk
    type: filesystem
    path: {}
buckets:
  doomed:
    backend: deadb2
  alive:
    backend: gooddisk
replication:
  enabled: true
  rules:
  - name: into-doomed
    enabled: false
    source:
      bucket: alive
      prefix: ""
    destination:
      bucket: doomed
      prefix: ""
lifecycle:
  enabled: true
  rules:
  - name: expire-doomed
    enabled: true
    bucket: doomed
    prefix: ""
    action: delete
    expire_after: 30d
"#,
            good_dir.path().display()
        ))
        // The harness defaults the boot probe OFF; this test is the gate's
        // coverage, so opt back in. `enforce` won't exit here — the default
        // + gooddisk backends are healthy, so the boot is DEGRADED not dead.
        .env("DGP_BOOT_BACKEND_PROBE", "enforce")
        .build()
        .await;

    let s3 = server.s3_client().await;

    // Healthy path: an EXPLICITLY-ROUTED bucket on a healthy filesystem
    // backend serves normally. (An unrouted create would scan ALL backends
    // for shadow-existence and fail-closed on the dead one — correct, but
    // not this test's subject.)
    s3.create_bucket().bucket("alive").send().await.unwrap();
    s3.put_object()
        .bucket("alive")
        .key("k.txt")
        .body(aws_sdk_s3::primitives::ByteStream::from_static(b"hello"))
        .send()
        .await
        .expect("healthy backend must keep serving");

    // Gated path: ANY verb against the doomed bucket answers 503
    // ServiceUnavailable with the backend name + cause class in the message —
    // never a timeout storm, never a misleading 404/empty-list.
    use aws_sdk_s3::error::ProvideErrorMetadata;
    let err = s3
        .list_objects_v2()
        .bucket("doomed")
        .send()
        .await
        .expect_err("bucket on an unreachable backend must not list");
    assert_eq!(
        err.meta().code().unwrap_or(""),
        "ServiceUnavailable",
        "expected the health gate's 503, got {err:?}"
    );
    let msg = err.meta().message().unwrap_or("").to_string();
    assert!(
        msg.contains("deadb2"),
        "503 message must NAME the unhealthy backend: {msg}"
    );
    assert!(
        msg.contains("unreachable") || msg.contains("unavailable"),
        "503 message must state the cause class: {msg}"
    );

    // The admin backends API surfaces the verdict for the GUI health column.
    let http = reqwest::Client::new();
    let login = http
        .post(format!("{}/_/api/admin/login", server.endpoint()))
        .json(&serde_json::json!({ "password": common::TEST_BOOTSTRAP_PASSWORD }))
        .send()
        .await
        .expect("admin login");
    assert!(login.status().is_success(), "login: {}", login.status());
    let cookie = login
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .to_string();
    let backends: serde_json::Value = http
        .get(format!("{}/_/api/admin/backends", server.endpoint()))
        .header("cookie", &cookie)
        .send()
        .await
        .expect("GET backends")
        .json()
        .await
        .expect("backends json");
    let dead = backends["backends"]
        .as_array()
        .expect("backends array")
        .iter()
        .find(|b| b["name"] == "deadb2")
        .expect("deadb2 listed");
    assert_eq!(
        dead["health"]["status"], "unreachable",
        "health verdict stamped on GET /backends: {dead}"
    );

    // "Test connection" endpoint: re-probe on demand, verdict returned.
    let probe: serde_json::Value = http
        .post(format!(
            "{}/_/api/admin/backends/deadb2/probe",
            server.endpoint()
        ))
        .header("cookie", &cookie)
        .send()
        .await
        .expect("POST probe")
        .json()
        .await
        .expect("probe json");
    assert_eq!(probe["status"], "unreachable", "probe verdict: {probe}");

    // Run-now of a job whose backend is gated answers 503 and starts no
    // run: the run would send its whole volume to a backend that cannot
    // answer, and keep its probe failing.
    for job in ["replication:into-doomed", "lifecycle:expire-doomed"] {
        let resp = http
            .post(format!(
                "{}/_/api/admin/jobs/{job}/run-now",
                server.endpoint()
            ))
            .header("cookie", &cookie)
            .send()
            .await
            .expect("POST run-now");
        let status = resp.status().as_u16();
        let body = resp.text().await.unwrap_or_default();
        assert_eq!(status, 503, "{job} run-now: {body}");
        assert!(body.contains("deadb2"), "{job} names the backend: {body}");
    }

    // The preview of a lifecycle rule reads the same backend: the same 503
    // with the same reason, never the scrubbed 500 of a server fault.
    let resp = http
        .post(format!(
            "{}/_/api/admin/jobs/lifecycle:expire-doomed/preview?fresh=true",
            server.endpoint()
        ))
        .header("cookie", &cookie)
        .send()
        .await
        .expect("POST preview");
    let status = resp.status().as_u16();
    let body = resp.text().await.unwrap_or_default();
    assert_eq!(status, 503, "preview: {body}");
    assert!(body.contains("deadb2"), "preview names the backend: {body}");
    assert!(
        !body.contains("internal"),
        "preview is no server fault: {body}"
    );
}

/// ALL backends dead + `enforce` (the default) → the proxy refuses to start.
#[tokio::test]
async fn all_backends_dead_exits_on_boot_under_enforce() {
    let dir = crate::common::data_dir();
    let config_path = dir.path().join("cfg.yaml");
    std::fs::write(
        &config_path,
        r#"
access:
  authentication: none
storage:
  backends:
    - name: default
      type: s3
      endpoint: "http://127.0.0.1:1"
      region: us-east-1
      access_key_id: x
      secret_access_key: y
      allow_local: true
"#,
    )
    .expect("write config");

    let mut child = common::proxy_binary()
        .current_dir(dir.path())
        .env("DGP_CONFIG", &config_path)
        .env("DGP_BOOT_BACKEND_PROBE", "enforce")
        .env("RUST_LOG", "deltaglider_proxy=error")
        .env("DGP_LISTEN_ADDR", "127.0.0.1:0")
        .env_remove("DGP_BOOTSTRAP_PASSWORD_HASH")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn proxy");

    // Connection-refused probes fail fast (2 attempts + 500ms backoff), so
    // exit(1) lands well within this window. Poll instead of a blind wait.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let status = loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            break status;
        }
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            panic!(
                "proxy with ALL backends dead must exit under enforce — still running after 30s"
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    };
    assert_eq!(status.code(), Some(1), "expected exit(1), got {status:?}");
}

/// The gate must judge a bucket by the backend the ROUTER sends it to. An
/// unrouted bucket that lives on a healthy named backend was gated by the
/// default backend's health (the config-only resolution), so an outage of
/// the default 503'd buckets it does not host.
#[tokio::test]
async fn unrouted_bucket_on_a_healthy_backend_is_served_while_the_default_is_down() {
    let primary_dir = crate::common::data_dir();
    let primary = primary_dir.path().join("primary");
    let disk_dir = crate::common::data_dir();
    // `downloads` exists on local-disk only and has no bucket policy.
    std::fs::create_dir_all(disk_dir.path().join("downloads")).unwrap();
    let server = TestServer::builder()
        .auth("bootstrap_key", "bootstrap_secret")
        .extra_yaml_storage_section(&format!(
            r#"
backends:
  - name: primary
    type: filesystem
    path: {}
  - name: local-disk
    type: filesystem
    path: {}
"#,
            primary.display(),
            disk_dir.path().display()
        ))
        .env("DGP_BOOT_BACKEND_PROBE", "enforce")
        .build()
        .await;
    let s3 = server.s3_client().await;
    s3.list_objects_v2()
        .bucket("downloads")
        .send()
        .await
        .expect("healthy: the router finds downloads on local-disk");

    // Take the default backend down (its root becomes a file) and re-probe.
    std::fs::remove_dir_all(&primary).unwrap();
    std::fs::write(&primary, b"not a directory").unwrap();
    let admin = common::admin_http_client(&server.endpoint()).await;
    let probe: serde_json::Value = admin
        .post(format!(
            "{}/_/api/admin/backends/primary/probe",
            server.endpoint()
        ))
        .send()
        .await
        .expect("probe")
        .json()
        .await
        .unwrap();
    assert_ne!(probe["verdict"], "healthy", "default must be down: {probe}");

    s3.list_objects_v2()
        .bucket("downloads")
        .send()
        .await
        .expect("a bucket on the healthy named backend must still be served");
}

/// A fake S3 endpoint that answers every request with an empty
/// ListAllMyBuckets result, until `hang` is set: then it reads requests and
/// never answers (a hung backend, like a SIGSTOPped process).
async fn fake_s3(hang: std::sync::Arc<std::sync::atomic::AtomicBool>) -> u16 {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let hang = hang.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let n = match sock.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => n,
                    };
                    buf.extend_from_slice(&chunk[..n]);
                    // One request per header block; the fake ignores bodies.
                    while let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        buf.drain(..end + 4);
                        if hang.load(std::sync::atomic::Ordering::SeqCst) {
                            std::future::pending::<()>().await;
                        }
                        let body = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
                            <ListAllMyBucketsResult><Owner><ID>x</ID></Owner>\
                            <Buckets></Buckets></ListAllMyBucketsResult>";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: application/xml\r\n\
                             content-length: {}\r\n\r\n{body}",
                            body.len()
                        );
                        if sock.write_all(resp.as_bytes()).await.is_err() {
                            return;
                        }
                    }
                }
            });
        }
    });
    port
}

async fn ready(ep: &str) -> (u16, serde_json::Value) {
    let resp = reqwest::get(format!("{ep}/_/ready")).await.unwrap();
    let status = resp.status().as_u16();
    (status, resp.json().await.unwrap())
}

fn hung_backend_yaml(port: u16, disk: &std::path::Path) -> String {
    format!(
        r#"
backends:
  - name: local-disk
    type: filesystem
    path: {}
  - name: hetzner-fsn1
    type: s3
    endpoint: "http://127.0.0.1:{port}"
    region: us-east-1
    access_key_id: x
    secret_access_key: y
    allow_local: true
default_backend: local-disk
buckets:
  releases:
    backend: hetzner-fsn1
"#,
        disk.display()
    )
}

/// Browser review #5: a backend that HANGS (answers nothing) must not hang
/// requests. The request times out after DGP_BACKEND_REQUEST_TIMEOUT_SECS
/// with a 503 that names the backend. The timeout starts a health probe of
/// the backend at once. The probe hangs too, so the backend is gated within
/// one probe round-trip: the next request gets the gate's fast 503, and
/// `/_/ready` lists the backend as unreachable. The failed request alone
/// does not gate (see `coordination::health` unit tests).
#[tokio::test]
async fn hung_backend_times_out_fast_and_is_marked_unhealthy() {
    crate::common::expect_server_errors("a hung backend answers 503 (asserted)");
    let hang = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let port = fake_s3(hang.clone()).await;
    let disk = crate::common::data_dir();
    let server = TestServer::builder()
        .auth("bootstrap_key", "bootstrap_secret")
        .extra_yaml_storage_section(&hung_backend_yaml(port, disk.path()))
        .env("DGP_BOOT_BACKEND_PROBE", "enforce")
        // The loop must not be what finds the hang in this test: its one
        // round runs at boot, so only the probe that the timeout starts
        // can find the hang.
        .env("DGP_BACKEND_HEALTH_INTERVAL_SECS", "3600")
        .env("DGP_BACKEND_REQUEST_TIMEOUT_SECS", "2")
        .build()
        .await;
    let ep = server.endpoint();
    let (_, body) = ready(&ep).await;
    assert_eq!(body["backends"]["hetzner-fsn1"], "healthy", "{body}");

    hang.store(true, std::sync::atomic::Ordering::SeqCst);
    // No client retries: the test times the proxy, not the SDK's backoff.
    let s3 = aws_sdk_s3::Client::from_conf(
        server
            .s3_client()
            .await
            .config()
            .to_builder()
            .retry_config(aws_sdk_s3::config::retry::RetryConfig::disabled())
            .build(),
    );
    use aws_sdk_s3::error::ProvideErrorMetadata;
    let t0 = std::time::Instant::now();
    let err = s3
        .head_object()
        .bucket("releases")
        .key("app-1.0.0.tar")
        .send()
        .await
        .expect_err("a hung backend cannot answer");
    let first = t0.elapsed();
    assert!(
        first < std::time::Duration::from_secs(15),
        "the request must end near the 2s timeout, took {first:?}"
    );
    // HEAD has no body, so check the status; GET carries the message.
    assert_eq!(
        err.raw_response().map(|r| r.status().as_u16()),
        Some(503),
        "{err:?}"
    );

    // The probe that the timeout started hangs as well: two attempts of
    // 2 s each (the request deadline), then the backend is gated.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(40);
    loop {
        let (_, body) = ready(&ep).await;
        if body["backends"]["hetzner-fsn1"] == "unreachable" {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the probe that the timeout started never gated the hung backend: {body}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }

    let t1 = std::time::Instant::now();
    let err = s3
        .get_object()
        .bucket("releases")
        .key("app-1.0.0.tar")
        .send()
        .await
        .expect_err("gated");
    assert!(
        t1.elapsed() < std::time::Duration::from_secs(1),
        "after the failed probe the gate answers at once, took {:?}",
        t1.elapsed()
    );
    assert_eq!(err.meta().code(), Some("ServiceUnavailable"), "{err:?}");
    assert!(
        err.meta().message().unwrap_or("").contains("hetzner-fsn1"),
        "{err:?}"
    );

    let (status, body) = ready(&ep).await;
    assert_eq!(body["backends"]["hetzner-fsn1"], "unreachable", "{body}");
    assert_eq!(body["backends"]["local-disk"], "healthy", "{body}");
    assert_eq!(
        status, 200,
        "one healthy backend keeps the node ready: {body}"
    );
}

/// The health loop probes HEALTHY backends too: a backend that hangs with no
/// traffic turns unreachable, and it recovers on its own when it answers.
#[tokio::test]
async fn health_loop_finds_a_hang_and_the_recovery() {
    let hang = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let port = fake_s3(hang.clone()).await;
    let disk = crate::common::data_dir();
    let server = TestServer::builder()
        .auth("bootstrap_key", "bootstrap_secret")
        .extra_yaml_storage_section(&hung_backend_yaml(port, disk.path()))
        .env("DGP_BOOT_BACKEND_PROBE", "enforce")
        .env("DGP_BACKEND_HEALTH_INTERVAL_SECS", "1")
        // The probe waits the request deadline per attempt; a hang gates
        // after two unanswered attempts (2 × 2 s here, 2 × 30 s by default).
        .env("DGP_BACKEND_REQUEST_TIMEOUT_SECS", "2")
        .build()
        .await;
    let ep = server.endpoint();
    let wait_for = |want: &'static str| {
        let ep = ep.clone();
        async move {
            // A hung probe takes two 2 s attempts before it reports.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(40);
            loop {
                let (_, body) = ready(&ep).await;
                if body["backends"]["hetzner-fsn1"] == want {
                    return;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "hetzner-fsn1 never became {want}: {body}"
                );
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        }
    };
    wait_for("healthy").await;
    hang.store(true, std::sync::atomic::Ordering::SeqCst);
    wait_for("unreachable").await;
    hang.store(false, std::sync::atomic::Ordering::SeqCst);
    wait_for("healthy").await;
}

/// A filesystem backend whose data directory vanishes answers 503 at once
/// on every verb, never a "missing" answer from the bucket cache or from
/// the local absence (R3-09), and serves again as soon as it returns.
#[tokio::test]
async fn a_vanished_data_dir_answers_503_at_once_and_recovers() {
    common::expect_server_errors("every verb answers 503 while the data dir is gone");
    let server = TestServer::filesystem().await;
    let http = server.http();
    let ep = server.endpoint();
    let bucket = server.bucket().to_string();
    let obj = format!("{ep}/{bucket}/dir/obj.txt");
    let ghost = format!("{ep}/{bucket}/dir/ghost.txt");
    let list = format!("{ep}/{bucket}?list-type=2");
    let empty = format!("{ep}/{bucket}?list-type=2&prefix=nothing-here/");
    let status = |r: reqwest::Response| r.status().as_u16();
    // Warm every cache: the PUT, the read miss and the empty LIST each find the bucket.
    assert_eq!(
        status(http.put(&obj).body(b"hello".to_vec()).send().await.unwrap()),
        200
    );
    assert_eq!(status(http.get(&obj).send().await.unwrap()), 200);
    assert_eq!(status(http.get(&ghost).send().await.unwrap()), 404);
    assert_eq!(status(http.get(&empty).send().await.unwrap()), 200);

    let root = server.data_dir().expect("fs data dir").to_path_buf();
    let aside = root.with_extension("aside");
    std::fs::rename(&root, &aside).unwrap();
    let started = std::time::Instant::now();
    let mut wrong = Vec::new();
    for (what, resp) in [
        ("GET", http.get(&obj).send().await.unwrap()),
        (
            "HEAD",
            http.request(reqwest::Method::HEAD, &obj)
                .send()
                .await
                .unwrap(),
        ),
        ("GET miss", http.get(&ghost).send().await.unwrap()),
        ("LIST", http.get(&list).send().await.unwrap()),
        ("empty LIST", http.get(&empty).send().await.unwrap()),
        (
            "PUT",
            http.put(&ghost).body(b"x".to_vec()).send().await.unwrap(),
        ),
        (
            "DELETE",
            http.request(reqwest::Method::DELETE, &obj)
                .send()
                .await
                .unwrap(),
        ),
    ] {
        let code = resp.status().as_u16();
        let body = resp.text().await.unwrap_or_default();
        if code != 503 {
            wrong.push(format!("{what}: {code} {body}"));
        }
    }
    assert!(wrong.is_empty(), "with no data dir: {wrong:#?}");
    assert!(started.elapsed() < std::time::Duration::from_secs(4));

    std::fs::rename(&aside, &root).unwrap();
    assert_eq!(
        status(http.get(&obj).send().await.unwrap()),
        200,
        "GET after the return"
    );
    let listed = http.get(&list).send().await.unwrap();
    assert_eq!(listed.status().as_u16(), 200);
    assert!(listed.text().await.unwrap().contains("dir/obj.txt"));
    assert_eq!(status(http.get(&ghost).send().await.unwrap()), 404);
}

/// R3-10: a request that finds a filesystem backend's data directory gone
/// gates the backend at once, not at the next health round, and the backend
/// opens again within seconds when the directory returns.
#[tokio::test]
async fn a_request_that_finds_the_data_dir_gone_updates_health_at_once() {
    common::expect_server_errors("requests answer 503 while the data dir is gone");
    let primary = crate::common::data_dir();
    let disk = crate::common::data_dir();
    let data = disk.path().join("data");
    std::fs::create_dir_all(data.join("photos")).unwrap();
    let server = TestServer::builder()
        .auth("bootstrap_key", "bootstrap_secret")
        .extra_yaml_storage_section(&format!(
            "\nbackends:\n  - name: primary\n    type: filesystem\n    path: {}\n  \
             - name: local-disk\n    type: filesystem\n    path: {}\n\
             buckets:\n  photos:\n    backend: local-disk\n",
            primary.path().display(),
            data.display()
        ))
        .env("DGP_BOOT_BACKEND_PROBE", "enforce")
        // No health round during the test: only the request can tell.
        .env("DGP_BACKEND_HEALTH_INTERVAL_SECS", "600")
        .build()
        .await;
    let ep = server.endpoint();
    let verdict = |ep: String| async move { ready(&ep).await.1["backends"]["local-disk"].clone() };
    let s3 = server.s3_client().await;
    s3.put_object()
        .bucket("photos")
        .key("a.jpg")
        .body(aws_sdk_s3::primitives::ByteStream::from_static(b"a"))
        .send()
        .await
        .expect("PUT while healthy");
    assert_eq!(verdict(ep.clone()).await, "healthy");

    let aside = disk.path().join("aside");
    std::fs::rename(&data, &aside).unwrap();
    let http = server.http();
    let got = http.get(format!("{ep}/photos/a.jpg")).send().await.unwrap();
    assert_eq!(got.status().as_u16(), 503);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while verdict(ep.clone()).await == "healthy" {
        assert!(std::time::Instant::now() < deadline, "never gated");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }

    std::fs::rename(&aside, &data).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while verdict(ep.clone()).await != "healthy" {
        assert!(std::time::Instant::now() < deadline, "never reopened");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let got = http.get(format!("{ep}/photos/a.jpg")).send().await.unwrap();
    assert_eq!(got.status().as_u16(), 200);
}

/// An unmounted volume leaves an empty directory with no `.dg-root` file:
/// reads and listings answer 503, never a miss, until the volume returns.
#[tokio::test]
async fn an_unmounted_volume_answers_503_until_it_returns() {
    common::expect_server_errors("requests answer 503 while the volume is away");
    let server = TestServer::filesystem().await;
    let http = server.http();
    let ep = server.endpoint();
    let bucket = server.bucket().to_string();
    let obj = format!("{ep}/{bucket}/dir/obj.txt");
    let list = format!("{ep}/{bucket}?list-type=2");
    let put = http.put(&obj).body(b"hello".to_vec()).send().await.unwrap();
    assert_eq!(put.status().as_u16(), 200);

    let root = server.data_dir().expect("fs data dir").to_path_buf();
    let volume = root.with_extension("volume");
    std::fs::rename(&root, &volume).unwrap();
    std::fs::create_dir(&root).unwrap();
    let mut wrong = Vec::new();
    for (what, url) in [("GET", &obj), ("LIST", &list)] {
        let resp = http.get(url).send().await.unwrap();
        let code = resp.status().as_u16();
        if code != 503 {
            wrong.push(format!(
                "{what}: {code} {}",
                resp.text().await.unwrap_or_default()
            ));
        }
    }
    assert!(wrong.is_empty(), "with the volume away: {wrong:#?}");
    assert!(
        !root.join(".dg-root").exists(),
        "a running proxy never marks a directory"
    );

    std::fs::remove_dir(&root).unwrap();
    std::fs::rename(&volume, &root).unwrap();
    let got = http.get(&obj).send().await.unwrap();
    assert_eq!(got.status().as_u16(), 200, "GET after the return");
}

/// At boot, a directory that holds data is adopted (the proxy writes its
/// `.dg-root` file); an empty one on its parent's device is refused with 503
/// and one log line that names the file to create, and serves once it is there.
#[tokio::test]
async fn boot_adopts_a_data_directory_and_refuses_an_empty_one() {
    common::expect_server_errors("the empty directory's bucket answers 503");
    let disks = tempfile::tempdir().unwrap();
    let (data, empty) = (disks.path().join("data"), disks.path().join("empty"));
    std::fs::create_dir_all(data.join("photos")).unwrap();
    std::fs::create_dir(&empty).unwrap();
    let mut server = TestServer::builder()
        .auth("bootstrap_key", "bootstrap_secret")
        .extra_yaml_storage_section(&format!(
            "\nbackends:\n  - name: local-disk\n    type: filesystem\n    path: {}\n  \
             - name: spare-disk\n    type: filesystem\n    path: {}\n\
             buckets:\n  photos:\n    backend: local-disk\n  scans:\n    backend: spare-disk\n",
            data.display(),
            empty.display()
        ))
        .build()
        .await;
    assert!(
        data.join(".dg-root").exists(),
        "the data directory is adopted"
    );
    assert!(
        !empty.join(".dg-root").exists(),
        "the empty directory is not"
    );
    let (ep, http) = (server.endpoint(), server.http());
    let put = http
        .put(format!("{ep}/photos/a.jpg"))
        .body(b"a".to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(put.status().as_u16(), 200);
    for url in [
        format!("{ep}/scans/a.jpg"),
        format!("{ep}/scans?list-type=2"),
    ] {
        let got = http.get(&url).send().await.unwrap();
        assert_eq!(got.status().as_u16(), 503, "{url}");
    }

    // The refused backend may be an unmounted volume: it keeps every new
    // name (503), as any backend that does not answer does.
    let fresh = http.put(format!("{ep}/fresh")).send().await.unwrap();
    assert_eq!(fresh.status().as_u16(), 503, "CreateBucket of a new name");
    assert!(!data.join("fresh").exists() && !empty.join("fresh").exists());
    assert!(server.data_dir().is_none_or(|d| !d.join("fresh").exists()));
    let listed = http.get(format!("{ep}/")).send().await.unwrap();
    assert_eq!(listed.status().as_u16(), 200, "ListBuckets");
    let names = listed.text().await.unwrap();
    assert!(names.contains("<Name>photos</Name>"), "{names}");
    assert_eq!(ready(&ep).await.0, 200, "ready while other backends serve");
    let admin = common::admin_http_client(&ep).await;
    let backends = admin
        .get(format!("{ep}/_/api/admin/backends"))
        .send()
        .await
        .unwrap();
    assert_eq!(backends.status().as_u16(), 200, "admin backends list");

    server.kill();
    let (_, output) = server.spawn_expect_exit(&[], 5).await;
    let tells = format!("until the file '{}/.dg-root' exists", empty.display());
    assert_eq!(output.matches(&tells).count(), 1, "{output}");

    // The file alone brings the refused backend up: no restart, no apply.
    server.respawn_with_env(&[]).await;
    let (ep, http) = (server.endpoint(), server.http());
    let down = http
        .get(format!("{ep}/scans?list-type=2"))
        .send()
        .await
        .unwrap();
    assert_eq!(down.status().as_u16(), 503, "refused again after the start");
    std::fs::write(empty.join(".dg-root"), b"").unwrap();
    std::fs::create_dir(empty.join("scans")).unwrap();
    let up = http
        .get(format!("{ep}/scans?list-type=2"))
        .send()
        .await
        .unwrap();
    assert_eq!(up.status().as_u16(), 200, "served once the file is there");
}

/// A backend that is down for a connection reason, and never listed its
/// buckets, may hold any name: CreateBucket of a new name answers 503 and
/// never makes the bucket on the default backend.
#[tokio::test]
async fn a_down_backend_that_never_listed_keeps_new_bucket_names() {
    common::expect_server_errors("CreateBucket answers 503 while a backend is down");
    let disk = common::data_dir();
    let server = TestServer::builder()
        .auth("bootstrap_key", "bootstrap_secret")
        .extra_yaml_storage_section(&format!(
            "\nbackends:\n  - name: local-disk\n    type: filesystem\n    path: {}\n  \
             - name: deadb2\n    type: s3\n    endpoint: \"http://127.0.0.1:1\"\n    \
             region: us-east-1\n    access_key_id: x\n    secret_access_key: y\n    \
             allow_local: true\ndefault_backend: local-disk\n",
            disk.path().display()
        ))
        .build()
        .await;
    let (ep, http) = (server.endpoint(), server.http());
    let made = http.put(format!("{ep}/fresh")).send().await.unwrap();
    assert_eq!(made.status().as_u16(), 503);
    assert!(
        !disk.path().join("fresh").exists(),
        "not made on the default backend"
    );
    let other = http.put(format!("{ep}/other")).send().await.unwrap();
    assert_eq!(
        other.status().as_u16(),
        503,
        "every new name waits for the backend"
    );
}
