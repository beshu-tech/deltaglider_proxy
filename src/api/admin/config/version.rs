// SPDX-License-Identifier: BUSL-1.1

//! Optimistic concurrency for the config write endpoints.
//!
//! A config version is a keyed hash of the runtime config: of one section
//! (section GET / PUT) or of the whole document (export / apply). The GET
//! endpoints return it as `ETag`; a write that sends `If-Match` with an
//! older version gets `409 Conflict` with the current version, so a second
//! browser tab cannot overwrite an edit it never saw. A write without
//! `If-Match` is not checked (scripts, the CLI).
//!
//! The version of the `advanced` section holds one hash per field, because
//! unrelated editors share that section: a PUT conflicts only when a field
//! that its patch names changed ([`Touched`]). The other sections have one
//! hash, because their fields depend on each other.
//!
//! The version is content-derived, so every mutation path (GUI, GitOps
//! apply, a background migrate flip, a restore) changes it without any
//! bookkeeping. The bootstrap password hash is left out: no config editor
//! can change it, and a password change must not 409 open tabs. The hash
//! covers the other secrets (a rotated key is a change), so
//! it is a MAC keyed with a key derived from the config DB key: the ETag
//! reveals nothing about the secrets, and it is stable across restarts.

use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use hmac::{Hmac, Mac};
use sha2::Sha256;

use super::SectionName;
use crate::config::Config;
use crate::config_sections::SectionedConfig;
use std::collections::BTreeMap;

/// The key the version hash is keyed with: derived from the config DB key
/// at startup ([`install_version_key`]), so it is the same on every boot of
/// one deployment (a tab left open across a restart gets no false
/// conflict) and on every instance that shares the DB key. It is never the
/// DB key itself, and the ETag is a MAC, so it reveals nothing about secret
/// values. Before installation (tests, no config DB), a random per-process
/// key.
static VERSION_KEY: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();

/// Pure: the version key for a config DB key (domain-separated HMAC).
fn derive_version_key(db_key: &str) -> [u8; 32] {
    let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(db_key.as_bytes())
        .expect("HMAC takes a key of any size");
    mac.update(crate::config_db::key::VERSION_KEY_LABEL);
    mac.finalize().into_bytes().into()
}

/// Install the version key, derived from the config DB key (startup, once).
pub fn install_version_key(db_key: &str) {
    let _ = VERSION_KEY.set(derive_version_key(db_key));
}

fn version_key() -> &'static [u8; 32] {
    VERSION_KEY.get_or_init(|| {
        use rand::Rng;
        let mut k = [0u8; 32];
        crate::security::os_rng().fill_bytes(&mut k);
        k
    })
}

/// THE content hash of a version: a MAC of `value`, whose maps are sorted.
/// `domain` keeps the versions of two kinds of content apart.
pub(in crate::api::admin) fn content_hash(domain: &str, value: &serde_json::Value) -> String {
    let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(version_key())
        .expect("HMAC takes a key of any size");
    mac.update(domain.as_bytes());
    mac.update(&serde_json::to_vec(value).unwrap_or_default());
    hex::encode(&mac.finalize().into_bytes()[..16])
}

/// The version of `section` of `cfg`, or of the whole document (`None`).
pub(super) fn config_version(cfg: &Config, section: Option<SectionName>) -> String {
    // The bootstrap hash is not an editable config field (apply and section
    // PUT refuse a change; `PUT /password` owns it), so a password change is
    // not a conflict for an open editor.
    let versioned = Config {
        bootstrap_password_hash: None,
        ..cfg.clone()
    };
    let sectioned = SectionedConfig::from_flat(&versioned);
    // `to_value` first: its maps are sorted, so the bytes are canonical.
    let value = match section {
        None => serde_json::to_value(&sectioned),
        Some(SectionName::Admission) => {
            serde_json::to_value(sectioned.admission.unwrap_or_default())
        }
        Some(SectionName::Access) => serde_json::to_value(&sectioned.access),
        Some(SectionName::Storage) => serde_json::to_value(&sectioned.storage),
        Some(SectionName::Advanced) => serde_json::to_value(&sectioned.advanced),
    }
    .unwrap_or_default();
    match (section, value.as_object()) {
        (Some(SectionName::Advanced), Some(fields)) => join_fields(
            &fields
                .iter()
                .map(|(k, v)| (k.clone(), content_hash(&format!("advanced.{k}="), v)))
                .collect(),
        ),
        _ => content_hash(section.map_or("document", SectionName::as_str), &value),
    }
}

/// The start of a version with one hash per field.
const FIELDS_PREFIX: &str = "fields";

