// SPDX-License-Identifier: BUSL-1.1

//! Conditional writes of the IAM rows: users, groups, providers, mapping rules.
//!
//! Every answer that carries a row carries its `version`. Every write of a
//! row sends a version in `If-Match`, read by ONE extractor
//! ([`RowPrecondition`]): the version it loaded (409 `stale_version` when the
//! row changed in between), or `*` to write over any version. No header is
//! 428 `version_required`; a header that holds no version, or a `version`
//! field in the body ([`VersionedJson`]), is 400 `invalid_version`.
//!
//! The version is a keyed hash of the row's content ([`content_hash`]), so
//! every writer (the admin API, a sync merge, a backup import) moves it with
//! no bookkeeping, and after a sync it is the same on every instance that
//! shares the DB key. A group's version covers its members: every write on a group
//! sees the member set the admin saw. It leaves out a user's groups (the group owns
//! the membership), `updated_at`, and the row ids of the permissions.

use axum::extract::{FromRequest, FromRequestParts, Request};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::config::version::content_hash;
use super::extract::AdminJson;
use super::AdminError;
use crate::config_db::auth_providers::{AuthProviderConfig, ExternalIdentity, GroupMappingRule};
use crate::config_db::ConfigDb;
use crate::iam::{Group, IamUser};

/// The code of the 409 of a stale `If-Match`.
pub(super) const STALE_VERSION: &str = "stale_version";

/// The code of the 428 of a write with no `If-Match`.
pub(super) const VERSION_REQUIRED: &str = "version_required";

/// The code of the 400 of an `If-Match` that holds no version, or a body `version`.
pub(super) const INVALID_VERSION: &str = "invalid_version";

/// The `If-Match` of a versioned write. Only the extractor makes one (the
/// field is private), and the checks take only this: a handler that does
/// not extract it cannot check, and cannot skip the check either.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowPrecondition(Expected);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Expected {
    /// `If-Match: *`: the caller writes over any version.
    Any,
    /// One version or more; the write runs when the stored one is among them.
    OneOf(Vec<String>),
}

impl<S: Send + Sync> FromRequestParts<S> for RowPrecondition {
    type Rejection = AdminError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        precondition(&parts.headers)
    }
}

/// Pure: the precondition of a request, or why it has none. Fails closed:
/// a header that is there but does not parse is never "no header".
fn precondition(headers: &HeaderMap) -> Result<RowPrecondition, AdminError> {
    let mut values = headers
        .get_all(axum::http::header::IF_MATCH)
        .iter()
        .peekable();
    if values.peek().is_none() {
        return Err(AdminError::coded(
            VERSION_REQUIRED,
            StatusCode::PRECONDITION_REQUIRED,
            "Send the version that you loaded in the If-Match header, or If-Match: * to \
             write over any version. Nothing was saved.",
        ));
    }
    let invalid = || {
        AdminError::coded(
            INVALID_VERSION,
            StatusCode::BAD_REQUEST,
            "The If-Match header must hold the version that the row showed, or *. \
             Nothing was saved.",
        )
    };
    let mut tags = Vec::new();
    for value in values {
        let text = value.to_str().map_err(|_| invalid())?;
        for raw in text.split(',') {
            let tag = raw.trim();
            let tag = tag.strip_prefix("W/").unwrap_or(tag);
            let tag = tag
                .strip_prefix('"')
                .and_then(|t| t.strip_suffix('"'))
                .unwrap_or(tag);
            tags.push(tag.to_string());
        }
    }
    if tags == ["*"] {
        return Ok(RowPrecondition(Expected::Any));
    }
    if tags.is_empty() || !tags.iter().all(|t| is_version(t)) {
        return Err(invalid());
    }
    Ok(RowPrecondition(Expected::OneOf(tags)))
}

/// Pure: the shape of a version ([`content_hash`]: 32 lowercase hex digits).
fn is_version(tag: &str) -> bool {
    tag.len() == 32 && tag.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl RowPrecondition {
    /// Pure: does the write of a row whose version is now `current` conflict?
    fn conflicts(&self, current: &str) -> bool {
        match &self.0 {
            Expected::Any => false,
            Expected::OneOf(tags) => !tags.iter().any(|t| t == current),
        }
    }
}

/// The JSON body of a versioned write: [`AdminJson`] that refuses a `version`
/// field, because the version travels in `If-Match` (a body field was never read).
pub struct VersionedJson<T>(pub T);

impl<T, S> FromRequest<S> for VersionedJson<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = AdminError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let AdminJson(value) = AdminJson::<Value>::from_request(req, state).await?;
        refuse_body_version(&value)?;
        super::extract::from_value(value).map(VersionedJson)
    }
}

super::extract::optional_admin_body!(VersionedJson);

/// Pure: a body with a top-level `version` field is refused, whatever its type.
fn refuse_body_version(body: &Value) -> Result<(), AdminError> {
    if body.get("version").is_none() {
        return Ok(());
    }
    Err(AdminError::coded(
        INVALID_VERSION,
        StatusCode::BAD_REQUEST,
        "The version goes in the If-Match header, not in the body. Nothing was saved.",
    ))
}

/// A row type with a version.
pub(super) trait VersionedRow: Serialize {
    /// The word for the row in a refusal; also the hash domain.
    const KIND: &'static str;
    /// Fields that an edit of the row does not own.
    const NOT_VERSIONED: &'static [&'static str];
    /// The row's id in the config DB.
    fn row_id(&self) -> i64;
}

