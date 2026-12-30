// SPDX-License-Identifier: BUSL-1.1

//! Per-bucket encryption (issue #116, P1): the config rules.

use crate::config::*;

const KA: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const KB: &str = "2222222222222222222222222222222222222222222222222222222222222222";

/// Two named backends; `db-archive` on `local-disk` has its own key.
fn named(db_archive: &str) -> String {
    format!(
        r#"
storage:
  backends:
    - name: hetzner-fsn1
      type: filesystem
      path: /tmp/dgp-bucket-enc-a
    - name: local-disk
      type: filesystem
      path: /tmp/dgp-bucket-enc-b
      encryption:
        mode: aes256-gcm-proxy
        key: "{KA}"
        key_id: local-2026
  buckets:
    releases: {{ backend: hetzner-fsn1 }}
    db-archive: {db_archive}
"#
    )
}

fn fatal(yaml: &str) -> Vec<String> {
    Config::from_yaml_str(yaml).unwrap().check_fatal()
}

#[test]
fn a_bucket_override_is_the_buckets_encryption() {
    let cfg = Config::from_yaml_str(&named(&format!(
        "{{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: db-archive-2026 }} }}"
    )))
    .unwrap();
    assert!(cfg.check_fatal().is_empty(), "{:?}", cfg.check_fatal());
    let e = cfg.fixed_encryption("db-archive").unwrap();
    assert!(e.from_bucket);
    assert_eq!(e.backend, "local-disk");
    assert_eq!(e.config.primary_key(), Some(KB));
    // Another bucket on the same backend inherits the backend's key.
    let mut cfg2 = cfg.clone();
    cfg2.buckets.insert(
        "downloads".into(),
        crate::bucket_policy::BucketPolicyConfig {
            backend: Some("local-disk".into()),
            ..Default::default()
        },
    );
    let e = cfg2.fixed_encryption("downloads").unwrap();
    assert!(!e.from_bucket);
    assert_eq!(e.config.primary_key(), Some(KA));
    // The override round-trips through the canonical (persist) YAML.
    let text = cfg.to_canonical_yaml_for_persist_with(&|_| None).unwrap();
    let back = Config::from_yaml_str(&text).unwrap();
    assert_eq!(back.buckets["db-archive"], cfg.buckets["db-archive"]);
}

#[test]
fn a_bucket_override_needs_an_explicit_key_id() {
    let errs = fatal(&named(&format!(
        "{{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\" }} }}"
    )));
    assert!(
        errs.iter()
            .any(|e| e.contains("bucket 'db-archive'") && e.contains("key_id is required")),
        "{errs:?}"
    );
    // The legacy key needs its id too.
    let errs = fatal(&named(&format!(
        "{{ backend: local-disk, encryption: {{ mode: none, legacy_key: \"{KB}\" }} }}"
    )));
    assert!(errs.iter().any(|e| e.contains("legacy_key_id")), "{errs:?}");
}

/// Two named backends, one of them S3, with `db-archive` on `s3-bucket`.
fn on_s3(db_archive: &str, backend_enc: &str) -> String {
    format!(
        r#"
storage:
  backends:
    - name: hetzner-fsn1
      type: filesystem
      path: /tmp/dgp-bucket-enc-a
    - name: aws-dr
      type: s3
      endpoint: http://127.0.0.1:9
      access_key_id: k
      secret_access_key: s
      region: us-east-1
{backend_enc}
  buckets:
    db-archive: {db_archive}
"#
    )
}

/// Issue #116 P3: a bucket on an S3 backend takes native SSE; on a
/// filesystem backend it is refused (the bytes would be stored as they are).
#[test]
fn native_sse_on_a_bucket_needs_an_s3_backend() {
    let ok = fatal(&on_s3(
        "{ backend: aws-dr, encryption: { mode: sse-kms, kms_key_id: \"alias/db-archive\" } }",
        "",
    ));
    assert!(ok.is_empty(), "{ok:?}");
    let ok = fatal(&on_s3(
        "{ backend: aws-dr, encryption: { mode: sse-s3 } }",
        "",
    ));
    assert!(ok.is_empty(), "{ok:?}");
    let errs = fatal(&named(
        "{ backend: local-disk, encryption: { mode: sse-s3 } }",
    ));
    assert!(
        errs.iter().any(|e| e.contains("bucket 'db-archive'")
            && e.contains("'sse-s3' is native S3 encryption")
            && e.contains("filesystem")),
        "{errs:?}"
    );
}

/// A `kms_key_id` that no KMS accepts is fatal, on a bucket AND on a backend.
#[test]
fn a_malformed_kms_key_id_is_fatal_on_buckets_and_backends() {
    let errs = fatal(&on_s3(
        "{ backend: aws-dr, encryption: { mode: sse-kms, kms_key_id: \"my key\" } }",
        "",
    ));
    assert!(
        errs.iter()
            .any(|e| e.starts_with("bucket 'db-archive': kms_key_id must be")),
        "{errs:?}"
    );
    let errs = fatal(&on_s3(
        "{ backend: aws-dr }",
        "      encryption:\n        mode: sse-kms\n        kms_key_id: \"\"\n",
    ));
    assert!(
        errs.iter()
            .any(|e| e.starts_with("backend 'aws-dr': kms_key_id is empty")),
        "{errs:?}"
    );
}

