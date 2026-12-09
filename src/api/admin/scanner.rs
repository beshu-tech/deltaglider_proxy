// SPDX-License-Identifier: BUSL-1.1

//! Usage scanner handlers: scan_usage, get_usage, plus the
//! O(1) bucket-usage COUNTER (`get_bucket_usage`) and its full-scan
//! `refresh_bucket_usage` (the dashboard bucket scan, joined or started).

use super::path_guard::{AdminBucket, AdminObjectPath};
use crate::api::admin::extract::{AdminJson, AdminQuery};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use serde::Deserialize;
use std::sync::Arc;

use super::{AdminError, AdminState};

#[derive(Deserialize)]
pub struct ScanUsageRequest {
    bucket: AdminBucket,
    prefix: Option<AdminObjectPath>,
}

#[derive(Deserialize)]
pub struct UsageQuery {
    bucket: AdminBucket,
    prefix: Option<AdminObjectPath>,
}

/// POST /_/api/admin/usage/scan — trigger a background usage scan.
pub async fn scan_usage(
    State(state): State<Arc<AdminState>>,
    AdminJson(req): AdminJson<ScanUsageRequest>,
) -> axum::response::Response {
    let bucket = match req.bucket.admit(&state) {
        Ok(b) => b,
        Err(e) => return e.into_response(),
    };
    let prefix = req.prefix.unwrap_or_default().into_string();
    let started =
        state
            .usage_scanner
            .enqueue_scan(bucket.into_string(), prefix, state.s3_state.clone());
    if started {
        (
            StatusCode::ACCEPTED,
            Json(serde_json::json!({"status": "scan_started"})),
        )
            .into_response()
    } else {
        (
            StatusCode::ACCEPTED,
            Json(serde_json::json!({"status": "scan_already_running"})),
        )
            .into_response()
    }
}

/// GET /_/api/admin/usage?bucket=X&prefix=Y — return cached usage entry.
pub async fn get_usage(
    State(state): State<Arc<AdminState>>,
    AdminQuery(q): AdminQuery<UsageQuery>,
) -> impl IntoResponse {
    let bucket = match q.bucket.admit(&state) {
        Ok(b) => b,
        Err(e) => return e.into_response(),
    };
    let prefix = q.prefix.unwrap_or_default();
    match state.usage_scanner.get(&bucket, &prefix) {
        Some(entry) => (StatusCode::OK, Json(serde_json::json!(entry))).into_response(),
        None => {
            // "Not cached yet" is an expected state (no scan has run, or the
            // result expired), NOT an error. Returning 404 made the browser log
            // a red network error for a benign condition. Return 200 with
            // `cached: false` so the client can treat it as "no data yet"
            // without a console trace. (Mirrors the reasoning behind
            // delta_efficiency's 202 — 404/"not found" is the wrong semantic.)
            //
            // A scan that failed a short time ago answers its error, so the
            // client stops polling and shows why (a failed scan caches no
            // result: without this it read as "not yet" until a timeout).
            let scanning = state.usage_scanner.is_scanning(&bucket, &prefix);
            let mut body = serde_json::json!({"cached": false, "scanning": scanning});
            if let Some(error) = state.usage_scanner.failure(&bucket, &prefix) {
                body["error"] = serde_json::Value::String(error);
            }
            (StatusCode::OK, Json(body)).into_response()
        }
    }
}

/// JSON body of the O(1) bucket-usage counter.
fn usage_json(bucket: &str, row: Option<crate::bucket_usage::BucketUsageRow>) -> serde_json::Value {
    match row {
        Some(r) => {
            serde_json::json!({
                "bucket": bucket,
                "object_count": r.object_count,
                "logical_bytes": r.logical_bytes,
                "stored_bytes": r.stored_bytes,
                "savings_percentage": r.savings_pct(),
                "last_scan_at": r.last_scan_at,
                "never_scanned": r.last_scan_at.is_none(),
            })
        }
        // No row yet: report zeros + never_scanned so the UI nudges a Refresh.
        None => serde_json::json!({
            "bucket": bucket,
            "object_count": 0,
            "logical_bytes": 0,
            "stored_bytes": 0,
            "savings_percentage": serde_json::Value::Null,
            "last_scan_at": serde_json::Value::Null,
            "never_scanned": true,
        }),
    }
}

/// GET /_/api/admin/usage/bucket/:bucket — O(1) counter read (no scan).
pub async fn get_bucket_usage(
    State(state): State<Arc<AdminState>>,
    Path(bucket): Path<AdminBucket>,
) -> Result<Json<serde_json::Value>, AdminError> {
    let bucket = bucket.admit(&state)?;
    let Some(usage) = state.s3_state.bucket_usage.as_ref() else {
        return Ok(Json(
            serde_json::json!({"bucket": bucket, "disabled": true}),
        ));
    };
    let row = usage
        .read(&bucket)
        .map_err(|e| AdminError::internal(e.to_string()))?;
    Ok(Json(usage_json(&bucket, row)))
}

/// GET /_/api/admin/usage/buckets — the O(1) counters of every bucket in
/// one answer (the analytics dashboard), instead of one request per bucket.
pub async fn get_all_bucket_usage(
    State(state): State<Arc<AdminState>>,
) -> Result<Json<serde_json::Value>, AdminError> {
    all_usage_json(&state.s3_state)
        .map(Json)
        .map_err(AdminError::internal)
}

