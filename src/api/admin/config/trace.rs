// SPDX-License-Identifier: BUSL-1.1

//! Request-trace admin handler.
//!
//! `POST /_/api/admin/config/trace` — follow a synthetic request through the
//! pure stage functions of the live S3 path, in its layer order, and return
//! where it stops (`trace_outcome`). No stage is modelled twice.

use crate::api::admin::extract::{AdminJson, AdminQuery};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;

use super::super::AdminState;
use crate::api::admin::path_guard::AdminObjectPath;

/// Synthetic request for the trace endpoint. `authenticated` is not an
/// input: as on the live path, it follows from an `Authorization` header or
/// a presigned query.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TraceRequest {
    /// HTTP method (case-insensitive; we uppercase it before matching).
    pub method: String,
    /// Full request path, e.g. `/my-bucket/releases/v1.zip` or `/my-bucket/`.
    pub path: String,
    /// Optional raw query string (e.g. `prefix=releases/`). Accepted both
    /// with and without a leading `?`.
    #[serde(default)]
    pub query: Option<String>,
    /// Request headers by name (`authorization`, `content-type`, ...).
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// Client address. When `None`, the caller's, by the live extraction.
    #[serde(default)]
    pub source_ip: Option<std::net::IpAddr>,
    /// Trace the request as signed by this IAM user (a verified signature).
    #[serde(default)]
    pub user_id: Option<i64>,
    /// The `key` field of a form upload: the request line names only the bucket.
    #[serde(default)]
    pub form_key: Option<AdminObjectPath>,
}

#[derive(Serialize)]
pub struct TraceResponse {
    /// Resolved request inputs the evaluator saw. Echoed back so operators
    /// can verify parsing (e.g. case-folding on the bucket, percent-decoding
    /// on the key).
    pub resolved: TraceResolved,
    /// Admission-layer decision for the request line.
    pub admission: crate::admission::Decision,
    /// What an `allow-anonymous` decision grants this request (the same
    /// function the live path uses). `null` for any other decision, and
    /// for a write: writes are never granted anonymously.
    pub anonymous_grant: Option<crate::admission::AnonymousGrant>,
    /// `true` when the chain also decides per RESOURCE: a copy source, each
    /// key of a batch delete, the key of a form POST and every listed key
    /// meet the blocks that name a `bucket` or a `path_glob`. The decision
    /// above is for the request line alone.
    pub per_resource_rules: bool,
    /// For a LIST: `true` when those rules narrow what the listing shows
    /// (keys that a `deny` / `reject` refuses are dropped; an anonymous
    /// LIST shows only the keys an `allow-anonymous` block admits).
    pub listing_filtered: bool,
    /// With a `user_id`: what IAM decides for that user, by the function
    /// the live authorization middleware calls.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iam: Option<IamTrace>,
    /// THE answer of the live path: where it stops, its status and why.
    pub outcome: TraceOutcome,
}

/// The layer of the live path that decides a request.
#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TraceStage {
    /// The CORS layer answers every OPTIONS request.
    Cors,
    /// A second `Authorization` header, an over-long key or query text.
    InputLimits,
    /// An admission block (`deny` / `reject`, also on a form key).
    Admission,
    /// The auth mode: a locked config DB, an unconfirmed IAM database.
    AuthMode,
    /// The SigV4 credential: missing, malformed, SigV2, or not verifiable here.
    Signature,
    /// The access key id has no enabled user.
    Identity,
    /// The IAM decision of the principal.
    Policy,
    /// An operation the anonymous principal may not run.
    Access,
    /// The `HEAD /` connection probe.
    HeadProbe,
    /// A request shape the router or s3s refuses.
    Router,
    /// The browser form upload handler.
    FormUpload,
    /// The S3 operation runs.
    Operation,
}

/// Where the live path stops, its status (`null`: the trace cannot know)
/// and why: the S3 error code, the block, the audit label or the operation.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct TraceOutcome {
    pub stage: TraceStage,
    pub status: Option<u16>,
    pub reason: String,
}

impl TraceOutcome {
    fn answer(stage: TraceStage, status: u16, reason: impl Into<String>) -> Self {
        Self {
            stage,
            status: Some(status),
            reason: reason.into(),
        }
    }

