// SPDX-License-Identifier: BUSL-1.1

//! The total time of an S3 request (`DGP_REQUEST_TIMEOUT_SECS`), with pauses.
//!
//! A request body above the spool threshold, and every later phase that has
//! its own progress bound (the codec's stall watchdog, the upload to the
//! backend, the encrypting write), runs under that bound instead of the total:
//! a slow client or a large file is cut only when it stalls, never because it
//! is large. Each such phase takes a [`pause`]; the total clock stands still
//! while at least one pause is held. A phase with no bound of its own keeps
//! the total, and the request ends with `504`.
//!
//! [`DeadlineClock`] is the pure rule on a clock that the caller gives
//! (milliseconds). [`request_deadline`] is the middleware that runs it.

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use std::sync::{Arc, Mutex};
use tokio::time::Instant;

/// What the supervisor does at a given time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Check again after this many milliseconds.
    Wait(u64),
    /// A pause is held: nothing runs out until it ends.
    Paused,
    /// The request used its whole budget.
    Expired,
}

/// Pure: the total clock of one request. Time that passes while a pause is
/// held does not count.
#[derive(Debug)]
pub struct DeadlineClock {
    budget_ms: u64,
    start: u64,
    /// Pauses held now (they nest).
    pauses: u32,
    /// When the first held pause began.
    paused_since: u64,
    /// The time of the pauses that ended.
    paused_total: u64,
}

impl DeadlineClock {
    pub fn new(now: u64, budget_ms: u64) -> Self {
        Self {
            budget_ms,
            start: now,
            pauses: 0,
            paused_since: 0,
            paused_total: 0,
        }
    }

    pub fn pause(&mut self, now: u64) {
        if self.pauses == 0 {
            self.paused_since = now;
        }
        self.pauses += 1;
    }

    pub fn resume(&mut self, now: u64) {
        match self.pauses {
            0 => {}
            1 => {
                self.pauses = 0;
                self.paused_total += now.saturating_sub(self.paused_since);
            }
            _ => self.pauses -= 1,
        }
    }

    /// The time that counts against the budget at `now`.
    fn used(&self, now: u64) -> u64 {
        let open = if self.pauses > 0 {
            now.saturating_sub(self.paused_since)
        } else {
            0
        };
        now.saturating_sub(self.start)
            .saturating_sub(self.paused_total)
            .saturating_sub(open)
    }

    pub fn check(&self, now: u64) -> Verdict {
        if self.pauses > 0 {
            return Verdict::Paused;
        }
        match self.budget_ms.checked_sub(self.used(now)) {
            Some(left) if left > 0 => Verdict::Wait(left),
            _ => Verdict::Expired,
        }
    }
}

struct Handle {
    clock: Mutex<DeadlineClock>,
    base: Instant,
    /// Wakes the supervisor when a pause starts or ends.
    changed: tokio::sync::Notify,
}

impl Handle {
    fn new(budget: std::time::Duration) -> Self {
        Self {
            clock: Mutex::new(DeadlineClock::new(
                0,
                u64::try_from(budget.as_millis()).unwrap_or(u64::MAX / 2),
            )),
            base: Instant::now(),
            changed: tokio::sync::Notify::new(),
        }
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.base.elapsed().as_millis()).unwrap_or(u64::MAX / 2)
    }
}

tokio::task_local! {
    static CURRENT: Arc<Handle>;
}

/// RAII: the total clock of the current request stands still until this is
/// dropped.
#[must_use = "the total clock runs again when this is dropped"]
pub struct Pause(Option<Arc<Handle>>);

/// Pause the total clock of the current request, for a phase that has its
/// own progress bound. Outside a request (a job, a test) it does nothing.
pub fn pause() -> Pause {
    let handle = CURRENT.try_with(Arc::clone).ok();
    if let Some(h) = &handle {
        let now = h.now_ms();
        h.clock.lock().expect("deadline mutex poisoned").pause(now);
        h.changed.notify_one();
    }
    Pause(handle)
}

impl Drop for Pause {
    fn drop(&mut self) {
        if let Some(h) = self.0.take() {
            let now = h.now_ms();
            h.clock.lock().expect("deadline mutex poisoned").resume(now);
            h.changed.notify_one();
        }
    }
}

