// SPDX-License-Identifier: BUSL-1.1

//! The [`CoordinationLease`] seam + its node-local SQLite implementation.

use crate::config_db::job_store::RuleKind;
use crate::jobs::Kind;
use std::future::Future;
use std::sync::Arc;
use tokio::sync::Mutex;

use crate::config_db::JobsDb;

/// Why a lease or lock step did not succeed. `Lost` is a verdict (refused,
/// stolen, lapsed: stop before more work); `Backend` is "could not tell"
/// (the store errored: the holder may still own it until its TTL).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LeaseError {
    #[error("lease lost")]
    Lost,
    #[error("{0}")]
    Backend(String),
}

impl LeaseError {
    /// Map a boolean renewal (`false` = refused) and its store error.
    pub fn from_renewal<E: std::fmt::Display>(r: Result<bool, E>) -> Result<(), LeaseError> {
        match r {
            Ok(true) => Ok(()),
            Ok(false) => Err(LeaseError::Lost),
            Err(e) => Err(LeaseError::Backend(e.to_string())),
        }
    }

    /// A store error (not a verdict).
    pub fn backend<E: std::fmt::Display>(e: E) -> LeaseError {
        LeaseError::Backend(e.to_string())
    }
}

/// The lease namespace of `kind`, or the error that it takes none.
pub(crate) fn namespace_of(kind: Kind) -> Result<&'static str, LeaseError> {
    kind.lease_namespace()
        .ok_or_else(|| LeaseError::Backend(format!("a {kind} job takes no lease")))
}

/// A job's leader lease with TTL + heartbeat renewal + steal-on-expiry,
/// named by the job kind and a name ([`Kind::lease_namespace`]: a rule,
/// or the bucket of a one-off that holds it).
///
/// Semantics every impl MUST reproduce (the `config_db/job_store.rs` tiling):
///  - `try_acquire` succeeds when the lease is free/expired (`expires_at < now`,
///    strict) — exactly one racer wins a free lease.
///  - `renew` succeeds only for the same owner AND while `expires_at >= now`
///    (non-strict). A lapsed owner must NOT renew (never resurrect a lease a
///    peer may have stolen).
///  - `release` is owner-scoped (no-op for a different owner).
///
/// The two `<`/`>=` predicates partition the timeline, so the exact expiry
/// instant is never simultaneously renewable by the owner and stealable by a
/// rival. `ttl_secs.max(1)` and saturating expiry math are part of the contract.
#[dynosaur::dynosaur(pub DynCoordinationLease = dyn(box) CoordinationLease)]
pub trait CoordinationLease: Send + Sync {
    /// Take the lease for `(kind, name)` if free or expired. `true` = held.
    fn try_acquire(
        &self,
        kind: Kind,
        rule: &str,
        owner: &str,
        now: i64,
        ttl_secs: i64,
    ) -> impl Future<Output = Result<bool, LeaseError>> + Send;

    /// Extend a lease this owner still holds. `Err(Lost)` = lost/stolen/lapsed
    /// → the caller must stop before starting more work.
    fn renew(
        &self,
        kind: Kind,
        rule: &str,
        owner: &str,
        now: i64,
        ttl_secs: i64,
    ) -> impl Future<Output = Result<(), LeaseError>> + Send;

    /// Release a lease this owner holds (no-op for a different owner).
    fn release(
        &self,
        kind: Kind,
        rule: &str,
        owner: &str,
    ) -> impl Future<Output = Result<(), LeaseError>> + Send;

    /// Read-only: is a (non-expired) lease currently held for `(kind,
    /// rule)`? Used by admin handlers (run-now / verify / delete) to gate against
    /// an in-flight run REGARDLESS of which lease backend holds it — the
    /// node-local SQLite check alone is blind to a scheduler holding the S3 lease,
    /// which let run-now double-run and verify/delete race a live run (H14/H29/H48).
    fn is_held(
        &self,
        kind: Kind,
        rule: &str,
        now: i64,
    ) -> impl Future<Output = Result<bool, LeaseError>> + Send;
}

/// Node-local lease in the jobs DB. This is the single-instance default:
/// correct within one node's process restarts, invisible to peers. Selecting
/// this impl is what "HA inactive" means: no coordination bucket, no S3
/// traffic. A rule kind's lease is its `job_rules` row. A one-off is already
/// held node-locally by its claim (one active holder per bucket,
/// `idx_job_runs_bucket_holder`; one active verify per rule), so its lease
/// here is always granted.
pub struct LocalLease {
    db: Arc<Mutex<JobsDb>>,
}

