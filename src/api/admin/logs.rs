// SPDX-License-Identifier: BUSL-1.1

//! Operational-log viewer handlers for the admin GUI.
//!
//! - `GET /_/api/admin/logs?level=&target=&q=&limit=` — recent backlog from the
//!   in-process log ring (`crate::logs`), server-side filtered.
//! - `GET /_/api/admin/logs/stream?level=&target=&q=` — SSE live tail of the
//!   same events as they happen, filtered by the SAME predicate.
//!
//! Captured at an INFO+ floor (see `crate::logs`); the ring is bounded and
//! per-instance — a GUI convenience for incident debugging, not a log store.

use crate::api::admin::extract::AdminQuery;
use axum::extract::Extension;
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::IntoResponse;
use axum::Json;
use futures::stream::{self, Stream};
use serde::Deserialize;
use std::collections::VecDeque;
use std::sync::Arc;

use super::auth::{end_when_admin_session_lapses, AdminSessionCheck};
use super::AdminError;
use crate::logs::{self, LogEntry, LogQuery};

const MAX_LIMIT: usize = 2000;
const DEFAULT_LIMIT: usize = 200;

#[derive(Deserialize, Default)]
pub struct LogsQueryParams {
    limit: Option<usize>,
    /// Minimum severity ("error"|"warn"|"info"|"debug"|"trace").
    level: Option<String>,
    /// Substring match on the event target (module path).
    target: Option<String>,
    /// Substring match over message + fields.
    q: Option<String>,
    /// Stream only: the last `seq` the client has (`last_seq` of a backlog).
    after: Option<u64>,
}

impl LogsQueryParams {
    /// The filters; a `level` that is not a level name is a 400.
    fn to_log_query(&self) -> Result<LogQuery, AdminError> {
        let level = match self.level.as_deref() {
            None | Some("") => None,
            Some(name) => Some(logs::level_from_str(name).ok_or_else(|| {
                AdminError::invalid(format!(
                    "level: \"{name}\" is not a level; use error, warn, info, debug or trace"
                ))
            })?),
        };
        Ok(LogQuery {
            level,
            target: self.target.clone(),
            q: self.q.clone(),
        })
    }
}

/// GET /_/api/admin/logs — recent log entries (newest first), server-side
/// filtered over the whole ring. `truncated`: more entries matched than
/// `limit`. `last_seq`: the newest `seq` of the ring; pass it as `after` to
/// `/logs/stream` to continue without a gap or a duplicate.
pub async fn get_logs(
    AdminQuery(params): AdminQuery<LogsQueryParams>,
) -> Result<impl IntoResponse, AdminError> {
    let limit = params.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let query = params.to_log_query()?;
    let snapshot = logs::ring_snapshot();
    let found = logs::backlog(&snapshot.entries, &query, limit);
    let entries: Vec<&LogEntry> = found.entries.iter().map(|e| e.as_ref()).collect();
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "entries": entries,
            "limit": limit,
            "truncated": found.truncated,
            "last_seq": snapshot.last_seq,
        })),
    ))
}

fn log_event(entry: &LogEntry) -> Event {
    match Event::default().json_data(entry) {
        Ok(e) => e.event("log"),
        Err(e) => Event::default()
            .event("error")
            .data(format!("serialise log: {e}")),
    }
}

/// The `gap` event: the lines of `from_seq ..= to_seq` left the ring before
/// the stream could send them.
fn gap_event(gap: logs::Gap) -> Event {
    Event::default()
        .event("gap")
        .json_data(gap)
        .unwrap_or_else(|_| Event::default().event("gap"))
}

struct StreamState {
    rx: tokio::sync::broadcast::Receiver<Arc<LogEntry>>,
    query: LogQuery,
    /// The newest `seq` already sent or filtered out.
    last_seen: u64,
    pending: VecDeque<Event>,
}

impl StreamState {
    fn queue_replay(&mut self, snapshot_entries: &[Arc<LogEntry>]) {
        let plan = logs::replay_plan(snapshot_entries, self.last_seen, &self.query);
        if let Some(gap) = plan.gap {
            self.pending.push_back(gap_event(gap));
        }
        self.pending
            .extend(plan.entries.iter().map(|e| log_event(e)));
        self.last_seen = plan.last_seq;
    }
}

/// GET /_/api/admin/logs/stream — SSE live tail (filtered). With `after=<seq>`
/// it first sends the lines newer than `seq` from the ring. A lag is made up
/// from the ring the same way; a `gap` event names the `seq` range that the
/// ring evicted. Ends when the session stops being an admin session.
pub async fn get_logs_stream(
    Extension(session): Extension<AdminSessionCheck>,
    AdminQuery(params): AdminQuery<LogsQueryParams>,
) -> Result<Sse<impl Stream<Item = Result<Event, std::convert::Infallible>>>, AdminError> {
    let query = params.to_log_query()?;
    // Subscribe BEFORE the snapshot: a line pushed in between is in both, and
    // `last_seen` drops the second copy.
    let rx = logs::log_broadcast().subscribe();
    let snapshot = logs::ring_snapshot();
    let mut state = StreamState {
        rx,
        query,
        last_seen: snapshot.last_seq,
        pending: VecDeque::new(),
    };
    if let Some(after) = params.after {
        state.last_seen = after;
        state.queue_replay(&snapshot.entries);
    }

    let stream = stream::unfold(state, |mut st| async move {
        loop {
            if let Some(event) = st.pending.pop_front() {
                return Some((Ok(event), st));
            }
            match st.rx.recv().await {
                Ok(entry) => {
                    if entry.seq <= st.last_seen {
                        continue; // already sent by a replay
                    }
                    st.last_seen = entry.seq;
                    if logs::log_matches(&entry, &st.query) {
                        st.pending.push_back(log_event(&entry));
                    }
                }
                // A slow consumer fell behind: read what it missed from the ring.
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    let snapshot = logs::ring_snapshot();
                    st.queue_replay(&snapshot.entries);
                }
                // Sender gone (never, in practice — it's process-global). End.
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
            }
        }
    });

    Ok(end_when_admin_session_lapses(stream, session).keep_alive(KeepAlive::new()))
}
