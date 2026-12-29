// SPDX-License-Identifier: BUSL-1.1

//! Config-DB key lifecycle at boot (filesystem backend, no MinIO).
//!
//! The SQLCipher key comes from `DGP_CONFIG_DB_KEY` or from the key file next
//! to the DB, never from the bootstrap password hash. These tests prove:
//! a bootstrap password change keeps the IAM DB; a DB keyed with the old
//! hash-derived key migrates on boot; a wrong DB key parks the good DB as
//! `.db.bak` and locks the node (sticky over re-boots), and the correct key
//! promotes the backup back into place.

use crate::common;

use common::{admin_http_client, admin_http_client_with_password, TestServer};
use serde_json::json;

async fn whoami(endpoint: &str) -> serde_json::Value {
    reqwest::Client::new()
        .get(format!("{endpoint}/_/api/whoami"))
        .send()
        .await
        .expect("whoami request")
        .json()
        .await
        .expect("whoami JSON")
}

/// Unsigned S3 PUT — under the config-DB lock the auth gate answers 503
/// BEFORE any signature check; on a healthy server it answers 403 instead.
async fn raw_put_status(endpoint: &str, bucket: &str) -> u16 {
    reqwest::Client::new()
        .put(format!("{endpoint}/{bucket}/mismatch-probe.bin"))
        .body(b"probe".to_vec())
        .send()
        .await
        .expect("raw PUT")
        .status()
        .as_u16()
}

fn assert_locked(who: &serde_json::Value, ctx: &str) {
    assert_eq!(
        who["config_db_mismatch"], true,
        "{ctx}: whoami must report config_db_mismatch, got: {who}"
    );
    assert_eq!(
        who["lock_state"], "locked",
        "{ctx}: whoami must report lock_state=locked, got: {who}"
    );
}

/// Two distinct, valid `DGP_CONFIG_DB_KEY` values.
const KEY_GOOD: &str = "good-config-db-key-0123456789abcdef0123456789";
const KEY_WRONG: &str = "wrong-config-db-key-0123456789abcdef012345678";

async fn create_alice(endpoint: &str) {
    let admin = admin_http_client(endpoint).await;
    let resp = admin
        .post(format!("{endpoint}/_/api/admin/users"))
        .json(&json!({
            "name": "alice",
            "permissions": [{ "effect": "Allow", "actions": ["*"], "resources": ["*"] }],
        }))
        .send()
        .await
        .expect("create user");
    assert_eq!(resp.status().as_u16(), 201, "create user failed");
}

async fn user_names(admin: &reqwest::Client, endpoint: &str) -> Vec<String> {
    let users: serde_json::Value = admin
        .get(format!("{endpoint}/_/api/admin/users"))
        .send()
        .await
        .expect("list users")
        .json()
        .await
        .expect("users JSON");
    users
        .as_array()
        .expect("users array")
        .iter()
        .filter_map(|u| u["name"].as_str().map(str::to_string))
        .collect()
}

fn data_dir(server: &TestServer) -> std::path::PathBuf {
    server
        .config_path()
        .parent()
        .expect("config dir")
        .to_path_buf()
}

/// S8: the bootstrap password hash is only the admin-login verifier. A new
/// hash (the effect of `--set-bootstrap-password`) must keep the IAM DB.
#[tokio::test]
async fn bootstrap_password_change_keeps_the_config_db() {
    let mut server = TestServer::builder()
        .auth("testkey", "testsecret")
        .build()
        .await;
    let endpoint = server.endpoint();
    create_alice(&endpoint).await;

    let new_password = "a-brand-new-bootstrap-password";
    let new_hash = bcrypt::hash(new_password, 4).unwrap();
    server
        .respawn_with_env(&[("DGP_BOOTSTRAP_PASSWORD_HASH", &new_hash)])
        .await;

    let who = whoami(&endpoint).await;
    assert_ne!(
        who["config_db_mismatch"], true,
        "a bootstrap password change must not lock the config DB, got: {who}"
    );
    assert!(
        !data_dir(&server).join("deltaglider_config.db.bak").exists(),
        "a bootstrap password change must not park the config DB"
    );
    let admin = admin_http_client_with_password(&endpoint, new_password).await;
    let names = user_names(&admin, &endpoint).await;
    assert!(
        names.iter().any(|n| n == "alice"),
        "the IAM DB must survive a bootstrap password change, got {names:?}"
    );
}

/// A DB that only the bootstrap hash opens (a release before 2.0) is no
/// longer migrated: the boot parks it and reports a mismatch.
#[tokio::test]
async fn legacy_hash_keyed_db_is_parked_on_boot() {
    let mut server = TestServer::builder()
        .auth("testkey", "testsecret")
        .build()
        .await;
    let endpoint = server.endpoint();
    create_alice(&endpoint).await;

    let dir = data_dir(&server);
    let db_path = dir.join("deltaglider_config.db");
    let key_path = dir.join("deltaglider_config.db.key");
    server.kill();

    let file_key = std::fs::read_to_string(&key_path).expect("first boot writes the key file");
    {
        let db = deltaglider_proxy::config_db::ConfigDb::open_or_create(&db_path, file_key.trim())
            .expect("DB opens with the key file");
        db.rekey(common::TEST_BOOTSTRAP_PASSWORD_HASH)
            .expect("rekey to the legacy key");
    }
    std::fs::remove_file(&key_path).unwrap();
    std::fs::remove_file(dir.join("deltaglider_jobs.db")).unwrap();

    server.respawn_with_env(&[]).await;
    let who = whoami(&endpoint).await;
    assert_eq!(
        who["config_db_mismatch"], true,
        "a hash-keyed DB must lock, not migrate, got: {who}"
    );
    assert!(
        dir.join("deltaglider_config.db.bak").exists(),
        "the hash-keyed DB must be parked"
    );
}

