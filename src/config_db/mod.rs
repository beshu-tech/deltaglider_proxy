// SPDX-License-Identifier: BUSL-1.1

//! Encrypted configuration database backed by SQLCipher.
//!
//! Stores IAM users and permissions in an encrypted SQLite database.
//! The DB file is cached locally and synced to/from S3 for multi-instance
//! consistency. The encryption key comes from `DGP_CONFIG_DB_KEY` or the key
//! file next to the DB (see [`key`]), never from the admin password.

use crate::iam::{IamUser, Permission};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::{Path, PathBuf};
use tracing::{debug, info, warn};

/// Encrypted configuration database (SQLCipher).
pub struct ConfigDb {
    /// Raw SQLCipher connection. `pub(crate)` so sibling modules
    /// (e.g. `crate::replication::state_store`) can add IN-TREE
    /// extension methods via `impl ConfigDb` blocks without each
    /// reaching for a dedicated getter. External crates cannot
    /// depend on this — if that changes, gate behind an accessor.
    pub(crate) conn: Connection,
    local_path: PathBuf,
    /// ETag from last S3 download (for change detection during polling)
    s3_etag: Option<String>,
    /// Which connection `conn` is: a new one on every open and reopen (see
    /// [`ConfigDb::change_token`]).
    connection_id: u64,
    /// The placeholder of a locked boot: `query_only`, every write refused.
    read_only: bool,
}

/// `PRAGMA application_id` of the placeholder DB that a key-mismatch boot
/// makes ("DGPP"). It sits in the file header, so it moves with the file.
/// Rows that make a DB hold IAM state: users, groups, providers, mapping rules.
const IAM_ROW_COUNT_SQL: &str =
    "SELECT (SELECT count(*) FROM users) + (SELECT count(*) FROM groups) \
     + (SELECT count(*) FROM auth_providers) + (SELECT count(*) FROM group_mapping_rules)";

pub const PLACEHOLDER_APPLICATION_ID: i32 = 0x4447_5050;

/// THE text of a write refused by a locked placeholder ([`ConfigDbError::Locked`]).
pub const LOCKED_TEXT: &str = "The config database is locked: no config DB key opened it at \
     startup, so the proxy stores no change. Restore the original key and restart, or use \
     the recovery wizard.";

/// Source of [`ConfigDb::connection_id`].
static NEXT_CONNECTION_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn next_connection_id() -> u64 {
    NEXT_CONNECTION_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// A value that changes whenever the DB file changes; see
/// [`ConfigDb::change_token`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChangeToken {
    connection_id: u64,
    total_changes: u64,
    schema_version: i64,
    page_count: i64,
    freelist_count: i64,
    data_version: i64,
}

/// Schema version — bump when adding migrations.
pub(crate) const SCHEMA_VERSION: i32 = 33;

/// The oldest schema that opens: v29 (every 2.2.x and 2.3.x release) moves
/// to v30 in [`step_v29_to_v30`], then to v31, v32 and v33; an older one is `SchemaTooOld`.
pub(crate) const OLDEST_SCHEMA_VERSION: i32 = 29;

/// The node-local job tables that schema v29 kept empty for 2.2.x peers.
/// Since 2.2.4 no release reads or writes them; v30 drops them.
pub(crate) const V29_JOB_TABLES: &[&str] = &[
    "event_deliveries",
    "event_outbox",
    "lifecycle_failures",
    "lifecycle_run_history",
    "lifecycle_state",
    "listener_cursors",
    "maintenance_failures",
    "maintenance_jobs",
    "replication_failures",
    "replication_object_failures",
    "replication_parity",
    "replication_parity_objects",
    "replication_run_history",
    "replication_state",
];

/// The whole v31 schema. A fresh DB runs it and then the later steps, so a
/// fresh and a migrated DB are equal; `tests/fixtures/config_db_schema_v33.sql`
/// is their golden dump (whitespace aside).
const SCHEMA_V31: &str = r#"
CREATE TABLE auth_providers (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL UNIQUE,
    provider_type TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    priority INTEGER NOT NULL DEFAULT 0,
    display_name TEXT,
    client_id TEXT,
    client_secret TEXT,
    issuer_url TEXT,
    scopes TEXT DEFAULT 'openid email profile',
    extra_config TEXT,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    sync_mtime INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE external_identities (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    provider_id INTEGER NOT NULL REFERENCES auth_providers(id) ON DELETE CASCADE,
    external_sub TEXT NOT NULL,
    email TEXT,
    display_name TEXT,
    last_login TEXT,
    raw_claims TEXT,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    email_verified INTEGER NOT NULL DEFAULT 0,
    sync_mtime INTEGER NOT NULL DEFAULT 0,
    UNIQUE(provider_id,external_sub)
);
CREATE TABLE group_mapping_rules (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    provider_id INTEGER REFERENCES auth_providers(id) ON DELETE CASCADE,
    priority INTEGER NOT NULL DEFAULT 0,
    match_type TEXT NOT NULL,
    match_field TEXT NOT NULL DEFAULT 'email',
    match_value TEXT NOT NULL,
    group_id INTEGER NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    sync_mtime INTEGER NOT NULL DEFAULT 0,
    rule_uid TEXT
);
CREATE TABLE group_members (
    group_id INTEGER NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    origin TEXT NOT NULL DEFAULT 'admin' CHECK (origin IN ('admin','sign-in')),
    PRIMARY KEY (group_id,user_id)
);
CREATE TABLE group_permissions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    group_id INTEGER NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    actions TEXT NOT NULL,
    resources TEXT NOT NULL,
    effect TEXT NOT NULL DEFAULT 'Allow',
    conditions_json TEXT
);
CREATE TABLE groups (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL UNIQUE,
    description TEXT DEFAULT '',
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    sync_mtime INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE iam_held_rows (
    hold_key TEXT PRIMARY KEY,
    source_table TEXT NOT NULL,
    payload TEXT NOT NULL,
    held_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE permissions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    actions TEXT NOT NULL,
    resources TEXT NOT NULL,
    effect TEXT NOT NULL DEFAULT 'Allow',
    conditions_json TEXT
);
CREATE TABLE session_revocations (
    identity TEXT PRIMARY KEY,
    revoked_since INTEGER NOT NULL
);
CREATE TABLE sync_state (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    sync_generation INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE users (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    access_key_id TEXT NOT NULL UNIQUE,
    secret_access_key TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    auth_source TEXT NOT NULL DEFAULT 'local',
    sync_mtime INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_ext_identity_lookup ON external_identities(provider_id,external_sub);
CREATE INDEX idx_ext_identity_user ON external_identities(user_id);
CREATE INDEX idx_group_mapping_provider ON group_mapping_rules(provider_id);
CREATE UNIQUE INDEX idx_mapping_rule_uid ON group_mapping_rules(rule_uid);
CREATE INDEX idx_permissions_user ON permissions(user_id);
CREATE INDEX idx_users_access_key ON users(access_key_id);
CREATE UNIQUE INDEX idx_users_name ON users(name);
CREATE TRIGGER trg_auth_providers_mtime_ins AFTER INSERT ON auth_providers WHEN NEW.sync_mtime = 0 BEGIN UPDATE auth_providers SET sync_mtime = CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER) WHERE id = NEW.id; END;
CREATE TRIGGER trg_auth_providers_mtime_upd AFTER UPDATE ON auth_providers WHEN NEW.sync_mtime = OLD.sync_mtime BEGIN UPDATE auth_providers SET sync_mtime = CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER) WHERE id = NEW.id; END;
CREATE TRIGGER trg_external_identities_mtime_ins AFTER INSERT ON external_identities WHEN NEW.sync_mtime = 0 BEGIN UPDATE external_identities SET sync_mtime = CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER) WHERE id = NEW.id; END;
CREATE TRIGGER trg_external_identities_mtime_upd AFTER UPDATE ON external_identities WHEN NEW.sync_mtime = OLD.sync_mtime BEGIN UPDATE external_identities SET sync_mtime = CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER) WHERE id = NEW.id; END;
CREATE TRIGGER trg_group_mapping_rules_mtime_ins AFTER INSERT ON group_mapping_rules WHEN NEW.sync_mtime = 0 BEGIN UPDATE group_mapping_rules SET sync_mtime = CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER) WHERE id = NEW.id; END;
CREATE TRIGGER trg_group_mapping_rules_mtime_upd AFTER UPDATE ON group_mapping_rules WHEN NEW.sync_mtime = OLD.sync_mtime BEGIN UPDATE group_mapping_rules SET sync_mtime = CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER) WHERE id = NEW.id; END;
CREATE TRIGGER trg_group_mapping_rules_uid AFTER INSERT ON group_mapping_rules WHEN NEW.rule_uid IS NULL BEGIN UPDATE group_mapping_rules SET rule_uid = lower(hex(randomblob(16))) WHERE id = NEW.id; END;
CREATE TRIGGER trg_group_permissions_delete_mtime AFTER DELETE ON group_permissions BEGIN UPDATE groups SET sync_mtime = CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER) WHERE id = OLD.group_id; END;
CREATE TRIGGER trg_group_permissions_insert_mtime AFTER INSERT ON group_permissions BEGIN UPDATE groups SET sync_mtime = CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER) WHERE id = NEW.group_id; END;
CREATE TRIGGER trg_group_permissions_update_mtime AFTER UPDATE ON group_permissions BEGIN UPDATE groups SET sync_mtime = CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER) WHERE id = NEW.group_id; END;
CREATE TRIGGER trg_groups_mtime_ins AFTER INSERT ON groups WHEN NEW.sync_mtime = 0 BEGIN UPDATE groups SET sync_mtime = CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER) WHERE id = NEW.id; END;
CREATE TRIGGER trg_groups_mtime_upd AFTER UPDATE ON groups WHEN NEW.sync_mtime = OLD.sync_mtime BEGIN UPDATE groups SET sync_mtime = CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER) WHERE id = NEW.id; END;
CREATE TRIGGER trg_permissions_delete_mtime AFTER DELETE ON permissions BEGIN UPDATE users SET sync_mtime = CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER) WHERE id = OLD.user_id; END;
CREATE TRIGGER trg_permissions_insert_mtime AFTER INSERT ON permissions BEGIN UPDATE users SET sync_mtime = CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER) WHERE id = NEW.user_id; END;
CREATE TRIGGER trg_permissions_update_mtime AFTER UPDATE ON permissions BEGIN UPDATE users SET sync_mtime = CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER) WHERE id = NEW.user_id; END;
CREATE TRIGGER trg_users_mtime_ins AFTER INSERT ON users WHEN NEW.sync_mtime = 0 BEGIN UPDATE users SET sync_mtime = CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER) WHERE id = NEW.id; END;
CREATE TRIGGER trg_users_mtime_upd AFTER UPDATE ON users WHEN NEW.sync_mtime = OLD.sync_mtime BEGIN UPDATE users SET sync_mtime = CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER) WHERE id = NEW.id; END;
INSERT INTO sync_state (id, sync_generation) VALUES (1, 0);
"#;

pub(crate) mod auth_providers;
pub mod bindings;
mod declarative;
mod groups;
pub mod held;
pub(crate) mod iam_merge;
mod iam_write;
pub mod job_store;
pub mod jobs_db;
pub mod key;
pub mod mapped;
mod node_facts;
pub mod recovery;
pub mod restore;
mod users;
pub(crate) use users::first_free_user_name;

pub use declarative::DeclaredNames;
pub use iam_write::{IamTx, NewGroup, Unattended, WriteActor};
pub use jobs_db::{jobs_db_path, JobsDb};
pub use key::{ConfigDbKeys, DbKeySource, DbSecret, FallbackKind};

/// How `ConfigDb::open_with_keys` opened the DB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenedWith {
    /// The file did not exist; it is new, keyed with the primary key.
    Created,
    /// The file opened with the primary key.
    Primary,
    /// The file opened with a fallback key and is now re-encrypted with the
    /// primary key.
    Migrated(FallbackKind),
}

/// Free pages one [`reclaim_free_pages`] call gives back at most (4 MiB at
/// the default page size): the vacuum runs under the DB lock, so each call
/// stays short, and a backlog drains over the next prunes.
const RECLAIM_PAGES_PER_CALL: u32 = 1024;

/// Give free pages back to the disk after a prune. The outbox churns (rows
/// deleted after 24 h) and the parity cache is rewritten: without this the
/// file stayed at its peak size (prod: 338 MB, 58,308 of 82,512 pages
/// free). Needs `auto_vacuum = INCREMENTAL` (see
/// [`convert_to_incremental_vacuum`]); a no-op before. `freelist_count`
/// reads the DB header, so a call without free pages costs nothing.
/// Best-effort: a failure is logged, never returned.
pub(crate) fn reclaim_free_pages(conn: &Connection) {
    let free: i64 = match conn.pragma_query_value(None, "freelist_count", |r| r.get(0)) {
        Ok(n) => n,
        Err(e) => {
            warn!("Config DB: cannot read the free page count: {e}");
            return;
        }
    };
    if free == 0 {
        return;
    }
    // The pragma frees one page per step (one result row each), so it runs
    // to its end here; `execute_batch` would step it once.
    let vacuum = || -> rusqlite::Result<()> {
        let mut stmt = conn.prepare(&format!(
            "PRAGMA incremental_vacuum({RECLAIM_PAGES_PER_CALL})"
        ))?;
        let mut rows = stmt.query([])?;
        while rows.next()?.is_some() {}
        Ok(())
    };
    if let Err(e) = vacuum() {
        warn!("Config DB: incremental vacuum of {free} free pages failed: {e}");
    }
}

/// Whether opening `path` converts it to incremental auto-vacuum: only a
/// `.db` file. The copies that the sync keeps beside the DB
/// (`.db.tmp.<id>`, `.db.sync-base`, `.db.bak`, `.db.rekey.tmp`) are
/// replaced or deleted soon; a VACUUM of each would only cost time.
fn converts_on_open(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "db")
}

