// SPDX-License-Identifier: BUSL-1.1

//! Audit logging helpers for security compliance.
//!
//! Provides a single `audit_log` function used by both S3 handlers and admin API
//! for structured audit log output.
//!
//! ## In-memory ring buffer (Wave 11)
//!
//! Every `audit_log()` call ALSO pushes a structured `AuditEntry` onto a
//! process-local ring buffer. The admin GUI's Diagnostics → Audit page
//! reads this via `GET /api/admin/audit`. The ring is bounded
//! (default 500 entries; override via `DGP_AUDIT_RING_SIZE`) so memory
//! stays flat under high traffic — older entries fall off the back.
//!
//! The ring is supplementary — the underlying `tracing::info!` call
//! still fires so operators grepping stdout / JSON logs in production
//! see nothing change. The ring is strictly a UX convenience for the
//! admin panel, not a compliance substitute.

use axum::http::HeaderMap;
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde::Serialize;
use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};

tokio::task_local! {
    /// TCP peer of the request being served, set by [`scope_request_peer`].
    /// `audit_log` falls back to it when no trusted forwarding header names
    /// the client, so audit entries carry a real IP without a reverse proxy.
    static REQUEST_PEER: Option<std::net::IpAddr>;
}

/// Outermost middleware: makes the connection's peer IP visible to every
/// `audit_log` call made while this request is served.
pub async fn scope_request_peer(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let peer = req
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|c| c.0.ip());
    REQUEST_PEER.scope(peer, next.run(req)).await
}

pub(crate) fn current_request_peer() -> Option<std::net::IpAddr> {
    REQUEST_PEER.try_with(|p| *p).ok().flatten()
}

/// Spawn `fut` with this request's audit scope (peer, actor): a spawned
/// task does not inherit task-locals, so its audit entries and the
/// trusted-proxy decisions would lose the peer IP.
pub fn spawn_in_request_scope<F>(fut: F) -> tokio::task::JoinHandle<F::Output>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    let peer = REQUEST_PEER.try_with(|p| *p).ok();
    let actor = current_starter();
    tokio::spawn(async move {
        match (peer, actor) {
            (Some(peer), Some(actor)) => {
                REQUEST_PEER
                    .scope(peer, REQUEST_ACTOR.scope(actor, fut))
                    .await
            }
            (Some(peer), None) => REQUEST_PEER.scope(peer, fut).await,
            (None, Some(actor)) => REQUEST_ACTOR.scope(actor, fut).await,
            (None, None) => fut.await,
        }
    })
}

/// Who a session request is and where it comes from: the audit actor of the
/// request, and the starter that a one-off job keeps for its own entries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct Starter {
    pub user: String,
    pub ip: String,
}

impl Starter {
    /// The session's principal and the client address of `headers` (the same
    /// resolution as every audit entry of the request).
    pub fn new(user: String, headers: &HeaderMap) -> Self {
        Self {
            user,
            ip: extract_client_info(headers).0,
        }
    }
}

tokio::task_local! {
    /// The admin session serving this request, set by the admin-session
    /// middleware (S23: entries used to say just "admin").
    static REQUEST_ACTOR: Starter;
}

/// Run `fut` with `actor` as the audit actor of admin entries in it.
pub async fn with_actor<F: std::future::Future>(actor: Starter, fut: F) -> F::Output {
    REQUEST_ACTOR.scope(actor, fut).await
}

/// The session that serves the current request; `None` outside one (a worker, a boot task).
pub fn current_starter() -> Option<Starter> {
    REQUEST_ACTOR.try_with(Clone::clone).ok()
}

/// The user an entry records: the caller's own value, unless it is the
/// generic `admin` / empty placeholder and the admin session is known.
fn audit_user(user: &str, actor: Option<String>) -> String {
    match actor {
        Some(a) if user.is_empty() || user == "admin" => a,
        _ => user.to_string(),
    }
}

