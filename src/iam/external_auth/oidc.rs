// SPDX-License-Identifier: BUSL-1.1

//! OIDC (OpenID Connect) provider implementation.
//!
//! Supports any OIDC-compliant Identity Provider: Google, Okta, Azure AD, Keycloak, etc.
//! Uses OIDC Discovery to auto-configure endpoints from the issuer URL.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use jsonwebtoken::{decode, DecodingKey, Validation};
use parking_lot::RwLock;
use rand::RngExt;
use serde::{Deserialize, Serialize};

use crate::security::{jwt_alg_is_allowed, validate_outbound_url, UrlKind};
use sha2::{Digest, Sha256};
use std::time::Instant;

use super::settings::ProviderSettings;
use super::types::{
    error_chain, AuthorizationRequest, ExternalAuthError, ExternalIdentityInfo, PendingAuth,
    ProviderTestResult,
};

/// The network policy of one provider, from its `extra_config`:
///
/// - `allow_local: true` — the issuer (and the endpoints its discovery
///   document names) may use `http://` and private addresses, the same opt-in
///   as backends and webhooks. Cloud-metadata addresses stay refused.
/// - `ca_cert_path: "/path/ca.pem"` — a PEM bundle added to the trust roots,
///   for an IdP behind a private CA.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OidcNetPolicy {
    pub allow_local: bool,
    pub ca_cert_path: Option<String>,
}

impl OidcNetPolicy {
    /// Read the policy from the provider settings (types are checked at
    /// parse). Settings refused at load are an error.
    pub fn from_settings(extra: Option<&ProviderSettings>) -> Result<Self, String> {
        let Some(extra) = extra else {
            return Ok(Self::default());
        };
        if let Some(e) = extra.refusal() {
            return Err(e.to_string());
        }
        Ok(Self {
            allow_local: extra.allow_local(),
            ca_cert_path: extra.ca_cert_path().map(str::to_string),
        })
    }

    /// The outbound-URL policy: `allow_local` gets the backend-dev policy.
    pub fn url_kind(&self) -> UrlKind {
        if self.allow_local {
            UrlKind::BackendDev
        } else {
            UrlKind::Oidc
        }
    }

    /// The certificates of `ca_cert_path`, or none.
    pub fn load_ca_certs(&self) -> Result<Vec<reqwest::Certificate>, String> {
        let Some(path) = &self.ca_cert_path else {
            return Ok(Vec::new());
        };
        let pem = std::fs::read(path)
            .map_err(|e| format!("extra_config.ca_cert_path '{path}': cannot read: {e}"))?;
        let certs = reqwest::Certificate::from_pem_bundle(&pem)
            .map_err(|e| format!("extra_config.ca_cert_path '{path}': {}", error_chain(&e)))?;
        if certs.is_empty() {
            return Err(format!(
                "extra_config.ca_cert_path '{path}': no PEM certificate in the file"
            ));
        }
        Ok(certs)
    }
}

/// Save-time check of an OIDC provider: the network policy parses, the
/// issuer URL passes that policy (the same check discovery runs), and a
/// `ca_cert_path` holds at least one certificate. `check_files: false`
/// skips the file read (the pure declarative validation).
/// `pub(super)`: every entry point goes through
/// [`super::validate_provider`], which checks the provider type first.
pub(super) fn validate_provider_config(
    issuer_url: Option<&str>,
    extra_config: Option<&ProviderSettings>,
    check_files: bool,
) -> Result<(), String> {
    let policy = OidcNetPolicy::from_settings(extra_config)?;
    if let Some(url) = issuer_url.filter(|u| !u.trim().is_empty()) {
        validate_outbound_url(url, policy.url_kind()).map_err(|e| {
            let hint = if policy.allow_local {
                ""
            } else {
                ". For an identity provider on http:// or a private address, set \
                 extra_config.allow_local: true"
            };
            format!("issuer_url '{url}': {e}{hint}")
        })?;
    }
    if check_files {
        policy.load_ca_certs()?;
    }
    Ok(())
}

/// Cached OIDC discovery document.
struct CachedDiscovery {
    doc: OidcDiscovery,
    jwks: jsonwebtoken::jwk::JwkSet,
    fetched_at: Instant,
}

/// What a failed discovery left on the provider.
struct DiscoveryFault {
    /// A retry can work (the provider did not answer).
    transient: bool,
    message: String,
}

impl DiscoveryFault {
    fn of(e: &ExternalAuthError) -> Self {
        match e {
            ExternalAuthError::DiscoveryUnreachable(m) => Self {
                transient: true,
                message: m.clone(),
            },
            ExternalAuthError::DiscoveryFailed(m) | ExternalAuthError::ConfigError(m) => Self {
                transient: false,
                message: m.clone(),
            },
            other => Self {
                transient: false,
                message: other.to_string(),
            },
        }
    }

    fn error(&self) -> ExternalAuthError {
        if self.transient {
            ExternalAuthError::DiscoveryUnreachable(self.message.clone())
        } else {
            ExternalAuthError::DiscoveryFailed(self.message.clone())
        }
    }
}

