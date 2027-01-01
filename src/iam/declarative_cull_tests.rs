// SPDX-License-Identifier: BUSL-1.1

//! The reconcile keeps an external user while a provider that the YAML
//! declares can sign it in; one with no such link is deleted.

use super::{
    preview_declarative_iam_at_boot, reconcile_declarative_iam, reconcile_declarative_iam_at_boot,
    DeclarativeAuthProvider, DeclarativeGroup, DeclarativeIam, DeclarativeMappingRule,
};
use crate::config_db::auth_providers::{CreateAuthProviderRequest, CreateMappingRuleRequest};
use crate::config_db::ConfigDb;
use crate::config_sections::IamMode;
use crate::iam::external_auth::types::ExternalIdentityInfo;

/// alice signed in through the enabled provider `corp`; the rule gave her `admins`.
fn setup() -> ConfigDb {
    let db = ConfigDb::in_memory("cull").unwrap();
    let admins = db.test_iam().create_group("admins", "", &[]).unwrap().0;
    let req: CreateAuthProviderRequest = serde_json::from_value(serde_json::json!({
        "name": "corp", "provider_type": "oidc", "client_id": "c",
        "client_secret": "s", "issuer_url": "https://id.example.com",
    }))
    .unwrap();
    let provider = db.test_iam().create_auth_provider(&req).unwrap();
    db.test_iam()
        .create_group_mapping_rule(&CreateMappingRuleRequest {
            provider_id: None,
            priority: 0,
            match_type: "email_domain".into(),
            match_field: "email".into(),
            match_value: "x.io".into(),
            group_id: admins.id,
        })
        .unwrap();
    let alice = ExternalIdentityInfo {
        subject: "sub-alice".into(),
        email: Some("alice@x.io".into()),
        email_verified: true,
        name: None,
        groups: vec![],
        raw_claims: serde_json::json!({"email": "alice@x.io"}),
    };
    db.test_iam()
        .provision_external_user(
            "alice",
            "AKALICE0000000000",
            "sa",
            &crate::config_db::auth_providers::SignInSubject::validated_by(&provider, "sub-alice")
                .unwrap(),
            Some("alice@x.io"),
            None,
            Some(&alice.raw_claims),
            true,
        )
        .unwrap();
    db
}

/// The YAML: `admins`, the rule, and `corp` with `enabled` (None: no provider).
fn yaml(enabled: Option<bool>) -> DeclarativeIam {
    DeclarativeIam {
        users: vec![],
        groups: vec![DeclarativeGroup {
            name: "admins".into(),
            description: String::new(),
            permissions: vec![],
        }],
        auth_providers: enabled
            .map(|on| {
                serde_yaml::from_str::<DeclarativeAuthProvider>(&format!(
                    "{{name: corp, provider_type: oidc, enabled: {on}, client_id: c, \
                     client_secret: s, issuer_url: 'https://id.example.com'}}"
                ))
                .unwrap()
            })
            .into_iter()
            .collect(),
        mapping_rules: vec![serde_yaml::from_str::<DeclarativeMappingRule>(
            "{match_type: email_domain, match_value: x.io, group: admins}",
        )
        .unwrap()],
        external_identities: vec![],
    }
}

/// A sign-in names its user `<display name>-<tag>`.
fn kept(db: &ConfigDb, name: &str) -> bool {
    let tagged = format!("{name}-");
    db.load_users()
        .unwrap()
        .into_iter()
        .any(|u| u.name == name || u.name.starts_with(&tagged))
}

/// alice's mapped groups, from her link.
fn mapped_of_alice(db: &ConfigDb) -> Vec<i64> {
    let users = db.load_users().unwrap();
    let alice = users.iter().find(|u| u.name.starts_with("alice-")).unwrap();
    alice.mapped.ids().to_vec()
}

