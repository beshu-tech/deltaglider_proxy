// SPDX-License-Identifier: BUSL-1.1

//! The two refusal probes of the maintenance gate, made from the app state.
//! They live in the library (not in `main.rs`) so a test reaches the
//! wiring: what each probe asks decides which writers a full disk stops.
//!
//! * the WRITE probe (witness, encryption atomicity): asked by every
//!   background writer, deletes included;
//! * the DISK probe (level critical of the disk of the bucket's filesystem
//!   backend): asked only by a writer that STORES bytes
//!   ([`super::gate::WriteKind::Store`]). Reads and deletes must work at
//!   level critical, so a delete job, a mirror delete and a lifecycle expiry
//!   never ask it.

use std::sync::{Arc, Weak};

use crate::api::handlers::AppState;
use crate::disk_watch::DiskWatch;

use super::gate::WriteGate;

/// The write probe: why this node refuses writes (of any kind) to `bucket`.
pub fn write_refusal(state: &AppState, bucket: &str) -> Option<String> {
    state
        .engine
        .load()
        .write_refusal(bucket)
        // An encrypted bucket on a backend without atomic writes is
        // read-only (N2): background writers wait.
        .or_else(|| {
            state
                .atomic_write_block_now(bucket)
                .map(|b| b.admin_message(bucket))
        })
}

/// The disk probe: why a write that stores bytes into `bucket` waits now.
pub fn disk_refusal(state: &AppState, watch: &DiskWatch, bucket: &str) -> Option<String> {
    crate::disk_watch::bucket_write_refusal_now(watch, &state.engine.load(), bucket)
}

/// Why a maintenance job that STORES bytes into `bucket` (a re-encrypt
/// rewrite, the copy of a migration) waits now: the disk of the filesystem
/// backend that holds `bucket` is at level critical. THE refusal of both
/// kinds. They do not ask the spool disk as a whole: most objects need no
/// spool file, and an object that does meets the spool gate in its own turn
/// (`Visit::Deferred`, `CopyDone::Deferred`). A job that stores nothing (a
/// backfill stamps metadata in place, a prune deletes) never asks.
pub fn backend_store_refusal(state: &AppState, bucket: &str) -> Option<String> {
    let watch = crate::disk_watch::installed();
    backend_store_refusal_with(state, watch.as_deref(), bucket)
}

/// [`backend_store_refusal`] with the monitor given.
pub fn backend_store_refusal_with(
    state: &AppState,
    watch: Option<&DiskWatch>,
    bucket: &str,
) -> Option<String> {
    watch.and_then(|w| crate::disk_watch::bucket_write_refusal_now(w, &state.engine.load(), bucket))
}

