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
    let keyed: Vec<_> = users
        .iter()
        .filter(|u| u.enabled && !crate::iam::keygen::is_stand_in_key(&u.access_key_id))
        .collect();
    assert_eq!(keyed.len(), 1, "{users:?}");
    assert_eq!(keyed[0].name, "alice");
    assert_eq!(
        group_grants(&l, "AKALICE000000001"),
        one("read/*"),
        "the older create keeps the name and the key; the copy gets a stand-in key"
    );
    assert_eq!(users.len(), 2, "the copy stays: {users:?}");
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

/// A local user pending at the v32 upgrade: the backfill gave it the
/// name-bound uid. (Sign-in-created users never split: v33 deletes old ones.)
fn pending_alex(db: &ConfigDb, key: &str) {
    db.create_user("Alex", key, "s", true, &[]).unwrap();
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

fn set_uid(db: &ConfigDb, table: &str, name: &str, uid: &str) {
    db.conn
        .execute(
            &format!("UPDATE {table} SET uid = ?1 WHERE name = ?2"),
            [uid, name],
        )
        .unwrap();
}

fn uid_in(db: &ConfigDb, table: &str, name: &str) -> String {
    db.conn
        .query_row(
            &format!("SELECT uid FROM {table} WHERE name = ?1"),
            [name],
            |r| r.get(0),
        )
        .unwrap()
}

/// Hold a membership payload that names `group` and `user` by uid.
fn hold_membership(db: &ConfigDb, group: &str, user: &str) {
    let mut row = Row::new();
    row.insert("group_id".into(), Value::Text(group.into()));
    row.insert("user_id".into(), Value::Text(user.into()));
    row.insert("origin".into(), Value::Text("admin".into()));
    let e = Entity {
        id: None,
        mtime: 0,
        row,
        children: vec![],
    };
    let payload = held_payload("group_members", &e);
    db.conn
        .execute(
            "INSERT INTO iam_held_rows (hold_key, source_table, payload) VALUES (?1, ?2, ?3)",
            [
                hold_key("group_members", &payload),
                "group_members".into(),
                payload,
            ],
        )
        .unwrap();
}

fn declared(groups: &[&str]) -> crate::config_db::DeclaredNames {
    crate::config_db::DeclaredNames {
        users: Default::default(),
        groups: groups.iter().map(|g| g.to_string()).collect(),
        providers: Default::default(),
    }
}

/// Rule (b): GUI renames ops→old-ops and eng→ops, then the flip to declarative.
/// Every row takes the uid of its name in one pass, and a held eng membership
/// follows eng to n-ops, not to n-old-ops. Two payloads that end equal give one row.
#[test]
fn a_declarative_bind_moves_rows_and_held_payloads_by_one_map() {
    let db = ConfigDb::in_memory(PASS).unwrap();
    db.create_group("ops", "", &[]).unwrap();
    db.create_group("eng", "", &[]).unwrap();
    db.create_group("qa", "", &[]).unwrap();
    db.create_user("carol", "AKCAROL000000001", "s", true, &[])
        .unwrap();
    set_uid(&db, "groups", "ops", &n_uid("groups", "ops"));
    set_uid(&db, "groups", "eng", &n_uid("groups", "eng"));
    let qa_random = uid_in(&db, "groups", "qa");
    let carol = uid_in(&db, "users", "carol");
    db.update_group(
        &CheckedRow::for_tests(gid(&db, "ops")),
        Some("old-ops"),
        None,
        None,
    )
    .unwrap();
    db.update_group(
        &CheckedRow::for_tests(gid(&db, "eng")),
        Some("ops"),
        None,
        None,
    )
    .unwrap();
    hold_membership(&db, &n_uid("groups", "eng"), &carol);
    hold_membership(&db, &qa_random, &carol);
    hold_membership(&db, &n_uid("groups", "qa"), &carol);
    let tx = db.conn.unchecked_transaction().unwrap();
    let moved = crate::config_db::declarative::bind_uids_to_names(
        &tx,
        &declared(&["old-ops", "ops", "qa"]),
    )
    .unwrap();
    tx.commit().unwrap();
    assert_eq!(moved, 3);
    for g in ["old-ops", "ops", "qa"] {
        assert_eq!(uid_in(&db, "groups", g), n_uid("groups", g), "{g}");
    }
    let held = held_payloads(&db);
    assert_eq!(held.len(), 2, "{held:?}");
    assert!(held.iter().any(|p| p.contains(&n_uid("groups", "ops"))));
    assert!(!held.iter().any(|p| p.contains(&n_uid("groups", "old-ops"))));
    assert!(held.iter().any(|p| p.contains(&n_uid("groups", "qa"))));
    assert!(!held.iter().any(|p| p.contains(&qa_random)));
}

/// Two declarative nodes with other GUI histories bind one name to one uid.
#[test]
fn two_declarative_nodes_bind_one_name_to_one_uid() {
    let a = ConfigDb::in_memory(PASS).unwrap();
    let b = ConfigDb::in_memory(PASS).unwrap();
    a.create_group("ops", "", &[]).unwrap();
    b.create_group("tmp", "", &[]).unwrap();
    b.update_group(
        &CheckedRow::for_tests(gid(&b, "tmp")),
        Some("ops"),
        None,
        None,
    )
    .unwrap();
    assert_ne!(uid_in(&a, "groups", "ops"), uid_in(&b, "groups", "ops"));
    for db in [&a, &b] {
        let tx = db.conn.unchecked_transaction().unwrap();
        crate::config_db::declarative::bind_uids_to_names(&tx, &declared(&["ops"])).unwrap();
        tx.commit().unwrap();
    }
    assert_eq!(uid_in(&a, "groups", "ops"), uid_in(&b, "groups", "ops"));
}

/// Sessions: a provider that a peer renames ends the sessions of the users
/// linked to it; so does a provider that `resolve_unique` renames.
#[test]
fn a_renamed_provider_ends_the_sessions_of_its_linked_users() {
    let t = trio(|db| {
        let p = okta(db, "https://a.example");
        let u = db
            .create_external_user("ext", "AKEXT00000000001", "s")
            .unwrap();
        db.create_external_identity(u.id, p, "sub-1", None, None, None, true)
            .unwrap();
    });
    {
        let r = open(&t.remote);
        let p = r.get_auth_provider_by_name("okta").unwrap().unwrap().id;
        let req: crate::config_db::auth_providers::UpdateAuthProviderRequest =
            serde_json::from_value(serde_json::json!({ "name": "okta2" })).unwrap();
        r.update_auth_provider(&CheckedRow::for_tests(p), &req)
            .unwrap();
    }
    let ext = user(&open(&t.local), "ext");
    let report = merge(&t);
    assert_eq!(report.stale_user_ids, vec![ext], "a peer rename");

    let t = trio(|_| {});
    {
        let r = open(&t.remote);
        okta(&r, "https://r.example");
    }
    tick();
    let ext = {
        let l = open(&t.local);
        let p = okta(&l, "https://l.example");
        let u = l
            .create_external_user("ext", "AKEXT00000000001", "s")
            .unwrap();
        l.create_external_identity(u.id, p, "sub-1", None, None, None, true)
            .unwrap();
        u.id
    };
    let report = merge(&t);
    let l = open(&t.local);
    assert_eq!(names(&l, "auth_providers").len(), 2);
    assert_ne!(
        l.load_auth_providers()
            .unwrap()
            .into_iter()
            .find(|p| p.issuer_url.as_deref() == Some("https://l.example"))
            .unwrap()
            .name
            .as_str(),
        "okta",
        "the newer provider loses the name"
    );
    assert!(report.stale_user_ids.contains(&ext), "{report:?}");
}

/// Sessions: a user that the access-key rule gives a stand-in key loses its sessions.
#[test]
fn a_user_with_a_stand_in_key_loses_its_sessions() {
    let t = trio(|db| {
        db.create_user("u1", "AKU1000000000001", "s1", true, &[])
            .unwrap();
        tick();
        db.create_user("u2", "AKU2000000000001", "s2", true, &[])
            .unwrap();
    });
    let rotate = |p: &Path, name: &str| {
        let db = open(p);
        db.update_user_with_keys(
            &CheckedRow::for_tests(user(&db, name)),
            None,
            None,
            None,
            Some(("AKSHARED00000001", "x")),
        )
        .unwrap();
    };
    rotate(&t.local, "u2");
    rotate(&t.remote, "u1");
    let u2 = user(&open(&t.local), "u2");
    let report = merge(&t);
    assert!(report.stale_user_ids.contains(&u2), "{report:?}");
    let l = open(&t.local);
    let u = l.get_user_by_id(u2).unwrap();
    assert!(u.enabled && crate::iam::keygen::is_stand_in_key(&u.access_key_id));
}

/// uid → name of every merged group.
fn merged_names(o: &MergeOutcome) -> BTreeMap<String, String> {
    o.merged["groups"]
        .iter()
        .map(|(uid, (e, _))| (uid.clone(), text(e.row.get("name"))))
        .collect()
}

fn both_directions(t: &Trio) -> (BTreeMap<String, String>, BTreeMap<String, String>) {
    let b = read_snapshot(&open(&t.base).conn, "main").unwrap();
    let l = read_snapshot(&open(&t.local).conn, "main").unwrap();
    let r = read_snapshot(&open(&t.remote).conn, "main").unwrap();
    let lr = merge_snapshots(Some(&b), &l, &r).unwrap();
    let rl = merge_snapshots(Some(&b), &r, &l).unwrap();
    (merged_names(&lr), merged_names(&rl))
}

/// `resolve_unique` gives every node the same names, whichever side merges.
#[test]
fn resolve_unique_is_deterministic() {
    let t = trio(|_| {});
    open(&t.local).create_group("ops", "", &[]).unwrap();
    tick();
    open(&t.remote).create_group("ops", "", &[]).unwrap();
    let (lr, rl) = both_directions(&t);
    assert_eq!(lr, rl);
    let local_uid = uid_in(&open(&t.local), "groups", "ops");
    assert_eq!(lr[&local_uid], "ops", "the older row keeps the name");
    let mut names: Vec<_> = lr.values().cloned().collect();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), 2);
}