/// An apply and a start with the same YAML keep a signed-in user with no
/// direct grant: a delete would give the person a new key at each sign-in.
#[test]
fn an_apply_and_a_start_keep_a_linked_user_with_no_direct_grant() {
    let db = setup();
    assert_eq!(mapped_of_alice(&db).len(), 1, "the rule gives admins");
    reconcile_declarative_iam(&db.test_iam(), &yaml(Some(true)), IamMode::Declarative).unwrap();
    assert!(kept(&db, "alice"), "the apply deleted the signed-in user");
    let (diff, _) = preview_declarative_iam_at_boot(&db, &yaml(Some(true))).unwrap();
    assert!(
        diff.users_to_delete.is_empty(),
        "{:?}",
        diff.users_to_delete
    );
    reconcile_declarative_iam_at_boot(&db.test_iam(), &yaml(Some(true))).unwrap();
    assert!(kept(&db, "alice"), "the start deleted the signed-in user");
    assert_eq!(mapped_of_alice(&db).len(), 1);
}

/// An apply that disables the provider keeps its users with no mapped group.
#[test]
fn an_apply_that_disables_the_provider_keeps_its_users() {
    let db = setup();
    reconcile_declarative_iam(&db.test_iam(), &yaml(Some(false)), IamMode::Declarative).unwrap();
    assert!(kept(&db, "alice"));
    assert!(
        mapped_of_alice(&db).is_empty(),
        "a disabled provider gives no group"
    );
}

/// The boot preview and the boot reconcile judge the same way.
#[test]
fn the_boot_reconcile_keeps_the_users_of_a_disabled_provider() {
    let db = setup();
    let (diff, _) = preview_declarative_iam_at_boot(&db, &yaml(Some(false))).unwrap();
    assert!(
        diff.users_to_delete.is_empty(),
        "{:?}",
        diff.users_to_delete
    );
    reconcile_declarative_iam_at_boot(&db.test_iam(), &yaml(Some(false))).unwrap();
    assert!(kept(&db, "alice"));
}

/// A removed provider deletes its users that hold nothing an admin gave.
#[test]
fn a_removed_provider_deletes_its_users_with_no_stored_grant() {
    let db = setup();
    let (diff, _) = preview_declarative_iam_at_boot(&db, &yaml(None)).unwrap();
    assert_eq!(diff.local_user_delete_count(), 0, "a benign delete");
    reconcile_declarative_iam(&db.test_iam(), &yaml(None), IamMode::Declarative).unwrap();
    assert!(!kept(&db, "alice"));
}

/// A user with no link and a stored grant: an attended apply deletes it and
/// lists the grant; the start refuses.
#[test]
fn a_user_with_no_link_and_a_stored_grant_is_listed_and_refused_at_start() {
    let db = setup();
    let bob = db
        .test_iam()
        .create_external_user("bob", "AKBOB00000000000", "sb")
        .unwrap();
    let admins = db.load_groups().unwrap()[0].id;
    db.test_iam()
        .add_user_to_group(
            &crate::api::admin::row_version::CheckedRow::for_tests(admins),
            bob.id,
        )
        .unwrap();
    let (diff, _) = preview_declarative_iam_at_boot(&db, &yaml(Some(true))).unwrap();
    assert_eq!(diff.local_user_delete_count(), 1, "the start guard refuses");
    let refused = reconcile_declarative_iam_at_boot(&db.test_iam(), &yaml(Some(true)));
    assert!(refused.is_err_and(|e| e.contains("bob")));
    assert!(kept(&db, "bob"));
    let stats =
        reconcile_declarative_iam(&db.test_iam(), &yaml(Some(true)), IamMode::Declarative).unwrap();
    assert!(!kept(&db, "bob"));
    assert_eq!(
        stats.external_grants_stripped,
        vec!["user 'bob': group(s) admins".to_string()]
    );
    assert!(kept(&db, "alice"));
}

/// An external user with no link and nothing an admin gave is deleted.
#[test]
fn an_external_user_with_no_link_is_deleted() {
    let db = setup();
    db.test_iam()
        .create_external_user("bob", "AKBOB00000000000", "sb")
        .unwrap();
    reconcile_declarative_iam(&db.test_iam(), &yaml(Some(true)), IamMode::Declarative).unwrap();
    assert!(!kept(&db, "bob"));
    assert!(kept(&db, "alice"));
}
