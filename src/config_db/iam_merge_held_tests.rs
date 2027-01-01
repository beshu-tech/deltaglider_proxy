// SPDX-License-Identifier: BUSL-1.1

//! A merge removes a row version only when the base holds it; every other
//! version stays live or goes to `iam_held_rows`.

use super::super::auth_providers::{
    CreateAuthProviderRequest, CreateMappingRuleRequest, UpdateMappingRuleRequest,
};
use super::*;
use crate::api::admin::row_version::{CheckedDelete, CheckedRow};
use crate::config_sections::IamMode;
use crate::iam::Permission;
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

fn merge(t: &Trio) -> MergeReport {
    open(&t.local)
        .merge_iam_from(&t.remote, Some(&t.base), PASS, 0)
        .unwrap()
}

fn tick() {
    std::thread::sleep(std::time::Duration::from_millis(5));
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

fn count(db: &ConfigDb, sql: &str, arg: &str) -> i64 {
    db.conn.query_row(sql, [arg], |r| r.get(0)).unwrap()
}

/// Where a row is, read by raw SQL: "live", "held" or "lost". `live_sql`
/// counts live rows that match `needle`; a held row matches by its payload.
fn place(db: &ConfigDb, live_sql: &str, table: &str, needle: &str) -> &'static str {
    if count(db, live_sql, needle) > 0 {
        return "live";
    }
    let has_held = count(
        db,
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        "iam_held_rows",
    ) > 0;
    if has_held {
        let held: i64 = db
            .conn
            .query_row(
                "SELECT count(*) FROM iam_held_rows WHERE source_table = ?1 \
                 AND instr(payload, ?2) > 0",
                [table, needle],
                |r| r.get(0),
            )
            .unwrap();
        if held > 0 {
            return "held";
        }
    }
    "lost"
}

const RULE: &str = "SELECT count(*) FROM group_mapping_rules WHERE match_value = ?1";
const GROUP: &str = "SELECT count(*) FROM groups WHERE name = ?1";
const USER: &str = "SELECT count(*) FROM users WHERE name = ?1";
const MEMBER: &str = "SELECT count(*) FROM group_members m JOIN groups g ON g.id = m.group_id \
     JOIN users u ON u.id = m.user_id WHERE g.name || '/' || u.name = ?1";
const IDENTITY: &str = "SELECT count(*) FROM external_identities WHERE external_sub = ?1";

fn rule(provider_id: Option<i64>, value: &str, group_id: i64) -> CreateMappingRuleRequest {
    CreateMappingRuleRequest {
        provider_id,
        priority: 0,
        match_type: "email_domain".into(),
        match_field: "email".into(),
        match_value: value.into(),
        group_id,
    }
}

fn group_id(db: &ConfigDb, name: &str) -> i64 {
    db.load_groups()
        .unwrap()
        .into_iter()
        .find(|g| g.name == name)
        .unwrap()
        .id
}

fn user_id(db: &ConfigDb, name: &str) -> i64 {
    db.load_users()
        .unwrap()
        .into_iter()
        .find(|u| u.name == name)
        .unwrap()
        .id
}

/// The uid of the row `name` of `table`.
fn uid(db: &ConfigDb, table: &str, name: &str) -> String {
    db.conn
        .query_row(
            &format!("SELECT uid FROM {table} WHERE name = ?1"),
            [name],
            |r| r.get(0),
        )
        .unwrap()
}

fn held_count(db: &ConfigDb) -> i64 {
    db.conn
        .query_row("SELECT count(*) FROM iam_held_rows", [], |r| r.get(0))
        .unwrap()
}

fn delete_group(db: &ConfigDb, name: &str) {
    db.delete_group(&CheckedDelete::for_tests(group_id(db, name)))
        .unwrap();
}

fn seed_okta(db: &ConfigDb) {
    db.create_auth_provider(&CreateAuthProviderRequest {
        name: "okta".parse().unwrap(),
        provider_type: "oidc".into(),
        enabled: true,
        priority: 0,
        display_name: None,
        client_id: None,
        client_secret: None,
        issuer_url: None,
        scopes: "openid".into(),
        extra_config: None,
    })
    .unwrap();
}

/// The merge's live tables equal LOCAL here, so nothing but the hold is new.
#[test]
fn a_peer_rule_on_a_group_deleted_here_is_held() {
    let t = trio(|db| {
        db.create_group("eng", "", &[]).unwrap();
    });
    delete_group(&open(&t.local), "eng");
    {
        let r = open(&t.remote);
        r.create_group_mapping_rule(&rule(None, "acme.example", group_id(&r, "eng")))
            .unwrap();
    }
    merge(&t);
    let l = open(&t.local);
    assert_eq!(
        place(&l, RULE, "group_mapping_rules", "acme.example"),
        "held",
        "the peer's rule is lost"
    );
    assert_eq!(
        count(&l, GROUP, "eng"),
        0,
        "the delete wins in the live tables"
    );
}

#[test]
fn a_rule_added_here_on_a_group_a_peer_deleted_is_held() {
    let t = trio(|db| {
        db.create_group("eng", "", &[]).unwrap();
    });
    delete_group(&open(&t.remote), "eng");
    {
        let l = open(&t.local);
        l.create_group_mapping_rule(&rule(None, "acme.example", group_id(&l, "eng")))
            .unwrap();
    }
    let report = merge(&t);
    let l = open(&t.local);
    assert_eq!(
        place(&l, RULE, "group_mapping_rules", "acme.example"),
        "held",
        "the local rule is lost"
    );
    assert_eq!(count(&l, GROUP, "eng"), 0);
    assert!(report
        .conflicts
        .iter()
        .any(|c| c.resolution == "held" && c.table == "group_mapping_rules"));
}

#[test]
fn a_peer_member_and_group_edit_are_held() {
    let t = trio(|db| {
        db.create_group("eng", "", &[]).unwrap();
        db.create_user("u1", "AKU1000000001", "s1", true, &[])
            .unwrap();
    });
    delete_group(&open(&t.local), "eng");
    tick();
    {
        let r = open(&t.remote);
        let g = group_id(&r, "eng");
        r.add_user_to_group(g, user_id(&r, "u1")).unwrap();
        r.update_group(
            &CheckedRow::for_tests(g),
            None,
            Some("edited-on-peer"),
            Some(&[perm("x/*")]),
        )
        .unwrap();
    }
    let u1 = uid(&open(&t.local), "users", "u1");
    merge(&t);
    let l = open(&t.local);
    assert_eq!(
        place(&l, GROUP, "groups", "edited-on-peer"),
        "held",
        "the peer's group edit is lost"
    );
    assert_eq!(
        place(
            &l,
            MEMBER,
            "group_members",
            &format!("\"user_id\":\"{u1}\"")
        ),
        "held",
        "the peer's membership is lost"
    );
    assert_eq!(count(&l, GROUP, "eng"), 0);
}

