// SPDX-License-Identifier: BUSL-1.1

//! Admission-trace admin handler (Phase 2).
//!
//! `POST /_/api/admin/config/trace` — dry-run a synthetic request through
//! the admission chain and return the decision the live request path
//! would produce. This is the first slice of the "explain what would
//! happen to this request" tool described in the plan. Later phases
//! layer identity / IAM / parameters / routing decisions on top of the
//! same handler shape.

use crate::api::admin::extract::{AdminJson, AdminQuery};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use super::super::AdminState;

/// Synthetic request for the trace endpoint. Mirrors the fields the live
/// admission middleware extracts from `axum::http::Request`, but operator-
/// friendly: path goes in as a single string and we parse `bucket`/`key`
/// the same way the middleware does.
#[derive(Deserialize)]
pub struct TraceRequest {
    /// HTTP method (case-insensitive; we uppercase it before matching).
    pub method: String,
    /// Full request path, e.g. `/my-bucket/releases/v1.zip` or `/my-bucket/`.
    pub path: String,
    /// Optional raw query string (e.g. `prefix=releases/`). Accepted both
    /// with and without a leading `?`.
    #[serde(default)]
    pub query: Option<String>,
    /// Whether the synthetic request carries SigV4 credentials. Matches the
    /// middleware's Authorization-header-or-presigned-query detection.
    #[serde(default)]
    pub authenticated: bool,
    /// Synthetic source IP. When `None`, operator-authored source_ip
    /// predicates evaluate false (fail-closed policy). Accepts any
    /// string parseable as an `IpAddr` (`"203.0.113.5"`, `"2001:db8::1"`).
    #[serde(default)]
    pub source_ip: Option<std::net::IpAddr>,
    /// Trace the request as signed by this IAM user: `authenticated` is
    /// then true, and the response carries the `iam` decision.
    #[serde(default)]
    pub user_id: Option<i64>,
}

#[derive(Serialize)]
pub struct TraceResponse {
    /// Resolved request inputs the evaluator saw. Echoed back so operators
    /// can verify parsing (e.g. case-folding on the bucket, percent-decoding
    /// on the key).
    pub resolved: TraceResolved,
    /// Admission-layer decision. Phase 2.5+ will add sibling fields for
    /// identity, iam, parameters, and routing.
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
}

