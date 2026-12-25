// SPDX-License-Identifier: BUSL-1.1

//! Source guards of configuration, environment reads and the config database.

use crate::source_scan::root;

/// The class guard: a type with a hand-written `Deserialize` (or a
/// field with a custom `deserialize_with`) accepts a wire form that a
/// derived schema does not describe, so it carries its own schema.
#[test]
fn custom_deserializers_carry_their_own_schema() {
    let sources = crate::source_scan::prod_sources("src");
    let all: String = sources.iter().map(|(_, t)| t.as_str()).collect();
    let mut offenders = Vec::new();
    for (rel, text) in &sources {
        let prod = crate::source_scan::prod_text(text);
        for part in prod.split("impl<'de> Deserialize<'de> for ").skip(1) {
            let ty: String = part
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let derived = prod.contains(&format!("JsonSchema)]\npub enum {ty} "))
                || prod.contains(&format!("JsonSchema)]\npub struct {ty} "));
            // `#[serde(remote = "Self")]`: the derived deserializer is the
            // inherent fn that the trait impl calls after a check that
            // only refuses input, so the derived schema describes it.
            let own = all.contains(&format!("JsonSchema for {ty} "))
                || prod.contains(&format!("#[schemars(rename = \"{ty}\")]\npub enum {ty} "))
                    && prod.contains("remote = \"Self\"");
            if derived || !own {
                offenders.push(format!("{rel}: {ty}"));
            }
        }
        let custom = prod
            .matches("deserialize_with = \"lenient::bool_or_string\"")
            .count();
        let schema = prod
            .matches("schema_with = \"lenient::bool_or_string_schema\"")
            .count();
        if custom != schema {
            offenders.push(format!(
                "{rel}: {custom} bool_or_string fields, {schema} schemas"
            ));
        }
    }
    assert!(
        offenders.is_empty(),
        "a custom deserializer without a matching schema: {offenders:?}"
    );
}

/// THE rule of a new bootstrap hash: `install_bootstrap_hash` needs a
/// `BootstrapAuthority` (the current password, or a session that logged
/// in with it). The callers of the installer and the makers of an
/// authority are the functions named here; a new one fails this test.
#[test]
fn a_new_bootstrap_hash_needs_a_bootstrap_authority() {
    crate::source_scan::subject::require_defined(
        "a_new_bootstrap_hash_needs_a_bootstrap_authority",
        &[
            "install_bootstrap_hash",
            "change_password",
            "install_restored_hash",
            "roll_back_after_commit",
            "prove_current_password",
            "BootstrapAuthority::of_request",
            "import_backup",
            "BootstrapAuthority",
        ],
    );
    const PW: &str = "src/api/admin/config/password.rs";
    const BK: &str = "src/api/admin/backup.rs";
    // (what the line calls, [(file, function)])
    let rules: [(&str, &[(&str, &str)]); 3] = [
        (
            "install_bootstrap_hash(",
            &[
                (PW, "change_password"),
                (BK, "install_restored_hash"),
                (BK, "roll_back_after_commit"),
            ],
        ),
        (
            "BootstrapAuthority::prove_current_password(",
            &[(PW, "change_password")],
        ),
        ("BootstrapAuthority::of_request(", &[(BK, "import_backup")]),
    ];
    for (call, allowed) in rules {
        let mut callers = Vec::new();
        for (rel, text) in crate::source_scan::prod_sources("src") {
            let prod = crate::source_scan::prod_mask(&text);
            for (at, line) in text.lines().enumerate() {
                if !prod[at]
                    || line.trim_start().starts_with("//")
                    || line.contains("fn ")
                    || !line.contains(call)
                {
                    continue;
                }
                callers.push((rel.clone(), crate::source_scan::enclosing_fn(&text, at).0));
            }
        }
        callers.sort();
        callers.dedup();
        let mut want: Vec<(String, String)> = allowed
            .iter()
            .map(|(f, n)| (f.to_string(), n.to_string()))
            .collect();
        want.sort();
        assert_eq!(
            callers, want,
            "a new caller of {call} skips the bootstrap rule"
        );
    }
}

