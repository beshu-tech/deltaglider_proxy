// SPDX-License-Identifier: BUSL-1.1

//! Auth handlers: login, logout, login_as, whoami, check_session, require_session.

use crate::api::admin::extract::AdminJson;
use axum::{
    extract::{ConnectInfo, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use crate::config_db::WriteActor;
use crate::iam::{IamState, IamUser};
use crate::rate_limiter;
use crate::session::{AuthMethod, S3SessionCredentials, SessionKind, SessionStore};

use super::{audit_log, audit_log_traffic, AdminError, AdminState};

/// Marker type inserted by [`require_admin_gui_session`] into request extensions.
/// Handlers that must never run under a browser-lift session take
/// `Extension<AdminGuiGate>` so a mistaken route merge fails at compile time
/// (extractor present) and is double-checked at runtime (missing extension → 500).
#[derive(Clone, Copy, Debug)]
pub struct AdminGuiGate;

/// The session behind an admin request, inserted by
/// [`require_admin_gui_session`]. A long-lived response (an SSE stream) holds
/// it to re-run the same admin check while it streams: the gate runs once per
/// request, and a stream is one request that can last for hours.
#[derive(Clone)]
pub struct AdminSessionCheck {
    state: Arc<AdminState>,
    token: String,
    client_ip: Option<IpAddr>,
}

impl AdminSessionCheck {
    /// The same rule as the gate: a live AdminGui session whose principal is
    /// still an enabled admin.
    pub fn still_admin(&self) -> bool {
        admin_gui_session_ok(&self.state, &self.token, self.client_ip)
    }

    /// How the session's principal signed in; `None` when the session lapsed.
    pub fn auth_method(&self) -> Option<AuthMethod> {
        self.state
            .sessions
            .admin_gui_auth_method(&self.token, self.client_ip)
    }

    /// Does the session sign in with this IAM access key (login-as)?
    pub fn signs_in_with(&self, access_key_id: &str) -> bool {
        matches!(self.auth_method(), Some(AuthMethod::IamLoginAs { user }) if user.access_key_id() == access_key_id)
    }

    /// The session as a judged IAM writer; 401 when the session lapsed.
    pub fn write_actor(&self) -> Result<WriteActor, AdminError> {
        let method = self.auth_method().ok_or_else(unauthorized)?;
        Ok(WriteActor::Session(SessionActor {
            method,
            client_ip: self.client_ip,
        }))
    }
}

/// An admin session as a judged IAM writer. The fields are private to this
/// module, so only `AdminSessionCheck::write_actor` makes one.
#[derive(Debug, Clone)]
pub struct SessionActor {
    /// How the session signs in, as it will after the write.
    method: AuthMethod,
    client_ip: Option<IpAddr>,
}

impl SessionActor {
    pub(crate) fn method(&self) -> &AuthMethod {
        &self.method
    }

    /// The method to judge; `None` for the bootstrap password, which is always an admin.
    pub(crate) fn judged_method(&self) -> Option<&AuthMethod> {
        (!matches!(self.method, AuthMethod::Bootstrap)).then_some(&self.method)
    }

    /// Whether the session is an admin for its next request under `after`.
    pub(crate) fn is_admin_in(&self, after: &IamState) -> bool {
        session_principal_is_admin(&self.method, after, self.client_ip)
    }

    /// A session that signs in with `old` signs in with `new` after a key change.
    pub(crate) fn after_key_change(self, old: &str, new: &str) -> Self {
        match &self.method {
            AuthMethod::IamLoginAs { user } if user.access_key_id() == old => Self {
                method: AuthMethod::IamLoginAs {
                    user: user.with_key(new),
                },
                client_ip: self.client_ip,
            },
            _ => self,
        }
    }

    /// Test fixtures judge a chosen session.
    #[cfg(test)]
    pub(crate) fn for_tests(method: AuthMethod, client_ip: Option<IpAddr>) -> Self {
        Self { method, client_ip }
    }
}

/// Extractor: the admin session of the request as an IAM writer. A route
/// without a session is a 500 (fail closed), a lapsed session a 401.
pub struct SessionWriter(pub WriteActor);

impl<S: Send + Sync> axum::extract::FromRequestParts<S> for SessionWriter {
    type Rejection = AdminError;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _state: &S,
    ) -> Result<Self, Self::Rejection> {
        let check = parts
            .extensions
            .get::<AdminSessionCheck>()
            .ok_or_else(|| AdminError::internal("an IAM write without an admin session"))?;
        check.write_actor().map(SessionWriter)
    }
}

/// THE new admin session of a caller that rotated its own keys, minted after
/// the old keys' sessions were revoked: the same session a login-as with the
/// new keys gives. `None` (no session) when the new principal is not an admin.
/// Returns the `Set-Cookie` value.
pub(crate) async fn reissue_after_own_rotation(
    state: &AdminState,
    session: &AdminSessionCheck,
    headers: &HeaderMap,
    user: &IamUser,
) -> Option<String> {
    let method = {
        let iam = state.iam_state.load();
        let view = state.credential_view(&iam).ok()?;
        let IamState::Iam(index) = view else {
            return None;
        };
        // The row of the NEW key and secret in the published index, never the id of the old one.
        let published = index
            .user_by_key_and_secret(&user.access_key_id, &user.secret_access_key)
            .ok()?;
        let method = AuthMethod::IamLoginAs {
            user: crate::iam::user_ref::KeyedRef::of(&published),
        };
        if !session_principal_is_admin(&method, view, session.client_ip) {
            return None;
        }
        method
    };
    state
        .sessions
        .wait_past_revocation(&user.access_key_id)
        .await;
    let token = mint_session_at(
        state,
        headers,
        session.client_ip,
        method,
        SessionKind::AdminGui,
        &user.name,
    )
    .ok()?;
    auto_populate_s3_creds(
        state,
        &token,
        user.access_key_id.clone(),
        user.secret_access_key.clone(),
    )
    .await;
    Some(session_cookie_with_headers(
        &state.sessions,
        &token,
        Some(headers),
    ))
}

/// How often a streaming admin response re-checks its session.
const STREAM_SESSION_RECHECK: std::time::Duration = std::time::Duration::from_secs(1);

/// The SSE response of an admin endpoint: `stream`, ended when its session
/// stops passing the admin check (logout, revocation, expiry, or the
/// principal disabled or demoted). The check runs on a timer, so an idle
/// stream ends too, not only at the next frame. This is the only place that
/// builds an `Sse` (clippy.toml disallows `Sse::new` elsewhere), so no admin
/// stream can skip the re-check.
#[allow(clippy::disallowed_methods, reason = "the one admin SSE constructor")]
pub(crate) fn end_when_admin_session_lapses<S, E>(
    stream: S,
    session: AdminSessionCheck,
) -> axum::response::Sse<impl futures::Stream<Item = Result<axum::response::sse::Event, E>>>
where
    S: futures::Stream<Item = Result<axum::response::sse::Event, E>> + Send + 'static,
    E: Into<axum::BoxError>,
{
    use futures::StreamExt;
    let stream = stream.take_until(async move {
        let mut tick = tokio::time::interval(STREAM_SESSION_RECHECK);
        loop {
            tick.tick().await;
            if !session.still_admin() {
                break;
            }
        }
    });
    axum::response::Sse::new(stream)
}

/// Constant-time secret check + `enabled` gate for IAM index users.
/// Shared by `login-as`, `browser-session-connect`, and `POST /api/iam/identity`.
/// It takes the caller's rate-limit guard as proof: a secret check with no
/// lockout does not compile.
pub(crate) fn iam_user_secret_valid(
    _guard: &crate::rate_limiter::RateLimitGuard<'_>,
    user: &IamUser,
    secret_access_key: &str,
) -> bool {
    if !user.enabled || !crate::iam::secret::is_usable(&user.secret_access_key) {
        return false;
    }
    crate::security::secret_eq(
        user.secret_access_key.as_bytes(),
        secret_access_key.as_bytes(),
    )
}

#[derive(Deserialize)]
pub struct LoginRequest {
    password: String,
}

#[derive(Serialize)]
pub struct LoginResponse {
    ok: bool,
}

#[derive(Serialize)]
pub struct SessionResponse {
    valid: bool,
    /// Full admin GUI session (config, usage scanner, etc.) — false for S3BrowserLift-only cookies.
    #[serde(default)]
    admin_gui: bool,
}

#[derive(Serialize)]
pub struct WhoamiUserInfo {
    pub name: String,
    pub access_key_id: String,
    pub is_admin: bool,
    /// False for a disabled user whose session is still open.
    pub enabled: bool,
    pub permissions: Vec<crate::iam::Permission>,
}

#[derive(Serialize)]
pub struct WhoamiResponse {
    mode: String,
    /// Exact build version — present for authenticated callers only: a live
    /// session here, or verified IAM credentials on `POST /_/api/iam/identity`
    /// (see [`build_version_for`]); omitted for anonymous callers.
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    /// UTC build timestamp of the running binary — same gate as `version`.
    #[serde(skip_serializing_if = "Option::is_none")]
    build_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    user: Option<WhoamiUserInfo>,
    /// How the caller signed in (see [`auth_method_label`]); omitted when
    /// there is no session. `user.access_key_id` alone cannot say it: a
    /// bootstrap session reports the synthetic key `bootstrap`, which a real
    /// IAM user may also have.
    #[serde(skip_serializing_if = "Option::is_none")]
    auth_method: Option<&'static str>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    config_db_mismatch: bool,
    /// Typed lock signal for the frontend: `"locked"` when the config DB
    /// failed to decrypt (mirrors `config_db_mismatch`), omitted otherwise.
    /// Lets the UI branch on a typed field instead of regex-matching error text.
    #[serde(skip_serializing_if = "Option::is_none")]
    lock_state: Option<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    external_providers: Vec<ExternalProviderInfo>,
}

/// The `version` field of [`WhoamiResponse`]: the exact build version goes
/// only to callers that hold a live session. The login page calls
/// `/_/api/whoami` before any login (it needs `mode` and the provider list),
/// so anonymous callers must not be able to fingerprint the deployment.
fn build_version_for(session_valid: bool) -> Option<String> {
    session_valid.then(|| env!("CARGO_PKG_VERSION").to_string())
}

/// Same gate as [`build_version_for`] for the build timestamp (stamped by
/// `build.rs`). The UI shows it in the sidebar; it used to be a Vite `define`
/// baked into the public JS bundle, which dated the build for anyone.
fn build_time_for(session_valid: bool) -> Option<String> {
    session_valid.then(|| env!("DGP_BUILD_TIME").to_string())
}

/// `DGP_METRICS_BEARER_TOKEN`: when set, `/_/metrics` answers only to a
/// matching `Authorization: Bearer <token>` (the Prometheus `authorization:`
/// scrape setting) or to a live admin-GUI session (the dashboard). Unset —
/// the default — keeps the endpoint public for scrapers. Read once: the
/// token is deployment infrastructure, not hot-reloadable config.
fn metrics_bearer_token() -> Option<&'static str> {
    static TOKEN: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    TOKEN
        .get_or_init(|| {
            crate::config::process_env("DGP_METRICS_BEARER_TOKEN")
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
        })
        .as_deref()
}

/// The bearer token a request presents, if it presents one.
fn presented_bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
}

/// Constant-time check of the request's bearer token against `token`
/// (length-oblivious, see [`crate::security::secret_eq`]).
fn bearer_matches(headers: &HeaderMap, token: &str) -> bool {
    presented_bearer(headers)
        .is_some_and(|presented| crate::security::secret_eq(presented.as_bytes(), token.as_bytes()))
}

/// Middleware for `/_/metrics` — see `metrics_bearer_token`. A pass-through
/// when no token is configured.
pub async fn require_metrics_access(
    State(state): State<Arc<AdminState>>,
    headers: HeaderMap,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> impl IntoResponse {
    let Some(token) = metrics_bearer_token() else {
        return next.run(request).await.into_response();
    };
    let peer_ip = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ci| ci.0.ip());
    // A presented bearer is a machine credential: its failures count per
    // (address, bearer), so a stale scraper locks the bearer at its address,
    // never the sign-in of that address. No Authorization header = the
    // dashboard's session path, not counted.
    if presented_bearer(&headers).is_some() {
        let ip = rate_limiter::extract_client_ip_with_peer(&headers, peer_ip)
            .unwrap_or(IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED));
        let attempt = state.rate_limiter.begin(
            ip,
            &[rate_limiter::Scope::Fixed(
                rate_limiter::FixedKey::MetricsBearer,
            )],
        );
        // A refused bearer is refused whole: an operator-chosen token must not be tested during the lockout.
        if let Some((_, retry_after)) = attempt.refusal() {
            tracing::warn!(
                "SECURITY | event=metrics_brute_force_blocked | scope=bearer | ip={}",
                ip
            );
            return rate_limiter::Blocked {
                ip,
                failure_count: attempt.count(rate_limiter::ScopeKind::Fixed),
                retry_after,
            }
            .into_response();
        }
        let delay = attempt.delay();
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        if bearer_matches(&headers, token) {
            attempt.release();
            return next.run(request).await.into_response();
        }
        let failed = attempt.fail();
        if !failed.locked.is_empty() {
            tracing::warn!(
                "SECURITY | event=metrics_brute_force_lockout | scope=bearer | ip={} | attempts={}",
                ip,
                failed.count
            );
        }
    }
    let client_ip = rate_limiter::extract_client_ip_with_peer(&headers, peer_ip);
    // `admin_gui_session_ok` already requires a live entry (same `entry_valid`
    // check as `validate`), so one call is the whole test.
    let admin_session = extract_session_token(&state.sessions, &headers)
        .map(|t| admin_gui_session_ok(&state, &t, client_ip))
        .unwrap_or(false);
    if admin_session {
        return next.run(request).await.into_response();
    }
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, "Bearer realm=\"metrics\"")],
        "metrics require the configured bearer token or an admin session\n",
    )
        .into_response()
}

