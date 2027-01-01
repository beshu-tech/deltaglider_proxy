// SPDX-License-Identifier: BUSL-1.1

//! Server-side bulk object operations for the admin UI.
//!
//! Pre-migration the React s3-browser shipped `@aws-sdk/client-s3`
//! and orchestrated bulk copy / move / delete / zip from the client:
//! it would `listObjectsV2` to expand folder selections, build a
//! collision-checked dest plan, then sequentially `copyObject` /
//! `deleteObject` each entry. That meant:
//!
//! - ~250 KB of AWS SDK shipped to every browser.
//! - Network drops mid-loop left orphaned half-copies on `move`.
//! - No cancellation, no progress, no atomicity.
//! - Bulk zip downloaded each object via SDK GET, assembled in
//!   browser memory.
//!
//! This module moves the orchestration into the proxy where the
//! engine is already running. Endpoints live under `/_/api/admin/objects/*`
//! behind **`require_bulk_session`**. They call `engine.retrieve` / `store`
//! / `delete` directly. For an admin GUI session the session is the
//! authorization boundary. For a non-admin browser session (S3BrowserLift)
//! every key is authorized with the user's IAM policy before it is touched
//! — the same `can_with_context` check, with `aws:SourceIp`, that the S3
//! API runs — and a denied key is reported per key ([`BulkActor`]).
//!
//! The zip streams: each object goes through the engine's streaming
//! retrieve into a STORED/ZIP64 archive ([`crate::zip_stream`]), so server
//! memory does not grow with the selection or the object size.

use super::extract::AdminPath;
use crate::api::admin::extract::AdminQuery;
use crate::api::handlers::AppState;
use crate::config_db::job_store::StartedVia;
use axum::extract::{Extension, State};
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tracing::{debug, info};

use super::auth::BulkSession;
use super::path_guard::{AdminBucket, AdminObjectPath};
use super::AdminError;
use crate::iam::{AuthenticatedUser, S3Action};

// ---------------------------------------------------------------------------
// Request/response shapes
// ---------------------------------------------------------------------------

/// The body of a copy or move job (`POST /jobs`, kind `copy` / `move`).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransferRequest {
    /// Every item's source key is read from here.
    pub source_bucket: AdminBucket,
    /// May be the source bucket.
    pub dest_bucket: AdminBucket,
    /// Put in front of every destination key.
    #[serde(default)]
    pub dest_prefix: AdminObjectPath,
    /// The destination key is `dest_prefix + relative`: the browser computes
    /// relatives because which prefix is "common" depends on the selection.
    pub items: Vec<TransferItemRequest>,
    /// Write no destination key that holds an object (an item with
    /// `replace` excepted), judged per item under the destination's lock.
    #[serde(default)]
    pub no_overwrite: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransferItemRequest {
    pub source_key: AdminObjectPath,
    pub relative: AdminObjectPath,
    /// With `no_overwrite`: the user chose to replace this destination.
    #[serde(default)]
    pub replace: bool,
}

#[derive(Debug, Default, Serialize)]
pub struct DeleteResponse {
    pub deleted: usize,
    pub failed: usize,
    pub failures: Vec<DeleteFailure>,
    /// Keys kept because the object is not the one the caller saw (its
    /// ETag changed): neither deleted nor failed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<String>,
    /// Keys whose backend did not answer (throttle, 5xx, timeout): not deleted, not failed for
    /// good. A job keeps them unsettled and tries again.
    #[serde(skip)]
    pub unanswered: Vec<DeleteFailure>,
    /// The keys with a final answer, each with it: a job that tries the page again sends none
    /// of them again.
    #[serde(skip)]
    pub answered: Vec<(String, Answered)>,
}

/// The final answer of the backend for one key.
#[derive(Debug, Clone)]
pub enum Answered {
    Deleted,
    Failed(String),
    Changed,
}

#[derive(Debug, Serialize)]
pub struct DeleteFailure {
    pub key: String,
    pub error: String,
}

/// A query string, not a body, so a plain `<a href download>` can start
/// the download.
#[derive(Debug, Deserialize)]
pub struct ZipQuery {
    /// The bucket of every key (the GUI's form). Absent: the legacy form,
    /// in which each `keys` entry is `bucket/key`.
    #[serde(default)]
    pub bucket: Option<AdminBucket>,
    /// The folder that every key is under, put in front of each key.
    #[serde(default)]
    pub prefix: AdminObjectPath,
    /// With `bucket`: a JSON array of keys below `prefix`. Without it
    /// (deprecated): a JSON array or a comma list of `bucket/key`.
    pub keys: String,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

const MAX_BULK_OBJECTS: usize = 10_000;
pub(crate) const MAX_FAILURE_ENTRIES: usize = 100;

// ---------------------------------------------------------------------------
// Per-key authorization
// ---------------------------------------------------------------------------

/// The reason a delete job stops when the user who started it cannot be
/// found by id: the user was deleted or disabled, or a backup restore or an
/// IAM sync merge gave the user another id (the job cannot tell which).
pub(crate) const USER_OF_JOB_GONE: &str = "AccessDenied: the user who started this job is \
    disabled, gone or changed (an IAM sync or a backup restore can change it); start the job \
    again as that user";

/// The reason a delete job stops when the admin who started it is no longer
/// an enabled admin (disabled, deleted, or removed from the admin group).
pub(crate) const ADMIN_OF_JOB_GONE: &str = "AccessDenied: the admin who started this job is \
    no longer an enabled admin, or changed (an IAM sync, a backup restore or a key change can \
    change it); start the job again as an admin";

/// Who a bulk request acts as.
pub(crate) enum BulkActor {
    /// Admin GUI or open mode: no per-key check.
    Unrestricted,
    /// A browser session's IAM user and the request's policy context, and
    /// the admission rules of the chain (an admin GUI session, which edits
    /// the chain, is not held to it).
    User {
        user: std::sync::Arc<AuthenticatedUser>,
        context: Box<iam_rs::Context>,
        rules: crate::admission::ResourceRules,
        refused: RefusalTally,
    },
}

/// The keys an actor's admission rules refused, by rule: one log line when
/// the actor ends (a request, or one page of a job), not one per key. A job's
/// actor also reports its refusals (admission and IAM) to the job's audit,
/// each time the walk saves its progress ([`BulkActor::flush_refusals`]).
#[derive(Default)]
pub(crate) struct RefusalTally {
    /// Every refusal of the actor: the log line.
    seen: parking_lot::Mutex<RefusalCounts>,
    /// The refusals since the last flush: a page that runs again after a stop drops them.
    unsaved: parking_lot::Mutex<RefusalCounts>,
    report: Option<RefusalReport>,
}

/// Gets the refused count and the `rule×count` summary of the keys of saved pages.
pub(crate) type RefusalReport = Box<dyn Fn(u64, Option<&str>) + Send + Sync>;

#[derive(Default)]
struct RefusalCounts {
    by_rule: std::collections::BTreeMap<String, u64>,
    by_iam: u64,
}

impl RefusalCounts {
    fn blocks(&self) -> u64 {
        self.by_rule.values().sum()
    }

    /// `rule×count` pairs, by rule name.
    fn summary(&self) -> Option<String> {
        (!self.by_rule.is_empty()).then(|| {
            self.by_rule
                .iter()
                .map(|(rule, n)| format!("`{rule}`×{n}"))
                .collect::<Vec<_>>()
                .join(", ")
        })
    }
}

impl RefusalTally {
    fn add(&self, rule: &str) {
        for counts in [&self.seen, &self.unsaved] {
            *counts.lock().by_rule.entry(rule.to_string()).or_default() += 1;
        }
    }

    fn add_iam(&self) {
        for counts in [&self.seen, &self.unsaved] {
            counts.lock().by_iam += 1;
        }
    }

    /// Report the refusals since the last flush, and forget them.
    fn flush(&self) {
        let counts = std::mem::take(&mut *self.unsaved.lock());
        let total = counts.blocks() + counts.by_iam;
        if let (Some(report), true) = (&self.report, total > 0) {
            report(total, counts.summary().as_deref());
        }
    }
}

impl Drop for RefusalTally {
    fn drop(&mut self) {
        let seen = self.seen.get_mut();
        if let Some(by_rule) = seen.summary() {
            tracing::warn!(
                target: "deltaglider_proxy::admission",
                "[admission] bulk request: {} keys refused by blocks {by_rule}",
                seen.blocks()
            );
        }
    }
}

impl BulkActor {
    /// The actor for a session. An IAM user that is gone or disabled
    /// since the session began gets 403.
    pub(crate) fn for_session(
        state: &crate::api::admin::AdminState,
        session: &BulkSession,
    ) -> Result<Self, AdminError> {
        let (access_key_id, client_ip) = match session {
            BulkSession::AdminGui { .. } | BulkSession::Open => return Ok(Self::Unrestricted),
            BulkSession::IamUser {
                access_key_id,
                client_ip,
                ..
            } => (access_key_id, *client_ip),
        };
        let iam = state.iam_state.load();
        let view = state.credential_view(&iam).map_err(|_| {
            AdminError::forbidden("AccessDenied: the credential store is not ready")
        })?;
        Self::for_user(
            view,
            access_key_id,
            client_ip,
            &state.admission_chain.load_full(),
        )
        .map_err(AdminError::forbidden)
    }

    /// Report the refusals of this actor to `report` at each [`Self::flush_refusals`].
    pub(crate) fn reporting_refusals(mut self, report: RefusalReport) -> Self {
        if let Self::User { refused, .. } = &mut self {
            refused.report = Some(report);
        }
        self
    }

    /// The walk saved its progress: report the refusals since the last save.
    /// A page that runs again after a stop is counted once, at its own save.
    pub(crate) fn flush_refusals(&self) {
        if let Self::User { refused, .. } = self {
            refused.flush();
        }
    }

    /// The admission rules the S3 LIST of this actor applies.
    pub(crate) fn rules(&self) -> Option<&crate::admission::ResourceRules> {
        match self {
            Self::Unrestricted => None,
            Self::User { rules, .. } => Some(rules),
        }
    }

    /// The actor of a stored principal (a delete job), against the IAM
    /// state of now: a user that is gone or disabled, or an open-access
    /// principal while IAM users exist, is refused. A user is held to `chain`.
    pub(crate) fn for_principal(
        iam: &crate::iam::IamState,
        principal: &crate::maintenance::principal::Principal,
        chain: &std::sync::Arc<crate::admission::AdmissionChain>,
    ) -> Result<Self, String> {
        use crate::maintenance::principal::Principal;
        match principal {
            Principal::Admin { who, client_ip } => {
                use crate::maintenance::principal::AdminWho;
                // THE admin rule of a session, judged on every page: a
                // disabled, demoted, moved or re-keyed admin stops the job.
                let admin = match (who, iam) {
                    (AdminWho::Bootstrap, _) => true,
                    (AdminWho::Session { session }, crate::iam::IamState::Iam(index)) => {
                        crate::api::admin::auth::user_is_admin(session.resolve(index), *client_ip)
                    }
                    (AdminWho::Session { .. }, _) => false,
                };
                if admin {
                    Ok(Self::Unrestricted)
                } else {
                    Err(ADMIN_OF_JOB_GONE.to_string())
                }
            }
            Principal::Open => match iam {
                crate::iam::IamState::Disabled => Ok(Self::Unrestricted),
                _ => Err("AccessDenied: open access is off".to_string()),
            },
            Principal::User { user, client_ip } => {
                // By reference: the keys may rotate (A2, #171), but a moved,
                // restored or gone user stops the job, and its message says why.
                let access_key_id = match iam {
                    crate::iam::IamState::Iam(index) => index
                        .resolve_user(user)
                        .map(|u| u.access_key_id.as_str())
                        .ok_or(USER_OF_JOB_GONE)?,
                    _ => return Err(USER_OF_JOB_GONE.to_string()),
                };
                Self::for_user(iam, access_key_id, *client_ip, chain)
                    .map_err(|_| USER_OF_JOB_GONE.to_string())
            }
        }
    }

    /// A user actor, held to the admission rules of `chain`: every key it
    /// reads, writes or deletes meets them as a request of that user would.
    pub(super) fn for_user(
        iam: &crate::iam::IamState,
        access_key_id: &str,
        client_ip: Option<std::net::IpAddr>,
        chain: &std::sync::Arc<crate::admission::AdmissionChain>,
    ) -> Result<Self, String> {
        let user = match iam {
            crate::iam::IamState::Iam(index) => index.principal(access_key_id).cloned(),
            _ => None,
        }
        .ok_or("AccessDenied: user disabled or gone")?;
        let mut context = iam_rs::Context::new();
        crate::iam::permissions::insert_source_ip(&mut context, client_ip);
        Ok(Self::User {
            user,
            context: Box::new(context),
            // The admin endpoints have no S3 request line: only the effect counts.
            rules: crate::admission::ResourceRules::lineless(chain.clone(), client_ip, true),
            refused: RefusalTally::default(),
        })
    }

