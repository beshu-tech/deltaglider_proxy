// SPDX-License-Identifier: BUSL-1.1

//! SigV4 IDENTITY + authorization-orchestration middleware.
//!
//! This middleware resolves WHO a request is (access-key → `AuthenticatedUser`),
//! runs replay detection, rate-limiting, the auth-gate/config-lock, anonymous
//! public-prefix minting, and stashes the `x-amz-content-sha256` payload hash —
//! but it does NOT verify the SigV4 signature itself.
//!
//! The SIGNATURE is verified downstream by the `s3s` framework
//! (`DeltaGliderS3sAuth` in `startup.rs`), the sole signature authority. s3s
//! rejects a forged or wrong-secret signature (header, presigned, and chunked
//! streaming) before any handler runs — proven in
//! `tests/auth_integration_test.rs::test_forged_*`. Verifying here too was pure
//! redundancy (and the source of a hand-rolled/s3s divergence hazard), so the
//! canonical-request + HMAC machinery was removed.

use super::request_target::RequestTarget;
use super::S3Error;
use crate::iam::{AuthenticatedUser, IamState, SharedIamState};
use crate::metrics::Metrics;
use crate::rate_limiter::{self, S3Limiter};
use axum::body::Body;
use axum::http::Request;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use dashmap::DashMap;
use sha2::{Digest, Sha256};
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use tracing::{debug, warn};

/// The metric label and audit target of a replayed request.
const REPLAY_REASON: &str = "replay";

/// The SigV4 replay window (`DGP_REPLAY_WINDOW_SECS`, see
/// [`crate::config::RuntimeTuning`]), layered as an extension beside the
/// [`ReplayCache`]. The default and its reason live on
/// `RuntimeTuning::replay_window_secs`. 0 switches replay rejection off.
#[derive(Debug, Clone, Copy)]
pub struct ReplayWindow(pub Duration);

/// One signature in the [`ReplayCache`]. The time base and the claim that
/// may give the slot back are two fields: a time used as the owner had to
/// move to change the owner, and that restarted the retry second (review A1).
#[derive(Debug, Clone, Copy)]
pub struct ReplaySlot {
    /// When the proxy first saw the signature: the base of the window and of
    /// the retry second. A new slot sets it; a seal keeps the earlier of two
    /// times, so it never moves later.
    first_seen: Instant,
    /// The claim whose failure gives the slot back. `None` once a copy
    /// succeeded (sealed): the mutation happened.
    pending: Option<NonZeroU64>,
}

impl ReplaySlot {
    /// THE expiry rule of the cache, for the claim, the inline prune and the
    /// periodic sweep.
    fn live(&self, now: Instant, window: Duration) -> bool {
        now.saturating_duration_since(self.first_seen) < window
    }
}

/// Shared replay cache type: signature string -> its slot.
pub type ReplayCache = Arc<DashMap<String, ReplaySlot>>;

/// The text of the 503 that a locked node (no config DB key opens the config
/// DB) answers to every S3 request. `/_/ready` answers 503 too, so a
/// Kubernetes Service sends no traffic here: the text names the way to the
/// recovery wizard that does not go through the Service.
pub const CONFIG_DB_LOCKED_MESSAGE: &str = "Config database locked: no config DB key opens it. \
Recover in the admin GUI at /_/ on this node. On Kubernetes this node is out of the Service, so \
use `kubectl port-forward pod/<name> 9000:9000` and open http://localhost:9000/_/admin.";

/// Drop every slot outside the replay window (the periodic sweep and the
/// first pass of the inline prune).
pub fn expire_replay_cache(cache: &ReplayCache, window: Duration, now: Instant) {
    cache.retain(|_, slot| slot.live(now, window));
}

/// A fresh claim id: the owner of a pending slot.
fn next_claim_id() -> NonZeroU64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NonZeroU64::new(NEXT.fetch_add(1, Ordering::Relaxed)).unwrap_or(NonZeroU64::MIN)
}

const MAX_REPLAY_ENTRIES: usize = 500_000;

/// The single auth-gate decision folded from the config-DB lock flag and the
/// runtime [`IamState`]. Folding both inputs into one exhaustively-matched
/// enum means the middleware can never silently un-lock by reordering a
/// router layer, and there is no `unreachable!()` arm hiding a real state.
///
/// Pure decision at a decision point — mirrors `classify_auth_config`
/// (`config.rs`) / `classify_s3_error` (`storage/s3/errors.rs`).
enum AuthGateDecision<'a> {
    /// Config DB is locked (no config DB key opens it) — reject all S3 traffic.
    Locked,
    /// No auth configured — open access, pass through.
    Open,
    /// Legacy single-credential (bootstrap) mode.
    Bootstrap(&'a crate::iam::AuthConfig),
    /// Multi-user IAM mode.
    Iam(&'a crate::iam::IamIndex),
}

/// The answer to a request that would be judged against an IAM database
/// that no sync confirmed: `503`, retryable. The body is neutral; the
/// override that ends the state is in the log and the documentation.
pub(crate) fn iam_unconfirmed_response() -> axum::response::Response {
    iam_unconfirmed().into_response()
}

/// The refusal behind [`iam_unconfirmed_response`].
pub(crate) fn iam_unconfirmed() -> S3Error {
    S3Error::ServiceUnavailable("The credential store is not ready yet; retry later.".into())
}

/// The refusal of every request while no config DB key opens the config DB.
pub(crate) fn config_db_locked() -> S3Error {
    crate::api::S3Error::ServiceUnavailable(CONFIG_DB_LOCKED_MESSAGE.into())
}

/// Fold the config-DB lock flag + [`IamState`] into a single exhaustive auth
/// decision. The lock overrides everything; otherwise the IamState variant
/// selects the auth path.
fn classify_auth_gate(locked: bool, iam_state: &IamState) -> AuthGateDecision<'_> {
    if locked {
        return AuthGateDecision::Locked;
    }
    match iam_state {
        IamState::Disabled => AuthGateDecision::Open,
        IamState::Legacy(auth) => AuthGateDecision::Bootstrap(auth),
        IamState::Iam(index) => AuthGateDecision::Iam(index),
    }
}

/// Where the SigV4 middleware sends a request, in its order. Pure: the
/// middleware and the admin trace both ask it.
pub(crate) enum AuthRoute<'a> {
    /// SigV2 credentials: 400, in every mode.
    Sigv2Refused,
    /// No config DB key opens the config DB: 503.
    Locked,
    /// Open access: passes ([`open_access_refusal`] first).
    Open,
    /// CORS preflight: passes with no principal.
    Preflight,
    /// The `HEAD /` connection probe: passes with no principal.
    Probe,
    /// Admission admitted it anonymously: the `$anonymous` principal.
    Anonymous,
    /// A browser form upload: the form handler checks its signature.
    FormPost,
    /// Everything else needs a SigV4 credential of this store.
    Credential(SignerStore<'a>),
}

/// The credential store of an authenticated mode.
#[derive(Clone, Copy)]
pub(crate) enum SignerStore<'a> {
    Bootstrap(&'a crate::iam::AuthConfig),
    Iam(&'a crate::iam::IamIndex),
}

/// Pure: the credential store of `iam_state`; `None` in open access. The
/// caller checks the IAM gate (`credential_view`) before it reads a user.
pub(crate) fn signer_store(iam_state: &IamState) -> Option<SignerStore<'_>> {
    match classify_auth_gate(false, iam_state) {
        AuthGateDecision::Bootstrap(auth) => Some(SignerStore::Bootstrap(auth)),
        AuthGateDecision::Iam(index) => Some(SignerStore::Iam(index)),
        AuthGateDecision::Locked | AuthGateDecision::Open => None,
    }
}

/// Pure: the route of a request. `anonymous_admitted`: admission planted the
/// allow-anonymous marker and the public-prefix snapshot is there.
pub(crate) fn auth_route<'a>(
    method: &axum::http::Method,
    uri: &axum::http::Uri,
    headers: &axum::http::HeaderMap,
    locked: bool,
    iam_state: &'a IamState,
    anonymous_admitted: bool,
) -> AuthRoute<'a> {
    if carries_sigv2_credentials(headers, uri.query().unwrap_or("")) {
        return AuthRoute::Sigv2Refused;
    }
    if matches!(
        classify_auth_gate(locked, iam_state),
        AuthGateDecision::Locked
    ) {
        return AuthRoute::Locked;
    }
    let Some(store) = signer_store(iam_state) else {
        return AuthRoute::Open;
    };
    if method == axum::http::Method::OPTIONS {
        AuthRoute::Preflight
    } else if is_head_probe(method, uri.path()) {
        AuthRoute::Probe
    } else if anonymous_admitted {
        AuthRoute::Anonymous
    } else if crate::api::handlers::form_post::form_post_bucket(method, uri, headers).is_some() {
        AuthRoute::FormPost
    } else {
        AuthRoute::Credential(store)
    }
}

/// Pure: the `HEAD /` connection probe (Cyberduck and others); real S3 answers 200.
pub(crate) fn is_head_probe(method: &axum::http::Method, path: &str) -> bool {
    method == axum::http::Method::HEAD && path == "/"
}

/// The refusal of SigV2 credentials.
pub(crate) fn sigv2_refusal() -> S3Error {
    S3Error::InvalidArgument(
        "AWS Signature Version 2 is not supported; sign requests with AWS Signature Version 4"
            .into(),
    )
}

/// Pure: the one check of open access: the 7-day cap on a presigned query,
/// the same in every mode (the docs promise it).
pub(crate) fn open_access_refusal(uri: &axum::http::Uri) -> Option<S3Error> {
    if !has_presigned_query_params(uri.query()?) {
        return None;
    }
    let target = RequestTarget::from_uri(uri).ok()?;
    let expires = target.query_value("X-Amz-Expires").unwrap_or_default();
    parse_presigned_expires(expires)
        .err()
        .map(S3Error::InvalidArgument)
}

/// Pure: the principal of an access key id in `store`, or the audit label
/// of why it has none (`invalid_access_key`, `user_disabled`).
pub(crate) fn resolve_signer(
    store: SignerStore<'_>,
    access_key: &str,
) -> Result<Arc<AuthenticatedUser>, &'static str> {
    match store {
        SignerStore::Bootstrap(auth) => {
            // Constant-time compare via fixed-length hashes: no length or
            // prefix oracle on the bootstrap key.
            if crate::security::secret_eq(access_key.as_bytes(), auth.access_key_id.as_bytes()) {
                Ok(AuthenticatedUser::bootstrap_shared(&auth.access_key_id))
            } else {
                debug!("SigV4: access key mismatch (legacy mode)");
                Err("invalid_access_key")
            }
        }
        SignerStore::Iam(index) => match index.resolve(access_key) {
            crate::iam::PrincipalLookup::Unknown => {
                debug!(
                    "SigV4: {}",
                    crate::security::unknown_access_key_label(access_key)
                );
                Err("invalid_access_key")
            }
            crate::iam::PrincipalLookup::Disabled(user) => {
                debug!("SigV4: user '{}' is disabled", user.name);
                Err("user_disabled")
            }
            // The index's shared principal: an `Arc` clone, no copy.
            crate::iam::PrincipalLookup::Enabled(principal) => Ok(principal.clone()),
        },
    }
}

/// What the replay check did with one signature.
#[derive(Debug, PartialEq, Eq)]
enum ReplayClaim {
    /// The check is off (`DGP_REPLAY_WINDOW_SECS=0`): nothing stored.
    Off,
    /// Seen within the window: a replay.
    Duplicate,
    /// A same-second SDK retry of a PUT/DELETE (`same_second_retry_served`):
    /// served; it carries the slot's time base, so a success can seal the
    /// slot (or put it back) without moving that base.
    Retry { first_seen: Instant },
    /// A new slot owned by claim `id` (a failed request gives it back).
    Claimed { id: NonZeroU64, first_seen: Instant },
}

/// Check-and-insert one signature: one DashMap `entry()` call, atomic under
/// the per-key shard lock, so two concurrent duplicates cannot both pass
/// (except PUT/DELETE copies inside the first copy's second, which are
/// served as retries). A slot is replaced only once the window expired, so
/// the window is measured from the first copy.
fn claim_replay_slot(
    cache: &ReplayCache,
    sig: &str,
    method: &axum::http::Method,
    replay_window: Duration,
    now: Instant,
) -> ReplayClaim {
    if replay_window.is_zero() {
        return ReplayClaim::Off;
    }
    let mut verdict = None;
    let id = next_claim_id();
    let fresh = ReplaySlot {
        first_seen: now,
        pending: Some(id),
    };
    cache
        .entry(sig.to_string())
        .and_modify(|slot| {
            let since_first = now.saturating_duration_since(slot.first_seen);
            if same_second_retry_served(method, since_first) {
                verdict = Some(ReplayClaim::Retry {
                    first_seen: slot.first_seen,
                });
            } else if slot.live(now, replay_window) {
                verdict = Some(ReplayClaim::Duplicate);
            } else {
                *slot = fresh;
            }
        })
        .or_insert(fresh);
    verdict.unwrap_or(ReplayClaim::Claimed {
        id,
        first_seen: now,
    })
}

fn prune_replay_cache(
    cache: &ReplayCache,
    replay_window: Duration,
    max_entries: usize,
    now: Instant,
) {
    // Pass 1: cheap TTL cleanup.
    expire_replay_cache(cache, replay_window, now);
    let len_after_ttl = cache.len();
    if len_after_ttl <= max_entries {
        return;
    }
    // Down to a low-water mark, not to the cap: pruned to exactly the cap,
    // the next insert is over it again, and under a steady load every later
    // mutation ran this O(cache) prune on the request path.
    let max_entries = max_entries - max_entries / 10;

    // Pass 2: hard-cap oldest signatures first. We only need to identify the
    // `to_remove` oldest entries, not fully order the cache — quickselect
    // (`select_nth_unstable_by_key`) partitions the oldest prefix in O(n)
    // average time instead of the O(n log n) full sort. The eviction set is
    // identical (the genuinely-oldest signatures); only the partial ordering
    // within that prefix is unspecified, which doesn't matter since they're
    // all removed.
    let to_remove = len_after_ttl - max_entries;
    let mut entries: Vec<(String, Instant)> = cache
        .iter()
        .map(|entry| (entry.key().clone(), entry.value().first_seen))
        .collect();
    // `to_remove` is in `1..len_after_ttl` here (len_after_ttl > max_entries),
    // so the pivot index is always valid.
    entries.select_nth_unstable_by_key(to_remove - 1, |(_, seen_at)| *seen_at);
    for (sig, _) in entries.into_iter().take(to_remove) {
        cache.remove(&sig);
    }
}