#[test]
fn kms_key_id_shapes() {
    for ok in [
        "arn:aws:kms:eu-central-1:123456789012:key/1234abcd-12ab-34cd-56ef-1234567890ab",
        "arn:aws:kms:eu-central-1:123456789012:alias/db-archive",
        "arn:aws-us-gov:kms:us-gov-west-1:123456789012:key/mrk-1234abcd12ab34cd56ef1234567890ab",
        "arn:aws:kms:dgp-test-key",
        "alias/db-archive",
        "alias/aws/s3",
        "1234abcd-12ab-34cd-56ef-1234567890ab",
        "mrk-1234abcd12ab34cd56ef1234567890ab",
    ] {
        assert_eq!(kms_key_id_problem(ok), None, "{ok}");
    }
    for bad in [
        "",
        "  ",
        "my-key",
        "alias/",
        "alias/has space",
        "arn:aws:s3:::bucket",
        "arn:aws:kms:",
        "arn:aws:kms:eu-central-1:123456789012:key/",
        "1234abcd-12ab-34cd-56ef",
        "mrk-123",
        "arn:aws:kms:eu-central-1:1:key/a\nb",
    ] {
        assert!(kms_key_id_problem(bad).is_some(), "{bad:?}");
    }
}

proptest::proptest! {
    /// Anything with whitespace is never a key id.
    #[test]
    fn kms_key_id_with_whitespace_is_refused(a in "[a-z0-9/:-]{0,20}", b in "[a-z0-9/:-]{0,20}") {
        let with_space = format!("{a} {b}");
        proptest::prop_assert!(kms_key_id_problem(&with_space).is_some());
    }
}

#[test]
fn a_bucket_override_needs_a_backend_with_named_backends() {
    let errs = fatal(&named(&format!(
        "{{ encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: db-archive-2026 }} }}"
    )));
    assert!(
        errs.iter().any(|e| e.contains("has no `backend:`")),
        "{errs:?}"
    );
}

/// A single backend has one storage: the pin is implicit.
#[test]
fn a_single_backend_pins_the_override_implicitly() {
    let yaml = format!(
        "storage:\n  filesystem: /tmp/dgp-bucket-enc-single\n  buckets:\n    db-archive:\n      encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: db-archive-2026 }}\n"
    );
    let cfg = Config::from_yaml_str(&yaml).unwrap();
    assert!(cfg.check_fatal().is_empty(), "{:?}", cfg.check_fatal());
    let o = cfg.bucket_encryption_overrides();
    assert_eq!(o.len(), 1);
    assert_eq!(
        (o[0].backend.as_str(), o[0].real_bucket.as_str()),
        ("default", "db-archive")
    );
}

/// Two names on one real bucket must agree: the encryption belongs to
/// the storage.
#[test]
fn aliases_that_disagree_are_refused() {
    let yaml = format!(
        "{}    downloads: {{ backend: local-disk, alias: db-archive }}\n",
        named(&format!(
            "{{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: db-archive-2026 }} }}"
        ))
    );
    let errs = fatal(&yaml);
    assert!(
        errs.iter()
            .any(|e| e.contains("do not agree on its encryption")),
        "{errs:?}"
    );
    // The same block on both names is fine.
    let yaml = format!(
        "{}    downloads: {{ backend: local-disk, alias: db-archive, encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: db-archive-2026 }} }}\n",
        named(&format!(
            "{{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: db-archive-2026 }} }}"
        ))
    );
    assert!(fatal(&yaml).is_empty(), "{:?}", fatal(&yaml));
}

#[test]
fn a_key_id_names_one_key_across_backends_and_buckets() {
    // The bucket reuses the backend's key id with another key.
    let errs = fatal(&named(&format!(
        "{{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: local-2026 }} }}"
    )));
    assert!(
        errs.iter()
            .any(|e| e.contains("key id 'local-2026'") && e.contains("DIFFERENT keys")),
        "{errs:?}"
    );
    // The same id with the same key is one key: allowed.
    let ok = fatal(&named(&format!(
        "{{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KA}\", key_id: local-2026 }} }}"
    )));
    assert!(ok.is_empty(), "{ok:?}");
}

/// Owner decision 3: no per-bucket encryption while config sync is on.
#[test]
fn a_bucket_override_is_allowed_with_a_sync_bucket() {
    // Issue #116 P3: the encryption witness replaces P1's refusal.
    let yaml = format!(
        "{}advanced:\n  config_sync_bucket: dgp-sync\n",
        named(&format!(
            "{{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: db-archive-2026 }} }}"
        ))
    );
    let errs = fatal(&yaml);
    assert!(
        !errs.iter().any(|e| e.contains("config_sync_bucket")),
        "{errs:?}"
    );
}

fn with_override(enc: &str) -> Config {
    Config::from_yaml_str(&named(&format!(
        "{{ backend: local-disk, encryption: {enc} }}"
    )))
    .unwrap()
}

#[test]
fn an_active_bucket_key_never_leaves_in_one_step() {
    let old = with_override(&format!(
        "{{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: db-archive-2026 }}"
    ));
    // The whole block removed: refused.
    let mut gone = old.clone();
    gone.buckets.get_mut("db-archive").unwrap().encryption = None;
    let errs = gone.dropped_bucket_keys(&old, &[], &[]);
    assert!(
        errs.iter().any(|e| e.contains("key id 'db-archive-2026'")),
        "{errs:?}"
    );
    // mode none with the key kept as legacy: allowed.
    let kept = with_override(&format!(
        "{{ mode: none, legacy_key: \"{KB}\", legacy_key_id: db-archive-2026 }}"
    ));
    assert!(kept.dropped_bucket_keys(&old, &[], &[]).is_empty());
    // Removing a decrypt-only key needs the confirmation of its id
    // (review A: before, it had no gate at all).
    let mut no_legacy = kept.clone();
    no_legacy.buckets.get_mut("db-archive").unwrap().encryption = None;
    let errs = no_legacy.dropped_bucket_keys(&kept, &[], &[]);
    assert!(
        errs.iter()
            .any(|e| e.contains("legacy")
                && e.contains("X-DGP-Confirm-Key-Removal: db-archive-2026")),
        "{errs:?}"
    );
    assert!(no_legacy
        .dropped_bucket_keys(&kept, &["db-archive-2026".to_string()], &[])
        .is_empty());
    // A bucket that moves to another backend keeps its key (migrate flip).
    let mut moved = old.clone();
    moved.buckets.get_mut("db-archive").unwrap().backend = Some("hetzner-fsn1".into());
    assert!(moved.dropped_bucket_keys(&old, &[], &[]).is_empty());
}

