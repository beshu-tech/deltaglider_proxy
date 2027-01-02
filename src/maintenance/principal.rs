// SPDX-License-Identifier: BUSL-1.1

//! Who started a browser job (delete, copy, move): the job acts with this
//! principal's permissions, judged again on every page, and only this
//! principal (or an admin) cancels or sees it.

use std::net::IpAddr;

use serde::{Deserialize, Serialize};

use crate::iam::user_ref::{KeyedRef, UserRef};
use crate::iam::{IamIndex, IamUser};

/// What a session holds about its user. An admin job copies it unchanged: a
/// login-as admin's job stays bound to the key it signed in with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "via", rename_all = "snake_case")]
pub enum SessionRef {
    /// Signed in with an access key: a key change by any writer ends it.
    Keyed { user: KeyedRef },
    /// Signed in through OAuth/OIDC.
    User { user: UserRef },
}

impl SessionRef {
    /// The row this reference names in `index`, or `None` (changed or gone).
    pub fn resolve<'a>(&self, index: &'a IamIndex) -> Option<&'a IamUser> {
        match self {
            Self::Keyed { user } => index.resolve_keyed(user),
            Self::User { user } => index.resolve_user(user),
        }
    }

    /// The reference without the key.
    pub fn user_ref(&self) -> &UserRef {
        match self {
            Self::Keyed { user } => user.user_ref(),
            Self::User { user } => user,
        }
    }

    /// The session's reference, `None` for a session with no IAM user.
    pub fn of_session(method: &crate::session::AuthMethod) -> Option<Self> {
        use crate::session::AuthMethod;
        match method {
            AuthMethod::IamLoginAs { user } | AuthMethod::IamBrowserLift { user } => {
                Some(Self::Keyed { user: user.clone() })
            }
            AuthMethod::External { user, .. } => Some(Self::User { user: user.clone() }),
            AuthMethod::Bootstrap | AuthMethod::OpenLift => None,
        }
    }
}

/// Which admin started a job: judged again on every page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AdminWho {
    /// The holder of the bootstrap password: it cannot be demoted.
    Bootstrap,
    /// An IAM admin: the session's reference, as it signed in.
    Session { session: SessionRef },
}

impl AdminWho {
    /// Who an admin session is; `None` for a session that is never admin.
    pub fn of_session(method: &crate::session::AuthMethod) -> Option<Self> {
        use crate::session::AuthMethod;
        match method {
            AuthMethod::Bootstrap => Some(Self::Bootstrap),
            AuthMethod::IamLoginAs { .. } | AuthMethod::External { .. } => {
                SessionRef::of_session(method).map(|session| Self::Session { session })
            }
            AuthMethod::IamBrowserLift { .. } | AuthMethod::OpenLift => None,
        }
    }
}

/// Who started the job; the job acts with this principal's permissions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Principal {
    /// An admin session: no per-key check, but the admin must still be an
    /// enabled admin on every page. `client_ip` is the session's address
    /// (`aws:SourceIp` of the admin rule).
    Admin {
        who: AdminWho,
        client_ip: Option<IpAddr>,
    },
    /// Open access: no per-key check while IAM stays off.
    Open,
    /// An IAM user, by its reference (a key rotation keeps the job, A2
    /// #171), and the address its session came from (`aws:SourceIp`).
    User {
        user: UserRef,
        client_ip: Option<IpAddr>,
    },
}

#[cfg(test)]
impl Principal {
    pub(crate) fn bootstrap_admin() -> Self {
        Principal::Admin {
            who: AdminWho::Bootstrap,
            client_ip: None,
        }
    }
}

/// THE message of a job row whose principal this release cannot read.
pub const OLDER_RELEASE_JOB: &str =
    "this job was started by an older release; it does not run. Start it again";

