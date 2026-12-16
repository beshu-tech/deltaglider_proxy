// SPDX-License-Identifier: BUSL-1.1

//! Source guards of the storage backends and the sealed format.

/// #120: production code names the `dg-sealed` key only where a sealed
/// object is handled: the encrypting wrapper (which seals and opens),
/// the key's definition, and the inner-backend code that must recognise
/// a sealed shape so that it never derives clear facts from it. A new
/// file here is a place where the seal could leave the wrapper.
#[test]
fn the_seal_key_is_named_only_where_a_sealed_shape_is_handled() {
    const ALLOWED: &[&str] = &[
        "src/types.rs",
        "src/storage/encrypting/seal.rs",
        "src/storage/encrypting/mod.rs",
        "src/storage/encrypting/v2.rs",
        "src/storage/list_size_cache.rs",
        "src/storage/traits.rs",
        "src/storage/s3/metadata.rs",
        "src/storage/s3/heal.rs",
    ];
    // Any spelling: the string, or the constant under any path or
    // alias (`mk::SEALED`, `use ...meta_keys::{SEALED}`, `SEALED_KEY`).
    fn names_the_seal(code: &str) -> bool {
        code.contains("dg-sealed")
            || code
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .any(|token| token == "SEALED" || token == "SEALED_KEY")
    }
    for (line, names) in [
        ("let k = mk::SEALED;", true),
        ("use crate::types::meta_keys::{SEALED, TOOL};", true),
        ("m.get(seal::SEALED_KEY)", true),
        ("\"x-amz-meta-dg-sealed\"", true),
        ("SEAL_IDENTITY_PREFIX", false),
        ("UNSEALED_COUNT", false),
    ] {
        assert_eq!(names_the_seal(line), names, "{line}");
    }
    let mut bad = Vec::new();
    for (file, text) in crate::source_scan::prod_sources("src") {
        if ALLOWED.contains(&file.as_str()) {
            continue;
        }
        for (n, line) in crate::source_scan::prod_lines(&text) {
            let code = line.split("//").next().unwrap_or("");
            if names_the_seal(code) {
                bad.push(format!("{file}:{n}"));
            }
        }
    }
    assert!(bad.is_empty(), "the seal key outside its places: {bad:?}");
}

/// NEW-07: a key is a delta baseline only when its last segment IS
/// `reference.bin` (`types::is_reference_key`). A text match on the
/// whole key (`ends_with`, `contains`) also takes `api-reference.bin`:
/// `s3 sync --delete` deleted such client files.
#[test]
fn reference_keys_are_matched_by_the_one_rule() {
    let mut bad = Vec::new();
    for src in crate::source_scan::ast::src() {
        for (n, what) in reference_text_matches(&src.prod) {
            bad.push(format!("{}:{n}: {what}", src.rel));
        }
    }
    assert!(bad.is_empty(), "use types::is_reference_key: {bad:?}");
    assert!(crate::types::is_reference_key("releases/v1/reference.bin"));
    assert!(crate::types::is_reference_key("reference.bin"));
    assert!(!crate::types::is_reference_key("docs/api-reference.bin"));
    assert!(!crate::types::is_reference_key("reference.bin/x"));
}

/// Does `lit` name `reference.bin` without a `/` right before it? The
/// segment-anchored `"/reference.bin"` is a correct test of the last
/// segment; a bare `"reference.bin"` suffix also takes `api-reference.bin`.
fn unanchored_reference(lit: &str) -> bool {
    lit.match_indices("reference.bin")
        .any(|(i, _)| !lit[..i].ends_with('/'))
}

