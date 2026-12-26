// SPDX-License-Identifier: BUSL-1.1

use super::*;
use crate::config::BackendEncryptionConfig as E;

// ── apply_merge_patch: RFC 7396 conformance ──────────────────────────────

#[test]
fn merge_patch_null_removes_present_and_noops_absent() {
    use serde_json::json;
    let mut t = json!({"a": 1, "b": 2});
    apply_merge_patch(&mut t, &json!({"a": null, "c": null}));
    // null removes an existing key; null on an ABSENT key is a no-op —
    // it must NOT insert a literal null (the incident's root cause).
    assert_eq!(t, json!({"b": 2}));
}

#[test]
fn merge_patch_nested_null_in_inserted_subtree_is_dropped() {
    use serde_json::json;
    // THE incident shape: patching a bucket that has no server-side
    // policy yet, with the GUI's `public_prefixes: null` in the patch.
    let mut t = json!({ "buckets": {} });
    apply_merge_patch(
        &mut t,
        &json!({ "buckets": { "beshu-b2": { "backend": "b2", "public_prefixes": null } } }),
    );
    assert_eq!(t, json!({ "buckets": { "beshu-b2": { "backend": "b2" } } }));
}

#[test]
fn merge_patch_object_onto_non_object_coerces_and_strips_nulls() {
    use serde_json::json;
    let mut t = json!("scalar");
    apply_merge_patch(&mut t, &json!({"keep": 1, "drop": null}));
    assert_eq!(t, json!({"keep": 1}));
}

#[test]
fn merge_patch_arrays_replace_atomically_and_scalars_replace() {
    use serde_json::json;
    let mut t = json!({"list": [1, 2, 3], "s": "old"});
    apply_merge_patch(&mut t, &json!({"list": [9], "s": "new"}));
    assert_eq!(t, json!({"list": [9], "s": "new"}));
}

#[test]
fn merge_into_typed_names_the_offending_field_path() {
    use serde_json::json;
    // A genuinely wrong type must produce an error naming the exact
    // field, not a path-less serde diagnostic (the operator-facing
    // "invalid type: null, expected a sequence" incident class).
    let current = crate::config_sections::StorageSection::default();
    let patch = json!({ "buckets": { "beshu-b2": { "quota_bytes": "not-a-number" } } });
    let err =
        merge_into_typed::<crate::config_sections::StorageSection>(&current, &patch, "storage")
            .expect_err("string where number expected must fail");
    assert!(
        err.contains("buckets.beshu-b2.quota_bytes"),
        "error must name the field path, got: {err}"
    );
}

#[test]
fn merge_into_typed_accepts_gui_null_public_prefixes_on_fresh_bucket() {
    use serde_json::json;
    // End-to-end regression for the operator-blocking 400:
    // `invalid storage section body: invalid type: null, expected a
    // sequence`. A fresh (absent) bucket policy patched with the GUI's
    // `public_prefixes: null` must deserialize cleanly.
    let current = crate::config_sections::StorageSection::default();
    let patch = json!({
        "buckets": { "beshu-b2": { "backend": "b2", "public_prefixes": null } }
    });
    let merged: Result<crate::config_sections::StorageSection, String> =
        merge_into_typed(&current, &patch, "storage");
    let merged = merged.expect("null-for-list from the GUI must not 400");
    assert_eq!(
        merged
            .buckets
            .get("beshu-b2")
            .and_then(|b| b.backend.as_deref()),
        Some("b2")
    );
    assert!(merged
        .buckets
        .get("beshu-b2")
        .map(|b| b.public_prefixes.is_empty())
        .unwrap_or(false));
}

const HEX32: &str = "0101010101010101010101010101010101010101010101010101010101010101";
const HEX32_B: &str = "0202020202020202020202020202020202020202020202020202020202020202";

fn proxy(key: Option<&str>, legacy: Option<&str>) -> E {
    E::Aes256GcmProxy {
        previous_locations: Vec::new(),
        opaque_etag: false,
        key: key.map(str::to_string),
        key_id: None,
        legacy_key: legacy.map(str::to_string),
        legacy_key_id: None,
    }
}

