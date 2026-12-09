// SPDX-License-Identifier: BUSL-1.1

//! Pins of which keys a rule or an event destination selects: replication
//! (copy, mirror delete, event routing), lifecycle, the filter preview and
//! Slack. Each report is compared to an inline snapshot, so a change to the
//! selected set shows as a diff of one line per key.

use crate::config_sections::{LifecycleRule, ReplicationRule};
use crate::types::FileMetadata;

/// Keys that a listing or an event can carry, plus the internal shapes a
/// raw listing could leak.
const KEYS: &[&str] = &[
    "a.zip",
    "ror/builds/a.zip",
    "ror/builds/a.tmp",
    "ror/tmp/x.zip",
    "ror/e2e/reports/x.png",
    "logs/a.tmp",
    "x/a.txt",
    "ror/builds/",
    ".deltaglider/config.db",
    "nested/.deltaglider/config.db",
    ".deltaglider",
    "a/.deltaglider",
    ".deltaglider-x/y",
    "ror/.dg/reference.bin",
    ".dg/x",
    "reference.bin",
    "ror/reference.bin.bak",
    "myreference.bin",
    "ror/x.zip.delta",
];

/// Filter shapes, as YAML fragments of a rule. `None` = the field omitted
/// (its default).
const FILTERS: &[(&str, &str)] = &[
    ("defaults", ""),
    ("no-filters", "include_globs: []\nexclude_globs: []\n"),
    (
        "ror-but-tmp",
        "include_globs: [\"ror/**\"]\nexclude_globs: [\"*.tmp\"]\n",
    ),
    (
        "zips-but-ror-tmp",
        "include_globs: [\"*.zip\"]\nexclude_globs: [\"ror/tmp/**\"]\n",
    ),
    ("relative-glob", "include_globs: [\"builds/**\"]\n"),
    (
        "all-explicit",
        "include_globs: [\"**\"]\nexclude_globs: [\".deltaglider/**\"]\n",
    ),
];

fn meta() -> FileMetadata {
    FileMetadata::new_passthrough(
        "x".to_string(),
        "sha".to_string(),
        "0123456789abcdef0123456789abcdef".to_string(),
        1,
        None,
    )
}

fn replication_rule(prefix: &str, dest_prefix: &str, filters: &str) -> ReplicationRule {
    serde_yaml::from_str(&format!(
        "name: r\nsource: {{ bucket: src, prefix: \"{prefix}\" }}\n\
         destination: {{ bucket: dst, prefix: \"{dest_prefix}\" }}\n{filters}"
    ))
    .unwrap()
}

fn lifecycle_rule(prefix: &str, filters: &str) -> LifecycleRule {
    serde_yaml::from_str(&format!(
        "name: l\nbucket: src\nprefix: \"{prefix}\"\nexpire_after: 1d\n{filters}"
    ))
    .unwrap()
}

// ── Adapters: the one place that names the API under test ──────────────────

fn replication_decision(rule: &ReplicationRule, key: &str) -> String {
    use crate::replication::planner::{compile_rule_globs, should_replicate, Decision};
    let (inc, exc) = compile_rule_globs(rule).unwrap();
    match should_replicate(
        key,
        &meta(),
        None,
        rule.conflict,
        rule.strict_content_diff,
        &inc,
        &exc,
    ) {
        Decision::Copy { .. } => "copy".into(),
        Decision::Skip { reason } => format!("{reason:?}"),
    }
}

fn replication_routes(rule: &ReplicationRule, bucket: &str, key: &str) -> bool {
    !crate::replication::event_consumer::match_rules(std::slice::from_ref(rule), bucket, key)
        .is_empty()
}

/// A destination key that a mirror delete (walk) or Verify (parity) may
/// count as the rule's.
fn mirror_in_scope(rule: &ReplicationRule, dest_key: &str) -> bool {
    let (inc, exc) = crate::replication::planner::compile_rule_globs(rule).unwrap();
    !dest_key.ends_with('/')
        && !crate::replication::planner::is_internal_key(dest_key)
        && crate::replication::planner::dest_key_in_scope(rule, &inc, &exc, dest_key)
}

