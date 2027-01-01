// SPDX-License-Identifier: BUSL-1.1

//! THE choke point of IAM writes. Every mutator of the users, groups,
//! memberships, mapping rules and kept-aside rows is a method of [`IamTx`], and only
//! [`ConfigDb::iam_write`] makes one. For an admin-session write it judges
//! the rows the write leaves, inside the savepoint, with the same rule as
//! the admin gate: the session's next request must still be an admin's.

use super::auth_providers::{
    AuthProviderConfig, CreateAuthProviderRequest, CreateMappingRuleRequest, ExternalIdentity,
    GroupMappingRule, SignInSubject, UpdateAuthProviderRequest, UpdateMappingRuleRequest,
};
use super::restore::{BootstrapPair, IamBackup, IamRestoreMode, ImportResult};
use super::{ConfigDb, ConfigDbError};
use crate::api::admin::row_version::{CheckedDelete, CheckedRow};
use crate::api::admin::SessionActor;
use crate::iam::{
    CurrentIam, EmptyIamOutcome, Group, IamDiff, IamIndex, IamUser, Permission, ReconcileStats,
};
use rusqlite::Connection;
use tracing::warn;

/// Who writes: an admin session (judged), or a named unattended writer.
#[derive(Debug, Clone)]
pub enum WriteActor {
    /// An admin session; only `AdminSessionCheck::write_actor` makes one.
    Session(SessionActor),
    Unattended(Unattended),
}

/// Why a write is not judged; `src/guards/` limits where each may appear.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unattended {
    /// An external user's own sign-in sets its user and memberships.
    SignIn,
    /// A whole-IAM replacement that the admin confirms (config apply, IAM
    /// import, backup restore); the bootstrap password always recovers.
    Replace,
    /// The bootstrap pair becomes a user on the first IAM write (adds an admin only).
    LegacyMigration,
    /// The declarative reconcile at boot: no session exists.
    Boot,
}

impl WriteActor {
    /// The one constructor of an unattended actor (see the guard list).
    pub fn unattended(reason: Unattended) -> Self {
        Self::Unattended(reason)
    }

    /// The actor after a key change of the user with `old`: a session that
    /// signs in with `old` signs in with `new` from then on.
    pub fn after_key_change(self, old: &str, new: &str) -> Self {
        match self {
            Self::Session(s) => Self::Session(s.after_key_change(old, new)),
            other => other,
        }
    }

    /// The session to judge; `None` for the bootstrap password (always an admin) and unattended writers.
    fn judged(&self) -> Option<&SessionActor> {
        match self {
            Self::Session(s) => s.judged_method().map(|_| s),
            Self::Unattended(_) => None,
        }
    }
}

/// A write handle that exists only inside [`ConfigDb::iam_write`]. Reads go
/// through `Deref`; the IAM mutators are its own methods.
pub struct IamTx<'a> {
    db: &'a ConfigDb,
}

impl std::ops::Deref for IamTx<'_> {
    type Target = ConfigDb;
    fn deref(&self) -> &ConfigDb {
        self.db
    }
}