/// `fields.<name>=<hash>.<name>=<hash>`; a field at its default is absent.
fn join_fields(fields: &BTreeMap<String, String>) -> String {
    fields.iter().fold(FIELDS_PREFIX.to_string(), |s, (k, h)| {
        format!("{s}.{k}={h}")
    })
}

/// The inverse of [`join_fields`]; `None` for any other version.
fn split_fields(version: &str) -> Option<BTreeMap<String, String>> {
    let mut parts = version.split('.');
    if parts.next() != Some(FIELDS_PREFIX) {
        return None;
    }
    parts
        .map(|p| p.split_once('=').map(|(k, h)| (k.into(), h.into())))
        .collect()
}

/// The top-level fields a section patch names; `None`: judge the whole version.
pub(in crate::api::admin) type Touched = Option<Vec<String>>;

/// Pure: the fields that a PUT of `body` to `section` touches.
pub(super) fn touched(section: Option<SectionName>, body: Option<&serde_json::Value>) -> Touched {
    match (section, body.and_then(|b| b.as_object())) {
        (Some(SectionName::Advanced), Some(patch)) => Some(patch.keys().cloned().collect()),
        _ => None,
    }
}

/// Pure: is `sent` still good for a write of `touched` on `current`?
fn version_holds(sent: &str, current: &str, touched: &Touched) -> bool {
    if sent == current {
        return true;
    }
    match (touched, split_fields(sent), split_fields(current)) {
        (Some(names), Some(s), Some(c)) => names.iter().all(|n| s.get(n) == c.get(n)),
        _ => false,
    }
}

/// Pure: the version an accepted write answers: `now` for the fields it wrote,
/// the client's own `If-Match` for the others. So the client never takes over
/// a change of another admin that it did not see.
pub(super) fn version_after(
    headers: Option<&HeaderMap>,
    before: &str,
    now: &str,
    touched: &Touched,
) -> String {
    let seen = headers
        .and_then(sent_tags)
        .and_then(|tags| tags.into_iter().find(|t| version_holds(t, before, touched)));
    match (
        touched,
        seen.as_deref().and_then(split_fields),
        split_fields(now),
    ) {
        (Some(names), Some(mut seen), Some(now)) => {
            for n in names {
                match now.get(n) {
                    Some(h) => seen.insert(n.clone(), h.clone()),
                    None => seen.remove(n),
                };
            }
            join_fields(&seen)
        }
        _ => now.to_string(),
    }
}

/// `ETag` header value for a version (a strong, quoted entity tag).
pub(super) fn etag(version: &str) -> HeaderValue {
    HeaderValue::from_str(&format!("\"{version}\"")).expect("a version is a valid header value")
}

/// The entity tags of `If-Match`, with no quotes and no weak `W/` prefix.
fn sent_tags(headers: &HeaderMap) -> Option<Vec<String>> {
    let raw = headers
        .get(axum::http::header::IF_MATCH)
        .and_then(|v| v.to_str().ok())?;
    let bare = |tag: &str| {
        tag.trim()
            .trim_start_matches("W/")
            .trim_matches('"')
            .to_string()
    };
    Some(raw.split(',').map(bare).collect())
}

/// Pure: does the request's `If-Match` name a version that no longer holds
/// for a write of `touched`? No header, or `*`, never conflicts. A list
/// matches when any entry matches.
pub(in crate::api::admin) fn if_match_conflicts(
    headers: &HeaderMap,
    current: &str,
    touched: &Touched,
) -> bool {
    sent_tags(headers).is_some_and(|tags| {
        !tags
            .iter()
            .any(|tag| tag == "*" || version_holds(tag, current, touched))
    })
}