/// An admin membership is held; a sign-in membership and a sign-in link are not.
#[test]
fn a_user_deleted_here_keeps_a_peer_admin_membership_aside() {
    let t = trio(|db| {
        seed_okta(db);
        db.create_group("auditors", "", &[]).unwrap();
        db.create_group("eng", "", &[]).unwrap();
        db.create_external_user("alice", "AKALICE000001", "s")
            .unwrap();
    });
    {
        let l = open(&t.local);
        l.delete_user(&CheckedDelete::for_tests(user_id(&l, "alice")))
            .unwrap();
    }
    {
        let r = open(&t.remote);
        let a = user_id(&r, "alice");
        let p = r.get_auth_provider_by_name("okta").unwrap().unwrap().id;
        r.create_external_identity(a, p, "sub-alice", None, None, None, true)
            .unwrap();
        r.add_user_to_group(group_id(&r, "auditors"), a).unwrap();
        r.add_sign_in_memberships(a, &[group_id(&r, "eng")])
            .unwrap();
    }
    merge(&t);
    let l = open(&t.local);
    let (auditors, eng) = (uid(&l, "groups", "auditors"), uid(&l, "groups", "eng"));
    assert_eq!(
        place(
            &l,
            MEMBER,
            "group_members",
            &format!("\"group_id\":\"{auditors}\"")
        ),
        "held",
        "the admin membership is lost"
    );
    assert_eq!(
        place(
            &l,
            MEMBER,
            "group_members",
            &format!("\"group_id\":\"{eng}\"")
        ),
        "lost",
        "a sign-in membership is made again by a sign-in"
    );
    assert_eq!(
        place(&l, IDENTITY, "external_identities", "sub-alice"),
        "lost"
    );
    assert_eq!(count(&l, USER, "alice"), 0);
}

#[test]
fn a_provider_deleted_here_keeps_a_peer_rule_aside() {
    let t = trio(|db| {
        seed_okta(db);
        let g = db.create_group("eng", "", &[]).unwrap();
        db.create_group_mapping_rule(&rule(None, "any-provider.example", g.id))
            .unwrap();
        db.create_external_user("alice", "AKALICE000001", "s")
            .unwrap();
    });
    {
        let l = open(&t.local);
        let p = l.get_auth_provider_by_name("okta").unwrap().unwrap().id;
        l.delete_auth_provider(&CheckedDelete::for_tests(p))
            .unwrap();
    }
    {
        let r = open(&t.remote);
        let p = r.get_auth_provider_by_name("okta").unwrap().unwrap().id;
        r.create_external_identity(user_id(&r, "alice"), p, "sub-alice", None, None, None, true)
            .unwrap();
        r.create_group_mapping_rule(&rule(Some(p), "acme.example", group_id(&r, "eng")))
            .unwrap();
    }
    merge(&t);
    let l = open(&t.local);
    assert_eq!(
        place(&l, RULE, "group_mapping_rules", "acme.example"),
        "held",
        "the peer's rule is lost"
    );
    assert_eq!(
        place(&l, IDENTITY, "external_identities", "sub-alice"),
        "lost"
    );
    assert_eq!(
        place(&l, RULE, "group_mapping_rules", "any-provider.example"),
        "live"
    );
}

/// A rule the deleting node saw (equal to the base) goes with its group.
#[test]
fn a_dependant_the_deleter_saw_is_dropped_not_held() {
    let t = trio(|db| {
        let g = db.create_group("eng", "", &[]).unwrap();
        db.create_group_mapping_rule(&rule(None, "acme.example", g.id))
            .unwrap();
    });
    delete_group(&open(&t.local), "eng");
    let report = merge(&t);
    let l = open(&t.local);
    assert_eq!(
        place(&l, RULE, "group_mapping_rules", "acme.example"),
        "lost"
    );
    assert_eq!(held_count(&l), 0);
    assert!(report.conflicts.is_empty());
}

/// A rename is the renaming node's own change: a delete of the old name on
/// the other node keeps the renamed row and its admin memberships aside.
#[test]
fn a_user_renamed_on_a_peer_and_deleted_here_is_held() {
    let t = trio(|db| {
        let g = db.create_group("eng", "", &[]).unwrap();
        let u = db
            .create_user("alice", "AKALICE000001", "s1", true, &[])
            .unwrap();
        db.add_user_to_group(g.id, u.id).unwrap();
    });
    {
        let l = open(&t.local);
        l.delete_user(&CheckedDelete::for_tests(user_id(&l, "alice")))
            .unwrap();
    }
    let alice = uid(&open(&t.remote), "users", "alice");
    {
        let r = open(&t.remote);
        r.update_user_with_keys(
            &CheckedRow::for_tests(user_id(&r, "alice")),
            Some("alice2"),
            None,
            None,
            None,
        )
        .unwrap();
    }
    merge(&t);
    let l = open(&t.local);
    assert_eq!(
        place(&l, USER, "users", "alice2"),
        "held",
        "the rename is lost"
    );
    // The peer did not change the membership: the base holds it, so the delete covers it.
    assert_eq!(
        place(
            &l,
            MEMBER,
            "group_members",
            &format!("\"user_id\":\"{alice}\"")
        ),
        "lost"
    );
    assert_eq!(count(&l, USER, "alice2") + count(&l, USER, "alice"), 0);
}

/// `delete beats edit` stays in the live tables; the edit is kept aside.
#[test]
fn a_delete_beats_a_concurrent_edit_and_keeps_the_edit_aside() {
    let t = trio(|db| {
        db.create_user("u1", "AKU1000000001", "s1", true, &[perm("a/*")])
            .unwrap();
    });
    {
        let l = open(&t.local);
        l.delete_user(&CheckedDelete::for_tests(user_id(&l, "u1")))
            .unwrap();
    }
    {
        let r = open(&t.remote);
        r.update_user(
            &CheckedRow::for_tests(user_id(&r, "u1")),
            None,
            Some(false),
            None,
        )
        .unwrap();
    }
    let report = merge(&t);
    let l = open(&t.local);
    assert_eq!(count(&l, USER, "u1"), 0);
    assert_eq!(place(&l, USER, "users", "AKU1000000001"), "held");
    assert_eq!(report.conflicts.len(), 1);
    assert_eq!(report.conflicts[0].resolution, "held");
    let payload: String = l
        .conn
        .query_row("SELECT payload FROM iam_held_rows", [], |r| r.get(0))
        .unwrap();
    assert!(!payload.contains("secret_access_key"), "{payload}");
}

#[test]
fn one_membership_with_two_origins_merges_to_admin() {
    let t = trio(|db| {
        db.create_group("eng", "", &[]).unwrap();
        db.create_user("u1", "AKU1000000001", "s1", true, &[])
            .unwrap();
    });
    {
        let l = open(&t.local);
        l.add_sign_in_memberships(user_id(&l, "u1"), &[group_id(&l, "eng")])
            .unwrap();
    }
    {
        let r = open(&t.remote);
        r.add_user_to_group(group_id(&r, "eng"), user_id(&r, "u1"))
            .unwrap();
    }
    let report = merge(&t);
    let l = open(&t.local);
    let origin: String = l
        .conn
        .query_row("SELECT origin FROM group_members", [], |r| r.get(0))
        .unwrap();
    assert_eq!(origin, "admin");
    assert!(report.conflicts.is_empty(), "{:?}", report.conflicts);
}