/// One `IamTx` method per IAM mutator of [`ConfigDb`]: the only way in from outside `config_db`.
macro_rules! iam_mutators {
    ($( $(#[$m:meta])* fn $name:ident(&self $(, $arg:ident : $ty:ty)* $(,)?) -> $ret:ty; )*) => {
        impl IamTx<'_> {
            $( $(#[$m])* pub fn $name(&self $(, $arg: $ty)*) -> $ret { self.db.$name($($arg),*) } )*
        }
    };
}

iam_mutators! {
    fn create_user(&self, name: &str, access_key_id: &str, secret_access_key: &str, enabled: bool, permissions: &[Permission]) -> Result<IamUser, ConfigDbError>;
    fn update_user_with_keys(&self, row: &CheckedRow<IamUser>, name: Option<&str>, enabled: Option<bool>, permissions: Option<&[Permission]>, keys: Option<(&str, &str)>) -> Result<IamUser, ConfigDbError>;
    fn set_users_enabled(&self, users: &[CheckedRow<IamUser>], enabled: bool) -> Result<(), ConfigDbError>;
    fn delete_user(&self, row: &CheckedDelete<IamUser>) -> Result<(), ConfigDbError>;
    fn update_group_with_members(&self, row: &CheckedRow<Group>, name: Option<&str>, description: Option<&str>, permissions: Option<&[Permission]>, members: Option<(&[i64], &[i64])>) -> Result<Group, ConfigDbError>;
    fn delete_group(&self, row: &CheckedDelete<Group>) -> Result<(), ConfigDbError>;
    fn create_auth_provider(&self, req: &CreateAuthProviderRequest) -> Result<AuthProviderConfig, ConfigDbError>;
    fn update_auth_provider(&self, row: &CheckedRow<AuthProviderConfig>, req: &UpdateAuthProviderRequest) -> Result<AuthProviderConfig, ConfigDbError>;
    fn delete_auth_provider(&self, row: &CheckedDelete<AuthProviderConfig>) -> Result<(), ConfigDbError>;
    fn create_group_mapping_rule(&self, req: &CreateMappingRuleRequest) -> Result<GroupMappingRule, ConfigDbError>;
    fn update_group_mapping_rule(&self, row: &CheckedRow<GroupMappingRule>, req: &UpdateMappingRuleRequest) -> Result<GroupMappingRule, ConfigDbError>;
    fn delete_group_mapping_rule(&self, row: &CheckedRow<GroupMappingRule>) -> Result<(), ConfigDbError>;
    /// Test rows only: a sign-in creates its user through `provision_external_user`.
    #[cfg(test)]
    fn create_external_user(&self, name: &str, access_key_id: &str, secret_access_key: &str) -> Result<IamUser, ConfigDbError>;
    #[allow(clippy::too_many_arguments)]
    fn provision_external_user(&self, name: &str, access_key_id: &str, secret_access_key: &str, subject: &SignInSubject, email: Option<&str>, display_name: Option<&str>, raw_claims: Option<&serde_json::Value>, email_verified: bool) -> Result<(IamUser, ExternalIdentity), ConfigDbError>;
    fn replace_stand_in_key(&self, user_id: i64, access_key_id: &str, secret_access_key: &str) -> Result<bool, ConfigDbError>;
    fn apply_iam_reconcile(&self, diff: &IamDiff, current: &CurrentIam, bind: Option<&super::declarative::DeclaredNames>) -> Result<ReconcileStats, ConfigDbError>;
    fn restore_iam(&self, backup: &IamBackup, mode: IamRestoreMode, bootstrap: Option<&BootstrapPair<'_>>, keep_credential: Option<super::restore::KeepCredential<'_>>) -> Result<ImportResult, ConfigDbError>;
    fn restore_held_row(&self, key: &str) -> Result<Option<String>, ConfigDbError>;
    fn discard_held_row(&self, key: &str) -> Result<Option<String>, ConfigDbError>;
}

/// A group that [`IamTx::create_group`] inserted: only this module makes one,
/// so the proof it turns into names no group that another writer saw.
pub struct NewGroup {
    id: i64,
}

impl NewGroup {
    /// The id of the inserted group.
    pub fn id(&self) -> i64 {
        self.id
    }
}

impl IamTx<'_> {
    /// Create a group; the proof lets the same transaction add its first members.
    pub fn create_group(
        &self,
        name: &str,
        description: &str,
        permissions: &[Permission],
    ) -> Result<(Group, CheckedRow<Group>), ConfigDbError> {
        let group = self.db.create_group(name, description, permissions)?;
        let proof = NewGroup { id: group.id }.into();
        Ok((group, proof))
    }

    /// Copy a user whose `If-Match` matched, with the memberships of the checked groups.
    pub fn clone_user(
        &self,
        source: &CheckedRow<IamUser>,
        new_name: &str,
        new_access_key_id: &str,
        new_secret_access_key: &str,
        groups: &[CheckedRow<Group>],
    ) -> Result<IamUser, ConfigDbError> {
        let group_ids: Vec<i64> = groups.iter().map(CheckedRow::id).collect();
        self.db.clone_user(
            source.id(),
            new_name,
            new_access_key_id,
            new_secret_access_key,
            &group_ids,
        )
    }

    /// Copy a group whose `If-Match` matched; `member_ids` must be its stored members.
    pub fn clone_group(
        &self,
        source: &CheckedRow<Group>,
        new_name: &str,
        member_ids: &[i64],
    ) -> Result<Group, ConfigDbError> {
        self.db.clone_group(source.id(), new_name, member_ids)
    }

    /// Add a user to a group whose `If-Match` matched (or that this transaction created).
    pub fn add_user_to_group(
        &self,
        group: &CheckedRow<Group>,
        user_id: i64,
    ) -> Result<(), ConfigDbError> {
        self.db.add_user_to_group(group.id(), user_id)
    }

    /// Remove a user from a group whose `If-Match` matched.
    pub fn remove_user_from_group(
        &self,
        group: &CheckedRow<Group>,
        user_id: i64,
    ) -> Result<(), ConfigDbError> {
        self.db.remove_user_from_group(group.id(), user_id)
    }
}

/// A SQLite savepoint, rolled back on drop unless committed. It nests:
/// inside another savepoint its commit is the outer one's to keep.
pub(crate) struct Savepoint<'c> {
    conn: &'c Connection,
    done: bool,
}

impl<'c> Savepoint<'c> {
    pub(crate) fn begin(conn: &'c Connection) -> Result<Self, ConfigDbError> {
        conn.execute_batch("SAVEPOINT dg_iam")?;
        Ok(Self { conn, done: false })
    }

    pub(crate) fn commit(mut self) -> Result<(), ConfigDbError> {
        self.conn.execute_batch("RELEASE dg_iam")?;
        self.done = true;
        Ok(())
    }
}

impl std::ops::Deref for Savepoint<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        self.conn
    }
}

