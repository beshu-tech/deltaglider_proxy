// SPDX-License-Identifier: BUSL-1.1

//! Event-driven replication consumer.
//!
//! Replication is **event-driven**: object mutations (PUT/DELETE/COPY/
//! CompleteMultipartUpload) are appended to the durable `event_outbox` by the
//! S3 write path, and this consumer drains them in near-real time, fanning each
//! object out to the replication rules whose `source` matches. A slow per-rule
//! full reconcile (`worker::run_rule`, default 24h) is the self-healing safety
//! net — events are the primary trigger.
//!
//! ## Pub/sub via a per-listener cursor
//!
//! The outbox is append-only. Each independent listener (webhook delivery and
//! replication) keeps its OWN high-water `last_event_id` in `listener_cursors`
//! and reads `WHERE id > cursor`. The two listeners never contend on a shared
//! status column. Ordering is by the autoincrement `id` (the true arrival
//! order) — NOT `occurred_at`, which is wall-clock and can tie or regress.
//!
//! ## Per-key compaction
//!
//! Before acting, the consumer collapses all pending events for a single
//! `(bucket, key)` into ONE *liveness* verdict (Copy / Delete / Noop) via
//! [`compact_key_events`] — so create+modify+delete within one drain is a
//! single net action, not three. The actual Copy-vs-skip / Delete-vs-noop
//! idempotency is then the planner's job (`should_replicate` + a dest HEAD),
//! keeping the decision logic in exactly one place shared with reconcile.
//!
//! This module hosts the PURE helpers (filtering, compaction, routing); they
//! are unit-tested without any I/O. The background loop is `spawn_event_consumer`.

use crate::config_db::job_store::{FailureInsert, RuleKind};
use crate::coordination::DynCoordinationLease;
use std::collections::BTreeMap;
use std::sync::Arc;

use tokio::sync::Mutex;
use tracing::{debug, info, warn};

use crate::api::handlers::AppState;
use crate::config::SharedConfig;
use crate::config_db::JobsDb;
use crate::config_sections::ReplicationRule;
use crate::coordination::CoordinationLease;
use crate::event_outbox::{
    current_unix_seconds, EventKind, EventOutboxRecord, EventSource, NewEvent,
};
use crate::jobs::Kind;
use crate::transfer::{
    CopyClass, ObjectTransferRequest, TransferProvenance, REPLICATION_RULE_METADATA_KEY,
};

use super::planner::{normalize_prefix, rewrite_key, rule_selector, should_replicate, Decision};

/// The listener name under which event-driven replication tracks its outbox
/// cursor (independent of the webhook dispatcher).
pub const REPLICATION_LISTENER: &str = "replication";

// The consumer's single-flight lease lives in this state row, so only one
// consumer drains+advances this node's cursor at a time (the outbox, cursor
// and this lease are all in the node's own database).
use super::CONSUMER_LEASE_KEY;

/// Max events drained per tick.
const DRAIN_BATCH: u32 = 500;

/// The net effect a batch of events has on a single object's destination copy.
/// Compaction reduces N events for one key to one of these; the consumer then
/// confirms the actual action against the destination via the planner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    /// The key's final state is "present" — (re)copy it to the destination.
    Copy,
    /// The key's final state is "absent" — delete it at the destination (if we
    /// wrote it there and the rule replicates deletes).
    Delete,
    /// No events / nothing to do.
    Noop,
}

/// What an action does to the disk of the destination: a copy stores bytes, a
/// delete frees space (and a no-op writes nothing). The disk gate refuses the
/// first kind only: a full destination must still delete.
pub fn action_write_kind(action: KeyAction) -> crate::maintenance::gate::WriteKind {
    use crate::maintenance::gate::WriteKind;
    match action {
        KeyAction::Copy => WriteKind::Store,
        KeyAction::Delete | KeyAction::Noop => WriteKind::FreesSpace,
    }
}

/// The source-side liveness a known event kind produces. `Copy` ⇒ object ends
/// up PRESENT, `Delete` ⇒ ABSENT. `None` ⇒ the kind carries no liveness signal
/// (not an object-state transition).
///
/// This is the single exhaustive `match` over [`EventKind`]: the `#[deny]`-free
/// non-wildcard arm set means adding a variant to `EventKind` fails to compile
/// here until it is explicitly classified, so a new event kind can never
/// silently fall through to `Noop` (Finding 1). The two string predicates below
/// derive from this so the DB-string path and the enum stay in lockstep.
fn liveness_of_kind(kind: EventKind) -> Option<KeyAction> {
    match kind {
        EventKind::ObjectCreated
        | EventKind::ObjectCopied
        | EventKind::ReplicationObjectCopied
        | EventKind::LifecycleTransitioned => Some(KeyAction::Copy),
        EventKind::ObjectDeleted | EventKind::LifecycleExpired => Some(KeyAction::Delete),
    }
}

/// Parse a raw outbox `kind` string back to the typed [`EventKind`], or `None`
/// for an unrecognized string (an old/foreign event kind that this build does
/// not know about). Mirrors [`EventKind::as_str`].
fn parse_event_kind(kind: &str) -> Option<EventKind> {
    match kind {
        "ObjectCreated" => Some(EventKind::ObjectCreated),
        "ObjectDeleted" => Some(EventKind::ObjectDeleted),
        "ObjectCopied" => Some(EventKind::ObjectCopied),
        "ReplicationObjectCopied" => Some(EventKind::ReplicationObjectCopied),
        "LifecycleExpired" => Some(EventKind::LifecycleExpired),
        "LifecycleTransitioned" => Some(EventKind::LifecycleTransitioned),
        _ => None,
    }
}

/// Event kinds whose effect leaves the object PRESENT at the source.
fn is_present_producing(kind: &str) -> bool {
    parse_event_kind(kind).and_then(liveness_of_kind) == Some(KeyAction::Copy)
}

/// Event kinds whose effect leaves the object ABSENT at the source.
fn is_absent_producing(kind: &str) -> bool {
    parse_event_kind(kind).and_then(liveness_of_kind) == Some(KeyAction::Delete)
}

/// Collapse a key's events (in ascending `id`/arrival order) to one liveness
/// verdict. **Last-event-wins**: the final event decides whether the source
/// object ends up present (→ `Copy`) or absent (→ `Delete`); an empty slice or
/// a final event of an unrecognized kind is `Noop`.
///
/// Rationale (locked decision): compaction only yields *liveness*. Whether a
/// `Copy` actually transfers (vs. dest already current) and whether a `Delete`
/// actually removes (vs. dest never had it) is decided downstream by the
/// planner + a dest HEAD — so idempotency lives in ONE place, not a second
/// per-key table.
///
/// `kinds` are the raw `EventOutboxRecord::kind` strings in id order.
pub fn compact_key_events(kinds: &[&str]) -> KeyAction {
    match kinds.last() {
        None => KeyAction::Noop,
        Some(k) if is_absent_producing(k) => KeyAction::Delete,
        Some(k) if is_present_producing(k) => KeyAction::Copy,
        // Unknown terminal kind. The compile-time `liveness_of_kind` match means
        // a NEW `EventKind` variant can't reach here un-classified — so this is
        // only an event-kind string this build genuinely doesn't recognize
        // (e.g. written by a newer/foreign instance). We still treat it as Noop
        // and let the cursor advance, but warn loudly: a silent replication drop
        // here would otherwise be invisible (Finding 1).
        Some(k) => {
            warn!(
                "event consumer: unrecognized terminal event kind {k:?}; treating as Noop \
                 (no replication action). If this is a new DeltaGlider event kind, update \
                 liveness_of_kind/parse_event_kind."
            );
            KeyAction::Noop
        }
    }
}

use crate::storage::listing_facts::is_user_object_key;

/// `true` iff the destination object carries THIS rule's provenance marker —
/// i.e. replication wrote it. The delete-pass (event-driven and reconcile)
/// keys off this so it only ever removes objects we created, never a
/// foreign/pre-existing object that happens to share a key. This is the
/// delete-safety lynchpin; it has an exhaustive unit truth-table.
pub fn owned_by_rule(meta: &crate::types::FileMetadata, rule_name: &str) -> bool {
    meta.user_metadata
        .get(REPLICATION_RULE_METADATA_KEY)
        .map(|v| v == rule_name)
        .unwrap_or(false)
}

/// The highest CONTIGUOUS event id that fully succeeded, given the drained
/// `rows` (ascending by id) and the set of ids whose key-action failed. Walk
/// ascending and stop at the first failed id: the cursor only ever moves
/// forward and never revisits, so advancing PAST a failed id would lose that
/// event permanently. Returns `cursor` unchanged when the first row already
/// failed.
fn contiguous_watermark(
    rows: &[EventOutboxRecord],
    failed_ids: &std::collections::BTreeSet<i64>,
    cursor: i64,
) -> i64 {
    let mut watermark = cursor;
    for rec in rows {
        if failed_ids.contains(&rec.id) {
            break;
        }
        watermark = rec.id;
    }
    watermark
}

/// Group outbox records by `(bucket, key)`, preserving id order within each
/// group (the input MUST already be ascending by id). The returned map's values
/// are the records for that key, oldest first — exactly what compaction wants.
pub fn group_events_by_key<'a>(
    records: &'a [EventOutboxRecord],
) -> BTreeMap<(&'a str, &'a str), Vec<&'a EventOutboxRecord>> {
    let mut groups: BTreeMap<(&'a str, &'a str), Vec<&'a EventOutboxRecord>> = BTreeMap::new();
    for rec in records {
        groups
            .entry((rec.bucket.as_str(), rec.key.as_str()))
            .or_default()
            .push(rec);
    }
    groups
}

/// Find the enabled replication rules whose `source` matches `(bucket, key)`:
/// same source bucket AND `key` falls under the (normalized) source prefix AND
/// the key is a user object. Glob include/exclude filtering is applied by the
/// caller via the planner (kept here to the cheap, allocation-free predicate so
/// the consumer can pre-filter before compiling globsets).
///
/// A key may match multiple rules — all are returned; the consumer fans the
/// action out to each.
pub fn match_rules<'a>(
    rules: &'a [ReplicationRule],
    bucket: &str,
    key: &str,
) -> Vec<&'a ReplicationRule> {
    if !is_user_object_key(key) {
        return Vec::new();
    }
    rules
        .iter()
        .filter(|rule| rule.enabled)
        .filter(|rule| rule.source.bucket == bucket)
        .filter(|rule| {
            let prefix = normalize_prefix(&rule.source.prefix);
            // Empty normalized prefix == whole bucket; otherwise require the key
            // to live under it (prefix already carries a trailing slash, so this
            // is a true path-boundary match, not a substring one).
            prefix.is_empty() || key.starts_with(&prefix)
        })
        .collect()
}

// ─────────────────────────────────────────────────────────────────────────
// Background consumer loop
// ─────────────────────────────────────────────────────────────────────────

/// Spawn the event-driven replication consumer. One per process; mirrors the
/// webhook dispatcher (`event_delivery::spawn_dispatcher`). Each tick it drains
/// new outbox events past its cursor and applies them to matching rules.
pub fn spawn_event_consumer(
    config: SharedConfig,
    db: Arc<Mutex<JobsDb>>,
    state: Arc<AppState>,
    lease: Arc<DynCoordinationLease<'static>>,
) -> tokio::task::JoinHandle<()> {
    let instance_id = format!("event-consumer:{}", uuid::Uuid::new_v4());
    // Per-rule leases go through the SAME lease the scheduler uses (S3 when a
    // coordination bucket is configured), so the consumer and a reconcile run
    // exclude each other across instances too.
    crate::background::spawn_supervised("replication-event-consumer", move || {
        let (config, db, state, lease, instance_id) = (
            config.clone(),
            db.clone(),
            state.clone(),
            lease.clone(),
            instance_id.clone(),
        );
        async move {
            info!(
                "Replication event consumer started: instance_id={}",
                instance_id
            );
            let mut backoff = RuleBackoff::default();
            loop {
                let replication = { config.read().await.replication.clone() };
                let tick = super::scheduler::scheduler_tick(&replication);
                tokio::time::sleep(tick).await;

                if !replication.enabled {
                    debug!("Event consumer skipped: replication disabled");
                    continue;
                }
                let engine = state.engine.load_full();
                consumer_tick(
                    &config,
                    &db,
                    &engine,
                    &state.write_gate,
                    Some(&state.backend_health),
                    &mut backoff,
                    &replication,
                    lease.as_ref(),
                    &instance_id,
                )
                .await;
            }
        }
    })
}

/// One tick of the consumer (replication enabled): seed the cursor, take
/// the consumer lease, drain, release.
#[allow(clippy::too_many_arguments)]
async fn consumer_tick(
    config: &SharedConfig,
    db: &Arc<Mutex<JobsDb>>,
    engine: &Arc<crate::deltaglider::DynEngine>,
    gate: &Arc<crate::maintenance::gate::WriteGate>,
    health: Option<&crate::coordination::BackendHealthCache>,
    backoff: &mut RuleBackoff,
    replication: &crate::config_sections::ReplicationConfig,
    lease: &(impl CoordinationLease + ?Sized),
    instance_id: &str,
) {
    // Seed the cursor at the current MAX(id) on first ENABLED boot so a
    // fresh consumer does NOT replay the entire historical outbox as
    // "new" — reconcile covers pre-existing state. Deliberately done
    // AFTER the `enabled` gate: a webhook-only deployment (replication
    // disabled) must never create a `replication` cursor row, because
    // that row pins the webhook pruner's delete floor
    // (`event_outbox_min_listener_cursor`) and would otherwise let the
    // outbox grow without bound while replication never advances it.
    seed_cursor_if_absent(db).await;
    // Nothing for any rule to do: the tick writes nothing (no lease row, no
    // cursor re-assert) and, with an S3 lease, sends no lease request.
    // Read-only; a failed read runs the tick.
    if !consumer_has_work(&*db.lock().await, replication) {
        debug!("Event consumer tick skipped: no new event");
        return;
    }
    // Single-flight: only the consumer-lease holder drains+advances the
    // cursor. The outbox and its cursor are node-local, so this lease
    // is node-local too (SQLite): it stops two consumers in one node's
    // database (for example across a fast restart) from overlapping.
    //
    // The lease is acquired once per tick and NOT renewed mid-drain
    // (unlike the reconcile worker's heartbeat). A drain exceeding the
    // TTL can therefore let a second consumer (a fast restart) steal
    // the lease and overlap on the same cursor window. That is intentionally tolerated
    // because every action is idempotent: a re-Copy is gated by a dest
    // HEAD + `should_replicate` (a no-op when current), and a re-Delete
    // re-confirms source-absence + HEADs an already-absent dest. The cursor
    // advance is monotonic (`MAX`), so overlap costs duplicate WORK, not
    // correctness. The per-rule leases in `drain_once` are what exclude
    // the scheduler, run-now and other instances.
    let lease_ttl = super::scheduler::lease_ttl_secs(replication);
    let now = current_unix_seconds();
    let acquired = {
        let dbg = db.lock().await;
        let _ = dbg
            .jobs()
            .rule_ensure(RuleKind::Replication, CONSUMER_LEASE_KEY, now);
        dbg.jobs()
            .rule_lease_acquire(
                RuleKind::Replication,
                CONSUMER_LEASE_KEY,
                instance_id,
                now,
                lease_ttl,
            )
            .unwrap_or(false)
    };
    if !acquired {
        debug!("Event consumer tick skipped: another instance holds the lease");
        return;
    }

    drain_once(
        config,
        db,
        engine,
        gate,
        health,
        backoff,
        replication,
        lease,
        instance_id,
        now,
    )
    .await;
    // The cursors may have moved: they stay active readers for a while
    // after replication is turned off (a quick re-enable replays).
    crate::event_outbox::note_listener_cursor(db, now);

    let dbg = db.lock().await;
    let _ = dbg
        .jobs()
        .rule_lease_release(RuleKind::Replication, CONSUMER_LEASE_KEY, instance_id);
}

/// Does a drain have anything to do? Read-only. A failed read counts as
/// work, so the tick runs as before.
fn consumer_has_work(
    dbg: &JobsDb,
    replication: &crate::config_sections::ReplicationConfig,
) -> bool {
    let read = || -> Result<bool, crate::config_db::ConfigDbError> {
        let global = dbg
            .listener_cursor_load_full(REPLICATION_LISTENER)?
            .map(|c| c.last_event_id);
        let enabled: std::collections::BTreeSet<String> = replication
            .rules
            .iter()
            .filter(|r| r.enabled)
            .map(|r| rule_listener(&r.name))
            .collect();
        let mut rule_cursors = Vec::with_capacity(enabled.len());
        for listener in &enabled {
            rule_cursors.push(
                dbg.listener_cursor_load_full(listener)?
                    .map(|c| c.last_event_id),
            );
        }
        let stale_rows = dbg
            .listener_cursor_names_with_prefix(&format!("{REPLICATION_LISTENER}:"))?
            .into_iter()
            .any(|name| !enabled.contains(&name));
        let max_id = dbg.event_outbox_max_id()?;
        Ok(has_work(max_id, global, &rule_cursors, stale_rows))
    };
    read().unwrap_or(true)
}

