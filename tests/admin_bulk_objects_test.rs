// SPDX-License-Identifier: BUSL-1.1

//! Tests for the file browser's bulk operations: the copy, move and delete
//! jobs (`POST /_/api/admin/jobs`, `/_/api/admin/objects/jobs/:id`) and the
//! zip and list endpoints (`/_/api/admin/objects/{zip,list}`).
//!
//! These replace what the React s3-browser previously orchestrated via
//! @aws-sdk/client-s3 in the browser. Each test exercises the public
//! HTTP contract — the same shape the React client will call.

use crate::common;

use common::{admin_http_client, TestServer};
use serde_json::{json, Value};

/// Bulk copy with relative-path preservation. Two source keys, one
/// nested, copied into a destination prefix; both expected destination
/// keys land.
#[tokio::test]
async fn test_bulk_copy_preserves_relative_paths() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    let admin = admin_http_client(&server.endpoint()).await;
    let bucket = server.bucket();

    // Seed 2 source keys.
    for key in ["a.txt", "nested/b.txt"] {
        http.put(format!("{}/{}/{}", server.endpoint(), bucket, key))
            .body(b"x".to_vec())
            .send()
            .await
            .unwrap();
    }

    let body = json!({
        "source_bucket": bucket,
        "dest_bucket": bucket,
        "dest_prefix": "copy-of/",
        "items": [
            { "source_key": "a.txt", "relative": "a.txt" },
            { "source_key": "nested/b.txt", "relative": "nested/b.txt" }
        ]
    });
    let r = common::run_transfer(&admin, &server.endpoint(), "copy", body).await;
    assert_eq!(r["succeeded"].as_u64(), Some(2));
    assert_eq!(r["failed"].as_u64(), Some(0));

    // Verify destinations.
    for key in ["copy-of/a.txt", "copy-of/nested/b.txt"] {
        let head = http
            .head(format!("{}/{}/{}", server.endpoint(), bucket, key))
            .send()
            .await
            .unwrap();
        assert_eq!(head.status().as_u16(), 200, "dest key {} missing", key);
    }
}

/// Collisions in the destination plan must be rejected BEFORE any copy.
#[tokio::test]
async fn test_bulk_copy_rejects_collisions() {
    let server = TestServer::filesystem().await;
    let admin = admin_http_client(&server.endpoint()).await;

    let body = json!({
        "source_bucket": server.bucket(),
        "dest_bucket": server.bucket(),
        "dest_prefix": "out/",
        // Two relative keys that resolve to the same dest_key:
        "items": [
            { "source_key": "a/x.txt", "relative": "x.txt" },
            { "source_key": "b/x.txt", "relative": "x.txt" }
        ]
    });
    let resp = common::start_job(&admin, &server.endpoint(), "copy", body).await;
    assert_eq!(resp.status().as_u16(), 409);
}

/// Bulk move = copy + source-delete only when ALL copies succeeded.
/// Source bucket loses the items; destination gains them.
#[tokio::test]
async fn test_bulk_move_atomic_delete() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    let admin = admin_http_client(&server.endpoint()).await;
    let bucket = server.bucket();

    for key in ["mv1.txt", "mv2.txt"] {
        http.put(format!("{}/{}/{}", server.endpoint(), bucket, key))
            .body(b"data".to_vec())
            .send()
            .await
            .unwrap();
    }

    let body = json!({
        "source_bucket": bucket,
        "dest_bucket": bucket,
        "dest_prefix": "moved/",
        "items": [
            { "source_key": "mv1.txt", "relative": "mv1.txt" },
            { "source_key": "mv2.txt", "relative": "mv2.txt" }
        ]
    });
    let r = common::run_transfer(&admin, &server.endpoint(), "move", body).await;
    assert_eq!(r["succeeded"].as_u64(), Some(2));
    assert_eq!(r["deleted"].as_u64(), Some(2));

    // Sources gone, destinations present.
    for src in ["mv1.txt", "mv2.txt"] {
        let head = http
            .head(format!("{}/{}/{}", server.endpoint(), bucket, src))
            .send()
            .await
            .unwrap();
        assert_eq!(
            head.status().as_u16(),
            404,
            "source {} should be deleted",
            src
        );
    }
    for dst in ["moved/mv1.txt", "moved/mv2.txt"] {
        let head = http
            .head(format!("{}/{}/{}", server.endpoint(), bucket, dst))
            .send()
            .await
            .unwrap();
        assert_eq!(head.status().as_u16(), 200, "dest {} missing", dst);
    }
}

