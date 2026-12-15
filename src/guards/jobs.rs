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
    crate::source_scan::subject::require_defined(
        "job_pages_are_made_by_the_one_from_impl",
        &["KeyPage"],
    );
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
            // The v29 -> v30 step of the config DB drops their v29 copies.
            || rel == "src/config_db/mod.rs"
            // Seeds those v29 tables as an old release wrote them.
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

/// Pure: `line: name` for every call in `src` to one of `names`.
fn calls_to(src: &crate::source_scan::ast::Source, names: &[&str]) -> Vec<String> {
    names
        .iter()
        .flat_map(|n| {
            src.prod
                .calls_named(n)
                .map(move |c| format!("{}: {n}", c.line))
        })
        .collect()
}

/// Pure: the lines of `src` that call `LeaseKeeper::spawn`.
fn keeper_spawns(src: &crate::source_scan::ast::Source) -> Vec<String> {
    src.prod
        .calls_named("spawn")
        .filter(|c| !c.method && c.segs.iter().any(|s| s == "LeaseKeeper"))
        .map(|c| format!("{}: LeaseKeeper::spawn", c.line))
        .collect()
}

#[test]
fn the_job_guards_see_their_calls() {
    use crate::source_scan::ast::parse;
    let src = parse(
        "src/x.rs",
        "fn f() { db.jobs().run_cancel_requested(1); LeaseKeeper::spawn(a); tokio::spawn(b); }",
    );
    assert_eq!(calls_to(&src, &["run_cancel_requested"]).len(), 1);
    assert_eq!(keeper_spawns(&src).len(), 1, "tokio::spawn is not a keeper");
}

/// ONE stop path: a run reads its cancel through its `Control`
/// (`jobs/control.rs`), never from its row.
#[test]
fn the_cancel_of_a_run_is_read_only_by_its_control() {
    let offenders = crate::source_scan::ast::outside(
        &[
            "src/jobs/control.rs",
            "src/config_db/job_store/",
            // The settle reads it again under the lock that writes the final status (H1).
            "src/replication/worker.rs",
        ],
        |src| calls_to(src, &["run_cancel_requested"]),
    );
    assert!(
        offenders.is_empty(),
        "read a run's cancel through its Control:\n{}",
        offenders.join("\n")
    );
}

/// Every job lease renews in the keeper of its run (`RunCtx`): a second
/// renewer kept a lease of a dead run alive.
#[test]
fn job_leases_are_renewed_only_by_the_run_ctx() {
    let mut offenders = crate::source_scan::ast::outside(
        &["src/jobs/run_ctx.rs", "src/background.rs"],
        keeper_spawns,
    );
    offenders.extend(crate::source_scan::ast::outside(
        &[
            "src/jobs/run_ctx.rs",
            "src/coordination/lease.rs",
            "src/config_db/job_store/",
        ],
        |src| calls_to(src, &["oneoff_heartbeat", "rule_lease_renew"]),
    ));
    assert!(
        offenders.is_empty(),
        "renew a job lease only in RunCtx:\n{}",
        offenders.join("\n")
    );
}

/// Every rule lease goes through `CoordinationLease` (an S3 lease when a
/// coordination bucket is set): a SQLite lease is node-local, so a peer
/// runs the same rule at the same time.
#[test]
fn rule_leases_are_taken_through_the_coordination_lease() {
    let offenders = crate::source_scan::ast::outside(
        &[
            "src/coordination/lease.rs",
            "src/config_db/job_store/",
            // The consumer lease of one node (CONSUMER_LEASE_KEY); rules take theirs per drain.
            "src/replication/event_consumer.rs",
        ],
        |src| calls_to(src, &["rule_lease_acquire", "rule_lease_release"]),
    );
    assert!(
        offenders.is_empty(),
        "take a rule lease through CoordinationLease:\n{}",
        offenders.join("\n")
    );
}

/// THE paged loop of a job is `jobs::ObjectWalk` (the replication walk is
/// the other driver): no production loop pages with a `Pager` or retries a
/// listing on its own. The engine's plaintext scan is a scan, not a job.
#[test]
fn job_loops_page_only_through_the_walk() {
    let offenders = crate::source_scan::ast::outside(
        &[
            "src/job_loop.rs",
            "src/jobs/walk.rs",
            "src/deltaglider/engine/plaintext_scan.rs",
        ],
        pager_uses,
    );
    assert!(
        offenders.is_empty(),
        "page a job through jobs::ObjectWalk (a WalkStep), not a Pager:\n{}",
        offenders.join("\n")
    );
}

/// Lines of production code that name the pager or its retry pause (a
/// `use`, a type, a call).
fn pager_uses(src: &crate::source_scan::ast::Source) -> Vec<String> {
    let mut lines: Vec<usize> = src
        .prod
        .paths
        .iter()
        .filter(|p| {
            p.segs
                .iter()
                .any(|s| s == "Pager" || s == "list_retry_delay")
        })
        .map(|p| p.line)
        .collect();
    lines.dedup();
    lines.into_iter().map(|l| l.to_string()).collect()
}

