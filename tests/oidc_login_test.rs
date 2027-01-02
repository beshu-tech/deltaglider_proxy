// SPDX-License-Identifier: BUSL-1.1

//! OIDC sign-in end to end, against an identity provider on a private
//! address behind a private CA — the shape of an in-house Keycloak/Dex.
//!
//! The test runs its own minimal IdP over HTTPS (discovery, JWKS, an
//! authorize endpoint that approves at once, a token endpoint that signs an
//! ES256 ID token). The proxy must:
//! - refuse the private issuer at save time without `allow_local`;
//! - with `allow_local` but without the CA, report the TLS cause;
//! - with `ca_cert_path`, complete the login and mint a session;
//! - never echo the client secret.

use crate::common::{admin_http_client, TestServer};
use axum::extract::{Form, Query, State};
use axum::response::{IntoResponse, Redirect};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const CLIENT_ID: &str = "dgp-test-client";
const CLIENT_SECRET: &str = "dgp-test-client-secret-value";

/// How the IdP rotates its signing key.
#[derive(Clone, Copy, PartialEq)]
enum Rotation {
    /// One key, `k1`, for ever.
    None,
    /// The first token is signed with a new key `k2`; the JWKS lists `k2`
    /// (and not `k1`) from then on: a routine rotation.
    Published,
    /// The first token is signed with `k2`, which no JWKS ever lists.
    Unpublished,
}

/// What the token endpoint gets wrong in the ID token.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Tamper {
    None,
    Audience,
    Issuer,
    Expired,
    Nonce,
    UnverifiedEmail,
}

struct Idp {
    /// Set by a test before the sign-in.
    tamper: Mutex<Tamper>,
    issuer: String,
    signing_pem: String,
    jwk: Value,
    rotation: Rotation,
    rotated_pem: String,
    rotated_jwk: Value,
    /// Tokens issued so far.
    token_calls: std::sync::atomic::AtomicUsize,
    /// JWKS requests after the first token was issued.
    jwks_after_token: std::sync::atomic::AtomicUsize,
    /// Authorization code → nonce.
    codes: Mutex<HashMap<String, String>>,
    /// How long the discovery document takes to answer.
    discovery_delay: std::time::Duration,
}

async fn discovery(State(idp): State<Arc<Idp>>) -> Json<Value> {
    tokio::time::sleep(idp.discovery_delay).await;
    let i = &idp.issuer;
    Json(json!({
        "issuer": i,
        "authorization_endpoint": format!("{i}/authorize"),
        "token_endpoint": format!("{i}/token"),
        "jwks_uri": format!("{i}/jwks"),
    }))
}

async fn jwks(State(idp): State<Arc<Idp>>) -> Json<Value> {
    use std::sync::atomic::Ordering::SeqCst;
    let after_token = idp.token_calls.load(SeqCst) > 0;
    if after_token {
        idp.jwks_after_token.fetch_add(1, SeqCst);
    }
    let key = if after_token && idp.rotation == Rotation::Published {
        &idp.rotated_jwk
    } else {
        &idp.jwk
    };
    Json(json!({ "keys": [key] }))
}

/// Approves at once: redirects back with a code bound to the nonce.
async fn authorize(
    State(idp): State<Arc<Idp>>,
    Query(q): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    assert_eq!(q.get("client_id").map(String::as_str), Some(CLIENT_ID));
    let code = format!("code-{}", idp.codes.lock().unwrap().len());
    idp.codes
        .lock()
        .unwrap()
        .insert(code.clone(), q.get("nonce").cloned().unwrap_or_default());
    Redirect::to(&format!(
        "{}?code={code}&state={}",
        q["redirect_uri"],
        urlencoding::encode(&q["state"])
    ))
}

async fn token(
    State(idp): State<Arc<Idp>>,
    Form(f): Form<HashMap<String, String>>,
) -> axum::response::Response {
    if f.get("client_secret").map(String::as_str) != Some(CLIENT_SECRET) {
        return (axum::http::StatusCode::UNAUTHORIZED, "bad client").into_response();
    }
    let Some(nonce) = f
        .get("code")
        .and_then(|c| idp.codes.lock().unwrap().remove(c))
    else {
        return (axum::http::StatusCode::BAD_REQUEST, "bad code").into_response();
    };
    let now = chrono::Utc::now().timestamp();
    let mut claims = json!({
        "iss": idp.issuer, "sub": "u-alice", "aud": CLIENT_ID,
        "iat": now, "exp": now + 300, "nonce": nonce,
        "email": "alice@acme.example", "email_verified": true, "name": "Alice",
    });
    match *idp.tamper.lock().unwrap() {
        Tamper::None => {}
        Tamper::Audience => claims["aud"] = json!("another-client"),
        Tamper::Issuer => claims["iss"] = json!("https://other-issuer.example"),
        Tamper::Expired => {
            claims["iat"] = json!(now - 7200);
            claims["exp"] = json!(now - 3600);
        }
        Tamper::Nonce => claims["nonce"] = json!("another-nonce"),
        Tamper::UnverifiedEmail => claims["email_verified"] = json!(false),
    }
    let (kid, pem) = match idp.rotation {
        Rotation::None => ("k1", &idp.signing_pem),
        _ => ("k2", &idp.rotated_pem),
    };
    let mut header = jsonwebtoken::Header::new(jsonwebtoken::Algorithm::ES256);
    header.kid = Some(kid.into());
    let key = jsonwebtoken::EncodingKey::from_ec_pem(pem.as_bytes()).unwrap();
    let id_token = jsonwebtoken::encode(&header, &claims, &key).unwrap();
    idp.token_calls
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    Json(json!({ "access_token": "at", "token_type": "Bearer", "id_token": id_token }))
        .into_response()
}

/// Starts the IdP on 127.0.0.1 with a leaf certificate from a fresh CA.
/// Returns the issuer URL and the CA certificate (PEM).
async fn start_idp() -> (String, String) {
    start_idp_with_delay(std::time::Duration::ZERO).await
}

async fn start_idp_with_delay(discovery_delay: std::time::Duration) -> (String, String) {
    let (issuer, ca_pem, _) = start_idp_inner(discovery_delay, Rotation::None).await;
    (issuer, ca_pem)
}

