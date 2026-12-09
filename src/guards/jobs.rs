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

/// The tables of the job spine: only `JobStore` reads or writes them.
const SPINE_TABLES: [&str; 3] = ["job_runs", "job_rules", "job_failures"];

/// Pure: the spine tables that `text` names after an SQL keyword.
fn spine_sql(text: &str) -> Vec<&'static str> {
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    SPINE_TABLES
        .into_iter()
        .filter(|t| {
            ["FROM", "INTO", "UPDATE", "JOIN", "TABLE", "ON"]
                .iter()
                .any(|kw| {
                    [format!("{kw} {t}"), format!("{kw} main.{t}")]
                        .iter()
                        .any(|p| {
                            text.match_indices(p.as_str())
                                .any(|(i, _)| !text[i + p.len()..].starts_with(ident))
                        })
                })
        })
        .collect()
}

#[test]
fn spine_sql_matches_reads_writes_and_ddl() {
    assert_eq!(spine_sql("SELECT id FROM job_runs WHERE"), ["job_runs"]);
    assert_eq!(spine_sql("UPDATE main.job_rules SET"), ["job_rules"]);
    assert_eq!(
        spine_sql("INSERT INTO job_failures (run_id)"),
        ["job_failures"]
    );
    assert_eq!(
        spine_sql("CREATE INDEX x ON job_runs(bucket)"),
        ["job_runs"]
    );
    assert!(spine_sql("let job_runs = 1; // job_runs_page").is_empty());
    assert!(spine_sql("SELECT 1 FROM job_runs_away").is_empty());
}

/// ONE store: SQL on the job spine lives in `config_db/job_store/`, next to
/// the schema (`jobs_db.rs`) and the v1→v2 step. A worker or handler that
/// wrote its own `UPDATE job_runs` would bypass the transition rule.
#[test]
fn job_spine_sql_lives_only_in_the_job_store() {
    let allowed = |rel: &str| {
        rel.starts_with("src/config_db/job_store/")
            || rel == "src/config_db/jobs_db.rs"
            || rel.starts_with("src/config_db/jobs_db/v1_to_v2")
    };
    let mut seen = 0;
    let mut offenders = Vec::new();
    for (rel, text) in crate::source_scan::prod_sources("src") {
        let tables = spine_sql(&crate::source_scan::prod_text(&text));
        if tables.is_empty() {
            continue;
        }
        seen += 1;
        if !allowed(&rel) {
            offenders.push(format!("{rel}: {tables:?}"));
        }
    }
    assert!(seen >= 4, "the scan found the job store ({seen})");
    assert!(
        offenders.is_empty(),
        "SQL on the job spine outside JobStore (add a JobStore method): {offenders:#?}"
    );
}

/// The v1 run tables exist only for the v1→v2 step. Two files keep them
/// for a reason; nothing else may name one (code, comment or test).
#[test]
fn the_v1_run_tables_are_named_only_by_the_v1_to_v2_step() {
    use crate::config_db::jobs_db::v1_to_v2::V1_RUN_TABLES;
    let allowed = |rel: &str| {
        rel.starts_with("src/config_db/jobs_db/v1_to_v2")
            // The config DB keeps their empty v29 shells for 2.2.x sync peers.
            || rel == "src/config_db/mod.rs"
            // Seeds those shells as an old release wrote them.
            || rel == "src/config_db/jobs_db/tests.rs"
    };
    let mut offenders = Vec::new();
    let mut scanned = 0;
    for path in crate::source_scan::rust_files("src")
        .into_iter()
        .chain(crate::source_scan::rust_files("tests"))
    {
        scanned += 1;
        let rel = crate::source_scan::rel(&path);
        if allowed(&rel) {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let words: std::collections::HashSet<&str> = text
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .collect();
        let named: Vec<&str> = V1_RUN_TABLES
            .iter()
            .copied()
            .filter(|t| words.contains(t))
            .collect();
        if !named.is_empty() {
            offenders.push(format!("{rel}: {named:?}"));
        }
    }
    assert!(scanned > 100, "the scan found the sources ({scanned})");
    assert!(
        offenders.is_empty(),
        "a v1 run table named outside the v1→v2 step: {offenders:#?}"
    );
}
