// SPDX-License-Identifier: BUSL-1.1

//! Source guards of the test harness: spawns, fixtures, root skips and log capture.

use crate::source_scan::{
    out_of_line_test_modules, rel as rel_path, root, rust_files, test_module_lines,
};

/// Every integration-test spawn of the proxy binary sets `current_dir`.
/// The proxy writes state files (`.deltaglider_bootstrap_hash`, and the
/// config DB and its key file when `DGP_CONFIG` is unset) relative to
/// its cwd. A spawn that inherits the test process's cwd writes them
/// into the repo root, where a later dev run of the binary picks them up.
///
/// Per spawn, not per file: the old guard compared the number of spawns
/// with the number of `.current_dir(` in the whole file, so an unrelated
/// `.current_dir(` (a `git` command) paid for a spawn that had none.
#[test]
fn integration_test_spawns_set_current_dir() {
    let files = crate::source_scan::ast::tests();
    assert!(files.len() > 50, "scan found tests/ ({})", files.len());
    let mut offenders = Vec::new();
    let bins = binary_path_names(files);
    for src in files {
        for n in spawns_without_cwd(src, &src.test, &bins) {
            offenders.push(format!("{}:{n}", src.rel));
        }
    }
    assert!(
        offenders.is_empty(),
        "spawn the proxy with .current_dir(<temp dir>): {offenders:?}"
    );
}

/// Is one of `ms` `env!("CARGO_BIN_EXE_..")`?
fn names_bin_exe(ms: &[(String, String)]) -> bool {
    ms.iter()
        .any(|(n, t)| (n == "env" || n == "option_env") && t.contains("CARGO_BIN_EXE_"))
}

/// The names that stand for the path of the proxy binary, in all of
/// `files`: a `const`/`let` bound to `env!("CARGO_BIN_EXE_..")` (or to
/// a value built from it, `PathBuf::from(env!(..))`), one bound to a
/// name or a call of a name of this set (`let b = bin();`,
/// `let c = b.clone();`), and a fn whose tail or `return` is one of
/// those, to a fixed point. A helper `fn proxy_bin() -> &'static str {
/// env!(..) }` in `tests/common/` is one.
fn binary_path_names(
    files: &[crate::source_scan::ast::Source],
) -> std::collections::HashSet<String> {
    let mut names = std::collections::HashSet::new();
    loop {
        let before = names.len();
        for src in files {
            for f in [&src.prod, &src.test] {
                for b in &f.bindings {
                    if names_bin_exe(&b.init_value_macros)
                        || b.init_root.as_ref().is_some_and(|r| names.contains(r))
                    {
                        names.insert(b.name.clone());
                    }
                }
                for v in &f.fn_values {
                    if names_bin_exe(&v.macros)
                        || v.root.as_ref().is_some_and(|r| names.contains(r))
                    {
                        names.insert(v.name.clone());
                    }
                }
            }
        }
        if names.len() == before {
            return names;
        }
    }
}

/// The one function of `tests/common/` that builds a command for the
/// proxy binary (and sets the parent-death signal on it).
const PROXY_BINARY_HELPER: &str = "proxy_binary";

/// A `X::new(arg)` where `arg` holds `env!("CARGO_BIN_EXE_..")` or a
/// name of `bins`.
fn is_direct_proxy_spawn(
    c: &crate::source_scan::ast::Call,
    bins: &std::collections::HashSet<String>,
) -> bool {
    !c.method
        && c.segs.len() >= 2
        && c.segs.last().is_some_and(|s| s == "new")
        && (names_bin_exe(&c.arg_macros) || c.arg_idents_all.iter().any(|i| bins.contains(i)))
}

