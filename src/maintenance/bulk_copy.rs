// SPDX-License-Identifier: BUSL-1.1

//! Job kinds **`copy`** and **`move`**: copy (or move) a browser selection
//! of up to [`MAX_ITEMS`] objects into a destination bucket and folder.
//!
//! The browser only starts the job; closing the tab does not stop it, and a
//! restart resumes it at its page. Like a delete job, a copy or move holds
//! no bucket: it runs in the parallel worker lane and arms no write gate. A
//! job that rewrites one of its buckets makes it wait.
//!
//! Each page is [`PAGE_ITEMS`] items. Before each page the job's principal
//! is judged again against the live IAM index through the credential gate,
//! and the page's writes are admitted (`AppState::admit`, as an admin
//! write). Each item is authorized as that principal (read the source,
//! write the destination, and for a move delete the source), copied through
//! the engine (quota, `ObjectCopied` event), and a move deletes the sources
//! of a page only when every copy of that page landed.

use std::sync::Arc;

use futures::FutureExt as _;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tracing::{debug, warn};

use super::principal::Principal;
use super::worker::{record_failure_detail, Holder};
use crate::api::admin::objects::{deleted_event_emitter, emit_event, BulkActor};
use crate::api::handlers::object_helpers::QuotaStop;
use crate::api::handlers::AppState;
use crate::config_db::job_store::{JobRun, RunCounters};
use crate::config_db::JobsDb;
use crate::iam::S3Action;
use crate::jobs::{Gate, ListError, ObjectWalk, OnBudget, Page, Stop, WalkStep};
use crate::maintenance::gate::{Admitted, RefusalReason, WriteKind, WriteRefusal, Writer};
use crate::types::FileMetadata;

/// Job-kind string of a copy.
pub const COPY: &str = "copy";
/// Job-kind string of a move.
pub const MOVE: &str = "move";
/// The one phase of a copy or move job.
pub const PHASE: &str = "copying";
/// The most items one job may name.
pub const MAX_ITEMS: usize = 10_000;
/// Items per page: the unit of a move's source deletes, and of a resume.
pub const PAGE_ITEMS: usize = 500;
/// Destination folders that a page works on at the same time. The items
/// of one folder go one after another: each store takes the folder's lock.
const FOLDER_CONCURRENCY: usize = 4;

/// One object to copy: `relative` is put after the destination folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferItem {
    pub source_key: String,
    pub relative: String,
    /// With `no_overwrite`: this item may replace an existing object (the
    /// user chose it).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub replace: bool,
}

/// The job row's params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferParams {
    pub source_bucket: String,
    pub dest_bucket: String,
    #[serde(default)]
    pub dest_prefix: String,
    pub items: Vec<TransferItem>,
    /// Write no destination key that holds an object (an item with
    /// `replace` excepted): judged per item under the destination's write
    /// lock. Such an item is skipped, not failed, and a move keeps its source.
    #[serde(default)]
    pub no_overwrite: bool,
    pub principal: Principal,
}

impl TransferParams {
    fn dest_key(&self, item: &TransferItem) -> String {
        format!("{}{}", self.dest_prefix, item.relative)
    }
}

/// Parse the job row's params JSON.
pub fn parse_params(json: &str) -> Result<TransferParams, String> {
    serde_json::from_str(json).map_err(|e| format!("invalid copy/move params: {e}"))
}

/// The storage a virtual bucket name resolves to (backend + real bucket).
/// Two names that alias one storage are ONE bucket for the overwrite and
/// self-move guards.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct StorageId(String);

impl StorageId {
    pub(crate) fn of(engine: &crate::deltaglider::DynEngine, bucket: &str) -> Self {
        use crate::storage::StorageBackend;
        Self(engine.storage().storage_identity(bucket))
    }
}

/// Pure: the item's destination is its own source (same storage, same
/// key). A move never deletes such a source: it is the only copy.
pub(crate) fn is_same_location(
    source: &StorageId,
    dest: &StorageId,
    dest_key: &str,
    source_key: &str,
) -> bool {
    source == dest && dest_key == source_key
}

/// Pure: why the plan cannot run, or `None`. No two items to one
/// destination key, and in one storage no destination that is another
/// selected source (it would be overwritten before it is copied, and a move
/// would then delete it).
pub(crate) fn plan_refusal(
    params: &TransferParams,
    source: &StorageId,
    dest: &StorageId,
) -> Option<String> {
    let mut seen = std::collections::HashMap::<String, usize>::new();
    for it in &params.items {
        *seen.entry(params.dest_key(it)).or_insert(0) += 1;
    }
    let collisions: Vec<&String> = seen
        .iter()
        .filter(|(_, n)| **n > 1)
        .map(|(k, _)| k)
        .collect();
    if let Some(first) = collisions.first() {
        return Some(format!(
            "{} destination key(s) would overwrite each other (e.g. {first:?})",
            collisions.len()
        ));
    }
    if source != dest {
        return None;
    }
    let sources: std::collections::HashSet<&str> =
        params.items.iter().map(|i| i.source_key.as_str()).collect();
    let overwritten = params.items.iter().find_map(|it| {
        let dk = params.dest_key(it);
        (dk != it.source_key && sources.contains(dk.as_str())).then(|| {
            format!(
                "destination {dk:?} is also a selected source: the operation would overwrite \
                 it before it is copied (is the destination inside the selection?)"
            )
        })
    });
    overwritten.or_else(|| folder_into_itself(params))
}

/// Pure: the destination folder is a selected folder or below it. An item of
/// a selected folder has a `relative` path of two or more segments; its
/// first segment, under the selection's parent, is the folder.
fn folder_into_itself(params: &TransferParams) -> Option<String> {
    params.items.iter().find_map(|it| {
        let (top, _) = it.relative.split_once('/')?;
        let parent = it.source_key.strip_suffix(it.relative.as_str())?;
        let folder = format!("{parent}{top}/");
        params.dest_prefix.starts_with(&folder).then(|| {
            format!("the destination {:?} is inside the folder {folder:?}: a folder cannot go into itself", params.dest_prefix)
        })
    })
}

/// What happened to one item of a page.
#[derive(Debug)]
pub(crate) enum ItemOutcome {
    /// Copied (or already at its destination with the same bytes): the
    /// source object as it was read before the copy.
    Copied(Box<FileMetadata>),
    /// Its destination is its own source: nothing to write.
    InPlace,
    /// A move whose source is gone and whose destination holds the object: this job deleted it
    /// in an earlier try, or a client did before the job. Counted as moved; deletes nothing.
    AlreadyMoved,
    /// Not copied: `no_overwrite`, and the destination holds another object.
    Exists,
    /// Not copied: the error.
    Failed(String),
    /// The backend could not answer now: no failure of the item, its page is never settled
    /// ([`WalkStep::unfinished`]).
    Unanswered(String),
    /// Not tried: a job armed a write gate on the destination first.
    Held,
}

/// Pure: the items whose source a move deletes after its page, or `None`
/// when the page keeps every source. A source goes only when every copy of
/// the page landed, and only for an item that was copied away from its
/// source (never one in place, skipped, held or failed).
pub(crate) fn sources_to_delete(outcomes: &[ItemOutcome]) -> Option<Vec<usize>> {
    if outcomes.iter().any(|o| {
        matches!(
            o,
            ItemOutcome::Failed(_) | ItemOutcome::Unanswered(_) | ItemOutcome::Held
        )
    }) {
        return None;
    }
    Some(
        outcomes
            .iter()
            .enumerate()
            .filter(|(_, o)| matches!(o, ItemOutcome::Copied(_)))
            .map(|(i, _)| i)
            .collect(),
    )
}

/// What one page ended in.
pub(crate) struct PageDone {
    outcomes: Vec<ItemOutcome>,
    /// Move: sources deleted.
    deleted: usize,
    /// Bytes copied.
    bytes: u64,
    /// The page must run again later (a job armed a gate mid-page).
    deferred: Option<String>,
    /// Move: the sources whose delete the backend did not answer (item index, why).
    unanswered_deletes: Vec<(usize, String)>,
}

/// Run a copy or move job to its end, page by page.
pub(crate) async fn execute_transfer_phases(
    db: &Arc<Mutex<JobsDb>>,
    state: &Arc<AppState>,
    holder: Holder<'_>,
    job: &JobRun,
) -> Result<(), Stop> {
    let deps = holder
        .deletes
        .ok_or("copy and move jobs need the worker's parallel lane")?;
    let params = parse_params(job.params.as_deref().unwrap_or("null"))?;
    let moving = job.kind == MOVE;
    let gate = TransferGate {
        holder,
        state,
        params: &params,
        moving,
    };
    let mut step = TransferStep {
        db,
        state,
        deps,
        job,
        params: &params,
        moving,
        actor: None,
        permit: None,
        at: job.cursor.clone(),
        c: job.counters,
    };
    step.c.total = Some(params.items.len() as i64);
    step.persist().await;
    let name = format!("maintenance: {} job #{}", job.kind, job.id);
    let scope = tries_scope(job);
    let ended = ObjectWalk {
        control: holder.control,
        gate: Some(&gate),
        resume: job.cursor.clone(),
        max_pages: u32::MAX,
        tries: Some(scope.clone()),
        ..ObjectWalk::new(&name, OnBudget::Report)
    }
    .run(&mut step)
    .await;
    ended.map(|_| ())
}

/// What defers a copy or move: a gated backend, or a job that rewrites the
/// destination (or, for a move, the source).
struct TransferGate<'a> {
    holder: Holder<'a>,
    state: &'a Arc<AppState>,
    params: &'a TransferParams,
    moving: bool,
}

impl Gate for TransferGate<'_> {
    fn check(&self) -> Result<(), Stop> {
        self.holder.check_backend()?;
        let gate = &self.state.write_gate;
        if let Some(why) = gate.store_blocked(&self.params.dest_bucket) {
            return Err(Stop::Deferred(why));
        }
        if self.moving {
            if let Some(why) = gate.write_blocked(&self.params.source_bucket) {
                return Err(Stop::Deferred(why));
            }
        }
        Ok(())
    }
}