/// Whether the identity this middleware resolved may act, given the access
/// key whose signature s3s actually verified (`None` = s3s saw no usable
/// credentials and verified nothing).
///
/// This middleware resolves identity from the request text; s3s is the only
/// signature authority. The two parse the request independently, so they can
/// disagree: with two `Authorization` headers s3s sees none (`get_unique`),
/// and a SigV2 query is verified by s3s while we read the v4 header. Either
/// way the resolved user is honoured only when s3s verified THAT user's key.
///
/// - No resolved user: nothing is granted here (open mode, `HEAD /` probe,
///   CORS preflight, form-POST policy deferral) — allow.
/// - `$anonymous` (admission allow-anonymous): carries only public-prefix
///   rights, needs no signature — allow.
/// - Any other user: s3s must have verified the same access key.
pub fn resolved_identity_is_verified(
    resolved: Option<&AuthenticatedUser>,
    verified_access_key: Option<&str>,
) -> bool {
    match resolved {
        None => true,
        Some(user) if user.is_anonymous() => true,
        Some(user) => verified_access_key.is_some_and(|verified| {
            crate::security::secret_eq(verified.as_bytes(), user.access_key_id.as_bytes())
        }),
    }
}

/// Per-request record of how far authentication got, shared (one `Arc`)
/// between this middleware, the IAM authorization middleware and the s3s
/// access hook. This middleware only RESOLVES identity; s3s verifies the
/// signature later. So the brute-force limiter can only learn the outcome
/// after the inner layers ran: success is a signature s3s verified, failure
/// is a 403 that never reached that point.
#[derive(Clone, Default)]
pub struct AuthOutcome(
    Arc<AtomicU8>,
    Arc<std::sync::atomic::AtomicBool>,
    /// The request's wait place in its peer bucket (none when the bucket is
    /// full); verifying the signature gives it back.
    Arc<std::sync::Mutex<Option<rate_limiter::UnprovenTicket>>>,
    /// The limiter places the request holds while its signature is checked;
    /// verifying the signature gives them back.
    Arc<std::sync::Mutex<Option<Arc<rate_limiter::Attempt>>>>,
);

// 0 (the `Default`) is pending: nothing verified yet.
const OUTCOME_VERIFIED: u8 = 1;

impl AuthOutcome {
    /// s3s verified the signature of the resolved identity.
    pub fn mark_verified(&self) {
        self.0.store(OUTCOME_VERIFIED, Ordering::Release);
        drop(self.release_ticket());
        if let Some(attempt) = self.3.lock().unwrap_or_else(|e| e.into_inner()).take() {
            attempt.release();
        }
    }

    fn hold_attempt(&self, attempt: Arc<rate_limiter::Attempt>) {
        *self.3.lock().unwrap_or_else(|e| e.into_inner()) = Some(attempt);
    }

    fn hold_ticket(&self, ticket: rate_limiter::UnprovenTicket) {
        *self.2.lock().unwrap_or_else(|e| e.into_inner()) = Some(ticket);
    }

    fn release_ticket(&self) -> Option<rate_limiter::UnprovenTicket> {
        self.2.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    /// s3s verified a signature.
    pub fn is_verified(&self) -> bool {
        self.state() == OUTCOME_VERIFIED
    }

    /// The verified request resolved to a real principal (not open access).
    pub fn mark_identified(&self) {
        self.1.store(true, Ordering::Release);
    }

    pub fn is_identified(&self) -> bool {
        self.1.load(Ordering::Acquire)
    }

    fn state(&self) -> u8 {
        self.0.load(Ordering::Acquire)
    }
}

/// What the brute-force limiter records once the response is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimiterVerdict {
    /// s3s verified the signature: reset the IP's failure counter.
    Success,
    /// A 403 before verification: bad signature, expired or skewed
    /// request, or an identity s3s did not verify.
    Failure,
    /// Nothing learned about the credential (gate 503, ...).
    Neither,
}

/// Pure decision for [`LimiterVerdict`] from the request outcome and status.
///
/// A verified PRESIGNED request is not a success: it proves that the signer
/// knew the secret, not the caller. Anyone holding a link could otherwise
/// reset the IP's counter between wrong-secret guesses.
pub fn limiter_verdict(
    outcome: &AuthOutcome,
    status: axum::http::StatusCode,
    presigned: bool,
) -> LimiterVerdict {
    match outcome.state() {
        OUTCOME_VERIFIED if presigned => LimiterVerdict::Neither,
        OUTCOME_VERIFIED => LimiterVerdict::Success,
        _ if status == axum::http::StatusCode::FORBIDDEN => LimiterVerdict::Failure,
        _ => LimiterVerdict::Neither,
    }
}

/// Pure: whether a request takes part in replay detection. Only mutating
/// requests do. A replayed GET/HEAD re-reads the same bytes, and SDKs emit
/// byte-identical same-second signatures for reads and their retries
/// (beshu-tech/deltaglider_proxy#24), so caching read signatures costs
/// memory for the whole window and protects nothing.
pub fn replay_tracked(method: &axum::http::Method) -> bool {
    use axum::http::Method;
    !matches!(*method, Method::GET | Method::HEAD)
}

/// Pure: whether a duplicate signature seen `since_first` after its first
/// copy is served as a retry instead of refused as a replay. Only PUT and
/// DELETE, and only inside the signing second: SigV4 timestamps have
/// one-second resolution, so an SDK that retries in the second it signed
/// (after a lost response or a gateway 5xx) sends the same signature. A
/// retry signed in a later second carries a new signature anyway. The
/// second is measured on the server clock from the first copy, not from
/// `x-amz-date`, so client clock skew cannot stretch it. PUT and DELETE
/// repeat the same effect; other mutations (POST) stay strict.
pub fn same_second_retry_served(method: &axum::http::Method, since_first: Duration) -> bool {
    use axum::http::Method;
    matches!(*method, Method::PUT | Method::DELETE) && since_first < Duration::from_secs(1)
}

/// Settle a replay-cache claim once the response is known. A first copy
/// that failed gives its slot back (a retry of a failed mutation is not a
/// replay), but only while the slot is still its own. Any copy that
/// succeeded seals the slot: the mutation happened, so a later failure of
/// another copy must not give it back. The seal keeps the earlier time
/// base, and it puts the slot back when a failed first copy already gave it
/// up. A retry that failed changes nothing.
fn settle_replay_claim(
    cache: &ReplayCache,
    sig: &str,
    claim: &ReplayClaim,
    status: axum::http::StatusCode,
) {
    let kept = replay_slot_kept(status);
    match claim {
        ReplayClaim::Claimed { id, .. } if !kept => {
            cache.remove_if(sig, |_, slot| slot.pending == Some(*id));
        }
        ReplayClaim::Claimed { first_seen, .. } | ReplayClaim::Retry { first_seen } if kept => {
            seal_replay_slot(cache, sig, *first_seen);
        }
        _ => {}
    }
}

fn seal_replay_slot(cache: &ReplayCache, sig: &str, first_seen: Instant) {
    let seal = |slot: &mut ReplaySlot| {
        slot.pending = None;
        slot.first_seen = slot.first_seen.min(first_seen);
    };
    // The common case (the slot is there) needs no key allocation.
    if let Some(mut slot) = cache.get_mut(sig) {
        seal(&mut slot);
        return;
    }
    cache
        .entry(sig.to_string())
        .and_modify(seal)
        .or_insert(ReplaySlot {
            first_seen,
            pending: None,
        });
}

/// Whether a request that claimed a replay-cache slot keeps it once its
/// response is known: only on success (2xx/3xx). A failed mutation had no
/// effect, so a byte-identical retry of it is not a replay.
pub fn replay_slot_kept(status: axum::http::StatusCode) -> bool {
    status.is_success() || status.is_redirection()
}

/// Request extension carrying the client-claimed payload hash from
/// `x-amz-content-sha256`. Inserted by this middleware after identity
/// resolution (s3s verifies the SIGNATURE, which covers this header value, so
/// the claimed hash is signature-bound). Downstream handlers (the PUT path)
/// compare it against the actual body's SHA-256 to close the H1 integrity gap.
///
/// Sentinel values that disable the body-hash comparison here:
/// - `UNSIGNED-PAYLOAD`: client opted out of body-hash signing.
/// - `STREAMING-AWS4-HMAC-SHA256-PAYLOAD` and the other STREAMING-*
///   variants: the chunked-payload protocol authenticates each chunk with a
///   signature chain, which s3s verifies UPSTREAM (the sole SigV4 authority)
///   before the handler runs, handing us the already de-chunked body. There
///   is no single body-hash to compare, so `is_verifiable_hex()` returns
///   false and the payload is accepted (integrity already enforced). Rejecting
///   these here 501'd authenticated streaming PUTs (X-ray H15).
#[derive(Debug, Clone)]
pub struct SignedPayloadHash(pub String);

/// The client IP of this request (`extract_client_ip_with_peer`: the peer,
/// or the XFF client behind a `DGP_TRUSTED_PROXY_CIDRS` proxy), injected
/// into request extensions so handlers that run a SECOND
/// authorization the middleware never saw — e.g. CopyObject's source-read
/// check — can build a policy context with `aws:SourceIp` and honor IP-scoped
/// conditions. Without it those checks silently ignore IP conditions.
#[derive(Debug, Clone)]
pub struct RequestClientIp(pub std::net::IpAddr);

impl SignedPayloadHash {
    /// The header value as sent (it may be uppercase hex).
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// Whether this value is a verifiable 64-char hex SHA-256 the
    /// body can be compared to. Returns false for UNSIGNED-PAYLOAD,
    /// STREAMING variants, and anything that's not 64 hex chars.
    pub fn is_verifiable_hex(&self) -> bool {
        let v = self.0.as_str();
        v.len() == 64
            && v.bytes().all(|b| {
                b.is_ascii_digit() || (b'a'..=b'f').contains(&b) || (b'A'..=b'F').contains(&b)
            })
    }

    /// H1 SigV4 integrity check: confirm the body's actual SHA-256 matches
    /// the value the client signed in `x-amz-content-sha256`. The signature
    /// covers the canonical request which only sees the header value, not
    /// the body bytes — so a credentialed client could otherwise sign hash
    /// A and ship body B unless the receiver verifies downstream.
    ///
    /// Sentinels that disable body-hash comparison here:
    ///   * `UNSIGNED-PAYLOAD` — client opted out (returns Ok).
    ///   * `STREAMING-*` variants — the per-chunk signature chain is verified
    ///     UPSTREAM by s3s (`aws_chunked_stream::check_signature`, the sole
    ///     SigV4 authority since the dedup), and s3s hands us the already
    ///     de-chunked body. There is no single body-hash to compare, exactly
    ///     like UNSIGNED. Returning NotImplemented here rejected valid
    ///     authenticated streaming PUTs with 501 (X-ray H15) while the
    ///     anonymous path — no SignedPayloadHash injected — worked; the
    ///     asymmetry was the bug.
    ///
    /// Comparison uses `subtle::ConstantTimeEq` to deny timing-side-channel
    /// inference of the signed hash.
    pub fn verify_against_body(&self, body: &[u8]) -> Result<(), super::S3Error> {
        // STREAMING and UNSIGNED both have no verifiable single hash here; the
        // streaming chunk signatures are enforced by s3s upstream.
        if !self.is_verifiable_hex() {
            return Ok(());
        }
        self.verify_against_digest(&hex::encode(Sha256::digest(body)))
    }

    /// [`Self::verify_against_body`] for a body hashed while it arrived:
    /// `sha256_hex` is its SHA-256 in hex (either case). Constant time.
    pub fn verify_against_digest(&self, sha256_hex: &str) -> Result<(), super::S3Error> {
        if !self.is_verifiable_hex() {
            return Ok(());
        }
        // The header may be uppercase hex.
        let actual = sha256_hex.to_ascii_lowercase();
        let claimed = self.as_str().to_ascii_lowercase();
        let matches: bool = ConstantTimeEq::ct_eq(actual.as_bytes(), claimed.as_bytes()).into();
        if !matches {
            return Err(super::S3Error::BadDigest);
        }
        Ok(())
    }
}

/// Request-extension marker: the access key id of this request has no
/// principal (unknown or disabled). s3s fails its signature against a secret
/// nobody has; the access hook refuses the request even if s3s verified it
/// (a signature of another identity, in a second place of the request).
#[derive(Debug, Clone, Copy)]
pub struct UnresolvedCredential;

/// Request-extension marker: this request was authenticated through a
/// presigned URL (query-string SigV4), i.e. by the link holder, not by a
/// caller who holds the signer's credentials.
#[derive(Debug, Clone, Copy)]
pub struct PresignedRequest;

/// Common intermediate representation for SigV4 parameters,
/// populated from either Authorization header or presigned URL query params.
/// The SigV4 fields this middleware still needs post-dedup: the ACCESS KEY
/// (identity resolution), the SIGNATURE string (replay-cache key), and the
/// PAYLOAD HASH (`SignedPayloadHash` for the H1 body-integrity check). The
/// canonical-request material (scope, signed-headers, date, canonical query)
/// is gone — s3s reconstructs and verifies the signature itself.
pub(crate) struct SigV4Params {
    pub(crate) access_key: String,
    signature: String,
    payload_hash: String,
}

impl SigV4Params {
    /// The SigV4 parameters of a request: the presigned query, else the
    /// `Authorization` header. The error carries its audit label.
    pub(crate) fn of_request(
        uri: &axum::http::Uri,
        headers: &axum::http::HeaderMap,
    ) -> Result<Self, (S3Error, &'static str)> {
        if has_presigned_query_params(uri.query().unwrap_or("")) {
            Self::from_query(uri, headers).map_err(|e| {
                let reason = if matches!(e, S3Error::RequestExpired { .. }) {
                    "expired_presigned"
                } else {
                    "invalid_presigned"
                };
                (e, reason)
            })
        } else {
            Self::from_headers(headers).map_err(|e| (e, "missing_header"))
        }
    }