/// Lines of the direct spawns of the proxy binary in `f` outside the
/// helper [`PROXY_BINARY_HELPER`]. Such a command has no parent-death
/// signal: when its `cargo test` is killed, the proxy runs on and holds
/// a build slot of the host.
fn spawns_outside_the_helper(
    src: &crate::source_scan::ast::Source,
    f: &crate::source_scan::ast::Facts,
    bins: &std::collections::HashSet<String>,
) -> Vec<usize> {
    f.calls
        .iter()
        .filter(|c| is_direct_proxy_spawn(c, bins) && src.fn_name(c.func) != PROXY_BINARY_HELPER)
        .map(|c| c.line)
        .collect()
}

/// Every integration-test run of the proxy binary goes through
/// `common::proxy_binary()`, which makes the child end with its parent
/// (`PR_SET_PDEATHSIG`). A proxy that survived its `cargo test` ran for
/// 31 hours and held a host build slot.
#[test]
fn integration_test_spawns_end_with_their_parent() {
    let files = crate::source_scan::ast::tests();
    assert!(files.len() > 50, "scan found tests/ ({})", files.len());
    let bins = binary_path_names(files);
    let mut offenders = Vec::new();
    for src in files {
        for n in spawns_outside_the_helper(src, &src.test, &bins) {
            offenders.push(format!("{}:{n}", src.rel));
        }
    }
    assert!(
        offenders.is_empty(),
        "build the command with common::proxy_binary(): {offenders:?}"
    );
    // The helper exists and is the one place that names the binary.
    let helper = files
        .iter()
        .filter(|s| {
            s.test.calls.iter().any(|c| {
                is_direct_proxy_spawn(c, &bins) && s.fn_name(c.func) == PROXY_BINARY_HELPER
            })
        })
        .count();
    assert_eq!(helper, 1, "exactly one file defines {PROXY_BINARY_HELPER}");
}

#[test]
fn the_parent_death_guard_sees_each_direct_spawn() {
    use crate::source_scan::ast::parse;
    let bin = ["CARGO_BIN", "_EXE_deltaglider_proxy"].concat();
    let outside = |text: &str| {
        let files = [parse("fixture.rs", text)];
        let bins = binary_path_names(&files);
        spawns_outside_the_helper(&files[0], &files[0].prod, &bins).len()
    };
    assert_eq!(
        outside(&format!(
            "fn proxy_binary() -> C {{ Command::new(env!(\"{bin}\")) }}"
        )),
        0,
        "the helper"
    );
    assert_eq!(
        outside(&format!(
            "fn a() {{ Command::new(env!(\"{bin}\")).output(); }}"
        )),
        1
    );
    assert_eq!(
        outside(&format!(
            "use std::process::Command as C;\nfn a() {{ C::new(env!(\"{bin}\")); }}"
        )),
        1,
        "alias"
    );
    assert_eq!(
        outside(&format!(
            "const BIN: &str = env!(\"{bin}\");\nfn a() {{ Command::new(BIN); }}"
        )),
        1,
        "const"
    );
    assert_eq!(
        outside("fn a() { common::proxy_binary().output(); }"),
        0,
        "the helper's callers"
    );
    // The cwd guard counts a call of the helper as a spawn.
    let no_cwd = |text: &str| {
        let files = [parse("fixture.rs", text)];
        let bins = binary_path_names(&files);
        spawns_without_cwd(&files[0], &files[0].prod, &bins).len()
    };
    assert_eq!(no_cwd("fn a() { common::proxy_binary().output(); }"), 1);
    assert_eq!(
        no_cwd("fn a() { common::proxy_binary().current_dir(d).output(); }"),
        0
    );
}

