// SPDX-License-Identifier: BUSL-1.1

//! Source guards of the engine: key deletes, spool scopes and whole-object reads.

use crate::source_scan::{out_of_line_test_modules, prod_mask, rel as rel_path, root, rust_files};

/// The production files outside the engine with a per-key engine
/// delete (`.delete(` / `.delete_if(` whose receiver, on the line or on
/// the three lines above a chained call, names an engine), and the
/// sites of the files not in `allowed` (`file:line: code`).
fn per_key_engine_deletes(allowed: &[&str]) -> (std::collections::BTreeSet<String>, Vec<String>) {
    let mut files = std::collections::BTreeSet::new();
    let mut offenders = Vec::new();
    for src in crate::source_scan::ast::src() {
        if src.rel.starts_with("src/deltaglider/engine/") {
            continue;
        }
        for line in engine_key_deletes(&src.prod) {
            files.insert(src.rel.clone());
            if !allowed.contains(&src.rel.as_str()) {
                offenders.push(format!("{}:{line}", src.rel));
            }
        }
    }
    (files, offenders)
}

/// Lines of the `.delete(..)` / `.delete_if(..)` calls in `f` whose
/// receiver chain names an engine (any field, variable or method with
/// `engine` in its name), wherever the chain is broken over lines. The
/// old scan looked at the receiver text on the line, or on the three
/// lines above when the call started its line.
fn engine_key_deletes(f: &crate::source_scan::ast::Facts) -> Vec<usize> {
    f.calls
        .iter()
        .filter(|c| c.method && matches!(c.name.as_str(), "delete" | "delete_if"))
        .filter(|c| c.receiver_idents.iter().any(|i| i.contains("engine")))
        .map(|c| c.line)
        .collect()
}

#[test]
fn the_engine_delete_guard_sees_a_long_receiver_chain() {
    use crate::source_scan::ast::parse;
    let n = |t: &str| engine_key_deletes(&parse("f.rs", t).prod).len();
    assert_eq!(n("fn f() { engine.delete(b, k).await; }"), 1);
    assert_eq!(
        n("fn f() { state.engine.load().delete_if(b, k, c).await; }"),
        1
    );
    // The engine is named 6 lines above the call: the 3-line look-back missed it.
    let far = format!(
        "fn f() {{ state\n    .engine{}\n    .delete(b, k); }}",
        "\n    .load()".repeat(6)
    );
    assert_eq!(n(&far), 1, "far receiver");
    assert_eq!(n("fn f() { map.delete(k); cache.delete_if(k, c); }"), 0);
}

/// More than one key goes through `DeltaGliderEngine::delete_batch`: it
/// checks each folder ONCE for a reference.bin to reclaim, runs the
/// folders in parallel and reports each key as it ends. A per-key
/// `delete` / `delete_if` in a loop, or in a helper that a loop calls,
/// lists the folder after every key (one LIST per key, and a cut loop
/// leaves a folder holding its reference.bin alone). So outside the
/// engine a per-key engine delete stands only where a request names
/// one key. (The engine's sweep calls are private to it, so the
/// compiler refuses them elsewhere.)
#[test]
fn deletes_of_many_keys_go_through_delete_batch() {
    // A request that names one key: S3 DeleteObject.
    const SINGLE_KEY: &[&str] = &["src/s3_adapter_s3s/object.rs"];
    let allowed: Vec<&str> = SINGLE_KEY.to_vec();
    let (files, offenders) = per_key_engine_deletes(&allowed);
    assert!(
        offenders.is_empty(),
        "delete more than one key with DeltaGliderEngine::delete_batch, not a \
         per-key delete:\n{}",
        offenders.join("\n")
    );
    let stale: Vec<&&str> = allowed.iter().filter(|f| !files.contains(**f)).collect();
    assert!(
        stale.is_empty(),
        "these files no longer delete per key; remove them from the allow-list: {stale:?}"
    );
    // The scan sees a real site: the single-key S3 DeleteObject.
    let (_, caught) = per_key_engine_deletes(&[]);
    eprintln!("without its allow-list entry:\n{}", caught.join("\n"));
    assert!(
        !caught.is_empty()
            && caught
                .iter()
                .all(|o| o.starts_with("src/s3_adapter_s3s/object.rs:")),
        "{caught:?}"
    );
}

