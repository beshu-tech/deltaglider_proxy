// SPDX-License-Identifier: BUSL-1.1

//! Source guards of identity, authorization, rate limits and the write gates.

use crate::source_scan::rust_files;

/// Review B1: what S3 does with no IAM user has ONE derivation
/// (`Config::empty_iam_outcome` → `IamState::from_outcome`). Production
/// code outside `iam/mod.rs` may match on `IamState::Disabled` /
/// `IamState::Legacy`, never build one: a hand-built `Disabled` was how
/// "no pair" turned into open access (N1).
#[test]
fn open_or_legacy_iam_state_is_built_in_one_place() {
    let bad = crate::source_scan::ast::outside(&["src/iam/mod.rs"], |src| {
        open_or_legacy_state_values(&src.prod)
            .into_iter()
            .map(|(n, what)| format!("{n}: {what}"))
            .collect()
    });
    assert!(
        bad.is_empty(),
        "IamState built by hand:\n{}",
        bad.join("\n")
    );
}

/// `(line, what)` of every VALUE `IamState::Disabled` or
/// `IamState::Legacy` in `f`: a unit use, a call (`Legacy(pair)`), a
/// function pointer (`.map(IamState::Legacy)`). A pattern (a `match`
/// arm, `if let`, `let .. else`, `matches!`) is no value, wherever it
/// stands in the file; the old scan told them apart by `=>` and a few
/// words on the same line.
fn open_or_legacy_state_values(f: &crate::source_scan::ast::Facts) -> Vec<(usize, String)> {
    f.paths
        .iter()
        .filter(|p| p.expr && p.segs.len() >= 2)
        .filter(|p| {
            let n = p.segs.len();
            p.segs[n - 2] == "IamState" && matches!(p.segs[n - 1].as_str(), "Disabled" | "Legacy")
        })
        .map(|p| (p.line, p.segs[p.segs.len() - 2..].join("::")))
        .collect()
}

#[test]
fn the_iam_state_guard_sees_an_arm_that_builds_open_access() {
    use crate::source_scan::ast::parse;
    let n = |t: &str| open_or_legacy_state_values(&parse("f.rs", t).prod).len();
    assert_eq!(
        n("fn f() { let s = match k { None => IamState::Disabled, _ => x }; }"),
        1
    );
    assert_eq!(n("fn f() { let s = IamState::Legacy(pair); }"), 1);
    assert_eq!(
        n("fn f() { let s = pair.map(IamState::Legacy); }"),
        1,
        "function pointer"
    );
    // The old scan skipped any line with `if let` or `matches!(`, so a
    // value built on such a line passed.
    assert_eq!(
        n("fn f() { let s = if let Some(p) = pair { IamState::Legacy(p) } else { IamState::Disabled }; }"),
        2
    );
    assert_eq!(n("fn f() { let b = matches!(s, IamState::Disabled); }"), 0);
    assert_eq!(
        n("fn f() { match s { IamState::Disabled => 1, IamState::Legacy(_) => 2, _ => 3 }; }"),
        0
    );
    assert_eq!(n("fn f() { if let IamState::Legacy(a) = &s {} }"), 0);
    assert_eq!(n("fn f() { // IamState::Disabled\n }"), 0);
}

/// A lockout answer names the wait (`Blocked`: 429, `Retry-After`, the
/// reason). A guard site that drops it with `Err(_)` sends a bare page.
#[test]
fn a_rate_limit_guard_site_keeps_the_lockout_answer() {
    let needle = ["RateLimitGuard::", "enter"].concat();
    let dropped = ["Err(", "_)"].concat();
    let files = rust_files("src");
    let (mut sites, mut offenders) = (0, Vec::new());
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            if !line.contains(needle.as_str()) || line.trim_start().starts_with("//") {
                continue;
            }
            sites += 1;
            let window = &lines[i..(i + 15).min(lines.len())];
            if window.iter().any(|l| l.contains(dropped.as_str())) {
                offenders.push(format!("{}:{}", file.display(), i + 1));
            }
        }
    }
    assert!(sites >= 8, "scan found the guard sites ({sites})");
    assert!(
        offenders.is_empty(),
        "answer a lockout with the Blocked value (into_response / \
         into_html_response), not a hand-written page:\n{}",
        offenders.join("\n")
    );
}

