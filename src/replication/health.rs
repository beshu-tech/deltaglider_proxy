// SPDX-License-Identifier: BUSL-1.1

//! Per-rule replication health for Prometheus: how far each rule is behind
//! (its event backlog and the age of the oldest pending event), when its
//! reconcile run last finished clean, the last parity verdict, and objects
//! copied / failed by trigger (`event`, `reconcile`).
//!
//! Node-local, like the jobs DB the gauges read: each node has its own
//! outbox, and a reconcile run or a parity audit records only on the node
//! that ran it. Aggregate across instances with `max by (rule)`.
//!
//! The event consumer refreshes the gauges after each drain
//! ([`refresh`]); the counters are bumped where a copy settles ([`count`]).
//! Statics, like the outbox gauges: the consumer has no `Metrics` handle.

use super::event_consumer::{is_user_object_key, rule_listener, REPLICATION_LISTENER};
use super::planner::{compile_rule_globs, normalize_prefix};
use super::state_store::ParityResultRow;
use crate::config_db::JobsDb;
use crate::config_sections::ReplicationRule;
use prometheus::{IntCounterVec, IntGaugeVec, Opts, Registry};
use std::sync::LazyLock;

/// The most backlog rows one refresh reads per rule. A larger backlog reads
/// as this value.
// ponytail: bounded scan; count exactly if alerts ever need values above it.
pub const PENDING_SCAN_CAP: u32 = 10_000;

fn gauge(name: &str, help: &str) -> IntGaugeVec {
    IntGaugeVec::new(Opts::new(name, help), &["rule"]).expect("valid metric")
}

fn counter(name: &str, help: &str) -> IntCounterVec {
    IntCounterVec::new(Opts::new(name, help), &["rule", "trigger"]).expect("valid metric")
}

pub static PENDING_EVENTS: LazyLock<IntGaugeVec> = LazyLock::new(|| {
    gauge(
        "deltaglider_replication_pending_events",
        "Outbox events of the rule's source past its cursor, not replicated yet (capped)",
    )
});
pub static OLDEST_PENDING_AGE: LazyLock<IntGaugeVec> = LazyLock::new(|| {
    gauge(
        "deltaglider_replication_oldest_pending_event_age_seconds",
        "Age of the oldest pending event of the rule (0 when none)",
    )
});
pub static LAST_RUN_TIMESTAMP: LazyLock<IntGaugeVec> = LazyLock::new(|| {
    gauge(
        "deltaglider_replication_last_run_timestamp_seconds",
        "When the rule's last reconcile run on this node finished (unix seconds)",
    )
});
pub static LAST_RUN_ERRORS: LazyLock<IntGaugeVec> = LazyLock::new(|| {
    gauge(
        "deltaglider_replication_last_run_errors",
        "Object errors of the rule's last reconcile run on this node",
    )
});
pub static LAST_SUCCESS_TIMESTAMP: LazyLock<IntGaugeVec> = LazyLock::new(|| {
    gauge(
        "deltaglider_replication_last_success_timestamp_seconds",
        "When a reconcile run of the rule last succeeded with no error on this node (unix seconds)",
    )
});
pub static PARITY_TIMESTAMP: LazyLock<IntGaugeVec> = LazyLock::new(|| {
    gauge(
        "deltaglider_replication_parity_timestamp_seconds",
        "When the rule's last parity audit on this node scanned (unix seconds)",
    )
});
pub static PARITY_MISSING: LazyLock<IntGaugeVec> = LazyLock::new(|| {
    gauge(
        "deltaglider_replication_parity_missing_objects",
        "Source objects missing on the destination in the rule's last parity audit",
    )
});
pub static PARITY_MISMATCHED: LazyLock<IntGaugeVec> = LazyLock::new(|| {
    gauge(
        "deltaglider_replication_parity_mismatched_objects",
        "Objects whose checksum differs between source and destination in the last parity audit",
    )
});
pub static OBJECTS_COPIED: LazyLock<IntCounterVec> = LazyLock::new(|| {
    counter(
        "deltaglider_replication_objects_copied_total",
        "Objects the rule copied, by trigger (event, reconcile)",
    )
});
pub static FAILURES: LazyLock<IntCounterVec> = LazyLock::new(|| {
    counter(
        "deltaglider_replication_failures_total",
        "Failed object copies or deletes of the rule, by trigger (an event retry counts again)",
    )
});