fn kms(legacy: Option<&str>) -> E {
    E::SseKms {
        kms_key_id: "arn:aws:kms:us-east-1:123:key/abc".into(),
        bucket_key_enabled: true,
        legacy_key: legacy.map(str::to_string),
        legacy_key_id: None,
    }
}

#[test]
fn preserve_mode_flip_proxy_to_kms_auto_promotes_primary_to_legacy() {
    // Regression for correctness x-ray C3: operator edits the
    // storage section with the UI, which redacts the primary key
    // on GET. Body says `{mode: sse-kms, kms_key_id: ...}` — no
    // legacy_key. Before the fix, the old primary key silently
    // disappeared and every historical object on the backend
    // became unreadable.
    let old = proxy(Some(HEX32), None);
    let mut new = kms(None);
    let probe = BackendKeyPresence::default();
    preserve_backend_encryption_secrets("b", &mut new, &old, probe).unwrap();
    assert_eq!(
        new.legacy_key(),
        Some(HEX32),
        "mode flip Aes256GcmProxy → SseKms must promote old primary into new legacy_key slot"
    );
}

#[test]
fn preserve_mode_flip_explicit_null_legacy_key_disables_promotion() {
    // Escape hatch: operator explicitly passes `legacy_key: null`
    // in the body to say "discard old keys, don't preserve".
    // Must NOT auto-promote.
    let old = proxy(Some(HEX32), None);
    let mut new = kms(None);
    let probe = BackendKeyPresence {
        legacy_key: Presence::Null,
        ..Default::default()
    };
    preserve_backend_encryption_secrets("b", &mut new, &old, probe).unwrap();
    assert_eq!(
        new.legacy_key(),
        None,
        "explicit `legacy_key: null` in body must disable auto-promotion"
    );
}

#[test]
fn preserve_mode_flip_explicit_legacy_key_in_body_wins_over_promotion() {
    // Operator explicitly sets a DIFFERENT legacy_key in the
    // body. Must preserve the explicit value — not overwrite
    // it with the old primary.
    let old = proxy(Some(HEX32), None);
    let mut new = kms(Some(HEX32_B));
    let probe = BackendKeyPresence::default();
    preserve_backend_encryption_secrets("b", &mut new, &old, probe).unwrap();
    assert_eq!(
        new.legacy_key(),
        Some(HEX32_B),
        "explicit legacy_key in body must override auto-promotion"
    );
}

#[test]
fn preserve_mode_flip_proxy_to_none_auto_promotes() {
    // Recipe (D) via the UI: operator flips to mode:none but
    // forgets to paste legacy_key. Auto-promotion preserves
    // historical-read capability.
    let old = proxy(Some(HEX32), None);
    let mut new = E::None {
        legacy_key: None,
        legacy_key_id: None,
    };
    let probe = BackendKeyPresence::default();
    preserve_backend_encryption_secrets("b", &mut new, &old, probe).unwrap();
    assert_eq!(new.legacy_key(), Some(HEX32));
}

#[test]
fn preserve_same_mode_doesnt_promote_anywhere() {
    // Same-mode edit (Aes256GcmProxy → Aes256GcmProxy with a
    // rotated key): no promotion, legacy_key just preserves
    // from old → new via the same-slot preservation path.
    let old = proxy(Some(HEX32), Some(HEX32_B));
    let mut new = proxy(None, None); // redacted round-trip
    let probe = BackendKeyPresence::default();
    preserve_backend_encryption_secrets("b", &mut new, &old, probe).unwrap();
    assert_eq!(
        new.primary_key(),
        Some(HEX32),
        "same-mode preserves primary"
    );
    assert_eq!(
        new.legacy_key(),
        Some(HEX32_B),
        "same-mode preserves legacy_key"
    );
}

/// The derived id of `hex` (`fp-` of its fingerprint; the backend name
/// no longer takes part, `_name` documents the call sites).
fn derived(_name: &str, hex: &str) -> String {
    let key = crate::storage::EncryptionKey::from_hex(hex).unwrap();
    crate::storage::encrypting::fingerprint_label(&key)
}