/// 8b: a row literally named `ops-<t8>` of the losing row: the loser takes the
/// long suffix, and both sides still agree.
#[test]
fn a_literal_suffixed_name_does_not_break_agreement() {
    let t = trio(|_| {});
    open(&t.local).create_group("ops", "", &[]).unwrap();
    tick();
    let loser = "0123456789abcdef0123456789abcdef";
    {
        let r = open(&t.remote);
        r.create_group("ops", "", &[]).unwrap();
        set_uid(&r, "groups", "ops", loser);
    }
    let short = uid_suffixed_name("ops", loser, |_| false);
    open(&t.local).create_group(&short, "", &[]).unwrap();
    let (lr, rl) = both_directions(&t);
    assert_eq!(lr, rl);
    assert_ne!(lr[loser], short);
    assert!(lr[loser].starts_with("ops-"), "{lr:?}");
    let mut names: Vec<_> = lr.values().cloned().collect();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), 3);
    merge(&t);
    merge_mirror(&t);
    assert_eq!(
        names_of_groups(&open(&t.local)),
        names_of_groups(&open(&t.remote))
    );
}

fn names_of_groups(db: &ConfigDb) -> Vec<String> {
    names(db, "groups")
}

/// Two same-name users with two keys and two links, both pending at the
/// upgrade: two users, each link and group on its own user.
#[test]
fn pending_same_name_users_keep_their_own_links_and_groups() {
    let t = trio(|db| {
        okta(db, "https://a.example");
        db.create_group("g-l", "", &[perm("l/*")]).unwrap();
        db.create_group("g-r", "", &[perm("r/*")]).unwrap();
    });
    for (p, key, sub, group) in [
        (&t.local, "AKAAAAAAAAAAAAA1", "sub-l", "g-l"),
        (&t.remote, "AKBBBBBBBBBBBBB1", "sub-r", "g-r"),
    ] {
        let db = open(p);
        pending_alex(&db, key);
        let u = user(&db, "Alex");
        let pid = db.get_auth_provider_by_name("okta").unwrap().unwrap().id;
        db.create_external_identity(u, pid, sub, None, None, None, true)
            .unwrap();
        db.add_user_to_group(gid(&db, group), u).unwrap();
    }
    merge(&t);
    let l = open(&t.local);
    assert_eq!(names(&l, "users").len(), 2);
    assert_eq!(group_grants(&l, "AKAAAAAAAAAAAAA1"), one("l/*"));
    assert_eq!(group_grants(&l, "AKBBBBBBBBBBBBB1"), one("r/*"));
    let pid = l.get_auth_provider_by_name("okta").unwrap().unwrap().id;
    let owner = |sub: &str| {
        let id = l.find_link_for_tests(pid, sub).unwrap().unwrap().user_id;
        l.get_user_by_id(id).unwrap().access_key_id
    };
    assert_eq!(owner("sub-l"), "AKAAAAAAAAAAAAA1");
    assert_eq!(owner("sub-r"), "AKBBBBBBBBBBBBB1");
}

/// No base and one `created_at`: one user whose key rotated, not two.
#[test]
fn without_a_base_a_rotated_pending_user_stays_one_user() {
    let t = trio(|db| {
        pending_alex(db, "AKAAAAAAAAAAAAA1");
    });
    std::fs::remove_file(&t.base).unwrap();
    {
        let r = open(&t.remote);
        r.update_user_with_keys(
            &CheckedRow::for_tests(user(&r, "Alex")),
            None,
            None,
            None,
            Some(("AKBBBBBBBBBBBBB1", "x")),
        )
        .unwrap();
    }
    merge(&t);
    assert_eq!(names(&open(&t.local), "users"), vec!["Alex"]);
}

/// Test 19: a 3-node model on real DB files. Each create is a new identity
/// (group: its description token; user: its access key); after every pull or
/// upload every live membership, rule and link joins identities that the model
/// joined, and a quiet sync leaves every node with equal content.
mod model {
    use super::*;
    use proptest::prelude::*;
    use std::collections::BTreeSet;

    const GROUPS: [&str; 3] = ["ops", "eng", "tmp"];
    const USERS: [&str; 2] = ["u1", "u2"];

    #[derive(Clone, Debug)]
    enum Op {
        CreateGroup(usize, usize),
        RenameGroup(usize, usize, usize),
        DeleteGroup(usize, usize),
        CreateUser(usize, usize),
        DeleteUser(usize, usize),
        AddMember(usize, usize, usize),
        AddRule(usize, usize),
        SignIn(usize, usize),
        FreshJoin(usize),
        Pull(usize),
        Upload(usize),
        Backup(usize),
        /// Restore the last backup; true = Replace, false = Merge.
        Restore(usize, bool),
        GuiImport(usize, usize, usize),
    }

    fn op() -> impl Strategy<Value = Op> {
        let n = 0usize..3;
        prop_oneof![
            (n.clone(), 0usize..3).prop_map(|(n, g)| Op::CreateGroup(n, g)),
            (n.clone(), 0usize..3, 0usize..3).prop_map(|(n, a, b)| Op::RenameGroup(n, a, b)),
            (n.clone(), 0usize..3).prop_map(|(n, g)| Op::DeleteGroup(n, g)),
            (n.clone(), 0usize..2).prop_map(|(n, u)| Op::CreateUser(n, u)),
            (n.clone(), 0usize..2).prop_map(|(n, u)| Op::DeleteUser(n, u)),
            (n.clone(), 0usize..3, 0usize..2).prop_map(|(n, g, u)| Op::AddMember(n, g, u)),
            (n.clone(), 0usize..3).prop_map(|(n, g)| Op::AddRule(n, g)),
            (n.clone(), 0usize..2).prop_map(|(n, s)| Op::SignIn(n, s)),
            n.clone().prop_map(Op::FreshJoin),
            n.clone().prop_map(Op::Pull),
            n.clone().prop_map(Op::Upload),
            n.clone().prop_map(Op::Backup),
            (n.clone(), any::<bool>()).prop_map(|(n, r)| Op::Restore(n, r)),
            (n, 0usize..3, 0usize..2).prop_map(|(n, g, u)| Op::GuiImport(n, g, u)),
        ]
    }

    struct Node {
        path: PathBuf,
        db: ConfigDb,
        base: PathBuf,
        base_gen: i64,
        /// Joins this node made since its last upload.
        pending: Vec<(char, String, String)>,
    }

    struct World {
        _dir: tempfile::TempDir,
        bucket: PathBuf,
        gen: i64,
        nodes: Vec<Node>,
        /// (kind, left token, right token): 'm' membership, 'r' rule, 'l' link.
        granted: BTreeSet<(char, String, String)>,
        lost: BTreeSet<(char, String, String)>,
        deleted: BTreeSet<String>,
        next: u32,
        backup: Option<super::super::super::restore::IamBackup>,
        /// (node, id): a merge gave the id another holder and kept its sessions.
        unrevoked: Vec<(usize, i64)>,
    }

    /// The IAM rows of `db` as a backup, as `api::admin::backup` exports them.
    pub(super) fn backup_of(db: &ConfigDb) -> super::super::super::restore::IamBackup {
        use super::super::super::restore::{BackupGroup, BackupUser, IamBackup};
        let (users, groups) = (
            db.uids_by_id("users").unwrap(),
            db.uids_by_id("groups").unwrap(),
        );
        IamBackup {
            version: 2,
            users: db
                .load_users()
                .unwrap()
                .into_iter()
                .map(|u| BackupUser {
                    uid: users.get(&u.id).cloned(),
                    id: u.id,
                    name: u.name,
                    access_key_id: u.access_key_id,
                    secret_access_key: u.secret_access_key,
                    enabled: u.enabled,
                    permissions: u.permissions,
                    group_ids: u.group_ids,
                    auth_source: u.auth_source,
                })
                .collect(),
            groups: db
                .load_groups()
                .unwrap()
                .into_iter()
                .map(|g| BackupGroup {
                    uid: groups.get(&g.id).cloned(),
                    id: g.id,
                    name: g.name,
                    description: g.description,
                    permissions: g.permissions,
                    member_ids: g.member_ids,
                })
                .collect(),
            auth_providers: db.load_auth_providers().unwrap(),
            mapping_rules: db.load_group_mapping_rules().unwrap(),
            external_identities: db.list_external_identities().unwrap(),
            provider_uids: db.uids_by_id("auth_providers").unwrap(),
            keep_external_memberships: false,
        }
    }

    /// Group descriptions and user keys: the model identities of a node's rows.
    fn identities(db: &ConfigDb) -> BTreeSet<String> {
        let mut v: BTreeSet<String> = db
            .load_groups()
            .unwrap()
            .into_iter()
            .map(|g| g.description)
            .collect();
        v.extend(
            db.load_users()
                .unwrap()
                .into_iter()
                .map(|u| u.access_key_id),
        );
        v
    }

