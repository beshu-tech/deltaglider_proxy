// SPDX-License-Identifier: BUSL-1.1

//! The kept results of `scan` jobs: one row per bucket and what the scan
//! collects, written by the scan's own run when it completes. Run rows
//! are pruned by retention; the result stays until the next completed scan
//! of the same bucket replaces it.

use rusqlite::{params, OptionalExtension};

use super::{ConfigDbError, JobStore};

/// The kept result of one bucket's newest completed scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanResultRow {
    pub bucket: String,
    /// The scan run that wrote it.
    pub run_id: i64,
    pub completed_at: i64,
    pub result_json: String,
}

impl JobStore<'_> {
    /// The kept `what` result of `bucket`.
    pub fn scan_result(
        &self,
        bucket: &str,
        what: &str,
    ) -> Result<Option<ScanResultRow>, ConfigDbError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT bucket, run_id, completed_at, result_json FROM scan_results
                  WHERE bucket = ?1 AND what = ?2",
                params![bucket, what],
                row_to_result,
            )
            .optional()?)
    }

    /// Every kept `what` result, by bucket name.
    pub fn scan_results(&self, what: &str) -> Result<Vec<ScanResultRow>, ConfigDbError> {
        let mut stmt = self.conn().prepare(
            "SELECT bucket, run_id, completed_at, result_json FROM scan_results
              WHERE what = ? ORDER BY bucket",
        )?;
        let rows = stmt
            .query_map(params![what], row_to_result)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Keep the result of scan run `run_id` as `bucket`'s `what` result.
    pub fn scan_result_save(
        &self,
        bucket: &str,
        what: &str,
        run_id: i64,
        completed_at: i64,
        result_json: &str,
    ) -> Result<(), ConfigDbError> {
        self.conn().execute(
            "INSERT INTO scan_results (bucket, what, run_id, completed_at, result_json)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(bucket, what) DO UPDATE SET
                run_id = ?3, completed_at = ?4, result_json = ?5",
            params![bucket, what, run_id, completed_at, result_json],
        )?;
        Ok(())
    }
}

fn row_to_result(r: &rusqlite::Row<'_>) -> rusqlite::Result<ScanResultRow> {
    Ok(ScanResultRow {
        bucket: r.get(0)?,
        run_id: r.get(1)?,
        completed_at: r.get(2)?,
        result_json: r.get(3)?,
    })
}