#[tokio::test]
async fn wrong_db_key_boot_stays_locked_and_correct_key_promotes_backup() {
    let mut server = TestServer::builder()
        .auth("testkey", "testsecret")
        .env("DGP_CONFIG_DB_KEY", KEY_GOOD)
        .build()
        .await;
    let endpoint = server.endpoint();
    let dir = data_dir(&server);
    let bak_path = dir.join("deltaglider_config.db.bak");
    let discarded_path = dir.join("deltaglider_config.db.discarded");
    create_alice(&endpoint).await;
    assert!(
        !dir.join("deltaglider_config.db.key").exists(),
        "an env key must not write a key file"
    );

    // ── Boot 2: wrong key → good DB parked as .db.bak, S3 locked ──
    server
        .respawn_with_env(&[("DGP_CONFIG_DB_KEY", KEY_WRONG)])
        .await;
    assert_locked(&whoami(&endpoint).await, "boot 2 (first wrong-key boot)");
    assert_eq!(
        raw_put_status(&endpoint, server.bucket()).await,
        503,
        "boot 2: S3 writes must be rejected with 503 while locked"
    );
    assert!(bak_path.exists(), "boot 2 must park the good DB as .db.bak");

    // ── Boot 3: SAME wrong key opens the empty DB fine; the lingering
    // .db.bak must keep the node locked (sticky mismatch). ──
    server
        .respawn_with_env(&[("DGP_CONFIG_DB_KEY", KEY_WRONG)])
        .await;
    assert_locked(&whoami(&endpoint).await, "boot 3 (second wrong-key boot)");
    assert_eq!(
        raw_put_status(&endpoint, server.bucket()).await,
        503,
        "boot 3: S3 must STAY locked on a re-boot with the same wrong key"
    );
    assert!(
        bak_path.exists(),
        "boot 3 must leave the good .db.bak alone"
    );

    // ── Boot 4: correct key → promote .db.bak ──
    server
        .respawn_with_env(&[("DGP_CONFIG_DB_KEY", KEY_GOOD)])
        .await;
    let who = whoami(&endpoint).await;
    assert_ne!(
        who["config_db_mismatch"], true,
        "boot 4: the correct key must clear the mismatch, got: {who}"
    );
    assert!(
        !bak_path.exists(),
        "boot 4: promote must consume .db.bak (recovery terminates)"
    );
    assert!(
        discarded_path.exists(),
        "boot 4: promote must KEEP .db.discarded — the swapped-out live file is \
         unverifiable and deleting it could destroy data under another key"
    );

    let admin = admin_http_client(&endpoint).await;
    let names = user_names(&admin, &endpoint).await;
    assert!(
        names.iter().any(|n| n == "alice"),
        "boot 4: promoted DB must still contain user 'alice', got {names:?}"
    );

    let client = server.s3_client().await;
    client
        .put_object()
        .bucket(server.bucket())
        .key("recovered.bin")
        .body(aws_sdk_s3::primitives::ByteStream::from(
            b"recovered".to_vec(),
        ))
        .send()
        .await
        .expect("boot 4: S3 PUT must succeed after recovery");
}

/// E7 F2: a node that the config-DB lock makes answer 503 to every S3
/// request is not ready. `/_/ready` read only the DB mutexes and answered 200.
#[tokio::test]
async fn a_node_locked_by_a_wrong_db_key_is_not_ready() {
    let mut server = TestServer::builder()
        .auth("testkey", "testsecret")
        .env("DGP_CONFIG_DB_KEY", KEY_GOOD)
        .build()
        .await;
    let endpoint = server.endpoint();
    let ready = |endpoint: String| async move {
        let r = reqwest::Client::new()
            .get(format!("{endpoint}/_/ready"))
            .send()
            .await
            .expect("ready request");
        (
            r.status().as_u16(),
            r.json::<serde_json::Value>().await.unwrap(),
        )
    };
    let (code, body) = ready(endpoint.clone()).await;
    assert_eq!(
        (code, body["status"].as_str()),
        (200, Some("ready")),
        "{body}"
    );

    server
        .respawn_with_env(&[("DGP_CONFIG_DB_KEY", KEY_WRONG)])
        .await;
    // The real answer of an S3 request names the way to the recovery wizard
    // that a Kubernetes Service cannot reach.
    let put = reqwest::Client::new()
        .put(format!("{endpoint}/{}/mismatch-probe.bin", server.bucket()))
        .body(b"probe".to_vec())
        .send()
        .await
        .expect("raw PUT");
    assert_eq!(put.status().as_u16(), 503);
    let text = put.text().await.unwrap();
    for part in ["Config database locked", "kubectl port-forward", "/_/admin"] {
        assert!(
            text.contains(part),
            "{part} missing in the 503 body: {text}"
        );
    }
    let (code, body) = ready(endpoint.clone()).await;
    assert_eq!(
        code, 503,
        "S3 answers 503 to everything, ready must too: {body}"
    );
    assert_eq!(body["status"], "not_ready");
    assert_eq!(body["config_db"], "key_mismatch", "{body}");
}

/// Key rotation: the new key in DGP_CONFIG_DB_KEY, the old one in
/// DGP_CONFIG_DB_KEY_PREVIOUS. The DB migrates; after that the old key is
/// no longer needed.
#[tokio::test]
async fn config_db_key_rotation_with_the_previous_key() {
    let mut server = TestServer::builder()
        .auth("testkey", "testsecret")
        .env("DGP_CONFIG_DB_KEY", KEY_GOOD)
        .build()
        .await;
    let endpoint = server.endpoint();
    create_alice(&endpoint).await;

    server
        .respawn_with_env(&[
            ("DGP_CONFIG_DB_KEY", KEY_WRONG),
            ("DGP_CONFIG_DB_KEY_PREVIOUS", KEY_GOOD),
        ])
        .await;
    let who = whoami(&endpoint).await;
    assert_ne!(
        who["config_db_mismatch"], true,
        "rotation locked the DB: {who}"
    );

    // The previous key is gone; the DB opens with the new key alone.
    server
        .respawn_with_env(&[("DGP_CONFIG_DB_KEY", KEY_WRONG)])
        .await;
    let who = whoami(&endpoint).await;
    assert_ne!(
        who["config_db_mismatch"], true,
        "the DB did not move to the new key: {who}"
    );
    let names = user_names(&admin_http_client(&endpoint).await, &endpoint).await;
    assert!(names.iter().any(|n| n == "alice"), "got {names:?}");
    // The jobs DB moved to the new key on the same boot.
    server.kill();
    let jobs_path = data_dir(&server).join("deltaglider_jobs.db");
    assert!(deltaglider_proxy::config_db::probe_key(&jobs_path, KEY_WRONG).unwrap());
    assert!(!deltaglider_proxy::config_db::probe_key(&jobs_path, KEY_GOOD).unwrap());
}