impl LocalLease {
    pub fn new(db: Arc<Mutex<JobsDb>>) -> Self {
        Self { db }
    }
}

/// Where a local lease lives.
enum LocalRow {
    Rule(RuleKind),
    /// A one-off's bucket: the claim's row is the node-local holder.
    Bucket,
    /// A verify of a rule or a scan of a bucket: its claimed run row (one
    /// active per lease key).
    Keyed(Kind),
}

fn local_row(kind: Kind) -> Result<LocalRow, LeaseError> {
    namespace_of(kind)?;
    Ok(match kind.rule_kind() {
        Some(rule) => LocalRow::Rule(rule),
        None if kind.lease_scope_field().is_some() => LocalRow::Keyed(kind),
        None => LocalRow::Bucket,
    })
}

impl CoordinationLease for LocalLease {
    async fn try_acquire(
        &self,
        kind: Kind,
        rule: &str,
        owner: &str,
        now: i64,
        ttl_secs: i64,
    ) -> Result<bool, LeaseError> {
        let LocalRow::Rule(rk) = local_row(kind)? else {
            return Ok(true);
        };
        let db = self.db.lock().await;
        // The lease lives in the rule's row: create it first, or the UPDATE
        // matches nothing and a free rule reads as busy.
        db.jobs()
            .rule_ensure(rk, rule, now)
            .and_then(|_| db.jobs().rule_lease_acquire(rk, rule, owner, now, ttl_secs))
            .map_err(LeaseError::backend)
    }

    async fn renew(
        &self,
        kind: Kind,
        rule: &str,
        owner: &str,
        now: i64,
        ttl_secs: i64,
    ) -> Result<(), LeaseError> {
        let LocalRow::Rule(rk) = local_row(kind)? else {
            return Ok(());
        };
        let db = self.db.lock().await;
        LeaseError::from_renewal(db.jobs().rule_lease_renew(rk, rule, owner, now, ttl_secs))
    }

    async fn release(&self, kind: Kind, rule: &str, owner: &str) -> Result<(), LeaseError> {
        let LocalRow::Rule(rk) = local_row(kind)? else {
            return Ok(());
        };
        let db = self.db.lock().await;
        db.jobs()
            .rule_lease_release(rk, rule, owner)
            .map_err(LeaseError::backend)?;
        Ok(())
    }

    async fn is_held(&self, kind: Kind, rule: &str, now: i64) -> Result<bool, LeaseError> {
        let db = self.db.lock().await;
        match local_row(kind)? {
            LocalRow::Rule(rk) => db.jobs().rule_lease_held(rk, rule, now),
            LocalRow::Bucket => db
                .jobs()
                .oneoff_holder_of_bucket(rule)
                .map(|h| h.is_some_and(|j| j.lease_expires_at.is_some_and(|at| at >= now))),
            LocalRow::Keyed(kind) => db
                .jobs()
                .oneoff_latest_by(kind, rule, true)
                .map(|h| h.is_some_and(|j| j.lease_expires_at.is_some_and(|at| at >= now))),
        }
        .map_err(LeaseError::backend)
    }
}

