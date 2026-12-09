// SPDX-License-Identifier: BUSL-1.1

//! Source guards on how code handles text: excerpts and error classification.

/// A log excerpt of a string is cut with `security::str_prefix`, never
/// with a byte-index slice ending at `s.len().min(n)`: an index inside a
/// multi-byte char panics, and the OAuth callback died on a client-sent
/// `code` that way.
#[test]
fn no_byte_index_string_excerpts() {
    let mut offenders = Vec::new();
    for src in crate::source_scan::ast::src() {
        offenders.extend(
            byte_index_excerpts(&src.prod)
                .into_iter()
                .map(|n| format!("{}:{n}", src.rel)),
        );
    }
    assert!(
        offenders.is_empty(),
        "use security::str_prefix for string excerpts:\n{}",
        offenders.join("\n")
    );
}

/// Lines of `s[..s.len().min(n)]`-shaped slices in `f`: a range whose
/// bounds use both `len` and `min` (`n.min(s.len())`,
/// `std::cmp::min(s.len(), n)`). The old scan took `[..` and `.len()`
/// and `.min(` on one line, so `cmp::min` and a line break passed.
fn byte_index_excerpts(f: &crate::source_scan::ast::Facts) -> Vec<usize> {
    f.indexes
        .iter()
        .filter(|i| i.ranged)
        .filter(|i| {
            i.bound_idents.iter().any(|x| x == "len") && i.bound_idents.iter().any(|x| x == "min")
        })
        .map(|i| i.line)
        .collect()
}

#[test]
fn the_excerpt_guard_sees_cmp_min_and_split_forms() {
    use crate::source_scan::ast::parse;
    let n = |t: &str| byte_index_excerpts(&parse("f.rs", t).prod).len();
    assert_eq!(n("fn f() { &s[..s.len().min(40)]; }"), 1);
    assert_eq!(n("fn f() { &s[..40.min(s.len())]; }"), 1);
    assert_eq!(
        n("fn f() { &s[..std::cmp::min(s.len(), 40)]; }"),
        1,
        "cmp::min"
    );
    assert_eq!(
        n("fn f() { &s[..\n    s.len()\n        .min(40)]; }"),
        1,
        "split"
    );
    assert_eq!(
        n("fn f() { &s[..len]; &s[2..s.len()]; &s[..n.min(8)]; }"),
        0
    );
    assert_eq!(
        n("fn f() { let c = crate::security::str_prefix(s, 40); }"),
        0
    );
}

/// Errors are classified on their type, status, or code, never on their
/// Display text. `SdkError`'s Display is only "service error" (so a 404
/// check on it never matches), and a typed engine error's text drifts
/// from any hand-written pattern. Only the pure classifiers, which read
/// the structured SDK signal, may match on these tokens.
#[test]
fn no_error_classification_on_display_text() {
    const ALLOWED: [&str; 3] = [
        "src/config_db_sync.rs",
        "src/storage/s3/tests.rs",
        "src/coordination/cas.rs",
    ];
    const TOKENS: [&str; 16] = [
        "NoSuchKey",
        "NoSuchBucket",
        "NoSuchUpload",
        "NotFound",
        "Not Found",
        "not found",
        "nosuchkey",
        "404",
        "403",
        "412",
        "501",
        "PreconditionFailed",
        "NotImplemented",
        "ChecksumMismatch",
        "InvalidAccessKeyId",
        "SignatureDoesNotMatch",
    ];
    let mut offenders = Vec::new();
    let names = named_strings(crate::source_scan::ast::src());
    for src in crate::source_scan::ast::src() {
        if ALLOWED.contains(&src.rel.as_str()) {
            continue;
        }
        for (n, what) in text_matches(src, &TOKENS, &names) {
            offenders.push(format!("{}:{n}: {what}", src.rel));
        }
    }
    assert!(
        offenders.is_empty(),
        "classify errors on their type/status/code, not their text:\n{}",
        offenders.join("\n")
    );
}

/// The strings a name stands for: every `const` and `static` item of
/// `srcs`, by name (the last segment of its path), with the strings of
/// the names its initialiser uses (`const A: &str = B;`), four deep.
fn named_strings<'a>(
    srcs: impl IntoIterator<Item = &'a crate::source_scan::ast::Source>,
) -> std::collections::HashMap<String, Vec<String>> {
    use std::collections::HashMap;
    let mut raw: HashMap<String, (Vec<String>, Vec<String>)> = HashMap::new();
    for src in srcs {
        for b in src.prod.bindings.iter().chain(&src.test.bindings) {
            if b.item {
                let e = raw.entry(b.name.clone()).or_default();
                e.0.extend(b.init_strings.iter().cloned());
                e.1.extend(b.init_idents.iter().cloned());
            }
        }
    }
    let mut out: HashMap<String, Vec<String>> =
        raw.iter().map(|(k, v)| (k.clone(), v.0.clone())).collect();
    for _ in 0..4 {
        for (name, (_, idents)) in &raw {
            let more: Vec<String> = idents
                .iter()
                .filter(|i| *i != name)
                .flat_map(|i| out.get(i).cloned().unwrap_or_default())
                .collect();
            let e = out.get_mut(name).unwrap();
            for m in more {
                if !e.contains(&m) {
                    e.push(m);
                }
            }
        }
    }
    out
}