/// A stored body (a spool file, relay parts, a ciphertext temp file)
/// can be any size: the storage and engine code stream it and never
/// read a whole file into memory. A whole-file read that is bounded
/// says why on its line or the line above (`// small: <why>`).
/// `PutBody::into_small_bytes` refuses a file body at run time; this
/// guard keeps the file reads out of the source.
/// Why the raw blob accessors of `engine/raw.rs` still read a whole
/// stored delta or reference into memory.
const RAW_BLOBS_IN_MEMORY: &str = "`open_raw` feeds the re-encrypt job, which rewrites the stored \
     delta and reference from memory; moving it to spool files is a follow-up in \
     docs/plan/streaming-ingest.md";

#[test]
fn stored_bodies_are_never_heap_loaded() {
    // Known unbounded sites, with the reason they stay: (file,
    // offending lines, why). A stale entry fails too.
    const PENDING: &[(&str, usize, &str)] =
        &[("src/deltaglider/engine/raw.rs", 1, RAW_BLOBS_IN_MEMORY)];
    const SCOPE: &[&str] = &[
        "src/storage",
        "src/deltaglider",
        "src/multipart.rs",
        "src/transfer.rs",
    ];
    // Each needle is split so this guard does not match itself.
    let needles = [
        ["fs::", "read("].concat(),
        ["read_to_", "end"].concat(),
        ["read_to_", "string"].concat(),
        ["try_", "collect"].concat(),
        ["try_fold(", "Vec::new()"].concat(),
        [".con", "cat()"].concat(),
    ];
    let test_files = out_of_line_test_modules(&rust_files("src"));
    let mut offenders: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for p in SCOPE {
        let files = if p.ends_with(".rs") {
            vec![root().join(p)]
        } else {
            rust_files(p)
        };
        for file in files {
            if test_files.contains(&file) {
                continue;
            }
            let rel = rel_path(&file);
            let text = std::fs::read_to_string(&file).unwrap();
            let mask = prod_mask(&text);
            let lines: Vec<&str> = text.lines().collect();
            for (i, line) in lines.iter().enumerate() {
                let marked = line.contains("// small:")
                    || i.checked_sub(1)
                        .is_some_and(|p| lines[p].contains("// small:"));
                if !mask[i] || marked || line.trim_start().starts_with("//") {
                    continue;
                }
                if needles.iter().any(|n| line.contains(n.as_str())) {
                    offenders.entry(rel.clone()).or_default().push(format!(
                        "{rel}:{}: {}",
                        i + 1,
                        line.trim()
                    ));
                }
            }
        }
    }
    for (file, count, why) in PENDING {
        let found = offenders.remove(*file).unwrap_or_default();
        assert_eq!(
            found.len(),
            *count,
            "{file} ({why}): the pending whole-body reads changed; update PENDING:\n{}",
            found.join("\n")
        );
    }
    assert!(
        offenders.is_empty(),
        "a stored body is read whole into memory; stream it, or mark a \
         bounded read with `// small: <why>`:\n{}",
        offenders
            .into_values()
            .flatten()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// Every door that can read a large object sets a spool scope (a principal
/// or the background): a read outside every scope is refused. Each source
/// file that calls an engine read API is listed with the file that sets
/// its scope and what it sets; a new caller must be added here.
#[test]
fn every_door_that_reads_large_objects_sets_a_spool_scope() {
    crate::source_scan::subject::require_defined(
        "every_door_that_reads_large_objects_sets_a_spool_scope",
        &[
            "principal_spool_scope",
            "as_principal",
            "as_background",
            "capture_context",
            "DeltaGliderEngine::retrieve",
            "retrieve_stream",
            "retrieve_stream_fresh",
            "retrieve_stream_range",
            "retrieve_range_fresh",
        ],
    );
    const DOORS: &[(&str, &str, &str)] = &[
        (
            "src/s3_adapter_s3s/object.rs",
            "src/api/s3_router.rs",
            "principal_spool_scope",
        ),
        (
            "src/s3_adapter_s3s/copy.rs",
            "src/api/s3_router.rs",
            "principal_spool_scope",
        ),
        (
            "src/api/admin/objects.rs",
            "src/api/admin/auth.rs",
            "spool::as_principal",
        ),
        (
            "src/transfer.rs",
            "src/background.rs",
            "spool::as_background",
        ),
        (
            "src/maintenance/backfill.rs",
            "src/background.rs",
            "spool::as_background",
        ),
    ];
    // Tasks that read and that a handler or a loop spawns: they enter the
    // scope themselves (a spawned task inherits nothing).
    const SPAWNERS: &[(&str, &str)] = &[
        ("src/api/admin/replication.rs", "spool::as_background"),
        ("src/api/admin/lifecycle.rs", "spool::as_background"),
        ("src/maintenance/worker.rs", "spool::as_background"),
        ("src/transfer.rs", "capture_context"),
        ("src/api/admin/objects.rs", "capture_context"),
    ];
    let needles = [
        ".retrieve(",
        ".retrieve_stream(",
        ".retrieve_stream_fresh(",
        ".retrieve_stream_range(",
        ".retrieve_range_fresh(",
    ];
    let files = rust_files("src");
    let test_files = out_of_line_test_modules(&files);
    let mut callers: std::collections::BTreeSet<String> = Default::default();
    for file in files {
        let rel = rel_path(&file);
        if test_files.contains(&file)
            || rel.starts_with("src/deltaglider/engine/")
            || rel.starts_with("src/storage/")
        {
            continue;
        }
        let text = std::fs::read_to_string(&file).unwrap();
        let mask = prod_mask(&text);
        let hit = text.lines().enumerate().any(|(i, line)| {
            mask[i]
                && !line.trim_start().starts_with("//")
                && needles.iter().any(|n| line.contains(n))
        });
        if hit {
            callers.insert(rel);
        }
    }
    let listed: std::collections::BTreeSet<String> =
        DOORS.iter().map(|(f, _, _)| f.to_string()).collect();
    assert_eq!(
        callers, listed,
        "a file reads large objects through the engine: list its scope in DOORS"
    );
    for (file, setter, needle) in DOORS {
        let text = crate::source_scan::read(setter);
        assert!(
            text.contains(needle),
            "{file} reads objects; {setter} must set the scope with {needle}"
        );
    }
    for (file, needle) in SPAWNERS {
        let text = crate::source_scan::read(file);
        assert!(text.contains(needle), "{file} must contain {needle}");
    }
}

/// A whole-object read (`engine.retrieve`, the storage `get_object` /
/// `get_delta` / `get_reference` / `get_passthrough`) holds the whole
/// object in memory. Outside the storage backends, which implement
/// them, each one says why its object is bounded: `// small: <why>`
/// on its line or in the 4 lines above. A large object streams
/// (`retrieve_stream`, `retrieve_stream_range`, `open_object`).
#[test]
fn whole_object_reads_are_marked_small() {
    crate::source_scan::subject::require_defined(
        "whole_object_reads_are_marked_small",
        &[
            "DeltaGliderEngine::retrieve",
            "StorageBackend::get_object",
            "get_delta",
            "get_reference",
            "get_passthrough",
        ],
    );
    // Known unbounded sites, with the reason they stay: (file,
    // offending lines, why). A stale entry fails too.
    const PENDING: &[(&str, usize, &str)] = &[
        ("src/deltaglider/engine/raw.rs", 2, RAW_BLOBS_IN_MEMORY),
        (
            "src/deltaglider/engine/rewrite.rs",
            2,
            "the re-encrypt job reads a stored delta and reference whole \
             (`open_raw`) to rewrite them under the new key; streaming them \
             through spool files is a follow-up in docs/plan/streaming-ingest.md",
        ),
    ];
    // A stream collected into memory. Split so the guard does not
    // match itself.
    let collect = ["try_", "collect"].concat();
    let fold = ["try_fold(", "Vec::new()"].concat();
    let needles = [
        ".retrieve(",
        ".get_object(",
        ".get_delta(",
        ".get_reference(",
        ".get_passthrough(",
        "open_raw(",
        collect.as_str(),
        fold.as_str(),
    ];
    let files = rust_files("src");
    let test_files = out_of_line_test_modules(&files);
    let mut offenders: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for file in files {
        let rel = rel_path(&file);
        if test_files.contains(&file) || rel.starts_with("src/storage/") {
            continue;
        }
        let text = std::fs::read_to_string(&file).unwrap();
        let mask = prod_mask(&text);
        let lines: Vec<&str> = text.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            if !mask[i] || line.trim_start().starts_with("//") {
                continue;
            }
            // The AWS SDK's `client.get_object()` is a request builder.
            let probe = line.replace(".get_object()", "");
            if !needles.iter().any(|n| probe.contains(n)) {
                continue;
            }
            let marked = lines[i.saturating_sub(4)..=i]
                .iter()
                .any(|l| l.contains("// small:"));
            if !marked {
                offenders.entry(rel.clone()).or_default().push(format!(
                    "{rel}:{}: {}",
                    i + 1,
                    line.trim()
                ));
            }
        }
    }
    for (file, count, why) in PENDING {
        let found = offenders.remove(*file).unwrap_or_default();
        assert_eq!(
            found.len(),
            *count,
            "{file} ({why}): the pending whole-object reads changed; update PENDING:\n{}",
            found.join("\n")
        );
    }
    assert!(
        offenders.is_empty(),
        "a whole-object read without a bound; stream the object, or say why it \
         is small with `// small: <why>`:\n{}",
        offenders
            .into_values()
            .flatten()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// One fn of the engine: can code outside the engine call it, the type
/// names in its parameters, and the names it calls.
struct EngineFn {
    at: String,
    name: String,
    exported: bool,
    types: Vec<String>,
    calls: Vec<String>,
}

fn is_test_item(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().segments.last().is_some_and(|s| s.ident == "test")
            || (a.path().is_ident("cfg") && a.parse_args::<syn::Ident>().is_ok_and(|i| i == "test"))
    })
}

#[derive(Default)]
struct Names(Vec<String>);

impl<'a> syn::visit::Visit<'a> for Names {
    fn visit_expr_method_call(&mut self, m: &'a syn::ExprMethodCall) {
        // Only `self.x(..)`: `lost.store(true, ..)` is not the engine's `store`.
        if matches!(&*m.receiver, syn::Expr::Path(p) if p.path.is_ident("self")) {
            self.0.push(m.method.to_string());
        }
        syn::visit::visit_expr_method_call(self, m);
    }
    fn visit_expr_call(&mut self, c: &'a syn::ExprCall) {
        if let syn::Expr::Path(p) = &*c.func {
            let segs = &p.path.segments;
            if segs.len() == 1 || (segs.len() == 2 && segs[0].ident == "Self") {
                self.0.push(segs.last().unwrap().ident.to_string());
            }
        }
        syn::visit::visit_expr_call(self, c);
    }
}

#[derive(Default)]
struct TypeNames(Vec<String>);

impl<'a> syn::visit::Visit<'a> for TypeNames {
    fn visit_path_segment(&mut self, s: &'a syn::PathSegment) {
        self.0.push(s.ident.to_string());
        syn::visit::visit_path_segment(self, s);
    }
}

struct FnCollector<'r> {
    rel: &'r str,
    out: Vec<EngineFn>,
}

