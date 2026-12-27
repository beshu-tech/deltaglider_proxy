// SPDX-License-Identifier: BUSL-1.1

//! `GET /_/api/admin/storage/status`: the storage-capacity decision.
//!
//! Session-light (any valid session), with two views behind one admin check:
//! an admin gets the full [`CapacityStatus`], every other session the
//! separate [`BrowserView`] (no path, no backend name, no free-space figure).

use std::sync::Arc;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::Json;

use serde::Serialize;

use super::{audit_log, AdminState};
use crate::capacity::{capacity_status, CapacityInputs, CapacityStatus};
use crate::multipart::Unfinished;

/// Read the inputs of the decision from the running process. The spool is
/// read with `would_refuse`: a poll never evicts cached files. Whether it takes a file
/// is the answer of `/_/ready` (one cached probe).
async fn status_now(state: &AdminState) -> CapacityStatus {
    let engine = state.s3_state.engine.load();
    let usable_engine = state.s3_state.engine.load_full();
    let spool_usable = state
        .s3_state
        .backend_health
        .spool_probe(
            move || usable_engine.spool_usable(),
            crate::api::handlers::SPOOL_READY_TIMEOUT,
        )
        .await;
    let watch = crate::disk_watch::installed();
    let reports = watch.as_ref().map(|w| w.last_reports()).unwrap_or_default();
    let spool_dir = engine.spool_dir().dir().display().to_string();
    capacity_status(CapacityInputs {
        reports: &reports,
        monitor_installed: watch.is_some(),
        reports_age_secs: watch.as_ref().and_then(|w| w.last_reports_age_secs()),
        spool_refusal: engine.spool_dir().would_refuse(),
        spool_usable,
        spool_dir: &spool_dir,
        largest_file: engine.max_object_size(),
    })
}

/// What the two cleanup buttons would free now. Admin view only.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Cleanup {
    /// Open uploads that idled for an hour and have no part in flight.
    pub unfinished_uploads: Unfinished,
    /// Spool bytes of cached files that no reader uses.
    pub cached_bytes: u64,
}

/// The admin answer: the decision and the two cleanup counts.
#[derive(Debug, Serialize)]
struct AdminView {
    #[serde(flatten)]
    status: CapacityStatus,
    cleanup: Cleanup,
}

fn cleanup_now(state: &AdminState) -> Cleanup {
    Cleanup {
        unfinished_uploads: state.s3_state.multipart.unfinished(),
        cached_bytes: state.s3_state.engine.load().spool_dir().cached_bytes(),
    }
}

pub async fn storage_status(
    State(state): State<Arc<AdminState>>,
    crate::api::admin::extract::PeerInfo(connect_info): crate::api::admin::extract::PeerInfo,
    headers: HeaderMap,
) -> Response {
    let status = status_now(&state).await;
    if super::auth::request_is_admin_gui(&state, &headers, connect_info.as_ref()) {
        Json(AdminView {
            status,
            cleanup: cleanup_now(&state),
        })
        .into_response()
    } else {
        Json(status.browser_view()).into_response()
    }
}

#[derive(Debug, Serialize)]
pub struct CleanupDone {
    pub removed: u64,
    pub freed_bytes: u64,
}

/// POST `/storage/cleanup/uploads`: remove the unfinished uploads. The
/// request names no upload: the server judges each one when it removes it.
pub async fn cleanup_uploads(
    State(state): State<Arc<AdminState>>,
    headers: HeaderMap,
) -> Json<CleanupDone> {
    let done = state.s3_state.multipart.remove_unfinished();
    audit_log(
        "storage_remove_unfinished_uploads",
        "admin",
        &format!("{} uploads, {} bytes", done.count, done.bytes),
        &headers,
    );
    Json(CleanupDone {
        removed: done.count,
        freed_bytes: done.bytes,
    })
}

/// POST `/storage/cleanup/cache`: drop the cached files that no reader uses.
pub async fn cleanup_cache(
    State(state): State<Arc<AdminState>>,
    headers: HeaderMap,
) -> Json<CleanupDone> {
    let freed = state.s3_state.engine.load().spool_dir().clear_cached();
    audit_log(
        "storage_clear_cached_files",
        "admin",
        &format!("{freed} bytes"),
        &headers,
    );
    Json(CleanupDone {
        removed: 0,
        freed_bytes: freed,
    })
}