    /// Extract SigV4 parameters from the Authorization header path.
    fn from_headers(headers: &axum::http::HeaderMap) -> Result<Self, S3Error> {
        let auth_header = match headers.get("authorization") {
            Some(v) => match v.to_str() {
                Ok(s) => s.to_string(),
                Err(_) => {
                    warn!("SigV4: invalid Authorization header encoding");
                    return Err(S3Error::InvalidArgument(
                        "Invalid Authorization header encoding".to_string(),
                    ));
                }
            },
            None => {
                debug!("SigV4: no Authorization header, rejecting");
                return Err(S3Error::AccessDenied);
            }
        };

        let parsed = match parse_auth_header(&auth_header) {
            Some(p) => p,
            None => {
                warn!("SigV4: failed to parse Authorization header");
                return Err(S3Error::InvalidArgument(
                    "Invalid Authorization header format".to_string(),
                ));
            }
        };

        refuse_unsigned_amz_headers(&parsed.signed_headers, headers)?;

        let payload_hash = headers
            .get("x-amz-content-sha256")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("UNSIGNED-PAYLOAD")
            .to_string();

        Ok(SigV4Params {
            access_key: parsed.access_key,
            signature: parsed.signature,
            payload_hash,
        })
    }

    /// Extract SigV4 parameters from presigned URL query params.
    fn from_query(uri: &axum::http::Uri, headers: &axum::http::HeaderMap) -> Result<Self, S3Error> {
        let target = RequestTarget::from_uri(uri)
            .map_err(|_| S3Error::InvalidArgument("Invalid URI encoding".to_string()))?;
        let param = |name: &str| target.query_value(name).unwrap_or_default().to_string();

        let credential = param("X-Amz-Credential");
        let signature = param("X-Amz-Signature");
        let amz_date = param("X-Amz-Date");
        let expires = param("X-Amz-Expires");

        refuse_unsigned_amz_headers(&param("X-Amz-SignedHeaders"), headers)?;

        if credential.is_empty() || signature.is_empty() {
            debug!("SigV4 presigned: missing credential or signature");
            return Err(S3Error::AccessDenied);
        }

        // Parse credential: AKID/date/region/service/aws4_request
        let (access_key, credential_scope) = match credential.split_once('/') {
            Some(pair) => pair,
            None => {
                warn!("SigV4 presigned: invalid credential format");
                return Err(S3Error::AccessDenied);
            }
        };

        // Validate credential scope format: date/region/s3/aws4_request
        let scope_parts: Vec<&str> = credential_scope.split('/').collect();
        if scope_parts.len() != 4 || scope_parts[2] != "s3" || scope_parts[3] != "aws4_request" {
            warn!(
                "SigV4 presigned: malformed credential scope: {}",
                credential_scope
            );
            return Err(S3Error::InvalidArgument(
                "Invalid credential scope format".into(),
            ));
        }

        // Check expiration — hard-fail on parse errors and out-of-range values.
        let expires_secs = parse_presigned_expires(&expires).map_err(|e| {
            warn!("SigV4 presigned: refused X-Amz-Expires {:?}: {e}", expires);
            S3Error::InvalidArgument(e)
        })?;

        let request_time = chrono::NaiveDateTime::parse_from_str(&amz_date, "%Y%m%dT%H%M%SZ")
            .map_err(|_| {
                warn!("SigV4 presigned: unparseable X-Amz-Date: {:?}", amz_date);
                S3Error::InvalidArgument(format!("Invalid X-Amz-Date: {}", amz_date))
            })?;

        let request_utc = request_time.and_utc();
        let now = chrono::Utc::now();

        // Reject presigned URLs signed far in the future — prevents "permanent" URLs
        // by crafting X-Amz-Date in year 2099. Allow up to MAX_PRESIGNED_EXPIRY in the future.
        let future_limit = chrono::Duration::seconds(MAX_PRESIGNED_EXPIRY);
        if request_utc > now.checked_add_signed(future_limit).unwrap_or(now) {
            warn!(
                "SigV4 presigned: X-Amz-Date {} is too far in the future (limit: {} seconds ahead)",
                amz_date, MAX_PRESIGNED_EXPIRY
            );
            return Err(S3Error::RequestTimeTooSkewed);
        }

        // In range by the checks above; `checked_` so no date near chrono's
        // limits can panic here.
        let Some(expiry) = request_utc.checked_add_signed(chrono::Duration::seconds(expires_secs))
        else {
            return Err(S3Error::AccessDenied);
        };
        if now > expiry {
            debug!("SigV4 presigned: URL expired (expired at {})", expiry);
            let stamp = |t: chrono::DateTime<chrono::Utc>| {
                t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
            };
            return Err(S3Error::RequestExpired {
                expires: stamp(expiry),
                server_time: stamp(now),
            });
        }

        Ok(SigV4Params {
            access_key: access_key.to_string(),
            signature,
            payload_hash: "UNSIGNED-PAYLOAD".to_string(),
        })
    }
}

/// The `x-amz-*` headers that stay unsigned although they are allowed:
/// CloudFront adds `x-amz-cf-id` to every request it forwards, and it has no
/// S3 meaning.
pub(crate) const UNSIGNED_AMZ_EXEMPT: [&str; 1] = ["x-amz-cf-id"];

/// Refuse a request with an `x-amz-*` header that its signed-header list
/// (`X-Amz-SignedHeaders`, or `SignedHeaders=` of the `Authorization`
/// header) does not name: 403 AccessDenied, as AWS does. THE rule of
/// presigned and header auth; it does not depend on which key signed.
fn refuse_unsigned_amz_headers(
    signed_headers: &str,
    headers: &axum::http::HeaderMap,
) -> Result<(), S3Error> {
    let unsigned = unsigned_amz_headers(signed_headers, headers.keys().map(|k| k.as_str()));
    if unsigned.is_empty() {
        return Ok(());
    }
    warn!("SigV4: headers not listed in the signed headers: {unsigned:?}");
    Err(S3Error::AccessDeniedReason(format!(
        "There were headers present in the request which were not signed: {}",
        unsigned.join(", ")
    )))
}