/// `(line, what)` of every text test of a key against `reference.bin`:
/// a text method (`ends_with`, `contains`, `strip_suffix`, `rsplit`, ...)
/// with a literal that names it, however the call is laid out, and a `==`
/// against `.to_string()` / `.as_str()` text of it. The old scan wanted
/// `ends_with("reference.bin` or `contains("reference.bin` on one line.
fn reference_text_matches(f: &crate::source_scan::ast::Facts) -> Vec<(usize, String)> {
    let mut out: Vec<(usize, String)> = f
        .calls
        .iter()
        .filter(|c| c.method && crate::source_scan::ast::TEXT_METHODS.contains(&c.name.as_str()))
        .filter(|c| c.arg_strings.iter().any(|l| unanchored_reference(l)))
        .map(|c| (c.line, format!(".{}(\"..reference.bin..\")", c.name)))
        .collect();
    out.extend(
        f.cmps
            .iter()
            .filter(|c| {
                [&c.lhs, &c.rhs]
                    .iter()
                    .any(|side| side.strings.iter().any(|l| unanchored_reference(l)))
                    && [&c.lhs, &c.rhs].iter().any(|side| {
                        side.method
                            .as_deref()
                            .is_some_and(|m| matches!(m, "to_string" | "as_str" | "as_ref"))
                    })
            })
            .map(|c| (c.line, "key == \"..reference.bin\"".to_string())),
    );
    // A bare file name against the whole literal (`name == "reference.bin"`)
    // is a second copy of the rule too: it is `types::REFERENCE_FILE_NAME`
    // (the listing hides baselines through the one rule, and the S3 and
    // filesystem listings must agree: `s3_and_the_filesystem_list_the_same_keys`).
    out.extend(
        f.cmps
            .iter()
            .filter(|c| {
                [&c.lhs, &c.rhs]
                    .iter()
                    .any(|side| side.strings.iter().any(|l| l == "reference.bin"))
            })
            .map(|c| (c.line, "name == \"reference.bin\"".to_string())),
    );
    out.sort();
    out.dedup();
    out
}

#[test]
fn the_reference_key_guard_sees_split_and_other_text_methods() {
    use crate::source_scan::ast::parse;
    let n = |t: &str| reference_text_matches(&parse("f.rs", t).prod).len();
    assert_eq!(n("fn f() { k.ends_with(\"reference.bin\"); }"), 1);
    assert_eq!(n("fn f() { k.contains(\"x-reference.bin\"); }"), 1);
    assert_eq!(
        n("fn f() { k.ends_with(\"/reference.bin\"); }"),
        0,
        "anchored"
    );
    assert_eq!(
        n("fn f() { k.contains(\"/.dg/reference.bin\"); }"),
        0,
        "anchored"
    );
    // Bypasses of the one-line scan.
    assert_eq!(
        n("fn f() { k\n    .ends_with(\n        \"reference.bin\",\n    ); }"),
        1,
        "split"
    );
    assert_eq!(
        n("fn f() { k.strip_suffix(\"reference.bin\"); }"),
        1,
        "strip_suffix"
    );
    assert_eq!(
        n("fn f() { if k.as_str() == \"x-reference.bin\" {} }"),
        1,
        "=="
    );
    assert_eq!(n("fn f() { crate::types::is_reference_key(k); }"), 0);
    assert_eq!(n("fn f() { // k.ends_with(\"reference.bin\")\n }"), 0);
}

/// #120: the v1 at-rest formats have no reader and no writer. Their
/// names may appear only as the stored marker (`seal::DISK_MARKER`).
#[test]
fn no_v1_encryption_format_remains() {
    let mut bad = Vec::new();
    for (file, text) in crate::source_scan::prod_sources("src") {
        for (n, line) in crate::source_scan::prod_lines(&text) {
            let code = line.split("//").next().unwrap_or("");
            let v1 = [
                "aes-256-gcm-v1",
                "DGE1",
                "encrypt_chunk",
                "ChunkFramer",
                "CHUNK_MARKER_VALUE",
            ]
            .iter()
            .any(|k| code.contains(k));
            let marker = code.contains("aes-256-gcm-chunked-v1")
                && !(file == "src/storage/encrypting/seal.rs" && code.contains("DISK_MARKER"));
            if v1 || marker {
                bad.push(format!("{file}:{n}: {}", line.trim()));
            }
        }
    }
    assert!(bad.is_empty(), "v1 encryption code: {bad:?}");
}

