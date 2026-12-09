// SPDX-License-Identifier: BUSL-1.1

//! THE object selector of replication rules, lifecycle rules, event
//! destinations and the filter preview: one compiler and one verdict, so a
//! rule, its preview and its delete paths agree on every key.
//!
//! Semantics (the `globset` defaults):
//! - A glob matches the WHOLE key from the bucket root. A rule's prefix is
//!   part of the key: with prefix `ror/`, `builds/**` matches nothing and
//!   `ror/builds/**` matches the builds.
//! - `*` matches any run of characters, `/` included: `*.tmp` matches
//!   `logs/a.tmp`, and `logs/*` matches every key under `logs/`.
//! - `**` matches any depth, `?` one character, `[ab]` a class, `{a,b}`
//!   either form.
//! - An empty include list includes every key. An exclude wins over an
//!   include.
//! - A key that is no client object
//!   ([`crate::storage::listing_facts::is_user_object_key`]) is never selected.

use globset::{Glob, GlobSet, GlobSetBuilder};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A glob that does not compile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidGlob {
    pub pattern: String,
    pub reason: String,
}

impl std::fmt::Display for InvalidGlob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "invalid glob {:?}: {}", self.pattern, self.reason)
    }
}

/// Compile one list of globs; the first glob that does not compile is the
/// error. An empty list compiles to an empty set.
fn compile(patterns: &[String]) -> Result<GlobSet, InvalidGlob> {
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        let glob = Glob::new(pattern).map_err(|e| InvalidGlob {
            pattern: pattern.clone(),
            reason: e.to_string(),
        })?;
        builder.add(glob);
    }
    builder.build().map_err(|e| InvalidGlob {
        pattern: patterns.join(", "),
        reason: e.to_string(),
    })
}

fn first_match(set: &GlobSet, key: &str) -> Option<usize> {
    set.matches(key).into_iter().min()
}

/// Whether one glob compiles.
pub fn check(pattern: &str) -> Result<(), InvalidGlob> {
    Glob::new(pattern).map(|_| ()).map_err(|e| InvalidGlob {
        pattern: pattern.to_string(),
        reason: e.to_string(),
    })
}

/// One compiled list of globs.
#[derive(Debug, Clone)]
pub struct Globs {
    set: GlobSet,
}

impl Globs {
    /// The first glob that does not compile is the error.
    pub fn compile(patterns: &[String]) -> Result<Self, InvalidGlob> {
        compile(patterns).map(|set| Self { set })
    }

    pub fn empty() -> Self {
        Self {
            set: GlobSet::empty(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.set.is_empty()
    }

    pub fn is_match(&self, key: &str) -> bool {
        self.set.is_match(key)
    }

    /// The positions of every glob that matches `key`.
    pub fn matches(&self, key: &str) -> Vec<usize> {
        self.set.matches(key)
    }

    fn first_match(&self, key: &str) -> Option<usize> {
        first_match(&self.set, key)
    }
}

/// Which objects an event destination acts on (its `select` block).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ObjectSelector {
    /// Only this bucket. Absent = every bucket.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bucket: Option<String>,
    /// Only keys that start with this text. Empty = every key.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prefix: String,
    /// Only keys that match one of these globs. Empty = every key.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub include: Vec<String>,
    /// Never keys that match one of these globs (an exclude wins).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<String>,
}

impl ObjectSelector {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    pub fn compile(&self) -> Result<CompiledSelector, InvalidGlob> {
        CompiledSelector::new(
            self.bucket.as_deref(),
            &self.prefix,
            &self.include,
            &self.exclude,
        )
    }
}

/// What a selector says about one object. An index names the glob that
/// decided: its position in the include or the exclude list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectorVerdict {
    /// Selected: no include list (`None`), or this include matched.
    Included(Option<usize>),
    /// This exclude matched (it wins over any include).
    Excluded(usize),
    /// There is an include list and no include matched.
    NotIncluded,
    /// No client object: a folder marker or a proxy or config-sync file.
    Internal,
    /// The selector names another bucket.
    OtherBucket,
    /// The key does not start with the selector's prefix.
    OutsidePrefix,
}

impl SelectorVerdict {
    pub fn is_selected(self) -> bool {
        matches!(self, Self::Included(_))
    }
}

/// A selector compiled once, then asked per object.
#[derive(Debug, Clone)]
pub struct CompiledSelector {
    bucket: Option<String>,
    prefix: String,
    include: Globs,
    exclude: Globs,
}

impl CompiledSelector {
    /// `bucket: None` = every bucket; `prefix` is matched as written.
    pub fn new(
        bucket: Option<&str>,
        prefix: &str,
        include: &[String],
        exclude: &[String],
    ) -> Result<Self, InvalidGlob> {
        Ok(Self {
            bucket: bucket.map(str::to_string).filter(|b| !b.trim().is_empty()),
            prefix: prefix.to_string(),
            include: Globs::compile(include)?,
            exclude: Globs::compile(exclude)?,
        })
    }

