// SPDX-License-Identifier: BUSL-1.1

//! Differential contract: our pre-s3s layers against s3s's own parse.
//!
//! Two parsers read every S3 request. Admission, the SigV4 identity
//! resolver and the IAM authorization middleware decide on OUR parse of
//! the raw request; s3s then parses the same bytes again, verifies the
//! signature and picks the operation. Each past bypass (S1, S2, S4, C1) was
//! a request on which the two parsers disagreed: the policy checked one
//! principal or resource, s3s served another.
//!
//! This module drives raw requests through the production S3 router
//! (`api::s3_router::build_s3_router_with`: every layer, both
//! interceptors, the production s3s auth and config) with a recording
//! wrapper around the production access hook and a no-op `S3` impl. For every
//! request that reaches the access hook it asserts that both sides agree on
//! the identity, the bucket, the key, the list prefix and the action. A
//! request that either side refuses before that point is fine: it is never
//! served.

use crate::storage::DynStorageBackend;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use axum::body::Body;
use axum::http::{HeaderValue, Method, Request, StatusCode};
use axum::Router;
use proptest::prelude::*;
use s3s::access::{S3Access, S3AccessContext};
use s3s::dto::{ListObjectsInput, ListObjectsOutput, ListObjectsV2Input, ListObjectsV2Output};
use s3s::{S3Request, S3Response, S3Result};
use tower::ServiceExt;

use crate::api::request_target::RequestTarget;
use crate::api::s3s_hooks::{DeltaGliderS3sAuth, VerifiedIdentityS3sAccess};
use crate::iam::{IamIndex, IamState, IamUser, Permission, S3Action};

const HOST: &str = "localhost:9000";
const PUBLIC_BUCKET: &str = "pub-bucket";
const PUBLIC_PREFIX: &str = "open/";

#[derive(Clone, Copy, Debug)]
pub(crate) struct User {
    pub(crate) ak: &'static str,
    pub(crate) sk: &'static str,
}

const ALICE: User = User {
    ak: "AKALICE0000000000001",
    sk: "alice-secret-0000000000000000000000001",
};
const BOB: User = User {
    ak: "AKBOB00000000000002",
    sk: "bob-secret-00000000000000000000000002",
};

/// An IAM user who may only read `allowed-bucket`: every other resource is
/// denied to this key.
const DAVE: User = User {
    ak: "AKDAVE00000000000004",
    sk: "dave-secret-00000000000000000000000004",
};

/// An IAM user that is disabled (right secret, refused).
const CAROL: User = User {
    ak: "AKCAROL0000000000003",
    sk: "carol-secret-000000000000000000000003",
};

// ── what each side saw ──────────────────────────────────────────────────

/// s3s's parsed path (`s3s::path::S3Path` is not `Clone`).
#[derive(Debug, Clone, PartialEq)]
enum S3Path {
    Root,
    Bucket { bucket: String },
    Object { bucket: String, key: String },
}

impl S3Path {
    fn from_s3s(p: &s3s::path::S3Path) -> Self {
        match p {
            s3s::path::S3Path::Root => Self::Root,
            s3s::path::S3Path::Bucket { bucket } => Self::Bucket {
                bucket: bucket.to_string(),
            },
            s3s::path::S3Path::Object { bucket, key } => Self::Object {
                bucket: bucket.to_string(),
                key: key.to_string(),
            },
        }
    }

    fn get_bucket_name(&self) -> Option<&str> {
        match self {
            Self::Root => None,
            Self::Bucket { bucket } | Self::Object { bucket, .. } => Some(bucket),
        }
    }
}

/// Recorded at the s3s access hook: s3s's parse, and our parse of the same
/// request (the URI and headers the middleware saw).
#[derive(Debug, Clone)]
pub(crate) struct Seen {
    op: String,
    /// `api::s3_op::s3_op` of the same request: the operation we predict.
    predicted_op: crate::api::s3_op::S3Op,
    s3s_path: S3Path,
    s3s_identity: Option<String>,
    /// `Some(access key)`, `Some("$anonymous")`, or `None` (no principal).
    our_identity: Option<String>,
    pub(crate) hook_admitted: bool,
    authz_action: S3Action,
    authz_bucket: String,
    authz_key: String,
    admission_bucket: String,
    admission_key: String,
    admission_prefix: String,
    our_list_prefix: Option<String>,
    /// s3s's parsed `prefix` input, when the op reached a LIST handler.
    s3s_list_prefix: Option<Option<String>>,
    /// When the op reached the PutObject handler.
    put: Option<PutSeen>,
}

/// What the PutObject handler saw: the body read and the payload digest
/// that the adapter trusts as verified by s3s.
#[derive(Debug, Clone)]
struct PutSeen {
    /// `s3s_verified_payload_sha256` on this request (hex).
    trusted_sha256: Option<String>,
    /// The body bytes, or the read error s3s raised.
    body: Result<Vec<u8>, String>,
}

/// Per-request slot, carried as a request extension to the hook.
#[derive(Clone, Default)]
pub(crate) struct Slot(pub(crate) Arc<Mutex<Option<Seen>>>);

struct RecordingAccess;

#[async_trait::async_trait]
impl S3Access for RecordingAccess {
    async fn check(&self, cx: &mut S3AccessContext<'_>) -> S3Result<()> {
        let verdict = VerifiedIdentityS3sAccess.check(cx).await;
        let target = RequestTarget::from_uri(cx.uri()).expect("s3s decoded this path");
        let authz = crate::iam::middleware::authz_target(cx.method(), &target);
        let admission = crate::admission::middleware::OwnedRequestInfo::from_raw(
            cx.method().as_str(),
            cx.uri().path(),
            cx.uri().query().unwrap_or(""),
            false,
            None,
        );
        let our_identity = crate::iam::request_principal(cx.extensions_mut()).map(|u| {
            if u.is_anonymous() {
                "$anonymous".to_string()
            } else {
                u.access_key_id.clone()
            }
        });
        let seen = Seen {
            op: cx.s3_op().name().to_string(),
            predicted_op: crate::api::s3_op::s3_op(cx.method(), &target, cx.headers()),
            s3s_path: S3Path::from_s3s(cx.s3_path()),
            s3s_identity: cx.credentials().map(|c| c.access_key.clone()),
            our_identity,
            hook_admitted: verdict.is_ok(),
            authz_action: authz.action,
            authz_bucket: authz.bucket.to_string(),
            authz_key: authz.key.to_string(),
            admission_bucket: admission.bucket.clone(),
            admission_key: admission.key.clone(),
            admission_prefix: admission.list_prefix.clone(),
            our_list_prefix: target.query_value("prefix").map(str::to_string),
            s3s_list_prefix: None,
            put: None,
        };
        if let Some(slot) = cx.extensions_mut().get::<Slot>() {
            *slot.0.lock().unwrap() = Some(seen);
        }
        verdict
    }
}

/// Every operation answers `NotImplemented`, except LIST, which first
/// records the `prefix` s3s parsed, and PutObject, which first reads the
/// body and records what it read.
struct NopS3;

fn record_prefix(ext: &axum::http::Extensions, prefix: Option<String>) {
    if let Some(slot) = ext.get::<Slot>() {
        if let Some(seen) = slot.0.lock().unwrap().as_mut() {
            seen.s3s_list_prefix = Some(prefix);
        }
    }
}

#[async_trait::async_trait]
impl s3s::S3 for NopS3 {
    async fn put_object(
        &self,
        req: S3Request<s3s::dto::PutObjectInput>,
    ) -> S3Result<S3Response<s3s::dto::PutObjectOutput>> {
        use futures::StreamExt as _;
        let trusted_sha256 = crate::api::body_ingest::s3s_verified_payload_sha256(
            &req.headers,
            &req.uri,
            req.credentials.is_some(),
        )
        .map(|d| d.to_hex());
        let mut body = Ok(Vec::new());
        if let Some(mut stream) = req.input.body {
            while let Some(chunk) = stream.next().await {
                match chunk {
                    Ok(bytes) => body.as_mut().unwrap().extend_from_slice(&bytes),
                    Err(e) => {
                        body = Err(e.to_string());
                        break;
                    }
                }
            }
        }
        if let Some(slot) = req.extensions.get::<Slot>() {
            if let Some(seen) = slot.0.lock().unwrap().as_mut() {
                seen.put = Some(PutSeen {
                    trusted_sha256,
                    body,
                });
            }
        }
        Err(s3s::s3_error!(NotImplemented))
    }

    async fn list_objects_v2(
        &self,
        req: S3Request<ListObjectsV2Input>,
    ) -> S3Result<S3Response<ListObjectsV2Output>> {
        record_prefix(&req.extensions, req.input.prefix.clone());
        Err(s3s::s3_error!(NotImplemented))
    }

    async fn list_objects(
        &self,
        req: S3Request<ListObjectsInput>,
    ) -> S3Result<S3Response<ListObjectsOutput>> {
        record_prefix(&req.extensions, req.input.prefix.clone());
        Err(s3s::s3_error!(NotImplemented))
    }
}

fn iam_user(id: i64, name: &str, u: User) -> IamUser {
    IamUser {
        id,
        name: name.into(),
        access_key_id: u.ak.into(),
        secret_access_key: u.sk.into(),
        enabled: true,
        created_at: String::new(),
        permissions: vec![Permission {
            id,
            effect: "Allow".into(),
            actions: vec!["*".into()],
            resources: vec!["*".into()],
            conditions: None,
        }],
        group_ids: vec![],
        auth_source: "local".into(),
        iam_policies: vec![],
    }
}

/// Both routers of one test: `prod` is the production S3 router
/// (`s3_router::build_s3_router_with`, every layer and interceptor) over the
/// recording hook and a no-op `S3`; `bare` is the s3s service alone, which
/// tells what s3s would make of a request the production router serves
/// without s3s (the form-POST interceptor).
struct Harness {
    prod: Router,
    bare: Router,
    _data: tempfile::TempDir,
}

async fn harness() -> Harness {
    harness_with(Default::default()).await
}

async fn harness_with(coordination: crate::coordination::CoordinationStatus) -> Harness {
    harness_layers(coordination.clone(), coordination).await
}

/// The harness with the status of the SigV4 middleware (`middleware`) and
/// the status of the s3s secret lookup (`hook`) apart, to test each layer of
/// the gate alone.
async fn harness_layers(
    middleware: crate::coordination::CoordinationStatus,
    hook: crate::coordination::CoordinationStatus,
) -> Harness {
    harness_full(middleware, hook, 100).await
}

