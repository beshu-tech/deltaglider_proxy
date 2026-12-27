// SPDX-License-Identifier: BUSL-1.1

//! [`ObjectWalk`]: THE paged walk of the job spine. The maintenance phases
//! (re-encrypt, backfill, migrate copy/verify/mirror), lifecycle runs, delete
//! jobs and the version purge run on it. The replication walk
//! (`replication/walk.rs`) is the one other driver: a two-sided walk is
//! another algorithm.
//!
//! A kind supplies a [`WalkStep`]: what a page lists, what it does per item
//! (an object, or a page's batch), how it saves its cursor. The driver owns
//! the rest, per page: the run's [`Control`] (cancel, pause, lost lease) and
//! the shutdown, the walk's [`Gate`], the listing with its retries, the
//! poison-token restart, the items (`concurrency` at a time, settled in
//! order), the save, and the page budget.

use futures::StreamExt;
use tracing::warn;

use super::{stop_if_shutting_down, Control, Stop};
use crate::job_loop::{list_retry_delay, ListFailure, Pager, LIST_ATTEMPTS, MAX_JOB_PAGES};

/// One listing page of a walk.
pub(crate) struct Page<T> {
    pub items: Vec<T>,
    pub is_truncated: bool,
    pub next_token: Option<String>,
}

/// A page listing that failed: what the failure means for the walk, and
/// the text that becomes the run's error when the listing does not recover.
#[derive(Debug)]
pub(crate) struct ListError {
    pub failure: ListFailure,
    pub message: String,
}

impl ListError {
    /// `"{context}: {e}"`, classed by the engine error.
    pub(crate) fn engine(context: &str, e: &crate::deltaglider::EngineError) -> Self {
        Self {
            failure: ListFailure::of(e),
            message: format!("{context}: {e}"),
        }
    }
}

/// What a walk does when the page budget runs out with pages pending.
#[derive(Debug, Clone, Copy)]
pub(crate) enum OnBudget<'a> {
    /// A phase machine fails with this text: falling through would report
    /// the phase done with its tail unseen.
    Fail(&'a str),
    /// The walk ends with [`WalkEnd::budget_spent`]: a cursor loop resumes
    /// from its saved cursor on its next run.
    Report,
}

/// How a walk ended without a stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WalkEnd {
    /// The page budget ran out with pages pending ([`OnBudget::Report`]).
    pub budget_spent: bool,
}

/// A condition outside the run that defers it (a gated backend, a bucket
/// that another job rewrites): asked before each page and before each
/// page's save, so the items it refused are done again on resume.
pub(crate) trait Gate: Sync {
    fn check(&self) -> Result<(), Stop>;
}

/// The kind-specific part of a walk.
pub(crate) trait WalkStep {
    /// What a page holds: an object, or one batch of a page.
    type Item;
    /// What the work on one item ended in.
    type Done;
    /// Before each page's listing: re-read what a config apply can change.
    async fn begin_page(&mut self) -> Result<(), Stop> {
        Ok(())
    }
    /// List one page.
    async fn list(&mut self, token: Option<&str>) -> Result<Page<Self::Item>, ListError>;
    /// The resume token was refused: the walk starts again at page 0. Save
    /// that, so a crash mid-retry does not keep the bad token.
    async fn restart(&mut self) -> Result<(), Stop> {
        self.save(None).await
    }
    /// Save the progress with `token` as the resume cursor (`None`: the walk
    /// is complete).
    async fn save(&mut self, token: Option<&str>) -> Result<(), Stop>;
    /// Every [`ObjectWalk::check_every`] items, before the stop check.
    /// `page_token` is the cursor of the page in progress.
    async fn mid_page(&mut self, _page_token: Option<&str>) -> Result<(), Stop> {
        Ok(())
    }
    /// The work on one item. Up to [`ObjectWalk::concurrency`] items run at
    /// once, so it only reads the step: [`WalkStep::settle`] records it.
    async fn object(&self, item: &Self::Item) -> Self::Done;
    /// `true` when `done` stops the walk: no further item starts.
    fn stops(_done: &Self::Done) -> bool {
        false
    }
    /// `Some(why)`: the backend could not answer now (throttle, 5xx, timeout). The driver settles
    /// no item from it on, and ends the walk with [`Stop::FailedTransient`]; the cursor stays.
    fn unfinished(done: &Self::Done) -> Option<String>;
    /// The name of `item` for [`ObjectWalk::tries`]; `None`: never given up (a migrate copy must
    /// not skip an object).
    fn tries_id(&self, _item: &Self::Item) -> Option<String> {
        None
    }
    /// The item met an unanswered backend [`MAX_UNFINISHED_TRIES`] times: its outcome as its own
    /// failure, so the walk goes on (`Ok`). `Err`: it stays open, and the outcome comes back.
    fn give_up(done: Self::Done, _why: &str) -> Result<Self::Done, Self::Done> {
        Err(done)
    }
    /// An outcome after the item that ended the page: keep only what a redo cannot find again
    /// (an adoption).
    async fn settle_aside(&mut self, _item: &Self::Item, _done: Self::Done) -> Result<(), Stop> {
        Ok(())
    }
    /// The outcome of the item that ended the page unfinished: keep only what a redo cannot find
    /// again (a deleted key).
    async fn keep_unfinished(&mut self, _item: &Self::Item, _done: Self::Done) -> Result<(), Stop> {
        Ok(())
    }
    /// Record one item's outcome, in page order. An `Err` stops the walk.
    async fn settle(&mut self, item: &Self::Item, done: Self::Done) -> Result<(), Stop>;
    /// After the last item of a page, before its save.
    async fn end_page(&mut self) -> Result<(), Stop> {
        Ok(())
    }
    /// Why no further item may start now (a walk that STORES bytes while the
    /// disk it writes to is at level critical): the walk defers, and the
    /// items in flight end. Asked before each item.
    fn refused(&self) -> Option<String> {
        None
    }
}

