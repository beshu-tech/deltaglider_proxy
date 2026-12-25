// SPDX-License-Identifier: BUSL-1.1

//! Comprehensive IAM authorization tests.
//!
//! Tests the permission model as a black box — verifying that each S3 operation
//! checks authorization against the correct resource. This catches the entire
//! class of "operation X accesses resource Y but auth only checks resource Z" bugs.

use crate::common;

use aws_sdk_s3::primitives::ByteStream;
use common::{admin_http_client, TestServer};
use serde_json::json;

/// User credentials returned from IAM user creation.
#[derive(Clone, Debug)]
struct UserCreds {
    access_key_id: String,
    secret_access_key: String,
    id: i64,
}

/// Shared test harness: a server with 4 IAM users.
struct IamTestHarness {
    server: TestServer,
    admin_user: UserCreds,
    reader_user: UserCreds,
    writer_user: UserCreds,
    deny_user: UserCreds,
}

impl IamTestHarness {
    async fn setup() -> Self {
        Self::setup_with_env(&[]).await
    }

    async fn setup_with_env(env: &[(&str, &str)]) -> Self {
        let mut builder = TestServer::builder().auth("bootstrap_key", "bootstrap_secret");
        for (k, v) in env {
            builder = builder.env(k, v);
        }
        let server = builder.build().await;

        let admin_client = admin_http_client(&server.endpoint()).await;

        // Create admin_user: actions=["*"], resources=["*"], effect=Allow
        let admin_user = create_iam_user(
            &admin_client,
            &server,
            "admin_user",
            vec![json!({
                "effect": "Allow",
                "actions": ["*"],
                "resources": ["*"]
            })],
        )
        .await;

        // Create reader_user: actions=["read","list"], resources=["bucket-a/*"], effect=Allow
        let reader_user = create_iam_user(
            &admin_client,
            &server,
            "reader_user",
            vec![json!({
                "effect": "Allow",
                "actions": ["read", "list"],
                "resources": ["bucket-a/*"]
            })],
        )
        .await;

        // Create writer_user: actions=["write","list"], resources=["bucket-b/*"], effect=Allow
        let writer_user = create_iam_user(
            &admin_client,
            &server,
            "writer_user",
            vec![json!({
                "effect": "Allow",
                "actions": ["write", "list"],
                "resources": ["bucket-b/*"]
            })],
        )
        .await;

        // Create deny_user: Allow * on * + Deny delete on *
        let deny_user = create_iam_user(
            &admin_client,
            &server,
            "deny_user",
            vec![
                json!({
                    "effect": "Allow",
                    "actions": ["*"],
                    "resources": ["*"]
                }),
                json!({
                    "effect": "Deny",
                    "actions": ["delete"],
                    "resources": ["*"]
                }),
            ],
        )
        .await;

        // Create buckets that the tests need (using admin_user who has full access)
        let admin_s3 = server
            .s3_client_with_creds(&admin_user.access_key_id, &admin_user.secret_access_key)
            .await;
        let _ = admin_s3.create_bucket().bucket("bucket-a").send().await;
        let _ = admin_s3.create_bucket().bucket("bucket-b").send().await;

        Self {
            server,
            admin_user,
            reader_user,
            writer_user,
            deny_user,
        }
    }

    /// Get an S3 client for a given user.
    async fn client_for(&self, user: &UserCreds) -> aws_sdk_s3::Client {
        self.server
            .s3_client_with_creds(&user.access_key_id, &user.secret_access_key)
            .await
    }
}

/// Create an IAM user via the admin API, returning their credentials.
async fn create_iam_user(
    admin_client: &reqwest::Client,
    server: &TestServer,
    name: &str,
    permissions: Vec<serde_json::Value>,
) -> UserCreds {
    let resp = admin_client
        .post(format!("{}/_/api/admin/users", server.endpoint()))
        .json(&json!({
            "name": name,
            "permissions": permissions
        }))
        .send()
        .await
        .expect("Create user request failed");

    assert_eq!(
        resp.status().as_u16(),
        201,
        "Failed to create user '{}': {}",
        name,
        resp.status()
    );

    let body: serde_json::Value = resp.json().await.unwrap();
    UserCreds {
        access_key_id: body["access_key_id"].as_str().unwrap().to_string(),
        secret_access_key: body["secret_access_key"].as_str().unwrap().to_string(),
        id: body["id"].as_i64().unwrap(),
    }
}

