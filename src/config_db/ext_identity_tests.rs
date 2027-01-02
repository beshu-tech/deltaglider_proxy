// SPDX-License-Identifier: BUSL-1.1

//! A user that a sign-in creates takes its uid and its name from the sign-in
//! link (provider, issuer, subject), so one person is one user on every node.

use super::super::auth_providers::{CreateAuthProviderRequest, SignInSubject};
use super::*;
use std::path::PathBuf;

const PASS: &str = "shared-key";
const PROVIDER_UID: &str = "0123456789abcdef0123456789abcdef";

/// A DB with the provider `corp`, whose uid is the same on every node.
fn node(path: &Path) -> ConfigDb {
    let db = ConfigDb::open_or_create(path, PASS).unwrap();
    let req: CreateAuthProviderRequest = serde_json::from_value(serde_json::json!({
        "name": "corp", "provider_type": "oidc", "client_id": "c",
        "client_secret": "s", "issuer_url": "https://id.example.com",
    }))
    .unwrap();
    let p = db.create_auth_provider(&req).unwrap();
    db.conn
        .execute(
            "UPDATE auth_providers SET uid = ?1 WHERE id = ?2",
            rusqlite::params![PROVIDER_UID, p.id],
        )
        .unwrap();
    db
}

fn subject(db: &ConfigDb, sub: &str) -> SignInSubject {
    let p = db.get_auth_provider_by_name("corp").unwrap().unwrap();
    SignInSubject::validated_by(&p, sub).unwrap()
}

/// The first sign-in of `sub` with the display name `display`.
fn sign_in(db: &ConfigDb, sub: &str, display: &str) -> Result<crate::iam::IamUser, ConfigDbError> {
    let s = subject(db, sub);
    let ak = crate::iam::keygen::generate_access_key_id();
    db.test_iam()
        .provision_external_user(
            display,
            &ak,
            "secret-0001",
            &s,
            None,
            Some(display),
            None,
            true,
        )
        .map(|(u, _)| u)
}

fn user_of(db: &ConfigDb, sub: &str) -> (String, String) {
    let link = db
        .find_external_identity(&subject(db, sub))
        .unwrap()
        .unwrap();
    let u = db.get_user_by_id(link.user_id).unwrap();
    let uid: String = db
        .conn
        .query_row("SELECT uid FROM users WHERE id = ?1", [u.id], |r| r.get(0))
        .unwrap();
    (uid, u.name)
}

/// Two people with one display name, signed in in both orders on two nodes:
/// each person has the same uid and name on both, and the names differ.
#[test]
fn a_sign_in_name_is_a_function_of_the_identity() {
    let dir = tempfile::tempdir().unwrap();
    let a = node(&dir.path().join("a.db"));
    let b = node(&dir.path().join("b.db"));
    sign_in(&a, "sub-1", "John Smith").unwrap();
    sign_in(&a, "sub-2", "John Smith").unwrap();
    sign_in(&b, "sub-2", "John Smith").unwrap();
    sign_in(&b, "sub-1", "John Smith").unwrap();
    assert_eq!(user_of(&a, "sub-1"), user_of(&b, "sub-1"));
    assert_eq!(user_of(&a, "sub-2"), user_of(&b, "sub-2"));
    assert_ne!(user_of(&a, "sub-1").1, user_of(&a, "sub-2").1);
    assert!(user_of(&a, "sub-1").1.starts_with("John-Smith-"));
}

/// One person signs in first on two nodes: the merge holds one user with one link.
#[test]
fn one_person_signed_in_on_two_nodes_is_one_user() {
    let dir = tempfile::tempdir().unwrap();
    let base: PathBuf = dir.path().join("base.db");
    {
        let db = node(&base);
        db.conn
            .execute("UPDATE sync_state SET sync_generation = 1", [])
            .unwrap();
    }
    let (local, remote) = (dir.path().join("l.db"), dir.path().join("r.db"));
    std::fs::copy(&base, &local).unwrap();
    std::fs::copy(&base, &remote).unwrap();
    let l = ConfigDb::open_or_create(&local, PASS).unwrap();
    let r = ConfigDb::open_or_create(&remote, PASS).unwrap();
    sign_in(&l, "sub-jane", "Jane").unwrap();
    sign_in(&r, "sub-jane", "Jane").unwrap();
    drop(r);
    l.merge_iam_from(&remote, Some(&base), PASS, 0).unwrap();
    let users = l.load_users().unwrap();
    assert_eq!(
        users.len(),
        1,
        "{:?}",
        users.iter().map(|u| &u.name).collect::<Vec<_>>()
    );
    assert!(users[0].enabled);
    assert_eq!(l.list_external_identities().unwrap().len(), 1);
}