/// Pure: a refusal of the page's admission stops the job (a lasting one:
/// the bucket may never take this write) or defers it.
pub(crate) fn refusal_stop(refusal: &WriteRefusal) -> Stop {
    match refusal.reason_kind() {
        RefusalReason::ReservedBucket
        | RefusalReason::ReadOnly
        | RefusalReason::ReplicationTargetOnly => Stop::Failed(refusal.reason()),
        _ => Stop::Deferred(refusal.reason()),
    }
}

/// A copy or move as a walk: a page is one range of items, its token the
/// index of its first item.
struct TransferStep<'a> {
    db: &'a Arc<Mutex<JobsDb>>,
    state: &'a Arc<AppState>,
    deps: &'a super::delete::DeleteDeps,
    job: &'a JobRun,
    params: &'a TransferParams,
    moving: bool,
    /// The job's principal, built again before each page.
    actor: Option<BulkActor>,
    /// The page's admission.
    permit: Option<Admitted>,
    /// The cursor of the page in progress.
    at: Option<String>,
    c: RunCounters,
}

impl TransferStep<'_> {
    async fn persist(&self) {
        let db = self.db.lock().await;
        if let Err(e) =
            db.jobs()
                .oneoff_update_progress(self.job.id, PHASE, &self.c, self.at.as_deref())
        {
            warn!(
                "maintenance: progress persist failed for job #{}: {}",
                self.job.id, e
            );
        }
    }
}

fn page_start(token: Option<&str>) -> usize {
    token.and_then(|t| t.parse().ok()).unwrap_or(0)
}

impl WalkStep for TransferStep<'_> {
    type Item = std::ops::Range<usize>;
    type Done = PageDone;

    /// The principal and the admission are judged again on every page.
    async fn begin_page(&mut self) -> Result<(), Stop> {
        let iam = self.deps.iam.load();
        let view = self
            .state
            .coordination
            .credential_view(&iam)
            .map_err(|_| Stop::Deferred("the credential store is not ready".into()))?;
        self.actor = Some(
            BulkActor::for_principal(view, &self.params.principal)?
                .with_admission(&self.deps.admission.load_full())
                .reporting_refusals(super::worker::refusal_report(self.job)),
        );
        let p = self.params;
        let mut targets = vec![(p.dest_bucket.as_str(), WriteKind::Store)];
        if self.moving {
            targets.push((p.source_bucket.as_str(), WriteKind::FreesSpace));
        }
        self.permit = Some(
            self.state
                .admit(Writer::Admin, &targets)
                .await
                .map_err(|r| refusal_stop(&r))?,
        );
        Ok(())
    }

    async fn list(&mut self, token: Option<&str>) -> Result<Page<Self::Item>, ListError> {
        self.at = token.map(String::from);
        let start = page_start(token).min(self.params.items.len());
        let end = (start + PAGE_ITEMS).min(self.params.items.len());
        Ok(Page {
            items: (start < end).then_some(start..end).into_iter().collect(),
            is_truncated: end < self.params.items.len(),
            next_token: (end < self.params.items.len()).then(|| end.to_string()),
        })
    }

    async fn restart(&mut self) -> Result<(), Stop> {
        self.at = None;
        self.persist().await;
        Ok(())
    }

    async fn save(&mut self, token: Option<&str>) -> Result<(), Stop> {
        self.at = token.map(String::from);
        self.persist().await;
        if let Some(actor) = &self.actor {
            actor.flush_refusals();
        }
        // Test seam: the pause between pages, before the next page's principal check.
        let stall = super::paged::object_stall_ms();
        if stall > 0 && token.is_some() {
            tokio::time::sleep(std::time::Duration::from_millis(stall)).await;
        }
        Ok(())
    }

    async fn object(&self, range: &Self::Item) -> Self::Done {
        let actor = self.actor.as_ref().expect("begin_page built the actor");
        let permit = self.permit.as_ref().expect("begin_page admitted the page");
        let scope = tries_scope(self.job);
        let done = run_page(
            self.state,
            permit,
            self.params,
            range.clone(),
            actor,
            self.moving,
            &Landed(&scope),
        )
        .await;
        bound_tries(&scope, self.params, range.start, done)
    }

    fn unfinished(done: &PageDone) -> Option<String> {
        done.outcomes
            .iter()
            .find_map(|o| match o {
                ItemOutcome::Unanswered(why) => Some(why.clone()),
                _ => None,
            })
            .or_else(|| done.unanswered_deletes.first().map(|(_, why)| why.clone()))
    }

    async fn settle(&mut self, range: &Self::Item, done: Self::Done) -> Result<(), Stop> {
        let p = self.params;
        let items = &p.items[range.clone()];
        if let Some(why) = done.deferred {
            // Nothing of this page counts: it runs again once the gate opens.
            return Err(Stop::Deferred(why));
        }
        self.c.deleted += done.deleted as i64;
        self.c.bytes += done.bytes as i64;
        for (it, outcome) in items.iter().zip(&done.outcomes) {
            match outcome {
                ItemOutcome::Copied(_) => self.c.processed += 1,
                ItemOutcome::AlreadyMoved => {
                    self.c.processed += 1;
                    self.c.deleted += 1;
                }
                ItemOutcome::InPlace => self.c.in_place += 1,
                ItemOutcome::Exists => self.c.skipped += 1,
                ItemOutcome::Failed(error) => {
                    self.c.failed += 1;
                    record_failure_detail(
                        self.db,
                        self.job.id,
                        &it.source_key,
                        Some(&p.dest_key(it)),
                        error,
                    )
                    .await?;
                }
                ItemOutcome::Unanswered(why) => return Err(Stop::FailedTransient(why.clone())),
                ItemOutcome::Held => {}
            }
        }
        Ok(())
    }
}

/// One page: authorize and copy each item (destination folders in
/// parallel, the items of one folder in turn), then for a move delete the
/// sources when every copy landed.
pub(crate) async fn run_page(
    s3: &Arc<AppState>,
    permit: &Admitted,
    params: &TransferParams,
    range: std::ops::Range<usize>,
    actor: &BulkActor,
    moving: bool,
    landed: &Landed<'_>,
) -> PageDone {
    use futures::StreamExt;
    let engine = s3.engine.load_full();
    let engine = &engine;
    let source_id = StorageId::of(engine, &params.source_bucket);
    let dest_id = StorageId::of(engine, &params.dest_bucket);
    let (source_id, dest_id) = (&source_id, &dest_id);
    let gate = &s3.write_gate;
    // RAII: the worker's drain waits for this page; released even if the
    // job's future is dropped.
    let write = gate.begin_write(&params.dest_bucket);
    let write = &write;
    let commit = &crate::maintenance::gate::Counted::By(Arc::new(write.commit_count()));
    let items = &params.items[range];
    let mut folders: std::collections::BTreeMap<String, Vec<usize>> = Default::default();
    for (idx, it) in items.iter().enumerate() {
        folders
            .entry(
                crate::types::ObjectKey::parse(&params.dest_bucket, &params.dest_key(it))
                    .deltaspace_id(),
            )
            .or_default()
            .push(idx);
    }
    let mut outcomes: Vec<(usize, ItemOutcome, u64)> = futures::stream::iter(folders.into_values())
        .map(|indexes| async move {
            let mut out = Vec::with_capacity(indexes.len());
            for idx in indexes {
                if gate.is_busy_for(&params.dest_bucket, WriteKind::Store) {
                    out.push((idx, ItemOutcome::Held, 0));
                    continue;
                }
                let it = &items[idx];
                let dk = params.dest_key(it);
                let no_overwrite = params.no_overwrite && !it.replace;
                // The same checks the S3 API runs for GET source + PUT dest
                // (+ the source DELETE of a move), before any byte moves.
                let allowed = actor
                    .check(S3Action::Read, &params.source_bucket, &it.source_key)
                    .and_then(|()| actor.check(S3Action::Write, &params.dest_bucket, &dk))
                    .and_then(|()| {
                        if moving {
                            actor.check(S3Action::Delete, &params.source_bucket, &it.source_key)
                        } else {
                            Ok(())
                        }
                    });
                let in_place = moving && is_same_location(source_id, dest_id, &dk, &it.source_key);
                let outcome = match allowed {
                    Err(denied) => (ItemOutcome::Failed(denied), 0),
                    // Already where the move sends it: nothing to write.
                    Ok(()) if in_place && no_overwrite => (ItemOutcome::InPlace, 0),
                    Ok(()) => match write.proof_for(&params.dest_bucket) {
                        Some(proof) => {
                            copy_one(
                                proof,
                                (permit, commit),
                                s3,
                                engine,
                                (&params.source_bucket, &it.source_key),
                                &dk,
                                no_overwrite,
                                (moving, landed),
                            )
                            .await
                        }
                        // Never: the page counts its destination bucket.
                        None => (
                            ItemOutcome::Failed(format!(
                                "the write count of this page does not cover '{}'",
                                params.dest_bucket
                            )),
                            0,
                        ),
                    },
                };
                // An item copied onto its own source stays in place.
                let outcome = match outcome {
                    (ItemOutcome::Copied(_), bytes) if in_place => (ItemOutcome::InPlace, bytes),
                    other => other,
                };
                out.push((idx, outcome.0, outcome.1));
            }
            out
        })
        .buffer_unordered(FOLDER_CONCURRENCY)
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .flatten()
        .collect();
    outcomes.sort_by_key(|(idx, _, _)| *idx);
    let bytes = outcomes.iter().map(|(_, _, b)| *b).sum();
    let outcomes: Vec<ItemOutcome> = outcomes.into_iter().map(|(_, o, _)| o).collect();
    if outcomes.iter().any(|o| matches!(o, ItemOutcome::Held)) {
        return PageDone {
            outcomes,
            deleted: 0,
            bytes: 0,
            deferred: Some(format!(
                "a job started on bucket '{}': the page runs again when it ends",
                params.dest_bucket
            )),
            unanswered_deletes: Vec::new(),
        };
    }
    let SourceDeletes {
        deleted,
        unanswered,
    } = match moving.then(|| sources_to_delete(&outcomes)).flatten() {
        Some(doomed) => delete_moved_sources(s3, permit, params, items, &outcomes, &doomed).await,
        None => SourceDeletes::default(),
    };
    PageDone {
        outcomes,
        deleted,
        bytes,
        deferred: None,
        unanswered_deletes: unanswered,
    }
}