/// Helper: PUT a test object, returns true if successful.
async fn put_succeeds(client: &aws_sdk_s3::Client, bucket: &str, key: &str) -> bool {
    client
        .put_object()
        .bucket(bucket)
        .key(key)
        .body(ByteStream::from(b"test data".to_vec()))
        .send()
        .await
        .is_ok()
}

/// Helper: GET a test object, returns true if successful.
async fn get_succeeds(client: &aws_sdk_s3::Client, bucket: &str, key: &str) -> bool {
    client
        .get_object()
        .bucket(bucket)
        .key(key)
        .send()
        .await
        .is_ok()
}

/// Helper: HEAD a test object, returns true if successful.
async fn head_succeeds(client: &aws_sdk_s3::Client, bucket: &str, key: &str) -> bool {
    client
        .head_object()
        .bucket(bucket)
        .key(key)
        .send()
        .await
        .is_ok()
}

/// Helper: DELETE a test object, returns true if successful.
async fn delete_succeeds(client: &aws_sdk_s3::Client, bucket: &str, key: &str) -> bool {
    client
        .delete_object()
        .bucket(bucket)
        .key(key)
        .send()
        .await
        .is_ok()
}

/// Helper: ListObjectsV2, returns true if successful.
async fn list_succeeds(client: &aws_sdk_s3::Client, bucket: &str) -> bool {
    client.list_objects_v2().bucket(bucket).send().await.is_ok()
}

/// Helper: seed a test object using admin credentials so other users can read it.
async fn seed_object(harness: &IamTestHarness, bucket: &str, key: &str) {
    let admin = harness.client_for(&harness.admin_user).await;
    admin
        .put_object()
        .bucket(bucket)
        .key(key)
        .body(ByteStream::from(b"seed data".to_vec()))
        .send()
        .await
        .expect("Failed to seed test object");
}

// ============================================================================
// Basic permission enforcement
// ============================================================================

#[tokio::test]
async fn test_admin_can_do_everything() {
    let h = IamTestHarness::setup().await;
    let client = h.client_for(&h.admin_user).await;

    // PUT on bucket-a
    assert!(put_succeeds(&client, "bucket-a", "admin/file.txt").await);
    // GET on bucket-a
    assert!(get_succeeds(&client, "bucket-a", "admin/file.txt").await);
    // HEAD on bucket-a
    assert!(head_succeeds(&client, "bucket-a", "admin/file.txt").await);
    // LIST on bucket-a
    assert!(list_succeeds(&client, "bucket-a").await);
    // DELETE on bucket-a
    assert!(delete_succeeds(&client, "bucket-a", "admin/file.txt").await);

    // PUT on bucket-b
    assert!(put_succeeds(&client, "bucket-b", "admin/file.txt").await);
    // GET on bucket-b
    assert!(get_succeeds(&client, "bucket-b", "admin/file.txt").await);
    // LIST on bucket-b
    assert!(list_succeeds(&client, "bucket-b").await);
    // DELETE on bucket-b
    assert!(delete_succeeds(&client, "bucket-b", "admin/file.txt").await);
}

#[tokio::test]
async fn test_reader_can_read_allowed_bucket() {
    let h = IamTestHarness::setup().await;

    // Seed an object so reader can read it
    seed_object(&h, "bucket-a", "reader/file.txt").await;

    let client = h.client_for(&h.reader_user).await;

    // GET on bucket-a works
    assert!(get_succeeds(&client, "bucket-a", "reader/file.txt").await);
    // HEAD on bucket-a works
    assert!(head_succeeds(&client, "bucket-a", "reader/file.txt").await);
    // LIST on bucket-a works
    assert!(list_succeeds(&client, "bucket-a").await);
}

#[tokio::test]
async fn test_reader_cannot_write_allowed_bucket() {
    let h = IamTestHarness::setup().await;
    let client = h.client_for(&h.reader_user).await;

    // PUT on bucket-a should fail — reader has read+list only
    assert!(
        !put_succeeds(&client, "bucket-a", "reader/write-attempt.txt").await,
        "Reader should not be able to write to bucket-a"
    );
}

