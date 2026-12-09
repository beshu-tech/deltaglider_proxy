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

/// The removed `advanced.event_delivery` fields that `destinations` replaces.
const EVENT_FIELDS: &[&str] = &[
    "format",
    "webhook_url",
    "webhook_urls",
    "webhook_headers",
    "slack_bot_token",
    "slack_channel",
    "slack_username",
    "slack_icon_emoji",
    "slack_include_globs",
    "slack_exclude_globs",
    "slack_notify_kinds",
    "slack_routes",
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
    let mut errors = Vec::new();
    if let Some(storage) = map.get("storage").and_then(Value::as_mapping) {
        let single: Vec<String> = SINGLE_BACKEND_FIELDS
            .iter()
            .filter(|f| storage.contains_key(**f))
            .map(|f| format!("`storage.{f}`"))
            .collect();
        if !single.is_empty() {
            errors.push(format!(
                "{} was removed: write the backend as the entry `name: default` of \
                 `storage.backends`, with its encryption as the `encryption` of that entry",
                single.join(" and ")
            ));
        }
    }
    let event: Vec<String> = map
        .get("advanced")
        .and_then(|a| a.get("event_delivery"))
        .and_then(Value::as_mapping)
        .map(|ed| {
            EVENT_FIELDS
                .iter()
                .filter(|f| ed.contains_key(**f))
                .map(|f| format!("`advanced.event_delivery.{f}`"))
                .collect()
        })
        .unwrap_or_default();
    if !event.is_empty() {
        errors.push(format!(
            "{} were removed: write each webhook, Slack URL or Slack channel as an entry of \
             `advanced.event_delivery.destinations` (`name`, `type: webhook|slack`, `url`, \
             `headers`, `channel`, `bot_token`, `events`, `select`)",
            event.join(", ")
        ));
    }
    (!errors.is_empty()).then(|| format!("{}. {LINT}", errors.join("; ")))
}

/// The event kinds a destination can name.
const EVENT_KINDS: &[&str] = &[
    "ObjectCreated",
    "ObjectDeleted",
    "ObjectCopied",
    "ReplicationObjectCopied",
    "LifecycleTransitioned",
    "LifecycleExpired",
];

/// A trimmed, non-empty string value.
fn text(v: Option<&Value>) -> Option<Value> {
    v.filter(|v| v.as_str().is_some_and(|s| !s.trim().is_empty()))
        .cloned()
}

/// The string items of a list value.
fn strings(v: Option<Value>) -> Vec<Value> {
    match v {
        Some(Value::Sequence(seq)) => seq
            .into_iter()
            .filter(|v| text(Some(v)).is_some())
            .collect(),
        _ => Vec::new(),
    }
}

/// `name`, or `name-2`, `name-3`, … when it is taken; invalid characters
/// become `-`.
fn unique_name(base: &str, taken: &mut Vec<String>) -> String {
    let clean: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-') {
                c
            } else {
                '-'
            }
        })
        .take(60)
        .collect();
    let mut name = clean.clone();
    let mut n = 2;
    while taken.contains(&name) {
        name = format!("{clean}-{n}");
        n += 1;
    }
    taken.push(name.clone());
    name
}

/// A selector mapping, without its empty fields.
fn selector(bucket: Option<Value>, include: Vec<Value>, exclude: Vec<Value>) -> Option<Value> {
    let mut m = Mapping::new();
    if let Some(b) = bucket {
        m.insert("bucket".into(), b);
    }
    if !include.is_empty() {
        m.insert("include".into(), Value::Sequence(include));
    }
    if !exclude.is_empty() {
        m.insert("exclude".into(), Value::Sequence(exclude));
    }
    (!m.is_empty()).then_some(Value::Mapping(m))
}