    fn refused(stage: TraceStage, error: &crate::api::S3Error) -> Self {
        Self::answer(stage, error.status_code().as_u16(), error.code())
    }

    fn unknown(stage: TraceStage, reason: impl Into<String>) -> Self {
        Self {
            stage,
            status: None,
            reason: reason.into(),
        }
    }
}

/// The IAM part of a trace.
#[derive(Serialize, Debug)]
pub struct IamTrace {
    pub user: String,
    pub allowed: bool,
    /// Where the request was decided: `admission` (a block refused it),
    /// `identity` (the user is disabled) or `policy` (the user's rules).
    pub stage: &'static str,
    /// The admission block name, `user_disabled`, or the policy reason
    /// (`allow_matched`, `explicit_deny`, `no_allow`, ...).
    pub reason: String,
    /// The S3 action the policy checked (`read`, `write`, `delete`, `list`, `admin`).
    pub action: Option<&'static str>,
    /// For an allowed LIST: `unrestricted`, or `filtered` (every key is
    /// checked on its own).
    pub list_scope: Option<&'static str>,
    /// The rules that decided, each with its source (own or a group).
    pub rules: Vec<TraceRule>,
}

/// One rule of a trace and where it comes from.
#[derive(Serialize, Debug)]
pub struct TraceRule {
    #[serde(flatten)]
    pub rule: crate::iam::Permission,
    pub source: crate::iam::RuleSource,
}

/// The address of a trace: the one given, else the caller's, by the live extraction.
pub(crate) fn trace_source_ip(
    given: Option<std::net::IpAddr>,
    headers: &axum::http::HeaderMap,
    peer: Option<std::net::IpAddr>,
) -> Option<std::net::IpAddr> {
    given.or_else(|| crate::rate_limiter::extract_client_ip_with_peer(headers, peer))
}

/// The request a trace follows.
pub(crate) struct TraceInput<'a> {
    pub method: &'a axum::http::Method,
    pub uri: &'a axum::http::Uri,
    pub headers: &'a axum::http::HeaderMap,
    pub client_ip: Option<std::net::IpAddr>,
    /// The IAM user whose signature the trace takes as verified.
    pub signer: Option<&'a crate::iam::IamUser>,
    pub form_key: Option<&'a str>,
}

/// The server state a trace reads, as the live path reads it.
pub(crate) struct TraceState<'a> {
    pub chain: &'a Arc<crate::admission::AdmissionChain>,
    pub snapshot: &'a crate::bucket_policy::PublicPrefixSnapshot,
    pub iam: &'a crate::iam::IamState,
    /// No config DB key opens the config DB.
    pub locked: bool,
    /// `CoordinationStatus::credential_view` accepts the IAM database.
    pub iam_confirmed: bool,
    /// The largest object the engine stores: the bound of a form's length.
    pub max_object_size: u64,
}

/// A traced request.
pub(crate) struct Traced {
    pub info: crate::admission::middleware::OwnedRequestInfo,
    pub admission: crate::admission::middleware::Admission,
    pub iam: Option<IamTrace>,
    pub outcome: TraceOutcome,
}

/// THE trace: the live path's pure stage functions, in the live layer order.
/// Not modelled: copy sources, batch-delete keys, lockouts, the maintenance
/// and backend-health gates and the operation itself.
pub(crate) fn trace_outcome(input: &TraceInput<'_>, state: &TraceState<'_>) -> Traced {
    let info = crate::admission::middleware::request_info(
        input.method,
        input.uri,
        input.headers,
        input.client_ip,
    );
    let admission = crate::admission::middleware::admit(state.chain, &info);
    let mut iam = None;
    let outcome = live_answer(input, state, &info, &admission, &mut iam);
    Traced {
        info,
        admission,
        iam,
        outcome,
    }
}