/// A merge result whose child names a parent it does not hold is refused,
/// never written with a NULL parent (a NULL provider means every provider).
#[test]
fn write_merged_refuses_an_unresolved_parent_name() {
    let db = ConfigDb::in_memory(PASS).unwrap();
    seed_okta(&db);
    let g = db.create_group("eng", "", &[]).unwrap();
    let p = db.get_auth_provider_by_name("okta").unwrap().unwrap().id;
    db.create_group_mapping_rule(&rule(Some(p), "acme.example", g.id))
        .unwrap();
    let snap = read_snapshot(&db.conn, "main").unwrap();
    let mut merged: Merged = snap
        .iter()
        .map(|(t, rows)| {
            let rows = rows
                .iter()
                .map(|(k, e)| (k.clone(), (e.clone(), Side::Local)))
                .collect();
            (*t, rows)
        })
        .collect();
    merged.get_mut("auth_providers").unwrap().clear();
    let plan = plan_ids(&merged, &snap, &snap);
    let err = immediate_tx(&db.conn, |c| write_merged(c, &merged, &plan))
        .map(|_| ())
        .unwrap_err();
    assert!(err.to_string().contains("does not hold"), "{err}");
    assert_eq!(count(&db, RULE, "acme.example"), 1, "rolled back");
}

/// Nodes and a bucket as files; `pull` and `upload` follow `config_db_sync`.
struct Cluster {
    _dir: tempfile::TempDir,
    nodes: Vec<(PathBuf, PathBuf)>,
    bucket: PathBuf,
}

impl Cluster {
    fn new(n: usize, seed: impl FnOnce(&ConfigDb)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let bucket = dir.path().join("bucket.db");
        {
            let db = ConfigDb::open_or_create(&bucket, PASS).unwrap();
            seed(&db);
            db.conn
                .execute("UPDATE sync_state SET sync_generation = 1", [])
                .unwrap();
        }
        let nodes = (0..n)
            .map(|i| {
                let db = dir.path().join(format!("n{i}.db"));
                let base = dir.path().join(format!("n{i}.db.sync-base"));
                std::fs::copy(&bucket, &db).unwrap();
                std::fs::copy(&bucket, &base).unwrap();
                (db, base)
            })
            .collect();
        Self {
            _dir: dir,
            nodes,
            bucket,
        }
    }

    fn db(&self, i: usize) -> ConfigDb {
        open(&self.nodes[i].0)
    }

    fn pull(&self, i: usize) {
        let (db, base) = &self.nodes[i];
        let tmp = db.with_extension("dl");
        std::fs::copy(&self.bucket, &tmp).unwrap();
        open(db).merge_iam_from(&tmp, Some(base), PASS, 0).unwrap();
        std::fs::rename(&tmp, base).unwrap();
    }

    fn upload(&self, i: usize) {
        let (db, base) = &self.nodes[i];
        open(db).next_sync_generation(Some(base), PASS).unwrap();
        std::fs::copy(db, &self.bucket).unwrap();
        std::fs::copy(db, base).unwrap();
    }

    /// Live and held content of node `i`, without ids and bookkeeping.
    fn content(&self, i: usize) -> Vec<String> {
        let db = self.db(i);
        let snap = read_snapshot(&db.conn, "main").unwrap();
        let mut out: Vec<String> = snap
            .iter()
            .flat_map(|(t, rows)| rows.values().map(move |e| held_payload(t, e)))
            .collect();
        out.sort();
        out
    }
}

#[test]
fn held_rows_converge_across_three_nodes_and_a_discard_reaches_all() {
    let c = Cluster::new(3, |db| {
        db.create_group("eng", "", &[]).unwrap();
    });
    // Node 1 adds a rule and uploads first; node 0 deletes the group and merges on its CAS retry.
    {
        let db = c.db(1);
        db.create_group_mapping_rule(&rule(None, "acme.example", group_id(&db, "eng")))
            .unwrap();
    }
    c.upload(1);
    delete_group(&c.db(0), "eng");
    c.pull(0);
    c.upload(0);
    c.pull(1);
    c.pull(2);
    for i in 0..3 {
        assert_eq!(
            place(&c.db(i), RULE, "group_mapping_rules", "acme.example"),
            "held",
            "node {i}"
        );
    }
    assert_eq!(c.content(0), c.content(1));
    assert_eq!(c.content(0), c.content(2));
    // A discard on node 2 reaches the others and is not held again.
    let key: String = c
        .db(2)
        .conn
        .query_row("SELECT hold_key FROM iam_held_rows", [], |r| r.get(0))
        .unwrap();
    c.db(2).discard_held_row(&key).unwrap().unwrap();
    c.upload(2);
    c.pull(0);
    c.pull(1);
    for i in 0..3 {
        assert_eq!(held_count(&c.db(i)), 0, "node {i}");
    }
}

#[test]
fn two_unseen_versions_of_one_rule_are_both_held() {
    let c = Cluster::new(3, |db| {
        let g = db.create_group("eng", "", &[]).unwrap();
        db.create_group_mapping_rule(&rule(None, "v0.example", g.id))
            .unwrap();
    });
    let edit = |i: usize, value: &str| {
        let db = c.db(i);
        let id = db.load_group_mapping_rules().unwrap()[0].id;
        db.update_group_mapping_rule(
            &CheckedRow::for_tests(id),
            &UpdateMappingRuleRequest {
                provider_id: None,
                priority: None,
                match_type: None,
                match_field: None,
                match_value: Some(value.into()),
                group_id: None,
            },
        )
        .unwrap();
    };
    delete_group(&c.db(0), "eng");
    c.upload(0);
    edit(1, "a.example");
    edit(2, "b.example");
    c.pull(1);
    c.upload(1);
    c.pull(2);
    let db = c.db(2);
    assert_eq!(place(&db, RULE, "group_mapping_rules", "a.example"), "held");
    assert_eq!(place(&db, RULE, "group_mapping_rules", "b.example"), "held");
    assert_eq!(held_count(&db), 2);
}

/// Two nodes hold one row; a discard on one before the other uploads comes
/// back once. Nothing is lost and nothing is granted: accepted.
#[test]
fn a_discard_can_come_back_once_in_one_race() {
    let c = Cluster::new(3, |db| {
        db.create_group("eng", "", &[]).unwrap();
    });
    {
        let db = c.db(2);
        db.create_group_mapping_rule(&rule(None, "acme.example", group_id(&db, "eng")))
            .unwrap();
    }
    c.upload(2);
    delete_group(&c.db(0), "eng");
    delete_group(&c.db(1), "eng");
    c.pull(0);
    c.pull(1);
    c.upload(0);
    let key: String = c
        .db(0)
        .conn
        .query_row("SELECT hold_key FROM iam_held_rows", [], |r| r.get(0))
        .unwrap();
    c.db(0).discard_held_row(&key).unwrap().unwrap();
    c.upload(0);
    c.pull(1);
    assert_eq!(held_count(&c.db(1)), 1, "node 1 keeps its own hold");
    c.upload(1);
    c.pull(0);
    assert_eq!(held_count(&c.db(0)), 1);
    assert_eq!(count(&c.db(0), RULE, "acme.example"), 0);
}

