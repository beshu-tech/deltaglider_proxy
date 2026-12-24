// SPDX-License-Identifier: BUSL-1.1

//! THE source scanner that every source guard uses: one file walker and one
//! definition of "production lines". A guard that cut a file at its first
//! `#[cfg(test)]` stopped at the first test-only ITEM (a `#[cfg(test)] fn`)
//! and never saw the production code after it.

use std::path::{Path, PathBuf};

/// The `syn` view of the sources (`src/source_scan/ast.rs`).
pub(crate) mod ast;

/// The check that a guard's subject still exists (`src/source_scan/subject.rs`).
pub(crate) mod subject;

/// The crate root (`CARGO_MANIFEST_DIR`).
pub(crate) fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// Every `.rs` file under `dir` (relative to the crate root), sorted.
pub(crate) fn rust_files(dir: &str) -> Vec<PathBuf> {
    files(dir, "rs")
}

/// Every file with extension `ext` under `dir` (relative to the crate
/// root), sorted. THE walker: no guard keeps its own.
pub(crate) fn files(dir: &str, ext: &str) -> Vec<PathBuf> {
    fn walk(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, ext, out);
            } else if path.extension().is_some_and(|e| e == ext) {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    walk(&root().join(dir), ext, &mut out);
    out.sort();
    out
}

/// The text of `path` (relative to the crate root).
pub(crate) fn read(path: &str) -> String {
    std::fs::read_to_string(root().join(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// `path` relative to the crate root, with `/` separators.
pub(crate) fn rel(path: &Path) -> String {
    path.strip_prefix(root())
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Lines of every `#[cfg(test)] mod NAME { ... }` body in `text`, with
/// their 1-based line numbers. Brace counting is per line: good enough
/// for rustfmt-formatted sources (the scan covers all of `src/`).
pub(crate) fn test_module_lines(text: &str) -> Vec<(usize, &str)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].trim() != "#[cfg(test)]" {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < lines.len() && lines[j].trim_start().starts_with("#[") {
            j += 1;
        }
        let head = lines.get(j).map(|l| l.trim_start()).unwrap_or("");
        if !(is_mod_head(head) && head.ends_with('{')) {
            i = j;
            continue;
        }
        let mut depth: i64 = 0;
        let mut k = j;
        while k < lines.len() {
            depth += lines[k].matches('{').count() as i64;
            depth -= lines[k].matches('}').count() as i64;
            out.push((k + 1, lines[k]));
            if depth <= 0 && k > j {
                break;
            }
            k += 1;
        }
        i = k + 1;
    }
    out
}

/// `(name, text)` of the function that holds line `at` (0-based) of
/// `text`: the nearest `fn` header above it, to the closing brace at the
/// header's indentation. Text-based, for rustfmt-formatted sources.
pub(crate) fn enclosing_fn(text: &str, at: usize) -> (String, String) {
    let lines: Vec<&str> = text.lines().collect();
    let header = |l: &str| -> Option<String> {
        let l = l.trim_start();
        let l = l
            .strip_prefix("pub(crate) ")
            .or(l.strip_prefix("pub(super) "))
            .or(l.strip_prefix("pub "))
            .unwrap_or(l);
        let l = l.strip_prefix("async ").unwrap_or(l);
        let rest = l.strip_prefix("fn ")?;
        Some(rest.split(['(', '<']).next()?.to_string())
    };
    let Some(start) = (0..=at.min(lines.len().saturating_sub(1)))
        .rev()
        .find(|i| header(lines[*i]).is_some())
    else {
        return (String::new(), String::new());
    };
    let indent = lines[start].len() - lines[start].trim_start().len();
    // (No bare brace in a literal: the production-line mask counts them.)
    let close = format!("{}{}", " ".repeat(indent), '\u{7d}');
    let end = lines[start..]
        .iter()
        .position(|l| l.starts_with(&close))
        .map_or(lines.len() - 1, |p| start + p);
    (
        header(lines[start]).unwrap_or_default(),
        lines[start..=end].join("\n"),
    )
}

/// The text of `fn name` in `text` (see [`enclosing_fn`]).
pub(crate) fn fn_body(text: &str, name: &str) -> String {
    let at = text
        .lines()
        .position(|l| l.contains(&format!("fn {name}(")))
        .unwrap_or_else(|| panic!("fn {name} exists"));
    enclosing_fn(text, at).1
}

/// `mask[i]` is true when line `i` (0-based) of `text` is production
/// code: outside every `#[cfg(test)] mod` body. A test-only item
/// (`#[cfg(test)] fn`) counts as production: the scan stays strict.
pub(crate) fn prod_mask(text: &str) -> Vec<bool> {
    let mut mask = vec![true; text.lines().count()];
    for (n, _) in test_module_lines(text) {
        mask[n - 1] = false;
    }
    mask
}

/// Production lines of `text`, with 1-based line numbers.
pub(crate) fn prod_lines(text: &str) -> Vec<(usize, &str)> {
    let mask = prod_mask(text);
    text.lines()
        .enumerate()
        .filter(|(i, _)| mask[*i])
        .map(|(i, l)| (i + 1, l))
        .collect()
}

/// The text of production function `name` in `file` (from its `fn`
/// line to the next `fn` line).
pub(crate) fn prod_fn_text(file: &str, name: &str) -> String {
    let text = prod_text(&read(file));
    let start = text
        .find(&format!("fn {name}("))
        .or_else(|| text.find(&format!("fn {name}<")))
        .unwrap_or_else(|| panic!("{file}: no fn {name}"));
    let rest = &text[start + 3..];
    let end = ["\nfn ", " fn "]
        .iter()
        .filter_map(|p| rest.find(p))
        .min()
        .unwrap_or(rest.len());
    rest[..end].to_string()
}

/// Production code of `text` as one string (for multi-line matches).
pub(crate) fn prod_text(text: &str) -> String {
    prod_lines(text)
        .into_iter()
        .map(|(_, l)| l)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Is `line` the head of a module: `mod x`, `pub mod x`, `pub(crate) mod x`, `pub(super) mod x`?
fn is_mod_head(line: &str) -> bool {
    let rest = line.strip_prefix("pub").map_or(line, |r| {
        let r = r
            .strip_prefix('(')
            .map_or(r, |r| r.split_once(')').map_or(r, |(_, t)| t));
        r.trim_start()
    });
    rest.starts_with("mod ")
}

/// The text before the first `#[cfg(test)] mod`: the production head of a file.
/// A `#[cfg(test)]` on another item does not end it, and braces inside string
/// literals cannot confuse it (unlike the brace count of `prod_mask`).
pub(crate) fn prod_head(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].trim() == "#[cfg(test)]" {
            let mut j = i + 1;
            while j < lines.len() && lines[j].trim_start().starts_with("#[") {
                j += 1;
            }
            if is_mod_head(lines.get(j).map_or("", |l| l.trim_start())) {
                return lines[..i].join("\n");
            }
            i = j;
        }
        i += 1;
    }
    text.to_string()
}

/// Files declared as `#[cfg(test)] mod NAME;` (test module in its own
/// file), also with a `#[path = "FILE.rs"]` line between the two.
pub(crate) fn out_of_line_test_modules(files: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(file).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for (i, w) in lines.windows(2).enumerate() {
            if let Some(path) = w[1]
                .trim()
                .strip_prefix("#[path = \"")
                .and_then(|p| p.strip_suffix("\"]"))
            {
                if w[0].trim() == "#[cfg(test)]"
                    && lines.get(i + 2).is_some_and(|l| l.trim().ends_with(';'))
                {
                    out.push(file.parent().unwrap().join(path));
                }
                continue;
            }
            let decl = w[1].trim();
            let decl = decl.strip_prefix("pub(crate) ").unwrap_or(decl);
            let decl = decl.strip_prefix("pub ").unwrap_or(decl);
            // The memory-bound test binary's module is test code too.
            let test_attr = ["#[cfg(test)]", "#[cfg(feature = \"test-support\")]"];
            if !test_attr.contains(&w[0].trim())
                || !decl.starts_with("mod ")
                || !decl.ends_with(';')
            {
                continue;
            }
            let name = &decl["mod ".len()..decl.len() - 1];
            let dir = if file
                .file_name()
                .is_some_and(|n| n == "mod.rs" || n == "lib.rs")
            {
                file.parent().unwrap().to_path_buf()
            } else {
                file.with_extension("")
            };
            out.push(dir.join(format!("{name}.rs")));
        }
    }
    out
}

