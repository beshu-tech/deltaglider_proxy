// SPDX-License-Identifier: BUSL-1.1

//! The rows that a sync merge kept aside (`iam_held_rows`, see the
//! `iam_merge` module): a version that another node wrote and that a delete
//! reached before this node saw it. An admin restores it or discards it.

use super::auth_providers::CreateMappingRuleRequest;
use super::iam_merge::HELD_TABLE;
use super::{ConfigDb, ConfigDbError};
use crate::api::admin::external_auth::validate_mapping_rule;
use crate::api::admin::users::group_name_error;
use crate::config_sections::IamMode;
use crate::iam::{validate_permissions, Permission};
use rusqlite::{params, OptionalExtension};
use serde::Serialize;
use serde_json::{Map, Value};

/// One kept-aside row as the admin API lists it (never a secret, never an IdP subject).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct HeldRow {
    /// The content address of the row (`<table>:<hash>`).
    pub key: String,
    /// `mapping_rule`, `membership`, `group`, `user`, `provider`, or `unreadable`
    /// for a row that this release cannot read.
    pub kind: &'static str,
    /// What the row is, for example "Sign-in mapping rule email domain example.com → group eng".
    pub label: String,
    /// Why a restore is refused now; `None` when it can be restored.
    pub blocked_by: Option<String>,
    /// When this node stored it (UTC, `YYYY-MM-DD HH:MM:SS`).
    pub held_at: String,
}

/// The kind of a held row, from its source table; the only tables a merge holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    MappingRule,
    Membership,
    Group,
    User,
    Provider,
}

impl Kind {
    /// `None` for a table that this release does not hold.
    fn of(table: &str) -> Option<Self> {
        Some(match table {
            "group_mapping_rules" => Self::MappingRule,
            "group_members" => Self::Membership,
            "groups" => Self::Group,
            "users" => Self::User,
            "auth_providers" => Self::Provider,
            _ => return None,
        })
    }

    fn slug(self) -> &'static str {
        match self {
            Self::MappingRule => "mapping_rule",
            Self::Membership => "membership",
            Self::Group => "group",
            Self::User => "user",
            Self::Provider => "provider",
        }
    }
}

/// Why a row that this release cannot read is never restored.
const UNREADABLE: &str =
    "This node cannot read this change, so it cannot restore it. Discard it, or upgrade this node.";

/// Why no row is restored in declarative IAM mode (the server refuses it with 403).
const DECLARATIVE: &str =
    "Restore is off in declarative IAM mode, because the YAML file holds the \
     IAM state. Add the item to the YAML file, then discard this change.";

/// The prefix of a request key that names a row by its rowid; no real key starts with it.
const UNREADABLE_KEY: &str = "unreadable:";

/// One row of the held table as stored, with the key that a request names it by.
struct StoredHeld {
    rowid: i64,
    /// The stored text key, or `unreadable:<rowid>:<hex of the key>`: unique per row.
    key: String,
    /// The key is UTF-8 text without the `unreadable:` prefix: only such a row can be restored.
    proper_key: bool,
    table: Option<String>,
    payload: Option<String>,
    held_at: Option<String>,
}

impl StoredHeld {
    fn held(&self) -> Held {
        Held::read(
            self.proper_key,
            self.table.as_deref(),
            self.payload.as_deref(),
        )
    }
}

/// A text column, or `None` when it is not UTF-8 text.
fn text(r: &rusqlite::Row<'_>, i: usize) -> rusqlite::Result<Option<String>> {
    Ok(r.get_ref(i)?.as_str().ok().map(str::to_string))
}

/// A held row as read: a payload of a known table, or one that this release cannot read.
enum Held {
    Known(Payload),
    Unreadable { table: String },
}

impl Held {
    /// Fail closed: a key that is not a proper text key, an unknown table or a payload that
    /// does not pass `Payload::parse` is `Unreadable`.
    fn read(proper_key: bool, table: Option<&str>, payload: Option<&str>) -> Self {
        let table = table.unwrap_or("");
        let parsed = Kind::of(table)
            .filter(|_| proper_key)
            .and_then(|kind| Payload::parse(kind, payload?));
        match parsed {
            Some(p) => Self::Known(p),
            None => Self::Unreadable {
                table: table.chars().take(64).collect(),
            },
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            Self::Known(p) => p.kind().slug(),
            Self::Unreadable { .. } => "unreadable",
        }
    }