/// A crash between the rekey of the config DB and the rekey of the jobs
/// DB, then a boot without `DGP_CONFIG_DB_KEY_PREVIOUS` (the operator
/// removed it, step 5 of the rotation): the config DB opens with the new
/// key, the jobs DB with no key. The boot must stop and keep the jobs DB.
/// Before, it parked the file as `.unreadable-*` and started a fresh one:
/// running re-encrypt and migrate jobs were forgotten, their write gates
/// opened, and the boot cleanup deleted the `__dgmigrate_*` routes.
#[tokio::test]
async fn a_jobs_db_that_no_key_opens_stops_the_boot_and_is_kept() {
    let mut server = TestServer::builder()
        .auth("testkey", "testsecret")
        .env("DGP_CONFIG_DB_KEY", KEY_GOOD)
        .build()
        .await;
    server.kill();
    let dir = data_dir(&server);
    let jobs_path = dir.join("deltaglider_jobs.db");
    // Job state that must survive (a stand-in for a running migrate).
    deltaglider_proxy::config_db::JobsDb::open_or_create(&jobs_path, KEY_GOOD)
        .expect("jobs DB")
        .listener_cursor_advance("replication", 7, 1)
        .expect("cursor");
    // The crash: only the config DB moved to the new key.
    deltaglider_proxy::config_db::rekey_file(
        &dir.join("deltaglider_config.db"),
        KEY_GOOD,
        KEY_WRONG,
    )
    .expect("rekey the config DB");

    let (status, output) = server
        .spawn_expect_exit(&[("DGP_CONFIG_DB_KEY", KEY_WRONG)], 30)
        .await;
    assert!(
        status.is_some_and(|s| !s.success()),
        "the boot must stop (status {status:?}): {output}"
    );
    assert!(
        output.contains("DGP_CONFIG_DB_KEY_PREVIOUS"),
        "the error must say how to fix it: {output}"
    );
    let parked: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.contains(".unreadable-"))
        .collect();
    assert!(parked.is_empty(), "the jobs DB was parked: {parked:?}");
    assert_eq!(replication_cursor(&jobs_path), 7, "the job state is lost");

    // With the previous key back, the boot moves the jobs DB to the new key
    // and keeps its rows.
    server
        .respawn_with_env(&[
            ("DGP_CONFIG_DB_KEY", KEY_WRONG),
            ("DGP_CONFIG_DB_KEY_PREVIOUS", KEY_GOOD),
        ])
        .await;
    server.kill();
    assert!(deltaglider_proxy::config_db::probe_key(&jobs_path, KEY_WRONG).unwrap());
    let cursor = deltaglider_proxy::config_db::JobsDb::open_or_create(&jobs_path, KEY_WRONG)
        .unwrap()
        .listener_cursor_load("replication")
        .unwrap();
    assert_eq!(cursor, 7);
}

fn replication_cursor(jobs_path: &std::path::Path) -> i64 {
    deltaglider_proxy::config_db::JobsDb::open_or_create(jobs_path, KEY_GOOD)
        .expect("the jobs DB opens with the config DB key")
        .listener_cursor_load("replication")
        .expect("cursor")
}

/// A key-mismatch boot does not touch the jobs DB; the boot with the right
/// key finds it as it was.
#[tokio::test]
async fn a_mismatch_boot_leaves_the_jobs_db_alone() {
    let mut server = TestServer::builder()
        .auth("testkey", "testsecret")
        .env("DGP_CONFIG_DB_KEY", KEY_GOOD)
        .build()
        .await;
    let endpoint = server.endpoint();
    create_alice(&endpoint).await;
    let dir = data_dir(&server);
    let jobs_path = dir.join("deltaglider_jobs.db");
    server.kill();

    // A job row in the jobs DB, as the workers write it.
    {
        let conn = deltaglider_proxy::sqlite_open::open(&jobs_path).unwrap();
        conn.pragma_update(None, "key", KEY_GOOD).unwrap();
        conn.execute(
            "INSERT INTO listener_cursors (listener_name, last_event_id) VALUES ('replication', 777)",
            [],
        )
        .unwrap();
    }
    assert_eq!(replication_cursor(&jobs_path), 777);

    // A wrong key locks the node and leaves the jobs DB alone.
    let jobs_bytes = std::fs::read(&jobs_path).unwrap();
    server
        .respawn_with_env(&[("DGP_CONFIG_DB_KEY", KEY_WRONG)])
        .await;
    assert_locked(&whoami(&endpoint).await, "wrong-key boot");
    server.kill();
    assert_eq!(std::fs::read(&jobs_path).unwrap(), jobs_bytes);

    // The right key brings both back.
    server
        .respawn_with_env(&[("DGP_CONFIG_DB_KEY", KEY_GOOD)])
        .await;
    let who = whoami(&endpoint).await;
    assert_ne!(who["config_db_mismatch"], true, "{who}");
    server.kill();
    assert_eq!(replication_cursor(&jobs_path), 777);
}

