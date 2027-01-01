// SPDX-License-Identifier: BUSL-1.1

//! One upload worker per node: a trigger during an upload runs one more upload
//! after it, never a second worker, and no trigger is lost.

use std::sync::{Arc, Mutex};

#[derive(Debug, Default)]
struct Flags {
    in_flight: bool,
    dirty: bool,
}

/// The flags of the upload worker, held only for flag updates.
#[derive(Debug, Default)]
pub struct UploadCoalescer {
    flags: Mutex<Flags>,
}

impl UploadCoalescer {
    fn flags(&self) -> std::sync::MutexGuard<'_, Flags> {
        self.flags.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Record a change. `Some` when no worker runs: the caller runs the one worker.
    pub fn trigger(self: &Arc<Self>) -> Option<UploadWorker> {
        let mut f = self.flags();
        f.dirty = true;
        if f.in_flight {
            return None;
        }
        f.in_flight = true;
        Some(UploadWorker {
            owner: Arc::clone(self),
            armed: true,
        })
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
    pub fn upload_again(&mut self) -> bool {
        let mut f = self.owner.flags();
        if !f.dirty {
            f.in_flight = false;
            self.armed = false;
            return false;
        }
        f.dirty = false;
        true
    }
}

impl Drop for UploadWorker {
    fn drop(&mut self) {
        if self.armed {
            let mut f = self.owner.flags();
            f.in_flight = false;
            // The upload that was running did not finish: it is still owed.
            f.dirty = true;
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
