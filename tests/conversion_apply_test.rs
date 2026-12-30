// SPDX-License-Identifier: BUSL-1.1

//! An apply that makes buckets with objects encrypt starts their
//! conversion (`docs/plan/encryption-conversion-marker.md`, section 4,
//! P5), through the real admin API: the window opens before the config
//! commits, the job is queued after it, and the response names both. An
//! empty bucket starts nothing; an active job refuses the apply and
//! leaves no marker; a failed open removes the markers the apply wrote;
//! a marker that is there is reused; the removed read-policy field fails
//! every apply with an error that says what to do.

use crate::common;

use common::TestServer;
use deltaglider_proxy::storage::encrypting::conversion::MarkerState;
use deltaglider_proxy::storage::{EncryptingBackend, EncryptionConfig, EncryptionKey, WitnessGate};
use serde_json::{json, Value};
use std::sync::Arc;

const KEY: &str = "4a4b4c4d4e4f505152535455565758595a5b5c5d5e5f60616263646566676869";
const KEY_ID: &str = "apply-conv-1";
const BODY: &[u8] = b"APPLY_CONVERSION_HISTORY_0123456789";

struct Env {
    server: TestServer,
    admin: reqwest::Client,
}

fn aes() -> Value {
    json!({ "mode": "aes256-gcm-proxy", "key": KEY, "key_id": KEY_ID })
}

impl Env {
    async fn new(bucket: &str, env: &[(&str, &str)]) -> Self {
        let mut b = TestServer::builder().bucket(bucket);
        for (k, v) in env {
            b = b.env(k, v);
        }
        let server = b.build().await;
        let admin = common::admin_http_client(&server.endpoint()).await;
        Self { server, admin }
    }

    async fn minio(bucket: &str) -> Self {
        let server = TestServer::builder()
            .bucket(bucket)
            .s3_endpoint(&common::minio_endpoint_url())
            .build()
            .await;
        let admin = common::admin_http_client(&server.endpoint()).await;
        Self { server, admin }
    }

    async fn create(&self, bucket: &str) {
        self.server
            .s3_client()
            .await
            .create_bucket()
            .bucket(bucket)
            .send()
            .await
            .unwrap();
    }

    async fn put(&self, bucket: &str, key: &str) {
        let r = self
            .server
            .http()
            .put(format!("{}/{bucket}/{key}", self.server.endpoint()))
            .body(BODY.to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 200, "PUT {bucket}/{key}");
    }

    async fn get(&self, bucket: &str, key: &str) -> (u16, Vec<u8>) {
        let r = self
            .server
            .http()
            .get(format!("{}/{bucket}/{key}", self.server.endpoint()))
            .send()
            .await
            .unwrap();
        (r.status().as_u16(), r.bytes().await.unwrap().to_vec())
    }

    /// The storage section PUT (`validate`: its dry run).
    async fn storage(&self, body: Value, validate: bool) -> (u16, Value) {
        let url = format!(
            "{}/_/api/admin/config/section/storage{}",
            self.server.endpoint(),
            if validate { "/validate" } else { "" }
        );
        let req = if validate {
            self.admin.post(url)
        } else {
            self.admin.put(url)
        };
        let resp = req.json(&body).send().await.unwrap();
        let code = resp.status().as_u16();
        (code, resp.json().await.unwrap_or_default())
    }

    async fn encrypt(&self, validate: bool) -> (u16, Value) {
        let ep = self.server.endpoint();
        let body = common::default_encryption_patch(&self.admin, &ep, aes()).await;
        self.storage(body, validate).await
    }

    fn marker_file(&self, bucket: &str) -> std::path::PathBuf {
        self.server
            .data_dir()
            .expect("filesystem")
            .join(bucket)
            .join(".dg-conversion")
    }

    /// An encrypting wrapper on the proxy's storage, keyed like the
    /// config the tests apply.
    async fn node(&self) -> EncryptingBackend<deltaglider_proxy::storage::FilesystemBackend> {
        let mut enc = EncryptionConfig::default();
        enc.key = Some(EncryptionKey::from_hex(KEY).unwrap());
        enc.key_id = Some(KEY_ID.into());
        EncryptingBackend::new(
            deltaglider_proxy::storage::FilesystemBackend::new(
                self.server.data_dir().unwrap().to_path_buf(),
            )
            .await
            .unwrap(),
            Arc::new(arc_swap::ArcSwap::new(Arc::new(enc))),
        )
        .with_witness("default", Arc::new(WitnessGate::default()))
    }