    /// Every client object of every bucket.
    pub fn all() -> Self {
        Self {
            bucket: None,
            prefix: String::new(),
            include: Globs::empty(),
            exclude: Globs::empty(),
        }
    }

    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    /// The verdict on the object `key` of `bucket`.
    pub fn verdict(&self, bucket: &str, key: &str) -> SelectorVerdict {
        if self.bucket.as_deref().is_some_and(|b| b != bucket) {
            return SelectorVerdict::OtherBucket;
        }
        self.key_verdict(key)
    }

    /// The verdict on `key` of a bucket that is known to match (a walk or a
    /// listing of the selector's own bucket).
    pub fn key_verdict(&self, key: &str) -> SelectorVerdict {
        if !key.starts_with(&self.prefix) {
            return SelectorVerdict::OutsidePrefix;
        }
        if !crate::storage::listing_facts::is_user_object_key(key) {
            return SelectorVerdict::Internal;
        }
        if let Some(i) = self.exclude.first_match(key) {
            return SelectorVerdict::Excluded(i);
        }
        if self.include.is_empty() {
            return SelectorVerdict::Included(None);
        }
        match self.include.first_match(key) {
            Some(i) => SelectorVerdict::Included(Some(i)),
            None => SelectorVerdict::NotIncluded,
        }
    }

    pub fn selects(&self, bucket: &str, key: &str) -> bool {
        self.verdict(bucket, key).is_selected()
    }

    pub fn selects_key(&self, key: &str) -> bool {
        self.key_verdict(key).is_selected()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sel(include: &[&str], exclude: &[&str]) -> CompiledSelector {
        let v = |g: &[&str]| g.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        CompiledSelector::new(None, "", &v(include), &v(exclude)).unwrap()
    }

    /// The semantics the docs and the preview promise.
    #[test]
    fn the_glob_semantics() {
        for (glob, key, hit) in [
            // `*` crosses `/`.
            ("*.tmp", "logs/a.tmp", true),
            ("logs/*", "logs/x/y.zip", true),
            // The whole key, from the bucket root.
            ("builds/**", "ror/builds/a.zip", false),
            ("ror/builds/**", "ror/builds/a.zip", true),
            ("**/reports/**", "ror/e2e/reports/x.png", true),
            ("ror/*.zip", "ror/builds/a.zip", true),
            ("?.zip", "a.zip", true),
            ("[ab].zip", "c.zip", false),
            ("*.{zip,tar}", "x/y.tar", true),
        ] {
            assert_eq!(sel(&[glob], &[]).selects_key(key), hit, "{glob} vs {key}");
        }
    }

    #[test]
    fn an_exclude_wins_and_the_deciding_glob_is_named() {
        let s = sel(&["ror/**", "*.zip"], &["*.tmp", "ror/tmp/**"]);
        assert_eq!(s.key_verdict("ror/tmp/a.tmp"), SelectorVerdict::Excluded(0));
        assert_eq!(
            s.key_verdict("ror/a.zip"),
            SelectorVerdict::Included(Some(0))
        );
        assert_eq!(s.key_verdict("x/a.zip"), SelectorVerdict::Included(Some(1)));
        assert_eq!(s.key_verdict("x/a.txt"), SelectorVerdict::NotIncluded);
        assert_eq!(
            sel(&[], &[]).key_verdict("x/a.txt"),
            SelectorVerdict::Included(None)
        );
    }

    /// Bucket, then prefix, then client object, then the globs.
    #[test]
    fn the_verdict_order() {
        let v = |g: &[&str]| g.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let s = CompiledSelector::new(Some("releases"), "ror/", &v(&[]), &v(&["**"])).unwrap();
        assert_eq!(s.verdict("other", "ror/a"), SelectorVerdict::OtherBucket);
        assert_eq!(s.verdict("releases", "x/a"), SelectorVerdict::OutsidePrefix);
        assert_eq!(s.verdict("releases", "ror/"), SelectorVerdict::Internal);
        assert_eq!(
            s.verdict("releases", "ror/.deltaglider/config.db"),
            SelectorVerdict::Internal
        );
        assert_eq!(s.verdict("releases", "ror/a"), SelectorVerdict::Excluded(0));
        // An empty bucket name is no bucket constraint.
        let any = CompiledSelector::new(Some(" "), "", &[], &[]).unwrap();
        assert!(any.selects("whatever", "a"));
        // The prefix is matched as written: `ror` also takes `rorx/`.
        let raw = CompiledSelector::new(None, "ror", &[], &[]).unwrap();
        assert!(raw.selects_key("rorx/a"));
    }

    #[test]
    fn a_bad_glob_is_named() {
        let err = Globs::compile(&["ok/**".into(), "bad[".into()]).unwrap_err();
        assert_eq!(err.pattern, "bad[");
        assert_eq!(check("bad[").unwrap_err().pattern, "bad[");
        assert!(check("ok/**").is_ok());
    }
}
