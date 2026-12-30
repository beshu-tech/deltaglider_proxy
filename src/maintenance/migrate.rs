// SPDX-License-Identifier: BUSL-1.1

//! `kind = "migrate"` maintenance jobs: move a bucket between backends as
//! a durable, resumable, WRITE-GATED background job.
//!
//! This replaces the old synchronous admin handler, which ran the whole
//! copy inside one HTTP request with no progress, no resume, and — the
//! real bug — no write gate: a client write landing on the source after
//! its key was copied produced a STALE object on the destination after
//! the flip. Here the gate is armed at job creation (same machinery as
//! re-encryption), freezing the source write-set through the flip.
//!
//! Phases (resumable via the run's `phase` + `cursor` in `job_runs`):
//!
//! 1. **stage** — insert the transient route `__dgmigrate_<bucket>_<n>` →
//!    `{backend: target, alias: bucket}` (PERSISTED to the config file so
//!    a crash leaves it visible to the boot reconcile), create the real
//!    bucket on the target, drain in-flight source writes.
//! 2. **copy** — paginate the source; HEAD-skip already-copied keys
//!    (idempotent resume); `dg-migration` provenance. ANY copy failure
//!    fails the job — migrate never flips on a partial copy.
//!    Every page RE-ASSERTS the transient route: an admin config apply
//!    mid-job replaces `cfg.buckets` wholesale, and without the route the
//!    copies would land on the DEFAULT backend.
//! 3. **verify** — re-list the source, HEAD every key on the transient.
//! 4. **flip** — one config transaction: real bucket `backend = target`,
//!    transient removed, persisted. The write gate is cleared IMMEDIATELY
//!    after the flip (clients resume against the new backend; the
//!    optional cleanup below doesn't need the gate).
//! 5. **cleanup** — optional `delete_source`: a second transient route to
//!    the OLD backend, delete every copied key through it, remove the
//!    route. Delete failures and a stopped sweep are recorded but do not
//!    fail the migration (the flip already happened): the job settles
//!    `completed` with a note.
//!
//! Cancellation: checked every `CANCEL_CHECK_EVERY` objects. Pre-flip →
//! release the source gate, delete the staged copies THIS job made (by
//! their job-stamped `dg-migration` value), unwind the transient route
//! and settle `cancelled` (source untouched, still authoritative). A
//! pre-flip failure unwinds the same way. The flip itself is not
//! interruptible; during cleanup a cancel stops deleting and settles with
//! a note.
//!
//! Single-instance only: the route flip mutates THIS instance's config
//! file + engine, and config sync carries IAM tables, not routing. A peer
//! keeps routing the bucket to the source, its write gate never arms, and
//! cleanup deletes the writes it accepts. So `start_migrate` refuses (409)
//! while a coordination bucket is configured ([`multi_instance_refusal`]).

use std::collections::HashSet;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tracing::info;

use crate::api::handlers::AppState;
use crate::config_apply::ConfigMutator;
use crate::config_db::JobsDb;
use crate::deltaglider::{
    CounterPrior, DeleteHooks, DeleteItem, DeleteOutcome, DynEngine, ListObjectsPage, StoredForms,
};
use crate::job_loop::{retry_transient, ListFailure, MAX_JOB_PAGES};
use crate::jobs::{ListError, ObjectWalk, OnBudget, WalkStep};
use crate::transfer::{
    content_verdict, copy_object_known, ContentVerdict, ObjectTransferRequest, TransferProvenance,
};

use super::paged::{list_job_keys, phase_walk, BackgroundCount, KeyPage};
use super::worker::{
    after_run, current_row, drain_inflight_writes, persist_flushed, record_failure, resumable_in,
    AfterRun, Counters, Durable, Holder,
};
use crate::config_db::job_store::{JobRun, RunStatus};
use crate::jobs::Stop;

pub const TRANSIENT_PREFIX: &str = "__dgmigrate_";

/// A `__dgmigrate_*` name is the migrate job's staging route, never a bucket a person sees.
pub fn is_transient_route(name: &str) -> bool {
    name.starts_with(TRANSIENT_PREFIX)
}

/// Drop the staging routes from a map that an admin response lists.
pub fn hide_transient_routes<V>(routes: &mut std::collections::BTreeMap<String, V>) {
    routes.retain(|name, _| !is_transient_route(name));
}

/// `cfg` without its staging routes and their env templates: what every export writes.
pub fn without_transient_routes(cfg: &crate::config::Config) -> crate::config::Config {
    let mut out = cfg.clone();
    let names: Vec<String> = out
        .buckets
        .keys()
        .filter(|n| is_transient_route(n))
        .cloned()
        .collect();
    for name in names {
        out.buckets.remove(&name);
        out.env_refs
            .drop_templates_under(&format!("/buckets/{name}"));
    }
    out
}

/// A request write: the staging routes of `incoming` become those of `old` (the
/// live config, under the config write guard). Returns one text per route that
/// the request names with another value; that value is not applied. `merged`: the
/// request is a patch over the live config, so a live route it lacks was removed by it.
pub(crate) fn adopt_live_routes(
    old: &crate::config::Config,
    incoming: &mut crate::config::Config,
    merged: bool,
) -> Vec<String> {
    let under = |path: &str, name: &str| {
        path.strip_prefix(&format!("/buckets/{name}"))
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    let redacted = |p: &crate::bucket_policy::BucketPolicyConfig| {
        let mut p = p.clone();
        if let Some(enc) = p.encryption.as_mut() {
            enc.redact_secrets();
        }
        p
    };
    let named: Vec<String> = incoming
        .buckets
        .keys()
        .filter(|n| is_transient_route(n))
        .cloned()
        .collect();
    let running = |name: &str| {
        format!("`{name}` is an internal route of a running migrate job. Its running value stays")
    };
    let mut texts: Vec<String> = old
        .buckets
        .keys()
        .filter(|n| merged && is_transient_route(n) && !incoming.buckets.contains_key(*n))
        .map(|n| running(n))
        .collect();
    for name in named {
        let Some(policy) = incoming.buckets.remove(&name) else {
            continue;
        };
        incoming.env_refs.templates.retain(|p, _| !under(p, &name));
        match old.buckets.get(&name) {
            None => texts.push(format!(
                "`{name}` is an internal route of a migrate job that is not running. It was not \
                 applied"
            )),
            Some(live) if redacted(live) != redacted(&policy) => texts.push(running(&name)),
            Some(_) => {}
        }
    }
    for (name, policy) in old.buckets.iter().filter(|(n, _)| is_transient_route(n)) {
        incoming.buckets.insert(name.clone(), policy.clone());
        incoming.env_refs.templates.extend(
            old.env_refs
                .templates
                .iter()
                .filter(|(p, _)| under(p, name))
                .map(|(p, t)| (p.clone(), t.clone())),
        );
    }
    texts
}

/// `Some(message)` when `new` creates, changes or removes a `__dgmigrate_*` route
/// of `old`. Such a route is the migrate job's own: no request touches one, and a
/// request that leaves it as it is (a save while the job runs) is no change.
pub(crate) fn reserved_route_change(
    old: &crate::config::Config,
    new: &crate::config::Config,
) -> Option<String> {
    let routes = |c: &crate::config::Config| {
        c.buckets
            .iter()
            .filter(|(name, _)| is_transient_route(name))
            .map(|(name, policy)| (name.clone(), policy.clone()))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let (before, after) = (routes(old), routes(new));
    let touched = after
        .iter()
        .find(|(name, policy)| before.get(*name) != Some(*policy))
        .map(|(name, _)| name)
        .or_else(|| before.keys().find(|name| !after.contains_key(*name)))?;
    Some(format!(
        "The name `{touched}` belongs to a migrate job. No request can create, change or \
         remove a name that starts with `{TRANSIENT_PREFIX}`"
    ))
}
const PAGE_SIZE: u32 = 1000;

/// What the migrate does with objects that already sit in the destination
/// bucket.
///
/// `Empty` (default): the destination must hold no objects. A destination
/// with objects is usually the safety copy of an earlier move; copying on
/// top of it brings back every object deleted at the source since then.
/// `Mirror`: the destination becomes an exact copy of the source — objects
/// absent at the source are deleted before the flip (audited).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MigrateTarget {
    #[default]
    Empty,
    Mirror,
}

impl MigrateTarget {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::Mirror => "mirror",
        }
    }
}

/// Kind-specific parameters carried in `job_runs.params` (JSON).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrateParams {
    pub target_backend: String,
    pub delete_source: bool,
    pub transient_key: String,
    pub from_backend: String,
    /// Absent in rows written before the option existed → `Empty`.
    #[serde(default)]
    pub target: MigrateTarget,
    /// The copy waited for disk space while the gate let deletes into the
    /// source pass (`worker::disk_wait_is_safe`). A client delete of a key
    /// that was copied already leaves it on the destination, so the verify
    /// prunes the destination of every key that the source lacks.
    #[serde(default)]
    pub disk_wait: bool,
}

/// Pages the stage phase lists to count the destination (the count in the
/// refusal is "at least N" past this).
const DEST_COUNT_MAX_PAGES: usize = 10;

/// Pure: may a migrate in `mode` start on a destination that holds
/// `existing` objects (`more` = the count stopped at the page cap)?
pub fn destination_check(
    mode: MigrateTarget,
    existing: u64,
    more: bool,
    dest_bucket: &str,
    target_backend: &str,
) -> Result<(), String> {
    if mode == MigrateTarget::Mirror || existing == 0 {
        return Ok(());
    }
    Err(format!(
        "destination bucket '{dest_bucket}' on backend '{target_backend}' already holds \
         {}{existing} object(s). A migrate copies on top of them, so objects deleted at the \
         source since that copy was made come back. Empty the destination first, or start \
         the move again with \"Make the destination an exact mirror\" (API: \"target\": \
         \"mirror\"): objects absent at the source are then deleted from the destination.",
        if more { "at least " } else { "" }
    ))
}

/// Pure: the note of a migrate that a transient fault stopped after its copies began.
pub fn copies_kept_note(cause: &str, target_backend: &str) -> String {
    format!(
        "{cause} — the copies made so far stay on backend '{target_backend}'. To reuse them, \
         start the migration again with \"Make the destination an exact mirror of the \
         source\" turned on: it copies only what differs. Or empty the destination bucket first."
    )
}

/// Pure: the `dg-migration` provenance value. It carries the job id, so a
/// pre-flip cancel removes exactly the copies THIS job made.
pub fn provenance_value(params: &MigrateParams, job_id: i64) -> String {
    format!(
        "{}->{}#job{job_id}",
        params.from_backend, params.target_backend
    )
}

/// Where the refusal below sends the operator.
pub const MIGRATE_DOC_URL: &str =
    "https://deltaglider.com/docs/how-to/move-a-bucket-between-backends";

/// Pure: refuse a migrate on a multi-instance deployment (a coordination
/// bucket is set). Bucket routing is per-instance YAML; config sync does not
/// carry it, so peers would keep writing to the source that cleanup deletes.
pub fn multi_instance_refusal(config_sync_bucket: Option<&str>) -> Option<String> {
    let bucket = config_sync_bucket.filter(|b| !b.is_empty())?;
    Some(format!(
        "migrate is refused on a multi-instance deployment (config_sync_bucket \
         '{bucket}' is set): the routing flip changes only this instance's \
         config, config sync does not carry routing, so the other instances \
         keep writing to the source that cleanup deletes. Run the move on a \
         single instance, see {MIGRATE_DOC_URL}"
    ))
}

pub fn parse_params(json: &str) -> Result<MigrateParams, String> {
    serde_json::from_str(json).map_err(|e| format!("invalid migrate params: {e}"))
}

/// Phase order. `stage`/`copy`/`verify` are pre-flip (cancel = unwind,
/// source authoritative); `flip`/`cleanup` are post-flip.
pub const PHASES: [&str; 5] = ["stage", "copy", "verify", "flip", "cleanup"];

pub fn is_pre_flip(phase: &str) -> bool {
    matches!(phase, "stage" | "copy" | "verify")
}

/// Should the write gate be ARMED while resuming a migrate at this phase?
///
/// Armed for every phase up to AND INCLUDING `flip`: a crash can persist
/// `phase="flip"` BEFORE the atomic flip actually runs (migrate.rs persists
/// the phase, then executes the flip), so a resume at `flip` may still route
/// the bucket to the SOURCE — client writes there must be gated, or they land
/// on the soon-abandoned backend and are lost (permanently, with
/// delete_source). Only `cleanup` is truly post-flip: the bucket is live on
/// the new backend and gating it would 503 clients during the source sweep.
pub fn gate_armed_during(phase: &str) -> bool {
    phase != "cleanup"
}