/// THE rule of an environment reference in admin input (S7): the judge
/// `env_template::admit_*` runs before any expansion, and only these
/// functions hand admin text to it. No admin file expands text itself.
#[test]
fn admin_text_meets_env_references_only_through_the_judge() {
    crate::source_scan::subject::require_defined(
        "admin_text_meets_env_references_only_through_the_judge",
        &[
            "admit_document",
            "parse_and_validate_yaml",
            "hydrate_restore_doc",
            "admit_section_body",
            "section_write",
            "expand_env_vars",
            "expand_env_with",
            "expand_env_doc_with",
        ],
    );
    const DOC: &str = "src/api/admin/config/document_level.rs";
    const SEC: &str = "src/api/admin/config/section_level.rs";
    const BK: &str = "src/api/admin/backup.rs";
    let rules: [(&str, &[(&str, &str)]); 2] = [
        (
            "admit_document(",
            &[
                (DOC, "parse_and_validate_yaml"),
                (BK, "hydrate_restore_doc"),
            ],
        ),
        ("admit_section_body(", &[(SEC, "section_write")]),
    ];
    for (call, allowed) in rules {
        let mut callers = Vec::new();
        for (rel, text) in crate::source_scan::prod_sources("src") {
            let prod = crate::source_scan::prod_mask(&text);
            for (at, line) in text.lines().enumerate() {
                if !prod[at]
                    || line.trim_start().starts_with("//")
                    || line.contains("fn ")
                    || !line.contains(call)
                {
                    continue;
                }
                callers.push((rel.clone(), crate::source_scan::enclosing_fn(&text, at).0));
            }
        }
        callers.sort();
        callers.dedup();
        let mut want: Vec<(String, String)> = allowed
            .iter()
            .map(|(f, n)| (f.to_string(), n.to_string()))
            .collect();
        want.sort();
        assert_eq!(callers, want, "a new caller of {call} skips the judge");
    }
    // The expanders that read text as a whole are for files the operator
    // wrote and for the CLI: never for a request.
    for (rel, text) in crate::source_scan::prod_sources("src/api") {
        let prod = crate::source_scan::prod_text(&text);
        for name in [
            "expand_env_vars(",
            "expand_env_with(",
            "expand_env_doc_with(",
        ] {
            assert!(!prod.contains(name), "{rel} expands text with {name}");
        }
    }
}

/// The frozen set (S7) is made once, when a config file is loaded, and no
/// admin code assigns or edits it; every writer meets it in the one
/// transition gate and the config-write pipeline.
#[test]
fn the_frozen_set_is_made_at_load_and_judged_by_every_writer() {
    crate::source_scan::subject::require_defined(
        "the_frozen_set_is_made_at_load_and_judged_by_every_writer",
        &[
            "Frozen",
            "Frozen::record",
            "frozen_check",
            "MaskedView",
            "build_over_masked_frozen",
        ],
    );
    let mut makers = Vec::new();
    for (rel, text) in crate::source_scan::prod_sources("src") {
        let prod = crate::source_scan::prod_text(&text);
        if prod.contains("Frozen::record(") {
            makers.push(rel.clone());
        }
        for edit in [
            ".frozen =",
            ".frozen.templates.insert",
            "frozen.destinations.insert",
        ] {
            if rel != "src/config/env_template.rs" && rel != "src/config/mod.rs" {
                assert!(!prod.contains(edit), "{rel} edits the frozen set: {edit}");
            }
        }
        // Only the end of a migrate route drops frozen entries.
        if rel != "src/config/expansion.rs" {
            assert!(!prod.contains("make_mut(&mut self.frozen)"), "{rel}");
        }
    }
    assert_eq!(makers, ["src/config/mod.rs"], "only the file load freezes");
    let gates = std::fs::read_to_string("src/api/admin/config/transition.rs").unwrap();
    assert!(
        crate::source_scan::prod_text(&gates).contains("write::frozen_check("),
        "the transition gate must judge the frozen set"
    );
    let write = crate::source_scan::prod_text(
        &std::fs::read_to_string("src/api/admin/config/write.rs").unwrap(),
    );
    let apply =
        crate::source_scan::prod_text(&std::fs::read_to_string("src/config_apply.rs").unwrap());
    assert!(
        apply.contains("MaskedView::of(&rollback, true)"),
        "the background writer must edit a masked view"
    );
    for call in [
        "frozen_check(old, &incoming, FrozenWriter::Request)",
        "MaskedView::of(old, false)",
        "build_over_masked_frozen(old,",
    ] {
        assert!(write.contains(call), "the write pipeline lost {call}");
    }
}