#[tokio::test]
async fn test_reader_cannot_read_other_bucket() {
    let h = IamTestHarness::setup().await;

    // Seed an object in bucket-b
    seed_object(&h, "bucket-b", "other/file.txt").await;

    let client = h.client_for(&h.reader_user).await;

    // GET on bucket-b should fail — reader only has access to bucket-a
    assert!(
        !get_succeeds(&client, "bucket-b", "other/file.txt").await,
        "Reader should not be able to read from bucket-b"
    );
}

#[tokio::test]
async fn test_reader_cannot_delete() {
    let h = IamTestHarness::setup().await;

    // Seed an object so there's something to delete
    seed_object(&h, "bucket-a", "reader/to-delete.txt").await;

    let client = h.client_for(&h.reader_user).await;

    // DELETE on bucket-a should fail — reader has no delete permission
    assert!(
        !delete_succeeds(&client, "bucket-a", "reader/to-delete.txt").await,
        "Reader should not be able to delete from bucket-a"
    );
}

#[tokio::test]
async fn test_writer_can_write_allowed_bucket() {
    let h = IamTestHarness::setup().await;
    let client = h.client_for(&h.writer_user).await;

    // PUT on bucket-b works
    assert!(put_succeeds(&client, "bucket-b", "writer/file.txt").await);
}

#[tokio::test]
async fn test_writer_cannot_read_other_bucket() {
    let h = IamTestHarness::setup().await;

    // Seed an object in bucket-a
    seed_object(&h, "bucket-a", "writer/file.txt").await;

    let client = h.client_for(&h.writer_user).await;

    // GET on bucket-a should fail — writer only has access to bucket-b
    assert!(
        !get_succeeds(&client, "bucket-a", "writer/file.txt").await,
        "Writer should not be able to read from bucket-a"
    );
}

// ============================================================================
// Cross-operation authorization (catches resource-mismatch bugs)
// ============================================================================

#[tokio::test]
async fn test_copy_requires_source_read_permission() {
    let h = IamTestHarness::setup().await;

    // Seed an object in bucket-a (source)
    seed_object(&h, "bucket-a", "copy-src/file.txt").await;

    let client = h.client_for(&h.writer_user).await;

    // Writer has write on bucket-b but NO read on bucket-a.
    // Copy from bucket-a to bucket-b should fail (no read on source).
    let result = client
        .copy_object()
        .bucket("bucket-b")
        .key("copied/file.txt")
        .copy_source("bucket-a/copy-src/file.txt")
        .send()
        .await;

    assert!(
        result.is_err(),
        "Copy should fail: writer lacks read permission on source bucket-a"
    );
}

#[tokio::test]
async fn test_copy_with_read_on_source_succeeds() {
    let h = IamTestHarness::setup().await;

    // Seed an object in bucket-a (source)
    seed_object(&h, "bucket-a", "copy-src/admin-file.txt").await;

    let client = h.client_for(&h.admin_user).await;

    // Admin has * on * — copy from bucket-a to bucket-b should succeed
    let result = client
        .copy_object()
        .bucket("bucket-b")
        .key("copied/admin-file.txt")
        .copy_source("bucket-a/copy-src/admin-file.txt")
        .send()
        .await;

    assert!(
        result.is_ok(),
        "Admin should be able to copy from bucket-a to bucket-b: {:?}",
        result.err()
    );
}

