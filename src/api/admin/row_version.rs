// SPDX-License-Identifier: BUSL-1.1

//! Conditional writes of the IAM rows: users, groups, providers, mapping rules.
//!
//! Every answer that carries a row carries its `version`; a write that sends
//! it back in `If-Match` gets 409 `stale_version` when the row changed in
//! between. A write without `If-Match` is not checked (scripts, the CLI).
//!
//! The version is a keyed hash of the row's content ([`content_hash`]), so
//! every writer (the admin API, a sync merge, a backup import) moves it with
//! no bookkeeping, and after a sync it is the same on every instance that
//! shares the DB key. It leaves out what an editor does not own: group memberships (they
//! change at every OIDC login, and an edit sends only the members it adds or
//! removes), `updated_at`, and the row ids of the permissions.

use axum::http::{HeaderMap, StatusCode};
use serde::Serialize;
use serde_json::Value;

use super::config::version::{content_hash, if_match_conflicts};
use super::AdminError;
use crate::config_db::auth_providers::{AuthProviderConfig, ExternalIdentity, GroupMappingRule};
use crate::iam::{Group, IamUser};

/// The code of the 409 of a stale `If-Match`.
pub(super) const STALE_VERSION: &str = "stale_version";

/// A row type with a version.
pub(super) trait VersionedRow: Serialize {
    /// The word for the row in a refusal; also the hash domain.
    const KIND: &'static str;
    /// Fields that an edit of the row does not own.
    const NOT_VERSIONED: &'static [&'static str];
}

impl VersionedRow for IamUser {
    const KIND: &'static str = "user";
    const NOT_VERSIONED: &'static [&'static str] = &["group_ids"];
}

impl VersionedRow for Group {
    const KIND: &'static str = "group";
    const NOT_VERSIONED: &'static [&'static str] = &["member_ids"];
}

impl VersionedRow for AuthProviderConfig {
    const KIND: &'static str = "provider";
    const NOT_VERSIONED: &'static [&'static str] = &["updated_at"];
}

impl VersionedRow for GroupMappingRule {
    const KIND: &'static str = "mapping rule";
    const NOT_VERSIONED: &'static [&'static str] = &[];
}

impl VersionedRow for ExternalIdentity {
    const KIND: &'static str = "external identity";
    const NOT_VERSIONED: &'static [&'static str] = &["last_login"];
}

/// A row in an answer, with its version next to its fields.
#[derive(Serialize)]
pub struct Versioned<T> {
    #[serde(flatten)]
    row: T,
    version: String,
    /// A user whose stored secret may not sign: shown, so an admin sets a
    /// new one. Absent for every other row.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    needs_new_secret: bool,
}

/// `row` as `mask` shows it, with the version of the UNMASKED row.
pub(super) fn versioned<T: VersionedRow>(row: T, mask: impl FnOnce(T) -> T) -> Versioned<T> {
    Versioned {
        version: row_version(&row),
        row: mask(row),
        needs_new_secret: false,
    }
}

/// [`versioned`] for a user: also says when its secret may not sign.
pub(super) fn versioned_user(
    user: IamUser,
    mask: impl FnOnce(IamUser) -> IamUser,
) -> Versioned<IamUser> {
    let needs_new_secret = !crate::iam::secret::is_usable(&user.secret_access_key);
    Versioned {
        needs_new_secret,
        ..versioned(user, mask)
    }
}

/// Pure: the version of a stored (unmasked) row.
fn row_version<T: VersionedRow>(row: &T) -> String {
    let mut value = serde_json::to_value(row).expect("an IAM row serializes");
    if let Some(fields) = value.as_object_mut() {
        for name in T::NOT_VERSIONED {
            fields.remove(*name);
        }
        let permissions = fields.get_mut("permissions").and_then(Value::as_array_mut);
        for permission in permissions.into_iter().flatten() {
            if let Some(p) = permission.as_object_mut() {
                p.remove("id");
            }
        }
        // Their order has no meaning, and a sync merge can change it.
        if let Some(rows) = fields.get_mut("permissions").and_then(Value::as_array_mut) {
            rows.sort_by_cached_key(Value::to_string);
        }
    }
    content_hash(T::KIND, &value)
}