/// Review A, the executed probe: `releases` and `downloads` share the key
/// id `shared-a`. Before, each step passed because the OTHER bucket still
/// held the id: `releases` dropped its block, then `downloads` rotated and
/// dropped its legacy key, and the objects of `releases` under
/// `shared-a` became unreadable. A bucket's keys are now judged on that
/// bucket alone (its block and its backend's), never on a neighbour.
#[test]
fn a_bucket_never_relies_on_a_neighbours_key() {
    let a = format!("{{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: shared-a }}");
    let yaml = |releases: &str, downloads: &str| {
        format!(
            "{}    downloads: {{ backend: local-disk, encryption: {downloads} }}\n",
            named("{ backend: local-disk }").replace(
                "releases: { backend: hetzner-fsn1 }",
                &format!("releases: {{ backend: local-disk, encryption: {releases} }}")
            )
        )
    };
    let old = Config::from_yaml_str(&yaml(&a, &a)).unwrap();
    let mut step1 = old.clone();
    step1.buckets.get_mut("releases").unwrap().encryption = None;
    let errs = step1.dropped_bucket_keys(&old, &[], &[]);
    assert!(
        errs.iter()
            .any(|e| e.contains("bucket 'releases'") && e.contains("shared-a")),
        "releases drops shared-a while downloads still holds it: {errs:?}"
    );
}

#[test]
fn a_changed_bucket_encryption_names_the_reencrypt_job() {
    let old = Config::from_yaml_str(&named("{ backend: local-disk }")).unwrap();
    let new = with_override(&format!(
        "{{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: db-archive-2026 }}"
    ));
    let notes = new.bucket_encryption_notes(&old, &[], &[]);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("bucket 'db-archive'"), "{}", notes[0]);
    assert!(notes[0].contains("db-archive-2026"), "{}", notes[0]);
    assert!(notes[0].contains("local-2026"), "{}", notes[0]);
    assert!(notes[0].contains("re-encrypt job"), "{}", notes[0]);
    assert!(new.bucket_encryption_notes(&new, &[], &[]).is_empty());
    // Review X3: the apply started this bucket's conversion and queued its
    // job, so no note asks the operator to start one.
    assert!(new
        .bucket_encryption_notes(&old, &["DB-Archive"], &[])
        .is_empty());
}

/// Owner decision 4: encrypted → plaintext replication is a warning.
#[test]
fn replication_from_encrypted_into_plaintext_warns() {
    let yaml = format!(
        "{}  replication:\n    rules:\n      - name: archive-to-releases\n        source: {{ bucket: db-archive }}\n        destination: {{ bucket: releases }}\n",
        named(&format!(
            "{{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: db-archive-2026 }} }}"
        ))
    );
    let mut cfg = Config::from_yaml_str(&yaml).unwrap();
    let warnings = cfg.check();
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("archive-to-releases") && w.contains("not encrypted at rest")),
        "{warnings:?}"
    );
}

/// The bucket key never appears in GET /config or the export.
#[test]
fn redaction_strips_a_bucket_key() {
    let cfg = with_override(&format!(
        "{{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: db-archive-2026, legacy_key: \"{KA}\", legacy_key_id: local-2026 }}"
    ));
    for text in [
        serde_json::to_string(&cfg.redact_all_secrets()).unwrap(),
        cfg.to_canonical_yaml_with(&|_| None).unwrap(),
    ] {
        assert!(!text.contains(KB), "bucket key leaked: {text}");
        assert!(!text.contains(KA), "legacy key leaked: {text}");
        assert!(text.contains("db-archive-2026"), "the key id stays visible");
    }
}

/// P0 behaviour on a bucket: proxy mode with no key refuses the apply that
/// makes it, and `check` warns about it.
#[test]
fn a_keyless_bucket_override_is_refused_on_apply() {
    let old = Config::from_yaml_str(&named("{ backend: local-disk }")).unwrap();
    let mut new = with_override("{ mode: aes256-gcm-proxy, key_id: db-archive-2026 }");
    let errs = new.newly_keyless_proxy_backends(&old);
    assert!(
        errs.iter()
            .any(|e| e.contains("bucket 'db-archive'") && e.contains("no key")),
        "{errs:?}"
    );
    assert!(new.newly_keyless_proxy_backends(&new.clone()).is_empty());
    assert!(new
        .check()
        .iter()
        .any(|w| w.contains("bucket 'db-archive'") && w.contains("refuses every write")),);
}

