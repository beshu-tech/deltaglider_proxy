// SPDX-License-Identifier: BUSL-1.1

//! THE job spine at run time, for every kind (replication and lifecycle
//! rules, the one-off jobs):
//!
//! - [`Kind`] names a kind; [`Kind::caps`] is THE capability matrix (the
//!   actions that `POST /jobs/:id/:action` accepts) and
//!   [`Kind::lease_namespace`] names its cross-instance lease.
//! - `JobKind` is what a kind implements: its identity and its run.
//! - `Stop` is why a run stopped before its end.
//! - `Control` is THE reader of stop requests: an operator cancel or kill
//!   (`job_runs.status = cancelling`), an operator pause (the rule's
//!   `paused` flag), a changed rule, a lost lease. Every kind stops through it.
//! - `RunCtx` is one run: its id, its `Control` and its lease keeper.
//!   It is the only place that renews a job lease.
//! - `ObjectWalk` (`walk.rs`) is THE paged walk of every job loop but the
//!   replication walk.

pub(crate) mod control;
pub mod deferral;
mod live_rules;
mod run_ctx;
mod throttle_note;
pub(crate) mod walk;

pub(crate) use control::Control;
pub use live_rules::{LiveRules, Rename, RuleDefinition, RuleSet};
pub use run_ctx::RuleLease;
pub(crate) use run_ctx::{OneoffLease, RunCtx};
pub(crate) use throttle_note::throttle_abort_note;
pub(crate) use walk::{
    count_try, forget_tries, Gate, ListError, ObjectWalk, OnBudget, Page, WalkEnd, WalkStep,
    MAX_UNFINISHED_TRIES,
};

use crate::config_db::job_store::RuleKind;

/// A kind of job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Replication,
    Lifecycle,
    Reencrypt,
    Migrate,
    Backfill,
    Delete,
    Copy,
    Move,
    Verify,
    Scan,
}

/// An operator action on a job (`POST /jobs/:id/:action`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Pause,
    Resume,
    RunNow,
    Preview,
    Cancel,
    Delete,
    Kill,
}

impl Action {
    pub const ALL: [Action; 7] = [
        Self::Pause,
        Self::Resume,
        Self::RunNow,
        Self::Preview,
        Self::Cancel,
        Self::Delete,
        Self::Kill,
    ];

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.wire_name() == s)
    }

    /// The wire name (inverse of [`Action::parse`]).
    pub fn wire_name(self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::RunNow => "run-now",
            Self::Preview => "preview",
            Self::Cancel => "cancel",
            Self::Delete => "delete",
            Self::Kill => "kill",
        }
    }
}

impl Kind {
    pub const ALL: [Kind; 10] = [
        Self::Replication,
        Self::Lifecycle,
        Self::Reencrypt,
        Self::Migrate,
        Self::Backfill,
        Self::Delete,
        Self::Copy,
        Self::Move,
        Self::Verify,
        Self::Scan,
    ];

    /// False for the kinds that any browser session can start: their audit entries are traffic.
    pub const fn audits_as_record(self) -> bool {
        !matches!(self, Self::Delete | Self::Copy | Self::Move)
    }