/// The version of the whole IAM set (users, groups, memberships, providers,
/// mapping rules and external identities). The full-IAM import sends it from
/// its check to its write.
pub(super) fn iam_set_version(db: &crate::config_db::ConfigDb) -> Result<String, AdminError> {
    fn sorted<T: VersionedRow>(rows: &[T]) -> Vec<String> {
        let mut v: Vec<String> = rows.iter().map(row_version).collect();
        v.sort();
        v
    }
    let users = db.load_users()?;
    let mut memberships: Vec<(i64, i64)> = users
        .iter()
        .flat_map(|u| u.group_ids.iter().map(move |&gid| (u.id, gid)))
        .collect();
    memberships.sort_unstable();
    memberships.dedup();
    let value = serde_json::json!({
        "users": sorted(&users),
        "groups": sorted(&db.load_groups()?),
        "memberships": memberships,
        "providers": sorted(&db.load_auth_providers()?),
        "mapping_rules": sorted(&db.load_group_mapping_rules()?),
        "external_identities": sorted(&db.list_external_identities()?),
    });
    Ok(content_hash("iam-set", &value))
}

/// Refuse a write whose `If-Match` is not `stored`, the version of the whole IAM set.
/// Call it under the config DB lock that the write holds.
pub(super) fn check_set_if_match(headers: &HeaderMap, stored: &str) -> Result<(), AdminError> {
    if !if_match_conflicts(headers, stored, &None) {
        return Ok(());
    }
    Err(AdminError::coded(
        STALE_VERSION,
        StatusCode::CONFLICT,
        "the users, groups, providers or mapping rules changed after the check, so nothing was \
         saved. Check the import again"
            .to_string(),
    ))
}

