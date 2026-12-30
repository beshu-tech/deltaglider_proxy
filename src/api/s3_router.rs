// SPDX-License-Identifier: BUSL-1.1

//! The S3 router: the s3s service and every axum layer around it.
//!
//! In the library (not `startup.rs`) so the middleware-vs-s3s contract test
//! (`api::s3s_contract_tests`) drives the exact production stack; only the
//! `S3` impl and the access hook are swappable, for recording.

use std::sync::Arc;

use axum::{middleware, Router};
use s3s::access::S3Access;
use tower_http::trace::TraceLayer;

use crate::api::auth::sigv4_auth_middleware;
use crate::api::handlers::{head_root, AppState};
use crate::api::ConfigDbMismatchGuard;
use crate::config::Config;
use crate::iam::{authorization_middleware, SharedIamState};
use crate::metrics::Metrics;
use crate::rate_limiter::S3Limiter;

/// Whether the request is an `?acl` subresource request, with the query
/// decoded as s3s decodes it (`%61cl` is `acl`).
fn is_acl_request(uri: &axum::http::Uri) -> bool {
    crate::api::request_target::RequestTarget::from_uri(uri).is_ok_and(|t| t.has_query("acl"))
}

/// Whether the request is a `CompleteMultipartUpload` (`POST` with an
/// `uploadId`), decoded as s3s decodes the query.
fn is_complete_request(method: &axum::http::Method, uri: &axum::http::Uri) -> bool {
    method == axum::http::Method::POST
        && crate::api::request_target::RequestTarget::from_uri(uri)
            .is_ok_and(|t| t.has_query("uploadId"))
}

/// Pure: a body frame without a second XML declaration. s3s sends the
/// declaration of a slow `CompleteMultipartUpload` first (then spaces),
/// and writes an error that follows with a declaration of its own
/// (s3s 0.14.0 `ops/multipart.rs`: `serialize_error(err, false)`, where the
/// success body is written without one). Two declarations are no XML
/// document: the AWS SDKs read the `200` as a broken response, and the AWS
/// CLI retries it as a `500`. `seen`: a declaration went out already.
fn without_repeated_declaration(seen: &mut bool, data: bytes::Bytes) -> bytes::Bytes {
    if !data.starts_with(b"<?xml") {
        return data;
    }
    if !*seen {
        *seen = true;
        return data;
    }
    match data.windows(2).position(|w| w == b"?>") {
        Some(end) => data.slice(end + 2..),
        None => data,
    }
}

/// A body whose data frames carry at most one XML declaration
/// ([`without_repeated_declaration`]).
struct OneDeclaration {
    inner: axum::body::Body,
    seen: bool,
}

impl http_body::Body for OneDeclaration {
    type Data = bytes::Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        use std::task::Poll;
        match std::pin::Pin::new(&mut self.inner).poll_frame(cx) {
            Poll::Ready(Some(Ok(frame))) => {
                let seen = &mut self.seen;
                Poll::Ready(Some(Ok(
                    frame.map_data(|data| without_repeated_declaration(seen, data))
                )))
            }
            other => other,
        }
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.inner.size_hint()
    }
}

/// The answer of a slow `CompleteMultipartUpload` (`200`, chunked: s3s
/// sends the headers first and the result later) with at most one XML
/// declaration. Any other response is returned as it is.
fn with_one_declaration(
    is_complete: bool,
    response: axum::response::Response,
) -> axum::response::Response {
    let keepalive = response.status() == axum::http::StatusCode::OK
        && response
            .headers()
            .contains_key(axum::http::header::TRANSFER_ENCODING);
    if !(is_complete && keepalive) {
        return response;
    }
    let (parts, inner) = response.into_parts();
    axum::http::Response::from_parts(
        parts,
        axum::body::Body::new(OneDeclaration { inner, seen: false }),
    )
}

/// Whether a response is a HEAD answer for a byte range. s3s applies
/// `S3Response.status` only to custom routes, so HeadObject with `Range`
/// left the adapter as 200 with a `Content-Range`; S3 answers 206
/// (s3surface-6). GetObject gets its 206 from s3s itself.
fn head_range_is_partial(
    method: &axum::http::Method,
    status: axum::http::StatusCode,
    headers: &axum::http::HeaderMap,
) -> bool {
    method == axum::http::Method::HEAD
        && status == axum::http::StatusCode::OK
        && headers.contains_key(axum::http::header::CONTENT_RANGE)
}

/// Whether a response with this status must have no content (RFC 9110
/// §6.4.1: 1xx, 204 and 304).
pub(crate) fn status_forbids_body(status: axum::http::StatusCode) -> bool {
    status.is_informational()
        || status == axum::http::StatusCode::NO_CONTENT
        || status == axum::http::StatusCode::NOT_MODIFIED
}

/// Removes the content of a response whose status forbids it. s3s
/// serializes an XML error body for `NotModified`, so a 304 had
/// `Content-Length: 77` and, over HTTP/2, a DATA frame that nghttp2 and
/// curl reject as PROTOCOL_ERROR. The other headers (the 304's `ETag` and
/// `Last-Modified`) stay.
fn strip_forbidden_body(response: axum::response::Response) -> axum::response::Response {
    if !status_forbids_body(response.status()) {
        return response;
    }
    let (mut parts, _body) = response.into_parts();
    parts.headers.remove(axum::http::header::CONTENT_LENGTH);
    parts.headers.remove(axum::http::header::TRANSFER_ENCODING);
    axum::http::Response::from_parts(parts, axum::body::Body::new(NoContent))
}

/// A body that is at its end and claims no size. `Body::empty()` claims an
/// exact size of 0, so axum's top-level router adds `Content-Length: 0`,
/// and hyper sends it on a HEAD. A 304 must not have a `Content-Length`
/// that differs from the one a 200 has (RFC 9110 §8.6).
struct NoContent;

impl http_body::Body for NoContent {
    type Data = bytes::Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        std::task::Poll::Ready(None)
    }

    fn is_end_stream(&self) -> bool {
        true
    }

    fn size_hint(&self) -> http_body::SizeHint {
        http_body::SizeHint::default()
    }
}

/// The per-backend share of the request slots (`DGP_BACKEND_SHARE_PERCENT`
/// of `DGP_MAX_CONCURRENT_REQUESTS`). One global cap served every bucket,
/// so the requests to a slow backend (slow, so it passes its health probe)
/// held every slot, and the requests to all other backends queued behind
/// them. With more than one backend, a request to a bucket takes a slot of
/// its backend's share, or gets 503 SlowDown at once when the share is
/// full; it then runs in its backend's spool scope (`spool::scoped`).
#[derive(Clone)]
struct BackendShare {
    /// Slots per backend.
    cap: usize,
    slots: Arc<parking_lot::Mutex<std::collections::HashMap<String, Arc<tokio::sync::Semaphore>>>>,
    config: crate::config::SharedConfig,
    state: Arc<AppState>,
}

impl BackendShare {
    fn new(config: &Config, shared: &crate::config::SharedConfig, state: &Arc<AppState>) -> Self {
        let total = config.tuning.max_concurrent_requests;
        let percent = usize::from(config.tuning.backend_share_percent);
        Self {
            cap: (total.saturating_mul(percent) / 100).max(1),
            slots: Default::default(),
            config: shared.clone(),
            state: state.clone(),
        }
    }

    /// The backend of the bucket that `path` names, when more than one
    /// backend is configured. Never waits for the config lock (an apply
    /// holds it while it probes): while it is held, no share applies.
    fn backend_of(&self, path: &str) -> Option<String> {
        let bucket = crate::maintenance::gate::bucket_from_path(path)?;
        let cfg = self.config.try_read().ok()?;
        if cfg.backends.len() < 2 {
            return None;
        }
        use crate::storage::StorageBackend;
        self.state
            .engine
            .load()
            .storage()
            .resolved_backend_name(&bucket)
            // Exempt from `BucketPlace`: availability only, fails open (see config::bucket_place).
            .or_else(|| {
                cfg.effective_backend_for_bucket(&bucket)
                    .map(|(name, _)| name)
            })
    }

