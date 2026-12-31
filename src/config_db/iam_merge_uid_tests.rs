// SPDX-License-Identifier: BUSL-1.1

//! Two IAM identities that share a name stay two identities through a sync
//! merge: no member, rule, link or edit moves from one to the other.

use super::super::auth_providers::{CreateAuthProviderRequest, CreateMappingRuleRequest};
use super::*;
use crate::api::admin::row_version::{CheckedDelete, CheckedRow};
use crate::iam::{DeclarativeGroup, DeclarativeIam, DeclarativeUser, Permission};
use std::path::PathBuf;

const PASS: &str = "shared-key";

struct Trio {
    _dir: tempfile::TempDir,
    base: PathBuf,
    local: PathBuf,
    remote: PathBuf,
}

fn trio(seed: impl FnOnce(&ConfigDb)) -> Trio {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("base.db");
    {
        let db = ConfigDb::open_or_create(&base, PASS).unwrap();
        seed(&db);
        db.conn
            .execute("UPDATE sync_state SET sync_generation = 1", [])
            .unwrap();
    }
    let local = dir.path().join("local.db");
    let remote = dir.path().join("remote.db");
    std::fs::copy(&base, &local).unwrap();
    std::fs::copy(&base, &remote).unwrap();
    Trio {
        _dir: dir,
        base,
        local,
        remote,
    }
}

fn open(p: &Path) -> ConfigDb {
    ConfigDb::open_or_create(p, PASS).unwrap()
}

/// LOCAL merges REMOTE against the base.
fn merge(t: &Trio) -> MergeReport {
    open(&t.local)
        .merge_iam_from(&t.remote, Some(&t.base), PASS, 0)
        .unwrap()
}

/// REMOTE merges LOCAL against the base (the other node's view).
fn merge_mirror(t: &Trio) -> MergeReport {
    open(&t.remote)
        .merge_iam_from(&t.local, Some(&t.base), PASS, 0)
        .unwrap()
}

/// The next write is newer by `sync_mtime` and by `created_at` (second resolution).
fn tick() {
    std::thread::sleep(std::time::Duration::from_millis(1100));
}

fn perm(resource: &str) -> Permission {
    Permission {
        id: 0,
        effect: "Allow".into(),
        actions: vec!["read".into()],
        resources: vec![resource.into()],
        conditions: None,
    }
}

fn gid(db: &ConfigDb, name: &str) -> i64 {
    db.load_groups()
        .unwrap()
        .into_iter()
        .find(|g| g.name == name)
        .unwrap_or_else(|| panic!("no group {name}"))
        .id
}

fn user(db: &ConfigDb, name: &str) -> i64 {
    db.load_users()
        .unwrap()
        .into_iter()
        .find(|u| u.name == name)
        .unwrap_or_else(|| panic!("no user {name}"))
        .id
}