/// Should a job that FAILED in `phase` unwind its staging route?
/// Pre-flip phases: yes (source untouched). The flip itself: also yes —
/// `mutate_and_apply_strict` is atomic (rollback on rebuild OR persist
/// failure), so a failed flip leaves the source authoritative and the
/// staging route is just litter. Only `cleanup` failures keep routes
/// alone (the migration already happened; cleanup removes its own).
pub fn unwinds_on_failure(phase: &str) -> bool {
    phase != "cleanup"
}

/// Does the live config route `bucket` to `target`? Once it does, the flip
/// has happened and the target holds the LIVE bucket.
pub fn routed_to_target(cfg: &crate::config::Config, bucket: &str, target: &str) -> bool {
    cfg.buckets
        .get(bucket)
        .and_then(|p| p.backend.as_deref().map(|b| b == target))
        .unwrap_or(false)
}

/// THE rule for an unwind (delete the staged copies and the staging route):
/// the phase must be one that unwinds AND the live config must not route the
/// bucket to the target. The row can name a phase before the flip while the
/// config is already flipped (a save after the flip failed, or a power loss
/// reverted the row), and the unwind would then delete live data.
pub fn unwind_allowed(phase: &str, routed_to_target: bool) -> bool {
    unwinds_on_failure(phase) && !routed_to_target
}

/// First free `__dgmigrate_<bucket>_<n>` name.
pub fn pick_transient_key(bucket_key: &str, taken: &dyn Fn(&str) -> bool) -> String {
    let mut n = 0u32;
    loop {
        let candidate = format!("{TRANSIENT_PREFIX}{bucket_key}_{n}");
        if !taken(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

/// Transient policies in the config that no ACTIVE migrate job references
/// — boot-reconcile removes exactly these (a crashed-then-resumed job's
/// transient stays for the job to reuse).
pub fn orphaned_transients<'a>(
    config_bucket_keys: impl Iterator<Item = &'a str>,
    active: &HashSet<String>,
) -> Vec<String> {
    config_bucket_keys
        .filter(|k| k.starts_with(TRANSIENT_PREFIX) && !active.contains(*k))
        .map(String::from)
        .collect()
}

/// Pure: the bucket's name ON its backend, with the routing table's rule:
/// an `alias` applies only to a policy with an explicit `backend`. The migrate
/// keeps this real name on the target (the flip pins the alias to it), so the
/// flip finds the copies and the cleanup deletes the real source — never an
/// unrelated bucket that happens to carry the virtual name.
pub fn real_bucket_name<'a>(
    buckets: &'a std::collections::BTreeMap<String, crate::bucket_policy::BucketPolicyConfig>,
    bucket: &'a str,
) -> &'a str {
    match buckets.get(bucket) {
        Some(p) if p.backend.is_some() => p.alias.as_deref().unwrap_or(bucket),
        _ => bucket,
    }
}

/// Pure: the OTHER configured virtual names that store into the storage a
/// migrate of `bucket` deletes from: its real bucket on `from_backend` (the
/// cleanup with `delete_source`) or on `target_backend` (the `mirror`
/// prune). The write gate and the cleanup match the migrated name only, so
/// a write through an alias is neither gated nor copied, and the cleanup
/// deletes it. The job's own transient routes do not count. An unrouted
/// bare name never counts: the router skips storage that an alias owns
/// (`alias_owns_real_bucket` in `storage/routing.rs`).
pub fn aliases_of(
    cfg: &crate::config::Config,
    bucket: &str,
    from_backend: &str,
    target_backend: &str,
) -> Vec<String> {
    let bucket = bucket.to_ascii_lowercase();
    let real = real_bucket_name(&cfg.buckets, &bucket).to_ascii_lowercase();
    let on = |backend: &str| crate::config::StorageKey {
        backend: Some(backend.to_string()),
        real_bucket: real.clone(),
    };
    let (source, target) = (on(from_backend), on(target_backend));
    cfg.buckets
        .keys()
        .filter(|name| **name != bucket && !name.starts_with(TRANSIENT_PREFIX))
        .filter(|name| {
            let key = cfg.storage_key_of(name);
            key.may_share(&source) || key.may_share(&target)
        })
        .cloned()
        .collect()
}

