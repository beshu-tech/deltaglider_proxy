// SPDX-License-Identifier: BUSL-1.1

//! A user as a session or a stored job names it: the node-local (uid, id)
//! binding and its token. A reference resolves only while the row at
//! (uid, id) still holds the token; every change of a pair makes a new token
//! (`config_db::bindings`), so a reference never moves to another person.

use serde::{Deserialize, Serialize};

use super::{IamIndex, IamUser};
use crate::config_db::bindings::{BindingToken, ReadBinding};

/// A user reference. Fields private: made only from a [`PublishedUser`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserRef {
    uid: String,
    id: i64,
    token: BindingToken,
}

/// The reference of a session that signed in with an access key: the key is
/// part of its identity, so a key change by any writer ends the session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyedRef {
    user: UserRef,
    minted_key: String,
}

/// A row of an index together with its binding; the only input of a reference.
pub struct PublishedUser<'a> {
    user: &'a IamUser,
    uid: &'a str,
    token: BindingToken,
}

impl<'a> PublishedUser<'a> {
    /// The row.
    pub fn user(&self) -> &'a IamUser {
        self.user
    }
}

/// Why a key and secret found no user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyLoginFailure {
    UnknownKey,
    BadSecretOrDisabled,
}

impl UserRef {
    /// The reference of a published row.
    pub fn of(user: &PublishedUser<'_>) -> Self {
        Self {
            uid: user.uid.to_string(),
            id: user.user.id,
            token: user.token,
        }
    }

    /// The user's database id at the time the reference was made.
    pub fn id(&self) -> i64 {
        self.id
    }

    /// The user's sync identity (the same on every node).
    pub fn uid(&self) -> &str {
        &self.uid
    }

    /// A reference with chosen parts, for unit tests with no DB.
    #[cfg(test)]
    pub(crate) fn for_tests(uid: &str, id: i64, token: BindingToken) -> Self {
        Self {
            uid: uid.into(),
            id,
            token,
        }
    }
}

impl KeyedRef {
    /// The reference of a published row and the key it signed in with.
    pub fn of(user: &PublishedUser<'_>) -> Self {
        Self {
            user: UserRef::of(user),
            minted_key: user.user.access_key_id.clone(),
        }
    }

    /// The access key the session signed in with (its revocation identity).
    pub fn access_key_id(&self) -> &str {
        &self.minted_key
    }

    /// The reference without the key: what a user job copies (a key rotation keeps the job).
    pub fn user_ref(&self) -> &UserRef {
        &self.user
    }

    /// The same session after its user's key changed to `new` (the judge of a
    /// key-changing write only; never stored).
    pub(crate) fn with_key(&self, new: &str) -> Self {
        Self {
            user: self.user.clone(),
            minted_key: new.to_string(),
        }
    }

    /// A keyed reference for unit tests with no DB.
    #[cfg(test)]
    pub(crate) fn for_tests(key: &str) -> Self {
        Self {
            user: UserRef::for_tests(
                "0123456789abcdef0123456789abcdef",
                0,
                BindingToken::for_tests(0),
            ),
            minted_key: key.into(),
        }
    }
}

impl IamIndex {
    fn published<'a>(&'a self, user: &'a IamUser) -> Option<PublishedUser<'a>> {
        let (uid, token) = self.bindings.get(user.id)?;
        Some(PublishedUser { user, uid, token })
    }

    /// The row a reference names, while the row at its (uid, id) still holds its token.
    pub fn resolve_user(&self, r: &UserRef) -> Option<&IamUser> {
        let (uid, token) = self.bindings.get(r.id)?;
        if uid != r.uid || token != r.token {
            return None;
        }
        self.get_by_id(r.id)
    }

    /// [`Self::resolve_user`], and the row still signs in with the key of the session.
    pub fn resolve_keyed(&self, r: &KeyedRef) -> Option<&IamUser> {
        self.resolve_user(&r.user)
            .filter(|u| u.access_key_id == r.minted_key)
    }

    /// The row with exactly the binding that a config DB transaction read.
    pub fn user_by_binding(&self, b: &ReadBinding) -> Option<PublishedUser<'_>> {
        let (uid, token) = self.bindings.get(b.id())?;
        if uid != b.uid() || token != b.token() {
            return None;
        }
        self.published(self.get_by_id(b.id())?)
    }

    /// The row of an access key whose secret matches (constant time) and that may sign in.
    pub fn user_by_key_and_secret(
        &self,
        access_key_id: &str,
        secret: &str,
    ) -> Result<PublishedUser<'_>, KeyLoginFailure> {
        let user = self.get(access_key_id).ok_or(KeyLoginFailure::UnknownKey)?;
        let usable = user.enabled && super::secret::is_usable(&user.secret_access_key);
        if !usable
            || !crate::security::secret_eq(user.secret_access_key.as_bytes(), secret.as_bytes())
        {
            return Err(KeyLoginFailure::BadSecretOrDisabled);
        }
        self.published(user).ok_or(KeyLoginFailure::UnknownKey)
    }
}

#[cfg(test)]
impl IamIndex {
    /// The index with a binding for every user (uid from the id, token 1), for unit tests with no DB.
    pub(crate) fn bound_for_tests(self) -> Self {
        let rows: Vec<_> = self
            .users
            .values()
            .map(|u| {
                (
                    u.user.id,
                    format!("{:032x}", u.user.id),
                    BindingToken::for_tests(1),
                )
            })
            .collect();
        self.with_test_bindings(crate::config_db::bindings::UserBindings::for_tests(rows))
    }

    /// The keyed reference of the user of `access_key_id`; one that resolves to nobody when no bound row holds the key.
    pub(crate) fn keyed_ref_for_tests(&self, access_key_id: &str) -> KeyedRef {
        match self.get(access_key_id).and_then(|u| self.published(u)) {
            Some(p) => KeyedRef::of(&p),
            None => KeyedRef::for_tests(access_key_id),
        }
    }

    /// The reference of the user `id`; one that resolves to nobody when no bound row has the id.
    pub(crate) fn user_ref_for_tests(&self, id: i64) -> UserRef {
        match self.get_by_id(id).and_then(|u| self.published(u)) {
            Some(p) => UserRef::of(&p),
            None => UserRef::for_tests(
                "ffffffffffffffffffffffffffffffff",
                id,
                BindingToken::for_tests(9),
            ),
        }
    }
}

#[cfg(test)]
impl UserRef {
    /// The reference that [`IamIndex::bound_for_tests`] gives the user `id`.
    pub(crate) fn bound_for_tests(id: i64) -> Self {
        Self::for_tests(&format!("{id:032x}"), id, BindingToken::for_tests(1))
    }
}

#[cfg(test)]
impl KeyedRef {
    /// The keyed reference that [`IamIndex::bound_for_tests`] gives the user `id` with `key`.
    pub(crate) fn bound_for_tests(id: i64, key: &str) -> Self {
        Self {
            user: UserRef::bound_for_tests(id),
            minted_key: key.into(),
        }
    }
}
