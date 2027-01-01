// SPDX-License-Identifier: BUSL-1.1

//! Groups that mapping rules give: a pure function of this node's rules, its
//! enabled providers and each link's stored login facts, computed at every
//! read of the users. No row stores a mapped grant.

use std::collections::HashMap;

use rusqlite::params;
use serde::Serialize;

use super::{ConfigDb, ConfigDbError};
use crate::iam::external_auth::mapping::CompiledRules;
use crate::iam::external_auth::types::ExternalIdentityInfo;
use crate::iam::external_auth::IssuerId;

/// The groups that mapping rules give a user; only the config DB loader makes one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct MappedGroups(Vec<i64>);

impl MappedGroups {
    fn new(mut ids: Vec<i64>) -> Self {
        ids.sort_unstable();
        ids.dedup();
        Self(ids)
    }

    /// The group ids, sorted.
    pub fn ids(&self) -> &[i64] {
        &self.0
    }
}

/// One link's stored facts and whether its provider may give groups.
struct LinkFacts {
    user_id: i64,
    provider_id: i64,
    info: ExternalIdentityInfo,
}

impl ConfigDb {
    /// The links that may give groups: provider enabled, link of its current
    /// issuer, stored claims present. Fail closed: any other link gives none.
    fn live_link_facts(&self, user: Option<i64>) -> Result<Vec<LinkFacts>, ConfigDbError> {
        // A file before its upgrade (a test fixture) has no link issuer: no link gives groups.
        let version: i32 = self
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version < super::SCHEMA_VERSION {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(
            "SELECT e.user_id, e.provider_id, e.issuer, e.external_sub, e.email, \
             e.email_verified, e.display_name, e.raw_claims, p.issuer_url \
             FROM external_identities e JOIN auth_providers p ON p.id = e.provider_id \
             WHERE p.enabled = 1 AND (?1 IS NULL OR e.user_id = ?1)",
        )?;
        let rows = stmt.query_map(params![user], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, i64>(5)? != 0,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, Option<String>>(8)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (user_id, provider_id, issuer, sub, email, verified, name, claims, provider_iss) =
                row?;
            if IssuerId::parse(provider_iss.as_deref().unwrap_or_default()).as_str() != issuer {
                continue;
            }
            let Some(raw_claims) = claims.and_then(|c| serde_json::from_str(&c).ok()) else {
                continue;
            };
            out.push(LinkFacts {
                user_id,
                provider_id,
                info: ExternalIdentityInfo {
                    subject: sub,
                    email,
                    email_verified: verified,
                    name,
                    groups: Vec::new(),
                    raw_claims,
                },
            });
        }
        Ok(out)
    }

    /// The mapped groups of every user with a link that gives groups, by user id.
    pub(super) fn load_mapped_groups(&self) -> Result<HashMap<i64, MappedGroups>, ConfigDbError> {
        self.mapped_groups_for(None)
    }

    /// The mapped groups of one user under this node's current rules.
    pub fn mapped_groups_of(&self, user_id: i64) -> Result<MappedGroups, ConfigDbError> {
        Ok(self
            .mapped_groups_for(Some(user_id))?
            .remove(&user_id)
            .unwrap_or_default())
    }

    fn mapped_groups_for(
        &self,
        user: Option<i64>,
    ) -> Result<HashMap<i64, MappedGroups>, ConfigDbError> {
        let links = self.live_link_facts(user)?;
        if links.is_empty() {
            return Ok(HashMap::new());
        }
        let rules = CompiledRules::new(self.load_group_mapping_rules()?);
        let mut by_user: HashMap<i64, Vec<i64>> = HashMap::new();
        for link in &links {
            let groups = rules.groups_of(&link.info, link.provider_id);
            by_user.entry(link.user_id).or_default().extend(groups);
        }
        Ok(by_user
            .into_iter()
            .map(|(id, groups)| (id, MappedGroups::new(groups)))
            .filter(|(_, m)| !m.0.is_empty())
            .collect())
    }
}