    /// Ok when the actor may do `action` on `bucket/key`; else the per-key
    /// error text.
    pub(crate) fn check(&self, action: S3Action, bucket: &str, key: &str) -> Result<(), String> {
        match self {
            Self::Unrestricted => Ok(()),
            Self::User {
                user,
                context,
                rules,
                refused,
                ..
            } => {
                if let Some(refusal) =
                    rules.refusal(crate::admission::Effect::of_action(action), bucket, key)
                {
                    refused.add(refusal.matched());
                    // One plain sentence; the caller names the key, and the rule name stays in the log.
                    let why = refusal
                        .operator_message()
                        .map_or_else(String::new, |m| format!(": {m}"));
                    return Err(format!(
                        "a request rule refuses to {} it{why}",
                        action.as_str()
                    ));
                }
                if user.can_with_context(action, bucket, key, context) {
                    Ok(())
                } else {
                    refused.add_iam();
                    Err(format!(
                        "AccessDenied: {} may not {} {bucket}/{key}",
                        user.name,
                        action.as_str()
                    ))
                }
            }
        }
    }

    /// May the actor list `bucket` under `prefix`? THE S3 LIST decision
    /// (`iam::decision::list_decision`, `s3:prefix` = prefix), after the admission rules.
    pub(crate) fn may_list(&self, bucket: &str, prefix: &str) -> bool {
        match self {
            Self::Unrestricted => true,
            Self::User {
                user,
                context,
                rules,
                ..
            } => {
                // The LIST of the prefix meets the chain as the S3 LIST request line does.
                if rules.list_refusal(bucket, prefix).is_some() {
                    return false;
                }
                // A folder walk is a LIST of the prefix with no delimiter and no limit.
                let ctx = crate::iam::decision::list_context(context, prefix, None, None);
                let (verdict, _) =
                    crate::iam::decision::list_decision(user, bucket, prefix, context, &ctx);
                matches!(verdict, crate::iam::decision::Verdict::Allowed(_))
            }
        }
    }

    /// The S3 LIST's scope for this actor: filtered per key for a user.
    pub(crate) fn list_scope(&self) -> Option<crate::iam::ListScope> {
        match self {
            Self::Unrestricted => None,
            Self::User { user, context, .. } => Some(crate::iam::ListScope::Filtered {
                user: user.clone(),
                context: context.clone(),
            }),
        }
    }

