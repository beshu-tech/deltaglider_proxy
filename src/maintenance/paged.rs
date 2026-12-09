// SPDX-License-Identifier: BUSL-1.1

//! THE paged phase loop of the maintenance kinds: reencrypt and backfill
//! (`counting`, `objects`) and migrate (`copy`, `verify`, the mirror prune).
//!
//! Each kind used to re-carry the same loop around [`Pager`]: cancel check,
//! list, poison-token restart, per-object shutdown check, save, heartbeat,
//! page-budget refusal. Each copy forgot one of them. [`paged_phase`] owns
//! the loop; a phase supplies only a [`PageStep`] (which bucket it lists,
//! what it does per object, how it saves progress).

use std::sync::Arc;

use futures::StreamExt;
use tracing::warn;

use crate::job_loop::{list_retry_delay, ListFailure, Pager, LIST_ATTEMPTS};

use super::worker::Holder;
use crate::config_db::job_store::JobRun;
use crate::jobs::{stop_if_shutting_down, Stop};

/// Objects of one page that a phase works on at the same time. One object
/// costs several round trips (HEADs, a GET, a PUT), so one at a time made
/// a 100,000-object job last days. The cursor stays at the page boundary:
/// a page is saved only after every object of it ended.
pub(crate) const PAGE_CONCURRENCY: usize = 4;

/// The job a phase runs for.
#[derive(Clone, Copy)]
pub(crate) struct JobCtx<'a> {
    pub holder: Holder<'a>,
    pub job: &'a JobRun,
}

/// A paged phase also checks for a cancel, and saves its counters, every
/// this many objects, not only once per 1000-object page: a page of large
/// objects can take minutes.
pub(crate) const CANCEL_CHECK_EVERY: usize = 20;

/// The object count of a bucket, made by a listing that runs NEXT TO a
/// phase's walk: the walk starts at once, and its progress turns
/// determinate when the count ends (one more listing of the bucket, about
/// 1% of the requests of a walk that reads every object). A failed count
/// stays unknown. The count stops with the struct.
pub(crate) struct BackgroundCount {
    counted: Arc<std::sync::atomic::AtomicI64>,
    task: tokio::task::JoinHandle<()>,
}

impl BackgroundCount {
    /// Count the objects (keys that end in `/` excluded, as the walk skips
    /// them) of `bucket`.
    pub(crate) fn spawn(engine: Arc<crate::deltaglider::DynEngine>, bucket: String) -> Self {
        let counted = Arc::new(std::sync::atomic::AtomicI64::new(-1));
        let out = counted.clone();
        let task = tokio::spawn(async move {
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
                        return;
                    }
                }
            }
        });
        Self { counted, task }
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
    }
}

/// One listing page, reduced to what the loop needs.
pub(crate) struct KeyPage {
    pub keys: Vec<String>,
    pub is_truncated: bool,
    pub next_token: Option<String>,
}