fn gauges() -> [&'static IntGaugeVec; 8] {
    [
        &PENDING_EVENTS,
        &OLDEST_PENDING_AGE,
        &LAST_RUN_TIMESTAMP,
        &LAST_RUN_ERRORS,
        &LAST_SUCCESS_TIMESTAMP,
        &PARITY_TIMESTAMP,
        &PARITY_MISSING,
        &PARITY_MISMATCHED,
    ]
}

/// Register every health metric in `registry`.
pub fn register(registry: &Registry) -> prometheus::Result<()> {
    for g in gauges() {
        registry.register(Box::new(g.clone()))?;
    }
    registry.register(Box::new(OBJECTS_COPIED.clone()))?;
    registry.register(Box::new(FAILURES.clone()))
}

/// Count `copied` / `failed` objects of `rule` for `trigger`. Touches both
/// series, so a rule that never failed still exports a 0.
pub fn count(rule: &str, trigger: &str, copied: u64, failed: u64) {
    OBJECTS_COPIED
        .with_label_values(&[rule, trigger])
        .inc_by(copied);
    FAILURES.with_label_values(&[rule, trigger]).inc_by(failed);
}

/// Clear every gauge (replication off: no rule has health to show).
pub fn clear() {
    for g in gauges() {
        g.reset();
    }
}

/// Recompute the gauges of `rules` from `db`. A read that fails leaves that
/// gauge unset for this round; removed rules drop out.
pub fn refresh(db: &JobsDb, rules: &[ReplicationRule], now: i64) {
    // Read everything first, then swap: a scrape never sees the gauges
    // empty while the reads run.
    let mut values: Vec<(&IntGaugeVec, &str, i64)> = Vec::new();
    let global = db
        .listener_cursor_load_full(REPLICATION_LISTENER)
        .ok()
        .flatten()
        .map(|c| c.last_event_id);
    for rule in rules {
        let name = rule.name.as_str();
        if rule.enabled {
            // The drain's cursor choice: the rule's own, else the global one.
            // No cursor at all: the consumer seeds at the newest event, so
            // nothing is pending.
            let cursor = db
                .listener_cursor_load_full(&rule_listener(name))
                .ok()
                .flatten()
                .map(|c| c.last_event_id)
                .or(global);
            if let Some(cursor) = cursor {
                let prefix = normalize_prefix(&rule.source.prefix);
                if let Ok(rows) = db.event_outbox_keys_since(
                    &rule.source.bucket,
                    &prefix,
                    cursor,
                    PENDING_SCAN_CAP,
                ) {
                    let (pending, oldest) = backlog(rule, &rows);
                    values.push((&PENDING_EVENTS, name, pending));
                    let age = oldest.map_or(0, |t| now.saturating_sub(t).max(0));
                    values.push((&OLDEST_PENDING_AGE, name, age));
                }
            }
        }
        if let Ok(Some((finished_at, errors))) = db.replication_last_settled_run(name) {
            values.push((&LAST_RUN_TIMESTAMP, name, finished_at));
            values.push((&LAST_RUN_ERRORS, name, errors));
        }
        if let Ok(Some(at)) = db.replication_last_clean_run_at(name) {
            values.push((&LAST_SUCCESS_TIMESTAMP, name, at));
        }
        if let Ok(Some(row)) = db.parity_result_load(name) {
            if let Some((at, missing, mismatched)) = parity_gauges(&row) {
                values.push((&PARITY_TIMESTAMP, name, at));
                values.push((&PARITY_MISSING, name, missing));
                values.push((&PARITY_MISMATCHED, name, mismatched));
            }
        }
    }
    // In place, then drop what went stale: a scrape never misses a live series.
    for (g, name, v) in &values {
        g.with_label_values(&[name]).set(*v);
    }
    for g in gauges() {
        for (rule, _) in series(g) {
            if !values
                .iter()
                .any(|(vg, n, _)| std::ptr::eq(*vg, g) && *n == rule)
            {
                let _ = g.remove_label_values(&[&rule]);
            }
        }
    }
    // A removed rule's counters go too (a rule re-added under its name
    // restarts from 0, which `rate()` reads as a counter reset).
    for c in [&*OBJECTS_COPIED, &*FAILURES] {
        for (rule, trigger) in series(c) {
            if !rules.iter().any(|r| r.name == rule) {
                let _ = c.remove_label_values(&[&rule, &trigger]);
            }
        }
    }
}