/// 1-based lines of the proxy spawns in `src` whose builder never gets a
/// `.current_dir(..)`. A spawn is a `X::new(arg)` where `arg` holds
/// `env!("CARGO_BIN_EXE_..")` or a name of `bins` (a `const`, a `let`,
/// a fn returning the path, `bin.clone()`), whatever `X` is called
/// (`use std::process::Command as C` still counts). The cwd
/// is set on the builder chain (`Command::new(B).current_dir(d)`) or on
/// the variable the chain was bound to (`let mut c = Command::new(B);
/// c.current_dir(d)`) in the same fn.
fn spawns_without_cwd(
    src: &crate::source_scan::ast::Source,
    f: &crate::source_scan::ast::Facts,
    bins: &std::collections::HashSet<String>,
) -> Vec<usize> {
    // The harness helper `proxy_binary()` is a spawn too; its own body
    // (the one direct spawn that the guard below allows) is not.
    let is_spawn = |c: &crate::source_scan::ast::Call| {
        (is_direct_proxy_spawn(c, bins) && src.fn_name(c.func) != PROXY_BINARY_HELPER)
            || (!c.method && c.segs.last().is_some_and(|s| s == PROXY_BINARY_HELPER))
    };
    let has_cwd = |spawn: &crate::source_scan::ast::Call| {
        let bound: Vec<&str> = f
            .bindings
            .iter()
            .filter(|b| b.init_root_pos == Some(spawn.pos) && b.func == spawn.func)
            .map(|b| b.name.as_str())
            .collect();
        f.calls.iter().any(|c| {
            c.method
                && c.name == "current_dir"
                && (c.root_pos == Some(spawn.pos)
                    || (c.func == spawn.func
                        && c.root_ident.as_deref().is_some_and(|r| bound.contains(&r))))
        })
    };
    f.calls
        .iter()
        .filter(|c| is_spawn(c) && !has_cwd(c))
        .map(|c| c.line)
        .collect()
}

#[test]
fn the_cwd_guard_checks_each_spawn() {
    use crate::source_scan::ast::parse;
    let bad_in = |texts: &[&str]| {
        let files: Vec<_> = texts.iter().map(|t| parse("fixture.rs", t)).collect();
        let bins = binary_path_names(&files);
        files
            .iter()
            .map(|s| spawns_without_cwd(s, &s.prod, &bins).len())
            .sum::<usize>()
    };
    let bad = |text: &str| bad_in(&[text]);
    let bin = ["CARGO_BIN", "_EXE_deltaglider_proxy"].concat();
    let spawn = |extra: &str| format!("Command::new(env!(\"{bin}\"))\n{extra}.spawn();");
    // One spawn with a cwd: fine.
    assert_eq!(
        bad(&format!("fn a() {{ {} }}", spawn(".current_dir(tmp)\n"))),
        0
    );
    // Two spawns, one `.current_dir(` in the FILE (on a git command in
    // another function): the second spawn has none.
    let two_fns = format!(
        "fn a() {{ {} }}\nfn git() {{ Command::new(\"git\").current_dir(x); }}\nfn b() {{ {} }}",
        spawn(".current_dir(tmp)\n"),
        spawn("")
    );
    assert_eq!(bad(&two_fns), 1);
    // Two spawns in ONE function, a cwd on the first only.
    let one_fn = format!(
        "fn a() {{ {} {} }}",
        spawn(".current_dir(tmp)\n"),
        spawn("")
    );
    assert_eq!(bad(&one_fn), 1);
    // The `BIN` const form.
    let konst =
        format!("const BIN: &str = env!(\"{bin}\");\nfn a() {{ Command::new(BIN).arg(\"x\"); }}");
    assert_eq!(bad(&konst), 1);
    // Bypasses of the old text guard (a window of lines holding the text
    // `.current_dir(`):
    // 1. an alias of the command type;
    let alias =
        format!("use std::process::Command as C;\nfn a() {{ C::new(env!(\"{bin}\")).spawn(); }}");
    assert_eq!(bad(&alias), 1, "alias");
    // 2. a `.current_dir(` on ANOTHER command within the same fn;
    let other = format!(
        "fn a() {{ let mut g = Command::new(\"git\"); g.current_dir(x); {} }}",
        spawn("")
    );
    assert_eq!(bad(&other), 1, "other command's cwd");
    // 3. the text in a comment or a string.
    let text = format!(
        "fn a() {{ // .current_dir(\nlet _s = \".current_dir(\"; {} }}",
        spawn("")
    );
    assert_eq!(bad(&text), 1, "comment/string");
    // The cwd set through a variable, and in a split chain, both count.
    let var = format!(
        "fn a() {{ let mut c = Command::new(env!(\"{bin}\")); c.arg(1); c.current_dir(d); c.spawn(); }}"
    );
    assert_eq!(bad(&var), 0, "cwd on the bound variable");
    let split = format!(
        "fn a() {{ let c = Command::new(env!(\"{bin}\"))\n    .arg(1)\n    .current_dir(d); }}"
    );
    assert_eq!(bad(&split), 0, "cwd on a split chain");
    // A helper that returns the path hides the `env!` from the spawn.
    let helper = format!("fn proxy_bin() -> &'static str {{ env!(\"{bin}\") }}\n");
    for (what, text) in [
        ("tail", format!("{helper}fn a() {{ Command::new(proxy_bin()).spawn(); }}")),
        (
            "return",
            format!("fn pb() -> String {{ if x {{ return env!(\"{bin}\").into(); }} y }}\nfn a() {{ Command::new(pb()).spawn(); }}"),
        ),
        (
            "PathBuf::from",
            format!("fn pb() -> PathBuf {{ PathBuf::from(env!(\"{bin}\")) }}\nfn a() {{ Command::new(pb()).spawn(); }}"),
        ),
        (
            "clone of a let",
            format!("fn a() {{ let b = env!(\"{bin}\"); Command::new(b.clone()).spawn(); }}"),
        ),
        (
            "let bound to the helper",
            format!("{helper}fn a() {{ let b = proxy_bin(); Command::new(&b).spawn(); }}"),
        ),
        (
            "helper of a helper",
            format!("{helper}fn pb2() -> &'static str {{ proxy_bin() }}\nfn a() {{ Command::new(pb2()).spawn(); }}"),
        ),
    ] {
        assert_eq!(bad(&text), 1, "{what}");
    }
    // The helper in another file (`tests/common/mod.rs`).
    let user = "fn a() { Command::new(proxy_bin()).spawn(); }";
    assert_eq!(
        bad_in(&[helper.as_str(), user]),
        1,
        "helper in another file"
    );
    // A helper spawn that sets the cwd, and an unrelated fn, pass.
    let ok = format!("{helper}fn a() {{ Command::new(proxy_bin()).current_dir(d).spawn(); }}");
    assert_eq!(bad(&ok), 0);
    let other = format!("{helper}fn a() {{ Command::new(\"git\").arg(other()).spawn(); }}");
    assert_eq!(bad(&other), 0, "not the proxy binary");
}