/// A restore on one node and a discard on another: the restore wins.
#[test]
fn a_restore_on_one_node_beats_a_discard_on_another() {
    let c = Cluster::new(2, |db| {
        let g = db.create_group("eng", "", &[]).unwrap();
        db.create_group_mapping_rule(&rule(None, "v0.example", g.id))
            .unwrap();
    });
    {
        let db = c.db(1);
        let id = db.load_group_mapping_rules().unwrap()[0].id;
        db.update_group_mapping_rule(
            &CheckedRow::for_tests(id),
            &UpdateMappingRuleRequest {
                provider_id: None,
                priority: None,
                match_type: None,
                match_field: None,
                match_value: Some("acme.example".into()),
                group_id: None,
            },
        )
        .unwrap();
    }
    c.upload(1);
    {
        let db = c.db(0);
        let id = db.load_group_mapping_rules().unwrap()[0].id;
        db.delete_group_mapping_rule(&CheckedRow::for_tests(id))
            .unwrap();
    }
    c.pull(0);
    c.upload(0);
    c.pull(1);
    let key: String = c
        .db(0)
        .conn
        .query_row("SELECT hold_key FROM iam_held_rows", [], |r| r.get(0))
        .unwrap();
    c.db(0).restore_held_row(&key).unwrap().unwrap();
    c.db(1).discard_held_row(&key).unwrap().unwrap();
    c.upload(1);
    c.pull(0);
    c.upload(0);
    c.pull(1);
    for i in 0..2 {
        let db = c.db(i);
        assert_eq!(
            place(&db, RULE, "group_mapping_rules", "acme.example"),
            "live"
        );
        assert_eq!(held_count(&db), 0);
    }
}

/// Held group versions restore onto their own uid only.
#[test]
fn a_held_group_restores_only_while_its_uid_and_name_are_free() {
    let c = Cluster::new(3, |db| {
        db.create_group("eng", "", &[]).unwrap();
    });
    let describe = |i: usize, d: &str| {
        let db = c.db(i);
        db.update_group(
            &CheckedRow::for_tests(group_id(&db, "eng")),
            None,
            Some(d),
            None,
        )
        .unwrap();
    };
    delete_group(&c.db(0), "eng");
    c.upload(0);
    describe(1, "a");
    describe(2, "b");
    c.pull(1);
    c.upload(1);
    c.pull(2);
    let db = c.db(2);
    let keys: Vec<String> = db
        .conn
        .prepare("SELECT hold_key FROM iam_held_rows WHERE source_table = 'groups'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(keys.len(), 2);
    // A group of another uid holds the name: today's refusal.
    let other = db.create_group("eng", "", &[]).unwrap();
    let refused = db.restore_held_row(&keys[0]).unwrap_err();
    assert!(
        refused.to_string().contains("A group named eng exists"),
        "{refused}"
    );
    db.delete_group(&CheckedDelete::for_tests(other.id))
        .unwrap();
    db.restore_held_row(&keys[0]).unwrap().unwrap();
    // The uid is live again: the other version cannot restore.
    let refused = db.restore_held_row(&keys[1]).unwrap_err();
    assert!(refused.to_string().contains("exists again"), "{refused}");
    assert_eq!(count(&db, GROUP, "eng"), 1);
}

#[test]
fn held_rows_list_with_a_named_line_and_why_a_restore_waits() {
    let t = trio(|db| {
        db.create_group("eng", "", &[]).unwrap();
    });
    delete_group(&open(&t.local), "eng");
    {
        let r = open(&t.remote);
        r.create_group_mapping_rule(&rule(None, "acme.example", group_id(&r, "eng")))
            .unwrap();
    }
    merge(&t);
    let rows = open(&t.local).load_held_rows(IamMode::Gui).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].kind, "mapping_rule");
    assert_eq!(
        rows[0].label,
        "Sign-in mapping rule email domain acme.example → group eng"
    );
    assert_eq!(
        rows[0].blocked_by.as_deref(),
        Some("The group this change was for no longer exists. Discard this change.")
    );
}

/// R60-3: a held child keeps the name of its gone parent, so two such rows read apart.
#[test]
fn a_held_membership_names_its_group_that_no_table_holds() {
    let t = trio(|db| {
        db.create_group("eng", "", &[]).unwrap();
        db.create_group("ops", "", &[]).unwrap();
        db.create_external_user("alice", "AKALICE000001", "s")
            .unwrap();
    });
    {
        let l = open(&t.local);
        delete_group(&l, "eng");
        delete_group(&l, "ops");
    }
    {
        let r = open(&t.remote);
        let a = user_id(&r, "alice");
        r.add_user_to_group(group_id(&r, "eng"), a).unwrap();
        r.add_user_to_group(group_id(&r, "ops"), a).unwrap();
    }
    merge(&t);
    let mut labels: Vec<String> = open(&t.local)
        .load_held_rows(IamMode::Gui)
        .unwrap()
        .into_iter()
        .map(|r| r.label)
        .collect();
    labels.sort();
    assert_eq!(labels, ["alice in group eng", "alice in group ops"]);
}

/// A row that an older release held has no kept names: the old words stay.
#[test]
fn a_held_rule_without_kept_names_says_a_deleted_group() {
    let t = trio(|_| {});
    let db = open(&t.local);
    seed_held(
        &db,
        "group_mapping_rules:legacy",
        "group_mapping_rules",
        &held_rule_payload("g_gone"),
    );
    let rows = db.load_held_rows(IamMode::Gui).unwrap();
    assert!(
        rows[0].label.ends_with("→ group a deleted group"),
        "{}",
        rows[0].label
    );
}

/// Seed one held row by raw SQL: the merge writes only well-formed rows.
fn seed_held(db: &ConfigDb, key: &str, table: &str, payload: &str) {
    db.conn
        .execute(
            "INSERT INTO iam_held_rows (hold_key, source_table, payload, held_at) \
             VALUES (?1, ?2, ?3, '2026-12-31 10:00:00')",
            [key, table, payload],
        )
        .unwrap();
}

fn held_rule_payload(group: &str) -> String {
    serde_json::json!({
        "table": "group_mapping_rules",
        "row": { "group_id": group, "match_field": "email", "match_type": "email_domain",
                 "match_value": "acme.example", "priority": 0, "provider_id": null },
        "children": [],
    })
    .to_string()
}