/// A request error that a retry can cure: the provider did not answer.
/// A bad URL, a redirect (refused by policy) or an undecodable body will
/// fail again.
fn is_transport_error(e: &reqwest::Error) -> bool {
    !(e.is_builder() || e.is_redirect() || e.is_decode())
}

/// An HTTP status that a retry can cure.
fn is_transient_status(status: reqwest::StatusCode) -> bool {
    status.is_server_error() || status == 429 || status == 408
}

/// The discovery error of a failed request.
fn request_error(e: &reqwest::Error) -> ExternalAuthError {
    if is_transport_error(e) {
        ExternalAuthError::DiscoveryUnreachable(error_chain(e))
    } else {
        ExternalAuthError::DiscoveryFailed(error_chain(e))
    }
}

/// The discovery error of an unsuccessful HTTP status.
fn status_error(status: reqwest::StatusCode, url: &str) -> ExternalAuthError {
    let msg = format!("HTTP {status} from {url}");
    if is_transient_status(status) {
        ExternalAuthError::DiscoveryUnreachable(msg)
    } else {
        ExternalAuthError::DiscoveryFailed(msg)
    }
}

/// An OIDC provider instance with cached discovery metadata.
pub struct OidcProvider {
    pub name: String,
    pub client_id: String,
    pub client_secret: String,
    pub issuer_url: String,
    pub scopes: String,
    pub extra_config: ProviderSettings,
    /// `None` when the guarded client could not be built (`config_error`
    /// says why): there is no fallback client, so nothing is sent.
    http: Option<reqwest::Client>,
    /// Outbound-URL policy from `extra_config.allow_local`.
    url_kind: UrlKind,
    /// Why the HTTP client could not take the configured policy (a bad
    /// `extra_config` or CA file). Every request then fails with it.
    config_error: Option<String>,
    cache: RwLock<Option<CachedDiscovery>>,
    /// The error of the last discovery, `None` after a success.
    last_error: RwLock<Option<DiscoveryFault>>,
}

/// The OIDC `prompt` of the authorization request: `extra_config.prompt`
/// when set (an empty string sends none), else `select_account` for Google.
/// Without it, Google signs in with the browser's current account and never
/// shows its account chooser, so a browser with a personal and a work
/// account can sign in with the wrong one. Other providers get none by
/// default: not every one accepts `select_account`.
fn prompt_param(issuer_url: &str, extra_config: &ProviderSettings) -> Option<String> {
    match extra_config.prompt() {
        Some(p) => Some(p.trim().to_string()).filter(|p| !p.is_empty()),
        None => {
            let google = reqwest::Url::parse(issuer_url)
                .is_ok_and(|u| u.host_str() == Some("accounts.google.com"));
            google.then(|| "select_account".to_string())
        }
    }
}

/// OIDC Discovery Document (subset of fields we need).
#[derive(Debug, Clone, Deserialize)]
struct OidcDiscovery {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    jwks_uri: String,
    #[serde(default)]
    #[allow(dead_code)]
    userinfo_endpoint: Option<String>,
}

/// Token response from the OIDC token endpoint.
#[derive(Debug, Deserialize)]
struct TokenResponse {
    #[allow(dead_code)]
    access_token: String,
    id_token: Option<String>,
    #[allow(dead_code)]
    token_type: String,
}

/// Standard OIDC ID token claims (subset).
#[derive(Debug, Serialize, Deserialize)]
struct IdTokenClaims {
    iss: String,
    sub: String,
    aud: serde_json::Value,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    email_verified: Option<bool>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    nonce: Option<String>,
    /// Google hosted domain claim.
    #[serde(default)]
    hd: Option<String>,
    /// Group memberships (not standard, but common in enterprise IdPs).
    #[serde(default)]
    groups: Option<Vec<String>>,
}

/// Cache TTL for OIDC discovery documents (1 hour).
const DISCOVERY_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(3600);

impl OidcProvider {
    /// The provider of a usable row ([`super::SignInSpec::from_row`]).
    pub fn from_spec(spec: super::SignInSpec) -> Self {
        Self::new(
            spec.name,
            spec.client_id,
            spec.client_secret,
            spec.issuer_url,
            spec.scopes,
            spec.extra_config,
        )
    }

    /// Pure: whether this provider was built from `spec`.
    pub fn built_from(&self, spec: &super::SignInSpec) -> bool {
        self.name == spec.name
            && self.client_id == spec.client_id
            && self.client_secret == spec.client_secret
            && self.issuer_url == spec.issuer_url
            && self.scopes == spec.scopes
            && self.extra_config == spec.extra_config
    }

