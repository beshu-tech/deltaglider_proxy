// SPDX-License-Identifier: BUSL-1.1

//! Admin diagnostics for the durable object-event outbox.

use super::extract::AdminPath;
use super::{AdminError, AdminState};
use crate::api::admin::extract::{AdminJson, AdminQuery};
use crate::event_delivery::known_status;
use crate::event_outbox::{
    current_unix_seconds, EventOutboxListQuery as DbEventOutboxListQuery, EventOutboxRecord,
    EventOutboxSort, EventOutboxSortOrder, EventOutboxStatusCounts, STATUS_DELIVERED,
    STATUS_NOT_SENT,
};
use axum::extract::State;
use axum::Json;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Debug, Deserialize)]
pub struct EventOutboxQuery {
    pub limit: Option<u32>,
    pub offset: Option<u32>,
    pub status: Option<String>,
    pub sort: Option<String>,
    pub order: Option<String>,
}

/// One endpoint's delivery state, with a readable label for the panel.
#[derive(Debug, Serialize)]
pub struct EndpointDeliveryView {
    pub endpoint_id: String,
    /// Redacted URL or channel; `None` when the endpoint left the config.
    pub label: Option<String>,
    pub status: String,
    pub attempts: i64,
    pub last_error: Option<String>,
    pub updated_at: i64,
}

/// An outbox row plus its per-endpoint delivery state (empty until a target
/// is attempted; Slack rows filtered out by the notify rules stay empty).
#[derive(Debug, Serialize)]
pub struct EventOutboxRowView {
    #[serde(flatten)]
    pub record: EventOutboxRecord,
    pub deliveries: Vec<EndpointDeliveryView>,
}

