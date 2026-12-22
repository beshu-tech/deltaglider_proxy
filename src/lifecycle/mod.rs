// SPDX-License-Identifier: BUSL-1.1

//! Delete-only object lifecycle rules.
//!
//! v1 keeps lifecycle intentionally narrow: rules are YAML-authored,
//! disabled by default, previewable through the admin API, and execution
//! deletes through the DeltaGlider engine rather than raw storage.

#[cfg(test)]
mod cost_tests;
pub mod planner;
mod scan_cache;
mod scan_store;
pub mod scheduler;
pub mod worker;

pub use planner::{
    plan_object, rule_selector, Decision, PlanError, PlannedLifecycleAction, SkipReason,
};
pub use worker::{
    begin_run, preview_rule, preview_status, run_begun_rule, run_rule, LifecycleFailure,
    LifecycleRunOutcome, PreviewObject, PreviewStatus,
};

/// PURE: when a rule that has no state row yet first runs on schedule:
/// one tick after the proxy first sees it enabled (an apply, a boot, or a
/// scheduler check). A new rule never runs on the next check: the
/// operator has one tick to preview what it will do.
pub fn first_due_at(now: i64, tick_secs: i64) -> i64 {
    now.saturating_add(tick_secs.max(1))
}

/// Totals of a lifecycle run (the worker's view of its counters).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LifecycleRunTotals {
    pub objects_scanned: i64,
    pub objects_affected: i64,
    pub objects_skipped: i64,
    pub bytes_affected: i64,
    pub errors: i64,
    pub objects_deleted: i64,
    pub objects_moved: i64,
    pub objects_copied: i64,
    pub objects_excluded: i64,
    pub objects_not_due: i64,
}

impl From<LifecycleRunTotals> for crate::config_db::job_store::RunCounters {
    fn from(t: LifecycleRunTotals) -> Self {
        Self {
            scanned: t.objects_scanned,
            processed: t.objects_affected,
            skipped: t.objects_skipped,
            bytes: t.bytes_affected,
            failed: t.errors,
            deleted: t.objects_deleted,
            moved: t.objects_moved,
            copied: t.objects_copied,
            excluded: t.objects_excluded,
            not_due: t.objects_not_due,
            ..Self::default()
        }
    }
}

/// HTTP status for a lifecycle run/preview error. Config-attribute problems
/// (missing `expire_after`, unparseable/out-of-range duration, malformed glob,
/// retain-newest `count is 0`) are `BAD_REQUEST` — the rule is invalid, not the
/// server. A backend that did not answer ([`crate::storage::UNAVAILABLE_TEXT`])
/// is `SERVICE_UNAVAILABLE`. Everything else (list/rewrite/DB/storage
/// failures) is `INTERNAL_SERVER_ERROR`. Pure so the admin handlers map errors without
/// string-matching inline, and so the truth table is unit-tested. Mirrors the
/// project's `classify_sqlite_error` / `classify_s3_error` convention.
pub fn classify_lifecycle_run_error(err: &str) -> axum::http::StatusCode {
    if is_lifecycle_config_validation_error(err) {
        axum::http::StatusCode::BAD_REQUEST
    } else if err.contains(crate::storage::UNAVAILABLE_TEXT) {
        axum::http::StatusCode::SERVICE_UNAVAILABLE
    } else {
        axum::http::StatusCode::INTERNAL_SERVER_ERROR
    }
}

/// The duration fields a lifecycle rule can carry; a `<field>=<val> invalid:` /
/// `out of range:` error from any of them is a config defect, not a runtime
/// fault. Keep in sync with the `format!("{field}=…")` sites in
/// `planner::lifecycle_rule_errors` + `worker` (the only producers).
const LIFECYCLE_DURATION_FIELDS: &[&str] = &[
    "expire_after=",
    "qualify.min_age=",
    "min_age=",
    "protect_younger_than=",
];