/// The refusal text of [`aliases_of`], or `None` when no alias exists.
pub fn alias_refusal(bucket: &str, aliases: &[String]) -> Option<String> {
    (!aliases.is_empty()).then(|| {
        format!(
            "bucket '{bucket}' shares its storage with {}: the migrate gates and copies only \
             '{bucket}', so the cleanup would delete objects written through the other \
             name(s). Remove the alias first, or migrate by hand.",
            aliases
                .iter()
                .map(|a| format!("'{a}'"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    })
}

/// Proof that the deferred copy writes are durable. Only [`flush_copies`]
/// makes one, and [`persist_flushed`] (the only save this file can reach)
/// takes one, so every migrate save waits for a successful flush. That save
/// gives back a [`Durable`], which the flip and the cleanup take.
pub(crate) struct Flushed(());

/// Save progress only after the copies made so far are durable. The copy
/// phase writes without the per-object fsync (`storage::with_deferred_fsync`),
/// so a cursor saved first could point past a copy that a crash loses. A
/// failed flush saves nothing and fails the phase (the source stays
/// authoritative). A failed save stops the phase too (see
/// [`persist_flushed`]); only a successful one gives the [`Durable`] proof.
async fn save_after_flush<F, S, Fut>(flush: F, save: S) -> Result<Durable, Stop>
where
    F: std::future::Future<Output = Result<Flushed, crate::deltaglider::EngineError>>,
    S: FnOnce(Flushed) -> Fut,
    Fut: std::future::Future<Output = Result<Durable, Stop>>,
{
    let flushed = flush
        .await
        .map_err(|e| format!("could not make the copied objects durable: {e}"))?;
    save(flushed).await
}

/// Flush the deferred copy writes of the live engine (every backend).
async fn flush_copies(state: &Arc<AppState>) -> Result<Flushed, crate::deltaglider::EngineError> {
    let engine = state.engine.load().clone();
    engine.flush_pending().await?;
    Ok(Flushed(()))
}

/// Which target copies a resumed copy phase must re-copy instead of trusting
/// their metadata. The copies after the last checkpoint were not durable, and
/// a crash can leave such a file with its metadata but without its data. They
/// all lie in the page at the saved token, so the first resumed page is
/// re-copied. A restart from page 0 (poisoned token) never reaches that page
/// first, so it re-copies the whole phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RecopyScope {
    None,
    FirstPage,
    WholePhase,
}

impl RecopyScope {
    fn on_resume(resumed_in_copy: bool) -> Self {
        if resumed_in_copy {
            Self::FirstPage
        } else {
            Self::None
        }
    }

    fn on_restart_fresh(self) -> Self {
        match self {
            Self::None => Self::None,
            _ => Self::WholePhase,
        }
    }

    fn after_page(self) -> Self {
        match self {
            Self::FirstPage => Self::None,
            s => s,
        }
    }

    fn recopies(self) -> bool {
        self != Self::None
    }
}

/// HEADs of one key that a migrate sends before it gives up on a
/// transient error.
const HEAD_ATTEMPTS: u32 = 3;

/// A HEAD that did not answer: its object is neither there nor missing.
#[derive(Debug)]
struct HeadFailed {
    /// A timeout, a 5xx or a throttle (after [`HEAD_ATTEMPTS`]).
    transient: bool,
    message: String,
}

impl HeadFailed {
    /// The phase stop: a transient failure keeps the staged copies.
    fn stop(self) -> Stop {
        if self.transient {
            Stop::FailedTransient(self.message)
        } else {
            Stop::Failed(self.message)
        }
    }
}

/// HEAD `bucket/key` (both stored forms): `Ok(None)` only when the object
/// does not exist. A transient error is sent again ([`HEAD_ATTEMPTS`] in
/// all).
async fn head_retrying(
    engine: &DynEngine,
    bucket: &str,
    key: &str,
) -> Result<Option<(crate::types::FileMetadata, StoredForms)>, HeadFailed> {
    let mut attempt = 0u32;
    loop {
        let e = match engine.head_listed(bucket, key, None).await {
            Ok(found) => return Ok(Some(found)),
            Err(e) if e.is_not_found() => return Ok(None),
            Err(e) => e,
        };
        attempt += 1;
        let transient = ListFailure::of(&e) == ListFailure::Transient;
        if transient && attempt < HEAD_ATTEMPTS {
            tokio::time::sleep(std::time::Duration::from_millis(250 * u64::from(attempt))).await;
            continue;
        }
        return Err(HeadFailed {
            transient,
            message: format!("could not check '{key}' in '{bucket}': {e}"),
        });
    }
}

/// Does the target hold the source's version of `key`? Only a target
/// that answers "not found" is `Missing`: a target HEAD that times out
/// (or answers 5xx) is retried, then an error. Any HEAD error read as
/// `Missing`, so one timeout in verify failed the job and deleted every
/// staged copy.
///
/// `source_form`: the one stored form of the source key that the source
/// listing proved (the write gate freezes the source): one HEAD, not two.
async fn copy_verdict_for(
    engine: &DynEngine,
    (source_bucket, target_bucket): (&str, &str),
    key: &str,
    source_form: Option<crate::storage::ObjectVariant>,
    desired: Option<&super::DesiredEncryption>,
) -> Result<(ContentVerdict, bool), HeadFailed> {
    copy_check(
        engine,
        (source_bucket, target_bucket),
        key,
        source_form,
        desired,
    )
    .await
    .map(|check| (check.verdict, check.at_rest_ok))
}

/// What the skip check of a copy read ([`copy_check`]).
struct CopyCheck {
    verdict: ContentVerdict,
    /// What the target key holds: the copy's prior. Nothing else writes
    /// the target (the staging route is gated from its creation), so it
    /// stays true until the copy writes.
    target: CounterPrior,
    /// The source's metadata, when the check read it.
    source: Option<crate::types::FileMetadata>,
    /// The target object is stored in the at-rest form that the staging
    /// route's encryption asks for (true when the check has no desired
    /// form, e.g. native SSE). A copy that a different config wrote (the
    /// bucket's encryption changed mid-job, or a mirror destination) is
    /// copied again; verify refuses one that still differs.
    at_rest_ok: bool,
}

/// [`copy_verdict_for`], and what it read.
async fn copy_check(
    engine: &DynEngine,
    (source_bucket, target_bucket): (&str, &str),
    key: &str,
    source_form: Option<crate::storage::ObjectVariant>,
    desired: Option<&super::DesiredEncryption>,
) -> Result<CopyCheck, HeadFailed> {
    let Some((dst, forms)) = head_retrying(engine, target_bucket, key).await? else {
        return Ok(CopyCheck {
            verdict: ContentVerdict::Missing,
            target: CounterPrior::Absent,
            source: None,
            at_rest_ok: true,
        });
    };
    let at_rest_ok = desired.is_none_or(|d| !super::needs_rewrite(&dst.user_metadata, d));
    let (verdict, source) = match engine.head_listed(source_bucket, key, source_form).await {
        Ok((src, _)) => (content_verdict(&src, Some(&dst)), Some(src)),
        // The copy (or verify) reports the source error itself.
        Err(_) => (ContentVerdict::Unknown, None),
    };
    Ok(CopyCheck {
        verdict,
        target: CounterPrior::Present {
            object: Box::new(dst),
            forms,
        },
        source,
        at_rest_ok,
    })
}

/// One page of `bucket` (all keys, no metadata), a transient error retried
/// with the same token, as the walk driver does.
async fn list_page_retrying(
    engine: &DynEngine,
    bucket: &str,
    token: Option<&str>,
    context: &str,
) -> Result<ListObjectsPage, ListError> {
    retry_transient(
        context,
        || engine.list_objects(bucket, "", None, PAGE_SIZE, token, false),
        ListFailure::of,
    )
    .await
    .map_err(|e| ListError::engine(context, &e))
}

/// Delete `keys` of `bucket` through the engine's batch: one reclaim check
/// per folder, several folders at once (a per-key delete listed the folder
/// after every key). `proceed` stops the batch between keys (cancel,
/// shutdown). Returns each key's outcome, in order.
async fn delete_keys(
    engine: &DynEngine,
    bucket: &str,
    items: Vec<DeleteItem>,
    proceed: &(dyn Fn() -> bool + Send + Sync),
) -> Vec<DeleteOutcome> {
    let hold = super::gate::Admitted::job_hold(&[(bucket, super::gate::WriteKind::FreesSpace)]);
    engine
        .delete_batch(
            &hold,
            bucket,
            items,
            DeleteHooks {
                proceed: Some(proceed),
                on_outcome: None,
                post_commit: None,
                // The job holds the transient route itself.
                counted: super::gate::Counted::NoGate(super::gate::NoGateReason::maintenance_job()),
            },
        )
        .await
}

/// The pause before a delete sweep asks again after a backend that did not answer.
fn sweep_pause(sweeps: u32) -> std::time::Duration {
    std::time::Duration::from_millis(250 * u64::from(sweeps.min(4)))
}

/// What a cleanup sweep does with the keys that the backend did not answer for.
#[derive(Debug, PartialEq, Eq)]
enum OpenSweep {
    /// Every key was answered.
    Clear,
    /// List the page again.
    Again,
    /// The tries are used up: each key fails with its own text.
    GiveUp,
}

/// Pure: `unanswered` keys in this sweep, which is the `sweeps`-th in a row to leave one.
fn open_sweep(unanswered: usize, sweeps: u32) -> OpenSweep {
    match (unanswered, sweeps) {
        (0, _) => OpenSweep::Clear,
        (_, n) if n < crate::jobs::MAX_UNFINISHED_TRIES => OpenSweep::Again,
        _ => OpenSweep::GiveUp,
    }
}

/// Pure: how a post-flip cleanup settles, or `None` for a clean sweep (the
/// worker then settles from the row counters). The migration already
/// happened, so every outcome is a `completed*` status with a note: a failed
/// delete or a stopped sweep leaves source objects behind (`_with_errors`).
fn cleanup_settlement(
    cancelled: bool,
    delete_failures: u32,
    stopped: Option<&str>,
) -> Option<(RunStatus, String)> {
    let failures = if delete_failures > 0 {
        format!(" ({delete_failures} failure(s))")
    } else {
        String::new()
    };
    let note = if let Some(reason) = stopped {
        format!("source cleanup stopped{failures}: {reason} — remaining source objects can be removed manually")
    } else if cancelled {
        format!("source cleanup stopped by cancel{failures} — remaining source objects can be removed manually")
    } else if delete_failures > 0 {
        format!("source cleanup incomplete{failures} — remaining source objects can be removed manually")
    } else {
        return None;
    };
    Some((RunStatus::Completed, note))
}

/// Ensure the transient (or cleanup) route to `bucket`'s real name on
/// `backend` exists in the live config — idempotent; re-run per page
/// because a config apply can wipe it.
async fn ensure_route(
    mutator: &ConfigMutator,
    route_key: &str,
    backend: &str,
    bucket: &str,
    context: &str,
) -> Result<(), String> {
    let present = {
        let cfg = mutator.read().await;
        let real = real_bucket_name(&cfg.buckets, bucket).to_string();
        let route = route_policy(cfg.buckets.get(bucket), backend, &real);
        cfg.buckets
            .get(route_key)
            .is_some_and(|p| same_route(p, &route))
    };
    if present {
        return Ok(());
    }
    let (route_key, bucket, backend) = (
        route_key.to_string(),
        bucket.to_string(),
        backend.to_string(),
    );
    mutator
        .mutate_and_apply(context, move |cfg| {
            insert_route(cfg, &route_key, &bucket, &backend)
        })
        .await
}

/// THE staging-route edit: the route `route_key` to the real bucket of `bucket` on
/// `backend`. It declares the copy of the encryption block; the job start tries it first.
pub(crate) fn insert_route(
    cfg: &mut crate::config::Config,
    route_key: &str,
    bucket: &str,
    backend: &str,
) {
    let real = real_bucket_name(&cfg.buckets, bucket).to_string();
    let route = route_policy(cfg.buckets.get(bucket), backend, &real);
    cfg.env_refs.derive_templates(
        &format!("/buckets/{bucket}/encryption"),
        &format!("/buckets/{route_key}/encryption"),
    );
    cfg.buckets.insert(route_key.to_string(), route);
}

/// Pure: the policy of a route to the real bucket `alias` on `backend`.
/// It stores objects as the bucket `source` does (its compression, its
/// delta ratio and its own encryption): with the defaults, a migrate of a
/// bucket that has compression off stored its files as deltas. A bucket's
/// `encryption` override travels with it (issue #116, owner decision): the
/// copies on the target are written with the bucket's key, and the flip
/// moves the override with the bucket.
fn route_policy(
    source: Option<&crate::bucket_policy::BucketPolicyConfig>,
    backend: &str,
    alias: &str,
) -> crate::bucket_policy::BucketPolicyConfig {
    crate::bucket_policy::BucketPolicyConfig {
        backend: Some(backend.to_string()),
        alias: Some(alias.to_string()),
        compression: source.and_then(|p| p.compression),
        max_delta_ratio: source.and_then(|p| p.max_delta_ratio),
        encryption: source.and_then(|p| p.encryption.clone()),
        ..Default::default()
    }
}

/// Pure: does the existing route `p` already hold `want`?
fn same_route(
    p: &crate::bucket_policy::BucketPolicyConfig,
    want: &crate::bucket_policy::BucketPolicyConfig,
) -> bool {
    p.backend == want.backend
        && p.alias == want.alias
        && p.compression == want.compression
        && p.max_delta_ratio == want.max_delta_ratio
        && p.encryption == want.encryption
}

async fn remove_routes(mutator: &ConfigMutator, keys: &[String], context: &str) {
    let any_present = {
        let cfg = mutator.read().await;
        keys.iter().any(|k| cfg.buckets.contains_key(k))
    };
    if !any_present {
        return;
    }
    let keys = keys.to_vec();
    if let Err(e) = mutator
        .mutate_and_apply(context, move |cfg| {
            for k in &keys {
                cfg.buckets.remove(k);
                cfg.env_refs.drop_templates_under(&format!("/buckets/{k}"));
            }
        })
        .await
    {
        tracing::warn!("migrate: failed to remove transient route(s): {e}");
    }
}

/// Count the objects in `bucket` (a route), up to [`DEST_COUNT_MAX_PAGES`]
/// pages. Returns `(count, more)`.
async fn count_objects(engine: &DynEngine, bucket: &str) -> Result<(u64, bool), String> {
    let mut count = 0u64;
    let mut token: Option<String> = None;
    for _ in 0..DEST_COUNT_MAX_PAGES {
        let page = list_page_retrying(engine, bucket, token.as_deref(), "list destination failed")
            .await
            .map_err(|e| e.message)?;
        count += page
            .objects
            .iter()
            .filter(|(k, _)| !k.ends_with('/'))
            .count() as u64;
        match page.next_continuation_token {
            Some(t) if page.is_truncated => token = Some(t),
            _ => return Ok((count, false)),
        }
    }
    Ok((count, true))
}

/// Objects (references excluded) that `real_bucket` holds on backend
/// `backend`, read straight from the backend (the job's staging route does
/// not exist yet), up to `limit`. `(count, more)`; a missing bucket is
/// `(0, false)`. The start request runs it so that a non-empty destination
/// is refused at once, with a 4xx the migrate dialog shows; the stage phase
/// checks again through the route.
pub(crate) async fn destination_count_on_backend(
    cfg: &crate::config::Config,
    backend: &str,
    real_bucket: &str,
    limit: usize,
) -> Result<(u64, bool), String> {
    let def = cfg
        .backend_by_name(backend)
        .ok_or_else(|| format!("unknown backend '{backend}'"))?;
    // Backend-level: the raw client of the target backend, not a
    // bucket's encryption (allowed by `bucket_encryption_rule_has_one_home`).
    let enc = cfg
        .backend_encryption_by_name(backend)
        .cloned()
        .unwrap_or_default();
    use crate::storage::StorageBackend;
    let storage = crate::deltaglider::build_raw_backend(backend, def, &enc)
        .await
        .map_err(|e| e.to_string())?;
    if !storage
        .head_bucket(real_bucket)
        .await
        .map_err(|e| e.to_string())?
    {
        return Ok((0, false));
    }
    let listing = storage
        .bulk_list_objects_with_baselines(real_bucket, "", None, Some(limit))
        .await
        .map_err(|e| e.to_string())?;
    let count = listing
        .objects
        .iter()
        .filter(|(k, _)| !k.ends_with('/'))
        .count() as u64;
    Ok((count, listing.next_start_after.is_some()))
}

/// THE flip of a migrate: route `bucket_key` to `target` (its policy, with
/// its `encryption` block, moves along) and drop the staging route. The
/// alias is pinned to the name the copies used (the real name BEFORE the
/// flip): setting `backend` activates `alias`. The migrate start runs it on
/// a copy to judge the encryption downgrade before the job exists.
pub(crate) fn apply_flip(
    cfg: &mut crate::config::Config,
    bucket_key: &str,
    target: &str,
    transient: Option<&str>,
) {
    let real = real_bucket_name(&cfg.buckets, bucket_key).to_string();
    let mut policy = cfg.buckets.get(bucket_key).cloned().unwrap_or_default();
    policy.alias = (real != bucket_key).then_some(real);
    policy.backend = Some(target.to_string());
    cfg.buckets.insert(bucket_key.to_string(), policy);
    if let Some(transient) = transient {
        cfg.buckets.remove(transient);
        cfg.env_refs
            .drop_templates_under(&format!("/buckets/{transient}"));
    }
}

/// Pure: refuse a migrate to a backend that the health loop gates (its
/// credentials are refused, or it does not answer): every copy would fail.
pub fn target_health_refusal(
    target_backend: &str,
    verdict: Option<&crate::coordination::health::HealthVerdict>,
) -> Option<String> {
    let v = verdict.filter(|v| v.is_gating())?;
    Some(format!(
        "backend '{target_backend}' is unavailable: {} Fix the backend (Storage → Backends → \
         Test connection) before you move a bucket to it",
        v.cause()
    ))
}

/// Pre-flip unwind: delete the destination objects THIS job copied (their
/// `dg-migration` value carries the job id), and nothing else — objects
/// this job did not write stay. Each page goes to the engine's batch as
/// conditional items: the engine reads each object under its folder lock
/// and deletes it only while it carries this job's value. Best effort: a
/// failure is recorded on the job and the unwind goes on.
async fn remove_staged_copies(
    mutator: &ConfigMutator,
    db: &Arc<Mutex<JobsDb>>,
    state: &Arc<AppState>,
    job: &JobRun,
    params: &MigrateParams,
) {
    let fail = |e: String| async move {
        tracing::warn!("migrate: job #{} staged-copy cleanup: {e}", job.id);
        // Best effort: during a shutdown the record is refused, and the
        // unwind does not run then anyway (see execute_migrate_phases).
        let _ = record_failure(db, job.id, "", &format!("staged-copy cleanup: {e}")).await;
    };
    // A config apply can wipe the staging route; without it the deletes
    // would hit the default backend.
    if let Err(e) = ensure_route(
        mutator,
        &params.transient_key,
        &params.target_backend,
        &job.bucket,
        "Migration staging route re-asserted for cleanup",
    )
    .await
    {
        fail(format!("staging route unavailable: {e}")).await;
        return;
    }
    let mut step = Unstage {
        db,
        state,
        job,
        bucket: &params.transient_key,
        ours: provenance_value(params, job.id),
        engine: None,
        removed: 0,
    };
    let name = format!("migrate: job #{} staged-copy cleanup", job.id);
    // No cursor: deletes shift the key tokens. A sweep that a throttle or a 5xx stopped runs
    // again from the top (the copies already gone are not listed); other stops end it.
    for attempt in 1..=crate::jobs::MAX_UNFINISHED_TRIES {
        match ObjectWalk::new(&name, OnBudget::Report)
            .run(&mut step)
            .await
        {
            Ok(_) | Err(Stop::ShuttingDown) => break,
            Err(Stop::FailedTransient(why)) if attempt < crate::jobs::MAX_UNFINISHED_TRIES => {
                tracing::warn!("migrate: job #{} staged-copy cleanup: {why}; again", job.id);
                tokio::time::sleep(sweep_pause(attempt)).await;
            }
            Err(e) => {
                fail(e.to_string()).await;
                break;
            }
        }
    }
    info!(
        "migrate: job #{} removed {} staged copy(ies) from the destination",
        job.id, step.removed
    );
}

/// The staged-copy cleanup: each page of the destination is one batch of
/// conditional deletes (only the copies that carry this job's value).
struct Unstage<'a> {
    db: &'a Arc<Mutex<JobsDb>>,
    state: &'a Arc<AppState>,
    job: &'a JobRun,
    bucket: &'a str,
    /// The `dg-migration` value of this job's copies.
    ours: String,
    engine: Option<Arc<DynEngine>>,
    removed: u64,
}

impl WalkStep for Unstage<'_> {
    /// One page's keys.
    type Item = Vec<String>;
    type Done = Vec<DeleteOutcome>;

    async fn begin_page(&mut self) -> Result<(), Stop> {
        self.engine = Some(self.state.engine.load().clone());
        Ok(())
    }

    async fn list(
        &mut self,
        token: Option<&str>,
    ) -> Result<crate::jobs::Page<Vec<String>>, ListError> {
        let engine = self.engine.as_ref().expect("begin_page runs first");
        // One request: the walk retries a transient failure.
        let page = engine
            .list_objects(self.bucket, "", None, PAGE_SIZE, token, false)
            .await
            .map_err(|e| ListError::engine("list destination failed", &e))?;
        let page = KeyPage::from(page);
        Ok(crate::jobs::Page {
            items: (!page.items.is_empty())
                .then_some(page.items)
                .into_iter()
                .collect(),
            is_truncated: page.is_truncated,
            next_token: page.next_token,
        })
    }

    async fn save(&mut self, _token: Option<&str>) -> Result<(), Stop> {
        Ok(())
    }

    async fn object(&self, keys: &Vec<String>) -> Vec<DeleteOutcome> {
        let engine = self.engine.as_ref().expect("begin_page runs first");
        let ours = self.ours.clone();
        let ours = move |meta: &crate::types::FileMetadata| {
            meta.user_metadata.get("dg-migration") == Some(&ours)
        };
        // Tokens are key-based, so deleting listed keys never skips one.
        let items = keys
            .iter()
            .map(|k| DeleteItem::only_if(k.as_str(), ours.clone()))
            .collect();
        delete_keys(engine, self.bucket, items, &|| {
            !crate::shutdown::is_shutting_down()
        })
        .await
    }

    fn unfinished(done: &Self::Done) -> Option<String> {
        done.iter().find(|o| o.unanswered()).map(|o| match o {
            DeleteOutcome::Failed(e) => format!("delete of a staged copy was not answered: {e}"),
            _ => String::new(),
        })
    }

    /// The copies that went before the stop are gone: count them.
    async fn keep_unfinished(
        &mut self,
        _keys: &Vec<String>,
        outcomes: Vec<DeleteOutcome>,
    ) -> Result<(), Stop> {
        self.removed += outcomes
            .iter()
            .filter(|o| matches!(o, DeleteOutcome::Deleted(_)))
            .count() as u64;
        Ok(())
    }

    async fn settle(
        &mut self,
        keys: &Vec<String>,
        outcomes: Vec<DeleteOutcome>,
    ) -> Result<(), Stop> {
        for (key, outcome) in keys.iter().zip(outcomes) {
            match outcome {
                DeleteOutcome::Deleted(_) => self.removed += 1,
                DeleteOutcome::Failed(e) => {
                    let e = format!("delete of staged copy '{key}' failed: {e}");
                    tracing::warn!("migrate: job #{} staged-copy cleanup: {e}", self.job.id);
                    let _ = record_failure(
                        self.db,
                        self.job.id,
                        "",
                        &format!("staged-copy cleanup: {e}"),
                    )
                    .await;
                }
                DeleteOutcome::NotFound | DeleteOutcome::Changed | DeleteOutcome::Skipped => {}
            }
        }
        Ok(())
    }
}

