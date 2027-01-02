// SPDX-License-Identifier: BUSL-1.1

//! Three-way merge of the IAM tables for the config-DB S3 sync.
//!
//! Every node keeps the DB it last agreed with the sync bucket as the merge
//! BASE (`<db>.sync-base`). A download merges the peer copy (REMOTE) into the
//! live DB (LOCAL) row by row. Users, groups and providers match by their
//! `uid`, never by name or autoincrement id, and every child row names its
//! parent by that uid:
//!
//! - a row changed on one side only takes that side's version;
//! - a row deleted on one side (present in the base, absent on that side) and
//!   unchanged on the other is deleted;
//! - a row changed differently on both sides merges COLUMN BY COLUMN against
//!   the base (the permission rows count as one column): a key rotation on
//!   one side and a permission edit on the other both survive. Only a column
//!   changed on both sides is a CONFLICT: the newer `sync_mtime` wins (a tie,
//!   or an unknown `sync_mtime = 0`, goes to the remote);
//! - a delete beats a concurrent edit in the live tables: a deleted row
//!   never comes back. Every conflict is reported so the caller can audit it.
//!
//! A rename is a column edit of one uid. Two uids that end up with one name
//! (or one access key) stay two rows: [`resolve_unique`] renames the later
//! one by a fixed order, or disables the user that loses the key, so a member,
//! rule, link or edit never moves from one identity to another.
//!
//! A merge removes a row version only when the BASE holds that same version
//! (the deleting node saw it). Any other version that LOCAL or REMOTE holds and
//! the result does not is HELD: kept as a canonical payload in
//! `iam_held_rows` until an admin restores or discards it ([`hold_unseen`]).
//! Sign-in links and `sign-in` memberships are not held: a sign-in makes them again.
//!
//! Without a usable base (first sync, unreadable base file, a base or copy with sync generation 0) nothing can be
//! told apart from "deleted", so the merge is a UNION: every row of either
//! side is kept, and a row on both sides that differs goes to the newer
//! write. A delete that was not yet synced comes back, but a create or an edit
//! that was not yet synced is never lost.
//!
//! Two users that both sides created under one uid (a name-bound uid of the
//! v32 upgrade) with different access keys are two users: the LOCAL one, which
//! is not published yet, moves to [`split_uid`] with its child rows. A child row
//! that loses its parent leaves the live tables (held unless the base holds it).
//!
//! Ids: a row takes the remote id when the remote has the row, else its local
//! id when that id is still free, else a fresh one. Foreign keys are resolved
//! through uids, so `external_identities`, group members and mapping rules
//! follow a user or group whose id changes. The caller gets the local user ids
//! that no longer name the same user, to end live sessions bound to them.

use super::{is_safe_sql_ident, ConfigDb, ConfigDbError, SCHEMA_VERSION};
use crate::config_sections::IamMode;
use crate::iam::external_auth::IssuerId;
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use tracing::warn;

type Row = BTreeMap<String, Value>;

/// Bookkeeping columns: two versions of a row that differ only here are the
/// same row. `created_at` differs when two nodes create the same row (e.g. a
/// declarative reconcile on each node). `last_login` moves on every OAuth
/// login; the login unit decides it ([`pick_login_unit`]).
const NOT_COMPARED: &[&str] = &[
    "id",
    "sync_mtime",
    "created_at",
    "updated_at",
    LOGIN_STAMP,
    "held_at",
];

/// Columns that a held payload leaves out: a restore never brings back a secret.
const NOT_HELD: &[&str] = &["secret_access_key", "client_secret"];

/// The table of the rows a merge keeps aside.
pub(crate) const HELD_TABLE: &str = "iam_held_rows";

/// The table of sign-in links, whose login facts merge as one unit.
const LOGIN_TABLE: &str = "external_identities";
/// The login time (a `datetime('now')` text that sorts as time).
const LOGIN_STAMP: &str = "last_login";
/// The facts of one login: they always come whole from one side.
const LOGIN_UNIT: [&str; 4] = ["email", "email_verified", "display_name", "raw_claims"];

/// The login facts of one version of a sign-in link.
struct Login<'a> {
    stamp: Option<&'a str>,
    unit: [Option<&'a Value>; 4],
    mtime: i64,
}

impl<'a> Login<'a> {
    fn of(e: &'a Entity) -> Self {
        Self {
            stamp: match e.row.get(LOGIN_STAMP) {
                Some(Value::Text(t)) => Some(t.as_str()),
                _ => None,
            },
            unit: LOGIN_UNIT.map(|c| e.row.get(c).filter(|v| **v != Value::Null)),
            mtime: e.mtime,
        }
    }

    /// The unit as canonical JSON: the same text on every node.
    fn canonical(&self) -> String {
        let null = Value::Null;
        let values: Vec<_> = self
            .unit
            .iter()
            .map(|v| json_value(v.unwrap_or(&null)))
            .collect();
        serde_json::Value::Array(values).to_string()
    }
}

/// Pure: THE rule of the login unit. The side whose unit (and stamp) the
/// merged link takes, and whether the unit changed on both sides.
/// A login happened only when the newest stamp is above the base's and one
/// side alone holds it; else the unit merges three-way as one value.
fn pick_login_unit(b: Option<&Login>, l: &Login, r: &Login) -> (Side, bool) {
    let base_stamp = b.and_then(|b| b.stamp);
    let top = l.stamp.max(r.stamp);
    if top > base_stamp && l.stamp != r.stamp {
        let side = if l.stamp == top {
            Side::Local
        } else {
            Side::Remote
        };
        return (side, false);
    }
    if l.unit == r.unit {
        let side = if l.stamp > r.stamp {
            Side::Local
        } else {
            Side::Remote
        };
        return (side, false);
    }
    let changed = |s: &Login| b.is_none_or(|b| s.unit != b.unit);
    if !changed(l) {
        return (Side::Remote, false);
    }
    if !changed(r) {
        return (Side::Local, false);
    }
    let newer = if l.mtime > 0 && r.mtime > 0 && l.mtime != r.mtime {
        l.mtime > r.mtime
    } else {
        l.canonical() > r.canonical()
    };
    (if newer { Side::Local } else { Side::Remote }, true)
}

/// Give `picked` the login unit and stamp of the side [`pick_login_unit`]
/// names; true when the unit changed on both sides.
fn apply_login_unit(picked: &mut Entity, b: Option<&Entity>, l: &Entity, r: &Entity) -> bool {
    let base = b.map(Login::of);
    let (side, conflict) = pick_login_unit(base.as_ref(), &Login::of(l), &Login::of(r));
    let src = if side == Side::Local { l } else { r };
    for c in std::iter::once(LOGIN_STAMP).chain(LOGIN_UNIT) {
        match src.row.get(c) {
            Some(v) => picked.row.insert(c.to_string(), v.clone()),
            None => picked.row.remove(c),
        };
    }
    conflict
}

/// Tables that carry `sync_mtime`, and the child tables whose changes count as
/// a change of the parent row.
const MTIME_TABLES: &[(&str, Option<(&str, &str)>)] = &[
    ("users", Some(("permissions", "user_id"))),
    ("groups", Some(("group_permissions", "group_id"))),
    ("auth_providers", None),
    ("external_identities", None),
    ("group_mapping_rules", None),
];

/// Pure: a mapping rule's identity derived from its content. Used where two
/// nodes create the same rule independently (the v28 backfill, the declarative
/// reconcile), so they agree on one uid. A rule created in the GUI gets a
/// random uid instead (trigger), and an edit never changes the uid.
pub(crate) fn content_rule_uid(
    provider: Option<&str>,
    priority: i64,
    match_type: &str,
    match_field: &str,
    match_value: &str,
    group: &str,
) -> String {
    use sha2::{Digest, Sha256};
    let provider = provider.map_or_else(|| "\u{0}".to_string(), str::to_string);
    let content = [
        provider.as_str(),
        &priority.to_string(),
        match_type,
        match_field,
        match_value,
        group,
    ]
    .join("\u{1f}");
    format!(
        "c-{}",
        hex::encode(&Sha256::digest(content.as_bytes())[..16])
    )
}

/// `base`, or `base-2`, `base-3`, ... when an equal rule already took it.
pub(crate) fn unique_rule_uid(base: String, taken: &mut HashSet<String>) -> String {
    let mut uid = base.clone();
    let mut n = 1;
    while !taken.insert(uid.clone()) {
        n += 1;
        uid = format!("{base}-{n}");
    }
    uid
}

/// Pure: `n-` + 32 hex of sha256 over length-prefixed `parts` (the first is the
/// derivation's tag), so no input of one derivation equals one of another.
pub(crate) fn uid_of(parts: &[&str]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    for p in parts {
        h.update((p.len() as u32).to_be_bytes());
        h.update(p.as_bytes());
    }
    format!("n-{}", &hex::encode(h.finalize())[..32])
}

/// Pure: the uid that a name gives a row of `table` (the v32 backfill and every
/// declarative write): in declarative mode the name IS the identity.
pub(crate) fn n_uid(table: &str, name: &str) -> String {
    uid_of(&[table, name])
}

/// Pure: the uid of the local user that a same-uid split moves ([`split_same_uid_users`]).
pub(crate) fn split_uid(name: &str, access_key_id: &str) -> String {
    uid_of(&["users-split", name, access_key_id])
}

/// Pure: the uid of the user that a sign-in creates: `e-` + 32 hex over its
/// link key (provider uid, issuer, subject). Every node derives the same uid.
pub(crate) fn ext_uid(provider_uid: &str, issuer: &str, sub: &str) -> String {
    let n = uid_of(&["users-ext", provider_uid, issuer, sub]);
    format!("e-{}", &n[2..])
}

/// Pure: the name of the user that a sign-in creates: the display name, else the
/// local part of `verified_email`, else `user`, as a safe head (see [`safe_name_head`];
/// a head with no letter or digit, such as `..`, does not count), then `-` + 12 hex of sha256(uid). A function of
/// the identity that passes the IAM name rule.
pub(crate) fn ext_name(display: &str, verified_email: Option<&str>, uid: &str) -> String {
    use sha2::{Digest, Sha256};
    let suffix = format!("-{}", &hex::encode(Sha256::digest(uid.as_bytes()))[..12]);
    let keep = crate::names::NAME_MAX_LEN.saturating_sub(suffix.chars().count());
    let local = verified_email.map(|e| e.rsplit_once('@').map_or(e, |(l, _)| l));
    let head = [Some(display), local]
        .into_iter()
        .flatten()
        .map(|h| safe_name_head(h, keep))
        .find(|h| h.chars().any(|c| c.is_ascii_alphanumeric()))
        .unwrap_or_else(|| "user".to_string());
    format!("{head}{suffix}")
}

/// Latin-1 letters U+00C0..=U+00FF as one ASCII letter (`-`: none or two, see [`fold_to_ascii`]).
const LATIN_1_FOLD: &[u8; 64] = b"AAAAAA-CEEEEIIIIDNOOOOO-OUUUUY--aaaaaa-ceeeeiiiidnooooo-ouuuuy-y";
/// Latin Extended-A U+0100..=U+017F, the same way.
const LATIN_EXT_A_FOLD: &[u8; 128] = b"AaAaAaCcCcCcCcDdDdEeEeEeEeEeGgGgGgGgHhHhIiIiIiIiIi--JjKkkLlLlLlLlLlNnNnNnnNnOoOoOo--RrRrRrSsSsSsSsTtTtTtUuUuUuUuUuUuWwYyYZzZzZzs";

/// Pure: `c` as one or two ASCII letters when it is a Latin letter with an accent or a ligature.
fn fold_to_ascii(c: char) -> Option<(char, Option<char>)> {
    let two = |a, b| Some((a, Some(b)));
    match c {
        'Æ' => two('A', 'E'),
        'æ' => two('a', 'e'),
        'Þ' => two('T', 'H'),
        'þ' => two('t', 'h'),
        'ß' => two('s', 's'),
        'Ĳ' => two('I', 'J'),
        'ĳ' => two('i', 'j'),
        'Œ' => two('O', 'E'),
        'œ' => two('o', 'e'),
        _ => {
            let cp = c as usize;
            let b = match cp {
                0xC0..=0xFF => LATIN_1_FOLD[cp - 0xC0],
                0x100..=0x17F => LATIN_EXT_A_FOLD[cp - 0x100],
                _ => return None,
            };
            (b != b'-').then_some((char::from(b), None))
        }
    }
}

/// Pure: `text` with accents folded to ASCII, combining marks dropped, each other
/// character outside the IAM name rule as `-` (runs collapsed, ends trimmed), cut to `keep`.
fn safe_name_head(text: &str, keep: usize) -> String {
    fn push(safe: &mut String, c: char) {
        if !(c == '-' && safe.ends_with('-')) {
            safe.push(c);
        }
    }
    let mut safe = String::with_capacity(text.len());
    for c in text.chars() {
        if ('\u{300}'..='\u{36F}').contains(&c) {
            continue;
        }
        if let Some((a, b)) = fold_to_ascii(c) {
            push(&mut safe, a);
            b.into_iter().for_each(|b| push(&mut safe, b));
        } else if crate::api::admin::users::is_user_name_char(c) {
            push(&mut safe, c);
        } else {
            push(&mut safe, '-');
        }
    }
    let cut: String = safe.trim_matches('-').chars().take(keep).collect();
    cut.trim_end_matches('-').to_string()
}

fn is_hex32(t: &str) -> bool {
    t.len() == 32 && t.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Pure: a valid stored uid: 32 lowercase hex, or `n-` or `e-` + 32 lowercase
/// hex (the rule of the schema CHECK).
pub(crate) fn uid_is_valid(uid: &str) -> bool {
    is_hex32(uid)
        || uid.strip_prefix("n-").is_some_and(is_hex32)
        || uid.strip_prefix("e-").is_some_and(is_hex32)
}

/// The `sync_generation` of `schema` (`main` or an attached DB). `0` when
/// the DB has no `sync_state` table (written by a binary before v29).
pub(crate) fn read_generation(conn: &Connection, schema: &str) -> Result<i64, ConfigDbError> {
    if !is_safe_sql_ident(schema) {
        return Err(ConfigDbError::Other(format!("unsafe identifier {schema}")));
    }
    let has_table: bool = conn.query_row(
        &format!(
            "SELECT count(*) > 0 FROM {schema}.sqlite_master \
             WHERE type = 'table' AND name = 'sync_state'"
        ),
        [],
        |r| r.get(0),
    )?;
    if !has_table {
        return Ok(0);
    }
    let gen = conn.query_row(
        &format!("SELECT sync_generation FROM {schema}.sync_state WHERE id = 1"),
        [],
        |r| r.get::<_, i64>(0),
    );
    match gen {
        Ok(g) => Ok(g),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(0),
        Err(e) => Err(e.into()),
    }
}

/// The text of an IAM mode in `sync_state.iam_mode`.
fn iam_mode_text(mode: IamMode) -> &'static str {
    match mode {
        IamMode::Gui => "gui",
        IamMode::Declarative => "declarative",
    }
}

