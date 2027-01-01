// SPDX-License-Identifier: BUSL-1.1

//! A mapping rule's grant is derived at every read of the users: it ends
//! with its rule, its provider or its link, and no row stores it.

use super::auth_providers::{
    CreateAuthProviderRequest, CreateMappingRuleRequest, SignInSubject, UpdateAuthProviderRequest,
    UpdateMappingRuleRequest,
};
use super::ConfigDb;
use crate::api::admin::row_version::CheckedRow;
use crate::iam::{EmptyIamOutcome, IamIndex, IamState, Permission};

const PASS: &str = "mapped";

fn read_all() -> Vec<Permission> {
    vec![Permission {
        id: 0,
        effect: "Allow".into(),
        actions: vec!["read".into()],
        resources: vec!["*".into()],
        conditions: None,
    }]
}

fn provider_req() -> CreateAuthProviderRequest {
    serde_json::from_value(serde_json::json!({
        "name": "corp", "provider_type": "oidc", "client_id": "c",
        "client_secret": "s", "issuer_url": "https://id.example.com",
    }))
    .unwrap()
}

fn rule(group_id: i64) -> CreateMappingRuleRequest {
    CreateMappingRuleRequest {
        provider_id: None,
        priority: 0,
        match_type: "email_domain".into(),
        match_field: "email".into(),
        match_value: "x.io".into(),
        group_id,
    }
}

/// `corp`, the groups `eng` (read) and `ops`, the rule `x.io -> eng`, and
/// alice signed in (verified email). Returns (eng, ops, rule, provider, alice).
fn setup(db: &ConfigDb) -> (i64, i64, i64, i64, i64) {
    let eng = db.create_group("eng", "", &read_all()).unwrap().id;
    let ops = db.create_group("ops", "", &read_all()).unwrap().id;
    let provider = db.create_auth_provider(&provider_req()).unwrap();
    let rule = db.create_group_mapping_rule(&rule(eng)).unwrap().id;
    let alice = sign_in(db, &provider, "sub-alice", "alice@x.io", true);
    (eng, ops, rule, provider.id, alice)
}

fn sign_in(
    db: &ConfigDb,
    provider: &super::auth_providers::AuthProviderConfig,
    sub: &str,
    email: &str,
    verified: bool,
) -> i64 {
    let claims = serde_json::json!({ "email": email });
    let key = format!("AK{}", sub.replace('-', "").to_uppercase());
    db.test_iam()
        .provision_external_user(
            sub,
            &key,
            "a-usable-secret-0123456789abcdef",
            &SignInSubject::validated_by(provider, sub).unwrap(),
            Some(email),
            None,
            Some(&claims),
            verified,
        )
        .unwrap()
        .0
        .id
}

/// The groups that the published index gives `user` (stored and mapped).
fn published_groups(db: &ConfigDb, user: i64) -> Vec<i64> {
    let IamState::Iam(index) =
        IamIndex::build_bound_state(db.load_iam_snapshot().unwrap(), EmptyIamOutcome::DenyAll)
    else {
        panic!("an IAM index");
    };
    let u = index.get_by_id(user).expect("the user is published");
    let mut groups: Vec<i64> = u.group_ids.iter().chain(u.mapped.ids()).copied().collect();
    groups.sort_unstable();
    groups.dedup();
    groups
}

fn members(db: &ConfigDb) -> i64 {
    db.conn
        .query_row("SELECT count(*) FROM group_members", [], |r| r.get(0))
        .unwrap()
}

/// B-1: a deleted rule ends its grant at the next build, with no sign-in.
#[test]
fn a_deleted_rule_ends_its_grant_at_the_next_publish() {
    let db = ConfigDb::in_memory(PASS).unwrap();
    let (eng, _, rule, _, alice) = setup(&db);
    assert_eq!(published_groups(&db, alice), vec![eng]);
    assert_eq!(members(&db), 0, "no row stores a mapped grant");
    db.delete_group_mapping_rule(&CheckedRow::for_tests(rule))
        .unwrap();
    assert!(published_groups(&db, alice).is_empty(), "the grant stayed");
    assert!(
        db.get_user_by_id(alice).unwrap().enabled,
        "the person stays"
    );
}