/// #130: the encrypting wrapper hands out PRESENTED metadata only (the
/// opened seal, and with `opaque_etag` the stored ETag). A read that builds
/// its answer from the stored metadata (`raw`, or the inner read's own
/// `read.metadata`) shows the hashes that a bucket with `opaque_etag` hides.
#[test]
fn the_wrapper_answers_no_read_with_raw_metadata() {
    fn raw_answers(text: &str) -> Vec<(usize, String)> {
        crate::source_scan::prod_lines(text)
            .into_iter()
            .filter(|(_, line)| {
                let code = line.split("//").next().unwrap_or("").replace(' ', "");
                code.contains("metadata:raw") || code.contains("metadata:read.metadata")
            })
            .map(|(n, l)| (n, l.trim().to_string()))
            .collect()
    }
    let text = crate::source_scan::read("src/storage/encrypting/mod.rs");
    let bad = raw_answers(&text);
    assert!(bad.is_empty(), "a read answers with raw metadata: {bad:?}");
    let probe = "fn f() {\n  let r = RangeRead { metadata: raw.clone(), ..read };\n}\n";
    assert_eq!(raw_answers(probe).len(), 1);
}

/// Every object HEAD the server sends is counted in
/// `deltaglider_backend_head_requests_total`, so the counter can prove
/// that a path (a client LIST, the folder-size scan) sends none.
#[test]
fn every_server_head_request_is_counted() {
    let offenders = crate::source_scan::ast::outside(&[], |src| {
        uncounted_heads(src)
            .into_iter()
            .map(|n| n.to_string())
            .collect()
    });
    assert!(
        offenders.is_empty(),
        "increment BACKEND_HEAD_REQUESTS right before each head_object():\n{}",
        offenders.join("\n")
    );
}

/// Lines of the `.head_object()` calls of `src` with no
/// `BACKEND_HEAD_REQUESTS.inc()` in the SAME fn, 0-8 lines above. (The
/// old scan took any `inc()` text 8 lines above, even one in the fn
/// that ends there.)
fn uncounted_heads(src: &crate::source_scan::ast::Source) -> Vec<usize> {
    let f = &src.prod;
    f.calls
        .iter()
        .filter(|c| c.method && c.name == "head_object" && c.argc == 0)
        .filter(|h| {
            !f.calls.iter().any(|i| {
                i.method
                    && i.name == "inc"
                    && i.root_ident.as_deref() == Some("BACKEND_HEAD_REQUESTS")
                    && i.func == h.func
                    && i.line <= h.line
                    && h.line - i.line <= 8
            })
        })
        .map(|h| h.line)
        .collect()
}

#[test]
fn the_head_counter_guard_needs_the_increment_in_the_same_fn() {
    use crate::source_scan::ast::parse;
    let n = |t: &str| uncounted_heads(&parse("f.rs", t)).len();
    assert_eq!(
        n("fn a() { BACKEND_HEAD_REQUESTS.inc(); c.head_object().send(); }"),
        0
    );
    // An increment in the fn above (within 8 lines) counted for this one.
    assert_eq!(
        n("fn a() { BACKEND_HEAD_REQUESTS.inc(); }\nfn b() { c.head_object().send(); }"),
        1
    );
    // An increment that is more than 8 lines up.
    let far = format!(
        "fn a() {{ BACKEND_HEAD_REQUESTS.inc();{}c.head_object(); }}",
        "\n".repeat(10)
    );
    assert_eq!(n(&far), 1);
    // A commented increment.
    assert_eq!(
        n("fn a() { // BACKEND_HEAD_REQUESTS.inc()\n c.head_object(); }"),
        1
    );
}