/// `(line, what)` of the fixture shapes that test code `f` builds by
/// hand: a `FileMetadata { .. }` struct literal, and (integration tests
/// only) DG metadata written onto a stored object: `.metadata("dg-..")`,
/// `.insert("dg-..")`, `.header("x-amz-meta-dg-..")`, `xattr::set(..)`.
/// The `dg-no-delta` store hint is no stored metadata. The old scan read
/// lines of text (and decided `FileMetadata {` by the word before it), so
/// a call split over lines passed.
fn hand_built_fixtures(
    f: &crate::source_scan::ast::Facts,
    integration: bool,
) -> Vec<(usize, String)> {
    let mut out: Vec<(usize, String)> = f
        .struct_lits
        .iter()
        .filter(|l| l.path_last == "FileMetadata")
        .map(|l| (l.line, "FileMetadata { .. }".to_string()))
        .collect();
    if integration {
        let no_delta = crate::types::meta_keys::NO_DELTA;
        for c in &f.calls {
            let dg = |l: &String| {
                (l.starts_with("dg-") || l.starts_with("x-amz-meta-dg-")) && !l.ends_with(no_delta)
            };
            let hand_written = c.method
                && matches!(c.name.as_str(), "metadata" | "insert" | "header")
                && c.arg_strings.iter().any(dg);
            let xattr = !c.method
                && c.segs.len() >= 2
                && c.segs[c.segs.len() - 2] == "xattr"
                && c.segs[c.segs.len() - 1] == "set";
            if hand_written || xattr {
                out.push((c.line, format!("{}(..)", c.name)));
            }
        }
    }
    out.sort();
    out
}

