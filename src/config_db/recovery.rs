// SPDX-License-Identifier: BUSL-1.1

//! THE recovery rule of the config DB after a start that no key opened it.
//!
//! A start that no key of the keyring lets open the config DB parks it as
//! `<db>.bak` and starts on a marked placeholder. The backup may come back
//! only over the placeholder that this park made. The proof is the park
//! record `<db>.park`: the SQLCipher salt (the first 16 bytes of the file,
//! random per DB, readable with no key) of the backup and of the placeholder,
//! written before the backup gets its name. Row counts and the mark prove
//! nothing: a copy of a working DB has rows, and a working DB can have none.

use super::{probe_iam_rows, probe_schema_version, schema_is_openable, ConfigDbKeys};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};

/// The live config DB as the start found it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveDb {
    /// Marked by a park start, or created by this start.
    Placeholder,
    /// Any other DB that a key of the keyring opens.
    Real { iam_rows: usize },
    /// No key of the keyring opens it.
    NoKeyOpens,
}

/// The `.db.bak` next to the live DB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backup {
    Absent,
    /// A zero-byte file: no DB under any key.
    Empty,
    /// No key opens it, its schema is not one this binary opens, or it does
    /// not read or count (fail closed).
    Unusable,
    /// A key of the keyring opens it and its IAM rows count.
    Opens {
        iam_rows: usize,
    },
}

/// What the start does about the config DB files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recovery {
    /// No backup: use the live DB.
    Normal,
    /// Move the backup into place; the live file is kept as `.db.discarded*`.
    Promote,
    /// Park the live DB as `.db.bak`, start on a marked placeholder, lock.
    ParkAndLock,
    /// Lock the S3 API and touch neither file.
    StayLocked,
    /// A backup that is not proven to belong to the live DB: use the live
    /// DB, keep the backup, report it.
    WarnStray,
}

/// THE rule. Promote only a usable backup, and only when `same_park` proves
/// that the live file is the placeholder of the park that made it. Without
/// the proof a backup never replaces anything: a live DB with IAM rows
/// wins; a live DB with none next to a backup with rows (or one that does
/// not open) stays locked, because it can be the placeholder of a release
/// before the park record. Nothing renames over a backup.
pub fn decide_recovery(live: LiveDb, bak: Backup, same_park: bool) -> Recovery {
    use {Backup as B, LiveDb as L, Recovery as R};
    match (live, bak) {
        (L::Placeholder | L::Real { .. }, B::Absent) => R::Normal,
        (L::NoKeyOpens, B::Absent) => R::ParkAndLock,
        (_, B::Opens { .. }) if same_park => R::Promote,
        (_, B::Unusable) if same_park => R::StayLocked,
        (L::Real { iam_rows }, B::Opens { .. } | B::Unusable) if iam_rows > 0 => R::WarnStray,
        (L::Real { iam_rows: 0 }, B::Opens { iam_rows: 0 }) => R::WarnStray,
        (L::Real { .. } | L::Placeholder, B::Empty) => R::WarnStray,
        (L::Real { .. } | L::Placeholder | L::NoKeyOpens, _) => R::StayLocked,
    }
}

/// Probe `.db.bak` with every key of the keyring. Read-only.
pub fn probe_backup(bak_path: &Path, keys: &ConfigDbKeys) -> Backup {
    match std::fs::metadata(bak_path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Backup::Absent,
        Err(_) => Backup::Unusable,
        Ok(m) if m.len() == 0 => Backup::Empty,
        Ok(_) => {
            let found = std::iter::once(&keys.primary)
                .chain(keys.fallbacks.iter().map(|(_, k)| k))
                .find_map(|k| {
                    let v = probe_schema_version(bak_path, k.expose()).ok().flatten()?;
                    Some((v, k))
                });
            match found {
                Some((v, k)) if schema_is_openable(v) => {
                    // A count that fails is unusable: never a backup with no rows.
                    match probe_iam_rows(bak_path, k.expose()) {
                        Ok(Some(iam_rows)) => Backup::Opens { iam_rows },
                        _ => Backup::Unusable,
                    }
                }
                _ => Backup::Unusable,
            }
        }
    }
}

/// The first 16 bytes of an SQLite file without encryption.
const PLAINTEXT_HEADER: &[u8; 16] = b"SQLite format 3\0";

/// The SQLCipher salt of the DB file at `path`: random per file, fixed for
/// its life, readable with no key. `None` for a short, plain or unreadable file.
pub fn file_salt(path: &Path) -> Option<[u8; 16]> {
    use std::io::Read;
    let mut salt = [0u8; 16];
    std::fs::File::open(path).ok()?.read_exact(&mut salt).ok()?;
    (salt != *PLAINTEXT_HEADER && salt != [0u8; 16]).then_some(salt)
}