fn live_answer(
    input: &TraceInput<'_>,
    state: &TraceState<'_>,
    info: &crate::admission::middleware::OwnedRequestInfo,
    admission: &crate::admission::middleware::Admission,
    iam: &mut Option<IamTrace>,
) -> TraceOutcome {
    use crate::admission::Decision;
    use crate::api::auth::{self, AuthRoute};
    use crate::api::S3Error;
    use TraceStage as S;
    let (method, uri, headers) = (input.method, input.uri, input.headers);
    let refused_iam = |stage, reason: &str| {
        input.signer.map(|user| IamTrace {
            user: user.name.clone(),
            allowed: false,
            stage,
            reason: reason.to_string(),
            action: None,
            list_scope: None,
            rules: Vec::new(),
        })
    };

    if crate::cors::cors_answers(method) {
        return TraceOutcome::answer(S::Cors, 200, "preflight");
    }
    if crate::api::s3_router::interception(method, uri, headers)
        == Some(crate::api::s3_router::Interception::BrowserRoot)
    {
        return TraceOutcome::answer(S::Router, 302, "browser-root");
    }
    if let Err(e) = crate::api::input_limits::check_request(headers, uri) {
        return TraceOutcome::refused(S::InputLimits, &e);
    }
    match &admission.decision {
        Decision::Deny { matched } => {
            *iam = refused_iam("admission", matched);
            let status = S3Error::AccessDenied.status_code().as_u16();
            return TraceOutcome::answer(S::Admission, status, matched.as_str());
        }
        Decision::Reject {
            matched, status, ..
        } => {
            *iam = refused_iam("admission", matched);
            let status = crate::admission::middleware::reject_status(*status).as_u16();
            return TraceOutcome::answer(S::Admission, status, matched.as_str());
        }
        Decision::AllowAnonymous { .. } | Decision::Continue { .. } => {}
    }

    let route = auth::auth_route(
        method,
        uri,
        headers,
        state.locked,
        state.iam,
        matches!(admission.decision, Decision::AllowAnonymous { .. }),
    );
    let mut principal = None;
    let mut store = None;
    let mut unverifiable = false;
    let mut identity_refused = None;
    match route {
        AuthRoute::Sigv2Refused => {
            return TraceOutcome::refused(S::Signature, &auth::sigv2_refusal());
        }
        AuthRoute::Locked => return TraceOutcome::refused(S::AuthMode, &auth::config_db_locked()),
        AuthRoute::Open => {
            if let Some(e) = auth::open_access_refusal(uri) {
                return TraceOutcome::refused(S::Signature, &e);
            }
            // s3s still checks a signature in open mode (key = secret).
            unverifiable = info.authenticated;
        }
        AuthRoute::Preflight | AuthRoute::Probe | AuthRoute::FormPost => {}
        AuthRoute::Anonymous => {
            principal = Some(Arc::new(crate::admission::anonymous_principal(
                state.snapshot,
                &info.bucket,
                admission.grant.as_ref(),
            )));
        }
        AuthRoute::Credential(signers) => {
            let params = match auth::SigV4Params::of_request(uri, headers) {
                Ok(params) => params,
                Err((e, _)) => return TraceOutcome::refused(S::Signature, &e),
            };
            if matches!(signers, auth::SignerStore::Iam(_)) && !state.iam_confirmed {
                return TraceOutcome::refused(S::AuthMode, &auth::iam_unconfirmed());
            }
            match auth::resolve_signer(signers, &params.access_key) {
                Ok(user) => {
                    unverifiable =
                        input.signer.map(|u| u.access_key_id.as_str()) != Some(&params.access_key);
                    principal = Some(user);
                    store = Some(signers);
                }
                Err(reason) => {
                    *iam = refused_iam("identity", reason);
                    identity_refused = Some(reason);
                }
            }
        }
    }

    let target = crate::api::request_target::RequestTarget::from_uri(uri);
    let mut denied = false;
    if let Some(user) = &principal {
        match &target {
            Ok(target) => {
                let decision =
                    crate::iam::decision::authorize(user, method, target, input.client_ip);
                denied = matches!(decision.verdict, crate::iam::decision::Verdict::Denied);
                if let (Some(signer), Some(auth::SignerStore::Iam(index))) = (input.signer, store) {
                    *iam = Some(iam_trace(signer, user, &decision, index));
                }
            }
            // The authorization middleware records an undecodable target as a denial.
            Err(_) => denied = true,
        }
    }

    match crate::api::s3_router::interception(method, uri, headers) {
        Some(crate::api::s3_router::Interception::FormUpload(bucket)) => {
            return form_upload(input, state, admission, &bucket);
        }
        Some(crate::api::s3_router::Interception::MultipartRefused) => {
            return TraceOutcome::refused(S::Router, &crate::api::s3_router::multipart_refusal());
        }
        Some(crate::api::s3_router::Interception::HeadProbe) => {
            return TraceOutcome::answer(S::HeadProbe, 200, "probe");
        }
        // Answered before admission, above.
        Some(crate::api::s3_router::Interception::BrowserRoot) | None => {}
    }
    let Ok(target) = target else {
        return TraceOutcome::answer(S::Router, 400, "InvalidURI");
    };
    // s3s classifies the path before it checks the signature.
    if let Some((status, code)) = crate::api::s3_op::path_refusal(&target) {
        return TraceOutcome::answer(S::Router, status, code);
    }
    // s3s fails the signature of a key id with no user, against a secret nobody has.
    if let Some(reason) = identity_refused {
        let status = S3Error::SignatureDoesNotMatch.status_code().as_u16();
        return TraceOutcome::answer(S::Identity, status, reason);
    }
    if unverifiable {
        return TraceOutcome::unknown(
            S::Signature,
            "the trace cannot verify a signature; give a user_id",
        );
    }
    let op = match crate::api::s3_op::s3_op(method, &target, headers) {
        crate::api::s3_op::S3Op::Op(op) => op,
        crate::api::s3_op::S3Op::Unknown => {
            return TraceOutcome::answer(S::Router, 501, "NotImplemented");
        }
        crate::api::s3_op::S3Op::BadOperationId => {
            return TraceOutcome::answer(S::Router, 400, "InvalidRequest");
        }
    };
    if let Err(e) = crate::api::s3s_hooks::check_grant_xml_body_size(
        op,
        headers.get(axum::http::header::CONTENT_LENGTH),
    ) {
        let status = e.status_code().map_or(400, |s| s.as_u16());
        return TraceOutcome::answer(S::Router, status, e.code().as_str());
    }
    // The trace takes the signature of the named signer as verified.
    let verified = principal
        .as_deref()
        .filter(|u| !u.is_anonymous())
        .map(|u| u.access_key_id.as_str());
    use crate::api::s3s_hooks::{hook_verdict, HookVerdict};
    match hook_verdict(op, false, principal.as_deref(), verified, denied) {
        HookVerdict::Unresolved | HookVerdict::Mismatch => {
            TraceOutcome::refused(S::Signature, &S3Error::SignatureDoesNotMatch)
        }
        HookVerdict::AnonymousOperation => TraceOutcome::refused(S::Access, &S3Error::AccessDenied),
        HookVerdict::Denied => TraceOutcome::refused(S::Policy, &S3Error::AccessDenied),
        HookVerdict::Gates => TraceOutcome::unknown(S::Operation, op),
    }
}