/// Map the config-DB lock flag to the typed `lock_state` whoami field.
fn lock_state_for(config_db_mismatch: bool) -> Option<&'static str> {
    if config_db_mismatch {
        Some("locked")
    } else {
        None
    }
}

#[derive(Serialize)]
pub struct ExternalProviderInfo {
    pub name: String,
    #[serde(rename = "type")]
    pub provider_type: String,
    pub display_name: String,
}

#[derive(Deserialize)]
pub struct LoginAsRequest {
    access_key_id: String,
    secret_access_key: String,
}

#[derive(Deserialize)]
pub struct ResolveIamIdentityRequest {
    access_key_id: String,
    secret_access_key: String,
}

/// Public IAM / legacy browser connect: session cookie + stored S3 creds (no full admin GUI).
#[derive(Deserialize)]
pub struct BrowserSessionConnectRequest {
    access_key_id: String,
    secret_access_key: String,
    endpoint: String,
    #[serde(default)]
    region: Option<String>,
    #[serde(default)]
    bucket: String,
}

/// Open-auth mode: `POST /api/admin/session/open-browser-connect` body.
#[derive(Deserialize)]
pub struct OpenBrowserConnectRequest {
    endpoint: String,
    #[serde(default)]
    region: Option<String>,
    #[serde(default)]
    bucket: String,
}

/// Error of a credential handler: a status (the admin error body with a
/// fixed message, which says nothing about which check failed), or a
/// lockout (429 with `Retry-After`, see [`crate::rate_limiter::Blocked`]).
pub enum AuthReject {
    Status(StatusCode),
    Blocked(crate::rate_limiter::Blocked),
    Refused(super::AdminError),
}

impl From<super::AdminError> for AuthReject {
    fn from(e: super::AdminError) -> Self {
        Self::Refused(e)
    }
}

impl From<StatusCode> for AuthReject {
    fn from(s: StatusCode) -> Self {
        Self::Status(s)
    }
}

impl From<crate::rate_limiter::Blocked> for AuthReject {
    fn from(b: crate::rate_limiter::Blocked) -> Self {
        Self::Blocked(b)
    }
}

impl IntoResponse for AuthReject {
    fn into_response(self) -> axum::response::Response {
        match self {
            Self::Status(s) => super::AdminError::status(s, "access denied").into_response(),
            Self::Blocked(b) => b.into_response(),
            Self::Refused(e) => e.into_response(),
        }
    }
}

/// Whether session cookies should include the `Secure` flag (HTTPS-only).
/// `explicit` is `DGP_SECURE_COOKIES` as a recognised boolean
/// ([`SessionStore::secure_cookies`]): it wins, true OR false. Unset,
/// this auto-detects TLS at our listener (YAML `advanced.tls.enabled` or
/// `DGP_TLS_ENABLED=true`, see [`crate::tls::listener_tls`]) OR a trusted
/// `X-Forwarded-Proto: https` from the front proxy (only from a trusted
/// proxy, [`rate_limiter::trusted_forwarded_header`]), so a TLS-terminated
/// front proxy yields a `Secure` cookie even when our listener is plain HTTP.
pub(super) fn secure_cookies_with(explicit: Option<bool>, headers: Option<&HeaderMap>) -> bool {
    if let Some(secure) = explicit {
        return secure;
    }
    let listener_tls = crate::tls::listener_tls();
    if listener_tls {
        return true;
    }
    let trusted =
        headers.and_then(|h| rate_limiter::trusted_forwarded_header(h, "x-forwarded-proto", None));
    if insecure_behind_tls_proxy(explicit, listener_tls, headers, trusted.is_some()) {
        static WARNED: std::sync::Once = std::sync::Once::new();
        WARNED.call_once(|| {
            tracing::warn!(
                "Session cookies are sent without the Secure flag, but a request arrived \
                 with X-Forwarded-Proto: https from a proxy that is not trusted. Behind a \
                 TLS proxy, set DGP_SECURE_COOKIES=true, or set DGP_TRUST_PROXY_HEADERS=true \
                 and DGP_TRUSTED_PROXY_CIDRS to the networks of the proxy."
            )
        });
    }
    trusted.is_some_and(is_https)
}

fn is_https(proto: &str) -> bool {
    proto.trim().eq_ignore_ascii_case("https")
}

/// Pure (SEC F-04): the cookie decision gave no `Secure` flag, yet the
/// request probably came through a TLS proxy: `X-Forwarded-Proto: https`
/// arrived, but from a proxy that is not trusted (`trusted`: the header
/// passed [`rate_limiter::trusted_forwarded_header`]). The proxy only
/// warns: a default of `Secure` would end the session of plain-HTTP dev.
pub(super) fn insecure_behind_tls_proxy(
    explicit: Option<bool>,
    listener_tls: bool,
    headers: Option<&HeaderMap>,
    trusted: bool,
) -> bool {
    explicit.is_none()
        && !listener_tls
        && !trusted
        && headers
            .and_then(|h| h.get("x-forwarded-proto"))
            .and_then(|v| v.to_str().ok())
            .is_some_and(is_https)
}

/// Remove the caller's previous session, if any. Called at every
/// session-minting boundary so an XSS-leaked cookie from before
/// "log out + log in" can't outlive the rotation.
pub(super) fn drop_prior_session(state: &AdminState, headers: &HeaderMap) {
    if let Some(prior) = extract_session_token(&state.sessions, headers) {
        state.sessions.remove(&prior);
    }
}

/// THE single session-mint constructor. Owns the load-bearing order — drop the
/// prior cookie BEFORE creating the new one (XSS-rotation defense) — so a new
/// mint path physically cannot forget it. All session-minting routes go through
/// here; setting S3 creds stays at the call site (it varies per path).
///
/// It also writes the audit entry for the successful login, so no login path
/// can mint a session without leaving a trace (issue #92: bootstrap and
/// login-as logins were not audited, only `login_failed`). `user_name` is the
/// display name of the identity that logged in (`""` when there is none).
pub(super) fn mint_session(
    state: &AdminState,
    headers: &HeaderMap,
    connect_info: Option<&ConnectInfo<SocketAddr>>,
    auth_method: AuthMethod,
    kind: SessionKind,
    user_name: &str,
) -> Result<String, super::AdminError> {
    let client_ip = request_client_ip(headers, connect_info);
    mint_session_at(state, headers, client_ip, auth_method, kind, user_name)
}

/// [`mint_session`] for a client address the caller already has.
fn mint_session_at(
    state: &AdminState,
    headers: &HeaderMap,
    client_ip: Option<IpAddr>,
    auth_method: AuthMethod,
    kind: SessionKind,
    user_name: &str,
) -> Result<String, super::AdminError> {
    drop_prior_session(state, headers);
    let (action, user, target) = login_audit_fields(&auth_method, user_name);
    let token = state
        .sessions
        .try_create_session(client_ip, auth_method, kind)
        .map_err(|_| sessions_full())?;
    // Valid credentials bound an admin GUI session: a record. Any other
    // browser session (a lift) is traffic.
    if session_is_record(kind) {
        audit_log(action, &user, &target, headers);
    } else {
        audit_log_traffic(action, &user, &target, headers);
    }
    Ok(token)
}

/// 503 `sessions_full`: the store holds the most sessions it keeps; nobody else is signed out.
fn sessions_full() -> super::AdminError {
    super::AdminError::unavailable_coded(
        "sessions_full",
        "The proxy has the largest number of open sessions that it keeps, so you were not \
         signed in. Try again when other users sign out or their sessions end.",
    )
}

/// Pure: does a login that creates a session of `kind` write a record?
pub(super) fn session_is_record(kind: SessionKind) -> bool {
    match kind {
        SessionKind::AdminGui => true,
        SessionKind::S3BrowserLift => false,
    }
}

/// Pure: does a bulk object route of `session` write a record? Only an admin
/// GUI session does; an IAM user or an open-access session is traffic.
pub(crate) fn bulk_is_record(session: &BulkSession) -> bool {
    match session {
        BulkSession::AdminGui { .. } => true,
        BulkSession::IamUser { .. } | BulkSession::Open => false,
    }
}

/// Audit `(action, user, target)` for a successful login. Pure; unit-tested.
/// Action names that existed before this helper (`external_login`,
/// `browser_session_connect`, `open_browser_connect`) are kept so log
/// pipelines that match on them keep working.
pub(super) fn login_audit_fields(
    method: &AuthMethod,
    user_name: &str,
) -> (&'static str, String, String) {
    match method {
        AuthMethod::Bootstrap => ("login", "bootstrap".into(), "bootstrap".into()),
        AuthMethod::IamLoginAs { user } => (
            "login_as",
            user_name.into(),
            user.access_key_id().to_string(),
        ),
        AuthMethod::IamBrowserLift { user } => (
            "browser_session_connect",
            user_name.into(),
            user.access_key_id().to_string(),
        ),
        AuthMethod::OpenLift => ("open_browser_connect", "open".into(), "anonymous".into()),
        AuthMethod::External { provider_name, .. } => {
            ("external_login", user_name.into(), provider_name.clone())
        }
    }
}

/// Test-only shim: equivalent to [`session_cookie_with_headers`] with
/// no request headers. Kept so the `session_cookie_is_samesite_strict_*`
/// unit tests can build a cookie without an axum `HeaderMap`. The
/// cookie-shape contract (SameSite=Strict, HttpOnly, Path=/, Max-Age)
/// is documented on the production builder below.
#[cfg(test)]
pub(super) fn session_cookie(token: &str, ttl: std::time::Duration) -> String {
    format_session_cookie(token, ttl, secure_cookies_with(None, None))
}

/// Format a session cookie for setting a login token. This is the
/// production code path; the `#[cfg(test)]` [`session_cookie`] above
/// is a no-headers shim.
///
/// Max-Age matches the session store's TTL.
///
/// `SameSite=Strict` (not Lax) — Strict blocks cross-site top-level
/// GET navigations from carrying the cookie, which is the safe choice
/// for a session that authorises both the admin GUI and S3-credential
/// minting. The OAuth callback redirect from an external IdP is the
/// one cross-site GET we actually do, and it works fine: the response
/// is what *sets* the cookie (no read needed) and the subsequent
/// same-origin redirect to `/_/admin` reads it back under Strict.
///
/// One UX trade: bookmark-loaded `https://proxy/_/admin` may need a
/// reload after login since the first hit doesn't carry the cookie.
/// We judge the CSRF surface reduction worth it for a public-internet
/// deployment.
///
/// Consults `headers` so a `Secure` flag fires when the front proxy
/// reports `X-Forwarded-Proto: https` even though our listener is
/// plain HTTP. Pass `Some(req_headers)` from every login handler.
pub(super) fn session_cookie_with_headers(
    sessions: &SessionStore,
    token: &str,
    headers: Option<&HeaderMap>,
) -> String {
    let secure = secure_cookies_with(sessions.secure_cookies(), headers);
    format_session_cookie(token, sessions.ttl(), secure)
}

/// The session cookie on plain HTTP.
const SESSION_COOKIE: &str = "dgp_session";
/// The session cookie where it is `Secure`. The `__Host-` prefix makes a
/// browser refuse the cookie unless it is `Secure`, has `Path=/` and has no
/// `Domain`, and refuse a sibling origin's attempt to set or overwrite it
/// from a plain-HTTP page or a subdomain. A `Secure` cookie cannot exist on
/// plain HTTP, so there the old name stays.
const SESSION_COOKIE_HOST: &str = "__Host-dgp_session";

/// Pure: the cookie name for a deployment that sets (or does not set) the
/// `Secure` flag.
fn session_cookie_name(secure: bool) -> &'static str {
    if secure {
        SESSION_COOKIE_HOST
    } else {
        SESSION_COOKIE
    }
}

fn format_session_cookie(token: &str, ttl: std::time::Duration, secure: bool) -> String {
    let max_age = ttl.as_secs();
    let flag = if secure { "; Secure" } else { "" };
    format!(
        "{}={}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}{}",
        session_cookie_name(secure),
        token,
        max_age,
        flag
    )
}

/// Auto-populate S3 credentials in a session so "login IS connect".
/// Reads the backend region from config and creates an S3SessionCredentials
/// with the provided access key/secret pair.
pub(super) async fn auto_populate_s3_creds(
    state: &AdminState,
    token: &str,
    access_key_id: String,
    secret_access_key: String,
) {
    let config = state.config.read().await;
    let region = config
        .default_backend_region()
        .unwrap_or_else(|| "us-east-1".to_string());
    state.sessions.set_s3_creds(
        token,
        S3SessionCredentials {
            endpoint: String::new(),
            region,
            bucket: String::new(),
            access_key_id,
            secret_access_key,
        },
    );
}

/// The cookies that clear the login token: both names, so a browser that
/// holds the old-name cookie (set before the deploy, or on plain HTTP) is
/// cleared too. `__Host-` always carries `Secure`, as the prefix demands;
/// a browser on plain HTTP ignores it.
pub(super) fn session_cookie_clears(sessions: &SessionStore, headers: &HeaderMap) -> Vec<String> {
    let secure = secure_cookies_with(sessions.secure_cookies(), Some(headers));
    let plain = format!(
        "{SESSION_COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0{}",
        if secure { "; Secure" } else { "" }
    );
    let host =
        format!("{SESSION_COOKIE_HOST}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0; Secure");
    vec![plain, host]
}

