// SPDX-License-Identifier: BUSL-1.1

//! THE reader of a run's stop requests. Every kind stops through it:
//!
//! - an operator cancel or kill moves the run row to `cancelling`
//!   (`RunEvent::Cancel`);
//! - an operator pause sets the rule's `paused` flag (`job_rules`);
//! - the run's lease keeper gives the lease up ([`LeaseAlive`]).
//!
//! The requests live in the jobs DB, so an operator request reaches the
//! runner of THIS node (the jobs DB is node-local). [`verdict`] is the one
//! decision; a request once seen stays seen.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Mutex;

use super::Stop;
use crate::background::LeaseAlive;
use crate::config_db::job_store::RuleKind;
use crate::config_db::JobsDb;

/// Pure: THE stop decision. A cancel beats everything (an operator kill of
/// a run whose lease lapsed still ends as cancelled where it can); a lost
/// lease beats a pause (the run must not settle a row that is not its own
/// any more). A pause the run started under is waived (a run-now of a
/// paused rule) until the rule is seen unpaused once.
pub(crate) fn verdict(
    cancel_requested: bool,
    lease_ok: bool,
    paused: bool,
    pause_waived: bool,
) -> Option<Stop> {
    if cancel_requested {
        Some(Stop::Cancelled)
    } else if !lease_ok {
        Some(Stop::LeaseLost)
    } else if paused && !pause_waived {
        Some(Stop::Paused)
    } else {
        None
    }
}

/// What the DB said at the last read.
#[derive(Default)]
struct Seen {
    cancel: bool,
    paused: bool,
}

/// Where a run's requests live.
#[derive(Clone)]
struct Source {
    db: Arc<Mutex<JobsDb>>,
    run_id: i64,
    /// The rule whose `paused` flag pauses this run (`None`: a one-off).
    rule: Option<(RuleKind, String)>,
}

impl Source {
    /// (cancel, paused) from the DB. A DB error reads as "no request" (the
    /// next read tries again).
    async fn read(&self, cancel_only: bool) -> (bool, bool) {
        let db = self.db.lock().await;
        let cancel = db.jobs().run_cancel_requested(self.run_id).unwrap_or(false);
        let paused = match (&self.rule, cancel_only) {
            (Some((kind, name)), false) => matches!(
                db.jobs().rule_state(*kind, name),
                Ok(Some(st)) if st.paused
            ),
            _ => false,
        };
        (cancel, paused)
    }

    async fn refresh(&self, seen: &parking_lot::Mutex<Seen>, cancel_only: bool) {
        let (cancel, paused) = self.read(cancel_only).await;
        let mut seen = seen.lock();
        seen.cancel |= cancel;
        if !cancel_only {
            seen.paused = paused;
        }
    }
}

/// The stop requests of one run.
pub(crate) struct Control {
    source: Source,
    pause_waived: AtomicBool,
    lease: LeaseAlive,
    seen: Arc<parking_lot::Mutex<Seen>>,
    /// A task that reads the DB on a timer for [`Control::stop_now`]
    /// ([`Control::watch`]).
    watcher: Option<tokio::task::AbortHandle>,
}

impl Drop for Control {
    fn drop(&mut self) {
        if let Some(w) = self.watcher.take() {
            w.abort();
        }
    }
}

impl Control {
    /// The control of a one-off run (no pause).
    pub(crate) fn of_run(db: Arc<Mutex<JobsDb>>, run_id: i64, lease: LeaseAlive) -> Self {
        Self {
            source: Source {
                db,
                run_id,
                rule: None,
            },
            pause_waived: AtomicBool::new(false),
            lease,
            seen: Arc::default(),
            watcher: None,
        }
    }

    /// The control of a run of rule `name`. `pause_waived`: the rule was
    /// paused when an explicit run of it started.
    pub(crate) fn of_rule(
        db: Arc<Mutex<JobsDb>>,
        run_id: i64,
        kind: RuleKind,
        name: &str,
        lease: LeaseAlive,
        pause_waived: bool,
    ) -> Self {
        let mut c = Self::of_run(db, run_id, lease);
        c.source.rule = Some((kind, name.to_string()));
        c.pause_waived = AtomicBool::new(pause_waived);
        c
    }

