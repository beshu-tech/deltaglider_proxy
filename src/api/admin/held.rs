// SPDX-License-Identifier: BUSL-1.1

//! The rows that a sync merge kept aside: list, restore, discard
//! (`GET /iam/held`, `POST /iam/held/{key}/restore`, `DELETE /iam/held/{key}`).

use axum::{extract::State, http::HeaderMap, http::StatusCode, response::IntoResponse, Json};
use serde::Serialize;
use std::sync::Arc;

use super::extract::AdminPath;
use super::{
    audit_log, trigger_config_sync,
    users::{after_iam_write, rebuild_iam_index},
    AdminError, AdminState, SessionWriter,
};
use crate::config_db::held::HeldRow;

#[derive(Serialize)]
pub struct HeldRowsResponse {
    rows: Vec<HeldRow>,
}

fn gone() -> AdminError {
    AdminError::coded(
        "held_row_gone",
        StatusCode::NOT_FOUND,
        "This change is no longer kept aside: it was restored or discarded.",
    )
}

/// GET /api/admin/iam/held: the rows a sync merge kept aside.
pub async fn list_held_rows(
    State(state): State<Arc<AdminState>>,
) -> Result<Json<HeldRowsResponse>, AdminError> {
    let db = state
        .config_db
        .as_ref()
        .ok_or_else(AdminError::no_config_db)?;
    let rows = db.lock().await.load_held_rows()?;
    Ok(Json(HeldRowsResponse { rows }))
}

/// POST /api/admin/iam/held/{key}/restore: put a kept-aside row back.
pub async fn restore_held_row(
    State(state): State<Arc<AdminState>>,
    SessionWriter(actor): SessionWriter,
    AdminPath(key): AdminPath<String>,
    req_headers: HeaderMap,
) -> Result<impl IntoResponse, AdminError> {
    let db = state
        .config_db
        .as_ref()
        .ok_or_else(AdminError::no_config_db)?;
    let db = db.lock().await;
    let label = db
        .iam_write(&actor, |tx| tx.restore_held_row(&key))?
        .ok_or_else(gone)?;
    let rebuild_result = rebuild_iam_index(&db, &state.iam_state);
    drop(db);
    after_iam_write(
        rebuild_result,
        || trigger_config_sync(&state),
        || audit_log("iam_held_restore", "admin", &label, &req_headers),
    )?;
    Ok(StatusCode::NO_CONTENT)
}

/// DELETE /api/admin/iam/held/{key}: drop a kept-aside row (the admin's tick).
pub async fn discard_held_row(
    State(state): State<Arc<AdminState>>,
    SessionWriter(actor): SessionWriter,
    AdminPath(key): AdminPath<String>,
    req_headers: HeaderMap,
) -> Result<impl IntoResponse, AdminError> {
    let db = state
        .config_db
        .as_ref()
        .ok_or_else(AdminError::no_config_db)?;
    let db = db.lock().await;
    let label = db
        .iam_write(&actor, |tx| tx.discard_held_row(&key))?
        .ok_or_else(gone)?;
    drop(db);
    trigger_config_sync(&state);
    audit_log("iam_held_discard", "admin", &label, &req_headers);
    Ok(StatusCode::NO_CONTENT)
}