    fn semaphore(&self, backend: &str) -> Arc<tokio::sync::Semaphore> {
        self.slots
            .lock()
            .entry(backend.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Semaphore::new(self.cap)))
            .clone()
    }
}

/// A response whose body does request work (a long CompleteMultipartUpload
/// polls its store from the body). Its request keeps its slots until the
/// body ends, not until the headers go out.
#[derive(Clone, Copy)]
pub(crate) struct LateBody;

/// A response body that holds the request's slots until it ends or drops.
struct SlotsHeldBody {
    inner: axum::body::Body,
    permits: Option<crate::maintenance::gate::HeldSlots>,
}

impl http_body::Body for SlotsHeldBody {
    type Data = bytes::Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        let polled = std::pin::Pin::new(&mut self.inner).poll_frame(cx);
        if matches!(polled, std::task::Poll::Ready(None | Some(Err(_)))) {
            self.permits = None;
        }
        polled
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.inner.size_hint()
    }
}

/// The request slots: the global cap (`DGP_MAX_CONCURRENT_REQUESTS`) and,
/// with more than one backend, the share of the bucket's backend. The wait
/// for a global slot counts against the request deadline (the timeout layer
/// is outside). A full backend share answers 503 SlowDown at once. The
/// slots go back when the response headers go out, or, for a response
/// marked [`LateBody`], when its body ends: a dropped connection drops the
/// body and its work with it.
#[derive(Clone)]
struct RequestSlots {
    global: Arc<tokio::sync::Semaphore>,
    share: BackendShare,
}

async fn request_slots(
    axum::extract::State(slots): axum::extract::State<RequestSlots>,
    mut request: axum::http::Request<axum::body::Body>,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    // The semaphore is never closed: a failed acquire holds no slot.
    let global = slots.global.clone().acquire_owned().await.ok();
    let share = &slots.share;
    let mut permits: Vec<_> = global.into_iter().collect();
    let mut backend_name = None;
    if let Some(backend) = share.backend_of(request.uri().path()) {
        let Ok(permit) = share.semaphore(&backend).try_acquire_owned() else {
            tracing::warn!(
                "backend '{backend}' holds its share of the request slots ({}); a request to it got 503 SlowDown",
                share.cap
            );
            // The message does not name the backend: the caller is not verified yet.
            let mut response = crate::api::S3Error::SlowDown(
                "Too many concurrent requests to the storage of this bucket; retry shortly".into(),
            )
            .into_response();
            crate::api::errors::ensure_retry_after(response.status(), response.headers_mut());
            return response;
        };
        permits.push(permit);
        backend_name = Some(backend);
    }
    // A commit task that outlives the request takes a share (`SlotsOffer`).
    let permits = crate::maintenance::gate::HeldSlots::new(permits);
    request.extensions_mut().insert(permits.offer());
    let mut response = match backend_name {
        Some(backend) => crate::deltaglider::spool::scoped(&backend, next.run(request)).await,
        None => next.run(request).await,
    };
    // A refusal that waits (a failed signature) waits without a slot.
    if let Some(hold) = response
        .extensions_mut()
        .remove::<crate::api::auth::RefusalDelay>()
    {
        drop(permits);
        hold.wait().await;
        return response;
    }
    if response.extensions().get::<LateBody>().is_none() {
        return response;
    }
    response.map(|body| {
        axum::body::Body::new(SlotsHeldBody {
            inner: body,
            permits: Some(permits),
        })
    })
}

/// The span of one request. The default `TraceLayer` span records the full
/// URI: a presigned URL's signature and credential would reach every log
/// line of the request. The URI goes in through [`redact_uri_for_log`].
fn request_span(request: &axum::http::Request<axum::body::Body>) -> tracing::Span {
    tracing::debug_span!(
        "request",
        method = %request.method(),
        uri = %crate::security::redact_uri_for_log(&request.uri().to_string()),
        version = ?request.version(),
    )
}

/// Build the S3-compatible router with all routes and middleware layers.
///
/// Backed by the `s3s` crate, which translates wire-level S3 protocol
/// onto our [`crate::s3_adapter_s3s::DeltaGliderS3Service`], the only S3
/// implementation.
///
/// What's still axum, around the s3s service:
///   1. Pre-auth ADMISSION middleware (operator gating).
///   2. SigV4 + IAM AUTHORIZATION middleware (per-user permission
///      checks before any storage hit).
///   3. The HEAD-`/` and POST-multipart/form-data INTERCEPTORS — both
///      shapes that `s3s` legitimately rejects (HEAD-`/` is not S3
///      spec; form-POST is a browser-only PostObject path) but real
///      clients need (Cyberduck connection probes, the SPA's upload
///      page).
///   4. Standard cross-cutting layers: TraceLayer, body limit,
///      per-request timeout, concurrency cap, CORS.
///
/// The production S3 router: [`build_s3_router_with`] over the
/// [`DeltaGliderS3Service`](crate::s3_adapter_s3s::DeltaGliderS3Service)
/// and the [`VerifiedIdentityS3sAccess`](crate::api::s3s_hooks::VerifiedIdentityS3sAccess)
/// hook.
pub fn build_s3_router(deps: RouterDeps<'_>) -> Router {
    let service = crate::s3_adapter_s3s::DeltaGliderS3Service::new(
        deps.state.clone(),
        deps.shared_config.clone(),
    );
    build_s3_router_with(
        deps,
        service,
        crate::api::s3s_hooks::VerifiedIdentityS3sAccess,
    )
}

/// What the S3 router is built from: the shared state that every layer and
/// the s3s service read.
pub struct RouterDeps<'a> {
    pub state: &'a Arc<AppState>,
    pub iam_state: &'a SharedIamState,
    pub metrics: &'a Arc<Metrics>,
    pub rate_limiter: &'a S3Limiter,
    pub replay_cache: &'a crate::api::auth::ReplayCache,
    /// The config at build time (layer limits, CORS, timeouts).
    pub config: &'a Config,
    pub public_prefix_snapshot: &'a crate::bucket_policy::SharedPublicPrefixSnapshot,
    pub admission_chain: &'a crate::admission::SharedAdmissionChain,
    /// The live, hot-reloaded config.
    pub shared_config: &'a crate::config::SharedConfig,
}

/// A request shape the router answers before s3s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Interception {
    /// A browser form upload into this bucket: the form handler serves it.
    FormUpload(String),
    /// Any other `multipart/form-data` POST: 400 InvalidRequest.
    MultipartRefused,
    /// `HEAD /`: the connection probe, 200.
    HeadProbe,
    /// A browser opening the bare host: 302 to the admin UI.
    BrowserRoot,
}

/// Where a browser that opens the bare host goes: the embedded UI (a fixed path).
pub(crate) const BROWSER_ROOT_LOCATION: &str = "/_/";

/// `302 Found` to [`BROWSER_ROOT_LOCATION`], with no body.
pub(crate) fn browser_root_redirect() -> axum::response::Response {
    axum::http::Response::builder()
        .status(axum::http::StatusCode::FOUND)
        .header(axum::http::header::LOCATION, BROWSER_ROOT_LOCATION)
        .body(axum::body::Body::empty())
        .expect("static response")
}

/// Pure: a browser opening the bare host, not an S3 request. All must hold:
/// `GET`, path exactly `/` with no query string at all, no `Authorization`
/// and no `x-amz-*` header, and a navigation (`Sec-Fetch-Mode: navigate` or
/// an `Accept` that lists `text/html`). The proxy has no virtual-hosted-style
/// addressing (no `S3Host` in s3s), so `GET /` is always ListBuckets; guard
/// `s3s_has_no_virtual_host_parser` keeps it so.
pub(crate) fn is_browser_root_navigation(
    method: &axum::http::Method,
    uri: &axum::http::Uri,
    headers: &axum::http::HeaderMap,
) -> bool {
    use axum::http::header::{ACCEPT, AUTHORIZATION};
    let navigation = headers
        .get_all("sec-fetch-mode")
        .iter()
        .any(|v| v.as_bytes().eq_ignore_ascii_case(b"navigate"))
        || headers.get_all(ACCEPT).iter().any(accepts_html);
    method == axum::http::Method::GET
        && uri.path() == "/"
        && uri.query().is_none()
        && !headers.contains_key(AUTHORIZATION)
        && !headers.keys().any(|k| k.as_str().starts_with("x-amz-"))
        && navigation
}

