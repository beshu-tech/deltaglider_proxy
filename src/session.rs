// SPDX-License-Identifier: BUSL-1.1

//! In-memory session store for admin GUI authentication.

use crate::security::os_rng;
use parking_lot::RwLock;
use rand::RngExt;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};
use zeroize::Zeroize;

/// Maximum live sessions of ONE principal; its own oldest is evicted first.
const MAX_SESSIONS_PER_PRINCIPAL: usize = 10;

/// Maximum live bootstrap-password sessions. The bootstrap password is one
/// principal for every operator who knows it, so 10 logged the 11th
/// operator's first colleague out.
const MAX_BOOTSTRAP_SESSIONS: usize = 100;

/// Global memory bound. Only reached by many distinct principals; a new
/// sign-in is then refused, and no live session is ended for it. Bootstrap
/// sessions do not count against it: [`MAX_BOOTSTRAP_SESSIONS`] bounds them.
const MAX_SESSIONS: usize = 1024;

/// Open-mode sessions: no user, so they share one cap and replace only each other.
const MAX_OPEN_SESSIONS: usize = 512;

/// The store holds the most live sessions that it keeps: a new sign-in is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionsFull;

/// Default session TTL: 4 hours (`DGP_SESSION_TTL_HOURS`, at least 1).
fn default_session_ttl() -> Duration {
    crate::config::tuning::current().session_ttl()
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// S3 credentials stored in a server-side session.
/// Held in memory only — never written to disk or localStorage.
#[derive(Clone, Serialize, Deserialize)]
pub struct S3SessionCredentials {
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    pub access_key_id: String,
    pub secret_access_key: String,
}

impl S3SessionCredentials {
    /// Sentinel key pair used by open-mode (`authentication: none`) browser
    /// sessions, where the proxy has no real SigV4 keys. THE single home for
    /// the `"anonymous"` literal — call sites must not duplicate it.
    pub const ANONYMOUS_KEY: &'static str = "anonymous";

    /// Build open-mode anonymous S3 credentials. The access/secret pair is the
    /// [`ANONYMOUS_KEY`](Self::ANONYMOUS_KEY) sentinel; endpoint/region/bucket
    /// come from the caller.
    pub fn anonymous(endpoint: String, region: String, bucket: String) -> Self {
        S3SessionCredentials {
            endpoint,
            region,
            bucket,
            access_key_id: Self::ANONYMOUS_KEY.to_string(),
            secret_access_key: Self::ANONYMOUS_KEY.to_string(),
        }
    }
}

impl Drop for S3SessionCredentials {
    fn drop(&mut self) {
        // Zero out the secret on drop to prevent it from lingering in memory
        // after the session is invalidated. Uses the `zeroize` crate which is
        // designed for this purpose and avoids the need for unsafe code.
        self.secret_access_key.zeroize();
    }
}

/// How the admin session was created (for audit logging and UI display).
#[derive(Debug, Clone)]
pub enum AuthMethod {
    /// Bootstrap password login.
    Bootstrap,
    /// IAM user login via access key + secret.
    IamLoginAs {
        user: crate::iam::user_ref::KeyedRef,
    },
    /// IAM user browser connect (non-admin): cookie + stored S3 creds only.
    IamBrowserLift {
        user: crate::iam::user_ref::KeyedRef,
    },
    /// Open-auth mode: anonymous S3 browser session (no IAM identity).
    OpenLift,
    /// External provider login (OAuth/OIDC).
    External {
        provider_name: String,
        user: crate::iam::user_ref::UserRef,
    },
}

impl AuthMethod {
    /// The row the session names in `index`; `None` for a moved, re-keyed or gone user and for sessions with no user.
    pub fn user_in<'a>(&self, index: &'a crate::iam::IamIndex) -> Option<&'a crate::iam::IamUser> {
        match self {
            AuthMethod::IamLoginAs { user } | AuthMethod::IamBrowserLift { user } => {
                index.resolve_keyed(user)
            }
            AuthMethod::External { user, .. } => index.resolve_user(user),
            AuthMethod::Bootstrap | AuthMethod::OpenLift => None,
        }
    }

    /// The database id the session's user had when the session was made.
    pub fn user_id(&self) -> Option<i64> {
        match self {
            AuthMethod::IamLoginAs { user } | AuthMethod::IamBrowserLift { user } => {
                Some(user.user_ref().id())
            }
            AuthMethod::External { user, .. } => Some(user.id()),
            AuthMethod::Bootstrap | AuthMethod::OpenLift => None,
        }
    }
}

/// Whether a session may call full admin GUI APIs (config, IAM, operator tools).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionKind {
    /// Config, IAM, diagnostics, usage scanner, etc.
    AdminGui,
    /// S3 browser only: session check, logout, stored S3 credentials — no admin surface.
    S3BrowserLift,
}

struct SessionInfo {
    created_at: Instant,
    /// Wall-clock creation time (unix seconds) — compared against the synced
    /// revocation epoch (`created_unix <= revoked_since` ⇒ invalid). `created_at`
    /// is monotonic and can't be compared to a wall-clock timestamp.
    created_unix: i64,
    ip: Option<IpAddr>,
    s3_creds: Option<S3SessionCredentials>,
    auth_method: AuthMethod,
    kind: SessionKind,
}

impl AuthMethod {
    /// Who owns the session, for the per-principal cap. Open-mode sessions
    /// carry no identity (behind a reverse proxy every browser has the
    /// proxy's address), so they share one owner of their own. The prefix
    /// keeps an access key id from naming another owner.
    fn principal(&self) -> String {
        match self {
            AuthMethod::Bootstrap => "bootstrap".to_string(),
            AuthMethod::OpenLift => "open".to_string(),
            other => format!("id:{}", other.revocation_identity().unwrap_or_default()),
        }
    }