/// A kept-aside rule on a claim that no link stores is never restored.
#[test]
fn a_held_rule_on_a_claim_that_is_not_stored_is_never_restored() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir.path().join("s.db"));
    db.create_group("eng", "", &[]).unwrap();
    let payload = held_rule_payload(&uid(&db, "groups", "eng"))
        .replace("\"email_domain\"", "\"claim_value\"")
        .replace("\"match_field\":\"email\"", "\"match_field\":\"sid\"");
    assert!(payload.contains("\"sid\""), "{payload}");
    seed_held(
        &db,
        "group_mapping_rules:s",
        "group_mapping_rules",
        &payload,
    );
    let refused = db.restore_held_row("group_mapping_rules:s").unwrap_err();
    assert!(matches!(refused, ConfigDbError::Refused(_)), "{refused}");
    assert!(db.load_group_mapping_rules().unwrap().is_empty());
}

#[test]
fn held_rows_in_declarative_mode_say_why_a_restore_is_off() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir.path().join("d.db"));
    db.create_group("eng", "", &[]).unwrap();
    seed_held(
        &db,
        "group_mapping_rules:a",
        "group_mapping_rules",
        &held_rule_payload(&uid(&db, "groups", "eng")),
    );
    assert_eq!(db.load_held_rows(IamMode::Gui).unwrap()[0].blocked_by, None);
    let rows = db.load_held_rows(IamMode::Declarative).unwrap();
    assert!(
        rows[0]
            .blocked_by
            .as_deref()
            .is_some_and(|b| b.contains("declarative IAM mode")),
        "{rows:?}"
    );
}

/// One bad row never hides the others; it is discarded, never restored.
#[test]
fn an_unreadable_held_row_is_listed_apart_and_never_restored() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir.path().join("u.db"));
    db.create_group("eng", "", &[]).unwrap();
    seed_held(
        &db,
        "group_mapping_rules:a",
        "group_mapping_rules",
        &held_rule_payload(&uid(&db, "groups", "eng")),
    );
    seed_held(&db, "group_members:b", "group_members", "not json");
    seed_held(&db, "group_members:c", "group_members", r#"{"row": 7}"#);
    let unknown =
        held_rule_payload(&uid(&db, "groups", "eng")).replace("group_mapping_rules", "later_table");
    seed_held(&db, "later_table:d", "later_table", &unknown);
    let rows = db.load_held_rows(IamMode::Gui).unwrap();
    let kinds: Vec<(&str, &str)> = rows.iter().map(|r| (r.key.as_str(), r.kind)).collect();
    assert_eq!(
        kinds,
        [
            ("group_mapping_rules:a", "mapping_rule"),
            ("group_members:b", "unreadable"),
            ("group_members:c", "unreadable"),
            ("later_table:d", "unreadable"),
        ]
    );
    for r in &rows[1..] {
        assert!(
            r.blocked_by.as_deref().unwrap().contains("cannot restore"),
            "{r:?}"
        );
        let refused = db.restore_held_row(&r.key).unwrap_err();
        assert!(matches!(refused, ConfigDbError::Refused(_)), "{refused}");
    }
    assert!(rows[3].label.contains("later_table"), "{:?}", rows[3]);
    assert_eq!(count(&db, RULE, "acme.example"), 0);
    for key in ["group_members:b", "group_members:c", "later_table:d"] {
        db.discard_held_row(key).unwrap().unwrap();
    }
    assert_eq!(held_count(&db), 1);
}

#[test]
fn a_held_group_names_every_permission_its_restore_grants_again() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir.path().join("g.db"));
    let group = serde_json::json!({
        "table": "groups",
        "row": { "uid": n_uid("groups", "eng"), "name": "eng", "description": "" },
        "children": [
            { "effect": "Allow", "actions": "[\"read\",\"list\"]", "resources": "[\"releases/*\"]" },
            { "effect": "Deny", "actions": "[\"delete\"]", "resources": "[\"*\"]",
              "conditions_json": "{\"IpAddress\":{\"aws:SourceIp\":\"10.0.0.0/8\"}}" },
        ],
    })
    .to_string();
    seed_held(&db, "groups:a", "groups", &group);
    seed_held(
        &db,
        "groups:b",
        "groups",
        &serde_json::json!({ "row": { "uid": n_uid("groups", "ops"), "name": "ops",
            "description": null }, "children": [] })
        .to_string(),
    );
    let rows = db.load_held_rows(IamMode::Gui).unwrap();
    assert_eq!(
        rows[0].label,
        "Group eng. Restore grants again: (1) Allow read, list on releases/*; \
         (2) Deny delete on * with conditions"
    );
    assert_eq!(rows[1].label, "Group ops with no permission rule");
}

/// Review proof (s57b): a held group whose permission rows are malformed was
/// restored with a Deny turned into an Allow and a condition dropped. One row
/// per defect, so each defect alone must make its row unreadable.
#[test]
fn a_malformed_permission_row_never_restores_wider() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir.path().join("p.db"));
    let defects = [
        // A Deny child without `effect`.
        serde_json::json!({ "actions": "[\"delete\"]", "resources": "[\"prod/*\"]" }),
        // An Allow whose conditions do not parse.
        serde_json::json!({ "effect": "Allow", "actions": "[\"read\"]", "resources": "[\"*\"]",
            "conditions_json": "{not json" }),
    ];
    for (i, child) in defects.iter().enumerate() {
        let group = serde_json::json!({
            "table": "groups",
            "row": { "name": format!("eng{i}"), "description": "" },
            "children": [child],
        })
        .to_string();
        seed_held(&db, &format!("groups:p{i}"), "groups", &group);
    }
    let rows = db.load_held_rows(IamMode::Gui).unwrap();
    assert_eq!(rows.len(), defects.len());
    for r in &rows {
        assert_eq!(r.kind, "unreadable", "{r:?}");
        let refused = db.restore_held_row(&r.key).unwrap_err();
        assert!(matches!(refused, ConfigDbError::Refused(_)), "{refused}");
    }
    assert!(db.load_groups().unwrap().is_empty());
}