/// Pure: the session token of a `Cookie` header value list, for a request
/// where the cookie is (`secure`) or is not `Secure`. On a `Secure` request
/// only the `__Host-` cookie counts: a plain-named one could come from a
/// sibling origin or subdomain, which is what the prefix closes, and every
/// session from before the rename ended at the restart (sessions live in
/// memory). Without `Secure` the `__Host-` cookie still wins over the
/// plain-named one.
fn session_token_from_cookies<'a>(
    cookies: impl Iterator<Item = &'a str>,
    secure: bool,
) -> Option<String> {
    let (mut host, mut plain) = (None, None);
    for pair in cookies.flat_map(|line| line.split(';')) {
        let pair = pair.trim();
        if let Some(v) = pair.strip_prefix("__Host-dgp_session=") {
            host.get_or_insert(v);
        } else if let Some(v) = pair.strip_prefix("dgp_session=") {
            plain.get_or_insert(v);
        }
    }
    let plain = if secure { None } else { plain };
    host.or(plain).map(str::to_string)
}

/// Extract the session token from the `Cookie` headers
/// ([`session_token_from_cookies`]). `Secure` is judged for THIS request,
/// as it is when the cookie is minted.
pub(super) fn extract_session_token(
    sessions: &SessionStore,
    headers: &HeaderMap,
) -> Option<String> {
    session_token_from_cookies(
        headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok()),
        secure_cookies_with(sessions.secure_cookies(), Some(headers)),
    )
}

fn request_client_ip(
    headers: &HeaderMap,
    connect_info: Option<&ConnectInfo<SocketAddr>>,
) -> Option<IpAddr> {
    rate_limiter::extract_client_ip_with_peer(headers, connect_info.map(|ci| ci.0.ip()))
}

/// POST /api/admin/login — verify password, set session cookie.
pub async fn login(
    State(state): State<Arc<AdminState>>,
    crate::api::admin::extract::PeerInfo(connect_info): crate::api::admin::extract::PeerInfo,
    req_headers: HeaderMap,
    AdminJson(body): AdminJson<LoginRequest>,
) -> impl IntoResponse {
    // Brute-force protection: per-IP cap (catches single-host noise)
    // PLUS per-account cap (catches distributed credential stuffing
    // against the bootstrap password — a botnet rotating IPs across
    // a /16 can chew the per-IP budget freely without this).
    let guard = match crate::rate_limiter::RateLimitGuard::enter_with_account(
        &state.rate_limiter,
        &req_headers,
        connect_info.as_ref().map(|ci| ci.0.ip()),
        "bootstrap",
        true,
        "admin",
    )
    .await
    {
        Ok(g) => g,
        Err(blocked) => return blocked.into_response(),
    };

    let hash = state.password_hash.read().clone();
    let valid = match bcrypt::verify(&body.password, &hash) {
        Ok(v) => v,
        Err(e) => {
            tracing::error!("bcrypt verify failed (corrupted hash?): {}", e);
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                HeaderMap::new(),
                Json(LoginResponse { ok: false }),
            )
                .into_response();
        }
    };

    if !valid {
        guard.record_failure();
        tracing::warn!("Failed login attempt from {}", guard.ip());
        audit_log_traffic("login_failed", "", "bootstrap", &req_headers);
        return (
            StatusCode::UNAUTHORIZED,
            HeaderMap::new(),
            Json(LoginResponse { ok: false }),
        )
            .into_response();
    }

    // The bootstrap password is proven: clear its account count.
    guard.record_proven();
    // Rotate the session: drop any pre-login cookie so an XSS-leaked
    // earlier token can't outlive the password re-entry.
    let token = mint_session(
        &state,
        &req_headers,
        connect_info.as_ref(),
        AuthMethod::Bootstrap,
        SessionKind::AdminGui,
        "",
    );
    let token = match token {
        Ok(token) => token,
        Err(e) => return e.into_response(),
    };

    // Auto-populate S3 credentials from config so "login IS connect".
    // The legacy access_key_id/secret_access_key are the proxy's own auth
    // credentials, but only while the S3 API accepts them: with IAM users
    // (declarative ones, or a DB without `legacy-admin`) the pair is refused,
    // and a browser signing with it would fail every request.
    {
        let config = state.config.read().await;
        let iam = state.iam_state.load();
        let pair = config
            .access_key_id
            .clone()
            .zip(config.secret_access_key.clone());
        // The pair is offered only if the S3 API would accept it, and that
        // is judged against the IAM index only through the gate.
        let creds = match state.credential_view(&iam) {
            Ok(view) => login_s3_creds(pair, view),
            Err(_) => LoginS3Creds::None,
        };
        let region = config
            .default_backend_region()
            .unwrap_or_else(|| "us-east-1".to_string());
        drop(config);
        if let LoginS3Creds::Pair(ak, sk) = creds {
            auto_populate_s3_creds(&state, &token, ak, sk).await;
        } else if creds == LoginS3Creds::Anonymous {
            // Open-access deployments: no proxy SigV4 keys. Without session S3 creds,
            // a hard refresh clears the in-memory SDK and the file browser stops listing
            // (PUT/GET would fail). Mirror `open_browser_connect` anonymous pair.
            state.sessions.set_s3_creds(
                &token,
                S3SessionCredentials::anonymous(String::new(), region, String::new()),
            );
        }
    }

    let mut headers = HeaderMap::new();
    headers.insert(
        header::SET_COOKIE,
        session_cookie_with_headers(&state.sessions, &token, Some(&req_headers))
            .parse()
            .unwrap(),
    );

    (StatusCode::OK, headers, Json(LoginResponse { ok: true })).into_response()
}

/// POST /api/admin/logout — clear session.
pub async fn logout(State(state): State<Arc<AdminState>>, headers: HeaderMap) -> impl IntoResponse {
    if let Some(token) = extract_session_token(&state.sessions, &headers) {
        state.sessions.remove(&token);
    }

    let mut resp_headers = HeaderMap::new();
    for clear in session_cookie_clears(&state.sessions, &headers) {
        resp_headers.append(header::SET_COOKIE, clear.parse().unwrap());
    }

    (
        StatusCode::OK,
        resp_headers,
        Json(LoginResponse { ok: true }),
    )
}

/// GET /api/admin/session — whether the session is live and its user can still act (same rule as the bulk actions).
pub async fn check_session(
    State(state): State<Arc<AdminState>>,
    crate::api::admin::extract::PeerInfo(connect_info): crate::api::admin::extract::PeerInfo,
    headers: HeaderMap,
) -> impl IntoResponse {
    let client_ip = request_client_ip(&headers, connect_info.as_ref());
    let token = extract_session_token(&state.sessions, &headers);
    let valid = token
        .as_ref()
        .is_some_and(|t| session_standing(&state, t, client_ip).may_act());
    let admin_gui = token
        .as_ref()
        .filter(|_| valid)
        .map(|t| admin_gui_session_ok(&state, t, client_ip))
        .unwrap_or(false);

    Json(SessionResponse { valid, admin_gui })
}

/// What a session may do now: THE rule of `require_bulk_session`, `bucket_view_session` and `GET /session`.
enum SessionStanding {
    /// A live admin session of an enabled admin (`admin_bulk_session`).
    Admin(BulkSession, AuthMethod),
    /// A live session that the bulk actions accept (`non_admin_bulk_session`), with its audit actor.
    Acting(BulkSession, String),
    /// A live non-admin session while the IAM database is unconfirmed: its user's rights are unknown.
    Unconfirmed,
    /// An unknown, lapsed or revoked session, or one whose principal may no longer act.
    Refused,
}

impl SessionStanding {
    /// `GET /session` answer; `Unconfirmed` counts as live, so a sync delay signs nobody out (actions still refuse).
    fn may_act(&self) -> bool {
        !matches!(self, SessionStanding::Refused)
    }
}

/// The [`SessionStanding`] of `token`, judged against the live IAM index through the gate.
fn session_standing(state: &AdminState, token: &str, client_ip: Option<IpAddr>) -> SessionStanding {
    if !state.sessions.validate(token, client_ip) {
        return SessionStanding::Refused;
    }
    if let Some((session, method)) = admin_bulk_session(state, token, client_ip) {
        return SessionStanding::Admin(session, method);
    }
    let iam = state.iam_state.load();
    let Ok(view) = state.credential_view(&iam) else {
        return SessionStanding::Unconfirmed;
    };
    match non_admin_bulk_session(
        state.sessions.auth_method(token, client_ip),
        view,
        client_ip,
    ) {
        Some((session, actor)) => SessionStanding::Acting(session, actor),
        None => SessionStanding::Refused,
    }
}

/// The S3 keys a password sign-in hands the file browser.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LoginS3Creds {
    /// The bootstrap pair, when the S3 API accepts it.
    Pair(String, String),
    /// Open access: anonymous keys.
    Anonymous,
    /// None: the browser asks for keys (or no key works: deny-all).
    None,
}

/// Decided from the IAM state, never from "the config has no pair": in
/// deny-all there is no pair either, and anonymous keys would only fail.
pub(crate) fn login_s3_creds(pair: Option<(String, String)>, iam: &IamState) -> LoginS3Creds {
    match pair.filter(|(ak, sk)| iam.accepts_credentials(ak, sk)) {
        Some((ak, sk)) => LoginS3Creds::Pair(ak, sk),
        None if matches!(iam, IamState::Disabled) => LoginS3Creds::Anonymous,
        None => LoginS3Creds::None,
    }
}

/// The whoami `mode`: how a client signs in now. `deny_all`:
/// no IAM user, no bootstrap pair, no `authentication: none` — S3 refuses
/// every request, and only the admin password signs in (to create a user).
pub(crate) fn whoami_mode(state: &IamState) -> &'static str {
    match state {
        IamState::Disabled => "open",
        IamState::Legacy(_) => "bootstrap",
        IamState::Iam(index) if index.is_empty() => "deny_all",
        IamState::Iam(_) => "iam",
    }
}

/// GET /api/whoami — returns current auth mode and (if session exists) the logged-in user.
pub async fn whoami(
    State(state): State<Arc<AdminState>>,
    crate::api::admin::extract::PeerInfo(connect_info): crate::api::admin::extract::PeerInfo,
    headers: HeaderMap,
) -> Json<WhoamiResponse> {
    let mode = whoami_mode(&state.iam_state.load());

    let client_ip = request_client_ip(&headers, connect_info.as_ref());
    // One session lookup answers both questions: is there a live session
    // (any kind — admin GUI, S3-browser lift, open-mode lift — may learn the
    // version; an anonymous caller may not), and who is it.
    let session = extract_session_token(&state.sessions, &headers)
        .and_then(|t| state.sessions.auth_method(&t, client_ip));
    let session_valid = session.is_some();
    let auth_method = session.as_ref().map(auth_method_label);
    let user = match session {
        Some(method) => session_user_info(&state, method, client_ip).await,
        None => None,
    };

    // Include enabled external auth providers so the login page can show OAuth buttons.
    let external_providers = if let Some(ref ext_auth) = state.external_auth {
        if let Some(ref config_db) = state.config_db {
            let db = config_db.lock().await;
            db.load_auth_providers()
                .unwrap_or_default()
                .into_iter()
                // Only a provider that can sign in is offered.
                .filter(|p| crate::iam::external_auth::SignInSpec::from_row(p).is_ok())
                .map(|p| ExternalProviderInfo {
                    name: p.name.into(),
                    provider_type: p.provider_type,
                    display_name: p
                        .display_name
                        .unwrap_or_else(|| "External Login".to_string()),
                })
                .collect()
        } else {
            let _ = ext_auth; // suppress unused warning
            vec![]
        }
    } else {
        vec![]
    };

    Json(WhoamiResponse {
        mode: mode.into(),
        version: build_version_for(session_valid),
        build_time: build_time_for(session_valid),
        user,
        auth_method,
        config_db_mismatch: state.config_db_mismatch,
        lock_state: lock_state_for(state.config_db_mismatch),
        external_providers,
    })
}

/// POST /api/iam/identity — verify IAM S3 credentials and return the same
/// effective user permissions the SigV4 request path uses.
///
/// This does not create a session cookie (unlike [`browser_session_connect`],
/// which mints a **S3BrowserLift** cookie for hard-refresh credential restore).
pub async fn resolve_iam_identity(
    State(state): State<Arc<AdminState>>,
    crate::api::admin::extract::PeerInfo(connect_info): crate::api::admin::extract::PeerInfo,
    req_headers: HeaderMap,
    AdminJson(body): AdminJson<ResolveIamIdentityRequest>,
) -> Result<Json<WhoamiResponse>, AuthReject> {
    let guard = crate::rate_limiter::RateLimitGuard::enter(
        &state.rate_limiter,
        &req_headers,
        connect_info.as_ref().map(|ci| ci.0.ip()),
        "resolve_iam_identity",
    )
    .await?;

    let iam_state = state.iam_state.load();
    let iam_view = state
        .credential_view(&iam_state)
        .map_err(|_| users_not_loaded())?;
    let Some(user) = (match iam_view {
        IamState::Iam(index) => index.get(&body.access_key_id).cloned(),
        _ => None,
    }) else {
        guard.record_failure();
        return Err(StatusCode::FORBIDDEN.into());
    };

    if !iam_user_secret_valid(&guard, &user, &body.secret_access_key) {
        guard.record_failure();
        return Err(StatusCode::FORBIDDEN.into());
    }

    // A per-IP guard has no account to clear; the IP count stays (B2).
    drop(guard);

    let client_ip = request_client_ip(&req_headers, connect_info.as_ref());
    let is_admin = user.is_admin(client_ip);
    Ok(Json(WhoamiResponse {
        mode: "iam".into(),
        // The IAM credentials were verified just above — an authenticated caller.
        version: build_version_for(true),
        build_time: build_time_for(true),
        user: Some(WhoamiUserInfo {
            name: user.name,
            access_key_id: user.access_key_id,
            is_admin,
            enabled: user.enabled,
            permissions: user.permissions,
        }),
        auth_method: Some("iam"),
        config_db_mismatch: state.config_db_mismatch,
        lock_state: lock_state_for(state.config_db_mismatch),
        external_providers: vec![],
    }))
}