/// How many times an item may end unfinished (an unanswered backend) before the walk gives up on it.
pub(crate) const MAX_UNFINISHED_TRIES: u32 = 5;

type TryMap = std::collections::HashMap<(String, String), u32>;

/// The tries per (walk, item); in memory, so a restart starts them again.
static TRIES: std::sync::LazyLock<parking_lot::Mutex<TryMap>> =
    std::sync::LazyLock::new(Default::default);

pub(crate) fn count_try(scope: &str, id: &str) -> u32 {
    let mut map = TRIES.lock();
    let n = map.entry((scope.to_string(), id.to_string())).or_insert(0);
    *n += 1;
    *n
}

fn forget_try(scope: &str, id: &str) {
    let mut map = TRIES.lock();
    if !map.is_empty() {
        map.remove(&(scope.to_string(), id.to_string()));
    }
}

pub(crate) fn forget_tries(scope: &str) {
    TRIES.lock().retain(|(s, _), _| s != scope);
}

/// What one try of an item came to: an outcome to settle, or an unfinished one that stops the walk.
enum Tried<D> {
    Settle(D),
    Open(Stop, D),
}

/// One walk: how it stops, resumes and runs its items.
pub(crate) struct ObjectWalk<'a> {
    /// Names the walk in the logs.
    pub name: &'a str,
    /// The run's stop requests (`None`: a preview or an unwind sweep).
    pub control: Option<&'a Control>,
    pub gate: Option<&'a dyn Gate>,
    /// The saved cursor to resume at.
    pub resume: Option<String>,
    /// Also check for a stop (and call [`WalkStep::mid_page`]) every this
    /// many items of a page.
    pub check_every: Option<usize>,
    /// Items of a page in flight at once; with 1, each item settles before
    /// the next one starts.
    pub concurrency: usize,
    pub on_budget: OnBudget<'a>,
    pub max_pages: u32,
    /// Test seam: each item waits this long before it starts.
    pub stall_ms: u64,
    /// Names this walk's try counts; an item that met an unanswered backend
    /// [`MAX_UNFINISHED_TRIES`] times (in any runs) is given up ([`WalkStep::give_up`]).
    pub tries: Option<String>,
}

impl<'a> ObjectWalk<'a> {
    /// A walk from the first page, one item at a time, no control, no gate.
    pub(crate) fn new(name: &'a str, on_budget: OnBudget<'a>) -> Self {
        Self {
            name,
            control: None,
            gate: None,
            resume: None,
            check_every: None,
            concurrency: 1,
            on_budget,
            max_pages: MAX_JOB_PAGES,
            stall_ms: 0,
            tries: None,
        }
    }