/// Run one migrate job to completion (or error). The caller settles the
/// job row (which releases the gate); THIS function unwinds the transient
/// route on any PRE-FLIP termination (cancel or failure).
pub(crate) async fn execute_migrate_phases(
    mutator: &ConfigMutator,
    db: &Arc<Mutex<JobsDb>>,
    state: &Arc<AppState>,
    holder: Holder<'_>,
    job: &JobRun,
) -> Result<(), Stop> {
    let params = parse_params(job.params.as_deref().ok_or("migrate job has no params")?)?;
    // Boxed here and per phase: a debug build kept every phase future on the worker's stack.
    let result = Box::pin(run_phases(mutator, db, state, holder, job, &params)).await;

    // Only an outcome the worker SETTLES unwinds. Lease loss is NOT an
    // unwind: the job continues under the next claimer, which needs the
    // staging route (and re-asserts it per page anyway). A shutdown is not
    // one either: the next boot resumes the copy, so deleting the staged
    // copies would throw that work away and fail a healthy migration.
    // A transient failure (a backend that timed out or answered 5xx after
    // the in-place retries) says nothing about the copies: they stay on the
    // target, and so does the job's cursor. While it has retries left the
    // worker queues the job again (route and gate stay); after the last it
    // settles `failed` and only the route goes. Only a cancel or a
    // definitive failure deletes the copies.
    let transient = matches!(result, Err(Stop::FailedTransient(_)));
    let retry = transient && super::worker::transient_retry_left(&current_row(db, job).await);
    let settles =
        after_run(&result, crate::shutdown::is_shutting_down(), retry) == AfterRun::Settle;
    if result.is_err() && settles {
        // Determine the phase we died in (re-read — phases persist it).
        let db_guard = db.lock().await;
        let phase = db_guard
            .jobs()
            .run(job.id)
            .ok()
            .flatten()
            .map(|j| j.phase)
            .unwrap_or_else(|| job.phase.clone());
        let routed = routed_to_target(&*mutator.read().await, &job.bucket, &params.target_backend);
        let unwinds = unwind_allowed(&phase, routed);
        if unwinds {
            // Source stays authoritative: clients may write to it again
            // now, not after the staged-copy cleanup below.
            state.write_gate.release_for_unwind(job.id, &db_guard);
        }
        drop(db_guard);
        if unwinds {
            // Stage copies nothing, so there is nothing to remove.
            if phase != "stage" && !transient {
                remove_staged_copies(mutator, db, state, job, &params).await;
            }
            // Remove the staging route.
            remove_routes(
                mutator,
                std::slice::from_ref(&params.transient_key),
                "Migration aborted — staging route removed",
            )
            .await;
        }
        if unwinds && transient && phase != "stage" {
            if let Err(Stop::FailedTransient(e)) = result {
                return Err(Stop::FailedTransient(copies_kept_note(
                    &e,
                    &params.target_backend,
                )));
            }
        }
    }
    result
}

async fn run_phases(
    mutator: &ConfigMutator,
    db: &Arc<Mutex<JobsDb>>,
    state: &Arc<AppState>,
    holder: Holder<'_>,
    job: &JobRun,
    params: &MigrateParams,
) -> Result<(), Stop> {
    let m = MigrateRun {
        mutator,
        db,
        state,
        holder,
        job,
        params,
        provenance: provenance_value(params, job.id),
    };
    // The total is the source's object count: counted next to the copy,
    // exact once the copy ended (every object copied or skipped).
    let mut c = Counters::of(job);
    let mut phase = job.phase.as_str();
    // Each phase ends with a durable save of the next phase and gives the
    // proof of it. The flip and the cleanup take the proof, so neither can
    // run after a save that failed. A resumed row is the stored state.
    let mut saved = Durable::of_stored_row(job);
    if phase == "stage" {
        saved = Box::pin(m.stage(&c)).await?;
        phase = "copy";
    }
    if phase == "copy" {
        saved = Box::pin(m.copy(&mut c)).await?;
        phase = "verify";
    }
    if phase == "verify" {
        saved = Box::pin(m.verify(&c)).await?;
        phase = "flip";
    }
    if phase == "flip" {
        saved = Box::pin(m.flip(&c, saved)).await?;
        phase = "cleanup";
    }
    if phase == "cleanup" && params.delete_source {
        Box::pin(m.cleanup(&saved)).await?;
    }
    Ok(())
}

/// One migrate job's run: what every phase needs.
struct MigrateRun<'a> {
    mutator: &'a ConfigMutator,
    db: &'a Arc<Mutex<JobsDb>>,
    state: &'a Arc<AppState>,
    holder: Holder<'a>,
    job: &'a JobRun,
    params: &'a MigrateParams,
    /// The `dg-migration` value this job stamps on its copies.
    provenance: String,
}

