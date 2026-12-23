// SPDX-License-Identifier: BUSL-1.1

//! The usage API: what the census knows of each bucket and folder.
//!
//! - `GET /_/api/admin/usage`: every bucket: its census row (live), its
//!   newest whole-bucket snapshot and its running whole-bucket scan.
//! - `GET /_/api/admin/usage/{bucket}?prefix=P`: one folder: its snapshot,
//!   the snapshots of the folders directly below it, its running scan and
//!   newest run; for the whole bucket also the census row.
//!
//! A scan starts at `POST /jobs {kind: "scan", params: {bucket, prefix}}`.
//! No read starts one, and no reader keeps a cache.

use super::extract::AdminPath;
use std::collections::BTreeMap;
use std::sync::Arc;

use axum::extract::State;
use axum::Json;
use chrono::{DateTime, Utc};
use serde::Deserialize;

use super::bucket_scan::{lease_key, parse_params, progress_of, RunRef, ScanWhat};
use super::extract::AdminQuery;
use super::path_guard::{AdminBucket, AdminObjectPath};
use super::{AdminError, AdminState};
use crate::census::{CensusRow, Snapshot};
use crate::jobs::Kind;

#[derive(Deserialize)]
pub struct PrefixQuery {
    #[serde(default)]
    prefix: AdminObjectPath,
}

/// PURE: the census row fields of a bucket's answer. No row reads as zeros
/// and `never_scanned`.
fn counter_fields(body: &mut serde_json::Value, row: Option<&CensusRow>) {
    let (count, logical, stored, last) = row.map_or((0, 0, 0, None), |r| {
        (
            r.object_count,
            r.logical_bytes,
            r.stored_bytes,
            r.last_scan_at,
        )
    });
    body["object_count"] = count.into();
    body["logical_bytes"] = logical.into();
    body["stored_bytes"] = stored.into();
    body["savings_percentage"] = crate::census::savings_pct(logical, stored).into();
    body["last_scan_at"] = last.into();
    body["never_scanned"] = last.is_none().into();
}

fn iso(secs: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(secs, 0).unwrap_or_default()
}

/// PURE: the answer for one snapshot at `now` (unix seconds).
fn snapshot_json(s: &Snapshot, now: i64) -> serde_json::Value {
    let t = &s.totals;
    serde_json::json!({
        "prefix": s.prefix,
        "object_count": t.user_visible_count(),
        "logical_bytes": t.original_bytes,
        "stored_bytes": t.stored_bytes,
        "reference_bytes": t.reference_bytes,
        "savings_percentage": t.savings_percentage(),
        "estimated": s.estimated,
        "started_at": iso(s.started_at),
        "scanned_at": iso(s.scanned_at),
        "age_seconds": now.saturating_sub(s.scanned_at).max(0),
        "job_id": s.run_id,
        "totals": t,
    })
}

/// The answer of `bucket` in `buckets`: a new one reads as no row, no scan.
fn slot<'m>(
    buckets: &'m mut BTreeMap<String, serde_json::Value>,
    bucket: &str,
) -> &'m mut serde_json::Value {
    buckets.entry(bucket.to_string()).or_insert_with(|| {
        let mut body = serde_json::json!({ "bucket": bucket, "scan": null, "running": null });
        counter_fields(&mut body, None);
        body
    })
}

fn census_error(e: rusqlite::Error) -> AdminError {
    AdminError::internal(format!("census read failed: {e}"))
}

/// `GET /_/api/admin/usage`: every bucket that a client may address and
/// that the census or a scan knows.
pub async fn get_all_usage(
    State(state): State<Arc<AdminState>>,
) -> Result<Json<serde_json::Value>, AdminError> {
    let Some(census) = state.s3_state.census.as_ref() else {
        return Ok(Json(serde_json::json!({ "disabled": true })));
    };
    let engine = state.s3_state.engine.load();
    let registry = engine.bucket_policy_registry();
    let visible =
        |b: &str| !crate::census::is_transient_bucket(b) && registry.client_bucket(b).is_ok();
    let now = crate::replication::current_unix_seconds();
    // Runs before rows: a scan writes its rows, then settles, so a settled run never shows old rows.
    let active = match &state.jobs_db {
        Some(db) => db.lock().await.jobs().oneoff_active_of_kind(Kind::Scan)?,
        None => Vec::new(),
    };
    let mut buckets: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    for (bucket, row) in census.read_all().map_err(census_error)? {
        if visible(&bucket) {
            counter_fields(slot(&mut buckets, &bucket), Some(&row));
        }
    }
    for (bucket, snap) in census.bucket_snapshots().map_err(census_error)? {
        if visible(&bucket) {
            slot(&mut buckets, &bucket)["scan"] = snapshot_json(&snap, now);
        }
    }
    for run in active {
        match parse_params(run.params.as_deref()) {
            Ok(p) if p.what == ScanWhat::Totals && p.prefix.is_empty() && visible(&p.bucket) => {
                slot(&mut buckets, &p.bucket)["running"] =
                    serde_json::to_value(progress_of(&run)).unwrap_or_default();
            }
            _ => {}
        }
    }
    Ok(Json(serde_json::json!({
        "buckets": buckets.into_values().collect::<Vec<_>>(),
    })))
}

