// SPDX-License-Identifier: BUSL-1.1

//! Per-bucket encryption at rest (issue #116, P1): a bucket's `encryption`
//! override, end to end. Each scenario checks two things: every object
//! stays readable, and each stored blob carries the at-rest form (the key
//! id, or plaintext) that its bucket's config asks for.
//!
//! Filesystem backends, plus the MinIO variants (`*_minio`) of the shared
//! raw-backend scenarios.

use crate::common;

use aws_sdk_s3::primitives::ByteStream;
use common::{admin_http_client, generate_binary, mutate_binary, TestServer};
use serde_json::json;
use std::path::PathBuf;

const AUTH: (&str, &str) = ("BUCKETENC", "BUCKETENCSECRET");
const KA: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const KB: &str = "2222222222222222222222222222222222222222222222222222222222222222";

/// Where the raw backend `local-disk` keeps its buckets.
enum Store {
    /// A filesystem backend at this path.
    Fs(PathBuf),
    /// The test MinIO.
    Minio,
}

struct Env {
    server: TestServer,
    admin: reqwest::Client,
    store: Store,
    /// Path of the second filesystem backend `aws-dr` (named configs).
    dr: Option<PathBuf>,
}

/// The shape of the test config.
enum Shape {
    /// One filesystem backend (`storage.filesystem`): the pin is implicit.
    Single,
    /// Named backends: `local-disk` (filesystem) and `aws-dr` (filesystem).
    NamedFs,
    /// Named backends: `local-disk` (MinIO) and `aws-dr` (filesystem).
    NamedMinio,
}

/// Spawn a proxy. `backend_enc` is the YAML flow map of `local-disk`'s
/// encryption (`None`: no encryption). `buckets` is the YAML of
/// `storage.buckets` entries, 4-space indented, one per line; with named
/// backends each entry must name `backend: local-disk` (or `aws-dr`).
/// `first` is the bucket the harness creates.
async fn spawn(
    shape: Shape,
    backend_enc: Option<&str>,
    buckets: &str,
    extra_storage: &str,
    first: &str,
) -> Env {
    let data = tempfile::TempDir::new().unwrap();
    let local = data.path().join("local");
    let dr = data.path().join("dr");
    let enc = |indent: &str| {
        backend_enc
            .map(|e| format!("{indent}encryption: {e}\n"))
            .unwrap_or_default()
    };
    let storage = match shape {
        Shape::Single => format!(
            "  backends:\n    - name: default\n      type: filesystem\n      path: {}\n{}",
            local.display(),
            enc("      ")
        ),
        Shape::NamedFs | Shape::NamedMinio => {
            let local_def = match shape {
                Shape::NamedMinio => format!(
                    "    - name: local-disk\n      type: s3\n      endpoint: \"{}\"\n      \
                     region: us-east-1\n      force_path_style: true\n      \
                     access_key_id: {}\n      secret_access_key: {}\n",
                    common::minio_endpoint_url(),
                    common::MINIO_ACCESS_KEY,
                    common::MINIO_SECRET_KEY
                ),
                _ => format!(
                    "    - name: local-disk\n      type: filesystem\n      path: {}\n",
                    local.display()
                ),
            };
            format!(
                "  backends:\n{local_def}{}    - name: aws-dr\n      type: filesystem\n      \
                 path: {}\n  default_backend: local-disk\n",
                enc("      "),
                dr.display()
            )
        }
    };
    let doc = format!(
        "access:\n  access_key_id: {}\n  secret_access_key: {}\n\
         storage:\n{storage}  buckets:\n{buckets}{extra_storage}\
         advanced:\n  listen_addr: {}\n  bootstrap_password_hash: \"{}\"\n",
        AUTH.0,
        AUTH.1,
        common::LISTEN_ADDR_PLACEHOLDER,
        common::TEST_BOOTSTRAP_PASSWORD_HASH
    );
    let store = match shape {
        Shape::NamedMinio => Store::Minio,
        _ => Store::Fs(local),
    };
    let dr = (!matches!(shape, Shape::Single)).then_some(dr);
    let server = TestServer::from_config_document(&doc, data, AUTH, first, Vec::new()).await;
    let admin = admin_http_client(&server.endpoint()).await;
    Env {
        server,
        admin,
        store,
        dr,
    }
}

impl Env {
    /// A bucket that encrypts is refused (503) until the boot probe has a verdict: retry.
    async fn create(&self, bucket: &str) {
        let client = self.server.s3_client().await;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let mut refused = false;
        loop {
            match client.create_bucket().bucket(bucket).send().await {
                Ok(_) => break,
                Err(e)
                    if e.as_service_error()
                        .is_some_and(|se| se.meta().code() == Some("SlowDown")) =>
                {
                    refused = true;
                    assert!(
                        std::time::Instant::now() < deadline,
                        "create {bucket}: {e:?}"
                    );
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                }
                Err(_) => break,
            }
        }
        if refused {
            common::expect_server_errors("create waits for the verdict of the boot probe (503)");
        }
    }

    async fn put(&self, bucket: &str, key: &str, body: &[u8]) {
        self.server
            .s3_client()
            .await
            .put_object()
            .bucket(bucket)
            .key(key)
            .body(ByteStream::from(body.to_vec()))
            .send()
            .await
            .unwrap_or_else(|e| panic!("PUT {bucket}/{key}: {e:?}"));
    }

    async fn get(&self, bucket: &str, key: &str) -> Vec<u8> {
        self.server
            .s3_client()
            .await
            .get_object()
            .bucket(bucket)
            .key(key)
            .send()
            .await
            .unwrap_or_else(|e| panic!("GET {bucket}/{key}: {e:?}"))
            .body
            .collect()
            .await
            .unwrap()
            .to_vec()
    }

    async fn copy(&self, from: (&str, &str), to: (&str, &str)) {
        self.server
            .s3_client()
            .await
            .copy_object()
            .copy_source(format!("{}/{}", from.0, from.1))
            .bucket(to.0)
            .key(to.1)
            .send()
            .await
            .unwrap_or_else(|e| panic!("COPY {from:?} -> {to:?}: {e:?}"));
    }

    /// PUT a merge-patch of the storage section; the parsed response.
    async fn storage_patch(&self, body: serde_json::Value) -> (u16, serde_json::Value) {
        self.storage_patch_with(body, &[]).await
    }

    /// [`Self::storage_patch`] with extra request headers (confirmations).
    async fn storage_patch_with(
        &self,
        body: serde_json::Value,
        headers: &[(&str, &str)],
    ) -> (u16, serde_json::Value) {
        let mut req = self.admin.put(format!(
            "{}/_/api/admin/config/section/storage",
            self.server.endpoint()
        ));
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let resp = req.json(&body).send().await.expect("section PUT");
        let code = resp.status().as_u16();
        (code, resp.json().await.unwrap_or_default())
    }

    async fn storage_patch_ok(&self, body: serde_json::Value) -> serde_json::Value {
        self.storage_patch_ok_with(body, &[]).await
    }

    /// [`Self::storage_patch_ok`] with extra request headers (confirmations).
    async fn storage_patch_ok_with(
        &self,
        body: serde_json::Value,
        headers: &[(&str, &str)],
    ) -> serde_json::Value {
        let (code, v) = self.storage_patch_with(body.clone(), headers).await;
        assert!(code == 200 && v["ok"] == true, "PUT {body}: {code} {v}");
        v
    }

    /// The at-rest form of the stored blob `stored` (a key, `<key>.delta`,
    /// or `<prefix>/reference.bin`) in `bucket` on `local-disk`:
    /// `None` = plaintext, `Some(hex)` = encrypted under the test key `hex`
    /// (the blob names it only by fingerprint, issue #120).
    async fn at_rest(&self, bucket: &str, stored: &str) -> Option<String> {
        match &self.store {
            Store::Fs(root) => fs_at_rest(&fs_blob(root, bucket, stored)),
            Store::Minio => {
                let head = common::minio_client()
                    .await
                    .head_object()
                    .bucket(bucket)
                    .key(stored)
                    .send()
                    .await
                    .unwrap_or_else(|e| panic!("MinIO HEAD {bucket}/{stored}: {e:?}"));
                let meta = head.metadata().cloned().unwrap_or_default();
                // The S3 backend stores user metadata as `user-<key>`.
                meta.get("user-dg-encrypted")?;
                let fp = common::sealed_fp_label(meta.get("user-dg-sealed").map(String::as_str))
                    .expect("an encrypted blob carries its seal");
                Some(id_of_fp(&fp))
            }
        }
    }

    async fn reencrypt(&self, bucket: &str) {
        let endpoint = self.server.endpoint();
        let resp = self
            .admin
            .post(format!("{endpoint}/_/api/admin/jobs"))
            .json(&serde_json::json!({ "kind": "reencrypt", "params": json!({ "buckets": [bucket] }) }))
            .send()
            .await
            .unwrap();
        assert!(resp.status().is_success(), "reencrypt: {}", resp.status());
        wait_job_done(&self.admin, &endpoint, bucket).await;
    }
}

/// Where the filesystem backend at `root` keeps the blob `stored`.
fn fs_blob(root: &std::path::Path, bucket: &str, stored: &str) -> PathBuf {
    root.join(bucket).join("deltaspaces").join(stored)
}

/// The at-rest form of a filesystem blob, from its `user.dg.metadata` xattr.
fn fs_at_rest(path: &std::path::Path) -> Option<String> {
    let raw = xattr::get(path, "user.dg.metadata")
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .unwrap_or_else(|| panic!("{}: no metadata", path.display()));
    let v: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    let um = &v["user_metadata"];
    um.get("dg-encrypted")?;
    let fp = common::sealed_fp_label(um["dg-sealed"].as_str())
        .expect("an encrypted blob carries its seal");
    Some(id_of_fp(&fp))
}

/// Every test key, by hex.
const TEST_KEYS: [&str; 4] = [KA, KB, KC, KD];

/// The at-rest form names a key only by its fingerprint (format v2, issue
/// #120): map it back to the key's hex, so a scenario can compare it with
/// the key it configured. An unknown fingerprint stays `fp-<hex>`.
fn id_of_fp(fp: &str) -> String {
    TEST_KEYS
        .iter()
        .find(|k| common::key_fp_label(k) == fp)
        .map_or_else(|| fp.to_string(), |k| k.to_string())
}

