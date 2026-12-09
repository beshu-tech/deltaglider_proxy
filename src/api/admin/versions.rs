// SPDX-License-Identifier: BUSL-1.1

//! `GET /_/api/admin/versions`: every settle counter in one JSON object.

use axum::response::IntoResponse;
use axum::Json;

/// Monotonic, process-local counters, each bumped after its state is live.
/// Tests and tools poll them as a barrier instead of sleeping. Public: the
/// numbers are opaque and leak no state.
pub async fn versions() -> impl IntoResponse {
    Json(serde_json::json!({
        "iam": crate::iam::current_iam_version(),
        "ext_auth": super::external_auth::current_ext_auth_version(),
        "usage_scan": crate::usage_scanner::current_usage_scan_version(),
        "parity": crate::replication::parity::current_parity_version(),
        "replication_event": crate::replication::parity_store::current_replication_event_version(),
    }))
}