    /// The audit actor.
    pub(crate) fn label(&self) -> &str {
        match self {
            Self::Unrestricted => "admin",
            Self::User { user, .. } => &user.name,
        }
    }
}

/// THE admission of an admin write into `targets` (every gate of
/// `maintenance::gate::verdict`, the first refusal in gate order).
async fn admit_admin(
    s3: &crate::api::handlers::AppState,
    targets: &[(&str, crate::maintenance::gate::WriteKind)],
) -> Result<crate::maintenance::gate::Admitted, AdminError> {
    s3.admit(crate::maintenance::gate::Writer::Admin, targets)
        .await
        .map_err(|refusal| refusal.to_admin_error())
}

/// The admission of a bulk copy into `dest`.
pub(crate) async fn copy_gates(
    s3: &crate::api::handlers::AppState,
    dest: &str,
) -> Result<crate::maintenance::gate::Admitted, AdminError> {
    admit_admin(s3, &[(dest, crate::maintenance::gate::WriteKind::Store)]).await
}

/// The admission of a bulk move: it stores into `dest` and frees space in
/// `source` (a job's disk wait lets the source delete in).
pub(crate) async fn move_gates(
    s3: &crate::api::handlers::AppState,
    dest: &str,
    source: &str,
) -> Result<crate::maintenance::gate::Admitted, AdminError> {
    use crate::maintenance::gate::WriteKind;
    admit_admin(
        s3,
        &[(dest, WriteKind::Store), (source, WriteKind::FreesSpace)],
    )
    .await
}

/// The admission of the start of a delete job on `bucket`: only the gates
/// that last (configuration). The job waits out the others page by page.
pub(crate) async fn delete_job_gates(
    s3: &crate::api::handlers::AppState,
    bucket: &str,
) -> Result<(), AdminError> {
    use crate::maintenance::gate::{verdict, Access, WriteKind, Writer};
    let facts = s3
        .write_facts(bucket, WriteKind::FreesSpace)
        .await
        .lasting();
    verdict(
        bucket,
        &facts,
        Writer::Admin,
        Access::Write(WriteKind::FreesSpace),
    )
    .map_err(|refusal| refusal.to_admin_error())
}

/// Outbox append for an admin write, same shape as the S3 adapter's (source
/// `S3Api`: these are client writes, so replication and webhooks see them).
pub(crate) async fn emit_event(
    s3: &Arc<AppState>,
    kind: crate::event_outbox::EventKind,
    bucket: &str,
    key: &str,
    payload: serde_json::Value,
) {
    crate::api::handlers::object_helpers::enqueue_object_event(
        s3,
        crate::event_outbox::NewEvent::new(
            kind,
            bucket,
            key,
            crate::event_outbox::EventSource::S3Api,
            crate::replication::current_unix_seconds(),
            payload,
        ),
    )
    .await;
}

/// The `post_commit` step of an admin delete batch: an `ObjectDeleted`
/// outbox event for each key, inside the key's detached unit.
pub(crate) fn deleted_event_emitter(
    s3: &Arc<AppState>,
    bucket: &str,
) -> Arc<crate::deltaglider::PostCommitDelete> {
    let (s3, bucket) = (s3.clone(), bucket.to_string());
    Arc::new(
        move |key: &str, outcome: &crate::deltaglider::DeleteOutcome| {
            if !matches!(outcome, crate::deltaglider::DeleteOutcome::Deleted(_)) {
                return Box::pin(async {});
            }
            let (s3, bucket, key) = (s3.clone(), bucket.clone(), key.to_string());
            Box::pin(async move {
                emit_event(
                    &s3,
                    crate::event_outbox::EventKind::ObjectDeleted,
                    &bucket,
                    &key,
                    serde_json::json!({}),
                )
                .await
            })
        },
    )
}

// ---------------------------------------------------------------------------
// Browser jobs (delete, copy, move): started by `POST /jobs` (job_start.rs),
// seen and cancelled by their owner at `/objects/jobs/:id[/cancel]`
// ---------------------------------------------------------------------------

/// The kinds a browser session starts: each acts as its stored principal.
pub(crate) const BULK_KINDS: [&str; 3] = [
    crate::maintenance::delete::KIND,
    crate::maintenance::bulk_copy::COPY,
    crate::maintenance::bulk_copy::MOVE,
];

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteJobRequest {
    pub bucket: AdminBucket,
    /// Folders: everything under each is deleted.
    #[serde(default)]
    pub prefixes: Vec<AdminObjectPath>,
    /// Objects selected directly.
    #[serde(default)]
    pub keys: Vec<AdminObjectPath>,
    /// The browser's count of the objects to delete (shown as the total).
    #[serde(default)]
    pub expected: u64,
    /// Wait this many seconds before the job runs, so that a cancel (Undo)
    /// can stop it; 0 runs it at once.
    #[serde(default)]
    pub delay_secs: u64,
    /// The ETag the browser saw for some of `keys`: such a key is deleted
    /// only while the object still has it.
    #[serde(default)]
    pub etags: std::collections::BTreeMap<String, String>,
    /// The LastModified the browser saw (unix ms) for some of `keys`: with
    /// the ETag it names the version, so a same-bytes rewrite is kept.
    #[serde(default)]
    pub modified: std::collections::BTreeMap<String, i64>,
    /// The browser's random id of this press: a repeated start with it (a
    /// Retry after no answer) gets the job of the first start.
    #[serde(default)]
    pub request_id: Option<String>,
}

/// Pure: whether a LIST of the bucket at `home` shows the backend's
/// LastModified (S3) rather than `created_at` (filesystem); `None` when the
/// router could not tell or the backend is not in the config.
fn lists_backend_time(
    home: &crate::storage::BucketHome,
    config: &crate::config::Config,
) -> Option<bool> {
    use crate::storage::BucketHome;
    let name = match home {
        BucketHome::Backend(name) => name.clone(),
        BucketHome::Default => config.default_backend_name(),
        BucketHome::Undetermined => return None,
    };
    config
        .backend_by_name(&name)
        .map(|b| matches!(b, crate::config::BackendConfig::S3 { .. }))
}

/// The longest request id of a delete start.
const MAX_REQUEST_ID_LEN: usize = 64;

/// Pure: a request id is 1-64 characters of `A-Z a-z 0-9 - _`.
fn valid_request_id(id: &str) -> bool {
    (1..=MAX_REQUEST_ID_LEN).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The answer of a job start: the run id, and its id in the jobs API.
#[derive(Debug, Serialize)]
pub struct JobStarted {
    pub job_id: i64,
    pub id: String,
    /// A delayed job does not run before this time (unix seconds).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_before: Option<i64>,
    /// The answer names a job that an earlier start with this request id made.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub repeat: bool,
}

impl JobStarted {
    pub(crate) fn accepted(job_id: i64) -> (StatusCode, Json<Self>) {
        Self::accepted_not_before(job_id, None)
    }

    fn accepted_not_before(job_id: i64, not_before: Option<i64>) -> (StatusCode, Json<Self>) {
        let id = format!("maintenance:{job_id}");
        (
            StatusCode::ACCEPTED,
            Json(Self {
                job_id,
                id,
                not_before,
                repeat: false,
            }),
        )
    }
}

/// Kind `delete`: folders and objects of one bucket. The job runs with the
/// session's permissions (checked again on every page); closing the
/// browser does not stop it.
pub(crate) async fn start_delete_job(
    state: &Arc<crate::api::admin::AdminState>,
    session: &BulkSession,
    owner: &super::auth::SessionOwner,
    headers: &axum::http::HeaderMap,
    via: StartedVia,
    req: DeleteJobRequest,
) -> Result<(StatusCode, Json<JobStarted>), AdminError> {
    use crate::maintenance::delete::{self as job, DeleteParams};
    let bucket = req.bucket.admit(state)?;
    super::require_bucket(state, &bucket).await?;
    if req.prefixes.is_empty() && req.keys.is_empty() {
        return Err(AdminError::invalid("nothing to delete"));
    }
    if req.keys.len() > job::MAX_KEYS || req.prefixes.len() > job::MAX_PREFIXES {
        return Err(AdminError::invalid(format!(
            "too many entries (at most {} objects and {} folders; a folder may hold any number)",
            job::MAX_KEYS,
            job::MAX_PREFIXES
        )));
    }
    if req.delay_secs > job::MAX_DELAY_SECS {
        return Err(AdminError::invalid(format!(
            "delay_secs is {}; the most is {}",
            req.delay_secs,
            job::MAX_DELAY_SECS
        )));
    }
    for (field, named) in [
        ("etags", req.etags.keys().collect::<Vec<_>>()),
        ("modified", req.modified.keys().collect()),
    ] {
        if let Some(stray) = named
            .into_iter()
            .find(|k| !req.keys.iter().any(|key| key.as_str() == k.as_str()))
        {
            return Err(AdminError::invalid(format!(
                "{field} names '{stray}', which is not in keys"
            )));
        }
    }
    if let Some(id) = req.request_id.as_deref().filter(|id| !valid_request_id(id)) {
        return Err(AdminError::invalid(format!(
            "request_id '{id}' is not 1-{MAX_REQUEST_ID_LEN} characters of A-Z, a-z, 0-9, - and _"
        )));
    }
    let actor = BulkActor::for_session(state, session)?;
    let selection = Selection {
        prefixes: req.prefixes.iter().map(|p| p.to_string()).collect(),
        keys: req.keys.iter().map(|k| k.to_string()).collect(),
        etags: req.etags.clone(),
        modified: req.modified.clone(),
    };
    // A repeat is answered before the gates: its job exists whatever they say now.
    if let Some(id) = req.request_id.as_deref() {
        if let Some(j) = earlier_start(state, job::KIND, &bucket, &owner.0, id).await? {
            return repeat_answer(&j, &selection);
        }
    }
    delete_job_gates(&state.s3_state, &bucket).await?;
    for prefix in &req.prefixes {
        // Never the whole bucket, and only a folder.
        if prefix.is_empty() || !prefix.ends_with('/') {
            return Err(AdminError::invalid(format!(
                "'{}' is not a folder (it must end with /)",
                &**prefix
            )));
        }
        if !actor.may_list(&bucket, prefix) {
            return Err(AdminError::forbidden(format!(
                "AccessDenied: {} may not list {}/{}",
                actor.label(),
                &*bucket,
                &**prefix
            )));
        }
    }
    // Only listed times need the backend type: folders and ETags never ask.
    let listed_backend_time = !req.modified.is_empty() && {
        let home = {
            use crate::storage::StorageBackend as _;
            let engine = state.s3_state.engine.load_full();
            engine.storage().bucket_home(&bucket).await
        };
        lists_backend_time(&home, &*state.config.read().await).ok_or_else(|| {
            AdminError::unavailable(format!(
                "the backend of bucket '{}' could not be determined (a backend did not answer); \
                 nothing was deleted",
                &*bucket
            ))
        })?
    };
    let params = DeleteParams {
        prefixes: req.prefixes.iter().map(|p| p.to_string()).collect(),
        keys: req.keys.iter().map(|k| k.to_string()).collect(),
        principal: session.principal(),
        expected: req.expected,
        etags: req.etags,
        modified: req.modified,
        listed_backend_time,
        owner_session: Some(owner.0.clone()),
        request_id: req.request_id.clone(),
    };
    let not_before = (req.delay_secs > 0)
        .then(|| crate::config_db::job_store::current_unix_seconds() + req.delay_secs as i64);
    let repeat = req.request_id.as_deref().map(|id| (owner.0.as_str(), id));
    let job_id = match create_bulk_job_once(
        state,
        job::KIND,
        &bucket,
        job::PHASE,
        &params,
        (&actor, via),
        not_before,
        repeat,
    )
    .await?
    {
        Created::New(id) => id,
        Created::Repeat(j) => return repeat_answer(&j, &selection),
    };
    info!(
        "bulk delete job #{job_id} on '{}': {} folders, {} objects, delay {} s, by {}",
        &*bucket,
        req.prefixes.len(),
        req.keys.len(),
        req.delay_secs,
        actor.label()
    );
    super::audit_log_bulk(
        session,
        "bulk_delete_job_started",
        actor.label(),
        &format!("job:{job_id}"),
        headers,
    );
    Ok(JobStarted::accepted_not_before(job_id, not_before))
}

/// Kind `copy` / `move`: a selection of one bucket into a destination
/// bucket and folder, as a job that acts as the session's principal. The
/// writes are admitted now (as a synchronous copy was) and again per page.
pub(crate) async fn start_transfer_job(
    state: &Arc<crate::api::admin::AdminState>,
    session: &BulkSession,
    headers: &axum::http::HeaderMap,
    moving: bool,
    via: StartedVia,
    req: TransferRequest,
) -> Result<(StatusCode, Json<JobStarted>), AdminError> {
    use crate::maintenance::bulk_copy::{self as job, StorageId, TransferItem, TransferParams};
    let source = req.source_bucket.admit(state)?;
    let dest = req.dest_bucket.admit(state)?;
    // A malformed body answers 400 before any bucket lookup.
    let verb = if moving { "move" } else { "copy" };
    if req.items.is_empty() {
        return Err(AdminError::invalid(format!("no items to {verb}")));
    }
    if req.items.len() > job::MAX_ITEMS {
        return Err(AdminError::invalid(format!(
            "too many items ({} > limit {})",
            req.items.len(),
            job::MAX_ITEMS
        )));
    }
    super::require_bucket(state, &source).await?;
    super::require_bucket(state, &dest).await?;
    // A refusal answers now; the admission ends here (the job admits each page).
    let admitted = if moving {
        move_gates(&state.s3_state, &dest, &source).await?
    } else {
        copy_gates(&state.s3_state, &dest).await?
    };
    drop(admitted);
    let actor = BulkActor::for_session(state, session)?;
    let params = TransferParams {
        source_bucket: source.to_string(),
        dest_bucket: dest.to_string(),
        dest_prefix: req.dest_prefix.to_string(),
        items: req
            .items
            .into_iter()
            .map(|it| TransferItem {
                source_key: it.source_key.to_string(),
                relative: it.relative.to_string(),
                replace: it.replace,
            })
            .collect(),
        no_overwrite: req.no_overwrite,
        principal: session.principal(),
    };
    {
        let engine = state.s3_state.engine.load();
        let (s, d) = (
            StorageId::of(&engine, &params.source_bucket),
            StorageId::of(&engine, &params.dest_bucket),
        );
        if let Some(why) = job::plan_refusal(&params, &s, &d) {
            return Err(AdminError::conflict(why));
        }
    }
    let kind = if moving { job::MOVE } else { job::COPY };
    let job_id = create_bulk_job(
        state,
        kind,
        &source,
        job::PHASE,
        &params,
        (&actor, via),
        None,
    )
    .await?;
    let what = format!(
        "{} -> {}/{} items={}",
        &*source,
        &*dest,
        params.dest_prefix,
        params.items.len()
    );
    info!("bulk {verb} job #{job_id}: {what}, by {}", actor.label());
    super::audit_log_bulk(
        session,
        &format!("bulk_{verb}_job_started"),
        actor.label(),
        &format!("job:{job_id} {what}"),
        headers,
    );
    Ok(JobStarted::accepted(job_id))
}

/// Queue a browser job on `bucket` (it holds no bucket: never refused by
/// the one-active-job index) and wake the workers. With `not_before`, no
/// worker claims it before that time.
async fn create_bulk_job(
    state: &Arc<crate::api::admin::AdminState>,
    kind: &str,
    bucket: &str,
    phase: &str,
    params: &impl Serialize,
    (actor, via): (&BulkActor, StartedVia),
    not_before: Option<i64>,
) -> Result<i64, AdminError> {
    match create_bulk_job_once(
        state,
        kind,
        bucket,
        phase,
        params,
        (actor, via),
        not_before,
        None,
    )
    .await?
    {
        Created::New(id) => Ok(id),
        Created::Repeat(j) => Ok(j.id),
    }
}

/// A job start: a new job, or the job of an earlier start with the same request id.
enum Created {
    New(i64),
    Repeat(Box<crate::config_db::job_store::JobRun>),
}

/// The job that this session started earlier with `request_id`, if any.
async fn earlier_start(
    state: &Arc<crate::api::admin::AdminState>,
    kind: &str,
    bucket: &str,
    owner: &str,
    request_id: &str,
) -> Result<Option<crate::config_db::job_store::JobRun>, AdminError> {
    let db = state.jobs_db.as_ref().ok_or_else(AdminError::no_jobs_db)?;
    let db = db.lock().await;
    Ok(db
        .jobs()
        .oneoff_by_request(kind, &bucket.to_ascii_lowercase(), owner, request_id)?)
}

/// What a delete start names: a repeat must name the same.
#[derive(Debug, PartialEq, Eq)]
struct Selection {
    prefixes: Vec<String>,
    keys: Vec<String>,
    etags: std::collections::BTreeMap<String, String>,
    modified: std::collections::BTreeMap<String, i64>,
}

impl Selection {
    fn of_job(j: &crate::config_db::job_store::JobRun) -> Option<Self> {
        let p = crate::maintenance::delete::parse_params(j.params.as_deref()?).ok()?;
        Some(Self {
            prefixes: p.prefixes,
            keys: p.keys,
            etags: p.etags,
            modified: p.modified,
        })
    }
}

/// The answer of a repeated start: its job (200), never a second one; 409
/// when the request id names another selection.
fn repeat_answer(
    j: &crate::config_db::job_store::JobRun,
    selection: &Selection,
) -> Result<(StatusCode, Json<JobStarted>), AdminError> {
    if Selection::of_job(j).as_ref() != Some(selection) {
        return Err(AdminError::conflict(format!(
            "request_id names job {}, which deletes another selection; nothing was started",
            j.id
        )));
    }
    let (_, mut started) = JobStarted::accepted_not_before(j.id, j.not_before());
    started.repeat = true;
    Ok((StatusCode::OK, started))
}

/// [`create_bulk_job`], unless `repeat` (owner session, request id) names an
/// earlier job; the look-up and the insert hold one lock of the jobs DB.
#[allow(clippy::too_many_arguments)]
async fn create_bulk_job_once(
    state: &Arc<crate::api::admin::AdminState>,
    kind: &str,
    bucket: &str,
    phase: &str,
    params: &impl Serialize,
    (actor, via): (&BulkActor, StartedVia),
    not_before: Option<i64>,
    repeat: Option<(&str, &str)>,
) -> Result<Created, AdminError> {
    let params = serde_json::to_string(params).expect("params serialize");
    let db = state.jobs_db.as_ref().ok_or_else(AdminError::no_jobs_db)?;
    let (bucket, now) = (
        bucket.to_ascii_lowercase(),
        crate::config_db::job_store::current_unix_seconds(),
    );
    let db = db.lock().await;
    if let Some((owner, id)) = repeat {
        if let Some(j) = db.jobs().oneoff_by_request(kind, &bucket, owner, id)? {
            return Ok(Created::Repeat(Box::new(j)));
        }
    }
    let created = db.jobs().oneoff_create_browser(
        kind,
        &bucket,
        phase,
        Some(&params),
        actor.label(),
        via,
        now,
        not_before,
    )?;
    drop(db);
    let job_id =
        created.ok_or_else(|| AdminError::conflict(format!("the {kind} job was refused")))?;
    crate::maintenance::wake_workers(&state.s3_state.maintenance_notify);
    Ok(Created::New(job_id))
}

/// The browser job `id` if the session may see it: its owner, an admin or
/// open session. Any other session gets 404, as for a job that does not exist.
fn owned_bulk_job(
    db: &crate::config_db::JobsDb,
    session: &BulkSession,
    id: i64,
) -> Result<crate::config_db::job_store::JobRun, AdminError> {
    // By the stored principal, never by the display name in `triggered_by`.
    db.jobs()
        .run(id)?
        .filter(|j| BULK_KINDS.contains(&j.kind.as_str()))
        .filter(|j| {
            crate::maintenance::principal::may_cancel(
                &session.principal(),
                session.session_key(),
                j.params.as_deref(),
            )
        })
        .ok_or_else(|| AdminError::gone(crate::admin_entity::AdminEntity::Job))
}

/// GET /_/api/admin/objects/jobs/:id — a browser job and its first
/// failures (key, destination, error), for its owner or an admin.
pub async fn get_bulk_job(
    Extension(session): Extension<BulkSession>,
    State(state): State<Arc<crate::api::admin::AdminState>>,
    AdminPath(id): AdminPath<i64>,
) -> Result<Json<serde_json::Value>, AdminError> {
    let db = state.jobs_db.as_ref().ok_or_else(AdminError::no_jobs_db)?;
    let db = db.lock().await;
    let job = owned_bulk_job(&db, &session, id)?;
    let failures: Vec<_> = db
        .jobs()
        .oneoff_failures(id, MAX_FAILURE_ENTRIES)?
        .into_iter()
        .map(|f| serde_json::json!({ "key": f.object_key, "detail": f.detail, "error": f.error }))
        .collect();
    drop(db);
    let mut view = super::maintenance::MaintenanceJobView::from(job);
    view.may_cancel = Some(true);
    Ok(Json(
        serde_json::json!({ "job": view, "failures": failures }),
    ))
}

/// POST /_/api/admin/objects/jobs/:id/cancel — an admin or open session
/// cancels any browser job; a user cancels the jobs it started.
pub async fn cancel_bulk_job(
    Extension(session): Extension<BulkSession>,
    State(state): State<Arc<crate::api::admin::AdminState>>,
    headers: axum::http::HeaderMap,
    AdminPath(id): AdminPath<i64>,
) -> Result<Json<serde_json::Value>, AdminError> {
    use crate::config_db::job_store::CancelOutcome;
    let actor = BulkActor::for_session(&state, &session)?;
    let db = state.jobs_db.as_ref().ok_or_else(AdminError::no_jobs_db)?;
    let (outcome, kind) = {
        let db = db.lock().await;
        let job = owned_bulk_job(&db, &session, id)?;
        (db.jobs().oneoff_request_cancel(id)?, job.kind)
    };
    crate::maintenance::wake_workers(&state.s3_state.maintenance_notify);
    let status = match outcome {
        CancelOutcome::CancelledImmediately => "cancelled",
        CancelOutcome::CancelRequested => "cancelling",
        CancelOutcome::NotActive => return Err(AdminError::conflict("the job is not active")),
    };
    super::audit_log_bulk(
        &session,
        &format!("bulk_{kind}_job_cancel"),
        actor.label(),
        &format!("job:{id}"),
        &headers,
    );
    Ok(Json(serde_json::json!({ "status": status })))
}

/// The running totals of a bulk delete after one more key.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct DeleteProgress {
    /// Keys finished so far, deleted or failed.
    pub done: usize,
    pub deleted: usize,
    pub failed: usize,
}

/// What happened to one key of a bulk delete.
enum KeyOutcome {
    /// Deleted, or already absent.
    Deleted,
    Failed(String),
    /// The backend did not answer now: the object may still exist.
    Unanswered(String),
    /// Not tried: a maintenance job armed on the bucket first.
    Skipped,
    /// Kept: the object's ETag is not the one the caller saw.
    Changed,
}

/// Whether the response counts a key with this outcome as deleted (a key
/// already gone is deleted: the delete is idempotent). Every other
/// outcome counts as failed. The progress totals use it; the streaming
/// tests check that the last totals equal the response's counts (an unanswered key is in
/// `failed` of the totals and in `unanswered` of the response).
fn counts_as_deleted(outcome: &crate::deltaglider::DeleteOutcome) -> bool {
    use crate::deltaglider::DeleteOutcome;
    matches!(outcome, DeleteOutcome::Deleted(_) | DeleteOutcome::NotFound)
}

/// Delete `keys` from `bucket` in one [`DynEngine::delete_batch`]: each
/// folder is checked once for a reference.bin to reclaim, after its last
/// key, and the folders run in parallel. A key the actor may not delete
/// is not tried.
///
/// `on_progress` gets the running totals after each key, in the order the
/// keys end: `done` goes 1, 2, … up to the number of keys, and the last
/// totals are the counts of the response.
///
/// [`DynEngine::delete_batch`]: crate::deltaglider::DynEngine::delete_batch
/// A key named in `seen` is deleted only while the stored object is that
/// version, ETag and LastModified (read under the object's write lock);
/// otherwise it is kept and reported in [`DeleteResponse::changed`].
pub(crate) async fn run_bulk_delete(
    s3: &Arc<AppState>,
    permit: &crate::maintenance::gate::Admitted,
    bucket: &str,
    keys: &[AdminObjectPath],
    seen: crate::maintenance::delete::Seen<'_>,
    actor: &BulkActor,
    on_progress: &(dyn Fn(DeleteProgress) + Send + Sync),
) -> DeleteResponse {
    use crate::deltaglider::{DeleteHooks, DeleteItem, DeleteOutcome};
    let engine = s3.engine.load_full();
    // Same gate participation as run_copy_loop: visible to the worker's
    // drain, and stops the moment a maintenance job arms mid-loop.
    let gate = &s3.write_gate;
    // RAII drain slot — released on drop even if the handler future is
    // cancelled mid-loop (H12).
    let _write = gate.begin_write(bucket);
    // Each backend DELETE holds this second count to its end.
    let count = crate::maintenance::gate::Counted::By(Arc::new(_write.commit_count()));
    // Counted and reported under one lock, so the totals go out in order.
    let totals = std::sync::Mutex::new(DeleteProgress::default());
    let tally = |deleted: bool| {
        let mut t = totals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        t.done += 1;
        if deleted {
            t.deleted += 1;
        } else {
            t.failed += 1;
        }
        on_progress(*t);
    };
    let mut outcomes = Vec::with_capacity(keys.len());
    let mut batch = Vec::new();
    for (i, key) in keys.iter().enumerate() {
        match actor.check(S3Action::Delete, bucket, key) {
            Ok(()) => batch.push(i),
            Err(denied) => {
                tally(false);
                outcomes.push((i, KeyOutcome::Failed(denied)));
            }
        }
    }
    // One rule with the page check of a delete job and the request gate: a delete
    // passes a bucket whose job waits for disk space (it frees space).
    let proceed = || !gate.is_busy_for(bucket, crate::maintenance::gate::WriteKind::FreesSpace);
    let emit = |_key: &str, outcome: &DeleteOutcome| -> futures::future::BoxFuture<'static, ()> {
        tally(counts_as_deleted(outcome));
        Box::pin(async {})
    };
    let done = engine
        .delete_batch(
            permit,
            bucket,
            batch
                .iter()
                .map(|&i| match seen.check(keys[i].as_str()) {
                    Some((etag, modified)) => {
                        DeleteItem::only_if(keys[i].as_str(), move |stored| {
                            crate::maintenance::delete::same_version(
                                &stored.etag(),
                                stored.created_at.timestamp_millis(),
                                stored
                                    .stored_last_modified
                                    .filter(|_| seen.backend_time)
                                    .map(|t| t.timestamp()),
                                etag.as_deref(),
                                modified,
                            )
                        })
                    }
                    None => DeleteItem::new(keys[i].as_str()),
                })
                .collect(),
            DeleteHooks {
                proceed: Some(&proceed),
                on_outcome: Some(&emit),
                post_commit: Some(deleted_event_emitter(s3, bucket)),
                counted: count.clone(),
            },
        )
        .await;
    drop(_write);
    for (i, outcome) in batch.into_iter().zip(done) {
        outcomes.push((
            i,
            match outcome {
                // Not-found is treated as deleted (idempotent). The same
                // rule as `counts_as_deleted`, which the progress uses.
                DeleteOutcome::Deleted(_) | DeleteOutcome::NotFound => KeyOutcome::Deleted,
                DeleteOutcome::Skipped => KeyOutcome::Skipped,
                DeleteOutcome::Failed(e) => {
                    if crate::transfer::CopyClass::of_engine(&e).backend_unanswered() {
                        // The storage chain, as every other job kind records it: the UI turns it into a plain cause.
                        KeyOutcome::Unanswered(e.to_string())
                    } else {
                        KeyOutcome::Failed(crate::api::S3Error::from(e).to_string())
                    }
                }
                DeleteOutcome::Changed => KeyOutcome::Changed,
            },
        ));
    }
    delete_response(bucket, keys, outcomes)
}