async fn wait_job_done(admin: &reqwest::Client, endpoint: &str, bucket: &str) {
    for _ in 0..600 {
        let v: serde_json::Value = admin
            .get(format!("{endpoint}/_/api/admin/jobs/bucket/{bucket}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if v["active"].is_null() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("the job on '{bucket}' did not finish within 60s");
}

fn override_json(key: &str, kid: &str) -> serde_json::Value {
    json!({ "mode": "aes256-gcm-proxy", "key": key, "key_id": kid })
}

// ── Scenario: an override added to a bucket with history ────────────────

/// The bucket's objects AND its `reference.bin` were written under the
/// backend key. After the override, they still read; a delta PUT into the
/// existing deltaspace works (it reads the old reference, writes its delta
/// under the bucket key); the apply response names the re-encrypt job,
/// and the job moves every blob to the bucket key.
async fn override_added_on_history(env: Env, bucket: &str, backend_patch: serde_json::Value) {
    let v1 = generate_binary(120_000, 7);
    let v2 = mutate_binary(&v1, 0.05);
    let v3 = mutate_binary(&v2, 0.05);
    env.put(bucket, "photo.jpg", b"old passthrough body").await;
    env.put(bucket, "app.zip", &v1).await;
    env.put(bucket, "app2.zip", &v2).await;
    assert_eq!(env.at_rest(bucket, "photo.jpg").await.as_deref(), Some(KA));
    assert_eq!(
        env.at_rest(bucket, "reference.bin").await.as_deref(),
        Some(KA)
    );
    assert_eq!(
        env.at_rest(bucket, "app2.zip.delta").await.as_deref(),
        Some(KA)
    );

    let mut patch = backend_patch;
    patch["buckets"][bucket]["encryption"] = override_json(KB, "releases-b");
    let resp = env.storage_patch_ok(patch).await;
    let warnings = resp["warnings"].to_string();
    assert!(
        warnings.contains("re-encrypt") && warnings.contains("releases-b"),
        "the apply names the re-encrypt job: {resp}"
    );

    // History reads under the backend key.
    assert_eq!(env.get(bucket, "photo.jpg").await, b"old passthrough body");
    assert_eq!(env.get(bucket, "app2.zip").await, v2);
    // A delta into the existing deltaspace.
    env.put(bucket, "app3.zip", &v3).await;
    assert_eq!(env.get(bucket, "app3.zip").await, v3);
    assert_eq!(
        env.at_rest(bucket, "app3.zip.delta").await.as_deref(),
        Some(KB),
        "the new delta is written under the bucket key"
    );
    assert_eq!(
        env.at_rest(bucket, "reference.bin").await.as_deref(),
        Some(KA),
        "the reference keeps its form until the re-encrypt job"
    );

    env.reencrypt(bucket).await;
    for stored in ["photo.jpg", "app2.zip.delta", "reference.bin"] {
        assert_eq!(
            env.at_rest(bucket, stored).await.as_deref(),
            Some(KB),
            "{stored} after the re-encrypt job"
        );
    }
    assert_eq!(env.get(bucket, "app.zip").await, v1);
    assert_eq!(env.get(bucket, "app2.zip").await, v2);
    assert_eq!(env.get(bucket, "app3.zip").await, v3);
}

const BACKEND_A: &str = "{ mode: aes256-gcm-proxy, key: \"1111111111111111111111111111111111111111111111111111111111111111\", key_id: local-a }";

#[tokio::test]
async fn an_override_on_a_bucket_with_history_single_backend() {
    let env = spawn(
        Shape::Single,
        Some(BACKEND_A),
        "    releases: {}\n",
        "",
        "releases",
    )
    .await;
    override_added_on_history(env, "releases", json!({ "buckets": { "releases": {} } })).await;
}

#[tokio::test]
async fn an_override_on_a_bucket_with_history_named_backends() {
    let env = spawn(
        Shape::NamedFs,
        Some(BACKEND_A),
        "    releases: { backend: local-disk }\n",
        "",
        "releases",
    )
    .await;
    override_added_on_history(
        env,
        "releases",
        json!({ "buckets": { "releases": { "backend": "local-disk" } } }),
    )
    .await;
}

#[tokio::test]
async fn an_override_on_a_bucket_with_history_minio() {
    skip_unless_minio!();
    let bucket = common::unique_bucket("be-hist");
    let env = spawn(
        Shape::NamedMinio,
        Some(BACKEND_A),
        &format!("    {bucket}: {{ backend: local-disk }}\n"),
        "",
        &bucket,
    )
    .await;
    let mut patch = json!({ "buckets": {} });
    patch["buckets"][&bucket] = json!({ "backend": "local-disk" });
    override_added_on_history(env, &bucket, patch).await;
}

// ── Scenario: a restored bucket under another name (previous_locations) ──

impl Env {
    /// Run a re-encrypt job on `bucket` and return its run row.
    async fn reencrypt_run(&self, bucket: &str) -> serde_json::Value {
        let endpoint = self.server.endpoint();
        let resp = self
            .admin
            .post(format!("{endpoint}/_/api/admin/jobs"))
            .json(&json!({ "kind": "reencrypt", "params": { "buckets": [bucket] } }))
            .send()
            .await
            .unwrap();
        assert!(resp.status().is_success(), "reencrypt: {}", resp.status());
        let started: serde_json::Value = resp.json().await.unwrap();
        let id = format!(
            "maintenance:{}",
            started["started"][0]["job_id"]
                .as_i64()
                .unwrap_or_else(|| panic!("{started}"))
        );
        wait_job_done(&self.admin, &endpoint, bucket).await;
        let runs: serde_json::Value = self
            .admin
            .get(format!("{endpoint}/_/api/admin/jobs/{id}/runs"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        runs["runs"][0].clone()
    }

    /// Wait until the newest run of job `id` is settled.
    async fn wait_run_settled(&self, id: &str) {
        let endpoint = self.server.endpoint();
        for _ in 0..600 {
            let runs: serde_json::Value = self
                .admin
                .get(format!("{endpoint}/_/api/admin/jobs/{id}/runs"))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            let status = runs["runs"][0]["status"].as_str().unwrap_or("");
            if matches!(status, "completed" | "failed") {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        panic!("run of {id} did not settle within 60s");
    }

    /// Does GET of `bucket/key` answer an error?
    async fn get_fails(&self, bucket: &str, key: &str) -> bool {
        self.server
            .s3_client()
            .await
            .get_object()
            .bucket(bucket)
            .key(key)
            .send()
            .await
            .is_err()
    }

    /// Wait until the proxy has written the listing facts of `n` stored objects of `bucket`
    /// (MinIO only). A facts PUT that races a raw DeleteBucket lists the bucket again.
    async fn wait_facts_written(&self, bucket: &str, n: usize) {
        if !matches!(self.store, Store::Minio) {
            return;
        }
        let raw = common::minio_client().await;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while facts_keys(&raw, bucket, "").await.len() < n {
            assert!(
                std::time::Instant::now() < deadline,
                "the facts of {bucket} were not written"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    /// Move the files of bucket `old` to bucket `new` on the raw backend
    /// (what a restore under another name does).
    async fn move_bucket_files(&self, old: &str, new: &str) {
        match &self.store {
            Store::Fs(root) => std::fs::rename(root.join(old), root.join(new)).unwrap(),
            Store::Minio => {
                let s3 = common::minio_client().await;
                s3.create_bucket().bucket(new).send().await.unwrap();
                // The proxy writes facts in the background: move until a listing is empty.
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
                loop {
                    let listed = s3.list_objects_v2().bucket(old).send().await.unwrap();
                    if listed.contents().is_empty()
                        && s3.delete_bucket().bucket(old).send().await.is_ok()
                    {
                        break;
                    }
                    assert!(
                        std::time::Instant::now() < deadline,
                        "bucket {old} did not empty"
                    );
                    for o in listed.contents() {
                        let key = o.key().unwrap();
                        s3.copy_object()
                            .copy_source(format!("{old}/{key}"))
                            .bucket(new)
                            .key(key)
                            .send()
                            .await
                            .unwrap_or_else(|e| panic!("raw copy {key}: {e:?}"));
                        s3.delete_object()
                            .bucket(old)
                            .key(key)
                            .send()
                            .await
                            .unwrap();
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            }
        }
    }
}

/// The files of `old` are restored as bucket `new` (the config names `new`
/// only). The seals bind the old bucket name, so every read is refused;
/// `previous_locations` opens them; the re-encrypt job seals them for
/// `new`; the entry is removed and everything still reads.
async fn restore_under_another_name(env: Env, old: &str, new: &str) {
    let v1 = generate_binary(120_000, 11);
    let v2 = mutate_binary(&v1, 0.05);
    common::expect_server_errors("an entry-less restore answers 500 on every read");
    env.put(old, "photo.jpg", b"old passthrough body").await;
    env.put(old, "app.zip", &v1).await;
    env.put(old, "app2.zip", &v2).await;
    env.wait_facts_written(old, 3).await;
    // A roster listed now stays fresh for 5 s and still names `old`: the gate must ask again.
    env.server
        .s3_client()
        .await
        .list_buckets()
        .send()
        .await
        .unwrap();
    env.move_bucket_files(old, new).await;
    let mut patch = json!({ "buckets": {} });
    patch["buckets"][old] = serde_json::Value::Null;
    patch["buckets"][new] = json!({
        "backend": "local-disk",
        "encryption": override_json(KB, "releases-b"),
    });
    // The old bucket leaves the config: its removal is a confirmed downgrade.
    let (code, v) = env
        .storage_patch_with(
            patch,
            &[
                ("X-DGP-Confirm-Encryption-Downgrade", old),
                ("X-DGP-Confirm-Storage-Change", &format!("bucket:{new}")),
            ],
        )
        .await;
    assert!(code == 200 && v["ok"] == true, "restore apply: {code} {v}");
    // The apply starts the conversion job (job 1) on its own; it ends before the entry exists.
    env.wait_run_settled("maintenance:1").await;
    for key in ["photo.jpg", "app.zip", "app2.zip"] {
        assert!(
            env.get_fails(new, key).await,
            "{key} is refused without the entry"
        );
    }

    let mut patch = json!({ "buckets": {} });
    patch["buckets"][new] = json!({
        "encryption": { "previous_locations": [old] },
    });
    env.storage_patch_ok(patch).await;
    let s3 = env.server.s3_client().await;
    assert_eq!(env.get(new, "photo.jpg").await, b"old passthrough body");
    assert_eq!(env.get(new, "app.zip").await, v1);
    assert_eq!(env.get(new, "app2.zip").await, v2);
    let head = s3
        .head_object()
        .bucket(new)
        .key("app2.zip")
        .send()
        .await
        .unwrap();
    assert_eq!(head.content_length(), Some(v2.len() as i64));
    let ranged = s3
        .get_object()
        .bucket(new)
        .key("app2.zip")
        .range("bytes=10-19")
        .send()
        .await
        .unwrap();
    assert_eq!(ranged.body.collect().await.unwrap().to_vec(), v2[10..20]);
    let listed = s3.list_objects_v2().bucket(new).send().await.unwrap();
    let sizes: std::collections::BTreeMap<_, _> = listed
        .contents()
        .iter()
        .map(|o| (o.key().unwrap().to_string(), o.size().unwrap()))
        .collect();
    assert_eq!(sizes.len(), 3, "{sizes:?}");

    let run = env.reencrypt_run(new).await;
    assert_eq!(run["errors"], 0, "{run}");
    assert!(
        run["objects_relocated"].as_i64().unwrap() >= 3,
        "photo.jpg, the delta and the reference are relocated: {run}"
    );
    let mut patch = json!({ "buckets": {} });
    patch["buckets"][new] = json!({ "encryption": { "previous_locations": null } });
    env.storage_patch_ok(patch).await;
    assert_eq!(env.get(new, "photo.jpg").await, b"old passthrough body");
    assert_eq!(env.get(new, "app.zip").await, v1);
    assert_eq!(env.get(new, "app2.zip").await, v2);
    let listed = s3.list_objects_v2().bucket(new).send().await.unwrap();
    let sizes: std::collections::BTreeMap<_, _> = listed
        .contents()
        .iter()
        .map(|o| (o.key().unwrap().to_string(), o.size().unwrap()))
        .collect();
    assert_eq!(sizes["photo.jpg"], 20);
    assert_eq!(sizes["app2.zip"], v2.len() as i64);
    // A second job has nothing left to relocate.
    let again = env.reencrypt_run(new).await;
    assert_eq!(again["objects_relocated"], 0, "{again}");
}

/// The key gate asks the storage now. A bucket that the cached roster does
/// not list, but that was restored a moment ago, is present: dropping it
/// with its primary key is refused.
#[tokio::test]
async fn the_key_gate_sees_a_bucket_restored_after_the_last_listing() {
    let env = spawn(
        Shape::NamedFs,
        None,
        &format!(
            "    releases: {{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: releases-b }} }}\n"
        ),
        "",
        "releases",
    )
    .await;
    env.put("releases", "photo.jpg", b"body").await;
    let Store::Fs(root) = &env.store else {
        unreachable!("NamedFs")
    };
    let aside = root.with_extension("aside");
    std::fs::create_dir_all(&aside).unwrap();
    std::fs::rename(root.join("releases"), aside.join("releases")).unwrap();
    let listed = env
        .server
        .s3_client()
        .await
        .list_buckets()
        .send()
        .await
        .unwrap();
    assert!(!listed
        .buckets()
        .iter()
        .any(|b| b.name() == Some("releases")));
    std::fs::rename(aside.join("releases"), root.join("releases")).unwrap();
    let mut patch = json!({ "buckets": {} });
    patch["buckets"]["releases"] = serde_json::Value::Null;
    let (code, v) = env
        .storage_patch_with(patch, &[("X-DGP-Confirm-Encryption-Downgrade", "releases")])
        .await;
    assert!(
        code == 422 && v["error"].as_str().unwrap_or("").contains("releases-b"),
        "{code} {v}"
    );
}

/// A backend that does not answer leaves the key gate no listing: every bucket
/// counts as present, so dropping a bucket with its key needs the confirmation.
#[tokio::test]
async fn the_key_gate_counts_buckets_present_while_a_backend_does_not_answer() {
    let env = spawn(
        Shape::NamedFs,
        None,
        &format!(
            "    releases: {{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: releases-b }} }}\n"
        ),
        "",
        "releases",
    )
    .await;
    env.put("releases", "photo.jpg", b"body").await;
    let Store::Fs(root) = &env.store else {
        unreachable!("NamedFs")
    };
    let aside = root.with_extension("gone");
    std::fs::rename(root, &aside).unwrap();
    let mut patch = json!({ "buckets": {} });
    patch["buckets"]["releases"] = serde_json::Value::Null;
    let (code, v) = env
        .storage_patch_with(patch, &[("X-DGP-Confirm-Encryption-Downgrade", "releases")])
        .await;
    std::fs::rename(&aside, root).unwrap();
    assert!(
        code == 422 && v["error"].as_str().unwrap_or("").contains("releases-b"),
        "{code} {v}"
    );
}

#[tokio::test]
async fn a_restored_bucket_reads_through_previous_locations() {
    let env = spawn(
        Shape::NamedFs,
        None,
        &format!(
            "    releases: {{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: releases-b }} }}\n"
        ),
        "",
        "releases",
    )
    .await;
    restore_under_another_name(env, "releases", "restored").await;
}

#[tokio::test]
async fn a_restored_bucket_reads_through_previous_locations_minio() {
    skip_unless_minio!();
    let old = common::unique_bucket("be-old");
    let new = common::unique_bucket("be-new");
    let env = spawn(
        Shape::NamedMinio,
        None,
        &format!(
            "    {old}: {{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: releases-b }} }}\n"
        ),
        "",
        &old,
    )
    .await;
    restore_under_another_name(env, &old, &new).await;
}

/// A raw object in a bucket that the proxy never made: the old bucket of a restore.
async fn raw_old_bucket(name: &str) {
    let raw = common::minio_client().await;
    raw.create_bucket().bucket(name).send().await.unwrap();
    raw.put_object()
        .bucket(name)
        .key("x")
        .body(ByteStream::from_static(b"history"))
        .send()
        .await
        .unwrap();
}

async fn drop_raw_bucket(name: &str) {
    let raw = common::minio_client().await;
    let _ = raw.delete_object().bucket(name).key("x").send().await;
    let _ = raw.delete_bucket().bucket(name).send().await;
}

impl Env {
    /// Every write to the listed name `old` is refused with the reserved-name text, while a read works.
    async fn assert_old_is_read_only(&self, old: &str, from: (&str, &str)) {
        // The bucket roster is cached for a few seconds: wait until the old bucket reads.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            let got = self
                .server
                .s3_client()
                .await
                .get_object()
                .bucket(old)
                .key("x")
                .send()
                .await;
            if let Ok(o) = got {
                assert_eq!(o.body.collect().await.unwrap().to_vec(), b"history");
                break;
            }
            assert!(std::time::Instant::now() < deadline, "GET {old}/x: {got:?}");
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
        // Final answer: 409 InvalidBucketState, never a 503 that a client retries.
        let (code, body) = self.raw_put(old, "y", b"new").await;
        assert!(
            code == 409
                && body.contains("InvalidBucketState")
                && body.contains("previous_locations"),
            "{code} {body}"
        );
        let client = self.server.s3_client().await;
        let final_refusal = |e: &dyn std::fmt::Debug, code: Option<&str>| {
            assert_eq!(code, Some("InvalidBucketState"), "{e:?}");
        };
        let err = client
            .copy_object()
            .copy_source(format!("{}/{}", from.0, from.1))
            .bucket(old)
            .key("z")
            .send()
            .await
            .expect_err("a copy into the old name is refused");
        final_refusal(&err, err.as_service_error().and_then(|e| e.meta().code()));
        // A multipart upload is refused at its start: no client sends parts first.
        let err = client
            .create_multipart_upload()
            .bucket(old)
            .key("m")
            .send()
            .await
            .expect_err("a multipart upload into the old name is refused at once");
        final_refusal(&err, err.as_service_error().and_then(|e| e.meta().code()));
        // A part, a part copy and a Complete of an upload that began elsewhere are refused too.
        let err = client
            .upload_part()
            .bucket(old)
            .key("m")
            .upload_id("stray")
            .part_number(1)
            .body(ByteStream::from_static(b"part"))
            .send()
            .await
            .expect_err("a part into the old name is refused");
        final_refusal(&err, err.as_service_error().and_then(|e| e.meta().code()));
        let err = client
            .upload_part_copy()
            .bucket(old)
            .key("m")
            .upload_id("stray")
            .part_number(1)
            .copy_source(format!("{}/{}", from.0, from.1))
            .send()
            .await
            .expect_err("a part copy into the old name is refused");
        final_refusal(&err, err.as_service_error().and_then(|e| e.meta().code()));
        let err = client
            .complete_multipart_upload()
            .bucket(old)
            .key("m")
            .upload_id("stray")
            .multipart_upload(
                aws_sdk_s3::types::CompletedMultipartUpload::builder()
                    .parts(
                        aws_sdk_s3::types::CompletedPart::builder()
                            .part_number(1)
                            .e_tag("\"x\"")
                            .build(),
                    )
                    .build(),
            )
            .send()
            .await
            .expect_err("completing an upload into the old name is refused");
        final_refusal(&err, err.as_service_error().and_then(|e| e.meta().code()));
        let missing = client.head_object().bucket(old).key("m").send().await;
        assert!(missing.is_err());
        // The object is unchanged, and nothing new exists.
        assert_eq!(self.get(old, "x").await, b"history");
        let missing = client.head_object().bucket(old).key("y").send().await;
        assert!(missing.is_err());
    }
}

/// An old name that a bucket lists cannot become a bucket (S3, admin API). While
/// the old bucket exists, it stays readable, takes no write, and no apply is refused.
#[tokio::test]
async fn a_listed_old_name_is_never_a_live_bucket_minio() {
    skip_unless_minio!();
    let (old, new) = (
        common::unique_bucket("be-old"),
        common::unique_bucket("be-new"),
    );
    let env = spawn(
        Shape::NamedMinio,
        None,
        &format!(
            "    {new}: {{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: releases-b, previous_locations: [{old}] }} }}\n"
        ),
        "",
        &new,
    )
    .await;
    let raw = common::minio_client().await;
    let exists = |name: String| {
        let raw = raw.clone();
        async move { raw.head_bucket().bucket(name).send().await.is_ok() }
    };

    // S3 CreateBucket.
    let err = env
        .server
        .s3_client()
        .await
        .create_bucket()
        .bucket(&old)
        .send()
        .await
        .expect_err("a listed name is not created");
    assert_eq!(
        err.as_service_error().and_then(|e| e.meta().code()),
        Some("BucketAlreadyExists"),
        "{err:?}"
    );
    assert!(!exists(old.clone()).await);

    // Admin bucket creation.
    let resp = env
        .admin
        .post(format!("{}/_/api/admin/buckets", env.server.endpoint()))
        .json(&json!({ "name": old, "backend_name": "local-disk" }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status().as_u16(),
        409,
        "{}",
        resp.text().await.unwrap()
    );
    assert!(!exists(old.clone()).await);

    // The old bucket exists on the backend, made behind the proxy.
    raw_old_bucket(&old).await;
    env.put(&new, "a", b"current").await;
    env.assert_old_is_read_only(&old, (&new, "a")).await;

    // Applies pass while it exists: the one that lists it, and an unrelated one.
    let list =
        json!({ "buckets": { new.as_str(): { "encryption": { "previous_locations": [&old] } } } });
    let applied = env.storage_patch_ok(list).await;
    env.storage_patch_ok(json!({ "buckets": {} })).await;
    // The listing apply only warns; the roster is cached, so the warning may need a retry.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let mut warned = applied.to_string();
    while !warned.contains("exists on backend") {
        assert!(std::time::Instant::now() < deadline, "no warning: {warned}");
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        warned = env
            .storage_patch_ok(json!({ "buckets": { new.as_str(): { "encryption": { "previous_locations": [&old] } } } }))
            .await
            .to_string();
    }
    assert!(warned.contains("refuses every write"), "{warned}");
    assert!(
        !warned.to_lowercase().contains("delete the bucket"),
        "{warned}"
    );
    drop_raw_bucket(&old).await;
}

/// The warning of an apply that lists an old name also covers a backend that the
/// same apply adds: the new engine lists the buckets, not the running one.
#[tokio::test]
async fn an_apply_warns_about_an_old_name_on_a_backend_it_adds() {
    let env = spawn(
        Shape::NamedFs,
        None,
        &format!(
            "    releases: {{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: releases-b }} }}\n"
        ),
        "",
        "releases",
    )
    .await;
    let (Store::Fs(local), Some(dr)) = (&env.store, &env.dr) else {
        panic!("filesystem shape")
    };
    let added = dr.parent().unwrap().join("added");
    std::fs::create_dir_all(added.join("old-aaa")).unwrap();
    let backends = json!([
        { "name": "local-disk", "type": "filesystem", "path": local },
        { "name": "aws-dr", "type": "filesystem", "path": dr },
        { "name": "added-disk", "type": "filesystem", "path": added,
          "encryption": { "mode": "aes256-gcm-proxy", "key": KA, "key_id": "added-a" } },
    ]);
    // 'added-disk' sorts before the kept 'aws-dr': the request confirms its row.
    let applied = env
        .storage_patch_ok_with(
            json!({
                "backends": backends,
                "buckets": { "releases": { "encryption": { "previous_locations": ["old-aaa"] } } },
            }),
            &[("X-DGP-Confirm-Storage-Change", "backend:added-disk")],
        )
        .await
        .to_string();
    assert!(
        applied.contains("exists on backend 'added-disk'"),
        "{applied}"
    );
}

/// The refusal follows the config, not an apply: a config file that lists an
/// existing bucket is enforced from the first start.
#[tokio::test]
async fn a_listed_old_name_is_read_only_after_a_boot_minio() {
    skip_unless_minio!();
    let (old, new) = (
        common::unique_bucket("be-old"),
        common::unique_bucket("be-new"),
    );
    raw_old_bucket(&old).await;
    let env = spawn(
        Shape::NamedMinio,
        None,
        &format!(
            "    {new}: {{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: releases-b, previous_locations: [{old}] }} }}\n"
        ),
        "",
        &new,
    )
    .await;
    env.put(&new, "a", b"current").await;
    env.assert_old_is_read_only(&old, (&new, "a")).await;
    drop_raw_bucket(&old).await;
}

// ── Scenario: rotation A → B ────────────────────────────────────────────

/// A new key on the override: the admin API keeps the old one as the
/// legacy key (its objects stay readable); new writes use the new key.
#[tokio::test]
async fn a_bucket_key_rotation_keeps_old_objects_readable() {
    let env = spawn(
        Shape::NamedFs,
        None,
        &format!(
            "    releases: {{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KA}\", key_id: releases-a }} }}\n"
        ),
        "",
        "releases",
    )
    .await;
    env.put("releases", "old.txt", b"under key A").await;
    assert_eq!(
        env.at_rest("releases", "old.txt").await.as_deref(),
        Some(KA)
    );

    env.storage_patch_ok(
        json!({ "buckets": { "releases": { "encryption": override_json(KB, "releases-b") } } }),
    )
    .await;
    assert_eq!(env.get("releases", "old.txt").await, b"under key A");
    env.put("releases", "new.txt", b"under key B").await;
    assert_eq!(
        env.at_rest("releases", "new.txt").await.as_deref(),
        Some(KB)
    );
    assert_eq!(env.get("releases", "new.txt").await, b"under key B");

    // The same id with another key is refused (objects would decrypt
    // with the wrong key).
    let (code, v) = env
        .storage_patch(
            json!({ "buckets": { "releases": { "encryption": override_json(KA, "releases-b") } } }),
        )
        .await;
    assert!(code >= 400 && v["ok"] != true, "{code} {v}");
}

// ── Scenario: the override removed ──────────────────────────────────────

/// Removing an active key in one step is refused. `mode: none` keeps the
/// key as legacy: the ciphertext stays readable and new writes are
/// plaintext. After the re-encrypt job the block can go.
#[tokio::test]
async fn removing_a_bucket_override_takes_two_steps() {
    let env = spawn(
        Shape::NamedFs,
        None,
        &format!(
            "    releases: {{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KA}\", key_id: releases-a }} }}\n"
        ),
        "",
        "releases",
    )
    .await;
    env.put("releases", "old.txt", b"under key A").await;

    let (code, v) = env
        .storage_patch(json!({ "buckets": { "releases": { "encryption": null } } }))
        .await;
    assert!(
        code >= 400 && v.to_string().contains("releases-a"),
        "removing the active key in one step is refused: {code} {v}"
    );
    assert_eq!(env.get("releases", "old.txt").await, b"under key A");

    // `mode: none` is a downgrade: it needs its confirmation (issue #116 P3).
    let (code, v) = env
        .storage_patch_with(
            json!({ "buckets": { "releases": { "encryption": { "mode": "none" } } } }),
            &[("X-DGP-Confirm-Encryption-Downgrade", "releases")],
        )
        .await;
    assert!(code == 200 && v["ok"] == true, "{code} {v}");
    assert_eq!(env.get("releases", "old.txt").await, b"under key A");
    env.put("releases", "new.txt", b"plaintext now").await;
    assert_eq!(env.at_rest("releases", "new.txt").await, None);

    env.reencrypt("releases").await;
    assert_eq!(env.at_rest("releases", "old.txt").await, None);
    // Removing the legacy key needs its id confirmed (review A); the scan
    // covers every bucket on the backend and says it is safe.
    let remove = json!({ "buckets": { "releases": { "encryption": null } } });
    let (code, v) = env.storage_patch(remove.clone()).await;
    assert!(
        code >= 400
            && v.to_string()
                .contains("X-DGP-Confirm-Key-Removal: releases-a"),
        "{code} {v}"
    );
    let endpoint = env.server.endpoint();
    let scan: serde_json::Value = env
        .admin
        .get(format!(
            "{endpoint}/_/api/admin/backends/local-disk/legacy-key-usage?bucket=releases&fresh=true"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(scan["legacy_key_id"], "releases-a", "{scan}");
    assert_eq!(scan["safe_to_clear"], true, "{scan}");
    let resp = env
        .admin
        .put(format!("{endpoint}/_/api/admin/config/section/storage"))
        .header("X-DGP-Confirm-Key-Removal", "releases-a")
        .json(&remove)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200, "{:?}", resp.text().await);
    assert_eq!(env.get("releases", "old.txt").await, b"under key A");
}

/// Review A: the legacy-key usage scan of a bucket's key id counts EVERY
/// bucket stored on the backend. `downloads` keeps objects under the id
/// `shared-a` that `releases` retires: the scan for `releases` must not
/// say safe_to_clear.
#[tokio::test]
async fn a_bucket_legacy_scan_counts_its_neighbours() {
    let a = format!("{{ mode: aes256-gcm-proxy, key: \"{KA}\", key_id: shared-a }}");
    let env = spawn(
        Shape::NamedFs,
        None,
        &format!(
            "    releases: {{ backend: local-disk, encryption: {{ mode: none, legacy_key: \"{KA}\", legacy_key_id: shared-a }} }}\n    \
             downloads: {{ backend: local-disk, encryption: {a} }}\n"
        ),
        "",
        "releases",
    )
    .await;
    env.create("downloads").await;
    env.put("downloads", "x.txt", b"under shared-a").await;
    let endpoint = env.server.endpoint();
    let scan: serde_json::Value = env
        .admin
        .get(format!(
            "{endpoint}/_/api/admin/backends/local-disk/legacy-key-usage?bucket=releases&fresh=true"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(scan["legacy_key_id"], "shared-a", "{scan}");
    assert_eq!(scan["objects_under_legacy_key"], 1, "{scan}");
    assert_eq!(scan["safe_to_clear"], false, "{scan}");
}

// ── Scenario: buckets in different modes on one raw backend ─────────────

const RULES: &str = "  replication:\n    enabled: true\n    tick_interval: 1h\n    rules:\n      \
     - name: a1-to-plain\n        source: { bucket: BKT-A1, prefix: \"\" }\n        \
     destination: { bucket: BKT-P, prefix: \"\" }\n        interval: 1h\n        batch_size: 100\n  lifecycle:\n    enabled: true\n    tick_interval: 1h\n    rules:\n      \
     - name: b-to-a1\n        enabled: true\n        bucket: BKT-B\n        prefix: old\n        action:\n          \
     type: transition\n          destination: { bucket: BKT-A1, prefix: cold }\n          \
     delete_source_after_success: false\n        expire_after: 1ms\n        batch_size: 100\n        \
     include_globs: [\"old/**\"]\n        exclude_globs: []\n";

/// Four buckets on `local-disk` (no backend key): `p` plaintext, `a1` and
/// `a2` under key A (one id), `b` under key B. CopyObject, replication and
/// a lifecycle transition between them write the DESTINATION's form, and
/// every copy reads back.
async fn mixed_modes_on_one_backend(shape: Shape, names: [&str; 4], opaque: bool) {
    let [p, a1, a2, b] = names;
    let tail = if opaque { ", opaque_etag: true" } else { "" };
    let a = format!("{{ mode: aes256-gcm-proxy, key: \"{KA}\", key_id: shared-a{tail} }}");
    let bb = format!("{{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: only-b{tail} }}");
    let buckets = format!(
        "    {p}: {{ backend: local-disk }}\n    {a1}: {{ backend: local-disk, encryption: {a} }}\n    \
         {a2}: {{ backend: local-disk, encryption: {a} }}\n    {b}: {{ backend: local-disk, encryption: {bb} }}\n"
    );
    let rules = RULES
        .replace("BKT-A1", a1)
        .replace("BKT-P", p)
        .replace("BKT-B", b);
    let env = spawn(shape, None, &buckets, &rules, p).await;
    for bucket in [a1, a2, b] {
        env.create(bucket).await;
    }
    env.put(p, "x.txt", b"plain source").await;
    env.put(a1, "x.txt", b"a1 source").await;
    env.put(b, "old/y.txt", b"b source").await;
    assert_eq!(env.at_rest(p, "x.txt").await, None);
    assert_eq!(env.at_rest(a1, "x.txt").await.as_deref(), Some(KA));
    assert_eq!(env.at_rest(b, "old/y.txt").await.as_deref(), Some(KB));

    // (none → A), (A → B), (A → A), (B → none).
    env.copy((p, "x.txt"), (a1, "from-p.txt")).await;
    env.copy((a1, "x.txt"), (b, "from-a1.txt")).await;
    env.copy((a1, "x.txt"), (a2, "from-a1.txt")).await;
    env.copy((b, "old/y.txt"), (p, "from-b.txt")).await;
    for (bucket, key, form, body) in [
        (a1, "from-p.txt", Some(KA), &b"plain source"[..]),
        (b, "from-a1.txt", Some(KB), b"a1 source"),
        (a2, "from-a1.txt", Some(KA), b"a1 source"),
        (p, "from-b.txt", None, b"b source"),
    ] {
        assert_eq!(
            env.at_rest(bucket, key).await.as_deref(),
            form,
            "{bucket}/{key}"
        );
        assert_eq!(env.get(bucket, key).await, body, "{bucket}/{key}");
    }

    // Replication a1 (A) → p (plaintext).
    let endpoint = env.server.endpoint();
    let resp = env
        .admin
        .post(format!(
            "{endpoint}/_/api/admin/jobs/replication:a1-to-plain/run-now"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 202);
    let run = common::wait_for_run(&env.admin, &endpoint, "a1-to-plain").await;
    assert_eq!(run["status"], "completed", "{run}");
    assert_eq!(env.at_rest(p, "x.txt").await, None);
    assert_eq!(env.at_rest(p, "from-p.txt").await, None);
    assert_eq!(env.get(p, "from-p.txt").await, b"plain source");
    verify_in_sync(&env, &endpoint, "a1-to-plain").await;

    // Lifecycle transition b (B) → a1 (A). The boot tick can hold the
    // rule's lease for a moment (409): wait for that run, then run now.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let run = loop {
        let resp = env
            .admin
            .post(format!(
                "{endpoint}/_/api/admin/jobs/lifecycle:b-to-a1/run-now"
            ))
            .send()
            .await
            .unwrap();
        let code = resp.status().as_u16();
        let body: serde_json::Value = resp.json().await.unwrap_or_default();
        if code == 202 {
            let id = body["run_id"].as_i64().expect("run-now returns run_id");
            break common::wait_for_job_run(&env.admin, &endpoint, "lifecycle:b-to-a1", id).await;
        }
        assert_eq!(code, 409, "{body}");
        assert!(
            std::time::Instant::now() < deadline,
            "run-now kept 409: {body}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    };
    assert_eq!(run["status"], "completed", "{run}");
    assert_eq!(env.at_rest(a1, "cold/y.txt").await.as_deref(), Some(KA));
    assert_eq!(env.get(a1, "cold/y.txt").await, b"b source");
    if opaque {
        // One value on HEAD, GET and LIST, and not the MD5 of the plaintext.
        let client = env.server.s3_client().await;
        for (bucket, key, body) in [
            (a1, "x.txt", &b"a1 source"[..]),
            (a1, "cold/y.txt", b"b source"),
        ] {
            let head = client
                .head_object()
                .bucket(bucket)
                .key(key)
                .send()
                .await
                .unwrap();
            let listed = client
                .list_objects_v2()
                .bucket(bucket)
                .send()
                .await
                .unwrap();
            let entry = listed
                .contents()
                .iter()
                .find(|o| o.key() == Some(key))
                .unwrap_or_else(|| panic!("{bucket}/{key} is not listed"));
            assert_eq!(head.e_tag(), entry.e_tag(), "{bucket}/{key}: HEAD vs LIST");
            let md5 = {
                use md5::Digest;
                hex::encode(md5::Md5::digest(body))
            };
            assert_ne!(
                head.e_tag().map(|e| e.trim_matches('"')),
                Some(md5.as_str())
            );
        }
    }
}

/// A Verify of the replication rule `rule` settles `completed` and finds every source object on the destination.
async fn verify_in_sync(env: &Env, endpoint: &str, rule: &str) {
    let resp = env
        .admin
        .post(format!("{endpoint}/_/api/admin/jobs"))
        .json(&json!({ "kind": "verify", "params": { "rule": rule } }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 202, "verify start");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let view: serde_json::Value = env
            .admin
            .get(format!(
                "{endpoint}/_/api/admin/jobs/replication:{rule}/verify"
            ))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        match view["status"].as_str() {
            Some("completed") => {
                // The destination holds one more object (a copy made earlier),
                // so the verdict is not `in_sync`: every source object matches.
                let out = &view["outcome"];
                assert_eq!(out["matched"], out["source_objects"], "{view}");
                for field in ["checksum_mismatch", "missing_on_dest", "unresolved"] {
                    assert_eq!(out[field], 0, "{field}: {view}");
                }
                return;
            }
            Some("failed") => panic!("verify failed: {view}"),
            _ => {}
        }
        assert!(
            std::time::Instant::now() < deadline,
            "verify did not settle: {view}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
}

#[tokio::test]
async fn buckets_in_different_modes_on_one_backend() {
    mixed_modes_on_one_backend(
        Shape::NamedFs,
        ["releases", "db-archive", "downloads", "backups"],
        false,
    )
    .await;
}

#[tokio::test]
async fn buckets_in_different_modes_on_one_backend_minio() {
    skip_unless_minio!();
    let names = ["be-p", "be-a1", "be-a2", "be-b"].map(common::unique_bucket);
    mixed_modes_on_one_backend(
        Shape::NamedMinio,
        [&names[0], &names[1], &names[2], &names[3]],
        false,
    )
    .await;
}

/// Issue #130: copy, replication, Verify and a lifecycle transition work
/// between buckets that show the stored ETag and a plaintext bucket.
#[tokio::test]
async fn opaque_etag_buckets_replicate_verify_and_transition_minio() {
    skip_unless_minio!();
    let names = ["oe-p", "oe-a1", "oe-a2", "oe-b"].map(common::unique_bucket);
    mixed_modes_on_one_backend(
        Shape::NamedMinio,
        [&names[0], &names[1], &names[2], &names[3]],
        true,
    )
    .await;
}

// ── Scenario: listing facts on a backend with a keyed bucket ────────────

/// The keys under `.dg/facts/{prefix}` of `bucket`, read from MinIO.
async fn facts_keys(raw: &aws_sdk_s3::Client, bucket: &str, prefix: &str) -> Vec<String> {
    raw.list_objects_v2()
        .bucket(bucket)
        .prefix(format!(".dg/facts/{prefix}"))
        .send()
        .await
        .unwrap()
        .contents()
        .iter()
        .filter_map(|o| o.key().map(str::to_string))
        .collect()
}

/// `n + 1` objects `rel/v000.zip` .. under `bucket` (the first is the
/// base, the rest delta against it), and the size of each.
async fn put_versions(
    env: &Env,
    bucket: &str,
    n: usize,
) -> std::collections::BTreeMap<String, i64> {
    let base = generate_binary(100_000, 55);
    let mut sizes = std::collections::BTreeMap::new();
    for i in 0..=n {
        let body = if i == 0 {
            base.clone()
        } else {
            mutate_binary(&base[..100_000 - i * 7], 0.01)
        };
        let key = format!("rel/v{i:03}.zip");
        env.put(bucket, &key, &body).await;
        sizes.insert(key, body.len() as i64);
    }
    sizes
}

async fn listed(env: &Env, bucket: &str) -> std::collections::BTreeMap<String, i64> {
    let out = env
        .server
        .s3_client()
        .await
        .list_objects_v2()
        .bucket(bucket)
        .prefix("rel/")
        .send()
        .await
        .unwrap();
    out.contents()
        .iter()
        .map(|o| (o.key().unwrap().to_string(), o.size().unwrap()))
        .collect()
}

/// One MinIO backend, a plain bucket and a proxy-encrypted bucket (the
/// production shape: the wrapper holds a key, yet the plain bucket's
/// objects are plaintext by the read rule):
///
/// * An old delta of the plain bucket (its facts gone) lists its original
///   size on the FIRST LIST of a node that never saw it, and has its facts
///   afterwards.
/// * A sealed object of the encrypted bucket lists its plaintext size from
///   its `!!2` token, as before, and writes no `!!1` facts.
/// * A `!!1` facts object planted next to a sealed object is ignored.
#[tokio::test]
async fn a_plain_bucket_next_to_an_encrypted_one_lists_original_sizes_minio() {
    skip_unless_minio!();
    const N: usize = 10;
    let (plain, enc) = (common::unique_bucket("kf-p"), common::unique_bucket("kf-e"));
    let buckets = format!(
        "    {plain}: {{ backend: local-disk }}\n    {enc}: {{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KA}\", key_id: kf-a }} }}\n"
    );
    let node = || spawn(Shape::NamedMinio, None, &buckets, "", &plain);
    let writer = node().await;
    writer.create(&enc).await;
    let plain_sizes = put_versions(&writer, &plain, N).await;
    let enc_sizes = put_versions(&writer, &enc, 3).await;

    // The facts are written in the background: one per stored object, the first
    // version included (it is a delta too).
    let raw = common::minio_client().await;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while facts_keys(&raw, &plain, "rel/").await.len() < plain_sizes.len()
        || facts_keys(&raw, &enc, "rel/").await.len() < enc_sizes.len()
    {
        assert!(std::time::Instant::now() < deadline, "facts written");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    // The encrypted bucket holds `!!2` tokens only.
    let enc_markers = facts_keys(&raw, &enc, "rel/").await;
    assert!(
        enc_markers.iter().all(|k| !k.contains("!!1")),
        "sealed objects write no !!1 facts: {enc_markers:?}"
    );
    // An old release's plain deltas: no facts.
    for k in facts_keys(&raw, &plain, "rel/").await {
        raw.delete_object()
            .bucket(&plain)
            .key(k)
            .send()
            .await
            .unwrap();
    }
    assert!(facts_keys(&raw, &plain, "rel/").await.is_empty());
    // A forged `!!1` entry for a sealed delta (exact stored ETag and size).
    let stored = "rel/v001.zip.delta";
    let head = raw
        .head_object()
        .bucket(&enc)
        .key(stored)
        .send()
        .await
        .unwrap_or_else(|e| panic!("sealed delta {stored}: {e:?}"));
    let forged = deltaglider_proxy::storage::listing_facts::asked_facts_key(
        stored,
        head.e_tag().unwrap(),
        head.content_length().unwrap() as u64,
        &deltaglider_proxy::storage::list_size_cache::LogicalFacts {
            size: 12_345,
            etag: "0".repeat(32),
        },
    )
    .expect("a facts key");
    raw.put_object()
        .bucket(&enc)
        .key(forged)
        .body(ByteStream::from_static(b""))
        .send()
        .await
        .unwrap();
    drop(writer);

    // A node that never saw these objects.
    let reader = node().await;
    assert_eq!(listed(&reader, &plain).await, plain_sizes, "plain bucket");
    assert_eq!(
        listed(&reader, &enc).await,
        enc_sizes,
        "the forged !!1 entry is ignored in the encrypted bucket"
    );
    // The plain bucket's first LIST wrote the facts.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while facts_keys(&raw, &plain, "rel/").await.len() < plain_sizes.len() {
        assert!(
            std::time::Instant::now() < deadline,
            "facts written by the first LIST"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// A metadata backfill of the plain bucket on a backend with a keyed bucket
/// writes the missing listing facts of its deltas: no client LIST has run.
#[tokio::test]
async fn a_backfill_writes_the_facts_of_a_plain_bucket_next_to_an_encrypted_one_minio() {
    skip_unless_minio!();
    const N: usize = 8;
    let (plain, enc) = (common::unique_bucket("kb-p"), common::unique_bucket("kb-e"));
    let buckets = format!(
        "    {plain}: {{ backend: local-disk }}\n    {enc}: {{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KA}\", key_id: kb-a }} }}\n"
    );
    let node = || spawn(Shape::NamedMinio, None, &buckets, "", &plain);
    let writer = node().await;
    writer.create(&enc).await;
    // N + 1 objects: the first version is a delta too.
    let stored = put_versions(&writer, &plain, N).await.len();
    let raw = common::minio_client().await;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while facts_keys(&raw, &plain, "rel/").await.len() < stored {
        assert!(std::time::Instant::now() < deadline, "facts written");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    for k in facts_keys(&raw, &plain, "rel/").await {
        raw.delete_object()
            .bucket(&plain)
            .key(k)
            .send()
            .await
            .unwrap();
    }
    drop(writer);

    let runner = node().await;
    let endpoint = runner.server.endpoint();
    let resp = runner
        .admin
        .post(format!("{endpoint}/_/api/admin/jobs"))
        .json(&serde_json::json!({ "kind": "backfill-metadata", "params": json!({ "buckets": [&plain] }) }))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success(), "backfill: {}", resp.status());
    wait_job_done(&runner.admin, &endpoint, &plain).await;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while facts_keys(&raw, &plain, "rel/").await.len() < stored {
        assert!(
            std::time::Instant::now() < deadline,
            "the job wrote {} of {stored} facts",
            facts_keys(&raw, &plain, "rel/").await.len()
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

// ── Scenario: migrate keeps the bucket's mode ───────────────────────────

/// A migrate moves the override with its bucket: the copies on the target
/// backend are written under the bucket key, and the flip keeps it.
#[tokio::test]
async fn migrate_keeps_a_buckets_own_encryption() {
    let env = spawn(
        Shape::NamedFs,
        Some(BACKEND_A),
        &format!(
            "    releases: {{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: releases-b }} }}\n"
        ),
        "",
        "releases",
    )
    .await;
    env.put("releases", "x.txt", b"moves with its key").await;
    let endpoint = env.server.endpoint();
    let resp = env
        .admin
        .post(format!("{endpoint}/_/api/admin/jobs"))
        .json(&json!({ "kind": "migrate", "params": { "bucket": "releases", "target_backend": "aws-dr", "delete_source": false } }))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success(), "migrate: {}", resp.status());
    wait_job_done(&env.admin, &endpoint, "releases").await;

    let dr = env.dr.as_ref().unwrap();
    assert_eq!(
        fs_at_rest(&fs_blob(dr, "releases", "x.txt")).as_deref(),
        Some(KB),
        "the copy on the target is under the bucket key, not aws-dr's mode"
    );
    assert_eq!(env.get("releases", "x.txt").await, b"moves with its key");
    let cfg: serde_json::Value = env
        .admin
        .get(format!("{endpoint}/_/api/admin/config/section/storage"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let policy = &cfg["buckets"]["releases"];
    assert_eq!(policy["backend"], "aws-dr", "{cfg}");
    assert_eq!(policy["encryption"]["key_id"], "releases-b", "{cfg}");
    env.put("releases", "after.txt", b"after the flip").await;
    assert_eq!(
        fs_at_rest(&fs_blob(dr, "releases", "after.txt")).as_deref(),
        Some(KB)
    );
}

// ── Scenario: secrets ───────────────────────────────────────────────────

/// The bucket key never appears in GET /config, the section GET or the
/// export, and a GUI round trip (GET the section, PUT it back) keeps it.
#[tokio::test]
async fn a_bucket_key_never_leaves_and_survives_a_round_trip() {
    let env = spawn(
        Shape::NamedFs,
        None,
        &format!(
            "    releases: {{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: releases-b }} }}\n"
        ),
        "",
        "releases",
    )
    .await;
    env.put("releases", "x.txt", b"secret body").await;
    let endpoint = env.server.endpoint();
    let mut section = serde_json::Value::Null;
    for path in ["config", "config/section/storage", "config/export"] {
        let text = env
            .admin
            .get(format!("{endpoint}/_/api/admin/{path}"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(!text.contains(KB), "{path} leaks the bucket key: {text}");
        assert!(text.contains("releases-b"), "{path} shows the key id");
        if path == "config/section/storage" {
            section = serde_json::from_str(&text).unwrap();
        }
    }
    // The GUI sends back what it read (the key is absent).
    env.storage_patch_ok(section).await;
    assert_eq!(env.get("releases", "x.txt").await, b"secret body");
    env.put("releases", "y.txt", b"still encrypted").await;
    assert_eq!(env.at_rest("releases", "y.txt").await.as_deref(), Some(KB));
    let file = std::fs::read_to_string(env.server.config_path()).unwrap();
    assert!(file.contains(KB), "the persisted file keeps the key");
}

/// Config rules refused through the apply: an alias that disagrees with
/// the bucket it aliases, and a key id that another key already uses.
#[tokio::test]
async fn an_apply_refuses_alias_disagreement_and_key_id_collision() {
    let env = spawn(
        Shape::NamedFs,
        Some(BACKEND_A),
        &format!(
            "    releases: {{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: releases-b }} }}\n"
        ),
        "",
        "releases",
    )
    .await;
    let (code, v) = env
        .storage_patch(
            json!({ "buckets": { "downloads": { "backend": "local-disk", "alias": "releases" } } }),
        )
        .await;
    assert!(
        code >= 400 && v.to_string().contains("do not agree on its encryption"),
        "{code} {v}"
    );
    let (code, v) = env
        .storage_patch(json!({ "buckets": { "downloads": { "backend": "local-disk",
            "encryption": override_json(KB, "local-a") } } }))
        .await;
    assert!(
        code >= 400 && v.to_string().contains("key id 'local-a'"),
        "{code} {v}"
    );
}

// ── Scenario: native SSE per bucket (issue #116 P3) ─────────────────────

/// The SSE mode and the proxy form of a blob on the test MinIO.
async fn minio_sse(bucket: &str, stored: &str) -> (Option<String>, Option<String>, bool) {
    let head = common::minio_client()
        .await
        .head_object()
        .bucket(bucket)
        .key(stored)
        .send()
        .await
        .unwrap_or_else(|e| panic!("MinIO HEAD {bucket}/{stored}: {e:?}"));
    let meta = head.metadata().cloned().unwrap_or_default();
    (
        head.server_side_encryption()
            .map(|s| s.as_str().to_string()),
        head.ssekms_key_id().map(str::to_string),
        meta.contains_key("user-dg-encrypted"),
    )
}

/// One S3 backend (own mode SSE-S3) holds four buckets: `kms` (SSE-KMS),
/// `aes` (proxy AES), `plain` (`mode: none`) and `inherit` (no override).
/// Every request that stores bytes takes the SSE headers of ITS bucket:
/// PUT, the delta's reference and delta, a server-side copy between modes
/// and a multipart upload. Nothing is encrypted twice and nothing is
/// skipped. Needs the KMS-capable MinIO (key `dgp-test-key`).
#[tokio::test]
async fn native_sse_per_bucket_minio() {
    skip_unless_minio!();
    let names = ["sse-kms", "sse-aes", "sse-plain", "sse-inh"].map(common::unique_bucket);
    let [kms, aes, plain, inherit] = [&names[0], &names[1], &names[2], &names[3]];
    let buckets = format!(
        "    {kms}: {{ backend: local-disk, encryption: {{ mode: sse-kms, kms_key_id: \"arn:aws:kms:dgp-test-key\" }} }}\n    \
         {aes}: {{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: sse-aes-b }} }}\n    \
         {plain}: {{ backend: local-disk, encryption: {{ mode: none }} }}\n    \
         {inherit}: {{ backend: local-disk }}\n"
    );
    let env = spawn(
        Shape::NamedMinio,
        Some("{ mode: sse-s3 }"),
        &buckets,
        "",
        kms,
    )
    .await;
    for b in [aes, plain, inherit] {
        env.create(b).await;
    }
    let kms_form = (Some("aws:kms".to_string()), true, false);
    let form = |(sse, kid, proxy): (Option<String>, Option<String>, bool)| {
        (sse, kid.is_some_and(|k| k.ends_with("dgp-test-key")), proxy)
    };
    for b in [kms, aes, plain, inherit] {
        env.put(b, "x.txt", format!("body of {b}").as_bytes()).await;
        assert_eq!(env.get(b, "x.txt").await, format!("body of {b}").as_bytes());
    }
    assert_eq!(form(minio_sse(kms, "x.txt").await), kms_form);
    assert_eq!(
        form(minio_sse(aes, "x.txt").await),
        (None, false, true),
        "proxy AES and no SSE: never encrypted twice"
    );
    assert_eq!(form(minio_sse(plain, "x.txt").await), (None, false, false));
    assert_eq!(
        form(minio_sse(inherit, "x.txt").await),
        (Some("AES256".to_string()), false, false),
        "a bucket without an override takes the backend's SSE-S3"
    );

    // A delta: the reference and the delta take the bucket's SSE.
    let v1 = generate_binary(120_000, 11);
    let v2 = mutate_binary(&v1, 0.05);
    env.put(kms, "app.zip", &v1).await;
    env.put(kms, "app2.zip", &v2).await;
    assert_eq!(env.get(kms, "app2.zip").await, v2);
    assert_eq!(form(minio_sse(kms, "reference.bin").await), kms_form);
    assert_eq!(form(minio_sse(kms, "app2.zip.delta").await), kms_form);

    // Copies between modes write the DESTINATION's form.
    env.copy((kms, "x.txt"), (plain, "from-kms.txt")).await;
    env.copy((plain, "x.txt"), (kms, "from-plain.txt")).await;
    env.copy((aes, "x.txt"), (kms, "from-aes.txt")).await;
    env.copy((kms, "x.txt"), (aes, "from-kms.txt")).await;
    assert_eq!(
        form(minio_sse(plain, "from-kms.txt").await),
        (None, false, false)
    );
    assert_eq!(form(minio_sse(kms, "from-plain.txt").await), kms_form);
    assert_eq!(form(minio_sse(kms, "from-aes.txt").await), kms_form);
    assert_eq!(
        form(minio_sse(aes, "from-kms.txt").await),
        (None, false, true)
    );
    assert_eq!(
        env.get(plain, "from-kms.txt").await,
        format!("body of {kms}").as_bytes()
    );
    assert_eq!(
        env.get(kms, "from-aes.txt").await,
        format!("body of {aes}").as_bytes()
    );
    assert_eq!(
        env.get(aes, "from-kms.txt").await,
        format!("body of {kms}").as_bytes()
    );

    // A multipart upload: the native upload carries the bucket's SSE.
    let client = env.server.s3_client().await;
    let part1 = vec![7u8; 5 * 1024 * 1024];
    let part2 = b"tail".to_vec();
    let up = client
        .create_multipart_upload()
        .bucket(kms)
        .key("big.dat")
        .send()
        .await
        .unwrap();
    let id = up.upload_id().unwrap();
    let mut done = Vec::new();
    for (n, body) in [(1, part1.clone()), (2, part2.clone())] {
        let p = client
            .upload_part()
            .bucket(kms)
            .key("big.dat")
            .upload_id(id)
            .part_number(n)
            .body(ByteStream::from(body))
            .send()
            .await
            .unwrap();
        done.push(
            aws_sdk_s3::types::CompletedPart::builder()
                .part_number(n)
                .e_tag(p.e_tag().unwrap())
                .build(),
        );
    }
    client
        .complete_multipart_upload()
        .bucket(kms)
        .key("big.dat")
        .upload_id(id)
        .multipart_upload(
            aws_sdk_s3::types::CompletedMultipartUpload::builder()
                .set_parts(Some(done))
                .build(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(form(minio_sse(kms, "big.dat").await), kms_form);
    let mut want = part1;
    want.extend_from_slice(&part2);
    assert_eq!(env.get(kms, "big.dat").await, want);
}

// ── Scenario: audit and confirmed downgrade (issue #116 P3) ─────────────

const KC: &str = "3333333333333333333333333333333333333333333333333333333333333333";
const KD: &str = "4444444444444444444444444444444444444444444444444444444444444444";

/// The audit entries of `action`, newest first, as their targets.
async fn audit_targets(env: &Env, action: &str) -> Vec<String> {
    let v: serde_json::Value = env
        .admin
        .get(format!(
            "{}/_/api/admin/audit?limit=500",
            env.server.endpoint()
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let entries = v
        .get("entries")
        .and_then(|e| e.as_array())
        .or_else(|| v.as_array())
        .cloned()
        .unwrap_or_default();
    entries
        .iter()
        .filter(|e| e["action"] == action)
        .map(|e| e["target"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// Every change of a bucket's encryption is one audit entry (key ids,
/// never keys), and a change that makes the bucket store plaintext where
/// it encrypted needs its confirmation: the section PUT and the document
/// apply (through the CLI) refuse it without one and take it with one.
#[tokio::test]
async fn a_downgrade_needs_confirmation_and_every_change_is_audited() {
    let env = spawn(
        Shape::NamedFs,
        None,
        &format!(
            "    releases: {{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: releases-b }} }}\n    downloads: {{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KC}\", key_id: downloads-c }} }}\n"
        ),
        "",
        "releases",
    )
    .await;
    let endpoint = env.server.endpoint();

    // Section PUT: `mode: none` is refused without the header.
    let downgrade = json!({ "buckets": { "releases": { "encryption": { "mode": "none" } } } });
    let (code, v) = env.storage_patch(downgrade.clone()).await;
    assert!(
        code == 422
            && v.to_string()
                .contains("X-DGP-Confirm-Encryption-Downgrade: releases"),
        "{code} {v}"
    );
    env.put("releases", "still.txt", b"still encrypted").await;
    assert_eq!(
        env.at_rest("releases", "still.txt").await.as_deref(),
        Some(KB),
        "the refused change changed nothing"
    );
    let (code, v) = env
        .storage_patch_with(
            downgrade,
            &[("X-DGP-Confirm-Encryption-Downgrade", "releases")],
        )
        .await;
    assert!(code == 200 && v["ok"] == true, "{code} {v}");
    env.put("releases", "plain.txt", b"now plaintext").await;
    assert_eq!(env.at_rest("releases", "plain.txt").await, None);
    let cleared = audit_targets(&env, "bucket_encryption_cleared").await;
    assert!(
        cleared
            .iter()
            .any(|t| t == "releases: aes256-gcm-proxy (key id 'releases-b') -> none"),
        "{cleared:?}"
    );

    // Back to encrypting: `plain.txt` is plaintext history, so the apply
    // opens the conversion window and queues the re-encrypt job (the
    // response names both); the history stays readable. The change is a
    // `set`.
    let v = env
        .storage_patch_ok(
            json!({ "buckets": { "releases": { "encryption": override_json(KA, "releases-a") } } }),
        )
        .await;
    let conv = &v["conversions"][0];
    assert_eq!(conv["bucket"], "releases", "{v}");
    assert!(
        conv["job_id"].is_i64() && conv["run"].as_str().is_some_and(|r| r.len() == 32),
        "{v}"
    );
    wait_job_done(&env.admin, &endpoint, "releases").await;
    assert_eq!(env.get("releases", "plain.txt").await, b"now plaintext");
    assert_eq!(
        env.at_rest("releases", "plain.txt").await.as_deref(),
        Some(KA),
        "the job converted the history"
    );
    let set = audit_targets(&env, "bucket_encryption_set").await;
    assert!(
        set.iter()
            .any(|t| t == "releases: none -> aes256-gcm-proxy (key id 'releases-a')"),
        "{set:?}"
    );
    // A rotation: `key_rotated`. The key moves to the legacy slot, which
    // drops the older legacy id `releases-b` (confirmed).
    let (code, v) = env
        .storage_patch_with(
            json!({ "buckets": { "releases": { "encryption": {
                "mode": "aes256-gcm-proxy", "key": KD, "key_id": "releases-d",
                "legacy_key": KA, "legacy_key_id": "releases-a" } } } }),
            &[("X-DGP-Confirm-Key-Removal", "releases-b")],
        )
        .await;
    assert!(code == 200 && v["ok"] == true, "{code} {v}");
    let rotated = audit_targets(&env, "bucket_encryption_key_rotated").await;
    assert!(
        rotated.iter().any(|t| t
            == "releases: aes256-gcm-proxy (key id 'releases-a') -> aes256-gcm-proxy (key id 'releases-d')"),
        "{rotated:?}"
    );

    // The document apply, through the CLI: `downloads` loses its block.
    let file = std::fs::read_to_string(env.server.config_path()).unwrap();
    let mut doc: serde_yaml::Value = serde_yaml::from_str(&file).unwrap();
    doc["storage"]["buckets"]["downloads"]
        .as_mapping_mut()
        .unwrap()
        .remove("encryption");
    // The key stays readable as the backend's legacy key (the key gate).
    doc["storage"]["backends"][0]["encryption"] = serde_yaml::from_str(&format!(
        "{{ mode: none, legacy_key: \"{KC}\", legacy_key_id: downloads-c }}"
    ))
    .unwrap();
    let yaml_path = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(yaml_path.path(), serde_yaml::to_string(&doc).unwrap()).unwrap();
    let cli = |confirm: &[&str]| {
        let mut args = vec![
            "config".to_string(),
            "apply".into(),
            yaml_path.path().display().to_string(),
            "--server".into(),
            endpoint.clone(),
        ];
        for c in confirm {
            args.push("--confirm-encryption-downgrade".into());
            args.push(c.to_string());
        }
        common::proxy_binary()
            .current_dir(std::env::temp_dir())
            .args(args)
            .env("DGP_BOOTSTRAP_PASSWORD", common::TEST_BOOTSTRAP_PASSWORD)
            .output()
            .unwrap()
    };
    let refused = cli(&[]);
    let stderr = String::from_utf8_lossy(&refused.stderr).to_string();
    assert_eq!(refused.status.code(), Some(6), "{stderr}");
    assert!(
        stderr.contains("--confirm-encryption-downgrade downloads"),
        "{stderr}"
    );
    let applied = cli(&["downloads"]);
    assert_eq!(
        applied.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&applied.stderr)
    );
    env.put("downloads", "x.txt", b"plain").await;
    assert_eq!(env.at_rest("downloads", "x.txt").await, None);

    // No audit target ever holds key material.
    for action in [
        "bucket_encryption_set",
        "bucket_encryption_cleared",
        "bucket_encryption_key_rotated",
    ] {
        for t in audit_targets(&env, action).await {
            for k in [KA, KB, KC, KD] {
                assert!(!t.contains(k), "{action}: {t}");
            }
        }
    }
}

/// A refused downgrade names its subjects as data (`encryption_downgrades`):
/// the section PUT, the document validate and the document apply carry the
/// same list, so a client never parses the message. A confirmed subject
/// leaves the list.
#[tokio::test]
async fn a_refused_downgrade_lists_its_subjects_as_data() {
    let env = spawn(
        Shape::NamedFs,
        None,
        &format!(
            "    releases: {{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: releases-b }} }}\n    downloads: {{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KC}\", key_id: downloads-c }} }}\n"
        ),
        "",
        "releases",
    )
    .await;
    let endpoint = env.server.endpoint();
    let want = |names: &[&str]| -> serde_json::Value {
        json!(names
            .iter()
            .map(|n| json!({
                "subject": n, "token": n, "kind": "bucket", "name": n,
                "before": format!("aes256-gcm-proxy (key id '{}')", if *n == "releases" { "releases-b" } else { "downloads-c" }),
            }))
            .collect::<Vec<_>>())
    };

    // Section PUT.
    let none = |b: &str| json!({ "buckets": { b: { "encryption": { "mode": "none" } } } });
    let (code, v) = env.storage_patch(none("releases")).await;
    assert_eq!(code, 422, "{v}");
    assert_eq!(v["encryption_downgrades"], want(&["releases"]), "{v}");

    // Document: both buckets turn encryption off and keep their keys as legacy keys.
    let file = std::fs::read_to_string(env.server.config_path()).unwrap();
    let mut doc: serde_yaml::Value = serde_yaml::from_str(&file).unwrap();
    for (b, key, id) in [
        ("releases", KB, "releases-b"),
        ("downloads", KC, "downloads-c"),
    ] {
        doc["storage"]["buckets"][b]["encryption"] = serde_yaml::from_str(&format!(
            "{{ mode: none, legacy_key: \"{key}\", legacy_key_id: {id} }}"
        ))
        .unwrap();
    }
    let yaml = serde_yaml::to_string(&doc).unwrap();
    let post = |path: &str, confirm: Option<&str>| {
        let mut req = env
            .admin
            .post(format!("{endpoint}/_/api/admin/config/{path}"))
            .json(&json!({ "yaml": yaml }));
        if let Some(c) = confirm {
            req = req.header("X-DGP-Confirm-Encryption-Downgrade", c);
        }
        req.send()
    };
    for path in ["validate", "apply"] {
        let resp = post(path, None).await.unwrap();
        let code = resp.status().as_u16();
        let v: serde_json::Value = resp.json().await.unwrap();
        assert_eq!(code, 422, "{path}: {v}");
        let listed = v["encryption_downgrades"].as_array().unwrap();
        let subjects: Vec<_> = listed
            .iter()
            .map(|d| d["subject"].as_str().unwrap())
            .collect();
        assert!(
            subjects.contains(&"releases") && subjects.contains(&"downloads"),
            "{path}: {v}"
        );
        assert!(listed.iter().all(|d| d["kind"] == "bucket"), "{path}: {v}");
        // A confirmed subject leaves the list; the other stays.
        let resp = post(path, Some("releases")).await.unwrap();
        let v: serde_json::Value = resp.json().await.unwrap();
        let left: Vec<_> = v["encryption_downgrades"]
            .as_array()
            .map(|a| a.iter().map(|d| d["subject"].as_str().unwrap()).collect())
            .unwrap_or_default();
        assert!(!left.contains(&"releases"), "{path}: {v}");
    }
    // A refusal for another reason too (a dropped key) lists no downgrades: the client must not hide it.
    let mut dropped = doc.clone();
    dropped["storage"]["buckets"]["downloads"]
        .as_mapping_mut()
        .unwrap()
        .remove("encryption");
    dropped["storage"]["backends"][0]["encryption"] = serde_yaml::from_str(&format!(
        "{{ mode: none, legacy_key: \"{KB}\", legacy_key_id: releases-b }}"
    ))
    .unwrap();
    let resp = env
        .admin
        .post(format!("{endpoint}/_/api/admin/config/validate"))
        .json(&json!({ "yaml": serde_yaml::to_string(&dropped).unwrap() }))
        .send()
        .await
        .unwrap();
    let v: serde_json::Value = resp.json().await.unwrap();
    assert!(v.get("encryption_downgrades").is_none(), "{v}");
    assert!(v["error"].as_str().unwrap().contains("downloads-c"), "{v}");
    // A confirmed change answers with no list.
    let (code, v) = env
        .storage_patch_with(
            none("releases"),
            &[("X-DGP-Confirm-Encryption-Downgrade", "releases")],
        )
        .await;
    assert!(
        code == 200 && v.get("encryption_downgrades").is_none(),
        "{code} {v}"
    );
}

/// The migrate start judges the flip: a bucket that inherits an encrypting
/// backend and moves to a plaintext one needs the confirmation (400
/// without it); the flip then runs in the background, ungated.
#[tokio::test]
async fn a_migrate_onto_plaintext_needs_confirmation() {
    let env = spawn(
        Shape::NamedFs,
        Some(BACKEND_A),
        "    releases: { backend: local-disk }\n",
        "",
        "releases",
    )
    .await;
    env.put("releases", "x.txt", b"encrypted at the source")
        .await;
    let endpoint = env.server.endpoint();
    let start = |confirm: Option<&'static str>| {
        let mut req = env
            .admin
            .post(format!("{endpoint}/_/api/admin/jobs"))
            .json(&json!({ "kind": "migrate", "params": { "bucket": "releases", "target_backend": "aws-dr", "delete_source": false } }));
        if let Some(c) = confirm {
            req = req.header("X-DGP-Confirm-Encryption-Downgrade", c);
        }
        req.send()
    };
    let resp = start(None).await.unwrap();
    let code = resp.status().as_u16();
    let body = resp.text().await.unwrap();
    assert!(
        code == 400 && body.contains("X-DGP-Confirm-Encryption-Downgrade: releases"),
        "{code} {body}"
    );
    let resp = start(Some("releases")).await.unwrap();
    assert!(resp.status().is_success(), "migrate: {}", resp.status());
    wait_job_done(&env.admin, &endpoint, "releases").await;
    env.put("releases", "after.txt", b"plaintext on aws-dr")
        .await;
    let dr = env.dr.as_ref().unwrap();
    assert_eq!(fs_at_rest(&fs_blob(dr, "releases", "after.txt")), None);
    assert_eq!(
        env.get("releases", "x.txt").await,
        b"encrypted at the source"
    );
    let cleared = audit_targets(&env, "bucket_encryption_cleared").await;
    assert!(
        cleared
            .iter()
            .any(|t| t.starts_with("releases: aes256-gcm-proxy")),
        "the background flip is audited: {cleared:?}"
    );
}

// ── Scenario: the multi-instance encryption witness (issue #116 P3) ─────

/// One instance of a two-instance deployment: one S3 backend `default` on
/// the test MinIO, the coordination bucket `coord`, and the data bucket
/// `data` with the bucket policy `policy` (a YAML flow map).
async fn ha_node(node: &str, coord: &str, data: &str, policy: &str) -> Env {
    ha_node_with(node, coord, data, policy, "").await
}

/// [`ha_node`] with extra lines of the backend entry (6-space indented).
async fn ha_node_with(node: &str, coord: &str, data: &str, policy: &str, backend: &str) -> Env {
    ha_node_raw(
        node,
        coord,
        data,
        &format!("    {data}: {policy}\n"),
        backend,
    )
    .await
}

/// One instance whose `storage.buckets` is `buckets` (4-space indented
/// lines); `data` is the bucket the harness creates.
async fn ha_node_raw(node: &str, coord: &str, data: &str, buckets: &str, backend: &str) -> Env {
    let tmp = tempfile::TempDir::new().unwrap();
    let doc = format!(
        "access:\n  access_key_id: {}\n  secret_access_key: {}\n\
         storage:\n  backends:\n    - name: default\n      type: s3\n      endpoint: \"{}\"\n      \
         region: us-east-1\n      force_path_style: true\n      access_key_id: {}\n      \
         secret_access_key: {}\n{backend}  buckets:\n{buckets}\
         advanced:\n  listen_addr: {}\n  bootstrap_password_hash: \"{}\"\n  config_sync_bucket: {coord}\n",
        AUTH.0,
        AUTH.1,
        common::minio_endpoint_url(),
        common::MINIO_ACCESS_KEY,
        common::MINIO_SECRET_KEY,
        common::LISTEN_ADDR_PLACEHOLDER,
        common::TEST_BOOTSTRAP_PASSWORD_HASH
    );
    let env = vec![
        (
            "DGP_CONFIG_DB_KEY".to_string(),
            common::TEST_CONFIG_DB_KEY.to_string(),
        ),
        ("DGP_ENCRYPTION_WITNESS_POLL_SECS".into(), "1".into()),
        ("DGP_NODE_ID".into(), node.to_string()),
    ];
    let server = TestServer::from_config_document(&doc, tmp, AUTH, data, env).await;
    let admin = admin_http_client(&server.endpoint()).await;
    Env {
        server,
        admin,
        store: Store::Minio,
        dr: None,
    }
}

/// `deltaglider_proxy witness publish <subjects> [--confirm…]` against `env`.
fn cli_publish(env: &Env, subjects: &[&str], confirm: &[&str]) -> std::process::Output {
    let mut args = vec!["witness".to_string(), "publish".to_string()];
    args.extend(subjects.iter().map(|s| s.to_string()));
    for c in confirm {
        args.push("--confirm-encryption-downgrade".into());
        args.push(c.to_string());
    }
    args.push("--server".into());
    args.push(env.server.endpoint());
    common::proxy_binary()
        .current_dir(std::env::temp_dir())
        .args(args)
        .env("DGP_BOOTSTRAP_PASSWORD", common::TEST_BOOTSTRAP_PASSWORD)
        .output()
        .unwrap()
}

impl Env {
    /// A raw signed PUT: `(status, body)`. No SDK retry hides a 503.
    async fn raw_put(&self, bucket: &str, key: &str, body: &[u8]) -> (u16, String) {
        let resp = self
            .server
            .http()
            .put(format!("{}/{bucket}/{key}", self.server.endpoint()))
            .body(body.to_vec())
            .send()
            .await
            .unwrap();
        (
            resp.status().as_u16(),
            resp.text().await.unwrap_or_default(),
        )
    }

    /// The witness verdict from the admin API (`/_/ready` shows the status
    /// only, and no bucket name).
    async fn witness(&self) -> serde_json::Value {
        let ready = reqwest::get(format!("{}/_/ready", self.server.endpoint()))
            .await
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap()["encryption_witness"]
            .clone();
        let full: serde_json::Value = self
            .admin
            .get(format!(
                "{}/_/api/admin/encryption-witness",
                self.server.endpoint()
            ))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            ready
                .as_object()
                .map(|o| o.keys().cloned().collect::<Vec<_>>()),
            Some(vec!["status".to_string()]),
            "/_/ready shows the status only: {ready}"
        );
        // The two answers can straddle a poll; the status of the full one
        // is what the caller judges.
        full
    }

    /// Wait until the witness verdict is `status` (the poll runs every 1 s).
    async fn wait_witness(&self, status: &str) -> serde_json::Value {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            let w = self.witness().await;
            if w["status"] == status {
                return w;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "witness never became {status}: {w}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
    }
}

/// Two instances share a coordination bucket. They agree → both write.
/// One disagrees (it stores the bucket in plaintext; it can still read the
/// ciphertext through its legacy key) → it refuses writes with a 503 that
/// names the mismatch, reads keep working, and `/_/ready` reports it while
/// the node stays ready. An apply of the same encryption on it converges.
/// A rotation applied on one instance publishes; the other refuses until
/// it applies the rotation too.
#[tokio::test]
async fn the_witness_makes_a_disagreeing_instance_refuse_writes_minio() {
    crate::common::expect_server_errors("a witness mismatch makes writes answer 503 (asserted)");
    skip_unless_minio!();
    let coord = common::unique_bucket("enc-witness");
    common::minio_client()
        .await
        .create_bucket()
        .bucket(&coord)
        .send()
        .await
        .expect("create the coordination bucket");
    let data = common::unique_bucket("enc-data");
    let aes_b =
        format!("{{ encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: ha-b }} }}");
    let a = ha_node("node-a", &coord, &data, &aes_b).await;
    assert_eq!(a.wait_witness("agree").await["status"], "agree");
    let (code, body) = a.raw_put(&data, "a.txt", b"written by A").await;
    assert_eq!(code, 200, "{body}");
    assert_eq!(a.at_rest(&data, "a.txt").await.as_deref(), Some(KB));

    // B stores the bucket in plaintext: it disagrees.
    let stale =
        format!("{{ encryption: {{ mode: none, legacy_key: \"{KB}\", legacy_key_id: ha-b }} }}");
    let b = ha_node("node-b", &coord, &data, &stale).await;
    let w = b.wait_witness("mismatch").await;
    assert_eq!(w["mismatches"][0]["bucket"], data.as_str(), "{w}");
    assert_eq!(w["mismatches"][0]["published"]["key_id"], "ha-b", "{w}");
    let ready = reqwest::get(format!("{}/_/ready", b.server.endpoint()))
        .await
        .unwrap();
    assert_eq!(
        ready.status().as_u16(),
        200,
        "a mismatch keeps the node ready"
    );
    let (code, body) = b.raw_put(&data, "b.txt", b"written by B").await;
    assert_eq!(code, 503, "{body}");
    // The client reads one fixed text: no key id, bucket or instance name.
    assert!(
        body.contains("SlowDown")
            && body.contains(deltaglider_proxy::storage::WITNESS_CLIENT_REFUSAL)
            && ![
                "ha-b",
                KB,
                data.as_str(),
                "node-",
                "witness publish",
                "default"
            ]
            .iter()
            .any(|t| body.contains(t)),
        "{body}"
    );
    // The detail is in the admin status.
    let detail = w["mismatches"][0]["detail"].as_str().unwrap();
    assert!(
        detail.contains("key id 'ha-b'") && detail.contains("witness publish"),
        "{detail}"
    );
    assert_eq!(
        b.get(&data, "a.txt").await,
        b"written by A",
        "reads keep working"
    );
    // A is not affected.
    assert_eq!(a.raw_put(&data, "a2.txt", b"A again").await.0, 200);

    // Converge: B applies A's encryption. B stored the bucket in plaintext
    // before, so the apply starts a conversion there (the objects are
    // sealed already: the job converts nothing). The witness, which
    // refused B's writes, does not stop the conversion marker: it is
    // sealed with the key that B now agrees on.
    let (code, v) = b
        .storage_patch(
            json!({ "buckets": { data.as_str(): { "encryption": override_json(KB, "ha-b") } } }),
        )
        .await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["conversions"][0]["bucket"], data.as_str(), "{v}");
    wait_job_done(&b.admin, &b.server.endpoint(), &data).await;
    b.wait_witness("agree").await;
    let (code, body) = b.raw_put(&data, "b.txt", b"written by B").await;
    assert_eq!(code, 200, "{body}");
    assert_eq!(b.at_rest(&data, "b.txt").await.as_deref(), Some(KB));

    // A rotation applied on A publishes; B refuses until it applies it too.
    a.storage_patch_ok(
        json!({ "buckets": { data.as_str(): { "encryption": override_json(KC, "ha-c") } } }),
    )
    .await;
    assert_eq!(a.wait_witness("agree").await["status"], "agree");
    let w = b.wait_witness("mismatch").await;
    assert_eq!(w["mismatches"][0]["published"]["key_id"], "ha-c", "{w}");
    assert_eq!(b.raw_put(&data, "b2.txt", b"refused").await.0, 503);
    assert_eq!(a.raw_put(&data, "a3.txt", b"A rotated").await.0, 200);
    b.storage_patch_ok(
        json!({ "buckets": { data.as_str(): { "encryption": override_json(KC, "ha-c") } } }),
    )
    .await;
    b.wait_witness("agree").await;
    assert_eq!(b.raw_put(&data, "b2.txt", b"converged").await.0, 200);
    assert_eq!(b.at_rest(&data, "b2.txt").await.as_deref(), Some(KC));
    assert_eq!(b.get(&data, "a3.txt").await, b"A rotated");

    // The manifest holds key ids only.
    let manifest = common::minio_client()
        .await
        .get_object()
        .bucket(&coord)
        .key("_dgp/encryption/intent-v2.json")
        .send()
        .await
        .unwrap()
        .body
        .collect()
        .await
        .unwrap()
        .to_vec();
    let text = String::from_utf8(manifest).unwrap();
    assert!(
        text.contains("ha-c") && !text.contains(KB) && !text.contains(KC),
        "{text}"
    );
}

/// A restart-based rollout (an env key, a ConfigMap): the instance that
/// published `ha-b` stops, and the new instance with `ha-c` keeps refusing
/// writes: there is no automatic takeover (second review, owner decision;
/// before, it took over once the old writer was gone). `witness publish`
/// converges, and its plaintext form needs the downgrade confirmation.
#[tokio::test]
async fn a_restart_rollout_converges_by_witness_publish_minio() {
    crate::common::expect_server_errors("a witness mismatch makes writes answer 503 (asserted)");
    skip_unless_minio!();
    let coord = common::unique_bucket("enc-witness");
    common::minio_client()
        .await
        .create_bucket()
        .bucket(&coord)
        .send()
        .await
        .expect("create the coordination bucket");
    let data = common::unique_bucket("enc-data");
    let block = |key: &str, id: &str| {
        format!("{{ encryption: {{ mode: aes256-gcm-proxy, key: \"{key}\", key_id: {id}, legacy_key: \"{KB}\", legacy_key_id: ha-b }} }}")
    };
    let old =
        format!("{{ encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: ha-b }} }}");
    let a = ha_node("node-a", &coord, &data, &old).await;
    a.wait_witness("agree").await;
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    let b = ha_node("node-b", &coord, &data, &block(KC, "ha-c")).await;
    b.wait_witness("mismatch").await;
    drop(a);
    // Well past any heartbeat: still refused, and the 503 names the command.
    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    assert_eq!(b.witness().await["status"], "mismatch");
    let (code, body) = b.raw_put(&data, "x.txt", b"refused").await;
    assert_eq!(code, 503, "{body}");
    assert!(
        body.contains(deltaglider_proxy::storage::WITNESS_CLIENT_REFUSAL)
            && !body.contains("witness publish"),
        "{body}"
    );
    let detail = b.witness().await["mismatches"][0]["detail"].to_string();
    assert!(detail.contains("witness publish"), "{detail}");
    // The operator publishes B's encryption.
    let out = cli_publish(&b, &[&data], &[]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    b.wait_witness("agree").await;
    let (code, body) = b.raw_put(&data, "x.txt", b"after the rollout").await;
    assert_eq!(code, 200, "{body}");
    assert_eq!(b.at_rest(&data, "x.txt").await.as_deref(), Some(KC));
    let published = audit_targets(&b, "bucket_encryption_witness_publish").await;
    assert!(
        published.iter().any(|t| t.contains("ha-c")),
        "{published:?}"
    );
    // A subject that names no storage is refused (exit 6).
    let out = cli_publish(&b, &["nope-not-a-bucket"], &[]);
    assert_eq!(out.status.code(), Some(6));
}

/// Review of P3 (probe-verified): a node that booted with `mode: none` on
/// a bucket that the other node encrypts by INHERITANCE (no block) was the
/// first writer of its entry, the encrypting node went mismatch, and the
/// downgrading node wrote plaintext. Now the inheriting node seeds the
/// entry, so the downgrading node is the one that refuses. The supported
/// path to finish a downgrade: an apply with the confirmation publishes it
/// even when the node's config does not change.
#[tokio::test]
async fn the_witness_never_lets_a_downgrade_win_by_boot_minio() {
    crate::common::expect_server_errors("a witness mismatch makes writes answer 503 (asserted)");
    skip_unless_minio!();
    let coord = common::unique_bucket("enc-witness");
    common::minio_client()
        .await
        .create_bucket()
        .bucket(&coord)
        .send()
        .await
        .expect("create the coordination bucket");
    let data = common::unique_bucket("enc-data");
    // A: the bucket inherits an encrypting backend.
    let a = ha_node_with(
        "node-a",
        &coord,
        &data,
        "{}",
        &format!("      encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: ha-b }}\n"),
    )
    .await;
    a.wait_witness("agree").await;
    // B boots later with the bucket set to plaintext.
    let b = ha_node_with(
        "node-b",
        &coord,
        &data,
        &format!("{{ encryption: {{ mode: none, legacy_key: \"{KB}\", legacy_key_id: ha-b }} }}"),
        &format!("      encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: ha-b }}\n"),
    )
    .await;
    b.wait_witness("mismatch").await;
    assert_eq!(b.raw_put(&data, "b.txt", b"plaintext?").await.0, 503);
    assert_eq!(a.witness().await["status"], "agree");
    assert_eq!(a.raw_put(&data, "a.txt", b"encrypted").await.0, 200);
    assert_eq!(a.at_rest(&data, "a.txt").await.as_deref(), Some(KB));

    // The supported downgrade: an apply on B with the confirmation, and no
    // config change, publishes plaintext; A then refuses until it agrees.
    let (code, v) = b
        .storage_patch_with(
            json!({}),
            &[("X-DGP-Confirm-Encryption-Downgrade", data.as_str())],
        )
        .await;
    assert!(code == 200, "{code} {v}");
    b.wait_witness("agree").await;
    assert_eq!(b.raw_put(&data, "b.txt", b"plaintext").await.0, 200);
    a.wait_witness("mismatch").await;
    assert_eq!(a.raw_put(&data, "a2.txt", b"refused").await.0, 503);
}

/// Review of P3 (probe-verified): when the only up-to-date node stopped,
/// a lagging node took over and reverted a key rotation. A takeover needs
/// a config newer than the published entry: the lagging node's config is
/// older than the rotation, so it keeps refusing.
#[tokio::test]
async fn a_lagging_instance_never_reverts_a_rotation_minio() {
    crate::common::expect_server_errors("a witness mismatch makes writes answer 503 (asserted)");
    skip_unless_minio!();
    let coord = common::unique_bucket("enc-witness");
    common::minio_client()
        .await
        .create_bucket()
        .bucket(&coord)
        .send()
        .await
        .expect("create the coordination bucket");
    let data = common::unique_bucket("enc-data");
    let old =
        format!("{{ encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: ha-b }} }}");
    let a = ha_node("node-a", &coord, &data, &old).await;
    a.wait_witness("agree").await;
    let b = ha_node("node-b", &coord, &data, &old).await;
    b.wait_witness("agree").await;
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    a.storage_patch_ok(
        json!({ "buckets": { data.as_str(): { "encryption": override_json(KC, "ha-c") } } }),
    )
    .await;
    b.wait_witness("mismatch").await;
    drop(a);
    // (1) An unrelated, engine-rebuilding apply on the lagging node.
    b.storage_patch_ok(json!({ "buckets": { "unrelated-bucket": { "quota_bytes": 1000 } } }))
        .await;
    // (2) The downgrade header with an empty patch republishes nothing:
    // B's intent encrypts.
    let (code, v) = b
        .storage_patch_with(
            json!({}),
            &[("X-DGP-Confirm-Encryption-Downgrade", data.as_str())],
        )
        .await;
    assert_eq!(code, 200, "{v}");
    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    let w = b.witness().await;
    assert_eq!(w["status"], "mismatch", "{w}");
    assert_eq!(w["mismatches"][0]["published"]["key_id"], "ha-c", "{w}");
    assert_eq!(b.raw_put(&data, "x.txt", b"refused").await.0, 503);
    // (3) The lagging config restarted in a re-rendered (new) file.
    let c = ha_node("node-c", &coord, &data, &old).await;
    c.wait_witness("mismatch").await;
    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    assert_eq!(c.witness().await["status"], "mismatch");
    assert_eq!(c.raw_put(&data, "y.txt", b"refused").await.0, 503);
}

/// Second review, finding 1 (probe-verified): A encrypts the bucket only
/// through the encryption of its backend (the `*` entry; A does not
/// name the bucket). B boots with `buckets.<b>.encryption: {mode: none}`.
/// Both agreed and B wrote plaintext; now B is judged against `*` and
/// refuses.
#[tokio::test]
async fn a_bucket_block_downgrade_against_the_backends_star_refuses_minio() {
    crate::common::expect_server_errors("a witness mismatch makes writes answer 503 (asserted)");
    skip_unless_minio!();
    let coord = common::unique_bucket("enc-witness");
    common::minio_client()
        .await
        .create_bucket()
        .bucket(&coord)
        .send()
        .await
        .expect("create the coordination bucket");
    let data = common::unique_bucket("enc-data");
    let backend_aes =
        format!("      encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: ha-b }}\n");
    let a = ha_node_raw(
        "node-a",
        &coord,
        &data,
        "    other-bucket: {}\n",
        &backend_aes,
    )
    .await;
    a.wait_witness("agree").await;
    let b = ha_node_raw(
        "node-b",
        &coord,
        &data,
        &format!("    {data}: {{ encryption: {{ mode: none, legacy_key: \"{KB}\", legacy_key_id: ha-b }} }}\n"),
        &backend_aes,
    )
    .await;
    let w = b.wait_witness("mismatch").await;
    assert_eq!(w["mismatches"][0]["bucket"], data.as_str(), "{w}");
    assert_eq!(b.raw_put(&data, "x.txt", b"plaintext?").await.0, 503);
    assert_eq!(a.raw_put(&data, "x.txt", b"encrypted").await.0, 200);
}

// ── P2: the admin bucket list and the UI's request bodies ────────────────

/// The bucket list (`GET /_/api/admin/buckets`) of `bucket`.
async fn effective(env: &Env, bucket: &str) -> serde_json::Value {
    let v: serde_json::Value = env
        .admin
        .get(format!("{}/_/api/admin/buckets", env.server.endpoint()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        !v.to_string().contains(KA) && !v.to_string().contains(KB),
        "the bucket list never carries a key: {v}"
    );
    v["buckets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["name"] == bucket)
        .unwrap_or_else(|| panic!("{bucket} not listed: {v}"))["effective_encryption"]
        .clone()
}

/// Issue #116 P2: the bucket list reports each bucket's encryption as the
/// engine writes it (the bucket's own block, the backend that holds it), and
/// the request bodies of the bucket card's Encryption group do what the UI
/// says: a bucket key with a backend pin, Off (the key stays as legacy),
/// and the create dialog's policy written before the bucket exists.
#[tokio::test]
async fn the_bucket_list_reports_each_buckets_encryption() {
    let env = spawn(
        Shape::NamedFs,
        Some(BACKEND_A),
        "    releases: { backend: local-disk }\n",
        "",
        "releases",
    )
    .await;
    // A bucket without a route that lives on aws-dr only.
    std::fs::create_dir_all(env.dr.as_ref().unwrap().join("stray")).unwrap();
    env.create("downloads").await;

    let rel = effective(&env, "releases").await;
    assert_eq!(rel["source"], "backend", "{rel}");
    assert_eq!(rel["backend"], "local-disk", "{rel}");
    assert_eq!(rel["key_id"], "local-a", "{rel}");
    assert_eq!(rel["encrypts"], true, "{rel}");
    assert_eq!(rel["pinned"], true, "{rel}");
    let stray = effective(&env, "stray").await;
    assert_eq!(
        (&stray["backend"], &stray["mode"], &stray["pinned"]),
        (&json!("aws-dr"), &json!("none"), &json!(false)),
        "an unrouted bucket takes the encryption of the backend that holds it: {stray}"
    );
    // downloads has no route: the UI pins the backend that holds it.
    let dl = effective(&env, "downloads").await;
    assert_eq!(dl["pinned"], false, "{dl}");
    env.put("downloads", "old.txt", b"under local-a").await;

    // The Encryption group's "Encrypt with a bucket key" body.
    env.storage_patch_ok_with(
        json!({ "buckets": { "downloads": {
            "backend": "local-disk",
            "encryption": { "mode": "aes256-gcm-proxy", "key": KB, "key_id": "downloads-2026-10" }
        } } }),
        &[("X-DGP-Confirm-Storage-Change", "bucket:downloads")],
    )
    .await;
    let dl = effective(&env, "downloads").await;
    assert_eq!(
        (&dl["source"], &dl["key_id"], &dl["pinned"]),
        (&json!("bucket"), &json!("downloads-2026-10"), &json!(true)),
        "{dl}"
    );
    env.put("downloads", "new.txt", b"under the bucket key")
        .await;
    assert_eq!(
        env.at_rest("downloads", "new.txt").await.as_deref(),
        Some(KB)
    );
    assert_eq!(
        env.at_rest("downloads", "old.txt").await.as_deref(),
        Some(KA)
    );

    // "Off for this bucket": plaintext writes, the key becomes legacy. The
    // UI sends the downgrade confirmation after its dialog (P3's gate).
    let resp = env
        .admin
        .put(format!(
            "{}/_/api/admin/config/section/storage",
            env.server.endpoint()
        ))
        .header("X-DGP-Confirm-Encryption-Downgrade", "downloads")
        .json(&json!({ "buckets": { "downloads": { "encryption": { "mode": "none" } } } }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200, "{:?}", resp.text().await);
    let dl = effective(&env, "downloads").await;
    assert_eq!(
        (
            &dl["mode"],
            &dl["source"],
            &dl["legacy_key_id"],
            &dl["encrypts"]
        ),
        (
            &json!("none"),
            &json!("bucket"),
            &json!("downloads-2026-10"),
            &json!(false)
        ),
        "{dl}"
    );
    assert_eq!(dl["inherited"]["mode"], "aes256-gcm-proxy", "{dl}");
    assert_eq!(dl["reencrypt"], true, "{dl}");
    assert_eq!(
        env.get("downloads", "new.txt").await,
        b"under the bucket key"
    );

    // The create dialog: the bucket and its block in one request.
    let (code, body) = create_with_key(&env, "db-archive", "local-disk").await;
    assert_eq!(code, 200, "{body}");
    env.put("db-archive", "dump.sql", b"first object").await;
    assert_eq!(
        env.at_rest("db-archive", "dump.sql").await.as_deref(),
        Some(KD),
        "the first object of a new bucket is written with its own key"
    );
    let db = effective(&env, "db-archive").await;
    assert_eq!(db["source"], "bucket", "{db}");
}

/// The storage section's policy of `bucket` (`null` when it has none).
async fn policy(env: &Env, bucket: &str) -> serde_json::Value {
    let v: serde_json::Value = env
        .admin
        .get(format!(
            "{}/_/api/admin/config/section/storage",
            env.server.endpoint()
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    v["buckets"][bucket].clone()
}

async fn create_with_key(env: &Env, bucket: &str, backend: &str) -> (u16, String) {
    let resp = env
        .admin
        .post(format!("{}/_/api/admin/buckets", env.server.endpoint()))
        .json(&json!({
            "name": bucket,
            "backend_name": backend,
            // One key per bucket: one key has one id on a backend (#120).
            "encryption": override_json(
                if bucket == "db-archive" { KD } else { KB },
                &format!("{bucket}-2026-10")
            ),
        }))
        .send()
        .await
        .unwrap();
    (
        resp.status().as_u16(),
        resp.text().await.unwrap_or_default(),
    )
}

/// Review P2, defect 1 (the probe): the create dialog wrote the policy of
/// the typed name before POST /buckets. For an EXISTING bucket the create
/// then answered 409, but the route to another backend stayed, and the
/// bucket's objects were gone (NoSuchBucket). The create endpoint now
/// takes the block, and checks the name before it changes anything.
#[tokio::test]
async fn creating_an_existing_bucket_with_a_key_changes_nothing() {
    let env = spawn(Shape::NamedFs, None, "", "", "downloads").await;
    env.create("downloads").await;
    env.put("downloads", "old.txt", b"still here").await;
    let (code, body) = create_with_key(&env, "downloads", "aws-dr").await;
    assert_eq!(code, 409, "{body}");
    assert_eq!(env.get("downloads", "old.txt").await, b"still here");
    assert!(
        policy(&env, "downloads").await.is_null(),
        "no policy was written"
    );
}

/// One request creates the bucket with its own key: the first object is
/// encrypted under it.
#[tokio::test]
async fn a_bucket_created_with_a_key_writes_its_first_object_under_it() {
    let env = spawn(Shape::NamedFs, None, "", "", "releases").await;
    let (code, body) = create_with_key(&env, "db-archive", "local-disk").await;
    assert_eq!(code, 200, "{body}");
    env.put("db-archive", "dump.sql", b"first object").await;
    assert_eq!(
        env.at_rest("db-archive", "dump.sql").await.as_deref(),
        Some(KD)
    );
    assert_eq!(policy(&env, "db-archive").await["backend"], "local-disk");
}

/// A create that fails takes the route AND the key back: the bucket does
/// not exist, so no object can need the key (defect 2's gate).
#[tokio::test]
async fn a_failed_create_takes_the_key_back() {
    let env = spawn(Shape::NamedFs, None, "", "", "releases").await;
    // aws-dr cannot create the bucket: a FILE holds its name (the engine
    // still builds, so the create fails AFTER the config write).
    let dr = env.dr.clone().unwrap();
    std::fs::create_dir_all(&dr).unwrap();
    std::fs::write(dr.join("db-archive"), b"not a bucket").unwrap();
    let (code, body) = create_with_key(&env, "db-archive", "aws-dr").await;
    assert!(
        code >= 400 && !body.contains("rebuild engine"),
        "{code} {body}"
    );
    assert!(
        policy(&env, "db-archive").await.is_null(),
        "the failed create left a policy behind"
    );
}

/// Review P2, defect 2: settings with a key for a bucket that does not
/// exist (pre-provisioned, or left by an old failed create) can be removed
/// without a scan or a confirmation: no object can need the key.
#[tokio::test]
async fn settings_of_a_bucket_that_does_not_exist_can_be_removed() {
    let env = spawn(Shape::NamedFs, None, "", "", "releases").await;
    // The pin to the holder is a route change: the request confirms its row, as the UI does.
    env.storage_patch_ok_with(
        json!({ "buckets": { "ghost": {
            "backend": "local-disk",
            "encryption": override_json(KB, "ghost-2026-10"),
        } } }),
        &[("X-DGP-Confirm-Storage-Change", "bucket:ghost")],
    )
    .await;
    // No key-removal confirmation; the removal of the block is a confirmed
    // downgrade (P3's gate), as the UI's "Remove these settings" sends it.
    let resp = env
        .admin
        .put(format!(
            "{}/_/api/admin/config/section/storage",
            env.server.endpoint()
        ))
        .header("X-DGP-Confirm-Encryption-Downgrade", "ghost")
        .header("X-DGP-Confirm-Storage-Change", "bucket:ghost")
        .json(&json!({ "buckets": { "ghost": null } }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200, "{:?}", resp.text().await);
    assert!(policy(&env, "ghost").await.is_null());
    // An existing bucket keeps the gate. It is empty: the apply starts no
    // conversion.
    let (code, v) = env
        .storage_patch_with(
            json!({ "buckets": { "releases": {
                "backend": "local-disk",
                "encryption": override_json(KA, "releases-2026-10"),
            } } }),
            &[("X-DGP-Confirm-Storage-Change", "bucket:releases")],
        )
        .await;
    assert_eq!(code, 200, "{v}");
    assert!(v.get("conversions").is_none(), "{v}");
    let (code, v) = env
        .storage_patch(json!({ "buckets": { "releases": null } }))
        .await;
    assert!(
        code >= 400,
        "removing a key of an existing bucket: {code} {v}"
    );
}

/// Review P2, defect 5: the create dialog asks the server what a new
/// bucket would get on a backend, also for a name that already has
/// settings (pre-provisioned with its own block).
#[tokio::test]
async fn the_encryption_preview_of_a_new_bucket() {
    let env = spawn(
        Shape::NamedFs,
        Some(BACKEND_A),
        "    ghost: { backend: aws-dr, encryption: { mode: none } }\n",
        "",
        "releases",
    )
    .await;
    let preview = |bucket: &'static str, backend: &'static str| {
        let admin = env.admin.clone();
        let url = format!(
            "{}/_/api/admin/buckets/{bucket}/encryption-preview?backend={backend}",
            env.server.endpoint()
        );
        async move {
            let resp = admin.get(url).send().await.unwrap();
            (
                resp.status().as_u16(),
                resp.json::<serde_json::Value>().await.unwrap_or_default(),
            )
        }
    };
    let (code, v) = preview("db-archive", "local-disk").await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(
        (&v["mode"], &v["source"], &v["key_id"]),
        (
            &json!("aes256-gcm-proxy"),
            &json!("backend"),
            &json!("local-a")
        ),
        "{v}"
    );
    let (_, v) = preview("db-archive", "aws-dr").await;
    assert_eq!(
        (&v["mode"], &v["backend"]),
        (&json!("none"), &json!("aws-dr")),
        "{v}"
    );
    // A pre-provisioned name keeps its own block.
    let (_, v) = preview("ghost", "aws-dr").await;
    assert_eq!(
        (&v["mode"], &v["source"]),
        (&json!("none"), &json!("bucket")),
        "{v}"
    );
    let (code, v) = preview("db-archive", "gone").await;
    assert_eq!(code, 404, "{v}");
    assert_eq!(v["entity"], "backend", "{v}");
}

// ── The witness at the library level, against MinIO (final review) ──────

mod witness_lib {
    use super::*;

    /// The config DB key of the nodes of these tests.
    pub(super) const DB_KEY: &str = "witness-db-key-of-the-tests-0123456789abcdef";

    use deltaglider_proxy::config::Config;
    use deltaglider_proxy::coordination::EncryptionWitness;
    use deltaglider_proxy::storage::WitnessGate;
    use std::sync::Arc;

    fn cfg(data: &str, block: &str) -> Config {
        Config::from_yaml_str(&format!(
            "storage:\n  filesystem: /tmp/dgp-witness-lib\n  buckets:\n    {data}: {block}\n"
        ))
        .unwrap()
    }

    fn aes(key: &str, id: &str) -> String {
        format!("{{ encryption: {{ mode: aes256-gcm-proxy, key: \"{key}\", key_id: {id} }} }}")
    }

    async fn witness(
        bucket: &str,
        node: &str,
        cfg: &Config,
        cache: Option<&std::path::Path>,
    ) -> (EncryptionWitness, Arc<WitnessGate>) {
        witness_keyed(
            bucket,
            node,
            cfg,
            cache,
            &deltaglider_proxy::config_db::ConfigDbKeys::primary_only(DB_KEY),
        )
        .await
    }

    async fn witness_keyed(
        bucket: &str,
        node: &str,
        cfg: &Config,
        cache: Option<&std::path::Path>,
        db_keys: &deltaglider_proxy::config_db::ConfigDbKeys,
    ) -> (EncryptionWitness, Arc<WitnessGate>) {
        let gate = Arc::new(WitnessGate::default());
        let w = EncryptionWitness::new(
            Some(common::minio_client().await),
            bucket.to_string(),
            node.to_string(),
            std::time::Duration::from_secs(30),
            gate.clone(),
            cfg,
            cache,
            db_keys,
        )
        .with_profile_cell(
            deltaglider_proxy::coordination::if_match::ProfileCell::with(Default::default()),
        );
        (w, gate)
    }

    async fn new_bucket(prefix: &str) -> String {
        let b = common::unique_bucket(prefix);
        common::minio_client()
            .await
            .create_bucket()
            .bucket(&b)
            .send()
            .await
            .unwrap();
        b
    }

    async fn drop_bucket(bucket: &str) {
        let s3 = common::minio_client().await;
        let listed = s3.list_objects_v2().bucket(bucket).send().await.unwrap();
        for o in listed.contents() {
            s3.delete_object()
                .bucket(bucket)
                .key(o.key().unwrap())
                .send()
                .await
                .unwrap();
        }
        s3.delete_bucket().bucket(bucket).send().await.unwrap();
    }

    async fn manifest_text(bucket: &str) -> String {
        let out = common::minio_client()
            .await
            .get_object()
            .bucket(bucket)
            .key("_dgp/encryption/intent-v2.json")
            .send()
            .await
            .unwrap();
        String::from_utf8(out.body.collect().await.unwrap().to_vec()).unwrap()
    }

    /// Final review, follow-up 4: a node with a lagging PLAINTEXT config
    /// that starts while the coordination bucket does not answer (here: it
    /// is missing, which was read as "no manifest") witnessed nothing and
    /// wrote plaintext into a bucket that the others encrypt. Now a missing
    /// bucket is an error, and the node judges against the manifest that it
    /// saved at its last good sync: the bucket refuses writes.
    #[tokio::test]
    async fn a_node_that_starts_during_an_outage_judges_its_saved_manifest_minio() {
        skip_unless_minio!();
        let coord = new_bucket("enc-wlib").await;
        let data = common::unique_bucket("enc-data");
        let (enc, plain) = (cfg(&data, &aes(KB, "lib-b")), cfg(&data, "{}"));
        let (wa, _) = witness(&coord, "node-a", &enc, None).await;
        wa.sync(&enc).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (wb, _) = witness(&coord, "node-b", &plain, Some(dir.path())).await;
        wb.sync(&plain).await.unwrap();
        assert_eq!(wb.status().status, "mismatch");
        let saved = dir.path().join("encryption-witness.json");
        assert!(saved.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&saved).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        // B restarts; its coordination bucket is gone.
        drop_bucket(&coord).await;
        let (wb2, gate) = witness(&coord, "node-b", &plain, Some(dir.path())).await;
        let err = wb2
            .sync(&plain)
            .await
            .expect_err("NoSuchBucket is an error");
        assert!(err.contains("NoSuchBucket"), "{err}");
        assert_eq!(wb2.status().status, "unknown");
        assert!(
            gate.refusal("default", &data).is_some(),
            "the saved manifest still covers the bucket"
        );
    }

    /// Final review, follow-up 5: a publish that failed during an apply was
    /// never retried (a sync writes only absent entries), so the applying
    /// node refused its own change forever. The failed publish is kept and
    /// retried at the next sync.
    #[tokio::test]
    async fn a_failed_apply_publish_is_retried_at_the_next_sync_minio() {
        skip_unless_minio!();
        let coord = new_bucket("enc-wlib").await;
        let data = common::unique_bucket("enc-data");
        let (old, new) = (cfg(&data, &aes(KB, "lib-b")), cfg(&data, &aes(KC, "lib-c")));
        let (w, gate) = witness(&coord, "node-a", &old, None).await;
        w.sync(&old).await.unwrap();
        let before = manifest_text(&coord).await;
        assert!(before.contains("lib-b"), "{before}");
        // The coordination bucket goes away for the apply.
        let s3 = common::minio_client().await;
        s3.delete_object()
            .bucket(&coord)
            .key("_dgp/encryption/intent-v2.json")
            .send()
            .await
            .unwrap();
        s3.delete_bucket().bucket(&coord).send().await.unwrap();
        assert!(w.publish_changes(&old, &new, &[]).await.is_err());
        // It comes back with the old manifest.
        s3.create_bucket().bucket(&coord).send().await.unwrap();
        s3.put_object()
            .bucket(&coord)
            .key("_dgp/encryption/intent-v2.json")
            .body(ByteStream::from(before.into_bytes()))
            .send()
            .await
            .unwrap();
        w.sync(&new).await.unwrap();
        assert_eq!(w.status().status, "agree", "{:?}", w.status());
        assert!(manifest_text(&coord).await.contains("lib-c"));
        assert_eq!(gate.refusal("default", &data), None);
    }

    /// Final review, follow-up 6 (probe): the rollback of a failed create
    /// (a restoring transition) ran the apply's publish from the config
    /// with the block to the one without: it published PLAINTEXT with no
    /// confirmation. A rollback restores what the failed change published:
    /// a new entry is removed, a replaced one is put back.
    #[tokio::test]
    async fn a_rollback_restores_what_the_failed_change_published_minio() {
        skip_unless_minio!();
        let coord = new_bucket("enc-wlib").await;
        let data = common::unique_bucket("enc-data");
        let (without, with_block) = (cfg(&data, "{}"), cfg(&data, &aes(KB, "lib-b")));
        let (w, _) = witness(&coord, "node-a", &without, None).await;
        w.sync(&without).await.unwrap();
        w.publish_changes(&without, &with_block, &[]).await.unwrap();
        assert!(manifest_text(&coord).await.contains("lib-b"));
        w.restore_last_publish(&without).await.unwrap();
        let after = manifest_text(&coord).await;
        let v: serde_json::Value = serde_json::from_str(&after).unwrap();
        assert_eq!(
            v["storages"]["default"][data.as_str()]["removed"],
            true,
            "a signed tombstone replaces the new entry: {after}"
        );
        assert_eq!(w.status().status, "agree");
        // A replaced entry is put back.
        let rotated = cfg(&data, &aes(KC, "lib-c"));
        w.publish_changes(&without, &with_block, &[]).await.unwrap();
        w.publish_changes(&with_block, &rotated, &[]).await.unwrap();
        assert!(manifest_text(&coord).await.contains("lib-c"));
        w.restore_last_publish(&with_block).await.unwrap();
        let after = manifest_text(&coord).await;
        assert!(
            after.contains("lib-b") && !after.contains("lib-c"),
            "{after}"
        );
    }

    async fn put_manifest(bucket: &str, key: &str, body: String) {
        common::minio_client()
            .await
            .put_object()
            .bucket(bucket)
            .key(key)
            .body(ByteStream::from(body.into_bytes()))
            .send()
            .await
            .unwrap();
    }

    async fn manifest_exists(bucket: &str) -> bool {
        common::minio_client()
            .await
            .head_object()
            .bucket(bucket)
            .key("_dgp/encryption/intent-v2.json")
            .send()
            .await
            .is_ok()
    }

    /// Issue #129: a raw edit of an entry (anyone who can write the
    /// coordination bucket can make it) makes both nodes refuse writes, with
    /// the reason; the text of the edit is shown nowhere; `witness publish`
    /// heals both.
    #[tokio::test]
    async fn an_edited_entry_makes_both_nodes_refuse_and_publish_heals_minio() {
        skip_unless_minio!();
        let coord = new_bucket("enc-wmac").await;
        let data = common::unique_bucket("enc-data");
        let enc = cfg(&data, &aes(KB, "lib-b"));
        let (a, gate_a) = witness(&coord, "node-a", &enc, None).await;
        let (b, gate_b) = witness(&coord, "node-b", &enc, None).await;
        a.sync(&enc).await.unwrap();
        b.sync(&enc).await.unwrap();
        assert_eq!((a.status().status, b.status().status), ("agree", "agree"));
        // The edit: another key id, the MAC of the old entry stays.
        let edited = manifest_text(&coord).await.replace("lib-b", "FORGED-ID");
        put_manifest(&coord, "_dgp/encryption/intent-v2.json", edited).await;
        for (w, gate) in [(&a, &gate_a), (&b, &gate_b)] {
            w.sync(&enc).await.unwrap();
            let st = w.status();
            assert_eq!(st.status, "mismatch", "{st:?}");
            let shown = serde_json::to_string(&st).unwrap();
            assert!(
                shown.contains("unauthenticated") && !shown.contains("FORGED"),
                "{shown}"
            );
            assert!(gate.refusal("default", &data).is_some());
        }
        // Healed by an operator publish on A; B follows at its next sync.
        let headers = axum::http::HeaderMap::new();
        a.publish_subjects(&enc, std::slice::from_ref(&data), &[], &headers)
            .await
            .unwrap();
        assert_eq!(a.status().status, "agree", "{:?}", a.status());
        b.sync(&enc).await.unwrap();
        assert_eq!(b.status().status, "agree", "{:?}", b.status());
        assert_eq!(gate_b.refusal("default", &data), None);
        assert!(manifest_text(&coord).await.contains("lib-b"));
    }

    /// Issue #129: a deleted manifest is refused, not seeded over; a publish
    /// writes it again.
    #[tokio::test]
    async fn a_deleted_manifest_is_refused_not_seeded_minio() {
        skip_unless_minio!();
        let coord = new_bucket("enc-wmac").await;
        let data = common::unique_bucket("enc-data");
        let enc = cfg(&data, &aes(KB, "lib-b"));
        let (a, gate) = witness(&coord, "node-a", &enc, None).await;
        a.sync(&enc).await.unwrap();
        assert!(manifest_exists(&coord).await);
        common::minio_client()
            .await
            .delete_object()
            .bucket(&coord)
            .key("_dgp/encryption/intent-v2.json")
            .send()
            .await
            .unwrap();
        a.sync(&enc).await.unwrap();
        let st = a.status();
        assert_eq!(st.status, "mismatch", "{st:?}");
        assert!(
            serde_json::to_string(&st).unwrap().contains("rolled_back"),
            "{st:?}"
        );
        assert!(gate.refusal("default", &data).is_some());
        assert!(!manifest_exists(&coord).await, "nothing seeded over it");
        let headers = axum::http::HeaderMap::new();
        a.publish_subjects(&enc, std::slice::from_ref(&data), &[], &headers)
            .await
            .unwrap();
        assert!(manifest_exists(&coord).await);
        assert_eq!(a.status().status, "agree");
        assert_eq!(gate.refusal("default", &data), None);
    }

    /// Issue #129: the witness has no v1 import. A planted v1 object with a
    /// far-future entry, and a deleted v2 object, never make a node sign the
    /// planted content: a floored node stays refused, a node with no cache
    /// seeds its own config.
    #[tokio::test]
    async fn a_planted_v1_object_is_never_signed_minio() {
        skip_unless_minio!();
        let coord = new_bucket("enc-wmac").await;
        let data = common::unique_bucket("enc-data");
        let enc = cfg(&data, &aes(KB, "lib-b"));
        let cache = tempfile::tempdir().unwrap();
        let (a, gate_a) = witness(&coord, "node-a", &enc, Some(cache.path())).await;
        a.sync(&enc).await.unwrap();
        assert_eq!(a.status().status, "agree", "{:?}", a.status());
        let planted = serde_json::json!({"version": 1, "storages": {"default": {data.as_str(): {
            "mode": "none", "set_by": "attacker", "set_at": 4_000_000_000_000_000_i64}}}})
        .to_string();
        put_manifest(&coord, "_dgp/encryption/intent.json", planted).await;
        common::minio_client()
            .await
            .delete_object()
            .bucket(&coord)
            .key("_dgp/encryption/intent-v2.json")
            .send()
            .await
            .unwrap();
        // The floored node: refused, nothing written.
        a.sync(&enc).await.unwrap();
        let st = a.status();
        assert!(
            st.status == "mismatch" && serde_json::to_string(&st).unwrap().contains("rolled_back"),
            "{st:?}"
        );
        assert!(gate_a.refusal("default", &data).is_some());
        assert!(!manifest_exists(&coord).await, "no import of v1");
        // A node with no cache: seeds its own config, never the planted one.
        let (c, _) = witness(&coord, "node-c", &enc, None).await;
        c.sync(&enc).await.unwrap();
        let text = manifest_text(&coord).await;
        assert!(
            !text.contains("attacker") && text.contains("lib-b"),
            "{text}"
        );
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        let set_at = v["storages"]["default"][data.as_str()]["set_at"]
            .as_i64()
            .unwrap();
        assert!(
            set_at < 10_000_000_000_000,
            "the counter follows the clock: {set_at}"
        );
        assert_eq!(c.status().status, "agree", "{:?}", c.status());
    }

    /// Issue #129: a rotation. An entry that the old key signed is verified
    /// by the node with both keys, signed again for the new key (the status
    /// counts down), and verified by a node that has the new key only; a
    /// node with the old key only still verifies what the rotated node
    /// wrote.
    #[tokio::test]
    async fn previous_key_entries_are_resigned_minio() {
        skip_unless_minio!();
        use deltaglider_proxy::config_db::{ConfigDbKeys, FallbackKind};
        const NEW_KEY: &str = "witness-new-db-key-of-the-tests-0123456789abcdef";
        let coord = new_bucket("enc-wmac").await;
        let data = common::unique_bucket("enc-data");
        let enc = cfg(&data, &aes(KB, "lib-b"));
        let old = ConfigDbKeys::primary_only(DB_KEY);
        let rotated =
            ConfigDbKeys::primary_only(NEW_KEY).with_fallback(FallbackKind::PreviousKey, DB_KEY);
        let new_only = ConfigDbKeys::primary_only(NEW_KEY);
        let (a_old, _) = witness_keyed(&coord, "node-old", &enc, None, &old).await;
        a_old.sync(&enc).await.unwrap();
        let (r, _) = witness_keyed(&coord, "node-rot", &enc, None, &rotated).await;
        r.sync(&enc).await.unwrap();
        let st = r.status();
        assert_eq!((st.status, st.previous_key_entries), ("agree", 0), "{st:?}");
        let v: serde_json::Value = serde_json::from_str(&manifest_text(&coord).await).unwrap();
        assert_eq!(
            v["storages"]["default"][data.as_str()]["macs"]
                .as_object()
                .unwrap()
                .len(),
            2,
            "a MAC of each key: {v}"
        );
        let (n, _) = witness_keyed(&coord, "node-new", &enc, None, &new_only).await;
        n.sync(&enc).await.unwrap();
        assert_eq!(n.status().status, "agree", "{:?}", n.status());
        a_old.sync(&enc).await.unwrap();
        assert_eq!(a_old.status().status, "agree", "{:?}", a_old.status());
    }
}

/// Issue #130: in a proxy-encrypted S3 bucket with `opaque_etag: true`, every
/// write surface (small PUT, delta pair, multipart, CopyObject, form POST) and
/// every read/list surface (HEAD, GET, range GET, ListObjectsV2, ListObjects
/// V1) report the same stored ETag; conditional requests work with it; the
/// ETag is not the plaintext MD5 and no response header holds the plaintext
/// MD5 hex.
#[tokio::test]
async fn opaque_etag_is_one_value_everywhere() {
    skip_unless_minio!();
    use aws_sdk_s3::primitives::ByteStream;
    use md5::{Digest, Md5};

    let bucket = common::unique_bucket("opaque-etag");
    let backend_enc = format!(
        "{{ mode: aes256-gcm-proxy, key: \"{KA}\", key_id: opaque-2026, opaque_etag: true }}"
    );
    let buckets_yaml = format!("    {bucket}: {{ backend: local-disk, max_delta_ratio: 0.95 }}\n");
    let env = spawn(
        Shape::NamedMinio,
        Some(&backend_enc),
        &buckets_yaml,
        "",
        &bucket,
    )
    .await;
    let s3 = env.server.s3_client().await;

    let md5_hex = |data: &[u8]| hex::encode(Md5::digest(data));
    let quote = |s: &str| format!("\"{}\"", s.trim_matches('"'));

    // 1. Small passthrough PUT.
    let plain_body = b"opaque etag passthrough payload 1234567890".to_vec();
    let put_plain = s3
        .put_object()
        .bucket(&bucket)
        .key("plain.txt")
        .body(ByteStream::from(plain_body.clone()))
        .send()
        .await
        .expect("PUT plain.txt");
    let plain_etag = quote(put_plain.e_tag().expect("PUT ETag"));

    // 2. Delta pair (v1 reference + v2 delta).
    let v1_body = common::generate_binary(100_000, 77);
    let v2_body = common::mutate_binary(&v1_body, 0.05);
    let put_v1 = s3
        .put_object()
        .bucket(&bucket)
        .key("rel/v1.zip")
        .body(ByteStream::from(v1_body.clone()))
        .send()
        .await
        .expect("PUT v1");
    let v1_etag = quote(put_v1.e_tag().expect("PUT v1 ETag"));
    let put_v2 = s3
        .put_object()
        .bucket(&bucket)
        .key("rel/v2.zip")
        .body(ByteStream::from(v2_body.clone()))
        .send()
        .await
        .expect("PUT v2");
    let v2_etag = quote(put_v2.e_tag().expect("PUT v2 ETag"));

    // 3. Multipart upload (2 parts).
    let part1 = vec![0x41u8; 64 * 1024];
    let part2 = vec![0x42u8; 32 * 1024];
    let mut multi_body = Vec::with_capacity(part1.len() + part2.len());
    multi_body.extend_from_slice(&part1);
    multi_body.extend_from_slice(&part2);
    let create = s3
        .create_multipart_upload()
        .bucket(&bucket)
        .key("multi.bin")
        .send()
        .await
        .expect("CreateMultipartUpload");
    let upload_id = create.upload_id().expect("upload_id").to_string();
    let up1 = s3
        .upload_part()
        .bucket(&bucket)
        .key("multi.bin")
        .upload_id(&upload_id)
        .part_number(1)
        .body(ByteStream::from(part1.clone()))
        .send()
        .await
        .expect("UploadPart 1");
    let up2 = s3
        .upload_part()
        .bucket(&bucket)
        .key("multi.bin")
        .upload_id(&upload_id)
        .part_number(2)
        .body(ByteStream::from(part2.clone()))
        .send()
        .await
        .expect("UploadPart 2");
    let complete = s3
        .complete_multipart_upload()
        .bucket(&bucket)
        .key("multi.bin")
        .upload_id(&upload_id)
        .multipart_upload(
            aws_sdk_s3::types::CompletedMultipartUpload::builder()
                .parts(
                    aws_sdk_s3::types::CompletedPart::builder()
                        .part_number(1)
                        .set_e_tag(up1.e_tag)
                        .build(),
                )
                .parts(
                    aws_sdk_s3::types::CompletedPart::builder()
                        .part_number(2)
                        .set_e_tag(up2.e_tag)
                        .build(),
                )
                .build(),
        )
        .send()
        .await
        .expect("CompleteMultipartUpload");
    let multi_etag = quote(complete.e_tag().expect("Complete ETag"));

    // 4. CopyObject (passthrough copy + delta copy).
    let copy_plain = s3
        .copy_object()
        .bucket(&bucket)
        .key("copy-plain.txt")
        .copy_source(format!("{bucket}/plain.txt"))
        .copy_source_if_match(&plain_etag)
        .send()
        .await
        .expect("CopyObject plain with copy-source-if-match");
    let copy_plain_etag = quote(
        copy_plain
            .copy_object_result()
            .and_then(|r| r.e_tag())
            .expect("CopyObject ETag"),
    );
    let copy_delta = s3
        .copy_object()
        .bucket(&bucket)
        .key("rel/copy-v2.zip")
        .copy_source(format!("{bucket}/rel/v2.zip"))
        .copy_source_if_match(&v2_etag)
        .send()
        .await
        .expect("CopyObject delta with copy-source-if-match");
    let copy_delta_etag = quote(
        copy_delta
            .copy_object_result()
            .and_then(|r| r.e_tag())
            .expect("CopyObject delta ETag"),
    );

    // 5. Browser form POST (`post/x.txt` with body b"hi").
    let form_resp = common::signed_form_post(&env.server.endpoint(), &bucket, AUTH)
        .send()
        .await
        .expect("form POST");
    assert_eq!(form_resp.status(), 204);
    let form_etag = quote(
        form_resp
            .headers()
            .get("etag")
            .expect("form POST ETag")
            .to_str()
            .unwrap(),
    );
    let form_body = b"hi".to_vec();

    // Wait briefly for the delta listing token background write to land.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    // Collect ListObjectsV2 and ListObjects V1 once.
    let v2_list = s3
        .list_objects_v2()
        .bucket(&bucket)
        .send()
        .await
        .expect("ListObjectsV2");
    let v1_list = s3
        .list_objects()
        .bucket(&bucket)
        .send()
        .await
        .expect("ListObjects V1");

    let cases: Vec<(&str, &str, &[u8])> = vec![
        ("plain.txt", &plain_etag, &plain_body),
        ("rel/v1.zip", &v1_etag, &v1_body),
        ("rel/v2.zip", &v2_etag, &v2_body),
        ("multi.bin", &multi_etag, &multi_body),
        ("copy-plain.txt", &copy_plain_etag, &plain_body),
        ("rel/copy-v2.zip", &copy_delta_etag, &v2_body),
        ("post/x.txt", &form_etag, &form_body),
    ];

    for (key, write_etag, expected_body) in &cases {
        let plain_md5 = md5_hex(expected_body);
        assert_ne!(
            write_etag.trim_matches('"'),
            plain_md5,
            "{key}: ETag must not equal plaintext MD5"
        );

        // HEAD: ETag matches, Content-Length == plaintext len, no header leaks plaintext MD5.
        let head_http = env
            .server
            .http()
            .head(format!("{}/{bucket}/{key}", env.server.endpoint()))
            .send()
            .await
            .expect("HTTP HEAD");
        assert_eq!(head_http.status(), 200, "{key}: HEAD status");
        assert_eq!(
            quote(head_http.headers().get("etag").unwrap().to_str().unwrap()),
            *write_etag,
            "{key}: HEAD ETag != write ETag"
        );
        assert_eq!(
            head_http
                .headers()
                .get("content-length")
                .unwrap()
                .to_str()
                .unwrap()
                .parse::<usize>()
                .unwrap(),
            expected_body.len(),
            "{key}: HEAD Content-Length"
        );
        for (hname, hval) in head_http.headers() {
            let text = hval.to_str().unwrap_or("");
            assert!(
                !text.contains(&plain_md5),
                "{key}: HEAD header {hname} leaked plaintext MD5: {text}"
            );
        }

        // GET: ETag matches, body == plaintext, no header leaks plaintext MD5.
        let get_http = env
            .server
            .http()
            .get(format!("{}/{bucket}/{key}", env.server.endpoint()))
            .send()
            .await
            .expect("HTTP GET");
        assert_eq!(get_http.status(), 200, "{key}: GET status");
        assert_eq!(
            quote(get_http.headers().get("etag").unwrap().to_str().unwrap()),
            *write_etag,
            "{key}: GET ETag != write ETag"
        );
        for (hname, hval) in get_http.headers() {
            let text = hval.to_str().unwrap_or("");
            assert!(
                !text.contains(&plain_md5),
                "{key}: GET header {hname} leaked plaintext MD5: {text}"
            );
        }
        let got_body = get_http.bytes().await.unwrap();
        assert_eq!(got_body.as_ref(), *expected_body, "{key}: GET body");

        // Range GET: ETag matches, slice == expected slice.
        let end = expected_body.len().min(16) - 1;
        let range_get = s3
            .get_object()
            .bucket(&bucket)
            .key(*key)
            .range(format!("bytes=0-{end}"))
            .send()
            .await
            .expect("Range GET");
        assert_eq!(
            quote(range_get.e_tag().expect("Range GET ETag")),
            *write_etag,
            "{key}: Range GET ETag != write ETag"
        );
        let range_bytes = range_get.body.collect().await.unwrap().into_bytes();
        assert_eq!(
            range_bytes.as_ref(),
            &expected_body[..=end],
            "{key}: Range body"
        );

        // ListObjectsV2 and ListObjects V1: ETag and size match.
        let obj_v2 = v2_list
            .contents()
            .iter()
            .find(|o| o.key() == Some(*key))
            .unwrap_or_else(|| panic!("{key} missing from ListObjectsV2"));
        assert_eq!(
            quote(obj_v2.e_tag().unwrap()),
            *write_etag,
            "{key}: ListObjectsV2 ETag != write ETag"
        );
        assert_eq!(
            obj_v2.size(),
            Some(expected_body.len() as i64),
            "{key}: ListObjectsV2 size"
        );

        let obj_v1 = v1_list
            .contents()
            .iter()
            .find(|o| o.key() == Some(*key))
            .unwrap_or_else(|| panic!("{key} missing from ListObjects V1"));
        assert_eq!(
            quote(obj_v1.e_tag().unwrap()),
            *write_etag,
            "{key}: ListObjects V1 ETag != write ETag"
        );
        assert_eq!(
            obj_v1.size(),
            Some(expected_body.len() as i64),
            "{key}: ListObjects V1 size"
        );

        // Conditional GET: If-Match passes (200), If-None-Match gives 304.
        let if_match_ok = env
            .server
            .http()
            .get(format!("{}/{bucket}/{key}", env.server.endpoint()))
            .header("If-Match", *write_etag)
            .send()
            .await
            .expect("If-Match GET");
        assert_eq!(if_match_ok.status(), 200, "{key}: If-Match GET");

        let if_none_match = env
            .server
            .http()
            .get(format!("{}/{bucket}/{key}", env.server.endpoint()))
            .header("If-None-Match", *write_etag)
            .send()
            .await
            .expect("If-None-Match GET");
        assert_eq!(
            if_none_match.status(),
            304,
            "{key}: If-None-Match GET -> 304"
        );
    }

    // Conditional PUT with If-Match passes and yields a new opaque ETag.
    let updated = b"updated plain content".to_vec();
    let cond_put = s3
        .put_object()
        .bucket(&bucket)
        .key("plain.txt")
        .if_match(&plain_etag)
        .body(ByteStream::from(updated.clone()))
        .send()
        .await
        .expect("If-Match PUT");
    let new_etag = quote(cond_put.e_tag().expect("updated PUT ETag"));
    assert_ne!(new_etag, plain_etag);
    assert_ne!(new_etag.trim_matches('"'), md5_hex(&updated));
    // Stale If-Match PUT gets 412.
    let stale = s3
        .put_object()
        .bucket(&bucket)
        .key("plain.txt")
        .if_match(&plain_etag)
        .body(ByteStream::from(b"stale".to_vec()))
        .send()
        .await;
    assert!(stale.is_err(), "stale If-Match PUT must fail with 412");
}

/// One response as text: status, headers and body (a body only where the
/// caller asks for it, because a GET body is the plaintext itself).
async fn response_text(resp: reqwest::Response, with_body: bool) -> String {
    let mut out = format!("{}\n", resp.status());
    for (name, value) in resp.headers() {
        out.push_str(&format!("{name}: {}\n", value.to_str().unwrap_or("")));
    }
    if with_body {
        out.push_str(&String::from_utf8_lossy(&resp.bytes().await.unwrap()));
    }
    out.to_lowercase()
}

/// Issue #130: with `opaque_etag: true`, no response of any surface (write
/// answers, HEAD, GET, range GET, every LIST shape, copy, Complete, form
/// POST) holds a hash of a plaintext: the MD5, the SHA-256, the SHA-256 of a
/// delta reference or the composite ETag of a multipart upload.
#[tokio::test]
async fn opaque_etag_shows_no_plaintext_hash_on_any_surface() {
    skip_unless_minio!();
    use aws_sdk_s3::primitives::ByteStream;
    use md5::{Digest, Md5};
    use sha2::Sha256;

    let bucket = common::unique_bucket("opaque-hash");
    let backend_enc = format!(
        "{{ mode: aes256-gcm-proxy, key: \"{KA}\", key_id: opaque-2026, opaque_etag: true }}"
    );
    let buckets_yaml = format!("    {bucket}: {{ backend: local-disk, max_delta_ratio: 0.95 }}\n");
    let env = spawn(
        Shape::NamedMinio,
        Some(&backend_enc),
        &buckets_yaml,
        "",
        &bucket,
    )
    .await;
    let s3 = env.server.s3_client().await;
    let http = env.server.http();
    let ep = env.server.endpoint();
    let url = |key: &str| format!("{ep}/{bucket}/{key}");
    let md5_hex = |d: &[u8]| hex::encode(Md5::digest(d));
    let sha_hex = |d: &[u8]| hex::encode(Sha256::digest(d));

    let plain = b"opaque hash walk passthrough payload".to_vec();
    let v1 = common::generate_binary(100_000, 91);
    let v2 = common::mutate_binary(&v1, 0.05);
    let part1 = vec![0x41u8; 64 * 1024];
    let part2 = vec![0x42u8; 32 * 1024];
    let multi: Vec<u8> = [part1.clone(), part2.clone()].concat();
    let form = b"hi".to_vec();
    let mut hashes: Vec<String> = Vec::new();
    for body in [&plain, &v1, &v2, &multi, &form] {
        hashes.push(md5_hex(body));
        hashes.push(sha_hex(body));
    }
    // The composite ETag of the multipart upload.
    let mut parts_md5 = Md5::digest(&part1).to_vec();
    parts_md5.extend_from_slice(&Md5::digest(&part2));
    hashes.push(format!("{}-2", md5_hex(&parts_md5)));

    let mut surfaces: Vec<(String, String)> = Vec::new();

    // Writes: PutObject (passthrough, reference, delta), copies.
    for (key, body) in [
        ("plain.txt", &plain),
        ("rel/v1.zip", &v1),
        ("rel/v2.zip", &v2),
    ] {
        let resp = http
            .put(url(key))
            .body(body.clone())
            .send()
            .await
            .expect("PUT");
        assert!(resp.status().is_success(), "{key}: {}", resp.status());
        surfaces.push((format!("PUT {key}"), response_text(resp, true).await));
    }
    for (from, to) in [
        ("plain.txt", "copy-plain.txt"),
        ("rel/v2.zip", "rel/copy-v2.zip"),
    ] {
        let resp = http
            .put(url(to))
            .header("x-amz-copy-source", format!("/{bucket}/{from}"))
            .send()
            .await
            .expect("copy");
        assert!(resp.status().is_success(), "copy {from}: {}", resp.status());
        surfaces.push((format!("COPY {from}"), response_text(resp, true).await));
    }

    // Multipart: parts through the SDK, Complete by hand to read its answer.
    let create = s3
        .create_multipart_upload()
        .bucket(&bucket)
        .key("multi.bin")
        .send()
        .await
        .expect("CreateMultipartUpload");
    let upload_id = create.upload_id().unwrap().to_string();
    let mut etags = Vec::new();
    for (n, part) in [(1, &part1), (2, &part2)] {
        let up = s3
            .upload_part()
            .bucket(&bucket)
            .key("multi.bin")
            .upload_id(&upload_id)
            .part_number(n)
            .body(ByteStream::from(part.clone()))
            .send()
            .await
            .expect("UploadPart");
        etags.push(up.e_tag().unwrap().to_string());
    }
    let xml = format!(
        "<CompleteMultipartUpload><Part><PartNumber>1</PartNumber><ETag>{}</ETag></Part>\
         <Part><PartNumber>2</PartNumber><ETag>{}</ETag></Part></CompleteMultipartUpload>",
        etags[0], etags[1]
    );
    let resp = http
        .post(format!("{}?uploadId={upload_id}", url("multi.bin")))
        .body(xml)
        .send()
        .await
        .expect("Complete");
    assert!(resp.status().is_success(), "Complete: {}", resp.status());
    surfaces.push(("COMPLETE multi.bin".into(), response_text(resp, true).await));

    // Form POST.
    let resp = common::signed_form_post(&ep, &bucket, AUTH)
        .send()
        .await
        .expect("form POST");
    assert_eq!(resp.status(), 204);
    surfaces.push(("FORM POST".into(), response_text(resp, true).await));

    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    // Reads: HEAD, GET and range GET of every object.
    let keys = [
        "plain.txt",
        "rel/v1.zip",
        "rel/v2.zip",
        "multi.bin",
        "copy-plain.txt",
        "rel/copy-v2.zip",
        "post/x.txt",
    ];
    for key in keys {
        let head = http.head(url(key)).send().await.expect("HEAD");
        assert_eq!(head.status(), 200, "HEAD {key}");
        surfaces.push((format!("HEAD {key}"), response_text(head, false).await));
        let get = http.get(url(key)).send().await.expect("GET");
        assert_eq!(get.status(), 200, "GET {key}");
        surfaces.push((format!("GET {key}"), response_text(get, false).await));
        let range = http
            .get(url(key))
            .header("range", "bytes=0-1")
            .send()
            .await
            .expect("range GET");
        assert_eq!(range.status(), 206, "range {key}");
        surfaces.push((format!("RANGE {key}"), response_text(range, false).await));
    }
    // Every LIST shape, with and without the metadata extension.
    for (name, query) in [
        ("LIST v2", "list-type=2"),
        ("LIST v2 metadata", "list-type=2&metadata=true"),
        ("LIST v1", ""),
        ("LIST v1 metadata", "metadata=true"),
        ("LIST delimiter", "list-type=2&delimiter=%2F"),
    ] {
        let resp = http
            .get(format!("{ep}/{bucket}?{query}"))
            .send()
            .await
            .expect("LIST");
        assert!(resp.status().is_success(), "{name}: {}", resp.status());
        surfaces.push((name.to_string(), response_text(resp, true).await));
    }

    // The walk reached every surface, and sees a hash when there is one.
    assert!(surfaces.len() >= 3 * keys.len() + 5, "{}", surfaces.len());
    assert!(
        surfaces
            .iter()
            .any(|(n, t)| n == "LIST v2" && t.contains("<etag>")),
        "the LIST names an ETag"
    );
    for (name, text) in &surfaces {
        for hash in &hashes {
            assert!(
                !text.contains(hash.as_str()),
                "{name} shows the plaintext hash {hash}:\n{text}"
            );
        }
    }
}

/// F6: a bucket that loses its backend pin is judged at the backend that serves its stored
/// objects, not at a new default that holds its key.
#[tokio::test]
async fn the_key_gate_judges_an_unpinned_bucket_at_the_backend_that_serves_it() {
    let env = spawn(
        Shape::Single,
        None,
        &format!(
            "    releases: {{ encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: releases-b }} }}\n"
        ),
        "",
        "releases",
    )
    .await;
    env.put("releases", "photo.jpg", b"body").await;
    let Store::Fs(root) = &env.store else {
        unreachable!("Single")
    };
    let dr = root.with_extension("dr");
    std::fs::create_dir_all(&dr).unwrap();
    let patch = json!({
        "default_backend": "aws-dr",
        "backends": [
            { "name": "default", "type": "filesystem", "path": root },
            { "name": "aws-dr", "type": "filesystem", "path": dr, "encryption":
                { "mode": "aes256-gcm-proxy", "key": KB, "key_id": "releases-b" } },
        ],
        "buckets": { "releases": null },
    });
    let (code, v) = env
        .storage_patch_with(patch, &[("X-DGP-Confirm-Encryption-Downgrade", "releases")])
        .await;
    let error = v["error"].as_str().unwrap_or("");
    assert!(
        code == 422
            && error.contains("'releases-b'")
            && error.contains("served from backend 'default'"),
        "{code} {v}"
    );
    // Nothing changed: the object still reads.
    assert_eq!(env.get("releases", "photo.jpg").await, b"body");
}