/// Refuse a write whose `If-Match` is not the version of the stored row.
/// Call it under the config DB lock that the write holds.
pub(super) fn check_if_match<T: VersionedRow>(
    headers: &HeaderMap,
    stored: &T,
) -> Result<(), AdminError> {
    if !if_match_conflicts(headers, &row_version(stored), &None) {
        return Ok(());
    }
    Err(AdminError::coded(
        STALE_VERSION,
        StatusCode::CONFLICT,
        format!(
            "the {} changed after you loaded it, so nothing was saved. Reload it and \
             make your change again",
            T::KIND
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn user(v: Value) -> IamUser {
        let mut base = json!({
            "id": 1, "name": "dana", "access_key_id": "AK", "secret_access_key": "s1",
            "permissions": [{"id": 7, "actions": ["read"], "resources": ["releases/*"]}],
            "group_ids": [1],
        });
        base.as_object_mut()
            .unwrap()
            .extend(v.as_object().unwrap().clone());
        serde_json::from_value(base).unwrap()
    }

    fn sent(version: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(axum::http::header::IF_MATCH, version.parse().unwrap());
        h
    }

    #[test]
    fn a_version_moves_with_what_an_editor_owns_only() {
        let v = |c: Value| row_version(&user(c));
        let base = v(json!({}));
        for change in [
            json!({"name": "dana2"}),
            json!({"enabled": false}),
            json!({"access_key_id": "AK2"}),
            json!({"secret_access_key": "s2"}),
            json!({"permissions": []}),
            json!({"id": 2}),
        ] {
            assert_ne!(v(change.clone()), base, "{change}");
        }
        for same in [
            json!({"group_ids": [1, 2]}),
            json!({"permissions": [{"id": 9, "actions": ["read"], "resources": ["releases/*"]}]}),
        ] {
            assert_eq!(v(same.clone()), base, "{same}");
        }
        let rule = |r: &str| json!({"id": 0, "actions": ["read"], "resources": [r]});
        assert_eq!(
            v(json!({"permissions": [rule("a"), rule("b")]})),
            v(json!({"permissions": [rule("b"), rule("a")]})),
        );
    }

    #[test]
    fn only_a_stale_if_match_is_refused() {
        let stored = user(json!({}));
        let now = row_version(&stored);
        assert!(check_if_match(&HeaderMap::new(), &stored).is_ok());
        for good in [now.clone(), format!("\"{now}\""), "*".into()] {
            assert!(check_if_match(&sent(&good), &stored).is_ok(), "{good}");
        }
        let stale = row_version(&user(json!({"name": "old"})));
        for bad in [stale.as_str(), "", "\"\""] {
            let e = check_if_match(&sent(bad), &stored).unwrap_err();
            assert_eq!(e.status_code(), StatusCode::CONFLICT, "{bad:?}");
            assert_eq!(e.code(), STALE_VERSION);
        }
    }

    #[test]
    fn an_answer_is_masked_and_keeps_the_version_of_the_stored_row() {
        let stored = user(json!({}));
        let answer = serde_json::to_value(versioned(stored.clone(), |u| IamUser {
            secret_access_key: "****".into(),
            ..u
        }))
        .unwrap();
        assert_eq!(answer["version"], row_version(&stored));
        assert_eq!(answer["name"], "dana");
        assert!(answer.get("secret_access_key").is_none());
    }

    #[test]
    fn iam_set_version_tracks_memberships_and_external_identities() {
        use crate::config_db::auth_providers::CreateAuthProviderRequest;
        use crate::config_db::ConfigDb;

        let db = ConfigDb::in_memory("test-pass").unwrap();
        let dana = db.create_user("dana", "AK1", "S1", true, &[]).unwrap();
        let eng = db.create_group("Engineering", "", &[]).unwrap();
        let provider = db
            .create_auth_provider(&CreateAuthProviderRequest {
                name: "corp".into(),
                provider_type: "oidc".into(),
                enabled: true,
                priority: 0,
                display_name: None,
                client_id: Some("cid".into()),
                client_secret: Some("cs".into()),
                issuer_url: Some("https://idp.example.com".into()),
                scopes: "openid email profile".into(),
                extra_config: None,
            })
            .unwrap();

        let v0 = iam_set_version(&db).unwrap();
        assert_eq!(v0, iam_set_version(&db).unwrap());

        let dana_before = db.load_users().unwrap().remove(0);
        let eng_before = db.load_groups().unwrap().remove(0);

        // Adding a group membership moves the set version, not the single-row versions.
        db.add_user_to_group(eng.id, dana.id).unwrap();
        let dana_after = db.load_users().unwrap().remove(0);
        let eng_after = db.load_groups().unwrap().remove(0);
        assert_eq!(row_version(&dana_before), row_version(&dana_after));
        assert_eq!(row_version(&eng_before), row_version(&eng_after));
        let v1 = iam_set_version(&db).unwrap();
        assert_ne!(v1, v0, "membership add moves iam_set_version");

        // Adding or changing an external identity moves the set version.
        let ident = db
            .create_external_identity(
                dana.id,
                provider.id,
                "sub-dana",
                Some("dana@example.com"),
                Some("Dana"),
                None,
                true,
            )
            .unwrap();
        let v2 = iam_set_version(&db).unwrap();
        assert_ne!(v2, v1, "external identity add moves iam_set_version");

        db.update_external_identity(
            ident.id,
            Some("dana2@example.com"),
            Some("Dana"),
            None,
            true,
        )
        .unwrap();
        let v3 = iam_set_version(&db).unwrap();
        assert_ne!(v3, v2, "external identity edit moves iam_set_version");

        // Removing the membership moves the set version again.
        db.remove_user_from_group(eng.id, dana.id).unwrap();
        let v4 = iam_set_version(&db).unwrap();
        assert_ne!(v4, v3, "membership remove moves iam_set_version");
    }
}