/// `(line, what)` of every place `src` tests a string against a token
/// of `tokens`, outside an `assert!`:
/// - a text method (`contains`, `starts_with`, `find`, `strip_prefix`,
///   `eq`, ...) with a literal that holds a token, wherever the literal
///   sits in the arguments (`&"T"`, `["T", "U"]`, a line break). A name
///   in the arguments stands for its string: a `const`/`static` item
///   anywhere in the crate (`names`), or a `let` of the same fn
///   (`let k = "T"; m.contains(k)`);
/// - `text.to_string() == "T"` (and `to_lowercase`, ...): a comparison
///   of rendered text, the other side a literal or a name as above. A
///   comparison of a structured value (`code == "NoSuchKey"` on
///   `err.code()`) is not text and passes;
/// - rendered text (`to_string()`, `message()` ...) tested against a
///   value whose string the guard cannot find (a fn parameter, a call):
///   the guard cannot tell it from a token, so it fails closed. Case
///   folding (`to_lowercase`) is no Display text and is exempt.
///
/// Words match as a case-insensitive substring (`<Code>NoSuchKey</Code>`),
/// status numbers exactly. The old scan looked for the exact text
/// `.contains("T")` on one line.
fn text_matches(
    src: &crate::source_scan::ast::Source,
    tokens: &[&str],
    names: &std::collections::HashMap<String, Vec<String>>,
) -> Vec<(usize, String)> {
    const RENDERED: [&str; 5] = [
        "to_string",
        "to_lowercase",
        "to_ascii_lowercase",
        "to_uppercase",
        "message",
    ];
    // Display text: tested against an unknown value, the guard fails
    // closed. Case folding (`to_lowercase` of an e-mail) is no Display.
    const DISPLAY: [&str; 2] = ["to_string", "message"];
    // The methods that compare the whole receiver with an argument.
    const COMPARE: [&str; 7] = [
        "contains",
        "starts_with",
        "ends_with",
        "eq_ignore_ascii_case",
        "eq",
        "ne",
        "strip_prefix",
    ];
    let hit = |lit: &str| {
        tokens.iter().any(|t| {
            if t.chars().all(|c| c.is_ascii_digit()) {
                lit == *t
            } else {
                lit.to_ascii_lowercase().contains(&t.to_ascii_lowercase())
            }
        })
    };
    // The strings that `idents` (of code in fn `func`) stand for.
    let resolve = |func: usize, idents: &[String]| -> Vec<String> {
        let mut out = Vec::new();
        for i in idents {
            out.extend(names.get(i).cloned().unwrap_or_default());
            for b in src
                .prod
                .bindings
                .iter()
                .filter(|b| !b.item && b.plain && b.func == func && &b.name == i)
            {
                out.extend(b.init_strings.iter().cloned());
                for k in &b.init_idents {
                    out.extend(names.get(k).cloned().unwrap_or_default());
                }
            }
        }
        out
    };
    let mut out = Vec::new();
    for c in &src.prod.calls {
        if !c.method
            || c.in_assert
            || !crate::source_scan::ast::TEXT_METHODS.contains(&c.name.as_str())
        {
            continue;
        }
        let named = resolve(c.func, &c.arg_idents_all);
        if let Some(l) = c.arg_strings.iter().chain(&named).find(|l| hit(l)) {
            out.push((c.line, format!(".{}(.. {l:?} ..)", c.name)));
        } else if COMPARE.contains(&c.name.as_str())
            && c.receiver_idents
                .iter()
                .any(|r| DISPLAY.contains(&r.as_str()))
            && c.arg_strings.is_empty()
            && named.is_empty()
            && !c.arg_idents_all.is_empty()
        {
            out.push((
                c.line,
                format!(
                    ".{}(..) of rendered text with a value that has no known string",
                    c.name
                ),
            ));
        }
    }
    for c in &src.prod.cmps {
        if c.in_assert {
            continue;
        }
        for (lit, other) in [(&c.lhs, &c.rhs), (&c.rhs, &c.lhs)] {
            let rendered = other
                .method
                .as_deref()
                .is_some_and(|m| RENDERED.contains(&m));
            if !rendered {
                continue;
            }
            let named = resolve(c.func, &lit.idents);
            if let Some(l) = lit.strings.iter().chain(&named).find(|l| hit(l)) {
                out.push((c.line, format!("rendered text == {l:?}")));
            } else if !lit.literal
                && lit.strings.is_empty()
                && named.is_empty()
                && other
                    .method
                    .as_deref()
                    .is_some_and(|m| DISPLAY.contains(&m))
            {
                out.push((
                    c.line,
                    "rendered text == a value that has no known string".to_string(),
                ));
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

#[test]
fn the_text_match_guard_sees_split_aliased_and_rendered_forms() {
    use crate::source_scan::ast::parse;
    let t = ["NoSuch", "Key"].concat();
    let tokens = [t.as_str(), "404"];
    let lines = |body: &str| -> Vec<usize> {
        let src = parse("f.rs", &format!("fn f() {{\n{body}\n}}"));
        text_matches(&src, &tokens, &named_strings([&src]))
            .into_iter()
            .map(|(n, _)| n)
            .collect()
    };
    assert_eq!(lines(&format!("if e.contains(\"{t}\") {{}}")), [2]);
    // rustfmt breaks a long condition after the `(`.
    assert_eq!(
        lines(&format!(
            "if message\n    .contains(\n        \"{t}\",\n    )\n{{}}"
        )),
        [3]
    );
    for method in [
        "starts_with",
        "ends_with",
        "eq_ignore_ascii_case",
        "find",
        "strip_prefix",
    ] {
        assert_eq!(
            lines(&format!("if m.{method}(\"{t}\") {{}}")),
            [2],
            "{method}"
        );
    }
    assert_eq!(lines(&format!("m.contains(&\"{t}\");")), [2]);
    // Bypasses of the old one-line text scan.
    // 1. an assert on the same line exempted the whole line;
    assert_eq!(
        lines(&format!(
            "if e.contains(\"{t}\") {{ debug_assert!(true); }}"
        )),
        [2]
    );
    // 2. a literal inside a pattern list or a longer string;
    assert_eq!(
        lines(&format!("e.contains([\"x\", \"{t}\"].as_ref());")),
        [2]
    );
    assert_eq!(lines(&format!("e.contains(\"<Code>{t}</Code>\");")), [2]);
    // 3. rendered text compared with `==`.
    assert_eq!(lines(&format!("if e.to_string() == \"{t}\" {{}}")), [2]);
    assert_eq!(lines("if \"404\" != e.to_string() {}"), [2]);
    // Not a hit: another literal, a bare mention, a structured compare,
    // a status number inside a longer literal, an assert.
    assert!(lines("m.contains(\"other\");").is_empty());
    assert!(lines(&format!("let k = \"{t}\";")).is_empty());
    assert!(lines(&format!("if code == \"{t}\" {{}}")).is_empty());
    assert!(lines("m.contains(\"4040\");").is_empty());
    assert!(lines(&format!("assert!(m.contains(\"{t}\"));")).is_empty());
}

/// A token held in a name is still a token; text of an error tested
/// against a value with no known string fails closed.
#[test]
fn the_text_match_guard_resolves_names_and_fails_closed() {
    use crate::source_scan::ast::parse;
    let t = ["NoSuch", "Key"].concat();
    let tokens = [t.as_str(), "404"];
    let file = |text: &str| -> usize {
        let src = parse("f.rs", text);
        text_matches(&src, &tokens, &named_strings([&src])).len()
    };
    let f = |item: &str, body: &str| file(&format!("{item}\nfn f(e: &E) -> bool {{ {body} }}"));
    // A `const`/`static` item, through `&`, a path, a chain, a `concat!`.
    let konst = format!("const K: &str = \"{t}\";");
    assert_eq!(f(&konst, "e.to_string().contains(K)"), 1, "const");
    assert_eq!(f(&konst, "e.to_string().contains(&K)"), 1, "&const");
    assert_eq!(f(&konst, "e.to_string().contains(self::K)"), 1, "path");
    assert_eq!(f(&konst, "e.to_string() == K"), 1, "== const");
    assert_eq!(f(&konst, "K == e.to_string()"), 1, "const ==");
    assert_eq!(
        f(&format!("static K: &str = \"{t}\";"), "m.starts_with(K)"),
        1,
        "static"
    );
    assert_eq!(
        f(&format!("{konst}\nconst L: &str = K;"), "m.contains(L)"),
        1,
        "const of a const"
    );
    assert_eq!(
        f(
            "const K: &str = concat!(\"NoSuch\", \"Key\");",
            "m.contains(K)"
        ),
        1,
        "concat!"
    );
    assert_eq!(f("", &format!("let k = \"{t}\"; m.contains(k)")), 1, "let");
    assert_eq!(
        f(&konst, "let k = K; m.contains(k)"),
        1,
        "let bound to a const"
    );
    // A const that holds no token passes.
    assert_eq!(f("const K: &str = \"other\";", "m.contains(K)"), 0);
    // Rendered text against a value with no known string: closed.
    assert_eq!(f("", "e.to_string().contains(needle)"), 1, "unknown ident");
    assert_eq!(f("", "e.to_string() == other()"), 1, "unknown call");
    assert_eq!(f("", "e.message().starts_with(&p.prefix)"), 1, "a field");
    // A structured value and a plain text compare are no error text.
    assert_eq!(f("", "name.contains(needle)"), 0);
    assert_eq!(f("", "e.to_string().contains('x')"), 0, "a char");
    assert_eq!(f("", "e.code() == other()"), 0);
    assert_eq!(f("", "e.to_lowercase().ends_with(&suffix)"), 0, "case fold");
}
