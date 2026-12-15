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

const MAX_LIMIT: usize = logs::REPLAY_MAX;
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
/// `/logs/stream` to continue without a gap or a duplicate. `boot_id`: the id
/// of this process; `seq` restarts at 1 when it changes.
pub async fn get_logs(
    AdminQuery(params): AdminQuery<LogsQueryParams>,
) -> Result<impl IntoResponse, AdminError> {
    let limit = params.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let query = params.to_log_query()?;
    // A `q` filter can serialize every entry: keep that off the async threads.
    let (found, last_seq) = tokio::task::spawn_blocking(move || {
        let snapshot = logs::ring_snapshot();
        (
            logs::backlog(&snapshot.entries, &query, limit),
            snapshot.last_seq,
        )
    })
    .await
    .map_err(|e| AdminError::internal(format!("log filter task: {e}")))?;
    let entries: Vec<&LogEntry> = found.entries.iter().map(|e| e.as_ref()).collect();
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "entries": entries,
            "limit": limit,
            "truncated": found.truncated,
            "last_seq": last_seq,
            "boot_id": logs::boot_id(),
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

/// The `gap` event: the lines of `from_seq ..= to_seq` were not sent, because
/// the ring evicted them or because of the replay bound.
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
    /// Queue the replay of the lines after `last_seen` from `snapshot`. The
    /// plan runs on a blocking thread: a `q` filter serializes entries.
    async fn queue_replay(&mut self, snapshot: logs::RingSnapshot) {
        let (after, query) = (self.last_seen, self.query.clone());
        let plan = tokio::task::spawn_blocking(move || {
            logs::replay_plan(&snapshot.entries, after, &query, logs::REPLAY_MAX)
        })
        .await;
        let Ok(plan) = plan else { return };
        if let Some(gap) = plan.gap {
            self.pending.push_back(gap_event(gap));
        }
        self.pending
            .extend(plan.entries.iter().map(|e| log_event(e)));
        self.last_seen = plan.last_seq;
    }

    /// The next event to send; `None` ends the stream. `ring` reads the ring
    /// after a lag.
    async fn next_event(&mut self, ring: impl Fn() -> logs::RingSnapshot) -> Option<Event> {
        use tokio::sync::broadcast::error::RecvError;
        loop {
            if let Some(event) = self.pending.pop_front() {
                return Some(event);
            }
            match self.rx.recv().await {
                Ok(entry) => {
                    if entry.seq <= self.last_seen {
                        continue; // already sent by a replay
                    }
                    self.last_seen = entry.seq;
                    if logs::log_matches(&entry, &self.query) {
                        self.pending.push_back(log_event(&entry));
                    }
                }
                // A slow consumer fell behind: read what it missed from the ring.
                Err(RecvError::Lagged(_)) => self.queue_replay(ring()).await,
                // Sender gone (never, in practice — it's process-global). End.
                Err(RecvError::Closed) => return None,
            }
        }
    }
}

/// The first event of every stream: which process answers and the newest `seq`
/// it holds.
fn hello_event(last_seq: u64) -> Event {
    Event::default()
        .event("hello")
        .json_data(serde_json::json!({"boot_id": logs::boot_id(), "last_seq": last_seq}))
        .unwrap_or_else(|_| Event::default().event("hello"))
}

/// GET /_/api/admin/logs/stream — SSE live tail (filtered). With `after=<seq>`
/// it first sends the lines newer than `seq` from the ring. A lag is made up
/// from the ring the same way. A replay sends at most the newest
/// `logs::REPLAY_MAX` matching lines; a `gap` event names the `seq` range that
/// is not sent (evicted by the ring, or left out by this bound). Ends when the session stops being an admin session.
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
        pending: VecDeque::from([hello_event(snapshot.last_seq)]),
    };
    if let Some(after) = params.after {
        state.last_seen = after;
        state.queue_replay(snapshot).await;
    }

    let stream = stream::unfold(state, |mut st| async move {
        let event = st.next_event(logs::ring_snapshot).await?;
        Some((Ok(event), st))
    });

    Ok(end_when_admin_session_lapses(stream, session).keep_alive(KeepAlive::new()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(seq: u64) -> Arc<LogEntry> {
        Arc::new(LogEntry {
            seq,
            ts: chrono::Utc::now(),
            level: "INFO".into(),
            target: "t".into(),
            message: format!("m{seq}"),
            fields: Default::default(),
        })
    }

    /// The event as it goes on the wire.
    fn wire(event: &Event) -> String {
        format!("{event:?}")
    }

    /// A consumer that fell behind the channel (2 places, 5 lines) reads the
    /// missed lines from the ring; the ring lost line 1, so a gap comes first.
    /// Lines 4 and 5 are in the channel too and go out once.
    #[tokio::test]
    async fn a_lagged_stream_replays_the_missed_lines_once() {
        let (tx, rx) = tokio::sync::broadcast::channel(2);
        let mut st = StreamState {
            rx,
            query: LogQuery::default(),
            last_seen: 0,
            pending: VecDeque::new(),
        };
        for seq in 1..=5 {
            tx.send(entry(seq)).unwrap();
        }
        let ring = || logs::RingSnapshot {
            entries: (2..=5).map(entry).collect(),
            last_seq: 5,
        };
        let mut got = vec![wire(&st.next_event(ring).await.unwrap())];
        tx.send(entry(6)).unwrap();
        drop(tx); // a lost line then ends the stream, it does not hang the test
        for _ in 0..5 {
            got.push(wire(&st.next_event(ring).await.unwrap()));
        }
        assert!(st.next_event(ring).await.is_none(), "nothing is sent twice");
        assert!(got[0].contains("gap"), "{got:?}");
        for (event, seq) in got[1..].iter().zip(2..=6) {
            assert!(event.contains(&format!("m{seq}")), "{seq}: {got:?}");
        }
    }
}
