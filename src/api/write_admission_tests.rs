// SPDX-License-Identifier: BUSL-1.1

//! The answer of every client and admin write path to every write gate
//! (status, error code, a phrase of the message), each gate on alone and in
//! the pairs whose order differed between paths.

use std::sync::Arc;

use axum::http::Method;

use crate::api::handlers::AppState;
use crate::disk_watch::{DiskProbe, DiskWatch, PathFacts, Sizing, Targets};

const GIB: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gate {
    Maintenance,
    /// A job that waits for disk space holds the bucket: a write that
    /// stores is refused, one that frees space passes.
    DiskWait,
    Reserved,
    Health,
    Pending,
    ReadOnly,
    TargetOnly,
    Disk,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Path {
    /// The s3s access hook, then the PutObject handler's gate.
    S3Put,
    /// The s3s access hook, then the DeleteObject handler's gate.
    S3Delete,
    /// CopyObject: the hook, then the handler's store gate.
    S3Copy,
    /// CompleteMultipartUpload (and every multipart verb that stores).
    S3Complete,
    /// DeleteObjects (`POST ?delete`): the hook, then the write gate.
    S3DeleteObjects,
    /// DeleteBucket.
    S3DeleteBucket,
    /// The form-POST handler after its policy check.
    FormPost,
    /// The start of a copy job (`POST /jobs`) into the gated bucket.
    AdminCopy,
    /// The start of a move job into the gated bucket.
    AdminMove,
    /// The start of a move job out of the gated bucket into `d`.
    AdminMoveSource,
    /// The start of a delete job on the gated bucket.
    AdminDeleteJob,
}

/// `(status, code, phrase of the message, x-deltaglider-reason)`; `None` =
/// admitted.
type Answer = Option<(u16, &'static str, &'static str, &'static str)>;

/// What a path answered.
type Got = Option<(u16, String, String, Option<String>)>;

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

const KEY: &str = "1111111111111111111111111111111111111111111111111111111111111111";

/// `b` on an S3 backend `b2` that encrypts with the proxy (its verdict needs
/// a probe, so it starts pending).
fn encrypting_config() -> crate::config::Config {
    crate::config::Config::from_yaml_str(&format!(
        "storage:\n  backends:\n    - name: local-disk\n      type: filesystem\n      \
         path: /tmp/dgp-admission-a\n    - name: b2\n      type: s3\n      \
         endpoint: \"http://127.0.0.1:1\"\n      region: us-east-1\n      \
         access_key_id: k\n      secret_access_key: s\n      encryption: \
         {{ mode: aes256-gcm-proxy, key: \"{KEY}\", key_id: site }}\n  \
         default_backend: local-disk\n  buckets:\n    bkt: {{ backend: b2 }}\n"
    ))
    .expect("fixture parses")
}

struct Fixture {
    _dir: tempfile::TempDir,
    state: Arc<AppState>,
    ext: axum::http::Extensions,
}

async fn fixture(gates: &[Gate]) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let on = |g| gates.contains(&g);
    let mut config = if on(Gate::Pending) || on(Gate::ReadOnly) {
        encrypting_config()
    } else {
        crate::config::Config::default()
    };
    if on(Gate::TargetOnly) {
        config
            .buckets
            .entry("bkt".into())
            .or_default()
            .replication_target_only = true;
    }
    let backend: Box<crate::storage::DynStorageBackend<'static>> =
        crate::storage::DynStorageBackend::new_box(
            crate::storage::FilesystemBackend::new(dir.path().join("data"))
                .await
                .unwrap(),
        );
    let mut engine =
        crate::deltaglider::DeltaGliderEngine::new_with_backend(Arc::new(backend), &config, None)
            .with_spool_dir(
                crate::deltaglider::spool::SpoolDir::new(dir.path().join("spool"), 8 << 20)
                    .unwrap(),
            );
    if on(Gate::Reserved) {
        engine = engine.with_reserved_bucket("bkt");
    }
    let state = AppState::for_tests(engine);
    state.backend_capabilities.set_encrypted_plan(&config);
    if on(Gate::ReadOnly) {
        let def = config.backend_by_name("b2").unwrap().clone();
        state.backend_capabilities.set(
            "b2",
            &def,
            crate::coordination::capability::CapabilityVerdict::NonCas,
        );
    }
    if on(Gate::Maintenance) {
        state.write_gate.set_busy("bkt");
    }
    if on(Gate::DiskWait) {
        state.write_gate.hold_for_disk("bkt");
    }
    if on(Gate::Health) {
        let (name, def) = config.effective_backend_for_bucket("bkt").unwrap();
        let def = def.clone();
        state.backend_health.set_for_test(
            &[(name.as_str(), &def)],
            crate::coordination::health::HealthVerdict::Unreachable {
                detail: "connect refused".into(),
            },
            std::time::Instant::now(),
        );
    }
    // The disk monitor of this test thread: every disk at 50 GiB free, or
    // at 3 GiB (level critical) for the disk gate.
    let watch = Arc::new(DiskWatch::new(
        state.engine.load().spool_dir().gate().clone(),
    ));
    crate::disk_watch::install_for_this_test(watch.clone());
    let default_backend = config
        .effective_backend_for_bucket("unrouted")
        .map(|(name, _)| name)
        .unwrap();
    watch.tick(
        &OneDisk(if on(Gate::Disk) { 3 } else { 50 }),
        &Targets {
            spool_dir: "/spool".into(),
            backends: vec![(default_backend.clone(), "/data".into())],
            data_dir: "/state".into(),
            default_backend,
            spool_by_use: false,
        },
        &crate::config::tuning::RuntimeTuning::default().disk_monitor,
        Sizing {
            budget: 8 * GIB,
            used: 0,
            largest_reservation: GIB,
        },
        std::time::Instant::now(),
        None,
    );
    let shared = config.into_shared();
    // The boot wiring (`main.rs`), with this thread's watch as the monitor.
    crate::maintenance::probes::install(
        &state.write_gate,
        Arc::downgrade(&state),
        Some(watch),
        shared.clone(),
    );
    let mut ext = axum::http::Extensions::new();
    ext.insert(state.write_gate.clone());
    ext.insert(crate::maintenance::gate::RequestWriteCount::default());
    ext.insert(crate::coordination::health::BackendHealthGate {
        health: state.backend_health.clone(),
        config: shared,
        app: state.clone(),
    });
    Fixture {
        _dir: dir,
        state,
        ext,
    }
}

fn s3(e: crate::api::errors::S3Error) -> (u16, String, String, Option<String>) {
    let e = s3s::S3Error::from(e);
    let reason = e
        .headers()
        .and_then(|h| h.get(crate::api::errors::REASON_HEADER))
        .map(|v| v.to_str().unwrap().to_string());
    (
        e.status_code().map_or(0, |s| s.as_u16()),
        e.code().as_str().to_string(),
        e.message().unwrap_or_default().to_string(),
        reason,
    )
}

fn admin(e: crate::api::admin::AdminError) -> (u16, String, String, Option<String>) {
    let (status, code, message) = (
        e.status_code().as_u16(),
        e.code().to_string(),
        e.message().to_string(),
    );
    let response = axum::response::IntoResponse::into_response(e);
    let reason = response
        .headers()
        .get(crate::api::errors::REASON_HEADER)
        .map(|v| v.to_str().unwrap().to_string());
    (status, code, message, reason)
}

/// The answer of `path` under the fixture's gates.
async fn answer(path: Path, f: &Fixture) -> Got {
    use crate::api::handlers::object_helpers as oh;
    use crate::maintenance::gate::check_verified_request_q;
    let state = &f.state;
    let hook = |method: Method, p: &str| check_verified_request_q(&f.ext, &method, p, None);
    let hook_q =
        |method: Method, p: &str, q: &str| check_verified_request_q(&f.ext, &method, p, Some(q));
    let result = match path {
        Path::S3Put => match hook(Method::PUT, "/b/k") {
            Err(e) => Err(e),
            Ok(()) => oh::check_client_store_allowed(state, "bkt").await.map(drop),
        },
        Path::S3Delete => match hook(Method::DELETE, "/b/k") {
            Err(e) => Err(e),
            Ok(()) => oh::check_client_write_allowed(state, "bkt").await.map(drop),
        },
        Path::S3Copy => match hook(Method::PUT, "/b/k") {
            Err(e) => Err(e),
            Ok(()) => oh::check_client_store_allowed(state, "bkt").await.map(drop),
        },
        Path::S3Complete => match hook_q(Method::POST, "/b/k", "uploadId=1") {
            Err(e) => Err(e),
            Ok(()) => oh::check_client_store_allowed(state, "bkt").await.map(drop),
        },
        Path::S3DeleteObjects => match hook_q(Method::POST, "/b", "delete") {
            Err(e) => Err(e),
            Ok(()) => oh::check_client_write_allowed(state, "bkt").await.map(drop),
        },
        Path::S3DeleteBucket => match hook(Method::DELETE, "/b") {
            Err(e) => Err(e),
            Ok(()) => oh::check_client_write_allowed(state, "bkt").await.map(drop),
        },
        Path::FormPost => match oh::check_client_store_allowed(state, "bkt").await.map(drop) {
            Err(e) => Err(e),
            Ok(()) => crate::maintenance::gate::check_verified_request(&f.ext, &Method::POST, "/b"),
        },
        Path::AdminCopy | Path::AdminMove | Path::AdminMoveSource | Path::AdminDeleteJob => {
            use crate::api::admin::objects as o;
            let r = match path {
                Path::AdminCopy => o::copy_gates(state, "bkt").await.map(drop),
                Path::AdminMove => o::move_gates(state, "bkt", "s").await.map(drop),
                Path::AdminMoveSource => o::move_gates(state, "d", "bkt").await.map(drop),
                _ => o::delete_job_gates(state, "bkt").await,
            };
            return r.err().map(admin);
        }
    };
    result.err().map(s3)
}

/// The answers, one row per (path, gates). The rows that changed with the
/// one admission (P5a) say what they answered before.
fn table() -> Vec<(Path, &'static [Gate], Answer)> {
    use Gate::*;
    use Path::*;
    type A = (u16, &'static str, &'static str, &'static str);
    const READ: &str = "temporarily read-only while a re-encryption";
    const MAINT: A = (503, "SlowDown", READ, "maintenance");
    const MAINT_ADMIN: A = (409, "conflict", READ, "maintenance");
    const RESERVED: A = (
        403,
        "AccessDenied",
        "is the coordination bucket",
        "reserved-bucket",
    );
    const DOWN: &str = "which is currently unavailable";
    const HEALTH: A = (503, "ServiceUnavailable", DOWN, "backend-unavailable");
    const HEALTH_ADMIN: A = (503, "unavailable", DOWN, "backend-unavailable");
    const PENDING: A = (
        503,
        "SlowDown",
        "has not yet verified",
        "encryption-unverified",
    );
    const PENDING_ADMIN: A = (
        503,
        "unavailable",
        "is still running",
        "encryption-unverified",
    );
    const READ_ONLY: A = (403, "AccessDenied", "is read-only", "read-only");
    const READ_ONLY_ADMIN: A = (403, "forbidden", "is read-only", "read-only");
    const ONLY: &str = "replication targets only";
    const TARGET: A = (403, "AccessDenied", ONLY, "replication-target-only");
    const TARGET_ADMIN: A = (403, "forbidden", ONLY, "replication-target-only");
    const PAUSED: &str = "Uploads are paused";
    const DISK: A = (503, "ServiceUnavailable", PAUSED, "uploads-paused");
    const DISK_ADMIN: A = (503, "unavailable", PAUSED, "uploads-paused");
    let mut rows: Vec<(Path, &'static [Gate], Answer)> = vec![
        // S3 PutObject.
        (S3Put, &[], None),
        (S3Put, &[Maintenance], Some(MAINT)),
        (S3Put, &[Reserved], Some(RESERVED)),
        (S3Put, &[Health], Some(HEALTH)),
        (S3Put, &[Pending], Some(PENDING)),
        (S3Put, &[ReadOnly], Some(READ_ONLY)),
        (S3Put, &[TargetOnly], Some(TARGET)),
        (S3Put, &[Disk], Some(DISK)),
        (S3Put, &[DiskWait], Some(MAINT)),
        (S3Put, &[Maintenance, TargetOnly], Some(MAINT)),
        (S3Put, &[Health, TargetOnly], Some(HEALTH)),
        // S3 DeleteObject.
        (S3Delete, &[], None),
        (S3Delete, &[Maintenance], Some(MAINT)),
        (S3Delete, &[Reserved], Some(RESERVED)),
        (S3Delete, &[Health], Some(HEALTH)),
        (S3Delete, &[Pending], Some(PENDING)),
        (S3Delete, &[ReadOnly], Some(READ_ONLY)),
        (S3Delete, &[TargetOnly], Some(TARGET)),
        (S3Delete, &[Disk], None),
        (S3Delete, &[DiskWait], None),
        // Form POST.
        (FormPost, &[], None),
        (FormPost, &[Maintenance], Some(MAINT)),
        (FormPost, &[Reserved], Some(RESERVED)),
        (FormPost, &[Health], Some(HEALTH)),
        (FormPost, &[Pending], Some(PENDING)),
        (FormPost, &[ReadOnly], Some(READ_ONLY)),
        (FormPost, &[TargetOnly], Some(TARGET)),
        (FormPost, &[Disk], Some(DISK)),
        // Before: TARGET (the store gate ran before the request gates).
        (FormPost, &[Maintenance, TargetOnly], Some(MAINT)),
        // Before: TARGET.
        (FormPost, &[Health, TargetOnly], Some(HEALTH)),
        // Before: DISK.
        (FormPost, &[Maintenance, Disk], Some(MAINT)),
        // Admin bulk copy.
        (AdminCopy, &[], None),
        (AdminCopy, &[Maintenance], Some(MAINT_ADMIN)),
        // Before: admitted (no health check on the admin bulk routes).
        (AdminCopy, &[Health], Some(HEALTH_ADMIN)),
        (AdminCopy, &[Pending], Some(PENDING_ADMIN)),
        (AdminCopy, &[ReadOnly], Some(READ_ONLY_ADMIN)),
        (AdminCopy, &[TargetOnly], Some(TARGET_ADMIN)),
        (AdminCopy, &[Disk], Some(DISK_ADMIN)),
        (AdminCopy, &[DiskWait], Some(MAINT_ADMIN)),
        // Before: TARGET_ADMIN.
        (AdminCopy, &[Health, TargetOnly], Some(HEALTH_ADMIN)),
        // Admin bulk move, into the gated bucket.
        (AdminMove, &[], None),
        (AdminMove, &[Maintenance], Some(MAINT_ADMIN)),
        // Before: admitted.
        (AdminMove, &[Health], Some(HEALTH_ADMIN)),
        (AdminMove, &[Pending], Some(PENDING_ADMIN)),
        (AdminMove, &[ReadOnly], Some(READ_ONLY_ADMIN)),
        (AdminMove, &[TargetOnly], Some(TARGET_ADMIN)),
        (AdminMove, &[Disk], Some(DISK_ADMIN)),
        (AdminMove, &[DiskWait], Some(MAINT_ADMIN)),
        // Admin bulk move, out of the gated bucket (`d` shares its disk).
        (AdminMoveSource, &[], None),
        (AdminMoveSource, &[Maintenance], Some(MAINT_ADMIN)),
        // Before: admitted.
        (AdminMoveSource, &[Health], Some(HEALTH_ADMIN)),
        (AdminMoveSource, &[Pending], Some(PENDING_ADMIN)),
        (AdminMoveSource, &[ReadOnly], Some(READ_ONLY_ADMIN)),
        (AdminMoveSource, &[TargetOnly], Some(TARGET_ADMIN)),
        (AdminMoveSource, &[Disk], Some(DISK_ADMIN)),
        // The source only loses bytes: a disk wait lets its deletes in.
        (AdminMoveSource, &[DiskWait], None),
        // Admin delete job.
        (AdminDeleteJob, &[], None),
        (AdminDeleteJob, &[Maintenance], None),
        (AdminDeleteJob, &[Health], None),
        (AdminDeleteJob, &[Pending], Some(PENDING_ADMIN)),
        (AdminDeleteJob, &[ReadOnly], Some(READ_ONLY_ADMIN)),
        (AdminDeleteJob, &[TargetOnly], Some(TARGET_ADMIN)),
        (AdminDeleteJob, &[Disk], None),
        (AdminDeleteJob, &[DiskWait], None),
    ];
    // The other storing verbs answer as PutObject, the other deletes as
    // DeleteObject.
    let same_as = |rows: &[(Path, &'static [Gate], Answer)], from: Path, to: Path| {
        rows.iter()
            .filter(|(p, _, _)| *p == from)
            .map(|(_, g, a)| (to, *g, *a))
            .collect::<Vec<_>>()
    };
    let more: Vec<_> = [
        same_as(&rows, S3Put, S3Copy),
        same_as(&rows, S3Put, S3Complete),
        same_as(&rows, S3Delete, S3DeleteObjects),
        same_as(&rows, S3Delete, S3DeleteBucket),
    ]
    .concat();
    rows.extend(more);
    rows
}

#[tokio::test]
async fn every_write_path_answers_every_gate_as_the_table_says() {
    let mut wrong = Vec::new();
    for (path, gates, want) in table() {
        let f = fixture(gates).await;
        let got = answer(path, &f).await;
        let ok = match (&got, want) {
            (None, None) => true,
            (Some((status, code, message, reason)), Some((s, c, phrase, r))) => {
                *status == s
                    && code == c
                    && message.contains(phrase)
                    && reason.as_deref() == Some(r)
            }
            _ => false,
        };
        if !ok {
            wrong.push(format!("{path:?} {gates:?}: want {want:?}, got {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

/// A background writer (a job, replication, lifecycle): what it asks before
/// its write, as the code of that writer calls it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bg {
    /// A replication walk copy into `b`.
    ReplWalkCopy,
    /// The start of a replication run into `b` that only copies.
    ReplRunCopies,
    /// The start of a replication run into `b` that also mirrors deletes.
    ReplRunDeletes,
    /// An event-driven replication copy into `b`.
    EventCopy,
    /// An event-driven replication delete in `b`.
    EventDelete,
    /// A mirror-delete batch in `b`.
    MirrorDelete,
    /// A lifecycle expiry window on `b`.
    LifecycleExpiry,
    /// A lifecycle transition window from `s` into `b`.
    LifecycleTransition,
    /// A lifecycle transition window from `b` into `d`.
    LifecycleTransitionSource,
    /// A re-encrypt rewrite or a migrate copy into `b` (before each object).
    JobStore,
    /// A metadata backfill of `b` (stores no bytes, holds the bucket).
    Backfill,
    /// One page of a delete job on `b`: the page gate, then the batch.
    DeleteJobPage,
    /// One page of a copy job into `b`: the page gate, the page admission,
    /// then the check before each item.
    CopyJobPage,
    /// One page of a move job from `b` into `d`.
    MoveJobSourcePage,
}

/// `(outcome, phrase of the reason)`; `None` = admitted.
type BgAnswer = Option<(&'static str, &'static str)>;

fn refused(r: crate::maintenance::gate::WriteRefusal) -> (String, String) {
    (
        format!("refused:{}", r.reason_kind().slug()),
        r.into_reason(),
    )
}

fn stopped(s: crate::jobs::Stop) -> (String, String) {
    match s {
        crate::jobs::Stop::Deferred(why) => ("deferred".into(), why),
        crate::jobs::Stop::Failed(why) => ("failed".into(), why),
        other => (format!("{other:?}"), String::new()),
    }
}

fn lifecycle_rule(source: &str, dest: Option<&str>) -> crate::config_sections::LifecycleRule {
    use crate::config_sections::{BucketPrefix, LifecycleAction, LifecycleTransitionAction};
    crate::config_sections::LifecycleRule {
        name: "r".into(),
        enabled: true,
        bucket: source.into(),
        prefix: String::new(),
        action: match dest {
            None => LifecycleAction::default(),
            Some(d) => LifecycleAction::Transition(LifecycleTransitionAction {
                destination: BucketPrefix {
                    bucket: d.into(),
                    prefix: String::new(),
                },
                delete_source_after_success: true,
            }),
        },
        expire_after: Some("30d".into()),
        include_globs: vec![],
        exclude_globs: vec![],
        batch_size: 100,
    }
}

/// The answer of the background writer `path` under the fixture's gates.
async fn bg_answer(path: Bg, f: &Fixture) -> Option<(String, String)> {
    use crate::maintenance::gate::{admit_all, admit_stores, WriteKind, Writer};
    let state = &f.state;
    let gate = &state.write_gate;
    let window = |rule: crate::config_sections::LifecycleRule, storing: bool| {
        crate::lifecycle::worker::admit_write_windows(&rule, Some(gate), storing)
            .err()
            .map(|why| ("deferred".to_string(), why))
    };
    match path {
        Bg::ReplWalkCopy => admit_stores(Some(gate), &["bkt"]).err().map(refused),
        Bg::ReplRunCopies => gate
            .run_blocked("bkt", false)
            .map(|w| ("deferred".into(), w)),
        Bg::ReplRunDeletes => gate
            .run_blocked("bkt", true)
            .map(|w| ("deferred".into(), w)),
        Bg::EventCopy => gate
            .admit_background("bkt", WriteKind::Store)
            .err()
            .map(refused),
        Bg::EventDelete => gate
            .admit_background("bkt", WriteKind::FreesSpace)
            .err()
            .map(refused),
        Bg::MirrorDelete => admit_all(Some(gate), &["bkt"]).err().map(refused),
        Bg::LifecycleExpiry => window(lifecycle_rule("bkt", None), false),
        Bg::LifecycleTransition => window(lifecycle_rule("s", Some("bkt")), true),
        Bg::LifecycleTransitionSource => window(lifecycle_rule("bkt", Some("d")), true),
        Bg::JobStore => crate::maintenance::probes::backend_store_refusal(state, "bkt")
            .map(|w| ("deferred".into(), w)),
        Bg::Backfill => None,
        Bg::DeleteJobPage => {
            if let Some(why) = gate.write_blocked("bkt") {
                return Some(("deferred".into(), why));
            }
            gate.is_busy_for("bkt", WriteKind::FreesSpace)
                .then(|| ("held".into(), String::new()))
        }
        Bg::CopyJobPage | Bg::MoveJobSourcePage => {
            let moving = path == Bg::MoveJobSourcePage;
            let (dest, source) = if moving { ("d", "bkt") } else { ("bkt", "s") };
            if let Some(why) = gate.store_blocked(dest) {
                return Some(("deferred".into(), why));
            }
            if moving {
                if let Some(why) = gate.write_blocked(source) {
                    return Some(("deferred".into(), why));
                }
            }
            let mut targets = vec![(dest, WriteKind::Store)];
            if moving {
                targets.push((source, WriteKind::FreesSpace));
            }
            if let Err(r) = state.admit(Writer::Admin, &targets).await {
                return Some(stopped(crate::maintenance::bulk_copy::refusal_stop(&r)));
            }
            gate.is_busy_for(dest, WriteKind::Store)
                .then(|| ("held".into(), String::new()))
        }
    }
}

/// The answers of the background writers, one row per (writer, gates).
fn bg_table() -> Vec<(Bg, &'static [Gate], BgAnswer)> {
    use Bg::*;
    use Gate::*;
    const MAINT: &str = "has an active maintenance job (reencrypt)";
    const PENDING: &str = "is still running";
    const READ_ONLY: &str = "is read-only";
    const DISK: &str = "Uploads are paused";
    const RESERVED: &str = "is the coordination bucket";
    const DOWN: &str = "which is currently unavailable";
    const ONLY: &str = "replication targets only";
    let mut rows: Vec<(Bg, &'static [Gate], BgAnswer)> = Vec::new();
    for path in [
        ReplWalkCopy,
        ReplRunCopies,
        ReplRunDeletes,
        EventCopy,
        EventDelete,
        MirrorDelete,
        LifecycleExpiry,
        LifecycleTransition,
        LifecycleTransitionSource,
        JobStore,
        Backfill,
        DeleteJobPage,
        CopyJobPage,
        MoveJobSourcePage,
    ] {
        rows.push((path, &[], None));
    }
    let refused_maint = Some(("refused:maintenance", MAINT));
    let refused_pending = Some(("refused:writes-refused", PENDING));
    let refused_ro = Some(("refused:writes-refused", READ_ONLY));
    let refused_disk = Some(("refused:uploads-paused", DISK));
    let deferred = |phrase| Some(("deferred", phrase));
    rows.extend([
        // A replication walk copy: every background gate, the disk included.
        (ReplWalkCopy, &[Maintenance][..], refused_maint),
        (ReplWalkCopy, &[Pending], refused_pending),
        (ReplWalkCopy, &[ReadOnly], refused_ro),
        (ReplWalkCopy, &[Disk], refused_disk),
        (ReplWalkCopy, &[Reserved], None),
        (ReplWalkCopy, &[Health], None),
        (ReplWalkCopy, &[TargetOnly], None),
        (ReplRunCopies, &[Maintenance], deferred(MAINT)),
        (ReplRunCopies, &[Pending], deferred(PENDING)),
        (ReplRunCopies, &[Disk], deferred(DISK)),
        (ReplRunCopies, &[TargetOnly], None),
        (ReplRunDeletes, &[Maintenance], deferred(MAINT)),
        (ReplRunDeletes, &[ReadOnly], deferred(READ_ONLY)),
        // Its deletes free space: the run goes on, each copy is refused.
        (ReplRunDeletes, &[Disk], None),
        (EventCopy, &[Maintenance], refused_maint),
        (EventCopy, &[ReadOnly], refused_ro),
        (EventCopy, &[Disk], refused_disk),
        (EventCopy, &[TargetOnly], None),
        (EventDelete, &[Maintenance], refused_maint),
        (EventDelete, &[Pending], refused_pending),
        (EventDelete, &[Disk], None),
        (MirrorDelete, &[Maintenance], refused_maint),
        (MirrorDelete, &[ReadOnly], refused_ro),
        (MirrorDelete, &[Disk], None),
        (MirrorDelete, &[Health], None),
        (LifecycleExpiry, &[Maintenance], deferred(MAINT)),
        (LifecycleExpiry, &[ReadOnly], deferred(READ_ONLY)),
        (LifecycleExpiry, &[Disk], None),
        (LifecycleExpiry, &[TargetOnly], None),
        (LifecycleTransition, &[Maintenance], deferred(MAINT)),
        (LifecycleTransition, &[Pending], deferred(PENDING)),
        (LifecycleTransition, &[Disk], deferred(DISK)),
        (LifecycleTransitionSource, &[Maintenance], deferred(MAINT)),
        (LifecycleTransitionSource, &[ReadOnly], deferred(READ_ONLY)),
        // `d` shares the disk of `b`: the destination waits.
        (LifecycleTransitionSource, &[Disk], deferred(DISK)),
        // A job that holds the bucket asks only the disk of its backend.
        (JobStore, &[Maintenance], None),
        (JobStore, &[Pending], None),
        (JobStore, &[ReadOnly], None),
        (JobStore, &[Disk], deferred(DISK)),
        (JobStore, &[TargetOnly], None),
        (Backfill, &[Maintenance], None),
        (Backfill, &[Disk], None),
        (Backfill, &[ReadOnly], None),
        (DeleteJobPage, &[Maintenance], deferred(MAINT)),
        (DeleteJobPage, &[Pending], deferred(PENDING)),
        (DeleteJobPage, &[ReadOnly], deferred(READ_ONLY)),
        (DeleteJobPage, &[Disk], None),
        (DeleteJobPage, &[Health], None),
        (DeleteJobPage, &[TargetOnly], None),
        (DeleteJobPage, &[Reserved], None),
        (CopyJobPage, &[Maintenance], deferred(MAINT)),
        (CopyJobPage, &[Pending], deferred(PENDING)),
        (CopyJobPage, &[ReadOnly], deferred(READ_ONLY)),
        (CopyJobPage, &[Disk], deferred(DISK)),
        (CopyJobPage, &[Health], deferred(DOWN)),
        (CopyJobPage, &[TargetOnly], Some(("failed", ONLY))),
        (CopyJobPage, &[Reserved], Some(("failed", RESERVED))),
        (MoveJobSourcePage, &[Maintenance], deferred(MAINT)),
        (MoveJobSourcePage, &[ReadOnly], deferred(READ_ONLY)),
        (MoveJobSourcePage, &[Disk], deferred(DISK)),
        (MoveJobSourcePage, &[Health], deferred(DOWN)),
        (MoveJobSourcePage, &[TargetOnly], Some(("failed", ONLY))),
    ]);
    rows
}

#[tokio::test]
async fn every_background_writer_answers_every_gate_as_the_table_says() {
    let mut wrong = Vec::new();
    for (path, gates, want) in bg_table() {
        let f = fixture(gates).await;
        let got = bg_answer(path, &f).await;
        let ok = match (&got, want) {
            (None, None) => true,
            (Some((outcome, reason)), Some((o, phrase))) => outcome == o && reason.contains(phrase),
            _ => false,
        };
        if !ok {
            wrong.push(format!("{path:?} {gates:?}: want {want:?}, got {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}