/// Every GET body of the S3 backend is read through
/// `S3Backend::body_stream` (`src/storage/s3/body.rs`), which resumes a
/// body that breaks off. A body read anywhere else fails the whole
/// request when the backend stalls once (#102). The `.body` field of a
/// response is the sign; `.body(..)` is the request builder of a PUT.
#[test]
fn every_s3_get_body_is_read_through_the_resuming_stream() {
    // body.rs IS the resuming stream. The coordination plane (leases,
    // locks, the config DB sync, the CAS probes) has its own client
    // and reads small blobs, where a broken read fails the attempt
    // on purpose.
    let allowed = [
        "src/storage/s3/body.rs",
        "src/storage/fake_s3.rs",
        "src/coordination/",
        "src/config_db_sync.rs",
    ];
    let offenders = crate::source_scan::ast::outside(&allowed, |src| {
        sdk_body_reads(src)
            .into_iter()
            .map(|n| n.to_string())
            .collect()
    });
    assert!(
        offenders.is_empty(),
        "read a GET response body with S3Backend::body_stream or collect_body:\n{}",
        offenders.join("\n")
    );
}

/// The resuming stream is also THE rate rule of a backend body: the one
/// function that builds it wraps it in `PacedBody`, and builds no other
/// stream of a GET body. The SDK read timeout covers the headers only, and
/// its stalled-stream floor is 1 B/s.
#[test]
fn every_backend_get_body_is_under_the_rate_rule() {
    let sources = crate::source_scan::ast::src();
    let body = sources
        .iter()
        .find(|s| s.rel == "src/storage/s3/body.rs")
        .expect("body.rs");
    let in_fn = |name: &str, call: &str| {
        body.prod
            .calls
            .iter()
            .filter(|c| c.name.ends_with(call))
            .filter(|c| body.fn_name(c.func) == name)
            .count()
    };
    assert_eq!(in_fn("body_stream_of", "PacedBody::new"), 1);
    let unfolds = body
        .prod
        .calls
        .iter()
        .filter(|c| c.name.ends_with("stream::unfold"))
        .count();
    assert_eq!(
        unfolds,
        in_fn("body_stream_of", "stream::unfold"),
        "a GET body stream is built outside `body_stream_of`, where the rate rule wraps it"
    );
    assert_eq!(unfolds, 1, "the guard is blind to the resuming stream");
}

/// Lines where `src` reads the `body` of an S3 SDK response: a `.body`
/// field read or a `GetObjectOutput { body, .. }` pattern. In scope: every
/// file under `src/storage/` and every file that names `aws_sdk_s3`
/// (the old scan listed only `src/storage`, so a new file elsewhere that
/// used the SDK escaped). `.body(..)` is the request builder of a PUT: a
/// call, not a field.
fn sdk_body_reads(src: &crate::source_scan::ast::Source) -> Vec<usize> {
    if !(src.rel.starts_with("src/storage/") || src.prod.mentions("aws_sdk_s3")) {
        return Vec::new();
    }
    let f = &src.prod;
    let mut out: Vec<usize> = f
        .fields
        .iter()
        .filter(|x| x.name == "body")
        .map(|x| x.line)
        .collect();
    out.extend(
        f.pat_fields
            .iter()
            .filter(|p| p.field == "body" && p.path_last.ends_with("Output"))
            .map(|p| p.line),
    );
    out.sort();
    out
}

#[test]
fn the_s3_body_guard_sees_a_destructuring_and_a_file_outside_storage() {
    use crate::source_scan::ast::parse;
    let n = |rel: &str, t: &str| sdk_body_reads(&parse(rel, t)).len();
    assert_eq!(n("src/storage/x.rs", "fn f(o: O) { let b = o.body; }"), 1);
    // A request builder, a method of the same name: not a read.
    assert_eq!(
        n("src/storage/x.rs", "fn f() { b.body(x); o.body_len(); }"),
        0
    );
    // The destructuring form: no `.body` text anywhere.
    assert_eq!(
        n(
            "src/storage/x.rs",
            "fn f(o: O) { let GetObjectOutput { body, .. } = o; }"
        ),
        1
    );
    // A file outside `src/storage` that uses the SDK is in scope; one
    // that does not is not (axum and s3s have bodies of their own).
    let sdk = "use aws_sdk_s3::Client;\nfn f(o: O) { let b = o.body; }";
    assert_eq!(n("src/api/new.rs", sdk), 1);
    assert_eq!(n("src/api/new.rs", "fn f(o: O) { let b = o.body; }"), 0);
}

