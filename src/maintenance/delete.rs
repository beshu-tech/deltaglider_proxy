// SPDX-License-Identifier: BUSL-1.1

//! Maintenance job kind **`delete`**: delete a browser selection (some
//! folders and some objects of one bucket) on the server.
//!
//! The browser only starts the job: closing the tab does not stop it, and a
//! restart resumes it from its cursor. Delete jobs run in the parallel
//! worker lane with the other browser jobs, and they do not hold
//! their bucket: they arm no write gate, and other jobs (and other deletes)
//! can run on the same bucket. A job that arms the gate (a re-encryption)
//! makes a running delete wait.
//!
//! Each page lists up to 1,000 keys (`PAGE_KEYS`) of the current folder through
//! the S3 LIST's walk (`crate::iam::listing`), as the principal that
//! started the job sees them, and deletes them through the bulk delete of
//! the admin API (per-key permission check, events, reference reclaim).
//! The principal is checked again on every page: a user who is disabled
//! or loses the permission stops the job.
//!
//! A delayed delete (#216, the Undo of the new interface) is the same job,
//! queued with a `not_before` time: no worker claims it before then, and a
//! cancel in the meantime (Undo) settles it before any key goes. Its keys
//! may carry the ETag the browser saw: an object written again during the
//! wait is kept and counted as changed.

use std::collections::HashSet;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use super::principal::Principal;
use super::worker::{persist, record_failure, Counters, Holder};
use crate::api::admin::objects::{run_bulk_delete, Answered, BulkActor, DeleteResponse};
use crate::api::admin::AdminObjectPath;
use crate::api::handlers::AppState;
use crate::config_db::job_store::JobRun;
use crate::config_db::JobsDb;
use crate::job_loop::ListFailure;
use crate::jobs::{Gate, ListError, ObjectWalk, OnBudget, Page, Stop, WalkStep};

/// Job-kind string as stored in `job_runs.kind`.
pub const KIND: &str = "delete";
/// The one phase of a delete job.
pub const PHASE: &str = "deleting";
/// Keys listed and deleted per page.
const PAGE_KEYS: usize = 1000;
/// The most objects one job may name directly; folders have no limit.
pub const MAX_KEYS: usize = 10_000;
/// The most folders one job may name.
pub const MAX_PREFIXES: usize = 1_000;
/// The longest wait of a delayed delete, in seconds.
pub const MAX_DELAY_SECS: u64 = 60;
/// The failure entry of a key kept because its object changed.
pub const CHANGED_ERROR: &str =
    "changed: the object was written again after the delete was requested, so it was kept";

/// The job row's params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteParams {
    /// Folders, each with its trailing `/`; everything under each goes.
    pub prefixes: Vec<String>,
    /// Objects selected directly.
    pub keys: Vec<String>,
    pub principal: Principal,
    /// The browser's count when the job started: the total until the job
    /// has counted more.
    #[serde(default)]
    pub expected: u64,
    /// The ETag the browser saw, for some of `keys`: such a key goes only
    /// while the object still has it.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub etags: std::collections::BTreeMap<String, String>,
    /// The LastModified the browser saw (unix ms), for some of `keys`: an
    /// object written again with the same bytes has the same ETag, not this.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub modified: std::collections::BTreeMap<String, i64>,
    /// The bucket's LIST shows the backend's LastModified (S3), not `created_at`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub listed_backend_time: bool,
    /// `SessionStore::owner_tag` of the browser session that started the
    /// job: only that session sees the job as its own (notice, Undo).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_session: Option<String>,
    /// The browser's id of the press that started the job: a repeated
    /// start with it gets this job.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

impl DeleteParams {
    /// What the browser saw of each key.
    pub fn seen(&self) -> Seen<'_> {
        Seen {
            etags: &self.etags,
            modified: &self.modified,
            backend_time: self.listed_backend_time,
        }
    }
}

/// What the browser saw of some keys: such a key goes only while the
/// stored object is still that version.
#[derive(Clone, Copy)]
pub struct Seen<'a> {
    pub etags: &'a std::collections::BTreeMap<String, String>,
    pub modified: &'a std::collections::BTreeMap<String, i64>,
    /// The listed times are the backend's LastModified (S3).
    pub backend_time: bool,
}

