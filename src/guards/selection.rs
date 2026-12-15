// SPDX-License-Identifier: BUSL-1.1

//! Source guards of object selection: one glob engine, one user-object rule.

/// `globset` is named only by the selector (`glob_filter.rs`) and by
/// admission, which keeps its own match model (`glob_reach` reads the glob
/// internals).
#[test]
fn globset_is_named_only_by_the_selector_and_admission() {
    let allowed = ["src/glob_filter.rs", "src/admission/"];
    let mut offenders = Vec::new();
    for (rel, text) in crate::source_scan::prod_sources("src") {
        if allowed.iter().any(|a| rel == *a || rel.starts_with(a)) {
            continue;
        }
        for (n, line) in crate::source_scan::prod_lines(&text) {
            if line.contains("globset::") {
                offenders.push(format!("{rel}:{n}"));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "select objects through glob_filter::{{CompiledSelector, Globs, check}}:\n{}",
        offenders.join("\n")
    );
}

/// One rule of which keys are client objects: `listing_facts::
/// is_user_object_key`. A second copy drifted before (`.deltaglider/` in
/// one, `.dg` in another).
#[test]
fn one_definition_of_a_user_object() {
    crate::source_scan::subject::require_defined(
        "one_definition_of_a_user_object",
        &["is_user_object_key"],
    );
    let mut defs = Vec::new();
    for (rel, text) in crate::source_scan::prod_sources("src") {
        let prod = crate::source_scan::prod_text(&text);
        for name in [
            "fn is_user_object_key(",
            "fn is_internal_key(",
            "fn is_dg_internal(",
            "fn is_skippable_key(",
        ] {
            if prod.contains(name) {
                defs.push(format!("{rel}: {name}"));
            }
        }
    }
    assert_eq!(
        defs,
        ["src/storage/listing_facts.rs: fn is_user_object_key("],
        "use storage::listing_facts::is_user_object_key"
    );
}
