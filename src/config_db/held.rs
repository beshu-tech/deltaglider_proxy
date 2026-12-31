// SPDX-License-Identifier: BUSL-1.1

//! The rows that a sync merge kept aside (`iam_held_rows`, see the
//! `iam_merge` module): a version that another node wrote and that a delete
//! reached before this node saw it. An admin restores it or discards it.

use super::auth_providers::CreateMappingRuleRequest;
use super::iam_merge::HELD_TABLE;
use super::{ConfigDb, ConfigDbError};
use crate::config_sections::IamMode;
use crate::iam::permissions::{validate_permissions_with, ConditionPolicy};
use crate::iam::Permission;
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

/// The key columns of a held row: `hold_key`, its type and its hex form (see `request_key`).
const KEY_COLUMNS: &str = "hold_key, typeof(hold_key), hex(hold_key)";

/// The held row that a request key names: its text key, or `unreadable:<hex>`.
const KEY_MATCH: &str = "(hold_key = ?1 OR 'unreadable:' || hex(hold_key) = ?1)";

/// The key that a request names for a row read with `KEY_COLUMNS` at columns 0..3, and whether it is
/// the stored text key. A key that is not UTF-8 text gets `unreadable:<hex>`, so it can be discarded.
fn request_key(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, bool)> {
    let is_text = r.get_ref(1)?.as_str() == Ok("text");
    if let (true, Ok(key)) = (is_text, r.get_ref(0)?.as_str()) {
        return Ok((key.to_string(), true));
    }
    Ok((format!("unreadable:{}", r.get::<_, String>(2)?), false))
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
    /// Fail closed: a key that is not text, an unknown table or a payload that
    /// does not pass `Payload::parse` is `Unreadable`.
    fn read(text_key: bool, table: Option<&str>, payload: Option<&str>) -> Self {
        let table = table.unwrap_or("");
        let parsed = Kind::of(table)
            .filter(|_| text_key)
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

    fn label(&self) -> String {
        match self {
            Self::Known(p) => p.label(),
            Self::Unreadable { table } => {
                format!("A kept-aside change that this node cannot read (table {table:?})")
            }
        }
    }
}

/// A held payload, parsed and checked once (FKs as names): the label and the
/// restore read only these values, so a value never defaults to a wider grant.
enum Payload {
    Rule {
        group: String,
        provider: Option<String>,
        priority: i64,
        match_type: String,
        match_field: String,
        match_value: String,
    },
    Membership {
        group: String,
        user: String,
    },
    Group {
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
    // Statement defects are unreadable; a condition this release cannot evaluate is contained, as at boot.
    validate_permissions_with(&perms, ConditionPolicy::Contain).ok()?;
    Some(perms)
}

impl Payload {
    /// `None` unless `row` is an object and every column that the label or a
    /// restore reads is present with its type (a group's permissions included).
    fn parse(kind: Kind, text: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(text).ok()?;
        let row = v.get("row")?.as_object()?;
        Some(match kind {
            Kind::MappingRule => Self::Rule {
                group: text_of(row, "group_id")?,
                provider: nullable_text_of(row, "provider_id")?,
                priority: row.get("priority")?.as_i64()?,
                match_type: text_of(row, "match_type")?,
                match_field: text_of(row, "match_field")?,
                match_value: text_of(row, "match_value")?,
            },
            Kind::Membership => Self::Membership {
                group: text_of(row, "group_id")?,
                user: text_of(row, "user_id")?,
            },
            Kind::Group => Self::Group {
                name: text_of(row, "name")?,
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

    fn label(&self) -> String {
        match self {
            Self::Rule {
                group,
                provider,
                match_type,
                match_value,
                ..
            } => {
                let provider = match provider {
                    Some(p) => format!(" (provider {p})"),
                    None => String::new(),
                };
                format!(
                    "Sign-in mapping rule {} {match_value} → group {group}{provider}",
                    match_type.replace('_', " "),
                )
            }
            Self::Membership { group, user } => format!("{user} in group {group}"),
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
        name: String,
        description: String,
        permissions: Vec<Permission>,
    },
}

impl ConfigDb {
    fn id_by_name(&self, table: &str, name: &str) -> Result<Option<i64>, ConfigDbError> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT id FROM {table} WHERE name = ?1"),
                params![name],
                |r| r.get(0),
            )
            .optional()?)
    }

    fn require(&self, table: &str, noun: &str, name: &str) -> Result<i64, String> {
        match self.id_by_name(table, name) {
            Ok(Some(id)) => Ok(id),
            Ok(None) => Err(format!(
                "{noun} {name} does not exist. Create it first, or discard this change."
            )),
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
            Payload::Membership { group, user } => Ok(Plan::Membership {
                group_id: self.require("groups", "Group", group)?,
                user_id: self.require("users", "User", user)?,
            }),
            Payload::Group {
                name,
                description,
                permissions,
            } => match self.id_by_name("groups", name) {
                Ok(None) => Ok(Plan::Group {
                    name: name.clone(),
                    description: description.clone(),
                    permissions: permissions.clone(),
                }),
                Ok(Some(_)) => Err(format!(
                    "A group named {name} exists. Rename it first, or discard this change."
                )),
                Err(e) => Err(e.to_string()),
            },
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
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {KEY_COLUMNS}, source_table, payload, held_at FROM {HELD_TABLE} \
             ORDER BY held_at, hold_key"
        ))?;
        let rows = stmt
            .query_map([], |r| {
                let (key, text_key) = request_key(r)?;
                Ok((key, text_key, text(r, 3)?, text(r, 4)?, text(r, 5)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows
            .into_iter()
            .map(|(key, text_key, table, payload, held_at)| {
                let held = Held::read(text_key, table.as_deref(), payload.as_deref());
                let blocked_by = match &held {
                    Held::Unreadable { .. } => Some(UNREADABLE.to_string()),
                    Held::Known(_) if mode == IamMode::Declarative => Some(DECLARATIVE.to_string()),
                    Held::Known(p) => self.restore_plan(p).err(),
                };
                HeldRow {
                    key,
                    kind: held.kind(),
                    label: held.label(),
                    blocked_by,
                    held_at: held_at.unwrap_or_default(),
                }
            })
            .collect())
    }

    /// How many rows a sync merge kept aside.
    pub fn held_row_count(&self) -> Result<i64, ConfigDbError> {
        Ok(self
            .conn
            .query_row(&format!("SELECT count(*) FROM {HELD_TABLE}"), [], |r| {
                r.get(0)
            })?)
    }

    fn take_held(&self, key: &str) -> Result<Option<Held>, ConfigDbError> {
        let found = self
            .conn
            .query_row(
                &format!(
                    "SELECT {KEY_COLUMNS}, source_table, payload FROM {HELD_TABLE} \
                     WHERE {KEY_MATCH}"
                ),
                params![key],
                |r| Ok((request_key(r)?.1, text(r, 3)?, text(r, 4)?)),
            )
            .optional()?;
        Ok(found.map(|(k, t, p)| Held::read(k, t.as_deref(), p.as_deref())))
    }

    /// Put a kept-aside row back into the live tables and drop it from the
    /// held table. `Ok(None)`: no such row (restored or discarded already).
    /// Refused with a named sentence when a parent is missing or a name is taken.
    pub(super) fn restore_held_row(&self, key: &str) -> Result<Option<String>, ConfigDbError> {
        let p = match self.take_held(key)? {
            None => return Ok(None),
            Some(Held::Unreadable { .. }) => return Err(ConfigDbError::Refused(UNREADABLE.into())),
            Some(Held::Known(p)) => p,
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
                name,
                description,
                permissions,
            } => {
                self.create_group(&name, &description, &permissions)?;
            }
        }
        tx.execute(
            &format!("DELETE FROM {HELD_TABLE} WHERE {KEY_MATCH}"),
            params![key],
        )?;
        tx.commit()?;
        Ok(Some(p.label()))
    }

    /// Drop a kept-aside row. `Ok(None)`: no such row.
    pub(super) fn discard_held_row(&self, key: &str) -> Result<Option<String>, ConfigDbError> {
        let Some(held) = self.take_held(key)? else {
            return Ok(None);
        };
        self.conn.execute(
            &format!("DELETE FROM {HELD_TABLE} WHERE {KEY_MATCH}"),
            params![key],
        )?;
        Ok(Some(held.label()))
    }
}