/// Review E: the override belongs to the stored bucket, so a client that
/// names the REAL bucket `real-archive` of `db-archive: { alias:
/// real-archive }` gets the override from the resolver, as the engine
/// wrapper (indexed by real bucket) writes it. Before, the resolver
/// looked up the policy NAME and answered with the backend's encryption.
#[test]
fn the_resolver_finds_the_override_by_real_bucket() {
    let mut cfg = Config::from_yaml_str(&named(&format!(
        "{{ backend: local-disk, alias: real-archive, encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: db-archive-b }} }}"
    )))
    .unwrap();
    // `real-archive` has no policy; the router finds it on `local-disk`.
    cfg.default_backend = Some("local-disk".into());
    let place = BucketPlace::recorded(&cfg, "real-archive", "local-disk").unwrap();
    let e = cfg.encryption_of(&place).unwrap();
    assert!(e.from_bucket, "the real name resolves to the override");
    assert_eq!(e.owner.as_deref(), Some("db-archive"));
    assert_eq!(e.site_keys().primary_id(), Some("db-archive-b"));
    assert_eq!(
        crate::maintenance::resolve_desired(&cfg, &place).unwrap(),
        crate::maintenance::DesiredEncryption::Proxy {
            key_id: "db-archive-b".into()
        }
    );
}

/// Review of P3: a misplaced encryption field was dropped without a word,
/// so the backend stored plaintext. An unknown field in a backend
/// definition or an encryption block is a load error that names it (the
/// definition is flattened next to `name` and `encryption`).
#[test]
fn an_unknown_backend_or_encryption_field_is_a_load_error() {
    let cases = [
        "storage:\n  backends:\n    - name: local-disk\n      type: filesystem\n      path: /tmp/x\n      encrypton: { mode: none }\n".to_string(),
        "storage:\n  backends:\n    - name: aws-dr\n      type: s3\n      regoin: eu-west-1\n".to_string(),
        "storage:\n  backends:\n    - name: aws-dr\n      type: s3\n      encryption:\n        mode: sse-kms\n        kms_key: alias/x\n".to_string(),
    ];
    for yaml in &cases {
        let err = Config::from_yaml_str(yaml)
            .err()
            .unwrap_or_else(|| panic!("loaded: {yaml}"));
        assert!(err.to_string().contains("unknown field"), "{yaml}: {err}");
    }
    // The documented shapes still load.
    for ok in [
        format!(
            "storage:\n  backends:\n    - name: local-disk\n      type: filesystem\n      path: /tmp/x\n      encryption: {{ mode: aes256-gcm-proxy, key: \"{KA}\", key_id: k }}\n"
        ),
        "storage:\n  backends:\n    - name: aws-dr\n      type: s3\n      region: eu-west-1\n      force_path_style: \"true\"\n      encryption: { mode: sse-s3 }\n".to_string(),
    ] {
        Config::from_yaml_str(&ok).unwrap_or_else(|e| panic!("{ok}: {e}"));
    }
}

/// The modes that the admin UI offers on a bucket (`BUCKET_ENCRYPTION_MODES`)
/// are exactly the modes that `check_fatal` accepts on a bucket override.
#[test]
fn bucket_modes_match_the_fatal_rules() {
    let blocks = [
        ("none", "{ mode: none }".to_string()),
        (
            "aes256-gcm-proxy",
            format!("{{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: db-archive-2026 }}"),
        ),
        (
            "sse-kms",
            "{ mode: sse-kms, kms_key_id: \"arn:aws:kms:eu-central-1:123456789012:key/1234abcd-12ab-34cd-56ef-1234567890ab\" }".to_string(),
        ),
        ("sse-s3", "{ mode: sse-s3 }".to_string()),
    ];
    // A filesystem backend (local-disk) and an S3 backend (aws-dr): native
    // SSE is offered, and accepted, only on S3.
    let doc = |bucket: &str| {
        format!(
            r#"
storage:
  backends:
    - name: local-disk
      type: filesystem
      path: /tmp/dgp-bucket-modes
    - name: aws-dr
      type: s3
      region: eu-central-1
      access_key_id: AKIAEXAMPLE
      secret_access_key: example-secret
  buckets:
    db-archive: {bucket}
"#
        )
    };
    let cfg = Config::from_yaml_str(&doc("{ backend: local-disk }")).unwrap();
    for backend in ["local-disk", "aws-dr"] {
        let offered = cfg.bucket_encryption_modes(backend);
        for (mode, block) in &blocks {
            let errs = fatal(&doc(&format!(
                "{{ backend: {backend}, encryption: {block} }}"
            )));
            let accepted = !errs.iter().any(|e| e.contains("bucket 'db-archive'"));
            assert_eq!(
                accepted,
                offered.contains(mode),
                "{backend}, mode {mode}: the server accepts it = {accepted}, the UI offers it = {}: {errs:?}",
                offered.contains(mode)
            );
        }
    }
}

/// A bucket without a fixed storage that the listing finds on a
/// non-default backend is written with that backend's encryption.
#[test]
fn a_listed_bucket_takes_the_encryption_of_the_backend_that_holds_it() {
    let cfg = Config::from_yaml_str(&named("{ backend: local-disk }")).unwrap();
    let row = |name: &str, backend: &str| crate::storage::BucketListing {
        name: name.into(),
        creation_date: None,
        backend_name: Some(backend.into()),
        real_bucket: None,
        unavailable: None,
    };
    // `stray` has no route: the config alone has no answer.
    assert!(BucketPlace::fixed(&cfg, "stray").is_none());
    let place = BucketPlace::listed(&cfg, &row("stray", "local-disk")).unwrap();
    let e = cfg.encryption_of(&place).unwrap();
    assert_eq!(e.backend, "local-disk");
    assert_eq!(e.config.mode_tag(), "aes256-gcm-proxy");
    assert!(!e.from_bucket);
    // A routed bucket ignores the listing.
    let place = BucketPlace::listed(&cfg, &row("releases", "local-disk")).unwrap();
    assert_eq!(cfg.encryption_of(&place).unwrap().backend, "hetzner-fsn1");
    // An unknown backend name has no place.
    assert!(BucketPlace::listed(&cfg, &row("stray", "gone")).is_none());
}

