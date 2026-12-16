// SPDX-License-Identifier: BUSL-1.1

//! Process-wide "graceful shutdown started" signal.
//!
//! Set once when SIGTERM or SIGINT arrives, BEFORE the server drains and the
//! runtime tears down. While the runtime tears down, work that is still
//! running fails for reasons that say nothing about the data (for example,
//! `spawn_blocking` is refused). Background jobs read this signal to tell such
//! an error from a real one, and to stop at a safe point instead of settling.

use std::sync::LazyLock;

use tokio_util::sync::CancellationToken;

static TOKEN: LazyLock<CancellationToken> = LazyLock::new(CancellationToken::new);

static EXIT_CODE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// Start the graceful shutdown (the server drains, as on SIGTERM) and make
/// the process exit with `code` after the drain. For a failure that the
/// process cannot go on with but that a hard `process::exit` would turn
/// into a dropped drain. The first non-zero code stays.
pub fn request_exit(code: i32) {
    let _ = EXIT_CODE.compare_exchange(
        0,
        code,
        std::sync::atomic::Ordering::SeqCst,
        std::sync::atomic::Ordering::SeqCst,
    );
    begin();
}

/// The exit code that [`request_exit`] asked for, if any (non-zero).
pub fn requested_exit_code() -> Option<i32> {
    match EXIT_CODE.load(std::sync::atomic::Ordering::SeqCst) {
        0 => None,
        code => Some(code),
    }
}

/// Mark the process as shutting down. Idempotent.
pub fn begin() {
    TOKEN.cancel();
}

/// True once [`begin`] ran.
pub fn is_shutting_down() -> bool {
    TOKEN.is_cancelled()
}

/// Resolves when [`begin`] runs (at once if it already ran).
pub async fn started() {
    TOKEN.cancelled().await
}

static HURRY: LazyLock<CancellationToken> = LazyLock::new(CancellationToken::new);

/// A second termination signal: stop waiting for background work and go on
/// to the last flushes. Idempotent.
pub fn hurry() {
    HURRY.cancel();
}

/// Resolves when [`hurry`] runs (at once if it already ran).
pub async fn hurried() {
    HURRY.cancelled().await
}

/// THE time budget of a graceful stop, in the order of its steps. The
/// orchestrator's grace period (`terminationGracePeriodSeconds`, compose
/// `stop_grace_period`) must be longer than [`budget::worst_case`] plus
/// [`budget::SLACK`]; the test `a_stop_fits_in_the_grace_period_of_the_pod`
/// reads it from the operator, and the docs say the same number.
pub mod budget {
    use std::time::Duration;

    /// Stop accepting connections; wait for the requests in flight.
    pub const CONNECTIONS: Duration = Duration::from_secs(10);
    /// The commit tasks of clients that left, and a running maintenance job:
    /// both are waited for at the same time, under this one deadline.
    pub const BACKGROUND: Duration = Duration::from_secs(15);
    /// Write the queued object events. The usage flush needs no time.
    pub const OUTBOX: Duration = Duration::from_secs(10);
    /// What a pod needs beyond the steps: the container runtime and the exit.
    pub const SLACK: Duration = Duration::from_secs(5);

    /// The longest stop: the steps one after the other, then the wait for
    /// blocking work (`DGP_SHUTDOWN_TIMEOUT_SECS`).
    pub const fn worst_case(blocking: Duration) -> Duration {
        Duration::from_secs(
            CONNECTIONS.as_secs() + BACKGROUND.as_secs() + OUTBOX.as_secs() + blocking.as_secs(),
        )
    }
}

/// What [`drain_background`] found when it ended.
#[derive(Debug, PartialEq, Eq)]
pub struct BackgroundDrain {
    /// Commit tasks that still run.
    pub commits_left: usize,
    /// The maintenance worker ended (or there was none).
    pub worker_stopped: bool,
    /// A second signal ended the wait.
    pub hurried: bool,
}

