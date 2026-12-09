// SPDX-License-Identifier: BUSL-1.1

//! Lazy bucket replication: run-now source→destination copies
//! routed through the engine so encryption / delta compression stay
//! transparent.
//!
//! Module layout:
//! - `planner` — pure functions (rewrite_key, should_replicate,
//!   plan_batch). No I/O; heavily unit-tested.
//! - `parity_store` — the kept Verify result + cache and the object-failure
//!   ledger (rules, runs and failures live in `config_db::job_store`).
//! - `verify` — the `verify` job kind (the parity audit as a one-off run).
//! - `worker` — async copy loop. Calls engine.retrieve on source,
//!   engine.store on destination. Added later.
//!
//! The periodic scheduler wakes from `replication.tick_interval`, checks
//! each rule's persisted `next_due_at`, skips paused/disabled rules, and
//! executes due rules via the same worker used by "Run now".

pub mod backend_gate;
pub mod deferral;
pub mod event_consumer;
mod mirror_delete;
pub mod parity;
pub mod parity_store;
pub mod planner;
pub mod remediation;
pub mod scheduler;
pub mod verify;
pub mod walk;
pub mod worker;

pub use backend_gate::RunHealthGate;
pub use parity::{parity_audit, parity_recheck_unresolved, ParityOutcome};
pub use parity_store::{current_unix_seconds, ObjectFailure, VerifyResult};
pub use planner::{
    destination_covers_source, normalize_prefix, plan_batch, rewrite_key, should_replicate,
    BatchPlan, Decision,
};
pub use remediation::{
    analyze_finding, ConditionalReason, FindingFacts, FixAction, NoReason, ReasonCode, Remediation,
    RerunVerdict,
};
pub use worker::{run_rule, run_rule_gated, RunConcurrency, RunOutcome};

/// The rule row under which the replication event consumer keeps its
/// single-flight lease. It belongs to no rule.
pub(crate) const CONSUMER_LEASE_KEY: &str = "__event_consumer__";

/// Totals of a replication run (the worker's view of its counters).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RunTotals {
    pub objects_scanned: i64,
    pub objects_copied: i64,
    pub objects_skipped: i64,
    pub objects_deleted: i64,
    pub bytes_copied: i64,
    pub errors: i64,
    /// Objects that shipped their `.delta` verbatim; `bytes_egress_saved` =
    /// Σ(logical − delta); `reconstructed` = objects decompressed + stored again.
    pub delta_passthrough: i64,
    pub bytes_egress_saved: i64,
    pub reconstructed: i64,
}

impl From<RunTotals> for crate::config_db::job_store::RunCounters {
    fn from(t: RunTotals) -> Self {
        Self {
            scanned: t.objects_scanned,
            processed: t.objects_copied,
            skipped: t.objects_skipped,
            deleted: t.objects_deleted,
            bytes: t.bytes_copied,
            failed: t.errors,
            delta_passthrough: t.delta_passthrough,
            bytes_egress_saved: t.bytes_egress_saved,
            reconstructed: t.reconstructed,
            ..Self::default()
        }
    }
}

impl From<crate::config_db::job_store::RunCounters> for RunTotals {
    fn from(c: crate::config_db::job_store::RunCounters) -> Self {
        Self {
            objects_scanned: c.scanned,
            objects_copied: c.processed,
            objects_skipped: c.skipped,
            objects_deleted: c.deleted,
            bytes_copied: c.bytes,
            errors: c.failed,
            delta_passthrough: c.delta_passthrough,
            bytes_egress_saved: c.bytes_egress_saved,
            reconstructed: c.reconstructed,
        }
    }
}
