// SPDX-License-Identifier: BUSL-1.1

use crate::config::*;

const NAMED: &str = r#"
storage:
  backends:
    - name: hetzner-fsn1
      type: s3
      endpoint: "http://127.0.0.1:1"
      region: fsn1
      access_key_id: x
      secret_access_key: y
    - name: local-disk
      type: filesystem
      path: /tmp/dgp-effective-backend
  buckets:
    releases: {}
    db-archive: { backend: local-disk }
"#;

#[test]
fn unrouted_bucket_goes_to_first_named_backend() {
    let cfg = Config::from_yaml_str(NAMED).unwrap();
    assert_eq!(cfg.default_backend_name(), "hetzner-fsn1");
    let (name, def) = cfg.effective_backend_for_bucket("releases").unwrap();
    assert_eq!(name, "hetzner-fsn1");
    assert!(matches!(def, BackendConfig::S3 { .. }));
    // A bucket with no policy at all resolves the same way.
    assert_eq!(
        cfg.effective_backend_for_bucket("downloads").unwrap().0,
        "hetzner-fsn1"
    );
}

#[test]
fn explicit_route_and_default_backend_win() {
    let mut cfg = Config::from_yaml_str(NAMED).unwrap();
    assert_eq!(
        cfg.effective_backend_for_bucket("DB-Archive").unwrap().0,
        "local-disk",
        "bucket keys are lowercase"
    );
    cfg.default_backend = Some("local-disk".into());
    assert_eq!(
        cfg.effective_backend_for_bucket("releases").unwrap().0,
        "local-disk"
    );
}

#[test]
fn a_file_without_backends_runs_the_backend_default() {
    let cfg = Config::from_yaml_str("storage:\n  buckets:\n    releases: {}\n").unwrap();
    assert_eq!(cfg.default_backend_name(), "default");
    assert_eq!(
        cfg.effective_backend_for_bucket("releases").unwrap().0,
        "default"
    );
    let named = Config::from_yaml_str(NAMED).unwrap();
    assert!(named.backend_by_name("default").is_none());
}

#[test]
fn undefined_route_is_none() {
    let mut cfg = Config::from_yaml_str(NAMED).unwrap();
    cfg.buckets.get_mut("releases").unwrap().backend = Some("aws-dr".into());
    assert!(cfg.effective_backend_for_bucket("releases").is_none());
}

/// Production shape: the sync client targets the S3 default backend.
#[test]
fn coordination_backend_follows_named_default() {
    let mut cfg = Config::from_yaml_str(NAMED).unwrap();
    cfg.config_sync_bucket = Some("dgp-sync".into());
    assert!(matches!(
        cfg.coordination_backend(),
        Some(BackendConfig::S3 { .. })
    ));
    // A sync bucket routed to the filesystem backend follows the route.
    cfg.buckets.insert(
        "dgp-sync".into(),
        crate::bucket_policy::BucketPolicyConfig {
            backend: Some("local-disk".into()),
            ..Default::default()
        },
    );
    assert!(matches!(
        cfg.coordination_backend(),
        Some(BackendConfig::Filesystem { .. })
    ));
}

#[test]
fn storage_key_of_follows_backend_and_alias() {
    let cfg = Config::from_yaml_str(
        r#"
storage:
  backends:
    - name: hetzner-fsn1
      type: s3
      endpoint: "http://127.0.0.1:1"
      region: fsn1
      access_key_id: x
      secret_access_key: y
    - name: local-disk
      type: filesystem
      path: /tmp/dgp-effective-backend
  buckets:
    releases: {}
    db-archive: { backend: local-disk }
    downloads: { backend: hetzner-fsn1, alias: releases }
    inert: { alias: releases }
"#,
    )
    .unwrap();
    let key = |b: Option<&str>, r: &str| StorageKey {
        backend: b.map(str::to_string),
        real_bucket: r.into(),
    };
    let shown = |k: StorageKey| k.to_string();
    // No `backend:` with two backends: the config does not fix it.
    assert_eq!(
        shown(cfg.storage_key_of("releases")),
        shown(key(None, "releases"))
    );
    assert_eq!(
        shown(cfg.storage_key_of("absent")),
        shown(key(None, "absent"))
    );
    // Explicit backend; names are lowercase.
    assert_eq!(
        shown(cfg.storage_key_of("DB-Archive")),
        shown(key(Some("local-disk"), "db-archive"))
    );
    // An alias with a backend is the aliased storage when the aliased
    // bucket can be on that backend.
    assert!(cfg
        .storage_key_of("downloads")
        .may_share(&cfg.storage_key_of("releases")));
    assert!(!cfg
        .storage_key_of("downloads")
        .may_share(&cfg.storage_key_of("db-archive")));
    // An alias without a backend does nothing (the routing rule).
    assert_eq!(
        shown(cfg.storage_key_of("inert")),
        shown(key(None, "inert"))
    );
}