/// Pure: an `Accept` value lists `text/html` with a non-zero quality.
fn accepts_html(value: &axum::http::HeaderValue) -> bool {
    let Ok(text) = value.to_str() else {
        return false;
    };
    text.split(',').any(|range| {
        let mut parts = range.split(';').map(str::trim);
        let html = parts
            .next()
            .is_some_and(|t| t.eq_ignore_ascii_case("text/html"));
        let refused = parts.any(|p| {
            p.split_once('=').is_some_and(|(k, v)| {
                k.trim().eq_ignore_ascii_case("q")
                    && v.trim().parse::<f32>().is_ok_and(|q| q <= 0.0)
            })
        });
        html && !refused
    })
}

/// Pure: the interception of a request, in the router's layer order.
pub(crate) fn interception(
    method: &axum::http::Method,
    uri: &axum::http::Uri,
    headers: &axum::http::HeaderMap,
) -> Option<Interception> {
    use crate::api::handlers::form_post::{form_post_bucket, is_multipart_post};
    if let Some(bucket) = form_post_bucket(method, uri, headers) {
        return Some(Interception::FormUpload(bucket));
    }
    if is_multipart_post(method, headers) {
        return Some(Interception::MultipartRefused);
    }
    if is_browser_root_navigation(method, uri, headers) {
        return Some(Interception::BrowserRoot);
    }
    // Wider than the SigV4 probe pass (`is_head_probe`): an empty path is the root too.
    let root = uri.path() == "/" || uri.path().is_empty();
    (method == axum::http::Method::HEAD && root).then_some(Interception::HeadProbe)
}

/// Pure: the refusal of a CreateBucket (`PUT /<bucket>`, no query) whose name
/// breaks a naming rule, with the sentence of that rule. s3s refuses most
/// bad names while it parses the path, with no reason; this runs before it,
/// after authorization, so the answer says why.
pub(crate) fn create_bucket_name_refusal(
    method: &axum::http::Method,
    uri: &axum::http::Uri,
) -> Option<crate::api::S3Error> {
    if method != axum::http::Method::PUT || uri.query().is_some() {
        return None;
    }
    let target = crate::api::request_target::RequestTarget::from_uri(uri).ok()?;
    let bucket = target.bucket_only()?;
    let why = crate::security::validate_bucket_name(bucket).err()?;
    Some(crate::api::S3Error::InvalidBucketName(why.to_string()))
}

/// The query parameters whose value a LIST echoes through `ListKeyEncoding`,
/// which judges a control character itself (`encoding-type=url` hides it).
const LIST_ECHO_PARAMS: [&str; 5] = ["prefix", "delimiter", "marker", "start-after", "key-marker"];

/// Pure: the refusal of a request whose query holds a control character that
/// no answer can carry. s3s echoes a bad value into its own error text (the
/// answer was a bare 500), and an upload id or a token is echoed as it is.
/// The LIST parameters of [`LIST_ECHO_PARAMS`] are judged by the LIST handlers.
pub(crate) fn query_value_refusal(uri: &axum::http::Uri) -> Option<crate::api::S3Error> {
    let pairs: Vec<(String, String)> = serde_urlencoded::from_str(uri.query()?).ok()?;
    pairs.iter().find_map(|(name, value)| {
        if LIST_ECHO_PARAMS.contains(&name.as_str()) {
            return None;
        }
        let c = crate::xml_text::first_unsafe(value)?;
        Some(crate::api::S3Error::InvalidArgument(format!(
            "The query value '{}' holds a control character ({}). Remove it.",
            crate::xml_text::neutralise(name),
            crate::xml_text::show(c)
        )))
    })
}

/// The answer to a multipart POST that is no browser form upload.
pub(crate) fn multipart_refusal() -> crate::api::S3Error {
    crate::api::S3Error::InvalidRequest(
        "A multipart/form-data POST is served only as a browser form upload: \
         POST /<bucket> with no query string and no Authorization header"
            .into(),
    )
}