    fn joins(db: &ConfigDb) -> Vec<(char, String, String)> {
        let q = |sql: &str, kind: char| -> Vec<(char, String, String)> {
            db.conn
                .prepare(sql)
                .unwrap()
                .query_map([], |r| Ok((kind, r.get(0)?, r.get(1)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        let mut v = q(
            "SELECT g.description, u.access_key_id FROM group_members m \
             JOIN groups g ON g.id = m.group_id JOIN users u ON u.id = m.user_id",
            'm',
        );
        v.extend(q(
            "SELECT r.match_value, g.description FROM group_mapping_rules r \
             JOIN groups g ON g.id = r.group_id",
            'r',
        ));
        v.extend(q(
            "SELECT e.external_sub, u.access_key_id FROM external_identities e \
             JOIN users u ON u.id = e.user_id",
            'l',
        ));
        v
    }

    fn content(db: &ConfigDb) -> Vec<String> {
        let mut v: Vec<String> = joins(db)
            .into_iter()
            .map(|(k, a, b)| format!("{k}:{a}:{b}"))
            .collect();
        for t in ["users", "groups", "auth_providers"] {
            v.extend(names(db, t).into_iter().map(|n| format!("{t}:{n}")));
        }
        v.extend(held_payloads(db));
        v.sort();
        v
    }

    impl World {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let bucket = dir.path().join("bucket.db");
            {
                let db = ConfigDb::open_or_create(&bucket, PASS).unwrap();
                okta(&db, "https://a.example");
                db.conn
                    .execute("UPDATE sync_state SET sync_generation = 1", [])
                    .unwrap();
            }
            let nodes = (0..3)
                .map(|i| {
                    let path = dir.path().join(format!("n{i}.db"));
                    let base = dir.path().join(format!("n{i}.base"));
                    std::fs::copy(&bucket, &path).unwrap();
                    std::fs::copy(&bucket, &base).unwrap();
                    Node {
                        db: open(&path),
                        path,
                        base,
                        base_gen: 1,
                        pending: Vec::new(),
                    }
                })
                .collect();
            World {
                _dir: dir,
                bucket,
                gen: 1,
                nodes,
                granted: BTreeSet::new(),
                lost: BTreeSet::new(),
                deleted: BTreeSet::new(),
                next: 0,
                backup: None,
                unrevoked: Vec::new(),
            }
        }

        fn token(&mut self, p: &str) -> String {
            self.next += 1;
            format!("{p}{:013}", self.next)
        }

        fn grant(&mut self, i: usize, j: (char, String, String)) {
            self.granted.insert(j.clone());
            self.nodes[i].pending.push(j);
        }

        fn pull(&mut self, i: usize) {
            let n = &mut self.nodes[i];
            let base = n.base.exists().then_some(n.base.as_path());
            let before = id_holders(&n.db);
            let report = n.db.merge_iam_from(&self.bucket, base, PASS, 0).unwrap();
            for id in moved_ids(&before, &id_holders(&n.db)) {
                if !report.stale_user_ids.contains(&id) {
                    self.unrevoked.push((i, id));
                }
            }
            std::fs::copy(&self.bucket, &n.base).unwrap();
            n.base_gen = self.gen;
        }

        fn upload(&mut self, i: usize) {
            if self.nodes[i].base_gen != self.gen || !self.nodes[i].base.exists() {
                self.pull(i);
            }
            self.gen += 1;
            let n = &mut self.nodes[i];
            n.db.conn
                .execute("UPDATE sync_state SET sync_generation = ?1", [self.gen])
                .unwrap();
            std::fs::copy(&n.path, &self.bucket).unwrap();
            std::fs::copy(&n.path, &n.base).unwrap();
            n.base_gen = self.gen;
            n.pending.clear();
        }

        /// A whole-IAM write on node `i`: joins it removed are lost, rows it removed are deleted.
        fn rewrite(&mut self, i: usize, write: impl FnOnce(&ConfigDb)) {
            let (joins_before, rows_before) =
                (joins(&self.nodes[i].db), identities(&self.nodes[i].db));
            write(&self.nodes[i].db);
            let (joins_after, rows_after) =
                (joins(&self.nodes[i].db), identities(&self.nodes[i].db));
            self.lost.extend(
                joins_before
                    .into_iter()
                    .filter(|j| !joins_after.contains(j)),
            );
            self.deleted
                .extend(rows_before.difference(&rows_after).cloned());
        }

        fn check(&self) -> Result<(), TestCaseError> {
            prop_assert!(
                self.unrevoked.is_empty(),
                "sessions kept: {:?}",
                self.unrevoked
            );
            for (i, n) in self.nodes.iter().enumerate() {
                for j in joins(&n.db) {
                    prop_assert!(
                        self.granted.contains(&j),
                        "node {i}: {j:?} was never granted"
                    );
                }
            }
            Ok(())
        }

        fn apply(&mut self, op: Op) -> Result<(), TestCaseError> {
            match op {
                Op::CreateGroup(i, g) => {
                    let t = self.token("t");
                    let _ = self.nodes[i].db.create_group(GROUPS[g], &t, &[]);
                }
                Op::RenameGroup(i, a, b) => {
                    let db = &self.nodes[i].db;
                    if let Some(g) = db
                        .load_groups()
                        .unwrap()
                        .into_iter()
                        .find(|g| g.name == GROUPS[a])
                    {
                        let _ = db.update_group(
                            &CheckedRow::for_tests(g.id),
                            Some(GROUPS[b]),
                            None,
                            None,
                        );
                    }
                }
                Op::DeleteGroup(i, g) => {
                    let db = &self.nodes[i].db;
                    if let Some(g) = db
                        .load_groups()
                        .unwrap()
                        .into_iter()
                        .find(|x| x.name == GROUPS[g])
                    {
                        db.delete_group(&CheckedDelete::for_tests(g.id)).unwrap();
                        self.deleted.insert(g.description);
                    }
                }
                Op::CreateUser(i, u) => {
                    let k = self.token("AKT");
                    let _ = self.nodes[i].db.create_user(USERS[u], &k, "s", true, &[]);
                }
                Op::DeleteUser(i, u) => {
                    let db = &self.nodes[i].db;
                    if let Some(u) = db
                        .load_users()
                        .unwrap()
                        .into_iter()
                        .find(|x| x.name == USERS[u])
                    {
                        db.delete_user(&CheckedDelete::for_tests(u.id)).unwrap();
                        self.deleted.insert(u.access_key_id);
                    }
                }
                Op::AddMember(i, g, u) => {
                    let db = &self.nodes[i].db;
                    let g = db
                        .load_groups()
                        .unwrap()
                        .into_iter()
                        .find(|x| x.name == GROUPS[g]);
                    let u = db
                        .load_users()
                        .unwrap()
                        .into_iter()
                        .find(|x| x.name == USERS[u]);
                    if let (Some(g), Some(u)) = (g, u) {
                        if db.add_user_to_group(g.id, u.id).is_ok() {
                            self.grant(i, ('m', g.description, u.access_key_id));
                        }
                    }
                }
                Op::AddRule(i, g) => {
                    let v = self.token("i");
                    let db = &self.nodes[i].db;
                    if let Some(g) = db
                        .load_groups()
                        .unwrap()
                        .into_iter()
                        .find(|x| x.name == GROUPS[g])
                    {
                        db.create_group_mapping_rule(&CreateMappingRuleRequest {
                            provider_id: None,
                            priority: 0,
                            match_type: "email_domain".into(),
                            match_field: "email".into(),
                            match_value: v.clone(),
                            group_id: g.id,
                        })
                        .unwrap();
                        self.grant(i, ('r', v, g.description));
                    }
                }
                Op::SignIn(i, s) => {
                    let k = self.token("AKS");
                    let sub = format!("sub-{s}");
                    let db = &self.nodes[i].db;
                    let Some(p) = db.get_auth_provider_by_name("okta").unwrap() else {
                        return Ok(());
                    };
                    let subject =
                        super::super::super::auth_providers::SignInSubject::validated_by(&p, &sub)
                            .unwrap();
                    if db.find_external_identity(&subject).unwrap().is_some() {
                        return Ok(());
                    }
                    // The real path: the uid and the name come from the link; a re-attach keeps the row's key.
                    let made = db.test_iam().provision_external_user(
                        "Alex",
                        &k,
                        "s",
                        &subject,
                        None,
                        Some("Alex"),
                        None,
                        true,
                    );
                    if let Ok((u, _)) = made {
                        self.grant(i, ('l', sub, u.access_key_id));
                    }
                }
                Op::FreshJoin(i) => {
                    let n = &mut self.nodes[i];
                    let scratch = n.path.with_extension("scratch");
                    let _ = std::fs::remove_file(&scratch);
                    n.db = ConfigDb::open_or_create(&scratch, PASS).unwrap();
                    std::fs::remove_file(&n.path).unwrap();
                    let _ = std::fs::remove_file(&n.base);
                    n.db = ConfigDb::open_or_create(&n.path, PASS).unwrap();
                    for j in n.pending.drain(..) {
                        self.lost.insert(j);
                    }
                    self.pull(i);
                    self.check()?;
                }
                Op::Pull(i) => {
                    self.pull(i);
                    self.check()?;
                }
                Op::Upload(i) => {
                    self.upload(i);
                    self.check()?;
                }
                Op::Backup(i) => {
                    self.backup = Some(backup_of(&self.nodes[i].db));
                }
                Op::Restore(i, replace) => {
                    let Some(backup) = self.backup.clone() else {
                        return Ok(());
                    };
                    let mode = if replace {
                        super::super::super::restore::IamRestoreMode::Replace
                    } else {
                        super::super::super::restore::IamRestoreMode::Merge
                    };
                    self.rewrite(i, |db| {
                        db.restore_iam(&backup, mode, None, None).unwrap();
                    });
                    self.check()?;
                }
                Op::GuiImport(i, g, u) => {
                    let db = &self.nodes[i].db;
                    let group = db
                        .load_groups()
                        .unwrap()
                        .into_iter()
                        .find(|x| x.name == GROUPS[g]);
                    let user = db
                        .load_users()
                        .unwrap()
                        .into_iter()
                        .find(|x| x.name == USERS[u]);
                    let desc = match group {
                        Some(g) => g.description,
                        None => self.token("t"),
                    };
                    let key = match user {
                        Some(u) => u.access_key_id,
                        None => self.token("AKT"),
                    };
                    let mut yaml = import_yaml(&[(GROUPS[g], "m/*")], (USERS[u], &key, GROUPS[g]));
                    yaml.groups[0].description = desc.clone();
                    self.rewrite(i, |db| gui_import(db, &yaml));
                    self.grant(i, ('m', desc, key));
                    self.check()?;
                }
            }
            Ok(())
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 12, max_shrink_iters: 64, ..ProptestConfig::default() })]
        #[test]
        fn three_nodes_join_only_what_the_model_joined(ops in proptest::collection::vec(op(), 1..16)) {
            let mut w = World::new();
            for op in ops {
                w.apply(op)?;
            }
            for _ in 0..3 {
                for i in 0..3 {
                    w.upload(i);
                }
            }
            for i in 0..3 {
                w.pull(i);
            }
            w.check()?;
            let first = content(&w.nodes[0].db);
            for n in &w.nodes[1..] {
                prop_assert_eq!(&content(&n.db), &first);
            }
            // A membership whose ends nobody deleted and that no wipe dropped stays live.
            let live: BTreeSet<_> = joins(&w.nodes[0].db).into_iter().collect();
            for j in w.granted.iter().filter(|j| j.0 == 'm') {
                if w.lost.contains(j) || w.deleted.contains(&j.1) || w.deleted.contains(&j.2) {
                    continue;
                }
                prop_assert!(live.contains(j), "membership {j:?} lost");
            }
        }
    }
}

fn declarative_apply(db: &ConfigDb, yaml: &DeclarativeIam) {
    let actor = super::super::WriteActor::unattended(super::super::Unattended::Replace);
    db.iam_write(&actor, |tx| {
        crate::iam::reconcile_declarative_iam(
            tx,
            yaml,
            crate::config_sections::IamMode::Declarative,
        )
        .map_err(ConfigDbError::Other)
    })
    .unwrap();
}

fn enabled_users(db: &ConfigDb) -> Vec<String> {
    let mut v: Vec<String> = db
        .load_users()
        .unwrap()
        .into_iter()
        .filter(|u| u.enabled)
        .map(|u| u.name)
        .collect();
    v.sort();
    v
}

/// Test 13: a fresh declarative pod (no base) unions with a v30 copy that the
/// upgrade moved to v32: one alice, enabled, in one ops. A GUI node that flips
/// to declarative joins the same rows, and the next reconcile finds nothing to fix.
#[test]
fn a_fresh_declarative_pod_unions_with_a_migrated_v30_copy() {
    let dir = tempfile::tempdir().unwrap();
    let bucket = dir.path().join("bucket.db");
    {
        let old = ConfigDb::create_v29_for_test(&bucket, PASS);
        let g = old.create_group("ops", "", &[perm("ops/*")]).unwrap();
        let u = old
            .create_user("alice", "AKALICE000000001", "secret-secret-1", true, &[])
            .unwrap();
        old.conn
            .execute(
                "INSERT INTO group_members (group_id, user_id) VALUES (?1, ?2)",
                [g.id, u.id],
            )
            .unwrap();
        super::super::step_v29_to_v30(&old.conn).unwrap();
        old.conn.pragma_update(None, "user_version", 30).unwrap();
        old.conn
            .execute("UPDATE sync_state SET sync_generation = 3", [])
            .unwrap();
    }
    drop(open(&bucket));
    let yaml = import_yaml(&[("ops", "ops/*")], ("alice", "AKALICE000000001", "ops"));
    let fresh = dir.path().join("fresh.db");
    declarative_apply(&ConfigDb::open_or_create(&fresh, PASS).unwrap(), &yaml);
    open(&fresh).merge_iam_from(&bucket, None, PASS, 0).unwrap();
    let gui = dir.path().join("gui.db");
    {
        let db = ConfigDb::open_or_create(&gui, PASS).unwrap();
        let g = db.create_group("ops", "", &[perm("ops/*")]).unwrap();
        let u = db
            .create_user("alice", "AKALICE000000001", "secret-secret-1", true, &[])
            .unwrap();
        db.add_user_to_group(g.id, u.id).unwrap();
        declarative_apply(&db, &yaml);
        db.merge_iam_from(&bucket, None, PASS, 0).unwrap();
    }
    for p in [&fresh, &gui] {
        let db = open(p);
        assert_eq!(enabled_users(&db), vec!["alice"]);
        assert_eq!(names(&db, "users"), vec!["alice"]);
        assert_eq!(names(&db, "groups"), vec!["ops"]);
        assert_eq!(group_grants(&db, "AKALICE000000001"), one("ops/*"));
        assert_eq!(uid_in(&db, "groups", "ops"), n_uid("groups", "ops"));
        declarative_apply(&db, &yaml);
        assert_eq!(names(&db, "users"), vec!["alice"]);
    }
}

/// A suffixed name keeps the head of the name and fits the name limit.
#[test]
fn a_suffixed_name_keeps_its_head_and_fits_the_limit() {
    let uid = "0123456789abcdef0123456789abcdef";
    let long_name = "g".repeat(crate::names::NAME_MAX_LEN);
    for name in ["ops", long_name.as_str()] {
        let short = uid_suffixed_name(name, uid, |_| false);
        let long = uid_suffixed_name(name, uid, |c| c == short);
        let third = uid_suffixed_name(name, uid, |c| c == short || c == long);
        for n in [&short, &long, &third] {
            assert!(n.chars().count() <= crate::names::NAME_MAX_LEN, "{n}");
            assert!(n.starts_with(&name[..3]), "{n}");
        }
        assert_eq!(short.len() - short.rfind('-').unwrap(), 9);
        assert!(third.ends_with("-2"), "{third}");
    }
}

/// An old file opened as it is: no migration step runs.
fn open_unmigrated(p: &Path) -> ConfigDb {
    let (conn, _) = super::super::open_encrypted(p, PASS, "test").unwrap();
    ConfigDb {
        conn,
        local_path: p.to_path_buf(),
        s3_etag: None,
        connection_id: super::super::next_connection_id(),
        read_only: false,
    }
}

/// (external subject → access key) of every link.
fn links_to_keys(db: &ConfigDb) -> BTreeMap<String, String> {
    db.conn
        .prepare(
            "SELECT e.external_sub, u.access_key_id FROM external_identities e \
             JOIN users u ON u.id = e.user_id",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn two_idp_people_on_v30_nodes(mirror: bool) {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("base.db");
    {
        let old = ConfigDb::create_v29_for_test(&base, PASS);
        okta(&old, "https://a.example");
        super::super::step_v29_to_v30(&old.conn).unwrap();
        old.conn.pragma_update(None, "user_version", 30).unwrap();
        old.conn
            .execute("UPDATE sync_state SET sync_generation = 1", [])
            .unwrap();
    }
    let node = |name: &str, key: &str, sub: &str| -> PathBuf {
        let p = dir.path().join(name);
        std::fs::copy(&base, &p).unwrap();
        let db = open_unmigrated(&p);
        let pid = db.get_auth_provider_by_name("okta").unwrap().unwrap().id;
        let u = db.create_external_user("Alex", key, "s").unwrap();
        db.conn
            .execute(
                "INSERT INTO external_identities (user_id, provider_id, external_sub, email_verified) \
                 VALUES (?1, ?2, ?3, 1)",
                rusqlite::params![u.id, pid, sub],
            )
            .unwrap();
        p
    };
    let x = node("x.db", "AKALEXX000001", "sub-x");
    tick();
    let y = node("y.db", "AKALEXY000001", "sub-y");
    let (local, remote) = if mirror { (&y, &x) } else { (&x, &y) };
    open_unmigrated(remote)
        .conn
        .execute("UPDATE sync_state SET sync_generation = 2", [])
        .unwrap();
    for p in [&base, &x, &y] {
        let db = open(p);
        let version: i32 = db
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, super::super::SCHEMA_VERSION);
        assert!(
            names(&db, "users").is_empty(),
            "the upgrade deletes sign-in users"
        );
    }
    let l = open(local);
    l.merge_iam_from(remote, Some(&base), PASS, 0).unwrap();
    assert!(links_to_keys(&l).is_empty());
    assert!(names(&l, "users").is_empty(), "{:?}", names(&l, "users"));
}

/// Two IdP people sign in as Alex on two v30 nodes before a sync. The upgrade
/// deletes both rows on the live files, the copy and the base, so the merge
/// brings neither back; each person signs in again and gets their own user.
#[test]
fn two_idp_people_on_v30_nodes_are_deleted_by_the_upgrade() {
    two_idp_people_on_v30_nodes(false);
}

#[test]
fn two_idp_people_on_v30_nodes_are_deleted_by_the_upgrade_mirror() {
    two_idp_people_on_v30_nodes(true);
}

/// id → (uid, access key) of every user: who a session on that id acts as.
fn id_holders(db: &ConfigDb) -> BTreeMap<i64, (String, String)> {
    db.conn
        .prepare("SELECT id, uid, access_key_id FROM users")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// The local ids whose holder a merge changed (or removed).
fn moved_ids(
    before: &BTreeMap<i64, (String, String)>,
    after: &BTreeMap<i64, (String, String)>,
) -> Vec<i64> {
    before
        .iter()
        .filter(|(id, h)| after.get(id) != Some(h))
        .map(|(id, _)| *id)
        .collect()
}

/// Two merges after a split; the base of the second is the downloaded copy and
/// the peer wrote again. Each merge that gives a local id another holder ends
/// that id's sessions.
#[test]
fn every_merge_ends_the_sessions_of_an_id_that_changes_holder() {
    let t = trio(|_| {});
    pending_alex(&open(&t.local), "AKAAAAAAAAAAAAA1");
    pending_alex(&open(&t.remote), "AKBBBBBBBBBBBBB1");
    let mut moved_any = false;
    for round in 0..2 {
        if round == 1 {
            std::fs::copy(&t.remote, &t.base).unwrap();
            tick();
            open(&t.remote)
                .create_external_user("zed", "AKZED00000000001", "s")
                .unwrap();
        }
        let before = id_holders(&open(&t.local));
        let report = merge(&t);
        let moved = moved_ids(&before, &id_holders(&open(&t.local)));
        moved_any |= !moved.is_empty();
        for id in moved {
            assert!(
                report.stale_user_ids.contains(&id),
                "merge {round}: id {id} changed holder, its sessions stay: {report:?}"
            );
        }
    }
    assert!(moved_any, "the split moves an id");
}

/// A YAML team: group ops (`ops/*`), every user in ops, and okta if `okta`.
fn team(users: &[(&str, &str)], okta: bool) -> DeclarativeIam {
    DeclarativeIam {
        users: users
            .iter()
            .map(|(n, k)| DeclarativeUser {
                name: (*n).into(),
                access_key_id: (*k).into(),
                secret_access_key: format!("secret-of-{n}"),
                enabled: true,
                groups: vec!["ops".into()],
                permissions: vec![],
                auth_source: None,
            })
            .collect(),
        groups: vec![DeclarativeGroup {
            name: "ops".into(),
            description: String::new(),
            permissions: vec![perm("ops/*")],
        }],
        auth_providers: okta
            .then(|| crate::iam::DeclarativeAuthProvider {
                name: "okta".parse().unwrap(),
                provider_type: "oidc".into(),
                enabled: true,
                priority: 0,
                display_name: None,
                client_id: Some("cid".into()),
                client_secret: Some("okta-client-secret".into()),
                issuer_url: Some("https://a.example".into()),
                scopes: "openid".into(),
                extra_config: None,
            })
            .into_iter()
            .collect(),
        ..Default::default()
    }
}

/// Pods of one group: a persistent DB file and base each, one bucket copy.
struct Pods {
    _dir: tempfile::TempDir,
    bucket: PathBuf,
    gen: i64,
    dbs: Vec<PathBuf>,
    bases: Vec<PathBuf>,
    base_gen: Vec<i64>,
}

impl Pods {
    fn new(n: usize) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let file = |i: usize, ext: &str| dir.path().join(format!("p{i}.{ext}"));
        Pods {
            bucket: dir.path().join("bucket.db"),
            gen: 0,
            dbs: (0..n).map(|i| file(i, "db")).collect(),
            bases: (0..n).map(|i| file(i, "base")).collect(),
            base_gen: vec![0; n],
            _dir: dir,
        }
    }

    /// A boot as `startup.rs` runs it: the reconcile before the sync, and a diff
    /// that deletes a local row refuses the boot. Then a pull.
    fn boot(&mut self, i: usize, yaml: &DeclarativeIam) -> Result<(), String> {
        {
            let db = ConfigDb::open_or_create(&self.dbs[i], PASS).unwrap();
            let (diff, _) = crate::iam::preview_declarative_iam_at_boot(&db, yaml).unwrap();
            let deletes = diff.local_user_delete_count()
                + diff.groups_to_delete.len()
                + diff.providers_to_delete.len();
            if deletes > 0 {
                return Err(format!("pod {i}: the boot refuses {deletes} deletes"));
            }
            let boot = super::super::WriteActor::unattended(super::super::Unattended::Boot);
            db.iam_write(&boot, |tx| {
                crate::iam::reconcile_declarative_iam_at_boot(tx, yaml)
                    .map_err(ConfigDbError::Other)
            })
            .unwrap();
        }
        self.pull(i);
        Ok(())
    }

    /// The pod loses its DB and its base.
    fn wipe(&mut self, i: usize) {
        std::fs::remove_file(&self.dbs[i]).unwrap();
        let _ = std::fs::remove_file(&self.bases[i]);
    }

    fn pull(&mut self, i: usize) {
        if !self.bucket.exists() {
            return;
        }
        let base = self.bases[i].exists().then_some(self.bases[i].as_path());
        open(&self.dbs[i])
            .merge_iam_from(&self.bucket, base, PASS, 0)
            .unwrap();
        std::fs::copy(&self.bucket, &self.bases[i]).unwrap();
        self.base_gen[i] = self.gen;
    }

    fn upload(&mut self, i: usize) {
        if self.bucket.exists() && self.base_gen[i] != self.gen {
            self.pull(i);
        }
        self.gen += 1;
        open(&self.dbs[i])
            .conn
            .execute("UPDATE sync_state SET sync_generation = ?1", [self.gen])
            .unwrap();
        std::fs::copy(&self.dbs[i], &self.bucket).unwrap();
        std::fs::copy(&self.dbs[i], &self.bases[i]).unwrap();
        self.base_gen[i] = self.gen;
    }

    /// Two upload rounds, then every pod pulls.
    fn settle(&mut self) {
        for _ in 0..2 {
            for i in 0..self.dbs.len() {
                self.upload(i);
            }
        }
        for i in 0..self.dbs.len() {
            self.pull(i);
        }
    }

    /// Every pod holds `users` in ops, under name uids, and nothing else.
    fn assert_team(&self, users: &[(&str, &str)]) {
        let mut want: Vec<String> = users.iter().map(|(n, _)| n.to_string()).collect();
        want.sort();
        let first = {
            let db = open(&self.dbs[0]);
            let mut c = model_content(&db);
            c.sort();
            c
        };
        for (i, p) in self.dbs.iter().enumerate() {
            let db = open(p);
            assert_eq!(enabled_users(&db), want, "pod {i}");
            assert_eq!(names(&db, "groups"), vec!["ops"], "pod {i}");
            assert_eq!(
                uid_in(&db, "groups", "ops"),
                n_uid("groups", "ops"),
                "pod {i}"
            );
            for (n, k) in users {
                assert_eq!(uid_in(&db, "users", n), n_uid("users", n), "pod {i}");
                assert_eq!(group_grants(&db, k), one("ops/*"), "pod {i}: {n}");
            }
            assert!(held_payloads(&db).is_empty(), "pod {i}");
            let mut c = model_content(&db);
            c.sort();
            assert_eq!(c, first, "pod {i} differs from pod 0");
        }
    }

    fn assert_nothing_to_fix(&self, yaml: &DeclarativeIam) {
        for (i, p) in self.dbs.iter().enumerate() {
            let (diff, _) = crate::iam::preview_declarative_iam_at_boot(&open(p), yaml).unwrap();
            assert!(diff.is_empty(), "pod {i}: {diff:?}");
        }
    }
}

/// Users, groups, providers, memberships and links of a DB, by name.
fn model_content(db: &ConfigDb) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for t in ["users", "groups", "auth_providers"] {
        v.extend(names(db, t).into_iter().map(|n| format!("{t}:{n}")));
    }
    let mut q = db
        .conn
        .prepare(
            "SELECT g.name || '<' || u.name FROM group_members m \
             JOIN groups g ON g.id = m.group_id JOIN users u ON u.id = m.user_id \
             UNION ALL SELECT e.external_sub || '>' || u.name FROM external_identities e \
             JOIN users u ON u.id = e.user_id",
        )
        .unwrap();
    v.extend(q.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap));
    v
}