impl FnCollector<'_> {
    fn record(&mut self, vis: &syn::Visibility, sig: &syn::Signature, body: &syn::Block) {
        use syn::visit::Visit;
        let exported = match vis {
            syn::Visibility::Public(_) => true,
            syn::Visibility::Restricted(r) => r.path.is_ident("crate"),
            syn::Visibility::Inherited => false,
        };
        let mut types = TypeNames::default();
        for input in &sig.inputs {
            if let syn::FnArg::Typed(t) = input {
                types.visit_type(&t.ty);
            }
        }
        let mut calls = Names::default();
        calls.visit_block(body);
        self.out.push(EngineFn {
            at: format!("{}:{}", self.rel, sig.ident.span().start().line),
            name: sig.ident.to_string(),
            exported,
            types: types.0,
            calls: calls.0,
        });
    }
}

impl<'a> syn::visit::Visit<'a> for FnCollector<'_> {
    fn visit_item_mod(&mut self, m: &'a syn::ItemMod) {
        if !is_test_item(&m.attrs) {
            syn::visit::visit_item_mod(self, m);
        }
    }
    fn visit_item_fn(&mut self, f: &'a syn::ItemFn) {
        if !is_test_item(&f.attrs) {
            self.record(&f.vis, &f.sig, &f.block);
        }
    }
    fn visit_item_impl(&mut self, i: &'a syn::ItemImpl) {
        if !is_test_item(&i.attrs) {
            syn::visit::visit_item_impl(self, i);
        }
    }
    fn visit_impl_item_fn(&mut self, f: &'a syn::ImplItemFn) {
        if !is_test_item(&f.attrs) {
            self.record(&f.vis, &f.sig, &f.block);
        }
    }
}