#[test]
fn the_fixture_guard_sees_literals_and_split_metadata_calls() {
    use crate::source_scan::ast::parse_test_file;
    let n = |integration: bool, t: &str| {
        hand_built_fixtures(&parse_test_file("f.rs", t).test, integration).len()
    };
    assert_eq!(n(false, "fn f() { let m = FileMetadata { a: 1 }; }"), 1);
    assert_eq!(
        n(
            false,
            "fn f() -> FileMetadata { FileMetadata::new_passthrough(1) }"
        ),
        0
    );
    assert_eq!(
        n(
            false,
            "impl FileMetadata { fn f() {} }\nstruct FileMetadata { a: u8 }"
        ),
        0
    );
    // A literal behind a type alias or a path: seen by its last segment.
    assert_eq!(
        n(false, "fn f() { crate::types::FileMetadata { a: 1 }; }"),
        1
    );
    assert_eq!(n(true, "fn f() { b.metadata(\"dg-tool\", \"x\"); }"), 1);
    // Split over lines: the one-line scan missed it.
    assert_eq!(
        n(
            true,
            "fn f() { b\n    .metadata(\n        \"dg-tool\",\n        v,\n    ); }"
        ),
        1
    );
    assert_eq!(
        n(
            true,
            "fn f() { h.insert(\"x-amz-meta-dg-sha256\", v); xattr::set(p, k, v); }"
        ),
        2
    );
    assert_eq!(
        n(true, "fn f() { b.metadata(\"dg-no-delta\", \"true\"); }"),
        0,
        "the store hint"
    );
    assert_eq!(
        n(false, "fn f() { b.metadata(\"dg-tool\", \"x\"); }"),
        0,
        "unit tests only"
    );
}

/// An S3 client in an integration test never retries. The SDK default is
/// three attempts, so a proxy that answers 500 once looked like a pass
/// (probe: a server that failed once gave `ok=true hits=2`). Every
/// `Config::builder()` in `tests/` has `RetryConfig::disabled()` in its
/// chain, or a `retries-on: <why>` comment for a client that needs them.
#[test]
fn test_sdk_clients_do_not_retry() {
    let builder = ["aws_sdk_s3::Config", "::builder()"].concat();
    let mut offenders = Vec::new();
    let mut seen = 0;
    for file in rust_files("tests") {
        let text = std::fs::read_to_string(&file).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            if !line.contains(builder.as_str()) || line.trim_start().starts_with("//") {
                continue;
            }
            seen += 1;
            let chain = lines[i..lines.len().min(i + 14)].join("\n");
            let chain = chain.split(".build()").next().unwrap_or("");
            let off = ["RetryConfig", "::disabled()"].concat();
            if !chain.contains(off.as_str()) && !chain.contains("retries-on:") {
                offenders.push(format!("{}:{}", rel_path(&file), i + 1));
            }
        }
    }
    assert!(seen >= 5, "scan found the test clients ({seen})");
    assert!(
        offenders.is_empty(),
        "an integration-test S3 client must disable retries \
         (`.retry_config(aws_sdk_s3::config::retry::RetryConfig::disabled())`), or say why \
         in a `retries-on:` comment: {offenders:?}"
    );
}