impl From<crate::deltaglider::ListObjectsPage> for KeyPage {
    fn from(p: crate::deltaglider::ListObjectsPage) -> Self {
        Self {
            // THE skip rule of every job lister (migrate copy, verify and
            // prune; re-encrypt; backfill): the capability probe's own keys
            // are no objects of the bucket, and the engine refuses to store them.
            keys: p
                .objects
                .into_iter()
                .map(|(k, _)| k)
                .filter(|k| !crate::coordination::cas_probe::is_probe_key(k))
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

/// A page listing that failed: what the failure means for the loop, and
/// the text that becomes the job's error when the listing does not recover.
#[derive(Debug)]
pub(crate) struct ListError {
    pub failure: ListFailure,
    pub message: String,
}

impl ListError {
    /// `"{context}: {e}"`, classed by the engine error.
    pub(crate) fn engine(context: &str, e: &crate::deltaglider::EngineError) -> Self {
        Self {
            failure: ListFailure::of(e),
            message: format!("{context}: {e}"),
        }
    }
}

/// The phase-specific part of a paged phase.
pub(crate) trait PageStep {
    /// What the work on one object ended in.
    type Done;
    /// Before each page's listing: re-read what a config apply can change.
    async fn begin_page(&mut self) -> Result<(), Stop> {
        Ok(())
    }
    /// List one page.
    async fn list(&mut self, token: Option<&str>) -> Result<KeyPage, ListError>;
    /// The resume token was refused: the phase restarts at page 0.
    fn on_restart(&mut self) {}
    /// Save the progress with `token` as the resume cursor.
    async fn save(&mut self, token: Option<&str>) -> Result<(), Stop>;
    /// Every [`PhaseSpec::cancel_every`] objects, before the cancel check.
    /// `page_token` is the cursor of the page in progress.
    async fn mid_page(&mut self, _page_token: Option<&str>) -> Result<(), Stop> {
        Ok(())
    }
    /// The work on one user object (keys that end in `/` are skipped). Up
    /// to [`PhaseSpec::concurrency`] objects run at once, so it only reads
    /// the step: [`PageStep::settle`] records the outcome.
    async fn object(&self, key: &str) -> Self::Done;
    /// `true` when `done` stops the phase: no further object of the page
    /// starts.
    fn stops(_done: &Self::Done) -> bool {
        false
    }
    /// Record one object's outcome (counters, failure rows), in key order.
    /// An `Err` stops the phase.
    async fn settle(&mut self, key: &str, done: Self::Done) -> Result<(), Stop>;
    /// After the last object of a page, before its save.
    async fn end_page(&mut self) -> Result<(), Stop> {
        Ok(())
    }
    /// Why no further object may start now (a phase that STORES bytes while
    /// the disk it writes to is at level critical): the phase defers, and
    /// the objects in flight end. Asked before EACH object. A phase that
    /// stores nothing keeps the default.
    fn refused(&self) -> Option<String> {
        None
    }
}

/// How one paged phase runs.
pub(crate) struct PhaseSpec<'a> {
    /// Names the phase in the logs.
    pub phase: &'a str,
    /// The saved cursor: `Some` only when the job was persisted IN this
    /// phase (a fresh transition from the phase before starts at page 0).
    pub resume: Option<String>,
    /// Also check for a cancel every this many objects of a page.
    pub cancel_every: Option<usize>,
    /// The job's error when the page budget runs out with pages pending:
    /// falling through would report the phase done with its tail unseen.
    pub budget_exhausted: &'a str,
    /// Objects of a page in flight at once ([`PAGE_CONCURRENCY`]).
    pub concurrency: usize,
}

/// Run one paged phase to its end. Per page: cancel check, backend-health
/// check, [`PageStep::begin_page`], list, then the objects (a chunk of
/// [`PhaseSpec::cancel_every`] at a time, [`PhaseSpec::concurrency`] in
/// flight), then save and heartbeat.
///
/// A listing that fails transiently (a timeout, a 5xx, a throttle) is sent
/// again with the SAME token, [`LIST_ATTEMPTS`] times with a growing pause.
/// Only a refused token on the first page of a resumed phase restarts the
/// phase from page 0 (and saves the clean cursor, so a crash mid-retry does
/// not re-poison it): engine tokens are keys, and a timeout says nothing
/// about them. Restarting on any error threw away hours of progress.
pub(crate) async fn paged_phase<S: PageStep>(
    ctx: JobCtx<'_>,
    spec: PhaseSpec<'_>,
    step: &mut S,
) -> Result<(), Stop> {
    let mut pager = Pager::resuming(spec.resume);
    'pages: while pager.begin_page().is_some() {
        ctx.holder.check().await?;
        ctx.holder.check_backend()?;
        step.begin_page().await?;
        let mut attempt = 0u32;
        let page = loop {
            let e = match step.list(pager.token()).await {
                Ok(p) => break p,
                Err(e) => e,
            };
            attempt += 1;
            if let Some(pause) = list_retry_delay(e.failure, attempt) {
                warn!(
                    "maintenance: job #{} {} listing failed ({}); listing the same page \
                     again ({attempt}/{LIST_ATTEMPTS})",
                    ctx.job.id, spec.phase, e.message
                );
                tokio::time::sleep(pause).await;
                continue;
            }
            if pager.restarts_on(e.failure) {
                warn!(
                    "maintenance: job #{} {} resume token rejected ({}); restarting phase fresh",
                    ctx.job.id, spec.phase, e.message
                );
                pager.restart_fresh();
                step.on_restart();
                step.save(None).await?;
                continue 'pages;
            }
            return Err(match e.failure {
                ListFailure::Transient => Stop::FailedTransient(e.message),
                _ => Stop::Failed(e.message),
            });
        };
        let keys: Vec<&str> = page
            .keys
            .iter()
            .map(String::as_str)
            .filter(|k| !k.ends_with('/'))
            .collect();
        let chunk = spec.cancel_every.unwrap_or(usize::MAX).max(1);
        for (i, part) in keys.chunks(chunk).enumerate() {
            if i > 0 {
                step.mid_page(pager.token()).await?;
                ctx.holder.check().await?;
            }
            run_objects(step, part, spec.concurrency).await?;
        }
        // A gate that closed during the page (a backend, or the encryption
        // witness refusing writes) defers the job BEFORE the page is saved:
        // the objects it refused are done again on resume, never skipped.
        ctx.holder.check_backend()?;
        step.end_page().await?;
        let more = pager.advance(page.is_truncated, page.next_token);
        step.save(pager.token()).await?;
        ctx.holder.check().await?;
        if !more {
            break;
        }
    }
    if pager.truncated_by_page_budget() {
        return Err(spec.budget_exhausted.into());
    }
    Ok(())
}

/// Test seam (`DGP_TEST_MAINTENANCE_OBJECT_STALL_MS`, debug builds only):
/// hold each object of every paged phase (and each page of a delete job),
/// so a test can send requests while the job is still running. Off in
/// production.
pub(crate) async fn object_stall() {
    let ms = crate::config::test_seams::test_seams().maintenance_object_stall_ms;
    if ms > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
    }
}