/// The clock of a request, for a task that the request spawns: its
/// [`pause`] stops the clock of that request. A handle of a finished request
/// does nothing.
#[derive(Clone)]
pub struct DeadlineHandle(Arc<Handle>);

impl std::fmt::Debug for DeadlineHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DeadlineHandle")
    }
}

/// The clock of the current request (`None` outside a request).
pub fn capture() -> Option<DeadlineHandle> {
    CURRENT.try_with(|h| DeadlineHandle(h.clone())).ok()
}

/// Run `fut` on the clock of a captured request, so its pauses count there.
pub async fn within<F: std::future::Future>(handle: Option<DeadlineHandle>, fut: F) -> F::Output {
    match handle {
        Some(h) => CURRENT.scope(h.0, fut).await,
        None => fut.await,
    }
}

/// The budget of the total clock.
#[derive(Debug, Clone, Copy)]
pub struct RequestBudget(pub std::time::Duration);

/// The middleware that replaces a plain request timeout: `504` when the
/// request used its budget, not counting the paused time.
pub async fn request_deadline(
    State(budget): State<RequestBudget>,
    request: Request,
    next: Next,
) -> Response {
    let handle = Arc::new(Handle::new(budget.0));
    let work = CURRENT.scope(handle.clone(), next.run(request));
    tokio::pin!(work);
    loop {
        let verdict = {
            let now = handle.now_ms();
            handle
                .clock
                .lock()
                .expect("deadline mutex poisoned")
                .check(now)
        };
        match verdict {
            Verdict::Expired => return StatusCode::GATEWAY_TIMEOUT.into_response(),
            Verdict::Wait(ms) => {
                tokio::select! {
                    response = &mut work => return response,
                    () = handle.changed.notified() => {}
                    () = tokio::time::sleep(std::time::Duration::from_millis(ms)) => {}
                }
            }
            Verdict::Paused => {
                tokio::select! {
                    response = &mut work => return response,
                    () = handle.changed.notified() => {}
                }
            }
        }
    }
}