/// Convert a DB from an older binary (`auto_vacuum = NONE`, which never
/// gives a page back) to incremental auto-vacuum. That takes one VACUUM:
/// it rewrites the live pages to a temporary file (about the size of the
/// live data, not of the file) and copies them back in one transaction, so
/// a failure (a full disk) leaves the DB as it was, and the next boot
/// tries again. Runs once per DB; the duration is logged.
fn convert_to_incremental_vacuum(conn: &Connection, path: &Path) {
    let pragma = |name: &str| -> i64 {
        conn.pragma_query_value(None, name, |r| r.get(0))
            .unwrap_or(-1)
    };
    if pragma("auto_vacuum") == 2 {
        return;
    }
    let (pages, free) = (pragma("page_count"), pragma("freelist_count"));
    info!(
        "Config DB {}: converting to incremental auto-vacuum ({pages} pages, {free} free); \
         this runs once",
        path.display()
    );
    let started = std::time::Instant::now();
    match conn.execute_batch("PRAGMA auto_vacuum = INCREMENTAL; VACUUM;") {
        Ok(()) => info!(
            "Config DB {}: converted to incremental auto-vacuum in {:.1?} ({pages} -> {} pages)",
            path.display(),
            started.elapsed(),
            pragma("page_count")
        ),
        Err(e) => warn!(
            "Config DB {}: conversion to incremental auto-vacuum failed after {:.1?} (the DB \
             is unchanged; the next start tries again): {e}",
            path.display(),
            started.elapsed()
        ),
    }
}

/// Open the SQLCipher file at `local_path` with `passphrase` and check
/// the key. Returns the connection (foreign keys on, 5 s busy timeout) and
/// the number of schema objects (0 = a new, empty file). A key that does not
/// decrypt the file is `WrongPassphrase` with `wrong_key_context`.
pub(crate) fn open_encrypted(
    local_path: &Path,
    passphrase: &str,
    wrong_key_context: &str,
) -> Result<(Connection, i32), ConfigDbError> {
    if passphrase.is_empty() {
        return Err(ConfigDbError::WrongPassphrase(
            "Config database passphrase must not be empty".to_string(),
        ));
    }

    let conn = crate::sqlite_open::open(local_path)?;

    // Set the encryption key (PRAGMA key must be the first statement)
    conn.pragma_update(None, "key", passphrase)?;
    // Wait up to 5s for locks instead of failing immediately (also for the
    // key check below: a busy DB must not read as a wrong key).
    // Prevents "database is locked" errors during concurrent S3 sync + admin ops.
    conn.pragma_update(None, "busy_timeout", "5000")?;

    // Test that the key is correct by reading the schema
    let schema_objects = conn
        .query_row("SELECT count(*) FROM sqlite_master", [], |r| {
            r.get::<_, i32>(0)
        })
        .map_err(|e| key_check_error(e, wrong_key_context))?;

    // Enable foreign keys (per-connection setting, not persisted)
    conn.pragma_update(None, "foreign_keys", "ON")?;
    Ok((conn, schema_objects))
}

/// Open (or create) the file at `local_path` with `keys.primary`, through
/// `open`. A file that opens only with a fallback key (a key file that an
/// env key replaces, `DGP_CONFIG_DB_KEY_PREVIOUS`)
/// is re-encrypted with the primary key first, see [`rekey_file`], and its
/// companions follow ([`heal_companions`]). A file that opens with no key is
/// `WrongPassphrase`. The config DB and the jobs DB both open here, so a
/// key rotation moves both.
pub(crate) fn open_keyed<T>(
    local_path: &Path,
    keys: &ConfigDbKeys,
    open: impl Fn(&Path, &str) -> Result<T, ConfigDbError>,
    before_swap: impl FnOnce(&Path) -> Result<(), ConfigDbError>,
) -> Result<(T, OpenedWith), ConfigDbError> {
    let existed = local_path.exists();
    let primary = keys.primary.expose();
    let wrong = match open(local_path, primary) {
        Ok(db) => {
            let how = if existed {
                OpenedWith::Primary
            } else {
                OpenedWith::Created
            };
            // A crash after the DB moved to the primary key, but before
            // its companions did, heals here.
            heal_companions(local_path, keys);
            return Ok((db, how));
        }
        Err(ConfigDbError::WrongPassphrase(msg)) => msg,
        Err(e) => return Err(e),
    };
    for (kind, old) in &keys.fallbacks {
        if !probe_key(local_path, old.expose())? {
            continue;
        }
        rekey_file_hooked(local_path, old.expose(), primary, before_swap)?;
        heal_companions(local_path, keys);
        warn!(
            "{} opened with {}; it is now re-encrypted with {}",
            local_path.display(),
            kind.describe(),
            keys.source.describe()
        );
        let db = open(local_path, primary)?;
        return Ok((db, OpenedWith::Migrated(*kind)));
    }
    Err(ConfigDbError::WrongPassphrase(wrong))
}

/// Compute the path to the IAM config database file.
///
/// Derives the directory from `DGP_CONFIG` (parent of the config file)
/// or falls back to the current working directory.
pub fn config_db_path() -> PathBuf {
    let db_dir = crate::config::process_env("DGP_CONFIG")
        .and_then(|p| std::path::Path::new(&p).parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    db_dir.join("deltaglider_config.db")
}

/// True if `ident` is a safe bare SQL identifier (`[A-Za-z_][A-Za-z0-9_]*`).
///
/// SQLite identifiers (table/column names) cannot be bound as `?` parameters,
/// so migration DDL has to interpolate them into the statement string. All
/// current call sites pass hardcoded literals, but this gate is the
/// defense-in-depth contract: identifiers MUST match this pattern and are
/// never sourced from external input. Refactors that would feed a non-literal
/// here will fail loudly via `ConfigDbError::Other` rather than risk injection.
pub(crate) fn is_safe_sql_ident(ident: &str) -> bool {
    let mut chars = ident.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

impl ConfigDb {
    /// Open an existing DB or create a new one at `local_path`.
    /// The `passphrase` is used as the SQLCipher encryption key.
    pub fn open_or_create(local_path: &Path, passphrase: &str) -> Result<Self, ConfigDbError> {
        let (conn, schema_objects) = open_encrypted(
            local_path,
            passphrase,
            "Cannot decrypt config database (wrong DGP_CONFIG_DB_KEY or key file?)",
        )?;

        // A new DB takes incremental auto-vacuum before its first table; an
        // older one converts after its migration (one VACUUM).
        if schema_objects == 0 {
            conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
        }
        Self::migrate(&conn)?;
        if schema_objects > 0 && converts_on_open(local_path) {
            convert_to_incremental_vacuum(&conn, local_path);
        }

        info!("Config database opened: {}", local_path.display());

        Ok(Self {
            conn,
            local_path: local_path.to_path_buf(),
            s3_etag: None,
            connection_id: next_connection_id(),
            read_only: false,
        })
    }

    /// Open (or create) the DB with `keys.primary`. A DB that opens only with a
    /// fallback key (a key file that an env key
    /// replaces, or `DGP_CONFIG_DB_KEY_PREVIOUS`) is re-encrypted with the primary key first, see
    /// [`rekey_file`]. A DB that opens with no key is `WrongPassphrase`.
    pub(crate) fn open_with_keys(
        local_path: &Path,
        keys: &ConfigDbKeys,
    ) -> Result<(Self, OpenedWith), ConfigDbError> {
        Self::open_with_keys_hooked(local_path, keys, |_| Ok(()))
    }

    fn open_with_keys_hooked(
        local_path: &Path,
        keys: &ConfigDbKeys,
        before_swap: impl FnOnce(&Path) -> Result<(), ConfigDbError>,
    ) -> Result<(Self, OpenedWith), ConfigDbError> {
        open_keyed(local_path, keys, Self::open_or_create, before_swap)
    }

    /// A schema v29 DB at `path`, as 2.2.x and 2.3.x created it (the golden
    /// dump of their schema), NOT migrated: its writes run the same SQL.
    #[cfg(test)]
    pub(crate) fn create_v29_for_test(path: &Path, passphrase: &str) -> Self {
        let (conn, objects) = open_encrypted(path, passphrase, "test").unwrap();
        assert_eq!(objects, 0, "a new file");
        conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")
            .unwrap();
        conn.execute_batch(include_str!(
            "../../tests/fixtures/config_db_schema_v29.sql"
        ))
        .unwrap();
        conn.execute(
            "INSERT INTO sync_state (id, sync_generation) VALUES (1, 0)",
            [],
        )
        .unwrap();
        conn.pragma_update(None, "user_version", OLDEST_SCHEMA_VERSION)
            .unwrap();
        Self {
            conn,
            local_path: path.to_path_buf(),
            s3_etag: None,
            connection_id: next_connection_id(),
            read_only: false,
        }
    }

    /// Create an in-memory DB for testing.
    pub fn in_memory(passphrase: &str) -> Result<Self, ConfigDbError> {
        let conn = crate::sqlite_open::open_in_memory()?;
        conn.pragma_update(None, "key", passphrase)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
        Self::migrate(&conn)?;
        Ok(Self {
            conn,
            local_path: PathBuf::from(":memory:"),
            s3_etag: None,
            connection_id: next_connection_id(),
            read_only: false,
        })
    }

    /// Create the schema of an empty DB, or move a v29, v30 or v31 DB to v32, in ONE
    /// transaction (a crash leaves the file as it was). A DB below v29 is
    /// refused: open it with 2.2.3 first. A DB from a newer binary is
    /// refused, never stamped down.
    fn migrate(conn: &Connection) -> Result<(), ConfigDbError> {
        let version: i32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        let tx = match migration_plan(version) {
            MigrationPlan::UpToDate => return Ok(()),
            MigrationPlan::TooOld => return Err(ConfigDbError::SchemaTooOld { found: version }),
            MigrationPlan::TooNew => {
                return Err(ConfigDbError::SchemaTooNew {
                    found: version,
                    supported: SCHEMA_VERSION,
                })
            }
            MigrationPlan::Create => {
                let tx = conn.unchecked_transaction()?;
                tx.execute_batch(SCHEMA_V31)?;
                step_v31_to_v32(&tx)?;
                step_v32_to_v33(&tx)?;
                tx
            }
            MigrationPlan::FromV29 => {
                let tx = conn.unchecked_transaction()?;
                step_v29_to_v30(&tx)?;
                step_v30_to_v31(&tx)?;
                step_v31_to_v32(&tx)?;
                step_v32_to_v33(&tx)?;
                tx
            }
            MigrationPlan::FromV30 => {
                let tx = conn.unchecked_transaction()?;
                step_v30_to_v31(&tx)?;
                step_v31_to_v32(&tx)?;
                step_v32_to_v33(&tx)?;
                tx
            }
            MigrationPlan::FromV31 => {
                let tx = conn.unchecked_transaction()?;
                step_v31_to_v32(&tx)?;
                step_v32_to_v33(&tx)?;
                tx
            }
            MigrationPlan::FromV32 => {
                let tx = conn.unchecked_transaction()?;
                step_v32_to_v33(&tx)?;
                tx
            }
        };
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        tx.commit()?;
        if version != 0 {
            // The dropped tables leave free pages; give them back.
            reclaim_free_pages(conn);
        }
        debug!("Config DB schema at version {SCHEMA_VERSION} (was {version})");
        Ok(())
    }

    /// The sync identity of every row of `table` (`users`, `groups`,
    /// `auth_providers`), by row id: a backup carries it.
    pub fn uids_by_id(
        &self,
        table: &str,
    ) -> Result<std::collections::HashMap<i64, String>, ConfigDbError> {
        if !matches!(table, "users" | "groups" | "auth_providers") {
            return Err(ConfigDbError::Other(format!("no uid column in {table}")));
        }
        Ok(self
            .conn
            .prepare(&format!("SELECT id, uid FROM {table}"))?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?)
    }

    /// The sync identity of the provider `name`, if it exists.
    pub fn provider_uid(&self, name: &str) -> Result<Option<String>, ConfigDbError> {
        Ok(self
            .conn
            .query_row(
                "SELECT uid FROM auth_providers WHERE name = ?1",
                params![name],
                |r| r.get(0),
            )
            .optional()?)
    }

    // === Row mapping helpers (single source of truth for field order) ===

    /// Map a row from the users table to an IamUser (without permissions).
    fn user_from_row(row: &rusqlite::Row) -> rusqlite::Result<IamUser> {
        Ok(IamUser {
            id: row.get(0)?,
            name: row.get(1)?,
            access_key_id: row.get(2)?,
            secret_access_key: row.get(3)?,
            enabled: row.get::<_, i32>(4)? != 0,
            created_at: row.get(5)?,
            auth_source: row
                .get::<_, String>(6)
                .unwrap_or_else(|_| "local".to_string()),
            permissions: Vec::new(),
            group_ids: Vec::new(),
            iam_policies: Vec::new(),
            mapped: Default::default(),
        })
    }

    /// Map a row from the permissions table to a Permission.
    fn permission_from_row(row: &rusqlite::Row) -> rusqlite::Result<Permission> {
        let actions_json: String = row.get(1)?;
        let resources_json: String = row.get(2)?;
        let effect: String = row
            .get::<_, String>(3)
            .unwrap_or_else(|_| "Allow".to_string());
        let conditions: Option<serde_json::Value> = row
            .get::<_, Option<String>>(4)
            .unwrap_or(None)
            .and_then(|s| serde_json::from_str(&s).ok());
        Ok(Permission {
            id: row.get(0)?,
            effect,
            actions: serde_json::from_str(&actions_json).unwrap_or_default(),
            resources: serde_json::from_str(&resources_json).unwrap_or_default(),
            conditions,
        })
    }

    /// Load permissions for a user by ID.
    fn load_permissions(&self, user_id: i64) -> Result<Vec<Permission>, ConfigDbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, actions, resources, effect, conditions_json FROM permissions WHERE user_id = ?1",
        )?;
        let perms = stmt
            .query_map(params![user_id], Self::permission_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(perms)
    }

    /// Insert permission rows for a user.
    /// Accepts a `conn` parameter so it can operate within a transaction.
    /// Insert permission rows into a table. Used for both user and group permissions.
    pub(crate) fn insert_permission_rows(
        conn: &Connection,
        table: &str,
        fk_column: &str,
        fk_value: i64,
        permissions: &[Permission],
    ) -> Result<(), ConfigDbError> {
        let sql = format!(
            "INSERT INTO {} ({}, actions, resources, effect, conditions_json) VALUES (?1, ?2, ?3, ?4, ?5)",
            table, fk_column
        );
        for perm in permissions {
            let actions_json = serde_json::to_string(&perm.actions).unwrap_or_default();
            let resources_json = serde_json::to_string(&perm.resources).unwrap_or_default();
            let effect = if perm.effect.is_empty() {
                "Allow"
            } else {
                &perm.effect
            };
            let conditions_json: Option<String> = perm
                .conditions
                .as_ref()
                .map(|c| serde_json::to_string(c).unwrap_or_default());
            conn.execute(
                &sql,
                params![
                    fk_value,
                    actions_json,
                    resources_json,
                    effect,
                    conditions_json
                ],
            )?;
        }
        Ok(())
    }

    fn insert_permissions(
        conn: &Connection,
        user_id: i64,
        permissions: &[Permission],
    ) -> Result<(), ConfigDbError> {
        Self::insert_permission_rows(conn, "permissions", "user_id", user_id, permissions)
    }

    // === S3 Sync ===

    /// Get the local DB file path for uploading to S3.
    pub fn local_path(&self) -> &Path {
        &self.local_path
    }

    /// Get/set the S3 ETag for change detection.
    pub fn s3_etag(&self) -> Option<&str> {
        self.s3_etag.as_deref()
    }

    pub fn set_s3_etag(&mut self, etag: String) {
        self.s3_etag = Some(etag);
    }

    /// Re-open the DB from the local file (after downloading a new version from S3).
    pub fn reopen(&mut self, passphrase: &str) -> Result<(), ConfigDbError> {
        let conn = crate::sqlite_open::open(&self.local_path)?;
        conn.pragma_update(None, "key", passphrase)?;
        // Verify key works
        conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
            r.get::<_, i32>(0)
        })
        .map_err(|e| key_check_error(e, "Cannot decrypt after re-download"))?;
        // Per-connection settings (not persisted in DB)
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "busy_timeout", "5000")?;
        if self.read_only {
            conn.pragma_update(None, "query_only", true)?;
        }
        self.conn = conn;
        self.connection_id = next_connection_id();
        info!("Config database re-opened after S3 sync");
        Ok(())
    }

    /// A value that changes whenever the DB file changes, read under the
    /// DB lock. Every write goes through `conn`: a row change moves
    /// `total_changes`, DDL the schema cookie, a vacuum the page and free
    /// counts, a commit by another connection `data_version`, and a reopen
    /// the connection id. The sync upload reads the file without the lock
    /// and keeps the bytes only when the token did not move meanwhile.
    pub(crate) fn change_token(&self) -> Result<ChangeToken, ConfigDbError> {
        let pragma = |name: &str| -> Result<i64, ConfigDbError> {
            Ok(self.conn.pragma_query_value(None, name, |r| r.get(0))?)
        };
        Ok(ChangeToken {
            connection_id: self.connection_id,
            total_changes: self.conn.total_changes(),
            schema_version: pragma("schema_version")?,
            page_count: pragma("page_count")?,
            freelist_count: pragma("freelist_count")?,
            data_version: pragma("data_version")?,
        })
    }

    /// Revoke every session of `identity` (access_key_id or `ext:<user uid>`)
    /// created at or before `now`. Monotonic MAX-upsert so a later revocation
    /// never moves the epoch backward. Synced cross-instance via `merge_iam_from`.
    pub fn revoke_identity_sessions(&self, identity: &str, now: i64) -> Result<(), ConfigDbError> {
        self.conn.execute(
            "INSERT INTO session_revocations (identity, revoked_since) VALUES (?, ?)
             ON CONFLICT(identity) DO UPDATE SET revoked_since = MAX(revoked_since, excluded.revoked_since)",
            params![identity, now],
        )?;
        Ok(())
    }

    /// The revoke epoch for `identity`, if any. A session is invalid when its
    /// `created_at <= revoked_since`. Cheap PK lookup (called on the auth path).
    pub fn session_revoked_since(&self, identity: &str) -> Result<Option<i64>, ConfigDbError> {
        let v: Option<i64> = self
            .conn
            .query_row(
                "SELECT revoked_since FROM session_revocations WHERE identity = ?",
                params![identity],
                |r| r.get(0),
            )
            .optional()?;
        Ok(v)
    }

    /// Load ALL revocations into a map for the in-memory session-store snapshot
    /// (so `validate()` stays a pure map lookup, no DB hit per request).
    pub fn load_session_revocations(&self) -> Result<Vec<(String, i64)>, ConfigDbError> {
        let mut stmt = self
            .conn
            .prepare("SELECT identity, revoked_since FROM session_revocations")?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Rows of IAM state: users, groups, auth providers, mapping rules. Zero
    /// only for a DB that holds no IAM at all (the fresh DB that a key
    /// mismatch boot creates), so recovery can tell it from a working one.
    pub fn iam_row_count(&self) -> Result<usize, ConfigDbError> {
        let n: i64 = self.conn.query_row(IAM_ROW_COUNT_SQL, [], |r| r.get(0))?;
        Ok(n as usize)
    }

    /// Mark this DB as the placeholder of a key-mismatch boot (header only).
    pub fn mark_placeholder(&self) -> Result<(), ConfigDbError> {
        self.conn
            .pragma_update(None, "application_id", PLACEHOLDER_APPLICATION_ID)?;
        Ok(())
    }

    /// Remove the mark: the placeholder is now the working DB.
    pub fn clear_placeholder_mark(&self) -> Result<(), ConfigDbError> {
        self.conn.pragma_update(None, "application_id", 0)?;
        Ok(())
    }

    /// True when a key-mismatch boot made this DB ([`Self::mark_placeholder`]).
    pub fn is_placeholder(&self) -> Result<bool, ConfigDbError> {
        let id: i32 = self
            .conn
            .pragma_query_value(None, "application_id", |r| r.get(0))?;
        Ok(id == PLACEHOLDER_APPLICATION_ID)
    }

    /// Refuse every write from now on (`query_only`, kept over a reopen):
    /// the handle a locked boot gives the server.
    pub fn make_read_only(&mut self) -> Result<(), ConfigDbError> {
        self.conn.pragma_update(None, "query_only", true)?;
        self.read_only = true;
        CONFIG_DB_LOCKED.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    /// True after [`Self::make_read_only`].
    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Re-encrypt the open database in place with a new key.
    pub fn rekey(&self, new_passphrase: &str) -> Result<(), ConfigDbError> {
        self.conn.pragma_update(None, "rekey", new_passphrase)?;
        info!("Config database re-encrypted with new passphrase");
        Ok(())
    }
}

/// True if `key` decrypts the existing DB file at `path`. Reads only: the
/// file is never created or migrated. An empty file holds no DB, so no key
/// opens it. A busy or unreadable file is `Err`, not
/// `false`, so it is never taken for a wrong key.
pub fn probe_key(path: &Path, key: &str) -> Result<bool, ConfigDbError> {
    Ok(probe_schema_version(path, key)?.is_some())
}

/// The IAM rows (as [`ConfigDb::iam_row_count`]) of the DB file at `path`
/// when `key` opens it, `None` when it does not. Read-only: no migration.
pub fn probe_iam_rows(path: &Path, key: &str) -> Result<Option<usize>, ConfigDbError> {
    use rusqlite::OpenFlags;
    if probe_schema_version(path, key)?.is_none() {
        return Ok(None);
    }
    let conn = crate::sqlite_open::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.pragma_update(None, "key", key)?;
    conn.pragma_update(None, "busy_timeout", "5000")?;
    conn.pragma_update(None, "query_only", true)?;
    let n: i64 = conn.query_row(IAM_ROW_COUNT_SQL, [], |r| r.get(0))?;
    Ok(Some(n as usize))
}

/// The schema version of the DB file at `path` when `key` opens it, `None`
/// when it does not. Read-only, like [`probe_key`]: it reads the version a
/// peer wrote BEFORE any migration touches the file.
pub fn probe_schema_version(path: &Path, key: &str) -> Result<Option<i32>, ConfigDbError> {
    use rusqlite::OpenFlags;
    // SQLite reads a zero-byte file as a fresh DB under ANY key, so without
    // this every candidate would "open" an empty backup.
    if std::fs::metadata(path).map_err(ConfigDbError::Io)?.len() == 0 {
        return Ok(None);
    }
    let conn = crate::sqlite_open::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.pragma_update(None, "key", key)?;
    conn.pragma_update(None, "busy_timeout", "5000")?;
    match conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
        r.get::<_, i32>(0)
    }) {
        Ok(_) => Ok(Some(conn.pragma_query_value(
            None,
            "user_version",
            |r| r.get(0),
        )?)),
        Err(e) if is_not_a_database(&e) => Ok(None),
        Err(e) => Err(ConfigDbError::Sqlite(e)),
    }
}

