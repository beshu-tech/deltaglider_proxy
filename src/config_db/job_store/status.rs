// SPDX-License-Identifier: BUSL-1.1

//! THE status of a job run, and the one rule that moves it.
//!
//! Every run (a replication or lifecycle rule run, a one-off job) has one
//! [`RunStatus`]. The store changes a status only through [`transition`]:
//! the `WHERE status IN (..)` and `SET status = CASE ..` text of its SQL is
//! made from that function (`from_sql`, `case_sql`), so the SQL cannot
//! allow a move that the function refuses.

use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSql, ToSqlOutput, ValueRef};
use serde::Serialize;

/// The status of one run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RunStatus {
    /// Waiting for a worker (a one-off job, or one handed back).
    Queued,
    Running,
    /// An operator pause stopped the run. Its cursor stays: the next run
    /// continues from it.
    Paused,
    /// An operator asked to stop the run; the worker has not stopped yet.
    Cancelling,
    Cancelled,
    /// The proxy stopped the run (a gated bucket or backend, or a page
    /// budget). Its cursor stays: the next run continues from it.
    Deferred,
    /// The run ended. Its counters say how many objects failed.
    Completed,
    Failed,
}

impl RunStatus {
    pub const ALL: [RunStatus; 8] = [
        Self::Queued,
        Self::Running,
        Self::Paused,
        Self::Cancelling,
        Self::Cancelled,
        Self::Deferred,
        Self::Completed,
        Self::Failed,
    ];

    /// The wire and database word.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Cancelling => "cancelling",
            Self::Cancelled => "cancelled",
            Self::Deferred => "deferred",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == s)
    }

    /// A worker owns the run, or will: queued, running or cancelling.
    pub fn is_active(self) -> bool {
        matches!(self, Self::Queued | Self::Running | Self::Cancelling)
    }

    /// No event moves the run any more.
    pub fn is_terminal(self) -> bool {
        !self.is_active()
    }
}

/// A status equals its wire word.
impl PartialEq<&str> for RunStatus {
    fn eq(&self, word: &&str) -> bool {
        self.as_str() == *word
    }
}

impl std::fmt::Display for RunStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl ToSql for RunStatus {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from(self.as_str()))
    }
}

impl FromSql for RunStatus {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let s = value.as_str()?;
        Self::parse(s)
            .ok_or_else(|| FromSqlError::Other(format!("unknown run status {s:?}").into()))
    }
}

/// What happens to a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunEvent {
    /// A worker takes the run. A cancelling run stays cancelling: the worker
    /// runs its cancel (a migrate unwinds its copies).
    Claim,
    /// An operator cancel or kill: a run that never ran is cancelled at once,
    /// a running one is asked to stop.
    Cancel,
    /// Cancel of a queued one-off that already ran (a migrate handed back):
    /// only its worker can unwind it.
    CancelUnwind,
    /// The worker ends the run with this terminal status.
    Settle(RunStatus),
    /// The worker gives the run back (shutdown, or a gated backend): it is
    /// queued again with its cursor.
    HandBack,
    /// The runner of a one-off died: it is queued again, or cancelled when
    /// an operator had asked for that.
    Abandoned,
    /// The runner of a rule run died: the run failed (the next run of the
    /// rule continues from its cursor), or is cancelled when asked.
    Crashed,
}

/// THE transition rule. `None`: the event does not apply to a run in
/// `from` (the store leaves the row as it is).
pub fn transition(from: RunStatus, event: RunEvent) -> Option<RunStatus> {
    use RunEvent as E;
    use RunStatus as S;
    match (from, event) {
        (S::Queued, E::Claim) => Some(S::Running),
        (S::Cancelling, E::Claim) => Some(S::Cancelling),
        (S::Queued, E::Cancel) => Some(S::Cancelled),
        (S::Running, E::Cancel) => Some(S::Cancelling),
        (S::Queued, E::CancelUnwind) => Some(S::Cancelling),
        (f, E::Settle(to)) if f.is_active() && to.is_terminal() => Some(to),
        (S::Running, E::HandBack) => Some(S::Queued),
        (S::Cancelling, E::HandBack) => Some(S::Cancelling),
        (S::Running, E::Abandoned) => Some(S::Queued),
        (S::Cancelling, E::Abandoned) => Some(S::Cancelled),
        (S::Running, E::Crashed) => Some(S::Failed),
        (S::Cancelling, E::Crashed) => Some(S::Cancelled),
        _ => None,
    }
}

/// The statuses that `event` moves, as an SQL list: `('queued','running')`.
pub(crate) fn from_sql(event: RunEvent) -> String {
    list_sql(
        RunStatus::ALL
            .into_iter()
            .filter(|s| transition(*s, event).is_some()),
    )
}

/// The new status that `event` gives a row, as an SQL expression over its
/// `status` column. Only meaningful together with [`from_sql`].
pub(crate) fn case_sql(event: RunEvent) -> String {
    let arms: String = RunStatus::ALL
        .into_iter()
        .filter_map(|s| transition(s, event).map(|to| (s, to)))
        .map(|(s, to)| format!(" WHEN '{}' THEN '{}'", s.as_str(), to.as_str()))
        .collect();
    format!("CASE status{arms} ELSE status END")
}