/// A single backend fixes every bucket.
#[test]
fn storage_key_of_one_backend_is_fixed() {
    let cfg = Config::from_yaml_str(ONE_BACKEND).unwrap();
    assert_eq!(
        cfg.storage_key_of("anything").backend.as_deref(),
        Some("default")
    );
}

/// Source guard: the "which backend is this bucket on" rule lives only
/// in `Config::effective_backend_for_bucket`. Four hand-rolled copies
/// once disagreed (the CAS gate, the health gate, migrate, the sync
/// client) and HA went silently off with named backends.
#[test]
fn effective_backend_rule_has_one_home() {
    crate::source_scan::subject::require_defined(
        "effective_backend_rule_has_one_home",
        &["effective_backend_for_bucket"],
    );
    let patterns = [
        regex_lite::Regex::new(r"backends\[0\]\.name").unwrap(),
        regex_lite::Regex::new(r"default_backend\.clone\(\)\.(unwrap_or|or_else)").unwrap(),
        regex_lite::Regex::new(r"or_else\(\|\|\w+\.default_backend\.clone\(\)\)").unwrap(),
        regex_lite::Regex::new(r#"unwrap_or_else\(\|\|"default"\.to_string\(\)\)"#).unwrap(),
    ];
    let allowed = ["src/config/mod.rs"];
    let mut offenders = Vec::new();
    for path in crate::source_scan::rust_files("src") {
        let rel = crate::source_scan::rel(&path);
        if allowed.contains(&rel.as_str()) {
            continue;
        }
        let text: String = std::fs::read_to_string(&path)
            .unwrap()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        for p in &patterns {
            if p.is_match(&text) {
                offenders.push(format!("{rel}: {}", p.as_str()));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "resolve the bucket's backend with Config::effective_backend_for_bucket: {offenders:?}"
    );
}

/// "Which backend holds bucket X" is `BucketPlace`. The config's default
/// route answers only the exempt gates named in `config::bucket_place`.
#[test]
fn config_routes_are_read_only_by_the_exempt_gates() {
    crate::source_scan::subject::require_defined(
        "config_routes_are_read_only_by_the_exempt_gates",
        &["effective_backend_for_bucket", "BucketPlace"],
    );
    let needle = concat!("effective_backend_", "for_bucket(");
    let allowed: &[(&str, usize)] = &[
        // The definition, the listed-bucket encryption, the sync backend.
        ("src/config/mod.rs", 3),
        ("src/coordination/health.rs", 1),
        ("src/api/s3_router.rs", 1),
        ("src/coordination/capability.rs", 1),
    ];
    let mut offenders = Vec::new();
    for (rel, text) in crate::source_scan::prod_sources("src") {
        let n = crate::source_scan::prod_text(&text).matches(needle).count();
        let limit = allowed
            .iter()
            .find(|(f, _)| *f == rel)
            .map_or(0, |(_, n)| *n);
        if n > limit {
            offenders.push(format!("{rel}: {n} (allowed {limit})"));
        }
    }
    assert!(
        offenders.is_empty(),
        "resolve the bucket with BucketPlace: {offenders:?}"
    );
}

/// Issue #116 P0.4: the encryption of a BUCKET has one home,
/// `Config::encryption_of`. A call site that reads a backend's
/// encryption by name to decide a bucket's would miss a per-bucket
/// override later. Only the backend-level views listed here may ask
/// about a backend by name, each the given number of times.
#[test]
fn bucket_encryption_rule_has_one_home() {
    crate::source_scan::subject::require_defined(
        "bucket_encryption_rule_has_one_home",
        &["encryption_of"],
    );
    let needle = concat!("backend_", "encryption_by_name(");
    let allowed: &[(&str, usize, &str)] = &[
        // The definition and the resolver.
        ("src/config/mod.rs", 2, "home"),
        // GET /backends/:name/legacy-key-usage: the backend's own legacy key.
        ("src/api/admin/backends.rs", 1, "backend-level view"),
        // destination_count_on_backend: the raw client of a target backend.
        ("src/maintenance/migrate.rs", 1, "backend-level client"),
    ];
    let mut offenders = Vec::new();
    for path in crate::source_scan::rust_files("src") {
        let rel = crate::source_scan::rel(&path);
        let text = std::fs::read_to_string(&path).unwrap();
        let n = text.matches(needle).count();
        let limit = allowed
            .iter()
            .find(|(f, _, _)| *f == rel)
            .map_or(0, |(_, n, _)| *n);
        if n > limit {
            offenders.push(format!("{rel}: {n} (allowed {limit})"));
        }
    }
    assert!(
        offenders.is_empty(),
        "decide a bucket's encryption with Config::encryption_of: {offenders:?}"
    );
}

/// `encryption_of` answers with the encryption of the place's backend,
/// and a route to an undefined backend has no place.
#[test]
fn encryption_of_follows_the_place() {
    let mut cfg = Config::from_yaml_str(NAMED).unwrap();
    cfg.backends[1].encryption = BackendEncryptionConfig::Aes256GcmProxy {
        previous_locations: Vec::new(),
        opaque_etag: false,
        key: Some("ab".repeat(32)),
        key_id: Some("local-2026".into()),
        legacy_key: None,
        legacy_key_id: None,
    };
    let fixed = BucketPlace::fixed(&cfg, "db-archive").unwrap();
    let e = cfg.encryption_of(&fixed).unwrap();
    assert_eq!(e.backend, "local-disk");
    assert_eq!(e.config, &cfg.backends[1].encryption);
    // No `backend:`: no fixed place; the router's answer decides.
    assert!(BucketPlace::fixed(&cfg, "releases").is_none());
    let held = BucketPlace::recorded(&cfg, "releases", "local-disk").unwrap();
    assert_eq!(cfg.encryption_of(&held).unwrap().backend, "local-disk");
    let held = BucketPlace::recorded(&cfg, "releases", "hetzner-fsn1").unwrap();
    assert_eq!(cfg.encryption_of(&held).unwrap().config.mode_tag(), "none");
    cfg.buckets.get_mut("releases").unwrap().backend = Some("gone".into());
    assert!(BucketPlace::fixed(&cfg, "releases").is_none());
    assert!(BucketPlace::recorded(&cfg, "releases", "gone").is_none());
}

fn fs_named(name: &str, path: &str) -> NamedBackendConfig {
    NamedBackendConfig {
        name: name.parse().unwrap(),
        backend: BackendConfig::Filesystem { path: path.into() },
        encryption: BackendEncryptionConfig::default(),
    }
}

const ONE_BACKEND: &str = r#"
storage:
  backends:
    - name: default
      type: filesystem
      path: /tmp/dgp-one-backend
      encryption:
        mode: aes256-gcm-proxy
        key: "0000000000000000000000000000000000000000000000000000000000000000"
  buckets:
    releases: {}
    db-archive: { backend: default }
"#;

/// A second backend pins the first one as the default: every bucket
/// resolves where it did before.
#[test]
fn a_second_backend_keeps_the_first_as_default() {
    let mut cfg = Config::from_yaml_str(ONE_BACKEND).unwrap();
    let resolve = |cfg: &Config, b: &str| {
        let (name, def) = cfg.effective_backend_for_bucket(b).unwrap();
        let place = BucketPlace::fixed(cfg, b)
            .or_else(|| BucketPlace::recorded(cfg, b, &name))
            .unwrap();
        let enc = cfg.encryption_of(&place).unwrap().config.clone();
        (name, def.clone(), enc)
    };
    let buckets = ["releases", "db-archive", "downloads"];
    let before: Vec<_> = buckets.iter().map(|b| resolve(&cfg, b)).collect();
    cfg.add_named_backend(fs_named("local-disk", "/tmp/dgp-local"), false)
        .unwrap();
    let names: Vec<_> = cfg.backends.iter().map(|b| b.name.as_str()).collect();
    assert_eq!(names, ["default", "local-disk"]);
    assert_eq!(cfg.default_backend.as_deref(), Some("default"));
    assert!(cfg.check_fatal().is_empty(), "{:?}", cfg.check_fatal());
    for (b, want) in buckets.iter().zip(&before) {
        assert_eq!(&resolve(&cfg, b), want, "{b}");
    }
}

/// `set_default` gives the new backend the default; a bucket routed to
/// `default` keeps its backend.
#[test]
fn a_second_backend_as_default_keeps_the_routes() {
    let mut cfg = Config::from_yaml_str(ONE_BACKEND).unwrap();
    cfg.add_named_backend(fs_named("local-disk", "/tmp/dgp-local"), true)
        .unwrap();
    assert_eq!(cfg.default_backend_name(), "local-disk");
    assert_eq!(
        cfg.effective_backend_for_bucket("db-archive").unwrap().0,
        "default"
    );
}

/// With named backends and no `default_backend` key, the implicit default
/// (the first backend) is pinned, so the new backend never takes it.
#[test]
fn a_later_named_backend_never_takes_the_implicit_default() {
    let mut cfg = Config::from_yaml_str(NAMED).unwrap();
    assert_eq!(cfg.default_backend, None);
    cfg.add_named_backend(fs_named("aws-dr", "/tmp/dgp-dr"), false)
        .unwrap();
    assert_eq!(cfg.default_backend_name(), "hetzner-fsn1");
}

#[test]
fn a_duplicate_backend_name_is_refused() {
    let mut cfg = Config::from_yaml_str(ONE_BACKEND).unwrap();
    let err = cfg
        .add_named_backend(fs_named("default", "/tmp/x"), false)
        .unwrap_err();
    assert!(err.contains("already exists"), "{err}");
    assert_eq!(cfg.backends.len(), 1, "a refused add changes nothing");
    let mut cfg = Config::from_yaml_str(NAMED).unwrap();
    let err = cfg
        .add_named_backend(fs_named("local-disk", "/tmp/x"), false)
        .unwrap_err();
    assert!(err.contains("already exists"), "{err}");
    assert_eq!(cfg.backends.len(), 2);
}

/// Production code adds a backend only through `Config::add_named_backend`
/// (and the shorthand expansion): a bare push skips the default pin.
#[test]
fn named_backends_are_added_in_one_place() {
    crate::source_scan::subject::require_defined(
        "named_backends_are_added_in_one_place",
        &["add_named_backend"],
    );
    let needle = concat!(".backends", ".push(");
    let files = crate::source_scan::rust_files("src");
    let test_files = crate::source_scan::out_of_line_test_modules(&files);
    let mut offenders = Vec::new();
    for path in &files {
        if test_files.contains(path) {
            continue;
        }
        let rel = crate::source_scan::rel(path);
        let text = std::fs::read_to_string(path).unwrap();
        let prod = crate::source_scan::prod_mask(&text);
        let hits = text
            .lines()
            .enumerate()
            .filter(|(i, l)| prod[*i] && l.contains(needle))
            .count();
        // `Config::add_named_backend` and `StorageSection::normalize`.
        let limit = match rel.as_str() {
            "src/config/mod.rs" | "src/config_sections.rs" => 1,
            _ => 0,
        };
        if hits > limit {
            offenders.push(format!("{rel}: {hits}"));
        }
    }
    assert!(
        offenders.is_empty(),
        "add a named backend with Config::add_named_backend: {offenders:?}"
    );
}