/// Files next to the DB that are encrypted with its key: the config sync's
/// merge base (`config_db_sync::sync_base_path`), and the `.db.bak` that a
/// key-mismatch boot parks. `true` = the file may be removed when no key
/// opens it and no `.db.bak` exists (a missing merge base only makes the
/// next merge a union; a parked `.db.bak` is recovery data and is never
/// removed; while it exists, a companion can be under its key and is healed
/// after the recovery).
fn key_companions(db_path: &Path) -> Vec<(PathBuf, bool)> {
    vec![
        (db_path.with_extension("db.sync-base"), true),
        (db_path.with_extension("db.bak"), false),
    ]
}

/// Bring every companion of the DB to the primary key: a companion that
/// opens only with a fallback key is re-encrypted. Runs on EVERY open, so a
/// crash between the DB rekey and the companion rekey heals on the next boot
/// instead of leaving the merge base unreadable for good.
fn heal_companions(db_path: &Path, keys: &ConfigDbKeys) {
    let primary = keys.primary.expose();
    for (c, removable) in key_companions(db_path) {
        // A zero-byte file holds no DB: nothing to re-encrypt.
        let empty = std::fs::metadata(&c).map_or(true, |m| m.len() == 0);
        if empty || probe_key(&c, primary).unwrap_or(true) {
            continue;
        }
        let old = keys
            .fallbacks
            .iter()
            .find(|(_, k)| probe_key(&c, k.expose()).unwrap_or(false));
        let result = match old {
            Some((_, k)) => rekey_file(&c, k.expose(), primary),
            None => Err(ConfigDbError::WrongPassphrase(
                "no config DB key opens it".to_string(),
            )),
        };
        match result {
            Ok(()) => info!("{} is now re-encrypted with the config DB key", c.display()),
            // A backup means an open incident: the companion may be under its key.
            Err(e) if removable && !db_path.with_extension("db.bak").exists() => {
                warn!(
                    "{} did not re-encrypt with the config DB key ({e}); removing it",
                    c.display()
                );
                let _ = std::fs::remove_file(&c);
            }
            Err(e) => warn!(
                "{} did not re-encrypt with the config DB key ({e}); it stays as it is",
                c.display()
            ),
        }
    }
}

/// Re-encrypt the DB file at `path` from `old` to `new` without a window in
/// which the original is at risk: rekey a COPY, check that the copy opens
/// with `new`, then rename it over the original (atomic on one filesystem).
/// On any failure the copy is removed and the original stays as it was.
pub fn rekey_file(path: &Path, old: &str, new: &str) -> Result<(), ConfigDbError> {
    rekey_file_hooked(path, old, new, |_| Ok(()))
}

