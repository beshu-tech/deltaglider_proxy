// SPDX-License-Identifier: BUSL-1.1

use rusqlite::{params, Connection};

use crate::iam::Group;
use crate::iam::Permission;

use super::{ConfigDb, ConfigDbError};
use crate::admin_entity::AdminEntity;
use crate::api::admin::row_version::{CheckedDelete, CheckedRow};

impl ConfigDb {
    /// Load permissions for a group by ID.
    fn load_group_permissions(&self, group_id: i64) -> Result<Vec<Permission>, ConfigDbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, actions, resources, effect, conditions_json FROM group_permissions WHERE group_id = ?1",
        )?;
        let perms = stmt
            .query_map(params![group_id], Self::permission_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(perms)
    }

    /// Insert permission rows for a group.
    pub(super) fn insert_group_permissions(
        conn: &Connection,
        group_id: i64,
        permissions: &[Permission],
    ) -> Result<(), ConfigDbError> {
        Self::insert_permission_rows(conn, "group_permissions", "group_id", group_id, permissions)
    }

    /// THE insert of an admin-made membership: a new row, or a sign-in row it takes over.
    pub(super) fn insert_admin_membership(
        conn: &Connection,
        group_id: i64,
        user_id: i64,
    ) -> rusqlite::Result<()> {
        conn.execute(
            "INSERT INTO group_members (group_id, user_id, origin) VALUES (?1, ?2, 'admin') \
             ON CONFLICT(group_id, user_id) DO UPDATE SET origin = 'admin'",
            params![group_id, user_id],
        )?;
        Ok(())
    }

    /// Get member user IDs for a group.
    pub fn get_group_members(&self, group_id: i64) -> Result<Vec<i64>, ConfigDbError> {
        let mut stmt = self
            .conn
            .prepare("SELECT user_id FROM group_members WHERE group_id = ?1 ORDER BY user_id")?;
        let ids = stmt
            .query_map(params![group_id], |row| row.get(0))?
            .collect::<Result<Vec<i64>, _>>()?;
        Ok(ids)
    }

    /// Get group IDs that a user belongs to.
    pub fn get_user_group_ids(&self, user_id: i64) -> Result<Vec<i64>, ConfigDbError> {
        let mut stmt = self
            .conn
            .prepare("SELECT group_id FROM group_members WHERE user_id = ?1 ORDER BY group_id")?;
        let ids = stmt
            .query_map(params![user_id], |row| row.get(0))?
            .collect::<Result<Vec<i64>, _>>()?;
        Ok(ids)
    }

    /// Load all groups with their permissions and member IDs.
    pub fn load_groups(&self) -> Result<Vec<Group>, ConfigDbError> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, name, description, created_at FROM groups")?;
        let groups: Vec<(i64, String, String, String)> = stmt
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get::<_, String>(2).unwrap_or_default(),
                    row.get(3)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let mut result = Vec::with_capacity(groups.len());
        for (id, name, description, created_at) in groups {
            let permissions = self.load_group_permissions(id)?;
            let member_ids = self.get_group_members(id)?;
            result.push(Group {
                id,
                name,
                description,
                permissions,
                member_ids,
                created_at,
            });
        }
        Ok(result)
    }

    /// Load just the group names — a single `SELECT name FROM groups` with
    /// none of the per-group permission/member fan-out that [`load_groups`](Self::load_groups)
    /// does. Used where only the existing names matter (e.g. picking a
    /// non-colliding auto-name when cloning a group).
    pub fn load_group_names(&self) -> Result<Vec<String>, ConfigDbError> {
        let mut stmt = self.conn.prepare("SELECT name FROM groups")?;
        let names = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(names)
    }

    /// Get a single group by ID with permissions and members.
    pub fn get_group_by_id(&self, group_id: i64) -> Result<Group, ConfigDbError> {
        let (id, name, description, created_at) = self
            .conn
            .query_row(
                "SELECT id, name, description, created_at FROM groups WHERE id = ?1",
                params![group_id],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2).unwrap_or_default(),
                        row.get::<_, String>(3)?,
                    ))
                },
            )
            .map_err(|e| ConfigDbError::missing_row(e, AdminEntity::Group))?;
        let permissions = self.load_group_permissions(id)?;
        let member_ids = self.get_group_members(id)?;
        Ok(Group {
            id,
            name,
            description,
            permissions,
            member_ids,
            created_at,
        })
    }

    /// Create a new group. Returns the group with generated ID.
    pub(super) fn create_group(
        &self,
        name: &str,
        description: &str,
        permissions: &[Permission],
    ) -> Result<Group, ConfigDbError> {
        let tx = self.savepoint()?;
        tx.execute(
            "INSERT INTO groups (name, description) VALUES (?1, ?2)",
            params![name, description],
        )?;
        let group_id = tx.last_insert_rowid();
        Self::insert_group_permissions(&tx, group_id, permissions)?;
        tx.commit()?;
        self.get_group_by_id(group_id)
    }

    /// Clone a group atomically.
    ///
    /// Copies description and permissions; the copy's members are `member_ids`.
    pub(super) fn clone_group(
        &self,
        source_group_id: i64,
        new_name: &str,
        member_ids: &[i64],
    ) -> Result<Group, ConfigDbError> {
        let source = self.get_group_by_id(source_group_id)?;
        let tx = self.savepoint()?;
        tx.execute(
            "INSERT INTO groups (name, description) VALUES (?1, ?2)",
            params![new_name, source.description],
        )?;
        let group_id = tx.last_insert_rowid();
        Self::insert_group_permissions(&tx, group_id, &source.permissions)?;

        for user_id in member_ids {
            ConfigDb::insert_admin_membership(&tx, group_id, *user_id)?;
        }

        tx.commit()?;
        self.get_group_by_id(group_id)
    }

    #[cfg(test)]
    /// Update an existing group by ID.
    pub(super) fn update_group(
        &self,
        row: &CheckedRow<Group>,
        name: Option<&str>,
        description: Option<&str>,
        permissions: Option<&[Permission]>,
    ) -> Result<Group, ConfigDbError> {
        self.update_group_with_members(row, name, description, permissions, None)
    }

    /// [`Self::update_group`] and, when `members` is `Some((add, remove))`,
    /// the membership change: ONE transaction, so a user that does not
    /// exist (or a name another group has) leaves the whole group as it was.
    pub(super) fn update_group_with_members(
        &self,
        row: &CheckedRow<Group>,
        name: Option<&str>,
        description: Option<&str>,
        permissions: Option<&[Permission]>,
        members: Option<(&[i64], &[i64])>,
    ) -> Result<Group, ConfigDbError> {
        let group_id = row.id();
        let tx = self.savepoint()?;
        if let Some((add, remove)) = members {
            for user_id in remove {
                tx.execute(
                    "DELETE FROM group_members WHERE group_id = ?1 AND user_id = ?2",
                    params![group_id, user_id],
                )?;
            }
            for user_id in add {
                ConfigDb::insert_admin_membership(&tx, group_id, *user_id)
                    // The group row was checked, so a failed key names a deleted user.
                    .map_err(|e| match e {
                        rusqlite::Error::SqliteFailure(f, _)
                            if f.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY =>
                        {
                            ConfigDbError::NotFound(AdminEntity::User)
                        }
                        other => other.into(),
                    })?;
            }
        }
        if let Some(n) = name {
            tx.execute(
                "UPDATE groups SET name = ?1 WHERE id = ?2",
                params![n, group_id],
            )?;
        }
        if let Some(d) = description {
            tx.execute(
                "UPDATE groups SET description = ?1 WHERE id = ?2",
                params![d, group_id],
            )?;
        }
        if let Some(perms) = permissions {
            tx.execute(
                "DELETE FROM group_permissions WHERE group_id = ?1",
                params![group_id],
            )?;
            Self::insert_group_permissions(&tx, group_id, perms)?;
        }
        tx.commit()?;
        self.get_group_by_id(group_id)
    }

    /// Delete a group by ID. Its permissions, memberships and mapping rules are cascade-deleted.
    pub(super) fn delete_group(&self, row: &CheckedDelete<Group>) -> Result<(), ConfigDbError> {
        let group_id = row.id();
        let rows = self
            .conn
            .execute("DELETE FROM groups WHERE id = ?1", params![group_id])?;
        if rows == 0 {
            return Err(ConfigDbError::NotFound(AdminEntity::Group));
        }
        Ok(())
    }

    /// Add a user to a group.
    pub(super) fn add_user_to_group(
        &self,
        group_id: i64,
        user_id: i64,
    ) -> Result<(), ConfigDbError> {
        Self::insert_admin_membership(&self.conn, group_id, user_id)?;
        Ok(())
    }

    /// Remove a user from a group.
    pub(super) fn remove_user_from_group(
        &self,
        group_id: i64,
        user_id: i64,
    ) -> Result<(), ConfigDbError> {
        self.conn.execute(
            "DELETE FROM group_members WHERE group_id = ?1 AND user_id = ?2",
            params![group_id, user_id],
        )?;
        Ok(())
    }
}
