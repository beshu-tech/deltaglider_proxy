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