/// Proof that a write may change row `T` with this id: its `If-Match` matched
/// the stored row ([`check_if_match`]). The versioned config DB writes take
/// it in place of a bare id, so no handler writes a row without the check.
/// The field is private: only this module makes one.
#[derive(Debug)]
pub struct CheckedRow<T> {
    id: i64,
    row: std::marker::PhantomData<fn() -> T>,
}

impl<T> CheckedRow<T> {
    const fn new(id: i64) -> Self {
        Self {
            id,
            row: std::marker::PhantomData,
        }
    }

    /// The id of the checked row.
    pub fn id(&self) -> i64 {
        self.id
    }

    /// Test fixtures write rows directly.
    #[cfg(test)]
    pub(crate) const fn for_tests(id: i64) -> Self {
        Self::new(id)
    }
}

/// A group that the same transaction created: no other writer saw it yet.
impl From<crate::config_db::NewGroup> for CheckedRow<Group> {
    fn from(row: crate::config_db::NewGroup) -> Self {
        Self::new(row.id())
    }
}

impl CheckedRow<AuthProviderConfig> {
    /// A backup restore writes its client secret over any version of the provider.
    pub(super) fn restore(row: &AuthProviderConfig) -> Self {
        Self::new(row.id)
    }
}

impl VersionedRow for IamUser {
    const KIND: &'static str = "user";
    const NOT_VERSIONED: &'static [&'static str] = &["group_ids", "mapped_group_ids"];
    fn row_id(&self) -> i64 {
        self.id
    }
}

impl VersionedRow for Group {
    const KIND: &'static str = "group";
    const NOT_VERSIONED: &'static [&'static str] = &[];
    fn row_id(&self) -> i64 {
        self.id
    }
}

impl VersionedRow for AuthProviderConfig {
    const KIND: &'static str = "provider";
    const NOT_VERSIONED: &'static [&'static str] = &["updated_at"];
    fn row_id(&self) -> i64 {
        self.id
    }
}

impl VersionedRow for GroupMappingRule {
    const KIND: &'static str = "mapping rule";
    const NOT_VERSIONED: &'static [&'static str] = &[];
    fn row_id(&self) -> i64 {
        self.id
    }
}

impl VersionedRow for ExternalIdentity {
    const KIND: &'static str = "external identity";
    const NOT_VERSIONED: &'static [&'static str] = &["last_login"];
    fn row_id(&self) -> i64 {
        self.id
    }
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
    /// A provider whose stored `extra_config` is refused: why. No sign-in
    /// passes through it until it is saved with valid settings.
    #[serde(skip_serializing_if = "Option::is_none")]
    extra_config_refused: Option<String>,
    /// An enabled provider that cannot sign anyone in: why. The sign-in
    /// page does not offer it.
    #[serde(skip_serializing_if = "Option::is_none")]
    sign_in_blocked: Option<String>,
}

/// `row` as `mask` shows it, with the version of the UNMASKED row.
pub(super) fn versioned<T: VersionedRow>(row: T, mask: impl FnOnce(T) -> T) -> Versioned<T> {
    Versioned {
        version: row_version(&row),
        row: mask(row),
        needs_new_secret: false,
        extra_config_refused: None,
        sign_in_blocked: None,
    }
}

