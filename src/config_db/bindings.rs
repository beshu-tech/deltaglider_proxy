// SPDX-License-Identifier: BUSL-1.1

//! The node-local binding of each user's (uid, id) to a random token
//! (`user_bindings`, schema v33), and the read proof made from it. A stored
//! user reference holds the token; it resolves only while the pair keeps it.

use std::collections::HashMap;

use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};

use super::{ConfigDb, ConfigDbError};
use crate::iam::{Group, IamUser};

/// A random 128-bit value of one (uid, id) binding; never sent to a client.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct BindingToken([u8; 16]);

impl std::fmt::Debug for BindingToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "BindingToken({}..)", &hex::encode(self.0)[..8])
    }
}

impl BindingToken {
    fn from_blob(blob: &[u8]) -> Option<Self> {
        Some(Self(blob.try_into().ok()?))
    }

    /// A fixed token for unit tests that need a reference with no DB.
    #[cfg(test)]
    pub(crate) fn for_tests(byte: u8) -> Self {
        Self([byte; 16])
    }
}

impl Serialize for BindingToken {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&hex::encode(self.0))
    }
}

impl schemars::JsonSchema for BindingToken {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "BindingToken".into()
    }
    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "description": "A user binding token: 32 lowercase hex characters.",
            "type": "string",
            "pattern": "^[0-9a-f]{32}$"
        })
    }
}

impl<'de> Deserialize<'de> for BindingToken {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        let bytes = hex::decode(&text).map_err(serde::de::Error::custom)?;
        Self::from_blob(&bytes).ok_or_else(|| serde::de::Error::custom("token length"))
    }
}

/// The binding of every user, by user id, read with the rows in one transaction.
#[derive(Clone, Default, Debug)]
pub struct UserBindings(HashMap<i64, (String, BindingToken)>);

impl UserBindings {
    /// The uid and token bound to the user id `id`.
    pub fn get(&self, id: i64) -> Option<(&str, BindingToken)> {
        self.0.get(&id).map(|(uid, t)| (uid.as_str(), *t))
    }

    /// Bindings that unit tests set by hand.
    #[cfg(test)]
    pub(crate) fn for_tests(rows: impl IntoIterator<Item = (i64, String, BindingToken)>) -> Self {
        Self(
            rows.into_iter()
                .map(|(id, uid, t)| (id, (uid, t)))
                .collect(),
        )
    }
}

/// (uid, id, token) as one config DB transaction read them. Only this module
/// makes one, from a SELECT that joins `user_bindings`; nothing turns an
/// `IamUser` or an index row into one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadBinding {
    uid: String,
    id: i64,
    token: BindingToken,
}

impl ReadBinding {
    /// The user id that was read.
    pub fn id(&self) -> i64 {
        self.id
    }

    /// The uid that was read.
    pub fn uid(&self) -> &str {
        &self.uid
    }

    /// The token that was read.
    pub fn token(&self) -> BindingToken {
        self.token
    }
}

/// The rows an IAM index is built from, read in ONE transaction.
pub struct IamSnapshot {
    pub users: Vec<IamUser>,
    pub groups: Vec<Group>,
    pub bindings: UserBindings,
}

impl ConfigDb {
    /// Users, groups and their bindings in ONE read (a savepoint, rolled back).
    pub fn load_iam_snapshot(&self) -> Result<IamSnapshot, ConfigDbError> {
        let _read = self.savepoint()?;
        Ok(IamSnapshot {
            users: self.load_users()?,
            groups: self.load_groups()?,
            bindings: self.load_bindings()?,
        })
    }