impl Seen<'static> {
    /// No checks: every key goes.
    pub fn none() -> Self {
        static ETAGS: std::collections::BTreeMap<String, String> =
            std::collections::BTreeMap::new();
        static MODIFIED: std::collections::BTreeMap<String, i64> =
            std::collections::BTreeMap::new();
        Seen {
            etags: &ETAGS,
            modified: &MODIFIED,
            backend_time: false,
        }
    }
}

impl Seen<'_> {
    /// The check of `key`, or None when the browser saw nothing of it.
    pub fn check(&self, key: &str) -> Option<(Option<String>, Option<i64>)> {
        let etag = self.etags.get(key).cloned();
        let modified = self.modified.get(key).copied();
        (etag.is_some() || modified.is_some()).then_some((etag, modified))
    }
}

/// Pure: whether the stored object is the version the browser saw: the
/// same ETag and the same LastModified. A listing shows `created_at` (to
/// the millisecond), or on S3 the backend's LastModified, which a HEAD
/// gives only to the second (`stored_backend_secs`).
pub fn same_version(
    stored_etag: &str,
    stored_modified_ms: i64,
    stored_backend_secs: Option<i64>,
    seen_etag: Option<&str>,
    seen_modified_ms: Option<i64>,
) -> bool {
    seen_etag.is_none_or(|seen| same_etag(stored_etag, seen))
        && seen_modified_ms.is_none_or(|seen| {
            seen == stored_modified_ms || stored_backend_secs == Some(seen.div_euclid(1000))
        })
}

/// Pure: whether a stored ETag is the one the browser saw. Quotes and a
/// weak `W/` mark do not count.
pub fn same_etag(stored: &str, seen: &str) -> bool {
    fn bare(etag: &str) -> &str {
        let etag = etag.trim();
        etag.strip_prefix("W/").unwrap_or(etag).trim_matches('"')
    }
    !bare(seen).is_empty() && bare(stored) == bare(seen)
}

/// Parse the job row's params JSON.
pub fn parse_params(json: &str) -> Result<DeleteParams, String> {
    super::principal::parse_job_params(json, "delete")
}

/// Where the job is: stage 0 is the directly selected objects (`skip` of
/// them done), stage `n` is folder `n - 1` (`after` its last handled key).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    pub stage: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub skip: usize,
    /// Stage 0 only: the keys of the page (by offset from `skip`, as hex bits) that an earlier try
    /// of the page answered. A redo sends none of them: a client may have written one again.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub answered: String,
}

/// The offsets that the hex bits of [`Cursor::answered`] name.
fn answered_offsets(hex: &str) -> HashSet<usize> {
    let bytes: Vec<u8> = (0..hex.len() / 2)
        .filter_map(|i| u8::from_str_radix(hex.get(2 * i..2 * i + 2)?, 16).ok())
        .collect();
    (0..bytes.len() * 8)
        .filter(|o| (bytes[o / 8] >> (o % 8)) & 1 == 1)
        .collect()
}