const ALICE: (&str, &str) = ("alice", "AKALICE000000001");
const BOB: (&str, &str) = ("bob", "AKBOB00000000001");

/// Test 13 (R3 B2): three declarative pods boot fresh, restart, and take an
/// attended apply that removes bob. The delete syncs, every pod restarts with
/// the new YAML, and a pod that loses its DB joins again: no pod serves bob.
#[test]
fn three_declarative_pods_boot_restart_and_remove_a_user() {
    let v1 = team(&[ALICE, BOB], false);
    let v2 = team(&[ALICE], false);
    let mut p = Pods::new(3);
    for i in 0..3 {
        p.boot(i, &v1).unwrap();
        p.upload(i);
    }
    p.settle();
    p.assert_team(&[ALICE, BOB]);
    for i in 0..3 {
        p.boot(i, &v1).unwrap();
    }
    p.settle();
    p.assert_team(&[ALICE, BOB]);
    p.assert_nothing_to_fix(&v1);

    declarative_apply(&open(&p.dbs[0]), &v2);
    p.upload(0);
    p.pull(1);
    p.pull(2);
    for i in 0..3 {
        p.boot(i, &v2).unwrap();
    }
    p.settle();
    p.assert_team(&[ALICE]);
    p.wipe(2);
    p.boot(2, &v2).unwrap();
    p.settle();
    p.assert_team(&[ALICE]);
    p.assert_nothing_to_fix(&v2);
}

