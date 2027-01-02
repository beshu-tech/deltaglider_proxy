// SPDX-License-Identifier: BUSL-1.1

//! Source guard: a committed IAM write is synced and audited also when the
//! rebuild of the live state fails.
//!
//! An admin handler that returns the rebuild error first leaves a durable
//! change that no peer gets and no audit line names. So each function that
//! calls `rebuild_iam_index` (or its declarative form) gives the result to a tail (`after_iam_write`,
//! `finish_key_rotation`) with no `?` and no `return` between the two, and a
//! `trigger_config_sync` never comes after `rebuild_external_auth`.

use super::time::is_test_item;
use syn::visit::{self, Visit};

/// `(file, fn, reason)`: functions that rebuild with no tail.
const EXCEPTIONS: &[(&str, &str, &str)] = &[
    (
        "src/api/admin/external_auth.rs",
        "rebuild_after_sign_in",
        "a login with no changed fact logs the rebuild error; the callback syncs and fails on a changed one",
    ),
    (
        "src/api/admin/config/transition.rs",
        "commit_iam",
        "a config apply makes the rebuild error a warning and goes on to the sync",
    ),
];

#[derive(Clone, Copy, PartialEq)]
enum Step {
    Rebuild,
    RebuildProviders,
    Tail,
    Sync,
    Exit,
}

struct Scan {
    frames: Vec<(String, Vec<(Step, usize)>)>,
    hits: Vec<(usize, String)>,
}

impl Scan {
    fn step(&mut self, step: Step, span: proc_macro2::Span) {
        if let Some((_, steps)) = self.frames.last_mut() {
            steps.push((step, span.start().line));
        }
    }

    fn leave(&mut self) {
        let Some((name, steps)) = self.frames.pop() else {
            return;
        };
        for (i, (step, line)) in steps.iter().enumerate() {
            let rest = || steps[i + 1..].iter().map(|(s, _)| *s);
            let bad = match step {
                Step::Rebuild => {
                    rest().find(|s| matches!(s, Step::Tail | Step::Exit)) != Some(Step::Tail)
                }
                Step::RebuildProviders => rest().any(|s| s == Step::Sync),
                _ => false,
            };
            if bad {
                self.hits.push((*line, name.clone()));
            }
        }
    }
}

impl<'ast> Visit<'ast> for Scan {
    fn visit_item_mod(&mut self, m: &'ast syn::ItemMod) {
        if !is_test_item(&m.attrs) {
            visit::visit_item_mod(self, m);
        }
    }

    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        if !is_test_item(&f.attrs) {
            self.frames.push((f.sig.ident.to_string(), Vec::new()));
            visit::visit_item_fn(self, f);
            self.leave();
        }
    }

    fn visit_expr_call(&mut self, c: &'ast syn::ExprCall) {
        // Arguments run before the call.
        visit::visit_expr_call(self, c);
        if let syn::Expr::Path(p) = &*c.func {
            let last = &p.path.segments.last().unwrap().ident;
            let step = match last.to_string().as_str() {
                "rebuild_iam_index" | "rebuild_iam_index_declarative" => Step::Rebuild,
                "rebuild_external_auth" => Step::RebuildProviders,
                "after_iam_write" | "finish_key_rotation" => Step::Tail,
                "trigger_config_sync" => Step::Sync,
                _ => return,
            };
            self.step(step, last.span());
        }
    }

    fn visit_expr_try(&mut self, t: &'ast syn::ExprTry) {
        visit::visit_expr_try(self, t);
        self.step(Step::Exit, t.question_token.span);
    }

    fn visit_expr_return(&mut self, r: &'ast syn::ExprReturn) {
        visit::visit_expr_return(self, r);
        self.step(Step::Exit, r.return_token.span);
    }
}

fn scan(text: &str) -> Vec<(usize, String)> {
    let mut s = Scan {
        frames: Vec::new(),
        hits: Vec::new(),
    };
    s.visit_file(&syn::parse_file(text).unwrap());
    s.hits
}

#[test]
fn a_committed_iam_write_reaches_the_sync_and_the_audit() {
    let mut hits = Vec::new();
    for f in crate::source_scan::rust_files("src/api") {
        let rel = crate::source_scan::rel(&f);
        for (line, name) in scan(&std::fs::read_to_string(&f).unwrap()) {
            hits.push((rel.clone(), line, name));
        }
    }
    let bad: Vec<String> = hits
        .iter()
        .filter(|(f, _, n)| !EXCEPTIONS.iter().any(|(ef, en, _)| ef == f && en == n))
        .map(|(f, l, n)| format!("{f}:{l} in `{n}`"))
        .collect();
    assert!(
        bad.is_empty(),
        "keep the rebuild result and give it to `after_iam_write`, or call \
         `trigger_config_sync` before `rebuild_external_auth`:\n{}",
        bad.join("\n")
    );
    for (f, n, _) in EXCEPTIONS {
        assert!(
            hits.iter().any(|(hf, _, hn)| hf == f && hn == n),
            "EXCEPTIONS names {f}::{n}, which has no hit: remove it"
        );
    }
}

#[test]
fn the_iam_tail_guard_sees_each_early_exit() {
    let n = |body: &str| scan(&format!("fn f() {{ {body} }}")).len();
    assert_eq!(n("rebuild_iam_index(a)?; trigger_config_sync(s);"), 1);
    assert_eq!(
        n("let r = rebuild_iam_index(a); g()?; after_iam_write(r, b, c)?;"),
        1
    );
    assert_eq!(
        n("let r = rebuild_iam_index(a); if x { return y; } after_iam_write(r, b, c)"),
        1
    );
    assert_eq!(n("let _ = rebuild_iam_index(a);"), 1, "no tail");
    assert_eq!(n("rebuild_external_auth(s)?; trigger_config_sync(s);"), 1);
    assert_eq!(
        n("let r = rebuild_iam_index(a); after_iam_write(r, b, c)?;"),
        0
    );
    assert_eq!(n("trigger_config_sync(s); rebuild_external_auth(s)?;"), 0);
}