fn engine_fns(rel: &str, text: &str) -> Vec<EngineFn> {
    use syn::visit::Visit;
    let file = syn::parse_file(text).unwrap_or_else(|e| panic!("{rel}: {e}"));
    let mut c = FnCollector {
        rel,
        out: Vec::new(),
    };
    c.visit_file(&file);
    c.out
}

/// The parameter types that carry an admission: the permit itself, or the
/// object write lock / gated key that only an admitted lock makes.
const WRITE_PROOFS: [&str; 3] = ["Admitted", "ObjectWriteGuard", "GatedKey"];

/// Engine fns that code outside the engine can call, that reach the
/// object write lock (`lock_admitted`, directly or through other engine
/// fns), and that take no write proof; plus `lock_admitted` itself when
/// exported.
fn unproven_engine_writes(fns: &[EngineFn]) -> Vec<String> {
    let mut writers: std::collections::BTreeSet<&str> = ["lock_admitted"].into();
    loop {
        let before = writers.len();
        for f in fns {
            if f.calls.iter().any(|c| writers.contains(c.as_str())) {
                writers.insert(&f.name);
            }
        }
        if writers.len() == before {
            break;
        }
    }
    fns.iter()
        .filter(|f| f.exported && writers.contains(f.name.as_str()))
        .filter(|f| {
            f.name == "lock_admitted" || !f.types.iter().any(|t| WRITE_PROOFS.contains(&t.as_str()))
        })
        .map(|f| format!("{} {}", f.at, f.name))
        .collect()
}