/// The form handler's checks before it reads the file, in its order.
fn form_upload(
    input: &TraceInput<'_>,
    state: &TraceState<'_>,
    admission: &crate::admission::middleware::Admission,
    bucket: &str,
) -> TraceOutcome {
    use crate::api::auth;
    use crate::api::handlers::form_post as form;
    use crate::api::S3Error;
    use TraceStage as S;
    if let Err(why) = crate::security::validate_bucket_name(bucket) {
        return TraceOutcome::refused(S::FormUpload, &S3Error::InvalidBucketName(why.to_string()));
    }
    // The live handler judges the length and the boundary before any field.
    if let Err(e) = form::form_body_len(input.headers, state.max_object_size) {
        return TraceOutcome::refused(S::FormUpload, &e);
    }
    if let Err(e) = form::form_boundary(input.headers) {
        return TraceOutcome::refused(S::FormUpload, &e);
    }
    let user = match auth::signer_store(state.iam) {
        None => None,
        Some(_) if !state.iam_confirmed => {
            return TraceOutcome::refused(S::AuthMode, &auth::iam_unconfirmed());
        }
        Some(signers) => {
            // Without a user_id the form has no signature fields.
            let Some(signer) = input.signer else {
                return TraceOutcome::refused(S::FormUpload, &S3Error::AccessDenied);
            };
            match auth::resolve_signer(signers, &signer.access_key_id) {
                Ok(user) => Some(user),
                Err(_) => {
                    return TraceOutcome::refused(S::FormUpload, &S3Error::SignatureDoesNotMatch);
                }
            }
        }
    };
    let Some(key) = input.form_key else {
        return TraceOutcome::unknown(S::FormUpload, "give the form_key");
    };
    if let Some(user) = &user {
        if !crate::api::handlers::form_post::form_write_allowed(user, bucket, key, input.client_ip)
        {
            return TraceOutcome::refused(S::FormUpload, &S3Error::AccessDenied);
        }
    }
    if let Some(refusal) = admission
        .rules
        .as_ref()
        .and_then(|rules| rules.refusal(crate::admission::Effect::Write, bucket, key))
    {
        return TraceOutcome::refused(S::Admission, &S3Error::from(&refusal));
    }
    // The live handler refuses a key of the reserved space before the file is read.
    if let Err(e) = crate::api::handlers::object_helpers::check_client_key(bucket, key) {
        return TraceOutcome::refused(S::FormUpload, &e);
    }
    TraceOutcome::unknown(S::Operation, "PostObject")
}