/// The hex bits of a set of offsets: the inverse of [`answered_offsets`].
fn answered_hex(offsets: &HashSet<usize>) -> String {
    let mut bytes = vec![0u8; offsets.iter().max().map_or(0, |m| m / 8 + 1)];
    for o in offsets {
        bytes[o / 8] |= 1 << (o % 8);
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

impl Cursor {
    /// The saved cursor; a missing or unreadable one starts at the top.
    pub fn parse(token: Option<&str>) -> Self {
        token
            .and_then(|t| serde_json::from_str(t).ok())
            .unwrap_or_default()
    }

    fn token(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

/// What a delete job needs besides the engine: the IAM state (to act as
/// its principal) and the admission chain.
#[derive(Clone)]
pub struct DeleteDeps {
    pub iam: crate::iam::SharedIamState,
    /// The admission chain of now: a job acting as a user meets its per-resource rules.
    pub admission: crate::admission::SharedAdmissionChain,
}

/// One page of keys and the cursor after it; `None` when every stage is done.
async fn next_page(
    state: &Arc<AppState>,
    budget: usize,
    bucket: &str,
    params: &DeleteParams,
    actor: &BulkActor,
    cursor: &Cursor,
) -> Result<Option<(Vec<String>, Cursor)>, ListError> {
    if cursor.stage == 0 {
        let rest = params.keys.get(cursor.skip..).unwrap_or_default();
        let page: Vec<String> = rest.iter().take(PAGE_KEYS).cloned().collect();
        let next = if page.len() < rest.len() {
            Cursor {
                skip: cursor.skip + page.len(),
                ..Cursor::default()
            }
        } else {
            Cursor {
                stage: 1,
                ..Cursor::default()
            }
        };
        return Ok(Some((page, next)));
    }
    let Some(prefix) = params.prefixes.get(cursor.stage - 1) else {
        return Ok(None);
    };
    let engine = state.engine.load();
    let scope = actor.list_scope();
    let (keys, truncated) = crate::iam::listing::list_keys_for_caller(
        &**engine,
        bucket,
        prefix,
        scope.as_ref(),
        actor.rules(),
        cursor.after.as_deref(),
        PAGE_KEYS,
        budget,
    )
    .await
    .map_err(|e| match e {
        crate::iam::listing::ListingError::ScanBudgetSpent => ListError {
            failure: ListFailure::Fatal,
            message: format!(
                "the folder {prefix} holds more objects that {} cannot see than one listing \
                 may read (advanced.filtered_list_max_engine_pages)",
                actor.label()
            ),
        },
        crate::iam::listing::ListingError::Engine(e) => {
            ListError::engine(&format!("listing {bucket}/{prefix} failed"), &e)
        }
    })?;
    let next = match keys.last() {
        Some(last) if truncated => Cursor {
            stage: cursor.stage,
            after: Some(last.clone()),
            ..Cursor::default()
        },
        _ => Cursor {
            stage: cursor.stage + 1,
            ..Cursor::default()
        },
    };
    Ok(Some((keys, next)))
}

/// Pure: whether `cursor` is past every stage: stage 0 (the selected keys) and one stage
/// per folder, so that no page remains to list.
fn past_every_stage(params: &DeleteParams, cursor: &Cursor) -> bool {
    cursor.stage >= 1 && cursor.stage > params.prefixes.len()
}

/// Pure: the total to show. The browser's count, until the job has handled
/// more than that (objects written since the count).
pub fn shown_total(expected: u64, done: i64, failed: i64) -> i64 {
    (expected as i64).max(done + failed)
}

/// Run a delete job to its end, page by page. A cancel, a shutdown, a lost
/// lease or a gated bucket stops it between pages; the cursor saved after
/// each page is where it resumes.
pub(crate) async fn execute_delete_phases(
    config: &crate::config::SharedConfig,
    db: &Arc<Mutex<JobsDb>>,
    state: &Arc<AppState>,
    holder: Holder<'_>,
    job: &JobRun,
) -> Result<(), Stop> {
    let deps = holder
        .deletes
        .ok_or("delete jobs need the worker's parallel lane")?;
    let params = parse_params(job.params.as_deref().unwrap_or("null"))?;
    let gate = DeleteGate {
        holder,
        state,
        bucket: &job.bucket,
    };
    let mut step = DeleteStep {
        config,
        db,
        state,
        deps,
        job,
        params: &params,
        gate: &gate,
        actor: None,
        permit: None,
        budget: 0,
        at: Cursor::parse(job.cursor.as_deref()),
        ended: None,
        c: Counters::of(job),
    };
    // A saved cursor past every stage has no page left: no listing, no principal check.
    if job.cursor.is_some() && past_every_stage(&params, &step.at) {
        return Ok(());
    }
    // The total shows from the start, not after the first page.
    persist_page(db, job, &params, &mut step.c, &step.at).await;
    let name = format!("maintenance: delete job #{}", job.id);
    ObjectWalk {
        control: holder.control,
        gate: Some(&gate),
        resume: job.cursor.clone(),
        // The cursor only moves forward: no page budget.
        max_pages: u32::MAX,
        tries: Some(super::walk_scope(job)),
        ..ObjectWalk::new(&name, OnBudget::Report)
    }
    .run(&mut step)
    .await?;
    Ok(())
}

/// What defers a delete job: a gated backend, or a job that rewrites the
/// bucket (a re-encryption, a migration).
struct DeleteGate<'a> {
    holder: Holder<'a>,
    state: &'a Arc<AppState>,
    bucket: &'a str,
}

impl DeleteGate<'_> {
    /// The page's check, and the admission of its deletes when it passes.
    fn admit(&self) -> Result<crate::maintenance::gate::Admitted, Stop> {
        self.holder.check_backend()?;
        self.state
            .write_gate
            .admit_page(&[(self.bucket, crate::maintenance::gate::WriteKind::FreesSpace)])
            .map_err(|r| Stop::Deferred(r.into_reason()))
    }
}

impl Gate for DeleteGate<'_> {
    fn check(&self) -> Result<(), Stop> {
        self.admit().map(drop)
    }
}

/// A delete job as a walk: a page is one batch of up to [`PAGE_KEYS`]
/// keys, its token the [`Cursor`] of the page.
struct DeleteStep<'a> {
    config: &'a crate::config::SharedConfig,
    db: &'a Arc<Mutex<JobsDb>>,
    state: &'a Arc<AppState>,
    deps: &'a DeleteDeps,
    job: &'a JobRun,
    params: &'a DeleteParams,
    gate: &'a DeleteGate<'a>,
    /// The job's principal, built again before each page.
    actor: Option<BulkActor>,
    /// The page's admission ([`DeleteGate::admit`]), made again before each page.
    permit: Option<crate::maintenance::gate::Admitted>,
    budget: usize,
    /// The cursor of the page in progress.
    at: Cursor,
    /// The cursor past every stage, held by the page that lists the last keys (the walk ends there).
    ended: Option<Cursor>,
    c: Counters,
}