/// After the listener stopped: wait, at the same time and under ONE
/// deadline `bound`, for the commit tasks of clients that left and for the
/// maintenance worker. `hurry` (a second signal) ends the wait at once.
pub async fn drain_background(
    worker: Option<impl std::future::Future<Output = ()>>,
    bound: std::time::Duration,
    hurry: impl std::future::Future<Output = ()>,
) -> BackgroundDrain {
    let stopped = std::sync::atomic::AtomicBool::new(worker.is_none());
    let work = async {
        tokio::join!(crate::transfer::drain_commits(bound), async {
            if let Some(worker) = worker {
                worker.await;
                stopped.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        })
    };
    let hurried = tokio::select! {
        _ = tokio::time::timeout(bound, work) => false,
        () = hurry => true,
    };
    BackgroundDrain {
        commits_left: crate::transfer::commit_tracker().running(),
        worker_stopped: stopped.load(std::sync::atomic::Ordering::SeqCst),
        hurried,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;

    /// A commit task of a client that left, on the tracker `tracker`; it ends
    /// when `release` has a permit.
    fn commit_on(
        tracker: &crate::transfer::CommitTracker,
        release: Arc<tokio::sync::Semaphore>,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(
            crate::transfer::TEST_COMMITS.scope(tracker.clone(), async move {
                let count = crate::maintenance::gate::Counted::By(Arc::new(
                    crate::maintenance::gate::CommitCount::none(),
                ));
                crate::transfer::detached_commit(count, None, move |_| {
                    Box::pin(async move {
                        release.acquire().await.unwrap().forget();
                    })
                })
                .await
            }),
        )
    }

    async fn drain(
        tracker: &crate::transfer::CommitTracker,
        worker: Option<impl std::future::Future<Output = ()>>,
        bound: Duration,
        hurry: impl std::future::Future<Output = ()>,
    ) -> BackgroundDrain {
        crate::transfer::TEST_COMMITS
            .scope(tracker.clone(), drain_background(worker, bound, hurry))
            .await
    }

    /// The commit tasks and the worker are waited for at the same time: the
    /// wait lasts as long as the longer one, not the sum.
    #[tokio::test(start_paused = true)]
    async fn the_commit_drain_and_the_worker_wait_run_at_the_same_time() {
        let tracker = crate::transfer::CommitTracker::default();
        let release = Arc::new(tokio::sync::Semaphore::new(0));
        let commit = commit_on(&tracker, release.clone());
        crate::test_wait::until("the commit task runs", || tracker.running() == 1).await;
        let end = release.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(5)).await;
            end.add_permits(1);
        });
        let started = tokio::time::Instant::now();
        let out = drain(
            &tracker,
            // lazy: a `sleep` made here would start its clock now, not when it is awaited
            Some(async { tokio::time::sleep(Duration::from_secs(5)).await }),
            budget::BACKGROUND,
            std::future::pending(),
        )
        .await;
        assert_eq!(
            out,
            BackgroundDrain {
                commits_left: 0,
                worker_stopped: true,
                hurried: false
            }
        );
        assert!(
            started.elapsed() < Duration::from_secs(7),
            "the two waits ran one after the other: {:?}",
            started.elapsed()
        );
        commit.await.unwrap();
    }

    /// One deadline for both: a commit that never ends and a worker that
    /// never stops end the wait after `bound`, not after twice that.
    #[tokio::test(start_paused = true)]
    async fn the_wait_ends_at_one_deadline() {
        let tracker = crate::transfer::CommitTracker::default();
        let release = Arc::new(tokio::sync::Semaphore::new(0));
        let _commit = commit_on(&tracker, release);
        crate::test_wait::until("the commit task runs", || tracker.running() == 1).await;
        let started = tokio::time::Instant::now();
        let out = drain(
            &tracker,
            Some(std::future::pending::<()>()),
            budget::BACKGROUND,
            std::future::pending(),
        )
        .await;
        assert_eq!(
            out,
            BackgroundDrain {
                commits_left: 1,
                worker_stopped: false,
                hurried: false
            }
        );
        assert_eq!(started.elapsed(), budget::BACKGROUND);
    }

    /// A second signal ends the wait at once.
    #[tokio::test(start_paused = true)]
    async fn a_second_signal_ends_the_wait_at_once() {
        let tracker = crate::transfer::CommitTracker::default();
        let release = Arc::new(tokio::sync::Semaphore::new(0));
        let _commit = commit_on(&tracker, release);
        crate::test_wait::until("the commit task runs", || tracker.running() == 1).await;
        let started = tokio::time::Instant::now();
        let out = drain(
            &tracker,
            Some(std::future::pending::<()>()),
            budget::BACKGROUND,
            std::future::ready(()),
        )
        .await;
        assert!(
            out.hurried && out.commits_left == 1 && !out.worker_stopped,
            "{out:?}"
        );
        assert_eq!(started.elapsed(), Duration::ZERO);
    }

    /// The budget of a stop, with the default wait for blocking work and the
    /// slack, fits in the grace period that the operator, the Helm chart and
    /// the compose docs give a pod; the docs name the same number.
    #[test]
    fn a_stop_fits_in_the_grace_period_of_the_pod() {
        let blocking = Duration::from_secs(crate::config::tuning::DEFAULT_SHUTDOWN_TIMEOUT_SECS);
        let worst = budget::worst_case(blocking);
        // The number at the end of the line that starts at `marker`.
        let grace_of = |text: &str, marker: &str| -> u64 {
            let at = text.find(marker).unwrap_or_else(|| panic!("no {marker}"));
            let line = text[at..].lines().next().unwrap();
            line.split('#')
                .next()
                .unwrap()
                .trim()
                .trim_end_matches(';')
                .rsplit(' ')
                .next()
                .unwrap()
                .parse()
                .unwrap_or_else(|_| panic!("no number at the end of: {line}"))
        };
        let operator = grace_of(
            &crate::source_scan::read("operator/src/resources.rs"),
            "pub const TERMINATION_GRACE_SECS",
        );
        let chart = grace_of(
            &crate::source_scan::read("charts/deltaglider-proxy/values.yaml"),
            "terminationGracePeriodSeconds",
        );
        for (who, grace) in [("the operator", operator), ("the Helm chart", chart)] {
            assert!(
                worst + budget::SLACK <= Duration::from_secs(grace),
                "a stop takes up to {worst:?} and {who} gives the pod {grace} s"
            );
        }
        let seconds = format!("{} seconds", worst.as_secs());
        for doc in [
            "operator/README.md",
            "docs/product/reference/configuration.md",
            "docs/product/how-to/deploy-on-kubernetes.md",
            "docs/product/how-to/deploy-with-docker-compose.md",
            "charts/deltaglider-proxy/README.md",
        ] {
            assert!(
                crate::source_scan::read(doc).contains(&format!("up to {seconds}")),
                "{doc} does not say that a stop takes up to {seconds}"
            );
        }
    }
}