/// The objects `keys`, `concurrency` at a time, then their outcomes
/// settled in key order. An object starts only while the process does not
/// shut down and no earlier outcome stopped the phase (a graceful stop
/// waits for the objects in flight only).
async fn run_objects<S: PageStep>(
    step: &mut S,
    keys: &[&str],
    concurrency: usize,
) -> Result<(), Stop> {
    let mut outcomes: Vec<S::Done> = Vec::with_capacity(keys.len());
    let mut refused: Option<String> = None;
    {
        let step: &S = step;
        let mut next = keys.iter();
        let mut in_flight = futures::stream::FuturesOrdered::new();
        let mut stopped = false;
        loop {
            while !stopped
                && in_flight.len() < concurrency.max(1)
                && !crate::shutdown::is_shutting_down()
            {
                // The disk gate of a phase that stores bytes, per object.
                if next.len() > 0 {
                    if let Some(why) = step.refused() {
                        refused = Some(why);
                        stopped = true;
                        break;
                    }
                }
                let Some(key) = next.next() else { break };
                in_flight.push_back(async move {
                    object_stall().await;
                    step.object(key).await
                });
            }
            let Some(done) = in_flight.next().await else {
                break;
            };
            stopped |= S::stops(&done);
            outcomes.push(done);
        }
    }
    let started = outcomes.len();
    for (key, done) in keys.iter().zip(outcomes) {
        step.settle(key, done).await?;
    }
    if started < keys.len() {
        stop_if_shutting_down()?;
        if let Some(why) = refused {
            return Err(Stop::Deferred(why));
        }
        return Err(Stop::Failed(format!(
            "the phase stopped before '{}'",
            keys[started]
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config_db::job_store::current_unix_seconds;
    use crate::config_db::JobsDb;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::Mutex;

    /// A phase over canned pages that records what the loop asked of it.
    #[derive(Default)]
    struct Fake {
        /// token → page (`None` = the first page).
        pages: std::collections::HashMap<Option<String>, KeyPage>,
        /// token → (failure, how many more listings of it fail).
        fail: std::sync::Mutex<std::collections::HashMap<String, (ListFailure, u32)>>,
        log: std::sync::Mutex<Vec<String>>,
        /// Each object takes this long.
        object_ms: u64,
        /// The object whose outcome stops the phase.
        stop_at: Option<&'static str>,
        /// A phase that stores bytes: no object starts once this many ran
        /// (the disk of its bucket turned critical); `None`: never.
        refuse_after: Option<usize>,
        /// Set by the object that makes the disk critical.
        disk_critical: std::sync::atomic::AtomicBool,
        in_flight: AtomicUsize,
        peak: AtomicUsize,
        /// The lease that the first save loses (a refused renewal).
        lose_on_save: Option<tokio::sync::watch::Sender<bool>>,
    }

    impl Fake {
        fn log(&self) -> Vec<String> {
            self.log.lock().unwrap().clone()
        }
        fn push(&self, line: String) {
            self.log.lock().unwrap().push(line);
        }
        fn fail_listing(&self, token: &str, failure: ListFailure, times: u32) {
            self.fail
                .lock()
                .unwrap()
                .insert(token.to_string(), (failure, times));
        }
    }

    fn page(keys: &[&str], next: Option<&str>) -> KeyPage {
        KeyPage {
            keys: keys.iter().map(|k| k.to_string()).collect(),
            is_truncated: next.is_some(),
            next_token: next.map(str::to_string),
        }
    }

    impl PageStep for Fake {
        /// `false`: this object's outcome stops the phase.
        type Done = bool;

        async fn list(&mut self, token: Option<&str>) -> Result<KeyPage, ListError> {
            self.push(format!("list {token:?}"));
            if let Some((failure, left)) = self
                .fail
                .lock()
                .unwrap()
                .get_mut(token.unwrap_or(""))
                .filter(|(_, left)| *left > 0)
            {
                *left -= 1;
                return Err(ListError {
                    failure: *failure,
                    message: format!("{failure:?}"),
                });
            }
            let p = &self.pages[&token.map(str::to_string)];
            Ok(KeyPage {
                keys: p.keys.clone(),
                is_truncated: p.is_truncated,
                next_token: p.next_token.clone(),
            })
        }
        fn on_restart(&mut self) {
            self.push("restart".into());
        }
        async fn save(&mut self, token: Option<&str>) -> Result<(), Stop> {
            self.push(format!("save {token:?}"));
            if let Some(lease) = &self.lose_on_save {
                let _ = lease.send(false);
            }
            Ok(())
        }
        async fn mid_page(&mut self, token: Option<&str>) -> Result<(), Stop> {
            self.push(format!("mid {token:?}"));
            Ok(())
        }
        fn refused(&self) -> Option<String> {
            self.disk_critical
                .load(Ordering::SeqCst)
                .then(|| "the disk is critical".to_string())
        }
        async fn object(&self, key: &str) -> bool {
            let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(now, Ordering::SeqCst);
            if self.object_ms > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(self.object_ms)).await;
            }
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            self.push(format!("ran {key}"));
            let ran = self.log().iter().filter(|l| l.starts_with("ran ")).count();
            if self.refuse_after.is_some_and(|n| ran >= n) {
                self.disk_critical.store(true, Ordering::SeqCst);
            }
            self.stop_at != Some(key)
        }
        fn stops(done: &bool) -> bool {
            !*done
        }
        async fn settle(&mut self, key: &str, done: bool) -> Result<(), Stop> {
            self.push(format!("obj {key}"));
            if done {
                Ok(())
            } else {
                Err(Stop::Failed(format!("{key} failed")))
            }
        }
    }

    /// The loop's log without the `ran` lines (their order across
    /// concurrent objects is not fixed).
    fn settled(f: &Fake) -> Vec<String> {
        f.log()
            .into_iter()
            .filter(|l| !l.starts_with("ran "))
            .collect()
    }

    fn claimed(db: &JobsDb) -> JobRun {
        let id = db
            .jobs()
            .oneoff_create("reencrypt", "b", "objects", None, "admin", 1)
            .unwrap()
            .unwrap();
        db.jobs()
            .oneoff_claim_next(None, "inst", current_unix_seconds(), 60)
            .unwrap()
            .unwrap();
        db.jobs().run(id).unwrap().unwrap()
    }

    fn spec(resume: Option<&str>, cancel_every: Option<usize>) -> PhaseSpec<'static> {
        PhaseSpec {
            phase: "objects",
            resume: resume.map(str::to_string),
            cancel_every,
            budget_exhausted: "budget",
            concurrency: PAGE_CONCURRENCY,
        }
    }

    fn two_pages() -> Fake {
        let mut f = Fake::default();
        f.pages.insert(None, page(&["a", "dir/", "b"], Some("b")));
        f.pages.insert(Some("b".into()), page(&["c"], None));
        f
    }

    struct Db {
        db: Arc<Mutex<JobsDb>>,
        job: JobRun,
        control: crate::jobs::Control,
    }

    fn db() -> Db {
        db_with(crate::background::LeaseAlive::always())
    }

    fn db_with(lease: crate::background::LeaseAlive) -> Db {
        let db = JobsDb::in_memory("t").unwrap();
        let job = claimed(&db);
        let db = Arc::new(Mutex::new(db));
        Db {
            control: crate::jobs::Control::of_run(db.clone(), job.id, lease),
            db,
            job,
        }
    }

    impl Db {
        fn ctx(&self) -> JobCtx<'_> {
            JobCtx {
                holder: Holder {
                    control: Some(&self.control),
                    ..Holder::test("inst")
                },
                job: &self.job,
            }
        }
    }

    /// A phase that stores bytes defers while its disk is critical: no object
    /// starts after the refusal (asked before EACH object), the objects that
    /// ran are settled, and the page is NOT saved (they are done again on
    /// resume). A phase that stores nothing keeps its default and finishes.
    #[tokio::test]
    async fn a_phase_that_stores_defers_before_the_next_object_and_saves_no_cursor() {
        let d = db();
        let mut f = two_pages();
        f.refuse_after = Some(1);
        let one_at_a_time = PhaseSpec {
            concurrency: 1,
            ..spec(None, None)
        };
        let err = paged_phase(d.ctx(), one_at_a_time, &mut f)
            .await
            .unwrap_err();
        assert_eq!(err, Stop::Deferred("the disk is critical".into()));
        let log = settled(&f);
        assert!(log.contains(&"obj a".to_string()), "{log:?}");
        assert!(
            !log.contains(&"obj b".to_string()),
            "b never started: {log:?}"
        );
        assert!(
            !log.iter().any(|l| l.starts_with("save ")),
            "the page is not saved: {log:?}"
        );
        // Several in flight: the ones started finish, none starts after (the
        // next page asks again before its first object).
        let mut f = two_pages();
        f.object_ms = 20;
        f.refuse_after = Some(2);
        let err = paged_phase(d.ctx(), spec(None, None), &mut f)
            .await
            .unwrap_err();
        assert!(matches!(err, Stop::Deferred(_)), "{err:?}");
        assert!(!f.log().contains(&"ran c".to_string()));
        // No refusal: the phase runs to its end.
        let mut f = two_pages();
        paged_phase(d.ctx(), spec(None, None), &mut f)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn walks_every_page_skips_dirs_and_saves_each_cursor() {
        let d = db();
        let mut f = two_pages();
        paged_phase(d.ctx(), spec(None, None), &mut f)
            .await
            .unwrap();
        assert_eq!(
            settled(&f),
            [
                "list None",
                "obj a",
                "obj b",
                "save Some(\"b\")",
                "list Some(\"b\")",
                "obj c",
                "save None",
            ]
        );
    }

    /// A refused token (an InvalidArgument / not-found class error) on the
    /// first page of a resumed phase restarts it at page 0.
    #[tokio::test]
    async fn a_refused_resume_token_restarts_at_page_zero_and_saves_first() {
        let d = db();
        let mut f = two_pages();
        f.fail_listing("stale", ListFailure::Token, u32::MAX);
        paged_phase(d.ctx(), spec(Some("stale"), None), &mut f)
            .await
            .unwrap();
        assert_eq!(
            &settled(&f)[..4],
            ["list Some(\"stale\")", "restart", "save None", "list None"]
        );
        // A later page with a refused listing is a job error, not a restart.
        let mut f = two_pages();
        f.fail_listing("b", ListFailure::Token, u32::MAX);
        let err = paged_phase(d.ctx(), spec(None, None), &mut f)
            .await
            .unwrap_err();
        assert_eq!(err, Stop::Failed("Token".into()));
    }

    /// jobs-14: a timeout on the first page of a resumed phase is not the
    /// token's fault (engine tokens are keys). The page is listed again with
    /// the same token; the phase used to restart from page 0 and redo every
    /// page before the cursor.
    #[tokio::test]
    async fn a_transient_listing_error_is_retried_with_the_same_token() {
        let d = db();
        let mut f = two_pages();
        f.fail_listing("b", ListFailure::Transient, 1);
        paged_phase(d.ctx(), spec(Some("b"), None), &mut f)
            .await
            .unwrap();
        assert_eq!(
            settled(&f),
            ["list Some(\"b\")", "list Some(\"b\")", "obj c", "save None"],
            "the same page is listed again, nothing restarts"
        );
        // A later page is retried the same way, and so is a fatal error not.
        let mut f = two_pages();
        f.fail_listing("b", ListFailure::Transient, 2);
        paged_phase(d.ctx(), spec(None, None), &mut f)
            .await
            .unwrap();
        assert_eq!(
            settled(&f)
                .iter()
                .filter(|l| *l == "list Some(\"b\")")
                .count(),
            3
        );
        let mut f = two_pages();
        f.fail_listing("b", ListFailure::Fatal, 1);
        let err = paged_phase(d.ctx(), spec(Some("b"), None), &mut f)
            .await
            .unwrap_err();
        assert_eq!(err, Stop::Failed("Fatal".into()));
        assert!(!f.log().contains(&"restart".to_string()), "{:?}", f.log());
    }

    /// A listing that keeps failing transiently fails the phase as
    /// TRANSIENT (a migrate then keeps its staged copies), after
    /// `LIST_ATTEMPTS` listings of the same page.
    #[tokio::test]
    async fn a_listing_that_keeps_failing_transiently_fails_as_transient() {
        let d = db();
        let mut f = two_pages();
        f.fail_listing("", ListFailure::Transient, u32::MAX);
        let err = paged_phase(d.ctx(), spec(None, None), &mut f)
            .await
            .unwrap_err();
        assert_eq!(err, Stop::FailedTransient("Transient".into()));
        assert_eq!(f.log().len(), LIST_ATTEMPTS as usize, "{:?}", f.log());
    }

    /// jobs-17: the objects of a page run `concurrency` at a time; their
    /// outcomes are still settled in key order, and the page is saved after
    /// all of them.
    #[tokio::test]
    async fn a_page_runs_its_objects_four_at_a_time() {
        let d = db();
        let mut f = Fake {
            object_ms: 30,
            ..Fake::default()
        };
        let keys = ["k0", "k1", "k2", "k3", "k4", "k5", "k6", "k7"];
        f.pages.insert(None, page(&keys, None));
        paged_phase(d.ctx(), spec(None, None), &mut f)
            .await
            .unwrap();
        assert_eq!(f.peak.load(Ordering::SeqCst), PAGE_CONCURRENCY);
        let mut want: Vec<String> = vec!["list None".into()];
        want.extend(keys.iter().map(|k| format!("obj {k}")));
        want.push("save None".into());
        assert_eq!(settled(&f), want);
    }

    /// An outcome that stops the phase starts no further object, and the
    /// objects before it are settled.
    #[tokio::test]
    async fn an_object_that_stops_the_phase_starts_no_more_objects() {
        let d = db();
        let mut f = Fake {
            stop_at: Some("k1"),
            ..Fake::default()
        };
        let keys: Vec<String> = (0..12).map(|i| format!("k{i}")).collect();
        let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
        f.pages.insert(None, page(&keys, None));
        let mut s = spec(None, None);
        s.concurrency = 1;
        let err = paged_phase(d.ctx(), s, &mut f).await.unwrap_err();
        assert_eq!(err, Stop::Failed("k1 failed".into()));
        assert_eq!(settled(&f), ["list None", "obj k0", "obj k1"]);
        assert_eq!(
            f.log().iter().filter(|l| l.starts_with("ran ")).count(),
            2,
            "{:?}",
            f.log()
        );
    }

    #[tokio::test]
    async fn mid_page_runs_before_the_cancel_check_and_a_cancel_stops_the_phase() {
        let d = db();
        let mut f = Fake::default();
        f.pages.insert(None, page(&["a", "b", "c"], None));
        paged_phase(d.ctx(), spec(None, Some(2)), &mut f)
            .await
            .unwrap();
        assert_eq!(
            settled(&f),
            [
                "list None",
                "obj a",
                "obj b",
                "mid None",
                "obj c",
                "save None"
            ]
        );

        d.db.lock()
            .await
            .jobs()
            .oneoff_request_cancel(d.job.id)
            .unwrap();
        let mut f = two_pages();
        assert_eq!(
            paged_phase(d.ctx(), spec(None, None), &mut f).await,
            Err(Stop::Cancelled)
        );
        assert!(f.log().is_empty(), "nothing listed after a cancel");
    }

    #[tokio::test]
    async fn a_refused_renewal_stops_the_phase_after_the_save() {
        let (lease, alive) = crate::background::LeaseAlive::manual();
        let d = db_with(alive);
        let mut f = two_pages();
        f.lose_on_save = Some(lease);
        assert_eq!(
            paged_phase(d.ctx(), spec(None, None), &mut f).await,
            Err(Stop::LeaseLost)
        );
        assert_eq!(f.log().last().unwrap(), "save Some(\"b\")");
    }

    #[tokio::test]
    async fn the_page_budget_is_a_job_error() {
        let d = db();
        // A token loop: every page points at itself.
        let mut f = Fake::default();
        f.pages.insert(None, page(&["a"], Some("t")));
        f.pages.insert(Some("t".into()), page(&["a"], Some("t")));
        assert_eq!(
            paged_phase(d.ctx(), spec(None, None), &mut f).await,
            Err(Stop::Failed("budget".into()))
        );
    }
}