impl WalkStep for DeleteStep<'_> {
    type Item = Vec<AdminObjectPath>;
    type Done = crate::api::admin::objects::DeleteResponse;

    /// The page's token, which names it for the tries of an unanswered backend.
    fn tries_id(&self, _paths: &Self::Item) -> Option<String> {
        Some(self.page_id())
    }

    /// The keys that the backend did not answer for fail now, each with its text.
    fn give_up(mut done: Self::Done, _why: &str) -> Result<Self::Done, Self::Done> {
        for mut f in std::mem::take(&mut done.unanswered) {
            f.error = format!(
                "{} (the backend did not answer in {} tries)",
                f.error,
                crate::jobs::MAX_UNFINISHED_TRIES
            );
            done.failed += 1;
            if done.failures.len() < crate::api::admin::objects::MAX_FAILURE_ENTRIES {
                done.failures.push(f);
            }
        }
        Ok(done)
    }

    /// What a redo cannot find again is kept: in a folder stage a deleted key is gone from the
    /// listing, so it counts now; the answers of selected keys wait for the redo, which does not
    /// send those keys again and counts them once, when the page settles.
    async fn keep_unfinished(&mut self, _paths: &Self::Item, done: Self::Done) -> Result<(), Stop> {
        self.keep(done).await;
        Ok(())
    }

    /// The principal is checked again on every page.
    async fn begin_page(&mut self) -> Result<(), Stop> {
        let iam = self.deps.iam.load();
        let view = self
            .state
            .coordination
            .credential_view(&iam)
            .map_err(|_| Stop::Deferred("the credential store is not ready".into()))?;
        self.actor = Some(
            BulkActor::for_principal(
                view,
                &self.params.principal,
                &self.deps.admission.load_full(),
            )?
            .reporting_refusals(super::worker::refusal_report(self.job)),
        );
        self.budget = self.config.read().await.filtered_list_max_engine_pages;
        self.permit = Some(self.gate.admit()?);
        Ok(())
    }

    async fn list(&mut self, token: Option<&str>) -> Result<Page<Self::Item>, ListError> {
        self.at = Cursor::parse(token);
        let actor = self.actor.as_ref().expect("begin_page built the actor");
        let page = next_page(
            self.state,
            self.budget,
            &self.job.bucket,
            self.params,
            actor,
            &self.at,
        )
        .await?;
        let Some((keys, next)) = page else {
            return Ok(Page {
                items: Vec::new(),
                is_truncated: false,
                next_token: None,
            });
        };
        let paths: Vec<AdminObjectPath> = keys
            .into_iter()
            .filter_map(|k| AdminObjectPath::try_from(k).ok())
            .collect();
        // No page follows the last one, so no principal check judges a page with no work.
        let last = past_every_stage(self.params, &next);
        self.ended = last.then(|| next.clone());
        Ok(Page {
            items: if paths.is_empty() {
                Vec::new()
            } else {
                vec![paths]
            },
            is_truncated: !last,
            next_token: (!last).then(|| next.token()),
        })
    }

    async fn restart(&mut self) -> Result<(), Stop> {
        self.at = Cursor::default();
        persist_page(self.db, self.job, self.params, &mut self.c, &self.at).await;
        Ok(())
    }

    /// The cursor after each page; the last page saves the cursor past every stage.
    async fn save(&mut self, token: Option<&str>) -> Result<(), Stop> {
        let another_page = token.is_some();
        let token = token
            .map(str::to_string)
            .or_else(|| self.ended.take().map(|c| c.token()));
        if let Some(t) = token.as_deref() {
            self.at = Cursor::parse(Some(t));
            persist_page(self.db, self.job, self.params, &mut self.c, &self.at).await;
        }
        if let Some(actor) = &self.actor {
            actor.flush_refusals();
        }
        if another_page {
            // Test seam: the pause between pages, before the next page's principal check.
            let stall = super::paged::object_stall_ms();
            if stall > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(stall)).await;
            }
        }
        Ok(())
    }

    async fn object(&self, paths: &Self::Item) -> Self::Done {
        let actor = self.actor.as_ref().expect("begin_page built the actor");
        let bucket = &self.job.bucket;
        let permit = self.permit.as_ref().expect("begin_page admitted the page");
        let seen = self.params.seen();
        let answered = answered_offsets(&self.at.answered);
        if answered.is_empty() {
            return run_bulk_delete(self.state, permit, bucket, paths, seen, actor, &|_| {}).await;
        }
        let sent: HashSet<&str> = answered
            .iter()
            .filter_map(|o| self.params.keys.get(self.at.skip + o))
            .map(String::as_str)
            .collect();
        let open: Vec<AdminObjectPath> = paths
            .iter()
            .filter(|p| !sent.contains(p.as_str()))
            .cloned()
            .collect();
        run_bulk_delete(self.state, permit, bucket, &open, seen, actor, &|_| {}).await
    }

    fn unfinished(done: &Self::Done) -> Option<String> {
        done.unanswered
            .first()
            .map(|f| format!("delete of '{}' was not answered: {}", f.key, f.error))
    }

    async fn settle(&mut self, _paths: &Self::Item, answer: Self::Done) -> Result<(), Stop> {
        // A gate that closed mid-page skipped the rest of it: do the page
        // again once it opens (deleted keys are gone, so the listing starts
        // at the skipped ones).
        if let Err(stop) = Gate::check(self.gate) {
            self.keep(answer).await;
            return Err(stop);
        }
        self.c.done += answer.deleted as i64;
        self.c.skipped += answer.changed.len() as i64;
        self.c.failed += answer.failed as i64;
        for f in &answer.failures {
            record_failure(self.db, self.job.id, &f.key, &f.error).await?;
        }
        for key in &answer.changed {
            self.note_changed(key).await?;
        }
        Ok(())
    }
}