#[tokio::test]
async fn test_upload_part_copy_requires_source_read() {
    let h = IamTestHarness::setup().await;

    // Seed a source object in bucket-a
    seed_object(&h, "bucket-a", "multipart-src/file.txt").await;

    let client = h.client_for(&h.writer_user).await;

    // Start a multipart upload in bucket-b (writer has write on bucket-b)
    let create = client
        .create_multipart_upload()
        .bucket("bucket-b")
        .key("multipart-dest/file.txt")
        .send()
        .await
        .expect("CreateMultipartUpload should succeed for writer on bucket-b");

    let upload_id = create.upload_id().unwrap();

    // UploadPartCopy from bucket-a — writer lacks read on bucket-a
    let result = client
        .upload_part_copy()
        .bucket("bucket-b")
        .key("multipart-dest/file.txt")
        .upload_id(upload_id)
        .part_number(1)
        .copy_source("bucket-a/multipart-src/file.txt")
        .send()
        .await;

    assert!(
        result.is_err(),
        "UploadPartCopy should fail: writer lacks read on source bucket-a"
    );

    // Abort the multipart upload to clean up
    let _ = client
        .abort_multipart_upload()
        .bucket("bucket-b")
        .key("multipart-dest/file.txt")
        .upload_id(upload_id)
        .send()
        .await;
}

#[tokio::test]
async fn test_copy_to_unauthorized_bucket_fails() {
    let h = IamTestHarness::setup().await;

    // Seed an object in bucket-a (reader can read this)
    seed_object(&h, "bucket-a", "copy-src/reader-file.txt").await;

    let client = h.client_for(&h.reader_user).await;

    // Reader has read on bucket-a but NO write on bucket-b.
    // Copy from bucket-a to bucket-b should fail (no write on dest).
    let result = client
        .copy_object()
        .bucket("bucket-b")
        .key("copied/reader-file.txt")
        .copy_source("bucket-a/copy-src/reader-file.txt")
        .send()
        .await;

    assert!(
        result.is_err(),
        "Copy should fail: reader lacks write permission on destination bucket-b"
    );
}

// ============================================================================
// Deny overrides
// ============================================================================

#[tokio::test]
async fn test_deny_blocks_specific_action() {
    let h = IamTestHarness::setup().await;
    let client = h.client_for(&h.deny_user).await;

    // deny_user has Allow * + Deny delete.
    // Write should succeed
    assert!(
        put_succeeds(&client, "bucket-a", "deny/file.txt").await,
        "deny_user should be able to write"
    );
    // Read should succeed
    assert!(
        get_succeeds(&client, "bucket-a", "deny/file.txt").await,
        "deny_user should be able to read"
    );
    // List should succeed
    assert!(
        list_succeeds(&client, "bucket-a").await,
        "deny_user should be able to list"
    );
    // Delete should fail
    assert!(
        !delete_succeeds(&client, "bucket-a", "deny/file.txt").await,
        "deny_user should NOT be able to delete"
    );
}

#[tokio::test]
async fn test_deny_overrides_allow() {
    let h = IamTestHarness::setup().await;
    let client = h.client_for(&h.deny_user).await;

    // Seed an object to delete
    seed_object(&h, "bucket-b", "deny-override/file.txt").await;

    // deny_user has Allow * on * AND Deny delete on *.
    // The Deny should take precedence.
    assert!(
        !delete_succeeds(&client, "bucket-b", "deny-override/file.txt").await,
        "Deny delete should override Allow * — delete must return 403"
    );
}

/// C7: a user whose delete grant is prefix-scoped (`bucket-a/alice/*`) may
/// use DeleteObjects. The bucket-level gate refused the whole batch before;
/// now the per-key check keeps the user inside the prefix.
#[tokio::test]
async fn test_batch_delete_allowed_for_prefix_scoped_delete() {
    let h = IamTestHarness::setup().await;
    let admin_client = admin_http_client(&h.server.endpoint()).await;
    let alice = create_iam_user(
        &admin_client,
        &h.server,
        "alice_prefix",
        vec![json!({
            "effect": "Allow",
            "actions": ["read", "write", "delete", "list"],
            "resources": ["bucket-a/alice/*"]
        })],
    )
    .await;
    seed_object(&h, "bucket-a", "alice/mine.txt").await;
    seed_object(&h, "bucket-a", "other/theirs.txt").await;

    let key = |k: &str| {
        aws_sdk_s3::types::ObjectIdentifier::builder()
            .key(k)
            .build()
            .unwrap()
    };
    let out = h
        .client_for(&alice)
        .await
        .delete_objects()
        .bucket("bucket-a")
        .delete(
            aws_sdk_s3::types::Delete::builder()
                .objects(key("alice/mine.txt"))
                .objects(key("other/theirs.txt"))
                .build()
                .unwrap(),
        )
        .send()
        .await
        .expect("prefix-scoped delete user may call DeleteObjects");
    let errors = out.errors();
    assert_eq!(
        errors.len(),
        1,
        "only the foreign key is denied: {errors:?}"
    );
    assert_eq!(errors[0].key(), Some("other/theirs.txt"));
    let admin = h.client_for(&h.admin_user).await;
    assert!(admin
        .head_object()
        .bucket("bucket-a")
        .key("other/theirs.txt")
        .send()
        .await
        .is_ok());
    assert!(admin
        .head_object()
        .bucket("bucket-a")
        .key("alice/mine.txt")
        .send()
        .await
        .is_err());
}