async fn start_idp_inner(
    discovery_delay: std::time::Duration,
    rotation: Rotation,
) -> (String, String, Arc<Idp>) {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let ca_key = rcgen::KeyPair::generate().unwrap();
    let mut ca_params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    ca_params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "dgp test CA");
    let ca = ca_params.self_signed(&ca_key).unwrap();
    let leaf_key = rcgen::KeyPair::generate().unwrap();
    let leaf = rcgen::CertificateParams::new(vec!["127.0.0.1".to_string()])
        .unwrap()
        .signed_by(&leaf_key, &rcgen::Issuer::from_params(&ca_params, &ca_key))
        .unwrap();

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let issuer = format!(
        "https://127.0.0.1:{}",
        listener.local_addr().unwrap().port()
    );

    // ES256 signs with P-256 (the rcgen default curve is another one).
    let p256 = || rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
    let (signing, rotated) = (p256(), p256());
    let jwk_of = |key: &rcgen::KeyPair, kid: &str| {
        let raw = key.public_key_raw(); // 0x04 || X || Y
        json!({
            "kty": "EC", "crv": "P-256", "kid": kid, "alg": "ES256", "use": "sig",
            "x": URL_SAFE_NO_PAD.encode(&raw[1..33]),
            "y": URL_SAFE_NO_PAD.encode(&raw[33..65]),
        })
    };
    let idp = Arc::new(Idp {
        tamper: Mutex::new(Tamper::None),
        issuer: issuer.clone(),
        signing_pem: signing.serialize_pem(),
        jwk: jwk_of(&signing, "k1"),
        rotation,
        rotated_pem: rotated.serialize_pem(),
        rotated_jwk: jwk_of(&rotated, "k2"),
        token_calls: Default::default(),
        jwks_after_token: Default::default(),
        codes: Mutex::new(HashMap::new()),
        discovery_delay,
    });
    let app = Router::new()
        .route("/.well-known/openid-configuration", get(discovery))
        .route("/jwks", get(jwks))
        .route("/authorize", get(authorize))
        .route("/token", post(token))
        .with_state(idp.clone());
    let tls = axum_server::tls_rustls::RustlsConfig::from_pem(
        leaf.pem().into_bytes(),
        leaf_key.serialize_pem().into_bytes(),
    )
    .await
    .unwrap();
    tokio::spawn(async move {
        axum_server::from_tcp_rustls(listener, tls)
            .unwrap()
            .serve(app.into_make_service())
            .await
            .unwrap();
    });
    (issuer, ca.pem(), idp)
}

/// A `Set-Cookie` that sets the session cookie, under either of its names
/// (`__Host-dgp_session` where it is `Secure`, `dgp_session` on plain HTTP).
fn is_session_cookie(set_cookie: &str) -> bool {
    set_cookie.starts_with("dgp_session=") || set_cookie.starts_with("__Host-dgp_session=")
}

/// The browser flow: authorize → IdP → callback. Returns the callback's
/// status, its Set-Cookie values and its body.
async fn oauth_login(
    browser: &reqwest::Client,
    ep: &str,
    issuer: &str,
) -> (u16, Vec<String>, String) {
    let r = oauth_callback(browser, ep, issuer).await;
    let status = r.status().as_u16();
    let cookies: Vec<String> = r
        .headers()
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap().to_string())
        .collect();
    let body = r.text().await.unwrap_or_default();
    (status, cookies, body)
}

/// The browser flow up to the callback's answer.
async fn oauth_callback(browser: &reqwest::Client, ep: &str, issuer: &str) -> reqwest::Response {
    let r = browser
        .get(format!("{ep}/_/api/admin/oauth/authorize/corp"))
        .send()
        .await
        .unwrap();
    assert!(r.status().is_redirection(), "authorize: {}", r.status());
    let to_idp = r.headers()["location"].to_str().unwrap().to_string();
    assert!(
        to_idp.starts_with(&format!("{issuer}/authorize?")),
        "{to_idp}"
    );
    let r = browser.get(&to_idp).send().await.unwrap();
    assert!(r.status().is_redirection(), "IdP authorize: {}", r.status());
    let callback = r.headers()["location"].to_str().unwrap().to_string();
    assert!(
        callback.starts_with(&format!("{ep}/_/api/admin/oauth/callback?")),
        "{callback}"
    );
    browser.get(&callback).send().await.unwrap()
}