    /// Read the DB now, then every `poll` in a task: [`Control::stop_now`]
    /// answers without a read (a run that checks between the keys of a
    /// batch, or per object).
    pub(crate) async fn watch(&mut self, poll: Duration) {
        self.source.refresh(&self.seen, false).await;
        let (source, seen) = (self.source.clone(), self.seen.clone());
        let task = tokio::spawn(async move {
            loop {
                tokio::time::sleep(poll).await;
                source.refresh(&seen, false).await;
            }
        });
        if let Some(old) = self.watcher.replace(task.abort_handle()) {
            old.abort();
        }
    }

    /// The lease verdict alone (no DB read).
    #[cfg(test)]
    pub(crate) fn lease_alive(&self) -> bool {
        self.lease.is_alive()
    }

    /// THE stop decision ([`verdict`]) on what was last read.
    pub(crate) fn stop_now(&self) -> Option<Stop> {
        let (cancel, paused) = {
            let seen = self.seen.lock();
            (seen.cancel, seen.paused)
        };
        if !paused {
            self.pause_waived.store(false, Ordering::Relaxed);
        }
        verdict(
            cancel,
            self.lease.is_alive(),
            paused,
            self.pause_waived.load(Ordering::Relaxed),
        )
    }

    /// THE stop check: read the requests, then `Err` with the reason to
    /// stop now.
    pub(crate) async fn check(&self) -> Result<(), Stop> {
        if !self.seen.lock().cancel {
            self.source.refresh(&self.seen, false).await;
        }
        match self.stop_now() {
            Some(stop) => Err(stop),
            None => Ok(()),
        }
    }