/// The response, in request order: the skipped keys are counted as failed
/// and reported once, at the first of them.
fn delete_response(
    bucket: &str,
    keys: &[AdminObjectPath],
    mut outcomes: Vec<(usize, KeyOutcome)>,
) -> DeleteResponse {
    outcomes.sort_by_key(|(i, _)| *i);
    let skipped = outcomes
        .iter()
        .filter(|(_, o)| matches!(o, KeyOutcome::Skipped))
        .count();
    let mut res = DeleteResponse {
        deleted: 0,
        failed: 0,
        failures: Vec::new(),
        changed: Vec::new(),
        unanswered: Vec::new(),
        answered: Vec::new(),
    };
    let mut skip_reported = false;
    for (i, outcome) in outcomes {
        let error = match outcome {
            KeyOutcome::Deleted => {
                res.deleted += 1;
                res.answered.push((keys[i].to_string(), Answered::Deleted));
                continue;
            }
            KeyOutcome::Failed(error) => {
                res.answered
                    .push((keys[i].to_string(), Answered::Failed(error.clone())));
                error
            }
            KeyOutcome::Unanswered(error) => {
                res.unanswered.push(DeleteFailure {
                    key: keys[i].to_string(),
                    error,
                });
                continue;
            }
            KeyOutcome::Changed => {
                res.changed.push(keys[i].to_string());
                res.answered.push((keys[i].to_string(), Answered::Changed));
                continue;
            }
            KeyOutcome::Skipped if skip_reported => {
                res.failed += 1;
                continue;
            }
            KeyOutcome::Skipped => {
                skip_reported = true;
                format!(
                    "a maintenance job started on bucket '{bucket}' — {skipped} remaining \
                     key(s) skipped; retry after the job finishes"
                )
            }
        };
        res.failed += 1;
        if res.failures.len() < MAX_FAILURE_ENTRIES {
            res.failures.push(DeleteFailure {
                key: keys[i].to_string(),
                error,
            });
        }
    }
    res
}

// ---------------------------------------------------------------------------
// GET /_/api/admin/objects/zip?keys=bucket/key1,bucket/key2,...
// ---------------------------------------------------------------------------
//
// The archive streams. The first readable entry opens BEFORE the answer, so
// a request where no file can be read still gets an error status. A later
// file that cannot be opened goes into the skip report inside the archive;
// a file that fails after its bytes started aborts the download (see
// `crate::zip_stream`). No size cap: memory is bounded by the stream.

/// ZIP entry names for `(bucket, key)` pairs: each key's path below the
/// deepest folder shared by the whole selection, so a zipped folder keeps its
/// structure (`release-3.0/docs/NOTES.md`) and distinct keys can never
/// collide. With keys from several buckets the bucket name leads.
///
/// It used to name entries by basename and "de-duplicate" the later one as
/// `key.replace('/', "_")` — which for a top-level key is the basename again,
/// so selecting `README.md` next to a folder holding another `README.md`
/// failed the whole download with a 500 "Duplicate filename".
fn zip_entry_names(items: &[(String, String)]) -> Vec<String> {
    let multi_bucket = items.windows(2).any(|w| w[0].0 != w[1].0);
    let full: Vec<String> = items
        .iter()
        .map(|(b, k)| {
            if multi_bucket {
                format!("{b}/{k}")
            } else {
                k.clone()
            }
        })
        .collect();
    // Longest shared directory prefix (whole path segments only).
    let dir_of = |p: &str| p.rfind('/').map_or(0, |i| i + 1);
    let mut common = full.first().map_or(0, |p| dir_of(p));
    for p in &full {
        let limit = common.min(dir_of(p));
        let first = &full[0];
        let mut n = 0;
        // Bytes, not `&str` slices: `limit` is a boundary of one path only,
        // and slicing the other there can cut a multi-byte character.
        for (i, (a, b)) in first.as_bytes()[..limit]
            .iter()
            .zip(&p.as_bytes()[..limit])
            .enumerate()
        {
            if a != b {
                break;
            }
            if *a == b'/' {
                n = i + 1;
            }
        }
        common = n;
    }
    full.into_iter()
        .map(|p| zip_safe_name(p[common..].to_string()))
        .collect()
}

/// An entry name that every extractor keeps inside its folder:
/// a key may start with `/` once its shared folder is cut (`a//etc/passwd`),
/// hold `\` (a separator to Windows tools) or start with a drive (`C:`).
/// Such a name is percent-escaped (`%` itself too, so names stay distinct);
/// every other name is left as it is.
fn zip_safe_name(name: String) -> String {
    let b = name.as_bytes();
    let drive = b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
    if !(name.starts_with('/') || name.contains('\\') || drive) {
        return name;
    }
    let mut out = String::with_capacity(name.len() + 8);
    let mut leading = true;
    for (i, c) in name.chars().enumerate() {
        match c {
            '%' => out.push_str("%25"),
            '\\' => out.push_str("%5C"),
            '/' if leading => out.push_str("%2F"),
            ':' if drive && i == 1 => out.push_str("%3A"),
            _ => out.push(c),
        }
        leading &= c == '/';
    }
    out
}

/// `?keys=` of a ZIP download: a JSON array of `bucket/key` strings (what
/// the GUI sends: a key may hold a comma), or the older comma-separated
/// list. A bucket name never starts with `[`, so the two cannot be confused.
/// Each entry splits on its FIRST '/'; an entry without one is an error,
/// never silently dropped.
/// The `(bucket, key)` pairs of a ZIP request. With `bucket` (the GUI's
/// form): `raw` is a JSON array of keys below `prefix`.
/// Without: the legacy `bucket/key` list.
const KEYS_NOT_A_LIST: &str = "The \"keys\" parameter must be a JSON list of text values.";

fn parse_zip_keys(
    bucket: Option<&str>,
    prefix: &str,
    raw: &str,
) -> Result<Vec<(String, String)>, String> {
    if let Some(bucket) = bucket {
        let keys: Vec<String> =
            serde_json::from_str(raw).map_err(|_| KEYS_NOT_A_LIST.to_string())?;
        return Ok(keys
            .into_iter()
            .map(|k| (bucket.to_string(), format!("{prefix}{k}")))
            .collect());
    }
    let entries: Vec<String> = if raw.trim_start().starts_with('[') {
        serde_json::from_str(raw).map_err(|_| KEYS_NOT_A_LIST.to_string())?
    } else {
        raw.split(',')
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect()
    };
    entries
        .iter()
        .map(|item| {
            item.split_once('/')
                .map(|(b, k)| (b.to_string(), k.to_string()))
                .ok_or_else(|| {
                    format!("The \"keys\" entry {item:?} must have the form bucket/key.")
                })
        })
        .collect()
}