/// `(rule, trigger)` of every series `c` exports (`trigger` empty on gauges).
fn series(c: &dyn prometheus::core::Collector) -> Vec<(String, String)> {
    c.collect()
        .iter()
        .flat_map(|f| f.get_metric())
        .map(|m| {
            let label = |name: &str| {
                m.get_label()
                    .iter()
                    .find(|l| l.name() == name)
                    .map_or(String::new(), |l| l.value().to_string())
            };
            (label("rule"), label("trigger"))
        })
        .collect()
}

/// Pure: how many of `rows` (`(occurred_at, key)` of the source bucket,
/// oldest first) the rule would replicate, and the oldest one's time. Same
/// filter as the drain: a user object under the source prefix, in the globs.
fn backlog(rule: &ReplicationRule, rows: &[(i64, String)]) -> (i64, Option<i64>) {
    let prefix = normalize_prefix(&rule.source.prefix);
    let globs = compile_rule_globs(rule).ok();
    let mut pending = 0i64;
    let mut oldest = None;
    for (at, key) in rows {
        let in_scope = is_user_object_key(key)
            && key.starts_with(&prefix)
            && globs
                .as_ref()
                .is_some_and(|(inc, exc)| crate::glob_filter::in_scope(key, inc, exc));
        if in_scope {
            pending += 1;
            oldest.get_or_insert(*at);
        }
    }
    (pending, oldest)
}

