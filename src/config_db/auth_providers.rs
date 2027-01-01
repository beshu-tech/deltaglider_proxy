// SPDX-License-Identifier: BUSL-1.1

//! CRUD operations for external auth providers, group mapping rules, and external identities.

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::{ConfigDb, ConfigDbError};
use crate::admin_entity::AdminEntity;
use crate::api::admin::row_version::{CheckedDelete, CheckedRow};
use crate::iam::external_auth::settings::ProviderSettings;
use crate::iam::external_auth::IssuerId;
use crate::names::ProviderName;

// ── Auth Provider types ──

/// Configuration for an external authentication provider (stored in ConfigDb).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthProviderConfig {
    pub id: i64,
    pub name: ProviderName,
    pub provider_type: String,
    pub enabled: bool,
    pub priority: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    /// Masked in API responses — never returned in full.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issuer_url: Option<String>,
    #[serde(default = "default_scopes")]
    pub scopes: String,
    /// Provider settings: every key has an effect ([`ProviderSettings`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extra_config: Option<crate::iam::external_auth::settings::ProviderSettings>,
    pub created_at: String,
    pub updated_at: String,
}

impl AuthProviderConfig {
    /// The issuer whose links act for this provider (empty when none is set).
    pub fn issuer(&self) -> IssuerId {
        IssuerId::parse(self.issuer_url.as_deref().unwrap_or_default())
    }
}

/// Where a provider's client secret goes: issuer, type, `extra_config`. A change of any
/// of them with no new secret clears the stored one, for every writer of a row.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Destination {
    provider_type: String,
    issuer_url: Option<String>,
    extra_config: Option<ProviderSettings>,
}

impl Destination {
    /// An absent, an empty and a `null` value are the same: no setting.
    pub(crate) fn new(
        provider_type: &str,
        issuer_url: Option<&str>,
        extra_config: Option<&ProviderSettings>,
    ) -> Self {
        Self {
            provider_type: provider_type.to_string(),
            issuer_url: issuer_url.filter(|u| !u.is_empty()).map(str::to_string),
            extra_config: extra_config.filter(|v| !v.is_empty()).cloned(),
        }
    }

    pub(crate) fn of(p: &AuthProviderConfig) -> Self {
        Self::new(
            &p.provider_type,
            p.issuer_url.as_deref(),
            p.extra_config.as_ref(),
        )
    }
}

/// Default OAuth/OIDC scopes. Shared with the declarative-IAM YAML
/// projection (`iam/declarative.rs`) so both serde shapes agree.
pub(crate) fn default_scopes() -> String {
    "openid email profile".to_string()
}

/// Request to create a new auth provider.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateAuthProviderRequest {
    pub name: ProviderName,
    pub provider_type: String,
    #[serde(default = "crate::types::default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub priority: i64,
    pub display_name: Option<String>,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub issuer_url: Option<String>,
    #[serde(default = "default_scopes")]
    pub scopes: String,
    pub extra_config: Option<crate::iam::external_auth::settings::ProviderSettings>,
}

/// Request to update an existing auth provider.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateAuthProviderRequest {
    /// With a new `issuer_url`: move the sign-in links of the old issuer to
    /// the new one (both URLs name one identity provider).
    #[serde(default)]
    pub keep_links: bool,
    pub name: Option<ProviderName>,
    pub provider_type: Option<String>,
    pub enabled: Option<bool>,
    pub priority: Option<i64>,
    pub display_name: Option<String>,
    pub client_id: Option<String>,
    /// If provided, replaces the secret. If None, keeps existing.
    pub client_secret: Option<String>,
    pub issuer_url: Option<String>,
    pub scopes: Option<String>,
    pub extra_config: Option<crate::iam::external_auth::settings::ProviderSettings>,
}

/// The provider, issuer and subject of one sign-in whose ID token the
/// provider's issuer validated: the only key of the sign-in lookup and of the
/// sign-in link insert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInSubject {
    provider_id: i64,
    issuer: IssuerId,
    sub: String,
}

impl SignInSubject {
    /// Subject `sub` of a token that `provider`'s issuer validated; `None`
    /// for a provider with no issuer (it signs nobody in).
    pub(crate) fn validated_by(provider: &AuthProviderConfig, sub: &str) -> Option<Self> {
        let url = provider
            .issuer_url
            .as_deref()
            .filter(|u| !u.trim().is_empty())?;
        Some(Self {
            provider_id: provider.id,
            issuer: IssuerId::parse(url),
            sub: sub.to_string(),
        })
    }
}

// ── Group Mapping Rule types ──

/// A rule that maps an external identity attribute to a local group.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupMappingRule {
    pub id: i64,
    /// Provider ID this rule applies to (None = all providers).
    pub provider_id: Option<i64>,
    pub priority: i64,
    /// Match type: "email_exact", "email_domain", "email_regex", "claim_value".
    pub match_type: String,
    /// Field to match on: "email", "hd", "groups", or any custom claim key.
    pub match_field: String,
    /// Value to match against.
    pub match_value: String,
    /// Local group ID to assign on match.
    pub group_id: i64,
    pub created_at: String,
}

/// Request to create a mapping rule.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateMappingRuleRequest {
    pub provider_id: Option<i64>,
    #[serde(default)]
    pub priority: i64,
    pub match_type: String,
    #[serde(default = "default_email")]
    pub match_field: String,
    pub match_value: String,
    pub group_id: i64,
}

/// Default mapping-rule match field. Shared with `iam/declarative.rs`.
pub(crate) fn default_email() -> String {
    "email".to_string()
}

/// `null` reads as `Some(None)` (clear) and an absent field as `None`
/// (keep). Plain serde reads both as `None`, so a `null` was ignored.
fn absent_or_nullable<'de, D, T>(de: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(de).map(Some)
}

/// Request to update a mapping rule.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateMappingRuleRequest {
    /// Absent: keep. `null`: all providers. A number: that provider.
    #[serde(default, deserialize_with = "absent_or_nullable")]
    pub provider_id: Option<Option<i64>>,
    pub priority: Option<i64>,
    pub match_type: Option<String>,
    pub match_field: Option<String>,
    pub match_value: Option<String>,
    pub group_id: Option<i64>,
}

// ── External Identity types ──

/// An external identity linked to a local IAM user.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalIdentity {
    pub id: i64,
    pub user_id: i64,
    pub provider_id: i64,
    /// The issuer that made the link, without a trailing `/`; the link acts
    /// only for it. Empty in a backup of an older release.
    #[serde(default)]
    pub issuer: String,
    pub external_sub: String,
    pub email: Option<String>,
    pub display_name: Option<String>,
    pub last_login: Option<String>,
    pub raw_claims: Option<serde_json::Value>,
    pub created_at: String,
    /// IdP-asserted email-verification at the most recent write. Gates
    /// email-based group mappings on re-evaluation (sync/declarative). Stored
    /// fail-closed: unknown (pre-v20 rows, or a legacy backup without the
    /// field) reads as `false` via `#[serde(default)]`.
    #[serde(default)]
    pub email_verified: bool,
}

impl ExternalIdentity {
    /// Pure: whether a returning login changes a column that the config
    /// sync compares. `last_login` and `raw_claims` change on every login
    /// and do not count: an upload for them alone is a sync round (and a
    /// CAS conflict with a peer's login) for nothing; they travel with the
    /// next real change.
    pub fn login_changes_synced_fields(
        &self,
        email: Option<&str>,
        display_name: Option<&str>,
        email_verified: bool,
    ) -> bool {
        self.email.as_deref() != email
            || self.display_name.as_deref() != display_name
            || self.email_verified != email_verified
    }
}

// ── ConfigDb CRUD implementations ──