pub async fn download_zip(
    Extension(session): Extension<BulkSession>,
    State(state): State<Arc<crate::api::admin::AdminState>>,
    headers: axum::http::HeaderMap,
    AdminQuery(q): AdminQuery<ZipQuery>,
) -> Result<axum::response::Response, AdminError> {
    let bucket = q.bucket.map(|b| b.admit(&state)).transpose()?;
    let parsed =
        parse_zip_keys(bucket.as_deref(), &q.prefix, &q.keys).map_err(AdminError::invalid)?;
    if parsed.is_empty() {
        return Err(AdminError::invalid("?keys names no object"));
    }
    for (b, k) in &parsed {
        super::path_guard::check_bucket(b)
            .and_then(|()| super::path_guard::check_object_path(k))
            .map_err(AdminError::invalid)?;
        super::admit_bucket(&state, b)?;
    }
    let buckets: std::collections::BTreeSet<&str> =
        parsed.iter().map(|(b, _)| b.as_str()).collect();
    for b in buckets {
        super::require_bucket(&state, b).await?;
    }
    if parsed.len() > MAX_BULK_OBJECTS {
        return Err(AdminError::invalid(format!(
            "too many keys ({} > limit {})",
            parsed.len(),
            MAX_BULK_OBJECTS
        )));
    }

    let actor = BulkActor::for_session(&state, &session)?;
    // One engine snapshot for the whole archive, on purpose: every entry
    // reads through the same config, and a config change applied
    // mid-download reaches the next ZIP, not this one (documented in
    // admin-api.md).
    let engine = state.s3_state.engine.load_full();
    let names = zip_entry_names(&parsed);
    let mut skipped: Vec<(String, String)> = Vec::new();
    let mut failures: Vec<ZipFailure> = Vec::new();
    // Authorize every key first, against one IAM snapshot.
    let mut entries: std::collections::VecDeque<crate::zip_stream::Entry<(String, String)>> =
        std::collections::VecDeque::with_capacity(parsed.len());
    for ((bucket, key), name) in parsed.iter().zip(names) {
        let label = format!("{bucket}/{key}");
        if let Err(denied) = actor.check(S3Action::Read, bucket, key) {
            failures.push(ZipFailure::AccessDenied);
            skipped.push((label, denied));
            continue;
        }
        entries.push_back(crate::zip_stream::Entry {
            name,
            label,
            key: (bucket.clone(), key.clone()),
            opened: None,
        });
    }
    // Open the first readable entry before answering.
    while let Some(mut first) = entries.pop_front() {
        match open_zip_entry(&engine, &first.key.0, &first.key.1).await {
            Ok(src) => {
                first.opened = Some(src);
                entries.push_front(first);
                break;
            }
            Err(e) => {
                debug!("zip: skipping {}: {}", first.label, e);
                failures.push(zip_failure_kind(&e));
                skipped.push((first.label, e.to_string()));
            }
        }
    }
    if entries.is_empty() {
        let msg = zip_skip_report(parsed.len(), &skipped)
            .err()
            .unwrap_or_else(|| "no file to put in the ZIP".to_string());
        return Err(AdminError::status(zip_all_failed_status(&failures), msg));
    }

    info!(
        "zip: streaming {} of {} selected files",
        entries.len(),
        parsed.len()
    );
    // Audited when the download starts: later per-file skips are in the
    // archive's skip report, the IAM denials are known now.
    let mut buckets: Vec<&str> = parsed.iter().map(|(b, _)| b.as_str()).collect();
    buckets.dedup();
    buckets.sort_unstable();
    buckets.dedup();
    let denied = failures
        .iter()
        .filter(|f| **f == ZipFailure::AccessDenied)
        .count();
    super::audit_log_bulk(
        &session,
        "bulk_zip",
        actor.label(),
        &format!(
            "{} keys={} denied={}",
            buckets.join(","),
            parsed.len(),
            denied
        ),
        &headers,
    );
    let requested = parsed.len();
    let open_engine = engine.clone();
    // The body streams after this handler returned: the entries that it opens
    // later read as the same principal.
    let spool_context = crate::deltaglider::spool::capture_context();
    let stream = crate::zip_stream::stream_archive(
        crate::zip_stream::Limits::ZIP,
        entries.into(),
        skipped,
        move |(bucket, key): &(String, String)| {
            let engine = open_engine.clone();
            let (bucket, key) = (bucket.clone(), key.clone());
            let context = spool_context.clone();
            async move {
                crate::deltaglider::spool::in_context(
                    context,
                    open_zip_entry(&engine, &bucket, &key),
                )
                .await
                .map_err(|e| e.to_string())
            }
        },
        move |written: &[String], skipped: &[(String, String)]| {
            let report = zip_skip_report(requested, skipped).ok().flatten()?;
            let taken: Vec<&str> = written.iter().map(String::as_str).collect();
            Some((zip_skip_report_name(&taken), report.into_bytes()))
        },
    );

    let date = chrono::Utc::now().format("%Y-%m-%d").to_string();
    let cd = format!("attachment; filename=\"deltaglider-{date}.zip\"");
    let mut resp = axum::response::Response::new(axum::body::Body::from_stream(stream));
    let h = resp.headers_mut();
    h.insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("application/zip"),
    );
    h.insert(
        axum::http::header::CONTENT_DISPOSITION,
        axum::http::HeaderValue::from_str(&cd).expect("ASCII date"),
    );
    h.insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    Ok(resp)
}

/// Open one object for the ZIP through the engine's streaming retrieve, the
/// path an S3 GET takes: a passthrough object streams from the backend, a
/// large delta decodes to a spool file first (integrity checked before the
/// first byte), a small delta is already in memory.
async fn open_zip_entry(
    engine: &crate::deltaglider::DynEngine,
    bucket: &str,
    key: &str,
) -> Result<crate::zip_stream::EntrySource, crate::deltaglider::EngineError> {
    use crate::deltaglider::RetrieveResponse;
    use futures::{StreamExt, TryStreamExt};
    let (body, metadata) = match engine.retrieve_stream(bucket, key).await? {
        RetrieveResponse::Streamed {
            stream,
            metadata,
            held_spool,
            ..
        } => {
            // A client that stops reading the ZIP must not pin the spool file.
            let policy = crate::deltaglider::stall_guard::StallPolicy::for_body(
                held_spool,
                engine.tuning().response_stall_secs,
                engine.tuning().response_max_hold_secs,
            );
            let stream = crate::deltaglider::stall_guard::StallGuard::new(stream, policy);
            (stream.map_err(std::io::Error::other).boxed(), metadata)
        }
        RetrieveResponse::Buffered { data, metadata, .. } => {
            (crate::zip_stream::in_memory_body(data), metadata)
        }
    };
    Ok(crate::zip_stream::EntrySource {
        // The size an S3 GET announces as Content-Length; the writer fails
        // the entry when the body does not match it.
        size: metadata.file_size,
        modified: metadata.created_at,
        body,
    })
}

/// Archive entry that lists the files a partial ZIP could not include.
const ZIP_SKIP_REPORT_NAME: &str = "_deltaglider-skipped-files.txt";

/// A name for the skip report that no archive entry already uses: a selected
/// file can itself be called `_deltaglider-skipped-files.txt`, and a duplicate
/// entry name fails the whole archive.
fn zip_skip_report_name(taken: &[&str]) -> String {
    let mut name = ZIP_SKIP_REPORT_NAME.to_string();
    let mut n = 2;
    while taken.contains(&name.as_str()) {
        name = format!("_deltaglider-skipped-files-{n}.txt");
        n += 1;
    }
    name
}

/// Why one file of a ZIP could not be read, as far as the status goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ZipFailure {
    NotFound,
    AccessDenied,
    TooLarge,
    Overloaded,
    Other,
}

fn zip_failure_kind(e: &crate::deltaglider::EngineError) -> ZipFailure {
    use crate::deltaglider::EngineError;
    use crate::storage::StorageError;
    if e.is_not_found() {
        return ZipFailure::NotFound;
    }
    match e {
        EngineError::Storage(StorageError::Io(io))
            if io.kind() == std::io::ErrorKind::PermissionDenied =>
        {
            ZipFailure::AccessDenied
        }
        EngineError::Storage(StorageError::AccessDenied(_)) => ZipFailure::AccessDenied,
        EngineError::TooLarge { .. }
        | EngineError::SpoolTooSmall(_)
        | EngineError::Storage(StorageError::TooLarge { .. }) => ZipFailure::TooLarge,
        EngineError::Overloaded(_) | EngineError::Storage(StorageError::Throttled(_)) => {
            ZipFailure::Overloaded
        }
        _ => ZipFailure::Other,
    }
}

/// Status of a ZIP request where no selected file could be read. It used to
/// be 404 for every cause. Now: 404 only when every file is missing; else,
/// by precedence, 403 when access was denied to any file, 413 when a file is
/// too large, 503 when the proxy or the backend shed load, and 502 for any
/// other backend failure.
fn zip_all_failed_status(failures: &[ZipFailure]) -> StatusCode {
    if !failures.is_empty() && failures.iter().all(|f| *f == ZipFailure::NotFound) {
        StatusCode::NOT_FOUND
    } else if failures.contains(&ZipFailure::AccessDenied) {
        StatusCode::FORBIDDEN
    } else if failures.contains(&ZipFailure::TooLarge) {
        StatusCode::PAYLOAD_TOO_LARGE
    } else if failures.contains(&ZipFailure::Overloaded) {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::BAD_GATEWAY
    }
}

/// Decide what a ZIP says about files it could not read. None read: an
/// error, not an empty archive. Some read: a report entry inside the
/// archive, so a partial download never looks complete.
fn zip_skip_report(
    requested: usize,
    skipped: &[(String, String)],
) -> Result<Option<String>, String> {
    if skipped.is_empty() {
        return Ok(None);
    }
    if skipped.len() >= requested {
        let (key, reason) = &skipped[0];
        return Err(format!(
            "None of the {requested} selected files could be read (first: {key}: {reason})"
        ));
    }
    let mut report = format!(
        "{} of {} selected files could not be read and are not in this archive:\n\n",
        skipped.len(),
        requested
    );
    for (key, reason) in skipped {
        report.push_str(&format!("{key}: {reason}\n"));
    }
    Ok(Some(report))
}

// ---------------------------------------------------------------------------
// GET /_/api/admin/objects/list?bucket=...&prefix=...&recursive=true
// ---------------------------------------------------------------------------
//
// Resolves a folder selection into the absolute key list — the server
// equivalent of the browser's `listAllKeys`. Returns one page of up to
// MAX_BULK_OBJECTS keys after `start_after`; a truncated page names the key
// the next page starts after (`next_start_after`).

#[derive(Debug, Deserialize)]
pub struct ListAllQuery {
    pub bucket: AdminBucket,
    #[serde(default)]
    pub prefix: AdminObjectPath,
    /// The last key of the page before.
    #[serde(default)]
    pub start_after: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ListAllResponse {
    pub keys: Vec<String>,
    pub truncated: bool,
    /// With `truncated`: the last key of this page, where the next starts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_start_after: Option<String>,
}

pub async fn list_all(
    Extension(session): Extension<BulkSession>,
    State(state): State<Arc<crate::api::admin::AdminState>>,
    AdminQuery(q): AdminQuery<ListAllQuery>,
) -> Result<Json<ListAllResponse>, AdminError> {
    if q.prefix.is_empty() {
        return Err(AdminError::invalid(
            "prefix is required (refusing whole-bucket recursion)",
        ));
    }

    let bucket = q.bucket.admit(&state)?;
    let actor = BulkActor::for_session(&state, &session)?;
    if !actor.may_list(&bucket, &q.prefix) {
        return Err(AdminError::forbidden(format!(
            "AccessDenied: {} may not list {}/{}",
            actor.label(),
            &*bucket,
            &*q.prefix
        )));
    }
    super::require_bucket(&state, &bucket).await?;
    // The S3 LIST's walk and budget: a scoped user reads only
    // its visible prefixes, under `filtered_list_max_engine_pages` pages in
    // all; the per-key filter is the S3 LIST's.
    let engine = state.s3_state.engine.load();
    let budget = state.config.read().await.filtered_list_max_engine_pages;
    let scope = actor.list_scope();
    match crate::iam::listing::list_keys_for_caller(
        &**engine,
        &bucket,
        &q.prefix,
        scope.as_ref(),
        actor.rules(),
        q.start_after.as_deref(),
        MAX_BULK_OBJECTS,
        budget,
    )
    .await
    {
        Ok((keys, truncated)) => {
            let next_start_after = keys.last().filter(|_| truncated).cloned();
            Ok(Json(ListAllResponse {
                keys,
                truncated,
                next_start_after,
            }))
        }
        Err(crate::iam::listing::ListingError::ScanBudgetSpent) => Err(AdminError::invalid(
            "the folder holds more objects you cannot see than one listing may read \
             (advanced.filtered_list_max_engine_pages); select a narrower folder",
        )),
        Err(crate::iam::listing::ListingError::Engine(e)) => Err(e.into()),
    }
}

#[cfg(test)]
#[path = "bulk_admission_tests.rs"]
mod bulk_admission_tests;

#[cfg(test)]
mod tests {
    /// A chain with no block.
    fn no_rules() -> std::sync::Arc<crate::admission::AdmissionChain> {
        std::sync::Arc::new(crate::admission::AdmissionChain::from_config_parts(
            &Default::default(),
            &[],
        ))
    }