/// The park record next to the config DB file `db_file`.
pub fn park_record_path(db_file: &Path) -> PathBuf {
    db_file.with_extension("db.park")
}

#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct ParkRecord {
    backup_salt: String,
    placeholder_salt: String,
}

/// Write the park record: `backup` is the live file that the park is about
/// to rename to `.db.bak`, `placeholder` the marked file that replaces it.
/// Temp file, fsync, rename: the record is whole or absent.
pub fn write_park_record(db_file: &Path, backup: &Path, placeholder: &Path) -> std::io::Result<()> {
    use std::io::Write;
    let salt = |p: &Path| {
        file_salt(p).map(hex::encode).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("{} has no SQLCipher salt", p.display()),
            )
        })
    };
    let record = ParkRecord {
        backup_salt: salt(backup)?,
        placeholder_salt: salt(placeholder)?,
    };
    let path = park_record_path(db_file);
    let tmp = path.with_extension("park-tmp");
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&serde_json::to_vec(&record).map_err(std::io::Error::other)?)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, &path)?;
    sync_parent_dir(&path)
}

/// fsync the directory of `path`, so a rename or a new file in it survives a power loss.
pub fn sync_parent_dir(path: &Path) -> std::io::Result<()> {
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    std::fs::File::open(dir)?.sync_all()
}

fn read_park_record(db_file: &Path) -> Option<ParkRecord> {
    serde_json::from_slice(&std::fs::read(park_record_path(db_file)).ok()?).ok()
}

/// True when the park record names `.db.bak` as its backup and `placeholder`
/// as its placeholder. Any read failure is `false` (fail closed).
pub fn is_park_of(db_file: &Path, placeholder: &Path) -> bool {
    let Some(record) = read_park_record(db_file) else {
        return false;
    };
    let matches = |path: &Path, want: &str| file_salt(path).is_some_and(|s| hex::encode(s) == want);
    matches(&db_file.with_extension("db.bak"), &record.backup_salt)
        && matches(placeholder, &record.placeholder_salt)
}

/// THE proof of "same incident": the live file is the placeholder of the
/// park that made `.db.bak`.
pub fn same_park(db_file: &Path) -> bool {
    is_park_of(db_file, db_file)
}

/// Remove the park record. The start calls it whenever it does not lock: a
/// record exists only while its placeholder is the locked live DB.
pub fn retire_park_record(db_file: &Path) {
    match std::fs::remove_file(park_record_path(db_file)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => tracing::warn!(
            "Could not remove the park record {}: {e}",
            park_record_path(db_file).display()
        ),
        _ => {}
    }
}

/// What `/_/ready` says about `.db.bak` (`config_db_backup`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum BackupReport {
    None = 0,
    /// The backup of this node's park: the node waits for its key.
    Parked = 1,
    /// A backup that is not proven to belong to the live DB: never used.
    Stray = 2,
}

static BACKUP_REPORT: AtomicU8 = AtomicU8::new(BackupReport::None as u8);

/// Set by the start, once the recovery rule ran.
pub fn set_backup_report(report: BackupReport) {
    BACKUP_REPORT.store(report as u8, Ordering::SeqCst);
}

