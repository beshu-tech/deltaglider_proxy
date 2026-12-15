// SPDX-License-Identifier: BUSL-1.1

//! The disk level (`disk_watch`) gates NEW spool reservations of writes
//! and nothing else: a running reservation, a read and a delete go on.

use super::resources::SpoolWait;
use super::*;
use crate::config::Config;
use crate::deltaglider::spool::HeldSpool;
use crate::deltaglider::RelayPart;
use crate::disk_watch::Level;
use crate::storage::{DynStorageBackend, FilesystemBackend};
use std::collections::HashMap;

const MIB: u64 = 1024 * 1024;

async fn engine() -> (tempfile::TempDir, DynEngine) {
    let dir = tempfile::tempdir().unwrap();
    let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(
        FilesystemBackend::new(dir.path().join("data"))
            .await
            .unwrap(),
    );
    let mut engine =
        DeltaGliderEngine::new_with_backend(Arc::new(backend), &Config::default(), None);
    engine.spool = Arc::new(
        crate::deltaglider::spool::SpoolDir::new(dir.path().join("spool"), 64 * MIB).unwrap(),
    );
    engine.create_bucket("b").await.unwrap();
    (dir, engine)
}

fn set_level(engine: &DynEngine, level: Level) {
    engine.spool.gate().set(level);
}

/// The ingest reservation the way the ingest makes it: the gate, then the wrapper.
async fn reserve(
    engine: &DynEngine,
    held: HeldSpool,
    wait: SpoolWait,
) -> Result<crate::deltaglider::spool::SpoolReservation, EngineError> {
    let admission = engine.admit_new_spool_write(held)?;
    engine.reserve_ingest_spool(MIB, admission, wait).await
}

fn refused<T>(r: Result<T, EngineError>) -> String {
    match r {
        Err(EngineError::Overloaded(m)) => m.to_string(),
        Err(e) => panic!("want Overloaded, got {e}"),
        Ok(_) => panic!("want Overloaded, the reservation was admitted"),
    }
}

#[tokio::test]
async fn a_new_write_reservation_is_refused_at_high_and_critical() {
    let (_dir, engine) = engine().await;
    for level in [Level::Ok, Level::Low] {
        set_level(&engine, level);
        reserve(&engine, HeldSpool::NOTHING, SpoolWait::Queue)
            .await
            .unwrap();
        engine.codec_source_spool_now(1024).unwrap();
    }
    for level in [Level::High, Level::Critical] {
        set_level(&engine, level);
        for wait in [SpoolWait::Queue, SpoolWait::Now] {
            let m = refused(reserve(&engine, HeldSpool::NOTHING, wait).await);
            assert_eq!(m, crate::disk_watch::UPLOADS_PAUSED_MESSAGE, "{level:?}");
        }
        // A small codec source (a reference of at most the threshold) is no
        // new body: the rule is "larger than the threshold".
        engine.codec_source_spool_now(1024).unwrap();
    }
}

#[tokio::test]
async fn a_running_write_keeps_its_budget_and_a_recovery_admits_again() {
    let (_dir, engine) = engine().await;
    set_level(&engine, Level::Ok);
    let held = reserve(&engine, HeldSpool::NOTHING, SpoolWait::Queue)
        .await
        .unwrap();
    set_level(&engine, Level::Critical);
    // An op that holds a spool already (a multipart upload's next part)
    // runs to its end.
    reserve(&engine, HeldSpool::of_reservation(&held), SpoolWait::Queue)
        .await
        .unwrap();
    set_level(&engine, Level::Low);
    reserve(&engine, HeldSpool::NOTHING, SpoolWait::Queue)
        .await
        .unwrap();
}

