// SPDX-License-Identifier: BUSL-1.1

//! The config shapes this release removed: the load error that names the
//! replacement, and the conversion that `config lint` prints. Pure.

use crate::config_sections::MOVED_ROOT_FIELDS;
use serde_yaml::{Mapping, Value};

/// The root keys of the sectioned document.
const ROOT_KEYS: &[&str] = &["defaults", "admission", "access", "storage", "advanced"];

/// Where a root field of the removed flat shape lives now: `(section, field)`.
fn home_of(key: &str) -> Option<(&'static str, &'static str)> {
    MOVED_ROOT_FIELDS
        .iter()
        .find(|(flat, _, _)| *flat == key)
        .map(|(_, section, field)| (*section, *field))
}

/// The load error of a document in a removed shape, or `None`.
pub fn removed_shape_error(doc: &Value) -> Option<String> {
    let map = doc.as_mapping()?;
    let moved: Vec<String> = map
        .keys()
        .filter_map(Value::as_str)
        .filter_map(|k| home_of(k).map(|(s, f)| format!("`{k}` → `{s}.{f}`")))
        .collect();
    (!moved.is_empty()).then(|| {
        format!(
            "the flat config shape was removed: move each field into its section ({}). \
             `deltaglider_proxy config lint <file>` prints the converted document",
            moved.join(", ")
        )
    })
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
    fn a_current_document_needs_no_conversion() {
        assert!(converted_text("advanced:\n  max_delta_ratio: 0.5\n").is_none());
        assert!(converted_text("").is_none());
    }
}