    /// Create a new OIDC provider instance.
    pub fn new(
        name: String,
        client_id: String,
        client_secret: String,
        issuer_url: String,
        scopes: String,
        extra_config: ProviderSettings,
    ) -> Self {
        let (policy, mut config_error) = match OidcNetPolicy::from_settings(Some(&extra_config)) {
            Ok(p) => (p, None),
            Err(e) => (OidcNetPolicy::default(), Some(e)),
        };
        let url_kind = policy.url_kind();
        // The OIDC discovery + JWKS targets are operator-supplied: the one
        // guarded builder (resolver check at connect time, no redirects, no
        // system proxy). Callers also enforce `validate_outbound_url` before
        // even reaching the client. `allow_local` admits private addresses;
        // metadata and link-local stay refused.
        let mut builder = crate::security::guarded_reqwest_builder(url_kind)
            // rustls, as in production, whatever TLS backend the build
            // unifies to (tests enable native-tls through dev-deps).
            .use_rustls_tls()
            .timeout(std::time::Duration::from_secs(10));
        match policy.load_ca_certs() {
            Ok(certs) => {
                for c in certs {
                    builder = builder.add_root_certificate(c);
                }
            }
            Err(e) => config_error = config_error.or(Some(e)),
        }
        // No fallback: a default client has no SSRF resolver.
        let http = match builder.build() {
            Ok(c) => Some(c),
            Err(e) => {
                config_error = config_error.or(Some(format!("HTTP client: {}", error_chain(&e))));
                None
            }
        };
        Self {
            name,
            client_id,
            client_secret,
            issuer_url,
            scopes,
            extra_config,
            http,
            url_kind,
            config_error,
            cache: RwLock::new(None),
            last_error: RwLock::new(None),
        }
    }

    /// Fails with the construction error, if any (see `config_error`).
    fn check_config(&self) -> Result<(), ExternalAuthError> {
        match &self.config_error {
            Some(e) => Err(ExternalAuthError::ConfigError(e.clone())),
            None => Ok(()),
        }
    }

    /// THE client of every outbound request: the SSRF-guarded one, or the
    /// construction error. Never a default client.
    fn client(&self) -> Result<&reqwest::Client, ExternalAuthError> {
        self.check_config()?;
        self.http.as_ref().ok_or_else(|| {
            ExternalAuthError::ConfigError("the HTTP client could not be built".to_string())
        })
    }

    /// Generate the authorization URL for browser redirect.
    pub fn authorization_url(
        &self,
        redirect_uri: &str,
        state: &str,
    ) -> Result<AuthorizationRequest, ExternalAuthError> {
        let cache = self.cache.read();
        let discovery = cache
            .as_ref()
            .ok_or_else(|| ExternalAuthError::DiscoveryFailed("Discovery not cached yet".into()))?;

        // Generate PKCE code verifier (43-128 chars of URL-safe random)
        let mut verifier_bytes = [0u8; 32];
        crate::security::os_rng().fill(&mut verifier_bytes);
        let pkce_verifier = URL_SAFE_NO_PAD.encode(verifier_bytes);

        // S256 code challenge
        let challenge = Sha256::digest(pkce_verifier.as_bytes());
        let code_challenge = URL_SAFE_NO_PAD.encode(challenge);

        // Generate nonce
        let mut nonce_bytes = [0u8; 16];
        crate::security::os_rng().fill(&mut nonce_bytes);
        let nonce = hex::encode(nonce_bytes);

        let prompt = prompt_param(&self.issuer_url, &self.extra_config);
        let mut params = vec![
            ("response_type", "code"),
            ("client_id", &self.client_id),
            ("redirect_uri", redirect_uri),
            ("scope", &self.scopes),
            ("state", state),
            ("nonce", &nonce),
            ("code_challenge", &code_challenge),
            ("code_challenge_method", "S256"),
        ];
        if let Some(p) = prompt.as_deref() {
            params.push(("prompt", p));
        }

        let url = format!(
            "{}?{}",
            discovery.doc.authorization_endpoint,
            serde_urlencoded::to_string(params)
                .map_err(|e| ExternalAuthError::ConfigError(e.to_string()))?
        );

        Ok(AuthorizationRequest {
            redirect_url: url,
            state: state.to_string(),
            nonce: Some(nonce),
            pkce_verifier: Some(pkce_verifier),
        })
    }

    /// Exchange an authorization code for user identity.
    pub async fn exchange_code(
        &self,
        code: &str,
        redirect_uri: &str,
        pending: &PendingAuth,
    ) -> Result<ExternalIdentityInfo, ExternalAuthError> {
        // We pull `token_endpoint` and `jwks` from the cached discovery
        // doc but NOT the issuer — `validate_id_token` pins against
        // `self.issuer_url` (the operator-configured value), not the
        // cached doc's claimed `issuer`. Pinning against the doc would
        // mean a future cache poisoning could trivially rebind us.
        let (token_endpoint, jwks) = {
            let cache = self.cache.read();
            let disc = cache
                .as_ref()
                .ok_or_else(|| ExternalAuthError::DiscoveryFailed("No cached discovery".into()))?;
            (disc.doc.token_endpoint.clone(), disc.jwks.clone())
        };

        // Build token exchange request
        let mut params = vec![
            ("grant_type", "authorization_code".to_string()),
            ("code", code.to_string()),
            ("redirect_uri", redirect_uri.to_string()),
            ("client_id", self.client_id.clone()),
            ("client_secret", self.client_secret.clone()),
        ];

        if let Some(ref verifier) = pending.pkce_verifier {
            params.push(("code_verifier", verifier.clone()));
        }

        let resp = self
            .client()?
            .post(&token_endpoint)
            .form(&params)
            .send()
            .await
            .map_err(|e| ExternalAuthError::TokenExchangeFailed(error_chain(&e)))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(ExternalAuthError::TokenExchangeFailed(format!(
                "HTTP {}: {}",
                status, body
            )));
        }