/// A live config DB below schema v29 ends the boot with the "open it with
/// 2.2.3" text. It is no key mismatch: no `.db.bak`, and the file stays as it
/// was.
#[tokio::test]
async fn a_boot_on_a_v28_config_db_exits_and_leaves_the_file() {
    let mut server = TestServer::builder()
        .auth("testkey", "testsecret")
        .env("DGP_CONFIG_DB_KEY", KEY_GOOD)
        .build()
        .await;
    create_alice(&server.endpoint()).await;
    let dir = data_dir(&server);
    let db_path = dir.join("deltaglider_config.db");
    server.kill();
    {
        let conn = deltaglider_proxy::sqlite_open::open(&db_path).unwrap();
        conn.pragma_update(None, "key", KEY_GOOD).unwrap();
        conn.pragma_update(None, "user_version", 28).unwrap();
    }
    let before = std::fs::read(&db_path).unwrap();

    let (status, output) = server
        .spawn_expect_exit(&[("DGP_CONFIG_DB_KEY", KEY_GOOD)], 60)
        .await;
    let status = status.expect("the proxy must exit");
    assert!(!status.success(), "exit status {status:?}\n{output}");
    assert!(
        output.contains("schema v28") && output.contains("2.2.3"),
        "the boot error must say to open the DB with 2.2.3:\n{output}"
    );
    assert_eq!(std::fs::read(&db_path).unwrap(), before, "the file changed");
    assert!(!dir.join("deltaglider_config.db.bak").exists());
    assert!(!dir.join("deltaglider_config.db.discarded").exists());
}

/// Ready status and its body.
async fn ready(endpoint: &str) -> (u16, serde_json::Value) {
    let r = reqwest::Client::new()
        .get(format!("{endpoint}/_/ready"))
        .send()
        .await
        .expect("ready request");
    (r.status().as_u16(), r.json().await.expect("ready JSON"))
}

/// Boot 1 with the key file, alice and a group; boot 2 with a different
/// key in the key file (the good DB goes to `.db.bak`). Returns the
/// original key.
async fn park_with_a_wrong_key_file(server: &mut TestServer) -> String {
    let endpoint = server.endpoint();
    create_alice(&endpoint).await;
    let admin = admin_http_client(&endpoint).await;
    let resp = admin
        .post(format!("{endpoint}/_/api/admin/groups"))
        .json(&json!({ "name": "team", "permissions": [] }))
        .send()
        .await
        .expect("create group");
    assert!(
        resp.status().is_success(),
        "create group: {}",
        resp.status()
    );
    let dir = data_dir(server);
    let key_path = dir.join("deltaglider_config.db.key");
    server.kill();
    let original = std::fs::read_to_string(&key_path).expect("first boot writes the key file");
    std::fs::write(&key_path, KEY_WRONG).unwrap();
    server.respawn_with_env(&[]).await;
    assert_locked(&whoami(&endpoint).await, "boot 2 (wrong key file)");
    assert!(dir.join("deltaglider_config.db.bak").exists());
    original
}

async fn assert_recovered(server: &TestServer, ctx: &str) {
    let endpoint = server.endpoint();
    let (code, body) = ready(&endpoint).await;
    assert_eq!(code, 200, "{ctx}: ready must answer 200: {body}");
    let who = whoami(&endpoint).await;
    assert_ne!(who["config_db_mismatch"], true, "{ctx}: {who}");
    let names = user_names(&admin_http_client(&endpoint).await, &endpoint).await;
    assert!(names.iter().any(|n| n == "alice"), "{ctx}: got {names:?}");
    assert!(
        !data_dir(server).join("deltaglider_config.db.bak").exists(),
        "{ctx}: the promote must consume .db.bak"
    );
}

/// `POST /recover-db` with `key`: status and body.
async fn recover_db(endpoint: &str, key: &str) -> (u16, serde_json::Value) {
    let resp = reqwest::Client::new()
        .post(format!("{endpoint}/_/api/admin/recover-db"))
        .json(&json!({ "config_db_key": key }))
        .send()
        .await
        .expect("recover-db");
    (
        resp.status().as_u16(),
        resp.json().await.expect("recover-db JSON"),
    )
}

fn staged_key_path(server: &TestServer) -> std::path::PathBuf {
    data_dir(server).join("deltaglider_config.db.recovery-key")
}

/// S31-1: the operator puts the original key back in the key file and
/// restarts, as the log line says. The boot must promote `.db.bak`.
#[tokio::test]
async fn restoring_the_original_key_file_promotes_the_backup() {
    let mut server = TestServer::builder()
        .auth("testkey", "testsecret")
        .build()
        .await;
    let original = park_with_a_wrong_key_file(&mut server).await;
    let key_path = data_dir(&server).join("deltaglider_config.db.key");
    server.kill();
    std::fs::write(&key_path, &original).unwrap();
    server.respawn_with_env(&[]).await;
    assert_recovered(&server, "restart with the original key file").await;
}

/// The wizard with the original key while the wrong key stays in the key
/// file: its success must bring the DB back on the next start.
#[tokio::test]
async fn the_wizard_with_the_original_key_recovers_with_the_wrong_key_file() {
    let mut server = TestServer::builder()
        .auth("testkey", "testsecret")
        .build()
        .await;
    let original = park_with_a_wrong_key_file(&mut server).await;
    let endpoint = server.endpoint();
    let (code, body) = recover_db(&endpoint, original.trim()).await;
    assert_eq!(
        (code, body["success"].as_bool()),
        (200, Some(true)),
        "{body}"
    );
    assert_eq!(body["restart_required"], true, "{body}");
    assert!(
        staged_key_path(&server).exists(),
        "success without an effect"
    );
    server.respawn_with_env(&[]).await;
    assert_recovered(&server, "wizard, wrong key file kept").await;
    assert!(
        !staged_key_path(&server).exists(),
        "an unlocked boot removes the staged key"
    );
    // The DB moved to the key in the key file: the next start needs nothing else.
    server.respawn_with_env(&[]).await;
    assert_recovered(&server, "second start after the wizard").await;
}