/// A backend-wide proxy key on the shared MinIO makes every bucket of the account encrypt,
/// including `deltaglider-test` and `integration-test` that other tests read in plaintext. The
/// harness refuses such a server (`minio_encryption_refusal`: YAML, env or a later file edit) unless
/// it has a `unique_bucket` and no boot check. The check runs in `spawn_proxy`, so every proxy
/// child of the harness must start there, and a respawn reads the config file again.
#[test]
fn a_backend_wide_key_on_the_shared_minio_has_one_gate() {
    let server = std::fs::read_to_string(root().join("tests/common/server.rs")).unwrap();
    let spawn = ["cmd", ".spawn()"].concat();
    let at = server.find("fn spawn_proxy(").expect("spawn_proxy exists");
    let spawns: Vec<usize> = server
        .match_indices(spawn.as_str())
        .map(|(i, _)| i)
        .collect();
    assert_eq!(
        spawns.len(),
        1,
        "a proxy child starts only in spawn_proxy: {spawns:?}"
    );
    assert!(spawns[0] > at, "the one spawn is inside spawn_proxy");
    let refusal = server
        .find("minio_encryption_refusal(")
        .expect("the gate is called");
    assert!(
        refusal < spawns[0],
        "spawn_proxy judges the config before it spawns"
    );
}

/// CI exports `MINIO_ENDPOINT` only after it starts MinIO, and sets
/// `DGP_TEST_REQUIRE_MINIO=1` on the next line: without it a dead MinIO
/// turns every S3 test into a skipped pass.
#[test]
fn test_ci_requires_minio_wherever_it_starts_it() {
    let mut checked = 0;
    for entry in std::fs::read_dir(root().join(".github/workflows")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("yml") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            if line.contains("MINIO_ENDPOINT=") && line.contains("GITHUB_ENV") {
                checked += 1;
                let next = lines.get(i + 1).copied().unwrap_or("");
                assert!(
                    next.contains("DGP_TEST_REQUIRE_MINIO=1") && next.contains("GITHUB_ENV"),
                    "{}:{}: export DGP_TEST_REQUIRE_MINIO=1 right after MINIO_ENDPOINT",
                    path.display(),
                    i + 1
                );
            }
        }
    }
    assert!(checked >= 4, "scan found the MinIO steps ({checked})");
}

/// A fault test that injects its fault with mode bits (`0o000`, `0o5xx`,
/// `0o4xx`) proves nothing as root, and CI runs as root. Such a test
/// reports the skip through `root_skip` (`tests/common/server.rs`, or
/// `crate::test_root` in the lib), which fails under
/// `DGP_TEST_REQUIRE_NONROOT`, so the non-root CI job turns a silent
/// skip into a red test. A hand-written `return` after `geteuid()` is
/// the silent skip; only the two helpers may call `geteuid`.
#[test]
fn test_mode_bit_fault_tests_skip_through_root_skip() {
    crate::source_scan::subject::require_defined(
        "test_mode_bit_fault_tests_skip_through_root_skip",
        &["root_skip"],
    );
    let geteuid = ["get", "euid("].concat();
    let helpers = ["src/test_root.rs", "tests/common/server.rs"];
    let denies =
        ["0o000", "0o400", "0o444", "0o500", "0o555"].map(|m| ["from_mode(", m, ")"].concat());
    let mut files = rust_files("tests");
    let lib_files = rust_files("src");
    let test_files = out_of_line_test_modules(&lib_files);
    let mut offenders = Vec::new();
    let mut faulting = 0;
    let mut scanned: Vec<(String, String)> = Vec::new();
    files.retain(|f| f.extension().is_some_and(|e| e == "rs"));
    for f in &files {
        scanned.push((rel_path(f), std::fs::read_to_string(f).unwrap()));
    }
    for f in &lib_files {
        let text = std::fs::read_to_string(f).unwrap();
        let body = if test_files.contains(f) {
            text.clone()
        } else {
            test_module_lines(&text)
                .into_iter()
                .map(|(_, l)| l)
                .collect::<Vec<_>>()
                .join("\n")
        };
        scanned.push((rel_path(f), body));
    }
    for (rel, body) in &scanned {
        let uses_root_skip = body.contains("root_skip(");
        for (n, line) in body.lines().enumerate() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            if line.contains(geteuid.as_str()) && !helpers.contains(&rel.as_str()) {
                offenders.push(format!("{rel}:{}: call root_skip, not geteuid", n + 1));
            }
            if denies.iter().any(|d| line.contains(d.as_str())) {
                faulting += 1;
                if !uses_root_skip {
                    offenders.push(format!("{rel}:{}: mode-bit fault without root_skip", n + 1));
                }
            }
        }
    }
    assert!(
        faulting >= 6,
        "scan found the mode-bit fault tests ({faulting})"
    );
    assert!(offenders.is_empty(), "{offenders:#?}");
}