/// Pure: work = a missing cursor row (global or an enabled rule's), a
/// cursor row of a rule that is gone (the drain drops it), or an outbox row
/// past the slowest cursor.
fn has_work(
    max_id: Option<i64>,
    global: Option<i64>,
    rule_cursors: &[Option<i64>],
    stale_rows: bool,
) -> bool {
    let Some(global) = global else {
        return true;
    };
    if stale_rows || rule_cursors.iter().any(Option::is_none) {
        return true;
    }
    let slowest = rule_cursors
        .iter()
        .flatten()
        .copied()
        .fold(global, i64::min);
    max_id.unwrap_or(0) > slowest
}

/// Seed the replication cursor to `MAX(event_outbox.id)` if it has no cursor yet
/// (don't replay history on first feature boot). "No cursor" is "no row", not
/// "0": the row is written even at 0 (an empty outbox). Otherwise the next tick
/// saw a 0 cursor again, took the first LIVE event for history and seeded past
/// it — that event was never replicated.
async fn seed_cursor_if_absent(db: &Arc<Mutex<JobsDb>>) {
    let dbg = db.lock().await;
    if matches!(
        dbg.listener_cursor_load_full(REPLICATION_LISTENER),
        Ok(None)
    ) {
        let max_id = dbg.event_outbox_max_id().ok().flatten().unwrap_or(0);
        let now = current_unix_seconds();
        let _ = dbg.listener_cursor_advance(REPLICATION_LISTENER, max_id, now);
        drop(dbg);
        // A new cursor reads the outbox from now on.
        crate::event_outbox::note_listener_cursor(db, now);
    }
}

/// What the consumer does with a rule's events, from the rule's state row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RuleGate {
    /// Live rule (or no row yet): act on the events.
    Proceed,
    /// Paused: do nothing; the events count as handled.
    SkipPaused,
    /// The state read failed: never guess. Stop the drain and hold the
    /// cursor, so the events replay on the next tick.
    AbortDrain,
}

fn rule_gate<E>(state: &Result<Option<crate::config_db::job_store::RuleState>, E>) -> RuleGate {
    match state {
        Ok(Some(st)) if st.paused => RuleGate::SkipPaused,
        Ok(_) => RuleGate::Proceed,
        Err(_) => RuleGate::AbortDrain,
    }
}

/// What the consumer may do with one rule's events during one drain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RuleClaim {
    /// We hold the rule's lease (taken at `since`, unix seconds): act.
    Held { since: i64 },
    /// Another worker (scheduler, run-now, another instance) holds it: hold
    /// the rule's events for the next tick.
    Busy,
    /// Paused or deleted: do nothing; the events count as handled.
    Skip,
    /// The lease or state read failed: never guess. Stop the drain and hold
    /// the cursor.
    Abort,
}

/// Is the rule still configured and not paused? Read on every key, not
/// once per drain: an operator's pause or delete must stop the consumer at
/// the next key, not up to a whole drain later.
async fn live_rule_gate(
    db: &Arc<Mutex<JobsDb>>,
    config: &crate::config::SharedConfig,
    rule_name: &str,
) -> RuleClaim {
    // The rule snapshot is a tick stale; read the LIVE config.
    let configured = config
        .read()
        .await
        .replication
        .rules
        .iter()
        .any(|r| r.name == rule_name);
    if !configured {
        return RuleClaim::Skip;
    }
    // A paused rule does nothing — copies or deletes. The events count as
    // handled: holding them would pin the cursor and stall every other rule.
    // Resume makes the rule due at once, so its reconcile run catches up. A
    // state read that FAILS is not "paused": abort.
    let state = db
        .lock()
        .await
        .jobs()
        .rule_state(RuleKind::Replication, rule_name);
    match rule_gate(&state) {
        RuleGate::Proceed => RuleClaim::Held { since: 0 },
        RuleGate::SkipPaused => {
            debug!("event consumer: rule '{rule_name}' is paused — skipping its events");
            RuleClaim::Skip
        }
        RuleGate::AbortDrain => {
            warn!(
                "event consumer: cannot read state of rule '{rule_name}' ({:?})",
                state.err()
            );
            RuleClaim::Abort
        }
    }
}

/// Take `rule`'s per-rule lease through the coordination lease, then gate on
/// the live config and state ([`live_rule_gate`]). Every outcome other than
/// `Held` leaves the lease released.
async fn claim_rule(
    lease: &(impl CoordinationLease + ?Sized),
    db: &Arc<Mutex<JobsDb>>,
    config: &crate::config::SharedConfig,
    rule_name: &str,
    instance_id: &str,
    lease_ttl: i64,
) -> RuleClaim {
    // The CURRENT time, not the drain's start: a rule first met late in a
    // long drain must not get a lease that is already expired.
    let now = current_unix_seconds();
    match lease
        .try_acquire(Kind::Replication, rule_name, instance_id, now, lease_ttl)
        .await
    {
        Ok(true) => {}
        Ok(false) => return RuleClaim::Busy,
        Err(e) => {
            // A coordination-bucket error is about THIS rule's lease: hold
            // its events for the next tick and go on with the other rules.
            warn!("event consumer: lease acquisition for rule '{rule_name}' failed: {e}");
            return RuleClaim::Busy;
        }
    }
    match live_rule_gate(db, config, rule_name).await {
        RuleClaim::Held { .. } => RuleClaim::Held { since: now },
        other => {
            let _ = lease
                .release(Kind::Replication, rule_name, instance_id)
                .await;
            other
        }
    }
}

/// A key the destination (or the source) can never accept as written — for
/// example a `.` or empty segment on a filesystem backend. Retrying it can
/// never succeed, so the consumer records the failure and moves on instead
/// of holding the cursor (which would stall every rule).
#[derive(Debug)]
struct PermanentKeyError(String);

impl std::fmt::Display for PermanentKeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "key cannot be stored as written: {}", self.0)
    }
}

impl std::error::Error for PermanentKeyError {}

/// Box an engine error, marking the ones a retry can never fix.
fn classify_engine_error(
    e: crate::deltaglider::EngineError,
) -> Box<dyn std::error::Error + Send + Sync> {
    use crate::deltaglider::EngineError;
    match e {
        EngineError::InvalidArgument(msg)
        | EngineError::KeyRefused(msg)
        | EngineError::Storage(crate::storage::StorageError::InvalidKey(msg))
        | EngineError::Storage(crate::storage::StorageError::MetadataTooLarge(msg)) => {
            Box::new(PermanentKeyError(msg))
        }
        other => Box::new(other),
    }
}

/// One drain pass: read new events, group + compact per key, route to rules,
/// act (copy/delete) under the per-rule lease, and advance each rule's cursor
/// to its highest CONTIGUOUS fully-handled id. Each rule's lease is taken once
/// per drain (one S3 round-trip per rule, not per key) and released at the end.
#[allow(clippy::too_many_arguments)]
async fn drain_once(
    config: &crate::config::SharedConfig,
    db: &Arc<Mutex<JobsDb>>,
    engine: &Arc<crate::deltaglider::DynEngine>,
    gate: &Arc<crate::maintenance::gate::WriteGate>,
    health: Option<&crate::coordination::BackendHealthCache>,
    backoff: &mut RuleBackoff,
    replication: &crate::config_sections::ReplicationConfig,
    lease: &(impl CoordinationLease + ?Sized),
    instance_id: &str,
    now: i64,
) {
    let mut claims: std::collections::HashMap<String, RuleClaim> = std::collections::HashMap::new();
    drain_rules(
        config,
        db,
        engine,
        gate,
        health,
        backoff,
        replication,
        lease,
        &mut claims,
        instance_id,
        now,
    )
    .await;
    for (rule, claim) in &claims {
        if matches!(claim, RuleClaim::Held { .. }) {
            let _ = lease.release(Kind::Replication, rule, instance_id).await;
        }
    }
}

/// The first wait of a rule whose drain stopped ([`drain_must_stop`]).
const BACKOFF_BASE: std::time::Duration = std::time::Duration::from_secs(30);
/// The longest wait.
const BACKOFF_CAP: std::time::Duration = std::time::Duration::from_secs(600);

/// Pure: the wait after `stops` drains in a row that stopped: 30 s, 60 s,
/// 120 s, ... at most 10 min.
fn backoff_delay(stops: u32) -> std::time::Duration {
    let doublings = stops.saturating_sub(1).min(16);
    BACKOFF_BASE
        .saturating_mul(1u32 << doublings)
        .min(BACKOFF_CAP)
}

/// The consumer's per-rule backoff. A rule whose drain stopped on a dead or
/// throttling destination sends nothing until its wait ends, and the wait
/// doubles with each such drain in a row. A drain in which something worked
/// ends it. Node-local and in memory: a restart starts without waits.
#[derive(Debug, Default)]
pub(crate) struct RuleBackoff {
    /// Rule → (drains in a row that stopped, no drain before this instant).
    rules: std::collections::HashMap<String, (u32, std::time::Instant)>,
}

impl RuleBackoff {
    /// Is the rule still waiting?
    fn waiting(&self, rule: &str) -> bool {
        self.rules
            .get(rule)
            .is_some_and(|(_, until)| std::time::Instant::now() < *until)
    }

    /// Fold one drain of the rule into its backoff.
    fn after_drain(&mut self, rule: &str, window: &DrainWindow) {
        if drain_must_stop(window) {
            let stops = self.rules.get(rule).map_or(0, |(n, _)| *n) + 1;
            let wait = backoff_delay(stops);
            warn!(
                "event consumer: rule '{rule}' backs off for {}s (stopped drains in a row: {stops})",
                wait.as_secs()
            );
            self.rules
                .insert(rule.to_string(), (stops, std::time::Instant::now() + wait));
        } else if window.ok > 0 {
            self.rules.remove(rule);
        }
    }
}

/// A failing key holds its rule's cursor for this many drains, then the
/// consumer gives up on it (failure row + warning) so the rule moves on. The
/// reconcile run still retries the object (poison-skip ledger).
pub(crate) const MAX_EVENT_KEY_ATTEMPTS: u32 = 5;

/// The listener-cursor row of one rule. Each rule has its own cursor, so one
/// rule that holds its events (busy lease, maintenance, a failing key) never
/// holds another rule's.
pub(crate) fn rule_listener(rule: &str) -> String {
    format!("{REPLICATION_LISTENER}:{rule}")
}

/// Pure: a rule's new cursor. Only rows past its own cursor count; the
/// first failed id stops the advance (at-least-once).
fn rule_watermark(
    rows: &[EventOutboxRecord],
    failed_ids: Option<&std::collections::BTreeSet<i64>>,
    cursor: i64,
) -> i64 {
    let empty = std::collections::BTreeSet::new();
    let start = rows.partition_point(|r| r.id <= cursor);
    contiguous_watermark(&rows[start..], failed_ids.unwrap_or(&empty), cursor)
}

/// Pure: when the catch-up walk of a rule whose destination refused events is
/// due: at once, or, for a full disk only, not before the disk retry floor
/// (`replication_make_due` keeps an earlier due time).
fn catch_up_due(now: i64, disk_only: bool) -> i64 {
    if disk_only {
        now.saturating_add(super::worker::DISK_RETRY_FLOOR_SECS)
    } else {
        now
    }
}

/// Pure: the global `replication` cursor = the slowest rule's cursor (it is
/// the read floor and the lag the jobs API shows). No enabled rule: every
/// row is handled.
fn global_watermark(rule_cursors: &BTreeMap<String, i64>, global: i64, rows_max: i64) -> i64 {
    rule_cursors
        .values()
        .copied()
        .min()
        .unwrap_or(rows_max)
        .max(global)
}

/// Load each enabled rule's cursor. A rule without a row starts at the global
/// cursor: on upgrade that is exactly where the single cursor stood, so no
/// event is skipped. Rows of rules no longer enabled are dropped (they would
/// pin the prune floor).
fn load_rule_cursors(
    dbg: &JobsDb,
    rule_names: &[&str],
    global: i64,
    now: i64,
) -> Result<BTreeMap<String, i64>, crate::config_db::ConfigDbError> {
    let mut cursors = BTreeMap::new();
    for name in rule_names {
        let listener = rule_listener(name);
        let cursor = match dbg.listener_cursor_load_full(&listener)? {
            Some(row) => row.last_event_id,
            None => {
                dbg.listener_cursor_advance(&listener, global, now)?;
                global
            }
        };
        cursors.insert(name.to_string(), cursor);
    }
    let wanted: std::collections::HashSet<String> =
        rule_names.iter().map(|n| rule_listener(n)).collect();
    for name in dbg.listener_cursor_names_with_prefix(&format!("{REPLICATION_LISTENER}:"))? {
        if !wanted.contains(&name) {
            dbg.listener_cursor_delete(&name)?;
        }
    }
    Ok(cursors)
}

#[allow(clippy::too_many_arguments)]
async fn drain_rules(
    config: &crate::config::SharedConfig,
    db: &Arc<Mutex<JobsDb>>,
    engine: &Arc<crate::deltaglider::DynEngine>,
    gate: &Arc<crate::maintenance::gate::WriteGate>,
    health: Option<&crate::coordination::BackendHealthCache>,
    backoff: &mut RuleBackoff,
    replication: &crate::config_sections::ReplicationConfig,
    lease: &(impl CoordinationLease + ?Sized),
    claims: &mut std::collections::HashMap<String, RuleClaim>,
    instance_id: &str,
    now: i64,
) {
    let mut rule_names: Vec<&str> = replication
        .rules
        .iter()
        .filter(|r| r.enabled)
        .map(|r| r.name.as_str())
        .collect();
    rule_names.sort_unstable();
    rule_names.dedup();
    let (global, mut cursors) = {
        let dbg = db.lock().await;
        let global = match dbg.listener_cursor_load_full(REPLICATION_LISTENER) {
            Ok(Some(row)) => {
                // Re-assert the cursor (MAX-upsert keeps last_event_id). NOTE:
                // updated_at only moves on a REAL advance (H65) — a zero-advance
                // tick here is intentionally a no-op for updated_at, so a consumer
                // WEDGED on a poison key ages out of the active-floor and stops
                // pinning the prune floor forever. A caught-up (idle) consumer
                // aging out is safe: it already consumed everything below its
                // cursor, and the operator purge floor still guards manual purges.
                let _ = dbg.listener_cursor_advance(REPLICATION_LISTENER, row.last_event_id, now);
                row.last_event_id
            }
            _ => 0,
        };
        match load_rule_cursors(&dbg, &rule_names, global, now) {
            Ok(c) => (global, c),
            Err(e) => {
                warn!("event consumer: failed to load rule cursors: {e}");
                return;
            }
        }
    };
    let lease_ttl = super::scheduler::lease_ttl_secs(replication);
    let mut advanced = false;

    // No enabled rule: every row is handled; the global cursor catches up.
    if rule_names.is_empty() {
        let dbg = db.lock().await;
        let rows_max = match dbg.event_outbox_since(global, DRAIN_BATCH) {
            Ok(r) => r.last().map(|r| r.id).unwrap_or(global),
            Err(e) => {
                warn!("event consumer: failed to read outbox: {e}");
                return;
            }
        };
        let next_global = global_watermark(&cursors, global, rows_max);
        if next_global > global {
            let _ = dbg.listener_cursor_advance(REPLICATION_LISTENER, next_global, now);
            drop(dbg);
            super::parity_store::bump_replication_event_version();
        }
        return;
    }

    // Each rule reads its batch from its OWN cursor. One shared read from the
    // slowest cursor let a rule held a whole batch behind (busy lease, a
    // failing key) fill every batch with rows the other rules had already
    // handled: they stalled too, one batch later.
    for rule_name in &rule_names {
        // A rule backing off, or whose source or destination backend the
        // health gate closed, sends nothing: its events wait (its cursor
        // holds), as for a maintenance job on its destination.
        if backoff.waiting(rule_name) {
            debug!("event consumer: rule '{rule_name}' backs off — its events wait");
            continue;
        }
        if let Some(health) = health {
            let rule = replication.rules.iter().find(|r| r.name == *rule_name);
            let cause = match rule {
                Some(rule) => {
                    super::backend_gate::gated_rule(health, &*config.read().await, engine, rule)
                }
                None => None,
            };
            if let Some(cause) = cause {
                debug!("event consumer: rule '{rule_name}' deferred — {cause}");
                continue;
            }
        }
        // A rule whose destination contains its source sends nothing (the
        // walk refuses it too, NEW-09): a mirrored delete could remove a
        // source object. Its events wait until the rule changes.
        if replication
            .rules
            .iter()
            .find(|r| r.name == *rule_name)
            .is_some_and(|r| {
                super::destination_covers_source(
                    engine.same_storage(&r.source.bucket, &r.destination.bucket),
                    &r.source.prefix,
                    &r.destination.prefix,
                )
            })
        {
            debug!(
                "event consumer: rule '{rule_name}' refused — its destination contains its source"
            );
            continue;
        }
        let rule_cursor = cursors.get(*rule_name).copied().unwrap_or(global);
        let rows = {
            let dbg = db.lock().await;
            match dbg.event_outbox_since(rule_cursor, DRAIN_BATCH) {
                Ok(r) => r,
                Err(e) => {
                    warn!("event consumer: failed to read outbox: {e}");
                    return;
                }
            }
        };
        if rows.is_empty() {
            continue;
        }
        // The ids whose key-action failed (the rule's cursor stops there).
        let mut failed_ids: BTreeMap<String, std::collections::BTreeSet<i64>> = BTreeMap::new();
        let groups = group_events_by_key(&rows);
        match drain_rule_rows(
            config,
            db,
            engine,
            gate,
            replication,
            lease,
            claims,
            instance_id,
            now,
            lease_ttl,
            global,
            rule_name,
            rule_cursor,
            &groups,
            &mut failed_ids,
        )
        .await
        {
            std::ops::ControlFlow::Break(()) => {
                warn!("event consumer: aborting drain, cursors held");
                break;
            }
            std::ops::ControlFlow::Continue(window) => backoff.after_drain(rule_name, &window),
        }
        // Advance the rule's cursor to its highest CONTIGUOUS handled id
        // (anything at or past its first failed id is left for next tick).
        let next = rule_watermark(&rows, failed_ids.get(*rule_name), rule_cursor);
        if next > rule_cursor {
            let dbg = db.lock().await;
            let _ = dbg.listener_cursor_advance(
                &rule_listener(rule_name),
                next,
                current_unix_seconds(),
            );
            cursors.insert(rule_name.to_string(), next);
            advanced = true;
        }
    }

    {
        let dbg = db.lock().await;
        let next_global = global_watermark(&cursors, global, global);
        if next_global > global {
            let _ = dbg.listener_cursor_advance(
                REPLICATION_LISTENER,
                next_global,
                current_unix_seconds(),
            );
            advanced = true;
        }
        debug!(
            "event consumer: global cursor {} -> {}",
            global, next_global
        );
    }
    if advanced {
        // Settle barrier: a drain that advanced a cursor handled real events.
        // Bump after the advance so a test polling the event-version can wait on
        // a drain instead of polling S3 / sleeping (event-driven writes no run).
        super::parity_store::bump_replication_event_version();
    }
}