impl MigrateRun<'_> {
    /// Flush the deferred copies, then save `phase` with `token`.
    async fn checkpoint(
        &self,
        phase: &str,
        c: &Counters,
        token: Option<&str>,
    ) -> Result<Durable, Stop> {
        save_after_flush(flush_copies(self.state), |flushed| {
            persist_flushed(flushed, self.db, self.job, phase, c, token)
        })
        .await
    }

    /// Re-assert the staging route: an admin config apply mid-job replaces
    /// cfg.buckets wholesale; without the route the copies would silently
    /// land on the DEFAULT backend.
    /// The at-rest form that the staging route asks for (the bucket's
    /// encryption on the target, issue #116), or `None` when it cannot be
    /// checked per object (native SSE).
    async fn desired_at_rest(&self) -> Option<super::DesiredEncryption> {
        let cfg = self.mutator.read().await;
        let place = crate::config::BucketPlace::fixed(&cfg, &self.params.transient_key)?;
        super::resolve_desired(&cfg, &place).ok()
    }

    /// [`alias_refusal`] of this job, under the live config.
    async fn alias_refusal(&self) -> Option<String> {
        let cfg = self.mutator.read().await;
        let aliases = aliases_of(
            &cfg,
            &self.job.bucket,
            &self.params.from_backend,
            &self.params.target_backend,
        );
        alias_refusal(&self.job.bucket, &aliases)
    }

    async fn ensure_staging_route(&self, context: &str) -> Result<(), String> {
        ensure_route(
            self.mutator,
            &self.params.transient_key,
            &self.params.target_backend,
            &self.job.bucket,
            context,
        )
        .await
    }

    /// ── Phase: stage ──
    async fn stage(&self, c: &Counters) -> Result<Durable, Stop> {
        let (bucket, params) = (&self.job.bucket, self.params);
        self.holder.check().await?;
        self.ensure_staging_route(&format!(
            "Migration staging route '{}' → '{}'",
            params.transient_key, params.target_backend
        ))
        .await?;
        // Real bucket on the target (idempotent). "Already exists" must be
        // tolerated for crash-resume, but backend error strings don't
        // reliably contain "exist" (the AWS SDK renders a 409 as a terse
        // "service error") — so on ANY create failure, probe the bucket
        // through the staging route instead of string-matching.
        let engine = self.state.engine.load().clone();
        if let Err(e) = engine.create_bucket(&params.transient_key).await {
            if engine
                .list_objects(&params.transient_key, "", None, 1, None, false)
                .await
                .is_err()
            {
                return Err(Stop::from(format!("create bucket on target failed: {e}")));
            }
        }
        // Stage runs before any copy, so every object seen here predates
        // this job.
        let (existing, more) = count_objects(&engine, &params.transient_key).await?;
        let dest = real_bucket_name(&self.mutator.read().await.buckets, bucket).to_string();
        destination_check(params.target, existing, more, &dest, &params.target_backend)?;
        // The gate has been rejecting NEW source writes since job creation;
        // wait out any write admitted before it armed.
        drain_inflight_writes(self.state, self.job.id, bucket).await?;
        self.checkpoint("copy", c, None).await
    }

    /// ── Phase: copy (resumable; ANY copy failure aborts pre-flip) ──
    async fn copy(&self, c: &mut Counters) -> Result<Durable, Stop> {
        // The deletes that the gate admitted while this job waited for disk
        // space (`WriteGate::mark_disk_deferred`) must be over before the
        // copy goes on: one that deletes a source key after the verify read it
        // would bring the key back at the flip. Cheap when nothing is in flight;
        // the stage drains the first time, this one every time the copy starts.
        drain_inflight_writes(self.state, self.job.id, &self.job.bucket).await?;
        let count = c.total.is_none().then(|| {
            BackgroundCount::spawn(
                self.state.engine.load().clone(),
                self.job.bucket.clone(),
                super::live::JobKey::of(self.job),
            )
        });
        let engine = self.state.engine.load().clone();
        let marker = super::conversion::observe(&engine, &self.job.bucket).await;
        let writes_plaintext = {
            let cfg = self.mutator.read().await;
            crate::config::BucketPlace::recorded(&cfg, &self.job.bucket, &self.params.from_backend)
                .is_some_and(|place| super::bucket_writes_plaintext(&cfg, &place))
        };
        c.begin_walk();
        let mut step = CopyStep {
            m: self,
            c,
            count,
            recopy: RecopyScope::on_resume(self.job.phase == "copy"),
            engine: None,
            forms: Default::default(),
            page_token: None,
            desired: None,
            marker,
            writes_plaintext,
            refused: Vec::new(),
        };
        let name = format!("migrate: job #{} copy", self.job.id);
        // Falling through to verify here would "verify" (and later flip +
        // delete) over a silently truncated listing — never-copied tail
        // objects would be lost. Fail instead; the persisted cursor resumes
        // the tail on retry.
        phase_walk(
            &self.holder,
            &name,
            resumable_in(self.job, "copy"),
            "copy stopped at the page budget with more source pages \
             pending — bucket too large for one pass; job left resumable \
             in phase 'copy' (cursor persisted, source authoritative)",
        )
        .run(&mut step)
        .await?;
        // A refused key never reaches the verify and the flip: its object
        // would be lost there. Every other object is copied or skipped.
        if step.c.failed > 0 {
            // Only refusals reach here: a throttle never counts, a failed copy stops the walk.
            let keys = self.refused_keys(std::mem::take(&mut step.refused)).await;
            return Err(Stop::Failed(refused_copies_message(step.c.failed, &keys)));
        }
        c.total = Some(c.done + c.skipped);
        self.checkpoint("verify", c, None).await
    }

    /// The refused keys to name: this run's, else (a resumed run) the job's recorded failures.
    async fn refused_keys(&self, own: Vec<String>) -> Vec<String> {
        if !own.is_empty() {
            return own;
        }
        let rows = self
            .db
            .lock()
            .await
            .jobs()
            .oneoff_failures(
                self.job.id,
                crate::maintenance::worker::MAX_FAILURES_RETAINED,
            )
            .unwrap_or_default();
        let mut keys: Vec<String> = Vec::new();
        for row in rows.into_iter().rev() {
            let refused = row.error.starts_with(KEY_REFUSED_PREFIX);
            if refused && keys.len() < REFUSED_KEYS_NAMED && !keys.contains(&row.object_key) {
                keys.push(row.object_key);
            }
        }
        keys
    }

    /// ── Phase: verify ──
    async fn verify(&self, c: &Counters) -> Result<Durable, Stop> {
        let mut step = VerifyStep {
            m: self,
            c,
            engine: None,
            forms: Default::default(),
            verified: 0,
            desired: None,
        };
        let name = format!("migrate: job #{} verify", self.job.id);
        let verified = phase_walk(
            &self.holder,
            &name,
            resumable_in(self.job, "verify"),
            "verify stopped at the page budget with more source pages \
             pending — refusing to flip over an incompletely verified \
             listing; job left resumable in phase 'verify'",
        )
        .run(&mut step)
        .await;
        super::live::clear(self.job);
        verified?;
        if self.params.target == MigrateTarget::Mirror || self.params.disk_wait {
            self.prune_destination_extras().await?;
        }
        self.checkpoint("flip", c, None).await
    }

    /// `target: mirror`: delete every destination object that the source
    /// does not hold, before the flip (the gate still freezes the source).
    /// Each delete is audited. Any source HEAD error other than not-found
    /// stops the job: an object is deleted only when the source provably
    /// lacks it.
    async fn prune_destination_extras(&self) -> Result<(), Stop> {
        let mut step = PruneStep {
            m: self,
            engine: None,
            pruned: 0,
            absent: Vec::new(),
        };
        let name = format!("migrate: job #{} mirror", self.job.id);
        phase_walk(
            &self.holder,
            &name,
            None,
            "mirror: destination listing stopped at the page budget — \
             refusing to flip over an incompletely mirrored destination",
        )
        .run(&mut step)
        .await?;
        info!(
            "migrate: job #{} mirror deleted {} destination object(s) absent at the source",
            self.job.id, step.pruned
        );
        Ok(())
    }

    /// ── Phase: flip (idempotent; NOT interruptible) ──
    ///
    /// `_saved`: the row is durable at `flip`. The flip changes the config,
    /// and a row that a power loss reverts to an earlier phase would let the
    /// resumed job unwind over the flipped config.
    async fn flip(&self, c: &Counters, _saved: Durable) -> Result<Durable, Stop> {
        let (bucket, params) = (&self.job.bucket, self.params);
        let bucket_key = bucket.clone();
        let target = params.target_backend.clone();
        let transient = params.transient_key.clone();
        // Idempotent: a resumed flip (the save after it failed, or the row
        // went back to `flip`) finds the config flipped already. It must not
        // write the config again: that write can fail (a full disk), and a
        // failed job would then be judged against a flipped config.
        let flipped = routed_to_target(
            &*self.mutator.read().await,
            &bucket_key,
            &params.target_backend,
        );
        if !flipped {
            self.mutator
                // STRICT: the flip's file-persist must succeed or the whole flip
                // rolls back (engine swapped back to source). A file that lags
                // the flip is the data-loss crash window: boot would route
                // clients to the source while the resumed cleanup deletes it.
                .mutate_and_apply_strict(
                    &format!("Bucket '{bucket_key}' migrated to backend '{target}'"),
                    move |cfg| apply_flip(cfg, &bucket_key, &target, Some(&transient)),
                )
                .await?;
        }
        info!(
            "migrate: bucket '{}' flipped to backend '{}'",
            bucket, params.target_backend
        );
        // The usage counter still holds the source's layout (deltas are
        // encoded again against new references on the target): its row is
        // marked for a recount.
        if let Some(usage) = &self.state.census {
            usage.mark_for_recount(bucket);
        }
        // A save that fails stops the job here: the cleanup (the source
        // delete) never runs without the proof that the row is durable at
        // `cleanup`. The flip is idempotent, so the resumed job repeats it.
        let saved = self.checkpoint("cleanup", c, None).await?;
        // Destination is authoritative — client writes resume NOW, not at
        // job settle: the row is in `cleanup`, which gates neither the
        // bucket nor the (just removed) staging route.
        self.state.write_gate.sync_from(&*self.db.lock().await);
        Ok(saved)
    }

    /// ── Phase: cleanup (optional delete-source; never fails the job) ──
    ///
    /// Not an [`ObjectWalk`]: it has no cursor (deletes shift the key
    /// tokens, so a sweep that deleted restarts from the top), and a cancel
    /// here is a note on a finished migration, not a stop.
    async fn cleanup(&self, _saved: &Durable) -> Result<(), Stop> {
        let (mutator, db, state, holder, job, params) = (
            self.mutator,
            self.db,
            self.state,
            self.holder,
            self.job,
            self.params,
        );
        let bucket = &job.bucket;
        let cleanup_key = format!("{}__src", params.transient_key);
        let mut delete_failures = 0u32;
        let mut cancelled_mid_cleanup = false;
        // A stop that is not a delete failure (the route cannot be staged,
        // or the live config no longer routes the bucket to the target).
        // The flip already happened, so it becomes a note, never a failed
        // job: a failed row invites a retry that 400s ("already on backend").
        let mut stopped: Option<String> = None;
        if let Err(e) = ensure_route(
            mutator,
            &cleanup_key,
            &params.from_backend,
            bucket,
            "Migration source-cleanup route staged",
        )
        .await
        {
            stopped = Some(format!("the source-cleanup route could not be staged: {e}"));
        }
        let mut cleanup_token: Option<String> = None;
        // Sweeps in a row that left a key unanswered.
        let mut open_sweeps = 0u32;
        'cleanup: for _ in 0..MAX_JOB_PAGES {
            if stopped.is_some() {
                break 'cleanup;
            }
            if holder.cancel_requested().await {
                // Flip already happened; stop deleting and settle with a
                // note below (NOT the generic cancel path — the MIGRATION
                // itself succeeded).
                cancelled_mid_cleanup = true;
                break 'cleanup;
            }
            // Re-checked EVERY sweep (not just once): deleting source
            // objects is only safe while the LIVE config genuinely routes
            // the bucket to the target. A resumed job whose flip didn't
            // stick — or an admin apply mid-cleanup that re-routes the
            // bucket back — must stop the sweep instantly instead of
            // deleting data clients are actively writing to.
            let routed_to_target =
                routed_to_target(&*mutator.read().await, bucket, &params.target_backend);
            if !routed_to_target {
                stopped = Some(format!(
                    "cleanup refused: bucket '{}' is not routed to '{}' in the live \
                     config — source data left untouched",
                    bucket, params.target_backend
                ));
                break 'cleanup;
            }
            // Also every sweep: a config apply can add an alias of the
            // source storage after the job started (NEW-10).
            if let Some(reason) = self.alias_refusal().await {
                stopped = Some(format!(
                    "cleanup refused: {reason} — source data left untouched"
                ));
                break 'cleanup;
            }
            // The source backend is gated: wait (the job resumes in
            // cleanup) instead of sending deletes it cannot answer.
            holder.check_backend()?;
            let engine = state.engine.load().clone();
            let page = match list_page_retrying(
                &engine,
                &cleanup_key,
                cleanup_token.as_deref(),
                "cleanup list failed",
            )
            .await
            {
                Ok(p) => p,
                Err(e) => {
                    record_failure(db, job.id, "", &e.message).await?;
                    delete_failures += 1;
                    break 'cleanup;
                }
            };
            // The whole page in one batch: one reclaim check per folder,
            // several folders at once. A cancel or a shutdown stops it
            // between keys.
            let keys: Vec<&str> = page
                .objects
                .iter()
                .map(|(k, _)| k.as_str())
                .filter(|k| !k.ends_with('/'))
                .collect();
            // The control's watcher answers between keys (a cancel, a lost lease).
            let outcomes = delete_keys(
                &engine,
                &cleanup_key,
                keys.iter().map(|k| DeleteItem::new(*k)).collect(),
                &|| holder.stop_now().is_none() && !crate::shutdown::is_shutting_down(),
            )
            .await;
            let mut deleted_this_sweep = 0u32;
            // A key that the backend did not answer for is neither deleted nor failed: the page
            // is listed again, and after `MAX_UNFINISHED_TRIES` sweeps in a row the key fails.
            let mut unanswered: Vec<(&str, String)> = Vec::new();
            for (key, outcome) in keys.iter().zip(outcomes) {
                if outcome.unanswered() {
                    if let DeleteOutcome::Failed(e) = outcome {
                        unanswered.push((key, e.to_string()));
                    }
                    continue;
                }
                match outcome {
                    DeleteOutcome::Deleted(_) | DeleteOutcome::NotFound => deleted_this_sweep += 1,
                    DeleteOutcome::Failed(e) => {
                        record_failure(db, job.id, key, &format!("source delete failed: {e}"))
                            .await?;
                        delete_failures += 1;
                    }
                    DeleteOutcome::Changed | DeleteOutcome::Skipped => {}
                }
            }
            open_sweeps = if unanswered.is_empty() {
                0
            } else {
                open_sweeps + 1
            };
            let retry = match open_sweep(unanswered.len(), open_sweeps) {
                OpenSweep::Again => true,
                OpenSweep::Clear => false,
                OpenSweep::GiveUp => {
                    open_sweeps = 0;
                    for (key, why) in &unanswered {
                        let text = format!(
                            "source delete failed: {why} (the backend did not answer in {} tries)",
                            crate::jobs::MAX_UNFINISHED_TRIES
                        );
                        record_failure(db, job.id, key, &text).await?;
                        delete_failures += 1;
                    }
                    false
                }
            };
            if crate::shutdown::is_shutting_down() {
                return Err(Stop::ShuttingDown);
            }
            if holder.cancel_requested().await {
                cancelled_mid_cleanup = true;
                break 'cleanup;
            }
            if retry {
                // Deleted keys left the listing: from the top. Else the same page again.
                if deleted_this_sweep > 0 {
                    cleanup_token = None;
                }
                tokio::time::sleep(sweep_pause(open_sweeps)).await;
                holder.check().await?;
                continue 'cleanup;
            }
            // No more pages → done.
            if page.next_continuation_token.is_none() {
                break 'cleanup;
            }
            // Deletes shrink the listing, so after a sweep that DELETED something
            // we restart from the top (cleanup_token=None). But a sweep can delete
            // NOTHING while a next page exists — e.g. a page that is ALL '/'-suffixed
            // directory markers (filtered out of deletion) OR a page of only
            // failed deletes. Restarting from the top would re-list the same page
            // forever and settle 'completed' with source objects left behind (H38).
            // Instead PAGE FORWARD past the undeletable page to reach real objects;
            // once something deletes again, resume restart-from-top.
            if deleted_this_sweep == 0 {
                cleanup_token = page.next_continuation_token.clone();
            } else {
                cleanup_token = None;
            }
            holder.check().await?;
        }
        remove_routes(
            mutator,
            &[cleanup_key],
            "Migration source-cleanup route removed",
        )
        .await;
        // The MIGRATION succeeded either way; an interrupted cleanup is
        // surfaced as a note, never as a failed/cancelled job.
        if let Some((status, note)) =
            cleanup_settlement(cancelled_mid_cleanup, delete_failures, stopped.as_deref())
        {
            let db = db.lock().await;
            let _ = db.jobs().oneoff_finish(job.id, status, Some(&note));
            return Ok(());
        }
        Ok(())
    }
}