/// Conversion marker P1: `FileMetadata::stored_last_modified` is the
/// BACKEND's own time of the stored object (S3 `Last-Modified`, file
/// mtime). A read rule trusts it to tell history from a plant, so only
/// the backends' read paths set it, and the constructors start it at
/// `None`. A new assignment elsewhere (a write path, a test fixture, a
/// wrapper) could hand the rule a time that no backend reported. The
/// same holds for `FileMetadata::backend_version` (N1): a conditional
/// rewrite names it, so a version that no backend read could let the
/// re-encrypt job overwrite a client's write.
#[test]
fn stored_last_modified_comes_from_the_backend() {
    for field in [
        ["stored_last", "_modified"].concat(),
        ["backend", "_version"].concat(),
    ] {
        only_backend_reads_set(&field);
    }
}

fn only_backend_reads_set(field: &str) {
    const ALLOWED: &[&str] = &[
        "src/types.rs",
        "src/storage/s3/metadata.rs",
        "src/storage/s3/listing.rs",
        "src/storage/filesystem/mod.rs",
    ];
    let mut bad = Vec::new();
    for src in crate::source_scan::ast::src()
        .iter()
        .chain(crate::source_scan::ast::tests())
    {
        if ALLOWED.contains(&src.rel.as_str()) {
            continue;
        }
        for f in [&src.prod, &src.test] {
            bad.extend(
                field_writes(f, field)
                    .into_iter()
                    .map(|n| format!("{}:{n}", src.rel)),
            );
        }
    }
    assert!(
        bad.is_empty(),
        "{field} set outside the backends' read paths: {bad:?}"
    );
}

/// Lines where `f` writes the field `name`: `x.name = ..`, `x.name += ..`,
/// `&mut x.name` (`mem::replace`, `take`), and a struct literal that
/// names it, with a value (`name: v`) or shorthand (`name,`). The old
/// scan wanted `name =` or `name:` on one line: the shorthand form and
/// `&mut x.name` passed.
fn field_writes(f: &crate::source_scan::ast::Facts, name: &str) -> Vec<usize> {
    f.field_writes
        .iter()
        .filter(|w| w.name == name)
        .map(|w| w.line)
        .collect()
}

#[test]
fn the_field_write_guard_sees_shorthand_and_mut_borrows() {
    use crate::source_scan::ast::parse;
    let n = |t: &str| field_writes(&parse("f.rs", t).prod, "stored_last_modified").len();
    assert_eq!(n("fn f() { m.stored_last_modified = Some(t); }"), 1);
    assert_eq!(n("fn f() { M { stored_last_modified: None, ..d }; }"), 1);
    // Bypasses of the text scan.
    assert_eq!(
        n("fn f() { M { stored_last_modified, ..d }; }"),
        1,
        "shorthand"
    );
    assert_eq!(
        n("fn f() { std::mem::replace(&mut m.stored_last_modified, x); }"),
        1,
        "&mut"
    );
    // Reads and the declaration are no write.
    assert_eq!(
        n("fn f() { assert_eq!(m.stored_last_modified, x); if m.stored_last_modified == x {} }"),
        0
    );
    assert_eq!(n("struct M { pub stored_last_modified: Option<u8> }"), 0);
}

/// Conversion marker P3: the job's read rule serves plaintext that a
/// client may not read. Only the re-encrypt job enters it: the proof
/// that opens the scope is made in `maintenance/worker.rs` alone, and
/// production code enters the scope nowhere else.
#[test]
fn only_the_conversion_job_reads_as_the_job() {
    let mut bad = Vec::new();
    for src in crate::source_scan::ast::src() {
        bad.extend(conversion_scope_breaches(src));
    }
    assert!(bad.is_empty(), "the conversion job's read rule: {bad:?}");
}