/// The authority cannot be forged. The field is private to `password.rs`
/// (`BootstrapAuthority(())`) and so is `from_session_method`, so the compiler
/// refuses a construction anywhere else. What the compiler cannot see is a
/// new PUBLIC constructor in the module itself, and the password check that
/// the proof stands for.
#[test]
fn the_bootstrap_authority_is_made_only_in_its_own_module() {
    crate::source_scan::subject::require_defined(
        "the_bootstrap_authority_is_made_only_in_its_own_module",
        &["BootstrapAuthority", "prove_current_password"],
    );
    let own = crate::source_scan::prod_text(include_str!("../api/admin/config/password.rs"));
    assert!(
        own.contains("pub(crate) struct BootstrapAuthority(());"),
        "the authority must keep its private field"
    );
    assert!(
        !own.contains("pub(crate) fn from_") && !own.contains("pub fn from_"),
        "a public constructor of BootstrapAuthority"
    );
    assert!(own.contains("fn prove_current_password") && own.contains("bcrypt::verify("));
}

/// N3 (`docs/plan/encryption-needs-atomic-writes.md`): the removed
/// read-policy field of an encryption block and its `serve` plumbing
/// stay gone. No identifier of them in `src/`, the UI source, or
/// `docs/product`. The exceptions: the one config error that names
/// the field (and the tests that assert it), the troubleshooting entry
/// of that error, and the release history (upgrade guide, changelog). The metric
/// `deltaglider_plaintext_reads_total` is another identifier.
#[test]
fn no_plaintext_reads_remains() {
    use crate::source_scan::{files, root};
    // Built at runtime, so that this file does not match itself.
    let removed: Vec<String> = [
        ("plaintext", "_reads"),
        ("serve", "_plaintext"),
        ("serves", "_plaintext"),
        ("serves", "_plaintext_deprecated"),
        ("Plaintext", "Reads"),
        ("ServeDeprecation", "Notice"),
    ]
    .iter()
    .map(|(a, b)| format!("{a}{b}"))
    .collect();
    let allowed = |rel: &str, line: &str| match rel {
        "src/config/mod.rs" => line.contains("const REMOVED: &str"),
        "src/config/tests/bucket_encryption_tests.rs" => true,
        "docs/product/how-to/upgrade.md" | "docs/product/changelog.md" => true,
        // The entry for the error, by its words.
        "docs/product/how-to/troubleshooting.md" => line.contains("was removed"),
        _ => false,
    };
    let mut bad = Vec::new();
    let mut scanned = 0;
    for (dir, exts) in [
        ("src", &["rs"][..]),
        ("demo/s3-browser/ui/src", &["ts", "tsx"][..]),
        ("docs/product", &["md"][..]),
    ] {
        for ext in exts {
            for path in files(dir, ext) {
                scanned += 1;
                let rel = path
                    .strip_prefix(root())
                    .unwrap()
                    .to_string_lossy()
                    .to_string();
                let text = std::fs::read_to_string(&path).unwrap();
                for (n, line) in text.lines().enumerate() {
                    if names_any(line, &removed) && !allowed(&rel, line) {
                        bad.push(format!("{rel}:{}: {}", n + 1, line.trim()));
                    }
                }
            }
        }
    }
    assert!(scanned > 500, "the scan found the sources ({scanned})");
    assert!(
        bad.is_empty(),
        "the field is removed (N3), name none of it:\n{}",
        bad.join("\n")
    );
    // The matcher sees each removed name as a whole identifier only.
    for name in &removed {
        for line in [
            format!("{name}: serve"),
            format!("cfg.{name} = true;"),
            format!("e.config.{name}()"),
            format!("`encryption.{name}`"),
        ] {
            assert!(names_any(&line, &removed), "{line}");
        }
        for line in [format!("deltaglider_{name}_total"), format!("rule_{name}(")] {
            assert!(!names_any(&line, &removed), "{line}");
        }
    }
}

/// Does `line` name one of `names` as a whole identifier (not as part
/// of a longer one)?
fn names_any(line: &str, names: &[String]) -> bool {
    let ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
    names.iter().any(|name| {
        line.match_indices(name.as_str()).any(|(at, _)| {
            let before = line[..at].chars().next_back();
            let after = line[at + name.len()..].chars().next();
            !before.is_some_and(ident) && !after.is_some_and(ident)
        })
    })
}