/// Take the lease for a task whose owner is new for this one call
/// (`run-now:<uuid>`, `delete:<uuid>`). An `Err` does not prove that no
/// lease landed: on S3 the conditional PUT can land while its response is
/// lost. Nobody would use that owner again, so the lease would block the
/// rule for its whole TTL. On `Err` this sends a best-effort, owner-scoped
/// release (it deletes only a lease that is still this owner's) before it
/// returns the error. A task that keeps its owner (the scheduler, the
/// event consumer) adopts its own lease on the next tick instead.
pub async fn try_acquire_one_shot(
    lease: &(impl CoordinationLease + ?Sized),
    kind: Kind,
    rule: &str,
    owner: &str,
    now: i64,
    ttl_secs: i64,
) -> Result<bool, LeaseError> {
    let acquired = lease.try_acquire(kind, rule, owner, now, ttl_secs).await;
    if acquired.is_err() {
        let _ = lease.release(kind, rule, owner).await;
    }
    acquired
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem_db() -> Arc<Mutex<JobsDb>> {
        // In-memory jobs DB (schema created), for lease-tiling parity tests.
        Arc::new(Mutex::new(JobsDb::in_memory("testpass").unwrap()))
    }

    async fn ensure_rule(lease: &LocalLease, rule: &str) {
        // A lease row must exist for the UPDATE to target — mirror the scheduler's
        // `replication_ensure_state` precondition.
        let db = lease.db.lock().await;
        db.jobs()
            .rule_ensure(RuleKind::Replication, rule, 0)
            .unwrap();
    }

    #[tokio::test]
    async fn local_lease_acquire_renew_steal_tiling() {
        let lease = LocalLease::new(mem_db());
        let r = Kind::Replication;
        ensure_rule(&lease, "rule1").await;

        // Acquire a free lease (owner A), TTL 60 → expires at now+60=160.
        assert!(lease.try_acquire(r, "rule1", "A", 100, 60).await.unwrap());
        // A rival B cannot steal a LIVE lease (expires_at 160 > now 150).
        assert!(!lease.try_acquire(r, "rule1", "B", 150, 60).await.unwrap());
        // Owner A CAN renew while live (expires_at 160 >= now 150 → new 210).
        assert_eq!(lease.renew(r, "rule1", "A", 150, 60).await, Ok(()));

        // At the exact expiry instant the OWNER can renew but a RIVAL can't steal
        // (the >=/< tiling): with expires_at now 210, at now=210 renew succeeds…
        assert_eq!(lease.renew(r, "rule1", "A", 210, 60).await, Ok(())); // → 270
                                                                         // …and a steal at now=270 (== new expiry) is refused (needs < now).
        assert!(!lease.try_acquire(r, "rule1", "B", 270, 60).await.unwrap());
        // Once truly lapsed (now > expiry), a rival steals.
        assert!(lease.try_acquire(r, "rule1", "B", 271, 60).await.unwrap());
        // And the old owner A can no longer renew (lapsed → stop).
        assert_eq!(
            lease.renew(r, "rule1", "A", 271, 60).await,
            Err(LeaseError::Lost)
        );
    }

    #[tokio::test]
    async fn local_lease_is_held_reflects_liveness() {
        // is_held backs the admin run-now/verify/delete cross-backend gate.
        let lease = LocalLease::new(mem_db());
        let r = Kind::Replication;
        ensure_rule(&lease, "rule1").await;

        // Nothing held yet.
        assert!(!lease.is_held(r, "rule1", 100).await.unwrap());
        // Acquire (TTL 60 → expires 160): held at now=150, not at now=161.
        assert!(lease.try_acquire(r, "rule1", "A", 100, 60).await.unwrap());
        assert!(lease.is_held(r, "rule1", 150).await.unwrap());
        assert!(!lease.is_held(r, "rule1", 161).await.unwrap());
    }

    #[tokio::test]
    async fn local_lease_release_is_owner_scoped() {
        let lease = LocalLease::new(mem_db());
        let r = Kind::Replication;
        ensure_rule(&lease, "rule1").await;

        assert!(lease.try_acquire(r, "rule1", "A", 100, 60).await.unwrap());
        // A different owner's release is a no-op — A still holds it.
        lease.release(r, "rule1", "B").await.unwrap();
        assert!(!lease.try_acquire(r, "rule1", "B", 120, 60).await.unwrap());
        // The real owner releasing frees it immediately (before expiry).
        lease.release(r, "rule1", "A").await.unwrap();
        assert!(lease.try_acquire(r, "rule1", "B", 120, 60).await.unwrap());
    }

    /// A refused renewal is a verdict; a store error is not.
    #[test]
    fn a_refused_renewal_is_lost_and_a_store_error_is_backend() {
        assert_eq!(LeaseError::from_renewal(Ok::<_, String>(true)), Ok(()));
        assert_eq!(
            LeaseError::from_renewal(Ok::<_, String>(false)),
            Err(LeaseError::Lost)
        );
        assert_eq!(
            LeaseError::from_renewal(Err::<bool, _>("db locked")),
            Err(LeaseError::Backend("db locked".into()))
        );
    }

    /// Lifecycle rules lease their `job_rules` row like replication; a
    /// one-off's bucket is held by its claim; a delete job takes no lease.
    #[tokio::test]
    async fn local_lease_covers_every_kind() {
        let db = mem_db();
        let lease = LocalLease::new(db.clone());
        let l = Kind::Lifecycle;
        assert!(lease.try_acquire(l, "exp", "A", 100, 60).await.unwrap());
        assert!(!lease.try_acquire(l, "exp", "B", 120, 60).await.unwrap());
        assert!(lease.is_held(l, "exp", 120).await.unwrap());
        assert!(
            !lease.is_held(Kind::Replication, "exp", 120).await.unwrap(),
            "the kinds do not share a row"
        );
        assert!(lease
            .try_acquire(Kind::Reencrypt, "b", "A", 100, 60)
            .await
            .unwrap());
        assert!(!lease.is_held(Kind::Migrate, "b", 100).await.unwrap());
        assert!(lease
            .try_acquire(Kind::Delete, "b", "A", 100, 60)
            .await
            .is_err());
    }

    /// A lease whose acquire lands while its response is lost: the write
    /// is done, and the caller gets an error.
    #[derive(Default)]
    struct LostResponseLease {
        holder: std::sync::Mutex<Option<String>>,
    }

    impl CoordinationLease for LostResponseLease {
        async fn try_acquire(
            &self,
            _: Kind,
            _: &str,
            owner: &str,
            _: i64,
            _: i64,
        ) -> Result<bool, LeaseError> {
            let mut holder = self.holder.lock().unwrap();
            if holder.is_some() {
                return Ok(false);
            }
            *holder = Some(owner.to_string());
            Err(LeaseError::Backend("response lost".into()))
        }
        async fn renew(&self, _: Kind, _: &str, _: &str, _: i64, _: i64) -> Result<(), LeaseError> {
            Ok(())
        }
        async fn release(&self, _: Kind, _: &str, owner: &str) -> Result<(), LeaseError> {
            let mut holder = self.holder.lock().unwrap();
            if holder.as_deref() == Some(owner) {
                *holder = None;
            }
            Ok(())
        }
        async fn is_held(&self, _: Kind, _: &str, _: i64) -> Result<bool, LeaseError> {
            Ok(self.holder.lock().unwrap().is_some())
        }
    }

    /// A one-shot acquire whose lease landed with a lost response releases
    /// it: the rule is not blocked for the TTL by an owner nobody uses again.
    #[tokio::test]
    async fn a_one_shot_acquire_that_errs_releases_its_lease() {
        let lease = LostResponseLease::default();
        let r = Kind::Replication;
        let got = try_acquire_one_shot(&lease, r, "rule1", "run-now:1", 100, 300).await;
        assert!(got.is_err());
        assert!(
            !lease.is_held(r, "rule1", 100).await.unwrap(),
            "the lease of the failed acquire still blocks the rule"
        );
        *lease.holder.lock().unwrap() = Some("peer".into());
        let _ = try_acquire_one_shot(&lease, r, "rule1", "run-now:2", 100, 300).await;
        assert_eq!(
            lease.holder.lock().unwrap().as_deref(),
            Some("peer"),
            "the release is owner-scoped"
        );
    }

    /// Source guard: an acquire whose owner is new for each call
    /// (`format!("...:{}", uuid)`) goes through `try_acquire_one_shot`.
    /// The schedulers, the event consumer and the maintenance lanes keep one
    /// owner for their life (`scheduler:<uuid>`, the instance id), so their
    /// next tick adopts a lease that landed with a lost response.
    #[test]
    fn one_shot_lease_owners_use_the_releasing_acquire() {
        crate::source_scan::subject::require_defined(
            "one_shot_lease_owners_use_the_releasing_acquire",
            &["CoordinationLease::try_acquire"],
        );
        const OWNER_KEPT: &[&str] = &[
            "src/lifecycle/scheduler.rs",
            "src/maintenance/worker.rs",
            "src/replication/event_consumer.rs",
            "src/replication/scheduler.rs",
        ];
        let mut offenders = Vec::new();
        for (rel, text) in crate::source_scan::prod_sources("src") {
            if OWNER_KEPT.contains(&rel.as_str()) {
                continue;
            }
            let text = crate::source_scan::prod_text(&text);
            if !text.contains("Uuid::new_v4()") {
                continue;
            }
            for (n, line) in text.lines().enumerate() {
                if line.contains(".try_acquire(") {
                    let window: String = text.lines().skip(n).take(3).collect();
                    if window.contains("Kind::") {
                        offenders.push(format!("{rel}:{}: {}", n + 1, line.trim()));
                    }
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "use coordination::lease::try_acquire_one_shot:\n{}",
            offenders.join("\n")
        );
    }
}