    /// The live sessions one principal of this kind may hold.
    fn principal_cap(&self) -> usize {
        match self {
            AuthMethod::Bootstrap => MAX_BOOTSTRAP_SESSIONS,
            AuthMethod::OpenLift => MAX_OPEN_SESSIONS,
            _ => MAX_SESSIONS_PER_PRINCIPAL,
        }
    }

    /// The identity a cross-instance revocation targets: the IAM access_key_id,
    /// or `ext:<user uid>` for external logins (a uid names the same user on
    /// every node; a local id does not). Bootstrap/open have no
    /// revocable identity (None) — those are cleared by restart / password reset.
    fn revocation_identity(&self) -> Option<String> {
        match self {
            AuthMethod::IamLoginAs { user } | AuthMethod::IamBrowserLift { user } => {
                Some(user.access_key_id().to_string())
            }
            AuthMethod::External { user, .. } => Some(external_revocation_identity(user.uid())),
            AuthMethod::Bootstrap | AuthMethod::OpenLift => None,
        }
    }
}

/// THE revocation identity of a user's sign-in sessions: `ext:<user uid>`. A new
/// access key id never starts with `ext:` (`keygen::check_chosen`).
pub(crate) fn external_revocation_identity(uid: &str) -> String {
    format!("ext:{uid}")
}

/// Redacted view of a live session for the admin revocation UI. Never carries
/// the auth token or any S3 secret.
#[derive(Debug, Clone, Serialize)]
pub struct SessionSummary {
    /// Non-secret short id (token prefix) — used to target revocation.
    pub id: String,
    pub ip: Option<String>,
    pub age_secs: u64,
    pub admin_gui: bool,
    /// Auth kind: bootstrap / iam / iam_browser / open / external.
    pub auth: String,
    /// Revocation identity: access_key_id (IAM) or `ext:<user uid>`
    /// (external); None for bootstrap/open.
    pub identity: Option<String>,
    /// External logins only: the provider name and the IAM user id behind `identity`.
    pub provider: Option<String>,
    pub user_id: Option<i64>,
    /// True for the session making the list request. The UI labels it
    /// instead of offering a force-logout the server refuses for it.
    pub current: bool,
}

/// Thread-safe in-memory session store.
pub struct SessionStore {
    sessions: RwLock<HashMap<String, SessionInfo>>,
    ttl: Duration,
    /// identity → revoke epoch (unix secs). A session with
    /// `created_unix <= revoked_since` is invalid on EVERY instance. Snapshotted
    /// from the synced `session_revocations` table (refreshed on revoke + after
    /// config sync) so `entry_valid` stays a pure in-memory check.
    revocations: RwLock<HashMap<String, i64>>,
    /// `DGP_SECURE_COOKIES` as a recognised boolean; `None` = auto-detect
    /// (see `api::admin::auth::secure_cookies_with`).
    secure_cookies: Option<bool>,
}

impl Default for SessionStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionStore {
    pub fn new() -> Self {
        Self {
            sessions: RwLock::new(HashMap::new()),
            ttl: default_session_ttl(),
            revocations: RwLock::new(HashMap::new()),
            secure_cookies: None,
        }
    }

    /// Set the `Secure` cookie override (`RuntimeTuning::secure_cookies`).
    pub fn with_secure_cookies(mut self, secure_cookies: Option<bool>) -> Self {
        self.secure_cookies = secure_cookies;
        self
    }

    /// The `Secure` cookie override; `None` = auto-detect.
    pub fn secure_cookies(&self) -> Option<bool> {
        self.secure_cookies
    }

    /// MERGE a revocation snapshot (from the synced `session_revocations`
    /// table) monotonically. Called on startup, after each revoke, and after a
    /// config sync. A wholesale replace would un-revoke a compromised session:
    /// a revocation recorded locally via `note_revocation` but not yet in the
    /// incoming snapshot would be wiped, resurrecting the session (X-ray H20).
    /// So we keep the MAX epoch per identity and never DROP an identity the
    /// snapshot omits — revocations only ever advance, never regress.
    pub fn set_revocations(&self, rows: Vec<(String, i64)>) {
        let mut map = self.revocations.write();
        for (identity, revoked_since) in rows {
            let e = map.entry(identity).or_insert(revoked_since);
            *e = (*e).max(revoked_since);
        }
    }

    /// Record a local revocation immediately (so the current instance rejects the
    /// identity without waiting for a DB round-trip / sync). MAX so it's monotonic.
    pub fn note_revocation(&self, identity: &str, revoked_since: i64) {
        let mut r = self.revocations.write();
        let e = r.entry(identity.to_string()).or_insert(revoked_since);
        *e = (*e).max(revoked_since);
    }