/// The wizard with the original key, then the original key back in the key
/// file: the next start recovers too.
#[tokio::test]
async fn the_wizard_then_the_original_key_file_recovers() {
    let mut server = TestServer::builder()
        .auth("testkey", "testsecret")
        .build()
        .await;
    let original = park_with_a_wrong_key_file(&mut server).await;
    let (code, body) = recover_db(&server.endpoint(), original.trim()).await;
    assert_eq!(code, 200, "{body}");
    let key_path = data_dir(&server).join("deltaglider_config.db.key");
    server.kill();
    std::fs::write(&key_path, &original).unwrap();
    server.respawn_with_env(&[]).await;
    assert_recovered(&server, "wizard, then the original key file").await;
    assert!(!staged_key_path(&server).exists());
}

/// A node with no IAM rows (legacy credentials only), as in S31-1: the
/// original key back in the key file must promote the backup.
#[tokio::test]
async fn a_backup_without_iam_rows_is_promoted_by_the_original_key() {
    let mut server = TestServer::builder()
        .auth("testkey", "testsecret")
        .build()
        .await;
    let endpoint = server.endpoint();
    let dir = data_dir(&server);
    let key_path = dir.join("deltaglider_config.db.key");
    server.kill();
    let original = std::fs::read_to_string(&key_path).expect("first boot writes the key file");
    std::fs::write(&key_path, KEY_WRONG).unwrap();
    server.respawn_with_env(&[]).await;
    assert_locked(&whoami(&endpoint).await, "wrong key file");
    assert!(dir.join("deltaglider_config.db.bak").exists());
    server.kill();
    std::fs::write(&key_path, &original).unwrap();
    server.respawn_with_env(&[]).await;
    let (code, body) = ready(&endpoint).await;
    assert_eq!(code, 200, "the original key must unlock the node: {body}");
    assert!(!dir.join("deltaglider_config.db.bak").exists());
    let client = server.s3_client().await;
    client
        .put_object()
        .bucket(server.bucket())
        .key("recovered.bin")
        .body(aws_sdk_s3::primitives::ByteStream::from(b"ok".to_vec()))
        .send()
        .await
        .expect("S3 PUT after recovery");
}

/// With a sync bucket the wizard keeps no key (a promote would move the
/// shared DB to this node's key): 409, no file. The right env key recovers.
#[tokio::test]
async fn with_a_sync_bucket_the_wizard_stages_nothing() {
    skip_unless_minio!();
    let sync_key = format!("mismatch-sync/{}.db", uuid::Uuid::new_v4());
    let mut server = TestServer::builder()
        .auth("testkey", "testsecret")
        .s3_endpoint(&common::minio_endpoint_url())
        .bucket(common::MINIO_BUCKET)
        .config_sync_bucket(common::MINIO_BUCKET)
        .config_sync_object_key(&sync_key)
        .env("DGP_CONFIG_DB_KEY", KEY_GOOD)
        .build()
        .await;
    let endpoint = server.endpoint();
    create_alice(&endpoint).await;
    server
        .respawn_with_env(&[("DGP_CONFIG_DB_KEY", KEY_WRONG)])
        .await;
    assert_locked(&whoami(&endpoint).await, "wrong env key with sync");
    let (code, body) = recover_db(&endpoint, KEY_GOOD).await;
    assert_eq!(code, 409, "{body}");
    assert_eq!(body["success"], false, "{body}");
    assert!(
        body["error"]
            .as_str()
            .unwrap_or("")
            .contains("DGP_CONFIG_DB_KEY"),
        "{body}"
    );
    assert!(!staged_key_path(&server).exists(), "nothing is staged");
    server
        .respawn_with_env(&[("DGP_CONFIG_DB_KEY", KEY_GOOD)])
        .await;
    assert_recovered(&server, "right env key with sync").await;
}

/// While the node is locked, a change of IAM state is refused (503) and
/// lands nowhere; the wizard then still brings the DB back.
#[tokio::test]
async fn an_iam_write_while_locked_is_refused_and_the_wizard_still_recovers() {
    common::expect_server_errors("an IAM write while the config DB is locked answers 503");
    let mut server = TestServer::builder()
        .auth("testkey", "testsecret")
        .build()
        .await;
    let original = park_with_a_wrong_key_file(&mut server).await;
    let endpoint = server.endpoint();
    let admin = admin_http_client(&endpoint).await;
    let resp = admin
        .post(format!("{endpoint}/_/api/admin/groups"))
        .json(&json!({ "name": "interim", "permissions": [] }))
        .send()
        .await
        .expect("create group");
    let code = resp.status().as_u16();
    let text = resp.text().await.unwrap();
    assert_eq!(code, 503, "a write while locked must be refused: {text}");
    assert!(text.contains("locked"), "{text}");
    // The IAM import goes through the same refusal.
    let yaml = "access:\n  iam_users:\n    - name: bob\n      access_key_id: BOBKEY0123456789AB\n      secret_access_key: bob-secret-0123456789\n      permissions: []\n";
    let resp = admin
        .post(format!(
            "{endpoint}/_/api/admin/config/declarative-iam-apply"
        ))
        .header("if-match", "*")
        .json(&json!({ "yaml": yaml }))
        .send()
        .await
        .expect("IAM import");
    let code = resp.status().as_u16();
    let text = resp.text().await.unwrap();
    assert_eq!(
        code, 503,
        "an IAM import while locked must be refused: {text}"
    );
    let (code, body) = recover_db(&endpoint, original.trim()).await;
    assert_eq!(code, 200, "{body}");
    server.respawn_with_env(&[]).await;
    assert_recovered(&server, "wizard after a refused write while locked").await;
}

