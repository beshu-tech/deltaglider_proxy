// SPDX-License-Identifier: BUSL-1.1

//! The rules of the live config, as a run compares them with the rule it
//! started with. `config_apply::reconcile_job_rules` publishes them on the
//! jobs DB after every config apply and at boot.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::config::Config;
use crate::config_db::job_store::RuleKind;
use crate::config_sections::{LifecycleRule, ReplicationRule};

/// What a rule does, without its name, its schedule and its switch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleDefinition {
    pub(crate) body: String,
    /// The rule's own switch.
    pub(crate) enabled: bool,
    /// False while the kind's global switch is off.
    pub(crate) on: bool,
}

impl RuleDefinition {
    /// The definition of a rule that runs.
    pub(crate) fn replication(rule: &ReplicationRule) -> Self {
        Self::of(rule)
    }

    /// The definition of a rule that runs.
    pub(crate) fn lifecycle(rule: &LifecycleRule) -> Self {
        Self::of(rule)
    }

    /// Any definition, for a test of something else.
    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        Self {
            body: "test".into(),
            enabled: true,
            on: true,
        }
    }

    fn of(rule: &impl serde::Serialize) -> Self {
        let mut v = serde_json::to_value(rule).expect("a rule serializes");
        let mut enabled = true;
        if let Some(o) = v.as_object_mut() {
            o.remove("name");
            o.remove("interval");
            enabled = o.remove("enabled") != Some(serde_json::Value::Bool(false));
        }
        Self {
            body: v.to_string(),
            enabled,
            on: true,
        }
    }
}