/// Test 13 (R3 B3): a rollout adds okta on pod 0 first, and a person signs in
/// there. The other pods take the provider and the link by merge before their
/// own restart, then boot with the new YAML; one okta row everywhere.
#[test]
fn a_provider_rolled_out_on_one_pod_reaches_every_pod_with_its_link() {
    let v2 = team(&[ALICE], false);
    let v3 = team(&[ALICE], true);
    let mut p = Pods::new(3);
    for i in 0..3 {
        p.boot(i, &v2).unwrap();
        p.upload(i);
    }
    p.settle();
    p.boot(0, &v3).unwrap();
    {
        let db = open(&p.dbs[0]);
        let pid = db.get_auth_provider_by_name("okta").unwrap().unwrap().id;
        let u = db
            .create_external_user("Alex", "AKALEX0000000001", "s")
            .unwrap();
        db.create_external_identity(u.id, pid, "sub-1", None, None, None, true)
            .unwrap();
        // A boot reconcile removes an external user that a sign-in rebuilds; this one has more.
        db.update_user(
            &CheckedRow::for_tests(u.id),
            None,
            None,
            Some(&[perm("alex/*")]),
        )
        .unwrap();
    }
    p.upload(0);
    let link: BTreeMap<String, String> =
        [("sub-1".to_string(), "AKALEX0000000001".to_string())].into();
    for i in 1..3 {
        p.pull(i);
        let db = open(&p.dbs[i]);
        assert_eq!(links_to_keys(&db), link, "pod {i} took the link by merge");
        assert_eq!(
            uid_in(&db, "auth_providers", "okta"),
            n_uid("auth_providers", "okta"),
            "pod {i}"
        );
    }
    for i in 1..3 {
        p.boot(i, &v3).unwrap();
    }
    p.settle();
    let first = model_content(&open(&p.dbs[0]));
    for (i, path) in p.dbs.iter().enumerate() {
        let db = open(path);
        assert_eq!(names(&db, "auth_providers"), vec!["okta"], "pod {i}");
        assert_eq!(links_to_keys(&db), link, "pod {i} keeps the link");
        assert_eq!(model_content(&db), first, "pod {i} differs from pod 0");
        assert!(held_payloads(&db).is_empty(), "pod {i}");
    }
    p.assert_nothing_to_fix(&v3);
}

