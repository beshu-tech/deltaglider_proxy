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

/// The try counts of a walk are process-wide and named by (job id, created_at): every test
/// job needs its own.
fn unique_created_at() -> i64 {
    static NEXT: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(5_000);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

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
    env_with(engine, dir, objects).await
}

/// [`env`] on a fake S3, whose faults a test sets.
async fn env_on_s3(objects: &[&str]) -> (Env, Arc<crate::storage::FakeS3>) {
    let (engine, fake) = crate::deltaglider::s3_engine().await;
    let e = env_with(engine, tempfile::tempdir().unwrap(), objects).await;
    fake.clear();
    (e, fake)
}

async fn env_with(engine: DynEngine, dir: tempfile::TempDir, objects: &[&str]) -> Env {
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
        self.job_as(Principal::Open, prefixes, keys, cursor).await
    }

    /// [`Env::job`] for `principal`.
    async fn job_as(
        &self,
        principal: Principal,
        prefixes: &[&str],
        keys: &[String],
        cursor: Option<&Cursor>,
    ) -> JobRun {
        let params = DeleteParams {
            prefixes: prefixes.iter().map(|p| p.to_string()).collect(),
            keys: keys.to_vec(),
            principal,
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
                unique_created_at(),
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

    /// A client writes `key` again.
    async fn put(&self, key: &str) {
        self.state
            .engine
            .load()
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                key,
                b"new",
                None,
                Default::default(),
            )
            .await
            .unwrap();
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
        ..Cursor::default()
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

/// A job resumed with the cursor past every stage has nothing left: it completes with no
/// listing and no principal check, so a principal demoted since does not fail it.
#[tokio::test]
async fn a_job_resumed_past_every_stage_completes_without_a_principal_check() {
    use crate::config_db::bindings::BindingToken;
    use crate::iam::user_ref::UserRef;
    let e = env(&[]).await;
    let gone = Principal::User {
        user: UserRef::for_tests(
            "0123456789abcdef0123456789abcdef",
            4,
            BindingToken::for_tests(4),
        ),
        client_ip: None,
    };
    let done = Cursor {
        stage: 2,
        ..Cursor::default()
    };
    let job = e.job_as(gone, &["f/"], &[], Some(&done)).await;
    e.run(&job, LeaseAlive::always()).await.unwrap();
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

/// A DELETE that the backend throttles leaves its key unsettled: no failure, no count, the job
/// stops transient, and the next run deletes it. A key that went is counted when it went, in a
/// folder (a redo does not list it) and in the selection (the cursor names it, so a redo does not
/// send it again).
#[tokio::test]
async fn a_throttled_delete_stays_unsettled_and_is_done_again() {
    let (e, fake) = env_on_s3(&["a.txt", "b.txt", "f/1.txt", "f/2.txt", "f/3.txt"]).await;
    fake.fail("DELETE", "b/b.txt", 503, "SlowDown", u32::MAX);
    fake.fail("DELETE", "b/f/2.txt", 503, "SlowDown", u32::MAX);
    let job = e
        .job(&["f/"], &["a.txt".to_string(), "b.txt".to_string()], None)
        .await;
    let stop = e.run(&job, LeaseAlive::always()).await.unwrap_err();
    assert!(matches!(stop, Stop::FailedTransient(_)), "{stop:?}");
    let row = e.row(job.id).await;
    assert_eq!(row.counters.failed, 0, "{row:?}");
    assert_eq!(row.counters.processed, 1, "{row:?}");
    assert!(e
        .db
        .lock()
        .await
        .jobs()
        .oneoff_failures(job.id, 10)
        .unwrap()
        .is_empty());
    assert_eq!(e.present(&["b.txt"]).await, ["b.txt"]);

    // The folder stage runs after the selected keys: let the first one through, then stop in it.
    fake.clear_faults();
    fake.fail("DELETE", "b/f/2.txt", 503, "SlowDown", u32::MAX);
    let stop = e
        .run(&e.row(job.id).await, LeaseAlive::always())
        .await
        .unwrap_err();
    assert!(matches!(stop, Stop::FailedTransient(_)), "{stop:?}");
    let row = e.row(job.id).await;
    assert_eq!(
        (row.counters.processed, row.counters.failed),
        (4, 0),
        "{row:?}"
    );
    assert_eq!(
        e.present(&["f/1.txt", "f/2.txt", "f/3.txt"]).await,
        ["f/2.txt"]
    );

    fake.clear_faults();
    e.run(&e.row(job.id).await, LeaseAlive::always())
        .await
        .unwrap();
    let row = e.row(job.id).await;
    assert_eq!(
        (row.counters.processed, row.counters.failed),
        (5, 0),
        "{row:?}"
    );
    assert!(e.present(&["f/2.txt"]).await.is_empty());
}

/// A key whose DELETE never answers fails alone after the walk's tries; the other keys of its
/// page go, and the failure names it once.
#[tokio::test]
async fn a_delete_that_never_answers_fails_its_key_alone() {
    let (e, fake) = env_on_s3(&["f/1.txt", "f/2.txt", "f/3.txt"]).await;
    fake.fail("DELETE", "b/f/2.txt", 503, "SlowDown", u32::MAX);
    let job = e.job(&["f/"], &[], None).await;
    let mut ended = None;
    for _ in 0..crate::jobs::MAX_UNFINISHED_TRIES {
        ended = Some(e.run(&e.row(job.id).await, LeaseAlive::always()).await);
        if matches!(ended, Some(Ok(()))) {
            break;
        }
    }
    assert_eq!(ended, Some(Ok(())));
    let row = e.row(job.id).await;
    assert_eq!(
        (row.counters.processed, row.counters.failed),
        (2, 1),
        "{row:?}"
    );
    let failures =
        e.db.lock()
            .await
            .jobs()
            .oneoff_failures(job.id, 10)
            .unwrap();
    let keys: Vec<_> = failures.iter().map(|f| f.object_key.as_str()).collect();
    assert_eq!(keys, ["f/2.txt"], "{failures:?}");
}

/// R33-2: the note of a waiting delete job and the failure row of a key that never answers carry
/// the storage chain, as the other job kinds do. The UI turns it into "the backend was busy"; the
/// S3 code of the wire ("SlowDown: Please reduce your request rate.") says nothing of the cause.
#[tokio::test]
async fn a_throttled_delete_records_the_storage_chain_not_the_s3_code() {
    let (e, fake) = env_on_s3(&["f/1.txt", "f/2.txt"]).await;
    fake.fail("DELETE", "b/f/2.txt", 503, "SlowDown", u32::MAX);
    let job = e.job(&["f/"], &[], None).await;
    let stop = e.run(&job, LeaseAlive::always()).await.unwrap_err();
    let note = stop.to_string();
    assert!(
        note.contains("Backend throttled") && !note.contains("Please reduce your request rate"),
        "{note}"
    );
    for _ in 1..crate::jobs::MAX_UNFINISHED_TRIES {
        let _ = e.run(&e.row(job.id).await, LeaseAlive::always()).await;
    }
    let failures =
        e.db.lock()
            .await
            .jobs()
            .oneoff_failures(job.id, 10)
            .unwrap();
    assert_eq!(failures.len(), 1, "{failures:?}");
    let error = &failures[0].error;
    assert!(
        error.contains("Backend throttled") && !error.contains("Please reduce your request rate"),
        "{error}"
    );
}

/// R33-3: a delete job that a throttle sent back counts the keys of every run once.
#[tokio::test]
async fn a_resumed_delete_counts_the_keys_of_every_run() {
    let (e, fake) = env_on_s3(&["f/1.txt", "f/2.txt", "f/3.txt", "f/4.txt"]).await;
    fake.fail("DELETE", "b/f/3.txt", 503, "SlowDown", u32::MAX);
    let job = e.job(&["f/"], &[], None).await;
    let stop = e.run(&job, LeaseAlive::always()).await.unwrap_err();
    assert!(matches!(stop, Stop::FailedTransient(_)), "{stop:?}");
    let first = e.row(job.id).await.counters.processed;
    assert!(first >= 2, "{first}");
    fake.clear_faults();
    e.run(&e.row(job.id).await, LeaseAlive::always())
        .await
        .unwrap();
    let row = e.row(job.id).await;
    assert_eq!(
        (
            row.counters.processed,
            row.counters.skipped,
            row.counters.failed
        ),
        (4, 0, 0),
        "{row:?}"
    );
}

/// A selected key that the first try deleted is not sent again, also after a restart (the answer
/// is in the job row): a client that wrote it again between the tries keeps the new object, and
/// the key counts once.
#[tokio::test]
async fn a_redo_sends_only_the_keys_that_were_not_answered() {
    let (e, fake) = env_on_s3(&["a.txt", "b.txt"]).await;
    fake.fail("DELETE", "b/b.txt", 503, "SlowDown", u32::MAX);
    let job = e
        .job(&[], &["a.txt".to_string(), "b.txt".to_string()], None)
        .await;
    let stop = e.run(&job, LeaseAlive::always()).await.unwrap_err();
    assert!(matches!(stop, Stop::FailedTransient(_)), "{stop:?}");
    assert!(e.present(&["a.txt"]).await.is_empty());
    // The answer is in the saved cursor, not in memory: a restart between the tries keeps it.
    let row = e.row(job.id).await;
    assert!(
        row.cursor.as_deref().unwrap_or("").contains("answered"),
        "{row:?}"
    );
    assert_eq!(row.counters.processed, 1, "{row:?}");
    e.put("a.txt").await;
    fake.clear_faults();
    e.run(&e.row(job.id).await, LeaseAlive::always())
        .await
        .unwrap();
    assert_eq!(e.present(&["a.txt", "b.txt"]).await, ["a.txt"]);
    let row = e.row(job.id).await;
    assert_eq!(
        (row.counters.processed, row.counters.failed),
        (2, 0),
        "{row:?}"
    );
}

/// A failure that the store refuses (a shutdown) is not counted and its key is not marked as
/// answered: the cursor keeps the bit of the deleted key only, and the redo sends the failed key
/// again, records it and counts it once.
#[tokio::test]
async fn a_refused_failure_record_leaves_its_key_unanswered() {
    let (e, fake) = env_on_s3(&["a.txt", "b.txt", "c.txt"]).await;
    fake.fail("DELETE", "b/b.txt", 403, "AccessDenied", u32::MAX);
    fake.fail("DELETE", "b/c.txt", 503, "SlowDown", u32::MAX);
    let keys: Vec<String> = ["a.txt", "b.txt", "c.txt"].map(String::from).into();
    let job = e.job(&[], &keys, None).await;
    crate::maintenance::worker::REFUSE_FAILURES.with(|r| r.set(true));
    let stop = e.run(&job, LeaseAlive::always()).await.unwrap_err();
    crate::maintenance::worker::REFUSE_FAILURES.with(|r| r.set(false));
    assert!(matches!(stop, Stop::FailedTransient(_)), "{stop:?}");
    let row = e.row(job.id).await;
    assert_eq!(
        Cursor::parse(row.cursor.as_deref()).answered,
        "01",
        "{row:?}"
    );
    assert_eq!(
        (row.counters.processed, row.counters.failed),
        (1, 0),
        "{row:?}"
    );
    fake.clear_faults();
    fake.fail("DELETE", "b/b.txt", 403, "AccessDenied", u32::MAX);
    e.run(&e.row(job.id).await, LeaseAlive::always())
        .await
        .unwrap();
    let row = e.row(job.id).await;
    assert_eq!(
        (row.counters.processed, row.counters.failed),
        (2, 1),
        "{row:?}"
    );
    let failures =
        e.db.lock()
            .await
            .jobs()
            .oneoff_failures(job.id, 10)
            .unwrap();
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert_eq!(failures[0].object_key, "b.txt");
}
