// SPDX-License-Identifier: BUSL-1.1

//! Folder snapshots: the totals that a `scan` job measured for its folder
//! and for every folder below it that it listed whole. A snapshot ages; a
//! later scan of the folder or of a parent replaces it. The bucket's own
//! running total is the census row, not a snapshot.

use super::Census;
use crate::deltaglider::savings::SavingsTotals;
use rusqlite::{params, OptionalExtension};
use serde::Serialize;

/// The snapshot table, in the jobs DB. `totals`: [`SavingsTotals`] as JSON.
pub(crate) const SNAPSHOT_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS census_prefix (
    bucket     TEXT NOT NULL,
    prefix     TEXT NOT NULL,
    totals     TEXT NOT NULL,
    estimated  INTEGER NOT NULL,
    started_at INTEGER NOT NULL,
    scanned_at INTEGER NOT NULL,
    run_id     INTEGER NOT NULL,
    PRIMARY KEY (bucket, prefix)
);";

/// The measured totals of one folder (`""` = the whole bucket).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Snapshot {
    pub prefix: String,
    pub totals: SavingsTotals,
    /// Some objects counted their stored size: their original size was not
    /// known and a HEAD did not answer.
    pub estimated: bool,
    /// Unix seconds: the start and the end of the scan that measured it.
    pub started_at: i64,
    pub scanned_at: i64,
    /// The scan run (`maintenance:<run_id>` in the jobs API).
    pub run_id: i64,
}

/// What one scan measured: the scanned folder and the folders below it.
pub struct Measured<'a> {
    pub scope: &'a str,
    /// `(folder, totals, estimated)`, the scope itself included.
    pub folders: &'a [(String, SavingsTotals, bool)],
    pub started_at: i64,
    pub scanned_at: i64,
    pub run_id: i64,
}

/// PURE: is `prefix` a folder directly below `parent`?
pub(crate) fn is_child_of(parent: &str, prefix: &str) -> bool {
    prefix
        .strip_prefix(parent)
        .and_then(|rest| rest.strip_suffix('/'))
        .is_some_and(|name| !name.is_empty() && !name.contains('/'))
}

const COLUMNS: &str = "prefix, totals, estimated, started_at, scanned_at, run_id";

fn map_snapshot(r: &rusqlite::Row<'_>) -> Result<Snapshot, rusqlite::Error> {
    let json: String = r.get(1)?;
    Ok(Snapshot {
        prefix: r.get(0)?,
        // A row that does not parse reads as empty totals: a rescan repairs it.
        totals: serde_json::from_str(&json).unwrap_or_default(),
        estimated: r.get::<_, i64>(2)? != 0,
        started_at: r.get(3)?,
        scanned_at: r.get(4)?,
        run_id: r.get(5)?,
    })
}