/// A sign-in-created row that lost its link (its provider was removed and
/// created again) is the person's row: the next sign-in links it again.
#[test]
fn a_row_with_no_link_is_re_attached_at_the_next_sign_in() {
    let dir = tempfile::tempdir().unwrap();
    let db = node(&dir.path().join("a.db"));
    let first = sign_in(&db, "sub-jane", "Jane").unwrap();
    db.conn
        .execute("DELETE FROM external_identities", [])
        .unwrap();
    let again = sign_in(&db, "sub-jane", "Jane").unwrap();
    assert_eq!(again.id, first.id);
    assert_eq!(db.load_users().unwrap().len(), 1);
}

/// Another row that holds the person's uid, or the person's name, refuses the sign-in.
#[test]
fn a_held_identity_or_name_refuses_the_sign_in() {
    let dir = tempfile::tempdir().unwrap();
    let db = node(&dir.path().join("a.db"));
    let jane = sign_in(&db, "sub-jane", "Jane").unwrap();
    // The row keeps another link: it is not the person's row to re-attach.
    db.conn
        .execute(
            "UPDATE external_identities SET external_sub = 'sub-other'",
            [],
        )
        .unwrap();
    assert!(matches!(
        sign_in(&db, "sub-jane", "Jane"),
        Err(ConfigDbError::Refused(_))
    ));
    // A local user with the person's tagged name: refused, never a suffix.
    db.conn.execute("DELETE FROM users", []).unwrap();
    db.test_iam()
        .create_user(&jane.name, "AKLOCAL000000001", "secret-0002", true, &[])
        .unwrap();
    assert!(matches!(
        sign_in(&db, "sub-jane", "Jane"),
        Err(ConfigDbError::Refused(_))
    ));
}

/// The upgrade to v33 deletes every sign-in-created user, with its links,
/// grants and memberships, on any file it opens; local users stay, and a
/// local key in the revocation namespace (`ext:`) becomes a stand-in key.
#[test]
fn the_v33_step_deletes_external_users() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v29.db");
    {
        let old = ConfigDb::create_v29_for_test(&path, PASS);
        old.conn
            .execute_batch(
                "INSERT INTO auth_providers (id, name, provider_type, issuer_url) \
                   VALUES (1, 'corp', 'oidc', 'https://id.example.com');
                 INSERT INTO groups (id, name) VALUES (1, 'admins');
                 INSERT INTO users (id, name, access_key_id, secret_access_key, auth_source) VALUES
                   (1, 'dana', 'AKDANA0000000001', 'sd', 'local'),
                   (2, 'jane', 'AKJANE0000000001', 'sj', 'external'),
                   (3, 'odd', 'ext:e-0123', 'so', 'local');
                 INSERT INTO external_identities (user_id, provider_id, external_sub) VALUES (2, 1, 'sub-jane');
                 INSERT INTO group_members (group_id, user_id) VALUES (1, 1), (1, 2);
                 INSERT INTO permissions (user_id, actions, resources) VALUES (2, '[\"read\"]', '[\"*\"]');
                 INSERT INTO session_revocations (identity, revoked_since) VALUES ('corp:2', 1);",
            )
            .unwrap();
    }
    let db = ConfigDb::open_or_create(&path, PASS).unwrap();
    let users = db.load_users().unwrap();
    let names: Vec<&str> = users.iter().map(|u| u.name.as_str()).collect();
    assert_eq!(names, vec!["dana", "odd"]);
    let odd = users.iter().find(|u| u.name == "odd").unwrap();
    assert!(
        odd.access_key_id.starts_with("DISABLED-DUPLICATE-"),
        "{}",
        odd.access_key_id
    );
    let count = |sql: &str| -> i64 { db.conn.query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(count("SELECT count(*) FROM external_identities"), 0);
    assert_eq!(count("SELECT count(*) FROM permissions"), 0);
    assert_eq!(count("SELECT count(*) FROM group_members"), 1);
    assert_eq!(count("SELECT count(*) FROM session_revocations"), 0);
    assert_eq!(count("SELECT count(*) FROM user_bindings"), 2);
}