/// Compile-time admission (P5b): every engine fn that code outside the
/// engine calls to write or delete an object takes an `Admitted` (or the
/// `ObjectWriteGuard`/`GatedKey` an admitted lock makes), so a write
/// that was not admitted does not compile; `lock_admitted` stays inside
/// the engine. `Admitted` itself has one constructor
/// (`guards::auth::admitted_has_one_constructor`).
#[test]
fn every_engine_write_takes_an_admission() {
    crate::source_scan::subject::require_defined(
        "every_engine_write_takes_an_admission",
        &[
            "gate::Admitted",
            "DeltaGliderEngine::store",
            "store_conditional",
            "lock_object_write",
            "DeltaGliderEngine::delete",
            "delete_batch",
            "DeltaGliderEngine::delete_bucket",
            "rewrite_object_if_unchanged",
            "rewrite_reference_if_unchanged",
        ],
    );
    let mut fns = Vec::new();
    for (rel, text) in crate::source_scan::prod_sources("src/deltaglider/engine") {
        fns.extend(engine_fns(&rel, &text));
    }
    let offenders = unproven_engine_writes(&fns);
    assert!(
        offenders.is_empty(),
        "engine writes callable without an admission: {offenders:?}"
    );
    // The scan sees the entry points it is about (not vacuous).
    let proven: Vec<&str> = fns
        .iter()
        .filter(|f| f.exported && f.types.iter().any(|t| t == "Admitted"))
        .map(|f| f.name.as_str())
        .collect();
    for name in [
        "store",
        "store_conditional",
        "lock_object_write",
        "delete",
        "delete_batch",
        "delete_bucket",
        "rewrite_object_if_unchanged",
        "rewrite_reference_if_unchanged",
    ] {
        assert!(proven.contains(&name), "the scan missed {name}: {proven:?}");
    }
}