/// The `x-amz-*` headers of a request that its signed-header list does not
/// name. A presigned link signs `host` only, so any `x-amz-*` header is the
/// link holder's own (`x-amz-copy-source` turns a PUT into a CopyObject,
/// `x-amz-meta-*` sets unsigned metadata); on header auth, such a header was
/// added by someone else than the signer. AWS refuses both. Other headers
/// (`Content-Type`, ...) may stay unsigned, as on AWS.
fn unsigned_amz_headers<'a>(
    signed_headers: &str,
    names: impl Iterator<Item = &'a str>,
) -> Vec<String> {
    let signed: Vec<String> = signed_headers
        .split(';')
        .map(|h| h.trim().to_ascii_lowercase())
        .collect();
    let mut out: Vec<String> = names
        .map(str::to_ascii_lowercase)
        .filter(|n| {
            n.starts_with("x-amz-")
                && !signed.contains(n)
                && !UNSIGNED_AMZ_EXEMPT.contains(&n.as_str())
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// AWS caps presigned URL expiry at 7 days (604,800 seconds).
const MAX_PRESIGNED_EXPIRY: i64 = 604_800;

/// `X-Amz-Expires` as seconds: required (a URL with no limit is refused),
/// a number, and within 1..=604800. A negative value is no URL, and a huge
/// one overflowed the expiry arithmetic (a pre-auth panic). Pure, shared by
/// the credentialed path and open access, so the cap does not depend on the
/// auth mode.
fn parse_presigned_expires(expires: &str) -> Result<i64, String> {
    if expires.is_empty() {
        return Err("X-Amz-Expires is required for presigned URLs".into());
    }
    let secs: i64 = expires
        .parse()
        .map_err(|_| format!("Invalid X-Amz-Expires: {expires}"))?;
    if secs < 1 {
        return Err(format!("X-Amz-Expires={secs} must be at least 1 second"));
    }
    if secs > MAX_PRESIGNED_EXPIRY {
        return Err(format!(
            "X-Amz-Expires={secs} exceeds maximum of {MAX_PRESIGNED_EXPIRY} seconds (7 days)"
        ));
    }
    Ok(secs)
}

/// Whether a request carries SigV2 credentials: the query parameters
/// `AWSAccessKeyId` / `Signature`, or an `Authorization: AWS <key>:<sig>`
/// header. The proxy supports SigV4 only; s3s would verify a SigV2 query
/// while this middleware reads the SigV4 header, so it is refused first.
fn carries_sigv2_credentials(headers: &axum::http::HeaderMap, query: &str) -> bool {
    let in_query = RequestTarget::parse("/", Some(query)).is_ok_and(|t| {
        t.query.iter().any(|(k, _)| {
            k.eq_ignore_ascii_case("AWSAccessKeyId") || k.eq_ignore_ascii_case("Signature")
        })
    });
    in_query
        || headers
            .get_all(axum::http::header::AUTHORIZATION)
            .iter()
            .any(|v| {
                let b = v.as_bytes();
                b.len() >= 4 && b[..4].eq_ignore_ascii_case(b"AWS ")
            })
}

/// Check whether the query string contains presigned URL parameters.
/// Uses proper key-level parsing instead of substring matching.
pub(crate) fn has_presigned_query_params(query: &str) -> bool {
    RequestTarget::parse("/", Some(query)).is_ok_and(|t| t.is_presigned_v4())
}

/// Fuzz entry (`fuzz_entry::sigv4`): the identity parse this middleware runs
/// before s3s, `(access key, signature)`.
#[doc(hidden)]
pub fn fuzz_sigv4_identity(request: &Request<Body>) -> Option<(String, String)> {
    let params = SigV4Params::of_request(request.uri(), request.headers()).ok()?;
    Some((params.access_key, params.signature))
}

/// Axum middleware that verifies SigV4 signatures when auth is configured.
///
/// Inserted as a layer around the router. If `auth` is `None` (no credentials
/// configured), all requests pass through unchanged.
// `Err` is the early-response short-circuit axum middleware idiom; boxing an
// `http::Response` on the per-request hot path to please `result_large_err`
// (clippy ≥ 1.98) buys nothing.
#[allow(clippy::result_large_err)]
pub async fn sigv4_auth_middleware(
    mut request: Request<Body>,
    next: Next,
) -> Result<Response, Response> {
    // IAM state is read from an ArcSwap so admin API user management
    // updates take effect immediately without restart.
    let iam_snapshot = request
        .extensions()
        .get::<SharedIamState>()
        .map(|swap| swap.load_full());

    let metrics = request.extensions().get::<Arc<Metrics>>().cloned();
    let rate_limiter = request.extensions().get::<S3Limiter>().cloned();
    let replay_cache = request.extensions().get::<ReplayCache>().cloned();
    let replay_window = request.extensions().get::<ReplayWindow>().map_or_else(
        || crate::config::RuntimeTuning::default().replay_window(),
        |w| w.0,
    );

    // Fold the config-DB lock flag + IamState into ONE exhaustive auth
    // decision. The lock is a first-class route (not a pre-match `if`), so a
    // router-layer reorder can never silently un-lock the server. The
    // `ConfigDbMismatchGuard` marker is injected by `build_s3_router` when no
    // config DB key decrypts the config DB. A missing IAM extension (a
    // router built without it) fails closed: deny all.
    let config_db_key_mismatch = request
        .extensions()
        .get::<crate::api::ConfigDbMismatchGuard>()
        .is_some();
    let deny_all = IamState::deny_all();
    let iam_state = iam_snapshot.as_deref().unwrap_or(&deny_all);
    let anonymous_admitted = request
        .extensions()
        .get::<crate::admission::AdmissionAllowAnonymous>()
        .is_some()
        && request
            .extensions()
            .get::<crate::bucket_policy::SharedPublicPrefixSnapshot>()
            .is_some();
    let route = auth_route(
        request.method(),
        request.uri(),
        request.headers(),
        config_db_key_mismatch,
        iam_state,
        anonymous_admitted,
    );
    match route {
        // SigV2 is not supported, in any auth mode and on any path.
        AuthRoute::Sigv2Refused => {
            warn!("SigV2 credentials refused: only AWS Signature Version 4 is supported");
            if let Some(m) = &metrics {
                m.auth_failures_total
                    .with_label_values(&["sigv2_unsupported"])
                    .inc();
            }
            return Err(sigv2_refusal().into_response());
        }
        // Clear 503 with a recovery hint, NOT a misleading 500: the proxy
        // must not serve data without working authentication.
        AuthRoute::Locked => {
            return Err(config_db_locked().into_response());
        }
        // Open access (no auth configured): pass through.
        AuthRoute::Open => {
            if let Some(refusal) = open_access_refusal(request.uri()) {
                return Err(refusal.into_response());
            }
            return Ok(next.run(request).await);
        }
        // CORS preflight: browsers send OPTIONS without credentials.
        AuthRoute::Preflight => return Ok(next.run(request).await),
        AuthRoute::Probe => {
            debug!("SigV4: allowing unauthenticated HEAD / (connection probe)");
            return Ok(next.run(request).await);
        }
        AuthRoute::Anonymous | AuthRoute::FormPost | AuthRoute::Credential(_) => {}
    }

    // Extract client IP for rate limiting/session security.
    let peer_ip = request
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|ci| ci.0.ip());
    let client_ip = rate_limiter::extract_client_ip_with_peer(request.headers(), peer_ip);

    // Extract audit fields before the closure captures them. Use the PEER-aware
    // resolver so audit lines agree with the rate limiter on the client IP for
    // this request (else audit logs "unknown" while the limiter keys on the peer).
    let (audit_ip, audit_ua) =
        crate::audit::extract_client_info_with_peer(request.headers(), peer_ip);

    // Metrics + audit line for a refused credential. Every refusal is
    // logged; only a signature s3s rejected feeds the limiter
    // (`record_auth_failure`). A request with no credential, a malformed
    // one, an expired link or an unknown access key never reached a
    // signature check, so it teaches the sender nothing about a secret.
    // Counting them let any anonymous client lock out a shared peer IP.
    let log_auth_failure = {
        let metrics = metrics.clone();
        let audit_ip = audit_ip.clone();
        let audit_ua = audit_ua.clone();
        move |reason: &str| {
            if let Some(m) = &metrics {
                m.auth_attempts_total.with_label_values(&["failure"]).inc();
                m.auth_failures_total.with_label_values(&[reason]).inc();
            }
            crate::audit::audit_traffic_event(&crate::audit::AuditEvent {
                action: "login_failed",
                target: reason,
                ip: &audit_ip,
                ua: &audit_ua,
                ..Default::default()
            });
        }
    };
    let record_auth_failure = {
        let log_auth_failure = log_auth_failure.clone();
        let audit_ua = audit_ua.clone();
        move |reason: &str, access_key: &str, attempt: Option<&rate_limiter::Attempt>| {
            log_auth_failure(reason);
            // The limiter counts per (IP, access key): `key` names the key,
            // and `trust_proxy` tells whether `ip` is the real client or a
            // shared proxy address.
            if let (Some(attempt), Some(ip)) = (attempt, &client_ip) {
                let failed = attempt.fail();
                let (locked, count) = (!failed.locked.is_empty(), failed.count);
                let trust_proxy = crate::rate_limiter::trust_proxy_headers();
                let key = crate::rate_limiter::account_log_label(access_key, true);
                if locked {
                    warn!(
                        "SECURITY | event=brute_force_lockout | ip={} | key={} | trust_proxy={} | attempts={} | reason={} | ua={}",
                        ip, key, trust_proxy, count, reason, audit_ua
                    );
                } else if count >= 3 {
                    warn!(
                        "SECURITY | event=repeated_auth_failure | ip={} | key={} | trust_proxy={} | attempts={} | reason={} | ua={}",
                        ip, key, trust_proxy, count, reason, audit_ua
                    );
                }
            }
        }
    };
    // Reserve the limiter places of one check before it runs, so checks in
    // flight count against the limit. They decide nothing alone: a refused
    // place answers a request only once its signature failed.
    let begin_attempt = {
        let rate_limiter = rate_limiter.clone();
        move |key: Option<&str>| -> Option<Arc<rate_limiter::Attempt>> {
            let (rl, ip) = (rate_limiter.as_ref()?, *client_ip.as_ref()?);
            Some(Arc::new(match key {
                Some(key) => rl.begin_key(ip, key),
                None => rl.begin_form_post(ip),
            }))
        }
    };
    // The answer of a refused (address, key id) to a request whose
    // signature failed.
    let lockout_answer = move |access_key: &str, left: Duration| -> Response {
        if let Some(ip) = &client_ip {
            warn!(
                "SECURITY | event=brute_force_blocked | ip={} | key={} | trust_proxy={} | action=blocked",
                ip,
                crate::rate_limiter::account_log_label(access_key, true),
                crate::rate_limiter::trust_proxy_headers(),
            );
        }
        lockout_response(left)
    };

    // Replay rejection is NOT a credential failure: the signature is
    // cryptographically valid, the request is just a duplicate within the
    // window. We record it for observability (metrics + a distinct audit
    // action) but deliberately do NOT feed the per-IP brute-force lockout —
    // otherwise a retry-happy client holding a valid key could self-DoS its
    // own production key. See beshu-tech/deltaglider_proxy#24.
    let record_replay_rejection = {
        let metrics = metrics.clone();
        let audit_ip = audit_ip.clone();
        let audit_ua = audit_ua.clone();
        move || {
            if let Some(m) = &metrics {
                m.auth_failures_total
                    .with_label_values(&[REPLAY_REASON])
                    .inc();
            }
            crate::audit::audit_traffic_event(&crate::audit::AuditEvent {
                action: "replay_rejected",
                target: REPLAY_REASON,
                ip: &audit_ip,
                ua: &audit_ua,
                ..Default::default()
            });
        }
    };

    // The coordination status of the process. A router built without it
    // fails CLOSED for IAM users (`credential_view_or_closed`).
    let coordination = request
        .extensions()
        .get::<crate::coordination::CoordinationStatus>()
        .cloned();

    // Log every incoming request before auth check for debugging
    debug!(
        "Incoming request: {} {} (has auth header: {})",
        request.method(),
        crate::security::redact_uri_for_log(&request.uri().to_string()),
        request.headers().contains_key("authorization")
    );

    // NOTE: Status endpoints (health, stats, metrics) live under /_/ and are served
    // by the admin router, NOT the S3 router. Do NOT bypass auth for bare /health,
    // /stats, /metrics here — those are valid S3 bucket names and bypassing auth
    // would expose any bucket named "health" etc. without credentials.

    // ── Admission-chain anonymous pre-admit ──
    // The admission middleware (runs before this one) has already decided
    // whether this request should proceed as anonymous. If it planted an
    // `AdmissionAllowAnonymous` marker in request extensions, we mint the
    // scoped `$anonymous` user here and skip signature verification.
    // Public-prefix matching logic lives in `crate::admission`; this
    // middleware is now responsible only for materialising the principal.
    if let (AuthRoute::Anonymous, Some(admit), Some(snapshot)) = (
        &route,
        request
            .extensions()
            .get::<crate::admission::AdmissionAllowAnonymous>()
            .cloned(),
        request
            .extensions()
            .get::<crate::bucket_policy::SharedPublicPrefixSnapshot>()
            .map(|s| s.load_full()),
    ) {
        let anon_user =
            crate::admission::anonymous_principal(&snapshot, &admit.bucket, admit.grant.as_ref());

        crate::audit::audit_traffic_event(&crate::audit::AuditEvent {
            action: "public_read",
            user: "$anonymous",
            ip: &audit_ip,
            ua: &audit_ua,
            bucket: &admit.bucket,
            extra: &[
                ("matched_block", &admit.matched_block.to_string()),
                ("method", request.method().as_str()),
            ],
            ..Default::default()
        });

        crate::iam::insert_request_principal(request.extensions_mut(), Arc::new(anon_user));
        return Ok(next.run(request).await);
    }
    // The lockouts apply AFTER the anonymous branch: a public read needs
    // no credential. They are per (client IP, access key): another key's
    // failures at the same address (every client behind a reverse proxy
    // has the proxy's address) never refuse a key.
    // A browser form POST carries its signature in the policy fields; the
    // form handler checks it. One predicate decides both this deferral and
    // the router's interception (`form_post_bucket`). Its failures count
    // under one key per address (`FORM_POST_KEY`).
    let store = match route {
        AuthRoute::Credential(store) => store,
        AuthRoute::FormPost => {
            // The form handler checks the signature and settles the attempt;
            // a refused place answers only a form whose signature fails.
            if let Some(attempt) = begin_attempt(None) {
                request.extensions_mut().insert(FormAttempt(attempt));
            }
            debug!("SigV4: deferring POST form policy auth to object handler");
            return Ok(next.run(request).await);
        }
        // Answered above; dead by construction, and it fails safe.
        AuthRoute::Sigv2Refused
        | AuthRoute::Locked
        | AuthRoute::Open
        | AuthRoute::Preflight
        | AuthRoute::Probe
        | AuthRoute::Anonymous => return Err(S3Error::AccessDenied.into_response()),
    };
    let params = SigV4Params::of_request(request.uri(), request.headers()).map_err(
        |(refusal, reason)| {
            log_auth_failure(reason);
            refusal.into_response()
        },
    )?;
    // The place depends on the key id as SENT, before any lookup: it is
    // the same for a key id that exists and one that does not.
    let attempt = begin_attempt(Some(&params.access_key));
    // Why the key id has no principal (unknown or disabled), if so. Such a
    // request still goes to s3s, which fails its signature like a wrong
    // secret; the answer never tells which key ids exist.
    let mut unresolved: Option<&'static str> = None;

    // NOTE: this resolves IDENTITY only. The SIGNATURE is verified downstream by
    // s3s (`DeltaGliderS3sAuth`, startup.rs) — the sole signature authority. s3s
    // rejects a forged/absent-secret signature before any handler runs (proven:
    // tests/auth_integration_test.rs::test_forged_*). This middleware no longer
    // re-derives the signature; it produces the AuthenticatedUser + payload-hash
    // that the authz middleware and handlers consume. s3s parses the request on
    // its own, so the s3s access hook (`resolved_identity_is_verified`) refuses
    // the request unless s3s verified the SAME access key resolved here.
    // The users of the IAM database are judged only once the database is
    // confirmed (or the operator accepted the local copy):
    // `CoordinationStatus::credential_view`.
    if matches!(store, SignerStore::Iam(_))
        && crate::coordination::status::credential_view_or_closed(coordination.as_ref(), iam_state)
            .is_err()
    {
        return Err(iam_unconfirmed_response());
    }
    let authenticated_user = match resolve_signer(store, &params.access_key) {
        Ok(principal) => Some(principal),
        Err(reason) => {
            unresolved = Some(reason);
            None
        }
    };
    if unresolved.is_some() {
        request.extensions_mut().insert(UnresolvedCredential);
    }

    // Identity resolved (a known, enabled access key). s3s verifies the
    // signature downstream; a forged one is rejected there before any handler.
    // Success and failure are recorded only after that (see `AuthOutcome`):
    // resetting the limiter here, before verification, meant a wrong-secret
    // loop on a known key was never counted (S19).
    // The drain middleware outside this layer may have put one already.
    let outcome = match request.extensions().get::<AuthOutcome>() {
        Some(existing) => existing.clone(),
        None => {
            let fresh = AuthOutcome::default();
            request.extensions_mut().insert(fresh.clone());
            fresh
        }
    };

    // A wait place of this peer bucket, held until s3s verifies the signature.
    // A full bucket gives none: that request is still checked and served as
    // usual, but if its signature fails it is answered at once, with no wait.
    if let (Some(rl), Some(ip)) = (&rate_limiter, &client_ip) {
        if let Some(ticket) = rl.try_open_unproven(ip) {
            outcome.hold_ticket(ticket);
        }
    }
    if let Some(attempt) = &attempt {
        outcome.hold_attempt(attempt.clone());
    }

    // Replay attack detection: reject a duplicate signature of a MUTATING
    // request within DGP_REPLAY_WINDOW_SECS (the default and its reason:
    // `RuntimeTuning::replay_window_secs`). Memory is capped at
    // MAX_REPLAY_ENTRIES. The cache is per instance: behind a load balancer,
    // a replay sent to another node is not detected.
    //
    // The check-and-insert is one DashMap `entry()` call, atomic under the
    // per-key shard lock, so two concurrent duplicates cannot both pass
    // (except PUT/DELETE retries inside the first copy's second).
    //
    // Not tracked: presigned URLs (designed to be reused) and GET/HEAD (see
    // `replay_tracked`).
    let is_presigned = has_presigned_query_params(request.uri().query().unwrap_or(""));
    // The cache slot this request claimed or retried, settled once the
    // response is known (`settle_replay_claim`).
    let mut replay_claim: Option<(ReplayCache, String, ReplayClaim)> = None;
    if let Some(ref cache) = replay_cache {
        if !is_presigned && replay_tracked(request.method()) {
            // Expired entries go in the periodic sweep (`init_replay_cache`),
            // not here: a full retain per request is O(cache) with a 900 s
            // window. Only an over-cap cache is pruned inline.
            if cache.len() > MAX_REPLAY_ENTRIES {
                prune_replay_cache(cache, replay_window, MAX_REPLAY_ENTRIES, Instant::now());
                if cache.len() > MAX_REPLAY_ENTRIES {
                    warn!(
                        "SECURITY | Replay cache still at {} entries after hard-cap eviction — possible flood attack",
                        cache.len()
                    );
                }
            }

            let sig = &params.signature;
            let claim =
                claim_replay_slot(cache, sig, request.method(), replay_window, Instant::now());

            if claim == ReplayClaim::Duplicate {
                warn!(
                    "SigV4: replay detected — {} {} sig={}… (duplicate within {:?})",
                    request.method(),
                    request.uri().path(),
                    crate::security::str_prefix(&params.signature, 12),
                    replay_window
                );
                // Distinct from a credential failure: observability only, no lockout.
                record_replay_rejection();
                return Err(
                    S3Error::InvalidArgument("Request replay detected".to_string()).into_response(),
                );
            }
            replay_claim = Some((cache.clone(), sig.clone(), claim));
        }
    }

    // Insert authenticated user into request extensions (for authorization middleware)
    if let Some(user) = authenticated_user {
        debug!("SigV4: authenticated user '{}'", user.name);
        crate::iam::insert_request_principal(request.extensions_mut(), user);
    }
    // A presigned URL authenticates as its SIGNER, but whoever holds the link
    // is an anonymous party (the docs recommend presigned links over public
    // prefixes for third parties). Handlers that hide deployment provenance
    // from anonymous readers check this marker alongside `$anonymous`.
    if is_presigned {
        request.extensions_mut().insert(PresignedRequest);
    }

    // Stash the policy IP so handlers running a SECONDARY authz the
    // authorization middleware never sees (CopyObject source-read) can build a
    // policy context with aws:SourceIp and honor IP-scoped conditions.
    if let Some(policy_ip) = client_ip {
        request.extensions_mut().insert(RequestClientIp(policy_ip));
    }

    // H1 SigV4 fix: stash the verified `x-amz-content-sha256` so the
    // PUT handler can compare it against the actual body's SHA-256.
    // Without this, a credentialed client could sign hash A and ship
    // body B — middleware would still accept the signature (it's
    // computed over the canonical-request, which only sees the header
    // value, not the body bytes) and the proxy would store body B.
    request
        .extensions_mut()
        .insert(SignedPayloadHash(params.payload_hash.clone()));

    let mut response = next.run(request).await;
    // A verified request gave its place back; any other keeps it through its delay.
    let mut ticket = outcome.release_ticket();
    // Only a request that succeeded keeps its signature in the replay cache.
    // An SDK retries a 503 (gate SlowDown, backend outage) within the same
    // signing second with a byte-identical signature; refusing that retry
    // as a replay would turn a retryable error into a hard 400. The slot is
    // held while the request runs, so a concurrent duplicate still fails.
    if let Some((cache, sig, claim)) = replay_claim {
        settle_replay_claim(&cache, &sig, &claim, response.status());
    }
    // A refused place answers only a request whose signature s3s did not verify.
    let refused = attempt
        .as_ref()
        .and_then(|a| a.refusal())
        .map(|(_, left)| left);
    if let Some(left) = lockout_refusal(refused, outcome.is_verified()) {
        // The longest delay: a guess during a lockout is never cheaper than before it.
        let mut answer = lockout_answer(&params.access_key, left);
        wait_in_place(
            &mut answer,
            rate_limiter::MAX_PROGRESSIVE_DELAY,
            ticket.take(),
        );
        return Ok(answer);
    }
    match limiter_verdict(&outcome, response.status(), is_presigned) {
        LimiterVerdict::Success => {
            // No limiter write: a verified request proves one access key's
            // secret, and the per-IP count holds the guesses at every
            // secret this address tried (review B2).
            if let Some(m) = &metrics {
                m.auth_attempts_total.with_label_values(&["success"]).inc();
            }
        }
        LimiterVerdict::Failure => {
            record_auth_failure(
                unresolved.unwrap_or("signature_rejected"),
                &params.access_key,
                attempt.as_deref(),
            );
            // Progressive delay on the REFUSED response only: a verified
            // request from a shared address is never slowed by another
            // client's failures. The wait runs outside the request slots
            // (`RefusalDelay`). An uncounted failure waits the longest.
            if let Some(attempt) = &attempt {
                let delay = attempt.failure_delay();
                if !delay.is_zero() {
                    wait_in_place(&mut response, delay, ticket.take());
                }
            }
        }
        LimiterVerdict::Neither => {}
    }
    Ok(response)
}

/// A refusal that waits before it is sent. The request slots give their
/// permits back and then wait (`s3_router::request_slots`), so a failed
/// signature that waits holds no slot; it holds its wait place of its peer
/// bucket until the wait ends.
#[derive(Clone)]
pub(crate) struct RefusalDelay(Arc<DelayHold>);

struct DelayHold {
    delay: Duration,
    _place: rate_limiter::UnprovenTicket,
}

/// Make `response` wait `delay` in a place of its peer bucket. A request with
/// no place (the bucket was full) waits not at all: the sleeping refusals of
/// one address never pass the cap, and a verified request is never refused.
fn wait_in_place(
    response: &mut Response,
    delay: Duration,
    place: Option<rate_limiter::UnprovenTicket>,
) {
    if let Some(place) = place {
        response
            .extensions_mut()
            .insert(RefusalDelay(Arc::new(DelayHold {
                delay,
                _place: place,
            })));
    }
}

impl RefusalDelay {
    pub(crate) async fn wait(&self) {
        tokio::time::sleep(self.0.delay).await;
    }
}

/// Request extension of a browser form POST: the limiter places of its
/// (address, form key). The form handler fails them when the form's
/// signature fails (a refused place answers `lockout_response`); a drop
/// gives them back.
#[derive(Clone)]
pub struct FormAttempt(pub Arc<rate_limiter::Attempt>);

/// THE lockout answer: `503 SlowDown` with `Retry-After`, which S3 clients
/// understand. Sent only to a request whose signature did not verify.
pub(crate) fn lockout_response(left: Duration) -> Response {
    let (secs, message) = crate::rate_limiter::lockout_message(left);
    let mut resp = S3Error::SlowDown(format!(
        "Rate limited due to repeated auth failures. {message}"
    ))
    .into_response();
    if let Ok(v) = axum::http::HeaderValue::from_str(&secs.to_string()) {
        resp.headers_mut()
            .insert(axum::http::header::RETRY_AFTER, v);
    }
    resp
}

/// Pure: the lockout that answers a request, given whether its signature
/// verified. A request whose signature verifies is never refused.
pub(crate) fn lockout_refusal(
    locked: Option<Duration>,
    signature_verified: bool,
) -> Option<Duration> {
    locked.filter(|_| !signature_verified)
}

/// Parsed components of an AWS SigV4 Authorization header.
struct ParsedAuthHeader {
    access_key: String,
    signature: String,
    /// The `SignedHeaders=` list, as sent.
    signed_headers: String,
}

/// Parse the Authorization header for the fields this middleware still needs:
/// the ACCESS KEY (identity) and the SIGNATURE string (replay-cache key). s3s
/// re-parses + verifies the full header downstream; this is a shape gate that
/// rejects a malformed header early with a clear 400.
///
/// Format: `AWS4-HMAC-SHA256 Credential=AKID/20260101/us-east-1/s3/aws4_request, SignedHeaders=..., Signature=abcdef...`
fn parse_auth_header(header: &str) -> Option<ParsedAuthHeader> {
    let header = header.trim();
    if !header.starts_with("AWS4-HMAC-SHA256") {
        return None;
    }

    let parts = header.strip_prefix("AWS4-HMAC-SHA256")?.trim();

    let mut credential = None;
    let mut signature = None;
    let mut signed_headers = None;

    for part in parts.split(',') {
        let part = part.trim();
        if let Some(val) = part.strip_prefix("Credential=") {
            credential = Some(val.trim().to_string());
        } else if let Some(val) = part.strip_prefix("Signature=") {
            signature = Some(val.trim().to_string());
        } else if let Some(val) = part.strip_prefix("SignedHeaders=") {
            signed_headers = Some(val.trim().to_string());
        }
    }

    let credential = credential?;
    let signature = signature?;
    let signed_headers = signed_headers.unwrap_or_default();

    // Parse credential: AKID/date/region/service/aws4_request; validate scope
    // shape so a garbled header is a clean 400 rather than a downstream surprise.
    let (access_key, credential_scope) = credential.split_once('/')?;
    let scope_parts: Vec<&str> = credential_scope.split('/').collect();
    if scope_parts.len() != 4 || scope_parts[2] != "s3" || scope_parts[3] != "aws4_request" {
        return None;
    }

    Some(ParsedAuthHeader {
        access_key: access_key.to_string(),
        signature,
        signed_headers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sealed slot first seen at `at` (a mutation that succeeded).
    fn sealed_at(at: Instant) -> ReplaySlot {
        ReplaySlot {
            first_seen: at,
            pending: None,
        }
    }
    use std::time::Duration;

    /// X-Amz-Expires is client text. A huge negative value made
    /// `request_time + expires` overflow chrono and panic, pre-auth, on any
    /// S3 request with a presigned query. AWS accepts 1..=604800 only.
    /// Found by the `sigv4` fuzz target.
    #[test]
    fn presigned_expiry_outside_one_second_to_seven_days_is_refused() {
        let date = chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
        for expires in [
            "-600110010600106",
            "-9223372036854775808",
            "0",
            "-1",
            "604801",
        ] {
            let uri = format!(
                "/b/k?X-Amz-Algorithm=AWS4-HMAC-SHA256\
                 &X-Amz-Credential=AK%2F20260101%2Fus-east-1%2Fs3%2Faws4_request\
                 &X-Amz-Date={date}&X-Amz-Expires={expires}&X-Amz-SignedHeaders=host\
                 &X-Amz-Signature=ab"
            );
            let request = Request::builder().uri(uri).body(Body::empty()).unwrap();
            assert!(
                SigV4Params::from_query(request.uri(), request.headers()).is_err(),
                "X-Amz-Expires={expires} accepted"
            );
        }
        let uri = format!(
            "/b/k?X-Amz-Credential=AK%2F20260101%2Fus-east-1%2Fs3%2Faws4_request\
             &X-Amz-Date={date}&X-Amz-Expires=1&X-Amz-Signature=ab"
        );
        let request = Request::builder().uri(uri).body(Body::empty()).unwrap();
        assert!(SigV4Params::from_query(request.uri(), request.headers()).is_ok());
    }

    /// An expired link answers as S3 does and the audit reason says "expired".
    #[tokio::test]
    async fn an_expired_presigned_link_is_labelled_and_worded_as_expired() {
        let date = (chrono::Utc::now() - chrono::Duration::seconds(120))
            .format("%Y%m%dT%H%M%SZ")
            .to_string();
        let uri = format!(
            "/b/k?X-Amz-Algorithm=AWS4-HMAC-SHA256\
             &X-Amz-Credential=AK%2F20260101%2Fus-east-1%2Fs3%2Faws4_request\
             &X-Amz-Date={date}&X-Amz-Expires=60&X-Amz-SignedHeaders=host&X-Amz-Signature=ab"
        );
        let uri: axum::http::Uri = uri.parse().unwrap();
        let Err((refusal, reason)) = SigV4Params::of_request(&uri, &axum::http::HeaderMap::new())
        else {
            panic!("an expired link was accepted");
        };
        assert_eq!(reason, "expired_presigned");
        let response = refusal.into_response();
        assert_eq!(response.status(), axum::http::StatusCode::FORBIDDEN);
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 16)
            .await
            .unwrap();
        let body = String::from_utf8(bytes.to_vec()).unwrap();
        for want in [
            "<Code>AccessDenied</Code>",
            "<Message>Request has expired</Message>",
            "<Expires>",
            "<ServerTime>",
        ] {
            assert!(body.contains(want), "{want} missing: {body}");
        }
    }

    /// The expiry rule is one pure function: required, numeric, 1..=604800.
    /// Open access applies it too (it used to accept 30 days).
    #[test]
    fn parse_presigned_expires_truth_table() {
        for (input, want) in [
            ("1", Some(1)),
            ("3600", Some(3600)),
            ("604800", Some(604_800)),
            ("604801", None),
            ("2592000", None), // 30 days
            ("0", None),
            ("-1", None),
            ("", None),
            ("abc", None),
            ("9223372036854775808", None),
        ] {
            assert_eq!(parse_presigned_expires(input).ok(), want, "{input:?}");
        }
    }

    /// Only an s3s-verified signature resets the limiter; a 403 before
    /// verification is a failure; another status teaches nothing about the
    /// credential (S19). An authorization denial is answered after
    /// verification, so it is a verified request.
    #[test]
    fn limiter_verdict_truth_table() {
        use axum::http::StatusCode;
        let pending = AuthOutcome::default();
        assert_eq!(
            limiter_verdict(&pending, StatusCode::FORBIDDEN, false),
            LimiterVerdict::Failure
        );
        assert_eq!(
            limiter_verdict(&pending, StatusCode::OK, false),
            LimiterVerdict::Neither
        );
        assert_eq!(
            limiter_verdict(&pending, StatusCode::SERVICE_UNAVAILABLE, false),
            LimiterVerdict::Neither
        );
        let verified = AuthOutcome::default();
        verified.mark_verified();
        assert_eq!(
            limiter_verdict(&verified, StatusCode::OK, false),
            LimiterVerdict::Success
        );
        // Verified, then a handler-level 403 (per-key deny): still a good key.
        assert_eq!(
            limiter_verdict(&verified, StatusCode::FORBIDDEN, false),
            LimiterVerdict::Success
        );
        // A verified presigned link resets nothing; a forged one still counts.
        assert_eq!(
            limiter_verdict(&verified, StatusCode::OK, true),
            LimiterVerdict::Neither
        );
        assert_eq!(
            limiter_verdict(&pending, StatusCode::FORBIDDEN, true),
            LimiterVerdict::Failure
        );
        // Clones share one state: the s3s hook marks what the middleware reads.
        let shared = AuthOutcome::default();
        shared.clone().mark_verified();
        assert_eq!(
            limiter_verdict(&shared, StatusCode::OK, false),
            LimiterVerdict::Success
        );
    }

    /// The drain middleware reads what the s3s hook marked: clones share state.
    #[test]
    fn auth_outcome_is_verified_through_a_clone() {
        let outcome = AuthOutcome::default();
        assert!(!outcome.is_verified());
        outcome.clone().mark_verified();
        assert!(outcome.is_verified());
    }

    /// Truth table for binding the resolved identity to the s3s-verified key.
    #[test]
    fn resolved_identity_must_match_verified_key() {
        let alice = AuthenticatedUser::bootstrap("AKALICE");
        let anon = crate::admission::grant::build_anonymous_user("b", &["pub/".to_string()], None);

        // Nothing resolved: nothing granted, allow.
        assert!(resolved_identity_is_verified(None, None));
        assert!(resolved_identity_is_verified(None, Some("AKALICE")));
        // Anonymous needs no signature.
        assert!(resolved_identity_is_verified(Some(&anon), None));
        // A real user needs s3s to have verified that same key.
        assert!(resolved_identity_is_verified(Some(&alice), Some("AKALICE")));
        // Duplicate Authorization headers: s3s verified nothing.
        assert!(!resolved_identity_is_verified(Some(&alice), None));
        // A stored user NAMED `$anonymous` is not the anonymous principal.
        let named_anon = AuthenticatedUser::from_parts(
            crate::iam::types::ANONYMOUS_USER_NAME.into(),
            "AKREAL".into(),
            vec![],
            vec![],
        );
        assert!(!resolved_identity_is_verified(Some(&named_anon), None));
        // SigV2 query signed by another key.
        assert!(!resolved_identity_is_verified(
            Some(&alice),
            Some("AKMALLORY")
        ));
        assert!(!resolved_identity_is_verified(Some(&alice), Some("")));
        assert!(!resolved_identity_is_verified(
            Some(&alice),
            Some("AKALICE ")
        ));
    }

    /// Discriminant for asserting `classify_auth_gate` outcomes without
    /// constructing/comparing the borrowed payloads.
    fn gate_kind(d: &AuthGateDecision) -> &'static str {
        match d {
            AuthGateDecision::Locked => "locked",
            AuthGateDecision::Open => "open",
            AuthGateDecision::Bootstrap(_) => "bootstrap",
            AuthGateDecision::Iam(_) => "iam",
        }
    }

    #[test]
    fn classify_auth_gate_truth_table() {
        let auth = crate::iam::AuthConfig {
            access_key_id: "AKIA".into(),
            secret_access_key: "secret".into(),
        };
        let legacy = IamState::Legacy(auth.clone());
        let iam = IamState::Iam(crate::iam::IamIndex::from_users(vec![]));
        let disabled = IamState::Disabled;

        // locked=true overrides EVERY IamState variant.
        for state in [&disabled, &legacy, &iam] {
            assert_eq!(gate_kind(&classify_auth_gate(true, state)), "locked");
        }

        // locked=false: the IamState variant decides the path.
        assert_eq!(gate_kind(&classify_auth_gate(false, &disabled)), "open");
        assert_eq!(gate_kind(&classify_auth_gate(false, &legacy)), "bootstrap");
        assert_eq!(gate_kind(&classify_auth_gate(false, &iam)), "iam");
    }

    #[test]
    fn test_parse_auth_header() {
        let header = "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request, SignedHeaders=host;range;x-amz-content-sha256;x-amz-date, Signature=fe5f80f77d5fa3beca038a248ff027d0445342fe2855ddc963176630326f1024";
        let parsed = parse_auth_header(header).unwrap();
        assert_eq!(parsed.access_key, "AKIAIOSFODNN7EXAMPLE");
        assert_eq!(
            parsed.signature,
            "fe5f80f77d5fa3beca038a248ff027d0445342fe2855ddc963176630326f1024"
        );
        // A malformed credential scope is rejected (shape gate).
        assert!(
            parse_auth_header("AWS4-HMAC-SHA256 Credential=AK/bad/scope, Signature=abc").is_none()
        );
    }

    #[test]
    fn test_parse_auth_header_invalid() {
        assert!(parse_auth_header("Basic dXNlcjpwYXNz").is_none());
        assert!(parse_auth_header("").is_none());
    }

    #[test]
    fn signed_payload_hash_classification() {
        // Only a 64-char hex is a verifiable single body hash. UNSIGNED and
        // STREAMING variants are NOT verifiable here — streaming chunk sigs are
        // enforced by s3s upstream, so they must NOT be rejected (X-ray H15).
        let hex = SignedPayloadHash("a".repeat(64));
        assert!(hex.is_verifiable_hex());

        let unsigned = SignedPayloadHash("UNSIGNED-PAYLOAD".into());
        assert!(!unsigned.is_verifiable_hex());
        assert!(unsigned.verify_against_body(b"anything").is_ok());

        let signed_stream = SignedPayloadHash("STREAMING-AWS4-HMAC-SHA256-PAYLOAD".into());
        assert!(!signed_stream.is_verifiable_hex());
        // The former bug: this returned NotImplemented (→ 501) under auth.
        assert!(
            signed_stream
                .verify_against_body(b"chunk-decoded-body")
                .is_ok(),
            "signed streaming payload must be accepted (verified upstream by s3s)"
        );
    }

    /// auth-8: hex is case-insensitive. `is_verifiable_hex` accepts an
    /// uppercase `x-amz-content-sha256`, so the body check must too; a
    /// wrong body stays `BadDigest` in either case.
    #[test]
    fn uppercase_payload_hash_verifies_the_same_body() {
        let body = b"hello";
        let upper = hex::encode(Sha256::digest(body)).to_ascii_uppercase();
        let hash = SignedPayloadHash(upper);
        assert!(hash.is_verifiable_hex());
        assert!(hash.verify_against_body(body).is_ok());
        assert!(hash.verify_against_body(b"other").is_err());
    }

    /// The digest form judges exactly as the body form: the same answers
    /// for the right digest (either case), a wrong one, and the sentinels.
    #[test]
    fn verify_against_digest_matches_verify_against_body() {
        let body = b"hello";
        let digest = hex::encode(Sha256::digest(body));
        let other = hex::encode(Sha256::digest(b"other"));
        for claimed in [
            digest.clone(),
            digest.to_ascii_uppercase(),
            other.clone(),
            "UNSIGNED-PAYLOAD".into(),
            "STREAMING-AWS4-HMAC-SHA256-PAYLOAD".into(),
        ] {
            let hash = SignedPayloadHash(claimed.clone());
            for (given, bytes) in [(&digest, &body[..]), (&other, &b"other"[..])] {
                assert_eq!(
                    hash.verify_against_digest(given).is_ok(),
                    hash.verify_against_body(bytes).is_ok(),
                    "{claimed} vs {given}"
                );
                assert_eq!(
                    hash.verify_against_digest(&given.to_ascii_uppercase())
                        .is_ok(),
                    hash.verify_against_body(bytes).is_ok(),
                );
            }
        }
        assert!(SignedPayloadHash(digest.clone())
            .verify_against_digest(&other)
            .is_err());
    }

    #[test]
    fn test_has_presigned_query_params() {
        assert!(has_presigned_query_params(
            "X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=foo&X-Amz-Signature=ab"
        ));
        assert!(!has_presigned_query_params("list-type=2&prefix=test"));
        assert!(!has_presigned_query_params(""));
        // Should not match substring (e.g. a value containing "X-Amz-Signature=")
        assert!(!has_presigned_query_params("foo=X-Amz-Signature%3Dbar"));
    }
    #[test]
    fn replay_cache_pruning_enforces_hard_cap() {
        let cache: ReplayCache = Arc::new(DashMap::new());
        for i in 0..10 {
            cache.insert(format!("sig-{i}"), sealed_at(Instant::now()));
        }
        prune_replay_cache(&cache, Duration::from_secs(60), 3, Instant::now());
        assert!(cache.len() <= 3);
    }

    #[test]
    fn replay_cache_pruning_removes_expired_entries_before_size_eviction() {
        let cache: ReplayCache = Arc::new(DashMap::new());
        let now = Instant::now();
        cache.insert("expired".into(), sealed_at(now - Duration::from_secs(20)));
        cache.insert("fresh-1".into(), sealed_at(now));
        cache.insert("fresh-2".into(), sealed_at(now));
        prune_replay_cache(&cache, Duration::from_secs(5), 10, now);
        assert!(!cache.contains_key("expired"));
        assert!(cache.contains_key("fresh-1"));
        assert!(cache.contains_key("fresh-2"));
    }

    // ── replay tracking (beshu-tech/deltaglider_proxy#24, S23) ──
    //
    // Only mutating requests take part; GET/HEAD never touch the cache.

    #[test]
    fn replay_tracks_mutations_only() {
        use axum::http::Method;
        assert!(!replay_tracked(&Method::GET));
        assert!(!replay_tracked(&Method::HEAD));
        for m in [
            Method::PUT,
            Method::POST,
            Method::DELETE,
            Method::PATCH,
            Method::OPTIONS,
        ] {
            assert!(replay_tracked(&m), "{m} must be replay-tracked");
        }
    }

    #[test]
    fn replay_window_defaults_to_twice_the_clock_skew() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |n: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == n)
                    .map(|(_, v)| v.to_string())
            }
        };
        let secs = |f: &dyn Fn(&str) -> Option<String>| {
            crate::config::RuntimeTuning::from_env(f)
                .replay_window()
                .as_secs()
        };
        assert_eq!(secs(&env(&[])), 1800);
        assert_eq!(secs(&env(&[("DGP_CLOCK_SKEW_SECONDS", "300")])), 600);
        assert_eq!(secs(&env(&[("DGP_REPLAY_WINDOW_SECS", "0")])), 0);
        assert_eq!(
            secs(&env(&[
                ("DGP_REPLAY_WINDOW_SECS", "60"),
                ("DGP_CLOCK_SKEW_SECONDS", "300")
            ])),
            60
        );
        // Blank or invalid = unset.
        assert_eq!(secs(&env(&[("DGP_REPLAY_WINDOW_SECS", "")])), 1800);
    }

    #[test]
    fn same_second_retry_is_served_for_put_and_delete_only() {
        use axum::http::Method;
        let now = Duration::from_millis(0);
        let in_second = Duration::from_millis(999);
        let after = Duration::from_millis(1000);
        for m in [Method::PUT, Method::DELETE] {
            assert!(same_second_retry_served(&m, now), "{m}");
            assert!(same_second_retry_served(&m, in_second), "{m}");
            assert!(
                !same_second_retry_served(&m, after),
                "{m} replayed after the second"
            );
        }
        // POST (CompleteMultipartUpload, DeleteObjects, form upload) and
        // the rest stay strict: any duplicate is a replay.
        for m in [Method::POST, Method::PATCH] {
            assert!(!same_second_retry_served(&m, now), "{m}");
        }
    }

    #[test]
    fn replay_slot_is_kept_only_on_success() {
        use axum::http::StatusCode;
        assert!(replay_slot_kept(StatusCode::OK));
        assert!(replay_slot_kept(StatusCode::NO_CONTENT));
        assert!(replay_slot_kept(StatusCode::NOT_MODIFIED));
        assert!(!replay_slot_kept(StatusCode::SERVICE_UNAVAILABLE));
        assert!(!replay_slot_kept(StatusCode::INTERNAL_SERVER_ERROR));
        assert!(!replay_slot_kept(StatusCode::FORBIDDEN));
    }

    // ── AWS-parity regression tests for anonymous LIST authz ──
    //
    // `aws s3 ls s3://bucket/ror/libs` (no trailing slash) sends
    // ListObjectsV2 with prefix="ror/libs". Before the fix, this
    // returned AccessDenied because the anonymous user's StringLike
    // condition was `ror/libs/*`, which doesn't match the bare
    // `ror/libs` string. After the fix the condition is a 2-element
    // array — the bare parent + the trailing-slash glob — so both
    // forms are allowed. A false parent like `ror/libsomething` must
    // STILL deny; these tests lock that in.

    fn allow_anon_list(public_prefix: &str, requested_prefix: &str) -> bool {
        use iam_rs::Context;
        let user = crate::admission::grant::build_anonymous_user(
            "beshu",
            &[public_prefix.to_string()],
            None,
        );
        let ctx = Context::new().with_string("s3:prefix", requested_prefix);
        crate::iam::permissions::evaluate_iam(
            user.iam_policies(),
            crate::iam::types::S3Action::List,
            "beshu",
            "",
            &ctx,
        )
    }

    /// Variant that mimics an incoming request with NO `prefix=` query
    /// parameter — the IAM middleware (iam/middleware.rs) does not set
    /// an `s3:prefix` context key in that case. For full-bucket-public
    /// configs this must still allow LIST.
    fn allow_anon_list_no_prefix(public_prefix: &str) -> bool {
        use iam_rs::Context;
        let user = crate::admission::grant::build_anonymous_user(
            "beshu",
            &[public_prefix.to_string()],
            None,
        );
        let ctx = Context::new(); // no s3:prefix
        crate::iam::permissions::evaluate_iam(
            user.iam_policies(),
            crate::iam::types::S3Action::List,
            "beshu",
            "",
            &ctx,
        )
    }

    #[test]
    fn anonymous_list_allows_exact_parent_prefix() {
        // `aws s3 ls s3://beshu/ror/libs` — CLI-convenience form.
        assert!(
            allow_anon_list("ror/libs/", "ror/libs"),
            "expected Allow for prefix=ror/libs against public=ror/libs/"
        );
    }

    #[test]
    fn anonymous_list_allows_trailing_slash_form() {
        // `aws s3 ls s3://beshu/ror/libs/`
        assert!(allow_anon_list("ror/libs/", "ror/libs/"));
    }

    #[test]
    fn anonymous_list_allows_deeper_prefix() {
        // `aws s3 ls s3://beshu/ror/libs/org/`
        assert!(allow_anon_list("ror/libs/", "ror/libs/org/"));
    }

    #[test]
    fn anonymous_list_denies_false_parent_sibling() {
        // `ror/libsomething` must NOT sneak under `ror/libs/`.
        // StringLike is anchored so `ror/libs` matches only the exact
        // string and `ror/libs/*` matches only strings starting with
        // `ror/libs/`. `ror/libsomething` fails both.
        assert!(
            !allow_anon_list("ror/libs/", "ror/libsomething"),
            "false-parent prefix `ror/libsomething` must be denied against public=ror/libs/"
        );
    }

    #[test]
    fn anonymous_list_denies_unrelated_prefix() {
        assert!(!allow_anon_list("ror/libs/", "secret/"));
    }

    #[test]
    fn anonymous_list_honors_non_slash_terminated_public_prefix() {
        // Operator configured `public_prefixes: ["archive"]` without a
        // trailing slash. The condition stays `archive*` — the loose-
        // prefix behaviour the existing code had. Documented tradeoff;
        // the fix for slash-terminated prefixes doesn't change this.
        assert!(allow_anon_list("archive", "archive/foo"));
        assert!(allow_anon_list("archive", "archiver/foo"));
    }

    #[test]
    fn anonymous_list_handles_empty_prefix_entire_bucket_public() {
        // `public: true` expands to `public_prefixes: [""]`. The
        // generated permission has NO condition, so every LIST is
        // allowed regardless of the request's s3:prefix value.
        assert!(allow_anon_list("", "anything/at/all"));
        assert!(allow_anon_list("", ""));
    }

    #[test]
    fn anonymous_list_fully_public_bucket_with_no_prefix_query() {
        // Real AWS S3 shape: client sends `GET /bucket/?list-type=2`
        // with no `prefix=` query param. The IAM middleware doesn't
        // set an `s3:prefix` context key. A StringLike condition
        // would evaluate as "key missing" → false → deny. The
        // empty-prefix public config therefore emits an unconditional
        // list Allow (see build_anonymous_user). Regression guard for
        // the public_prefixes: [""] + no-prefix-query case.
        assert!(
            allow_anon_list_no_prefix(""),
            "anonymous LIST with no prefix query param must succeed \
             when the entire bucket is public"
        );
    }

    #[test]
    fn anonymous_list_partial_public_without_prefix_query_denied() {
        // Opposite case: only a specific prefix is public, and the
        // client asks for a LIST with no prefix (= whole bucket).
        // Must deny, otherwise we'd leak keys outside the public
        // subtree.
        assert!(
            !allow_anon_list_no_prefix("ror/libs/"),
            "bucket-root LIST with no prefix query must be denied \
             when only a sub-prefix is public"
        );
    }
}