/// Two users that share an access key after a merge: the loser gets a stand-in
/// key and keeps its `enabled` value (the merge never writes `enabled`, so
/// `enabled = 0` always means a ban).
#[test]
fn a_merge_never_writes_enabled() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("base.db");
    {
        let db = ConfigDb::open_or_create(&base, PASS).unwrap();
        db.conn
            .execute("UPDATE sync_state SET sync_generation = 1", [])
            .unwrap();
    }
    let (local, remote) = (dir.path().join("l.db"), dir.path().join("r.db"));
    std::fs::copy(&base, &local).unwrap();
    std::fs::copy(&base, &remote).unwrap();
    let l = ConfigDb::open_or_create(&local, PASS).unwrap();
    let r = ConfigDb::open_or_create(&remote, PASS).unwrap();
    l.test_iam()
        .create_user("x", "AKSHARED00000001", "sx", true, &[])
        .unwrap();
    r.test_iam()
        .create_user("y", "AKSHARED00000001", "sy", true, &[])
        .unwrap();
    drop(r);
    l.merge_iam_from(&remote, Some(&base), PASS, 0).unwrap();
    let users = l.load_users().unwrap();
    assert_eq!(users.len(), 2);
    let loser = users
        .iter()
        .find(|u| u.access_key_id != "AKSHARED00000001")
        .unwrap();
    assert!(loser.access_key_id.starts_with("DISABLED-DUPLICATE-"));
    assert!(loser.enabled, "the merge wrote enabled = 0");
}

const ISSUER: &str = "https://id.example.com";

/// `base`, `local` and `remote` copies of one node with the provider `corp`.
fn trio(dir: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let base = dir.join("base.db");
    {
        let db = node(&base);
        db.conn
            .execute("UPDATE sync_state SET sync_generation = 1", [])
            .unwrap();
    }
    let (local, remote) = (dir.join("l.db"), dir.join("r.db"));
    std::fs::copy(&base, &local).unwrap();
    std::fs::copy(&base, &remote).unwrap();
    (base, local, remote)
}

/// An external row with `uid` (an import or a restore wrote it), no link.
fn external_row(db: &ConfigDb, name: &str, uid: &str) -> i64 {
    let ak = crate::iam::keygen::generate_access_key_id();
    let u = db
        .test_iam()
        .create_user(name, &ak, "secret-0003", true, &[])
        .unwrap();
    db.conn
        .execute(
            "UPDATE users SET auth_source = 'external', uid = ?1 WHERE id = ?2",
            rusqlite::params![uid, u.id],
        )
        .unwrap();
    u.id
}

fn put_link(db: &ConfigDb, user_id: i64, sub: &str) {
    db.conn
        .execute(
            "INSERT INTO external_identities (user_id, provider_id, issuer, external_sub) \
             VALUES (?1, (SELECT id FROM auth_providers WHERE name = 'corp'), ?2, ?3)",
            rusqlite::params![user_id, ISSUER, sub],
        )
        .unwrap();
}

fn link_owner_uid(db: &ConfigDb, sub: &str) -> String {
    db.conn
        .query_row(
            "SELECT u.uid FROM external_identities l JOIN users u ON u.id = l.user_id \
             WHERE l.external_sub = ?1",
            [sub],
            |r| r.get(0),
        )
        .unwrap()
}

