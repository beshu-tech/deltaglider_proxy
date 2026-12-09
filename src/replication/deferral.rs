// SPDX-License-Identifier: BUSL-1.1

//! Why a replication rule does not write now (node-local, in memory): its
//! destination refuses writes (a read-only encrypted bucket, the atomic-write
//! check still running, the encryption witness) or a backend of the rule is
//! gated. The scheduler and the event consumer record it; the Jobs row shows
//! the rule as `deferred` with the reason (`detail.deferred`).
//!
//! The event consumer does NOT hold a deferred rule's events, except while a
//! maintenance job rewrites the destination (that ends on its own): it lets
//! the rule's cursor move on, so the outbox is pruned, and makes the rule
//! due. The scheduler runs that catch-up walk as soon as the destination
//! accepts writes again (compatibility review C4).

use crate::config_db::job_store::RuleKind;

/// Record (or clear) why `rule` does not write now (`crate::jobs::deferral`).
pub fn set_deferred(rule: &str, reason: Option<String>) -> bool {
    crate::jobs::deferral::set(RuleKind::Replication, rule, reason)
}

/// Why `rule` does not write now, while it does not.
pub fn deferred(rule: &str) -> Option<String> {
    crate::jobs::deferral::get(RuleKind::Replication, rule)
}

/// Pure: the reason shown for a rule whose destination refuses writes.
pub fn destination_refuses(why: &str) -> String {
    format!(
        "the destination refuses writes: {why}. The rule copies what it skipped once the \
         destination accepts writes again"
    )
}

/// Record that `rule`'s destination refuses writes (`why`), with one WARN
/// per change of the reason.
pub fn destination_blocked(rule: &str, why: &str) {
    if set_deferred(rule, Some(destination_refuses(why))) {
        tracing::warn!("replication: rule '{rule}' is deferred: {why}");
    }
}

/// The rule writes again: clear its deferral, with one INFO line.
pub fn writes_again(rule: &str) {
    if set_deferred(rule, None) {
        tracing::info!("replication: rule '{rule}' writes again");
    }
}