/// [`build_s3_router`] with the `S3` impl and the s3s access hook given
/// (the contract test records through them).
pub fn build_s3_router_with<S, A>(deps: RouterDeps<'_>, s3: S, access: A) -> Router
where
    S: s3s::S3,
    A: S3Access,
{
    let RouterDeps {
        state,
        iam_state,
        metrics,
        rate_limiter,
        replay_cache,
        config,
        public_prefix_snapshot,
        admission_chain,
        shared_config,
    } = deps;
    use crate::api::s3s_hooks::DeltaGliderS3sAuth;
    use axum::error_handling::HandleError;
    use s3s::service::S3ServiceBuilder;

    async fn handle_s3s_http_error(err: s3s::HttpError) -> axum::response::Response {
        tracing::error!(?err, "s3s HTTP-level failure");
        axum::http::Response::builder()
            .status(axum::http::StatusCode::INTERNAL_SERVER_ERROR)
            .body(axum::body::Body::from("Internal Server Error"))
            .expect("static response")
    }

    async fn add_s3_request_id(
        request: axum::http::Request<axum::body::Body>,
        next: axum::middleware::Next,
    ) -> axum::response::Response {
        let is_acl_request = is_acl_request(request.uri());
        let is_complete = is_complete_request(request.method(), request.uri());
        let method = request.method().clone();
        let mut response = strip_forbidden_body(next.run(request).await);
        response = with_one_declaration(is_complete, response);
        if head_range_is_partial(&method, response.status(), response.headers()) {
            *response.status_mut() = axum::http::StatusCode::PARTIAL_CONTENT;
        }
        let status = response.status();
        crate::api::errors::ensure_retry_after(status, response.headers_mut());
        let request_id = response
            .headers()
            .get("x-amz-request-id")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        if let Ok(value) = axum::http::HeaderValue::from_str(&request_id) {
            response.headers_mut().insert("x-amz-request-id", value);
        }

        let is_error = response.status().is_client_error() || response.status().is_server_error();

        let content_type_is_xml = response
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(|value| value.contains("xml"))
            .unwrap_or(false);
        let list_metadata = response
            .extensions()
            .get::<crate::s3_adapter_s3s::ListMetadataXmlExtensions>()
            .cloned();
        if !content_type_is_xml || (!is_error && !is_acl_request && list_metadata.is_none()) {
            return response;
        }

        // A metadata=true page of 1000 long keys with their metadata is
        // several MiB. Above the cap the body is gone (to_bytes consumed
        // it): answer 500, never an empty 200 that reads as a broken list.
        const REWRITE_BODY_CAP: usize = 64 * 1024 * 1024;
        let (mut parts, body) = response.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, REWRITE_BODY_CAP).await else {
            tracing::error!("S3 response body over {REWRITE_BODY_CAP} bytes; cannot rewrite it");
            let text = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Error><Code>InternalError</Code>\
                 <Message>The response is too large to return.</Message>\
                 <RequestId>{request_id}</RequestId></Error>"
            );
            parts.status = axum::http::StatusCode::INTERNAL_SERVER_ERROR;
            parts.headers.remove(axum::http::header::CONTENT_LENGTH);
            return axum::http::Response::from_parts(parts, axum::body::Body::from(text));
        };
        let mut text = String::from_utf8_lossy(&bytes).into_owned();
        if is_error && text.contains("<Error>") && !text.contains("<RequestId>") {
            text = text.replace(
                "</Error>",
                &format!("<RequestId>{request_id}</RequestId></Error>"),
            );
        }
        if is_acl_request {
            text = text.replace(
                r#"<AccessControlPolicy xmlns="http://s3.amazonaws.com/doc/2006-03-01/">"#,
                "<AccessControlPolicy>",
            );
        }
        if let Some(list_metadata) = list_metadata {
            text = list_metadata.insert_into(&text);
        }
        parts.headers.insert(
            axum::http::header::CONTENT_LENGTH,
            axum::http::HeaderValue::from_str(&text.len().to_string())
                .unwrap_or_else(|_| axum::http::HeaderValue::from_static("0")),
        );
        axum::http::Response::from_parts(parts, axum::body::Body::from(text))
    }

    let mut builder = S3ServiceBuilder::new(s3);
    builder.set_auth(DeltaGliderS3sAuth {
        iam_state: iam_state.clone(),
        coordination: state.coordination.clone(),
    });
    builder.set_access(access);
    builder.set_config(crate::api::s3s_hooks::s3s_config(
        config.tuning.clock_skew_secs,
    ));
    let s3_service = HandleError::new(builder.build(), handle_s3s_http_error);

    // Form-POST upload interceptor (`POST /<bucket>` with
    // `Content-Type: multipart/form-data`). The pre-fix `2abe031`
    // attempt used `.route("/{bucket}", post(...))` which broke the s3s
    // parity tests catastrophically — `.route` claims the slot for ALL
    // methods, so `PUT /:bucket` (CreateBucket) and other POSTs (?delete
    // batch, CreateMultipartUpload) returned 405. The right shape is a
    // method-AND-content-type-aware middleware that intercepts ONLY the
    // browser form-POST shape and lets every other POST flow through to
    // the s3s service.
    let form_post_state = state.clone();
    async fn intercept_form_post_for_s3s(
        axum::extract::State(state): axum::extract::State<Arc<AppState>>,
        request: axum::http::Request<axum::body::Body>,
        next: axum::middleware::Next,
    ) -> axum::response::Response {
        use crate::api::handlers::form_post::handle_form_post_upload;
        use axum::response::IntoResponse;

        // THE form-POST predicate, shared with the SigV4 deferral: `POST
        // /<bucket>`, multipart/form-data, no query, no Authorization,
        // bucket decoded as s3s and admission decode it. Every other POST
        // (`?delete`, CreateMultipartUpload, `//bucket`) goes to s3s.
        let bucket = match interception(request.method(), request.uri(), request.headers()) {
            Some(Interception::FormUpload(bucket)) => bucket,
            // Any other multipart/form-data POST would reach s3s, which
            // buffers its file in memory before it refuses it.
            Some(Interception::MultipartRefused) => return multipart_refusal().into_response(),
            Some(Interception::HeadProbe | Interception::BrowserRoot) | None => {
                let refusal = create_bucket_name_refusal(request.method(), request.uri())
                    .or_else(|| query_value_refusal(request.uri()));
                return match refusal {
                    Some(refusal) => refusal.into_response(),
                    None => next.run(request).await,
                };
            }
        };

        // Pull iam_state from extensions (inserted as a layer below).
        let iam_state = request
            .extensions()
            .get::<crate::iam::SharedIamState>()
            .cloned();

        // A failed form-POST signature fails the limiter places that the
        // SigV4 middleware reserved (`auth::FormAttempt`, the form-POST key
        // of the address); the extensions keep them until the response.
        let metrics = request.extensions().get::<Arc<Metrics>>().cloned();
        let peer_ip = request
            .extensions()
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|ci| ci.0.ip());

        // The form streams into the handler: it reads the small fields up
        // to the file, checks the signature and the policy, and only then
        // reads the file (into memory or a spool file, capped). An
        // unauthenticated form never costs more than the form bytes before
        // its file, which the handler bounds on the stream (FORM_SIDE_MAX).
        let (parts, body) = request.into_parts();

        // Hand off to the same handler the axum adapter uses. Identical
        // behaviour by construction.
        match handle_form_post_upload(
            &state,
            &bucket,
            iam_state.as_ref(),
            &parts.headers,
            &parts.extensions,
            body.into_data_stream(),
            peer_ip,
        )
        .await
        {
            Ok(response) => response,
            Err(s3_err) => {
                // Every auth-class rejection is counted in the metric; only
                // a signature that did not match feeds the per-IP limiter,
                // like the SigV4 path. A form with no signature fields, an
                // unknown key or an IAM denial is no secret guess, and
                // counting it let anyone lock out a shared peer IP.
                let auth_class = matches!(
                    s3_err,
                    crate::api::S3Error::AccessDenied
                        | crate::api::S3Error::AccessDeniedReason(_)
                        | crate::api::S3Error::SignatureDoesNotMatch
                );
                if auth_class {
                    if let Some(m) = &metrics {
                        m.auth_attempts_total.with_label_values(&["failure"]).inc();
                        m.auth_failures_total
                            .with_label_values(&["form_post_denied"])
                            .inc();
                    }
                }
                if matches!(s3_err, crate::api::S3Error::SignatureDoesNotMatch) {
                    // A refused place answers a failed signature only.
                    if let Some(attempt) = parts
                        .extensions
                        .get::<crate::api::auth::FormAttempt>()
                        .map(|a| a.0.clone())
                    {
                        if let Some((_, left)) = attempt.refusal() {
                            return crate::api::auth::lockout_response(left);
                        }
                        if !attempt.fail().locked.is_empty() {
                            let ip = peer_ip.and_then(|p| {
                                crate::rate_limiter::extract_client_ip_with_peer(
                                    &parts.headers,
                                    Some(p),
                                )
                            });
                            tracing::warn!(
                                "SECURITY | event=brute_force_lockout | surface=form_post | ip={ip:?} | bucket={bucket}"
                            );
                        }
                    }
                }
                s3_err.into_response()
            }
        }
    }

    // `HEAD /` — connection-probe handler used by Cyberduck and other
    // S3 clients. Not part of the S3 spec, so the s3s service returns
    // 501 here. Use a middleware (not `.route`) so axum doesn't claim
    // the `/` path slot — `.route("/", head(...))` returns 405 for
    // GET `/` (ListBuckets) because axum matches path first, then
    // checks method without falling through to the s3s fallback.
    /// Run the rest of the request for its principal, so that the spool counts
    /// its reads against the principal's share (`DGP_SPOOL_READ_SHARE_PERCENT`).
    async fn principal_spool_scope(
        request: axum::http::Request<axum::body::Body>,
        next: axum::middleware::Next,
    ) -> axum::response::Response {
        let principal = crate::iam::principal_id(
            crate::iam::request_principal(request.extensions()).map(|u| u.as_ref()),
        );
        crate::deltaglider::spool::as_principal(&principal, next.run(request)).await
    }

    async fn intercept_head_root(
        request: axum::http::Request<axum::body::Body>,
        next: axum::middleware::Next,
    ) -> axum::response::Response {
        if interception(request.method(), request.uri(), request.headers())
            == Some(Interception::HeadProbe)
        {
            return head_root().await;
        }
        next.run(request).await
    }

    // Outside admission and SigV4: a browser navigation is no S3 request, so it leaves no audit row.
    async fn redirect_browser_root(
        request: axum::http::Request<axum::body::Body>,
        next: axum::middleware::Next,
    ) -> axum::response::Response {
        if interception(request.method(), request.uri(), request.headers())
            == Some(Interception::BrowserRoot)
        {
            return browser_root_redirect();
        }
        next.run(request).await
    }

    let mut router = Router::new()
        .fallback_service(s3_service)
        .layer(middleware::from_fn(intercept_head_root))
        .layer(middleware::from_fn_with_state(
            form_post_state,
            intercept_form_post_for_s3s,
        ))
        .layer(middleware::from_fn(add_s3_request_id))
        .layer(TraceLayer::new_for_http().make_span_with(request_span))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            crate::metrics::http_metrics_middleware,
        ))
        .layer(middleware::from_fn(authorization_middleware))
        // Maintenance in-flight write counter. A PERMANENT layer whose
        // contents (the busy-bucket set) swap lock-free — unlike the
        // admission chain it cannot be lost to a config rebuild mid-job.
        // It only COUNTS writes. The refusals (writes to a busy bucket →
        // 503 SlowDown; any verb to a bucket on an UNHEALTHY backend → 503
        // naming the backend) run in `check_verified_request`, called from
        // the s3s access hook and the form-POST handler, i.e. after the
        // signature is verified: the 503 names internal state that an
        // unauthenticated caller must not learn. See src/maintenance/gate.rs.
        .layer(middleware::from_fn(
            crate::maintenance::gate::write_gate_middleware,
        ))
        // After SigV4 set the principal: its READ spool reservations count against its share.
        .layer(middleware::from_fn(principal_spool_scope))
        .layer(middleware::from_fn(sigv4_auth_middleware))
        .layer(middleware::from_fn(crate::admission::admission_middleware))
        // Before admission and authorization see the text: an over-long key or prefix.
        .layer(middleware::from_fn(
            crate::api::input_limits::input_limits_middleware,
        ))
        // Outside admission and SigV4: reads the body of a refused signed request.
        .layer(middleware::from_fn(crate::api::drain::drain_after_refusal))
        .layer(middleware::from_fn(redirect_browser_root))
        .layer(axum::Extension(iam_state.clone()))
        .layer(axum::Extension(public_prefix_snapshot.clone()))
        .layer(axum::Extension(admission_chain.clone()))
        .layer(axum::Extension(state.write_gate.clone()))
        .layer(axum::Extension(
            crate::coordination::health::BackendHealthGate {
                health: state.backend_health.clone(),
                config: shared_config.clone(),
                app: state.clone(),
            },
        ));

    router = router.layer(axum::Extension(state.coordination.clone()));

    if state.config_db_key_mismatch {
        tracing::error!(
            "S3 API LOCKED — all requests will be rejected until the config DB key mismatch is resolved via /_/"
        );
        router = router.layer(axum::Extension(ConfigDbMismatchGuard));
    }

    router
        .layer(axum::Extension(replay_cache.clone()))
        .layer(axum::Extension(crate::api::auth::ReplayWindow(
            config.tuning.replay_window(),
        )))
        .layer(axum::Extension(rate_limiter.clone()))
        .layer(axum::Extension(metrics.clone()))
        // Inside the timeout: the wait for a slot counts against the request deadline.
        .layer(middleware::from_fn_with_state(
            RequestSlots {
                global: Arc::new(tokio::sync::Semaphore::new(
                    config.tuning.max_concurrent_requests.max(1),
                )),
                share: BackendShare::new(config, shared_config, state),
            },
            request_slots,
        ))
        // The total time of the request, 504 at its end; a body that is read
        // under the stall rule and the phases with a bound of their own pause it.
        .layer(middleware::from_fn_with_state(
            crate::request_deadline::RequestBudget(std::time::Duration::from_secs(
                config.tuning.request_timeout_secs,
            )),
            crate::request_deadline::request_deadline,
        ))
        .layer({
            // SECURITY: In production (single-port architecture), CORS is not
            // needed because the UI is served from the same origin.
            // `CorsLayer::permissive()` would let any cross-origin browser
            // context call the S3 API. Only enable permissive CORS when
            // `DGP_CORS_PERMISSIVE=true` (dev mode). S3 SDK/CLI are non-browser
            // so they're unaffected; the embedded UI is same-origin so it's
            // unaffected in prod. Mirrors the admin router's branch in
            // `demo.rs` via the shared `cors::cors_layer_for` pure fn.
            crate::cors::cors_layer_for(config.tuning.cors_permissive)
        })
        .with_state(state.clone())
}

