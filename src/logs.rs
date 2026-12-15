// SPDX-License-Identifier: BUSL-1.1

//! In-process operational log ring + live broadcast for the admin GUI.
//!
//! The audit ring (`src/audit.rs`) captures only `audit_log()` calls. This
//! module captures ALL `tracing` events (at an INFO+ floor) into a bounded ring
//! AND fans each to a broadcast channel, powering:
//!   - `GET /_/api/admin/logs` — recent backlog, server-side filtered.
//!   - `GET /_/api/admin/logs/stream` — SSE live tail.
//!
//! Two filters apply: the global `EnvFilter` (the configured log level — so a
//! hot level change widens/narrows this too) AND this layer's OWN floor
//! (`DGP_LOG_RING_LEVEL`, default INFO). The floor exists because an operator
//! can run at `debug` (2+ lines/request) — a firehose that would drown the
//! operator signal and churn the ring. stdout keeps the full firehose; the GUI
//! gets the meaningful subset.
//!
//! NOT a log store — bounded, per-instance, in-memory. Aggregation/retention/
//! multi-instance is a shipper's job on the `DGP_LOG_FORMAT=json` stdout.

use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde::Serialize;
use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};
use tokio::sync::broadcast;
use tracing::field::{Field, Visit};
use tracing::{Level, Subscriber};
use tracing_subscriber::layer::{Context, Layer};

/// One captured log event.
#[derive(Debug, Clone, Serialize)]
pub struct LogEntry {
    /// Position in the capture order: 1, 2, 3, ... per process, no repeat.
    pub seq: u64,
    /// ISO-8601 UTC.
    pub ts: DateTime<Utc>,
    /// "ERROR" | "WARN" | "INFO" | "DEBUG" | "TRACE".
    pub level: String,
    /// Event target (module path, e.g. "deltaglider_proxy::api::auth").
    pub target: String,
    /// The event's `message` field (the format string), if any.
    pub message: String,
    /// Remaining structured key-values (everything except `message`).
    pub fields: serde_json::Map<String, serde_json::Value>,
}

const DEFAULT_BROADCAST_CAP: usize = 256;

/// The most lines one replay sends, and the most a backlog returns.
pub const REPLAY_MAX: usize = 2000;

/// The ring capacity (`DGP_LOG_RING_SIZE`, default 2000; a `0` reads as the
/// default).
fn ring_capacity() -> usize {
    crate::config::tuning::current().log_ring_size
}

/// The ring and the next sequence number, behind one lock so the order of
/// `seq`, of the ring and of the broadcast is the same.
struct Ring {
    entries: VecDeque<Arc<LogEntry>>,
    next_seq: u64,
}

static LOG_RING: OnceLock<Mutex<Ring>> = OnceLock::new();
static LOG_TX: OnceLock<broadcast::Sender<Arc<LogEntry>>> = OnceLock::new();

fn ring() -> &'static Mutex<Ring> {
    LOG_RING.get_or_init(|| {
        Mutex::new(Ring {
            entries: VecDeque::new(),
            next_seq: 1,
        })
    })
}

/// The process-global log broadcast sender (lazy). Capacity is small: a slow
/// SSE consumer that lags gets the missed lines back from the ring by `seq`
/// ([`replay_plan`]).
pub fn log_broadcast() -> broadcast::Sender<Arc<LogEntry>> {
    LOG_TX
        .get_or_init(|| broadcast::channel(DEFAULT_BROADCAST_CAP).0)
        .clone()
}

/// Give `entry` its `seq`, push it onto the ring and send it to `tx`, all
/// under the ring lock.
fn push_ring(mut entry: LogEntry, tx: &broadcast::Sender<Arc<LogEntry>>) {
    let cap = ring_capacity();
    let mut guard = ring().lock();
    entry.seq = guard.next_seq;
    guard.next_seq += 1;
    let entry = Arc::new(entry);
    while guard.entries.len() >= cap {
        guard.entries.pop_front();
    }
    guard.entries.push_back(entry.clone());
    // Err only means "no subscribers" — fine for a best-effort tail.
    let _ = tx.send(entry);
}

/// The ring at one moment, oldest first, and the newest `seq` in it (0 when
/// empty).
pub struct RingSnapshot {
    pub entries: Vec<Arc<LogEntry>>,
    pub last_seq: u64,
}