#[test]
fn the_walk_guard_sees_a_pager() {
    use crate::source_scan::ast::parse;
    let n = |t: &str| pager_uses(&parse("src/lifecycle/x.rs", t)).len();
    assert_eq!(n("fn f() { let p = crate::job_loop::Pager::fresh(); }"), 1);
    assert_eq!(n("use crate::job_loop::{ListFailure, Pager};"), 1);
    assert_eq!(n("fn f(p: Pager) {}"), 1);
    assert_eq!(n("fn f() { list_retry_delay(f, 1); }"), 1);
    assert_eq!(n("#[cfg(test)]\nmod t { fn f() { Pager::fresh(); } }"), 0);
    assert_eq!(n("fn f() { ObjectWalk::new(n, b).run(s); }"), 0);
}

/// Pure: `line: for_principal` for every `BulkActor::for_principal` call in
/// a function of `src` that takes no index from `credential_view`.
fn ungated_principal_reads(src: &crate::source_scan::ast::Source) -> Vec<String> {
    let gated: std::collections::BTreeSet<usize> = src
        .prod
        .calls_named("credential_view")
        .map(|c| c.func)
        .collect();
    src.prod
        .calls_named("for_principal")
        .filter(|c| !gated.contains(&c.func))
        .map(|c| format!("{}: for_principal", c.line))
        .collect()
}

#[test]
fn the_principal_guard_sees_an_ungated_read() {
    use crate::source_scan::ast::parse;
    let n = |t: &str| ungated_principal_reads(&parse("src/maintenance/x.rs", t)).len();
    assert_eq!(n("fn f() { BulkActor::for_principal(&iam, &p); }"), 1);
    assert_eq!(
        n("fn f() { let v = c.credential_view(&iam)?; BulkActor::for_principal(v, &p); }"),
        0
    );
    assert_eq!(
        n("fn g() { c.credential_view(&iam); } fn f() { BulkActor::for_principal(&iam, &p); }"),
        1,
        "the view of another function does not count"
    );
}

/// A delete, copy or move job judges its stored principal on every page
/// against the IAM index that the credential gate gives (a stale database
/// refuses), never against the raw index.
#[test]
fn stored_principals_are_judged_through_the_credential_gate() {
    let offenders = crate::source_scan::ast::outside(&[], ungated_principal_reads);
    assert!(
        offenders.is_empty(),
        "take the IAM index of a stored principal from credential_view:\n{}",
        offenders.join("\n")
    );
}

/// ONE start route: every job kind starts through `POST /jobs`
/// (`api/admin/job_start.rs`); a starter reached from another route is a
/// second door with its own checks.
#[test]
fn jobs_start_only_through_the_one_start_route() {
    let mut offenders = crate::source_scan::ast::outside(&["src/api/admin/job_start.rs"], |src| {
        calls_to(
            src,
            &[
                "start_reencrypt",
                "start_backfill",
                "start_migrate",
                "start_delete_job",
                "start_transfer_job",
                "start_verify",
                "start_scan",
            ],
        )
    });
    // The usage Refresh is the one other start of a scan (it waits for it).
    offenders.extend(crate::source_scan::ast::outside(
        &["src/api/admin/scanner.rs", "src/api/admin/bucket_scan.rs"],
        |src| calls_to(src, &["run_to_end"]),
    ));
    offenders.extend(crate::source_scan::ast::outside(
        &[
            "src/config_db/job_store/",
            // The starters of the one start route.
            "src/api/admin/maintenance.rs",
            "src/api/admin/objects.rs",
            "src/api/admin/replication.rs",
            "src/api/admin/bucket_scan.rs",
            // The re-encrypt job that boot queues for a never-encrypted bucket.
            "src/maintenance/conversion.rs",
        ],
        |src| {
            calls_to(
                src,
                &[
                    "oneoff_create",
                    "oneoff_create_scoped",
                    "oneoff_create_browser",
                ],
            )
        },
    ));
    assert!(
        offenders.is_empty(),
        "start a job through POST /jobs (job_start.rs):\n{}",
        offenders.join("\n")
    );
}

/// A parity audit runs only as a `verify` job (`replication/verify.rs`): an
/// audit started anywhere else has no run row, no lease and no cancel.
#[test]
fn parity_audits_run_only_as_verify_jobs() {
    let offenders = crate::source_scan::ast::outside(&["src/replication/verify.rs"], |src| {
        calls_to(src, &["parity_audit", "parity_recheck_unresolved"])
    });
    assert!(
        offenders.is_empty(),
        "run a parity audit through a verify job:\n{}",
        offenders.join("\n")
    );
}