/// The most bytes of one audit field. An S3 key is at most 1024 bytes; a
/// request can still NAME a longer one (a 1 MiB key in a DeleteObjects body),
/// and the whole text went to the log line and into the audit ring.
pub const AUDIT_FIELD_MAX_BYTES: usize = 2048;

/// The part of `s` within [`AUDIT_FIELD_MAX_BYTES`] (cut on a character
/// boundary) and the number of bytes left out. The one cut rule of the audit
/// ring and the log ring.
pub fn cap_field(s: &str) -> (&str, usize) {
    if s.len() <= AUDIT_FIELD_MAX_BYTES {
        return (s, 0);
    }
    let mut end = AUDIT_FIELD_MAX_BYTES;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    (&s[..end], s.len() - end)
}

/// Sanitize a value for structured audit log output.
/// Prevents newline injection and pipe-delimiter confusion, and cuts a value
/// over [`AUDIT_FIELD_MAX_BYTES`] (with the number of bytes left out).
pub fn sanitize(s: &str) -> String {
    let (kept, cut) = cap_field(s);
    let mut out = kept
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('|', "\\|");
    if cut > 0 {
        out.push_str(&format!("...(+{cut} bytes)"));
    }
    out
}

#[cfg(test)]
mod sanitize_tests {
    use super::{sanitize, AUDIT_FIELD_MAX_BYTES};

    #[test]
    fn a_short_value_is_escaped_and_whole() {
        assert_eq!(sanitize("a|b\nc"), "a\\|b\\nc");
        let at_limit = "k".repeat(AUDIT_FIELD_MAX_BYTES);
        assert_eq!(sanitize(&at_limit), at_limit);
    }

    #[test]
    fn a_long_value_is_cut_and_says_how_much() {
        let long = "a".repeat(1 << 20);
        let out = sanitize(&long);
        assert!(out.len() < AUDIT_FIELD_MAX_BYTES + 40, "{}", out.len());
        assert!(out.ends_with(&format!(
            "...(+{} bytes)",
            (1 << 20) - AUDIT_FIELD_MAX_BYTES
        )));
    }

    #[test]
    fn the_cut_falls_on_a_character_boundary() {
        // 3-byte characters: the limit is not a multiple of 3.
        let long = "\u{20ac}".repeat(1000);
        let out = sanitize(&long);
        assert!(out.starts_with('\u{20ac}') && out.contains("...(+"));
    }
}

/// Truncated (≤256 char) user-agent from request headers.
fn extract_ua(headers: &HeaderMap) -> String {
    let ua_raw = headers
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    ua_raw
        .get(..256.min(ua_raw.len()))
        .unwrap_or(ua_raw)
        .to_string()
}

/// Extract client IP and user-agent from request headers (headers-only).
/// Uses `rate_limiter::extract_client_ip_with_peer` which respects `DGP_TRUST_PROXY_HEADERS`.
/// Prefer [`extract_client_info_with_peer`] where the TCP peer is available —
/// without it, a client behind a proxy with trust-proxy off resolves to
/// "unknown" here while the rate limiter keys on the peer IP, producing
/// inconsistent log lines for the same request.
pub fn extract_client_info(headers: &HeaderMap) -> (String, String) {
    let ip = crate::rate_limiter::extract_client_ip_with_peer(headers, current_request_peer())
        .map(|ip| ip.to_string())
        .unwrap_or_else(|| "unknown".to_string());
    (ip, extract_ua(headers))
}

/// Like [`extract_client_info`] but resolves the IP exactly as the rate limiter
/// does (`extract_client_ip_with_peer`) — XFF/X-Real-IP when trusted, else the
/// TCP peer. This keeps audit lines and rate-limit events in agreement about
/// the client IP for the same request.
pub fn extract_client_info_with_peer(
    headers: &HeaderMap,
    peer_ip: Option<std::net::IpAddr>,
) -> (String, String) {
    let ip = crate::rate_limiter::extract_client_ip_with_peer(headers, peer_ip)
        .map(|ip| ip.to_string())
        .unwrap_or_else(|| "unknown".to_string());
    (ip, extract_ua(headers))
}

