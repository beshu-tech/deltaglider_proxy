// SPDX-License-Identifier: BUSL-1.1

//! THE reader of a run's stop requests. Every kind stops through it:
//!
//! - an operator cancel or kill moves the run row to `cancelling`
//!   (`RunEvent::Cancel`);
//! - an operator pause sets the rule's `paused` flag (`job_rules`);
//! - a config apply that changes, disables or removes the rule publishes
//!   the live rules on the jobs DB ([`LiveRules`]);
//! - the run's lease keeper gives the lease up ([`LeaseAlive`]).
//!
//! The requests live in the jobs DB, so an operator request reaches the
//! runner of THIS node (the jobs DB is node-local). [`verdict`] is the one
//! decision; a request once seen stays seen.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Mutex;

use super::{LiveRules, RuleDefinition, Stop};
use crate::background::LeaseAlive;
use crate::config_db::job_store::{RuleKind, RunStatus};
use crate::config_db::JobsDb;

/// Pure: THE stop decision. A cancel beats everything (an operator kill of
/// a run whose lease lapsed still ends as cancelled where it can); a lost
/// lease beats a pause (the run must not settle a row that is not its own
/// any more). A pause the run started under is waived (a run-now of a
/// paused rule) until a resume. A changed rule stops its run last.
pub(crate) fn verdict(
    cancel_requested: bool,
    lease_ok: bool,
    paused: bool,
    pause_waived: bool,
    rule_changed: bool,
) -> Option<Stop> {
    if cancel_requested {
        Some(Stop::Cancelled)
    } else if !lease_ok {
        Some(Stop::LeaseLost)
    } else if paused && !pause_waived {
        Some(Stop::Paused)
    } else if rule_changed {
        Some(Stop::RuleChanged)
    } else {
        None
    }
}

/// What the DB said at the last read.
#[derive(Clone, Copy, Default)]
struct Seen {
    cancel: bool,
    paused: bool,
    pause_waived: bool,
    rule_changed: bool,
}

/// Where a run's requests live.
#[derive(Clone)]
struct Source {
    db: Arc<Mutex<JobsDb>>,
    run_id: i64,
    /// The rule whose `paused` flag pauses this run (`None`: a one-off).
    rule: Option<(RuleKind, String)>,
    /// The rule as the run started with it (`None`: not compared).
    definition: Option<RuleDefinition>,
}

impl Source {
    /// The requests in the DB. A DB error reads as "no request" (the next
    /// read tries again).
    async fn read(&self) -> Seen {
        let db = self.db.lock().await;
        let run = db.jobs().run(self.run_id).ok().flatten();
        let mut seen = Seen {
            cancel: run
                .as_ref()
                .is_some_and(|r| matches!(r.status, RunStatus::Cancelling | RunStatus::Cancelled)),
            ..Seen::default()
        };
        if let Some((kind, name)) = &self.rule {
            let state = db.jobs().rule_state(*kind, name).ok().flatten();
            seen.paused = state.is_some_and(|st| st.paused);
            seen.pause_waived = run.is_some_and(|r| r.pause_waived());
            let live = db.live_rules.borrow();
            seen.rule_changed = self
                .definition
                .as_ref()
                .zip(live.as_ref())
                .is_some_and(|(mine, live)| !LiveRules::runs(live, *kind, name, mine));
        }
        seen
    }

    async fn refresh(&self, seen: &parking_lot::Mutex<Seen>) {
        let read = self.read().await;
        let mut seen = seen.lock();
        let cancel = seen.cancel || read.cancel;
        *seen = Seen { cancel, ..read };
    }
}

