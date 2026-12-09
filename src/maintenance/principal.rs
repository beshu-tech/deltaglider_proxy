// SPDX-License-Identifier: BUSL-1.1

//! Who started a browser job (delete, copy, move): the job acts with this
//! principal's permissions, judged again on every page, and only this
//! principal (or an admin) cancels or sees it.

use std::net::IpAddr;

use serde::{Deserialize, Serialize};

/// Which admin started a job: what `session_principal_is_admin` needs to
/// judge the admin again on every page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AdminWho {
    /// The holder of the bootstrap password: it cannot be demoted.
    Bootstrap,
    /// An IAM admin who signed in with an access key.
    IamKey { access_key_id: String },
    /// An admin who signed in through OAuth/OIDC: the user's database id.
    User { user_id: i64 },
}

impl AdminWho {
    /// Who an admin session is; `None` for a session that is never admin.
    pub fn of_session(method: &crate::session::AuthMethod) -> Option<Self> {
        use crate::session::AuthMethod;
        match method {
            AuthMethod::Bootstrap => Some(Self::Bootstrap),
            AuthMethod::IamLoginAs { access_key_id } => Some(Self::IamKey {
                access_key_id: access_key_id.clone(),
            }),
            AuthMethod::External { user_id, .. } => Some(Self::User { user_id: *user_id }),
            AuthMethod::IamBrowserLift { .. } | AuthMethod::OpenLift => None,
        }
    }

    /// The session method that the admin rule judges.
    pub fn session_method(&self) -> crate::session::AuthMethod {
        use crate::session::AuthMethod;
        match self {
            Self::Bootstrap => AuthMethod::Bootstrap,
            Self::IamKey { access_key_id } => AuthMethod::IamLoginAs {
                access_key_id: access_key_id.clone(),
            },
            Self::User { user_id } => AuthMethod::External {
                provider_name: String::new(),
                user_id: *user_id,
            },
        }
    }
}

/// Who started the job; the job acts with this principal's permissions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Principal {
    /// An admin session: no per-key check, but the admin must still be an
    /// enabled admin on every page. `client_ip` is the session's address
    /// (`aws:SourceIp` of the admin rule). A row of an older release has no
    /// `who`: it does not parse and the job fails (`parse_params`).
    Admin {
        who: AdminWho,
        client_ip: Option<IpAddr>,
    },
    /// Open access: no per-key check while IAM stays off.
    Open,
    /// An IAM user, and the address its session came from (`aws:SourceIp`).
    /// `user_id` is the user's database id: it stays the same when the keys
    /// rotate, so the owner still cancels the job and the job still acts as
    /// the user (A2, #171). A row from an older release has none; it is
    /// judged by `access_key_id`.
    User {
        access_key_id: String,
        client_ip: Option<IpAddr>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        user_id: Option<i64>,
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

/// Pure: may `session` cancel (or see) a job that `job_params` (the job row's
/// params JSON) says was started by its stored principal? An admin or open session
/// cancels any job. A user cancels the jobs of the same IAM user: the same
/// database id, which a key rotation keeps; a row without an id (an older
/// release) is judged by the access key id. The decision never uses a
/// display name: a user may be NAMED `admin`, and an OIDC name claim is free
/// text. An unreadable row denies a user.
pub fn may_cancel(session: &Principal, job_params: Option<&str>) -> bool {
    match session {
        Principal::Admin { .. } | Principal::Open => true,
        Principal::User {
            access_key_id,
            user_id,
            ..
        } => matches!(
            job_params.and_then(stored_principal),
            Some(Principal::User { access_key_id: owner_key, user_id: owner_id, .. })
                if match (user_id, owner_id) {
                    (Some(session_id), Some(owner_id)) => *session_id == owner_id,
                    _ => owner_key == *access_key_id,
                }
        ),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn user(ak: &str) -> Principal {
        Principal::User {
            access_key_id: ak.into(),
            client_ip: None,
            user_id: None,
        }
    }

    fn user_with_id(ak: &str, id: i64) -> Principal {
        Principal::User {
            access_key_id: ak.into(),
            client_ip: None,
            user_id: Some(id),
        }
    }

    fn row(principal: Principal) -> String {
        serde_json::json!({ "prefixes": ["a/"], "keys": [], "principal": principal }).to_string()
    }

    /// F35: the cancel decision table. The display name is not an input.
    #[test]
    fn may_cancel_compares_principals() {
        let admin = Principal::bootstrap_admin();
        let admin_job = row(admin.clone());
        let open_job = row(Principal::Open);
        let dana_job = row(user("AKDANA"));
        let bad = Some("{not json");
        #[rustfmt::skip]
        let table: [(&Principal, Option<&str>, bool, &str); 11] = [
            (&admin, Some(&admin_job), true, "admin cancels an admin job"),
            (&admin, Some(&dana_job), true, "admin cancels a user job"),
            (&admin, bad, true, "admin cancels an unreadable row"),
            (&Principal::Open, Some(&dana_job), true, "open cancels any"),
            (&user("AKDANA"), Some(&dana_job), true, "a user cancels its own"),
            (&user("AKOTHER"), Some(&dana_job), false, "a user cannot cancel another user's"),
            (&user("AKADMINUSER"), Some(&admin_job), false, "a user (even one named admin) cannot cancel an admin job"),
            (&user("AKADMINUSER"), Some(&open_job), false, "a user cannot cancel an open job"),
            (&user("AKDANA"), None, false, "a row without params denies a user"),
            (&user("AKDANA"), bad, false, "an unreadable row denies a user"),
            (&user("akdana"), Some(&dana_job), false, "access key ids match exactly"),
        ];
        for (session, params, want, why) in table {
            assert_eq!(may_cancel(session, params), want, "{why}");
        }
    }

    /// A2 (#171): the owner cancels after a key rotation (same id, new key);
    /// a different user that holds the old key id does not.
    #[test]
    fn the_owner_cancels_after_a_key_rotation() {
        let job_before_rotation = row(user_with_id("AKOLD", 7));
        #[rustfmt::skip]
        let table: [(Principal, bool, &str); 5] = [
            (user_with_id("AKNEW", 7), true, "same id, rotated key"),
            (user_with_id("AKOLD", 7), true, "same id, same key"),
            (user_with_id("AKOLD", 8), false, "another user that holds the old key id"),
            (user_with_id("AKNEW", 8), false, "another user"),
            (user("AKOLD"), true, "a session without an id falls back to the key"),
        ];
        for (session, want, why) in table {
            assert_eq!(
                may_cancel(&session, Some(&job_before_rotation)),
                want,
                "{why}"
            );
        }
        // A row of an older release has no id: judged by the key.
        let old_row = row(user("AKOLD"));
        assert!(may_cancel(&user_with_id("AKOLD", 7), Some(&old_row)));
        assert!(!may_cancel(&user_with_id("AKNEW", 7), Some(&old_row)));
        // The old row format (no `user_id`) still parses.
        let legacy = r#"{"prefixes":["a/"],"keys":[],"principal":{"type":"user","access_key_id":"AK","client_ip":null}}"#;
        assert!(matches!(
            crate::maintenance::delete::parse_params(legacy)
                .unwrap()
                .principal,
            Principal::User { user_id: None, .. }
        ));
    }
}
