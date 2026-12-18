// SPDX-License-Identifier: BUSL-1.1

//! Storage identity pin (consolidation P2a): one deployment written as the
//! removed singleton `storage.backend` (converted by `config lint`), as the
//! shorthand, or as `backends[]` with a backend named `default` names its
//! storage the same way. The literals are the values of the singleton
//! release; a change orphans locks, keys or markers.

use crate::config::Config;
use crate::deltaglider::DynEngine;
use crate::storage::encrypting::conversion::{self, ConversionOp, ConversionReply, OpenMode};
use crate::storage::{StorageBackend, StorageBackendExt};
use std::collections::HashMap;

const KEY: &str = "5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a";
const ENC: &str = "{ mode: aes256-gcm-proxy, key: \"5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a\" }";
const S3: &str = "type: s3\n    endpoint: \"http://127.0.0.1:1\"\n    region: fsn1\n    access_key_id: ci-uploader\n    secret_access_key: pin-secret";

/// (a) The storage identity of `releases` and its reference-lock object key.
const IDENTITY: &str = "releases";
const LOCK_KEY: &str =
    "_dgp/locks/reference/56d4f6aa3badc8ff93804a335e65521fe0509a6979c7fe0c39c9f0c64319529d.json";
/// (b) The key id stamped on an object that the backend's key encrypts.
const KEY_ID: &str = "fp-ad0c446338113ef2";
/// (c) The storage identity that a conversion marker of `releases` binds.
const MARKER_IDENTITY: &str = "default\u{0}releases";
/// (d) The capability cache index of the S3 backend (name, definition).
const CAP_NAME: &str = "default";
const S3_DEFINITION: &str = r#"{"type":"s3","endpoint":"http://127.0.0.1:1","region":"fsn1","force_path_style":true,"access_key_id":"ci-uploader","secret_access_key":"pin-secret"}"#;

/// The filesystem forms, with the backend's encryption.
fn fs_forms(dir: &std::path::Path) -> Vec<(&'static str, String)> {
    let d = dir.display();
    vec![
        (
            "singleton",
            format!("storage:\n  backend:\n    type: filesystem\n    path: {d}\n  backend_encryption: {ENC}\n  buckets:\n    releases: {{}}\n"),
        ),
        (
            "shorthand",
            format!("storage:\n  filesystem: {d}\n  backend_encryption: {ENC}\n  buckets:\n    releases: {{}}\n"),
        ),
        (
            "named default",
            format!("storage:\n  backends:\n  - name: default\n    type: filesystem\n    path: {d}\n    encryption: {ENC}\n  buckets:\n    releases: {{}}\n"),
        ),
    ]
}

/// The S3 forms, with a coordination bucket.
fn s3_forms() -> Vec<(&'static str, String)> {
    let tail = "  buckets:\n    releases: {}\nadvanced:\n  config_sync_bucket: dgp-sync\n";
    vec![
        ("singleton", format!("storage:\n  backend:\n    {S3}\n{tail}")),
        (
            "shorthand",
            format!(
                "storage:\n  s3: \"http://127.0.0.1:1\"\n  region: fsn1\n  access_key_id: ci-uploader\n  secret_access_key: pin-secret\n  force_path_style: true\n{tail}"
            ),
        ),
        (
            "named default",
            format!("storage:\n  backends:\n  - name: default\n    {S3}\n{tail}"),
        ),
    ]
}

fn load(form: &str, yaml: &str) -> Config {
    // A removed form loads as `config lint` converts it.
    let text = match crate::config::upgrade::converted_text(yaml) {
        Some(converted) => converted.unwrap_or_else(|e| panic!("{form}: {e}")),
        None => yaml.to_string(),
    };
    Config::from_yaml_str(&text).unwrap_or_else(|e| panic!("{form}: {e}"))
}

#[tokio::test]
async fn lock_key_key_id_and_marker_identity_are_pinned() {
    for (form, yaml) in fs_forms(std::path::Path::new("/unused")) {
        let dir = crate::storage::data_dir();
        let yaml = yaml.replace("/unused", &dir.path().display().to_string());
        let engine = DynEngine::new(&load(form, &yaml), None).await.unwrap();
        engine.create_bucket("releases").await.unwrap();

        // (a)
        let identity = engine.storage().storage_identity("releases");
        assert_eq!(identity, IDENTITY, "{form}: storage identity");
        assert_eq!(
            crate::coordination::reference_lock::lock_object_key(&identity, "v1"),
            LOCK_KEY,
            "{form}: reference-lock object key"
        );

        // (b)
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "releases",
                "photo.jpg",
                b"pin",
                None,
                HashMap::new(),
            )
            .await
            .unwrap();
        let meta = engine
            .storage()
            .get_passthrough_metadata("releases", "", "photo.jpg")
            .await
            .unwrap();
        assert_eq!(
            meta.user_metadata
                .get(crate::storage::encrypting::ENCRYPTION_KEY_ID_KEY)
                .map(String::as_str),
            Some(KEY_ID),
            "{form}: key id"
        );

        // (c) the marker opens at the pinned identity, read from the raw disk.
        let opened = engine
            .storage()
            .conversion(
                "releases",
                ConversionOp::Open {
                    window_secs: 3600,
                    mode: OpenMode::Refresh,
                },
            )
            .await
            .unwrap();
        assert!(
            matches!(opened, ConversionReply::Opened(_)),
            "{form}: {opened:?}"
        );
        let raw = crate::storage::FilesystemBackend::new(crate::storage::marked_root(dir.path()))
            .await
            .unwrap();
        let marker = raw
            .read_conversion_marker("releases")
            .await
            .unwrap()
            .marker
            .expect("a marker");
        let mut ring = crate::storage::encrypting::seal::Keyring::default();
        ring.insert(
            KEY_ID,
            &crate::storage::EncryptionKey::from_hex(KEY).unwrap(),
        );
        assert!(
            conversion::open_fields(&marker.content, &ring, MARKER_IDENTITY).is_some(),
            "{form}: the marker binds {MARKER_IDENTITY:?}"
        );
    }
}

#[test]
fn capability_index_and_coordination_backend_are_pinned() {
    for (form, yaml) in s3_forms() {
        let cfg = load(form, &yaml);
        // (d) a policy bucket's probe group and the default backend's group.
        let groups = crate::coordination::capability::client_writable_s3_backends(&cfg);
        let indexed: Vec<(String, String)> = groups
            .iter()
            .map(|(n, g)| {
                (
                    n.clone(),
                    crate::coordination::capability::fingerprint(&g.backend),
                )
            })
            .collect();
        assert_eq!(
            indexed,
            vec![(CAP_NAME.to_string(), S3_DEFINITION.to_string())],
            "{form}: capability index"
        );
        let name = cfg.default_backend_name();
        assert_eq!(name, CAP_NAME, "{form}: default backend name");
        assert_eq!(
            crate::coordination::capability::fingerprint(cfg.backend_by_name(&name).unwrap()),
            S3_DEFINITION,
            "{form}: default backend definition"
        );
        // (e)
        assert_eq!(
            crate::coordination::capability::fingerprint(cfg.coordination_backend().unwrap()),
            S3_DEFINITION,
            "{form}: coordination backend"
        );
    }
}