/// Breaches of the conversion job's read rule in `src`: the proof made
/// (`ConversionReadProof { .. }`) outside `maintenance/worker.rs`, its
/// scope entered (`as_conversion_job(..)`) anywhere but a `JobKind::run`
/// of that file (the re-encrypt and the migrate kind), the test proof (`for_tests()`) in production code. The old scan
/// counted the text `as_conversion_job(` per file.
fn conversion_scope_breaches(src: &crate::source_scan::ast::Source) -> Vec<String> {
    let f = &src.prod;
    let mut bad = Vec::new();
    if src.rel != "src/maintenance/worker.rs" {
        for l in f
            .struct_lits
            .iter()
            .filter(|l| l.path_last == "ConversionReadProof")
        {
            bad.push(format!("{}:{}: makes the proof", src.rel, l.line));
        }
    }
    for c in f.calls_named("as_conversion_job") {
        let home = src.rel == "src/maintenance/worker.rs" && src.fn_name(c.func) == "run";
        if !home {
            bad.push(format!("{}:{}: enters the job's scope", src.rel, c.line));
        }
    }
    for c in f.calls.iter().filter(|c| {
        !c.method
            && c.segs.len() >= 2
            && c.segs[c.segs.len() - 2] == "ConversionReadProof"
            && c.segs[c.segs.len() - 1] == "for_tests"
    }) {
        bad.push(format!(
            "{}:{}: the test proof in production code",
            src.rel, c.line
        ));
    }
    bad
}

#[test]
fn the_conversion_guard_sees_a_second_entry() {
    use crate::source_scan::ast::parse;
    let n = |rel: &str, t: &str| conversion_scope_breaches(&parse(rel, t)).len();
    let enter = "fn run() { conversion::as_conversion_job(P, fut).await; }";
    assert_eq!(n("src/maintenance/worker.rs", enter), 0);
    // The same file, another fn: the per-file count passed it while the
    // total stayed 2.
    let other = "fn run() { as_conversion_job(P, a); }\nfn sweep() { as_conversion_job(P, b); }";
    assert_eq!(n("src/maintenance/worker.rs", other), 1);
    assert_eq!(n("src/x.rs", enter), 1);
    assert_eq!(
        n(
            "src/x.rs",
            "fn f() { ConversionReadProof { _private: () }; }"
        ),
        1
    );
    assert_eq!(
        n("src/x.rs", "fn f() { ConversionReadProof::for_tests(); }"),
        1
    );
    assert_eq!(n("src/x.rs", "fn f() { // as_conversion_job(P, a)\n }"), 0);
}

/// A walk of every directory with one request per directory is the HEAD
/// flood that the savings chip sent on prod: one 404 HEAD per folder of
/// screenshots. A caller that wants the deltaspaces WITH a reference
/// lists them with `StorageBackend::list_reference_prefixes` (one listing
/// of the scope). Only a caller that also needs the directories WITHOUT
/// a reference calls `list_deltaspaces`.
#[test]
fn a_reference_walk_lists_only_the_reference_prefixes() {
    // The trait, its implementations and their forwarders.
    let offenders = crate::source_scan::ast::outside(&["src/storage/"], |src| {
        let calls = src.prod.calls_named("list_deltaspaces");
        calls.map(|c| c.line.to_string()).collect()
    });
    assert!(
        offenders.is_empty(),
        "list the deltaspaces that hold a reference with \
         list_reference_prefixes, not every directory:\n{}",
        offenders.join("\n")
    );
}

/// The request path reads no environment variable: a request reads the
/// config snapshot (`config::RuntimeTuning`, copied into the engine at
/// build) or a value its owner parsed at construction. `clippy.toml`
/// refuses `std::env::var` outside `crate::config`; this guard also
/// catches the `env_parse` helpers, which clippy cannot tell apart from
/// a boot-time read.
/// A 204 carries no body. Behind an HTTP/2 proxy, a 204 with a JSON
/// body (and its `content-length`) is a protocol error, so the browser
/// fails the request although the server did the work.
/// Every `If-Match` (and `x-amz-copy-source-if-match`) goes through
/// `coordination::if_match::IfMatchRequest`, which formats the ETag in
/// the backend's dialect. Ceph RGW (Hetzner) refuses the correct ETag
/// quoted on PUT: a raw `.if_match(etag)` with the SDK's quoted ETag
/// reported every conditional write on it as lost.
#[test]
fn if_match_headers_go_through_one_helper() {
    const HELPER: &str = "src/coordination/if_match.rs";
    let offenders = crate::source_scan::ast::outside(&[HELPER], |src| {
        let mut hits = Vec::new();
        for name in ["if_match", "copy_source_if_match"] {
            for c in src.prod.calls_named(name).filter(|c| c.method) {
                hits.push(format!("{}: .{name}(..)", c.line));
            }
        }
        hits
    });
    assert!(
        offenders.is_empty(),
        "set If-Match through IfMatchRequest::if_match_etag (the backend's dialect):\n{}",
        offenders.join("\n")
    );
}