/// Run `work` as the handler of one request under the production
/// middleware with `budget`: the status that the middleware answers.
#[cfg(test)]
pub(crate) async fn status_under_budget<F>(budget: std::time::Duration, work: F) -> StatusCode
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    use axum::routing::get;
    use tower::ServiceExt;
    let work = Arc::new(tokio::sync::Mutex::new(Some(work)));
    let app = axum::Router::new()
        .route(
            "/",
            get(move || {
                let work = work.clone();
                async move {
                    let work = work.lock().await.take().expect("one request");
                    work.await;
                    "done"
                }
            }),
        )
        .layer(axum::middleware::from_fn_with_state(
            RequestBudget(budget),
            request_deadline,
        ));
    let req = axum::http::Request::builder()
        .uri("/")
        .body(axum::body::Body::empty())
        .unwrap();
    app.oneshot(req).await.unwrap().status()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[tokio::test]
    async fn a_spawned_task_pauses_the_clock_of_its_request() {
        let handle = Arc::new(Handle::new(std::time::Duration::from_secs(60)));
        let captured = CURRENT.scope(handle.clone(), async { capture() }).await;
        assert!(captured.is_some());
        let (held_tx, held_rx) = tokio::sync::oneshot::channel();
        let (end_tx, end_rx) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(within(captured, async move {
            let _pause = pause();
            held_tx.send(()).unwrap();
            let _ = end_rx.await;
        }));
        held_rx.await.unwrap();
        let verdict = |h: &Handle| h.clock.lock().unwrap().check(h.now_ms());
        assert_eq!(verdict(&handle), Verdict::Paused);
        end_tx.send(()).unwrap();
        task.await.unwrap();
        assert!(
            matches!(verdict(&handle), Verdict::Wait(_)),
            "the pause ends with the task"
        );
    }

    #[tokio::test]
    async fn a_task_outside_every_request_pauses_nothing() {
        assert!(capture().is_none());
        within(None, async {
            drop(pause());
        })
        .await;
    }

    #[test]
    fn the_budget_runs_out_without_a_pause() {
        let c = DeadlineClock::new(0, 300_000);
        assert_eq!(c.check(0), Verdict::Wait(300_000));
        assert_eq!(c.check(299_999), Verdict::Wait(1));
        assert_eq!(c.check(300_000), Verdict::Expired);
        assert_eq!(c.check(9_000_000), Verdict::Expired);
    }

    #[test]
    fn a_pause_stops_the_clock_and_resume_restarts_it() {
        let mut c = DeadlineClock::new(0, 300_000);
        c.pause(100_000);
        // Hours pass: nothing runs out while the pause is held.
        assert_eq!(c.check(10_000_000), Verdict::Paused);
        c.resume(10_100_000);
        // 100 s were used before the pause; 200 s are left.
        assert_eq!(c.check(10_100_000), Verdict::Wait(200_000));
        assert_eq!(c.check(10_299_999), Verdict::Wait(1));
        assert_eq!(c.check(10_300_000), Verdict::Expired);
    }

    #[test]
    fn pauses_nest_and_the_clock_runs_when_the_last_one_ends() {
        let mut c = DeadlineClock::new(0, 1_000);
        c.pause(100);
        c.pause(200);
        c.resume(300);
        assert_eq!(c.check(5_000), Verdict::Paused, "one pause is still held");
        c.resume(400);
        // Used: 100 ms before the pauses.
        assert_eq!(c.check(400), Verdict::Wait(900));
        assert_eq!(c.check(1_300), Verdict::Expired);
    }

    #[test]
    fn a_resume_without_a_pause_changes_nothing() {
        let mut c = DeadlineClock::new(0, 1_000);
        c.resume(500);
        assert_eq!(c.check(500), Verdict::Wait(500));
    }

    #[test]
    fn a_phase_with_no_bound_keeps_the_total() {
        // Pause for the body (a minute), then a phase without a bound.
        let mut c = DeadlineClock::new(0, 300_000);
        c.pause(1_000);
        c.resume(61_000);
        assert_eq!(c.check(61_000), Verdict::Wait(299_000));
        assert_eq!(c.check(360_000), Verdict::Expired);
    }

    proptest! {
        /// However the pauses fall, the time inside them never counts, and
        /// the rest counts in full.
        #[test]
        fn only_unpaused_time_counts(
            budget in 1u64..1_000_000,
            spans in proptest::collection::vec((0u64..50_000, 0u64..50_000), 0..20),
        ) {
            let mut c = DeadlineClock::new(0, budget);
            let (mut t, mut running) = (0u64, 0u64);
            for (run, paused) in spans {
                t += run;
                running += run;
                c.pause(t);
                t += paused;
                c.resume(t);
            }
            match c.check(t) {
                Verdict::Wait(left) => prop_assert_eq!(left, budget - running),
                Verdict::Expired => prop_assert!(running >= budget),
                Verdict::Paused => prop_assert!(false, "no pause is held"),
            }
        }
    }

    fn app(budget: std::time::Duration, work: std::time::Duration, paused: bool) -> axum::Router {
        use axum::routing::get;
        axum::Router::new()
            .route(
                "/",
                get(move || async move {
                    let _pause = paused.then(pause);
                    tokio::time::sleep(work).await;
                    "done"
                }),
            )
            .layer(axum::middleware::from_fn_with_state(
                RequestBudget(budget),
                request_deadline,
            ))
    }

    async fn status(app: axum::Router) -> StatusCode {
        use tower::ServiceExt;
        let req = axum::http::Request::builder()
            .uri("/")
            .body(axum::body::Body::empty())
            .unwrap();
        app.oneshot(req).await.unwrap().status()
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_request_ends_with_504_and_a_paused_one_with_its_answer() {
        let (budget, work) = (
            std::time::Duration::from_secs(300),
            std::time::Duration::from_secs(900),
        );
        assert_eq!(
            status(app(budget, work, false)).await,
            StatusCode::GATEWAY_TIMEOUT
        );
        assert_eq!(status(app(budget, work, true)).await, StatusCode::OK);
        let quick = std::time::Duration::from_secs(5);
        assert_eq!(status(app(budget, quick, false)).await, StatusCode::OK);
    }

    #[test]
    fn outside_a_request_a_pause_does_nothing() {
        let p = pause();
        assert!(p.0.is_none());
    }
}