/// Every column that a restore reads must be present with its type; nothing defaults.
#[test]
fn a_held_row_with_a_missing_or_mistyped_column_is_unreadable() {
    use serde_json::{Map, Value};
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir.path().join("c.db"));
    let group = |child: Value| {
        serde_json::json!({ "row": { "uid": n_uid("groups", "eng"), "name": "eng",
            "description": "" }, "children": [child] })
        .to_string()
    };
    let ok_child = serde_json::json!({ "effect": "Deny", "actions": "[\"delete\"]",
        "resources": "[\"prod/*\"]", "conditions_json": null });
    let eng_uid = n_uid("groups", "eng");
    let mut rule = serde_json::json!({ "row": { "group_id": eng_uid, "match_field": "email",
        "match_type": "email_domain", "match_value": "acme.example", "priority": 0,
        "provider_id": null } });
    let rule_with = |edit: &dyn Fn(&mut Map<String, Value>)| {
        let mut r = rule.clone();
        edit(r["row"].as_object_mut().unwrap());
        r.to_string()
    };
    let with = |edit: &dyn Fn(&mut Map<String, Value>)| {
        let mut c = ok_child.clone();
        edit(c.as_object_mut().unwrap());
        group(c)
    };
    let bad: Vec<(&str, String)> = vec![
        (
            "groups",
            with(&|c| {
                c.remove("effect");
            }),
        ),
        (
            "groups",
            with(&|c| {
                c.insert("effect".into(), "deny".into());
            }),
        ),
        (
            "groups",
            with(&|c| {
                c.insert("conditions_json".into(), "{not json".into());
            }),
        ),
        (
            "groups",
            with(&|c| {
                c.insert("conditions_json".into(), 7.into());
            }),
        ),
        (
            "groups",
            with(&|c| {
                c.insert("actions".into(), "not a list".into());
            }),
        ),
        (
            "groups",
            with(&|c| {
                c.insert("actions".into(), "[1]".into());
            }),
        ),
        (
            "groups",
            with(&|c| {
                c.insert("actions".into(), "[\"fly\"]".into());
            }),
        ),
        (
            "groups",
            with(&|c| {
                c.remove("resources");
            }),
        ),
        (
            "groups",
            with(&|c| {
                c.insert("resources".into(), "[]".into());
            }),
        ),
        (
            "groups",
            serde_json::json!({ "row": { "uid": eng_uid, "name": "eng", "description": "" } })
                .to_string(),
        ),
        (
            "groups",
            serde_json::json!({ "row": { "uid": eng_uid, "description": "" }, "children": [] })
                .to_string(),
        ),
        (
            "groups",
            serde_json::json!({ "row": { "name": "eng", "description": "" }, "children": [] })
                .to_string(),
        ),
        (
            "groups",
            serde_json::json!({ "row": { "uid": "eng", "name": "eng", "description": "" },
                "children": [] })
            .to_string(),
        ),
        (
            "group_mapping_rules",
            rule_with(&|r| {
                r.remove("match_value");
            }),
        ),
        (
            "group_mapping_rules",
            rule_with(&|r| {
                r.remove("match_type");
            }),
        ),
        (
            "group_mapping_rules",
            rule_with(&|r| {
                r.insert("match_field".into(), 1.into());
            }),
        ),
        (
            "group_mapping_rules",
            rule_with(&|r| {
                r.remove("provider_id");
            }),
        ),
        (
            "group_mapping_rules",
            rule_with(&|r| {
                r.insert("priority".into(), "0".into());
            }),
        ),
        (
            "group_mapping_rules",
            rule_with(&|r| {
                r.remove("group_id");
            }),
        ),
        (
            "group_members",
            r#"{"row": {"group_id": "eng"}}"#.to_string(),
        ),
        // The admin API refuses each of these, so a restore refuses them too.
        (
            "groups",
            serde_json::json!({ "row": { "uid": n_uid("groups", "bad name!"),
                "name": "bad name!", "description": "" },
                "children": [ok_child.clone()] })
            .to_string(),
        ),
        (
            "groups",
            with(&|c| {
                c.insert(
                    "conditions_json".into(),
                    r#"{"Bogus": {"s3:prefix": "a"}}"#.into(),
                );
            }),
        ),
        (
            "group_mapping_rules",
            rule_with(&|r| {
                r.insert("match_type".into(), "email".into());
            }),
        ),
        (
            "group_mapping_rules",
            rule_with(&|r| {
                r.insert("match_type".into(), "email_regex".into());
                r.insert("match_value".into(), "(((".into());
            }),
        ),
    ];
    for (i, (table, payload)) in bad.iter().enumerate() {
        seed_held(&db, &format!("{table}:{i:02}"), table, payload);
    }
    seed_held(&db, "groups:ok", "groups", &group(ok_child.clone()));
    rule["row"]["provider_id"] = "okta".into();
    seed_held(
        &db,
        "group_mapping_rules:ok",
        "group_mapping_rules",
        &rule.to_string(),
    );
    let rows = db.load_held_rows(IamMode::Gui).unwrap();
    let wrong: Vec<_> = rows
        .iter()
        .filter(|r| (r.kind == "unreadable") == r.key.ends_with(":ok"))
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert_eq!(rows.len(), bad.len() + 2);
    db.restore_held_row("groups:ok").unwrap().unwrap();
    let eng = db
        .load_groups()
        .unwrap()
        .into_iter()
        .find(|g| g.name == "eng")
        .unwrap();
    assert_eq!(eng.permissions.len(), 1);
    assert_eq!(eng.permissions[0].effect, "Deny");
}

/// A key that is not text is listed (so the count and the list agree) under a
/// key that discard takes; such a row is never restored.
#[test]
fn a_held_row_with_a_key_that_is_not_text_is_listed_and_discarded() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir.path().join("k.db"));
    db.create_group("eng", "", &[]).unwrap();
    db.conn
        .execute(
            "INSERT INTO iam_held_rows (hold_key, source_table, payload) \
             VALUES (X'00FF', 'group_mapping_rules', ?1), (NULL, 'group_mapping_rules', ?1)",
            [held_rule_payload("eng")],
        )
        .unwrap();
    let rows = db.load_held_rows(IamMode::Gui).unwrap();
    assert_eq!(rows.len() as i64, db.held_row_count().unwrap());
    let mut hex: Vec<(&str, &str)> = rows
        .iter()
        .map(|r| (r.key.rsplit(':').next().unwrap(), r.kind))
        .collect();
    hex.sort_unstable();
    assert_eq!(hex, [("", "unreadable"), ("00FF", "unreadable")]);
    for r in &rows {
        assert!(r.key.starts_with("unreadable:"), "{r:?}");
        let refused = db.restore_held_row(&r.key).unwrap_err();
        assert!(matches!(refused, ConfigDbError::Refused(_)), "{refused}");
        db.discard_held_row(&r.key).unwrap().unwrap();
    }
    assert_eq!(held_count(&db), 0);
    assert_eq!(count(&db, RULE, "acme.example"), 0);
}

fn held_group_payload(name: &str, actions: &str, resource: &str) -> String {
    serde_json::json!({
        "table": "groups",
        "row": { "uid": n_uid("groups", name), "name": name, "description": "" },
        "children": [ { "effect": "Allow", "actions": format!("[\"{actions}\"]"),
                        "resources": format!("[\"{resource}\"]"), "conditions_json": null } ],
    })
    .to_string()
}

fn hex_upper(text: &str) -> String {
    text.bytes().map(|b| format!("{b:02X}")).collect()
}

/// Review proof (s57c): a text key spelled like the unreadable alias of
/// another row named both rows; restore took one, discard removed both.
#[test]
fn an_unreadable_alias_never_acts_on_another_row() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir.path().join("a.db"));
    let alias = format!("unreadable:{}", hex_upper("groups:a"));
    seed_held(
        &db,
        "groups:a",
        "groups",
        &held_group_payload("root", "*", "*"),
    );
    seed_held(
        &db,
        &alias,
        "groups",
        &held_group_payload("viewer", "read", "releases/*"),
    );
    let rows = db.load_held_rows(IamMode::Gui).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| r.key != alias), "{rows:?}");
    let other = rows.iter().find(|r| r.key != "groups:a").unwrap();
    assert_eq!(other.kind, "unreadable", "{other:?}");
    assert!(db.restore_held_row(&alias).unwrap().is_none());
    assert!(db.discard_held_row(&alias).unwrap().is_none());
    let refused = db.restore_held_row(&other.key).unwrap_err();
    assert!(matches!(refused, ConfigDbError::Refused(_)), "{refused}");
    assert!(db.load_groups().unwrap().is_empty());
    assert_eq!(held_count(&db), 2);
    db.discard_held_row(&other.key).unwrap().unwrap();
    let left = db.load_held_rows(IamMode::Gui).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].key, "groups:a");
}