/// What the consumer may do with one key of a rule now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyClaim {
    /// We hold the rule's lease: act on the key.
    Act,
    /// Another worker holds the rule, or the renewal failed: hold the key.
    Hold,
    /// Paused or deleted: the key counts as handled.
    Skip,
    /// The lease or state read failed: abort the drain, cursors held.
    Abort,
}

/// The rule's claim for its next key. The per-rule lease is the one the
/// scheduler, run-now and other instances take (the coordination lease
/// chosen at startup), so they and this consumer exclude each other.
#[allow(clippy::too_many_arguments)]
async fn claim_key(
    config: &crate::config::SharedConfig,
    db: &Arc<Mutex<JobsDb>>,
    lease: &(impl CoordinationLease + ?Sized),
    claims: &mut std::collections::HashMap<String, RuleClaim>,
    rule_name: &str,
    instance_id: &str,
    lease_ttl: i64,
) -> KeyClaim {
    let claim = match claims.get(rule_name) {
        Some(RuleClaim::Held { since }) => {
            // Pause/delete since the claim: stop at this key.
            let since = *since;
            match live_rule_gate(db, config, rule_name).await {
                RuleClaim::Held { .. } => RuleClaim::Held { since },
                other => {
                    let _ = lease
                        .release(Kind::Replication, rule_name, instance_id)
                        .await;
                    claims.insert(rule_name.to_string(), other);
                    other
                }
            }
        }
        Some(claim) => *claim,
        None => {
            let claim = claim_rule(lease, db, config, rule_name, instance_id, lease_ttl).await;
            claims.insert(rule_name.to_string(), claim);
            claim
        }
    };
    match claim {
        RuleClaim::Held { since } => {
            // A long drain must not outlive the lease: renew at half the
            // TTL, and stop acting for the rule if it was lost.
            let t = current_unix_seconds();
            if t - since >= lease_ttl / 2 {
                match lease
                    .renew(Kind::Replication, rule_name, instance_id, t, lease_ttl)
                    .await
                {
                    Ok(()) => {
                        claims.insert(rule_name.to_string(), RuleClaim::Held { since: t });
                    }
                    Err(e) => {
                        // Lost: nothing to release. Backend: the lease may
                        // still be ours — release it, so it does not block
                        // the rule for a whole TTL.
                        if matches!(e, crate::coordination::LeaseError::Backend(_)) {
                            let _ = lease
                                .release(Kind::Replication, rule_name, instance_id)
                                .await;
                        }
                        claims.insert(rule_name.to_string(), RuleClaim::Busy);
                        return KeyClaim::Hold;
                    }
                }
            }
            KeyClaim::Act
        }
        // Busy on another worker — leave for next tick (holds only this
        // rule's cursor).
        RuleClaim::Busy => KeyClaim::Hold,
        RuleClaim::Skip => KeyClaim::Skip,
        RuleClaim::Abort => KeyClaim::Abort,
    }
}

/// One key of a rule's batch: its net action and its highest event id.
struct KeyWork<'a> {
    bucket: &'a str,
    key: &'a str,
    rule: &'a ReplicationRule,
    action: KeyAction,
    max_id: i64,
}

/// What a rule's drain met so far: actions that worked, and backend-wide
/// failures ([`drain_must_stop`]).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DrainWindow {
    /// Actions that worked (a copy, a skip, a delete).
    pub ok: u32,
    /// Throttles, 5xx and timeouts.
    pub throttled: u32,
    /// The destination can take no object (bucket gone, access refused,
    /// a storage cap used up).
    pub dest_fatal: bool,
}

/// Throttles (or 5xx, timeouts) with nothing done that stop a rule's drain.
const DRAIN_THROTTLE_LIMIT: u32 = 3;

impl DrainWindow {
    fn record(&mut self, class: Option<CopyClass>) {
        match class {
            None => self.ok += 1,
            Some(CopyClass::DestinationFatal) => self.dest_fatal = true,
            Some(CopyClass::Throttled | CopyClass::Transient | CopyClass::Refused) => {
                self.throttled += 1
            }
            Some(_) => {}
        }
    }
}

/// Pure: must the rule's drain stop here (and the rule back off)? On the
/// first dead destination, or after [`DRAIN_THROTTLE_LIMIT`] throttles with
/// nothing done. Before, nothing stopped a drain: a dead or throttling
/// destination got the whole batch every tick, each copy a full source GET.
pub(crate) fn drain_must_stop(w: &DrainWindow) -> bool {
    w.dest_fatal || (w.ok == 0 && w.throttled >= DRAIN_THROTTLE_LIMIT)
}

/// One rule's pass over its own batch (`groups`, already past its cursor).
/// `Break` = abort the drain (a lease or state read failed): hold the
/// cursor. `Continue` carries what the drain met, for the rule's backoff.
/// Copies run key by key; the deletes run at the end, in one batch
/// ([`super::mirror_delete`]).
#[allow(clippy::too_many_arguments)]
async fn drain_rule_rows(
    config: &crate::config::SharedConfig,
    db: &Arc<Mutex<JobsDb>>,
    engine: &Arc<crate::deltaglider::DynEngine>,
    gate: &Arc<crate::maintenance::gate::WriteGate>,
    replication: &crate::config_sections::ReplicationConfig,
    lease: &(impl CoordinationLease + ?Sized),
    claims: &mut std::collections::HashMap<String, RuleClaim>,
    instance_id: &str,
    now: i64,
    lease_ttl: i64,
    global: i64,
    rule_name: &str,
    rule_cursor: i64,
    groups: &BTreeMap<(&str, &str), Vec<&EventOutboxRecord>>,
    failed_ids: &mut BTreeMap<String, std::collections::BTreeSet<i64>>,
) -> std::ops::ControlFlow<(), DrainWindow> {
    let mut work: Vec<KeyWork<'_>> = Vec::new();
    for ((bucket, key), recs) in groups {
        let (bucket, key) = (*bucket, *key);
        let matched = match_rules(&replication.rules, bucket, key);
        for rule in matched.into_iter().filter(|r| r.name == rule_name) {
            let sub: Vec<&EventOutboxRecord> = recs
                .iter()
                .copied()
                .filter(|r| r.id > rule_cursor)
                .collect();
            let kinds: Vec<&str> = sub.iter().map(|r| r.kind.as_str()).collect();
            let action = compact_key_events(&kinds);
            if action == KeyAction::Noop {
                continue;
            }
            let max_id = sub.iter().map(|r| r.id).max().unwrap_or(0);
            work.push(KeyWork {
                bucket,
                key,
                rule,
                action,
                max_id,
            });
        }
    }
    let mut window = DrainWindow::default();
    let mut deletes: Vec<&KeyWork<'_>> = Vec::new();
    // Why the destination refused this drain's keys (not a maintenance job).
    let mut refused: Option<String> = None;
    // Every refusal of this drain was a full disk.
    let mut refused_for_disk_only = true;
    for (i, w) in work.iter().enumerate() {
        if drain_must_stop(&window) {
            // The destination is dead or throttling: hold the rest of the
            // batch (and the deletes not sent yet) for a later drain.
            warn!(
                "event consumer: rule '{}' stops its drain: {} — {} keys held",
                w.rule.name,
                if window.dest_fatal {
                    "destination unusable".to_string()
                } else {
                    format!(
                        "{} throttled or failed requests, none done",
                        window.throttled
                    )
                },
                work.len() - i + deletes.len()
            );
            for w in work[i..].iter().chain(deletes.iter().copied()) {
                hold(failed_ids, w);
            }
            return std::ops::ControlFlow::Continue(window);
        }
        // The destination refuses writes. A maintenance job rewrites it in
        // place: that ends on its own, so this key's events wait (the cursor
        // does not advance past them) and replay after the job. Anything
        // else (a read-only encrypted bucket, the atomic-write check, the
        // encryption witness, a full disk) may last: the events are skipped,
        // so they never pin the cursor or the outbox (a held copy would
        // starve every later event, and the drain would read the same rows
        // again and again), and the rule is made due for a catch-up walk.
        // The walk defers each copy that needs space and keeps the deletes
        // of its directory, so it repairs what the events skipped.
        // Admitted = counted as an in-flight write of the destination until
        // the copy ends (F9), so a job's drain waits for it. A delete is
        // admitted again by its batch (`mirror_delete`).
        let write =
            match gate.admit_background(&w.rule.destination.bucket, action_write_kind(w.action)) {
                Ok(write) => write,
                Err(refusal) => {
                    if refusal.is_maintenance() {
                        debug!(
                            "event consumer: rule '{}' deferred — {}",
                            w.rule.name,
                            refusal.reason()
                        );
                        hold(failed_ids, w);
                    } else {
                        // A full disk ends when the operator frees space: its
                        // catch-up walk waits for the floor, so no walk lists
                        // both sides every minute to defer the same copies.
                        refused_for_disk_only &= refusal.is_disk();
                        refused.get_or_insert(refusal.into_reason());
                    }
                    continue;
                }
            };
        super::deferral::writes_again(&w.rule.name);
        match claim_key(
            config,
            db,
            lease,
            claims,
            &w.rule.name,
            instance_id,
            lease_ttl,
        )
        .await
        {
            KeyClaim::Act => {}
            KeyClaim::Hold => {
                hold(failed_ids, w);
                continue;
            }
            KeyClaim::Skip => continue,
            KeyClaim::Abort => return std::ops::ControlFlow::Break(()),
        }
        let outcome = match w.action {
            // Only a key inside the rule's filters is the rule's to delete on
            // the destination (the walk and Verify use the same scope). A
            // rule whose globs do not compile deletes nothing.
            KeyAction::Delete if w.rule.replicate_deletes && key_in_rule_scope(w.rule, w.key) => {
                deletes.push(w);
                continue;
            }
            // Deletes are not replicated: handled.
            KeyAction::Delete | KeyAction::Noop => Ok(()),
            KeyAction::Copy => {
                // Bounded like a walk copy (`replication.object_timeout`): an
                // admitted copy keeps the destination counted, so a job that
                // arms meanwhile defers until it ends.
                let timeout = super::scheduler::object_timeout(replication);
                apply_copy(engine, db, &write, timeout, w.rule, w.bucket, w.key).await
            }
        };
        let dbg = db.lock().await;
        // One commit for the heartbeat and the key's outcome (E6/F20).
        let saved = dbg.atomic(|dbg| {
            // Mid-drain heartbeat: a long drain (up to 500 engine copies) must
            // keep pinning the background pruner's staleness floor.
            dbg.listener_cursor_advance(REPLICATION_LISTENER, global, current_unix_seconds())?;
            settle_key(dbg, replication, w, outcome, now)
        });
        match saved {
            Ok(settled) => apply_settled(&settled, w, &mut window, failed_ids),
            Err(e) => {
                // The page rolled back: the key's outcome is not recorded,
                // so its events must wait for the next drain.
                warn!(
                    "event consumer: the outcome of {}/{} was not saved (rolled back), \
                     its events are held: {e}",
                    w.bucket, w.key
                );
                hold(failed_ids, w);
            }
        }
    }

    if let Some(why) = refused {
        super::deferral::destination_blocked(rule_name, &why);
        let dbg = db.lock().await;
        let due = catch_up_due(now, refused_for_disk_only);
        if let Err(e) = dbg
            .jobs()
            .rule_make_due(RuleKind::Replication, rule_name, due)
        {
            warn!("event consumer: rule '{rule_name}' not made due for its catch-up: {e}");
        }
    }
    if deletes.is_empty() {
        return std::ops::ControlFlow::Continue(window);
    }
    // The claim once more before the batch (a pause, a lost lease).
    match claim_key(config, db, lease, claims, rule_name, instance_id, lease_ttl).await {
        KeyClaim::Act => {}
        KeyClaim::Hold => {
            for w in &deletes {
                hold(failed_ids, w);
            }
            return std::ops::ControlFlow::Continue(window);
        }
        KeyClaim::Skip => return std::ops::ControlFlow::Continue(window),
        KeyClaim::Abort => return std::ops::ControlFlow::Break(()),
    }
    let mut items = Vec::with_capacity(deletes.len());
    let mut batched: Vec<&KeyWork<'_>> = Vec::with_capacity(deletes.len());
    let mut unmappable = Vec::new();
    for w in deletes {
        match rewrite_key(&w.rule.source.prefix, &w.rule.destination.prefix, w.key) {
            Ok(dest_key) => {
                items.push(super::mirror_delete::MirrorDelete {
                    src_key: w.key.to_string(),
                    dest_key,
                });
                batched.push(w);
            }
            Err(e) => unmappable.push((w, e.to_string())),
        }
    }
    // Every key of the batch is of this rule, so one source and one
    // destination bucket.
    let rule = batched.first().map(|w| w.rule);
    let outcomes = match rule {
        Some(rule) => {
            super::mirror_delete::delete_mirrored(
                engine,
                Some(gate),
                &rule.source.bucket,
                &rule.destination.bucket,
                &items,
            )
            .await
        }
        None => Vec::new(),
    };
    let dbg = db.lock().await;
    // The whole delete batch settles in ONE commit (see `settle_delete_batch`).
    let page: Vec<&KeyWork<'_>> = unmappable
        .iter()
        .map(|(w, _)| *w)
        .chain(batched.iter().copied())
        .collect();
    match settle_delete_batch(
        &dbg,
        replication,
        global,
        now,
        unmappable,
        batched.into_iter().zip(outcomes),
    ) {
        Ok(settled) => {
            for (w, s) in settled {
                apply_settled(&s, w, &mut window, failed_ids);
            }
        }
        Err(e) => {
            // The whole batch rolled back: every key of it waits.
            warn!(
                "event consumer: the outcome of a delete batch of {} keys was not saved \
                 (rolled back), its events are held: {e}",
                page.len()
            );
            for w in page {
                hold(failed_ids, w);
            }
        }
    }
    std::ops::ControlFlow::Continue(window)
}

