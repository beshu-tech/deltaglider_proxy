// SPDX-License-Identifier: BUSL-1.1

//! THE parse of every document an operator or an admin client sends: admin
//! request bodies, job `params`, section merge patches and config documents.
//! A key that the target type does not read is an error, never dropped, also
//! in a type without `deny_unknown_fields`.
//!
//! serde buffers an internally tagged or untagged enum and a `flatten` field
//! before it knows the target type; a key inside such a buffer never reaches
//! this check, so those types carry `deny_unknown_fields` themselves (the
//! admin body table, `api/admin/bodies_tests.rs`, sends a key to each).

use serde::de::{Deserialize, Deserializer};

/// A parse error: serde's own (with its path), or a key the type does not read.
#[derive(Debug)]
pub enum StrictError<E> {
    Data(serde_path_to_error::Error<E>),
    /// `path` ends in the key (`items[0].replac`); `name` is the key.
    Unknown {
        path: String,
        name: String,
    },
}

impl<E: std::fmt::Display> StrictError<E> {
    /// The path of the error (`.` is the document itself).
    pub fn path(&self) -> String {
        match self {
            Self::Data(e) => e.path().to_string(),
            Self::Unknown { path, .. } => path.clone(),
        }
    }

    /// serde's words for the error, without the path.
    pub fn text(&self) -> String {
        match self {
            Self::Data(e) => e.inner().to_string(),
            Self::Unknown { name, .. } => unknown_text(name),
        }
    }

    /// serde's own error, when serde raised it.
    pub fn data(&self) -> Option<&E> {
        match self {
            Self::Data(e) => Some(e.inner()),
            Self::Unknown { .. } => None,
        }
    }
}

impl<E: std::fmt::Display> std::fmt::Display for StrictError<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.path().as_str() {
            "." => f.write_str(&self.text()),
            path => write!(f, "{path}: {}", self.text()),
        }
    }
}

/// serde's sentence for an unknown field (the admin messages parse it).
pub fn unknown_text(name: &str) -> String {
    format!("unknown field `{name}`")
}

/// Deserialize `T` from `de`: serde's errors carry their path, and the first
/// key that `T` skips is an error.
pub fn deserialize<'de, D, T>(de: D) -> Result<T, StrictError<D::Error>>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    let mut skipped: Option<(String, String)> = None;
    let mut note = |path: serde_ignored::Path<'_>| {
        if skipped.is_none() {
            skipped = Some(render(&path));
        }
    };
    let value = serde_path_to_error::deserialize(serde_ignored::Deserializer::new(de, &mut note))
        .map_err(StrictError::Data)?;
    match skipped {
        None => Ok(value),
        Some((path, name)) => Err(StrictError::Unknown { path, name }),
    }
}

/// `(path, key)` in serde_path_to_error's form: `a.b`, `a[0].b`.
fn render(path: &serde_ignored::Path<'_>) -> (String, String) {
    use serde_ignored::Path;
    fn walk(p: &Path<'_>, out: &mut String) {
        match p {
            Path::Root => {}
            Path::Seq { parent, index } => {
                walk(parent, out);
                out.push_str(&format!("[{index}]"));
            }
            Path::Map { parent, key } => {
                walk(parent, out);
                if !out.is_empty() {
                    out.push('.');
                }
                out.push_str(key);
            }
            Path::Some { parent }
            | Path::NewtypeStruct { parent }
            | Path::NewtypeVariant { parent } => walk(parent, out),
        }
    }
    let mut out = String::new();
    walk(path, &mut out);
    let name = match path {
        Path::Map { key, .. } => key.clone(),
        _ => out.clone(),
    };
    if out.is_empty() {
        out.push('.');
    }
    (out, name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[derive(serde::Deserialize, Debug)]
    #[allow(dead_code)]
    struct Item {
        a: Option<u32>,
    }

    #[derive(serde::Deserialize, Debug)]
    #[allow(dead_code)]
    struct Body {
        #[serde(default)]
        items: Vec<Item>,
        #[serde(default)]
        one: Option<Item>,
        #[serde(default)]
        map: std::collections::BTreeMap<String, Item>,
        #[serde(default)]
        data: serde_json::Value,
    }

    fn unknown(v: serde_json::Value) -> Option<(String, String)> {
        match deserialize::<_, Body>(v) {
            Err(StrictError::Unknown { path, name }) => Some((path, name)),
            Err(e) => panic!("{e}"),
            Ok(_) => None,
        }
    }

    /// A key at any depth is refused with serde_path_to_error's path, also in
    /// types without `deny_unknown_fields`; a `Value` field is data.
    #[test]
    fn a_skipped_key_at_any_depth_is_refused_with_its_path() {
        let p = |a: &str, b: &str| Some((a.to_string(), b.to_string()));
        assert_eq!(unknown(json!({ "zz": 1 })), p("zz", "zz"));
        assert_eq!(
            unknown(json!({ "items": [{}, { "b": 1 }] })),
            p("items[1].b", "b")
        );
        assert_eq!(unknown(json!({ "one": { "b": 1 } })), p("one.b", "b"));
        assert_eq!(
            unknown(json!({ "map": { "k": { "b": 1 } } })),
            p("map.k.b", "b")
        );
        assert_eq!(
            unknown(json!({ "data": { "anything": [1] }, "items": [{ "a": 1 }] })),
            None
        );
        let e = deserialize::<_, Body>(json!({ "items": [{ "a": "x" }] })).unwrap_err();
        assert_eq!(e.path(), "items[0].a");
        assert!(e.data().is_some());
        let e = deserialize::<_, Body>(json!({ "items": [{ "b": 1 }] })).unwrap_err();
        assert_eq!(e.to_string(), "items[0].b: unknown field `b`");
    }
}
