// SPDX-License-Identifier: BUSL-1.1

//! Durable object-event outbox.
//!
//! Request handlers only append facts after successful mutations. Delivery
//! happens from a background dispatcher that claims due rows and never blocks
//! the S3 request path.

use crate::config_db::{ConfigDbError, JobsDb};
use rusqlite::{params, types::Type, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const STATUS_PENDING: &str = "pending";
pub const STATUS_IN_PROGRESS: &str = "in_progress";
pub const STATUS_DELIVERED: &str = "delivered";
pub const STATUS_FAILED: &str = "failed";
/// A delivered row that no endpoint took: no destination selected the event.
pub const STATUS_NOT_SENT: &str = "not_sent";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventOutboxSort {
    Id,
    OccurredAt,
    CreatedAt,
    NextAttemptAt,
    DeliveredAt,
    Attempts,
    Status,
    Kind,
    Bucket,
    Key,
}

impl EventOutboxSort {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "id" => Some(Self::Id),
            "occurred_at" => Some(Self::OccurredAt),
            "created_at" => Some(Self::CreatedAt),
            "next_attempt_at" => Some(Self::NextAttemptAt),
            "delivered_at" => Some(Self::DeliveredAt),
            "attempts" => Some(Self::Attempts),
            "status" => Some(Self::Status),
            "kind" => Some(Self::Kind),
            "bucket" => Some(Self::Bucket),
            "key" | "object_key" => Some(Self::Key),
            _ => None,
        }
    }

    fn column(self) -> &'static str {
        match self {
            Self::Id => "id",
            Self::OccurredAt => "occurred_at",
            Self::CreatedAt => "created_at",
            Self::NextAttemptAt => "next_attempt_at",
            Self::DeliveredAt => "delivered_at",
            Self::Attempts => "attempts",
            Self::Status => "status",
            Self::Kind => "kind",
            Self::Bucket => "bucket",
            Self::Key => "object_key",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventOutboxSortOrder {
    Asc,
    Desc,
}

impl EventOutboxSortOrder {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "asc" | "ascend" => Some(Self::Asc),
            "desc" | "descend" => Some(Self::Desc),
            _ => None,
        }
    }

    fn sql(self) -> &'static str {
        match self {
            Self::Asc => "ASC",
            Self::Desc => "DESC",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventOutboxListQuery<'a> {
    pub status: Option<&'a str>,
    pub limit: u32,
    pub offset: u32,
    pub sort: EventOutboxSort,
    pub order: EventOutboxSortOrder,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EventOutboxPage {
    pub rows: Vec<EventOutboxRecord>,
    pub total: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub enum EventKind {
    ObjectCreated,
    ObjectDeleted,
    ObjectCopied,
    ReplicationObjectCopied,
    LifecycleExpired,
    LifecycleTransitioned,
}

impl EventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ObjectCreated => "ObjectCreated",
            Self::ObjectDeleted => "ObjectDeleted",
            Self::ObjectCopied => "ObjectCopied",
            Self::ReplicationObjectCopied => "ReplicationObjectCopied",
            Self::LifecycleExpired => "LifecycleExpired",
            Self::LifecycleTransitioned => "LifecycleTransitioned",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EventSource {
    S3Api,
    Replication,
    Lifecycle,
}

impl EventSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::S3Api => "s3_api",
            Self::Replication => "replication",
            Self::Lifecycle => "lifecycle",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewEvent {
    pub kind: EventKind,
    pub bucket: String,
    pub key: String,
    pub source: EventSource,
    pub occurred_at: i64,
    pub payload: Value,
}

impl NewEvent {
    pub fn new(
        kind: EventKind,
        bucket: impl Into<String>,
        key: impl Into<String>,
        source: EventSource,
        occurred_at: i64,
        payload: Value,
    ) -> Self {
        Self {
            kind,
            bucket: bucket.into(),
            key: key.into(),
            source,
            occurred_at,
            payload,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EventOutboxRecord {
    pub id: i64,
    pub kind: String,
    pub bucket: String,
    pub key: String,
    pub source: String,
    pub occurred_at: i64,
    pub payload: Value,
    pub status: String,
    pub attempts: i64,
    pub next_attempt_at: Option<i64>,
    pub claimed_by: Option<String>,
    pub claimed_at: Option<i64>,
    pub delivered_at: Option<i64>,
    pub last_error: Option<String>,
    pub created_at: i64,
}

/// One raw-webhook endpoint's delivery state for one outbox row.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EventEndpointDelivery {
    /// Stable, non-secret id of the endpoint URL (see `event_delivery::endpoint_id`).
    pub endpoint_id: String,
    /// `delivered` or `failed`.
    pub status: String,
    pub attempts: i64,
    pub last_error: Option<String>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EventOutboxStatusCounts {
    pub pending: i64,
    pub in_progress: i64,
    pub delivered: i64,
    pub failed: i64,
    pub not_sent: i64,
}

/// One endpoint's outcome in a delivery batch (`error = None`: success).
#[derive(Debug, Clone, PartialEq)]
pub struct EndpointOutcome {
    pub outbox_id: i64,
    pub endpoint_id: String,
    pub error: Option<String>,
}

/// The final state of one outbox row in a delivery batch.
#[derive(Debug, Clone, PartialEq)]
pub enum Settlement {
    Delivered {
        id: i64,
    },
    /// `next_attempt_at = None`: permanently failed; `Some`: retry then.
    Failed {
        id: i64,
        error: String,
        next_attempt_at: Option<i64>,
    },
}

/// The claim reads (E6/F46). Each is served by an index with no sort and no
/// scan of the backlog: `idx_event_outbox_status_due` for the first two
/// (`next_attempt_at IS NULL` is an equality there), the `status` prefix of
/// it for the third (only claimed rows: at most a batch, or a dead claim).
/// `hot_statements_never_scan_or_sort` checks the plans.
pub(crate) const SQL_CLAIM_NEW: &str = "SELECT id, occurred_at FROM event_outbox
     WHERE status = 'pending' AND next_attempt_at IS NULL
     ORDER BY occurred_at ASC, id ASC LIMIT ?1";
pub(crate) const SQL_CLAIM_RETRY: &str = "SELECT id, occurred_at FROM event_outbox
     WHERE status = 'pending' AND next_attempt_at <= ?1
     ORDER BY next_attempt_at ASC, occurred_at ASC, id ASC LIMIT ?2";
pub(crate) const SQL_CLAIM_STALE: &str = "SELECT id, occurred_at FROM event_outbox
     WHERE status = 'in_progress' AND claimed_at <= ?1 LIMIT ?2";

/// The prunes that run at every dispatcher tick. Delivered rows always have
/// `delivered_at` (`SQL_MARK_DELIVERED`), so the count prune orders by it
/// alone, and the partial indexes (named with `INDEXED BY`: without table
/// statistics SQLite prefers `idx_event_outbox_status_due` and sorts) `idx_event_outbox_delivered` and
/// `idx_event_outbox_failed_at` serve all three without a sort.
pub(crate) const SQL_PRUNE_DELIVERED_BEFORE: &str = "DELETE FROM event_outbox
      WHERE id IN (
            SELECT id FROM event_outbox INDEXED BY idx_event_outbox_delivered
             WHERE status = 'delivered' AND delivered_at < ?1 AND id <= ?2
             ORDER BY delivered_at ASC, id ASC
             LIMIT ?3
      )";
pub(crate) const SQL_PRUNE_DELIVERED_OVER_COUNT: &str = "DELETE FROM event_outbox
      WHERE id IN (
            SELECT id FROM event_outbox INDEXED BY idx_event_outbox_delivered
             WHERE status = 'delivered' AND id <= ?1
               AND (delivered_at, id) <= (
                    SELECT delivered_at, id FROM event_outbox INDEXED BY idx_event_outbox_delivered
                     WHERE status = 'delivered'
                     ORDER BY delivered_at DESC, id DESC
                     LIMIT 1 OFFSET ?2)
             ORDER BY delivered_at ASC, id ASC
             LIMIT ?3
      )";
pub(crate) const SQL_PRUNE_FAILED_BEFORE: &str = "DELETE FROM event_outbox
      WHERE id IN (
            SELECT id FROM event_outbox INDEXED BY idx_event_outbox_failed_at
             WHERE status = 'failed' AND failed_at < ?1 AND id <= ?2
             ORDER BY failed_at ASC, id ASC
             LIMIT ?3
      )";

/// Every statement over `event_outbox` whose cost can grow with the backlog,
/// by name. The plan guard (`hot_statements_never_scan_or_sort`) reads this
/// list: a new such statement goes here, and a statement that is not in it
/// has no guard. (A statement by primary key or by a bounded id list, such
/// as the claim `UPDATE`, does not grow with the backlog and is not here.)
#[cfg(test)]
pub(crate) const HOT_STATEMENTS: &[(&str, &str)] = &[
    ("claim new rows", SQL_CLAIM_NEW),
    ("claim due retries", SQL_CLAIM_RETRY),
    ("claim stale claims", SQL_CLAIM_STALE),
    ("prune delivered by age", SQL_PRUNE_DELIVERED_BEFORE),
    ("prune delivered over count", SQL_PRUNE_DELIVERED_OVER_COUNT),
    ("prune failed by age", SQL_PRUNE_FAILED_BEFORE),
    ("mark delivered", SQL_MARK_DELIVERED),
    ("mark failed", SQL_MARK_FAILED),
];

/// Pure: the first `limit` ids of the claim candidates `(occurred_at, id)`,
/// oldest event first (ties by id). The three reads overlap in nothing (their
/// statuses differ), so no id repeats.
pub(crate) fn merge_claim_candidates(mut candidates: Vec<(i64, i64)>, limit: usize) -> Vec<i64> {
    candidates.sort_unstable();
    candidates.dedup();
    candidates.truncate(limit);
    candidates.into_iter().map(|(_, id)| id).collect()
}

const SQL_RECORD_ENDPOINT: &str =
    "INSERT INTO event_deliveries (outbox_id, endpoint_id, status, attempts, last_error, updated_at)
     VALUES (?1, ?2, ?3, 1, ?4, ?5)
     ON CONFLICT(outbox_id, endpoint_id) DO UPDATE SET
       status = excluded.status,
       attempts = attempts + 1,
       last_error = excluded.last_error,
       updated_at = excluded.updated_at";

const SQL_MARK_DELIVERED: &str = "UPDATE event_outbox
    SET status = 'delivered',
        delivered_at = ?,
        claimed_by = NULL,
        claimed_at = NULL,
        next_attempt_at = NULL,
        last_error = NULL
  WHERE id = ?";

const SQL_MARK_FAILED: &str = "UPDATE event_outbox
    SET status = ?,
        next_attempt_at = ?,
        claimed_by = NULL,
        claimed_at = NULL,
        last_error = ?,
        failed_at = ?
  WHERE id = ?";

/// An operator's requeue: the row starts again with a full set of attempts.
/// `next_attempt_at` marks it as asked for ([`SQL_PRUNE_BELOW_FLOOR`] keeps it).
const SQL_REQUEUE_FAILED: &str = "UPDATE event_outbox
    SET status = 'pending',
        attempts = 0,
        next_attempt_at = ?,
        claimed_by = NULL,
        claimed_at = NULL,
        delivered_at = NULL,
        failed_at = NULL,
        last_error = NULL
  WHERE id = ?
    AND status = 'failed'";

/// Only rows that no one waits for: a tried row (`attempts > 0`) and a
/// requeued one (`next_attempt_at` set) wait for delivery to come back.
const SQL_PRUNE_BELOW_FLOOR: &str = "DELETE FROM event_outbox
  WHERE id IN (
        SELECT id FROM event_outbox
         WHERE id <= ?
           AND (status = 'delivered'
                OR (status = 'pending' AND attempts = 0 AND next_attempt_at IS NULL))
         ORDER BY id ASC
         LIMIT ?
  )";

/// When a row became dead: `now` without a retry time, else not yet.
fn failed_at(next_attempt_at: Option<i64>, now: i64) -> Option<i64> {
    next_attempt_at.is_none().then_some(now)
}

/// A failed row with a retry time waits as `pending`; without one it is dead.
fn failed_status(next_attempt_at: Option<i64>) -> &'static str {
    if next_attempt_at.is_some() {
        STATUS_PENDING
    } else {
        STATUS_FAILED
    }
}

pub fn current_unix_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl JobsDb {
    pub fn event_outbox_insert(&self, event: &NewEvent) -> Result<i64, ConfigDbError> {
        let ids = self.event_outbox_insert_many(std::slice::from_ref(event))?;
        ids.first()
            .copied()
            .ok_or_else(|| ConfigDbError::Other("event outbox insert returned no row id".into()))
    }

    /// Insert a batch of outbox events **atomically**.
    ///
    /// All rows commit in a single SQLite transaction
    /// (`unchecked_transaction` + `commit`), so a crash mid-batch can never
    /// leave a partial write — a ~10K-row batch either lands in full or not
    /// at all. Mirrors the atomicity guarantee of
    /// [`event_outbox_requeue_failed_many`](Self::event_outbox_requeue_failed_many).
    /// No schema change; the S3 path still holds the same `JobsDb` tokio
    /// Mutex (a later phase addresses contention).
    pub fn event_outbox_insert_many(&self, events: &[NewEvent]) -> Result<Vec<i64>, ConfigDbError> {
        let tx = self.conn.unchecked_transaction()?;
        let mut ids = Vec::with_capacity(events.len());
        {
            let mut stmt = tx.prepare(
                "INSERT INTO event_outbox
                    (kind, bucket, object_key, source, occurred_at, payload_json, status)
                 VALUES (?, ?, ?, ?, ?, ?, 'pending')",
            )?;
            for event in events {
                let payload_json = serde_json::to_string(&event.payload)
                    .map_err(|e| ConfigDbError::Other(e.to_string()))?;
                let id = stmt.insert(params![
                    event.kind.as_str(),
                    event.bucket,
                    event.key,
                    event.source.as_str(),
                    event.occurred_at,
                    payload_json
                ])?;
                ids.push(id);
            }
        }
        tx.commit()?;
        Ok(ids)
    }

    pub fn event_outbox_recent(&self, limit: u32) -> Result<Vec<EventOutboxRecord>, ConfigDbError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(
            "SELECT id, kind, bucket, object_key, source, occurred_at,
                    payload_json, status, attempts, next_attempt_at,
                    claimed_by, claimed_at, delivered_at, last_error, created_at
               FROM event_outbox
              ORDER BY occurred_at DESC, id DESC
              LIMIT ?",
        )?;
        let rows = stmt
            .query_map(params![limit as i64], event_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn event_outbox_list(
        &self,
        query: EventOutboxListQuery<'_>,
    ) -> Result<EventOutboxPage, ConfigDbError> {
        if query.limit == 0 {
            return Ok(EventOutboxPage {
                rows: Vec::new(),
                total: self.event_outbox_count(query.status)?,
            });
        }
        let filter = query.status.map(status_filter).transpose()?;

        let column = query.sort.column();
        let order = query.order.sql();
        let sql = match filter {
            Some((ref clause, _)) => format!(
                "SELECT id, kind, bucket, object_key, source, occurred_at,
                        payload_json, status, attempts, next_attempt_at,
                        claimed_by, claimed_at, delivered_at, last_error, created_at
                   FROM event_outbox
                  WHERE {clause}
                  ORDER BY {column} {order}, id {order}
                  LIMIT ? OFFSET ?"
            ),
            None => format!(
                "SELECT id, kind, bucket, object_key, source, occurred_at,
                        payload_json, status, attempts, next_attempt_at,
                        claimed_by, claimed_at, delivered_at, last_error, created_at
                   FROM event_outbox
                  ORDER BY {column} {order}, id {order}
                  LIMIT ? OFFSET ?"
            ),
        };

        let mut stmt = self.conn.prepare(&sql)?;
        let rows = match filter {
            Some((_, stored)) => stmt
                .query_map(
                    params![stored, query.limit as i64, query.offset as i64],
                    event_from_row,
                )?
                .collect::<Result<Vec<_>, _>>()?,
            None => stmt
                .query_map(
                    params![query.limit as i64, query.offset as i64],
                    event_from_row,
                )?
                .collect::<Result<Vec<_>, _>>()?,
        };

        Ok(EventOutboxPage {
            rows,
            total: self.event_outbox_count(query.status)?,
        })
    }

    pub fn event_outbox_recent_by_status(
        &self,
        status: &str,
        limit: u32,
    ) -> Result<Vec<EventOutboxRecord>, ConfigDbError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        validate_status(status)?;
        let mut stmt = self.conn.prepare(
            "SELECT id, kind, bucket, object_key, source, occurred_at,
                    payload_json, status, attempts, next_attempt_at,
                    claimed_by, claimed_at, delivered_at, last_error, created_at
               FROM event_outbox
              WHERE status = ?
              ORDER BY occurred_at DESC, id DESC
              LIMIT ?",
        )?;
        let rows = stmt
            .query_map(params![status, limit as i64], event_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn event_outbox_count(&self, status: Option<&str>) -> Result<i64, ConfigDbError> {
        if let Some(status) = status {
            let (clause, stored) = status_filter(status)?;
            return Ok(self.conn.query_row(
                &format!("SELECT count(*) FROM event_outbox WHERE {clause}"),
                params![stored],
                |row| row.get(0),
            )?);
        }
        Ok(self
            .conn
            .query_row("SELECT count(*) FROM event_outbox", [], |row| row.get(0))?)
    }

    /// Highest row id in the outbox, or `None` when it is empty.
    pub fn event_outbox_max_id(&self) -> Result<Option<i64>, ConfigDbError> {
        Ok(self
            .conn
            .query_row("SELECT MAX(id) FROM event_outbox", [], |row| {
                row.get::<_, Option<i64>>(0)
            })?)
    }

    pub fn event_outbox_status_counts(&self) -> Result<EventOutboxStatusCounts, ConfigDbError> {
        let mut counts = EventOutboxStatusCounts {
            pending: 0,
            in_progress: 0,
            delivered: 0,
            failed: 0,
            not_sent: 0,
        };
        let mut stmt = self
            .conn
            .prepare("SELECT status, count(*) FROM event_outbox GROUP BY status")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let status: String = row.get(0)?;
            let count: i64 = row.get(1)?;
            match status.as_str() {
                STATUS_PENDING => counts.pending = count,
                STATUS_IN_PROGRESS => counts.in_progress = count,
                STATUS_DELIVERED => counts.delivered = count,
                STATUS_FAILED => counts.failed = count,
                _ => {}
            }
        }
        counts.not_sent = self.conn.query_row(
            &format!("SELECT count(*) FROM event_outbox WHERE {NOT_SENT_CLAUSE}"),
            params![STATUS_DELIVERED],
            |row| row.get(0),
        )?;
        counts.delivered -= counts.not_sent;
        Ok(counts)
    }

    pub fn event_outbox_claim_due(
        &self,
        claimant: &str,
        now: i64,
        stale_after_secs: i64,
        limit: u32,
    ) -> Result<Vec<EventOutboxRecord>, ConfigDbError> {
        if limit == 0 {
            return Ok(Vec::new());
        }

        let stale_claimed_at = now.saturating_sub(stale_after_secs.max(1));
        // Three indexed reads (new rows, due retries, stale claims), merged
        // here in claim order. One `OR` query made SQLite read the whole
        // backlog and sort it at every tick (80 ms at 500k pending rows).
        let n = i64::from(limit);
        let mut candidates: Vec<(i64, i64)> = Vec::new();
        for (sql, binds) in [
            (SQL_CLAIM_NEW, vec![n]),
            (SQL_CLAIM_RETRY, vec![now, n]),
            (SQL_CLAIM_STALE, vec![stale_claimed_at, n]),
        ] {
            let mut stmt = self.conn.prepare_cached(sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(binds), |row| {
                Ok((row.get::<_, i64>(1)?, row.get::<_, i64>(0)?))
            })?;
            for row in rows {
                candidates.push(row?);
            }
        }
        let ids = merge_claim_candidates(candidates, limit as usize);

        // One transaction for the whole claim: one commit (journal + fsync),
        // not one per row. The commit is `FULL` (one fsync per batch): the
        // claim comes before the posts of the batch, and the sync also
        // covers every earlier frame, the appends. After a power loss no
        // event that left the host is missing, so no later event gets its
        // `event.id` (receivers deduplicate on it).
        self.durable(|conn| {
            let tx = conn.unchecked_transaction()?;
            let mut claimed = Vec::with_capacity(ids.len());
            for id in ids {
                let updated = tx.execute(
                    "UPDATE event_outbox
                    SET status = 'in_progress',
                        attempts = attempts + 1,
                        claimed_by = ?,
                        claimed_at = ?,
                        last_error = NULL
                  WHERE id = ?
                    AND (
                            (
                                status = 'pending'
                            AND (next_attempt_at IS NULL OR next_attempt_at <= ?)
                            )
                         OR (
                                status = 'in_progress'
                            AND claimed_at IS NOT NULL
                            AND claimed_at <= ?
                            )
                    )",
                    params![claimant, now, id, now, stale_claimed_at],
                )?;
                if updated > 0 {
                    if let Some(row) = self.event_outbox_load(id)? {
                        claimed.push(row);
                    }
                }
            }
            tx.commit()?;
            Ok(claimed)
        })
    }

    /// Record one endpoint's outcome for an outbox row (`error = None`: success).
    ///
    /// The commit is `synchronous = FULL` (`JobsDb::durable`): the one caller
    /// saves a Slack post, which cannot be deduplicated, so a power loss
    /// must not lose the record and post the message twice.
    pub fn event_delivery_record(
        &self,
        outbox_id: i64,
        endpoint_id: &str,
        error: Option<&str>,
        now: i64,
    ) -> Result<(), ConfigDbError> {
        let status = if error.is_some() {
            STATUS_FAILED
        } else {
            STATUS_DELIVERED
        };
        self.durable(|conn| {
            Ok(conn.execute(
                SQL_RECORD_ENDPOINT,
                params![outbox_id, endpoint_id, status, error, now],
            )?)
        })?;
        Ok(())
    }

    /// The endpoints that already received each of `outbox_ids`, in one
    /// query (ids with no delivered endpoint are absent).
    pub fn event_delivery_done_endpoints_many(
        &self,
        outbox_ids: &[i64],
    ) -> Result<std::collections::HashMap<i64, std::collections::HashSet<String>>, ConfigDbError>
    {
        let mut out: std::collections::HashMap<i64, std::collections::HashSet<String>> =
            std::collections::HashMap::new();
        for (id, rows) in self.event_deliveries_for_many(outbox_ids)? {
            let done: std::collections::HashSet<String> = rows
                .into_iter()
                .filter(|d| d.status == STATUS_DELIVERED)
                .map(|d| d.endpoint_id)
                .collect();
            if !done.is_empty() {
                out.insert(id, done);
            }
        }
        Ok(out)
    }

    /// Per-endpoint delivery state for several outbox rows in one query,
    /// grouped by outbox id (rows without state are absent).
    pub fn event_deliveries_for_many(
        &self,
        outbox_ids: &[i64],
    ) -> Result<std::collections::HashMap<i64, Vec<EventEndpointDelivery>>, ConfigDbError> {
        let mut out: std::collections::HashMap<i64, Vec<EventEndpointDelivery>> =
            std::collections::HashMap::new();
        if outbox_ids.is_empty() {
            return Ok(out);
        }
        let marks = vec!["?"; outbox_ids.len()].join(",");
        let mut stmt = self.conn.prepare(&format!(
            "SELECT outbox_id, endpoint_id, status, attempts, last_error, updated_at
               FROM event_deliveries WHERE outbox_id IN ({marks})
              ORDER BY outbox_id, endpoint_id"
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(outbox_ids), |r| {
            Ok((
                r.get::<_, i64>(0)?,
                EventEndpointDelivery {
                    endpoint_id: r.get(1)?,
                    status: r.get(2)?,
                    attempts: r.get(3)?,
                    last_error: r.get(4)?,
                    updated_at: r.get(5)?,
                },
            ))
        })?;
        for row in rows {
            let (id, d) = row?;
            out.entry(id).or_default().push(d);
        }
        Ok(out)
    }

    /// Every endpoint's delivery state for one outbox row.
    pub fn event_deliveries_for(
        &self,
        outbox_id: i64,
    ) -> Result<Vec<EventEndpointDelivery>, ConfigDbError> {
        let mut stmt = self.conn.prepare(
            "SELECT endpoint_id, status, attempts, last_error, updated_at
               FROM event_deliveries WHERE outbox_id = ? ORDER BY endpoint_id",
        )?;
        let rows = stmt.query_map(params![outbox_id], |r| {
            Ok(EventEndpointDelivery {
                endpoint_id: r.get(0)?,
                status: r.get(1)?,
                attempts: r.get(2)?,
                last_error: r.get(3)?,
                updated_at: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn event_outbox_mark_delivered(&self, id: i64, now: i64) -> Result<bool, ConfigDbError> {
        let updated = self.conn.execute(SQL_MARK_DELIVERED, params![now, id])?;
        Ok(updated > 0)
    }

    pub fn event_outbox_mark_failed(
        &self,
        id: i64,
        error: &str,
        next_attempt_at: Option<i64>,
        now: i64,
    ) -> Result<bool, ConfigDbError> {
        let updated = self.conn.execute(
            SQL_MARK_FAILED,
            params![
                failed_status(next_attempt_at),
                next_attempt_at,
                error,
                failed_at(next_attempt_at, now),
                id
            ],
        )?;
        Ok(updated > 0)
    }

    /// Settle one delivery batch in ONE transaction: every endpoint outcome
    /// of the batch, then every row's final state. A crash before the commit
    /// leaves the rows `in_progress` without these endpoint outcomes, so the
    /// stale claim reclaims them and delivers them again to every raw
    /// webhook (at-least-once; receivers deduplicate on the event id). A
    /// Slack success is not in `endpoints`: the dispatcher saves it right
    /// after its post, because Slack cannot deduplicate a message.
    pub fn event_outbox_settle_batch(
        &self,
        endpoints: &[EndpointOutcome],
        rows: &[Settlement],
        now: i64,
    ) -> Result<(), ConfigDbError> {
        let tx = self.conn.unchecked_transaction()?;
        {
            let mut record = tx.prepare(SQL_RECORD_ENDPOINT)?;
            for e in endpoints {
                let status = if e.error.is_some() {
                    STATUS_FAILED
                } else {
                    STATUS_DELIVERED
                };
                record.execute(params![e.outbox_id, e.endpoint_id, status, e.error, now])?;
            }
            let mut delivered = tx.prepare(SQL_MARK_DELIVERED)?;
            let mut failed = tx.prepare(SQL_MARK_FAILED)?;
            for row in rows {
                match row {
                    Settlement::Delivered { id } => {
                        delivered.execute(params![now, id])?;
                    }
                    Settlement::Failed {
                        id,
                        error,
                        next_attempt_at,
                    } => {
                        failed.execute(params![
                            failed_status(*next_attempt_at),
                            next_attempt_at,
                            error,
                            failed_at(*next_attempt_at, now),
                            id
                        ])?;
                    }
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// True when the outbox holds a row with this id, in any status.
    pub fn event_outbox_exists(&self, id: i64) -> Result<bool, ConfigDbError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM event_outbox WHERE id = ?)",
            params![id],
            |row| row.get(0),
        )?)
    }

    pub fn event_outbox_requeue_failed(&self, id: i64, now: i64) -> Result<bool, ConfigDbError> {
        let updated = self.conn.execute(SQL_REQUEUE_FAILED, params![now, id])?;
        Ok(updated > 0)
    }

    pub fn event_outbox_requeue_failed_many(
        &self,
        ids: &[i64],
        now: i64,
    ) -> Result<usize, ConfigDbError> {
        let tx = self.conn.unchecked_transaction()?;
        let mut updated = 0;
        {
            let mut stmt = tx.prepare(SQL_REQUEUE_FAILED)?;
            for id in ids {
                updated += stmt.execute(params![now, id])?;
            }
        }
        tx.commit()?;
        Ok(updated)
    }

    /// Delete up to `limit` delivered rows older than `before`. `min_keep_id`
    /// is the prune FLOOR — only rows with `id <= min_keep_id` are eligible, so
    /// the pruner never removes a row a slower listener (event-driven
    /// replication) hasn't consumed yet. Pass `i64::MAX` for no floor (e.g. when
    /// no listeners exist).
    pub fn event_outbox_prune_delivered_before(
        &self,
        before: i64,
        limit: u32,
        min_keep_id: i64,
    ) -> Result<usize, ConfigDbError> {
        if limit == 0 {
            return Ok(0);
        }
        let deleted = self.conn.execute(
            SQL_PRUNE_DELIVERED_BEFORE,
            params![before, min_keep_id, limit as i64],
        )?;
        crate::config_db::reclaim_free_pages(&self.conn);
        Ok(deleted)
    }

    /// Delete delivered rows beyond `max_delivered_rows` (newest kept), bounded
    /// by `limit` per call. `min_keep_id` is the prune FLOOR (see
    /// [`Self::event_outbox_prune_delivered_before`]) — only rows at or below it
    /// are eligible, so a slower listener's unconsumed rows survive.
    pub fn event_outbox_prune_delivered_over_count(
        &self,
        max_delivered_rows: u32,
        limit: u32,
        min_keep_id: i64,
    ) -> Result<usize, ConfigDbError> {
        if limit == 0 {
            return Ok(0);
        }
        let deleted = self.conn.execute(
            SQL_PRUNE_DELIVERED_OVER_COUNT,
            params![min_keep_id, max_delivered_rows as i64, limit as i64],
        )?;
        crate::config_db::reclaim_free_pages(&self.conn);
        Ok(deleted)
    }

    /// Age out terminal `failed` rows that died before `before` (failed_at), bounded
    /// by `limit`. Failed rows (retries exhausted) are otherwise never pruned —
    /// a dead webhook/Slack target would grow the DB unbounded.
    ///
    /// CURSOR FLOOR (`min_keep_id`): the outbox is a shared id-ordered stream that
    /// event-driven REPLICATION also consumes (`event_outbox_since`, no status
    /// filter). A `failed` delivery-row above the replication listener cursor has
    /// NOT been consumed by replication yet — deleting it would silently drop that
    /// object event. So only prune rows at or below the min active listener cursor,
    /// exactly like the delivered pruner.
    pub fn event_outbox_prune_failed_before(
        &self,
        before: i64,
        limit: u32,
        min_keep_id: i64,
    ) -> Result<usize, ConfigDbError> {
        if limit == 0 {
            return Ok(0);
        }
        let deleted = self.conn.execute(
            SQL_PRUNE_FAILED_BEFORE,
            params![before, min_keep_id, limit as i64],
        )?;
        crate::config_db::reclaim_free_pages(&self.conn);
        Ok(deleted)
    }

    /// Count `failed` rows ABOVE the listener-cursor floor (id > min_keep_id) —
    /// i.e. rows an active listener (replication) may still consume. The operator
    /// purge route refuses when this is non-zero so a manual purge can never drop
    /// an unconsumed event.
    pub fn event_outbox_failed_above_floor(
        &self,
        min_keep_id: i64,
    ) -> Result<usize, ConfigDbError> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM event_outbox WHERE status = 'failed' AND id > ?",
            params![min_keep_id],
            |r| r.get(0),
        )?;
        Ok(n as usize)
    }

    /// Operator on-demand purge of terminal `failed` rows AT OR BELOW the listener
    /// floor (`id <= min_keep_id`). Rows above the floor are left for the caller to
    /// refuse — see [`Self::event_outbox_failed_above_floor`]. Returns the count.
    pub fn event_outbox_purge_failed(&self, min_keep_id: i64) -> Result<usize, ConfigDbError> {
        let deleted = self.conn.execute(
            "DELETE FROM event_outbox WHERE status = 'failed' AND id <= ?",
            params![min_keep_id],
        )?;
        crate::config_db::reclaim_free_pages(&self.conn);
        Ok(deleted)
    }

    /// Prune the rows AT OR BELOW the active-listener floor that delivery never
    /// tried (plus delivered ones): those
    /// events have been consumed by every live listener (replication, delivery),
    /// so no one needs them. Unlike the delivered/failed prunes this does NOT
    /// require delivery to be active — it bounds the append-only outbox even
    /// when event delivery is DISABLED, where pending rows are consumed by
    /// replication but never marked delivered (X-ray H14). `min_keep_id` is the
    /// smallest active-listener cursor; pass 0 (no active listeners → nothing
    /// consumed yet) to prune nothing.
    pub fn event_outbox_prune_below_floor(
        &self,
        min_keep_id: i64,
        limit: u32,
    ) -> Result<usize, ConfigDbError> {
        // Guard the i64::MAX sentinel: "no active listener cursor" must NOT mean
        // "prune everything" here. This prune targets rows CONSUMED by a real
        // listener (an advanced cursor); with no such cursor there's nothing to
        // safely prune (delivery's own claim/mark-delivered path handles its
        // rows, and those aren't consumed-pending). The delivered/failed prunes
        // legitimately treat MAX as "no floor" because they gate on terminal
        // status; this one gates on nothing, so it must be conservative.
        if limit == 0 || min_keep_id <= 0 || min_keep_id == i64::MAX {
            return Ok(0);
        }
        let deleted = self
            .conn
            .execute(SQL_PRUNE_BELOW_FLOOR, params![min_keep_id, limit as i64])?;
        crate::config_db::reclaim_free_pages(&self.conn);
        Ok(deleted)
    }

    pub(crate) fn event_outbox_load(
        &self,
        id: i64,
    ) -> Result<Option<EventOutboxRecord>, ConfigDbError> {
        let row = self
            .conn
            .query_row(
                "SELECT id, kind, bucket, object_key, source, occurred_at,
                        payload_json, status, attempts, next_attempt_at,
                        claimed_by, claimed_at, delivered_at, last_error, created_at
                   FROM event_outbox
                  WHERE id = ?",
                params![id],
                event_from_row,
            )
            .optional()?;
        Ok(row)
    }

    // === Per-listener cursor API (event-driven replication, schema v12) ===
    //
    // The outbox is append-only. Each listener (webhook delivery, replication)
    // reads `WHERE id > cursor` and tracks its own high-water `last_event_id`
    // here — it does NOT touch the global `status`/`delivered_at`, so listeners
    // never contend. Ordering is by autoincrement `id` (true arrival order).

    /// Fetch up to `limit` outbox records with `id > after_id`, oldest first.
    /// This is the listener drain query — `id ASC` is the contract compaction
    /// and cursor advancement rely on.
    pub fn event_outbox_since(
        &self,
        after_id: i64,
        limit: u32,
    ) -> Result<Vec<EventOutboxRecord>, ConfigDbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, kind, bucket, object_key, source, occurred_at,
                    payload_json, status, attempts, next_attempt_at,
                    claimed_by, claimed_at, delivered_at, last_error, created_at
               FROM event_outbox
              WHERE id > ?
              ORDER BY id ASC
              LIMIT ?",
        )?;
        let rows = stmt
            .query_map(params![after_id, limit as i64], event_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Names of every listener cursor row that starts with `prefix`.
    pub fn listener_cursor_names_with_prefix(
        &self,
        prefix: &str,
    ) -> Result<Vec<String>, ConfigDbError> {
        let mut stmt = self.conn.prepare(
            "SELECT listener_name FROM listener_cursors WHERE substr(listener_name, 1, ?) = ?",
        )?;
        let names = stmt
            .query_map(params![prefix.len() as i64, prefix], |r| {
                r.get::<_, String>(0)
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(names)
    }

    /// Delete one listener cursor row (a listener that no longer exists must
    /// not pin the prune floor).
    pub fn listener_cursor_delete(&self, listener: &str) -> Result<(), ConfigDbError> {
        self.conn.execute(
            "DELETE FROM listener_cursors WHERE listener_name = ?",
            params![listener],
        )?;
        Ok(())
    }

    /// The listener's current high-water `last_event_id` (0 if it has never
    /// recorded a cursor).
    pub fn listener_cursor_load(&self, listener: &str) -> Result<i64, ConfigDbError> {
        let cursor = self
            .conn
            .query_row(
                "SELECT last_event_id FROM listener_cursors WHERE listener_name = ?",
                params![listener],
                |row| row.get::<_, i64>(0),
            )
            .optional()?;
        Ok(cursor.unwrap_or(0))
    }

    /// Advance the listener cursor to `new_id`. Monotonic: the stored value
    /// never regresses (`MAX(existing, new)`), so a reordered or duplicate
    /// advance can't move the high-water mark backwards.
    pub fn listener_cursor_advance(
        &self,
        listener: &str,
        new_id: i64,
        now: i64,
    ) -> Result<(), ConfigDbError> {
        // `updated_at` tracks when the cursor last ADVANCED, not when it was last
        // touched: only bump it when last_event_id actually increases. A listener
        // that heartbeats every tick without moving its high-water mark (wedged on
        // a poison key) must NOT keep looking "active" — otherwise it pins the
        // webhook prune floor at the wedged id forever and the outbox grows
        // unbounded (H65). A stalled cursor's updated_at ages past
        // LISTENER_CURSOR_STALE_SECS and stops pinning the floor.
        self.conn.execute(
            "INSERT INTO listener_cursors (listener_name, last_event_id, updated_at)
                  VALUES (?, ?, ?)
             ON CONFLICT(listener_name) DO UPDATE SET
                  updated_at    = CASE
                      WHEN excluded.last_event_id > last_event_id THEN excluded.updated_at
                      ELSE updated_at
                  END,
                  last_event_id = MAX(last_event_id, excluded.last_event_id)",
            params![listener, new_id, now],
        )?;
        Ok(())
    }

    /// Load the full cursor row (for surfacing "last event applied at" in the
    /// admin UI). `None` if the listener has no cursor yet.
    pub fn listener_cursor_load_full(
        &self,
        listener: &str,
    ) -> Result<Option<ListenerCursor>, ConfigDbError> {
        let row = self
            .conn
            .query_row(
                "SELECT listener_name, last_event_id, updated_at
                   FROM listener_cursors WHERE listener_name = ?",
                params![listener],
                |row| {
                    Ok(ListenerCursor {
                        listener_name: row.get(0)?,
                        last_event_id: row.get(1)?,
                        updated_at: row.get(2)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    /// The smallest `last_event_id` across ALL listener cursors, or `None` when
    /// there are no cursors. The webhook delivered-row pruner clamps its delete
    /// floor to this so it never removes a row a slower listener (replication)
    /// hasn't consumed yet.
    pub fn event_outbox_min_listener_cursor(&self) -> Result<Option<i64>, ConfigDbError> {
        let min = self
            .conn
            .query_row(
                "SELECT MIN(last_event_id) FROM listener_cursors",
                [],
                |row| row.get::<_, Option<i64>>(0),
            )
            .optional()?
            .flatten();
        Ok(min)
    }

    /// The smallest `last_event_id` across listener cursors that are still
    /// ACTIVE — i.e. whose `updated_at` is within `max_age_secs` of `now`.
    ///
    /// A stuck or dead consumer (replication disabled mid-flight, a permanently
    /// failing rule wedging the watermark, an instance that died holding the
    /// consumer lease) would otherwise pin the pruner's delete floor forever and
    /// let the outbox grow without bound. Ignoring stale cursors lets the pruner
    /// reclaim space once a listener stops making progress; the cost is that a
    /// listener idle longer than `max_age_secs` may have already-delivered rows
    /// pruned out from under it — acceptable because a consumer that far behind
    /// relies on the slow full reconcile to self-heal anyway.
    ///
    /// `None` when no cursor is active (→ no floor; pruner may delete any
    /// delivered row).
    /// The newest `updated_at` (last advance) of any listener cursor.
    pub fn listener_cursor_last_advance(&self) -> Result<Option<i64>, ConfigDbError> {
        Ok(self
            .conn
            .query_row("SELECT MAX(updated_at) FROM listener_cursors", [], |r| {
                r.get::<_, Option<i64>>(0)
            })?)
    }

    pub fn event_outbox_min_active_listener_cursor(
        &self,
        now: i64,
        max_age_secs: i64,
    ) -> Result<Option<i64>, ConfigDbError> {
        let cutoff = now.saturating_sub(max_age_secs);
        let min = self
            .conn
            .query_row(
                "SELECT MIN(last_event_id) FROM listener_cursors WHERE updated_at >= ?",
                params![cutoff],
                |row| row.get::<_, Option<i64>>(0),
            )
            .optional()?
            .flatten();
        Ok(min)
    }
}

/// A listener's cursor row — its high-water `last_event_id` over the outbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListenerCursor {
    pub listener_name: String,
    pub last_event_id: i64,
    pub updated_at: i64,
}

fn event_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<EventOutboxRecord> {
    let payload_json: String = row.get(6)?;
    let payload = serde_json::from_str(&payload_json)
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(6, Type::Text, Box::new(e)))?;
    Ok(EventOutboxRecord {
        id: row.get(0)?,
        kind: row.get(1)?,
        bucket: row.get(2)?,
        key: row.get(3)?,
        source: row.get(4)?,
        occurred_at: row.get(5)?,
        payload,
        status: row.get(7)?,
        attempts: row.get(8)?,
        next_attempt_at: row.get(9)?,
        claimed_by: row.get(10)?,
        claimed_at: row.get(11)?,
        delivered_at: row.get(12)?,
        last_error: row.get(13)?,
        created_at: row.get(14)?,
    })
}

/// A delivered row that no endpoint took (no destination selected the event).
const NOT_SENT_CLAUSE: &str = "status = ? AND NOT EXISTS (
    SELECT 1 FROM event_deliveries d WHERE d.outbox_id = event_outbox.id)";

/// The WHERE clause of a status filter and the one stored status it binds.
/// `delivered` means an endpoint took the row; `not_sent` is the rest of the stored `delivered`.
fn status_filter(status: &str) -> Result<(String, &'static str), ConfigDbError> {
    let delivered_with = |not: &str| {
        format!(
            "status = ? AND {not}EXISTS (
    SELECT 1 FROM event_deliveries d WHERE d.outbox_id = event_outbox.id)"
        )
    };
    match status {
        STATUS_DELIVERED => Ok((delivered_with(""), STATUS_DELIVERED)),
        STATUS_NOT_SENT => Ok((NOT_SENT_CLAUSE.to_string(), STATUS_DELIVERED)),
        STATUS_PENDING => Ok(("status = ?".to_string(), STATUS_PENDING)),
        STATUS_IN_PROGRESS => Ok(("status = ?".to_string(), STATUS_IN_PROGRESS)),
        STATUS_FAILED => Ok(("status = ?".to_string(), STATUS_FAILED)),
        _ => Err(ConfigDbError::Other(format!(
            "invalid event_outbox status: {status}"
        ))),
    }
}

fn validate_status(status: &str) -> Result<(), ConfigDbError> {
    if matches!(
        status,
        STATUS_PENDING | STATUS_IN_PROGRESS | STATUS_DELIVERED | STATUS_FAILED
    ) {
        Ok(())
    } else {
        Err(ConfigDbError::Other(format!(
            "invalid event_outbox status: {status}"
        )))
    }
}

/// Most events one write of the [`append_events`] writer task commits.
const APPEND_BATCH: usize = 1000;

/// Most appends (one per client write, usually one event each) that wait
/// for the writer. A full queue makes the next append wait (backpressure);
/// nothing is dropped.
const APPEND_QUEUE_CAP: usize = 65_536;

/// Appends that found the writer's queue full and had to wait for room.
pub static OUTBOX_QUEUE_FULL: std::sync::LazyLock<prometheus::IntCounter> =
    std::sync::LazyLock::new(|| {
        prometheus::IntCounter::new(
            "deltaglider_outbox_queue_full_total",
            "Object-event appends that waited because the event outbox writer queue was full",
        )
        .expect("valid metric")
    });

/// Events in the writer's queue, not written yet: the events that a crash
/// of the process would lose. Set at each scrape from [`queued_events`].
pub static OUTBOX_QUEUED_EVENTS: std::sync::LazyLock<prometheus::IntGauge> =
    std::sync::LazyLock::new(|| {
        prometheus::IntGauge::new(
            "deltaglider_outbox_queued_events",
            "Object events in the event outbox writer queue, not yet written to the jobs DB (a crash loses them)",
        )
        .expect("valid metric")
    });

/// Events queued for `db`'s writer and not written yet (0 when no writer
/// started). Starts no writer.
pub fn queued_events(db: &std::sync::Arc<tokio::sync::Mutex<JobsDb>>) -> usize {
    let weak = std::sync::Arc::downgrade(db);
    APPENDERS
        .lock()
        .iter()
        .find(|a| a.db.ptr_eq(&weak))
        .map_or(0, |a| a.queued.load(std::sync::atomic::Ordering::SeqCst))
}

/// The writer task of one jobs DB (see [`append_events`]).
struct Appender {
    db: std::sync::Weak<tokio::sync::Mutex<JobsDb>>,
    tx: tokio::sync::mpsc::Sender<Vec<NewEvent>>,
    /// Events handed to the writer and not written yet.
    queued: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// Wakes [`flush_appends`] after each write.
    written: std::sync::Arc<tokio::sync::Notify>,
    /// Whether anything reads this DB's outbox (see [`outbox_has_readers`]).
    readers: std::sync::Arc<Readers>,
}

/// Who reads one DB's outbox. Without a reader, an appended event is only
/// deleted again by the dispatcher's prune, so the append is skipped.
#[derive(Debug)]
struct Readers {
    /// Event delivery is active, or replication has an enabled rule (both
    /// consume events). Set at boot and on every config apply. Until the
    /// first set, `true`: never lose an event to an unknown state.
    config: std::sync::atomic::AtomicBool,
    /// Unix seconds until which a listener cursor counts as active (its
    /// last advance plus `LISTENER_CURSOR_STALE_SECS`). An active cursor
    /// replays the events written while its consumer was off.
    cursor_active_until: std::sync::atomic::AtomicI64,
}

impl Default for Readers {
    fn default() -> Self {
        Self {
            config: std::sync::atomic::AtomicBool::new(true),
            cursor_active_until: std::sync::atomic::AtomicI64::new(0),
        }
    }
}

/// One writer per jobs DB, found by the DB's `Arc` (`AppState` has no
/// field for it: the request path reaches the DB only through the state).
static APPENDERS: std::sync::LazyLock<parking_lot::Mutex<Vec<Appender>>> =
    std::sync::LazyLock::new(Default::default);

type AppenderHandles = (
    tokio::sync::mpsc::Sender<Vec<NewEvent>>,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
    std::sync::Arc<tokio::sync::Notify>,
    std::sync::Arc<Readers>,
);

/// The writer of `db`, started on first use with a queue of `cap` appends.
fn appender(db: &std::sync::Arc<tokio::sync::Mutex<JobsDb>>, cap: usize) -> AppenderHandles {
    let mut all = APPENDERS.lock();
    all.retain(|a| a.db.strong_count() > 0);
    let weak = std::sync::Arc::downgrade(db);
    if let Some(a) = all.iter().find(|a| a.db.ptr_eq(&weak)) {
        return (
            a.tx.clone(),
            a.queued.clone(),
            a.written.clone(),
            a.readers.clone(),
        );
    }
    let (tx, rx) = tokio::sync::mpsc::channel(cap.max(1));
    let queued = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let written = std::sync::Arc::new(tokio::sync::Notify::new());
    let readers = std::sync::Arc::new(Readers::default());
    tokio::spawn(write_appended(
        weak.clone(),
        rx,
        queued.clone(),
        written.clone(),
    ));
    all.push(Appender {
        db: weak,
        tx: tx.clone(),
        queued: queued.clone(),
        written: written.clone(),
        readers: readers.clone(),
    });
    (tx, queued, written, readers)
}

/// The writer task: drains the queue in order, many events per transaction.
/// Each insert runs on a blocking thread (the commit fsyncs), and the next
/// batch waits for it, so outbox ids keep the order of the appends.
async fn write_appended(
    db: std::sync::Weak<tokio::sync::Mutex<JobsDb>>,
    mut rx: tokio::sync::mpsc::Receiver<Vec<NewEvent>>,
    queued: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    written: std::sync::Arc<tokio::sync::Notify>,
) {
    use std::sync::atomic::Ordering::SeqCst;
    while let Some(mut batch) = rx.recv().await {
        while batch.len() < APPEND_BATCH {
            match rx.try_recv() {
                Ok(more) => batch.extend(more),
                Err(_) => break,
            }
        }
        let n = batch.len();
        let Some(db) = db.upgrade() else {
            tracing::warn!("event outbox: the jobs DB is gone; {n} queued event(s) dropped");
            return;
        };
        let guard = db.lock_owned().await;
        let done = tokio::task::spawn_blocking(move || insert_logged(&guard, &batch)).await;
        if let Err(err) = done {
            tracing::warn!("event outbox: the writer of {n} event(s) failed: {err}");
        }
        queued.fetch_sub(n, SeqCst);
        written.notify_waiters();
    }
}

/// Insert `events`; a failure is logged and the events dropped
/// (notifications are best-effort by design).
fn insert_logged(db: &JobsDb, events: &[NewEvent]) {
    if let Err(err) = db.event_outbox_insert_many(events) {
        tracing::warn!(
            "failed to append {} object event(s), first kind={} bucket={} key={:?}: {}",
            events.len(),
            events[0].kind.as_str(),
            events[0].bucket,
            events[0].key,
            err
        );
    }
}

/// Append object events. A client PUT/COPY/DELETE calls this after its
/// write. The events go to a queue that one writer task drains in order,
/// many events per transaction, on a blocking thread. So the request never
/// takes the jobs DB mutex, never waits for a commit, and never runs an
/// fsync on a runtime worker.
///
/// The queue is bounded (65,536 appends). When it is full, the append
/// waits for room (and counts [`OUTBOX_QUEUE_FULL`]); it never drops.
///
/// A crash loses the events still in the queue (owner decision D2). That
/// is usually the last milliseconds of writes, but a jobs DB that cannot
/// keep up lets the queue grow to its cap, so the bound is the queue, not
/// a time: [`OUTBOX_QUEUED_EVENTS`] shows it. [`flush_appends`] writes the
/// queue at a graceful shutdown.
pub async fn append_events(db: &std::sync::Arc<tokio::sync::Mutex<JobsDb>>, events: Vec<NewEvent>) {
    append_events_capped(db, events, APPEND_QUEUE_CAP).await
}

async fn append_events_capped(
    db: &std::sync::Arc<tokio::sync::Mutex<JobsDb>>,
    events: Vec<NewEvent>,
    cap: usize,
) {
    use std::sync::atomic::Ordering::SeqCst;
    use tokio::sync::mpsc::error::TrySendError;
    if events.is_empty() {
        return;
    }
    let (tx, queued, _, readers) = appender(db, cap);
    if !readers.any(current_unix_seconds()) {
        return;
    }
    let n = events.len();
    queued.fetch_add(n, SeqCst);
    // A cut request drops this future at the await below: the guard gives the count back.
    let mut unsent = UnsentCount {
        queued: &queued,
        n,
        armed: true,
    };
    let sent = match tx.try_send(events) {
        Ok(()) => Ok(()),
        Err(TrySendError::Full(events)) => {
            OUTBOX_QUEUE_FULL.inc();
            tx.send(events).await.map_err(|_| ())
        }
        Err(TrySendError::Closed(_)) => Err(()),
    };
    if sent.is_ok() {
        unsent.armed = false;
    } else {
        tracing::warn!("event outbox: the writer has stopped; {n} event(s) dropped");
    }
}

/// Gives back `n` queued events that were never sent (an error, or a dropped future).
struct UnsentCount<'a> {
    queued: &'a std::sync::atomic::AtomicUsize,
    n: usize,
    armed: bool,
}

impl Drop for UnsentCount<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.queued
                .fetch_sub(self.n, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

/// Wait until every event queued by [`append_events`] for `db` is written
/// (graceful shutdown; tests that read the outbox after a write).
pub async fn flush_appends(db: &std::sync::Arc<tokio::sync::Mutex<JobsDb>>) {
    use std::sync::atomic::Ordering::SeqCst;
    let (_, queued, written, _) = appender(db, APPEND_QUEUE_CAP);
    loop {
        let wake = written.notified();
        if queued.load(SeqCst) == 0 {
            return;
        }
        wake.await;
    }
}

impl Readers {
    fn any(&self, now: i64) -> bool {
        use std::sync::atomic::Ordering::SeqCst;
        self.config.load(SeqCst) || now < self.cursor_active_until.load(SeqCst)
    }
}

/// Pure: does `config` turn on a reader of the outbox? Event delivery
/// (enabled with a target) and replication with an enabled rule (every
/// rule consumes events) read it; nothing else does.
pub fn config_has_outbox_readers(config: &crate::config::Config) -> bool {
    config.event_delivery.is_active()
        || (config.replication.enabled && config.replication.rules.iter().any(|r| r.enabled))
}

/// Does anything read `db`'s outbox now? Every emitter (client writes,
/// replication, lifecycle) skips its append when nothing does: the row
/// would only be pruned again.
pub fn outbox_has_readers(db: &std::sync::Arc<tokio::sync::Mutex<JobsDb>>) -> bool {
    appender(db, APPEND_QUEUE_CAP).3.any(current_unix_seconds())
}

/// Record the reader state of `config` for `db` (boot and every config
/// apply). Takes no DB lock: an apply may run while the DB is held.
pub fn set_config_readers(
    db: &std::sync::Arc<tokio::sync::Mutex<JobsDb>>,
    config: &crate::config::Config,
) {
    let on = config_has_outbox_readers(config);
    appender(db, APPEND_QUEUE_CAP)
        .3
        .config
        .store(on, std::sync::atomic::Ordering::SeqCst);
}

/// A listener cursor of `db` advanced (or was created) at `at`: it counts
/// as an active reader for `LISTENER_CURSOR_STALE_SECS` after `at`.
pub fn note_listener_cursor(db: &std::sync::Arc<tokio::sync::Mutex<JobsDb>>, at: i64) {
    appender(db, APPEND_QUEUE_CAP)
        .3
        .cursor_active_until
        .fetch_max(
            at.saturating_add(crate::event_delivery::LISTENER_CURSOR_STALE_SECS),
            std::sync::atomic::Ordering::SeqCst,
        );
}

/// Boot: the reader state of `config`, plus the newest listener-cursor
/// advance in the DB (a cursor active before the restart still replays).
pub async fn init_readers(
    db: &std::sync::Arc<tokio::sync::Mutex<JobsDb>>,
    config: &crate::config::Config,
) {
    set_config_readers(db, config);
    match db.lock().await.listener_cursor_last_advance() {
        Ok(Some(at)) => note_listener_cursor(db, at),
        Ok(None) => {}
        Err(err) => {
            // Unknown: treat the cursor as active for its whole window.
            tracing::warn!("event outbox: listener cursors unreadable: {err}");
            note_listener_cursor(db, current_unix_seconds());
        }
    }
}

/// Write-cost probe for the outbox cost tests: the pages that SQLite wrote
/// to the DB file so far. Each commit writes its changed pages, so N one-row
/// commits write about N times more than one N-row commit.
#[cfg(test)]
pub(crate) fn pages_written(db: &JobsDb) -> i64 {
    let (mut cur, mut hi) = (0i32, 0i32);
    // SAFETY: `handle()` is the open connection of `db`; the call only reads
    // a status counter into two local integers.
    unsafe {
        rusqlite::ffi::sqlite3_db_status(
            db.conn.handle(),
            rusqlite::ffi::SQLITE_DBSTATUS_CACHE_WRITE,
            &mut cur,
            &mut hi,
            0,
        );
    }
    i64::from(cur)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event_at(ts: i64, key: &str) -> NewEvent {
        NewEvent::new(
            EventKind::ObjectCreated,
            "bucket",
            key,
            EventSource::S3Api,
            ts,
            json!({ "size": 123 }),
        )
    }

    #[test]
    fn migration_creates_outbox_table() {
        let db = JobsDb::in_memory("test-pass").unwrap();
        let version: i32 = db
            .conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, crate::config_db::jobs_db::JOBS_SCHEMA_VERSION);

        let count: i64 = db
            .conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'event_outbox'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn insert_and_recent_preserve_payload_order() {
        let db = JobsDb::in_memory("test-pass").unwrap();
        let first = db.event_outbox_insert(&event_at(10, "a")).unwrap();
        let second = db.event_outbox_insert(&event_at(20, "b")).unwrap();
        assert!(second > first);

        let rows = db.event_outbox_recent(10).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].key, "b");
        assert_eq!(rows[0].status, STATUS_PENDING);
        assert_eq!(rows[0].payload, json!({ "size": 123 }));
        assert_eq!(rows[1].key, "a");
    }

    #[test]
    fn insert_many_atomic_and_ordered() {
        // Mirrors `insert_and_recent_preserve_payload_order` but exercises the
        // batched `event_outbox_insert_many` path: N=0 is a no-op, and a
        // multi-row batch commits atomically (all-or-nothing) with ids landing
        // in insertion order.
        let db = JobsDb::in_memory("test-pass").unwrap();

        // N=0: no-op — empty ids, nothing written.
        let ids = db.event_outbox_insert_many(&[]).unwrap();
        assert!(ids.is_empty());
        assert_eq!(db.event_outbox_recent(10).unwrap().len(), 0);

        // N=3: single atomic transaction; ids strictly increasing.
        let events = vec![event_at(10, "a"), event_at(20, "b"), event_at(30, "c")];
        let ids = db.event_outbox_insert_many(&events).unwrap();
        assert_eq!(ids.len(), 3);
        assert!(ids[0] < ids[1] && ids[1] < ids[2]);

        // event_outbox_recent orders newest-first (occurred_at DESC, id DESC).
        let rows = db.event_outbox_recent(10).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].key, "c");
        assert_eq!(rows[1].key, "b");
        assert_eq!(rows[2].key, "a");
        assert_eq!(rows[0].status, STATUS_PENDING);
    }

    /// The claim commit is `FULL`, once per batch: no post of the batch leaves
    /// the host before its rows (and every earlier append) are on disk. An
    /// empty claim writes nothing and runs no fsync.
    #[test]
    fn the_claim_commits_with_full_once_per_batch() {
        use std::sync::atomic::Ordering::Relaxed;
        let db = JobsDb::in_memory("test-pass").unwrap();
        for i in 0..5 {
            db.event_outbox_insert(&event_at(10 + i, &format!("k{i}")))
                .unwrap();
        }
        let before = db.durable_runs.load(Relaxed);
        let claimed = db.event_outbox_claim_due("w", 100, 30, 10).unwrap();
        assert_eq!(claimed.len(), 5);
        assert_eq!(db.durable_runs.load(Relaxed) - before, 1, "one FULL commit");
        let before = db.durable_runs.load(Relaxed);
        assert!(db
            .event_outbox_claim_due("w", 100, 30, 0)
            .unwrap()
            .is_empty());
        assert_eq!(db.durable_runs.load(Relaxed) - before, 0);
    }

    #[test]
    fn claim_due_marks_rows_and_skips_future_retries() {
        let db = JobsDb::in_memory("test-pass").unwrap();
        let due = db.event_outbox_insert(&event_at(10, "due")).unwrap();
        let future = db.event_outbox_insert(&event_at(11, "future")).unwrap();
        db.event_outbox_mark_failed(future, "try later", Some(500), 10)
            .unwrap();

        let claimed = db.event_outbox_claim_due("worker-a", 100, 30, 10).unwrap();
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].id, due);
        assert_eq!(claimed[0].status, STATUS_IN_PROGRESS);
        assert_eq!(claimed[0].attempts, 1);
        assert_eq!(claimed[0].claimed_by.as_deref(), Some("worker-a"));

        let none = db.event_outbox_claim_due("worker-b", 120, 30, 10).unwrap();
        assert!(none.is_empty());

        let stolen = db.event_outbox_claim_due("worker-b", 200, 30, 10).unwrap();
        assert_eq!(stolen.len(), 1);
        assert_eq!(stolen[0].id, due);
        assert_eq!(stolen[0].attempts, 2);
        assert_eq!(stolen[0].claimed_by.as_deref(), Some("worker-b"));
    }

    #[test]
    fn mark_delivered_and_prune_removes_only_old_delivered_rows() {
        let db = JobsDb::in_memory("test-pass").unwrap();
        let old = db.event_outbox_insert(&event_at(10, "old")).unwrap();
        let new = db.event_outbox_insert(&event_at(20, "new")).unwrap();
        let pending = db.event_outbox_insert(&event_at(30, "pending")).unwrap();

        assert!(db.event_outbox_mark_delivered(old, 100).unwrap());
        assert!(db.event_outbox_mark_delivered(new, 300).unwrap());

        let deleted = db
            .event_outbox_prune_delivered_before(200, 100, i64::MAX)
            .unwrap();
        assert_eq!(deleted, 1);

        let rows = db.event_outbox_recent(10).unwrap();
        let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
        assert!(!ids.contains(&old));
        assert!(ids.contains(&new));
        assert!(ids.contains(&pending));
    }

    #[test]
    fn list_supports_status_pagination_and_sorting() {
        let db = JobsDb::in_memory("test-pass").unwrap();
        let first = db.event_outbox_insert(&event_at(10, "a")).unwrap();
        let second = db.event_outbox_insert(&event_at(30, "b")).unwrap();
        let third = db.event_outbox_insert(&event_at(20, "c")).unwrap();
        db.event_outbox_mark_failed(second, "dead", None, 10)
            .unwrap();

        let page = db
            .event_outbox_list(EventOutboxListQuery {
                status: None,
                limit: 2,
                offset: 1,
                sort: EventOutboxSort::OccurredAt,
                order: EventOutboxSortOrder::Desc,
            })
            .unwrap();
        assert_eq!(page.total, 3);
        assert_eq!(
            page.rows.iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![third, first]
        );

        let failed = db
            .event_outbox_list(EventOutboxListQuery {
                status: Some(STATUS_FAILED),
                limit: 10,
                offset: 0,
                sort: EventOutboxSort::Id,
                order: EventOutboxSortOrder::Asc,
            })
            .unwrap();
        assert_eq!(failed.total, 1);
        assert_eq!(failed.rows[0].id, second);
    }

    #[test]
    fn a_delivered_row_with_no_delivery_is_not_sent_in_counts_and_filters() {
        let db = JobsDb::in_memory("test-pass").unwrap();
        let sent = db.event_outbox_insert(&event_at(10, "sent")).unwrap();
        let skipped = db.event_outbox_insert(&event_at(20, "skipped")).unwrap();
        let pending = db.event_outbox_insert(&event_at(30, "pending")).unwrap();
        db.event_delivery_record(sent, "ep", None, 100).unwrap();
        db.event_outbox_mark_delivered(sent, 100).unwrap();
        db.event_outbox_mark_delivered(skipped, 100).unwrap();

        let counts = db.event_outbox_status_counts().unwrap();
        assert_eq!(
            (counts.delivered, counts.not_sent, counts.pending),
            (1, 1, 1)
        );
        let ids = |status: &str| -> Vec<i64> {
            let page = db
                .event_outbox_list(EventOutboxListQuery {
                    status: Some(status),
                    limit: 10,
                    offset: 0,
                    sort: EventOutboxSort::Id,
                    order: EventOutboxSortOrder::Asc,
                })
                .unwrap();
            assert_eq!(page.total, page.rows.len() as i64, "{status}");
            page.rows.iter().map(|r| r.id).collect()
        };
        assert_eq!(ids(STATUS_DELIVERED), vec![sent]);
        assert_eq!(ids(STATUS_NOT_SENT), vec![skipped]);
        assert_eq!(ids(STATUS_PENDING), vec![pending]);
    }

    #[test]
    fn prune_delivered_over_count_keeps_newest_delivered_rows() {
        let db = JobsDb::in_memory("test-pass").unwrap();
        let old = db.event_outbox_insert(&event_at(10, "old")).unwrap();
        let mid = db.event_outbox_insert(&event_at(20, "mid")).unwrap();
        let new = db.event_outbox_insert(&event_at(30, "new")).unwrap();
        let failed = db.event_outbox_insert(&event_at(40, "failed")).unwrap();

        db.event_outbox_mark_delivered(old, 100).unwrap();
        db.event_outbox_mark_delivered(mid, 200).unwrap();
        db.event_outbox_mark_delivered(new, 300).unwrap();
        db.event_outbox_mark_failed(failed, "dead", None, 10)
            .unwrap();

        let deleted = db
            .event_outbox_prune_delivered_over_count(2, 100, i64::MAX)
            .unwrap();
        assert_eq!(deleted, 1);

        let rows = db.event_outbox_recent(10).unwrap();
        let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
        assert!(!ids.contains(&old));
        assert!(ids.contains(&mid));
        assert!(ids.contains(&new));
        assert!(ids.contains(&failed));
    }

    #[test]
    fn requeue_failed_starts_the_attempts_again_and_clears_failure_state() {
        let db = JobsDb::in_memory("test-pass").unwrap();
        let id = db.event_outbox_insert(&event_at(10, "dead")).unwrap();

        let claimed = db.event_outbox_claim_due("worker-a", 100, 30, 10).unwrap();
        assert_eq!(claimed[0].attempts, 1);
        db.event_outbox_mark_failed(id, "webhook exhausted", None, 10)
            .unwrap();

        assert!(db.event_outbox_requeue_failed(id, 200).unwrap());

        let row = db.event_outbox_load(id).unwrap().unwrap();
        assert_eq!(row.status, STATUS_PENDING);
        assert_eq!(row.attempts, 0);
        assert_eq!(row.next_attempt_at, Some(200));
        assert_eq!(row.claimed_by, None);
        assert_eq!(row.claimed_at, None);
        assert_eq!(row.delivered_at, None);
        assert_eq!(row.last_error, None);
    }

    /// #221: a failed row ages from its last failure, not from the write:
    /// an old event that fails again after a requeue stays its full time.
    #[test]
    fn a_failed_row_ages_from_the_moment_it_failed() {
        let db = JobsDb::in_memory("test-pass").unwrap();
        let id = db.event_outbox_insert(&event_at(10, "old")).unwrap();
        let prune = |before| {
            db.event_outbox_prune_failed_before(before, 100, i64::MAX)
                .unwrap()
        };
        db.event_outbox_mark_failed(id, "dead", None, 1_000)
            .unwrap();
        assert!(db.event_outbox_requeue_failed(id, 5_000).unwrap());
        db.event_outbox_mark_failed(id, "dead", None, 5_010)
            .unwrap();
        assert_eq!(prune(5_010), 0, "it failed at 5010");
        assert_eq!(prune(5_011), 1);

        // The batch settle stamps it too.
        let id = db.event_outbox_insert(&event_at(10, "batch")).unwrap();
        let dead = Settlement::Failed {
            id,
            error: "dead".into(),
            next_attempt_at: None,
        };
        db.event_outbox_settle_batch(&[], &[dead], 7_000).unwrap();
        assert_eq!(prune(7_000), 0);
        assert_eq!(prune(7_001), 1);
    }

    /// A requeued row has 0 attempts like a row no one tried, but an operator
    /// waits for it: it stays while delivery is off.
    #[test]
    fn prune_below_floor_keeps_a_requeued_row() {
        let db = JobsDb::in_memory("test-pass").unwrap();
        let one = db.event_outbox_insert(&event_at(10, "one")).unwrap();
        let many = db.event_outbox_insert(&event_at(10, "many")).unwrap();
        for id in [one, many] {
            db.event_outbox_mark_failed(id, "dead", None, 20).unwrap();
        }
        assert!(db.event_outbox_requeue_failed(one, 30).unwrap());
        assert_eq!(db.event_outbox_requeue_failed_many(&[many], 30).unwrap(), 1);
        assert_eq!(db.event_outbox_prune_below_floor(many, 100).unwrap(), 0);
    }

    #[test]
    fn requeue_failed_many_only_touches_dead_rows() {
        let db = JobsDb::in_memory("test-pass").unwrap();
        let failed = db.event_outbox_insert(&event_at(10, "failed")).unwrap();
        let pending = db.event_outbox_insert(&event_at(20, "pending")).unwrap();
        let delivered = db.event_outbox_insert(&event_at(30, "delivered")).unwrap();

        db.event_outbox_mark_failed(failed, "dead", None, 10)
            .unwrap();
        db.event_outbox_mark_delivered(delivered, 150).unwrap();

        let updated = db
            .event_outbox_requeue_failed_many(&[failed, pending, delivered, 9999], 250)
            .unwrap();
        assert_eq!(updated, 1);

        let failed_row = db.event_outbox_load(failed).unwrap().unwrap();
        let pending_row = db.event_outbox_load(pending).unwrap().unwrap();
        let delivered_row = db.event_outbox_load(delivered).unwrap().unwrap();
        assert_eq!(failed_row.status, STATUS_PENDING);
        assert_eq!(failed_row.next_attempt_at, Some(250));
        assert_eq!(pending_row.status, STATUS_PENDING);
        assert_eq!(pending_row.next_attempt_at, None);
        assert_eq!(delivered_row.status, STATUS_DELIVERED);
    }

    #[test]
    fn prune_and_purge_failed_rows_respect_cursor_floor() {
        let db = JobsDb::in_memory("test-pass").unwrap();
        // Three failed rows, ascending id: below, at, above the floor.
        let below = db.event_outbox_insert(&event_at(10, "below")).unwrap();
        let at = db.event_outbox_insert(&event_at(10, "at")).unwrap();
        let above = db.event_outbox_insert(&event_at(10, "above")).unwrap();
        for id in [below, at, above] {
            db.event_outbox_mark_failed(id, "dead", None, 10).unwrap();
        }
        // Floor = `at`: rows with id <= at are prunable; `above` is protected
        // (a listener like replication may still consume it).
        let floor = at;

        // Age-out with the floor: only below+at (old + id<=floor); above survives.
        let pruned = db.event_outbox_prune_failed_before(50, 100, floor).unwrap();
        assert_eq!(
            pruned, 2,
            "below+at prunable; above is protected by the floor"
        );
        assert!(db.event_outbox_load(below).unwrap().is_none());
        assert!(db.event_outbox_load(at).unwrap().is_none());
        assert!(
            db.event_outbox_load(above).unwrap().is_some(),
            "a failed row above the listener cursor must NOT be dropped"
        );

        // The operator purge is gated by the above-floor count.
        assert_eq!(
            db.event_outbox_failed_above_floor(floor).unwrap(),
            1,
            "the `above` row is still there and above the floor"
        );
        // Purge below the floor drops nothing now (below+at already gone) and
        // leaves `above` untouched.
        let purged = db.event_outbox_purge_failed(floor).unwrap();
        assert_eq!(purged, 0);
        assert!(db.event_outbox_load(above).unwrap().is_some());

        // Once the floor advances past `above` (replication drained), it's purgeable.
        assert_eq!(db.event_outbox_failed_above_floor(above).unwrap(), 0);
        assert_eq!(db.event_outbox_purge_failed(above).unwrap(), 1);
        assert!(db.event_outbox_load(above).unwrap().is_none());
    }

    #[test]
    fn listener_cursor_load_advance_monotonic() {
        let db = JobsDb::in_memory("test-pass").unwrap();
        // Absent cursor reads as 0.
        assert_eq!(db.listener_cursor_load("replication").unwrap(), 0);
        db.listener_cursor_advance("replication", 5, 100).unwrap();
        assert_eq!(db.listener_cursor_load("replication").unwrap(), 5);
        // Monotonic: a lower advance does NOT regress the high-water mark.
        db.listener_cursor_advance("replication", 3, 110).unwrap();
        assert_eq!(db.listener_cursor_load("replication").unwrap(), 5);
        db.listener_cursor_advance("replication", 9, 120).unwrap();
        assert_eq!(db.listener_cursor_load("replication").unwrap(), 9);
        // Distinct listeners are independent.
        assert_eq!(db.listener_cursor_load("webhook").unwrap(), 0);
        let full = db
            .listener_cursor_load_full("replication")
            .unwrap()
            .unwrap();
        assert_eq!(full.last_event_id, 9);
        assert_eq!(full.updated_at, 120);
    }

    #[test]
    fn min_active_listener_cursor_ignores_stale_cursors() {
        let db = JobsDb::in_memory("test-pass").unwrap();
        // Two listeners: webhook fresh at id=20 (updated_at=1000), replication
        // stale at id=5 (updated_at=100).
        db.listener_cursor_advance("webhook", 20, 1000).unwrap();
        db.listener_cursor_advance("replication", 5, 100).unwrap();
        // Plain min sees the stale replication cursor → pins the floor at 5.
        assert_eq!(db.event_outbox_min_listener_cursor().unwrap(), Some(5));
        // Active variant at now=1000 with a 60s staleness window: replication
        // (updated_at=100) is stale and ignored; only webhook (1000) counts.
        assert_eq!(
            db.event_outbox_min_active_listener_cursor(1000, 60)
                .unwrap(),
            Some(20)
        );
        // A wide window includes both again.
        assert_eq!(
            db.event_outbox_min_active_listener_cursor(1000, 100_000)
                .unwrap(),
            Some(5)
        );
        // When ALL cursors are stale, there's no floor (None) → pruner is free.
        assert_eq!(
            db.event_outbox_min_active_listener_cursor(100_000, 60)
                .unwrap(),
            None
        );
    }

    #[test]
    fn cursor_updated_at_tracks_advance_not_heartbeat() {
        // H65: updated_at marks when the cursor last ADVANCED, not when it was
        // touched. A zero-advance heartbeat must NOT move updated_at, or a wedged
        // listener looks perpetually "active" and pins the prune floor forever.
        let db = JobsDb::in_memory("test-pass").unwrap();
        db.listener_cursor_advance("replication", 5, 100).unwrap();
        // Zero-advance heartbeat: same id, later now → updated_at stays at 100.
        db.listener_cursor_advance("replication", 5, 5000).unwrap();
        let full = db
            .listener_cursor_load_full("replication")
            .unwrap()
            .unwrap();
        assert_eq!(full.last_event_id, 5);
        assert_eq!(
            full.updated_at, 100,
            "a zero-advance heartbeat must NOT bump updated_at (H65)"
        );
        // A real advance DOES move both.
        db.listener_cursor_advance("replication", 9, 6000).unwrap();
        let full = db
            .listener_cursor_load_full("replication")
            .unwrap()
            .unwrap();
        assert_eq!(full.last_event_id, 9);
        assert_eq!(full.updated_at, 6000, "a real advance bumps updated_at");
    }

    #[test]
    fn stale_cursor_still_pins_operator_purge_floor() {
        let db = JobsDb::in_memory("test-pass").unwrap();
        let below = db.event_outbox_insert(&event_at(10, "below")).unwrap();
        let above = db.event_outbox_insert(&event_at(10, "above")).unwrap();
        for id in [below, above] {
            db.event_outbox_mark_failed(id, "dead", None, 10).unwrap();
        }
        // Cursor between the two rows, last bumped ages ago (stalled consumer).
        db.listener_cursor_advance("replication", below, 100)
            .unwrap();
        // The staleness-filtered floor evaporates (background pruner semantics) …
        assert_eq!(
            db.event_outbox_min_active_listener_cursor(1_000_000, 60 * 60)
                .unwrap(),
            None
        );
        // … but the operator floor (no staleness filter) stays pinned: the
        // unconsumed `above` row still blocks the purge.
        let floor = db
            .event_outbox_min_listener_cursor()
            .unwrap()
            .unwrap_or(i64::MAX);
        assert_eq!(floor, below);
        assert_eq!(db.event_outbox_failed_above_floor(floor).unwrap(), 1);
        assert_eq!(db.event_outbox_purge_failed(floor).unwrap(), 1);
        assert!(
            db.event_outbox_load(above).unwrap().is_some(),
            "the stalled consumer's unconsumed row survives the operator purge"
        );
    }

    #[test]
    fn event_outbox_since_returns_id_ordered_window() {
        let db = JobsDb::in_memory("test-pass").unwrap();
        let a = db.event_outbox_insert(&event_at(10, "a")).unwrap();
        let b = db.event_outbox_insert(&event_at(20, "b")).unwrap();
        let c = db.event_outbox_insert(&event_at(30, "c")).unwrap();
        // Everything after `a` → b, c in id order.
        let rows = db.event_outbox_since(a, 100).unwrap();
        assert_eq!(rows.iter().map(|r| r.id).collect::<Vec<_>>(), vec![b, c]);
        // Cursor at the end → empty.
        assert!(db.event_outbox_since(c, 100).unwrap().is_empty());
        // Limit honored.
        assert_eq!(db.event_outbox_since(0, 1).unwrap().len(), 1);
    }

    #[test]
    fn prune_respects_listener_cursor_floor() {
        let db = JobsDb::in_memory("test-pass").unwrap();
        let a = db.event_outbox_insert(&event_at(10, "a")).unwrap();
        let b = db.event_outbox_insert(&event_at(20, "b")).unwrap();
        // Both delivered long ago.
        db.event_outbox_mark_delivered(a, 1).unwrap();
        db.event_outbox_mark_delivered(b, 1).unwrap();
        // Prune with floor = a (the listener has only consumed up to `a`): only
        // `a` is eligible; `b` survives because the listener hasn't passed it.
        let deleted = db
            .event_outbox_prune_delivered_before(1_000_000, 100, a)
            .unwrap();
        assert_eq!(deleted, 1);
        assert!(db.event_outbox_load(a).unwrap().is_none());
        assert!(db.event_outbox_load(b).unwrap().is_some());
    }

    /// X-ray H14: with delivery DISABLED, PENDING rows below the active-listener
    /// floor (consumed by replication but never delivered) must be prunable, or
    /// the outbox grows without bound. The delivered/failed prunes can't touch
    /// them (they require status=delivered/failed); prune_below_floor can.
    #[test]
    fn prune_below_floor_removes_consumed_pending_rows() {
        let db = JobsDb::in_memory("test-pass").unwrap();
        let a = db.event_outbox_insert(&event_at(10, "a")).unwrap();
        let b = db.event_outbox_insert(&event_at(20, "b")).unwrap();
        let c = db.event_outbox_insert(&event_at(30, "c")).unwrap();
        // All still PENDING (delivery disabled — nothing was delivered).
        // Replication consumed through `b`.
        // Floor = b: a and b are at-or-below → pruned; c survives.
        let deleted = db.event_outbox_prune_below_floor(b, 100).unwrap();
        assert_eq!(deleted, 2, "pending rows <= floor must be pruned");
        assert!(db.event_outbox_load(a).unwrap().is_none());
        assert!(db.event_outbox_load(b).unwrap().is_none());
        assert!(db.event_outbox_load(c).unwrap().is_some());
        // Floor 0 (no active listener has consumed anything) prunes nothing.
        assert_eq!(db.event_outbox_prune_below_floor(0, 100).unwrap(), 0);
    }

    /// Issue #92 review: turning delivery off must not discard the rows
    /// delivery already tried. A failed or retrying row stays for a requeue.
    #[test]
    fn prune_below_floor_keeps_rows_delivery_already_tried() {
        let db = JobsDb::in_memory("test-pass").unwrap();
        let tried = db.event_outbox_insert(&event_at(10, "tried")).unwrap();
        let fresh = db.event_outbox_insert(&event_at(20, "fresh")).unwrap();
        let claimed = db.event_outbox_claim_due("c", 100, 60, 1).unwrap();
        assert_eq!(claimed[0].id, tried);
        db.event_outbox_mark_failed(tried, "endpoint down", Some(200), 10)
            .unwrap();
        assert_eq!(db.event_outbox_prune_below_floor(fresh, 100).unwrap(), 1);
        assert!(db.event_outbox_load(tried).unwrap().is_some());
        assert!(db.event_outbox_load(fresh).unwrap().is_none());
    }

    fn pragma_i64(db: &JobsDb, name: &str) -> i64 {
        db.conn
            .pragma_query_value(None, name, |r| r.get(0))
            .unwrap()
    }

    /// The outbox churns (rows deleted after 24 h): without a vacuum the
    /// file stayed at its peak size, its pages on the freelist (prod: 58,308
    /// of 82,512 pages free). A prune now gives the pages back to the disk.
    #[test]
    fn pruning_outbox_rows_gives_their_pages_back() {
        let dir = tempfile::tempdir().unwrap();
        let db = JobsDb::open_or_create(&dir.path().join("c.db"), "pw").unwrap();
        let pad = "x".repeat(200);
        let events: Vec<NewEvent> = (0..10_000)
            .map(|i| {
                NewEvent::new(
                    EventKind::ObjectCreated,
                    "bucket",
                    format!("dir/key-{i:05}"),
                    EventSource::S3Api,
                    i,
                    json!({ "pad": pad }),
                )
            })
            .collect();
        db.event_outbox_insert_many(&events).unwrap();
        let full = pragma_i64(&db, "page_count");
        let max_id = db.event_outbox_max_id().unwrap().unwrap();
        assert_eq!(
            db.event_outbox_prune_below_floor(max_id, 10_000).unwrap(),
            10_000
        );
        let free = pragma_i64(&db, "freelist_count");
        assert!(
            free < 16,
            "{free} free pages stay in the file after the prune"
        );
        let after = pragma_i64(&db, "page_count");
        assert!(after * 2 < full, "the file kept {after} of {full} pages");
    }

    /// Events queued while the DB was busy are written by the flush that
    /// a graceful shutdown awaits, in order.
    #[tokio::test]
    async fn flush_appends_writes_the_queued_events_in_order() {
        let db = std::sync::Arc::new(tokio::sync::Mutex::new(
            JobsDb::in_memory("test-pass").unwrap(),
        ));
        let held = db.lock().await;
        for k in ["a", "b", "c"] {
            append_events(&db, vec![event_at(1, k)]).await;
        }
        let flush = tokio::spawn({
            let db = db.clone();
            async move { flush_appends(&db).await }
        });
        tokio::task::yield_now().await;
        assert!(
            !flush.is_finished(),
            "the flush returned with events queued"
        );
        drop(held);
        flush.await.unwrap();
        let keys: Vec<String> = db
            .lock()
            .await
            .event_outbox_since(0, 10)
            .unwrap()
            .into_iter()
            .map(|r| r.key)
            .collect();
        assert_eq!(keys, ["a", "b", "c"]);
    }

    /// A failure-ring prune inside a transaction gives its pages back too.
    #[test]
    fn a_failure_ring_prune_in_a_transaction_reclaims_pages() {
        let dir = tempfile::tempdir().unwrap();
        let db = JobsDb::open_or_create(&dir.path().join("c.db"), "pw").unwrap();
        use crate::config_db::job_store::{FailureInsert, RuleKind};
        let big = "x".repeat(4000);
        let fail = |i: usize| FailureInsert {
            run_id: None,
            at: i as i64,
            object_key: "k",
            detail: None,
            error: &big,
        };
        for i in 0..300 {
            db.jobs()
                .rule_record_failure(RuleKind::Replication, "r", fail(i), 1000)
                .unwrap();
        }
        db.atomic(|db| {
            db.jobs()
                .rule_record_failure(RuleKind::Replication, "r", fail(300), 1)
        })
        .unwrap();
        assert_eq!(
            db.jobs()
                .rule_failure_count(RuleKind::Replication, "r", None)
                .unwrap(),
            1
        );
        assert_eq!(pragma_i64(&db, "freelist_count"), 0);
    }

    /// P1.9: a claim of 100 due rows is one transaction. Before, each row was
    /// its own commit (about 100 commits, hundreds of pages written).
    #[test]
    fn claiming_a_batch_is_one_transaction() {
        let dir = tempfile::tempdir().unwrap();
        let db = JobsDb::open_or_create(&dir.path().join("c.db"), "pw").unwrap();
        let events: Vec<NewEvent> = (0..100).map(|i| event_at(i, &format!("k{i}"))).collect();
        db.event_outbox_insert_many(&events).unwrap();
        let before = pages_written(&db);
        let claimed = db.event_outbox_claim_due("c", 1_000, 60, 100).unwrap();
        let pages = pages_written(&db) - before;
        assert_eq!(claimed.len(), 100);
        assert!(
            claimed.iter().all(|r| r.status == STATUS_IN_PROGRESS),
            "every claimed row is in progress"
        );
        assert!(pages <= 10, "one commit for the claim, wrote {pages} pages");
    }

    /// The plan lines of `EXPLAIN QUERY PLAN <sql>`.
    fn plan(db: &JobsDb, sql: &str) -> Vec<String> {
        let mut stmt = db
            .conn
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap();
        let binds = vec![1_000_i64; stmt.parameter_count()];
        stmt.query_map(rusqlite::params_from_iter(binds), |r| r.get::<_, String>(3))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    /// E6/F46 class guard: no statement of the dispatcher tick scans the
    /// outbox or sorts it in a temp B-tree. With a backlog of 500k rows each
    /// of these would cost tens of milliseconds at EVERY tick, under the
    /// shared jobs-DB lock.
    #[test]
    fn hot_statements_never_scan_or_sort() {
        let db = JobsDb::in_memory("test-pass").unwrap();
        for (name, sql) in HOT_STATEMENTS {
            let lines = plan(&db, sql);
            for line in &lines {
                // The count prune finds its cut with one walk of the newest
                // `delivered_max_rows` index entries (`LIMIT 1 OFFSET n`):
                // bounded by the setting, not by the backlog.
                let bounded = *name == "prune delivered over count"
                    && line.starts_with("SCAN event_outbox USING COVERING INDEX");
                assert!(
                    !line.contains("TEMP B-TREE") && (!line.starts_with("SCAN") || bounded),
                    "{name}: {line}\nfull plan: {lines:#?}"
                );
            }
            assert!(
                lines.iter().any(|l| l.contains("SEARCH")),
                "{name}: no SEARCH in {lines:#?}"
            );
        }
    }

    /// The claim serves the same rows in the same order as the one `OR`
    /// query did: due new rows and due retries by event time, stale claims
    /// too; a future retry and a fresh claim are not due.
    #[test]
    fn claim_returns_due_rows_oldest_event_first() {
        let db = JobsDb::in_memory("test-pass").unwrap();
        let ids = db
            .event_outbox_insert_many(&[
                event_at(50, "new-late"),
                event_at(10, "retry-due"),
                event_at(30, "stale"),
                event_at(5, "retry-future"),
                event_at(20, "new-early"),
                event_at(1, "fresh-claim"),
            ])
            .unwrap();
        let set = |sql: &str, id: i64| db.conn.execute(sql, params![id]).unwrap();
        set(
            "UPDATE event_outbox SET next_attempt_at = 90 WHERE id = ?",
            ids[1],
        );
        set(
            "UPDATE event_outbox SET status = 'in_progress', claimed_at = 100 WHERE id = ?",
            ids[2],
        );
        set(
            "UPDATE event_outbox SET next_attempt_at = 5000 WHERE id = ?",
            ids[3],
        );
        set(
            "UPDATE event_outbox SET status = 'in_progress', claimed_at = 990 WHERE id = ?",
            ids[5],
        );
        let claimed = db.event_outbox_claim_due("c", 1_000, 60, 10).unwrap();
        let keys: Vec<_> = claimed.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(keys, ["retry-due", "new-early", "stale", "new-late"]);
        // A limit cuts the same order.
        let db2 = JobsDb::in_memory("test-pass").unwrap();
        db2.event_outbox_insert_many(&[event_at(3, "c"), event_at(1, "a"), event_at(2, "b")])
            .unwrap();
        let two = db2.event_outbox_claim_due("c", 1_000, 60, 2).unwrap();
        assert_eq!(
            two.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(),
            ["a", "b"]
        );
    }

    #[test]
    fn merge_claim_candidates_orders_by_event_time_then_id() {
        assert_eq!(
            merge_claim_candidates(vec![(5, 9), (1, 4), (5, 2), (3, 7)], 3),
            [4, 7, 2]
        );
        assert!(merge_claim_candidates(vec![], 5).is_empty());
    }

    /// Evidence for the PR (run by hand): the claim of one batch, and the
    /// status counts, with a large backlog that has nothing due.
    /// `cargo test --lib --release outbox_claim_cost_at_scale -- --ignored --nocapture`
    #[test]
    #[ignore = "manual: cargo test --lib outbox_claim_cost_at_scale -- --ignored --nocapture"]
    fn outbox_claim_cost_at_scale() {
        let dir = tempfile::tempdir().unwrap();
        let db = JobsDb::open_or_create(&dir.path().join("s.db"), "pw").unwrap();
        let rows: usize = 500_000;
        for chunk in (0..rows).collect::<Vec<_>>().chunks(10_000) {
            let events: Vec<NewEvent> = chunk
                .iter()
                .map(|i| event_at(*i as i64, &format!("k{i}")))
                .collect();
            db.event_outbox_insert_many(&events).unwrap();
        }
        // Every row waits for a retry in the future: nothing is due.
        db.conn
            .execute("UPDATE event_outbox SET next_attempt_at = 4000000000", [])
            .unwrap();
        // The claim of the previous release: one `OR` query.
        let t = std::time::Instant::now();
        let old: Vec<i64> = db
            .conn
            .prepare(
                "SELECT id FROM event_outbox
                  WHERE (status = 'pending' AND (next_attempt_at IS NULL OR next_attempt_at <= ?))
                     OR (status = 'in_progress' AND claimed_at IS NOT NULL AND claimed_at <= ?)
                  ORDER BY occurred_at ASC, id ASC LIMIT ?",
            )
            .unwrap()
            .query_map(params![1_000, 940, 50], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let old_claim = t.elapsed();
        assert!(old.is_empty());
        let t = std::time::Instant::now();
        let claimed = db.event_outbox_claim_due("c", 1_000, 60, 50).unwrap();
        let claim = t.elapsed();
        let t = std::time::Instant::now();
        db.event_outbox_status_counts().unwrap();
        let counts = t.elapsed();
        eprintln!(
            "MEASURE rows={rows} old OR claim(0 due)={old_claim:?} new claim(0 due)={claim:?} status_counts={counts:?}"
        );
        assert!(claimed.is_empty());
    }

    fn shared(db: JobsDb) -> std::sync::Arc<tokio::sync::Mutex<JobsDb>> {
        std::sync::Arc::new(tokio::sync::Mutex::new(db))
    }

    fn outbox_keys(db: &JobsDb) -> Vec<String> {
        db.event_outbox_since(0, 1000)
            .unwrap()
            .into_iter()
            .map(|r| r.key)
            .collect()
    }

    /// P4.1: an append never writes on the caller's task, even with the DB
    /// free and nothing queued. Before, that case inserted (and committed,
    /// with its fsync) inline on the request's runtime worker.
    #[tokio::test]
    async fn an_append_never_writes_on_the_request_task() {
        let db = shared(JobsDb::in_memory("pw").unwrap());
        append_events(&db, vec![event_at(1, "a")]).await;
        // Single-threaded runtime: the writer has not run yet.
        assert!(
            outbox_keys(&db.try_lock().unwrap()).is_empty(),
            "the append wrote inline on the request task"
        );
        flush_appends(&db).await;
        assert_eq!(outbox_keys(&*db.lock().await), ["a"]);
    }

    /// A full queue makes the append wait (and counts it); it drops
    /// nothing, and the ids keep the order of the appends.
    #[tokio::test]
    async fn a_full_queue_waits_and_drops_nothing() {
        let db = shared(JobsDb::in_memory("pw").unwrap());
        let held = db.lock().await; // the writer blocks on the DB
        let full_before = OUTBOX_QUEUE_FULL.get();
        append_events_capped(&db, vec![event_at(1, "k0")], 2).await;
        tokio::task::yield_now().await; // the writer takes k0, then blocks
        for i in 1..=2 {
            append_events_capped(&db, vec![event_at(1, &format!("k{i}"))], 2).await;
        }
        let db2 = db.clone();
        let waiting = tokio::spawn(async move {
            append_events_capped(&db2, vec![event_at(1, "k3")], 2).await;
        });
        // Room appears only when the writer moves, and it waits for `held`.
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert!(!waiting.is_finished(), "the append did not wait for room");
        assert!(OUTBOX_QUEUE_FULL.get() > full_before, "not counted");
        drop(held);
        waiting.await.unwrap();
        flush_appends(&db).await;
        assert_eq!(outbox_keys(&*db.lock().await), ["k0", "k1", "k2", "k3"]);
    }

    /// A request cut while its append waits for room gives its count back:
    /// the flush then sees 0 and a stop does not wait for events that never queued.
    #[tokio::test]
    async fn a_cut_append_gives_its_count_back() {
        let db = shared(JobsDb::in_memory("pw").unwrap());
        let held = db.lock().await;
        append_events_capped(&db, vec![event_at(1, "k0")], 2).await;
        tokio::task::yield_now().await;
        for i in 1..=2 {
            append_events_capped(&db, vec![event_at(1, &format!("k{i}"))], 2).await;
        }
        assert_eq!(queued_events(&db), 3);
        // The queue is full: this append waits, and is dropped there.
        let cut = tokio::time::timeout(
            std::time::Duration::from_millis(50),
            append_events_capped(&db, vec![event_at(1, "cut")], 2),
        )
        .await;
        assert!(cut.is_err(), "the append did not wait");
        assert_eq!(queued_events(&db), 3, "the cut append leaked its count");
        drop(held);
        flush_appends(&db).await;
        assert_eq!(queued_events(&db), 0);
        assert_eq!(outbox_keys(&*db.lock().await), ["k0", "k1", "k2"]);
    }

    /// The gauge source: the events queued and not written yet, which a
    /// crash would lose. It grows while the writer waits for the DB.
    #[tokio::test]
    async fn queued_events_counts_what_a_crash_would_lose() {
        let db = shared(JobsDb::in_memory("pw").unwrap());
        assert_eq!(queued_events(&db), 0);
        let held = db.lock().await; // the writer blocks on the DB
        for i in 0..3 {
            append_events(&db, vec![event_at(1, &format!("k{i}"))]).await;
        }
        assert_eq!(queued_events(&db), 3);
        drop(held);
        flush_appends(&db).await;
        assert_eq!(queued_events(&db), 0);
    }

    /// P4.2: with no reader the append writes nothing; a reader turns it on.
    #[tokio::test]
    async fn an_append_without_a_reader_writes_nothing() {
        let db = shared(JobsDb::in_memory("pw").unwrap());
        let mut config = crate::config::Config::default();
        set_config_readers(&db, &config);
        assert!(!outbox_has_readers(&db));
        append_events(&db, vec![event_at(1, "off")]).await;
        flush_appends(&db).await;
        assert!(outbox_keys(&*db.lock().await).is_empty());

        config.event_delivery.enabled = true;
        config.event_delivery.destinations =
            vec![crate::config_sections::EventDestination::webhook(
                "hook",
                "https://hook.example/x",
            )];
        set_config_readers(&db, &config);
        append_events(&db, vec![event_at(1, "on")]).await;
        flush_appends(&db).await;
        assert_eq!(outbox_keys(&*db.lock().await), ["on"]);
    }

    /// A listener cursor that advanced within the stale window is a reader
    /// (a quick re-enable of replication replays from it); an older one is
    /// not. Boot reads it from the DB.
    #[tokio::test]
    async fn an_active_listener_cursor_is_a_reader() {
        let db = shared(JobsDb::in_memory("pw").unwrap());
        let config = crate::config::Config::default();
        let now = current_unix_seconds();
        let stale = crate::event_delivery::LISTENER_CURSOR_STALE_SECS;
        db.lock()
            .await
            .listener_cursor_advance("replication", 1, now - stale - 10)
            .unwrap();
        init_readers(&db, &config).await;
        assert!(!outbox_has_readers(&db), "a stale cursor reads nothing");
        db.lock()
            .await
            .listener_cursor_advance("replication", 2, now - 10)
            .unwrap();
        init_readers(&db, &config).await;
        assert!(outbox_has_readers(&db), "a live cursor reads");
    }

    #[test]
    fn config_has_outbox_readers_truth_table() {
        use crate::config::Config;
        let mut c = Config::default();
        assert!(!config_has_outbox_readers(&c), "default install");
        c.event_delivery.enabled = true;
        assert!(!config_has_outbox_readers(&c), "delivery without a target");
        c.event_delivery.destinations = vec![crate::config_sections::EventDestination::webhook(
            "hook",
            "https://hook.example/x",
        )];
        assert!(config_has_outbox_readers(&c));
        let mut c = Config::default();
        c.replication.enabled = true;
        assert!(!config_has_outbox_readers(&c), "replication with no rule");
        let rule: crate::config_sections::ReplicationRule =
            serde_yaml::from_str("name: r\nsource: {bucket: a}\ndestination: {bucket: b}\n")
                .unwrap();
        c.replication.rules = vec![rule.clone()];
        assert!(config_has_outbox_readers(&c));
        c.replication.rules[0].enabled = false;
        assert!(!config_has_outbox_readers(&c), "only a disabled rule");
        c.replication.rules[0].enabled = true;
        c.replication.enabled = false;
        assert!(!config_has_outbox_readers(&c), "replication off");
    }
}
