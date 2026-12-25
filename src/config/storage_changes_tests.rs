// SPDX-License-Identifier: BUSL-1.1

use super::*;

/// A config from the `storage:` body `body` (YAML, indented by two).
fn cfg(body: &str) -> Config {
    Config::from_yaml_str(&format!("storage:\n{body}")).unwrap()
}

/// Backends `a`, `b`, `c` on three directories; `extra` = more storage lines.
fn abc(extra: &str) -> Config {
    cfg(&format!(
        "  default_backend: a\n  backends:\n    - {{ name: a, type: filesystem, path: /srv/a }}\n    - {{ name: b, type: filesystem, path: /srv/b }}\n    - {{ name: c, type: filesystem, path: /srv/c }}\n{extra}"
    ))
}

fn tokens(rows: &[StorageRow]) -> Vec<&str> {
    rows.iter().map(|r| r.token.as_str()).collect()
}

#[test]
fn a_re_route_gives_the_bucket_row() {
    let old = abc("  buckets:\n    x: { backend: b }\n");
    let new = abc("  buckets:\n    x: { backend: c }\n");
    let rows = new.storage_changes(&old);
    assert_eq!(tokens(&rows), ["bucket:x"]);
    assert_eq!(rows[0].covers, ["bucket 'x'"]);
    assert!(rows[0].message().contains("Nothing is deleted"));
    assert!(!rows[0].message().contains("stay readable"));
}

#[test]
fn an_alias_counts_only_with_a_route() {
    let routed = abc("  buckets:\n    x: { backend: b }\n");
    let aliased = abc("  buckets:\n    x: { backend: b, alias: x-real }\n");
    let rows = aliased.storage_changes(&routed);
    assert_eq!(tokens(&rows), ["bucket:x"]);
    // n1: the route + alias hides an unrouted bucket of the real name.
    assert!(rows[0].covers.iter().any(|c| c.contains("'x-real' on 'b'")));
    let bare = abc("");
    let alias_only = abc("  buckets:\n    x: { alias: x-real }\n");
    assert!(alias_only.storage_changes(&bare).is_empty());
    let with_backend = abc("  buckets:\n    x: { alias: x-real, backend: b }\n");
    assert_eq!(
        tokens(&with_backend.storage_changes(&alias_only)),
        ["bucket:x"]
    );
}

#[test]
fn a_pin_confirms_itself_only_when_no_alias_becomes_active() {
    let bare = abc("");
    assert!(bare.pin_confirms_itself("x", "b"));
    let alias_only = abc("  buckets:\n    x: { alias: logs }\n");
    assert!(!alias_only.pin_confirms_itself("x", "a"));
    let mut pinned = alias_only.clone();
    pinned.buckets.get_mut("x").unwrap().backend = Some("a".into());
    let rows = pinned.storage_changes(&alias_only);
    assert_eq!(tokens(&rows), ["bucket:x"]);
    assert!(rows[0].covers.iter().any(|c| c.contains("'logs' on 'a'")));
    assert!(!rows[0].confirms_own_pin());
    // A policy without an alias pins in place.
    let encrypted = abc("  buckets:\n    x: { encryption: { mode: none } }\n");
    assert!(encrypted.pin_confirms_itself("x", "a"));
}

#[test]
fn dropping_an_alias_route_covers_the_bucket_it_hid() {
    let aliased = abc("  buckets:\n    y: { backend: b, alias: logs }\n");
    let rows = abc("").storage_changes(&aliased);
    assert_eq!(tokens(&rows), ["bucket:y"]);
    assert!(rows[0].covers.iter().any(|c| c.contains("'logs' on 'b'")));
    assert!(!rows[0].confirms_own_pin());
    // The alias stays, the backend moves: the old hidden bucket shows again.
    let moved = abc("  buckets:\n    y: { backend: a, alias: logs }\n");
    let covers = &moved.storage_changes(&aliased)[0].covers;
    assert!(
        covers.iter().any(|c| c.contains("'logs' on 'b'")),
        "{covers:?}"
    );
    assert!(
        covers.iter().any(|c| c.contains("'logs' on 'a'")),
        "{covers:?}"
    );
}

/// B1: an unrouted bucket may live on any backend of the old config.
#[test]
fn a_pin_on_a_multi_backend_proxy_gives_a_row_even_to_the_default() {
    let old = abc("");
    let to_default = abc("  buckets:\n    x: { backend: a }\n");
    assert_eq!(tokens(&to_default.storage_changes(&old)), ["bucket:x"]);
    let to_other = abc("  buckets:\n    x: { backend: b }\n");
    assert_eq!(tokens(&to_other.storage_changes(&old)), ["bucket:x"]);
    // One backend: the pin to it changes nothing.
    let one = cfg("  backends:\n    - { name: a, type: filesystem, path: /srv/a }\n");
    let pinned = cfg(
        "  backends:\n    - { name: a, type: filesystem, path: /srv/a }\n  buckets:\n    x: { backend: a }\n",
    );
    assert!(pinned.storage_changes(&one).is_empty());
}