/// A file body goes to an S3 backend through ONE method
/// (`put_object_file_with_metadata_fenced_with`), which sends a body
/// above 5 GiB as a backend multipart upload. Another PUT of a file
/// body stream would fail above 5 GiB with `EntityTooLarge`: so
/// `.byte_stream()` is called once in `objects.rs` (the single PUT
/// behind the switch), once in `mpu_put.rs` (the parts) and nowhere
/// else in `storage/s3`.
#[test]
fn file_bodies_go_through_the_multipart_switch() {
    let mut seen = std::collections::BTreeMap::<String, usize>::new();
    for src in crate::source_scan::ast::src() {
        let n = src
            .prod
            .calls_named("byte_stream")
            .filter(|c| c.method)
            .count();
        if n > 0 {
            seen.insert(src.rel.to_string(), n);
        }
    }
    let expected: std::collections::BTreeMap<String, usize> = [
        ("src/storage/s3/mpu_put.rs".to_string(), 1),
        ("src/storage/s3/objects.rs".to_string(), 1),
    ]
    .into();
    assert_eq!(
        seen, expected,
        "a file body is sent by the single PUT behind the multipart switch (objects.rs) \
         and by the parts of an upload (mpu_put.rs) only"
    );
}

/// The S3 requests whose body or whose server-side work grows with the
/// object (PutObject, UploadPart, CopyObject, UploadPartCopy,
/// CompleteMultipartUpload), on ANY client in `src/storage/s3`, carry
/// their own timeouts: the `config_override(..)` that follows the
/// request in its function names `upload_config`, `part_config` or
/// `complete_config`. The client's read timeout (60 s) is a deadline for
/// the whole request, so without them a part, a copy or a Complete that
/// needs longer never gets its answer. A request that is deliberately
/// without them is listed in `EXEMPT` with its reason.
#[test]
fn size_dependent_requests_carry_their_own_timeouts() {
    crate::source_scan::subject::require_defined(
        "size_dependent_requests_carry_their_own_timeouts",
        &["upload_config", "part_config", "complete_config"],
    );
    const OPS: [&str; 5] = [
        "put_object",
        "upload_part",
        "copy_object",
        "upload_part_copy",
        "complete_multipart_upload",
    ];
    const HELPERS: [&str; 3] = ["upload_config", "part_config", "complete_config"];
    // (file, function, reason): empty or tiny bodies on the plain
    // client, whose 30 s request deadline is the right limit. An empty
    // function name exempts the whole file.
    const EXEMPT: [(&str, &str, &str); 3] = [
        (
            "src/storage/s3/facts.rs",
            "put_facts_object",
            "a listing-facts object: a few bytes",
        ),
        (
            "src/storage/s3/claim.rs",
            "",
            "the claim object of a bucket: a few bytes",
        ),
        (
            "src/storage/s3/mod.rs",
            "put_directory_marker",
            "a directory marker: an empty object",
        ),
    ];
    let mut offenders = Vec::new();
    let mut unpaused = std::collections::BTreeSet::new();
    let mut checked = 0;
    let mut exempted = std::collections::BTreeSet::new();
    for src in crate::source_scan::ast::src() {
        if !src.rel.starts_with("src/storage/s3/") {
            continue;
        }
        let calls = &src.prod.calls;
        for op in calls
            .iter()
            .filter(|c| c.method && OPS.contains(&c.name.as_str()))
        {
            let func = src.fn_name(op.func);
            if let Some((file, f, _)) = EXEMPT
                .iter()
                .find(|(file, f, _)| *file == src.rel && (f.is_empty() || *f == func))
            {
                exempted.insert((*file, *f));
                continue;
            }
            checked += 1;
            // Its own timeouts bound the request, so the request's total
            // clock waits (`request_deadline::pause`).
            if !calls.iter().any(|c| {
                c.func == op.func && !c.method && c.name.ends_with("request_deadline::pause")
            }) {
                unpaused.insert(format!("{}: fn {func}", src.rel));
            }
            // The next request of the function: the override of this
            // one comes before it.
            let next_op = calls
                .iter()
                .filter(|c| {
                    c.method
                        && c.func == op.func
                        && OPS.contains(&c.name.as_str())
                        && c.line > op.line
                })
                .map(|c| c.line)
                .min()
                .unwrap_or(usize::MAX);
            let named = calls.iter().any(|o| {
                o.method
                    && o.name == "config_override"
                    && o.func == op.func
                    && o.line >= op.line
                    && o.line < next_op
                    && o.arg_idents_all
                        .iter()
                        .any(|a| HELPERS.contains(&a.as_str()))
            });
            if !named {
                offenders.push(format!("{}:{}: .{}() in {func}", src.rel, op.line, op.name));
            }
        }
    }
    assert!(
        checked >= 10,
        "the scan saw only {checked} size-dependent requests: it is blind"
    );
    for (file, f, why) in EXEMPT {
        assert!(
            exempted.contains(&(file, f)),
            "the exemption of {file} `{f}` ({why}) matches no request: remove it"
        );
    }
    assert!(
        offenders.is_empty(),
        "a size-dependent request without `.customize().config_override(<upload_config | \
         part_config | complete_config>)`:\n{}",
        offenders.join("\n")
    );
    assert!(
        unpaused.is_empty(),
        "a size-dependent request whose function does not pause the total clock \
         (`crate::request_deadline::pause()`): a transfer that its own timeouts bound ends \
         in 504 at the request total only because it is large:\n{}",
        unpaused.into_iter().collect::<Vec<_>>().join("\n")
    );
}