#[derive(Debug, Serialize)]
pub struct EventOutboxResponse {
    pub rows: Vec<EventOutboxRowView>,
    pub counts: EventOutboxStatusCounts,
    pub total: i64,
    pub limit: u32,
    pub offset: u32,
    pub status: Option<String>,
    pub sort: String,
    pub order: String,
    pub delivery_enabled: bool,
    pub delivery_active: bool,
    /// `disabled` | `no-endpoint` | `active` | `failing` (active, but the
    /// newest delivery on this node failed).
    pub delivery_state: crate::event_delivery::DeliveryState,
    /// The newest delivery error on this node while `failing` (URLs redacted).
    pub last_delivery_error: Option<String>,
    /// Destinations whose URL needs `allow_local`, by name (the section GET masks every URL).
    pub needs_allow_local: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct RequeueEventOutboxRequest {
    pub ids: Vec<i64>,
}

#[derive(Debug, Serialize)]
pub struct RequeueEventOutboxResponse {
    pub requeued: usize,
}

pub async fn list(
    AdminQuery(q): AdminQuery<EventOutboxQuery>,
    State(state): State<Arc<AdminState>>,
) -> Result<Json<EventOutboxResponse>, AdminError> {
    let limit = q.limit.unwrap_or(50).clamp(1, 500);
    let offset = q.offset.unwrap_or(0);
    let status = q.status.map(|s| s.trim().to_ascii_lowercase());
    if let Some(status) = status.as_deref() {
        if !known_status(status) {
            return Err(AdminError::invalid(format!(
                "unknown outbox status: {status}"
            )));
        }
    }
    let sort_raw = q
        .sort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("occurred_at");
    let sort = EventOutboxSort::parse(sort_raw)
        .ok_or_else(|| AdminError::invalid(format!("unknown outbox sort field: {sort_raw}")))?;
    let order_raw = q
        .order
        .as_deref()
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .unwrap_or_else(|| "desc".to_string());
    let order = EventOutboxSortOrder::parse(&order_raw)
        .ok_or_else(|| AdminError::invalid(format!("unknown outbox sort order: {order_raw}")))?;

    let delivery = { state.config.read().await.event_delivery.clone() };
    let last = crate::event_delivery::last_outcome();
    let db = state
        .jobs_db
        .as_ref()
        .ok_or_else(AdminError::no_jobs_db)?
        .lock()
        .await;

    let counts = db.event_outbox_status_counts()?;
    let page = db.event_outbox_list(DbEventOutboxListQuery {
        status: status.as_deref(),
        limit,
        offset,
        sort,
        order,
    })?;

    let ids: Vec<i64> = page.rows.iter().map(|r| r.id).collect();
    let mut deliveries = db.event_deliveries_for_many(&ids)?;
    let labels = crate::event_delivery::endpoint_labels(&delivery);
    let rows = page
        .rows
        .into_iter()
        .map(|mut record| {
            let deliveries: Vec<EndpointDeliveryView> = deliveries
                .remove(&record.id)
                .unwrap_or_default()
                .into_iter()
                .map(|d| EndpointDeliveryView {
                    label: labels.get(&d.endpoint_id).cloned(),
                    endpoint_id: d.endpoint_id,
                    status: d.status,
                    attempts: d.attempts,
                    last_error: d.last_error,
                    updated_at: d.updated_at,
                })
                .collect();
            if record.status == STATUS_DELIVERED && deliveries.is_empty() {
                record.status = STATUS_NOT_SENT.to_string();
            }
            EventOutboxRowView { record, deliveries }
        })
        .collect();

    Ok(Json(EventOutboxResponse {
        rows,
        counts,
        total: page.total,
        limit,
        offset,
        status,
        sort: sort_raw.to_string(),
        order: order_raw,
        delivery_enabled: delivery.enabled,
        delivery_active: delivery.is_active(),
        delivery_state: crate::event_delivery::delivery_state(&delivery, last.as_ref()),
        last_delivery_error: last.filter(|o| !o.ok).and_then(|o| o.error),
        needs_allow_local: delivery.needs_allow_local(),
    }))
}

pub async fn requeue_one(
    AdminPath(id): AdminPath<i64>,
    State(state): State<Arc<AdminState>>,
    headers: axum::http::HeaderMap,
) -> Result<Json<RequeueEventOutboxResponse>, AdminError> {
    let db = state
        .jobs_db
        .as_ref()
        .ok_or_else(AdminError::no_jobs_db)?
        .lock()
        .await;

    let requeued = db.event_outbox_requeue_failed(id, current_unix_seconds())?;

    if !requeued {
        return Err(if db.event_outbox_exists(id)? {
            AdminError::conflict("this event is not failed")
        } else {
            AdminError::gone(crate::admin_entity::AdminEntity::Event)
        });
    }

    audit_requeue(1, &headers);
    Ok(Json(RequeueEventOutboxResponse { requeued: 1 }))
}

pub async fn requeue_many(
    State(state): State<Arc<AdminState>>,
    headers: axum::http::HeaderMap,
    AdminJson(req): AdminJson<RequeueEventOutboxRequest>,
) -> Result<Json<RequeueEventOutboxResponse>, AdminError> {
    if req.ids.is_empty() {
        return Ok(Json(RequeueEventOutboxResponse { requeued: 0 }));
    }
    if req.ids.len() > 500 {
        return Err(AdminError::invalid(
            "cannot requeue more than 500 events at once",
        ));
    }

    let db = state
        .jobs_db
        .as_ref()
        .ok_or_else(AdminError::no_jobs_db)?
        .lock()
        .await;

    let requeued = db.event_outbox_requeue_failed_many(&req.ids, current_unix_seconds())?;

    if requeued > 0 {
        audit_requeue(requeued, &headers);
    }
    Ok(Json(RequeueEventOutboxResponse { requeued }))
}

fn audit_requeue(events: usize, headers: &axum::http::HeaderMap) {
    let target = format!("{events} event(s)");
    crate::audit::audit_log("event_outbox_requeue", "admin", &target, headers, "", "");
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeliveryTestRequest {
    /// The name of a saved destination.
    pub destination: String,
}

#[derive(Debug, Serialize)]
pub struct DeliveryTestResponse {
    /// The receiver took the test event.
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// POST /_/api/admin/event-delivery/test — post one test event to a SAVED
/// destination, also while it or delivery is off. It takes a name and no
/// address, so a stored secret goes only to the receiver it was saved for.
/// `200` with `ok: false` when the receiver did not take it.
pub async fn delivery_test(
    State(state): State<Arc<AdminState>>,
    headers: axum::http::HeaderMap,
    AdminJson(req): AdminJson<DeliveryTestRequest>,
) -> Result<Json<DeliveryTestResponse>, AdminError> {
    let config = { state.config.read().await.event_delivery.clone() };
    let client = crate::event_delivery::HttpWebhookDeliveryClient::default();
    let result = crate::event_delivery::send_test(&client, &config, &req.destination)
        .await
        .ok_or_else(|| AdminError::gone(crate::admin_entity::AdminEntity::Destination))?;
    let name = &req.destination;
    crate::audit::audit_log("event_delivery_test", "admin", name, &headers, "", "");
    Ok(Json(DeliveryTestResponse {
        ok: result.is_ok(),
        error: result.err(),
    }))
}

/// POST /_/api/admin/event-outbox/purge-failed — drop terminal failed rows the
/// listeners have already passed. REFUSES (409) if any failed row sits above the
/// listener-cursor floor — those rows may still be consumed by event-driven
/// replication (the outbox is a shared stream), and purging them would silently
/// drop object events. Requeue those, or wait for replication to drain past them.
pub async fn purge_failed(
    State(state): State<Arc<AdminState>>,
    headers: axum::http::HeaderMap,
) -> Result<Json<PurgeFailedResponse>, AdminError> {
    let db = state
        .jobs_db
        .as_ref()
        .ok_or_else(AdminError::no_jobs_db)?
        .lock()
        .await;

    // Unlike the background pruner, the operator floor ignores cursor staleness:
    // ANY existing listener cursor pins it — a stalled consumer's unconsumed rows
    // must never become purgeable just because it stopped ticking for an hour.
    // EXCEPTION: replication RETIRED (globally disabled or zero rules) — its
    // orphaned cursor row would otherwise pin the floor forever; fall back to
    // the staleness-filtered floor so webhook-only deployments can still purge.
    let replication_retired = {
        let cfg = state.config.read().await;
        !cfg.replication.enabled || cfg.replication.rules.is_empty()
    };
    let min_keep_id = if replication_retired {
        db.event_outbox_min_active_listener_cursor(
            crate::event_outbox::current_unix_seconds(),
            crate::event_delivery::LISTENER_CURSOR_STALE_SECS,
        )
        .unwrap_or(None)
        .unwrap_or(i64::MAX)
    } else {
        db.event_outbox_min_listener_cursor()
            .unwrap_or(None)
            .unwrap_or(i64::MAX)
    };

    let above = db.event_outbox_failed_above_floor(min_keep_id)?;
    if above > 0 {
        return Err(AdminError::conflict(format!(
            "{above} failed event(s) are above the active replication cursor and \
                 may still be consumed — requeue them or wait for replication to drain, \
                 then purge. Refusing to drop unconsumed events."
        )));
    }

    let purged = db.event_outbox_purge_failed(min_keep_id)?;

    crate::audit::audit_log("event_outbox_purge_failed", "admin", "", &headers, "", "");
    Ok(Json(PurgeFailedResponse { purged }))
}

#[derive(serde::Serialize)]
pub struct PurgeFailedResponse {
    pub purged: usize,
}