#[test]
fn a_removed_backend_is_a_row_even_unreferenced_and_not_default() {
    let old = abc("");
    let new = cfg(
        "  default_backend: a\n  backends:\n    - { name: a, type: filesystem, path: /srv/a }\n    - { name: c, type: filesystem, path: /srv/c }\n",
    );
    let rows = new.storage_changes(&old);
    assert_eq!(tokens(&rows), ["backend:b"]);
    assert_eq!(rows[0].class, StorageRowClass::Backend);
    // Only the configured buckets and the named-or-not wording: no bucket rows.
    assert_eq!(rows[0].covers, [EVERY_UNROUTED_THERE]);
}

#[test]
fn a_rename_with_the_same_identity_is_one_row() {
    let old = abc("");
    let new = cfg(
        "  default_backend: a\n  backends:\n    - { name: a, type: filesystem, path: /srv/a }\n    - { name: b2, type: filesystem, path: /srv/b }\n    - { name: c, type: filesystem, path: /srv/c }\n",
    );
    let rows = new.storage_changes(&old);
    assert_eq!(tokens(&rows), ["backend:b"]);
    assert!(rows[0].after.contains("renamed to 'b2'"));
    // Gap 1: a rename that moves before a kept non-default backend adds its row.
    let moved = cfg(
        "  default_backend: a\n  backends:\n    - { name: a, type: filesystem, path: /srv/a }\n    - { name: c, type: filesystem, path: /srv/c }\n    - { name: d, type: filesystem, path: /srv/b }\n",
    );
    let old_bd = cfg(
        "  default_backend: a\n  backends:\n    - { name: a, type: filesystem, path: /srv/a }\n    - { name: c, type: filesystem, path: /srv/c }\n    - { name: e, type: filesystem, path: /srv/b }\n",
    );
    assert_eq!(tokens(&moved.storage_changes(&old_bd)), ["backend:e"]);
    let before_c = cfg(
        "  default_backend: a\n  backends:\n    - { name: a, type: filesystem, path: /srv/a }\n    - { name: b, type: filesystem, path: /srv/b }\n    - { name: c, type: filesystem, path: /srv/c }\n",
    );
    assert_eq!(
        tokens(&before_c.storage_changes(&old_bd)),
        ["backend:e", "backend:b"]
    );
}

#[test]
fn location_changes_give_rows_and_spelling_does_not() {
    let fs = |path: &str| {
        cfg(&format!(
            "  backends:\n    - {{ name: d, type: filesystem, path: {path} }}\n"
        ))
    };
    assert_eq!(
        tokens(&fs("/srv/y").storage_changes(&fs("/srv/x"))),
        ["backend:d"]
    );
    // A path is case-sensitive.
    assert_eq!(
        tokens(&fs("/srv/X").storage_changes(&fs("/srv/x"))),
        ["backend:d"]
    );
    let s3 = |ep: &str| {
        cfg(&format!(
            "  backends:\n    - {{ name: d, type: s3, endpoint: \"{ep}\", region: eu, access_key_id: AK, secret_access_key: SK }}\n"
        ))
    };
    assert_eq!(
        tokens(&s3("https://s3.example.test").storage_changes(&fs("/srv/x"))),
        ["backend:d"]
    );
    let base = s3("https://s3.example.test/p");
    assert!(s3("HTTPS://S3.Example.TEST/p/")
        .storage_changes(&base)
        .is_empty());
    assert_eq!(
        tokens(&s3("https://s3.example.test/P").storage_changes(&base)),
        ["backend:d"]
    );
    assert_eq!(
        tokens(&s3("https://other.test/p").storage_changes(&base)),
        ["backend:d"]
    );
}