/// [`versioned`] for a provider: also says when its stored settings are refused.
pub(super) fn versioned_provider(
    p: AuthProviderConfig,
    mask: impl FnOnce(AuthProviderConfig) -> AuthProviderConfig,
) -> Versioned<AuthProviderConfig> {
    let extra_config_refused = p
        .extra_config
        .as_ref()
        .and_then(|s| s.refusal())
        .map(str::to_string);
    let sign_in_blocked = match crate::iam::external_auth::SignInSpec::from_row(&p) {
        Ok(_) | Err(crate::iam::external_auth::Unusable::Disabled) => None,
        Err(why) => Some(why.to_string()),
    };
    Versioned {
        extra_config_refused,
        sign_in_blocked,
        ..versioned(p, mask)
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
        for name in ["permissions", "member_ids"] {
            if let Some(rows) = fields.get_mut(name).and_then(Value::as_array_mut) {
                rows.sort_by_cached_key(Value::to_string);
            }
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
pub(super) fn check_set_if_match(sent: &RowPrecondition, stored: &str) -> Result<(), AdminError> {
    if !sent.conflicts(stored) {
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

/// One row of a batch write, with the version that the client read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RowRef {
    pub id: i64,
    pub version: String,
}

/// The id and the version of each stored row in `ids`, in that order (a missing id is left out).
pub(super) fn row_refs<T: VersionedRow>(stored: &[T], ids: &[i64]) -> Vec<RowRef> {
    ids.iter()
        .filter_map(|&id| stored.iter().find(|r| r.row_id() == id))
        .map(|r| RowRef {
            id: r.row_id(),
            version: row_version(r),
        })
        .collect()
}

/// Why a batch of versioned rows is refused; nothing is written.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum BatchRefusal {
    /// A version that is not a version (400 `invalid_version`).
    Invalid,
    /// An id that no stored row has.
    Unknown(i64),
    /// The names of the rows whose stored version is not the one sent (409 `stale_version`).
    Stale(Vec<String>),
    /// The names of the rows that joined or left the set a copy gets (409 `stale_version`).
    Moved(Vec<String>),
}

/// Pure: the ids that one of the two sets holds and the other does not, sorted.
fn moved_ids(sent: &[i64], stored: &[i64]) -> Vec<i64> {
    let (a, b): (
        std::collections::BTreeSet<i64>,
        std::collections::BTreeSet<i64>,
    ) = (
        sent.iter().copied().collect(),
        stored.iter().copied().collect(),
    );
    a.symmetric_difference(&b).copied().collect()
}

/// Pure: refuse a copy whose `sent` ids are not the stored set `of` (rows of `stored`).
fn check_same_set<T: VersionedRow>(
    sent: &[i64],
    of: &[i64],
    stored: &[T],
    name: impl Fn(&T) -> String,
) -> Result<(), BatchRefusal> {
    let moved = moved_ids(sent, of);
    if moved.is_empty() {
        return Ok(());
    }
    Err(BatchRefusal::Moved(
        moved
            .iter()
            .map(|&id| {
                stored
                    .iter()
                    .find(|s| s.row_id() == id)
                    .map_or_else(|| format!("#{id}"), &name)
            })
            .collect(),
    ))
}

/// Pure: [`check_batch`] of the rows that a copy gets, which must be the stored set `of`.
pub(super) fn check_copied<T: VersionedRow>(
    sent: &[RowRef],
    of: &[i64],
    stored: &[T],
    name: impl Fn(&T) -> String,
) -> Result<Vec<CheckedRow<T>>, BatchRefusal> {
    if !sent.iter().all(|r| is_version(&r.version)) {
        return Err(BatchRefusal::Invalid);
    }
    let ids: Vec<i64> = sent.iter().map(|r| r.id).collect();
    check_same_set(&ids, of, stored, &name)?;
    check_batch(sent, stored, name)
}

/// Pure: the proof for each row of a batch, or why the batch is refused. Every
/// row is checked, so a stale refusal names all stale rows. Call it under the
/// config DB lock that the write holds.
pub(super) fn check_batch<T: VersionedRow>(
    sent: &[RowRef],
    stored: &[T],
    name: impl Fn(&T) -> String,
) -> Result<Vec<CheckedRow<T>>, BatchRefusal> {
    if !sent.iter().all(|r| is_version(&r.version)) {
        return Err(BatchRefusal::Invalid);
    }
    let mut stale = Vec::new();
    let mut rows = Vec::with_capacity(sent.len());
    for r in sent {
        let row = stored
            .iter()
            .find(|s| s.row_id() == r.id)
            .ok_or(BatchRefusal::Unknown(r.id))?;
        if row_version(row) != r.version {
            let n = name(row);
            if !stale.contains(&n) {
                stale.push(n);
            }
        }
        rows.push(CheckedRow::new(r.id));
    }
    if stale.is_empty() {
        Ok(rows)
    } else {
        Err(BatchRefusal::Stale(stale))
    }
}

impl BatchRefusal {
    /// The answer of a refused batch of `kind` rows (`users`).
    pub(super) fn into_error(self, gone: impl FnOnce() -> AdminError, kind: &str) -> AdminError {
        match self {
            Self::Invalid => AdminError::coded(
                INVALID_VERSION,
                StatusCode::BAD_REQUEST,
                "Each row must carry the version that the row showed. Nothing was saved.",
            ),
            Self::Unknown(_) => gone(),
            Self::Stale(names) => AdminError::coded(
                STALE_VERSION,
                StatusCode::CONFLICT,
                format!(
                    "these {kind} changed after you loaded them: {}. Nothing was saved. Reload \
                     them and make your change again",
                    names.join(", ")
                ),
            ),
            Self::Moved(names) => AdminError::coded(
                STALE_VERSION,
                StatusCode::CONFLICT,
                format!(
                    "the {kind} that the copy gets changed after you loaded them: {}. Nothing \
                     was saved. Reload them and make your change again",
                    names.join(", ")
                ),
            ),
        }
    }
}

/// Refuse a write whose `If-Match` is not the version of the stored row.
/// Call it under the config DB lock that the write holds; the write takes the proof.
pub(super) fn check_if_match<T: VersionedRow>(
    sent: &RowPrecondition,
    stored: &T,
) -> Result<CheckedRow<T>, AdminError> {
    if !sent.conflicts(&row_version(stored)) {
        return Ok(CheckedRow::new(stored.row_id()));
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

/// The code of the 428 of a versioned delete that does not name what it deletes with the row.
pub(super) const DEPENDANTS_REQUIRED: &str = "dependants_required";

/// How the delete check covers one cascade: the row version, or the list the request names.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CoveredBy {
    /// The row field that holds the children; the row version covers it.
    RowVersion(&'static str),
    /// The delete request names the children.
    Named,
}

/// One child table that the database deletes with a row (`ON DELETE CASCADE`).
#[cfg(test)]
#[derive(Debug, Clone, Copy)]
pub(super) struct Cascade {
    pub table: &'static str,
    pub column: &'static str,
    pub covered_by: CoveredBy,
}

/// A row whose delete takes other rows with it: the request names those rows,
/// and [`check_delete`] compares them with the stored ones.
pub(super) trait Cascading: VersionedRow + Sized {
    /// The table of the row.
    #[cfg(test)]
    const TABLE: &'static str;
    /// Every child table that a delete of the row empties.
    #[cfg(test)]
    const CASCADES: &'static [Cascade];
    /// What a delete request names (the body of the DELETE).
    type Named;
    /// The stored row.
    fn load(db: &ConfigDb, id: i64) -> Result<Self, AdminError>;
    /// Refuse when `named` is not the set of stored dependants of `row`, each at its version.
    fn check_named(db: &ConfigDb, row: &Self, named: &Self::Named) -> Result<(), AdminError>;
}

/// Proof that `If-Match` matched row `T` and the request named every row that the delete
/// takes with it; only [`check_delete`] makes one. Reconcile, restore and the sync merge delete by raw SQL.
#[derive(Debug)]
pub struct CheckedDelete<T> {
    id: i64,
    row: std::marker::PhantomData<fn() -> T>,
}

impl<T> CheckedDelete<T> {
    /// The id of the checked row.
    pub fn id(&self) -> i64 {
        self.id
    }

    /// Test fixtures delete rows directly.
    #[cfg(test)]
    pub(crate) const fn for_tests(id: i64) -> Self {
        Self {
            id,
            row: std::marker::PhantomData,
        }
    }
}

/// Load row `id` and its dependants under the delete's DB lock and check the request;
/// `*` with no body skips the check, a version with no body is 428.
pub(super) fn check_delete<T: Cascading>(
    sent: &RowPrecondition,
    named: Option<&T::Named>,
    db: &ConfigDb,
    id: i64,
) -> Result<(CheckedDelete<T>, T), AdminError> {
    let row = T::load(db, id)?;
    check_if_match(sent, &row)?;
    match named {
        Some(named) => T::check_named(db, &row, named)?,
        None if sent.0 == Expected::Any => {}
        None => {
            return Err(AdminError::coded(
                DEPENDANTS_REQUIRED,
                StatusCode::PRECONDITION_REQUIRED,
                format!(
                    "Name the rows that are deleted with the {} in the body, as the page showed \
                     them, or send If-Match: * to delete over any version. Nothing was deleted.",
                    T::KIND
                ),
            ))
        }
    }
    let id = row.row_id();
    Ok((
        CheckedDelete {
            id,
            row: std::marker::PhantomData,
        },
        row,
    ))
}

/// The rows that a group delete takes with it, as the page showed them.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupDependants {
    /// The mapping rules that give the group, each with its version.
    pub mapping_rules: Vec<RowRef>,
}

/// The rows that a provider delete takes with it, as the page showed them.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderDependants {
    /// The mapping rules of the provider, each with its version.
    pub mapping_rules: Vec<RowRef>,
    /// The ids of the sign-in links (external identities) of the provider.
    pub identities: Vec<i64>,
}

/// The rows that a user delete takes with it, as the page showed them.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UserDependants {
    /// The ids of the groups that the user is a member of.
    pub groups: Vec<i64>,
    /// The ids of the sign-in links (external identities) of the user.
    pub identities: Vec<i64>,
}

/// Pure: a mapping rule as a refusal names it ("email domain example.com").
pub(crate) fn rule_label(r: &GroupMappingRule) -> String {
    format!("{} {}", r.match_type.replace('_', " "), r.match_value)
}

/// Pure: a sign-in link as a refusal names it (its email, else its subject).
fn identity_label(i: &ExternalIdentity) -> String {
    i.email.clone().unwrap_or_else(|| i.external_sub.clone())
}

/// The 409 of a delete whose named dependants are not the stored ones.
fn changed_dependants(kind: &str, what: &str, names: &[String]) -> AdminError {
    AdminError::coded(
        STALE_VERSION,
        StatusCode::CONFLICT,
        format!(
            "the {what} deleted with the {kind} changed after you loaded them: {}. Nothing was \
             deleted. Reload them and delete again",
            names.join(", ")
        ),
    )
}

/// Pure: refuse rules that are not the stored set `of`, each at its stored version.
fn check_named_rules(
    kind: &str,
    sent: &[RowRef],
    stored: &[GroupMappingRule],
) -> Result<(), AdminError> {
    let of: Vec<i64> = stored.iter().map(|r| r.id).collect();
    check_copied(sent, &of, stored, rule_label)
        .map(drop)
        .map_err(|e| match e {
            BatchRefusal::Moved(names) | BatchRefusal::Stale(names) => {
                changed_dependants(kind, "mapping rules", &names)
            }
            other => other.into_error(|| changed_dependants(kind, "mapping rules", &[]), "rules"),
        })
}

/// Pure: refuse ids that are not the stored set; `name` names a stored id.
fn check_named_ids(
    kind: &str,
    what: &str,
    sent: &[i64],
    stored: &[i64],
    name: impl Fn(i64) -> Option<String>,
) -> Result<(), AdminError> {
    let moved = moved_ids(sent, stored);
    if moved.is_empty() {
        return Ok(());
    }
    let names: Vec<String> = moved
        .iter()
        .map(|&id| name(id).unwrap_or_else(|| format!("#{id}")))
        .collect();
    Err(changed_dependants(kind, what, &names))
}

impl Cascading for Group {
    #[cfg(test)]
    const TABLE: &'static str = "groups";
    #[cfg(test)]
    const CASCADES: &'static [Cascade] = &[
        Cascade {
            table: "group_permissions",
            column: "group_id",
            covered_by: CoveredBy::RowVersion("permissions"),
        },
        Cascade {
            table: "group_members",
            column: "group_id",
            covered_by: CoveredBy::RowVersion("member_ids"),
        },
        Cascade {
            table: "group_mapping_rules",
            column: "group_id",
            covered_by: CoveredBy::Named,
        },
    ];
    type Named = GroupDependants;
    fn load(db: &ConfigDb, id: i64) -> Result<Self, AdminError> {
        Ok(db.get_group_by_id(id)?)
    }
    fn check_named(db: &ConfigDb, row: &Self, named: &GroupDependants) -> Result<(), AdminError> {
        let mut rules = db.load_group_mapping_rules()?;
        rules.retain(|r| r.group_id == row.id);
        check_named_rules(Self::KIND, &named.mapping_rules, &rules)
    }
}

impl Cascading for AuthProviderConfig {
    #[cfg(test)]
    const TABLE: &'static str = "auth_providers";
    #[cfg(test)]
    const CASCADES: &'static [Cascade] = &[
        Cascade {
            table: "group_mapping_rules",
            column: "provider_id",
            covered_by: CoveredBy::Named,
        },
        Cascade {
            table: "external_identities",
            column: "provider_id",
            covered_by: CoveredBy::Named,
        },
    ];
    type Named = ProviderDependants;
    fn load(db: &ConfigDb, id: i64) -> Result<Self, AdminError> {
        Ok(db.get_auth_provider(id)?)
    }
    fn check_named(
        db: &ConfigDb,
        row: &Self,
        named: &ProviderDependants,
    ) -> Result<(), AdminError> {
        let mut rules = db.load_group_mapping_rules()?;
        rules.retain(|r| r.provider_id == Some(row.id));
        check_named_rules(Self::KIND, &named.mapping_rules, &rules)?;
        let mut links = db.list_external_identities()?;
        links.retain(|i| i.provider_id == row.id);
        let ids: Vec<i64> = links.iter().map(|i| i.id).collect();
        check_named_ids(Self::KIND, "sign-in links", &named.identities, &ids, |id| {
            links.iter().find(|i| i.id == id).map(identity_label)
        })
    }
}