fn lifecycle_decision(rule: &LifecycleRule, key: &str) -> String {
    use crate::lifecycle::planner::{compile_rule_globs, plan_object, Decision};
    let (inc, exc) = compile_rule_globs(rule).unwrap();
    let far_future = chrono::Utc::now() + chrono::Duration::days(3650);
    match plan_object(rule, key, &meta(), far_future, &inc, &exc).unwrap() {
        Decision::Apply { .. } => "apply".into(),
        Decision::Skip { reason } => format!("{reason:?}"),
    }
}

fn preview_verdicts(prefix: &str, include: &[String], exclude: &[String]) -> Vec<String> {
    let keys: Vec<String> = KEYS.iter().map(|k| k.to_string()).collect();
    let out = crate::api::admin::filter_preview::preview(prefix, include, exclude, &keys, false);
    KEYS.iter()
        .map(|k| {
            out.keys
                .iter()
                .find(|p| p.key == *k)
                .map(|p| format!("{:?}", p.verdict))
                .unwrap_or_else(|| "-".into())
        })
        .collect()
}

// ── Reports ────────────────────────────────────────────────────────────────

fn rules_report() -> String {
    let mut out = String::new();
    for (name, filters) in FILTERS {
        let repl = replication_rule("", "", filters);
        let life = lifecycle_rule("", filters);
        let preview = preview_verdicts("", &repl.include_globs, &repl.exclude_globs);
        out.push_str(&format!("[{name}]\n"));
        for (i, key) in KEYS.iter().enumerate() {
            out.push_str(&format!(
                "  {key:32} repl={:16} route={:5} mirror={:5} life={:16} preview={}\n",
                replication_decision(&repl, key),
                replication_routes(&repl, "src", key),
                mirror_in_scope(&repl, key),
                lifecycle_decision(&life, key),
                preview[i],
            ));
        }
    }
    out
}

/// The rule's prefix: the event router and the mirror honour it; the walk
/// lists under it, so the planners never see a key outside it.
fn prefix_report() -> String {
    let mut out = String::new();
    let rule = replication_rule("ror/", "backup/ror/", "exclude_globs: [\"ror/tmp/**\"]\n");
    for (bucket, key) in [
        ("src", "ror/builds/a.zip"),
        ("src", "ror/tmp/x.zip"),
        ("src", "rorx/a.zip"),
        ("src", "a.zip"),
        ("other", "ror/builds/a.zip"),
    ] {
        out.push_str(&format!(
            "  route {bucket}/{key} = {}\n",
            replication_routes(&rule, bucket, key)
        ));
    }
    for dest_key in [
        "backup/ror/builds/a.zip",
        "backup/ror/tmp/x.zip",
        "backup/other/a.zip",
        "ror/builds/a.zip",
    ] {
        out.push_str(&format!(
            "  mirror {dest_key} = {}\n",
            mirror_in_scope(&rule, dest_key)
        ));
    }
    out
}

#[test]
fn which_keys_each_rule_consumer_selects() {
    let report = rules_report();
    let expected = include_str!("selection_pin_tests/rules.txt");
    if report != expected {
        panic!("selection changed:\n{}", diff(expected, &report));
    }
}

#[test]
fn a_rule_prefix_bounds_routing_and_the_mirror() {
    let report = prefix_report();
    let expected = include_str!("selection_pin_tests/prefix.txt");
    if report != expected {
        panic!("selection changed:\n{}", diff(expected, &report));
    }
}

/// The lines that differ, `-` expected and `+` actual.
fn diff(expected: &str, actual: &str) -> String {
    let mut out = String::new();
    let (e, a): (Vec<&str>, Vec<&str>) = (expected.lines().collect(), actual.lines().collect());
    for i in 0..e.len().max(a.len()) {
        let (x, y) = (e.get(i).copied(), a.get(i).copied());
        if x != y {
            out.push_str(&format!("- {}\n+ {}\n", x.unwrap_or(""), y.unwrap_or("")));
        }
    }
    out
}

/// Prints the current reports (run with `--ignored --nocapture` to refresh
/// a snapshot after a deliberate change).
#[test]
#[ignore]
fn print_reports() {
    print!("{}", rules_report());
    print!("{}", prefix_report());
}