/// `before_swap` runs on the re-encrypted copy before the check and the
/// rename (tests inject failures there).
fn rekey_file_hooked(
    path: &Path,
    old: &str,
    new: &str,
    before_swap: impl FnOnce(&Path) -> Result<(), ConfigDbError>,
) -> Result<(), ConfigDbError> {
    if new.is_empty() {
        return Err(ConfigDbError::WrongPassphrase(
            "Config database key must not be empty".to_string(),
        ));
    }
    let mut tmp_name = path.file_name().unwrap_or_default().to_os_string();
    tmp_name.push(".rekey.tmp");
    let tmp = path.with_file_name(tmp_name);
    // A copy left by an interrupted attempt is never the live DB.
    let _ = std::fs::remove_file(&tmp);
    // Open with the old key first: a read rolls back a hot journal, so the
    // copy below sees a consistent file.
    if !probe_key(path, old)? {
        return Err(ConfigDbError::WrongPassphrase(format!(
            "Cannot re-encrypt {}: the old key does not open it",
            path.display()
        )));
    }
    // A WAL file (the jobs DB) keeps committed pages in `<path>-wal` until a
    // checkpoint: a copy of the main file alone would miss them. Move them
    // into the main file and empty the WAL BEFORE the copy.
    checkpoint_wal(path, old)?;
    let result = (|| -> Result<(), ConfigDbError> {
        std::fs::copy(path, &tmp).map_err(ConfigDbError::Io)?;
        {
            let conn = crate::sqlite_open::open(&tmp)?;
            conn.pragma_update(None, "key", old)?;
            conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
                r.get::<_, i32>(0)
            })?;
            // The copy is rekeyed on the rollback journal: it leaves no
            // `-wal` of its own beside it, and the next open of the live
            // file sets WAL again.
            conn.pragma_update_and_check(None, "journal_mode", "DELETE", |r| {
                r.get::<_, String>(0)
            })?;
            conn.pragma_update(None, "rekey", new)?;
        }
        before_swap(&tmp)?;
        if !probe_key(&tmp, new)? {
            return Err(ConfigDbError::Other(
                "the re-encrypted copy does not open with the new key".to_string(),
            ));
        }
        std::fs::File::open(&tmp)
            .and_then(|f| f.sync_all())
            .map_err(ConfigDbError::Io)?;
        std::fs::rename(&tmp, path).map_err(ConfigDbError::Io)?;
        // The old file's WAL and shared-memory index (empty after the
        // checkpoint) do not belong to the new file: SQLite would replay
        // frames of another file into it.
        for suffix in ["-wal", "-shm"] {
            let mut name = path.file_name().unwrap_or_default().to_os_string();
            name.push(suffix);
            let _ = std::fs::remove_file(path.with_file_name(name));
        }
        if let Some(dir) = path.parent() {
            // Make the rename durable; best effort (not every FS allows it).
            let _ = std::fs::File::open(dir).and_then(|d| d.sync_all());
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Move every committed page of a WAL file into the main file and empty the
/// `-wal` (`wal_checkpoint(TRUNCATE)`). A no-op for a file in the rollback
/// journal. A checkpoint that cannot finish (a reader holds the WAL: `busy`)
/// is an error: the caller must not copy a main file that lacks pages.
fn checkpoint_wal(path: &Path, key: &str) -> Result<(), ConfigDbError> {
    let conn = crate::sqlite_open::open(path)?;
    conn.pragma_update(None, "key", key)?;
    conn.pragma_update(None, "busy_timeout", "5000")?;
    let (busy, _log, _moved): (i64, i64, i64) =
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
    if busy != 0 {
        return Err(ConfigDbError::Other(format!(
            "Cannot re-encrypt {}: its write-ahead log is in use and could not be \
             checkpointed",
            path.display()
        )));
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum MigrationPlan {
    UpToDate,
    /// An empty DB (`user_version` 0).
    Create,
    /// A v29 DB: drop its job tables ([`step_v29_to_v30`]), then [`step_v30_to_v31`].
    FromV29,
    /// A v30 DB: [`step_v30_to_v31`], then [`step_v31_to_v32`].
    FromV30,
    /// A v31 DB: [`step_v31_to_v32`], then [`step_v32_to_v33`].
    FromV31,
    /// A v32 DB: [`step_v32_to_v33`].
    FromV32,
    TooOld,
    TooNew,
}

/// Pure: what `migrate` does for a DB at `version`.
/// True for a schema version that this binary opens as it is or migrates
/// (not an empty file, not a release before 2.2, not a newer binary).
pub fn schema_is_openable(version: i32) -> bool {
    matches!(
        migration_plan(version),
        MigrationPlan::UpToDate
            | MigrationPlan::FromV29
            | MigrationPlan::FromV30
            | MigrationPlan::FromV31
            | MigrationPlan::FromV32
    )
}

fn migration_plan(version: i32) -> MigrationPlan {
    match version {
        0 => MigrationPlan::Create,
        SCHEMA_VERSION => MigrationPlan::UpToDate,
        OLDEST_SCHEMA_VERSION => MigrationPlan::FromV29,
        30 => MigrationPlan::FromV30,
        31 => MigrationPlan::FromV31,
        32 => MigrationPlan::FromV32,
        v if v > SCHEMA_VERSION => MigrationPlan::TooNew,
        _ => MigrationPlan::TooOld,
    }
}

/// v29 -> v30: drop the job tables. A table that still holds rows is dropped
/// too: since 2.2.4 nothing reads them (their state lives in the jobs DB),
/// so the rows had no reader before the drop. The count is logged.
fn step_v29_to_v30(tx: &Connection) -> Result<(), ConfigDbError> {
    let mut orphaned = 0i64;
    for table in V29_JOB_TABLES {
        orphaned += tx.query_row(&format!("SELECT count(*) FROM main.{table}"), [], |r| {
            r.get::<_, i64>(0)
        })?;
        // Every foreign key between them cascades or sets NULL: any order drops.
        tx.execute_batch(&format!("DROP TABLE main.{table};"))?;
    }
    if orphaned > 0 {
        warn!(
            "Config DB schema v30: dropped {orphaned} job row(s) that no release since 2.2.4 reads \
             (job state lives in the jobs DB)"
        );
    }
    Ok(())
}

/// v30 -> v31: memberships record who made them (`origin`, the rows so far are
/// `admin`), and the merge keeps rows aside in `iam_held_rows`.
fn step_v30_to_v31(tx: &Connection) -> Result<(), ConfigDbError> {
    tx.execute_batch(
        "ALTER TABLE main.group_members RENAME TO group_members_v30;
         CREATE TABLE group_members (
             group_id INTEGER NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
             user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
             origin TEXT NOT NULL DEFAULT 'admin' CHECK (origin IN ('admin','sign-in')),
             PRIMARY KEY (group_id,user_id)
         );
         INSERT INTO main.group_members (group_id, user_id)
             SELECT group_id, user_id FROM main.group_members_v30;
         DROP TABLE main.group_members_v30;
         CREATE TABLE iam_held_rows (
             hold_key TEXT PRIMARY KEY,
             source_table TEXT NOT NULL,
             payload TEXT NOT NULL,
             held_at TEXT NOT NULL DEFAULT (datetime('now'))
         );",
    )?;
    Ok(())
}

/// The rule of a stored `uid` (users, groups, providers): 32 lowercase hex
/// (a random uid), `n-` + 32 lowercase hex (a uid derived from a name), or
/// `e-` + 32 lowercase hex (a user that a sign-in created, `iam_merge::ext_uid`).
pub(crate) const UID_CHECK: &str = "uid IS NULL \
    OR (length(uid) = 32 AND uid NOT GLOB '*[^0-9a-f]*') \
    OR (length(uid) = 34 AND substr(uid, 1, 2) IN ('n-', 'e-') AND substr(uid, 3) NOT GLOB '*[^0-9a-f]*')";

/// v31 -> v32: users, groups and providers get a `uid`, the identity the sync
/// merge matches on. Every existing row takes the uid of its name
/// (`iam_merge::n_uid`), so every node and every copy agree; a new row gets a
/// random one. Held rows of v31 name their parents by name: they are dropped.
fn step_v31_to_v32(tx: &Connection) -> Result<(), ConfigDbError> {
    for table in ["users", "groups", "auth_providers"] {
        tx.execute_batch(&format!(
            "ALTER TABLE main.{table} ADD COLUMN uid TEXT CHECK ({UID_CHECK});"
        ))?;
        let rows: Vec<(i64, String)> = tx
            .prepare(&format!("SELECT id, name FROM main.{table}"))?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        for (id, name) in rows {
            // Two statements that move `sync_mtime` and back: the mtime trigger stays quiet.
            tx.execute(
                &format!(
                    "UPDATE main.{table} SET uid = ?1, sync_mtime = sync_mtime - 1 WHERE id = ?2"
                ),
                params![iam_merge::n_uid(table, &name), id],
            )?;
            tx.execute(
                &format!("UPDATE main.{table} SET sync_mtime = sync_mtime + 1 WHERE id = ?1"),
                params![id],
            )?;
        }
        tx.execute_batch(&format!(
            "CREATE UNIQUE INDEX idx_{table}_uid ON {table}(uid);
             CREATE TRIGGER trg_{table}_uid AFTER INSERT ON {table} WHEN NEW.uid IS NULL \
             BEGIN UPDATE {table} SET uid = lower(hex(randomblob(16))) WHERE id = NEW.id; END;"
        ))?;
    }
    tx.execute_batch("DELETE FROM main.iam_held_rows;")?;
    Ok(())
}

/// The node-local binding of each user's (uid, id) to a random token, and its
/// triggers: a stored user reference holds the token and resolves only while
/// the pair keeps it. Every change of a pair makes a new token. DELETE keeps a
/// binding, so a merge's DELETE + INSERT of the same pair keeps the token; the
/// merge first drops bindings without a live row (`write_merged`). Never merged.
pub(crate) const USER_BINDINGS_SQL: &str = "
CREATE TABLE user_bindings (uid TEXT PRIMARY KEY NOT NULL, id INTEGER NOT NULL UNIQUE, token BLOB NOT NULL);
CREATE TRIGGER trg_users_bind_insert AFTER INSERT ON users WHEN NEW.uid IS NOT NULL BEGIN
  DELETE FROM user_bindings WHERE (uid = NEW.uid OR id = NEW.id) AND NOT (uid = NEW.uid AND id = NEW.id);
  INSERT OR IGNORE INTO user_bindings (uid, id, token) VALUES (NEW.uid, NEW.id, randomblob(16));
END;
CREATE TRIGGER trg_users_bind_update AFTER UPDATE OF uid, id ON users BEGIN
  DELETE FROM user_bindings WHERE OLD.uid IS NOT NULL AND uid = OLD.uid AND id = OLD.id
    AND (NEW.uid IS NULL OR NEW.uid <> OLD.uid OR NEW.id <> OLD.id);
  DELETE FROM user_bindings WHERE NEW.uid IS NOT NULL AND (uid = NEW.uid OR id = NEW.id)
    AND NOT (uid = NEW.uid AND id = NEW.id);
  INSERT OR IGNORE INTO user_bindings (uid, id, token) SELECT NEW.uid, NEW.id, randomblob(16) WHERE NEW.uid IS NOT NULL;
END;
";

/// Each sign-in link names the issuer that made it: the `iss` of its last
/// sign-in's claims, else its provider's issuer, without a trailing `/`.
/// SQLite cannot change a UNIQUE constraint, so the table is rebuilt with
/// its index and triggers.
const LINK_ISSUER_SQL: &str = "
CREATE TABLE external_identities_v33 (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    provider_id INTEGER NOT NULL REFERENCES auth_providers(id) ON DELETE CASCADE,
    issuer TEXT NOT NULL,
    external_sub TEXT NOT NULL,
    email TEXT,
    display_name TEXT,
    last_login TEXT,
    raw_claims TEXT,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    email_verified INTEGER NOT NULL DEFAULT 0,
    sync_mtime INTEGER NOT NULL DEFAULT 0,
    UNIQUE(provider_id,issuer,external_sub)
);
INSERT INTO external_identities_v33 (id, user_id, provider_id, issuer, external_sub, email,
    display_name, last_login, raw_claims, created_at, email_verified, sync_mtime)
  SELECT e.id, e.user_id, e.provider_id,
    rtrim(coalesce(
      CASE WHEN json_valid(e.raw_claims) THEN nullif(json_extract(e.raw_claims, '$.iss'), '') END,
      p.issuer_url, ''), '/'),
    e.external_sub, e.email, e.display_name, e.last_login, e.raw_claims, e.created_at,
    e.email_verified, e.sync_mtime
  FROM main.external_identities e LEFT JOIN main.auth_providers p ON p.id = e.provider_id;
DROP TABLE main.external_identities;
ALTER TABLE main.external_identities_v33 RENAME TO external_identities;
CREATE INDEX idx_ext_identity_lookup ON external_identities(provider_id,issuer,external_sub);
CREATE INDEX idx_ext_identity_user ON external_identities(user_id);
CREATE TRIGGER trg_external_identities_mtime_ins AFTER INSERT ON external_identities WHEN NEW.sync_mtime = 0 BEGIN UPDATE external_identities SET sync_mtime = CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER) WHERE id = NEW.id; END;
CREATE TRIGGER trg_external_identities_mtime_upd AFTER UPDATE ON external_identities WHEN NEW.sync_mtime = OLD.sync_mtime BEGIN UPDATE external_identities SET sync_mtime = CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER) WHERE id = NEW.id; END;
";

/// Mapped groups are derived at every index build: no membership stores one.
/// The `sign-in` rows go, and `origin` with them.
const MEMBERS_WITHOUT_ORIGIN_SQL: &str = "
DELETE FROM main.group_members WHERE origin = 'sign-in';
ALTER TABLE main.group_members RENAME TO group_members_v32;
CREATE TABLE group_members (
    group_id INTEGER NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    PRIMARY KEY (group_id,user_id)
);
INSERT INTO main.group_members (group_id, user_id)
    SELECT group_id, user_id FROM main.group_members_v32;
DROP TABLE main.group_members_v32;
";

/// v32 -> v33: the node-local user bindings ([`USER_BINDINGS_SQL`]), where
/// every user with a uid gets a token, the issuer of each sign-in link
/// ([`LINK_ISSUER_SQL`]), and the IAM mode of the node that writes the file
/// (`sync_state.iam_mode`, NULL until a node records it).
fn step_v32_to_v33(tx: &Connection) -> Result<(), ConfigDbError> {
    // Sign-in users get their uid from the link from v33 on; older rows are
    // deleted on every file, so no merge sees two uids for one person.
    tx.execute_batch(
        "DELETE FROM main.external_identities WHERE user_id IN \
           (SELECT id FROM main.users WHERE auth_source = 'external');
         DELETE FROM main.permissions WHERE user_id IN \
           (SELECT id FROM main.users WHERE auth_source = 'external');
         DELETE FROM main.group_members WHERE user_id IN \
           (SELECT id FROM main.users WHERE auth_source = 'external');
         DELETE FROM main.users WHERE auth_source = 'external';
         DELETE FROM main.iam_held_rows WHERE source_table IN \
           ('users', 'group_members', 'permissions', 'external_identities');
         DELETE FROM main.session_revocations;",
    )?;
    let reserved: Vec<(i64, String, String)> = {
        let mut stmt = tx.prepare(
            "SELECT id, name, access_key_id FROM main.users WHERE substr(access_key_id, 1, 4) = 'ext:'",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    for (id, name, key) in reserved {
        // Same result on every node: keep sync_mtime (the update trigger skips a changed value).
        tx.execute(
            "UPDATE main.users SET access_key_id = ?1, sync_mtime = sync_mtime - 1 WHERE id = ?2",
            rusqlite::params![iam_merge::duplicate_key_stand_in(&name, &key), id],
        )?;
        tx.execute(
            "UPDATE main.users SET sync_mtime = sync_mtime + 1 WHERE id = ?1",
            [id],
        )?;
    }
    tx.execute_batch(LINK_ISSUER_SQL)?;
    strip_stored_claims(tx)?;
    tx.execute_batch(MEMBERS_WITHOUT_ORIGIN_SQL)?;
    tx.execute_batch(
        "ALTER TABLE main.sync_state ADD COLUMN iam_mode TEXT \
         CHECK (iam_mode IN ('gui','declarative'));",
    )?;
    tx.execute_batch(USER_BINDINGS_SQL)?;
    tx.execute_batch(
        "INSERT INTO main.user_bindings (uid, id, token) \
         SELECT uid, id, randomblob(16) FROM main.users WHERE uid IS NOT NULL;",
    )?;
    Ok(())
}

/// Every link's claims in their stored form (`auth_providers::stored_claims_json`),
/// the same on every node: `sync_mtime` stays.
fn strip_stored_claims(tx: &Connection) -> Result<(), ConfigDbError> {
    let rows: Vec<(i64, String)> = tx
        .prepare(
            "SELECT id, raw_claims FROM main.external_identities WHERE raw_claims IS NOT NULL",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (id, text) in rows {
        let Ok(claims) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        let stored = auth_providers::stored_claims_json(Some(&claims));
        if stored.as_deref() == Some(text.as_str()) {
            continue;
        }
        tx.execute(
            "UPDATE main.external_identities SET raw_claims = ?1, sync_mtime = sync_mtime - 1 \
             WHERE id = ?2",
            params![stored, id],
        )?;
        tx.execute(
            "UPDATE main.external_identities SET sync_mtime = sync_mtime + 1 WHERE id = ?1",
            [id],
        )?;
    }
    Ok(())
}

/// Map a failed key-check read. Only "file is not a database" means the key is
/// wrong (SQLCipher cannot decrypt page 1). Anything else (busy, I/O) is a
/// plain SQLite error: the caller must NOT park the DB as a mismatch backup.
fn key_check_error(e: rusqlite::Error, context: &str) -> ConfigDbError {
    if is_not_a_database(&e) {
        ConfigDbError::WrongPassphrase(format!("{context}: {e}"))
    } else {
        ConfigDbError::Sqlite(e)
    }
}

fn is_not_a_database(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(err, _)
        if err.code == rusqlite::ffi::ErrorCode::NotADatabase)
}

/// Errors from the config database.
#[derive(Debug)]
pub enum ConfigDbError {
    Sqlite(rusqlite::Error),
    WrongPassphrase(String),
    /// The DB was written by a newer binary (schema `found` > `supported`).
    SchemaTooNew {
        found: i32,
        supported: i32,
    },
    /// The DB was written by a release before schema v29 (`found` < 29).
    SchemaTooOld {
        found: i32,
    },
    /// The row that the request names is gone.
    NotFound(crate::admin_entity::AdminEntity),
    Io(std::io::Error),
    /// Structural / invariant violations detected by reconcile helpers.
    /// Used for "validation should have caught this" defence-in-depth
    /// cases inside the transaction.
    Other(String),
    /// The write would leave the DB in a state the caller refuses (HTTP
    /// 409): nothing was committed.
    Refused(String),
    /// An IAM restore would remove the last user while `authentication: none`
    /// applies, unconfirmed (HTTP 409): nothing was committed.
    OpensAccess,
    /// A credential write with a secret that may not sign (HTTP 400):
    /// nothing was written.
    InvalidSecret(crate::iam::UnusableSecret),
    /// A synced copy with a lower sync generation than the last one this node
    /// merged: not merged.
    RollbackRefused {
        detail: String,
    },
    /// An admin-session IAM write that ends the session's own admin right
    /// (HTTP 409 `own_identity`): nothing was committed. Holds the user's name.
    OwnAdminRight(String),
    /// A write to the read-only placeholder of a locked boot (HTTP 503).
    Locked,
    /// A merge result names a parent row that it does not hold: nothing was merged.
    MergeRefused {
        row: String,
    },
}

/// THE text of the [`ConfigDbError::OwnAdminRight`] refusal.
pub(crate) fn own_admin_right_text(name: &str) -> String {
    format!("You cannot remove the admin rights of {name}: you are signed in as this user")
}

impl std::fmt::Display for ConfigDbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sqlite(e) => write!(f, "SQLite error: {}", e),
            Self::WrongPassphrase(msg) => write!(f, "{}", msg),
            Self::SchemaTooNew { found, supported } => write!(
                f,
                "config DB schema v{found} is newer than this binary supports (v{supported}); \
                 upgrade the binary or restore a backup"
            ),
            Self::SchemaTooOld { found } => write!(
                f,
                "config DB schema v{found} is older than this binary supports (v{SCHEMA_VERSION}); \
                 open it with DeltaGlider Proxy 2.2.3 first, then upgrade"
            ),
            Self::NotFound(what) => write!(f, "Not found: {}", what.noun()),
            Self::Io(e) => write!(f, "I/O error: {}", e),
            Self::Other(msg) | Self::Refused(msg) => write!(f, "{}", msg),
            Self::OpensAccess => write!(
                f,
                "{}",
                crate::config::OpenAccessChange::users_removed().message()
            ),
            Self::OwnAdminRight(name) => write!(f, "{}", own_admin_right_text(name)),
            Self::Locked => write!(f, "{LOCKED_TEXT}"),
            Self::InvalidSecret(why) => write!(f, "{why}"),
            Self::RollbackRefused { detail } => {
                write!(f, "{detail}: refusing it as a rollback")
            }
            Self::MergeRefused { row } if row.starts_with(iam_merge::LINK_CONFLICT_REFUSED) => {
                write!(f, "the IAM merge is refused: {row}; the copy is not merged")
            }
            Self::MergeRefused { row } => write!(
                f,
                "the merged IAM names a row it does not hold ({row}); the copy is not merged"
            ),
        }
    }
}

impl std::error::Error for ConfigDbError {}

impl ConfigDbError {
    /// A query for one row of `entity` that matched none is `NotFound`; any other failure stays itself.
    pub(crate) fn missing_row(
        e: rusqlite::Error,
        entity: crate::admin_entity::AdminEntity,
    ) -> Self {
        match e {
            rusqlite::Error::QueryReturnedNoRows => Self::NotFound(entity),
            other => Self::Sqlite(other),
        }
    }

    /// The words a client may read. A UNIQUE violation says what exists; any other SQLite
    /// failure says only that the change was refused: its own text goes to the log.
    pub fn client_text(&self) -> String {
        match self {
            Self::Sqlite(rusqlite::Error::SqliteFailure(_, msg)) => {
                unique_violation_text(msg.as_deref())
                    .unwrap_or("The database refused the change")
                    .to_string()
            }
            Self::Sqlite(_) => "The database refused the change".to_string(),
            other => other.to_string(),
        }
    }
}

/// Pure: what a UNIQUE violation says exists, by the column SQLite names; None when it is no UNIQUE violation.
fn unique_violation_text(sqlite_message: Option<&str>) -> Option<&'static str> {
    let columns = match sqlite_message {
        None => return Some("A value that must be unique is already in use"),
        Some(m) => m.split_once("UNIQUE constraint failed:")?.1,
    };
    Some(if columns.contains("users.access_key_id") {
        "A user with this access key id exists"
    } else if columns.contains("users.name") {
        "A user with this name exists"
    } else if columns.contains("groups.name") {
        "A group with this name exists"
    } else if columns.contains("auth_providers.name") {
        "An authentication provider with this name exists"
    } else {
        "A value that must be unique is already in use"
    })
}

