// SPDX-License-Identifier: BUSL-1.1

//! Source guard: no test asserts an upper bound on elapsed wall-clock time.
//!
//! `elapsed() < 500 ms` fails on a slow host and proves nothing about the
//! code. A test counts or orders events on a fake, runs on the paused tokio
//! clock, or wraps the run in `tokio::time::timeout` with a generous limit.
//! A lower bound (`elapsed() >= x`) cannot fail on a slow host and is fine, and
//! so is a poll loop that gives up at a deadline. `tests/` is not scanned: there
//! the proxy is a real process, and a bound tells an injected delay from none.

use syn::punctuated::Punctuated;
use syn::visit::{self, Visit};
use syn::{Attribute, BinOp, Expr, Pat, Token};

/// Allowed hits: `(file, fn name, reason)`. The aim is zero entries.
const EXCEPTIONS: &[(&str, &str, &str)] = &[];

/// Methods that give a wall-clock duration.
const ELAPSED_METHODS: [&str; 4] = [
    "elapsed",
    "duration_since",
    "saturating_duration_since",
    "checked_duration_since",
];

struct Frame {
    name: String,
    /// Locals that hold an elapsed duration, or a value made from one.
    tainted: Vec<String>,
    /// The test runs on the paused tokio clock: its time is virtual.
    paused: bool,
    hits: Vec<usize>,
}

struct Scan {
    /// Functions of the file that return an elapsed duration.
    timers: Vec<String>,
    /// Above 0 while inside test code.
    test_depth: usize,
    frames: Vec<Frame>,
    /// `(line, fn name)` of every hit.
    hits: Vec<(usize, String)>,
}

fn path_ends(p: &syn::Path, tail: &[&str]) -> bool {
    let n = p.segments.len();
    n >= tail.len()
        && p.segments
            .iter()
            .skip(n - tail.len())
            .zip(tail)
            .all(|(s, t)| s.ident == t)
}

fn requires_test(m: &syn::Meta) -> bool {
    match m {
        syn::Meta::Path(p) => p.is_ident("test"),
        syn::Meta::List(l) => {
            let ops: Vec<syn::Meta> = l
                .parse_args_with(Punctuated::<syn::Meta, Token![,]>::parse_terminated)
                .map(|p| p.into_iter().collect())
                .unwrap_or_default();
            if l.path.is_ident("all") {
                ops.iter().any(requires_test)
            } else if l.path.is_ident("any") {
                !ops.is_empty() && ops.iter().all(requires_test)
            } else {
                false
            }
        }
        syn::Meta::NameValue(_) => false,
    }
}

pub(super) fn is_test_item(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().segments.last().is_some_and(|s| s.ident == "test")
            || (a.path().is_ident("cfg")
                && a.parse_args::<syn::Meta>().is_ok_and(|m| requires_test(&m)))
    })
}

/// `#[tokio::test(start_paused = true)]`.
fn is_paused_test(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|a| {
        let text: String = quote_tokens(a);
        a.path().segments.last().is_some_and(|s| s.ident == "test")
            && text.contains("start_paused")
            && text.contains("true")
    })
}

fn quote_tokens(a: &Attribute) -> String {
    match &a.meta {
        syn::Meta::List(l) => l.tokens.to_string(),
        _ => String::new(),
    }
}

impl Scan {
    fn tainted_name(&self, name: &str) -> bool {
        self.frames
            .last()
            .is_some_and(|f| f.tainted.iter().any(|t| t == name))
    }