/// Parse a browser job's params; a principal that does not parse (a row of
/// an older release) gives [`OLDER_RELEASE_JOB`] for every job kind.
pub fn parse_job_params<T: serde::de::DeserializeOwned>(
    json: &str,
    what: &str,
) -> Result<T, String> {
    #[derive(Deserialize)]
    struct Stored {
        principal: serde_json::Value,
    }
    if let Ok(stored) = serde_json::from_str::<Stored>(json) {
        if serde_json::from_value::<Principal>(stored.principal).is_err() {
            return Err(OLDER_RELEASE_JOB.to_string());
        }
    }
    serde_json::from_str(json).map_err(|e| format!("invalid {what} params: {e}"))
}

/// The principal of a job row of an older release (key and id), read only
/// so that its starter still sees and removes the failed row.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct LegacyPrincipal {
    access_key_id: String,
    user_id: Option<i64>,
}

/// Pure: may `session` cancel (or see) a job that `job_params` (the job row's
/// params JSON) says was started by its stored principal? An admin or open
/// session cancels any job. A user cancels the jobs of the same reference,
/// also one it started as an admin before it lost the role.
/// A row of an older release is its starter's when the session's row holds the
/// stored id and `session_key`, the session's current key, is the stored key.
/// The display name is never an input. An unreadable row denies a user.
pub fn may_cancel(
    session: &Principal,
    session_key: Option<&str>,
    job_params: Option<&str>,
) -> bool {
    match session {
        Principal::Admin { .. } | Principal::Open => true,
        Principal::User { user, .. } => {
            let Some(params) = job_params else {
                return false;
            };
            match stored_principal(params) {
                Some(Principal::User { user: owner, .. }) => return owner == *user,
                // Its starter, demoted since: now a user session of the same person.
                Some(Principal::Admin {
                    who: AdminWho::Session { session: owner },
                    ..
                }) => return owner.user_ref() == user,
                // Any other current-format principal is not this user's.
                Some(_) => return false,
                None => {}
            }
            matches!(
                (legacy_principal(params), session_key),
                (Some(LegacyPrincipal { access_key_id, user_id: Some(id) }), Some(key))
                    if user.id() == id && key == access_key_id
            )
        }
    }
}

/// The `principal` field of a browser job's params; `None` when the row
/// has none or does not parse.
pub fn stored_principal(job_params: &str) -> Option<Principal> {
    #[derive(Deserialize)]
    struct Stored {
        principal: Principal,
    }
    serde_json::from_str::<Stored>(job_params)
        .ok()
        .map(|s| s.principal)
}