/// One audit-log entry in the in-memory ring.
///
/// Serde-friendly — the admin API ships the whole struct straight
/// through to the GUI without further shaping. Fields are all
/// already-sanitised copies of what went into the tracing line, so
/// the GUI doesn't have to worry about control-chars / pipe glyphs.
#[derive(Debug, Clone, Serialize)]
pub struct AuditEntry {
    /// Which ring holds the entry: `record` or `traffic`.
    pub class: AuditClass,
    /// Process-wide push order; breaks a timestamp tie. Not serialized.
    #[serde(skip)]
    pub seq: u64,
    /// ISO-8601 UTC timestamp with millis — human-readable and
    /// trivial to sort client-side.
    pub timestamp: DateTime<Utc>,
    pub action: String,
    pub user: String,
    pub target: String,
    pub ip: String,
    pub ua: String,
    pub bucket: String,
    pub path: String,
    /// Further sanitised fields of an event (`matched_block`, `method`).
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub extra: std::collections::BTreeMap<String, String>,
}

/// Which ring an audit entry lands in. The class follows the plane and the
/// session, never the identity or its name.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditClass {
    /// An event that only a verified admin can cause (an admin-API action of
    /// an admin GUI session) or that the system causes. Records keep their own
    /// ring: traffic never evicts one.
    #[default]
    Record,
    /// Every other event: S3 data-plane events whoever signed them, and admin
    /// API events without an admin GUI session. Anyone can repeat these.
    Traffic,
}

/// The two bounded rings. Each class has its own capacity, so a flood of one
/// class never evicts the other.
#[derive(Default)]
struct Rings {
    records: VecDeque<Arc<AuditEntry>>,
    traffic: VecDeque<Arc<AuditEntry>>,
    next_seq: u64,
}

impl Rings {
    /// Push `entry` to the ring of its class; the oldest entry of that ring
    /// falls off when the ring holds `cap` entries.
    fn push(&mut self, mut entry: AuditEntry, cap: usize) {
        self.next_seq += 1;
        entry.seq = self.next_seq;
        let ring = match entry.class {
            AuditClass::Record => &mut self.records,
            AuditClass::Traffic => &mut self.traffic,
        };
        while ring.len() >= cap.max(1) {
            ring.pop_front();
        }
        ring.push_back(Arc::new(entry));
    }

    /// The newest `limit` entries of both rings, newest first. Clones `Arc`s
    /// only, at most `limit` from each ring.
    fn newest_per_ring(&self, limit: usize) -> (Vec<Arc<AuditEntry>>, Vec<Arc<AuditEntry>>) {
        let take = |r: &VecDeque<Arc<AuditEntry>>| r.iter().rev().take(limit).cloned().collect();
        (take(&self.records), take(&self.traffic))
    }

    /// Both rings merged, newest first (the merge runs here, for tests).
    #[cfg(test)]
    fn newest(&self, limit: usize) -> Vec<Arc<AuditEntry>> {
        let (a, b) = self.newest_per_ring(limit);
        merge_newest(a, b, limit)
    }
}

/// Merge two newest-first lists into one newest-first list of at most
/// `limit` entries: by timestamp, then by push order. Takes no lock.
fn merge_newest(
    a: Vec<Arc<AuditEntry>>,
    b: Vec<Arc<AuditEntry>>,
    limit: usize,
) -> Vec<Arc<AuditEntry>> {
    let mut all = a;
    all.extend(b);
    all.sort_by_key(|x| std::cmp::Reverse((x.timestamp, x.seq)));
    all.truncate(limit);
    all
}

/// Global audit rings under one parking_lot Mutex: a push is O(1) and a read
/// takes the lock only to clone a few `Arc`s.
static AUDIT_RING: OnceLock<Mutex<Rings>> = OnceLock::new();