/// True iff `err` is a rule-config validation failure (attacker/operator can
/// fix it by editing the rule), not a runtime/IO failure. Signatures come from
/// `planner::lifecycle_rule_errors` + `worker::run_or_preview` +
/// `run_or_preview_retain_newest` + `planner::PlanError::InvalidGlob`:
/// - "lifecycle rule '{}' {kind} action requires expire_after"
/// - "lifecycle rule '{}' {field}={s} invalid: {err}" / " out of range: {err}"
/// - "lifecycle rule '{}' transition destination bucket is empty"
/// - "lifecycle rule name '{}' is duplicated …"
/// - "invalid glob {pattern:?}: {reason}"
/// - "lifecycle rule '{}' retain-newest count is 0 — refusing to run …"
///
/// The duration matchers are ANCHORED to a known `<field>=` token (not the bare
/// " invalid: " / " out of range: " fragment) so a runtime/IO error that merely
/// happens to contain those English words — e.g. an S3 list failure — is NOT
/// misclassified as a client 400.
fn is_lifecycle_config_validation_error(err: &str) -> bool {
    if err.contains("requires expire_after")
        || err.contains("count is 0")
        || err.contains("transition destination bucket is empty")
        || err.contains("is duplicated")
        || err.starts_with("invalid glob")
    {
        return true;
    }
    // Anchored duration error: a known field token followed (later in the
    // string) by the validation marker. Both producers emit `{field}={val}
    // invalid|out of range: …`, so the field token always precedes the marker.
    let has_marker = err.contains(" invalid: ") || err.contains(" out of range: ");
    has_marker
        && LIFECYCLE_DURATION_FIELDS
            .iter()
            .any(|field| err.contains(field))
}

pub fn current_unix_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;

    #[test]
    fn validation_errors_map_to_bad_request() {
        // Each signature the run/preview path emits for a malformed RULE CONFIG
        // must classify as 400 (operator fixable), not 500.
        // These are the ACTUAL strings the producers emit (planner +
        // worker) — field names match the real config keys, not generic
        // placeholders, so the anchored classifier recognises them.
        let cases = [
            "lifecycle rule 'expire-old' delete action requires expire_after",
            "lifecycle rule 'r' expire_after=5x invalid: character 'x' not expected",
            "lifecycle rule 'r' expire_after=999999999d out of range: value out of range",
            "lifecycle rule 'r' qualify.min_age=abc invalid: expected number",
            "lifecycle rule 'r' protect_younger_than=1y out of range: value out of bounds",
            "invalid glob \"[unclosed\": error building glob set",
            "lifecycle rule 'keep-top' retain-newest count is 0 — refusing to run (would delete the whole prefix)",
        ];
        for err in cases {
            assert_eq!(
                classify_lifecycle_run_error(err),
                StatusCode::BAD_REQUEST,
                "should be 400 (validation): {err}"
            );
        }
    }

    #[test]
    fn runtime_errors_map_to_internal_server_error() {
        // Runtime/IO failures (list, rewrite, DB, storage) must stay 500 — the
        // rule config is fine; the server/backend failed.
        let cases = [
            "list lifecycle page 3 failed: Connection refused",
            "could not rewrite lifecycle destination for \"a/b\": empty key",
            "storage error: NoSuchBucket",
            "config db error: SqliteFailure",
            // Adversarial: runtime errors that DO contain the bare validation
            // markers but are NOT lifecycle-config defects. The old unanchored
            // matcher misclassified these as 400.
            "list page failed: parameter invalid: bad continuation token",
            "storage HEAD failed: byte offset out of range: 9999",
            "S3 InvalidArgument: timestamp invalid: malformed",
        ];
        for err in cases {
            assert_eq!(
                classify_lifecycle_run_error(err),
                StatusCode::INTERNAL_SERVER_ERROR,
                "should be 500 (runtime): {err}"
            );
        }
    }

    /// A backend that did not answer is a 503 for a run or a preview, also when the text comes from a list page.
    #[test]
    fn a_backend_that_did_not_answer_maps_to_service_unavailable() {
        let down = crate::deltaglider::EngineError::Storage(
            crate::storage::StorageError::Unavailable("connect: refused".into()),
        );
        let err = format!("list lifecycle page 0 failed: {down}");
        assert_eq!(
            classify_lifecycle_run_error(&err),
            StatusCode::SERVICE_UNAVAILABLE,
            "{err}"
        );
    }

    /// The classifier reads the text of `StorageError::Unavailable`.
    #[test]
    fn the_unavailable_text_is_what_the_error_says() {
        let text = crate::storage::StorageError::Unavailable("x".into()).to_string();
        assert!(text.starts_with(crate::storage::UNAVAILABLE_TEXT), "{text}");
    }

    #[test]
    fn anchored_duration_errors_map_to_bad_request() {
        // Every lifecycle duration-field validation error (field-anchored) is a
        // config defect → 400, across all four duration fields.
        let cases = [
            "lifecycle rule 'r' expire_after=5x invalid: unknown unit 'x'",
            "lifecycle rule 'r' expire_after=999999d out of range: overflow",
            "lifecycle rule 'r' qualify.min_age=2z invalid: unknown unit",
            "lifecycle rule 'r' protect_younger_than=-1 invalid: negative",
        ];
        for err in cases {
            assert_eq!(
                classify_lifecycle_run_error(err),
                StatusCode::BAD_REQUEST,
                "should be 400 (config): {err}"
            );
        }
    }
}