/// `GET /_/api/admin/usage/{bucket}?prefix=P`.
pub async fn get_bucket_usage(
    State(state): State<Arc<AdminState>>,
    AdminPath(bucket): AdminPath<AdminBucket>,
    AdminQuery(q): AdminQuery<PrefixQuery>,
) -> Result<Json<serde_json::Value>, AdminError> {
    let bucket = bucket.admit(&state)?;
    super::require_bucket(&state, &bucket).await?;
    let prefix = q.prefix.into_string();
    let Some(census) = state.s3_state.census.as_ref() else {
        return Ok(Json(
            serde_json::json!({ "bucket": bucket, "prefix": prefix, "disabled": true }),
        ));
    };
    // The run before the rows: a scan writes its rows, then settles (see get_all_usage).
    let run = match &state.jobs_db {
        Some(db) => db.lock().await.jobs().oneoff_latest_by(
            Kind::Scan,
            &lease_key(&bucket, ScanWhat::Totals, &prefix),
            false,
        )?,
        None => None,
    };
    let now = crate::replication::current_unix_seconds();
    let mut body = serde_json::json!({ "bucket": bucket, "prefix": prefix });
    if prefix.is_empty() {
        counter_fields(
            &mut body,
            census.read(&bucket).map_err(census_error)?.as_ref(),
        );
    }
    body["scan"] = match census.snapshot(&bucket, &prefix).map_err(census_error)? {
        Some(s) => snapshot_json(&s, now),
        None => serde_json::Value::Null,
    };
    body["children"] = census
        .child_snapshots(&bucket, &prefix)
        .map_err(census_error)?
        .iter()
        .map(|s| snapshot_json(s, now))
        .collect();
    body["running"] = match run.as_ref().filter(|r| r.status.is_active()) {
        Some(r) => serde_json::to_value(progress_of(r)).unwrap_or_default(),
        None => serde_json::Value::Null,
    };
    body["last_run"] = match &run {
        Some(r) => serde_json::to_value(RunRef::of(r)).unwrap_or_default(),
        None => serde_json::Value::Null,
    };
    Ok(Json(body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deltaglider::SavingsTotals;

    /// A usage handler reads the scan run before the census rows that the
    /// run writes (a scan writes them, then settles). In the other order,
    /// one response showed a settled run with the rows from before it.
    #[test]
    fn usage_handlers_read_the_run_before_the_rows() {
        let src = std::fs::read_to_string("src/api/admin/scanner.rs").unwrap();
        let body = crate::source_scan::prod_head(&src);
        let handlers = [
            (
                "pub async fn get_all_usage(",
                "oneoff_active_of_kind(",
                &["census.read_all(", "census.bucket_snapshots("][..],
            ),
            (
                "pub async fn get_bucket_usage(",
                "oneoff_latest_by(",
                &["census.read(", "census.snapshot(", ".child_snapshots("][..],
            ),
        ];
        for (handler, run, rows) in handlers {
            let start = body.find(handler).expect(handler);
            let end = body[start..]
                .find("\n}\n")
                .map_or(body.len(), |e| start + e);
            let f = &body[start..end];
            let run_at = f
                .find(run)
                .unwrap_or_else(|| panic!("{handler} reads {run}"));
            for row in rows {
                let row_at = f
                    .find(row)
                    .unwrap_or_else(|| panic!("{handler} reads {row}"));
                assert!(run_at < row_at, "{handler} reads {row} before {run}");
            }
        }
    }

    #[test]
    fn a_missing_row_reads_as_zeros_never_scanned() {
        let mut body = serde_json::json!({});
        counter_fields(&mut body, None);
        assert_eq!(
            body,
            serde_json::json!({
                "object_count": 0, "logical_bytes": 0, "stored_bytes": 0,
                "savings_percentage": null, "last_scan_at": null, "never_scanned": true,
            })
        );
        let row = CensusRow {
            object_count: 3,
            logical_bytes: 300,
            stored_bytes: 30,
            last_scan_at: Some(7),
        };
        counter_fields(&mut body, Some(&row));
        assert_eq!(body["never_scanned"], false);
        assert_eq!(body["savings_percentage"], 90.0);
    }

    #[test]
    fn a_snapshot_answers_its_totals_and_age() {
        let s = Snapshot {
            prefix: "v1/".into(),
            totals: SavingsTotals {
                original_bytes: 1000,
                stored_bytes: 100,
                reference_bytes: 60,
                reference_count: 1,
                delta_count: 4,
                ..Default::default()
            },
            estimated: true,
            started_at: 1_700_000_000,
            scanned_at: 1_700_000_010,
            run_id: 9,
        };
        let v = snapshot_json(&s, 1_700_000_070);
        assert_eq!(v["object_count"], 4, "references are not objects");
        assert_eq!(v["age_seconds"], 60);
        assert_eq!(v["savings_percentage"], 90.0);
        assert_eq!(v["estimated"], true);
        assert_eq!(v["job_id"], 9);
        assert_eq!(v["scanned_at"], "2023-11-14T22:13:30Z");
        assert_eq!(v["totals"]["delta_count"], 4);
    }
}