/// The resources that `user` (by access key) reaches through its groups, sorted.
fn group_grants(db: &ConfigDb, access_key: &str) -> Vec<String> {
    let mut s = db
        .conn
        .prepare(
            "SELECT gp.resources FROM group_members m JOIN groups g ON g.id = m.group_id \
             JOIN users u ON u.id = m.user_id JOIN group_permissions gp ON gp.group_id = g.id \
             WHERE u.access_key_id = ?1 ORDER BY 1",
        )
        .unwrap();
    s.query_map([access_key], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
}

fn names(db: &ConfigDb, table: &str) -> Vec<String> {
    let mut s = db
        .conn
        .prepare(&format!("SELECT name FROM {table} ORDER BY name"))
        .unwrap();
    s.query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
}

fn held_payloads(db: &ConfigDb) -> Vec<String> {
    let mut s = db
        .conn
        .prepare("SELECT payload FROM iam_held_rows ORDER BY 1")
        .unwrap();
    s.query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
}

fn one(resource: &str) -> Vec<String> {
    vec![format!("[\"{resource}\"]")]
}

/// Both nodes create a group `ops` with other permissions and members.
fn same_name_groups(mirror: bool) {
    let t = trio(|db| {
        db.create_user("alice", "AKALICE000000001", "s1", true, &[])
            .unwrap();
        db.create_user("bob", "AKBOB00000000001", "s2", true, &[])
            .unwrap();
    });
    {
        let l = open(&t.local);
        let g = l.create_group("ops", "L", &[perm("ops-l/*")]).unwrap();
        l.add_user_to_group(g.id, user(&l, "alice")).unwrap();
    }
    tick();
    {
        let r = open(&t.remote);
        let g = r.create_group("ops", "R", &[perm("admin/*")]).unwrap();
        r.add_user_to_group(g.id, user(&r, "bob")).unwrap();
    }
    let db = if mirror {
        merge_mirror(&t);
        open(&t.remote)
    } else {
        merge(&t);
        open(&t.local)
    };
    assert_eq!(group_grants(&db, "AKALICE000000001"), one("ops-l/*"));
    assert_eq!(group_grants(&db, "AKBOB00000000001"), one("admin/*"));
    assert_eq!(names(&db, "groups").len(), 2, "{:?}", names(&db, "groups"));
}

#[test]
fn same_name_groups_from_two_nodes_stay_apart() {
    same_name_groups(false);
}

#[test]
fn same_name_groups_from_two_nodes_stay_apart_mirror() {
    same_name_groups(true);
}

/// One node renames eng→ops, the other creates its own ops; `rename_newer` says which is newer.
fn rename_onto_peer_name(rename_newer: bool) {
    let t = trio(|db| {
        db.create_user("alice", "AKALICE000000001", "s1", true, &[])
            .unwrap();
        db.create_user("bob", "AKBOB00000000001", "s2", true, &[])
            .unwrap();
        let g = db.create_group("eng", "", &[perm("eng/*")]).unwrap();
        db.add_user_to_group(g.id, user(db, "alice")).unwrap();
    });
    let rename = |p: &Path| {
        let db = open(p);
        let g = gid(&db, "eng");
        db.update_group(&CheckedRow::for_tests(g), Some("ops"), None, None)
            .unwrap();
    };
    let create = |p: &Path| {
        let db = open(p);
        let g = db.create_group("ops", "R", &[perm("admin/*")]).unwrap();
        db.add_user_to_group(g.id, user(&db, "bob")).unwrap();
    };
    if rename_newer {
        create(&t.remote);
        tick();
        rename(&t.local);
    } else {
        rename(&t.local);
        tick();
        create(&t.remote);
    }
    merge(&t);
    let l = open(&t.local);
    assert_eq!(group_grants(&l, "AKALICE000000001"), one("eng/*"));
    assert_eq!(group_grants(&l, "AKBOB00000000001"), one("admin/*"));
}

#[test]
fn a_rename_onto_a_peer_created_name_moves_no_member() {
    rename_onto_peer_name(false);
}

#[test]
fn a_newer_rename_onto_a_peer_created_name_moves_no_member() {
    rename_onto_peer_name(true);
}

#[test]
fn a_rename_onto_a_deleted_name_moves_no_peer_member() {
    let t = trio(|db| {
        db.create_user("carol", "AKCAROL000000001", "s1", true, &[])
            .unwrap();
        db.create_group("ops", "", &[perm("ops-read/*")]).unwrap();
        db.create_group("eng", "", &[perm("eng/*")]).unwrap();
    });
    {
        let l = open(&t.local);
        l.delete_group(&CheckedDelete::for_tests(gid(&l, "ops")))
            .unwrap();
        let eng = gid(&l, "eng");
        l.update_group(&CheckedRow::for_tests(eng), Some("ops"), None, None)
            .unwrap();
    }
    tick();
    {
        let r = open(&t.remote);
        r.add_user_to_group(gid(&r, "ops"), user(&r, "carol"))
            .unwrap();
    }
    merge(&t);
    let l = open(&t.local);
    assert!(group_grants(&l, "AKCAROL000000001").is_empty());
    assert_eq!(held_payloads(&l).len(), 1, "{:?}", held_payloads(&l));
}

#[test]
fn a_name_swap_keeps_peer_members_on_their_group() {
    let t = trio(|db| {
        db.create_user("carol", "AKCAROL000000001", "s1", true, &[])
            .unwrap();
        db.create_group("a", "", &[perm("a-read/*")]).unwrap();
        db.create_group("b", "", &[perm("admin/*")]).unwrap();
    });
    {
        let l = open(&t.local);
        let (a, b) = (gid(&l, "a"), gid(&l, "b"));
        l.update_group(&CheckedRow::for_tests(a), Some("tmp"), None, None)
            .unwrap();
        l.update_group(&CheckedRow::for_tests(b), Some("a"), None, None)
            .unwrap();
        l.update_group(&CheckedRow::for_tests(a), Some("b"), None, None)
            .unwrap();
    }
    tick();
    {
        let r = open(&t.remote);
        r.add_user_to_group(gid(&r, "a"), user(&r, "carol"))
            .unwrap();
    }
    merge(&t);
    let l = open(&t.local);
    assert_eq!(group_grants(&l, "AKCAROL000000001"), one("a-read/*"));
}

#[test]
fn a_recreated_group_gets_no_peer_member_rule_or_edit() {
    let t = trio(|db| {
        db.create_user("carol", "AKCAROL000000001", "s1", true, &[])
            .unwrap();
        db.create_group("ops", "old", &[perm("ops-read/*")])
            .unwrap();
    });
    {
        let l = open(&t.local);
        l.delete_group(&CheckedDelete::for_tests(gid(&l, "ops")))
            .unwrap();
        l.create_group("ops", "new", &[perm("admin/*")]).unwrap();
    }
    tick();
    {
        let r = open(&t.remote);
        let ops = gid(&r, "ops");
        r.add_user_to_group(ops, user(&r, "carol")).unwrap();
        r.create_group_mapping_rule(&CreateMappingRuleRequest {
            provider_id: None,
            priority: 0,
            match_type: "email_domain".into(),
            match_field: "email".into(),
            match_value: "example.com".into(),
            group_id: ops,
        })
        .unwrap();
    }
    merge(&t);
    let l = open(&t.local);
    assert!(group_grants(&l, "AKCAROL000000001").is_empty());
    let rules: i64 = l
        .conn
        .query_row("SELECT count(*) FROM group_mapping_rules", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rules, 0, "the peer rule must not act for the new group");
    assert_eq!(held_payloads(&l).len(), 2, "{:?}", held_payloads(&l));
}

fn okta(db: &ConfigDb, issuer: &str) -> i64 {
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

#[test]
fn same_name_providers_keep_their_links_and_rules() {
    let t = trio(|db| {
        db.create_user("alice", "AKALICE000000001", "s1", true, &[])
            .unwrap();
    });
    {
        let l = open(&t.local);
        let p = okta(&l, "https://issuer-x.example");
        l.create_external_identity(user(&l, "alice"), p, "sub-1", None, None, None, false)
            .unwrap();
    }
    tick();
    {
        let r = open(&t.remote);
        okta(&r, "https://issuer-y.example");
    }
    merge(&t);
    let l = open(&t.local);
    let links: Vec<String> = {
        let mut s = l
            .conn
            .prepare(
                "SELECT p.issuer_url FROM external_identities e \
                 JOIN auth_providers p ON p.id = e.provider_id",
            )
            .unwrap();
        s.query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    };
    assert_eq!(links, vec!["https://issuer-x.example".to_string()]);
    assert_eq!(names(&l, "auth_providers").len(), 2);
}

#[test]
fn a_recreated_user_gets_no_peer_membership_or_link() {
    let t = trio(|db| {
        db.create_user("alice", "AKALICE000000001", "s1", true, &[])
            .unwrap();
        db.create_group("admins", "", &[perm("admin/*")]).unwrap();
    });
    {
        let l = open(&t.local);
        l.delete_user(&CheckedDelete::for_tests(user(&l, "alice")))
            .unwrap();
        l.create_user("alice", "AKALICE000000002", "s2", true, &[])
            .unwrap();
    }
    tick();
    {
        let r = open(&t.remote);
        r.add_user_to_group(gid(&r, "admins"), user(&r, "alice"))
            .unwrap();
    }
    merge(&t);
    let l = open(&t.local);
    assert!(group_grants(&l, "AKALICE000000002").is_empty());
    assert_eq!(held_payloads(&l).len(), 1, "{:?}", held_payloads(&l));
}

#[test]
fn a_retried_create_keeps_the_original_user_enabled_under_its_name() {
    let t = trio(|db| {
        db.create_group("readers", "", &[perm("read/*")]).unwrap();
        db.create_group("admins", "", &[perm("admin/*")]).unwrap();
    });
    {
        let l = open(&t.local);
        let u = l
            .create_user("alice", "AKALICE000000001", "s1", true, &[])
            .unwrap();
        l.add_user_to_group(gid(&l, "readers"), u.id).unwrap();
    }
    tick();
    {
        let r = open(&t.remote);
        let u = r
            .create_user("alice", "AKALICE000000001", "s2", true, &[])
            .unwrap();
        r.add_user_to_group(gid(&r, "admins"), u.id).unwrap();
    }
    merge(&t);
    let l = open(&t.local);
    let users = l.load_users().unwrap();
    let enabled: Vec<_> = users.iter().filter(|u| u.enabled).collect();
    assert_eq!(enabled.len(), 1, "{users:?}");
    assert_eq!(enabled[0].name, "alice");
    assert_eq!(
        group_grants(&l, "AKALICE000000001"),
        one("read/*"),
        "the older create keeps the name and the key; the copy is disabled"
    );
    assert_eq!(users.len(), 2, "the copy stays, disabled: {users:?}");
}

fn import_yaml(groups: &[(&str, &str)], user: (&str, &str, &str)) -> DeclarativeIam {
    DeclarativeIam {
        users: vec![DeclarativeUser {
            name: user.0.into(),
            access_key_id: user.1.into(),
            secret_access_key: "secret-secret-1".into(),
            enabled: true,
            groups: vec![user.2.into()],
            permissions: vec![],
            auth_source: None,
        }],
        groups: groups
            .iter()
            .map(|(n, r)| DeclarativeGroup {
                name: (*n).into(),
                description: String::new(),
                permissions: vec![perm(r)],
            })
            .collect(),
        ..Default::default()
    }
}

/// The GUI-mode full-IAM import (`declarative-iam-apply`).
fn gui_import(db: &ConfigDb, yaml: &DeclarativeIam) {
    let actor = super::super::WriteActor::unattended(super::super::Unattended::Replace);
    db.iam_write(&actor, |tx| {
        crate::iam::reconcile_declarative_iam(tx, yaml, crate::config_sections::IamMode::Gui)
            .map_err(ConfigDbError::Other)
    })
    .unwrap();
}

#[test]
fn two_gui_imports_of_one_group_name_stay_two_groups() {
    let t = trio(|_| {});
    gui_import(
        &open(&t.local),
        &import_yaml(&[("ops", "ops-l/*")], ("alice", "AKALICE000000001", "ops")),
    );
    tick();
    gui_import(
        &open(&t.remote),
        &import_yaml(&[("ops", "admin/*")], ("bob", "AKBOB00000000001", "ops")),
    );
    merge(&t);
    let l = open(&t.local);
    assert_eq!(group_grants(&l, "AKALICE000000001"), one("ops-l/*"));
    assert_eq!(group_grants(&l, "AKBOB00000000001"), one("admin/*"));
}

/// A user pending at the v32 upgrade: the backfill gave it the name-bound uid.
fn pending_alex(db: &ConfigDb, key: &str) {
    db.create_external_user("Alex", key, "s").unwrap();
    db.conn
        .execute(
            "UPDATE users SET uid = ?1 WHERE name = 'Alex'",
            [n_uid("users", "Alex")],
        )
        .unwrap();
}

/// `node` uploads: the bucket copy and the node's base become its file.
fn upload(node: &Path, bucket: &Path, node_base: &Path, gen: i64) {
    open(node)
        .conn
        .execute("UPDATE sync_state SET sync_generation = ?1", [gen])
        .unwrap();
    std::fs::copy(node, bucket).unwrap();
    std::fs::copy(node, node_base).unwrap();
}

fn pull(node: &Path, bucket: &Path, node_base: &Path) {
    open(node)
        .merge_iam_from(bucket, Some(node_base), PASS, 0)
        .unwrap();
}

fn user_grants(db: &ConfigDb, access_key: &str) -> Vec<String> {
    let mut s = db
        .conn
        .prepare(
            "SELECT p.resources FROM permissions p JOIN users u ON u.id = p.user_id \
             WHERE u.access_key_id = ?1 ORDER BY 1",
        )
        .unwrap();
    s.query_map([access_key], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
}

fn name_of(db: &ConfigDb, access_key: &str) -> String {
    db.conn
        .query_row(
            "SELECT name FROM users WHERE access_key_id = ?1",
            [access_key],
            |r| r.get(0),
        )
        .unwrap()
}

/// Two same-name users pending at the upgrade on two nodes. The first node
/// uploads, the second merges and uploads, the first edits its user and pulls:
/// the edit stays on the first node's user on both nodes.
fn split_keeps_edits_on_the_published_user(a_first: bool) {
    let t = trio(|db| {
        db.create_group("eng", "", &[perm("eng/*")]).unwrap();
    });
    let dir = t.base.parent().unwrap();
    let bucket = dir.join("bucket.db");
    let (a, b) = (t.local.clone(), t.remote.clone());
    let (a_base, b_base) = (dir.join("a.base"), dir.join("b.base"));
    std::fs::copy(&t.base, &a_base).unwrap();
    std::fs::copy(&t.base, &b_base).unwrap();
    pending_alex(&open(&a), "AKAAAAAAAAAAAAA1");
    pending_alex(&open(&b), "AKBBBBBBBBBBBBB1");
    let (first, first_base, first_key, second, second_base, second_key) = if a_first {
        (
            &a,
            &a_base,
            "AKAAAAAAAAAAAAA1",
            &b,
            &b_base,
            "AKBBBBBBBBBBBBB1",
        )
    } else {
        (
            &b,
            &b_base,
            "AKBBBBBBBBBBBBB1",
            &a,
            &a_base,
            "AKAAAAAAAAAAAAA1",
        )
    };
    upload(first, &bucket, first_base, 2);
    pull(second, &bucket, second_base);
    upload(second, &bucket, second_base, 3);
    {
        let db = open(first);
        let id = user(&db, "Alex");
        db.add_user_to_group(gid(&db, "eng"), id).unwrap();
        db.update_user(&CheckedRow::for_tests(id), None, None, Some(&[perm("p/*")]))
            .unwrap();
    }
    pull(first, &bucket, first_base);
    upload(first, &bucket, first_base, 4);
    pull(second, &bucket, second_base);
    for node in [first, second] {
        let db = open(node);
        assert_eq!(name_of(&db, first_key), "Alex");
        assert_ne!(name_of(&db, second_key), "Alex");
        assert_eq!(group_grants(&db, first_key), one("eng/*"));
        assert_eq!(user_grants(&db, first_key), one("p/*"));
        assert!(group_grants(&db, second_key).is_empty());
        assert!(user_grants(&db, second_key).is_empty());
    }
}

#[test]
fn a_split_keeps_later_edits_on_the_first_uploaded_user() {
    split_keeps_edits_on_the_published_user(false);
}

#[test]
fn a_split_keeps_later_edits_on_the_first_uploaded_user_mirror() {
    split_keeps_edits_on_the_published_user(true);
}

/// A split target uid that another row holds refuses the merge.
#[test]
fn a_taken_split_uid_refuses_the_merge() {
    let t = trio(|_| {});
    pending_alex(&open(&t.local), "AKAAAAAAAAAAAAA1");
    pending_alex(&open(&t.remote), "AKBBBBBBBBBBBBB1");
    open(&t.remote)
        .create_external_user("other", "AKOTHER000000001", "s")
        .unwrap();
    open(&t.remote)
        .conn
        .execute(
            "UPDATE users SET uid = ?1 WHERE name = 'other'",
            [split_uid("Alex", "AKAAAAAAAAAAAAA1")],
        )
        .unwrap();
    let err = open(&t.local)
        .merge_iam_from(&t.remote, Some(&t.base), PASS, 0)
        .unwrap_err();
    assert!(matches!(err, ConfigDbError::MergeRefused { .. }), "{err:?}");
}