/// The IAM part of a trace.
#[derive(Serialize, Debug)]
pub struct IamTrace {
    pub user: String,
    pub allowed: bool,
    /// Where the request was decided: `admission` (a block refused it),
    /// `identity` (the user is disabled) or `policy` (the user's rules).
    pub stage: &'static str,
    /// The admission block name, `user_disabled`, `invalid_path`, or the
    /// policy reason (`allow_matched`, `explicit_deny`, `no_allow`, ...).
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

/// The address of a user trace: the one given, else the caller's, by the live extraction.
pub(crate) fn trace_source_ip(
    given: Option<std::net::IpAddr>,
    headers: &axum::http::HeaderMap,
    peer: Option<std::net::IpAddr>,
) -> Option<std::net::IpAddr> {
    given.or_else(|| crate::rate_limiter::extract_client_ip_with_peer(headers, peer))
}

/// Pure: the IAM decision of a request signed by `user_id`, after the
/// admission `decision`. The same calls as the live path: the admission
/// short-circuit, [`crate::iam::IamIndex::resolve`] (SigV4), then
/// [`crate::iam::decision::authorize`] (the authorization middleware).
/// `None` for a user id that is not in the index.
pub(crate) fn trace_iam(
    admission: &crate::admission::Decision,
    index: &crate::iam::IamIndex,
    user_id: i64,
    method: &axum::http::Method,
    path: &str,
    query: Option<&str>,
    source_ip: Option<std::net::IpAddr>,
) -> Option<IamTrace> {
    use crate::iam::decision::{authorize, deciding_rules, Verdict};
    let user = index.get_by_id(user_id)?;
    let refused = |stage, reason: String| IamTrace {
        user: user.name.clone(),
        allowed: false,
        stage,
        reason,
        action: None,
        list_scope: None,
        rules: Vec::new(),
    };
    match admission {
        crate::admission::Decision::Deny { matched }
        | crate::admission::Decision::Reject { matched, .. } => {
            return Some(refused("admission", matched.to_string()));
        }
        _ => {}
    }
    let principal = match index.resolve(&user.access_key_id) {
        crate::iam::PrincipalLookup::Enabled(p) => p,
        _ => return Some(refused("identity", "user_disabled".into())),
    };
    let query = query.map(|q| q.strip_prefix('?').unwrap_or(q));
    let Ok(target) = crate::api::request_target::RequestTarget::parse(path, query) else {
        return Some(refused("policy", "invalid_path".into()));
    };
    let decision = authorize(principal, method, &target, source_ip);
    let sources = index.rule_sources(&user.access_key_id);
    let rules = deciding_rules(principal, &decision)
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
    Some(IamTrace {
        user: user.name.clone(),
        allowed,
        stage: "policy",
        reason: serde_json::to_value(decision.reason)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default(),
        action: Some(decision.target.action.as_str()),
        list_scope,
        rules,
    })
}

#[derive(Serialize)]
pub struct TraceResolved {
    pub method: String,
    pub bucket: String,
    pub key: Option<String>,
    pub list_prefix: Option<String>,
    pub authenticated: bool,
    /// The client address the trace used (given, or the caller's for a `user_id`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_ip: Option<std::net::IpAddr>,
}

/// `POST /_/api/admin/config/trace` — evaluate a synthetic request against
/// the current admission chain.
///
/// The trace handler is deliberately thin: it builds a [`RequestInfo`](crate::admission::evaluator::RequestInfo) from
/// the body using the same normalization rules as the live middleware, then
/// calls [`crate::admission::evaluate`]. The point is that **the same
/// evaluator backs live traffic and trace requests** — operators can trust
/// that a green trace means the real path would produce the same decision.
pub async fn trace_config(
    State(state): State<Arc<AdminState>>,
    headers: axum::http::HeaderMap,
    peer: Option<axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
    AdminJson(mut body): AdminJson<TraceRequest>,
) -> Result<impl IntoResponse, super::super::AdminError> {
    let chain = state.admission_chain.load_full();
    // A request signed by a user: the live path sees a signed request, and
    // always a client address: the caller's, by the live extraction, unless given.
    if body.user_id.is_some() {
        body.authenticated = true;
        body.source_ip = trace_source_ip(body.source_ip, &headers, peer.map(|p| p.0 .0.ip()));
    }

    // Route through the same parser the live middleware uses so trace
    // output tracks real traffic exactly. `from_raw` handles path
    // trimming, bucket lowercasing, key percent-decoding, query
    // `?prefix=` extraction, method uppercasing, and IP normalisation.
    let owned = crate::admission::middleware::OwnedRequestInfo::from_raw(
        &body.method,
        &body.path,
        body.query.as_deref().unwrap_or(""),
        body.authenticated,
        body.source_ip,
    );
    // `RequestInfo` borrows from `owned`; confining it to a block
    // ends the borrow before we move out of `owned` below.
    let (decision, anonymous_grant) = {
        let req_info = owned.as_ref();
        let decision = crate::admission::evaluate(&chain, &req_info);
        let grant = crate::admission::anonymous_grant(&decision, &req_info);
        (decision, grant)
    };
    // The same construction as the live middleware.
    let rules = crate::admission::ResourceRules::new(
        chain.clone(),
        &owned.method,
        owned.source_ip,
        owned.authenticated,
    )
    .map(|rules| match &decision {
        crate::admission::Decision::AllowAnonymous { matched } => {
            rules.admitted_anonymously_by(matched)
        }
        _ => rules,
    });
    let per_resource_rules = rules.is_some();
    let listing_filtered = owned.key.is_empty()
        && !owned.bucket.is_empty()
        && matches!(owned.method.as_str(), "GET" | "HEAD")
        && rules
            .as_ref()
            .is_some_and(|r| r.affects_bucket(&owned.bucket));

    let iam = match body.user_id {
        None => None,
        Some(id) => {
            let method =
                axum::http::Method::from_bytes(body.method.to_ascii_uppercase().as_bytes())
                    .map_err(|_| {
                        super::super::AdminError::invalid("method is not an HTTP method")
                    })?;
            let iam_state = state.iam_state.load();
            // The live path refuses IAM users while the database is unconfirmed; so does the trace.
            let iam_view = state.credential_view(&iam_state).map_err(|_| {
                super::super::AdminError::unavailable(
                    "the IAM database is not confirmed yet: the proxy refuses every IAM user until it is",
                )
            })?;
            let crate::iam::IamState::Iam(index) = iam_view else {
                return Err(super::super::AdminError::invalid(
                    "user_id needs IAM users: the proxy has none",
                ));
            };
            let trace = trace_iam(
                &decision,
                index,
                id,
                &method,
                &body.path,
                body.query.as_deref(),
                body.source_ip,
            )
            .ok_or_else(|| super::super::AdminError::not_found(format!("User {id} not found")))?;
            Some(trace)
        }
    };

    // `TraceResolved` echoes the parsed inputs back so operators can
    // verify the parser agreed with their mental model.
    let OwnedRequestInfoView {
        method,
        bucket,
        key,
        list_prefix,
        ..
    } = OwnedRequestInfoView::from(owned);

    Ok((
        StatusCode::OK,
        Json(TraceResponse {
            resolved: TraceResolved {
                method,
                bucket,
                key,
                list_prefix,
                authenticated: body.authenticated,
                source_ip: body.source_ip,
            },
            admission: decision,
            anonymous_grant,
            per_resource_rules,
            listing_filtered,
            iam,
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
pub struct TraceQuery {
    #[serde(default = "default_method")]
    method: String,
    #[serde(default = "default_path")]
    path: String,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    authenticated: bool,
    #[serde(default)]
    source_ip: Option<std::net::IpAddr>,
    #[serde(default)]
    user_id: Option<i64>,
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
/// Accepts the same five fields as POST, URL-encoded:
/// `?method=&path=&query=&authenticated=&source_ip=`. Every field has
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
        authenticated: query.authenticated,
        source_ip: query.source_ip,
        user_id: query.user_id,
    };
    trace_config(State(state), headers, peer, AdminJson(body))
        .await
        .into_response()
}