/// A delete job is idempotent: a key that is already absent does not fail it.
#[tokio::test]
async fn test_delete_job_is_idempotent_on_missing_keys() {
    let server = TestServer::filesystem().await;
    let http = server.http();
    let admin = admin_http_client(&server.endpoint()).await;
    let ep = server.endpoint();
    let bucket = server.bucket();

    http.put(format!("{ep}/{bucket}/exists.txt"))
        .body(b"x".to_vec())
        .send()
        .await
        .unwrap();

    let resp = admin
        .post(format!("{ep}/_/api/admin/jobs"))
        .json(&serde_json::json!({ "kind": "delete", "params": json!({ "bucket": bucket, "keys": ["exists.txt", "ghost.txt"], "expected": 2 }) }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 202);
    wait_for_deletes(&admin, &ep, bucket).await;
    let gone = http
        .head(format!("{ep}/{bucket}/exists.txt"))
        .send()
        .await
        .unwrap();
    assert_eq!(gone.status().as_u16(), 404);
}

/// Each key that a delete job removes gets its `ObjectDeleted` event.
#[tokio::test]
async fn test_delete_job_records_an_event_per_key() {
    let server = TestServer::builder()
        .extra_yaml_section("advanced", common::OUTBOX_READER_YAML)
        .build()
        .await;
    let http = server.http();
    let admin = admin_http_client(&server.endpoint()).await;
    let ep = server.endpoint();
    let bucket = server.bucket();
    let keys = ["run/a.txt", "run/b.txt", "other/c.txt"];
    for key in keys {
        let r = http
            .put(format!("{ep}/{bucket}/{key}"))
            .body("payload")
            .send()
            .await
            .unwrap();
        assert!(r.status().is_success(), "PUT {key}: {}", r.status());
    }

    let resp = admin
        .post(format!("{ep}/_/api/admin/jobs"))
        .json(&serde_json::json!({ "kind": "delete", "params": json!({ "bucket": bucket, "keys": keys, "expected": 3 }) }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 202);
    wait_for_deletes(&admin, &ep, bucket).await;

    for key in keys {
        let r = http
            .get(format!("{ep}/{bucket}/{key}"))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 404, "{key} is gone");
    }
    let deleted = |rows: &[Value], key: &str| {
        rows.iter()
            .any(|e| e["kind"] == "ObjectDeleted" && e["key"] == key)
    };
    let outbox =
        common::wait_for_outbox(&admin, &ep, |rows| keys.iter().all(|k| deleted(rows, k))).await;
    let rows = outbox["rows"].as_array().expect("outbox rows");
    for key in keys {
        assert!(
            rows.iter()
                .any(|e| e["kind"] == "ObjectDeleted" && e["key"] == key),
            "no ObjectDeleted for {key}: {outbox}"
        );
    }
}

/// Zip download bundles requested objects, returns application/zip
/// with the right Content-Disposition.
#[tokio::test]
async fn test_zip_download_returns_archive() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    let admin = admin_http_client(&server.endpoint()).await;
    let bucket = server.bucket();

    // Seed 2 small files.
    for (key, body) in [("z1.txt", &b"alpha"[..]), ("z2.txt", &b"bravo"[..])] {
        http.put(format!("{}/{}/{}", server.endpoint(), bucket, key))
            .body(body.to_vec())
            .send()
            .await
            .unwrap();
    }

    let resp = admin
        .get(format!(
            "{}/_/api/admin/objects/zip?keys={}/z1.txt,{}/z2.txt",
            server.endpoint(),
            bucket,
            bucket
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let ct = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(ct.contains("application/zip"), "ct: {}", ct);
    let cd = resp
        .headers()
        .get("content-disposition")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    assert!(
        cd.contains("attachment") && cd.contains(".zip"),
        "cd: {}",
        cd
    );
    let body = resp.bytes().await.unwrap();
    // Local-file header magic is "PK\x03\x04".
    assert_eq!(&body[..4], b"PK\x03\x04");
    // Both names appear somewhere in the archive (uncompressed STORED, so
    // the bytes are inline).
    let s = body.iter().copied().collect::<Vec<u8>>();
    let s_str = String::from_utf8_lossy(&s);
    assert!(s_str.contains("z1.txt"));
    assert!(s_str.contains("z2.txt"));
}

/// Read every entry of a ZIP body: (name, content), in archive order.
fn unzip(body: &[u8]) -> Vec<(String, Vec<u8>)> {
    use std::io::Read;
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(body)).expect("a complete ZIP");
    (0..z.len())
        .map(|i| {
            let mut f = z.by_index(i).unwrap();
            let mut data = Vec::new();
            // read_to_end checks each entry's CRC-32.
            f.read_to_end(&mut data).unwrap();
            (f.name().unwrap().into_owned(), data)
        })
        .collect()
}

/// U4: the ZIP streams (no Content-Length: the proxy does not build the
/// archive first) and holds the exact bytes of a delta-reconstructed
/// object, decoded through the spooled streaming path, and of a 24 MiB
/// passthrough object. A missing key lands in the skip report.
#[tokio::test]
async fn test_zip_streams_delta_and_large_objects() {
    let server = TestServer::builder()
        // Every delta GET decodes to a spool file, the path of large deltas.
        .env("DGP_SPOOL_THRESHOLD_BYTES", "1")
        .build()
        .await;
    let http = server.http();
    let admin = admin_http_client(&server.endpoint()).await;
    let ep = server.endpoint();
    let bucket = server.bucket().to_string();

    let base = common::generate_binary(200_000, 7);
    let variant = common::mutate_binary(&base, 0.01);
    let big = common::big_passthrough_body(24 * 1024 * 1024);
    common::put_and_get_storage_type(
        &http,
        &ep,
        &bucket,
        "rel/v1.zip",
        base.clone(),
        "application/zip",
    )
    .await;
    let st = common::put_and_get_storage_type(
        &http,
        &ep,
        &bucket,
        "rel/v2.zip",
        variant.clone(),
        "application/zip",
    )
    .await;
    assert_eq!(st, "delta", "the fixture needs a delta-stored object");
    common::put_object(
        &http,
        &ep,
        &bucket,
        "rel/media/clip.mp4",
        big.clone(),
        "video/mp4",
    )
    .await;

    let keys = [
        "rel/v1.zip",
        "rel/v2.zip",
        "rel/ghost.bin",
        "rel/media/clip.mp4",
    ]
    .map(|k| format!("{bucket}/{k}"))
    .join(",");
    let resp = admin
        .get(format!("{ep}/_/api/admin/objects/zip"))
        .query(&[("keys", keys)])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    assert!(
        resp.headers().get("content-length").is_none(),
        "a streamed ZIP has no Content-Length: {:?}",
        resp.headers()
    );
    let body = resp.bytes().await.unwrap();
    let entries = unzip(&body);
    let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        [
            "v1.zip",
            "v2.zip",
            "media/clip.mp4",
            "_deltaglider-skipped-files.txt"
        ]
    );
    assert!(entries[0].1 == base, "reference object differs");
    assert!(
        entries[1].1 == variant,
        "delta-reconstructed object differs"
    );
    assert!(entries[2].1 == big, "large passthrough object differs");
    let report = String::from_utf8(entries[3].1.clone()).unwrap();
    assert!(report.contains("rel/ghost.bin"), "{report}");
}

/// U4: an object that fails after its bytes started (here: its file on
/// disk is shorter than its metadata says) aborts the download. The client
/// sees a failed transfer, never a well-formed archive that lacks bytes.
#[tokio::test]
async fn test_zip_aborts_when_an_object_fails_mid_stream() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    let admin = admin_http_client(&server.endpoint()).await;
    let ep = server.endpoint();
    let bucket = server.bucket().to_string();
    common::put_object(
        &http,
        &ep,
        &bucket,
        "m/a.mp4",
        b"first".to_vec(),
        "video/mp4",
    )
    .await;
    let clip = common::big_passthrough_body(1024 * 1024);
    common::put_object(&http, &ep, &bucket, "m/clip.mp4", clip, "video/mp4").await;
    // Truncate the stored file in place; its xattr metadata keeps the size.
    let stored = walkdir(server.data_dir().expect("filesystem data dir"))
        .into_iter()
        .find(|p| p.file_name().is_some_and(|n| n == "clip.mp4"))
        .expect("stored clip.mp4");
    std::fs::OpenOptions::new()
        .write(true)
        .open(&stored)
        .unwrap()
        .set_len(1000)
        .unwrap();

    let resp = admin
        .get(format!("{ep}/_/api/admin/objects/zip"))
        .query(&[("keys", format!("{bucket}/m/a.mp4,{bucket}/m/clip.mp4"))])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let body = resp.bytes().await;
    assert!(body.is_err(), "the download must fail, got a complete body");
}

fn walkdir(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let mut todo = vec![root.to_path_buf()];
    while let Some(dir) = todo.pop() {
        for e in std::fs::read_dir(&dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                todo.push(p);
            } else {
                out.push(p);
            }
        }
    }
    out
}