/// Copy one object the way a client write is handled: the quota on the
/// destination, the engine-routed transfer, then an `ObjectCopied` event.
/// On the page a restart redoes, a `no_overwrite` destination with the same
/// bytes as the source is the object already copied.
#[allow(clippy::too_many_arguments)]
async fn copy_one(
    write: crate::maintenance::gate::DestWrite<'_>,
    (permit, commit): (&Admitted, &crate::maintenance::gate::Counted),
    s3: &Arc<AppState>,
    engine: &Arc<crate::deltaglider::DynEngine>,
    (src_bucket, src_key): (&str, &str),
    dst_key: &str,
    no_overwrite: bool,
    (moving, landed): (bool, &Landed<'_>),
) -> (ItemOutcome, u64) {
    let dst_bucket = write.bucket();
    let head = match engine.head(src_bucket, src_key).await {
        Ok(h) => h,
        Err(e) => {
            if unanswered(&e) {
                return (
                    ItemOutcome::Unanswered(format!("could not read {src_bucket}/{src_key}: {e}")),
                    0,
                );
            }
            if moving && e.is_not_found() {
                match engine.head(dst_bucket, dst_key).await {
                    Ok(_) => return (ItemOutcome::AlreadyMoved, 0),
                    // The source is gone: only the destination tells if the move was done.
                    Err(d) if unanswered(&d) => {
                        return (
                            ItemOutcome::Unanswered(format!(
                                "could not read {dst_bucket}/{dst_key}: {d}"
                            )),
                            0,
                        )
                    }
                    Err(_) => {}
                }
            }
            return (
                ItemOutcome::Failed(format!("could not read {src_bucket}/{src_key}: {e}")),
                0,
            );
        }
    };
    // An overwrite nets the size of the object it replaces, as a client PUT does.
    if let Err(e) = permit
        .reserve_bytes(s3, dst_bucket, dst_key, head.file_size)
        .await
    {
        return match e {
            QuotaStop::Unanswered(e) => (
                ItemOutcome::Unanswered(format!("quota check of {dst_bucket}/{dst_key}: {e}")),
                0,
            ),
            QuotaStop::Refused(e) => (ItemOutcome::Failed(e.to_string()), 0),
        };
    }
    // The transfer takes the destination's object write lock itself. The
    // copy and its event are one detached unit: a dropped job cannot land
    // the copy and lose the event.
    let (engine2, s3) = (engine.clone(), s3.clone());
    let (sb, sk) = (src_bucket.to_string(), src_key.to_string());
    let (db, dk) = (dst_bucket.to_string(), dst_key.to_string());
    let inner = commit.clone();
    let permit = permit.clone();
    let result = crate::transfer::detached_commit(commit.clone(), None, move |_ticket| {
        async move {
            let transfer = crate::transfer::ObjectTransferRequest {
                permit: &permit,
                source_bucket: &sb,
                source_key: &sk,
                destination_bucket: &db,
                destination_key: &dk,
                provenance: None,
                strip_user_metadata_keys: &[],
                operation: "admin bulk copy",
                upload_concurrency: None,
                keep_created_at: false,
                commit_count: &inner,
                origin: crate::types::WriteOrigin::Client,
            };
            let outcome = if no_overwrite {
                crate::transfer::copy_object_if_absent(&engine2, transfer).await
            } else {
                crate::transfer::copy_object_with_retries(&engine2, transfer).await
            }
            .map_err(|e| {
                if e.class == crate::transfer::CopyClass::DestinationExists {
                    CopyFault::Exists
                } else if e.is_uploads_paused() {
                    CopyFault::Paused
                } else if e.class.backend_unanswered() {
                    CopyFault::Unanswered(format!("copy {sb}/{sk} -> {db}/{dk}: {e}"))
                } else {
                    CopyFault::Failed(format!("copy {sb}/{sk} -> {db}/{dk}: {e}"))
                }
            })?;
            emit_event(
                &s3,
                crate::event_outbox::EventKind::ObjectCopied,
                &db,
                &dk,
                serde_json::json!({
                    "content_length": outcome.content_length(),
                    "source_bucket": sb,
                    "source_key": sk,
                }),
            )
            .await;
            Ok::<(), CopyFault>(())
        }
        .boxed()
    })
    .await;
    match result {
        Ok(()) => {
            landed.add(dst_key);
            let size = head.file_size;
            (ItemOutcome::Copied(Box::new(head)), size)
        }
        Err(CopyFault::Exists) => match engine.head(dst_bucket, dst_key).await {
            // Only on the page a restart redoes: elsewhere an equal object is skipped.
            Ok(dest) if landed.has(dst_key) && same_bytes(&head, &dest) => {
                (ItemOutcome::Copied(Box::new(head)), 0)
            }
            // The page a restart redoes needs the answer: the copy may have landed.
            Err(e) if landed.has(dst_key) && unanswered(&e) => (
                ItemOutcome::Unanswered(format!("could not read {dst_bucket}/{dst_key}: {e}")),
                0,
            ),
            _ => (ItemOutcome::Exists, 0),
        },
        Err(CopyFault::Paused) => (
            ItemOutcome::Failed(crate::disk_watch::UPLOADS_PAUSED_MESSAGE.to_string()),
            0,
        ),
        Err(CopyFault::Failed(e)) => (ItemOutcome::Failed(e), 0),
        Err(CopyFault::Unanswered(e)) => (ItemOutcome::Unanswered(e), 0),
    }
}

/// The name of a job's walk in the process-wide try and landing tables.
fn tries_scope(job: &JobRun) -> String {
    super::walk_scope(job.id, job.created_at)
}

type LandedSet = std::collections::HashSet<(String, String)>;

/// The destinations that THIS job landed, by walk scope, in memory. A redone page may count a
/// destination with the same bytes as its own copy (and delete its source) only when it is in
/// the set; after a restart the set is empty and such an item is skipped, both copies kept.
static LANDED: std::sync::LazyLock<parking_lot::Mutex<LandedSet>> =
    std::sync::LazyLock::new(Default::default);

pub(crate) struct Landed<'a>(&'a str);

impl Landed<'_> {
    fn has(&self, dest_key: &str) -> bool {
        LANDED
            .lock()
            .contains(&(self.0.to_string(), dest_key.to_string()))
    }

    fn add(&self, dest_key: &str) {
        LANDED
            .lock()
            .insert((self.0.to_string(), dest_key.to_string()));
    }

    pub(crate) fn forget(scope: &str) {
        LANDED.lock().retain(|(s, _)| s != scope);
    }
}

/// Count one more try for each item that the backend did not answer, and fail the items that met
/// [`crate::jobs::MAX_UNFINISHED_TRIES`]: they fail alone, the page goes on with the others.
fn bound_tries(scope: &str, params: &TransferParams, start: usize, mut done: PageDone) -> PageDone {
    use crate::jobs::{count_try, MAX_UNFINISHED_TRIES as MAX};
    let items = &params.items[start..start + done.outcomes.len()];
    let spent = |what: &str, it: &TransferItem| {
        count_try(scope, &format!("{what}:{}", it.source_key)) >= MAX
    };
    for (o, it) in done.outcomes.iter_mut().zip(items) {
        if let ItemOutcome::Unanswered(why) = o {
            if spent("item", it) {
                *o = ItemOutcome::Failed(format!(
                    "{why} (the backend did not answer in {MAX} tries)"
                ));
            }
        }
    }
    let mut open = Vec::new();
    for (i, why) in std::mem::take(&mut done.unanswered_deletes) {
        if spent("delete", &items[i]) {
            // The copy landed and the source stays: a failure, not a clean move.
            done.outcomes[i] = ItemOutcome::Failed(format!(
                "copied, but the source was not deleted: {why} (the backend did not answer in {MAX} tries)"
            ));
        } else {
            open.push((i, why));
        }
    }
    done.unanswered_deletes = open;
    done
}

/// Did the backend not answer now (throttle, 5xx, timeout)? Then the item stays open.
fn unanswered(e: &crate::deltaglider::EngineError) -> bool {
    crate::transfer::CopyClass::of_engine(e).backend_unanswered()
}

/// Pure: two objects hold the same bytes (the logical hash, known on both).
pub(crate) fn same_bytes(a: &FileMetadata, b: &FileMetadata) -> bool {
    !a.file_sha256.is_empty() && a.file_sha256 == b.file_sha256 && a.file_size == b.file_size
}

/// Why one item did not copy.
enum CopyFault {
    Exists,
    Paused,
    Failed(String),
    Unanswered(String),
}

/// Delete the sources `doomed` of a page whose copies all landed; returns
/// how many went. A source goes only while it holds the bytes the page
/// copied: a client write since the copy is a new object. One
/// `delete_batch`: each source folder is checked once for a reference.bin.
async fn delete_moved_sources(
    s3: &Arc<AppState>,
    permit: &Admitted,
    params: &TransferParams,
    items: &[TransferItem],
    outcomes: &[ItemOutcome],
    doomed: &[usize],
) -> SourceDeletes {
    use crate::deltaglider::{DeleteHooks, DeleteItem, DeleteOutcome};
    let source_bucket = params.source_bucket.as_str();
    let engine = s3.engine.load_full();
    let gate = &s3.write_gate;
    let write = gate.begin_write(source_bucket);
    let count = crate::maintenance::gate::Counted::By(Arc::new(write.commit_count()));
    let mut keys = Vec::new();
    let mut batch = Vec::new();
    for &i in doomed {
        let ItemOutcome::Copied(source) = &outcomes[i] else {
            continue;
        };
        keys.push((i, items[i].source_key.as_str()));
        let source = (**source).clone();
        batch.push(DeleteItem::only_if(
            items[i].source_key.clone(),
            move |current: &FileMetadata| {
                crate::deltaglider::DynEngine::same_generation(&source, current)
            },
        ));
    }
    // The source delete of a move frees space: it passes a bucket whose job
    // waits for disk space, as a client delete does.
    let proceed = || !gate.is_busy_for(source_bucket, WriteKind::FreesSpace);
    let done = engine
        .delete_batch(
            permit,
            source_bucket,
            batch,
            DeleteHooks {
                proceed: Some(&proceed),
                post_commit: Some(deleted_event_emitter(s3, source_bucket)),
                ..DeleteHooks::new(count.clone())
            },
        )
        .await;
    drop(write);
    let mut result = SourceDeletes::default();
    for ((i, key), outcome) in keys.into_iter().zip(done) {
        match outcome {
            DeleteOutcome::Deleted(_) => result.deleted += 1,
            // The copies landed: a source left behind is not data loss.
            DeleteOutcome::Skipped => {
                warn!("bulk move: a job started on '{source_bucket}'; source {key} left in place")
            }
            DeleteOutcome::NotFound | DeleteOutcome::Changed => debug!(
                "bulk move: source {source_bucket}/{key} changed or gone since its copy; left in place"
            ),
            // The backend did not answer: the page stays open and a redo finds the rest.
            DeleteOutcome::Failed(e) if unanswered(&e) => result
                .unanswered
                .push((i, format!("delete {source_bucket}/{key}: {e}"))),
            DeleteOutcome::Failed(e) => {
                warn!("bulk move: delete source {source_bucket}/{key} failed: {e}")
            }
        }
    }
    result
}