/// The admission is the gate's verdict: nothing held asks the level; a held
/// real spool is a holder and runs to its end.
#[tokio::test]
async fn admission_refuses_critical_for_a_new_write_and_admits_a_holder() {
    let (_dir, engine) = engine().await;
    set_level(&engine, Level::Ok);
    let spool = engine.spool_acquire_ungated(MIB).await.unwrap();
    engine.admit_new_spool_write(HeldSpool::NOTHING).unwrap();
    set_level(&engine, Level::Critical);
    let m = refused(engine.admit_new_spool_write(HeldSpool::NOTHING));
    assert_eq!(m, crate::disk_watch::UPLOADS_PAUSED_MESSAGE);
    engine.admit_new_spool_write(HeldSpool::of(&spool)).unwrap();
}

#[tokio::test]
async fn reads_and_deletes_go_on_at_critical() {
    let (_dir, engine) = engine().await;
    set_level(&engine, Level::Ok);
    engine
        .store(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            "k.txt",
            b"hello",
            None,
            HashMap::new(),
        )
        .await
        .unwrap();
    set_level(&engine, Level::Critical);
    let (body, _) = engine.retrieve("b", "k.txt").await.unwrap();
    assert_eq!(body, b"hello");
    // The read path takes its spool without the write gate.
    engine.spool_acquire_ungated(MIB).await.unwrap();
    engine
        .delete(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            "k.txt",
            crate::maintenance::gate::Counted::for_test(),
        )
        .await
        .unwrap();
}

/// How a spool acquisition of `src/` relates to the disk gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Spool {
    /// A new write: the fn asks `admit_new_spool_write` (or is the gate).
    Gated,
    /// A reference or body that the buffered codec holds, at most the spool
    /// threshold: no gate (the rule is "LARGER than the threshold").
    SmallCodec,
    /// A wrapper that takes the gate's verdict (`SpoolWriteAdmission`) by value.
    Admitted,
    /// The primitive that the gated, small and read callers share.
    Primitive,
    /// The space of files that are on the disk already (the kept reference
    /// files of an earlier run): it writes no new bytes.
    OnDisk,
}

/// Every fn of `src/` (outside `spool.rs`) that acquires spool space, by
/// file and name. A new acquisition fails the guard until it is classified:
/// a write that forgot the gate is a disk that fills under a refusing proxy.
const SPOOL_SITES: &[(&str, &str, Spool)] = &[
    (
        "src/deltaglider/engine/resources.rs",
        "spool_acquire_ungated",
        Spool::Primitive,
    ),
    (
        "src/deltaglider/engine/resources.rs",
        "spool_acquire",
        Spool::Admitted,
    ),
    (
        "src/deltaglider/engine/resources.rs",
        "spool_acquire_now",
        Spool::Admitted,
    ),
    (
        "src/deltaglider/engine/store.rs",
        "encode_spooled",
        Spool::Gated,
    ),
    (
        "src/deltaglider/engine/store.rs",
        "restamp_reference",
        Spool::Gated,
    ),
    (
        "src/deltaglider/engine/store.rs",
        "store_relayed_parts_delta_with_multipart_etag",
        Spool::Gated,
    ),
    (
        "src/deltaglider/engine/resources.rs",
        "spool_acquire_group",
        Spool::Primitive,
    ),
    (
        "src/deltaglider/engine/resources.rs",
        "reserve_storage_spool",
        Spool::Gated,
    ),
    (
        "src/deltaglider/engine/resources.rs",
        "reserve_ingest_spool",
        Spool::Admitted,
    ),
    (
        "src/deltaglider/engine/resources.rs",
        "codec_source_spool_now",
        Spool::SmallCodec,
    ),
    // Asks the gate, and degrades to a whole store (`NoSpool`) instead of failing.
    (
        "src/deltaglider/engine/store.rs",
        "encode_memory_body_spooled",
        Spool::Gated,
    ),
    (
        "src/deltaglider/engine/rewrite.rs",
        "rewrite_passthrough",
        Spool::Gated,
    ),
    ("src/deltaglider/range_spool.rs", "adopt", Spool::OnDisk),
];