/// `(rel path, text)` of every production source file under `dir`: the
/// out-of-line test modules (`#[cfg(test)] mod x;`) are left out.
pub(crate) fn prod_sources(dir: &str) -> Vec<(String, String)> {
    let tests = out_of_line_test_modules(&rust_files("src"));
    rust_files(dir)
        .into_iter()
        .filter(|f| !tests.contains(f))
        .map(|f| (rel(&f), std::fs::read_to_string(&f).unwrap()))
        .collect()
}

#[test]
fn prod_head_ends_at_the_first_test_module_only() {
    let src = "fn a() {}\n#[cfg(test)]\nfn only_in_tests() {}\nfn b() {}\n#[cfg(test)]\nmod tests {\n    fn c() {}\n}\n";
    let head = prod_head(src);
    assert!(
        head.contains("fn b()") && !head.contains("fn c()"),
        "{head}"
    );
    assert_eq!(prod_head("fn a() {}"), "fn a() {}");
    // A module with a visibility is a test module too (s3_adapter_s3s/multipart.rs).
    for vis in ["pub(super) ", "pub(crate) ", "pub "] {
        let src = format!("fn a() {{}}\n#[cfg(test)]\n{vis}mod t {{\n    fn c() {{}}\n}}\n");
        assert_eq!(prod_head(&src), "fn a() {}", "{vis}");
        assert!(!prod_text(&src).contains("fn c()"), "{vis}");
    }
}

#[test]
fn prod_lines_skip_test_modules_only() {
    let src = "fn a() {}\n#[cfg(test)]\nfn only_in_tests() {}\nfn b() {}\n\
               #[cfg(test)]\nmod tests {\n    fn t() { x() }\n}\nfn c() {}\n";
    let prod: Vec<&str> = prod_lines(src).into_iter().map(|(_, l)| l).collect();
    assert_eq!(
        prod,
        [
            "fn a() {}",
            "#[cfg(test)]",
            "fn only_in_tests() {}",
            "fn b() {}",
            "#[cfg(test)]",
            "fn c() {}"
        ],
        "code after a test-only item is production; a test module is not"
    );
    assert_eq!(prod_lines(src)[5].0, 9, "line numbers are the file's");
    assert!(prod_text(src).contains("fn b() {}\n#[cfg(test)]\nfn c() {}"));
}

#[test]
fn scan_finds_sources_and_out_of_line_test_files() {
    let files = rust_files("src");
    assert!(files.len() > 100, "scan found the sources");
    let tests = out_of_line_test_modules(&files);
    assert!(!tests.is_empty(), "found the out-of-line test modules");
    assert!(
        tests
            .iter()
            .any(|t| rel(t) == "src/s3_adapter_s3s/copy_cost_tests.rs"),
        "a `#[path]` test module counts"
    );
    assert!(prod_sources("src")
        .iter()
        .all(|(rel, _)| { !tests.iter().any(|t| crate::source_scan::rel(t) == *rel) }));
}
