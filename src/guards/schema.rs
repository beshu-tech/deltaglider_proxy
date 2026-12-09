// SPDX-License-Identifier: BUSL-1.1

//! The served section schemas (`GET /config/defaults?section=`, `config
//! schema`, the admin YAML editor) must accept the YAML the loader accepts.
//! A small draft-07 checker (the subset schemars emits) runs the product
//! docs' `# validate` blocks, the prod-shape fixture and the example's
//! lifecycle block against them.

use serde_json::Value;

fn resolve<'a>(root: &'a Value, s: &'a Value) -> &'a Value {
    match s.get("$ref").and_then(Value::as_str) {
        Some(r) => {
            let name = r.trim_start_matches("#/definitions/");
            resolve(root, &root["definitions"][name])
        }
        None => s,
    }
}

fn type_ok(t: &str, v: &Value) -> bool {
    match t {
        "null" => v.is_null(),
        "boolean" => v.is_boolean(),
        "string" => v.is_string(),
        "integer" => v.is_i64() || v.is_u64(),
        "number" => v.is_number(),
        "array" => v.is_array(),
        "object" => v.is_object(),
        _ => true,
    }
}

/// Errors of `v` against `schema` (empty = valid).
pub(crate) fn check(root: &Value, schema: &Value, v: &Value, path: &str) -> Vec<String> {
    let s = resolve(root, schema);
    if s == &Value::Bool(true) {
        return vec![];
    }
    let mut errs = Vec::new();
    if let Some(t) = s.get("type") {
        let ok = match t {
            Value::String(t) => type_ok(t, v),
            Value::Array(ts) => ts.iter().filter_map(Value::as_str).any(|t| type_ok(t, v)),
            _ => true,
        };
        if !ok {
            return vec![format!("{path}: {v} is not of type {t}")];
        }
    }
    if let Some(Value::Array(allowed)) = s.get("enum") {
        if !allowed.contains(v) {
            errs.push(format!("{path}: {v} is not one of {allowed:?}"));
        }
    }
    if let (Some(p), Some(text)) = (s.get("pattern").and_then(Value::as_str), v.as_str()) {
        if !regex_lite::Regex::new(p).unwrap().is_match(text) {
            errs.push(format!("{path}: {v} does not match {p}"));
        }
    }
    if let Some(c) = s.get("const") {
        if c != v {
            errs.push(format!("{path}: {v} is not {c}"));
        }
    }
    for key in ["anyOf", "oneOf"] {
        if let Some(Value::Array(alts)) = s.get(key) {
            let passing = alts
                .iter()
                .filter(|a| check(root, a, v, path).is_empty())
                .count();
            if passing == 0 || (key == "oneOf" && passing > 1) {
                errs.push(format!(
                    "{path}: {v} matches {passing} of the {key} branches"
                ));
            }
        }
    }
    if let Some(Value::Array(all)) = s.get("allOf") {
        for a in all {
            errs.extend(check(root, a, v, path));
        }
    }
    if let Value::Object(map) = v {
        let props = s.get("properties").and_then(Value::as_object);
        if let Some(Value::Array(req)) = s.get("required") {
            for r in req.iter().filter_map(Value::as_str) {
                if !map.contains_key(r) {
                    errs.push(format!("{path}: missing required `{r}`"));
                }
            }
        }
        for (k, val) in map {
            let sub = format!("{path}.{k}");
            match props.and_then(|p| p.get(k)) {
                Some(ps) => errs.extend(check(root, ps, val, &sub)),
                None => match s.get("additionalProperties") {
                    Some(Value::Bool(false)) => errs.push(format!("{sub}: unknown field")),
                    Some(ap @ Value::Object(_)) => errs.extend(check(root, ap, val, &sub)),
                    _ => {}
                },
            }
        }
    }
    if let (Value::Array(items), Some(is)) = (v, s.get("items")) {
        for (i, item) in items.iter().enumerate() {
            errs.extend(check(root, is, item, &format!("{path}[{i}]")));
        }
    }
    errs
}

fn section_schema(name: &str) -> Value {
    crate::cli::config::section_schema(name).unwrap_or_else(|| panic!("not a section: {name}"))
}

