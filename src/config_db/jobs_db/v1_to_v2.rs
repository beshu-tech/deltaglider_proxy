// SPDX-License-Identifier: BUSL-1.1

//! The jobs DB schema step v1 -> v2: the run tables of each subsystem go,
//! the job spine (`job_rules`, `job_runs`, `job_failures`) comes.
//!
//! The step keeps what an operator set: a rule's pause flag, when it is
//! due, and its lifetime counters. Run history, failure rings, cursors and
//! leases of the old tables are dropped (a replication walk starts again
//! from the top; the copies are idempotent). A one-off job that is still
//! active cannot be carried over (a migrate between its flip and its
//! cleanup would lose its place), so the boot refuses such a file and
//! leaves it as it is.
//!
//! The old table names live only here (and in the config DB's empty v29
//! shells, `config_db::SCHEMA_V29`).

use rusqlite::{Connection, OptionalExtension};

use super::super::ConfigDbError;

/// The run tables of jobs DB v1 that the step drops, children first.
pub(crate) const V1_RUN_TABLES: &[&str] = &[
    "lifecycle_run_counts",
    "lifecycle_failures",
    "lifecycle_run_history",
    "lifecycle_state",
    "replication_failures",
    "replication_run_history",
    "replication_state",
    "maintenance_failures",
    "maintenance_jobs",
    "replication_parity",
];

/// Refuse a v1 file that holds an active one-off job. Reads only: the file
/// stays byte for byte as it is.
pub(super) fn refuse_active_oneoffs(conn: &Connection) -> Result<(), ConfigDbError> {
    let version: i32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if version != 1 {
        return Ok(());
    }
    let has_table: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'maintenance_jobs'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if has_table.is_none() {
        return Ok(());
    }
    let mut stmt = conn.prepare(
        "SELECT id, kind, bucket, status, phase FROM maintenance_jobs
          WHERE status IN ('queued','running','cancelling') ORDER BY id",
    )?;
    let active: Vec<String> = stmt
        .query_map([], |r| {
            Ok(format!(
                "#{} {} on bucket '{}' ({}, phase {})",
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?
        .collect::<Result<_, _>>()?;
    if active.is_empty() {
        return Ok(());
    }
    Err(ConfigDbError::Refused(active_oneoffs_refusal(&active)))
}

/// Pure: the boot error for a v1 jobs DB with active one-off jobs.
pub(crate) fn active_oneoffs_refusal(active: &[String]) -> String {
    format!(
        "the jobs database holds {n} active one-off job(s) of the previous release: {list}. \
         This release keeps jobs in new tables (jobs DB schema v2) and cannot resume a job \
         of the old tables; a migrate between its flip and its cleanup would lose its \
         place. Start the previous release, let these jobs finish (or cancel them in the \
         admin UI under Storage > Jobs), then start this release again. Nothing was \
         changed on disk",
        n = active.len(),
        list = active.join("; ")
    )
}

/// The step, inside the caller's transaction (one commit with the version
/// bump): a power loss before the commit leaves a v1 file.
pub(super) fn step(tx: &Connection) -> Result<(), ConfigDbError> {
    tx.execute_batch(super::SCHEMA_JOB_SPINE)?;
    tx.execute_batch(
        "INSERT INTO job_rules (kind, name, paused, next_due_at, objects_lifetime, bytes_lifetime)
              SELECT 'replication', rule_name, paused, next_due_at,
                     objects_copied_lifetime, bytes_copied_lifetime
                FROM replication_state;
         INSERT INTO job_rules (kind, name, paused, next_due_at, objects_lifetime, bytes_lifetime)
              SELECT 'lifecycle', rule_name, paused, next_due_at,
                     objects_affected_lifetime, bytes_affected_lifetime
                FROM lifecycle_state;",
    )?;
    for t in V1_RUN_TABLES {
        tx.execute_batch(&format!("DROP TABLE IF EXISTS {t};"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