/// Remove the mark of the placeholder (an older release, or a crash before the mark).
fn unmark_placeholder(server: &TestServer) {
    let db_path = data_dir(server).join("deltaglider_config.db");
    let db = deltaglider_proxy::config_db::ConfigDb::open_or_create(&db_path, KEY_WRONG).unwrap();
    assert!(db.is_placeholder().unwrap());
    db.clear_placeholder_mark().unwrap();
}

/// An unmarked placeholder under the wrong key file, and the original key in
/// `DGP_CONFIG_DB_KEY`: the placeholder moves to the env key, keeps its salt,
/// so the park record still proves it and the backup replaces it.
#[tokio::test]
async fn an_unmarked_placeholder_loses_to_the_backup_under_the_env_key() {
    let mut server = TestServer::builder()
        .auth("testkey", "testsecret")
        .build()
        .await;
    let original = park_with_a_wrong_key_file(&mut server).await;
    server.kill();
    unmark_placeholder(&server);
    server
        .respawn_with_env(&[("DGP_CONFIG_DB_KEY", original.trim())])
        .await;
    assert_recovered(&server, "env key over an unmarked placeholder").await;
}

/// A live DB that is not the placeholder of the park (here a new empty DB
/// in its place, as a release before the park record leaves it) is never
/// replaced: the wizard refuses, the original key does not unlock, and the
/// backup is reported as stray and kept.
#[tokio::test]
async fn a_live_db_that_is_not_the_parked_placeholder_is_never_replaced() {
    let mut server = TestServer::builder()
        .auth("testkey", "testsecret")
        .build()
        .await;
    let original = park_with_a_wrong_key_file(&mut server).await;
    let dir = data_dir(&server);
    let db_path = dir.join("deltaglider_config.db");
    let key_path = dir.join("deltaglider_config.db.key");
    server.kill();
    std::fs::remove_file(&db_path).unwrap();
    drop(deltaglider_proxy::config_db::ConfigDb::open_or_create(&db_path, KEY_WRONG).unwrap());
    server.respawn_with_env(&[]).await;
    let endpoint = server.endpoint();
    assert_locked(&whoami(&endpoint).await, "a new empty live DB");
    let (code, body) = recover_db(&endpoint, original.trim()).await;
    assert_eq!(code, 409, "{body}");
    assert!(
        body["error"].as_str().unwrap_or("").contains("placeholder"),
        "{body}"
    );
    assert!(!staged_key_path(&server).exists(), "nothing is staged");
    server.kill();
    std::fs::write(&key_path, &original).unwrap();
    server.respawn_with_env(&[]).await;
    assert_locked(
        &whoami(&endpoint).await,
        "the original key without the proof",
    );
    let (code, body) = ready(&endpoint).await;
    assert_eq!(code, 503, "{body}");
    assert_eq!(body["config_db_backup"], "stray", "{body}");
    assert!(dir.join("deltaglider_config.db.bak").exists());
    assert!(!dir.join("deltaglider_config.db.discarded").exists());
}

/// The park record, not the mark, proves the placeholder: without its mark
/// (a crash before the mark, or an edit) the wizard still recovers.
#[tokio::test]
async fn an_unmarked_placeholder_is_proven_by_the_park_record() {
    let mut server = TestServer::builder()
        .auth("testkey", "testsecret")
        .build()
        .await;
    let original = park_with_a_wrong_key_file(&mut server).await;
    let endpoint = server.endpoint();
    let (code, body) = ready(&endpoint).await;
    assert_eq!(body["config_db_backup"], "parked", "{code}: {body}");
    server.kill();
    unmark_placeholder(&server);
    server.respawn_with_env(&[]).await;
    assert_locked(&whoami(&endpoint).await, "unmarked placeholder");
    let (code, body) = recover_db(&endpoint, original.trim()).await;
    assert_eq!(code, 200, "{body}");
    server.respawn_with_env(&[]).await;
    assert_recovered(&server, "wizard over an unmarked placeholder").await;
    let (_, body) = ready(&endpoint).await;
    assert!(body.get("config_db_backup").is_none(), "{body}");
}

/// The operator removes `.db.bak` (and the jobs DB) and keeps the wrong key: the placeholder
/// becomes the working DB, so it loses its mark and takes writes again.
#[tokio::test]
async fn a_placeholder_without_a_backup_becomes_the_working_db() {
    let mut server = TestServer::builder()
        .auth("testkey", "testsecret")
        .build()
        .await;
    park_with_a_wrong_key_file(&mut server).await;
    let dir = data_dir(&server);
    let db_path = dir.join("deltaglider_config.db");
    server.kill();
    {
        let db =
            deltaglider_proxy::config_db::ConfigDb::open_or_create(&db_path, KEY_WRONG).unwrap();
        assert!(
            db.is_placeholder().unwrap(),
            "the park boot marks its placeholder"
        );
    }
    // The jobs DB has the original key too: the operator gives up both.
    std::fs::remove_file(dir.join("deltaglider_config.db.bak")).unwrap();
    std::fs::remove_file(dir.join("deltaglider_jobs.db")).unwrap();
    server.respawn_with_env(&[]).await;
    let endpoint = server.endpoint();
    let (code, body) = ready(&endpoint).await;
    assert_eq!(code, 200, "{body}");
    create_alice(&endpoint).await;
    server.kill();
    let db = deltaglider_proxy::config_db::ConfigDb::open_or_create(&db_path, KEY_WRONG).unwrap();
    assert!(
        !db.is_placeholder().unwrap(),
        "the working DB keeps the mark"
    );
}

/// Delete the user `name` through the admin API.
async fn delete_user(endpoint: &str, name: &str) {
    let admin = admin_http_client(endpoint).await;
    let users: serde_json::Value = admin
        .get(format!("{endpoint}/_/api/admin/users"))
        .send()
        .await
        .expect("list users")
        .json()
        .await
        .expect("users JSON");
    let id = users
        .as_array()
        .expect("users array")
        .iter()
        .find(|u| u["name"] == name)
        .and_then(|u| u["id"].as_i64())
        .expect("the user exists");
    let resp = admin
        .delete(format!("{endpoint}/_/api/admin/users/{id}"))
        .header("if-match", "*")
        // Open access: the delete of the last user asks for the open-access token.
        .header("x-dgp-confirm-open-access", "open")
        .send()
        .await
        .expect("delete user");
    assert!(resp.status().is_success(), "delete user: {}", resp.status());
}