#[cfg(test)]
mod backend_share_tests {
    use super::*;
    use tower::ServiceExt;

    /// The production S3 router over `config` (open access).
    async fn router(config: &Config) -> Router {
        router_and_state(config).await.0
    }

    /// [`router`], with the app state (the gate) it was built around.
    async fn router_and_state(config: &Config) -> (Router, Arc<AppState>) {
        let engine = crate::deltaglider::DynEngine::new(config, None)
            .await
            .unwrap();
        engine.create_bucket("downloads").await.unwrap();
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "downloads",
                "notes.txt",
                b"hello",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        let state = AppState::for_tests(engine);
        let iam: SharedIamState = Arc::new(arc_swap::ArcSwap::from_pointee(
            crate::iam::IamState::Disabled,
        ));
        let snapshot: crate::bucket_policy::SharedPublicPrefixSnapshot =
            Arc::new(arc_swap::ArcSwap::from_pointee(
                crate::bucket_policy::PublicPrefixSnapshot::from_config(&config.buckets),
            ));
        let chain = crate::admission::build_shared_chain_from_parts(&config.buckets, &[]);
        let metrics = Arc::new(Metrics::new());
        let rate_limiter = crate::rate_limiter::RateLimiter::new(
            100,
            std::time::Duration::from_secs(300),
            std::time::Duration::from_secs(600),
        )
        .s3_handle();
        let replay_cache: crate::api::auth::ReplayCache = Default::default();
        let shared_config = config.clone().into_shared();
        let app = build_s3_router(RouterDeps {
            state: &state,
            iam_state: &iam,
            metrics: &metrics,
            rate_limiter: &rate_limiter,
            replay_cache: &replay_cache,
            config,
            public_prefix_snapshot: &snapshot,
            admission_chain: &chain,
            shared_config: &shared_config,
        });
        (app, state)
    }

    /// The write count reaches the s3s access hook through the real router:
    /// a PUT whose body stalls is counted in flight from its verification
    /// (and not before), a PUT to a busy bucket is refused and never
    /// counted, and the count ends with the request.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_write_count_reaches_the_hook_through_the_router() {
        let config = Config::default();
        let (app, state) = router_and_state(&config).await;
        let gate = state.write_gate.clone();

        // A busy bucket: 503, and not in flight at any point after it.
        gate.set_busy("downloads");
        let refused = app
            .clone()
            .oneshot(with_body("PUT", "/downloads/new.txt", b"x".to_vec(), &[]))
            .await
            .unwrap();
        assert_eq!(refused.status(), 503);
        assert_eq!(gate.inflight_writes("downloads"), 0);
        gate.clear("downloads");