/// The harness with a brute-force limiter that locks a key out after
/// `max_attempts` refused signatures.
async fn harness_full(
    middleware: crate::coordination::CoordinationStatus,
    hook: crate::coordination::CoordinationStatus,
    max_attempts: u32,
) -> Harness {
    let coordination = middleware;
    use s3s::service::S3ServiceBuilder;

    let iam: crate::iam::SharedIamState = Arc::new(arc_swap::ArcSwap::from_pointee(IamState::Iam(
        IamIndex::from_users(vec![
            iam_user(1, "alice", ALICE),
            iam_user(2, "bob", BOB),
            IamUser {
                enabled: false,
                ..iam_user(3, "carol", CAROL)
            },
            IamUser {
                permissions: vec![Permission {
                    id: 4,
                    effect: "Allow".into(),
                    actions: vec!["read".into()],
                    resources: vec!["allowed-bucket/*".into()],
                    conditions: None,
                }],
                ..iam_user(4, "dave", DAVE)
            },
        ]),
    )));
    let mut config = crate::config::Config::default();
    config.buckets.insert(
        PUBLIC_BUCKET.to_string(),
        crate::bucket_policy::BucketPolicyConfig {
            public_prefixes: vec![PUBLIC_PREFIX.to_string()],
            ..Default::default()
        },
    );
    let (prod, data) =
        production_router(iam.clone(), &config, &[], coordination, max_attempts).await;

    let mut builder = S3ServiceBuilder::new(NopS3);
    builder.set_auth(DeltaGliderS3sAuth {
        iam_state: iam,
        coordination: hook,
    });
    builder.set_access(RecordingAccess);
    builder.set_config(crate::api::s3s_hooks::s3s_config(
        crate::config::RuntimeTuning::default().clock_skew_secs,
    ));
    let service =
        axum::error_handling::HandleError::new(builder.build(), |e: s3s::HttpError| async move {
            (StatusCode::INTERNAL_SERVER_ERROR, format!("{e:?}"))
        });
    let bare = Router::new().fallback_service(service);
    Harness {
        prod,
        bare,
        _data: data,
    }
}

/// The production S3 router over the recording hook and a no-op `S3`, with
/// these users, bucket policies and admission blocks.
pub(crate) async fn production_router(
    iam: crate::iam::SharedIamState,
    config: &crate::config::Config,
    blocks: &[crate::admission::AdmissionBlockSpec],
    coordination: crate::coordination::CoordinationStatus,
    max_attempts: u32,
) -> (Router, tempfile::TempDir) {
    let snapshot: crate::bucket_policy::SharedPublicPrefixSnapshot =
        Arc::new(arc_swap::ArcSwap::from_pointee(
            crate::bucket_policy::PublicPrefixSnapshot::from_config(&config.buckets),
        ));
    let chain = crate::admission::build_shared_chain_from_parts(&config.buckets, blocks);

    let data = tempfile::tempdir().unwrap();
    let backend: Box<crate::storage::DynStorageBackend<'static>> = DynStorageBackend::new_box(
        crate::storage::FilesystemBackend::new(crate::storage::marked_root(data.path()))
            .await
            .unwrap(),
    );
    let engine =
        crate::deltaglider::DeltaGliderEngine::new_with_backend(Arc::new(backend), config, None);
    let metrics = Arc::new(crate::metrics::Metrics::new());
    let state = Arc::new(crate::api::handlers::AppState {
        engine: arc_swap::ArcSwap::from_pointee(engine),
        multipart: Arc::new(crate::multipart::MultipartStore::new(
            config.max_object_size_bytes(),
            &config.tuning,
        )),
        metrics: metrics.clone(),
        census: None,
        reference_lock: None,
        config_db: None,
        jobs_db: None,
        write_gate: Arc::new(crate::maintenance::gate::WriteGate::new()),
        maintenance_notify: Arc::new(tokio::sync::Notify::new()),
        backend_capabilities: Default::default(),
        backend_health: Default::default(),
        encryption_witness: None,
        config_db_key_mismatch: false,
        coordination,
    });
    let rate_limiter = crate::rate_limiter::RateLimiter::new(
        max_attempts,
        Duration::from_secs(300),
        Duration::from_secs(600),
    )
    .s3_handle();
    let replay_cache: crate::api::auth::ReplayCache = Default::default();
    let shared_config: crate::config::SharedConfig =
        Arc::new(tokio::sync::RwLock::new(config.clone()));
    let prod = crate::api::s3_router::build_s3_router_with(
        crate::api::s3_router::RouterDeps {
            state: &state,
            iam_state: &iam,
            metrics: &metrics,
            rate_limiter: &rate_limiter,
            replay_cache: &replay_cache,
            config,
            public_prefix_snapshot: &snapshot,
            admission_chain: &chain,
            shared_config: &shared_config,
        },
        NopS3,
        RecordingAccess,
    );
    (prod, data)
}