#[tokio::test]
async fn oidc_login_against_a_private_idp_with_a_private_ca() {
    let (issuer, ca_pem) = start_idp().await;
    let dir = tempfile::tempdir().unwrap();
    let ca_path = dir.path().join("idp-ca.pem");
    std::fs::write(&ca_path, &ca_pem).unwrap();

    let server = TestServer::builder().build().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let providers = format!("{ep}/_/api/admin/ext-auth/providers");
    let provider = |extra: Value| {
        json!({
            "name": "corp", "provider_type": "oidc", "client_id": CLIENT_ID,
            "client_secret": CLIENT_SECRET, "issuer_url": issuer,
            "scopes": "openid email profile", "extra_config": extra,
        })
    };

    // 1. A private issuer without allow_local is refused at save time.
    let r = admin
        .post(&providers)
        .json(&provider(json!({})))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 422);
    let body: Value = r.json().await.unwrap();
    assert!(
        body["message"]
            .as_str()
            .unwrap_or("")
            .contains("allow_local"),
        "{body}"
    );

    // 2. allow_local without the CA: saved (secret not echoed); the test
    //    action names the TLS cause, not only "error sending request".
    let r = admin
        .post(&providers)
        .json(&provider(json!({ "allow_local": true })))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let created: Value = r.json().await.unwrap();
    assert_eq!(created["client_secret"], "****", "{created}");
    let id = created["id"].as_i64().unwrap();
    let test: Value = admin
        .post(format!("{providers}/{id}/test"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(test["success"], false, "{test}");
    let err = test["error"].as_str().unwrap_or("");
    assert!(
        err.to_ascii_lowercase().contains("certificate") || err.contains("UnknownIssuer"),
        "the TLS cause is missing: {err}"
    );

    // 2b. H9: Test Connection runs on the unsaved form. The body's fields
    //     override the saved ones (here: the CA), a blank secret keeps the
    //     saved one, and the saved provider does not change.
    let with_ca = json!({ "extra_config": {
        "allow_local": true, "ca_cert_path": ca_path.display().to_string()
    }, "client_secret": "" });
    let r = admin
        .post(format!("{providers}/{id}/test"))
        .json(&with_ca)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let test: Value = r.json().await.unwrap();
    assert_eq!(test["success"], true, "{test}");
    let test: Value = admin
        .post(format!("{providers}/{id}/test"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        test["success"], false,
        "the saved provider is unchanged: {test}"
    );
    // A provider that is not saved yet (the create form).
    let mut unsaved = provider(json!({
        "allow_local": true, "ca_cert_path": ca_path.display().to_string()
    }));
    unsaved["client_secret"] = json!("");
    let r = admin
        .post(format!("{providers}/test"))
        .json(&unsaved)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let test: Value = r.json().await.unwrap();
    assert_eq!(test["success"], true, "{test}");
    // A form without a client ID fails the test, as a 200 with the cause.
    unsaved["client_id"] = json!("");
    let r = admin
        .post(format!("{providers}/test"))
        .json(&unsaved)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let test: Value = r.json().await.unwrap();
    assert_eq!(test["success"], false, "{test}");
    assert!(
        test["error"].as_str().unwrap_or("").contains("client_id"),
        "{test}"
    );

    // 3. A CA path that does not exist is refused at save time.
    let r = admin
        .put(format!("{providers}/{id}"))
.header("if-match", "*")
        .json(&json!({ "extra_config": { "allow_local": true, "ca_cert_path": "/nonexistent/ca.pem" } }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 422);

    // 4. With the CA, the provider works. A new network policy is a new
    // destination: without a secret in the request the stored one is cleared.
    let policy = json!({ "allow_local": true, "ca_cert_path": ca_path.display().to_string() });
    let r = admin
        .put(format!("{providers}/{id}"))
        .header("if-match", "*")
        .json(&json!({ "extra_config": policy }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let updated: Value = r.json().await.unwrap();
    assert!(updated["client_secret"].is_null(), "{updated}");
    let r = admin
        .put(format!("{providers}/{id}"))
        .header("if-match", "*")
        .json(&json!({ "extra_config": policy, "client_secret": CLIENT_SECRET }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let updated: Value = r.json().await.unwrap();
    assert_eq!(updated["client_secret"], "****", "{updated}");
    let test: Value = admin
        .post(format!("{providers}/{id}/test"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(test["success"], true, "{test}");

    // 5. The browser flow: authorize → IdP → callback → session.
    let browser = reqwest::Client::builder()
        .cookie_store(true)
        .redirect(reqwest::redirect::Policy::none())
        .add_root_certificate(reqwest::Certificate::from_pem(ca_pem.as_bytes()).unwrap())
        .build()
        .unwrap();
    // A first login that no group mapping rule matches is refused, and
    // creates no user: any account at the IdP could sign in otherwise.
    let (status, cookies, body) = oauth_login(&browser, &ep, &issuer).await;
    assert_eq!(status, 403, "callback: {body}");
    assert!(body.contains("Access Denied"), "{body}");
    assert!(
        !cookies
            .iter()
            .any(|c| is_session_cookie(c) && !c.contains("_session=;")),
        "a refused login got a session: {cookies:?}"
    );
    let users = admin
        .get(format!("{ep}/_/api/admin/users"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        !users.contains("Alice"),
        "a refused login made a user: {users}"
    );

    // A rule for Alice's domain admits her. The group grants nothing here.
    let r = admin
        .post(format!("{ep}/_/api/admin/groups"))
        .json(&json!({ "name": "Engineering", "permissions": [] }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let gid = r.json::<Value>().await.unwrap()["id"].as_i64().unwrap();
    let r = admin
        .post(format!("{ep}/_/api/admin/ext-auth/mappings"))
        .json(&json!({ "match_type": "email_domain", "match_value": "acme.example", "group_id": gid }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let (status, cookies, body) = oauth_login(&browser, &ep, &issuer).await;
    assert_eq!(status, 302, "callback: {body}");
    assert!(
        cookies
            .iter()
            .any(|c| is_session_cookie(c) && !c.contains("_session=;")),
        "no session cookie: {cookies:?}"
    );
    let session: Value = browser
        .get(format!("{ep}/_/api/admin/session"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(session["valid"], true, "{session}");

    // auth-5: the OAuth non-admin's browser session reaches the bulk object
    // endpoints, which judge each request by that user's own IAM policy
    // (Alice has none, so the list is refused by policy, not by session kind).
    let r = browser
        .get(format!(
            "{ep}/_/api/admin/objects/list?bucket={}&prefix=x/",
            server.bucket()
        ))
        .send()
        .await
        .unwrap();
    let status = r.status();
    let body = r.text().await.unwrap_or_default();
    assert!(
        !body.contains("admin_session_required"),
        "an OAuth browser session was refused by kind: {status} {body}"
    );
    assert_eq!(status, 403, "{body}");
    assert!(body.contains("may not list"), "{body}");

    // The login provisioned an external user.
    let users: Value = admin
        .get(format!("{ep}/_/api/admin/users"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        users
            .as_array()
            .unwrap()
            .iter()
            .any(|u| u["name"].as_str().unwrap().starts_with("Alice-")
                && u["auth_source"] == "external"),
        "{users}"
    );

    // The list endpoint never shows the secret either.
    let list = admin
        .get(&providers)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!list.contains(CLIENT_SECRET), "{list}");
}

/// B040: starting an OAuth login proves no credential, so it must not clear
/// the per-IP failure counter that guards secret guessing.
#[tokio::test]
async fn oauth_authorize_does_not_reset_the_brute_force_counter() {
    let (issuer, ca_pem) = start_idp().await;
    let dir = tempfile::tempdir().unwrap();
    let ca_path = dir.path().join("idp-ca.pem");
    std::fs::write(&ca_path, &ca_pem).unwrap();
    let server = TestServer::builder()
        .env("DGP_RATE_LIMIT_MAX_ATTEMPTS", "3")
        .env("DGP_RATE_LIMIT_WINDOW_SECS", "60")
        .env("DGP_RATE_LIMIT_LOCKOUT_SECS", "60")
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let r = admin
        .post(format!("{ep}/_/api/admin/ext-auth/providers"))
        .json(&json!({
            "name": "corp", "provider_type": "oidc", "client_id": CLIENT_ID,
            "client_secret": CLIENT_SECRET, "issuer_url": issuer,
            "scopes": "openid email profile",
            "extra_config": { "allow_local": true, "ca_cert_path": ca_path.display().to_string() },
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);

    let anon = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let mut statuses = Vec::new();
    for _ in 0..3 {
        for _ in 0..2 {
            let r = anon
                .post(format!("{ep}/_/api/iam/identity"))
                .json(&json!({ "access_key_id": "AKGUESS", "secret_access_key": "wrong" }))
                .send()
                .await
                .unwrap();
            statuses.push(r.status().as_u16());
        }
        let r = anon
            .get(format!("{ep}/_/api/admin/oauth/authorize/corp"))
            .send()
            .await
            .unwrap();
        // 307 starts the flow; 429 once the lockout covers this IP.
        assert!(
            [307, 429].contains(&r.status().as_u16()),
            "authorize: {}",
            r.status()
        );
    }
    assert!(
        statuses.contains(&429),
        "secret guessing never hit the lockout: {statuses:?}"
    );
}

/// B041/B090/B092, now by design: a provider edit publishes the provider set
/// and starts discovery in the background, so a slow identity provider (2 s
/// here) does not hold the admin request. The request answers at once, so
/// there is no dropped request to lose the steps after the rebuild: the
/// version bump comes with the answer, and a login start works once the
/// background discovery is done.
#[tokio::test]
async fn a_slow_identity_provider_does_not_hold_the_provider_edit() {
    let (issuer, ca_pem) = start_idp_with_delay(std::time::Duration::from_secs(2)).await;
    let dir = tempfile::tempdir().unwrap();
    let ca_path = dir.path().join("idp-ca.pem");
    std::fs::write(&ca_path, &ca_pem).unwrap();
    let server = TestServer::builder().build().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let before = crate::common::get_ext_auth_version(&admin, &ep).await;
    let started = std::time::Instant::now();
    let created = admin
        .post(format!("{ep}/_/api/admin/ext-auth/providers"))
        .timeout(std::time::Duration::from_secs(10))
        .json(&json!({
            "name": "corp", "provider_type": "oidc", "client_id": CLIENT_ID,
            "client_secret": CLIENT_SECRET, "issuer_url": issuer,
            "scopes": "openid email profile",
            "extra_config": { "allow_local": true, "ca_cert_path": ca_path.display().to_string() },
        }))
        .send()
        .await
        .expect("the edit answers");
    assert_eq!(created.status(), 201);
    assert!(
        started.elapsed() < std::time::Duration::from_millis(1500),
        "the edit waited for discovery: {:?}",
        started.elapsed()
    );
    assert!(crate::common::get_ext_auth_version(&admin, &ep).await > before);
    // The background discovery ends: the login start redirects to the IdP.
    let anon = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let r = anon
            .get(format!("{ep}/_/api/admin/oauth/authorize/corp"))
            .send()
            .await
            .unwrap();
        if r.status() == 307 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the login start never worked: {}",
            r.status()
        );
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
}

/// Signs in through an IdP with `rotation`. Returns the callback's status,
/// whether it set a session, and the IdP (for its counters).
async fn login_through_rotating_idp(rotation: Rotation) -> (u16, bool, Arc<Idp>) {
    let login = login_through(rotation, Tamper::None).await;
    (login.status, login.session, login.idp)
}

/// One sign-in through the test IdP, as the browser and the audit log see it.
struct Login {
    status: u16,
    session: bool,
    cache_control: String,
    body: String,
    /// The audit entries after the sign-in.
    audit: Vec<Value>,
    idp: Arc<Idp>,
}

/// Signs in through an IdP with `rotation` whose ID token has `tamper`; a
/// mapping rule matches the user, so only the token decides.
async fn login_through(rotation: Rotation, tamper: Tamper) -> Login {
    let (issuer, ca_pem, idp) = start_idp_inner(std::time::Duration::ZERO, rotation).await;
    *idp.tamper.lock().unwrap() = tamper;
    let dir = tempfile::tempdir().unwrap();
    let ca_path = dir.path().join("idp-ca.pem");
    std::fs::write(&ca_path, &ca_pem).unwrap();
    let server = TestServer::builder().build().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let r = admin
        .post(format!("{ep}/_/api/admin/ext-auth/providers"))
        .json(&json!({
            "name": "corp", "provider_type": "oidc", "client_id": CLIENT_ID,
            "client_secret": CLIENT_SECRET, "issuer_url": issuer,
            "scopes": "openid email profile",
            "extra_config": { "allow_local": true, "ca_cert_path": ca_path.display().to_string() },
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let r = admin
        .post(format!("{ep}/_/api/admin/groups"))
        .json(&json!({ "name": "Engineering", "permissions": [] }))
        .send()
        .await
        .unwrap();
    let gid = r.json::<Value>().await.unwrap()["id"].as_i64().unwrap();
    let r = admin
        .post(format!("{ep}/_/api/admin/ext-auth/mappings"))
        .json(&json!({ "match_type": "email_domain", "match_value": "acme.example", "group_id": gid }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let browser = reqwest::Client::builder()
        .cookie_store(true)
        .redirect(reqwest::redirect::Policy::none())
        .add_root_certificate(reqwest::Certificate::from_pem(ca_pem.as_bytes()).unwrap())
        .build()
        .unwrap();
    let r = oauth_callback(&browser, &ep, &issuer).await;
    let status = r.status().as_u16();
    let session = r
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|c| c.starts_with("dgp_session=") && !c.starts_with("dgp_session=;"));
    let cache_control = r
        .headers()
        .get("cache-control")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let body = r.text().await.unwrap_or_default();
    let audit: Value = admin
        .get(format!("{ep}/_/api/admin/audit?limit=200"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let audit = audit["entries"].as_array().cloned().unwrap_or_default();
    Login {
        status,
        session,
        cache_control,
        body,
        audit,
        idp,
    }
}

/// Every way the provider's answer can be wrong gets one plain sentence,
/// a non-200 status, a page that no cache keeps, and a `login_failed`
/// audit entry with the shape of a wrong password (no code, no token).
#[tokio::test]
async fn a_failed_sign_in_is_plain_not_kept_and_audited() {
    const INVALID: &str = "The sign-in provider's answer was not valid. Sign in again. If it fails again, ask your administrator to check the provider settings.";
    const UNVERIFIED: &str = "The sign-in provider did not confirm your email address. Confirm it at the provider, then sign in again.";
    let cases = [
        (Rotation::None, Tamper::Audience, INVALID),
        (Rotation::None, Tamper::Issuer, INVALID),
        (Rotation::None, Tamper::Expired, INVALID),
        (Rotation::None, Tamper::Nonce, INVALID),
        (Rotation::Unpublished, Tamper::None, INVALID),
        (Rotation::None, Tamper::UnverifiedEmail, UNVERIFIED),
    ];
    for (rotation, tamper, sentence) in cases {
        let case = format!("{tamper:?}/{}", rotation == Rotation::Unpublished);
        let login = login_through(rotation, tamper).await;
        assert!(!login.session, "{case}: a session");
        assert_eq!(login.status, 400, "{case}: {}", login.body);
        assert_eq!(login.cache_control, "no-store", "{case}");
        assert!(
            login.body.contains(&sentence.replace('\'', "&#x27;")),
            "{case}: {}",
            login.body
        );
        for raw in [
            "Invalid",
            "Signature",
            "Nonce mismatch",
            "ID token",
            "JWKS",
            "exchange",
            "code=",
        ] {
            assert!(
                !login.body.contains(raw),
                "{case}: raw term {raw:?} in {}",
                login.body
            );
        }
        let failed: Vec<&Value> = login
            .audit
            .iter()
            .filter(|e| e["action"] == "login_failed")
            .collect();
        assert_eq!(failed.len(), 1, "{case}: {:?}", login.audit);
        assert_eq!(failed[0]["user"], "", "{case}");
        assert_eq!(failed[0]["target"], "corp", "{case}");
        assert_eq!(failed[0]["class"], "traffic", "{case}");
        let text = failed[0].to_string();
        assert!(
            !text.contains("code-") && !text.contains("eyJ"),
            "{case}: {text}"
        );
    }
}

/// The IdP rotated its key after the proxy cached the JWKS: the first ID
/// token carries a `kid` that the cached JWKS lacks (`UnknownSigningKey`).
/// The proxy fetches the JWKS once more and the login succeeds. Without
/// the one retry a rotation blocks every login for the discovery-cache
/// window (1 h).
#[tokio::test]
async fn a_key_rotation_at_the_idp_costs_one_jwks_refresh_not_the_login() {
    use std::sync::atomic::Ordering::SeqCst;
    let (status, session, idp) = login_through_rotating_idp(Rotation::Published).await;
    assert_eq!(status, 302, "the login must survive the rotation");
    assert!(session, "no session after the rotation");
    assert_eq!(
        idp.jwks_after_token.load(SeqCst),
        1,
        "one JWKS refresh after the unknown kid"
    );
}

/// A `kid` that the refreshed JWKS does not list either is refused after
/// that ONE refresh: no loop, no session.
#[tokio::test]
async fn an_unlisted_signing_key_is_refused_after_exactly_one_jwks_refresh() {
    use std::sync::atomic::Ordering::SeqCst;
    let (status, session, idp) = login_through_rotating_idp(Rotation::Unpublished).await;
    assert!(!session, "a token signed by an unlisted key got a session");
    assert_ne!(status, 302, "the login was accepted");
    assert_eq!(
        idp.jwks_after_token.load(SeqCst),
        1,
        "exactly one JWKS refresh"
    );
}

/// An admin signed in through OIDC cannot disable their own user (#213):
/// the session's external identity is the caller, on the batch PATCH and
/// on the one-user PUT alike.
#[tokio::test]
async fn an_oidc_admin_cannot_disable_their_own_user() {
    let (issuer, ca_pem, _idp) = start_idp_inner(std::time::Duration::ZERO, Rotation::None).await;
    let dir = tempfile::tempdir().unwrap();
    let ca_path = dir.path().join("idp-ca.pem");
    std::fs::write(&ca_path, &ca_pem).unwrap();
    let server = TestServer::builder().build().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let r = admin
        .post(format!("{ep}/_/api/admin/ext-auth/providers"))
        .json(&json!({
            "name": "corp", "provider_type": "oidc", "client_id": CLIENT_ID,
            "client_secret": CLIENT_SECRET, "issuer_url": issuer,
            "scopes": "openid email profile",
            "extra_config": { "allow_local": true, "ca_cert_path": ca_path.display().to_string() },
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let provider = r.json::<Value>().await.unwrap()["id"].as_i64().unwrap();
    let r = admin
        .post(format!("{ep}/_/api/admin/groups"))
        .json(
            &json!({ "name": "Admins", "permissions": [{ "actions": ["*"], "resources": ["*"] }] }),
        )
        .send()
        .await
        .unwrap();
    let gid = r.json::<Value>().await.unwrap()["id"].as_i64().unwrap();
    let r = admin
        .post(format!("{ep}/_/api/admin/ext-auth/mappings"))
        .json(&json!({ "match_type": "email_domain", "match_value": "acme.example", "group_id": gid }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let browser = reqwest::Client::builder()
        .cookie_store(true)
        .redirect(reqwest::redirect::Policy::none())
        .add_root_certificate(reqwest::Certificate::from_pem(ca_pem.as_bytes()).unwrap())
        .build()
        .unwrap();
    let (status, _, body) = oauth_login(&browser, &ep, &issuer).await;
    assert_eq!(status, 302, "callback: {body}");

    let users: Value = browser
        .get(format!("{ep}/_/api/admin/users"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let alice_row = users
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["name"].as_str().unwrap().starts_with("Alice-"))
        .unwrap_or_else(|| panic!("{users}"));
    let (alice, alice_name) = (
        alice_row["id"].as_i64().unwrap(),
        alice_row["name"].as_str().unwrap().to_string(),
    );
    // The login's group is an audit line; a new rule gives its group with no sign-in.
    let r = admin
        .post(format!("{ep}/_/api/admin/groups"))
        .json(&json!({ "name": "Late", "permissions": [] }))
        .send()
        .await
        .unwrap();
    let late = r.json::<Value>().await.unwrap()["id"].as_i64().unwrap();
    let r = admin
        .post(format!("{ep}/_/api/admin/ext-auth/mappings"))
        .json(&json!({ "match_type": "email_domain", "match_value": "acme.example", "group_id": late }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let users: Value = admin
        .get(format!("{ep}/_/api/admin/users"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let row = users
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["id"] == alice)
        .unwrap();
    assert_eq!(row["mapped_group_ids"], json!([gid, late]), "{row}");
    assert_eq!(row["group_ids"], json!([]), "{row}");
    let audit: Value = admin
        .get(format!("{ep}/_/api/admin/audit?limit=100"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let added: Vec<(String, String)> = audit["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["action"] == "add_member")
        .map(|e| {
            let text = |f: &str| e[f].as_str().unwrap().to_string();
            (text("class"), text("target"))
        })
        .collect();
    assert_eq!(
        added,
        [(
            "traffic".to_string(),
            format!("user {alice_name} (id {alice}) to group Admins (id {gid})")
        )]
    );
    let listed: Value = browser
        .get(format!("{ep}/_/api/admin/users"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let version = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["id"] == alice)
        .unwrap()["version"]
        .clone();
    for (method, url, body) in [
        (
            "PATCH",
            format!("{ep}/_/api/admin/users"),
            json!({ "users": [{ "id": alice, "version": version }], "enabled": false }),
        ),
        (
            "PUT",
            format!("{ep}/_/api/admin/users/{alice}"),
            json!({ "enabled": false }),
        ),
        (
            "DELETE",
            format!("{ep}/_/api/admin/users/{alice}"),
            Value::Null,
        ),
    ] {
        let req = browser
            .request(method.parse().unwrap(), &url)
            .header("if-match", "*");
        // `*` with no body deletes over any dependants.
        let req = if body.is_null() { req } else { req.json(&body) };
        let r = req.send().await.unwrap();
        let status = r.status();
        let v: Value = r.json().await.unwrap_or_default();
        assert_eq!(status, 409, "{method}: {v}");
        assert_eq!(v["error"], "own_identity", "{method}: {v}");
    }
    // A provider disable ends the rule groups in the live index.
    let r = admin
        .put(format!("{ep}/_/api/admin/ext-auth/providers/{provider}"))
        .header("if-match", "*")
        .json(&json!({ "enabled": false }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200, "{}", r.text().await.unwrap_or_default());
    let users: Value = admin
        .get(format!("{ep}/_/api/admin/users"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let row = users
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["id"] == alice)
        .unwrap();
    assert_eq!(row["mapped_group_ids"], json!([]), "{row}");
    let r = browser
        .get(format!("{ep}/_/api/admin/users"))
        .send()
        .await
        .unwrap();
    assert!(r.status() == 401 || r.status() == 403, "{}", r.status());
}

/// A login that no mapping rule admits, end to end: no session, no user row,
/// and the audit entry is traffic with the email of the IdP.
#[tokio::test]
async fn an_unmapped_login_is_refused_and_audited_as_traffic() {
    let (issuer, ca_pem) = start_idp().await;
    let dir = tempfile::tempdir().unwrap();
    let ca_path = dir.path().join("idp-ca.pem");
    std::fs::write(&ca_path, &ca_pem).unwrap();
    let server = TestServer::builder().build().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let r = admin
        .post(format!("{ep}/_/api/admin/ext-auth/providers"))
        .json(&json!({
            "name": "corp", "provider_type": "oidc", "client_id": CLIENT_ID,
            "client_secret": CLIENT_SECRET, "issuer_url": issuer,
            "scopes": "openid email profile",
            "extra_config": { "allow_local": true, "ca_cert_path": ca_path.display().to_string() },
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let users = || async {
        let r = admin.get(format!("{ep}/_/api/admin/users")).send().await;
        r.unwrap().json::<Value>().await.unwrap()
    };
    let users_before = users().await;
    let browser = reqwest::Client::builder()
        .cookie_store(true)
        .redirect(reqwest::redirect::Policy::none())
        .add_root_certificate(reqwest::Certificate::from_pem(ca_pem.as_bytes()).unwrap())
        .build()
        .unwrap();
    let (_, cookies, body) = oauth_login(&browser, &ep, &issuer).await;
    assert!(body.contains("Access Denied"), "{body}");
    assert!(
        !cookies
            .iter()
            .any(|c| is_session_cookie(c) && !c.contains("session=;")),
        "{cookies:?}"
    );
    assert_eq!(users().await, users_before, "no user row");

    let audit: Value = admin
        .get(format!("{ep}/_/api/admin/audit?limit=50"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let refused: Vec<&Value> = audit["entries"]
        .as_array()
        .unwrap_or_else(|| panic!("{audit}"))
        .iter()
        .filter(|e| e["action"] == "external_login_refused")
        .collect();
    assert_eq!(refused.len(), 1, "{audit}");
    assert_eq!(refused[0]["user"], "alice@acme.example");
    assert_eq!(refused[0]["target"], "corp");
    assert_eq!(refused[0]["class"], "traffic");
}

/// Run one SQL statement on the running server's config DB, as a write that
/// skips the admin API would (a peer's sync, a row of an older release).
fn write_config_db_row(server: &TestServer, sql: &str, value: &str) {
    let dir = server.config_path().parent().unwrap().to_path_buf();
    let key = std::fs::read_to_string(dir.join("deltaglider_config.db.key")).unwrap();
    let c = rusqlite::Connection::open(dir.join("deltaglider_config.db")).unwrap();
    c.pragma_update(None, "key", key.trim()).unwrap();
    c.busy_timeout(std::time::Duration::from_secs(10)).unwrap();
    assert_eq!(c.execute(sql, [value]).unwrap(), 1, "{sql}");
}

/// A sign-in uses a provider only if its CURRENT stored row can sign in: a
/// row changed outside the admin API stops the next sign-in at once, and a
/// provider that cannot sign in is not offered and answers a plain page.
#[tokio::test]
async fn a_sign_in_follows_the_current_stored_provider_row() {
    let (issuer, ca_pem) = start_idp().await;
    let dir = tempfile::tempdir().unwrap();
    let ca_path = dir.path().join("idp-ca.pem");
    std::fs::write(&ca_path, &ca_pem).unwrap();
    let server = TestServer::builder().build().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let extra = json!({
        "allow_local": true, "ca_cert_path": ca_path.display().to_string(),
        "provision_unmapped": true,
    });
    let r = admin
        .post(format!("{ep}/_/api/admin/ext-auth/providers"))
        .json(&json!({
            "name": "corp", "provider_type": "oidc", "client_id": CLIENT_ID,
            "client_secret": CLIENT_SECRET, "issuer_url": issuer,
            "scopes": "openid email profile", "extra_config": extra,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let browser = || {
        reqwest::Client::builder()
            .cookie_store(true)
            .redirect(reqwest::redirect::Policy::none())
            .add_root_certificate(reqwest::Certificate::from_pem(ca_pem.as_bytes()).unwrap())
            .build()
            .unwrap()
    };
    let signed_in = |cookies: &[String]| {
        cookies
            .iter()
            .any(|c| is_session_cookie(c) && !c.contains("session=;"))
    };
    let offered = |who: Value| who["external_providers"].as_array().map_or(0, Vec::len);
    let anon = reqwest::Client::new();
    let whoami = || async {
        let r = anon.get(format!("{ep}/_/api/whoami")).send().await.unwrap();
        r.json::<Value>().await.unwrap()
    };
    let (_, cookies, body) = oauth_login(&browser(), &ep, &issuer).await;
    assert!(signed_in(&cookies), "the valid row signs in: {body}");
    assert_eq!(offered(whoami().await), 1, "the valid row is offered");

    // The authorize redirect is taken with the valid row; the row changes
    // before the callback: the callback refuses.
    let b = browser();
    let r = b
        .get(format!("{ep}/_/api/admin/oauth/authorize/corp"))
        .send()
        .await
        .unwrap();
    assert!(r.status().is_redirection(), "{}", r.status());
    let to_idp = r.headers()["location"].to_str().unwrap().to_string();
    let r = b.get(&to_idp).send().await.unwrap();
    let callback = r.headers()["location"].to_str().unwrap().to_string();
    let mut refused = extra.clone();
    refused["allowed_domains"] = json!(["acme.example"]);
    write_config_db_row(
        &server,
        "UPDATE auth_providers SET extra_config = ?1 WHERE name = 'corp'",
        &refused.to_string(),
    );
    let r = b.get(&callback).send().await.unwrap();
    let cookies: Vec<String> = r
        .headers()
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap().to_string())
        .collect();
    let body = r.text().await.unwrap();
    assert!(
        !signed_in(&cookies),
        "a refused row signs nobody in: {body}"
    );
    assert!(body.contains("not available"), "{body}");

    // The next start through the refused row: a plain page, no redirect,
    // no setting key for the visitor.
    let r = browser()
        .get(format!("{ep}/_/api/admin/oauth/authorize/corp"))
        .send()
        .await
        .unwrap();
    assert!(!r.status().is_redirection(), "{}", r.status());
    let body = r.text().await.unwrap();
    assert!(body.contains("not available"), "{body}");
    assert!(!body.contains("allowed_domains"), "{body}");

    // The admin list says why; the sign-in page does not offer it.
    let list: Value = admin
        .get(format!("{ep}/_/api/admin/ext-auth/providers"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let why = list[0]["sign_in_blocked"].as_str().unwrap_or_default();
    assert!(why.contains("allowed_domains"), "{list}");
    assert_eq!(offered(whoami().await), 0, "a refused row is not offered");

    // A cleared client secret: not offered, a plain page (never JSON), and
    // the admin list says why.
    write_config_db_row(
        &server,
        "UPDATE auth_providers SET extra_config = ?1, client_secret = '' WHERE name = 'corp'",
        &extra.to_string(),
    );
    assert_eq!(offered(whoami().await), 0, "no secret, not offered");
    let r = browser()
        .get(format!("{ep}/_/api/admin/oauth/authorize/corp"))
        .send()
        .await
        .unwrap();
    let html = r
        .headers()
        .get("content-type")
        .is_some_and(|v| v.to_str().unwrap().starts_with("text/html"));
    let body = r.text().await.unwrap();
    assert!(html && body.contains("not available"), "{body}");
    let list: Value = admin
        .get(format!("{ep}/_/api/admin/ext-auth/providers"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let why = list[0]["sign_in_blocked"].as_str().unwrap_or_default();
    assert!(why.contains("client secret"), "{list}");
}

/// A declarative node that applies a YAML issuer change ends the provider's
/// sessions: the links of the old issuer no longer act.
#[tokio::test]
async fn a_declarative_issuer_change_ends_the_providers_sessions() {
    declarative_issuer_move(false).await;
}

/// The same when the YAML also renames the provider (a delete and a create).
#[tokio::test]
async fn a_declarative_rename_with_an_issuer_move_ends_the_old_sessions() {
    declarative_issuer_move(true).await;
}

async fn declarative_issuer_move(rename: bool) {
    let (issuer, ca_pem) = start_idp().await;
    let dir = tempfile::tempdir().unwrap();
    let ca_path = dir.path().join("idp-ca.pem");
    std::fs::write(&ca_path, &ca_pem).unwrap();
    let access = format!(
        "iam_mode: declarative\n\
         auth_providers:\n\
         \x20 - name: corp\n\
         \x20   provider_type: oidc\n\
         \x20   client_id: {CLIENT_ID}\n\
         \x20   client_secret: {CLIENT_SECRET}\n\
         \x20   issuer_url: \"{issuer}\"\n\
         \x20   scopes: openid email profile\n\
         \x20   extra_config:\n\
         \x20     allow_local: true\n\
         \x20     ca_cert_path: \"{}\"\n\
         \x20     provision_unmapped: true\n",
        ca_path.display()
    );
    let server = TestServer::builder()
        .extra_yaml_section("access", &access)
        .build()
        .await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let browser = reqwest::Client::builder()
        .cookie_store(true)
        .redirect(reqwest::redirect::Policy::none())
        .add_root_certificate(reqwest::Certificate::from_pem(ca_pem.as_bytes()).unwrap())
        .build()
        .unwrap();
    let (status, _, body) = oauth_login(&browser, &ep, &issuer).await;
    assert_eq!(status, 302, "callback: {body}");
    let session_status = || async {
        let r = browser.get(format!("{ep}/_/api/admin/session")).send();
        r.await.unwrap().status().as_u16()
    };
    assert_eq!(session_status().await, 200);
    let users = || async {
        let r = admin.get(format!("{ep}/_/api/admin/users")).send().await;
        r.unwrap().json::<Vec<Value>>().await.unwrap()
    };
    let alice = users()
        .await
        .into_iter()
        .find(|u| u["auth_source"] == "external");
    let alice = alice.expect("the login made a user");
    let name = alice["name"].as_str().unwrap();
    // A direct permission is state no login rebuilds, so the apply keeps the user.
    write_config_db_row(
        &server,
        "INSERT INTO permissions (user_id, actions, resources) \
         SELECT id, '[\"read\"]', ?1 FROM users WHERE auth_source = 'external'",
        "[\"releases/*\"]",
    );

    // The YAML moves the issuer; it cannot name an SSO user.
    let yaml = std::fs::read_to_string(server.config_path()).unwrap();
    let moved = format!("{issuer}/moved");
    let mut edited = String::new();
    for line in yaml.lines() {
        if let Some((indent, _)) = line.split_once("issuer_url:") {
            edited.push_str(&format!("{indent}issuer_url: \"{moved}\"\n"));
            continue;
        }
        if let Some((indent, _)) = line.split_once("name: corp").filter(|_| rename) {
            edited.push_str(&format!("{indent}name: corp2\n"));
            continue;
        }
        edited.push_str(line);
        edited.push('\n');
    }
    assert!(edited.contains(&moved), "{yaml}");
    assert_eq!(edited.contains("name: corp2"), rename, "{yaml}");
    let r = admin
        .post(format!("{ep}/_/api/admin/config/apply"))
        .json(&json!({ "yaml": edited }))
        .send()
        .await
        .unwrap();
    assert!(
        r.status().is_success(),
        "apply: {}",
        r.text().await.unwrap()
    );
    // A rename removes the provider and its links: a user with no link and no grant goes.
    assert_eq!(
        users().await.iter().any(|u| u["name"] == name),
        !rename,
        "the apply kept or dropped the wrong user"
    );

    assert_eq!(session_status().await, 401, "the old session still acts");
}

/// A sign-in of a user whose key a sync merge replaced with a stand-in gets a
/// new key pair, also in its session; a disabled user stays disabled and keeps
/// the stand-in (the merge never ends a ban).
#[tokio::test]
async fn a_sign_in_replaces_a_stand_in_key_after_the_disabled_check() {
    let (issuer, ca_pem) = start_idp().await;
    let dir = tempfile::tempdir().unwrap();
    let ca_path = dir.path().join("idp-ca.pem");
    std::fs::write(&ca_path, &ca_pem).unwrap();
    let server = TestServer::builder().build().await;
    let ep = server.endpoint();
    let admin = admin_http_client(&ep).await;
    let r = admin
        .post(format!("{ep}/_/api/admin/ext-auth/providers"))
        .json(&json!({
            "name": "corp", "provider_type": "oidc", "client_id": CLIENT_ID,
            "client_secret": CLIENT_SECRET, "issuer_url": issuer,
            "scopes": "openid email profile",
            "extra_config": {
                "allow_local": true, "ca_cert_path": ca_path.display().to_string(),
                "provision_unmapped": true,
            },
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let browser = || {
        reqwest::Client::builder()
            .cookie_store(true)
            .redirect(reqwest::redirect::Policy::none())
            .add_root_certificate(reqwest::Certificate::from_pem(ca_pem.as_bytes()).unwrap())
            .build()
            .unwrap()
    };
    let (status, _, body) = oauth_login(&browser(), &ep, &issuer).await;
    assert!(status < 400, "first sign-in: {status} {body}");
    const STAND_IN: &str = "DISABLED-DUPLICATE-0123456789abcdef";
    let stored_key = || {
        let dir = server.config_path().parent().unwrap().to_path_buf();
        let key = std::fs::read_to_string(dir.join("deltaglider_config.db.key")).unwrap();
        let c = rusqlite::Connection::open(dir.join("deltaglider_config.db")).unwrap();
        c.pragma_update(None, "key", key.trim()).unwrap();
        c.query_row(
            "SELECT access_key_id FROM users WHERE auth_source = 'external'",
            [],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    };

    // Disabled with a stand-in key: refused, and the stand-in stays.
    write_config_db_row(
        &server,
        "UPDATE users SET access_key_id = ?1, enabled = 0 WHERE auth_source = 'external'",
        STAND_IN,
    );
    let (_, cookies, _) = oauth_login(&browser(), &ep, &issuer).await;
    assert!(
        !cookies
            .iter()
            .any(|c| is_session_cookie(c) && !c.contains("session=;")),
        "a disabled user signs in: {cookies:?}"
    );
    assert_eq!(stored_key(), STAND_IN);

    // Enabled with a stand-in key: the sign-in gives a new pair, and the session holds it.
    write_config_db_row(
        &server,
        "UPDATE users SET enabled = 1 WHERE access_key_id = ?1",
        STAND_IN,
    );
    let b = browser();
    let (status, _, body) = oauth_login(&b, &ep, &issuer).await;
    assert!(status < 400, "sign-in: {status} {body}");
    let fresh = stored_key();
    assert!(!fresh.starts_with("DISABLED-DUPLICATE-"), "{fresh}");
    let creds: Value = b
        .get(format!("{ep}/_/api/admin/session/s3-credentials"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(creds["access_key_id"], fresh.as_str(), "{creds}");
}