/// Install the probes on `gate` (boot). `watch` is `None` when the disk
/// monitor is off: no disk probe then.
pub fn install(
    gate: &WriteGate,
    state: Weak<AppState>,
    watch: Option<Arc<DiskWatch>>,
    config: crate::config::SharedConfig,
) {
    let weak = state.clone();
    gate.set_write_refusal_probe(Arc::new(move |bucket: &str| {
        weak.upgrade().and_then(|s| write_refusal(&s, bucket))
    }));
    let weak = state.clone();
    gate.set_health_refusal_probe(Arc::new(move |bucket: &str| {
        let s = weak.upgrade()?;
        crate::coordination::health::health_refusal(&s.backend_health, &config, &s, bucket)
    }));
    if let Some(watch) = watch {
        gate.set_disk_refusal_probe(Arc::new(move |bucket: &str| {
            state
                .upgrade()
                .and_then(|s| disk_refusal(&s, &watch, bucket))
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk_watch::{DiskProbe, DiskWatch, PathFacts, Sizing, Targets};
    use crate::maintenance::gate::{admit_all, admit_stores, WriteKind};
    use std::time::Instant;

    const GIB: u64 = 1024 * 1024 * 1024;

    /// Every path is one 100 GiB disk with `free` GiB free.
    struct OneDisk(u64);

    impl DiskProbe for OneDisk {
        fn measure(&self, _path: &std::path::Path) -> Option<PathFacts> {
            Some(PathFacts {
                free: self.0 * GIB,
                total: 100 * GIB,
                device: 1,
            })
        }
    }

    /// An app state whose engine has a spool of its own: the process-wide
    /// spool (and its gate) must not feel a test's critical disk.
    async fn state() -> (tempfile::TempDir, Arc<AppState>) {
        let dir = tempfile::tempdir().unwrap();
        let backend: Box<crate::storage::DynStorageBackend<'static>> =
            crate::storage::DynStorageBackend::new_box(
                crate::storage::FilesystemBackend::new(dir.path().join("data"))
                    .await
                    .unwrap(),
            );
        let engine = crate::deltaglider::DeltaGliderEngine::new_with_backend(
            Arc::new(backend),
            &crate::config::Config::default(),
            None,
        )
        .with_spool_dir(
            crate::deltaglider::spool::SpoolDir::new(dir.path().join("spool"), 8 * 1024 * 1024)
                .unwrap(),
        );
        (dir, AppState::for_tests(engine))
    }

    /// #187: a refused client write leaves a line in the log that names
    /// the bucket and the reason; before, it left none.
    #[tokio::test]
    async fn a_refused_client_write_is_logged() {
        let log = crate::test_log_capture::capture("warn");
        let dir = tempfile::tempdir().unwrap();
        let backend: Box<crate::storage::DynStorageBackend<'static>> =
            crate::storage::DynStorageBackend::new_box(
                crate::storage::FilesystemBackend::new(dir.path().join("data"))
                    .await
                    .unwrap(),
            );
        let mut config = crate::config::Config::default();
        config.buckets.insert(
            "mirror".into(),
            crate::bucket_policy::BucketPolicyConfig {
                replication_target_only: true,
                ..Default::default()
            },
        );
        let engine = crate::deltaglider::DeltaGliderEngine::new_with_backend(
            Arc::new(backend),
            &config,
            None,
        );
        let state = AppState::for_tests(engine);
        crate::api::handlers::object_helpers::check_client_write_allowed(&state, "mirror")
            .await
            .expect_err("a marked bucket refuses client writes");
        let text = log.text();
        assert!(
            text.contains("client write to bucket mirror refused")
                && text.contains("replication targets only"),
            "{text}"
        );
    }

    fn shared() -> crate::config::SharedConfig {
        crate::config::Config::default().into_shared()
    }

    fn tick(watch: &DiskWatch, free_gib: u64) {
        let tuning = crate::config::tuning::RuntimeTuning::default().disk_monitor;
        let targets = Targets {
            spool_dir: "/spool".into(),
            backends: vec![("default".into(), "/data".into())],
            data_dir: "/state".into(),
            default_backend: "default".into(),
            spool_by_use: false,
        };
        let sizing = Sizing {
            budget: 8 * GIB,
            used: 0,
            largest_reservation: GIB,
        };
        watch.tick(
            &OneDisk(free_gib),
            &targets,
            &tuning,
            sizing,
            Instant::now(),
            None,
        );
    }

    /// THE wiring of the boot (`main.rs` calls [`install`]): at level
    /// critical a writer that stores bytes waits and a delete goes on; with
    /// the monitor off there is no disk probe.
    #[tokio::test]
    async fn the_installed_probes_stop_a_store_at_a_critical_disk_and_never_a_delete() {
        let (_dir, state) = state().await;
        let watch = Arc::new(DiskWatch::new(
            state.engine.load().spool_dir().gate().clone(),
        ));
        let gate = state.write_gate.clone();
        install(&gate, Arc::downgrade(&state), Some(watch.clone()), shared());

        tick(&watch, 50);
        assert_eq!(gate.store_blocked("b"), None, "room: nothing waits");

        tick(&watch, 3);
        let why = gate.store_blocked("b").expect("critical: a store waits");
        assert_eq!(why, crate::disk_watch::UPLOADS_PAUSED_MESSAGE);
        // A delete (a delete job, a mirror delete, a lifecycle expiry) goes on.
        assert_eq!(gate.write_blocked("b"), None);
        assert!(admit_all(Some(&gate), &["b"]).is_ok());
        assert!(admit_stores(Some(&gate), &["b"]).is_err());
        assert_eq!(gate.blocked("b", WriteKind::FreesSpace), None);

        // The monitor off: no disk probe, no refusal.
        let (_d2, state2) = self::state().await;
        install(&state2.write_gate, Arc::downgrade(&state2), None, shared());
        assert_eq!(state2.write_gate.store_blocked("b"), None);
    }

    /// THE gate of the client's storing verbs, by behavior: at level critical
    /// of the backend that holds the bucket it answers `503 SlowDown` that
    /// names the backend, the plain write gate of a delete does not, and the
    /// answer follows the level.
    #[tokio::test]
    async fn the_client_store_gate_refuses_at_a_critical_disk_and_the_delete_gate_does_not() {
        use crate::api::errors::S3Error;
        use crate::api::handlers::object_helpers::{
            check_client_store_allowed, check_client_write_allowed,
        };
        let (_dir, state) = state().await;
        let watch = Arc::new(DiskWatch::new(
            state.engine.load().spool_dir().gate().clone(),
        ));
        crate::disk_watch::install_for_this_test(watch.clone());
        tick(&watch, 50);
        let _ = check_client_store_allowed(&state, "b").await.unwrap();
        tick(&watch, 3);
        match check_client_store_allowed(&state, "b").await {
            Err(S3Error::UploadsPaused) => {}
            other => panic!("a store at level critical: {other:?}"),
        }
        let _ = check_client_write_allowed(&state, "b")
            .await
            .expect("a delete asks the write gate, which has no disk");
        tick(&watch, 50);
        let _ = check_client_store_allowed(&state, "b").await.unwrap();
    }

    /// Source guard of the wiring: the boot installs the probes through
    /// [`install`] (not by hand). A replication copy needs a Store permit at
    /// the engine (`ObjectWriteGuard::gate`). That a delete never asks the disk is proved by
    /// behavior, not by text: the delete job (`admin_config_test`), the mirror
    /// delete of a walk and of an event drain, the lifecycle expiry and the
    /// probes above each run a delete at level critical.
    #[test]
    fn the_boot_installs_the_probes_through_one_function() {
        crate::source_scan::subject::require_defined(
            "the_boot_installs_the_probes_through_one_function",
            &[
                "probes::install",
                "set_write_refusal_probe",
                "set_disk_refusal_probe",
            ],
        );
        let main = crate::source_scan::read("src/main.rs");
        assert!(main.contains("maintenance::probes::install("));
        assert!(!main.contains("set_write_refusal_probe("));
        assert!(!main.contains("set_disk_refusal_probe("));
    }

    /// The lifecycle windows: the copies of a transition store, the delete
    /// batches and the retain-newest acts free space. Exactly one window of
    /// `lifecycle/worker.rs` is a storing window.
    #[test]
    fn only_the_lifecycle_copy_window_is_a_storing_window() {
        let src = crate::source_scan::ast::src()
            .iter()
            .find(|s| s.rel == "src/lifecycle/worker.rs")
            .expect("lifecycle worker");
        let windows: Vec<_> = src
            .prod
            .calls
            .iter()
            .filter(|c| !c.method && c.named("admit_write_windows"))
            .collect();
        assert_eq!(windows.len(), 3, "the three windows of a run");
        let storing = windows
            .iter()
            .filter(|c| c.arg_bools.last() == Some(&Some(true)))
            .count();
        assert_eq!(storing, 1, "only the copy window stores");
        assert!(windows
            .iter()
            .all(|c| matches!(c.arg_bools.last(), Some(Some(_)))));
    }
}
