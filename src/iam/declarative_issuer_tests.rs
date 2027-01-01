// SPDX-License-Identifier: BUSL-1.1

//! Full-IAM YAML sign-in links carry the issuer that made them.

use super::*;
use crate::api::admin::row_version::CheckedRow;
use crate::config_db::auth_providers::CreateAuthProviderRequest;
use crate::config_db::{ConfigDbError, Unattended, WriteActor};

const A: &str = "https://idp-a.example.com";
const B: &str = "https://idp-b.example.com";

fn link_yaml(issuer: Option<&str>) -> String {
    let issuer = issuer
        .map(|i| format!("issuer: '{i}'\n"))
        .unwrap_or_default();
    format!("user: dana\nprovider: okta\n{issuer}subject: sub-1\n")
}

/// A DB with provider okta (now at B) and dana, linked to sub-1 under A.
fn db_with_old_link() -> (ConfigDb, i64) {
    let db = ConfigDb::in_memory("test-pass").unwrap();
    let p = db
        .test_iam()
        .create_auth_provider(&CreateAuthProviderRequest {
            name: "okta".parse().unwrap(),
            provider_type: "oidc".into(),
            enabled: true,
            priority: 0,
            display_name: None,
            client_id: Some("cid".into()),
            client_secret: Some("cs".into()),
            issuer_url: Some(A.into()),
            scopes: "openid".into(),
            extra_config: None,
        })
        .unwrap()
        .id;
    let dana = db
        .test_iam()
        .create_external_user("dana", "AKDANA0000000001", "secret-dana-1")
        .unwrap();
    db.create_external_identity(dana.id, p, "sub-1", None, None, None, true)
        .unwrap();
    let req = serde_json::from_value(serde_json::json!({ "issuer_url": B })).unwrap();
    db.test_iam()
        .update_auth_provider(&CheckedRow::for_tests(p), &req)
        .unwrap();
    (db, p)
}

/// The GUI-mode full-IAM import of the DB's own export plus `links`.
fn import_with(db: &ConfigDb, links: Vec<DeclarativeExternalIdentity>) -> ReconcileStats {
    let mut yaml = export_as_declarative_inner(db, true).unwrap();
    yaml.external_identities = links;
    let actor = WriteActor::unattended(Unattended::Replace);
    db.iam_write(&actor, |tx| {
        reconcile_declarative_iam(tx, &yaml, crate::config_sections::IamMode::Gui)
            .map_err(ConfigDbError::Other)
    })
    .unwrap()
}

fn count_links(db: &ConfigDb) -> usize {
    db.list_external_identities().unwrap().len()
}

#[test]
fn a_yaml_link_without_an_issuer_is_refused() {
    let absent = serde_yaml::from_str::<DeclarativeExternalIdentity>(&link_yaml(None));
    assert!(
        absent.is_err(),
        "a link without `issuer` parses: {absent:?}"
    );
    let empty: DeclarativeExternalIdentity = serde_yaml::from_str(&link_yaml(Some(""))).unwrap();
    let (db, _) = db_with_old_link();
    let mut yaml = export_as_declarative_inner(&db, true).unwrap();
    yaml.external_identities = vec![empty];
    let err = preview_declarative_iam(&db, &yaml).unwrap_err();
    assert!(err.contains("no issuer"), "{err}");
}

#[test]
fn an_import_that_changes_only_the_issuer_adds_a_link() {
    let (db, p) = db_with_old_link();
    let exported = export_as_declarative_inner(&db, true)
        .unwrap()
        .external_identities;
    assert_eq!(exported.len(), 1);
    let at_b: DeclarativeExternalIdentity = serde_yaml::from_str(&link_yaml(Some(B))).unwrap();
    let stats = import_with(&db, vec![at_b]);
    assert_eq!(stats.external_identities_applied, 1);
    assert_eq!(count_links(&db), 2, "a new link; the old one stays");
    let dana = db.find_link_for_tests(p, "sub-1").unwrap().unwrap().user_id;
    assert_eq!(db.get_user_by_id(dana).unwrap().name, "dana");
    let slash: DeclarativeExternalIdentity =
        serde_yaml::from_str(&link_yaml(Some(&format!("{B}/")))).unwrap();
    let again = import_with(&db, vec![slash]);
    assert_eq!(
        again.external_identities_applied, 0,
        "`B/` and `B` are one link"
    );
    assert_eq!(count_links(&db), 2);
    let spaced: DeclarativeExternalIdentity =
        serde_yaml::from_str(&link_yaml(Some(&format!(" {B} ")))).unwrap();
    let spaced = import_with(&db, vec![spaced]);
    assert_eq!(
        spaced.external_identities_applied, 0,
        "` B ` and `B` are one link"
    );
    assert_eq!(count_links(&db), 2);
    let round_trip = import_with(
        &db,
        export_as_declarative_inner(&db, true)
            .unwrap()
            .external_identities,
    );
    assert_eq!(
        round_trip.external_identities_applied, 0,
        "the export is stored as-is"
    );
}