    #[test]
    fn a_page_run_again_after_a_stop_reports_its_refused_keys_once() {
        use super::RefusalTally;
        let reports =
            std::sync::Arc::new(parking_lot::Mutex::new(Vec::<(u64, Option<String>)>::new()));
        let tally = || {
            let reports = reports.clone();
            let mut t = RefusalTally::default();
            t.report = Some(Box::new(move |n, rules| {
                reports.lock().push((n, rules.map(str::to_string)))
            }));
            t
        };
        // The page refuses two keys; a stop ends it before its save.
        {
            let t = tally();
            t.add("no-secret");
            t.add_iam();
        }
        // The page runs again and is saved.
        {
            let t = tally();
            t.add("no-secret");
            t.add_iam();
            t.flush();
            t.flush();
        }
        assert_eq!(
            *reports.lock(),
            vec![(2, Some("`no-secret`×1".to_string()))]
        );
    }

    fn list_actor(perms: &[(&str, &[&str], &[&str])]) -> super::BulkActor {
        let perms = perms
            .iter()
            .map(|(effect, actions, resources)| crate::iam::Permission {
                id: 0,
                effect: effect.to_string(),
                actions: actions.iter().map(|a| a.to_string()).collect(),
                resources: resources.iter().map(|r| r.to_string()).collect(),
                conditions: None,
            })
            .collect();
        super::BulkActor::User {
            user: std::sync::Arc::new(crate::iam::AuthenticatedUser::new("u", "AK", perms)),
            context: Box::new(iam_rs::Context::new()),
            rules: crate::admission::ResourceRules::empty_for_tests(),
            refused: Default::default(),
        }
    }

    /// A Deny of LIST on a folder under an allowed bucket: the folder walk
    /// gets an empty folder, as an S3 LIST of `prefix=secret/` does.
    #[test]
    fn a_folder_that_a_deny_hides_lists_as_empty_as_for_s3() {
        let actor = list_actor(&[
            ("Allow", &["read", "list"], &["releases", "releases/*"]),
            ("Deny", &["list"], &["releases/secret/*"]),
        ]);
        assert!(actor.may_list("releases", "secret/"));
        assert!(actor.may_list("releases", "team/"));
    }

    /// A Deny of LIST on the bucket refuses every folder walk in it, even
    /// under a folder that an Allow names, as an S3 LIST of it is refused.
    #[test]
    fn a_bucket_that_a_deny_refuses_refuses_every_folder_walk() {
        let actor = list_actor(&[
            ("Deny", &["list"], &["releases"]),
            ("Allow", &["read", "list"], &["releases/team/*"]),
        ]);
        assert!(!actor.may_list("releases", "team/"));
        assert!(!actor.may_list("releases", ""));
    }

    /// The folder walk decides as the S3 LIST of the same prefix does, also
    /// for rules with a condition on each LIST key.
    #[test]
    fn may_list_agrees_with_the_s3_list_under_every_list_condition() {
        use crate::iam::decision::{authorize, Verdict};
        let conditions = [
            serde_json::json!({"StringEquals": {"s3:delimiter": "/"}}),
            serde_json::json!({"StringNotEquals": {"s3:delimiter": "/"}}),
            serde_json::json!({"NumericLessThanEquals": {"s3:max-keys": "10"}}),
            serde_json::json!({"NumericGreaterThan": {"s3:max-keys": "10"}}),
            serde_json::json!({"StringLike": {"s3:prefix": "team/*"}}),
            serde_json::json!({"StringNotLike": {"s3:prefix": "team/*"}}),
        ];
        let rule = |effect: &str, resource: &str, conditions| crate::iam::Permission {
            id: 0,
            effect: effect.into(),
            actions: vec!["read".into(), "list".into()],
            resources: vec![resource.into()],
            conditions,
        };
        let (mut yes, mut no) = (0, 0);
        for condition in conditions {
            for perms in [
                vec![rule("Allow", "releases", Some(condition.clone()))],
                vec![
                    rule("Allow", "releases", None),
                    rule("Allow", "releases/*", None),
                    rule("Deny", "releases", Some(condition.clone())),
                ],
            ] {
                let user =
                    std::sync::Arc::new(crate::iam::AuthenticatedUser::new("u", "AK", perms));
                let actor = super::BulkActor::User {
                    user: user.clone(),
                    context: Box::new(iam_rs::Context::new()),
                    rules: crate::admission::ResourceRules::empty_for_tests(),
                    refused: Default::default(),
                };
                for prefix in ["", "team/", "other/"] {
                    let uri = format!("/releases?list-type=2&prefix={prefix}");
                    let target =
                        crate::api::request_target::RequestTarget::from_uri(&uri.parse().unwrap())
                            .unwrap();
                    let s3 = authorize(&user, &axum::http::Method::GET, &target, None).verdict;
                    let s3 = matches!(s3, Verdict::Allowed(_));
                    assert_eq!(
                        actor.may_list("releases", prefix),
                        s3,
                        "{condition} {prefix:?}"
                    );
                    if s3 {
                        yes += 1
                    } else {
                        no += 1
                    }
                }
            }
        }
        assert!(yes > 0 && no > 0, "allowed {yes}, refused {no}");
    }

    /// An operator `deny` + `path_glob` refuses the key for a user session
    /// of the admin bulk endpoints (copy, move, delete, zip, delete jobs);
    /// an admin session is not held to the admission chain.
    #[test]
    fn a_bulk_actor_meets_the_admission_rules_per_key() {
        use super::BulkActor;
        use crate::admission::spec::{ActionSpec, AdmissionBlockSpec, MatchSpec, SimpleAction};
        use crate::iam::{EmptyIamOutcome, IamIndex, IamUser, Permission, S3Action};
        let user = IamUser {
            id: 1,
            name: "dana".into(),
            access_key_id: "AKDANA".into(),
            secret_access_key: "s".into(),
            enabled: true,
            created_at: String::new(),
            permissions: vec![Permission {
                id: 0,
                effect: "Allow".into(),
                actions: vec!["*".into()],
                resources: vec!["*".into()],
                conditions: None,
            }],
            group_ids: vec![],
            auth_source: "local".into(),
            iam_policies: vec![],
            mapped: Default::default(),
        };
        let iam = IamIndex::build_iam_state(vec![user], vec![], EmptyIamOutcome::DenyAll);
        let chain = std::sync::Arc::new(crate::admission::AdmissionChain::from_config_parts(
            &Default::default(),
            &[AdmissionBlockSpec {
                name: "no-secret".into(),
                match_: MatchSpec {
                    bucket: Some("releases".into()),
                    path_glob: Some("secret/**".into()),
                    ..Default::default()
                },
                action: ActionSpec::Simple(SimpleAction::Deny),
            }],
        ));
        let log = crate::test_log_capture::capture("warn");
        let actor = BulkActor::for_user(&iam, "AKDANA", None, &chain).expect("dana");
        for action in [S3Action::Read, S3Action::Write, S3Action::Delete] {
            let err = actor.check(action, "releases", "secret/a.txt").unwrap_err();
            // R30-13 + R31-7: one plain sentence; no rule name, user name, code or repeat of "Access Denied".
            assert_eq!(
                err,
                format!("a request rule refuses to {} it", action.as_str())
            );
            assert!(actor.check(action, "releases", "team/a.txt").is_ok());
            assert!(actor.check(action, "downloads", "secret/a.txt").is_ok());
        }
        // One summary line when the actor ends, not one line per refused key.
        assert!(!log.text().contains("[admission]"), "{}", log.text());
        drop(actor);
        let text = log.text();
        assert_eq!(text.matches("[admission]").count(), 1, "{text}");
        assert!(
            text.contains("3 keys refused by blocks `no-secret`×3"),
            "{text}"
        );
        let actor = BulkActor::for_user(&iam, "AKDANA", None, &chain).expect("dana");
        // The listing the bulk endpoints walk drops the key too.
        assert!(actor
            .rules()
            .and_then(|r| r.listing("releases"))
            .is_some_and(|l| !l.lists_key("secret/a.txt")));
        // A prefix that the rule covers entirely is refused for a LIST too.
        assert!(!actor.may_list("releases", "secret/"));
        assert!(actor.may_list("releases", "team/"));
        assert!(actor.may_list("downloads", "secret/"));
        // A `method` in a rule is the effect on the key.
        let delete_only = std::sync::Arc::new(crate::admission::AdmissionChain::from_config_parts(
            &Default::default(),
            &[AdmissionBlockSpec {
                name: "no-delete".into(),
                match_: MatchSpec {
                    bucket: Some("releases".into()),
                    path_glob: Some("secret/**".into()),
                    method: Some(vec!["DELETE".into()]),
                    ..Default::default()
                },
                action: ActionSpec::Simple(SimpleAction::Deny),
            }],
        ));
        let rejecting = std::sync::Arc::new(crate::admission::AdmissionChain::from_config_parts(
            &Default::default(),
            &[AdmissionBlockSpec {
                name: "maint".into(),
                match_: MatchSpec {
                    bucket: Some("releases".into()),
                    ..Default::default()
                },
                action: ActionSpec::Tagged(crate::admission::spec::TaggedAction::Reject {
                    status: 503,
                    message: Some("back soon".into()),
                }),
            }],
        ));
        let actor_r = BulkActor::for_user(&iam, "AKDANA", None, &rejecting).expect("dana");
        assert_eq!(
            actor_r
                .check(S3Action::Read, "releases", "a.txt")
                .unwrap_err(),
            "a request rule refuses to read it: back soon"
        );
        let actor_d = BulkActor::for_user(&iam, "AKDANA", None, &delete_only).expect("dana");
        assert!(actor_d
            .check(S3Action::Delete, "releases", "secret/a.txt")
            .is_err());
        assert!(actor_d
            .check(S3Action::Read, "releases", "secret/a.txt")
            .is_ok());
        assert!(actor_d
            .check(S3Action::Write, "releases", "secret/a.txt")
            .is_ok());
        // The unrestricted admin actor has no rules at all.
        assert!(BulkActor::Unrestricted.rules().is_none());
        assert!(BulkActor::Unrestricted
            .check(S3Action::Read, "releases", "secret/a.txt")
            .is_ok());
    }