/// Explains the IAM decision of `signer` and the rules that made it.
fn iam_trace(
    signer: &crate::iam::IamUser,
    principal: &crate::iam::AuthenticatedUser,
    decision: &crate::iam::decision::AuthzDecision<'_>,
    index: &crate::iam::IamIndex,
) -> IamTrace {
    use crate::iam::decision::{deciding_rules, Verdict};
    let sources = index.rule_sources(&signer.access_key_id);
    let rules = deciding_rules(principal, decision)
        .into_iter()
        .map(|i| TraceRule {
            rule: principal.permissions()[i].clone(),
            source: sources
                .get(i)
                .cloned()
                .unwrap_or(crate::iam::RuleSource::Own),
        })
        .collect();
    let (allowed, list_scope) = match &decision.verdict {
        Verdict::PassOn => (true, None),
        Verdict::Allowed(scope) => (
            true,
            scope.as_ref().map(|s| match s {
                crate::iam::ListScope::Unrestricted => "unrestricted",
                crate::iam::ListScope::Filtered { .. } => "filtered",
            }),
        ),
        Verdict::Denied => (false, None),
    };
    IamTrace {
        user: signer.name.clone(),
        allowed,
        stage: "policy",
        reason: serde_json::to_value(decision.reason)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default(),
        action: Some(decision.target.action.as_str()),
        list_scope,
        rules,
    }
}

#[derive(Serialize)]
pub struct TraceResolved {
    pub method: String,
    pub bucket: String,
    pub key: Option<String>,
    pub list_prefix: Option<String>,
    /// An `Authorization` header or a presigned query, as admission reads it.
    pub authenticated: bool,
    /// The client address the trace used: the one given, else the caller's.
    pub source_ip: Option<std::net::IpAddr>,
}

/// A trace that the request does not allow.
fn invalid(why: impl Into<String>) -> super::super::AdminError {
    super::super::AdminError::invalid(why.into())
}

/// The URI of a trace request: `path`, then `query` with or without its `?`.
fn trace_uri(path: &str, query: Option<&str>) -> Result<axum::http::Uri, super::super::AdminError> {
    let path = if path.is_empty() { "/" } else { path };
    let query = query
        .map(|q| q.strip_prefix('?').unwrap_or(q))
        .unwrap_or("");
    let text = if query.is_empty() {
        path.to_string()
    } else {
        format!("{path}?{query}")
    };
    let uri: axum::http::Uri = text
        .parse()
        .map_err(|_| invalid("path and query do not make a request target"))?;
    crate::api::request_target::RequestTarget::from_uri(&uri)
        .map_err(|_| invalid("the path does not decode"))?;
    Ok(uri)
}

/// The headers of a trace request.
fn trace_headers(
    given: &BTreeMap<String, String>,
) -> Result<axum::http::HeaderMap, super::super::AdminError> {
    let mut headers = axum::http::HeaderMap::new();
    for (name, value) in given {
        let name = axum::http::HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| invalid(format!("header name {name:?} is not valid")))?;
        let value = axum::http::HeaderValue::from_str(value)
            .map_err(|_| invalid(format!("the value of header {name} is not valid")))?;
        headers.append(name, value);
    }
    Ok(headers)
}

