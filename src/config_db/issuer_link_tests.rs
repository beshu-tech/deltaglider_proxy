// SPDX-License-Identifier: BUSL-1.1

//! A sign-in link acts only for the issuer that made it.

use super::auth_providers::{AuthProviderConfig, CreateAuthProviderRequest};
use super::restore::{BackupUser, IamBackup, IamRestoreMode};
use super::{ConfigDb, ConfigDbError};
use crate::api::admin::row_version::CheckedRow;
use std::path::Path;

const PASS: &str = "test-pass";
const A: &str = "https://idp-a.example.com";
const B: &str = "https://idp-b.example.com";

fn provider(db: &ConfigDb, issuer: &str) -> i64 {
    db.create_auth_provider(&CreateAuthProviderRequest {
        name: "okta".parse().unwrap(),
        provider_type: "oidc".into(),
        enabled: true,
        priority: 0,
        display_name: None,
        client_id: Some("cid".into()),
        client_secret: None,
        issuer_url: Some(issuer.into()),
        scopes: "openid".into(),
        extra_config: None,
    })
    .unwrap()
    .id
}

fn ext_user(db: &ConfigDb, name: &str, key: &str) -> i64 {
    db.create_external_user(name, key, "secret").unwrap().id
}

/// A link of `sub` made by a sign-in through the provider as it is now.
fn link(db: &ConfigDb, user: i64, p: i64, sub: &str) {
    db.create_external_identity(user, p, sub, None, None, None, true)
        .unwrap();
}

/// The user that a token of the provider's current issuer with `sub` signs in as.
fn signs_in_as(db: &ConfigDb, p: i64, sub: &str) -> Option<i64> {
    db.find_link_for_tests(p, sub).unwrap().map(|l| l.user_id)
}

fn edit(
    db: &ConfigDb,
    p: i64,
    body: serde_json::Value,
) -> Result<AuthProviderConfig, ConfigDbError> {
    db.update_auth_provider(
        &CheckedRow::for_tests(p),
        &serde_json::from_value(body).unwrap(),
    )
}