/// The `config_db_backup` word of `/_/ready`; `None` when there is no backup.
pub fn backup_report_word() -> Option<&'static str> {
    match BACKUP_REPORT.load(Ordering::SeqCst) {
        1 => Some("parked"),
        2 => Some("stray"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config_db::{rekey_file, ConfigDb, ConfigDbKeys};

    const KEY: &str = "recovery-test-key-0123456789abcdef0123456789";
    const OTHER: &str = "recovery-other-key-0123456789abcdef012345678";

    #[test]
    fn decide_recovery_truth_table() {
        use {Backup as B, LiveDb as L, Recovery as R};
        let lives = [
            L::Placeholder,
            L::Real { iam_rows: 0 },
            L::Real { iam_rows: 3 },
            L::NoKeyOpens,
        ];
        let baks = [
            B::Absent,
            B::Empty,
            B::Unusable,
            B::Opens { iam_rows: 0 },
            B::Opens { iam_rows: 2 },
        ];
        for live in lives {
            for bak in baks {
                for same in [false, true] {
                    let want = match (live, bak, same) {
                        (L::NoKeyOpens, B::Absent, _) => R::ParkAndLock,
                        (_, B::Absent, _) => R::Normal,
                        (_, B::Opens { .. }, true) => R::Promote,
                        (_, B::Unusable, true) => R::StayLocked,
                        (L::Real { iam_rows: 3 }, B::Opens { .. } | B::Unusable, _) => R::WarnStray,
                        (L::Real { iam_rows: 0 }, B::Opens { iam_rows: 0 }, _) => R::WarnStray,
                        (L::Real { .. } | L::Placeholder, B::Empty, _) => R::WarnStray,
                        _ => R::StayLocked,
                    };
                    assert_eq!(
                        decide_recovery(live, bak, same),
                        want,
                        "{live:?} + {bak:?} + same_park={same}"
                    );
                }
            }
        }
    }

    #[test]
    fn without_the_proof_a_backup_never_replaces_anything() {
        for live in [
            LiveDb::Placeholder,
            LiveDb::Real { iam_rows: 0 },
            LiveDb::Real { iam_rows: 5 },
            LiveDb::NoKeyOpens,
        ] {
            for bak in [
                Backup::Empty,
                Backup::Unusable,
                Backup::Opens { iam_rows: 0 },
                Backup::Opens { iam_rows: 9 },
            ] {
                assert_ne!(decide_recovery(live, bak, false), Recovery::Promote);
            }
        }
    }

    #[test]
    fn the_salt_is_fixed_for_the_life_of_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.db");
        let db = ConfigDb::open_or_create(&path, KEY).unwrap();
        let salt = file_salt(&path).expect("an encrypted DB has a salt");
        db.mark_placeholder().unwrap();
        db.clear_placeholder_mark().unwrap();
        drop(db);
        assert_eq!(file_salt(&path), Some(salt), "writes keep the salt");
        rekey_file(&path, KEY, OTHER).unwrap();
        assert_eq!(file_salt(&path), Some(salt), "a rekey keeps the salt");
        let other = dir.path().join("b.db");
        drop(ConfigDb::open_or_create(&other, KEY).unwrap());
        assert_ne!(file_salt(&other), Some(salt), "each DB has its own salt");
        std::fs::write(dir.path().join("plain"), b"SQLite format 3\0rest").unwrap();
        assert_eq!(file_salt(&dir.path().join("plain")), None);
        std::fs::write(dir.path().join("short"), b"abc").unwrap();
        assert_eq!(file_salt(&dir.path().join("short")), None);
    }

    #[test]
    fn the_park_record_proves_only_its_own_pair() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("x.db");
        let bak = dir.path().join("x.db.bak");
        let tmp = dir.path().join("x.db.placeholder-tmp");
        drop(ConfigDb::open_or_create(&db, KEY).unwrap());
        drop(ConfigDb::open_or_create(&tmp, OTHER).unwrap());
        assert!(!same_park(&db), "no record, no proof");
        write_park_record(&db, &db, &tmp).unwrap();
        std::fs::rename(&db, &bak).unwrap();
        assert!(is_park_of(&db, &tmp));
        std::fs::rename(&tmp, &db).unwrap();
        assert!(same_park(&db));
        // A copy of a working DB has another salt than the placeholder.
        std::fs::copy(&bak, &db).unwrap();
        assert!(
            !same_park(&db),
            "the backup's own copy is not the placeholder"
        );
        // A new backup is not the one that the record names.
        std::fs::remove_file(&bak).unwrap();
        drop(ConfigDb::open_or_create(&bak, KEY).unwrap());
        assert!(!same_park(&db));
        std::fs::write(park_record_path(&db), b"not json").unwrap();
        assert!(!same_park(&db), "a broken record proves nothing");
    }

    #[test]
    fn retiring_a_record_removes_it_and_tolerates_none() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("x.db");
        std::fs::write(park_record_path(&db), b"{}").unwrap();
        retire_park_record(&db);
        assert!(!park_record_path(&db).exists());
        retire_park_record(&db);
    }

    #[test]
    fn probe_backup_reads_each_state() {
        let dir = tempfile::tempdir().unwrap();
        let bak = dir.path().join("p.db.bak");
        let keys = ConfigDbKeys::primary_only(KEY);
        assert_eq!(probe_backup(&bak, &keys), Backup::Absent);
        std::fs::write(&bak, b"").unwrap();
        assert_eq!(probe_backup(&bak, &keys), Backup::Empty);
        std::fs::remove_file(&bak).unwrap();
        drop(ConfigDb::open_or_create(&bak, OTHER).unwrap());
        assert_eq!(probe_backup(&bak, &keys), Backup::Unusable);
        assert_eq!(
            probe_backup(&bak, &ConfigDbKeys::primary_only(OTHER)),
            Backup::Opens { iam_rows: 0 }
        );
    }

    #[test]
    fn a_backup_whose_count_fails_is_unusable() {
        let dir = tempfile::tempdir().unwrap();
        let bak = dir.path().join("c.db.bak");
        drop(ConfigDb::open_or_create(&bak, KEY).unwrap());
        let conn = rusqlite::Connection::open(&bak).unwrap();
        conn.pragma_update(None, "key", KEY).unwrap();
        conn.execute_batch("DROP TABLE group_mapping_rules;")
            .unwrap();
        drop(conn);
        assert_eq!(
            probe_backup(&bak, &ConfigDbKeys::primary_only(KEY)),
            Backup::Unusable
        );
    }
}