/// The stop requests of one run.
pub(crate) struct Control {
    source: Source,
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
                definition: None,
            },
            lease,
            seen: Arc::default(),
            watcher: None,
        }
    }

    /// The control of a run of rule `name` that started as `definition`
    /// (`None`: a change of the rule does not stop it).
    pub(crate) fn of_rule(
        db: Arc<Mutex<JobsDb>>,
        run_id: i64,
        kind: RuleKind,
        name: &str,
        lease: LeaseAlive,
        definition: Option<RuleDefinition>,
    ) -> Self {
        let mut c = Self::of_run(db, run_id, lease);
        c.source.rule = Some((kind, name.to_string()));
        c.source.definition = definition;
        c
    }

    /// Read the DB now, then every `poll` in a task: [`Control::stop_now`]
    /// answers without a read (a run that checks between the keys of a
    /// batch, or per object).
    pub(crate) async fn watch(&mut self, poll: Duration) {
        self.source.refresh(&self.seen).await;
        let (source, seen) = (self.source.clone(), self.seen.clone());
        let task = tokio::spawn(async move {
            loop {
                tokio::time::sleep(poll).await;
                source.refresh(&seen).await;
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
        let seen = *self.seen.lock();
        verdict(
            seen.cancel,
            self.lease.is_alive(),
            seen.paused,
            seen.pause_waived,
            seen.rule_changed,
        )
    }

    /// THE stop check: read the requests, then `Err` with the reason to
    /// stop now.
    pub(crate) async fn check(&self) -> Result<(), Stop> {
        if !self.seen.lock().cancel {
            self.source.refresh(&self.seen).await;
        }
        match self.stop_now() {
            Some(stop) => Err(stop),
            None => Ok(()),
        }
    }

    /// Only the operator cancel (a drain that must not stop for a pause).
    pub(crate) async fn cancel_requested(&self) -> bool {
        if !self.seen.lock().cancel {
            self.source.refresh(&self.seen).await;
        }
        self.seen.lock().cancel
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn verdict_table() {
        use Stop::*;
        // (cancel, lease_ok, paused, waived, changed) -> verdict
        let rows: [(bool, bool, bool, bool, bool, Option<Stop>); 12] = [
            (false, true, false, false, false, None),
            (true, true, false, false, false, Some(Cancelled)),
            (true, false, true, false, true, Some(Cancelled)),
            (false, false, false, false, false, Some(LeaseLost)),
            (false, false, true, false, true, Some(LeaseLost)),
            (false, true, true, false, false, Some(Paused)),
            (false, true, true, false, true, Some(Paused)),
            (false, true, true, true, false, None),
            (false, true, true, true, true, Some(RuleChanged)),
            (false, true, false, false, true, Some(RuleChanged)),
            (true, true, true, true, false, Some(Cancelled)),
            (false, false, true, true, false, Some(LeaseLost)),
        ];
        for (c, l, p, w, r, want) in rows {
            assert_eq!(verdict(c, l, p, w, r), want, "{c} {l} {p} {w} {r}");
        }
    }

    proptest! {
        /// Nothing asked and the lease held: the run goes on; any request
        /// stops it, and only a cancel ends it as cancelled.
        #[test]
        fn verdict_stops_exactly_on_a_request(c: bool, l: bool, p: bool, w: bool, r: bool) {
            let v = verdict(c, l, p, w, r);
            let asked = c || !l || (p && !w) || r;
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
            None,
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
            .rule_run_request_kill(RuleKind::Lifecycle, "r", id)
            .unwrap());
        assert_eq!(c.check().await, Err(Stop::Cancelled));
        assert_eq!(
            db.lock().await.jobs().run(id).unwrap().unwrap().status,
            RunStatus::Cancelling
        );
    }

    /// A run-now of a paused rule runs; a pause clicked after a resume stops
    /// it.
    #[tokio::test]
    async fn a_waived_pause_ends_with_a_resume() {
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
        db.lock().await.jobs().rule_run_waive_pause(id).unwrap();
        let c = Control::of_rule(
            db.clone(),
            id,
            RuleKind::Lifecycle,
            "w",
            LeaseAlive::always(),
            None,
        );
        let shown = || async {
            db.lock()
                .await
                .jobs()
                .run(id)
                .unwrap()
                .unwrap()
                .pause_waived()
        };
        assert_eq!(c.check().await, Ok(()), "waived");
        assert!(shown().await, "the API shows the waiver");
        // A resume and a pause between two reads of the run: the pause counts.
        pause(false).await;
        pause(true).await;
        assert!(!shown().await);
        assert_eq!(c.check().await, Err(Stop::Paused));
    }

    /// An apply that changes, disables or removes the rule stops its run; an
    /// apply that leaves it as it was does not.
    #[tokio::test]
    async fn a_changed_rule_stops_its_run() {
        let def = |body: &str| RuleDefinition {
            body: body.into(),
            enabled: true,
            on: true,
        };
        let db = db();
        let id = rule_run(&db, "c").await;
        let c = Control::of_rule(
            db.clone(),
            id,
            RuleKind::Lifecycle,
            "c",
            LeaseAlive::always(),
            Some(def("30d")),
        );
        let publish = |name: &str, d: RuleDefinition| {
            let (db, live) = (db.clone(), LiveRules::of([(RuleKind::Lifecycle, name, d)]));
            async move { *db.lock().await.live_rules.borrow_mut() = Some(live) }
        };
        assert_eq!(c.check().await, Ok(()), "nothing published yet");
        publish("c", def("30d")).await;
        assert_eq!(c.check().await, Ok(()));
        publish("c", def("90d")).await;
        assert_eq!(c.check().await, Err(Stop::RuleChanged));
        publish(
            "c",
            RuleDefinition {
                on: false,
                ..def("30d")
            },
        )
        .await;
        assert_eq!(c.check().await, Err(Stop::RuleChanged), "switched off");
        publish("other", def("30d")).await;
        assert_eq!(c.check().await, Err(Stop::RuleChanged), "removed");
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
            None,
        );
        c.watch(Duration::from_millis(20)).await;
        assert_eq!(c.stop_now(), Some(Stop::Paused), "read at start");
        db.lock()
            .await
            .jobs()
            .rule_run_request_kill(RuleKind::Lifecycle, "p", id)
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