    fn load_bindings(&self) -> Result<UserBindings, ConfigDbError> {
        let mut stmt = self.conn.prepare(
            "SELECT u.id, b.uid, b.token FROM users u \
             JOIN user_bindings b ON b.uid = u.uid AND b.id = u.id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Vec<u8>>(2)?,
            ))
        })?;
        let mut out = HashMap::new();
        for row in rows {
            let (id, uid, blob) = row?;
            if let Some(token) = BindingToken::from_blob(&blob) {
                out.insert(id, (uid, token));
            }
        }
        Ok(UserBindings(out))
    }

    /// The binding of the user `user_id` as this transaction sees it now.
    pub(crate) fn read_binding(&self, user_id: i64) -> Result<Option<ReadBinding>, ConfigDbError> {
        let row = self
            .conn
            .query_row(
                "SELECT b.uid, b.token FROM users u \
                 JOIN user_bindings b ON b.uid = u.uid AND b.id = u.id WHERE u.id = ?1",
                [user_id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?)),
            )
            .optional()?;
        Ok(row.and_then(|(uid, blob)| {
            Some(ReadBinding {
                uid,
                id: user_id,
                token: BindingToken::from_blob(&blob)?,
            })
        }))
    }

    /// Drop every binding without a live row: the start of a merge write, so
    /// that only a pair live before the merge keeps its token.
    pub(crate) fn drop_orphan_bindings(conn: &rusqlite::Connection) -> Result<(), ConfigDbError> {
        conn.execute(
            "DELETE FROM main.user_bindings WHERE NOT EXISTS (SELECT 1 FROM main.users u \
             WHERE u.uid = user_bindings.uid AND u.id = user_bindings.id)",
            [],
        )?;
        Ok(())
    }

    /// Drop the bindings of `uids`: their pairs get new tokens when written.
    pub(crate) fn drop_bindings_of(
        conn: &rusqlite::Connection,
        uids: &[String],
    ) -> Result<(), ConfigDbError> {
        for uid in uids {
            conn.execute("DELETE FROM main.user_bindings WHERE uid = ?1", [uid])?;
        }
        Ok(())
    }

    /// Give every binding a new token: every stored reference made before stops.
    pub(crate) fn replace_every_token(conn: &rusqlite::Connection) -> Result<(), ConfigDbError> {
        conn.execute("UPDATE main.user_bindings SET token = randomblob(16)", [])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config_db::USER_BINDINGS_SQL;

    const SECRET: &str = "a-usable-secret-0123456789abcdef";

    fn token(db: &ConfigDb, uid: &str, id: i64) -> Option<Vec<u8>> {
        db.conn
            .query_row(
                "SELECT token FROM user_bindings WHERE uid = ?1 AND id = ?2",
                rusqlite::params![uid, id],
                |r| r.get(0),
            )
            .optional()
            .unwrap()
    }

    fn count(db: &ConfigDb) -> i64 {
        db.conn
            .query_row("SELECT count(*) FROM user_bindings", [], |r| r.get(0))
            .unwrap()
    }

    fn uid_of(db: &ConfigDb, id: i64) -> String {
        db.conn
            .query_row("SELECT uid FROM users WHERE id = ?1", [id], |r| r.get(0))
            .unwrap()
    }

    /// Every write that changes a user's (uid, id) gives the pair a new token;
    /// a write that keeps the pair keeps it.
    #[test]
    fn binding_tokens_follow_the_pairs() {
        let db = ConfigDb::in_memory("pw").unwrap();
        let a = db
            .create_user("a", "AKA0000000000001", SECRET, true, &[])
            .unwrap();
        let b = db
            .create_user("b", "AKB0000000000001", SECRET, true, &[])
            .unwrap();
        let (ua, ub) = (uid_of(&db, a.id), uid_of(&db, b.id));
        let ta = token(&db, &ua, a.id).expect("a create binds");
        let tb = token(&db, &ub, b.id).expect("b create binds");
        // An edit of another column keeps the token.
        db.conn
            .execute("UPDATE users SET name = 'a2' WHERE id = ?1", [a.id])
            .unwrap();
        assert_eq!(token(&db, &ua, a.id), Some(ta.clone()));
        // DELETE + INSERT of the same pair keeps it (a merge write).
        let tx = db.savepoint().unwrap();
        db.conn
            .execute("DELETE FROM users WHERE id = ?1", [a.id])
            .unwrap();
        db.conn
            .execute(
                "INSERT INTO users (id, uid, name, access_key_id, secret_access_key) \
                 VALUES (?1, ?2, 'a', 'AKA0000000000001', ?3)",
                rusqlite::params![a.id, ua, SECRET],
            )
            .unwrap();
        tx.commit().unwrap();
        assert_eq!(token(&db, &ua, a.id), Some(ta.clone()));
        // An id swap in one transaction: both pairs are new, no UNIQUE error.
        let tx = db.savepoint().unwrap();
        db.conn.execute("DELETE FROM users", []).unwrap();
        for (id, uid, ak) in [
            (b.id, &ua, "AKA0000000000001"),
            (a.id, &ub, "AKB0000000000001"),
        ] {
            db.conn
                .execute(
                    "INSERT INTO users (id, uid, name, access_key_id, secret_access_key) \
                     VALUES (?1, ?2, ?3, ?3, ?4)",
                    rusqlite::params![id, uid, ak, SECRET],
                )
                .unwrap();
        }
        tx.commit().unwrap();
        let (ta2, tb2) = (
            token(&db, &ua, b.id).unwrap(),
            token(&db, &ub, a.id).unwrap(),
        );
        assert!(ta2 != ta && ta2 != tb && tb2 != ta && tb2 != tb);
        assert_eq!(count(&db), 2);
        // UPDATE of the uid: a new token; the NULL phase of a rebind holds none.
        db.conn
            .execute("UPDATE users SET uid = NULL WHERE id = ?1", [b.id])
            .unwrap();
        assert_eq!(token(&db, &ua, b.id), None);
        let fresh = "0123456789abcdef0123456789abcdef";
        db.conn
            .execute(
                "UPDATE users SET uid = ?1 WHERE id = ?2",
                rusqlite::params![fresh, b.id],
            )
            .unwrap();
        assert!(token(&db, fresh, b.id).is_some());
        // A deleted user keeps its binding until a merge drops orphans.
        db.conn
            .execute("DELETE FROM users WHERE id = ?1", [a.id])
            .unwrap();
        assert!(token(&db, &ub, a.id).is_some());
        ConfigDb::drop_orphan_bindings(&db.conn).unwrap();
        assert_eq!(token(&db, &ub, a.id), None);
        // Replacing every token changes each one.
        let before = token(&db, fresh, b.id).unwrap();
        ConfigDb::replace_every_token(&db.conn).unwrap();
        assert_ne!(token(&db, fresh, b.id).unwrap(), before);
    }

    /// The triggers and the table exist in a fresh DB (a later rebuild of
    /// `users` must keep them).
    #[test]
    fn the_binding_triggers_exist() {
        let db = ConfigDb::in_memory("pw").unwrap();
        for name in [
            "user_bindings",
            "trg_users_bind_insert",
            "trg_users_bind_update",
        ] {
            let n: i64 = db
                .conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE name = ?1",
                    [name],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(n, 1, "{name} in {USER_BINDINGS_SQL}");
        }
    }

    /// A migrated v32 file binds every existing user.
    #[test]
    fn a_v32_file_binds_every_user_at_the_upgrade() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.db");
        {
            let old = ConfigDb::create_v29_for_test(&path, "pw");
            old.create_user("a", "AKA0000000000001", SECRET, true, &[])
                .unwrap();
            crate::config_db::step_v29_to_v30(&old.conn).unwrap();
            crate::config_db::step_v30_to_v31(&old.conn).unwrap();
            crate::config_db::step_v31_to_v32(&old.conn).unwrap();
            old.conn.pragma_update(None, "user_version", 32).unwrap();
        }
        let db = ConfigDb::open_or_create(&path, "pw").unwrap();
        assert_eq!(count(&db), 1);
        let snap = db.load_iam_snapshot().unwrap();
        let id = snap.users[0].id;
        assert!(snap.bindings.get(id).is_some());
        assert_eq!(db.read_binding(id).unwrap().unwrap().id(), id);
    }
}
