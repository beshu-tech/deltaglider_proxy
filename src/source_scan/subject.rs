// SPDX-License-Identifier: BUSL-1.1

//! The subject of a source guard must exist. A guard that looks for a name
//! (`calls_named("x")`, a fn, a type) passes with no hit when a rename moves
//! the name away: it looks for the old one and finds nothing. This module is
//! the one check for that: a name that a guard looks up is an item (fn,
//! method, type, trait, const, static, module, variant, field, macro) that
//! `src/` defines, or an external name that is listed in `EXTERNAL`.

use std::collections::{HashMap, HashSet};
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
    "as_etag",                 // s3s ETagCondition
    "into_etag",               // s3s ETagCondition
    "set_host",                // s3s::service::S3ServiceBuilder::set_host
];

/// What `src/` defines: item names (functions, methods, types, traits,
/// constants, statics, modules, variants, macros). A field is known only as
/// `Struct::field`; a local variable is no item.
#[derive(Default)]
struct Defs {
    /// Bare name -> how many items carry it.
    bare: HashMap<String, usize>,
    /// `Type::method`, `Trait::method`, `Enum::Variant`, `Struct::field`, and
    /// `module::item` for a free item (the module is its file or inline `mod`).
    qualified: HashSet<String>,
}

fn defs() -> &'static Defs {
    static SET: OnceLock<Defs> = OnceLock::new();
    SET.get_or_init(|| {
        let mut v = Names::default();
        for f in super::rust_files("src") {
            let text = std::fs::read_to_string(&f).unwrap();
            let file = syn::parse_file(&text)
                .unwrap_or_else(|e| panic!("{}: syn cannot parse the file: {e}", super::rel(&f)));
            v.module = vec![module_of_file(&super::rel(&f))];
            v.visit_file(&file);
        }
        v.defs
    })
}

/// `src/a/b.rs` -> `b`, `src/a/mod.rs` -> `a`: the module that a file is.
fn module_of_file(rel: &str) -> String {
    let path = std::path::Path::new(rel);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    if stem == "mod" {
        path.parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string()
    } else {
        stem.to_string()
    }
}

#[derive(Default)]
struct Names {
    defs: Defs,
    /// The type or trait whose items the visitor is in.
    owners: Vec<String>,
    /// The module (file or inline `mod`) the visitor is in.
    module: Vec<String>,
}

impl Names {
    fn add(&mut self, id: &syn::Ident) {
        *self.defs.bare.entry(id.to_string()).or_default() += 1;
        for o in &self.owners {
            self.defs.qualified.insert(format!("{o}::{id}"));
        }
        if self.owners.is_empty() {
            if let Some(m) = self.module.last() {
                self.defs.qualified.insert(format!("{m}::{id}"));
            }
        }
    }
}

fn self_type_name(ty: &syn::Type) -> Option<String> {
    match ty {
        syn::Type::Path(p) => p.path.segments.last().map(|s| s.ident.to_string()),
        syn::Type::Reference(r) => self_type_name(&r.elem),
        _ => None,
    }
}

/// `{ let x = ..; move |a| .. }` or a closure: a local function that a guard may call.
fn is_closure_value(e: &syn::Expr) -> bool {
    match e {
        syn::Expr::Closure(_) => true,
        syn::Expr::Block(b) => {
            matches!(b.block.stmts.last(), Some(syn::Stmt::Expr(e, None)) if is_closure_value(e))
        }
        _ => false,
    }
}

impl<'ast> Visit<'ast> for Names {
    fn visit_item_fn(&mut self, i: &'ast syn::ItemFn) {
        // A free (or nested) function has no owner, even inside an impl method.
        let owners = std::mem::take(&mut self.owners);
        self.add(&i.sig.ident);
        self.owners = owners;
        visit::visit_item_fn(self, i);
    }
    fn visit_item_impl(&mut self, i: &'ast syn::ItemImpl) {
        let mut pushed = 0;
        if let Some(t) = self_type_name(&i.self_ty) {
            self.owners.push(t);
            pushed += 1;
        }
        if let Some((path, _)) = &i.trait_ {
            if let Some(seg) = path.segments.last() {
                self.owners.push(seg.ident.to_string());
                pushed += 1;
            }
        }
        visit::visit_item_impl(self, i);
        self.owners.truncate(self.owners.len() - pushed);
    }
    fn visit_impl_item_fn(&mut self, i: &'ast syn::ImplItemFn) {
        self.add(&i.sig.ident);
        visit::visit_impl_item_fn(self, i);
    }
    fn visit_impl_item_const(&mut self, i: &'ast syn::ImplItemConst) {
        self.add(&i.ident);
        visit::visit_impl_item_const(self, i);
    }
    fn visit_item_trait(&mut self, i: &'ast syn::ItemTrait) {
        self.add(&i.ident);
        self.owners.push(i.ident.to_string());
        visit::visit_item_trait(self, i);
        self.owners.pop();
    }
    fn visit_trait_item_fn(&mut self, i: &'ast syn::TraitItemFn) {
        self.add(&i.sig.ident);
        visit::visit_trait_item_fn(self, i);
    }
    fn visit_item_struct(&mut self, i: &'ast syn::ItemStruct) {
        self.add(&i.ident);
        for f in i.fields.iter().filter_map(|f| f.ident.as_ref()) {
            self.defs.qualified.insert(format!("{}::{f}", i.ident));
        }
        visit::visit_item_struct(self, i);
    }
    fn visit_item_enum(&mut self, i: &'ast syn::ItemEnum) {
        self.add(&i.ident);
        for v in &i.variants {
            *self.defs.bare.entry(v.ident.to_string()).or_default() += 1;
            self.defs
                .qualified
                .insert(format!("{}::{}", i.ident, v.ident));
        }
        visit::visit_item_enum(self, i);
    }
    fn visit_item_const(&mut self, i: &'ast syn::ItemConst) {
        let owners = std::mem::take(&mut self.owners);
        self.add(&i.ident);
        self.owners = owners;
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
        self.module.push(i.ident.to_string());
        visit::visit_item_mod(self, i);
        self.module.pop();
    }
    fn visit_item_macro(&mut self, i: &'ast syn::ItemMacro) {
        if let Some(id) = &i.ident {
            self.add(id);
        }
        visit::visit_item_macro(self, i);
    }
    // `let lockout_answer = { .. move |..| .. };`: a local function that a guard calls by name.
    fn visit_local(&mut self, i: &'ast syn::Local) {
        if let (syn::Pat::Ident(p), Some(init)) = (&i.pat, &i.init) {
            if is_closure_value(&init.expr) {
                let owners = std::mem::take(&mut self.owners);
                self.add(&p.ident);
                self.owners = owners;
            }
        }
        visit::visit_local(self, i);
    }
}