/// The login time a new sign-in link gets.
#[derive(Clone, Copy, Debug)]
pub(crate) enum LoginStamp<'a> {
    /// A real sign-in: now.
    Now,
    /// A restored link: the backup's stamp when it is well formed and not
    /// later than now, else none, so a restore never wins as a newer login.
    Restored(Option<&'a str>),
}

/// Pure: is `text` a `datetime('now')` stamp (`YYYY-MM-DD HH:MM:SS`)?
pub(crate) fn is_login_stamp(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 19
        && b.iter().enumerate().all(|(i, c)| match i {
            4 | 7 => *c == b'-',
            10 => *c == b' ',
            13 | 16 => *c == b':',
            _ => c.is_ascii_digit(),
        })
}

impl ConfigDb {
    // ── Auth Providers ──

    /// Map a row from the auth_providers table to an AuthProviderConfig.
    fn auth_provider_from_row(row: &rusqlite::Row) -> rusqlite::Result<AuthProviderConfig> {
        let extra_config = row
            .get::<_, Option<String>>(10)?
            .map(|s| ProviderSettings::from_stored(&s));
        Ok(AuthProviderConfig {
            id: row.get(0)?,
            name: row.get(1)?,
            provider_type: row.get(2)?,
            enabled: row.get::<_, i32>(3)? != 0,
            priority: row.get(4)?,
            display_name: row.get(5)?,
            client_id: row.get(6)?,
            client_secret: row.get(7)?,
            issuer_url: row.get(8)?,
            scopes: row.get::<_, String>(9).unwrap_or_else(|_| default_scopes()),
            extra_config,
            created_at: row.get(11)?,
            updated_at: row.get(12)?,
        })
    }

    /// Why a stored provider name breaks the name rule (the first such row),
    /// or `None`. Boot and the merge of a peer copy refuse such a DB.
    pub fn provider_name_refusal(&self) -> Result<Option<String>, ConfigDbError> {
        self.provider_name_refusal_in("main")
    }