/// (subject, issuer) of every link, sorted.
fn link_issuers(db: &ConfigDb) -> Vec<(String, String)> {
    let mut stmt = db
        .conn
        .prepare("SELECT external_sub, issuer FROM external_identities ORDER BY external_sub")
        .unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn set_issuer(db: &ConfigDb, p: i64, issuer: &str) {
    edit(db, p, serde_json::json!({ "issuer_url": issuer })).unwrap();
}

#[test]
fn an_issuer_change_makes_the_old_links_inert() {
    let db = ConfigDb::in_memory(PASS).unwrap();
    let p = provider(&db, A);
    let alice = ext_user(&db, "alice", "AKALICE000000001");
    link(&db, alice, p, "sub-1");
    assert_eq!(signs_in_as(&db, p, "sub-1"), Some(alice));
    set_issuer(&db, p, B);
    assert_eq!(
        signs_in_as(&db, p, "sub-1"),
        None,
        "sub-1 of B is not alice"
    );
    assert_eq!(
        db.list_external_identities().unwrap().len(),
        1,
        "the link stays"
    );
}

#[test]
fn a_sign_in_after_an_issuer_change_is_a_first_login() {
    let db = ConfigDb::in_memory(PASS).unwrap();
    let p = provider(&db, A);
    let alice = ext_user(&db, "alice", "AKALICE000000001");
    link(&db, alice, p, "sub-1");
    set_issuer(&db, p, B);
    assert_eq!(signs_in_as(&db, p, "sub-1"), None);
    let newcomer = ext_user(&db, "sub-1-of-b", "AKNEW00000000001");
    link(&db, newcomer, p, "sub-1");
    assert_eq!(signs_in_as(&db, p, "sub-1"), Some(newcomer));
    set_issuer(&db, p, A);
    assert_eq!(
        signs_in_as(&db, p, "sub-1"),
        Some(alice),
        "A's link is untouched"
    );
}

#[test]
fn an_issuer_revert_reactivates_only_the_first_issuers_links() {
    let db = ConfigDb::in_memory(PASS).unwrap();
    let p = provider(&db, A);
    let alice = ext_user(&db, "alice", "AKALICE000000001");
    link(&db, alice, p, "sub-1");
    set_issuer(&db, p, B);
    let bob = ext_user(&db, "bob", "AKBOB00000000001");
    link(&db, bob, p, "sub-2");
    set_issuer(&db, p, &format!("{A}/"));
    assert_eq!(signs_in_as(&db, p, "sub-1"), Some(alice));
    assert_eq!(
        signs_in_as(&db, p, "sub-2"),
        None,
        "B's link is inert under A"
    );
}

#[test]
fn keep_links_moves_only_this_providers_old_issuer_links() {
    let db = ConfigDb::in_memory(PASS).unwrap();
    let p = provider(&db, A);
    let other = db
        .create_auth_provider(&CreateAuthProviderRequest {
            name: "corp".parse().unwrap(),
            provider_type: "oidc".into(),
            enabled: true,
            priority: 0,
            display_name: None,
            client_id: Some("cid".into()),
            client_secret: None,
            issuer_url: Some(A.into()),
            scopes: "openid".into(),
            extra_config: None,
        })
        .unwrap()
        .id;
    let alice = ext_user(&db, "alice", "AKALICE000000001");
    let carol = ext_user(&db, "carol", "AKCAROL000000001");
    link(&db, alice, p, "sub-1");
    link(&db, carol, other, "sub-3");
    set_issuer(&db, p, "https://idp-c.example.com");
    let dave = ext_user(&db, "dave", "AKDAVE0000000001");
    link(&db, dave, p, "sub-4");
    set_issuer(&db, p, A);
    edit(
        &db,
        p,
        serde_json::json!({ "issuer_url": B, "keep_links": true }),
    )
    .unwrap();
    assert_eq!(signs_in_as(&db, p, "sub-1"), Some(alice), "moved to B");
    assert_eq!(signs_in_as(&db, p, "sub-4"), None, "C's link stays on C");
    assert_eq!(
        signs_in_as(&db, other, "sub-3"),
        Some(carol),
        "another provider"
    );
    let issuers = link_issuers(&db);
    assert!(issuers.contains(&("sub-3".into(), A.into())), "{issuers:?}");
    assert!(
        issuers.contains(&("sub-4".into(), "https://idp-c.example.com".into())),
        "{issuers:?}"
    );
}

#[test]
fn keep_links_with_a_conflict_is_refused() {
    let db = ConfigDb::in_memory(PASS).unwrap();
    let p = provider(&db, A);
    let alice = ext_user(&db, "alice", "AKALICE000000001");
    link(&db, alice, p, "sub-1");
    set_issuer(&db, p, B);
    let newcomer = ext_user(&db, "newcomer", "AKNEW00000000001");
    link(&db, newcomer, p, "sub-1");
    set_issuer(&db, p, A);
    let err = edit(
        &db,
        p,
        serde_json::json!({ "issuer_url": B, "keep_links": true }),
    )
    .unwrap_err();
    assert!(
        matches!(err, ConfigDbError::Refused(ref m) if m.contains("newcomer")),
        "{err}"
    );
    let now = db.get_auth_provider(p).unwrap();
    assert_eq!(now.issuer_url.as_deref(), Some(A), "nothing written");
    assert_eq!(signs_in_as(&db, p, "sub-1"), Some(alice));
}

fn open(p: &Path) -> ConfigDb {
    ConfigDb::open_or_create(p, PASS).unwrap()
}

#[test]
fn a_peer_issuer_change_leaves_local_links_on_their_issuer() {
    let dir = tempfile::tempdir().unwrap();
    let (base, local, remote) = (
        dir.path().join("base.db"),
        dir.path().join("local.db"),
        dir.path().join("remote.db"),
    );
    let (p, alice) = {
        let db = open(&base);
        let p = provider(&db, A);
        let alice = ext_user(&db, "alice", "AKALICE000000001");
        link(&db, alice, p, "sub-1");
        db.conn
            .execute("UPDATE sync_state SET sync_generation = 1", [])
            .unwrap();
        (p, alice)
    };
    std::fs::copy(&base, &local).unwrap();
    std::fs::copy(&base, &remote).unwrap();
    set_issuer(&open(&remote), p, B);
    let report = open(&local)
        .merge_iam_from(&remote, Some(&base), PASS, 0)
        .unwrap();
    let l = open(&local);
    assert_eq!(
        l.get_auth_provider(p).unwrap().issuer_url.as_deref(),
        Some(B)
    );
    assert_eq!(signs_in_as(&l, p, "sub-1"), None, "the link stays on A");
    assert!(
        report.stale_user_ids.contains(&alice),
        "sessions end: {report:?}"
    );
}

#[test]
fn a_merge_restore_onto_a_provider_of_another_issuer_attaches_no_active_link() {
    let db = ConfigDb::in_memory(PASS).unwrap();
    let p = provider(&db, B);
    let backup = IamBackup {
        version: 2,
        users: vec![BackupUser {
            uid: Some("e-0123456789abcdef0123456789abcdef".into()),
            id: 1,
            name: "dana".into(),
            access_key_id: "AKDANA0000000001".into(),
            secret_access_key: "secret".into(),
            enabled: true,
            permissions: vec![],
            group_ids: vec![],
            auth_source: "external".into(),
        }],
        groups: vec![],
        provider_uids: Default::default(),
        keep_external_memberships: false,
        auth_providers: vec![AuthProviderConfig {
            id: 9,
            name: "okta".parse().unwrap(),
            provider_type: "oidc".into(),
            enabled: true,
            priority: 0,
            display_name: None,
            client_id: Some("cid".into()),
            client_secret: None,
            issuer_url: Some(A.into()),
            scopes: "openid".into(),
            extra_config: None,
            created_at: String::new(),
            updated_at: String::new(),
        }],
        mapping_rules: vec![],
        external_identities: vec![serde_json::from_value(serde_json::json!({
            "id": 4, "user_id": 1, "provider_id": 9, "external_sub": "sub-d",
            "email": null, "display_name": null, "last_login": null,
            "raw_claims": null, "created_at": ""
        }))
        .unwrap()],
    };
    db.restore_iam(&backup, IamRestoreMode::Merge, None, None)
        .unwrap();
    assert_eq!(db.list_external_identities().unwrap().len(), 1, "restored");
    assert_eq!(
        signs_in_as(&db, p, "sub-d"),
        None,
        "A's link is inert under B"
    );
}

/// The upgrade binds each link to its claims' `iss`, else to its provider's issuer.
#[test]
fn the_upgrade_binds_each_link_to_the_issuer_of_its_last_sign_in() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("deltaglider_config.db");
    {
        let old = ConfigDb::create_v29_for_test(&path, PASS);
        old.conn
            .execute(
                "INSERT INTO auth_providers (id, name, provider_type, issuer_url) \
                 VALUES (1, 'okta', 'oidc', ?1)",
                [format!("{B}/")],
            )
            .unwrap();
        for (i, claims) in [
            Some(format!(r#"{{"iss":"{A}/"}}"#)),
            Some(format!(r#"{{"iss":"{B}"}}"#)),
            None,
            Some("not json".to_string()),
            Some(r#"{"iss":""}"#.to_string()),
        ]
        .into_iter()
        .enumerate()
        {
            let u = old
                .create_user(
                    &format!("u{i}"),
                    &format!("AKUSER00000000{i:02}"),
                    "s",
                    true,
                    &[],
                )
                .unwrap();
            old.conn
                .execute(
                    "INSERT INTO external_identities (user_id, provider_id, external_sub, raw_claims) \
                     VALUES (?1, 1, ?2, ?3)",
                    rusqlite::params![u.id, format!("sub-{i}"), claims],
                )
                .unwrap();
        }
    }
    let db = ConfigDb::open_or_create(&path, PASS).unwrap();
    let got = link_issuers(&db);
    let want: Vec<(String, String)> = [A, B, B, B, B]
        .iter()
        .enumerate()
        .map(|(i, iss)| (format!("sub-{i}"), iss.to_string()))
        .collect();
    assert_eq!(got, want);
    assert!(
        signs_in_as(&db, 1, "sub-0").is_none(),
        "the link of A is inert under B"
    );
    assert!(
        signs_in_as(&db, 1, "sub-1").is_some() && signs_in_as(&db, 1, "sub-2").is_some(),
        "a trailing `/` finds its link"
    );
}

/// A failed provider read rebuilds nothing: no session ends, and the issuer
/// memory stays, so the next good read still sees the issuer change.
#[test]
fn a_failed_provider_read_keeps_the_sessions_and_the_issuer_memory() {
    use crate::iam::external_auth::ExternalAuthManager;
    use crate::session::{AuthMethod, SessionKind, SessionStore};
    let db = ConfigDb::in_memory(PASS).unwrap();
    let p = provider(&db, A);
    let sessions = std::sync::Arc::new(SessionStore::new());
    let mgr = ExternalAuthManager::new(sessions.clone());
    assert_eq!(mgr.rebuild_from_db(&db, "test"), Some(1));
    let okta = sessions.create_session(
        None,
        AuthMethod::External {
            provider_name: "okta".into(),
            user: crate::iam::user_ref::UserRef::bound_for_tests(1),
        },
        SessionKind::S3BrowserLift,
    );
    db.conn
        .execute(
            "UPDATE auth_providers SET priority = 'x' WHERE id = ?1",
            [p],
        )
        .unwrap();
    assert_eq!(mgr.rebuild_from_db(&db, "test"), None, "the read fails");
    assert!(sessions.validate(&okta, None), "a failed read ends nothing");
    db.conn
        .execute(
            "UPDATE auth_providers SET priority = 0, issuer_url = ?2 WHERE id = ?1",
            rusqlite::params![p, B],
        )
        .unwrap();
    assert_eq!(mgr.rebuild_from_db(&db, "test"), Some(1));
    assert!(
        !sessions.validate(&okta, None),
        "the issuer change still ends it"
    );
}