/// P7.1: the request principal is an `Arc<AuthenticatedUser>` in the
/// request extensions, read and written only through
/// `iam::request_principal` / `iam::insert_request_principal`. A reader
/// that names another type (`get::<AuthenticatedUser>()`) finds nothing,
/// and "no principal" means "not checked" to the authorization
/// middleware and the s3s identity hook. Production and test code alike:
/// a test that read the wrong slot compared nothing.
#[test]
fn the_request_principal_slot_has_one_reader_and_one_writer() {
    let mut bad = Vec::new();
    for src in crate::source_scan::ast::src()
        .iter()
        .chain(crate::source_scan::ast::tests())
    {
        if src.rel == "src/iam/types.rs" {
            continue;
        }
        for f in [&src.prod, &src.test] {
            for n in typed_principal_slot_uses(f) {
                bad.push(format!("{}:{n}", src.rel));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "read the principal through iam::request_principal:\n{}",
        bad.join("\n")
    );
}

/// Lines of `get::<..AuthenticatedUser..>` / `get_mut` / `remove` /
/// `insert` calls in `f`: a typed access of the extensions slot that
/// names the wrong type. The turbofish may hold a path
/// (`crate::iam::AuthenticatedUser`), sit on its own line, or be an
/// `Arc<..>` of it. The old scan was a regex over one line.
fn typed_principal_slot_uses(f: &crate::source_scan::ast::Facts) -> Vec<usize> {
    f.calls
        .iter()
        .filter(|c| {
            matches!(
                c.segs.last().unwrap_or(&c.name).as_str(),
                "get" | "get_mut" | "remove" | "insert"
            )
        })
        .filter(|c| c.generics.iter().any(|g| g == "AuthenticatedUser"))
        .map(|c| c.line)
        .collect()
}

#[test]
fn the_principal_slot_guard_sees_paths_and_split_turbofish() {
    use crate::source_scan::ast::parse;
    let n = |t: &str| typed_principal_slot_uses(&parse("f.rs", t).prod).len();
    assert_eq!(
        n("fn f() { req.extensions.get::<AuthenticatedUser>(); }"),
        1
    );
    assert_eq!(
        n("fn f() { cx.extensions_mut().get::<crate::iam::AuthenticatedUser>(); }"),
        1
    );
    // A split turbofish and an Arc: the one-line regex passed both.
    assert_eq!(
        n("fn f() { e.get::<\n    std::sync::Arc<AuthenticatedUser>,\n>(); }"),
        1
    );
    assert_eq!(
        n("fn f() { crate::iam::request_principal(&req.extensions); }"),
        0
    );
    assert_eq!(n("fn f() { req.extensions.get::<Other>(); }"), 0);
}

/// P7.1: a request never deep-copies a principal. The IAM index builds
/// one per user (`IamIndex::principal`) and the bootstrap principal is
/// built once per key (`AuthenticatedUser::bootstrap_shared`); only the
/// index build converts an `IamUser`.
#[test]
fn requests_share_principals_never_build_them() {
    let mut bad = Vec::new();
    for src in crate::source_scan::ast::src() {
        for (n, what) in principal_builds(src) {
            bad.push(format!("{}:{n}: {what}", src.rel));
        }
    }
    assert!(
        bad.is_empty(),
        "per-request principal build:\n{}",
        bad.join("\n")
    );
}

/// `(line, what)` of the builds of an `AuthenticatedUser` in `src`
/// outside their one home: `AuthenticatedUser::from(..)` (home
/// `src/iam/mod.rs`) and `::bootstrap(..)` (home `src/iam/types.rs`).
/// A path call under any name the type was imported as (`use .. as AU`),
/// split over lines, or as `<AuthenticatedUser as From<_>>::from`, counts;
/// the old scan took the text `AuthenticatedUser::from(` on one line.
fn principal_builds(src: &crate::source_scan::ast::Source) -> Vec<(usize, String)> {
    let f = &src.prod;
    let mut names = vec!["AuthenticatedUser".to_string()];
    names.extend(
        f.paths
            .iter()
            .filter(|p| p.segs.last().is_some_and(|s| s == "AuthenticatedUser"))
            .filter_map(|p| p.alias.clone()),
    );
    let mut out = Vec::new();
    for c in f.calls.iter().filter(|c| !c.method && c.segs.len() >= 2) {
        let ty = &c.segs[c.segs.len() - 2];
        let leaf = &c.segs[c.segs.len() - 1];
        if !names.contains(ty) {
            continue;
        }
        let home = match leaf.as_str() {
            "from" => "src/iam/mod.rs",
            "bootstrap" => "src/iam/types.rs",
            _ => continue,
        };
        if src.rel != home {
            out.push((c.line, format!("{ty}::{leaf}(..)")));
        }
    }
    out
}

#[test]
fn the_principal_guard_sees_aliases_and_qualified_forms() {
    use crate::source_scan::ast::parse;
    let n = |rel: &str, t: &str| principal_builds(&parse(rel, t)).len();
    assert_eq!(n("src/x.rs", "fn f() { AuthenticatedUser::from(u); }"), 1);
    assert_eq!(
        n("src/iam/mod.rs", "fn f() { AuthenticatedUser::from(u); }"),
        0
    );
    assert_eq!(
        n(
            "src/iam/mod.rs",
            "fn f() { AuthenticatedUser::bootstrap(k); }"
        ),
        1
    );
    // Bypasses of the old one-line text scan: a line break, an alias,
    // the qualified-trait form, a full path.
    assert_eq!(
        n("src/x.rs", "fn f() { AuthenticatedUser\n    ::from(u); }"),
        1
    );
    assert_eq!(
        n(
            "src/x.rs",
            "use crate::iam::AuthenticatedUser as AU;\nfn f() { AU::from(u); }"
        ),
        1
    );
    assert_eq!(
        n(
            "src/x.rs",
            "fn f() { <AuthenticatedUser as From<IamUser>>::from(u); }"
        ),
        1
    );
    assert_eq!(
        n(
            "src/x.rs",
            "fn f() { crate::iam::AuthenticatedUser::from(u); }"
        ),
        1
    );
    assert_eq!(
        n("src/x.rs", "fn f() { // AuthenticatedUser::from(u)\n }"),
        0
    );
}

/// Review B5: a permission's condition block is parsed in ONE place,
/// `iam::permissions::parse_conditions`, which save-time validation and
/// the policy build share; a second parser would drift from it.
#[test]
fn condition_blocks_are_parsed_by_the_one_rule() {
    let mut bad = Vec::new();
    for src in crate::source_scan::ast::src() {
        for (n, func) in condition_block_parsers(src) {
            if !(src.rel == "src/iam/permissions.rs" && func == "parse_conditions") {
                bad.push(format!("{}:{n} (in fn {func})", src.rel));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "parse an iam-rs ConditionBlock only in iam::permissions::parse_conditions:\n{}",
        bad.join("\n")
    );
}

/// `(line, enclosing fn)` of every deserialisation into an iam-rs
/// `ConditionBlock` in `src`: a `from_value`/`from_str`/`from_slice`/
/// `from_reader`/`parse`/`deserialize` call that names the type in its
/// turbofish, or any such call in a fn that spells the type (a typed
/// `let`). The old scan counted the text `ConditionBlock>(` per file and
/// allowed one, so a second parser in `permissions.rs` or a typed `let`
/// elsewhere passed.
fn condition_block_parsers(src: &crate::source_scan::ast::Source) -> Vec<(usize, String)> {
    const PARSE: [&str; 6] = [
        "from_value",
        "from_str",
        "from_slice",
        "from_reader",
        "parse",
        "deserialize",
    ];
    let f = &src.prod;
    let spells = |func: usize| {
        f.paths
            .iter()
            .any(|p| p.func == func && p.segs.last().is_some_and(|s| s == "ConditionBlock"))
    };
    f.calls
        .iter()
        .filter(|c| PARSE.contains(&c.segs.last().unwrap_or(&c.name).as_str()))
        .filter(|c| c.generics.iter().any(|g| g == "ConditionBlock") || spells(c.func))
        .map(|c| (c.line, src.fn_name(c.func).to_string()))
        .collect()
}

#[test]
fn the_condition_block_guard_sees_a_second_parser() {
    use crate::source_scan::ast::parse;
    let n = |t: &str| condition_block_parsers(&parse("f.rs", t)).len();
    assert_eq!(
        n("fn parse_conditions() { serde_json::from_value::<iam_rs::ConditionBlock>(v); }"),
        1
    );
    // Bypasses of the text count: a typed `let` and a split turbofish.
    assert_eq!(
        n("fn other() { let b: ConditionBlock = serde_json::from_value(v).unwrap(); }"),
        1
    );
    assert_eq!(
        n("fn other() { serde_json::from_str::<\n    iam_rs::ConditionBlock,\n>(s); }"),
        1
    );
    // The type named without a parse (an evaluation) is not a parser.
    assert_eq!(n("fn eval(b: &ConditionBlock) { b.len(); }"), 0);
}

/// Review B2: a rate-limit success clears only the account whose
/// secret the same fn proved: `record_proven()` follows an
/// `enter_with_account(` and a secret check in its fn. Nothing clears a
/// per-IP count (`RateLimiter::record_success` is gone).
#[test]
fn a_rate_limit_success_follows_a_proven_secret() {
    let mut sites = 0;
    let mut bad = Vec::new();
    for src in crate::source_scan::ast::src() {
        if src.rel == "src/rate_limiter.rs" {
            continue;
        }
        for c in src.prod.calls_named("record_proven") {
            sites += 1;
            if !proven_before(&src.prod, c) {
                bad.push(format!("{}:{}", src.rel, c.line));
            }
        }
    }
    assert!(sites >= 3, "the scan found the proven sign-ins ({sites})");
    assert!(
        bad.is_empty(),
        "record_proven() without an account guard and a secret check before it in its fn: {bad:?}"
    );
}

/// Is there, in the fn of `c` and before it, an `enter_with_account(..)`
/// AND a secret check (`bcrypt::verify`, `iam_user_secret_valid`,
/// `probe_key`)? A mention in a comment or a string is no call, and a
/// call in an earlier fn is no proof (the old scan took the text between
/// the last `fn ` and the call).
fn proven_before(f: &crate::source_scan::ast::Facts, c: &crate::source_scan::ast::Call) -> bool {
    let before = |name: &str| {
        f.calls_named(name)
            .any(|o| o.func == c.func && o.pos < c.pos)
    };
    before("enter_with_account")
        && (f.calls.iter().any(|o| {
            o.func == c.func
                && o.pos < c.pos
                && o.segs.len() >= 2
                && o.segs[o.segs.len() - 2] == "bcrypt"
                && o.segs[o.segs.len() - 1] == "verify"
        }) || before("iam_user_secret_valid")
            || before("probe_key")
            || before("prove_current_password"))
}

#[test]
fn the_proven_secret_guard_needs_the_checks_in_the_same_fn() {
    use crate::source_scan::ast::parse;
    let n = |t: &str| {
        let s = parse("f.rs", t);
        s.prod
            .calls_named("record_proven")
            .filter(|c| !proven_before(&s.prod, c))
            .count()
    };
    let ok = "fn a() { g.enter_with_account(x); bcrypt::verify(p, h); g.record_proven(); }";
    assert_eq!(n(ok), 0);
    assert_eq!(
        n("fn a() { g.enter_with_account(x); g.record_proven(); }"),
        1,
        "no secret check"
    );
    // The checks sit in the fn above: the text between `fn ` and the call held none.
    assert_eq!(
        n("fn a() { g.enter_with_account(x); bcrypt::verify(p, h); }\nfn b() { g.record_proven(); }"),
        1
    );
    // A comment that names the checks.
    assert_eq!(
        n("fn a() { // enter_with_account( bcrypt::verify(\n g.record_proven(); }"),
        1
    );
}

/// E10/F8: an HTTP handler that checks a secret (`bcrypt::verify`,
/// `probe_key`) enters a `RateLimitGuard` BEFORE the check, in the same fn.
/// A new password oracle without a lockout fails here. The check fns
/// themselves are not handlers. `iam_user_secret_valid` is no longer in this
/// list: it takes `&RateLimitGuard`, so the compiler refuses a call without one.
#[test]
fn every_secret_check_in_a_handler_enters_a_rate_limit_guard_first() {
    crate::source_scan::subject::require_defined(
        "every_secret_check_in_a_handler_enters_a_rate_limit_guard_first",
        &[
            "iam_user_secret_valid",
            "probe_key",
            "RateLimitGuard",
            "RateLimitGuard::enter",
        ],
    );
    let checks = ["bcrypt::verify(", "probe_key("];
    let mut sites = 0;
    for (file, text) in crate::source_scan::prod_sources("src/api") {
        let prod = crate::source_scan::prod_text(&text);
        for check in checks {
            for (at, _) in prod.match_indices(check) {
                let fn_start = prod[..at].rfind("fn ").unwrap_or(0);
                let head = &prod[fn_start..at];
                if head.trim_end() == "fn" {
                    continue; // the definition of the check fn
                }
                sites += 1;
                // A guard taken as a parameter was entered by the caller.
                assert!(
                    head.contains("RateLimitGuard::enter") || head.contains("RateLimitGuard<"),
                    "{file}: `{check}` without a RateLimitGuard before it in its fn"
                );
            }
        }
    }
    assert!(sites >= 3, "the scan found the secret checks ({sites})");
}

/// E10/F35: `triggered_by` is a display label (a user name, an OIDC name
/// claim: free text). No admin handler decides ownership by comparing it;
/// they compare the stored principal (`maintenance::principal::may_cancel`).
#[test]
fn no_handler_authorises_by_a_display_name() {
    crate::source_scan::subject::require_defined(
        "no_handler_authorises_by_a_display_name",
        &["MaintenanceJobView::triggered_by"],
    );
    let mut offenders = Vec::new();
    for (file, text) in crate::source_scan::prod_sources("src/api") {
        let prod = crate::source_scan::prod_text(&text);
        for (i, line) in prod.lines().enumerate() {
            let compares = line.contains("==") || line.contains("!=");
            if compares && (line.contains("triggered_by") || line.contains(".label()")) {
                offenders.push(format!("{file}:{}: {}", i + 1, line.trim()));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "authorise by principal, not by display label:\n{}",
        offenders.join("\n")
    );
}

/// E10/F35, the page side: the browser shows Cancel from the server's
/// `may_cancel`. It never compares `triggered_by` (a display label) with
/// the name of the signed-in user.
#[test]
fn the_ui_never_authorises_by_a_display_name() {
    let mut offenders = Vec::new();
    for ext in ["ts", "tsx"] {
        for path in crate::source_scan::files("demo/s3-browser/ui/src", ext) {
            let file = crate::source_scan::rel(&path);
            if file.contains("/__tests__/") || file.contains(".test.") {
                continue;
            }
            for (i, line) in crate::source_scan::read(&file).lines().enumerate() {
                let compares = line.contains("==") || line.contains("!=");
                let names_a_user = line.contains("identity")
                    || line.contains("user.name")
                    || line.contains("canCancel");
                if line.contains("triggered_by") && compares && names_a_user {
                    offenders.push(format!("{file}:{}: {}", i + 1, line.trim()));
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "decide a cancel from the server's `may_cancel`, not from a name:\n{}",
        offenders.join("\n")
    );
}

/// Review A14 and the open-access confirmation: every admin path that can
/// remove IAM users decides `check_user_removal` (directly, through
/// `import_lockout_check`, or `keep_credential` for the restore) BEFORE the
/// write, in the same function. A bare `check_lockout` does not count: it
/// does not ask before access opens. The config path is judged by its gate.
#[test]
fn every_user_removing_path_checks_the_lockout_rule_first() {
    let mut sites = 0;
    let mut bad = Vec::new();
    for src in crate::source_scan::ast::src() {
        if !src.rel.starts_with("src/api/") {
            continue;
        }
        for (n, what) in user_removals_without_lockout(src) {
            bad.push(format!("{}:{n}: `{what}`", src.rel));
        }
        sites += user_removal_calls(&src.prod).count();
    }
    assert!(
        sites >= 4,
        "the scan found the user-removing sites ({sites})"
    );
    assert!(
        bad.is_empty(),
        "a user-removing call without a lockout decision before it in its fn:\n{}",
        bad.join("\n")
    );
}

fn user_removal_calls(
    f: &crate::source_scan::ast::Facts,
) -> impl Iterator<Item = &crate::source_scan::ast::Call> {
    ["delete_user", "reconcile_declarative_iam", "restore_iam"]
        .into_iter()
        .flat_map(|w| f.calls_named(w))
}

/// `(line, call)` of the user-removing calls of `src` (`delete_user`,
/// `reconcile_declarative_iam`, `restore_iam`) with no lockout decision
/// before them in their fn: a call of `check_user_removal` /
/// `import_lockout_check` / `config_lockout_refusal`, or a use of `keep_credential`. The old scan took
/// the text between the last `fn ` and the call, so a comment or a
/// string that named the check passed.
fn user_removals_without_lockout(src: &crate::source_scan::ast::Source) -> Vec<(usize, String)> {
    let f = &src.prod;
    user_removal_calls(f)
        .filter(|c| {
            let call = |name: &str| {
                f.calls_named(name)
                    .any(|o| o.func == c.func && o.pos < c.pos)
            };
            let allow = f.paths.iter().any(|p| {
                p.func == c.func
                    && p.line <= c.line
                    && p.segs.last().is_some_and(|s| s == "keep_credential")
            }) || f
                .fields
                .iter()
                .any(|x| x.func == c.func && x.line <= c.line && x.name == "keep_credential");
            !(call("check_user_removal")
                || call("config_lockout_refusal")
                || call("import_lockout_check")
                || allow)
        })
        .map(|c| (c.line, c.name.clone()))
        .collect()
}

#[test]
fn the_lockout_guard_ignores_comments_and_earlier_fns() {
    use crate::source_scan::ast::parse;
    let n = |t: &str| user_removals_without_lockout(&parse("src/api/x.rs", t)).len();
    assert_eq!(
        n("fn a() { check_user_removal(b, a, ok)?; db.delete_user(1); }"),
        0
    );
    assert_eq!(n("fn a() { db.delete_user(1); }"), 1);
    // The lockout rule alone does not ask before access opens.
    assert_eq!(n("fn a() { check_lockout(b, a)?; db.delete_user(1); }"), 1);
    assert_eq!(n("fn a() { db.restore_iam(z, keep_credential); }"), 0);
    // The text scan accepted a comment or a string that names the check.
    assert_eq!(
        n("fn a() { // check_user_removal(\n db.delete_user(1); }"),
        1,
        "comment"
    );
    assert_eq!(
        n("fn a() { let _s = \"check_user_removal(\"; db.delete_user(1); }"),
        1,
        "string"
    );
    // The check sits in the fn above.
    assert_eq!(
        n("fn a() { check_user_removal(b, a, ok); }\nfn b() { db.delete_user(1); }"),
        1
    );
}

/// #220 T7: in the config write pipeline only `would_lock_out` calls the
/// lockout rule, and the apply and the dry run both reach it.
#[test]
fn only_would_lock_out_decides_a_config_lockout() {
    let mut rule_calls = 0;
    let mut bad = Vec::new();
    for src in crate::source_scan::ast::src() {
        if !src.rel.starts_with("src/api/admin/config/") {
            continue;
        }
        for c in src.prod.calls_named("check_lockout") {
            rule_calls += 1;
            let ok = src.rel.ends_with("/transition.rs") && src.fn_name(c.func) == "would_lock_out";
            if !ok {
                bad.push(format!(
                    "{}:{}: in `{}`",
                    src.rel,
                    c.line,
                    src.fn_name(c.func)
                ));
            }
        }
    }
    assert!(
        rule_calls >= 1,
        "the scan found the rule calls ({rule_calls})"
    );
    assert!(
        bad.is_empty(),
        "decide a lockout in would_lock_out:\n{}",
        bad.join("\n")
    );
    let callers = |name: &str| -> Vec<String> {
        crate::source_scan::ast::src()
            .iter()
            .filter(|s| s.rel.starts_with("src/api/admin/config/"))
            .flat_map(|s| {
                s.prod
                    .calls_named(name)
                    .map(|c| s.fn_name(c.func).to_string())
                    .collect::<Vec<_>>()
            })
            .collect()
    };
    assert_eq!(callers("would_lock_out"), ["config_lockout_refusal"]);
    let mut sites = callers("config_lockout_refusal");
    sites.sort();
    assert_eq!(sites, ["commit_iam", "dry_run_lockout"]);
    assert_eq!(callers("dry_run_lockout"), ["dry_run_gates"]);
}

/// A declarative reconcile writes the `auth_providers` table, and the
/// login flow reads the in-memory `ExternalAuthManager`. Every admin
/// file that reconciles must rebuild it, or a provider disabled in YAML
/// keeps logging users in (B006).
#[test]
fn declarative_reconcile_rebuilds_the_live_providers() {
    let mut reconcilers = 0;
    let mut bad = Vec::new();
    for src in crate::source_scan::ast::src() {
        if !src.rel.starts_with("src/api/admin/") {
            continue;
        }
        let f = &src.prod;
        if f.calls_named("reconcile_declarative_iam").next().is_some() {
            reconcilers += 1;
            if f.calls_named("rebuild_external_auth").next().is_none()
                && f.calls_named("publish_provider_set").next().is_none()
            {
                bad.push(src.rel.clone());
            }
        }
    }
    assert!(reconcilers >= 2, "the scan found the reconcile call sites");
    assert!(
        bad.is_empty(),
        "{bad:?} reconcile declarative IAM without rebuilding the providers"
    );
}

/// The calls that ask IAM about a client resource.
const IAM_CHECKS: [&str; 4] = [
    "can_with_context",
    "can",
    "user_can_see_listed_key",
    // The folder-wide read that gates the delta facts: a caller that may
    // read the folder by policy still must not learn about a key that a rule refuses.
    "can_read_whole_prefix",
];

/// The calls that ask the admission rules, with the files where each
/// counts (`refusal` is also the name of other gates).
const ADMISSION_CHECKS: [(&str, &[&str]); 5] = [
    ("admission_refusal", &[]),
    ("may_refuse_in_folder", &[]),
    ("lists_key", &[]),
    ("list_refusal", &[]),
    (
        "refusal",
        &[
            "src/api/admin/objects.rs",
            "src/api/handlers/form_post.rs",
            "src/api/admin/config/trace.rs",
        ],
    ),
];

/// (file, function, why it need not ask the rules in its own body).
const NO_ADMISSION_CHECK: &[(&str, &str, &str)] = &[
    (
        "src/iam/decision.rs",
        "authorize",
        "the key of the request line: the admission middleware (and the trace) ran the chain on it first",
    ),
    (
        "src/iam/decision.rs",
        "list_decision",
        "the LIST of the request line, from `authorize`; the list filter adds the rules per key",
    ),
    (
        "src/iam/decision.rs",
        "deciding_rules",
        "explains a decision of `authorize` for the trace; it decides nothing",
    ),
    (
        "src/iam/permissions.rs",
        "can_list_prefix_with_context",
        "a pure IAM predicate; the list filter (iam/listing.rs) adds the rules",
    ),
    (
        "src/iam/permissions.rs",
        "user_can_see_listed_key",
        "a pure IAM predicate; its callers (list filter, ListMultipartUploads) add `lists_key`",
    ),
    (
        "src/iam/permissions.rs",
        "user_can_see_common_prefix",
        "a pure IAM predicate; the list filter (iam/listing.rs) adds the rules",
    ),
    (
        "src/iam/types.rs",
        "can_read_whole_prefix",
        "a pure IAM predicate; its one caller `Reader::narrow` also asks `may_refuse_in_folder`",
    ),
    (
        "src/iam/permissions.rs",
        "may_attempt_batch_delete",
        "a bucket-level gate; DeleteObjects asks `admission_refusal` for each key",
    ),
    (
        "src/api/handlers/form_post.rs",
        "form_write_allowed",
        "a pure IAM predicate of the form key; its callers are in ASKED_BY_CALLER or ask `refusal`",
    ),
];

/// Functions that take the admission answer from their caller: every
/// caller must ask the rules itself.
const ASKED_BY_CALLER: &[(&str, &str, &str)] = &[
    (
        "src/s3_adapter_s3s/copy.rs",
        "check_copy_source_access_s3s",
        "takes the `Refusal` of the source as an argument",
    ),
    (
        "src/api/handlers/form_post.rs",
        "authenticate_form_post",
        "its one caller asks `ResourceRules::refusal` for the form key right after",
    ),
];

/// The IAM checks of [`unasked_functions`]: [`IAM_CHECKS`] and the form
/// write check (`form_post::form_write_allowed`), which the trace also asks.
const RESOURCE_CHECKS: [&str; 5] = [
    IAM_CHECKS[0],
    IAM_CHECKS[1],
    IAM_CHECKS[2],
    IAM_CHECKS[3],
    "form_write_allowed",
];

/// The functions of `src` that call an IAM check and no admission check.
fn unasked_functions(src: &crate::source_scan::ast::Source) -> Vec<String> {
    let callers: std::collections::BTreeSet<usize> = RESOURCE_CHECKS
        .iter()
        .flat_map(|name| src.prod.calls_named(name).map(|c| c.func))
        .collect();
    callers
        .into_iter()
        .filter(|&func| {
            !ADMISSION_CHECKS.iter().any(|(name, files)| {
                (files.is_empty() || files.contains(&src.rel.as_str()))
                    && src.prod.calls_named(name).any(|c| c.func == func)
            })
        })
        .map(|func| src.fn_name(func).to_string())
        .collect()
}

/// A function that asks IAM about a client resource also asks the
/// admission rules in its own body, so a new authorization point cannot
/// skip them. A function that must not is named with its reason.
#[test]
fn every_function_that_authorizes_a_resource_asks_the_admission_rules() {
    let mut bad = Vec::new();
    let mut named = std::collections::BTreeSet::new();
    for src in crate::source_scan::ast::src() {
        for name in unasked_functions(src) {
            let known = NO_ADMISSION_CHECK
                .iter()
                .chain(ASKED_BY_CALLER)
                .find(|(file, f, _)| *file == src.rel && *f == name);
            match known {
                Some(entry) => {
                    named.insert(entry.1);
                }
                None => bad.push(format!("{}::{name}", src.rel)),
            }
        }
    }
    assert!(
        bad.is_empty(),
        "these functions ask IAM about a resource and never the admission rules (add the \
         check, or name the function in NO_ADMISSION_CHECK / ASKED_BY_CALLER with the \
         reason):\n{}",
        bad.join("\n")
    );
    for (_, name, _) in NO_ADMISSION_CHECK.iter().chain(ASKED_BY_CALLER) {
        assert!(
            named.contains(name),
            "`{name}` no longer asks IAM: remove it from the lists"
        );
    }
    // A function that takes the answer from its caller: every caller asks.
    for (_, callee, _) in ASKED_BY_CALLER {
        let mut callers = 0;
        for src in crate::source_scan::ast::src() {
            for call in src.prod.calls_named(callee) {
                callers += 1;
                assert!(
                    ADMISSION_CHECKS.iter().any(|(name, files)| {
                        (files.is_empty() || files.contains(&src.rel.as_str()))
                            && src.prod.calls_named(name).any(|c| c.func == call.func)
                    }),
                    "{}::{} calls {callee} and never asks the admission rules",
                    src.rel,
                    src.fn_name(call.func)
                );
            }
        }
        assert!(
            callers > 0,
            "{callee} has no caller: remove it from the list"
        );
    }
    // LISTs (the S3 LIST, ListMultipartUploads) filter through the rules too.
    for rel in [
        "src/s3_adapter_s3s/list.rs",
        "src/s3_adapter_s3s/multipart.rs",
    ] {
        let text =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/").to_string() + rel)
                .expect("list file");
        assert!(
            text.contains("request_rules("),
            "{rel} ignores the admission rules"
        );
    }
}

/// Files where a CLIENT writes: they take the strict key gate
/// (`WriteOrigin::Client`), never the job gate.
const CLIENT_WRITE_FILES: &[&str] = &[
    "src/api/admin/objects.rs",
    "src/maintenance/bulk_copy.rs",
    "src/api/handlers/form_post.rs",
    "src/api/handlers/object_helpers.rs",
    "src/deltaglider/engine/conditional.rs",
    "src/s3_adapter_s3s/copy.rs",
    "src/s3_adapter_s3s/multipart.rs",
    "src/s3_adapter_s3s/object.rs",
];

/// Files of background jobs that copy keys that already exist: they take
/// the destination's own rule (`WriteOrigin::Job`), never the client gate.
const JOB_WRITE_FILES: &[&str] = &[
    "src/deltaglider/engine/rewrite.rs",
    "src/lifecycle/worker.rs",
    "src/maintenance/backfill.rs",
    "src/maintenance/migrate.rs",
    "src/replication/event_consumer.rs",
    "src/replication/parity.rs",
    "src/replication/worker.rs",
];

/// The production text of `rel`: everything before its first `#[cfg(test)]`.
fn production_text(rel: &str) -> String {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/").to_string() + rel)
        .unwrap_or_else(|e| panic!("{rel}: {e}"));
    crate::source_scan::prod_head(&text)
}

/// The write gate of a key follows who writes: a client entry point never
/// names the job gate and a job never names the client gate, so a client
/// write cannot slip in through the lenient rule.
#[test]
fn client_entry_points_use_the_client_write_gate() {
    crate::source_scan::subject::require_defined(
        "client_entry_points_use_the_client_write_gate",
        &["WriteOrigin", "WriteOrigin::Job", "WriteOrigin::Client"],
    );
    for rel in CLIENT_WRITE_FILES {
        let text = production_text(rel);
        assert!(
            !text.contains("WriteOrigin::Job"),
            "{rel} is a client entry point: it takes `WriteOrigin::Client`"
        );
    }
    for rel in [
        "src/maintenance/bulk_copy.rs",
        "src/api/handlers/object_helpers.rs",
        "src/s3_adapter_s3s/multipart.rs",
    ] {
        assert!(
            production_text(rel).contains("WriteOrigin::Client"),
            "{rel} names no write gate"
        );
    }
    for rel in JOB_WRITE_FILES {
        let text = production_text(rel);
        assert!(
            !text.contains("WriteOrigin::Client"),
            "{rel} is a background job: it takes `WriteOrigin::Job`"
        );
    }
    for rel in [
        "src/maintenance/migrate.rs",
        "src/replication/worker.rs",
        "src/lifecycle/worker.rs",
    ] {
        assert!(
            production_text(rel).contains("WriteOrigin::Job"),
            "{rel} names no write gate"
        );
    }
}

/// The scan flags a function that asks IAM and not the rules, and passes
/// one that asks both.
#[test]
fn the_admission_scan_sees_a_missing_check() {
    let missing = "fn delete_all(user: &U) { user.can_with_context(a, b, c, d); }\n\
                   fn fine(user: &U, r: &R) { user.can_with_context(a, b, c, d); admission_refusal(r); }\n\
                   fn other(g: &G) { g.refusal(); }\n\
                   fn facts(u: &U) { u.can_read_whole_prefix(a, b); }\n\
                   fn facts_ok(u: &U, r: &R) { u.can_read_whole_prefix(a, b); r.may_refuse_in_folder(c); }\n";
    let src = crate::source_scan::ast::parse("src/s3_adapter_s3s/object.rs", missing);
    assert_eq!(
        unasked_functions(&src),
        vec!["delete_all".to_string(), "facts".to_string()]
    );
    // `refusal` counts only in the files that use the rules' own method.
    let wrong_file = "fn f(u: &U, g: &G) { u.can(a, b, c); g.refusal(); }";
    let src = crate::source_scan::ast::parse("src/spool.rs", wrong_file);
    assert_eq!(unasked_functions(&src), vec!["f".to_string()]);
    let right_file = crate::source_scan::ast::parse("src/api/admin/objects.rs", wrong_file);
    assert!(unasked_functions(&right_file).is_empty());
}

/// The write permit (`maintenance::gate::Admitted`) has ONE constructor
/// outside tests: the private `Admitted::new`, which only the admissions
/// call (`admit_buckets`, `AppState::admit`, the delete job's
/// `WriteGate::admit_page`) and the one named internal permit
/// (`Admitted::job_hold`, placed by `job_holds_are_named_only_by_the_holding_jobs`).
#[test]
fn admitted_has_one_constructor() {
    let gate = crate::source_scan::ast::src()
        .iter()
        .find(|s| s.rel == "src/maintenance/gate.rs")
        .expect("gate.rs");
    assert_eq!(
        permit_makers(gate),
        // `for_test_buckets`: the memory-bound test binary only (feature `test-support`).
        [
            "admit",
            "admit_buckets",
            "admit_page",
            "for_test_buckets",
            "job_hold"
        ],
        "Admitted::new has a new caller"
    );
    let mut sites = Vec::new();
    for src in crate::source_scan::ast::src() {
        sites.extend(
            admitted_literals(&src.prod)
                .into_iter()
                .map(|n| format!("{}:{n}", src.rel)),
        );
    }
    assert_eq!(sites.len(), 1, "Admitted built at {sites:?}");
    assert!(
        sites[0].starts_with("src/maintenance/gate.rs:"),
        "{sites:?}"
    );
}

/// The production fns of `src` that call `Admitted::new` (or `Self::new`
/// inside `impl Admitted`: the only `Self::new` of gate.rs).
fn permit_makers(src: &crate::source_scan::ast::Source) -> Vec<String> {
    let mut makers: Vec<String> = src
        .prod
        .calls
        .iter()
        .filter(|c| !c.method && c.segs.len() == 2 && c.segs[1] == "new")
        .filter(|c| c.segs[0] == "Admitted" || c.segs[0] == "Self")
        .map(|c| src.fn_name(c.func).to_string())
        .collect();
    makers.sort();
    makers.dedup();
    makers
}

#[test]
fn the_permit_maker_scan_sees_a_new_caller() {
    let src = crate::source_scan::ast::parse(
        "src/maintenance/gate.rs",
        "impl Admitted { fn new() -> Self { todo!() } fn job_hold() -> Self { Self::new() } }\n\
         fn sneak() -> Admitted { Admitted::new() }\n\
         fn other() -> Vec<u8> { Vec::new() }\n\
         #[cfg(test)] fn for_test() -> Admitted { Admitted::new() }",
    );
    assert_eq!(permit_makers(&src), ["job_hold", "sneak"]);
}

/// Lines of every `Admitted { .. }` literal in `f`.
fn admitted_literals(f: &crate::source_scan::ast::Facts) -> Vec<usize> {
    f.struct_lits
        .iter()
        .filter(|l| l.path_last == "Admitted")
        .map(|l| l.line)
        .collect()
}

#[test]
fn the_admitted_guard_sees_a_second_constructor() {
    use crate::source_scan::ast::parse;
    let n = |t: &str| admitted_literals(&parse("f.rs", t).prod).len();
    assert_eq!(
        n("fn a() -> Admitted { Admitted { buckets: v, guards: g } }"),
        1
    );
    assert_eq!(
        n("fn b() { let x = gate::Admitted { buckets, guards }; }"),
        1
    );
    assert_eq!(
        n("#[cfg(test)] fn c() { let x = Admitted { buckets, guards }; }"),
        0
    );
}

/// The IAM primitives that decide a request, a key or a LIST (#213).
const DECISION_CALLS: [&str; 12] = [
    "can",
    "can_with_context",
    "is_explicitly_denied",
    "can_see_bucket",
    "can_read_whole_prefix",
    "has_unrestricted_allow_for_bucket_prefix",
    "may_attempt_batch_delete",
    "list_decision",
    "user_can_see_listed_key",
    "user_can_see_common_prefix",
    "visible_key_prefixes",
    "deny_may_hide_keys_under",
];

/// (file, function, why it may call a [`DECISION_CALLS`] primitive outside `src/iam/decision.rs`).
const OTHER_DECISION_CALLERS: &[(&str, &str, &str)] = &[
    (
        "src/api/admin/auth.rs",
        "bucket_view_session",
        "the busy banner of a bucket: the same bucket visibility as ListBuckets, no request line",
    ),
    (
        "src/api/admin/objects.rs",
        "check",
        "each key of an admin bulk job, checked as the S3 call that the job makes for it",
    ),
    (
        "src/api/admin/objects.rs",
        "may_list",
        "the S3 LIST decision (`list_decision`) of an admin folder walk or key search; each key is filtered after",
    ),
    (
        "src/api/handlers/form_post.rs",
        "form_write_allowed",
        "the key of a form POST is in the body; the request line names only the bucket",
    ),
    (
        "src/s3_adapter_s3s/bucket.rs",
        "list_buckets",
        "ListBuckets filters each bucket of the answer",
    ),
    (
        "src/s3_adapter_s3s/copy.rs",
        "check_copy_source_access_s3s",
        "the copy source is a second resource, in a header",
    ),
    (
        "src/s3_adapter_s3s/object.rs",
        "delete_objects",
        "the keys of DeleteObjects are in the body",
    ),
    (
        "src/s3_adapter_s3s/mod.rs",
        "narrow",
        "the delta facts of a key tell about its folder: a whole-folder read, not a request",
    ),
    (
        "src/s3_adapter_s3s/multipart.rs",
        "list_multipart_uploads",
        "each upload of the answer is a listed key",
    ),
    (
        "src/iam/listing.rs",
        "sees_key",
        "the per-key filter of a LIST that list_decision allowed as filtered",
    ),
    (
        "src/iam/listing.rs",
        "sees_prefix",
        "the per-prefix filter of a LIST that list_decision allowed as filtered",
    ),
    (
        "src/iam/listing.rs",
        "may_hide_under",
        "the per-prefix filter of a LIST that list_decision allowed as filtered",
    ),
    (
        "src/iam/listing.rs",
        "visible_prefixes",
        "the prefixes a filtered LIST may ask the backend for",
    ),
    (
        "src/iam/permissions.rs",
        "can_list_prefix_with_context",
        "a LIST primitive built from the others",
    ),
    (
        "src/iam/permissions.rs",
        "descendant_allow_reaches",
        "a LIST primitive built from the others",
    ),
    (
        "src/iam/permissions.rs",
        "hidden_by_list_deny",
        "a LIST primitive built from the others",
    ),
    (
        "src/iam/permissions.rs",
        "may_attempt_batch_delete",
        "a primitive built from the others",
    ),
    (
        "src/iam/permissions.rs",
        "user_can_see_common_prefix",
        "a LIST primitive built from the others",
    ),
    (
        "src/iam/permissions.rs",
        "user_can_see_listed_key",
        "a LIST primitive built from the others",
    ),
    (
        "src/iam/types.rs",
        "can_read_whole_prefix",
        "the method form of the permissions function of the same name",
    ),
];

/// The callers of [`DECISION_CALLS`] in `src`, as `file::function`.
fn decision_callers(src: &crate::source_scan::ast::Source) -> Vec<String> {
    let mut out: Vec<String> = DECISION_CALLS
        .iter()
        .flat_map(|name| src.prod.calls_named(name).map(|c| c.func))
        .map(|func| format!("{}::{}", src.rel, src.fn_name(func)))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// ONE IAM decision path (#213): the live authorization middleware and the
/// admin trace both call `iam::decision::authorize`, neither asks IAM
/// itself, and no other code decides a request line.
#[test]
fn one_iam_decision_path() {
    let home = ["src/iam/decision.rs"];
    let mut bad = Vec::new();
    let mut authorize_callers = Vec::new();
    let mut seen = Vec::new();
    for src in crate::source_scan::ast::src() {
        if !home.contains(&src.rel.as_str()) {
            for caller in decision_callers(src) {
                let known = OTHER_DECISION_CALLERS
                    .iter()
                    .any(|(file, f, _)| caller == format!("{file}::{f}"));
                if known {
                    seen.push(caller);
                } else {
                    bad.push(caller);
                }
            }
        }
        for call in src.prod.calls_named("authorize") {
            authorize_callers.push(format!("{}::{}", src.rel, src.fn_name(call.func)));
        }
        if matches!(
            src.rel.as_str(),
            "src/iam/middleware.rs" | "src/api/admin/config/trace.rs"
        ) {
            for name in IAM_CHECKS.iter().chain(["can_see_bucket"].iter()) {
                for call in src.prod.calls_named(name) {
                    bad.push(format!(
                        "{}::{} asks `{name}`",
                        src.rel,
                        src.fn_name(call.func)
                    ));
                }
            }
        }
    }
    assert!(
        bad.is_empty(),
        "a second IAM decision path; call `iam::decision::authorize`:\n{}",
        bad.join("\n")
    );
    for (file, f, _) in OTHER_DECISION_CALLERS {
        assert!(
            seen.contains(&format!("{file}::{f}")),
            "`{f}` no longer decides: remove it from the list"
        );
    }
    authorize_callers.sort();
    assert_eq!(
        authorize_callers,
        [
            "src/api/admin/config/trace.rs::live_answer",
            "src/iam/middleware.rs::authorization_middleware",
        ],
        "the live path and the trace call the one decision"
    );
}

/// The decision-path guard sees a second decision, a LIST one included.
#[test]
fn the_decision_path_guard_sees_a_second_list_decision() {
    let n = |code: &str| {
        let src = crate::source_scan::ast::parse("src/api/x.rs", code);
        decision_callers(&src).len()
    };
    assert_eq!(n("fn f(u: &U) { u.is_explicitly_denied(a, b, c, d); }"), 1);
    assert_eq!(
        n("fn f() { permissions::may_attempt_batch_delete(u, b, c); }"),
        1
    );
    assert_eq!(n("fn f(u: &U) { u.can_see_bucket(b); }"), 1);
    assert_eq!(n("fn f(u: &U) { u.can_with_context(a, b, k, c); }"), 1);
    assert_eq!(n("fn f(u: &U) { user_can_see_listed_key(u, b, k, c); }"), 1);
    assert_eq!(n("fn f(u: &U) { u.permissions(); u.is_admin(ip); }"), 0);
}

/// The functions that make an admission verdict or the `$anonymous`
/// principal, and where each may be called outside `src/admission/`.
const ADMISSION_VERDICT_CALLS: [&str; 3] = ["evaluate", "anonymous_grant", "build_anonymous_user"];

/// (file, function, why it may call an [`ADMISSION_VERDICT_CALLS`] function).
const OTHER_ADMISSION_VERDICT_CALLERS: &[(&str, &str, &str)] = &[(
    "src/fuzz_entry.rs",
    "admission_spec",
    "the fuzz harness drives the evaluator itself",
)];

/// A path call of an admission function: unqualified (imported) or through
/// an admission module. `permissions::evaluate` is IAM's own.
fn is_admission_path(call: &crate::source_scan::ast::Call) -> bool {
    !call.method
        && (call.segs.len() == 1
            || call
                .segs
                .iter()
                .any(|s| matches!(s.as_str(), "admission" | "evaluator" | "grant")))
}

/// ONE admission verdict (#220): outside `src/admission/` no code evaluates
/// the chain, grants anonymous access or builds `$anonymous` itself. The
/// middleware and the trace call `admission::middleware::admit` and
/// `admission::anonymous_principal`.
#[test]
fn one_admission_verdict() {
    let mut bad = Vec::new();
    let mut seen = Vec::new();
    for src in crate::source_scan::ast::src() {
        if src.rel.starts_with("src/admission/") {
            continue;
        }
        for name in ADMISSION_VERDICT_CALLS {
            for call in src.prod.calls_named(name).filter(|c| is_admission_path(c)) {
                let at = (src.rel.as_str(), src.fn_name(call.func));
                if OTHER_ADMISSION_VERDICT_CALLERS
                    .iter()
                    .any(|(file, f, _)| (*file, *f) == at)
                {
                    seen.push(at.1.to_string());
                } else {
                    bad.push(format!("{}::{} calls `{name}`", at.0, at.1));
                }
            }
        }
    }
    assert!(
        bad.is_empty(),
        "a second admission verdict; call `admission::middleware::admit`:\n{}",
        bad.join("\n")
    );
    for (_, f, _) in OTHER_ADMISSION_VERDICT_CALLERS {
        assert!(
            seen.iter().any(|s| s == f),
            "`{f}` no longer calls it: remove it"
        );
    }
}

/// The admission-verdict guard sees a path call and skips a method call.
#[test]
fn the_admission_verdict_guard_sees_a_call() {
    let n = |code: &str| {
        let src = crate::source_scan::ast::parse("src/api/x.rs", code);
        ADMISSION_VERDICT_CALLS
            .iter()
            .flat_map(|name| src.prod.calls_named(name).filter(|c| is_admission_path(c)))
            .count()
    };
    assert_eq!(n("fn f() { crate::admission::evaluate(c, r); }"), 1);
    assert_eq!(n("fn f() { anonymous_grant(d, r); }"), 1);
    assert_eq!(n("fn f() { grant::build_anonymous_user(b, p, g); }"), 1);
    assert_eq!(n("fn f(p: &P) { p.evaluate(x); }"), 0);
    assert_eq!(n("fn f() { permissions::evaluate(p, a, b, k); }"), 0);
}

/// An audit line written by hand skips `sanitize` and never reaches the audit ring (#220 L5).
#[test]
fn audit_lines_are_written_only_by_the_audit_module() {
    let needle = concat!("AUDIT", " |");
    let offenders: Vec<String> = crate::source_scan::rust_files("src")
        .iter()
        .map(|p| crate::source_scan::rel(p))
        .filter(|rel| rel != "src/audit.rs")
        .flat_map(|rel| {
            crate::source_scan::prod_lines(&crate::source_scan::read(&rel))
                .into_iter()
                .filter(|(_, l)| l.contains(needle) && !l.trim_start().starts_with("//"))
                .map(|(n, _)| format!("{rel}:{n}"))
                .collect::<Vec<_>>()
        })
        .collect();
    assert!(
        crate::source_scan::read("src/audit.rs").contains(needle),
        "the guard saw the audit module's own line"
    );
    assert!(
        offenders.is_empty(),
        "write an audit entry with `crate::audit::audit_event`, not a log macro:\n{}",
        offenders.join("\n")
    );
}

/// An IAM write skips the own-admin judge only with a named `Unattended`
/// reason, and only in the files that own those writers (sign-in, boot,
/// whole-IAM replacement, legacy migration).
#[test]
fn unattended_iam_writes_appear_only_in_their_owner_files() {
    let allowed = [
        "src/config_db/iam_write.rs",
        "src/api/admin/users.rs",
        "src/api/admin/external_auth.rs",
        "src/api/admin/config/document_level.rs",
        "src/api/admin/config/transition.rs",
        "src/api/admin/backup.rs",
        "src/startup.rs",
    ];
    let bad = crate::source_scan::ast::outside(&allowed, |src| unattended_uses(&src.prod));
    assert!(
        bad.is_empty(),
        "an unattended IAM write:\n{}",
        bad.join("\n")
    );
    let seen: usize = crate::source_scan::ast::src()
        .iter()
        .map(|s| unattended_uses(&s.prod).len())
        .sum();
    assert!(seen >= 6, "the scan found the unattended writers ({seen})");
}

/// `line` of every expression path that names `Unattended` (the reason or the variant).
fn unattended_uses(f: &crate::source_scan::ast::Facts) -> Vec<String> {
    f.paths
        .iter()
        .filter(|p| p.expr && p.segs.iter().any(|s| s == "Unattended"))
        .map(|p| p.line.to_string())
        .collect()
}

#[test]
fn the_unattended_guard_sees_reasons_and_the_variant() {
    use crate::source_scan::ast::parse;
    let n = |t: &str| unattended_uses(&parse("src/api/x.rs", t).prod).len();
    assert_eq!(
        n("fn a() { let w = WriteActor::unattended(Unattended::Boot); }"),
        1
    );
    assert_eq!(n("fn a() { let w = WriteActor::Unattended(r); }"), 1);
    assert_eq!(n("use crate::config_db::Unattended;\nfn a() {}"), 0);
    assert_eq!(
        n("fn a(w: &WriteActor) { if let WriteActor::Unattended(_) = w {} }"),
        0
    );
}