/// Clone the `Arc`s of the ring under the lock (a pointer copy per entry, no
/// entry is copied or serialized); the caller filters after the lock is gone.
pub fn ring_snapshot() -> RingSnapshot {
    let guard = ring().lock();
    RingSnapshot {
        entries: guard.entries.iter().cloned().collect(),
        last_seq: guard.entries.back().map_or(0, |e| e.seq),
    }
}

/// A `tracing` Layer that captures events (at/above its floor) into the ring +
/// broadcast. Add it to the subscriber registry in `init_tracing`.
pub struct LogCaptureLayer {
    tx: broadcast::Sender<Arc<LogEntry>>,
    /// A floor of its own (tests); `None`: `DGP_LOG_RING_LEVEL` of the
    /// installed tuning, read per event because the layer is built before the
    /// config is loaded.
    min_level: Option<Level>,
}

impl LogCaptureLayer {
    pub fn new() -> Self {
        Self {
            tx: log_broadcast(),
            min_level: None,
        }
    }
}

impl Default for LogCaptureLayer {
    fn default() -> Self {
        Self::new()
    }
}

/// `text` cut to the audit field limit (`audit::cap_field`), with the number
/// of bytes left out. An INFO+ event can carry request text of any size
/// (`form-POST DENY | reason=invalid_bucket_name | bucket=<URL segment>`).
fn cap_text(text: String) -> String {
    let (kept, cut) = crate::audit::cap_field(&text);
    if cut == 0 {
        return text;
    }
    format!("{kept}...(+{cut} bytes)")
}

fn cap_value(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::String(s) => serde_json::Value::String(cap_text(s)),
        other => other,
    }
}

/// Visitor that pulls `message` out separately and collects the rest as JSON.
#[derive(Default)]
struct FieldVisitor {
    message: String,
    fields: serde_json::Map<String, serde_json::Value>,
}

impl FieldVisitor {
    fn record(&mut self, field: &Field, value: serde_json::Value) {
        if field.name() == "message" {
            // message comes through record_debug; keep its string form.
            if let serde_json::Value::String(s) = &value {
                self.message = s.clone();
            } else {
                self.message = value.to_string();
            }
        } else {
            self.fields.insert(field.name().to_string(), value);
        }
    }
}

impl Visit for FieldVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.record(field, serde_json::Value::String(value.to_string()));
    }
    fn record_i64(&mut self, field: &Field, value: i64) {
        self.record(field, serde_json::Value::from(value));
    }
    fn record_u64(&mut self, field: &Field, value: u64) {
        self.record(field, serde_json::Value::from(value));
    }
    fn record_bool(&mut self, field: &Field, value: bool) {
        self.record(field, serde_json::Value::Bool(value));
    }
    fn record_f64(&mut self, field: &Field, value: f64) {
        self.record(field, serde_json::Value::from(value));
    }
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        // The default for the format-string `message` field + anything not
        // covered above. Render via Debug and store as a string.
        self.record(field, serde_json::Value::String(format!("{:?}", value)));
    }
}

impl<S: Subscriber> Layer<S> for LogCaptureLayer {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        let meta = event.metadata();
        // tracing Level ordering: ERROR < WARN < INFO < DEBUG < TRACE (more
        // verbose = "greater"). We keep events at/above our floor in severity,
        // i.e. level <= min_level numerically.
        let floor = self
            .min_level
            .unwrap_or_else(|| crate::config::tuning::current().log_ring_level);
        if *meta.level() > floor {
            return;
        }
        let mut visitor = FieldVisitor::default();
        event.record(&mut visitor);
        let entry = LogEntry {
            seq: 0,
            ts: Utc::now(),
            level: meta.level().to_string(),
            target: meta.target().to_string(),
            message: cap_text(visitor.message),
            fields: visitor
                .fields
                .into_iter()
                .map(|(k, v)| (k, cap_value(v)))
                .collect(),
        };
        push_ring(entry, &self.tx);
    }
}

// ── pure server-side filter (shared by the backlog endpoint + the SSE predicate) ──

/// Filter parameters for `GET /logs` and the stream predicate.
#[derive(Debug, Default, Clone)]
pub struct LogQuery {
    /// Minimum severity to include (None = no extra floor beyond capture).
    pub level: Option<Level>,
    /// Substring match on the event target (module path).
    pub target: Option<String>,
    /// Substring match over message + serialized fields.
    pub q: Option<String>,
}