/// X-ray H6/H26: batch DeleteObjects must enforce PER-KEY IAM authorization.
/// The middleware only authorizes the bucket-level POST ?delete, so a prefix
/// carve-out (`Allow delete bucket-a/*` + `Deny delete bucket-a/protected/*`)
/// passes the bucket check — without a per-key check the protected key is
/// silently batch-deleted.
#[tokio::test]
async fn test_batch_delete_enforces_prefix_carveout() {
    let h = IamTestHarness::setup().await;
    let admin_client = admin_http_client(&h.server.endpoint()).await;
    let carve_user = create_iam_user(
        &admin_client,
        &h.server,
        "carve_user",
        vec![
            json!({"effect": "Allow", "actions": ["*"], "resources": ["bucket-a/*"]}),
            json!({"effect": "Deny", "actions": ["delete"], "resources": ["bucket-a/protected/*"]}),
        ],
    )
    .await;

    seed_object(&h, "bucket-a", "open/one.txt").await;
    seed_object(&h, "bucket-a", "protected/secret.txt").await;

    let client = h.client_for(&carve_user).await;
    let out = client
        .delete_objects()
        .bucket("bucket-a")
        .delete(
            aws_sdk_s3::types::Delete::builder()
                .objects(
                    aws_sdk_s3::types::ObjectIdentifier::builder()
                        .key("open/one.txt")
                        .build()
                        .unwrap(),
                )
                .objects(
                    aws_sdk_s3::types::ObjectIdentifier::builder()
                        .key("protected/secret.txt")
                        .build()
                        .unwrap(),
                )
                .build()
                .unwrap(),
        )
        .send()
        .await
        .expect("batch delete returns 200 with mixed per-key results");

    // The protected key must be denied; the open key deleted.
    let errors = out.errors();
    assert_eq!(
        errors.len(),
        1,
        "exactly the protected key is denied: {errors:?}"
    );
    assert_eq!(errors[0].key(), Some("protected/secret.txt"));
    assert_eq!(errors[0].code(), Some("AccessDenied"));

    // Protected object must STILL EXIST; open object gone.
    let admin = h.client_for(&h.admin_user).await;
    assert!(
        admin
            .head_object()
            .bucket("bucket-a")
            .key("protected/secret.txt")
            .send()
            .await
            .is_ok(),
        "protected key must survive the batch delete"
    );
    assert!(
        admin
            .head_object()
            .bucket("bucket-a")
            .key("open/one.txt")
            .send()
            .await
            .is_err(),
        "open key should have been deleted"
    );
}

