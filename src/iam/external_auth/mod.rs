// SPDX-License-Identifier: BUSL-1.1

//! External authentication provider system (OAuth/OIDC, extensible to SAML/LDAP).
//!
//! This module provides a provider-agnostic external auth layer for the admin GUI.
//! External users authenticate via browser redirect (OAuth flow), and are auto-provisioned
//! as local IAM users with generated S3 credentials. The S3 SigV4 wire protocol is unchanged.

pub mod mapping;
pub mod oidc;
pub mod settings;
pub mod types;

/// An OIDC issuer as the proxy compares it: the URL without trailing `/`.
/// The ID-token check, the discovery check and every stored sign-in link use it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IssuerId(String);

impl IssuerId {
    /// The issuer of a URL (`https://idp/`, ` https://idp` and `https://idp` are one issuer).
    pub fn parse(url: &str) -> Self {
        Self(url.trim().trim_end_matches('/').to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for IssuerId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

use parking_lot::RwLock;
use rand::RngExt;
use std::collections::{BTreeSet, HashMap};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::config_db::auth_providers::AuthProviderConfig;

use self::oidc::OidcProvider;
use self::types::{AuthorizationRequest, ExternalAuthError, PendingAuth};

/// The one provider type the provider map loads.
pub const SUPPORTED_PROVIDER_TYPE: &str = "oidc";

/// Save-time check of a provider, for every entry point (admin API create
/// and update, declarative apply): the type must be `oidc` (another type
/// is skipped by [`ExternalAuthManager::rebuild`], so its sign-in would
/// never work), then the OIDC settings must pass
/// `oidc::validate_provider_config`.
pub fn validate_provider(
    provider_type: &str,
    issuer_url: Option<&str>,
    extra_config: Option<&settings::ProviderSettings>,
    check_files: bool,
) -> Result<(), String> {
    if provider_type != SUPPORTED_PROVIDER_TYPE {
        return Err(format!(
            "provider_type '{provider_type}' is not supported: the only provider type is \
             '{SUPPORTED_PROVIDER_TYPE}' (Google, Okta and Azure AD are OIDC issuers)"
        ));
    }
    oidc::validate_provider_config(issuer_url, extra_config, check_files)
}

/// Discover `providers` at once; log each result. Returns how many succeeded.
async fn discover_providers(providers: Vec<Arc<OidcProvider>>) -> usize {
    let results = futures::future::join_all(providers.into_iter().map(|provider| async move {
        match provider.discover().await {
            Ok(()) => {
                tracing::info!("OIDC discovery completed for provider '{}'", provider.name);
                true
            }
            Err(e) => {
                tracing::warn!(
                    "OIDC discovery failed for provider '{}': {}",
                    provider.name,
                    e
                );
                false
            }
        }
    }))
    .await;
    results.into_iter().filter(|ok| *ok).count()
}

/// The error a login start answers for a provider that is not discovered.
/// Pure: `last` is the error of the provider's last discovery, `running`
/// tells whether the background task still retries.
/// - a non-transport error (HTTP 4xx, a refused URL, a bad document) is a
///   `DiscoveryFailed` with its cause: a retry would fail the same way;
/// - a transport error (timeout, refused connection, HTTP 5xx) is a
///   retryable `DiscoveryPending` only while the task runs; with no task,
///   nothing retries, so it is a `DiscoveryFailed`;
/// - no error and no task: nothing is discovering, so it is a failure too.
fn discovery_verdict(last: Option<ExternalAuthError>, running: bool) -> ExternalAuthError {
    match (last, running) {
        (Some(ExternalAuthError::DiscoveryUnreachable(why)), true) => {
            ExternalAuthError::DiscoveryPending(format!(
                "the proxy has not reached the identity provider yet ({why}); it keeps trying \
                 in the background. Try again in a few seconds."
            ))
        }
        (None, true) => ExternalAuthError::DiscoveryPending(
            "the proxy has not reached the identity provider yet; it keeps trying in the \
             background. Try again in a few seconds."
                .into(),
        ),
        (
            Some(
                ExternalAuthError::DiscoveryUnreachable(why)
                | ExternalAuthError::DiscoveryFailed(why),
            ),
            _,
        ) => ExternalAuthError::DiscoveryFailed(why),
        (Some(other), _) => ExternalAuthError::DiscoveryFailed(other.to_string()),
        (None, false) => ExternalAuthError::DiscoveryFailed(
            "the identity provider is not discovered and no discovery is running".into(),
        ),
    }
}

/// Why a stored provider row cannot sign anyone in. `Display`: one
/// sentence for the admin (log, provider list), never for the visitor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unusable {
    Disabled,
    UnsupportedType(String),
    MissingClientId,
    MissingClientSecret,
    MissingIssuer,
    /// The stored `extra_config` does not parse: why.
    SettingsRefused(String),
}

impl std::fmt::Display for Unusable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Disabled => f.write_str("the provider is disabled"),
            Self::UnsupportedType(t) => write!(
                f,
                "provider_type '{t}' is not supported; the only provider type is \
                 '{SUPPORTED_PROVIDER_TYPE}'"
            ),
            Self::MissingClientId => f.write_str("the client ID is not set"),
            Self::MissingClientSecret => f.write_str(
                "the client secret is not set; save the provider with its client secret",
            ),
            Self::MissingIssuer => f.write_str("the issuer URL is not set"),
            Self::SettingsRefused(why) => f.write_str(why),
        }
    }
}