    /// Waits (at most 2 s) until a session minted now is newer than the
    /// revocation epoch of `identity`; whole seconds, so one in the same second dies.
    pub async fn wait_past_revocation(&self, identity: &str) {
        let Some(since) = self.revocations.read().get(identity).copied() else {
            return;
        };
        for _ in 0..40 {
            if now_unix() > since {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// The configured session TTL.
    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    /// TTL + cross-instance revocation-epoch check (no IP binding) — the
    /// "does this session still exist anywhere" half of `entry_valid`.
    fn entry_live(&self, info: &SessionInfo) -> bool {
        if info.created_at.elapsed() >= self.ttl {
            return false;
        }
        // Cross-instance revocation: if this session's identity was revoked at or
        // after the session was created, it's invalid — even if it was minted on
        // another node (the stolen-cookie / compromised-key escape hatch).
        if let Some(identity) = info.auth_method.revocation_identity() {
            if let Some(&revoked_since) = self.revocations.read().get(&identity) {
                if info.created_unix <= revoked_since {
                    return false;
                }
            }
        }
        true
    }

    fn entry_valid(&self, info: &SessionInfo, ip: Option<IpAddr>) -> bool {
        if !self.entry_live(info) {
            return false;
        }
        if !ip_ok(info.ip, ip) {
            match (info.ip, ip) {
                (Some(stored_ip), Some(caller_ip)) => tracing::warn!(
                    "Session IP mismatch: stored={}, caller={}",
                    stored_ip,
                    caller_ip
                ),
                (Some(stored_ip), None) => tracing::warn!(
                    "Session has IP binding ({}) but caller provided no IP",
                    stored_ip
                ),
                _ => {}
            }
            return false;
        }
        true
    }

    /// Test shorthand: [`Self::try_create_session`] that must succeed.
    #[cfg(test)]
    pub fn create_session(
        &self,
        ip: Option<IpAddr>,
        auth_method: AuthMethod,
        kind: SessionKind,
    ) -> String {
        self.try_create_session(ip, auth_method, kind)
            .expect("room for a session")
    }

    /// Create a new session and return the token (64-char hex string).
    /// Stores the client IP for later validation.
    pub fn try_create_session(
        &self,
        ip: Option<IpAddr>,
        auth_method: AuthMethod,
        kind: SessionKind,
    ) -> Result<String, SessionsFull> {
        let mut bytes = [0u8; 32];
        os_rng().fill(&mut bytes);
        let token = hex::encode(bytes);

        let mut sessions = self.sessions.write();

        // A principal at its cap loses its OWN oldest session. One global
        // cap with oldest-first eviction let any IAM user log every admin
        // out by minting sessions (S22).
        let principal = auth_method.principal();
        let owned = |info: &SessionInfo| info.auth_method.principal() == principal;
        while sessions.values().filter(|info| owned(info)).count() >= auth_method.principal_cap() {
            let Some(token) = oldest_evictable(&sessions, owned) else {
                break;
            };
            sessions.remove(&token);
        }
        // Global bound: never another principal's live session; refuse instead.
        // Bootstrap stays out of it (its own cap bounds it), so the operator can always sign in.
        let bounded = !matches!(auth_method, AuthMethod::Bootstrap);
        if bounded && sessions.len() >= MAX_SESSIONS {
            sessions.retain(|_, info| self.entry_live(info));
        }
        if bounded && sessions.len() >= MAX_SESSIONS {
            tracing::warn!("Refused a sign-in: {MAX_SESSIONS} sessions are open");
            return Err(SessionsFull);
        }

        sessions.insert(
            token.clone(),
            SessionInfo {
                created_at: Instant::now(),
                created_unix: now_unix(),
                ip,
                s3_creds: None,
                auth_method,
                kind,
            },
        );

        Ok(token)
    }

    /// Check if a session token is valid (exists, not expired, and IP matches if stored).
    pub fn validate(&self, token: &str, ip: Option<IpAddr>) -> bool {
        let sessions = self.sessions.read();
        sessions
            .get(token)
            .map(|info| self.entry_valid(info, ip))
            .unwrap_or(false)
    }

    /// The auth method of a live `AdminGui` session, read under ONE lock (so
    /// the kind and the principal come from the same entry). `None` for an
    /// unknown, expired, revoked or browser-lift session. The admin gate
    /// (`admin_gui_session_ok`) must still check the principal against the
    /// live IAM index: the kind alone is fixed at mint time.
    pub fn admin_gui_auth_method(&self, token: &str, ip: Option<IpAddr>) -> Option<AuthMethod> {
        let sessions = self.sessions.read();
        let info = sessions.get(token)?;
        (self.entry_valid(info, ip) && info.kind == SessionKind::AdminGui)
            .then(|| info.auth_method.clone())
    }

    /// Remove a session (logout).
    pub fn remove(&self, token: &str) {
        self.sessions.write().remove(token);
    }

    /// The owner tag of a job this session starts: a one-way hash of the
    /// token, so the jobs DB never holds a usable token.
    pub fn owner_tag(token: &str) -> String {
        use sha2::Digest;
        hex::encode(sha2::Sha256::digest(format!("dgp-job-owner\0{token}")))
    }

    /// A non-secret session id derived from the token — the first 12 hex chars.
    /// Enough to identify a session in the admin list and target it for
    /// revocation without exposing the full 64-char auth token.
    fn session_id(token: &str) -> String {
        token.chars().take(12).collect()
    }

    /// List live (non-expired, non-revoked) sessions for the admin revocation
    /// UI. Redacted: never returns the token or S3 secret — only a short id,
    /// IP, age, kind, and the revocation identity (access key / `ext:<user uid>`).
    pub fn list(&self) -> Vec<SessionSummary> {
        let sessions = self.sessions.read();
        sessions
            .iter()
            .filter(|(_, info)| self.entry_live(info))
            .map(|(token, info)| {
                let auth = match &info.auth_method {
                    AuthMethod::Bootstrap => "bootstrap",
                    AuthMethod::IamLoginAs { .. } => "iam",
                    AuthMethod::IamBrowserLift { .. } => "iam_browser",
                    AuthMethod::OpenLift => "open",
                    AuthMethod::External { .. } => "external",
                };
                SessionSummary {
                    id: Self::session_id(token),
                    ip: info.ip.map(|i| i.to_string()),
                    age_secs: info.created_at.elapsed().as_secs(),
                    admin_gui: info.kind == SessionKind::AdminGui,
                    auth: auth.to_string(),
                    // The same string revoke-by-identity matches on, so what the
                    // admin sees in the table is exactly what they can revoke.
                    identity: info.auth_method.revocation_identity(),
                    provider: match &info.auth_method {
                        AuthMethod::External { provider_name, .. } => Some(provider_name.clone()),
                        _ => None,
                    },
                    user_id: match &info.auth_method {
                        AuthMethod::External { user, .. } => Some(user.id()),
                        _ => None,
                    },
                    current: false,
                }
            })
            .collect()
    }

    /// True if `token` (a full session token) has the given short `id`. Used to
    /// stop an admin revoking their own session via the revoke-by-id route.
    pub fn session_id_matches(&self, token: &str, id: &str) -> bool {
        Self::session_id(token) == id
    }

    /// Revoke a session by its non-secret id (force-logout). Returns true if a
    /// session matched. The id is a token prefix; matching by prefix is safe
    /// because a 12-hex-char (48-bit) collision among ≤1024 live sessions is
    /// negligible, and we only ever revoke server-held tokens.
    pub fn revoke_by_id(&self, id: &str) -> bool {
        let mut sessions = self.sessions.write();
        let targets: Vec<String> = sessions
            .keys()
            .filter(|t| Self::session_id(t) == id)
            .cloned()
            .collect();
        for t in &targets {
            sessions.remove(t);
        }
        !targets.is_empty()
    }

    /// End every bootstrap-password session except `keep` (the one that
    /// rotated the password). A session minted under the old password must
    /// not outlive it. Returns the count ended.
    pub fn revoke_bootstrap_except(&self, keep: Option<&str>) -> usize {
        let mut sessions = self.sessions.write();
        let before = sessions.len();
        sessions.retain(|token, info| {
            !matches!(info.auth_method, AuthMethod::Bootstrap) || Some(token.as_str()) == keep
        });
        before - sessions.len()
    }

    /// End every external-login session bound to one of `user_ids`. A sync
    /// merge moves or deletes a user id; a live session that still carries the
    /// old id would otherwise resolve to whoever holds that id now.
    pub fn revoke_external_user_ids(&self, user_ids: &[i64]) -> usize {
        if user_ids.is_empty() {
            return 0;
        }
        let mut sessions = self.sessions.write();
        let before = sessions.len();
        sessions.retain(|_, info| {
            !matches!(&info.auth_method, AuthMethod::External { user, .. } if user_ids.contains(&user.id()))
        });
        before - sessions.len()
    }

    /// End every external-login session made through provider `name`: its
    /// issuer changed, so its sign-in links changed.
    pub fn revoke_external_provider(&self, name: &str) -> usize {
        let mut sessions = self.sessions.write();
        let before = sessions.len();
        sessions.retain(|_, info| {
            !matches!(&info.auth_method, AuthMethod::External { provider_name, .. } if provider_name == name)
        });
        before - sessions.len()
    }

    /// Force-logout EVERY session matching a revocation identity (IAM
    /// access_key_id or `ext:<user uid>` for external logins). Used when a
    /// key is compromised — rotating the key alone does NOT invalidate
    /// already-minted session cookies. Returns the count revoked.
    pub fn revoke_by_identity(&self, identity: &str) -> usize {
        let mut sessions = self.sessions.write();
        let targets: Vec<String> = sessions
            .iter()
            .filter(|(_, info)| info.auth_method.revocation_identity().as_deref() == Some(identity))
            .map(|(t, _)| t.clone())
            .collect();
        for t in &targets {
            sessions.remove(t);
        }
        targets.len()
    }

    /// Store S3 credentials in an existing session.
    pub fn set_s3_creds(&self, token: &str, creds: S3SessionCredentials) {
        let mut sessions = self.sessions.write();
        if let Some(info) = sessions.get_mut(token) {
            info.s3_creds = Some(creds);
        }
    }

    /// Retrieve S3 credentials from a session — full validity gate (TTL +
    /// revocation epoch + IP binding), same as `validate`.
    pub fn get_s3_creds(&self, token: &str, ip: Option<IpAddr>) -> Option<S3SessionCredentials> {
        let sessions = self.sessions.read();
        sessions.get(token).and_then(|info| {
            if !self.entry_valid(info, ip) {
                return None;
            }
            info.s3_creds.clone()
        })
    }

    /// Get the auth method for a valid session token.
    pub fn auth_method(&self, token: &str, ip: Option<IpAddr>) -> Option<AuthMethod> {
        let sessions = self.sessions.read();
        sessions.get(token).and_then(|info| {
            if self.entry_valid(info, ip) {
                Some(info.auth_method.clone())
            } else {
                None
            }
        })
    }

    /// Clear S3 credentials from a session.
    pub fn clear_s3_creds(&self, token: &str) {
        let mut sessions = self.sessions.write();
        if let Some(info) = sessions.get_mut(token) {
            info.s3_creds = None;
        }
    }

    /// Remove all expired sessions.
    pub fn cleanup_expired(&self) {
        // Drop both TTL-expired AND revoked sessions. entry_live checks both, so
        // a revoked-but-not-yet-TTL-expired session is evicted here rather than
        // lingering in memory until its TTL — defense in depth so no future
        // epoch-handling bug can resurrect a session revoked long ago.
        self.sessions
            .write()
            .retain(|_, info| self.entry_live(info));
    }
}

/// Token of the oldest session matching `filter`, if any.
fn oldest_evictable(
    sessions: &HashMap<String, SessionInfo>,
    filter: impl Fn(&SessionInfo) -> bool,
) -> Option<String> {
    sessions
        .iter()
        .filter(|(_, info)| filter(info))
        .min_by_key(|(_, info)| info.created_at)
        .map(|(token, _)| token.clone())
}

/// Pure IP-binding check: a session bound to an IP is only valid for a caller
/// presenting that same IP; unbound sessions accept any caller.
fn ip_ok(stored: Option<IpAddr>, caller: Option<IpAddr>) -> bool {
    match stored {
        None => true,
        Some(stored) => caller == Some(stored),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl SessionStore {
        /// Test accessor: the revocation epoch for an identity, if any.
        fn revoked_epoch(&self, identity: &str) -> Option<i64> {
            self.revocations.read().get(identity).copied()
        }
    }

    /// A sign-in session is revoked by its user's uid: user id 7 names alice on
    /// one node and bob on another, and a revocation of one misses the other.
    #[test]
    fn a_peer_revocation_ends_the_same_person_only() {
        use crate::config_db::bindings::BindingToken;
        use crate::iam::user_ref::UserRef;
        let on = |uid: &str| AuthMethod::External {
            provider_name: "corp".into(),
            user: UserRef::for_tests(uid, 7, BindingToken::for_tests(0)),
        };
        let alice = on("e-0123456789abcdef0123456789abcdef");
        let bob = on("e-fedcba9876543210fedcba9876543210");
        assert_ne!(alice.revocation_identity(), bob.revocation_identity());
        assert_eq!(
            alice.revocation_identity().as_deref(),
            Some("ext:e-0123456789abcdef0123456789abcdef")
        );
    }

    /// X-ray H20: a config-sync snapshot must MERGE monotonically, never
    /// replace. A locally-recorded revocation that the incoming snapshot omits
    /// must survive — else a compromised session is silently un-revoked.
    #[test]
    fn set_revocations_merges_monotonically_and_never_unrevokes() {
        let store = SessionStore::new();
        // Local revocation (e.g. operator revoked a compromised key here).
        store.note_revocation("iam:alice", 1000);
        // A sync snapshot arrives that does NOT contain alice (stale peer / not
        // yet propagated) but adds bob.
        store.set_revocations(vec![("iam:bob".into(), 500)]);
        assert_eq!(
            store.revoked_epoch("iam:alice"),
            Some(1000),
            "local revocation must NOT be wiped by a snapshot that omits it"
        );
        assert_eq!(store.revoked_epoch("iam:bob"), Some(500));
        // A later snapshot with a HIGHER epoch for alice advances it; a lower
        // one never regresses it.
        store.set_revocations(vec![("iam:alice".into(), 2000)]);
        assert_eq!(store.revoked_epoch("iam:alice"), Some(2000));
        store.set_revocations(vec![("iam:alice".into(), 100)]);
        assert_eq!(
            store.revoked_epoch("iam:alice"),
            Some(2000),
            "a lower incoming epoch must not regress a revocation"
        );
    }

    /// Session-cleanup critic-gap: cleanup_expired must EVICT a revoked session,
    /// not just leave entry_live to reject it — so no future epoch-handling bug
    /// can resurrect a long-revoked session lingering in the map.
    #[test]
    fn cleanup_expired_evicts_revoked_sessions() {
        let store = SessionStore::new();
        let token = store.create_session(
            None,
            AuthMethod::IamLoginAs {
                user: crate::iam::user_ref::KeyedRef::for_tests("AKIACOMPROMISED"),
            },
            SessionKind::AdminGui,
        );
        assert!(store.validate(&token, None), "fresh session is valid");
        assert_eq!(store.sessions.read().len(), 1);

        // Revoke the identity at a high epoch (>= the session's created_unix).
        store.note_revocation("AKIACOMPROMISED", i64::MAX);
        assert!(!store.validate(&token, None), "revoked session is invalid");

        // cleanup_expired must physically remove it, not just keep it invalid.
        store.cleanup_expired();
        assert_eq!(
            store.sessions.read().len(),
            0,
            "a revoked session must be evicted by cleanup, not linger until TTL"
        );
    }

    #[test]
    fn test_create_and_validate() {
        let store = SessionStore::new();
        let token = store.create_session(None, AuthMethod::Bootstrap, SessionKind::AdminGui);
        assert_eq!(token.len(), 64);
        assert!(store.validate(&token, None));
    }

    #[test]
    fn test_invalid_token() {
        let store = SessionStore::new();
        assert!(!store.validate("nonexistent", None));
    }

    #[test]
    fn test_remove() {
        let store = SessionStore::new();
        let token = store.create_session(None, AuthMethod::Bootstrap, SessionKind::AdminGui);
        assert!(store.validate(&token, None));
        store.remove(&token);
        assert!(!store.validate(&token, None));
    }

    #[test]
    fn test_ip_binding() {
        let store = SessionStore::new();
        let ip1: IpAddr = "10.0.0.1".parse().unwrap();
        let ip2: IpAddr = "10.0.0.2".parse().unwrap();

        let token = store.create_session(Some(ip1), AuthMethod::Bootstrap, SessionKind::AdminGui);

        // Same IP works
        assert!(store.validate(&token, Some(ip1)));
        // Different IP rejected
        assert!(!store.validate(&token, Some(ip2)));
        // No caller IP provided — rejected (session has IP binding)
        assert!(!store.validate(&token, None));
    }

    #[test]
    fn test_max_sessions_eviction() {
        let store = SessionStore::new();
        let dana = || AuthMethod::IamLoginAs {
            user: crate::iam::user_ref::KeyedRef::for_tests("AKDANA"),
        };
        let mut tokens = Vec::new();
        for _ in 0..MAX_SESSIONS_PER_PRINCIPAL {
            tokens.push(store.create_session(None, dana(), SessionKind::AdminGui));
        }

        // All sessions valid
        for t in &tokens {
            assert!(store.validate(t, None));
        }

        // Add one more — oldest should be evicted
        let new_token = store.create_session(None, dana(), SessionKind::AdminGui);
        assert!(store.validate(&new_token, None));
        assert!(!store.validate(&tokens[0], None)); // oldest evicted
        assert_eq!(store.sessions.read().len(), MAX_SESSIONS_PER_PRINCIPAL);

        // The bootstrap principal has its own, higher cap.
        let store = SessionStore::new();
        let first = store.create_session(None, AuthMethod::Bootstrap, SessionKind::AdminGui);
        for _ in 0..MAX_BOOTSTRAP_SESSIONS {
            store.create_session(None, AuthMethod::Bootstrap, SessionKind::AdminGui);
        }
        assert!(!store.validate(&first, None));
        assert_eq!(store.sessions.read().len(), MAX_BOOTSTRAP_SESSIONS);
    }

    /// The bootstrap password is one principal for every operator who
    /// knows it. With a cap of 10, the 11th admin login logged out the
    /// first admin.
    #[test]
    fn an_eleventh_bootstrap_login_keeps_the_first() {
        let store = SessionStore::new();
        let first = store.create_session(None, AuthMethod::Bootstrap, SessionKind::AdminGui);
        for _ in 0..10 {
            store.create_session(None, AuthMethod::Bootstrap, SessionKind::AdminGui);
        }
        assert!(
            store.validate(&first, None),
            "the 11th bootstrap login evicted the first"
        );
    }

    /// Open mode keyed its principal on the client IP, which is the
    /// reverse proxy's address behind Traefik: the 11th browser logged
    /// out another, and the UI reconnected at once, so more than 10 users
    /// evicted each other in a loop.
    #[test]
    fn open_mode_browsers_behind_one_proxy_do_not_evict_each_other() {
        let store = SessionStore::new();
        let proxy: IpAddr = "10.0.1.5".parse().unwrap();
        let first = store.create_session(
            Some(proxy),
            AuthMethod::OpenLift,
            SessionKind::S3BrowserLift,
        );
        for _ in 0..10 {
            store.create_session(
                Some(proxy),
                AuthMethod::OpenLift,
                SessionKind::S3BrowserLift,
            );
        }
        assert!(
            store.validate(&first, Some(proxy)),
            "an open-mode browser behind the same proxy evicted another"
        );
    }

    /// One principal minting sessions evicts only its OWN oldest sessions,
    /// never another principal's (S22: any IAM user could log the admin out).
    #[test]
    fn one_principal_cannot_evict_another() {
        let store = SessionStore::new();
        let admin = store.create_session(None, AuthMethod::Bootstrap, SessionKind::AdminGui);
        let bob = || AuthMethod::IamBrowserLift {
            user: crate::iam::user_ref::KeyedRef::for_tests("AKBOB"),
        };
        let mut bobs = Vec::new();
        for _ in 0..50 {
            bobs.push(store.create_session(None, bob(), SessionKind::S3BrowserLift));
        }
        assert!(store.validate(&admin, None), "admin session evicted by bob");
        let live_bob = bobs.iter().filter(|t| store.validate(t, None)).count();
        assert_eq!(live_bob, MAX_SESSIONS_PER_PRINCIPAL);
        assert!(store.validate(bobs.last().unwrap(), None), "newest kept");
    }

    /// At the global bound a new sign-in of a new user is refused; no live
    /// session of another user is ended to make room.
    #[test]
    fn at_the_global_bound_a_new_user_is_refused_and_nobody_is_signed_out() {
        let store = SessionStore::new();
        let admin = store.create_session(None, AuthMethod::Bootstrap, SessionKind::AdminGui);
        let mut others = Vec::new();
        let lift = |i: usize| AuthMethod::IamBrowserLift {
            user: crate::iam::user_ref::KeyedRef::for_tests(&format!(
                "AK{}",
                i / MAX_SESSIONS_PER_PRINCIPAL
            )),
        };
        for i in 1..MAX_SESSIONS {
            let who = lift(i);
            others.push(store.create_session(None, who, SessionKind::S3BrowserLift));
        }
        let late = AuthMethod::IamLoginAs {
            user: crate::iam::user_ref::KeyedRef::for_tests("AKLATE"),
        };
        assert!(matches!(
            store.try_create_session(None, late, SessionKind::AdminGui),
            Err(SessionsFull)
        ));
        assert!(store.validate(&admin, None), "the admin was signed out");
        assert!(others.iter().all(|t| store.validate(t, None)));
        assert_eq!(store.sessions.read().len(), MAX_SESSIONS);
        // A user at its own cap still replaces its OWN oldest session.
        let again = store.create_session(None, lift(10), SessionKind::S3BrowserLift);
        assert!(store.validate(&again, None));
        assert!(!store.validate(&others[9], None), "AK1's oldest stays");
        assert!(store.validate(&admin, None));
        assert_eq!(store.sessions.read().len(), MAX_SESSIONS);
    }

    /// A store full of other users' sessions still lets the operator sign in
    /// with the bootstrap password, up to the bootstrap limit.
    #[test]
    fn a_full_store_still_takes_a_bootstrap_sign_in() {
        let store = SessionStore::new();
        let external = |i: usize| AuthMethod::External {
            provider_name: "sso".into(),
            // One principal per uid: `ext:<uid>`.
            user: crate::iam::user_ref::UserRef::for_tests(
                &format!("e-{:032x}", i / MAX_SESSIONS_PER_PRINCIPAL),
                (i / MAX_SESSIONS_PER_PRINCIPAL) as i64,
                crate::config_db::bindings::BindingToken::for_tests(1),
            ),
        };
        for i in 0..MAX_SESSIONS {
            store.create_session(None, external(i), SessionKind::AdminGui);
        }
        let first = store.create_session(None, AuthMethod::Bootstrap, SessionKind::AdminGui);
        for _ in 1..MAX_BOOTSTRAP_SESSIONS + 5 {
            store.create_session(None, AuthMethod::Bootstrap, SessionKind::AdminGui);
        }
        assert!(
            !store.validate(&first, None),
            "bootstrap keeps its own limit"
        );
        assert_eq!(
            store.sessions.read().len(),
            MAX_SESSIONS + MAX_BOOTSTRAP_SESSIONS
        );
    }

    /// Open-mode sessions have no user: they replace only each other, at their own cap.
    #[test]
    fn open_mode_sessions_never_end_a_signed_in_session() {
        let store = SessionStore::new();
        let admin = store.create_session(None, AuthMethod::Bootstrap, SessionKind::AdminGui);
        let open = || store.create_session(None, AuthMethod::OpenLift, SessionKind::S3BrowserLift);
        let oldest_open = open();
        for _ in 0..MAX_SESSIONS + 20 {
            open();
        }
        assert!(store.validate(&admin, None), "the admin was signed out");
        assert!(!store.validate(&oldest_open, None));
        assert_eq!(store.sessions.read().len(), MAX_OPEN_SESSIONS + 1);
    }

    // ── AuthMethod tests ──

    #[test]
    fn test_auth_method_bootstrap() {
        let store = SessionStore::new();
        let token = store.create_session(None, AuthMethod::Bootstrap, SessionKind::AdminGui);
        let method = store.auth_method(&token, None);
        assert!(matches!(method, Some(AuthMethod::Bootstrap)));
    }

    #[test]
    fn test_auth_method_iam_login_as() {
        let store = SessionStore::new();
        let token = store.create_session(
            None,
            AuthMethod::IamLoginAs {
                user: crate::iam::user_ref::KeyedRef::for_tests("AKTEST01"),
            },
            SessionKind::AdminGui,
        );
        let method = store.auth_method(&token, None).unwrap();
        match method {
            AuthMethod::IamLoginAs { user } => {
                assert_eq!(user.access_key_id(), "AKTEST01");
            }
            _ => panic!("Expected IamLoginAs"),
        }
    }

    #[test]
    fn test_auth_method_external() {
        let store = SessionStore::new();
        let token = store.create_session(
            None,
            AuthMethod::External {
                provider_name: "google".into(),
                user: crate::iam::user_ref::UserRef::for_tests(
                    "0123456789abcdef0123456789abcdef",
                    42,
                    crate::config_db::bindings::BindingToken::for_tests(1),
                ),
            },
            SessionKind::AdminGui,
        );
        let method = store.auth_method(&token, None).unwrap();
        match method {
            AuthMethod::External {
                provider_name,
                user,
            } => {
                assert_eq!(provider_name, "google");
                assert_eq!(user.id(), 42);
            }
            _ => panic!("Expected External"),
        }
    }

    #[test]
    fn test_auth_method_none_for_invalid_token() {
        let store = SessionStore::new();
        assert!(store.auth_method("nonexistent", None).is_none());
    }

    #[test]
    fn test_auth_method_respects_ip_binding() {
        let store = SessionStore::new();
        let ip1: IpAddr = "10.0.0.1".parse().unwrap();
        let ip2: IpAddr = "10.0.0.2".parse().unwrap();
        let token = store.create_session(Some(ip1), AuthMethod::Bootstrap, SessionKind::AdminGui);
        assert!(matches!(
            store.auth_method(&token, Some(ip1)),
            Some(AuthMethod::Bootstrap)
        ));
        assert!(store.auth_method(&token, Some(ip2)).is_none());
    }

    #[test]
    fn test_admin_gui_auth_method_rejects_browser_lift() {
        let store = SessionStore::new();
        let admin_t = store.create_session(None, AuthMethod::Bootstrap, SessionKind::AdminGui);
        let lift_t = store.create_session(
            None,
            AuthMethod::IamBrowserLift {
                user: crate::iam::user_ref::KeyedRef::for_tests("AKX"),
            },
            SessionKind::S3BrowserLift,
        );
        assert!(matches!(
            store.admin_gui_auth_method(&admin_t, None),
            Some(AuthMethod::Bootstrap)
        ));
        assert!(store.admin_gui_auth_method(&lift_t, None).is_none());
        assert!(store.admin_gui_auth_method("no-such-token", None).is_none());
    }

    #[test]
    fn test_list_and_revoke_sessions() {
        let store = SessionStore::new();
        let admin_t = store.create_session(None, AuthMethod::Bootstrap, SessionKind::AdminGui);
        let user_t = store.create_session(
            None,
            AuthMethod::IamLoginAs {
                user: crate::iam::user_ref::KeyedRef::for_tests("AKIA1"),
            },
            SessionKind::AdminGui,
        );

        // list() is redacted: short id, no token.
        let list = store.list();
        assert_eq!(list.len(), 2);
        assert!(list.iter().all(|s| s.id.len() == 12));
        assert!(list.iter().any(|s| s.identity.as_deref() == Some("AKIA1")));

        // revoke_by_id force-logs-out the targeted session, leaves the other.
        let admin_id = SessionStore::session_id(&admin_t);
        assert!(store.revoke_by_id(&admin_id));
        assert!(!store.validate(&admin_t, None));
        assert!(store.validate(&user_t, None));
        assert!(!store.revoke_by_id("deadbeefdead"), "unknown id → false");

        // revoke_by_identity kills every session of that IAM user.
        let n = store.revoke_by_identity("AKIA1");
        assert_eq!(n, 1);
        assert!(!store.validate(&user_t, None));
    }

    #[test]
    fn ip_ok_truth_table() {
        let a: IpAddr = "10.0.0.1".parse().unwrap();
        let b: IpAddr = "10.0.0.2".parse().unwrap();
        // Unbound session: any caller (including none) is fine.
        assert!(ip_ok(None, None));
        assert!(ip_ok(None, Some(a)));
        // Bound session: only the exact same IP passes.
        assert!(ip_ok(Some(a), Some(a)));
        assert!(!ip_ok(Some(a), Some(b)));
        assert!(!ip_ok(Some(a), None));
    }

    #[test]
    fn revoke_by_identity_matches_iam_and_external_but_not_bootstrap() {
        let store = SessionStore::new();
        let login_t = store.create_session(
            None,
            AuthMethod::IamLoginAs {
                user: crate::iam::user_ref::KeyedRef::for_tests("AKZZ"),
            },
            SessionKind::AdminGui,
        );
        let lift_t = store.create_session(
            None,
            AuthMethod::IamBrowserLift {
                user: crate::iam::user_ref::KeyedRef::for_tests("AKZZ"),
            },
            SessionKind::S3BrowserLift,
        );
        let boot_t = store.create_session(None, AuthMethod::Bootstrap, SessionKind::AdminGui);
        let ext_t = store.create_session(
            None,
            AuthMethod::External {
                provider_name: "okta".into(),
                user: crate::iam::user_ref::UserRef::for_tests(
                    "0123456789abcdef0123456789abcdef",
                    7,
                    crate::config_db::bindings::BindingToken::for_tests(1),
                ),
            },
            SessionKind::AdminGui,
        );

        // Both IAM variants match the access key; bootstrap/external untouched.
        assert_eq!(store.revoke_by_identity("AKZZ"), 2);
        assert!(!store.validate(&login_t, None));
        assert!(!store.validate(&lift_t, None));
        assert!(store.validate(&boot_t, None));
        assert!(store.validate(&ext_t, None));

        // External sessions are revocable via `ext:<user uid>`.
        assert_eq!(store.revoke_by_identity("okta:7"), 0);
        assert_eq!(
            store.revoke_by_identity("ext:0123456789abcdef0123456789abcdef"),
            1
        );
        assert!(!store.validate(&ext_t, None));

        // Bootstrap has no revocation identity — nothing to match.
        assert_eq!(store.revoke_by_identity("bootstrap"), 0);
        assert!(store.validate(&boot_t, None));
    }

    #[test]
    fn list_omits_revoked_and_shows_external_identity() {
        let store = SessionStore::new();
        store.create_session(
            None,
            AuthMethod::External {
                provider_name: "okta".into(),
                user: crate::iam::user_ref::UserRef::for_tests(
                    "0123456789abcdef0123456789abcdef",
                    7,
                    crate::config_db::bindings::BindingToken::for_tests(1),
                ),
            },
            SessionKind::AdminGui,
        );
        store.create_session(
            None,
            AuthMethod::IamLoginAs {
                user: crate::iam::user_ref::KeyedRef::for_tests("AKL1"),
            },
            SessionKind::AdminGui,
        );

        // External rows expose the `ext:<user uid>` revocation identity.
        let list = store.list();
        assert_eq!(list.len(), 2);
        assert!(list
            .iter()
            .any(|s| s.identity.as_deref() == Some("ext:0123456789abcdef0123456789abcdef")));
        let ext = list.iter().find(|s| s.auth == "external").unwrap();
        assert_eq!(
            (ext.provider.as_deref(), ext.user_id),
            (Some("okta"), Some(7))
        );
        let iam = list.iter().find(|s| s.auth == "iam").unwrap();
        assert_eq!((iam.provider.as_deref(), iam.user_id), (None, None));

        // A revocation epoch at/after creation hides the session from list().
        store.note_revocation("AKL1", now_unix() + 1);
        let list = store.list();
        assert_eq!(list.len(), 1);
        assert!(list.iter().all(|s| s.identity.as_deref() != Some("AKL1")));
    }

    #[test]
    fn get_s3_creds_gated_on_revocation_and_ip() {
        let ip1: IpAddr = "10.0.0.1".parse().unwrap();
        let ip2: IpAddr = "10.0.0.2".parse().unwrap();
        let store = SessionStore::new();
        let token = store.create_session(
            Some(ip1),
            AuthMethod::IamBrowserLift {
                user: crate::iam::user_ref::KeyedRef::for_tests("AKS3"),
            },
            SessionKind::S3BrowserLift,
        );
        store.set_s3_creds(
            &token,
            S3SessionCredentials {
                endpoint: "http://localhost:9000".into(),
                region: "us-east-1".into(),
                bucket: "b".into(),
                access_key_id: "AKS3".into(),
                secret_access_key: "sekrit".into(),
            },
        );

        assert!(store.get_s3_creds(&token, Some(ip1)).is_some());
        // Wrong / missing caller IP: the stored secret must not come back.
        assert!(store.get_s3_creds(&token, Some(ip2)).is_none());
        assert!(store.get_s3_creds(&token, None).is_none());

        // Revoked identity: creds gone even from the right IP.
        store.note_revocation("AKS3", now_unix() + 1);
        assert!(store.get_s3_creds(&token, Some(ip1)).is_none());
    }

    #[test]
    fn cross_instance_revocation_snapshot_invalidates_by_identity() {
        let store = SessionStore::new();
        // A session minted "on another node" — model it via a normal create.
        let t = store.create_session(
            None,
            AuthMethod::IamLoginAs {
                user: crate::iam::user_ref::KeyedRef::for_tests("AKIA9"),
            },
            SessionKind::AdminGui,
        );
        assert!(store.validate(&t, None), "valid before any revocation");

        // A revocation with epoch in the FUTURE (>= created_unix) invalidates it,
        // even though the session lives only in this store — this is what a synced
        // revocation from another instance looks like after set_revocations().
        let future = now_unix() + 3600;
        store.set_revocations(vec![("AKIA9".to_string(), future)]);
        assert!(!store.validate(&t, None), "revoked identity is rejected");

        // A different identity's session is untouched.
        let other = store.create_session(
            None,
            AuthMethod::IamLoginAs {
                user: crate::iam::user_ref::KeyedRef::for_tests("AKIB0"),
            },
            SessionKind::AdminGui,
        );
        assert!(store.validate(&other, None));

        // A revocation epoch BEFORE the session was created does NOT invalidate a
        // session created afterwards (revocation only kills pre-existing sessions).
        let store2 = SessionStore::new();
        store2.set_revocations(vec![("AKIC1".to_string(), now_unix() - 3600)]);
        let fresh = store2.create_session(
            None,
            AuthMethod::IamLoginAs {
                user: crate::iam::user_ref::KeyedRef::for_tests("AKIC1"),
            },
            SessionKind::AdminGui,
        );
        assert!(
            store2.validate(&fresh, None),
            "a session created AFTER the revoke epoch stays valid"
        );
    }
}
