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
         default_backend: local-disk\n  buckets:\n    b: {{ backend: b2 }}\n"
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
            .entry("b".into())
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
        engine = engine.with_reserved_bucket("b");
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
        state.write_gate.set_busy("b");
    }
    if on(Gate::Health) {
        let (name, def) = config.effective_backend_for_bucket("b").unwrap();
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
    // The boot wiring (`main.rs`), with the monitor off: the disk fact comes
    // from this thread's watch.
    crate::maintenance::probes::install(
        &state.write_gate,
        Arc::downgrade(&state),
        None,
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
    let result = match path {
        Path::S3Put => match hook(Method::PUT, "/b/k") {
            Err(e) => Err(e),
            Ok(()) => oh::check_client_store_allowed(state, "b").await.map(drop),
        },
        Path::S3Delete => match hook(Method::DELETE, "/b/k") {
            Err(e) => Err(e),
            Ok(()) => oh::check_client_write_allowed(state, "b").await.map(drop),
        },
        Path::FormPost => match oh::check_client_store_allowed(state, "b").await.map(drop) {
            Err(e) => Err(e),
            Ok(()) => crate::maintenance::gate::check_verified_request(&f.ext, &Method::POST, "/b"),
        },
        Path::AdminCopy | Path::AdminMove | Path::AdminMoveSource | Path::AdminDeleteJob => {
            use crate::api::admin::objects as o;
            let r = match path {
                Path::AdminCopy => o::copy_gates(state, "b").await.map(drop),
                Path::AdminMove => o::move_gates(state, "b", "s").await.map(drop),
                Path::AdminMoveSource => o::move_gates(state, "d", "b").await.map(drop),
                _ => o::delete_job_gates(state, "b").await,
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
    vec![
        // S3 PutObject.
        (S3Put, &[], None),
        (S3Put, &[Maintenance], Some(MAINT)),
        (S3Put, &[Reserved], Some(RESERVED)),
        (S3Put, &[Health], Some(HEALTH)),
        (S3Put, &[Pending], Some(PENDING)),
        (S3Put, &[ReadOnly], Some(READ_ONLY)),
        (S3Put, &[TargetOnly], Some(TARGET)),
        (S3Put, &[Disk], Some(DISK)),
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
        // Admin bulk move, out of the gated bucket (`d` shares its disk).
        (AdminMoveSource, &[], None),
        (AdminMoveSource, &[Maintenance], Some(MAINT_ADMIN)),
        // Before: admitted.
        (AdminMoveSource, &[Health], Some(HEALTH_ADMIN)),
        (AdminMoveSource, &[Pending], Some(PENDING_ADMIN)),
        (AdminMoveSource, &[ReadOnly], Some(READ_ONLY_ADMIN)),
        (AdminMoveSource, &[TargetOnly], Some(TARGET_ADMIN)),
        (AdminMoveSource, &[Disk], Some(DISK_ADMIN)),
        // Admin delete job.
        (AdminDeleteJob, &[], None),
        (AdminDeleteJob, &[Maintenance], None),
        (AdminDeleteJob, &[Health], None),
        (AdminDeleteJob, &[Pending], Some(PENDING_ADMIN)),
        (AdminDeleteJob, &[ReadOnly], Some(READ_ONLY_ADMIN)),
        (AdminDeleteJob, &[TargetOnly], Some(TARGET_ADMIN)),
        (AdminDeleteJob, &[Disk], None),
    ]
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