    /// `names` gives the name of a parent uid (table, uid, the name the held row kept).
    fn label(&self, names: impl Fn(&str, &str, Option<&str>) -> String) -> String {
        match self {
            Self::Known(p) => p.label(names),
            Self::Unreadable { table } => {
                format!("A kept-aside change that this node cannot read (table {table:?})")
            }
        }
    }
}

/// A held payload, parsed and checked once (FKs as parent uids): the label and the
/// restore read only these values, so a value never defaults to a wider grant.
enum Payload {
    Rule {
        group: String,
        provider: Option<String>,
        priority: i64,
        match_type: String,
        match_field: String,
        match_value: String,
        kept: ParentNames,
    },
    Membership {
        group: String,
        user: String,
        kept: ParentNames,
    },
    Group {
        uid: String,
        name: String,
        description: String,
        permissions: Vec<Permission>,
    },
    User {
        name: String,
        access_key_id: String,
    },
    Provider {
        name: String,
        provider_type: String,
    },
}

/// The names of the parents that the merge wrote into a held child: (table, uid) → name.
type ParentNames = std::collections::HashMap<(String, String), String>;

/// `parents.<table>.<uid>` of a payload; a malformed entry is left out.
fn parent_names_of(v: &Value) -> ParentNames {
    let mut out = ParentNames::new();
    for (table, uids) in v
        .get("parents")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        for (uid, name) in uids.as_object().into_iter().flatten() {
            if let Some(name) = name.as_str() {
                out.insert((table.clone(), uid.clone()), name.to_string());
            }
        }
    }
    out
}

/// A text column; `None` when it is absent or not text.
fn text_of(row: &Map<String, Value>, col: &str) -> Option<String> {
    row.get(col)?.as_str().map(str::to_string)
}

/// A nullable text column: present, and null or text.
fn nullable_text_of(row: &Map<String, Value>, col: &str) -> Option<Option<String>> {
    match row.get(col)? {
        Value::Null => Some(None),
        Value::String(t) => Some(Some(t.clone())),
        _ => None,
    }
}

/// A JSON list of strings kept in a text column (`actions`, `resources`).
fn string_list_of(row: &Map<String, Value>, col: &str) -> Option<Vec<String>> {
    serde_json::from_str(row.get(col)?.as_str()?).ok()
}