    /// [`Self::provider_name_refusal`] of the attached DB `schema` ("main", "remote").
    pub(crate) fn provider_name_refusal_in(
        &self,
        schema: &str,
    ) -> Result<Option<String>, ConfigDbError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT id, name FROM {schema}.auth_providers ORDER BY id"
        ))?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        for row in rows {
            let (id, name) = row?;
            if let Some(why) = crate::names::name_error(ProviderName::KIND, &name) {
                return Ok(Some(format!(
                    "the config DB holds the authentication provider {name:?} (id {id}): {why} \
                     Rename it with release 2.4.x (admin GUI, or the YAML in declarative mode), then upgrade."
                )));
            }
        }
        Ok(None)
    }

    /// Load all auth providers.
    pub fn load_auth_providers(&self) -> Result<Vec<AuthProviderConfig>, ConfigDbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, provider_type, enabled, priority, display_name, \
             client_id, client_secret, issuer_url, scopes, extra_config, \
             created_at, updated_at \
             FROM auth_providers ORDER BY priority DESC, id ASC",
        )?;
        let providers = stmt
            .query_map([], Self::auth_provider_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(providers)
    }

    /// Get a single auth provider by ID.
    pub fn get_auth_provider(&self, id: i64) -> Result<AuthProviderConfig, ConfigDbError> {
        self.conn
            .query_row(
                "SELECT id, name, provider_type, enabled, priority, display_name, \
                 client_id, client_secret, issuer_url, scopes, extra_config, \
                 created_at, updated_at \
                 FROM auth_providers WHERE id = ?1",
                params![id],
                Self::auth_provider_from_row,
            )
            .map_err(|e| match super::classify_sqlite_error(&e) {
                super::SqliteErrorClass::NotFound => ConfigDbError::NotFound(AdminEntity::Provider),
                _ => ConfigDbError::Sqlite(e),
            })
    }

    /// Get a single auth provider by name.
    pub fn get_auth_provider_by_name(
        &self,
        name: &str,
    ) -> Result<Option<AuthProviderConfig>, ConfigDbError> {
        let id: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM auth_providers WHERE name = ?1",
                params![name],
                |r| r.get(0),
            )
            .optional()?;
        match id {
            Some(id) => Ok(Some(self.get_auth_provider(id)?)),
            None => Ok(None),
        }
    }

    /// Create a new auth provider.
    pub fn create_auth_provider(
        &self,
        req: &CreateAuthProviderRequest,
    ) -> Result<AuthProviderConfig, ConfigDbError> {
        let extra_json = req.extra_config.as_ref().map(ProviderSettings::to_stored);
        self.conn.execute(
            "INSERT INTO auth_providers (name, provider_type, enabled, priority, display_name, \
             client_id, client_secret, issuer_url, scopes, extra_config) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                req.name,
                req.provider_type,
                req.enabled as i32,
                req.priority,
                req.display_name,
                req.client_id,
                req.client_secret,
                req.issuer_url,
                req.scopes,
                extra_json,
            ],
        )?;
        let id = self.conn.last_insert_rowid();
        self.get_auth_provider(id)
    }

    /// Update an existing auth provider.
    pub fn update_auth_provider(
        &self,
        row: &CheckedRow<AuthProviderConfig>,
        req: &UpdateAuthProviderRequest,
    ) -> Result<AuthProviderConfig, ConfigDbError> {
        let id = row.id();
        let current = self.get_auth_provider(id)?;
        let tx = self.conn.unchecked_transaction()?;
        // The stored secret never follows a new destination (see [`Destination`]).
        let moved = Destination::of(&current)
            != Destination::new(
                req.provider_type
                    .as_deref()
                    .unwrap_or(&current.provider_type),
                req.issuer_url.as_deref().or(current.issuer_url.as_deref()),
                req.extra_config.as_ref().or(current.extra_config.as_ref()),
            );
        if moved && req.client_secret.as_deref().is_none_or(str::is_empty) {
            tx.execute(
                "UPDATE auth_providers SET client_secret = NULL WHERE id = ?1",
                params![id],
            )?;
        }
        if let Some(ref name) = req.name {
            tx.execute(
                "UPDATE auth_providers SET name = ?1 WHERE id = ?2",
                params![name, id],
            )?;
        }
        if let Some(ref provider_type) = req.provider_type {
            tx.execute(
                "UPDATE auth_providers SET provider_type = ?1 WHERE id = ?2",
                params![provider_type, id],
            )?;
        }
        if let Some(enabled) = req.enabled {
            tx.execute(
                "UPDATE auth_providers SET enabled = ?1 WHERE id = ?2",
                params![enabled as i32, id],
            )?;
        }
        if let Some(priority) = req.priority {
            tx.execute(
                "UPDATE auth_providers SET priority = ?1 WHERE id = ?2",
                params![priority, id],
            )?;
        }
        if let Some(ref display_name) = req.display_name {
            // "" is how a client clears it (the GUI's empty field); an
            // absent field keeps the old value.
            let display_name = (!display_name.is_empty()).then_some(display_name);
            tx.execute(
                "UPDATE auth_providers SET display_name = ?1 WHERE id = ?2",
                params![display_name, id],
            )?;
        }
        if let Some(ref client_id) = req.client_id {
            tx.execute(
                "UPDATE auth_providers SET client_id = ?1 WHERE id = ?2",
                params![client_id, id],
            )?;
        }
        if let Some(ref client_secret) = req.client_secret {
            tx.execute(
                "UPDATE auth_providers SET client_secret = ?1 WHERE id = ?2",
                params![client_secret, id],
            )?;
        }
        if let Some(ref issuer_url) = req.issuer_url {
            tx.execute(
                "UPDATE auth_providers SET issuer_url = ?1 WHERE id = ?2",
                params![issuer_url, id],
            )?;
            let (old, new) = (current.issuer(), IssuerId::parse(issuer_url));
            if req.keep_links && old != new {
                let clash = Self::conflicts_of_kept_links(&tx, id, &old, &new)?;
                if !clash.is_empty() {
                    return Err(ConfigDbError::Refused(format!(
                        "cannot keep the sign-in links: these users already signed in through \
                         the new issuer: {}. Remove their sign-in links, or save without \
                         keeping the links",
                        clash.join(", ")
                    )));
                }
                tx.execute(
                    "UPDATE external_identities SET issuer = ?1 \
                     WHERE provider_id = ?2 AND issuer = ?3",
                    params![new.as_str(), id, old.as_str()],
                )?;
            }
        }
        if let Some(ref scopes) = req.scopes {
            tx.execute(
                "UPDATE auth_providers SET scopes = ?1 WHERE id = ?2",
                params![scopes, id],
            )?;
        }
        if let Some(ref extra_config) = req.extra_config {
            let json = extra_config.to_stored();
            tx.execute(
                "UPDATE auth_providers SET extra_config = ?1 WHERE id = ?2",
                params![json, id],
            )?;
        }
        tx.execute(
            "UPDATE auth_providers SET updated_at = datetime('now') WHERE id = ?1",
            params![id],
        )?;
        tx.commit()?;
        self.get_auth_provider(id)
    }

    /// The number of this provider's sign-in links made by `issuer`.
    pub fn links_of_issuer(
        &self,
        provider_id: i64,
        issuer: &IssuerId,
    ) -> Result<usize, ConfigDbError> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM external_identities WHERE provider_id = ?1 AND issuer = ?2",
            params![provider_id, issuer.as_str()],
            |r| r.get(0),
        )?;
        Ok(n as usize)
    }

    /// The users whose `new`-issuer link has the subject of an `old`-issuer
    /// link of this provider: a keep-links edit from `old` to `new` is refused.
    pub fn kept_links_conflicts(
        &self,
        provider_id: i64,
        old: &IssuerId,
        new: &IssuerId,
    ) -> Result<Vec<String>, ConfigDbError> {
        Self::conflicts_of_kept_links(&self.conn, provider_id, old, new)
    }

    fn conflicts_of_kept_links(
        conn: &rusqlite::Connection,
        provider_id: i64,
        old: &IssuerId,
        new: &IssuerId,
    ) -> Result<Vec<String>, ConfigDbError> {
        let mut stmt = conn.prepare(
            "SELECT DISTINCT u.name FROM external_identities n \
             JOIN external_identities o ON o.provider_id = n.provider_id \
               AND o.external_sub = n.external_sub AND o.issuer = ?2 \
             JOIN users u ON u.id = n.user_id \
             WHERE n.provider_id = ?1 AND n.issuer = ?3 ORDER BY u.name",
        )?;
        let names = stmt
            .query_map(params![provider_id, old.as_str(), new.as_str()], |r| {
                r.get(0)
            })?
            .collect::<Result<Vec<String>, _>>()?;
        Ok(names)
    }

    /// Delete an auth provider by ID.
    pub fn delete_auth_provider(
        &self,
        row: &CheckedDelete<AuthProviderConfig>,
    ) -> Result<(), ConfigDbError> {
        let id = row.id();
        let rows = self
            .conn
            .execute("DELETE FROM auth_providers WHERE id = ?1", params![id])?;
        if rows == 0 {
            return Err(ConfigDbError::NotFound(AdminEntity::Provider));
        }
        Ok(())
    }

    // ── Group Mapping Rules ──

    /// Map a row from the group_mapping_rules table to a GroupMappingRule.
    fn group_mapping_rule_from_row(row: &rusqlite::Row) -> rusqlite::Result<GroupMappingRule> {
        Ok(GroupMappingRule {
            id: row.get(0)?,
            provider_id: row.get(1)?,
            priority: row.get(2)?,
            match_type: row.get(3)?,
            match_field: row.get(4)?,
            match_value: row.get(5)?,
            group_id: row.get(6)?,
            created_at: row.get(7)?,
        })
    }

    /// Load all group mapping rules.
    pub fn load_group_mapping_rules(&self) -> Result<Vec<GroupMappingRule>, ConfigDbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, provider_id, priority, match_type, match_field, match_value, \
             group_id, created_at \
             FROM group_mapping_rules ORDER BY priority DESC, id ASC",
        )?;
        let rules = stmt
            .query_map([], Self::group_mapping_rule_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rules)
    }

    /// Create a new group mapping rule.
    pub(super) fn create_group_mapping_rule(
        &self,
        req: &CreateMappingRuleRequest,
    ) -> Result<GroupMappingRule, ConfigDbError> {
        self.require_rule_refs(req.provider_id, Some(req.group_id))?;
        self.conn.execute(
            "INSERT INTO group_mapping_rules (provider_id, priority, match_type, match_field, \
             match_value, group_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                req.provider_id,
                req.priority,
                req.match_type,
                req.match_field,
                req.match_value,
                req.group_id,
            ],
        )?;
        let id = self.conn.last_insert_rowid();
        self.get_group_mapping_rule(id)
    }

    /// A rule names its provider and its group: a missing one is that entity's 404, not a generic one.
    fn require_rule_refs(
        &self,
        provider_id: Option<i64>,
        group_id: Option<i64>,
    ) -> Result<(), ConfigDbError> {
        if let Some(id) = provider_id {
            self.get_auth_provider(id)?;
        }
        if let Some(id) = group_id {
            self.get_group_by_id(id)?;
        }
        Ok(())
    }

    /// Get a single group mapping rule by ID.
    pub(crate) fn get_group_mapping_rule(
        &self,
        id: i64,
    ) -> Result<GroupMappingRule, ConfigDbError> {
        self.conn
            .query_row(
                "SELECT id, provider_id, priority, match_type, match_field, match_value, \
                 group_id, created_at \
                 FROM group_mapping_rules WHERE id = ?1",
                params![id],
                Self::group_mapping_rule_from_row,
            )
            .map_err(|e| match super::classify_sqlite_error(&e) {
                super::SqliteErrorClass::NotFound => {
                    ConfigDbError::NotFound(AdminEntity::MappingRule)
                }
                _ => ConfigDbError::Sqlite(e),
            })
    }

    /// Update a group mapping rule.
    pub(super) fn update_group_mapping_rule(
        &self,
        row: &CheckedRow<GroupMappingRule>,
        req: &UpdateMappingRuleRequest,
    ) -> Result<GroupMappingRule, ConfigDbError> {
        let id = row.id();
        self.require_rule_refs(req.provider_id.flatten(), req.group_id)?;
        let tx = self.savepoint()?;
        if let Some(ref provider_id) = req.provider_id {
            tx.execute(
                "UPDATE group_mapping_rules SET provider_id = ?1 WHERE id = ?2",
                params![provider_id, id],
            )?;
        }
        if let Some(priority) = req.priority {
            tx.execute(
                "UPDATE group_mapping_rules SET priority = ?1 WHERE id = ?2",
                params![priority, id],
            )?;
        }
        if let Some(ref match_type) = req.match_type {
            tx.execute(
                "UPDATE group_mapping_rules SET match_type = ?1 WHERE id = ?2",
                params![match_type, id],
            )?;
        }
        if let Some(ref match_field) = req.match_field {
            tx.execute(
                "UPDATE group_mapping_rules SET match_field = ?1 WHERE id = ?2",
                params![match_field, id],
            )?;
        }
        if let Some(ref match_value) = req.match_value {
            tx.execute(
                "UPDATE group_mapping_rules SET match_value = ?1 WHERE id = ?2",
                params![match_value, id],
            )?;
        }
        if let Some(group_id) = req.group_id {
            tx.execute(
                "UPDATE group_mapping_rules SET group_id = ?1 WHERE id = ?2",
                params![group_id, id],
            )?;
        }
        tx.commit()?;
        self.get_group_mapping_rule(id)
    }

    /// Delete a group mapping rule.
    pub(super) fn delete_group_mapping_rule(
        &self,
        row: &CheckedRow<GroupMappingRule>,
    ) -> Result<(), ConfigDbError> {
        let id = row.id();
        let rows = self
            .conn
            .execute("DELETE FROM group_mapping_rules WHERE id = ?1", params![id])?;
        if rows == 0 {
            return Err(ConfigDbError::NotFound(AdminEntity::MappingRule));
        }
        Ok(())
    }

    // ── External Identities ──

    /// List all external identities.
    pub fn list_external_identities(&self) -> Result<Vec<ExternalIdentity>, ConfigDbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, user_id, provider_id, external_sub, email, display_name, \
             last_login, raw_claims, created_at, email_verified, issuer \
             FROM external_identities ORDER BY id ASC",
        )?;
        let identities = stmt
            .query_map([], Self::external_identity_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(identities)
    }

    /// THE sign-in lookup: the link of this provider, issuer and subject. A
    /// link that another issuer made never matches.
    pub fn find_external_identity(
        &self,
        subject: &SignInSubject,
    ) -> Result<Option<ExternalIdentity>, ConfigDbError> {
        let result = self
            .conn
            .query_row(
                "SELECT id, user_id, provider_id, external_sub, email, display_name, \
                 last_login, raw_claims, created_at, email_verified, issuer \
                 FROM external_identities \
                 WHERE provider_id = ?1 AND issuer = ?2 AND external_sub = ?3",
                params![subject.provider_id, subject.issuer.as_str(), subject.sub],
                Self::external_identity_from_row,
            )
            .optional()?;
        Ok(result)
    }

    /// The link of this provider's CURRENT issuer and `sub`, for unit tests.
    #[cfg(test)]
    pub(crate) fn find_link_for_tests(
        &self,
        provider_id: i64,
        sub: &str,
    ) -> Result<Option<ExternalIdentity>, ConfigDbError> {
        let subject = SignInSubject {
            provider_id,
            issuer: self.get_auth_provider(provider_id)?.issuer(),
            sub: sub.to_string(),
        };
        self.find_external_identity(&subject)
    }

    /// A link under the provider's current issuer, for unit tests.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn create_external_identity(
        &self,
        user_id: i64,
        provider_id: i64,
        external_sub: &str,
        email: Option<&str>,
        display_name: Option<&str>,
        raw_claims: Option<&serde_json::Value>,
        email_verified: bool,
    ) -> Result<ExternalIdentity, ConfigDbError> {
        let issuer = self.get_auth_provider(provider_id)?.issuer();
        let id = Self::insert_external_identity(
            &self.conn,
            user_id,
            provider_id,
            &issuer,
            external_sub,
            email,
            display_name,
            raw_claims,
            email_verified,
            LoginStamp::Now,
        )?;
        self.get_external_identity(id)
    }

    /// The INSERT of [`Self::create_external_identity`] on `conn` (a caller's
    /// transaction or the plain connection). Returns the new identity id.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn insert_external_identity(
        conn: &rusqlite::Connection,
        user_id: i64,
        provider_id: i64,
        issuer: &IssuerId,
        external_sub: &str,
        email: Option<&str>,
        display_name: Option<&str>,
        raw_claims: Option<&serde_json::Value>,
        email_verified: bool,
        stamp: LoginStamp<'_>,
    ) -> Result<i64, ConfigDbError> {
        let claims_json: Option<String> =
            raw_claims.map(|v| serde_json::to_string(v).unwrap_or_default());
        let (now, kept) = match stamp {
            LoginStamp::Now => (true, None),
            LoginStamp::Restored(text) => (false, text.filter(|t| is_login_stamp(t))),
        };
        // A restored stamp later than now is no stamp: it would win every merge.
        conn.execute(
            "INSERT INTO external_identities (user_id, provider_id, external_sub, email, \
             display_name, last_login, raw_claims, email_verified, issuer) \
             VALUES (?1, ?2, ?3, ?4, ?5, CASE WHEN ?8 THEN datetime('now') \
             WHEN ?9 <= datetime('now') THEN ?9 END, ?6, ?7, ?10)",
            params![
                user_id,
                provider_id,
                external_sub,
                email,
                display_name,
                claims_json,
                email_verified as i64,
                now,
                kept,
                issuer.as_str(),
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// Update an external identity (on returning login).
    pub fn update_external_identity(
        &self,
        id: i64,
        email: Option<&str>,
        display_name: Option<&str>,
        raw_claims: Option<&serde_json::Value>,
        email_verified: bool,
    ) -> Result<ExternalIdentity, ConfigDbError> {
        let claims_json: Option<String> =
            raw_claims.map(|v| serde_json::to_string(v).unwrap_or_default());
        self.conn.execute(
            "UPDATE external_identities SET email = ?1, display_name = ?2, \
             last_login = datetime('now'), raw_claims = ?3, email_verified = ?5 WHERE id = ?4",
            params![email, display_name, claims_json, id, email_verified as i64],
        )?;
        self.get_external_identity(id)
    }

    /// Get external identities for a specific user.
    pub fn get_external_identities_for_user(
        &self,
        user_id: i64,
    ) -> Result<Vec<ExternalIdentity>, ConfigDbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, user_id, provider_id, external_sub, email, display_name, \
             last_login, raw_claims, created_at, email_verified, issuer \
             FROM external_identities WHERE user_id = ?1",
        )?;
        let identities = stmt
            .query_map(params![user_id], Self::external_identity_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(identities)
    }

    fn get_external_identity(&self, id: i64) -> Result<ExternalIdentity, ConfigDbError> {
        self.conn
            .query_row(
                "SELECT id, user_id, provider_id, external_sub, email, display_name, \
                 last_login, raw_claims, created_at, email_verified, issuer \
                 FROM external_identities WHERE id = ?1",
                params![id],
                Self::external_identity_from_row,
            )
            .map_err(|e| match super::classify_sqlite_error(&e) {
                super::SqliteErrorClass::NotFound => {
                    ConfigDbError::NotFound(AdminEntity::ExternalIdentity)
                }
                _ => ConfigDbError::Sqlite(e),
            })
    }

    fn external_identity_from_row(row: &rusqlite::Row) -> rusqlite::Result<ExternalIdentity> {
        let raw_claims: Option<serde_json::Value> = row
            .get::<_, Option<String>>(7)?
            .and_then(|s| serde_json::from_str(&s).ok());
        Ok(ExternalIdentity {
            id: row.get(0)?,
            user_id: row.get(1)?,
            provider_id: row.get(2)?,
            external_sub: row.get(3)?,
            email: row.get(4)?,
            display_name: row.get(5)?,
            last_login: row.get(6)?,
            raw_claims,
            created_at: row.get(8)?,
            email_verified: row.get::<_, i64>(9)? != 0,
            issuer: row.get(10)?,
        })
    }

    /// Create a user with auth_source set to "external" (auto-provisioned via OAuth).
    pub(super) fn create_external_user(
        &self,
        name: &str,
        access_key_id: &str,
        secret_access_key: &str,
    ) -> Result<crate::iam::IamUser, ConfigDbError> {
        let tx = self.savepoint()?;
        let user_id = Self::insert_external_user(&tx, name, access_key_id, secret_access_key)?;
        tx.commit()?;
        self.get_user_by_id(user_id)
    }

    /// The INSERT of [`Self::create_external_user`], inside the caller's
    /// transaction. Returns the new user id.
    fn insert_external_user(
        tx: &rusqlite::Connection,
        name: &str,
        access_key_id: &str,
        secret_access_key: &str,
    ) -> Result<i64, ConfigDbError> {
        crate::iam::UsableSecret::new(secret_access_key)?;
        // The IdP controls `name` (many let the user edit it), and user names
        // are unique: a name in use gets a suffix instead of another user's
        // `${iam:username}` prefix. The suffix comes from the new access key,
        // not a counter, so two nodes that provision one name at the same
        // time pick different names (a counter gives both `name-2`).
        let taken: std::collections::HashSet<String> = tx
            .prepare("SELECT name FROM users")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let name = if taken.contains(name) {
            super::iam_merge::access_key_suffixed_name(name, access_key_id, |c| taken.contains(c))
        } else {
            name.to_string()
        };
        tx.execute(
            "INSERT INTO users (name, access_key_id, secret_access_key, enabled, auth_source) \
             VALUES (?1, ?2, ?3, 1, 'external')",
            params![name, access_key_id, secret_access_key],
        )?;
        Ok(tx.last_insert_rowid())
    }

    /// First sign-in of a link key: the user and its link as one unit. The user
    /// takes `ext_uid` of the key and `ext_name(display, uid)`, so every node makes
    /// the same row. A row that already holds the uid is the person's row: an
    /// external row with no link is linked again (re-attach); any other holder,
    /// and a name that another row holds, refuses (`Refused`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn provision_external_user(
        &self,
        display: &str,
        access_key_id: &str,
        secret_access_key: &str,
        subject: &SignInSubject,
        email: Option<&str>,
        display_name: Option<&str>,
        raw_claims: Option<&serde_json::Value>,
        email_verified: bool,
    ) -> Result<(crate::iam::IamUser, ExternalIdentity), ConfigDbError> {
        // A dropped `tx` (any `?` below) rolls every write back.
        let tx = self.savepoint()?;
        let provider_uid: Option<String> = tx.query_row(
            "SELECT uid FROM auth_providers WHERE id = ?1",
            params![subject.provider_id],
            |r| r.get(0),
        )?;
        let provider_uid = provider_uid.ok_or_else(|| {
            ConfigDbError::Refused("the sign-in provider has no sync identity".into())
        })?;
        let uid = super::iam_merge::ext_uid(&provider_uid, subject.issuer.as_str(), &subject.sub);
        let holder: Option<(i64, String, String)> = tx
            .query_row(
                "SELECT id, auth_source, access_key_id FROM users WHERE uid = ?1",
                params![uid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let user_id = match holder {
            None => {
                Self::insert_signed_in_user(&tx, &uid, display, access_key_id, secret_access_key)?
            }
            // A stand-in key is replaced by the caller, after its disabled check.
            Some((id, source, _)) => {
                let links: i64 = tx.query_row(
                    "SELECT count(*) FROM external_identities WHERE user_id = ?1",
                    params![id],
                    |r| r.get(0),
                )?;
                if source != "external" || links > 0 {
                    return Err(ConfigDbError::Refused(format!(
                        "user id {id} holds the identity of this sign-in"
                    )));
                }
                id
            }
        };
        let ident_id = Self::insert_external_identity(
            &tx,
            user_id,
            subject.provider_id,
            &subject.issuer,
            &subject.sub,
            email,
            display_name,
            raw_claims,
            email_verified,
            LoginStamp::Now,
        )?;
        tx.commit()?;
        Ok((
            self.get_user_by_id(user_id)?,
            self.get_external_identity(ident_id)?,
        ))
    }

    /// The INSERT of a user that a sign-in creates, with its uid and tagged name.
    fn insert_signed_in_user(
        tx: &rusqlite::Connection,
        uid: &str,
        display: &str,
        access_key_id: &str,
        secret_access_key: &str,
    ) -> Result<i64, ConfigDbError> {
        crate::iam::UsableSecret::new(secret_access_key)?;
        let name = super::iam_merge::ext_name(display, uid);
        let taken: bool = tx.query_row(
            "SELECT count(*) > 0 FROM users WHERE name = ?1",
            params![name],
            |r| r.get(0),
        )?;
        if taken {
            return Err(ConfigDbError::Refused(format!(
                "another user holds the name {name}"
            )));
        }
        tx.execute(
            "INSERT INTO users (uid, name, access_key_id, secret_access_key, enabled, auth_source) \
             VALUES (?1, ?2, ?3, ?4, 1, 'external')",
            params![uid, name, access_key_id, secret_access_key],
        )?;
        Ok(tx.last_insert_rowid())
    }

    /// A user's stand-in key (it authenticates nothing) gets the new pair.
    fn replace_key_in(
        tx: &rusqlite::Connection,
        user_id: i64,
        access_key_id: &str,
        secret_access_key: &str,
    ) -> Result<(), ConfigDbError> {
        crate::iam::UsableSecret::new(secret_access_key)?;
        tx.execute(
            "UPDATE users SET access_key_id = ?1, secret_access_key = ?2 WHERE id = ?3",
            params![access_key_id, secret_access_key, user_id],
        )?;
        Ok(())
    }

    /// A sign-in of a user whose key is a stand-in: the user gets the new pair,
    /// and `enabled` stays as it is. `false` when the key is not a stand-in.
    pub(super) fn replace_stand_in_key(
        &self,
        user_id: i64,
        access_key_id: &str,
        secret_access_key: &str,
    ) -> Result<bool, ConfigDbError> {
        let key = self.get_user_by_id(user_id)?.access_key_id;
        if !crate::iam::keygen::is_stand_in_key(&key) {
            return Ok(false);
        }
        let tx = self.savepoint()?;
        Self::replace_key_in(&tx, user_id, access_key_id, secret_access_key)?;
        tx.commit()?;
        Ok(true)
    }

    /// Add the groups of a sign-in as `sign-in` memberships; a row that exists stays as it is.
    pub(super) fn add_sign_in_memberships(
        &self,
        user_id: i64,
        group_ids: &[i64],
    ) -> Result<(), ConfigDbError> {
        let tx = self.savepoint()?;
        for &gid in group_ids {
            tx.execute(
                "INSERT OR IGNORE INTO group_members (group_id, user_id, origin) \
                 VALUES (?1, ?2, 'sign-in')",
                params![gid, user_id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stored provider name outside the rule (a row of an older release) is
    /// named by the refusal, and no read of the rows takes it.
    #[test]
    fn a_stored_provider_name_outside_the_rule_is_refused() {
        let db = ConfigDb::in_memory("pw").unwrap();
        db.conn
            .execute(
                "INSERT INTO auth_providers (name, provider_type) VALUES ('corp', 'oidc')",
                [],
            )
            .unwrap();
        assert_eq!(db.provider_name_refusal().unwrap(), None);
        db.conn
            .execute(
                "INSERT INTO auth_providers (name, provider_type) VALUES ('a:b', 'oidc')",
                [],
            )
            .unwrap();
        let why = db.provider_name_refusal().unwrap().expect("refused");
        assert!(
            why.starts_with(
                "the config DB holds the authentication provider \"a:b\" (id 2): \
                 The authentication provider name \"a:b\" can contain only letters"
            ),
            "{why}"
        );
        assert!(db.load_auth_providers().is_err());
        assert!(db.get_auth_provider(2).is_err());
    }

    /// B030: `{"provider_id": null}` clears the provider scope ("All
    /// providers"); an absent field keeps it.
    #[test]
    fn mapping_rule_update_null_provider_clears_the_scope() {
        let clear: UpdateMappingRuleRequest =
            serde_json::from_str(r#"{"provider_id":null}"#).unwrap();
        assert_eq!(clear.provider_id, Some(None), "null was read as absent");
        let keep: UpdateMappingRuleRequest = serde_json::from_str("{}").unwrap();
        assert_eq!(keep.provider_id, None);
        let set: UpdateMappingRuleRequest = serde_json::from_str(r#"{"provider_id":3}"#).unwrap();
        assert_eq!(set.provider_id, Some(Some(3)));
    }
    use crate::config_db::ConfigDb;

    fn no_change() -> UpdateAuthProviderRequest {
        UpdateAuthProviderRequest {
            name: None,
            provider_type: None,
            enabled: None,
            priority: None,
            display_name: None,
            client_id: None,
            client_secret: None,
            issuer_url: None,
            scopes: None,
            extra_config: None,
            keep_links: false,
        }
    }

    /// A row that an older release stored with an unknown `extra_config` key
    /// loads refused (narrow readers), shows the key, and a write that does
    /// not replace the settings keeps the refusal.
    #[test]
    fn a_stored_unknown_extra_config_key_loads_refused_and_stays_refused() {
        let db = ConfigDb::in_memory("test-pass").unwrap();
        let p = db.create_auth_provider(&make_provider_req("corp")).unwrap();
        let stored = r#"{"provision_unmapped":true,"require_email_verified":false,"allowed_domains":["example.com"]}"#;
        db.conn
            .execute(
                "UPDATE auth_providers SET extra_config = ?1 WHERE id = ?2",
                params![stored, p.id],
            )
            .unwrap();
        let loaded = db.get_auth_provider(p.id).unwrap();
        let settings = loaded.extra_config.as_ref().unwrap();
        let why = settings.refusal().expect("refused");
        assert!(why.contains("allowed_domains"), "{why}");
        assert!(!settings.provision_unmapped(), "narrow default");
        assert!(settings.require_email_verified(), "narrow default");
        let shown = serde_json::to_value(&loaded).unwrap();
        assert_eq!(shown["extra_config"]["allowed_domains"][0], "example.com");
        // The other providers and the list still load.
        assert_eq!(db.load_auth_providers().unwrap().len(), 1);

        // A write that keeps the settings (a new secret) keeps the stored text.
        let mut keep = no_change();
        keep.client_secret = Some("new".into());
        db.update_auth_provider(&CheckedRow::for_tests(p.id), &keep)
            .unwrap();
        let text: String = db
            .conn
            .query_row(
                "SELECT extra_config FROM auth_providers WHERE id = ?1",
                params![p.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(text, stored);
        // New valid settings end the refusal.
        let mut fix = no_change();
        fix.extra_config = Some(ProviderSettings::default());
        let fixed = db
            .update_auth_provider(&CheckedRow::for_tests(p.id), &fix)
            .unwrap();
        assert_eq!(fixed.extra_config.unwrap().refusal(), None);
    }

    #[test]
    fn test_auth_provider_crud() {
        let db = ConfigDb::in_memory("test-pass").unwrap();

        // Create
        let mut req = make_provider_req("google-corp");
        req.priority = 10;
        req.display_name = Some("Google Workspace".into());
        let provider = db.create_auth_provider(&req).unwrap();
        assert_eq!(provider.name, "google-corp");
        assert_eq!(provider.provider_type, "oidc");
        assert!(provider.enabled);
        assert_eq!(provider.display_name.as_deref(), Some("Google Workspace"));

        // Load all
        let providers = db.load_auth_providers().unwrap();
        assert_eq!(providers.len(), 1);

        // Get by name
        let found = db
            .get_auth_provider_by_name("google-corp")
            .unwrap()
            .unwrap();
        assert_eq!(found.id, provider.id);

        // Update
        let update = UpdateAuthProviderRequest {
            name: None,
            provider_type: None,
            enabled: Some(false),
            priority: None,
            display_name: Some("Google (disabled)".into()),
            client_id: None,
            client_secret: None,
            issuer_url: None,
            scopes: None,
            extra_config: None,
            keep_links: false,
        };
        let updated = db
            .update_auth_provider(&CheckedRow::for_tests(provider.id), &update)
            .unwrap();
        assert!(!updated.enabled);
        assert_eq!(updated.display_name.as_deref(), Some("Google (disabled)"));

        // An empty display name clears it (the GUI sends "" for a cleared
        // field); an absent one keeps it.
        let clear = UpdateAuthProviderRequest {
            display_name: Some(String::new()),
            ..no_change()
        };
        let cleared = db
            .update_auth_provider(&CheckedRow::for_tests(provider.id), &clear)
            .unwrap();
        assert_eq!(cleared.display_name, None);

        // Delete
        db.delete_auth_provider(&CheckedDelete::for_tests(provider.id))
            .unwrap();
        let providers = db.load_auth_providers().unwrap();
        assert!(providers.is_empty());
    }

    #[test]
    fn test_group_mapping_rule_crud() {
        let db = ConfigDb::in_memory("test-pass").unwrap();

        // Need a group first
        let group = db.create_group("employees", "All employees", &[]).unwrap();

        // Create rule
        let req = CreateMappingRuleRequest {
            provider_id: None,
            priority: 10,
            match_type: "email_domain".into(),
            match_field: "email".into(),
            match_value: "company.com".into(),
            group_id: group.id,
        };
        let rule = db.create_group_mapping_rule(&req).unwrap();
        assert_eq!(rule.match_type, "email_domain");
        assert_eq!(rule.match_value, "company.com");
        assert_eq!(rule.group_id, group.id);
        assert!(rule.provider_id.is_none());

        // Load all
        let rules = db.load_group_mapping_rules().unwrap();
        assert_eq!(rules.len(), 1);

        // Update
        let update = UpdateMappingRuleRequest {
            provider_id: None,
            priority: Some(20),
            match_type: None,
            match_field: None,
            match_value: Some("newcorp.com".into()),
            group_id: None,
        };
        let updated = db
            .update_group_mapping_rule(&CheckedRow::for_tests(rule.id), &update)
            .unwrap();
        assert_eq!(updated.priority, 20);
        assert_eq!(updated.match_value, "newcorp.com");

        // Delete
        db.delete_group_mapping_rule(&CheckedRow::for_tests(rule.id))
            .unwrap();
        let rules = db.load_group_mapping_rules().unwrap();
        assert!(rules.is_empty());
    }

    #[test]
    fn a_rule_that_names_a_missing_group_or_provider_gets_that_entity_404() {
        let db = ConfigDb::in_memory("test-pass").unwrap();
        let group = db.create_group("g", "", &[]).unwrap();
        let make = |provider_id, group_id| CreateMappingRuleRequest {
            provider_id,
            priority: 0,
            match_type: "email_domain".into(),
            match_field: "email".into(),
            match_value: "x.io".into(),
            group_id,
        };
        let err = db.create_group_mapping_rule(&make(None, group.id + 99));
        assert!(
            matches!(err, Err(ConfigDbError::NotFound(AdminEntity::Group))),
            "{err:?}"
        );
        let err = db.create_group_mapping_rule(&make(Some(77), group.id));
        assert!(
            matches!(err, Err(ConfigDbError::NotFound(AdminEntity::Provider))),
            "{err:?}"
        );
        let rule = db.create_group_mapping_rule(&make(None, group.id)).unwrap();
        let to_group = UpdateMappingRuleRequest {
            provider_id: None,
            priority: None,
            match_type: None,
            match_field: None,
            match_value: None,
            group_id: Some(group.id + 99),
        };
        let err = db.update_group_mapping_rule(&CheckedRow::for_tests(rule.id), &to_group);
        assert!(
            matches!(err, Err(ConfigDbError::NotFound(AdminEntity::Group))),
            "{err:?}"
        );
        let to_provider = UpdateMappingRuleRequest {
            provider_id: Some(Some(77)),
            group_id: None,
            ..to_group
        };
        let err = db.update_group_mapping_rule(&CheckedRow::for_tests(rule.id), &to_provider);
        assert!(
            matches!(err, Err(ConfigDbError::NotFound(AdminEntity::Provider))),
            "{err:?}"
        );
    }

    #[test]
    fn test_mapping_rule_cascades_on_group_delete() {
        let db = ConfigDb::in_memory("test-pass").unwrap();
        let group = db.create_group("temp-group", "", &[]).unwrap();

        let req = CreateMappingRuleRequest {
            provider_id: None,
            priority: 0,
            match_type: "email_domain".into(),
            match_field: "email".into(),
            match_value: "example.com".into(),
            group_id: group.id,
        };
        db.create_group_mapping_rule(&req).unwrap();

        // Delete group — rule should cascade
        db.delete_group(&CheckedDelete::for_tests(group.id))
            .unwrap();
        let rules = db.load_group_mapping_rules().unwrap();
        assert!(rules.is_empty());
    }

    #[test]
    fn test_external_identity_crud() {
        let db = ConfigDb::in_memory("test-pass").unwrap();

        // Create a local user and provider first
        let user = db
            .create_user("alice", "AKALICE1", "secret", true, &[])
            .unwrap();

        let provider = db
            .create_auth_provider(&make_provider_req("google"))
            .unwrap();

        // Create identity
        let claims = serde_json::json!({"email": "alice@company.com", "sub": "google-123"});
        let identity = db
            .create_external_identity(
                user.id,
                provider.id,
                "google-123",
                Some("alice@company.com"),
                Some("Alice"),
                Some(&claims),
                true,
            )
            .unwrap();
        assert_eq!(identity.external_sub, "google-123");
        assert_eq!(identity.email.as_deref(), Some("alice@company.com"));

        // Find by provider + sub
        let found = db.find_link_for_tests(provider.id, "google-123").unwrap();
        assert!(found.is_some());
        assert_eq!(found.unwrap().user_id, user.id);

        // Not found
        let missing = db.find_link_for_tests(provider.id, "unknown-sub").unwrap();
        assert!(missing.is_none());

        // Update
        let updated = db
            .update_external_identity(
                identity.id,
                Some("alice@newcorp.com"),
                Some("Alice N"),
                None,
                true,
            )
            .unwrap();
        assert_eq!(updated.email.as_deref(), Some("alice@newcorp.com"));

        // List all
        let all = db.list_external_identities().unwrap();
        assert_eq!(all.len(), 1);

        // Get for user
        let for_user = db.get_external_identities_for_user(user.id).unwrap();
        assert_eq!(for_user.len(), 1);
    }

    /// A returning login that changes only the
    /// login-time columns needs no config sync upload.
    #[test]
    fn only_profile_changes_of_a_login_need_a_sync() {
        let db = ConfigDb::in_memory("test-pass").unwrap();
        let user = db.create_user("u", "AK1", "SK1", true, &[]).unwrap();
        let provider = db.create_auth_provider(&make_provider_req("okta")).unwrap();
        let id = db
            .create_external_identity(
                user.id,
                provider.id,
                "sub-x",
                Some("a@x.com"),
                Some("A"),
                None,
                true,
            )
            .unwrap();
        assert!(!id.login_changes_synced_fields(Some("a@x.com"), Some("A"), true));
        assert!(id.login_changes_synced_fields(Some("b@x.com"), Some("A"), true));
        assert!(id.login_changes_synced_fields(Some("a@x.com"), None, true));
        assert!(id.login_changes_synced_fields(Some("a@x.com"), Some("A"), false));
    }

    #[test]
    fn email_verified_round_trips_through_create_and_update() {
        // The M1 security fix depends on email_verified persisting: a re-sync
        // reads the STORED flag, so create/update/load must preserve it exactly.
        let db = ConfigDb::in_memory("test-pass").unwrap();
        let user = db.create_user("u", "AK1", "SK1", true, &[]).unwrap();
        let provider = db.create_auth_provider(&make_provider_req("okta")).unwrap();

        // Created unverified → stays unverified on read.
        let id = db
            .create_external_identity(user.id, provider.id, "sub-x", None, None, None, false)
            .unwrap();
        assert!(
            !id.email_verified,
            "created unverified must read back false"
        );
        assert!(!db.get_external_identity(id.id).unwrap().email_verified);
        assert!(!db.list_external_identities().unwrap()[0].email_verified);

        // A returning login that asserts a verified email flips it to true.
        let updated = db
            .update_external_identity(id.id, Some("a@x.com"), None, None, true)
            .unwrap();
        assert!(updated.email_verified, "update to verified must persist");
        assert!(db.get_external_identity(id.id).unwrap().email_verified);
    }

    #[test]
    fn test_external_identity_cascades_on_user_delete() {
        let db = ConfigDb::in_memory("test-pass").unwrap();

        let user = db
            .create_user("bob", "AKBOB001", "secret", true, &[])
            .unwrap();
        let provider = db.create_auth_provider(&make_provider_req("okta")).unwrap();

        db.create_external_identity(user.id, provider.id, "okta-456", None, None, None, true)
            .unwrap();

        // Delete user — identity should cascade
        db.delete_user(&CheckedDelete::for_tests(user.id)).unwrap();
        let identities = db.list_external_identities().unwrap();
        assert!(identities.is_empty());
    }

    /// A first login whose identity insert fails (here: the provider is
    /// gone) must not leave a user without an identity behind.
    #[test]
    fn a_failed_identity_insert_leaves_no_orphan_user() {
        let db = ConfigDb::in_memory("test-pass").unwrap();
        let r = db.provision_external_user(
            "alice",
            "AKALICE00001",
            "s",
            &SignInSubject {
                provider_id: 4242,
                issuer: IssuerId::parse("https://idp.example.com"),
                sub: "sub-a".into(),
            },
            None,
            None,
            None,
            true,
        );
        assert!(r.is_err(), "the identity insert must fail");
        assert!(
            db.load_users().unwrap().is_empty(),
            "an orphan user is left behind"
        );
    }

    #[test]
    fn test_create_external_user() {
        let db = ConfigDb::in_memory("test-pass").unwrap();

        let user = db
            .create_external_user("alice@company.com", "AKEXT001", "autogen-secret")
            .unwrap();
        assert_eq!(user.auth_source, "external");
        assert_eq!(user.name, "alice@company.com");
        assert!(user.enabled);
    }

    // ── Edge case tests ──

    fn make_provider_req(name: &str) -> CreateAuthProviderRequest {
        CreateAuthProviderRequest {
            name: name.parse().unwrap(),
            provider_type: "oidc".into(),
            enabled: true,
            priority: 0,
            display_name: None,
            client_id: Some("cid".into()),
            client_secret: Some("csec".into()),
            issuer_url: Some("https://issuer.example.com".into()),
            scopes: "openid".into(),
            extra_config: None,
        }
    }

    #[test]
    fn a_destination_ignores_an_empty_setting() {
        let none = Destination::new("oidc", None, None);
        assert_eq!(
            none,
            Destination::new("oidc", Some(""), Some(&ProviderSettings::default()))
        );
        assert_eq!(
            none,
            Destination::new(
                "oidc",
                None,
                Some(&ProviderSettings::of(
                    serde_json::json!({"allow_local": null})
                ))
            )
        );
        assert_ne!(none, Destination::new("oidc", Some("https://a"), None));
        assert_ne!(none, Destination::new("github", None, None));
        assert_ne!(
            none,
            Destination::new(
                "oidc",
                None,
                Some(&ProviderSettings::of(
                    serde_json::json!({"allow_local": true})
                ))
            )
        );
    }

    /// THE rule: a stored secret never follows a new destination.
    #[test]
    fn an_update_that_moves_the_destination_clears_the_secret_unless_a_new_one_comes() {
        let db = ConfigDb::in_memory("test-pass").unwrap();
        let p = db.create_auth_provider(&make_provider_req("dest")).unwrap();
        let secret = |db: &ConfigDb| db.get_auth_provider(p.id).unwrap().client_secret;
        let with = |f: &dyn Fn(&mut UpdateAuthProviderRequest)| {
            let mut r = no_change();
            f(&mut r);
            r
        };
        // Moves nothing: the secret stays.
        for r in [
            with(&|r| r.name = Some("renamed".parse().unwrap())),
            with(&|r| r.scopes = Some("openid email".into())),
            with(&|r| r.client_id = Some("other-id".into())),
            with(&|r| r.issuer_url = Some("https://issuer.example.com".into())),
            with(&|r| r.extra_config = Some(ProviderSettings::default())),
        ] {
            db.update_auth_provider(&CheckedRow::for_tests(p.id), &r)
                .unwrap();
            assert_eq!(secret(&db).as_deref(), Some("csec"));
        }
        // A new issuer with a new secret: the new secret.
        db.update_auth_provider(
            &CheckedRow::for_tests(p.id),
            &with(&|r| {
                r.issuer_url = Some("https://b.example.com".into());
                r.client_secret = Some("fresh".into());
            }),
        )
        .unwrap();
        assert_eq!(secret(&db).as_deref(), Some("fresh"));
        // A new issuer alone, a new type alone, a new policy alone: no secret.
        for r in [
            with(&|r| r.issuer_url = Some("https://c.example.com".into())),
            with(&|r| r.provider_type = Some("oidc-other".into())),
            with(&|r| {
                r.extra_config = Some(ProviderSettings::of(
                    serde_json::json!({"allow_local": true}),
                ))
            }),
        ] {
            db.update_auth_provider(
                &CheckedRow::for_tests(p.id),
                &with(&|x| x.client_secret = Some("again".into())),
            )
            .unwrap();
            db.update_auth_provider(&CheckedRow::for_tests(p.id), &r)
                .unwrap();
            assert_eq!(secret(&db), None, "{r:?}");
        }
    }

    #[test]
    fn test_duplicate_provider_name_rejected() {
        let db = ConfigDb::in_memory("test-pass").unwrap();
        db.create_auth_provider(&make_provider_req("google"))
            .unwrap();
        let result = db.create_auth_provider(&make_provider_req("google"));
        assert!(result.is_err(), "Duplicate provider name should fail");
    }

    #[test]
    fn test_delete_nonexistent_provider() {
        let db = ConfigDb::in_memory("test-pass").unwrap();
        let result = db.delete_auth_provider(&CheckedDelete::for_tests(99999));
        assert!(
            matches!(result, Err(crate::config_db::ConfigDbError::NotFound(_))),
            "Delete nonexistent provider should return NotFound"
        );
    }

    #[test]
    fn test_delete_nonexistent_mapping_rule() {
        let db = ConfigDb::in_memory("test-pass").unwrap();
        let result = db.delete_group_mapping_rule(&CheckedRow::for_tests(99999));
        assert!(matches!(
            result,
            Err(crate::config_db::ConfigDbError::NotFound(_))
        ));
    }

    #[test]
    fn test_provider_cascade_to_mapping_rules() {
        let db = ConfigDb::in_memory("test-pass").unwrap();
        let provider = db.create_auth_provider(&make_provider_req("prov")).unwrap();
        let group = db.create_group("g", "", &[]).unwrap();

        db.create_group_mapping_rule(&CreateMappingRuleRequest {
            provider_id: Some(provider.id),
            priority: 0,
            match_type: "email_domain".into(),
            match_field: "email".into(),
            match_value: "co.com".into(),
            group_id: group.id,
        })
        .unwrap();

        // Delete provider — rule scoped to it should be cascade-deleted
        db.delete_auth_provider(&CheckedDelete::for_tests(provider.id))
            .unwrap();
        let rules = db.load_group_mapping_rules().unwrap();
        assert!(
            rules.is_empty(),
            "Mapping rules should cascade on provider delete"
        );
    }

    #[test]
    fn test_provider_cascade_to_external_identities() {
        let db = ConfigDb::in_memory("test-pass").unwrap();
        let provider = db.create_auth_provider(&make_provider_req("prov")).unwrap();
        let user = db.create_user("u", "AK1", "SK1", true, &[]).unwrap();

        db.create_external_identity(user.id, provider.id, "sub-1", None, None, None, true)
            .unwrap();

        db.delete_auth_provider(&CheckedDelete::for_tests(provider.id))
            .unwrap();
        let ids = db.list_external_identities().unwrap();
        assert!(
            ids.is_empty(),
            "External identities should cascade on provider delete"
        );
    }

    #[test]
    fn test_external_identity_unique_constraint() {
        let db = ConfigDb::in_memory("test-pass").unwrap();
        let provider = db.create_auth_provider(&make_provider_req("prov")).unwrap();
        let user = db.create_user("u", "AK1", "SK1", true, &[]).unwrap();

        db.create_external_identity(user.id, provider.id, "sub-1", None, None, None, true)
            .unwrap();
        let result =
            db.create_external_identity(user.id, provider.id, "sub-1", None, None, None, true);
        assert!(
            result.is_err(),
            "Duplicate (provider_id, external_sub) should fail"
        );
    }

    #[test]
    fn test_update_provider_preserves_unmodified_fields() {
        let db = ConfigDb::in_memory("test-pass").unwrap();
        let mut req = make_provider_req("prov");
        req.display_name = Some("Original Name".into());
        req.priority = 42;
        let created = db.create_auth_provider(&req).unwrap();

        // Update only enabled
        let updated = db
            .update_auth_provider(
                &CheckedRow::for_tests(created.id),
                &UpdateAuthProviderRequest {
                    name: None,
                    provider_type: None,
                    enabled: Some(false),
                    priority: None,
                    display_name: None,
                    client_id: None,
                    client_secret: None,
                    issuer_url: None,
                    scopes: None,
                    extra_config: None,
                    keep_links: false,
                },
            )
            .unwrap();

        assert!(!updated.enabled);
        assert_eq!(updated.display_name.as_deref(), Some("Original Name"));
        assert_eq!(updated.priority, 42);
        assert_eq!(updated.client_id.as_deref(), Some("cid"));
    }

    #[test]
    fn test_load_providers_ordered_by_priority() {
        let db = ConfigDb::in_memory("test-pass").unwrap();

        let mut r1 = make_provider_req("low");
        r1.priority = 1;
        let mut r2 = make_provider_req("high");
        r2.priority = 10;
        let mut r3 = make_provider_req("mid");
        r3.priority = 5;

        db.create_auth_provider(&r1).unwrap();
        db.create_auth_provider(&r2).unwrap();
        db.create_auth_provider(&r3).unwrap();

        let providers = db.load_auth_providers().unwrap();
        assert_eq!(providers.len(), 3);
        assert_eq!(providers[0].name, "high"); // priority 10 first (DESC)
        assert_eq!(providers[1].name, "mid"); // priority 5
        assert_eq!(providers[2].name, "low"); // priority 1
    }

    #[test]
    fn test_auth_source_default_local_for_normal_users() {
        let db = ConfigDb::in_memory("test-pass").unwrap();
        let user = db.create_user("normal", "AK1", "SK1", true, &[]).unwrap();
        assert_eq!(user.auth_source, "local");
    }

    /// A sign-in adds its groups and keeps every row that exists, with its origin.
    #[test]
    fn sign_in_memberships_only_add_and_keep_admin_rows() {
        let db = ConfigDb::in_memory("test-pass").unwrap();
        let user = db
            .create_user("carol", "AKCAROL1", "secret", true, &[])
            .unwrap();
        let g1 = db.create_group("group-a", "", &[]).unwrap();
        let g2 = db.create_group("group-b", "", &[]).unwrap();
        db.add_user_to_group(g1.id, user.id).unwrap();
        db.add_sign_in_memberships(user.id, &[g1.id, g2.id])
            .unwrap();
        db.add_sign_in_memberships(user.id, &[]).unwrap();
        let origins: Vec<(i64, String)> = db
            .conn
            .prepare("SELECT group_id, origin FROM group_members ORDER BY group_id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            origins,
            vec![(g1.id, "admin".into()), (g2.id, "sign-in".into())]
        );
        // An admin add takes over a sign-in row.
        db.add_user_to_group(g2.id, user.id).unwrap();
        let n: i64 = db
            .conn
            .query_row(
                "SELECT count(*) FROM group_members WHERE origin = 'admin'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 2);
    }
}