/// V2: only the place and the access key id are identity.
#[test]
fn only_the_access_key_id_of_the_credentials_is_identity() {
    let s3 = |extra: &str| {
        cfg(&format!(
            "  backends:\n    - {{ name: d, type: s3, endpoint: \"https://s3.example.test\", {extra} }}\n"
        ))
    };
    let base = s3("region: eu, access_key_id: AK, secret_access_key: SK");
    assert_eq!(
        tokens(&s3("region: eu, access_key_id: AK2, secret_access_key: SK").storage_changes(&base)),
        ["backend:d"]
    );
    for same in [
        "region: eu, access_key_id: AK, secret_access_key: SK2",
        "region: us, access_key_id: AK, secret_access_key: SK",
        "region: eu, access_key_id: AK, secret_access_key: SK, force_path_style: false",
        "region: eu, access_key_id: AK, secret_access_key: SK, allow_local: true",
        "region: eu, access_key_id: AK, secret_access_key: SK, encryption: { mode: aes256-gcm-proxy, key: \"abababababababababababababababababababababababababababababababab\" }",
    ] {
        assert!(s3(same).storage_changes(&base).is_empty(), "{same}");
    }
}

#[test]
fn the_default_route_row() {
    let old = abc("");
    let explicit = cfg(
        "  default_backend: c\n  backends:\n    - { name: a, type: filesystem, path: /srv/a }\n    - { name: b, type: filesystem, path: /srv/b }\n    - { name: c, type: filesystem, path: /srv/c }\n",
    );
    assert_eq!(tokens(&explicit.storage_changes(&old)), ["route:default"]);
    let two = |first: &str, second: &str, default: &str| {
        cfg(&format!(
            "{default}  backends:\n    - {{ name: {first}, type: filesystem, path: /srv/{first} }}\n    - {{ name: {second}, type: filesystem, path: /srv/{second} }}\n"
        ))
    };
    // A reorder with no `default_backend` moves the default.
    assert_eq!(
        tokens(&two("b", "a", "").storage_changes(&two("a", "b", ""))),
        ["route:default"]
    );
    // With an explicit one it does not.
    let pinned = "  default_backend: a\n";
    assert!(two("b", "a", pinned)
        .storage_changes(&two("a", "b", pinned))
        .is_empty());
}

/// R3: one delta, one owner.
#[test]
fn a_removal_and_a_re_route_are_two_rows() {
    let old = abc("  buckets:\n    x: { backend: b }\n");
    let new = cfg(
        "  default_backend: a\n  backends:\n    - { name: a, type: filesystem, path: /srv/a }\n    - { name: c, type: filesystem, path: /srv/c }\n  buckets:\n    x: { backend: c }\n",
    );
    let rows = new.storage_changes(&old);
    assert_eq!(tokens(&rows), ["bucket:x", "backend:b"]);
    let only_backend = StorageConfirm::Tokens(vec!["backend:b".into()]);
    assert!(rows.iter().any(|r| !only_backend.confirms(&r.token, "d")));
}

#[test]
fn a_new_name_routed_to_a_non_default_backend_gives_a_row() {
    let old = abc("");
    let new = abc("  buckets:\n    fresh: { backend: b }\n");
    assert_eq!(tokens(&new.storage_changes(&old)), ["bucket:fresh"]);
}

/// Gap 1: an added backend that sorts before a kept non-default one.
#[test]
fn an_added_backend_before_a_kept_one_gives_a_row() {
    let old = cfg(
        "  default_backend: a\n  backends:\n    - { name: a, type: filesystem, path: /srv/a }\n    - { name: m, type: filesystem, path: /srv/m }\n",
    );
    let with = |name: &str| {
        cfg(&format!(
            "  default_backend: a\n  backends:\n    - {{ name: a, type: filesystem, path: /srv/a }}\n    - {{ name: m, type: filesystem, path: /srv/m }}\n    - {{ name: {name}, type: filesystem, path: /srv/{name} }}\n"
        ))
    };
    assert_eq!(tokens(&with("b").storage_changes(&old)), ["backend:b"]);
    assert!(with("z").storage_changes(&old).is_empty());
    // One backend before: nothing to shadow.
    let one = cfg(
        "  default_backend: a\n  backends:\n    - { name: a, type: filesystem, path: /srv/a }\n",
    );
    let added = cfg(
        "  default_backend: a\n  backends:\n    - { name: a, type: filesystem, path: /srv/a }\n    - { name: b, type: filesystem, path: /srv/b }\n",
    );
    assert!(added.storage_changes(&one).is_empty());
}

#[test]
fn the_digest_binds_versions_and_every_row_field() {
    let old = abc("  buckets:\n    x: { backend: b }\n");
    let new = abc("  buckets:\n    x: { backend: c }\n");
    let rows = new.storage_changes(&old);
    let d = storage_digest("v1", "v2", &rows);
    assert_eq!(d.len(), 32);
    assert_eq!(d, storage_digest("v1", "v2", &rows));
    assert_ne!(d, storage_digest("v0", "v2", &rows));
    assert_ne!(d, storage_digest("v1", "v3", &rows));
    let mutate: [fn(&mut StorageRow); 5] = [
        |r| r.before.push('!'),
        |r| r.after.push('!'),
        |r| r.covers.push("bucket 'y'".into()),
        |r| r.covers[0].push('!'),
        |r| r.token.push('y'),
    ];
    for m in mutate {
        let mut other = rows.clone();
        m(&mut other[0]);
        assert_ne!(d, storage_digest("v1", "v2", &other));
    }
    // The confirmed flag is the request's, not the change's.
    let mut ticked = rows.clone();
    ticked[0].confirmed = true;
    assert_eq!(d, storage_digest("v1", "v2", &ticked));
}