/// B-2: a changed rule moves the grant at once.
#[test]
fn a_changed_rule_moves_the_grant_without_a_sign_in() {
    let db = ConfigDb::in_memory(PASS).unwrap();
    let (eng, ops, rule, _, alice) = setup(&db);
    assert_eq!(published_groups(&db, alice), vec![eng]);
    db.update_group_mapping_rule(
        &CheckedRow::for_tests(rule),
        &UpdateMappingRuleRequest {
            group_id: Some(ops),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(published_groups(&db, alice), vec![ops]);
}

/// B-3: a disabled provider, or a link of an old issuer, gives no mapped group.
#[test]
fn a_disabled_provider_gives_no_mapped_group() {
    let db = ConfigDb::in_memory(PASS).unwrap();
    let (eng, _, _, provider, alice) = setup(&db);
    let update = |req: UpdateAuthProviderRequest| {
        db.update_auth_provider(&CheckedRow::for_tests(provider), &req)
            .unwrap();
    };
    update(UpdateAuthProviderRequest {
        enabled: Some(false),
        ..Default::default()
    });
    assert!(published_groups(&db, alice).is_empty(), "disabled provider");
    update(UpdateAuthProviderRequest {
        enabled: Some(true),
        ..Default::default()
    });
    assert_eq!(published_groups(&db, alice), vec![eng]);
    update(UpdateAuthProviderRequest {
        issuer_url: Some("https://new.example.com".into()),
        ..Default::default()
    });
    assert!(
        published_groups(&db, alice).is_empty(),
        "a link of the old issuer"
    );
}

/// An unverified email gives no email-rule group; an admin row stays with the rule gone.
#[test]
fn an_unverified_email_gives_no_email_group_and_an_admin_row_stays() {
    let db = ConfigDb::in_memory(PASS).unwrap();
    let (eng, _, rule, provider, alice) = setup(&db);
    let p = db.get_auth_provider(provider).unwrap();
    let bob = sign_in(&db, &p, "sub-bob", "bob@x.io", false);
    assert!(published_groups(&db, bob).is_empty());
    db.add_user_to_group(eng, alice).unwrap();
    db.delete_group_mapping_rule(&CheckedRow::for_tests(rule))
        .unwrap();
    assert_eq!(
        published_groups(&db, alice),
        vec![eng],
        "the admin row stays"
    );
}

/// B-7: a peer's sign-in syncs its facts; each node derives the groups from its own rules.
#[test]
fn a_peer_applies_its_own_rules_to_a_synced_identity() {
    let dir = tempfile::tempdir().unwrap();
    let (base, local, remote) = (
        dir.path().join("base.db"),
        dir.path().join("local.db"),
        dir.path().join("remote.db"),
    );
    let eng = {
        let db = ConfigDb::open_or_create(&base, PASS).unwrap();
        let eng = db.create_group("eng", "", &read_all()).unwrap().id;
        db.create_auth_provider(&provider_req()).unwrap();
        db.create_group_mapping_rule(&rule(eng)).unwrap();
        db.conn
            .execute("UPDATE sync_state SET sync_generation = 1", [])
            .unwrap();
        eng
    };
    std::fs::copy(&base, &local).unwrap();
    std::fs::copy(&base, &remote).unwrap();
    {
        let r = ConfigDb::open_or_create(&remote, PASS).unwrap();
        let p = r.get_auth_provider_by_name("corp").unwrap().unwrap();
        sign_in(&r, &p, "sub-alice", "alice@x.io", true);
    }
    let l = ConfigDb::open_or_create(&local, PASS).unwrap();
    l.merge_iam_from(&remote, Some(&base), PASS, 0).unwrap();
    let alice = l
        .load_users()
        .unwrap()
        .into_iter()
        .find(|u| u.name.starts_with("sub-alice-"))
        .expect("the peer's user");
    assert!(alice.group_ids.is_empty(), "no stored membership");
    assert_eq!(alice.mapped.ids(), [eng]);
    assert_eq!(members(&l), 0);
}

/// B-10: the v33 step drops every sign-in membership and `origin`, on every
/// file alike, and a merge of stepped files sees no delete.
#[test]
fn the_v33_step_drops_sign_in_memberships_and_their_origin() {
    let dir = tempfile::tempdir().unwrap();
    let paths: Vec<_> = ["base", "local", "remote"]
        .iter()
        .map(|n| dir.path().join(format!("{n}.db")))
        .collect();
    {
        let old = ConfigDb::create_v29_for_test(&paths[0], PASS);
        let g = old.create_group("eng", "", &[]).unwrap();
        for (name, key) in [("dana", "AKDANA000001"), ("erin", "AKERIN000001")] {
            let u = old
                .create_user(name, key, "secret-0123456789abcdef", true, &[])
                .unwrap();
            old.conn
                .execute(
                    "INSERT INTO group_members (group_id, user_id) VALUES (?1, ?2)",
                    [g.id, u.id],
                )
                .unwrap();
        }
        super::step_v29_to_v30(&old.conn).unwrap();
        super::step_v30_to_v31(&old.conn).unwrap();
        old.conn
            .execute(
                "UPDATE group_members SET origin = 'sign-in' WHERE user_id = \
                 (SELECT id FROM users WHERE name = 'erin')",
                [],
            )
            .unwrap();
        super::step_v31_to_v32(&old.conn).unwrap();
        old.conn.pragma_update(None, "user_version", 32).unwrap();
        old.conn
            .execute("UPDATE sync_state SET sync_generation = 1", [])
            .unwrap();
    }
    std::fs::copy(&paths[0], &paths[1]).unwrap();
    std::fs::copy(&paths[0], &paths[2]).unwrap();
    for p in &paths {
        let db = ConfigDb::open_or_create(p, PASS).unwrap();
        let names: Vec<String> = db
            .conn
            .prepare("SELECT u.name FROM group_members m JOIN users u ON u.id = m.user_id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(names, ["dana"], "{}", p.display());
        let origin: i64 = db
            .conn
            .query_row(
                "SELECT count(*) FROM pragma_table_info('group_members') WHERE name = 'origin'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(origin, 0, "{}", p.display());
    }
    let l = ConfigDb::open_or_create(&paths[1], PASS).unwrap();
    let report = l
        .merge_iam_from(&paths[2], Some(&paths[0]), PASS, 0)
        .unwrap();
    assert!(report.conflicts.is_empty(), "{:?}", report.conflicts);
    assert_eq!(members(&l), 1);
    let held: i64 = l
        .conn
        .query_row("SELECT count(*) FROM iam_held_rows", [], |r| r.get(0))
        .unwrap();
    assert_eq!(held, 0);
}