/// Errors of a sectioned YAML document against the section schemas.
fn check_document(label: &str, yaml: &str) -> Vec<String> {
    let doc: Value = serde_yaml::from_str(yaml).unwrap_or_else(|e| panic!("{label}: {e}"));
    let Value::Object(map) = doc else {
        return vec![];
    };
    let mut errs = Vec::new();
    for (section, body) in &map {
        let schema = section_schema(section);
        errs.extend(check(
            &schema,
            &schema,
            body,
            &format!("{label}: {section}"),
        ));
    }
    errs
}

/// `# validate` blocks of `docs/product` (what `check-docs-yaml-examples.sh`
/// lints), as `(file:line, yaml)`.
fn docs_validate_blocks() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for f in crate::source_scan::files("docs/product", "md") {
        let text = std::fs::read_to_string(&f).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        let mut i = 0;
        while i + 1 < lines.len() {
            let fence = lines[i];
            let indent = fence.len() - fence.trim_start().len();
            if fence.trim() == "```yaml" && lines[i + 1].trim() == "# validate" {
                let mut body = String::new();
                let mut j = i + 2;
                while j < lines.len() && !lines[j].trim_start().starts_with("```") {
                    body.push_str(lines[j].get(indent..).unwrap_or(""));
                    body.push('\n');
                    j += 1;
                }
                out.push((format!("{}:{}", crate::source_scan::rel(&f), i + 1), body));
                i = j;
            }
            i += 1;
        }
    }
    out
}

#[test]
fn served_schemas_accept_the_documented_yaml() {
    let blocks = docs_validate_blocks();
    assert!(
        blocks.len() > 10,
        "found the docs blocks ({})",
        blocks.len()
    );
    let mut errs = Vec::new();
    for (label, yaml) in &blocks {
        errs.extend(check_document(label, yaml));
    }
    let fixture = std::fs::read_to_string(
        crate::source_scan::root().join("tests/fixtures/prod_shape_config.yaml"),
    )
    .unwrap();
    errs.extend(check_document("prod_shape_config.yaml", &fixture));
    assert!(
        errs.is_empty(),
        "schema refuses valid YAML:\n{}",
        errs.join("\n")
    );
}

/// The loader types a whole-value `${env:NAME}` by its field
/// (`config::lenient`), so the editor schema must accept one in a
/// bool, an integer and an enum field, and still refuse plain text.
#[test]
fn served_schema_accepts_env_refs_in_non_string_scalars() {
    let doc = "storage:
  backends:
    - name: hetzner-fsn1
      type: s3
      force_path_style: ${env:S3_PATH_STYLE:-false}
  default_backend: hetzner-fsn1
  buckets:
    releases:
      compression: ${env:COMPRESS}
access:
  iam_mode: ${env:IAM_MODE:-gui}
advanced:
  max_object_size: ${env:MAX_OBJECT_SIZE}
  max_delta_ratio: ${env:RATIO:-0.5}
";
    let errs = check_document("env refs", doc);
    assert!(
        errs.is_empty(),
        "schema refuses env refs:\n{}",
        errs.join("\n")
    );
    for bad in [
        "storage:\n  buckets:\n    releases:\n      compression: maybe\n",
        "access:\n  iam_mode: sometimes\n",
        "advanced:\n  max_object_size: big\n",
        "advanced:\n  max_object_size: ${env:SIZE}0\n",
        "advanced:\n  max_object_size: ${iam:username}\n",
    ] {
        assert!(!check_document("bad", bad).is_empty(), "accepted: {bad}");
    }
}

/// The example's commented `lifecycle:` block (every action shape).
#[test]
fn served_schema_accepts_the_example_lifecycle_block() {
    let example =
        std::fs::read_to_string(crate::source_scan::root().join("deltaglider_proxy.example.yaml"))
            .unwrap();
    let mut body = String::from("storage:\n");
    let mut inside = false;
    for line in example.lines() {
        if line == "  # lifecycle:" {
            inside = true;
        } else if inside && !(line == "  #" || line.starts_with("  #   ")) {
            break;
        }
        if inside {
            body.push_str("  ");
            body.push_str(line.strip_prefix("  # ").unwrap_or(""));
            body.push('\n');
        }
    }
    assert!(body.contains("retain-newest"), "found the block:\n{body}");
    // The loader accepts it ...
    let parsed: crate::config_sections::StorageSection =
        serde_yaml::from_str(body.trim_start_matches("storage:\n")).unwrap();
    assert_eq!(parsed.lifecycle.rules.len(), 3);
    // ... and so must the schema.
    let errs = check_document("example lifecycle", &body);
    assert!(
        errs.is_empty(),
        "schema refuses valid YAML:\n{}",
        errs.join("\n")
    );
}