/// The copy phase's per-page and per-object work.
struct CopyStep<'a, 'r> {
    m: &'a MigrateRun<'r>,
    c: &'a mut Counters,
    /// The source's object count, made next to the copy.
    count: Option<BackgroundCount>,
    recopy: RecopyScope,
    engine: Option<Arc<DynEngine>>,
    /// The stored forms that the page's source listing proved.
    forms: crate::deltaglider::ListedPageForms,
    /// The cursor of the page in progress (where a failed page resumes).
    page_token: Option<String>,
    /// The at-rest form of the target, read per page.
    desired: Option<super::DesiredEncryption>,
    /// The source's conversion window, read at the start of the phase: an
    /// unsealed source object that a client could not read is an adoption.
    marker: super::conversion::JobMarker,
    /// The source bucket writes plaintext (its unsealed objects are its
    /// own: never an adoption).
    writes_plaintext: bool,
    /// The first keys that the destination refused (named in the stop message).
    refused: Vec<String>,
}

/// How many refused keys the stop message names; the job's failures list all.
const REFUSED_KEYS_NAMED: usize = 10;

/// The start of the failure text of a key that the destination refuses: it tells those rows apart.
const KEY_REFUSED_PREFIX: &str = "the destination backend refuses this key name: ";

/// Pure: why a migration stops before the verify when the destination refused
/// `count` keys. Names the first `keys` (none: a resumed run, whose failures
/// list them).
fn refused_copies_message(count: i64, keys: &[String]) -> String {
    let named = keys
        .iter()
        .map(|k| format!("'{k}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let listed = match (keys.is_empty(), (keys.len() as i64) < count) {
        (true, _) => " (the failures of the job list every key)".to_string(),
        (false, true) => format!(": {named}, and more (the failures of the job list every key)"),
        (false, false) => format!(": {named}"),
    };
    format!(
        "{count} object(s) were not copied because the destination backend refuses their key \
         names{listed}. Nothing was switched, and the source stays authoritative. \
         Rename or delete these keys on the source, then start the migration again."
    )
}

impl CopyStep<'_, '_> {
    /// The source count, into the counters once it ended.
    fn take_count(&mut self) {
        if self.c.total.is_none() {
            self.c.total = self.count.as_ref().and_then(BackgroundCount::get);
        }
    }
}

/// What the copy of one object ended in.
enum CopyDone {
    /// The target already holds this version.
    Skipped,
    Copied {
        bytes: i64,
        /// An unsealed source object that a client could not read
        /// (a read-only bucket's plaintext history): reported.
        adopted: bool,
    },
    Failed {
        transient: bool,
        message: String,
    },
    /// The destination backend refuses the key name (it collides with a name
    /// that the backend keeps). Recorded; the phase goes on and the migration
    /// stops before the verify and the flip ([`refused_copies_message`]).
    Refused {
        message: String,
    },
    /// The object needs a spool file and the spool disk is at level high or
    /// critical: not the object's failure. The job waits and does it again.
    Deferred(String),
    /// The backend could not answer now: no failure of the object, never settled
    /// ([`WalkStep::unfinished`]).
    Unanswered(String),
}

/// Pure: what a failed copy ends in. A copy that the proxy found busy while
/// the spool disk gate says no now (`spool_refusal`) defers the job; every
/// other error is the object's failure.
fn copy_error_done(
    busy: bool,
    spool_refusal: Option<String>,
    transient: bool,
    message: String,
) -> CopyDone {
    match (busy, spool_refusal) {
        (true, Some(why)) => CopyDone::Deferred(why),
        _ => CopyDone::Failed { transient, message },
    }
}

impl WalkStep for CopyStep<'_, '_> {
    type Item = String;
    type Done = CopyDone;

    /// The copy stores into the target: it waits while the disk of the
    /// target backend is at level critical. It does NOT ask the spool disk as
    /// a whole: most objects need no spool file, and one that does meets the
    /// spool gate in its own copy ([`CopyDone::Deferred`]).
    fn refused(&self) -> Option<String> {
        super::probes::backend_store_refusal(self.m.state, &self.m.params.transient_key)
    }

    async fn begin_page(&mut self) -> Result<(), Stop> {
        self.m
            .ensure_staging_route("Migration staging route re-asserted after config change")
            .await?;
        self.engine = Some(self.m.state.engine.load().clone());
        self.desired = self.m.desired_at_rest().await;
        Ok(())
    }

    async fn list(&mut self, token: Option<&str>) -> Result<KeyPage, ListError> {
        self.page_token = token.map(str::to_string);
        let engine = self.engine.as_ref().expect("begin_page runs first");
        let (page, forms, _) =
            list_job_keys(engine, &self.m.job.bucket, token, "list source failed").await?;
        self.forms = forms;
        Ok(page)
    }

    /// Restart from page 0: every object counts anew.
    async fn restart(&mut self) -> Result<(), Stop> {
        self.recopy = self.recopy.on_restart_fresh();
        self.refused.clear();
        self.c.restart_walk();
        self.m.checkpoint("copy", self.c, None).await.map(drop)
    }

    async fn save(&mut self, token: Option<&str>) -> Result<(), Stop> {
        self.take_count();
        self.c.pass_cursor(token);
        self.m.checkpoint("copy", self.c, token).await.map(drop)
    }

    /// Resume token = this page's: the verdict skip makes the redo of its
    /// first part idempotent.
    async fn mid_page(&mut self, page_token: Option<&str>) -> Result<(), Stop> {
        self.take_count();
        self.m
            .checkpoint("copy", self.c, page_token)
            .await
            .map(drop)
    }

    async fn object(&self, key: &String) -> CopyDone {
        let (m, engine) = (self.m, self.engine.as_ref().expect("begin_page runs first"));
        let (bucket, params) = (&m.job.bucket, m.params);
        // Skip only a target copy that PROVABLY matches the source: a
        // cancelled earlier attempt leaves copies that the source has
        // since outgrown. A target HEAD that keeps failing proves nothing:
        // the object is copied (the copy is idempotent).
        let check = if self.recopy.recopies() {
            None
        } else {
            copy_check(
                engine,
                (bucket, &params.transient_key),
                key,
                self.forms.of(key),
                self.desired.as_ref(),
            )
            .await
            .ok()
        };
        let (source, prior) = match check {
            Some(CopyCheck {
                verdict: ContentVerdict::Same,
                at_rest_ok: true,
                ..
            }) => return CopyDone::Skipped,
            Some(check) => (check.source, Some(check.target)),
            None => (None, None),
        };
        // The copy's source HEAD: the check's, else one of the listed form.
        // A failed read leaves it to the copy, which reports the error.
        let source = match source {
            Some(meta) => Some(meta),
            None => engine
                .head_listed(bucket, key, self.forms.of(key))
                .await
                .ok()
                .map(|(meta, _)| meta),
        };
        // The job holds the transient route itself: no admission to count it.
        let no_gate = crate::maintenance::gate::Counted::NoGate(
            crate::maintenance::gate::NoGateReason::maintenance_job(),
        );
        let hold = crate::maintenance::gate::Admitted::job_hold(&[(
            &params.transient_key,
            crate::maintenance::gate::WriteKind::Store,
        )]);
        let req = ObjectTransferRequest {
            permit: &hold,
            source_bucket: bucket,
            source_key: key,
            destination_bucket: &params.transient_key,
            destination_key: key,
            provenance: Some(TransferProvenance {
                metadata_key: "dg-migration",
                metadata_value: &m.provenance,
            }),
            strip_user_metadata_keys: &[],
            operation: "migrate",
            upload_concurrency: None,
            keep_created_at: true,
            commit_count: &no_gate,
            origin: crate::types::WriteOrigin::Job,
        };
        // No per-object fsync: `checkpoint` flushes the copies before any
        // progress that counts on them is saved.
        let adopted = source.as_ref().is_some_and(|meta| {
            super::conversion::adopted(&self.marker, self.writes_plaintext, key, meta)
        });
        let copy = copy_object_known(engine, req, source.as_ref(), prior.as_ref());
        match crate::storage::with_deferred_fsync(copy).await {
            Ok(outcome) => CopyDone::Copied {
                bytes: outcome.bytes_copied as i64,
                adopted,
            },
            Err(e) if e.key_refused() => CopyDone::Refused {
                message: e.to_string(),
            },
            Err(e) if e.class.backend_unanswered() => CopyDone::Unanswered(format!(
                "copy of '{key}' failed — source remains authoritative: {e}"
            )),
            Err(e) => copy_error_done(
                e.class == crate::transfer::CopyClass::Busy,
                engine.spool_dir().write_refusal(),
                e.class.retryable(),
                e.to_string(),
            ),
        }
    }

    fn stops(done: &CopyDone) -> bool {
        matches!(done, CopyDone::Failed { .. } | CopyDone::Deferred(_))
    }

    fn unfinished(done: &CopyDone) -> Option<String> {
        match done {
            CopyDone::Unanswered(why) => Some(why.clone()),
            _ => None,
        }
    }

    // A refused key does not stop the walk: see `CopyDone::Refused`.

    async fn settle(&mut self, key: &String, done: CopyDone) -> Result<(), Stop> {
        let m = self.m;
        match done {
            CopyDone::Skipped => self.c.count_skipped(),
            CopyDone::Copied { bytes, adopted } => {
                self.c.count_done(bytes, self.recopy.recopies());
                if adopted {
                    crate::storage::encrypting::conversion::ADOPTED_AFTER_CUTOFF.inc();
                    super::worker::record_adoption(
                        m.db,
                        m.job,
                        key,
                        "encrypted on the migration's target",
                    )
                    .await?;
                }
            }
            // The job waits for the spool disk; nothing is recorded, and the
            // page is not saved (the copies of it are idempotent).
            CopyDone::Deferred(why) => return Err(Stop::Deferred(why)),
            CopyDone::Unanswered(why) => return Err(Stop::FailedTransient(why)),
            CopyDone::Refused { message } => {
                let refused_text = format!("{KEY_REFUSED_PREFIX}{message}");
                record_failure(m.db, m.job.id, key, &refused_text).await?;
                self.c.failed += 1;
                if self.refused.len() < REFUSED_KEYS_NAMED {
                    self.refused.push(key.to_string());
                }
            }
            CopyDone::Failed { transient, message } => {
                record_failure(m.db, m.job.id, key, &message).await?;
                self.c.failed += 1;
                // The cursor stays at this page: the copies before it are
                // durable, and a resumed job redoes this page.
                m.checkpoint("copy", self.c, self.page_token.as_deref())
                    .await?;
                let message =
                    format!("copy of '{key}' failed — source remains authoritative: {message}");
                return Err(if transient {
                    Stop::FailedTransient(message)
                } else {
                    Stop::Failed(message)
                });
            }
        }
        Ok(())
    }

    async fn end_page(&mut self) -> Result<(), Stop> {
        self.recopy = self.recopy.after_page();
        Ok(())
    }
}

/// The verify phase: HEAD every source key on the transient.
struct VerifyStep<'a, 'r> {
    m: &'a MigrateRun<'r>,
    c: &'a Counters,
    engine: Option<Arc<DynEngine>>,
    /// The stored forms that the page's source listing proved.
    forms: crate::deltaglider::ListedPageForms,
    /// Objects checked so far in this run of the phase.
    verified: i64,
    /// The at-rest form of the target, read per page.
    desired: Option<super::DesiredEncryption>,
}

impl WalkStep for VerifyStep<'_, '_> {
    type Item = String;
    type Done = Result<(), Stop>;

    async fn begin_page(&mut self) -> Result<(), Stop> {
        self.engine = Some(self.m.state.engine.load().clone());
        self.desired = self.m.desired_at_rest().await;
        Ok(())
    }

    async fn list(&mut self, token: Option<&str>) -> Result<KeyPage, ListError> {
        let engine = self.engine.as_ref().expect("begin_page runs first");
        let (page, forms, _) =
            list_job_keys(engine, &self.m.job.bucket, token, "verify list failed").await?;
        self.forms = forms;
        Ok(page)
    }

    async fn save(&mut self, token: Option<&str>) -> Result<(), Stop> {
        self.m.checkpoint("verify", self.c, token).await.map(drop)
    }

    async fn object(&self, key: &String) -> Result<(), Stop> {
        let engine = self.engine.as_ref().expect("begin_page runs first");
        match copy_verdict_for(
            engine,
            (&self.m.job.bucket, &self.m.params.transient_key),
            key,
            self.forms.of(key),
            self.desired.as_ref(),
        )
        .await
        {
            Ok((ContentVerdict::Missing, _)) => Err(Stop::from(format!(
                "verification failed: '{key}' missing on target"
            ))),
            Ok((ContentVerdict::Differs, _)) => Err(Stop::from(format!(
                "verification failed: '{key}' on target differs from the source"
            ))),
            // The bytes match, but the target stores them in another
            // at-rest form than the bucket's encryption asks for.
            Ok((_, false)) => Err(Stop::from(format!(
                "verification failed: '{key}' on target is not stored in the bucket's \
                 at-rest form ({:?}); run the migrate again so the copy rewrites it",
                self.desired
            ))),
            // Unknown = no common fingerprint (foreign object); the copy
            // phase re-copied it, so it is current.
            Ok((ContentVerdict::Same | ContentVerdict::Unknown, true)) => Ok(()),
            Err(e) => Err(e.stop()),
        }
    }

    fn stops(done: &Result<(), Stop>) -> bool {
        done.is_err()
    }

    fn unfinished(_: &Self::Done) -> Option<String> {
        None
    }

    async fn settle(&mut self, _key: &String, done: Result<(), Stop>) -> Result<(), Stop> {
        done?;
        self.verified += 1;
        super::live::set_verified(self.m.job, self.verified);
        Ok(())
    }
}

/// The mirror prune: list the destination, delete what the source lacks.
struct PruneStep<'a, 'r> {
    m: &'a MigrateRun<'r>,
    engine: Option<Arc<DynEngine>>,
    pruned: u64,
    /// The page's destination keys that the source lacks.
    absent: Vec<String>,
}

impl WalkStep for PruneStep<'_, '_> {
    type Item = String;
    /// `Ok(true)`: the source lacks the key.
    type Done = Result<bool, Stop>;

    async fn begin_page(&mut self) -> Result<(), Stop> {
        // Every page: an alias of the target storage, added after the job
        // started, would lose its objects to the prune (NEW-10).
        if let Some(reason) = self.m.alias_refusal().await {
            return Err(Stop::Failed(format!(
                "mirror refused: {reason} — nothing more deleted on the destination"
            )));
        }
        self.engine = Some(self.m.state.engine.load().clone());
        Ok(())
    }

    async fn list(&mut self, token: Option<&str>) -> Result<KeyPage, ListError> {
        let engine = self.engine.as_ref().expect("begin_page runs first");
        engine
            .list_objects(
                &self.m.params.transient_key,
                "",
                None,
                PAGE_SIZE,
                token,
                false,
            )
            .await
            .map(KeyPage::from)
            .map_err(|e| ListError::engine("mirror: list destination failed", &e))
    }

    /// No cursor: a resumed job re-runs the prune from the top.
    async fn save(&mut self, _token: Option<&str>) -> Result<(), Stop> {
        Ok(())
    }

    async fn object(&self, key: &String) -> Result<bool, Stop> {
        let engine = self.engine.as_ref().expect("begin_page runs first");
        match head_retrying(engine, &self.m.job.bucket, key).await {
            Ok(found) => Ok(found.is_none()),
            Err(e) => Err(HeadFailed {
                message: format!(
                    "mirror: {} — nothing deleted for it; source remains authoritative",
                    e.message
                ),
                ..e
            }
            .stop()),
        }
    }

    fn stops(done: &Result<bool, Stop>) -> bool {
        done.is_err()
    }

    fn unfinished(_: &Self::Done) -> Option<String> {
        None
    }

    async fn settle(&mut self, key: &String, done: Result<bool, Stop>) -> Result<(), Stop> {
        if done? {
            self.absent.push(key.to_string());
        }
        Ok(())
    }

    /// The page's extras in one batch (one reclaim check per folder), each
    /// deleted one audited.
    async fn end_page(&mut self) -> Result<(), Stop> {
        let m = self.m;
        let engine = self.engine.as_ref().expect("begin_page runs first");
        let keys = std::mem::take(&mut self.absent);
        let items = keys.iter().map(|k| DeleteItem::new(k.as_str())).collect();
        let outcomes = delete_keys(engine, &m.params.transient_key, items, &|| {
            !crate::shutdown::is_shutting_down()
        })
        .await;
        // Every deleted key is counted and audited, then the first failure stops the walk.
        let mut stop = None;
        for (key, outcome) in keys.iter().zip(outcomes) {
            match outcome {
                DeleteOutcome::Deleted(_) => {
                    self.pruned += 1;
                    crate::audit::audit_log(
                        "maintenance_migrate_mirror_delete",
                        m.job.origin.as_str(),
                        &format!("job:{}", m.job.id),
                        &axum::http::HeaderMap::new(),
                        &m.job.bucket,
                        key,
                    );
                }
                DeleteOutcome::NotFound | DeleteOutcome::Changed => {}
                DeleteOutcome::Skipped => {
                    stop.get_or_insert(Stop::ShuttingDown);
                }
                DeleteOutcome::Failed(e) => {
                    let message =
                        format!("mirror: delete of destination extra '{key}' failed: {e}");
                    stop.get_or_insert(if ListFailure::of(&e) == ListFailure::Transient {
                        Stop::FailedTransient(message)
                    } else {
                        Stop::Failed(message)
                    });
                }
            }
        }
        stop.map_or(Ok(()), Err)
    }
}

#[cfg(test)]
#[path = "migrate_cost_tests.rs"]
mod cost_tests;

#[cfg(test)]
mod tests {
    /// jobs-5: a stopped cleanup (route staging failed, or the bucket no
    /// longer routes to the target) settles `completed` with a note, never
    /// `failed`: the flip already happened.
    #[test]
    fn cleanup_settlement_never_fails_the_migration() {
        use super::cleanup_settlement as settle;
        use crate::config_db::job_store::RunStatus::Completed;
        assert_eq!(settle(false, 0, None), None);
        let (s, n) = settle(false, 0, Some("route refused")).unwrap();
        assert_eq!(s, Completed);
        assert!(n.contains("route refused"), "{n}");
        assert_eq!(settle(true, 0, None).unwrap().0, Completed);
        assert_eq!(settle(true, 2, None).unwrap().0, Completed);
        let (s, n) = settle(false, 3, None).unwrap();
        assert_eq!(s, Completed);
        assert!(n.contains("3 failure(s)"), "{n}");
    }

    /// A key that the source backend does not answer for is listed again, and fails alone after
    /// the walk's tries; it is never a failure at its first sweep.
    #[test]
    fn a_cleanup_sweep_asks_again_before_a_key_fails() {
        use super::{open_sweep, OpenSweep};
        assert_eq!(open_sweep(0, 0), OpenSweep::Clear);
        for sweeps in 1..crate::jobs::MAX_UNFINISHED_TRIES {
            assert_eq!(open_sweep(2, sweeps), OpenSweep::Again, "{sweeps}");
        }
        assert_eq!(
            open_sweep(2, crate::jobs::MAX_UNFINISHED_TRIES),
            OpenSweep::GiveUp
        );
    }

    #[test]
    fn multi_instance_refusal_only_with_a_coordination_bucket() {
        use super::multi_instance_refusal as refuse;
        assert!(refuse(None).is_none());
        assert!(refuse(Some("")).is_none());
        let msg = refuse(Some("dgp-sync")).expect("refused");
        assert!(msg.contains("dgp-sync") && msg.contains(super::MIGRATE_DOC_URL));
    }

    /// The stop message names the refused keys and says what to do.
    #[test]
    fn the_message_of_refused_copies_names_the_keys() {
        let keys = vec!["logs/a".to_string(), "b".to_string()];
        let msg = super::refused_copies_message(2, &keys);
        assert!(
            msg.contains("2 object(s)") && msg.contains("'logs/a', 'b'"),
            "{msg}"
        );
        assert!(
            msg.contains("Nothing was switched") && !msg.contains("and more"),
            "{msg}"
        );
        let msg = super::refused_copies_message(40, &keys);
        assert!(
            msg.contains("40 object(s)") && msg.contains("and more"),
            "{msg}"
        );
    }

    use super::RecopyScope;

    /// A resumed copy re-copies the page that can hold torn copies: the first
    /// page after a resume, or every page after a restart from page 0.
    #[test]
    fn recopy_scope_covers_the_page_at_the_saved_token() {
        let fresh = RecopyScope::on_resume(false);
        assert!(!fresh.recopies());
        assert!(!fresh.on_restart_fresh().recopies());

        let resumed = RecopyScope::on_resume(true);
        assert!(resumed.recopies());
        assert!(!resumed.after_page().recopies());

        let restarted = resumed.on_restart_fresh();
        assert!(restarted.recopies());
        assert!(restarted.after_page().recopies());
        assert!(restarted.after_page().after_page().recopies());
    }

    /// The checkpoint saves only after the flush, and never after a failed
    /// flush: a saved cursor must not point past a copy that is not durable.
    /// (That every migrate save is such a checkpoint is the type's job: the
    /// only save this file can reach, `persist_flushed`, takes a `Flushed`.)
    #[tokio::test]
    async fn checkpoint_saves_only_after_a_successful_flush() {
        use super::{save_after_flush, Flushed};
        let log = std::sync::Mutex::new(Vec::new());
        let flush = |ok: bool| {
            let log = &log;
            async move {
                log.lock().unwrap().push("flush");
                if ok {
                    Ok(Flushed(()))
                } else {
                    Err(crate::deltaglider::EngineError::Overloaded("disk".into()))
                }
            }
        };
        let save = |_: Flushed| async {
            log.lock().unwrap().push("save");
            Ok(Durable::for_tests())
        };
        save_after_flush(flush(true), save).await.unwrap();
        assert_eq!(*log.lock().unwrap(), ["flush", "save"]);
        log.lock().unwrap().clear();
        assert!(save_after_flush(flush(false), save).await.is_err());
        assert_eq!(
            *log.lock().unwrap(),
            ["flush"],
            "no save after a failed flush"
        );
    }

    /// A migrate phase save is a `FULL` commit: the flip and the source delete
    /// come after it, and a power loss that reverts the row would let an
    /// unwind delete the live data on the target (review of #156).
    #[tokio::test]
    async fn a_migrate_phase_save_commits_with_full() {
        use super::{persist_flushed, Flushed};
        use crate::maintenance::worker::Counters;
        let db = JobsDb::in_memory("migrate-durable-test-key-0123456789abcdef").unwrap();
        let id = db
            .jobs()
            .oneoff_create("migrate", "m", "copy", Some("{}"), "admin", 1)
            .unwrap()
            .unwrap();
        db.jobs()
            .oneoff_claim_next(None, "w", crate::event_outbox::current_unix_seconds(), 60)
            .unwrap()
            .unwrap();
        let job = db.jobs().run(id).unwrap().unwrap();
        let runs = |db: &JobsDb| db.durable_runs.load(std::sync::atomic::Ordering::Relaxed);
        let before = runs(&db);
        let db = std::sync::Arc::new(tokio::sync::Mutex::new(db));
        let c = Counters::of(&job);
        persist_flushed(Flushed(()), &db, &job, "cleanup", &c, None)
            .await
            .expect("the save commits");
        let guard = db.lock().await;
        assert_eq!(runs(&guard) - before, 1, "one FULL commit");
        let saved = guard.jobs().run(id).unwrap().unwrap();
        assert_eq!(saved.phase, "cleanup");
    }

    /// A durable save that fails stops the phase and gives no proof, so the
    /// flip and the cleanup (which take the proof) cannot run. The failure
    /// is injected with an open transaction: `synchronous = FULL` cannot be
    /// set inside one, so the commit refuses (a full disk fails the same
    /// way, at the commit). The stop is `Deferred`, never `Failed`: a failed
    /// job unwinds, and after the flip that deletes the live data.
    #[tokio::test]
    async fn a_failed_durable_save_stops_the_phase_with_no_proof() {
        use super::{persist_flushed, save_after_flush, Flushed};
        use crate::maintenance::worker::Counters;
        let db = JobsDb::in_memory("migrate-failed-save-key-0123456789abcdef").unwrap();
        let id = db
            .jobs()
            .oneoff_create("migrate", "m", "flip", Some("{}"), "admin", 1)
            .unwrap()
            .unwrap();
        db.jobs()
            .oneoff_claim_next(None, "w", crate::event_outbox::current_unix_seconds(), 60)
            .unwrap()
            .unwrap();
        let job = db.jobs().run(id).unwrap().unwrap();
        db.conn.execute_batch("BEGIN").unwrap();
        let db = std::sync::Arc::new(tokio::sync::Mutex::new(db));
        let c = Counters::of(&job);
        let outcome = save_after_flush(async { Ok(Flushed(())) }, |flushed| {
            persist_flushed(flushed, &db, &job, "cleanup", &c, None)
        })
        .await;
        assert!(
            matches!(outcome, Err(Stop::Deferred(_))),
            "a failed save after the flip waits: {outcome:?}"
        );
        let before_flip = save_after_flush(async { Ok(Flushed(())) }, |flushed| {
            persist_flushed(flushed, &db, &job, "flip", &c, None)
        })
        .await;
        assert!(
            matches!(before_flip, Err(Stop::FailedTransient(_))),
            "a failed save before the flip is a bounded transient failure: {before_flip:?}"
        );
        let guard = db.lock().await;
        guard.conn.execute_batch("ROLLBACK").unwrap();
        let row = guard.jobs().run(id).unwrap().unwrap();
        assert_eq!(row.phase, "flip", "the stored phase did not move");
    }

    /// THE unwind rule: a phase that unwinds, and a bucket the live config
    /// does not route to the target. Never an unwind over a flipped config.
    #[test]
    fn unwind_allowed_truth_table() {
        for (phase, routed, want) in [
            ("stage", false, true),
            ("copy", false, true),
            ("verify", false, true),
            ("flip", false, true),
            ("cleanup", false, false),
            // The row names an earlier phase, the config is flipped.
            ("copy", true, false),
            ("verify", true, false),
            ("flip", true, false),
            ("cleanup", true, false),
        ] {
            assert_eq!(
                unwind_allowed(phase, routed),
                want,
                "{phase} routed={routed}"
            );
        }
    }

    use super::*;

    /// NEW-10: two names on one storage. The migrate gated and cleaned up
    /// `releases` only; `downloads` kept taking writes that the cleanup
    /// then deleted. `aliases_of` names every other route to the source or
    /// the target storage.
    #[test]
    fn aliases_of_names_every_other_route_to_the_storage() {
        let cfg = crate::config::Config::from_yaml_str(
            r#"
storage:
  backends:
    - name: hetzner-fsn1
      type: filesystem
      path: /tmp/dgp-aliases-a
    - name: aws-dr
      type: filesystem
      path: /tmp/dgp-aliases-b
  buckets:
    releases: { backend: hetzner-fsn1 }
    downloads: { backend: hetzner-fsn1, alias: releases }
    db-archive: { backend: aws-dr, alias: releases }
    __dgmigrate_releases_0: { backend: aws-dr, alias: releases }
    other: {}
"#,
        )
        .unwrap();
        // Source side (downloads) and target side (db-archive); the
        // transient route and an unrelated bucket do not count.
        assert_eq!(
            aliases_of(&cfg, "releases", "hetzner-fsn1", "aws-dr"),
            vec!["db-archive".to_string(), "downloads".to_string()]
        );
        // The alias itself, migrated: `releases` is the other name.
        assert_eq!(
            aliases_of(&cfg, "Downloads", "hetzner-fsn1", "local-disk"),
            vec!["releases".to_string()]
        );
        // A bucket alone on its storage has none, and no refusal.
        assert!(aliases_of(&cfg, "other", "hetzner-fsn1", "aws-dr").is_empty());
        assert!(alias_refusal("other", &[]).is_none());
        let msg = alias_refusal("releases", &["downloads".into()]).unwrap();
        assert!(msg.contains("'downloads'"), "{msg}");
    }

    #[test]
    fn real_bucket_name_follows_the_routing_rule() {
        use crate::bucket_policy::BucketPolicyConfig;
        let mut m = std::collections::BTreeMap::new();
        m.insert(
            "routed".to_string(),
            BucketPolicyConfig {
                backend: Some("src".into()),
                alias: Some("real".into()),
                ..Default::default()
            },
        );
        // Alias without a backend is inert in the routing table.
        m.insert(
            "inert".to_string(),
            BucketPolicyConfig {
                alias: Some("ignored".into()),
                ..Default::default()
            },
        );
        assert_eq!(real_bucket_name(&m, "routed"), "real");
        assert_eq!(real_bucket_name(&m, "inert"), "inert");
        assert_eq!(real_bucket_name(&m, "absent"), "absent");
    }

    #[test]
    fn a_route_stores_objects_as_its_source_bucket_does() {
        let source = crate::bucket_policy::BucketPolicyConfig {
            compression: Some(false),
            max_delta_ratio: Some(0.5),
            public: Some(true),
            ..Default::default()
        };
        let route = route_policy(Some(&source), "dst", "real");
        assert_eq!(route.backend.as_deref(), Some("dst"));
        assert_eq!(route.alias.as_deref(), Some("real"));
        assert_eq!(route.compression, Some(false));
        assert_eq!(route.max_delta_ratio, Some(0.5));
        assert_eq!(route.public, None, "a route grants no access");
        assert!(same_route(
            &route,
            &route_policy(Some(&source), "dst", "real")
        ));
        let old = route_policy(None, "dst", "real");
        assert!(!same_route(&old, &route), "an older route is rewritten");
    }

    #[test]
    fn params_round_trip() {
        let p = MigrateParams {
            disk_wait: false,
            target_backend: "hz".into(),
            delete_source: true,
            transient_key: "__dgmigrate_b_0".into(),
            from_backend: "local".into(),
            target: MigrateTarget::Mirror,
        };
        let json = serde_json::to_string(&p).unwrap();
        assert_eq!(parse_params(&json).unwrap(), p);
        // Rows written before the option existed read as `Empty`.
        let old = r#"{"target_backend":"hz","delete_source":false,"transient_key":"t","from_backend":"l"}"#;
        assert_eq!(parse_params(old).unwrap().target, MigrateTarget::Empty);
        assert!(parse_params("nope").is_err());
        assert!(parse_params("{}").is_err(), "missing fields rejected");
    }

    #[test]
    fn the_note_of_a_stopped_migrate_is_a_plain_sentence() {
        let n = copies_kept_note("copy of 'k' failed", "slowb");
        assert!(n.ends_with('.'), "{n}");
        assert!(!n.contains("API"), "no API fragment in a GUI message: {n}");
        assert!(!n.contains("\"target\""), "{n}");
        assert!(
            n.contains("\"Make the destination an exact mirror of the source\""),
            "{n}"
        );
        assert!(
            n.contains("migration"),
            "a migrate is a migration, not a move: {n}"
        );
        assert!(n.contains("stay on backend 'slowb'"), "{n}");
    }

    #[test]
    fn destination_check_refuses_a_non_empty_destination_by_default() {
        use MigrateTarget::*;
        assert!(destination_check(Empty, 0, false, "b", "hz").is_ok());
        assert!(destination_check(Mirror, 0, false, "b", "hz").is_ok());
        assert!(destination_check(Mirror, 5, true, "b", "hz").is_ok());
        let e = destination_check(Empty, 3, false, "b", "hz").unwrap_err();
        assert!(e.contains("already holds 3 object(s)"), "{e}");
        assert!(e.contains("'b' on backend 'hz'"), "{e}");
        assert!(
            e.contains("\"Make the destination an exact mirror\""),
            "names the option in the words of the migrate dialog: {e}"
        );
        let e = destination_check(Empty, 10_000, true, "b", "hz").unwrap_err();
        assert!(e.contains("at least 10000"), "{e}");
    }

    /// Maint B1: the migrate dialog offered a backend in failure cooldown.
    #[test]
    fn a_gated_target_backend_is_refused() {
        use crate::coordination::health::HealthVerdict;
        assert!(target_health_refusal("hz", None).is_none(), "never probed");
        assert!(target_health_refusal("hz", Some(&HealthVerdict::Healthy)).is_none());
        let erroring = HealthVerdict::Erroring {
            detail: "500".into(),
        };
        assert!(target_health_refusal("hz", Some(&erroring)).is_none());
        let auth = HealthVerdict::AuthRejected {
            detail: "SignatureDoesNotMatch".into(),
        };
        let e = target_health_refusal("hz", Some(&auth)).unwrap();
        assert!(e.contains("backend 'hz' is unavailable"), "{e}");
        assert!(e.contains("credentials rejected"), "{e}");
    }

    #[test]
    fn provenance_is_job_unique() {
        let p = MigrateParams {
            disk_wait: false,
            target_backend: "hz".into(),
            delete_source: false,
            transient_key: "t".into(),
            from_backend: "local".into(),
            target: MigrateTarget::Empty,
        };
        assert_eq!(provenance_value(&p, 7), "local->hz#job7");
        assert_ne!(provenance_value(&p, 7), provenance_value(&p, 8));
    }

    #[test]
    fn phase_classification() {
        assert!(is_pre_flip("stage"));
        assert!(is_pre_flip("copy"));
        assert!(is_pre_flip("verify"));
        assert!(!is_pre_flip("flip"));
        assert!(!is_pre_flip("cleanup"));
        assert!(unwinds_on_failure("stage"));
        assert!(unwinds_on_failure("copy"));
        assert!(unwinds_on_failure("verify"));
        assert!(
            unwinds_on_failure("flip"),
            "atomic flip failure = source authoritative"
        );
        assert!(!unwinds_on_failure("cleanup"));
        // Gate-arming is distinct from is_pre_flip: the gate stays armed
        // through `flip` (a resume there may still route to source), and is
        // cleared ONLY for `cleanup`. Conflating this with is_pre_flip was the
        // pre-flip-gate-clear CRITICAL.
        for p in ["stage", "copy", "verify", "flip"] {
            assert!(gate_armed_during(p), "{p} must stay gated");
        }
        assert!(!gate_armed_during("cleanup"), "cleanup is post-flip, live");
        assert_eq!(PHASES.len(), 5);
    }

    #[test]
    fn transient_key_walks_past_collisions() {
        let taken = |k: &str| k == "__dgmigrate_b_0" || k == "__dgmigrate_b_1";
        assert_eq!(pick_transient_key("b", &taken), "__dgmigrate_b_2");
        let none = |_: &str| false;
        assert_eq!(pick_transient_key("b", &none), "__dgmigrate_b_0");
    }

    #[test]
    fn orphan_detection() {
        let keys = [
            "pippo",
            "__dgmigrate_a_0",
            "__dgmigrate_b_0",
            "__dgmigrate_b_0__src",
        ];
        let active: HashSet<String> = ["__dgmigrate_b_0".to_string()].into();
        let mut orphans = orphaned_transients(keys.iter().copied(), &active);
        orphans.sort();
        // The active job's transient survives; its __src twin and the
        // unreferenced one are orphans. Plain buckets are never touched.
        assert_eq!(orphans, vec!["__dgmigrate_a_0", "__dgmigrate_b_0__src"]);
    }
}
