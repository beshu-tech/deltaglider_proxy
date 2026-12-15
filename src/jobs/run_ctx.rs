// SPDX-License-Identifier: BUSL-1.1

//! One run: its id, its [`Control`] and its lease keeper. THE place that
//! renews a job lease (source guard `job_leases_are_renewed_only_by_the_run_ctx`).

use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use tokio::sync::Mutex;

use super::{Control, Kind, RuleDefinition};
use crate::background::{LeaseAlive, LeaseKeeper};
use crate::config_db::job_store::{current_unix_seconds, RuleKind};
use crate::config_db::JobsDb;
use crate::config_sections::LeaseTiming;
use crate::coordination::{CoordinationLease, DynCoordinationLease, LeaseError};

/// The lease of a rule run. Its caller (the scheduler, a run-now, the
/// event consumer) took it through the coordination lease and releases it
/// after the run; the run renews it.
#[derive(Clone)]
pub struct RuleLease {
    pub coordination: Arc<DynCoordinationLease<'static>>,
    pub owner: String,
    pub ttl_secs: i64,
    pub heartbeat_secs: i64,
}

/// The leases of a one-off run: its row (the claim took it) and, for a kind
/// that holds its bucket, the bucket's coordination lease (the worker took
/// it after the claim).
pub(crate) struct OneoffLease {
    pub owner: String,
    pub timing: LeaseTiming,
    pub bucket: Option<(Arc<DynCoordinationLease<'static>>, Kind, String)>,
}

type Release = Box<dyn FnOnce() -> BoxFuture<'static, ()> + Send + Sync>;

/// One run in progress.
pub(crate) struct RunCtx {
    pub(crate) control: Control,
    keeper: Option<LeaseKeeper>,
    /// Releases what the run holds when it ends without [`RunCtx::finish`]
    /// (a panic, a dropped future): a detached keeper renewed such a lease
    /// forever, and run-now, the scheduler and rule delete were refused
    /// until a restart.
    release: Option<Release>,
}

impl RunCtx {
    /// A rule run `run_id` of `name` as `definition`, holding `lease`
    /// (`None`: nothing to renew, as in a test).
    pub(crate) fn rule(
        db: Arc<Mutex<JobsDb>>,
        kind: RuleKind,
        name: &str,
        run_id: i64,
        lease: Option<RuleLease>,
        definition: RuleDefinition,
    ) -> Self {
        let job = Kind::of_rule(kind);
        let keeper = lease.clone().map(|l| {
            let name = name.to_string();
            LeaseKeeper::spawn(
                format!("{job} rule '{name}'"),
                secs(l.heartbeat_secs),
                secs(l.ttl_secs),
                move || {
                    let (l, name) = (l.clone(), name.clone());
                    async move {
                        l.coordination
                            .renew(job, &name, &l.owner, current_unix_seconds(), l.ttl_secs)
                            .await
                    }
                },
            )
        });
        let release = lease.map(|l| {
            let name = name.to_string();
            Box::new(move || -> BoxFuture<'static, ()> {
                Box::pin(async move {
                    let _ = l.coordination.release(job, &name, &l.owner).await;
                })
            }) as Release
        });
        let alive = keeper
            .as_ref()
            .map_or_else(LeaseAlive::always, LeaseKeeper::alive);
        Self {
            control: Control::of_rule(db, run_id, kind, name, alive, Some(definition)),
            keeper,
            release,
        }
    }

    /// The one-off run `run_id`, holding `lease`.
    pub(crate) fn oneoff(db: Arc<Mutex<JobsDb>>, run_id: i64, lease: OneoffLease) -> Self {
        let OneoffLease {
            owner,
            timing,
            bucket,
        } = lease;
        let renew_db = db.clone();
        let renew_bucket = bucket.clone();
        let renew_owner = owner.clone();
        let keeper = LeaseKeeper::spawn(
            format!("job #{run_id}"),
            secs(timing.heartbeat_secs),
            secs(timing.ttl_secs),
            move || {
                let (db, bucket, owner) =
                    (renew_db.clone(), renew_bucket.clone(), renew_owner.clone());
                async move {
                    let row = {
                        let db = db.lock().await;
                        LeaseError::from_renewal(db.jobs().oneoff_heartbeat(
                            run_id,
                            &owner,
                            current_unix_seconds(),
                            timing.ttl_secs,
                        ))
                    };
                    let shared = match &bucket {
                        Some((lease, kind, name)) => {
                            lease
                                .renew(*kind, name, &owner, current_unix_seconds(), timing.ttl_secs)
                                .await
                        }
                        None => Ok(()),
                    };
                    renewal_of_both(row, shared)
                }
            },
        );
        let release = bucket.map(|(lease, kind, name)| {
            Box::new(move || -> BoxFuture<'static, ()> {
                Box::pin(async move {
                    let _ = lease.release(kind, &name, &owner).await;
                })
            }) as Release
        });
        Self {
            control: Control::of_run(db, run_id, keeper.alive()),
            keeper: Some(keeper),
            release,
        }
    }

    /// The run ended normally: stop renewing. The caller releases what it
    /// took (a rule lease).
    pub(crate) fn finish(mut self) {
        self.keeper.take();
        self.release.take();
    }

    /// The run ended: stop renewing and release what the run holds.
    pub(crate) async fn end(mut self) {
        self.keeper.take();
        if let Some(release) = self.release.take() {
            release().await;
        }
    }
}

impl Drop for RunCtx {
    fn drop(&mut self) {
        // Stop renewing first (dropping the keeper aborts it).
        self.keeper.take();
        let Some(release) = self.release.take() else {
            return;
        };
        // No runtime (shutdown): the lease lapses after its TTL.
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(release());
        }
    }
}

fn secs(s: i64) -> Duration {
    Duration::from_secs(s.max(1) as u64)
}

/// Pure: one renewal of two leases. A refusal of either is lost; a store
/// error of either is "could not tell" (the keeper retries it).
pub(crate) fn renewal_of_both(
    a: Result<(), LeaseError>,
    b: Result<(), LeaseError>,
) -> Result<(), LeaseError> {
    match (a, b) {
        (Err(LeaseError::Lost), _) | (_, Err(LeaseError::Lost)) => Err(LeaseError::Lost),
        (Err(e), _) | (_, Err(e)) => Err(e),
        (Ok(()), Ok(())) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_of_either_lease_is_lost() {
        let lost = || Err(LeaseError::Lost);
        let down = || Err(LeaseError::Backend("down".into()));
        assert_eq!(renewal_of_both(Ok(()), Ok(())), Ok(()));
        assert_eq!(renewal_of_both(lost(), Ok(())), lost());
        assert_eq!(renewal_of_both(Ok(()), lost()), lost());
        assert_eq!(renewal_of_both(down(), lost()), lost());
        assert_eq!(renewal_of_both(lost(), down()), lost());
        assert_eq!(renewal_of_both(down(), Ok(())), down());
        assert_eq!(renewal_of_both(Ok(()), down()), down());
    }
}
