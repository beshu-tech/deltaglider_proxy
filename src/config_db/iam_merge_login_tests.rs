// SPDX-License-Identifier: BUSL-1.1

//! The merge takes the login facts of a sign-in link (email, verified flag,
//! name, claims) as one unit from one side.

use super::*;
use std::path::PathBuf;

const PASS: &str = "shared-key";

struct Trio {
    _dir: tempfile::TempDir,
    base: PathBuf,
    local: PathBuf,
    remote: PathBuf,
}

/// One unit of login facts, and its stamp.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Facts {
    email: &'static str,
    verified: bool,
    name: &'static str,
    stamp: Option<&'static str>,
}

const CUR: Facts = Facts {
    email: "eve@other.example",
    verified: true,
    name: "Eve",
    stamp: Some("2026-12-30 09:00:00"),
};

fn claims(f: &Facts) -> String {
    serde_json::json!({"email": f.email, "email_verified": f.verified}).to_string()
}

fn open(p: &Path) -> ConfigDb {
    ConfigDb::open_or_create(p, PASS).unwrap()
}

/// Write the whole unit, its stamp and the row's mtime, as a login would.
fn set(path: &Path, f: &Facts, mtime: i64) {
    open(path)
        .conn
        .execute(
            "UPDATE external_identities SET email = ?1, email_verified = ?2, \
             display_name = ?3, raw_claims = ?4, last_login = ?5, sync_mtime = ?6",
            rusqlite::params![f.email, f.verified, f.name, claims(f), f.stamp, mtime],
        )
        .unwrap();
}