/// Pure: `(scanned_at, missing_on_dest, checksum_mismatch)` of a settled
/// audit; `None` before the first verdict.
fn parity_gauges(row: &ParityResultRow) -> Option<(i64, i64, i64)> {
    /// The two counts of a `ParityOutcome` the gauges show.
    #[derive(serde::Deserialize)]
    struct Counts {
        missing_on_dest: u64,
        checksum_mismatch: u64,
    }
    let at = row.scanned_at?;
    let c: Counts = serde_json::from_str(row.outcome_json.as_deref()?).ok()?;
    let n = |v: u64| i64::try_from(v).unwrap_or(i64::MAX);
    Some((at, n(c.missing_on_dest), n(c.checksum_mismatch)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config_sections::ReplicationEndpoint;

    fn rule(prefix: &str, exclude: &[&str]) -> ReplicationRule {
        let mut r: ReplicationRule = serde_yaml::from_str(
            "name: r\nsource: {bucket: releases}\ndestination: {bucket: releases-dr}\n",
        )
        .unwrap();
        r.source = ReplicationEndpoint {
            bucket: "releases".into(),
            prefix: prefix.into(),
        };
        r.exclude_globs = exclude.iter().map(|s| s.to_string()).collect();
        r
    }

    fn rows(keys: &[(i64, &str)]) -> Vec<(i64, String)> {
        keys.iter().map(|(t, k)| (*t, k.to_string())).collect()
    }

    #[test]
    fn backlog_counts_only_keys_the_drain_would_replicate() {
        let rows = rows(&[
            (10, "other/a"),              // outside the prefix
            (11, "fw/dir/"),              // directory marker
            (12, "fw/a.bin"),             // pending, oldest in scope
            (13, "fw/skip.tmp"),          // excluded by glob
            (14, "fw/.deltaglider/x.db"), // internal
            (15, "fw/b.bin"),
        ]);
        assert_eq!(backlog(&rule("fw", &["**/*.tmp"]), &rows), (2, Some(12)));
        assert_eq!(backlog(&rule("", &[]), &rows), (4, Some(10)));
        assert_eq!(backlog(&rule("none", &[]), &rows), (0, None));
    }

    fn has_series(g: &IntGaugeVec, name: &str) -> bool {
        series(g).iter().any(|(r, _)| r == name)
    }

    #[test]
    fn refresh_reports_backlog_and_runs_per_rule() {
        use crate::event_outbox::{EventKind, EventSource, NewEvent};
        // The gauges are process-wide statics: a name no other test uses.
        const NAME: &str = "health-refresh-test";
        let db = JobsDb::in_memory("k").unwrap();
        let mut r = rule("", &[]);
        r.name = NAME.into();
        db.listener_cursor_advance(REPLICATION_LISTENER, 0, 0)
            .unwrap();
        for (bucket, key, at) in [
            ("releases", "a", 100),
            ("elsewhere", "c", 120),
            ("releases", "b", 150),
        ] {
            let ev = NewEvent::new(
                EventKind::ObjectCreated,
                bucket,
                key,
                EventSource::S3Api,
                at,
                serde_json::json!({}),
            );
            db.event_outbox_insert(&ev).unwrap();
        }
        // A clean run, then a newer one with errors.
        db.replication_ensure_state(NAME, 0).unwrap();
        let clean = db.replication_begin_run(NAME, 200, "scheduler").unwrap();
        db.replication_finish_run(clean, NAME, "succeeded", 210, Default::default(), 0)
            .unwrap();
        let bad = db.replication_begin_run(NAME, 300, "scheduler").unwrap();
        let totals = crate::replication::state_store::RunTotals {
            errors: 2,
            ..Default::default()
        };
        db.replication_finish_run(bad, NAME, "succeeded", 310, totals, 0)
            .unwrap();

        refresh(&db, std::slice::from_ref(&r), 400);
        let get = |g: &IntGaugeVec| g.with_label_values(&[NAME]).get();
        assert_eq!(get(&PENDING_EVENTS), 2);
        assert_eq!(get(&OLDEST_PENDING_AGE), 300);
        assert_eq!(get(&LAST_RUN_TIMESTAMP), 310);
        assert_eq!(get(&LAST_RUN_ERRORS), 2);
        assert_eq!(get(&LAST_SUCCESS_TIMESTAMP), 210);

        // The rule's own cursor wins over the global one: past event 1,
        // only `b` is pending.
        db.listener_cursor_advance(&rule_listener(NAME), 1, 0)
            .unwrap();
        refresh(&db, std::slice::from_ref(&r), 400);
        assert_eq!(get(&PENDING_EVENTS), 1);
        assert_eq!(get(&OLDEST_PENDING_AGE), 250);

        // A removed rule drops out.
        count(NAME, "event", 1, 0);
        refresh(&db, &[], 400);
        assert!(!has_series(&PENDING_EVENTS, NAME));
        assert!(!has_series(&LAST_RUN_TIMESTAMP, NAME));
        assert!(series(&*OBJECTS_COPIED).iter().all(|(r, _)| r != NAME));
    }

    #[test]
    fn the_reference_page_lists_every_health_metric() {
        let doc = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("docs/product/reference/metrics.md"),
        )
        .unwrap();
        use prometheus::core::Collector;
        let names: Vec<String> = gauges()
            .iter()
            .flat_map(|g| g.desc())
            .chain(OBJECTS_COPIED.desc())
            .chain(FAILURES.desc())
            .map(|d| d.fq_name.clone())
            .collect();
        assert_eq!(names.len(), 10);
        for name in names {
            assert!(
                doc.contains(&format!("`{name}`")),
                "{name} missing in metrics.md"
            );
        }
    }

    #[test]
    fn parity_gauges_read_the_settled_verdict() {
        let row = |scanned_at, json: Option<&str>| ParityResultRow {
            status: "idle".into(),
            scanned_at,
            progress_scanned: 0,
            progress_total: 0,
            outcome_json: json.map(str::to_string),
            last_error: None,
        };
        assert_eq!(parity_gauges(&row(None, None)), None);
        let json = r#"{"rule_name":"r","source_bucket":"a","dest_bucket":"b",
            "source_objects":5,"dest_objects":3,"matched":2,"missing_on_dest":3,
            "orphan_on_dest":0,"checksum_mismatch":1,"unverifiable":0,"truncated":false}"#;
        assert_eq!(parity_gauges(&row(Some(9), Some(json))), Some((9, 3, 1)));
    }
}