impl Drop for Savepoint<'_> {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        if let Err(e) = self
            .conn
            .execute_batch("ROLLBACK TO dg_iam; RELEASE dg_iam")
        {
            warn!("Config DB: cannot roll back a savepoint: {e}");
        }
    }
}

impl ConfigDb {
    /// A savepoint on this connection (the IAM mutators' own unit of work).
    pub(crate) fn savepoint(&self) -> Result<Savepoint<'_>, ConfigDbError> {
        Savepoint::begin(&self.conn)
    }

    /// Run `f` as ONE commit and, for a judged actor, refuse it
    /// ([`ConfigDbError::OwnAdminRight`], nothing kept) when the rows it
    /// leaves make the session no admin for its next request.
    pub fn iam_write<R, E: From<ConfigDbError>>(
        &self,
        actor: &WriteActor,
        f: impl FnOnce(&IamTx<'_>) -> Result<R, E>,
    ) -> Result<R, E> {
        if self.read_only {
            return Err(ConfigDbError::Locked.into());
        }
        let sp = Savepoint::begin(&self.conn)?;
        let value = f(&IamTx { db: self })?;
        if let Some(session) = actor.judged() {
            let target = session.method().user_id();
            // An empty user set judges the same under every outcome: no IAM principal is an admin.
            let after =
                IamIndex::build_bound_state(self.load_iam_snapshot()?, EmptyIamOutcome::DenyAll);
            if !session.is_admin_in(&after) {
                drop(sp);
                let name = match target {
                    Some(id) => self.get_user_by_id(id).map(|u| u.name).unwrap_or_default(),
                    None => String::new(),
                };
                return Err(ConfigDbError::OwnAdminRight(name).into());
            }
        }
        sp.commit()?;
        Ok(value)
    }

    /// An [`IamTx`] outside any judge, for unit tests that seed rows.
    #[cfg(test)]
    pub(crate) fn test_iam(&self) -> IamTx<'_> {
        IamTx { db: self }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::AuthMethod;

    fn perm(effect: &str, actions: &[&str], conditions: Option<serde_json::Value>) -> Permission {
        Permission {
            id: 0,
            effect: effect.into(),
            actions: actions.iter().map(|a| a.to_string()).collect(),
            resources: vec!["*".into()],
            conditions,
        }
    }

    fn admin() -> Vec<Permission> {
        vec![perm("Allow", &["*"], None)]
    }

    fn read() -> Vec<Permission> {
        vec![perm("Allow", &["read"], None)]
    }

    fn db() -> ConfigDb {
        ConfigDb::in_memory("test").unwrap()
    }

    /// `f` of the published row of user `id` on `db`, as a sign-in reads it.
    fn with_published<R>(
        db: &ConfigDb,
        id: i64,
        f: impl FnOnce(&crate::iam::user_ref::PublishedUser<'_>) -> R,
    ) -> R {
        let crate::iam::IamState::Iam(index) =
            IamIndex::build_bound_state(db.load_iam_snapshot().unwrap(), EmptyIamOutcome::DenyAll)
        else {
            panic!("an IAM index");
        };
        let binding = db.read_binding(id).unwrap().expect("a binding");
        f(&index.user_by_binding(&binding).expect("the published row"))
    }

    fn session(db: &ConfigDb, ak: &str) -> WriteActor {
        let id = db.get_user_by_access_key(ak).unwrap().expect("a user").id;
        let user = with_published(db, id, crate::iam::user_ref::KeyedRef::of);
        WriteActor::Session(SessionActor::for_tests(
            AuthMethod::IamLoginAs { user },
            Some("127.0.0.1".parse().unwrap()),
        ))
    }

    const SECRET: &str = "a-usable-secret-0123456789abcdef";

    fn seed(db: &ConfigDb, name: &str, ak: &str, perms: &[Permission]) -> IamUser {
        db.test_iam()
            .create_user(name, ak, SECRET, true, perms)
            .unwrap()
    }

    fn set_perms(tx: &IamTx<'_>, u: &IamUser, perms: &[Permission]) -> Result<(), ConfigDbError> {
        let row = CheckedRow::for_tests(u.id);
        tx.update_user_with_keys(&row, None, None, Some(perms), None)
            .map(|_| ())
    }

    fn refused_name(r: Result<(), ConfigDbError>) -> Option<String> {
        match r {
            Err(ConfigDbError::OwnAdminRight(name)) => Some(name),
            _ => None,
        }
    }

    /// The table of the judge: each write, by the session of `me`, and whether it is refused.
    #[test]
    fn the_judge_refuses_exactly_the_writes_that_end_the_callers_admin_right() {
        type Write = fn(&IamTx<'_>, &IamUser) -> Result<(), ConfigDbError>;
        let cases: Vec<(&str, Write, bool)> = vec![
            ("read-only rules", |tx, me| set_perms(tx, me, &read()), true),
            (
                "admin rule plus a read rule",
                |tx, me| set_perms(tx, me, &[admin(), read()].concat()),
                false,
            ),
            (
                "a Deny next to the Allow",
                |tx, me| {
                    set_perms(
                        tx,
                        me,
                        &[admin(), vec![perm("Deny", &["*"], None)]].concat(),
                    )
                },
                true,
            ),
            (
                "admin for other addresses",
                {
                    |tx, me| {
                        set_perms(
                            tx,
                            me,
                            &[perm(
                                "Allow",
                                &["*"],
                                Some(
                                    serde_json::json!({ "IpAddress": { "aws:SourceIp": "203.0.113.0/24" } }),
                                ),
                            )],
                        )
                    }
                },
                true,
            ),
            (
                "admin for its own address",
                {
                    |tx, me| {
                        set_perms(
                            tx,
                            me,
                            &[perm(
                                "Allow",
                                &["*"],
                                Some(
                                    serde_json::json!({ "IpAddress": { "aws:SourceIp": "127.0.0.0/8" } }),
                                ),
                            )],
                        )
                    }
                },
                false,
            ),
            (
                "disable",
                |tx, me| tx.set_users_enabled(&[CheckedRow::for_tests(me.id)], false),
                true,
            ),
            (
                "delete",
                |tx, me| tx.delete_user(&CheckedDelete::for_tests(me.id)),
                true,
            ),
            (
                "join a Deny group",
                |tx, me| {
                    let (_, g) = tx.create_group("deny", "", &[perm("Deny", &["*"], None)])?;
                    tx.add_user_to_group(&g, me.id)
                },
                true,
            ),
            (
                "join a read group",
                |tx, me| {
                    let (_, g) = tx.create_group("readers", "", &read())?;
                    tx.add_user_to_group(&g, me.id)
                },
                false,
            ),
        ];
        for (name, write, refused) in cases {
            let db = db();
            let me = seed(&db, "me", "AKME0000000000000001", &admin());
            let before = format!("{:?}", db.load_users().unwrap());
            let got =
                refused_name(db.iam_write(&session(&db, &me.access_key_id), |tx| write(tx, &me)));
            assert_eq!(got.is_some(), refused, "{name}");
            if refused {
                assert_eq!(got.as_deref(), Some("me"), "{name}");
                assert_eq!(
                    format!("{:?}", db.load_users().unwrap()),
                    before,
                    "{name}: a row changed"
                );
                assert!(
                    db.load_groups().unwrap().is_empty(),
                    "{name}: a group stays"
                );
                assert!(db.conn.is_autocommit(), "{name}: a savepoint stays open");
            }
            // The bootstrap password and an unattended writer are not judged.
            for actor in [
                WriteActor::Session(SessionActor::for_tests(AuthMethod::Bootstrap, None)),
                WriteActor::unattended(Unattended::Replace),
            ] {
                let db = super::tests::db();
                let me = seed(&db, "me", "AKME0000000000000001", &admin());
                assert!(
                    db.iam_write(&actor, |tx| write(tx, &me)).is_ok(),
                    "{name}: {actor:?}"
                );
            }
        }
    }

    /// Group rules: a session whose admin right comes from a group loses it with the group.
    #[test]
    fn an_admin_right_from_a_group_is_judged_on_the_group_rows() {
        let db = db();
        let me = seed(&db, "me", "AKME0000000000000001", &[]);
        let g = db
            .test_iam()
            .create_group("admins", "", &admin())
            .unwrap()
            .0;
        db.test_iam()
            .add_user_to_group(&CheckedRow::for_tests(g.id), me.id)
            .unwrap();
        let actor = session(&db, &me.access_key_id);
        let row = || CheckedRow::<Group>::for_tests(g.id);
        let r = db.iam_write(&actor, |tx| {
            tx.update_group_with_members(&row(), None, None, Some(&read()), None)
                .map(|_| ())
        });
        assert!(refused_name(r).is_some());
        let r = db.iam_write(&actor, |tx| {
            tx.remove_user_from_group(&CheckedRow::for_tests(g.id), me.id)
        });
        assert!(refused_name(r).is_some());
        let r = db.iam_write(&actor, |tx| {
            tx.delete_group(&CheckedDelete::for_tests(g.id))
        });
        assert!(refused_name(r).is_some());
        assert_eq!(db.get_group_by_id(g.id).unwrap().member_ids, vec![me.id]);
    }

    /// An OAuth session is judged by its user id.
    #[test]
    fn an_external_session_is_judged_by_its_user_id() {
        let db = db();
        let me = seed(&db, "ext", "AKEXT000000000000001", &[]);
        let g = db
            .test_iam()
            .create_group("admins", "", &admin())
            .unwrap()
            .0;
        db.test_iam()
            .add_user_to_group(&CheckedRow::for_tests(g.id), me.id)
            .unwrap();
        let actor = WriteActor::Session(SessionActor::for_tests(
            AuthMethod::External {
                provider_name: "idp".into(),
                user: with_published(&db, me.id, crate::iam::user_ref::UserRef::of),
            },
            None,
        ));
        let r = db.iam_write(&actor, |tx| {
            tx.remove_user_from_group(&CheckedRow::for_tests(g.id), me.id)
        });
        assert_eq!(refused_name(r).as_deref(), Some("ext"));
        assert!(db
            .iam_write(&actor, |tx| tx.update_group_with_members(
                &CheckedRow::for_tests(g.id),
                None,
                Some("still admins"),
                None,
                None
            ))
            .is_ok());
    }

    /// A provider, a rule on its email domain that gives `admins`, and Alice signed in through it.
    fn mapped_admin(db: &ConfigDb) -> (i64, GroupMappingRule, WriteActor) {
        use crate::config_db::auth_providers::{CreateAuthProviderRequest, SignInSubject};
        let admins = db
            .test_iam()
            .create_group("admins", "", &admin())
            .unwrap()
            .0;
        let req: CreateAuthProviderRequest = serde_json::from_value(serde_json::json!({
            "name": "corp", "provider_type": "oidc", "client_id": "c",
            "client_secret": "s", "issuer_url": "https://id.example.com",
        }))
        .unwrap();
        let provider = db.create_auth_provider(&req).unwrap();
        let rule = db
            .test_iam()
            .create_group_mapping_rule(&CreateMappingRuleRequest {
                provider_id: None,
                priority: 0,
                match_type: "email_domain".into(),
                match_field: "email".into(),
                match_value: "x.io".into(),
                group_id: admins.id,
            })
            .unwrap();
        let claims = serde_json::json!({"email": "alice@x.io"});
        let (me, _) = db
            .test_iam()
            .provision_external_user(
                "alice",
                "AKALICE000000000001",
                SECRET,
                &SignInSubject::validated_by(&provider, "sub-alice").unwrap(),
                Some("alice@x.io"),
                None,
                Some(&claims),
                true,
            )
            .unwrap();
        let actor = WriteActor::Session(SessionActor::for_tests(
            AuthMethod::External {
                provider_name: "corp".into(),
                user: with_published(db, me.id, crate::iam::user_ref::UserRef::of),
            },
            None,
        ));
        (provider.id, rule, actor)
    }

    /// B-4: a rule delete or a provider disable that ends the writer's own admin (from a mapped group) is refused.
    #[test]
    fn the_judge_refuses_a_rule_delete_that_ends_the_writers_admin() {
        let db = db();
        let (provider, rule, actor) = mapped_admin(&db);
        let r = db.iam_write(&actor, |tx| {
            tx.delete_group_mapping_rule(&CheckedRow::for_tests(rule.id))
        });
        assert!(refused_name(r).is_some(), "the writer lost its admin");
        assert_eq!(db.load_group_mapping_rules().unwrap().len(), 1);
        let disable = super::super::auth_providers::UpdateAuthProviderRequest {
            enabled: Some(false),
            ..Default::default()
        };
        let r = db.iam_write(&actor, |tx| {
            tx.update_auth_provider(&CheckedRow::for_tests(provider), &disable)
                .map(|_| ())
        });
        assert!(refused_name(r).is_some(), "the writer lost its admin");
        assert!(db.get_auth_provider(provider).unwrap().enabled);
    }

    /// B-6: a live admin session of a mapped admin is no admin once another writer deletes its rule.
    #[test]
    fn a_live_admin_session_ends_when_its_rule_goes() {
        let db = db();
        let (_, rule, actor) = mapped_admin(&db);
        let WriteActor::Session(session) = &actor else {
            unreachable!()
        };
        let index = |db: &ConfigDb| {
            IamIndex::build_bound_state(db.load_iam_snapshot().unwrap(), EmptyIamOutcome::DenyAll)
        };
        assert!(session.is_admin_in(&index(&db)));
        db.iam_write(&WriteActor::unattended(Unattended::Boot), |tx| {
            tx.delete_group_mapping_rule(&CheckedRow::for_tests(rule.id))
        })
        .unwrap();
        assert!(!session.is_admin_in(&index(&db)));
    }

    /// A rotation of the session's own key is judged with the new key.
    #[test]
    fn an_own_key_rotation_is_judged_with_the_new_key() {
        let db = db();
        let me = seed(&db, "me", "AKME0000000000000001", &admin());
        let rotate = |tx: &IamTx<'_>| {
            let row = CheckedRow::for_tests(me.id);
            tx.update_user_with_keys(
                &row,
                None,
                None,
                None,
                Some(("AKME0000000000000002", SECRET)),
            )
            .map(|_| ())
        };
        let stale = session(&db, &me.access_key_id);
        assert!(
            refused_name(db.iam_write(&stale, rotate)).is_some(),
            "the old key names nobody"
        );
        let moved = stale.after_key_change(&me.access_key_id, "AKME0000000000000002");
        assert!(db.iam_write(&moved, rotate).is_ok());
    }

    /// A failed inner write is undone alone; the outer write keeps the rest.
    #[test]
    fn a_failed_inner_mutator_rolls_back_only_itself() {
        let db = db();
        let actor = WriteActor::unattended(Unattended::Boot);
        db.iam_write(&actor, |tx| {
            tx.create_user("a", "AKA00000000000000001", SECRET, true, &[])?;
            assert!(tx
                .create_user("a", "AKA00000000000000002", SECRET, true, &[])
                .is_err());
            Ok::<_, ConfigDbError>(())
        })
        .unwrap();
        let names: Vec<_> = db
            .load_users()
            .unwrap()
            .into_iter()
            .map(|u| u.name)
            .collect();
        assert_eq!(names, ["a"]);
        assert!(db.conn.is_autocommit());
    }
}