/// A ZIP download is audited like bulk copy/move/delete: action
/// `bulk_zip`, the bucket, the key count and the IAM denials in the target,
/// the actor's IP and User-Agent.
#[tokio::test]
async fn test_zip_download_is_audited() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    let admin = admin_http_client(&server.endpoint()).await;
    let ep = server.endpoint();
    let bucket = server.bucket().to_string();
    common::put_object(&http, &ep, &bucket, "au/a.txt", b"a".to_vec(), "text/plain").await;
    let resp = admin
        .get(format!("{ep}/_/api/admin/objects/zip"))
        .header("user-agent", "zip-audit-test/1.0")
        .query(&[("keys", format!("{bucket}/au/a.txt,{bucket}/au/ghost.txt"))])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    resp.bytes().await.unwrap();
    let audit: Value = admin
        .get(format!("{ep}/_/api/admin/audit?limit=100"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let rows = audit["entries"]
        .as_array()
        .or(audit.as_array())
        .expect("audit rows");
    let row = rows
        .iter()
        .find(|e| e["action"] == "bulk_zip")
        .unwrap_or_else(|| panic!("no bulk_zip entry: {audit}"));
    let target = row["target"].as_str().unwrap();
    assert!(
        target.contains(&bucket) && target.contains("keys=2") && target.contains("denied=0"),
        "{row}"
    );
    assert_eq!(row["ua"], "zip-audit-test/1.0", "{row}");
    assert!(
        row["ip"]
            .as_str()
            .is_some_and(|ip| ip != "unknown" && !ip.is_empty()),
        "{row}"
    );
}

/// list_all expands a folder selection to the absolute key list.
#[tokio::test]
async fn test_list_all_expands_folder() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    let admin = admin_http_client(&server.endpoint()).await;
    let bucket = server.bucket();

    for key in ["folder/a.txt", "folder/sub/b.txt", "outside/c.txt"] {
        http.put(format!("{}/{}/{}", server.endpoint(), bucket, key))
            .body(b"x".to_vec())
            .send()
            .await
            .unwrap();
    }

    let resp = admin
        .get(format!(
            "{}/_/api/admin/objects/list?bucket={}&prefix=folder/",
            server.endpoint(),
            bucket
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let r: Value = resp.json().await.unwrap();
    let keys: Vec<String> = r["keys"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    assert!(keys.contains(&"folder/a.txt".to_string()));
    assert!(keys.contains(&"folder/sub/b.txt".to_string()));
    assert!(!keys.iter().any(|k| k.starts_with("outside/")));
    assert_eq!(r["truncated"].as_bool(), Some(false));
}

/// The next page of a folder listing starts after `start_after`, so the
/// browser reads a folder of any size page by page.
#[tokio::test]
async fn test_list_all_starts_after_the_given_key() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    let admin = admin_http_client(&server.endpoint()).await;
    let bucket = server.bucket();
    for key in ["folder/a.txt", "folder/b.txt", "folder/c.txt"] {
        http.put(format!("{}/{}/{}", server.endpoint(), bucket, key))
            .body(b"x".to_vec())
            .send()
            .await
            .unwrap();
    }
    let r: Value = admin
        .get(format!(
            "{}/_/api/admin/objects/list?bucket={}&prefix=folder/&start_after=folder/a.txt",
            server.endpoint(),
            bucket
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        r["keys"],
        serde_json::json!(["folder/b.txt", "folder/c.txt"])
    );
    assert_eq!(r["truncated"].as_bool(), Some(false));
    assert!(r.get("next_start_after").is_none(), "{r}");
}

/// list_all refuses an empty prefix to avoid accidentally walking
/// the entire bucket via the bulk-resolve helper.
#[tokio::test]
async fn test_list_all_refuses_empty_prefix() {
    let server = TestServer::filesystem().await;
    let admin = admin_http_client(&server.endpoint()).await;
    let resp = admin
        .get(format!(
            "{}/_/api/admin/objects/list?bucket={}&prefix=",
            server.endpoint(),
            server.bucket()
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 400);
}

/// S6: admin handlers call the engine directly, so s3s never validates their
/// bucket names. A bucket like `../x` or `/etc` must be refused before any
/// filesystem path is built from it; so must `..` key segments.
#[tokio::test]
async fn test_admin_inputs_refuse_path_escapes() {
    let server = TestServer::filesystem().await;
    let admin = admin_http_client(&server.endpoint()).await;
    let ep = server.endpoint();
    let bucket = server.bucket();

    let copy = |src: &str, key: &str| {
        json!({
            "source_bucket": src,
            "dest_bucket": bucket,
            "items": [{ "source_key": key, "relative": "x" }]
        })
    };
    for body in [
        copy("../escape", "a"),
        copy("/etc", "passwd"),
        copy(bucket, "../../x"),
    ] {
        let r = admin
            .post(format!("{ep}/_/api/admin/jobs"))
            .json(&serde_json::json!({ "kind": "copy", "params": body }))
            .send()
            .await
            .unwrap();
        assert!(r.status().is_client_error(), "copy {body}: {}", r.status());
    }
    let r = admin
        .post(format!("{ep}/_/api/admin/jobs"))
        .json(&serde_json::json!({ "kind": "delete", "params": json!({ "bucket": bucket, "keys": ["../../outside"] }) }))
        .send()
        .await
        .unwrap();
    assert!(r.status().is_client_error(), "delete: {}", r.status());
    let r = admin
        .get(format!("{ep}/_/api/admin/objects/zip?keys=..%2Fx%2Fsecret"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 400, "zip");
    let r = common::start_job(
        &admin,
        &ep,
        "scan",
        json!({ "bucket": "/tmp", "prefix": "" }),
    )
    .await;
    assert!(r.status().is_client_error(), "usage scan: {}", r.status());
    let r = common::start_job(
        &admin,
        &ep,
        "scan",
        json!({ "bucket": bucket, "prefix": "../../" }),
    )
    .await;
    assert!(r.status().is_client_error(), "folder scan: {}", r.status());
    let r = admin
        .get(format!("{ep}/_/api/admin/usage/{bucket}?prefix=..%2F..%2F"))
        .send()
        .await
        .unwrap();
    assert!(r.status().is_client_error(), "usage read: {}", r.status());
}

/// S5 (CSRF): the session cookie is SameSite=Strict, which does not stop a
/// page on a sibling subdomain (same site, other origin). A state-changing
/// admin request that the browser marks as not same-origin must be refused;
/// the same request from our own origin, or from a non-browser client with
/// no fetch metadata, must pass.
#[tokio::test]
async fn test_admin_writes_refuse_cross_origin_browser_requests() {
    let server = TestServer::filesystem().await;
    let admin = admin_http_client(&server.endpoint()).await;
    let url = format!("{}/_/api/admin/jobs", server.endpoint());
    let body =
        json!({ "kind": "delete", "params": { "bucket": server.bucket(), "keys": ["nope.txt"] } });

    for (site, origin) in [
        (Some("same-site"), None),
        (Some("cross-site"), None),
        (None, Some("https://evil.example")),
    ] {
        let mut req = admin.post(&url).json(&body);
        if let Some(s) = site {
            req = req.header("Sec-Fetch-Site", s);
        }
        if let Some(o) = origin {
            req = req.header("Origin", o);
        }
        let r = req.send().await.unwrap();
        assert_eq!(r.status().as_u16(), 403, "site={site:?} origin={origin:?}");
    }
    let r = admin
        .post(&url)
        .header("Sec-Fetch-Site", "same-origin")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 202, "same-origin");
    let r = admin.post(&url).json(&body).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 202, "non-browser client");
}

/// D12: moving folder `f/` into its own subfolder `f/sub/` maps `f/1` onto
/// `f/sub/1`, which is itself a selected source not yet copied. The copy
/// loop overwrote it, then the delete phase removed it: `f/sub/1`'s bytes
/// were lost. A plan whose destination is another selected source must be
/// refused before anything is written.
#[tokio::test]
async fn test_move_into_own_subfolder_is_refused() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    let admin = admin_http_client(&server.endpoint()).await;
    let ep = server.endpoint();
    let bucket = server.bucket();
    for (key, body) in [("f/1", "top"), ("f/sub/1", "nested")] {
        http.put(format!("{ep}/{bucket}/{key}"))
            .body(body)
            .send()
            .await
            .unwrap();
    }
    let body = json!({
        "source_bucket": bucket,
        "dest_bucket": bucket,
        "dest_prefix": "f/sub/",
        "items": [
            { "source_key": "f/1", "relative": "1" },
            { "source_key": "f/sub/1", "relative": "sub/1" }
        ]
    });
    for op in ["move", "copy"] {
        let r = common::start_job(&admin, &ep, op, body.clone()).await;
        assert_eq!(r.status().as_u16(), 409, "{op}");
    }
    for (key, want) in [("f/1", "top"), ("f/sub/1", "nested")] {
        let got = http
            .get(format!("{ep}/{bucket}/{key}"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert_eq!(got, want, "{key} must be intact");
    }
}

/// Tier 4: admin bulk copy/move/delete called the engine directly and
/// skipped the quota gate, the event outbox and the audit log that the S3
/// path applies to the same writes.
#[tokio::test]
async fn test_bulk_ops_honour_quota_and_record_events_and_audit() {
    let server = TestServer::builder()
        .bucket_policy("frozen-bkt", "quota_bytes: 0")
        .extra_yaml_section("advanced", common::OUTBOX_READER_YAML)
        .build()
        .await;
    let http = server.http();
    let admin = admin_http_client(&server.endpoint()).await;
    let ep = server.endpoint();
    let bucket = server.bucket();
    http.put(format!("{ep}/{bucket}/src.txt"))
        .body("payload")
        .send()
        .await
        .unwrap();
    let r = http.put(format!("{ep}/frozen-bkt")).send().await.unwrap();
    assert!(r.status().is_success(), "create frozen-bkt: {}", r.status());

    // Quota: a frozen destination refuses the copy.
    let r = common::run_transfer(
        &admin,
        &ep,
        "copy",
        json!({
            "source_bucket": bucket, "dest_bucket": "frozen-bkt",
            "items": [{ "source_key": "src.txt", "relative": "src.txt" }]
        }),
    )
    .await;
    assert_eq!(r["succeeded"].as_u64(), Some(0), "{r}");
    assert_eq!(r["failed"].as_u64(), Some(1), "{r}");

    // Outbox + audit: a copy and a delete are recorded.
    let r = common::run_transfer(
        &admin,
        &ep,
        "copy",
        json!({
            "source_bucket": bucket, "dest_bucket": bucket, "dest_prefix": "cp/",
            "items": [{ "source_key": "src.txt", "relative": "src.txt" }]
        }),
    )
    .await;
    assert_eq!(r["succeeded"], 1, "{r}");
    let r = admin
        .post(format!("{ep}/_/api/admin/jobs"))
        .json(&serde_json::json!({ "kind": "delete", "params": json!({ "bucket": bucket, "keys": ["cp/src.txt"], "expected": 1 }) }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 202);
    let has_in = |rows: &[Value], kind: &str| {
        rows.iter()
            .any(|e| e["kind"] == kind && e["key"] == "cp/src.txt")
    };
    let outbox = common::wait_for_outbox(&admin, &ep, |rows| {
        has_in(rows, "ObjectCopied") && has_in(rows, "ObjectDeleted")
    })
    .await;
    let rows = outbox["rows"].as_array().expect("outbox rows");
    let has = |kind: &str| has_in(rows, kind);
    assert!(has("ObjectCopied"), "no ObjectCopied: {outbox}");
    assert!(has("ObjectDeleted"), "no ObjectDeleted: {outbox}");
    // Each row carries its per-endpoint delivery state (none: delivery is off).
    assert!(
        rows.iter()
            .all(|e| e["deliveries"].as_array().is_some_and(Vec::is_empty)),
        "rows must carry an empty deliveries list: {outbox}"
    );
    let audit: Value = admin
        .get(format!("{ep}/_/api/admin/audit?limit=100"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let text = audit.to_string();
    assert!(
        text.contains("bulk_copy") && text.contains("bulk_delete_job_started"),
        "{text}"
    );
}

/// Browser review #11: a non-admin browser session (S3BrowserLift) may use
/// the bulk endpoints, and every key is authorized with the user's own IAM
/// policy, like the S3 API. Allowed keys work; denied keys are reported one
/// by one.
#[tokio::test]
async fn browser_session_bulk_ops_are_authorized_per_key() {
    let server = TestServer::builder()
        .auth("BULKLIFT", "BULKLIFTSECRET")
        .build()
        .await;
    let ep = server.endpoint();
    let bucket = server.bucket().to_string();
    let admin = admin_http_client(&ep).await;
    let s3 = server.s3_client().await;
    for key in ["dana/a.txt", "dana/b.txt", "shared/c.txt"] {
        s3.put_object()
            .bucket(&bucket)
            .key(key)
            .body(aws_sdk_s3::primitives::ByteStream::from_static(b"x"))
            .send()
            .await
            .unwrap();
    }
    // dana: everything under dana/, nothing else.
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

    // Copy: the allowed item lands, the denied source is reported.
    let r = common::run_transfer(
        &dana,
        &ep,
        "copy",
        json!({
            "source_bucket": bucket,
            "dest_bucket": bucket,
            "dest_prefix": "dana/copies/",
            "items": [
                { "source_key": "dana/a.txt", "relative": "a.txt" },
                { "source_key": "shared/c.txt", "relative": "c.txt" }
            ]
        }),
    )
    .await;
    assert_eq!(
        (r["succeeded"].as_u64(), r["failed"].as_u64()),
        (Some(1), Some(1)),
        "{r}"
    );
    assert_eq!(r["failures"][0]["source_key"], "shared/c.txt", "{r}");
    assert!(
        r["failures"][0]["error"]
            .as_str()
            .unwrap()
            .contains("AccessDenied"),
        "{r}"
    );

    // Copy INTO a prefix dana may not write: denied per key.
    let r = common::run_transfer(
        &dana,
        &ep,
        "copy",
        json!({
            "source_bucket": bucket,
            "dest_bucket": bucket,
            "dest_prefix": "shared/",
            "items": [{ "source_key": "dana/a.txt", "relative": "a.txt" }]
        }),
    )
    .await;
    assert_eq!(r["failed"].as_u64(), Some(1), "{r}");

    // Delete job: the allowed key goes, the denied key stays.
    let resp = dana
        .post(format!("{ep}/_/api/admin/jobs"))
        .json(&serde_json::json!({ "kind": "delete", "params": json!({
            "bucket": bucket,
            "keys": ["dana/b.txt", "shared/c.txt"],
            "expected": 2
        }) }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 202);
    wait_for_deletes(&admin, &ep, &bucket).await;
    assert!(
        s3.head_object()
            .bucket(&bucket)
            .key("dana/b.txt")
            .send()
            .await
            .is_err(),
        "the allowed key must go"
    );
    s3.head_object()
        .bucket(&bucket)
        .key("shared/c.txt")
        .send()
        .await
        .expect("the denied key must survive");

    // ZIP: a denied key is not in the archive; only denied keys → 403.
    let resp = dana
        .get(format!("{ep}/_/api/admin/objects/zip"))
        .query(&[("keys", format!("{bucket}/shared/c.txt"))])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 403);
    let resp = dana
        .get(format!("{ep}/_/api/admin/objects/zip"))
        .query(&[("keys", format!("{bucket}/dana/a.txt,{bucket}/shared/c.txt"))])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    // The denied key's bytes are not in the archive; the report names it.
    let entries = unzip(&resp.bytes().await.unwrap());
    let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["dana/a.txt", "_deltaglider-skipped-files.txt"]);
    let report = String::from_utf8(entries[1].1.clone()).unwrap();
    assert!(
        report.contains("shared/c.txt") && report.contains("AccessDenied"),
        "{report}"
    );

    // List: dana's folder expands; another folder lists as empty (the S3
    // LIST rule: admitted, and filtered to the keys the user can see).
    let resp = dana
        .get(format!("{ep}/_/api/admin/objects/list"))
        .query(&[("bucket", bucket.as_str()), ("prefix", "dana/")])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let r: Value = resp.json().await.unwrap();
    assert!(
        r["keys"]
            .as_array()
            .unwrap()
            .iter()
            .all(|k| k.as_str().unwrap().starts_with("dana/")),
        "{r}"
    );
    let resp = dana
        .get(format!("{ep}/_/api/admin/objects/list"))
        .query(&[("bucket", bucket.as_str()), ("prefix", "shared/")])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let r: Value = resp.json().await.unwrap();
    assert_eq!(r["keys"], json!([]), "{r}");
}

/// A bulk copy takes the destination's object write lock, which a
/// conditional CompleteMultipartUpload holds through its store: the copy
/// waits for the completion and lands after it. It used to store at once,
/// inside the completion's write window.
#[tokio::test]
async fn test_bulk_copy_waits_for_a_completion_of_the_destination() {
    let server = TestServer::builder()
        .env("DGP_TEST_COMPLETE_STALL_MS", "1500")
        .build()
        .await;
    let s3 = server.s3_client().await;
    let admin = admin_http_client(&server.endpoint()).await;
    let bucket = server.bucket().to_string();
    let key = "dst.bin";
    s3.put_object()
        .bucket(&bucket)
        .key("src.bin")
        .body(aws_sdk_s3::primitives::ByteStream::from(b"copied".to_vec()))
        .send()
        .await
        .unwrap();
    let upload_id = s3
        .create_multipart_upload()
        .bucket(&bucket)
        .key(key)
        .send()
        .await
        .unwrap()
        .upload_id()
        .unwrap()
        .to_string();
    let etag = s3
        .upload_part()
        .bucket(&bucket)
        .key(key)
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
    let completed = aws_sdk_s3::types::CompletedMultipartUpload::builder()
        .parts(
            aws_sdk_s3::types::CompletedPart::builder()
                .part_number(1)
                .e_tag(etag)
                .build(),
        )
        .build();
    let complete = {
        let s3 = s3.clone();
        let bucket = bucket.clone();
        tokio::spawn(async move {
            s3.complete_multipart_upload()
                .bucket(&bucket)
                .key(key)
                .upload_id(&upload_id)
                .if_none_match("*")
                .multipart_upload(completed)
                .send()
                .await
                .expect("complete");
        })
    };
    // Inside the stalled completion, which holds the key's write lock.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let copy_start = std::time::Instant::now();
    let r = common::run_transfer(
        &admin,
        &server.endpoint(),
        "copy",
        json!({
            "source_bucket": bucket,
            "dest_bucket": bucket,
            "dest_prefix": "",
            "items": [{ "source_key": "src.bin", "relative": key }]
        }),
    )
    .await;
    let copy_took = copy_start.elapsed();
    assert_eq!(r["succeeded"], 1, "{r}");
    complete.await.unwrap();
    // The completion stalls 1500 ms holding the lock and the copy starts
    // 500 ms in, so a copy that waits takes most of the remaining second.
    // The two responses' arrival order is not a signal: both leave the
    // server right after the lock is released.
    assert!(
        copy_took >= std::time::Duration::from_millis(700),
        "the bulk copy stored inside the completion's write window ({copy_took:?})"
    );
    let got = s3
        .get_object()
        .bucket(&bucket)
        .key(key)
        .send()
        .await
        .unwrap();
    let bytes = got.body.collect().await.unwrap().into_bytes();
    assert_eq!(bytes.as_ref(), b"copied", "the later write wins");
}

/// The ZIP query as the admin GUI builds it (bulkZipDownloadUrl): the
/// bucket, the shared folder, and the keys below it as a JSON array.
fn zip_query(bucket: &str, keys: &[&str]) -> Vec<(&'static str, String)> {
    let mut prefix = keys
        .first()
        .map_or("", |k| &k[..k.rfind('/').map_or(0, |i| i + 1)]);
    for k in keys {
        while !prefix.is_empty() && !k.starts_with(prefix) {
            let up = prefix[..prefix.len() - 1].rfind('/').map_or(0, |i| i + 1);
            prefix = &prefix[..up];
        }
    }
    let rel: Vec<&str> = keys.iter().map(|k| &k[prefix.len()..]).collect();
    vec![
        ("bucket", bucket.to_string()),
        ("prefix", prefix.to_string()),
        ("keys", serde_json::to_string(&rel).unwrap()),
    ]
}

/// B044: a key with a comma survives the ZIP request the GUI sends.
#[tokio::test]
async fn zip_download_keeps_a_key_with_a_comma() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    let admin = admin_http_client(&server.endpoint()).await;
    let bucket = server.bucket();
    let ep = server.endpoint();
    for (key, body) in [("reports/Q1,%20final.pdf", "q1"), ("reports/a.txt", "a")] {
        let r = http
            .put(format!("{ep}/{bucket}/{key}"))
            .body(body.as_bytes().to_vec())
            .send()
            .await
            .unwrap();
        assert!(r.status().is_success(), "seed {key}: {}", r.status());
    }
    let resp = admin
        .get(format!("{ep}/_/api/admin/objects/zip"))
        .query(&zip_query(
            bucket,
            &["reports/Q1, final.pdf", "reports/a.txt"],
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let entries = unzip(&resp.bytes().await.unwrap());
    let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
    assert!(
        entries
            .iter()
            .any(|(n, c)| n.ends_with("Q1, final.pdf") && c == b"q1"),
        "the comma key is missing from the archive: {names:?}"
    );
}

/// B045: a move between two virtual bucket names that alias the same
/// storage is a move onto itself: it must not delete the only copy.
#[tokio::test]
async fn move_between_two_aliases_of_one_bucket_keeps_the_object() {
    let dir = crate::common::data_dir();
    let server = TestServer::builder()
        .bucket("releases")
        .bucket_policy("releases", "backend: local-disk\nalias: shared-store")
        .bucket_policy("downloads", "backend: local-disk\nalias: shared-store")
        .extra_yaml_storage_section(&format!(
            "backends:\n  - name: local-disk\n    type: filesystem\n    path: \"{}\"\ndefault_backend: local-disk\n",
            dir.path().display()
        ))
        .build()
        .await;
    let http = server.http();
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    http.put(format!("{ep}/releases")).send().await.unwrap();
    let r = http
        .put(format!("{ep}/releases/v1.zip"))
        .body(b"hello".to_vec())
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success(), "seed: {}", r.status());
    let same = http
        .get(format!("{ep}/downloads/v1.zip"))
        .send()
        .await
        .unwrap();
    assert_eq!(
        same.status().as_u16(),
        200,
        "fixture: the two names share storage"
    );
    let r = common::run_transfer(
        &admin,
        &ep,
        "move",
        json!({
            "source_bucket": "releases",
            "dest_bucket": "downloads",
            "dest_prefix": "",
            "items": [{ "source_key": "v1.zip", "relative": "v1.zip" }]
        }),
    )
    .await;
    // The answer says the object already was in place, so the browser
    // does not report it as "kept in the source".
    assert_eq!(
        (r["deleted"].as_u64(), r["in_place"].as_u64()),
        (Some(0), Some(1)),
        "{r}"
    );
    let got = http
        .get(format!("{ep}/downloads/v1.zip"))
        .send()
        .await
        .unwrap();
    assert_eq!(got.status().as_u16(), 200, "the move deleted the only copy");
}

/// Review D7: `/objects/list` for a scoped browser session paged the whole
/// prefix, however many keys the user could not see, with no budget; the
/// S3 LIST stops at `filtered_list_max_engine_pages`. A folder that holds
/// more hidden keys than one listing may read is refused (a partial folder
/// must never be acted on).
#[tokio::test]
async fn folder_listing_of_a_scoped_user_stops_at_the_list_budget() {
    let server = TestServer::builder()
        .auth("BUDGETLIFT", "BUDGETLIFTSECRET")
        .extra_yaml_section("advanced", "filtered_list_max_engine_pages: 1\n")
        .build()
        .await;
    let ep = server.endpoint();
    let bucket = server.bucket().to_string();
    let admin = admin_http_client(&ep).await;
    let s3 = server.s3_client().await;
    let keys: Vec<String> = (0..1001)
        .map(|i| format!("d/h/{i:05}.txt"))
        .chain(["d/z.txt".to_string()])
        .collect();
    for chunk in keys.chunks(64) {
        futures::future::join_all(chunk.iter().map(|k| {
            s3.put_object()
                .bucket(&bucket)
                .key(k)
                .body(aws_sdk_s3::primitives::ByteStream::from_static(b"x"))
                .send()
        }))
        .await
        .into_iter()
        .for_each(|r| {
            r.unwrap();
        });
    }
    let resp = admin
        .post(format!("{ep}/_/api/admin/users"))
        .json(&json!({
            "name": "erin",
            "permissions": [
                {"effect": "Allow", "actions": ["read", "list"], "resources": [format!("{bucket}/*")]},
                {"effect": "Deny", "actions": ["read", "list"], "resources": [format!("{bucket}/d/h/*")]}
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 201);
    let user: Value = resp.json().await.unwrap();
    let erin = reqwest::Client::builder()
        .cookie_store(true)
        .no_proxy()
        .build()
        .unwrap();
    let resp = erin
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
    let resp = erin
        .get(format!("{ep}/_/api/admin/objects/list"))
        .query(&[("bucket", bucket.as_str()), ("prefix", "d/")])
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    let body = resp.text().await.unwrap();
    assert_eq!(status, 400, "the walk was not bounded: {body}");
    assert!(body.contains("filtered_list_max_engine_pages"), "{body}");
}

/// Wait until the bucket has no running browser job; the bucket status.
async fn wait_for_deletes(admin: &reqwest::Client, endpoint: &str, bucket: &str) -> Value {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let status: Value = admin
            .get(format!("{endpoint}/_/api/admin/jobs/bucket/{bucket}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if status["bulk"].as_array().is_some_and(|d| d.is_empty()) {
            return status;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the delete job did not end: {status}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

/// A delete job deletes on the server: a folder of more keys than one page
/// (1,000) and an object selected directly, in two buckets at once. Nothing
/// outside the selection goes, and the job settles `completed` with the
/// count of deleted objects.
#[tokio::test]
async fn test_delete_jobs_delete_folders_on_the_server() {
    let server = TestServer::builder().build().await;
    let http = server.http();
    let admin = admin_http_client(&server.endpoint()).await;
    let ep = server.endpoint();
    let first = server.bucket().to_string();
    let second = format!("{first}-second");
    http.put(format!("{ep}/{second}")).send().await.unwrap();
    let mut keys: Vec<String> = (0..1_205).map(|i| format!("big/f{i:05}.txt")).collect();
    keys.extend(["single.txt".to_string(), "keep/x.txt".to_string()]);
    for bucket in [first.as_str(), second.as_str()] {
        let puts = keys.iter().map(|key| {
            http.put(format!("{ep}/{bucket}/{key}"))
                .body(b"x".to_vec())
                .send()
        });
        for r in futures::future::join_all(puts).await {
            assert!(r.unwrap().status().is_success());
        }
    }
    let mut jobs = Vec::new();
    for bucket in [first.as_str(), second.as_str()] {
        let resp = admin
            .post(format!("{ep}/_/api/admin/jobs"))
            .json(&serde_json::json!({ "kind": "delete", "params": json!({
                "bucket": bucket,
                "prefixes": ["big/"],
                "keys": ["single.txt"],
                "expected": 1_206
            }) }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 202);
        let started: Value = resp.json().await.unwrap();
        jobs.push(started["job_id"].as_i64().unwrap());
    }
    for bucket in [first.as_str(), second.as_str()] {
        let status = wait_for_deletes(&admin, &ep, bucket).await;
        assert_eq!(
            status["writes_blocked"], false,
            "a delete never gates writes"
        );
        let left: Value = admin
            .get(format!(
                "{ep}/_/api/admin/objects/list?bucket={bucket}&prefix=big/"
            ))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(left["keys"], json!([]), "{bucket}: big/ is gone");
        for (key, kept) in [("single.txt", false), ("keep/x.txt", true)] {
            let head = http
                .head(format!("{ep}/{bucket}/{key}"))
                .send()
                .await
                .unwrap();
            assert_eq!(head.status().is_success(), kept, "{bucket}/{key}");
        }
    }
    let all: Value = admin
        .get(format!("{ep}/_/api/admin/jobs"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    for id in jobs {
        let row = all["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|j| j["id"] == format!("maintenance:{id}"))
            .unwrap_or_else(|| panic!("job {id} not listed: {all}"));
        assert_eq!(row["kind"], "delete", "{row}");
        assert_eq!(row["status"], "completed", "{row}");
        assert_eq!(row["progress"]["processed"], 1_206, "{row}");
    }
}

/// F35: a delete job's cancel rule compares principals, not display names.
/// An IAM user NAMED `admin` is not the admin session: it cannot cancel
/// the admin's job, while a user still cancels its own.
#[tokio::test]
async fn test_delete_job_cancel_compares_principals_not_names() {
    let server = TestServer::builder()
        .auth("CANCELKEY", "CANCELSECRET")
        .build()
        .await;
    let ep = server.endpoint();
    let bucket = server.bucket().to_string();
    let admin = admin_http_client(&ep).await;
    let s3 = server.s3_client().await;
    for key in ["a/1.txt", "b/1.txt"] {
        s3.put_object()
            .bucket(&bucket)
            .key(key)
            .body(aws_sdk_s3::primitives::ByteStream::from_static(b"x"))
            .send()
            .await
            .unwrap();
    }
    let connect = |name: &'static str| {
        let admin = admin.clone();
        let ep = ep.clone();
        let bucket = bucket.clone();
        async move {
            let resp = admin
                .post(format!("{ep}/_/api/admin/users"))
                .json(&json!({
                    "name": name,
                    "permissions": [{
                        "actions": ["read", "write", "delete", "list"],
                        "resources": [format!("{bucket}/*")]
                    }]
                }))
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status().as_u16(), 201);
            let user: Value = resp.json().await.unwrap();
            let client = reqwest::Client::builder()
                .cookie_store(true)
                .no_proxy()
                .build()
                .unwrap();
            let resp = client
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
            client
        }
    };
    let start = |client: reqwest::Client, prefix: &'static str| {
        let ep = ep.clone();
        let bucket = bucket.clone();
        async move {
            let resp = client
                .post(format!("{ep}/_/api/admin/jobs"))
                .json(&serde_json::json!({ "kind": "delete", "params": json!({ "bucket": bucket, "prefixes": [prefix], "expected": 1 }) }))
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status().as_u16(), 202);
            let started: Value = resp.json().await.unwrap();
            started["job_id"].as_i64().unwrap()
        }
    };
    let cancel = |client: reqwest::Client, id: i64| {
        let ep = ep.clone();
        async move {
            client
                .post(format!("{ep}/_/api/admin/objects/jobs/{id}/cancel"))
                .send()
                .await
                .unwrap()
                .status()
                .as_u16()
        }
    };
    let namesake = connect("admin").await;
    let dana = connect("dana").await;
    let admins_job = start(admin.clone(), "a/").await;
    let danas_job = start(dana.clone(), "b/").await;
    // The jobs may be done already: 404 is the ownership refusal (another
    // principal's job is not shown), any other answer (200, 409 "not
    // active") means the check passed.
    assert_eq!(
        cancel(namesake.clone(), admins_job).await,
        404,
        "a user named `admin` is not the admin session"
    );
    assert_ne!(
        cancel(dana.clone(), danas_job).await,
        404,
        "a user cancels its own job"
    );
    assert_eq!(
        cancel(dana.clone(), admins_job).await,
        404,
        "a user cannot cancel another principal's job"
    );
    assert_ne!(
        cancel(admin.clone(), danas_job).await,
        404,
        "an admin cancels any job"
    );
    // The jobs page cancels by the job id: every admin, every job.
    let by_job = |client: reqwest::Client| {
        let url = format!("{ep}/_/api/admin/jobs/maintenance:{danas_job}/cancel");
        async move { client.post(url).send().await.unwrap().status().as_u16() }
    };
    assert!([200, 409].contains(&by_job(admin.clone()).await));
    assert_eq!(by_job(dana.clone()).await, 403, "a browser session may not");
}

/// A2 (#171): after a key rotation the owner of a delete job still cancels
/// it (the job names the user's id, not the old access key), and another
/// user does not. The job also keeps acting as the user.
#[tokio::test]
async fn test_delete_job_owner_cancels_after_a_key_rotation() {
    let server = TestServer::builder()
        .auth("ROTCANCELKEY", "ROTCANCELSECRET")
        .build()
        .await;
    let ep = server.endpoint();
    let bucket = server.bucket().to_string();
    let admin = admin_http_client(&ep).await;
    let s3 = server.s3_client().await;
    for i in 0..3 {
        s3.put_object()
            .bucket(&bucket)
            .key(format!("a/{i}.txt"))
            .body(aws_sdk_s3::primitives::ByteStream::from_static(b"x"))
            .send()
            .await
            .unwrap();
    }
    let create = |name: &'static str| {
        let admin = admin.clone();
        let ep = ep.clone();
        let bucket = bucket.clone();
        async move {
            let resp = admin
                .post(format!("{ep}/_/api/admin/users"))
                .json(&json!({
                    "name": name,
                    "permissions": [{
                        "actions": ["read", "write", "delete", "list"],
                        "resources": [format!("{bucket}/*")]
                    }]
                }))
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status().as_u16(), 201);
            resp.json::<Value>().await.unwrap()
        }
    };
    let connect = |keys: Value| {
        let ep = ep.clone();
        async move {
            let client = reqwest::Client::builder()
                .cookie_store(true)
                .no_proxy()
                .build()
                .unwrap();
            let resp = client
                .post(format!("{ep}/_/api/admin/session/browser-connect"))
                .json(&json!({
                    "access_key_id": keys["access_key_id"],
                    "secret_access_key": keys["secret_access_key"],
                    "endpoint": ep,
                    "bucket": "",
                    "region": "us-east-1",
                }))
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status().as_u16(), 200);
            client
        }
    };
    let dana = create("dana").await;
    let eve = create("eve").await;
    let dana_session = connect(dana.clone()).await;
    let eve_session = connect(eve).await;
    let resp = dana_session
        .post(format!("{ep}/_/api/admin/jobs"))
        .json(&serde_json::json!({ "kind": "delete", "params": json!({ "bucket": bucket, "prefixes": ["a/"], "expected": 3 }) }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 202);
    let job_id = resp.json::<Value>().await.unwrap()["job_id"]
        .as_i64()
        .unwrap();
    // The admin rotates dana's keys; dana connects again with the new pair.
    let rotated: Value = admin
        .post(format!(
            "{ep}/_/api/admin/users/{}/rotate-keys",
            dana["id"].as_i64().unwrap()
        ))
        .header("if-match", "*")
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_ne!(rotated["access_key_id"], dana["access_key_id"]);
    let dana_again = connect(rotated).await;
    let cancel = |client: reqwest::Client| {
        let ep = ep.clone();
        async move {
            client
                .post(format!("{ep}/_/api/admin/objects/jobs/{job_id}/cancel"))
                .send()
                .await
                .unwrap()
                .status()
                .as_u16()
        }
    };
    // The job may be done already: 404 is the ownership refusal, any
    // other answer (200, 409 "not active") means the check passed.
    assert_eq!(cancel(eve_session).await, 404, "another user");
    assert_ne!(
        cancel(dana_again).await,
        404,
        "the owner, with the rotated keys"
    );
}

/// A delete job refuses a key that is not a folder as a prefix, and an
/// empty selection.
#[tokio::test]
async fn test_delete_job_refuses_a_bad_selection() {
    let server = TestServer::builder().build().await;
    let admin = admin_http_client(&server.endpoint()).await;
    let ep = server.endpoint();
    let bucket = server.bucket();
    for body in [
        json!({ "bucket": bucket, "prefixes": ["not-a-folder"] }),
        json!({ "bucket": bucket }),
    ] {
        let resp = admin
            .post(format!("{ep}/_/api/admin/jobs"))
            .json(&serde_json::json!({ "kind": "delete", "params": body }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 400, "{body}");
    }
}

/// `no_overwrite` (F17): a destination key that holds an object is never
/// replaced, whatever the browser listed before. The item is `skipped`
/// (not a failure), a move keeps its source, and the other items go.
#[tokio::test]
async fn bulk_copy_and_move_with_no_overwrite_never_replace_a_destination() {
    let server = TestServer::filesystem().await;
    let http = server.http();
    let admin = admin_http_client(&server.endpoint()).await;
    let ep = server.endpoint();
    let bucket = server.bucket();
    let put = |key: &'static str, body: &'static [u8]| {
        let http = http.clone();
        let url = format!("{ep}/{bucket}/{key}");
        async move { http.put(url).body(body.to_vec()).send().await.unwrap() }
    };
    let get = |key: &'static str| {
        let http = http.clone();
        let url = format!("{ep}/{bucket}/{key}");
        async move { http.get(url).send().await.unwrap() }
    };
    put("src/a.txt", b"new-a").await;
    put("src/b.txt", b"new-b").await;
    put("out/a.txt", b"old-a").await;

    let request = |no_overwrite: bool| {
        json!({
            "source_bucket": bucket,
            "dest_bucket": bucket,
            "dest_prefix": "out/",
            "no_overwrite": no_overwrite,
            "items": [
                { "source_key": "src/a.txt", "relative": "a.txt" },
                { "source_key": "src/b.txt", "relative": "b.txt" }
            ]
        })
    };

    // Copy, conditional: a.txt exists, b.txt does not.
    let r = common::run_transfer(&admin, &ep, "copy", request(true)).await;
    assert_eq!(r["succeeded"], 1, "{r}");
    assert_eq!(r["failed"], 0, "{r}");
    assert_eq!(r["skipped"], 1, "{r}");
    assert_eq!(get("out/a.txt").await.bytes().await.unwrap(), "old-a");
    assert_eq!(get("out/b.txt").await.bytes().await.unwrap(), "new-b");

    // Move, conditional: both destinations exist now. Nothing is written,
    // no source is deleted.
    let r = common::run_transfer(&admin, &ep, "move", request(true)).await;
    assert_eq!(r["succeeded"], 0, "{r}");
    assert_eq!(r["failed"], 0, "{r}");
    assert_eq!(r["skipped"], 2, "{r}");
    assert_eq!(r["deleted"], 0, "{r}");
    assert_eq!(get("src/a.txt").await.status().as_u16(), 200);
    assert_eq!(get("src/b.txt").await.status().as_u16(), 200);

    // A move of an object onto its own place: in place, not skipped, source kept.
    let r = common::run_transfer(
        &admin,
        &ep,
        "move",
        json!({
            "source_bucket": bucket,
            "dest_bucket": bucket,
            "dest_prefix": "out/",
            "no_overwrite": true,
            "items": [{ "source_key": "out/a.txt", "relative": "a.txt" }]
        }),
    )
    .await;
    assert_eq!(r["in_place"], 1, "{r}");
    assert_eq!(r["skipped"], 0, "{r}");
    assert_eq!(r["deleted"], 0, "{r}");
    assert_eq!(get("out/a.txt").await.bytes().await.unwrap(), "old-a");

    // The unconditional copy still overwrites (the user chose it).
    let r = common::run_transfer(&admin, &ep, "copy", request(false)).await;
    assert_eq!(r["succeeded"], 2, "{r}");
    assert_eq!(r["skipped"], 0, "{r}");
    assert_eq!(get("out/a.txt").await.bytes().await.unwrap(), "new-a");
}

/// A user session for `name` with full rights under `<bucket>/<name>/*`
/// only, signed in through the file browser.
async fn browser_user(
    admin: &reqwest::Client,
    ep: &str,
    bucket: &str,
    name: &str,
) -> (reqwest::Client, Value) {
    let resp = admin
        .post(format!("{ep}/_/api/admin/users"))
        .json(&json!({
            "name": name,
            "permissions": [{
                "actions": ["read", "write", "delete", "list"],
                "resources": [format!("{bucket}/{name}/*")]
            }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 201);
    let user: Value = resp.json().await.unwrap();
    let client = reqwest::Client::builder()
        .cookie_store(true)
        .no_proxy()
        .build()
        .unwrap();
    let resp = client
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
    (client, user)
}

/// A move deletes a source only after its copy landed: when one copy of the
/// selection fails (here: the user may not read that source), no source is
/// deleted, not even the one whose copy succeeded.
#[tokio::test]
async fn bulk_move_keeps_every_source_when_one_copy_fails() {
    let server = TestServer::builder()
        .auth("MOVEPIN", "MOVEPINSECRET")
        .build()
        .await;
    let ep = server.endpoint();
    let bucket = server.bucket().to_string();
    let admin = admin_http_client(&ep).await;
    let http = server.http();
    for key in ["dana/a.txt", "shared/c.txt"] {
        let r = http
            .put(format!("{ep}/{bucket}/{key}"))
            .body(b"x".to_vec())
            .send()
            .await
            .unwrap();
        assert!(r.status().is_success());
    }
    let (dana, _) = browser_user(&admin, &ep, &bucket, "dana").await;
    let r = common::run_transfer(
        &dana,
        &ep,
        "move",
        json!({
            "source_bucket": bucket,
            "dest_bucket": bucket,
            "dest_prefix": "dana/moved/",
            "items": [
                { "source_key": "dana/a.txt", "relative": "a.txt" },
                { "source_key": "shared/c.txt", "relative": "c.txt" }
            ]
        }),
    )
    .await;
    assert_eq!(
        (
            r["succeeded"].as_u64(),
            r["failed"].as_u64(),
            r["deleted"].as_u64()
        ),
        (Some(1), Some(1), Some(0)),
        "{r}"
    );
    assert_eq!(r["failures"][0]["source_key"], "shared/c.txt", "{r}");
    for (key, there) in [
        ("dana/a.txt", true),
        ("shared/c.txt", true),
        ("dana/moved/a.txt", true),
        ("dana/moved/c.txt", false),
    ] {
        let head = http
            .head(format!("{ep}/{bucket}/{key}"))
            .send()
            .await
            .unwrap();
        assert_eq!(head.status().is_success(), there, "{key}");
    }
}

/// A move records an `ObjectCopied` event for each destination and an
/// `ObjectDeleted` event for each source, and an audit entry.
#[tokio::test]
async fn bulk_move_records_events_and_audit() {
    let server = TestServer::builder()
        .extra_yaml_section("advanced", common::OUTBOX_READER_YAML)
        .build()
        .await;
    let http = server.http();
    let admin = admin_http_client(&server.endpoint()).await;
    let ep = server.endpoint();
    let bucket = server.bucket();
    for key in ["in/a.txt", "in/b.txt"] {
        http.put(format!("{ep}/{bucket}/{key}"))
            .body("payload")
            .send()
            .await
            .unwrap();
    }
    let r = common::run_transfer(
        &admin,
        &ep,
        "move",
        json!({
            "source_bucket": bucket,
            "dest_bucket": bucket,
            "dest_prefix": "out/",
            "items": [
                { "source_key": "in/a.txt", "relative": "a.txt" },
                { "source_key": "in/b.txt", "relative": "b.txt" }
            ]
        }),
    )
    .await;
    assert_eq!(
        (r["succeeded"].as_u64(), r["deleted"].as_u64()),
        (Some(2), Some(2)),
        "{r}"
    );
    let has = |rows: &[Value], kind: &str, key: &str| {
        rows.iter().any(|e| e["kind"] == kind && e["key"] == key)
    };
    let outbox = common::wait_for_outbox(&admin, &ep, |rows| {
        ["a.txt", "b.txt"].iter().all(|k| {
            has(rows, "ObjectCopied", &format!("out/{k}"))
                && has(rows, "ObjectDeleted", &format!("in/{k}"))
        })
    })
    .await;
    assert!(outbox["rows"].is_array(), "{outbox}");
    let audit: Value = admin
        .get(format!("{ep}/_/api/admin/audit?limit=100"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(audit.to_string().contains("bulk_move"), "{audit}");
}

/// A job body with a field the proxy does not know is refused whole, before
/// any work: a misspelled `no_overwrit` never runs an overwriting copy, a
/// misspelled `delay_sec` never starts a delete without its Undo window.
#[tokio::test]
async fn a_job_body_with_an_unknown_field_is_refused() {
    let server = TestServer::filesystem().await;
    let http = server.http();
    let admin = admin_http_client(&server.endpoint()).await;
    let ep = server.endpoint();
    let bucket = server.bucket();
    for (key, body) in [("src/a.txt", "SRC"), ("out/a.txt", "DST ORIGINAL")] {
        let r = http
            .put(format!("{ep}/{bucket}/{key}"))
            .body(body)
            .send()
            .await
            .unwrap();
        assert!(r.status().is_success());
    }
    let copy = |extra: Value, item_extra: Value| {
        let mut item = json!({ "source_key": "src/a.txt", "relative": "a.txt" });
        item.as_object_mut()
            .unwrap()
            .extend(item_extra.as_object().unwrap().clone());
        let mut body = json!({
            "source_bucket": bucket, "dest_bucket": bucket, "dest_prefix": "out/",
            "items": [item]
        });
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        body
    };
    let refused = |resp: reqwest::Response, field: &'static str| async move {
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap();
        assert_eq!(status, 400, "{field}: {text}");
        assert!(text.contains(field), "{field}: {text}");
    };
    for (kind, params, field) in [
        (
            "copy",
            copy(json!({ "no_overwrit": true }), json!({})),
            "no_overwrit",
        ),
        (
            "move",
            copy(json!({}), json!({ "replac": true })),
            "items[0].replac",
        ),
        (
            "delete",
            json!({ "bucket": bucket, "keys": ["src/a.txt"], "delay_sec": 60 }),
            "delay_sec",
        ),
    ] {
        let resp = common::start_job(&admin, &ep, kind, params).await;
        refused(resp, field).await;
    }
    // A field beside `kind` and `params` too.
    let resp = admin
        .post(format!("{ep}/_/api/admin/jobs"))
        .json(&json!({ "kind": "delete", "params": { "bucket": bucket, "keys": ["src/a.txt"] }, "vai": "api" }))
        .send()
        .await
        .unwrap();
    refused(resp, "vai").await;
    let get = |key: &'static str| {
        let url = format!("{ep}/{bucket}/{key}");
        let http = http.clone();
        async move { http.get(url).send().await.unwrap() }
    };
    assert_eq!(
        get("out/a.txt").await.bytes().await.unwrap(),
        "DST ORIGINAL"
    );
    assert_eq!(get("src/a.txt").await.status().as_u16(), 200);
}

/// A delete job that the user's permissions and an admission block partly
/// refuse: the audit log alone shows it. A `maintenance_delete_refused` row
/// carries the refused count and the block names; the completion row
/// carries the job's counts.
#[tokio::test]
async fn a_partly_refused_delete_job_audits_the_refused_count() {
    let server = TestServer::builder()
        .auth("REFAUDIT", "REFAUDITSECRET")
        .build()
        .await;
    let ep = server.endpoint();
    let bucket = server.bucket().to_string();
    let admin = admin_http_client(&ep).await;
    let http = server.http();
    for key in ["dana/a.txt", "dana/secret/s.txt", "shared/c.txt"] {
        let r = http
            .put(format!("{ep}/{bucket}/{key}"))
            .body(b"x".to_vec())
            .send()
            .await
            .unwrap();
        assert!(r.status().is_success());
    }
    // The block comes after the seed: it refuses the S3 write of the key too.
    let resp = admin
        .put(format!("{ep}/_/api/admin/config/section/admission"))
        .json(&json!({ "blocks": [{
            "name": "no-secret",
            "match": { "path_glob": "dana/secret/**" },
            "action": "deny"
        }] }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status().as_u16(),
        200,
        "{}",
        resp.text().await.unwrap()
    );
    let (dana, _) = browser_user(&admin, &ep, &bucket, "dana").await;
    let id = common::start_job_ok(
        &dana,
        &ep,
        "delete",
        json!({ "bucket": bucket, "keys": ["dana/a.txt", "dana/secret/s.txt", "shared/c.txt"] }),
    )
    .await;
    let done = common::wait_for_bulk_job(&dana, &ep, id).await;
    assert_eq!(done["job"]["objects_failed"], 2, "{done}");
    let audit: Value = admin
        .get(format!("{ep}/_/api/admin/audit?limit=500"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let rows = audit["entries"].as_array().expect("entries");
    let target = format!("job:{id}");
    let row = |action: &str| {
        rows.iter()
            .find(|e| e["action"] == action && e["target"] == target.as_str())
            .unwrap_or_else(|| panic!("no {action} row for {target}: {audit}"))
            .clone()
    };
    let refused = row("maintenance_delete_refused");
    assert_eq!(refused["extra"]["refused"], "2", "{refused}");
    assert_eq!(refused["extra"]["rules"], "`no-secret`×1", "{refused}");
    let completed = row("maintenance_delete_completed");
    assert_eq!(completed["extra"]["failed"], "2", "{completed}");
    assert_eq!(completed["extra"]["processed"], "1", "{completed}");
}