    /// Does the expression carry an elapsed wall-clock duration?
    fn elapsed(&self, e: &Expr) -> bool {
        struct Find<'a> {
            scan: &'a Scan,
            found: bool,
        }
        impl<'ast> Visit<'ast> for Find<'_> {
            fn visit_expr_method_call(&mut self, m: &'ast syn::ExprMethodCall) {
                if ELAPSED_METHODS.iter().any(|n| m.method == n) {
                    self.found = true;
                }
                visit::visit_expr_method_call(self, m);
            }
            fn visit_expr_call(&mut self, c: &'ast syn::ExprCall) {
                if let Expr::Path(p) = &*c.func {
                    let last = p.path.segments.last();
                    self.found |=
                        last.is_some_and(|s| self.scan.timers.iter().any(|t| s.ident == t));
                }
                visit::visit_expr_call(self, c);
            }
            fn visit_expr_path(&mut self, p: &'ast syn::ExprPath) {
                if let Some(id) = p.path.get_ident() {
                    if self.scan.tainted_name(&id.to_string()) {
                        self.found = true;
                    }
                }
            }
            fn visit_expr_binary(&mut self, b: &'ast syn::ExprBinary) {
                // `Instant::now() - start` is an elapsed duration too.
                if matches!(b.op, BinOp::Sub(_)) && calls_now(&b.left) {
                    self.found = true;
                }
                visit::visit_expr_binary(self, b);
            }
        }
        let mut f = Find {
            scan: self,
            found: false,
        };
        f.visit_expr(e);
        f.found
    }

    fn compare(&mut self, b: &syn::ExprBinary) {
        let (small, large) = match b.op {
            BinOp::Lt(_) | BinOp::Le(_) => (&*b.left, &*b.right),
            BinOp::Gt(_) | BinOp::Ge(_) => (&*b.right, &*b.left),
            _ => return,
        };
        if self.test_depth == 0 || !self.elapsed(small) || self.elapsed(large) {
            return;
        }
        let line = syn::spanned::Spanned::span(&b.left).start().line;
        if let Some(f) = self.frames.last_mut() {
            f.hits.push(line);
        }
    }

    fn enter(&mut self, sig: &syn::Signature, attrs: &[Attribute]) -> bool {
        let name = sig.ident.to_string();
        let test = is_test_item(attrs);
        if test {
            self.test_depth += 1;
        }
        self.frames.push(Frame {
            name,
            tainted: duration_params(sig),
            paused: is_paused_test(attrs),
            hits: Vec::new(),
        });
        test
    }

    fn leave(&mut self, test: bool) {
        let f = self.frames.pop().unwrap();
        if test {
            self.test_depth -= 1;
        }
        if !f.paused {
            self.hits
                .extend(f.hits.into_iter().map(|l| (l, f.name.clone())));
        }
    }
}

fn is_duration(t: &syn::Type) -> bool {
    matches!(t, syn::Type::Path(p) if path_ends(&p.path, &["Duration"]))
}

/// The `Duration` parameters of a test helper: a caller passes a measured time.
fn duration_params(sig: &syn::Signature) -> Vec<String> {
    let mut names = Vec::new();
    for arg in &sig.inputs {
        if let syn::FnArg::Typed(t) = arg {
            if is_duration(&t.ty) {
                pat_names(&t.pat, &mut names);
            }
        }
    }
    names
}

/// The functions of `file` that return a `Duration` and measure time.
fn timer_fns(file: &syn::File) -> Vec<String> {
    struct Find(Vec<String>);
    struct Measures(bool);
    impl<'ast> Visit<'ast> for Measures {
        fn visit_expr_method_call(&mut self, m: &'ast syn::ExprMethodCall) {
            self.0 |= ELAPSED_METHODS.iter().any(|n| m.method == n);
            visit::visit_expr_method_call(self, m);
        }
    }
    impl<'ast> Visit<'ast> for Find {
        fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
            let mut m = Measures(false);
            m.visit_block(&f.block);
            if m.0 && matches!(&f.sig.output, syn::ReturnType::Type(_, t) if is_duration(t)) {
                self.0.push(f.sig.ident.to_string());
            }
            visit::visit_item_fn(self, f);
        }
    }
    let mut f = Find(Vec::new());
    f.visit_file(file);
    f.0
}