/// A manual copy of the working DB is not the backup of a park: after every
/// IAM row is deleted, the next start never brings the deleted user back.
#[tokio::test]
async fn a_stale_backup_never_brings_back_deleted_users() {
    // Open access: with a bootstrap pair the last user delete adds `legacy-admin`.
    let mut server = TestServer::builder().open_access().build().await;
    let endpoint = server.endpoint();
    create_alice(&endpoint).await;
    let dir = data_dir(&server);
    let db_path = dir.join("deltaglider_config.db");
    let bak_path = dir.join("deltaglider_config.db.bak");
    server.kill();
    std::fs::copy(&db_path, &bak_path).unwrap();
    server.respawn_with_env(&[]).await;
    let (code, body) = ready(&endpoint).await;
    assert_eq!(code, 200, "a stray backup next to users: {body}");
    delete_user(&endpoint, "alice").await;
    server.respawn_with_env(&[]).await;
    let names = user_names(&admin_http_client(&endpoint).await, &endpoint).await;
    assert!(
        !names.iter().any(|n| n == "alice"),
        "a stale backup brought back a deleted user: {names:?}"
    );
    assert!(bak_path.exists(), "a stray backup is never deleted");
    assert!(!dir.join("deltaglider_config.db.discarded").exists());
    let (code, body) = ready(&endpoint).await;
    assert_eq!(body["config_db_backup"], "stray", "{body}");
    // No IAM rows next to a backup with rows: fail closed.
    assert_eq!(code, 503, "{body}");
    assert_locked(
        &whoami(&endpoint).await,
        "0 IAM rows next to a stray backup",
    );
}

/// A locked start keeps the sync base that its keyring does not open; the
/// recovery then moves it to the key of the start.
#[tokio::test]
async fn a_locked_start_keeps_the_sync_base_and_the_recovery_heals_it() {
    let mut server = TestServer::builder()
        .auth("testkey", "testsecret")
        .build()
        .await;
    let endpoint = server.endpoint();
    create_alice(&endpoint).await;
    let dir = data_dir(&server);
    let key_path = dir.join("deltaglider_config.db.key");
    let base_path = dir.join("deltaglider_config.db.sync-base");
    server.kill();
    let original = std::fs::read_to_string(&key_path).expect("first boot writes the key file");
    std::fs::copy(dir.join("deltaglider_config.db"), &base_path).unwrap();
    let base = std::fs::read(&base_path).unwrap();
    std::fs::write(&key_path, KEY_WRONG).unwrap();
    server.respawn_with_env(&[]).await;
    assert_locked(&whoami(&endpoint).await, "wrong key file");
    // Each locked start after the park opens the placeholder, and the open heals companions.
    server.respawn_with_env(&[]).await;
    assert_locked(
        &whoami(&endpoint).await,
        "second start with the wrong key file",
    );
    assert!(
        std::fs::read(&base_path).ok().as_deref() == Some(base.as_slice()),
        "a locked start must keep the sync base as it is"
    );
    let (code, body) = recover_db(&endpoint, original.trim()).await;
    assert_eq!(code, 200, "{body}");
    server.respawn_with_env(&[]).await;
    assert_recovered(&server, "wizard with a sync base").await;
    assert!(
        deltaglider_proxy::config_db::probe_key(&base_path, KEY_WRONG).unwrap(),
        "the recovery moves the sync base to the key of the start"
    );
}

/// A backup that opens but whose IAM count fails is unusable: an empty live
/// DB next to it keeps the node locked.
#[tokio::test]
async fn a_backup_whose_row_count_fails_keeps_the_node_locked() {
    let mut server = TestServer::builder()
        .auth("testkey", "testsecret")
        .build()
        .await;
    let endpoint = server.endpoint();
    let dir = data_dir(&server);
    let key = std::fs::read_to_string(dir.join("deltaglider_config.db.key"))
        .expect("first boot writes the key file");
    let bak_path = dir.join("deltaglider_config.db.bak");
    server.kill();
    std::fs::copy(dir.join("deltaglider_config.db"), &bak_path).unwrap();
    {
        let conn = rusqlite::Connection::open(&bak_path).unwrap();
        conn.pragma_update(None, "key", key.trim()).unwrap();
        conn.execute_batch("DROP TABLE group_mapping_rules;")
            .unwrap();
    }
    server.respawn_with_env(&[]).await;
    let (code, body) = ready(&endpoint).await;
    assert_eq!(code, 503, "a failed count must not unlock the node: {body}");
    assert_locked(&whoami(&endpoint).await, "a backup whose count fails");
    assert!(bak_path.exists(), "the backup is kept");
}

/// Create the user `name` with full rights.
async fn create_named(endpoint: &str, name: &str) {
    let admin = admin_http_client(endpoint).await;
    let resp = admin
        .post(format!("{endpoint}/_/api/admin/users"))
        .json(&json!({
            "name": name,
            "permissions": [{ "effect": "Allow", "actions": ["*"], "resources": ["*"] }],
        }))
        .send()
        .await
        .expect("create user");
    assert_eq!(resp.status().as_u16(), 201, "create {name}");
}

