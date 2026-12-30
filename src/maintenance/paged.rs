// SPDX-License-Identifier: BUSL-1.1

//! What the maintenance phases (re-encrypt, backfill, migrate) share on top
//! of the walk driver ([`crate::jobs::ObjectWalk`]): the job listers, the
//! object count next to a walk, and the walk of one phase of a job.

use std::sync::Arc;

use crate::jobs::{ListError, ObjectWalk, OnBudget, Page};

use super::worker::Holder;

/// Objects of one page that a phase works on at the same time. One object
/// costs several round trips (HEADs, a GET, a PUT), so one at a time made
/// a 100,000-object job last days. The cursor stays at the page boundary:
/// a page is saved only after every object of it ended.
pub(crate) const PAGE_CONCURRENCY: usize = 4;

/// A paged phase also checks for a cancel, and saves its counters, every
/// this many objects, not only once per 1000-object page: a page of large
/// objects can take minutes.
pub(crate) const CANCEL_CHECK_EVERY: usize = 20;

/// A page of object keys.
pub(crate) type KeyPage = Page<String>;

/// The walk of one phase of a job: the job's control and backend gate, a
/// stop check (and a save) every [`CANCEL_CHECK_EVERY`] objects,
/// [`PAGE_CONCURRENCY`] objects at once, and a page budget that fails the
/// phase with `budget_exhausted` (falling through would report the phase
/// done with its tail unseen). `resume`: the cursor saved IN this phase.
pub(crate) fn phase_walk<'a>(
    holder: &'a Holder<'a>,
    name: &'a str,
    resume: Option<String>,
    budget_exhausted: &'a str,
) -> ObjectWalk<'a> {
    ObjectWalk {
        control: holder.control,
        gate: Some(holder),
        resume,
        check_every: Some(CANCEL_CHECK_EVERY),
        concurrency: PAGE_CONCURRENCY,
        stall_ms: object_stall_ms(),
        ..ObjectWalk::new(name, OnBudget::Fail(budget_exhausted))
    }
}

/// The object count of a bucket, made by a listing that runs NEXT TO a
/// phase's walk: the walk starts at once, and its progress turns
/// determinate when the count ends (one more listing of the bucket, about
/// 1% of the requests of a walk that reads every object). A failed count
/// stays unknown. The count stops with the struct.
pub(crate) struct BackgroundCount {
    counted: Arc<std::sync::atomic::AtomicI64>,
    task: tokio::task::JoinHandle<()>,
    job: super::live::JobKey,
}

impl BackgroundCount {
    /// Count the objects (keys that end in `/` excluded, as the walk skips
    /// them) of `bucket`. The count of `job` shows in its row at once
    /// (`live::total_of`), not at the walk's next save.
    pub(crate) fn spawn(
        engine: Arc<crate::deltaglider::DynEngine>,
        bucket: String,
        job: super::live::JobKey,
    ) -> Self {
        let counted = Arc::new(std::sync::atomic::AtomicI64::new(-1));
        let out = counted.clone();
        // The count lists where the job's requests go (its bucket pin).
        let pin = crate::storage::routing::current_pin();
        let task = tokio::spawn(crate::storage::routing::pinned_to(pin, async move {
            let mut n = 0i64;
            let mut token: Option<String> = None;
            for _ in 0..crate::job_loop::MAX_JOB_PAGES {
                let page = match engine
                    .list_job_page(&bucket, super::worker::PAGE_SIZE, token.as_deref())
                    .await
                {
                    Ok(p) => p.page,
                    Err(e) => {
                        tracing::debug!("maintenance: object count of '{bucket}' failed: {e}");
                        return;
                    }
                };
                n += page
                    .objects
                    .iter()
                    .filter(|(k, _)| !k.ends_with('/'))
                    .count() as i64;
                match page.next_continuation_token {
                    Some(t) if page.is_truncated => token = Some(t),
                    _ => {
                        out.store(n, std::sync::atomic::Ordering::Release);
                        super::live::set_total(job, n);
                        return;
                    }
                }
            }
        }));
        Self { counted, task, job }
    }

    /// The count, once the listing ended.
    pub(crate) fn get(&self) -> Option<i64> {
        let n = self.counted.load(std::sync::atomic::Ordering::Acquire);
        (n >= 0).then_some(n)
    }
}

impl Drop for BackgroundCount {
    fn drop(&mut self) {
        self.task.abort();
        super::live::clear_total(self.job);
    }
}

