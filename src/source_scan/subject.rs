// SPDX-License-Identifier: BUSL-1.1

//! The subject of a source guard must exist. A guard that looks for a name
//! (`calls_named("x")`, a fn, a type) passes with no hit when a rename moves
//! the name away: it looks for the old one and finds nothing. This module is
//! the one check for that: a name that a guard looks up is an item (fn,
//! method, type, trait, const, static, module, variant, field, macro) that
//! `src/` defines, or an external name that is listed in `EXTERNAL`.

use std::collections::HashSet;
use std::sync::OnceLock;

use syn::visit::{self, Visit};

/// Names of std and third-party items that guards watch (`spawn`, `build`).
/// `src/` does not define them, so a rename cannot move them. Each has a reason.
pub(crate) const EXTERNAL: &[&str] = &[
    // std / tokio / reqwest / SDK methods that a guard bans or counts
    "spawn",                   // tokio::spawn, JoinSet::spawn
    "spawn_blocking",          // tokio::task::spawn_blocking
    "contains",                // str/slice method
    "len",                     // str/slice method
    "create_multipart_upload", // aws-sdk-s3 fluent builder
    "head_object",             // aws-sdk-s3 fluent builder
    "byte_stream",             // aws-sdk-s3 ByteStream constructor path
    "set_headers",             // s3s::S3Error::set_headers
    "copy_source_if_match",    // aws-sdk-s3 fluent builder
];

/// Every item name that `src/` defines, from the syntax trees (parsed once).
fn defined_items() -> &'static HashSet<String> {
    static SET: OnceLock<HashSet<String>> = OnceLock::new();
    SET.get_or_init(|| {
        let mut v = Names::default();
        for f in super::rust_files("src") {
            let text = std::fs::read_to_string(&f).unwrap();
            let file = syn::parse_file(&text)
                .unwrap_or_else(|e| panic!("{}: syn cannot parse the file: {e}", super::rel(&f)));
            v.visit_file(&file);
        }
        v.0
    })
}

#[derive(Default)]
struct Names(HashSet<String>);

impl Names {
    fn add(&mut self, id: &syn::Ident) {
        self.0.insert(id.to_string());
    }
}

impl<'ast> Visit<'ast> for Names {
    fn visit_item_fn(&mut self, i: &'ast syn::ItemFn) {
        self.add(&i.sig.ident);
        visit::visit_item_fn(self, i);
    }
    fn visit_impl_item_fn(&mut self, i: &'ast syn::ImplItemFn) {
        self.add(&i.sig.ident);
        visit::visit_impl_item_fn(self, i);
    }
    fn visit_trait_item_fn(&mut self, i: &'ast syn::TraitItemFn) {
        self.add(&i.sig.ident);
        visit::visit_trait_item_fn(self, i);
    }
    fn visit_item_struct(&mut self, i: &'ast syn::ItemStruct) {
        self.add(&i.ident);
        for f in i.fields.iter().filter_map(|f| f.ident.as_ref()) {
            self.add(f);
        }
        visit::visit_item_struct(self, i);
    }
    fn visit_item_enum(&mut self, i: &'ast syn::ItemEnum) {
        self.add(&i.ident);
        for v in &i.variants {
            self.add(&v.ident);
        }
        visit::visit_item_enum(self, i);
    }
    fn visit_item_trait(&mut self, i: &'ast syn::ItemTrait) {
        self.add(&i.ident);
        visit::visit_item_trait(self, i);
    }
    fn visit_item_const(&mut self, i: &'ast syn::ItemConst) {
        self.add(&i.ident);
        visit::visit_item_const(self, i);
    }
    fn visit_item_static(&mut self, i: &'ast syn::ItemStatic) {
        self.add(&i.ident);
        visit::visit_item_static(self, i);
    }
    fn visit_item_type(&mut self, i: &'ast syn::ItemType) {
        self.add(&i.ident);
        visit::visit_item_type(self, i);
    }
    fn visit_item_mod(&mut self, i: &'ast syn::ItemMod) {
        self.add(&i.ident);
        visit::visit_item_mod(self, i);
    }
    fn visit_impl_item_const(&mut self, i: &'ast syn::ImplItemConst) {
        self.add(&i.ident);
        visit::visit_impl_item_const(self, i);
    }
    // A local closure that a guard calls by name (`let lockout_answer = ..`).
    fn visit_pat_ident(&mut self, i: &'ast syn::PatIdent) {
        self.add(&i.ident);
        visit::visit_pat_ident(self, i);
    }
    fn visit_item_macro(&mut self, i: &'ast syn::ItemMacro) {
        if let Some(id) = &i.ident {
            self.add(id);
        }
        visit::visit_item_macro(self, i);
    }
}

/// Is `name` an item that `src/` defines (or an `EXTERNAL` name)? A path
/// (`Type::method`) counts when every segment does.
pub(crate) fn exists(name: &str) -> bool {
    name.split("::")
        .filter(|s| !s.is_empty() && *s != "crate" && *s != "self" && *s != "super")
        .all(|seg| defined_items().contains(seg) || EXTERNAL.contains(&seg))
}

/// Panic unless every name exists (see the module doc). `guard` names the
/// guard in the message, so a rename shows which guard to update.
pub(crate) fn require_defined(guard: &str, names: &[&str]) {
    let gone: Vec<&&str> = names.iter().filter(|n| !exists(n)).collect();
    assert!(
        gone.is_empty(),
        "guard `{guard}` looks for {gone:?}, but src/ defines no such item: a rename moved the \
         subject and the guard would pass with no hit. Update the guard to the new name \
         (or add an external name to source_scan::subject::EXTERNAL, with its reason)"
    );
}

/// Panic unless `text` holds every needle: for a guard that matches fixed
/// text of a file that is not Rust (a workflow, a script, a doc).
pub(crate) fn require_text(guard: &str, file: &str, text: &str, needles: &[&str]) {
    let gone: Vec<&&str> = needles.iter().filter(|n| !text.contains(**n)).collect();
    assert!(
        gone.is_empty(),
        "guard `{guard}` looks for {gone:?} in {file}, which does not hold them: the file or its \
         text changed and the guard would pass with no hit. Update the guard"
    );
}

#[test]
fn a_name_that_src_defines_exists() {
    assert!(exists("require_defined"));
    assert!(exists("source_scan::subject::require_defined"));
    assert!(exists("Facts")); // a struct
    assert!(exists("calls_named")); // a method
    require_defined("this test", &["prod_mask", "Facts", "EXTERNAL"]);
}

#[test]
fn a_renamed_subject_turns_the_guard_red() {
    // The guard looked for `prod_mask_old` before a rename to `prod_mask`.
    assert!(!exists("prod_mask_old"));
    let r = std::panic::catch_unwind(|| require_defined("fixture", &["prod_mask_old"]));
    let msg = *r
        .expect_err("a name that no item has must panic")
        .downcast::<String>()
        .unwrap();
    assert!(
        msg.contains("guard `fixture`") && msg.contains("prod_mask_old"),
        "{msg}"
    );
}

#[test]
fn text_that_a_file_lost_turns_the_guard_red() {
    require_text("fixture", "f", "a b c", &["a", "c"]);
    let r = std::panic::catch_unwind(|| require_text("fixture", "f", "a b c", &["d"]));
    assert!(r.is_err());
}