/// The `Authorization` header of a request signed by `access_key`. It signs
/// every `x-amz-*` header, as an SDK does.
fn signed_by(access_key: &str, headers: &axum::http::HeaderMap) -> axum::http::HeaderValue {
    let mut signed: Vec<&str> = vec!["host"];
    signed.extend(
        headers
            .keys()
            .map(|k| k.as_str())
            .filter(|k| k.starts_with("x-amz-")),
    );
    let text = format!(
        "AWS4-HMAC-SHA256 Credential={access_key}/20260101/us-east-1/s3/aws4_request, SignedHeaders={}, Signature=0",
        signed.join(";")
    );
    axum::http::HeaderValue::from_str(&text).unwrap_or(axum::http::HeaderValue::from_static(""))
}

/// The live form handler substitutes `${filename}` before it checks the key,
/// so the trace needs the final key.
fn check_form_key(form_key: Option<&str>) -> Result<(), super::super::AdminError> {
    if form_key.is_some_and(|k| k.contains("${filename}")) {
        return Err(invalid(
            "form_key contains ${filename}: give the final object key, with the file name filled in",
        ));
    }
    Ok(())
}

/// `POST /_/api/admin/config/trace`: follow a synthetic request through
/// the live path's stage functions (`trace_outcome`).
pub async fn trace_config(
    State(state): State<Arc<AdminState>>,
    headers: axum::http::HeaderMap,
    peer: Option<axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
    AdminJson(body): AdminJson<TraceRequest>,
) -> Result<impl IntoResponse, super::super::AdminError> {
    let method = axum::http::Method::from_bytes(body.method.to_ascii_uppercase().as_bytes())
        .map_err(|_| invalid("method is not an HTTP method"))?;
    let uri = trace_uri(&body.path, body.query.as_deref())?;
    check_form_key(body.form_key.as_ref().map(|k| k.as_str()))?;
    let mut request_headers = trace_headers(&body.headers)?;
    // The live path always has a client address.
    let client_ip = trace_source_ip(body.source_ip, &headers, peer.map(|p| p.0 .0.ip()));
    let iam_state = state.iam_state.load();
    let iam_confirmed = state.credential_view(&iam_state).is_ok();

    let signer = match body.user_id {
        None => None,
        Some(id) => {
            // The user's key comes from the IAM database, which the live path does not read yet.
            if !iam_confirmed {
                return Err(super::super::AdminError::unavailable(
                    "the IAM database is not confirmed yet: the proxy refuses every IAM user until it is",
                ));
            }
            let crate::iam::IamState::Iam(index) = iam_state.as_ref() else {
                return Err(invalid("user_id needs IAM users: the proxy has none"));
            };
            let user = index.get_by_id(id).ok_or_else(|| {
                super::super::AdminError::gone(crate::admin_entity::AdminEntity::User)
            })?;
            Some(user.clone())
        }
    };
    if let Some(user) = &signer {
        let form =
            crate::api::handlers::form_post::form_post_bucket(&method, &uri, &request_headers)
                .is_some();
        if !form {
            if crate::admission::middleware::carries_credentials(
                &request_headers,
                uri.query().unwrap_or(""),
            ) {
                return Err(invalid(
                    "user_id signs the request: give no Authorization header or presigned query",
                ));
            }
            let value = signed_by(&user.access_key_id, &request_headers);
            request_headers.insert(axum::http::header::AUTHORIZATION, value);
        }
    }

    let chain = state.admission_chain.load_full();
    let snapshot = state.public_prefix_snapshot.load_full();
    let traced = trace_outcome(
        &TraceInput {
            method: &method,
            uri: &uri,
            headers: &request_headers,
            client_ip,
            signer: signer.as_ref(),
            form_key: body.form_key.as_ref().map(|k| k.as_str()),
        },
        &TraceState {
            chain: &chain,
            snapshot: &snapshot,
            iam: &iam_state,
            locked: state.s3_state.config_db_key_mismatch,
            iam_confirmed,
            max_object_size: state.s3_state.engine.load().max_object_size(),
        },
    );
    let Traced {
        info,
        admission,
        iam,
        outcome,
    } = traced;
    let per_resource_rules = chain.has_resource_rules();
    let listing_filtered = info.key.is_empty()
        && !info.bucket.is_empty()
        && matches!(info.method.as_str(), "GET" | "HEAD")
        && admission
            .rules
            .as_ref()
            .is_some_and(|r| r.listing(&info.bucket).is_some());
    let authenticated = info.authenticated;
    let source_ip = info.source_ip;
    let OwnedRequestInfoView {
        method,
        bucket,
        key,
        list_prefix,
    } = OwnedRequestInfoView::from(info);

    Ok((
        StatusCode::OK,
        Json(TraceResponse {
            resolved: TraceResolved {
                method,
                bucket,
                key,
                list_prefix,
                authenticated,
                source_ip,
            },
            admission: admission.decision,
            anonymous_grant: admission.grant,
            per_resource_rules,
            listing_filtered,
            iam,
            outcome,
        }),
    ))
}