/// `deltaglider_proxy.example.yaml` is the canonical example: every
/// field of the four sections appears in it (commented out is fine),
/// so a new setting cannot ship without an example. The field names
/// come from the sections' JSON Schemas, nested types included.
#[test]
fn example_config_names_every_field() {
    fn property_names(v: &serde_json::Value, out: &mut std::collections::BTreeSet<String>) {
        match v {
            serde_json::Value::Object(map) => {
                if let Some(serde_json::Value::Object(props)) = map.get("properties") {
                    out.extend(props.keys().cloned());
                }
                map.values().for_each(|x| property_names(x, out));
            }
            serde_json::Value::Array(items) => items.iter().for_each(|x| property_names(x, out)),
            _ => {}
        }
    }
    use crate::config_sections::{
        AccessSection, AdmissionSection, AdvancedSection, StorageSection,
    };
    let schemas = [
        serde_json::to_value(crate::config::root_schema::<AdmissionSection>()).unwrap(),
        serde_json::to_value(crate::config::root_schema::<AccessSection>()).unwrap(),
        serde_json::to_value(crate::config::root_schema::<StorageSection>()).unwrap(),
        serde_json::to_value(crate::config::root_schema::<AdvancedSection>()).unwrap(),
    ];
    let mut names = std::collections::BTreeSet::new();
    schemas.iter().for_each(|s| property_names(s, &mut names));
    assert!(
        names.len() > 50,
        "schema walk found the fields ({})",
        names.len()
    );
    let example = std::fs::read_to_string(root().join("deltaglider_proxy.example.yaml")).unwrap();
    let missing: Vec<&String> = names
        .iter()
        .filter(|n| !example.contains(&format!("{n}:")))
        .collect();
    assert!(
        missing.is_empty(),
        "fields missing from deltaglider_proxy.example.yaml: {missing:?}"
    );
}

/// Unit tests do not read the process environment. A test that reads it
/// passes or fails (or skips itself) by what the runner exports: the
/// nightly job used to set `DGP_BACKEND_ALLOW_LOCAL` for the whole job,
/// and a lib test skipped itself there. Inject the env instead (the
/// `*_from(env: EnvLookup)` pattern, e.g. `RuntimeTuning::from_env`).
///
/// Allowed: files whose tests test env handling itself, serialised on a
/// lock, plus two reads that are not config.
#[test]
fn test_modules_do_not_read_process_env() {
    const ALLOWED: [(&str, &str); 5] = [
        (
            "src/test_root.rs",
            "reads DGP_TEST_REQUIRE_NONROOT (read-only flag of the non-root CI job)",
        ),
        (
            "src/config/tests/general.rs",
            "${env:} expansion, under ENV_GUARD_LOCK",
        ),
        (
            "src/sqlite_open.rs",
            "child-process marker of a re-exec race test",
        ),
        (
            "src/config/tests/tuning_pin_tests.rs",
            "child process that reads its own, fully controlled env",
        ),
        (
            "src/api/admin/config/document_level.rs",
            "reads HOME to prove it is NOT expanded",
        ),
    ];
    let mut offenders = Vec::new();
    let mut allowed_hits = std::collections::BTreeSet::new();
    for src in crate::source_scan::ast::src() {
        for (n, what) in env_reads(&src.test, false) {
            if ALLOWED.iter().any(|(f, _)| *f == src.rel) {
                allowed_hits.insert(src.rel.clone());
            } else {
                offenders.push(format!("{}:{n}: {what}", src.rel));
            }
        }
    }
    assert!(
        crate::source_scan::ast::src()
            .iter()
            .any(|s| !s.test.calls.is_empty()),
        "scan found test code"
    );
    assert!(
        offenders.is_empty(),
        "unit tests read the process env; inject an EnvLookup instead, or \
         add the file to ALLOWED with a reason and a lock:\n{}",
        offenders.join("\n")
    );
    // A stale allow-list entry hides the next offender in that file.
    for (f, why) in ALLOWED {
        assert!(
            allowed_hits.contains(f),
            "{f} ({why}) no longer reads env: drop it from ALLOWED"
        );
    }
}

