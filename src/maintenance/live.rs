// SPDX-License-Identifier: BUSL-1.1

//! Progress that a job row has no column for: the objects that a migrate's
//! verify phase checked so far, and the object count that a background count
//! made before the walk saved its first page. In process memory only (the jobs DB and the
//! worker are node-local, so the node that serves `GET /jobs` runs the
//! job); a restart loses it, and the verify percent starts again from its
//! phase floor.

use std::collections::HashMap;
use std::sync::LazyLock;

use crate::config_db::job_store::JobRun;

/// (job id, created_at): ids restart at 1 in every in-memory test DB.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct JobKey(i64, i64);

impl JobKey {
    pub(crate) fn of(job: &JobRun) -> Self {
        Self(job.id, job.created_at)
    }
}

static TOTALS: LazyLock<parking_lot::Mutex<HashMap<JobKey, i64>>> = LazyLock::new(Default::default);

/// The background count of `job` ended: it will reach `n` objects.
pub(crate) fn set_total(job: JobKey, n: i64) {
    TOTALS.lock().insert(job, n);
}

/// Forget the count of `job` (the count stopped).
pub(crate) fn clear_total(job: JobKey) {
    TOTALS.lock().remove(&job);
}

/// The objects that `job` will reach: its saved total, else the count that
/// ended before the first save (the count and the walk run on this node).
pub fn total_of(job: &JobRun) -> Option<i64> {
    job.counters
        .total
        .or_else(|| TOTALS.lock().get(&JobKey::of(job)).copied())
}

static VERIFIED: LazyLock<parking_lot::Mutex<HashMap<JobKey, i64>>> =
    LazyLock::new(Default::default);

fn key(job: &JobRun) -> JobKey {
    JobKey::of(job)
}

/// The verify phase of `job` checked `n` objects so far.
pub(crate) fn set_verified(job: &JobRun, n: i64) {
    VERIFIED.lock().insert(key(job), n);
}

/// The objects that the verify phase of `job` checked, if it runs here.
pub fn verified(job: &JobRun) -> Option<i64> {
    VERIFIED.lock().get(&key(job)).copied()
}

/// Forget `job` (its verify phase ended).
pub(crate) fn clear(job: &JobRun) {
    VERIFIED.lock().remove(&key(job));
}
