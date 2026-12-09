// SPDX-License-Identifier: BUSL-1.1

//! The config shapes this release removed: the load error that names the
//! replacement, and the conversion that `config lint` prints. Pure.

use crate::config_sections::MOVED_ROOT_FIELDS;
use serde_yaml::{Mapping, Value};

/// The root keys of the sectioned document.
const ROOT_KEYS: &[&str] = &["defaults", "admission", "access", "storage", "advanced"];

/// The removed single backend: flat root fields that went to `storage`
/// first, and from there into the backend `default` of `storage.backends`.
const SINGLE_BACKEND_FIELDS: &[&str] = &["backend", "backend_encryption"];

/// The shorthand companions of `storage.s3` and the backend field each sets.
const S3_SHORTHAND: &[(&str, &str)] = &[
    ("s3", "endpoint"),
    ("region", "region"),
    ("force_path_style", "force_path_style"),
    ("access_key_id", "access_key_id"),
    ("secret_access_key", "secret_access_key"),
];

/// Where a root field of the removed flat shape lives now: `(section, field)`.
fn home_of(key: &str) -> Option<(&'static str, &'static str)> {
    MOVED_ROOT_FIELDS
        .iter()
        .map(|(flat, section, field)| (*flat, *section, *field))
        .chain(SINGLE_BACKEND_FIELDS.iter().map(|f| (*f, "storage", *f)))
        .find(|(flat, _, _)| *flat == key)
        .map(|(_, section, field)| (section, field))
}

/// The load error of a document in a removed shape, or `None`.
pub fn removed_shape_error(doc: &Value) -> Option<String> {
    const LINT: &str = "`deltaglider_proxy config lint <file>` prints the converted document";
    let map = doc.as_mapping()?;
    let moved: Vec<String> = map
        .keys()
        .filter_map(Value::as_str)
        .filter_map(|k| home_of(k).map(|(s, f)| format!("`{k}` → `{s}.{f}`")))
        .collect();
    if !moved.is_empty() {
        return Some(format!(
            "the flat config shape was removed: move each field into its section ({}). {LINT}",
            moved.join(", ")
        ));
    }
    let storage = map.get("storage").and_then(Value::as_mapping)?;
    let single: Vec<String> = SINGLE_BACKEND_FIELDS
        .iter()
        .filter(|f| storage.contains_key(**f))
        .map(|f| format!("`storage.{f}`"))
        .collect();
    (!single.is_empty()).then(|| {
        format!(
            "{} was removed: write the backend as the entry `name: default` of \
             `storage.backends`, with its encryption as the `encryption` of that entry. {LINT}",
            single.join(" and ")
        )
    })
}

/// Move `storage.backend` / `storage.backend_encryption` (and a shorthand
/// beside `backend_encryption`) into the backend `default` of `backends`.
fn convert_single_backend(storage: &mut Mapping) -> Result<(), String> {
    let backend = storage.remove("backend");
    let encryption = storage.remove("backend_encryption");
    if backend.is_none() && encryption.is_none() {
        return Ok(());
    }
    if storage
        .get("backends")
        .and_then(Value::as_sequence)
        .is_some_and(|b| !b.is_empty())
    {
        return Err(
            "`storage.backend` / `storage.backend_encryption` are set beside \
             `storage.backends`: the proxy used them only as the backend of \
             `advanced.config_sync_bucket` (an S3 `storage.backend`). Delete them; to keep \
             that backend, add it to `storage.backends` under a new name and route the sync \
             bucket to it with `storage.buckets.<bucket>.backend`"
                .to_string(),
        );
    }
    let mut entry = Mapping::new();
    entry.insert("name".into(), crate::config::DEFAULT_BACKEND.into());
    match (
        backend,
        storage.remove("filesystem"),
        storage.contains_key("s3"),
    ) {
        (Some(Value::Mapping(def)), None, false) => entry.extend(def),
        (Some(_), _, _) => {
            return Err(
                "`storage.backend` must be a mapping, and it cannot be combined with a \
                 shorthand (`s3:` / `filesystem:`)"
                    .to_string(),
            )
        }
        (None, Some(path), false) => {
            entry.insert("type".into(), "filesystem".into());
            entry.insert("path".into(), path);
        }
        (None, None, true) => {
            entry.insert("type".into(), "s3".into());
            for (short, field) in S3_SHORTHAND {
                if let Some(v) = storage.remove(*short) {
                    entry.insert((*field).into(), v);
                }
            }
        }
        (None, None, false) => {
            entry.insert("type".into(), "filesystem".into());
            entry.insert("path".into(), "./data".into());
        }
        (None, Some(_), true) => {
            return Err("`storage.s3` and `storage.filesystem` cannot both be set".to_string())
        }
    }
    if let Some(enc) = encryption {
        entry.insert("encryption".into(), enc);
    }
    storage.insert(
        "backends".into(),
        Value::Sequence(vec![Value::Mapping(entry)]),
    );
    Ok(())
}