/// What the source deletes of a move page came to.
#[derive(Default)]
struct SourceDeletes {
    deleted: usize,
    unanswered: Vec<(usize, String)>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(source: &str, relative: &str) -> TransferItem {
        TransferItem {
            source_key: source.into(),
            relative: relative.into(),
            replace: false,
        }
    }

    fn params(dest_prefix: &str, items: Vec<TransferItem>) -> TransferParams {
        TransferParams {
            source_bucket: "releases".into(),
            dest_bucket: "releases".into(),
            dest_prefix: dest_prefix.into(),
            items,
            no_overwrite: false,
            principal: Principal::bootstrap_admin(),
        }
    }

    fn meta(size: u64) -> FileMetadata {
        FileMetadata::fallback(
            "a".into(),
            size,
            "e".into(),
            chrono::Utc::now(),
            None,
            crate::types::StorageInfo::Passthrough,
        )
    }

    fn copied() -> ItemOutcome {
        ItemOutcome::Copied(Box::new(meta(1)))
    }

    /// An item that met the try limit fails alone: another throttled item of the page stays open.
    #[test]
    fn only_the_items_over_the_try_limit_fail() {
        use crate::jobs::{count_try, forget_tries, MAX_UNFINISHED_TRIES};
        let scope = "bound-tries-test";
        let p = params(
            "out/",
            vec![item("src/a", "a"), item("src/b", "b"), item("src/c", "c")],
        );
        for _ in 1..MAX_UNFINISHED_TRIES {
            count_try(scope, "item:src/b");
        }
        let throttled = || ItemOutcome::Unanswered("SlowDown".into());
        let done = PageDone {
            outcomes: vec![copied(), throttled(), throttled()],
            deleted: 0,
            bytes: 0,
            deferred: None,
            unanswered_deletes: Vec::new(),
        };
        let done = bound_tries(scope, &p, 0, done);
        forget_tries(scope);
        assert!(
            matches!(done.outcomes[1], ItemOutcome::Failed(_)),
            "{:?}",
            done.outcomes
        );
        assert!(
            matches!(done.outcomes[2], ItemOutcome::Unanswered(_)),
            "{:?}",
            done.outcomes
        );
    }