/// `('a','b')` for SQL.
pub(crate) fn list_sql(statuses: impl IntoIterator<Item = RunStatus>) -> String {
    let words: Vec<String> = statuses
        .into_iter()
        .map(|s| format!("'{}'", s.as_str()))
        .collect();
    format!("({})", words.join(","))
}

/// The active statuses as an SQL list.
pub(crate) fn active_sql() -> String {
    list_sql(RunStatus::ALL.into_iter().filter(|s| s.is_active()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use RunEvent as E;
    use RunStatus as S;

    fn events() -> Vec<RunEvent> {
        let mut v = vec![
            E::Claim,
            E::Cancel,
            E::CancelUnwind,
            E::HandBack,
            E::Abandoned,
            E::Crashed,
        ];
        v.extend(S::ALL.map(E::Settle));
        v
    }

    /// The whole table: every (status, event) pair.
    #[test]
    fn the_transition_table() {
        let terminal = [
            S::Paused,
            S::Cancelled,
            S::Deferred,
            S::Completed,
            S::Failed,
        ];
        let expect = |from: S, ev: E| -> Option<S> {
            match (from, ev) {
                (S::Queued, E::Claim) => Some(S::Running),
                (S::Cancelling, E::Claim) => Some(S::Cancelling),
                (S::Queued, E::Cancel) => Some(S::Cancelled),
                (S::Running, E::Cancel) => Some(S::Cancelling),
                (S::Queued, E::CancelUnwind) => Some(S::Cancelling),
                (S::Queued | S::Running | S::Cancelling, E::Settle(to))
                    if terminal.contains(&to) =>
                {
                    Some(to)
                }
                (S::Running, E::HandBack) => Some(S::Queued),
                (S::Cancelling, E::HandBack) => Some(S::Cancelling),
                (S::Running, E::Abandoned) => Some(S::Queued),
                (S::Cancelling, E::Abandoned) => Some(S::Cancelled),
                (S::Running, E::Crashed) => Some(S::Failed),
                (S::Cancelling, E::Crashed) => Some(S::Cancelled),
                _ => None,
            }
        };
        for from in S::ALL {
            for ev in events() {
                assert_eq!(transition(from, ev), expect(from, ev), "{from:?} {ev:?}");
            }
        }
    }

    #[test]
    fn words_round_trip() {
        for s in S::ALL {
            assert_eq!(S::parse(s.as_str()), Some(s));
            assert_eq!(serde_json::to_value(s).unwrap(), s.as_str());
        }
        for old in [
            "succeeded",
            "completed_with_errors",
            "stopped",
            "idle",
            "done",
        ] {
            assert_eq!(S::parse(old), None, "{old}");
        }
    }

    /// The SQL text names exactly the moves of the function.
    #[test]
    fn the_sql_is_made_from_the_function() {
        assert_eq!(from_sql(E::Claim), "('queued','cancelling')");
        assert_eq!(
            case_sql(E::Cancel),
            "CASE status WHEN 'queued' THEN 'cancelled' WHEN 'running' THEN 'cancelling' ELSE status END"
        );
        assert_eq!(
            from_sql(E::Settle(S::Completed)),
            "('queued','running','cancelling')"
        );
        assert_eq!(from_sql(E::Settle(S::Running)), "()");
        assert_eq!(active_sql(), "('queued','running','cancelling')");
    }

    fn event() -> impl Strategy<Value = RunEvent> {
        prop::sample::select(events())
    }

    proptest! {
        /// Model: from a new run (queued or running), any event sequence
        /// keeps the run inside the rules a worker relies on.
        #[test]
        fn any_event_sequence_keeps_the_invariants(
            start in prop::sample::select(vec![S::Queued, S::Running]),
            evs in prop::collection::vec(event(), 0..40),
        ) {
            let mut s = start;
            let mut asked_to_stop = false;
            for ev in evs {
                let Some(next) = transition(s, ev) else {
                    continue;
                };
                // Only an active run moves; a terminal one never does.
                prop_assert!(s.is_active(), "{s:?} moved by {ev:?}");
                if matches!(ev, E::Cancel | E::CancelUnwind) {
                    asked_to_stop = true;
                }
                // A stop request is never forgotten: the run does not go
                // back to queued or running.
                if asked_to_stop {
                    prop_assert!(!matches!(next, S::Queued | S::Running), "{s:?} {ev:?} -> {next:?}");
                }
                // Cancelled comes only from a cancel, or from a stop that
                // was asked for.
                if next == S::Cancelled {
                    prop_assert!(
                        matches!(ev, E::Cancel | E::Settle(S::Cancelled)) || s == S::Cancelling,
                        "{s:?} {ev:?}"
                    );
                }
                s = next;
            }
            for ev in events() {
                if s.is_terminal() {
                    prop_assert_eq!(transition(s, ev), None);
                }
            }
        }
    }
}