/// Review S14: the per-key checks inside DeleteObjects must see
/// `aws:SourceIp`. A Deny conditioned on the client IP was skipped by the
/// context-free check, so the key was deleted.
/// The test client connects from 127.0.0.1, which is outside 10.0.0.0/8.
#[tokio::test]
async fn test_batch_delete_honors_source_ip_deny() {
    let h = IamTestHarness::setup().await;
    let admin_client = admin_http_client(&h.server.endpoint()).await;
    let ip_user = create_iam_user(
        &admin_client,
        &h.server,
        "ip_user",
        vec![
            json!({"effect": "Allow", "actions": ["*"], "resources": ["bucket-a/*"]}),
            json!({
                "effect": "Deny",
                "actions": ["delete"],
                "resources": ["bucket-a/ipguard/*"],
                "conditions": {"NotIpAddress": {"aws:SourceIp": ["10.0.0.0/8"]}}
            }),
        ],
    )
    .await;
    seed_object(&h, "bucket-a", "ipguard/batch.txt").await;

    let client = h.client_for(&ip_user).await;
    let out = client
        .delete_objects()
        .bucket("bucket-a")
        .delete(
            aws_sdk_s3::types::Delete::builder()
                .objects(
                    aws_sdk_s3::types::ObjectIdentifier::builder()
                        .key("ipguard/batch.txt")
                        .build()
                        .unwrap(),
                )
                .build()
                .unwrap(),
        )
        .send()
        .await
        .expect("batch delete returns 200 with per-key results");
    assert_eq!(
        out.errors().first().and_then(|e| e.code()),
        Some("AccessDenied"),
        "IP-conditioned Deny must block the batch delete: {:?}",
        out.errors()
    );

    let admin = h.client_for(&h.admin_user).await;
    for key in ["ipguard/batch.txt"] {
        assert!(
            admin
                .head_object()
                .bucket("bucket-a")
                .key(key)
                .send()
                .await
                .is_ok(),
            "{key} must survive: the IP-conditioned Deny applies"
        );
    }
}

// ============================================================================
// Disabled user
// ============================================================================

#[tokio::test]
async fn test_disabled_user_rejected() {
    let h = IamTestHarness::setup().await;

    // Create a new user, then disable them via admin API
    let admin_client = admin_http_client(&h.server.endpoint()).await;
    let temp_user = create_iam_user(
        &admin_client,
        &h.server,
        "temp_user",
        vec![json!({
            "effect": "Allow",
            "actions": ["*"],
            "resources": ["*"]
        })],
    )
    .await;

    // Verify the user can access initially
    let client = h.client_for(&temp_user).await;
    assert!(
        list_succeeds(&client, "bucket-a").await,
        "Newly created user should be able to list"
    );

    // Disable the user
    let resp = admin_client
        .put(format!(
            "{}/_/api/admin/users/{}",
            h.server.endpoint(),
            temp_user.id
        ))
        .header("if-match", "*")
        .json(&json!({ "enabled": false }))
        .send()
        .await
        .expect("Disable user request failed");
    assert!(
        resp.status().is_success(),
        "Failed to disable user: {}",
        resp.status()
    );

    // Disabled user should be rejected
    let client = h.client_for(&temp_user).await;
    assert!(
        !list_succeeds(&client, "bucket-a").await,
        "Disabled user should be rejected"
    );
}

// ============================================================================
// Bucket-level operations
// ============================================================================

#[tokio::test]
async fn test_reader_cannot_create_bucket() {
    let h = IamTestHarness::setup().await;
    let client = h.client_for(&h.reader_user).await;

    // CreateBucket requires admin permission
    let result = client.create_bucket().bucket("reader-bucket").send().await;
    assert!(
        result.is_err(),
        "Reader should not be able to create buckets"
    );
}

#[tokio::test]
async fn test_reader_cannot_delete_bucket() {
    let h = IamTestHarness::setup().await;
    let client = h.client_for(&h.reader_user).await;

    // DeleteBucket requires admin permission
    let result = client.delete_bucket().bucket("bucket-a").send().await;
    assert!(
        result.is_err(),
        "Reader should not be able to delete buckets"
    );
}