/// The document in the current shape: each field of a removed shape moved
/// to its replacement. Values stay as written (`${env:…}` references too).
/// `Err`: a field is set in both places.
pub fn convert(doc: &Value) -> Result<Value, String> {
    let Some(map) = doc.as_mapping() else {
        return Ok(doc.clone());
    };
    let home = |k: &Value| k.as_str().and_then(home_of);
    let mut out: Mapping = map
        .iter()
        .filter(|(k, _)| home(k).is_none())
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    for (k, v) in map {
        let Some((section, field)) = home(k) else {
            continue;
        };
        let key = k.as_str().unwrap_or_default();
        let slot = out
            .entry(Value::from(section))
            .or_insert_with(|| Value::Mapping(Mapping::new()));
        if slot.is_null() {
            *slot = Value::Mapping(Mapping::new());
        }
        let Some(section_map) = slot.as_mapping_mut() else {
            return Err(format!("`{section}` is not a mapping"));
        };
        if section_map.contains_key(field) {
            return Err(format!(
                "`{key}` is set at the root and as `{section}.{field}`: keep one"
            ));
        }
        section_map.insert(Value::from(field), v.clone());
    }
    if let Some(Value::Mapping(storage)) = out.get_mut("storage") {
        convert_single_backend(storage)?;
    }
    // The sections in their order, then what else the root holds.
    let mut ordered = Mapping::new();
    for key in ROOT_KEYS {
        if let Some(v) = out.remove(*key) {
            ordered.insert(Value::from(*key), v);
        }
    }
    ordered.extend(out);
    Ok(Value::Mapping(ordered))
}