fn calls_now(e: &Expr) -> bool {
    match e {
        Expr::Call(c) => {
            matches!(&*c.func, Expr::Path(p) if path_ends(&p.path, &["Instant", "now"]))
        }
        Expr::Paren(p) => calls_now(&p.expr),
        _ => false,
    }
}

fn pat_names(p: &Pat, out: &mut Vec<String>) {
    match p {
        Pat::Ident(i) => out.push(i.ident.to_string()),
        Pat::Type(t) => pat_names(&t.pat, out),
        Pat::Tuple(t) => t.elems.iter().for_each(|e| pat_names(e, out)),
        _ => {}
    }
}

impl<'ast> Visit<'ast> for Scan {
    fn visit_item_mod(&mut self, m: &'ast syn::ItemMod) {
        let test = is_test_item(&m.attrs);
        if test {
            self.test_depth += 1;
        }
        visit::visit_item_mod(self, m);
        if test {
            self.test_depth -= 1;
        }
    }

    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        let t = self.enter(&f.sig, &f.attrs);
        visit::visit_item_fn(self, f);
        self.leave(t);
    }

    fn visit_impl_item_fn(&mut self, f: &'ast syn::ImplItemFn) {
        let t = self.enter(&f.sig, &f.attrs);
        visit::visit_impl_item_fn(self, f);
        self.leave(t);
    }

    fn visit_local(&mut self, l: &'ast syn::Local) {
        visit::visit_local(self, l);
        if let Some(init) = &l.init {
            if self.elapsed(&init.expr) {
                let mut names = Vec::new();
                pat_names(&l.pat, &mut names);
                if let Some(f) = self.frames.last_mut() {
                    f.tainted.extend(names);
                }
            }
        }
    }

    fn visit_expr_call(&mut self, c: &'ast syn::ExprCall) {
        // `tokio::time::pause()` makes the rest of the test virtual.
        if matches!(&*c.func, Expr::Path(p) if path_ends(&p.path, &["time", "pause"])) {
            if let Some(f) = self.frames.last_mut() {
                f.paused = true;
            }
        }
        visit::visit_expr_call(self, c);
    }

    fn visit_expr_binary(&mut self, b: &'ast syn::ExprBinary) {
        self.compare(b);
        visit::visit_expr_binary(self, b);
    }

    fn visit_macro(&mut self, m: &'ast syn::Macro) {
        if let Ok(args) = m.parse_body_with(Punctuated::<Expr, Token![,]>::parse_terminated) {
            for e in &args {
                self.visit_expr(e);
            }
        }
    }
}

/// `(line, fn name)` of every elapsed-time upper bound in the test code of `text`.
fn scan_text(rel: &str, text: &str, whole_file_is_test: bool) -> Vec<(usize, String)> {
    let file = syn::parse_file(text).unwrap_or_else(|e| panic!("{rel}: syn cannot parse: {e}"));
    let mut s = Scan {
        timers: timer_fns(&file),
        test_depth: usize::from(whole_file_is_test),
        frames: Vec::new(),
        hits: Vec::new(),
    };
    s.visit_file(&file);
    s.hits.sort();
    s.hits.dedup();
    s.hits
}

/// `file:line (fn name)` for every hit under `src/`, `EXCEPTIONS` not removed.
fn all_hits() -> Vec<(String, usize, String)> {
    use crate::source_scan::{out_of_line_test_modules, read, rel, rust_files};
    let files = rust_files("src");
    let tests = out_of_line_test_modules(&files);
    let mut out = Vec::new();
    for f in &files {
        let r = rel(f);
        let text = read(&r);
        for (line, name) in scan_text(&r, &text, tests.contains(f)) {
            out.push((r.clone(), line, name));
        }
    }
    out
}