/// Test 13 (R3 B1): two synced GUI nodes; one flips to declarative by a runtime
/// apply while the other, still GUI, edits ops. The edit is held, not lost and
/// not live; after the second flip both nodes hold one ops and one alice under
/// name uids, and the next reconcile finds nothing to fix.
fn runtime_flip_then_peer_edit(first: usize) {
    let other = 1 - first;
    let yaml = team(&[ALICE], false);
    let mut p = Pods::new(2);
    {
        let db = ConfigDb::open_or_create(&p.dbs[first], PASS).unwrap();
        let g = db.create_group("ops", "", &[perm("ops/*")]).unwrap();
        let u = db
            .create_user(ALICE.0, ALICE.1, "secret-of-alice", true, &[])
            .unwrap();
        db.add_user_to_group(g.id, u.id).unwrap();
    }
    drop(ConfigDb::open_or_create(&p.dbs[other], PASS).unwrap());
    p.upload(first);
    p.pull(other);
    assert_ne!(
        uid_in(&open(&p.dbs[other]), "groups", "ops"),
        n_uid("groups", "ops"),
        "a GUI create has a random uid"
    );

    declarative_apply(&open(&p.dbs[first]), &yaml);
    p.upload(first);
    {
        let db = open(&p.dbs[other]);
        db.update_group(
            &CheckedRow::for_tests(gid(&db, "ops")),
            None,
            Some("peer-edit"),
            None,
        )
        .unwrap();
    }
    p.pull(other);
    declarative_apply(&open(&p.dbs[other]), &yaml);
    p.settle();
    for (i, path) in p.dbs.iter().enumerate() {
        let db = open(path);
        assert_eq!(names(&db, "groups"), vec!["ops"], "node {i}");
        assert_eq!(names(&db, "users"), vec!["alice"], "node {i}");
        assert_eq!(
            uid_in(&db, "groups", "ops"),
            n_uid("groups", "ops"),
            "node {i}"
        );
        assert_eq!(
            uid_in(&db, "users", "alice"),
            n_uid("users", "alice"),
            "node {i}"
        );
        assert_eq!(group_grants(&db, ALICE.1), one("ops/*"), "node {i}");
        let held = held_payloads(&db);
        assert!(
            held.iter().any(|h| h.contains("peer-edit")),
            "node {i}: the peer edit is held: {held:?}"
        );
        assert!(
            db.load_groups()
                .unwrap()
                .iter()
                .all(|g| g.description != "peer-edit"),
            "node {i}: the held edit is not live"
        );
    }
    p.assert_nothing_to_fix(&yaml);
}

#[test]
fn a_runtime_flip_then_a_peer_edit_keeps_one_identity_per_name() {
    runtime_flip_then_peer_edit(0);
}

#[test]
fn a_runtime_flip_then_a_peer_edit_keeps_one_identity_per_name_mirror() {
    runtime_flip_then_peer_edit(1);
}

/// A split moves the local person to a new uid and id; the remote person
/// takes the old id. Sessions bound to that old id must end.
#[test]
fn a_split_ends_the_sessions_of_the_moved_local_user() {
    let t = trio(|_| {});
    pending_alex(&open(&t.local), "AKAAAAAAAAAAAAA1");
    pending_alex(&open(&t.remote), "AKBBBBBBBBBBBBB1");
    let l_id = user(&open(&t.local), "Alex");
    assert_eq!(
        l_id,
        user(&open(&t.remote), "Alex"),
        "both nodes use one id"
    );
    let report = merge(&t);
    let l = open(&t.local);
    assert_eq!(
        l.get_user_by_id(l_id).unwrap().access_key_id,
        "AKBBBBBBBBBBBBB1",
        "the remote person takes the old id"
    );
    assert!(
        report.stale_user_ids.contains(&l_id),
        "the sessions of id {l_id} must end: {report:?}"
    );
}

fn uid_of_key(db: &ConfigDb, key: &str) -> String {
    db.conn
        .query_row(
            "SELECT uid FROM users WHERE access_key_id = ?1",
            [key],
            |r| r.get(0),
        )
        .unwrap()
}

/// A live file older than its merge base (a `.db.bak` put back over it) is
/// rebased onto the base: the rows it lacks stay, the published uid keeps the
/// base's person, and the old file's own person is kept aside.
#[test]
fn a_merge_with_a_live_file_older_than_its_base_rebases_onto_the_base() {
    let t = trio(|_| {});
    let grant = |db: &ConfigDb, resource: &str| {
        db.conn
            .execute(
                "INSERT INTO permissions (user_id, effect, actions, resources) \
                 SELECT id, 'Allow', '[\"read\"]', ?1 FROM users WHERE name = 'Alex'",
                [format!("[\"{resource}\"]")],
            )
            .unwrap();
    };
    pending_alex(&open(&t.local), "AKAAAAAAAAAAAAA1");
    grant(&open(&t.local), "releases/*");
    tick();
    pending_alex(&open(&t.remote), "AKBBBBBBBBBBBBB1");
    grant(&open(&t.remote), "downloads/*");
    open(&t.remote)
        .create_user("zed", "AKZED00000000001", "s", true, &[])
        .unwrap();
    let dir = t.base.parent().unwrap().to_path_buf();
    let rewound = dir.join("local.db.bak");
    std::fs::copy(&t.local, &rewound).unwrap();
    // R uploads (generation 2); L pulls it: the split, then the copy becomes L's base.
    let bucket = dir.join("bucket.db");
    let rbase = dir.join("rbase.db");
    upload(&t.remote, &bucket, &rbase, 2);
    let first = open(&t.local)
        .merge_iam_from(&bucket, Some(&t.base), PASS, 0)
        .unwrap();
    assert!(first.base_used);
    std::fs::copy(&bucket, &t.base).unwrap();
    // The old file goes back over the live file; the base stays.
    std::fs::copy(&rewound, &t.local).unwrap();
    let report = open(&t.local)
        .merge_iam_from(&bucket, Some(&t.base), PASS, 0)
        .unwrap();
    let u = n_uid("users", "Alex");
    let old_person = |db: &ConfigDb| {
        assert!(
            db.get_user_by_access_key("AKAAAAAAAAAAAAA1")
                .unwrap()
                .is_none(),
            "the old file's person is not live"
        );
        assert!(
            held_payloads(db)
                .iter()
                .any(|p| p.contains("AKAAAAAAAAAAAAA1") && p.contains("releases/*")),
            "the old file's person is kept aside: {:?}",
            held_payloads(db)
        );
    };
    {
        let l = open(&t.local);
        assert!(
            names(&l, "users").contains(&"zed".to_string()),
            "zed is kept"
        );
        assert_eq!(uid_of_key(&l, "AKBBBBBBBBBBBBB1"), u);
        assert_eq!(
            user_grants(&l, "AKBBBBBBBBBBBBB1"),
            vec!["[\"downloads/*\"]"]
        );
        old_person(&l);
    }
    // L uploads; R pulls it against its own base.
    upload(&t.local, &bucket, &dir.join("lbase.db"), 3);
    pull(&t.remote, &bucket, &rbase);
    let r = open(&t.remote);
    assert!(
        names(&r, "users").contains(&"zed".to_string()),
        "zed is kept on R"
    );
    assert_eq!(
        uid_of_key(&r, "AKBBBBBBBBBBBBB1"),
        u,
        "R's person keeps the published uid"
    );
    assert_eq!(
        user_grants(&r, "AKBBBBBBBBBBBBB1"),
        vec!["[\"downloads/*\"]"]
    );
    old_person(&r);
    assert!(report.base_used, "the base stands in for the old file");
    assert!(report.live_older_than_base, "{report:?}");
}

