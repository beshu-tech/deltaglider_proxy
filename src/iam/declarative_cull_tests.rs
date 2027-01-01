// SPDX-License-Identifier: BUSL-1.1

//! The reconcile deletes an external user only when a login of an enabled
//! provider can rebuild it, judged against the providers the YAML declares.

use super::{
    preview_declarative_iam_at_boot, reconcile_declarative_iam, reconcile_declarative_iam_at_boot,
    DeclarativeAuthProvider, DeclarativeGroup, DeclarativeIam, DeclarativeMappingRule,
};
use crate::config_db::auth_providers::{CreateAuthProviderRequest, CreateMappingRuleRequest};
use crate::config_db::ConfigDb;
use crate::config_sections::IamMode;
use crate::iam::external_auth::{mapping, types::ExternalIdentityInfo};

/// alice signed in through the enabled provider `corp`; the rule gave her `admins`.
fn setup() -> ConfigDb {
    let db = ConfigDb::in_memory("cull").unwrap();
    let admins = db.test_iam().create_group("admins", "", &[]).unwrap().0;
    let req: CreateAuthProviderRequest = serde_json::from_value(serde_json::json!({
        "name": "corp", "provider_type": "oidc", "client_id": "c",
        "client_secret": "s", "issuer_url": "https://id.example.com",
    }))
    .unwrap();
    let provider = db.create_auth_provider(&req).unwrap();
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
    let (user, _) = db
        .test_iam()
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
    let rules = db.load_group_mapping_rules().unwrap();
    let rules = mapping::filter_rules_for_email_verification(&rules, &alice);
    let groups = mapping::evaluate_mappings(&rules, &alice, provider.id);
    db.test_iam()
        .add_sign_in_memberships(user.id, &groups)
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

/// An apply that disables or removes the provider keeps its users.
#[test]
fn an_apply_that_disables_or_removes_the_provider_keeps_its_users() {
    for enabled in [Some(false), None] {
        let db = setup();
        reconcile_declarative_iam(&db.test_iam(), &yaml(enabled), IamMode::Declarative).unwrap();
        assert!(kept(&db, "alice"), "provider in YAML: {enabled:?}");
    }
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

/// A provider that stays enabled lets a login rebuild the user: it is deleted.
#[test]
fn an_apply_that_keeps_the_provider_deletes_a_user_a_login_rebuilds() {
    let db = setup();
    reconcile_declarative_iam(&db.test_iam(), &yaml(Some(true)), IamMode::Declarative).unwrap();
    assert!(!kept(&db, "alice"));
}

/// An external user with no sign-in link is kept: no login rebuilds it.
#[test]
fn an_external_user_with_no_identity_is_kept() {
    let db = setup();
    db.test_iam()
        .create_external_user("bob", "AKBOB00000000000", "sb")
        .unwrap();
    reconcile_declarative_iam(&db.test_iam(), &yaml(Some(true)), IamMode::Declarative).unwrap();
    assert!(kept(&db, "bob"));
}