#[test]
fn no_test_asserts_an_upper_bound_on_elapsed_time() {
    let hits = all_hits();
    let bad: Vec<String> = hits
        .iter()
        .filter(|(f, _, name)| !EXCEPTIONS.iter().any(|(ef, en, _)| ef == f && en == name))
        .map(|(f, l, n)| format!("{f}:{l} in `{n}`"))
        .collect();
    assert!(
        bad.is_empty(),
        "an elapsed-time upper bound fails on a slow host. Count or order events on the fake, \
         use `#[tokio::test(start_paused = true)]`, or wrap the run in `tokio::time::timeout` \
         with a generous limit:\n{}",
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
fn the_time_guard_sees_a_helper_that_measures_and_one_that_judges() {
    let n = |src: &str| scan_text("f.rs", src, true).len();
    let helper = "async fn time_to(a: A) -> Duration { let s = Instant::now(); s.elapsed() }";
    assert_eq!(
        n(&format!(
            "{helper} fn t() {{ assert!(time_to(a).await < Duration::from_secs(5)); }}"
        )),
        1,
        "a helper returns the time"
    );
    assert_eq!(
        n("fn assert_fast(took: Duration, why: &str) { assert!(took < LIMIT, \"{why}\"); }"),
        1,
        "a helper gets the time"
    );
}

#[test]
fn the_time_guard_sees_the_direct_and_the_local_form() {
    let n = |src: &str| scan_text("f.rs", src, true).len();
    assert_eq!(
        n("fn t() { let s = Instant::now(); assert!(s.elapsed() < Duration::from_millis(5)); }"),
        1,
        "direct form"
    );
    assert_eq!(
        n("fn t() { let s = Instant::now(); let took = s.elapsed(); \
           assert!(took <= Duration::from_secs(1), \"slow\"); }"),
        1,
        "local form"
    );
    assert_eq!(
        n("fn t() { let took = s.elapsed(); let ms = took.as_millis(); assert!(ms < 5); }"),
        1,
        "value made from a local"
    );
    assert_eq!(
        n("fn t() { assert!(Duration::from_secs(1) > s.elapsed()); }"),
        1,
        "reversed form"
    );
    assert_eq!(
        n("fn t() { let d = Instant::now() - s; assert!(d < LIMIT); }"),
        1,
        "difference of instants"
    );
    assert_eq!(
        n("fn t() { while s.elapsed() < Duration::from_secs(9) {} }"),
        1,
        "loop condition"
    );
}

#[test]
fn the_time_guard_accepts_a_lower_bound_and_virtual_time() {
    let n = |src: &str, whole: bool| scan_text("f.rs", src, whole).len();
    assert_eq!(
        n(
            "fn t() { assert!(s.elapsed() >= Duration::from_millis(300)); }",
            true
        ),
        0,
        "lower bound"
    );
    assert_eq!(
        n(
            "fn t() { let took = s.elapsed(); assert!(Duration::from_millis(300) <= took); }",
            true
        ),
        0,
        "reversed lower bound"
    );
    assert_eq!(
        n("fn t() { assert!(a.elapsed() < b.elapsed()); }", true),
        0,
        "two measured values"
    );
    assert_eq!(
        n(
            "#[tokio::test(start_paused = true)] async fn t() { assert!(s.elapsed() < LIMIT); }",
            true
        ),
        0,
        "paused attribute"
    );
    assert_eq!(
        n(
            "async fn t() { tokio::time::pause(); assert!(s.elapsed() < LIMIT); }",
            true
        ),
        0,
        "pause call"
    );
    assert_eq!(
        n("fn prod() { if s.elapsed() < LIMIT {} }", false),
        0,
        "production code"
    );
    assert_eq!(
        n(
            "fn prod() {}\n#[cfg(test)] mod tests { #[test] fn t() { assert!(s.elapsed() < L); } }",
            false
        ),
        1,
        "cfg(test) module"
    );
    assert_eq!(
        n("fn t() { assert!(s.len() < 5); }", true),
        0,
        "no clock involved"
    );
}