/// A park whose placeholder became the working DB (its backup was emptied)
/// ends its incident: a copy of the original DB put back later as `.db.bak`
/// matches both salts of the old record, but never rolls the working DB back.
#[tokio::test]
async fn a_placeholder_that_became_the_working_db_is_never_rolled_back() {
    let mut server = TestServer::builder()
        .auth("testkey", "testsecret")
        .build()
        .await;
    let original = park_with_a_wrong_key_file(&mut server).await;
    let endpoint = server.endpoint();
    let dir = data_dir(&server);
    let bak_path = dir.join("deltaglider_config.db.bak");
    let copy = dir.join("original-copy.db");
    server.kill();
    std::fs::copy(&bak_path, &copy).unwrap();
    std::fs::write(&bak_path, b"").unwrap();
    // The jobs DB has the original key too: the operator gives up both.
    std::fs::remove_file(dir.join("deltaglider_jobs.db")).unwrap();
    server.respawn_with_env(&[]).await;
    let (code, body) = ready(&endpoint).await;
    assert_eq!(code, 200, "the placeholder is the working DB now: {body}");
    create_named(&endpoint, "bob").await;
    server.kill();
    std::fs::remove_file(&bak_path).unwrap();
    std::fs::rename(&copy, &bak_path).unwrap();
    // The original key opens the copy; the key file opens the working DB.
    server
        .respawn_with_env(&[("DGP_CONFIG_DB_KEY", original.trim())])
        .await;
    let names = user_names(&admin_http_client(&endpoint).await, &endpoint).await;
    assert!(
        names.iter().any(|n| n == "bob") && !names.iter().any(|n| n == "alice"),
        "an old copy rolled the working DB back: {names:?}"
    );
    assert!(bak_path.exists(), "the stray copy is kept");
    let (code, body) = ready(&endpoint).await;
    assert_eq!(code, 200, "{body}");
    assert_eq!(body["config_db_backup"], "stray", "{body}");
}

/// The ETag of the synced copy at `key`.
async fn sync_object_etag(key: &str) -> Option<String> {
    common::minio_client()
        .await
        .head_object()
        .bucket(common::MINIO_BUCKET)
        .key(key)
        .send()
        .await
        .ok()
        .and_then(|h| h.e_tag().map(str::to_string))
}

/// With a sync bucket, a peer deletes a user while this node is locked. The
/// locked starts keep the merge base, so the pull after the promote is a
/// three-way merge and the user stays deleted here too.
#[tokio::test]
async fn a_delete_on_a_peer_during_the_lock_stays_after_the_recovery() {
    skip_unless_minio!();
    let sync_key = format!("mismatch-sync/{}.db", uuid::Uuid::new_v4());
    let builder = || {
        TestServer::builder()
            .auth("testkey", "testsecret")
            .s3_endpoint(&common::minio_endpoint_url())
            .bucket(common::MINIO_BUCKET)
            .config_sync_bucket(common::MINIO_BUCKET)
            .config_sync_object_key(&sync_key)
            .env("DGP_CONFIG_DB_KEY", KEY_GOOD)
    };
    let mut node = builder().build().await;
    let endpoint = node.endpoint();
    create_alice(&endpoint).await;
    create_named(&endpoint, "bob").await;
    let peer = builder().build().await;
    let peer_endpoint = peer.endpoint();
    let peer_admin = admin_http_client(&peer_endpoint).await;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while !user_names(&peer_admin, &peer_endpoint)
        .await
        .iter()
        .any(|n| n == "bob")
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the peer never saw bob"
        );
        let _ = peer_admin
            .post(format!("{peer_endpoint}/_/api/admin/config/sync-now"))
            .send()
            .await;
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    let base_path = data_dir(&node).join("deltaglider_config.db.sync-base");
    assert!(base_path.exists(), "the node keeps a merge base");
    node.respawn_with_env(&[("DGP_CONFIG_DB_KEY", KEY_WRONG)])
        .await;
    assert_locked(&whoami(&endpoint).await, "wrong env key with sync");
    // A second locked start opens the placeholder, and the open heals companions.
    node.respawn_with_env(&[("DGP_CONFIG_DB_KEY", KEY_WRONG)])
        .await;
    assert!(base_path.exists(), "a locked start keeps the merge base");
    let before = sync_object_etag(&sync_key).await;
    delete_user(&peer_endpoint, "bob").await;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while sync_object_etag(&sync_key).await == before {
        assert!(
            std::time::Instant::now() < deadline,
            "the peer never uploaded"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    node.respawn_with_env(&[("DGP_CONFIG_DB_KEY", KEY_GOOD)])
        .await;
    assert_recovered(&node, "right env key with sync").await;
    let names = user_names(&admin_http_client(&endpoint).await, &endpoint).await;
    assert!(
        !names.iter().any(|n| n == "bob"),
        "a user that the peer deleted during the lock came back: {names:?}"
    );
}

/// A config DB that holds a provider name outside the name rule (an older
/// release wrote it) stops the boot with a message that names the provider.
#[tokio::test]
async fn a_stored_provider_name_outside_the_rule_stops_the_boot() {
    let mut server = TestServer::builder()
        .auth("testkey", "testsecret")
        .build()
        .await;
    let endpoint = server.endpoint();
    let admin = admin_http_client(&endpoint).await;
    let resp = admin
        .post(format!("{endpoint}/_/api/admin/ext-auth/providers"))
        .json(&json!({ "name": "corp", "provider_type": "oidc" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 201);
    let dir = data_dir(&server);
    server.kill();
    let key = std::fs::read_to_string(dir.join("deltaglider_config.db.key")).unwrap();
    {
        let conn = rusqlite::Connection::open(dir.join("deltaglider_config.db")).unwrap();
        conn.pragma_update(None, "key", key.trim()).unwrap();
        conn.execute("UPDATE auth_providers SET name = 'a:b'", [])
            .unwrap();
    }
    let (status, output) = server.spawn_expect_exit(&[], 60).await;
    let status = status.expect("the proxy must exit");
    assert!(!status.success(), "exit status {status:?}\n{output}");
    assert!(
        output.contains("the config DB holds the authentication provider \"a:b\" (id 1)"),
        "{output}"
    );
    assert!(
        !dir.join("deltaglider_config.db.bak").exists(),
        "the DB must stay in place"
    );
}