#[test]
fn the_engine_write_guard_sees_an_unadmitted_write() {
    let text = "impl E {\n\
        pub(super) async fn lock_admitted(&self) {}\n\
        async fn inner(&self) { self.lock_admitted().await }\n\
        pub async fn bare(&self, b: &str) { self.inner().await }\n\
        pub async fn ok(&self, a: &Admitted, b: &str) { self.inner().await }\n\
        pub(crate) fn guarded(&self, g: &ObjectWriteGuard) { self.inner() }\n\
        pub(super) async fn local(&self) { self.inner().await }\n\
        #[cfg(test)] pub async fn for_tests(&self) { self.inner().await }\n\
        }\n\
        pub fn reads(e: &E) { e.len() }\n";
    let caught = unproven_engine_writes(&engine_fns("x.rs", text));
    assert_eq!(caught, ["x.rs:4 bare"]);
    let exported = "impl E { pub async fn lock_admitted(&self, a: &Admitted) {} }";
    assert_eq!(
        unproven_engine_writes(&engine_fns("y.rs", exported)),
        ["y.rs:1 lock_admitted"]
    );
}

/// A task that a request spawns takes the request's clock with it
/// (`spool::capture_context`), or its function says why it has no use for
/// it: a pause inside a spawned task stops nothing without the handle.
#[test]
fn spawned_request_tasks_carry_the_request_clock() {
    // `(file, fn, reason)`: spawns that start no phase of a request.
    const JOB: &str = "an admin job or a background update that runs after the request ends";
    const UPKEEP: &str = "cleanup or upkeep that outlives its request by design";
    const THREADS: &str = "an OS thread of a blocking pump, not a task of the request";
    const NO_CLOCK: &[(&str, &str, &str)] = &[
        ("src/api/admin/bucket_scan.rs", "request_quota_scan", JOB),
        ("src/api/admin/config/write.rs", "reconcile_job_rules", JOB),
        ("src/api/admin/lifecycle.rs", "run_now", JOB),
        ("src/api/admin/mod.rs", "trigger_config_sync", JOB),
        ("src/api/admin/replication.rs", "run_now", JOB),
        ("src/deltaglider/codec.rs", "*", THREADS),
        ("src/storage/filesystem/write.rs", "fsync_paths", THREADS),
        (
            "src/deltaglider/engine/locking.rs",
            "push_key",
            "the lock heartbeat",
        ),
        ("src/deltaglider/engine/locking.rs", "drop", UPKEEP),
        ("src/deltaglider/range_spool.rs", "drop_when_free", UPKEEP),
        ("src/deltaglider/range_spool.rs", "schedule_expiry", UPKEEP),
        (
            "src/deltaglider/stall_guard.rs",
            "new",
            "the stall watchdog of a body",
        ),
        (
            "src/storage/encrypting/encrypts_record.rs",
            "note_at",
            UPKEEP,
        ),
        (
            "src/storage/encrypting/encrypts_record.rs",
            "forget",
            UPKEEP,
        ),
        ("src/storage/encrypting/token_heal.rs", "queue", UPKEEP),
        (
            "src/storage/facts_cleanup.rs",
            "start_with_capacity",
            UPKEEP,
        ),
        ("src/storage/mpu_guard.rs", "drop", UPKEEP),
        (
            "src/storage/mpu_guard.rs",
            "answered",
            "a CreateMultipartUpload that ends whole so its answer is aborted: no phase of a request",
        ),
        ("src/storage/routing.rs", "refresh_in_background", UPKEEP),
        ("src/storage/s3/heal.rs", "queue", UPKEEP),
    ];
    let in_scope = |rel: &str| {
        rel == "src/transfer.rs"
            || [
                "src/deltaglider/",
                "src/storage/",
                "src/api/",
                "src/s3_adapter_s3s/",
            ]
            .iter()
            .any(|p| rel.starts_with(p))
    };
    let spawn =
        |name: &str| name == "spawn" || name.ends_with("::spawn") || name.ends_with(".spawn");
    let mut offenders = Vec::new();
    let mut seen = 0;
    for src in crate::source_scan::ast::src()
        .iter()
        .filter(|s| in_scope(&s.rel))
    {
        for c in src.prod.calls.iter().filter(|c| spawn(&c.name)) {
            seen += 1;
            // `CommitTracker::spawn` captures the context itself (its own fn is checked here).
            if c.receiver_idents.iter().any(|r| r == "commit_tracker") {
                continue;
            }
            let func = src.fn_name(c.func);
            let carries = src
                .prod
                .calls
                .iter()
                .any(|d| d.func == c.func && d.name.ends_with("capture_context"));
            let listed = NO_CLOCK
                .iter()
                .any(|(f, n, _)| *f == src.rel && (*n == func || *n == "*"));
            if !carries && !listed {
                offenders.push(format!("{}:{} {} in {func}", src.rel, c.line, c.name));
            }
        }
    }
    assert!(seen >= 1, "the guard sees no spawn: it is blind");
    assert!(
        offenders.is_empty(),
        "spawns that lose the request clock:\n{}",
        offenders.join("\n")
    );
}