/// Review P2 (defects 1 and 2): a bucket that does not exist on its
/// storage holds no object, so its keys can leave without a scan or a
/// confirmation: the rollback of a failed create, and the removal of a
/// policy whose bucket was never created.
#[test]
fn the_keys_of_a_bucket_that_does_not_exist_can_leave() {
    let old = with_override(&format!(
        "{{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: db-archive-2026 }}"
    ));
    let mut gone = old.clone();
    gone.buckets.remove("db-archive");
    assert!(!gone.dropped_bucket_keys(&old, &[], &[]).is_empty());
    assert!(gone
        .dropped_bucket_keys(&old, &[], &["db-archive".to_string()])
        .is_empty());
    // Another absent bucket does not excuse this one.
    assert!(!gone
        .dropped_bucket_keys(&old, &[], &["releases".to_string()])
        .is_empty());
}

/// The removed `encryption.plaintext_reads` fails every load, on a
/// backend and on a bucket, from YAML and from JSON (a section body), with
/// an error that names the field and says what to do. The schema no longer
/// offers it.
#[test]
fn a_removed_plaintext_reads_fails_the_load_and_says_what_to_do() {
    let key = "a".repeat(64);
    let says_what_to_do = |msg: &str| {
        assert!(
            msg.contains("encryption.plaintext_reads was removed"),
            "{msg}"
        );
        assert!(msg.contains("delete this line"), "{msg}");
        assert!(msg.contains("re-encrypt job"), "{msg}");
    };
    for value in ["serve", "refuse"] {
        let block =
            format!("{{ mode: aes256-gcm-proxy, key: \"{key}\", plaintext_reads: {value} }}");
        let backend = format!(
            "storage:\n  backends:\n    - name: local-disk\n      type: filesystem\n      path: /tmp/x\n      encryption: {block}\n"
        );
        let bucket = format!(
            "storage:\n  filesystem: /tmp/x\n  buckets:\n    db-archive:\n      encryption: {block}\n"
        );
        for (doc, at) in [
            (backend, "backend 'local-disk'"),
            (bucket, "bucket 'db-archive'"),
        ] {
            let err = Config::from_yaml_str(&doc).expect_err(&doc).to_string();
            says_what_to_do(&err);
            // C8: the error names where the field is.
            assert!(err.contains(at), "names {at}: {err}");
            // On a backend without atomic writes no re-encrypt job runs:
            // the advice names the way out there too.
            assert!(err.contains("migrate"), "{err}");
            // The file load (boot, `config lint`) is the same parse.
            let file = tempfile::Builder::new().suffix(".yaml").tempfile().unwrap();
            std::fs::write(file.path(), &doc).unwrap();
            let err = Config::from_file(file.path().to_str().unwrap()).expect_err(&doc);
            says_what_to_do(&err.to_string());
        }
        let json = serde_json::json!({
            "mode": "aes256-gcm-proxy", "key": key, "plaintext_reads": value
        });
        let err = serde_json::from_value::<BackendEncryptionConfig>(json).unwrap_err();
        says_what_to_do(&err.to_string());
    }
    // Any mode: the field is gone, not misplaced.
    let err =
        serde_yaml::from_str::<BackendEncryptionConfig>("{ mode: none, plaintext_reads: serve }")
            .unwrap_err();
    says_what_to_do(&err.to_string());
    // Other unknown fields keep serde's own error.
    let err = serde_yaml::from_str::<BackendEncryptionConfig>("{ mode: sse-kms, kms_key: x }")
        .unwrap_err();
    assert!(err.to_string().contains("unknown field `kms_key`"), "{err}");
    let schema =
        serde_json::to_value(crate::config::root_schema::<BackendEncryptionConfig>()).unwrap();
    assert!(!schema.to_string().contains("plaintext_reads"));
    assert_eq!(schema["title"], "BackendEncryptionConfig");
}

/// A backend whose own block holds a primary key and a decrypt-only one.
fn backend_with_legacy() -> Config {
    Config::from_yaml_str(&format!(
        r#"
storage:
  backends:
    - name: local-disk
      type: filesystem
      path: /tmp/dgp-backend-legacy
      encryption:
        mode: aes256-gcm-proxy
        key: "{KA}"
        key_id: local-2026
        legacy_key: "{KB}"
        legacy_key_id: local-2025
"#
    ))
    .unwrap()
}

#[test]
fn a_backend_legacy_key_leaves_only_with_the_confirmation_of_its_id() {
    let old = backend_with_legacy();
    let mut cleared = old.clone();
    let enc = &mut cleared.backends[0].encryption;
    *enc.legacy_key_mut().unwrap() = None;
    let errs = cleared.dropped_backend_keys(&old, &[]);
    assert!(
        errs.iter().any(|e| e.contains("backend 'local-disk'")
            && e.contains("X-DGP-Confirm-Key-Removal: local-2025")),
        "{errs:?}"
    );
    assert!(cleared
        .dropped_backend_keys(&old, &["local-2025".to_string()])
        .is_empty());
    // The confirmation of another id does not count.
    assert!(!cleared
        .dropped_backend_keys(&old, &["local-2026".to_string()])
        .is_empty());
    // A change that keeps the key is not gated.
    assert!(old.dropped_backend_keys(&old, &[]).is_empty());
    // A backend that leaves the config takes its keys with it: no gate here.
    let mut gone = old.clone();
    gone.backends.clear();
    assert!(gone.dropped_backend_keys(&old, &[]).is_empty());
}