    /// The wire and database word (`job_runs.kind`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Replication => "replication",
            Self::Lifecycle => "lifecycle",
            Self::Reencrypt => "reencrypt",
            Self::Migrate => "migrate",
            Self::Backfill => crate::maintenance::backfill::KIND,
            Self::Delete => crate::maintenance::delete::KIND,
            Self::Copy => crate::maintenance::bulk_copy::COPY,
            Self::Move => crate::maintenance::bulk_copy::MOVE,
            Self::Verify => crate::replication::verify::KIND,
            Self::Scan => crate::api::admin::bucket_scan::KIND,
        }
    }

    /// A one-off that holds its bucket: one such job per bucket at a time
    /// (the unique index `idx_job_runs_bucket_holder`), run in the serial
    /// worker lane. A browser job (delete, copy, move) holds none and runs
    /// in the parallel lane.
    pub const fn holds_bucket(self) -> bool {
        matches!(self, Self::Reencrypt | Self::Migrate | Self::Backfill)
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }

    /// The rule kind of a rule-defined kind; `None` for a one-off.
    pub fn rule_kind(self) -> Option<RuleKind> {
        match self {
            Self::Replication => Some(RuleKind::Replication),
            Self::Lifecycle => Some(RuleKind::Lifecycle),
            _ => None,
        }
    }

    pub fn of_rule(kind: RuleKind) -> Self {
        match kind {
            RuleKind::Replication => Self::Replication,
            RuleKind::Lifecycle => Self::Lifecycle,
        }
    }

    /// THE capability matrix: the actions an operator may ask of a job of
    /// this kind. A one-off job is its one run: it is cancelled and, once
    /// it ended, removed.
    pub const fn caps(self) -> &'static [Action] {
        use Action as A;
        match self {
            Self::Replication => &[A::Pause, A::Resume, A::RunNow, A::Delete, A::Kill],
            Self::Lifecycle => &[
                A::Pause,
                A::Resume,
                A::RunNow,
                A::Preview,
                A::Delete,
                A::Kill,
            ],
            Self::Reencrypt
            | Self::Migrate
            | Self::Backfill
            | Self::Delete
            | Self::Copy
            | Self::Move
            | Self::Verify
            | Self::Scan => &[A::Cancel, A::Delete],
        }
    }

    /// The `scope` field of a run row that names the kind's shared lease,
    /// for a one-off whose lease is not its bucket.
    pub const fn lease_scope_field(self) -> Option<&'static str> {
        match self {
            Self::Verify => Some("$.rule"),
            Self::Scan => Some("$.scan"),
            _ => None,
        }
    }

    /// The cross-instance lease of a run, under `_dgp/leases/<namespace>/`:
    /// a rule kind leases its rule; a one-off that holds its bucket leases
    /// the bucket (one namespace for every such kind: one job per bucket
    /// across instances); a verify leases its rule, a scan its bucket and
    /// what it collects. A browser job takes none.
    pub const fn lease_namespace(self) -> Option<&'static str> {
        match self {
            Self::Replication => Some("replication"),
            Self::Lifecycle => Some("lifecycle"),
            Self::Reencrypt | Self::Migrate | Self::Backfill => Some("bucket"),
            Self::Verify => Some("verify"),
            Self::Scan => Some("scan"),
            Self::Delete | Self::Copy | Self::Move => None,
        }
    }
}

impl std::fmt::Display for Kind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What a kind of job implements: its identity (its capabilities are
/// `KIND.caps()`) and its run. The run reads its stop requests and its lease from
/// the [`RunCtx`] only.
pub(crate) trait JobKind {
    const KIND: Kind;
    type Outcome;

    async fn run(&self, ctx: &RunCtx) -> Result<Self::Outcome, Stop>;
}

/// Why a run stopped before its end. Only `Failed` carries text: a run
/// cannot wrap a stop in an error message (`format!` needs text), so a
/// cancel, a lost lease or a shutdown always reaches its settle as itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Stop {
    /// The operator paused the rule. The cursor stays: a resume continues.
    Paused,
    /// A config apply changed, disabled or removed the rule. The run ends
    /// `deferred` with its cursor; the next one runs the rule as it is now.
    RuleChanged,
    /// The operator asked to cancel (kill).
    Cancelled,
    /// The run's lease was not renewed. The run's row is left UNTOUCHED (no
    /// settle, no unwind): it belongs to whoever holds the lease now, or to
    /// the requeue scan once it lapses.
    LeaseLost,
    /// The process shuts down. Like `LeaseLost`, the row is not settled;
    /// the worker hands it back for the next boot to resume.
    ShuttingDown,
    /// The proxy stopped the run (a gated bucket or backend). The cursor
    /// stays, and the run goes on later.
    Deferred(String),
    /// A run-fatal error.
    Failed(String),
    /// A run-fatal error that a backend that did not answer caused (a
    /// timeout, a 5xx, a throttle) after the in-place retries.
    FailedTransient(String),
}

impl std::fmt::Display for Stop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Stop::Paused => f.write_str("paused"),
            Stop::RuleChanged => f.write_str("the rule changed"),
            Stop::Cancelled => f.write_str("cancelled"),
            Stop::LeaseLost => f.write_str("lease lost"),
            Stop::ShuttingDown => f.write_str("shutting down"),
            Stop::Deferred(why) => write!(f, "deferred: {why}"),
            Stop::Failed(e) | Stop::FailedTransient(e) => f.write_str(e),
        }
    }
}

