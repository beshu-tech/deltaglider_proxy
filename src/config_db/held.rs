// SPDX-License-Identifier: BUSL-1.1

//! The rows that a sync merge kept aside (`iam_held_rows`, see the
//! `iam_merge` module): a version that another node wrote and that a delete
//! reached before this node saw it. An admin restores it or discards it.

use super::auth_providers::CreateMappingRuleRequest;
use super::iam_merge::HELD_TABLE;
use super::{ConfigDb, ConfigDbError};
use crate::iam::Permission;
use rusqlite::{params, OptionalExtension};
use serde::Serialize;
use serde_json::{Map, Value};

/// One kept-aside row as the admin API lists it (never a secret, never an IdP subject).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct HeldRow {
    /// The content address of the row (`<table>:<hash>`).
    pub key: String,
    /// `mapping_rule`, `membership`, `group`, `user` or `provider`.
    pub kind: &'static str,
    /// What the row is, for example "Sign-in mapping rule email domain example.com → group eng".
    pub label: String,
    /// Why a restore is refused now; `None` when it can be restored.
    pub blocked_by: Option<String>,
    /// When this node stored it (UTC, `YYYY-MM-DD HH:MM:SS`).
    pub held_at: String,
}

/// A parsed payload: the source table and its columns (FKs as names).
struct Payload {
    table: String,
    row: Map<String, Value>,
    children: Vec<Map<String, Value>>,
}

impl Payload {
    fn parse(table: &str, text: &str) -> Result<Self, ConfigDbError> {
        let v: Value = serde_json::from_str(text)
            .map_err(|e| ConfigDbError::Other(format!("kept-aside row is not JSON: {e}")))?;
        let obj = |v: Option<&Value>| v.and_then(Value::as_object).cloned().unwrap_or_default();
        let children = v
            .get("children")
            .and_then(Value::as_array)
            .map(|a| a.iter().map(|c| obj(Some(c))).collect())
            .unwrap_or_default();
        Ok(Self {
            table: table.to_string(),
            row: obj(v.get("row")),
            children,
        })
    }

    fn text(&self, col: &str) -> Option<&str> {
        self.row.get(col).and_then(Value::as_str)
    }

    fn name(&self, col: &str) -> &str {
        self.text(col).unwrap_or("")
    }

    fn kind(&self) -> &'static str {
        match self.table.as_str() {
            "group_mapping_rules" => "mapping_rule",
            "group_members" => "membership",
            "groups" => "group",
            "users" => "user",
            _ => "provider",
        }
    }

    fn label(&self) -> String {
        match self.table.as_str() {
            "group_mapping_rules" => {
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
            "group_members" => format!(
                "{} in group {}",
                self.name("user_id"),
                self.name("group_id")
            ),
            "groups" => format!(
                "Group {} with {} permission rule(s)",
                self.name("name"),
                self.children.len()
            ),
            "users" => format!(
                "User {} (access key {})",
                self.name("name"),
                self.name("access_key_id")
            ),
            _ => format!(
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
        match p.table.as_str() {
            "group_mapping_rules" => {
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
            "group_members" => Ok(Plan::Membership {
                group_id: self.require("groups", "Group", p.name("group_id"))?,
                user_id: self.require("users", "User", p.name("user_id"))?,
            }),
            "groups" => match self.id_by_name("groups", p.name("name")) {
                Ok(None) => Ok(Plan::Group),
                Ok(Some(_)) => Err(format!(
                    "A group named {} exists. Rename it first, or discard this change.",
                    p.name("name")
                )),
                Err(e) => Err(e.to_string()),
            },
            "users" => Err(
                "A user is not restored: its secret key is not kept. Create the user again, \
                 then discard this change."
                    .into(),
            ),
            _ => Err(
                "A provider is not restored: its client secret is not kept. Create the provider \
                 again, then discard this change."
                    .into(),
            ),
        }
    }

    /// The rows a sync merge kept aside, oldest first.
    pub fn load_held_rows(&self) -> Result<Vec<HeldRow>, ConfigDbError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT hold_key, source_table, payload, held_at FROM {HELD_TABLE} \
             ORDER BY held_at, hold_key"
        ))?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter()
            .map(|(key, table, payload, held_at)| {
                let p = Payload::parse(&table, &payload)?;
                Ok(HeldRow {
                    key,
                    kind: p.kind(),
                    label: p.label(),
                    blocked_by: self.restore_plan(&p).err(),
                    held_at,
                })
            })
            .collect()
    }

    /// How many rows a sync merge kept aside.
    pub fn held_row_count(&self) -> Result<i64, ConfigDbError> {
        Ok(self
            .conn
            .query_row(&format!("SELECT count(*) FROM {HELD_TABLE}"), [], |r| {
                r.get(0)
            })?)
    }

    fn take_held(&self, key: &str) -> Result<Option<Payload>, ConfigDbError> {
        let found: Option<(String, String)> = self
            .conn
            .query_row(
                &format!("SELECT source_table, payload FROM {HELD_TABLE} WHERE hold_key = ?1"),
                params![key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        found.map(|(t, p)| Payload::parse(&t, &p)).transpose()
    }

    /// Put a kept-aside row back into the live tables and drop it from the
    /// held table. `Ok(None)`: no such row (restored or discarded already).
    /// Refused with a named sentence when a parent is missing or a name is taken.
    pub(super) fn restore_held_row(&self, key: &str) -> Result<Option<String>, ConfigDbError> {
        let Some(p) = self.take_held(key)? else {
            return Ok(None);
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
        let Some(p) = self.take_held(key)? else {
            return Ok(None);
        };
        self.conn.execute(
            &format!("DELETE FROM {HELD_TABLE} WHERE hold_key = ?1"),
            params![key],
        )?;
        Ok(Some(p.label()))
    }
}
