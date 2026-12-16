// SPDX-License-Identifier: BUSL-1.1

//! Source guards of the coordination plane.

/// `coordination::durable_node_id` creates `<dir>/node-id` when no env
/// names the node. Only the boot path (`startup.rs`), which owns the data
/// directory, may call it; a label for a witness or a log line goes
/// through `node_id_label`, which never writes. A lib test that reached
/// the persisting form left `node-id` in the repository root.
#[test]
fn only_startup_persists_the_node_id() {
    const ALLOWED: [&str; 2] = ["src/startup.rs", "src/coordination/mod.rs"];
    let name = ["durable_node", "_id"].concat();
    let offenders = crate::source_scan::ast::outside(&ALLOWED, |src| {
        names_path_leaf(src, &name)
            .into_iter()
            .map(|n| n.to_string())
            .collect()
    });
    assert!(
        offenders.is_empty(),
        "use coordination::node_id_label (never writes) outside startup.rs:\n{}",
        offenders.join("\n")
    );
}

/// Lines where `src` names `leaf` as the last segment of any path: a
/// call, a `use`, an `as` alias, a function pointer, a `<T as Tr>::leaf`.
/// The old scan looked for the text `leaf(` on one line.
fn names_path_leaf(src: &crate::source_scan::ast::Source, leaf: &str) -> Vec<usize> {
    let mut out: Vec<usize> = src
        .prod
        .paths
        .iter()
        .filter(|p| p.segs.last().is_some_and(|s| s == leaf))
        .map(|p| p.line)
        .collect();
    out.sort();
    out.dedup();
    out
}

#[test]
fn the_leaf_guard_sees_aliases_and_pointers() {
    use crate::source_scan::ast::parse;
    let n = |t: &str| names_path_leaf(&parse("f.rs", t), "durable").len();
    assert_eq!(n("fn f() { a::durable(x); }"), 1);
    assert_eq!(n("fn f() { a::\ndurable\n(x); }"), 1, "split over lines");
    assert_eq!(
        n("use a::durable as d;\nfn f() { d(x); }"),
        1,
        "alias: the use names it"
    );
    assert_eq!(n("fn f() { let g = a::durable; }"), 1, "function pointer");
    assert_eq!(n("fn f() { // a::durable(x)\n let s = \"durable(\"; }"), 0);
}

/// The probe folder is spelled in `coordination/cas_probe.rs` only
/// (`PROBE_PREFIX`, `new_probe_key`, `is_probe_key`): a second spelling
/// is a site that can drift from the sweep and from the plaintext checks.
#[test]
fn the_probe_folder_is_spelled_in_one_place() {
    use crate::source_scan::{files, root};
    let name = ["_cw", "probe"].concat();
    let mut bad = Vec::new();
    let mut scanned = 0;
    for path in files("src", "rs") {
        scanned += 1;
        let rel = path
            .strip_prefix(root())
            .unwrap()
            .to_string_lossy()
            .to_string();
        if rel == "src/coordination/cas_probe.rs" {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        for (n, line) in text.lines().enumerate() {
            if line.contains(&name) {
                bad.push(format!("{rel}:{}: {}", n + 1, line.trim()));
            }
        }
    }
    assert!(scanned > 200, "the scan found the sources ({scanned})");
    assert!(
        bad.is_empty(),
        "name the probe folder through `cas_probe::PROBE_PREFIX` / `is_probe_key`:\n{}",
        bad.join("\n")
    );
}

/// The detail of a witness refusal (backend, bucket, key ids, node names)
/// reaches no client: the gate's detail is read in `check_witness` only,
/// and the error that it makes carries `WITNESS_CLIENT_REFUSAL`. Every
/// surface that shows a storage error (S3 XML, form POST, bulk items, job
/// rings) then shows the fixed text.
#[test]
fn the_witness_detail_reaches_no_client() {
    let mut offenders = Vec::new();
    let mut detail_reads = 0;
    let mut fixed_constructors = 0;
    let mut reserved_constructors = 0;
    for (rel, text) in crate::source_scan::prod_sources("src") {
        let prod = crate::source_scan::prod_text(&text);
        if rel != "src/storage/encrypting/witness.rs" && prod.contains("gate.refusal(name, bucket)")
        {
            detail_reads += 1;
            if rel != "src/storage/encrypting/mod.rs" {
                offenders.push(format!("{rel}: reads the detail of the witness gate"));
            }
        }
        for part in prod.split("WritesRefused(").skip(1) {
            let arg = part.trim_start();
            let arg_end = arg.find(')').unwrap_or(arg.len());
            let name: String = arg[..arg_end]
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            let binding = name == "_"
                || name == "String"
                || name
                    .trim_end_matches(".clone(")
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c == '_');
            if arg.starts_with("WITNESS_CLIENT_REFUSAL") {
                fixed_constructors += 1;
                if rel != "src/storage/encrypting/mod.rs" {
                    offenders.push(format!("{rel}: builds a witness refusal"));
                }
            } else if arg.starts_with("RESERVED_CLIENT_REFUSAL") {
                reserved_constructors += 1;
                if rel != "src/storage/encrypting/mod.rs" {
                    offenders.push(format!("{rel}: builds a reserved-name refusal"));
                }
            } else if !binding {
                offenders.push(format!(
                    "{rel}: `WritesRefused({}` carries a text of its own",
                    &arg[..arg.len().min(40)]
                ));
            }
        }
    }
    assert!(offenders.is_empty(), "{offenders:?}");
    assert_eq!(detail_reads, 1, "one reader of the gate detail");
    assert_eq!(fixed_constructors, 1, "one constructor of the refusal");
    assert_eq!(
        reserved_constructors, 1,
        "one constructor of the reserved refusal"
    );
}

/// `write_refusal` is read by the job gates, the rule runs and the admin
/// lists, so it carries the fixed text of the key claim and never its
/// detail (bucket, key label, object name). The detail goes to the log, and
/// to the write error that `api::errors` shortens for a client.
#[test]
fn the_key_claim_detail_reaches_no_job_gate() {
    let mut calls = 0;
    for (rel, text) in crate::source_scan::prod_sources("src") {
        let prod = crate::source_scan::prod_text(&text);
        let n = prod.matches("refusal_detail(").count();
        if rel == "src/storage/encrypting/sentinel.rs" {
            continue;
        }
        calls += n;
        if rel == "src/storage/encrypting/mod.rs" {
            let body = prod
                .split("fn write_refusal(")
                .nth(1)
                .expect("the wrapper answers write_refusal");
            let body = &body[..body.find("\n    }\n").unwrap_or(body.len())];
            assert!(
                body.contains("KEY_CLAIM_CLIENT_REFUSAL")
                    && !body.contains("Some(sentinel::refusal_detail"),
                "write_refusal returns the fixed text of the key claim:\n{body}"
            );
        } else {
            assert_eq!(n, 0, "{rel}: reads the key claim detail");
        }
    }
    assert_eq!(
        calls, 2,
        "the write error, the log of write_refusal, and nothing else"
    );
}