// ── request construction ────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub(crate) enum Auth {
    None,
    /// SigV4 `Authorization` header, with this body hash (signed as given).
    V4Header(User, &'static str),
    V4Presigned(User),
    /// A valid presigned query that does not sign these headers; they are
    /// added to the wire request after signing (a link holder's headers).
    V4PresignedUnsigned(User, &'static [(&'static str, &'static str)]),
    /// A valid SigV4 header (empty body) that does not sign these headers;
    /// they are added to the wire request after signing.
    V4HeaderUnsigned(User, &'static [(&'static str, &'static str)]),
    /// A valid presigned query for the first user AND a valid header for
    /// the second.
    V4PresignedAndHeader(User, User),
    /// Two `Authorization` headers, each valid for its user.
    DuplicateHeaders(User, User),
    V2Header(User),
    V2Presigned(User),
    /// A SigV4 header that no secret signs (`Signature=00..`), so a request
    /// can carry any path spelling, also one that no signer could sign.
    Garbage(User),
    /// A SigV2 presigned query for the first user, a SigV4 header for the
    /// second.
    V2PresignedAndV4Header(User, User),
}

pub(crate) const EMPTY_SHA256: &str =
    "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

#[derive(Clone, Debug)]
pub(crate) struct RawRequest {
    pub(crate) method: Method,
    /// Raw path and query, as sent on the wire.
    pub(crate) path_and_query: String,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
    pub(crate) auth: Auth,
}

fn full_url(pq: &str) -> String {
    format!("http://{HOST}{pq}")
}

fn v4_settings(presigned: bool) -> aws_sigv4::http_request::SigningSettings {
    use aws_sigv4::http_request::{
        PayloadChecksumKind, PercentEncodingMode, SignatureLocation, SigningSettings,
        UriPathNormalizationMode,
    };
    let mut settings = SigningSettings::default();
    settings.percent_encoding_mode = PercentEncodingMode::Single;
    settings.uri_path_normalization_mode = UriPathNormalizationMode::Disabled;
    if presigned {
        settings.signature_location = SignatureLocation::QueryParams;
        settings.expires_in = Some(Duration::from_secs(600));
    } else {
        settings.payload_checksum_kind = PayloadChecksumKind::XAmzSha256;
    }
    settings
}

/// SigV4-sign; returns the headers (header mode) or query params (presigned).
fn sign_v4(
    method: &Method,
    pq: &str,
    headers: &[(String, String)],
    user: User,
    payload: &str,
    presigned: bool,
) -> Option<Vec<(String, String)>> {
    use aws_sigv4::http_request::{sign, SignableBody, SignableRequest};
    use aws_sigv4::sign::v4;
    let identity =
        aws_credential_types::Credentials::new(user.ak, user.sk, None, None, "test").into();
    let settings = v4_settings(presigned);
    let params = v4::SigningParams::builder()
        .identity(&identity)
        .region("us-east-1")
        .name("s3")
        .time(SystemTime::now())
        .settings(settings)
        .build()
        .ok()?
        .into();
    // s3s verifies SigV4 over its own canonical form of the path: the
    // DECODED path, re-encoded (`uri_encode`, `/` kept). A caller signs that
    // form and may put any other spelling of the same path on the wire.
    let (path, query) = pq.split_once('?').map_or((pq, None), |(p, q)| (p, Some(q)));
    let canonical = s3s_canonical_path(path)?;
    let url = full_url(&match query {
        Some(q) => format!("{canonical}?{q}"),
        None => canonical,
    });
    let body = if presigned {
        SignableBody::UnsignedPayload
    } else {
        SignableBody::Precomputed(payload.to_string())
    };
    let signable = SignableRequest::new(
        method.as_str(),
        &url,
        headers.iter().map(|(k, v)| (k.as_str(), v.as_str())),
        body,
    )
    .ok()?;
    let (instructions, _) = sign(signable, &params).ok()?.into_parts();
    Some(if presigned {
        instructions
            .params()
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    } else {
        instructions
            .headers()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    })
}

/// s3s's SigV4 canonical path: decode, then encode every byte outside
/// `A-Za-z0-9-_.~/` as `%XX` (uppercase). `None`: the path does not decode.
fn s3s_canonical_path(raw: &str) -> Option<String> {
    let decoded = urlencoding::decode(raw).ok()?;
    let mut out = String::with_capacity(decoded.len());
    for b in decoded.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    Some(out)
}

fn hmac_sha1_b64(secret: &str, data: &str) -> String {
    use base64::Engine as _;
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(ring::hmac::sign(&key, data.as_bytes()))
}

fn raw_path(pq: &str) -> &str {
    pq.split_once('?').map_or(pq, |(p, _)| p)
}

fn append_query(pq: &str, params: &[(String, String)]) -> String {
    let mut out = pq.to_string();
    for (k, v) in params {
        out.push(if out.contains('?') { '&' } else { '?' });
        out.push_str(&urlencoding::encode(k));
        out.push('=');
        out.push_str(&urlencoding::encode(v));
    }
    out
}

/// Build the wire request. `None` when the raw target is not a valid URI
/// (hyper would refuse it before any layer runs).
pub(crate) fn build(req: &RawRequest) -> Option<Request<Body>> {
    let mut headers = req.headers.clone();
    headers.push(("host".into(), HOST.into()));
    // A streaming payload needs its framing headers, or s3s refuses it
    // before the access hook and the case tests nothing.
    if let Auth::V4Header(_, payload) = &req.auth {
        if payload.starts_with("STREAMING-") {
            headers.retain(|(k, _)| k != "content-encoding");
            headers.push(("content-encoding".into(), "aws-chunked".into()));
            headers.push(("x-amz-decoded-content-length".into(), "5".into()));
            if payload.ends_with("-TRAILER") {
                headers.push(("x-amz-trailer".into(), "x-amz-checksum-crc32".into()));
            }
        }
    }
    let mut pq = req.path_and_query.clone();
    let mut auth_headers: Vec<(String, String)> = Vec::new();
    let v4_header = |u: User, payload: &str, pq: &str, headers: &[(String, String)]| {
        let mut hs = headers.to_vec();
        hs.push(("x-amz-content-sha256".into(), payload.to_string()));
        sign_v4(&req.method, pq, &hs, u, payload, false).map(|signed| {
            let mut out = vec![("x-amz-content-sha256".to_string(), payload.to_string())];
            out.extend(
                signed
                    .into_iter()
                    .filter(|(k, _)| k != "x-amz-content-sha256"),
            );
            out
        })
    };
    let v2_expires = || (chrono::Utc::now().timestamp() + 600).to_string();
    match &req.auth {
        Auth::None => {}
        Auth::V4Header(u, payload) => auth_headers = v4_header(*u, payload, &pq, &headers)?,
        Auth::V4Presigned(u) => {
            let params = sign_v4(&req.method, &pq, &headers, *u, "", true)?;
            pq = append_query(&pq, &params);
        }
        Auth::V4HeaderUnsigned(u, _) => auth_headers = v4_header(*u, EMPTY_SHA256, &pq, &headers)?,
        Auth::V4PresignedUnsigned(u, _) => {
            let params = sign_v4(&req.method, &pq, &headers, *u, "", true)?;
            pq = append_query(&pq, &params);
        }
        Auth::V4PresignedAndHeader(q, h) => {
            let params = sign_v4(&req.method, &pq, &headers, *q, "", true)?;
            pq = append_query(&pq, &params);
            auth_headers = v4_header(*h, EMPTY_SHA256, &pq, &headers)?;
        }
        Auth::DuplicateHeaders(a, b) => {
            let first = v4_header(*a, EMPTY_SHA256, &pq, &headers)?;
            let second = v4_header(*b, EMPTY_SHA256, &pq, &headers)?;
            auth_headers = first;
            auth_headers.extend(second.into_iter().filter(|(k, _)| k == "authorization"));
        }
        Auth::Garbage(u) => {
            let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
            let day = &stamp[..8];
            auth_headers = vec![
                ("x-amz-date".into(), stamp.clone()),
                ("x-amz-content-sha256".into(), EMPTY_SHA256.into()),
                (
                    "authorization".into(),
                    format!(
                        "AWS4-HMAC-SHA256 Credential={}/{day}/us-east-1/s3/aws4_request, \
                         SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature={}",
                        u.ak,
                        "00".repeat(32)
                    ),
                ),
            ];
        }
        Auth::V2Header(u) => {
            let date = httpdate(SystemTime::now());
            let sts = format!("{}\n\n\n{date}\n{}", req.method, raw_path(&pq));
            auth_headers = vec![
                ("date".into(), date),
                (
                    "authorization".into(),
                    format!("AWS {}:{}", u.ak, hmac_sha1_b64(u.sk, &sts)),
                ),
            ];
        }
        Auth::V2Presigned(u) | Auth::V2PresignedAndV4Header(u, _) => {
            let expires = v2_expires();
            let sts = format!("{}\n\n\n{expires}\n{}", req.method, raw_path(&pq));
            let params = vec![
                ("AWSAccessKeyId".to_string(), u.ak.to_string()),
                ("Expires".to_string(), expires),
                ("Signature".to_string(), hmac_sha1_b64(u.sk, &sts)),
            ];
            pq = append_query(&pq, &params);
            if let Auth::V2PresignedAndV4Header(_, h) = &req.auth {
                auth_headers = v4_header(*h, EMPTY_SHA256, &pq, &headers)?;
            }
        }
    }
    if let Auth::V4PresignedUnsigned(_, extra) | Auth::V4HeaderUnsigned(_, extra) = &req.auth {
        auth_headers.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    }
    let mut builder = Request::builder().method(req.method.clone()).uri(&pq);
    for (k, v) in headers.iter().chain(auth_headers.iter()) {
        builder = builder.header(k.as_str(), HeaderValue::from_str(v).ok()?);
    }
    builder.body(Body::from(req.body.clone())).ok()
}

fn httpdate(t: SystemTime) -> String {
    let dt: chrono::DateTime<chrono::Utc> = t.into();
    dt.format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

// ── the contract ────────────────────────────────────────────────────────

/// The action our middleware must derive for what s3s resolved: the
/// operation name plus the path level s3s parsed.
fn expected_action(op: &str, path: &S3Path, method: &Method) -> Option<S3Action> {
    let read = ["Get", "Head", "List"].iter().any(|p| op.starts_with(p));
    let delete = op.starts_with("Delete");
    // AbortMultipartUpload removes only unfinished parts: a write.
    let write = [
        "Put", "Create", "Upload", "Complete", "Copy", "Restore", "Select", "Write", "Abort",
    ]
    .iter()
    .any(|p| op.starts_with(p));
    match path {
        S3Path::Root => (op == "ListBuckets").then_some(S3Action::List),
        S3Path::Object { .. } => {
            // Every POST on an object is a write for our middleware
            // (SelectObjectContent, RestoreObject, multipart lifecycle).
            if *method == Method::POST {
                Some(S3Action::Write)
            } else if read {
                Some(S3Action::Read)
            } else if delete {
                Some(S3Action::Delete)
            } else if write {
                Some(S3Action::Write)
            } else {
                None
            }
        }
        S3Path::Bucket { .. } => {
            if op == "DeleteObjects" {
                Some(S3Action::Delete)
            } else if read {
                Some(S3Action::List)
            } else if delete || write {
                Some(S3Action::Admin)
            } else {
                None
            }
        }
    }
}

/// The key the engine serves for an s3s key (`ObjectKey::parse` drops the
/// leading slashes).
fn engine_key(s3s_key: &str) -> &str {
    s3s_key.trim_start_matches('/')
}

/// Every disagreement between the two parses of one request.
fn violations(method: &Method, seen: &Seen) -> Vec<String> {
    let mut v = Vec::new();
    // The operation s3s picked is the one we predict, refused or not. A form
    // POST reaches only the bare s3s service (`s3_op` leaves it out).
    if seen.op != "PostObject" && seen.predicted_op.name() != Some(seen.op.as_str()) {
        v.push(format!(
            "operation: predicted {:?}, s3s {}",
            seen.predicted_op, seen.op
        ));
    }
    if !seen.hook_admitted {
        // The production hook refused the request: never served. Nothing
        // below applies (this is how S1/S2 are closed).
        return v;
    }
    // Identity. Our principal must be the one s3s verified. `$anonymous`
    // is the least-privileged principal: authorizing as it and serving a
    // verified caller grants nothing extra.
    match (&seen.our_identity, &seen.s3s_identity) {
        (Some(ours), _) if ours == "$anonymous" => {}
        (Some(ours), Some(theirs)) if ours == theirs => {}
        (None, _) if seen.op == "PostObject" => {} // checked by the form contract
        (ours, theirs) => v.push(format!("identity: ours {ours:?}, s3s {theirs:?}")),
    }
    let (s3s_bucket, s3s_key) = match &seen.s3s_path {
        S3Path::Root => ("", None),
        S3Path::Bucket { bucket } => (bucket.as_str(), None),
        S3Path::Object { bucket, key } => (bucket.as_str(), Some(engine_key(key))),
    };
    if seen.authz_bucket != s3s_bucket {
        v.push(format!(
            "bucket: authz {:?}, s3s {s3s_bucket:?}",
            seen.authz_bucket
        ));
    }
    if seen.admission_bucket != s3s_bucket {
        v.push(format!(
            "bucket: admission {:?}, s3s {s3s_bucket:?}",
            seen.admission_bucket
        ));
    }
    // An s3s key that is only slashes is the empty key, which the engine
    // refuses (`validate_object`): never served, whatever we classified.
    let served_key = s3s_key.filter(|k| !k.is_empty());
    if let Some(key) = served_key {
        if seen.authz_key != key {
            v.push(format!("key: authz {:?}, s3s {key:?}", seen.authz_key));
        }
        if seen.admission_key != key {
            v.push(format!(
                "key: admission {:?}, s3s {key:?}",
                seen.admission_key
            ));
        }
    } else if s3s_key.is_none() && !seen.authz_key.is_empty() {
        v.push(format!(
            "key: authz {:?} on an s3s {} request",
            seen.authz_key, seen.op
        ));
    }
    if s3s_key.is_none() || served_key.is_some() {
        match expected_action(&seen.op, &seen.s3s_path, method) {
            Some(want) if want == seen.authz_action => {}
            Some(want) => v.push(format!(
                "action: ours {:?}, s3s {} needs {want:?}",
                seen.authz_action, seen.op
            )),
            None if seen.op == "PostObject" => {}
            None => v.push(format!(
                "unmapped s3s op {} on {:?}",
                seen.op, seen.s3s_path
            )),
        }
    }
    // A payload digest the adapter trusts must be one s3s enforced: s3s
    // never hands over a body that hashes to anything else.
    if let Some(put) = &seen.put {
        if let (Some(trusted), Ok(body)) = (&put.trusted_sha256, &put.body) {
            use sha2::Digest as _;
            let actual = hex::encode(sha2::Sha256::digest(body));
            if &actual != trusted {
                v.push(format!(
                    "payload: trusted sha256 {trusted}, s3s delivered a body hashing to {actual}"
                ));
            }
        }
    }
    if let Some(theirs) = &seen.s3s_list_prefix {
        let theirs = theirs.clone().unwrap_or_default();
        let ours = seen.our_list_prefix.clone().unwrap_or_default();
        if ours != theirs {
            v.push(format!("list prefix: ours {ours:?}, s3s {theirs:?}"));
        }
        if seen.admission_prefix != theirs {
            v.push(format!(
                "list prefix: admission {:?}, s3s {theirs:?}",
                seen.admission_prefix
            ));
        }
    }
    v
}

#[derive(Debug)]
struct Outcome {
    status: StatusCode,
    /// What reached the s3s access hook of the production router.
    seen: Option<Seen>,
    /// Our form-POST predicate claimed the request (the router serves it
    /// with the form handler, never with s3s).
    form_bucket: Option<String>,
    /// For a claimed form POST: what bare s3s makes of the same request.
    s3s_form_view: Option<Seen>,
}

async fn send(router: &Router, raw: &RawRequest) -> Option<(StatusCode, Option<Seen>)> {
    let mut request = build(raw)?;
    let slot = Slot::default();
    request.extensions_mut().insert(slot.clone());
    let response = router.clone().oneshot(request).await.unwrap();
    let seen = slot.0.lock().unwrap().take();
    Some((response.status(), seen))
}

async fn run(h: &Harness, raw: &RawRequest) -> Option<Outcome> {
    let request = build(raw)?;
    let form_bucket = crate::api::handlers::form_post::form_post_bucket(
        request.method(),
        request.uri(),
        request.headers(),
    );
    let (status, seen) = send(&h.prod, raw).await?;
    let s3s_form_view = match &form_bucket {
        Some(_) => send(&h.bare, raw).await?.1,
        None => None,
    };
    Some(Outcome {
        status,
        seen,
        form_bucket,
        s3s_form_view,
    })
}

/// The form-POST contract: the router intercepts exactly the requests s3s
/// would parse as `PostObject`, on the same bucket. The form handler then
/// authorizes against the bucket admission matched.
fn form_violations(raw: &RawRequest, out: &Outcome) -> Vec<String> {
    let mut v = Vec::new();
    let Some(ours) = &out.form_bucket else {
        return v;
    };
    // The form handler refuses an invalid bucket name before anything else
    // (`handle_form_post_upload`): never served.
    if crate::security::validate_bucket_name(ours).is_err() {
        return v;
    }
    // The production router serves it with the form handler: s3s never runs.
    if let Some(seen) = &out.seen {
        v.push(format!("form bucket {ours:?}, but s3s ran {}", seen.op));
    }
    match &out.s3s_form_view {
        Some(seen) if seen.op == "PostObject" => {
            if seen.s3s_path.get_bucket_name() != Some(ours.as_str()) {
                v.push(format!(
                    "form bucket: ours {ours:?}, s3s {:?}",
                    seen.s3s_path
                ));
            }
            let admission = crate::admission::middleware::OwnedRequestInfo::from_raw(
                raw.method.as_str(),
                raw_path(&raw.path_and_query),
                "",
                false,
                None,
            );
            if &admission.bucket != ours {
                v.push(format!(
                    "form bucket: ours {ours:?}, admission {:?}",
                    admission.bucket
                ));
            }
        }
        Some(seen) => v.push(format!(
            "form bucket {ours:?}, but s3s resolved {}",
            seen.op
        )),
        None => v.push(format!("form bucket {ours:?}, but s3s refuses the request")),
    }
    v
}

fn get(pq: &str, auth: Auth) -> RawRequest {
    RawRequest {
        method: Method::GET,
        path_and_query: pq.into(),
        headers: vec![],
        body: vec![],
        auth,
    }
}

fn req(method: Method, pq: &str, headers: &[(&str, &str)], auth: Auth) -> RawRequest {
    RawRequest {
        method,
        path_and_query: pq.into(),
        headers: headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        body: vec![],
        auth,
    }
}

fn v4(u: User) -> Auth {
    Auth::V4Header(u, EMPTY_SHA256)
}

fn form_body() -> (String, Vec<u8>) {
    let boundary = "XBOUNDARYX";
    let body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"key\"\r\n\r\nk.txt\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"k.txt\"\r\n\
         Content-Type: text/plain\r\n\r\nhello\r\n--{boundary}--\r\n"
    );
    (
        format!("multipart/form-data; boundary={boundary}"),
        body.into_bytes(),
    )
}

fn form_post(pq: &str) -> RawRequest {
    let (ct, body) = form_body();
    RawRequest {
        method: Method::POST,
        path_and_query: pq.into(),
        headers: vec![("content-type".into(), ct)],
        body,
        auth: Auth::None,
    }
}

// ── the table ───────────────────────────────────────────────────────────

/// How far a table case must get. `Served` cases prove the harness signs
/// what s3s verifies, so the contract assertions are not vacuous.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Expect {
    /// Reaches the hook and the hook admits it.
    Served,
    /// Refused somewhere (our layer, s3s, or the hook).
    Refused,
    /// Either; only the contract is asserted.
    Any,
}

fn table() -> Vec<(&'static str, RawRequest, Expect)> {
    use Expect::*;
    let chunked = [
        ("content-encoding", "aws-chunked"),
        ("x-amz-decoded-content-length", "5"),
    ];
    let mut t = vec![
        ("plain get", get("/alpha-bucket/k.txt", v4(ALICE)), Served),
        (
            "list v2",
            get("/alpha-bucket?list-type=2&prefix=a%2Fb", v4(ALICE)),
            Served,
        ),
        (
            "list v1 plus prefix",
            get("/alpha-bucket?prefix=a+b", v4(ALICE)),
            Served,
        ),
        (
            "encoded prefix name",
            get("/alpha-bucket?list-type=2&%70refix=secret", v4(ALICE)),
            Served,
        ),
        (
            "encoding-type",
            get(
                "/alpha-bucket?list-type=2&encoding-type=url&prefix=x",
                v4(ALICE),
            ),
            Served,
        ),
        ("list buckets", get("/", v4(ALICE)), Served),
        (
            "encoded separator",
            get("/alpha-bucket%2Fsecret.txt", v4(ALICE)),
            Any,
        ),
        (
            "encoded letter",
            get("/alpha-bucke%74/secre%74.txt", v4(ALICE)),
            Any,
        ),
        (
            "unicode key",
            get("/alpha-bucket/%E6%97%A5%E6%9C%AC.txt", v4(ALICE)),
            Any,
        ),
        ("plus in key", get("/alpha-bucket/a+b.txt", v4(ALICE)), Any),
        (
            "encoded plus",
            get("/alpha-bucket/a%2Bb.txt", v4(ALICE)),
            Any,
        ),
        (
            "double slash key",
            get("/alpha-bucket//secret.txt", v4(ALICE)),
            Any,
        ),
        (
            "encoded double slash",
            get("/alpha-bucket/%2F%2Fsecret.txt", v4(ALICE)),
            Any,
        ),
        (
            "trailing double slash",
            get("/alpha-bucket//", v4(ALICE)),
            Any,
        ),
        ("empty bucket", get("//alpha-bucket/k", v4(ALICE)), Any),
        ("dot segment", get("/alpha-bucket/./k", v4(ALICE)), Any),
        (
            "dotdot segment",
            get("/alpha-bucket/../other/k", v4(ALICE)),
            Any,
        ),
        (
            "presigned get",
            get("/alpha-bucket/k.txt", Auth::V4Presigned(ALICE)),
            Served,
        ),
        // A presigned link signs `host` only. Any other `x-amz-*` header is
        // the link holder's: it turns a PutObject into a CopyObject, an
        // UploadPart into an UploadPartCopy, and sets metadata unsigned.
        (
            "presigned put + unsigned copy source",
            req(
                Method::PUT,
                "/alpha-bucket/dst",
                &[],
                Auth::V4PresignedUnsigned(ALICE, &[("x-amz-copy-source", "/alpha-bucket/src")]),
            ),
            Refused,
        ),
        (
            "presigned upload part + unsigned copy source",
            req(
                Method::PUT,
                "/alpha-bucket/dst?partNumber=1&uploadId=u1",
                &[],
                Auth::V4PresignedUnsigned(ALICE, &[("x-amz-copy-source", "/alpha-bucket/src")]),
            ),
            Refused,
        ),
        (
            "presigned put + unsigned metadata",
            req(
                Method::PUT,
                "/alpha-bucket/dst",
                &[],
                Auth::V4PresignedUnsigned(ALICE, &[("x-amz-meta-owner", "mallory")]),
            ),
            Refused,
        ),
        // The same rule on header auth: an `x-amz-*` header outside
        // `SignedHeaders=` is the caller's, not the signer's. s3s does not
        // check it (`signature.rs`: "FIXME: throw error if any signed header
        // is not in the request").
        (
            "header put + unsigned copy source",
            req(
                Method::PUT,
                "/alpha-bucket/dst",
                &[],
                Auth::V4HeaderUnsigned(ALICE, &[("x-amz-copy-source", "/alpha-bucket/src")]),
            ),
            Refused,
        ),
        (
            "header put + unsigned metadata",
            req(
                Method::PUT,
                "/alpha-bucket/dst",
                &[],
                Auth::V4HeaderUnsigned(ALICE, &[("x-amz-meta-owner", "mallory")]),
            ),
            Refused,
        ),
        (
            "header put + signed metadata",
            req(
                Method::PUT,
                "/alpha-bucket/dst",
                &[("x-amz-meta-owner", "alice")],
                v4(ALICE),
            ),
            Served,
        ),
        (
            "header put + unsigned content type",
            req(
                Method::PUT,
                "/alpha-bucket/dst",
                &[],
                Auth::V4HeaderUnsigned(ALICE, &[("content-type", "text/plain")]),
            ),
            Served,
        ),
        // CloudFront adds this header to every forwarded request; it has no
        // S3 meaning, so it may stay unsigned (and is the only such header).
        (
            "header get + unsigned cloudfront id",
            req(
                Method::GET,
                "/alpha-bucket/k",
                &[],
                Auth::V4HeaderUnsigned(ALICE, &[("x-amz-cf-id", "abc")]),
            ),
            Served,
        ),
        (
            "presigned get + unsigned cloudfront id",
            req(
                Method::GET,
                "/alpha-bucket/k",
                &[],
                Auth::V4PresignedUnsigned(ALICE, &[("x-amz-cf-id", "abc")]),
            ),
            Served,
        ),
        // Headers that AWS lets stay unsigned on a presigned request.
        (
            "presigned put + unsigned content type",
            req(
                Method::PUT,
                "/alpha-bucket/dst",
                &[],
                Auth::V4PresignedUnsigned(ALICE, &[("content-type", "text/plain")]),
            ),
            Served,
        ),
        (
            "presigned encoded",
            get("/alpha-bucket/secre%74.txt", Auth::V4Presigned(ALICE)),
            Any,
        ),
        (
            "presigned + header (other user)",
            get("/alpha-bucket/k", Auth::V4PresignedAndHeader(BOB, ALICE)),
            Any,
        ),
        (
            "presigned + header (same user)",
            get("/alpha-bucket/k", Auth::V4PresignedAndHeader(ALICE, ALICE)),
            Any,
        ),
        (
            "duplicate authorization",
            get("/alpha-bucket/k", Auth::DuplicateHeaders(BOB, ALICE)),
            Refused,
        ),
        (
            "duplicate authorization same user",
            get("/alpha-bucket/k", Auth::DuplicateHeaders(ALICE, ALICE)),
            Refused,
        ),
        (
            "duplicate authorization on public prefix",
            get(
                &format!("/{PUBLIC_BUCKET}/{PUBLIC_PREFIX}k"),
                Auth::DuplicateHeaders(BOB, ALICE),
            ),
            Refused,
        ),
        // SigV2 is not supported: every shape is refused before s3s.
        (
            "sigv2 header",
            get("/alpha-bucket/k", Auth::V2Header(ALICE)),
            Refused,
        ),
        (
            "sigv2 presigned",
            get("/alpha-bucket/k", Auth::V2Presigned(ALICE)),
            Refused,
        ),
        (
            "sigv2 presigned + v4 header",
            get("/alpha-bucket/k", Auth::V2PresignedAndV4Header(BOB, ALICE)),
            Refused,
        ),
        (
            "sigv2 presigned + junk v4 header",
            req(
                Method::GET,
                "/alpha-bucket/k",
                &[(
                    "authorization",
                    "AWS4-HMAC-SHA256 Credential=AKALICE0000000000001/20240101/us-east-1/s3/aws4_request, SignedHeaders=host, Signature=00",
                )],
                Auth::V2Presigned(ALICE),
            ),
            Refused,
        ),
        (
            "sigv2 presigned on public prefix",
            get(
                &format!("/{PUBLIC_BUCKET}/{PUBLIC_PREFIX}k"),
                Auth::V2Presigned(BOB),
            ),
            Refused,
        ),
        (
            "anonymous public read",
            get(&format!("/{PUBLIC_BUCKET}/{PUBLIC_PREFIX}k"), Auth::None),
            Served,
        ),
        (
            "anonymous public encoded",
            get(&format!("/{PUBLIC_BUCKET}/ope%6E/k"), Auth::None),
            Any,
        ),
        (
            "anonymous public list",
            get(
                &format!("/{PUBLIC_BUCKET}?list-type=2&prefix={PUBLIC_PREFIX}"),
                Auth::None,
            ),
            Any,
        ),
        // The anonymous principal runs only GetObject, HeadObject,
        // ListObjects and ListObjectsV2, by the s3s operation.
        (
            "anonymous public list v1",
            get(&format!("/{PUBLIC_BUCKET}?prefix={PUBLIC_PREFIX}"), Auth::None),
            Served,
        ),
        (
            "anonymous public list v2",
            get(
                &format!("/{PUBLIC_BUCKET}?list-type=2&prefix={PUBLIC_PREFIX}"),
                Auth::None,
            ),
            Served,
        ),
        (
            "anonymous public head object",
            req(
                Method::HEAD,
                &format!("/{PUBLIC_BUCKET}/{PUBLIC_PREFIX}k"),
                &[],
                Auth::None,
            ),
            Served,
        ),
        (
            "anonymous list multipart uploads",
            get(
                &format!("/{PUBLIC_BUCKET}?uploads&prefix={PUBLIC_PREFIX}"),
                Auth::None,
            ),
            Refused,
        ),
        (
            "anonymous list parts",
            get(
                &format!("/{PUBLIC_BUCKET}/{PUBLIC_PREFIX}k?uploadId=u1"),
                Auth::None,
            ),
            Refused,
        ),
        (
            "anonymous bucket acl",
            get(&format!("/{PUBLIC_BUCKET}?acl"), Auth::None),
            Refused,
        ),
        (
            "anonymous bucket versioning",
            get(&format!("/{PUBLIC_BUCKET}?versioning"), Auth::None),
            Refused,
        ),
        (
            "anonymous bucket location",
            get(&format!("/{PUBLIC_BUCKET}?location"), Auth::None),
            Refused,
        ),
        (
            "anonymous object tagging",
            get(
                &format!("/{PUBLIC_BUCKET}/{PUBLIC_PREFIX}k?tagging"),
                Auth::None,
            ),
            Refused,
        ),
        (
            "anonymous object acl",
            get(
                &format!("/{PUBLIC_BUCKET}/{PUBLIC_PREFIX}k?acl"),
                Auth::None,
            ),
            Refused,
        ),
        (
            "anonymous object attributes",
            req(
                Method::GET,
                &format!("/{PUBLIC_BUCKET}/{PUBLIC_PREFIX}k?attributes"),
                &[("x-amz-object-attributes", "ETag")],
                Auth::None,
            ),
            Refused,
        ),
        (
            "anonymous head bucket",
            req(
                Method::HEAD,
                &format!("/{PUBLIC_BUCKET}"),
                &[],
                Auth::None,
            ),
            Refused,
        ),
        (
            "anonymous private",
            get("/alpha-bucket/k", Auth::None),
            Refused,
        ),
        (
            "virtual host style",
            req(
                Method::GET,
                "/k.txt",
                &[("x-forwarded-host", "alpha-bucket.localhost")],
                v4(ALICE),
            ),
            Any,
        ),
        (
            "put object",
            req(Method::PUT, "/alpha-bucket/k.txt", &[], v4(ALICE)),
            Served,
        ),
        (
            "put tagging",
            req(Method::PUT, "/alpha-bucket/k.txt?tagging", &[], v4(ALICE)),
            Any,
        ),
        (
            "upload part",
            req(
                Method::PUT,
                "/alpha-bucket/k.txt?partNumber=1&uploadId=u1",
                &[],
                v4(ALICE),
            ),
            Any,
        ),
        (
            "create bucket",
            req(Method::PUT, "/alpha-bucket", &[], v4(ALICE)),
            Served,
        ),
        (
            "delete bucket",
            req(Method::DELETE, "/alpha-bucket", &[], v4(ALICE)),
            Served,
        ),
        (
            "delete object",
            req(Method::DELETE, "/alpha-bucket/k", &[], v4(ALICE)),
            Served,
        ),
        (
            "abort multipart",
            req(
                Method::DELETE,
                "/alpha-bucket/k?uploadId=u1",
                &[],
                v4(ALICE),
            ),
            Any,
        ),
        (
            "abort multipart by x-id",
            req(
                Method::DELETE,
                "/alpha-bucket/k?x-id=AbortMultipartUpload&uploadId=u1",
                &[],
                v4(ALICE),
            ),
            Any,
        ),
        (
            "delete object by x-id with an upload id",
            req(
                Method::DELETE,
                "/alpha-bucket/k?x-id=DeleteObject&uploadId=u1",
                &[],
                v4(ALICE),
            ),
            Any,
        ),
        (
            "batch delete",
            req(Method::POST, "/alpha-bucket?delete", &[], v4(ALICE)),
            Any,
        ),
        (
            "encoded batch delete",
            req(Method::POST, "/alpha-bucket?%64elete", &[], v4(ALICE)),
            Any,
        ),
        (
            "create multipart",
            req(Method::POST, "/alpha-bucket/k?uploads", &[], v4(ALICE)),
            Any,
        ),
        (
            "copy plain",
            req(
                Method::PUT,
                "/alpha-bucket/dst",
                &[("x-amz-copy-source", "/alpha-bucket/src")],
                v4(ALICE),
            ),
            Served,
        ),
        (
            "copy encoded",
            req(
                Method::PUT,
                "/alpha-bucket/dst",
                &[("x-amz-copy-source", "alpha-bucket/secre%74%2Fx")],
                v4(ALICE),
            ),
            Any,
        ),
        (
            "copy version",
            req(
                Method::PUT,
                "/alpha-bucket/dst",
                &[("x-amz-copy-source", "alpha-bucket/src?versionId=v1")],
                v4(ALICE),
            ),
            Any,
        ),
        (
            "unsigned payload",
            req(
                Method::PUT,
                "/alpha-bucket/k",
                &[],
                Auth::V4Header(ALICE, "UNSIGNED-PAYLOAD"),
            ),
            Any,
        ),
        (
            "chunked signed",
            req(
                Method::PUT,
                "/alpha-bucket/k",
                &chunked,
                Auth::V4Header(ALICE, "STREAMING-AWS4-HMAC-SHA256-PAYLOAD"),
            ),
            Any,
        ),
        (
            "chunked unsigned trailer",
            req(
                Method::PUT,
                "/alpha-bucket/k",
                &[
                    ("content-encoding", "aws-chunked"),
                    ("x-amz-decoded-content-length", "5"),
                    ("x-amz-trailer", "x-amz-checksum-crc32"),
                ],
                Auth::V4Header(ALICE, "STREAMING-UNSIGNED-PAYLOAD-TRAILER"),
            ),
            Any,
        ),
        (
            "chunked signed trailer",
            req(
                Method::PUT,
                "/alpha-bucket/k",
                &[
                    ("content-encoding", "aws-chunked"),
                    ("x-amz-decoded-content-length", "5"),
                    ("x-amz-trailer", "x-amz-checksum-crc32"),
                ],
                Auth::V4Header(ALICE, "STREAMING-AWS4-HMAC-SHA256-PAYLOAD-TRAILER"),
            ),
            Any,
        ),
        ("form post", form_post("/alpha-bucket"), Any),
        ("form post trailing slash", form_post("/alpha-bucket/"), Any),
        (
            "form post encoded bucket",
            form_post("/alpha-bucke%74"),
            Any,
        ),
        ("form post empty bucket", form_post("//alpha-bucket"), Any),
        (
            "form post double trailing",
            form_post("/alpha-bucket//"),
            Any,
        ),
        (
            "form post encoded slash",
            form_post("/alpha-bucket%2F"),
            Any,
        ),
    ];
    let mut signed_form = form_post("/alpha-bucket");
    signed_form.auth = v4(ALICE);
    t.push(("form post with authorization header", signed_form, Any));
    t
}

#[tokio::test]
async fn table_cases_honour_the_contract() {
    let h = harness().await;
    let mut failures = Vec::new();
    for (name, raw, expect) in table() {
        let out = run(&h, &raw)
            .await
            .unwrap_or_else(|| panic!("{name}: the harness could not build the request"));
        let served = out.seen.as_ref().is_some_and(|s| s.hook_admitted);
        match expect {
            Expect::Served if !served => failures.push(format!(
                "{name}: expected to be served, got {} (seen: {:?})",
                out.status, out.seen
            )),
            Expect::Refused if served => {
                failures.push(format!("{name}: expected a refusal, but it was served"))
            }
            _ => {}
        }
        let mut v: Vec<String> = out
            .seen
            .as_ref()
            .map(|s| violations(&raw.method, s))
            .unwrap_or_default();
        v.extend(form_violations(&raw, &out));
        for violation in v {
            failures.push(format!(
                "{name} ({} {}): {violation}",
                raw.method, raw.path_and_query
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "contract violations:\n{}",
        failures.join("\n")
    );
}

// ── unknown access keys ─────────────────────────────────────────────────

/// A response with the per-request values taken out: status, header names
/// and values (but the request id, the date and the length) and the body.
async fn answer(
    router: &Router,
    raw: &RawRequest,
    peer: Option<std::net::SocketAddr>,
) -> (StatusCode, Vec<(String, String)>, String) {
    let mut request = build(raw).expect("a request");
    if let Some(peer) = peer {
        request
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(peer));
    }
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let mut headers: Vec<(String, String)> = response
        .headers()
        .iter()
        .filter(|(k, _)| !["x-amz-request-id", "date", "content-length"].contains(&k.as_str()))
        .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
        .collect();
    headers.sort();
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let mut body = String::from_utf8_lossy(&body).to_string();
    for tag in ["RequestId", "HostId", "Resource"] {
        while let (Some(a), Some(b)) = (
            body.find(&format!("<{tag}>")),
            body.find(&format!("</{tag}>")),
        ) {
            body.replace_range(a..b + tag.len() + 3, "");
        }
    }
    (status, headers, body)
}

const NOBODY: User = User {
    ak: "AKNOBODY00000000009",
    sk: "nobody-secret-0000000000000000000000009",
};

/// An unknown or disabled access key id gets the answer of a known key with
/// a wrong secret, so the answer does not tell which key ids exist.
#[tokio::test]
async fn an_unknown_key_gets_the_answer_of_a_wrong_secret() {
    let h = harness().await;
    let wrong_secret = User {
        sk: "not-alice-secret",
        ..ALICE
    };
    type Sign = fn(User) -> Auth;
    let shapes: [(&str, Sign); 2] = [("header", v4), ("presigned", Auth::V4Presigned)];
    for (shape, auth) in shapes {
        let path = "/alpha-bucket/k.txt";
        let reference = answer(&h.prod, &get(path, auth(wrong_secret)), None).await;
        assert_eq!(reference.0, StatusCode::FORBIDDEN, "{shape}");
        assert!(
            reference.2.contains("SignatureDoesNotMatch"),
            "{shape}: {}",
            reference.2
        );
        for (who, user) in [("unknown", NOBODY), ("disabled", CAROL)] {
            let got = answer(&h.prod, &get(path, auth(user)), None).await;
            assert_eq!(got, reference, "{shape}: {who} key answers differently");
        }
    }
}

/// A request that the path or query decoder refuses gets one answer for
/// every caller whose signature does not verify: a known id (enabled, or
/// with a narrow policy), a disabled id and an unknown id alike, byte for
/// byte. Before the fix a known id got its own 400 from the authorization
/// middleware, and an unknown id the 400 of s3s: the answer told which key
/// ids exist.
#[tokio::test]
async fn a_malformed_request_gets_one_answer_for_every_unverified_caller() {
    let long_key = format!("/anybucket/{}", "a".repeat(1100));
    let paths = [
        "/anybucket/%FF".to_string(),
        "/anybucket/%C3%28".to_string(),
        "/anybucket/a%00b".to_string(),
        long_key,
        "/anybucket/a/../b".to_string(),
        "/anybucket/%2e%2e/b".to_string(),
        "//key".to_string(),
        "/%FF".to_string(),
        "/anybucket?prefix=%FF".to_string(),
        "/anybucket?%FF=1".to_string(),
        "/anybucket/k?versionId=%GG".to_string(),
        "/anybucket/k?partNumber=%FF&uploadId=x".to_string(),
    ];
    let h = harness().await;
    let mut failures = Vec::new();
    for method in [Method::GET, Method::PUT, Method::DELETE] {
        for path in &paths {
            let at = |u: User| req(method.clone(), path, &[], Auth::Garbage(u));
            let reference = answer(&h.prod, &at(NOBODY), None).await;
            for (who, user) in [
                ("alice", ALICE),
                ("dave (narrow policy)", DAVE),
                ("bob", BOB),
                ("disabled carol", CAROL),
            ] {
                let got = answer(&h.prod, &at(user), None).await;
                if got != reference {
                    failures.push(format!(
                        "{method} {path:.60}: {who} gets {:?} {:?}, an unknown id gets {:?} {:?}",
                        got.0, got.2, reference.0, reference.2
                    ));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Failed signatures count per (client address, access key id as sent),
/// whether the id exists or not. A locked-out id is that address's alone and
/// never refuses another id, so a real key is never locked out by guesses.
#[tokio::test]
async fn failed_signatures_are_counted_per_address_and_key_id_as_sent() {
    let h = harness_full(Default::default(), Default::default(), 3).await;
    let a: std::net::SocketAddr = "10.0.0.1:4000".parse().unwrap();
    let b: std::net::SocketAddr = "10.0.0.2:4000".parse().unwrap();
    let guess = |n: usize| {
        let ak: &'static str = Box::leak(format!("AKGUESS{n:013}").into_boxed_str());
        get("/alpha-bucket/k.txt", v4(User { ak, ..NOBODY }))
    };
    for n in 0..3 {
        let (status, ..) = answer(&h.prod, &guess(0), Some(a)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "guess {n}");
    }
    let (status, ..) = answer(&h.prod, &guess(0), Some(a)).await;
    assert_eq!(
        status,
        StatusCode::SERVICE_UNAVAILABLE,
        "the id is not limited"
    );
    // Another id at this address has its own count.
    let (status, ..) = answer(&h.prod, &guess(1), Some(a)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "one id limited another");
    // A real key from the same address is served (501: NopS3 got it).
    let real = get("/alpha-bucket/k.txt", v4(ALICE));
    let (status, ..) = answer(&h.prod, &real, Some(a)).await;
    assert_eq!(
        status,
        StatusCode::NOT_IMPLEMENTED,
        "a real key was locked out"
    );
    // The same id at another address is not limited.
    let (status, ..) = answer(&h.prod, &guess(0), Some(b)).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "the lockout crossed addresses"
    );
}

/// The same request sequence gets the same answers, the same delay and the
/// same lockout whether the access key id exists (wrong secret) or not.
#[tokio::test]
async fn a_known_and_an_unknown_key_id_get_the_same_answers_delays_and_lockout() {
    const GUESSES: [usize; 5] = [0, 3, 14, 15, 105];
    let wrong_secret = User {
        sk: "not-alice-secret",
        ..ALICE
    };
    // One rig per (candidate, guess count): the limiter state is the only
    // difference between runs.
    let mut rigs = Vec::new();
    for guesses in GUESSES {
        for known in [true, false] {
            let h = harness_full(Default::default(), Default::default(), 100).await;
            rigs.push((guesses, known, h));
        }
    }
    tokio::time::pause();
    let peer: std::net::SocketAddr = "10.0.0.1:4000".parse().unwrap();
    type Answered = (StatusCode, Vec<(String, String)>, String, Duration);
    let mut seen: std::collections::HashMap<usize, Vec<Answered>> = Default::default();
    for (guesses, known, h) in &rigs {
        // Bad guesses at other, unknown key ids from the same address.
        for n in 0..*guesses {
            let ak: &'static str = Box::leak(format!("AKGUESS{n:013}").into_boxed_str());
            let raw = get("/alpha-bucket/k.txt", v4(User { ak, ..NOBODY }));
            answer(&h.prod, &raw, Some(peer)).await;
        }
        // Then the candidate: an existing id with a wrong secret, or not.
        let candidate = if *known { wrong_secret } else { NOBODY };
        let started = tokio::time::Instant::now();
        let (status, headers, body) = answer(
            &h.prod,
            &get("/alpha-bucket/k.txt", v4(candidate)),
            Some(peer),
        )
        .await;
        seen.entry(*guesses)
            .or_default()
            .push((status, headers, body, started.elapsed()));
    }
    for (guesses, answers) in seen {
        assert_eq!(
            answers[0], answers[1],
            "after {guesses} bad guesses an existing and a missing key id differ \
             (answer or delay)"
        );
    }
}

/// Through the whole lockout, an existing key id with a wrong secret and a
/// missing key id get the same answers and the same delays, request for
/// request. After the lockout, the existing id with its right secret is
/// served (501: the stand-in handler got it), without delay.
#[tokio::test]
async fn a_known_and_an_unknown_key_id_answer_alike_through_a_lockout() {
    let wrong_secret = User {
        sk: "not-alice-secret",
        ..ALICE
    };
    let mut rigs = Vec::new();
    for known in [true, false] {
        rigs.push((
            known,
            harness_full(Default::default(), Default::default(), 20).await,
        ));
    }
    tokio::time::pause();
    let peer: std::net::SocketAddr = "10.0.0.1:4000".parse().unwrap();
    type Answered = (StatusCode, Vec<(String, String)>, String, Duration);
    let mut seen: Vec<Vec<Answered>> = Vec::new();
    for (known, h) in &rigs {
        let candidate = if *known { wrong_secret } else { NOBODY };
        let mut answers = Vec::new();
        for _ in 0..24 {
            let started = tokio::time::Instant::now();
            let (status, headers, body) = answer(
                &h.prod,
                &get("/alpha-bucket/k.txt", v4(candidate)),
                Some(peer),
            )
            .await;
            answers.push((status, headers, body, started.elapsed()));
        }
        if *known {
            let started = tokio::time::Instant::now();
            let (status, ..) =
                answer(&h.prod, &get("/alpha-bucket/k.txt", v4(ALICE)), Some(peer)).await;
            assert_eq!(
                status,
                StatusCode::NOT_IMPLEMENTED,
                "a verified request was refused during the lockout"
            );
            assert_eq!(
                started.elapsed(),
                Duration::ZERO,
                "a verified request was delayed"
            );
        }
        seen.push(answers);
    }
    for (n, (a, b)) in seen[0].iter().zip(&seen[1]).enumerate() {
        assert_eq!(a, b, "request {n}: a known and a missing key id differ");
    }
    assert_eq!(seen[0][23].0, StatusCode::SERVICE_UNAVAILABLE, "locked out");
}

/// No authorization verdict reaches a caller whose signature is not
/// verified: a denied resource answers a wrong secret and an unknown key id
/// alike, and only the right secret learns `AccessDenied`.
#[tokio::test]
async fn a_denied_resource_is_shown_only_after_the_signature_verifies() {
    let h = harness().await;
    let wrong_secret = User {
        sk: "not-dave-secret",
        ..DAVE
    };
    type Sign = fn(User) -> Auth;
    let shapes: [(&str, Sign); 2] = [("header", v4), ("presigned", Auth::V4Presigned)];
    for (shape, auth) in shapes {
        for path in [
            "/secret-bucket/k.txt",
            "/secret-bucket?list-type=2",
            "/other-bucket/x/y.txt",
        ] {
            let unknown = answer(&h.prod, &get(path, auth(NOBODY)), None).await;
            assert_eq!(unknown.0, StatusCode::FORBIDDEN, "{shape} {path}");
            assert!(unknown.2.contains("SignatureDoesNotMatch"), "{}", unknown.2);
            let known = answer(&h.prod, &get(path, auth(wrong_secret)), None).await;
            assert_eq!(
                known, unknown,
                "{shape} {path}: a known key id answers differently"
            );
            let right = answer(&h.prod, &get(path, auth(DAVE)), None).await;
            assert_eq!(right.0, StatusCode::FORBIDDEN, "{shape} {path}");
            assert!(
                right.2.contains("AccessDenied"),
                "{shape} {path}: {}",
                right.2
            );
        }
    }
}

/// Two `Authorization` headers (s3s verifies neither) get 501 before
/// admission, also on a public prefix and with no valid signature.
#[tokio::test]
async fn two_authorization_headers_get_501_before_admission() {
    let h = harness().await;
    let public = format!("/{PUBLIC_BUCKET}/{PUBLIC_PREFIX}k");
    for raw in [
        get("/alpha-bucket/k.txt", Auth::DuplicateHeaders(ALICE, BOB)),
        get("/alpha-bucket/k.txt", Auth::DuplicateHeaders(ALICE, ALICE)),
        get(&public, Auth::DuplicateHeaders(ALICE, BOB)),
        req(
            Method::GET,
            &public,
            &[("authorization", "junk-one"), ("authorization", "junk-two")],
            Auth::None,
        ),
    ] {
        let (status, _, body) = answer(&h.prod, &raw, None).await;
        assert_eq!(
            status,
            StatusCode::NOT_IMPLEMENTED,
            "{}: {body}",
            raw.path_and_query
        );
        assert!(body.contains("<Code>NotImplemented</Code>"), "{body}");
    }
}

/// A denied write is refused at the access hook: the PutObject handler never
/// runs, so it never reads the body.
#[tokio::test]
async fn a_denied_write_never_reaches_the_handler_or_reads_its_body() {
    let h = harness().await;
    for (what, user) in [
        ("right secret", DAVE),
        (
            "wrong secret",
            User {
                sk: "not-dave-secret",
                ..DAVE
            },
        ),
    ] {
        let raw = RawRequest {
            method: Method::PUT,
            path_and_query: "/secret-bucket/k.txt".into(),
            headers: vec![],
            body: vec![7u8; 1 << 20],
            auth: Auth::V4Header(user, "UNSIGNED-PAYLOAD"),
        };
        let out = run(&h, &raw).await.expect("a request");
        assert_eq!(out.status, StatusCode::FORBIDDEN, "{what}");
        assert!(
            out.seen.as_ref().is_none_or(|s| s.put.is_none()),
            "{what}: the PutObject handler ran: {:?}",
            out.seen
        );
        assert!(
            !out.seen.as_ref().is_some_and(|s| s.hook_admitted),
            "{what}: the hook admitted a denied write"
        );
    }
}

// ── the payload-hash shapes ─────────────────────────────────────────────

const HELLO_SHA256: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
const HELLO_SHA256_UPPER: &str = "2CF24DBA5FB0A30E26E83B2AC5B9E29E1B161E5C1FA7425E73043362938B9824";

/// What s3s does with a PutObject body of one signing shape.
#[derive(Debug, Clone, Copy, PartialEq)]
enum BodyCheck {
    /// The handler read the whole body.
    Delivered,
    /// The body read failed: s3s's hash check refused the bytes.
    Refused,
    /// s3s refused the request before the handler.
    NotReached,
}

/// A node whose IAM database no sync confirmed refuses the requests that
/// are judged against it (a key pair, signed or presigned, and a form
/// POST) with a retryable 503, and serves the ones that read no IAM
/// database: public prefix, CORS preflight, the `HEAD /` probe. One
/// confirmation (or the operator override) opens the users again.
#[tokio::test]
async fn an_unconfirmed_iam_database_refuses_only_what_it_judges() {
    use crate::coordination::{if_match::ProfileCell, CoordinationStatus};
    let status = CoordinationStatus::with_bucket(ProfileCell::unknown(), false);
    let h = harness_with(status.clone()).await;
    let code = |raw: RawRequest| {
        let h = &h;
        async move { run(h, &raw).await.expect("a request").status }
    };
    let key = format!("/{PUBLIC_BUCKET}/other/k");
    let public = format!("/{PUBLIC_BUCKET}/{PUBLIC_PREFIX}k");

    assert_eq!(
        code(get(&key, v4(ALICE))).await,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        code(get(&key, Auth::V4Presigned(ALICE))).await,
        StatusCode::SERVICE_UNAVAILABLE
    );
    let mut form = form_post(&format!("/{PUBLIC_BUCKET}"));
    form.headers
        .push(("content-length".into(), form.body.len().to_string()));
    assert_eq!(code(form).await, StatusCode::SERVICE_UNAVAILABLE);
    // No IAM database is read: these are served.
    // `NopS3` answers 501 to what reaches it: 501 = served.
    assert_eq!(
        code(get(&public, Auth::None)).await,
        StatusCode::NOT_IMPLEMENTED
    );
    assert_ne!(
        code(req(Method::OPTIONS, &key, &[], Auth::None)).await,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_ne!(
        code(req(Method::HEAD, "/", &[], Auth::None)).await,
        StatusCode::SERVICE_UNAVAILABLE
    );
    // A sync confirms the database: the users are judged again.
    status.confirm_iam();
    assert_eq!(
        code(get(&key, v4(ALICE))).await,
        StatusCode::NOT_IMPLEMENTED
    );

    // The operator override serves the local copy.
    let over = CoordinationStatus::with_bucket(ProfileCell::unknown(), true);
    let h = harness_with(over).await;
    assert_eq!(
        run(&h, &get(&key, v4(ALICE)))
            .await
            .expect("a request")
            .status,
        StatusCode::NOT_IMPLEMENTED
    );
}

/// The second layer of the gate, the s3s secret lookup, refuses an
/// unconfirmed database on its own (the `bare` router is s3s with that
/// lookup and no middleware). The first layer, the SigV4 middleware, is
/// tested alone in `api::auth` (`the_middleware_alone_refuses_...`).
#[tokio::test]
async fn the_s3s_secret_lookup_refuses_an_unconfirmed_database_alone() {
    use crate::coordination::{if_match::ProfileCell, CoordinationStatus};
    let key = format!("/{PUBLIC_BUCKET}/other/k");
    let h = harness_layers(
        Default::default(),
        CoordinationStatus::with_bucket(ProfileCell::unknown(), false),
    )
    .await;
    let (status, _) = send(&h.bare, &get(&key, v4(ALICE)))
        .await
        .expect("a request");
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    // A confirmed database: the lookup finds the key and s3s serves it.
    let h = harness_layers(Default::default(), Default::default()).await;
    let (status, _) = send(&h.bare, &get(&key, v4(ALICE)))
        .await
        .expect("a request");
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
}

/// P2.4: the adapter stores the signed `x-amz-content-sha256` as the
/// body's SHA-256, without hashing the body, exactly when
/// `s3s_verified_payload_sha256` says s3s verified it. One row per body
/// shape s3s 0.14 distinguishes (`ops/signature.rs`): the row states what
/// s3s does with a right and a wrong body, and whether the adapter trusts
/// the digest. The invariant in `violations` (a trusted digest always
/// matches the delivered body) runs on every row and on the generated
/// requests.
#[tokio::test]
async fn s3s_verifies_the_payload_hash_we_trust() {
    use BodyCheck::*;
    let h = harness().await;
    let put = |auth: Auth, body: &[u8], headers: &[(&str, &str)]| {
        let mut r = req(Method::PUT, "/alpha-bucket/k.bin", headers, auth);
        r.body = body.to_vec();
        // A streaming PUT declares its length (s3s answers 411 otherwise).
        r.headers
            .push(("content-length".into(), body.len().to_string()));
        r
    };
    // A body of many chunks, the size that goes to a spool file: s3s checks
    // the hash as it streams, the last chunk decides.
    let big: Vec<u8> = (0..1024 * 1024 + 7).map(|i| (i % 251) as u8).collect();
    let mut big_wrong = big.clone();
    *big_wrong.last_mut().unwrap() ^= 1;
    let big_sha: &'static str =
        Box::leak(hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&big)).into_boxed_str());
    // (name, request, the adapter trusts the digest, what s3s does)
    let rows: Vec<(&str, RawRequest, bool, BodyCheck)> = vec![
        (
            "v4 header, lowercase hex, large body",
            put(Auth::V4Header(ALICE, big_sha), &big, &[]),
            true,
            Delivered,
        ),
        (
            "v4 header, lowercase hex, large body, last byte wrong",
            put(Auth::V4Header(ALICE, big_sha), &big_wrong, &[]),
            true,
            Refused,
        ),
        (
            "v4 header, lowercase hex, right body",
            put(Auth::V4Header(ALICE, HELLO_SHA256), b"hello", &[]),
            true,
            Delivered,
        ),
        (
            "v4 header, lowercase hex, wrong body",
            put(Auth::V4Header(ALICE, HELLO_SHA256), b"jello", &[]),
            true,
            Refused,
        ),
        (
            "v4 header, lowercase hex, longer body",
            put(Auth::V4Header(ALICE, HELLO_SHA256), b"hello!", &[]),
            true,
            Refused,
        ),
        (
            // s3s parses only lowercase hex as a payload hash.
            "v4 header, uppercase hex",
            put(Auth::V4Header(ALICE, HELLO_SHA256_UPPER), b"hello", &[]),
            false,
            NotReached,
        ),
        (
            "v4 header, UNSIGNED-PAYLOAD, any body",
            put(Auth::V4Header(ALICE, "UNSIGNED-PAYLOAD"), b"jello", &[]),
            false,
            Delivered,
        ),
        (
            // s3s checks the chunk signatures; this body has none.
            "v4 header, STREAMING signed",
            put(
                Auth::V4Header(ALICE, "STREAMING-AWS4-HMAC-SHA256-PAYLOAD"),
                b"5\r\nhello\r\n0\r\n\r\n",
                &[],
            ),
            false,
            Refused,
        ),
        (
            // A presigned v4 URL with an unsigned payload-hash header: s3s
            // refuses it (403) before the handler, so no body is read.
            "presigned v4, wrong body under a hex header",
            put(
                Auth::V4Presigned(ALICE),
                b"jello",
                &[("x-amz-content-sha256", HELLO_SHA256)],
            ),
            false,
            NotReached,
        ),
        (
            // s3s would check the SigV2 query and verify no body while the
            // SigV4 header claims a hash, so the adapter never trusts this
            // shape (truth table `s3s_verified_payload_sha256_truth_table`).
            // Here s3s refuses it before the handler: the SigV2
            // string-to-sign covers the `x-amz-*` headers that the SigV4
            // signature adds, which this harness does not sign.
            "sigv2 presigned + v4 header, same user, wrong body",
            put(Auth::V2PresignedAndV4Header(ALICE, ALICE), b"jello", &[]),
            false,
            NotReached,
        ),
    ];
    let mut failures = Vec::new();
    for (name, raw, want_trusted, want_body) in rows {
        let out = run(&h, &raw)
            .await
            .unwrap_or_else(|| panic!("{name}: the harness could not build the request"));
        let put_seen = out.seen.as_ref().and_then(|s| s.put.clone());
        let got_body = match &put_seen {
            None => NotReached,
            Some(PutSeen { body: Ok(_), .. }) => Delivered,
            Some(PutSeen { body: Err(_), .. }) => Refused,
        };
        if got_body != want_body {
            failures.push(format!(
                "{name}: s3s {got_body:?}, expected {want_body:?} ({}, {:?})",
                out.status, put_seen
            ));
        }
        if let Some(p) = &put_seen {
            if p.trusted_sha256.is_some() != want_trusted {
                failures.push(format!(
                    "{name}: trusted digest {:?}, expected trusted = {want_trusted}",
                    p.trusted_sha256
                ));
            }
        }
        if let Some(seen) = &out.seen {
            for violation in violations(&raw.method, seen) {
                failures.push(format!("{name}: {violation}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// ── the generator ───────────────────────────────────────────────────────

fn segment() -> impl Strategy<Value = String> {
    prop_oneof![
        6 => Just("k".to_string()),
        3 => Just("secret.txt".to_string()),
        3 => Just("open".to_string()),
        2 => Just(String::new()),
        1 => Just(".".to_string()),
        1 => Just("..".to_string()),
        1 => Just("%2E".to_string()),
        2 => Just("%2F".to_string()),
        1 => Just("%2f".to_string()),
        2 => Just("%74".to_string()),
        1 => Just("%25".to_string()),
        1 => Just("%2B".to_string()),
        2 => Just("a+b".to_string()),
        1 => Just("%20".to_string()),
        2 => Just("%E6%97%A5".to_string()),
        1 => Just("%C3%A9".to_string()),
        1 => Just("a=b&c".to_string()),
        1 => Just("%".to_string()),
        1 => Just("%zz".to_string()),
        1 => Just("%ff".to_string()),
        4 => "[a-z0-9._~-]{1,6}",
    ]
}

fn bucket_segment() -> impl Strategy<Value = String> {
    prop_oneof![
        8 => Just("alpha-bucket".to_string()),
        4 => Just(PUBLIC_BUCKET.to_string()),
        2 => Just("alph%61-bucket".to_string()),
        1 => Just("Alpha-Bucket".to_string()),
        1 => Just(String::new()),
        2 => Just("alpha-bucket%2Fk".to_string()),
        1 => Just("pub-bucke%74".to_string()),
    ]
}

fn query_param() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("list-type=2".to_string()),
        Just("prefix=open%2F".to_string()),
        Just("prefix=a+b".to_string()),
        Just("%70refix=secret".to_string()),
        Just("prefix=".to_string()),
        Just("delimiter=%2F".to_string()),
        Just("encoding-type=url".to_string()),
        Just("max-keys=5".to_string()),
        Just("start-after=x".to_string()),
        Just("uploadId=u1".to_string()),
        Just("partNumber=1".to_string()),
        Just("uploads".to_string()),
        Just("delete".to_string()),
        Just("%64elete".to_string()),
        Just("tagging".to_string()),
        Just("acl".to_string()),
        Just("versionId=v1".to_string()),
        Just("versioning".to_string()),
        Just("location".to_string()),
        Just("versions".to_string()),
        Just("analytics&id=a1".to_string()),
        Just("x-id=GetObject".to_string()),
        Just("x-id=ListObjectsV2".to_string()),
    ]
}

fn user() -> impl Strategy<Value = User> {
    prop_oneof![Just(ALICE), Just(BOB)]
}

fn auth() -> impl Strategy<Value = Auth> {
    prop_oneof![
        2 => Just(Auth::None),
        8 => user().prop_map(v4),
        2 => user().prop_map(|u| Auth::V4Header(u, "UNSIGNED-PAYLOAD")),
        1 => user().prop_map(|u| Auth::V4Header(u, "STREAMING-AWS4-HMAC-SHA256-PAYLOAD")),
        1 => user().prop_map(|u| Auth::V4Header(u, "STREAMING-UNSIGNED-PAYLOAD-TRAILER")),
        1 => user().prop_map(|u| Auth::V4Header(u, "STREAMING-AWS4-HMAC-SHA256-PAYLOAD-TRAILER")),
        4 => user().prop_map(Auth::V4Presigned),
        1 => (user(), user()).prop_map(|(a, b)| Auth::V4PresignedAndHeader(a, b)),
        1 => (user(), user()).prop_map(|(a, b)| Auth::DuplicateHeaders(a, b)),
        2 => user().prop_map(Auth::V2Header),
        2 => user().prop_map(Auth::V2Presigned),
        1 => (user(), user()).prop_map(|(a, b)| Auth::V2PresignedAndV4Header(a, b)),
    ]
}

fn raw_request() -> impl Strategy<Value = RawRequest> {
    let method = prop_oneof![
        Just(Method::GET),
        Just(Method::HEAD),
        Just(Method::PUT),
        Just(Method::POST),
        Just(Method::DELETE),
    ];
    let extra_header = prop_oneof![
        Just(None),
        Just(Some(("x-amz-copy-source", "/alpha-bucket/src"))),
        Just(Some(("x-amz-copy-source", "alpha-bucket/secre%74%2Fx"))),
        Just(Some((
            "x-amz-copy-source",
            "pub-bucket/open/%E6%97%A5?versionId=v"
        ))),
        Just(Some(("content-encoding", "aws-chunked"))),
        Just(Some((
            "content-type",
            "multipart/form-data; boundary=XBOUNDARYX"
        ))),
    ];
    (
        method,
        bucket_segment(),
        proptest::collection::vec(segment(), 0..4),
        prop::bool::ANY,
        proptest::collection::vec(query_param(), 0..3),
        auth(),
        extra_header,
    )
        .prop_map(|(method, bucket, segs, trailing, query, auth, extra)| {
            let mut path = format!("/{bucket}");
            for s in &segs {
                path.push('/');
                path.push_str(s);
            }
            if trailing {
                path.push('/');
            }
            let pq = if query.is_empty() {
                path
            } else {
                format!("{path}?{}", query.join("&"))
            };
            let mut headers = Vec::new();
            let mut body = Vec::new();
            if let Some((k, v)) = extra {
                if k == "content-type" {
                    let (ct, b) = form_body();
                    headers.push(("content-type".to_string(), ct));
                    body = b;
                } else {
                    headers.push((k.to_string(), v.to_string()));
                }
            }
            RawRequest {
                method,
                path_and_query: pq,
                headers,
                body,
                auth,
            }
        })
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 256, ..ProptestConfig::default() })]

    /// Random raw requests: whatever reaches the s3s access hook, both
    /// parsers agree on it.
    #[test]
    fn generated_requests_honour_the_contract(raw in raw_request()) {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let out = rt.block_on(async { run(&harness().await, &raw).await });
        prop_assume!(out.is_some());
        let out = out.unwrap();
        let mut v: Vec<String> = out
            .seen
            .as_ref()
            .map(|s| violations(&raw.method, s))
            .unwrap_or_default();
        v.extend(form_violations(&raw, &out));
        prop_assert!(v.is_empty(), "{} {} ({:?}): {:?}", raw.method, raw.path_and_query, raw.auth, v);
    }
}

/// The generator is not vacuous: a fixed sample of its requests gets past
/// both parsers often enough, over enough distinct operations, for the
/// property above to mean something.
#[tokio::test]
async fn generated_requests_reach_the_hook() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;
    let h = harness().await;
    let mut runner = TestRunner::deterministic();
    let strategy = raw_request();
    let (mut built, mut served) = (0, 0);
    let mut ops = std::collections::BTreeSet::new();
    let mut failures = Vec::new();
    for _ in 0..400 {
        let raw = strategy.new_tree(&mut runner).unwrap().current();
        let Some(out) = run(&h, &raw).await else {
            continue;
        };
        built += 1;
        let mut v: Vec<String> = out
            .seen
            .as_ref()
            .map(|s| violations(&raw.method, s))
            .unwrap_or_default();
        v.extend(form_violations(&raw, &out));
        for violation in v {
            failures.push(format!(
                "{} {}: {violation}",
                raw.method, raw.path_and_query
            ));
        }
        if let Some(seen) = out.seen.filter(|s| s.hook_admitted) {
            served += 1;
            ops.insert(seen.op);
        }
    }
    assert!(
        failures.is_empty(),
        "contract violations:\n{}",
        failures.join("\n")
    );
    assert!(
        built >= 300,
        "only {built}/400 generated requests were valid HTTP"
    );
    assert!(
        served * 3 >= built,
        "only {served}/{built} generated requests reached the handler"
    );
    assert!(
        ops.len() >= 15,
        "only these operations were exercised: {ops:?}"
    );
}

/// `s3_op` names the operation s3s runs for every query name its routing
/// reads, alone and in the pairs that change the pick, on each path shape,
/// with and without the headers that route.
#[tokio::test]
async fn s3_op_names_the_operation_s3s_runs_for_every_routing_name() {
    use crate::api::s3_op::{s3_op, S3Op};
    let h = harness().await;
    let mut queries: Vec<String> = vec![String::new()];
    queries.extend(
        crate::api::s3_op::routing_query_names()
            .into_iter()
            .map(str::to_string),
    );
    queries.extend(
        [
            "list-type=2",
            "list-type=2&list-type=2",
            "select&select-type=2",
            "partNumber=1&uploadId=u",
            "analytics&id=a",
            "id=a&list-type=2",
            "annotation&annotationName=n",
            "x-id=GetObject",
            "x-id=ListObjectsV2",
            "x-id=HeadBucket",
            "x-id=Nope",
            "x-id=GetObject&x-id=GetObject",
            "acl&tagging",
            "uploads&delete",
            "uploadId=u",
            "x-id=DeleteObject&uploadId=u",
            "x-id=AbortMultipartUpload&uploadId=u",
        ]
        .map(str::to_string),
    );
    let headers: [&[(&str, &str)]; 3] = [
        &[],
        &[("x-amz-copy-source", "alpha-bucket/src")],
        &[("x-amz-request-route", "r"), ("x-amz-request-token", "t")],
    ];
    let (mut reached, mut failures) = (0, Vec::new());
    for method in [
        Method::GET,
        Method::HEAD,
        Method::PUT,
        Method::POST,
        Method::DELETE,
    ] {
        for path in ["/", "/alpha-bucket", "/alpha-bucket/k"] {
            for query in &queries {
                for extra in headers {
                    let pq = if query.is_empty() {
                        path.to_string()
                    } else {
                        format!("{path}?{query}")
                    };
                    let raw = req(method.clone(), &pq, extra, v4(ALICE));
                    let Some(out) = run(&h, &raw).await else {
                        continue;
                    };
                    let request = build(&raw).expect("built above");
                    let target = RequestTarget::from_uri(request.uri()).unwrap();
                    let predicted = s3_op(&method, &target, request.headers());
                    match &out.seen {
                        Some(seen) => {
                            reached += 1;
                            if predicted.name() != Some(seen.op.as_str()) {
                                failures.push(format!(
                                    "{method} {pq} {extra:?}: predicted {predicted:?}, s3s {}",
                                    seen.op
                                ));
                            }
                        }
                        None if matches!(predicted, S3Op::Op(_)) && out.status.as_u16() >= 500 => {
                            failures.push(format!(
                                "{method} {pq} {extra:?}: predicted {predicted:?}, s3s answered {}",
                                out.status
                            ));
                        }
                        None => {}
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(reached >= 300, "only {reached} requests reached the hook");
}

/// `x-amz-copy-source` is authorized by the adapter, not the middleware, so
/// the table above never sees it. The key the adapter authorizes must be
/// the key the engine reads from s3s's parse of the header, or the engine
/// must refuse that key (review 4: `b//k` once escaped a Deny on `b/k*`).
#[test]
fn copy_source_authorized_key_is_the_key_the_engine_reads() {
    let headers = [
        "bkt/k",
        "/bkt/k",
        "bkt//k",
        "bkt///k",
        "bkt/%2Fk",
        "bkt/a%2Fk",
        "bkt/%2E%2E/k",
        "bkt/a/../k",
        "bkt/./k",
        "bkt/a+b",
        "bkt/a%20b",
        "bkt/a%2Bb",
        "bkt/k?versionId=null",
    ];
    let mut checked = 0;
    for header in headers {
        let Ok(source) = s3s::dto::CopySource::parse(header) else {
            continue;
        };
        let Ok((bucket, authorized)) = crate::s3_adapter_s3s::copy_source_bucket_key(&source)
        else {
            continue;
        };
        let s3s::dto::CopySource::Bucket { key: parsed, .. } = &source else {
            unreachable!("copy_source_bucket_key accepts only bucket sources");
        };
        let engine = crate::types::ObjectKey::parse(&bucket, parsed);
        if engine.validate_object().is_err() {
            continue; // never served
        }
        assert_eq!(authorized, engine.full_key(), "x-amz-copy-source: {header}");
        checked += 1;
    }
    assert!(checked >= 8, "only {checked} copy sources were servable");
}

// ── client refusals in the log ──────────────────────────────────────────

/// A normal refusal (403 for a request with no signature) is no ERROR line: s3s logs every operation error at ERROR.
#[tokio::test]
async fn a_refused_request_is_not_logged_as_an_error() {
    use tracing_subscriber::layer::SubscriberExt;
    let h = harness().await;
    let capture = crate::test_log_capture::capture_with(|sink| {
        tracing_subscriber::registry()
            .with(
                tracing_subscriber::EnvFilter::try_new(crate::audit::with_pinned_directives(
                    "info",
                ))
                .unwrap(),
            )
            .with(crate::client_refusal_log::DemoteClientRefusals)
            .with(
                tracing_subscriber::fmt::layer()
                    .with_ansi(false)
                    .with_writer(sink),
            )
    });
    let (status, _) = send(&h.prod, &get("/secret-bucket/k.txt", v4(DAVE)))
        .await
        .expect("sent");
    assert_eq!(status.as_u16(), 403, "a signed request that no rule allows");
    let logged = capture.text();
    assert!(
        !logged.lines().any(|l| l.contains("ERROR")),
        "a 403 reached the log as ERROR:\n{logged}"
    );
}

// ── secrets in logs ─────────────────────────────────────────────────────

/// E10/F36: with the production log filter at its most verbose
/// (`RUST_LOG=trace`) a presigned request logs neither its signature, nor
/// its credential, nor the `Authorization` header of a header-signed one.
/// Every request goes through the production router, so every layer, the
/// TraceLayer span and s3s's own request log are in the capture.
#[tokio::test]
async fn a_request_never_logs_its_signature_or_credential() {
    let h = harness().await;
    let capture = crate::test_log_capture::capture(&crate::audit::with_pinned_directives(
        "trace,aws_sigv4=off",
    ));

    let mut secrets: Vec<String> = Vec::new();
    for raw in [
        get("/b/key.txt", Auth::V4Presigned(ALICE)),
        get("/b/key.txt", v4(ALICE)),
        get("/b/key.txt", Auth::V2Presigned(ALICE)),
        get("/b/?list-type=2&prefix=x", Auth::V4Presigned(BOB)),
    ] {
        let request = build(&raw).expect("request builds");
        let uri = request.uri().to_string();
        // The values to look for: the signature and the credential of the
        // presigned query, the whole `Authorization` header otherwise.
        for pair in uri.split_once('?').map_or("", |(_, q)| q).split('&') {
            if let Some((name, value)) = pair.split_once('=') {
                if ["x-amz-signature", "x-amz-credential", "signature"]
                    .contains(&name.to_ascii_lowercase().as_str())
                {
                    secrets.push(value.to_string());
                }
            }
        }
        if let Some(auth) = request.headers().get("authorization") {
            let auth = auth.to_str().unwrap();
            if let Some(sig) = auth.split("Signature=").nth(1) {
                secrets.push(sig.to_string());
            }
        }
        send(&h.prod, &raw).await.expect("sent");
    }
    secrets.retain(|s| s.len() >= 16);
    assert!(
        secrets.len() >= 4,
        "the requests carry secrets: {secrets:?}"
    );
    secrets.extend([ALICE.sk.to_string(), BOB.sk.to_string()]);

    // Each layer that could log a secret must be in the capture, or a
    // "not logged" check on it checks nothing.
    capture.require_target("tower_http");
    capture.require_target("s3s");
    let logged = capture.text();
    assert!(
        logged.contains("request"),
        "the capture saw the request logs:\n{logged}"
    );
    for secret in &secrets {
        assert!(
            !logged.contains(secret.as_str()),
            "a secret reached the log: {secret}\n{logged}"
        );
    }
}