/// The names of the calls that take spool space.
const ACQUIRING: &[&str] = &[
    "spool_acquire",
    "spool_acquire_group",
    "spool_acquire_ungated",
    "spool_acquire_now",
    "spool_acquire_beside",
    "spool_acquire_beside_mib",
    "spool_acquire_pair_beside",
    "reserve_beside",
    "try_reserve",
    "try_acquire",
    "acquire",
    "acquire_pair",
    "acquire_group",
];

/// Is `call` an acquisition of spool space (on a spool, or an engine wrapper)?
fn is_spool_acquisition(call: &crate::source_scan::ast::Call) -> bool {
    ACQUIRING.iter().any(|n| call.named(n))
        && (call.name.starts_with("spool_acquire")
            || call.receiver_idents.iter().any(|i| i.starts_with("spool")))
}

/// The functions of `src/` that acquire spool space: `(file, function)`.
fn spool_acquiring_functions() -> Vec<(String, String)> {
    // A call on a spool (`self.spool.try_acquire(..)`, `spool().acquire(..)`)
    // or one of the engine's own wrappers. The names also mean semaphores
    // and the memory budget, so the receiver decides.
    let on_spool = regex_lite::Regex::new(
        r"spool\w*(?:\(\))?\s*\.\s*(?:try_acquire|acquire|acquire_pair|acquire_group|reserve_beside|try_reserve)\s*\(|\bspool_acquire\w*\s*\(",
    )
    .unwrap();
    let mut found: Vec<(String, String)> = Vec::new();
    for src in crate::source_scan::ast::src() {
        if matches!(
            src.rel.as_str(),
            "src/deltaglider/spool.rs" | "src/deltaglider/memory_budget.rs"
        ) {
            continue;
        }
        for call in &src.prod.calls {
            if !ACQUIRING.iter().any(|n| call.named(n)) {
                continue;
            }
            let name = src.fn_name(call.func).to_string();
            let text = crate::source_scan::prod_fn_text(&src.rel, &name);
            if !on_spool.is_match(&text) {
                continue;
            }
            let row = (src.rel.clone(), name);
            if !found.contains(&row) {
                found.push(row);
            }
        }
    }
    found
}