/// Review proof (s57c): a blob key and a text key with the same alias shared
/// one request key, so one discard removed both rows.
#[test]
fn a_blob_key_and_a_text_key_never_share_a_request_key() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir.path().join("b.db"));
    db.conn
        .execute(
            "INSERT INTO iam_held_rows (hold_key, source_table, payload) \
             VALUES (X'00FF', 'groups', ?1), ('unreadable:00FF', 'groups', ?1)",
            [held_group_payload("viewer", "read", "releases/*")],
        )
        .unwrap();
    let rows = db.load_held_rows(IamMode::Gui).unwrap();
    assert_eq!(rows.len(), 2);
    assert_ne!(rows[0].key, rows[1].key, "{rows:?}");
    assert!(rows.iter().all(|r| r.kind == "unreadable"), "{rows:?}");
    db.discard_held_row(&rows[0].key).unwrap().unwrap();
    assert_eq!(held_count(&db), 1);
}

/// Only the rowid tells apart two NULL keys, or a text key and a blob with
/// the same bytes: each row lists with its own key and each discard works.
#[test]
fn rows_with_the_same_unreadable_bytes_each_get_their_own_key() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir.path().join("r.db"));
    let blob = hex_upper("unreadable:x");
    db.conn
        .execute(
            &format!(
                "INSERT INTO iam_held_rows (hold_key, source_table, payload) VALUES \
                 (NULL, 'groups', ?1), (NULL, 'groups', ?1), \
                 ('unreadable:x', 'groups', ?1), (X'{blob}', 'groups', ?1)"
            ),
            [held_group_payload("viewer", "read", "releases/*")],
        )
        .unwrap();
    let rows = db.load_held_rows(IamMode::Gui).unwrap();
    let keys: std::collections::BTreeSet<&str> = rows.iter().map(|r| r.key.as_str()).collect();
    assert_eq!(keys.len(), 4, "{rows:?}");
    for r in &rows {
        assert_eq!(r.kind, "unreadable", "{r:?}");
        db.discard_held_row(&r.key).unwrap().unwrap();
    }
    assert_eq!(held_count(&db), 0);
}

mod property {
    use super::*;
    use proptest::prelude::*;

    const GROUPS: [&str; 2] = ["g1", "g2"];
    const USERS: [&str; 2] = ["u1", "u2"];

    fn entity(row: &[(&str, Value)], mtime: i64) -> Entity {
        Entity {
            id: None,
            mtime,
            row: row
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect(),
            children: Vec::new(),
        }
    }

    fn text(s: &str) -> Value {
        Value::Text(s.into())
    }

    /// One random snapshot over a tiny universe: groups, users, rules (uid r0..r2), memberships.
    fn snapshot() -> impl Strategy<Value = Snapshot> {
        (
            proptest::collection::vec(any::<bool>(), 2),
            proptest::collection::vec(proptest::option::of((0usize..2, 0u8..3)), 3),
            proptest::collection::vec(proptest::option::of(any::<bool>()), 4),
            1i64..5,
        )
            .prop_map(|(groups, rules, members, mtime)| {
                let mut s = Snapshot::new();
                for spec in SPECS {
                    s.insert(spec.table, BTreeMap::new());
                }
                for (i, on) in groups.iter().enumerate() {
                    if *on {
                        s.get_mut("groups").unwrap().insert(
                            GROUPS[i].into(),
                            entity(
                                &[("name", text(GROUPS[i])), ("description", text(""))],
                                mtime,
                            ),
                        );
                    }
                }
                for u in USERS {
                    s.get_mut("users").unwrap().insert(
                        u.into(),
                        entity(&[("name", text(u)), ("access_key_id", text(u))], 1),
                    );
                }
                for (i, r) in rules.iter().enumerate() {
                    let Some((g, v)) = r else { continue };
                    if !groups[*g] {
                        continue;
                    }
                    let uid = format!("r{i}");
                    s.get_mut("group_mapping_rules").unwrap().insert(
                        uid.clone(),
                        entity(
                            &[
                                ("rule_uid", text(&uid)),
                                ("group_id", text(GROUPS[*g])),
                                ("provider_id", Value::Null),
                                ("match_value", text(&format!("v{v}"))),
                            ],
                            mtime,
                        ),
                    );
                }
                for (i, m) in members.iter().enumerate() {
                    let Some(admin) = m else { continue };
                    let (g, u) = (GROUPS[i / 2], USERS[i % 2]);
                    if !groups[i / 2] {
                        continue;
                    }
                    let origin = if *admin { "admin" } else { "sign-in" };
                    s.get_mut("group_members").unwrap().insert(
                        format!("{g}\u{1f}{u}"),
                        entity(
                            &[
                                ("group_id", text(g)),
                                ("user_id", text(u)),
                                ("origin", text(origin)),
                            ],
                            0,
                        ),
                    );
                }
                s
            })
    }

    proptest! {
        /// THE invariant: every side version that the result lacks and the base does
        /// not hold is held; every parent name in the result resolves.
        #[test]
        fn every_unseen_version_is_live_or_held(
            base in snapshot(),
            local in snapshot(),
            remote in snapshot(),
        ) {
            let out = merge_snapshots(Some(&base), &local, &remote).unwrap();
            let held: HashSet<String> = out.merged[HELD_TABLE]
                .values()
                .map(|(e, _)| without_names(&text_of(&e.row, "payload")))
                .collect();
            for spec in SPECS.iter().filter(|s| s.table != HELD_TABLE) {
                for side in [&local, &remote] {
                    for (k, e) in &side[spec.table] {
                        if out.merged[spec.table].contains_key(k) {
                            continue;
                        }
                        if spec.table == "group_members" && !origin_is_admin(e) {
                            continue;
                        }
                        let p = held_payload(spec.table, e);
                        let seen = base[spec.table]
                            .get(k)
                            .is_some_and(|b| held_payload(spec.table, b) == p);
                        prop_assert!(seen || held.contains(&p), "{} {k} lost", spec.table);
                    }
                }
                for (e, _) in out.merged[spec.table].values() {
                    for (col, parent) in spec.fks {
                        if let Some(Value::Text(n)) = e.row.get(*col) {
                            prop_assert!(
                                out.merged[parent.table()].contains_key(n),
                                "{} names a missing {} {n}", spec.table, parent.table()
                            );
                        }
                    }
                }
            }
        }
    }

    /// A stored held payload as `held_payload` makes it: without the kept parent names.
    fn without_names(payload: &str) -> String {
        let mut v: serde_json::Value = serde_json::from_str(payload).unwrap();
        v.as_object_mut().unwrap().remove("parents");
        v.to_string()
    }