/// The IAM mode recorded in `schema` (`main` or an attached DB): the mode of the
/// node that wrote the file. `None` when no node recorded one (a file from v32 or
/// older, or a node that did not record its mode yet).
pub(crate) fn read_iam_mode(
    conn: &Connection,
    schema: &str,
) -> Result<Option<IamMode>, ConfigDbError> {
    if !is_safe_sql_ident(schema) {
        return Err(ConfigDbError::Other(format!("unsafe identifier {schema}")));
    }
    let text: Option<String> = conn
        .query_row(
            &format!("SELECT iam_mode FROM {schema}.sync_state WHERE id = 1"),
            [],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    Ok(match text.as_deref() {
        Some("gui") => Some(IamMode::Gui),
        Some("declarative") => Some(IamMode::Declarative),
        _ => None,
    })
}

/// How a downloaded copy relates to the merge base, by upload generation.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CopyOrder {
    /// The copy is the base or a later upload.
    Descendant,
    /// The copy is an earlier upload than the base: put back from the past.
    RolledBack,
}

/// Pure: order two copies by `sync_generation`. Every upload takes a number
/// above every copy its node merged, so a later copy never has a smaller
/// one. Node clocks play no part. Both generations must be above 0 (see
/// [`usable_base`]).
pub(crate) fn copy_order(remote_gen: i64, base_gen: i64) -> CopyOrder {
    if remote_gen < base_gen {
        CopyOrder::RolledBack
    } else {
        CopyOrder::Descendant
    }
}

/// Pure: the generation below which a copy is a rollback: the base, raised by the
/// floor (last confirmed copy). Never the local counter: failed uploads raise it.
pub(crate) fn rollback_limit(base_gen: Option<i64>, floor: i64) -> (i64, &'static str) {
    match base_gen {
        Some(b) if b >= floor => (b, "the last synced copy"),
        _ => (floor, "the last copy this node accepted or uploaded"),
    }
}

/// Pure: a live file below its base's generation was put back from a copy
/// (merges and uploads keep live >= base): the merge rebases it ([`rebase_snapshots`]).
pub(crate) fn live_is_older(live_gen: i64, base_gen: i64) -> bool {
    live_gen < base_gen
}

/// Pure: whether a merge base can order the copies. A generation of 0 is
/// "never uploaded": without one the merge is a union with no deletes.
pub(crate) fn usable_base(remote_gen: i64, base_gen: i64) -> bool {
    remote_gen > 0 && base_gen > 0
}

/// One logical row. FK columns hold the referenced row's UID (Text), not an id.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Entity {
    /// Autoincrement id in the snapshot it came from (`None`: no id column).
    id: Option<i64>,
    mtime: i64,
    /// Every column except `id` and `sync_mtime`.
    row: Row,
    /// Owned permission rows (no id, no FK), sorted so order never matters.
    children: Vec<Row>,
}

impl Entity {
    fn same(&self, other: &Entity) -> bool {
        compared(&self.row) == compared(&other.row) && self.children == other.children
    }
}

fn compared(row: &Row) -> Vec<(&String, &Value)> {
    row.iter()
        .filter(|(k, _)| !NOT_COMPARED.contains(&k.as_str()))
        .collect()
}

/// What an FK column points to.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Parent {
    Users,
    Groups,
    Providers,
}

impl Parent {
    fn noun(self) -> &'static str {
        match self {
            Parent::Users => "user",
            Parent::Groups => "group",
            Parent::Providers => "provider",
        }
    }

    fn table(self) -> &'static str {
        match self {
            Parent::Users => "users",
            Parent::Groups => "groups",
            Parent::Providers => "auth_providers",
        }
    }
}

/// What a table's rows match on.
#[derive(Clone, Copy)]
enum Key {
    /// The `uid` column of a user, group or provider.
    Uid,
    /// A tuple of columns (FKs already translated to uids).
    Columns(&'static [&'static str]),
}

struct Spec {
    table: &'static str,
    key: Key,
    has_id: bool,
    fks: &'static [(&'static str, Parent)],
    children: Option<(&'static str, &'static str)>,
    parent: Option<Parent>,
}

/// Parents before children: the write order. Delete order is the reverse.
const SPECS: &[Spec] = &[
    Spec {
        table: "users",
        key: Key::Uid,
        has_id: true,
        fks: &[],
        children: Some(("permissions", "user_id")),
        parent: Some(Parent::Users),
    },
    Spec {
        table: "groups",
        key: Key::Uid,
        has_id: true,
        fks: &[],
        children: Some(("group_permissions", "group_id")),
        parent: Some(Parent::Groups),
    },
    Spec {
        table: "auth_providers",
        key: Key::Uid,
        has_id: true,
        fks: &[],
        children: None,
        parent: Some(Parent::Providers),
    },
    Spec {
        table: "external_identities",
        key: Key::Columns(&["provider_id", "issuer", "external_sub"]),
        has_id: true,
        fks: &[
            ("user_id", Parent::Users),
            ("provider_id", Parent::Providers),
        ],
        children: None,
        parent: None,
    },
    Spec {
        table: "group_members",
        key: Key::Columns(&["group_id", "user_id"]),
        has_id: false,
        fks: &[("group_id", Parent::Groups), ("user_id", Parent::Users)],
        children: None,
        parent: None,
    },
    Spec {
        table: "group_mapping_rules",
        key: Key::Columns(&["rule_uid"]),
        has_id: true,
        fks: &[
            ("provider_id", Parent::Providers),
            ("group_id", Parent::Groups),
        ],
        children: None,
        parent: None,
    },
    Spec {
        table: HELD_TABLE,
        key: Key::Columns(&["hold_key"]),
        has_id: false,
        fks: &[],
        children: None,
        parent: None,
    },
];

/// The child rows that the merge drops with a parent: (table, column, parent table).
#[cfg(test)]
pub(crate) fn merge_cascades() -> Vec<(&'static str, &'static str, &'static str)> {
    let mut out = Vec::new();
    for s in SPECS {
        out.extend(s.fks.iter().map(|(col, p)| (s.table, *col, p.table())));
        if let (Some((child, col)), Some(p)) = (s.children, s.parent) {
            out.push((child, col, p.table()));
        }
    }
    out
}

/// The IAM tables of one DB, by table then by logical key.
pub(crate) type Snapshot = BTreeMap<&'static str, BTreeMap<String, Entity>>;

/// A row changed on both sides (or deleted on one, changed on the other), or a
/// row that the merge renamed, disabled or held.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeConflict {
    pub table: &'static str,
    /// Human-readable row name for the audit line (never a secret or an IdP subject).
    pub target: String,
    /// "local", "remote", "deleted", "renamed" (split), "name-taken", "stand-in-key"
    /// (lost its access key to another user) or "held".
    pub resolution: &'static str,
}

/// What a merge did, for the caller's audit and session handling.
#[derive(Debug, Default)]
pub struct MergeReport {
    pub conflicts: Vec<MergeConflict>,
    /// Local user ids that no longer name the same user after the merge
    /// (deleted, or moved to another id). Live sessions bound to them must end.
    pub stale_user_ids: Vec<i64>,
    /// False when no usable base existed (the merge was a union).
    pub base_used: bool,
    /// False when the merge result equals the local IAM (nothing written).
    pub changed: bool,
    /// The sync generation of the copy that this merge accepted.
    pub remote_generation: i64,
    /// The live file was older than the base (put back from a copy): the merge rebased it.
    pub live_older_than_base: bool,
    /// The IAM mode that this node recorded in its live file.
    pub local_iam_mode: Option<IamMode>,
    /// The IAM mode that the copy's writer recorded (`None`: not recorded).
    pub remote_iam_mode: Option<IamMode>,
}

