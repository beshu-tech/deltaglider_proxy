// SPDX-License-Identifier: BUSL-1.1

//! One upload worker per node: a trigger during an upload runs one more upload
//! after it, never a second worker, and no trigger is lost. The worker runs only in
//! a task of its own ([`spawn`]): a dropped wait never cancels it. A run that ends
//! without finishing parks its change before it counts as ended, so a waiter sees the
//! park, and a restart finds it (the park marker is on disk).

use super::{upload_with_reconcile, ConfigDbSync, UploadCtx};
use futures::FutureExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tracing::warn;

#[derive(Debug, Default)]
struct Flags {
    in_flight: bool,
    dirty: bool,
}

/// Where a run that cannot finish parks its change: the park marker, and the ETag it was based on.
#[derive(Debug)]
struct Park {
    marker: PathBuf,
    last_etag: Arc<tokio::sync::RwLock<Option<String>>>,
}

/// The flags of the upload worker, held only for flag updates.
#[derive(Debug)]
pub struct UploadCoalescer {
    flags: Mutex<Flags>,
    /// `None` only in unit tests of the flags.
    park: Option<Park>,
    /// How many worker runs ended; changed only under `flags`.
    ended: tokio::sync::watch::Sender<u64>,
    /// Test seam: the next upload of a run panics.
    #[cfg(test)]
    pub(super) panic_next: std::sync::atomic::AtomicBool,
}

impl Default for UploadCoalescer {
    fn default() -> Self {
        Self {
            flags: Mutex::default(),
            park: None,
            ended: tokio::sync::watch::channel(0).0,
            #[cfg(test)]
            panic_next: Default::default(),
        }
    }
}

/// The end of the worker run that uploads a recorded change ([`UploadCoalescer::trigger_with_end`]).
#[derive(Debug)]
pub struct WorkerEnd {
    ended: tokio::sync::watch::Receiver<u64>,
    after: u64,
}

impl WorkerEnd {
    /// Wait until that run ended (after its last upload, or abnormally).
    pub async fn wait(mut self) {
        let after = self.after;
        let _ = self.ended.wait_for(|n| *n > after).await;
    }
}

impl UploadCoalescer {
    /// A coalescer whose unfinished runs write the park marker `marker` (with `last_etag`).
    pub fn with_park(marker: PathBuf, last_etag: Arc<tokio::sync::RwLock<Option<String>>>) -> Self {
        Self {
            park: Some(Park { marker, last_etag }),
            ..Self::default()
        }
    }

    fn flags(&self) -> std::sync::MutexGuard<'_, Flags> {
        self.flags.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Record a change. `Some` when no worker runs: the caller runs the one worker.
    pub fn trigger(self: &Arc<Self>) -> Option<UploadWorker> {
        self.trigger_with_end().0
    }

    /// [`Self::trigger`], and the end of the run that uploads this change: the running
    /// run ends only with no change left, so the next end to count is that run's.
    pub fn trigger_with_end(self: &Arc<Self>) -> (Option<UploadWorker>, WorkerEnd) {
        let mut f = self.flags();
        let end = WorkerEnd {
            ended: self.ended.subscribe(),
            after: *self.ended.borrow(),
        };
        f.dirty = true;
        if f.in_flight {
            return (None, end);
        }
        f.in_flight = true;
        let worker = UploadWorker {
            owner: Arc::clone(self),
            armed: true,
        };
        (Some(worker), end)
    }
}

/// The one running worker; dropped while armed (panic, cancel), it frees the slot.
#[derive(Debug)]
pub struct UploadWorker {
    owner: Arc<UploadCoalescer>,
    armed: bool,
}

impl UploadWorker {
    /// `true`: upload once (the change flag is cleared first). `false`: no change
    /// is left; in the same critical section the slot is freed and the worker ends.
    fn upload_again(&mut self) -> bool {
        let mut f = self.owner.flags();
        if !f.dirty {
            f.in_flight = false;
            self.armed = false;
            self.owner.ended.send_modify(|n| *n += 1);
            return false;
        }
        f.dirty = false;
        true
    }

    /// End a run that did not finish, after the caller parked its change.
    fn end_abnormally(mut self) {
        self.end_unfinished();
    }

    fn end_unfinished(&mut self) {
        let mut f = self.owner.flags();
        f.in_flight = false;
        // The upload that was running did not finish: it is still owed.
        f.dirty = true;
        self.armed = false;
        self.owner.ended.send_modify(|n| *n += 1);
    }
}

