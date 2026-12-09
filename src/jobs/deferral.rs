// SPDX-License-Identifier: BUSL-1.1

//! Why a rule does not run now (node-local, in memory): a gate holds one of
//! its buckets or backends. The scheduler (and the replication event
//! consumer) record it; the rule's Jobs row shows it as `deferred` with the
//! reason (`detail.deferred`). A run that starts clears it.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::config_db::job_store::RuleKind;

type Key = (RuleKind, String);

static DEFERRED: Mutex<Option<HashMap<Key, String>>> = Mutex::new(None);

/// Record (or clear, with `None`) why `rule` does not run now. Returns
/// `true` when the state changed, so the caller logs once per change.
pub fn set(kind: RuleKind, rule: &str, reason: Option<String>) -> bool {
    let mut map = DEFERRED.lock().unwrap_or_else(|e| e.into_inner());
    let map = map.get_or_insert_with(HashMap::new);
    let key = (kind, rule.to_string());
    match reason {
        Some(reason) => map.insert(key, reason.clone()).as_ref() != Some(&reason),
        None => map.remove(&key).is_some(),
    }
}

/// Why `rule` does not run now, while it does not.
pub fn get(kind: RuleKind, rule: &str) -> Option<String> {
    DEFERRED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(&(kind, rule.to_string())).cloned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_deferral_changes_once_per_reason_and_per_kind() {
        let r = RuleKind::Replication;
        assert!(set(r, "defer-unit", Some("a".into())));
        assert!(!set(r, "defer-unit", Some("a".into())), "same reason");
        assert!(set(r, "defer-unit", Some("b".into())));
        assert_eq!(get(r, "defer-unit").as_deref(), Some("b"));
        assert_eq!(get(RuleKind::Lifecycle, "defer-unit"), None, "per kind");
        assert!(set(r, "defer-unit", None));
        assert!(!set(r, "defer-unit", None));
        assert_eq!(get(r, "defer-unit"), None);
    }
}