    /// A2 (#171): a delete job acts as the user it names by id, with the
    /// user's permissions of now, after a key rotation. A user who is gone
    /// (or disabled) stops it with a message that names the cause, also when
    /// another user holds the old access key id now.
    #[test]
    fn a_delete_job_acts_as_its_user_by_id() {
        use super::{BulkActor, USER_OF_JOB_GONE};
        use crate::iam::{IamIndex, IamUser, Permission, S3Action};
        use crate::maintenance::principal::Principal;
        let user = |ak: &str, id: i64, enabled: bool, resource: &str| IamUser {
            id,
            name: format!("user-{id}"),
            access_key_id: ak.into(),
            secret_access_key: "s".into(),
            enabled,
            created_at: String::new(),
            permissions: vec![Permission {
                id: 0,
                effect: "Allow".into(),
                actions: vec!["delete".into(), "list".into()],
                resources: vec![resource.into()],
                conditions: None,
            }],
            group_ids: vec![],
            auth_source: "local".into(),
            iam_policies: vec![],
            mapped: Default::default(),
        };
        let iam =
            |u: IamUser| crate::iam::IamState::Iam(IamIndex::from_users(vec![u]).bound_for_tests());
        let job = Principal::User {
            user: crate::iam::user_ref::UserRef::bound_for_tests(7),
            client_ip: None,
        };
        let allowed = |actor: &BulkActor, bucket: &str| {
            actor.check(S3Action::Delete, bucket, "a/1.txt").is_ok()
        };
        // Rotated: user 7 holds AKNEW now, and the job acts as user 7.
        let actor = BulkActor::for_principal(
            &iam(user("AKNEW", 7, true, "releases/*")),
            &job,
            &no_rules(),
        )
        .expect("the owner after a rotation");
        assert_eq!(actor.label(), "user-7");
        assert!(allowed(&actor, "releases") && !allowed(&actor, "downloads"));
        // Permissions reduced since the job started: the job follows them.
        let actor = BulkActor::for_principal(
            &iam(user("AKNEW", 7, true, "downloads/*")),
            &job,
            &no_rules(),
        )
        .expect("the owner with other permissions");
        assert!(!allowed(&actor, "releases"));
        // Another user holds the old access key id now: the job is NOT
        // theirs, and it says why it stops.
        let why = BulkActor::for_principal(
            &iam(user("AKOLD", 8, true, "releases/*")),
            &job,
            &no_rules(),
        )
        .err()
        .expect("a job of a user who is gone");
        assert_eq!(why, USER_OF_JOB_GONE);
        assert!(
            why.contains("backup restore") && why.contains("IAM sync"),
            "{why}"
        );
        // Disabled: the same message.
        let why = BulkActor::for_principal(
            &iam(user("AKNEW", 7, false, "releases/*")),
            &job,
            &no_rules(),
        )
        .err()
        .expect("a disabled owner");
        assert_eq!(why, USER_OF_JOB_GONE);
        // Another binding token at the same id: another person, so the job stops.
        let moved = crate::iam::IamState::Iam(
            IamIndex::from_users(vec![user("AKNEW", 7, true, "releases/*")]).with_test_bindings(
                crate::config_db::bindings::UserBindings::for_tests([(
                    7,
                    format!("{:032x}", 7),
                    crate::config_db::bindings::BindingToken::for_tests(2),
                )]),
            ),
        );
        let why = BulkActor::for_principal(&moved, &job, &no_rules()).err();
        assert_eq!(why.as_deref(), Some(USER_OF_JOB_GONE));
    }

    /// A delete job of an admin is judged by the live admin rule on every
    /// page: a disabled, demoted or deleted admin stops it; the bootstrap
    /// admin never stops.
    #[test]
    fn an_admin_delete_job_follows_the_live_admin_rule() {
        use super::{BulkActor, ADMIN_OF_JOB_GONE};
        use crate::iam::{IamIndex, IamUser, Permission};
        use crate::maintenance::principal::{AdminWho, Principal, SessionRef};
        let user = |ak: &str, id: i64, enabled: bool, resource: &str| IamUser {
            id,
            name: format!("user-{id}"),
            access_key_id: ak.into(),
            secret_access_key: "s".into(),
            enabled,
            created_at: String::new(),
            permissions: vec![Permission {
                id: 0,
                effect: "Allow".into(),
                actions: vec!["*".into()],
                resources: vec![resource.into()],
                conditions: None,
            }],
            group_ids: vec![],
            auth_source: "local".into(),
            iam_policies: vec![],
            mapped: Default::default(),
        };
        let iam =
            |u: IamUser| crate::iam::IamState::Iam(IamIndex::from_users(vec![u]).bound_for_tests());
        let by_key = |ak: &str| Principal::Admin {
            who: AdminWho::Session {
                session: SessionRef::Keyed {
                    user: crate::iam::user_ref::KeyedRef::bound_for_tests(1, ak),
                },
            },
            client_ip: None,
        };
        let by_id = |id: i64| Principal::Admin {
            who: AdminWho::Session {
                session: SessionRef::User {
                    user: crate::iam::user_ref::UserRef::bound_for_tests(id),
                },
            },
            client_ip: None,
        };
        let ok = |i: &crate::iam::IamState, p: &Principal| {
            matches!(
                BulkActor::for_principal(i, p, &no_rules()),
                Ok(BulkActor::Unrestricted)
            )
        };
        let admin = iam(user("AKADM", 1, true, "*"));
        assert!(ok(&admin, &by_key("AKADM")) && ok(&admin, &by_id(1)));
        // Disabled.
        let off = iam(user("AKADM", 1, false, "*"));
        assert!(!ok(&off, &by_key("AKADM")) && !ok(&off, &by_id(1)));
        // Demoted: still enabled, but no longer an admin.
        let demoted = iam(user("AKADM", 1, true, "releases/*"));
        assert_eq!(
            BulkActor::for_principal(&demoted, &by_key("AKADM"), &no_rules())
                .err()
                .as_deref(),
            Some(ADMIN_OF_JOB_GONE)
        );
        assert!(!ok(&demoted, &by_id(1)));
        // Deleted: nobody holds the key or the id.
        let other = iam(user("AKOTHER", 2, true, "*"));
        assert!(!ok(&other, &by_key("AKADM")) && !ok(&other, &by_id(1)));
        // A key rotation stops a login-as job; the session of an OAuth admin goes on.
        let rotated = iam(user("AKNEW", 1, true, "*"));
        assert!(!ok(&rotated, &by_key("AKADM")) && ok(&rotated, &by_id(1)));
        // IAM off: only the bootstrap admin is still an admin.
        let off_iam = crate::iam::IamState::Disabled;
        assert!(!ok(&off_iam, &by_key("AKADM")));
        // The bootstrap admin cannot be demoted.
        for state in [&admin, &off, &demoted, &other, &off_iam] {
            assert!(ok(state, &Principal::bootstrap_admin()));
        }
    }

    fn names(items: &[(&str, &str)]) -> Vec<String> {
        let owned: Vec<(String, String)> = items
            .iter()
            .map(|(b, k)| (b.to_string(), k.to_string()))
            .collect();
        super::zip_entry_names(&owned)
    }

    /// B096: the bulk endpoints take MAX_BULK_OBJECTS keys, so a folder of
    /// exactly that many is not truncated; one more key is.
    #[test]
    fn a_listing_of_exactly_the_bulk_limit_is_not_truncated() {
        let mut keys = Vec::new();
        for i in 0..super::MAX_BULK_OBJECTS {
            assert!(
                !crate::iam::listing::push_listed_key(
                    &mut keys,
                    format!("k{i}"),
                    super::MAX_BULK_OBJECTS
                ),
                "truncated at key {}",
                i + 1
            );
        }
        assert!(crate::iam::listing::push_listed_key(
            &mut keys,
            "one-more".into(),
            super::MAX_BULK_OBJECTS
        ));
        assert_eq!(
            keys.len(),
            super::MAX_BULK_OBJECTS,
            "the extra key is not kept"
        );
    }