/// The whole delete batch settles in ONE commit (E6/F20): the cursor, and
/// every key's failure row or cleared ledger row. Any write error rolls the
/// batch back and is returned; the caller then holds every key of the batch.
/// What a key changes in memory is returned, not applied: it applies after
/// the commit ([`apply_settled`]).
fn settle_delete_batch<'a, 'k: 'a>(
    dbg: &JobsDb,
    replication: &crate::config_sections::ReplicationConfig,
    global: i64,
    now: i64,
    unmappable: Vec<(&'a KeyWork<'k>, String)>,
    outcomes: impl IntoIterator<Item = (&'a KeyWork<'k>, super::mirror_delete::MirrorOutcome)>,
) -> Result<Vec<(&'a KeyWork<'k>, Settled)>, crate::config_db::ConfigDbError> {
    dbg.atomic(|dbg| {
        let mut settled = Vec::new();
        dbg.listener_cursor_advance(REPLICATION_LISTENER, global, current_unix_seconds())?;
        for (w, msg) in unmappable {
            let err: Box<dyn std::error::Error + Send + Sync> = msg.into();
            settled.push((w, settle_key(dbg, replication, w, Err(err), now)?));
        }
        for (w, outcome) in outcomes {
            use super::mirror_delete::MirrorOutcome;
            let result: Result<(), Box<dyn std::error::Error + Send + Sync>> = match outcome {
                // The gate refused the batch once it was counted: the key's
                // events wait, no failure is recorded (owner decision, F9).
                MirrorOutcome::Deferred(why) => {
                    debug!(
                        "event consumer: rule '{}' delete deferred — {}",
                        w.rule.name,
                        why.reason()
                    );
                    settled.push((
                        w,
                        Settled {
                            hold: true,
                            ..Settled::default()
                        },
                    ));
                    continue;
                }
                // Deleted, already gone, or the source holds the key again (the
                // copy path re-syncs it).
                MirrorOutcome::Deleted { .. } | MirrorOutcome::SourceBack => Ok(()),
                MirrorOutcome::Failed(f) if f.key_unusable => {
                    Err(Box::new(PermanentKeyError(f.message)))
                }
                MirrorOutcome::Failed(f) => Err(Box::new(crate::transfer::CopyError::new(
                    f.class, f.message,
                ))),
            };
            settled.push((w, settle_key(dbg, replication, w, result, now)?));
        }
        Ok(settled)
    })
}

/// A held key keeps its events: the rule's cursor stops before its id.
fn hold(failed_ids: &mut BTreeMap<String, std::collections::BTreeSet<i64>>, w: &KeyWork<'_>) {
    failed_ids
        .entry(w.rule.name.clone())
        .or_default()
        .insert(w.max_id);
}

/// What one key's outcome changes in memory. [`settle_key`] returns it and
/// [`apply_settled`] applies it after the page committed: a page that rolled
/// back must not move the counters of the drain.
#[derive(Debug, Default, PartialEq, Eq)]
struct Settled {
    /// The drain window records this outcome (`Some(None)`: it worked).
    record: Option<Option<CopyClass>>,
    /// The activity counter notes it (`true`: it worked).
    note: Option<bool>,
    /// The key's events wait for the next drain.
    hold: bool,
}

/// Apply what a committed page decided for key `w`.
fn apply_settled(
    s: &Settled,
    w: &KeyWork<'_>,
    window: &mut DrainWindow,
    failed_ids: &mut BTreeMap<String, std::collections::BTreeSet<i64>>,
) {
    if let Some(class) = s.record {
        window.record(class);
    }
    if let Some(ok) = s.note {
        note_event_activity(&w.rule.name, w.action, ok, current_unix_seconds());
    }
    if s.hold {
        hold(failed_ids, w);
    }
}

/// Record one key's outcome: clear or record its failure, and say whether
/// its events must wait (unless the failure is about the key and its
/// attempts are used up).
///
/// It runs inside a page transaction ([`JobsDb::atomic`]). Every write
/// error is returned: the caller's `?` then rolls the whole page back, and
/// the caller holds the keys of the page. It changes nothing in memory.
fn settle_key(
    dbg: &JobsDb,
    replication: &crate::config_sections::ReplicationConfig,
    w: &KeyWork<'_>,
    outcome: Result<(), Box<dyn std::error::Error + Send + Sync>>,
    now: i64,
) -> Result<Settled, crate::config_db::ConfigDbError> {
    let (rule, bucket, key) = (w.rule, w.bucket, w.key);
    let err = match outcome {
        Ok(()) => {
            dbg.replication_clear_object_failure(&rule.name, key)?;
            return Ok(Settled {
                record: Some(None),
                // A copy notes itself in `apply_copy` (only a real copy counts).
                note: (w.action == KeyAction::Delete && rule.replicate_deletes).then_some(true),
                hold: false,
            });
        }
        Err(err) => err,
    };
    let class = failure_class(err.as_ref());
    // A maintenance job armed the destination: the event is held, and no
    // failure, ledger entry or activity count is made for it.
    if class == CopyClass::Cut {
        info!(
            "event consumer: rule '{}' {:?} {}/{} cut by a maintenance job; held",
            rule.name, w.action, bucket, key
        );
        return Ok(Settled {
            record: Some(Some(class)),
            note: None,
            hold: true,
        });
    }
    warn!(
        "event consumer: rule '{}' {:?} {}/{} failed: {}",
        rule.name, w.action, bucket, key, err
    );
    // The failure ring has a foreign key to the state row; a rule the
    // scheduler never ran has none yet.
    dbg.jobs()
        .rule_ensure(RuleKind::Replication, &rule.name, now)?;
    // One row per key: the consumer retries a held key on every drain, and a
    // row per attempt pushed every other failure out of the ring.
    let dest_key = rewrite_key(&rule.source.prefix, &rule.destination.prefix, key)
        .unwrap_or_else(|_| key.to_string());
    let record = |msg: &str| {
        dbg.jobs().rule_record_event_failure(
            RuleKind::Replication,
            &rule.name,
            FailureInsert {
                run_id: None,
                at: now,
                object_key: key,
                detail: Some(&dest_key),
                error: &format!("event-driven {}: {msg}", event_action_word(w.action)),
            },
            replication.max_failures_retained,
        )
    };
    let failed = |hold: bool| Settled {
        record: Some(Some(class)),
        note: Some(false),
        hold,
    };
    // A permanent key error is recorded and counts as handled: holding it
    // would stall the rule, forever.
    if err.downcast_ref::<PermanentKeyError>().is_some() {
        record(&err.to_string())?;
        return Ok(failed(false));
    }
    // A destination-wide or transient failure (bucket gone, quota,
    // throttle, 5xx, timeout) is not about THIS key: it never counts toward
    // giving up, or a short outage gave up on every key and dropped its
    // events.
    if !failure_counts_toward_give_up(class) {
        record(&err.to_string())?;
        return Ok(failed(true));
    }
    let attempts = dbg.replication_record_object_failure(&rule.name, key, &err.to_string(), now)?;
    if key_attempts_exhausted(attempts) {
        warn!(
            "event consumer: rule '{}' gives up on {}/{} after {} failed \
             attempts; the reconcile run retries it",
            rule.name, bucket, key, attempts
        );
        record(&format!(
            "{err} (gave up after {attempts} attempts; the next reconcile run \
             retries the object)"
        ))?;
        Ok(failed(false))
    } else {
        record(&err.to_string())?;
        Ok(failed(true))
    }
}

/// The verb of an event action in a failure message.
fn event_action_word(action: KeyAction) -> &'static str {
    match action {
        KeyAction::Copy => "copy",
        KeyAction::Delete => "delete",
        KeyAction::Noop => "event",
    }
}

/// What the event-driven path did for one rule since the proxy started. The
/// Jobs screen shows it on the rule's row: events apply between runs, so
/// without it a copy made by an event changed nothing an operator could see.
/// In memory and node-local, like the live walk progress.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct EventActivity {
    /// When an event of the rule last copied or deleted an object (unix s).
    pub last_applied_at: Option<i64>,
    /// Objects the events copied / deleted, since the proxy started.
    pub copied: u64,
    pub deleted: u64,
    /// Event actions that failed, since the proxy started.
    pub failed: u64,
    pub last_failed_at: Option<i64>,
}

static EVENT_ACTIVITY: std::sync::LazyLock<
    parking_lot::Mutex<std::collections::HashMap<String, EventActivity>>,
> = std::sync::LazyLock::new(Default::default);

/// The event activity of a rule, for the jobs API.
pub fn event_activity(rule: &str) -> Option<EventActivity> {
    EVENT_ACTIVITY.lock().get(rule).cloned()
}

fn note_event_activity(rule: &str, action: KeyAction, ok: bool, now: i64) {
    let mut map = EVENT_ACTIVITY.lock();
    let a = map.entry(rule.to_string()).or_default();
    fold_event_activity(a, action, ok, now);
}

/// PURE: fold one settled event action into a rule's activity. A no-op
/// action (a delete the rule does not mirror) is no activity.
fn fold_event_activity(a: &mut EventActivity, action: KeyAction, ok: bool, now: i64) {
    match (ok, action) {
        (false, _) => {
            a.failed += 1;
            a.last_failed_at = Some(now);
        }
        (true, KeyAction::Copy) => {
            a.copied += 1;
            a.last_applied_at = Some(now);
        }
        (true, KeyAction::Delete) => {
            a.deleted += 1;
            a.last_applied_at = Some(now);
        }
        (true, KeyAction::Noop) => {}
    }
}