/// Every value a custom-serde type SERIALIZES to (what the canonical
/// export writes and the editor then shows) validates.
#[test]
fn served_schema_accepts_every_lifecycle_action_form() {
    use crate::config_sections::*;
    let actions = [
        LifecycleAction::Delete,
        LifecycleAction::Transition(LifecycleTransitionAction {
            destination: LifecycleDestination {
                bucket: "releases".into(),
                prefix: "cold/".into(),
            },
            delete_source_after_success: true,
        }),
        LifecycleAction::RetainNewest(LifecycleRetainNewestAction {
            count: 3,
            qualify: LifecycleQualifySpec {
                min_size_bytes: Some(1),
                min_age: Some("1h".into()),
            },
            protect_younger_than: Some("1d".into()),
        }),
    ];
    let schema = serde_json::to_value(crate::config::root_schema::<LifecycleAction>()).unwrap();
    for a in actions {
        let v = serde_json::to_value(&a).unwrap();
        let errs = check(&schema, &schema, &v, "action");
        assert!(errs.is_empty(), "{v}: {errs:?}");
    }
    // And the schema still refuses what the loader refuses.
    for bad in [
        serde_json::json!("archive-please"),
        serde_json::json!({"type": "transition"}),
        serde_json::json!({"type": "retain-newest"}),
    ] {
        assert!(
            !check(&schema, &schema, &bad, "action").is_empty(),
            "{bad} passes"
        );
    }
}

/// `lenient::bool_or_string` fields load `"true"` / `"false"` strings
/// too (an `${env:…}` value arrives as one); the schema says so.
#[test]
fn served_schema_accepts_string_bools_the_loader_accepts() {
    let yaml = r#"
storage:
  backends:
    - name: aws-dr
      type: s3
      region: eu-central-1
      force_path_style: "true"
      allow_local: "false"
      encryption:
        mode: sse-kms
        kms_key_id: alias/dgp
        bucket_key_enabled: "false"
"#;
    let doc: serde_yaml::Value = serde_yaml::from_str(yaml).unwrap();
    let _: crate::config_sections::StorageSection =
        serde_yaml::from_value(doc["storage"].clone()).expect("the loader accepts it");
    let errs = check_document("string bools", yaml);
    assert!(
        errs.is_empty(),
        "schema refuses valid YAML:\n{}",
        errs.join("\n")
    );
    let bad = yaml.replace("\"false\"\n      encryption", "\"nope\"\n      encryption");
    assert!(
        !check_document("bad bool", &bad).is_empty(),
        "a non-bool string passes"
    );
}

#[test]
fn checker_truth_table() {
    let schema = serde_json::json!({
        "type": "object",
        "required": ["a"],
        "additionalProperties": false,
        "properties": {
            "a": {"type": "integer"},
            "b": {"oneOf": [{"type": "string", "enum": ["x"]}, {"$ref": "#/definitions/D"}]}
        },
        "definitions": {"D": {"type": "object", "properties": {"k": {"type": "boolean"}}}}
    });
    let ok = |v: Value| check(&schema, &schema, &v, "$").is_empty();
    assert!(ok(serde_json::json!({"a": 1})));
    assert!(ok(serde_json::json!({"a": 1, "b": "x"})));
    assert!(ok(serde_json::json!({"a": 1, "b": {"k": true}})));
    assert!(!ok(serde_json::json!({})), "required");
    assert!(!ok(serde_json::json!({"a": "1"})), "type");
    assert!(!ok(serde_json::json!({"a": 1, "c": 1})), "unknown field");
    assert!(!ok(serde_json::json!({"a": 1, "b": "y"})), "enum");
    assert!(!ok(serde_json::json!({"a": 1, "b": {"k": 1}})), "ref");
}