/// The capacity of EACH ring (`DGP_AUDIT_RING_SIZE`, default 500, at most
/// 100000; a `0` reads as the default, because an empty ring would drop every
/// entry).
fn ring_capacity() -> usize {
    crate::config::tuning::current().audit_ring_size
}

fn ring() -> &'static Mutex<Rings> {
    AUDIT_RING.get_or_init(|| Mutex::new(Rings::default()))
}

fn push_ring(entry: AuditEntry) {
    ring().lock().push(entry, ring_capacity());
}

/// The most recent `limit` audit entries of both rings, newest first. The lock
/// covers only the `Arc` clones; the sort and the entry copies run after it.
pub fn recent_audit(limit: usize) -> Vec<AuditEntry> {
    let (records, traffic) = ring().lock().newest_per_ring(limit);
    let merged = merge_newest(records, traffic, limit);
    merged.iter().map(|e| (**e).clone()).collect()
}

/// A log filter spec with the audit trail pinned at INFO. `audit_log`
/// emits at INFO, so the GUI's Warn/Error presets
/// (`deltaglider_proxy=warn,…`) silently dropped every AUDIT line that log
/// shippers rely on. The more specific `deltaglider_proxy::audit` directive
/// wins over the crate-wide level; a spec that already names `audit` is
/// left as the operator wrote it. Used by every place that builds the filter.
pub fn with_audit_directive(spec: &str) -> String {
    if spec.contains("audit") {
        spec.to_string()
    } else if spec.trim().is_empty() {
        "deltaglider_proxy::audit=info".to_string()
    } else {
        format!("{spec},deltaglider_proxy::audit=info")
    }
}

/// The log filter every place builds from a spec: the audit trail pinned at
/// INFO ([`with_audit_directive`]), and `s3s::service` and `s3s::ops` held at
/// INFO. The s3s crate logs the whole HTTP request at DEBUG in `s3s::service`
/// (`debug!(?req)`: the URI with a presigned signature, and the
/// `Authorization` header), and `s3s::ops::signature` logs the valid
/// signature of a request (`expected=`) when its check fails. No redaction of
/// ours can reach either. The directives are appended last and are more
/// specific than a crate-wide `s3s=` level, so they hold under
/// `RUST_LOG=trace`.
pub fn with_pinned_directives(spec: &str) -> String {
    format!(
        "{},s3s::service=info,s3s::ops=info",
        with_audit_directive(spec)
    )
}

/// Emit a structured audit log line for any mutation operation. The entry is
/// a record, so call it only for an admin GUI action or a system event; every
/// other event goes through [`audit_traffic`].
///
/// Format: `AUDIT | action=X | user=X | target=X | ip=X | ua=X | bucket=X | path=X`
///
/// `bucket` and `path` default to `""` when not applicable (admin API calls).
/// Use `audit_log_admin()` for admin actions that don't involve S3 resources.
///
/// Also pushes a copy of the (sanitised) fields onto the in-memory
/// audit ring so the admin GUI's Diagnostics → Audit panel has
/// something to show. Tracing + ring share the exact same sanitised
/// payload — nothing in the GUI comes from a different source than
/// what hits stdout.
pub fn audit_log(
    action: &str,
    user: &str,
    target: &str,
    headers: &HeaderMap,
    bucket: &str,
    path: &str,
) {
    emit_log(
        AuditClass::Record,
        action,
        user,
        target,
        headers,
        bucket,
        path,
    );
}

/// [`audit_log`] for traffic: THE helper of every event that anyone can
/// repeat (the whole S3 plane, admin events without an admin GUI session).
/// `user` is the real name when one is known.
pub fn audit_traffic(
    action: &str,
    user: &str,
    target: &str,
    headers: &HeaderMap,
    bucket: &str,
    path: &str,
) {
    emit_log(
        AuditClass::Traffic,
        action,
        user,
        target,
        headers,
        bucket,
        path,
    );
}

