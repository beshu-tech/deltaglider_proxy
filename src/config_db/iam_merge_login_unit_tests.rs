// SPDX-License-Identifier: BUSL-1.1

//! THE rule of the login unit, as a table and as properties.

use super::*;
use proptest::prelude::*;

const S1: &str = "2026-11-01 08:00:00";
const S2: &str = "2026-12-30 09:00:00";
const S3: &str = "2026-12-31 10:00:00";

fn units() -> [[Value; 4]; 3] {
    let u = |e: &str, v: i64, n: &str| {
        [
            Value::Text(e.into()),
            Value::Integer(v),
            Value::Text(n.into()),
            Value::Text(format!("{{\"email\":\"{e}\"}}")),
        ]
    };
    [
        u("eve@other.example", 1, "Eve"),
        u("eve@other.example", 0, "Eve (revoked)"),
        u("eve@corp.example", 0, "Eve B"),
    ]
}

fn login<'a>(unit: &'a [Value; 4], stamp: Option<&'a str>, mtime: i64) -> Login<'a> {
    Login {
        stamp,
        unit: [
            Some(&unit[0]),
            Some(&unit[1]),
            Some(&unit[2]),
            Some(&unit[3]),
        ],
        mtime,
    }
}

/// The stamp and unit that the merged link takes.
fn content<'a>(b: Option<&Login>, l: &Login<'a>, r: &Login<'a>) -> (Option<&'a str>, String, bool) {
    let (side, conflict) = pick_login_unit(b, l, r);
    let s = if side == Side::Local { l } else { r };
    (s.stamp, s.canonical(), conflict)
}

#[test]
fn the_login_unit_rule_table() {
    let [cur, bak, other] = units();
    let base = login(&cur, Some(S2), 100);
    let b = Some(&base);
    // (name, base, local, remote, want local?, want conflict)
    type Case<'a> = (
        &'a str,
        Option<&'a Login<'a>>,
        Login<'a>,
        Login<'a>,
        bool,
        bool,
    );
    let cases: Vec<Case> = vec![
        (
            "newer login on local",
            b,
            login(&other, Some(S3), 50),
            login(&bak, Some(S2), 900),
            true,
            false,
        ),
        (
            "newer login on remote",
            b,
            login(&bak, Some(S2), 900),
            login(&other, Some(S3), 50),
            false,
            false,
        ),
        (
            "restore with no stamp, untouched peer",
            b,
            login(&bak, None, 200),
            login(&cur, Some(S2), 100),
            true,
            false,
        ),
        (
            "restore with older stamp, untouched peer",
            b,
            login(&bak, Some(S1), 200),
            login(&cur, Some(S2), 100),
            true,
            false,
        ),
        (
            "restore on local, later login on remote",
            b,
            login(&bak, None, 200),
            login(&other, Some(S3), 300),
            false,
            false,
        ),
        (
            "edit with no login on local",
            b,
            login(&bak, Some(S2), 200),
            login(&cur, Some(S2), 100),
            true,
            false,
        ),
        (
            "edit with no login on remote",
            b,
            login(&cur, Some(S2), 100),
            login(&bak, Some(S2), 200),
            false,
            false,
        ),
        (
            "two logins in one second, local newer",
            b,
            login(&bak, Some(S3), 300),
            login(&other, Some(S3), 200),
            true,
            true,
        ),
        (
            "two logins in one second, remote newer",
            b,
            login(&bak, Some(S3), 200),
            login(&other, Some(S3), 300),
            false,
            true,
        ),
        (
            "no base, revoke later on remote",
            None,
            login(&cur, Some(S2), 100),
            login(&bak, Some(S2), 200),
            false,
            true,
        ),
        (
            "no base, revoke later on local",
            None,
            login(&bak, Some(S2), 200),
            login(&cur, Some(S2), 100),
            true,
            true,
        ),
        (
            "no base, newer login on remote",
            None,
            login(&cur, Some(S2), 900),
            login(&bak, Some(S3), 100),
            false,
            false,
        ),
    ];
    for (name, base, l, r, want_local, want_conflict) in cases {
        let (side, conflict) = pick_login_unit(base, &l, &r);
        assert_eq!(side == Side::Local, want_local, "{name}");
        assert_eq!(conflict, want_conflict, "{name}");
    }
}

/// With equal or unknown mtimes, both nodes pick the same unit by its canonical text.
#[test]
fn a_tie_picks_the_same_unit_on_both_nodes() {
    let [cur, bak, other] = units();
    let base = login(&cur, Some(S2), 100);
    for (lm, rm) in [(0, 0), (200, 200), (0, 300), (300, 0)] {
        let l = login(&bak, Some(S3), lm);
        let r = login(&other, Some(S3), rm);
        let here = content(Some(&base), &l, &r);
        let there = content(Some(&base), &r, &l);
        assert_eq!(here, there, "mtimes {lm}/{rm}");
        assert!(here.2, "both sides changed the unit");
    }
}

#[test]
fn a_login_stamp_has_one_shape() {
    for ok in ["2026-12-31 10:00:00", "0000-01-01 00:00:00"] {
        assert!(crate::config_db::auth_providers::is_login_stamp(ok), "{ok}");
    }
    for bad in [
        "",
        "2026-12-31",
        "2026-12-31T10:00:00",
        "2026-12-31 10:00:00Z",
        "2026-12-31 10:00:0",
        "2026-12-31 10:00:000",
        "2026/12/31 10:00:00",
        "abcd-ef-gh ij:kl:mn",
        "２026-12-31 10:00:00",
    ] {
        assert!(
            !crate::config_db::auth_providers::is_login_stamp(bad),
            "{bad:?}"
        );
    }
}

fn stamp() -> impl Strategy<Value = Option<&'static str>> {
    prop_oneof![Just(None), Just(Some(S1)), Just(Some(S2)), Just(Some(S3))]
}

proptest! {
    /// Both nodes merge to the same link; a side that holds the base unit
    /// and no newer stamp never wins over a changed side.
    #[test]
    fn the_login_unit_rule_is_the_same_on_both_nodes(
        has_base in any::<bool>(),
        bu in 0usize..3, bs in stamp(),
        lu in 0usize..3, ls in stamp(), lm in prop_oneof![Just(0i64), Just(100i64), Just(200i64)],
        ru in 0usize..3, rs in stamp(), rm in prop_oneof![Just(0i64), Just(100i64), Just(200i64)],
    ) {
        let all = units();
        let base = login(&all[bu], bs, 100);
        let b = has_base.then_some(&base);
        let l = login(&all[lu], ls, lm);
        let r = login(&all[ru], rs, rm);
        prop_assert_eq!(content(b, &l, &r), content(b, &r, &l));
        let top = ls.max(rs);
        let login_seen = top > b.and_then(|b| b.stamp) && ls != rs;
        if has_base && !login_seen && lu == bu && ru != bu {
            prop_assert_eq!(content(b, &l, &r).1, r.canonical());
        }
    }
}