/// Which events go to which target, with which request, in which order.
mod events {
    use crate::config::Config;
    use crate::event_delivery::{
        delivery_concurrency, delivery_targets, post_request, saves_each_success,
    };
    use crate::event_outbox::EventOutboxRecord;
    use serde_json::{json, Value};

    /// Event-delivery configs, as the `advanced.event_delivery` block.
    pub(super) const CONFIGS: &[(&str, &str)] = &[
        (
            "raw-two-urls",
            "enabled: true\nwebhook_url: https://a.example/hook\n\
             webhook_urls: [\"https://b.example/hook?t=1\", \"https://a.example/hook\"]\n\
             webhook_headers: { Authorization: \"Bearer t\", X-Env: prod }\n",
        ),
        (
            "raw-with-ignored-slack-fields",
            "enabled: true\nwebhook_url: https://a.example/hook\n\
             slack_include_globs: [\"nothing/**\"]\nslack_channel: \"#c\"\n",
        ),
        ("raw-without-url", "enabled: true\n"),
        (
            "raw-disabled",
            "enabled: false\nwebhook_url: https://a.example/hook\n",
        ),
        (
            "slack-incoming",
            "enabled: true\nformat: slack\n\
             webhook_urls: [\"https://hooks.slack.com/services/T/B/ONE\", \"https://hooks.slack.com/services/T/B/TWO\"]\n\
             webhook_headers: { X-Ignored: x }\n\
             slack_username: dgp\nslack_icon_emoji: \":package:\"\n\
             slack_include_globs: [\"ror/**\", \"builds/**\"]\nslack_exclude_globs: [\"**/*.tmp\"]\n",
        ),
        (
            "slack-incoming-kinds",
            "enabled: true\nformat: slack\nwebhook_url: https://hooks.slack.com/services/T/B/ONE\n\
             slack_notify_kinds: [ObjectCreated, ObjectDeleted]\n",
        ),
        (
            "slack-bot-channel",
            "enabled: true\nformat: slack\nslack_bot_token: xoxb-1\nslack_channel: \"#general\"\n\
             webhook_url: https://hooks.slack.com/services/T/B/IGNORED\n",
        ),
        (
            "slack-bot-routes",
            "enabled: true\nformat: slack\nslack_bot_token: xoxb-1\nslack_channel: \"#ignored\"\n\
             slack_notify_kinds: [ObjectCreated, ObjectCopied]\nslack_exclude_globs: [\"**/*.tmp\"]\n\
             slack_routes:\n\
             \x20 - { name: rel, bucket: releases, channel: \"#rel\" }\n\
             \x20 - { prefix_globs: [\"**/*.zip\"], channel: \"#zips\" }\n\
             \x20 - { bucket: releases, prefix_globs: [\"ror/**\"], channel: \"#rel\" }\n\
             \x20 - { bucket: downloads, channel: \"#dl\" }\n",
        ),
        (
            "slack-bot-route-globs-with-global-include",
            "enabled: true\nformat: slack\nslack_bot_token: xoxb-1\n\
             slack_include_globs: [\"ror/**\"]\n\
             slack_routes:\n\
             \x20 - { prefix_globs: [\"**/*.zip\"], channel: \"#zips\" }\n",
        ),
    ];

    pub(super) fn document(block: &str) -> String {
        let indented: String = block.lines().map(|l| format!("    {l}\n")).collect();
        format!("advanced:\n  event_delivery:\n{indented}")
    }

    /// The loaded config of one entry of [`CONFIGS`] (adapter).
    fn load(block: &str) -> Result<Config, String> {
        Config::from_yaml_str(&document(block)).map_err(|e| e.to_string())
    }

    fn record(id: i64, kind: &str, bucket: &str, key: &str) -> EventOutboxRecord {
        EventOutboxRecord {
            id,
            kind: kind.into(),
            bucket: bucket.into(),
            key: key.into(),
            source: "s3_api".into(),
            occurred_at: 1_700_000_000,
            payload: json!({
                "content_length": 1536,
                "storage_type": "delta",
                "etag": "\"0123456789abcdef\"",
            }),
            status: "pending".into(),
            attempts: 0,
            next_attempt_at: None,
            claimed_by: None,
            claimed_at: None,
            delivered_at: None,
            last_error: None,
            created_at: 0,
        }
    }

