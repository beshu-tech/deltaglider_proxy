// SPDX-License-Identifier: BUSL-1.1

//! The walk of a delete job: its stages and pages, the cursor after each
//! page, resume, and the stops (cancel, lost lease, a gated bucket).

use std::sync::Arc;

use tokio::sync::Mutex;

use super::{execute_delete_phases, Cursor, DeleteDeps, DeleteParams, Principal};
use crate::api::handlers::AppState;
use crate::background::LeaseAlive;
use crate::config::{Config, SharedConfig};
use crate::config_db::job_store::{current_unix_seconds, JobRun};
use crate::config_db::JobsDb;
use crate::deltaglider::{DeltaGliderEngine, DynEngine};
use crate::jobs::{Control, Stop};
use crate::maintenance::worker::Holder;
use crate::storage::{DynStorageBackend, FilesystemBackend};

struct Env {
    state: Arc<AppState>,
    db: Arc<Mutex<JobsDb>>,
    config: SharedConfig,
    deps: DeleteDeps,
    _dir: tempfile::TempDir,
}

async fn env(objects: &[&str]) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(
        FilesystemBackend::new(crate::storage::marked_root(dir.path()))
            .await
            .unwrap(),
    );
    let engine: DynEngine =
        DeltaGliderEngine::new_with_backend(Arc::new(backend), &Config::default(), None);
    engine.create_bucket("b").await.unwrap();
    for key in objects {
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                key,
                b"x",
                None,
                Default::default(),
            )
            .await
            .unwrap();
    }
    Env {
        state: AppState::for_tests(engine),
        db: Arc::new(Mutex::new(JobsDb::in_memory("t").unwrap())),
        config: Config::default().into_shared(),
        deps: DeleteDeps {
            iam: Arc::new(arc_swap::ArcSwap::from_pointee(
                crate::iam::IamState::Disabled,
            )),
            admission: crate::admission::build_shared_chain_from_parts(&Default::default(), &[]),
        },
        _dir: dir,
    }
}

impl Env {
    /// A claimed delete job of `prefixes` and `keys`, at `cursor`.
    async fn job(&self, prefixes: &[&str], keys: &[String], cursor: Option<&Cursor>) -> JobRun {
        let params = DeleteParams {
            prefixes: prefixes.iter().map(|p| p.to_string()).collect(),
            keys: keys.to_vec(),
            principal: Principal::Open,
            expected: 0,
            etags: Default::default(),
            modified: Default::default(),
            listed_backend_time: false,
            owner_session: None,
            request_id: None,
        };
        let db = self.db.lock().await;
        let id = db
            .jobs()
            .oneoff_create(
                super::KIND,
                "b",
                super::PHASE,
                Some(&serde_json::to_string(&params).unwrap()),
                "admin",
                1,
            )
            .unwrap()
            .unwrap();
        db.jobs()
            .oneoff_claim_next(None, "inst", current_unix_seconds(), 60)
            .unwrap()
            .unwrap();
        if let Some(c) = cursor {
            db.jobs()
                .oneoff_update_progress(id, super::PHASE, &Default::default(), Some(&c.token()))
                .unwrap();
        }
        db.jobs().run(id).unwrap().unwrap()
    }

    async fn run(&self, job: &JobRun, lease: LeaseAlive) -> Result<(), Stop> {
        let control = Control::of_run(self.db.clone(), job.id, lease);
        let holder = Holder {
            control: Some(&control),
            deletes: Some(&self.deps),
            ..Holder::test("inst")
        };
        execute_delete_phases(&self.config, &self.db, &self.state, holder, job).await
    }

    async fn row(&self, id: i64) -> JobRun {
        self.db.lock().await.jobs().run(id).unwrap().unwrap()
    }

    async fn present(&self, keys: &[&str]) -> Vec<String> {
        let engine = self.state.engine.load();
        let mut out = Vec::new();
        for key in keys {
            if engine.head("b", key).await.is_ok() {
                out.push(key.to_string());
            }
        }
        out
    }
}

const FOLDER: [&str; 3] = ["f/1.txt", "f/2.txt", "f/3.txt"];

/// The selected keys first (two pages: 1,001 keys), then each folder; the
/// row keeps the cursor after the last stage, so a resume does nothing.
#[tokio::test]
async fn a_delete_job_walks_its_keys_then_its_folders() {
    let e = env(&FOLDER).await;
    let keys: Vec<String> = (0..1001).map(|i| format!("k/{i:04}")).collect();
    let job = e.job(&["f/"], &keys, None).await;
    e.run(&job, LeaseAlive::always()).await.unwrap();
    assert!(e.present(&FOLDER).await.is_empty());
    let row = e.row(job.id).await;
    assert_eq!(
        Cursor::parse(row.cursor.as_deref()),
        Cursor {
            stage: 2,
            ..Cursor::default()
        }
    );
    assert_eq!(
        (row.counters.processed, row.counters.failed),
        (1004, 0),
        "{row:?}"
    );
}

/// A job resumes at its saved cursor: the stages before it stay untouched.
#[tokio::test]
async fn a_delete_job_resumes_at_its_cursor() {
    let e = env(&["a.txt", "f/1.txt", "f/2.txt", "f/3.txt", "g/1.txt"]).await;
    let at = Cursor {
        stage: 1,
        after: Some("f/1.txt".into()),
        skip: 0,
    };
    let job = e
        .job(&["f/", "g/"], &["a.txt".to_string()], Some(&at))
        .await;
    e.run(&job, LeaseAlive::always()).await.unwrap();
    assert_eq!(
        e.present(&["a.txt", "f/1.txt", "f/2.txt", "g/1.txt"]).await,
        ["a.txt", "f/1.txt"]
    );
}

/// A cancel, a lost lease or a bucket that another job gates stops the
/// job before its first page.
#[tokio::test]
async fn a_delete_job_stops_before_its_first_page() {
    let e = env(&FOLDER).await;
    let job = e.job(&["f/"], &[], None).await;
    e.db.lock()
        .await
        .jobs()
        .oneoff_request_cancel(job.id)
        .unwrap();
    assert_eq!(
        e.run(&job, LeaseAlive::always()).await,
        Err(Stop::Cancelled)
    );

    let e = env(&FOLDER).await;
    let job = e.job(&["f/"], &[], None).await;
    assert_eq!(
        e.run(&job, LeaseAlive::already_lost()).await,
        Err(Stop::LeaseLost)
    );

    let e = env(&FOLDER).await;
    let job = e.job(&["f/"], &[], None).await;
    e.state.write_gate.set_busy("b");
    assert!(matches!(
        e.run(&job, LeaseAlive::always()).await,
        Err(Stop::Deferred(_))
    ));
    assert_eq!(e.present(&FOLDER).await, FOLDER);
}