/// Every test that reports a root skip runs in the non-root CI job
/// (`test-nonroot` in ci.yml), where `DGP_TEST_REQUIRE_NONROOT=1` turns
/// the skip into a failure. A new `root_skip("name")` not listed there
/// would skip silently in CI forever.
#[test]
fn test_every_root_skip_runs_in_the_nonroot_ci_job() {
    let ci = std::fs::read_to_string(root().join(".github/workflows/ci.yml")).unwrap();
    let job = ci
        .split("\n  test-nonroot:")
        .nth(1)
        .and_then(|rest| rest.split("\n  test-delta:").next())
        .expect("ci.yml has the test-nonroot job");
    assert!(
        job.contains("DGP_TEST_REQUIRE_NONROOT=1"),
        "the job sets the flag"
    );
    let call = regex_lite::Regex::new(r#"root_skip\(\s*"([A-Za-z0-9_]+)""#).unwrap();
    let mut names = Vec::new();
    for file in rust_files("tests").into_iter().chain(rust_files("src")) {
        let rel = rel_path(&file);
        if rel == "src/guards/tests_harness.rs" {
            continue;
        }
        let text = std::fs::read_to_string(&file).unwrap();
        for c in call.captures_iter(&text) {
            names.push((rel.clone(), c[1].to_string()));
        }
    }
    assert!(names.len() >= 5, "scan found the root skips ({names:?})");
    let missing: Vec<_> = names
        .iter()
        .filter(|(_, n)| !job.contains(n.as_str()))
        .collect();
    assert!(
        missing.is_empty(),
        "add these tests to the test-nonroot job in ci.yml: {missing:?}"
    );
}

/// Test fixtures come from the real write path or a recorded fixture,
/// never from a hand-built shape production does not emit: such
/// fixtures kept C1 (open-access only), D14 (schema gate) and D17
/// (backfill) green. So test code (src test modules and tests/) holds
/// no `FileMetadata { .. }` struct literal (use a `FileMetadata::new_*`
/// constructor or the engine), and integration tests do not hand-write
/// DG metadata onto stored objects (S3 user metadata, headers, xattrs).
///
/// Allowed: a test whose subject IS a foreign or corrupt shape, and the
/// `dg-no-delta` store hint (not stored).
#[test]
fn test_fixtures_come_from_the_write_path() {
    const ALLOWED: [(&str, &str); 3] = [
        (
            "tests/broken_reference_metadata_test.rs",
            "plants reference metadata that a copy outside the proxy broke (#187)",
        ),
        (
            "tests/replication_test.rs",
            "plants a foreign writer's partial dg-* metadata on purpose",
        ),
        (
            "tests/metadata_validation_test.rs",
            "writes corrupt xattrs to test graceful degradation",
        ),
    ];
    let mut offenders = Vec::new();
    let mut allowed_hits = std::collections::BTreeSet::new();
    for src in crate::source_scan::ast::src()
        .iter()
        .chain(crate::source_scan::ast::tests())
    {
        let integration = src.rel.starts_with("tests/");
        for (n, what) in hand_built_fixtures(&src.test, integration) {
            if ALLOWED.iter().any(|(f, _)| *f == src.rel) {
                allowed_hits.insert(src.rel.clone());
            } else {
                offenders.push(format!("{}:{n}: {what}", src.rel));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "a test builds a fixture shape by hand; store it through the proxy \
         (or use a FileMetadata constructor), or add the file to ALLOWED \
         with a reason:\n{}",
        offenders.join("\n")
    );
    for (f, why) in ALLOWED {
        assert!(
            allowed_hits.contains(f),
            "{f} ({why}) no longer hand-builds metadata: drop it from ALLOWED"
        );
    }
}

/// A test that reads log output gets its subscriber from
/// `test_log_capture` (T7 of #171). `tracing` caches per callsite
/// whether anyone wants it, for every thread; a hand-made
/// `set_default` / `with_default` can find a callsite cached as "never"
/// (a sibling test reached it first) and capture nothing, so a "this is
/// not logged" check passes blind. The helper keeps every callsite open,
/// and `require_target` names each layer the test claims to watch.
#[test]
fn log_capture_goes_through_the_one_helper() {
    let mut offenders = Vec::new();
    let mut helper_sites = 0;
    for src in crate::source_scan::ast::src() {
        for p in &src.test.paths {
            let n = p.segs.len();
            let last = p.segs.last().map(String::as_str).unwrap_or("");
            let own_subscriber = n >= 2
                && matches!(p.segs[n - 2].as_str(), "subscriber" | "dispatcher")
                && matches!(last, "set_default" | "with_default" | "set_global_default");
            let rebuild = last == "rebuild_interest_cache";
            if src.rel == "src/test_log_capture.rs" {
                helper_sites += usize::from(own_subscriber || rebuild);
            } else if own_subscriber || rebuild {
                offenders.push(format!("{}:{}: {}", src.rel, p.line, p.segs.join("::")));
            }
        }
    }
    assert!(
        helper_sites >= 2,
        "the guard saw the helper's own calls ({helper_sites})"
    );
    assert!(
        offenders.is_empty(),
        "capture logs with `crate::test_log_capture::{{capture, capture_with, install}}`, \
         not a hand-made subscriber:\n{}",
        offenders.join("\n")
    );
}

/// "Never waits for spool budget" is proved with `spool::without_waiting`
/// (the budget's queue), never with a deadline: a deadline around delta or
/// file work fails on a slow or loaded host, and passes a short wait.
#[test]
fn spool_budget_waits_are_proved_by_the_queue_not_a_deadline() {
    crate::source_scan::subject::require_defined(
        "spool_budget_waits_are_proved_by_the_queue_not_a_deadline",
        &["without_waiting"],
    );
    let mut offenders = Vec::new();
    for path in rust_files("src") {
        let rel = rel_path(&path);
        if rel.starts_with("src/guards/") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            if !line.contains("time::timeout(") {
                continue;
            }
            let window = lines[i..lines.len().min(i + 7)].join("\n");
            let claims_no_wait = window.contains(".expect(\"")
                && ["wait for spool budget", "waited for budget"]
                    .iter()
                    .any(|w| window.contains(w));
            if claims_no_wait {
                offenders.push(format!("{rel}:{}", i + 1));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "prove a no-wait with crate::deltaglider::spool::without_waiting:\n{}",
        offenders.join("\n")
    );
}

/// A guard reads production text through `source_scan::prod_head`. A cut at the
/// first `#[cfg(test)]` stops at a test-only item inside production code (store.rs
/// line 79) and the guard then scans a few lines.
#[test]
fn guards_read_production_text_through_prod_head() {
    let needles = [
        ["split(\"#[cfg", "(test)]\")"].concat(),
        ["find(\"#[cfg", "(test)]\")"].concat(),
    ];
    let mut offenders = Vec::new();
    let files = crate::source_scan::rust_files("src");
    assert!(files.len() > 100, "the scan found the sources");
    for f in files {
        let rel = crate::source_scan::rel(&f);
        if rel.starts_with("src/source_scan") {
            continue;
        }
        let text = std::fs::read_to_string(&f).unwrap();
        for (n, line) in text.lines().enumerate() {
            if needles.iter().any(|p| line.contains(p.as_str())) {
                offenders.push(format!("{rel}:{}", n + 1));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "read production text with source_scan::prod_head:\n{}",
        offenders.join("\n")
    );
}