/// Move the removed fields of `advanced.event_delivery` into
/// `destinations`: one destination per webhook URL, Slack URL, Slack
/// channel or Slack route, which posts the events the old fields posted.
fn convert_event_delivery(ed: &mut Mapping) -> Result<(), String> {
    if !EVENT_FIELDS.iter().any(|f| ed.contains_key(*f)) {
        return Ok(());
    }
    if ed
        .get("destinations")
        .and_then(Value::as_sequence)
        .is_some_and(|d| !d.is_empty())
    {
        return Err(
            "`advanced.event_delivery.destinations` is set beside the removed \
                    event-delivery fields: move them into `destinations` by hand"
                .to_string(),
        );
    }
    let mut old = Mapping::new();
    for f in EVENT_FIELDS {
        if let Some(v) = ed.remove(*f) {
            old.insert((*f).into(), v);
        }
    }
    let get = |k: &str| old.get(k).cloned();
    let mut urls: Vec<Value> = Vec::new();
    for u in text(old.get("webhook_url"))
        .into_iter()
        .chain(strings(get("webhook_urls")))
    {
        let trimmed = |v: &Value| v.as_str().map(str::trim).map(str::to_string);
        if !urls.iter().any(|seen| trimmed(seen) == trimmed(&u)) {
            urls.push(u);
        }
    }
    let mut taken = Vec::new();
    let mut out: Vec<Value> = Vec::new();
    let entry = |pairs: Vec<(&str, Option<Value>)>| {
        Value::Mapping(
            pairs
                .into_iter()
                .filter_map(|(k, v)| v.map(|v| (Value::from(k), v)))
                .collect(),
        )
    };
    let slack = get("format").and_then(|f| f.as_str().map(str::to_string)) == Some("slack".into());
    if !slack {
        let headers =
            get("webhook_headers").filter(|h| h.as_mapping().is_some_and(|m| !m.is_empty()));
        for url in urls {
            out.push(entry(vec![
                ("name", Some(unique_name("webhook", &mut taken).into())),
                ("type", Some("webhook".into())),
                ("url", Some(url)),
                ("headers", headers.clone()),
            ]));
        }
    } else {
        let kinds: Vec<Value> = match get("slack_notify_kinds") {
            None => vec!["ObjectCreated".into()],
            Some(v) => strings(Some(v))
                .into_iter()
                .filter(|k| k.as_str().is_some_and(|k| EVENT_KINDS.contains(&k)))
                .collect(),
        };
        // No kind: the old fields posted nothing to Slack.
        if !kinds.is_empty() {
            let events = Some(Value::Sequence(kinds));
            let include = strings(get("slack_include_globs"));
            let exclude = strings(get("slack_exclude_globs"));
            let token = text(old.get("slack_bot_token"));
            let routes = match get("slack_routes") {
                Some(Value::Sequence(r)) => r,
                _ => Vec::new(),
            };
            match token {
                Some(token) if routes.is_empty() => {
                    let channel = text(old.get("slack_channel")).ok_or(
                        "`advanced.event_delivery.slack_bot_token` is set with no \
                         `slack_channel` and no `slack_routes`: there is no channel to convert",
                    )?;
                    out.push(entry(vec![
                        ("name", Some(unique_name("slack", &mut taken).into())),
                        ("type", Some("slack".into())),
                        ("channel", Some(channel)),
                        ("bot_token", Some(token)),
                        ("events", events),
                        ("select", selector(None, include, exclude.clone())),
                    ]));
                }
                Some(token) => {
                    for (i, route) in routes.iter().enumerate() {
                        let Some(channel) = text(route.get("channel")) else {
                            continue; // a route without a channel posted nowhere
                        };
                        let globs = strings(route.get("prefix_globs").cloned());
                        if !globs.is_empty() && !include.is_empty() {
                            return Err(format!(
                                "`advanced.event_delivery.slack_routes[{i}]` has `prefix_globs` \
                                 and `slack_include_globs` is set too: an event posted only when \
                                 a key matched both, and a destination has one include list. \
                                 Write this route as a destination by hand"
                            ));
                        }
                        let base = route
                            .get("name")
                            .and_then(Value::as_str)
                            .filter(|n| !n.trim().is_empty())
                            .map(str::to_string)
                            .unwrap_or_else(|| format!("slack-route-{}", i + 1));
                        let include = if globs.is_empty() {
                            include.clone()
                        } else {
                            globs
                        };
                        out.push(entry(vec![
                            ("name", Some(unique_name(&base, &mut taken).into())),
                            ("type", Some("slack".into())),
                            ("channel", Some(channel)),
                            ("bot_token", Some(token.clone())),
                            ("events", events.clone()),
                            (
                                "select",
                                selector(text(route.get("bucket")), include, exclude.clone()),
                            ),
                        ]));
                    }
                }
                None => {
                    for url in urls {
                        out.push(entry(vec![
                            ("name", Some(unique_name("slack", &mut taken).into())),
                            ("type", Some("slack".into())),
                            ("url", Some(url)),
                            ("username", text(old.get("slack_username"))),
                            ("icon_emoji", text(old.get("slack_icon_emoji"))),
                            ("events", events.clone()),
                            ("select", selector(None, include.clone(), exclude.clone())),
                        ]));
                    }
                }
            }
        }
    }
    // `enabled` first, then the destinations, then the rest.
    let mut ordered = Mapping::new();
    if let Some(enabled) = ed.remove("enabled") {
        ordered.insert("enabled".into(), enabled);
    }
    ed.remove("destinations");
    if !out.is_empty() {
        ordered.insert("destinations".into(), Value::Sequence(out));
    }
    ordered.extend(std::mem::take(ed));
    *ed = ordered;
    Ok(())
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
    if let Some(Value::Mapping(ed)) = out
        .get_mut("advanced")
        .and_then(|a| a.get_mut("event_delivery"))
    {
        convert_event_delivery(ed)?;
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

    #[test]
    fn a_removed_event_field_is_a_load_error_that_names_destinations() {
        let err = Config::from_yaml_str(
            "advanced:\n  event_delivery:\n    enabled: true\n    webhook_url: https://hooks.example/in\n    format: raw\n",
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("`advanced.event_delivery.format`")
                && err.contains("`advanced.event_delivery.webhook_url`")
                && err.contains("advanced.event_delivery.destinations")
                && err.contains("config lint"),
            "{err}"
        );
    }

    /// The whole Slack conversion: routes become one destination each, the
    /// global filters go into every selector, the single channel is dropped
    /// (routes replaced it), an `${env:…}` token stays a reference.
    #[test]
    fn slack_routes_convert_to_one_destination_each() {
        let old = "advanced:\n  event_delivery:\n    enabled: true\n    format: slack\n    slack_bot_token: ${env:SLACK_TOKEN}\n    slack_channel: \"#ignored\"\n    slack_notify_kinds: [ObjectCreated, NoSuchKind]\n    slack_exclude_globs: [\"**/*.tmp\"]\n    slack_routes:\n    - { name: Releases channel, bucket: releases, channel: \"#releases\" }\n    - { prefix_globs: [\"**/*.zip\"], channel: \"#zips\" }\n    - { channel: \"\" }\n    tick_interval: 5s\n";
        let text = converted_text(old).unwrap().unwrap();
        assert_eq!(
            text,
            "advanced:\n  event_delivery:\n    enabled: true\n    destinations:\n\
             \x20   - name: Releases-channel\n      type: slack\n      channel: '#releases'\n      bot_token: ${env:SLACK_TOKEN}\n      events:\n      - ObjectCreated\n      select:\n        bucket: releases\n        exclude:\n        - '**/*.tmp'\n\
             \x20   - name: slack-route-2\n      type: slack\n      channel: '#zips'\n      bot_token: ${env:SLACK_TOKEN}\n      events:\n      - ObjectCreated\n      select:\n        include:\n        - '**/*.zip'\n        exclude:\n        - '**/*.tmp'\n\
             \x20   tick_interval: 5s\n"
        );
        let env = |n: &str| (n == "SLACK_TOKEN").then(|| "xoxb-1".to_string());
        let cfg = Config::from_template_with(&text, &env).unwrap();
        assert_eq!(cfg.event_delivery.destinations.len(), 2);
        assert!(cfg.event_delivery.destination_errors().is_empty());
    }

    #[test]
    fn webhook_urls_convert_to_webhook_destinations() {
        let flat = "event_delivery:\n  enabled: true\n  webhook_url: https://a.example/hook\n  webhook_urls: [https://b.example/hook, \" \", https://a.example/hook]\n  webhook_headers: { Authorization: \"${env:HOOK_TOKEN}\" }\n  slack_channel: \"#unused\"\n";
        let text = converted_text(flat).unwrap().unwrap();
        let doc: Value = serde_yaml::from_str(&text).unwrap();
        let d = &doc["advanced"]["event_delivery"]["destinations"];
        assert_eq!(d.as_sequence().unwrap().len(), 2, "{text}");
        assert_eq!(d[0]["name"], "webhook");
        assert_eq!(d[1]["name"], "webhook-2");
        assert_eq!(d[1]["url"], "https://b.example/hook");
        assert_eq!(d[1]["headers"]["Authorization"], "${env:HOOK_TOKEN}");
        assert!(!text.contains("slack"), "{text}");
    }

    #[test]
    fn an_event_conversion_that_cannot_keep_the_events_is_refused() {
        for (doc, want) in [
            (
                "advanced:\n  event_delivery:\n    format: slack\n    slack_bot_token: x\n",
                "no channel",
            ),
            (
                "advanced:\n  event_delivery:\n    webhook_url: https://a\n    destinations: [{name: a, type: webhook, url: https://b}]\n",
                "beside",
            ),
        ] {
            let err = convert(&yaml(doc)).unwrap_err();
            assert!(err.contains(want), "{doc}: {err}");
        }
        // Slack with no kind posted nothing: no destination.
        let text = converted_text(
            "advanced:\n  event_delivery:\n    format: slack\n    webhook_url: https://hooks.slack.com/x\n    slack_notify_kinds: []\n",
        )
        .unwrap()
        .unwrap();
        assert!(!text.contains("destinations"), "{text}");
    }
}