/// True if `entry` passes `query` — the single predicate both the backlog filter
/// and the live-stream filter use, so they can never disagree.
pub fn log_matches(entry: &LogEntry, query: &LogQuery) -> bool {
    if let Some(min) = query.level {
        if level_from_str(&entry.level)
            .map(|l| l > min)
            .unwrap_or(false)
        {
            return false;
        }
    }
    if let Some(t) = &query.target {
        if !t.is_empty() && !entry.target.contains(t.as_str()) {
            return false;
        }
    }
    if let Some(q) = &query.q {
        if !q.is_empty() {
            let needle = q.to_ascii_lowercase();
            // The message first: the fields are serialized only when it misses.
            if contains_lowercase(&entry.message, &needle) {
                return true;
            }
            let fields = serde_json::to_string(&entry.fields).unwrap_or_default();
            return contains_lowercase(&fields, &needle);
        }
    }
    true
}

/// Whether `text`, in lowercase, holds `needle` (already lowercase).
fn contains_lowercase(text: &str, needle: &str) -> bool {
    text.to_ascii_lowercase().contains(needle)
}

/// The answer of a backlog request.
#[derive(Debug)]
pub struct Backlog {
    /// Matching entries, newest first, at most `limit`.
    pub entries: Vec<Arc<LogEntry>>,
    /// More entries matched than `limit` let through.
    pub truncated: bool,
}

/// Filter the WHOLE ring snapshot (oldest first) and keep the newest `limit`
/// matches. The scan runs from the newest entry and stops at match `limit + 1`.
pub fn backlog(ring: &[Arc<LogEntry>], query: &LogQuery, limit: usize) -> Backlog {
    let mut entries: Vec<Arc<LogEntry>> = ring
        .iter()
        .rev()
        .filter(|e| log_matches(e, query))
        .take(limit.saturating_add(1))
        .cloned()
        .collect();
    let truncated = entries.len() > limit;
    entries.truncate(limit);
    Backlog { entries, truncated }
}

/// A run of lines that a stream does not send: the ring evicted them, or the
/// replay bound left them out. `seq` counts every captured line, filtered or not, so the number of lost
/// lines that pass the filters cannot be known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Gap {
    pub from_seq: u64,
    pub to_seq: u64,
}

/// What a stream sends after a lag, or at start when the client names the
/// last `seq` it has.
#[derive(Debug)]
pub struct Replay {
    /// The newest entries with `seq > after` that pass the filters, oldest
    /// first, at most the `max` of the plan.
    pub entries: Vec<Arc<LogEntry>>,
    /// Set when part of `after+1 ..` is not sent: the ring evicted it, or the
    /// `max` bound left it out.
    pub gap: Option<Gap>,
    /// The newest `seq` the stream has now dealt with.
    pub last_seq: u64,
}

/// Plan the replay of the lines after `after` from a ring snapshot (oldest
/// first): the newest `max` matching lines. An `after` newer than the ring
/// (the process restarted since the client read it, or the ring is empty)
/// reads as 0. `gap` names the `seq` range that the replay does not send,
/// because the ring evicted it or because of the `max` bound.
pub fn replay_plan(ring: &[Arc<LogEntry>], after: u64, query: &LogQuery, max: usize) -> Replay {
    let newest = ring.last().map_or(0, |e| e.seq);
    let after = if after > newest { 0 } else { after };
    let max = max.max(1);
    let mut picked: Vec<Arc<LogEntry>> = Vec::new();
    let mut bounded = false;
    for e in ring.iter().rev().take_while(|e| e.seq > after) {
        if !log_matches(e, query) {
            continue;
        }
        if picked.len() == max {
            bounded = true;
            break;
        }
        picked.push(e.clone());
    }
    picked.reverse();
    let gap = match (bounded, picked.first(), ring.first()) {
        (true, Some(first), _) => Some(Gap {
            from_seq: after + 1,
            to_seq: first.seq - 1,
        }),
        (false, _, Some(oldest)) if oldest.seq > after + 1 => Some(Gap {
            from_seq: after + 1,
            to_seq: oldest.seq - 1,
        }),
        _ => None,
    };
    Replay {
        entries: picked,
        gap,
        last_seq: newest,
    }
}

/// The id of this process, random at start. `seq` restarts at 1 with the
/// process, so a client that holds `seq` values must drop them when this id
/// changes.
pub fn boot_id() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| uuid::Uuid::new_v4().to_string())
}