    async fn buckets(&self) -> Value {
        self.admin
            .get(format!("{}/_/api/admin/buckets", self.server.endpoint()))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    async fn conversion_of(&self, bucket: &str) -> Value {
        let v = self.buckets().await;
        v["buckets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["name"] == bucket)
            .map(|b| b["effective_encryption"]["conversion"].clone())
            .unwrap_or_else(|| panic!("no bucket {bucket}: {v}"))
    }

    async fn wait_done(&self, bucket: &str) {
        for _ in 0..1200 {
            let v: Value = self
                .admin
                .get(format!(
                    "{}/_/api/admin/jobs/bucket/{bucket}",
                    self.server.endpoint()
                ))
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
        panic!("the job on {bucket} did not finish");
    }

    async fn job(&self, id: i64) -> Value {
        let v: Value = self
            .admin
            .get(format!("{}/_/api/admin/jobs", self.server.endpoint()))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        v["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|j| j["id"] == format!("maintenance:{id}"))
            .cloned()
            .unwrap_or_else(|| panic!("job {id}: {v}"))
    }

    /// Is the stored blob of `key` plaintext?
    fn plaintext(&self, bucket: &str, key: &str) -> bool {
        let path = self
            .server
            .data_dir()
            .unwrap()
            .join(bucket)
            .join("deltaspaces")
            .join(key);
        std::fs::read(path)
            .unwrap()
            .windows(BODY.len())
            .any(|w| w == BODY)
    }
}

const STALL: (&str, &str) = ("DGP_TEST_MAINTENANCE_OBJECT_STALL_MS", "300");

/// A bucket with objects: the validate counts them; the apply opens the
/// window, queues the job and names both; clients read the history
/// while the job runs; the bucket list shows the conversion with the
/// job; the job converts everything and closes the window. An empty
/// bucket next to it starts nothing.
#[tokio::test]
async fn an_apply_opens_the_window_and_queues_the_job_of_a_bucket_with_objects() {
    const N: usize = 24;
    let env = Env::new("applyconv", &[STALL]).await;
    env.create("applyempty").await;
    for i in 0..N {
        env.put("applyconv", &format!("h-{i:02}.txt")).await;
    }

    let (code, v) = env.encrypt(true).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(
        v["conversion_preview"],
        json!([{ "bucket": "applyconv", "objects": N, "more": false, "versioned": false }]),
        "{v}"
    );
    assert!(
        !env.marker_file("applyconv").exists(),
        "a validate opens nothing"
    );

    let (code, v) = env.encrypt(false).await;
    assert_eq!(code, 200, "{v}");
    let conv = v["conversions"].as_array().expect("conversions");
    assert_eq!(conv.len(), 1, "the empty bucket starts nothing: {v}");
    assert_eq!(conv[0]["bucket"], "applyconv");
    assert_eq!(conv[0]["reused"], false);
    let job_id = conv[0]["job_id"].as_i64().expect("a job id");
    let run = conv[0]["run"].as_str().unwrap().to_string();
    assert_eq!(run.len(), 32);
    assert!(!env.marker_file("applyempty").exists());

    // While the job runs: the history reads, and the bucket list shows the
    // open window with this node's job.
    let view = env.conversion_of("applyconv").await;
    assert_eq!(view["open"], true, "{view}");
    assert_eq!(view["run"], run.as_str(), "{view}");
    assert_eq!(view["job_on_this_node"]["id"], job_id, "{view}");
    assert!(
        view["deadline"].as_i64() > view["cutoff"].as_i64(),
        "{view}"
    );
    assert_eq!(env.get("applyconv", "h-00.txt").await, (200, BODY.to_vec()));
    assert!(env.conversion_of("applyempty").await.is_null());

    env.wait_done("applyconv").await;
    assert_eq!(env.job(job_id).await["status"], "completed");
    for i in 0..N {
        let key = format!("h-{i:02}.txt");
        assert!(!env.plaintext("applyconv", &key), "{key} is converted");
        assert_eq!(env.get("applyconv", &key).await, (200, BODY.to_vec()));
    }
    assert_eq!(
        env.node()
            .await
            .conversion_status("applyconv")
            .await
            .unwrap(),
        MarkerState::Absent,
        "the job closed the window"
    );
    assert!(env.conversion_of("applyconv").await.is_null());
}

/// A job that holds the bucket (here a metadata backfill) refuses the
/// apply with 409 that names it, and no marker is left; the validate
/// refuses the same way. After the job, the apply goes through.
#[tokio::test]
async fn an_active_job_refuses_the_apply_and_leaves_no_marker() {
    let env = Env::new(
        "applybusy",
        &[("DGP_TEST_MAINTENANCE_OBJECT_STALL_MS", "400")],
    )
    .await;
    for i in 0..12 {
        env.put("applybusy", &format!("b-{i:02}.txt")).await;
    }
    let r: Value = env
        .admin
        .post(format!(
            "{}/_/api/admin/jobs",
            env.server.endpoint()
        ))
        .json(&serde_json::json!({ "kind": "backfill-metadata", "params": json!({ "buckets": ["applybusy"] }) }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let backfill = r["started"][0]["job_id"].as_i64().expect("a backfill job");

    let (code, v) = env.encrypt(true).await;
    assert_eq!(code, 409, "the validate refuses too: {v}");
    let (code, v) = env.encrypt(false).await;
    assert_eq!(code, 409, "{v}");
    let error = v["error"].as_str().unwrap();
    assert!(
        error.contains("backfill-metadata") && error.contains(&format!("maintenance:{backfill}")),
        "{error}"
    );
    assert!(!env.marker_file("applybusy").exists(), "no marker is left");
    let section: Value = env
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
    let default = section["backends"]
        .as_array()
        .and_then(|b| b.iter().find(|b| b["name"] == "default"))
        .expect("the backend `default`");
    assert!(
        default["encryption"].is_null() || default["encryption"]["mode"] == "none",
        "the config did not change: {section}"
    );

    env.wait_done("applybusy").await;
    let (code, v) = env.encrypt(false).await;
    assert_eq!(code, 200, "{v}");
    assert!(v["conversions"][0]["job_id"].is_i64(), "{v}");
    env.wait_done("applybusy").await;
}

/// Two buckets start to encrypt; the second holds a marker that this
/// proxy cannot open, so its open fails: the apply fails, the first
/// bucket's marker (written by this apply) is removed, and nothing else
/// changed.
#[tokio::test]
async fn a_failed_open_removes_the_markers_the_apply_wrote() {
    let env = Env::new("applyfirst", &[]).await;
    env.create("applysecond").await;
    env.put("applyfirst", "a.txt").await;
    env.put("applysecond", "b.txt").await;
    std::fs::write(
        env.marker_file("applysecond"),
        b"not a marker of this proxy",
    )
    .unwrap();

    let (code, v) = env.encrypt(false).await;
    assert_eq!(code, 422, "{v}");
    let error = v["error"].as_str().unwrap();
    assert!(
        error.contains("bucket 'applysecond'") && error.contains("cannot open"),
        "{error}"
    );
    assert!(
        !env.marker_file("applyfirst").exists(),
        "the marker this apply wrote is removed"
    );
    assert_eq!(
        std::fs::read(env.marker_file("applysecond")).unwrap(),
        b"not a marker of this proxy",
        "the foreign marker is never written"
    );
    // Nothing changed: the bucket still writes plaintext.
    env.put("applyfirst", "c.txt").await;
    assert!(env.plaintext("applyfirst", "c.txt"));
    assert_eq!(env.get("applyfirst", "a.txt").await, (200, BODY.to_vec()));
}

/// A valid marker that another node opened is reused: same run, no new
/// cutoff, and the response says so.
#[tokio::test]
async fn an_existing_marker_is_reused() {
    let env = Env::new("applyreuse", &[]).await;
    env.put("applyreuse", "a.txt").await;
    let node = env.node().await;
    let run = node
        .open_conversion_secs("applyreuse", 7 * 86_400)
        .await
        .unwrap();

    let (code, v) = env.encrypt(false).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["conversions"][0]["reused"], true, "{v}");
    assert_eq!(v["conversions"][0]["run"], hex::encode(run), "{v}");
    assert!(v["conversions"][0]["job_id"].is_i64(), "{v}");
    env.wait_done("applyreuse").await;
    assert!(!env.marker_file("applyreuse").exists(), "the job closed it");
}

/// N3: `plaintext_reads` is removed. A section PUT, its validate and a
/// whole-document apply that carry it fail (400) with an error that names
/// the field and says what to do; nothing changes: no marker, the history
/// stays as it is, and the running config does not encrypt.
#[tokio::test]
async fn an_apply_with_the_removed_plaintext_reads_fails_and_says_what_to_do() {
    let env = Env::new("applyremoved", &[]).await;
    env.put("applyremoved", "a.txt").await;
    let says_what_to_do = |v: &Value| {
        let text = v.to_string();
        assert!(
            text.contains("encryption.plaintext_reads was removed")
                && text.contains("delete this line")
                && text.contains("re-encrypt job"),
            "{v}"
        );
    };
    for value in ["serve", "refuse"] {
        let mut block = aes();
        block["plaintext_reads"] = json!(value);
        for validate in [true, false] {
            let ep = env.server.endpoint();
            let body = common::default_encryption_patch(&env.admin, &ep, block.clone()).await;
            let (code, v) = env.storage(body, validate).await;
            assert_eq!(code, 400, "validate {validate}: {v}");
            says_what_to_do(&v);
        }
    }
    let export = env
        .admin
        .get(format!(
            "{}/_/api/admin/config/export",
            env.server.endpoint()
        ))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let mut doc: serde_yaml::Value = serde_yaml::from_str(&export).unwrap();
    common::set_default_backend_encryption(
        &mut doc,
        Some(&format!(
            "{{ mode: aes256-gcm-proxy, key: {KEY}, key_id: {KEY_ID}, plaintext_reads: serve }}"
        )),
    );
    let yaml = serde_yaml::to_string(&doc).unwrap();
    let resp = env
        .admin
        .post(format!(
            "{}/_/api/admin/config/apply",
            env.server.endpoint()
        ))
        .json(&json!({ "yaml": yaml }))
        .send()
        .await
        .unwrap();
    let code = resp.status().as_u16();
    let v: Value = resp.json().await.unwrap_or_default();
    assert_eq!(code, 400, "{v}");
    says_what_to_do(&v);
    assert!(!env.marker_file("applyremoved").exists());
    assert!(env.plaintext("applyremoved", "a.txt"));
    assert_eq!(env.get("applyremoved", "a.txt").await, (200, BODY.to_vec()));
    assert!(env.conversion_of("applyremoved").await.is_null());
}

/// A versioned MinIO bucket that holds `a.txt` (a plain object) and
/// `app.zip` (a delta and a reference), both plaintext.
async fn versioned_bucket(prefix: &str) -> (String, Env) {
    let bucket = common::unique_bucket(prefix);
    let minio = common::minio_client().await;
    minio.create_bucket().bucket(&bucket).send().await.unwrap();
    minio
        .put_bucket_versioning()
        .bucket(&bucket)
        .versioning_configuration(
            aws_sdk_s3::types::VersioningConfiguration::builder()
                .status(aws_sdk_s3::types::BucketVersioningStatus::Enabled)
                .build(),
        )
        .send()
        .await
        .unwrap();
    let env = Env::minio(&bucket).await;
    env.put(&bucket, "a.txt").await;
    env.put(&bucket, "rel/app.zip").await;
    (bucket, env)
}

/// Encrypt only `bucket`: the shared MinIO holds the buckets of other
/// tests, and a backend-wide key would start their conversions too.
/// `purge`: the config write carries the purge header.
async fn encrypt_bucket(env: &Env, bucket: &str, validate: bool, purge: bool) -> (u16, Value) {
    let url = format!(
        "{}/_/api/admin/config/section/storage{}",
        env.server.endpoint(),
        if validate { "/validate" } else { "" }
    );
    let req = if validate {
        env.admin.post(url)
    } else {
        env.admin.put(url)
    };
    let req = if purge {
        req.header("X-DGP-Purge-Plaintext-Versions", "true")
    } else {
        req
    };
    let resp = req
        .json(&json!({ "buckets": { bucket: { "encryption": aes() } } }))
        .send()
        .await
        .unwrap();
    let code = resp.status().as_u16();
    (code, resp.json().await.unwrap_or_default())
}

/// The entry of `bucket` in the list `list` of a response.
fn entry<'a>(v: &'a Value, list: &str, bucket: &str) -> &'a Value {
    v[list]
        .as_array()
        .and_then(|a| a.iter().find(|c| c["bucket"] == bucket))
        .unwrap_or_else(|| panic!("no {list} entry for {bucket}: {v}"))
}

/// Every version of the bucket on MinIO, outside the facts namespace:
/// `(key, is latest, carries the encryption marker)`.
async fn raw_versions(bucket: &str) -> Vec<(String, bool, bool)> {
    let minio = common::minio_client().await;
    let page = minio
        .list_object_versions()
        .bucket(bucket)
        .send()
        .await
        .unwrap();
    assert_ne!(page.is_truncated(), Some(true), "one page is enough here");
    let mut out = Vec::new();
    for v in page.versions() {
        let key = v.key().unwrap().to_string();
        // The capability probe's own keys (live while it runs) are no objects of the bucket.
        if key.starts_with(".dg/facts/")
            || deltaglider_proxy::coordination::cas_probe::is_probe_key(&key)
        {
            continue;
        }
        let head = minio
            .head_object()
            .bucket(bucket)
            .key(&key)
            .version_id(v.version_id().unwrap())
            .send()
            .await
            .unwrap();
        // The S3 backend stores the wrapper's `dg-encrypted` as user metadata.
        let sealed = head
            .metadata()
            .is_some_and(|m| m.contains_key("user-dg-encrypted"));
        out.push((key, v.is_latest() == Some(true), sealed));
    }
    out.sort();
    out
}

/// The noncurrent versions, as `(key, sealed)`.
fn noncurrent(versions: &[(String, bool, bool)]) -> Vec<(String, bool)> {
    versions
        .iter()
        .filter(|(_, latest, _)| !latest)
        .map(|(k, _, sealed)| (k.clone(), *sealed))
        .collect()
}

/// Every current version is encrypted, and both objects read back.
async fn current_is_sealed_and_readable(
    env: &Env,
    bucket: &str,
    versions: &[(String, bool, bool)],
) {
    let current: Vec<_> = versions.iter().filter(|(_, latest, _)| *latest).collect();
    assert!(current.iter().any(|(k, _, _)| k == "a.txt"), "{versions:?}");
    assert!(
        current.iter().all(|(_, _, sealed)| *sealed),
        "every current version is encrypted: {versions:?}"
    );
    assert_eq!(env.get(bucket, "a.txt").await, (200, BODY.to_vec()));
    assert_eq!(env.get(bucket, "rel/app.zip").await, (200, BODY.to_vec()));
}

/// A versioned backend bucket (MinIO): the validate and the apply warn
/// that the plaintext versions stay as noncurrent versions, and they do.
/// A later re-encrypt job with `purge_plaintext_versions` deletes them,
/// and keeps the current versions and an encrypted noncurrent version.
#[tokio::test]
async fn a_versioned_bucket_keeps_plaintext_versions_until_a_job_purges_them() {
    skip_unless_minio!();
    let (bucket, env) = versioned_bucket("applyver").await;

    let (code, v) = encrypt_bucket(&env, &bucket, true, false).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(
        entry(&v, "conversion_preview", &bucket)["versioned"],
        true,
        "{v}"
    );
    let (code, v) = encrypt_bucket(&env, &bucket, false, false).await;
    assert_eq!(code, 200, "{v}");
    let started = entry(&v, "conversions", &bucket);
    assert_eq!(started["versioned"], true, "{v}");
    assert_eq!(started["purge_plaintext_versions"], false, "{v}");
    assert!(
        v["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w.as_str().unwrap().contains("keeps old versions")),
        "{v}"
    );
    env.wait_done(&bucket).await;
    let versions = raw_versions(&bucket).await;
    current_is_sealed_and_readable(&env, &bucket, &versions).await;
    assert!(
        noncurrent(&versions).contains(&("a.txt".to_string(), false)),
        "without the purge the plaintext v1 stays: {versions:?}"
    );

    // An encrypted noncurrent version: a second encrypted write of a.txt.
    env.put(&bucket, "a.txt").await;
    let r = env
        .admin
        .post(format!(
            "{}/_/api/admin/jobs",
            env.server.endpoint()
        ))
        .json(&serde_json::json!({ "kind": "reencrypt", "params": json!({ "buckets": [bucket], "purge_plaintext_versions": true }) }))
        .send()
        .await
        .unwrap();
    let v: Value = r.json().await.unwrap();
    let id = v["started"][0]["job_id"]
        .as_i64()
        .unwrap_or_else(|| panic!("{v}"));
    env.wait_done(&bucket).await;

    let versions = raw_versions(&bucket).await;
    current_is_sealed_and_readable(&env, &bucket, &versions).await;
    let old = noncurrent(&versions);
    assert!(
        old.iter().all(|(_, sealed)| *sealed),
        "no plaintext version is left: {versions:?}"
    );
    assert!(
        old.contains(&("a.txt".to_string(), true)),
        "the encrypted noncurrent version stays: {versions:?}"
    );
    let job = env.job(id).await;
    assert_eq!(job["status"], "completed", "{job}");
    assert!(
        job.to_string()
            .contains("3 noncurrent plaintext version(s) deleted"),
        "the run summary counts the purge (a.txt, app.zip, reference.bin): {job}"
    );
}

/// The apply's header asks the job it queues to purge: the plaintext
/// versions are gone after the conversion, the current ones are intact.
#[tokio::test]
async fn an_apply_with_the_purge_header_deletes_the_plaintext_versions() {
    skip_unless_minio!();
    let (bucket, env) = versioned_bucket("applypurge").await;

    let (code, v) = encrypt_bucket(&env, &bucket, false, true).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(
        entry(&v, "conversions", &bucket)["purge_plaintext_versions"],
        true,
        "{v}"
    );
    env.wait_done(&bucket).await;

    let versions = raw_versions(&bucket).await;
    current_is_sealed_and_readable(&env, &bucket, &versions).await;
    assert_eq!(
        noncurrent(&versions)
            .iter()
            .filter(|(_, sealed)| !sealed)
            .count(),
        0,
        "the plaintext versions are gone: {versions:?}"
    );
}

/// Review S3/C1: an apply that makes a bucket stop encrypting closes its
/// marker, and an apply that starts a conversion over a marker that is
/// still there (a leftover: here a backend writer puts the old one back)
/// keeps its run id but gets a NEW cutoff, so objects that the bucket
/// wrote as plaintext in between stay readable.
#[tokio::test]
async fn a_stale_marker_gets_a_new_cutoff_from_the_next_apply() {
    let env = Env::new(
        "applystale",
        &[
            ("DGP_TEST_MAINTENANCE_OBJECT_STALL_MS", "1500"),
            ("DGP_TEST_CONVERSION_GRACE_SECS", "0"),
        ],
    )
    .await;
    for i in 0..4 {
        env.put("applystale", &format!("a-{i}.txt")).await;
    }
    let (code, v) = env.encrypt(false).await;
    assert_eq!(code, 200, "{v}");
    let job = v["conversions"][0]["job_id"].as_i64().unwrap();
    let run1 = v["conversions"][0]["run"].as_str().unwrap().to_string();
    let old_marker = std::fs::read(env.marker_file("applystale")).unwrap();
    let r = env
        .admin
        .post(format!(
            "{}/_/api/admin/jobs/maintenance:{job}/cancel",
            env.server.endpoint()
        ))
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success());
    env.wait_done("applystale").await;
    // Decrypt (the operator rolls back).
    let resp = env
        .admin
        .put(format!(
            "{}/_/api/admin/config/section/storage",
            env.server.endpoint()
        ))
        .header(
            "x-dgp-confirm-encryption-downgrade",
            "backend:default,route:default,applystale",
        )
        .json(
            &common::default_encryption_patch(
                &env.admin,
                &env.server.endpoint(),
                json!({ "mode": "none" }),
            )
            .await,
        )
        .send()
        .await
        .unwrap();
    let code = resp.status().as_u16();
    let body: Value = resp.json().await.unwrap_or_default();
    assert_eq!(code, 200, "decrypt: {body}");
    assert!(
        !env.marker_file("applystale").exists(),
        "the apply that stops the encryption closes the marker"
    );
    // A leftover marker (a node that could not close it, a replay).
    std::fs::write(env.marker_file("applystale"), &old_marker).unwrap();
    env.put("applystale", "z-new.txt").await;
    assert!(env.plaintext("applystale", "z-new.txt"));
    // The cutoff is in whole seconds, and the grace is 0 here.
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    let (code, v) = env.encrypt(false).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["conversions"][0]["reused"], true, "{v}");
    assert_eq!(v["conversions"][0]["run"], run1.as_str(), "{v}");
    let got = env.get("applystale", "z-new.txt").await;
    assert_eq!(
        got.0,
        200,
        "an object the bucket wrote as plaintext before this apply must read: {}",
        String::from_utf8_lossy(&got.1)
    );
}

/// A validate judges the confirmation headers like the apply does: a downgrade
/// that the PUT accepts with its headers is not refused by the dry run.
#[tokio::test]
async fn a_validate_with_the_downgrade_confirmation_matches_the_apply() {
    let env = Env::new("valdown", &[]).await;
    let (code, v) = env.encrypt(false).await;
    assert_eq!(code, 200, "{v}");
    let ep = env.server.endpoint();
    let body = common::default_encryption_patch(&env.admin, &ep, json!({ "mode": "none" })).await;
    let url = format!("{ep}/_/api/admin/config/section/storage/validate");
    let bare = env.admin.post(&url).json(&body).send().await.unwrap();
    assert_eq!(bare.status().as_u16(), 422, "no confirmation: refused");
    let confirmed = env
        .admin
        .post(&url)
        .header(
            "x-dgp-confirm-encryption-downgrade",
            "backend:default,route:default",
        )
        .json(&body)
        .send()
        .await
        .unwrap();
    let code = confirmed.status().as_u16();
    let v: Value = confirmed.json().await.unwrap_or_default();
    assert_eq!(code, 200, "the confirmation is judged by the validate: {v}");
}

/// The legacy key of a BACKEND leaves only with the confirmation of its id,
/// as a bucket's does: the validate and the apply both refuse without it.
#[tokio::test]
async fn a_backend_legacy_key_leaves_only_with_the_confirmation_of_its_id() {
    let env = Env::new("legacyback", &[]).await;
    let ep = env.server.endpoint();
    for key in ["1", "2"] {
        let body = common::default_encryption_patch(
            &env.admin,
            &ep,
            json!({ "mode": "aes256-gcm-proxy", "key": key.repeat(64), "key_id": format!("k-{key}") }),
        )
        .await;
        let (code, v) = env.storage(body, false).await;
        assert_eq!(code, 200, "{v}");
    }
    // The backend list names the legacy key id that a removal confirms.
    let list: serde_json::Value = env
        .admin
        .get(format!("{ep}/_/api/admin/backends"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let default = list["backends"]
        .as_array()
        .and_then(|b| b.iter().find(|b| b["name"] == "default"))
        .expect("the default backend is listed");
    assert_eq!(default["encryption"]["legacy_key_id"], "k-1", "{list}");
    let clear = common::default_encryption_patch(
        &env.admin,
        &ep,
        json!({ "legacy_key": null, "legacy_key_id": null }),
    )
    .await;
    for validate in [true, false] {
        let (code, v) = env.storage(clear.clone(), validate).await;
        assert_eq!(code, 422, "validate {validate}: {v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or_default()
                .contains("X-DGP-Confirm-Key-Removal: k-1"),
            "{v}"
        );
    }
    let url = format!("{ep}/_/api/admin/config/section/storage");
    let wrong = env
        .admin
        .put(&url)
        .header("x-dgp-confirm-key-removal", "k-2")
        .json(&clear)
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status().as_u16(), 422, "another id does not confirm");
    let ok = env
        .admin
        .put(&url)
        .header("x-dgp-confirm-key-removal", "k-1")
        .json(&clear)
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status().as_u16(), 200, "{:?}", ok.text().await);
}

// ── A backup restore that makes a bucket encrypt ─────────────────────────

const RESTORE_BUCKET: &str = "restoreconv";

impl Env {
    async fn backup(&self) -> Vec<u8> {
        let ep = self.server.endpoint();
        let resp = self
            .admin
            .get(format!("{ep}/_/api/admin/backup"))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        resp.bytes().await.unwrap().to_vec()
    }

    async fn restore(&self, zip: Vec<u8>) -> (u16, Value) {
        let ep = self.server.endpoint();
        let resp =
            common::restore_confirmed(&self.admin, &format!("{ep}/_/api/admin/backup"), zip).await;
        let code = resp.status().as_u16();
        (code, resp.json().await.unwrap_or_default())
    }

    async fn reencrypt_runs(&self) -> usize {
        let ep = self.server.endpoint();
        let v: Value = self
            .admin
            .get(format!("{ep}/_/api/admin/jobs/runs?kind=reencrypt"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        v["runs"].as_array().unwrap_or_else(|| panic!("{v}")).len()
    }

    async fn default_encryption_mode(&self) -> Value {
        let ep = self.server.endpoint();
        let v: Value = self
            .admin
            .get(format!("{ep}/_/api/admin/config/section/storage"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let entry = v["backends"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["name"] == "default")
            .cloned()
            .unwrap();
        entry["encryption"]["mode"].clone()
    }

    async fn put_cache_size(&self, mb: u64) {
        let ep = self.server.endpoint();
        let resp = self
            .admin
            .put(format!("{ep}/_/api/admin/config/section/advanced"))
            .json(&json!({ "cache_size_mb": mb }))
            .send()
            .await
            .unwrap();
        let code = resp.status().as_u16();
        assert_eq!(code, 200, "{:?}", resp.text().await);
    }

    async fn cache_size(&self) -> Value {
        let ep = self.server.endpoint();
        let v: Value = self
            .admin
            .get(format!("{ep}/_/api/admin/config/section/advanced"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        v["cache_size_mb"].clone()
    }
}

/// `zip` with the backend `default` encrypting (`encrypt`) and an iam.json that
/// fails the IAM step (`fail_iam`: two groups of one name).
fn restore_zip(zip: &[u8], encrypt: bool, fail_iam: bool) -> Vec<u8> {
    common::edited_backup(zip, |name, bytes| match name {
        "config.yaml" if encrypt => {
            let text = String::from_utf8(bytes).unwrap();
            let block = format!("{{ mode: aes256-gcm-proxy, key: \"{KEY}\", key_id: {KEY_ID} }}");
            common::edit_config_text(&text, |doc| {
                common::set_default_backend_encryption(doc, Some(&block))
            })
            .into_bytes()
        }
        "iam.json" if fail_iam => serde_json::to_vec(&json!({
            "version": 2,
            "users": [],
            "groups": [
                { "id": 1, "name": "dup", "description": "", "permissions": [], "member_ids": [] },
                { "id": 2, "name": "dup", "description": "", "permissions": [], "member_ids": [] },
            ],
            "auth_providers": [], "mapping_rules": [], "external_identities": [],
        }))
        .unwrap(),
        _ => bytes,
    })
}

async fn restore_env(env: &[(&str, &str)]) -> Env {
    let env = Env::new(RESTORE_BUCKET, env).await;
    env.put(RESTORE_BUCKET, "r-00.txt").await;
    env
}

/// I8: a restore that makes a bucket with objects encrypt queues its re-encrypt job.
#[tokio::test]
async fn a_restore_that_encrypts_a_bucket_queues_its_job() {
    let env = restore_env(&[STALL]).await;
    let zip = restore_zip(&env.backup().await, true, false);
    let (code, v) = env.restore(zip).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(env.reencrypt_runs().await, 1);
    let said = v["warnings"].to_string();
    assert!(said.contains("a re-encrypt job (job "), "{v}");
    assert!(said.contains(RESTORE_BUCKET), "{v}");
    env.wait_done(RESTORE_BUCKET).await;
}

/// I8b: the same restore with an IAM step that fails cannot drop the key that the
/// bucket now writes with (writes after the commit are sealed with it): the config
/// is kept, the job is queued, and the answer says the config was not put back.
#[tokio::test]
async fn a_failed_restore_that_adds_the_writing_key_keeps_the_config_and_its_job() {
    common::expect_server_errors("the IAM step of the restore fails on purpose");
    let env = restore_env(&[STALL]).await;
    let zip = restore_zip(&env.backup().await, true, true);
    let (code, v) = env.restore(zip).await;
    assert!(code >= 400, "{code} {v}");
    assert_eq!(v["stage"], "restore_iam", "{v}");
    let detail = v["detail"].as_str().unwrap_or_default();
    assert!(detail.contains("was not put back"), "{v}");
    assert!(detail.contains("restored configuration stays live"), "{v}");
    assert!(
        detail.contains("a re-encrypt job (job ") && detail.contains(RESTORE_BUCKET),
        "{v}"
    );
    assert_eq!(env.default_encryption_mode().await, "aes256-gcm-proxy");
    assert_eq!(env.reencrypt_runs().await, 1, "{v}");
    env.wait_done(RESTORE_BUCKET).await;
}

/// I8b (F4): a restore that makes a plaintext bucket of an encrypting backend
/// encrypt, with an IAM step that fails, is put back whole: no job, no marker.
#[tokio::test]
async fn a_failed_restore_that_encrypts_a_bucket_leaves_no_job_and_no_marker() {
    common::expect_server_errors("the IAM step of the restore fails on purpose");
    let block = format!("{{ mode: aes256-gcm-proxy, key: \"{KEY}\", key_id: {KEY_ID} }}");
    let server = TestServer::builder()
        .bucket(RESTORE_BUCKET)
        .env(STALL.0, STALL.1)
        .default_backend_encryption(&block)
        .bucket_policy(RESTORE_BUCKET, "encryption: { mode: none }")
        .build()
        .await;
    let admin = common::admin_http_client(&server.endpoint()).await;
    let env = Env { server, admin };
    env.put(RESTORE_BUCKET, "r-00.txt").await;
    let zip = common::edited_backup(
        &restore_zip(&env.backup().await, false, true),
        |name, bytes| match name {
            "config.yaml" => {
                let text = String::from_utf8(bytes).unwrap();
                common::edit_config_text(&text, |doc| {
                    let bucket = doc["storage"]["buckets"][RESTORE_BUCKET]
                        .as_mapping_mut()
                        .expect("the bucket entry");
                    assert!(bucket.remove("encryption").is_some(), "{text}");
                })
                .into_bytes()
            }
            _ => bytes,
        },
    );
    let (code, v) = env.restore(zip).await;
    assert!(code >= 400, "{code} {v}");
    assert_eq!(v["stage"], "restore_iam", "{v}");
    assert!(!v.to_string().contains("not put back"), "{v}");
    assert_eq!(env.reencrypt_runs().await, 0, "{v}");
    assert!(
        !env.marker_file(RESTORE_BUCKET).exists(),
        "the marker is removed"
    );
    assert_eq!(
        env.get(RESTORE_BUCKET, "r-00.txt").await,
        (200, BODY.to_vec())
    );
}

/// Start the restore of `zip` in the background; return when it waits at the IAM barrier.
async fn restore_at_barrier(
    env: &Env,
    dir: &std::path::Path,
    zip: Vec<u8>,
) -> tokio::task::JoinHandle<(u16, Value)> {
    let admin = env.admin.clone();
    let url = format!("{}/_/api/admin/backup", env.server.endpoint());
    let task = tokio::spawn(async move {
        let resp = common::restore_confirmed(&admin, &url, zip).await;
        let code = resp.status().as_u16();
        (code, resp.json().await.unwrap_or_default())
    });
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !dir.join("reached").exists() {
        assert!(
            std::time::Instant::now() < end,
            "the restore did not reach the barrier"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    task
}

/// I8c: a config write between the commit and the failed IAM step keeps the
/// restored config: the re-encrypt job is queued, and the answer says the config
/// was not put back.
#[tokio::test]
async fn a_failed_restore_after_another_write_keeps_the_config_and_queues_the_job() {
    common::expect_server_errors("the IAM step of the restore fails on purpose");
    let dir = tempfile::tempdir().unwrap();
    let barrier = dir.path().display().to_string();
    let env = restore_env(&[STALL, ("DGP_TEST_RESTORE_IAM_BARRIER", &barrier)]).await;
    let zip = restore_zip(&env.backup().await, true, true);
    let task = restore_at_barrier(&env, dir.path(), zip).await;
    env.put_cache_size(77).await;
    std::fs::write(dir.path().join("go"), b"").unwrap();
    let (code, v) = task.await.unwrap();
    assert!(code >= 400, "{code} {v}");
    assert_eq!(v["stage"], "restore_iam", "{v}");
    let detail = v["detail"].as_str().unwrap_or_default();
    assert!(
        detail.contains("another config write came after the restore"),
        "{v}"
    );
    assert!(detail.contains("a re-encrypt job (job "), "{v}");
    assert_eq!(env.default_encryption_mode().await, "aes256-gcm-proxy");
    assert_eq!(env.reencrypt_runs().await, 1, "{v}");
    env.wait_done(RESTORE_BUCKET).await;
}

/// I9: the same without encryption: the change of the other write is kept.
#[tokio::test]
async fn a_failed_restore_after_another_write_keeps_that_write() {
    common::expect_server_errors("the IAM step of the restore fails on purpose");
    let dir = tempfile::tempdir().unwrap();
    let barrier = dir.path().display().to_string();
    let env = restore_env(&[("DGP_TEST_RESTORE_IAM_BARRIER", &barrier)]).await;
    let zip = restore_zip(&env.backup().await, false, true);
    let task = restore_at_barrier(&env, dir.path(), zip).await;
    env.put_cache_size(77).await;
    std::fs::write(dir.path().join("go"), b"").unwrap();
    let (code, v) = task.await.unwrap();
    assert!(code >= 400, "{code} {v}");
    assert_eq!(env.cache_size().await, 77, "{v}");
    assert_eq!(env.reencrypt_runs().await, 0);
}

// ── A bucket that the config does not place: the router's answer decides ──

/// Two filesystem backends, `local-disk` (the default) and `aws-dr`, and
/// buckets with no `backend:` that exist only on `aws-dr`.
struct Sites {
    env: Env,
    local: std::path::PathBuf,
    dr: std::path::PathBuf,
    aux: std::path::PathBuf,
    place: std::path::PathBuf,
}

const SITES_AUTH: (&str, &str) = ("SITESKEY", "SITESSECRET");

impl Sites {
    async fn new(buckets: &[&str], extra: &[(&str, &str)]) -> Self {
        let data = common::data_dir();
        let local = data.path().join("local");
        let dr = data.path().join("dr");
        let aux = data.path().join("aux");
        let place = data.path().join("place");
        let doc = format!(
            "access:\n  access_key_id: {}\n  secret_access_key: {}\n\
             storage:\n  backends:\n    - name: local-disk\n      type: filesystem\n      path: {}\n\
             \x20   - name: aws-dr\n      type: filesystem\n      path: {}\n\
             \x20   - name: aux\n      type: filesystem\n      path: {}\n  default_backend: local-disk\n\
             advanced:\n  listen_addr: {}\n  bootstrap_password_hash: \"{}\"\n",
            SITES_AUTH.0,
            SITES_AUTH.1,
            local.display(),
            dr.display(),
            aux.display(),
            common::LISTEN_ADDR_PLACEHOLDER,
            common::TEST_BOOTSTRAP_PASSWORD_HASH
        );
        let mut env: Vec<(String, String)> =
            vec![("DGP_TEST_PLACE_FILE".into(), place.display().to_string())];
        env.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        let server = TestServer::from_config_document(&doc, data, SITES_AUTH, "home", env).await;
        let admin = common::admin_http_client(&server.endpoint()).await;
        let sites = Self {
            env: Env { server, admin },
            local,
            dr,
            aux,
            place,
        };
        // The proxy made and marked each backend root; a bucket only aws-dr holds.
        for b in buckets {
            std::fs::create_dir_all(sites.dr.join(b)).unwrap();
            sites.env.put(b, "a.txt").await;
            sites.env.put(b, "b.txt").await;
        }
        sites
    }

    /// The storage section that makes `aws-dr` encrypt with a proxy key.
    async fn encrypt_dr(&self) -> Value {
        self.encrypt(&["aws-dr"]).await
    }

    /// The storage section with a proxy key on each backend of `names`.
    async fn encrypt(&self, names: &[&str]) -> Value {
        let ep = self.env.server.endpoint();
        let mut section: Value = self
            .env
            .admin
            .get(format!("{ep}/_/api/admin/config/section/storage"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let mut backends = section["backends"].take();
        for b in backends.as_array_mut().unwrap() {
            if names.iter().any(|n| b["name"] == *n) {
                b["encryption"] = aes();
            }
        }
        json!({ "backends": backends })
    }

    /// The stored files of `bucket` on `aws-dr` that hold the plaintext body.
    fn plaintext_on_dr(&self, bucket: &str) -> usize {
        fn walk(d: &std::path::Path, n: &mut usize) {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, n)
                } else if std::fs::read(&p)
                    .unwrap()
                    .windows(BODY.len())
                    .any(|w| w == BODY)
                {
                    *n += 1
                }
            }
        }
        let mut n = 0;
        walk(&self.dr.join(bucket), &mut n);
        n
    }

    fn marker_on_dr(&self, bucket: &str) -> bool {
        self.dr.join(bucket).join(".dg-conversion").exists()
    }

    async fn reencrypt_jobs(&self) -> Vec<Value> {
        let v: Value = self
            .env
            .admin
            .get(format!("{}/_/api/admin/jobs", self.env.server.endpoint()))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        v["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|j| j["kind"] == "reencrypt")
            .cloned()
            .collect()
    }
}

/// A bucket with no `backend:` that lives on a backend other than the
/// default converts with the encryption of the backend that holds it: the
/// apply queues its job, the job encrypts every object, and clients read it.
#[tokio::test]
async fn an_unrouted_bucket_converts_on_the_backend_that_holds_it() {
    let s = Sites::new(&["stray"], &[]).await;
    assert_eq!(s.plaintext_on_dr("stray"), 2);
    let body = s.encrypt_dr().await;
    let (code, v) = s.env.storage(body, false).await;
    assert_eq!(code, 200, "{v}");
    let started = &v["conversions"][0];
    assert_eq!(started["bucket"], "stray", "{v}");
    let id = started["job_id"]
        .as_i64()
        .unwrap_or_else(|| panic!("the apply queued the job of the bucket: {v}"));
    assert!(v.get("conversions_without_job").is_none(), "{v}");
    s.env.wait_done("stray").await;
    let job = s.env.job(id).await;
    assert_eq!(job["status"], "completed", "{job}");
    assert_eq!(job["progress"]["processed"], 2, "{job}");
    assert_eq!(s.plaintext_on_dr("stray"), 0, "every object is encrypted");
    assert!(!s.marker_on_dr("stray"), "the job closed the window");
    let (code, got) = s.env.get("stray", "a.txt").await;
    assert_eq!((code, got.as_slice()), (200, BODY));
}

/// A bucket that the router answers on another backend, or on no backend
/// it could determine, refuses the apply, and no bucket keeps a marker or
/// gets a job.
#[tokio::test]
async fn a_moved_or_undetermined_bucket_refuses_the_apply_and_leaves_no_marker() {
    let s = Sites::new(&["stray", "other"], &[]).await;
    let body = s.encrypt_dr().await;
    // Only a fresh probe changes (`@`, `?`): the plan and its object count still see aws-dr.
    for (answer, needle) in [
        ("@aux", "moved from backend 'aws-dr' to backend 'aux'"),
        ("?", "could not be determined"),
    ] {
        std::fs::write(&s.place, format!("stray={answer}\n")).unwrap();
        let (code, v) = s.env.storage(body.clone(), false).await;
        assert_eq!(code, 422, "{answer}: {v}");
        assert!(
            v["error"].as_str().unwrap().contains(needle),
            "{answer}: {v}"
        );
        assert!(
            !s.marker_on_dr("stray") && !s.marker_on_dr("other"),
            "{answer}"
        );
        assert!(s.reencrypt_jobs().await.is_empty(), "{answer}");
    }
    std::fs::remove_file(&s.place).unwrap();
    let (code, v) = s.env.storage(body, false).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["conversions"].as_array().unwrap().len(), 2, "{v}");
    s.env.wait_done("stray").await;
    s.env.wait_done("other").await;
}

/// A backend that does not list its buckets refuses an apply that moves
/// its encryption: a bucket there could start a conversion that the apply
/// does not see.
#[tokio::test]
async fn a_backend_that_does_not_list_refuses_an_apply_that_moves_its_encryption() {
    let s = Sites::new(&["stray"], &[]).await;
    let both = s.encrypt(&["aws-dr", "aux"]).await;
    // The root of `aux` becomes a file: its bucket listing fails.
    std::fs::remove_dir_all(&s.aux).unwrap();
    std::fs::write(&s.aux, b"not a directory").unwrap();
    let (code, v) = s.env.storage(both, false).await;
    assert_eq!(code, 422, "{v}");
    let error = v["error"].as_str().unwrap();
    assert!(
        error.contains("backend 'aux' did not list its buckets"),
        "{v}"
    );
    assert!(!s.marker_on_dr("stray"));
    assert!(s.reencrypt_jobs().await.is_empty());
}

/// A backend that does not list its buckets does not refuse an apply that
/// cannot start or stop a conversion there.
#[tokio::test]
async fn a_backend_outside_the_conversion_may_fail_to_list() {
    let s = Sites::new(&["stray"], &[]).await;
    // A route first, while every backend answers: then only aws-dr holds `stray`.
    let route = json!({ "buckets": { "stray": { "backend": "aws-dr" } } });
    let r = s
        .env
        .admin
        .put(format!(
            "{}/_/api/admin/config/section/storage",
            s.env.server.endpoint()
        ))
        .header("X-DGP-Confirm-Storage-Change", "bucket:stray")
        .json(&route)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200, "{}", r.text().await.unwrap());
    let body = s.encrypt_dr().await;
    // The root of `aux` becomes a file: its bucket listing fails.
    std::fs::remove_dir_all(&s.aux).unwrap();
    std::fs::write(&s.aux, b"not a directory").unwrap();
    let (code, v) = s.env.storage(body, false).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["conversions"].as_array().unwrap().len(), 1, "{v}");
    s.env.wait_done("stray").await;
    assert_eq!(s.plaintext_on_dr("stray"), 0);
}

/// Every file below `dir` with its size and modification time.
fn files_of(dir: &std::path::Path) -> Vec<(std::path::PathBuf, u64, std::time::SystemTime)> {
    let mut out = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let m = e.metadata().unwrap();
            if m.is_dir() {
                dirs.push(e.path());
            } else {
                out.push((e.path(), m.len(), m.modified().unwrap()));
            }
        }
    }
    out.sort();
    out
}

/// A job sends every request for its bucket to the place that it was
/// queued with. When the router answers another backend that holds a
/// bucket of the same name, the objects in flight still convert where the
/// job started, the other bucket is not touched, the next step stops and
/// the window stays open; when the answer is right again, the job ends.
#[tokio::test]
async fn a_job_keeps_to_its_place_while_the_router_answers_another_backend() {
    // Each rewrite waits 1.5 s after the job's HEAD and signals: the twin below exists by then.
    let tmp = common::data_dir();
    let signal = tmp.path().join("rewrites");
    let stall = format!("before-lock:1500:{}", signal.display());
    let s = Sites::new(&["stray"], &[("DGP_TEST_REWRITE_STALL", stall.as_str())]).await;
    // local-disk encrypts too (it holds no bucket yet): a rewrite there would seal the twin.
    let body = s.encrypt(&["aws-dr", "local-disk"]).await;
    let (code, v) = s.env.storage(body, false).await;
    assert_eq!(code, 200, "{v}");
    let id = v["conversions"][0]["job_id"].as_i64().expect("queued");
    for _ in 0..300 {
        let lines = std::fs::read_to_string(&signal).unwrap_or_default();
        if lines.lines().count() >= 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    // Both rewrites wait. The twin on local-disk hard-links aws-dr's files (same inode, so
    // the same stored version), so a rewrite's condition would pass there: only the pin
    // keeps the job off it. Then the router answers local-disk.
    let copied = std::process::Command::new("cp")
        .arg("-al")
        .arg(s.dr.join("stray"))
        .arg(s.local.join("stray"))
        .status()
        .unwrap();
    assert!(copied.success());
    std::fs::remove_file(s.local.join("stray").join(".dg-conversion")).unwrap();
    std::fs::write(&s.place, "stray=local-disk\n").unwrap();
    let before = files_of(&s.local.join("stray"));
    assert!(!before.is_empty());
    let mut stopped = false;
    for _ in 0..60 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(s.marker_on_dr("stray"), "the window stays open");
        let job = s.env.job(id).await.to_string();
        stopped |= job.contains("is now bucket 'stray' on backend 'local-disk'");
    }
    assert!(stopped, "the run stops at its next place check");
    assert_ne!(s.env.job(id).await["status"], "completed");
    assert_eq!(
        before,
        files_of(&s.local.join("stray")),
        "the job did not write the twin"
    );
    assert_eq!(
        s.plaintext_on_dr("stray"),
        0,
        "the objects in flight converted on aws-dr"
    );
    // The twin goes and the router answers aws-dr again.
    std::fs::remove_dir_all(s.local.join("stray")).unwrap();
    std::fs::remove_file(&s.place).unwrap();
    s.env.wait_done("stray").await;
    assert_eq!(s.env.job(id).await["status"], "completed");
    assert!(!s.marker_on_dr("stray"));
    assert_eq!(s.plaintext_on_dr("stray"), 0);
    for key in ["a.txt", "b.txt"] {
        let (code, got) = s.env.get("stray", key).await;
        assert_eq!((code, got.as_slice()), (200, BODY), "{key}");
    }
}

/// A migrate of a bucket with no `backend:` moves it from the backend that
/// holds it, not from the default.
#[tokio::test]
async fn a_migrate_moves_an_unrouted_bucket_from_the_backend_that_holds_it() {
    let s = Sites::new(&["stray"], &[]).await;
    let r = s
        .env
        .admin
        .post(format!("{}/_/api/admin/jobs", s.env.server.endpoint()))
        .json(&json!({ "kind": "migrate", "params": { "bucket": "stray", "target_backend": "local-disk" } }))
        .send()
        .await
        .unwrap();
    let code = r.status().as_u16();
    let v: Value = r.json().await.unwrap_or_default();
    assert_eq!(code, 202, "{v}");
    assert_eq!(v["from_backend"], "aws-dr", "{v}");
    s.env.wait_done("stray").await;
    let (code, got) = s.env.get("stray", "a.txt").await;
    assert_eq!((code, got.as_slice()), (200, BODY));
}

/// The legacy-key check of a backend counts every bucket that the backend
/// holds, also one with no `backend:`.
#[tokio::test]
async fn the_legacy_key_check_counts_an_unrouted_bucket_on_its_backend() {
    let s = Sites::new(&["stray"], &[]).await;
    let v: Value = s
        .env
        .admin
        .get(format!(
            "{}/_/api/admin/backends/aws-dr/legacy-key-usage",
            s.env.server.endpoint()
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["buckets"], json!(["stray"]), "{v}");
}

/// A restart that makes the backend of an unrouted bucket encrypt starts
/// the boot conversion of that bucket.
#[tokio::test]
async fn a_restart_converts_an_unrouted_bucket_on_the_backend_that_encrypts() {
    let mut s = Sites::new(&["stray"], &[]).await;
    let path = s.env.server.config_path().to_path_buf();
    let doc = std::fs::read_to_string(&path).unwrap();
    let dr_line = format!("      path: {}\n", s.dr.display());
    let encrypted = doc.replacen(
        &dr_line,
        &format!(
            "{dr_line}      encryption:\n        mode: aes256-gcm-proxy\n        key: \"{KEY}\"\n        key_id: {KEY_ID}\n"
        ),
        1,
    );
    assert_ne!(doc, encrypted, "the config names aws-dr's path: {doc}");
    std::fs::write(&path, encrypted).unwrap();
    s.env
        .server
        .respawn_with_env(&[("DGP_BOOT_PLAINTEXT_CHECK", "true")])
        .await;
    s.env.admin = common::admin_http_client(&s.env.server.endpoint()).await;
    let mut jobs = Vec::new();
    for _ in 0..200 {
        jobs = s.reencrypt_jobs().await;
        if !jobs.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(jobs.len(), 1, "the boot queued the job of stray: {jobs:?}");
    s.env.wait_done("stray").await;
    assert_eq!(s.plaintext_on_dr("stray"), 0);
    let (code, got) = s.env.get("stray", "a.txt").await;
    assert_eq!((code, got.as_slice()), (200, BODY));
}