    /// The GUI's form names the bucket once and each key below
    /// the shared folder; the legacy `bucket/key` forms still parse.
    #[test]
    fn zip_keys_parse_in_both_forms() {
        let pair = |b: &str, k: &str| (b.to_string(), k.to_string());
        assert_eq!(
            super::parse_zip_keys(Some("b"), "r/", r#"["x, y.pdf","z/w"]"#).unwrap(),
            [pair("b", "r/x, y.pdf"), pair("b", "r/z/w")]
        );
        assert_eq!(
            super::parse_zip_keys(Some("b"), "", "x,y").unwrap_err(),
            "The \"keys\" parameter must be a JSON list of text values."
        );
        assert_eq!(
            super::parse_zip_keys(None, "", "[1]").unwrap_err(),
            "The \"keys\" parameter must be a JSON list of text values."
        );
        assert_eq!(
            super::parse_zip_keys(None, "", "x").unwrap_err(),
            "The \"keys\" entry \"x\" must have the form bucket/key."
        );
        assert_eq!(
            super::parse_zip_keys(None, "", "b/x,c/y").unwrap(),
            [pair("b", "x"), pair("c", "y")]
        );
        assert_eq!(
            super::parse_zip_keys(None, "", r#"["b/x, y"]"#).unwrap(),
            [pair("b", "x, y")]
        );
    }

    /// A browser session reaches these handlers, so a listing
    /// here must go through the S3 LIST's walk (`iam::listing`), which
    /// reads only the visible prefixes under the page budget. A raw engine
    /// listing walks every hidden key.
    #[test]
    fn bulk_handlers_list_only_through_the_s3_list_walk() {
        let src = std::fs::read_to_string("src/api/admin/objects.rs").unwrap();
        let body = crate::source_scan::prod_head(&src);
        for raw in [".list_objects", ".list("] {
            assert!(
                !body.contains(raw),
                "objects.rs calls `{raw}`: use iam::listing"
            );
        }
        assert!(body.contains("listing::list_keys_for_caller("));
    }

    /// The `tokio::spawn(..)` calls in `src` whose body writes an audit
    /// entry (parentheses matched, strings not parsed: a guard, not a parser).
    fn spawned_audits(src: &str) -> Vec<String> {
        let mut found = Vec::new();
        for (start, _) in src.match_indices("tokio::spawn(") {
            let body = &src[start + "tokio::spawn".len()..];
            let mut depth = 0usize;
            let end = body
                .char_indices()
                .find(|&(_, c)| {
                    match c {
                        '(' => depth += 1,
                        ')' => depth -= 1,
                        _ => {}
                    }
                    depth == 0
                })
                .map_or(body.len(), |(i, _)| i);
            if ["audit_log(", "audit_log_bulk(", "audit_log_traffic("]
                .iter()
                .any(|w| body[..end].contains(w))
            {
                found.push(body[..end].chars().take(80).collect());
            }
        }
        found
    }

    /// A spawned task does not inherit the request's audit scope: its
    /// audit entry names "admin" instead of the session's principal and
    /// loses the peer IP. A handler that audits from a task spawns it with
    /// `crate::audit::spawn_in_request_scope`.
    #[test]
    fn handler_tasks_that_audit_keep_the_request_scope() {
        assert_eq!(
            spawned_audits("tokio::spawn(async move { f(g()); super::audit_log(\"x\") });").len(),
            1,
            "the guard sees an audit in a spawned task"
        );
        assert_eq!(
            spawned_audits("tokio::spawn(async { audit_log_bulk(&s, \"x\") });").len(),
            1,
            "the bulk helper is an audit write too"
        );
        assert!(spawned_audits("tokio::spawn(async { f() }); audit_log(\"x\");").is_empty());
        fn sources(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    sources(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    out.push(path);
                }
            }
        }
        let mut files = Vec::new();
        sources(std::path::Path::new("src/api"), &mut files);
        assert!(files.len() > 10, "src/api has its sources");
        let mut offenders = Vec::new();
        for file in files {
            let src = std::fs::read_to_string(&file).unwrap();
            let body = crate::source_scan::prod_head(&src);
            for hit in spawned_audits(&body) {
                offenders.push(format!("{}: {hit}", file.display()));
            }
        }
        assert!(
            offenders.is_empty(),
            "use crate::audit::spawn_in_request_scope: {offenders:#?}"
        );
    }

    /// An entry name comes from an object key, which a writer
    /// chooses. An extractor must never place it outside its folder: no
    /// absolute name (a trimmed `a//etc/passwd`), no `\\` separator, no drive.
    #[test]
    fn zip_entry_names_cannot_leave_the_extraction_folder() {
        let unsafe_name = |n: &String| {
            n.starts_with('/')
                || n.contains('\\')
                || n.as_bytes().get(1) == Some(&b':') && n.as_bytes()[0].is_ascii_alphabetic()
        };
        for items in [
            &[("b", "x//etc/passwd"), ("b", "x/y")][..],
            &[("b", "team/..\\..\\Users\\Public\\evil.lnk")][..],
            &[("b", "C:/Windows/evil.dll")][..],
            &[("b", "d/C:/evil.dll"), ("b", "d/x")][..],
        ] {
            for n in names(items) {
                assert!(!unsafe_name(&n), "unsafe entry name {n:?} for {items:?}");
            }
        }
        // A plain name is unchanged.
        assert_eq!(names(&[("b", "release-3.0/docs/NOTES.md")]), ["NOTES.md"]);
    }

    proptest::proptest! {
        /// E12 guard: whatever the keys, no entry name is absolute, holds a
        /// `\\` or starts with a drive; and distinct keys keep distinct names.
        #[test]
        fn zip_entry_names_are_always_safe_and_distinct(
            keys in proptest::collection::btree_set("[a/C:%.\\\\]{1,8}", 1..6),
        ) {
            let items: Vec<(String, String)> =
                keys.iter().map(|k| ("b".to_string(), k.clone())).collect();
            let out = super::zip_entry_names(&items);
            for n in &out {
                let b = n.as_bytes();
                proptest::prop_assert!(!n.starts_with('/') && !n.contains('\\'), "{n:?}");
                proptest::prop_assert!(!(b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'), "{n:?}");
            }
            let distinct: std::collections::BTreeSet<&String> = out.iter().collect();
            proptest::prop_assert_eq!(distinct.len(), out.len(), "names collide: {:?}", out);
        }
    }

    /// B043: the shared-prefix walk sliced `&str` at a byte offset taken
    /// from another path, which panics inside a multi-byte character.
    #[test]
    fn zip_entry_names_handle_non_ascii_folders() {
        assert_eq!(
            names(&[("b", "docs/a.txt"), ("b", "日本/b.txt")]),
            ["docs/a.txt", "日本/b.txt"]
        );
        assert_eq!(
            names(&[("b", "日本/a.txt"), ("b", "x/b.txt")]),
            ["日本/a.txt", "x/b.txt"]
        );
        assert_eq!(
            names(&[("b", "日本/a.txt"), ("b", "日本/b.txt")]),
            ["a.txt", "b.txt"]
        );
    }

    #[test]
    fn zip_skip_report_never_hides_missing_files() {
        let skip = |k: &str| (k.to_string(), "not found".to_string());
        assert_eq!(super::zip_skip_report(3, &[]), Ok(None));
        // Nothing readable: an error, not an empty 22-byte archive.
        let err = super::zip_skip_report(2, &[skip("b/x"), skip("b/y")]).unwrap_err();
        assert!(err.contains("None of the 2"), "{err}");
        // Partial: the archive carries the list of what is missing.
        let report = super::zip_skip_report(3, &[skip("b/x")]).unwrap().unwrap();
        assert!(report.starts_with("1 of 3 selected files"), "{report}");
        assert!(report.contains("b/x: not found"), "{report}");
    }

    #[test]
    fn zip_skip_report_name_never_collides_with_a_selected_file() {
        assert_eq!(
            super::zip_skip_report_name(&["a.txt"]),
            "_deltaglider-skipped-files.txt"
        );
        assert_eq!(
            super::zip_skip_report_name(&[
                "_deltaglider-skipped-files.txt",
                "_deltaglider-skipped-files-2.txt"
            ]),
            "_deltaglider-skipped-files-3.txt"
        );
    }

    #[test]
    fn zip_all_failed_status_follows_the_cause() {
        use super::ZipFailure::*;
        use axum::http::StatusCode;
        let st = super::zip_all_failed_status;
        assert_eq!(st(&[NotFound, NotFound]), StatusCode::NOT_FOUND);
        assert_eq!(st(&[NotFound, AccessDenied]), StatusCode::FORBIDDEN);
        assert_eq!(st(&[NotFound, Other]), StatusCode::BAD_GATEWAY);
        assert_eq!(st(&[TooLarge, Other]), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(st(&[Overloaded, NotFound]), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(st(&[AccessDenied, TooLarge]), StatusCode::FORBIDDEN);
        assert_eq!(st(&[Other]), StatusCode::BAD_GATEWAY);
        assert_eq!(st(&[]), StatusCode::BAD_GATEWAY);

        use crate::deltaglider::EngineError;
        use crate::storage::StorageError;
        let kind = super::zip_failure_kind;
        assert_eq!(kind(&EngineError::NotFound("k".into())), NotFound);
        assert_eq!(
            kind(&EngineError::Storage(StorageError::NotFound("k".into()))),
            NotFound
        );
        assert_eq!(
            kind(&EngineError::Storage(StorageError::AccessDenied(
                "GetObject failed (status=403): AccessDenied".into()
            ))),
            AccessDenied
        );
        assert_eq!(
            kind(&EngineError::Storage(StorageError::Io(
                std::io::Error::from(std::io::ErrorKind::PermissionDenied)
            ))),
            AccessDenied
        );
        assert_eq!(
            kind(&EngineError::Storage(StorageError::S3(
                "GetObject failed (status=500)".into()
            ))),
            Other
        );
        assert_eq!(
            kind(&EngineError::TooLarge {
                size: 2,
                max: 1,
                limit: crate::config::limits::SizeLimit::MaxObjectSize
            }),
            TooLarge
        );
        assert_eq!(
            kind(&EngineError::Storage(StorageError::Throttled("x".into()))),
            Overloaded
        );
        assert_eq!(kind(&EngineError::Overloaded("x".into())), Overloaded);
    }

    #[test]
    fn zip_names_keep_structure_and_never_collide() {
        // The reported 500: a top-level README.md next to a folder that also
        // holds one.
        assert_eq!(
            names(&[
                ("b", "rel/README.md"),
                ("b", "rel/docs/N.md"),
                ("b", "README.md")
            ]),
            ["rel/README.md", "rel/docs/N.md", "README.md"]
        );
        // Selecting inside a folder drops the shared folder path.
        assert_eq!(
            names(&[("b", "fw/v1/a.tar"), ("b", "fw/v1/sub/b.tar")]),
            ["a.tar", "sub/b.tar"]
        );
        // Shared directory is by whole segment, not by characters.
        assert_eq!(names(&[("b", "fw1/a"), ("b", "fw2/a")]), ["fw1/a", "fw2/a"]);
        assert_eq!(names(&[("b", "one/x.bin")]), ["x.bin"]);
        // Two buckets: the bucket leads, so same keys stay distinct.
        assert_eq!(
            names(&[("a", "k.txt"), ("b", "k.txt")]),
            ["a/k.txt", "b/k.txt"]
        );
    }

    /// Bulk delete on S3: the folders of the request and the backend
    /// requests each one costs.
    mod bulk_delete_cost {
        use super::super::{run_bulk_delete, AdminObjectPath, BulkActor};
        use crate::api::handlers::AppState;
        use crate::deltaglider::{s3_engine, store_deltas};
        use crate::storage::{FakeS3, StorageBackend};

        fn paths(keys: &[String]) -> Vec<AdminObjectPath> {
            keys.iter()
                .map(|k| AdminObjectPath::try_from(k.clone()).unwrap())
                .collect()
        }

        /// LISTs of object folders (not the background listing-facts upkeep).
        fn folder_lists(fake: &FakeS3) -> usize {
            fake.requests()
                .iter()
                .filter(|r| r.contains("list-type=2") && !r.contains("prefix=.dg"))
                .count()
        }

        /// A deleted key used to LIST its folder again ("empty now?"), and
        /// on S3 HEAD every object still in it: about N LISTs and N²/2
        /// HEADs for a folder of N. Now the folder is listed once, after
        /// its last key.
        #[tokio::test]
        async fn a_bulk_delete_lists_each_folder_once_and_reclaims_its_reference() {
            let (engine, fake) = s3_engine().await;
            let mut keys = store_deltas(&engine, "e2e/run-1", 12).await;
            keys.extend(store_deltas(&engine, "e2e/run-1/trace", 12).await);
            keys.extend(store_deltas(&engine, "e2e/run-2", 12).await);
            keys.push("e2e/run-2/never-stored.zip".to_string());
            let state = AppState::for_tests(engine);
            fake.clear();

            let res = run_bulk_delete(
                &state,
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                &paths(&keys),
                crate::maintenance::delete::Seen::none(),
                &BulkActor::Unrestricted,
                &|_| {},
            )
            .await;

            assert_eq!(
                (res.deleted, res.failed),
                (keys.len(), 0),
                "{:?}",
                res.failures
            );
            let (lists, heads) = (
                folder_lists(&fake),
                fake.requests()
                    .iter()
                    .filter(|r| r.starts_with("HEAD "))
                    .count(),
            );
            eprintln!(
                "{} keys in 3 folders: {lists} LISTs, {heads} HEADs",
                keys.len()
            );
            assert!(lists <= 3, "{lists} LISTs for 3 folders");
            assert!(
                heads <= 3 * keys.len(),
                "{heads} HEADs for {} keys",
                keys.len()
            );
            let engine = state.engine.load();
            for folder in ["e2e/run-1", "e2e/run-1/trace", "e2e/run-2"] {
                assert!(
                    !engine.storage().has_reference("b", folder).await.unwrap(),
                    "{folder}: reference.bin is reclaimed"
                );
            }
        }

        /// The folders of one request are deleted concurrently.
        #[tokio::test]
        async fn a_bulk_delete_works_on_several_folders_at_once() {
            let (engine, fake) = s3_engine().await;
            let mut keys = Vec::new();
            for run in 0..crate::deltaglider::BULK_DELETE_CONCURRENCY {
                keys.extend(store_deltas(&engine, &format!("e2e/run-{run}"), 2).await);
            }
            let state = AppState::for_tests(engine);
            fake.set_delete_delay_ms(50);

            let res = run_bulk_delete(
                &state,
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                &paths(&keys),
                crate::maintenance::delete::Seen::none(),
                &BulkActor::Unrestricted,
                &|_| {},
            )
            .await;

            assert_eq!(
                (res.deleted, res.failed),
                (keys.len(), 0),
                "{:?}",
                res.failures
            );
            let peak = fake.peak_deletes_in_flight();
            eprintln!("peak DELETEs in flight: {peak}");
            assert!(peak > 1, "the folders were deleted one after another");
        }

        /// A maintenance job that arms before a key is tried stops the
        /// request: every key left is reported in one failure entry.
        #[tokio::test]
        async fn a_maintenance_job_armed_first_skips_every_key_and_says_so() {
            let (engine, _fake) = s3_engine().await;
            let mut keys = store_deltas(&engine, "e2e/run-1", 3).await;
            keys.extend(store_deltas(&engine, "e2e/run-2", 2).await);
            let state = AppState::for_tests(engine);
            state.write_gate.set_busy("b");

            let res = run_bulk_delete(
                &state,
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                &paths(&keys),
                crate::maintenance::delete::Seen::none(),
                &BulkActor::Unrestricted,
                &|_| {},
            )
            .await;

            assert_eq!((res.deleted, res.failed, res.failures.len()), (0, 5, 1));
            assert_eq!(res.failures[0].key, keys[0]);
            assert!(
                res.failures[0].error.contains("5 remaining key(s) skipped"),
                "{}",
                res.failures[0].error
            );
            let engine = state.engine.load();
            for key in &keys {
                assert!(engine.head("b", key).await.is_ok(), "{key} is still there");
            }
        }

        /// The per-item check of a bulk delete lets a delete pass a job's disk
        /// wait: every key goes.
        #[tokio::test]
        async fn a_bulk_delete_passes_a_job_that_waits_for_disk() {
            let (engine, _fake) = s3_engine().await;
            let keys = store_deltas(&engine, "e2e/run-1", 4).await;
            let state = AppState::for_tests(engine);
            state.write_gate.hold_for_disk("b");

            let res = run_bulk_delete(
                &state,
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                &paths(&keys),
                crate::maintenance::delete::Seen::none(),
                &BulkActor::Unrestricted,
                &|_| {},
            )
            .await;

            assert_eq!((res.deleted, res.failed), (4, 0), "{res:?}");
            let engine = state.engine.load();
            for key in &keys {
                assert!(engine.head("b", key).await.is_err(), "{key} is deleted");
            }
        }
    }
}

#[cfg(test)]
mod listed_time_tests {
    use super::lists_backend_time;
    use crate::storage::BucketHome;

    fn config(default: &str) -> crate::config::Config {
        crate::config::Config::from_yaml_str(&format!(
            "storage:\n  backends:\n    - name: local-disk\n      type: filesystem\n      path: /tmp/x\n    \
             - name: hetzner-fsn1\n      type: s3\n      endpoint: \"https://s3.example\"\n      \
             region: us-east-1\n      access_key_id: a\n      secret_access_key: b\n  \
             default_backend: {default}\n"
        ))
        .unwrap()
    }

    /// The bucket's real home decides, not the default; an unknown home or
    /// backend gives no answer (the start is refused).
    #[test]
    fn the_listed_time_follows_the_bucket_home() {
        let home = |name: &str| BucketHome::Backend(name.into());
        for default in ["local-disk", "hetzner-fsn1"] {
            let c = config(default);
            assert_eq!(lists_backend_time(&home("hetzner-fsn1"), &c), Some(true));
            assert_eq!(lists_backend_time(&home("local-disk"), &c), Some(false));
            assert_eq!(lists_backend_time(&home("gone"), &c), None);
            assert_eq!(lists_backend_time(&BucketHome::Undetermined, &c), None);
        }
        assert_eq!(
            lists_backend_time(&BucketHome::Default, &config("local-disk")),
            Some(false)
        );
        assert_eq!(
            lists_backend_time(&BucketHome::Default, &config("hetzner-fsn1")),
            Some(true)
        );
    }
}