#[cfg(test)]
mod review3_tests {
    use super::*;
    use axum::http::{Method, StatusCode};

    const W: Duration = Duration::from_secs(900);

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// With the 900 s window, legit traffic above ~555 mutations/s keeps the
    /// cache over the cap. The inline prune cuts to EXACTLY the cap, so the
    /// next insert is over it again: every later mutation runs an O(500k)
    /// retain + clone + select on the request path.
    #[test]
    fn review3_hard_cap_prune_leaves_headroom() {
        let cache: ReplayCache = Arc::new(DashMap::new());
        let now = Instant::now();
        let sealed_at = |at| ReplaySlot {
            first_seen: at,
            pending: None,
        };
        for i in 0..101 {
            cache.insert(format!("sig-{i}"), sealed_at(now));
        }
        prune_replay_cache(&cache, Duration::from_secs(900), 100, now);
        cache.insert("next".into(), sealed_at(now));
        assert!(
            cache.len() <= 100,
            "one insert after a prune is over the cap again ({}), so the next request prunes again",
            cache.len()
        );
    }

    /// S23: `DGP_REPLAY_WINDOW_SECS=0` is the off switch, but every
    /// mutation still stored its signature: the cache filled up to the cap
    /// and the inline prune ran on the request path, for a check that never
    /// fires.
    #[test]
    fn review3_a_zero_window_stores_nothing() {
        let cache: ReplayCache = Arc::new(DashMap::new());
        for i in 0..3 {
            assert_ne!(
                claim_replay_slot(
                    &cache,
                    &format!("sig-{i}"),
                    &Method::PUT,
                    Duration::ZERO,
                    Instant::now()
                ),
                ReplayClaim::Duplicate
            );
        }
        assert_eq!(cache.len(), 0, "the off switch must store no signature");
    }