        let token_resp: TokenResponse = resp
            .json()
            .await
            .map_err(|e| ExternalAuthError::TokenExchangeFailed(error_chain(&e)))?;

        let id_token_str = token_resp.id_token.ok_or_else(|| {
            ExternalAuthError::TokenExchangeFailed("No id_token in response".into())
        })?;

        // Validate the ID token. If the `kid` isn't in the cached
        // JWKS — the IdP rotated keys since we cached — force one
        // discovery refresh and retry against the new JWKS. Without
        // this, a routine IdP rotation bricks logins for the full
        // discovery-cache window (1h).
        let claims = match self.validate_id_token(&id_token_str, &jwks, pending) {
            Ok(c) => c,
            Err(ExternalAuthError::UnknownSigningKey(_)) => {
                tracing::info!("OIDC: kid not in cached JWKS — forcing rediscovery");
                self.discover().await?;
                let refreshed_jwks = {
                    let cache = self.cache.read();
                    let disc = cache.as_ref().ok_or_else(|| {
                        ExternalAuthError::DiscoveryFailed("Discovery missing after refresh".into())
                    })?;
                    disc.jwks.clone()
                };
                self.validate_id_token(&id_token_str, &refreshed_jwks, pending)?
            }
            Err(e) => return Err(e),
        };