    /// Run the walk to its end or to a stop.
    ///
    /// A listing that fails transiently is sent again with the SAME token,
    /// [`LIST_ATTEMPTS`] times with a growing pause: engine tokens are keys,
    /// and a timeout says nothing about them. Only a refused token on the
    /// first page of a resumed walk restarts it from page 0.
    pub(crate) async fn run<S: WalkStep>(self, step: &mut S) -> Result<WalkEnd, Stop> {
        let mut pager = Pager::resuming(self.resume.clone()).with_max_pages(self.max_pages);
        'pages: while pager.begin_page().is_some() {
            self.check().await?;
            stop_if_shutting_down()?;
            self.gate()?;
            step.begin_page().await?;
            let mut attempt = 0u32;
            let page = loop {
                let e = match step.list(pager.token()).await {
                    Ok(p) => break p,
                    Err(e) => e,
                };
                attempt += 1;
                if let Some(pause) = list_retry_delay(e.failure, attempt) {
                    warn!(
                        "{}: listing failed ({}); listing the same page again \
                         ({attempt}/{LIST_ATTEMPTS})",
                        self.name, e.message
                    );
                    tokio::time::sleep(pause).await;
                    continue;
                }
                if pager.restarts_on(e.failure) {
                    warn!(
                        "{}: resume token rejected ({}); restarting from the first page",
                        self.name, e.message
                    );
                    pager.restart_fresh();
                    step.restart().await?;
                    continue 'pages;
                }
                return Err(match e.failure {
                    ListFailure::Transient => Stop::FailedTransient(e.message),
                    _ => Stop::Failed(e.message),
                });
            };
            if let Err(stop) = self.run_page(step, &page.items, pager.token()).await {
                return Err(self.save_settled(step, pager.token(), stop).await);
            }
            let more = pager.advance(page.is_truncated, page.next_token);
            step.save(pager.token()).await?;
            self.check().await?;
            if !more {
                break;
            }
        }
        if let Some(scope) = &self.tries {
            forget_tries(scope);
        }
        if pager.truncated_by_page_budget() {
            return match self.on_budget {
                OnBudget::Fail(why) => Err(why.into()),
                OnBudget::Report => Ok(WalkEnd { budget_spent: true }),
            };
        }
        Ok(WalkEnd {
            budget_spent: false,
        })
    }

    /// The items of one listed page, then the page's end.
    async fn run_page<S: WalkStep>(
        &self,
        step: &mut S,
        items: &[S::Item],
        page_token: Option<&str>,
    ) -> Result<(), Stop> {
        let chunk = self.check_every.unwrap_or(usize::MAX).max(1);
        for (i, part) in items.chunks(chunk).enumerate() {
            if i > 0 {
                step.mid_page(page_token).await?;
                self.check().await?;
            }
            self.run_items(step, part).await?;
        }
        self.gate()?;
        step.end_page().await
    }

    /// THE stop path of a page: the items settled since the last save are
    /// saved (with the page's own cursor) before `stop` ends the run, so a
    /// cancelled or deferred run reports every item it did. A lost lease
    /// saves nothing: the row belongs to its new holder.
    async fn save_settled<S: WalkStep>(
        &self,
        step: &mut S,
        page_token: Option<&str>,
        stop: Stop,
    ) -> Stop {
        if stop == Stop::LeaseLost {
            return stop;
        }
        if let Err(e) = step.mid_page(page_token).await {
            warn!(
                "{}: the progress before the stop ({stop}) was not saved: {e}",
                self.name
            );
        }
        stop
    }

    async fn check(&self) -> Result<(), Stop> {
        match self.control {
            Some(c) => c.check().await,
            None => Ok(()),
        }
    }

    fn gate(&self) -> Result<(), Stop> {
        self.gate.map_or(Ok(()), |g| g.check())
    }

    /// The items, `concurrency` at a time, then their outcomes settled in
    /// page order. An item starts only while the process does not shut
    /// down, the control has no stop, the step refuses nothing and no
    /// earlier outcome stopped the walk (a stop waits for the items in
    /// flight only).
    async fn run_items<S: WalkStep>(&self, step: &mut S, items: &[S::Item]) -> Result<(), Stop> {
        if self.concurrency <= 1 {
            return self.run_items_in_turn(step, items).await;
        }
        let mut rest = items;
        while !rest.is_empty() {
            let started = self.run_batch(step, rest).await?;
            rest = &rest[started..];
        }
        Ok(())
    }

    /// One batch of the items: it ends early after an unanswered item that was given up, so the
    /// caller runs the rest. Returns how many items it started.
    async fn run_batch<S: WalkStep>(&self, step: &mut S, items: &[S::Item]) -> Result<usize, Stop> {
        let mut outcomes: Vec<S::Done> = Vec::with_capacity(items.len());
        let mut stopped_by: Option<Stop> = None;
        let mut stop_seen = false;
        {
            let step: &S = step;
            let stall = self.stall_ms;
            let mut next = items.iter();
            let mut in_flight = futures::stream::FuturesOrdered::new();
            let mut stopped = false;
            loop {
                while !stopped
                    && in_flight.len() < self.concurrency.max(1)
                    && !crate::shutdown::is_shutting_down()
                {
                    if next.len() > 0 {
                        stopped_by = self
                            .control
                            .and_then(|c| c.stop_now())
                            .or_else(|| step.refused().map(Stop::Deferred));
                        if stopped_by.is_some() {
                            stopped = true;
                            break;
                        }
                    }
                    let Some(item) = next.next() else { break };
                    in_flight.push_back(async move {
                        if stall > 0 {
                            tokio::time::sleep(std::time::Duration::from_millis(stall)).await;
                        }
                        step.object(item).await
                    });
                }
                let Some(done) = in_flight.next().await else {
                    break;
                };
                stop_seen |= S::stops(&done);
                stopped |= stop_seen || S::unfinished(&done).is_some();
                outcomes.push(done);
            }
        }
        let started = outcomes.len();
        // After the first outcome that ends the page, the others only keep what a redo cannot find.
        let mut ended: Option<Stop> = None;
        for (item, done) in items.iter().zip(outcomes) {
            if ended.is_some() {
                if let Err(e) = step.settle_aside(item, done).await {
                    warn!("{}: an outcome after the stop was not kept: {e}", self.name);
                }
                continue;
            }
            let settled = match self.after_try(&*step, item, done) {
                Tried::Settle(done) => step.settle(item, done).await,
                Tried::Open(stop, done) => Err(self.keep_open(step, item, done, stop).await),
            };
            ended = settled.err();
        }
        if let Some(stop) = ended {
            return Err(stop);
        }
        if started < items.len() && (stop_seen || stopped_by.is_some()) {
            stop_if_shutting_down()?;
            return Err(stopped_by.unwrap_or_else(|| {
                Stop::Failed(format!(
                    "{}: the walk stopped before item {} of its page",
                    self.name,
                    started + 1
                ))
            }));
        }
        if started < items.len() {
            stop_if_shutting_down()?;
            if started == 0 {
                return Err(Stop::Failed(format!(
                    "{}: no item of the page started",
                    self.name
                )));
            }
        }
        Ok(started)
    }

    /// The stop of an unfinished item, after the step kept what a redo cannot find again.
    async fn keep_open<S: WalkStep>(
        &self,
        step: &mut S,
        item: &S::Item,
        done: S::Done,
        stop: Stop,
    ) -> Stop {
        if let Err(e) = step.keep_unfinished(item, done).await {
            warn!(
                "{}: an outcome before the stop was not kept: {e}",
                self.name
            );
        }
        stop
    }

    /// The outcome of one try of `item`: an unfinished one ends the walk transient, until the
    /// item's tries are used up and the step turns it into the item's own failure.
    fn after_try<S: WalkStep>(&self, step: &S, item: &S::Item, done: S::Done) -> Tried<S::Done> {
        let (scope, id) = (self.tries.as_deref(), step.tries_id(item));
        let Some(why) = S::unfinished(&done) else {
            if let (Some(scope), Some(id)) = (scope, id) {
                forget_try(scope, &id);
            }
            return Tried::Settle(done);
        };
        let mut done = done;
        if let (Some(scope), Some(id)) = (scope, id) {
            if count_try(scope, &id) >= MAX_UNFINISHED_TRIES {
                match S::give_up(done, &why) {
                    Ok(failed) => {
                        warn!(
                            "{}: gave up on '{id}' after {MAX_UNFINISHED_TRIES} tries: {why}",
                            self.name
                        );
                        return Tried::Settle(failed);
                    }
                    Err(open) => done = open,
                }
            }
        }
        Tried::Open(Stop::FailedTransient(why), done)
    }

    /// One item at a time: each item settles before the next one starts,
    /// so a step's counters are current while the page runs.
    async fn run_items_in_turn<S: WalkStep>(
        &self,
        step: &mut S,
        items: &[S::Item],
    ) -> Result<(), Stop> {
        for (i, item) in items.iter().enumerate() {
            stop_if_shutting_down()?;
            if let Some(stop) = self
                .control
                .and_then(|c| c.stop_now())
                .or_else(|| step.refused().map(Stop::Deferred))
            {
                return Err(stop);
            }
            if self.stall_ms > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(self.stall_ms)).await;
            }
            let done = step.object(item).await;
            let done = match self.after_try(&*step, item, done) {
                Tried::Settle(done) => done,
                Tried::Open(stop, done) => {
                    return Err(self.keep_open(step, item, done, stop).await)
                }
            };
            let stops = S::stops(&done);
            step.settle(item, done).await?;
            if stops && i + 1 < items.len() {
                return Err(Stop::Failed(format!(
                    "{}: the walk stopped before item {} of its page",
                    self.name,
                    i + 2
                )));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "walk_tests.rs"]
mod tests;