/// `{ buckets: [<counter of each bucket>] }`: every bucket the counter
/// knows that a client may address (no transient migrate route, no
/// reserved bucket). A bucket with no counter row is left out; the
/// dashboard shows it as 0, as a `never_scanned` row of zeros.
fn all_usage_json(s3_state: &crate::api::handlers::AppState) -> Result<serde_json::Value, String> {
    let Some(usage) = s3_state.bucket_usage.as_ref() else {
        return Ok(serde_json::json!({"disabled": true}));
    };
    let engine = s3_state.engine.load();
    let registry = engine.bucket_policy_registry();
    let buckets: Vec<serde_json::Value> = usage
        .read_all()
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|(bucket, _)| {
            !crate::bucket_usage::is_transient_bucket(bucket)
                && registry.client_bucket(bucket).is_ok()
        })
        .map(|(bucket, row)| usage_json(&bucket, Some(row)))
        .collect();
    Ok(serde_json::json!({ "buckets": buckets }))
}

/// POST /_/api/admin/usage/refresh?bucket=X — scan the whole bucket and
/// overwrite the counter with ground truth. The scan is a `scan` job
/// (`bucket_scan.rs`): one active per bucket, cancellable like any job and
/// run by the worker, so a second Refresh, a reload or a second admin joins
/// the running scan instead of starting another. Answers when the scan ends.
pub async fn refresh_bucket_usage(
    State(state): State<Arc<AdminState>>,
    headers: axum::http::HeaderMap,
    AdminQuery(q): AdminQuery<UsageQuery>,
) -> Result<Json<serde_json::Value>, AdminError> {
    let bucket = q.bucket.admit(&state)?;
    let Some(usage) = state.s3_state.bucket_usage.as_ref() else {
        return Ok(Json(
            serde_json::json!({"bucket": bucket, "disabled": true}),
        ));
    };
    let end = super::bucket_scan::run_to_end(&state, &headers, &bucket).await?;
    let row = usage
        .read(&bucket)
        .map_err(|e| AdminError::internal(e.to_string()))?;
    refresh_answer(&bucket, row, end)
        .map(Json)
        .map_err(AdminError::internal)
}

/// PURE: the Refresh answer: the counter row. An `estimated` scan (a size it
/// could not read) kept the counter: the answer is the kept row with
/// `estimated: true` and the scan's numbers in `estimate`.
fn refresh_answer(
    bucket: &str,
    row: Option<crate::bucket_usage::BucketUsageRow>,
    end: super::bucket_scan::ScanEnd,
) -> Result<serde_json::Value, String> {
    let result = match end {
        super::bucket_scan::ScanEnd::Failed(e) => return Err(e),
        super::bucket_scan::ScanEnd::Completed(r) => r,
    };
    let estimated = result.as_ref().is_some_and(|r| r.estimated);
    let mut body = usage_json(bucket, row);
    body["estimated"] = serde_json::Value::Bool(estimated);
    if let Some(r) = result.filter(|r| r.estimated) {
        body["estimate"] = serde_json::json!({
            "object_count": r.total_objects,
            "logical_bytes": r.total_original_bytes,
            "stored_bytes": r.total_stored_bytes,
        });
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::admin::bucket_scan::{ScanEnd, ScanResult};
    use crate::usage_scanner::test_support::counted_state;

    fn result(estimated: bool) -> ScanResult {
        ScanResult {
            bucket: "b".into(),
            total_objects: 5,
            total_original_bytes: 500,
            total_stored_bytes: 50,
            total_reference_bytes: 0,
            savings_percentage: 90.0,
            started_at: chrono::Utc::now(),
            completed_at: chrono::Utc::now(),
            duration_ms: 0,
            estimated,
            job_id: 1,
        }
    }

    /// Cockroach scan (accounting.md "Refresh saves HEAD-failure stubs"): an
    /// estimate answers the kept counter, flagged, with the scan's numbers
    /// beside it; a failed scan is an error.
    #[tokio::test]
    async fn the_refresh_answer_flags_an_estimate() {
        let (_state, _fake, _, usage) = counted_state().await;
        usage.apply_delta("b", 3, 300, 30);
        usage.flush_pending();
        let row = || usage.read("b").unwrap();
        let body = refresh_answer("b", row(), ScanEnd::Completed(Some(result(true)))).unwrap();
        assert_eq!(body["estimated"], true, "{body}");
        assert_eq!(body["object_count"], 3, "the kept counter: {body}");
        assert_eq!(body["estimate"]["object_count"], 5, "{body}");
        let body = refresh_answer("b", row(), ScanEnd::Completed(Some(result(false)))).unwrap();
        assert_eq!(body["estimated"], false, "{body}");
        assert!(body.get("estimate").is_none(), "{body}");
        let err = refresh_answer("b", row(), ScanEnd::Failed("boom".into())).unwrap_err();
        assert_eq!(err, "boom");
    }

    /// P8.8a: one request answers the counters of every bucket.
    #[tokio::test]
    async fn all_bucket_counters_in_one_answer() {
        let (state, _fake, _, usage) = counted_state().await;
        usage.apply_delta("b", 3, 300, 30);
        usage.apply_delta("other", 1, 10, 10);
        usage.flush_pending();
        let body = all_usage_json(&state).unwrap();
        let mut rows: Vec<(String, u64)> = body["buckets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r["bucket"].as_str().unwrap().to_string(),
                    r["object_count"].as_u64().unwrap(),
                )
            })
            .collect();
        rows.sort();
        assert_eq!(rows, [("b".to_string(), 3), ("other".to_string(), 1)]);
    }
}