/// Local view over `OwnedRequestInfo` that collapses the empty-string
/// sentinels (`key: ""`, `list_prefix: ""`) back to `Option::None` so
/// they serialize as `null` in the response body.
struct OwnedRequestInfoView {
    method: String,
    bucket: String,
    key: Option<String>,
    list_prefix: Option<String>,
}

impl From<crate::admission::middleware::OwnedRequestInfo> for OwnedRequestInfoView {
    fn from(o: crate::admission::middleware::OwnedRequestInfo) -> Self {
        Self {
            method: o.method,
            bucket: o.bucket,
            key: if o.key.is_empty() { None } else { Some(o.key) },
            list_prefix: if o.list_prefix.is_empty() {
                None
            } else {
                Some(o.list_prefix)
            },
        }
    }
}

/// Query-param shape for the GET trace variant.
///
/// The GET form exists so operators can bookmark + paste trace URLs.
/// Method / path defaults produce a harmless no-op (a GET / as
/// anonymous with no source IP) when the query is missing — useful
/// for "open the trace page to see the current chain" UX without
/// forcing the operator to fill every field.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct TraceQuery {
    #[serde(default = "default_method")]
    method: String,
    #[serde(default = "default_path")]
    path: String,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    source_ip: Option<std::net::IpAddr>,
    #[serde(default)]
    user_id: Option<i64>,
    #[serde(default)]
    form_key: Option<AdminObjectPath>,
}

fn default_method() -> String {
    "GET".to_string()
}

fn default_path() -> String {
    "/".to_string()
}