fn emit_log(
    class: AuditClass,
    action: &str,
    user: &str,
    target: &str,
    headers: &HeaderMap,
    bucket: &str,
    path: &str,
) {
    let (ip, ua) = extract_client_info(headers);
    emit(
        class,
        &AuditEvent {
            action,
            user,
            target,
            ip: &ip,
            ua: &ua,
            bucket,
            path,
            extra: &[],
        },
    );
}

/// One audit event for [`audit_event`]; the caller already knows `ip` and `ua`.
#[derive(Debug, Default, Clone, Copy)]
pub struct AuditEvent<'a> {
    pub action: &'a str,
    pub user: &'a str,
    pub target: &'a str,
    pub ip: &'a str,
    pub ua: &'a str,
    pub bucket: &'a str,
    pub path: &'a str,
    /// More `(name, value)` fields, such as `matched_block` or `method`.
    pub extra: &'a [(&'a str, &'a str)],
}

/// Sanitise `ev`, log it as an `AUDIT |` line and push it onto the record
/// ring. For a caller that has no `HeaderMap` or that records more fields.
pub fn audit_event(ev: &AuditEvent<'_>) {
    emit(AuditClass::Record, ev);
}

/// [`audit_event`] for traffic (see [`audit_traffic`]).
pub fn audit_traffic_event(ev: &AuditEvent<'_>) {
    emit(AuditClass::Traffic, ev);
}

fn emit(class: AuditClass, ev: &AuditEvent<'_>) {
    let s_action = sanitize(ev.action);
    let s_user = sanitize(&audit_user(ev.user, current_starter().map(|s| s.user)));
    let s_target = sanitize(ev.target);
    let s_ip = sanitize(ev.ip);
    let s_ua = sanitize(ev.ua);
    let s_bucket = sanitize(ev.bucket);
    let s_path = sanitize(ev.path);
    let extra: std::collections::BTreeMap<String, String> = ev
        .extra
        .iter()
        .map(|(k, v)| (sanitize(k), sanitize(v)))
        .collect();
    let extra_text: String = extra.iter().map(|(k, v)| format!(" | {k}={v}")).collect();
    tracing::info!(
        "AUDIT | action={} | user={} | target={} | ip={} | ua={} | bucket={} | path={}{}",
        &s_action,
        &s_user,
        &s_target,
        &s_ip,
        &s_ua,
        &s_bucket,
        &s_path,
        &extra_text
    );
    push_ring(AuditEntry {
        class,
        seq: 0,
        timestamp: Utc::now(),
        action: s_action,
        user: s_user,
        target: s_target,
        ip: s_ip,
        ua: s_ua,
        bucket: s_bucket,
        path: s_path,
        extra,
    });
}

/// The most entries both audit rings hold together: the ceiling of
/// `GET /audit?limit`.
pub fn ring_limit() -> usize {
    ring_capacity().saturating_mul(2)
}

#[cfg(test)]
mod audit_filter_tests {
    #[test]
    fn audit_directive_survives_quiet_presets() {
        assert_eq!(
            super::with_audit_directive("deltaglider_proxy=warn,tower_http=warn"),
            "deltaglider_proxy=warn,tower_http=warn,deltaglider_proxy::audit=info"
        );
        // An operator who names audit explicitly keeps their choice.
        assert_eq!(
            super::with_audit_directive("deltaglider_proxy::audit=off"),
            "deltaglider_proxy::audit=off"
        );
        let f: tracing_subscriber::EnvFilter =
            super::with_audit_directive("deltaglider_proxy=warn")
                .parse()
                .unwrap();
        assert!(f.to_string().contains("deltaglider_proxy::audit=info"));
    }
}