impl Cascading for IamUser {
    #[cfg(test)]
    const TABLE: &'static str = "users";
    #[cfg(test)]
    const CASCADES: &'static [Cascade] = &[
        Cascade {
            table: "permissions",
            column: "user_id",
            covered_by: CoveredBy::RowVersion("permissions"),
        },
        Cascade {
            table: "group_members",
            column: "user_id",
            covered_by: CoveredBy::Named,
        },
        Cascade {
            table: "external_identities",
            column: "user_id",
            covered_by: CoveredBy::Named,
        },
    ];
    type Named = UserDependants;
    fn load(db: &ConfigDb, id: i64) -> Result<Self, AdminError> {
        Ok(db.get_user_by_id(id)?)
    }
    fn check_named(db: &ConfigDb, row: &Self, named: &UserDependants) -> Result<(), AdminError> {
        let groups = db.load_groups()?;
        check_named_ids(
            Self::KIND,
            "group memberships",
            &named.groups,
            &row.group_ids,
            |id| groups.iter().find(|g| g.id == id).map(|g| g.name.clone()),
        )?;
        let mut links = db.list_external_identities()?;
        links.retain(|i| i.user_id == row.id);
        let ids: Vec<i64> = links.iter().map(|i| i.id).collect();
        check_named_ids(Self::KIND, "sign-in links", &named.identities, &ids, |id| {
            links.iter().find(|i| i.id == id).map(identity_label)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_provider_answer_names_refused_settings() {
        use crate::iam::external_auth::settings::ProviderSettings;
        let row: AuthProviderConfig = serde_json::from_value(json!({
            "id": 1, "name": "corp", "provider_type": "oidc", "enabled": true, "priority": 0,
            "scopes": "openid", "created_at": "", "updated_at": "",
        }))
        .unwrap();
        let ok = serde_json::to_value(versioned_provider(row.clone(), |p| p)).unwrap();
        assert!(ok.get("extra_config_refused").is_none(), "{ok}");
        let refused = AuthProviderConfig {
            extra_config: Some(ProviderSettings::from_stored(r#"{"hd":"a.example"}"#)),
            ..row
        };
        let v = serde_json::to_value(versioned_provider(refused, |p| p)).unwrap();
        assert!(
            v["extra_config_refused"].as_str().unwrap().contains("hd"),
            "{v}"
        );
        assert_eq!(v["extra_config"]["hd"], "a.example");
    }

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

    fn check(headers: &HeaderMap, stored: &IamUser) -> Result<(), AdminError> {
        check_if_match(&precondition(headers)?, stored).map(drop)
    }

    #[test]
    fn a_missing_malformed_or_stale_if_match_is_refused() {
        let stored = user(json!({}));
        let now = row_version(&stored);
        let e = check(&HeaderMap::new(), &stored).unwrap_err();
        assert_eq!(
            (e.status_code(), e.code()),
            (StatusCode::PRECONDITION_REQUIRED, VERSION_REQUIRED)
        );
        for good in [
            now.clone(),
            format!("\"{now}\""),
            format!("W/\"{now}\""),
            "*".into(),
        ] {
            assert!(check(&sent(&good), &stored).is_ok(), "{good}");
        }
        assert!(check(
            &sent(&format!("\"{}\", \"{now}\"", "0".repeat(32))),
            &stored
        )
        .is_ok());
        let stale = row_version(&user(json!({"name": "old"})));
        let e = check(&sent(&stale), &stored).unwrap_err();
        assert_eq!(
            (e.status_code(), e.code()),
            (StatusCode::CONFLICT, STALE_VERSION)
        );
        for bad in [
            "",
            "\"\"",
            "123",
            "true",
            "null",
            "{}",
            "*, *",
            "x",
            &now.to_uppercase(),
        ] {
            let e = check(&sent(bad), &stored).unwrap_err();
            assert_eq!(
                (e.status_code(), e.code()),
                (StatusCode::BAD_REQUEST, INVALID_VERSION),
                "{bad:?}"
            );
        }
    }

    fn group(id: i64, name: &str) -> Group {
        serde_json::from_value(json!({
            "id": id, "name": name, "description": "", "permissions": [], "member_ids": [],
        }))
        .unwrap()
    }

    #[test]
    fn a_group_version_moves_with_its_members_in_any_order() {
        let with = |members: Value| {
            let mut g = group(1, "Engineering");
            g.member_ids = serde_json::from_value(members).unwrap();
            row_version(&g)
        };
        assert_ne!(with(json!([])), with(json!([1])), "a member joined");
        assert_ne!(with(json!([1, 2])), with(json!([1])), "a member left");
        assert_eq!(
            with(json!([1, 2])),
            with(json!([2, 1])),
            "order has no meaning"
        );
    }

    #[test]
    fn a_copy_gets_only_the_stored_set_at_its_shown_versions() {
        let stored = [group(1, "Engineering"), group(2, "Ops")];
        let at = |id: i64| RowRef {
            id,
            version: row_version(&stored[id as usize - 1]),
        };
        let name = |g: &Group| g.name.clone();
        let rows = check_copied(&[at(2), at(1)], &[1, 2], &stored, name).unwrap();
        assert_eq!(rows.iter().map(CheckedRow::id).collect::<Vec<_>>(), [2, 1]);
        assert!(check_copied(&[], &[], &stored, name).unwrap().is_empty());
        assert_eq!(
            check_copied(&[at(1)], &[1, 2], &stored, name).unwrap_err(),
            BatchRefusal::Moved(vec!["Ops".into()]),
            "a membership that another admin added"
        );
        assert_eq!(
            check_copied(&[at(1), at(2)], &[1], &stored, name).unwrap_err(),
            BatchRefusal::Moved(vec!["Ops".into()]),
            "a membership that another admin removed"
        );
        assert_eq!(
            check_same_set(&[1, 9], &[1], &stored, name).unwrap_err(),
            BatchRefusal::Moved(vec!["#9".into()]),
            "a row that no longer exists is named by its id"
        );
        let old = RowRef {
            id: 2,
            version: "0".repeat(32),
        };
        assert_eq!(
            check_copied(&[at(1), old], &[1, 2], &stored, name).unwrap_err(),
            BatchRefusal::Stale(vec!["Ops".into()])
        );
        let junk = RowRef {
            id: 1,
            version: "x".into(),
        };
        assert_eq!(
            check_copied(&[junk], &[2], &stored, name).unwrap_err(),
            BatchRefusal::Invalid,
            "a malformed version is a 400 before any set check"
        );
    }

    /// The handlers that take a [`RowPrecondition`]: the route walk in
    /// `tests/admin_handlers_test.rs` (`every_versioned_write_needs_a_current_version`)
    /// sends each of them a missing, wrong and stale version.
    const VERSIONED_WRITES: &[&str] = &[
        "add_group_member",
        "apply_declarative_iam",
        "clone_group",
        "clone_user",
        "delete_group",
        "delete_mapping",
        "delete_provider",
        "delete_user",
        "remove_group_member",
        "rotate_user_keys",
        "update_group",
        "update_mapping",
        "update_provider",
        "update_user",
    ];

    /// Source guard: the list above is every handler that takes a
    /// precondition, and such a handler takes its body as `VersionedJson`.
    #[test]
    fn versioned_writes_are_listed_and_take_a_versioned_body() {
        let mut found = Vec::new();
        let mut bad = Vec::new();
        for p in crate::source_scan::rust_files("src/api/admin") {
            let src = std::fs::read_to_string(&p).unwrap();
            for item in src.split("\npub async fn ").skip(1) {
                let name = item.split('(').next().unwrap_or("").to_string();
                let signature = item.split(" {\n").next().unwrap_or("");
                if !signature.contains("RowPrecondition") {
                    continue;
                }
                if signature.contains("AdminJson<") {
                    bad.push(format!("{}: {name}", p.display()));
                }
                found.push(name);
            }
        }
        found.sort();
        assert_eq!(found, VERSIONED_WRITES);
        assert!(bad.is_empty(), "take the body as VersionedJson: {bad:?}");
    }

    /// Source guard: the one write with no version check (a restore) is made in one file only.
    #[test]
    fn unversioned_row_writes_stay_where_they_are_named() {
        let files: Vec<_> = crate::source_scan::rust_files("src")
            .into_iter()
            .filter(|p| !p.ends_with("src/api/admin/row_version.rs"))
            .filter(|p| {
                std::fs::read_to_string(p)
                    .unwrap()
                    .contains("CheckedRow::restore(")
            })
            .collect();
        assert!(
            files.len() == 1 && files[0].ends_with("src/api/admin/backup.rs"),
            "{files:?}"
        );
    }

    #[test]
    fn a_version_in_the_body_is_refused_whatever_its_type() {
        for body in [
            json!({"version": 5}),
            json!({"version": "x"}),
            json!({"version": null}),
        ] {
            let e = refuse_body_version(&body).unwrap_err();
            assert_eq!(
                (e.status_code(), e.code()),
                (StatusCode::BAD_REQUEST, INVALID_VERSION)
            );
        }
        assert!(refuse_body_version(&json!({"name": "x"})).is_ok());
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
        let dana = db
            .test_iam()
            .create_user("dana", "AK1", "S1", true, &[])
            .unwrap();
        let eng = db
            .test_iam()
            .create_group("Engineering", "", &[])
            .unwrap()
            .0;
        let provider = db
            .test_iam()
            .create_auth_provider(&CreateAuthProviderRequest {
                name: "corp".parse().unwrap(),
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

        // A membership add moves the set and group versions, not the user version.
        db.test_iam()
            .add_user_to_group(&CheckedRow::for_tests(eng.id), dana.id)
            .unwrap();
        let dana_after = db.load_users().unwrap().remove(0);
        let eng_after = db.load_groups().unwrap().remove(0);
        assert_eq!(row_version(&dana_before), row_version(&dana_after));
        assert_ne!(
            row_version(&eng_before),
            row_version(&eng_after),
            "a membership add moves the group version"
        );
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
        db.test_iam()
            .remove_user_from_group(&CheckedRow::for_tests(eng.id), dana.id)
            .unwrap();
        let v4 = iam_set_version(&db).unwrap();
        assert_ne!(v4, v3, "membership remove moves iam_set_version");
    }

    /// A group, a provider, a user with a membership, a rule of each and a sign-in link.
    struct Fixture {
        db: ConfigDb,
        group: Group,
        provider: AuthProviderConfig,
        user: IamUser,
        rule: GroupMappingRule,
        link: ExternalIdentity,
    }

    fn fixture() -> Fixture {
        use crate::config_db::auth_providers::{
            CreateAuthProviderRequest, CreateMappingRuleRequest,
        };
        let db = ConfigDb::in_memory("test-pass").unwrap();
        let tx = db.test_iam();
        let user = tx.create_user("dana", "AK1", "S1", true, &[]).unwrap();
        let (_, proof) = tx.create_group("Engineering", "", &[]).unwrap();
        tx.add_user_to_group(&proof, user.id).unwrap();
        let provider = db
            .test_iam()
            .create_auth_provider(&CreateAuthProviderRequest {
                name: "corp".parse().unwrap(),
                provider_type: "oidc".into(),
                enabled: true,
                priority: 0,
                display_name: None,
                client_id: Some("cid".into()),
                client_secret: Some("cs".into()),
                issuer_url: Some("https://idp.example.com".into()),
                scopes: "openid".into(),
                extra_config: None,
            })
            .unwrap();
        let rule = db
            .test_iam()
            .create_group_mapping_rule(&CreateMappingRuleRequest {
                provider_id: Some(provider.id),
                priority: 0,
                match_type: "email_domain".into(),
                match_field: "email".into(),
                match_value: "example.com".into(),
                group_id: proof.id(),
            })
            .unwrap();
        let link = db
            .create_external_identity(user.id, provider.id, "sub-dana", None, None, None, true)
            .unwrap();
        Fixture {
            group: db.get_group_by_id(proof.id()).unwrap(),
            user: db.get_user_by_id(user.id).unwrap(),
            provider: db.get_auth_provider(provider.id).unwrap(),
            db,
            rule,
            link,
        }
    }

    fn at(v: &str) -> RowPrecondition {
        precondition(&sent(v)).unwrap()
    }

    fn rule_ref(r: &GroupMappingRule) -> RowRef {
        RowRef {
            id: r.id,
            version: row_version(r),
        }
    }

    fn refusal<T>(r: Result<T, AdminError>) -> (StatusCode, String, String) {
        let e = r.err().expect("refused");
        (e.status_code(), e.code().to_string(), e.to_string())
    }

    #[test]
    fn a_group_delete_names_the_mapping_rules_that_give_the_group() {
        let f = fixture();
        let v = at(&row_version(&f.group));
        let check = |rules: Vec<RowRef>| {
            check_delete::<Group>(
                &v,
                Some(&GroupDependants {
                    mapping_rules: rules,
                }),
                &f.db,
                f.group.id,
            )
        };
        // Empty: the stored rule is not named.
        let (status, code, text) = refusal(check(vec![]));
        assert_eq!(
            (status, code.as_str()),
            (StatusCode::CONFLICT, STALE_VERSION)
        );
        assert!(text.contains("email domain example.com"), "{text}");
        // A rule at an older version.
        let old = RowRef {
            id: f.rule.id,
            version: "0".repeat(32),
        };
        assert_eq!(refusal(check(vec![old])).0, StatusCode::CONFLICT);
        // No body with a version: the delete must name what it takes.
        let (status, code, _) = refusal(check_delete::<Group>(&v, None, &f.db, f.group.id));
        assert_eq!(
            (status, code.as_str()),
            (StatusCode::PRECONDITION_REQUIRED, DEPENDANTS_REQUIRED)
        );
        // `*` with no body deletes over any version.
        assert!(check_delete::<Group>(&at("*"), None, &f.db, f.group.id).is_ok());
        let (proof, _) = check(vec![rule_ref(&f.rule)]).unwrap();
        f.db.test_iam().delete_group(&proof).unwrap();
        assert!(f.db.load_group_mapping_rules().unwrap().is_empty());
    }

    #[test]
    fn a_provider_delete_names_its_rules_and_sign_in_links() {
        let f = fixture();
        let v = at(&row_version(&f.provider));
        let check = |rules: Vec<RowRef>, identities: Vec<i64>| {
            check_delete::<AuthProviderConfig>(
                &v,
                Some(&ProviderDependants {
                    mapping_rules: rules,
                    identities,
                }),
                &f.db,
                f.provider.id,
            )
        };
        let (_, _, text) = refusal(check(vec![rule_ref(&f.rule)], vec![]));
        assert!(text.contains("sign-in links"), "{text}");
        assert!(text.contains("#") || text.contains("sub-dana"), "{text}");
        assert_eq!(
            refusal(check(vec![], vec![f.link.id])).0,
            StatusCode::CONFLICT
        );
        assert!(check(vec![rule_ref(&f.rule)], vec![f.link.id]).is_ok());
    }

    #[test]
    fn a_user_delete_names_its_groups_and_sign_in_links() {
        let f = fixture();
        let v = at(&row_version(&f.user));
        let check = |groups: Vec<i64>, identities: Vec<i64>| {
            check_delete::<IamUser>(
                &v,
                Some(&UserDependants { groups, identities }),
                &f.db,
                f.user.id,
            )
        };
        let (_, _, text) = refusal(check(vec![], vec![f.link.id]));
        assert!(text.contains("Engineering"), "{text}");
        assert_eq!(
            refusal(check(vec![f.group.id], vec![])).0,
            StatusCode::CONFLICT
        );
        assert!(check(vec![f.group.id], vec![f.link.id]).is_ok());
        // A sign-in rewrites the link's fields: the named set does not move.
        f.db.update_external_identity(f.link.id, Some("d@example.com"), Some("D"), None, true)
            .unwrap();
        assert!(check(vec![f.group.id], vec![f.link.id]).is_ok());
    }

    /// The tables of a fresh DB and of a v29 DB that the open migrates.
    fn schema_dbs() -> Vec<ConfigDb> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.db");
        drop(ConfigDb::create_v29_for_test(&path, "pw"));
        let migrated = ConfigDb::open_or_create(&path, "pw").unwrap();
        vec![ConfigDb::in_memory("pw").unwrap(), migrated]
    }

    fn strings(db: &ConfigDb, sql: &str) -> Vec<(String, String)> {
        let mut st = db.conn.prepare(sql).unwrap();
        st.query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            ))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect()
    }

    /// Every FK cascade from a user, group or provider (any depth) is in the parent's
    /// `CASCADES`, and the sync merge drops the same children.
    #[test]
    fn every_delete_cascade_of_the_schema_is_named_by_its_parent() {
        use std::collections::BTreeSet;
        let declared: BTreeSet<(String, String, String)> = [
            (Group::TABLE, Group::CASCADES),
            (IamUser::TABLE, IamUser::CASCADES),
            (AuthProviderConfig::TABLE, AuthProviderConfig::CASCADES),
        ]
        .into_iter()
        .flat_map(|(parent, cs)| {
            cs.iter().map(move |c| {
                (
                    c.table.to_string(),
                    c.column.to_string(),
                    parent.to_string(),
                )
            })
        })
        .collect();
        for db in schema_dbs() {
            let tables = strings(
                &db,
                "SELECT name, '' FROM sqlite_master WHERE type = 'table'",
            );
            // (child, column, parent) of each FK whose delete acts on the child.
            let mut acting = Vec::new();
            for (t, _) in &tables {
                let mut st = db
                    .conn
                    .prepare(
                        "SELECT \"from\", \"table\", on_delete FROM pragma_foreign_key_list(?1)",
                    )
                    .unwrap();
                let rows = st
                    .query_map([t], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                        ))
                    })
                    .unwrap()
                    .map(Result::unwrap);
                for (col, parent, on_delete) in rows {
                    if !matches!(on_delete.as_str(), "NO ACTION" | "RESTRICT") {
                        acting.push((t.clone(), col, parent));
                    }
                }
            }
            let mut reached: BTreeSet<String> =
                [Group::TABLE, IamUser::TABLE, AuthProviderConfig::TABLE]
                    .map(String::from)
                    .into();
            let mut found = BTreeSet::new();
            loop {
                let before = found.len();
                for (child, col, parent) in &acting {
                    if reached.contains(parent) {
                        found.insert((child.clone(), col.clone(), parent.clone()));
                    }
                }
                reached.extend(found.iter().map(|(c, _, _)| c.clone()));
                if found.len() == before {
                    break;
                }
            }
            assert_eq!(
                found, declared,
                "a delete cascade is not declared in CASCADES"
            );
            // A delete trigger on a parent or a dependant may only stamp sync_mtime.
            for (name, sql) in strings(
                &db,
                "SELECT name, sql FROM sqlite_master WHERE type = 'trigger'",
            ) {
                let upper = sql.to_uppercase();
                let on_delete_of = reached
                    .iter()
                    .any(|t| upper.contains(&format!("DELETE ON {}", t.to_uppercase())));
                if on_delete_of {
                    let body = upper.split(" BEGIN ").nth(1).unwrap_or_default();
                    let stamps_only = body.trim_start().starts_with("UPDATE")
                        && body.contains("SET SYNC_MTIME =")
                        && body.matches(';').count() == 1;
                    assert!(
                        stamps_only,
                        "delete trigger {name} writes more than sync_mtime: {sql}"
                    );
                }
            }
        }
        // A cascade that the row version covers is a versioned field of the row.
        fn versioned_field<T: Cascading>(row: &T) {
            let value = serde_json::to_value(row).unwrap();
            for c in T::CASCADES {
                if let CoveredBy::RowVersion(field) = c.covered_by {
                    assert!(
                        value.get(field).is_some(),
                        "{} has no field {field}",
                        T::KIND
                    );
                    assert!(
                        !T::NOT_VERSIONED.contains(&field),
                        "{} leaves {field} out",
                        T::KIND
                    );
                }
            }
        }
        let f = fixture();
        versioned_field(&f.group);
        versioned_field(&f.user);
        versioned_field(&f.provider);
        let merge: BTreeSet<(String, String, String)> =
            crate::config_db::iam_merge::merge_cascades()
                .into_iter()
                .map(|(c, col, p)| (c.to_string(), col.to_string(), p.to_string()))
                .collect();
        assert_eq!(
            merge, declared,
            "the sync merge drops other children than the schema"
        );
    }
}