/// The permission rows of a held group; `None` when one of them is malformed or invalid.
fn permissions_of(children: Option<&Value>) -> Option<Vec<Permission>> {
    let perms = children?
        .as_array()?
        .iter()
        .map(|c| {
            let c = c.as_object()?;
            let effect = text_of(c, "effect").filter(|e| e == "Allow" || e == "Deny")?;
            let conditions = match c.get("conditions_json") {
                None | Some(Value::Null) => None,
                Some(Value::String(t)) => Some(serde_json::from_str(t).ok()?),
                Some(_) => return None,
            };
            Some(Permission {
                id: 0,
                effect,
                actions: string_list_of(c, "actions")?,
                resources: string_list_of(c, "resources")?,
                conditions,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    // The admin API's rule: a restore never makes a group that a create would refuse.
    validate_permissions(&perms).ok()?;
    Some(perms)
}

impl Payload {
    /// `None` unless `row` is an object and every column that the label or a
    /// restore reads is present with its type (a group's permissions included).
    fn parse(kind: Kind, text: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(text).ok()?;
        let row = v.get("row")?.as_object()?;
        Some(match kind {
            Kind::MappingRule => {
                let (match_type, match_field, match_value) = (
                    text_of(row, "match_type")?,
                    text_of(row, "match_field")?,
                    text_of(row, "match_value")?,
                );
                // The admin API's rule check.
                validate_mapping_rule(&match_type, &match_field, &match_value).ok()?;
                Self::Rule {
                    group: text_of(row, "group_id")?,
                    provider: nullable_text_of(row, "provider_id")?,
                    priority: row.get("priority")?.as_i64()?,
                    match_type,
                    match_field,
                    match_value,
                    kept: parent_names_of(&v),
                }
            }
            Kind::Membership => Self::Membership {
                group: text_of(row, "group_id")?,
                user: text_of(row, "user_id")?,
                kept: parent_names_of(&v),
            },
            Kind::Group => Self::Group {
                uid: text_of(row, "uid").filter(|u| super::iam_merge::uid_is_valid(u))?,
                name: text_of(row, "name").filter(|n| group_name_error(n).is_none())?,
                description: nullable_text_of(row, "description")?.unwrap_or_default(),
                permissions: permissions_of(v.get("children"))?,
            },
            Kind::User => Self::User {
                name: text_of(row, "name")?,
                access_key_id: text_of(row, "access_key_id")?,
            },
            Kind::Provider => Self::Provider {
                name: text_of(row, "name")?,
                provider_type: text_of(row, "provider_type")?,
            },
        })
    }

    fn kind(&self) -> Kind {
        match self {
            Self::Rule { .. } => Kind::MappingRule,
            Self::Membership { .. } => Kind::Membership,
            Self::Group { .. } => Kind::Group,
            Self::User { .. } => Kind::User,
            Self::Provider { .. } => Kind::Provider,
        }
    }

    /// `names` gives the name of a parent uid (table, uid, the name the held row kept).
    fn label(&self, names: impl Fn(&str, &str, Option<&str>) -> String) -> String {
        match self {
            Self::Rule {
                group,
                provider,
                match_type,
                match_value,
                kept,
                ..
            } => {
                let name = |table: &str, uid: &str| {
                    names(
                        table,
                        uid,
                        kept.get(&(table.to_string(), uid.to_string()))
                            .map(String::as_str),
                    )
                };
                let provider = match provider {
                    Some(p) => format!(" (provider {})", name("auth_providers", p)),
                    None => String::new(),
                };
                format!(
                    "Sign-in mapping rule {} {match_value} → group {}{provider}",
                    match_type.replace('_', " "),
                    name("groups", group),
                )
            }
            Self::Membership { group, user, kept } => {
                let name = |table: &str, uid: &str| {
                    names(
                        table,
                        uid,
                        kept.get(&(table.to_string(), uid.to_string()))
                            .map(String::as_str),
                    )
                };
                format!("{} in group {}", name("users", user), name("groups", group))
            }
            Self::Group {
                name, permissions, ..
            } => group_label(name, permissions),
            Self::User {
                name,
                access_key_id,
            } => format!("User {name} (access key {access_key_id})"),
            Self::Provider {
                name,
                provider_type,
            } => format!("Provider {name} ({provider_type})"),
        }
    }
}

/// A held group and every permission that its restore grants again, in short form.
fn group_label(name: &str, perms: &[Permission]) -> String {
    if perms.is_empty() {
        return format!("Group {name} with no permission rule");
    }
    let join = |v: &[String]| {
        if v.is_empty() {
            "(none)".to_string()
        } else {
            v.join(", ")
        }
    };
    let rules: Vec<String> = perms
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let cond = if p.conditions.is_some() {
                " with conditions"
            } else {
                ""
            };
            format!(
                "({}) {} {} on {}{cond}",
                i + 1,
                p.effect,
                join(&p.actions),
                join(&p.resources)
            )
        })
        .collect();
    format!("Group {name}. Restore grants again: {}", rules.join("; "))
}

/// What a restore writes, resolved against the live tables.
enum Plan {
    Rule(CreateMappingRuleRequest),
    Membership {
        group_id: i64,
        user_id: i64,
    },
    Group {
        uid: String,
        name: String,
        description: String,
        permissions: Vec<Permission>,
    },
}

impl ConfigDb {
    fn id_by(&self, table: &str, col: &str, value: &str) -> Result<Option<i64>, ConfigDbError> {
        debug_assert!(super::is_safe_sql_ident(table) && super::is_safe_sql_ident(col));
        Ok(self
            .conn
            .query_row(
                &format!("SELECT id FROM {table} WHERE {col} = ?1"),
                params![value],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// The name of the parent `uid` of `table`: the live row, else a held
    /// payload of that row, else the name the held child kept, else "a deleted <noun>".
    fn parent_name(&self, table: &str, uid: &str, kept: Option<&str>) -> String {
        debug_assert!(super::is_safe_sql_ident(table));
        let live: Option<String> = self
            .conn
            .query_row(
                &format!("SELECT name FROM {table} WHERE uid = ?1"),
                params![uid],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        live.or_else(|| self.held_parent_name(table, uid))
            .or_else(|| kept.map(str::to_string))
            .unwrap_or_else(|| format!("a deleted {}", noun_of(table)))
    }

    /// The name in a held payload of the parent row `uid`, if one is held.
    fn held_parent_name(&self, table: &str, uid: &str) -> Option<String> {
        self.stored_held().ok()?.into_iter().find_map(|r| {
            if r.table.as_deref() != Some(table) {
                return None;
            }
            let v: Value = serde_json::from_str(r.payload.as_deref()?).ok()?;
            let row = v.get("row")?.as_object()?;
            (text_of(row, "uid").as_deref() == Some(uid)).then(|| text_of(row, "name"))?
        })
    }

    fn label_of(&self, held: &Held) -> String {
        held.label(|table, uid, kept| self.parent_name(table, uid, kept))
    }

    /// The live id of the parent `uid`, or the sentence that refuses the restore.
    fn require(&self, table: &str, noun: &str, uid: &str) -> Result<i64, String> {
        match self.id_by(table, "uid", uid) {
            Ok(Some(id)) => Ok(id),
            Ok(None) => Err(match self.held_parent_name(table, uid) {
                Some(name) => format!(
                    "{noun} {name} (the one this change was for) no longer exists. Restore it \
                     first, or discard this change."
                ),
                None => format!(
                    "The {} this change was for no longer exists. Discard this change.",
                    noun_of(table)
                ),
            }),
            Err(e) => Err(e.to_string()),
        }
    }

    /// Pure of writes: what a restore of `p` would write, or why it is refused.
    fn restore_plan(&self, p: &Payload) -> Result<Plan, String> {
        match p {
            Payload::Rule {
                group,
                provider,
                priority,
                match_type,
                match_field,
                match_value,
                ..
            } => {
                let group_id = self.require("groups", "Group", group)?;
                let provider_id = match provider {
                    Some(name) => Some(self.require("auth_providers", "Provider", name)?),
                    None => None,
                };
                let req = CreateMappingRuleRequest {
                    provider_id,
                    priority: *priority,
                    match_type: match_type.clone(),
                    match_field: match_field.clone(),
                    match_value: match_value.clone(),
                    group_id,
                };
                let exists: bool = self
                    .conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM group_mapping_rules WHERE provider_id IS ?1 \
                         AND match_type = ?2 AND match_field = ?3 AND match_value = ?4 \
                         AND group_id = ?5)",
                        params![
                            req.provider_id,
                            req.match_type,
                            req.match_field,
                            req.match_value,
                            req.group_id
                        ],
                        |r| r.get(0),
                    )
                    .map_err(|e| e.to_string())?;
                if exists {
                    return Err("The same rule is in the list already. Discard this change.".into());
                }
                Ok(Plan::Rule(req))
            }
            Payload::Membership { group, user, .. } => Ok(Plan::Membership {
                group_id: self.require("groups", "Group", group)?,
                user_id: self.require("users", "User", user)?,
            }),
            Payload::Group {
                uid,
                name,
                description,
                permissions,
            } => {
                // The same identity is live again (re-declared or restored): nothing to restore.
                match self.id_by("groups", "uid", uid) {
                    Ok(None) => {}
                    Ok(Some(_)) => {
                        return Err("This group exists again. Discard this change.".into())
                    }
                    Err(e) => return Err(e.to_string()),
                }
                match self.id_by("groups", "name", name) {
                    Ok(None) => Ok(Plan::Group {
                        uid: uid.clone(),
                        name: name.clone(),
                        description: description.clone(),
                        permissions: permissions.clone(),
                    }),
                    Ok(Some(_)) => Err(format!(
                        "A group named {name} exists. Rename it first, or discard this change."
                    )),
                    Err(e) => Err(e.to_string()),
                }
            }
            Payload::User { .. } => Err(
                "A user is not restored: its secret key is not kept. Create the user again, \
                 then discard this change."
                    .into(),
            ),
            Payload::Provider { .. } => Err(
                "A provider is not restored: its client secret is not kept. Create the provider \
                 again, then discard this change."
                    .into(),
            ),
        }
    }

    /// The rows a sync merge kept aside, oldest first: every row that
    /// `held_row_count` counts. A row that this release cannot read is listed as
    /// `unreadable`; it can be discarded, never restored.
    pub fn load_held_rows(&self, mode: IamMode) -> Result<Vec<HeldRow>, ConfigDbError> {
        Ok(self
            .stored_held()?
            .into_iter()
            .map(|row| {
                let held = row.held();
                let blocked_by = match &held {
                    Held::Unreadable { .. } => Some(UNREADABLE.to_string()),
                    Held::Known(_) if mode == IamMode::Declarative => Some(DECLARATIVE.to_string()),
                    Held::Known(p) => self.restore_plan(p).err(),
                };
                HeldRow {
                    label: self.label_of(&held),
                    key: row.key,
                    kind: held.kind(),
                    blocked_by,
                    held_at: row.held_at.unwrap_or_default(),
                }
            })
            .collect())
    }

    /// Every held row, oldest first, with its request key.
    fn stored_held(&self) -> Result<Vec<StoredHeld>, ConfigDbError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT rowid, hold_key, typeof(hold_key), hex(hold_key), source_table, payload, \
             held_at FROM {HELD_TABLE} ORDER BY held_at, hold_key"
        ))?;
        let rows = stmt
            .query_map([], |r| {
                let rowid: i64 = r.get(0)?;
                let is_text = r.get_ref(2)?.as_str() == Ok("text");
                let proper = match r.get_ref(1)?.as_str() {
                    Ok(k) if is_text && !k.starts_with(UNREADABLE_KEY) => Some(k.to_string()),
                    _ => None,
                };
                let hex: String = r.get(3)?;
                Ok(StoredHeld {
                    rowid,
                    proper_key: proper.is_some(),
                    key: proper.unwrap_or_else(|| format!("{UNREADABLE_KEY}{rowid}:{hex}")),
                    table: text(r, 4)?,
                    payload: text(r, 5)?,
                    held_at: text(r, 6)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// How many rows a sync merge kept aside.
    pub fn held_row_count(&self) -> Result<i64, ConfigDbError> {
        Ok(self
            .conn
            .query_row(&format!("SELECT count(*) FROM {HELD_TABLE}"), [], |r| {
                r.get(0)
            })?)
    }

    /// THE lookup of a request key: exactly one held row (its rowid and content),
    /// `None` when no row has the key, refused when more than one has it.
    fn find_held(&self, key: &str) -> Result<Option<(i64, Held)>, ConfigDbError> {
        let mut found = self.stored_held()?.into_iter().filter(|r| r.key == key);
        let Some(row) = found.next() else {
            return Ok(None);
        };
        if found.next().is_some() {
            return Err(ConfigDbError::Refused(
                "More than one kept-aside change has this key, so none is changed.".into(),
            ));
        }
        Ok(Some((row.rowid, row.held())))
    }

    /// Put a kept-aside row back into the live tables and drop it from the
    /// held table. `Ok(None)`: no such row (restored or discarded already).
    /// Refused with a named sentence when a parent is missing or a name is taken.
    pub(super) fn restore_held_row(&self, key: &str) -> Result<Option<String>, ConfigDbError> {
        let (rowid, p) = match self.find_held(key)? {
            None => return Ok(None),
            Some((_, Held::Unreadable { .. })) => {
                return Err(ConfigDbError::Refused(UNREADABLE.into()))
            }
            Some((rowid, Held::Known(p))) => (rowid, p),
        };
        let plan = self.restore_plan(&p).map_err(ConfigDbError::Refused)?;
        let tx = self.savepoint()?;
        match plan {
            Plan::Rule(req) => {
                self.create_group_mapping_rule(&req)?;
            }
            Plan::Membership { group_id, user_id } => {
                Self::insert_admin_membership(&tx, group_id, user_id)?;
            }
            Plan::Group {
                uid,
                name,
                description,
                permissions,
            } => {
                let group = self.create_group(&name, &description, &permissions)?;
                // The restored group is the identity the payload names.
                tx.execute(
                    "UPDATE groups SET uid = ?1 WHERE id = ?2",
                    params![uid, group.id],
                )?;
            }
        }
        tx.execute(
            &format!("DELETE FROM {HELD_TABLE} WHERE rowid = ?1"),
            params![rowid],
        )?;
        let label = self.label_of(&Held::Known(p));
        tx.commit()?;
        Ok(Some(label))
    }

    /// Drop a kept-aside row. `Ok(None)`: no such row.
    pub(super) fn discard_held_row(&self, key: &str) -> Result<Option<String>, ConfigDbError> {
        let Some((rowid, held)) = self.find_held(key)? else {
            return Ok(None);
        };
        let label = self.label_of(&held);
        self.conn.execute(
            &format!("DELETE FROM {HELD_TABLE} WHERE rowid = ?1"),
            params![rowid],
        )?;
        Ok(Some(label))
    }
}

fn noun_of(table: &str) -> &'static str {
    match table {
        "users" => "user",
        "groups" => "group",
        _ => "provider",
    }
}