/// `aws:SourceIp` must not come from a client-written `X-Forwarded-For`.
/// The client connects from 127.0.0.1, which is not a trusted proxy here,
/// so its XFF is forged: the policy must see the TCP peer, outside
/// 10.0.0.0/8. Covers the IAM middleware and the CopyObject source-read
/// check (RequestClientIp).
#[tokio::test]
async fn test_forged_xff_does_not_satisfy_source_ip_condition() {
    let h = IamTestHarness::setup_with_env(&[("DGP_TRUSTED_PROXY_CIDRS", "192.0.2.1/32")]).await;
    let admin_client = admin_http_client(&h.server.endpoint()).await;
    let ip_user = create_iam_user(
        &admin_client,
        &h.server,
        "xff_user",
        vec![
            json!({"effect": "Allow", "actions": ["*"], "resources": ["bucket-a/*"]}),
            json!({
                "effect": "Deny",
                "actions": ["read"],
                "resources": ["bucket-a/ipguard/*"],
                "conditions": {"NotIpAddress": {"aws:SourceIp": ["10.0.0.0/8"]}}
            }),
        ],
    )
    .await;
    seed_object(&h, "bucket-a", "ipguard/secret.txt").await;
    let client = h.client_for(&ip_user).await;

    let got = client
        .get_object()
        .bucket("bucket-a")
        .key("ipguard/secret.txt")
        .customize()
        .mutate_request(|req| {
            req.headers_mut().insert("x-forwarded-for", "10.1.2.3");
        })
        .send()
        .await;
    assert!(got.is_err(), "a forged XFF satisfied aws:SourceIp on GET");

    let copied = client
        .copy_object()
        .bucket("bucket-a")
        .key("open/copied.txt")
        .copy_source("bucket-a/ipguard/secret.txt")
        .customize()
        .mutate_request(|req| {
            req.headers_mut().insert("x-forwarded-for", "10.1.2.3");
        })
        .send()
        .await;
    assert!(
        copied.is_err(),
        "a forged XFF satisfied aws:SourceIp on the CopyObject source read"
    );
}

/// #120: the delta facts of an object (`dg-note`, `dg-delta-size`, ...)
/// depend on its whole folder, so a HEAD shows them only to a reader of
/// the whole folder. A reader of one key gets the object without them.
#[tokio::test]
async fn delta_facts_only_for_a_reader_of_the_whole_folder() {
    let harness = IamTestHarness::setup().await;
    let admin_client = admin_http_client(&harness.server.endpoint()).await;
    let narrow = create_iam_user(
        &admin_client,
        &harness.server,
        "narrow_reader",
        vec![json!({
            "effect": "Allow",
            "actions": ["read"],
            "resources": ["bucket-a/builds/app*"]
        })],
    )
    .await;
    seed_object(&harness, "bucket-a", "builds/app.zip").await;

    let head = |client: aws_sdk_s3::Client| async move {
        client
            .head_object()
            .bucket("bucket-a")
            .key("builds/app.zip")
            .send()
            .await
            .expect("HEAD")
            .metadata()
            .cloned()
            .unwrap_or_default()
    };
    let folder_reader = head(harness.client_for(&harness.reader_user).await).await;
    assert!(folder_reader.contains_key("dg-note"), "{folder_reader:?}");
    let key_reader = head(harness.client_for(&narrow).await).await;
    assert!(!key_reader.contains_key("dg-note"), "{key_reader:?}");
    assert!(key_reader.contains_key("dg-file-size"), "{key_reader:?}");
}

// ============================================================================
// AbortMultipartUpload needs `write` on the key
// ============================================================================

/// Open uploads of `client` on bucket-b.
async fn open_uploads(client: &aws_sdk_s3::Client) -> Vec<String> {
    client
        .list_multipart_uploads()
        .bucket("bucket-b")
        .send()
        .await
        .expect("ListMultipartUploads")
        .uploads()
        .iter()
        .filter_map(|u| u.upload_id().map(str::to_string))
        .collect()
}

async fn start_upload(client: &aws_sdk_s3::Client, key: &str) -> Result<String, String> {
    let create = client
        .create_multipart_upload()
        .bucket("bucket-b")
        .key(key)
        .send()
        .await
        .map_err(|e| format!("{e:?}"))?;
    let id = create.upload_id().unwrap().to_string();
    client
        .upload_part()
        .bucket("bucket-b")
        .key(key)
        .upload_id(&id)
        .part_number(1)
        .body(ByteStream::from(vec![7u8; 1024]))
        .send()
        .await
        .map_err(|e| format!("{e:?}"))?;
    Ok(id)
}