/// The 409 for a stale write: says what happened and carries the current
/// version, so the client can reload or re-apply on top of it.
pub(super) fn conflict(current: &str, what: &str) -> Response {
    let mut resp = (
        StatusCode::CONFLICT,
        Json(serde_json::json!({
            "ok": false,
            "error": format!(
                "config_conflict: the {what} changed after you loaded it (another tab, \
                 another admin, or a GitOps apply). Reload it and apply your edits again."
            ),
            "current_version": current,
        })),
    )
        .into_response();
    resp.headers_mut()
        .insert(axum::http::header::ETAG, etag(current));
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(if_match: Option<&str>) -> HeaderMap {
        let mut h = HeaderMap::new();
        if let Some(v) = if_match {
            h.insert(axum::http::header::IF_MATCH, v.parse().unwrap());
        }
        h
    }

    #[test]
    fn version_key_is_derived_and_stable() {
        assert_eq!(derive_version_key("k1"), derive_version_key("k1"));
        assert_ne!(derive_version_key("k1"), derive_version_key("k2"));
        assert_ne!(
            &derive_version_key("k1")[..2],
            "k1".as_bytes(),
            "not the raw key"
        );
    }

    #[test]
    fn if_match_truth_table() {
        assert!(!if_match_conflicts(&headers(None), "v1", &None));
        assert!(!if_match_conflicts(&headers(Some("*")), "v1", &None));
        assert!(!if_match_conflicts(&headers(Some("\"v1\"")), "v1", &None));
        assert!(!if_match_conflicts(&headers(Some("W/\"v1\"")), "v1", &None));
        assert!(!if_match_conflicts(
            &headers(Some("\"v0\", \"v1\"")),
            "v1",
            &None
        ));
        assert!(if_match_conflicts(&headers(Some("\"v0\"")), "v1", &None));
    }

    #[test]
    fn a_version_changes_with_its_section_only() {
        let a = Config::default();
        let mut b = a.clone();
        b.cache_size_mb += 1; // an `advanced` field
        assert_eq!(
            config_version(&a, Some(SectionName::Advanced)),
            config_version(&a, Some(SectionName::Advanced)),
            "stable for the same config"
        );
        assert_ne!(
            config_version(&a, Some(SectionName::Advanced)),
            config_version(&b, Some(SectionName::Advanced))
        );
        assert_eq!(
            config_version(&a, Some(SectionName::Access)),
            config_version(&b, Some(SectionName::Access)),
            "another section's edit is not a conflict"
        );
        assert_ne!(config_version(&a, None), config_version(&b, None));
    }

    /// Review 4: `PUT /password` changes only the bootstrap hash, which no
    /// config editor can edit (apply and section PUT refuse a change). It
    /// must not turn every open tab's next apply into a 409.
    #[test]
    fn a_password_change_is_not_a_config_change() {
        let a = Config::default();
        let b = Config {
            bootstrap_password_hash: Some("$2b$04$new".into()),
            ..a.clone()
        };
        assert_eq!(config_version(&a, None), config_version(&b, None));
        assert_eq!(
            config_version(&a, Some(SectionName::Advanced)),
            config_version(&b, Some(SectionName::Advanced))
        );
    }

    /// #221: a log level change must not refuse a delivery save, and a
    /// concurrent change of the same field still must.
    #[test]
    fn an_advanced_write_conflicts_only_on_the_fields_it_names() {
        let version = |c: &Config| config_version(c, Some(SectionName::Advanced));
        let fields = |names: &[&str]| Some(names.iter().map(|n| n.to_string()).collect());
        let seen = Config::default();
        let mut now = seen.clone();
        now.cache_size_mb += 1; // another admin
        let sent = headers(Some(&format!("\"{}\"", version(&seen))));
        let conflicts = |touched| if_match_conflicts(&sent, &version(&now), &touched);
        assert!(!conflicts(fields(&["event_delivery"])));
        assert!(conflicts(fields(&["cache_size_mb"])));
        assert!(conflicts(fields(&["event_delivery", "cache_size_mb"])));
        assert!(
            conflicts(None),
            "a write that names no field judges them all"
        );

        // The answer moves only the written field: the client did not see the
        // other change, so its next write of that field still conflicts.
        let mut after = now.clone();
        after.event_delivery.enabled = true;
        let answer = version_after(
            Some(&sent),
            &version(&now),
            &version(&after),
            &fields(&["event_delivery"]),
        );
        let next = headers(Some(&format!("\"{answer}\"")));
        let current = version(&after);
        assert!(!if_match_conflicts(
            &next,
            &current,
            &fields(&["event_delivery"])
        ));
        assert!(if_match_conflicts(
            &next,
            &current,
            &fields(&["cache_size_mb"])
        ));
        // Without an If-Match the answer is the whole current version.
        assert_eq!(
            version_after(None, &version(&now), &current, &fields(&["event_delivery"])),
            current
        );
    }

    #[test]
    fn only_an_advanced_object_patch_names_fields() {
        let patch = serde_json::json!({ "event_delivery": {}, "log_level": null });
        assert_eq!(
            touched(Some(SectionName::Advanced), Some(&patch)),
            Some(vec!["event_delivery".to_string(), "log_level".to_string()])
        );
        assert_eq!(touched(Some(SectionName::Storage), Some(&patch)), None);
        assert_eq!(
            touched(Some(SectionName::Advanced), Some(&serde_json::json!([]))),
            None
        );
        assert_eq!(touched(None, None), None);
    }
}