impl From<crate::iam::UnusableSecret> for ConfigDbError {
    fn from(why: crate::iam::UnusableSecret) -> Self {
        Self::InvalidSecret(why)
    }
}

/// Coarse classification of a `rusqlite::Error` at a query site.
///
/// Pure: maps the raw error to the three categories call sites actually
/// branch on — "row not found", "UNIQUE constraint conflict", and
/// "everything else". Lets the per-query handlers attach their own
/// context string (`"Auth provider ID 3"`) without each re-implementing
/// the `match e { QueryReturnedNoRows => …, … }` boilerplate, and gives
/// us one place to unit-test the discrimination truth table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SqliteErrorClass {
    /// `SELECT … query_row` matched zero rows.
    NotFound,
    /// A UNIQUE constraint was violated (duplicate key on INSERT/UPDATE).
    Conflict,
    /// Any other SQLite error.
    Other,
}

/// Classify a `rusqlite::Error` into [`SqliteErrorClass`]. Pure fn —
/// see the variant docs. The UNIQUE-constraint detection inspects the
/// extended error code (`ErrorCode::ConstraintViolation`) so it doesn't
/// depend on the human-readable message text.
pub fn classify_sqlite_error(e: &rusqlite::Error) -> SqliteErrorClass {
    use rusqlite::ffi::ErrorCode;
    match e {
        rusqlite::Error::QueryReturnedNoRows => SqliteErrorClass::NotFound,
        rusqlite::Error::SqliteFailure(err, msg) => {
            // A UNIQUE/PRIMARY-KEY violation surfaces as a
            // ConstraintViolation extended code; the message (when
            // present) contains "UNIQUE constraint failed".
            let is_unique = err.code == ErrorCode::ConstraintViolation
                && msg
                    .as_deref()
                    .map(|m| m.contains("UNIQUE constraint failed"))
                    .unwrap_or(true);
            if is_unique {
                SqliteErrorClass::Conflict
            } else {
                SqliteErrorClass::Other
            }
        }
        _ => SqliteErrorClass::Other,
    }
}

/// Set once a locked boot makes the placeholder read-only; never cleared in-process.
static CONFIG_DB_LOCKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

impl From<rusqlite::Error> for ConfigDbError {
    fn from(e: rusqlite::Error) -> Self {
        // The locked placeholder (`query_only`) refuses a write with SQLITE_READONLY.
        match &e {
            rusqlite::Error::SqliteFailure(f, _)
                if f.extended_code == rusqlite::ffi::SQLITE_READONLY
                    && CONFIG_DB_LOCKED.load(std::sync::atomic::Ordering::SeqCst) =>
            {
                Self::Locked
            }
            _ => Self::Sqlite(e),
        }
    }
}