const KC: &str = "3333333333333333333333333333333333333333333333333333333333333333";

/// A backend with one primary key and no legacy key.
fn backend_with_primary() -> Config {
    Config::from_yaml_str(&format!(
        r#"
storage:
  backends:
    - name: local-disk
      type: filesystem
      path: /tmp/dgp-backend-legacy
      encryption:
        mode: aes256-gcm-proxy
        key: "{KA}"
        key_id: local-2026
"#
    ))
    .unwrap()
}

/// `old` with the backend's encryption replaced by `enc` (a YAML flow map).
fn backend_changed(old: &Config, enc: &str) -> Config {
    let mut new = old.clone();
    new.backends[0].encryption = serde_yaml::from_str(enc).unwrap();
    new
}

/// The legacy key leaves with the confirmation of its id; the active key never
/// leaves in one step (the usage scan counts only the legacy id).
#[test]
fn a_backend_active_key_never_leaves_in_one_step() {
    let old = backend_with_legacy();
    let rotated = backend_changed(
        &old,
        &format!(
            "{{ mode: aes256-gcm-proxy, key: \"{KC}\", key_id: local-2027, legacy_key: null }}"
        ),
    );
    let errs = rotated.dropped_backend_keys(&old, &[]);
    assert!(
        errs.iter()
            .any(|e| e.contains("X-DGP-Confirm-Key-Removal: local-2025")),
        "{errs:?}"
    );
    let primary: Vec<_> = errs.iter().filter(|e| e.contains("'local-2026'")).collect();
    assert_eq!(primary.len(), 1, "{errs:?}");
    assert!(primary[0].contains("leave the legacy key out"), "{errs:?}");
    assert!(
        !primary[0].contains("X-DGP-Confirm-Key-Removal"),
        "{errs:?}"
    );
    // Mode none with no legacy key drops both too.
    let off = backend_changed(&old, "{ mode: none }");
    assert_eq!(off.dropped_backend_keys(&old, &[]).len(), 2);
    // Even with both ids confirmed, the active key stays refused.
    let both = ["local-2026".to_string(), "local-2025".to_string()];
    let left = rotated.dropped_backend_keys(&old, &both);
    assert_eq!(left.len(), 1, "{left:?}");
    assert!(left[0].contains("'local-2026'"), "{left:?}");
}

#[test]
fn a_default_backend_rotation_passes_and_a_replaced_legacy_key_does_not() {
    let old = backend_with_primary();
    // The old primary moves to `legacy_key`: nothing leaves.
    let rotated = backend_changed(
        &old,
        &format!(
            "{{ mode: aes256-gcm-proxy, key: \"{KC}\", key_id: local-2027, legacy_key: \"{KA}\", legacy_key_id: local-2026 }}"
        ),
    );
    assert!(rotated.dropped_backend_keys(&old, &[]).is_empty());
    // A rotation whose new legacy key is another one drops the old primary.
    let replaced = backend_changed(
        &old,
        &format!(
            "{{ mode: aes256-gcm-proxy, key: \"{KC}\", key_id: local-2027, legacy_key: \"{KB}\", legacy_key_id: local-2025 }}"
        ),
    );
    let errs = replaced.dropped_backend_keys(&old, &[]);
    assert!(errs.iter().any(|e| e.contains("local-2026")), "{errs:?}");
    // The legacy slot of the old config is overwritten: its id leaves.
    let held = backend_with_legacy();
    let overwritten = backend_changed(
        &held,
        &format!(
            "{{ mode: aes256-gcm-proxy, key: \"{KA}\", key_id: local-2026, legacy_key: \"{KC}\", legacy_key_id: local-2024 }}"
        ),
    );
    let errs = overwritten.dropped_backend_keys(&held, &[]);
    assert!(
        errs.iter()
            .any(|e| e.contains("X-DGP-Confirm-Key-Removal: local-2025")),
        "{errs:?}"
    );
}

/// A read finds its key by fingerprint: a new id for the same key keeps every
/// object readable, for the primary and for the legacy slot.
#[test]
fn a_new_id_for_the_same_key_is_not_a_removal() {
    let old = backend_with_legacy();
    let renamed = backend_changed(
        &old,
        &format!(
            "{{ mode: aes256-gcm-proxy, key: \"{KA}\", key_id: local-2030, legacy_key: \"{KB}\", legacy_key_id: local-2031 }}"
        ),
    );
    assert!(renamed.dropped_backend_keys(&old, &[]).is_empty());
    // A key with no id (`fp-<hex>`) that gets one.
    let unnamed = backend_changed(
        &old,
        &format!("{{ mode: aes256-gcm-proxy, key: \"{KA}\", legacy_key: \"{KB}\" }}"),
    );
    let named = backend_changed(
        &old,
        &format!(
            "{{ mode: aes256-gcm-proxy, key: \"{KA}\", key_id: local-2030, legacy_key: \"{KB}\" }}"
        ),
    );
    assert!(named.dropped_backend_keys(&unnamed, &[]).is_empty());
}

#[test]
fn another_key_under_the_same_id_is_never_confirmable() {
    let old = backend_with_primary();
    let swapped = backend_changed(
        &old,
        &format!("{{ mode: aes256-gcm-proxy, key: \"{KC}\", key_id: local-2026 }}"),
    );
    let errs = swapped.dropped_backend_keys(&old, &["local-2026".to_string()]);
    assert!(
        errs.iter().any(|e| e.contains("now names a different key")),
        "{errs:?}"
    );
}