        // An admitted PUT whose body stalls is in flight while it waits.
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<bytes::Bytes, std::io::Error>>(1);
        let stream = futures::stream::poll_fn(move |cx| rx.poll_recv(cx));
        let req = axum::http::Request::builder()
            .method("PUT")
            .uri("/downloads/slow.txt")
            .header("host", "localhost:9000")
            .header("content-length", "1000000")
            .body(axum::body::Body::from_stream(stream))
            .unwrap();
        let put = tokio::spawn(app.clone().oneshot(req));
        tx.send(Ok(bytes::Bytes::from_static(b"head")))
            .await
            .unwrap();
        crate::test_wait::until("the verified write counted in flight", || {
            gate.inflight_writes("downloads") > 0
        })
        .await;
        assert_eq!(gate.inflight_writes("downloads"), 1);
        drop(tx);
        let _ = put.await.unwrap();
        crate::test_wait::until("the count ended", || gate.inflight_writes("downloads") == 0).await;
    }

    /// The browser redirect sits in the production stack: a navigation to `/`
    /// gets 302 to the UI, the same `GET /` from an S3 client stays ListBuckets.
    #[tokio::test]
    async fn a_browser_navigation_to_the_root_is_redirected_through_the_router() {
        let app = router(&Config::default()).await;
        let mut nav = request("GET", "/");
        nav.headers_mut().insert(
            "accept",
            "text/html,application/xhtml+xml,*/*;q=0.8".parse().unwrap(),
        );
        let resp = app.clone().oneshot(nav).await.unwrap();
        assert_eq!(resp.status(), 302);
        assert_eq!(resp.headers()["location"], "/_/");
        let list = app.oneshot(request("GET", "/")).await.unwrap();
        assert_eq!(list.status(), 200, "an S3 ListBuckets is untouched");
    }

    fn request(method: &str, path: &str) -> axum::http::Request<axum::body::Body> {
        axum::http::Request::builder()
            .method(method)
            .uri(path)
            .header("host", "localhost:9000")
            .body(axum::body::Body::empty())
            .unwrap()
    }

    fn with_body(
        method: &str,
        path: &str,
        body: Vec<u8>,
        headers: &[(&str, String)],
    ) -> axum::http::Request<axum::body::Body> {
        let mut b = axum::http::Request::builder()
            .method(method)
            .uri(path)
            .header("host", "localhost:9000")
            .header("content-length", body.len().to_string());
        for (k, v) in headers {
            b = b.header(*k, v);
        }
        b.body(axum::body::Body::from(body)).unwrap()
    }

    /// A router of the production `request_slots` middleware around a
    /// handler whose body the test holds: `/<bucket>/late` answers with a
    /// [`LateBody`] response, `/<bucket>/plain` with the same body and no
    /// marker, `/<bucket>/commit` with a short `200` after it handed the
    /// request's commit count to the returned list (a commit task that
    /// outlives its request), anything else with a short `200`. The senders
    /// end the held bodies.
    async fn slots_app(
        config: &Config,
    ) -> (
        Router,
        Arc<
            parking_lot::Mutex<
                Vec<tokio::sync::mpsc::Sender<Result<bytes::Bytes, std::io::Error>>>,
            >,
        >,
        Arc<parking_lot::Mutex<Vec<crate::maintenance::gate::Counted>>>,
    ) {
        use axum::response::IntoResponse;
        let (_, state) = router_and_state(config).await;
        let shared = config.clone().into_shared();
        let senders = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let held = senders.clone();
        let commits = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let kept = commits.clone();
        let handler =
            move |axum::extract::Path((_bucket, key)): axum::extract::Path<(String, String)>,
                  request: axum::extract::Request| {
                let held = held.clone();
                let kept = kept.clone();
                async move {
                    if key == "commit" {
                        kept.lock().push(crate::maintenance::gate::request_counted(
                            request.extensions(),
                        ));
                    }
                    if key != "late" && key != "plain" {
                        return "ok".into_response();
                    }
                    let (tx, mut rx) =
                        tokio::sync::mpsc::channel::<Result<bytes::Bytes, std::io::Error>>(1);
                    held.lock().push(tx);
                    let body = axum::body::Body::from_stream(futures::stream::poll_fn(move |cx| {
                        rx.poll_recv(cx)
                    }));
                    let mut response = axum::response::Response::new(body);
                    if key == "late" {
                        response.extensions_mut().insert(LateBody);
                    }
                    response
                }
            };
        let app = Router::new()
            .route("/{bucket}/{key}", axum::routing::get(handler))
            .layer(middleware::from_fn_with_state(
                RequestSlots {
                    global: Arc::new(tokio::sync::Semaphore::new(
                        config.tuning.max_concurrent_requests,
                    )),
                    share: BackendShare::new(config, &shared, &state),
                },
                request_slots,
            ));
        (app, senders, commits)
    }

    fn two_disk_backends(disk: &std::path::Path) -> Config {
        let (a, b) = (disk.join("a"), disk.join("b"));
        Config::from_yaml_str(&format!(
            "storage:\n  backends:\n    - name: local-a\n      type: filesystem\n      \
             path: {}\n    - name: local-b\n      type: filesystem\n      path: {}\n  \
             default_backend: local-a\n  buckets:\n    releases: {{ backend: local-a }}\n    \
             downloads: {{ backend: local-b }}\n",
            a.display(),
            b.display()
        ))
        .unwrap()
    }

    /// D3: a response with a late body keeps its backend share until the
    /// body ends. The share went back when the headers went out, so the
    /// stores that late bodies still ran were beyond the share.
    #[tokio::test]
    async fn a_late_body_holds_its_backend_share() {
        let disk = crate::storage::data_dir();
        let mut config = two_disk_backends(disk.path());
        // 75% of 2 slots is a share of 1 per backend.
        config.tuning.max_concurrent_requests = 2;
        let (app, senders, _) = slots_app(&config).await;
        let status = |path: &'static str| {
            let app = app.clone();
            async move { app.oneshot(request("GET", path)).await.unwrap().status() }
        };

        let late = app
            .clone()
            .oneshot(request("GET", "/releases/late"))
            .await
            .unwrap();
        assert_eq!(late.status(), 200);
        assert_eq!(
            status("/releases/x").await,
            503,
            "the late body holds the share"
        );
        assert_eq!(status("/downloads/x").await, 200, "another backend passes");

        // The share goes back when the body ends.
        senders.lock().clear();
        axum::body::to_bytes(late.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(status("/releases/x").await, 200);

        // Control: a response without the marker gives its share back at the headers.
        let plain = app
            .clone()
            .oneshot(request("GET", "/releases/plain"))
            .await
            .unwrap();
        assert_eq!(status("/releases/x").await, 200, "no marker, no hold");
        drop(plain);

        // A dropped body gives its share back as well.
        let late = app
            .clone()
            .oneshot(request("GET", "/releases/late"))
            .await
            .unwrap();
        assert_eq!(status("/releases/x").await, 503);
        drop(late);
        assert_eq!(status("/releases/x").await, 200);
    }

    /// D2: a late body also holds its request's slot of the global cap.
    #[tokio::test]
    async fn a_late_body_holds_its_global_slot() {
        let disk = crate::storage::data_dir();
        let mut config = two_disk_backends(disk.path());
        config.tuning.max_concurrent_requests = 1;
        let (app, senders, _) = slots_app(&config).await;
        let late = app
            .clone()
            .oneshot(request("GET", "/releases/late"))
            .await
            .unwrap();
        let waiting = tokio::spawn({
            let app = app.clone();
            async move {
                app.oneshot(request("GET", "/downloads/x"))
                    .await
                    .unwrap()
                    .status()
            }
        });
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        assert!(
            !waiting.is_finished(),
            "the next request ran past the held slot"
        );
        senders.lock().clear();
        axum::body::to_bytes(late.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(waiting.await.unwrap(), 200);
    }

    /// A commit that outlives its request (a client write whose connection
    /// went) holds the request's slots of the global cap and the backend
    /// share to its end: the slots must not go back at the headers, or the
    /// stores that run on are beyond the caps.
    #[tokio::test]
    async fn a_commit_task_holds_the_slots_of_its_request() {
        let disk = crate::storage::data_dir();
        let mut config = two_disk_backends(disk.path());
        config.tuning.max_concurrent_requests = 1;
        let (app, _senders, commits) = slots_app(&config).await;
        let answered = app
            .clone()
            .oneshot(request("GET", "/releases/commit"))
            .await
            .unwrap();
        assert_eq!(answered.status(), 200);
        drop(answered);
        assert_eq!(commits.lock().len(), 1, "the handler took its count");
        let waiting = tokio::spawn({
            let app = app.clone();
            async move {
                app.oneshot(request("GET", "/downloads/x"))
                    .await
                    .unwrap()
                    .status()
            }
        });
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        assert!(
            !waiting.is_finished(),
            "the next request ran past the slot that a commit holds"
        );
        commits.lock().clear();
        assert_eq!(waiting.await.unwrap(), 200);
    }

    /// One global cap of request slots for every bucket: requests to a
    /// slow backend (slow, so its probe passes and it is not gated) held
    /// every slot, and the requests to every other backend, the local disk
    /// and the UI queued behind them with no deadline.
    #[tokio::test]
    async fn a_slow_backend_cannot_take_every_request_slot() {
        let (endpoint, fake) = crate::storage::fake_s3::start().await;
        let disk = crate::storage::data_dir();
        let mut config = Config::from_yaml_str(&format!(
            "storage:\n  backends:\n    - name: hetzner-fsn1\n      type: s3\n      \
             endpoint: \"{endpoint}\"\n      region: us-east-1\n      force_path_style: true\n      \
             access_key_id: k\n      secret_access_key: s\n      allow_local: true\n    \
             - name: local-disk\n      type: filesystem\n      path: {}\n  \
             default_backend: local-disk\n  buckets:\n    releases: {{ backend: hetzner-fsn1 }}\n    \
             downloads: {{ backend: local-disk }}\n",
            disk.path().display()
        ))
        .unwrap();
        config.tuning.max_concurrent_requests = 4;
        let app = router(&config).await;
        // The backend holds every HEAD until the test lets it go: the slow
        // requests have no length to out-run on a busy host.
        fake.stall("HEAD", "releases/");

        let ended = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let slow: Vec<_> = (0..4)
            .map(|_| {
                let (app, ended) = (app.clone(), ended.clone());
                tokio::spawn(async move {
                    let resp = app.oneshot(request("HEAD", "/releases/v1.zip")).await;
                    ended.lock().push(format!("{:?}", resp.map(|r| r.status())));
                })
            })
            .collect();
        // The slow backend keeps its share of the slots, and the request
        // above the share is refused at once: the share's worth of HEADs is
        // held at the backend. (A count of the HEADs that arrived would also
        // count a retry of one request.)
        // The share is a fixed number here, not a value computed as the
        // product does: 75% of 4 slots is 3. A share of 2 or 4 fails below.
        const SHARE: usize = 3;
        assert_eq!(
            (
                config.tuning.max_concurrent_requests,
                config.tuning.backend_share_percent
            ),
            (4, crate::config::tuning::DEFAULT_BACKEND_SHARE_PERCENT)
        );
        assert_eq!(crate::config::tuning::DEFAULT_BACKEND_SHARE_PERCENT, 75);
        // The request above the share is refused at once, and the share's
        // worth of HEADs is held.
        // A HEAD of an object asks the backend for the key and for its delta
        // form at once: two HEADs for each held request.
        const HEADS_PER_REQUEST: usize = 2;
        crate::test_wait::until("the slow requests reached the backend", || {
            fake.peak_in_flight("HEAD") >= SHARE * HEADS_PER_REQUEST && !ended.lock().is_empty()
        })
        .await;
        assert_eq!(
            fake.peak_in_flight("HEAD"),
            SHARE * HEADS_PER_REQUEST,
            "more or fewer requests than the share were held"
        );
        assert_eq!(
            *ended.lock(),
            vec!["Ok(503)".to_string()],
            "exactly the request above the share is refused"
        );

        // The local-disk GET is answered while every slow request is still
        // held. Behind a full cap it would never be answered: the long
        // limit only turns that hang into a failure.
        let resp = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            app.clone().oneshot(request("GET", "/downloads/notes.txt")),
        )
        .await
        .expect("a local-disk GET waited behind a slow backend")
        .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
        assert!(
            slow.iter().filter(|h| !h.is_finished()).count() == SHARE,
            "a held request ended before the GET: the test proved nothing; ended: {:?}",
            ended.lock()
        );
        fake.release_stalls();
        for h in slow {
            let _ = h.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        create_bucket_name_refusal, head_range_is_partial, is_acl_request, status_forbids_body,
        strip_forbidden_body,
    };

    /// R10-7: only a CreateBucket with a bad name is refused here, with the rule's sentence.
    #[test]
    fn create_bucket_name_refusal_covers_only_a_bucket_create() {
        use axum::http::Method;
        let refuse = |m: &Method, uri: &str| create_bucket_name_refusal(m, &uri.parse().unwrap());
        let said = refuse(&Method::PUT, "/Bad_Name").map(|e| match e {
            crate::api::S3Error::InvalidBucketName(why) => why,
            other => panic!("{other:?}"),
        });
        assert_eq!(
            said.as_deref(),
            Some("Use only lowercase letters, digits, dots and hyphens.")
        );
        assert!(refuse(&Method::PUT, "/Bad_Name/").is_some());
        assert!(refuse(&Method::PUT, "/good-name").is_none());
        // Other operations on a bucket, an object, and other verbs go to s3s.
        assert!(refuse(&Method::PUT, "/Bad_Name?acl").is_none());
        assert!(refuse(&Method::PUT, "/Bad_Name/key").is_none());
        assert!(refuse(&Method::GET, "/Bad_Name").is_none());
        assert!(refuse(&Method::PUT, "/").is_none());
    }

    /// R23-3: a control character in a query value is refused up front, except
    /// in the LIST parameters that the LIST handlers judge (url encoding hides it).
    #[test]
    fn query_value_refusal_spares_only_the_list_echo_params() {
        use super::query_value_refusal;
        let refuse = |q: &str| query_value_refusal(&format!("/b?{q}").parse().unwrap());
        for q in [
            "max-keys=%01",
            "uploadId=u%01",
            "continuation-token=%1F",
            "upload-id-marker=%01",
            "versionId=v%00",
        ] {
            assert!(refuse(q).is_some(), "{q}");
        }
        for q in [
            "prefix=a%01",
            "delimiter=%01",
            "marker=%01",
            "start-after=%01",
            "key-marker=%01",
            "prefix=a%09b&max-keys=5",
            "max-keys=5",
        ] {
            assert!(refuse(q).is_none(), "{q}");
        }
        assert!(query_value_refusal(&"/b".parse().unwrap()).is_none());
    }

    #[test]
    fn bodyless_statuses() {
        use axum::http::StatusCode;
        for code in [100, 101, 103, 204, 304] {
            assert!(
                status_forbids_body(StatusCode::from_u16(code).unwrap()),
                "{code}"
            );
        }
        for code in [200, 205, 206, 301, 400, 412, 416, 500] {
            assert!(
                !status_forbids_body(StatusCode::from_u16(code).unwrap()),
                "{code}"
            );
        }
    }

    /// The s3s `NotModified` error, as s3s serializes it: an XML body and,
    /// in place of its own headers, the validators from `not_modified`.
    #[tokio::test]
    async fn a_304_loses_its_body_and_length_but_keeps_validators() {
        use axum::http::{header, StatusCode};
        let xml = "<Error><Code>NotModified</Code></Error>";
        let resp = axum::http::Response::builder()
            .status(StatusCode::NOT_MODIFIED)
            .header(header::ETAG, "\"abc\"")
            .header(header::LAST_MODIFIED, "Wed, 01 Jan 2026 00:00:00 GMT")
            .header(header::CONTENT_LENGTH, xml.len())
            .body(axum::body::Body::from(xml))
            .unwrap();
        let out = strip_forbidden_body(resp);
        assert_eq!(out.status(), StatusCode::NOT_MODIFIED);
        assert!(out.headers().get(header::CONTENT_LENGTH).is_none());
        assert_eq!(out.headers()[header::ETAG], "\"abc\"");
        assert!(out.headers().contains_key(header::LAST_MODIFIED));
        // At its end (hyper sends no DATA frame) and with no exact size
        // (axum adds no `Content-Length: 0`).
        assert!(http_body::Body::is_end_stream(out.body()));
        assert_eq!(http_body::Body::size_hint(out.body()).exact(), None);
        let bytes = axum::body::to_bytes(out.into_body(), 1024).await.unwrap();
        assert!(bytes.is_empty());

        // Any other status keeps its body.
        let ok = axum::http::Response::builder()
            .status(StatusCode::OK)
            .body(axum::body::Body::from("data"))
            .unwrap();
        let ok = strip_forbidden_body(ok);
        let bytes = axum::body::to_bytes(ok.into_body(), 1024).await.unwrap();
        assert_eq!(&bytes[..], b"data");
    }

    #[test]
    fn only_a_head_with_content_range_becomes_206() {
        use axum::http::{header::CONTENT_RANGE, HeaderMap, Method, StatusCode};
        let mut ranged = HeaderMap::new();
        ranged.insert(CONTENT_RANGE, "bytes 1-3/4".parse().unwrap());
        let plain = HeaderMap::new();
        assert!(head_range_is_partial(
            &Method::HEAD,
            StatusCode::OK,
            &ranged
        ));
        assert!(!head_range_is_partial(
            &Method::HEAD,
            StatusCode::OK,
            &plain
        ));
        assert!(!head_range_is_partial(
            &Method::GET,
            StatusCode::OK,
            &ranged
        ));
        assert!(!head_range_is_partial(
            &Method::HEAD,
            StatusCode::NOT_MODIFIED,
            &ranged
        ));
    }

    #[test]
    fn acl_query_is_decoded_like_s3s() {
        let acl = |q: &str| is_acl_request(&format!("/b/k?{q}").parse().unwrap());
        assert!(acl("acl"));
        assert!(acl("acl="));
        assert!(acl("%61cl"));
        assert!(acl("versionId=v&acl"));
        assert!(!acl("aclx"));
        assert!(!acl("x=acl"));
    }
}