impl From<std::io::Error> for ConfigDbError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::admin::row_version::CheckedDelete;
    use crate::api::admin::row_version::CheckedRow;

    #[test]
    fn classify_sqlite_error_not_found() {
        let e = rusqlite::Error::QueryReturnedNoRows;
        assert_eq!(classify_sqlite_error(&e), SqliteErrorClass::NotFound);
    }

    #[test]
    fn is_safe_sql_ident_accepts_bare_identifiers() {
        for ok in [
            "job_rules",
            "objects_affected_lifetime",
            "_leading_underscore",
            "Mixed_Case123",
            "a",
        ] {
            assert!(is_safe_sql_ident(ok), "{ok:?} should be accepted");
        }
    }

    #[test]
    fn is_safe_sql_ident_rejects_unsafe_input() {
        for bad in [
            "",               // empty
            "1leading_digit", // can't start with a digit
            "has space",      // whitespace
            "drop;table",     // statement separator
            "col\"quoted",    // quote
            "name--comment",  // SQL comment dashes
            "tbl(arg)",       // parens
            "naïve",          // non-ascii
        ] {
            assert!(!is_safe_sql_ident(bad), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn classify_sqlite_error_conflict_on_unique_violation() {
        // Drive a real UNIQUE(access_key_id) violation through the DB so we
        // exercise the genuine rusqlite error shape, not a hand-built one.
        let db = ConfigDb::in_memory("test-pass").unwrap();
        let perms = vec![];
        db.create_user("alice", "AKDUP1234567", "secret123456", true, &perms)
            .unwrap();
        // Same access_key_id → UNIQUE constraint failure.
        let err = db
            .create_user("bob", "AKDUP1234567", "secret654321", true, &perms)
            .expect_err("duplicate access key must fail");
        match err {
            ConfigDbError::Sqlite(ref sqlite_err) => {
                assert_eq!(
                    classify_sqlite_error(sqlite_err),
                    SqliteErrorClass::Conflict,
                    "duplicate key should classify as Conflict (got {sqlite_err:?})"
                );
            }
            other => panic!("expected ConfigDbError::Sqlite, got {other:?}"),
        }
    }

    #[test]
    fn session_revocation_is_monotonic_max_upsert() {
        let db = ConfigDb::in_memory("test-pass").unwrap();
        assert_eq!(db.session_revoked_since("AKIA1").unwrap(), None);

        db.revoke_identity_sessions("AKIA1", 100).unwrap();
        assert_eq!(db.session_revoked_since("AKIA1").unwrap(), Some(100));

        // A later revoke moves the epoch forward.
        db.revoke_identity_sessions("AKIA1", 200).unwrap();
        assert_eq!(db.session_revoked_since("AKIA1").unwrap(), Some(200));

        // An EARLIER timestamp never moves it backward (monotonic MAX).
        db.revoke_identity_sessions("AKIA1", 150).unwrap();
        assert_eq!(db.session_revoked_since("AKIA1").unwrap(), Some(200));

        // Distinct identities are independent; load returns all.
        db.revoke_identity_sessions("goog:7", 50).unwrap();
        let mut rows = db.load_session_revocations().unwrap();
        rows.sort();
        assert_eq!(
            rows,
            vec![("AKIA1".to_string(), 200), ("goog:7".to_string(), 50)]
        );
    }

    #[test]
    fn classify_sqlite_error_other_for_non_constraint() {
        // A non-constraint failure (e.g. malformed SQL) classifies as Other.
        let db = ConfigDb::in_memory("test-pass").unwrap();
        let err = db
            .conn
            .execute("SELECT * FROM definitely_not_a_table", [])
            .expect_err("bad SQL must fail");
        assert_eq!(classify_sqlite_error(&err), SqliteErrorClass::Other);
    }

    #[test]
    fn test_create_and_load_user() {
        let db = ConfigDb::in_memory("test-pass").unwrap();

        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["read".into(), "write".into()],
            resources: vec!["releases/*".into()],
            conditions: None,
        }];

        let user = db
            .create_user("ci-bot", "AKCIBOT12345", "secret123", true, &perms)
            .unwrap();

        assert_eq!(user.name, "ci-bot");
        assert_eq!(user.access_key_id, "AKCIBOT12345");
        assert!(user.enabled);
        assert_eq!(user.permissions.len(), 1);
        assert_eq!(user.permissions[0].actions, vec!["read", "write"]);
        assert_eq!(user.permissions[0].resources, vec!["releases/*"]);
    }

    #[test]
    fn test_load_all_users() {
        let db = ConfigDb::in_memory("test-pass").unwrap();

        db.create_user("admin", "AKADMIN1", "s1", true, &[])
            .unwrap();
        db.create_user("viewer", "AKVIEW01", "s2", false, &[])
            .unwrap();

        let users = db.load_users().unwrap();
        assert_eq!(users.len(), 2);
        assert_eq!(users[0].name, "admin");
        assert_eq!(users[1].name, "viewer");
        assert!(!users[1].enabled);
    }

    #[test]
    fn test_update_user() {
        let db = ConfigDb::in_memory("test-pass").unwrap();

        let user = db
            .create_user("old-name", "AKTEST01", "secret", true, &[])
            .unwrap();

        let updated = db
            .update_user(
                &CheckedRow::for_tests(user.id),
                Some("new-name"),
                Some(false),
                None,
            )
            .unwrap();

        assert_eq!(updated.name, "new-name");
        assert!(!updated.enabled);
    }

    #[test]
    fn test_update_permissions() {
        let db = ConfigDb::in_memory("test-pass").unwrap();

        let initial_perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["read".into()],
            resources: vec!["*".into()],
            conditions: None,
        }];
        let user = db
            .create_user("user1", "AKUSER01", "secret", true, &initial_perms)
            .unwrap();

        // Replace with new permissions
        let new_perms = vec![
            Permission {
                id: 0,
                effect: "Allow".into(),
                actions: vec!["read".into(), "write".into()],
                resources: vec!["releases/*".into()],
                conditions: None,
            },
            Permission {
                id: 0,
                effect: "Allow".into(),
                actions: vec!["list".into()],
                resources: vec!["*".into()],
                conditions: None,
            },
        ];
        let updated = db
            .update_user(
                &CheckedRow::for_tests(user.id),
                None,
                None,
                Some(&new_perms),
            )
            .unwrap();

        assert_eq!(updated.permissions.len(), 2);
        assert_eq!(updated.permissions[0].actions, vec!["read", "write"]);
    }

    #[test]
    fn test_delete_user_cascades_permissions() {
        let db = ConfigDb::in_memory("test-pass").unwrap();

        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["read".into()],
            resources: vec!["*".into()],
            conditions: None,
        }];
        let user = db
            .create_user("to-delete", "AKDEL001", "secret", true, &perms)
            .unwrap();

        db.delete_user(&CheckedDelete::for_tests(user.id)).unwrap();

        let users = db.load_users().unwrap();
        assert!(users.is_empty());

        // Verify permissions were cascade-deleted
        let perm_count: i32 = db
            .conn
            .query_row("SELECT count(*) FROM permissions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(perm_count, 0);
    }

    #[test]
    fn test_rotate_keys() {
        let db = ConfigDb::in_memory("test-pass").unwrap();

        let user = db
            .create_user("user1", "AKOLD001", "old-secret", true, &[])
            .unwrap();

        let rotated = db
            .update_user_with_keys(
                &CheckedRow::for_tests(user.id),
                None,
                None,
                None,
                Some(("AKNEW001", "new-secret")),
            )
            .unwrap();

        assert_eq!(rotated.access_key_id, "AKNEW001");
        assert_eq!(rotated.secret_access_key, "new-secret");
    }

    #[test]
    fn test_lookup_by_access_key() {
        let db = ConfigDb::in_memory("test-pass").unwrap();

        db.create_user("found-user", "AKFIND01", "secret", true, &[])
            .unwrap();

        let found = db.get_user_by_access_key("AKFIND01").unwrap();
        assert!(found.is_some());
        assert_eq!(found.unwrap().name, "found-user");

        let missing = db.get_user_by_access_key("AKNOTHERE").unwrap();
        assert!(missing.is_none());
    }

    #[test]
    fn test_duplicate_access_key_rejected() {
        let db = ConfigDb::in_memory("test-pass").unwrap();

        db.create_user("user1", "AKDUPE01", "s1", true, &[])
            .unwrap();
        let result = db.create_user("user2", "AKDUPE01", "s2", true, &[]);

        assert!(result.is_err(), "Duplicate access_key_id should fail");
    }

    #[test]
    fn test_wrong_passphrase_detected() {
        // Create a DB with one passphrase
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");

        {
            let _db = ConfigDb::open_or_create(&path, "correct-password").unwrap();
        }

        // Try to open with wrong passphrase
        let result = ConfigDb::open_or_create(&path, "wrong-password");
        assert!(
            matches!(result, Err(ConfigDbError::WrongPassphrase(_))),
            "Wrong passphrase should be detected, got: {}",
            result
                .err()
                .map(|e| e.to_string())
                .unwrap_or_else(|| "Ok".into())
        );
    }

    /// Normalised `sqlite_master` of a DB: one `;`-ended statement per line,
    /// whitespace collapsed and removed around `(`, `)` and `,`.
    fn schema_dump(conn: &Connection) -> String {
        let mut stmt = conn
            .prepare(
                "SELECT type, sql FROM sqlite_master
                  WHERE name NOT LIKE 'sqlite_%' AND sql IS NOT NULL
                  ORDER BY CASE type WHEN 'table' THEN 0 WHEN 'index' THEN 1 ELSE 2 END, name",
            )
            .unwrap();
        let rows: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .map(|sql| normalise_sql(&sql.unwrap()))
            .collect();
        let mut out = rows.join(";\n");
        out.push_str(";\n");
        out
    }

    fn normalise_sql(sql: &str) -> String {
        let mut s = sql.split_whitespace().collect::<Vec<_>>().join(" ");
        for p in ["( ", " )", " ,", ", "] {
            s = s.replace(p, p.trim());
        }
        s
    }

    /// A fresh DB has exactly the schema of the golden v33 dump.
    #[test]
    fn fresh_db_equals_the_golden_v33_schema() {
        let db = ConfigDb::in_memory("pw").unwrap();
        let golden = include_str!("../../tests/fixtures/config_db_schema_v33.sql");
        assert_eq!(schema_dump(&db.conn), golden);
    }

    /// R60-S1: a file migrated from v32 or older records no IAM mode; a node
    /// records its own, and only a change counts.
    #[test]
    fn the_iam_mode_is_recorded_per_file() {
        use crate::config_sections::IamMode;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v29.db");
        drop(ConfigDb::create_v29_for_test(&path, "pw"));
        let db = ConfigDb::open_or_create(&path, "pw").unwrap();
        assert_eq!(db.recorded_iam_mode().unwrap(), None);
        assert!(db.record_iam_mode(IamMode::Declarative).unwrap());
        assert!(!db.record_iam_mode(IamMode::Declarative).unwrap());
        assert_eq!(db.recorded_iam_mode().unwrap(), Some(IamMode::Declarative));
        assert!(db.record_iam_mode(IamMode::Gui).unwrap());
        assert_eq!(db.recorded_iam_mode().unwrap(), Some(IamMode::Gui));
    }

    /// The placeholder mark sits in the file header; a read-only handle
    /// refuses every write as `Locked`, also after a reopen.
    #[test]
    fn a_read_only_placeholder_refuses_every_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.db");
        let mut db = ConfigDb::open_or_create(&path, "pw").unwrap();
        assert!(!db.is_placeholder().unwrap());
        // Before a lock (this is the only test that sets one), a read-only
        // mount keeps its own error, never "locked".
        let readonly = || {
            ConfigDbError::from(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_READONLY),
                None,
            ))
        };
        assert!(matches!(readonly(), ConfigDbError::Sqlite(_)));
        db.mark_placeholder().unwrap();
        db.make_read_only().unwrap();
        assert!(matches!(readonly(), ConfigDbError::Locked));
        assert!(db.is_read_only());
        let boot = WriteActor::unattended(Unattended::Boot);
        let err = db
            .iam_write(&boot, |tx| tx.create_group("g", "", &[]))
            .unwrap_err();
        assert!(matches!(err, ConfigDbError::Locked), "{err:?}");
        // A write outside `iam_write` meets `query_only`.
        let err = db.revoke_identity_sessions("alice", 1).unwrap_err();
        assert!(matches!(err, ConfigDbError::Locked), "{err:?}");
        db.reopen("pw").unwrap();
        let err = db.revoke_identity_sessions("alice", 1).unwrap_err();
        assert!(matches!(err, ConfigDbError::Locked), "{err:?}");
        drop(db);
        let db = ConfigDb::open_or_create(&path, "pw").unwrap();
        assert!(db.is_placeholder().unwrap(), "the mark moves with the file");
        assert!(db.iam_row_count().unwrap() == 0);
        db.clear_placeholder_mark().unwrap();
        assert!(!db.is_placeholder().unwrap());
    }

    #[test]
    fn schema_is_openable_only_for_the_versions_this_binary_reads() {
        assert!(!schema_is_openable(0));
        assert!(!schema_is_openable(28));
        assert!(schema_is_openable(OLDEST_SCHEMA_VERSION));
        assert!(schema_is_openable(SCHEMA_VERSION));
        assert!((OLDEST_SCHEMA_VERSION..SCHEMA_VERSION).all(schema_is_openable));
        assert!(!schema_is_openable(SCHEMA_VERSION + 1));
    }

    #[test]
    fn migration_plan_truth_table() {
        assert_eq!(migration_plan(0), MigrationPlan::Create);
        assert_eq!(migration_plan(1), MigrationPlan::TooOld);
        assert_eq!(migration_plan(28), MigrationPlan::TooOld);
        assert_eq!(migration_plan(29), MigrationPlan::FromV29);
        assert_eq!(migration_plan(30), MigrationPlan::FromV30);
        assert_eq!(migration_plan(SCHEMA_VERSION), MigrationPlan::UpToDate);
        assert_eq!(migration_plan(SCHEMA_VERSION + 1), MigrationPlan::TooNew);
        assert_eq!(migration_plan(32), MigrationPlan::FromV32);
        assert_eq!(SCHEMA_VERSION, 33);
    }

    /// The v29 fixture is the schema that 2.2.x and 2.3.x create; the current
    /// schema lacks exactly its job tables and adds `iam_held_rows` and `user_bindings`.
    #[test]
    fn the_schema_is_v29_without_the_job_tables_plus_two_tables() {
        let dir = tempfile::tempdir().unwrap();
        let old = ConfigDb::create_v29_for_test(&dir.path().join("c.db"), "pw");
        let new = ConfigDb::in_memory("pw").unwrap();
        let tables = |c: &Connection| -> Vec<String> {
            let mut st = c
                .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
                .unwrap();
            let v = st.query_map([], |r| r.get(0)).unwrap();
            v.map(Result::unwrap).collect()
        };
        let mut expected: Vec<String> = tables(&old.conn)
            .into_iter()
            .filter(|t| !V29_JOB_TABLES.contains(&t.as_str()))
            .collect();
        expected.push("iam_held_rows".into());
        expected.push("user_bindings".into());
        expected.sort();
        assert_eq!(tables(&new.conn), expected);
        assert_eq!(
            tables(&old.conn).len() + 2,
            expected.len() + V29_JOB_TABLES.len()
        );
    }

    /// A real v29 file (IAM rows written by the write path, a leftover job
    /// row) opens at the current version: the IAM rows stay with name-bound
    /// uids, the job tables are gone, and the schema equals a fresh DB.
    #[test]
    fn a_v29_file_upgrades_to_the_current_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deltaglider_config.db");
        {
            let old = ConfigDb::create_v29_for_test(&path, "pw");
            let g = old.create_group("Engineering", "", &[]).unwrap();
            let u = old
                .create_user("dana", "AKDANA000001", "secret-dana", true, &[])
                .unwrap();
            old.conn
                .execute(
                    "INSERT INTO group_members (group_id, user_id) VALUES (?1, ?2)",
                    [g.id, u.id],
                )
                .unwrap();
            old.revoke_identity_sessions("AKDANA000001", 7).unwrap();
            old.conn
                .execute(
                    "INSERT INTO event_outbox (kind, bucket, object_key, source, occurred_at) \
                     VALUES ('put', 'releases', 'a', 's3', 1)",
                    [],
                )
                .unwrap();
        }
        let db = ConfigDb::open_or_create(&path, "pw").unwrap();
        let v: i32 = db
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(v, SCHEMA_VERSION);
        let fresh = ConfigDb::in_memory("pw").unwrap();
        assert_eq!(schema_dump(&db.conn), schema_dump(&fresh.conn));
        let users = db.load_users().unwrap();
        assert_eq!(users.len(), 1);
        assert_eq!(users[0].name, "dana");
        assert_eq!(users[0].group_ids.len(), 1);
        // The v33 step clears every revocation (their identities changed form).
        assert_eq!(db.session_revoked_since("AKDANA000001").unwrap(), None);
        let uid = |t: &str| -> String {
            db.conn
                .query_row(&format!("SELECT uid FROM {t}"), [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(uid("users"), iam_merge::n_uid("users", "dana"));
        assert_eq!(uid("groups"), iam_merge::n_uid("groups", "Engineering"));
        drop(db);
        // A second open is a no-op.
        drop(ConfigDb::open_or_create(&path, "pw").unwrap());
    }

    /// A v30 file opens at v31: its memberships keep their rows as `admin`.
    #[test]
    fn a_v30_file_upgrades_to_v31_with_admin_memberships() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deltaglider_config.db");
        {
            let old = ConfigDb::create_v29_for_test(&path, "pw");
            let g = old.create_group("Engineering", "", &[]).unwrap();
            let u = old
                .create_user("dana", "AKDANA000001", "secret-dana", true, &[])
                .unwrap();
            old.conn
                .execute(
                    "INSERT INTO group_members (group_id, user_id) VALUES (?1, ?2)",
                    [g.id, u.id],
                )
                .unwrap();
            step_v29_to_v30(&old.conn).unwrap();
            old.conn.pragma_update(None, "user_version", 30).unwrap();
        }
        let db = ConfigDb::open_or_create(&path, "pw").unwrap();
        let fresh = ConfigDb::in_memory("pw").unwrap();
        assert_eq!(schema_dump(&db.conn), schema_dump(&fresh.conn));
        let members: i64 = db
            .conn
            .query_row("SELECT count(*) FROM group_members", [], |r| r.get(0))
            .unwrap();
        assert_eq!(members, 1);
    }

    /// The v33 step stores the claims of a kept link in their stored form and keeps its mtime.
    #[test]
    fn the_v33_step_stores_the_claims_of_a_kept_link_in_their_stored_form() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.db");
        let mtime = {
            let old = ConfigDb::create_v29_for_test(&path, "pw");
            let u = old
                .create_user("dana", "AKDANA000001", "secret-dana-0123456789", true, &[])
                .unwrap();
            old.conn
                .execute(
                    "INSERT INTO auth_providers (name, provider_type, issuer_url) \
                     VALUES ('corp', 'oidc', 'https://idp.example')",
                    [],
                )
                .unwrap();
            old.conn
                .execute(
                    "INSERT INTO external_identities (user_id, provider_id, external_sub, raw_claims) \
                     VALUES (?1, 1, 'sub-1', '{\"iat\":1,\"nonce\":\"n\",\"groups\":[\"b\",\"a\"]}')",
                    [u.id],
                )
                .unwrap();
            step_v29_to_v30(&old.conn).unwrap();
            step_v30_to_v31(&old.conn).unwrap();
            step_v31_to_v32(&old.conn).unwrap();
            old.conn.pragma_update(None, "user_version", 32).unwrap();
            old.conn
                .query_row("SELECT sync_mtime FROM external_identities", [], |r| {
                    r.get::<_, i64>(0)
                })
                .unwrap()
        };
        let db = ConfigDb::open_or_create(&path, "pw").unwrap();
        let (claims, now): (String, i64) = db
            .conn
            .query_row(
                "SELECT raw_claims, sync_mtime FROM external_identities",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(claims, r#"{"groups":["a","b"]}"#);
        assert_eq!(now, mtime, "the step moved sync_mtime");
    }

    /// A v31 file whose row with one id has two names on two nodes: each copy
    /// gives the row the uid of its own name, and the mtime stays.
    #[test]
    fn the_v32_backfill_binds_uids_to_names_and_keeps_mtimes() {
        let dir = tempfile::tempdir().unwrap();
        let mut uids = Vec::new();
        for (i, name) in ["ops-read", "admins", "ops-read"].iter().enumerate() {
            let path = dir.path().join(format!("n{i}.db"));
            let mtime = {
                let old = ConfigDb::create_v29_for_test(&path, "pw");
                old.create_group(name, "", &[]).unwrap();
                step_v29_to_v30(&old.conn).unwrap();
                step_v30_to_v31(&old.conn).unwrap();
                old.conn
                    .execute(
                        "INSERT INTO iam_held_rows (hold_key, source_table, payload) \
                         VALUES ('k', 'groups', '{}')",
                        [],
                    )
                    .unwrap();
                old.conn.pragma_update(None, "user_version", 31).unwrap();
                old.conn
                    .query_row("SELECT sync_mtime FROM groups", [], |r| r.get::<_, i64>(0))
                    .unwrap()
            };
            let db = ConfigDb::open_or_create(&path, "pw").unwrap();
            let (uid, now): (String, i64) = db
                .conn
                .query_row("SELECT uid, sync_mtime FROM groups", [], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .unwrap();
            assert_eq!(uid, iam_merge::n_uid("groups", name));
            assert_eq!(now, mtime, "the backfill moved sync_mtime");
            let held: i64 = db
                .conn
                .query_row("SELECT count(*) FROM iam_held_rows", [], |r| r.get(0))
                .unwrap();
            assert_eq!(held, 0, "v31 held rows name parents by name");
            uids.push(uid);
        }
        assert_ne!(uids[0], uids[1]);
        assert_eq!(uids[0], uids[2]);
    }

    /// The uid CHECK refuses a malformed uid on INSERT and UPDATE.
    #[test]
    fn the_uid_check_refuses_a_bad_uid() {
        let db = ConfigDb::in_memory("pw").unwrap();
        db.create_group("eng", "", &[]).unwrap();
        for bad in ["", "n-", "N-0123", "0123456789abcdef0123456789ABCDEF", "x"] {
            assert!(
                db.conn
                    .execute("UPDATE groups SET uid = ?1", [bad])
                    .is_err(),
                "UPDATE took {bad:?}"
            );
            assert!(
                db.conn
                    .execute("INSERT INTO groups (name, uid) VALUES ('g2', ?1)", [bad])
                    .is_err(),
                "INSERT took {bad:?}"
            );
        }
        let good = iam_merge::n_uid("groups", "eng");
        db.conn
            .execute("UPDATE groups SET uid = ?1", [&good])
            .unwrap();
    }

    /// A parent row with no uid refuses the snapshot read (and so the merge).
    #[test]
    fn read_snapshot_refuses_a_parent_without_uid() {
        let db = ConfigDb::in_memory("pw").unwrap();
        db.create_group("eng", "", &[]).unwrap();
        db.conn.execute("UPDATE groups SET uid = NULL", []).unwrap();
        let err = iam_merge::read_snapshot(&db.conn, "main").unwrap_err();
        assert!(matches!(err, ConfigDbError::MergeRefused { .. }), "{err:?}");
    }

    /// D14: a DB written by a NEWER binary must not open (and must not be
    /// stamped down to our version — the newer binary would then skip its
    /// own migrations on the next upgrade).
    #[test]
    fn open_refuses_newer_schema_and_keeps_its_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("newer.db");
        {
            let db = ConfigDb::open_or_create(&path, "pw").unwrap();
            db.conn
                .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
                .unwrap();
        }
        let err = ConfigDb::open_or_create(&path, "pw")
            .err()
            .expect("must refuse");
        assert!(
            matches!(err, ConfigDbError::SchemaTooNew { .. }),
            "expected SchemaTooNew, got: {err}"
        );
        let conn = crate::sqlite_open::open(&path).unwrap();
        conn.pragma_update(None, "key", "pw").unwrap();
        let v: i32 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(v, SCHEMA_VERSION + 1, "version must not be stamped down");
    }

    /// Build a fully migrated DB, then stamp `version` on it (simulates an
    /// older DB, or a crash after some DDL ran but before the stamp).
    fn db_stamped_at(path: &Path, version: i32) -> Connection {
        drop(ConfigDb::open_or_create(path, "pw").unwrap());
        let conn = crate::sqlite_open::open(path).unwrap();
        conn.pragma_update(None, "key", "pw").unwrap();
        conn.pragma_update(None, "user_version", version).unwrap();
        conn
    }

    /// A DB below v29 is refused with `SchemaTooOld`, and its version stays.
    #[test]
    fn open_refuses_an_older_schema_and_keeps_its_version() {
        for old in [1, 21, OLDEST_SCHEMA_VERSION - 1] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("old.db");
            drop(db_stamped_at(&path, old));
            let err = ConfigDb::open_or_create(&path, "pw")
                .err()
                .expect("must refuse");
            assert!(
                matches!(err, ConfigDbError::SchemaTooOld { found } if found == old),
                "expected SchemaTooOld for v{old}, got: {err}"
            );
            assert!(err.to_string().contains("2.2.3"), "{err}");
            let conn = crate::sqlite_open::open(&path).unwrap();
            conn.pragma_update(None, "key", "pw").unwrap();
            let v: i32 = conn
                .pragma_query_value(None, "user_version", |r| r.get(0))
                .unwrap();
            assert_eq!(v, old, "version must not be stamped up");
        }
    }

    /// A new DB starts with its one `sync_state` row at generation 0.
    #[test]
    fn a_new_db_has_the_sync_state_row() {
        let db = ConfigDb::in_memory("pw").unwrap();
        assert_eq!(db.sync_generation().unwrap(), 0);
        assert_eq!(db.next_sync_generation(None, "pw").unwrap(), 1);
    }

    fn auto_vacuum_mode(conn: &Connection) -> i64 {
        conn.pragma_query_value(None, "auto_vacuum", |r| r.get(0))
            .unwrap()
    }

    /// A new DB is created with incremental auto-vacuum, so a prune can
    /// give pages back without a full VACUUM.
    #[test]
    fn a_new_db_has_incremental_auto_vacuum() {
        let dir = tempfile::tempdir().unwrap();
        let db = ConfigDb::open_or_create(&dir.path().join("new.db"), "pw").unwrap();
        assert_eq!(auto_vacuum_mode(&db.conn), 2, "auto_vacuum=INCREMENTAL");
    }

    /// A DB from an older binary (auto_vacuum=NONE, its free pages never
    /// returned) is converted once when it opens: one VACUUM, which also
    /// drops the free pages it collected.
    #[test]
    fn an_old_db_converts_to_incremental_auto_vacuum_on_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.db");
        {
            let db = ConfigDb::open_or_create(&path, "pw").unwrap();
            db.conn
                .execute_batch(
                    "PRAGMA auto_vacuum = NONE; VACUUM;
                     CREATE TABLE junk (b BLOB);
                     WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 500)
                     INSERT INTO junk SELECT randomblob(4000) FROM n;
                     DROP TABLE junk;",
                )
                .unwrap();
            assert_eq!(auto_vacuum_mode(&db.conn), 0);
            let free: i64 = db
                .conn
                .pragma_query_value(None, "freelist_count", |r| r.get(0))
                .unwrap();
            assert!(free >= 500, "{free}");
            db.create_user("u1", "AKU1000000001", "s1", true, &[])
                .unwrap();
        }
        let db = ConfigDb::open_or_create(&path, "pw").unwrap();
        assert_eq!(auto_vacuum_mode(&db.conn), 2, "not converted");
        let free: i64 = db
            .conn
            .pragma_query_value(None, "freelist_count", |r| r.get(0))
            .unwrap();
        assert_eq!(free, 0, "the conversion VACUUM keeps no free page");
        assert_eq!(db.load_users().unwrap().len(), 1, "rows survive");
    }

    /// D14: only "not a database" (wrong key / not SQLCipher) is a passphrase
    /// mismatch. A busy DB is NOT — treating it as one moves the good DB to
    /// `.db.bak` and locks the S3 API.
    #[test]
    fn busy_db_is_not_a_wrong_passphrase() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("busy.db");
        drop(ConfigDb::open_or_create(&path, "pw").unwrap());
        let holder = crate::sqlite_open::open(&path).unwrap();
        holder.pragma_update(None, "key", "pw").unwrap();
        holder.execute_batch("BEGIN EXCLUSIVE;").unwrap();
        let err = ConfigDb::open_or_create(&path, "pw")
            .err()
            .expect("locked DB must not open");
        assert!(
            !matches!(err, ConfigDbError::WrongPassphrase(_)),
            "a busy DB was reported as a wrong passphrase: {err}"
        );
        holder.execute_batch("ROLLBACK;").unwrap();
    }

    #[test]
    fn merge_iam_from_rejects_wrong_passphrase() {
        let dir = tempfile::tempdir().unwrap();
        let local_path = dir.path().join("local.db");
        let peer_path = dir.path().join("peer.db");
        let local = ConfigDb::open_or_create(&local_path, "local-pass").unwrap();
        local
            .create_user("keep", "AKKEEP000001", "secret0000001", true, &[])
            .unwrap();
        {
            ConfigDb::open_or_create(&peer_path, "DIFFERENT-pass").unwrap();
        }
        // Merging a peer encrypted with a different key must fail and leave the
        // local IAM untouched (no half-applied wipe).
        assert!(local
            .merge_iam_from(&peer_path, None, "local-pass", 0)
            .is_err());
        assert_eq!(
            local.load_users().unwrap().len(),
            1,
            "local IAM intact on failure"
        );
    }

    #[test]
    fn merge_iam_from_rejects_schema_version_drift() {
        // Review fix: INSERT..SELECT * is positional, so a peer on a different
        // schema version (rolling upgrade) must be REFUSED, not corrupt the copy.
        let dir = tempfile::tempdir().unwrap();
        let local_path = dir.path().join("local.db");
        let peer_path = dir.path().join("peer.db");
        let pass = "shared";
        let local = ConfigDb::open_or_create(&local_path, pass).unwrap();
        local
            .create_user("keep", "AKKEEP000001", "secret0000001", true, &[])
            .unwrap();
        {
            let peer = ConfigDb::open_or_create(&peer_path, pass).unwrap();
            peer.conn
                .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
                .unwrap();
        }
        let err = local.merge_iam_from(&peer_path, None, pass, 0).unwrap_err();
        assert!(
            err.to_string().contains("schema"),
            "expected a schema-version rejection, got: {err}"
        );
        assert_eq!(
            local.load_users().unwrap().len(),
            1,
            "local IAM intact on drift"
        );
    }

    #[test]
    fn test_delete_nonexistent_user_returns_error() {
        let db = ConfigDb::in_memory("test-pass").unwrap();
        let result = db.delete_user(&CheckedDelete::for_tests(99999));
        assert!(matches!(result, Err(ConfigDbError::NotFound(_))));
    }

    #[test]
    fn test_empty_passphrase_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        let result = ConfigDb::open_or_create(&path, "");
        assert!(
            matches!(result, Err(ConfigDbError::WrongPassphrase(_))),
            "Empty passphrase should be rejected"
        );
    }

    #[test]
    fn test_create_and_load_group() {
        let db = ConfigDb::in_memory("test-pass").unwrap();

        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["read".into(), "list".into()],
            resources: vec!["*".into()],
            conditions: None,
        }];

        let group = db
            .create_group("readers", "Read-only access", &perms)
            .unwrap();

        assert_eq!(group.name, "readers");
        assert_eq!(group.description, "Read-only access");
        assert_eq!(group.permissions.len(), 1);
        assert_eq!(group.permissions[0].actions, vec!["read", "list"]);
        assert!(group.member_ids.is_empty());

        let groups = db.load_groups().unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].name, "readers");
    }

    #[test]
    fn test_group_membership() {
        let db = ConfigDb::in_memory("test-pass").unwrap();

        let group = db.create_group("devs", "", &[]).unwrap();
        let user = db
            .create_user("alice", "AKALICE1", "secret", true, &[])
            .unwrap();

        db.add_user_to_group(group.id, user.id).unwrap();

        let members = db.get_group_members(group.id).unwrap();
        assert_eq!(members, vec![user.id]);

        let user_groups = db.get_user_group_ids(user.id).unwrap();
        assert_eq!(user_groups, vec![group.id]);

        // Reload user and verify group_ids populated
        let reloaded = db.load_users().unwrap();
        assert_eq!(reloaded[0].group_ids, vec![group.id]);

        // Remove membership
        db.remove_user_from_group(group.id, user.id).unwrap();
        let members = db.get_group_members(group.id).unwrap();
        assert!(members.is_empty());
    }

    #[test]
    fn a_member_add_of_a_deleted_user_names_the_user() {
        let db = ConfigDb::in_memory("test-pass").unwrap();
        let group = db.create_group("devs", "", &[]).unwrap();
        let err = db
            .update_group_with_members(
                &CheckedRow::for_tests(group.id),
                None,
                None,
                None,
                Some((&[999_999], &[])),
            )
            .unwrap_err();
        assert!(
            matches!(
                err,
                ConfigDbError::NotFound(crate::admin_entity::AdminEntity::User)
            ),
            "{err:?}"
        );
        assert!(db.get_group_members(group.id).unwrap().is_empty());
    }

    #[test]
    fn test_update_group() {
        let db = ConfigDb::in_memory("test-pass").unwrap();

        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["read".into()],
            resources: vec!["*".into()],
            conditions: None,
        }];
        let group = db.create_group("old-name", "old desc", &perms).unwrap();

        let new_perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["read".into(), "write".into()],
            resources: vec!["releases/*".into()],
            conditions: None,
        }];
        let updated = db
            .update_group(
                &CheckedRow::for_tests(group.id),
                Some("new-name"),
                Some("new desc"),
                Some(&new_perms),
            )
            .unwrap();

        assert_eq!(updated.name, "new-name");
        assert_eq!(updated.description, "new desc");
        assert_eq!(updated.permissions.len(), 1);
        assert_eq!(updated.permissions[0].actions, vec!["read", "write"]);
    }

    #[test]
    fn test_delete_group_cascades() {
        let db = ConfigDb::in_memory("test-pass").unwrap();

        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["read".into()],
            resources: vec!["*".into()],
            conditions: None,
        }];
        let group = db.create_group("to-delete", "", &perms).unwrap();
        let user = db
            .create_user("bob", "AKBOB001", "secret", true, &[])
            .unwrap();
        db.add_user_to_group(group.id, user.id).unwrap();

        db.delete_group(&CheckedDelete::for_tests(group.id))
            .unwrap();

        // Group gone
        let groups = db.load_groups().unwrap();
        assert!(groups.is_empty());

        // Membership gone
        let user_groups = db.get_user_group_ids(user.id).unwrap();
        assert!(user_groups.is_empty());

        // Group permissions gone
        let perm_count: i32 = db
            .conn
            .query_row("SELECT count(*) FROM group_permissions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(perm_count, 0);
    }

    #[test]
    fn test_delete_user_removes_group_membership() {
        let db = ConfigDb::in_memory("test-pass").unwrap();

        let group = db.create_group("team", "", &[]).unwrap();
        let user = db
            .create_user("temp", "AKTEMP01", "secret", true, &[])
            .unwrap();
        db.add_user_to_group(group.id, user.id).unwrap();

        db.delete_user(&CheckedDelete::for_tests(user.id)).unwrap();

        // Membership should be cascade-deleted
        let members = db.get_group_members(group.id).unwrap();
        assert!(members.is_empty());
    }

    #[test]
    fn test_transaction_rollback_on_duplicate_key() {
        let db = ConfigDb::in_memory("test-pass").unwrap();

        // Create first user
        db.create_user("user1", "AKFIRST1", "secret1", true, &[])
            .unwrap();

        // Try to create second user with same access_key_id — should fail
        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["read".into()],
            resources: vec!["*".into()],
            conditions: None,
        }];
        let result = db.create_user("user2", "AKFIRST1", "secret2", true, &perms);
        assert!(result.is_err());

        // Verify no partial state: still exactly 1 user, 0 permissions
        let users = db.load_users().unwrap();
        assert_eq!(users.len(), 1);
        assert_eq!(users[0].name, "user1");

        let perm_count: i32 = db
            .conn
            .query_row("SELECT count(*) FROM permissions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(perm_count, 0, "No orphaned permissions should exist");
    }

    // === S8: key migration ===

    const OLD_KEY: &str = "old-config-db-key-0123456789abcdef0123456789";
    const NEW_KEY: &str = "new-config-db-key-0123456789abcdef0123456789";

    fn old_key_db(dir: &std::path::Path) -> std::path::PathBuf {
        let path = dir.join("deltaglider_config.db");
        let db = ConfigDb::open_or_create(&path, OLD_KEY).unwrap();
        db.create_user("alice", "AKALICE1", "secret", true, &[])
            .unwrap();
        path
    }

    fn keys() -> ConfigDbKeys {
        ConfigDbKeys::primary_only(NEW_KEY).with_fallback(FallbackKind::PreviousKey, OLD_KEY)
    }

    #[test]
    fn previous_key_db_migrates_to_the_primary_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = old_key_db(dir.path());
        let (db, how) = ConfigDb::open_with_keys(&path, &keys()).unwrap();
        assert_eq!(how, OpenedWith::Migrated(FallbackKind::PreviousKey));
        assert_eq!(db.load_users().unwrap()[0].name, "alice");
        drop(db);
        assert!(probe_key(&path, NEW_KEY).unwrap());
        assert!(!probe_key(&path, OLD_KEY).unwrap());
        assert!(!dir.path().join("deltaglider_config.db.rekey.tmp").exists());
        // A second open is a plain primary open.
        let (_, how) = ConfigDb::open_with_keys(&path, &keys()).unwrap();
        assert_eq!(how, OpenedWith::Primary);
    }

    #[test]
    fn a_failed_rekey_leaves_the_original_intact() {
        let dir = tempfile::tempdir().unwrap();
        let path = old_key_db(dir.path());
        let before = std::fs::read(&path).unwrap();
        // The rekey step fails after the copy is re-encrypted.
        let err = ConfigDb::open_with_keys_hooked(&path, &keys(), |_| {
            Err(ConfigDbError::Other("injected".into()))
        })
        .err()
        .expect("the injected failure must surface");
        assert!(err.to_string().contains("injected"), "{err}");
        assert_eq!(
            std::fs::read(&path).unwrap(),
            before,
            "original bytes changed"
        );
        assert!(!dir.path().join("deltaglider_config.db.rekey.tmp").exists());
        // A copy that is corrupt after the rekey fails the check, not the DB.
        let err = ConfigDb::open_with_keys_hooked(&path, &keys(), |tmp| {
            std::fs::write(tmp, b"garbage").map_err(ConfigDbError::Io)
        })
        .err()
        .expect("a corrupt copy must not be swapped in");
        assert!(!matches!(err, ConfigDbError::Other(ref m) if m.contains("injected")));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        // The original still opens with the previous key, and a clean retry
        // migrates it.
        let db = ConfigDb::open_or_create(&path, OLD_KEY).unwrap();
        assert_eq!(db.load_users().unwrap().len(), 1);
        drop(db);
        let (_, how) = ConfigDb::open_with_keys(&path, &keys()).unwrap();
        assert_eq!(how, OpenedWith::Migrated(FallbackKind::PreviousKey));
    }

    #[test]
    fn a_db_under_an_unknown_key_is_wrong_passphrase_and_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deltaglider_config.db");
        drop(ConfigDb::open_or_create(&path, "some-other-key").unwrap());
        let before = std::fs::read(&path).unwrap();
        let err = ConfigDb::open_with_keys(&path, &keys()).err().unwrap();
        assert!(matches!(err, ConfigDbError::WrongPassphrase(_)), "{err}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn a_missing_db_is_created_with_the_primary_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deltaglider_config.db");
        let (_, how) = ConfigDb::open_with_keys(&path, &keys()).unwrap();
        assert_eq!(how, OpenedWith::Created);
        assert!(probe_key(&path, NEW_KEY).unwrap());
    }

    #[test]
    fn migration_rekeys_the_sync_merge_base() {
        let dir = tempfile::tempdir().unwrap();
        let path = old_key_db(dir.path());
        let base = crate::config_db_sync::sync_base_path(&path);
        assert_eq!(key_companions(&path)[0], (base.clone(), true));
        std::fs::copy(&path, &base).unwrap();
        ConfigDb::open_with_keys(&path, &keys()).unwrap();
        assert!(
            probe_key(&base, NEW_KEY).unwrap(),
            "the base must follow the DB key"
        );
        // A base that no key opens is removed, not left unreadable.
        std::fs::remove_file(&base).unwrap();
        drop(ConfigDb::open_or_create(&base, "a-foreign-key").unwrap());
        let db2 = dir.path().join("second.db");
        drop(ConfigDb::open_or_create(&db2, OLD_KEY).unwrap());
        let base2 = crate::config_db_sync::sync_base_path(&db2);
        std::fs::copy(&base, &base2).unwrap();
        ConfigDb::open_with_keys(&db2, &keys()).unwrap();
        assert!(!base2.exists());
    }

    /// Rotation end to end: DB and sync-base under the previous key, the new
    /// key primary, the previous key a fallback → both move to the new key.
    #[test]
    fn rotation_moves_the_db_and_base_to_the_new_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deltaglider_config.db");
        let old = "old-config-db-key-0123456789abcdef0123456789";
        let db = ConfigDb::open_or_create(&path, old).unwrap();
        db.create_user("alice", "AKALICE1", "s", true, &[]).unwrap();
        drop(db);
        let base = crate::config_db_sync::sync_base_path(&path);
        std::fs::copy(&path, &base).unwrap();
        let keys =
            ConfigDbKeys::primary_only(NEW_KEY).with_fallback(FallbackKind::PreviousKey, old);
        let (db, how) = ConfigDb::open_with_keys(&path, &keys).unwrap();
        assert_eq!(how, OpenedWith::Migrated(FallbackKind::PreviousKey));
        assert_eq!(db.load_users().unwrap()[0].name, "alice");
        assert!(probe_key(&path, NEW_KEY).unwrap());
        assert!(probe_key(&base, NEW_KEY).unwrap());
    }

    #[test]
    fn a_leftover_rekey_copy_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = old_key_db(dir.path());
        std::fs::write(dir.path().join("deltaglider_config.db.rekey.tmp"), b"stale").unwrap();
        let (db, _) = ConfigDb::open_with_keys(&path, &keys()).unwrap();
        assert_eq!(db.load_users().unwrap().len(), 1);
    }
}