/// `GET /api/admin/config/trace` — query-param variant for bookmarkable
/// trace URLs. Reuses the POST handler's evaluator path exactly —
/// there is no "GET semantics vs POST semantics" split.
///
/// Accepts the POST fields but `headers`, URL-encoded:
/// `?method=&path=&query=&source_ip=&user_id=&form_key=`. Every field has
/// a sensible default so partial URLs still produce a response (the
/// UI's Trace page can deep-link to just `?source_ip=203.0.113.5` to
/// test one IP against the default GET `/`).
pub async fn trace_config_get(
    State(state): State<Arc<AdminState>>,
    headers: axum::http::HeaderMap,
    peer: Option<axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
    AdminQuery(query): AdminQuery<TraceQuery>,
) -> impl IntoResponse {
    let body = TraceRequest {
        method: query.method,
        path: query.path,
        query: query.query,
        headers: BTreeMap::new(),
        source_ip: query.source_ip,
        user_id: query.user_id,
        form_key: query.form_key,
    };
    trace_config(State(state), headers, peer, AdminJson(body))
        .await
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The live form handler substitutes `${filename}` before it judges the key.
    #[test]
    fn a_form_key_with_the_filename_token_is_refused() {
        assert!(check_form_key(None).is_ok());
        assert!(check_form_key(Some("uploads/a.txt")).is_ok());
        assert!(check_form_key(Some("uploads/${filename}")).is_err());
        assert!(check_form_key(Some("${filename}")).is_err());
    }

    /// A trace that reaches an admission refusal logs nothing: no request happened.
    #[test]
    fn a_traced_refusal_writes_no_log_line() {
        use crate::admission::spec::{ActionSpec, AdmissionBlockSpec, MatchSpec, SimpleAction};
        let block = AdmissionBlockSpec {
            name: "no-secret".into(),
            match_: MatchSpec {
                bucket: Some("releases".into()),
                path_glob: Some("secret/**".into()),
                ..Default::default()
            },
            action: ActionSpec::Simple(SimpleAction::Deny),
        };
        let buckets = std::collections::BTreeMap::new();
        let chain = crate::admission::build_shared_chain_from_parts(&buckets, &[block]).load_full();
        let snapshot = crate::bucket_policy::PublicPrefixSnapshot::from_config(&buckets);
        let iam = crate::iam::IamState::Disabled;
        let state = TraceState {
            chain: &chain,
            snapshot: &snapshot,
            iam: &iam,
            locked: false,
            iam_confirmed: true,
            max_object_size: 1 << 20,
        };
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            axum::http::header::CONTENT_TYPE,
            "multipart/form-data; boundary=x".parse().unwrap(),
        );
        headers.insert(axum::http::header::CONTENT_LENGTH, "100".parse().unwrap());
        let uri: axum::http::Uri = "/releases".parse().unwrap();
        let log = crate::test_log_capture::capture("warn");
        let traced = trace_outcome(
            &TraceInput {
                method: &axum::http::Method::POST,
                uri: &uri,
                headers: &headers,
                client_ip: None,
                signer: None,
                form_key: Some("secret/a.txt"),
            },
            &state,
        );
        assert_eq!(
            traced.outcome.stage,
            TraceStage::Admission,
            "{:?}",
            traced.outcome
        );
        assert_eq!(traced.outcome.status, Some(403));
        assert!(!log.text().contains("[admission]"), "{}", log.text());
        // The capture sees the live path's line (the check above is not blind).
        crate::admission::Refusal::Deny {
            matched: "no-secret".into(),
        }
        .log();
        assert_eq!(
            log.text().matches("[admission]").count(),
            1,
            "{}",
            log.text()
        );
    }

    /// T1 (#220): a trace signed by a user carries its credential, so an
    /// allow-anonymous block never takes it, also on a public prefix.
    #[test]
    fn a_user_trace_is_never_admitted_anonymously() {
        let user = crate::iam::IamUser {
            id: 1,
            name: "u1".into(),
            access_key_id: "AKT1".into(),
            secret_access_key: "s".into(),
            enabled: true,
            created_at: String::new(),
            permissions: vec![],
            group_ids: vec![],
            auth_source: "local".into(),
            iam_policies: vec![],
        };
        let mut buckets = std::collections::BTreeMap::new();
        buckets.insert(
            "pub".to_string(),
            crate::bucket_policy::BucketPolicyConfig {
                public_prefixes: vec![String::new()],
                ..Default::default()
            },
        );
        let chain = crate::admission::build_shared_chain_from_parts(&buckets, &[]).load_full();
        let snapshot = crate::bucket_policy::PublicPrefixSnapshot::from_config(&buckets);
        let iam = crate::iam::IamState::Iam(crate::iam::IamIndex::from_users(vec![user.clone()]));
        let state = TraceState {
            chain: &chain,
            snapshot: &snapshot,
            iam: &iam,
            locked: false,
            iam_confirmed: true,
            max_object_size: 1 << 20,
        };
        let uri: axum::http::Uri = "/pub/a.txt".parse().unwrap();
        let trace = |headers: &axum::http::HeaderMap, signer| {
            trace_outcome(
                &TraceInput {
                    method: &axum::http::Method::GET,
                    uri: &uri,
                    headers,
                    client_ip: None,
                    signer,
                    form_key: None,
                },
                &state,
            )
        };
        let unsigned = trace(&axum::http::HeaderMap::new(), None);
        assert!(matches!(
            unsigned.admission.decision,
            crate::admission::Decision::AllowAnonymous { .. }
        ));
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            axum::http::header::AUTHORIZATION,
            signed_by(&user.access_key_id, &headers),
        );
        let signed = trace(&headers, Some(&user));
        assert!(signed.info.authenticated);
        assert!(matches!(
            signed.admission.decision,
            crate::admission::Decision::Continue { .. }
        ));
        // No rule of the user allows the read: the policy refuses it.
        assert_eq!(signed.outcome.stage, TraceStage::Policy);
        assert!(signed.iam.is_some_and(|t| !t.allowed));
    }
}
