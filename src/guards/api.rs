// SPDX-License-Identifier: BUSL-1.1

//! Source guards of the S3 and admin request path.

/// DGP input limit, in two places. `api::input_limits` checks the key of the
/// path (every method) and the query text of a LIST (one middleware,
/// outside admission and SigV4), and the key field of a form POST. Every
/// other key text (a copy source, the keys of a DeleteObjects body, the
/// keys and prefixes of the admin bulk endpoints) reaches a policy only
/// through `CompiledPolicy::evaluate`, which denies text over the limit
/// for a principal that is not an unconditional admin
/// (`text_over_the_limit_is_denied_for_everyone_but_an_unconditional_admin`;
/// guard `iam_rs_evaluates_only_through_ask_iam_rs`). A new entry point
/// with key text in the URL must be added here.
#[test]
fn every_s3_text_input_is_length_checked() {
    crate::source_scan::subject::require_defined(
        "every_s3_text_input_is_length_checked",
        &[
            "read_form_head",
            "check_key",
            "input_limits_middleware",
            "check_request",
            "check_target",
            "admission_middleware",
        ],
    );
    for (file, function, call) in [
        (
            "src/api/handlers/form_post.rs",
            "read_form_head",
            "input_limits::check_key(",
        ),
        (
            "src/api/input_limits.rs",
            "input_limits_middleware",
            "check_request(",
        ),
        ("src/api/input_limits.rs", "check_request", "check_target("),
    ] {
        let body = crate::source_scan::prod_fn_text(file, function);
        assert!(body.contains(call), "{file}::{function} must call {call}");
    }
    let router = crate::source_scan::read("src/api/s3_router.rs");
    let layers = router
        .matches("input_limits::input_limits_middleware")
        .count();
    assert_eq!(layers, 1, "the S3 router layers the length check once");
    assert!(
        router.find("input_limits::input_limits_middleware")
            > router.find("crate::admission::admission_middleware"),
        "the length check is a layer outside admission (it comes after it in the chain)"
    );
}