/// CLASS GUARD: every acquisition of spool space in `src/` is classified in
/// [`SPOOL_SITES`], and the table has no row that no code matches. (The
/// gate itself is a type: the reserving wrappers take a `HeldSpool` or a
/// `SpoolWriteAdmission`.)
#[test]
fn every_spool_acquisition_is_classified() {
    crate::source_scan::subject::require_defined(
        "every_spool_acquisition_is_classified",
        &["admit_new_spool_write"],
    );
    let found = spool_acquiring_functions();
    let mut problems = Vec::new();
    for (file, name) in &found {
        if !SPOOL_SITES.iter().any(|(f, n, _)| f == file && n == name) {
            // A read helper that is classed by its file below.
            if READ_FILES.contains(&file.as_str()) {
                continue;
            }
            problems.push(format!("{file}::{name} acquires spool space: classify it"));
        }
    }
    for (file, name, class) in SPOOL_SITES {
        if !found.iter().any(|(f, n)| f == file && n == name) {
            problems.push(format!(
                "{file}::{name} is in SPOOL_SITES but acquires nothing"
            ));
            continue;
        }
        let source = crate::source_scan::ast::src()
            .iter()
            .find(|s| s.rel == *file)
            .unwrap_or_else(|| panic!("{file} is not a source file"));
        let asks = source
            .prod
            .calls
            .iter()
            .any(|c| source.fn_name(c.func) == *name && c.named("admit_new_spool_write"));
        match class {
            // The gate runs on the fn's own path, before its first acquisition.
            Spool::Gated => problems.extend(source.gate_problems(
                name,
                "admit_new_spool_write",
                is_spool_acquisition,
            )),
            Spool::SmallCodec | Spool::Primitive | Spool::Admitted | Spool::OnDisk if asks => {
                problems.push(format!(
                    "{file}::{name} is {class:?} and must not ask the gate"
                ))
            }
            _ => {}
        }
    }
    for file in READ_FILES {
        assert!(
            !crate::source_scan::prod_text(&crate::source_scan::read(file))
                .contains("admit_new_spool_write("),
            "{file} serves reads and must not ask the write gate"
        );
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    assert_eq!(
        crate::source_scan::read("src/deltaglider/engine/resources.rs")
            .matches("self.spool.admit_new_write()")
            .count(),
        1,
        "one place asks the spool gate"
    );
}

/// The gate guard is not fooled by a call that never runs or runs late:
/// each fixture is a gated site with one of the faults the text count missed.
#[test]
fn a_spool_gate_in_a_closure_or_after_the_acquisition_is_caught() {
    let check = |body: &str| {
        let text = format!("impl E {{ async fn site(&self) {{ {body} }} }}");
        crate::source_scan::ast::parse("src/x.rs", &text).gate_problems(
            "site",
            "admit_new_spool_write",
            is_spool_acquisition,
        )
    };
    let good = "let a = self.admit_new_spool_write(h)?; self.spool_acquire(a, 1).await;";
    assert!(check(good).is_empty(), "{:?}", check(good));
    let never_runs = "let ask = || self.admit_new_spool_write(h); self.spool_acquire_now(1).await;";
    assert!(
        check(never_runs)[0].contains("only inside a closure"),
        "{:?}",
        check(never_runs)
    );
    let late = "self.spool_acquire_now(1).await; let a = self.admit_new_spool_write(h)?;";
    assert!(
        check(late)[0].contains("before it calls"),
        "{:?}",
        check(late)
    );
    let absent = "self.spool_acquire_now(1).await;";
    assert!(
        check(absent)[0].contains("never calls"),
        "{:?}",
        check(absent)
    );
}

/// The gated acquire wrappers take the gate's verdict by value, and the one
/// ungated acquire (reads, small codec sources) takes none.
#[test]
fn the_gated_acquire_wrappers_take_the_admission() {
    crate::source_scan::subject::require_defined(
        "the_gated_acquire_wrappers_take_the_admission",
        &[
            "spool_acquire",
            "spool_acquire_now",
            "spool_acquire_beside",
            "spool_acquire_beside_mib",
            "spool_acquire_pair_beside",
            "SpoolWriteAdmission",
            "spool_acquire_ungated",
        ],
    );
    let file = "src/deltaglider/engine/resources.rs";
    for name in [
        "spool_acquire",
        "spool_acquire_now",
        "spool_acquire_beside",
        "spool_acquire_beside_mib",
        "spool_acquire_pair_beside",
    ] {
        let body = crate::source_scan::prod_fn_text(file, name);
        assert!(
            body.contains("SpoolWriteAdmission"),
            "{name} is gated: it must take a SpoolWriteAdmission"
        );
    }
    let body = crate::source_scan::prod_fn_text(file, "spool_acquire_ungated");
    assert!(
        !body.contains("SpoolWriteAdmission"),
        "spool_acquire_ungated takes no admission"
    );
}

/// Files whose spool acquisitions are all reads (a GET and a range read):
/// reads and deletes work at level critical, so they never ask the gate.
const READ_FILES: &[&str] = &["src/deltaglider/engine/retrieve.rs"];

/// CLASS GUARD: the response stream of a spool file is made in ONE function
/// of `retrieve.rs` (`stream_spool`), which charges the principal of the
/// request for the live stream. A second place that opens a spool file for a
/// response would let one principal hold the whole budget again. Reads and
/// the router scope stay as the share needs them.
#[test]
fn spool_response_streams_are_made_in_one_charging_function() {
    crate::source_scan::subject::require_defined(
        "spool_response_streams_are_made_in_one_charging_function",
        &["stream_spool", "charge_stream", "principal_spool_scope"],
    );
    let text = crate::source_scan::read("src/deltaglider/engine/retrieve.rs");
    let code = &crate::source_scan::prod_head(&text);
    assert_eq!(
        code.matches("ReaderStream::new").count(),
        1,
        "a spool file is streamed by stream_spool only"
    );
    let body =
        crate::source_scan::prod_fn_text("src/deltaglider/engine/retrieve.rs", "stream_spool");
    assert!(
        body.contains("charge_stream") && body.contains("ReaderStream::new"),
        "stream_spool charges the stream it makes"
    );
    let router = crate::source_scan::read("src/api/s3_router.rs");
    assert!(
        router.contains("principal_spool_scope"),
        "the S3 router runs every request in its principal's spool scope"
    );
}

/// CLASS GUARD: every client verb that STORES bytes asks the store gate (it
/// adds the critical-disk refusal of a filesystem backend to the write
/// gate) on its own path, before its first read or write; a verb that only
/// deletes asks the plain write gate. The admin bulk copy and move admit
/// their destination as a store (`copy_gates`, `move_gates`): the answers of
/// their routes are in `api::write_admission_tests` and
/// `replication_target_only_test::test_admin_bulk_ops_respect_marker`.
#[test]
fn every_storing_verb_asks_the_store_gate_and_no_delete_does() {
    use crate::source_scan::ast::Call;
    let source = |file: &str| {
        crate::source_scan::ast::src()
            .iter()
            .find(|s| s.rel == file)
            .unwrap_or_else(|| panic!("{file} is not a source file"))
    };
    // A verb that stores through the engine (PutObject, CopyObject, Complete,
    // form POST, a copy-job page) needs a Store permit there (`ObjectWriteGuard::gate`);
    // these verbs write relay files before any engine store.
    type Act = fn(&Call) -> bool;
    let verbs: [(&str, &str, Act); 3] = [
        ("src/s3_adapter_s3s/copy.rs", "upload_part_copy", |c| {
            // The first read of the source.
            c.named("head")
        }),
        (
            "src/s3_adapter_s3s/multipart.rs",
            "create_multipart_upload",
            |c| c.named("create"),
        ),
        ("src/s3_adapter_s3s/multipart.rs", "upload_part", |c| {
            c.named("ingest_part_body")
        }),
    ];
    let mut problems = Vec::new();
    for (file, f, act) in verbs {
        problems.extend(source(file).gate_problems(f, "check_client_store_allowed", act));
    }
    for (file, f) in [
        ("src/s3_adapter_s3s/object.rs", "delete_object"),
        ("src/s3_adapter_s3s/object.rs", "delete_objects"),
        ("src/s3_adapter_s3s/bucket.rs", "delete_bucket"),
    ] {
        let src = source(file);
        if src
            .prod
            .calls
            .iter()
            .any(|c| src.fn_name(c.func) == f && c.named("check_client_store_allowed"))
        {
            problems.push(format!(
                "{file} {f} frees space and must not ask the store gate"
            ));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// A rewrite of a passthrough object ABOVE the spool threshold takes a spool
/// file (the re-encrypt job): a new write, refused with a retryable 503 at
/// the spool gate. A small object rewrites in memory and is not asked.
#[tokio::test]
async fn a_large_rewrite_is_refused_at_a_full_spool_disk_and_a_small_one_is_not() {
    let (raw, _fake) = s3_engine().await;
    let dir = tempfile::tempdir().unwrap();
    let engine = raw.with_spool_dir(
        crate::deltaglider::spool::SpoolDir::new(dir.path().join("spool"), 128 * MIB).unwrap(),
    );
    let large = vec![1u8; (engine.spool_threshold() + MIB) as usize];
    engine
        .store(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            "large.jpg",
            &large,
            None,
            HashMap::new(),
        )
        .await
        .unwrap();
    engine
        .store(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            "small.jpg",
            &[2u8; 1024],
            None,
            HashMap::new(),
        )
        .await
        .unwrap();
    let rewrite = |key: &'static str| {
        let engine = &engine;
        async move {
            let read = engine.head("b", key).await.unwrap();
            engine
                .rewrite_object_if_unchanged(
                    crate::maintenance::gate::Admitted::for_test(),
                    "b",
                    key,
                    crate::storage::ObjectVariant::Passthrough,
                    &read,
                    crate::deltaglider::Unconditional::Allowed,
                )
                .await
        }
    };
    set_level(&engine, Level::High);
    let m = refused(rewrite("large.jpg").await);
    assert_eq!(m, crate::disk_watch::UPLOADS_PAUSED_MESSAGE);
    assert!(
        matches!(
            rewrite("small.jpg").await,
            Ok(crate::deltaglider::Rewritten::Done { .. })
        ),
        "a small rewrite needs no spool"
    );
    set_level(&engine, Level::Ok);
    assert!(matches!(
        rewrite("large.jpg").await,
        Ok(crate::deltaglider::Rewritten::Done { .. })
    ));
}

/// An empty multipart upload to a delta-eligible key stores whole when the
/// disk gate refuses the joined spool (as a failed acquire did before).
#[tokio::test]
async fn relayed_delta_parts_refused_by_the_disk_gate_store_whole() {
    let (dir, engine) = engine().await;
    for level in [Level::High, Level::Critical] {
        set_level(&engine, level);
        let key = format!("empty-{}.zip", level.name());
        let lock = engine
            .lock_object_write(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                &key,
                crate::types::WriteOrigin::Client,
            )
            .await;
        let stored = engine
            .store_relayed_parts_delta_with_multipart_etag(
                &lock,
                "b",
                &key,
                &[],
                0,
                None,
                HashMap::new(),
                "\"d41d8cd98f00b204e9800998ecf8427e-0\"".to_string(),
            )
            .await
            .unwrap_or_else(|e| panic!("{level:?}: {e}"));
        drop(lock);
        assert_eq!(stored.metadata.file_size, 0);

        let part = dir.path().join(format!("part-{}", level.name()));
        std::fs::write(&part, b"some bytes").unwrap();
        let parts = [RelayPart::of_file(&part)];
        let key = format!("full-{}.zip", level.name());
        let lock = engine
            .lock_object_write(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                &key,
                crate::types::WriteOrigin::Client,
            )
            .await;
        engine
            .store_relayed_parts_delta_with_multipart_etag(
                &lock,
                "b",
                &key,
                &parts,
                10,
                None,
                HashMap::new(),
                "\"d41d8cd98f00b204e9800998ecf8427e-1\"".to_string(),
            )
            .await
            .unwrap_or_else(|e| panic!("{level:?} non-empty: {e}"));
    }
}

/// One principal's live downloads cannot take the budget of the other
/// principals: past its share (and the rest) a stream is refused at once with
/// a retryable `Overloaded` that names the variable, and a write of another
/// principal still gets its space.
#[tokio::test]
async fn a_download_over_the_principal_share_is_refused_at_once_and_a_write_is_not() {
    use crate::deltaglider::spool::{as_principal, SpoolDir};
    let (raw, _fake) = s3_engine().await;
    let dir = tempfile::tempdir().unwrap();
    let engine = raw.with_spool_dir(
        SpoolDir::new(dir.path().join("spool"), 128 * MIB)
            .unwrap()
            .with_read_share(25),
    );
    // Reads in total are capped at 96 MiB (75 %), a share is 24 and the rest 72.
    // Each file is 30 MiB, above the share: two pass while all streams stay
    // within 72 MiB, the third would make 90.
    let a = engine.spool_acquire_ungated(30 * MIB).await.unwrap();
    let b = engine.spool_acquire_ungated(30 * MIB).await.unwrap();
    let c = engine.spool_acquire_ungated(30 * MIB).await.unwrap();
    let _held = as_principal("mallory", async { engine.spool.charge_stream(&a) })
        .await
        .unwrap();
    let _second = as_principal("mallory", async { engine.spool.charge_stream(&b) })
        .await
        .unwrap();
    let refused = as_principal("mallory", async { engine.spool.charge_stream(&c) }).await;
    let err = refused.err().expect("the third file is over the reach");
    assert_eq!(err.kind(), crate::deltaglider::spool::CONTENDED);
    assert!(
        err.to_string().contains("DGP_SPOOL_READ_SHARE_PERCENT"),
        "{err}"
    );
    // The refusal reaches the client as a retryable Overloaded.
    assert!(matches!(
        super::resources::spool_error(err),
        crate::deltaglider::EngineError::Overloaded(m) if m.to_string().contains("DGP_SPOOL_READ_SHARE_PERCENT")
    ));
    // A write is no stream: it takes the free space.
    let _write = as_principal("dana", engine.spool_acquire_ungated(8 * MIB))
        .await
        .unwrap();
}

/// Issue #200: a kept reference file must not outlive its reference. Every
/// fn of the engine that writes or deletes a reference.bin (through the
/// guard methods of `locking::reference_writes`) also drops the kept file.
#[test]
fn every_reference_write_forgets_the_kept_file() {
    crate::source_scan::subject::require_defined(
        "every_reference_write_forgets_the_kept_file",
        &[
            "ReferenceLockGuard::put_reference",
            "ReferenceLockGuard::put_reference_from_file",
            "ReferenceLockGuard::delete_reference",
            "rewrite_reference_if",
            "forget_reference_files",
        ],
    );
    const WRITES: &[&str] = &[
        "put_reference",
        "put_reference_from_file",
        "delete_reference",
        "rewrite_reference_if",
    ];
    let mut found = 0;
    let mut missing = Vec::new();
    for src in crate::source_scan::ast::src() {
        // The guard methods themselves live in locking.rs.
        if !src.rel.starts_with("src/deltaglider/engine/")
            || src.rel.ends_with("/locking.rs")
            || src.rel.ends_with("_tests.rs")
        {
            continue;
        }
        let mut seen: Vec<String> = Vec::new();
        for call in &src.prod.calls {
            if !WRITES.iter().any(|n| call.named(n)) {
                continue;
            }
            let name = src.fn_name(call.func).to_string();
            if seen.contains(&name) {
                continue;
            }
            seen.push(name.clone());
            found += 1;
            let body = crate::source_scan::prod_fn_text(&src.rel, &name);
            if !body.contains("forget_reference_files(") {
                missing.push(format!("{}::{name}", src.rel));
            }
        }
    }
    assert!(found >= 6, "the scan found only {found} reference writers");
    assert!(
        missing.is_empty(),
        "call forget_reference_files after the reference write in: {missing:?}"
    );
}

/// The io error of a refused admission carries a typed payload: it survives
/// `spool_error` as `Overload::DiskFull`, while a busy budget (the same
/// `CONTENDED` kind) stays `Overload::Busy`. Both are `Overloaded`, so a job
/// defers on either.
#[test]
fn a_disk_refusal_is_typed_and_a_busy_budget_is_not() {
    let full = std::io::Error::new(
        crate::deltaglider::spool::CONTENDED,
        crate::disk_watch::DiskFullRefusal,
    );
    let e = super::resources::spool_error(full);
    assert!(e.is_disk_full(), "{e}");
    assert_eq!(e.to_string().matches('/').count(), 0, "{e}");
    let busy = std::io::Error::new(crate::deltaglider::spool::CONTENDED, "no free budget");
    let e = super::resources::spool_error(busy);
    assert!(!e.is_disk_full(), "{e}");
    assert!(matches!(e, EngineError::Overloaded(Overload::Busy(_))));
}