fn member(db: &ConfigDb, group: &str, user_name: &str) -> bool {
    db.conn
        .query_row(
            "SELECT count(*) FROM group_members m JOIN groups g ON g.id = m.group_id \
             JOIN users u ON u.id = m.user_id WHERE g.name = ?1 AND u.name = ?2",
            [group, user_name],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
        > 0
}

/// The base disables a person whom the live file, put back from an older copy,
/// has enabled: the rebase ends that person's sessions.
#[test]
fn a_rebase_ends_the_sessions_of_a_person_the_base_disabled() {
    let t = trio(|db| {
        db.create_external_user("ext", "AKEXT00000000001", "s")
            .unwrap();
    });
    let dir = t.base.parent().unwrap().to_path_buf();
    let bucket = dir.join("bucket.db");
    open(&t.remote)
        .conn
        .execute("UPDATE users SET enabled = 0 WHERE name = 'ext'", [])
        .unwrap();
    upload(&t.remote, &bucket, &t.base, 2);
    let ext = user(&open(&t.local), "ext");
    let report = open(&t.local)
        .merge_iam_from(&bucket, Some(&t.base), PASS, 0)
        .unwrap();
    assert!(report.live_older_than_base, "{report:?}");
    assert!(report.stale_user_ids.contains(&ext), "{report:?}");
}

/// A peer deletes a user and an admin membership after this node's base; the
/// live file is then put back from an older copy. Neither comes back.
#[test]
fn a_rebase_keeps_a_peer_delete_made_after_the_base() {
    let t = trio(|db| {
        db.create_user("mallory", "AKMALLORY0000001", "s", true, &[])
            .unwrap();
        db.create_user("dana", "AKDANA0000000001", "s", true, &[])
            .unwrap();
        let g = db.create_group("admins", "", &[perm("*")]).unwrap();
        db.add_user_to_group(g.id, user(db, "dana")).unwrap();
    });
    let dir = t.base.parent().unwrap().to_path_buf();
    let bucket = dir.join("bucket.db");
    let rbase = dir.join("rbase.db");
    let old = dir.join("local.db.bak");
    std::fs::copy(&t.local, &old).unwrap();
    // L uploads (generation 2); R pulls it.
    upload(&t.local, &bucket, &t.base, 2);
    std::fs::copy(&bucket, &rbase).unwrap();
    pull(&t.remote, &bucket, &rbase);
    tick();
    {
        let r = open(&t.remote);
        r.delete_user(&CheckedDelete::for_tests(user(&r, "mallory")))
            .unwrap();
        r.conn
            .execute(
                "DELETE FROM group_members WHERE user_id = (SELECT id FROM users WHERE name = 'dana')",
                [],
            )
            .unwrap();
    }
    upload(&t.remote, &bucket, &rbase, 3);
    std::fs::copy(&old, &t.local).unwrap();
    let report = open(&t.local)
        .merge_iam_from(&bucket, Some(&t.base), PASS, 0)
        .unwrap();
    assert!(report.live_older_than_base, "{report:?}");
    upload(&t.local, &bucket, &dir.join("lbase.db"), 4);
    pull(&t.remote, &bucket, &rbase);
    for (node, path) in [("L", &t.local), ("R", &t.remote)] {
        let db = open(path);
        assert_eq!(
            names(&db, "users"),
            vec!["dana"],
            "{node}: mallory stays deleted"
        );
        assert!(
            !member(&db, "admins", "dana"),
            "{node}: dana stays out of admins"
        );
        assert!(
            held_payloads(&db).is_empty(),
            "{node}: {:?}",
            held_payloads(&db)
        );
    }
}

/// Test 19, declarative variant: three declarative pods with persistent files,
/// two YAML documents, boots, wipes, attended applies, sign-ins and restores.
mod declarative_model {
    use super::*;
    use proptest::prelude::*;

    const CAROL: (&str, &str) = ("carol", "AKCAROL000000001");
    const YAML_NAMES: [(&str, &str); 5] = [
        ("users", "alice"),
        ("users", "bob"),
        ("users", "carol"),
        ("groups", "ops"),
        ("auth_providers", "okta"),
    ];

    fn yamls() -> [DeclarativeIam; 2] {
        [team(&[ALICE, BOB], true), team(&[ALICE, CAROL], true)]
    }

    #[derive(Clone, Debug)]
    enum Op {
        Boot(usize),
        Wipe(usize),
        /// An attended apply of YAML `v` on a pod; later boots use `v`.
        Rollout(usize, usize),
        SignIn(usize, usize),
        Pull(usize),
        Upload(usize),
        Backup(usize),
        /// A zip restore under the current YAML: the restore, then the reconcile.
        Restore(usize, bool),
    }

    fn op() -> impl Strategy<Value = Op> {
        let n = 0usize..3;
        prop_oneof![
            n.clone().prop_map(Op::Boot),
            n.clone().prop_map(Op::Wipe),
            (n.clone(), 0usize..2).prop_map(|(n, v)| Op::Rollout(n, v)),
            (n.clone(), 0usize..2).prop_map(|(n, s)| Op::SignIn(n, s)),
            n.clone().prop_map(Op::Pull),
            n.clone().prop_map(Op::Upload),
            n.clone().prop_map(Op::Backup),
            (n, any::<bool>()).prop_map(|(n, r)| Op::Restore(n, r)),
        ]
    }

    struct World {
        pods: Pods,
        yamls: [DeclarativeIam; 2],
        current: usize,
        backup: Option<super::super::super::restore::IamBackup>,
        next: u32,
    }

    impl World {
        /// Every YAML name holds its name uid, and no YAML name is suffixed.
        fn check(&self) -> Result<(), TestCaseError> {
            for (i, p) in self.pods.dbs.iter().enumerate() {
                if !p.exists() {
                    continue;
                }
                let db = open(p);
                for (table, name) in YAML_NAMES {
                    for n in names(&db, table) {
                        if n == name {
                            prop_assert_eq!(uid_in(&db, table, name), n_uid(table, name));
                        }
                        prop_assert!(
                            !n.starts_with(&format!("{name}-")),
                            "pod {}: {} {} is suffixed",
                            i,
                            table,
                            n
                        );
                    }
                }
            }
            Ok(())
        }

        fn apply(&mut self, op: Op) -> Result<(), TestCaseError> {
            let yaml = self.yamls[self.current].clone();
            match op {
                // A refused boot leaves the pod as it was (it does not start).
                Op::Boot(i) => {
                    let _ = self.pods.boot(i, &yaml);
                }
                Op::Wipe(i) => {
                    if self.pods.dbs[i].exists() {
                        self.pods.wipe(i);
                    }
                    self.pods.boot(i, &yaml).unwrap();
                }
                Op::Rollout(i, v) => {
                    if self.pods.dbs[i].exists() {
                        self.current = v;
                        declarative_apply(&open(&self.pods.dbs[i]), &self.yamls[v]);
                    }
                }
                Op::SignIn(i, s) => {
                    if !self.pods.dbs[i].exists() {
                        return Ok(());
                    }
                    self.next += 1;
                    let db = open(&self.pods.dbs[i]);
                    let Some(p) = db.get_auth_provider_by_name("okta").unwrap() else {
                        return Ok(());
                    };
                    let sub = format!("sub-{s}");
                    let subject =
                        super::super::super::auth_providers::SignInSubject::validated_by(&p, &sub)
                            .unwrap();
                    if db.find_external_identity(&subject).unwrap().is_none() {
                        // The real path: the uid comes from the link, so pods agree on it.
                        let Ok((u, _)) = db.test_iam().provision_external_user(
                            "ext",
                            &format!("AKEXT{:011}", self.next),
                            "s",
                            &subject,
                            None,
                            Some("ext"),
                            None,
                            true,
                        ) else {
                            return Ok(());
                        };
                        // More than a sign-in rebuilds, so a boot keeps the user.
                        db.update_user(
                            &CheckedRow::for_tests(u.id),
                            None,
                            None,
                            Some(&[perm("x/*")]),
                        )
                        .unwrap();
                    }
                }
                Op::Pull(i) => {
                    if self.pods.dbs[i].exists() {
                        self.pods.pull(i);
                    }
                }
                Op::Upload(i) => {
                    if self.pods.dbs[i].exists() {
                        self.pods.upload(i);
                    }
                }
                Op::Backup(i) => {
                    if self.pods.dbs[i].exists() {
                        self.backup = Some(super::model::backup_of(&open(&self.pods.dbs[i])));
                    }
                }
                Op::Restore(i, replace) => {
                    let (Some(backup), true) = (self.backup.clone(), self.pods.dbs[i].exists())
                    else {
                        return Ok(());
                    };
                    let mode = if replace {
                        super::super::super::restore::IamRestoreMode::Replace
                    } else {
                        super::super::super::restore::IamRestoreMode::Merge
                    };
                    let db = open(&self.pods.dbs[i]);
                    db.restore_iam(&backup, mode, None, None).unwrap();
                    declarative_apply(&db, &yaml);
                }
            }
            self.check()
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 12, max_shrink_iters: 64, ..ProptestConfig::default() })]
        #[test]
        fn three_declarative_pods_converge_on_the_yaml(ops in proptest::collection::vec(op(), 1..16)) {
            let mut w = World { pods: Pods::new(3), yamls: yamls(), current: 0, backup: None, next: 0 };
            // A first boot syncs at once: without a base, a merge is a union with no deletes.
            for i in 0..3 {
                w.pods.boot(i, &w.yamls[0]).unwrap();
                w.pods.upload(i);
            }
            w.pods.settle();
            for op in ops {
                w.apply(op)?;
            }
            w.pods.settle();
            let yaml = w.yamls[w.current].clone();
            // A pod that holds a user of the other YAML refuses to boot; the operator applies the YAML.
            for i in 0..3 {
                if w.pods.boot(i, &yaml).is_err() {
                    let db = open(&w.pods.dbs[i]);
                    let (diff, _) = crate::iam::preview_declarative_iam_at_boot(&db, &yaml).unwrap();
                    prop_assert!(diff.groups_to_delete.is_empty() && diff.providers_to_delete.is_empty());
                    for (_, name) in &diff.users_to_delete {
                        let other = w.yamls.iter().any(|y| y.users.iter().any(|u| &u.name == name));
                        prop_assert!(other && !yaml.users.iter().any(|u| &u.name == name), "pod {}: {}", i, name);
                    }
                    w.pods.pull(i);
                    declarative_apply(&open(&w.pods.dbs[i]), &yaml);
                    w.pods.upload(i);
                }
            }
            w.pods.settle();
            for i in 0..3 {
                let booted = w.pods.boot(i, &yaml);
                prop_assert!(booted.is_ok(), "{:?}", booted);
            }
            w.pods.settle();
            w.check()?;
            let first = model_content(&open(&w.pods.dbs[0]));
            let mut want: Vec<String> = yaml.users.iter().map(|u| u.name.clone()).collect();
            want.sort();
            for (i, p) in w.pods.dbs.iter().enumerate() {
                let db = open(p);
                prop_assert_eq!(&model_content(&db), &first, "pod {} differs from pod 0", i);
                let declared: Vec<String> = enabled_users(&db)
                    .into_iter()
                    .filter(|n| !n.starts_with("ext"))
                    .collect();
                prop_assert_eq!(&declared, &want, "pod {}", i);
                prop_assert_eq!(names(&db, "groups"), vec!["ops".to_string()]);
                let (diff, _) = crate::iam::preview_declarative_iam_at_boot(&db, &yaml).unwrap();
                prop_assert!(diff.is_empty(), "pod {}: {:?}", i, diff);
            }
        }
    }
}

// ---- Stored user references (jobs) across merges ----

/// The delete-job principal that the user `name` stores on `db` now.
fn job_of(db: &ConfigDb, name: &str) -> crate::maintenance::principal::Principal {
    let u = db
        .load_users()
        .unwrap()
        .into_iter()
        .find(|u| u.name == name)
        .unwrap_or_else(|| panic!("no user {name}"));
    let index = match crate::iam::IamIndex::build_bound_state(
        db.load_iam_snapshot().unwrap(),
        crate::iam::EmptyIamOutcome::DenyAll,
    ) {
        crate::iam::IamState::Iam(index) => index,
        _ => panic!("an IAM index"),
    };
    let binding = db.read_binding(u.id).unwrap().expect("a binding");
    let published = index.user_by_binding(&binding).expect("the published row");
    crate::maintenance::principal::Principal::User {
        user: crate::iam::user_ref::UserRef::of(&published),
        client_ip: None,
    }
}