#[cfg(test)]
mod browser_root_tests {
    use super::{interception, is_browser_root_navigation, Interception};
    use axum::http::{HeaderMap, Method, Uri};

    const BROWSER_ACCEPT: &str =
        "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,*/*;q=0.8";

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.append(
                axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                v.parse().unwrap(),
            );
        }
        h
    }

    fn redirects(method: Method, uri: &str, pairs: &[(&str, &str)]) -> bool {
        is_browser_root_navigation(&method, &uri.parse::<Uri>().unwrap(), &headers(pairs))
    }

    #[test]
    fn a_browser_navigation_to_the_bare_root_redirects() {
        assert!(redirects(Method::GET, "/", &[("accept", BROWSER_ACCEPT)]));
        assert!(redirects(
            Method::GET,
            "/",
            &[("sec-fetch-mode", "navigate")]
        ));
        assert!(redirects(Method::GET, "/", &[("accept", "TEXT/HTML")]));
        assert!(redirects(
            Method::GET,
            "/",
            &[
                ("accept", "application/json"),
                ("accept", "text/html; charset=utf-8")
            ]
        ));
        assert!(redirects(
            Method::GET,
            "http://dgp.example/",
            &[("accept", BROWSER_ACCEPT)]
        ));
        assert_eq!(
            interception(
                &Method::GET,
                &"/".parse().unwrap(),
                &headers(&[("accept", BROWSER_ACCEPT)])
            ),
            Some(Interception::BrowserRoot)
        );
    }

    #[test]
    fn s3_clients_and_other_shapes_never_redirect() {
        type Case<'a> = (&'a str, Method, &'a str, &'a [(&'a str, &'a str)]);
        let cases: &[Case] = &[
            ("curl default", Method::GET, "/", &[("accept", "*/*")]),
            ("no accept (aws-cli/boto unsigned)", Method::GET, "/", &[]),
            (
                "xml client",
                Method::GET,
                "/",
                &[("accept", "application/xml")],
            ),
            (
                "html refused by q=0",
                Method::GET,
                "/",
                &[("accept", "text/html;q=0, */*")],
            ),
            (
                "html-ish type",
                Method::GET,
                "/",
                &[("accept", "text/htmlx")],
            ),
            (
                "signed",
                Method::GET,
                "/",
                &[
                    ("accept", BROWSER_ACCEPT),
                    ("authorization", "AWS4-HMAC-SHA256 Credential=AK/x"),
                ],
            ),
            (
                "sdk header",
                Method::GET,
                "/",
                &[
                    ("accept", BROWSER_ACCEPT),
                    ("x-amz-date", "20261219T000000Z"),
                ],
            ),
            (
                "presigned",
                Method::GET,
                "/?X-Amz-Signature=ab&X-Amz-Credential=AK",
                &[("accept", BROWSER_ACCEPT)],
            ),
            (
                "sigv2 presigned",
                Method::GET,
                "/?AWSAccessKeyId=AK&Signature=ab",
                &[("sec-fetch-mode", "navigate")],
            ),
            (
                "any query",
                Method::GET,
                "/?x-id=ListBuckets",
                &[("accept", BROWSER_ACCEPT)],
            ),
            (
                "empty query",
                Method::GET,
                "/?",
                &[("accept", BROWSER_ACCEPT)],
            ),
            (
                "HEAD probe",
                Method::HEAD,
                "/",
                &[("accept", BROWSER_ACCEPT)],
            ),
            ("POST", Method::POST, "/", &[("sec-fetch-mode", "navigate")]),
            (
                "bucket",
                Method::GET,
                "/releases",
                &[("accept", BROWSER_ACCEPT)],
            ),
            (
                "bucket slash",
                Method::GET,
                "/releases/",
                &[("accept", BROWSER_ACCEPT)],
            ),
            (
                "double slash",
                Method::GET,
                "//",
                &[("accept", BROWSER_ACCEPT)],
            ),
            (
                "fetch, not navigation",
                Method::GET,
                "/",
                &[("sec-fetch-mode", "cors")],
            ),
            // No S3Host: the Host never names a bucket, so `bucket.domain` + `/` is ListBuckets.
            (
                "vhost-style signed",
                Method::GET,
                "/",
                &[
                    ("host", "releases.dgp.example"),
                    ("authorization", "AWS4-HMAC-SHA256 Credential=AK/x"),
                ],
            ),
        ];
        for (name, method, uri, pairs) in cases {
            assert!(!redirects(method.clone(), uri, pairs), "{name}");
        }
        assert_eq!(
            interception(
                &Method::HEAD,
                &"/".parse().unwrap(),
                &headers(&[("accept", BROWSER_ACCEPT)])
            ),
            Some(Interception::HeadProbe)
        );
    }
}