/// The `auth_method` wire value of [`WhoamiResponse`] for a session.
pub(crate) fn auth_method_label(method: &crate::session::AuthMethod) -> &'static str {
    use crate::session::AuthMethod;
    match method {
        AuthMethod::Bootstrap => "bootstrap",
        AuthMethod::IamLoginAs { .. } => "iam",
        AuthMethod::IamBrowserLift { .. } => "iam_browser",
        AuthMethod::OpenLift => "open",
        AuthMethod::External { .. } => "external",
    }
}

/// User info for a live session's auth method (`None` for an open-mode lift,
/// which has no user).
async fn session_user_info(
    state: &AdminState,
    auth_method: crate::session::AuthMethod,
    client_ip: Option<IpAddr>,
) -> Option<WhoamiUserInfo> {
    match auth_method {
        crate::session::AuthMethod::OpenLift => None,
        crate::session::AuthMethod::Bootstrap => Some(WhoamiUserInfo {
            name: "admin".into(),
            access_key_id: "bootstrap".into(),
            is_admin: true,
            enabled: true,
            permissions: vec![crate::iam::Permission {
                id: 0,
                effect: "Allow".into(),
                actions: vec!["*".into()],
                resources: vec!["*".into()],
                conditions: None,
            }],
        }),
        method @ (crate::session::AuthMethod::IamLoginAs { .. }
        | crate::session::AuthMethod::IamBrowserLift { .. }) => {
            let user = resolve_session_user(state, &method)?;
            let is_admin = user.enabled && user.is_admin(client_ip);
            Some(WhoamiUserInfo {
                name: user.name,
                access_key_id: user.access_key_id,
                is_admin,
                enabled: user.enabled,
                permissions: user.permissions,
            })
        }
        method @ crate::session::AuthMethod::External { .. } => {
            let effective = resolve_session_user(state, &method)?;
            let db = state.config_db.as_ref()?.lock().await;
            // For external users, prefer external identity email > user name
            let display_name = db
                .get_external_identities_for_user(effective.id)
                .ok()
                .and_then(|ids| ids.into_iter().next())
                .and_then(|ext| ext.email.or(ext.display_name))
                .unwrap_or(effective.name.clone());
            drop(db);
            let is_admin = effective.enabled && effective.is_admin(client_ip);
            Some(WhoamiUserInfo {
                name: display_name,
                access_key_id: effective.access_key_id,
                is_admin,
                enabled: effective.enabled,
                permissions: effective.permissions,
            })
        }
    }
}

/// The session's user in the published index (effective permissions); `None` when the reference no longer resolves.
fn resolve_session_user(state: &AdminState, method: &AuthMethod) -> Option<IamUser> {
    let iam_state = state.iam_state.load();
    match state.credential_view(&iam_state).ok()? {
        IamState::Iam(index) => method.user_in(index).cloned(),
        _ => None,
    }
}

/// POST /api/admin/login-as — create admin session for an IAM user with admin permissions.
/// Requires both access_key_id AND secret_access_key for authentication.
pub async fn login_as(
    State(state): State<Arc<AdminState>>,
    crate::api::admin::extract::PeerInfo(connect_info): crate::api::admin::extract::PeerInfo,
    req_headers: HeaderMap,
    AdminJson(body): AdminJson<LoginAsRequest>,
) -> Result<impl IntoResponse, AuthReject> {
    // Per-IP + per-account brute-force gate. Without the per-account
    // bucket, a botnet rotating IPs could target a specific admin's
    // access_key_id without any rate limit. The account dimension is
    // the AKID being attempted.
    let iam_state = state.iam_state.load();
    let iam_view = state
        .credential_view(&iam_state)
        .map_err(|_| users_not_loaded())?;
    let known =
        matches!(iam_view, IamState::Iam(index) if index.get(&body.access_key_id).is_some());
    let guard = crate::rate_limiter::RateLimitGuard::enter_with_account(
        &state.rate_limiter,
        &req_headers,
        connect_info.as_ref().map(|ci| ci.0.ip()),
        &body.access_key_id,
        known,
        "login_as",
    )
    .await?;

    let user = match iam_view {
        IamState::Iam(index) => index.get(&body.access_key_id),
        _ => None,
    };

    let user = match user {
        Some(u) => u,
        None => {
            guard.record_failure();
            // Never the attempted value itself: it may be a pasted secret.
            let label = crate::security::unknown_access_key_label(&body.access_key_id);
            tracing::warn!(
                "Failed login-as attempt from {} (unknown access key, {label})",
                guard.ip()
            );
            audit_log_traffic("login_failed", "", &label, &req_headers);
            return Err(StatusCode::FORBIDDEN.into());
        }
    };

    if !iam_user_secret_valid(&guard, user, &body.secret_access_key) {
        guard.record_failure();
        tracing::warn!(
            "Failed login-as attempt from {} (secret mismatch or disabled '{}')",
            guard.ip(),
            body.access_key_id
        );
        audit_log_traffic("login_failed", "", &body.access_key_id, &req_headers);
        return Err(StatusCode::FORBIDDEN.into());
    }

    // The same rule that mints the OAuth session kind and gates every admin
    // request afterwards.
    let IamState::Iam(index) = iam_view else {
        return Err(StatusCode::FORBIDDEN.into());
    };
    let Ok(published) = index.user_by_key_and_secret(&body.access_key_id, &body.secret_access_key)
    else {
        return Err(StatusCode::FORBIDDEN.into());
    };
    let auth_method = AuthMethod::IamLoginAs {
        user: crate::iam::user_ref::KeyedRef::of(&published),
    };
    let client_ip = request_client_ip(&req_headers, connect_info.as_ref());
    if !session_principal_is_admin(&auth_method, iam_view, client_ip) {
        return Err(StatusCode::FORBIDDEN.into());
    }

    // The access key's secret is proven: clear its account count.
    guard.record_proven();

    // Rotate the session: drop any pre-login cookie so an XSS-leaked
    // earlier token can't outlive the credential re-entry.
    let token = mint_session(
        &state,
        &req_headers,
        connect_info.as_ref(),
        auth_method,
        SessionKind::AdminGui,
        &user.name,
    )?;

    // Auto-populate S3 credentials from the IAM login so "login IS connect"
    auto_populate_s3_creds(
        &state,
        &token,
        body.access_key_id.clone(),
        body.secret_access_key.clone(),
    )
    .await;

    tracing::info!(
        "Admin session created via login-as for '{}' ({})",
        user.name,
        user.access_key_id
    );

    Ok((
        StatusCode::OK,
        [(
            header::SET_COOKIE,
            session_cookie_with_headers(&state.sessions, &token, Some(&req_headers)),
        )],
        Json(LoginResponse { ok: true }),
    ))
}

/// POST /api/admin/session/browser-connect — verify S3 credentials and create a
/// **S3BrowserLift** session (cookie + stored S3 creds). Does not grant admin GUI APIs.
///
/// Used by the embedded browser for non-admin IAM users so hard refresh can restore creds.
/// IAM admins should continue to use `login-as` + `PUT session/s3-credentials`.
pub async fn browser_session_connect(
    State(state): State<Arc<AdminState>>,
    crate::api::admin::extract::PeerInfo(connect_info): crate::api::admin::extract::PeerInfo,
    req_headers: HeaderMap,
    AdminJson(body): AdminJson<BrowserSessionConnectRequest>,
) -> Result<impl IntoResponse, AuthReject> {
    let guard = crate::rate_limiter::RateLimitGuard::enter(
        &state.rate_limiter,
        &req_headers,
        connect_info.as_ref().map(|ci| ci.0.ip()),
        "browser_session_connect",
    )
    .await?;

    let iam_state = state.iam_state.load();
    let access_key_id = body.access_key_id.trim();
    let secret_access_key = body.secret_access_key.as_str();
    let iam_view = state
        .credential_view(&iam_state)
        .map_err(|_| users_not_loaded())?;

    // IAM multi-user only: legacy/bootstrap use the password connect path; open mode is separate.
    let IamState::Iam(index) = iam_view else {
        guard.record_failure();
        audit_log_traffic(
            "browser_session_connect_denied",
            "",
            "non_iam_mode",
            &req_headers,
        );
        return Err(StatusCode::FORBIDDEN.into());
    };

    let Some(user) = index.get(access_key_id) else {
        guard.record_failure();
        let label = crate::security::unknown_access_key_label(access_key_id);
        tracing::warn!(
            "Failed browser-session-connect from {} (unknown access key, {label})",
            guard.ip()
        );
        audit_log_traffic("login_failed", "", &label, &req_headers);
        return Err(StatusCode::FORBIDDEN.into());
    };

    if !iam_user_secret_valid(&guard, user, secret_access_key) {
        guard.record_failure();
        tracing::warn!(
            "Failed browser-session-connect from {} (secret mismatch or disabled '{}')",
            guard.ip(),
            access_key_id
        );
        audit_log_traffic("login_failed", "", access_key_id, &req_headers);
        return Err(StatusCode::FORBIDDEN.into());
    }

    // A per-IP guard has no account to clear; the IP count stays (B2).
    let Ok(published) = index.user_by_key_and_secret(access_key_id, secret_access_key) else {
        return Err(StatusCode::FORBIDDEN.into());
    };
    let lift_ref = crate::iam::user_ref::KeyedRef::of(&published);
    let ak = user.access_key_id.clone();
    let ak_for_log = ak.clone();

    let region = {
        let cfg = state.config.read().await;
        let from_backend = cfg.default_backend_region();
        drop(cfg);
        body.region
            .filter(|r| !r.is_empty())
            .or(from_backend)
            .unwrap_or_else(|| "us-east-1".to_string())
    };

    // Rotate the session: drop any pre-login cookie so an XSS-leaked
    // earlier token can't outlive the credential re-entry.
    let token = mint_session(
        &state,
        &req_headers,
        connect_info.as_ref(),
        AuthMethod::IamBrowserLift { user: lift_ref },
        SessionKind::S3BrowserLift,
        &user.name,
    )?;

    state.sessions.set_s3_creds(
        &token,
        S3SessionCredentials {
            endpoint: body.endpoint,
            region,
            bucket: body.bucket,
            access_key_id: ak,
            secret_access_key: body.secret_access_key,
        },
    );

    tracing::info!(
        "S3 browser-lift session created for access key '{}' from {}",
        ak_for_log,
        guard.ip()
    );

    Ok((
        StatusCode::OK,
        [(
            header::SET_COOKIE,
            session_cookie_with_headers(&state.sessions, &token, Some(&req_headers)),
        )],
        Json(LoginResponse { ok: true }),
    ))
}

/// POST /api/admin/session/open-browser-connect — `authentication: none` only.
/// Mints **S3BrowserLift** + anonymous S3 creds so open-mode UI survives hard refresh.
pub async fn open_browser_connect(
    State(state): State<Arc<AdminState>>,
    crate::api::admin::extract::PeerInfo(connect_info): crate::api::admin::extract::PeerInfo,
    req_headers: HeaderMap,
    AdminJson(body): AdminJson<OpenBrowserConnectRequest>,
) -> Result<impl IntoResponse, AuthReject> {
    let guard = crate::rate_limiter::RateLimitGuard::enter(
        &state.rate_limiter,
        &req_headers,
        connect_info.as_ref().map(|ci| ci.0.ip()),
        "open_browser_connect",
    )
    .await?;

    let iam_state = state.iam_state.load();
    if !matches!(&**iam_state, IamState::Disabled) {
        guard.record_failure();
        audit_log_traffic(
            "open_browser_connect_denied",
            "",
            "auth_required",
            &req_headers,
        );
        return Err(StatusCode::FORBIDDEN.into());
    }

    // A per-IP guard has no account to clear; the IP count stays (B2).
    drop(guard);

    let region = {
        let cfg = state.config.read().await;
        let from_backend = cfg.default_backend_region();
        drop(cfg);
        body.region
            .filter(|r| !r.is_empty())
            .or(from_backend)
            .unwrap_or_else(|| "us-east-1".to_string())
    };

    // Rotate the session: drop any pre-login cookie so an XSS-leaked
    // earlier token can't outlive the new bind.
    let token = mint_session(
        &state,
        &req_headers,
        connect_info.as_ref(),
        AuthMethod::OpenLift,
        SessionKind::S3BrowserLift,
        "",
    )?;

    state.sessions.set_s3_creds(
        &token,
        S3SessionCredentials::anonymous(body.endpoint, region, body.bucket),
    );

    Ok((
        StatusCode::OK,
        [(
            header::SET_COOKIE,
            session_cookie_with_headers(&state.sessions, &token, Some(&req_headers)),
        )],
        Json(LoginResponse { ok: true }),
    ))
}