/// A writer without `delete` aborts its own upload, and the slot it held in
/// its share of the open uploads is free again.
#[tokio::test]
async fn writer_aborts_own_upload_and_frees_its_share() {
    common::expect_throttling_only("a second upload over the limit of one is 503 SlowDown");
    let h = IamTestHarness::setup_with_env(&[("DGP_MAX_MULTIPART_UPLOADS", "1")]).await;
    let writer = h.client_for(&h.writer_user).await;

    let id = start_upload(&writer, "mpu/abort.bin").await.unwrap();
    let refused = start_upload(&writer, "mpu/second.bin").await;
    assert!(refused.is_err(), "the limit holds one upload: {refused:?}");

    let raw = common::S3Http::signed(
        &h.writer_user.access_key_id,
        &h.writer_user.secret_access_key,
    )
    .delete(format!(
        "{}/bucket-b/mpu/abort.bin?uploadId={id}",
        h.server.endpoint()
    ))
    .send()
    .await
    .unwrap();
    assert_eq!(raw.status().as_u16(), 204, "{}", raw.text().await.unwrap());
    assert!(open_uploads(&writer).await.is_empty());

    let again = start_upload(&writer, "mpu/second.bin").await;
    assert!(
        again.is_ok(),
        "the share is free after the abort: {again:?}"
    );
}

/// An abort removes only the unfinished parts: an object already stored at
/// the key stays byte-equal.
#[tokio::test]
async fn writer_abort_leaves_the_stored_object_whole() {
    let h = IamTestHarness::setup().await;
    let admin = h.client_for(&h.admin_user).await;
    let stored: Vec<u8> = (0..4096u32).map(|i| (i % 251) as u8).collect();
    admin
        .put_object()
        .bucket("bucket-b")
        .key("mpu/kept.bin")
        .body(ByteStream::from(stored.clone()))
        .send()
        .await
        .unwrap();

    let writer = h.client_for(&h.writer_user).await;
    let id = start_upload(&writer, "mpu/kept.bin").await.unwrap();
    writer
        .abort_multipart_upload()
        .bucket("bucket-b")
        .key("mpu/kept.bin")
        .upload_id(&id)
        .send()
        .await
        .expect("a writer aborts its own upload");

    let body = admin
        .get_object()
        .bucket("bucket-b")
        .key("mpu/kept.bin")
        .send()
        .await
        .unwrap()
        .body
        .collect()
        .await
        .unwrap()
        .into_bytes();
    assert_eq!(body.as_ref(), stored.as_slice());
}

/// `x-id=DeleteObject` next to an `uploadId` is a DeleteObject in s3s: a
/// principal with `write` and no `delete` is still refused, and the object stays.
#[tokio::test]
async fn delete_object_by_operation_id_with_an_upload_id_needs_delete() {
    let h = IamTestHarness::setup().await;
    seed_object(&h, "bucket-b", "mpu/xid.bin").await;
    let writer = h.client_for(&h.writer_user).await;
    let id = start_upload(&writer, "mpu/xid.bin").await.unwrap();

    let raw = common::S3Http::signed(
        &h.writer_user.access_key_id,
        &h.writer_user.secret_access_key,
    )
    .delete(format!(
        "{}/bucket-b/mpu/xid.bin?x-id=DeleteObject&uploadId={id}",
        h.server.endpoint()
    ))
    .send()
    .await
    .unwrap();
    assert_eq!(raw.status().as_u16(), 403, "{}", raw.text().await.unwrap());
    let admin = h.client_for(&h.admin_user).await;
    assert!(head_succeeds(&admin, "bucket-b", "mpu/xid.bin").await);
    assert_eq!(open_uploads(&writer).await, vec![id]);
}

/// A principal with `delete` and no `write` on the key cannot abort.
#[tokio::test]
async fn delete_only_principal_cannot_abort() {
    let h = IamTestHarness::setup().await;
    let admin_client = admin_http_client(&h.server.endpoint()).await;
    let deleter = create_iam_user(
        &admin_client,
        &h.server,
        "deleter_user",
        vec![json!({"effect": "Allow", "actions": ["delete"], "resources": ["bucket-b/*"]})],
    )
    .await;
    let writer = h.client_for(&h.writer_user).await;
    let id = start_upload(&writer, "mpu/other.bin").await.unwrap();

    let result = h
        .client_for(&deleter)
        .await
        .abort_multipart_upload()
        .bucket("bucket-b")
        .key("mpu/other.bin")
        .upload_id(&id)
        .send()
        .await;
    assert!(result.is_err(), "delete alone does not abort an upload");
    assert_eq!(open_uploads(&writer).await, vec![id]);
}