#[cfg(test)]
mod one_declaration_tests {
    use super::*;
    use axum::http::{Method, StatusCode};

    const DECL: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>";

    /// A body of the given data frames, read to its end.
    async fn read(frames: &[&str]) -> String {
        let chunks: Vec<Result<bytes::Bytes, std::io::Error>> = frames
            .iter()
            .map(|f| Ok(bytes::Bytes::from(f.to_string())))
            .collect();
        let inner = axum::body::Body::from_stream(futures::stream::iter(chunks));
        let body = axum::body::Body::new(OneDeclaration { inner, seen: false });
        let bytes = axum::body::to_bytes(body, 1 << 20).await.unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    /// The body of a slow Complete that fails: the declaration, spaces, then
    /// the error document with a declaration of its own. The second one goes.
    #[tokio::test]
    async fn an_error_after_the_keepalive_has_one_declaration() {
        let error = format!("{DECL}<Error><Code>InvalidPart</Code></Error>");
        let got = read(&[DECL, " ", " ", &error]).await;
        assert_eq!(
            got,
            format!("{DECL}  <Error><Code>InvalidPart</Code></Error>")
        );
        assert_eq!(got.matches("<?xml").count(), 1);
    }

    /// The success has no declaration of its own, and a body without a
    /// declaration is not changed.
    #[tokio::test]
    async fn other_bodies_are_not_changed() {
        let ok = "<CompleteMultipartUploadResult><ETag>x</ETag></CompleteMultipartUploadResult>";
        assert_eq!(read(&[DECL, " ", ok]).await, format!("{DECL} {ok}"));
        assert_eq!(read(&[ok]).await, ok);
        assert_eq!(read(&[]).await, "");
    }

    #[tokio::test]
    async fn the_fix_applies_only_to_a_slow_complete() {
        let complete =
            |method: &Method, uri: &str| is_complete_request(method, &uri.parse().unwrap());
        assert!(complete(&Method::POST, "/b/k?uploadId=u"));
        assert!(complete(&Method::POST, "/b/k?uploadId=u&x=1"));
        assert!(!complete(&Method::POST, "/b/k?uploads"));
        assert!(!complete(&Method::GET, "/b/k?uploadId=u"));
        // Two declarations in two frames, as a slow Complete that fails
        // sends them.
        let response = |status: StatusCode, chunked: bool| {
            let mut r = axum::http::Response::builder().status(status);
            if chunked {
                r = r.header(axum::http::header::TRANSFER_ENCODING, "chunked");
            }
            let frames: Vec<Result<bytes::Bytes, std::io::Error>> =
                vec![Ok(DECL.into()), Ok(format!("{DECL}<Error/>").into())];
            r.body(axum::body::Body::from_stream(futures::stream::iter(frames)))
                .unwrap()
        };
        for (is_complete, status, chunked, fixed) in [
            (true, StatusCode::OK, true, true),
            (true, StatusCode::OK, false, false),
            (true, StatusCode::BAD_REQUEST, true, false),
            (false, StatusCode::OK, true, false),
        ] {
            let out = with_one_declaration(is_complete, response(status, chunked));
            let body = axum::body::to_bytes(out.into_body(), 1 << 20)
                .await
                .unwrap();
            let declarations = String::from_utf8_lossy(&body).matches("<?xml").count();
            assert_eq!(
                declarations,
                if fixed { 1 } else { 2 },
                "{is_complete} {status} {chunked}"
            );
        }
    }
}