    fn text_of(row: &Row, col: &str) -> String {
        match row.get(col) {
            Some(Value::Text(t)) => t.clone(),
            _ => String::new(),
        }
    }

    /// One step of the 3-node race model.
    #[derive(Clone, Debug)]
    enum Op {
        AddRule(usize, usize),
        DeleteGroup(usize, usize),
        CreateGroup(usize, usize),
        DeleteRule(usize),
        Discard(usize),
        Pull(usize),
        Upload(usize),
    }

    fn op() -> impl Strategy<Value = Op> {
        prop_oneof![
            (0usize..3, 0usize..2).prop_map(|(n, g)| Op::AddRule(n, g)),
            (0usize..3, 0usize..2).prop_map(|(n, g)| Op::DeleteGroup(n, g)),
            (0usize..3, 0usize..2).prop_map(|(n, g)| Op::CreateGroup(n, g)),
            (0usize..3).prop_map(Op::DeleteRule),
            (0usize..3).prop_map(Op::Discard),
            (0usize..3).prop_map(Op::Pull),
            (0usize..3).prop_map(Op::Upload),
        ]
    }

    struct Node {
        live: Snapshot,
        base: Snapshot,
        base_version: u64,
    }

    fn into_snapshot(m: Merged) -> Snapshot {
        m.into_iter()
            .map(|(t, rows)| (t, rows.into_iter().map(|(k, (e, _))| (k, e)).collect()))
            .collect()
    }

    fn rule_values(s: &Snapshot) -> Vec<String> {
        s["group_mapping_rules"]
            .values()
            .map(|e| text_of(&e.row, "match_value"))
            .collect()
    }

    fn held_values(s: &Snapshot) -> Vec<String> {
        s[HELD_TABLE]
            .values()
            .map(|e| text_of(&e.row, "payload"))
            .collect()
    }

    fn empty() -> Snapshot {
        let mut s = Snapshot::new();
        for spec in SPECS {
            s.insert(spec.table, BTreeMap::new());
        }
        s.get_mut("groups").unwrap().insert(
            "g0".into(),
            entity(&[("name", text("g0")), ("description", text(""))], 1),
        );
        s
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]
        /// Random edit/delete/discard/pull/upload orders over 3 nodes: after a
        /// quiet sync every node holds the same live and held rows, and no rule
        /// that a node added is gone unless a node that held it removed it.
        #[test]
        fn three_nodes_converge_and_lose_no_rule(ops in proptest::collection::vec(op(), 1..24)) {
            let gname = |g: usize| format!("g{g}");
            let mut bucket = (empty(), 0u64);
            let mut nodes: Vec<Node> = (0..3)
                .map(|_| Node { live: empty(), base: empty(), base_version: 0 })
                .collect();
            let mut next = 0u32;
            let mut added: Vec<String> = Vec::new();
            let mut removed: HashSet<String> = HashSet::new();
            let mut clock = 10i64;
            let pull = |n: &mut Node, bucket: &(Snapshot, u64)| {
                let out = merge_snapshots(Some(&n.base), &n.live, &bucket.0).unwrap();
                n.live = into_snapshot(out.merged);
                n.base = bucket.0.clone();
                n.base_version = bucket.1;
            };
            let upload = |n: &mut Node, bucket: &mut (Snapshot, u64)| {
                if n.base_version != bucket.1 {
                    let out = merge_snapshots(Some(&n.base), &n.live, &bucket.0).unwrap();
                    n.live = into_snapshot(out.merged);
                    n.base = bucket.0.clone();
                    n.base_version = bucket.1;
                }
                bucket.1 += 1;
                bucket.0 = n.live.clone();
                n.base = n.live.clone();
                n.base_version = bucket.1;
            };
            for op in ops {
                clock += 1;
                match op {
                    Op::AddRule(i, g) => {
                        if !nodes[i].live["groups"].contains_key(&gname(g)) {
                            continue;
                        }
                        let (uid, value) = (format!("r{next}"), format!("v{next}"));
                        next += 1;
                        nodes[i].live.get_mut("group_mapping_rules").unwrap().insert(
                            uid.clone(),
                            entity(
                                &[
                                    ("rule_uid", text(&uid)),
                                    ("group_id", text(&gname(g))),
                                    ("provider_id", Value::Null),
                                    ("match_value", text(&value)),
                                ],
                                clock,
                            ),
                        );
                        added.push(value);
                    }
                    Op::DeleteGroup(i, g) => {
                        let live = &mut nodes[i].live;
                        if live.get_mut("groups").unwrap().remove(&gname(g)).is_none() {
                            continue;
                        }
                        let rules = live.get_mut("group_mapping_rules").unwrap();
                        rules.retain(|_, e| {
                            let gone = text_of(&e.row, "group_id") == gname(g);
                            if gone {
                                removed.insert(text_of(&e.row, "match_value"));
                            }
                            !gone
                        });
                    }
                    Op::CreateGroup(i, g) => {
                        nodes[i].live.get_mut("groups").unwrap().entry(gname(g)).or_insert_with(
                            || entity(&[("name", text(&gname(g))), ("description", text(""))], clock),
                        );
                    }
                    Op::DeleteRule(i) => {
                        let rules = nodes[i].live.get_mut("group_mapping_rules").unwrap();
                        if let Some(k) = rules.keys().next().cloned() {
                            let e = rules.remove(&k).unwrap();
                            removed.insert(text_of(&e.row, "match_value"));
                        }
                    }
                    Op::Discard(i) => {
                        let held = nodes[i].live.get_mut(HELD_TABLE).unwrap();
                        if let Some(k) = held.keys().next().cloned() {
                            let e = held.remove(&k).unwrap();
                            let p = text_of(&e.row, "payload");
                            for v in &added {
                                if p.contains(&format!("\"{v}\"")) {
                                    removed.insert(v.clone());
                                }
                            }
                        }
                    }
                    Op::Pull(i) => pull(&mut nodes[i], &bucket),
                    Op::Upload(i) => upload(&mut nodes[i], &mut bucket),
                }
            }
            // A quiet sync: every node merges and uploads until nothing moves.
            for _ in 0..4 {
                for n in nodes.iter_mut() {
                    upload(n, &mut bucket);
                }
            }
            for n in nodes.iter_mut() {
                pull(n, &bucket);
            }
            let content = |s: &Snapshot| {
                let mut v: Vec<String> = s
                    .iter()
                    .flat_map(|(t, rows)| rows.values().map(move |e| held_payload(t, e)))
                    .collect();
                v.sort();
                v
            };
            for n in &nodes[1..] {
                prop_assert_eq!(content(&n.live), content(&nodes[0].live));
            }
            let final_state = &nodes[0].live;
            let live = rule_values(final_state);
            let held = held_values(final_state);
            for v in &added {
                if removed.contains(v) {
                    continue;
                }
                let kept = live.contains(v) || held.iter().any(|p| p.contains(&format!("\"{v}\"")));
                prop_assert!(kept, "rule {v} lost");
            }
        }
    }
}