/// The backend writes that make an object (a store's commit).
const COMMIT_WRITES: [&str; 6] = [
    "put_passthrough",
    "put_passthrough_file",
    "put_passthrough_parts",
    "put_delta",
    "put_reference",
    "put_reference_from_file",
];

/// Problems of the commit points of the store pipeline: a fn of
/// `engine/store.rs` that sends a [`COMMIT_WRITES`] request must call
/// `begin_commit` first, outside a closure. A Complete runs in a task that a
/// dropped request stops only before that call (`cancellable_until_commit`);
/// a write that skips it can land after the task stopped and its locks ended.
/// `exempt` names a fn with the reason (it holds no object write).
fn commit_points_without_begin_commit(
    src: &crate::source_scan::ast::Source,
    exempt: &[&str],
) -> Vec<String> {
    let mut fns: Vec<&str> = src
        .prod
        .calls
        .iter()
        .filter(|c| COMMIT_WRITES.iter().any(|w| c.named(w)))
        .map(|c| src.fn_name(c.func))
        .collect();
    fns.sort_unstable();
    fns.dedup();
    fns.into_iter()
        .filter(|f| !exempt.contains(f))
        .flat_map(|f| {
            src.gate_problems(f, "begin_commit", |c| {
                COMMIT_WRITES.iter().any(|w| c.named(w))
            })
        })
        .collect()
}

#[test]
fn every_commit_point_of_the_store_begins_its_commit() {
    // The heal job awaits its write to the end: no client waits, no store is cut.
    const EXEMPT: [&str; 1] = ["heal_reference_metadata"];
    let src = crate::source_scan::ast::src()
        .iter()
        .find(|s| s.rel == "src/deltaglider/engine/store.rs")
        .expect("store.rs is scanned");
    let found = commit_points_without_begin_commit(src, &EXEMPT);
    assert!(found.is_empty(), "{found:#?}");
    let fixture = crate::source_scan::ast::parse(
        "src/x.rs",
        "async fn ok(l: &L, s: &S) { l.begin_commit(); s.put_delta(1).await; } \
         async fn late(l: &L, s: &S) { s.put_delta(1).await; l.begin_commit(); } \
         async fn closure(l: &L, s: &S) { let f = || l.begin_commit(); s.put_reference(1).await; } \
         async fn absent(s: &S) { s.put_passthrough_parts(1).await; } \
         async fn branch(l: &L, s: &S, f: &str) { if f.is_empty() { l.begin_commit(); } s.put_delta(1).await; } \
         async fn unawaited(l: &L, s: &S) { let _g = async { l.begin_commit(); }; s.put_delta(1).await; } \
         async fn arm(l: &L, s: &S, o: Option<u8>) { match o { Some(_) => l.begin_commit(), None => {} } s.put_delta(1).await; } \
         async fn short_circuit(l: &L, s: &S, f: bool) { let _ = f && l.begin_commit(); s.put_delta(1).await; } \
         async fn macro_gate(l: &L, s: &S) { tokio::select! { _ = l.begin_commit() => {} } s.put_delta(1).await; } \
         async fn macro_both(l: &L, s: &S) { tokio::select! { _ = { l.begin_commit(); s.put_delta(1) } => {} } } \
         async fn inside(l: &L, s: &S, f: bool) { l.begin_commit(); if f { s.put_delta(1).await; } } \
         async fn together(l: &L, s: &S, f: bool) { if f { l.begin_commit(); s.put_delta(1).await; } } \
         async fn reads(s: &S) { s.get(1).await; }",
    );
    let caught = commit_points_without_begin_commit(&fixture, &[]);
    assert_eq!(caught.len(), 8, "{caught:#?}");
    for bad in ["branch", "unawaited", "arm", "short_circuit", "macro_gate"] {
        assert!(
            caught
                .iter()
                .any(|c| c.contains(&format!(": {bad} acts")) || c.contains(&format!("::{bad} "))),
            "{bad}: {caught:#?}"
        );
    }
    for good in ["inside", "together", "macro_both"] {
        assert!(
            !caught.iter().any(|c| c.contains(&format!(": {good} acts"))),
            "{good}: {caught:#?}"
        );
    }
    assert!(caught.iter().any(|c| c.contains("late")), "{caught:#?}");
    assert!(caught.iter().any(|c| c.contains("closure")), "{caught:#?}");
    assert!(caught.iter().any(|c| c.contains("absent")), "{caught:#?}");
}

