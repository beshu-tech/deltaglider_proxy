// SPDX-License-Identifier: BUSL-1.1

//! Source guards of replication and maintenance jobs.

/// A replication run checks the backend health gate: it goes through
/// `replication::run_rule_gated` with a `RunHealthGate`, and defers when
/// the backend of its source or destination is gated. An ungated run
/// (`replication::run_rule`) sent its whole volume to a backend that the
/// health check had closed, which kept the probe failing and the gate
/// closed for every client (jobs finding 13).
#[test]
fn replication_runs_check_the_backend_health_gate() {
    // The definition and its gated twin.
    let offenders = crate::source_scan::ast::outside(&["src/replication/worker.rs"], |src| {
        ungated_replication_runs(src)
            .into_iter()
            .map(|n| n.to_string())
            .collect()
    });
    assert!(
        offenders.is_empty(),
        "start a replication run with run_rule_gated and a RunHealthGate:\n{}",
        offenders.join("\n")
    );
}

/// Lines where `src` names `replication::run_rule` (any path that ends
/// in `replication::run_rule`, a `use` or an alias included), or, inside
/// `src/replication/`, a bare `run_rule`. The old scan wanted the text
/// `replication::run_rule(` on one line (or `run_rule(` in the module),
/// so `use crate::replication::run_rule as go; go(..)` passed.
fn ungated_replication_runs(src: &crate::source_scan::ast::Source) -> Vec<usize> {
    let in_replication = src.rel.starts_with("src/replication/");
    let mut out: Vec<usize> = src
        .prod
        .paths
        .iter()
        .filter(|p| {
            let n = p.segs.len();
            p.segs.last().is_some_and(|s| s == "run_rule")
                && ((n >= 2 && p.segs[n - 2] == "replication") || (in_replication && p.expr))
        })
        .map(|p| p.line)
        .collect();
    out.extend(
        src.prod
            .calls_named("run_rule")
            .filter(|c| c.method)
            .map(|c| c.line),
    );
    out.sort();
    out.dedup();
    out
}

#[test]
fn the_replication_gate_guard_sees_an_import_and_an_alias() {
    use crate::source_scan::ast::parse;
    let n = |rel: &str, t: &str| ungated_replication_runs(&parse(rel, t)).len();
    assert_eq!(
        n(
            "src/api/x.rs",
            "fn f() { crate::replication::run_rule(a); }"
        ),
        1
    );
    assert_eq!(
        n(
            "src/api/x.rs",
            "fn f() { crate::replication::run_rule_gated(a, g); }"
        ),
        0
    );
    assert_eq!(
        n(
            "src/api/x.rs",
            "use crate::replication::run_rule as go;\nfn f() { go(a); }"
        ),
        1,
        "alias"
    );
    assert_eq!(n("src/replication/y.rs", "fn f() { run_rule(a); }"), 1);
    assert_eq!(
        n("src/api/x.rs", "fn f() { run_rule(a); }"),
        0,
        "another run_rule"
    );
}

/// Every page of a job lister becomes a `KeyPage` through its `From`
/// impl in `maintenance/paged.rs`, which skips the probe's own keys. A
/// lister that built a `KeyPage` by hand would copy them and fail.
#[test]
fn job_pages_are_made_by_the_one_from_impl() {
    use crate::source_scan::{files, root};
    let mut bad = Vec::new();
    let mut scanned = 0;
    for path in files("src/maintenance", "rs") {
        scanned += 1;
        let rel = path
            .strip_prefix(root())
            .unwrap()
            .to_string_lossy()
            .to_string();
        let text = std::fs::read_to_string(&path).unwrap();
        let prod = text.split("#[cfg(test)]").next().unwrap_or("");
        let literal = ["KeyPage", " {"].concat();
        for (n, line) in prod.lines().enumerate() {
            let t = line.trim_start();
            let declares = t.starts_with("pub(crate) struct") || t.starts_with("impl");
            if t.contains(&literal) && !declares {
                bad.push(format!("{rel}:{}: {}", n + 1, line.trim()));
            }
        }
    }
    assert!(scanned > 5, "the scan found the sources ({scanned})");
    assert!(
        bad.is_empty(),
        "build a job page through `KeyPage::from` (it skips the probe keys):\n{}",
        bad.join("\n")
    );
}