/// 401 `{"error": "unauthorized"}`: no live session; the UI signs in again.
fn unauthorized() -> AdminError {
    AdminError::status(StatusCode::UNAUTHORIZED, "sign in to use the admin API")
}

/// The refusal of a live session that may not use an admin route: while the IAM database is
/// unconfirmed, 503 `users_not_loaded` for every session (no right is known, so no 403 is final);
/// else an admin session whose user is no longer an enabled admin gets `not_admin`, any other
/// session `admin_session_required`.
fn admin_route_refusal(state: &AdminState, token: &str, client_ip: Option<IpAddr>) -> AdminError {
    let iam = state.iam_state.load();
    let Ok(view) = state.credential_view(&iam) else {
        return users_not_loaded();
    };
    let Some(method) = state.sessions.admin_gui_auth_method(token, client_ip) else {
        return admin_session_required();
    };
    if admin_standing(&method, view, client_ip) == AdminStanding::OtherAddressesOnly {
        admin_address_not_allowed()
    } else {
        not_admin()
    }
}

/// 503 `users_not_loaded`: no sync confirmed the IAM database yet, so no IAM user is judged.
fn users_not_loaded() -> AdminError {
    AdminError::unavailable_coded(
        "users_not_loaded",
        "The proxy is still loading its users. Try again in a moment.",
    )
}

/// 403 `{"error": "not_admin"}`: an admin session whose user was demoted or disabled.
fn not_admin() -> AdminError {
    AdminError::coded(
        "not_admin",
        StatusCode::FORBIDDEN,
        "Your account is no longer an administrator.",
    )
}

/// 403 `{"error": "admin_address_not_allowed"}`: an admin whose rule holds
/// for other client addresses only.
fn admin_address_not_allowed() -> AdminError {
    AdminError::coded(
        "admin_address_not_allowed",
        StatusCode::FORBIDDEN,
        "Your account can use the admin pages only from other network addresses.",
    )
}

/// 403 `{"error": "admin_session_required"}`: a live session of the wrong
/// kind (a browser-only session on an admin route).
pub(crate) fn admin_session_required() -> AdminError {
    AdminError::coded(
        "admin_session_required",
        StatusCode::FORBIDDEN,
        "this session can use only the object browser; sign in as an admin to use the admin API",
    )
}

/// Middleware: validate session for protected admin routes.
/// Returns 401 if the session cookie is missing or invalid.
pub async fn require_session(
    State(state): State<Arc<AdminState>>,
    headers: HeaderMap,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Result<Response, AdminError> {
    let peer_ip = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ci| ci.0.ip());
    let client_ip = rate_limiter::extract_client_ip_with_peer(&headers, peer_ip);
    let valid = extract_session_token(&state.sessions, &headers)
        .map(|t| state.sessions.validate(&t, client_ip))
        .unwrap_or(false);

    if !valid {
        return Err(unauthorized());
    }

    Ok(next.run(request).await.into_response())
}

/// Whether the principal behind a session is, right now, an enabled admin
/// for a request from `client_ip`. `iam` is the live IAM state; its index
/// holds EFFECTIVE (group-merged) permissions. A condition on the admin rule
/// (`aws:SourceIp`) is judged on every request, as on the S3 API.
///
/// - `Bootstrap`: the holder of the bootstrap password — always admin.
/// - `IamLoginAs` / `External`: the user must still exist, be enabled, and
///   hold admin permissions. Anything else (IAM mode gone, user deleted) is no.
/// - Browser-lift and open-mode sessions are never admin.
pub(crate) fn session_principal_is_admin(
    method: &AuthMethod,
    iam: &IamState,
    client_ip: Option<IpAddr>,
) -> bool {
    admin_standing(method, iam, client_ip) == AdminStanding::Admin
}

/// Whether a session's principal is an admin for one request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AdminStanding {
    Admin,
    /// An enabled user whose admin rule holds for other client addresses only.
    OtherAddressesOnly,
    NotAdmin,
}

/// Pure: the [`AdminStanding`] of `method` for a request from `client_ip`.
fn admin_standing(method: &AuthMethod, iam: &IamState, client_ip: Option<IpAddr>) -> AdminStanding {
    let IamState::Iam(index) = iam else {
        return match method {
            AuthMethod::Bootstrap => AdminStanding::Admin,
            _ => AdminStanding::NotAdmin,
        };
    };
    let user = match method {
        AuthMethod::Bootstrap => return AdminStanding::Admin,
        AuthMethod::IamLoginAs { .. } | AuthMethod::External { .. } => method.user_in(index),
        AuthMethod::IamBrowserLift { .. } | AuthMethod::OpenLift => None,
    };
    user_standing(user, client_ip)
}

/// THE admin rule of a resolved user: enabled AND an admin from `client_ip`.
pub(crate) fn user_is_admin(user: Option<&IamUser>, client_ip: Option<IpAddr>) -> bool {
    user_standing(user, client_ip) == AdminStanding::Admin
}

fn user_standing(user: Option<&IamUser>, client_ip: Option<IpAddr>) -> AdminStanding {
    match user.filter(|u| u.enabled) {
        Some(u) if u.is_admin(client_ip) => AdminStanding::Admin,
        Some(u) if crate::iam::permissions::may_be_admin(&u.permissions) => {
            AdminStanding::OtherAddressesOnly
        }
        _ => AdminStanding::NotAdmin,
    }
}

/// THE admin-surface session test: a live `AdminGui` session whose principal
/// is still an enabled admin. A session's KIND is fixed when it is minted; the
/// principal's rights are not. So a disabled or demoted user (or one whose
/// admin group was removed, locally or through config sync) loses the admin
/// surface on the next request. Every admin-session check goes through here.
fn admin_gui_session_ok(state: &AdminState, token: &str, client_ip: Option<IpAddr>) -> bool {
    state
        .sessions
        .admin_gui_auth_method(token, client_ip)
        .is_some_and(|method| {
            session_admin_verdict(
                &state.s3_state.coordination,
                &state.iam_state.load(),
                &method,
                client_ip,
            )
        })
}

/// Whether the request carries a live AdminGui session of an enabled admin.
/// For a session-light handler that shows an admin more than any other
/// session. Deny by default: no cookie, a lift session or a lapsed admin is `false`.
pub(crate) fn request_is_admin_gui(
    state: &AdminState,
    headers: &HeaderMap,
    connect_info: Option<&ConnectInfo<SocketAddr>>,
) -> bool {
    let client_ip = request_client_ip(headers, connect_info);
    extract_session_token(&state.sessions, headers)
        .is_some_and(|t| admin_gui_session_ok(state, &t, client_ip))
}

/// Pure: is the principal of an admin session still an admin, judged against
/// the IAM state only through the gate? While the IAM database is
/// unconfirmed the rights of an IAM user are not known (not an admin); the
/// bootstrap password does not depend on that database.
pub(crate) fn session_admin_verdict(
    status: &crate::coordination::CoordinationStatus,
    iam: &IamState,
    method: &AuthMethod,
    client_ip: Option<IpAddr>,
) -> bool {
    match status.credential_view(iam) {
        Ok(view) => session_principal_is_admin(method, view, client_ip),
        Err(_) => matches!(method, AuthMethod::Bootstrap),
    }
}

/// Pure: may an OAuth sign-in mint a session, and of which kind? `Ok(true)`
/// is an admin session, `Ok(false)` a browser-only one. `Err` while the IAM
/// database is unconfirmed: nobody is judged against it yet.
pub(crate) fn oauth_mint_verdict(
    status: &crate::coordination::CoordinationStatus,
    iam: &IamState,
    method: &AuthMethod,
    client_ip: Option<IpAddr>,
) -> Result<bool, crate::coordination::status::IamUnconfirmed> {
    let view = status.credential_view(iam)?;
    Ok(session_principal_is_admin(method, view, client_ip))
}

/// Middleware: valid **AdminGui** session only (rejects S3BrowserLift cookies),
/// whose principal is still an enabled admin.
pub async fn require_admin_gui_session(
    State(state): State<Arc<AdminState>>,
    headers: HeaderMap,
    mut request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Result<Response, AdminError> {
    let peer_ip = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ci| ci.0.ip());
    let client_ip = rate_limiter::extract_client_ip_with_peer(&headers, peer_ip);
    let Some(token) = extract_session_token(&state.sessions, &headers) else {
        return Err(unauthorized());
    };
    // No LIVE session (unknown / expired / REVOKED / wrong IP) is 401 — the UI
    // must re-login. 403 is reserved for a live session of the wrong KIND.
    if !state.sessions.validate(&token, client_ip) {
        return Err(unauthorized());
    }
    if !admin_gui_session_ok(&state, &token, client_ip) {
        return Err(admin_route_refusal(&state, &token, client_ip));
    }

    let actor = state
        .sessions
        .admin_gui_auth_method(&token, client_ip)
        .map(|m| session_actor_label(&m, &state.iam_state.load()))
        .unwrap_or_else(|| "admin".to_string());
    request.extensions_mut().insert(AdminGuiGate);
    request.extensions_mut().insert(AdminSessionCheck {
        state: state.clone(),
        token,
        client_ip,
    });
    let actor = crate::audit::Starter::new(actor, request.headers());
    Ok(crate::audit::with_actor(actor, next.run(request))
        .await
        .into_response())
}

/// Who runs a bulk object request (`/_/api/admin/objects/*`), inserted by
/// [`require_bulk_session`].
#[derive(Clone, Debug)]
pub enum BulkSession {
    /// An admin GUI session: the session is the authorization boundary.
    /// `who` and `client_ip` name the admin, for a job that outlives the
    /// request.
    AdminGui {
        who: crate::maintenance::principal::AdminWho,
        client_ip: Option<IpAddr>,
    },
    /// A non-admin browser session (S3BrowserLift): every key is authorized
    /// with this IAM user's policy, like the S3 API. `client_ip` is the
    /// trusted client address, for `aws:SourceIp` conditions.
    IamUser {
        /// The user's reference: it stays when the keys rotate (A2, #171).
        user: crate::iam::user_ref::UserRef,
        /// The user's access key when the session was judged.
        access_key_id: String,
        client_ip: Option<IpAddr>,
    },
    /// An open-mode browser session (`authentication: none`): the S3 API
    /// is unrestricted, so these requests are too.
    Open,
}

/// The owner tag of the browser session of a bulk request
/// (`SessionStore::owner_tag`), inserted by [`require_bulk_session`].
#[derive(Clone, Debug)]
pub struct SessionOwner(pub String);

/// Middleware for the bulk object endpoints: an admin GUI session, or a
/// browser session of an IAM user (its keys are authorized one by one in
/// the handler), or an open-mode session while access is open.
pub async fn require_bulk_session(
    State(state): State<Arc<AdminState>>,
    headers: HeaderMap,
    mut request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Result<Response, AdminError> {
    let peer_ip = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ci| ci.0.ip());
    let client_ip = rate_limiter::extract_client_ip_with_peer(&headers, peer_ip);
    let Some(token) = extract_session_token(&state.sessions, &headers) else {
        return Err(unauthorized());
    };
    if !state.sessions.validate(&token, client_ip) {
        return Err(unauthorized());
    }
    let iam = state.iam_state.load();
    let mut admin_method = None;
    let (session, actor) = match session_standing(&state, &token, client_ip) {
        SessionStanding::Admin(session, method) => {
            let actor = session_actor_label(&method, &iam);
            admin_method = Some(method);
            (session, actor)
        }
        SessionStanding::Acting(session, actor) => (session, actor),
        SessionStanding::Unconfirmed | SessionStanding::Refused => {
            return Err(admin_route_refusal(&state, &token, client_ip))
        }
    };
    // Its reads of large objects count against its own share, like the S3
    // API's (the same principal name for the same user).
    let principal = bulk_principal(&session, admin_method.as_ref(), &iam);
    request.extensions_mut().insert(session);
    request
        .extensions_mut()
        .insert(SessionOwner(crate::session::SessionStore::owner_tag(
            &token,
        )));
    let actor = crate::audit::Starter::new(actor, request.headers());
    Ok(crate::audit::with_actor(
        actor,
        crate::deltaglider::spool::as_principal(&principal, next.run(request)),
    )
    .await
    .into_response())
}

/// The admin bulk session of `token` (with its method, for the audit label)
/// while its principal is still an enabled admin, else `None`.
fn admin_bulk_session(
    state: &AdminState,
    token: &str,
    client_ip: Option<IpAddr>,
) -> Option<(BulkSession, AuthMethod)> {
    if !admin_gui_session_ok(state, token, client_ip) {
        return None;
    }
    let method = state.sessions.admin_gui_auth_method(token, client_ip)?;
    let who = crate::maintenance::principal::AdminWho::of_session(&method)?;
    Some((BulkSession::AdminGui { who, client_ip }, method))
}

/// The principal of the spool shares for a bulk session: the access key id
/// of an IAM user (so its ZIP downloads and its S3 GETs share one ledger),
/// `$open` in open access, and a name of its own for the bootstrap admin.
pub(crate) fn bulk_principal(
    session: &BulkSession,
    admin_method: Option<&AuthMethod>,
    iam: &IamState,
) -> String {
    match session {
        BulkSession::IamUser { access_key_id, .. } => access_key_id.clone(),
        BulkSession::Open => crate::iam::OPEN_ACCESS_PRINCIPAL.to_string(),
        BulkSession::AdminGui { .. } => match admin_method {
            Some(AuthMethod::IamLoginAs { user }) => user.access_key_id().to_string(),
            Some(AuthMethod::External { user, .. }) => match iam {
                IamState::Iam(index) => index
                    .resolve_user(user)
                    .map(|u| u.access_key_id.clone())
                    .unwrap_or_else(|| format!("$external:{}", user.id())),
                _ => format!("$external:{}", user.id()),
            },
            Some(AuthMethod::Bootstrap) | Some(_) | None => BOOTSTRAP_ADMIN_PRINCIPAL.to_string(),
        },
    }
}