/// A commit count of a client request keeps a share of the request's slots:
/// the one place that builds one outside `request_counted` also calls `holding`.
#[test]
fn a_client_commit_count_holds_the_slots_of_its_request() {
    let mut seen = 0;
    let mut offenders = Vec::new();
    for src in crate::source_scan::ast::src() {
        for c in src.prod.calls.iter().filter(|c| c.named("of_body_write")) {
            seen += 1;
            let holds = src
                .prod
                .calls
                .iter()
                .any(|h| h.func == c.func && h.named("holding"));
            if !holds {
                offenders.push(format!("{}:{}", src.rel, c.line));
            }
        }
    }
    assert!(
        seen >= 1,
        "the scan saw no client commit count: it is blind"
    );
    assert!(
        offenders.is_empty(),
        "no `.holding(extensions)`: {offenders:?}"
    );
}

/// A shutdown waits for every commit task whose client left: the two helpers
/// that spawn one do it through the commit tracker, never `tokio::spawn`.
#[test]
fn commit_tasks_are_spawned_through_the_commit_tracker() {
    let src = crate::source_scan::ast::src()
        .iter()
        .find(|s| s.rel == "src/transfer.rs")
        .expect("transfer.rs is scanned");
    for helper in ["detached_commit", "cancellable_until_commit"] {
        let calls: Vec<_> = src
            .prod
            .calls
            .iter()
            .filter(|c| src.fn_name(c.func) == helper)
            .collect();
        assert!(
            calls.iter().any(|c| c.named("commit_tracker")),
            "{helper} does not use the commit tracker"
        );
        assert!(
            !calls
                .iter()
                .any(|c| !c.method && c.segs.len() > 1 && c.name == "tokio::spawn"),
            "{helper} spawns a task the shutdown cannot wait for"
        );
    }
}

/// A server-side transfer reads before it takes its lock: the slot that
/// starts one is made only at its entry points, the fast path names each
/// lock call once (inside `with_transfer_lock`), and the re-encrypt rewrite
/// is the one whole-blob body in memory.
#[test]
fn fast_path_transfers_take_their_lock_after_their_reads() {
    let srcs = crate::source_scan::prod_sources("src");
    let count = |needle: &str| -> Vec<(String, usize)> {
        srcs.iter()
            .map(|(r, t)| {
                (
                    r.clone(),
                    crate::source_scan::prod_text(t).matches(needle).count(),
                )
            })
            .filter(|(_, n)| *n > 0)
            .collect()
    };
    let at = |file: &str, n: usize| vec![(file.to_string(), n)];
    let slots = count("TransferSlot::new(");
    assert_eq!(
        slots,
        [
            ("src/transfer/fast_path.rs".to_string(), 1),
            ("src/transfer.rs".to_string(), 2),
        ],
        "a transfer starts only at copy_attempt, client_delta_copy (and heal_in_place)"
    );
    let fast = "src/transfer/fast_path.rs";
    let calls = |needle: &str| {
        count(needle)
            .into_iter()
            .filter(|(f, _)| f == fast)
            .collect::<Vec<_>>()
    };
    assert_eq!(calls(".lock_object_write("), at(fast, 1));
    assert_eq!(calls(".lock_and_check("), at(fast, 1));
    assert_eq!(
        count("SmallBody::whole_blob_for_rewrite("),
        at("src/deltaglider/engine/rewrite.rs", 2),
        "a whole stored blob in memory: only the re-encrypt rewrite (a follow-up)"
    );
    assert_eq!(
        count("SmallBody::for_backend_test("),
        vec![],
        "an unbounded body is for integration tests only"
    );
}