    /// B076: an SDK retry of a PUT inside the signing second is served
    /// (`Retry`). When that retry succeeds and the first copy then fails,
    /// the mutation happened: the signature must stay refused.
    #[test]
    fn a_successful_retry_keeps_the_slot_when_the_first_copy_fails() {
        let cache: ReplayCache = Arc::new(DashMap::new());
        let t0 = Instant::now();
        let first = claim_replay_slot(&cache, "S", &Method::PUT, W, t0);
        assert!(matches!(first, ReplayClaim::Claimed { .. }));
        let retry = claim_replay_slot(&cache, "S", &Method::PUT, W, t0 + ms(100));
        assert!(matches!(retry, ReplayClaim::Retry { .. }));
        settle_replay_claim(&cache, "S", &retry, StatusCode::OK);
        settle_replay_claim(&cache, "S", &first, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            claim_replay_slot(&cache, "S", &Method::PUT, W, t0 + ms(1100)),
            ReplayClaim::Duplicate,
            "the replay of a mutation that succeeded was accepted"
        );
    }

    /// Review A1: a retry that succeeded re-stamped the slot with its own
    /// time, which opened a new retry second. Copies sent less than 1 s
    /// apart were then each served for the whole window.
    #[test]
    fn a_succeeded_retry_does_not_restart_the_retry_second() {
        let cache: ReplayCache = Arc::new(DashMap::new());
        let t0 = Instant::now();
        let first = claim_replay_slot(&cache, "S", &Method::PUT, W, t0);
        settle_replay_claim(&cache, "S", &first, StatusCode::OK);
        let retry = claim_replay_slot(&cache, "S", &Method::PUT, W, t0 + ms(600));
        assert!(matches!(retry, ReplayClaim::Retry { .. }));
        settle_replay_claim(&cache, "S", &retry, StatusCode::OK);
        assert_eq!(
            claim_replay_slot(&cache, "S", &Method::PUT, W, t0 + ms(1200)),
            ReplayClaim::Duplicate,
            "a copy 1.2 s after the first one was served as a retry"
        );
    }