#[test]
fn a_bucket_key_swapped_under_its_id_or_left_with_no_legacy_key_is_refused() {
    let old = with_override(&format!(
        "{{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: db-archive-2026, legacy_key: \"{KC}\", legacy_key_id: db-archive-2025 }}"
    ));
    // The primary moves nowhere and the legacy key is null: both ids leave.
    let rotated = with_override(&format!(
        "{{ mode: aes256-gcm-proxy, key: \"{KA}\", key_id: db-archive-2027, legacy_key: null }}"
    ));
    let errs = rotated.dropped_bucket_keys(&old, &[], &[]);
    assert!(
        errs.iter().any(|e| e.contains("key id 'db-archive-2026'")),
        "{errs:?}"
    );
    assert!(
        errs.iter()
            .any(|e| e.contains("X-DGP-Confirm-Key-Removal: db-archive-2025")),
        "{errs:?}"
    );
    // Another key under the same id: refused whatever the confirmation says.
    let swapped = with_override(&format!(
        "{{ mode: aes256-gcm-proxy, key: \"{KA}\", key_id: db-archive-2026, legacy_key: \"{KC}\", legacy_key_id: db-archive-2025 }}"
    ));
    let errs = swapped.dropped_bucket_keys(
        &old,
        &["db-archive-2026".to_string(), "db-archive-2025".to_string()],
        &[],
    );
    assert!(
        errs.iter().any(|e| e.contains("now names a different key")),
        "{errs:?}"
    );
}
/// `db-archive` with its own key and the given `previous_locations`.
fn restored(list: &str) -> String {
    named(&format!(
        "{{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", \
         key_id: db-archive-2026, previous_locations: {list} }} }}"
    ))
}

#[test]
fn previous_locations_accepts_old_bucket_names_and_round_trips() {
    let doc = restored("[db-archive-2025, old.bucket]");
    let cfg = Config::from_yaml_str(&doc).unwrap();
    assert!(cfg.check_fatal().is_empty(), "{:?}", cfg.check_fatal());
    let e = cfg.fixed_encryption("db-archive").unwrap();
    assert_eq!(
        e.config.previous_locations(),
        ["db-archive-2025", "old.bucket"]
    );
    let again = Config::from_yaml_str(&cfg.to_canonical_yaml().unwrap()).unwrap();
    assert_eq!(
        again
            .fixed_encryption("db-archive")
            .unwrap()
            .config
            .previous_locations(),
        ["db-archive-2025", "old.bucket"]
    );
    // An empty list is not written back.
    let none = Config::from_yaml_str(&restored("[]")).unwrap();
    assert!(!none
        .to_canonical_yaml()
        .unwrap()
        .contains("previous_locations"));
}

#[test]
fn previous_locations_refuses_a_live_bucket_and_the_other_bad_shapes() {
    let five = "[old-aaa, old-bbb, old-ccc, old-ddd, old-eee]";
    let rows: [(&str, &str); 8] = [
        ("[releases]", "is a bucket of this config"),
        ("[db-archive]", "bucket's own storage bucket"),
        ("[old-aaa, old-aaa]", "twice"),
        (five, "at most 4"),
        ("[Old_Bucket]", "is not a bucket name"),
        ("[\"old-aaa/v1\"]", "is not a bucket name"),
        ("[local-disk]", ""),
        ("[\"\"]", "is not a bucket name"),
    ];
    for (list, want) in rows {
        let errs = fatal(&restored(list));
        if want.is_empty() {
            // A backend name is not a bucket: accepted.
            assert!(errs.is_empty(), "{list}: {errs:?}");
            continue;
        }
        assert!(
            errs.iter()
                .any(|e| e.contains("previous_locations") && e.contains(want)),
            "{list} -> {errs:?}"
        );
    }
}

#[test]
fn previous_locations_names_a_live_alias_target_too() {
    let doc = format!(
        r#"
storage:
  backends:
    - name: local-disk
      type: filesystem
      path: /tmp/dgp-bucket-enc-b
  buckets:
    db-archive:
      backend: local-disk
      encryption: {{ mode: aes256-gcm-proxy, key: "{KB}", key_id: db-archive-2026, previous_locations: [prod-archive] }}
    cold:
      backend: local-disk
      alias: prod-archive
"#
    );
    let errs = fatal(&doc);
    assert!(
        errs.iter()
            .any(|e| e.contains("prod-archive") && e.contains("is a bucket of this config")),
        "{errs:?}"
    );
}

#[test]
fn two_buckets_cannot_list_the_same_previous_location() {
    let doc = format!(
        r#"
storage:
  backends:
    - name: local-disk
      type: filesystem
      path: /tmp/dgp-bucket-enc-b
  buckets:
    one:
      backend: local-disk
      encryption: {{ mode: aes256-gcm-proxy, key: "{KB}", key_id: one-2026, previous_locations: [old-aaa] }}
    two:
      backend: local-disk
      encryption: {{ mode: aes256-gcm-proxy, key: "{KA}", key_id: two-2026, previous_locations: [old-aaa] }}
"#
    );
    let errs = fatal(&doc);
    assert!(
        errs.iter().any(|e| e.contains("all list 'old-aaa'")),
        "{errs:?}"
    );
}