/// Does `src/` define an item with this bare name, or is it an `EXTERNAL` name?
/// For the call lookups of the syntax-tree guards, which know only a call name.
pub(crate) fn exists(name: &str) -> bool {
    defs().bare.contains_key(name) || EXTERNAL.contains(&name)
}

/// The verdict on one name of `require_defined`: `None` when it is fine.
/// - `Type::method` (or `Trait::method`, `Enum::Variant`, `Struct::field`): the
///   same impl, trait, enum or struct defines it. `module::item`: that module
///   (a file or an inline `mod`) defines the free item.
/// - a bare name: exactly one item carries it. A generic name that several
///   items carry (`store`, `delete`, `Client`) must be written `Type::method`,
///   because a rename of one item would leave the others and the guard green.
fn refusal(name: &str) -> Option<String> {
    let d = defs();
    let segs: Vec<&str> = name
        .split("::")
        .filter(|s| !s.is_empty() && !["crate", "self", "super"].contains(s))
        .collect();
    match segs.as_slice() {
        [one] => match d.bare.get(*one) {
            Some(1) => None,
            Some(n) => Some(format!(
                "`{name}` is carried by {n} items: write it as `Type::{name}`"
            )),
            None if EXTERNAL.contains(one) => None,
            None => Some(format!("`{name}` is defined nowhere in src/")),
        },
        [.., owner, item] => {
            let pair = format!("{owner}::{item}");
            if d.qualified.contains(&pair) {
                None
            } else {
                Some(format!(
                    "no impl, trait, enum, struct or module `{owner}` defines `{item}`"
                ))
            }
        }
        [] => Some("empty name".into()),
    }
}

/// Panic unless every name resolves (see the module doc). `guard` names the
/// guard in the message, so a rename shows which guard to update.
pub(crate) fn require_defined(guard: &str, names: &[&str]) {
    let gone: Vec<String> = names.iter().filter_map(|n| refusal(n)).collect();
    assert!(
        gone.is_empty(),
        "guard `{guard}` looks for names that src/ does not define once: {gone:?}. A rename moved \
         the subject and the guard would pass with no hit. Update the guard to the new name \
         (or add an external name to source_scan::subject::EXTERNAL, with its reason)"
    );
}

/// The check of a call lookup (`calls_named`): the call name is a method name,
/// so any item of that name (or an external one) is enough.
pub(crate) fn require_exists(guard: &str, name: &str) {
    assert!(
        exists(name),
        "guard `{guard}` looks for the call `{name}`, but src/ defines no such item: a rename moved \
         the subject and the guard would pass with no hit. Update the guard to the new name \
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
    assert!(exists("calls_named")); // a method
    assert!(exists("lockout_answer")); // a local closure
    require_defined(
        "this test",
        &["prod_mask", "EXTERNAL", "Facts::calls_named"],
    );
    require_defined(
        "this test",
        &["subject::require_defined", "Defs", "Facts::real"],
    );
}

#[test]
fn a_renamed_subject_turns_the_guard_red() {
    // The guard looked for `prod_mask_old` before a rename to `prod_mask`.
    assert!(!exists("prod_mask_old"));
    let msg = refusal_message(&["prod_mask_old"]);
    assert!(
        msg.contains("guard `fixture`") && msg.contains("prod_mask_old"),
        "{msg}"
    );
    // A method renamed inside its impl, with the type kept.
    assert!(refusal("Facts::calls_named_old").is_some());
    // The right item in the wrong module.
    assert!(refusal("subject::prod_mask").is_some());
}

#[test]
fn a_generic_name_must_say_its_owner() {
    // `new` is carried by many types: a bare `new` would stay green when one is renamed.
    assert!(defs().bare.get("new").copied().unwrap_or(0) > 1);
    assert!(refusal("new").is_some_and(|m| m.contains("write it as `Type::new`")));
    // A field is known only through its struct; a local variable is no item.
    assert!(refusal("real").is_some());
    assert!(refusal("Facts::real").is_none());
}

fn refusal_message(names: &[&str]) -> String {
    let names = names.to_vec();
    let r = std::panic::catch_unwind(move || require_defined("fixture", &names));
    *r.expect_err("a name that no item has must panic")
        .downcast::<String>()
        .unwrap()
}

#[test]
fn text_that_a_file_lost_turns_the_guard_red() {
    require_text("fixture", "f", "a b c", &["a", "c"]);
    let r = std::panic::catch_unwind(|| require_text("fixture", "f", "a b c", &["d"]));
    assert!(r.is_err());
}