    /// Only the operator cancel (a drain that must not stop for a pause).
    pub(crate) async fn cancel_requested(&self) -> bool {
        if !self.seen.lock().cancel {
            self.source.refresh(&self.seen, true).await;
        }
        self.seen.lock().cancel
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config_db::job_store::RunStatus;
    use proptest::prelude::*;

    #[test]
    fn verdict_table() {
        use Stop::*;
        // (cancel, lease_ok, paused, waived) -> verdict
        let rows: [(bool, bool, bool, bool, Option<Stop>); 9] = [
            (false, true, false, false, None),
            (true, true, false, false, Some(Cancelled)),
            (true, false, true, false, Some(Cancelled)),
            (false, false, false, false, Some(LeaseLost)),
            (false, false, true, false, Some(LeaseLost)),
            (false, true, true, false, Some(Paused)),
            (false, true, true, true, None),
            (true, true, true, true, Some(Cancelled)),
            (false, false, true, true, Some(LeaseLost)),
        ];
        for (c, l, p, w, want) in rows {
            assert_eq!(verdict(c, l, p, w), want, "{c} {l} {p} {w}");
        }
    }

    proptest! {
        /// Nothing asked and the lease held: the run goes on; any request
        /// stops it, and only a cancel ends it as cancelled.
        #[test]
        fn verdict_stops_exactly_on_a_request(c: bool, l: bool, p: bool, w: bool) {
            let v = verdict(c, l, p, w);
            let asked = c || !l || (p && !w);
            prop_assert_eq!(v.is_some(), asked);
            prop_assert_eq!(v == Some(Stop::Cancelled), c);
        }
    }

    fn db() -> Arc<Mutex<JobsDb>> {
        Arc::new(Mutex::new(JobsDb::in_memory("testpass").unwrap()))
    }

    async fn rule_run(db: &Arc<Mutex<JobsDb>>, name: &str) -> i64 {
        let g = db.lock().await;
        g.jobs().rule_ensure(RuleKind::Lifecycle, name, 0).unwrap();
        g.jobs()
            .rule_run_begin(RuleKind::Lifecycle, name, 1, "scheduler")
            .unwrap()
    }

    /// The three operator requests reach a run through the DB alone.
    #[tokio::test]
    async fn a_kill_and_a_pause_reach_the_run_through_the_db() {
        let db = db();
        let id = rule_run(&db, "r").await;
        let c = Control::of_rule(
            db.clone(),
            id,
            RuleKind::Lifecycle,
            "r",
            LeaseAlive::always(),
            false,
        );
        assert_eq!(c.check().await, Ok(()));
        db.lock()
            .await
            .jobs()
            .rule_set_paused(RuleKind::Lifecycle, "r", true)
            .unwrap();
        assert_eq!(c.check().await, Err(Stop::Paused));
        assert!(db
            .lock()
            .await
            .jobs()
            .rule_run_request_kill(RuleKind::Lifecycle, "r")
            .unwrap());
        assert_eq!(c.check().await, Err(Stop::Cancelled));
        assert_eq!(
            db.lock().await.jobs().run(id).unwrap().unwrap().status,
            RunStatus::Cancelling
        );
    }

    /// A run-now of a paused rule runs; a pause clicked after the rule was
    /// seen unpaused stops it.
    #[tokio::test]
    async fn a_waived_pause_ends_once_the_rule_is_seen_unpaused() {
        let db = db();
        let id = rule_run(&db, "w").await;
        let pause = |on: bool| {
            let db = db.clone();
            async move {
                db.lock()
                    .await
                    .jobs()
                    .rule_set_paused(RuleKind::Lifecycle, "w", on)
                    .unwrap();
            }
        };
        pause(true).await;
        let c = Control::of_rule(
            db.clone(),
            id,
            RuleKind::Lifecycle,
            "w",
            LeaseAlive::always(),
            true,
        );
        assert_eq!(c.check().await, Ok(()), "waived");
        pause(false).await;
        assert_eq!(c.check().await, Ok(()));
        pause(true).await;
        assert_eq!(c.check().await, Err(Stop::Paused));
    }

    /// A one-off has no pause; its cancel is sticky once seen.
    #[tokio::test]
    async fn a_one_off_reads_only_its_cancel() {
        let db = db();
        let id = db
            .lock()
            .await
            .jobs()
            .oneoff_create("reencrypt", "b", "counting", None, "admin", 0)
            .unwrap()
            .unwrap();
        let c = Control::of_run(db.clone(), id, LeaseAlive::always());
        assert!(!c.cancel_requested().await);
        db.lock().await.jobs().oneoff_request_cancel(id).unwrap();
        assert!(c.cancel_requested().await);
        assert_eq!(c.check().await, Err(Stop::Cancelled));
    }

    /// A watching control reads the DB once at start, then on its timer;
    /// `stop_now` answers from the last read.
    #[tokio::test]
    async fn a_watching_control_sees_a_request_within_its_interval() {
        let db = db();
        let id = rule_run(&db, "p").await;
        db.lock()
            .await
            .jobs()
            .rule_set_paused(RuleKind::Lifecycle, "p", true)
            .unwrap();
        let mut c = Control::of_rule(
            db.clone(),
            id,
            RuleKind::Lifecycle,
            "p",
            LeaseAlive::always(),
            false,
        );
        c.watch(Duration::from_millis(20)).await;
        assert_eq!(c.stop_now(), Some(Stop::Paused), "read at start");
        db.lock()
            .await
            .jobs()
            .rule_run_request_kill(RuleKind::Lifecycle, "p")
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while c.stop_now() != Some(Stop::Cancelled) && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(c.check().await, Err(Stop::Cancelled));
    }

    #[tokio::test]
    async fn a_lost_lease_stops_the_run() {
        let db = db();
        let id = rule_run(&db, "l").await;
        let c = Control::of_run(db, id, LeaseAlive::already_lost());
        assert_eq!(c.check().await, Err(Stop::LeaseLost));
    }
}
