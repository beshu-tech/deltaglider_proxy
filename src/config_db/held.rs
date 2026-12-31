// SPDX-License-Identifier: BUSL-1.1

//! The rows that a sync merge kept aside (`iam_held_rows`, see the
//! `iam_merge` module): a version that another node wrote and that a delete
//! reached before this node saw it. An admin restores it or discards it.

use super::auth_providers::CreateMappingRuleRequest;
use super::iam_merge::HELD_TABLE;
use super::{ConfigDb, ConfigDbError};
use crate::config_sections::IamMode;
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

/// A held row as read: a payload of a known table, or one that this release cannot read.
enum Held {
    Known(Payload),
    Unreadable { table: String },
}

impl Held {
    /// Fail closed: an unknown table or a malformed payload is `Unreadable`.
    fn read(table: Option<&str>, payload: Option<&str>) -> Self {
        let table = table.unwrap_or("");
        match Kind::of(table).and_then(|kind| Payload::parse(kind, payload?)) {
            Some(p) => Self::Known(p),
            None => Self::Unreadable {
                table: table.chars().take(64).collect(),
            },
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            Self::Known(p) => p.kind.slug(),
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

/// A parsed payload: the kind and its columns (FKs as names).
struct Payload {
    kind: Kind,
    row: Map<String, Value>,
    children: Vec<Map<String, Value>>,
}

impl Payload {
    /// `None` unless `row` is an object and `children`, when present, is a list of objects.
    fn parse(kind: Kind, text: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(text).ok()?;
        let row = v.get("row")?.as_object()?.clone();
        let children = match v.get("children") {
            None | Some(Value::Null) => Vec::new(),
            Some(c) => c
                .as_array()?
                .iter()
                .map(|c| c.as_object().cloned())
                .collect::<Option<Vec<_>>>()?,
        };
        Some(Self {
            kind,
            row,
            children,
        })
    }

    fn text(&self, col: &str) -> Option<&str> {
        self.row.get(col).and_then(Value::as_str)
    }

    fn name(&self, col: &str) -> &str {
        self.text(col).unwrap_or("")
    }

    fn label(&self) -> String {
        match self.kind {
            Kind::MappingRule => {
                let provider = match self.text("provider_id") {
                    Some(p) => format!(" (provider {p})"),
                    None => String::new(),
                };
                format!(
                    "Sign-in mapping rule {} {} → group {}{provider}",
                    self.name("match_type").replace('_', " "),
                    self.name("match_value"),
                    self.name("group_id"),
                )
            }
            Kind::Membership => format!(
                "{} in group {}",
                self.name("user_id"),
                self.name("group_id")
            ),
            Kind::Group => group_label(self.name("name"), &self.permissions()),
            Kind::User => format!(
                "User {} (access key {})",
                self.name("name"),
                self.name("access_key_id")
            ),
            Kind::Provider => format!(
                "Provider {} ({})",
                self.name("name"),
                self.name("provider_type")
            ),
        }
    }

    fn permissions(&self) -> Vec<Permission> {
        let list = |c: &Map<String, Value>, col: &str| -> Vec<String> {
            c.get(col)
                .and_then(Value::as_str)
                .and_then(|t| serde_json::from_str(t).ok())
                .unwrap_or_default()
        };
        self.children
            .iter()
            .map(|c| Permission {
                id: 0,
                effect: c
                    .get("effect")
                    .and_then(Value::as_str)
                    .unwrap_or("Allow")
                    .to_string(),
                actions: list(c, "actions"),
                resources: list(c, "resources"),
                conditions: c
                    .get("conditions_json")
                    .and_then(Value::as_str)
                    .and_then(|t| serde_json::from_str(t).ok()),
            })
            .collect()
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
    Membership { group_id: i64, user_id: i64 },
    Group,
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
        match p.kind {
            Kind::MappingRule => {
                let group_id = self.require("groups", "Group", p.name("group_id"))?;
                let provider_id = match p.text("provider_id") {
                    Some(name) => Some(self.require("auth_providers", "Provider", name)?),
                    None => None,
                };
                let req = CreateMappingRuleRequest {
                    provider_id,
                    priority: p.row.get("priority").and_then(Value::as_i64).unwrap_or(0),
                    match_type: p.name("match_type").to_string(),
                    match_field: p.name("match_field").to_string(),
                    match_value: p.name("match_value").to_string(),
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
            Kind::Membership => Ok(Plan::Membership {
                group_id: self.require("groups", "Group", p.name("group_id"))?,
                user_id: self.require("users", "User", p.name("user_id"))?,
            }),
            Kind::Group => match self.id_by_name("groups", p.name("name")) {
                Ok(None) => Ok(Plan::Group),
                Ok(Some(_)) => Err(format!(
                    "A group named {} exists. Rename it first, or discard this change.",
                    p.name("name")
                )),
                Err(e) => Err(e.to_string()),
            },
            Kind::User => Err(
                "A user is not restored: its secret key is not kept. Create the user again, \
                 then discard this change."
                    .into(),
            ),
            Kind::Provider => Err(
                "A provider is not restored: its client secret is not kept. Create the provider \
                 again, then discard this change."
                    .into(),
            ),
        }
    }

    /// The rows a sync merge kept aside, oldest first. A row that this release
    /// cannot read is listed as `unreadable`; it can be discarded, never restored.
    pub fn load_held_rows(&self, mode: IamMode) -> Result<Vec<HeldRow>, ConfigDbError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT hold_key, source_table, payload, held_at FROM {HELD_TABLE} \
             ORDER BY held_at, hold_key"
        ))?;
        let rows = stmt
            .query_map([], |r| {
                let text = |i| -> rusqlite::Result<Option<String>> {
                    Ok(r.get_ref(i)?.as_str().ok().map(str::to_string))
                };
                Ok((text(0)?, text(1)?, text(2)?, text(3)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows
            .into_iter()
            .filter_map(|(key, table, payload, held_at)| {
                // A key that is not text cannot be named in a request.
                let key = key?;
                let held = Held::read(table.as_deref(), payload.as_deref());
                let blocked_by = match &held {
                    Held::Unreadable { .. } => Some(UNREADABLE.to_string()),
                    Held::Known(_) if mode == IamMode::Declarative => Some(DECLARATIVE.to_string()),
                    Held::Known(p) => self.restore_plan(p).err(),
                };
                Some(HeldRow {
                    key,
                    kind: held.kind(),
                    label: held.label(),
                    blocked_by,
                    held_at: held_at.unwrap_or_default(),
                })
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
                &format!("SELECT source_table, payload FROM {HELD_TABLE} WHERE hold_key = ?1"),
                params![key],
                |r| {
                    let text = |i| -> rusqlite::Result<Option<String>> {
                        Ok(r.get_ref(i)?.as_str().ok().map(str::to_string))
                    };
                    Ok((text(0)?, text(1)?))
                },
            )
            .optional()?;
        Ok(found.map(|(t, p)| Held::read(t.as_deref(), p.as_deref())))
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
            Plan::Group => {
                self.create_group(
                    p.name("name"),
                    p.text("description").unwrap_or(""),
                    &p.permissions(),
                )?;
            }
        }
        tx.execute(
            &format!("DELETE FROM {HELD_TABLE} WHERE hold_key = ?1"),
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
            &format!("DELETE FROM {HELD_TABLE} WHERE hold_key = ?1"),
            params![key],
        )?;
        Ok(Some(held.label()))
    }
}
