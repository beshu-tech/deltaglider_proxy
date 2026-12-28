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
fn a_public_bucket_that_moves_says_that_keyless_requests_read_the_new_place() {
    let old = abc("  buckets:\n    x: { backend: b, public: true }\n    y: { backend: b }\n");
    let new = abc("  buckets:\n    x: { backend: c, public: true }\n    y: { backend: c }\n");
    let rows = new.storage_changes(&old);
    let row = |t: &str| rows.iter().find(|r| r.token == t).unwrap();
    assert_eq!(row("bucket:x").public_buckets, ["x"]);
    assert!(row("bucket:x")
        .message()
        .contains("bucket 'x' has a public prefix, so requests with no key then read the objects at the new place"));
    assert!(row("bucket:y").public_buckets.is_empty());
    assert!(!row("bucket:y").message().contains("no key"));
    let private = abc("  buckets:\n    x: { backend: c }\n    y: { backend: c }\n");
    assert_ne!(
        storage_digest("1", "2", &new.storage_changes(&old)),
        storage_digest("1", "2", &private.storage_changes(&old)),
        "the digest binds what the row says about public buckets"
    );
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
    assert!(rows[0].message().contains("Keep a copy"));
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

// --- The keys that read a storage are part of its home (encpin) ---

const K1: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const K2: &str = "2222222222222222222222222222222222222222222222222222222222222222";

fn aes(key: &str, id: &str) -> String {
    format!("{{ mode: aes256-gcm-proxy, key: \"{key}\", key_id: {id} }}")
}

/// Backend `enc` (key K1, id k1) and the listed others, all on ONE path; `extra` = more storage lines.
fn one_place(others: &[(&str, &str)], extra: &str) -> Config {
    let mut lines = format!(
        "  default_backend: enc\n  backends:\n    - {{ name: enc, type: filesystem, path: /srv/p, encryption: {} }}\n",
        aes(K1, "k1")
    );
    for (name, enc) in others {
        let enc = if enc.is_empty() {
            String::new()
        } else {
            format!(", encryption: {enc}")
        };
        lines.push_str(&format!(
            "    - {{ name: {name}, type: filesystem, path: /srv/p{enc} }}\n"
        ));
    }
    cfg(&format!("{lines}{extra}"))
}

#[test]
fn a_pin_to_a_plain_backend_at_the_same_place_is_a_row() {
    let old = one_place(&[("plain", "")], "  buckets:\n    x: { backend: enc }\n");
    let new = one_place(&[("plain", "")], "  buckets:\n    x: { backend: plain }\n");
    let rows = new.storage_changes(&old);
    assert_eq!(tokens(&rows), ["bucket:x"]);
    let r = &rows[0];
    assert_eq!(r.unreadable_key_ids, ["k1"]);
    assert!(r.same_storage);
    assert!(
        !r.confirms_own_pin(),
        "a row with lost keys is never self-confirmed"
    );
    let m = r.message();
    assert!(
        m.contains("no key for key id 'k1'") && m.contains("legacy_key"),
        "{m}"
    );
    assert!(!m.contains("migrate job"), "{m}");
    // The way back loses nothing: no row.
    assert!(old.storage_changes(&new).is_empty());
}

#[test]
fn a_pin_that_keeps_the_key_as_the_buckets_legacy_key_is_no_row() {
    let old = one_place(&[("plain", "")], "  buckets:\n    x: { backend: enc }\n");
    let new = one_place(
        &[("plain", "")],
        &format!(
            "  buckets:\n    x: {{ backend: plain, encryption: {{ mode: none, legacy_key: \"{K1}\", legacy_key_id: k1 }} }}\n"
        ),
    );
    assert!(new.storage_changes(&old).is_empty());
    // The same key under the backend of the new pin: no row either.
    let keyed = one_place(
        &[("plain", &aes(K1, "other-id"))],
        "  buckets:\n    x: { backend: plain }\n",
    );
    assert!(keyed.storage_changes(&old).is_empty());
    // Another key under the same id is a loss.
    let swapped = one_place(
        &[("plain", &aes(K2, "k1"))],
        "  buckets:\n    x: { backend: plain }\n",
    );
    assert_eq!(swapped.storage_changes(&old)[0].unreadable_key_ids, ["k1"]);
}

#[test]
fn a_one_backend_config_knows_the_home_of_an_unrouted_bucket() {
    // B1: one backend, `x` has no route; a plain backend at the same place joins and takes the pin.
    let old = cfg(&format!(
        "  backends:\n    - {{ name: enc, type: filesystem, path: /srv/p, encryption: {} }}\n  buckets:\n    x: {{ public: false }}\n",
        aes(K1, "k1")
    ));
    let new = one_place(&[("plain", "")], "  buckets:\n    x: { backend: plain }\n");
    let rows = new.storage_changes(&old);
    let x = rows
        .iter()
        .find(|r| r.token == "bucket:x")
        .expect("bucket row");
    assert_eq!(x.unreadable_key_ids, ["k1"]);
    assert!(!x.confirms_own_pin());
    // No policy at all for `x` in the old config: the same row.
    let bare = cfg(&format!(
        "  backends:\n    - {{ name: enc, type: filesystem, path: /srv/p, encryption: {} }}\n",
        aes(K1, "k1")
    ));
    let rows = new.storage_changes(&bare);
    assert_eq!(
        rows.iter()
            .find(|r| r.token == "bucket:x")
            .unwrap()
            .unreadable_key_ids,
        ["k1"]
    );
}

#[test]
fn an_unrouted_bucket_of_a_multi_backend_config_keeps_the_b1_row_without_ids() {
    let old = one_place(&[("plain", "")], "");
    let new = one_place(&[("plain", "")], "  buckets:\n    x: { backend: plain }\n");
    let rows = new.storage_changes(&old);
    assert_eq!(tokens(&rows), ["bucket:x"]);
    assert!(rows[0].unreadable_key_ids.is_empty());
    assert!(
        rows[0].confirms_own_pin(),
        "create and pin-to-holder still confirm themselves"
    );
}

#[test]
fn the_key_of_an_alias_on_the_same_storage_reads_the_real_bucket() {
    // B2 A: `v` aliases real bucket `r` on `enc` with its own key; `r` reads `v`'s objects.
    let base = |r_backend: &str| {
        one_place(
            &[("plain", "")],
            &format!(
                "  buckets:\n    v: {{ backend: enc, alias: r, encryption: {} }}\n    r: {{ backend: {r_backend} }}\n",
                aes(K2, "kv")
            ),
        )
    };
    let rows = base("plain").storage_changes(&base("enc"));
    let r = rows
        .iter()
        .find(|r| r.token == "bucket:r")
        .expect("row for r");
    assert_eq!(r.unreadable_key_ids, ["k1", "kv"]);
}

#[test]
fn an_alias_reads_with_the_key_of_the_bucket_it_names() {
    // B2 B: `r` holds the key; `v` moves from enc/alias r to plain/alias r.
    let base = |v_backend: &str| {
        one_place(
            &[("plain", "")],
            &format!(
                "  buckets:\n    r: {{ backend: enc, encryption: {} }}\n    v: {{ backend: {v_backend}, alias: r }}\n",
                aes(K2, "kr")
            ),
        )
    };
    let rows = base("plain").storage_changes(&base("enc"));
    let v = rows
        .iter()
        .find(|r| r.token == "bucket:v")
        .expect("row for v");
    assert_eq!(v.unreadable_key_ids, ["k1", "kr"]);
}

#[test]
fn a_move_to_another_place_also_names_the_lost_keys() {
    let old = cfg(&format!(
        "  default_backend: enc\n  backends:\n    - {{ name: enc, type: filesystem, path: /srv/p, encryption: {} }}\n    - {{ name: far, type: filesystem, path: /srv/q }}\n  buckets:\n    x: {{ backend: enc }}\n",
        aes(K1, "k1")
    ));
    let mut new = old.clone();
    new.buckets.get_mut("x").unwrap().backend = Some("far".into());
    let r = &new.storage_changes(&old)[0];
    assert_eq!(r.unreadable_key_ids, ["k1"]);
    assert!(!r.same_storage);
    assert!(r.message().contains("migrate job") && r.message().contains("no key for key id 'k1'"));
}

#[test]
fn a_default_change_to_the_same_place_without_the_key_is_a_row() {
    let old = one_place(&[("plain", "")], "");
    let mut new = old.clone();
    new.default_backend = Some("plain".into());
    let rows = new.storage_changes(&old);
    let d = rows
        .iter()
        .find(|r| r.class == StorageRowClass::DefaultRoute)
        .expect("default row");
    assert!(d.same_storage);
    assert_eq!(d.unreadable_key_ids, ["k1"]);
    assert!(d.message().contains("Both point to the same place"));
    // A same-place default that holds the key: no row.
    let keyed = one_place(&[("plain", &aes(K1, "k1"))], "");
    let mut moved = keyed.clone();
    moved.default_backend = Some("plain".into());
    assert!(moved.storage_changes(&keyed).is_empty());
}

#[test]
fn a_rename_pairs_with_the_backend_that_keeps_the_keys() {
    let old = one_place(&[], "");
    // Two same-place candidates; only `z-enc` keeps K1. List order must not matter.
    for order in [
        [("a-plain", String::new()), ("z-enc", aes(K1, "k1"))],
        [("z-enc", aes(K1, "k1")), ("a-plain", String::new())],
    ] {
        let mut new = cfg(&format!(
            "  default_backend: {}\n  backends:\n    - {{ name: {}, type: filesystem, path: /srv/p{} }}\n    - {{ name: {}, type: filesystem, path: /srv/p{} }}\n",
            "z-enc",
            order[0].0,
            if order[0].1.is_empty() { String::new() } else { format!(", encryption: {}", order[0].1) },
            order[1].0,
            if order[1].1.is_empty() { String::new() } else { format!(", encryption: {}", order[1].1) },
        ));
        new.default_backend = Some("z-enc".into());
        let rows = new.storage_changes(&old);
        let enc = rows
            .iter()
            .find(|r| r.token == "backend:enc")
            .expect("rename row");
        assert_eq!(enc.after, "is renamed to 'z-enc'", "{order:?}");
        assert!(enc.unreadable_key_ids.is_empty());
    }
}

#[test]
fn a_rename_that_drops_the_keys_names_them() {
    let old = one_place(&[], "");
    let new = cfg("  backends:\n    - { name: plain, type: filesystem, path: /srv/p }\n");
    let rows = new.storage_changes(&old);
    let enc = rows.iter().find(|r| r.token == "backend:enc").unwrap();
    assert_eq!(enc.after, "is renamed to 'plain'");
    assert_eq!(enc.unreadable_key_ids, ["k1"]);
    assert!(enc.message().contains("Key id 'k1' leaves this backend"));
}

#[test]
fn a_removed_backend_names_its_keys() {
    let mut old = one_place(&[("plain", "")], "");
    old.default_backend = Some("plain".into());
    let new = cfg("  backends:\n    - { name: plain, type: filesystem, path: /srv/p }\n");
    let rows = new.storage_changes(&old);
    let enc = rows.iter().find(|r| r.token == "backend:enc").unwrap();
    assert_eq!(enc.after, "is removed");
    assert_eq!(enc.unreadable_key_ids, ["k1"]);
}

#[test]
fn a_key_change_on_a_kept_backend_is_left_to_the_key_gates() {
    let old = one_place(&[], "  buckets:\n    x: { backend: enc }\n");
    let mut new = old.clone();
    new.backends[0].encryption = serde_yaml::from_str(&format!(
        "{{ mode: aes256-gcm-proxy, key: \"{K2}\", key_id: k2 }}"
    ))
    .unwrap();
    assert!(new.storage_changes(&old).is_empty());
    assert!(!new.dropped_backend_keys(&old, &[]).is_empty());
}

#[test]
fn the_digest_covers_the_lost_key_ids() {
    let old = one_place(&[("plain", "")], "  buckets:\n    x: { backend: enc }\n");
    let new = one_place(&[("plain", "")], "  buckets:\n    x: { backend: plain }\n");
    let rows = new.storage_changes(&old);
    let d = storage_digest("o", "n", &rows);
    let mut other = rows.clone();
    other[0].unreadable_key_ids.push("k9".into());
    assert_ne!(d, storage_digest("o", "n", &other));
    let mut moved = rows.clone();
    moved[0].same_storage = false;
    assert_ne!(d, storage_digest("o", "n", &moved));
}

#[test]
fn lost_key_ids_are_sorted_and_deduped() {
    let old: Prints = vec![
        ("p2".into(), "b".into()),
        ("p1".into(), "a".into()),
        ("p1".into(), "a".into()),
        ("p3".into(), "kept".into()),
    ];
    let new: Prints = vec![("p3".into(), "renamed-id".into())];
    assert_eq!(lost_ids(&old, &new), ["a", "b"]);
}

#[test]
fn the_apply_note_of_a_bucket_in_a_row_never_says_readable() {
    let old = one_place(&[("plain", "")], "  buckets:\n    x: { backend: enc }\n");
    let new = one_place(&[("plain", "")], "  buckets:\n    x: { backend: plain }\n");
    let moved = buckets_in_rows(&new.storage_changes(&old));
    let notes = new.bucket_encryption_notes(&old, &[], &moved);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(!notes[0].contains("stay readable"), "{notes:?}");
    let mut downgrades = new.unconfirmed_encryption_downgrades(&old, Some(&[]));
    mark_served_elsewhere(&mut downgrades, &new.storage_changes(&old));
    let x = downgrades
        .iter()
        .find(|d| d.name.as_deref() == Some("x"))
        .expect("downgrade of x");
    assert!(x.served_elsewhere);
    assert!(
        !x.message().contains("keep their encryption"),
        "{}",
        x.message()
    );
    assert!(
        x.message().contains("may not be readable"),
        "{}",
        x.message()
    );
    assert!(notes[0].contains("may not be readable"), "{notes:?}");
}

#[test]
fn the_own_block_of_a_bucket_is_left_to_the_key_gate() {
    // The key gate judges a bucket's own keys (it knows which buckets are absent).
    let old = one_place(
        &[("plain", "")],
        &format!(
            "  buckets:\n    x: {{ backend: plain, encryption: {} }}\n",
            aes(K2, "kx")
        ),
    );
    let new = one_place(&[("plain", "")], "");
    assert!(new.storage_changes(&old).is_empty());
    assert!(!new.dropped_bucket_keys(&old, &[], &[]).is_empty());
    assert!(new
        .dropped_bucket_keys(&old, &[], &["x".to_string()])
        .is_empty());
}

#[test]
fn two_renames_at_one_place_pair_by_keys_in_any_order() {
    let line = |name: &str, enc: &str| {
        let enc = if enc.is_empty() {
            String::new()
        } else {
            format!(", encryption: {enc}")
        };
        format!("    - {{ name: {name}, type: filesystem, path: /srv/p{enc} }}\n")
    };
    let build = |lines: [String; 2]| {
        cfg(&format!(
            "  default_backend: a\n  backends:\n    - {{ name: a, type: filesystem, path: /srv/a }}\n{}{}",
            lines[0], lines[1]
        ))
    };
    let (e_plain, e_key) = (line("e1", ""), line("e2", &aes(K1, "k1")));
    let (n_plain, n_key) = (line("n-plain", ""), line("n-key", &aes(K1, "k1")));
    for old in [
        build([e_plain.clone(), e_key.clone()]),
        build([e_key.clone(), e_plain.clone()]),
    ] {
        for new in [
            build([n_key.clone(), n_plain.clone()]),
            build([n_plain.clone(), n_key.clone()]),
        ] {
            let rows = new.storage_changes(&old);
            let row = |t: &str| rows.iter().find(|r| r.token == t).unwrap();
            assert_eq!(row("backend:e2").after, "is renamed to 'n-key'");
            assert!(row("backend:e2").unreadable_key_ids.is_empty());
            assert_eq!(row("backend:e1").after, "is renamed to 'n-plain'");
        }
    }
}

#[test]
fn the_key_gate_refuses_a_same_place_pin_that_drops_the_own_key() {
    let old = one_place(
        &[("plain", "")],
        &format!(
            "  buckets:\n    x: {{ backend: enc, encryption: {} }}\n",
            aes(K2, "kx")
        ),
    );
    let new = one_place(&[("plain", "")], "  buckets:\n    x: { backend: plain }\n");
    let refused = new.dropped_bucket_keys(&old, &[], &[]);
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(
        refused[0].contains("'kx'") && refused[0].contains("writes with"),
        "{refused:?}"
    );
    // Not confirmable: the key-removal header does not lift it.
    assert_eq!(
        new.dropped_bucket_keys(&old, &["kx".to_string()], &[])
            .len(),
        1
    );
    // The row still names the backend key that the pin leaves behind.
    let rows = new.storage_changes(&old);
    assert_eq!(rows[0].unreadable_key_ids, ["k1"]);
}

// F6: the key gate judges an unfixed bucket by the backend that serves its stored objects.

/// Old: backend `enc` alone (no key) at /srv/p; bucket `x` with its own key K1 (id k1).
fn enc_alone_x_keyed() -> Config {
    cfg(&format!(
        "  backends:\n    - {{ name: enc, type: filesystem, path: /srv/p }}\n  buckets:\n    x: {{ encryption: {} }}\n",
        aes(K1, "k1")
    ))
}

/// A config of filesystem backends `(name, path, encryption)`, default `default`; `extra` = more lines.
fn fs(default: &str, backends: &[(&str, &str, &str)], extra: &str) -> Config {
    let mut lines = format!("  default_backend: {default}\n  backends:\n");
    for (name, path, enc) in backends {
        let enc = if enc.is_empty() {
            String::new()
        } else {
            format!(", encryption: {enc}")
        };
        lines.push_str(&format!(
            "    - {{ name: {name}, type: filesystem, path: {path}{enc} }}\n"
        ));
    }
    cfg(&format!("{lines}{extra}"))
}

#[test]
fn a_new_keyed_default_does_not_read_a_bucket_served_from_its_old_backend() {
    let old = enc_alone_x_keyed();
    let k1 = aes(K1, "k1");
    let new = fs("d", &[("enc", "/srv/p", ""), ("d", "/srv/q", &k1)], "");
    let refused = new.dropped_bucket_keys(&old, &[], &[]);
    assert_eq!(refused.len(), 1, "{refused:?}");
    let m = &refused[0];
    assert!(
        m.contains("'k1'")
            && m.contains("'enc'")
            && m.contains("X-DGP-Confirm-Key-Removal: k1")
            && m.contains("--confirm-storage-change"),
        "{m}"
    );
    // Confirmable: the bucket's block is gone, not rotated.
    assert!(new
        .dropped_bucket_keys(&old, &["k1".to_string()], &[])
        .is_empty());
    // The key on the backend that serves the bucket: no refusal.
    let kept = fs("d", &[("enc", "/srv/p", &k1), ("d", "/srv/q", &k1)], "");
    assert!(kept.dropped_bucket_keys(&old, &[], &[]).is_empty());
}

#[test]
fn a_dropped_route_is_judged_at_the_backend_that_still_serves_the_bucket() {
    let k1 = aes(K1, "k1");
    let old = fs(
        "enc",
        &[("enc", "/srv/p", ""), ("d", "/srv/q", "")],
        &format!("  buckets:\n    x: {{ backend: enc, encryption: {k1} }}\n"),
    );
    let new = fs("d", &[("enc", "/srv/p", ""), ("d", "/srv/q", &k1)], "");
    let refused = new.dropped_bucket_keys(&old, &[], &[]);
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(refused[0].contains("'enc'"), "{refused:?}");
}

#[test]
fn a_removed_anchor_backend_refuses_until_the_key_is_confirmed() {
    let old = enc_alone_x_keyed();
    let k1 = aes(K1, "k1");
    let new = fs("d", &[("d", "/srv/q", &k1), ("e", "/srv/r", "")], "");
    let refused = new.dropped_bucket_keys(&old, &[], &[]);
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(
        refused[0].contains("no backend at the same place"),
        "{refused:?}"
    );
    assert!(new
        .dropped_bucket_keys(&old, &["k1".to_string()], &[])
        .is_empty());
}

#[test]
fn a_renamed_anchor_at_the_same_location_keeps_serving_the_bucket() {
    let old = enc_alone_x_keyed();
    let k1 = aes(K1, "k1");
    // `enc2` replaces `enc` at /srv/p and holds K1; the new default does not.
    let new = fs("d", &[("enc2", "/srv/p", &k1), ("d", "/srv/q", "")], "");
    assert!(
        new.dropped_bucket_keys(&old, &[], &[]).is_empty(),
        "{:?}",
        new.dropped_bucket_keys(&old, &[], &[])
    );
}

#[test]
fn a_same_endpoint_with_another_access_key_is_no_anchor() {
    let s3 = |name: &str, key: &str, enc: &str| {
        let enc = if enc.is_empty() {
            String::new()
        } else {
            format!(", encryption: {enc}")
        };
        format!("    - {{ name: {name}, type: s3, endpoint: \"https://s3.example.test\", region: eu, access_key_id: {key}, secret_access_key: SK{enc} }}\n")
    };
    let k1 = aes(K1, "k1");
    let old = cfg(&format!(
        "  backends:\n{}  buckets:\n    x: {{ encryption: {k1} }}\n",
        s3("enc", "AKA", "")
    ));
    let other_tenant = cfg(&format!(
        "  default_backend: t\n  backends:\n{}    - {{ name: f, type: filesystem, path: /srv/f }}\n",
        s3("t", "AKB", &k1)
    ));
    assert_eq!(
        other_tenant.dropped_bucket_keys(&old, &[], &[]).len(),
        1,
        "another access key id is another bucket namespace"
    );
    let same_tenant = cfg(&format!(
        "  default_backend: t\n  backends:\n{}    - {{ name: f, type: filesystem, path: /srv/f }}\n",
        s3("t", "AKA", &k1)
    ));
    assert!(same_tenant.dropped_bucket_keys(&old, &[], &[]).is_empty());
}

#[test]
fn an_anchor_whose_real_bucket_an_alias_owns_serves_nothing_under_the_name() {
    let old = enc_alone_x_keyed();
    let k1 = aes(K1, "k1");
    // `y` owns the real bucket `x` on `enc`: the router never serves `x` from there.
    let new = fs(
        "d",
        &[("enc", "/srv/p", &k1), ("d", "/srv/q", &k1)],
        "  buckets:\n    y: { backend: enc, alias: x }\n",
    );
    assert_eq!(
        new.dropped_bucket_keys(&old, &[], &[]).len(),
        1,
        "{:?}",
        new.dropped_bucket_keys(&old, &[], &[])
    );
}

#[test]
fn a_new_default_in_a_one_backend_config_adds_only_the_default_row() {
    let old = cfg(
        "  backends:\n    - { name: enc, type: filesystem, path: /srv/p }\n  buckets:\n    x: { public: false }\n    y: { public: false }\n",
    );
    let new = fs(
        "d",
        &[("enc", "/srv/p", ""), ("d", "/srv/q", "")],
        "  buckets:\n    x: { public: false }\n    y: { public: false }\n",
    );
    assert_eq!(tokens(&new.storage_changes(&old)), ["route:default"]);
}

#[test]
fn a_dropped_route_row_reads_the_keys_of_the_backend_that_serves_the_bucket() {
    let k1 = aes(K1, "k1");
    let old = fs(
        "d",
        &[("enc", "/srv/p", &k1), ("d", "/srv/q", "")],
        "  buckets:\n    x: { backend: enc }\n",
    );
    let new = fs("d", &[("enc", "/srv/p", &k1), ("d", "/srv/q", "")], "");
    let rows = new.storage_changes(&old);
    let x = rows.iter().find(|r| r.token == "bucket:x").expect("row");
    assert!(
        x.unreadable_key_ids.is_empty(),
        "{:?}",
        x.unreadable_key_ids
    );
}

#[test]
fn the_downgrade_gate_judges_an_unpinned_bucket_by_the_backend_that_serves_it() {
    let old = enc_alone_x_keyed();
    let k1 = aes(K1, "k1");
    // The new default encrypts; `enc`, which still serves `x`, does not: new writes to `x` are plaintext.
    let new = fs(
        "d",
        &[("enc", "/srv/p", ""), ("d", "/srv/q", &k1)],
        "  buckets:\n    x: { public: false }\n",
    );
    let downgrades = new.unconfirmed_encryption_downgrades(&old, Some(&[]));
    assert!(
        downgrades.iter().any(|d| d.subject == "x"),
        "{downgrades:?}"
    );
}

// The router serves from the FIRST backend of its round that finds the bucket: any backend at the old place.

#[test]
fn a_same_place_default_without_the_key_serves_the_bucket() {
    let old = enc_alone_x_keyed();
    let k1 = aes(K1, "k1");
    let new = fs(
        "plain",
        &[("enc", "/srv/p", &k1), ("plain", "/srv/p", "")],
        "",
    );
    assert_eq!(
        new.serving_backend_after(&old, "x").as_deref(),
        Some("plain")
    );
    let refused = new.dropped_bucket_keys(&old, &[], &[]);
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(
        refused[0].contains("served from backend 'plain'"),
        "{}",
        refused[0]
    );
}

#[test]
fn a_same_place_backend_earlier_in_byte_order_serves_the_bucket() {
    let old = enc_alone_x_keyed();
    let k1 = aes(K1, "k1");
    let new = fs(
        "d",
        &[
            ("enc", "/srv/p", &k1),
            ("aaa", "/srv/p", ""),
            ("d", "/srv/q", &k1),
        ],
        "",
    );
    assert_eq!(new.serving_backend_after(&old, "x").as_deref(), Some("aaa"));
    let refused = new.dropped_bucket_keys(&old, &[], &[]);
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(
        refused[0].contains("served from backend 'aaa'"),
        "{}",
        refused[0]
    );
}

#[test]
fn a_dropped_pin_with_a_same_place_default_is_judged_at_that_default() {
    let k1 = aes(K1, "k1");
    let old = fs(
        "enc",
        &[("enc", "/srv/p", ""), ("d", "/srv/q", "")],
        &format!("  buckets:\n    x: {{ backend: enc, encryption: {k1} }}\n"),
    );
    let new = fs(
        "plain",
        &[
            ("enc", "/srv/p", &k1),
            ("plain", "/srv/p", ""),
            ("d", "/srv/q", ""),
        ],
        "",
    );
    assert_eq!(
        new.serving_backend_after(&old, "x").as_deref(),
        Some("plain")
    );
    let refused = new.dropped_bucket_keys(&old, &[], &[]);
    assert_eq!(refused.len(), 1, "{refused:?}");
}

/// An S3 backend line at one endpoint, signed by `key`, with optional encryption.
fn s3_at(name: &str, key: &str, enc: &str) -> String {
    let enc = if enc.is_empty() {
        String::new()
    } else {
        format!(", encryption: {enc}")
    };
    format!("    - {{ name: {name}, type: s3, endpoint: \"https://s3.example.test\", region: eu, access_key_id: {key}, secret_access_key: SK{enc} }}\n")
}

#[test]
fn a_same_endpoint_backend_with_another_key_earlier_in_the_round_refuses() {
    let k1 = aes(K1, "k1");
    let old = cfg(&format!(
        "  backends:\n{}  buckets:\n    x: {{ encryption: {k1} }}\n",
        s3_at("enc", "AKA", "")
    ));
    // Another key of the same account may see bucket x: the router can stop at `aaa`.
    let new = cfg(&format!(
        "  default_backend: aaa\n  backends:\n{}{}",
        s3_at("aaa", "AKB", ""),
        s3_at("enc", "AKA", &k1)
    ));
    assert_eq!(new.serving_backend_after(&old, "x"), None);
    let refused = new.dropped_bucket_keys(&old, &[], &[]);
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(
        refused[0].contains("no backend at the same place serves its objects"),
        "{}",
        refused[0]
    );
    assert!(new
        .dropped_bucket_keys(&old, &["k1".to_string()], &[])
        .is_empty());
}

#[test]
fn a_same_endpoint_backend_with_the_same_key_earlier_in_the_round_serves() {
    let k1 = aes(K1, "k1");
    let old = cfg(&format!(
        "  backends:\n{}  buckets:\n    x: {{ encryption: {k1} }}\n",
        s3_at("enc", "AKA", "")
    ));
    let new = cfg(&format!(
        "  default_backend: aaa\n  backends:\n{}{}",
        s3_at("aaa", "AKA", &k1),
        s3_at("enc", "AKA", "")
    ));
    assert_eq!(new.serving_backend_after(&old, "x").as_deref(), Some("aaa"));
    assert!(new.dropped_bucket_keys(&old, &[], &[]).is_empty());
}

#[test]
fn a_same_place_default_that_an_alias_skips_leaves_the_old_backend_serving() {
    let old = enc_alone_x_keyed();
    let k1 = aes(K1, "k1");
    let new = fs(
        "plain",
        &[("enc", "/srv/p", &k1), ("plain", "/srv/p", "")],
        "  buckets:\n    y: { backend: plain, alias: x }\n",
    );
    assert_eq!(new.serving_backend_after(&old, "x").as_deref(), Some("enc"));
    assert!(new.dropped_bucket_keys(&old, &[], &[]).is_empty());
}