/// The spool principal of the bootstrap admin session.
pub const BOOTSTRAP_ADMIN_PRINCIPAL: &str = "$bootstrap-admin";

/// The bulk session (and audit actor) of a browser session that is not a
/// live admin session, or `None` (403). A non-admin IAM user acts under its
/// own policy, whether it connected with its keys (`IamBrowserLift`) or
/// signed in through OAuth/OIDC (`External`: the provisioned user by id).
/// An open-mode session is unrestricted while access is open.
fn non_admin_bulk_session(
    method: Option<AuthMethod>,
    iam: &IamState,
    client_ip: Option<IpAddr>,
) -> Option<(BulkSession, String)> {
    let index = match iam {
        IamState::Iam(index) => Some(index),
        _ => None,
    };
    let iam_user = |user: &crate::iam::user_ref::UserRef, row: &IamUser| {
        let session = BulkSession::IamUser {
            user: user.clone(),
            access_key_id: row.access_key_id.clone(),
            client_ip,
        };
        Some((session, row.name.clone()))
    };
    match method? {
        AuthMethod::IamBrowserLift { user } => {
            // A moved, re-keyed, disabled or gone user names nobody.
            let row = index?.resolve_keyed(&user).filter(|u| u.enabled)?;
            iam_user(user.user_ref(), row)
        }
        AuthMethod::External { user, .. } => {
            let row = index?.resolve_user(&user).filter(|u| u.enabled)?;
            iam_user(&user, row)
        }
        AuthMethod::OpenLift if matches!(iam, IamState::Disabled) => {
            Some((BulkSession::Open, "anonymous".to_string()))
        }
        AuthMethod::OpenLift | AuthMethod::Bootstrap | AuthMethod::IamLoginAs { .. } => None,
    }
}

impl BulkSession {
    /// The current access key of a user session (the old-row check of `may_cancel`).
    pub fn session_key(&self) -> Option<&str> {
        match self {
            BulkSession::IamUser { access_key_id, .. } => Some(access_key_id),
            BulkSession::AdminGui { .. } | BulkSession::Open => None,
        }
    }

    /// The principal a job stores for this session, and the principal a
    /// cancel is judged for (`maintenance::principal::may_cancel`).
    pub fn principal(&self) -> crate::maintenance::principal::Principal {
        use crate::maintenance::principal::Principal;
        match self {
            BulkSession::AdminGui { who, client_ip } => Principal::Admin {
                who: who.clone(),
                client_ip: *client_ip,
            },
            BulkSession::Open => Principal::Open,
            BulkSession::IamUser {
                user, client_ip, ..
            } => Principal::User {
                user: user.clone(),
                client_ip: *client_ip,
            },
        }
    }
}

/// The session of `token` when its principal may list `bucket`, the rule for
/// bucket-scoped views on the session-light surface (the busy banner): a
/// live admin session; an open-mode session while access is open; an IAM
/// user (keys or OAuth) that sees the bucket, as ListBuckets does. `None`:
/// the view is refused.
pub(crate) fn bucket_view_session(
    state: &AdminState,
    token: &str,
    client_ip: Option<IpAddr>,
    bucket: &str,
) -> Option<BulkSession> {
    let session = match session_standing(state, token, client_ip) {
        SessionStanding::Admin(session, _) => return Some(session),
        SessionStanding::Acting(session, _) => session,
        SessionStanding::Unconfirmed | SessionStanding::Refused => return None,
    };
    let iam = state.iam_state.load();
    let iam = state.credential_view(&iam).ok()?;
    let may = match &session {
        BulkSession::Open | BulkSession::AdminGui { .. } => true,
        BulkSession::IamUser { access_key_id, .. } => match iam {
            IamState::Iam(index) => index
                .principal(access_key_id)
                .is_some_and(|u| u.can_see_bucket(bucket)),
            _ => false,
        },
    };
    may.then_some(session)
}

/// Audit actor for an admin session: the IAM user name when known.
fn session_actor_label(method: &AuthMethod, iam: &IamState) -> String {
    let index = match iam {
        IamState::Iam(index) => Some(index),
        _ => None,
    };
    match method {
        // Unchanged label: log queries key on `user=admin` for break-glass.
        AuthMethod::Bootstrap => "admin".to_string(),
        AuthMethod::IamLoginAs { user } => index
            .and_then(|i| i.resolve_keyed(user))
            .map(|u| u.name.clone())
            .unwrap_or_else(|| format!("iam:{}", user.access_key_id())),
        AuthMethod::External {
            provider_name,
            user,
        } => index
            .and_then(|i| i.resolve_user(user))
            .map(|u| u.name.clone())
            .unwrap_or_else(|| {
                crate::config_db::iam_merge::ext_name(provider_name, None, user.uid())
            }),
        AuthMethod::IamBrowserLift { user } => format!("iam:{}", user.access_key_id()),
        AuthMethod::OpenLift => "anonymous".to_string(),
    }
}