#[test]
fn merge_kept_field_truth_table() {
    use Presence::*;
    // (presence, new before, old) -> new after
    type Case = (
        Presence,
        Option<&'static str>,
        Option<&'static str>,
        Option<&'static str>,
    );
    let cases: [Case; 7] = [
        (Absent, None, Some("old"), Some("old")),
        (Absent, None, None, None),
        (Absent, Some("merged"), Some("old"), Some("merged")),
        (Null, None, Some("old"), None),
        (Set, Some("new"), Some("old"), Some("new")),
        (Set, Some("new"), None, Some("new")),
        (Null, None, None, None),
    ];
    for (presence, before, old, after) in cases {
        let mut v = before.map(str::to_string);
        merge_kept_field(presence, &mut v, old);
        assert_eq!(v.as_deref(), after, "{presence:?} {before:?} {old:?}");
    }
}

#[test]
fn key_id_follows_the_rule_only_with_its_own_key() {
    let old = E::Aes256GcmProxy {
        previous_locations: Vec::new(),
        opaque_etag: false,
        key: Some(HEX32.into()),
        key_id: Some("k-explicit".into()),
        legacy_key: None,
        legacy_key_id: None,
    };
    let kid = |e: &E| match e {
        E::Aes256GcmProxy { key_id, .. } => key_id.clone(),
        _ => None,
    };
    let run = |key: Option<&str>, key_id: Option<&str>, p: BackendKeyPresence| {
        let mut new = E::Aes256GcmProxy {
            previous_locations: Vec::new(),
            opaque_etag: false,
            key: key.map(str::to_string),
            key_id: key_id.map(str::to_string),
            legacy_key: None,
            legacy_key_id: None,
        };
        preserve_backend_encryption_secrets("b", &mut new, &old, p).map(|_| new)
    };
    let p = |key_id| BackendKeyPresence {
        key_id,
        ..Default::default()
    };
    // Same key (absent in body): absent keeps, null clears, a value replaces.
    assert_eq!(
        kid(&run(None, None, p(Presence::Absent)).unwrap()).as_deref(),
        Some("k-explicit")
    );
    assert_eq!(kid(&run(None, None, p(Presence::Null)).unwrap()), None);
    assert_eq!(
        kid(&run(None, Some("k-2"), p(Presence::Set)).unwrap()).as_deref(),
        Some("k-2")
    );
    // Same key sent again: the id is kept too.
    assert_eq!(
        kid(&run(
            Some(HEX32),
            None,
            BackendKeyPresence {
                key: Presence::Set,
                ..p(Presence::Absent)
            }
        )
        .unwrap())
        .as_deref(),
        Some("k-explicit")
    );
    // A new key without an id: derived id, and the old id goes to the shim.
    let rotated = run(
        Some(HEX32_B),
        None,
        BackendKeyPresence {
            key: Presence::Set,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(kid(&rotated), None);
    assert_eq!(rotated.legacy_key_id(), Some("k-explicit"));
}

#[test]
fn absent_key_id_is_kept_with_an_unchanged_key() {
    // A named-backend entry is replaced as a whole, so a body that omits
    // `key_id` (the GET redacts `key`, and the UI builds the block from the
    // patch) must not drop an explicit id: new writes would get a derived
    // id, and objects stamped with the explicit id would match no key.
    let old = E::Aes256GcmProxy {
        previous_locations: Vec::new(),
        opaque_etag: false,
        key: Some(HEX32.into()),
        key_id: Some("k-explicit".into()),
        legacy_key: Some(HEX32_B.into()),
        legacy_key_id: Some("k-old".into()),
    };
    let mut new = E::Aes256GcmProxy {
        previous_locations: Vec::new(),
        opaque_etag: false,
        key: None,
        key_id: None,
        legacy_key: None,
        legacy_key_id: None,
    };
    preserve_backend_encryption_secrets("b", &mut new, &old, BackendKeyPresence::default())
        .unwrap();
    assert_eq!(new.primary_key(), Some(HEX32));
    assert!(
        matches!(&new, E::Aes256GcmProxy { key_id: Some(k), .. } if k == "k-explicit"),
        "{new:?}"
    );
}

#[test]
fn rotation_keeps_the_old_key_as_legacy_with_its_stamped_id() {
    // The UI rotate flow: body carries only the new key. Old objects
    // carry the id derived from the OLD key; the shim must match it.
    let old = proxy(Some(HEX32), None);
    let mut new = proxy(Some(HEX32_B), None);
    preserve_backend_encryption_secrets("b", &mut new, &old, BackendKeyPresence::default())
        .unwrap();
    assert_eq!(new.primary_key(), Some(HEX32_B));
    assert_eq!(new.legacy_key(), Some(HEX32));
    assert_eq!(new.legacy_key_id(), Some(derived("b", HEX32).as_str()));
}

#[test]
fn rotation_with_explicit_old_key_id_keeps_that_id() {
    let old = E::Aes256GcmProxy {
        previous_locations: Vec::new(),
        opaque_etag: false,
        key: Some(HEX32.into()),
        key_id: Some("k-old".into()),
        legacy_key: None,
        legacy_key_id: None,
    };
    let mut new = proxy(Some(HEX32_B), None);
    preserve_backend_encryption_secrets("b", &mut new, &old, BackendKeyPresence::default())
        .unwrap();
    assert_eq!(new.legacy_key_id(), Some("k-old"));
}

#[test]
fn rotation_that_keeps_the_key_id_is_refused() {
    // Singleton merge-patch keeps an explicit key_id: the new key would
    // be picked for objects stamped with the old key's id.
    let old = E::Aes256GcmProxy {
        previous_locations: Vec::new(),
        opaque_etag: false,
        key: Some(HEX32.into()),
        key_id: Some("k1".into()),
        legacy_key: None,
        legacy_key_id: None,
    };
    let mut new = E::Aes256GcmProxy {
        previous_locations: Vec::new(),
        opaque_etag: false,
        key: Some(HEX32_B.into()),
        key_id: Some("k1".into()),
        legacy_key: None,
        legacy_key_id: None,
    };
    let err =
        preserve_backend_encryption_secrets("b", &mut new, &old, BackendKeyPresence::default())
            .unwrap_err();
    assert!(err.contains("key id"), "{err}");
}

#[test]
fn rotation_refuses_to_overwrite_a_different_legacy_key() {
    const HEX32_C: &str = "0303030303030303030303030303030303030303030303030303030303030303";
    let old = proxy(Some(HEX32), Some(HEX32_C));
    let mut new = proxy(Some(HEX32_B), Some(HEX32_C)); // merge-patch kept it
    let err =
        preserve_backend_encryption_secrets("b", &mut new, &old, BackendKeyPresence::default())
            .unwrap_err();
    assert!(err.contains("legacy"), "{err}");
    // An explicit legacy_key: null is the operator's "drop it" choice.
    let mut new = proxy(Some(HEX32_B), None);
    let probe = BackendKeyPresence {
        legacy_key: Presence::Null,
        ..Default::default()
    };
    preserve_backend_encryption_secrets("b", &mut new, &old, probe).unwrap();
    assert_eq!(new.legacy_key(), None);
}

#[test]
fn mode_flip_promotion_carries_the_old_key_id() {
    // Without the id, the engine derives `<name>::legacy` for the shim
    // and it matches no object written under the old primary.
    let old = proxy(Some(HEX32), None);
    let mut new = E::None {
        legacy_key: None,
        legacy_key_id: None,
    };
    preserve_backend_encryption_secrets("b", &mut new, &old, BackendKeyPresence::default())
        .unwrap();
    assert_eq!(new.legacy_key_id(), Some(derived("b", HEX32).as_str()));
}

#[test]
fn unchanged_key_keeps_the_existing_legacy_pair() {
    let old = E::Aes256GcmProxy {
        previous_locations: Vec::new(),
        opaque_etag: false,
        key: Some(HEX32_B.into()),
        key_id: None,
        legacy_key: Some(HEX32.into()),
        legacy_key_id: Some("k-old".into()),
    };
    // Named-list PUT: the whole encryption object is replaced, key and
    // legacy_key_id absent.
    let mut new = proxy(None, None);
    preserve_backend_encryption_secrets("b", &mut new, &old, BackendKeyPresence::default())
        .unwrap();
    assert_eq!(new.primary_key(), Some(HEX32_B));
    assert_eq!(new.legacy_key(), Some(HEX32));
    assert_eq!(new.legacy_key_id(), Some("k-old"));
}

/// Issue #116 P0.2: `key: null` on a proxy backend that stays in proxy
/// mode retires the key like a rotation does: it moves into the free
/// legacy slot with the id the objects carry, so they stay readable.
#[test]
fn a_null_key_moves_the_old_key_to_the_legacy_slot() {
    let old = proxy(Some(HEX32), None);
    let mut new = proxy(None, None);
    let probe = BackendKeyPresence {
        key: Presence::Null,
        ..Default::default()
    };
    preserve_backend_encryption_secrets("b", &mut new, &old, probe).unwrap();
    assert_eq!(new.primary_key(), None);
    assert_eq!(
        new.legacy_key(),
        Some(HEX32),
        "the old key must not be lost"
    );
    assert_eq!(new.legacy_key_id(), Some(derived("b", HEX32).as_str()));
}

/// The legacy slot holds another key: removing the primary would lose
/// one of the two, so the write is refused.
#[test]
fn a_null_key_is_refused_while_the_legacy_slot_holds_another_key() {
    let old = proxy(Some(HEX32), Some(HEX32_B));
    let mut new = proxy(None, Some(HEX32_B)); // merge-patch kept the legacy key
    let probe = BackendKeyPresence {
        key: Presence::Null,
        ..Default::default()
    };
    let err = preserve_backend_encryption_secrets("b", &mut new, &old, probe).unwrap_err();
    assert!(err.contains("legacy"), "{err}");
}

/// Review H: a bucket key id is never derived, so a rotation that keeps
/// the bucket's id must tell the operator to set a new one (before, the
/// message said "remove `key_id`", which the config rules then refuse).
#[test]
fn a_bucket_rotation_with_the_same_id_asks_for_a_new_id() {
    let yaml = |key: &str| {
        format!(
            "storage:\n  filesystem: /tmp/p116-rot\n  buckets:\n    db-archive:\n      \
             encryption: {{ mode: aes256-gcm-proxy, key: \"{key}\", key_id: db-archive-2026 }}\n"
        )
    };
    let old = crate::config::Config::from_yaml_str(&yaml(&"a".repeat(64))).unwrap();
    let mut new = crate::config::Config::from_yaml_str(&yaml(&"b".repeat(64))).unwrap();
    let err = preserve_all_backend_encryption(&mut new, &old, &BackendEncryptionKeyProbe::empty())
        .unwrap_err();
    assert!(err.contains("bucket 'db-archive'"), "{err}");
    assert!(err.contains("Set a new `key_id`"), "{err}");
    assert!(!err.contains("Remove `key_id`"), "{err}");
}

/// A storage patch that changes the tag of a tagged object (`mode` of an
/// encryption block) replaces it: the old
/// variant's fields would be unknown fields. Second review, finding 5
/// (probe-verified): the first version did this for ANY object with a
/// `type`/`mode` key, so a bucket NAMED `type` wiped its sibling buckets.
#[test]
fn a_storage_patch_replaces_only_a_retagged_tagged_object() {
    use serde_json::json;
    let merged = |mut t: serde_json::Value, p: serde_json::Value| {
        replace_retagged(&mut t, &p);
        apply_merge_patch(&mut t, &p);
        t
    };
    let t = json!({"buckets": {"releases": {"encryption": {"mode": "aes256-gcm-proxy", "key": "k", "key_id": "i"}}}});
    assert_eq!(
        merged(
            t.clone(),
            json!({"buckets": {"releases": {"encryption": {"mode": "none"}}}})
        ),
        json!({"buckets": {"releases": {"encryption": {"mode": "none"}}}})
    );
    assert_eq!(
        merged(
            t,
            json!({"buckets": {"releases": {"encryption": {"mode": "aes256-gcm-proxy", "key_id": "j"}}}})
        ),
        json!({"buckets": {"releases": {"encryption": {"mode": "aes256-gcm-proxy", "key": "k", "key_id": "j"}}}})
    );
    // Buckets named `type` and `mode` are bucket names, not tags.
    let t = json!({"buckets": {"releases": {"quota_bytes": 1}, "type": {"quota_bytes": 2}}});
    assert_eq!(
        merged(
            t,
            json!({"buckets": {"type": {"quota_bytes": 3}, "mode": {"quota_bytes": 4}}})
        ),
        json!({"buckets": {"releases": {"quota_bytes": 1}, "type": {"quota_bytes": 3}, "mode": {"quota_bytes": 4}}})
    );
}

// ── patch_shape_error: a section is never reset by a non-object body ──────

#[test]
fn a_non_object_body_or_field_is_refused_where_the_target_is_an_object() {
    use serde_json::json;
    let section = json!({"backend": {"type": "filesystem", "path": "/data"}, "tls": {"enabled": true}, "buckets": {}});
    // The whole body.
    for bad in [json!([]), json!([1]), json!("x"), json!(7), json!(true)] {
        assert!(
            patch_shape_error(&section, &bad, "").is_some(),
            "body {bad} must be refused"
        );
    }
    // A struct-typed field and a map-typed field.
    for bad in [
        json!({"tls": []}),
        json!({"tls": "off"}),
        json!({"buckets": []}),
    ] {
        assert!(
            patch_shape_error(&section, &bad, "").is_some(),
            "{bad} must be refused"
        );
    }
    // A scalar target is serde's to judge, not this check's.
    assert_eq!(
        patch_shape_error(&section, &json!({"backend": {"path": []}}), ""),
        None
    );
    // Fine: objects, null (delete), scalars where the target is a scalar,
    // arrays where the target is an array or absent.
    for ok in [
        json!({}),
        json!({"tls": {"enabled": false}}),
        json!({"tls": null}),
        json!({"backend": {"path": "/other"}}),
        json!({"brand_new": [1, 2]}),
    ] {
        assert_eq!(patch_shape_error(&section, &ok, ""), None, "{ok}");
    }
    let lists = json!({"blocks": [{"name": "a"}]});
    assert_eq!(
        patch_shape_error(&lists, &json!({"blocks": []}), ""),
        None,
        "an array replaces an array"
    );
    // The message names the place.
    let e = patch_shape_error(&section, &json!({"tls": []}), "").unwrap();
    assert!(e.contains("`tls`") && e.contains("an array"), "{e}");
}

/// The real handler path: `[]` against every section is an error, never
/// `ok` with a reset section.
#[test]
fn a_non_object_body_never_resets_any_section() {
    for section in [
        SectionName::Admission,
        SectionName::Access,
        SectionName::Storage,
        SectionName::Advanced,
    ] {
        let mut cfg = SectionedConfig::default();
        let before = serde_json::to_value(&cfg).unwrap();
        let r = merge_patch_section(&mut cfg, section, &serde_json::json!([]));
        assert!(r.is_err(), "{section:?}: `[]` must be refused, got {r:?}");
        assert_eq!(
            serde_json::to_value(&cfg).unwrap(),
            before,
            "{section:?} untouched"
        );
    }
}

/// The shape check also judges the field's TYPE: a struct field that holds no
/// value yet (`event_delivery`, `tls`) took `[true]` as positional input.
#[test]
fn an_array_for_an_unset_struct_field_is_refused() {
    for body in [
        serde_json::json!({"event_delivery": [true]}),
        serde_json::json!({"tls": [true]}),
        serde_json::json!({"event_delivery": "on"}),
    ] {
        let mut cfg = SectionedConfig::default();
        let before = serde_json::to_value(&cfg).unwrap();
        let r = merge_patch_section(&mut cfg, SectionName::Advanced, &body);
        assert!(r.is_err(), "{body} must be refused, got {r:?}");
        assert_eq!(serde_json::to_value(&cfg).unwrap(), before, "{body}");
    }
}

mod patch_shape_props {
    use super::*;
    use proptest::prelude::*;

    fn arb_json() -> impl Strategy<Value = serde_json::Value> {
        let leaf = prop_oneof![
            Just(serde_json::Value::Null),
            any::<bool>().prop_map(serde_json::Value::Bool),
            any::<i32>().prop_map(|n| serde_json::json!(n)),
            "[a-z]{0,6}".prop_map(serde_json::Value::String),
        ];
        leaf.prop_recursive(3, 24, 4, |inner| {
            prop_oneof![
                prop::collection::vec(inner.clone(), 0..3).prop_map(serde_json::Value::Array),
                prop::collection::btree_map("[a-z]{1,4}", inner, 0..3)
                    .prop_map(|m| serde_json::Value::Object(m.into_iter().collect())),
            ]
        })
    }

    proptest! {
        /// Any non-object, non-null body on a section (an object) is refused;
        /// every other body is not refused by the shape check.
        #[test]
        fn only_a_non_object_body_is_refused_at_the_top(body in arb_json()) {
            let section = serde_json::json!({"a": {"b": 1}, "list": [1]});
            let refused = patch_shape_error(&section, &body, "").is_some();
            match &body {
                serde_json::Value::Object(_) => {} // depends on the fields
                serde_json::Value::Null => prop_assert!(!refused),
                _ => prop_assert!(refused),
            }
        }
    }
}

/// Class test: no message, export or diff prints a destination value. A canary
/// sits in every secret field; each surface that judges or shows the config
/// must name the YAML path and the reason only.
#[tokio::test]
async fn no_surface_prints_a_destination_value() {
    use crate::config_sections::{DestinationType, EventDeliveryConfig, EventDestination};
    use crate::event_delivery::EventDeliveryClient;
    const CANARIES: [&str; 8] = [
        "cnry-userinfo",
        "cnry-path",
        "cnry-query",
        "cnry-header",
        "cnry-slack",
        "cnry-token",
        "cnry-host",
        "10.0.0.6",
    ];
    let hook = EventDestination {
        url: Some("http://cnry-userinfo:pw@10.0.0.5/cnry-path?t=cnry-query".into()),
        headers: [(
            "Authorization".to_string(),
            "Bearer cnry-header".to_string(),
        )]
        .into(),
        ..EventDestination::new("ops", DestinationType::Webhook)
    };
    let slack = EventDestination {
        url: Some("http://hooks.slack.com/services/cnry-slack".into()),
        ..EventDestination::new("chat", DestinationType::Slack)
    };
    // A bot token beside a URL: a target fault that destination_errors names.
    let bot = EventDestination {
        url: Some("https://hooks.slack.com/services/cnry-slack".into()),
        channel: Some("#releases".into()),
        bot_token: Some("xoxb-cnry-token".into()),
        ..EventDestination::new("releases", DestinationType::Slack)
    };
    // https, so the host checks run: a name and a literal IP that the policy refuses.
    let host = EventDestination {
        url: Some("https://cnry-host.internal/".into()),
        ..EventDestination::new("host", DestinationType::Webhook)
    };
    let ip = EventDestination {
        url: Some("https://10.0.0.6/".into()),
        ..EventDestination::new("ip", DestinationType::Webhook)
    };
    let cfg = crate::config::Config {
        event_delivery: EventDeliveryConfig {
            enabled: true,
            allow_local: false,
            destinations: vec![hook, slack, bot, host, ip],
            ..EventDeliveryConfig::default()
        },
        ..crate::config::Config::default()
    };
    let clean = |surface: &str, text: &str| {
        for c in CANARIES {
            assert!(!text.contains(c), "{surface} prints {c}:\n{text}");
        }
    };
    let warnings = match cfg.clone().check_all() {
        Ok(w) | Err(w) => w,
    };
    assert!(warnings
        .iter()
        .any(|w| w.contains("event destination 'ops'")));
    clean("check_all", &warnings.join("\n"));
    let refused = cfg
        .event_delivery
        .newly_refused_webhook_urls(&EventDeliveryConfig::default());
    assert_eq!(refused.len(), 4, "{refused:?}");
    clean("newly_refused_webhook_urls", &refused.join("\n"));
    let faults = cfg.event_delivery.destination_errors();
    assert!(!faults.is_empty());
    clean("destination_errors", &faults.join("\n"));
    clean(
        "redact_all_secrets",
        &serde_yaml::to_string(&cfg.redact_all_secrets()).unwrap(),
    );
    let diff = compute_section_diff(
        SectionName::Advanced,
        &crate::config::Config::default(),
        &cfg,
    );
    clean("section diff", &diff.to_string());
    let labels = crate::event_delivery::endpoint_labels(&cfg.event_delivery);
    assert_eq!(labels.len(), 4, "{labels:?}");
    clean("endpoint_labels", &format!("{labels:?}"));
    // The delivery error of each refused URL, as the outbox stores it.
    let mut delivery = cfg.event_delivery.clone();
    delivery.destinations.retain(|d| d.name != "releases");
    let row = crate::event_outbox::EventOutboxRecord {
        id: 1,
        kind: "ObjectCreated".into(),
        bucket: "b".into(),
        key: "k".into(),
        source: "S3Api".into(),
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
    let client = crate::event_delivery::HttpWebhookDeliveryClient::default();
    let targets = crate::event_delivery::delivery_targets(&delivery, &row).unwrap();
    assert_eq!(targets.len(), 4);
    for target in targets {
        let error = client
            .deliver_target(&delivery, &row, &target)
            .await
            .unwrap_err();
        clean(
            "delivery error",
            &crate::event_delivery::persistable_error(&error),
        );
    }
}

/// A misspelled field in a replication or lifecycle rule of a section body is
/// refused with its path, never dropped (the rule kept its default instead).
#[test]
fn a_misspelled_rule_field_in_a_section_body_is_refused() {
    use serde_json::json;
    let current = crate::config_sections::StorageSection::default();
    let rep = |extra: serde_json::Value| {
        let mut r =
            json!({ "name": "r", "source": { "bucket": "a" }, "destination": { "bucket": "b" } });
        r.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        json!({ "replication": { "rules": [r] } })
    };
    let life = |extra: serde_json::Value| {
        let mut r = json!({ "name": "l", "bucket": "a", "expire_after": "30d" });
        r.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        json!({ "lifecycle": { "rules": [r] } })
    };
    for (patch, path) in [
        (
            rep(json!({ "replicate_delete": true })),
            "replication.rules[0].replicate_delete",
        ),
        (
            rep(json!({ "source": { "bucket": "a", "prefx": "x/" } })),
            "replication.rules[0].source.prefx",
        ),
        (
            json!({ "replication": { "enabeld": false } }),
            "replication.enabeld",
        ),
        (
            life(json!({ "enabeld": true })),
            "lifecycle.rules[0].enabeld",
        ),
    ] {
        let err =
            merge_into_typed::<crate::config_sections::StorageSection>(&current, &patch, "storage")
                .expect_err(path);
        assert!(err.contains(path), "{path}: {err}");
    }
    merge_into_typed::<crate::config_sections::StorageSection>(
        &current,
        &rep(json!({})),
        "storage",
    )
    .expect("the valid rule");
}

/// A refused key reads as in every other admin answer: one sentence, the full path.
#[test]
fn merge_into_typed_names_a_refused_key_as_the_admin_api_does() {
    use serde_json::json;
    let current = crate::config_sections::AccessSection::default();
    let patch = json!({ "auth_providers": [{
        "name": "corp", "provider_type": "oidc", "issuer_url": "https://id.example.com",
        "extra_config": { "allowed_domains": ["example.com"] },
    }] });
    let err = merge_into_typed::<crate::config_sections::AccessSection>(&current, &patch, "access")
        .expect_err("an unknown setting is refused");
    assert!(
        err.starts_with(
            "The field \"auth_providers[0].extra_config.allowed_domains\" is not known here. Use one of: allow_local,"
        ),
        "{err}"
    );
}