/// s3s replaces every header of an error response with the error's own
/// header map, so a header map on an error with an XML body drops its
/// `Content-Type` and, with it, the `<RequestId>`. s3s also writes an
/// XML body for a 304; the S3 response layer removes it
/// (`strip_forbidden_body`). Only `s3_adapter_s3s::error_with_headers`,
/// which puts the `Content-Type` back for a status with a body, sets a
/// header map. A 503's `Retry-After` comes from
/// `api::errors::ensure_retry_after` on the response.
#[test]
fn s3s_error_headers_go_through_error_with_headers() {
    let mut offenders = Vec::new();
    for src in crate::source_scan::ast::src() {
        for c in src.prod.calls_named("set_headers") {
            let in_helper = src.rel == "src/s3_adapter_s3s/mod.rs"
                && src.fn_name(c.func) == "error_with_headers";
            if !in_helper {
                offenders.push(format!("{}:{}", src.rel, c.line));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "an s3s error header map replaces Content-Type; use \
         s3_adapter_s3s::error_with_headers or the S3 response layer:\n{}",
        offenders.join("\n")
    );
}

/// An `If-Match` / `If-None-Match` value can be a list of entity tags
/// (`ETagCondition::List`). `as_etag` and `into_etag` answer `None` for a
/// list, so a check built on them reads a list as "no match". Only
/// `matches_strong` and `matches_weak` judge a condition.
#[test]
fn entity_tag_conditions_are_judged_by_the_list_aware_matchers() {
    let mut offenders = Vec::new();
    for src in crate::source_scan::ast::src() {
        for name in ["as_etag", "into_etag"] {
            for c in src.prod.calls_named(name) {
                offenders.push(format!("{}:{} {name}", src.rel, c.line));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "judge an ETagCondition with matches_strong / matches_weak:\n{}",
        offenders.join("\n")
    );
}

/// S3 ignores a `Range` it cannot serve as one byte range and reads the
/// unit in lowercase only. s3s classifies the field by the RFC 9110 rules, so
/// the adapter judges the raw header (`object::aws_range`) and never reads
/// the typed `input.range` (`BYTES=0-5` and `bytes=18446744073709551615-`
/// differ). Pinned by `tests/aws_conditional_headers_test.rs`.
#[test]
fn the_range_and_the_dates_of_a_read_are_judged_on_the_raw_headers() {
    let mut offenders = Vec::new();
    for (rel, text) in crate::source_scan::prod_sources("src/s3_adapter_s3s") {
        for (n, line) in crate::source_scan::prod_text(&text).lines().enumerate() {
            let parsed_by_s3s = [
                "input.range",
                "input.if_modified_since",
                "input.if_unmodified_since",
                "copy_source_if_modified_since",
                "copy_source_if_unmodified_since",
            ]
            .iter()
            .any(|field| line.contains(field));
            if parsed_by_s3s && !line.trim_start().starts_with("//") {
                offenders.push(format!("{rel}:{}", n + 1));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "use aws_range / SinceDates on req.headers:\n{}",
        offenders.join("\n")
    );
}

/// The `minio` feature of s3s adds `x-minio-force-delete` (a DeleteObject
/// that removes every version) and the `ListObjectsV2` metadata extension.
/// A client could use them to skip our delete accounting and our metadata
/// rules, so the feature stays off.
#[test]
fn s3s_is_built_without_its_minio_feature() {
    let manifest = crate::source_scan::read("Cargo.toml");
    let line = manifest
        .lines()
        .find(|l| l.trim_start().starts_with("s3s ="))
        .expect("Cargo.toml names s3s");
    assert!(
        !line.contains("minio"),
        "s3s must not enable `minio`: {line}"
    );
    assert!(
        !line.contains("default-features"),
        "s3s keeps its defaults (http2, tokio-timer): {line}"
    );
}

/// The proxy has no virtual-hosted-style addressing: s3s gets no `S3Host`,
/// so `GET /` is ListBuckets whatever the Host. The browser redirect of `/`
/// (`api::s3_router::is_browser_root_navigation`) relies on it; a host parser
/// would make `bucket.domain/` a ListObjects that the redirect hijacks.
#[test]
fn s3s_has_no_virtual_host_parser() {
    let mut offenders = Vec::new();
    for src in crate::source_scan::ast::src() {
        for c in src.prod.calls_named("set_host") {
            offenders.push(format!("{}:{}", src.rel, c.line));
        }
    }
    assert!(
        offenders.is_empty(),
        "an S3Host parser makes `bucket.domain/` a bucket request; exclude it \
         in is_browser_root_navigation first:\n{}",
        offenders.join("\n")
    );
}

/// The refusal texts that name a path and free-space figures
/// (`spool_refusal_message`, `backend_refusal_message`) are log lines.
/// A client text is the fixed `UPLOADS_PAUSED_MESSAGE`; only
/// `log_new_refusals` reads the detail, so no `S3Error`, `AdminError` or
/// `to_string()` can carry it to a client. `SpoolGate` and the critical
/// set hold no free text (the type), so no stored message can leak it.
#[test]
fn refusal_detail_is_read_by_logging_only() {
    let mut offenders = Vec::new();
    let mut reads = 0;
    for src in crate::source_scan::ast::src() {
        for name in ["spool_refusal_message", "backend_refusal_message"] {
            // Every path that names the fn: a call, and the fn as a value
            // (`.map(spool_refusal_message)`).
            for p in src
                .prod
                .paths
                .iter()
                .filter(|p| p.expr && p.segs.last().is_some_and(|s| s == name))
            {
                reads += 1;
                if !(src.rel == "src/disk_watch.rs" && src.fn_name(p.func) == "log_new_refusals") {
                    offenders.push(format!("{}:{} {name}", src.rel, p.line));
                }
            }
        }
    }
    assert_eq!(reads, 2, "log_new_refusals reads each message once");
    assert!(
        offenders.is_empty(),
        "a refusal's path and figures go to the log only; a client gets \
         disk_watch::UPLOADS_PAUSED_MESSAGE:\n{}",
        offenders.join("\n")
    );
}

/// A request handler audits with the request's headers, so the entry
/// names the client (user agent, forwarded IP). An empty header map
/// dropped both (`backend_probe`, DeleteObjects/CopySource denials,
/// the backup restore). Background tasks have no request and are out of
/// scope (they live outside src/api and the adapter).
#[test]
fn request_audits_carry_the_request_headers() {
    const ALLOWED: [(&str, &str); 0] = [];
    let mut offenders = Vec::new();
    let mut allowed_hits = std::collections::BTreeSet::new();
    let mut audits = 0;
    for src in crate::source_scan::ast::src() {
        if !(src.rel.starts_with("src/s3_adapter_s3s/") || src.rel.starts_with("src/api/")) {
            continue;
        }
        audits += src.prod.calls_named("audit_log").count();
        for n in audits_with_empty_headers(src) {
            if ALLOWED.iter().any(|(f, _)| *f == src.rel) {
                allowed_hits.insert(src.rel.clone());
            } else {
                offenders.push(format!("{}:{n}", src.rel));
            }
        }
    }
    assert!(audits > 20, "scan found the audit calls ({audits})");
    assert!(
        offenders.is_empty(),
        "pass the request's headers to audit_log, not an empty map:\n{}",
        offenders.join("\n")
    );
    for (f, why) in ALLOWED {
        assert!(
            allowed_hits.contains(f),
            "{f} ({why}) no longer audits with an empty map: drop it from ALLOWED"
        );
    }
}

/// Lines of the `audit_log(..)` calls of `src` that pass an empty
/// `HeaderMap`: built in the argument (`&HeaderMap::new()`), or a local
/// of the same fn bound to one (`let h = HeaderMap::new();`). The old
/// scan balanced parentheses over lines of text and looked ten lines up
/// for the `let`.
fn audits_with_empty_headers(src: &crate::source_scan::ast::Source) -> Vec<usize> {
    let f = &src.prod;
    let empty = |c: &str| c.ends_with("HeaderMap::new") || c.ends_with("HeaderMap::default");
    f.calls_named("audit_log")
        .filter(|c| {
            c.arg_calls.iter().any(|x| empty(x))
                || c.arg_idents.iter().flatten().any(|name| {
                    f.bindings.iter().any(|b| {
                        b.func == c.func && &b.name == name && b.init_calls.iter().any(|x| empty(x))
                    })
                })
        })
        .map(|c| c.line)
        .collect()
}

#[test]
fn the_audit_guard_sees_a_far_binding_and_an_inline_map() {
    use crate::source_scan::ast::parse;
    let n = |t: &str| audits_with_empty_headers(&parse("f.rs", t)).len();
    assert_eq!(
        n("fn f() { audit_log(\"a\", u, t, &HeaderMap::new()); }"),
        1
    );
    assert_eq!(
        n("fn f() { let h = HeaderMap::new(); audit_log(\"a\", u, t, &h); }"),
        1
    );
    // The binding is 30 lines above: the ten-line look-back missed it.
    let far = format!(
        "fn f() {{ let h = HeaderMap::new();{}audit_log(\"a\", u, t, &h); }}",
        "\n".repeat(30)
    );
    assert_eq!(n(&far), 1, "far binding");
    assert_eq!(n("fn f(h: &HeaderMap) { audit_log(\"a\", u, t, h); }"), 0);
    assert_eq!(n("fn f() { let h = HeaderMap::new(); }\nfn g(h: &HeaderMap) { audit_log(\"a\", u, t, h); }"), 0);
}

/// E10/F54: an outbound HTTP client that an operator-supplied URL can
/// reach comes from ONE builder, `security::guarded_reqwest_builder`:
/// the SSRF resolver, no redirects, and no system proxy (a proxy would
/// resolve the target itself, so the connect-time address check would
/// never run). Nothing else builds a reqwest client, and a failed build
/// is an error, never a default client.
#[test]
fn outbound_http_clients_come_from_the_one_guarded_builder() {
    crate::source_scan::subject::require_defined(
        "outbound_http_clients_come_from_the_one_guarded_builder",
        &["guarded_reqwest_builder"],
    );
    // Clients that no operator-supplied URL reaches, with the reason.
    const UNGUARDED: [(&str, &str); 1] = [(
        "src/cli/config.rs",
        "the admin CLI signs in to the proxy URL the operator typed on the command line",
    )];
    const CONSTRUCTORS: [&str; 6] = [
        "reqwest::Client::builder(",
        "reqwest::ClientBuilder::new(",
        "reqwest::Client::new(",
        "reqwest::Client::default(",
        "Client::builder(",
        ".dns_resolver(",
    ];
    let mut users = 0;
    for (file, text) in crate::source_scan::prod_sources("src") {
        let prod = crate::source_scan::prod_text(&text);
        if prod.contains("guarded_reqwest_") && file != "src/security.rs" {
            users += 1;
            // A `.build()` followed by a default: the failed build
            // becomes a client without the resolver.
            for (at, _) in prod.match_indices(".build()") {
                let after: String = prod[at + 8..]
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .take(40)
                    .collect();
                assert!(
                    !after.starts_with(".unwrap_or_default()")
                        && !after.starts_with(".ok().unwrap_or_default()")
                        && !after.starts_with(".unwrap_or_else(|_|")
                        && !after.starts_with(".unwrap_or_else(|e|")
                        && !after.starts_with(".ok()"),
                    "{file}: a failed client build falls back to a default client"
                );
            }
        }
        if file == "src/security.rs" || UNGUARDED.iter().any(|(f, _)| *f == file) {
            continue;
        }
        for c in CONSTRUCTORS {
            assert!(
                !prod.contains(c),
                "{file} builds an HTTP client with `{c}`: use \
                 `security::guarded_reqwest_builder`, or list the file in UNGUARDED with a reason"
            );
        }
    }
    assert!(users >= 2, "the scan found the guarded clients ({users})");
    // The one builder keeps its three guards.
    let security = crate::source_scan::prod_text(&crate::source_scan::read("src/security.rs"));
    let at = security
        .find("pub fn guarded_reqwest_builder")
        .expect("the guarded builder exists");
    let builder: String = security[at..].chars().take(900).collect();
    for part in [".no_proxy()", ".redirect(", ".dns_resolver("] {
        assert!(builder.contains(part), "the guarded builder lost `{part}`");
    }
}

/// The `list_objects(..)` calls of `f` whose last argument (the
/// `metadata` flag) is not the literal `false`, with their lines. A
/// definition (`fn list_objects(`), a method of another name
/// (`bulk_list_objects`) and a mention in a comment are no call. A
/// variable (`metadata`) or `true` is a breach: the flag must be a
/// literal `false`, or a reader cannot tell it from a HEAD per object.
fn list_objects_with_metadata(f: &crate::source_scan::ast::Facts) -> Vec<(usize, String)> {
    f.calls_named("list_objects")
        .filter(|c| c.arg_bools.last() != Some(&Some(false)))
        .map(|c| {
            (
                c.line,
                "the last argument is not the literal `false`".to_string(),
            )
        })
        .collect()
}

#[test]
fn the_metadata_listing_guard_reads_multiline_calls() {
    use crate::source_scan::ast::parse;
    let src = "fn list_objects(a: u32, metadata: bool) {}\n\
               // Cost: walks `engine.list_objects(prefix)` paginated.\n\
               fn f() {\n\
               let p = engine.list_objects(\n    b,\n    p,\n    None,\n    1000,\n    \
               None,\n    true, // metadata=true\n);\n\
               let q = engine.list_objects(&b, \"\", None, 10, t.as_deref(), false).await;\n\
               let r = engine.list_objects(b, &f(x, y), None, n, None, metadata);\n\
               let s = storage.bulk_list_objects(b, p).await;\n\
               }";
    let got: Vec<usize> = list_objects_with_metadata(&parse("f.rs", src).prod)
        .into_iter()
        .map(|(n, _)| n)
        .collect();
    assert_eq!(got, [4, 13], "the `true` call and the variable one");
}

/// Cockroach scan (ui.md A, limits #5): the savings chip listed with
/// `metadata=true`, so every folder view sent one HEAD per delta the
/// metadata cache did not hold. An admin scan reads the sizes from the
/// listing (the listing-size cache and the listing facts) and HEADs only
/// what neither knows, through a call that says so. A handler that truly
/// needs a HEAD per listed object goes in `ALLOWED` with its reason.
#[test]
fn admin_scans_never_list_with_metadata() {
    const SCOPE: &[&str] = &["src/api/admin", "src/census"];
    const ALLOWED: &[(&str, &str)] = &[];
    let mut offenders = Vec::new();
    for src in crate::source_scan::ast::src() {
        if !SCOPE.iter().any(|s| src.rel.starts_with(s))
            || ALLOWED.iter().any(|(f, _)| *f == src.rel)
        {
            continue;
        }
        for (line, why) in list_objects_with_metadata(&src.prod) {
            offenders.push(format!("{}:{line}: {why}", src.rel));
        }
    }
    assert!(
        offenders.is_empty(),
        "an admin scan lists with metadata (a HEAD per object); read the \
         sizes from the listing instead:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn no_content_responses_carry_no_body() {
    let mut offenders = Vec::new();
    for src in crate::source_scan::ast::src() {
        for n in no_content_with_body(&src.prod) {
            offenders.push(format!("{}:{n}", src.rel));
        }
    }
    assert!(
        offenders.is_empty(),
        "a 204 response with a JSON body: {offenders:?} (return StatusCode::NO_CONTENT alone)"
    );
}

/// Lines of the tuple responses `(StatusCode::NO_CONTENT, .., Json(..))`
/// in `f`: a `NO_CONTENT` status with a `Json` body, whatever sits
/// between them and however the tuple is laid out. The old scan joined
/// the file's code lines and looked for the text `NO_CONTENT, Json(`.
fn no_content_with_body(f: &crate::source_scan::ast::Facts) -> Vec<usize> {
    f.tuples
        .iter()
        .filter(|t| {
            t.elems.iter().any(|e| e == "NO_CONTENT") && t.elems.iter().any(|e| e == "Json")
        })
        .map(|t| t.line)
        .collect()
}

#[test]
fn the_no_content_guard_sees_a_header_between_status_and_body() {
    use crate::source_scan::ast::parse;
    let n = |t: &str| no_content_with_body(&parse("f.rs", t).prod).len();
    assert_eq!(
        n("fn f() { (StatusCode::NO_CONTENT, Json(x)).into_response(); }"),
        1
    );
    assert_eq!(
        n("fn f() { (StatusCode::NO_CONTENT, headers, Json(x)); }"),
        1,
        "a header between"
    );
    assert_eq!(
        n("fn f() { (StatusCode::NO_CONTENT,\n    Json(\n x)); }"),
        1,
        "split"
    );
    assert_eq!(
        n("fn f() { StatusCode::NO_CONTENT.into_response(); (StatusCode::OK, Json(x)); }"),
        0
    );
}

/// One totals walk: only the `scan` job runs `census::scan::measure`, and only
/// the census decides what the quota counts (`quota_used_from`). A second
/// caller would be a reader with a scan of its own.
#[test]
fn the_census_has_one_totals_walk_and_one_quota_rule() {
    use crate::source_scan::ast::outside;
    let calls = |name: &'static str| {
        move |s: &crate::source_scan::ast::Source| -> Vec<String> {
            s.prod
                .calls_named(name)
                .filter(|c| !c.method && c.segs.iter().any(|g| g == "census" || g == "scan"))
                .map(|c| format!("{}: {}", c.line, c.name))
                .collect()
        }
    };
    let walks = outside(&["src/api/admin/bucket_scan.rs"], calls("measure"));
    assert!(
        walks.is_empty(),
        "a totals walk outside the scan job: {walks:?}"
    );
    let bare = |s: &crate::source_scan::ast::Source| -> Vec<String> {
        s.prod
            .calls_named("quota_used_from")
            .map(|c| format!("{}: {}", c.line, c.name))
            .collect()
    };
    let rules = outside(&["src/census/mod.rs"], bare);
    assert!(
        rules.is_empty(),
        "a quota rule outside the census: {rules:?}"
    );
    let n = crate::source_scan::ast::src()
        .iter()
        .filter(|s| s.rel == "src/api/admin/bucket_scan.rs")
        .flat_map(|s| calls("measure")(s))
        .count();
    assert_eq!(n, 1, "the scan job runs the totals walk once");
}

use crate::source_scan::ast::{self, Source};

/// The helpers that write a traffic entry.
/// (`audit_log_bulk` writes one for a session that is not an admin's).
const TRAFFIC_HELPERS: [&str; 4] = [
    "audit_traffic",
    "audit_traffic_event",
    "audit_log_traffic",
    "audit_log_bulk",
];
/// Every function that writes an audit entry; each one fixes the class.
const AUDIT_WRITERS: [&str; 6] = [
    "audit_log",
    "audit_event",
    "audit_log_bulk",
    "audit_traffic",
    "audit_traffic_event",
    "audit_log_traffic",
];

/// Lines of the production uses of a traffic helper or of a path that ends in
/// `Traffic` (also behind `use .. as ..`, a glob of `AuditClass`, a pattern).
fn traffic_uses(s: &Source) -> Vec<usize> {
    s.prod
        .paths
        .iter()
        .filter(|p| {
            let last = p.segs.last().map(String::as_str);
            let glob = last == Some("*") && p.segs.iter().any(|x| x == "AuditClass");
            glob || last == Some("Traffic") || last.is_some_and(|l| TRAFFIC_HELPERS.contains(&l))
        })
        .map(|p| p.line)
        .collect()
}

/// The S3 data plane: a request signed by anyone reaches it, so it never
/// writes a record.
fn is_s3_plane(rel: &str) -> bool {
    [
        "src/s3_adapter_s3s/",
        "src/admission/",
        "src/storage/",
        "src/deltaglider/",
        "src/iam/middleware.rs",
        "src/maintenance/gate.rs",
        "src/bucket_policy.rs",
        "src/rate_limiter.rs",
        "src/multipart.rs",
        "src/transfer.rs",
        "src/event_outbox.rs",
        "src/coordination/atomicity.rs",
        "src/coordination/health.rs",
    ]
    .iter()
    .any(|p| rel.starts_with(p))
        || (rel.starts_with("src/api/") && !rel.starts_with("src/api/admin/"))
}

/// `(line, fn)` in `s` of each use that writes a record, names the audit
/// class enum or calls one of `wrappers`.
fn record_writes(s: &Source, wrappers: &std::collections::BTreeSet<&str>) -> Vec<(usize, usize)> {
    let paths = s.prod.paths.iter().filter(|p| {
        let last = p.segs.last().map(String::as_str);
        p.segs.iter().any(|x| x == "AuditClass")
            || last == Some("Record")
            || last.is_some_and(|l| {
                AUDIT_WRITERS.contains(&l) && !["audit_traffic", "audit_traffic_event"].contains(&l)
            })
    });
    let calls = s
        .prod
        .calls
        .iter()
        .filter(|c| wrappers.contains(call_name(c)));
    paths
        .map(|p| (p.line, p.func))
        .chain(calls.map(|c| (c.line, c.func)))
        .collect()
}

/// Functions outside the plane, named `audit*`, that write a record
/// themselves or through another one. `AUDIT_WRITERS` are found by name.
fn record_wrappers(sources: &[Source]) -> std::collections::BTreeSet<&str> {
    let mut found = std::collections::BTreeSet::new();
    loop {
        let before = found.len();
        for s in sources.iter().filter(|s| !is_s3_plane(&s.rel)) {
            let direct = s.prod.calls.iter().filter(|c| {
                let name = call_name(c);
                found.contains(name)
                    || (AUDIT_WRITERS.contains(&name)
                        && !["audit_traffic", "audit_traffic_event"].contains(&name))
            });
            let names: Vec<&str> = direct.map(|c| s.fn_name(c.func)).collect();
            found.extend(
                names
                    .into_iter()
                    .filter(|n| n.starts_with("audit") && !AUDIT_WRITERS.contains(n)),
            );
        }
        if found.len() == before {
            return found;
        }
    }
}

fn call_name(c: &ast::Call) -> &str {
    match c.segs.last() {
        Some(last) if !c.method => last,
        _ => &c.name,
    }
}

/// Records that the plane writes on purpose: `(file, fn, uses)`.
/// The marker entry is about the bucket's state, not the request, and
/// `IgnoredAudits` lets one through per bucket in 10 minutes.
const PLANE_RECORDS: [(&str, &str, usize); 1] =
    [("src/storage/encrypting/mod.rs", "marker_ignored", 1)];

/// The S3 plane writes traffic only, through `audit::audit_traffic` and
/// `audit_traffic_event`: a presigned form or URL is a bearer token and
/// any signer can repeat a refused request, so no S3 event may fill the
/// record ring.
#[test]
fn the_s3_plane_never_writes_a_record() {
    let planes: Vec<_> = ast::src().iter().filter(|s| is_s3_plane(&s.rel)).collect();
    // Floor: the plane includes the files that write audit entries today.
    for must in [
        "src/api/auth.rs",
        "src/api/s3s_hooks.rs",
        "src/api/handlers/form_post.rs",
        "src/s3_adapter_s3s/object.rs",
        "src/s3_adapter_s3s/copy.rs",
        "src/iam/middleware.rs",
        "src/maintenance/gate.rs",
        "src/bucket_policy.rs",
        "src/storage/encrypting/mod.rs",
        "src/deltaglider/engine/mod.rs",
    ] {
        assert!(
            planes.iter().any(|s| s.rel == must),
            "{must} is in the plane"
        );
    }
    let wrappers = record_wrappers(ast::src());
    // Floor: the scan finds the wrappers of the conversion job.
    assert!(
        wrappers.contains("audit_with") && wrappers.contains("audit"),
        "{wrappers:?}"
    );
    let mut bad = Vec::new();
    let mut listed = std::collections::BTreeMap::new();
    for s in planes {
        for (line, func) in record_writes(s, &wrappers) {
            let name = s.fn_name(func);
            if PLANE_RECORDS
                .iter()
                .any(|(f, n, _)| *f == s.rel && *n == name)
            {
                *listed.entry((s.rel.as_str(), name)).or_insert(0) += 1;
            } else {
                bad.push(format!("{}:{line} in {name}", s.rel));
            }
        }
    }
    let want: std::collections::BTreeMap<_, _> = PLANE_RECORDS
        .iter()
        .map(|(f, n, c)| ((*f, *n), *c))
        .collect();
    assert_eq!(listed, want, "the listed records of the plane changed");
    assert!(bad.is_empty(), "the S3 plane writes a record: {bad:?}");
}

/// Prod uses of the traffic helpers and of `Traffic`, per file. A new use in
/// any file fails until this table changes, after a review of the class.
#[test]
fn traffic_is_written_only_at_the_listed_files() {
    const LISTED: [(&str, usize); 11] = [
        ("src/api/admin/auth.rs", 9),
        ("src/api/admin/external_auth.rs", 3),
        ("src/api/admin/mod.rs", 2),
        ("src/api/admin/objects.rs", 4),
        ("src/api/auth.rs", 3),
        ("src/api/handlers/form_post.rs", 3),
        ("src/api/s3s_hooks.rs", 1),
        ("src/audit.rs", 3),
        ("src/maintenance/worker.rs", 1),
        ("src/s3_adapter_s3s/copy.rs", 2),
        ("src/s3_adapter_s3s/object.rs", 2),
    ];
    let found: std::collections::BTreeMap<String, usize> = ast::src()
        .iter()
        .map(|s| (s.rel.clone(), traffic_uses(s).len()))
        .filter(|(_, n)| *n > 0)
        .collect();
    let want: std::collections::BTreeMap<String, usize> = LISTED
        .iter()
        .filter(|(_, n)| *n > 0)
        .map(|(f, n)| (f.to_string(), *n))
        .collect();
    assert_eq!(found, want, "traffic uses per file changed");
}

#[test]
fn the_traffic_scan_sees_aliases_and_patterns() {
    let src = "use crate::audit::AuditClass::Traffic as T;\n\
               use crate::audit::AuditClass as C;\n\
               use crate::audit::audit_traffic as at;\n\
               fn f(c: C) { let _ = C::Traffic; match c { C::Traffic => {} _ => {} } at(); }\n\
               #[cfg(test)] mod t { fn g() { let _ = crate::audit::AuditClass::Traffic; } }";
    let s = ast::parse("src/x.rs", src);
    // The `use` leaves count (an alias is then a counted name), the test module does not.
    assert_eq!(traffic_uses(&s).len(), 4, "{:?}", traffic_uses(&s));
    let plane = ast::parse(
        "src/api/x.rs",
        "fn f() { crate::audit::audit_log(); let _ = AuditClass::Record; }",
    );
    assert_eq!(record_writes(&plane, &Default::default()).len(), 2);
    // A record behind two wrappers is still a record.
    let job = ast::parse(
        "src/maintenance/x.rs",
        "fn audit_a() { crate::audit::audit_log(); } fn audit_b() { audit_a(); }",
    );
    let sources = [job];
    let wrappers = record_wrappers(&sources);
    let via = ast::parse(
        "src/storage/x.rs",
        "fn f() { crate::maintenance::x::audit_b(); }",
    );
    assert_eq!(record_writes(&via, &wrappers).len(), 1);
}

/// Does `s` name an audit class or write an audit entry in production code?
fn names_audit(s: &Source) -> bool {
    s.prod.paths.iter().any(|p| {
        p.segs.iter().any(|x| x == "AuditClass")
            || p.segs
                .last()
                .is_some_and(|l| AUDIT_WRITERS.contains(&l.as_str()))
    })
}

/// The class never comes from a user name: an IAM user can be named
/// `anonymous`, and a name test would put that user's entries in the ring
/// that anyone can flood. Every production file that writes an audit entry or
/// names a class is scanned, for a comparison of a name with a literal.
#[test]
fn the_audit_class_is_never_decided_by_a_user_name() {
    let names = |s: &Source| -> Vec<usize> {
        if !names_audit(s) {
            return Vec::new();
        }
        let bad_lit = |side: &ast::Side| {
            side.strings
                .iter()
                .any(|l| matches!(l.as_str(), "anonymous" | "$anonymous"))
                || side.idents.iter().any(|i| i == "ANONYMOUS_USER_NAME")
        };
        let who = |side: &ast::Side| {
            side.idents
                .iter()
                .any(|i| matches!(i.as_str(), "user" | "name" | "user_name" | "who"))
        };
        let mut lines: Vec<usize> = s
            .prod
            .cmps
            .iter()
            .filter(|c| {
                bad_lit(&c.lhs)
                    || bad_lit(&c.rhs)
                    || (c.lhs.literal && who(&c.rhs) && c.lhs.strings != ["admin"])
                    || (c.rhs.literal && who(&c.lhs) && c.rhs.strings != ["admin"])
            })
            .map(|c| c.line)
            .collect();
        lines.extend(
            s.prod
                .calls
                .iter()
                .filter(|c| {
                    c.method
                        && ast::TEXT_METHODS.contains(&c.name.as_str())
                        && c.arg_strings
                            .iter()
                            .any(|l| matches!(l.as_str(), "anonymous" | "$anonymous"))
                })
                .map(|c| c.line),
        );
        lines
    };
    let bad: Vec<String> = ast::src()
        .iter()
        .flat_map(|s| names(s).into_iter().map(|l| format!("{}:{l}", s.rel)))
        .collect();
    assert!(
        bad.is_empty(),
        "an audit file compares a user name: {bad:?}"
    );
    // Floor: the scan reaches the files that name a class or write an entry.
    let reached: Vec<&str> = ast::src()
        .iter()
        .filter(|s| names_audit(s))
        .map(|s| s.rel.as_str())
        .collect();
    for must in ["src/audit.rs", "src/api/admin/auth.rs", "src/api/auth.rs"] {
        assert!(reached.contains(&must), "{must} is scanned: {reached:?}");
    }
    // And the check itself sees a comparison (it cannot pass blind).
    let probe = ast::parse(
        "src/x.rs",
        "fn f(user: &str) -> bool { audit_traffic(); user == \"anonymous\" }",
    );
    assert_eq!(names(&probe).len(), 1);
}

/// The tokens of Rust source, in order: identifiers and punctuation, with
/// strings and comments left out and groups opened by `(` (`None`: the text
/// does not lex).
fn idents(text: &str) -> Option<Vec<String>> {
    fn walk(ts: proc_macro2::TokenStream, out: &mut Vec<String>) {
        for t in ts {
            match t {
                proc_macro2::TokenTree::Ident(i) => {
                    let name = i.to_string();
                    out.push(name.strip_prefix("r#").map_or(name.clone(), str::to_string));
                }
                proc_macro2::TokenTree::Group(g) => {
                    out.push("(".to_string());
                    walk(g.stream(), out);
                }
                proc_macro2::TokenTree::Punct(p) => out.push(p.as_char().to_string()),
                proc_macro2::TokenTree::Literal(_) => {}
            }
        }
    }
    let ts: proc_macro2::TokenStream = text.parse().ok()?;
    let mut out = Vec::new();
    walk(ts, &mut out);
    Some(out)
}

/// CLASS GUARD: a size limit answers final or retryable through ONE
/// function, `S3Error::over_budget` (the request's least need against what
/// the idle budget admits), never with a hand-made `SlowDown`. The multipart
/// store, where the budgets meet, builds no refusal of its own, and a new
/// file that makes an `EntityTooLarge` must be named here. A bare
/// `EntityTooLarge` (no text that names the limit) is refused everywhere.
#[test]
fn a_size_limit_refuses_through_one_function() {
    let sources: Vec<(String, String)> = crate::source_scan::prod_sources("src")
        .into_iter()
        .map(|(rel, text)| (rel, crate::source_scan::prod_text(&text)))
        .collect();
    let multipart = &sources
        .iter()
        .find(|(rel, _)| rel == "src/multipart.rs")
        .expect("src/multipart.rs")
        .1;
    for built in ["S3Error::SlowDown(", "EntityTooLargeReason("] {
        assert!(
            !multipart.contains(built),
            "src/multipart.rs builds {built} itself: a size limit refuses through S3Error::over_budget"
        );
    }
    assert_eq!(
        multipart.matches("S3Error::over_budget(").count(),
        6,
        "the multipart limits that decide final or retryable: the open-upload share and count, \
         the principal share, the total, the per-upload part bytes and the backend share (a new \
         one goes through \
         S3Error::over_budget and is counted here)"
    );
    // Files that may make a size refusal: the one answer type, the places
    // that decide a size limit, and the s3s chunked-body code match.
    let size_files = [
        "src/api/admin/error.rs",
        "src/api/errors.rs",
        "src/api/body_ingest.rs",
        "src/api/handlers/form_post.rs",
        "src/deltaglider/engine/mod.rs",
        "src/multipart.rs",
        "src/s3_adapter_s3s/copy.rs",
    ];
    // The storage layer names its own `EntityTooLarge` variant and knows no S3Error.
    let storage_files = ["src/storage/s3/errors.rs", "src/storage/traits.rs"];
    // Where each `SlowDown` token is: a 503 that is no size refusal (a gate, a
    // backend condition, a rate), or the one place that builds the retry of a size
    // refusal. A new site goes through `over_budget` and is counted here.
    let slow_down: [(&str, usize); 8] = [
        ("src/api/auth.rs", 1),
        ("src/api/errors.rs", 12),
        ("src/api/s3_router.rs", 1),
        ("src/coordination/atomicity.rs", 1),
        ("src/deltaglider/engine/mod.rs", 1),
        ("src/maintenance/gate.rs", 3),
        ("src/multipart.rs", 1),
        ("src/s3_adapter_s3s/object.rs", 1),
    ];
    // Files that name an engine, storage or ingest size error or `Overloaded`.
    let too_large: [&str; 12] = [
        "src/api/admin/error.rs",
        "src/api/admin/objects.rs",
        "src/api/body_ingest.rs",
        "src/api/errors.rs",
        "src/deltaglider/codec.rs",
        "src/deltaglider/engine/mod.rs",
        "src/deltaglider/engine/retrieve.rs",
        "src/deltaglider/engine/store.rs",
        "src/deltaglider/ingest.rs",
        "src/storage/s3/mpu_put.rs",
        "src/storage/traits.rs",
        "src/transfer.rs",
    ];
    let overloaded: [&str; 10] = [
        "src/api/admin/error.rs",
        "src/api/admin/objects.rs",
        "src/deltaglider/engine/held.rs",
        "src/deltaglider/engine/mod.rs",
        "src/deltaglider/engine/resources.rs",
        "src/deltaglider/engine/store.rs",
        "src/deltaglider/ingest.rs",
        "src/maintenance/backfill.rs",
        "src/maintenance/worker.rs",
        "src/transfer.rs",
    ];
    // Every site that makes or maps a FINAL size refusal, counted per file. A
    // new final comes from a listed site: add it here and say why in the commit.
    let finals: [(&str, &[(&str, usize)]); 5] = [
        (
            // The decision of final or retryable: a new file or an alias of it fails here.
            "over_budget",
            &[
                ("src/api/admin/backends.rs", 2),
                ("src/api/errors.rs", 1),
                ("src/multipart.rs", 6),
                ("src/replication/walk.rs", 2),
            ],
        ),
        (
            "never_fits",
            &[
                ("src/api/body_ingest.rs", 1),
                ("src/api/errors.rs", 2),
                ("src/deltaglider/engine/mod.rs", 1),
            ],
        ),
        (
            "EntityTooLarge",
            &[
                ("src/api/admin/error.rs", 1),
                ("src/api/body_ingest.rs", 2),
                ("src/api/errors.rs", 10),
                ("src/api/handlers/form_post.rs", 3),
                ("src/deltaglider/engine/mod.rs", 1),
                ("src/multipart.rs", 2),
                ("src/s3_adapter_s3s/copy.rs", 2),
                ("src/storage/s3/errors.rs", 1),
                ("src/storage/traits.rs", 3),
            ],
        ),
        (
            "SpoolTooSmall",
            &[
                ("src/api/admin/error.rs", 1),
                ("src/api/admin/objects.rs", 1),
                ("src/api/body_ingest.rs", 1),
                ("src/deltaglider/engine/held.rs", 1),
                ("src/deltaglider/engine/mod.rs", 4),
                ("src/deltaglider/engine/resources.rs", 2),
                ("src/deltaglider/engine/store.rs", 1),
                ("src/deltaglider/ingest.rs", 4),
                ("src/transfer.rs", 2),
            ],
        ),
        (
            "BackendShareTooSmall",
            &[
                ("src/api/body_ingest.rs", 1),
                ("src/deltaglider/engine/resources.rs", 1),
                ("src/deltaglider/ingest.rs", 3),
                ("src/transfer.rs", 1),
            ],
        ),
    ];
    let mut offenders = Vec::new();
    for (rel, text) in &sources {
        let rel = rel.as_str();
        // Tokens, not text: a string, a comment, a `use` list, a path split over
        // lines or an alias (`use S3Error as E`) cannot hide or fake a name.
        let tokens = match idents(text) {
            Some(t) => t,
            None => {
                // A file that does not lex is judged by its words, comments out.
                let code: String = text
                    .lines()
                    .filter(|l| !l.trim_start().starts_with("//"))
                    .collect::<Vec<_>>()
                    .join("\n");
                regex_lite::Regex::new(r"\b(EntityTooLarge|SlowDown|Overloaded|TooLarge|never_fits|SpoolTooSmall|BackendShareTooSmall|over_budget)\b")
                    .unwrap()
                    .find_iter(&code)
                    .map(|m| m.as_str().to_string())
                    .collect()
            }
        };
        let count = |name: &str| tokens.iter().filter(|t| t.as_str() == name).count();
        for (token, sites) in &finals {
            let want = sites.iter().find(|(f, _)| *f == rel).map_or(0, |(_, n)| *n);
            if count(token) != want {
                offenders.push(format!(
                    "{rel}: {} `{token}` sites, the guard counts {want}",
                    count(token)
                ));
            }
        }
        if count("EntityTooLarge") > 0
            && !size_files.contains(&rel)
            && !storage_files.contains(&rel)
        {
            offenders.push(format!("{rel}: names EntityTooLarge"));
        }
        if storage_files.contains(&rel) && count("S3Error") > 0 {
            offenders.push(format!("{rel}: the storage layer builds an S3Error"));
        }
        if count("TooLarge") > 0 && !too_large.contains(&rel) {
            offenders.push(format!("{rel}: names a TooLarge error"));
        }
        if count("Overloaded") > 0 && !overloaded.contains(&rel) {
            offenders.push(format!("{rel}: names Overloaded"));
        }
        match slow_down.iter().find(|(f, _)| *f == rel) {
            Some((_, n)) if count("SlowDown") != *n => offenders.push(format!(
                "{rel}: {} SlowDown tokens, the guard counts {n}",
                count("SlowDown")
            )),
            None if count("SlowDown") > 0 => {
                offenders.push(format!("{rel}: builds a SlowDown"));
            }
            _ => {}
        }
        // The text of the wire code and the status of a size refusal: made in one place each.
        for (literal, sites) in [
            (
                "\"EntityTooLarge\"",
                &[("src/api/errors.rs", 1), ("src/storage/s3/errors.rs", 1)][..],
            ),
            ("from_u16(413)", &[][..]),
            (
                "PAYLOAD_TOO_LARGE",
                &[
                    ("src/api/admin/error.rs", 6),
                    ("src/api/admin/objects.rs", 1),
                ][..],
            ),
        ] {
            let want = sites.iter().find(|(f, _)| *f == rel).map_or(0, |(_, n)| *n);
            if text.matches(literal).count() != want {
                offenders.push(format!(
                    "{rel}: {} {literal} sites, the guard counts {want}",
                    text.matches(literal).count()
                ));
            }
        }
        // A code spelled in pieces (`concat!("Entity", "TooLarge")`) is no way round the counts.
        if regex_lite::Regex::new(r#"concat!\([^)]*"[^"]*(Entity|TooLarge)"#)
            .unwrap()
            .is_match(text)
        {
            offenders.push(format!("{rel}: an EntityTooLarge spelled with concat!"));
        }
        // The final answer of a size limit is `never_fits` or `over_budget`; a raw reason lacks its suffix.
        if rel != "src/api/errors.rs"
            && rel != "src/api/body_ingest.rs"
            && count("EntityTooLargeReason") > 0
        {
            offenders.push(format!(
                "{rel}: a final size refusal goes through S3Error::never_fits or over_budget"
            ));
        }
        // Only the bridge to s3s (errors.rs) makes the wire error.
        let seq = |pre: &[&str]| {
            tokens.windows(pre.len() + 1).any(|w| {
                w[..pre.len()]
                    .iter()
                    .map(String::as_str)
                    .eq(pre.iter().copied())
                    && w[pre.len()] == "EntityTooLarge"
            })
        };
        if rel != "src/api/errors.rs"
            && (seq(&["s3_error", "!", "("]) || seq(&["S3ErrorCode", ":", ":"]))
        {
            offenders.push(format!("{rel}: an EntityTooLarge is made by S3Error only"));
        }
    }
    assert!(
        offenders.is_empty(),
        "a size limit outside the known files; decide final or retryable with \
         S3Error::over_budget and add the file to the list here:\n{}",
        offenders.join("\n")
    );
}

/// Only client-facing S3/admin surfaces and conditional checks read
/// `FileMetadata::etag()` (which returns the stored ETag when `opaque_etag`
/// is on). Internal identity checks must use `content_etag()`.
#[test]
fn client_etag_call_sites() {
    let allowed = |rel: &str| {
        rel.starts_with("src/s3_adapter_s3s/")
            || matches!(
                rel,
                "src/api/handlers/form_post.rs"
                    | "src/api/handlers/object_helpers.rs"
                    | "src/api/admin/objects.rs"
                    | "src/deltaglider/engine/conditional.rs"
                    | "src/types.rs"
            )
    };
    let calls = |s: &ast::Source| -> Vec<usize> {
        if allowed(&s.rel) {
            return Vec::new();
        }
        s.prod
            .calls
            .iter()
            .filter(|c| c.method && c.name == "etag" && c.argc == 0)
            .map(|c| c.line)
            .collect()
    };
    let bad: Vec<String> = ast::src()
        .iter()
        .flat_map(|s| calls(s).into_iter().map(|l| format!("{}:{l}", s.rel)))
        .collect();
    assert!(
        bad.is_empty(),
        "internal code calls `.etag()` instead of `.content_etag()`: {bad:?}"
    );
    // Floor + self-check: the scan reaches known callers and rejects an unlisted file.
    let probe = ast::parse("src/lifecycle/x.rs", "fn f(m: M) { let _ = m.etag(); }");
    assert_eq!(calls(&probe).len(), 1);
}

/// A lifecycle delete compares a listed entry with a fresh HEAD. In a bucket
/// with `opaque_etag` they name one object by two different content ETags, so
/// the check goes through `identity_etags()`, never `content_etag()`.
#[test]
fn lifecycle_compares_etags_by_identity() {
    let calls = |s: &ast::Source| -> Vec<usize> {
        if s.rel != "src/lifecycle/worker.rs" {
            return Vec::new();
        }
        s.prod
            .calls
            .iter()
            .filter(|c| c.method && c.name == "content_etag" && c.argc == 0)
            .map(|c| c.line)
            .collect()
    };
    let bad: Vec<String> = ast::src()
        .iter()
        .flat_map(|s| calls(s).into_iter().map(|l| format!("{}:{l}", s.rel)))
        .collect();
    assert!(bad.is_empty(), "lifecycle calls `content_etag()`: {bad:?}");
    let probe = ast::parse(
        "src/lifecycle/worker.rs",
        "fn f(m: M) { let _ = m.content_etag(); }",
    );
    assert_eq!(calls(&probe).len(), 1);
}

/// An admin handler that names a bucket answers 404 for one that no backend has
/// (`admin::require_bucket`); a file that admits a bucket without the check needs a reason here.
#[test]
fn an_admin_file_that_admits_a_bucket_also_checks_that_it_exists() {
    // job_runs: a history filter (a deleted bucket keeps its runs). maintenance: a batch that answers per bucket.
    let own_answer = ["src/api/admin/job_runs.rs", "src/api/admin/maintenance.rs"];
    // The one admit line a file may hold: the wizard's public bucket may be made after its policy.
    let one_line = [(
        "src/api/admin/config/setup.rs",
        "self.public_bucket.map(|b| b.admit(state))",
    )];
    let mut missing = Vec::new();
    for (rel, text) in crate::source_scan::prod_sources("src/api/admin") {
        let prod = crate::source_scan::prod_text(&text);
        let excused = one_line.iter().any(|(file, line)| {
            *file == rel
                && prod
                    .lines()
                    .filter(|l| l.contains(".admit("))
                    .all(|l| l.contains(line))
        });
        if prod.contains(".admit(")
            && !prod.contains("require_bucket(")
            && !own_answer.contains(&rel.as_str())
            && !excused
        {
            missing.push(rel);
        }
    }
    assert!(missing.is_empty(), "no require_bucket in: {missing:?}");
}

/// No sentence of the proxy names an API path: the UI and the CLI say what to do in their own
/// words. Only the router, the OAuth cookie and the CLI's own requests hold paths.
#[test]
fn no_user_facing_text_names_an_api_path() {
    let allowed = [
        "src/demo.rs",
        "src/api/admin/external_auth.rs",
        "src/cli/config.rs",
    ];
    let api_path = regex_lite::Regex::new(r"/api/(admin|iam)/|/_/api\b").unwrap();
    let mut hits = Vec::new();
    for (rel, text) in crate::source_scan::prod_sources("src") {
        if allowed.contains(&rel.as_str()) {
            continue;
        }
        for line in crate::source_scan::prod_text(&text).lines() {
            if !line.trim_start().starts_with("//") && api_path.is_match(line) {
                hits.push(format!("{rel}: {}", line.trim()));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "an API path in a sentence:\n{}",
        hits.join("\n")
    );
}

/// The storage-change gate is off only at its listed switches: the backup restore
/// (`for_backup_restore`, `put_back_config`), the rollbacks (`restoring: true`) and
/// the migrate flip (`TransitionCtx::Background`).
#[test]
fn the_storage_judge_is_off_only_for_the_backup_restore() {
    let switches: [(&str, &[&str]); 4] = [
        ("for_backup_restore", &["src/api/admin/backup.rs"]),
        (
            "put_back_config",
            &["src/api/admin/backup.rs", "src/api/admin/config/mod.rs"],
        ),
        (
            "restoring: true",
            &["src/api/admin/config/write.rs", "src/config_apply.rs"],
        ),
        (
            "TransitionCtx::Background {",
            &["src/config_apply.rs", "src/api/admin/config/transition.rs"],
        ),
    ];
    let mut hits = Vec::new();
    for (rel, text) in crate::source_scan::prod_sources("src") {
        for (switch, allowed) in switches {
            if allowed.contains(&rel.as_str()) {
                continue;
            }
            let code = crate::source_scan::prod_text(&text);
            let calls = code.lines().filter(|l| {
                !l.trim_start().starts_with("//")
                    && l.contains(switch)
                    && !l.contains("fn for_backup_restore")
                    && !l.contains("fn put_back_config")
            });
            hits.extend(calls.map(|l| format!("{rel}: {}", l.trim())));
        }
    }
    assert!(
        hits.is_empty(),
        "a storage-judge off-switch outside its place:\n{}",
        hits.join("\n")
    );
}