#[cfg(test)]
mod pinned_directive_tests {
    /// E10/F36: the s3s modules that log the request or the expected
    /// signature at DEBUG stay at INFO under any operator level, `trace`
    /// included. `s3s::ops::signature` logs `expected=` (the valid
    /// signature of the request) when s3s's own check disagrees with ours.
    #[test]
    fn s3s_request_and_signature_logs_stay_at_info_under_trace() {
        let capture = crate::test_log_capture::capture(&super::with_pinned_directives("trace"));
        tracing::debug!(target: "s3s::service", "service-debug SECRET1");
        tracing::debug!(target: "s3s::ops", "ops-debug SECRET2");
        tracing::debug!(target: "s3s::ops::signature", "signature-debug SECRET3");
        tracing::trace!(target: "s3s::ops::signature", "signature-trace SECRET4");
        tracing::debug!(target: "other_crate", "other-debug");
        tracing::info!(target: "s3s::ops::signature", "signature-info");
        let logged = capture.text();
        for hidden in ["SECRET1", "SECRET2", "SECRET3", "SECRET4"] {
            assert!(
                !logged.contains(hidden),
                "{hidden} reached the log:\n{logged}"
            );
        }
        assert!(
            logged.contains("other-debug"),
            "trace still works elsewhere:\n{logged}"
        );
        assert!(logged.contains("signature-info"), "info stays:\n{logged}");
    }
}

#[cfg(test)]
mod request_peer_tests {
    use super::*;

    #[test]
    fn audit_user_prefers_the_session_actor_over_the_placeholder() {
        assert_eq!(audit_user("admin", Some("dana".into())), "dana");
        assert_eq!(audit_user("", Some("dana".into())), "dana");
        assert_eq!(
            audit_user("ci-uploader", Some("dana".into())),
            "ci-uploader"
        );
        assert_eq!(audit_user("admin", None), "admin");
    }

    /// Issue #92 hunt: every audit entry showed ip "unknown" without a
    /// reverse proxy, because audit_log read only forwarding headers. Inside
    /// a request scope the TCP peer must be the fallback.
    #[tokio::test]
    async fn audit_ip_falls_back_to_the_request_peer() {
        let peer: std::net::IpAddr = "203.0.113.7".parse().unwrap();
        let headers = HeaderMap::new();
        let ip = REQUEST_PEER
            .scope(Some(peer), async { extract_client_info(&headers).0 })
            .await;
        assert_eq!(ip, "203.0.113.7");
        // Outside a request scope nothing is known.
        assert_eq!(extract_client_info(&headers).0, "unknown");
    }

    /// A starter keeps the address the request's own entries show.
    #[tokio::test]
    async fn a_starter_keeps_the_address_of_its_request() {
        let peer: std::net::IpAddr = "203.0.113.8".parse().unwrap();
        let starter = REQUEST_PEER
            .scope(Some(peer), async {
                Starter::new("dana".into(), &HeaderMap::new())
            })
            .await;
        assert_eq!(
            starter,
            Starter {
                user: "dana".into(),
                ip: "203.0.113.8".into()
            }
        );
        assert_eq!(
            with_actor(starter.clone(), async { current_starter() }).await,
            Some(starter)
        );
        assert_eq!(current_starter(), None);
    }
}

#[cfg(test)]
mod audit_event_tests {
    use super::*;

    #[test]
    fn audit_event_sanitises_and_pushes_extra_fields_to_the_ring() {
        audit_traffic_event(&AuditEvent {
            action: "public_read",
            user: "$anonymous",
            target: "t\nx",
            ip: "198.51.100.9",
            ua: "ua|1",
            bucket: "b-event-test",
            path: "",
            extra: &[("matched_block", "blk|1"), ("method", "GET")],
        });
        let e = recent_audit(ring_limit())
            .into_iter()
            .find(|e| e.bucket == "b-event-test")
            .expect("in the ring");
        assert_eq!(e.target, "t\\nx");
        assert_eq!(e.ua, "ua\\|1");
        assert_eq!(e.extra["matched_block"], "blk\\|1");
        assert_eq!(e.extra["method"], "GET");
        let json = serde_json::to_value(&e).unwrap();
        assert_eq!(json["extra"]["method"], "GET");
        assert_eq!(json["class"], "traffic");
    }
}