#[cfg(test)]
mod issuer_link_tests;

#[cfg(test)]
mod mapped_tests;

#[cfg(test)]
mod companion_rekey_tests {
    use super::*;

    const OLD_KEY: &str = "old-config-db-key-0123456789abcdef0123456789";
    const NEW_KEY: &str = "new-config-db-key-0123456789abcdef0123456789";

    /// Kill between the DB rename and `rekey_companions`: the DB is under the
    /// new key, the merge base still under the previous key. The next boot
    /// opens the DB with the primary key and never looks at the companion
    /// again, so the base stays unreadable for good and every later 412
    /// reconcile runs base-less (remote wins, local unsynced edits lost).
    #[test]
    fn a_crash_before_the_companion_rekey_heals_on_the_next_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deltaglider_config.db");
        ConfigDb::open_or_create(&path, OLD_KEY)
            .unwrap()
            .create_user("alice", "AKALICE1", "secret", true, &[])
            .unwrap();
        let base = crate::config_db_sync::sync_base_path(&path);
        drop(ConfigDb::open_or_create(&base, OLD_KEY).unwrap());
        // The crash: the DB moved, its companion did not.
        rekey_file(&path, OLD_KEY, NEW_KEY).unwrap();
        let keys = ConfigDbKeys::primary_only(NEW_KEY)
            .with_fallback(key::FallbackKind::PreviousKey, OLD_KEY);
        let (_db, _how) = ConfigDb::open_with_keys(&path, &keys).unwrap();
        assert!(
            probe_key(&base, NEW_KEY).unwrap(),
            "the merge base is still under the old key after the next boot"
        );
    }

    /// A parked `.db.bak` under a fallback key follows the DB to the primary
    /// key; one that no key opens (the incident shape) is never touched.
    #[test]
    fn a_parked_backup_follows_the_key_and_an_unknown_one_stays() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deltaglider_config.db");
        let bak = path.with_extension("db.bak");
        ConfigDb::open_or_create(&bak, OLD_KEY)
            .unwrap()
            .create_user("alice", "AKALICE1", "secret", true, &[])
            .unwrap();
        let keys = ConfigDbKeys::primary_only(NEW_KEY)
            .with_fallback(key::FallbackKind::PreviousKey, OLD_KEY);
        drop(ConfigDb::open_with_keys(&path, &keys).unwrap());
        assert!(probe_key(&bak, NEW_KEY).unwrap());

        std::fs::remove_file(&bak).unwrap();
        drop(ConfigDb::open_or_create(&bak, "a-foreign-key").unwrap());
        let before = std::fs::read(&bak).unwrap();
        drop(ConfigDb::open_with_keys(&path, &keys).unwrap());
        assert_eq!(
            std::fs::read(&bak).unwrap(),
            before,
            "never removed or changed"
        );
    }

    /// `recover-db` asks `probe_key` whether a candidate opens `.db.bak`. An
    /// empty (or junk-free zero-byte) file reads as a fresh DB under ANY key,
    /// so every candidate "matches" and the operator is told to use it.
    #[test]
    fn probe_key_does_not_accept_any_key_for_an_empty_file() {
        let dir = tempfile::tempdir().unwrap();
        let bak = dir.path().join("deltaglider_config.db.bak");
        std::fs::write(&bak, b"").unwrap();
        assert!(
            !probe_key(&bak, "any-candidate-at-all").unwrap(),
            "an empty backup matches every candidate key"
        );
    }
}
