// SPDX-License-Identifier: BUSL-1.1

//! The key search (`GET /_/api/admin/objects/search`, issue #215): a user
//! finds exactly the keys that its S3 LIST shows, and a cursor resumes only
//! its own search.

use crate::common;

use common::{admin_http_client, TestServer};
use serde_json::{json, Value};

const ADMIN_KEY: &str = "SEARCHADMIN";
const ADMIN_SECRET: &str = "SEARCHADMINSECRET1234";

async fn seed(server: &TestServer, keys: &[String]) {
    let s3 = server.s3_client().await;
    for chunk in keys.chunks(64) {
        futures::future::join_all(chunk.iter().map(|k| {
            s3.put_object()
                .bucket(server.bucket())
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
}

/// A new IAM user with `permissions`: its keys and a browser session.
async fn user(
    admin: &reqwest::Client,
    ep: &str,
    name: &str,
    permissions: Value,
) -> (String, String, reqwest::Client) {
    let before = common::get_iam_version(admin, ep).await;
    let resp = admin
        .post(format!("{ep}/_/api/admin/users"))
        .json(&json!({ "name": name, "permissions": permissions }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 201);
    common::wait_for_iam_rebuild(admin, ep, before).await;
    let user: Value = resp.json().await.unwrap();
    let ak = user["access_key_id"].as_str().unwrap().to_string();
    let sk = user["secret_access_key"].as_str().unwrap().to_string();
    let session = reqwest::Client::builder()
        .cookie_store(true)
        .no_proxy()
        .build()
        .unwrap();
    let resp = session
        .post(format!("{ep}/_/api/admin/session/browser-connect"))
        .json(&json!({
            "access_key_id": ak,
            "secret_access_key": sk,
            "endpoint": ep,
            "bucket": "",
            "region": "us-east-1",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    (ak, sk, session)
}

/// One search request: the status and the body.
async fn search_once(
    client: &reqwest::Client,
    ep: &str,
    bucket: &str,
    prefix: &str,
    q: &str,
    cursor: Option<&str>,
) -> (u16, Value) {
    let mut query = vec![("bucket", bucket), ("prefix", prefix), ("q", q)];
    if let Some(c) = cursor {
        query.push(("cursor", c));
    }
    let resp = client
        .get(format!("{ep}/_/api/admin/objects/search"))
        .query(&query)
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap();
    (
        status,
        serde_json::from_str(&text).unwrap_or(Value::String(text)),
    )
}

/// A whole search: every match, or the status of the first refusal.
async fn search_all(
    client: &reqwest::Client,
    ep: &str,
    bucket: &str,
    prefix: &str,
    q: &str,
) -> Result<Vec<String>, u16> {
    let mut keys = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let (status, body) = search_once(client, ep, bucket, prefix, q, cursor.as_deref()).await;
        if status != 200 {
            return Err(status);
        }
        for m in body["matches"].as_array().unwrap() {
            keys.push(m["key"].as_str().unwrap().to_string());
        }
        if body["complete"] == json!(true) {
            assert!(body["cursor"].is_null(), "{body}");
            return Ok(keys);
        }
        cursor = Some(
            body["cursor"]
                .as_str()
                .expect("a cursor until complete")
                .to_string(),
        );
    }
}

/// Every key the S3 LIST of `client` shows under `prefix`, or the status of a refusal.
async fn list_all(
    client: &aws_sdk_s3::Client,
    bucket: &str,
    prefix: &str,
) -> Result<Vec<String>, u16> {
    let mut keys = Vec::new();
    let mut token: Option<String> = None;
    loop {
        let resp = client
            .list_objects_v2()
            .bucket(bucket)
            .prefix(prefix)
            .set_continuation_token(token.clone())
            .send()
            .await;
        let page = match resp {
            Ok(p) => p,
            Err(e) => return Err(e.raw_response().map(|r| r.status().as_u16()).unwrap_or(0)),
        };
        keys.extend(
            page.contents()
                .iter()
                .filter_map(|o| o.key().map(String::from)),
        );
        match page.next_continuation_token() {
            Some(t) if page.is_truncated() == Some(true) => token = Some(t.to_string()),
            _ => return Ok(keys),
        }
    }
}

/// The search rule of the endpoint, for the LIST side of the comparison.
fn matches(prefix: &str, q: &str, key: &str) -> bool {
    key.strip_prefix(prefix)
        .is_some_and(|rest| rest.to_lowercase().contains(&q.to_lowercase()))
}

/// Per user (prefix-scoped, Deny carve-out, no access to the bucket,
/// list-only, `s3:prefix` and `aws:SourceIp` conditions), the search shows
/// exactly the matching keys of that user's S3 LIST, and a refused LIST is
/// a refused search. No session: no search.
#[tokio::test]
async fn a_search_shows_exactly_what_the_users_list_shows() {
    search_matches_list(TestServer::builder(), "releases").await;
}

/// The same on the S3 backend (MinIO).
#[tokio::test]
async fn a_search_shows_exactly_what_the_users_list_shows_on_s3() {
    skip_unless_minio!();
    let bucket = common::unique_bucket("search");
    let builder = TestServer::builder().s3_endpoint(&common::minio_endpoint_url());
    search_matches_list(builder, &bucket).await;
}

async fn search_matches_list(builder: common::TestServerBuilder, bucket: &str) {
    let server = builder
        .auth(ADMIN_KEY, ADMIN_SECRET)
        .bucket_policy(bucket, "public_prefixes: [\"pub/\"]")
        .bucket(bucket)
        .build()
        .await;
    let ep = server.endpoint();
    let bucket = server.bucket().to_string();
    let admin = admin_http_client(&ep).await;
    let keys: Vec<String> = [
        "dana/Report-A.txt",
        "dana/sub/report-b.txt",
        "dana/x.bin",
        "shared/report-c.txt",
        "shared/secret/report-d.txt",
        "shared/secret/x.bin",
        "pub/report-e.txt",
        "reports.txt",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    seed(&server, &keys).await;

    let read_list =
        |resource: String| json!({"actions": ["read", "list"], "resources": [resource]});
    let users = [
        ("dana", json!([read_list(format!("{bucket}/dana/*"))])),
        (
            "erin",
            json!([
                read_list(format!("{bucket}/*")),
                {"effect": "Deny", "actions": ["read", "list"], "resources": [format!("{bucket}/shared/secret/*")]}
            ]),
        ),
        ("frank", json!([read_list("other-bucket/*".to_string())])),
        (
            "gina",
            json!([{"actions": ["list"], "resources": [format!("{bucket}/*")]}]),
        ),
        (
            "hank",
            json!([
                {"actions": ["list"], "resources": [bucket.clone()],
                 "conditions": {"StringLike": {"s3:prefix": ["", "dana/", "dana/*"]}}},
                {"actions": ["read"], "resources": [format!("{bucket}/dana/*")]}
            ]),
        ),
        (
            "ivy",
            json!([
                read_list(format!("{bucket}/*")),
                {"effect": "Deny", "actions": ["list"], "resources": [format!("{bucket}/shared/*")],
                 "conditions": {"NotIpAddress": {"aws:SourceIp": "10.0.0.0/8"}}}
            ]),
        ),
    ];
    for (name, permissions) in users {
        let (ak, sk, session) = user(&admin, &ep, name, permissions).await;
        let s3 = server.s3_client_with_creds(&ak, &sk).await;
        for (prefix, q) in [
            ("", "report"),
            ("", "REPORT"),
            ("shared/", "report"),
            ("dana/", "sub"),
        ] {
            let listed = list_all(&s3, &bucket, prefix).await.map(|ks| {
                ks.into_iter()
                    .filter(|k| matches(prefix, q, k))
                    .collect::<Vec<_>>()
            });
            let found = search_all(&session, &ep, &bucket, prefix, q).await;
            match (&listed, &found) {
                (Ok(l), Ok(f)) => assert_eq!(f, l, "{name} {prefix:?} {q:?}"),
                (Err(_), Err(status)) => assert_eq!(*status, 403, "{name} {prefix:?}"),
                _ => panic!("{name} {prefix:?} {q:?}: LIST {listed:?}, search {found:?}"),
            }
        }
    }
    // What each user gets, written out.
    let (_, _, dana) = user(
        &admin,
        &ep,
        "dana2",
        json!([read_list(format!("{bucket}/dana/*"))]),
    )
    .await;
    assert_eq!(
        search_all(&dana, &ep, &bucket, "", "report").await,
        Ok(vec![
            "dana/Report-A.txt".to_string(),
            "dana/sub/report-b.txt".to_string()
        ])
    );
    let found = search_all(&admin, &ep, &bucket, "", "secret")
        .await
        .unwrap();
    assert_eq!(found, ["shared/secret/report-d.txt", "shared/secret/x.bin"]);
    // The prefix is the scope: its own text never matches.
    assert_eq!(
        search_all(&admin, &ep, &bucket, "shared/secret/", "secret").await,
        Ok(vec![])
    );
    // No session (an anonymous caller, also on the public prefix): refused.
    let anonymous = reqwest::Client::builder().no_proxy().build().unwrap();
    let (status, _) = search_once(&anonymous, &ep, &bucket, "pub/", "report", None).await;
    assert!(matches!(status, 401 | 403), "{status}");
    // An empty text is refused.
    let (status, _) = search_once(&admin, &ep, &bucket, "", "", None).await;
    assert_eq!(status, 400);
}

/// More matches than one response holds: the first response stops at the
/// cap with a cursor, the next one resumes after it with no gap and no
/// repeat. The cursor works only for its own bucket, prefix and text, and a
/// changed cursor is refused.
#[tokio::test]
async fn the_cursor_resumes_only_its_own_search() {
    let server = TestServer::builder()
        .auth(ADMIN_KEY, ADMIN_SECRET)
        .build()
        .await;
    let ep = server.endpoint();
    let bucket = server.bucket().to_string();
    let admin = admin_http_client(&ep).await;
    let keys: Vec<String> = (0..510).map(|i| format!("logs/app-{i:04}.log")).collect();
    seed(&server, &keys).await;

    let (status, first) = search_once(&admin, &ep, &bucket, "logs/", "app", None).await;
    assert_eq!(status, 200, "{first}");
    assert_eq!(first["matches"].as_array().unwrap().len(), 500);
    assert_eq!(first["complete"], json!(false));
    assert_eq!(first["scanned"], json!(500));
    assert_eq!(first["matches"][0]["size"], json!(1));
    assert!(first["matches"][0]["last_modified"]
        .as_str()
        .unwrap()
        .ends_with('Z'));
    let cursor = first["cursor"].as_str().unwrap().to_string();
    assert!(!cursor.contains("logs/"), "the cursor is sealed: {cursor}");

    let (status, second) = search_once(&admin, &ep, &bucket, "logs/", "app", Some(&cursor)).await;
    assert_eq!(status, 200, "{second}");
    assert_eq!(second["complete"], json!(true));
    let got: Vec<String> = first["matches"]
        .as_array()
        .unwrap()
        .iter()
        .chain(second["matches"].as_array().unwrap())
        .map(|m| m["key"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(got, keys);

    // Another text, prefix or bucket, or a changed cursor: refused, never another start.
    let mut changed = cursor.clone().into_bytes();
    let i = changed.len() / 2;
    changed[i] = if changed[i] == b'A' { b'B' } else { b'A' };
    let changed = String::from_utf8(changed).unwrap();
    for (b, prefix, q, c) in [
        (bucket.as_str(), "logs/", "App", cursor.as_str()),
        (bucket.as_str(), "logs/", "ap", cursor.as_str()),
        (bucket.as_str(), "", "app", cursor.as_str()),
        (bucket.as_str(), "logs/", "app", changed.as_str()),
        (bucket.as_str(), "logs/", "app", "logs/app-0499.log"),
    ] {
        let (status, body) = search_once(&admin, &ep, b, prefix, q, Some(c)).await;
        assert_eq!(status, 400, "{prefix:?} {q:?}: {body}");
        assert!(body.to_string().contains("cursor"), "{body}");
    }
}

/// A search call runs in its request: when the client closes the
/// connection, the call ends and gives back its slot of the session. Two
/// calls that stay connected hold both slots, so a third is refused; two
/// whose connections closed hold none.
#[tokio::test]
async fn a_closed_connection_ends_the_search_call() {
    let server = TestServer::builder()
        .auth(ADMIN_KEY, ADMIN_SECRET)
        .env("DGP_TEST_SEARCH_STALL_MS", "3000")
        .build()
        .await;
    let ep = server.endpoint();
    let bucket = server.bucket().to_string();
    let admin = admin_http_client(&ep).await;
    seed(&server, &["a/x.txt".to_string()]).await;
    let request = |client: &reqwest::Client| {
        client
            .get(format!("{ep}/_/api/admin/objects/search"))
            .query(&[("bucket", bucket.as_str()), ("prefix", ""), ("q", "x")])
    };

    // Connected: both slots are held, a third call waits.
    let running: Vec<_> = (0..2)
        .map(|_| tokio::spawn(request(&admin).send()))
        .collect();
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let third = request(&admin).send().await.unwrap();
    assert_eq!(third.status().as_u16(), 429);
    assert_eq!(third.headers()["retry-after"], "1");
    for call in running {
        assert_eq!(call.await.unwrap().unwrap().status().as_u16(), 200);
    }

    // Closed: the client gives up on both calls and closes their connections.
    for _ in 0..2 {
        let gone = request(&admin)
            .timeout(std::time::Duration::from_millis(500))
            .send()
            .await;
        assert!(gone.is_err_and(|e| e.is_timeout()));
    }
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let started = std::time::Instant::now();
    let third = request(&admin).send().await.unwrap();
    assert_eq!(
        third.status().as_u16(),
        200,
        "a call whose connection closed still holds its slot"
    );
    assert!(started.elapsed() >= std::time::Duration::from_secs(3));
}