        Ok(ExternalIdentityInfo {
            subject: claims.sub,
            email: claims.email,
            email_verified: claims.email_verified.unwrap_or(false),
            name: claims.name,
            groups: claims.groups.unwrap_or_default(),
            raw_claims: extract_raw_claims(&id_token_str),
        })
    }

    /// Test provider connectivity by fetching the discovery document.
    pub async fn test_connection(&self) -> Result<ProviderTestResult, ExternalAuthError> {
        match self.fetch_discovery().await {
            Ok(doc) => Ok(ProviderTestResult {
                success: true,
                issuer: Some(doc.issuer.clone()),
                authorization_endpoint: Some(doc.authorization_endpoint.clone()),
                error: None,
            }),
            Err(e) => Ok(ProviderTestResult {
                success: false,
                issuer: None,
                authorization_endpoint: None,
                error: Some(e.to_string()),
            }),
        }
    }

    /// Fetch and cache the OIDC discovery document and JWKS.
    /// Keeps the error for [`Self::last_discovery_error`].
    pub async fn discover(&self) -> Result<(), ExternalAuthError> {
        let result = self.discover_inner().await;
        *self.last_error.write() = result.as_ref().err().map(DiscoveryFault::of);
        result
    }

    /// The error of the last discovery: `DiscoveryUnreachable` (a retry can
    /// work) or `DiscoveryFailed` (it cannot: HTTP 4xx, a refused URL, a bad
    /// document). `None` before the first try and after a success.
    pub fn last_discovery_error(&self) -> Option<ExternalAuthError> {
        self.last_error.read().as_ref().map(DiscoveryFault::error)
    }

    async fn discover_inner(&self) -> Result<(), ExternalAuthError> {
        let doc = self.fetch_discovery().await?;
        let jwks = self.fetch_jwks(&doc.jwks_uri).await?;

        let mut cache = self.cache.write();
        *cache = Some(CachedDiscovery {
            doc,
            jwks,
            fetched_at: Instant::now(),
        });
        Ok(())
    }

    /// Check if the cached discovery is still valid.
    pub fn is_discovery_cached(&self) -> bool {
        self.cache
            .read()
            .as_ref()
            .map(|c| c.fetched_at.elapsed() < DISCOVERY_CACHE_TTL)
            .unwrap_or(false)
    }

    async fn fetch_discovery(&self) -> Result<OidcDiscovery, ExternalAuthError> {
        self.check_config()?;
        validate_outbound_url(&self.issuer_url, self.url_kind)
            .map_err(|e| ExternalAuthError::ConfigError(format!("issuer_url: {e}")))?;
        let url = format!(
            "{}/.well-known/openid-configuration",
            self.issuer_url.trim_end_matches('/')
        );
        let resp = self
            .client()?
            .get(&url)
            .send()
            .await
            .map_err(|e| request_error(&e))?;

        if !resp.status().is_success() {
            return Err(status_error(resp.status(), &url));
        }

        let doc: OidcDiscovery = resp.json().await.map_err(|e| request_error(&e))?;

        // RFC 8414 §3.3: the issuer in the discovery document MUST
        // match the URL the operator configured — otherwise a hostile
        // discovery doc can rebind us to any "issuer" it likes.
        if !issuers_match(&doc.issuer, &self.issuer_url) {
            return Err(ExternalAuthError::DiscoveryFailed(format!(
                "discovery `issuer` ({}) doesn't match configured issuer_url ({})",
                doc.issuer, self.issuer_url
            )));
        }

        // The endpoints inside the doc are also operator-supplied (via
        // the IdP), so re-validate them. A discovery endpoint that
        // returns `token_endpoint: http://169.254.169.254/token` is
        // the exact pivot we're blocking.
        validate_outbound_url(&doc.token_endpoint, self.url_kind)
            .map_err(|e| ExternalAuthError::DiscoveryFailed(format!("token_endpoint: {e}")))?;
        validate_outbound_url(&doc.jwks_uri, self.url_kind)
            .map_err(|e| ExternalAuthError::DiscoveryFailed(format!("jwks_uri: {e}")))?;
        validate_outbound_url(&doc.authorization_endpoint, self.url_kind).map_err(|e| {
            ExternalAuthError::DiscoveryFailed(format!("authorization_endpoint: {e}"))
        })?;

        Ok(doc)
    }

    async fn fetch_jwks(
        &self,
        jwks_uri: &str,
    ) -> Result<jsonwebtoken::jwk::JwkSet, ExternalAuthError> {
        // Re-validate even though `fetch_discovery` already did — a
        // future caller might pass a JWKS URI from elsewhere.
        validate_outbound_url(jwks_uri, self.url_kind)
            .map_err(|e| ExternalAuthError::DiscoveryFailed(format!("jwks_uri: {e}")))?;
        let resp = self
            .client()?
            .get(jwks_uri)
            .send()
            .await
            .map_err(|e| request_error(&e))?;
        if !resp.status().is_success() {
            return Err(status_error(resp.status(), jwks_uri));
        }

        resp.json().await.map_err(|e| request_error(&e))
    }

    fn validate_id_token(
        &self,
        token: &str,
        jwks: &jsonwebtoken::jwk::JwkSet,
        pending: &PendingAuth,
    ) -> Result<IdTokenClaims, ExternalAuthError> {
        // Decode header to find the key ID (kid)
        let header = jsonwebtoken::decode_header(token)
            .map_err(|e| ExternalAuthError::TokenValidationFailed(e.to_string()))?;

        // Enforce the JWT algorithm allowlist BEFORE constructing the
        // Validation. Rejects `none`, HS256/384/512 (key-confusion via
        // an attacker-served `oct` JWK), and anything not on the
        // reviewed list. Without this gate, an attacker who can serve
        // a hostile JWKS turns a public-key into an HMAC secret.
        if !jwt_alg_is_allowed(header.alg) {
            return Err(ExternalAuthError::TokenValidationFailed(format!(
                "Disallowed JWT algorithm: {:?}",
                header.alg
            )));
        }

        let kid = header.kid.as_ref().ok_or_else(|| {
            ExternalAuthError::TokenValidationFailed("No kid in token header".into())
        })?;

        // Find the matching key in JWKS
        let jwk = jwks
            .find(kid)
            .ok_or_else(|| ExternalAuthError::UnknownSigningKey(kid.clone()))?;

        let decoding_key = DecodingKey::from_jwk(jwk)
            .map_err(|e| ExternalAuthError::TokenValidationFailed(e.to_string()))?;

        // Configure validation — alg is gated by `jwt_alg_is_allowed`
        // above, so header.alg is a safe public-key algorithm at this
        // point. The JWKS key's own `alg` field further constrains.
        let validation = id_token_validation(header.alg, &self.client_id, &self.issuer_url);

        let token_data = decode::<IdTokenClaims>(token, &decoding_key, &validation)
            .map_err(|e| ExternalAuthError::TokenValidationFailed(e.to_string()))?;

        // Validate nonce (OIDC replay protection)
        if let Some(ref expected_nonce) = pending.nonce {
            match &token_data.claims.nonce {
                Some(actual_nonce) if actual_nonce == expected_nonce => {}
                Some(_) => {
                    return Err(ExternalAuthError::TokenValidationFailed(
                        "Nonce mismatch".into(),
                    ));
                }
                None => {
                    return Err(ExternalAuthError::TokenValidationFailed(
                        "Missing nonce in ID token".into(),
                    ));
                }
            }
        }

        Ok(token_data.claims)
    }
}