#[cfg(test)]
mod ring_tests {
    use super::*;

    fn entry(class: AuditClass, action: &str, ms: i64) -> AuditEntry {
        AuditEntry {
            class,
            seq: 0,
            timestamp: DateTime::<Utc>::from_timestamp_millis(1_700_000_000_000 + ms).unwrap(),
            action: action.into(),
            user: String::new(),
            target: String::new(),
            ip: String::new(),
            ua: String::new(),
            bucket: String::new(),
            path: String::new(),
            extra: Default::default(),
        }
    }

    fn actions(v: &[Arc<AuditEntry>]) -> Vec<&str> {
        v.iter().map(|e| e.action.as_str()).collect()
    }

    #[test]
    fn traffic_pushes_leave_every_record() {
        let mut rings = Rings::default();
        for i in 0..5 {
            rings.push(entry(AuditClass::Record, &format!("r{i}"), i), 5);
        }
        for i in 0..50 {
            rings.push(entry(AuditClass::Traffic, "login_failed", 100 + i), 5);
        }
        let all = rings.newest(100);
        assert_eq!(
            all.iter().filter(|e| e.class == AuditClass::Record).count(),
            5
        );
        assert_eq!(
            all.iter()
                .filter(|e| e.class == AuditClass::Traffic)
                .count(),
            5
        );
    }

    #[test]
    fn a_ring_drops_its_own_oldest_entry_at_capacity() {
        let mut rings = Rings::default();
        for i in 0..4 {
            rings.push(entry(AuditClass::Record, &format!("r{i}"), i), 3);
        }
        assert_eq!(actions(&rings.newest(10)), ["r3", "r2", "r1"]);
    }

    #[test]
    fn the_merge_is_newest_first_with_the_push_order_as_tie_break() {
        let mut rings = Rings::default();
        rings.push(entry(AuditClass::Record, "a", 10), 9);
        rings.push(entry(AuditClass::Traffic, "b", 20), 9);
        rings.push(entry(AuditClass::Record, "c", 20), 9);
        rings.push(entry(AuditClass::Traffic, "d", 5), 9);
        assert_eq!(actions(&rings.newest(10)), ["c", "b", "a", "d"]);
    }

    #[test]
    fn the_limit_keeps_the_newest_entries_of_both_rings() {
        let mut rings = Rings::default();
        for i in 0..10 {
            let class = if i % 2 == 0 {
                AuditClass::Record
            } else {
                AuditClass::Traffic
            };
            rings.push(entry(class, &format!("e{i}"), i), 10);
        }
        assert_eq!(actions(&rings.newest(3)), ["e9", "e8", "e7"]);
        assert!(rings.newest(0).is_empty());
    }

    #[test]
    fn the_class_comes_from_the_helper_not_from_the_user_name() {
        let h = HeaderMap::new();
        // A user NAMED `anonymous` through the record helper is a record; the
        // traffic helper with a real user name is traffic.
        audit_log("x", "anonymous", "t", &h, "b-class-record", "");
        audit_traffic("x", "ci-uploader", "t", &h, "b-class-traffic", "");
        let all = recent_audit(ring_limit());
        let class_of = |bucket: &str| all.iter().find(|e| e.bucket == bucket).map(|e| e.class);
        assert_eq!(class_of("b-class-record"), Some(AuditClass::Record));
        assert_eq!(class_of("b-class-traffic"), Some(AuditClass::Traffic));
        let kept = all.iter().find(|e| e.bucket == "b-class-traffic").unwrap();
        assert_eq!(kept.user, "ci-uploader");
    }

    #[test]
    fn the_class_is_on_the_wire() {
        let json = serde_json::to_value(entry(AuditClass::Traffic, "x", 0)).unwrap();
        assert_eq!(json["class"], "traffic");
        assert!(json.get("seq").is_none());
    }
}