impl DeleteStep<'_> {
    /// The page, which names its tries: its cursor without the answered keys.
    fn page_id(&self) -> String {
        Cursor {
            answered: String::new(),
            ..self.at.clone()
        }
        .token()
    }

    /// A key kept because its object changed: its failure row, and the changed count, which is
    /// saved at once, so a key that a page meets again counts once.
    async fn note_changed(&self, key: &str) -> Result<(), Stop> {
        if !record_failure(self.db, self.job.id, key, CHANGED_ERROR).await? {
            return Ok(());
        }
        if let Err(e) = self
            .db
            .lock()
            .await
            .jobs()
            .oneoff_count_changed(self.job.id)
        {
            tracing::warn!("delete job #{}: changed count failed: {e}", self.job.id);
        }
        Ok(())
    }

    /// Keeps what a page that the job does again cannot find again. A folder stage lists again
    /// without the deleted keys, so they count now. A selected key that was answered counts now
    /// too, and the cursor names it, so the redo does not send it again: the cursor is saved with
    /// the counts, and a restart keeps both.
    async fn keep(&mut self, done: DeleteResponse) {
        if self.at.stage >= 1 {
            self.c.done += done.deleted as i64;
            persist_page(self.db, self.job, self.params, &mut self.c, &self.at).await;
            return;
        }
        let end = (self.at.skip + PAGE_KEYS).min(self.params.keys.len());
        let page = self.params.keys.get(self.at.skip..end).unwrap_or_default();
        let mut offsets = answered_offsets(&self.at.answered);
        for (key, answer) in &done.answered {
            // A refused record (a shutdown) leaves the key unanswered: the redo sends it again.
            match answer {
                Answered::Deleted => self.c.done += 1,
                Answered::Failed(error) => {
                    if record_failure(self.db, self.job.id, key, error)
                        .await
                        .is_err()
                    {
                        continue;
                    }
                    self.c.failed += 1;
                }
                Answered::Changed => {
                    if self.note_changed(key).await.is_err() {
                        continue;
                    }
                    self.c.skipped += 1;
                }
            }
            offsets.extend(
                page.iter()
                    .enumerate()
                    .filter(|(_, k)| *k == key)
                    .map(|(o, _)| o),
            );
        }
        self.at.answered = answered_hex(&offsets);
        persist_page(self.db, self.job, self.params, &mut self.c, &self.at).await;
    }
}