fn read(db: &ConfigDb) -> Facts {
    let (email, verified, name, raw, stamp): (String, bool, String, String, Option<String>) = db
        .conn
        .query_row(
            "SELECT email, email_verified, display_name, raw_claims, last_login \
             FROM external_identities",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap();
    let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
    let f = Facts {
        email: leak(email),
        verified,
        name: leak(name),
        stamp: stamp.map(leak),
    };
    assert_eq!(raw, claims(&f), "the claims come with the rest of the unit");
    f
}

/// A base, local and remote copy that all hold eve's link with `base`.
fn trio(base: &Facts) -> Trio {
    let dir = tempfile::tempdir().unwrap();
    let base_path = dir.path().join("base.db");
    {
        let db = ConfigDb::open_or_create(&base_path, PASS).unwrap();
        db.create_auth_provider(&super::super::auth_providers::CreateAuthProviderRequest {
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
        let p = db.get_auth_provider_by_name("okta").unwrap().unwrap().id;
        let eve = db
            .create_external_user("eve", "AKEVE00000001", "s")
            .unwrap();
        db.create_external_identity(eve.id, p, "sub-e", None, None, None, false)
            .unwrap();
        db.conn
            .execute("UPDATE sync_state SET sync_generation = 1", [])
            .unwrap();
    }
    set(&base_path, base, 100);
    let local = dir.path().join("local.db");
    let remote = dir.path().join("remote.db");
    std::fs::copy(&base_path, &local).unwrap();
    std::fs::copy(&base_path, &remote).unwrap();
    Trio {
        _dir: dir,
        base: base_path,
        local,
        remote,
    }
}

fn merge(t: &Trio, with_base: bool) -> (Facts, usize) {
    let local = open(&t.local);
    let base = with_base.then_some(t.base.as_path());
    let report = local.merge_iam_from(&t.remote, base, PASS, 0).unwrap();
    (read(&local), report.conflicts.len())
}

/// The groups that `email_domain corp.example -> 7` maps from the merged link.
fn mapped(f: &Facts) -> Vec<i64> {
    let rule = super::super::auth_providers::GroupMappingRule {
        id: 1,
        provider_id: None,
        priority: 0,
        match_type: "email_domain".into(),
        match_field: "email".into(),
        match_value: "corp.example".into(),
        group_id: 7,
        created_at: String::new(),
    };
    let info = crate::iam::external_auth::types::ExternalIdentityInfo {
        subject: "sub-e".into(),
        email: Some(f.email.into()),
        email_verified: f.verified,
        name: None,
        groups: vec![],
        raw_claims: serde_json::from_str(&claims(f)).unwrap(),
    };
    let rules =
        crate::iam::external_auth::mapping::filter_rules_for_email_verification(&[rule], &info);
    crate::iam::external_auth::mapping::evaluate_mappings(&rules, &info, 1)
}

/// Two logins on two nodes: the newer login's unit wins whole.
#[test]
fn two_logins_merge_to_the_newer_login() {
    let a = Facts {
        stamp: Some("2026-12-31 10:00:00"),
        ..CUR
    };
    let b = Facts {
        email: "eve@corp.example",
        verified: false,
        name: "Eve B",
        stamp: Some("2026-12-31 10:01:00"),
    };
    for (l, r) in [(a, b), (b, a)] {
        let t = trio(&Facts {
            verified: false,
            ..CUR
        });
        set(&t.local, &l, 200);
        set(&t.remote, &r, 300);
        let (got, conflicts) = merge(&t, true);
        assert_eq!(got, b, "the newer login wins whole");
        assert_eq!(conflicts, 0);
        assert!(
            mapped(&got).is_empty(),
            "an unverified address maps no group"
        );
    }
}

/// Two logins in the same second that change different facts: one side's
/// unit wins whole, the same on both nodes.
#[test]
fn two_logins_in_one_second_merge_to_one_whole_unit() {
    let at = Some("2026-12-31 10:00:00");
    let a = Facts {
        name: "Eve A",
        stamp: at,
        ..CUR
    };
    let b = Facts {
        email: "eve@corp.example",
        verified: false,
        name: "Eve",
        stamp: at,
    };
    let mut seen = vec![];
    for (l, r) in [(a, b), (b, a)] {
        for (lm, rm) in [(200, 300), (300, 200), (0, 0)] {
            let t = trio(&Facts {
                stamp: Some("2026-12-30 09:00:00"),
                ..CUR
            });
            set(&t.local, &l, lm);
            set(&t.remote, &r, rm);
            let (got, _) = merge(&t, true);
            assert!(got == a || got == b, "a mixed unit: {got:?}");
            if (lm, rm) == (0, 0) {
                seen.push(got);
            }
        }
    }
    assert_eq!(seen[0], seen[1], "both nodes pick the same unit");
}

/// An edit with no login (the declarative reconcile) survives the merge.
#[test]
fn an_edit_without_a_login_survives_the_merge() {
    let revoked = Facts {
        verified: false,
        name: "Eve (revoked)",
        ..CUR
    };
    for edit_on_local in [true, false] {
        let t = trio(&CUR);
        let edited = if edit_on_local { &t.local } else { &t.remote };
        set(edited, &revoked, 200);
        let (got, conflicts) = merge(&t, true);
        assert_eq!(got, revoked, "edit on local: {edit_on_local}");
        assert_eq!(conflicts, 0);
    }
}

/// A restore with an older or no stamp next to an untouched peer keeps the restored unit.
#[test]
fn a_restore_next_to_an_untouched_peer_keeps_the_restored_unit() {
    for stamp in [None, Some("2026-11-01 08:00:00")] {
        let restored = Facts {
            verified: false,
            name: "Eve (revoked)",
            stamp,
            ..CUR
        };
        let t = trio(&CUR);
        set(&t.local, &restored, 200);
        let (got, _) = merge(&t, true);
        assert_eq!(got, restored, "restored stamp {stamp:?}");
    }
}

/// A restore on one node and a later real login on the other: the login wins.
#[test]
fn a_later_login_beats_a_restore() {
    let restored = Facts {
        verified: false,
        name: "Eve (revoked)",
        stamp: None,
        ..CUR
    };
    let login = Facts {
        name: "Eve B",
        stamp: Some("2026-12-31 10:00:00"),
        ..CUR
    };
    let t = trio(&CUR);
    set(&t.local, &restored, 200);
    set(&t.remote, &login, 300);
    assert_eq!(merge(&t, true).0, login);
}

/// With no base, the side changed last wins whole.
#[test]
fn with_no_base_the_side_changed_last_wins() {
    let revoked = Facts {
        verified: false,
        name: "Eve (revoked)",
        ..CUR
    };
    for revoke_on_local in [true, false] {
        let t = trio(&CUR);
        let (newer, older) = if revoke_on_local {
            (&t.local, &t.remote)
        } else {
            (&t.remote, &t.local)
        };
        set(older, &CUR, 200);
        set(newer, &revoked, 300);
        assert_eq!(
            merge(&t, false).0,
            revoked,
            "revoke on local: {revoke_on_local}"
        );
    }
}