impl Drop for UploadWorker {
    /// A run dropped while armed (task cancel at runtime shutdown) parks on disk first.
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Some(park) = &self.owner.park {
            let pending = super::PendingUpload {
                base_etag: park.last_etag.try_read().ok().and_then(|e| e.clone()),
            };
            if let Err(e) = super::write_pending_marker(&park.marker, &pending, true) {
                warn!(
                    "Config DB S3 sync: could not park the unfinished upload in {}: {e}",
                    park.marker.display()
                );
            }
        }
        self.end_unfinished();
    }
}

/// THE only runner of an [`UploadWorker`]: a task of its own, so a request that ends
/// never cancels an upload or a change queued on it.
pub(super) fn spawn(
    sync: &Arc<ConfigDbSync>,
    worker: UploadWorker,
    ctx: UploadCtx,
    context: &'static str,
) {
    let sync = Arc::clone(sync);
    tokio::spawn(async move {
        let mut worker = worker;
        let ran = std::panic::AssertUnwindSafe(run(&mut worker, &sync, &ctx, context))
            .catch_unwind()
            .await;
        if ran.is_err() {
            // Park the owed change and record the error before a waiter wakes.
            {
                let _guard = sync.upload_lock.lock().await;
                sync.mark_needs_upload().await;
                sync.record_push(Err("the upload worker stopped unexpectedly".into()));
            }
            worker.end_abnormally();
        }
    });
}

async fn run(worker: &mut UploadWorker, sync: &ConfigDbSync, ctx: &UploadCtx, context: &str) {
    while worker.upload_again() {
        #[cfg(test)]
        if worker
            .owner
            .panic_next
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            panic!("injected upload worker panic");
        }
        if let Err(e) = upload_with_reconcile(
            sync,
            &ctx.config_db,
            &ctx.db_key,
            &ctx.iam_state,
            &ctx.external_auth,
            ctx.sessions.as_ref(),
            context,
        )
        .await
        {
            warn!("Config DB S3 sync ({context}): upload failed: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Triggers during an upload start no second worker and each ends in an upload.
    #[test]
    fn a_trigger_during_an_upload_is_uploaded_by_the_running_worker() {
        let c = Arc::new(UploadCoalescer::default());
        let mut w = c.trigger().expect("the first trigger starts the worker");
        assert!(w.upload_again(), "one upload");
        assert!(c.trigger().is_none(), "no second worker");
        assert!(c.trigger().is_none(), "no second worker");
        assert!(
            w.upload_again(),
            "the triggers during the upload give one more upload"
        );
        assert!(!w.upload_again(), "nothing is left");
        let mut again = c
            .trigger()
            .expect("a trigger after the end starts a worker");
        assert!(again.upload_again());
        assert!(!again.upload_again());
    }

    /// A queued change waits for the end of the running run, never an earlier one.
    #[tokio::test]
    async fn a_queued_change_waits_for_the_run_that_uploads_it() {
        let c = Arc::new(UploadCoalescer::default());
        let (w, first) = c.trigger_with_end();
        let mut w = w.expect("a worker");
        assert!(w.upload_again());
        let (none, queued) = c.trigger_with_end();
        assert!(none.is_none());
        let waiting = tokio::spawn(queued.wait());
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished(), "the run still has an upload to do");
        assert!(w.upload_again(), "the queued change");
        assert!(!w.upload_again());
        waiting.await.unwrap();
        first.wait().await;
    }

    /// A worker that ends abnormally frees the slot and the change stays owed.
    #[test]
    fn a_worker_that_panics_frees_the_slot() {
        let c = Arc::new(UploadCoalescer::default());
        let cc = Arc::clone(&c);
        let joined = std::thread::spawn(move || {
            let mut w = cc.trigger().unwrap();
            assert!(w.upload_again());
            panic!("upload failed hard");
        })
        .join();
        assert!(joined.is_err());
        let mut w = c.trigger().expect("the slot is free after the panic");
        assert!(w.upload_again());
        assert!(!w.upload_again());
    }

    /// Many threads trigger at once: exactly one worker runs, and it uploads
    /// after the last trigger.
    #[test]
    fn concurrent_triggers_run_one_worker_and_lose_none() {
        let c = Arc::new(UploadCoalescer::default());
        let started = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let uploads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let threads: Vec<_> = (0..16)
            .map(|_| {
                let (c, started, uploads) = (c.clone(), started.clone(), uploads.clone());
                std::thread::spawn(move || {
                    for _ in 0..200 {
                        if let Some(mut w) = c.trigger() {
                            started.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            while w.upload_again() {
                                uploads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            }
                        }
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let f = c.flags();
        assert!(!f.dirty, "a trigger was never uploaded");
        assert!(!f.in_flight);
        assert!(uploads.load(std::sync::atomic::Ordering::SeqCst) >= 1);
        assert!(
            started.load(std::sync::atomic::Ordering::SeqCst)
                <= uploads.load(std::sync::atomic::Ordering::SeqCst)
        );
    }
}