/// A link that an import put on another uid on A, while the person signs in on
/// B: the merge puts the link on the user of the link, with a conflict entry.
#[test]
fn a_link_on_two_uids_goes_to_the_user_of_the_link() {
    let dir = tempfile::tempdir().unwrap();
    let (base, local, remote) = trio(dir.path());
    let l = ConfigDb::open_or_create(&local, PASS).unwrap();
    let r = ConfigDb::open_or_create(&remote, PASS).unwrap();
    let imported = external_row(&l, "Jane-imported", "e-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    put_link(&l, imported, "sub-jane");
    sign_in(&r, "sub-jane", "Jane").unwrap();
    drop(r);
    let report = l.merge_iam_from(&remote, Some(&base), PASS, 0).unwrap();
    assert_eq!(
        link_owner_uid(&l, "sub-jane"),
        super::ext_uid(PROVIDER_UID, ISSUER, "sub-jane")
    );
    let texts: Vec<&str> = report.conflicts.iter().map(|c| c.target.as_str()).collect();
    assert!(
        texts.iter().all(|t| !t.contains("sub-jane")),
        "a conflict names the subject: {texts:?}"
    );
    assert!(
        report
            .conflicts
            .iter()
            .any(|c| c.resolution == super::LINK_CONFLICT),
        "{:?}",
        report
            .conflicts
            .iter()
            .map(|c| c.resolution)
            .collect::<Vec<_>>()
    );
}

/// Neither uid is the user of the link: the merge is refused and changes nothing.
#[test]
fn a_link_on_two_other_uids_refuses_the_merge() {
    let dir = tempfile::tempdir().unwrap();
    let (base, local, remote) = trio(dir.path());
    let l = ConfigDb::open_or_create(&local, PASS).unwrap();
    let r = ConfigDb::open_or_create(&remote, PASS).unwrap();
    let a = external_row(&l, "Jane-a", "e-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    put_link(&l, a, "sub-jane");
    let b = external_row(&r, "Jane-b", "e-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
    put_link(&r, b, "sub-jane");
    drop(r);
    match l.merge_iam_from(&remote, Some(&base), PASS, 0) {
        Err(ConfigDbError::MergeRefused { row }) => {
            assert!(row.starts_with(super::LINK_CONFLICT_REFUSED), "{row}");
            assert!(
                !row.contains("sub-jane"),
                "the refusal names the subject: {row}"
            );
        }
        other => panic!("expected MergeRefused, got {other:?}"),
    }
    assert_eq!(
        link_owner_uid(&l, "sub-jane"),
        "e-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
    );
}

/// A link moved on one side only, with a fact change on the other: the merge
/// takes each column from the side that changed it.
#[test]
fn a_one_sided_link_move_merges_by_column() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("base.db");
    let (x, y) = {
        let db = node(&base);
        db.conn
            .execute("UPDATE sync_state SET sync_generation = 1", [])
            .unwrap();
        let x = external_row(&db, "Jane-x", "e-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        let y = external_row(&db, "Jane-y", "e-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
        put_link(&db, x, "sub-jane");
        (x, y)
    };
    let _ = x;
    let (local, remote) = (dir.path().join("l.db"), dir.path().join("r.db"));
    std::fs::copy(&base, &local).unwrap();
    std::fs::copy(&base, &remote).unwrap();
    let l = ConfigDb::open_or_create(&local, PASS).unwrap();
    let r = ConfigDb::open_or_create(&remote, PASS).unwrap();
    l.conn
        .execute("UPDATE external_identities SET user_id = ?1", [y])
        .unwrap();
    r.conn
        .execute(
            "UPDATE external_identities SET email = 'jane@example.com'",
            [],
        )
        .unwrap();
    drop(r);
    let report = l.merge_iam_from(&remote, Some(&base), PASS, 0).unwrap();
    assert_eq!(
        link_owner_uid(&l, "sub-jane"),
        "e-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
    );
    let email: Option<String> = l
        .conn
        .query_row("SELECT email FROM external_identities", [], |r| r.get(0))
        .unwrap();
    assert_eq!(email.as_deref(), Some("jane@example.com"));
    assert!(!report
        .conflicts
        .iter()
        .any(|c| c.resolution == super::LINK_CONFLICT));
}

/// The GUI full-IAM import: a new external user takes `ext_uid` of its smallest
/// link; a user with no link, a duplicate link, a held link or a taken uid is
/// refused and listed while the rest imports; a stored link keeps its facts.
#[test]
fn the_gui_import_derives_the_uid_and_lists_its_refusals() {
    let dir = tempfile::tempdir().unwrap();
    let db = node(&dir.path().join("a.db"));
    let held = sign_in(&db, "sub-held", "Held").unwrap();
    db.conn
        .execute(
            "UPDATE external_identities SET email = 'kept@example.com'",
            [],
        )
        .unwrap();
    external_row(
        &db,
        "Holder",
        &super::ext_uid(PROVIDER_UID, ISSUER, "sub-eve"),
    );
    let mut doc = crate::iam::export_as_declarative_inner(&db, true).unwrap();
    for l in &mut doc.external_identities {
        l.email = Some("new@example.com".into());
    }
    let user = |name: &str| -> crate::iam::DeclarativeUser {
        serde_json::from_value(serde_json::json!({
            "name": name, "access_key_id": format!("AK{:0>14}", name.to_uppercase()),
            "secret_access_key": "secret-0004", "auth_source": "external",
        }))
        .unwrap()
    };
    let link = |user: &str, sub: &str| -> crate::iam::DeclarativeExternalIdentity {
        serde_json::from_value(serde_json::json!({
            "user": user, "provider": "corp", "issuer": ISSUER, "subject": sub,
        }))
        .unwrap()
    };
    for n in ["ann", "bob", "cat", "dan", "eve"] {
        doc.users.push(user(n));
    }
    doc.external_identities.extend([
        link("ann", "sub-a2"),
        link("ann", "sub-a1"),
        link("cat", "sub-dup"),
        link("cat", "sub-dup"),
        link("dan", "sub-held"),
        link("eve", "sub-eve"),
        link(&held.name, "sub-twice"),
        link(&held.name, "sub-twice"),
    ]);
    let actor = super::super::WriteActor::unattended(super::super::Unattended::Replace);
    let stats = db
        .iam_write(&actor, |tx| {
            crate::iam::reconcile_declarative_iam(tx, &doc, crate::config_sections::IamMode::Gui)
                .map_err(ConfigDbError::Other)
        })
        .unwrap();
    let names: Vec<String> = db
        .load_users()
        .unwrap()
        .into_iter()
        .map(|u| u.name)
        .collect();
    assert!(names.contains(&"ann".to_string()), "{names:?}");
    for n in ["bob", "cat", "dan", "eve"] {
        assert!(
            !names.contains(&n.to_string()),
            "{n} was imported: {names:?}"
        );
        assert!(
            stats
                .import_refused
                .iter()
                .any(|r| r.contains(&format!("'{n}'"))),
            "{n} not listed: {:?}",
            stats.import_refused
        );
    }
    let ann_uid: String = db
        .conn
        .query_row("SELECT uid FROM users WHERE name = 'ann'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ann_uid, super::ext_uid(PROVIDER_UID, ISSUER, "sub-a1"));
    assert!(
        stats.import_refused.iter().any(|r| r.contains("'corp'")),
        "{:?}",
        stats.import_refused
    );
    assert!(
        stats.import_refused.iter().all(|r| !r.contains("sub-")),
        "a refusal names a subject: {:?}",
        stats.import_refused
    );
    assert_eq!(link_owner_uid(&db, "sub-held"), {
        db.conn
            .query_row("SELECT uid FROM users WHERE id = ?1", [held.id], |r| {
                r.get::<_, String>(0)
            })
            .unwrap()
    });
    let email: Option<String> = db
        .conn
        .query_row(
            "SELECT email FROM external_identities WHERE external_sub = 'sub-held'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(email.as_deref(), Some("kept@example.com"));
}

/// A synced copy of an older schema moves to v33 before the merge: its
/// sign-in-created users never come back into the merged DB.
#[test]
fn an_old_copy_brings_no_external_row_back() {
    let dir = tempfile::tempdir().unwrap();
    let remote = dir.path().join("old.db");
    {
        let old = ConfigDb::create_v29_for_test(&remote, PASS);
        old.conn
            .execute_batch(
                "INSERT INTO users (id, name, access_key_id, secret_access_key, auth_source) VALUES
                   (1, 'dana', 'AKDANA0000000001', 'sd', 'local'),
                   (2, 'jane', 'AKJANE0000000001', 'sj', 'external');
                 UPDATE sync_state SET sync_generation = 5;",
            )
            .unwrap();
    }
    // The sync download opens the copy first (`open_with_keys`), which steps it.
    drop(ConfigDb::open_or_create(&remote, PASS).unwrap());
    let local = node(&dir.path().join("l.db"));
    local.merge_iam_from(&remote, None, PASS, 0).unwrap();
    let names: Vec<String> = local
        .load_users()
        .unwrap()
        .into_iter()
        .map(|u| u.name)
        .collect();
    assert_eq!(names, vec!["dana".to_string()]);
}