    /// The reverse order of B076: the first copy fails and gives the slot
    /// back, THEN its same-second retry succeeds. The retry puts a sealed
    /// slot back, dated from the first copy. A retry that fails changes
    /// nothing.
    #[test]
    fn a_retry_that_succeeds_after_the_first_copy_failed_restores_the_slot() {
        let cache: ReplayCache = Arc::new(DashMap::new());
        let t0 = Instant::now();
        let first = claim_replay_slot(&cache, "S", &Method::DELETE, W, t0);
        let retry = claim_replay_slot(&cache, "S", &Method::DELETE, W, t0 + ms(200));
        settle_replay_claim(&cache, "S", &first, StatusCode::SERVICE_UNAVAILABLE);
        assert!(
            !cache.contains_key("S"),
            "a failed first copy gives the slot back"
        );
        settle_replay_claim(&cache, "S", &retry, StatusCode::NO_CONTENT);
        assert_eq!(
            claim_replay_slot(&cache, "S", &Method::DELETE, W, t0 + ms(1100)),
            ReplayClaim::Duplicate,
            "the retry's success must put the slot back"
        );

        // A failed retry leaves a failed first copy's free slot free.
        let first = claim_replay_slot(&cache, "T", &Method::PUT, W, t0);
        let retry = claim_replay_slot(&cache, "T", &Method::PUT, W, t0 + ms(200));
        settle_replay_claim(&cache, "T", &first, StatusCode::SERVICE_UNAVAILABLE);
        settle_replay_claim(&cache, "T", &retry, StatusCode::SERVICE_UNAVAILABLE);
        assert!(!cache.contains_key("T"));
    }

    /// POST is never a retry: a concurrent duplicate is refused at once.
    #[test]
    fn a_concurrent_post_duplicate_is_refused() {
        let cache: ReplayCache = Arc::new(DashMap::new());
        let t0 = Instant::now();
        let first = claim_replay_slot(&cache, "P", &Method::POST, W, t0);
        assert!(matches!(first, ReplayClaim::Claimed { .. }));
        assert_eq!(
            claim_replay_slot(&cache, "P", &Method::POST, W, t0 + ms(10)),
            ReplayClaim::Duplicate
        );
    }

    /// The window counts from the first copy: once it ends, the slot is
    /// claimed again, and the sweep drops it.
    #[test]
    fn the_window_counts_from_the_first_copy() {
        let cache: ReplayCache = Arc::new(DashMap::new());
        let t0 = Instant::now();
        let w = Duration::from_secs(10);
        let first = claim_replay_slot(&cache, "S", &Method::PUT, w, t0);
        settle_replay_claim(&cache, "S", &first, StatusCode::OK);
        let retry = claim_replay_slot(&cache, "S", &Method::PUT, w, t0 + ms(500));
        settle_replay_claim(&cache, "S", &retry, StatusCode::OK);
        expire_replay_cache(&cache, w, t0 + ms(9_900));
        assert!(cache.contains_key("S"));
        expire_replay_cache(&cache, w, t0 + ms(10_000));
        assert!(
            !cache.contains_key("S"),
            "a seal must not extend the window"
        );
    }
}

#[cfg(test)]
mod per_key_lockout_tests {
    use super::*;
    use crate::iam::{IamIndex, IamUser};
    use crate::rate_limiter::RateLimiter;
    use axum::http::StatusCode;
    use tower::ServiceExt;

    const ALICE: &str = "AKALICE0000000000001";
    const BOB: &str = "AKBOB000000000000002";

    fn user(id: i64, name: &str, ak: &str) -> IamUser {
        IamUser {
            id,
            name: name.into(),
            access_key_id: ak.into(),
            secret_access_key: format!("{name}-secret"),
            enabled: true,
            created_at: String::new(),
            permissions: vec![],
            group_ids: vec![],
            auth_source: "local".into(),
            iam_policies: vec![],
        }
    }

    /// Stands in for s3s: it verifies Alice's signature and refuses Bob's
    /// (a rotated secret).
    async fn s3s_stand_in(req: Request<Body>) -> StatusCode {
        let key = crate::iam::request_principal(req.extensions()).map(|u| u.access_key_id.clone());
        if key.as_deref() == Some(ALICE) {
            if let Some(outcome) = req.extensions().get::<AuthOutcome>() {
                outcome.mark_verified();
            }
            StatusCode::OK
        } else {
            StatusCode::FORBIDDEN
        }
    }

    fn signed(access_key: &str, peer: std::net::SocketAddr) -> Request<Body> {
        let mut req = Request::get("/releases/v1.zip")
            .header(
                "authorization",
                format!(
                    "AWS4-HMAC-SHA256 Credential={access_key}/20260101/us-east-1/s3/aws4_request, \
                     SignedHeaders=host, Signature={}",
                    "ab".repeat(32)
                ),
            )
            .body(Body::empty())
            .unwrap();
        req.extensions_mut()
            .insert(axum::extract::ConnectInfo(peer));
        req
    }