impl From<crate::deltaglider::ListObjectsPage> for KeyPage {
    fn from(p: crate::deltaglider::ListObjectsPage) -> Self {
        Self {
            // THE skip rule of every job lister (migrate copy, verify and
            // prune; re-encrypt; backfill): the capability probe's own keys
            // are no objects of the bucket, and the engine refuses to store
            // them; a key that ends in `/` is a folder marker, not an object.
            items: p
                .objects
                .into_iter()
                .map(|(k, _)| k)
                .filter(|k| !k.ends_with('/') && !crate::coordination::cas_probe::is_probe_key(k))
                .collect(),
            is_truncated: p.is_truncated,
            next_token: p.next_continuation_token,
        }
    }
}

/// One page of every object of `bucket` for a job
/// ([`crate::deltaglider::DynEngine::list_job_page`]): its keys, the one
/// stored form of each key that the page proved, and the deltaspaces whose
/// reference.bin the page read (`None`: not reported). `context` starts
/// the error text.
pub(crate) async fn list_job_keys(
    engine: &crate::deltaglider::DynEngine,
    bucket: &str,
    token: Option<&str>,
    context: &str,
) -> Result<
    (
        KeyPage,
        crate::deltaglider::ListedPageForms,
        Option<Vec<String>>,
    ),
    ListError,
> {
    engine
        .list_job_page(bucket, super::worker::PAGE_SIZE, token)
        .await
        .map(|p| (KeyPage::from(p.page), p.forms, p.reference_prefixes))
        .map_err(|e| ListError::engine(context, &e))
}

/// Rounds that [`list_job_keys_healing_facts`] gives one page.
const FACTS_HEAL_ROUNDS: usize = 3;

/// [`list_job_keys`], and the listing facts of the page's deltas: the page
/// is completed as a client LIST completes it, which HEADs each delta that
/// has no durable facts and keeps its facts. A round that the backend's
/// HEAD budget cut short is repeated while it makes progress (at most
/// [`FACTS_HEAL_ROUNDS`] times). A foreign `.delta` object without DG
/// metadata has no facts to learn and stays missing; it never fails the
/// job.
pub(crate) async fn list_job_keys_healing_facts(
    engine: &crate::deltaglider::DynEngine,
    bucket: &str,
    token: Option<&str>,
    context: &str,
) -> Result<
    (
        KeyPage,
        crate::deltaglider::ListedPageForms,
        Option<Vec<String>>,
    ),
    ListError,
> {
    let listed = engine
        .list_job_page(bucket, super::worker::PAGE_SIZE, token)
        .await
        .map_err(|e| ListError::engine(context, &e))?;
    let mut missing = usize::MAX;
    for _ in 0..FACTS_HEAL_ROUNDS {
        // A completed page no longer shows the stored size and ETag that
        // name its stored objects: each round completes the listed page.
        let mut round = listed.page.clone();
        engine
            .finish_listed_page_for_client(bucket, &mut round, false)
            .await
            .map_err(|e| ListError::engine(context, &e))?;
        let now = round.facts_missing_keys.len();
        if now == 0 || now >= missing {
            break;
        }
        missing = now;
    }
    Ok((
        KeyPage::from(listed.page),
        listed.forms,
        listed.reference_prefixes,
    ))
}

/// Test seam (`DGP_TEST_MAINTENANCE_OBJECT_STALL_MS`, debug builds only):
/// how long each object of every paged phase (and each page of a delete
/// job or of a verify listing, and a scan once) waits, so a test can send
/// requests while the job is still running.
/// Off in production.
pub(crate) fn object_stall_ms() -> u64 {
    crate::config::test_seams::test_seams().maintenance_object_stall_ms
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A job page holds the objects only: no folder marker, no probe key.
    #[test]
    fn a_job_page_skips_folder_markers_and_probe_keys() {
        let probe = crate::coordination::cas_probe::new_probe_key();
        let meta = |k: &str| {
            crate::types::FileMetadata::fallback(
                k.into(),
                1,
                String::new(),
                chrono::Utc::now(),
                None,
                crate::types::StorageInfo::Passthrough,
            )
        };
        let listed = crate::deltaglider::ListObjectsPage {
            objects: ["a", "dir/", probe.as_str(), "b"]
                .into_iter()
                .map(|k| (k.to_string(), meta(k)))
                .collect(),
            common_prefixes: Vec::new(),
            is_truncated: true,
            next_continuation_token: Some("b".into()),
            facts_missing_keys: Vec::new(),
        };
        let page = KeyPage::from(listed);
        assert_eq!(page.items, ["a", "b"]);
        assert_eq!(
            (page.is_truncated, page.next_token.as_deref()),
            (true, Some("b"))
        );
    }
}