/// The class of a key's failure: a copy carries its own, an
/// engine error (HEAD, delete) is classed by its variant, anything else
/// (a bad rule glob, a key the rewrite refuses) is about this key.
fn failure_class(err: &(dyn std::error::Error + Send + Sync + 'static)) -> CopyClass {
    if let Some(e) = err.downcast_ref::<crate::transfer::CopyError>() {
        e.class
    } else if let Some(e) = err.downcast_ref::<crate::deltaglider::EngineError>() {
        CopyClass::of_engine(e)
    } else {
        CopyClass::Permanent
    }
}

/// Pure: may this failure count toward giving up on the key? Only a
/// key-specific fault may. Destination-wide and transient faults hold the
/// key until they clear.
fn failure_counts_toward_give_up(class: CopyClass) -> bool {
    class == CopyClass::Permanent
}

/// Pure: has a key used up its attempts?
fn key_attempts_exhausted(consecutive_failures: u32) -> bool {
    consecutive_failures >= MAX_EVENT_KEY_ATTEMPTS
}

/// Whether the rule selects `key` (a source key).
fn key_in_rule_scope(rule: &ReplicationRule, key: &str) -> bool {
    rule_selector(rule).is_ok_and(|s| s.selects_key(key))
}

/// Apply a Copy action for one (rule, key): the planner + a destination
/// HEAD decide whether it actually copies (idempotency lives here, shared
/// with reconcile).
async fn apply_copy(
    engine: &Arc<crate::deltaglider::DynEngine>,
    db: &Arc<Mutex<JobsDb>>,
    admitted: &crate::maintenance::gate::Admitted,
    object_timeout: Option<std::time::Duration>,
    rule: &ReplicationRule,
    bucket: &str,
    key: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let dest_key = rewrite_key(&rule.source.prefix, &rule.destination.prefix, key)?;
    // Source may have been deleted after the event landed — HEAD it.
    let src_meta = match engine.head(bucket, key).await {
        Ok(m) => m,
        Err(crate::deltaglider::EngineError::NotFound(_)) => {
            // Source gone — nothing to copy; reconcile/the delete event
            // will handle removal. Treat as handled.
            return Ok(());
        }
        Err(e) => return Err(classify_engine_error(e)),
    };
    // Only NotFound is "absent". A HEAD that failed (a throttle, a 5xx, a
    // timeout) says nothing: copying on it sent a full copy to a failing
    // destination. The key holds; an invalid key is about the key.
    // The same read is the usage-counter prior of the copy below, so the
    // copy does not HEAD the destination again.
    let (dest_meta, dest_prior) = engine
        .head_with_counter_prior(&rule.destination.bucket, &dest_key)
        .await
        .map_err(classify_engine_error)?;
    let selector = rule_selector(rule)?;
    let decision = should_replicate(
        key,
        &src_meta,
        dest_meta.as_ref(),
        rule.conflict,
        rule.strict_content_diff,
        &selector,
    );
    match decision {
        // `should_replicate` echoes the SOURCE key in `dest_key` (it never
        // rewrites), so we always use the prefix-rewritten `dest_key`
        // computed above — same as the reconcile worker.
        Decision::Copy { .. } => {
            let transfer = ObjectTransferRequest {
                source_bucket: &rule.source.bucket,
                source_key: key,
                destination_bucket: &rule.destination.bucket,
                destination_key: &dest_key,
                provenance: Some(TransferProvenance {
                    metadata_key: REPLICATION_RULE_METADATA_KEY,
                    metadata_value: &rule.name,
                }),
                strip_user_metadata_keys: &[],
                operation: "replication-event",
                upload_concurrency: None,
                keep_created_at: true,
                commit_count: &crate::maintenance::gate::BY_ADMISSION,
                origin: crate::types::WriteOrigin::Job,
                permit: admitted,
            };
            // The copy starts from the HEAD above: no second source HEAD.
            let outcome = crate::transfer::admitted::copy_known(
                object_timeout,
                engine,
                transfer,
                Some(&src_meta),
                Some(&dest_prior),
            )
            .await?;
            // Emit ReplicationObjectCopied so the chain is observable
            // (mirrors the reconcile worker).
            emit_replication_copied(db, rule, key, &dest_key, outcome.content_length()).await;
            note_event_activity(&rule.name, KeyAction::Copy, true, current_unix_seconds());
            Ok(())
        }
        Decision::Skip { .. } => Ok(()),
    }
}

/// Append a `ReplicationObjectCopied` event (best-effort) so the replication
/// chain is observable downstream, identical to the reconcile worker.
async fn emit_replication_copied(
    db: &Arc<Mutex<JobsDb>>,
    rule: &ReplicationRule,
    source_key: &str,
    dest_key: &str,
    content_length: u64,
) {
    if !crate::event_outbox::outbox_has_readers(db) {
        return;
    }
    let dbg = db.lock().await;
    let _ = dbg.event_outbox_insert(&NewEvent::new(
        EventKind::ReplicationObjectCopied,
        rule.destination.bucket.as_str(),
        dest_key,
        EventSource::Replication,
        current_unix_seconds(),
        serde_json::json!({
            "rule_name": &rule.name,
            "source_bucket": &rule.source.bucket,
            "source_key": source_key,
            "destination_bucket": &rule.destination.bucket,
            "destination_key": dest_key,
            "content_length": content_length,
            "trigger": "event",
        }),
    ));
}

#[cfg(test)]
mod rule_gate_tests {
    use super::*;
    use crate::config_db::job_store::RuleState as ReplicationState;

    fn state(paused: bool) -> ReplicationState {
        ReplicationState {
            name: "r".into(),
            paused,
            next_due_at: 0,
            objects_lifetime: 0,
            bytes_lifetime: 0,
            lease_owner: None,
            lease_expires_at: None,
            last_status: None,
            last_run_at: None,
            cursor: None,
            cursor_scope: None,
        }
    }

    /// The rule row shows what events did between runs: a copy and a mirror
    /// delete count and move the "last applied" time; a failure counts apart;
    /// a no-op is no activity.
    #[test]
    fn event_activity_folds_each_outcome() {
        let mut a = EventActivity::default();
        fold_event_activity(&mut a, KeyAction::Noop, true, 5);
        assert_eq!(a, EventActivity::default());
        fold_event_activity(&mut a, KeyAction::Copy, true, 10);
        fold_event_activity(&mut a, KeyAction::Delete, true, 20);
        fold_event_activity(&mut a, KeyAction::Copy, false, 30);
        assert_eq!(
            a,
            EventActivity {
                last_applied_at: Some(20),
                copied: 1,
                deleted: 1,
                failed: 1,
                last_failed_at: Some(30),
            }
        );
    }

    #[test]
    fn rule_gate_truth_table() {
        assert_eq!(rule_gate::<()>(&Ok(Some(state(false)))), RuleGate::Proceed);
        assert_eq!(rule_gate::<()>(&Ok(None)), RuleGate::Proceed);
        assert_eq!(
            rule_gate::<()>(&Ok(Some(state(true)))),
            RuleGate::SkipPaused
        );
        assert_eq!(rule_gate::<&str>(&Err("db locked")), RuleGate::AbortDrain);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config_sections::{BucketPrefix, ConflictPolicy, ReplicationRule};

    fn rule(name: &str, src_bucket: &str, src_prefix: &str, enabled: bool) -> ReplicationRule {
        ReplicationRule {
            name: name.to_string(),
            enabled,
            source: BucketPrefix {
                bucket: src_bucket.to_string(),
                prefix: src_prefix.to_string(),
            },
            destination: BucketPrefix {
                bucket: "dest".to_string(),
                prefix: String::new(),
            },
            interval: "24h".to_string(),
            batch_size: 100,
            replicate_deletes: false,
            conflict: ConflictPolicy::default(),
            strict_content_diff: false,
            include_globs: Vec::new(),
            exclude_globs: Vec::new(),
        }
    }

    /// The delete batch of the real drain loop (`settle_delete_batch`)
    /// settles a page of failures in ONE commit, however many keys it has:
    /// the cursor, the ledger rows and the failure rows together.
    #[test]
    fn a_batch_of_failed_deletes_settles_in_one_commit() {
        let db = JobsDb::in_memory("event-consumer-batch-test-key-0123456789a").unwrap();
        let replication = crate::config_sections::ReplicationConfig::default();
        let rule = rule("r", "src", "", true);
        let keys: Vec<String> = (0..50).map(|i| format!("k{i}")).collect();
        let work: Vec<KeyWork<'_>> = keys
            .iter()
            .enumerate()
            .map(|(i, key)| KeyWork {
                bucket: "src",
                key,
                rule: &rule,
                action: KeyAction::Delete,
                max_id: i as i64,
            })
            .collect();
        let unmappable = work.iter().map(|w| (w, "no".to_string())).collect();
        let commits = db.count_commits();
        let settled =
            settle_delete_batch(&db, &replication, 50, 100, unmappable, Vec::new()).unwrap();
        assert_eq!(settled.len(), 50);
        assert_eq!(commits.get(), 1, "50 failed keys, one commit");
        assert_eq!(db.listener_cursor_load(REPLICATION_LISTENER).unwrap(), 50);
    }

    // ── compact_key_events ──────────────────────────────────────────────────
    #[test]
    fn compact_empty_is_noop() {
        assert_eq!(compact_key_events(&[]), KeyAction::Noop);
    }

    #[test]
    fn compact_single_create_is_copy() {
        assert_eq!(compact_key_events(&["ObjectCreated"]), KeyAction::Copy);
    }

    #[test]
    fn compact_create_then_modify_is_copy() {
        // create + overwrite (another create) → net present → one Copy.
        assert_eq!(
            compact_key_events(&["ObjectCreated", "ObjectCreated"]),
            KeyAction::Copy
        );
    }

    #[test]
    fn compact_create_modify_delete_is_delete() {
        // create + modify + delete within the window → net absent → Delete.
        assert_eq!(
            compact_key_events(&["ObjectCreated", "ObjectCreated", "ObjectDeleted"]),
            KeyAction::Delete
        );
    }

    #[test]
    fn compact_delete_after_create_is_delete() {
        assert_eq!(
            compact_key_events(&["ObjectCreated", "ObjectDeleted"]),
            KeyAction::Delete
        );
    }

    #[test]
    fn compact_recreate_after_delete_is_copy() {
        // delete then re-create → final present → Copy.
        assert_eq!(
            compact_key_events(&["ObjectDeleted", "ObjectCreated"]),
            KeyAction::Copy
        );
    }

    #[test]
    fn compact_lifecycle_kinds() {
        assert_eq!(compact_key_events(&["LifecycleExpired"]), KeyAction::Delete);
        assert_eq!(
            compact_key_events(&["LifecycleTransitioned"]),
            KeyAction::Copy
        );
    }

    #[test]
    fn compact_unknown_terminal_kind_is_noop() {
        assert_eq!(compact_key_events(&["SomethingElse"]), KeyAction::Noop);
        // ...but a recognized kind AFTER an unknown one still decides.
        assert_eq!(
            compact_key_events(&["SomethingElse", "ObjectDeleted"]),
            KeyAction::Delete
        );
    }

    // ── group_events_by_key ────────────────────────────────────────────────
    fn rec(id: i64, bucket: &str, key: &str, kind: &str) -> EventOutboxRecord {
        EventOutboxRecord {
            id,
            kind: kind.to_string(),
            bucket: bucket.to_string(),
            key: key.to_string(),
            source: "s3_api".to_string(),
            occurred_at: 0,
            payload: serde_json::json!({}),
            status: "pending".to_string(),
            attempts: 0,
            next_attempt_at: None,
            claimed_by: None,
            claimed_at: None,
            delivered_at: None,
            last_error: None,
            created_at: 0,
        }
    }

    #[test]
    fn group_preserves_id_order_within_key() {
        let recs = vec![
            rec(1, "b", "k1", "ObjectCreated"),
            rec(2, "b", "k2", "ObjectCreated"),
            rec(3, "b", "k1", "ObjectDeleted"),
        ];
        let groups = group_events_by_key(&recs);
        let k1 = groups.get(&("b", "k1")).unwrap();
        assert_eq!(
            k1.iter().map(|r| r.kind.as_str()).collect::<Vec<_>>(),
            vec!["ObjectCreated", "ObjectDeleted"]
        );
        // and that group compacts to Delete.
        let kinds: Vec<&str> = k1.iter().map(|r| r.kind.as_str()).collect();
        assert_eq!(compact_key_events(&kinds), KeyAction::Delete);
        assert_eq!(groups.get(&("b", "k2")).unwrap().len(), 1);
    }

    // ── match_rules ─────────────────────────────────────────────────────────
    #[test]
    fn match_rules_by_bucket_and_prefix() {
        let rules = vec![
            rule("builds", "beshu", "ror/builds/", true),
            rule("e2e", "beshu", "ror/e2e_reports/", true),
            rule("other-bucket", "scratch", "", true),
            rule("disabled", "beshu", "ror/builds/", false),
        ];
        // A builds key → only the builds rule (disabled one excluded).
        let m = match_rules(&rules, "beshu", "ror/builds/1.0/x.zip");
        assert_eq!(
            m.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            vec!["builds"]
        );
        // Wrong bucket → nothing.
        assert!(match_rules(&rules, "beshu", "private/x").is_empty());
        // A whole-bucket rule matches any key in its bucket.
        assert_eq!(
            match_rules(&rules, "scratch", "anything/deep/x")
                .iter()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>(),
            vec!["other-bucket"]
        );
    }

    #[test]
    fn match_rules_prefix_boundary_not_substring() {
        let rules = vec![rule("libs", "beshu", "ror/libs/", true)];
        // `ror/libs-internal/` must NOT match the `ror/libs/` prefix (boundary).
        assert!(match_rules(&rules, "beshu", "ror/libs-internal/x").is_empty());
        assert!(!match_rules(&rules, "beshu", "ror/libs/x").is_empty());
    }

    #[test]
    fn match_rules_skips_internal_keys() {
        let rules = vec![rule("all", "beshu", "", true)];
        assert!(match_rules(&rules, "beshu", "ror/.dg/reference.bin").is_empty());
        assert!(match_rules(&rules, "beshu", "x/").is_empty()); // dir marker
        assert!(!match_rules(&rules, "beshu", "ror/real.zip").is_empty());
    }

    #[test]
    fn match_rules_multi_rule_fanout() {
        let rules = vec![
            rule("a", "beshu", "ror/", true),
            rule("b", "beshu", "ror/builds/", true),
        ];
        // A builds key is under BOTH ror/ and ror/builds/ → matches both.
        let m = match_rules(&rules, "beshu", "ror/builds/x");
        assert_eq!(m.len(), 2);
    }

    // ── EventKind ↔ liveness coupling ───────────────────────────────────────
    // GUARD: compaction matches raw `EventKind::as_str` strings, but the
    // classification flows through the EXHAUSTIVE `liveness_of_kind` match over
    // `EventKind` — so adding a variant fails to compile there until classified
    // (no silent Noop drop). This test additionally pins every variant to its
    // expected liveness so a string rename has to update both sides.
    #[test]
    fn liveness_of_kind_is_total_and_classifies_every_variant() {
        use EventKind::*;
        // Every known kind must produce a liveness verdict (never `None`); a new
        // variant without an arm here won't compile.
        for kind in [
            ObjectCreated,
            ObjectDeleted,
            ObjectCopied,
            ReplicationObjectCopied,
            LifecycleExpired,
            LifecycleTransitioned,
        ] {
            assert!(
                liveness_of_kind(kind).is_some(),
                "EventKind::{kind:?} has no liveness classification"
            );
            // The string round-trips through parse_event_kind too.
            assert_eq!(parse_event_kind(kind.as_str()), Some(kind));
        }
        // An unrecognized string is None (treated as Noop downstream).
        assert_eq!(parse_event_kind("TotallyMadeUp"), None);
    }

    #[test]
    fn every_event_kind_has_a_liveness_classification() {
        use EventKind::*;
        let cases = [
            (ObjectCreated, KeyAction::Copy),
            (ObjectCopied, KeyAction::Copy),
            (ReplicationObjectCopied, KeyAction::Copy),
            (LifecycleTransitioned, KeyAction::Copy),
            (ObjectDeleted, KeyAction::Delete),
            (LifecycleExpired, KeyAction::Delete),
        ];
        for (kind, expected) in cases {
            let s = kind.as_str();
            assert_eq!(
                compact_key_events(&[s]),
                expected,
                "EventKind::{kind:?} ({s:?}) is no longer classified as {expected:?} — \
                 update is_present_producing/is_absent_producing to match as_str"
            );
            // And it must be classified by EXACTLY one of the two predicates.
            assert_ne!(
                is_present_producing(s),
                is_absent_producing(s),
                "EventKind::{kind:?} must be present XOR absent producing"
            );
        }
    }

    // ── owned_by_rule (delete-safety lynchpin) ──────────────────────────────
    fn meta_with_marker(value: Option<&str>) -> crate::types::FileMetadata {
        let mut m = crate::types::FileMetadata::fallback(
            "k".to_string(),
            0,
            String::new(),
            chrono::Utc::now(),
            None,
            crate::types::StorageInfo::Passthrough,
        );
        if let Some(v) = value {
            m.user_metadata
                .insert(REPLICATION_RULE_METADATA_KEY.to_string(), v.to_string());
        }
        m
    }

    #[test]
    fn owned_by_rule_truth_table() {
        // marker present and matches the rule → ours.
        assert!(owned_by_rule(&meta_with_marker(Some("builds")), "builds"));
        // marker present but a DIFFERENT rule → not ours (never delete).
        assert!(!owned_by_rule(&meta_with_marker(Some("e2e")), "builds"));
        // no marker at all (foreign / pre-existing object) → not ours.
        assert!(!owned_by_rule(&meta_with_marker(None), "builds"));
        // empty marker value never matches a real rule name.
        assert!(!owned_by_rule(&meta_with_marker(Some("")), "builds"));
    }

    // ── contiguous_watermark ────────────────────────────────────────────────
    fn rec_id(id: i64) -> EventOutboxRecord {
        rec(id, "b", "k", "ObjectCreated")
    }

    #[test]
    fn watermark_advances_to_last_when_nothing_failed() {
        let rows = vec![rec_id(3), rec_id(5), rec_id(8)];
        let failed = std::collections::BTreeSet::new();
        assert_eq!(contiguous_watermark(&rows, &failed, 0), 8);
    }

    #[test]
    fn watermark_stops_before_first_failed_id() {
        let rows = vec![rec_id(3), rec_id(5), rec_id(8)];
        let failed: std::collections::BTreeSet<i64> = [5].into_iter().collect();
        // Advances to 3 (the last good id BEFORE the failed 5); 8 is held back
        // even though it succeeded — at-least-once, retried next tick.
        assert_eq!(contiguous_watermark(&rows, &failed, 0), 3);
    }

    #[test]
    fn watermark_holds_cursor_when_first_row_failed() {
        let rows = vec![rec_id(3), rec_id(5)];
        let failed: std::collections::BTreeSet<i64> = [3].into_iter().collect();
        assert_eq!(contiguous_watermark(&rows, &failed, 2), 2);
    }

    #[test]
    fn watermark_empty_rows_returns_cursor() {
        let rows: Vec<EventOutboxRecord> = vec![];
        let failed = std::collections::BTreeSet::new();
        assert_eq!(contiguous_watermark(&rows, &failed, 7), 7);
    }
}

#[cfg(test)]
mod classify_tests {
    use super::*;
    use crate::deltaglider::EngineError;

    /// Keys a destination can never accept are permanent (the cursor moves
    /// on); everything else is retried.
    #[test]
    fn invalid_keys_are_permanent_other_errors_are_not() {
        let permanent = |e: EngineError| classify_engine_error(e).is::<PermanentKeyError>();
        assert!(permanent(EngineError::InvalidArgument("x".into())));
        assert!(permanent(EngineError::Storage(
            crate::storage::StorageError::InvalidKey("x".into())
        )));
        assert!(!permanent(EngineError::Storage(
            crate::storage::StorageError::Other("x".into())
        )));
        assert!(!permanent(EngineError::NotFound("k".into())));
    }
}

#[cfg(test)]
mod claim_rule_tests {
    use super::*;
    use crate::config::Config;
    use std::sync::Mutex as StdMutex;

    /// A lease another worker already holds for rule "r"; records releases.
    struct HeldElsewhere {
        released: StdMutex<Vec<String>>,
    }

    impl CoordinationLease for HeldElsewhere {
        async fn try_acquire(
            &self,
            _: Kind,
            rule: &str,
            _: &str,
            _: i64,
            _: i64,
        ) -> Result<bool, crate::coordination::LeaseError> {
            Ok(rule != "r")
        }
        async fn renew(
            &self,
            _: Kind,
            _: &str,
            _: &str,
            _: i64,
            _: i64,
        ) -> Result<(), crate::coordination::LeaseError> {
            Err(crate::coordination::LeaseError::Lost)
        }
        async fn release(
            &self,
            _: Kind,
            rule: &str,
            _: &str,
        ) -> Result<(), crate::coordination::LeaseError> {
            self.released.lock().unwrap().push(rule.to_string());
            Ok(())
        }
        async fn is_held(
            &self,
            _: Kind,
            rule: &str,
            _: i64,
        ) -> Result<bool, crate::coordination::LeaseError> {
            Ok(rule == "r")
        }
    }

    fn setup(rules: &[&str]) -> (Arc<Mutex<JobsDb>>, crate::config::SharedConfig) {
        let db = Arc::new(Mutex::new(JobsDb::in_memory("testpass").unwrap()));
        let mut cfg = Config::default();
        cfg.replication.rules = rules.iter().map(|n| tests_rule(n)).collect();
        (db, Arc::new(tokio::sync::RwLock::new(cfg)))
    }

    fn tests_rule(name: &str) -> ReplicationRule {
        serde_yaml::from_str(&format!(
            "name: {name}\nsource: {{bucket: src}}\ndestination: {{bucket: dest}}\n"
        ))
        .unwrap()
    }

    /// The consumer defers (holds the rule's events) when the coordination
    /// lease — the one the scheduler takes — is held by another worker.
    #[tokio::test]
    async fn consumer_defers_to_the_coordination_lease_holder() {
        let (db, config) = setup(&["r"]);
        let lease = HeldElsewhere {
            released: StdMutex::new(Vec::new()),
        };
        let claim = claim_rule(&lease, &db, &config, "r", "consumer", 60).await;
        assert_eq!(claim, RuleClaim::Busy);
        assert!(
            lease.released.lock().unwrap().is_empty(),
            "released a lease it never held"
        );
    }

    #[tokio::test]
    async fn claim_is_held_for_a_live_rule_and_released_for_paused_or_deleted() {
        let (db, config) = setup(&["live", "paused"]);
        db.lock()
            .await
            .jobs()
            .rule_ensure(RuleKind::Replication, "paused", 0)
            .unwrap();
        db.lock()
            .await
            .jobs()
            .rule_set_paused(RuleKind::Replication, "paused", true)
            .unwrap();
        let lease = crate::coordination::LocalLease::new(db.clone());

        let claim = claim_rule(&lease, &db, &config, "live", "c", 60).await;
        assert!(matches!(claim, RuleClaim::Held { .. }), "{claim:?}");
        // Held: a rival cannot take it.
        assert!(!lease
            .try_acquire(Kind::Replication, "live", "rival", 110, 60)
            .await
            .unwrap());

        for name in ["paused", "deleted"] {
            let claim = claim_rule(&lease, &db, &config, name, "c", 60).await;
            assert_eq!(claim, RuleClaim::Skip, "{name}");
            // Released: a rival can take it at once.
            assert!(
                lease
                    .try_acquire(Kind::Replication, name, "rival", 101, 60)
                    .await
                    .unwrap(),
                "{name}: lease left held"
            );
        }
    }
}

#[cfg(test)]
mod seed_tests {
    use super::*;

    fn put_event(db: &JobsDb, key: &str) -> i64 {
        db.event_outbox_insert(&NewEvent::new(
            EventKind::ObjectCreated,
            "b",
            key,
            EventSource::S3Api,
            1,
            serde_json::json!({}),
        ))
        .unwrap()
    }

    /// The seed runs on every enabled tick. With an empty outbox it wrote no
    /// cursor row, so the next tick took the first live event for history,
    /// seeded past it, and that event was never replicated.
    #[tokio::test]
    async fn seed_does_not_swallow_the_first_live_event() {
        let db = Arc::new(Mutex::new(JobsDb::in_memory("pw").unwrap()));
        seed_cursor_if_absent(&db).await; // first enabled tick, empty outbox
        let first = put_event(&*db.lock().await, "k1");
        seed_cursor_if_absent(&db).await; // next tick, before any drain
        let cursor = db
            .lock()
            .await
            .listener_cursor_load(REPLICATION_LISTENER)
            .unwrap();
        assert!(
            cursor < first,
            "event {first} was seeded past (cursor {cursor})"
        );
    }

    /// History from before the enable is still skipped once.
    #[tokio::test]
    async fn seed_skips_history_once() {
        let db = Arc::new(Mutex::new(JobsDb::in_memory("pw").unwrap()));
        let old = put_event(&*db.lock().await, "old");
        seed_cursor_if_absent(&db).await;
        let cursor = db
            .lock()
            .await
            .listener_cursor_load(REPLICATION_LISTENER)
            .unwrap();
        assert_eq!(cursor, old);
    }
}

#[cfg(test)]
mod per_rule_cursor_tests {
    use super::*;
    use crate::config::Config;
    use crate::deltaglider::{DeltaGliderEngine, DynEngine};
    use crate::storage::DynStorageBackend;
    use crate::storage::FilesystemBackend;

    /// Lease that another worker holds for one rule; free for the rest.
    struct BusyFor(&'static str);

    impl CoordinationLease for BusyFor {
        async fn try_acquire(
            &self,
            _: Kind,
            rule: &str,
            _: &str,
            _: i64,
            _: i64,
        ) -> Result<bool, crate::coordination::LeaseError> {
            Ok(rule != self.0)
        }
        async fn renew(
            &self,
            _: Kind,
            _: &str,
            _: &str,
            _: i64,
            _: i64,
        ) -> Result<(), crate::coordination::LeaseError> {
            Ok(())
        }
        async fn release(
            &self,
            _: Kind,
            _: &str,
            _: &str,
        ) -> Result<(), crate::coordination::LeaseError> {
            Ok(())
        }
        async fn is_held(
            &self,
            _: Kind,
            rule: &str,
            _: i64,
        ) -> Result<bool, crate::coordination::LeaseError> {
            Ok(rule == self.0)
        }
    }

    fn rule(name: &str, dst: &str) -> ReplicationRule {
        serde_yaml::from_str(&format!(
            "name: {name}\nenabled: true\nsource: {{bucket: src}}\ndestination: {{bucket: {dst}}}\n"
        ))
        .unwrap()
    }

    async fn fixture(
        rules: Vec<ReplicationRule>,
    ) -> (
        tempfile::TempDir,
        Arc<Mutex<JobsDb>>,
        crate::config::SharedConfig,
        Arc<DynEngine>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(
            FilesystemBackend::new(crate::storage::marked_root(dir.path()))
                .await
                .unwrap(),
        );
        let engine: Arc<DynEngine> = Arc::new(DeltaGliderEngine::new_with_backend(
            Arc::new(backend),
            &Config::default(),
            None,
        ));
        for b in ["src", "dst-a", "dst-b"] {
            engine.create_bucket(b).await.unwrap();
        }
        let mut cfg = Config::default();
        cfg.replication.enabled = true;
        cfg.replication.rules = rules;
        let db = Arc::new(Mutex::new(JobsDb::in_memory("pw").unwrap()));
        (dir, db, Arc::new(tokio::sync::RwLock::new(cfg)), engine)
    }

    async fn put(db: &Arc<Mutex<JobsDb>>, engine: &DynEngine, key: &str) -> i64 {
        put_bytes(db, engine, key, b"data").await
    }

    async fn put_bytes(db: &Arc<Mutex<JobsDb>>, engine: &DynEngine, key: &str, body: &[u8]) -> i64 {
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "src",
                key,
                body,
                None,
                Default::default(),
            )
            .await
            .unwrap();
        db.lock()
            .await
            .event_outbox_insert(&NewEvent::new(
                EventKind::ObjectCreated,
                "src",
                key,
                EventSource::S3Api,
                1,
                serde_json::json!({}),
            ))
            .unwrap()
    }

    async fn drain(
        config: &crate::config::SharedConfig,
        db: &Arc<Mutex<JobsDb>>,
        engine: &Arc<DynEngine>,
        lease: &(impl CoordinationLease + ?Sized),
    ) {
        let replication = config.read().await.replication.clone();
        let gate = Arc::new(crate::maintenance::gate::WriteGate::default());
        let mut backoff = RuleBackoff::default();
        drain_once(
            config,
            db,
            engine,
            &gate,
            None,
            &mut backoff,
            &replication,
            lease,
            "c",
            100,
        )
        .await;
    }

    async fn cursor(db: &Arc<Mutex<JobsDb>>, listener: &str) -> i64 {
        db.lock().await.listener_cursor_load(listener).unwrap()
    }

    /// One full consumer tick (seed, lease, drain, release) as the loop runs it.
    async fn tick(
        config: &crate::config::SharedConfig,
        db: &Arc<Mutex<JobsDb>>,
        engine: &Arc<DynEngine>,
        lease: &(impl CoordinationLease + ?Sized),
    ) -> u64 {
        let replication = config.read().await.replication.clone();
        let gate = Arc::new(crate::maintenance::gate::WriteGate::default());
        let mut backoff = RuleBackoff::default();
        let before = db.lock().await.conn.total_changes();
        consumer_tick(
            config,
            db,
            engine,
            &gate,
            None,
            &mut backoff,
            &replication,
            lease,
            "c",
        )
        .await;
        db.lock().await.conn.total_changes() - before
    }

    /// A write error inside the page of a key rolls the page back. The key
    /// must not be consumed: its rule cursor stays before it, and the next
    /// drain (with a working jobs DB) copies it. (The key's id was not in
    /// the held set, so the cursor passed an event that no copy served.)
    #[tokio::test]
    async fn a_page_that_rolls_back_holds_its_key() {
        let (_dir, db, config, engine) = fixture(vec![rule("a", "dst-a")]).await;
        let lease = crate::coordination::LocalLease::new(db.clone());
        put(&db, &engine, "seed").await;
        tick(&config, &db, &engine, &lease).await; // seeds past history
        let seeded = cursor(&db, &rule_listener("a")).await;
        let id = put(&db, &engine, "k1").await;
        // The ledger table is gone: clearing a key's failure row fails.
        db.lock()
            .await
            .conn
            .execute_batch("ALTER TABLE replication_object_failures RENAME TO hidden_failures")
            .unwrap();
        tick(&config, &db, &engine, &lease).await;
        assert!(
            cursor(&db, &rule_listener("a")).await < id,
            "the cursor passed an event whose outcome was not saved (seeded at {seeded})"
        );
        db.lock()
            .await
            .conn
            .execute_batch("ALTER TABLE hidden_failures RENAME TO replication_object_failures")
            .unwrap();
        tick(&config, &db, &engine, &lease).await;
        assert!(
            cursor(&db, &rule_listener("a")).await >= id,
            "the next drain serves the held event"
        );
    }

    /// The same for the delete batch: with real outcomes in the batch and a
    /// write error, no key of the batch is consumed.
    #[tokio::test]
    async fn a_delete_batch_that_rolls_back_holds_every_key() {
        let mut r = rule("a", "dst-a");
        r.replicate_deletes = true;
        let (_dir, db, config, engine) = fixture(vec![r]).await;
        let lease = crate::coordination::LocalLease::new(db.clone());
        put(&db, &engine, "seed").await;
        tick(&config, &db, &engine, &lease).await;
        for k in ["d1", "d2"] {
            put(&db, &engine, k).await;
        }
        tick(&config, &db, &engine, &lease).await; // copies both
        let mut last = 0;
        for k in ["d1", "d2"] {
            engine
                .delete(
                    crate::maintenance::gate::Admitted::for_test(),
                    "src",
                    k,
                    crate::maintenance::gate::Counted::for_test(),
                )
                .await
                .unwrap();
            last = db
                .lock()
                .await
                .event_outbox_insert(&NewEvent::new(
                    EventKind::ObjectDeleted,
                    "src",
                    k,
                    EventSource::S3Api,
                    1,
                    serde_json::json!({}),
                ))
                .unwrap();
        }
        let before = cursor(&db, &rule_listener("a")).await;
        db.lock()
            .await
            .conn
            .execute_batch("ALTER TABLE replication_object_failures RENAME TO hidden_failures")
            .unwrap();
        tick(&config, &db, &engine, &lease).await;
        let held = cursor(&db, &rule_listener("a")).await;
        assert!(
            held < last,
            "the batch rolled back: no delete event consumed ({before} -> {held})"
        );
        db.lock()
            .await
            .conn
            .execute_batch("ALTER TABLE hidden_failures RENAME TO replication_object_failures")
            .unwrap();
        tick(&config, &db, &engine, &lease).await;
        assert!(cursor(&db, &rule_listener("a")).await >= last);
        assert!(
            engine.head("dst-a", "d1").await.is_err() && engine.head("dst-a", "d2").await.is_err(),
            "the deletes reached the destination"
        );
    }

    #[test]
    fn has_work_truth_table() {
        // Caught up everywhere: idle.
        assert!(!has_work(Some(5), Some(5), &[Some(5), Some(5)], false));
        assert!(!has_work(None, Some(0), &[], false));
        // A newer event than the slowest cursor (global or a rule).
        assert!(has_work(Some(6), Some(5), &[Some(6)], false));
        assert!(has_work(Some(6), Some(6), &[Some(6), Some(4)], false));
        // A missing global or rule cursor row.
        assert!(has_work(Some(5), None, &[Some(5)], false));
        assert!(has_work(Some(5), Some(5), &[Some(5), None], false));
        // The row of a removed rule.
        assert!(has_work(Some(5), Some(5), &[Some(5)], true));
        // Outbox pruned below the cursors: nothing to read.
        assert!(!has_work(Some(3), Some(5), &[Some(5)], false));
    }

    /// P1.10: an idle tick (every cursor at the newest event) writes nothing:
    /// no consumer lease row, no cursor re-assert. Before: 4 row writes per
    /// tick, every tick (240 commits per hour at the default tick).
    #[tokio::test]
    async fn an_idle_consumer_tick_writes_nothing() {
        let (_dir, db, config, engine) = fixture(vec![rule("a", "dst-a")]).await;
        let lease = crate::coordination::LocalLease::new(db.clone());
        put(&db, &engine, "k1").await;
        tick(&config, &db, &engine, &lease).await; // seeds past history
        let id = put(&db, &engine, "k2").await;
        assert!(
            tick(&config, &db, &engine, &lease).await > 0,
            "new event: work"
        );
        assert_eq!(cursor(&db, &rule_listener("a")).await, id);
        // The copy appended its own ReplicationObjectCopied event: work.
        let id = db.lock().await.event_outbox_max_id().unwrap().unwrap();
        assert!(tick(&config, &db, &engine, &lease).await > 0, "copy event");
        assert_eq!(tick(&config, &db, &engine, &lease).await, 0, "idle tick");

        // A rule without a cursor row is work: its cursor is created.
        config
            .write()
            .await
            .replication
            .rules
            .push(rule("b", "dst-b"));
        assert!(
            tick(&config, &db, &engine, &lease).await > 0,
            "new rule: work"
        );
        assert_eq!(cursor(&db, &rule_listener("b")).await, id);
        assert_eq!(tick(&config, &db, &engine, &lease).await, 0, "idle again");

        // A removed rule's cursor row is work: it is dropped (it would pin
        // the prune floor).
        config
            .write()
            .await
            .replication
            .rules
            .retain(|r| r.name == "a");
        assert!(
            tick(&config, &db, &engine, &lease).await > 0,
            "stale row: work"
        );
        assert!(db
            .lock()
            .await
            .listener_cursor_load_full(&rule_listener("b"))
            .unwrap()
            .is_none());
        assert_eq!(tick(&config, &db, &engine, &lease).await, 0, "idle again");
    }

    /// Rule "a" is busy on another worker. Before: one global cursor, so rule
    /// "b" re-read (and waited on) every event "a" held. Now "b" moves on and
    /// only "a" holds; the global cursor is the slowest rule.
    #[tokio::test]
    async fn a_busy_rule_does_not_hold_another_rules_cursor() {
        let (_d, db, config, engine) = fixture(vec![rule("a", "dst-a"), rule("b", "dst-b")]).await;
        let id = put(&db, &engine, "k.bin").await;
        drain(&config, &db, &engine, &BusyFor("a")).await;
        assert!(engine.head("dst-b", "k.bin").await.is_ok(), "b copied");
        assert!(engine.head("dst-a", "k.bin").await.is_err(), "a was busy");
        assert_eq!(cursor(&db, &rule_listener("b")).await, id);
        assert_eq!(cursor(&db, &rule_listener("a")).await, 0);
        assert_eq!(cursor(&db, REPLICATION_LISTENER).await, 0);

        // "a" frees up: it catches up from its own cursor.
        drain(&config, &db, &engine, &BusyFor("none")).await;
        assert!(engine.head("dst-a", "k.bin").await.is_ok());
        // (>=: b's copy appended a ReplicationObjectCopied event, which no
        // rule matches, so it counts as handled.)
        assert!(cursor(&db, &rule_listener("a")).await >= id);
        assert!(cursor(&db, REPLICATION_LISTENER).await >= id);
    }

    /// Upgrade: a rule without a cursor row starts at the global cursor, so
    /// no event is skipped or replayed from zero; a removed rule's row goes.
    #[tokio::test]
    async fn rule_cursors_seed_from_the_global_cursor() {
        let db = JobsDb::in_memory("pw").unwrap();
        db.listener_cursor_advance(&rule_listener("gone"), 3, 1)
            .unwrap();
        let cursors = load_rule_cursors(&db, &["r"], 42, 1).unwrap();
        assert_eq!(cursors.get("r"), Some(&42));
        assert_eq!(db.listener_cursor_load(&rule_listener("r")).unwrap(), 42);
        assert!(db
            .listener_cursor_load_full(&rule_listener("gone"))
            .unwrap()
            .is_none());
    }

    /// A key that keeps failing holds its rule's cursor for
    /// MAX_EVENT_KEY_ATTEMPTS drains, then the rule gives up on it (with a
    /// failure row) and moves on. The fault must be about the KEY (here: its
    /// delta reference is gone); a destination-wide fault never gives up.
    #[tokio::test]
    async fn a_failing_key_stops_holding_the_cursor_after_n_attempts() {
        let (d, db, config, engine) = fixture(vec![rule("a", "dst-a")]).await;
        let body: Vec<u8> = (0..65_536u32).map(|n| (n % 7) as u8).collect();
        let id = put_bytes(&db, &engine, "k.zip", &body).await;
        let mut refs = 0;
        for entry in walkdir::WalkDir::new(d.path()).into_iter().flatten() {
            if entry.file_name() == "reference.bin" {
                std::fs::remove_file(entry.path()).unwrap();
                refs += 1;
            }
        }
        assert_eq!(
            refs, 1,
            "the delta object's reference must exist to break it"
        );
        let lease = BusyFor("none");
        for attempt in 1..MAX_EVENT_KEY_ATTEMPTS {
            drain(&config, &db, &engine, &lease).await;
            assert_eq!(
                cursor(&db, &rule_listener("a")).await,
                0,
                "attempt {attempt}: the cursor must hold while retries remain"
            );
        }
        drain(&config, &db, &engine, &lease).await;
        assert_eq!(
            cursor(&db, &rule_listener("a")).await,
            id,
            "gave up, moved on"
        );
        let failures = db
            .lock()
            .await
            .jobs()
            .rule_failures(RuleKind::Replication, "a", None, 50)
            .unwrap();
        assert!(
            failures.iter().any(|f| f.error.contains("gave up")),
            "{failures:?}"
        );
    }

    #[test]
    fn rule_watermark_ignores_rows_at_or_below_the_cursor() {
        let rows: Vec<EventOutboxRecord> = [1, 2, 3, 4]
            .iter()
            .map(|id| EventOutboxRecord {
                id: *id,
                ..rows_template()
            })
            .collect();
        let failed = std::collections::BTreeSet::from([4]);
        assert_eq!(rule_watermark(&rows, Some(&failed), 2), 3);
        assert_eq!(rule_watermark(&rows, None, 4), 4);
        assert_eq!(
            rule_watermark(&rows, Some(&std::collections::BTreeSet::from([2])), 2),
            4
        );
    }

    fn rows_template() -> EventOutboxRecord {
        let db = JobsDb::in_memory("pw").unwrap();
        db.event_outbox_insert(&NewEvent::new(
            EventKind::ObjectCreated,
            "b",
            "k",
            EventSource::S3Api,
            1,
            serde_json::json!({}),
        ))
        .unwrap();
        db.event_outbox_since(0, 1).unwrap().remove(0)
    }

    #[test]
    fn only_key_specific_failures_count_toward_give_up() {
        use crate::deltaglider::EngineError;
        use crate::storage::StorageError as S;
        use crate::transfer::CopyError;
        let boxed = |e: Box<dyn std::error::Error + Send + Sync>| failure_class(e.as_ref());
        for wide in [
            EngineError::Storage(S::BucketNotFound("b".into())),
            EngineError::Storage(S::QuotaExceeded("cap".into())),
            EngineError::Storage(S::Throttled("SlowDown".into())),
            EngineError::Storage(S::Transient("status=502".into())),
            EngineError::Storage(S::Unavailable("timed out".into())),
            EngineError::Overloaded("all delta codec slots busy".into()),
        ] {
            let msg = wide.to_string();
            assert!(
                !failure_counts_toward_give_up(boxed(Box::new(wide))),
                "{msg}"
            );
        }
        let timeout = CopyError::new(CopyClass::Transient, "object copy timed out after 5s");
        assert!(!failure_counts_toward_give_up(boxed(Box::new(timeout))));
        // A key that LOOKS like a throttle does not make a key fault wide.
        for key_fault in [
            EngineError::MissingReference("SlowDown-q3.pdf".into()),
            EngineError::NotFound("quota-report.pdf".into()),
        ] {
            let msg = key_fault.to_string();
            assert!(
                failure_counts_toward_give_up(boxed(Box::new(key_fault))),
                "{msg}"
            );
        }
        assert!(failure_counts_toward_give_up(boxed("bad glob".into())));
    }

    #[test]
    fn global_watermark_is_the_slowest_rule() {
        let c = BTreeMap::from([("a".to_string(), 5), ("b".to_string(), 9)]);
        assert_eq!(global_watermark(&c, 3, 12), 5);
        assert_eq!(global_watermark(&BTreeMap::new(), 3, 12), 12);
        assert_eq!(global_watermark(&c, 7, 12), 7, "never moves back");
    }

    // ── review second pass (failing tests for findings) ──────────────────

    /// Review-2: the drain reads DRAIN_BATCH rows from the SLOWEST rule's
    /// cursor. Once a busy rule is one batch behind, every drain re-reads
    /// the same rows, all at or below the other rule's cursor, so the other
    /// rule stalls again: the head-of-line block, one batch later.
    #[tokio::test]
    async fn review2_a_busy_rule_does_not_stall_another_rule_past_one_batch() {
        let (_d, db, config, engine) = fixture(vec![rule("a", "dst-a"), rule("b", "dst-b")]).await;
        for i in 0..DRAIN_BATCH {
            put(&db, &engine, &format!("k{i}.bin")).await;
        }
        drain(&config, &db, &engine, &BusyFor("a")).await;
        let late = put(&db, &engine, "late.bin").await;
        for _ in 0..3 {
            drain(&config, &db, &engine, &BusyFor("a")).await;
        }
        assert!(
            engine.head("dst-b", "late.bin").await.is_ok(),
            "rule b waits on busy rule a"
        );
        assert!(cursor(&db, &rule_listener("b")).await >= late);
    }

    /// Review-2: a destination outage makes EVERY key fail together, so every
    /// key reaches MAX_EVENT_KEY_ATTEMPTS (about 2.5 min at the 30 s tick) and
    /// the rule gives up on all of them. Once the outage ends, nothing copies
    /// those events until the next reconcile run (default interval 24 h).
    #[tokio::test]
    async fn review2_a_short_destination_outage_does_not_drop_events() {
        let (_d, db, config, engine) = fixture(vec![rule("a", "dst-late")]).await;
        put(&db, &engine, "k.bin").await;
        let lease = BusyFor("none");
        for _ in 0..MAX_EVENT_KEY_ATTEMPTS {
            drain(&config, &db, &engine, &lease).await;
        }
        engine.create_bucket("dst-late").await.unwrap(); // the outage ends
        drain(&config, &db, &engine, &lease).await;
        assert!(
            engine.head("dst-late", "k.bin").await.is_ok(),
            "the event was dropped: only the 24 h reconcile copies it now"
        );
    }
}

/// The consumer's requests on a fake S3: deletes in a batch, a failing
/// destination, and a gated backend.
#[cfg(test)]
mod request_count_tests {
    use super::*;
    use crate::config::Config;
    use crate::deltaglider::{DeltaGliderEngine, DynEngine};
    use crate::storage::{DynStorageBackend, FakeS3};

    /// A lease no other worker holds.
    struct FreeLease;

    impl CoordinationLease for FreeLease {
        async fn try_acquire(
            &self,
            _: Kind,
            _: &str,
            _: &str,
            _: i64,
            _: i64,
        ) -> Result<bool, crate::coordination::LeaseError> {
            Ok(true)
        }
        async fn renew(
            &self,
            _: Kind,
            _: &str,
            _: &str,
            _: i64,
            _: i64,
        ) -> Result<(), crate::coordination::LeaseError> {
            Ok(())
        }
        async fn release(
            &self,
            _: Kind,
            _: &str,
            _: &str,
        ) -> Result<(), crate::coordination::LeaseError> {
            Ok(())
        }
        async fn is_held(
            &self,
            _: Kind,
            _: &str,
            _: i64,
        ) -> Result<bool, crate::coordination::LeaseError> {
            Ok(false)
        }
    }

    /// Buckets `src` and `dst` on one fake S3; `dst` lives on backend
    /// `dst-be` in the config (so a test can gate it alone).
    struct Fixture {
        db: Arc<Mutex<JobsDb>>,
        config: crate::config::SharedConfig,
        engine: Arc<DynEngine>,
        fake: Arc<FakeS3>,
        backoff: RuleBackoff,
    }

    fn gated_config(deletes: bool) -> Config {
        let mut cfg = Config::from_yaml_str(
            r#"
storage:
  backends:
    - name: src-be
      type: filesystem
      path: /tmp/dgp-d1-src-be
    - name: dst-be
      type: filesystem
      path: /tmp/dgp-d1-dst-be
  buckets:
    dst:
      backend: dst-be
"#,
        )
        .unwrap();
        cfg.replication.enabled = true;
        cfg.replication.rules = vec![serde_yaml::from_str(&format!(
            "name: r\nenabled: true\nreplicate_deletes: {deletes}\n\
             source: {{bucket: src}}\ndestination: {{bucket: dst}}\n"
        ))
        .unwrap()];
        cfg
    }

    /// `health` with backend `dst-be` unreachable.
    pub(crate) fn gate_dst(cfg: &Config, health: &crate::coordination::BackendHealthCache) {
        let def = cfg.backend_by_name("dst-be").unwrap().clone();
        health.set(
            "dst-be",
            &def,
            crate::coordination::HealthVerdict::Unreachable {
                detail: "test".into(),
            },
        );
    }

    async fn fixture(deletes: bool) -> Fixture {
        let (s3, fake) = crate::storage::fake_s3_backend().await;
        let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(s3);
        let engine: Arc<DynEngine> = Arc::new(DeltaGliderEngine::new_with_backend(
            Arc::new(backend),
            &Config::default(),
            None,
        ));
        for b in ["src", "dst"] {
            engine.create_bucket(b).await.unwrap();
        }
        Fixture {
            db: Arc::new(Mutex::new(JobsDb::in_memory("pw").unwrap())),
            config: Arc::new(tokio::sync::RwLock::new(gated_config(deletes))),
            engine,
            fake,
            backoff: RuleBackoff::default(),
        }
    }

    impl Fixture {
        async fn event(&self, kind: EventKind, key: &str) -> i64 {
            self.db
                .lock()
                .await
                .event_outbox_insert(&NewEvent::new(
                    kind,
                    "src",
                    key,
                    EventSource::S3Api,
                    1,
                    serde_json::json!({}),
                ))
                .unwrap()
        }

        async fn put(&self, key: &str) -> i64 {
            self.engine
                .store(
                    crate::maintenance::gate::Admitted::for_test(),
                    "src",
                    key,
                    b"data",
                    None,
                    Default::default(),
                )
                .await
                .unwrap();
            self.event(EventKind::ObjectCreated, key).await
        }

        async fn drain(&mut self, health: Option<&crate::coordination::BackendHealthCache>) {
            let gate = Arc::new(crate::maintenance::gate::WriteGate::default());
            self.drain_gated(health, &gate).await;
        }

        async fn drain_gated(
            &mut self,
            health: Option<&crate::coordination::BackendHealthCache>,
            gate: &Arc<crate::maintenance::gate::WriteGate>,
        ) {
            self.drain_gated_at(health, gate, 100).await;
        }

        /// [`Self::drain_gated`] at `now` (the clock of the rule's due time).
        async fn drain_gated_at(
            &mut self,
            health: Option<&crate::coordination::BackendHealthCache>,
            gate: &Arc<crate::maintenance::gate::WriteGate>,
            now: i64,
        ) {
            let replication = self.config.read().await.replication.clone();
            // Boxed: the drain future is large, and a debug test thread has a
            // small stack.
            Box::pin(drain_once(
                &self.config,
                &self.db,
                &self.engine,
                gate,
                health,
                &mut self.backoff,
                &replication,
                &FreeLease,
                "c",
                now,
            ))
            .await;
        }

        fn count(&self, pred: impl Fn(&str) -> bool) -> usize {
            self.fake.requests().iter().filter(|r| pred(r)).count()
        }

        async fn cursor(&self) -> i64 {
            self.db
                .lock()
                .await
                .listener_cursor_load(&rule_listener("r"))
                .unwrap()
        }
    }

    use crate::storage::fake_s3::is_user_list as is_list;

    /// Drain while every `op` request to `dst` stalls; true when the gate
    /// counted an in-flight write of `dst` at the moment a request was held.
    /// The held request is the event (no deadline): the count of a write
    /// starts before its request is sent, so it shows then. A drain that ends
    /// without a held request counted nothing.
    async fn counted_while_stalled(f: &mut Fixture, ops: &[&str]) -> bool {
        for op in ops {
            f.fake.stall(op, "dst/");
        }
        let gate = Arc::new(crate::maintenance::gate::WriteGate::default());
        let fake = f.fake.clone();
        let mut drain = std::pin::pin!(f.drain_gated(None, &gate));
        let counted = tokio::select! {
            () = &mut drain => false,
            () = fake.until_stalled(ops, "dst/") => {
                let counted = gate.inflight_writes("dst") > 0;
                fake.release_stalls();
                drain.await;
                counted
            }
        };
        assert_eq!(gate.inflight_writes("dst"), 0, "the count is released");
        counted
    }

    /// F9: an event-driven copy into the destination is an in-flight write,
    /// so a maintenance job's drain waits for it. It was never counted: the
    /// drain saw 0 and the job rewrote the bucket under the copy.
    #[tokio::test]
    async fn an_event_copy_is_an_inflight_write() {
        let mut f = fixture(false).await;
        f.put("k.bin").await;
        assert!(
            counted_while_stalled(&mut f, &["PUT", "COPY"]).await,
            "an event copy was never counted as in flight"
        );
        assert!(f.engine.head("dst", "k.bin").await.is_ok(), "copied");
    }

    /// F9: a mirrored delete is an in-flight write of the destination too.
    #[tokio::test]
    async fn an_event_mirror_delete_is_an_inflight_write() {
        let mut f = fixture(true).await;
        f.put("k.bin").await;
        f.drain(None).await;
        f.engine
            .delete_batch(
                crate::maintenance::gate::Admitted::for_test(),
                "src",
                vec![crate::deltaglider::DeleteItem::new("k.bin")],
                crate::deltaglider::DeleteHooks::new(crate::maintenance::gate::Counted::for_test()),
            )
            .await;
        f.event(EventKind::ObjectDeleted, "k.bin").await;
        f.fake.clear();
        assert!(
            counted_while_stalled(&mut f, &["DELETE"]).await,
            "a mirror delete was never counted as in flight"
        );
        assert!(f.engine.head("dst", "k.bin").await.is_err(), "deleted");
    }

    /// Review of #166: an event copy keeps its destination counted while
    /// it runs, so an armed maintenance job defers (and the bucket answers
    /// 503) for its whole length. It is bounded by
    /// `replication.object_timeout` like a walk copy: a copy that never
    /// ends is cut and its events are held for a retry. The stalled write
    /// is the copy's commit, so its count ends when that write returns
    /// (D1), not at the cut.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_event_copy_is_cut_at_the_object_timeout() {
        let mut f = fixture(false).await;
        f.config.write().await.replication.object_timeout = "300ms".into();
        f.put("k.bin").await;
        f.fake.stall("PUT", "dst/");
        f.fake.stall("COPY", "dst/");
        let gate = Arc::new(crate::maintenance::gate::WriteGate::default());
        tokio::time::timeout(
            std::time::Duration::from_secs(30),
            f.drain_gated(None, &gate),
        )
        .await
        .expect("a copy that never ends held the drain past its object timeout");
        assert!(
            gate.inflight_writes("dst") > 0,
            "the count ended while the commit was still pending"
        );
        assert_eq!(f.cursor().await, 0, "the event is held for a retry");
        f.fake.release_stalls();
        crate::test_wait::until("the count ended with the commit", || {
            gate.inflight_writes("dst") == 0
        })
        .await;
    }

    /// D1 S2b: a maintenance job that arms the destination while an event
    /// copy still waits for its object lock (before any write) cuts the
    /// copy at once. The drain does not wait for the lock, nothing is
    /// written, and the event is held.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_event_copy_that_waits_is_cut_when_a_job_arms() {
        let mut f = fixture(false).await;
        f.put("k.bin").await;
        f.fake.clear();
        let held = f
            .engine
            .lock_object_write(
                crate::maintenance::gate::Admitted::for_test(),
                "dst",
                "k.bin",
                crate::types::WriteOrigin::Client,
            )
            .await;
        let gate = Arc::new(crate::maintenance::gate::WriteGate::default());
        {
            let mut drain = std::pin::pin!(f.drain_gated(None, &gate));
            let counted = crate::test_wait::until("the copy is counted and waits", || {
                gate.inflight_writes("dst") > 0
            });
            tokio::select! {
                () = &mut drain => panic!("the drain ended while its lock was held"),
                () = counted => {}
            }
            gate.set_busy("dst");
            // The lock stays held: only the arm can end the drain.
            tokio::time::timeout(std::time::Duration::from_secs(30), drain)
                .await
                .expect("an armed job waited for a copy that waits for its lock");
        }
        drop(held);
        assert_eq!(f.cursor().await, 0, "the event is held for a retry");
        assert_eq!(
            f.count(|r| r.starts_with("PUT") || r.starts_with("COPY") || r.starts_with("DELETE")),
            0,
            "a cut copy wrote: {:?}",
            f.fake.requests()
        );
        assert!(f.engine.head("dst", "k.bin").await.is_err(), "no object");
        assert_eq!(gate.inflight_writes("dst"), 0, "the count is released");
        // The cut is no failure: no ledger entry, no failure row.
        {
            let db = f.db.lock().await;
            assert!(db
                .replication_object_failures_for_keys("r", &["k.bin"])
                .unwrap()
                .is_empty());
            assert!(db
                .jobs()
                .rule_failures(RuleKind::Replication, "r", None, 10)
                .unwrap()
                .is_empty());
        }
        // The gate opens: the held event copies.
        gate.clear("dst");
        f.drain_gated(None, &gate).await;
        assert!(f.engine.head("dst", "k.bin").await.is_ok(), "copied later");
        assert!(f.cursor().await > 0, "the cursor passed the event");
    }

    /// D1 S2b: a job that arms while the commit of an event copy runs does
    /// not cut it. The copy ends for the drain, the commit task keeps the
    /// count to its end, and the object lands whole.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_event_copy_that_commits_is_not_cut_when_a_job_arms() {
        let mut f = fixture(false).await;
        f.put("k.bin").await;
        f.fake.stall("PUT", "dst/");
        f.fake.stall("COPY", "dst/");
        let gate = Arc::new(crate::maintenance::gate::WriteGate::default());
        let fake = f.fake.clone();
        {
            let mut drain = std::pin::pin!(f.drain_gated(None, &gate));
            tokio::select! {
                () = &mut drain => panic!("the drain ended before its commit was held"),
                () = fake.until_stalled(&["PUT", "COPY"], "dst/") => {}
            }
            gate.set_busy("dst");
            tokio::time::timeout(std::time::Duration::from_secs(30), drain)
                .await
                .expect("an armed job held the drain of a copy past its cut");
        }
        assert!(
            gate.inflight_writes("dst") > 0,
            "the commit that still runs is still counted"
        );
        fake.release_stalls();
        crate::test_wait::until("the count ended with the commit", || {
            gate.inflight_writes("dst") == 0
        })
        .await;
        assert!(f.engine.head("dst", "k.bin").await.is_ok(), "landed whole");
    }

    /// Mirror deletes work at level critical: an event DELETE is admitted as
    /// a write that frees space and goes through, while an event COPY of the
    /// same drain is refused for the full disk. The copy event is SKIPPED, not
    /// held (a held copy would pin the cursor and starve every later event),
    /// nothing fails, and the rule is due for a catch-up walk after the disk
    /// retry floor, not at once (a walk lists both sides to defer the same
    /// copy). The clock is the real one.
    #[tokio::test]
    async fn at_a_full_destination_disk_an_event_delete_goes_on_and_an_event_copy_waits() {
        let mut f = fixture(true).await;
        f.put("k.bin").await;
        f.drain(None).await;
        assert!(f.engine.head("dst", "k.bin").await.is_ok(), "mirrored");
        f.engine
            .delete_batch(
                crate::maintenance::gate::Admitted::for_test(),
                "src",
                vec![crate::deltaglider::DeleteItem::new("k.bin")],
                crate::deltaglider::DeleteHooks::new(crate::maintenance::gate::Counted::for_test()),
            )
            .await;
        f.event(EventKind::ObjectDeleted, "k.bin").await;
        let copy_event = f.put("n.bin").await;
        // The state row of the rule, far from due, as the scheduler keeps it.
        let now = crate::replication::current_unix_seconds();
        {
            let db = f.db.lock().await;
            db.jobs()
                .rule_ensure(RuleKind::Replication, "r", now)
                .unwrap();
            db.jobs()
                .rule_set_next_due(RuleKind::Replication, "r", now + 86_400)
                .unwrap();
        }
        let gate = Arc::new(crate::maintenance::gate::WriteGate::default());
        gate.set_disk_refusal_probe(Arc::new(|b: &str| {
            (b == "dst").then(|| "the disk of 'dst' is full".to_string())
        }));
        f.drain_gated_at(None, &gate, now).await;
        assert!(
            f.cursor().await >= copy_event,
            "the copy event is skipped: the cursor passes it"
        );
        let due_after = {
            let db = f.db.lock().await;
            db.jobs()
                .rule_state(RuleKind::Replication, "r")
                .unwrap()
                .unwrap()
                .next_due_at
        };
        let floor = crate::replication::worker::DISK_RETRY_FLOOR_SECS;
        assert_eq!(
            due_after,
            now + floor,
            "a full disk makes the rule due after the floor, not at once"
        );
        assert!(
            f.engine.head("dst", "k.bin").await.is_err(),
            "the mirror delete ran"
        );
        assert!(
            f.engine.head("dst", "n.bin").await.is_err(),
            "the copy waited for space"
        );
        let failures =
            f.db.lock()
                .await
                .jobs()
                .rule_failures(RuleKind::Replication, "r", None, 10)
                .unwrap();
        assert!(
            failures.is_empty(),
            "a deferral is no failure: {failures:?}"
        );
        assert_eq!(gate.inflight_writes("dst"), 0);
    }

    /// A refusal that is NOT a full disk (a read-only encrypted destination)
    /// makes the catch-up walk due at once: it may end on its own, and only a
    /// full disk waits for the retry floor.
    #[tokio::test]
    async fn a_refusal_that_is_not_a_full_disk_makes_the_rule_due_at_once() {
        let mut f = fixture(true).await;
        let copy_event = f.put("n.bin").await;
        let now = crate::replication::current_unix_seconds();
        {
            let db = f.db.lock().await;
            db.jobs()
                .rule_ensure(RuleKind::Replication, "r", now)
                .unwrap();
            db.jobs()
                .rule_set_next_due(RuleKind::Replication, "r", now + 86_400)
                .unwrap();
        }
        let gate = Arc::new(crate::maintenance::gate::WriteGate::default());
        gate.set_write_refusal_probe(Arc::new(|b: &str| {
            (b == "dst").then(|| "the bucket is read-only".to_string())
        }));
        f.drain_gated_at(None, &gate, now).await;
        assert!(f.cursor().await >= copy_event, "the event is skipped");
        let due =
            f.db.lock()
                .await
                .jobs()
                .rule_state(RuleKind::Replication, "r")
                .unwrap()
                .unwrap()
                .next_due_at;
        assert_eq!(due, now, "due at once");
    }

    /// A refused copy does not starve the events behind it. 509 copy events
    /// (more than one drain reads) and a mirror delete behind them, with the
    /// destination disk full: the copies are skipped, the cursor moves past
    /// them, the delete runs within two drains, a third drain sends nothing,
    /// and the walk of the rule, with space again, repairs every copy.
    #[tokio::test]
    async fn a_full_disk_does_not_starve_the_deletes_behind_the_copies() {
        let mut f = fixture(true).await;
        f.put("gone.bin").await;
        f.drain(None).await;
        assert!(f.engine.head("dst", "gone.bin").await.is_ok(), "mirrored");
        let mut last = 0;
        for i in 0..509 {
            last = f.put(&format!("n{i:03}.bin")).await;
        }
        f.engine
            .delete_batch(
                crate::maintenance::gate::Admitted::for_test(),
                "src",
                vec![crate::deltaglider::DeleteItem::new("gone.bin")],
                crate::deltaglider::DeleteHooks::new(crate::maintenance::gate::Counted::for_test()),
            )
            .await;
        last = last.max(f.event(EventKind::ObjectDeleted, "gone.bin").await);
        assert!(
            last > i64::from(DRAIN_BATCH),
            "the delete is past one drain"
        );
        let now = crate::replication::current_unix_seconds();
        f.db.lock()
            .await
            .jobs()
            .rule_ensure(RuleKind::Replication, "r", now)
            .unwrap();
        let gate = Arc::new(crate::maintenance::gate::WriteGate::default());
        gate.set_disk_refusal_probe(Arc::new(|b: &str| {
            (b == "dst").then(|| "the disk of 'dst' is full".to_string())
        }));

        f.drain_gated_at(None, &gate, now).await;
        assert!(
            f.cursor().await >= i64::from(DRAIN_BATCH),
            "the first drain passed its copies: {}",
            f.cursor().await
        );
        f.drain_gated_at(None, &gate, now).await;
        assert!(
            f.engine.head("dst", "gone.bin").await.is_err(),
            "the delete behind the copies ran"
        );
        assert_eq!(f.cursor().await, last, "the cursor reached the end");
        let before = f.fake.requests().len();
        f.drain_gated_at(None, &gate, now).await;
        assert_eq!(
            f.fake.requests().len(),
            before,
            "a third drain re-sends nothing: {:?}",
            &f.fake.requests()[before..]
        );
        assert!(
            f.engine.head("dst", "n000.bin").await.is_err(),
            "not copied"
        );

        // Space again: the walk repairs every skipped copy.
        let rule = f.config.read().await.replication.rules[0].clone();
        let space = Arc::new(crate::maintenance::gate::WriteGate::new());
        let (_, outcome) = crate::replication::worker::run_rule(
            f.db.clone(),
            &f.engine,
            &rule,
            10,
            None,
            0,
            "scheduler",
            None,
            crate::replication::worker::RunConcurrency::default(),
            Some(space),
        )
        .await
        .unwrap();
        assert_eq!(outcome.totals.objects_copied, 509, "{outcome:?}");
        assert!(f.engine.head("dst", "n508.bin").await.is_ok());
    }

    /// The decision "this action stores bytes or frees space", by table.
    #[test]
    fn an_action_stores_only_when_it_copies() {
        use crate::maintenance::gate::WriteKind::{FreesSpace, Store};
        for (action, want) in [
            (KeyAction::Copy, Store),
            (KeyAction::Delete, FreesSpace),
            (KeyAction::Noop, FreesSpace),
        ] {
            assert_eq!(action_write_kind(action), want, "{action:?}");
        }
    }

    /// Owner decision (F9): a write that the gate refuses once it is
    /// counted is deferred, not failed: its events wait (the cursor holds),
    /// no failure is recorded, and nothing is written.
    #[tokio::test]
    async fn a_refused_event_write_is_deferred_not_failed() {
        let mut f = fixture(false).await;
        f.put("k.bin").await;
        let gate = Arc::new(crate::maintenance::gate::WriteGate::default());
        gate.set_busy("dst");
        f.drain_gated(None, &gate).await;
        assert_eq!(f.cursor().await, 0, "the events wait for the job");
        assert!(
            f.engine.head("dst", "k.bin").await.is_err(),
            "nothing written"
        );
        let failures =
            f.db.lock()
                .await
                .jobs()
                .rule_failures(RuleKind::Replication, "r", None, 10)
                .unwrap();
        assert!(
            failures.is_empty(),
            "a deferral is no failure: {failures:?}"
        );
        assert_eq!(gate.inflight_writes("dst"), 0);
    }

    #[test]
    fn a_rule_backs_off_longer_after_each_stopped_drain() {
        assert_eq!(backoff_delay(1).as_secs(), 30);
        assert_eq!(backoff_delay(2).as_secs(), 60);
        assert_eq!(backoff_delay(3).as_secs(), 120);
        assert_eq!(backoff_delay(10).as_secs(), 600, "capped");
        assert_eq!(backoff_delay(u32::MAX).as_secs(), 600, "capped");
        let stop = |ok, throttled, dest_fatal| {
            drain_must_stop(&DrainWindow {
                ok,
                throttled,
                dest_fatal,
            })
        };
        assert!(stop(5, 0, true), "a dead destination stops at once");
        assert!(stop(0, 3, false));
        assert!(!stop(0, 2, false), "two stray throttles do not stop");
        assert!(!stop(1, 9, false), "the destination took something");
        let mut b = RuleBackoff::default();
        b.after_drain(
            "r",
            &DrainWindow {
                ok: 0,
                throttled: 3,
                dest_fatal: false,
            },
        );
        assert!(b.waiting("r") && !b.waiting("other"));
        b.after_drain(
            "r",
            &DrainWindow {
                ok: 1,
                throttled: 0,
                dest_fatal: false,
            },
        );
        assert!(!b.waiting("r"), "a drain that worked ends the wait");
    }

    /// Jobs finding 1: the consumer replayed each source delete as one
    /// `engine.head` of the source and one `engine.delete` of the
    /// destination, one key after another; each delete listed the
    /// destination folder again. A batch of deletes now costs one source
    /// listing of the folder and one destination folder check, and a source
    /// key that came back is not deleted.
    #[tokio::test]
    async fn a_drained_batch_of_deletes_lists_each_folder_once() {
        let mut f = fixture(true).await;
        for i in 0..50 {
            f.put(&format!("f/k{i:02}.bin")).await;
        }
        f.drain(None).await;
        assert!(f.engine.head("dst", "f/k49.bin").await.is_ok(), "copied");
        let keys: Vec<String> = (0..50).map(|i| format!("f/k{i:02}.bin")).collect();
        let items = keys
            .iter()
            .map(|k| crate::deltaglider::DeleteItem::new(k.clone()))
            .collect();
        f.engine
            .delete_batch(
                crate::maintenance::gate::Admitted::for_test(),
                "src",
                items,
                crate::deltaglider::DeleteHooks::new(crate::maintenance::gate::Counted::for_test()),
            )
            .await;
        for k in &keys {
            f.event(EventKind::ObjectDeleted, k).await;
        }
        // k00 comes back at the source after its delete event.
        f.engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "src",
                "f/k00.bin",
                b"again",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        f.fake.clear();
        f.drain(None).await;
        let dst_lists = f.count(|r| is_list(r, "dst"));
        let src_heads = f.count(|r| r.starts_with("HEAD /src/"));
        let src_lists = f.count(|r| is_list(r, "src"));
        assert!(
            dst_lists <= 2,
            "{dst_lists} destination listings for one folder of deletes"
        );
        assert_eq!(src_heads, 0, "the source was HEADed per deleted key");
        assert!(src_lists <= 2, "{src_lists} source listings for one folder");
        assert!(
            f.engine.head("dst", "f/k00.bin").await.is_ok(),
            "a key that came back at the source was deleted"
        );
        for k in &keys[1..] {
            assert!(f.engine.head("dst", k).await.is_err(), "{k} not deleted");
        }
    }

    /// A source delete of a key outside the rule's filters is not mirrored:
    /// the rule does not own that key on the destination (the walk keeps
    /// it too).
    #[tokio::test]
    async fn a_delete_outside_the_filters_is_not_mirrored() {
        let mut f = fixture(true).await;
        for k in ["keep/a.bin", "f/b.bin"] {
            f.put(k).await;
        }
        f.drain(None).await;
        assert!(f.engine.head("dst", "keep/a.bin").await.is_ok(), "copied");
        f.config.write().await.replication.rules[0].exclude_globs = vec!["keep/**".into()];
        for k in ["keep/a.bin", "f/b.bin"] {
            f.engine
                .delete_batch(
                    crate::maintenance::gate::Admitted::for_test(),
                    "src",
                    vec![crate::deltaglider::DeleteItem::new(k.to_string())],
                    crate::deltaglider::DeleteHooks::new(
                        crate::maintenance::gate::Counted::for_test(),
                    ),
                )
                .await;
            f.event(EventKind::ObjectDeleted, k).await;
        }
        f.drain(None).await;
        assert!(
            f.engine.head("dst", "keep/a.bin").await.is_ok(),
            "an excluded key was deleted on the destination"
        );
        assert!(
            f.engine.head("dst", "f/b.bin").await.is_err(),
            "f/b.bin not deleted"
        );
    }

    /// Jobs finding 2: a destination that refused every PUT got the whole
    /// batch each tick, each copy retried, each attempt a full source GET.
    /// The drain now stops after a few throttles with no success, and the
    /// rule waits out a backoff before the next drain.
    #[tokio::test]
    async fn a_destination_that_refuses_every_put_holds_the_rule_and_backs_off() {
        let mut f = fixture(false).await;
        for i in 0..20 {
            f.put(&format!("k{i:02}.bin")).await;
        }
        f.fake.fail("PUT", "dst/", 503, "SlowDown", u32::MAX);
        f.fake.fail("COPY", "dst/", 503, "SlowDown", u32::MAX);
        f.fake.clear();
        f.drain(None).await;
        let first = f.count(|r| r.starts_with("GET /src/"));
        f.fake.clear();
        f.drain(None).await;
        let second = f.count(|r| r.starts_with("GET /src/"));
        assert!(first <= 20, "{first} source GETs on the first drain");
        assert_eq!(second, 0, "{second} source GETs while the rule backs off");
        assert_eq!(f.cursor().await, 0, "the events stay for a later drain");
    }

    /// Jobs finding 2: a destination HEAD that failed read as "absent", so
    /// the copy went ahead against a failing destination. It is "unknown":
    /// the key holds.
    #[tokio::test]
    async fn a_failed_destination_head_holds_the_key_instead_of_copying() {
        let mut f = fixture(false).await;
        f.put("k.bin").await;
        f.fake.fail("HEAD", "dst/k.bin", 503, "SlowDown", u32::MAX);
        f.fake.clear();
        f.drain(None).await;
        assert_eq!(
            f.count(|r| r.starts_with("PUT /dst/") || r.starts_with("GET /src/")),
            0,
            "copied on a failed destination HEAD: {:?}",
            f.fake.requests()
        );
        assert_eq!(f.cursor().await, 0, "the event must stay");
    }

    /// Jobs finding 13: the consumer ignored the backend health gate and
    /// sent its full volume to a backend already marked unreachable.
    #[tokio::test]
    async fn a_rule_whose_destination_backend_is_gated_sends_it_nothing() {
        let mut f = fixture(false).await;
        f.put("k.bin").await;
        let health = crate::coordination::BackendHealthCache::default();
        gate_dst(&*f.config.read().await, &health);
        f.fake.clear();
        f.drain(Some(&health)).await;
        let to_dst = f.count(|r| r.contains(" /dst"));
        assert_eq!(
            to_dst,
            0,
            "requests to a gated backend: {:?}",
            f.fake.requests()
        );
        assert_eq!(f.cursor().await, 0, "the event must stay");
    }
}