impl From<String> for Stop {
    fn from(e: String) -> Self {
        Stop::Failed(e)
    }
}

impl From<&str> for Stop {
    fn from(e: &str) -> Self {
        Stop::Failed(e.to_string())
    }
}

/// Stop point for run loops: `Err(ShuttingDown)` once shutdown starts.
pub(crate) fn stop_if_shutting_down() -> Result<(), Stop> {
    if crate::shutdown::is_shutting_down() {
        Err(Stop::ShuttingDown)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_and_action_words_round_trip() {
        for k in Kind::ALL {
            assert_eq!(Kind::parse(k.as_str()), Some(k));
        }
        for a in Action::ALL {
            assert_eq!(Action::parse(a.wire_name()), Some(a));
        }
        assert_eq!(Kind::parse("bulk"), None);
        assert_eq!(Action::parse("stop"), None);
        // Verify is a job kind (`POST /jobs`), no action of a rule.
        assert_eq!(Action::parse("verify"), None);
    }

    /// THE capability matrix, one row per kind. Every other surface (the
    /// route, the Jobs row) reads it from `Kind::caps`.
    #[test]
    fn capability_matrix() {
        use Action as A;
        let table: [(Kind, &[Action]); 10] = [
            (
                Kind::Replication,
                &[A::Pause, A::Resume, A::RunNow, A::Delete, A::Kill],
            ),
            (
                Kind::Lifecycle,
                &[
                    A::Pause,
                    A::Resume,
                    A::RunNow,
                    A::Preview,
                    A::Delete,
                    A::Kill,
                ],
            ),
            (Kind::Reencrypt, &[A::Cancel, A::Delete]),
            (Kind::Migrate, &[A::Cancel, A::Delete]),
            (Kind::Backfill, &[A::Cancel, A::Delete]),
            (Kind::Delete, &[A::Cancel, A::Delete]),
            (Kind::Copy, &[A::Cancel, A::Delete]),
            (Kind::Move, &[A::Cancel, A::Delete]),
            (Kind::Verify, &[A::Cancel, A::Delete]),
            (Kind::Scan, &[A::Cancel, A::Delete]),
        ];
        for (kind, caps) in table {
            assert_eq!(kind.caps(), caps, "{kind}");
        }
    }

    /// The SQL list of the kinds that hold their bucket is `holds_bucket`.
    #[test]
    fn the_held_kinds_sql_is_holds_bucket() {
        let held: Vec<String> = Kind::ALL
            .into_iter()
            .filter(|k| k.holds_bucket())
            .map(|k| format!("'{}'", k.as_str()))
            .collect();
        assert_eq!(
            crate::config_db::job_store::HELD_KINDS_SQL,
            format!("({})", held.join(","))
        );
        // A kind that holds its bucket leases it.
        for k in Kind::ALL {
            assert_eq!(
                k.holds_bucket(),
                k.lease_namespace() == Some("bucket"),
                "{k}"
            );
        }
    }

    #[test]
    fn lease_namespaces() {
        let ns: Vec<_> = Kind::ALL.map(Kind::lease_namespace).into();
        assert_eq!(
            ns,
            [
                Some("replication"),
                Some("lifecycle"),
                Some("bucket"),
                Some("bucket"),
                Some("bucket"),
                None,
                None,
                None,
                Some("verify"),
                Some("scan"),
            ]
        );
        // A one-off with a lease that is not its bucket names it in its scope.
        for k in Kind::ALL {
            let keyed =
                k.lease_namespace().is_some() && k.rule_kind().is_none() && !k.holds_bucket();
            assert_eq!(k.lease_scope_field().is_some(), keyed, "{k}");
        }
        // A rule kind's namespace is its word: the S3 lease objects of a
        // running cluster keep their names.
        for k in [Kind::Replication, Kind::Lifecycle] {
            assert_eq!(k.lease_namespace(), Some(k.as_str()));
            assert_eq!(k.rule_kind().map(Kind::of_rule), Some(k));
        }
    }
}