impl Census {
    /// Replace every snapshot of `bucket` at or below `m.scope` with what
    /// the scan measured: a folder that is gone loses its snapshot.
    pub fn save_snapshots(&self, bucket: &str, m: &Measured<'_>) -> Result<(), rusqlite::Error> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM census_prefix WHERE bucket = ?1 AND substr(prefix, 1, length(?2)) = ?2",
            params![bucket, m.scope],
        )?;
        {
            let mut insert = tx.prepare(
                "INSERT OR REPLACE INTO census_prefix
                 (bucket, prefix, totals, estimated, started_at, scanned_at, run_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for (prefix, totals, estimated) in m.folders {
                let json = serde_json::to_string(totals).expect("totals serialize");
                insert.execute(params![
                    bucket,
                    prefix,
                    json,
                    i64::from(*estimated),
                    m.started_at,
                    m.scanned_at,
                    m.run_id
                ])?;
            }
        }
        tx.commit()
    }

    /// The snapshot of `bucket/prefix`, if a scan measured it.
    pub fn snapshot(
        &self,
        bucket: &str,
        prefix: &str,
    ) -> Result<Option<Snapshot>, rusqlite::Error> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            &format!("SELECT {COLUMNS} FROM census_prefix WHERE bucket = ?1 AND prefix = ?2"),
            params![bucket, prefix],
            map_snapshot,
        )
        .optional()
    }

    /// The snapshots of the folders directly below `bucket/prefix`.
    pub fn child_snapshots(
        &self,
        bucket: &str,
        prefix: &str,
    ) -> Result<Vec<Snapshot>, rusqlite::Error> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM census_prefix
             WHERE bucket = ?1 AND prefix > ?2 AND substr(prefix, 1, length(?2)) = ?2
             ORDER BY prefix"
        ))?;
        let rows = stmt.query_map(params![bucket, prefix], map_snapshot)?;
        let mut out = Vec::new();
        for row in rows {
            let s = row?;
            if is_child_of(prefix, &s.prefix) {
                out.push(s);
            }
        }
        Ok(out)
    }

    /// The whole-bucket snapshot of every bucket that has one.
    pub fn bucket_snapshots(&self) -> Result<Vec<(String, Snapshot)>, rusqlite::Error> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT bucket, {COLUMNS} FROM census_prefix WHERE prefix = '' ORDER BY bucket"
        ))?;
        let rows = stmt.query_map([], |r| {
            let bucket: String = r.get(0)?;
            let json: String = r.get(2)?;
            Ok((
                bucket,
                Snapshot {
                    prefix: r.get(1)?,
                    totals: serde_json::from_str(&json).unwrap_or_default(),
                    estimated: r.get::<_, i64>(3)? != 0,
                    started_at: r.get(4)?,
                    scanned_at: r.get(5)?,
                    run_id: r.get(6)?,
                },
            ))
        })?;
        rows.collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn totals(objects: u64, original: u64, stored: u64) -> SavingsTotals {
        SavingsTotals {
            original_bytes: original,
            stored_bytes: stored,
            passthrough_count: objects,
            ..Default::default()
        }
    }

    fn measured<'a>(
        scope: &'a str,
        folders: &'a [(String, SavingsTotals, bool)],
        run: i64,
    ) -> Measured<'a> {
        Measured {
            scope,
            folders,
            started_at: run * 10,
            scanned_at: run * 10 + 5,
            run_id: run,
        }
    }

    #[test]
    fn a_child_is_one_folder_below() {
        assert!(is_child_of("", "a/"));
        assert!(is_child_of("a/", "a/b/"));
        assert!(!is_child_of("", "a/b/"));
        assert!(!is_child_of("a/", "a/"));
        assert!(!is_child_of("a/", "a//"));
        assert!(!is_child_of("a/", "ab/c/"));
        assert!(!is_child_of("a/", "a/b"));
    }

    /// A scan of a folder replaces every snapshot at or below it, keeps the
    /// rest of the bucket and every other bucket.
    #[test]
    fn a_scan_replaces_its_subtree_only() {
        let c = Census::in_memory().unwrap();
        let whole = [
            (String::new(), totals(3, 300, 30), false),
            ("a/".to_string(), totals(2, 200, 20), false),
            ("a/x/".to_string(), totals(1, 100, 10), false),
            ("b/".to_string(), totals(1, 100, 10), false),
        ];
        c.save_snapshots("releases", &measured("", &whole, 1))
            .unwrap();
        c.save_snapshots("downloads", &measured("", &whole[..1], 2))
            .unwrap();
        // `a/x/` is gone; `a/y/` is new.
        let again = [
            ("a/".to_string(), totals(4, 400, 40), true),
            ("a/y/".to_string(), totals(4, 400, 40), true),
        ];
        c.save_snapshots("releases", &measured("a/", &again, 3))
            .unwrap();
        let prefixes = |p: &str| -> Vec<String> {
            c.child_snapshots("releases", p)
                .unwrap()
                .into_iter()
                .map(|s| s.prefix)
                .collect()
        };
        assert_eq!(prefixes(""), ["a/", "b/"]);
        assert_eq!(prefixes("a/"), ["a/y/"]);
        let a = c.snapshot("releases", "a/").unwrap().unwrap();
        assert_eq!(
            (a.totals.original_bytes, a.estimated, a.run_id),
            (400, true, 3)
        );
        let root = c.snapshot("releases", "").unwrap().unwrap();
        assert_eq!(
            (root.totals.passthrough_count, root.run_id),
            (3, 1),
            "the parent stays"
        );
        assert!(c.snapshot("releases", "a/x/").unwrap().is_none());
        let buckets: Vec<String> = c
            .bucket_snapshots()
            .unwrap()
            .into_iter()
            .map(|(b, _)| b)
            .collect();
        assert_eq!(buckets, ["downloads", "releases"]);
    }

    /// DeleteBucket drops the snapshots with the row.
    #[test]
    fn forget_drops_the_snapshots() {
        let c = Census::in_memory().unwrap();
        let rows = [
            (String::new(), totals(1, 1, 1), false),
            ("a/".to_string(), totals(1, 1, 1), false),
        ];
        c.save_snapshots("releases", &measured("", &rows, 1))
            .unwrap();
        c.forget("releases").unwrap();
        assert!(c.snapshot("releases", "").unwrap().is_none());
        assert!(c.child_snapshots("releases", "").unwrap().is_empty());
    }
}