/// Middleware: reject IAM mutation requests when `access.iam_mode` is
/// `Declarative`. The YAML document is the source of truth in that
/// mode, and a runtime GUI/API mutation would silently diverge from it
/// (until the next `apply` overwrites the change).
///
/// Applied to `POST/PUT/DELETE` routes under:
///   - `/api/admin/users/*`
///   - `/api/admin/groups/*`
///   - `/api/admin/ext-auth/providers/*`
///   - `/api/admin/ext-auth/mappings/*` (not `mappings/preview`: a POST
///     that only reads, routed outside the gate)
///   - `/api/admin/iam/held/{key}/restore` (a discard stays allowed: it changes no IAM row)
///
/// Read endpoints (`GET`) are allowed — the GUI should still be able
/// to display the DB state for diagnostics. Write endpoints return
/// 403 with an explanatory body pointing to the declarative workflow.
pub async fn require_not_declarative(
    State(state): State<Arc<AdminState>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> impl IntoResponse {
    // Read routes are allowed even in declarative mode — diagnostics
    // still need to show DB state.
    let method = request.method();
    let is_mutation = matches!(method.as_str(), "POST" | "PUT" | "PATCH" | "DELETE");
    if !is_mutation {
        return next.run(request).await.into_response();
    }

    // Check the current runtime mode. We do NOT cache this — config is
    // hot-reloadable and a toggle between GUI and Declarative should
    // take effect on the very next request.
    let cfg = state.config.read().await;
    let is_declarative = matches!(cfg.iam_mode, crate::config_sections::IamMode::Declarative);
    drop(cfg);

    if !is_declarative {
        return next.run(request).await.into_response();
    }
    iam_declarative_refusal()
}

/// The 403 of [`require_not_declarative`].
fn iam_declarative_refusal() -> axum::response::Response {
    super::AdminError::coded(
        "iam_declarative",
        StatusCode::FORBIDDEN,
        "IAM is managed in the YAML config (the IAM mode is declarative). \
         Edit your config file and apply the full document (Import YAML in the UI) \
         instead of changing users, groups and providers here.",
    )
    .into_response()
}

// ── S3 Session Credentials ──

/// GET /api/admin/session/s3-credentials — retrieve stored S3 credentials.
/// Returns 204 if no credentials are stored in this session: an expected
/// answer (a password sign-in that the S3 API refuses holds none), so no 4xx
/// that the browser logs as an error.
///
/// The response body contains live access keys; explicit `no-store`
/// (paired with `Pragma: no-cache`) prevents intermediary caches and
/// the browser's bfcache from retaining the secret.
pub async fn get_s3_session_creds(
    State(state): State<Arc<AdminState>>,
    crate::api::admin::extract::PeerInfo(connect_info): crate::api::admin::extract::PeerInfo,
    headers: HeaderMap,
) -> Result<Response, AdminError> {
    let token = extract_session_token(&state.sessions, &headers)
        .ok_or_else(|| AdminError::status(StatusCode::UNAUTHORIZED, "no session"))?;
    let client_ip = request_client_ip(&headers, connect_info.as_ref());
    let Some(creds) = state.sessions.get_s3_creds(&token, client_ip) else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    Ok((
        StatusCode::OK,
        [
            (
                "cache-control",
                "no-store, no-cache, must-revalidate, private",
            ),
            ("pragma", "no-cache"),
        ],
        Json(creds),
    )
        .into_response())
}

/// PUT /api/admin/session/s3-credentials — store or update S3 credentials.
/// Used by the ConnectPage when connecting to a custom endpoint.
pub async fn set_s3_session_creds(
    State(state): State<Arc<AdminState>>,
    headers: HeaderMap,
    AdminJson(creds): AdminJson<S3SessionCredentials>,
) -> Result<StatusCode, AdminError> {
    let token = extract_session_token(&state.sessions, &headers)
        .ok_or_else(|| AdminError::status(StatusCode::UNAUTHORIZED, "no session"))?;
    state.sessions.set_s3_creds(&token, creds);
    Ok(StatusCode::OK)
}

/// DELETE /api/admin/session/s3-credentials — clear S3 credentials (disconnect).
pub async fn clear_s3_session_creds(
    State(state): State<Arc<AdminState>>,
    headers: HeaderMap,
) -> Result<StatusCode, AdminError> {
    let token = extract_session_token(&state.sessions, &headers)
        .ok_or_else(|| AdminError::status(StatusCode::UNAUTHORIZED, "no session"))?;
    state.sessions.clear_s3_creds(&token);
    Ok(StatusCode::OK)
}

#[cfg(test)]
mod tests {

    /// A refused sign-in at the session bound tells the client why (the 503
    /// keeps its text), and a demoted admin gets its own code.
    #[tokio::test]
    async fn session_refusals_keep_their_text_and_codes() {
        use axum::http::StatusCode;
        use axum::response::IntoResponse;
        assert_eq!(super::not_admin().code(), "not_admin");
        assert_eq!(super::not_admin().status_code(), StatusCode::FORBIDDEN);
        assert_eq!(
            super::admin_session_required().code(),
            "admin_session_required"
        );
        let resp = super::sessions_full().into_response();
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = axum::body::to_bytes(resp.into_body(), 1 << 16)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["error"], "sessions_full");
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("you were not signed in"),
            "{body}"
        );
    }

    /// A browser-only session on an admin route waits (503 `users_not_loaded`) while the IAM
    /// database is unconfirmed, as an admin does: its rights are unknown, so no 403 is final.
    #[tokio::test]
    async fn a_non_admin_session_waits_for_an_unconfirmed_iam_database() {
        use crate::coordination::if_match::ProfileCell;
        use crate::coordination::CoordinationStatus;
        use crate::iam::user_ref::KeyedRef;
        let dir = tempfile::tempdir().unwrap();
        let mut state = AdminState::for_tests(dir.path()).await;
        let status = CoordinationStatus::with_bucket(ProfileCell::unknown(), false);
        {
            let st = Arc::get_mut(&mut state).unwrap();
            st.iam_state = Arc::new(ArcSwap::from_pointee(IamState::Iam(IamIndex::from_users(
                vec![],
            ))));
            Arc::get_mut(&mut st.s3_state).unwrap().coordination = status.clone();
        }
        let token = state.sessions.create_session(
            None,
            AuthMethod::IamBrowserLift {
                user: KeyedRef::for_tests("AKUSER"),
            },
            SessionKind::S3BrowserLift,
        );
        let refusal = super::admin_route_refusal(&state, &token, None);
        assert_eq!(refusal.code(), "users_not_loaded");
        assert_eq!(
            refusal.status_code(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE
        );
        // Once confirmed, the wrong kind of session is a final 403.
        status.confirm_iam();
        let refusal = super::admin_route_refusal(&state, &token, None);
        assert_eq!(refusal.code(), "admin_session_required");
    }

    /// Deny-all has its own mode, and its password sign-in
    /// hands out no anonymous keys.
    #[test]
    fn deny_all_is_its_own_mode_without_anonymous_keys() {
        use super::{login_s3_creds, whoami_mode, LoginS3Creds};
        use crate::iam::IamState;
        let deny = IamState::deny_all();
        assert_eq!(whoami_mode(&deny), "deny_all");
        assert_eq!(login_s3_creds(None, &deny), LoginS3Creds::None);
        assert_eq!(whoami_mode(&IamState::Disabled), "open");
        assert_eq!(
            login_s3_creds(None, &IamState::Disabled),
            LoginS3Creds::Anonymous
        );
    }

    use super::*;
    use crate::iam::{AuthConfig, Group, IamIndex, Permission, SharedIamState};
    use arc_swap::ArcSwap;

    /// Pins the wire body of the declarative-mode refusal.
    #[tokio::test]
    async fn iam_declarative_refusal_body_is_pinned() {
        let r = iam_declarative_refusal();
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        assert_eq!(r.headers()["content-type"], "application/json");
        let b = axum::body::to_bytes(r.into_body(), 1 << 16).await.unwrap();
        assert_eq!(
            std::str::from_utf8(&b).unwrap(),
            "{\"error\":\"iam_declarative\",\"message\":\"IAM is managed in the YAML config (the \
             IAM mode is declarative). Edit your config file and apply the full document (Import \
             YAML in the UI) instead of changing users, groups and providers here.\"}"
        );
    }

    /// The class of a bulk route and of a login follows the session kind:
    /// an admin GUI session writes records, every lift writes traffic.
    #[test]
    fn the_audit_class_follows_the_session_kind() {
        use crate::maintenance::principal::AdminWho;
        let table = [
            (
                BulkSession::AdminGui {
                    who: AdminWho::Bootstrap,
                    client_ip: None,
                },
                true,
            ),
            (
                BulkSession::IamUser {
                    user: uref(&IamState::Disabled, 1),
                    access_key_id: "AKCI".into(),
                    client_ip: None,
                },
                false,
            ),
            (BulkSession::Open, false),
        ];
        for (session, record) in table {
            assert_eq!(bulk_is_record(&session), record, "{session:?}");
        }
        assert!(session_is_record(SessionKind::AdminGui));
        assert!(!session_is_record(SessionKind::S3BrowserLift));
    }

    /// Issue #92: every successful login writes an audit entry, and the
    /// action names that existed before (OAuth, browser lift, open lift) stay.
    #[test]
    fn login_audit_fields_cover_every_auth_method() {
        let f = |m: AuthMethod, n: &str| {
            let (a, u, t) = login_audit_fields(&m, n);
            (a.to_string(), u, t)
        };
        assert_eq!(
            f(AuthMethod::Bootstrap, ""),
            ("login".into(), "bootstrap".into(), "bootstrap".into())
        );
        assert_eq!(
            f(
                AuthMethod::IamLoginAs {
                    user: keyed(&IamState::Disabled, "AK")
                },
                "dana"
            ),
            ("login_as".into(), "dana".into(), "AK".into())
        );
        assert_eq!(
            f(
                AuthMethod::IamBrowserLift {
                    user: keyed(&IamState::Disabled, "AK")
                },
                "ci"
            ),
            ("browser_session_connect".into(), "ci".into(), "AK".into())
        );
        assert_eq!(
            f(AuthMethod::OpenLift, ""),
            (
                "open_browser_connect".into(),
                "open".into(),
                "anonymous".into()
            )
        );
        assert_eq!(
            f(
                AuthMethod::External {
                    provider_name: "google".into(),
                    user: uref(&IamState::Disabled, 7),
                },
                "dana"
            ),
            ("external_login".into(), "dana".into(), "google".into())
        );
        // The admin audit panel colours `login*` actions green.
        assert!(login_audit_fields(&AuthMethod::Bootstrap, "")
            .0
            .starts_with("login"));
    }

    /// Regression: SharedAuthConfig must reflect credential updates immediately.
    /// This guards against reverting to a static Extension<Option<Arc<AuthConfig>>>.
    #[test]
    fn shared_auth_config_reflects_updates() {
        let shared: SharedIamState = Arc::new(ArcSwap::from_pointee(IamState::Disabled));

        // Initially no auth
        assert!(matches!(&**shared.load(), IamState::Disabled));

        // Simulate admin API updating credentials
        shared.store(Arc::new(IamState::Legacy(AuthConfig {
            access_key_id: "new-key".to_string(),
            secret_access_key: "new-secret".to_string(),
        })));

        // Middleware must see the update
        let loaded = shared.load();
        match &**loaded {
            IamState::Legacy(auth) => {
                assert_eq!(auth.access_key_id, "new-key");
                assert_eq!(auth.secret_access_key, "new-secret");
            }
            _ => panic!("Expected IamState::Legacy"),
        }

        // Simulate disabling auth (clearing both credentials)
        shared.store(Arc::new(IamState::Disabled));
        assert!(matches!(&**shared.load(), IamState::Disabled));
    }

    /// F55: where the cookie is `Secure` it carries the `__Host-` name (and
    /// so `Path=/` and no `Domain`); on plain HTTP the old name stays,
    /// because a browser refuses a `__Host-` cookie without `Secure`.
    #[test]
    fn the_session_cookie_name_follows_the_secure_flag() {
        let ttl = std::time::Duration::from_secs(60);
        let secure = format_session_cookie("tok", ttl, true);
        assert_eq!(
            secure,
            "__Host-dgp_session=tok; HttpOnly; SameSite=Strict; Path=/; Max-Age=60; Secure"
        );
        assert!(!secure.contains("Domain"));
        let plain = format_session_cookie("tok", ttl, false);
        assert_eq!(
            plain,
            "dgp_session=tok; HttpOnly; SameSite=Strict; Path=/; Max-Age=60"
        );
        // The `__Host-` rules, for every Secure cookie we mint.
        assert!(secure.contains("; Secure") && secure.contains("Path=/;"));
    }

    #[test]
    fn logout_clears_both_cookie_names() {
        let sessions = SessionStore::new().with_secure_cookies(Some(true));
        let clears = session_cookie_clears(&sessions, &HeaderMap::new());
        assert_eq!(clears.len(), 2);
        assert!(clears[0].starts_with("dgp_session=;") && clears[0].ends_with("; Secure"));
        assert!(clears[1].starts_with("__Host-dgp_session=;") && clears[1].ends_with("; Secure"));
        let sessions = SessionStore::new().with_secure_cookies(Some(false));
        let clears = session_cookie_clears(&sessions, &HeaderMap::new());
        assert!(!clears[0].contains("Secure"), "{}", clears[0]);
    }

    #[test]
    fn extract_session_token_from_cookie() {
        // Plain HTTP: the plain name.
        let plain = SessionStore::new().with_secure_cookies(Some(false));
        let get = |sessions: &SessionStore, line: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::COOKIE, line.parse().unwrap());
            extract_session_token(sessions, &headers)
        };
        assert_eq!(get(&plain, "dgp_session=abc123").unwrap(), "abc123");
        // Multiple cookies
        assert_eq!(
            get(&plain, "foo=bar; dgp_session=xyz789; baz=qux").unwrap(),
            "xyz789"
        );
        // The `__Host-` cookie wins over a plain-named one, in either order
        // (a sibling origin may have planted the plain one).
        for line in [
            "dgp_session=planted; __Host-dgp_session=real",
            "__Host-dgp_session=real; dgp_session=planted",
        ] {
            assert_eq!(get(&plain, line).unwrap(), "real", "{line}");
        }
        // Two Cookie headers.
        let mut headers = HeaderMap::new();
        headers.append(header::COOKIE, "dgp_session=planted".parse().unwrap());
        headers.append(header::COOKIE, "__Host-dgp_session=real".parse().unwrap());
        assert_eq!(extract_session_token(&plain, &headers).unwrap(), "real");
        // A name that merely ends with ours is not ours.
        assert!(get(&plain, "x__Host-dgp_session=a; xdgp_session=b").is_none());
        // No session cookie
        assert!(get(&plain, "foo=bar").is_none());
        // No cookie header at all
        assert!(extract_session_token(&plain, &HeaderMap::new()).is_none());
    }

    /// F55: on a `Secure` request only the `__Host-` cookie is a session. A
    /// plain-named cookie may come from a sibling origin, which is what the
    /// prefix closes; sessions live in memory, so none from before the
    /// rename survives the restart.
    #[test]
    fn a_secure_request_reads_only_the_host_cookie() {
        let secure = SessionStore::new().with_secure_cookies(Some(true));
        let get = |line: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::COOKIE, line.parse().unwrap());
            extract_session_token(&secure, &headers)
        };
        assert_eq!(get("__Host-dgp_session=real").unwrap(), "real");
        assert_eq!(
            get("dgp_session=planted; __Host-dgp_session=real").unwrap(),
            "real"
        );
        assert!(get("dgp_session=planted").is_none());
        assert!(get("foo=bar; dgp_session=planted").is_none());
        // The Secure verdict is the request's: a trusted forwarded-proto header
        // decides it when the setting is unset, as it does at login.
        let plain = SessionStore::new().with_secure_cookies(Some(false));
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, "dgp_session=ok".parse().unwrap());
        assert_eq!(extract_session_token(&plain, &headers).unwrap(), "ok");
    }

    /// A sign-in session whose user the index no longer holds is labelled by
    /// the tagged name of its uid, never by the provider and a database id.
    #[test]
    fn an_unresolved_sign_in_session_is_labelled_by_its_tagged_name() {
        let uid = "e-0123456789abcdef0123456789abcdef";
        let method = AuthMethod::External {
            provider_name: "corp".into(),
            user: crate::iam::user_ref::UserRef::for_tests(
                uid,
                7,
                crate::config_db::bindings::BindingToken::for_tests(1),
            ),
        };
        assert_eq!(
            session_actor_label(&method, &IamState::deny_all()),
            crate::config_db::iam_merge::ext_name("corp", None, uid)
        );
    }

    fn bound(users: Vec<IamUser>, groups: Vec<Group>) -> IamIndex {
        IamIndex::from_users_and_groups(users, groups).bound_for_tests()
    }

    fn keyed(iam: &IamState, ak: &str) -> crate::iam::user_ref::KeyedRef {
        match iam {
            IamState::Iam(index) => index.keyed_ref_for_tests(ak),
            _ => crate::iam::user_ref::KeyedRef::for_tests(ak),
        }
    }

    fn uref(iam: &IamState, id: i64) -> crate::iam::user_ref::UserRef {
        match iam {
            IamState::Iam(index) => index.user_ref_for_tests(id),
            _ => IamIndex::from_users(vec![]).user_ref_for_tests(id),
        }
    }

    fn admin_test_user(
        id: i64,
        ak: &str,
        enabled: bool,
        direct_admin: bool,
        groups: Vec<i64>,
    ) -> IamUser {
        let wildcard = Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["*".into()],
            resources: vec!["*".into()],
            conditions: None,
        };
        IamUser {
            id,
            name: ak.to_lowercase(),
            access_key_id: ak.into(),
            secret_access_key: "secret".into(),
            enabled,
            created_at: String::new(),
            permissions: if direct_admin { vec![wildcard] } else { vec![] },
            group_ids: groups,
            auth_source: "local".into(),
            iam_policies: vec![],
            mapped: Default::default(),
        }
    }

    /// An unconfirmed IAM database judges nobody: the admin re-check of an
    /// IAM user's session fails, an OAuth sign-in is refused, and the
    /// bootstrap password still stands. A confirmed one judges as before.
    #[test]
    fn an_unconfirmed_iam_database_judges_no_admin_session_and_no_oauth_mint() {
        use crate::coordination::{if_match::ProfileCell, CoordinationStatus};
        let iam = IamState::Iam(bound(
            vec![admin_test_user(4, "AKADMIN", true, true, vec![])],
            vec![],
        ));
        let ip = Some("198.51.100.1".parse().unwrap());
        let login_as = AuthMethod::IamLoginAs {
            user: keyed(&iam, "AKADMIN"),
        };
        let external = AuthMethod::External {
            provider_name: "corp".into(),
            user: uref(&iam, 4),
        };
        let unconfirmed = CoordinationStatus::with_bucket(ProfileCell::unknown(), false);
        // The re-check of an admin session.
        assert!(!session_admin_verdict(&unconfirmed, &iam, &login_as, ip));
        assert!(!session_admin_verdict(&unconfirmed, &iam, &external, ip));
        assert!(session_admin_verdict(
            &unconfirmed,
            &iam,
            &AuthMethod::Bootstrap,
            ip
        ));
        // The OAuth mint.
        assert!(oauth_mint_verdict(&unconfirmed, &iam, &external, ip).is_err());
        // A node with no coordination bucket judges as before.
        let none = CoordinationStatus::default();
        assert!(session_admin_verdict(&none, &iam, &login_as, ip));
        assert_eq!(oauth_mint_verdict(&none, &iam, &external, ip), Ok(true));
        // So does one that a sync confirmed.
        unconfirmed.confirm_iam();
        assert!(session_admin_verdict(&unconfirmed, &iam, &login_as, ip));
        assert_eq!(
            oauth_mint_verdict(&unconfirmed, &iam, &external, ip),
            Ok(true)
        );
    }

    /// The spool principal of a bulk session is the one the S3 API uses for the
    /// same user: ZIP downloads and S3 GETs share one ledger.
    #[test]
    fn a_bulk_session_pays_as_the_same_principal_as_its_s3_requests() {
        let iam = IamState::Iam(bound(
            vec![admin_test_user(4, "AKADMIN", true, true, vec![])],
            vec![],
        ));
        let user = BulkSession::IamUser {
            user: uref(&iam, 9),
            access_key_id: "AKPLAIN".into(),
            client_ip: None,
        };
        assert_eq!(bulk_principal(&user, None, &iam), "AKPLAIN");
        assert_eq!(
            bulk_principal(&BulkSession::Open, None, &IamState::Disabled),
            "$open"
        );
        let gui = BulkSession::AdminGui {
            who: crate::maintenance::principal::AdminWho::Bootstrap,
            client_ip: None,
        };
        let admin = |m: Option<AuthMethod>| bulk_principal(&gui, m.as_ref(), &iam);
        assert_eq!(
            admin(Some(AuthMethod::Bootstrap)),
            BOOTSTRAP_ADMIN_PRINCIPAL
        );
        assert_eq!(
            admin(Some(AuthMethod::IamLoginAs {
                user: keyed(&iam, "AKADMIN")
            })),
            "AKADMIN"
        );
        let external = |id| AuthMethod::External {
            provider_name: "corp".into(),
            user: uref(&iam, id),
        };
        assert_eq!(admin(Some(external(4))), "AKADMIN");
        assert_eq!(admin(Some(external(77))), "$external:77");
        assert_eq!(admin(None), BOOTSTRAP_ADMIN_PRINCIPAL);
    }

    /// auth-5: a non-admin browser session reaches the bulk endpoints under
    /// its own IAM identity, also when it signed in through OAuth/OIDC.
    #[test]
    fn non_admin_bulk_session_truth_table() {
        let iam = IamState::Iam(bound(
            vec![admin_test_user(4, "AKPLAIN", true, false, vec![])],
            vec![],
        ));
        let ip = Some("198.51.100.1".parse().unwrap());
        let akid = |r: Option<(BulkSession, String)>| match r {
            Some((BulkSession::IamUser { access_key_id, .. }, actor)) => {
                Some((access_key_id, actor))
            }
            _ => None,
        };
        let external = |id: i64| AuthMethod::External {
            provider_name: "corp".into(),
            user: uref(&iam, id),
        };
        assert_eq!(
            akid(non_admin_bulk_session(Some(external(4)), &iam, ip)),
            Some(("AKPLAIN".into(), "akplain".into()))
        );
        assert!(non_admin_bulk_session(Some(external(99)), &iam, ip).is_none());
        assert!(non_admin_bulk_session(Some(external(4)), &IamState::Disabled, ip).is_none());
        let lift = AuthMethod::IamBrowserLift {
            user: keyed(&iam, "AKPLAIN"),
        };
        assert_eq!(
            akid(non_admin_bulk_session(Some(lift), &iam, ip)),
            Some(("AKPLAIN".into(), "akplain".into()))
        );
        assert!(matches!(
            non_admin_bulk_session(Some(AuthMethod::OpenLift), &IamState::Disabled, ip),
            Some((BulkSession::Open, _))
        ));
        assert!(non_admin_bulk_session(Some(AuthMethod::OpenLift), &iam, ip).is_none());
        assert!(non_admin_bulk_session(Some(AuthMethod::Bootstrap), &iam, ip).is_none());
        assert!(non_admin_bulk_session(None, &iam, ip).is_none());
    }

    /// A disabled user's session acts for nobody, whether it signed in with keys or OAuth.
    #[test]
    fn non_admin_bulk_session_needs_an_enabled_user() {
        let iam = IamState::Iam(bound(
            vec![admin_test_user(4, "AKOFF", false, false, vec![])],
            vec![],
        ));
        let ip = Some("198.51.100.1".parse().unwrap());
        let external = AuthMethod::External {
            provider_name: "corp".into(),
            user: uref(&iam, 4),
        };
        let lift = AuthMethod::IamBrowserLift {
            user: keyed(&iam, "AKOFF"),
        };
        assert!(non_admin_bulk_session(Some(external), &iam, ip).is_none());
        assert!(non_admin_bulk_session(Some(lift), &iam, ip).is_none());
    }

    /// Truth table: a session reaches the admin surface only while its
    /// principal is an enabled admin in the LIVE index.
    #[test]
    fn session_principal_is_admin_tracks_the_live_index() {
        let admins = Group {
            id: 10,
            name: "administrators".into(),
            description: String::new(),
            permissions: vec![Permission {
                id: 0,
                effect: "Allow".into(),
                actions: vec!["*".into()],
                resources: vec!["*".into()],
                conditions: None,
            }],
            member_ids: vec![3],
            created_at: String::new(),
        };
        let iam = IamState::Iam(bound(
            vec![
                admin_test_user(1, "AKADMIN", true, true, vec![]),
                admin_test_user(2, "AKOFF", false, true, vec![]),
                admin_test_user(3, "AKGROUP", true, false, vec![10]),
                admin_test_user(4, "AKPLAIN", true, false, vec![]),
            ],
            vec![admins],
        ));
        let login_as = |ak: &str| AuthMethod::IamLoginAs {
            user: keyed(&iam, ak),
        };
        let external = |id: i64| AuthMethod::External {
            provider_name: "google".into(),
            user: uref(&iam, id),
        };

        assert!(session_principal_is_admin(
            &AuthMethod::Bootstrap,
            &iam,
            None
        ));
        assert!(session_principal_is_admin(&login_as("AKADMIN"), &iam, None));
        assert!(session_principal_is_admin(&external(1), &iam, None));
        // Admin through a group only.
        assert!(session_principal_is_admin(&external(3), &iam, None));
        assert!(session_principal_is_admin(&login_as("AKGROUP"), &iam, None));
        // Disabled admin, non-admin, deleted user.
        assert!(!session_principal_is_admin(&login_as("AKOFF"), &iam, None));
        assert!(!session_principal_is_admin(&external(2), &iam, None));
        assert!(!session_principal_is_admin(&external(4), &iam, None));
        assert!(!session_principal_is_admin(&login_as("AKGONE"), &iam, None));
        assert!(!session_principal_is_admin(&external(99), &iam, None));
        // Browser-lift kinds never reach the admin surface.
        assert!(!session_principal_is_admin(
            &AuthMethod::IamBrowserLift {
                user: keyed(&iam, "AKADMIN")
            },
            &iam,
            None
        ));
        assert!(!session_principal_is_admin(
            &AuthMethod::OpenLift,
            &iam,
            None
        ));
        // IAM mode gone: only the bootstrap holder stays admin.
        assert!(session_principal_is_admin(
            &AuthMethod::Bootstrap,
            &IamState::Disabled,
            None
        ));
        assert!(!session_principal_is_admin(
            &login_as("AKADMIN"),
            &IamState::Disabled,
            None
        ));
        assert!(!session_principal_is_admin(
            &external(1),
            &IamState::Disabled,
            None
        ));
    }

    /// B005: an admin rule scoped by `aws:SourceIp` admits the admin surface
    /// only from that range, on login and on every later request.
    #[test]
    fn session_principal_is_admin_honours_the_admin_rule_ip_condition() {
        let mut user = admin_test_user(5, "AKCI", true, false, vec![]);
        user.permissions = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["*".into()],
            resources: vec!["*".into()],
            conditions: Some(serde_json::json!({"IpAddress": {"aws:SourceIp": "10.0.0.0/8"}})),
        }];
        let iam = IamState::Iam(bound(vec![user], vec![]));
        let login_as = AuthMethod::IamLoginAs {
            user: keyed(&iam, "AKCI"),
        };
        assert!(session_principal_is_admin(
            &login_as,
            &iam,
            Some("10.9.8.7".parse().unwrap())
        ));
        assert!(!session_principal_is_admin(
            &login_as,
            &iam,
            Some("203.0.113.9".parse().unwrap())
        ));
        use super::{admin_standing, AdminStanding};
        let from = |ip: &str| admin_standing(&login_as, &iam, Some(ip.parse().unwrap()));
        assert_eq!(from("10.9.8.7"), AdminStanding::Admin);
        assert_eq!(from("203.0.113.9"), AdminStanding::OtherAddressesOnly);
    }

    #[test]
    fn build_version_only_with_a_live_session() {
        assert_eq!(build_version_for(false), None);
        assert_eq!(
            build_version_for(true).as_deref(),
            Some(env!("CARGO_PKG_VERSION"))
        );
        assert_eq!(build_time_for(false), None);
        assert_eq!(
            build_time_for(true).as_deref(),
            Some(env!("DGP_BUILD_TIME"))
        );
    }

    #[test]
    fn metrics_bearer_check_is_exact() {
        let mut h = HeaderMap::new();
        assert!(!bearer_matches(&h, "scrape-me"), "no header");
        h.insert(header::AUTHORIZATION, "Bearer scrape-me".parse().unwrap());
        assert!(bearer_matches(&h, "scrape-me"));
        assert!(!bearer_matches(&h, "scrape-me-2"), "length differs");
        assert!(!bearer_matches(&h, "scrape-mf"), "same length, wrong byte");
        h.insert(header::AUTHORIZATION, "Basic scrape-me".parse().unwrap());
        assert!(!bearer_matches(&h, "scrape-me"), "wrong scheme");
    }

    /// Adversarial: the session cookie must carry SameSite=Strict
    /// plus HttpOnly plus Path=/. Without Strict, a cross-site top-level
    /// navigation (e.g. an OAuth-callback-shaped link in an attacker
    /// page) can deliver the cookie back to us — the exact CSRF /
    /// login-fixation chain.
    #[test]
    fn session_cookie_is_samesite_strict_httponly() {
        let cookie = session_cookie("abc123", std::time::Duration::from_secs(3600));
        assert!(
            cookie.contains("SameSite=Strict"),
            "session cookie must be SameSite=Strict — got: {cookie}"
        );
        assert!(cookie.contains("HttpOnly"), "cookie: {cookie}");
        assert!(cookie.contains("Path=/"), "cookie: {cookie}");
        assert!(cookie.contains("Max-Age=3600"), "cookie: {cookie}");
        // Must NOT be `SameSite=Lax` or `SameSite=None`.
        assert!(!cookie.contains("SameSite=Lax"), "cookie: {cookie}");
        assert!(!cookie.contains("SameSite=None"), "cookie: {cookie}");
    }

    /// The logout-clear cookie shares the same SameSite policy so that
    /// the browser actually overrides the previous cookie (browsers
    /// distinguish cookies by their (name, domain, path, samesite) tuple
    /// in some impls — same SameSite avoids "ghost" cookies persisting).
    #[test]
    fn logout_cookie_is_samesite_strict() {
        let sessions = SessionStore::new().with_secure_cookies(Some(true));
        for clear in session_cookie_clears(&sessions, &HeaderMap::new()) {
            assert!(clear.contains("SameSite=Strict"), "{clear}");
            assert!(clear.contains("Max-Age=0"), "{clear}");
        }
    }

    /// SEC F-04: warn only for an untrusted `X-Forwarded-Proto: https`
    /// that left the cookie without `Secure`.
    #[test]
    fn insecure_behind_tls_proxy_truth_table() {
        let mut https = HeaderMap::new();
        https.insert("x-forwarded-proto", "https".parse().unwrap());
        let mut upper = HeaderMap::new();
        upper.insert("x-forwarded-proto", " HTTPS".parse().unwrap());
        let mut http = HeaderMap::new();
        http.insert("x-forwarded-proto", "http".parse().unwrap());
        let none = HeaderMap::new();
        // (explicit, listener_tls, headers, trusted) -> warn
        type Row<'a> = (Option<bool>, bool, Option<&'a HeaderMap>, bool, bool);
        let table: &[Row] = &[
            (None, false, Some(&https), false, true),
            (None, false, Some(&upper), false, true),
            (None, false, Some(&https), true, false),
            (None, true, Some(&https), false, false),
            (Some(false), false, Some(&https), false, false),
            (Some(true), false, Some(&https), false, false),
            (None, false, Some(&http), false, false),
            (None, false, Some(&none), false, false),
            (None, false, None, false, false),
        ];
        for &(explicit, tls, headers, trusted, want) in table {
            assert_eq!(
                insecure_behind_tls_proxy(explicit, tls, headers, trusted),
                want,
                "{explicit:?} tls={tls} {headers:?} trusted={trusted}"
            );
        }
    }

    /// `secure_cookies_with` consults `X-Forwarded-Proto: https` only
    /// when `DGP_TRUST_PROXY_HEADERS=true`. Without trust, a hostile
    /// client could spoof `X-Forwarded-Proto: https` against a plain-
    /// HTTP listener and trick the cookie into `Secure` — that'd
    /// silently drop the cookie on the legitimate user's subsequent
    /// HTTP requests, a UX-DoS not a security break, but still worth
    /// gating.
    #[test]
    fn secure_cookies_with_respects_trust_proxy_headers() {
        let _g = rate_limiter::proxy_trust_test_lock();

        // Case A: trust=false, XFP=https → still NOT secure (we don't
        // trust the header).
        rate_limiter::uninstall_proxy_trust();
        let mut h = HeaderMap::new();
        h.insert("x-forwarded-proto", "https".parse().unwrap());
        assert!(
            !secure_cookies_with(None, Some(&h)),
            "must NOT trust XFP without DGP_TRUST_PROXY_HEADERS=true"
        );

        // Case B: trust=true but no trusted-proxy peer → still NOT secure:
        // only a DGP_TRUSTED_PROXY_CIDRS peer's XFP counts (the positive
        // case, over a real connection, is the integration test
        // `forwarded_host_and_proto_count_only_from_a_trusted_proxy`).
        rate_limiter::install_proxy_trust(rate_limiter::ProxyTrust {
            trust: true,
            cidrs: Vec::new(),
        });
        assert!(
            !secure_cookies_with(None, Some(&h)),
            "XFP=https from no trusted proxy must not yield a Secure cookie"
        );

        // Case C: trust=true, no XFP → falls back to the listener's TLS → false.
        assert!(!secure_cookies_with(None, Some(&HeaderMap::new())));

        // Case D: an explicit DGP_SECURE_COOKIES (true OR false) wins.
        assert!(secure_cookies_with(Some(true), None));
        assert!(!secure_cookies_with(Some(false), Some(&h)));

        rate_limiter::uninstall_proxy_trust();
    }

    #[test]
    fn auth_method_label_names_every_session_kind() {
        use crate::session::AuthMethod;
        assert_eq!(
            super::auth_method_label(&AuthMethod::Bootstrap),
            "bootstrap"
        );
        assert_eq!(
            super::auth_method_label(&AuthMethod::IamLoginAs {
                user: keyed(&IamState::Disabled, "bootstrap")
            }),
            "iam",
            "an IAM user whose key is literally `bootstrap` is still an IAM session"
        );
        assert_eq!(
            super::auth_method_label(&AuthMethod::IamBrowserLift {
                user: keyed(&IamState::Disabled, "AK")
            }),
            "iam_browser"
        );
        assert_eq!(super::auth_method_label(&AuthMethod::OpenLift), "open");
        assert_eq!(
            super::auth_method_label(&AuthMethod::External {
                provider_name: "google".into(),
                user: uref(&IamState::Disabled, 1),
            }),
            "external"
        );
    }
}