fn legacy_principal(job_params: &str) -> Option<LegacyPrincipal> {
    #[derive(Deserialize)]
    struct Stored {
        principal: LegacyPrincipal,
    }
    serde_json::from_str::<Stored>(job_params)
        .ok()
        .map(|s| s.principal)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config_db::bindings::BindingToken;

    const UID: &str = "0123456789abcdef0123456789abcdef";

    fn uref(id: i64, token: u8) -> UserRef {
        UserRef::for_tests(UID, id, BindingToken::for_tests(token))
    }

    fn user(id: i64, token: u8) -> Principal {
        Principal::User {
            user: uref(id, token),
            client_ip: None,
        }
    }

    fn row(principal: Principal) -> String {
        serde_json::json!({ "prefixes": ["a/"], "keys": [], "principal": principal }).to_string()
    }

    /// The cancel decision table. The display name is not an input.
    #[test]
    fn may_cancel_compares_references() {
        let admin = Principal::bootstrap_admin();
        let admin_job = row(admin.clone());
        let open_job = row(Principal::Open);
        let dana_job = row(user(7, 1));
        let bad = Some("{not json");
        #[rustfmt::skip]
        let table: [(&Principal, Option<&str>, bool, &str); 10] = [
            (&admin, Some(&admin_job), true, "admin cancels an admin job"),
            (&admin, Some(&dana_job), true, "admin cancels a user job"),
            (&admin, bad, true, "admin cancels an unreadable row"),
            (&Principal::Open, Some(&dana_job), true, "open cancels any"),
            (&user(7, 1), Some(&dana_job), true, "a user cancels its own"),
            (&user(8, 1), Some(&dana_job), false, "another id"),
            (&user(7, 2), Some(&dana_job), false, "the same id under another token: another person"),
            (&user(7, 1), Some(&admin_job), false, "a user cannot cancel an admin job"),
            (&user(7, 1), Some(&open_job), false, "a user cannot cancel an open job"),
            (&user(7, 1), None, false, "a row without params denies a user"),
        ];
        for (session, params, want, why) in table {
            assert_eq!(may_cancel(session, None, params), want, "{why}");
        }
        assert!(
            !may_cancel(&user(7, 1), None, bad),
            "an unreadable row denies a user"
        );
    }

    /// An admin who lost the admin role still sees (and cancels) the job it
    /// started as admin: its session is now a user session of the same person.
    #[test]
    fn a_demoted_admin_keeps_its_own_job() {
        let sso_admin = |id, token| Principal::Admin {
            who: AdminWho::Session {
                session: SessionRef::User {
                    user: uref(id, token),
                },
            },
            client_ip: None,
        };
        let own = row(sso_admin(7, 1));
        assert!(may_cancel(&user(7, 1), None, Some(&own)), "its own job");
        assert!(!may_cancel(&user(8, 1), None, Some(&own)), "another id");
        assert!(
            !may_cancel(&user(7, 2), None, Some(&own)),
            "the same id under another token: another person"
        );
    }

    /// A row of an older release fails with one message for every job kind,
    /// and its starter (same id AND same key) still sees it.
    #[test]
    fn old_rows_of_every_kind_fail_with_the_older_release_message() {
        let legacy_user = r#"{"prefixes":["a/"],"keys":[],"principal":{"type":"user","access_key_id":"AKOLD","client_ip":null,"user_id":7}}"#;
        let legacy_admin = r#"{"prefixes":["a/"],"keys":[],"principal":{"type":"admin","who":{"kind":"iam_key","access_key_id":"AK"},"client_ip":null}}"#;
        let legacy_no_who =
            r#"{"prefixes":["a/"],"keys":[],"principal":{"type":"admin","client_ip":null}}"#;
        for row in [legacy_user, legacy_admin, legacy_no_who] {
            assert_eq!(
                crate::maintenance::delete::parse_params(row).unwrap_err(),
                OLDER_RELEASE_JOB
            );
        }
        let legacy_copy = r#"{"source_bucket":"a","dest_bucket":"b","items":[],"principal":{"type":"user","access_key_id":"AKOLD","client_ip":null,"user_id":7}}"#;
        assert_eq!(
            crate::maintenance::bulk_copy::parse_params(legacy_copy).unwrap_err(),
            OLDER_RELEASE_JOB
        );
        let me = uref(7, 1);
        let session = Principal::User {
            user: me.clone(),
            client_ip: None,
        };
        let other = Principal::User {
            user: uref(8, 1),
            client_ip: None,
        };
        assert!(
            may_cancel(&session, Some("AKOLD"), Some(legacy_user)),
            "the starter sees it"
        );
        assert!(
            !may_cancel(&session, Some("AKNEW"), Some(legacy_user)),
            "another key"
        );
        assert!(
            !may_cancel(&other, Some("AKOLD"), Some(legacy_user)),
            "another id"
        );
        assert!(!may_cancel(&session, None, Some(legacy_user)));
    }

    /// A row that parses as a current-format principal is never read as an older row too.
    #[test]
    fn a_current_format_row_with_old_fields_is_not_a_users() {
        let open_row = r#"{"principal":{"type":"open","access_key_id":"AK","user_id":7}}"#;
        assert_eq!(stored_principal(open_row), Some(Principal::Open));
        assert!(
            legacy_principal(open_row).is_some(),
            "it also reads as an older row"
        );
        assert!(!may_cancel(&user(7, 1), Some("AK"), Some(open_row)));
    }
}