/// What a provider row signs in with. THE rule of a usable row: the
/// provider map, the sign-in gate, the sign-in page and the admin list all
/// use [`SignInSpec::from_row`].
#[derive(Debug, Clone, PartialEq)]
pub struct SignInSpec {
    pub name: String,
    pub client_id: String,
    pub client_secret: String,
    pub issuer_url: String,
    pub scopes: String,
    pub extra_config: settings::ProviderSettings,
}

impl SignInSpec {
    /// Pure: the spec of a row, or why the row cannot sign anyone in.
    pub fn from_row(row: &AuthProviderConfig) -> Result<Self, Unusable> {
        let set = |v: &Option<String>| v.as_ref().filter(|s| !s.trim().is_empty()).cloned();
        if !row.enabled {
            return Err(Unusable::Disabled);
        }
        if row.provider_type != SUPPORTED_PROVIDER_TYPE {
            return Err(Unusable::UnsupportedType(row.provider_type.clone()));
        }
        let extra_config = row.extra_config.clone().unwrap_or_default();
        if let Some(why) = extra_config.refusal() {
            return Err(Unusable::SettingsRefused(why.to_string()));
        }
        Ok(Self {
            name: row.name.to_string(),
            client_id: set(&row.client_id).ok_or(Unusable::MissingClientId)?,
            // A blank secret (a restore of an env-sourced one) is none.
            client_secret: set(&row.client_secret).ok_or(Unusable::MissingClientSecret)?,
            issuer_url: set(&row.issuer_url).ok_or(Unusable::MissingIssuer)?,
            scopes: row.scopes.clone(),
            extra_config,
        })
    }
}

/// Why a sign-in does not go through a provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInBlocked {
    /// No row of this name.
    NoRow,
    /// The current row cannot sign in.
    Unusable(Unusable),
    /// The current row can sign in, but the provider in memory was not built
    /// from it: a write skipped the rebuild. The caller republishes the set.
    Stale,
}

impl std::fmt::Display for SignInBlocked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoRow => f.write_str("no provider of this name is stored"),
            Self::Unusable(why) => why.fmt(f),
            Self::Stale => f.write_str(
                "the loaded provider does not match its stored row; the provider set is reloaded",
            ),
        }
    }
}

/// THE sign-in gate (fail closed): `provider` may sign in only if the
/// CURRENT stored `row` is usable and `provider` was built from exactly it.
/// Returns the admitted row.
pub fn admit_sign_in<'a>(
    row: Option<&'a AuthProviderConfig>,
    provider: Option<&OidcProvider>,
) -> Result<&'a AuthProviderConfig, SignInBlocked> {
    let row = row.ok_or(SignInBlocked::NoRow)?;
    let spec = SignInSpec::from_row(row).map_err(SignInBlocked::Unusable)?;
    match provider {
        Some(p) if p.built_from(&spec) => Ok(row),
        _ => Err(SignInBlocked::Stale),
    }
}

/// TTL for pending OAuth flows (5 minutes).
const PENDING_AUTH_TTL: Duration = Duration::from_secs(300);

/// Bound on pending OAuth flows. Every `GET /oauth/authorize/<provider>`
/// adds one, unauthenticated; without a bound, a client that sends them in
/// a loop grows the map for the whole TTL. Far above any real login rate.
const MAX_PENDING_AUTH: usize = 10_000;