#[test]
fn the_header_holds_tokens_or_one_all_digest() {
    assert_eq!(
        StorageConfirm::parse(vec!["bucket:x".into(), "backend:b".into()]),
        Ok(StorageConfirm::Tokens(vec![
            "bucket:x".into(),
            "backend:b".into()
        ]))
    );
    assert_eq!(
        StorageConfirm::parse(vec!["all@abc".into()]),
        Ok(StorageConfirm::All("abc".into()))
    );
    assert!(StorageConfirm::parse(vec!["all@abc".into(), "bucket:x".into()]).is_err());
    assert!(StorageConfirm::parse(vec!["all@a".into(), "all@b".into()]).is_err());
    // Two header lines with one digest are one confirmation.
    assert_eq!(
        StorageConfirm::parse(vec!["all@abc".into(), "all@abc".into()]),
        Ok(StorageConfirm::All("abc".into()))
    );
    let all = StorageConfirm::All("abc".into());
    assert!(all.confirms("bucket:x", "abc"));
    assert!(!all.confirms("bucket:x", "abd"));
}

#[test]
fn a_decoded_header_token_confirms_the_encoded_row_token() {
    // The header values arrive decoded (confirmed_subjects); rows carry the encoded token.
    let row_token = encode_token("backend:my disk,2");
    let confirm = StorageConfirm::parse(vec!["backend:my disk,2".to_string()]).unwrap();
    assert!(confirm.confirms(&row_token, "d"));
    assert!(!confirm.confirms(&encode_token("backend:my disk"), "d"));
}

#[test]
fn tokens_round_trip_and_split_safely() {
    for raw in [
        "bucket:x",
        "backend:my disk,2",
        "backend:ü%",
        "route:default",
    ] {
        let t = encode_token(raw);
        assert!(!t.contains(',') && !t.contains(' '), "{t}");
        assert_eq!(decode_token(&t), raw);
    }
    assert_eq!(encode_token("backend:a b"), "backend:a%20b");
    // A malformed escape stays as written.
    assert_eq!(decode_token("a%zz%4"), "a%zz%4");
}

#[test]
fn transient_routes_are_skipped() {
    let old = abc("  buckets:\n    x: { backend: b }\n");
    let mut new = old.clone();
    new.buckets.insert(
        format!("{}x", crate::maintenance::migrate::TRANSIENT_PREFIX),
        crate::bucket_policy::BucketPolicyConfig {
            backend: Some("c".into()),
            ..Default::default()
        },
    );
    assert!(new.storage_changes(&old).is_empty());
}

#[test]
fn a_removed_backend_with_keys_says_to_keep_them() {
    let key = "ab".repeat(32);
    let old = cfg(&format!(
        "  default_backend: a\n  backends:\n    - {{ name: a, type: filesystem, path: /srv/a }}\n    - {{ name: enc, type: filesystem, path: /srv/e, encryption: {{ mode: aes256-gcm-proxy, key: \"{key}\" }} }}\n"
    ));
    let new = cfg(
        "  default_backend: a\n  backends:\n    - { name: a, type: filesystem, path: /srv/a }\n",
    );
    let rows = new.storage_changes(&old);
    assert_eq!(tokens(&rows), ["backend:enc"]);
    assert!(rows[0].message().contains("keep a copy"));
}

#[test]
fn a_downgrade_of_a_moved_bucket_is_not_called_kept() {
    let old = abc("  buckets:\n    x: { backend: b }\n");
    let new = abc("  buckets:\n    x: { backend: c }\n");
    let rows = new.storage_changes(&old);
    let mut d = vec![EncryptionDowngrade {
        subject: "x".into(),
        token: "x".into(),
        served_elsewhere: false,
        kind: DowngradeKind::Bucket,
        name: Some("x".into()),
        before: "aes256-gcm-proxy".into(),
    }];
    mark_served_elsewhere(&mut d, &rows);
    assert!(d[0].served_elsewhere);
    assert!(!d[0].message().contains("keep their encryption"));
    assert_eq!(buckets_in_rows(&rows), ["x"]);
}