    fn events() -> Vec<EventOutboxRecord> {
        vec![
            record(1, "ObjectCreated", "releases", "ror/builds/app.zip"),
            record(2, "ObjectCreated", "releases", "ror/builds/app.tmp"),
            record(3, "ObjectDeleted", "releases", "ror/builds/app.zip"),
            record(4, "ObjectCreated", "downloads", "builds/x.zip"),
            record(5, "ObjectCopied", "downloads", "docs/readme.txt"),
            record(6, "LifecycleExpired", "releases", ".deltaglider/config.db"),
            record(7, "ObjectCreated", "releases", "docs/a.txt"),
        ]
    }

    /// The body with the delivery fields taken out, checked against the one
    /// formula of each format; returns the delivery fields.
    fn body_shape(event: &EventOutboxRecord, body: &Value) -> String {
        if body.get("schema").is_some() {
            assert_eq!(
                body,
                &json!({ "schema": "deltaglider.event.v1", "event": event }),
                "raw envelope"
            );
            return "raw".into();
        }
        let mut rest = body.clone();
        let map = rest.as_object_mut().unwrap();
        let mut extras: Vec<String> = Vec::new();
        for field in ["channel", "username", "icon_emoji"] {
            if let Some(v) = map.remove(field) {
                extras.push(format!("{field}={}", v.as_str().unwrap()));
            }
        }
        assert_eq!(
            rest,
            crate::slack_format::slack_message(event, &Default::default()),
            "slack body"
        );
        format!("slack[{}]", extras.join(","))
    }