/// Two names of ONE real bucket, both listing `old-aaa`.
fn alias_pair(second_list: &str) -> String {
    format!(
        r#"
storage:
  backends:
    - name: local-disk
      type: filesystem
      path: /tmp/dgp-bucket-enc-b
  buckets:
    one:
      backend: local-disk
      alias: shared-real
      encryption: {{ mode: aes256-gcm-proxy, key: "{KB}", key_id: one-2026, previous_locations: [old-aaa] }}
    one-b:
      backend: local-disk
      alias: shared-real
      encryption: {{ mode: aes256-gcm-proxy, key: "{KB}", key_id: one-2026, previous_locations: {second_list} }}
"#
    )
}

#[test]
fn two_names_of_one_real_bucket_can_list_the_same_previous_location() {
    let errs = fatal(&alias_pair("[old-aaa]"));
    assert!(errs.is_empty(), "{errs:?}");
}

#[test]
fn previous_locations_belongs_to_a_bucket_block_in_proxy_mode_only() {
    // On a backend block.
    let on_backend = format!(
        r#"
storage:
  backends:
    - name: local-disk
      type: filesystem
      path: /tmp/dgp-bucket-enc-b
      encryption:
        mode: aes256-gcm-proxy
        key: "{KA}"
        previous_locations: [old-aaa]
"#
    );
    let errs = fatal(&on_backend);
    assert!(
        errs.iter()
            .any(|e| e.contains("backend 'local-disk'") && e.contains("previous_locations")),
        "{errs:?}"
    );
    // In another mode the field is an unknown field: a load error.
    for block in [
        "{ mode: none, previous_locations: [old-aaa] }",
        "{ mode: sse-s3, previous_locations: [old-aaa] }",
    ] {
        let doc = named(&format!("{{ backend: local-disk, encryption: {block} }}"));
        let e = Config::from_yaml_str(&doc).unwrap_err().to_string();
        assert!(e.contains("previous_locations"), "{block}: {e}");
    }
}

#[test]
fn opaque_etag_is_refused_on_a_filesystem_backend() {
    // On a filesystem backend block.
    let on_fs_backend = format!(
        r#"
storage:
  backends:
    - name: local-disk
      type: filesystem
      path: /tmp/dgp-opaque-fs
      encryption:
        mode: aes256-gcm-proxy
        key: "{KA}"
        opaque_etag: true
"#
    );
    let errs = fatal(&on_fs_backend);
    assert!(
        errs.iter()
            .any(|e| e.contains("backend 'local-disk'") && e.contains("opaque_etag")),
        "{errs:?}"
    );

    // On a bucket stored on a filesystem backend.
    let on_fs_bucket = named(&format!(
        "{{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: db-2026, opaque_etag: true }} }}"
    ));
    let errs = fatal(&on_fs_bucket);
    assert!(
        errs.iter()
            .any(|e| e.contains("bucket 'db-archive'") && e.contains("opaque_etag")),
        "{errs:?}"
    );

    // On an S3 backend block and an S3 bucket block: accepted.
    let on_s3 = format!(
        r#"
storage:
  backends:
    - name: hetzner-fsn1
      type: s3
      endpoint: http://127.0.0.1:9000
      region: us-east-1
      encryption:
        mode: aes256-gcm-proxy
        key: "{KA}"
        opaque_etag: true
  buckets:
    db-archive:
      backend: hetzner-fsn1
      encryption:
        mode: aes256-gcm-proxy
        key: "{KB}"
        key_id: db-2026
        opaque_etag: true
"#
    );
    assert!(fatal(&on_s3).is_empty(), "{:?}", fatal(&on_s3));

    // In another mode the field is an unknown field: a load error.
    for block in [
        "{ mode: none, opaque_etag: true }",
        "{ mode: sse-s3, opaque_etag: true }",
        "{ mode: sse-kms, kms_key_id: \"alias/k\", opaque_etag: true }",
    ] {
        let doc = named(&format!("{{ backend: hetzner-fsn1, encryption: {block} }}"));
        let e = Config::from_yaml_str(&doc).unwrap_err().to_string();
        assert!(e.contains("opaque_etag"), "{block}: {e}");
    }
}

/// A listed old name takes no write, so a replication rule or a lifecycle transition that
/// writes into it is a fatal config error: its "destination already holds it" paths must
/// never see a restored copy there.
#[test]
fn a_rule_that_writes_into_a_listed_old_name_is_refused() {
    let replication = format!(
        "{}  replication:\n    rules:\n      - name: copy-in\n        source: {{ bucket: releases }}\n        destination: {{ bucket: old-aaa }}\n",
        restored("[old-aaa]")
    );
    let lifecycle = format!(
        "{}  lifecycle:\n    rules:\n      - name: move-in\n        bucket: releases\n        expire_after: 30d\n        action:\n          type: transition\n          destination: {{ bucket: old-aaa, prefix: \"\" }}\n          delete_source_after_success: true\n",
        restored("[old-aaa]")
    );
    for (doc, rule) in [(replication, "copy-in"), (lifecycle, "move-in")] {
        let errs = fatal(&doc);
        assert!(
            errs.iter().any(|e| e.contains(rule)
                && e.contains("previous_locations")
                && e.contains("old-aaa")),
            "{rule}: {errs:?}"
        );
    }
    // A rule that reads from the old name, or writes elsewhere, is fine.
    let from_old = format!(
        "{}  replication:\n    rules:\n      - name: copy-out\n        source: {{ bucket: old-aaa }}\n        destination: {{ bucket: releases }}\n",
        restored("[old-aaa]")
    );
    assert!(fatal(&from_old).is_empty(), "{:?}", fatal(&from_old));
}