/// A shared set of rules.
#[derive(Debug, Clone, Default)]
pub struct RuleSet(Arc<parking_lot::RwLock<BTreeSet<(&'static str, String)>>>);

impl RuleSet {
    pub(crate) fn insert(&self, kind: RuleKind, name: &str) {
        self.0.write().insert((kind.as_str(), name.to_string()));
    }

    pub(crate) fn remove(&self, kind: RuleKind, name: &str) {
        self.0.write().remove(&(kind.as_str(), name.to_string()));
    }

    pub(crate) fn has(&self, kind: RuleKind, name: &str) -> bool {
        self.0.read().contains(&(kind.as_str(), name.to_string()))
    }
}

/// A rule that keeps what it does and gets another name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rename {
    pub kind: RuleKind,
    pub from: String,
    pub to: String,
    /// Another rule had the name `to`, and it did not move on.
    pub replaces: bool,
    /// The new config also has a rule `from`, which does something else.
    pub stays: bool,
}

/// Every rule of the live config by kind and name.
#[derive(Debug, Clone, Default)]
pub struct LiveRules(BTreeMap<(&'static str, String), RuleDefinition>);

impl LiveRules {
    pub(crate) fn of<'a>(
        rules: impl IntoIterator<Item = (RuleKind, &'a str, RuleDefinition)>,
    ) -> Self {
        Self(
            rules
                .into_iter()
                .map(|(kind, name, d)| ((kind.as_str(), name.to_string()), d))
                .collect(),
        )
    }

    pub(crate) fn of_config(cfg: &Config) -> Self {
        let switched = |d: RuleDefinition, on: bool| RuleDefinition { on, ..d };
        let repl = cfg.replication.rules.iter().map(|r| {
            let d = switched(RuleDefinition::replication(r), cfg.replication.enabled);
            (RuleKind::Replication, r.name.as_str(), d)
        });
        let lc = cfg.lifecycle.rules.iter().map(|r| {
            let d = switched(RuleDefinition::lifecycle(r), cfg.lifecycle.enabled);
            (RuleKind::Lifecycle, r.name.as_str(), d)
        });
        Self::of(repl.chain(lc))
    }

    /// The rules as the last reconcile of an earlier process kept them.
    pub(crate) fn remembered(db: &crate::config_db::JobsDb) -> Self {
        let kept = db.jobs().rules_remembered().unwrap_or_else(|e| {
            tracing::warn!("could not read the rules of the last run of the proxy: {e}");
            Vec::new()
        });
        let of = |body: &String| RuleDefinition {
            body: body.clone(),
            enabled: true,
            on: true,
        };
        Self::of(
            kept.iter()
                .map(|(k, name, body)| (*k, name.as_str(), of(body))),
        )
    }

    /// Every rule with its definition, to keep it.
    pub(crate) fn definitions(&self) -> impl Iterator<Item = (RuleKind, &str, &str)> {
        self.0.iter().filter_map(|((kind, name), d)| {
            Some((RuleKind::parse(kind)?, name.as_str(), d.body.as_str()))
        })
    }

    pub(crate) fn names(&self) -> Vec<(RuleKind, String)> {
        self.0
            .keys()
            .filter_map(|(kind, name)| Some((RuleKind::parse(kind)?, name.clone())))
            .collect()
    }

    /// A rule delete: it purges the rows itself, without a reconcile.
    pub(crate) fn forget(&mut self, kind: RuleKind, name: &str) {
        self.0.remove(&(kind.as_str(), name.to_string()));
    }

    pub(crate) fn has(&self, kind: RuleKind, name: &str) -> bool {
        self.0.contains_key(&(kind.as_str(), name.to_string()))
    }

    /// A hash of what the rule does: two instances can have different rules
    /// of one name. Empty without the rule.
    pub(crate) fn fingerprint(&self, kind: RuleKind, name: &str) -> String {
        use sha2::{Digest, Sha256};
        let rule = self.0.get(&(kind.as_str(), name.to_string()));
        rule.map_or(String::new(), |d| hex::encode(Sha256::digest(&d.body)))
    }

    /// Whether the live rule `name` still runs as `mine`.
    pub(crate) fn runs(&self, kind: RuleKind, name: &str, mine: &RuleDefinition) -> bool {
        self.0.get(&(kind.as_str(), name.to_string())) == Some(mine)
    }

    /// The rules that `new` has under another name: a name lost what it did,
    /// and one name got it. Names can be swapped. Two equal candidates are
    /// no rename.
    pub(crate) fn renames(&self, new: &Self) -> Vec<Rename> {
        type Entry<'a> = (&'a (&'static str, String), &'a str);
        fn only_in<'a>(a: &'a LiveRules, b: &LiveRules) -> Vec<Entry<'a>> {
            a.0.iter()
                .filter(|(k, d)| b.0.get(*k).is_none_or(|other| other.body != d.body))
                .map(|(k, d)| (k, d.body.as_str()))
                .collect()
        }
        let (gone, came) = (only_in(self, new), only_in(new, self));
        let same = |list: &[Entry<'_>], kind: &str, body: &str| -> Vec<String> {
            list.iter()
                .filter(|((k, _), b)| *k == kind && *b == body)
                .map(|((_, n), _)| n.clone())
                .collect()
        };
        let mut moves: Vec<Rename> = gone
            .iter()
            .filter_map(|((kind, from), body)| {
                let to = same(&came, kind, body);
                let unique = to.len() == 1 && same(&gone, kind, body).len() == 1;
                unique.then_some(())?;
                Some(Rename {
                    kind: RuleKind::parse(kind)?,
                    from: from.clone(),
                    to: to[0].clone(),
                    replaces: false,
                    stays: false,
                })
            })
            .collect();
        let moved: BTreeSet<_> = moves
            .iter()
            .map(|m| (m.kind.as_str(), m.from.clone()))
            .collect();
        let filled: BTreeSet<_> = moves
            .iter()
            .map(|m| (m.kind.as_str(), m.to.clone()))
            .collect();
        for m in &mut moves {
            m.stays =
                new.has(m.kind, &m.from) && !filled.contains(&(m.kind.as_str(), m.from.clone()));
            m.replaces =
                self.has(m.kind, &m.to) && !moved.contains(&(m.kind.as_str(), m.to.clone()));
        }
        moves
    }

    /// The rules that `new` no longer has.
    pub(crate) fn removed<'a>(&'a self, new: &'a Self) -> Vec<(RuleKind, &'a str)> {
        self.0
            .keys()
            .filter(|k| !new.0.contains_key(*k))
            .filter_map(|(kind, name)| Some((RuleKind::parse(kind)?, name.as_str())))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live(rules: &[(&str, &str)]) -> LiveRules {
        LiveRules::of(rules.iter().map(|(name, body)| {
            let d = RuleDefinition {
                body: body.to_string(),
                enabled: true,
                on: true,
            };
            (RuleKind::Lifecycle, *name, d)
        }))
    }

    #[test]
    fn a_rename_is_one_rule_gone_and_one_equal_rule_come() {
        let renames = |a: &[(&str, &str)], b: &[(&str, &str)]| {
            live(a)
                .renames(&live(b))
                .into_iter()
                .map(|m| format!("{}>{}{}", m.from, m.to, if m.replaces { "!" } else { "" }))
                .collect::<Vec<_>>()
        };
        assert_eq!(renames(&[("a", "x")], &[("b", "x")]), ["a>b"]);
        assert!(renames(&[("a", "x")], &[("b", "y")]).is_empty(), "edited");
        assert!(
            renames(&[("a", "x")], &[("a", "x"), ("b", "x")]).is_empty(),
            "a clone"
        );
        assert!(
            renames(&[("a", "x")], &[("b", "x"), ("c", "x")]).is_empty(),
            "two came"
        );
        assert!(
            renames(&[("a", "x"), ("b", "x")], &[("c", "x")]).is_empty(),
            "two went"
        );
        let (x, y) = (("a", "x"), ("b", "y"));
        assert_eq!(renames(&[x, y], &[("a", "y"), ("b", "x")]), ["a>b", "b>a"]);
        assert_eq!(renames(&[x, y], &[("b", "x"), ("c", "y")]), ["a>b", "b>c"]);
        assert_eq!(renames(&[x, y], &[("a", "y")]), ["b>a!"], "a went");
    }

    /// The schedule is no part of what a rule does; every other field is.
    #[test]
    fn a_definition_leaves_out_the_name_and_the_schedule() {
        let yaml = |name: &str, interval: &str, dest: &str| {
            let cfg = Config::from_yaml_str(&format!(
                "storage:\n  replication:\n    rules:\n    - name: {name}\n      interval: {interval}\n      source: {{bucket: releases}}\n      destination: {{bucket: {dest}}}\n"
            ))
            .unwrap();
            RuleDefinition::replication(&cfg.replication.rules[0])
        };
        assert_eq!(yaml("a", "1h", "downloads"), yaml("b", "2h", "downloads"));
        assert_ne!(yaml("a", "1h", "downloads"), yaml("a", "1h", "db-archive"));
    }
}