    pub(super) fn report() -> String {
        let mut out = String::new();
        for (name, block) in CONFIGS {
            out.push_str(&format!("[{name}]\n"));
            let cfg = match load(block) {
                Ok(c) => c.event_delivery,
                Err(e) => {
                    out.push_str(&format!("  load error: {e}\n"));
                    continue;
                }
            };
            out.push_str(&format!(
                "  active={} concurrency={} save_each={}\n",
                cfg.is_active(),
                delivery_concurrency(&cfg),
                saves_each_success(&cfg)
            ));
            for event in events() {
                let line = match delivery_targets(&cfg, &event) {
                    Err(e) => format!("error: {e}"),
                    Ok(t) if t.is_empty() => "consumed, no post".into(),
                    Ok(targets) => targets
                        .iter()
                        .map(|t| {
                            let req = post_request(&cfg, &event, t);
                            let headers: Vec<String> = req
                                .headers
                                .iter()
                                .map(|(k, v)| format!("{k}:{v}"))
                                .collect();
                            format!(
                                "POST {} bearer={} headers=[{}] {}",
                                req.url,
                                req.bearer.as_deref().unwrap_or("-"),
                                headers.join(","),
                                body_shape(&event, &req.body)
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(" | "),
                };
                out.push_str(&format!(
                    "  #{} {} {}/{}: {line}\n",
                    event.id, event.kind, event.bucket, event.key
                ));
            }
        }
        out
    }

    #[test]
    fn which_events_go_where_with_which_request() {
        let report = report();
        let expected = include_str!("selection_pin_tests/events.txt");
        if report != expected {
            panic!("delivery changed:\n{}", super::diff(expected, &report));
        }
    }

    #[test]
    #[ignore]
    fn print_report() {
        print!("{}", report());
    }
}

/// The selector against the four matchers it replaces, on generated keys and
/// globs. Keys that no client can create (`ObjectKey::validate_object`
/// refuses them) and the listed differences are left out.
mod differential {
    use crate::glob_filter::CompiledSelector;
    use crate::types::ObjectKey;
    use proptest::prelude::*;

    const SEGMENTS: &[&str] = &[
        "a",
        "ror",
        "builds",
        "tmp",
        ".deltaglider",
        ".deltaglider-x",
        ".dg",
        "reference.bin",
        "x.zip",
        "y.tmp",
        "z.delta",
        "b.zip",
    ];
    const GLOBS: &[&str] = &[
        "*.zip",
        "ror/**",
        "**/*.tmp",
        "builds/**",
        "*",
        "**",
        ".deltaglider/**",
        "ror/*",
        "a/**/x.zip",
        "*.{zip,tmp}",
        "?.zip",
        "[ab]/**",
        "ror/tmp/**",
    ];

    fn key() -> impl Strategy<Value = String> {
        (
            proptest::collection::vec(proptest::sample::select(SEGMENTS), 1..4),
            any::<bool>(),
        )
            .prop_map(|(segs, marker)| {
                let mut k = segs.join("/");
                if marker {
                    k.push('/');
                }
                k
            })
    }

    fn globs() -> impl Strategy<Value = Vec<String>> {
        proptest::collection::vec(
            proptest::sample::select(GLOBS).prop_map(str::to_string),
            0..3,
        )
    }

    fn client_creatable(key: &str) -> bool {
        ObjectKey::parse("b", key).validate_object().is_ok()
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 4000, max_global_rejects: 100_000, ..ProptestConfig::default() })]

        #[test]
        fn the_selector_decides_as_the_old_matchers(
            key in key(),
            include in globs(),
            exclude in globs(),
        ) {
            prop_assume!(client_creatable(&key));
            let new = CompiledSelector::new(None, "", &include, &exclude).unwrap();
            let selected = new.selects("b", &key);

            // Replication copy.
            let repl: crate::config_sections::ReplicationRule = serde_yaml::from_str(&format!(
                "name: r\nsource: {{ bucket: b }}\ndestination: {{ bucket: d, prefix: m/ }}\n\
                 include_globs: {include:?}\nexclude_globs: {exclude:?}\n"
            )).unwrap();
            let old_repl = super::replication_decision(&repl, &key) == "copy";
            prop_assert_eq!(old_repl, selected, "replication {}", key);

            // Lifecycle (differs on the root file `.deltaglider` only).
            if key != ".deltaglider" {
                let life: crate::config_sections::LifecycleRule = serde_yaml::from_str(&format!(
                    "name: l\nbucket: b\nexpire_after: 1d\n\
                     include_globs: {include:?}\nexclude_globs: {exclude:?}\n"
                )).unwrap();
                let old_life = super::lifecycle_decision(&life, &key) == "apply";
                prop_assert_eq!(old_life, selected, "lifecycle {}", key);
            }

            // Event routing (bucket + prefix + user object).
            prop_assert_eq!(
                super::replication_routes(&repl, "b", &key),
                !matches!(new.verdict("b", &key), crate::glob_filter::SelectorVerdict::Internal),
                "routing {}", key
            );

            // Mirror delete / Verify on the destination key.
            let dest = format!("m/{key}");
            let new_mirror = crate::storage::listing_facts::is_user_object_key(&dest)
                && new.selects_key(&key);
            prop_assert_eq!(super::mirror_in_scope(&repl, &dest), new_mirror, "mirror {}", dest);

            // Slack filter.
            let mut cfg = crate::config_sections::EventDeliveryConfig {
                slack_include_globs: include.clone(),
                slack_exclude_globs: exclude.clone(),
                ..Default::default()
            };
            cfg.slack_notify_kinds = vec!["ObjectCreated".into()];
            let (inc, exc) = crate::slack_format::compile_slack_globs(&cfg).unwrap();
            let event = crate::event_outbox::EventOutboxRecord {
                id: 1,
                kind: "ObjectCreated".into(),
                bucket: "b".into(),
                key: key.clone(),
                source: "s3_api".into(),
                occurred_at: 0,
                payload: serde_json::json!({}),
                status: "pending".into(),
                attempts: 0,
                next_attempt_at: None,
                claimed_by: None,
                claimed_at: None,
                delivered_at: None,
                last_error: None,
                created_at: 0,
            };
            prop_assert_eq!(
                crate::slack_format::should_notify(&event, &cfg, &inc, &exc),
                selected,
                "slack {}", key
            );

            // Filter preview (a folder marker is `internal` now).
            if !key.ends_with('/') {
                let old = crate::api::admin::filter_preview::preview(
                    "", &include, &exclude, std::slice::from_ref(&key), false,
                );
                let old_included = old.included == 1;
                prop_assert_eq!(old_included, selected, "preview {}", key);
            }
        }
    }
}