/// The engine functions that download a whole object (the reference of a
/// delta, the delta of a large GET) pause the request's total clock: the
/// backend body ends at the rate rule of `body_stream` (the S3 read timeout
/// covers only the headers), so it never ends in 504 only because the object
/// is large.
#[test]
fn whole_object_downloads_pause_the_total_clock() {
    const DOWNLOADS: [&str; 2] = ["get_reference_to_file", "open_reference_source"];
    // Functions that read the delta itself, by name.
    const NAMED: [(&str, &str); 1] = [(
        "src/deltaglider/engine/retrieve.rs",
        "reconstruct_delta_to_spool",
    )];
    let mut offenders = std::collections::BTreeSet::new();
    let mut seen = 0;
    for src in crate::source_scan::ast::src() {
        if !src.rel.starts_with("src/deltaglider/engine/") {
            continue;
        }
        let calls = &src.prod.calls;
        let pauses = |func: usize| {
            calls
                .iter()
                .any(|c| c.func == func && !c.method && c.name.ends_with("request_deadline::pause"))
        };
        for c in calls
            .iter()
            .filter(|c| c.method && DOWNLOADS.contains(&c.name.as_str()))
        {
            seen += 1;
            if !pauses(c.func) {
                offenders.insert(format!("{}: fn {}", src.rel, src.fn_name(c.func)));
            }
        }
        for c in calls {
            if NAMED
                .iter()
                .any(|(file, f)| *file == src.rel && *f == src.fn_name(c.func))
            {
                seen += 1;
                if !pauses(c.func) {
                    offenders.insert(format!("{}: fn {}", src.rel, src.fn_name(c.func)));
                }
            }
        }
    }
    assert!(seen >= 6, "the scan saw only {seen} downloads: it is blind");
    assert!(
        offenders.is_empty(),
        "a function that downloads a whole object does not pause the total clock \
         (`crate::request_deadline::pause()`):\n{}",
        offenders.into_iter().collect::<Vec<_>>().join("\n")
    );
}