/// Manages external authentication providers and pending OAuth flows.
pub struct ExternalAuthManager {
    /// Configured providers keyed by name.
    providers: RwLock<HashMap<String, Arc<OidcProvider>>>,
    /// Pending OAuth flows keyed by state token.
    pending: RwLock<HashMap<String, PendingAuth>>,
    /// Pending flows evicted because the map was full (log throttle).
    pending_evicted: std::sync::atomic::AtomicU64,
    /// True while the background discovery task runs (the single flight).
    discovery_running: std::sync::atomic::AtomicBool,
    /// Wakes the running task after a rebuild swapped the providers.
    discovery_kick: tokio::sync::Notify,
    /// The sessions that a provider's issuer change ends.
    sessions: Arc<crate::session::SessionStore>,
    /// Per row id (disabled rows too): its issuer at the last rebuild and every
    /// name it had since its last issuer change (sessions carry the name).
    issuers: RwLock<HashMap<i64, (BTreeSet<String>, IssuerId)>>,
}

impl ExternalAuthManager {
    /// Create a new manager with no providers configured.
    pub fn new(sessions: Arc<crate::session::SessionStore>) -> Self {
        Self {
            providers: RwLock::new(HashMap::new()),
            pending: RwLock::new(HashMap::new()),
            pending_evicted: Default::default(),
            discovery_running: Default::default(),
            discovery_kick: Default::default(),
            sessions,
            issuers: RwLock::new(HashMap::new()),
        }
    }

    /// End the sessions of every provider whose issuer changed since the last
    /// rebuild (matched by row id and by name), and of every row that is gone.
    /// Every provider writer reaches it.
    fn end_sessions_of_changed_issuers(&self, configs: &[AuthProviderConfig]) {
        let mut issuers = self.issuers.write();
        let before = std::mem::take(&mut *issuers);
        let mut ended = BTreeSet::new();
        for c in configs {
            let (name, issuer) = (c.name.to_string(), c.issuer());
            let mut names = BTreeSet::from([name.clone()]);
            let by_name = before.values().filter(|(n, _)| n.contains(&name));
            let mut changed = false;
            for (old_names, old_issuer) in before.get(&c.id).into_iter().chain(by_name) {
                names.extend(old_names.iter().cloned());
                changed |= *old_issuer != issuer;
            }
            if changed {
                ended.append(&mut names);
                names.insert(name);
            }
            issuers.insert(c.id, (names, issuer));
        }
        for (id, (names, _)) in &before {
            if !issuers.contains_key(id) {
                ended.extend(names.iter().cloned());
            }
        }
        drop(issuers);
        for name in ended {
            let n = self.sessions.revoke_external_provider(&name);
            tracing::info!("Provider '{name}': issuer changed or row gone, {n} session(s) ended");
        }
    }

    /// Rebuild from the providers in `db`. A failed read changes nothing (no
    /// provider, session or issuer memory) and is logged; else the provider count.
    pub fn rebuild_from_db(&self, db: &crate::config_db::ConfigDb, context: &str) -> Option<usize> {
        match db.load_auth_providers() {
            Ok(providers) => {
                self.rebuild(&providers);
                Some(providers.len())
            }
            Err(e) => {
                tracing::error!("{context}: OAuth providers not rebuilt, the read failed: {e}");
                None
            }
        }
    }

    /// Rebuild the provider map from ConfigDb records: only the rows that
    /// [`SignInSpec::from_row`] admits. Called at boot and after every
    /// provider write; a sign-in still checks the current row ([`admit_sign_in`]).
    pub fn rebuild(&self, configs: &[AuthProviderConfig]) {
        self.end_sessions_of_changed_issuers(configs);
        let mut providers = HashMap::new();
        for config in configs {
            match SignInSpec::from_row(config) {
                Ok(spec) => {
                    providers.insert(
                        config.name.to_string(),
                        Arc::new(OidcProvider::from_spec(spec)),
                    );
                }
                Err(Unusable::Disabled) => {}
                Err(why) => {
                    tracing::warn!("Provider '{}' cannot sign in: {why}", config.name);
                }
            }
        }
        *self.providers.write() = providers;
        // Invalidate all pending OAuth flows — they hold references to old provider configs
        // (client_id, secrets) that may no longer match. Users will need to restart the flow.
        let cleared = self.pending.write().len();
        self.pending.write().clear();
        if cleared > 0 {
            tracing::info!(
                "Cleared {} pending OAuth flow(s) after provider rebuild",
                cleared
            );
        }
    }