/// The converted document as YAML, or `None` when `text` is in the
/// current shape (or is no YAML mapping).
pub fn converted_text(text: &str) -> Option<Result<String, String>> {
    let doc: Value = serde_yaml::from_str(text).ok()?;
    removed_shape_error(&doc)?;
    Some(convert(&doc).and_then(|v| serde_yaml::to_string(&v).map_err(|e| e.to_string())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn yaml(s: &str) -> Value {
        serde_yaml::from_str(s).unwrap()
    }

    #[test]
    fn a_flat_field_is_a_load_error_that_names_its_section() {
        let err = Config::from_yaml_str("listen_addr: \"127.0.0.1:9000\"\nmax_delta_ratio: 0.5\n")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("`listen_addr` → `advanced.listen_addr`")
                && err.contains("`max_delta_ratio` → `advanced.max_delta_ratio`")
                && err.contains("config lint"),
            "{err}"
        );
        let err = Config::from_yaml_str("storage:\n  buckets: {}\nadmission_blocks: []\n")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("`admission_blocks` → `admission.blocks`"),
            "{err}"
        );
    }

    #[test]
    fn every_config_field_has_one_home() {
        let schema = serde_json::to_value(crate::config::root_schema::<Config>()).unwrap();
        let props = schema["properties"].as_object().unwrap();
        let missing: Vec<&String> = props
            .keys()
            .filter(|k| *k != "defaults" && home_of(k).is_none())
            .collect();
        assert!(SINGLE_BACKEND_FIELDS
            .iter()
            .all(|f| !props.contains_key(*f)));
        assert!(missing.is_empty(), "add to config_projection!: {missing:?}");
    }

    #[test]
    fn the_conversion_loads_as_the_flat_document_did() {
        let flat = "listen_addr: \"127.0.0.1:9000\"\nmax_delta_ratio: 0.25\n\
                    access_key_id: ci-uploader\nsecret_access_key: \"${env:CI_SECRET}\"\n\
                    buckets:\n  releases:\n    public: true\n\
                    admission_blocks:\n  - name: deny-dana\n    match: { source_ip_list: [\"10.0.0.0/8\"] }\n    action: deny\n";
        let converted = convert(&yaml(flat)).unwrap();
        assert_eq!(
            serde_yaml::to_string(&converted).unwrap(),
            "admission:\n  blocks:\n  - name: deny-dana\n    match:\n      source_ip_list:\n      - 10.0.0.0/8\n    action: deny\n\
             access:\n  access_key_id: ci-uploader\n  secret_access_key: ${env:CI_SECRET}\n\
             storage:\n  buckets:\n    releases:\n      public: true\n\
             advanced:\n  listen_addr: 127.0.0.1:9000\n  max_delta_ratio: 0.25\n"
        );
        let cfg = Config::from_yaml_str(&serde_yaml::to_string(&converted).unwrap()).unwrap();
        assert_eq!(cfg.max_delta_ratio, 0.25);
        assert_eq!(cfg.access_key_id.as_deref(), Some("ci-uploader"));
        assert_eq!(cfg.admission_blocks.len(), 1);
    }

    #[test]
    fn a_field_in_both_places_is_refused() {
        let err = convert(&yaml(
            "max_delta_ratio: 0.5\nadvanced:\n  max_delta_ratio: 0.6\n",
        ))
        .unwrap_err();
        assert!(err.contains("max_delta_ratio"), "{err}");
    }

    #[test]
    fn the_single_backend_is_a_load_error_that_names_backends() {
        let err = Config::from_yaml_str(
            "storage:\n  backend:\n    type: filesystem\n    path: /tmp/x\n  backend_encryption:\n    mode: none\n",
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("`storage.backend` and `storage.backend_encryption` was removed")
                && err.contains("`name: default` of `storage.backends`")
                && err.contains("config lint"),
            "{err}"
        );
    }

    #[test]
    fn the_single_backend_converts_to_the_backend_default() {
        const KEY: &str = "1111111111111111111111111111111111111111111111111111111111111111";
        let enc =
            format!("  backend_encryption:\n    mode: aes256-gcm-proxy\n    key: \"{KEY}\"\n");
        for (doc, want) in [
            (
                format!("storage:\n  backend:\n    type: filesystem\n    path: /tmp/a\n{enc}"),
                crate::config::BackendConfig::Filesystem {
                    path: "/tmp/a".into(),
                },
            ),
            (
                format!("storage:\n  filesystem: /tmp/b\n{enc}"),
                crate::config::BackendConfig::Filesystem {
                    path: "/tmp/b".into(),
                },
            ),
            (
                format!("storage:\n{enc}"),
                crate::config::BackendConfig::Filesystem {
                    path: "./data".into(),
                },
            ),
        ] {
            let text = converted_text(&doc).expect("removed shape").unwrap();
            let cfg = Config::from_yaml_str(&text).unwrap();
            let [only] = cfg.backends.as_slice() else {
                panic!("one backend: {text}")
            };
            assert_eq!(only.name, "default", "{text}");
            assert_eq!(only.backend, want, "{text}");
            assert_eq!(only.encryption.primary_key(), Some(KEY), "{text}");
        }
        let s3 = format!(
            "storage:\n  s3: https://fsn1.example.com\n  region: eu-central\n  access_key_id: \"${{env:AK}}\"\n{enc}"
        );
        let text = converted_text(&s3).unwrap().unwrap();
        assert!(text.contains("access_key_id: ${env:AK}"), "{text}");
        let def: Value = serde_yaml::from_str(&text).unwrap();
        let entry = &def["storage"]["backends"][0];
        assert_eq!(entry["type"], "s3");
        assert_eq!(entry["endpoint"], "https://fsn1.example.com");
        assert_eq!(entry["region"], "eu-central");
        assert_eq!(entry["encryption"]["mode"], "aes256-gcm-proxy");
    }

    #[test]
    fn a_single_backend_beside_backends_is_refused() {
        let err = convert(&yaml(
            "storage:\n  backend_encryption: { mode: none }\n  backends:\n    - name: local-disk\n      type: filesystem\n      path: /tmp/x\n",
        ))
        .unwrap_err();
        assert!(err.contains("beside `storage.backends`"), "{err}");
    }

    #[test]
    fn a_current_document_needs_no_conversion() {
        assert!(converted_text("advanced:\n  max_delta_ratio: 0.5\n").is_none());
        assert!(converted_text("").is_none());
    }
}