    /// The SigV4 middleware is the first layer of the gate, and refuses on
    /// its own (this router has no s3s behind it): an IAM key pair gets a
    /// retryable 503 while the IAM database is unconfirmed, and also when the
    /// router carries no coordination status at all (it fails closed).
    #[tokio::test]
    async fn the_middleware_alone_refuses_an_unconfirmed_iam_database() {
        use crate::coordination::{if_match::ProfileCell, CoordinationStatus};
        let peer: std::net::SocketAddr = "10.0.1.6:40000".parse().unwrap();
        let send = |status: Option<CoordinationStatus>| {
            let iam: SharedIamState = Arc::new(arc_swap::ArcSwap::from_pointee(IamState::Iam(
                IamIndex::from_users(vec![user(1, "alice", ALICE)]),
            )));
            let limiter = RateLimiter::new(100, Duration::from_secs(300), Duration::from_secs(600));
            let mut app = axum::Router::new()
                .fallback(s3s_stand_in)
                .layer(axum::middleware::from_fn(sigv4_auth_middleware))
                .layer(axum::Extension(iam))
                .layer(axum::Extension(limiter.s3_handle()));
            if let Some(s) = status {
                app = app.layer(axum::Extension(s));
            }
            async move { app.oneshot(signed(ALICE, peer)).await.unwrap().status() }
        };
        let unconfirmed = CoordinationStatus::with_bucket(ProfileCell::unknown(), false);
        assert_eq!(
            send(Some(unconfirmed.clone())).await,
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(send(None).await, StatusCode::SERVICE_UNAVAILABLE);
        unconfirmed.confirm_iam();
        assert_eq!(send(Some(unconfirmed)).await, StatusCode::OK);
        assert_eq!(
            send(Some(CoordinationStatus::default())).await,
            StatusCode::OK
        );
    }

    /// Behind a reverse proxy every client has the proxy's address. One
    /// client with a rotated secret locked that address out, and every
    /// other client behind the proxy got 503 SlowDown for 10 minutes,
    /// although their own signatures verified.
    #[tokio::test]
    async fn another_keys_failures_never_refuse_a_verified_key() {
        let iam: SharedIamState = Arc::new(arc_swap::ArcSwap::from_pointee(IamState::Iam(
            IamIndex::from_users(vec![user(1, "alice", ALICE), user(2, "bob", BOB)]),
        )));
        let limiter = RateLimiter::new(3, Duration::from_secs(300), Duration::from_secs(600));
        let app = axum::Router::new()
            .fallback(s3s_stand_in)
            .layer(axum::middleware::from_fn(sigv4_auth_middleware))
            .layer(axum::Extension(iam))
            .layer(axum::Extension(
                crate::coordination::CoordinationStatus::default(),
            ))
            .layer(axum::Extension(limiter.s3_handle()));
        let proxy: std::net::SocketAddr = "10.0.1.5:40000".parse().unwrap();
        let status = |req: Request<Body>| {
            let app = app.clone();
            async move { app.oneshot(req).await.unwrap().status() }
        };
        for _ in 0..3 {
            assert_eq!(status(signed(BOB, proxy)).await, StatusCode::FORBIDDEN);
        }
        assert_eq!(
            status(signed(BOB, proxy)).await,
            StatusCode::SERVICE_UNAVAILABLE,
            "the failing key is locked out"
        );
        assert_eq!(
            status(signed(ALICE, proxy)).await,
            StatusCode::OK,
            "a verified key was refused because of another key's failures"
        );
    }

    /// Checks in flight of one (address, key id) hold its budget: with every
    /// place held, a failed signature gets the lockout answer and is not
    /// counted, a verified one is served, and the verified check holds no
    /// place after its answer.
    #[tokio::test]
    async fn checks_in_flight_hold_the_budget_of_a_key() {
        let iam: SharedIamState = Arc::new(arc_swap::ArcSwap::from_pointee(IamState::Iam(
            IamIndex::from_users(vec![user(1, "alice", ALICE), user(2, "bob", BOB)]),
        )));
        let limiter = RateLimiter::new(3, Duration::from_secs(300), Duration::from_secs(600));
        let app = axum::Router::new()
            .fallback(s3s_stand_in)
            .layer(axum::middleware::from_fn(sigv4_auth_middleware))
            .layer(axum::Extension(iam))
            .layer(axum::Extension(
                crate::coordination::CoordinationStatus::default(),
            ))
            .layer(axum::Extension(limiter.s3_handle()));
        let peer: std::net::SocketAddr = "10.0.1.7:40000".parse().unwrap();
        let status = |req: Request<Body>| {
            let app = app.clone();
            async move { app.oneshot(req).await.unwrap().status() }
        };
        let held: Vec<_> = [BOB, BOB, BOB, ALICE, ALICE, ALICE]
            .iter()
            .map(|k| limiter.begin(peer.ip(), &[rate_limiter::Scope::Key(k)]))
            .collect();
        assert_eq!(
            status(signed(BOB, peer)).await,
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(status(signed(ALICE, peer)).await, StatusCode::OK);
        drop(held);
        for _ in 0..3 {
            assert_eq!(status(signed(BOB, peer)).await, StatusCode::FORBIDDEN);
        }
        for _ in 0..4 {
            assert_eq!(status(signed(ALICE, peer)).await, StatusCode::OK);
        }
    }

    /// Stands in for s3s: a request that says `x-test-signature: good` has a
    /// verified signature, any other does not.
    async fn s3s_by_header(req: Request<Body>) -> StatusCode {
        if req
            .headers()
            .get("x-test-signature")
            .is_some_and(|v| v == "good")
        {
            if let Some(outcome) = req.extensions().get::<AuthOutcome>() {
                outcome.mark_verified();
            }
            StatusCode::OK
        } else {
            StatusCode::FORBIDDEN
        }
    }

    fn sent(access_key: &str, peer: std::net::SocketAddr, good: bool) -> Request<Body> {
        let mut req = signed(access_key, peer);
        req.headers_mut().insert(
            "x-test-signature",
            axum::http::HeaderValue::from_static(if good { "good" } else { "bad" }),
        );
        req
    }

    /// Anyone at a shared address can send bad signatures for a key id (the
    /// id is public: every share link carries it). The lockout answers only
    /// a request whose signature fails; one that verifies is served, and
    /// neither it nor the failing ones around it are delayed for it.
    #[tokio::test(start_paused = true)]
    async fn a_lockout_never_refuses_or_delays_a_request_whose_signature_verifies() {
        let iam: SharedIamState = Arc::new(arc_swap::ArcSwap::from_pointee(IamState::Iam(
            IamIndex::from_users(vec![user(1, "alice", ALICE)]),
        )));
        let limiter = RateLimiter::new(30, Duration::from_secs(300), Duration::from_secs(600));
        let app = axum::Router::new()
            .fallback(s3s_by_header)
            .layer(axum::middleware::from_fn(sigv4_auth_middleware))
            .layer(axum::Extension(iam))
            .layer(axum::Extension(
                crate::coordination::CoordinationStatus::default(),
            ))
            .layer(axum::Extension(limiter.s3_handle()));
        let peer: std::net::SocketAddr = "10.0.1.5:40000".parse().unwrap();
        let timed = |req: Request<Body>| {
            let app = app.clone();
            async move {
                let started = tokio::time::Instant::now();
                let resp = app.oneshot(req).await.unwrap();
                (resp, started.elapsed())
            }
        };
        // A burst of bad signatures: refused with 403, delayed from the 11th.
        for n in 0..30 {
            let (resp, took) = timed(sent(ALICE, peer, false)).await;
            assert_eq!(resp.status(), StatusCode::FORBIDDEN, "bad signature {n}");
            // The wait is `RefusalDelay`: the request slots wait it, not this layer.
            assert_eq!(took, Duration::ZERO, "no wait in the layer {n}");
            assert_eq!(
                refusal_delay_of(&resp) > Duration::ZERO,
                n >= 10,
                "delay of bad signature {n}"
            );
        }
        // Locked out: a failing request gets 503 + Retry-After, after the longest delay.
        let (resp, _) = timed(sent(ALICE, peer, false)).await;
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(resp.headers().contains_key(axum::http::header::RETRY_AFTER));
        assert_eq!(
            refusal_delay_of(&resp),
            crate::rate_limiter::MAX_PROGRESSIVE_DELAY,
            "a locked-out failure waits the longest delay"
        );
        // The same key id with a verified signature is served, undelayed.
        let (resp, took) = timed(sent(ALICE, peer, true)).await;
        assert_eq!(
            resp.status(),
            StatusCode::OK,
            "a verified request was refused"
        );
        assert_eq!(took, Duration::ZERO, "a verified request was delayed");
        assert_eq!(refusal_delay_of(&resp), Duration::ZERO);
        // And the lockout still holds for the next failing request.
        let (resp, _) = timed(sent(ALICE, peer, false)).await;
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        // An id that does not exist is answered the same way.
        for n in 0..31 {
            let (resp, _) = timed(sent("AKNOSUCHID000000000", peer, false)).await;
            let want = if n < 30 {
                StatusCode::FORBIDDEN
            } else {
                StatusCode::SERVICE_UNAVAILABLE
            };
            assert_eq!(resp.status(), want, "unknown id, bad signature {n}");
        }
    }

    /// With every wait place of one address taken by failures that sleep, a
    /// request of that address is never refused before its signature check:
    /// a verified one is served at once, a failed one gets its own answer at
    /// once (no wait, no place held), and the places never exceed the cap.
    /// `max_attempts` 200 = the answer is 403; 12 = it is the lockout 503.
    async fn full_wait_places_refuse_nothing_unchecked(max_attempts: u32, failed: StatusCode) {
        use crate::rate_limiter::MAX_UNPROVEN_PER_PEER;
        let iam: SharedIamState = Arc::new(arc_swap::ArcSwap::from_pointee(IamState::Iam(
            IamIndex::from_users(vec![user(1, "alice", ALICE)]),
        )));
        let limiter = RateLimiter::new(
            max_attempts,
            Duration::from_secs(300),
            Duration::from_secs(600),
        );
        let app = axum::Router::new()
            .fallback(s3s_by_header)
            .layer(axum::middleware::from_fn(sigv4_auth_middleware))
            .layer(axum::Extension(iam))
            .layer(axum::Extension(
                crate::coordination::CoordinationStatus::default(),
            ))
            .layer(axum::Extension(limiter.s3_handle()));
        let peer: std::net::SocketAddr = "10.0.1.5:40000".parse().unwrap();
        let ip = peer.ip();
        let timed = |req: Request<Body>| {
            let app = app.clone();
            async move {
                let started = tokio::time::Instant::now();
                let resp = app.oneshot(req).await.unwrap();
                (resp, started.elapsed())
            }
        };
        // The first 10 failures wait for nothing; the next ones sleep and hold a place.
        for _ in 0..10 {
            let (resp, _) = timed(sent(ALICE, peer, false)).await;
            assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        }
        let mut sleeping = Vec::new();
        while limiter.unproven_open(&ip) < MAX_UNPROVEN_PER_PEER {
            let (resp, _) = timed(sent(ALICE, peer, false)).await;
            assert!(refusal_delay_of(&resp) > Duration::ZERO, "it sleeps");
            sleeping.push(resp);
        }
        assert_eq!(sleeping.len(), MAX_UNPROVEN_PER_PEER);

        // (a) a verified request is served, undelayed.
        let (resp, took) = timed(sent(ALICE, peer, true)).await;
        assert_eq!(resp.status(), StatusCode::OK, "a verified request");
        assert_eq!(
            (took, refusal_delay_of(&resp)),
            (Duration::ZERO, Duration::ZERO)
        );
        // (b) a failed one gets its own answer at once and holds nothing.
        let (resp, took) = timed(sent(ALICE, peer, false)).await;
        assert_eq!(resp.status(), failed, "a failed overflow request");
        assert_eq!(
            (took, refusal_delay_of(&resp)),
            (Duration::ZERO, Duration::ZERO)
        );
        // (c) the places never pass the cap.
        assert_eq!(limiter.unproven_open(&ip), MAX_UNPROVEN_PER_PEER);
        // (d) another address has its own places.
        let other: std::net::SocketAddr = "10.0.1.6:40000".parse().unwrap();
        let (resp, _) = timed(sent(ALICE, other, true)).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let mut last = None;
        for _ in 0..11 {
            last = Some(timed(sent(ALICE, other, false)).await.0);
        }
        let last = last.unwrap();
        assert!(refusal_delay_of(&last) > Duration::ZERO, "own place");
        assert_eq!(limiter.unproven_open(&other.ip()), 1);
        // A place that frees is reused by the next request that must wait.
        drop(sleeping.pop());
        assert_eq!(limiter.unproven_open(&ip), MAX_UNPROVEN_PER_PEER - 1);
    }

    #[tokio::test(start_paused = true)]
    async fn full_wait_places_answer_a_wrong_signature_at_once_and_serve_a_right_one() {
        full_wait_places_refuse_nothing_unchecked(200, StatusCode::FORBIDDEN).await;
    }

    #[tokio::test(start_paused = true)]
    async fn full_wait_places_answer_a_locked_out_failure_at_once_and_serve_a_right_one() {
        // 12 failures lock the pair; every failure after the 10th sleeps.
        full_wait_places_refuse_nothing_unchecked(12, StatusCode::SERVICE_UNAVAILABLE).await;
    }

    fn refusal_delay_of(resp: &axum::response::Response) -> Duration {
        resp.extensions()
            .get::<RefusalDelay>()
            .map_or(Duration::ZERO, |d| d.0.delay)
    }

    /// Pure: the lockout answers a request only when its signature did not verify.
    #[test]
    fn lockout_refusal_truth_table() {
        let left = Some(Duration::from_secs(5));
        assert_eq!(lockout_refusal(left, false), left);
        assert_eq!(lockout_refusal(left, true), None);
        assert_eq!(lockout_refusal(None, false), None);
        assert_eq!(lockout_refusal(None, true), None);
    }

    /// Source guard: a request whose signature verifies is never refused or
    /// delayed by the limiter, with no exception. No answer that the limiter
    /// decides comes before the inner service ran (so before s3s checked the
    /// signature): in the SigV4 middleware the lockout answer and the delay
    /// come after its last `next.run`; in the form-POST interceptor, after the
    /// form handler. Nothing else sends them. The one pre-check use of the
    /// limiter, a wait place (`try_open_unproven`), gives or withholds a
    /// place and answers nothing; only this file takes one.
    #[test]
    fn a_verified_request_is_never_refused_or_delayed_by_the_limiter() {
        let mut offenders = Vec::new();
        let (mut run_line, mut handler_line) = (0, usize::MAX);
        for src in crate::source_scan::ast::src() {
            match src.rel.as_str() {
                "src/api/auth.rs" => {
                    run_line = src
                        .prod
                        .calls_named("run")
                        .map(|c| c.line)
                        .max()
                        .unwrap_or(0);
                    // No answer before `next.run` depends on the limiter.
                    for name in ["lockout_answer", "key_progressive_delay"] {
                        for c in src.prod.calls_named(name) {
                            if c.line < run_line {
                                offenders.push(format!(
                                    "{}:{}: {name}(..) before next.run",
                                    src.rel, c.line
                                ));
                            }
                        }
                    }
                }
                "src/api/s3_router.rs" => {
                    handler_line = src
                        .prod
                        .calls_named("handle_form_post_upload")
                        .map(|c| c.line)
                        .min()
                        .unwrap_or(usize::MAX);
                    for c in src.prod.calls_named("try_open_unproven") {
                        offenders.push(format!(
                            "{}:{}: a wait place outside auth.rs",
                            src.rel, c.line
                        ));
                    }
                    for c in src.prod.calls_named("lockout_response") {
                        if c.line < handler_line {
                            offenders.push(format!(
                                "{}:{}: lockout_response(..) before the form handler",
                                src.rel, c.line
                            ));
                        }
                    }
                }
                rel => {
                    for name in [
                        "lockout_response",
                        "lockout_answer",
                        "key_progressive_delay",
                        "try_open_unproven",
                    ] {
                        for c in src.prod.calls_named(name) {
                            offenders.push(format!(
                                "{rel}:{}: {name}(..) outside the two surfaces",
                                c.line
                            ));
                        }
                    }
                }
            }
        }
        assert!(
            run_line > 0 && handler_line < usize::MAX,
            "the guard found its anchors"
        );
        assert!(offenders.is_empty(), "{}", offenders.join("\n"));
    }
}

#[cfg(test)]
mod presigned_unsigned_header_tests {
    use super::{carries_sigv2_credentials, parse_auth_header, unsigned_amz_headers};
    use axum::http::{HeaderMap, HeaderValue};

    fn headers(auth: &[&str]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for a in auth {
            h.append("authorization", HeaderValue::from_str(a).unwrap());
        }
        h
    }

    #[test]
    fn sigv2_credentials_are_found_in_every_shape() {
        let none = HeaderMap::new();
        assert!(carries_sigv2_credentials(
            &none,
            "AWSAccessKeyId=AK&Signature=x&Expires=1"
        ));
        assert!(carries_sigv2_credentials(&none, "Signature=x"));
        assert!(carries_sigv2_credentials(&none, "awsaccesskeyid=AK"));
        assert!(carries_sigv2_credentials(&none, "AWS%41ccessKeyId=AK"));
        assert!(carries_sigv2_credentials(&headers(&["AWS AK:c2ln"]), ""));
        assert!(carries_sigv2_credentials(&headers(&["aws AK:c2ln"]), ""));
        // A junk SigV4 header beside a SigV2 query, or a second header.
        assert!(carries_sigv2_credentials(
            &headers(&["AWS4-HMAC-SHA256 Credential=AK/x"]),
            "AWSAccessKeyId=AK&Signature=x&Expires=1"
        ));
        assert!(carries_sigv2_credentials(
            &headers(&["AWS4-HMAC-SHA256 Credential=AK/x", "AWS AK:c2ln"]),
            ""
        ));
    }

    #[test]
    fn sigv4_and_plain_requests_are_not_sigv2() {
        let none = HeaderMap::new();
        assert!(!carries_sigv2_credentials(&none, ""));
        assert!(!carries_sigv2_credentials(&none, "list-type=2&prefix=a"));
        assert!(!carries_sigv2_credentials(
            &none,
            "X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Signature=ab&X-Amz-Credential=AK"
        ));
        assert!(!carries_sigv2_credentials(
            &headers(&["AWS4-HMAC-SHA256 Credential=AK/x, SignedHeaders=host, Signature=ab"]),
            ""
        ));
    }

    #[test]
    fn the_cloudfront_request_id_may_stay_unsigned() {
        assert!(offenders("host", &["x-amz-cf-id"]).is_empty());
        assert!(offenders("host", &["X-Amz-Cf-Id"]).is_empty());
        // Only that one: another header of the same prefix is refused.
        assert_eq!(
            offenders("host", &["x-amz-cf-id", "x-amz-cf-pop"]),
            ["x-amz-cf-pop"]
        );
    }

    #[test]
    fn header_auth_reads_its_signed_header_list() {
        let parsed = parse_auth_header(
            "AWS4-HMAC-SHA256 Credential=AK/20260101/us-east-1/s3/aws4_request, \
             SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature=ab",
        )
        .unwrap();
        assert_eq!(
            parsed.signed_headers,
            "host;x-amz-content-sha256;x-amz-date"
        );
    }

    fn offenders(signed: &str, headers: &[&str]) -> Vec<String> {
        unsigned_amz_headers(signed, headers.iter().copied())
    }

    #[test]
    fn an_amz_header_outside_the_signed_list_is_refused() {
        assert_eq!(
            offenders("host", &["host", "x-amz-copy-source"]),
            ["x-amz-copy-source"]
        );
        assert_eq!(
            offenders(
                "host",
                &["X-Amz-Meta-Owner", "x-amz-meta-owner", "x-amz-acl"]
            ),
            ["x-amz-acl", "x-amz-meta-owner"]
        );
        assert_eq!(offenders("", &["x-amz-copy-source"]), ["x-amz-copy-source"]);
    }

    #[test]
    fn signed_amz_headers_and_other_unsigned_headers_pass() {
        assert!(offenders("host;x-amz-meta-a", &["host", "x-amz-meta-a"]).is_empty());
        assert!(offenders("host; X-Amz-Meta-A", &["x-amz-meta-a"]).is_empty());
        assert!(offenders(
            "host",
            &[
                "host",
                "content-type",
                "content-length",
                "user-agent",
                "range"
            ]
        )
        .is_empty());
    }
}