/// `(line, what)` of every read of the process environment in `f`: a
/// path that ends in `env::var` / `env::var_os` / `env::vars`, a use of
/// one of those (`use std::env::var;`, with or without `as`), the
/// `env_bool` / `env_parse` / `env_parse_with_default` helpers, and
/// `config::process_env`. A path anywhere counts, not only a call: the
/// old scan looked for the text `env::var(` on one line, so `use
/// std::env::var; var("X")` and a split call passed.
fn env_reads(f: &crate::source_scan::ast::Facts, lookups: bool) -> Vec<(usize, String)> {
    let mut out: Vec<(usize, String)> = f
        .paths
        .iter()
        .filter(|p| {
            let n = p.segs.len();
            let last = p.segs.last().map(String::as_str).unwrap_or("");
            (n >= 2 && p.segs[n - 2] == "env" && matches!(last, "var" | "var_os" | "vars"))
                || matches!(last, "env_bool" | "env_parse" | "env_parse_with_default")
                || (lookups && last == "lookup_parse")
                || (n >= 2 && p.segs[n - 2] == "config" && last == "process_env")
        })
        .map(|p| (p.line, p.segs.join("::")))
        .collect();
    out.sort();
    out.dedup();
    out
}

#[test]
fn the_env_guard_sees_imports_and_split_calls() {
    use crate::source_scan::ast::parse;
    let n = |t: &str| env_reads(&parse("f.rs", t).prod, false).len();
    assert_eq!(n("fn f() { std::env::var(\"X\"); }"), 1);
    assert_eq!(n("fn f() { env_bool(\"X\", false); }"), 1);
    // Bypasses of the one-line text scan.
    assert_eq!(
        n("use std::env::var as v;\nfn f() { v(\"X\"); }"),
        1,
        "alias"
    );
    assert_eq!(
        n("use std::env::{self, var};\nfn f() { var(\"X\"); }"),
        1,
        "group import"
    );
    assert_eq!(n("fn f() { std::env\n    ::var(\"X\"); }"), 1, "split");
    assert_eq!(n("fn f() { crate::config::process_env(\"X\"); }"), 1);
    assert_eq!(n("fn f() { let s = \"env::var(\"; // env::var(\n}"), 0);
    assert_eq!(n("fn f() { other::var(1); config::load(); }"), 0);
}

/// The request path is everything under these roots, so a NEW file there
/// is guarded by default (the old guard listed the request-path files by
/// hand, and a new one escaped).
fn in_request_path(rel: &str) -> bool {
    const ROOTS: &[&str] = &[
        "src/s3_adapter_s3s/",
        "src/api/",
        "src/deltaglider/",
        "src/maintenance/",
    ];
    ROOTS.iter().any(|r| rel.starts_with(r))
}

#[test]
fn a_new_request_path_file_is_in_scope_of_the_env_guard() {
    use crate::source_scan::ast::parse;
    assert!(in_request_path("src/api/handlers/brand_new.rs"));
    assert!(in_request_path("src/deltaglider/engine/brand_new.rs"));
    assert!(!in_request_path("src/cli/config.rs"));
    let read = "fn f() { crate::config::env_parse_with_default(\"X\", 1); }";
    assert_eq!(
        env_reads(&parse("src/api/handlers/brand_new.rs", read).prod, true).len(),
        1
    );
}

/// A re-encrypt replaces the DB file, so it runs only in a process that
/// holds the state directory lock (a running server keeps its handle on
/// the old file and would lose every later write). The type carries the
/// rule where it can: `open_live_db` takes the `DataDirLock`. This guard
/// names the files that may call each way into a re-encrypt, so a new
/// caller (a CLI path) has to be added here on purpose, with its lock.
#[test]
fn rekey_has_no_caller_outside_a_lock_holder() {
    // (call, files that may contain it outside tests)
    const CALLERS: &[(&str, &[&str])] = &[
        // The re-encrypt itself and the opens that reach it.
        ("rekey_file(", &["src/config_db/mod.rs"]),
        ("rekey_file_hooked(", &["src/config_db/mod.rs"]),
        (
            "open_keyed(",
            &["src/config_db/mod.rs", "src/config_db/jobs_db.rs"],
        ),
        // The config DB opens: the sync download (a running server, which
        // holds the lock) and `open_live_db`.
        (
            "open_with_keys(",
            &["src/config_db/mod.rs", "src/config_db_sync.rs"],
        ),
        // Boot and the recovery promotion,
        // each with the lock as an argument (the compiler checks that).
        (
            "open_live_db(",
            &["src/config_db_sync.rs", "src/startup.rs"],
        ),
    ];
    for (call, allowed) in CALLERS {
        let name = call.trim_end_matches('(');
        let mut found = 0;
        for src in crate::source_scan::ast::src() {
            let calls = src.prod.calls_named(name).count();
            if calls == 0 {
                continue;
            }
            found += calls;
            assert!(
                allowed.contains(&src.rel.as_str()),
                "{}: `{call}` outside the files that hold the state directory lock \
                 ({allowed:?}). A re-encrypt must run under the lock, and refuse while \
                 a server runs.",
                src.rel
            );
        }
        assert!(
            found > 0,
            "`{call}` has no caller left: drop it from CALLERS"
        );
    }
}