async fn persist_page(
    db: &Arc<Mutex<JobsDb>>,
    job: &JobRun,
    params: &DeleteParams,
    c: &mut Counters,
    cursor: &Cursor,
) {
    c.total = Some(shown_total(params.expected, c.done, c.failed));
    persist(db, job, PHASE, c, Some(&cursor.token())).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config_db::bindings::BindingToken;
    use crate::iam::user_ref::{KeyedRef, UserRef};
    use crate::maintenance::principal::{AdminWho, SessionRef};

    /// A row from a release that stored an admin with no identity does not
    /// run unrestricted: it does not parse, and the message says why.
    #[test]
    fn an_old_admin_job_row_fails_with_a_clear_reason() {
        let legacy = r#"{"prefixes":["a/"],"keys":[],"principal":{"type":"admin"}}"#;
        let why = parse_params(legacy).unwrap_err();
        assert_eq!(why, crate::maintenance::principal::OLDER_RELEASE_JOB);
    }

    /// R65-2: the walk ends on the page whose next cursor is past every stage.
    #[test]
    fn the_cursor_past_every_stage_ends_the_walk() {
        let params = |prefixes: &[&str]| DeleteParams {
            prefixes: prefixes.iter().map(|p| p.to_string()).collect(),
            keys: Vec::new(),
            principal: Principal::Open,
            expected: 0,
            etags: Default::default(),
            modified: Default::default(),
            listed_backend_time: false,
            owner_session: None,
            request_id: None,
        };
        let at = |stage| Cursor {
            stage,
            ..Cursor::default()
        };
        // Keys only: stage 1 is past the end. Two folders: stage 3 is.
        assert!(!past_every_stage(&params(&[]), &at(0)));
        assert!(past_every_stage(&params(&[]), &at(1)));
        assert!(!past_every_stage(&params(&["a/", "b/"]), &at(2)));
        assert!(past_every_stage(&params(&["a/", "b/"]), &at(3)));
        // A folder page that goes on keeps its stage.
        let more = Cursor {
            stage: 2,
            after: Some("k".into()),
            ..Cursor::default()
        };
        assert!(!past_every_stage(&params(&["a/", "b/"]), &more));
    }

    #[test]
    fn params_round_trip_with_each_principal() {
        for principal in [
            Principal::bootstrap_admin(),
            Principal::Admin {
                who: AdminWho::Session {
                    session: SessionRef::Keyed {
                        user: KeyedRef::for_tests("AKADM"),
                    },
                },
                client_ip: Some("10.0.0.2".parse().unwrap()),
            },
            Principal::Admin {
                who: AdminWho::Session {
                    session: SessionRef::User {
                        user: UserRef::for_tests(
                            "0123456789abcdef0123456789abcdef",
                            9,
                            BindingToken::for_tests(3),
                        ),
                    },
                },
                client_ip: None,
            },
            Principal::Open,
            Principal::User {
                user: UserRef::for_tests(
                    "0123456789abcdef0123456789abcdef",
                    4,
                    BindingToken::for_tests(4),
                ),
                client_ip: Some("10.0.0.1".parse().unwrap()),
            },
        ] {
            let p = DeleteParams {
                prefixes: vec!["a/".into()],
                keys: vec!["b.txt".into()],
                principal,
                expected: 3,
                etags: [("b.txt".to_string(), "\"abc\"".to_string())].into(),
                modified: [("b.txt".to_string(), 1_700_000_000_123)].into(),
                listed_backend_time: true,
                owner_session: None,
                request_id: None,
            };
            assert_eq!(
                parse_params(&serde_json::to_string(&p).unwrap()).unwrap(),
                p
            );
        }
    }

    #[test]
    fn the_answered_keys_of_a_page_round_trip_through_the_cursor() {
        let offsets: HashSet<usize> = [0, 7, 8, 999].into();
        let c = Cursor {
            stage: 0,
            skip: 1000,
            answered: answered_hex(&offsets),
            ..Cursor::default()
        };
        assert_eq!(
            answered_offsets(&Cursor::parse(Some(&c.token())).answered),
            offsets
        );
        assert!(answered_offsets("").is_empty());
        assert_eq!(answered_hex(&HashSet::new()), "");
    }

    #[test]
    fn a_missing_or_broken_cursor_starts_at_the_top() {
        assert_eq!(Cursor::parse(None), Cursor::default());
        assert_eq!(Cursor::parse(Some("not json")), Cursor::default());
        let c = Cursor {
            stage: 2,
            after: Some("a/x".into()),
            ..Cursor::default()
        };
        assert_eq!(Cursor::parse(Some(&c.token())), c);
    }

    /// A same-bytes rewrite keeps the ETag but not the LastModified (#216).
    #[test]
    fn a_version_needs_the_etag_and_the_modified_time() {
        let t = 1_700_000_000_123;
        assert!(same_version("\"abc\"", t, None, Some("abc"), Some(t)));
        assert!(
            !same_version("\"abc\"", t + 1, None, Some("abc"), Some(t)),
            "rewritten"
        );
        assert!(
            !same_version("\"abd\"", t, None, Some("abc"), Some(t)),
            "other bytes"
        );
        assert!(
            same_version("\"abc\"", t, None, Some("abc"), None),
            "no time seen"
        );
        assert!(
            same_version("\"abc\"", t, None, None, Some(t)),
            "no ETag seen"
        );
        assert!(
            !same_version("\"abc\"", t, None, Some(""), Some(t)),
            "an empty ETag never matches"
        );
        // S3: the listing shows the backend time (ms); the HEAD has it to the second.
        let backend = 1_700_000_005_456;
        assert!(same_version(
            "\"abc\"",
            t,
            Some(1_700_000_005),
            Some("abc"),
            Some(backend)
        ));
        assert!(
            !same_version(
                "\"abc\"",
                t,
                Some(1_700_000_006),
                Some("abc"),
                Some(backend)
            ),
            "rewritten on S3"
        );
    }

    #[test]
    fn an_etag_matches_with_or_without_quotes_and_never_when_empty() {
        for (stored, seen, same) in [
            ("\"abc\"", "\"abc\"", true),
            ("\"abc\"", "abc", true),
            ("\"abc-3\"", "W/\"abc-3\"", true),
            ("\"abc\"", "\"abd\"", false),
            ("\"abc\"", "", false),
            ("\"\"", "\"\"", false),
        ] {
            assert_eq!(same_etag(stored, seen), same, "{stored} vs {seen}");
        }
    }

    /// A row written before `etags` existed still parses (no ETag checks).
    #[test]
    fn a_row_without_etags_parses() {
        let row = r#"{"prefixes":[],"keys":["a"],"principal":{"type":"open"}}"#;
        assert!(parse_params(row).unwrap().etags.is_empty());
    }

    #[test]
    fn the_total_is_the_count_until_the_job_has_handled_more() {
        assert_eq!(shown_total(100, 10, 0), 100);
        assert_eq!(shown_total(100, 99, 3), 102);
        assert_eq!(shown_total(0, 0, 0), 0);
    }
}

#[cfg(test)]
#[path = "delete_walk_tests.rs"]
mod walk_tests;