/// ID-token validation rules: audience = our client id, issuer pinned to
/// the CONFIGURED issuer_url (not whatever the discovery doc claimed;
/// `fetch_discovery` already enforces `issuers_match(doc.issuer,
/// issuer_url)`, and pinning here keeps the property local).
fn id_token_validation(
    alg: jsonwebtoken::Algorithm,
    client_id: &str,
    issuer_url: &str,
) -> Validation {
    let mut validation = Validation::new(alg);
    validation.set_audience(&[client_id]);
    // Both slash forms of the ONE configured URL: the same tolerance as
    // `issuers_match`, so an IdP whose `iss` carries the trailing slash
    // (as its discovery doc did) validates. The host stays pinned.
    let bare = super::IssuerId::parse(issuer_url);
    validation.set_issuer(&[bare.to_string(), format!("{bare}/")]);
    validation
}

/// RFC 8414 §3.3 issuer compare. Allows operator to configure
/// "https://idp.example.com" while the discovery doc returns
/// "https://idp.example.com/" — but rejects any actual host change.
fn issuers_match(a: &str, b: &str) -> bool {
    super::IssuerId::parse(a) == super::IssuerId::parse(b)
}

/// Extract raw claims from an ID token (decode the payload without verification).
/// Used for flexible group mapping against arbitrary claims.
fn extract_raw_claims(token: &str) -> serde_json::Value {
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return serde_json::json!({});
    }
    URL_SAFE_NO_PAD
        .decode(parts[1])
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or(serde_json::json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_raw_claims_valid() {
        // Manually construct a JWT-like token with a payload
        let payload = serde_json::json!({"sub": "123", "email": "test@example.com"});
        let payload_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&payload).unwrap());
        let token = format!("header.{}.signature", payload_b64);
        let claims = extract_raw_claims(&token);
        assert_eq!(claims["sub"], "123");
        assert_eq!(claims["email"], "test@example.com");
    }

    #[test]
    fn test_extract_raw_claims_invalid() {
        let claims = extract_raw_claims("not-a-jwt");
        assert_eq!(claims, serde_json::json!({}));
    }

    #[test]
    fn email_verified_omitted_claim_is_fail_closed() {
        // SECURITY: an IdP that omits `email_verified` entirely must map to the
        // identity's `email_verified = false` (fail-closed), so email-based group
        // mappings are NOT granted. A regression to `unwrap_or(true)` here would
        // silently re-open the unverified-email → group-grant hole.
        let omitted: IdTokenClaims =
            serde_json::from_value(serde_json::json!({"iss":"i","sub":"s","aud":"a"})).unwrap();
        assert_eq!(omitted.email_verified, None);
        assert!(!omitted.email_verified.unwrap_or(false), "omitted ⇒ false");

        let yes: IdTokenClaims = serde_json::from_value(
            serde_json::json!({"iss":"i","sub":"s","aud":"a","email_verified":true}),
        )
        .unwrap();
        assert_eq!(yes.email_verified, Some(true));

        let no: IdTokenClaims = serde_json::from_value(
            serde_json::json!({"iss":"i","sub":"s","aud":"a","email_verified":false}),
        )
        .unwrap();
        assert_eq!(no.email_verified, Some(false));
    }

    #[test]
    fn test_extract_raw_claims_nested_objects() {
        let payload = serde_json::json!({
            "sub": "123",
            "org": {"id": "acme", "roles": ["admin"]},
            "groups": ["engineering", "backend"]
        });
        let payload_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&payload).unwrap());
        let token = format!("h.{}.s", payload_b64);
        let claims = extract_raw_claims(&token);
        assert_eq!(claims["org"]["id"], "acme");
        assert_eq!(claims["groups"][0], "engineering");
    }

    #[test]
    fn test_extract_raw_claims_empty_payload() {
        let payload_b64 = URL_SAFE_NO_PAD.encode(b"{}");
        let token = format!("h.{}.s", payload_b64);
        let claims = extract_raw_claims(&token);
        assert_eq!(claims, serde_json::json!({}));
    }

    #[test]
    fn test_extract_raw_claims_corrupt_base64() {
        let token = "header.!!!not-valid-base64!!!.sig";
        let claims = extract_raw_claims(token);
        assert_eq!(claims, serde_json::json!({}));
    }

    #[test]
    fn test_pkce_verifier_format() {
        // Verify PKCE verifier is URL-safe base64, correct length
        let mut verifier_bytes = [0u8; 32];
        rand::rng().fill(&mut verifier_bytes);
        let verifier = URL_SAFE_NO_PAD.encode(verifier_bytes);
        assert!(verifier.len() >= 43, "PKCE verifier should be >= 43 chars");
        // Verify it only contains URL-safe chars
        assert!(verifier
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
    }

    #[test]
    fn test_pkce_s256_challenge() {
        // Verify S256: challenge = BASE64URL(SHA256(verifier))
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let challenge = Sha256::digest(verifier.as_bytes());
        let encoded = URL_SAFE_NO_PAD.encode(challenge);
        // This is deterministic — verify it's a valid base64url string
        assert!(!encoded.is_empty());
        assert!(encoded
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
    }

    /// Discovery accepts a doc issuer that differs from the configured URL
    /// only by a trailing slash, and the IdP stamps that exact issuer into
    /// `iss`. The token check must accept it too, or every login fails.
    #[test]
    fn id_token_issuer_tolerates_the_trailing_slash_discovery_accepts() {
        // A real HS256 signature: only the issuer check can refuse the token.
        const SECRET: &[u8] = b"0123456789abcdef0123456789abcdef";
        let token_with_iss = |iss: &str| {
            jsonwebtoken::encode(
                &jsonwebtoken::Header::new(jsonwebtoken::Algorithm::HS256),
                &serde_json::json!({"iss": iss, "aud": "dgp", "exp": 4_000_000_000u64}),
                &jsonwebtoken::EncodingKey::from_secret(SECRET).unwrap(),
            )
            .unwrap()
        };
        let check = |configured: &str, iss: &str| {
            let v = id_token_validation(jsonwebtoken::Algorithm::HS256, "dgp", configured);
            let key = DecodingKey::from_secret(SECRET).unwrap();
            decode::<serde_json::Value>(&token_with_iss(iss), &key, &v).is_ok()
        };
        assert!(check("https://idp.example.com", "https://idp.example.com/"));
        assert!(check("https://idp.example.com/", "https://idp.example.com"));
        assert!(check("https://idp.example.com", "https://idp.example.com"));
        // Still pinned: another host or path is refused.
        assert!(!check(
            "https://idp.example.com",
            "https://evil.example.com/"
        ));
        assert!(!check(
            "https://idp.example.com",
            "https://idp.example.com/tenant"
        ));
    }

    /// A token whose `kid` is not in the JWKS gives the typed
    /// `UnknownSigningKey`: it is the ONLY trigger of the key-rotation
    /// rediscovery in `exchange_code`. Any other variant here (a `map_err`
    /// on the `find` miss) stops the retry and a rotation blocks logins.
    #[test]
    fn a_kid_missing_from_the_jwks_is_an_unknown_signing_key() {
        let enc = |v: serde_json::Value| URL_SAFE_NO_PAD.encode(v.to_string());
        let token_with_kid = |kid: Option<&str>| {
            let mut header = serde_json::json!({"alg": "RS256"});
            if let Some(k) = kid {
                header["kid"] = serde_json::json!(k);
            }
            format!(
                "{}.{}.{}",
                enc(header),
                enc(serde_json::json!({"iss": "https://idp.example", "aud": "c"})),
                URL_SAFE_NO_PAD.encode(b"sig")
            )
        };
        let p = OidcProvider::new(
            "p".into(),
            "c".into(),
            "s".into(),
            "https://idp.example".into(),
            "openid".into(),
            ProviderSettings::of(serde_json::json!({})),
        );
        let pending = PendingAuth {
            provider_name: "p".into(),
            provider_uid: None,
            nonce: None,
            pkce_verifier: None,
            created_at: std::time::Instant::now(),
            client_ip: None,
            redirect_to: None,
        };
        let empty = jsonwebtoken::jwk::JwkSet { keys: Vec::new() };
        match p.validate_id_token(&token_with_kid(Some("k")), &empty, &pending) {
            Err(ExternalAuthError::UnknownSigningKey(k)) => assert_eq!(k, "k"),
            other => panic!("expected UnknownSigningKey, got {other:?}"),
        }
        // No `kid` at all is a malformed token, not a rotation: no retry.
        assert!(matches!(
            p.validate_id_token(&token_with_kid(None), &empty, &pending),
            Err(ExternalAuthError::TokenValidationFailed(_))
        ));
    }

    #[test]
    fn google_shows_its_account_chooser_unless_configured_otherwise() {
        use serde_json::json;
        let g = "https://accounts.google.com";
        assert_eq!(
            prompt_param(g, &ProviderSettings::of(json!({}))).as_deref(),
            Some("select_account")
        );
        assert_eq!(
            prompt_param(&format!("{g}/"), &ProviderSettings::of(json!({}))).as_deref(),
            Some("select_account")
        );
        assert_eq!(
            prompt_param(g, &ProviderSettings::of(json!({"prompt": ""}))),
            None,
            "empty opts out"
        );
        assert_eq!(
            prompt_param(
                g,
                &ProviderSettings::of(json!({"prompt": "consent select_account"}))
            )
            .as_deref(),
            Some("consent select_account")
        );
        // Other providers send none unless configured.
        let okta = "https://acme.okta.com";
        assert_eq!(prompt_param(okta, &ProviderSettings::of(json!({}))), None);
        assert_eq!(
            prompt_param(
                "https://accounts.google.com.evil.example",
                &ProviderSettings::of(json!({}))
            ),
            None
        );
        assert_eq!(
            prompt_param(okta, &ProviderSettings::of(json!({"prompt": "login"}))).as_deref(),
            Some("login")
        );
    }

    #[test]
    fn net_policy_reads_the_provider_settings() {
        use serde_json::json;
        assert_eq!(
            OidcNetPolicy::from_settings(None).unwrap(),
            OidcNetPolicy::default()
        );
        let p = OidcNetPolicy::from_settings(Some(&ProviderSettings::of(json!({
            "allow_local": true, "ca_cert_path": " /etc/ca.pem "
        }))))
        .unwrap();
        assert!(p.allow_local);
        assert_eq!(p.ca_cert_path.as_deref(), Some("/etc/ca.pem"));
        assert_eq!(p.url_kind(), UrlKind::BackendDev);
        // Settings refused at load (an unknown key in a stored row) are an error.
        let stored =
            ProviderSettings::from_stored(r#"{"allow_local": true, "allowed_domains": ["x"]}"#);
        let e = OidcNetPolicy::from_settings(Some(&stored)).unwrap_err();
        assert!(e.contains("allowed_domains"), "{e}");
    }

    #[test]
    fn provider_validation_applies_the_allow_local_policy() {
        use serde_json::json;
        let local = ProviderSettings::of(json!({"allow_local": true}));
        // Private and http:// issuers need allow_local.
        for url in [
            "https://10.0.0.5",
            "http://idp.corp.example",
            "https://127.0.0.1:8443",
        ] {
            let err = validate_provider_config(Some(url), None, false).unwrap_err();
            assert!(err.contains("allow_local"), "{url}: {err}");
            validate_provider_config(Some(url), Some(&local), false)
                .unwrap_or_else(|e| panic!("{url} with allow_local: {e}"));
        }
        // Metadata never.
        assert!(
            validate_provider_config(Some("http://169.254.169.254"), Some(&local), false).is_err()
        );
        validate_provider_config(Some("https://accounts.google.com"), None, false).unwrap();
        // A CA file that is missing, or holds no certificate, is refused.
        let missing = ProviderSettings::of(json!({"ca_cert_path": "/nonexistent/ca.pem"}));
        assert!(validate_provider_config(None, Some(&missing), true).is_err());
        assert!(validate_provider_config(None, Some(&missing), false).is_ok());
        let dir = tempfile::tempdir().unwrap();
        let junk = dir.path().join("junk.pem");
        std::fs::write(&junk, "not a certificate").unwrap();
        let cfg = ProviderSettings::of(json!({"ca_cert_path": junk.display().to_string()}));
        assert!(validate_provider_config(None, Some(&cfg), true).is_err());
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = rcgen::CertificateParams::new(vec!["idp.test".into()])
            .unwrap()
            .self_signed(&key)
            .unwrap();
        let good = dir.path().join("ca.pem");
        std::fs::write(&good, cert.pem()).unwrap();
        let cfg = ProviderSettings::of(json!({"ca_cert_path": good.display().to_string()}));
        validate_provider_config(None, Some(&cfg), true).unwrap();
    }

    #[test]
    fn a_bad_extra_config_fails_every_request_with_its_cause() {
        let p = OidcProvider::new(
            "p".into(),
            "c".into(),
            "s".into(),
            "https://idp.example".into(),
            "openid".into(),
            ProviderSettings::of(serde_json::json!({"ca_cert_path": "/nonexistent/ca.pem"})),
        );
        let err = p.check_config().unwrap_err().to_string();
        assert!(err.contains("/nonexistent/ca.pem"), "{err}");
    }

    #[test]
    fn stored_settings_with_an_unknown_key_fail_every_request() {
        let p = OidcProvider::new(
            "p".into(),
            "c".into(),
            "s".into(),
            "https://idp.example".into(),
            "openid".into(),
            ProviderSettings::from_stored(r#"{"allowed_domains": ["example.com"]}"#),
        );
        let err = p.check_config().unwrap_err().to_string();
        assert!(err.contains("allowed_domains"), "{err}");
        assert!(p.client().is_err(), "no outbound request, so no sign-in");
    }

    #[test]
    fn error_chain_keeps_the_cause() {
        #[derive(Debug)]
        struct Outer(std::io::Error);
        impl std::fmt::Display for Outer {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("error sending request")
            }
        }
        impl std::error::Error for Outer {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }
        let e = Outer(std::io::Error::other(
            "invalid peer certificate: UnknownIssuer",
        ));
        assert_eq!(
            error_chain(&e),
            "error sending request: invalid peer certificate: UnknownIssuer"
        );
    }

    #[test]
    fn issuers_match_handles_trailing_slash() {
        assert!(issuers_match(
            "https://idp.example.com",
            "https://idp.example.com/"
        ));
        assert!(issuers_match(
            "https://idp.example.com/",
            "https://idp.example.com"
        ));
        assert!(issuers_match(
            "https://idp.example.com/tenant",
            "https://idp.example.com/tenant/"
        ));

        // Different host → never match.
        assert!(!issuers_match(
            "https://idp.example.com",
            "https://attacker.com"
        ));
        // Different path → never match.
        assert!(!issuers_match(
            "https://idp.example.com/tenant-a",
            "https://idp.example.com/tenant-b"
        ));
        // Scheme change → never match.
        assert!(!issuers_match(
            "http://idp.example.com",
            "https://idp.example.com"
        ));
    }
}