fn read_rows(conn: &Connection, schema: &str, table: &str) -> Result<Vec<Row>, ConfigDbError> {
    if !is_safe_sql_ident(schema) || !is_safe_sql_ident(table) {
        return Err(ConfigDbError::Other(format!(
            "unsafe identifier {schema}.{table}"
        )));
    }
    let mut stmt = conn.prepare(&format!("SELECT * FROM {schema}.{table}"))?;
    let cols: Vec<String> = stmt.column_names().map(|c| c.to_string()).collect();
    let rows = stmt
        .query_map([], |r| {
            let mut row = Row::new();
            for (i, c) in cols.iter().enumerate() {
                row.insert(c.clone(), r.get::<_, Value>(i)?);
            }
            Ok(row)
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn as_i64(v: Option<&Value>) -> Option<i64> {
    match v {
        Some(Value::Integer(i)) => Some(*i),
        _ => None,
    }
}

fn text(v: Option<&Value>) -> String {
    match v {
        Some(Value::Text(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => format!("{other:?}"),
    }
}

fn sort_rows(rows: &mut [Row]) {
    rows.sort_by_cached_key(|r| format!("{r:?}"));
}

fn logical_key(spec: &Spec, row: &Row) -> String {
    match spec.key {
        Key::Uid => text(row.get("uid")),
        Key::Columns(cols) => cols
            .iter()
            .map(|c| text(row.get(*c)))
            .collect::<Vec<_>>()
            .join("\u{1f}"),
    }
}

/// Read the IAM tables of `schema` (`main`, or an attached DB) as a snapshot.
pub(crate) fn read_snapshot(conn: &Connection, schema: &str) -> Result<Snapshot, ConfigDbError> {
    let mut uids: HashMap<Parent, HashMap<i64, String>> = HashMap::new();
    let mut snap = Snapshot::new();
    for spec in SPECS {
        let mut children: HashMap<i64, Vec<Row>> = HashMap::new();
        if let Some((ctable, fk)) = spec.children {
            for mut row in read_rows(conn, schema, ctable)? {
                row.remove("id");
                if let Some(owner) = as_i64(row.remove(fk).as_ref()) {
                    children.entry(owner).or_default().push(row);
                }
            }
        }
        let mut table = BTreeMap::new();
        'rows: for mut row in read_rows(conn, schema, spec.table)? {
            let id = if spec.has_id {
                as_i64(row.remove("id").as_ref())
            } else {
                None
            };
            let mtime = as_i64(row.remove("sync_mtime").as_ref()).unwrap_or(0);
            for (col, parent) in spec.fks {
                let Some(v) = row.get_mut(*col) else { continue };
                if matches!(v, Value::Null) {
                    continue;
                }
                let uid = as_i64(Some(v)).and_then(|i| uids.get(parent)?.get(&i).cloned());
                match uid {
                    Some(u) => *v = Value::Text(u),
                    // A dangling reference: the row has no parent to match on.
                    None => continue 'rows,
                }
            }
            let mut kids = id.and_then(|i| children.remove(&i)).unwrap_or_default();
            sort_rows(&mut kids);
            if let (Some(parent), Some(i)) = (spec.parent, id) {
                let uid = text(row.get("uid"));
                // A parent without a uid cannot be matched: never merge it.
                if uid.is_empty() {
                    return Err(ConfigDbError::MergeRefused {
                        row: format!("{} {} has no uid", spec.table, text(row.get("name"))),
                    });
                }
                uids.entry(parent).or_default().insert(i, uid);
            }
            let key = logical_key(spec, &row);
            table.insert(
                key,
                Entity {
                    id,
                    mtime,
                    row,
                    children: kids,
                },
            );
        }
        snap.insert(spec.table, table);
    }
    Ok(snap)
}

/// Which side a merged row came from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Side {
    Local,
    Remote,
}

/// The name of every parent uid that a merge sees, for audit lines and held labels.
#[derive(Default)]
struct Labels(HashMap<(Parent, String), String>);

impl Labels {
    fn of(snaps: &[&Snapshot]) -> Self {
        let mut out = HashMap::new();
        for snap in snaps {
            for p in [Parent::Users, Parent::Groups, Parent::Providers] {
                for (uid, e) in snap.get(p.table()).into_iter().flatten() {
                    out.entry((p, uid.clone()))
                        .or_insert_with(|| text(e.row.get("name")));
                }
            }
        }
        Self(out)
    }

    fn name(&self, parent: Parent, uid: &str) -> String {
        self.known(parent, uid)
            .unwrap_or_else(|| format!("(removed {})", parent.noun()))
    }

    /// The name of a parent that one of the snapshots holds.
    fn known(&self, parent: Parent, uid: &str) -> Option<String> {
        self.0.get(&(parent, uid.to_string())).cloned()
    }
}

fn conflict_target(spec: &Spec, e: &Entity, labels: &Labels) -> String {
    let fk = |col: &str, p: Parent| labels.name(p, &text(e.row.get(col)));
    match spec.table {
        // Never the IdP subject: name the provider and the user.
        "external_identities" => format!(
            "{}/{}",
            fk("provider_id", Parent::Providers),
            fk("user_id", Parent::Users)
        ),
        "group_members" => format!(
            "{}/{}",
            fk("group_id", Parent::Groups),
            fk("user_id", Parent::Users)
        ),
        "group_mapping_rules" => format!(
            "{}:{}={}",
            text(e.row.get("match_field")),
            text(e.row.get("match_type")),
            text(e.row.get("match_value"))
        ),
        _ => text(e.row.get("name")),
    }
}

/// Pure three-way merge of one table.
fn merge_table(
    spec: &Spec,
    base: &BTreeMap<String, Entity>,
    local: &BTreeMap<String, Entity>,
    remote: &BTreeMap<String, Entity>,
    labels: &Labels,
    conflicts: &mut Vec<MergeConflict>,
) -> BTreeMap<String, (Entity, Side)> {
    let same = |a: Option<&Entity>, b: Option<&Entity>| match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.same(b),
        _ => false,
    };
    let keys: std::collections::BTreeSet<&String> = base
        .keys()
        .chain(local.keys())
        .chain(remote.keys())
        .collect();
    let mut out = BTreeMap::new();
    for key in keys {
        let (b, l, r) = (base.get(key), local.get(key), remote.get(key));
        let pick = if same(l, r) {
            r.map(|e| (e, Side::Remote))
        } else if same(l, b) {
            r.map(|e| (e, Side::Remote))
        } else if same(r, b) {
            l.map(|e| (e, Side::Local))
        } else {
            // Changed on both sides.
            let side = |l: &Entity, r: &Entity| {
                if local_is_newer(l, r) {
                    ("local", Side::Local)
                } else {
                    ("remote", Side::Remote)
                }
            };
            let (resolution, pick) = match (b, l, r) {
                // One row edited on both nodes: merge it column by column, so
                // a key rotation on one node and a permission edit on the
                // other both survive. Only a column changed on both sides
                // goes to the newer write.
                (Some(b), Some(l), Some(r)) => {
                    let (resolution, side) = side(l, r);
                    let (mut e, mut conflict) = merge_columns(spec.table, b, l, r, side);
                    if spec.table == LOGIN_TABLE {
                        conflict |= apply_login_unit(&mut e, Some(b), l, r);
                    }
                    provider_secret_follows_destination(spec.table, &mut e, [b, l, r]);
                    if !conflict {
                        out.insert(key.clone(), (e, side));
                        continue;
                    }
                    (resolution, Some((e, side)))
                }
                // Created on both sides with different content: no base to
                // merge against, so the newer row wins as a whole.
                (None, Some(l), Some(r)) => {
                    let (resolution, side) = side(l, r);
                    let mut e = if side == Side::Local { l } else { r }.clone();
                    if spec.table == LOGIN_TABLE {
                        apply_login_unit(&mut e, None, l, r);
                    }
                    (resolution, Some((e, side)))
                }
                _ => ("deleted", None),
            };
            let named = l.or(r).expect("a conflict has at least one side");
            conflicts.push(MergeConflict {
                table: spec.table,
                target: conflict_target(spec, named, labels),
                resolution,
            });
            if let Some(p) = pick {
                out.insert(key.clone(), p);
            }
            continue;
        };
        if let Some((e, side)) = pick {
            let mut e = e.clone();
            if let (LOGIN_TABLE, Some(l), Some(r)) = (spec.table, l, r) {
                apply_login_unit(&mut e, b, l, r);
            }
            out.insert(key.clone(), (e, side));
        }
    }
    out
}

/// The JSON form of one SQLite value.
fn json_value(v: &Value) -> serde_json::Value {
    match v {
        Value::Null => serde_json::Value::Null,
        Value::Integer(i) => (*i).into(),
        Value::Real(f) => (*f).into(),
        Value::Text(t) => t.clone().into(),
        Value::Blob(b) => serde_json::json!({ "blob": hex::encode(b) }),
    }
}

fn json_row(row: &Row, keep: impl Fn(&str) -> bool) -> BTreeMap<&str, serde_json::Value> {
    row.iter()
        .filter(|(k, _)| keep(k))
        .map(|(k, v)| (k.as_str(), json_value(v)))
        .collect()
}

/// Pure: the canonical held form of an entity: compared columns (FKs as
/// names) and owned permission rows, never a secret.
pub(crate) fn held_payload(table: &str, e: &Entity) -> String {
    let row = json_row(&e.row, |k| {
        !NOT_COMPARED.contains(&k) && !NOT_HELD.contains(&k)
    });
    let children: Vec<_> = e.children.iter().map(|c| json_row(c, |_| true)).collect();
    serde_json::json!({ "table": table, "row": row, "children": children }).to_string()
}

/// Pure: the payload as a merge stores it: [`held_payload`] plus the names of the parents
/// (`parents.<table>.<uid>`), so a label names a group that no table holds any more.
fn stored_payload(table: &str, e: &Entity, labels: &Labels) -> String {
    let mut v: serde_json::Value =
        serde_json::from_str(&held_payload(table, e)).expect("held_payload is JSON");
    let mut parents = serde_json::Map::new();
    for (col, parent) in [
        ("group_id", Parent::Groups),
        ("user_id", Parent::Users),
        ("provider_id", Parent::Providers),
    ] {
        let Some(Value::Text(uid)) = e.row.get(col) else {
            continue;
        };
        let Some(name) = labels.known(parent, uid) else {
            continue;
        };
        parents
            .entry(parent.table())
            .or_insert_with(|| serde_json::json!({}))[uid.as_str()] = name.into();
    }
    if !parents.is_empty() {
        v["parents"] = parents.into();
    }
    v.to_string()
}

/// Pure: the content address of a held payload.
pub(crate) fn hold_key(table: &str, payload: &str) -> String {
    use sha2::{Digest, Sha256};
    let h = Sha256::digest(format!("{table}\n{payload}").as_bytes());
    format!("{table}:{}", &hex::encode(h)[..32])
}

/// One row version the merge keeps aside.
#[derive(Clone, Debug, PartialEq)]
struct Held {
    key: String,
    table: &'static str,
    payload: String,
    target: String,
}

/// Pure: THE rule of what a merge may remove. Every version on LOCAL or
/// REMOTE that `merged` lacks is held, unless the ORIGINAL base (before any
/// rename) holds the same payload. A rebase also passes the OLD file: each of
/// its versions is held unless the base or `merged` holds the same payload.
/// Sign-in links and held rows themselves are never held.
fn hold_unseen(
    base: &Snapshot,
    local: &Snapshot,
    remote: &Snapshot,
    old: Option<&Snapshot>,
    merged: &Merged,
    labels: &Labels,
) -> Vec<Held> {
    let mut out: BTreeMap<String, Held> = BTreeMap::new();
    for spec in SPECS
        .iter()
        .filter(|s| s.table != HELD_TABLE && s.table != "external_identities")
    {
        let kept = merged.get(spec.table);
        let base_t = base.get(spec.table);
        let sides = [(local, false), (remote, false)]
            .into_iter()
            .chain(old.map(|o| (o, true)));
        for (side, is_old) in sides {
            for (k, e) in side.get(spec.table).into_iter().flatten() {
                let in_merged = kept.and_then(|t| t.get(k));
                if in_merged.is_some_and(|(m, _)| {
                    !is_old || held_payload(spec.table, m) == held_payload(spec.table, e)
                }) {
                    continue;
                }
                let seen = base_t
                    .and_then(|t| t.get(k))
                    .is_some_and(|b| held_payload(spec.table, b) == held_payload(spec.table, e));
                if seen {
                    continue;
                }
                let payload = stored_payload(spec.table, e, labels);
                let key = hold_key(spec.table, &payload);
                out.entry(key.clone()).or_insert_with(|| Held {
                    key,
                    table: spec.table,
                    payload,
                    target: conflict_target(spec, e, labels),
                });
            }
        }
    }
    out.into_values().collect()
}

/// Pure: the destination rule (`auth_providers::Destination`) for a merged provider
/// row: its secret stays only when a version that held it had the merged destination.
fn provider_secret_follows_destination(table: &str, merged: &mut Entity, sides: [&Entity; 3]) {
    if table != "auth_providers" {
        return;
    }
    let destination = |row: &Row| {
        let text = |c: &str| match row.get(c) {
            Some(Value::Text(t)) => Some(t.as_str()),
            _ => None,
        };
        let extra = text("extra_config")
            .map(crate::iam::external_auth::settings::ProviderSettings::from_stored);
        super::auth_providers::Destination::new(
            text("provider_type").unwrap_or(""),
            text("issuer_url"),
            extra.as_ref(),
        )
    };
    let secret = merged.row.get("client_secret").cloned();
    if matches!(secret, None | Some(Value::Null)) {
        return;
    }
    let merged_destination = destination(&merged.row);
    let kept = sides.iter().any(|s| {
        s.row.get("client_secret") == secret.as_ref() && destination(&s.row) == merged_destination
    });
    if !kept {
        merged.row.insert("client_secret".into(), Value::Null);
    }
}

/// Pure: whether the local version of a row changed on both sides is the
/// newer write (a tie goes to the remote copy).
fn local_is_newer(l: &Entity, r: &Entity) -> bool {
    local_mtime_is_newer(l.mtime, r.mtime)
}

/// `0` is UNKNOWN, not "oldest": a copy from before the `sync_mtime` column
/// (an older schema, migrated with the default) carries no age, so the tie
/// rule (remote) applies instead of letting the known side win by default.
fn local_mtime_is_newer(local: i64, remote: i64) -> bool {
    local > 0 && remote > 0 && local > remote
}

/// Pure: the three-way pick of one value, and whether it changed on both
/// sides (then `w`, the winner's value, is taken).
fn pick3<'a, T: PartialEq>(
    b: Option<&'a T>,
    l: Option<&'a T>,
    r: Option<&'a T>,
    w: Option<&'a T>,
) -> (Option<&'a T>, bool) {
    if l == r || r == b {
        (l, false)
    } else if l == b {
        (r, false)
    } else {
        (w, true)
    }
}

/// Pure: column-wise three-way merge of a row that both sides changed. A
/// column changed on one side takes that side's value; a column changed on
/// both sides takes the `winner`'s. The owned permission rows count as one
/// column. Returns the row and whether any column changed on both sides.
fn merge_columns(table: &str, b: &Entity, l: &Entity, r: &Entity, winner: Side) -> (Entity, bool) {
    let w = if winner == Side::Local { l } else { r };
    let mut conflict = false;
    let mut row = Row::new();
    let cols: std::collections::BTreeSet<&String> = l.row.keys().chain(r.row.keys()).collect();
    // The login unit is one value: `apply_login_unit` decides it after this merge.
    let unit = |c: &str| table == LOGIN_TABLE && LOGIN_UNIT.contains(&c);
    for c in cols {
        let v = if NOT_COMPARED.contains(&c.as_str()) || unit(c) {
            w.row.get(c)
        } else {
            let (v, both) = pick3(b.row.get(c), l.row.get(c), r.row.get(c), w.row.get(c));
            conflict |= both;
            v
        };
        if let Some(v) = v {
            row.insert(c.clone(), v.clone());
        }
    }
    let (children, both) = pick3(
        Some(&b.children),
        Some(&l.children),
        Some(&r.children),
        Some(&w.children),
    );
    conflict |= both;
    let children = children.cloned().unwrap_or_default();
    let merged = Entity {
        id: w.id,
        mtime: l.mtime.max(r.mtime),
        row,
        children,
    };
    (merged, conflict)
}

type Merged = BTreeMap<&'static str, BTreeMap<String, (Entity, Side)>>;

/// The result of [`merge_snapshots`]; only [`MergeOutcome::settle`] makes one.
pub(crate) struct MergeOutcome {
    merged: Merged,
    conflicts: Vec<MergeConflict>,
    /// Local and remote after the split moved a local user: their keys match
    /// `merged`, so ids are planned from these.
    local: Snapshot,
    remote: Snapshot,
    /// The local snapshot as it is on disk, before the split.
    on_disk: Snapshot,
    /// A rebase: `local` is the base, and `on_disk` the old file.
    rebased: bool,
    /// The uids that the split moved away from: their bindings end before the write.
    moved: Vec<String>,
}

impl MergeOutcome {
    /// The ids to write, planned from the settled snapshots.
    fn plan_ids(&self) -> IdPlan {
        plan_ids(&self.merged, &self.local, &self.remote)
    }

    /// THE local user ids whose sessions end. Rule 1 owns id moves: every on-disk id whose
    /// holder uid changes or goes. Rule 2: a person of this node's side (the disk file in
    /// a rebase) renamed (split, `resolve_unique`), disabled, with another access key (a
    /// stand-in, or the peer's key of one person's first sign-in on two nodes; the
    /// session holds the old key), or linked to a provider whose name or issuer changed.
    fn stale_user_ids(&self, new_ids: Option<&HashMap<String, i64>>) -> Vec<i64> {
        let (remote, merged) = (&self.remote, &self.merged);
        let holder: HashMap<i64, &String> = new_ids
            .into_iter()
            .flatten()
            .map(|(uid, id)| (*id, uid))
            .collect();
        let mut out: Vec<i64> = self
            .on_disk
            .get("users")
            .into_iter()
            .flatten()
            .filter_map(|(uid, e)| e.id.filter(|id| holder.get(id) != Some(&uid)))
            .collect();
        let col = |e: &Entity, c: &str| e.row.get(c).cloned();
        // In a rebase `local` is the base, whose ids are not this node's.
        let own = if self.rebased {
            &self.on_disk
        } else {
            &self.local
        };
        let rows = |t: &str| own.get(t).into_iter().flatten();
        let issuer = |e: &Entity| IssuerId::parse(&text(e.row.get("issuer_url")));
        let renamed_providers: HashSet<&String> = rows("auth_providers")
            .filter(|(uid, e)| {
                merged
                    .get("auth_providers")
                    .and_then(|t| t.get(*uid))
                    .is_some_and(|(m, _)| {
                        col(m, "name") != col(e, "name") || issuer(m) != issuer(e)
                    })
            })
            .map(|(uid, _)| uid)
            .collect();
        let linked: HashSet<String> = merged
            .get("external_identities")
            .into_iter()
            .flatten()
            .filter(|(_, (e, _))| renamed_providers.contains(&text(e.row.get("provider_id"))))
            .map(|(_, (e, _))| text(e.row.get("user_id")))
            .collect();
        for (uid, e) in rows("users") {
            let Some(old) = e.id else { continue };
            let peer_name = remote
                .get("users")
                .and_then(|t| t.get(uid))
                .map(|r| col(r, "name"));
            let kept = merged
                .get("users")
                .and_then(|t| t.get(uid))
                .is_some_and(|(m, _)| {
                    (col(m, "name") == col(e, "name") || Some(col(m, "name")) == peer_name)
                        && !(col(e, "enabled") == Some(Value::Integer(1))
                            && col(m, "enabled") != Some(Value::Integer(1)))
                        && col(m, "access_key_id") == col(e, "access_key_id")
                });
            if !kept || linked.contains(uid) {
                out.push(old);
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// THE end of a merge: every unseen version that `merged` lacks joins the
    /// held table of `merged` (a set union by content address), so the write
    /// that follows stores it.
    #[allow(clippy::too_many_arguments)]
    fn settle(
        original_base: &Snapshot,
        mut merged: Merged,
        mut conflicts: Vec<MergeConflict>,
        local: Snapshot,
        remote: Snapshot,
        on_disk: Snapshot,
        old: Option<&Snapshot>,
        labels: &Labels,
    ) -> Self {
        resolve_unique(&mut merged, &mut conflicts);
        let held = hold_unseen(original_base, &local, &remote, old, &merged, labels);
        let held_targets: HashSet<(&str, &str)> =
            held.iter().map(|h| (h.table, h.target.as_str())).collect();
        conflicts.retain(|c| {
            c.resolution != "deleted" || !held_targets.contains(&(c.table, c.target.as_str()))
        });
        let table = merged.entry(HELD_TABLE).or_default();
        for h in &held {
            conflicts.push(MergeConflict {
                table: h.table,
                target: h.target.clone(),
                resolution: "held",
            });
            let row: Row = [
                ("hold_key".to_string(), Value::Text(h.key.clone())),
                ("source_table".to_string(), Value::Text(h.table.into())),
                ("payload".to_string(), Value::Text(h.payload.clone())),
            ]
            .into_iter()
            .collect();
            table.entry(h.key.clone()).or_insert((
                Entity {
                    id: None,
                    mtime: 0,
                    row,
                    children: Vec::new(),
                },
                Side::Local,
            ));
        }
        Self {
            merged,
            conflicts,
            local,
            remote,
            on_disk,
            rebased: old.is_some(),
            moved: Vec::new(),
        }
    }
}

/// Move the parent row `old` to the uid `new` inside ONE snapshot, together
/// with every foreign key in that snapshot that names it.
fn move_uid(snap: &mut Snapshot, parent: Parent, old: &str, new: &str) {
    if let Some(t) = snap.get_mut(parent.table()) {
        if let Some(mut e) = t.remove(old) {
            e.row.insert("uid".into(), Value::Text(new.into()));
            t.insert(new.into(), e);
        }
    }
    for spec in SPECS
        .iter()
        .filter(|s| s.fks.iter().any(|(_, p)| *p == parent))
    {
        let Some(t) = snap.get_mut(spec.table) else {
            continue;
        };
        for (_, mut e) in std::mem::take(t) {
            for (col, p) in spec.fks {
                if *p != parent {
                    continue;
                }
                if let Some(v) = e.row.get_mut(*col) {
                    if matches!(v, Value::Text(u) if u == old) {
                        *v = Value::Text(new.into());
                    }
                }
            }
            t.insert(logical_key(spec, &e.row), e);
        }
    }
}

/// Pure: the access key a user gets when it lost its key to another user
/// in the merge. Deterministic, so every node converges on one value; it
/// can never collide with a generated key (those are `AK` + 18 chars).
pub(crate) fn duplicate_key_stand_in(name: &str, access_key_id: &str) -> String {
    use sha2::{Digest, Sha256};
    let h = Sha256::digest(format!("{name}\u{1f}{access_key_id}").as_bytes());
    format!(
        "{}{}",
        crate::iam::keygen::STAND_IN_KEY_PREFIX,
        &hex::encode(h)[..16]
    )
}

/// Two different users under one uid: both sides created a user uid that the
/// base does not have, with different access keys (two IdP people with one
/// display name whose first sign-ins land on two nodes before the v32 upgrade
/// gave both `n_uid(users, name)`). They are two users. The LOCAL row moves to
/// [`split_uid`] with its local child rows: it is not published (the base
/// lacks the uid), so no other node holds it, and the remote row keeps the
/// uid that other nodes already hold. Without a base file, an equal
/// `created_at` means one user whose key changed (a rotation), not two users.
/// Rows that a sign-in created (`auth_source = 'external'`) are never split.
/// A split uid that a row already holds on either side refuses the merge.
fn split_same_uid_users(
    base: &Snapshot,
    has_base: bool,
    local: &mut Snapshot,
    remote: &Snapshot,
    conflicts: &mut Vec<MergeConflict>,
) -> Result<Vec<String>, ConfigDbError> {
    let mut moved = Vec::new();
    let empty = BTreeMap::new();
    let users = |s: &Snapshot| s.get("users").cloned().unwrap_or_default();
    let (l, r) = (users(local), users(remote));
    let b = base.get("users").unwrap_or(&empty);
    for (uid, le) in &l {
        let Some(re) = r.get(uid) else { continue };
        // A sign-in-created row is one person on every node (its uid is the
        // hash of its link key): two keys are one user's concurrent first sign-ins.
        let external = |e: &Entity| text(e.row.get("auth_source")) == "external";
        if b.contains_key(uid) || (external(le) && external(re)) {
            continue;
        }
        let (lak, rak) = (
            text(le.row.get("access_key_id")),
            text(re.row.get("access_key_id")),
        );
        let same_row = !has_base && le.row.get("created_at") == re.row.get("created_at");
        if lak == rak || same_row {
            continue;
        }
        let name = text(le.row.get("name"));
        let new = split_uid(&name, &lak);
        let held_by_other = |s: &BTreeMap<String, Entity>| {
            s.get(&new)
                .is_some_and(|e| text(e.row.get("access_key_id")) != lak)
        };
        if held_by_other(&l) || held_by_other(&r) {
            return Err(ConfigDbError::MergeRefused {
                row: format!("users {name}: the split uid {new} is taken by another user"),
            });
        }
        move_uid(local, Parent::Users, uid, &new);
        moved.push(uid.clone());
        conflicts.push(MergeConflict {
            table: "users",
            target: format!("{name} (another node also has a user {name}; split)"),
            resolution: "renamed",
        });
    }
    Ok(moved)
}

/// Pure: the name a row takes when another row keeps its name:
/// `<name>-<8 hex of sha256(uid)>`, then `<name>-<32 hex>`, then `-2`, `-3`,
/// ..., cut to [`crate::names::NAME_MAX_LEN`] characters. A function of the uid,
/// so every node picks the same name.
pub(crate) fn uid_suffixed_name(name: &str, uid: &str, taken: impl Fn(&str) -> bool) -> String {
    use sha2::{Digest, Sha256};
    let tag = hex::encode(Sha256::digest(uid.as_bytes()));
    let fit = |suffix: &str| {
        let keep = crate::names::NAME_MAX_LEN.saturating_sub(suffix.chars().count());
        let head: String = name.chars().take(keep).collect();
        format!("{head}{suffix}")
    };
    let short = fit(&format!("-{}", &tag[..8]));
    if !taken(&short) {
        return short;
    }
    let long = format!("-{}", &tag[..32]);
    let first = fit(&long);
    if !taken(&first) {
        return first;
    }
    (2u64..)
        .map(|n| fit(&format!("{long}-{n}")))
        .find(|c| !taken(c))
        .expect("an unbounded range always yields a free name")
}

/// Sort index of a row in [`resolve_unique`]: (not name-bound, created_at, uid).
type KeeperOrder = (bool, String, String);

/// Rows that share one value, by that value.
type Contenders = BTreeMap<String, Vec<(String, KeeperOrder)>>;

/// Pure: the keeper order of rows that share a unique value: a name-bound row
/// first (its uid is the uid of its own name), then the older `created_at`,
/// then the smaller uid. One order for names and access keys.
fn keeper_order(table: &str, uid: &str, e: &Entity) -> KeeperOrder {
    let name = text(e.row.get("name"));
    (
        n_uid(table, &name) != uid,
        text(e.row.get("created_at")),
        uid.to_string(),
    )
}

/// THE rule for unique columns after a merge: rows of different uids that share
/// a name keep the first by [`keeper_order`]; every other one takes
/// [`uid_suffixed_name`]. Users that share an access key: the first keeps it,
/// every other one is DISABLED with a stand-in key, never deleted.
fn resolve_unique(merged: &mut Merged, conflicts: &mut Vec<MergeConflict>) {
    for (table, noun) in [
        ("users", "user"),
        ("groups", "group"),
        ("auth_providers", "provider"),
    ] {
        let Some(rows) = merged.get_mut(table) else {
            continue;
        };
        let mut by_name: Contenders = BTreeMap::new();
        for (uid, (e, _)) in rows.iter() {
            by_name
                .entry(text(e.row.get("name")))
                .or_default()
                .push((uid.clone(), keeper_order(table, uid, e)));
        }
        let mut taken: HashSet<String> = by_name.keys().cloned().collect();
        for (name, mut group) in by_name {
            if group.len() < 2 {
                continue;
            }
            group.sort_by(|a, b| a.1.cmp(&b.1));
            for (uid, _) in group.into_iter().skip(1) {
                let new = uid_suffixed_name(&name, &uid, |c| taken.contains(c));
                taken.insert(new.clone());
                if let Some((e, _)) = rows.get_mut(&uid) {
                    e.row.insert("name".into(), Value::Text(new.clone()));
                }
                conflicts.push(MergeConflict {
                    table,
                    target: format!(
                        "{noun} {name} (another node also has a {noun} {name}) is now {new}"
                    ),
                    resolution: "name-taken",
                });
            }
        }
    }
    let Some(users) = merged.get_mut("users") else {
        return;
    };
    let mut by_key: Contenders = BTreeMap::new();
    for (uid, (e, _)) in users.iter() {
        by_key
            .entry(text(e.row.get("access_key_id")))
            .or_default()
            .push((uid.clone(), keeper_order("users", uid, e)));
    }
    for (ak, mut group) in by_key {
        if group.len() < 2 {
            continue;
        }
        group.sort_by(|a, b| a.1.cmp(&b.1));
        let winner = users
            .get(&group[0].0)
            .map(|(e, _)| text(e.row.get("name")))
            .unwrap_or_default();
        for (uid, _) in group.into_iter().skip(1) {
            let Some((e, _)) = users.get_mut(&uid) else {
                continue;
            };
            let loser = text(e.row.get("name"));
            e.row.insert(
                "access_key_id".into(),
                Value::Text(duplicate_key_stand_in(&loser, &ak)),
            );
            conflicts.push(MergeConflict {
                table: "users",
                target: format!(
                    "{loser} (its access key stays with {winner}; {loser} has no key until it gets a new one)"
                ),
                resolution: "stand-in-key",
            });
        }
    }
}

/// Pure three-way merge of every IAM table. `base = None` → an empty base,
/// so the merge is a union (no deletes).
pub(crate) fn merge_snapshots(
    base: Option<&Snapshot>,
    local: &Snapshot,
    remote: &Snapshot,
) -> Result<MergeOutcome, ConfigDbError> {
    merge_with(base, local, remote, None)
}

/// Pure: the merge of a live file older than its base ([`live_is_older`]). Every
/// row the old file shares with the base is stale, so the base is the local
/// side; each version only the old file holds is held ([`hold_unseen`]).
pub(crate) fn rebase_snapshots(
    base: &Snapshot,
    old: &Snapshot,
    remote: &Snapshot,
) -> Result<MergeOutcome, ConfigDbError> {
    merge_with(Some(base), base, remote, Some(old))
}

fn merge_with(
    base: Option<&Snapshot>,
    local: &Snapshot,
    remote: &Snapshot,
    old: Option<&Snapshot>,
) -> Result<MergeOutcome, ConfigDbError> {
    let empty = BTreeMap::new();
    let has_base = base.is_some();
    let base = base.cloned().unwrap_or_default();
    let on_disk = old.unwrap_or(local).clone();
    let (mut local, remote) = (local.clone(), remote.clone());
    let mut conflicts = Vec::new();
    let moved = split_same_uid_users(&base, has_base, &mut local, &remote, &mut conflicts)?;
    let labels = Labels::of(&[&local, &remote, &base, &on_disk]);
    let mut merged = Merged::new();
    for spec in SPECS {
        let get = |s: &'static str, snap: &Snapshot| -> BTreeMap<String, Entity> {
            snap.get(s).cloned().unwrap_or_else(|| empty.clone())
        };
        let t = merge_table(
            spec,
            &get(spec.table, &base),
            &get(spec.table, &local),
            &get(spec.table, &remote),
            &labels,
            &mut conflicts,
        );
        merged.insert(spec.table, t);
    }
    settle_link_owners(&base, &local, &remote, &mut merged, &mut conflicts)?;

    // Drop rows whose referenced row is gone (what ON DELETE CASCADE would do).
    let present: HashMap<Parent, HashSet<String>> =
        [Parent::Users, Parent::Groups, Parent::Providers]
            .into_iter()
            .map(|p| {
                let names = merged
                    .get(p.table())
                    .map(|t| t.keys().cloned().collect())
                    .unwrap_or_default();
                (p, names)
            })
            .collect();
    // Not `CheckedDelete`: rows whose parent is gone leave the live tables; `hold_unseen` keeps the unseen ones.
    for spec in SPECS.iter().filter(|s| !s.fks.is_empty()) {
        let Some(t) = merged.get_mut(spec.table) else {
            continue;
        };
        let base_t = base.get(spec.table);
        t.retain(|key, (e, _)| {
            let keep = spec.fks.iter().all(|(col, parent)| match e.row.get(*col) {
                Some(Value::Text(n)) => present[parent].contains(n),
                _ => true,
            });
            let unchanged = base_t.and_then(|b| b.get(key)).is_some_and(|b| b.same(e));
            if !keep && !unchanged {
                conflicts.push(MergeConflict {
                    table: spec.table,
                    target: conflict_target(spec, e, &labels),
                    resolution: "deleted",
                });
            }
            keep
        });
    }
    let mut out = MergeOutcome::settle(
        &base, merged, conflicts, local, remote, on_disk, old, &labels,
    );
    out.moved = moved;
    Ok(out)
}

/// The [`MergeConflict::resolution`] of a sign-in link that two sides put on two users.
pub(crate) const LINK_CONFLICT: &str = "link-conflict";
/// The start of the [`ConfigDbError::MergeRefused`] row of such a link with no owner.
pub(crate) const LINK_CONFLICT_REFUSED: &str = "sign-in link ";

/// A link that both sides set on two different users (created on both sides,
/// or moved on both sides against the base) goes to the user `ext_uid(k)`;
/// with no such user the merge is refused. A link moved on one side only
/// merges column by column.
fn settle_link_owners(
    base: &Snapshot,
    local: &Snapshot,
    remote: &Snapshot,
    merged: &mut Merged,
    conflicts: &mut Vec<MergeConflict>,
) -> Result<(), ConfigDbError> {
    let owner = |snap: &Snapshot, key: &str| {
        snap.get(LOGIN_TABLE)
            .and_then(|t| t.get(key))
            .map(|e| text(e.row.get("user_id")))
    };
    let users: HashSet<String> = merged
        .get("users")
        .map(|t| t.keys().cloned().collect())
        .unwrap_or_default();
    // A link is named by its provider, never by its IdP subject.
    let provider_names: HashMap<String, String> = merged
        .get("auth_providers")
        .map(|t| {
            t.iter()
                .map(|(uid, (e, _))| (uid.clone(), text(e.row.get("name"))))
                .collect()
        })
        .unwrap_or_default();
    let Some(links) = merged.get_mut(LOGIN_TABLE) else {
        return Ok(());
    };
    for (key, (e, _)) in links.iter_mut() {
        let (Some(l), Some(r)) = (owner(local, key), owner(remote, key)) else {
            continue;
        };
        let b = owner(base, key);
        if l == r || b.as_ref().is_some_and(|b| *b == l || *b == r) {
            continue;
        }
        let target = ext_uid(
            &text(e.row.get("provider_id")),
            &text(e.row.get("issuer")),
            &text(e.row.get("external_sub")),
        );
        let provider_uid = text(e.row.get("provider_id"));
        let provider = provider_names.get(&provider_uid).unwrap_or(&provider_uid);
        if !users.contains(&target) {
            return Err(ConfigDbError::MergeRefused {
                row: format!(
                    "{LINK_CONFLICT_REFUSED}of provider '{provider}' is on user {l} on this node and \
                     on user {r} on a peer, and no user {target} exists"
                ),
            });
        }
        e.row.insert("user_id".into(), Value::Text(target.clone()));
        conflicts.push(MergeConflict {
            table: LOGIN_TABLE,
            target: format!(
                "sign-in link of provider '{provider}' (on users {l} and {r}) is now on user {target}"
            ),
            resolution: LINK_CONFLICT,
        });
    }
    Ok(())
}

/// Pure: the id each merged row gets. Remote id when the remote has the row;
/// else the local id if nobody took it; else `None` (the DB assigns one).
fn assign_ids(
    merged: &BTreeMap<String, (Entity, Side)>,
    local: &BTreeMap<String, Entity>,
    remote: &BTreeMap<String, Entity>,
) -> BTreeMap<String, Option<i64>> {
    let mut out = BTreeMap::new();
    let mut used = HashSet::new();
    for key in merged.keys() {
        if let Some(id) = remote.get(key).and_then(|e| e.id) {
            used.insert(id);
            out.insert(key.clone(), Some(id));
        }
    }
    for key in merged.keys() {
        if out.contains_key(key) {
            continue;
        }
        let id = local
            .get(key)
            .and_then(|e| e.id)
            .filter(|id| used.insert(*id));
        out.insert(key.clone(), id);
    }
    out
}

fn insert_row(
    conn: &Connection,
    table: &str,
    row: &Row,
    extra: &[(&str, Value)],
) -> Result<i64, ConfigDbError> {
    let mut cols: Vec<&str> = Vec::new();
    let mut vals: Vec<Value> = Vec::new();
    for (c, v) in row
        .iter()
        .map(|(c, v)| (c.as_str(), v.clone()))
        .chain(extra.iter().map(|(c, v)| (*c, v.clone())))
    {
        if !is_safe_sql_ident(c) {
            return Err(ConfigDbError::Other(format!("unsafe column {c}")));
        }
        cols.push(c);
        vals.push(v);
    }
    let marks: Vec<String> = (1..=cols.len()).map(|i| format!("?{i}")).collect();
    conn.execute(
        &format!(
            "INSERT INTO main.{table} ({}) VALUES ({})",
            cols.join(", "),
            marks.join(", ")
        ),
        rusqlite::params_from_iter(vals),
    )?;
    Ok(conn.last_insert_rowid())
}

/// The id each merged row gets, by table then by logical key.
type IdPlan = BTreeMap<&'static str, BTreeMap<String, Option<i64>>>;

fn plan_ids(merged: &Merged, local: &Snapshot, remote: &Snapshot) -> IdPlan {
    let empty = BTreeMap::new();
    SPECS
        .iter()
        .map(|spec| {
            let ids = assign_ids(
                &merged[spec.table],
                local.get(spec.table).unwrap_or(&empty),
                remote.get(spec.table).unwrap_or(&empty),
            );
            (spec.table, ids)
        })
        .collect()
}

/// Replace the local IAM tables with `merged`. Runs inside the caller's
/// transaction. Returns the new uid → id map per parent table.
fn write_merged(
    conn: &Connection,
    merged: &Merged,
    plan: &IdPlan,
) -> Result<HashMap<Parent, HashMap<String, i64>>, ConfigDbError> {
    for spec in SPECS.iter().rev() {
        if let Some((ctable, _)) = spec.children {
            conn.execute(&format!("DELETE FROM main.{ctable}"), [])?;
        }
        conn.execute(&format!("DELETE FROM main.{}", spec.table), [])?;
    }
    let mut ids: HashMap<Parent, HashMap<String, i64>> = HashMap::new();
    for spec in SPECS {
        let rows = &merged[spec.table];
        let chosen = &plan[spec.table];
        // Explicit ids first, so a DB-assigned id never takes one still needed.
        let mut order: Vec<(&String, &Entity)> = rows.iter().map(|(k, (e, _))| (k, e)).collect();
        order.sort_by_key(|(k, _)| chosen[*k].is_none());
        let has_mtime = MTIME_TABLES.iter().any(|(t, _)| *t == spec.table);
        let mut written: Vec<(i64, i64)> = Vec::new();
        for (key, e) in order {
            let mut row = e.row.clone();
            for (col, parent) in spec.fks {
                let Some(v) = row.get_mut(*col) else { continue };
                let Value::Text(uid) = &*v else { continue };
                let Some(id) = ids.get(parent).and_then(|m| m.get(uid)).copied() else {
                    return Err(ConfigDbError::MergeRefused {
                        row: format!("{} {key} -> {} {uid}", spec.table, parent.table()),
                    });
                };
                *v = Value::Integer(id);
            }
            let mut extra: Vec<(&str, Value)> = Vec::new();
            if spec.has_id {
                extra.push(("id", chosen[key].map(Value::Integer).unwrap_or(Value::Null)));
            }
            if has_mtime {
                extra.push(("sync_mtime", Value::Integer(e.mtime)));
            }
            let id = insert_row(conn, spec.table, &row, &extra)?;
            if let Some((ctable, fk)) = spec.children {
                for child in &e.children {
                    insert_row(conn, ctable, child, &[(fk, Value::Integer(id))])?;
                }
            }
            if let Some(parent) = spec.parent {
                ids.entry(parent).or_default().insert(key.clone(), id);
            }
            if has_mtime {
                written.push((id, e.mtime));
            }
        }
        // The insert and child-row triggers stamp "now"; restore the merged mtime.
        for (id, mtime) in written {
            conn.execute(
                &format!(
                    "UPDATE main.{} SET sync_mtime = ?1 WHERE id = ?2",
                    spec.table
                ),
                rusqlite::params![mtime, id],
            )?;
        }
    }
    Ok(ids)
}

/// True when writing `merged` with `plan` would leave `local` as it is
/// (content, ids and mtimes).
fn unchanged(merged: &Merged, plan: &IdPlan, local: &Snapshot) -> bool {
    SPECS.iter().all(|spec| {
        let m = &merged[spec.table];
        let l = local.get(spec.table);
        m.len() == l.map(|t| t.len()).unwrap_or(0)
            && m.iter().all(|(k, (e, _))| {
                l.and_then(|t| t.get(k))
                    .is_some_and(|le| le == e && plan[spec.table][k] == le.id)
            })
    })
}

/// Run `f` inside `BEGIN IMMEDIATE` and commit. On any error, `f`'s or the
/// COMMIT's, the transaction is rolled back: a COMMIT can fail (a deferred
/// constraint, I/O, a full disk), and a transaction left open would swallow
/// every later write on this connection until the process dies.
pub(crate) fn immediate_tx<T>(
    conn: &Connection,
    f: impl FnOnce(&Connection) -> Result<T, ConfigDbError>,
) -> Result<T, ConfigDbError> {
    conn.execute_batch("BEGIN IMMEDIATE;")?;
    let result = f(conn).and_then(|v| {
        conn.execute_batch("COMMIT;")?;
        Ok(v)
    });
    // After a failed COMMIT, SQLite may keep the transaction open.
    if result.is_err() && !conn.is_autocommit() {
        let _ = conn.execute_batch("ROLLBACK;");
    }
    result
}

impl ConfigDb {
    /// Three-way merge of the IAM tables of the peer DB at `remote_path` into
    /// this DB, against the last synced DB at `base_path` (see the module doc).
    /// Node-local tables (jobs, leases, outbox, cursors, parity) are never
    /// read or written (B3): their rows live in the jobs DB, and a copy from
    /// an older peer that still carries them is ignored. `session_revocations` merges as a monotonic MAX-upsert.
    /// `floor`: the last generation this node confirmed (`rollback_limit`; `0`: none).
    pub fn merge_iam_from(
        &self,
        remote_path: &Path,
        base_path: Option<&Path>,
        passphrase: &str,
        floor: i64,
    ) -> Result<MergeReport, ConfigDbError> {
        self.attach("remote", remote_path, passphrase)?;
        let result = (|| -> Result<MergeReport, ConfigDbError> {
            let remote_version: i32 =
                self.conn
                    .query_row("PRAGMA remote.user_version", [], |r| r.get(0))?;
            // The sync refuses a copy at another version before the merge: its
            // snapshot would miss columns (e.g. `rule_uid`).
            if remote_version != SCHEMA_VERSION {
                return Err(ConfigDbError::Other(format!(
                    "peer config DB schema v{remote_version} != local v{SCHEMA_VERSION}; \
                     a copy at another version is never merged"
                )));
            }
            // A peer copy with a provider name outside the rule is never merged.
            if let Some(why) = self.provider_name_refusal_in("remote")? {
                return Err(ConfigDbError::Refused(format!("peer {why}")));
            }
            let remote = read_snapshot(&self.conn, "remote")?;
            let remote_gen = read_generation(&self.conn, "remote")?;
            let remote_iam_mode = read_iam_mode(&self.conn, "remote")?;
            let local_iam_mode = read_iam_mode(&self.conn, "main")?;
            // A base or copy without a generation cannot order the copies: merge
            // as a union with no deletes.
            let base_read = base_path
                .and_then(|p| self.read_base(p, passphrase))
                .filter(|(_, base_gen)| usable_base(remote_gen, *base_gen));
            let (limit, what) = rollback_limit(base_read.as_ref().map(|(_, g)| *g), floor);
            let live_gen = read_generation(&self.conn, "main")?;
            let live_older_than_base = base_read
                .as_ref()
                .is_some_and(|(_, base_gen)| live_is_older(live_gen, *base_gen));
            if copy_order(remote_gen, limit) == CopyOrder::RolledBack {
                return Err(ConfigDbError::RollbackRefused {
                    detail: format!(
                        "peer config DB is sync generation {remote_gen}, older than \
                         {what} ({limit}) (a copy put back into the sync bucket?)"
                    ),
                });
            }
            let base = base_read.map(|(b, _)| b);

            immediate_tx(&self.conn, |_| {
                // This node has now merged `remote_gen`: its next upload
                // must outrank it.
                self.conn.execute(
                    "UPDATE main.sync_state SET sync_generation = MAX(sync_generation, ?1) \
                     WHERE id = 1",
                    [remote_gen],
                )?;
                let local = read_snapshot(&self.conn, "main")?;
                let mut out = match base.as_ref() {
                    Some(b) if live_older_than_base => rebase_snapshots(b, &local, &remote)?,
                    b => merge_snapshots(b, &local, &remote)?,
                };
                let mut report = MergeReport {
                    conflicts: std::mem::take(&mut out.conflicts),
                    remote_generation: remote_gen,
                    base_used: base.is_some(),
                    live_older_than_base,
                    local_iam_mode,
                    remote_iam_mode,
                    ..Default::default()
                };
                let plan = out.plan_ids();
                if !unchanged(&out.merged, &plan, &local) {
                    // Only a pair that is live now and not moved by the split keeps its token.
                    ConfigDb::drop_orphan_bindings(&self.conn)?;
                    ConfigDb::drop_bindings_of(&self.conn, &out.moved)?;
                    let ids = write_merged(&self.conn, &out.merged, &plan)?;
                    report.changed = true;
                    report.stale_user_ids = out.stale_user_ids(ids.get(&Parent::Users));
                }
                // The old file's references name people of an older state: none survives a rebase.
                if out.rebased {
                    ConfigDb::replace_every_token(&self.conn)?;
                }
                self.conn.execute(
                    "INSERT INTO main.session_revocations (identity, revoked_since)
                       SELECT identity, revoked_since FROM remote.session_revocations
                     WHERE true
                     ON CONFLICT(identity) DO UPDATE SET
                       revoked_since = MAX(revoked_since, excluded.revoked_since)",
                    [],
                )?;
                Ok(report)
            })
        })();
        let _ = self.conn.execute_batch("DETACH DATABASE remote;");
        result
    }

    fn attach(&self, schema: &str, path: &Path, passphrase: &str) -> Result<(), ConfigDbError> {
        let attach_path = path.to_string_lossy().replace('\'', "''");
        self.conn.execute_batch(&format!(
            "ATTACH DATABASE '{attach_path}' AS {schema} KEY '{}';",
            passphrase.replace('\'', "''")
        ))?;
        // A wrong key surfaces here, not mid-merge.
        if let Err(e) = self.conn.query_row(
            &format!("SELECT count(*) FROM {schema}.sqlite_master"),
            [],
            |r| r.get::<_, i32>(0),
        ) {
            let _ = self
                .conn
                .execute_batch(&format!("DETACH DATABASE {schema};"));
            return Err(e.into());
        }
        Ok(())
    }

    /// Take the `sync_generation` for the next upload: one above every copy
    /// this DB merged or uploaded, and above the merge base at `base_path`
    /// (a live DB put back from a backup can hold a lower number than the
    /// copy the bucket holds). Call it right before reading the DB for the
    /// upload, under the DB lock.
    pub fn next_sync_generation(
        &self,
        base_path: Option<&Path>,
        passphrase: &str,
    ) -> Result<i64, ConfigDbError> {
        let base_gen = match base_path.filter(|p| p.exists()) {
            Some(p) => match self.attach("genbase", p, passphrase) {
                Ok(()) => {
                    let g = read_generation(&self.conn, "genbase");
                    let _ = self.conn.execute_batch("DETACH DATABASE genbase;");
                    g.unwrap_or(0)
                }
                // An unreadable base costs only the floor.
                Err(_) => 0,
            },
            None => 0,
        };
        self.conn.execute(
            "UPDATE sync_state SET sync_generation = MAX(sync_generation, ?1) + 1 WHERE id = 1",
            [base_gen],
        )?;
        read_generation(&self.conn, "main")
    }

    /// THE check of a live file put back from an older copy: when the base at
    /// `base_path` is newer, rebase onto it at once (the base is the peer copy), so
    /// the live generation is the base's before any write or upload takes the next one.
    pub fn rebase_if_older_than_base(
        &self,
        base_path: &Path,
        passphrase: &str,
    ) -> Result<Option<MergeReport>, ConfigDbError> {
        let Some((_, base_gen)) = self.read_base(base_path, passphrase) else {
            return Ok(None);
        };
        let live_gen = read_generation(&self.conn, "main")?;
        if base_gen <= 0 || !live_is_older(live_gen, base_gen) {
            return Ok(None);
        }
        self.merge_iam_from(base_path, Some(base_path), passphrase, 0)
            .map(Some)
    }

    /// The `sync_generation` of this DB (`0` before its first upload).
    pub fn sync_generation(&self) -> Result<i64, ConfigDbError> {
        read_generation(&self.conn, "main")
    }

    /// Record this node's IAM mode in the live file, so its uploads carry it.
    /// Returns whether the recorded mode changed.
    pub fn record_iam_mode(&self, mode: IamMode) -> Result<bool, ConfigDbError> {
        let changed = self.conn.execute(
            "UPDATE main.sync_state SET iam_mode = ?1 \
             WHERE id = 1 AND iam_mode IS NOT ?1",
            [iam_mode_text(mode)],
        )?;
        Ok(changed > 0)
    }

    /// The IAM mode recorded in the live file ([`Self::record_iam_mode`]).
    pub fn recorded_iam_mode(&self) -> Result<Option<IamMode>, ConfigDbError> {
        read_iam_mode(&self.conn, "main")
    }

    /// The `sync_generation` of the merge base at `path`; `None`: no usable base.
    pub fn base_generation(&self, path: &Path, passphrase: &str) -> Option<i64> {
        self.read_base(path, passphrase)
            .map(|(_, generation)| generation)
    }

    /// The merge base and its `sync_generation`, or `None` when it is
    /// missing or unusable (the merge is then a union). Opening it first
    /// migrates a base left by an older binary to the current schema.
    fn read_base(&self, path: &Path, passphrase: &str) -> Option<(Snapshot, i64)> {
        if !path.exists() {
            return None;
        }
        if let Err(e) = ConfigDb::open_or_create(path, passphrase) {
            warn!(
                "Config DB sync: merge base {} is unusable ({e}); the merge is a union",
                path.display()
            );
            return None;
        }
        if let Err(e) = self.attach("syncbase", path, passphrase) {
            warn!("Config DB sync: cannot attach merge base: {e}; the merge is a union");
            return None;
        }
        let snap = read_snapshot(&self.conn, "syncbase")
            .and_then(|s| Ok((s, read_generation(&self.conn, "syncbase")?)));
        let _ = self.conn.execute_batch("DETACH DATABASE syncbase;");
        match snap {
            Ok(s) => Some(s),
            Err(e) => {
                warn!("Config DB sync: cannot read merge base: {e}; the merge is a union");
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::admin::row_version::CheckedDelete;
    use crate::api::admin::row_version::CheckedRow;
    use crate::iam::Permission;
    use std::path::PathBuf;

    const PASS: &str = "shared-key";

    #[test]
    fn ext_name_passes_the_iam_name_rule_for_any_display_name() {
        let uid = "e-0123456789abcdef0123456789abcdef";
        let tag = &ext_name("x", None, uid)[1..];
        for (display, head) in [
            ("a b c", "a-b-c"),
            ("<b>x</b>", "b-x-b"),
            ("  Jane   Doe ", "Jane-Doe"),
            ("jane.doe@example.com", "jane.doe@example.com"),
            ("$$", "user"),
            ("", "user"),
            ("日本", "user"),
            ("..", "user"),
            (".", "user"),
            (". . .", "user"),
            ("...", "user"),
            ("a.", "a."),
            ("_@+", "user"),
        ] {
            let name = ext_name(display, None, uid);
            assert_eq!(name, format!("{head}{tag}"), "display {display:?}");
            assert_eq!(
                crate::api::admin::users::user_name_error(&name),
                None,
                "{name}"
            );
        }
        let long = ext_name(&"ab ".repeat(40), None, uid);
        assert_eq!(
            crate::api::admin::users::user_name_error(&long),
            None,
            "{long}"
        );
        assert!(long.ends_with(tag));
    }

    /// Accented Latin letters fold to ASCII; a display name with none left falls back to the email local part.
    #[test]
    fn ext_name_folds_accents_and_falls_back_to_the_email() {
        let uid = "e-0123456789abcdef0123456789abcdef";
        let tag = &ext_name("x", None, uid)[1..];
        for (display, email, head) in [
            ("Élodie Dupont", None, "Elodie-Dupont"),
            ("E\u{301}lodie", None, "Elodie"),
            ("Łukasz Żółć", None, "Lukasz-Zolc"),
            ("Straße Æsir", None, "Strasse-AEsir"),
            ("日本 太郎", Some("taro.yamada@example.jp"), "taro.yamada"),
            ("日本", Some("José@example.com"), "Jose"),
            ("日本", Some("日本@example.jp"), "user"),
            ("日本", None, "user"),
            ("..", Some("dots@example.com"), "dots"),
            ("日本", Some("..@example.com"), "user"),
            ("Ana", Some("other@example.com"), "Ana"),
        ] {
            let name = ext_name(display, email, uid);
            assert_eq!(
                name,
                format!("{head}{tag}"),
                "display {display:?} email {email:?}"
            );
            assert_eq!(
                crate::api::admin::users::user_name_error(&name),
                None,
                "{name}"
            );
        }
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

    /// base/local/remote files that start as copies of one seeded DB.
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
            // A usable base: every copy of the trio has a sync generation.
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

    fn user_id(db: &ConfigDb, name: &str) -> i64 {
        db.load_users()
            .unwrap()
            .into_iter()
            .find(|u| u.name == name)
            .unwrap_or_else(|| panic!("user {name} missing"))
            .id
    }

    fn names(db: &ConfigDb) -> Vec<String> {
        let mut n: Vec<String> = db
            .load_users()
            .unwrap()
            .into_iter()
            .map(|u| u.name)
            .collect();
        n.sort();
        n
    }

    fn seed_three(db: &ConfigDb) {
        db.create_user("u1", "AKU1000000001", "s1", true, &[perm("a/*")])
            .unwrap();
        db.create_user("u2", "AKU2000000001", "s2", true, &[perm("b/*")])
            .unwrap();
        db.create_user("u3", "AKU3000000001", "s3", true, &[])
            .unwrap();
    }

    fn tick() {
        // sync_mtime has millisecond resolution.
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    /// A peer copy that holds a provider name outside the rule (an older
    /// release wrote it) is refused, and the local DB does not change.
    #[test]
    fn a_peer_provider_name_outside_the_rule_is_not_merged() {
        let t = trio(seed_three);
        {
            let remote = open(&t.remote);
            remote
                .conn
                .execute(
                    "INSERT INTO auth_providers (name, provider_type) VALUES ('corp okta', 'oidc')",
                    [],
                )
                .unwrap();
        }
        let local = open(&t.local);
        let err = local
            .merge_iam_from(&t.remote, Some(&t.base), PASS, 0)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("authentication provider \"corp okta\"")
                && err.contains("The authentication provider name \"corp okta\" can contain only"),
            "{err}"
        );
        assert!(local.load_auth_providers().unwrap().is_empty());
        assert_eq!(names(&local), vec!["u1", "u2", "u3"]);
    }

    #[test]
    fn a_delete_on_either_side_is_kept() {
        let t = trio(seed_three);
        let local = open(&t.local);
        local
            .delete_user(&CheckedDelete::for_tests(user_id(&local, "u1")))
            .unwrap();
        {
            let remote = open(&t.remote);
            remote
                .delete_user(&CheckedDelete::for_tests(user_id(&remote, "u2")))
                .unwrap();
        }
        let report = local
            .merge_iam_from(&t.remote, Some(&t.base), PASS, 0)
            .unwrap();
        assert_eq!(names(&local), vec!["u3"]);
        assert!(report.conflicts.is_empty(), "{:?}", report.conflicts);
        assert!(report.base_used);
    }

    #[test]
    fn edits_to_different_rows_on_both_sides_all_survive() {
        let t = trio(seed_three);
        let local = open(&t.local);
        local
            .create_user("l-new", "AKLNEW0000001", "s", true, &[])
            .unwrap();
        local
            .update_user(
                &CheckedRow::for_tests(user_id(&local, "u1")),
                None,
                Some(false),
                None,
            )
            .unwrap();
        {
            let remote = open(&t.remote);
            remote
                .create_user("r-new", "AKRNEW0000001", "s", true, &[])
                .unwrap();
            remote
                .update_user(
                    &CheckedRow::for_tests(user_id(&remote, "u2")),
                    None,
                    None,
                    Some(&[perm("z/*")]),
                )
                .unwrap();
        }
        let report = local
            .merge_iam_from(&t.remote, Some(&t.base), PASS, 0)
            .unwrap();
        assert!(report.conflicts.is_empty(), "{:?}", report.conflicts);
        assert_eq!(names(&local), vec!["l-new", "r-new", "u1", "u2", "u3"]);
        let users = local.load_users().unwrap();
        let u1 = users.iter().find(|u| u.name == "u1").unwrap();
        assert!(!u1.enabled, "the local edit survives");
        let u2 = users.iter().find(|u| u.name == "u2").unwrap();
        assert_eq!(u2.permissions.len(), 1);
        assert_eq!(
            u2.permissions[0].resources,
            vec!["z/*"],
            "the remote edit lands"
        );
    }

    #[test]
    fn same_row_changed_on_both_sides_goes_to_the_newer_write() {
        for remote_last in [true, false] {
            let t = trio(seed_three);
            let local = open(&t.local);
            let remote = open(&t.remote);
            let edit_local = || {
                local
                    .update_user(
                        &CheckedRow::for_tests(user_id(&local, "u1")),
                        None,
                        None,
                        Some(&[perm("local/*")]),
                    )
                    .unwrap();
            };
            let edit_remote = || {
                remote
                    .update_user(
                        &CheckedRow::for_tests(user_id(&remote, "u1")),
                        None,
                        None,
                        Some(&[perm("remote/*")]),
                    )
                    .unwrap();
            };
            if remote_last {
                edit_local();
                tick();
                edit_remote();
            } else {
                edit_remote();
                tick();
                edit_local();
            }
            drop(remote);
            let report = local
                .merge_iam_from(&t.remote, Some(&t.base), PASS, 0)
                .unwrap();
            let want = if remote_last { "remote/*" } else { "local/*" };
            let u1 = local.get_user_by_id(user_id(&local, "u1")).unwrap();
            assert_eq!(u1.permissions[0].resources, vec![want]);
            assert_eq!(
                report.conflicts,
                vec![MergeConflict {
                    table: "users",
                    target: "u1".into(),
                    resolution: if remote_last { "remote" } else { "local" },
                }]
            );
        }
    }

    #[test]
    fn colliding_ids_are_remapped_and_external_identities_follow_the_name() {
        let t = trio(|db| {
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
            db.create_group("eng", "", &[]).unwrap();
        });
        let local = open(&t.local);
        let provider = local.get_auth_provider_by_name("okta").unwrap().unwrap().id;
        let group = local.load_groups().unwrap()[0].id;
        let alice = local
            .create_external_user("alice", "AKALICE000001", "s")
            .unwrap();
        local
            .create_external_identity(alice.id, provider, "sub-alice", None, None, None, true)
            .unwrap();
        local.add_user_to_group(group, alice.id).unwrap();
        let bob_id;
        {
            let remote = open(&t.remote);
            let bob = remote
                .create_external_user("bob", "AKBOB00000001", "s")
                .unwrap();
            remote
                .create_external_identity(bob.id, provider, "sub-bob", None, None, None, true)
                .unwrap();
            bob_id = bob.id;
        }
        assert_eq!(alice.id, bob_id, "the test needs both nodes to pick one id");

        let report = local
            .merge_iam_from(&t.remote, Some(&t.base), PASS, 0)
            .unwrap();
        assert_eq!(user_id(&local, "bob"), bob_id, "the remote keeps its id");
        let alice_now = user_id(&local, "alice");
        assert_ne!(alice_now, alice.id, "the local newcomer moves");
        assert_eq!(report.stale_user_ids, vec![alice.id]);

        let ext = local
            .find_link_for_tests(provider, "sub-alice")
            .unwrap()
            .unwrap();
        assert_eq!(ext.user_id, alice_now, "the identity follows alice");
        let ext = local
            .find_link_for_tests(provider, "sub-bob")
            .unwrap()
            .unwrap();
        assert_eq!(ext.user_id, bob_id);
        assert_eq!(local.get_group_members(group).unwrap(), vec![alice_now]);
    }

    #[test]
    fn group_membership_adds_on_both_sides_union() {
        let t = trio(|db| {
            seed_three(db);
            db.create_group("eng", "", &[]).unwrap();
        });
        let local = open(&t.local);
        let g = local.load_groups().unwrap()[0].id;
        local.add_user_to_group(g, user_id(&local, "u1")).unwrap();
        {
            let remote = open(&t.remote);
            remote.add_user_to_group(g, user_id(&remote, "u2")).unwrap();
        }
        local
            .merge_iam_from(&t.remote, Some(&t.base), PASS, 0)
            .unwrap();
        let mut members = local.get_group_members(g).unwrap();
        members.sort();
        assert_eq!(members, vec![user_id(&local, "u1"), user_id(&local, "u2")]);
    }

    #[test]
    fn without_a_base_the_merge_is_a_union() {
        let t = trio(seed_three);
        let local = open(&t.local);
        local
            .create_user("l-new", "AKLNEW0000001", "s", true, &[])
            .unwrap();
        {
            let remote = open(&t.remote);
            remote
                .delete_user(&CheckedDelete::for_tests(user_id(&remote, "u3")))
                .unwrap();
        }
        let report = local.merge_iam_from(&t.remote, None, PASS, 0).unwrap();
        assert!(!report.base_used);
        // The local create survives; the unsynced remote delete comes back.
        assert_eq!(names(&local), vec!["l-new", "u1", "u2", "u3"]);
        // An unreadable base behaves the same.
        std::fs::write(&t.base, b"not a database").unwrap();
        let report = local
            .merge_iam_from(&t.remote, Some(&t.base), PASS, 0)
            .unwrap();
        assert!(!report.base_used);
    }

    #[test]
    fn an_equal_merge_writes_nothing() {
        let t = trio(seed_three);
        let local = open(&t.local);
        let report = local
            .merge_iam_from(&t.remote, Some(&t.base), PASS, 0)
            .unwrap();
        assert!(!report.changed);
        assert!(report.stale_user_ids.is_empty());
    }

    /// `sync_mtime = 0` is a row from a copy without the column (an older
    /// schema, migrated with the default): its age is unknown, not "oldest",
    /// so a local edit does not win by default — the tie rule applies.
    #[test]
    fn a_zero_mtime_is_unknown_not_oldest() {
        let t = trio(seed_three);
        let local = open(&t.local);
        local
            .update_user(
                &CheckedRow::for_tests(user_id(&local, "u1")),
                None,
                None,
                Some(&[perm("local/*")]),
            )
            .unwrap();
        {
            let remote = open(&t.remote);
            remote
                .update_user(
                    &CheckedRow::for_tests(user_id(&remote, "u1")),
                    None,
                    None,
                    Some(&[perm("remote/*")]),
                )
                .unwrap();
            remote
                .conn
                .execute("UPDATE users SET sync_mtime = 0", [])
                .unwrap();
        }
        let report = local
            .merge_iam_from(&t.remote, Some(&t.base), PASS, 0)
            .unwrap();
        let u1 = local.get_user_by_id(user_id(&local, "u1")).unwrap();
        assert_eq!(u1.permissions[0].resources, vec!["remote/*"]);
        assert_eq!(report.conflicts[0].resolution, "remote");
        // The pure rule, both ways round.
        assert!(!local_mtime_is_newer(5, 0));
        assert!(!local_mtime_is_newer(0, 5));
        assert!(local_mtime_is_newer(6, 5));
    }

    /// A COMMIT that fails (here: a deferred foreign key) must not leave the
    /// transaction open, or every later write joins it and is never saved.
    #[test]
    fn a_failed_commit_rolls_back() {
        let db = ConfigDb::in_memory(PASS).unwrap();
        let r = immediate_tx(&db.conn, |c| {
            c.execute_batch(
                "PRAGMA defer_foreign_keys = ON;
                 INSERT INTO permissions (user_id, actions, resources)
                 VALUES (4242, '[]', '[]');",
            )?;
            Ok(())
        });
        assert!(r.is_err(), "the COMMIT must fail on the dangling row");
        assert!(db.conn.is_autocommit(), "the transaction is still open");
        let n: i64 = db
            .conn
            .query_row("SELECT count(*) FROM permissions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0);
    }

    /// Guard: a hand-written BEGIN in production code goes through
    /// `immediate_tx` (rusqlite's `Transaction` rolls back on drop by itself).
    #[test]
    fn hand_written_transactions_go_through_immediate_tx() {
        crate::source_scan::subject::require_defined(
            "hand_written_transactions_go_through_immediate_tx",
            &["immediate_tx"],
        );
        use crate::source_scan::{prod_sources, prod_text};
        let hits: Vec<String> = prod_sources("src")
            .into_iter()
            .filter_map(|(rel, full)| {
                // Production code only: tests may hold locks on purpose.
                let text = prod_text(&full);
                let n = text.matches(concat!("\"BEGIN", " ")).count()
                    + text.matches(concat!("\"BEGIN", ";")).count();
                (n > 0).then(|| format!("{rel}: {n}"))
            })
            .collect();
        assert_eq!(
            hits,
            ["src/config_db/iam_merge.rs: 1"],
            "a BEGIN outside immediate_tx"
        );
    }

    #[test]
    fn mtime_moves_on_row_and_permission_changes() {
        let db = ConfigDb::in_memory(PASS).unwrap();
        let u = db
            .create_user("u", "AKU0000000001", "s", true, &[])
            .unwrap();
        let mtime = |db: &ConfigDb| -> i64 {
            db.conn
                .query_row("SELECT sync_mtime FROM users WHERE id = ?1", [u.id], |r| {
                    r.get(0)
                })
                .unwrap()
        };
        let t0 = mtime(&db);
        assert!(t0 > 1_600_000_000_000, "stamped on insert: {t0}");
        tick();
        db.update_user(
            &CheckedRow::for_tests(u.id),
            None,
            None,
            Some(&[perm("x/*")]),
        )
        .unwrap();
        let t1 = mtime(&db);
        assert!(t1 > t0, "a permission change stamps the owner");
        tick();
        db.update_user(&CheckedRow::for_tests(u.id), None, Some(false), None)
            .unwrap();
        assert!(mtime(&db) > t1, "a row update stamps it");
    }

    use super::super::auth_providers::{CreateMappingRuleRequest, UpdateMappingRuleRequest};

    fn provider_row(issuer: &str, secret: Option<&str>) -> Entity {
        let text = |s: &str| Value::Text(s.to_string());
        Entity {
            id: Some(1),
            mtime: 1,
            row: [
                ("provider_type".to_string(), text("oidc")),
                ("issuer_url".to_string(), text(issuer)),
                (
                    "client_secret".to_string(),
                    secret.map_or(Value::Null, text),
                ),
            ]
            .into_iter()
            .collect(),
            children: Vec::new(),
        }
    }

    #[test]
    fn a_merged_provider_secret_never_follows_a_new_destination() {
        let base = provider_row("https://a.example", Some("s0"));
        // One node moved the issuer (its secret was cleared); the other
        // rotated the secret on the old issuer.
        let local = provider_row("https://b.example", None);
        let remote = provider_row("https://a.example", Some("s1"));
        let (mut merged, _) = merge_columns("auth_providers", &base, &local, &remote, Side::Remote);
        assert_eq!(
            merged.row["issuer_url"],
            Value::Text("https://b.example".into())
        );
        assert_eq!(merged.row["client_secret"], Value::Text("s1".into()));
        provider_secret_follows_destination(
            "auth_providers",
            &mut merged,
            [&base, &local, &remote],
        );
        assert_eq!(merged.row["client_secret"], Value::Null);
        // The control: the secret rotated on the node that kept the issuer.
        let local = provider_row("https://a.example", Some("s0"));
        let (mut merged, _) = merge_columns("auth_providers", &base, &local, &remote, Side::Remote);
        provider_secret_follows_destination(
            "auth_providers",
            &mut merged,
            [&base, &local, &remote],
        );
        assert_eq!(merged.row["client_secret"], Value::Text("s1".into()));
    }

    fn seed_rule(db: &ConfigDb) {
        let g = db.create_group("eng", "", &[]).unwrap();
        db.create_group_mapping_rule(&CreateMappingRuleRequest {
            provider_id: None,
            priority: 0,
            match_type: "email_domain".into(),
            match_field: "email".into(),
            match_value: "acme.example".into(),
            group_id: g.id,
        })
        .unwrap();
    }

    fn set_rule_value(db: &ConfigDb, value: &str) {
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
    }

    fn rule_values(db: &ConfigDb) -> Vec<String> {
        db.load_group_mapping_rules()
            .unwrap()
            .into_iter()
            .map(|r| r.match_value)
            .collect()
    }

    #[test]
    fn a_mapping_rule_edited_on_one_side_is_updated_not_duplicated() {
        let t = trio(seed_rule);
        let local = open(&t.local);
        set_rule_value(&local, "local.example");
        let report = local
            .merge_iam_from(&t.remote, Some(&t.base), PASS, 0)
            .unwrap();
        assert!(report.conflicts.is_empty(), "{:?}", report.conflicts);
        assert_eq!(rule_values(&local), vec!["local.example"]);
    }

    #[test]
    fn a_mapping_rule_edited_on_both_sides_converges_to_the_newer_edit() {
        let t = trio(seed_rule);
        let local = open(&t.local);
        set_rule_value(&local, "local.example");
        tick();
        {
            let remote = open(&t.remote);
            set_rule_value(&remote, "remote.example");
        }
        let report = local
            .merge_iam_from(&t.remote, Some(&t.base), PASS, 0)
            .unwrap();
        assert_eq!(
            rule_values(&local),
            vec!["remote.example"],
            "one rule, not both"
        );
        assert_eq!(report.conflicts.len(), 1);
        assert_eq!(report.conflicts[0].table, "group_mapping_rules");
        assert_eq!(report.conflicts[0].resolution, "remote");
    }

    #[test]
    fn rule_uid_is_stamped_on_insert_and_kept_on_update() {
        let db = ConfigDb::in_memory(PASS).unwrap();
        seed_rule(&db);
        let uid = |db: &ConfigDb| -> Option<String> {
            db.conn
                .query_row("SELECT rule_uid FROM group_mapping_rules", [], |r| r.get(0))
                .unwrap()
        };
        let before = uid(&db).expect("a new rule gets a uid");
        set_rule_value(&db, "other.example");
        assert_eq!(uid(&db).unwrap(), before, "an edit keeps the identity");
    }

    #[test]
    fn content_rule_uid_is_deterministic_and_content_sensitive() {
        let a = content_rule_uid(
            Some("okta"),
            0,
            "email_domain",
            "email",
            "acme.example",
            "eng",
        );
        assert_eq!(
            a,
            content_rule_uid(
                Some("okta"),
                0,
                "email_domain",
                "email",
                "acme.example",
                "eng"
            )
        );
        assert_ne!(
            a,
            content_rule_uid(None, 0, "email_domain", "email", "acme.example", "eng")
        );
        assert_ne!(
            a,
            content_rule_uid(
                Some("okta"),
                1,
                "email_domain",
                "email",
                "acme.example",
                "eng"
            )
        );
    }

    /// The node-local bindings ride an upload but no merge reads or writes them.
    #[test]
    fn specs_never_name_the_node_local_tables() {
        for spec in SPECS {
            assert_ne!(spec.table, "user_bindings");
            assert_ne!(spec.children.map(|(c, _)| c), Some("user_bindings"));
        }
    }

    #[test]
    fn merge_snapshots_is_pure_and_symmetric_for_disjoint_changes() {
        let t = trio(seed_three);
        let (base, local, remote) = (open(&t.base), open(&t.local), open(&t.remote));
        local
            .delete_user(&CheckedDelete::for_tests(user_id(&local, "u1")))
            .unwrap();
        remote
            .delete_user(&CheckedDelete::for_tests(user_id(&remote, "u2")))
            .unwrap();
        let b = read_snapshot(&base.conn, "main").unwrap();
        let l = read_snapshot(&local.conn, "main").unwrap();
        let r = read_snapshot(&remote.conn, "main").unwrap();
        let o1 = merge_snapshots(Some(&b), &l, &r).unwrap();
        let o2 = merge_snapshots(Some(&b), &r, &l).unwrap();
        let (m1, c1, m2, c2) = (o1.merged, o1.conflicts, o2.merged, o2.conflicts);
        let keys = |m: &Merged| {
            m["users"]
                .values()
                .map(|(e, _)| text(e.row.get("name")))
                .collect::<Vec<_>>()
        };
        assert_eq!(keys(&m1), vec!["u3"]);
        assert_eq!(keys(&m1), keys(&m2));
        assert!(c1.is_empty() && c2.is_empty());
    }

    fn set_gen(p: &Path, gen: i64) {
        open(p)
            .conn
            .execute("UPDATE sync_state SET sync_generation = ?1", [gen])
            .unwrap();
    }

    /// B's clock runs 6 min behind A's. B re-enables
    /// u1 after A disabled it (real time) and creates u4, then uploads a copy
    /// that descends from A's. A must merge it: the order of copies comes
    /// from the upload generation, not from node clocks.
    #[test]
    fn a_peer_with_a_slow_clock_is_not_a_rollback() {
        let t = trio(seed_three);
        for p in [&t.base, &t.local] {
            open(p)
                .conn
                .execute("UPDATE users SET enabled = 0 WHERE name = 'u1'", [])
                .unwrap();
            set_gen(p, 5);
        }
        tick();
        {
            let remote = open(&t.remote);
            remote
                .conn
                .execute(
                    "UPDATE users SET enabled = 1, sync_mtime = sync_mtime - 6*60*1000 \
                     WHERE name = 'u1'",
                    [],
                )
                .unwrap();
            remote
                .create_user("u4", "AKU4000000001", "s4", true, &[])
                .unwrap();
        }
        set_gen(&t.remote, 6);
        let local = open(&t.local);
        local
            .merge_iam_from(&t.remote, Some(&t.base), PASS, 0)
            .expect("a descendant copy is merged whatever its clock");
        assert_eq!(names(&local), vec!["u1", "u2", "u3", "u4"]);
        assert!(local.get_user_by_id(user_id(&local, "u1")).unwrap().enabled);
        assert_eq!(local.sync_generation().unwrap(), 6, "merged gen is kept");
    }

    /// A copy with a LOWER generation than the base is a copy put back from
    /// the past, even when its rows look newer.
    #[test]
    fn a_copy_with_an_older_generation_is_refused() {
        let t = trio(seed_three);
        set_gen(&t.base, 9);
        set_gen(&t.local, 9);
        open(&t.remote)
            .create_user("u4", "AKU4000000001", "s4", true, &[])
            .unwrap();
        set_gen(&t.remote, 4);
        let local = open(&t.local);
        let err = local
            .merge_iam_from(&t.remote, Some(&t.base), PASS, 0)
            .expect_err("an older generation is a rollback");
        assert!(err.to_string().contains("generation 4"), "{err}");
        assert_eq!(names(&local), vec!["u1", "u2", "u3"]);
    }

    /// The floor needs no file next to the DB: with no base and local generation 0,
    /// a copy below it is refused and one at it is merged.
    #[test]
    fn the_floor_refuses_an_old_copy_when_base_and_local_generation_are_gone() {
        let t = trio(seed_three);
        set_gen(&t.local, 0);
        open(&t.remote)
            .create_user("u4", "AKU4000000001", "s4", true, &[])
            .unwrap();
        set_gen(&t.remote, 4);
        let local = open(&t.local);
        let err = local
            .merge_iam_from(&t.remote, None, PASS, 7)
            .expect_err("4 is below the floor 7");
        assert!(err.to_string().contains("accepted or uploaded"), "{err}");
        assert_eq!(names(&local), vec!["u1", "u2", "u3"]);
        set_gen(&t.remote, 7);
        let report = local
            .merge_iam_from(&t.remote, None, PASS, 7)
            .expect("a copy at the floor is accepted");
        assert_eq!(report.remote_generation, 7);
        assert_eq!(names(&local), vec!["u1", "u2", "u3", "u4"]);
    }

    /// The floor also holds when a base exists.
    #[test]
    fn the_floor_applies_with_a_base_too() {
        let t = trio(seed_three);
        set_gen(&t.base, 2);
        set_gen(&t.local, 2);
        set_gen(&t.remote, 5);
        let local = open(&t.local);
        local
            .merge_iam_from(&t.remote, Some(&t.base), PASS, 9)
            .expect_err("5 is above the base but below the floor 9");
    }

    #[test]
    fn the_rollback_limit_takes_the_highest_confirmed_evidence() {
        assert_eq!(rollback_limit(Some(5), 0).0, 5);
        assert_eq!(rollback_limit(None, 7).0, 7, "no base: the floor");
        assert_eq!(rollback_limit(Some(5), 12).0, 12);
        assert_eq!(rollback_limit(Some(8), 3).0, 8);
        assert_eq!(rollback_limit(None, 0).0, 0, "a new node has no limit");
    }

    /// A base or a copy without a generation cannot order the copies: the
    /// merge is a union, so a delete on the other side never propagates.
    #[test]
    fn a_missing_generation_merges_as_a_union_with_no_deletes() {
        for (base_gen, remote_gen) in [(0, 3), (0, 0)] {
            let t = trio(seed_three);
            set_gen(&t.base, base_gen);
            set_gen(&t.local, base_gen);
            {
                let remote = open(&t.remote);
                remote
                    .delete_user(&CheckedDelete::for_tests(user_id(&remote, "u3")))
                    .unwrap();
            }
            set_gen(&t.remote, remote_gen);
            let local = open(&t.local);
            let report = local
                .merge_iam_from(&t.remote, Some(&t.base), PASS, 0)
                .unwrap_or_else(|e| panic!("gens ({base_gen}, {remote_gen}): {e}"));
            assert!(!report.base_used, "gens ({base_gen}, {remote_gen})");
            assert_eq!(
                names(&local),
                vec!["u1", "u2", "u3"],
                "gens ({base_gen}, {remote_gen}): u3 was deleted"
            );
        }
    }

    /// The next upload outranks the local DB, every merged copy and the base.
    #[test]
    fn the_next_generation_outranks_the_base() {
        let t = trio(seed_three);
        set_gen(&t.base, 7);
        let local = open(&t.local);
        assert_eq!(local.sync_generation().unwrap(), 1);
        assert_eq!(local.next_sync_generation(Some(&t.base), PASS).unwrap(), 8);
        assert_eq!(local.next_sync_generation(Some(&t.base), PASS).unwrap(), 9);
        // No base (first sync): one above the DB's own.
        assert_eq!(local.next_sync_generation(None, PASS).unwrap(), 10);
    }

    #[test]
    fn copy_order_truth_table() {
        assert_eq!(copy_order(5, 5), CopyOrder::Descendant);
        assert_eq!(copy_order(6, 5), CopyOrder::Descendant);
        assert_eq!(copy_order(4, 5), CopyOrder::RolledBack);
    }

    #[test]
    fn a_base_is_usable_only_with_two_generations() {
        assert!(usable_base(1, 1));
        assert!(!usable_base(0, 5));
        assert!(!usable_base(5, 0));
        assert!(!usable_base(0, 0));
    }
}

#[cfg(test)]
mod merge_identity_tests {
    use super::*;
    use crate::api::admin::row_version::CheckedDelete;
    use crate::api::admin::row_version::CheckedRow;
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
            // A usable base: every copy of the trio has a sync generation.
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

    fn user_id(db: &ConfigDb, name: &str) -> i64 {
        db.load_users()
            .unwrap()
            .into_iter()
            .find(|u| u.name == name)
            .unwrap_or_else(|| panic!("user {name} missing"))
            .id
    }

    fn names(db: &ConfigDb) -> Vec<String> {
        let mut n: Vec<String> = db
            .load_users()
            .unwrap()
            .into_iter()
            .map(|u| u.name)
            .collect();
        n.sort();
        n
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

    fn seed_okta(db: &ConfigDb) {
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
    }

    fn tick() {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    /// A key rotation (the old key leaked) on node A and a later permission
    /// edit of the same user on node B: row-level last-writer-wins keeps B's
    /// whole row, so the LEAKED key and secret come back and work again.
    #[test]
    fn a_key_rotation_survives_a_later_edit_on_the_peer() {
        let t = trio(|db| {
            db.create_user("u1", "AKLEAKED00001", "leaked", true, &[perm("a/*")])
                .unwrap();
        });
        let local = open(&t.local);
        local
            .update_user_with_keys(
                &CheckedRow::for_tests(user_id(&local, "u1")),
                None,
                None,
                None,
                Some(("AKROTATED0001", "fresh")),
            )
            .unwrap();
        tick();
        {
            let remote = open(&t.remote);
            remote
                .update_user(
                    &CheckedRow::for_tests(user_id(&remote, "u1")),
                    None,
                    None,
                    Some(&[perm("z/*")]),
                )
                .unwrap();
        }
        local
            .merge_iam_from(&t.remote, Some(&t.base), PASS, 0)
            .unwrap();
        let u1 = local
            .load_users()
            .unwrap()
            .into_iter()
            .find(|u| u.name == "u1")
            .unwrap();
        assert_eq!(
            u1.access_key_id, "AKROTATED0001",
            "the leaked key is back after the merge"
        );
        assert_eq!(u1.secret_access_key, "fresh");
        assert_eq!(
            u1.permissions[0].resources,
            vec!["z/*"],
            "the peer edit survives"
        );
    }

    /// A user rename on one node and a login (identity update) on the other:
    /// the identity row names the OLD user, which the merge deletes, so the
    /// retain drops the binding with no conflict entry. The next login makes
    /// a fresh user without the old groups and permissions.
    #[test]
    fn a_rename_keeps_a_concurrently_updated_identity() {
        let t = trio(|db| {
            seed_okta(db);
            let p = db.get_auth_provider_by_name("okta").unwrap().unwrap().id;
            let bob = db
                .create_external_user("bob", "AKBOB00000001", "s")
                .unwrap();
            db.create_external_identity(bob.id, p, "sub-b", None, None, None, true)
                .unwrap();
        });
        let local = open(&t.local);
        let p = local.get_auth_provider_by_name("okta").unwrap().unwrap().id;
        local
            .update_user(
                &CheckedRow::for_tests(user_id(&local, "bob")),
                Some("robert"),
                None,
                None,
            )
            .unwrap();
        tick();
        {
            let remote = open(&t.remote);
            let ext = remote.find_link_for_tests(p, "sub-b").unwrap().unwrap();
            remote
                .update_external_identity(ext.id, Some("bob@corp"), None, None, true)
                .unwrap();
        }
        let report = local
            .merge_iam_from(&t.remote, Some(&t.base), PASS, 0)
            .unwrap();
        let ext = local.find_link_for_tests(p, "sub-b").unwrap();
        assert!(
            ext.is_some_and(|e| e.user_id == user_id(&local, "robert")),
            "the identity binding is gone (conflicts reported: {:?})",
            report.conflicts
        );
    }

    /// Two nodes give one access key to two users (two rotations to one
    /// imported key): the key is unique, so one row must give it up. The newer
    /// row gets a stand-in key and stays enabled, never deleted: its name,
    /// permissions and memberships stay.
    #[test]
    fn a_duplicate_access_key_gives_the_newer_user_a_stand_in_key() {
        let t = trio(|db| {
            db.create_user("u1", "AKU1000000001", "s1", true, &[])
                .unwrap();
            // `created_at` has second resolution.
            std::thread::sleep(std::time::Duration::from_millis(1100));
            db.create_user("u2", "AKU2000000001", "s2", true, &[perm("a/*")])
                .unwrap();
        });
        let local = open(&t.local);
        local
            .update_user_with_keys(
                &CheckedRow::for_tests(user_id(&local, "u1")),
                None,
                None,
                None,
                Some(("AKSHARED00001", "x1")),
            )
            .unwrap();
        tick();
        {
            let remote = open(&t.remote);
            remote
                .update_user_with_keys(
                    &CheckedRow::for_tests(user_id(&remote, "u2")),
                    None,
                    None,
                    None,
                    Some(("AKSHARED00001", "x2")),
                )
                .unwrap();
        }
        let report = local
            .merge_iam_from(&t.remote, Some(&t.base), PASS, 0)
            .unwrap();
        assert_eq!(names(&local), vec!["u1", "u2"], "a user was deleted");
        let users = local.load_users().unwrap();
        let u1 = users.iter().find(|u| u.name == "u1").unwrap();
        let u2 = users.iter().find(|u| u.name == "u2").unwrap();
        assert!(u1.enabled && u1.access_key_id == "AKSHARED00001");
        assert!(u2.enabled, "the merge never writes enabled");
        assert!(crate::iam::keygen::is_stand_in_key(&u2.access_key_id));
        assert_eq!(u2.permissions[0].resources, vec!["a/*"]);
        assert!(
            report
                .conflicts
                .iter()
                .any(|c| c.target.contains("u1") && c.target.contains("u2")),
            "{:?}",
            report.conflicts
        );
        // Every node derives the same stand-in key.
        let stand_in = u2.access_key_id.clone();
        assert_eq!(stand_in, duplicate_key_stand_in("u2", "AKSHARED00001"));
    }

    /// The peer renames a user while this node adds it to a group and edits
    /// its permissions: the membership and the edit follow the new name.
    #[test]
    fn a_peer_rename_carries_local_child_rows_and_edits() {
        let t = trio(|db| {
            db.create_user("bob", "AKBOB00000001", "s", true, &[])
                .unwrap();
            db.create_group("eng", "", &[]).unwrap();
        });
        let local = open(&t.local);
        let g = local.load_groups().unwrap()[0].id;
        let bob = user_id(&local, "bob");
        local.add_user_to_group(g, bob).unwrap();
        local
            .update_user(
                &CheckedRow::for_tests(bob),
                None,
                None,
                Some(&[perm("x/*")]),
            )
            .unwrap();
        {
            let remote = open(&t.remote);
            remote
                .update_user(
                    &CheckedRow::for_tests(user_id(&remote, "bob")),
                    Some("robert"),
                    None,
                    None,
                )
                .unwrap();
        }
        let report = local
            .merge_iam_from(&t.remote, Some(&t.base), PASS, 0)
            .unwrap();
        assert!(report.conflicts.is_empty(), "{:?}", report.conflicts);
        assert_eq!(names(&local), vec!["robert"]);
        let robert = local.get_user_by_id(user_id(&local, "robert")).unwrap();
        assert_eq!(robert.permissions[0].resources, vec!["x/*"]);
        assert_eq!(local.get_group_members(g).unwrap(), vec![robert.id]);
        assert!(report.stale_user_ids.is_empty(), "the same user, same id");
    }

    /// Renamed differently on both sides: one user, the newer name, audited.
    #[test]
    fn two_renames_of_one_user_converge_on_the_newer() {
        let t = trio(|db| {
            db.create_user("bob", "AKBOB00000001", "s", true, &[])
                .unwrap();
        });
        let local = open(&t.local);
        local
            .update_user(
                &CheckedRow::for_tests(user_id(&local, "bob")),
                Some("bobby"),
                None,
                None,
            )
            .unwrap();
        tick();
        {
            let remote = open(&t.remote);
            remote
                .update_user(
                    &CheckedRow::for_tests(user_id(&remote, "bob")),
                    Some("robert"),
                    None,
                    None,
                )
                .unwrap();
        }
        let report = local
            .merge_iam_from(&t.remote, Some(&t.base), PASS, 0)
            .unwrap();
        assert_eq!(names(&local), vec!["robert"]);
        assert_eq!(report.conflicts.len(), 1, "{:?}", report.conflicts);
        assert_eq!(report.conflicts[0].resolution, "remote");
    }

    /// No merge base (the first sync after the upgrade, or a base that a
    /// failed write/rekey removed): local stands in as the base, so every
    /// local change that is not yet uploaded reads as "unchanged" and the
    /// remote side wins. A 412 reconcile then drops the local create and
    /// brings back the local delete, and the retry uploads that.
    #[test]
    fn without_a_base_local_unsynced_changes_survive() {
        let t = trio(|db| {
            db.create_user("u1", "AKU1000000001", "s1", true, &[])
                .unwrap();
            db.create_user("u2", "AKU2000000001", "s2", true, &[])
                .unwrap();
        });
        std::fs::remove_file(&t.base).unwrap();
        let local = open(&t.local);
        local
            .delete_user(&CheckedDelete::for_tests(user_id(&local, "u1")))
            .unwrap();
        local
            .create_user("l-new", "AKLNEW0000001", "s", true, &[])
            .unwrap();
        {
            let remote = open(&t.remote);
            remote
                .create_user("r-new", "AKRNEW0000001", "s", true, &[])
                .unwrap();
        }
        local
            .merge_iam_from(&t.remote, Some(&t.base), PASS, 0)
            .unwrap();
        assert!(
            names(&local).contains(&"l-new".to_string()),
            "the local create is lost: {:?}",
            names(&local)
        );
    }

    /// One identity logs in on two nodes between
    /// polls. That is not a conflict, and the newer login (with its claims)
    /// wins whichever side it is on.
    #[test]
    fn a_login_on_two_nodes_is_not_a_conflict() {
        let t = trio(|db| {
            seed_okta(db);
            let p = db.get_auth_provider_by_name("okta").unwrap().unwrap().id;
            let bob = db
                .create_external_user("bob", "AKBOB00000001", "s")
                .unwrap();
            db.create_external_identity(bob.id, p, "sub-b", None, None, None, true)
                .unwrap();
            db.conn
                .execute(
                    "UPDATE external_identities SET last_login = '2026-09-27 09:00:00'",
                    [],
                )
                .unwrap();
        });
        let login = |path: &Path, at: &str, claims: &str| {
            open(path)
                .conn
                .execute(
                    "UPDATE external_identities SET last_login = ?1, raw_claims = ?2",
                    [at, claims],
                )
                .unwrap();
        };
        let read = |db: &ConfigDb| -> (String, String) {
            db.conn
                .query_row(
                    "SELECT last_login, raw_claims FROM external_identities",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap()
        };
        for (local_at, remote_at, want) in [
            ("2026-09-27 10:00:00", "2026-09-27 10:05:00", "r"),
            ("2026-09-27 10:05:00", "2026-09-27 10:00:00", "l"),
        ] {
            let t2 = trio(|_| {});
            for (from, to) in [
                (&t.base, &t2.base),
                (&t.local, &t2.local),
                (&t.remote, &t2.remote),
            ] {
                std::fs::copy(from, to).unwrap();
            }
            login(&t2.local, local_at, r#"{"iat":"l"}"#);
            login(&t2.remote, remote_at, r#"{"iat":"r"}"#);
            let local = open(&t2.local);
            let report = local
                .merge_iam_from(&t2.remote, Some(&t2.base), PASS, 0)
                .unwrap();
            assert!(report.conflicts.is_empty(), "{:?}", report.conflicts);
            let (at, claims) = read(&local);
            assert_eq!(at, local_at.max(remote_at));
            assert_eq!(claims, format!(r#"{{"iat":"{want}"}}"#));
        }
    }
}

#[cfg(test)]
#[path = "iam_merge_held_tests.rs"]
mod held_tests;

#[cfg(test)]
#[path = "iam_merge_login_tests.rs"]
mod login_tests;

#[cfg(test)]
#[path = "iam_merge_login_unit_tests.rs"]
mod login_unit_tests;

#[cfg(test)]
#[path = "iam_merge_uid_tests.rs"]
mod uid_tests;

#[cfg(test)]
#[path = "ext_identity_tests.rs"]
mod ext_identity_tests;