/// The access key that `job` acts as on `db` now, or why it stops.
fn acts_as(
    db: &ConfigDb,
    job: &crate::maintenance::principal::Principal,
) -> Result<String, String> {
    use crate::api::admin::objects::BulkActor;
    let iam = crate::iam::IamIndex::build_bound_state(
        db.load_iam_snapshot().unwrap(),
        crate::iam::EmptyIamOutcome::DenyAll,
    );
    let chain = std::sync::Arc::new(crate::admission::AdmissionChain::from_config_parts(
        &Default::default(),
        &[],
    ));
    match BulkActor::for_principal(&iam, job, &chain)? {
        BulkActor::User { user, .. } => Ok(user.access_key_id.clone()),
        BulkActor::Unrestricted => Ok("unrestricted".into()),
    }
}

/// Two users made before the first sync take one id on two nodes; the merge
/// gives that id to the remote user: the local user's job stops.
#[test]
fn a_job_stops_when_a_merge_gives_its_user_id_to_another_person() {
    let t = trio(|_| {});
    open(&t.local)
        .create_user(
            "alice",
            "AKALICE000000001",
            "s1",
            true,
            &[perm("releases/*")],
        )
        .unwrap();
    open(&t.remote)
        .create_user(
            "bob",
            "AKBOB00000000001",
            "s2",
            true,
            &[perm("downloads/*")],
        )
        .unwrap();
    let job = job_of(&open(&t.local), "alice");
    assert_eq!(
        acts_as(&open(&t.local), &job).as_deref(),
        Ok("AKALICE000000001")
    );
    merge(&t);
    let now = acts_as(&open(&t.local), &job);
    assert!(
        now.is_err(),
        "the job of alice must stop, not act as {now:?}"
    );
}

/// A split moves the local user away; the next merge gives the published uid
/// its remote id again. The job of the moved user stays stopped.
#[test]
fn a_job_of_a_split_user_stays_stopped_after_a_second_merge() {
    let t = trio(|_| {});
    pending_alex(&open(&t.local), "AKAAAAAAAAAAAAA1");
    pending_alex(&open(&t.remote), "AKBBBBBBBBBBBBB1");
    let job = job_of(&open(&t.local), "Alex");
    merge(&t);
    let now = acts_as(&open(&t.local), &job);
    assert!(now.is_err(), "after the split: {now:?}");
    // The downloaded copy becomes the base; the remote node uploads again.
    std::fs::copy(&t.remote, &t.base).unwrap();
    tick();
    open(&t.remote)
        .create_external_user("zed", "AKZED00000000001", "s")
        .unwrap();
    merge(&t);
    let now = acts_as(&open(&t.local), &job);
    assert!(now.is_err(), "after the second merge: {now:?}");
}

/// A user deleted on this node, then a merge that writes another person at
/// the same uid and id: the deleted user's queued job stays stopped.
#[test]
fn a_merge_that_recreates_a_deleted_pair_stops_the_job() {
    let t = trio(|_| {});
    pending_alex(&open(&t.local), "AKAAAAAAAAAAAAA1");
    pending_alex(&open(&t.remote), "AKBBBBBBBBBBBBB1");
    let job = job_of(&open(&t.local), "Alex");
    open(&t.local)
        .conn
        .execute("DELETE FROM users WHERE name = 'Alex'", [])
        .unwrap();
    merge(&t);
    let l = open(&t.local);
    assert_eq!(
        name_of(&l, "AKBBBBBBBBBBBBB1"),
        "Alex",
        "the remote Alex arrives"
    );
    let now = acts_as(&l, &job);
    assert!(now.is_err(), "the deleted user's job must stop: {now:?}");
}

/// A live file older than its base, whose own Alex shares uid and id with the
/// base's Alex: the rebase keeps the base's person, and the old file's job
/// does not move to that person.
#[test]
fn a_rebased_old_file_does_not_hand_its_jobs_to_the_base_person() {
    let t = trio(|_| {});
    {
        let b = open(&t.base);
        pending_alex(&b, "AKYYYYYYYYYYYYY1");
        b.conn
            .execute("UPDATE sync_state SET sync_generation = 3", [])
            .unwrap();
    }
    std::fs::copy(&t.base, &t.remote).unwrap();
    pending_alex(&open(&t.local), "AKXXXXXXXXXXXXX1");
    let job = job_of(&open(&t.local), "Alex");
    let report = merge(&t);
    assert!(report.live_older_than_base, "{report:?}");
    let now = acts_as(&open(&t.local), &job);
    assert_ne!(
        now.as_deref(),
        Ok("AKYYYYYYYYYYYYY1"),
        "the old file's job acts as the base's Alex"
    );
    assert!(now.is_err(), "{now:?}");
}

/// A node whose live file goes back (a promoted `.db.bak`) merges and
/// uploads; a peer that pulls keeps its own Alex's job on its own Alex.
#[test]
fn a_peer_job_never_acts_as_the_rewound_nodes_person() {
    let t = trio(|_| {});
    pending_alex(&open(&t.local), "AKAAAAAAAAAAAAA1");
    pending_alex(&open(&t.remote), "AKBBBBBBBBBBBBB1");
    // The remote node uploaded its Alex: its copy is the next generation.
    open(&t.remote)
        .conn
        .execute("UPDATE sync_state SET sync_generation = 2", [])
        .unwrap();
    let dir = t.base.parent().unwrap().to_path_buf();
    let rewound = dir.join("local.db.bak");
    std::fs::copy(&t.local, &rewound).unwrap();
    let job = job_of(&open(&t.remote), "Alex");
    merge(&t);
    std::fs::copy(&t.remote, &t.base).unwrap();
    std::fs::copy(&rewound, &t.local).unwrap();
    merge(&t);
    let bucket = dir.join("bucket.db");
    upload(&t.local, &bucket, &dir.join("lbase.db"), 3);
    pull(&t.remote, &bucket, &t.base);
    let now = acts_as(&open(&t.remote), &job);
    assert_ne!(
        now.as_deref(),
        Ok("AKAAAAAAAAAAAAA1"),
        "the peer's job acts as the rewound node's Alex"
    );
}

/// The published index of `db`, with its bindings.
fn bound_index(db: &ConfigDb) -> crate::iam::IamIndex {
    match crate::iam::IamIndex::build_bound_state(
        db.load_iam_snapshot().unwrap(),
        crate::iam::EmptyIamOutcome::DenyAll,
    ) {
        crate::iam::IamState::Iam(index) => index,
        _ => panic!("an IAM index"),
    }
}

/// A restore gives every binding a new token: a job from before it stops, and
/// a user that the restore keeps gets a working reference again.
#[test]
fn a_restore_stops_old_references_and_keeps_new_sign_ins() {
    use super::super::restore::IamRestoreMode;
    for mode in [IamRestoreMode::Merge, IamRestoreMode::Replace] {
        let dir = tempfile::tempdir().unwrap();
        let db = open(&dir.path().join("c.db"));
        db.create_user("dana", "AKDANA0000000001", "s", true, &[perm("releases/*")])
            .unwrap();
        let job = job_of(&db, "dana");
        let backup = model::backup_of(&db);
        db.restore_iam(&backup, mode, None, None).unwrap();
        let now = acts_as(&db, &job);
        assert!(
            now.is_err(),
            "{mode:?}: a job from before the restore runs: {now:?}"
        );
        let fresh = job_of(&db, "dana");
        assert_eq!(
            acts_as(&db, &fresh).as_deref(),
            Ok("AKDANA0000000001"),
            "{mode:?}"
        );
    }
}

/// A sign-in reads its binding, then a split moves the person before the mint:
/// the old binding mints nothing; a binding read after the change does.
#[test]
fn a_binding_read_before_a_split_mints_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir.path().join("c.db"));
    let id = db
        .create_user("dana", "AKDANA0000000001", "s", true, &[])
        .unwrap()
        .id;
    let read = db.read_binding(id).unwrap().expect("a binding");
    db.conn
        .execute(
            "UPDATE users SET uid = '0123456789abcdef0123456789abcdef' WHERE id = ?1",
            [id],
        )
        .unwrap();
    let index = bound_index(&db);
    assert!(
        index.user_by_binding(&read).is_none(),
        "an old binding mints"
    );
    let now = db.read_binding(id).unwrap().expect("a binding");
    assert!(index.user_by_binding(&now).is_some());
}

/// Two users swap keys: the session that signed in with the first key does
/// not reach the user that holds that key now.
#[test]
fn a_session_after_a_key_hand_over_does_not_reach_the_keeper() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir.path().join("c.db"));
    let alice = db
        .create_user("alice", "AKALICE000000001", "s", true, &[])
        .unwrap()
        .id;
    db.create_user("bob", "AKBOB00000000001", "s", true, &[])
        .unwrap();
    let index = bound_index(&db);
    let read = db.read_binding(alice).unwrap().expect("a binding");
    let session = crate::iam::user_ref::KeyedRef::of(&index.user_by_binding(&read).unwrap());
    assert_eq!(
        index.resolve_keyed(&session).map(|u| u.name.as_str()),
        Some("alice")
    );
    db.conn
        .execute_batch(
            "UPDATE users SET access_key_id = 'AKSPARE000000001' WHERE name = 'alice';
             UPDATE users SET access_key_id = 'AKALICE000000001' WHERE name = 'bob';",
        )
        .unwrap();
    let index = bound_index(&db);
    assert_eq!(
        index.get("AKALICE000000001").map(|u| u.name.as_str()),
        Some("bob")
    );
    assert!(
        index.resolve_keyed(&session).is_none(),
        "the session reaches bob"
    );
}