    /// A move deletes only the sources of copies that landed, and none while
    /// any copy of the page failed or was held.
    #[test]
    fn a_move_deletes_only_after_every_copy_landed() {
        let fail = || ItemOutcome::Failed("denied".into());
        type Case = (Vec<ItemOutcome>, Option<Vec<usize>>, &'static str);
        #[rustfmt::skip]
        let table: Vec<Case> = vec![
            (vec![copied(), copied()], Some(vec![0, 1]), "all copied"),
            (vec![copied(), fail()], None, "one copy failed"),
            (vec![fail(), copied()], None, "the first copy failed"),
            (vec![copied(), ItemOutcome::Held], None, "a held item"),
            (vec![copied(), ItemOutcome::Unanswered("SlowDown".into())], None, "a throttled copy"),
            (vec![copied(), ItemOutcome::Exists], Some(vec![0]), "a skipped item keeps its source"),
            (vec![ItemOutcome::InPlace, copied()], Some(vec![1]), "an item in place keeps its source"),
            (vec![ItemOutcome::AlreadyMoved], Some(vec![]), "a source already gone"),
        ];
        for (outcomes, want, why) in table {
            assert_eq!(sources_to_delete(&outcomes), want, "{why}");
        }
    }

    /// A throttled item leaves its page unsettled; a failed one does not.
    #[test]
    fn a_page_with_a_throttled_item_is_unfinished() {
        let done = |o| PageDone {
            outcomes: vec![copied(), o],
            deleted: 0,
            bytes: 0,
            deferred: None,
            unanswered_deletes: Vec::new(),
        };
        assert_eq!(
            TransferStep::unfinished(&done(ItemOutcome::Unanswered("SlowDown".into()))),
            Some("SlowDown".to_string())
        );
        assert_eq!(
            TransferStep::unfinished(&done(ItemOutcome::Failed("denied".into()))),
            None
        );
    }

    #[test]
    fn plan_refusals() {
        let one = StorageId("fs\0releases".into());
        let other = StorageId("fs\0downloads".into());
        let doubled = params("out/", vec![item("a/x", "x"), item("b/x", "x")]);
        assert!(plan_refusal(&doubled, &one, &other)
            .unwrap()
            .contains("overwrite each other"));
        let inside = params("f/sub/", vec![item("f/1", "1"), item("f/sub/1", "sub/1")]);
        assert!(plan_refusal(&inside, &one, &one)
            .unwrap()
            .contains("also a selected source"));
        assert_eq!(plan_refusal(&inside, &one, &other), None, "another storage");
        let in_place = params("", vec![item("a", "a")]);
        assert_eq!(
            plan_refusal(&in_place, &one, &one),
            None,
            "an item onto itself"
        );
        assert!(is_same_location(&one, &one, "a", "a"));
        assert!(!is_same_location(&one, &other, "a", "a"));
    }

    /// R1-05: a folder never lands in itself or below itself, in one storage.
    #[test]
    fn a_folder_is_not_moved_or_copied_into_itself() {
        let one = StorageId("fs\0releases".into());
        let other = StorageId("fs\0downloads".into());
        // The selected folder `builds/`: its objects are `builds/<name>`, relative to the parent.
        let items = || {
            vec![
                item("builds/a", "builds/a"),
                item("builds/sub/b", "builds/sub/b"),
            ]
        };
        for dest in ["builds/", "builds/sub/", "builds/x/y/"] {
            let why = plan_refusal(&params(dest, items()), &one, &one).unwrap_or_default();
            assert!(why.contains("into itself"), "{dest}: {why:?}");
        }
        for dest in ["", "other/", "builds2/", "buildsx/builds/"] {
            assert_eq!(
                plan_refusal(&params(dest, items()), &one, &one),
                None,
                "{dest}"
            );
        }
        assert_eq!(
            plan_refusal(&params("builds/", items()), &one, &other),
            None,
            "another storage"
        );
        // A folder one level down: `a/builds/` into `a/builds/` is refused, into `a/` is not.
        let nested = || vec![item("a/builds/x", "builds/x")];
        assert!(plan_refusal(&params("a/builds/", nested()), &one, &one).is_some());
        assert_eq!(plan_refusal(&params("a/", nested()), &one, &one), None);
        // A plain object has no folder: it may go anywhere.
        assert_eq!(
            plan_refusal(&params("a/", vec![item("a/x", "x")]), &one, &one),
            None
        );
    }

    #[test]
    fn lasting_refusals_fail_the_job_and_the_others_defer_it() {
        use crate::maintenance::gate::WriteRefusal as R;
        assert!(matches!(
            refusal_stop(&R::Reserved("x".into())),
            Stop::Failed(_)
        ));
        assert!(matches!(
            refusal_stop(&R::TargetOnly("x".into())),
            Stop::Failed(_)
        ));
        assert!(matches!(
            refusal_stop(&R::Unhealthy("x".into())),
            Stop::Deferred(_)
        ));
        assert!(matches!(
            refusal_stop(&R::Disk("x".into())),
            Stop::Deferred(_)
        ));
        assert!(matches!(
            refusal_stop(&R::Maintenance {
                bucket: "b".into(),
                job: "migrate".into()
            }),
            Stop::Deferred(_)
        ));
    }

    #[test]
    fn params_round_trip_and_replace_is_omitted_when_false() {
        let mut p = params("out/", vec![item("a", "a")]);
        p.items[0].replace = false;
        let json = serde_json::to_string(&p).unwrap();
        assert!(!json.contains("replace"), "{json}");
        assert_eq!(parse_params(&json).unwrap(), p);
    }

    #[test]
    fn same_bytes_needs_a_known_hash() {
        let mut a = meta(3);
        let mut b = a.clone();
        assert!(!same_bytes(&a, &b), "an unknown hash proves nothing");
        a.file_sha256 = "h".into();
        b.file_sha256 = "h".into();
        assert!(same_bytes(&a, &b));
        b.file_size = 4;
        assert!(!same_bytes(&a, &b));
    }

    /// The engine-backed tests: a page over a real engine.
    mod pages {
        use super::super::*;
        use super::item;
        use crate::deltaglider::{s3_engine, store_deltas};
        use crate::storage::{FakeS3, StorageBackend};

        fn transfer(dest_prefix: &str, items: Vec<TransferItem>) -> TransferParams {
            TransferParams {
                source_bucket: "b".into(),
                dest_bucket: "b".into(),
                dest_prefix: dest_prefix.into(),
                items,
                no_overwrite: false,
                principal: Principal::bootstrap_admin(),
            }
        }

        /// A walk scope of its own: the landing table is process-wide.
        fn unique_scope() -> String {
            static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            format!(
                "test-page-{}",
                N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            )
        }

        async fn page(state: &Arc<AppState>, p: &TransferParams, moving: bool) -> PageDone {
            run_page(
                state,
                Admitted::for_test(),
                p,
                0..p.items.len(),
                &BulkActor::Unrestricted,
                moving,
                &Landed(&unique_scope()),
            )
            .await
        }

        /// 12 sources in 4 folders under `src/`, copied into `copy/`.
        async fn sources(engine: &crate::deltaglider::DynEngine) -> TransferParams {
            let mut items = Vec::new();
            for folder in 0..4 {
                for i in 0..3 {
                    let key = format!("src/f{folder}/img-{i}.jpg");
                    engine
                        .store(
                            crate::maintenance::gate::Admitted::for_test(),
                            "b",
                            &key,
                            b"x",
                            None,
                            Default::default(),
                        )
                        .await
                        .unwrap();
                    items.push(item(&key, &key["src/".len()..]));
                }
            }
            transfer("copy/", items)
        }

        /// LISTs of object folders (not the background listing-facts upkeep).
        fn folder_lists(fake: &FakeS3) -> usize {
            fake.requests()
                .iter()
                .filter(|r| r.contains("list-type=2") && !r.contains("prefix=.dg"))
                .count()
        }

        /// The outcomes of a move page whose copies all landed, read back.
        async fn copied_in_place(
            engine: &crate::deltaglider::DynEngine,
            keys: &[String],
        ) -> (TransferParams, Vec<ItemOutcome>) {
            let mut outcomes = Vec::new();
            for key in keys {
                outcomes.push(ItemOutcome::Copied(Box::new(
                    engine.head("b", key).await.unwrap(),
                )));
            }
            let p = transfer("moved/", keys.iter().map(|k| item(k, k)).collect());
            (p, outcomes)
        }

        /// The destination folders of a page are written at the same time.
        #[tokio::test]
        async fn a_page_works_on_several_folders_at_once() {
            let (engine, fake) = s3_engine().await;
            let p = sources(&engine).await;
            let state = AppState::for_tests(engine);
            fake.set_put_delay_ms(50);
            // A server-side copy (CopyObject) writes as a PUT does.
            fake.set_delay_ms("COPY", 50);

            let done = page(&state, &p, false).await;

            assert!(done.deferred.is_none());
            assert!(
                done.outcomes
                    .iter()
                    .all(|o| matches!(o, ItemOutcome::Copied(_))),
                "{:?}",
                done.outcomes
            );
            let peak = fake.peak_puts_in_flight().max(fake.peak_in_flight("COPY"));
            assert!(peak > 1, "the folders were copied one after another");
            let engine = state.engine.load();
            for it in &p.items {
                assert!(engine.head("b", &p.dest_key(it)).await.is_ok(), "{it:?}");
            }
        }

        /// A job armed on the destination before the page starts holds every
        /// item: the page is deferred, nothing counts, nothing is written.
        #[tokio::test]
        async fn a_job_armed_first_defers_the_page() {
            let (engine, _fake) = s3_engine().await;
            let p = sources(&engine).await;
            let state = AppState::for_tests(engine);
            state.write_gate.set_busy("b");

            let done = page(&state, &p, true).await;

            assert!(done.deferred.is_some());
            assert!(done.outcomes.iter().all(|o| matches!(o, ItemOutcome::Held)));
            assert_eq!(done.deleted, 0);
            let engine = state.engine.load();
            for it in &p.items {
                assert!(
                    engine.head("b", &it.source_key).await.is_ok(),
                    "{it:?} stays"
                );
                assert!(
                    engine.head("b", &p.dest_key(it)).await.is_err(),
                    "{it:?} not copied"
                );
            }
        }

        /// A copy stores bytes: a job's disk wait on the destination holds
        /// the page, as any job does.
        #[tokio::test]
        async fn a_page_into_a_bucket_that_waits_for_disk_is_deferred() {
            let (engine, _fake) = s3_engine().await;
            let p = sources(&engine).await;
            let state = AppState::for_tests(engine);
            state.write_gate.hold_for_disk("b");

            let done = page(&state, &p, false).await;

            assert!(done.deferred.is_some());
            assert!(done.outcomes.iter().all(|o| matches!(o, ItemOutcome::Held)));
        }

        /// The source delete of a move passes a job's disk wait (it frees space).
        #[tokio::test]
        async fn a_move_deletes_its_sources_while_a_job_waits_for_disk() {
            let (engine, _fake) = s3_engine().await;
            let keys = store_deltas(&engine, "e2e/run-1", 4).await;
            let (p, outcomes) = copied_in_place(&engine, &keys).await;
            let state = AppState::for_tests(engine);
            state.write_gate.hold_for_disk("b");

            let doomed: Vec<usize> = (0..keys.len()).collect();
            let deleted = delete_moved_sources(
                &state,
                Admitted::for_test(),
                &p,
                &p.items,
                &outcomes,
                &doomed,
            )
            .await
            .deleted;

            assert_eq!(deleted, keys.len(), "a delete passes the wait");
        }

        /// A job armed on the source bucket stops the source deletes of a
        /// move: the sources stay ([`WriteKind::FreesSpace`] per item).
        #[tokio::test]
        async fn a_move_leaves_its_sources_when_a_job_holds_the_bucket() {
            let (engine, _fake) = s3_engine().await;
            let keys = store_deltas(&engine, "e2e/run-1", 4).await;
            let (p, outcomes) = copied_in_place(&engine, &keys).await;
            let state = AppState::for_tests(engine);
            state.write_gate.set_busy("b");

            let doomed: Vec<usize> = (0..keys.len()).collect();
            let deleted = delete_moved_sources(
                &state,
                Admitted::for_test(),
                &p,
                &p.items,
                &outcomes,
                &doomed,
            )
            .await
            .deleted;

            assert_eq!(deleted, 0, "a held bucket deletes no source");
            let engine = state.engine.load();
            for key in &keys {
                assert!(engine.head("b", key).await.is_ok(), "{key} is still there");
            }
        }

        /// The source folder of a move is listed once, after its last source.
        #[tokio::test]
        async fn a_move_lists_the_source_folder_once_and_reclaims_its_reference() {
            let (engine, fake) = s3_engine().await;
            let keys = store_deltas(&engine, "e2e/run-1", 12).await;
            let (p, outcomes) = copied_in_place(&engine, &keys).await;
            let state = AppState::for_tests(engine);
            fake.clear();

            let doomed: Vec<usize> = (0..keys.len()).collect();
            let deleted = delete_moved_sources(
                &state,
                Admitted::for_test(),
                &p,
                &p.items,
                &outcomes,
                &doomed,
            )
            .await
            .deleted;

            assert_eq!(deleted, keys.len());
            let lists = folder_lists(&fake);
            assert!(lists <= 1, "{lists} LISTs for 1 folder");
            let engine = state.engine.load();
            assert!(
                !engine
                    .storage()
                    .has_reference("b", "e2e/run-1")
                    .await
                    .unwrap(),
                "reference.bin is reclaimed"
            );
        }

        /// A source changed by a client after its copy is a new object: the
        /// move leaves it.
        #[tokio::test]
        async fn a_move_leaves_a_source_rewritten_after_its_copy() {
            let (engine, _fake) = s3_engine().await;
            let keys = store_deltas(&engine, "e2e/run-1", 2).await;
            let (p, outcomes) = copied_in_place(&engine, &keys).await;
            engine
                .store(
                    crate::maintenance::gate::Admitted::for_test(),
                    "b",
                    &keys[0],
                    b"rewritten",
                    None,
                    Default::default(),
                )
                .await
                .unwrap();
            let state = AppState::for_tests(engine);

            let deleted = delete_moved_sources(
                &state,
                Admitted::for_test(),
                &p,
                &p.items,
                &outcomes,
                &[0, 1],
            )
            .await
            .deleted;

            assert_eq!(deleted, 1);
            let engine = state.engine.load();
            assert!(
                engine.head("b", &keys[0]).await.is_ok(),
                "the rewrite stays"
            );
            assert!(engine.head("b", &keys[1]).await.is_err());
        }

        /// A move page whose copies all landed deletes every source.
        #[tokio::test]
        async fn a_move_page_deletes_its_sources_after_its_copies() {
            let (engine, _fake) = s3_engine().await;
            let keys = store_deltas(&engine, "e2e/run-1", 3).await;
            let p = transfer("moved/", keys.iter().map(|k| item(k, k)).collect());
            let state = AppState::for_tests(engine);

            let done = page(&state, &p, true).await;

            assert_eq!(done.deleted, keys.len(), "{:?}", done.outcomes);
            let engine = state.engine.load();
            for key in &keys {
                assert!(engine.head("b", key).await.is_err(), "{key} goes");
                assert!(engine.head("b", &format!("moved/{key}")).await.is_ok());
            }
        }

        /// A move page with one failed copy keeps every source, and the
        /// copies that landed stay at the destination.
        #[tokio::test]
        async fn a_move_page_with_a_failed_copy_keeps_every_source() {
            let (engine, _fake) = s3_engine().await;
            let keys = store_deltas(&engine, "e2e/run-1", 3).await;
            let mut items: Vec<TransferItem> = keys.iter().map(|k| item(k, k)).collect();
            items.push(item(
                "e2e/run-1/never-stored.zip",
                "e2e/run-1/never-stored.zip",
            ));
            let p = transfer("moved/", items);
            let state = AppState::for_tests(engine);

            let done = page(&state, &p, true).await;

            assert_eq!(done.deleted, 0);
            assert!(matches!(done.outcomes[3], ItemOutcome::Failed(_)));
            let engine = state.engine.load();
            for key in &keys {
                assert!(engine.head("b", key).await.is_ok(), "{key} stays");
                assert!(engine.head("b", &format!("moved/{key}")).await.is_ok());
            }
        }

        fn unique_created_at() -> i64 {
            static N: std::sync::atomic::AtomicI64 =
                std::sync::atomic::AtomicI64::new(4_000_000_000);
            N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        }

        /// A job that ends leaves no try count and no landed copy in the process: settled as
        /// failed (the last transient stop), cancelled while it waits, or cancelled with a
        /// runner that died.
        #[tokio::test]
        async fn an_ended_job_leaves_no_try_or_landing_behind() {
            use crate::config_db::job_store::RunStatus;
            use crate::jobs::{count_try, forget_tries};
            for how in [
                "failed",
                "cancelled in the queue",
                "cancelled after the runner died",
            ] {
                let db = crate::config_db::JobsDb::in_memory("t").unwrap();
                let p = transfer("moved/", vec![item("src/a.txt", "a.txt")]);
                let id = db
                    .jobs()
                    .oneoff_create(
                        MOVE,
                        "b",
                        PHASE,
                        Some(&serde_json::to_string(&p).unwrap()),
                        "admin",
                        1,
                    )
                    .unwrap()
                    .unwrap();
                db.conn
                    .execute(
                        "UPDATE job_runs SET created_at = ?1 WHERE id = ?2",
                        rusqlite::params![unique_created_at(), id],
                    )
                    .unwrap();
                let created = db.jobs().run(id).unwrap().unwrap().created_at;
                let scope = crate::maintenance::walk_scope(id, created);
                let purge = format!("purge:{scope}");
                count_try(&scope, "item:src/a.txt");
                count_try(&purge, "v");
                Landed(&scope).add("moved/a.txt");
                let now = crate::config_db::job_store::current_unix_seconds();
                match how {
                    "failed" => {
                        db.jobs()
                            .oneoff_claim_next(None, "w", now, 60)
                            .unwrap()
                            .unwrap();
                        db.jobs()
                            .oneoff_finish(id, RunStatus::Failed, None)
                            .unwrap();
                    }
                    "cancelled in the queue" => {
                        db.jobs().oneoff_request_cancel(id).unwrap();
                    }
                    _ => {
                        db.jobs()
                            .oneoff_claim_next(None, "w", now - 1000, 60)
                            .unwrap()
                            .unwrap();
                        db.jobs().oneoff_request_cancel(id).unwrap();
                        db.jobs().oneoff_requeue_abandoned().unwrap();
                    }
                }
                assert!(!Landed(&scope).has("moved/a.txt"), "{how}");
                assert_eq!(count_try(&scope, "item:src/a.txt"), 1, "{how}");
                assert_eq!(count_try(&purge, "v"), 1, "{how}");
                forget_tries(&scope);
                forget_tries(&purge);
            }
        }

        /// The try counts of a walk are process-wide and named by job id: one rig at a time.
        static ONE_RIG: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

        /// A move job in a jobs DB, run again by hand.
        struct Rig {
            _alone: tokio::sync::MutexGuard<'static, ()>,
            state: Arc<AppState>,
            db: Arc<Mutex<crate::config_db::JobsDb>>,
            deps: crate::maintenance::delete::DeleteDeps,
            id: i64,
        }

        impl Rig {
            async fn new(state: &Arc<AppState>, p: &TransferParams) -> Rig {
                Rig::of(MOVE, state, p).await
            }

            async fn of(kind: &str, state: &Arc<AppState>, p: &TransferParams) -> Rig {
                use crate::config_db::job_store::current_unix_seconds;
                let alone = ONE_RIG.lock().await;
                let db = Arc::new(Mutex::new(
                    crate::config_db::JobsDb::in_memory("t").unwrap(),
                ));
                let id = {
                    let db = db.lock().await;
                    let id = db
                        .jobs()
                        .oneoff_create(
                            kind,
                            "b",
                            PHASE,
                            Some(&serde_json::to_string(p).unwrap()),
                            "admin",
                            1,
                        )
                        .unwrap()
                        .unwrap();
                    // A scope of its own: a job that ends in another test forgets only its own.
                    db.conn
                        .execute(
                            "UPDATE job_runs SET created_at = ?1 WHERE id = ?2",
                            rusqlite::params![unique_created_at(), id],
                        )
                        .unwrap();
                    db.jobs()
                        .oneoff_claim_next(None, "inst", current_unix_seconds(), 60)
                        .unwrap()
                        .unwrap();
                    id
                };
                let deps = crate::maintenance::delete::DeleteDeps {
                    iam: Arc::new(arc_swap::ArcSwap::from_pointee(
                        crate::iam::IamState::Disabled,
                    )),
                    admission: crate::admission::build_shared_chain_from_parts(
                        &Default::default(),
                        &[],
                    ),
                };
                Rig {
                    _alone: alone,
                    state: state.clone(),
                    db,
                    deps,
                    id,
                }
            }

            async fn run(&self) -> Result<(), Stop> {
                let job = self.db.lock().await.jobs().run(self.id).unwrap().unwrap();
                let control = crate::jobs::Control::of_run(
                    self.db.clone(),
                    job.id,
                    crate::background::LeaseAlive::always(),
                );
                let holder = Holder {
                    control: Some(&control),
                    deletes: Some(&self.deps),
                    ..Holder::test("inst")
                };
                execute_transfer_phases(&self.db, &self.state, holder, &job).await
            }
        }

        /// A `no_overwrite` move whose destination held the same bytes before the job keeps that
        /// source, also when a throttle makes the job run its first page again.
        #[tokio::test]
        async fn a_redone_first_page_keeps_a_source_whose_destination_was_there_before() {
            let (engine, fake) = s3_engine().await;
            for k in ["src/a.txt", "src/b.txt", "moved/a.txt"] {
                engine
                    .store(Admitted::for_test(), "b", k, b"x", None, Default::default())
                    .await
                    .unwrap();
            }
            let mut p = transfer(
                "moved/",
                vec![item("src/a.txt", "a.txt"), item("src/b.txt", "b.txt")],
            );
            p.no_overwrite = true;
            let state = AppState::for_tests(engine);
            let rig = Rig::new(&state, &p).await;
            for op in ["PUT", "COPY"] {
                fake.fail(op, "moved/b.txt", 503, "SlowDown", u32::MAX);
            }
            let first = rig.run().await;
            assert!(matches!(first, Err(Stop::FailedTransient(_))), "{first:?}");
            fake.clear_faults();
            rig.run().await.unwrap();
            let engine = state.engine.load();
            assert!(
                engine.head("b", "src/a.txt").await.is_ok(),
                "the source of an older copy stays"
            );
            assert!(engine.head("b", "moved/a.txt").await.is_ok());
            assert!(engine.head("b", "moved/b.txt").await.is_ok(), "b is copied");
        }

        /// R33-3: a copy job that a throttle sent back counts the objects of every run once.
        #[tokio::test]
        async fn a_resumed_copy_job_counts_every_object_once() {
            let (engine, fake) = s3_engine().await;
            for k in ["src/a.txt", "src/b.txt", "src/c.txt"] {
                engine
                    .store(Admitted::for_test(), "b", k, b"x", None, Default::default())
                    .await
                    .unwrap();
            }
            let items = vec![
                item("src/a.txt", "a.txt"),
                item("src/b.txt", "b.txt"),
                item("src/c.txt", "c.txt"),
            ];
            let p = transfer("copied/", items);
            let state = AppState::for_tests(engine);
            let rig = Rig::new(&state, &p).await;
            for op in ["PUT", "COPY"] {
                fake.fail(op, "copied/b.txt", 503, "SlowDown", u32::MAX);
            }
            let first = rig.run().await;
            assert!(matches!(first, Err(Stop::FailedTransient(_))), "{first:?}");
            fake.clear_faults();
            rig.run().await.unwrap();
            let row = rig.db.lock().await.jobs().run(rig.id).unwrap().unwrap();
            assert_eq!(
                (
                    row.counters.processed,
                    row.counters.skipped,
                    row.counters.failed
                ),
                (3, 0, 0),
                "{row:?}"
            );
        }

        async fn three_sources() -> (Arc<AppState>, Arc<FakeS3>, TransferParams) {
            let (engine, fake) = s3_engine().await;
            for k in ["src/a.txt", "src/b.txt", "src/c.txt"] {
                engine
                    .store(Admitted::for_test(), "b", k, b"x", None, Default::default())
                    .await
                    .unwrap();
            }
            let items = ["a", "b", "c"].map(|n| item(&format!("src/{n}.txt"), &format!("{n}.txt")));
            let p = transfer("copied/", items.to_vec());
            (AppState::for_tests(engine), fake, p)
        }

        async fn counts(rig: &Rig) -> (i64, i64, i64, i64) {
            let c = rig
                .db
                .lock()
                .await
                .jobs()
                .run(rig.id)
                .unwrap()
                .unwrap()
                .counters;
            (c.processed, c.skipped, c.failed, c.deleted)
        }

        /// A throttled source HEAD is no failure of the object: the job retries it and counts it once.
        #[tokio::test]
        async fn a_throttled_source_head_that_recovers_is_copied_once() {
            let (state, fake, p) = three_sources().await;
            let rig = Rig::of(COPY, &state, &p).await;
            fake.fail("HEAD", "src/b.txt", 503, "SlowDown", u32::MAX);
            let first = rig.run().await;
            assert!(matches!(first, Err(Stop::FailedTransient(_))), "{first:?}");
            fake.clear_faults();
            rig.run().await.unwrap();
            assert_eq!(counts(&rig).await, (3, 0, 0, 0));
            let engine = state.engine.load();
            for n in ["a", "b", "c"] {
                assert!(
                    engine.head("b", &format!("copied/{n}.txt")).await.is_ok(),
                    "{n}"
                );
            }
        }

        /// A source HEAD that never answers fails its item alone after the tries; the rest is copied.
        #[tokio::test]
        async fn a_source_head_that_never_answers_fails_alone_after_five_tries() {
            let (state, fake, p) = three_sources().await;
            let rig = Rig::of(COPY, &state, &p).await;
            fake.fail("HEAD", "src/b.txt", 503, "SlowDown", u32::MAX);
            for _ in 1..crate::jobs::MAX_UNFINISHED_TRIES {
                let r = rig.run().await;
                assert!(matches!(r, Err(Stop::FailedTransient(_))), "{r:?}");
            }
            rig.run().await.unwrap();
            assert_eq!(counts(&rig).await, (2, 0, 1, 0));
            let engine = state.engine.load();
            assert!(engine.head("b", "copied/a.txt").await.is_ok());
            assert!(engine.head("b", "copied/c.txt").await.is_ok());
            assert!(engine.head("b", "copied/b.txt").await.is_err());
        }

        /// A move whose source HEAD is throttled deletes no source, and finishes once the backend answers.
        #[tokio::test]
        async fn a_move_with_a_throttled_source_head_keeps_every_source_until_it_recovers() {
            let (state, fake, mut p) = three_sources().await;
            p.dest_prefix = "moved/".into();
            let rig = Rig::new(&state, &p).await;
            fake.fail("HEAD", "src/b.txt", 503, "SlowDown", u32::MAX);
            let first = rig.run().await;
            assert!(matches!(first, Err(Stop::FailedTransient(_))), "{first:?}");
            fake.clear_faults();
            {
                let engine = state.engine.load();
                for n in ["a", "b", "c"] {
                    assert!(
                        engine.head("b", &format!("src/{n}.txt")).await.is_ok(),
                        "{n}"
                    );
                }
            }
            rig.run().await.unwrap();
            assert_eq!(counts(&rig).await, (3, 0, 0, 3));
            let engine = state.engine.load();
            for n in ["a", "b", "c"] {
                assert!(
                    engine.head("b", &format!("src/{n}.txt")).await.is_err(),
                    "{n}"
                );
                assert!(
                    engine.head("b", &format!("moved/{n}.txt")).await.is_ok(),
                    "{n}"
                );
            }
        }

        /// A throttled source delete of a move leaves the page open: the redo finds the copies
        /// and deletes the rest, and every object counts once.
        #[tokio::test]
        async fn a_throttled_source_delete_of_a_move_is_retried() {
            let (state, fake, mut p) = three_sources().await;
            p.dest_prefix = "moved/".into();
            let rig = Rig::new(&state, &p).await;
            fake.fail("DELETE", "src/b.txt", 503, "SlowDown", u32::MAX);
            let first = rig.run().await;
            assert!(matches!(first, Err(Stop::FailedTransient(_))), "{first:?}");
            fake.clear_faults();
            rig.run().await.unwrap();
            assert_eq!(counts(&rig).await, (3, 0, 0, 3));
            let engine = state.engine.load();
            for n in ["a", "b", "c"] {
                assert!(
                    engine.head("b", &format!("src/{n}.txt")).await.is_err(),
                    "{n}"
                );
                assert!(
                    engine.head("b", &format!("moved/{n}.txt")).await.is_ok(),
                    "{n}"
                );
            }
        }

        /// A source delete that never answers: the item fails alone, its copy stays, the source stays.
        #[tokio::test]
        async fn a_source_delete_that_never_answers_fails_alone_after_five_tries() {
            let (state, fake, mut p) = three_sources().await;
            p.dest_prefix = "moved/".into();
            let rig = Rig::new(&state, &p).await;
            fake.fail("DELETE", "src/b.txt", 503, "SlowDown", u32::MAX);
            for _ in 1..crate::jobs::MAX_UNFINISHED_TRIES {
                let r = rig.run().await;
                assert!(matches!(r, Err(Stop::FailedTransient(_))), "{r:?}");
            }
            rig.run().await.unwrap();
            assert_eq!(counts(&rig).await, (2, 0, 1, 2));
            let engine = state.engine.load();
            assert!(
                engine.head("b", "src/b.txt").await.is_ok(),
                "the source stays"
            );
            assert!(engine.head("b", "moved/b.txt").await.is_ok());
        }

        /// A resumed move whose source is gone asks the destination: a throttled answer is no verdict.
        #[tokio::test]
        async fn a_resumed_move_with_a_throttled_destination_head_stays_open() {
            let (state, fake, mut p) = three_sources().await;
            p.dest_prefix = "moved/".into();
            p.items.truncate(1);
            let first = page(&state, &p, true).await;
            assert_eq!(first.deleted, 1, "{:?}", first.outcomes);
            let redo = || {
                let (state, p) = (state.clone(), p.clone());
                async move {
                    run_page(
                        &state,
                        Admitted::for_test(),
                        &p,
                        0..1,
                        &BulkActor::Unrestricted,
                        true,
                        &Landed(&unique_scope()),
                    )
                    .await
                }
            };
            fake.fail("HEAD", "moved/a.txt", 503, "SlowDown", u32::MAX);
            let open = redo().await;
            assert!(
                matches!(open.outcomes[0], ItemOutcome::Unanswered(_)),
                "{:?}",
                open.outcomes
            );
            fake.clear_faults();
            let done = redo().await;
            assert!(
                matches!(done.outcomes[0], ItemOutcome::AlreadyMoved),
                "{:?}",
                done.outcomes
            );
        }

        /// The quota gate of an overwrite asks the destination: a throttled answer is no quota verdict.
        #[tokio::test]
        async fn a_throttled_destination_head_of_the_quota_gate_stays_open() {
            use crate::census::Census;
            use crate::deltaglider::savings::SavingsTotals;
            use crate::storage::DynStorageBackend;
            let (s3, fake) = crate::storage::fake_s3_backend().await;
            let mut config = crate::config::Config::default();
            config.buckets.insert(
                "b".into(),
                crate::bucket_policy::BucketPolicyConfig {
                    quota_bytes: Some(100),
                    ..Default::default()
                },
            );
            let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(s3);
            let usage = Arc::new(Census::in_memory().unwrap());
            let engine = crate::deltaglider::DeltaGliderEngine::new_with_backend(
                Arc::new(backend),
                &config,
                None,
            )
            .with_census(Some(usage.clone()));
            engine.create_bucket("b").await.unwrap();
            let mut totals = SavingsTotals::default();
            for (key, size) in [("src/a.txt", 10), ("copied/a.txt", 10), ("big.txt", 80)] {
                let stored = engine
                    .store(
                        Admitted::for_test(),
                        "b",
                        key,
                        &vec![7u8; size],
                        None,
                        Default::default(),
                    )
                    .await
                    .unwrap();
                totals.accumulate(&stored.metadata);
            }
            usage
                .overwrite_from_scan(usage.begin_scan("b"), &totals, 1)
                .unwrap();
            let mut state = Arc::try_unwrap(AppState::for_tests(engine)).ok().unwrap();
            state.census = Some(usage);
            let state = Arc::new(state);
            let p = transfer("copied/", vec![item("src/a.txt", "a.txt")]);
            fake.fail("HEAD", "copied/a.txt", 503, "SlowDown", u32::MAX);
            // A client write meets the same throttle as the answer 503 SlowDown.
            let stop = crate::api::handlers::object_helpers::check_quota_for_write(
                &state,
                "b",
                "copied/a.txt",
                10,
            )
            .await
            .unwrap_err();
            let client = crate::api::S3Error::from(stop);
            assert_eq!(client.status_code(), http::StatusCode::SERVICE_UNAVAILABLE);
            assert!(client.to_string().starts_with("SlowDown"), "{client}");
            let done = page(&state, &p, false).await;
            assert!(
                matches!(done.outcomes[0], ItemOutcome::Unanswered(_)),
                "{:?}",
                done.outcomes
            );
            fake.clear_faults();
            let done = page(&state, &p, false).await;
            assert!(
                matches!(done.outcomes[0], ItemOutcome::Copied(_)),
                "an overwrite that adds nothing: {:?}",
                done.outcomes
            );
        }

        /// A `no_overwrite` move keeps the source of an item whose destination was there before
        /// the job, also when a throttled delete makes the page run again.
        #[tokio::test]
        async fn a_redone_page_keeps_a_source_whose_destination_was_there_before() {
            let (engine, fake) = s3_engine().await;
            for k in ["src/a.txt", "src/b.txt", "src/c.txt", "moved/a.txt"] {
                engine
                    .store(Admitted::for_test(), "b", k, b"x", None, Default::default())
                    .await
                    .unwrap();
            }
            let items = ["a", "b", "c"].map(|n| item(&format!("src/{n}.txt"), &format!("{n}.txt")));
            let mut p = transfer("moved/", items.to_vec());
            p.no_overwrite = true;
            let state = AppState::for_tests(engine);
            let rig = Rig::new(&state, &p).await;
            fake.fail("DELETE", "src/c.txt", 503, "SlowDown", u32::MAX);
            let first = rig.run().await;
            assert!(matches!(first, Err(Stop::FailedTransient(_))), "{first:?}");
            fake.clear_faults();
            rig.run().await.unwrap();
            assert_eq!(counts(&rig).await, (2, 1, 0, 2));
            let engine = state.engine.load();
            assert!(
                engine.head("b", "src/a.txt").await.is_ok(),
                "a keeps its source"
            );
            for n in ["b", "c"] {
                assert!(
                    engine.head("b", &format!("src/{n}.txt")).await.is_err(),
                    "{n}"
                );
            }
            for n in ["a", "b", "c"] {
                assert!(
                    engine.head("b", &format!("moved/{n}.txt")).await.is_ok(),
                    "{n}"
                );
            }
        }

        /// The same on a page after the first: the redo starts at the saved cursor.
        #[tokio::test]
        async fn a_redone_second_page_keeps_a_source_whose_destination_was_there_before() {
            let (engine, fake) = s3_engine().await;
            let names: Vec<String> = (0..PAGE_ITEMS + 2).map(|i| format!("k{i:03}")).collect();
            for n in &names {
                engine
                    .store(
                        Admitted::for_test(),
                        "b",
                        &format!("src/{n}"),
                        b"x",
                        None,
                        Default::default(),
                    )
                    .await
                    .unwrap();
            }
            let (older, stuck) = (&names[PAGE_ITEMS], &names[PAGE_ITEMS + 1]);
            engine
                .store(
                    Admitted::for_test(),
                    "b",
                    &format!("moved/{older}"),
                    b"x",
                    None,
                    Default::default(),
                )
                .await
                .unwrap();
            let items = names.iter().map(|n| item(&format!("src/{n}"), n)).collect();
            let mut p = transfer("moved/", items);
            p.no_overwrite = true;
            let state = AppState::for_tests(engine);
            let rig = Rig::new(&state, &p).await;
            for op in ["PUT", "COPY"] {
                fake.fail(op, &format!("moved/{stuck}"), 503, "SlowDown", u32::MAX);
            }
            let first = rig.run().await;
            assert!(matches!(first, Err(Stop::FailedTransient(_))), "{first:?}");
            fake.clear_faults();
            rig.run().await.unwrap();
            assert_eq!(
                counts(&rig).await,
                (PAGE_ITEMS as i64 + 1, 1, 0, PAGE_ITEMS as i64 + 1)
            );
            let engine = state.engine.load();
            assert!(
                engine.head("b", &format!("src/{older}")).await.is_ok(),
                "{older} keeps its source"
            );
            assert!(engine.head("b", &format!("src/{stuck}")).await.is_err());
            assert!(engine.head("b", &format!("moved/{stuck}")).await.is_ok());
        }

        /// R33-7: the failure text of an unreadable source does not start with the verb of the request.
        #[tokio::test]
        async fn the_failure_of_an_unreadable_source_starts_with_plain_words() {
            let (engine, _fake) = s3_engine().await;
            let p = transfer("copied/", vec![item("src/gone.txt", "gone.txt")]);
            let state = AppState::for_tests(engine);
            let done = page(&state, &p, false).await;
            let ItemOutcome::Failed(text) = &done.outcomes[0] else {
                panic!("{:?}", done.outcomes)
            };
            assert!(
                text.starts_with("could not read b/src/gone.txt: "),
                "{text}"
            );
        }

        /// A page done again after a restart: with `no_overwrite`, a
        /// destination with the same bytes is the copy already made, and a
        /// resumed move whose source went counts the item as moved.
        #[tokio::test]
        async fn a_page_done_again_finds_its_own_work() {
            let (engine, _fake) = s3_engine().await;
            let keys = store_deltas(&engine, "e2e/run-1", 2).await;
            let mut p = transfer("moved/", keys.iter().map(|k| item(k, k)).collect());
            p.no_overwrite = true;
            let state = AppState::for_tests(engine);
            let scope = unique_scope();
            let landed = Landed(&scope);
            let first = run_page(
                &state,
                Admitted::for_test(),
                &p,
                0..2,
                &BulkActor::Unrestricted,
                false,
                &landed,
            )
            .await;
            assert!(first
                .outcomes
                .iter()
                .all(|o| matches!(o, ItemOutcome::Copied(_))));
            state
                .engine
                .load()
                .delete(
                    crate::maintenance::gate::Admitted::for_test(),
                    "b",
                    &keys[1],
                    crate::maintenance::gate::Counted::for_test(),
                )
                .await
                .unwrap();

            let again = run_page(
                &state,
                Admitted::for_test(),
                &p,
                0..2,
                &BulkActor::Unrestricted,
                true,
                &landed,
            )
            .await;

            assert!(
                matches!(again.outcomes[0], ItemOutcome::Copied(_)),
                "{:?}",
                again.outcomes
            );
            assert!(
                matches!(again.outcomes[1], ItemOutcome::AlreadyMoved),
                "{:?}",
                again.outcomes
            );
            assert_eq!(again.deleted, 1, "the source still there goes");
        }

        /// A resumed `no_overwrite` move into a listed old name that holds identical copies
        /// (a restore) must keep every source: the name takes no write, so no copy "landed".
        #[tokio::test]
        async fn a_resumed_move_into_a_reserved_name_keeps_every_source() {
            const K: &str = "5555555555555555555555555555555555555555555555555555555555555555";
            let dir = crate::storage::data_dir();
            let make = |listing: &str| {
                crate::config::Config::from_yaml_str(&format!(
                    "storage:\n  filesystem: {}\n  buckets:\n    new:\n      encryption: {{ mode: aes256-gcm-proxy, key: \"{K}\", key_id: new-k{listing} }}\n",
                    dir.path().display()
                ))
                .unwrap()
            };
            let keys = ["x/1.bin".to_string(), "x/2.bin".to_string()];
            let params = |no_overwrite| TransferParams {
                source_bucket: "b".into(),
                dest_bucket: "dst".into(),
                dest_prefix: String::new(),
                items: keys.iter().map(|k| item(k, k)).collect(),
                no_overwrite,
                principal: Principal::bootstrap_admin(),
            };
            // First engine: `dst` holds identical copies (a restore).
            let first = crate::deltaglider::DynEngine::new(&make(""), None)
                .await
                .unwrap();
            for b in ["b", "dst"] {
                first.create_bucket(b).await.unwrap();
            }
            for k in &keys {
                first
                    .store(
                        crate::maintenance::gate::Admitted::for_test(),
                        "b",
                        k,
                        b"same bytes",
                        None,
                        Default::default(),
                    )
                    .await
                    .unwrap();
            }
            let copied = page(&AppState::for_tests(first), &params(false), false).await;
            assert!(copied
                .outcomes
                .iter()
                .all(|o| matches!(o, ItemOutcome::Copied(_))));
            // Second engine: `new` lists `dst`. The resumed move must delete nothing.
            let state = AppState::for_tests(
                crate::deltaglider::DynEngine::new(&make(", previous_locations: [dst]"), None)
                    .await
                    .unwrap(),
            );
            let engine = state.engine.load_full();
            // The admission of every store refuses the name up front; a delete passes.
            for writer in [
                crate::maintenance::gate::Writer::Client,
                crate::maintenance::gate::Writer::Admin,
            ] {
                let store = state
                    .admit(
                        writer,
                        &[("dst", crate::maintenance::gate::WriteKind::Store)],
                    )
                    .await;
                assert!(
                    store.is_err_and(|r| r.reason_kind()
                        == crate::maintenance::gate::RefusalReason::ReservedBucket),
                    "{writer:?}"
                );
                let delete = state
                    .admit(
                        writer,
                        &[("dst", crate::maintenance::gate::WriteKind::FreesSpace)],
                    )
                    .await;
                assert!(delete.is_ok(), "{writer:?}");
            }
            let p = params(true);
            let again = run_page(
                &state,
                Admitted::for_test(),
                &p,
                0..2,
                &BulkActor::Unrestricted,
                true,
                &Landed(&unique_scope()),
            )
            .await;
            assert_eq!(again.deleted, 0, "{:?}", again.outcomes);
            assert!(
                again
                    .outcomes
                    .iter()
                    .all(|o| matches!(o, ItemOutcome::Failed(_))),
                "{:?}",
                again.outcomes
            );
            for k in &keys {
                assert!(engine.head("b", k).await.is_ok(), "{k} was deleted");
            }
        }
    }

    /// The quota gate: a copy over an object nets the size of the object it
    /// replaces, as a client PUT does: at the quota, replacing 10 B with
    /// 10 B adds nothing and is allowed.
    #[tokio::test]
    async fn a_copy_over_an_object_nets_its_size() {
        use crate::census::Census;
        use crate::deltaglider::savings::SavingsTotals;
        use crate::storage::{DynStorageBackend, FilesystemBackend};
        let tmp = crate::storage::data_dir();
        let mut config = crate::config::Config::default();
        config.buckets.insert(
            "b".into(),
            crate::bucket_policy::BucketPolicyConfig {
                quota_bytes: Some(100),
                ..Default::default()
            },
        );
        let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(
            FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
                .await
                .unwrap(),
        );
        let usage = Arc::new(Census::in_memory().unwrap());
        let engine = crate::deltaglider::DeltaGliderEngine::new_with_backend(
            Arc::new(backend),
            &config,
            None,
        )
        .with_census(Some(usage.clone()));
        engine.create_bucket("b").await.unwrap();
        let mut totals = SavingsTotals::default();
        for (key, size) in [("src/k.jpg", 10), ("copy/k.jpg", 10), ("big.jpg", 80)] {
            let stored = engine
                .store(
                    crate::maintenance::gate::Admitted::for_test(),
                    "b",
                    key,
                    &vec![7u8; size],
                    None,
                    Default::default(),
                )
                .await
                .unwrap();
            totals.accumulate(&stored.metadata);
        }
        // A Rescan: the counter row is ground truth now (100 of 100 B).
        usage
            .overwrite_from_scan(usage.begin_scan("b"), &totals, 1)
            .unwrap();
        let mut state = Arc::try_unwrap(AppState::for_tests(engine)).ok().unwrap();
        state.census = Some(usage);
        let state = Arc::new(state);
        let mut p = params("copy/", vec![item("src/k.jpg", "k.jpg")]);
        (p.source_bucket, p.dest_bucket) = ("b".into(), "b".into());

        let done = run_page(
            &state,
            Admitted::for_test(),
            &p,
            0..1,
            &BulkActor::Unrestricted,
            false,
            &Landed("quota-net"),
        )
        .await;

        assert!(
            matches!(done.outcomes[0], ItemOutcome::Copied(_)),
            "a copy that adds nothing was refused: {:?}",
            done.outcomes
        );
    }

    /// D1 (6b): a page whose future is dropped while its write is in flight
    /// keeps the bucket's write count until the write returns.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_dropped_page_keeps_its_write_count_until_its_write_lands() {
        use crate::deltaglider::{DeltaGliderEngine, DynEngine};
        use crate::storage::DynStorageBackend;
        use std::time::Duration;
        let dir = crate::storage::data_dir();
        let faulty = crate::storage::FaultyFs::new(
            crate::storage::FilesystemBackend::new(crate::storage::marked_root(dir.path()))
                .await
                .unwrap(),
        );
        let faults = faulty.faults.clone();
        let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(faulty);
        let engine: DynEngine = DeltaGliderEngine::new_with_backend(
            Arc::new(backend),
            &crate::config::Config::default(),
            None,
        );
        for b in ["b", "dst"] {
            engine.create_bucket(b).await.unwrap();
        }
        let keys = crate::deltaglider::store_deltas(&engine, "run", 3).await;
        let mut p = params("copy/", vec![item(&keys[1], "x.zip")]);
        (p.source_bucket, p.dest_bucket) = ("b".into(), "dst".into());
        let state = AppState::for_tests(engine);
        let release = Arc::new(tokio::sync::Notify::new());
        let hook_release = release.clone();
        faults.hook(
            crate::storage::FaultPoint::PutDelta,
            "dst/copy/x.zip",
            Arc::new(move || {
                let r = hook_release.clone();
                futures::FutureExt::boxed(async move { r.notified().await })
            }),
        );
        let cut = tokio::time::timeout(
            Duration::from_millis(800),
            run_page(
                &state,
                Admitted::for_test(),
                &p,
                0..1,
                &BulkActor::Unrestricted,
                false,
                &Landed("dropped-page"),
            ),
        )
        .await;
        assert!(cut.is_err(), "the copy must still wait for its write");
        assert!(
            faults.fired(crate::storage::FaultPoint::PutDelta, "dst/copy/x.zip") > 0,
            "the copy never reached its write"
        );
        let gate = state.write_gate.clone();
        assert!(
            gate.inflight_writes("dst") > 0,
            "the count ended while the write was still pending"
        );
        let drain_gate = gate.clone();
        let drain = tokio::spawn(async move {
            crate::maintenance::worker::drain_inflight_writes_within(
                &drain_gate,
                "dst",
                Duration::from_secs(30),
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!drain.is_finished(), "the drain returned before the write");
        release.notify_one();
        tokio::time::timeout(Duration::from_secs(10), drain)
            .await
            .expect("the drain ends once the write landed")
            .unwrap()
            .expect("drained");
        let engine = state.engine.load_full();
        assert!(engine.head("dst", "copy/x.zip").await.is_ok(), "landed");
    }
}