/// Parse a level string ("INFO"/"info"/…) — used by both the query parser and
/// `log_matches`.
pub fn level_from_str(s: &str) -> Option<Level> {
    match s.to_ascii_lowercase().as_str() {
        "error" => Some(Level::ERROR),
        "warn" => Some(Level::WARN),
        "info" => Some(Level::INFO),
        "debug" => Some(Level::DEBUG),
        "trace" => Some(Level::TRACE),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(level: &str, target: &str, message: &str) -> LogEntry {
        LogEntry {
            seq: 0,
            ts: Utc::now(),
            level: level.into(),
            target: target.into(),
            message: message.into(),
            fields: serde_json::Map::new(),
        }
    }

    #[test]
    fn level_floor_filters_below() {
        let warn = entry("WARN", "x", "m");
        let info = entry("INFO", "x", "m");
        let q = LogQuery {
            level: Some(Level::WARN),
            ..Default::default()
        };
        assert!(log_matches(&warn, &q), "WARN passes a WARN floor");
        assert!(!log_matches(&info, &q), "INFO is below a WARN floor");
    }

    #[test]
    fn target_substring() {
        let e = entry("INFO", "deltaglider_proxy::api::auth", "m");
        assert!(log_matches(
            &e,
            &LogQuery {
                target: Some("auth".into()),
                ..Default::default()
            }
        ));
        assert!(!log_matches(
            &e,
            &LogQuery {
                target: Some("replication".into()),
                ..Default::default()
            }
        ));
    }

    #[test]
    fn q_matches_message_and_fields() {
        let mut e = entry("WARN", "x", "brute_force_blocked");
        e.fields
            .insert("bucket_key".into(), serde_json::json!("172.18.0.4"));
        // message hit (case-insensitive)
        assert!(log_matches(
            &e,
            &LogQuery {
                q: Some("BRUTE".into()),
                ..Default::default()
            }
        ));
        // field-value hit
        assert!(log_matches(
            &e,
            &LogQuery {
                q: Some("172.18".into()),
                ..Default::default()
            }
        ));
        // miss
        assert!(!log_matches(
            &e,
            &LogQuery {
                q: Some("nope".into()),
                ..Default::default()
            }
        ));
    }

    /// `n` entries with seq `first ..= first + n - 1`; the message is the seq.
    fn ring_of(first: u64, n: u64) -> Vec<Arc<LogEntry>> {
        (first..first + n)
            .map(|seq| {
                let mut e = entry("INFO", "t", &format!("m{seq}"));
                e.seq = seq;
                Arc::new(e)
            })
            .collect()
    }

    fn seqs(entries: &[Arc<LogEntry>]) -> Vec<u64> {
        entries.iter().map(|e| e.seq).collect()
    }

    #[test]
    fn backlog_is_newest_first_and_says_when_the_limit_cut_it() {
        let ring = ring_of(1, 5);
        let cut = backlog(&ring, &LogQuery::default(), 3);
        assert_eq!(seqs(&cut.entries), [5, 4, 3]);
        assert!(cut.truncated, "5 matches, limit 3");
        let whole = backlog(&ring, &LogQuery::default(), 5);
        assert_eq!(whole.entries.len(), 5);
        assert!(!whole.truncated, "5 matches fit limit 5");
    }

    /// L1: the old backlog filtered only the newest 2,000 entries, so a match
    /// older than that never showed.
    #[test]
    fn backlog_filters_the_whole_ring_not_a_newest_window() {
        let mut ring = ring_of(1, 5000);
        // Only the 3 OLDEST lines are WARN.
        for e in ring.iter_mut().take(3) {
            let mut w = (**e).clone();
            w.level = "WARN".into();
            *e = Arc::new(w);
        }
        let q = LogQuery {
            level: Some(Level::WARN),
            ..Default::default()
        };
        let got = backlog(&ring, &q, 200);
        assert_eq!(seqs(&got.entries), [3, 2, 1]);
        assert!(!got.truncated);
    }

    /// A line the ring evicted between two reads: the plan names the range.
    #[test]
    fn replay_reports_a_gap_only_when_the_ring_evicted_it() {
        let q = LogQuery::default();
        // The ring still holds 11..=20; the stream saw up to 15: no loss.
        let kept = replay_plan(&ring_of(11, 10), 15, &q, REPLAY_MAX);
        assert_eq!(seqs(&kept.entries), [16, 17, 18, 19, 20]);
        assert_eq!(kept.gap, None);
        assert_eq!(kept.last_seq, 20);
        // Saw up to 4: lines 5..=10 are gone.
        let lost = replay_plan(&ring_of(11, 10), 4, &q, REPLAY_MAX);
        assert_eq!(
            lost.gap,
            Some(Gap {
                from_seq: 5,
                to_seq: 10
            })
        );
        assert_eq!(lost.entries.len(), 10);
        // Saw up to 10: the ring starts right after it, nothing lost.
        assert_eq!(replay_plan(&ring_of(11, 10), 10, &q, REPLAY_MAX).gap, None);
    }

    /// L2: a lag over lines that the filters drop is no loss and no count.
    #[test]
    fn replay_applies_the_filters_to_the_replayed_lines() {
        let mut ring = ring_of(1, 10);
        for (i, e) in ring.iter_mut().enumerate() {
            let mut w = (**e).clone();
            w.target = if i % 2 == 0 { "keep" } else { "drop" }.into();
            *e = Arc::new(w);
        }
        let q = LogQuery {
            target: Some("keep".into()),
            ..Default::default()
        };
        let got = replay_plan(&ring, 4, &q, REPLAY_MAX);
        assert_eq!(seqs(&got.entries), [5, 7, 9]);
        assert_eq!(got.gap, None);
        assert_eq!(got.last_seq, 10, "dropped lines still count as dealt with");
    }

    #[test]
    fn replay_handles_an_empty_ring_and_a_client_from_before_a_restart() {
        let q = LogQuery::default();
        let empty = replay_plan(&[], 7, &q, REPLAY_MAX);
        assert!(empty.entries.is_empty() && empty.gap.is_none());
        assert_eq!(empty.last_seq, 0, "a stale `after` reads as 0");
        // The client holds seq 900; this process has only 1..=3.
        let fresh = replay_plan(&ring_of(1, 3), 900, &q, REPLAY_MAX);
        assert_eq!(seqs(&fresh.entries), [1, 2, 3]);
        assert_eq!(fresh.gap, None);
    }

    /// A stream that dealt with an empty ring from `after=7` must send line 1.
    #[test]
    fn an_empty_ring_with_a_stale_after_does_not_drop_the_next_line() {
        let empty = replay_plan(&[], 7, &LogQuery::default(), REPLAY_MAX);
        let next_seq = 1;
        assert!(
            next_seq > empty.last_seq,
            "seq 1 passes `entry.seq <= last_seen`"
        );
    }

    #[test]
    fn a_replay_sends_the_newest_max_lines_and_one_gap_for_the_rest() {
        let got = replay_plan(&ring_of(1, 50), 0, &LogQuery::default(), 10);
        assert_eq!(seqs(&got.entries), (41..=50).collect::<Vec<_>>());
        assert_eq!(
            got.gap,
            Some(Gap {
                from_seq: 1,
                to_seq: 40
            })
        );
        assert_eq!(got.last_seq, 50);
        // The ring evicted 1..=10 AND the bound drops 11..=40: still one gap.
        let evicted = replay_plan(&ring_of(11, 40), 0, &LogQuery::default(), 10);
        assert_eq!(
            evicted.gap,
            Some(Gap {
                from_seq: 1,
                to_seq: 40
            })
        );
    }

    #[test]
    fn the_bound_counts_matching_lines_only() {
        let mut ring = ring_of(1, 20);
        for e in ring.iter_mut() {
            let mut w = (**e).clone();
            w.target = if e.seq % 2 == 0 { "keep" } else { "drop" }.into();
            *e = Arc::new(w);
        }
        let q = LogQuery {
            target: Some("keep".into()),
            ..Default::default()
        };
        let got = replay_plan(&ring, 0, &q, 5);
        assert_eq!(seqs(&got.entries), [12, 14, 16, 18, 20]);
        assert_eq!(
            got.gap,
            Some(Gap {
                from_seq: 1,
                to_seq: 11
            })
        );
        // Ten matches fit a bound of ten: no gap.
        let fit = replay_plan(&ring, 0, &q, 10);
        assert_eq!(fit.entries.len(), 10);
        assert_eq!(fit.gap, None);
    }

    /// Handover: a backlog that ends at `last_seq` and a replay after it
    /// cover every line once.
    #[test]
    fn backlog_then_replay_leaves_no_gap_and_no_duplicate() {
        let ring = ring_of(1, 10);
        let q = LogQuery::default();
        let last_seq = ring.last().unwrap().seq;
        let first = backlog(&ring[..], &q, 100);
        // Lines 11..=13 arrive after the snapshot.
        let mut later = ring.clone();
        later.extend(ring_of(11, 3));
        let next = replay_plan(&later, last_seq, &q, REPLAY_MAX);
        let mut all = seqs(&first.entries);
        all.reverse();
        all.extend(seqs(&next.entries));
        assert_eq!(all, (1..=13).collect::<Vec<_>>());
    }

    #[test]
    fn ring_gives_each_entry_the_next_seq_and_the_broadcast_matches() {
        let (tx, mut rx) = broadcast::channel(16);
        push_ring(entry("INFO", "seq-test", "a"), &tx);
        push_ring(entry("INFO", "seq-test", "b"), &tx);
        let (a, b) = (rx.try_recv().unwrap(), rx.try_recv().unwrap());
        assert_eq!(b.seq, a.seq + 1);
        let snap = ring_snapshot();
        let mine: Vec<_> = snap
            .entries
            .iter()
            .filter(|e| e.target == "seq-test")
            .collect();
        assert!(mine.iter().any(|e| e.seq == a.seq));
        assert!(mine.iter().any(|e| e.seq == b.seq));
        assert!(snap.last_seq >= b.seq);
    }

    /// L6: one huge field cannot grow an entry past the audit field limit.
    #[test]
    fn capture_caps_message_and_string_fields() {
        use tracing_subscriber::prelude::*;
        let (tx, mut rx) = broadcast::channel(16);
        let layer = LogCaptureLayer {
            tx,
            min_level: Some(Level::INFO),
        };
        let subscriber = tracing_subscriber::registry().with(layer);
        let long = "b".repeat(1 << 20);
        {
            let _guard = crate::test_log_capture::install(subscriber);
            tracing::warn!(target: "logs_cap_test", bucket = long.as_str(), "deny {long}");
        }
        let e = rx.try_recv().expect("captured");
        let max = crate::audit::AUDIT_FIELD_MAX_BYTES + 40;
        assert!(e.message.len() < max, "message {}", e.message.len());
        assert!(e.message.ends_with("bytes)"));
        let bucket = e.fields["bucket"].as_str().unwrap();
        assert!(bucket.len() < max, "field {}", bucket.len());
    }

    #[test]
    fn the_boot_id_is_one_uuid_per_process() {
        assert_eq!(boot_id(), boot_id());
        assert!(uuid::Uuid::parse_str(boot_id()).is_ok());
    }

    #[test]
    fn level_from_str_roundtrip() {
        assert_eq!(level_from_str("warn"), Some(Level::WARN));
        assert_eq!(level_from_str("INFO"), Some(Level::INFO));
        assert_eq!(level_from_str("bogus"), None);
    }

    #[test]
    fn capture_layer_honors_floor_and_extracts_fields() {
        use tracing_subscriber::prelude::*;
        // A layer with an INFO floor, scoped to this thread's subscriber so we
        // don't fight the global one.
        let (tx, mut rx) = broadcast::channel(16);
        let layer = LogCaptureLayer {
            tx,
            min_level: Some(Level::INFO),
        };
        let subscriber = tracing_subscriber::registry().with(layer);
        let target_marker = "logs_layer_test";
        {
            let _guard = crate::test_log_capture::install(subscriber);
            tracing::debug!(target: "logs_layer_test", "dropped-debug");
            tracing::info!(target: "logs_layer_test", bucket_key = "1.2.3.4", "kept-info");
        }
        let mut mine = Vec::new();
        while let Ok(e) = rx.try_recv() {
            if e.target == target_marker {
                mine.push(e);
            }
        }
        assert!(
            mine.iter().any(|e| e.message == "kept-info"
                && e.fields.get("bucket_key") == Some(&serde_json::json!("1.2.3.4"))),
            "INFO event with a field must be captured + field extracted: {:?}",
            mine
        );
        assert!(
            !mine.iter().any(|e| e.message == "dropped-debug"),
            "DEBUG event must be dropped by the INFO floor"
        );
    }
}