/// A `DGP_*` setting is parsed once, by its row of the `tunables!` table.
/// `lookup_parse` / `lookup_bool` (the typed parse of an env value) appear
/// only in the files below; every other owner reads the installed snapshot.
#[test]
fn env_is_parsed_only_by_the_tunables_table() {
    const ALLOWED: &[(&str, &str)] = &[
        (
            "src/config/tuning.rs",
            "the table: the one parse of an env-only setting",
        ),
        (
            "src/config/mod.rs",
            "the YAML-bound S3 path style, allow_local and TLS flag, set over a loaded config",
        ),
        (
            "src/config/test_seams.rs",
            "the debug-only DGP_TEST_* seams",
        ),
    ];
    let mut offenders = Vec::new();
    let mut hit = std::collections::BTreeSet::new();
    for src in crate::source_scan::ast::src() {
        let uses = src.prod.paths.iter().filter(|p| {
            matches!(
                p.segs.last().map(String::as_str),
                Some("lookup_parse" | "lookup_bool")
            )
        });
        for p in uses {
            if ALLOWED.iter().any(|(f, _)| *f == src.rel) {
                hit.insert(src.rel.clone());
            } else {
                offenders.push(format!("{}:{}: {}", src.rel, p.line, p.segs.join("::")));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "an env value is parsed outside the tunables table; add a row to \
         `tunables!` in src/config/tuning.rs and read it from the snapshot:\n{}",
        offenders.join("\n")
    );
    for (f, why) in ALLOWED {
        assert!(
            hit.contains(*f),
            "{f} ({why}) no longer parses env: drop it from ALLOWED"
        );
    }
}

#[test]
fn request_path_reads_no_env() {
    // A file of the request path that reads the environment on purpose
    // (it runs at boot, at config apply or at engine build, never per
    // request) is named here with its reason.
    const BOOT_TIME: &[(&str, &str)] = &[
        (
            "src/api/admin/auth.rs",
            "DGP_METRICS_BEARER_TOKEN, read once into a OnceLock",
        ),
        (
            "src/api/admin/backup.rs",
            "a restore resolves its ${env:NAME} refs (an admin operation)",
        ),
        (
            "src/api/admin/config/mod.rs",
            "a config apply re-applies the env overrides (an admin operation)",
        ),
        (
            "src/api/admin/config/transition.rs",
            "a config apply checks DGP_CONFIG_DB_KEY (an admin operation)",
        ),
        (
            "src/deltaglider/engine/construction.rs",
            "engine BUILD: warns once that a key is not from env",
        ),
        (
            "src/deltaglider/spool.rs",
            "SpoolDir::from_env runs once, in startup::claim_environment",
        ),
    ];
    let mut offenders = Vec::new();
    let mut allowed_hits = std::collections::BTreeSet::new();
    let mut scanned = 0;
    for src in crate::source_scan::ast::src() {
        if !in_request_path(&src.rel) {
            continue;
        }
        scanned += 1;
        for (n, what) in env_reads(&src.prod, true) {
            if BOOT_TIME.iter().any(|(f, _)| *f == src.rel) {
                allowed_hits.insert(src.rel.clone());
            } else {
                offenders.push(format!("{}:{n}: {what}", src.rel));
            }
        }
    }
    assert!(
        scanned > 40,
        "scan found the request-path files ({scanned})"
    );
    assert!(
        offenders.is_empty(),
        "the request path reads the environment; add the setting to \
         config::RuntimeTuning (or parse it where its owner is built):\n{}",
        offenders.join("\n")
    );
    for (f, why) in BOOT_TIME {
        assert!(
            allowed_hits.contains(*f),
            "{f} ({why}) no longer reads env: drop it from BOOT_TIME"
        );
    }
}

/// The removed config shapes (P2a): their names appear only where a load
/// error or the conversion names them, never as code or docs.
#[test]
fn removed_config_shapes_do_not_exist() {
    use crate::source_scan::{files, rel};
    // Built at runtime, so that this file does not match itself.
    let removed: Vec<String> = [("FLAT_ROOT", "_KEYS"), ("backend", "_encryption")]
        .iter()
        .map(|(a, b)| format!("{a}{b}"))
        .collect();
    let is_word = |line: &str, w: &str| {
        line.match_indices(w).any(|(i, _)| {
            let ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
            !line[..i].ends_with(ident) && !line[i + w.len()..].starts_with(ident)
        })
    };
    let allowed = |rel: &str| {
        matches!(
            rel,
            "src/config/upgrade.rs"
                // The refusal of an old backup's secrets.json.
                | "src/api/admin/backup.rs"
                // Pins that the converted removed forms keep their storage identity.
                | "src/config/tests/storage_identity_pin_tests.rs"
                | "docs/product/how-to/upgrade.md"
                | "docs/product/changelog.md"
        )
    };
    let mut bad = Vec::new();
    for (dir, exts) in [
        ("src", &["rs"][..]),
        ("tests", &["rs"][..]),
        ("demo/s3-browser/ui/src", &["ts", "tsx"][..]),
        ("docs/product", &["md"][..]),
    ] {
        for ext in exts {
            for path in files(dir, ext) {
                let rel = rel(&path);
                if allowed(&rel) {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                for (n, line) in text.lines().enumerate() {
                    if removed.iter().any(|w| is_word(line, w)) {
                        bad.push(format!("{rel}:{}: {line}", n + 1));
                    }
                }
            }
        }
    }
    assert!(
        bad.is_empty(),
        "a removed config shape is named:\n{}",
        bad.join("\n")
    );
}

/// S1: two purposes never share a label, so one DB key never gives one key
/// for two purposes.
#[test]
fn db_key_subkeys_have_distinct_labels() {
    use crate::config_db::key::{Subkey, VERSION_KEY_LABEL};
    let mut labels: Vec<&[u8]> = Subkey::ALL.iter().map(|s| s.label()).collect();
    labels.push(VERSION_KEY_LABEL);
    for (i, a) in labels.iter().enumerate() {
        assert!(!a.is_empty());
        for b in &labels[i + 1..] {
            assert_ne!(a, b, "two DB-key purposes share a label");
        }
    }
    // The enum lists every variant: a new one must join `ALL`.
    let text = std::fs::read_to_string(root().join("src/config_db/key.rs")).unwrap();
    let body = text
        .split("pub enum Subkey {")
        .nth(1)
        .and_then(|t| t.split('}').next())
        .unwrap();
    let variants = body
        .lines()
        .filter(|l| !l.trim_start().starts_with("//") && l.trim().ends_with(','))
        .count();
    assert_eq!(
        variants,
        Subkey::ALL.len(),
        "`Subkey::ALL` misses a variant"
    );
}

/// S1: THE derivation of a key from the config DB key is
/// `config_db::key::derive_subkey`; the version MAC is the one other user.
#[test]
fn db_key_is_derived_only_by_derive_subkey() {
    let mut offenders = Vec::new();
    for (rel, text) in crate::source_scan::prod_sources("src") {
        let prod = crate::source_scan::prod_text(&text);
        let in_key = rel.ends_with("config_db/key.rs");
        let in_version = rel.ends_with("api/admin/config/version.rs");
        if !in_key && prod.contains("hkdf_sha256_32(") {
            offenders.push(format!("{rel}: its own HKDF of a DB key"));
        }
        if !in_key && !in_version && prod.contains("new_from_slice(db_key") {
            offenders.push(format!("{rel}: an HMAC keyed with the DB key"));
        }
    }
    assert!(offenders.is_empty(), "{offenders:?}");
}

/// The class guard: a duration of the operator is parsed with its words in `config_sections` only, so no message shows the parser's text.
#[test]
fn a_duration_message_is_made_in_one_place() {
    let allowed = [
        "src/config_sections.rs",
        "src/background.rs",
        "src/replication/worker.rs",
    ];
    let mut offenders = Vec::new();
    for (rel, text) in crate::source_scan::prod_sources("src") {
        let prod = crate::source_scan::prod_text(&text);
        if prod.contains("valid humantime duration") {
            offenders.push(format!("{rel}: words of the parser in a message"));
        }
        if prod.contains("humantime::parse_duration(") && !allowed.contains(&rel.as_str()) {
            offenders.push(format!("{rel}: parses a duration outside the one place"));
        }
    }
    assert!(offenders.is_empty(), "{offenders:?}");
}