    /// The providers whose discovery is missing or older than the cache TTL.
    fn undiscovered(&self) -> Vec<Arc<OidcProvider>> {
        self.providers
            .read()
            .values()
            .filter(|p| !p.is_discovery_cached())
            .cloned()
            .collect()
    }

    /// True while the background discovery task runs.
    pub fn discovery_running(&self) -> bool {
        self.discovery_running
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Discover the providers in the BACKGROUND. EVERY caller that publishes
    /// a provider set (boot, config sync, admin edit, backup restore) calls
    /// this and never awaits a discovery: a hanging identity provider must
    /// not stall them. The server serves at once; until a provider is
    /// discovered, its login start answers a retryable `DiscoveryPending`
    /// (or `DiscoveryFailed` with the cause when a retry cannot help).
    ///
    /// Single flight: a call while the task runs starts no second task, it
    /// wakes the running one (the providers it must retry are the ones
    /// published now, read afresh each round). A call after the task ended
    /// starts a new one. The task retries with backoff (5 s, doubling to
    /// 5 min), ends when every provider is discovered or none is left, and
    /// bumps the version counter after a round that published new state.
    pub fn spawn_discovery(self: &Arc<Self>) {
        use std::sync::atomic::Ordering::SeqCst;
        if self.discovery_running.swap(true, SeqCst) {
            self.discovery_kick.notify_one();
            return;
        }
        let manager = Arc::clone(self);
        crate::background::spawn_supervised("oidc-discovery", move || {
            let manager = Arc::clone(&manager);
            async move { manager.discovery_loop().await }
        });
    }

    async fn discovery_loop(&self) {
        use std::sync::atomic::Ordering::SeqCst;
        const FIRST_WAIT: Duration = Duration::from_secs(5);
        let mut wait = FIRST_WAIT;
        loop {
            let pending = self.undiscovered();
            if pending.is_empty() {
                self.discovery_running.store(false, SeqCst);
                // A rebuild that raced the clear: its caller either saw
                // `false` and started a task (the swap below then returns
                // true), or saw `true` and kicked us (we take the flag back).
                if self.undiscovered().is_empty() || self.discovery_running.swap(true, SeqCst) {
                    return;
                }
                continue;
            }
            if discover_providers(pending).await > 0 {
                // After the discovered state is published.
                crate::api::admin::external_auth::bump_ext_auth_version();
            }
            tokio::select! {
                () = tokio::time::sleep(wait) => {
                    wait = (wait * 2).min(Duration::from_secs(300));
                }
                () = self.discovery_kick.notified() => wait = FIRST_WAIT,
            }
        }
    }

    /// Get a provider by name.
    pub fn get_provider(&self, name: &str) -> Option<Arc<OidcProvider>> {
        self.providers.read().get(name).cloned()
    }

    /// Get all provider names (for whoami response).
    pub fn provider_names(&self) -> Vec<String> {
        self.providers.read().keys().cloned().collect()
    }

    /// Check if any providers are configured.
    pub fn has_providers(&self) -> bool {
        !self.providers.read().is_empty()
    }

    /// Initiate an OAuth authorization flow.
    /// Generates state token, stores pending auth, returns the authorization URL.
    pub fn initiate_auth(
        &self,
        provider_name: &str,
        redirect_uri: &str,
        client_ip: Option<IpAddr>,
        next_url: Option<String>,
        provider_uid: Option<String>,
    ) -> Result<AuthorizationRequest, ExternalAuthError> {
        let provider = self
            .get_provider(provider_name)
            .ok_or_else(|| ExternalAuthError::ProviderNotFound(provider_name.to_string()))?;

        // Ensure discovery is cached
        if !provider.is_discovery_cached() {
            return Err(discovery_verdict(
                provider.last_discovery_error(),
                self.discovery_running(),
            ));
        }

        // Generate state token (32 bytes = 64 hex chars)
        let mut state_bytes = [0u8; 32];
        crate::security::os_rng().fill(&mut state_bytes);
        let state = hex::encode(state_bytes);

        let auth_req = provider.authorization_url(redirect_uri, &state)?;

        // Store pending auth for callback validation
        self.insert_pending(
            state.clone(),
            PendingAuth {
                provider_name: provider_name.to_string(),
                provider_uid,
                nonce: auth_req.nonce.clone(),
                pkce_verifier: auth_req.pkce_verifier.clone(),
                created_at: Instant::now(),
                client_ip,
                redirect_to: next_url,
            },
        );

        Ok(auth_req)
    }

    /// Store one pending flow, within [`MAX_PENDING_AUTH`]: a full map drops
    /// its expired flows, then its oldest one. The evicted user's login
    /// fails with `InvalidState` and can start again.
    fn insert_pending(&self, state: String, auth: PendingAuth) {
        let mut pending = self.pending.write();
        if pending.len() >= MAX_PENDING_AUTH {
            pending.retain(|_, a| a.created_at.elapsed() < PENDING_AUTH_TTL);
        }
        if pending.len() >= MAX_PENDING_AUTH {
            if let Some(oldest) = pending
                .iter()
                .min_by_key(|(_, a)| a.created_at)
                .map(|(k, _)| k.clone())
            {
                pending.remove(&oldest);
            }
            let n = 1 + self
                .pending_evicted
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            // Throttled: 1st, 2nd, 4th, 8th, ... eviction.
            if n.is_power_of_two() {
                tracing::warn!(
                    "SECURITY | event=oauth_pending_full | max={MAX_PENDING_AUTH} | evicted_total={n} — oldest pending OAuth logins dropped"
                );
            }
        }
        pending.insert(state, auth);
    }

    /// Validate and consume a pending OAuth flow by state token.
    /// Returns the PendingAuth if valid, removes it from the pending map.
    pub fn consume_pending(&self, state: &str) -> Result<PendingAuth, ExternalAuthError> {
        let mut pending = self.pending.write();
        match pending.remove(state) {
            Some(auth) if auth.created_at.elapsed() < PENDING_AUTH_TTL => Ok(auth),
            Some(_) => Err(ExternalAuthError::InvalidState),
            None => Err(ExternalAuthError::InvalidState),
        }
    }

    /// Clean up expired pending auth entries.
    pub fn cleanup_expired_pending(&self) {
        self.pending
            .write()
            .retain(|_, auth| auth.created_at.elapsed() < PENDING_AUTH_TTL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config_db::auth_providers::AuthProviderConfig;

    fn make_provider_config(name: &str, enabled: bool) -> AuthProviderConfig {
        AuthProviderConfig {
            id: 1,
            name: name.parse().unwrap(),
            provider_type: "oidc".into(),
            enabled,
            priority: 0,
            display_name: Some(name.into()),
            client_id: Some("cid".into()),
            client_secret: Some("csec".into()),
            issuer_url: Some("https://accounts.google.com".into()),
            scopes: "openid email".into(),
            extra_config: None,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    fn make_pending_auth(provider: &str, created_at: std::time::Instant) -> types::PendingAuth {
        types::PendingAuth {
            provider_name: provider.into(),
            provider_uid: None,
            nonce: None,
            pkce_verifier: None,
            created_at,
            client_ip: None,
            redirect_to: None,
        }
    }

    /// A provider whose client secret is blank (a restore of an env-sourced
    /// one) is not built, as when it has none.
    #[test]
    fn a_provider_with_a_blank_client_secret_is_skipped() {
        let mgr = ExternalAuthManager::new(Default::default());
        for secret in [None, Some(""), Some("  ")] {
            let mut p = make_provider_config("corp", true);
            p.client_secret = secret.map(str::to_string);
            mgr.rebuild(&[p]);
            assert!(mgr.get_provider("corp").is_none(), "{secret:?}");
        }
        mgr.rebuild(&[make_provider_config("corp", true)]);
        assert!(mgr.get_provider("corp").is_some());
    }

    /// THE gate: a sign-in passes only with a usable current row and a
    /// provider built from exactly that row.
    #[test]
    fn the_sign_in_gate_follows_the_current_row() {
        let mgr = ExternalAuthManager::new(Default::default());
        let row = make_provider_config("corp", true);
        mgr.rebuild(std::slice::from_ref(&row));
        let loaded = mgr.get_provider("corp").expect("built");
        assert!(admit_sign_in(Some(&row), Some(&loaded)).is_ok_and(|r| r.name == "corp"));
        let admit = |r: Option<&AuthProviderConfig>, p: Option<&OidcProvider>| {
            admit_sign_in(r, p).map(drop)
        };
        assert_eq!(admit(None, Some(&loaded)), Err(SignInBlocked::NoRow));
        assert_eq!(admit(Some(&row), None), Err(SignInBlocked::Stale));

        let changed = |f: &dyn Fn(&mut AuthProviderConfig)| {
            let mut r = row.clone();
            f(&mut r);
            admit_sign_in(Some(&r), Some(&loaded)).map(drop)
        };
        let refused = settings::ProviderSettings::from_stored(r#"{"allowed_domains":["a"]}"#);
        let blocked = |u: Unusable| Err(SignInBlocked::Unusable(u));
        assert_eq!(changed(&|r| r.enabled = false), blocked(Unusable::Disabled));
        assert!(matches!(
            changed(&|r| r.extra_config = Some(refused.clone())),
            Err(SignInBlocked::Unusable(Unusable::SettingsRefused(why))) if why.contains("allowed_domains")
        ));
        assert_eq!(
            changed(&|r| r.client_secret = Some(" ".into())),
            blocked(Unusable::MissingClientSecret)
        );
        assert_eq!(
            changed(&|r| r.client_id = None),
            blocked(Unusable::MissingClientId)
        );
        assert_eq!(
            changed(&|r| r.issuer_url = None),
            blocked(Unusable::MissingIssuer)
        );
        assert_eq!(
            changed(&|r| r.provider_type = "saml".into()),
            blocked(Unusable::UnsupportedType("saml".into()))
        );
        // A usable row the loaded provider was not built from.
        for f in [
            &(|r: &mut AuthProviderConfig| r.client_secret = Some("new".into()))
                as &dyn Fn(&mut AuthProviderConfig),
            &|r| r.issuer_url = Some("https://other.example".into()),
            &|r| r.scopes = "openid".into(),
            &|r| {
                r.extra_config = Some(settings::ProviderSettings::of(
                    serde_json::json!({"provision_unmapped": true}),
                ))
            },
        ] {
            assert_eq!(changed(f), Err(SignInBlocked::Stale));
        }
        // The map holds only usable rows.
        let mut bad = row.clone();
        bad.extra_config = Some(refused);
        mgr.rebuild(&[bad]);
        assert!(mgr.get_provider("corp").is_none());
    }

    /// The login-start answer for a provider that is not discovered.
    #[test]
    fn the_login_start_verdict_table() {
        use ExternalAuthError::{
            DiscoveryFailed as F, DiscoveryPending as P, DiscoveryUnreachable as U,
        };
        let u = || Some(U("timed out".into()));
        let f = || Some(F("HTTP 404 Not Found from https://idp/x".into()));
        // (last error, task running) -> pending?
        let cases = [
            (u(), true, true),
            (None, true, true),
            // no task retries: a transport error is a failure the user must see
            (u(), false, false),
            (None, false, false),
            // a retry cannot cure it: always a failure, with the cause
            (f(), true, false),
            (f(), false, false),
        ];
        for (last, running, pending) in cases {
            let verdict = discovery_verdict(last, running);
            assert_eq!(
                matches!(verdict, P(_)),
                pending,
                "{verdict:?} running={running}"
            );
            assert!(matches!(verdict, P(_) | F(_)), "{verdict:?}");
        }
        match discovery_verdict(f(), true) {
            F(m) => assert!(m.contains("404"), "{m}"),
            other => panic!("{other:?}"),
        }
    }

    /// An identity provider that answers every request with 404 and counts
    /// the requests. Returns its issuer URL and the counter.
    fn not_found_idp() -> (String, Arc<std::sync::atomic::AtomicUsize>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let issuer = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = Arc::clone(&hits);
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        });
        (issuer, hits)
    }

    fn local_provider(name: &str, issuer: &str) -> AuthProviderConfig {
        let mut config = make_provider_config(name, true);
        config.issuer_url = Some(issuer.into());
        config.extra_config = Some(settings::ProviderSettings::of(
            serde_json::json!({ "allow_local": true }),
        ));
        config
    }

    /// A rebuild ends the sessions of a provider whose issuer changed, under
    /// its old and its new name; a rename or another field keeps them.
    #[test]
    fn a_rebuild_ends_the_sessions_of_a_changed_issuer() {
        use crate::session::{AuthMethod, SessionKind, SessionStore};
        let sessions = Arc::new(SessionStore::new());
        let mgr = ExternalAuthManager::new(sessions.clone());
        let login = |provider: &str| {
            sessions.create_session(
                None,
                AuthMethod::External {
                    provider_name: provider.into(),
                    user: crate::iam::user_ref::UserRef::bound_for_tests(1),
                },
                SessionKind::S3BrowserLift,
            )
        };
        let live = |t: &str| sessions.validate(t, None);
        let mut corp = make_provider_config("corp", true);
        let (a, b) = (login("corp"), login("other"));
        mgr.rebuild(std::slice::from_ref(&corp));
        assert!(live(&a) && live(&b), "the first rebuild ends nothing");

        corp.name = "corp2".parse().unwrap();
        corp.scopes = "openid".into();
        mgr.rebuild(std::slice::from_ref(&corp));
        assert!(live(&a), "a rename keeps the sessions");

        let c = login("corp2");
        corp.issuer_url = Some("https://accounts.google.com/".into());
        mgr.rebuild(std::slice::from_ref(&corp));
        assert!(live(&a) && live(&c), "`x/` and `x` are one issuer");

        corp.name = "corp3".parse().unwrap();
        corp.issuer_url = Some("https://idp.example.com".into());
        mgr.rebuild(std::slice::from_ref(&corp));
        assert!(!live(&c), "the old name's session ends");
        assert!(!live(&a), "so does a session of a name before a rename");
        assert!(live(&b), "another provider keeps its sessions");
        let d = login("corp3");
        corp.issuer_url = Some("https://idp-b.example.com".into());
        corp.id = 9;
        mgr.rebuild(std::slice::from_ref(&corp));
        assert!(!live(&d), "a new id with the same name is matched by name");
        let e = login("corp3");
        corp.name = "corp4".parse().unwrap();
        corp.id = 10;
        mgr.rebuild(std::slice::from_ref(&corp));
        assert!(
            !live(&e),
            "a gone row ends its sessions, issuer change or not"
        );
        let f = login("corp4");
        mgr.rebuild(&[]);
        assert!(!live(&f), "so does a delete of every row");
    }

    use crate::test_wait::until;

    /// Single flight: calls while the task runs start no second task; the
    /// running task retries the providers a rebuild swapped in (not the
    /// stale ones); a call after the task ended starts a new task; a
    /// permanent error (HTTP 404) reaches the login start as a failure.
    #[tokio::test]
    async fn discovery_is_one_task_that_follows_the_rebuilt_providers() {
        use std::sync::atomic::Ordering::SeqCst;
        let (issuer_a, hits_a) = not_found_idp();
        let (issuer_b, hits_b) = not_found_idp();
        let mgr = Arc::new(ExternalAuthManager::new(Default::default()));

        mgr.rebuild(&[local_provider("corp", &issuer_a)]);
        for _ in 0..3 {
            mgr.spawn_discovery();
        }
        assert!(mgr.discovery_running());
        until("first round", || hits_a.load(SeqCst) >= 1).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        // One task: round one, plus at most one round for the coalesced
        // wake-up. Three stacked tasks would send three requests at once.
        assert!(
            hits_a.load(SeqCst) <= 2,
            "stacked tasks: {}",
            hits_a.load(SeqCst)
        );
        // A 404 cannot be cured: the login start says so, with the cause.
        match mgr.initiate_auth("corp", "https://proxy/cb", None, None, None) {
            Err(ExternalAuthError::DiscoveryFailed(m)) => assert!(m.contains("404"), "{m}"),
            other => panic!("{other:?}"),
        }

        // A rebuild swaps the provider; the running task follows at once
        // (not after its backoff) and leaves the stale one alone.
        let stale = hits_a.load(SeqCst);
        mgr.rebuild(&[local_provider("corp", &issuer_b)]);
        mgr.spawn_discovery();
        until("the new provider is tried", || hits_b.load(SeqCst) >= 1).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(hits_a.load(SeqCst), stale, "the stale provider was retried");

        // No provider left: the task ends, and a later call starts a new one.
        mgr.rebuild(&[]);
        mgr.spawn_discovery();
        until("the task ends", || !mgr.discovery_running()).await;
        let before = hits_b.load(SeqCst);
        mgr.rebuild(&[local_provider("corp", &issuer_b)]);
        mgr.spawn_discovery();
        assert!(mgr.discovery_running());
        until("a new task runs", || hits_b.load(SeqCst) > before).await;
    }

    /// A flood of authorize requests cannot grow the pending map past its
    /// bound; the oldest flow goes first, the newest survive.
    #[test]
    fn pending_auth_map_is_bounded_and_evicts_the_oldest() {
        let mgr = ExternalAuthManager::new(Default::default());
        let t0 = std::time::Instant::now();
        for i in 0..MAX_PENDING_AUTH + 5 {
            mgr.insert_pending(
                format!("s{i}"),
                make_pending_auth("corp", t0 + Duration::from_millis(i as u64)),
            );
        }
        let pending = mgr.pending.read();
        assert_eq!(pending.len(), MAX_PENDING_AUTH);
        assert!(!pending.contains_key("s0") && !pending.contains_key("s4"));
        assert!(pending.contains_key("s5"));
        assert!(pending.contains_key(&format!("s{}", MAX_PENDING_AUTH + 4)));
    }

    #[test]
    fn test_new_manager_has_no_providers() {
        let mgr = ExternalAuthManager::new(Default::default());
        assert!(!mgr.has_providers());
        assert!(mgr.provider_names().is_empty());
    }

    #[test]
    fn test_rebuild_with_enabled_provider() {
        let mgr = ExternalAuthManager::new(Default::default());
        mgr.rebuild(&[make_provider_config("google", true)]);
        assert!(mgr.has_providers());
        assert_eq!(mgr.provider_names().len(), 1);
        assert!(mgr.get_provider("google").is_some());
    }

    #[test]
    fn test_rebuild_skips_disabled_providers() {
        let mgr = ExternalAuthManager::new(Default::default());
        mgr.rebuild(&[make_provider_config("google", false)]);
        assert!(!mgr.has_providers());
        assert!(mgr.get_provider("google").is_none());
    }

    #[test]
    fn test_rebuild_skips_incomplete_providers() {
        let mgr = ExternalAuthManager::new(Default::default());
        let mut config = make_provider_config("broken", true);
        config.client_id = None; // Missing required field
        mgr.rebuild(&[config]);
        assert!(!mgr.has_providers());
    }

    #[test]
    fn test_get_provider_unknown() {
        let mgr = ExternalAuthManager::new(Default::default());
        assert!(mgr.get_provider("nonexistent").is_none());
    }

    #[test]
    fn test_consume_pending_removes_entry() {
        let mgr = ExternalAuthManager::new(Default::default());
        // Manually insert a pending auth
        mgr.pending.write().insert(
            "state-123".into(),
            make_pending_auth("google", std::time::Instant::now()),
        );

        // Consume it
        let result = mgr.consume_pending("state-123");
        assert!(result.is_ok());
        assert_eq!(result.unwrap().provider_name, "google");

        // Second consume fails
        let result = mgr.consume_pending("state-123");
        assert!(matches!(
            result,
            Err(types::ExternalAuthError::InvalidState)
        ));
    }

    #[test]
    fn test_consume_pending_expired() {
        let mgr = ExternalAuthManager::new(Default::default());
        mgr.pending.write().insert(
            "state-old".into(),
            make_pending_auth(
                "google",
                std::time::Instant::now() - PENDING_AUTH_TTL - Duration::from_secs(1),
            ),
        );

        let result = mgr.consume_pending("state-old");
        assert!(matches!(
            result,
            Err(types::ExternalAuthError::InvalidState)
        ));
    }

    #[test]
    fn test_cleanup_expired_pending() {
        let mgr = ExternalAuthManager::new(Default::default());

        // Fresh entry
        mgr.pending.write().insert(
            "fresh".into(),
            make_pending_auth("google", std::time::Instant::now()),
        );
        // Expired entry
        mgr.pending.write().insert(
            "expired".into(),
            make_pending_auth(
                "google",
                std::time::Instant::now() - PENDING_AUTH_TTL - Duration::from_secs(1),
            ),
        );

        assert_eq!(mgr.pending.read().len(), 2);
        mgr.cleanup_expired_pending();
        assert_eq!(mgr.pending.read().len(), 1);
        assert!(mgr.pending.read().contains_key("fresh"));
    }

    #[test]
    fn test_consume_pending_unknown_state() {
        let mgr = ExternalAuthManager::new(Default::default());
        let result = mgr.consume_pending("nonexistent");
        assert!(matches!(
            result,
            Err(types::ExternalAuthError::InvalidState)
        ));
    }
}
