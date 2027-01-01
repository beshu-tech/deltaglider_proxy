// SPDX-License-Identifier: BUSL-1.1

//! THE config transition: every runtime config change (admin PATCH, section
//! PUT, document apply, backup restore, bootstrap-pair removal, and the
//! background [`crate::config_apply::ConfigMutator`]) goes through
//! [`apply_config_transition`].

use crate::config_db::{ConfigDbError, Unattended, WriteActor};
use std::sync::Arc;

use axum::http::HeaderMap;
use tokio::sync::RwLockWriteGuard;
use tracing_subscriber::EnvFilter;

use super::super::AdminState;
use crate::api::handlers::AppState;
use crate::config::Config;

/// Who runs a transition, and so which runtime handles it has.
pub(crate) enum TransitionCtx<'a> {
    /// The admin API: every step runs.
    Admin {
        state: &'a Arc<AdminState>,
        headers: &'a HeaderMap,
        /// The write puts back a config that was live before (a rollback):
        /// the forward-only gates (the A14 lockout check) do not apply.
        restoring: bool,
        /// The storage-change gate of the write.
        judge: &'a super::StorageJudge,
        /// A backup restore that writes iam.json after this config: the users after it are unknown.
        iam_restored: bool,
    },
    /// A background task (the migrate stage/flip via `ConfigMutator`). It
    /// has the engine, the backend gates and nothing else, so it SKIPS the
    /// steps named by [`BACKGROUND_SKIPPED_STEPS`]; a change that needs one
    /// of them is refused before anything is published.
    Background {
        app: &'a AppState,
        /// Log line of the engine rebuild.
        context: &'a str,
        /// The transition puts back the config that a failed persist
        /// replaced: the encryption witness restores what the failed
        /// change published instead of publishing.
        restoring: bool,
    },
}

/// The steps a [`TransitionCtx::Background`] transition does not run, and the
/// config fields whose change needs each of them.
pub(crate) const BACKGROUND_SKIPPED_STEPS: &[(&str, &str)] = &[
    ("log filter reload", "log_level"),
    (
        "SigV4 / IAM state publish",
        "access_key_id, secret_access_key, authentication",
    ),
    (
        "declarative IAM reconcile",
        "iam_mode, iam_users, iam_groups, auth_providers, group_mapping_rules",
    ),
    (
        "public-prefix snapshot and admission chain rebuild",
        "public_prefixes of a bucket, admission_blocks",
    ),
];

/// Pure: the [`BACKGROUND_SKIPPED_STEPS`] entries that `old → new` needs.
pub(crate) fn background_needs_skipped_steps(old: &Config, new: &Config) -> Vec<&'static str> {
    let public = |c: &Config| {
        c.buckets
            .iter()
            .filter(|(_, p)| !p.public_prefixes.is_empty())
            .map(|(b, p)| (b.clone(), p.public_prefixes.clone()))
            .collect::<Vec<_>>()
    };
    let needs = [
        old.log_level != new.log_level,
        old.access_key_id != new.access_key_id
            || old.secret_access_key != new.secret_access_key
            || old.open_access_requested() != new.open_access_requested(),
        old.iam_mode != new.iam_mode
            || old.iam_users != new.iam_users
            || old.iam_groups != new.iam_groups
            || old.auth_providers != new.auth_providers
            || old.group_mapping_rules != new.group_mapping_rules,
        public(old) != public(new) || old.admission_blocks != new.admission_blocks,
    ];
    BACKGROUND_SKIPPED_STEPS
        .iter()
        .zip(needs)
        .filter(|(_, n)| *n)
        .map(|((step, _), _)| *step)
        .collect()
}

impl TransitionCtx<'_> {
    fn app(&self) -> &AppState {
        match self {
            Self::Admin { state, .. } => &state.s3_state,
            Self::Background { app, .. } => app,
        }
    }
}

/// Why a transition changed nothing: the HTTP status of the refusal and
/// its message.
#[derive(Debug)]
pub(crate) struct TransitionError {
    pub status: axum::http::StatusCode,
    pub message: String,
    /// The structured part of the refusal body, when the refusal has one
    /// (`atomic_writes`: [`crate::coordination::atomicity::AtomicityRefusal::details`]).
    pub details: Option<serde_json::Value>,
    /// The downgrades that no confirmation covers (`encryption_downgrades`
    /// in the refusal body).
    pub downgrades: Vec<crate::config::EncryptionDowngrade>,
    /// The storage rows of the refusal (`storage_changes`, `storage_confirm_all`).
    pub storage: Option<Box<crate::config::StorageRefusal>>,
    /// More access for requests with no key that no confirmation covers (`open_access`).
    pub open_access: Option<Box<crate::config::OpenAccessChange>>,
}

impl TransitionError {
    /// A refusal that the state of another resource causes (409).
    pub(crate) fn conflict(message: impl Into<String>) -> Self {
        Self {
            status: axum::http::StatusCode::CONFLICT,
            message: message.into(),
            details: None,
            downgrades: Vec::new(),
            storage: None,
            open_access: None,
        }
    }
}

impl From<String> for TransitionError {
    /// A refused change (422).
    fn from(message: String) -> Self {
        Self {
            status: axum::http::StatusCode::UNPROCESSABLE_ENTITY,
            message,
            details: None,
            downgrades: Vec::new(),
            storage: None,
            open_access: None,
        }
    }
}

impl From<crate::coordination::atomicity::AtomicityRefusal> for TransitionError {
    /// Encryption on a backend without atomic writes (409: the backend's
    /// state refuses it, the request is well-formed).
    fn from(r: crate::coordination::atomicity::AtomicityRefusal) -> Self {
        Self {
            status: axum::http::StatusCode::CONFLICT,
            message: r.message(),
            details: Some(r.details()),
            downgrades: Vec::new(),
            storage: None,
            open_access: None,
        }
    }
}

impl std::fmt::Display for TransitionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// What a successful transition reports.
pub(crate) struct TransitionReport {
    pub warnings: Vec<String>,
    /// The conversions this transition opened (or reused): the caller
    /// queues their re-encrypt jobs after it releases the config write
    /// lock ([`super::conversion_start::enqueue`]), or removes the
    /// markers it wrote when it rolls the change back.
    pub conversions: Vec<super::conversion_start::ConversionStarted>,
    /// OIDC discovery of a provider set the reconcile published. Network
    /// I/O: the caller runs it after it drops the config write guard.
    pub discovery: Option<super::super::external_auth::ProviderDiscovery>,
}

/// Decision on whether two `Config` snapshots require the storage engine to
/// be rebuilt. An engine rebuild constructs the backend clients, warms the
/// reference cache, and is the most expensive side effect we can apply —
/// so this check enumerates the fields the engine actually reads and lets
/// the caller skip the work when nothing relevant changed.
///
/// Every `Config` field is classified below, with no `..`: a new field does
/// not compile until it is put in a class (docs/plan/config-model.md). The
/// engine snapshots its fields at construction (engine/construction.rs), so
/// an engine field missing from the first list is a silent no-op apply
/// (reported applied:true, the running engine keeps the old value).
pub(super) fn engine_affecting_fields_changed(
    old: &crate::config::Config,
    new: &crate::config::Config,
) -> bool {
    macro_rules! classify {
        (engine: [$($e:ident),* $(,)?], other: [$($o:ident),* $(,)?] $(,)?) => {{
            let crate::config::Config { $($e: _,)* $($o: _,)* } = old;
            false $(|| old.$e != new.$e)*
        }};
    }
    classify! {
        engine: [
            backends,
            default_backend,
            buckets,
            max_object_size,
            cache_size_mb,
            max_delta_ratio,
            metadata_cache_mb,
            max_passthrough_object_size,
            codec_concurrency,
            range_spool_ttl_secs,
        ],
        other: [
            defaults_version,
            // Restart class (`requires_restart_warnings`). The engine reads
            // config_sync_bucket too, but a change needs a restart anyway.
            listen_addr,
            blocking_threads,
            tls,
            config_sync_bucket,
            // Read per request or by their own subsystem.
            filtered_list_max_engine_pages,
            authentication,
            access_key_id,
            secret_access_key,
            bootstrap_password_hash,
            log_level,
            config_sync_object_key,
            public_url,
            replication,
            lifecycle,
            event_delivery,
            jobs,
            admission_blocks,
            iam_mode,
            iam_users,
            iam_groups,
            auth_providers,
            group_mapping_rules,
            // Runtime-only. `tuning` is fixed for the process (env-only).
            env_refs,
            env_shadow,
            tuning,
        ],
    }
}

/// Side effects of transitioning the runtime config from `**cfg` to `new_cfg`.
///
/// This is the **single source of truth** for what happens when the
/// config changes. It takes the config WRITE guard, so no caller can run
/// it without the lock, and it stores `new_cfg` into the guard as its last
/// step: a concurrent `state.config.read()` never sees the old config with
/// the new engine (or the reverse).
///
/// ## Contract: `Err` ⇒ no runtime state changed
///
/// The helper runs in two phases:
///
/// 1. **Pre-commit** — every fallible step, with no side effect: the
///    background-scope check, config-graph and capability/health gates, the
///    declarative-IAM validation and the engine BUILD (the new engine is
///    held, not stored).
/// 2. **Commit** — [`commit_iam`] first (the lockout re-check and the
///    declarative-IAM reconcile are its only fallible steps; the reconcile is
///    one SQLite transaction, so its `Err` changes nothing; then it publishes
///    the IAM state), then the infallible publishes: log filter,
///    bucket-derived snapshots, the engine store, and the config swap LAST.
///
/// A failure after the reconcile commits (the in-memory index rebuild) is a
/// warning, not an `Err`: the DB and the new config already agree.
pub(crate) async fn apply_config_transition(
    ctx: TransitionCtx<'_>,
    cfg: &mut RwLockWriteGuard<'_, Config>,
    new_cfg: Config,
) -> Result<TransitionReport, TransitionError> {
    let old_cfg: &Config = cfg;
    // ── Phase 1: pre-commit (fallible, no side effect) ───────────────────
    if let TransitionCtx::Background { .. } = ctx {
        let skipped = background_needs_skipped_steps(old_cfg, &new_cfg);
        if !skipped.is_empty() {
            return Err(format!(
                "a background config change cannot run: {} (change it through the admin API)",
                skipped.join(", ")
            )
            .into());
        }
    }
    transition_gates(&ctx, old_cfg, &new_cfg).await?;
    let admin = match &ctx {
        TransitionCtx::Admin {
            state,
            headers,
            restoring,
            iam_restored,
            ..
        } => Some((*state, *headers, *restoring, *iam_restored)),
        TransitionCtx::Background { .. } => None,
    };
    let new_engine = if engine_affecting_fields_changed(old_cfg, &new_cfg) {
        Some(crate::config_apply::build_engine(ctx.app(), &new_cfg).await?)
    } else {
        None
    };
    // A forward admin change that makes buckets with objects encrypt opens
    // their conversion windows now, with the config the new engine is
    // built with (docs/plan/encryption-conversion-marker.md section 4).
    // Its Err leaves no marker of its own behind.
    let (conversions, stopping) = match (&new_engine, admin) {
        (Some(engine), Some((_, headers, false, _))) => {
            start_conversions(ctx.app(), engine, old_cfg, &new_cfg, headers).await?
        }
        _ => (Vec::new(), Vec::new()),
    };

    // ── Phase 2: commit ──────────────────────────────────────────────────
    // The only fallible commit step; it runs before every publish below.
    let (mut warnings, discovery) = match admin {
        Some((state, headers, restoring, iam_restored)) => {
            match commit_iam(state, old_cfg, &new_cfg, headers, restoring, iam_restored).await {
                Ok(done) => done,
                Err(e) => {
                    if let Some(engine) = &new_engine {
                        super::conversion_start::compensate(engine, &conversions, headers).await;
                    }
                    return Err(e);
                }
            }
        }
        None => (Vec::new(), None),
    };
    // Nothing below returns Err.
    if let Some((state, _, _, _)) = admin.filter(|_| old_cfg.iam_mode != new_cfg.iam_mode) {
        record_iam_mode(state, new_cfg.iam_mode).await;
    }
    warnings.extend(
        conversions
            .iter()
            .filter_map(super::conversion_start::ConversionStarted::versioning_warning),
    );

    // Log-level hot reload. An invalid filter is a warning: the old filter
    // stays, the config change goes through.
    if let Some((state, _, _, _)) = admin.filter(|_| old_cfg.log_level != new_cfg.log_level) {
        match crate::audit::with_pinned_directives(&new_cfg.log_level).parse::<EnvFilter>() {
            Ok(new_filter) => {
                if let Err(e) = state.log_reload.reload(new_filter) {
                    warnings.push(format!("Failed to reload log filter: {}", e));
                } else {
                    tracing::info!("Log level changed to: {}", new_cfg.log_level);
                }
            }
            Err(e) => {
                warnings.push(format!("Invalid log filter '{}': {}", new_cfg.log_level, e));
            }
        }
    }

    // Bucket-derived snapshots — public prefix + admission chain.
    if let Some((state, _, _, _)) = admin.filter(|_| {
        old_cfg.buckets != new_cfg.buckets || old_cfg.admission_blocks != new_cfg.admission_blocks
    }) {
        super::rebuild_bucket_derived_snapshots(state, &new_cfg.buckets, &new_cfg.admission_blocks);
    }

    // IAM-mode flips are security-meaningful (the declarative "escape hatch"
    // is flip to gui → mutate → flip back): a warn-level line for SIEM.
    if old_cfg.iam_mode != new_cfg.iam_mode {
        tracing::warn!(
            target: "deltaglider_proxy::config",
            from = ?old_cfg.iam_mode,
            to = ?new_cfg.iam_mode,
            "[config] access.iam_mode changed: {:?} → {:?}. In declarative mode the admin-\
             API IAM mutation routes return 403; a flip to `gui` restores them. Review the \
             subsequent apply_config audit log entries to see what mutations followed.",
            old_cfg.iam_mode,
            new_cfg.iam_mode
        );
    }

    // Restart-required fields: applied in memory, live only after a restart.
    // `requires_restart_warnings` is the single source (the section dry-run
    // uses it too).
    warnings.extend(requires_restart_warnings(old_cfg, &new_cfg));
    // A bucket whose write encryption changes: existing objects keep their
    // form; the response names the re-encrypt job (issue #116). Not for a
    // bucket whose conversion this apply started: its job is queued.
    let converting: Vec<&str> = conversions.iter().map(|c| c.bucket.as_str()).collect();
    // A forward admin change names every storage row it made; no moved bucket is called readable.
    let storage_rows = match admin {
        Some((_, _, false, _)) => new_cfg.storage_changes(old_cfg),
        _ => Vec::new(),
    };
    let moved = crate::config::buckets_in_rows(&storage_rows);
    warnings.extend(new_cfg.bucket_encryption_notes(old_cfg, &converting, &moved));
    warnings.extend(storage_rows.iter().map(crate::config::StorageRow::message));
    // A listed old name that exists is read as before; the wrapper refuses every write to it.
    // The new engine lists too, so a backend that this apply adds is checked.
    let running = ctx.app().engine.load_full();
    let listed = listed_buckets(new_engine.as_ref().unwrap_or(&running), &new_cfg).await;
    warnings.extend(new_cfg.previous_locations_in_use(&listed));
    // One audit entry per subject whose write encryption changes (issue
    // #116 P3): here, so every write path (document, section, field,
    // backends, backup, migrate flip) emits it once. Key ids only.
    audit_encryption_changes(&ctx, &new_cfg.encryption_changes(old_cfg));

    // The read-only rule (N2) follows the new config BEFORE the new engine
    // serves, so no write is judged against the old plan with the new
    // backends; the atomicity watch probes a backend of an encrypted
    // bucket that has no verdict yet.
    ctx.app().backend_capabilities.set_encrypted_plan(&new_cfg);
    crate::config::tuning::install(&new_cfg.tuning);
    // The engine store and the config swap are the LAST steps: every check
    // above passed, and the write guard is held across both.
    let engine_rebuilt = new_engine.is_some();
    // The engine that encrypted the buckets that stop encrypting: its
    // keyring opens their markers.
    let old_engine = ctx.app().engine.load_full();
    if let Some(engine) = new_engine {
        let context = match &ctx {
            TransitionCtx::Admin { .. } => "Engine rebuilt on config transition",
            TransitionCtx::Background { context, .. } => context,
        };
        crate::config_apply::install_engine(ctx.app(), engine, context);
    }
    if let Some((_, headers, _, _)) = admin.filter(|_| !stopping.is_empty()) {
        warnings
            .extend(super::conversion_start::close_stopped(&old_engine, &stopping, headers).await);
    }
    // Multi-instance (issue #116 P3): publish this node's encryption of
    // every bucket that the change re-encrypted, and of every bucket that
    // the request confirmed as a downgrade (also with no config change: the
    // supported way to finish a downgrade that the nodes got by restart),
    // so the other instances refuse writes until they agree. The gate of
    // this node follows the new config before any request. A failed
    // publish is a warning: the change is live, the witness retries the
    // publish at each check, and until one succeeds this node refuses the
    // changed buckets. A ROLLBACK (a failed create, a failed persist)
    // publishes nothing: it puts back what the failed change published (a
    // rollback to plaintext would otherwise publish a downgrade that no
    // request confirmed).
    let confirmed_downgrades = match &ctx {
        TransitionCtx::Admin {
            headers,
            restoring: false,
            ..
        } => crate::config::confirmed_subjects(
            Some(headers),
            crate::config::CONFIRM_ENCRYPTION_DOWNGRADE_HEADER,
        ),
        _ => Vec::new(),
    };
    let rollback = match &ctx {
        TransitionCtx::Admin { restoring, .. } | TransitionCtx::Background { restoring, .. } => {
            *restoring
        }
    };
    if let Some(witness) = &ctx.app().encryption_witness {
        let published = if rollback {
            Some(witness.restore_last_publish(&new_cfg).await)
        } else if engine_rebuilt || !confirmed_downgrades.is_empty() {
            Some(
                witness
                    .publish_changes(old_cfg, &new_cfg, &confirmed_downgrades)
                    .await,
            )
        } else {
            None
        };
        if let Some(Err(e)) = published {
            warnings.push(format!(
                "the encryption witness in the sync bucket was not updated ({e}). The change \
                 is live; the witness tries again at each check (every \
                 DGP_ENCRYPTION_WITNESS_POLL_SECS), and until it succeeds this instance \
                 refuses writes to the buckets whose encryption the change moved away from \
                 the shared one"
            ));
        }
    }
    // Event delivery or replication may have started or stopped reading the
    // outbox: the append path skips its write while nothing reads it.
    if let Some(db) = ctx.app().jobs_db.as_ref() {
        crate::event_outbox::set_config_readers(db, &new_cfg);
    }
    // The dashboard and `build_info` read the backend type of the live config.
    ctx.app().metrics.publish_build_info(&new_cfg);
    **cfg = new_cfg;

    Ok(TransitionReport {
        warnings,
        discovery,
        conversions,
    })
}

/// The pre-commit conversion step of a forward admin transition: plan
/// with the new engine, refuse when a job is active on a planned bucket,
/// then open the windows. Also returns the buckets that stop encrypting
/// (their markers close after the commit).
async fn start_conversions(
    app: &AppState,
    engine: &crate::deltaglider::DynEngine,
    old_cfg: &Config,
    new_cfg: &Config,
    headers: &HeaderMap,
) -> Result<(Vec<super::conversion_start::ConversionStarted>, Vec<String>), TransitionError> {
    let planned = super::conversion_start::plan_all(engine, old_cfg, new_cfg, 1).await?;
    let buckets: Vec<&str> = planned.starting.iter().map(|p| p.bucket.as_str()).collect();
    super::conversion_start::refuse_active_jobs(app, &buckets, true).await?;
    let started =
        super::conversion_start::open(engine, new_cfg, &planned.starting, headers).await?;
    Ok((started, planned.stopping))
}

/// The audit entries of a transition's encryption changes.
fn audit_encryption_changes(ctx: &TransitionCtx<'_>, changes: &[crate::config::EncryptionChange]) {
    let none = HeaderMap::new();
    let (user, headers) = match ctx {
        TransitionCtx::Admin { headers, .. } => ("admin", *headers),
        TransitionCtx::Background { .. } => ("background", &none),
    };
    for c in changes {
        crate::audit::audit_log(
            c.kind.audit_action(),
            user,
            &c.audit_target(),
            headers,
            c.subject.bucket().unwrap_or(""),
            "",
        );
    }
}

/// The request header that confirms the removal of a bucket's legacy
/// key ids (comma-separated), after a legacy-key usage scan.
/// `config apply --confirm-key-removal` sends it.
pub(crate) const CONFIRM_KEY_REMOVAL_HEADER: &str = "x-dgp-confirm-key-removal";

/// What the request confirms, and the buckets that hold no object: the
/// inputs of [`static_transition_gates`].
#[derive(Debug, Default)]
pub(super) struct GateInputs {
    /// The key ids that the request confirms for removal.
    pub key_removals: Vec<String>,
    /// The confirmed downgrade subjects; `None` = not gated.
    pub downgrades: Option<Vec<String>>,
    /// The configured buckets (old ∪ new) that no backend lists.
    pub absent: Vec<String>,
    /// Who writes: the frozen set allows the migrate job its routes and a
    /// rollback its return to a mode.
    pub writer: crate::config::env_template::FrozenWriter,
    /// The storage-change gate; `None` = not judged.
    pub storage: Option<StorageGate>,
    /// The open-access gate; `None` = not judged.
    pub open_access: Option<OpenAccessGate>,
}

impl std::fmt::Debug for OpenAccessGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenAccessGate")
            .field("iam_restored", &self.iam_restored)
            .field("confirmed", &self.confirmed)
            .finish_non_exhaustive()
    }
}

/// The inputs of the open-access gate of one write.
pub(super) struct OpenAccessGate {
    /// The running IAM state, read at the gate.
    pub live: Arc<crate::iam::IamState>,
    pub iam_restored: bool,
    /// The tokens of the request's header.
    pub confirmed: Vec<String>,
}

impl OpenAccessGate {
    /// The gate of a forward admin write with the request's `headers`.
    pub(super) fn of(
        iam: &crate::iam::SharedIamState,
        iam_restored: bool,
        headers: Option<&HeaderMap>,
    ) -> Self {
        Self {
            live: iam.load_full(),
            iam_restored,
            confirmed: crate::config::confirmed_subjects(
                headers,
                crate::config::CONFIRM_OPEN_ACCESS_HEADER,
            ),
        }
    }
}

/// The inputs of the storage-change gate of one write.
#[derive(Debug)]
pub(super) struct StorageGate {
    /// The header; `Err` = a mixed header.
    pub confirm: Result<crate::config::StorageConfirm, String>,
    /// The tokens the endpoint confirms itself (never part of an `all@` header).
    pub own: Vec<String>,
    /// `config_version` of the old and the new config (the digest binds both).
    pub old_version: String,
    pub new_version: String,
}

impl StorageGate {
    /// The gate of a judged write with the request's `headers`.
    pub(super) fn of(
        old_cfg: &Config,
        new_cfg: &Config,
        headers: Option<&HeaderMap>,
        own: &[String],
    ) -> Self {
        use crate::config::{confirmed_subjects, StorageConfirm, CONFIRM_STORAGE_CHANGE_HEADER};
        Self {
            confirm: StorageConfirm::parse(confirmed_subjects(
                headers,
                CONFIRM_STORAGE_CHANGE_HEADER,
            )),
            own: own.to_vec(),
            old_version: super::version::config_version(old_cfg, None),
            new_version: super::version::config_version(new_cfg, None),
        }
    }
}

/// The judges of a forward admin write; a background change has none.
#[derive(Default)]
pub(super) struct Judges<'a> {
    pub storage: Option<&'a super::StorageJudge>,
    pub open_access: Option<OpenAccessGate>,
}

impl GateInputs {
    /// THE builder. `headers` = the request's (`None` for a background
    /// change). `forward` = a forward admin write: only it judges the
    /// downgrade gate (a rollback puts back a config
    /// that was live; a background change was confirmed when it started).
    pub(super) async fn gather(
        app: &AppState,
        old_cfg: &Config,
        new_cfg: &Config,
        headers: Option<&HeaderMap>,
        forward: bool,
        writer: crate::config::env_template::FrozenWriter,
        judges: Judges<'_>,
    ) -> Self {
        use crate::config::{confirmed_subjects, CONFIRM_ENCRYPTION_DOWNGRADE_HEADER};
        let judged = |header: &str| forward.then(|| confirmed_subjects(headers, header));
        let mut absent = absent_buckets(app, old_cfg).await;
        absent.extend(absent_buckets(app, new_cfg).await);
        Self {
            key_removals: confirmed_subjects(headers, CONFIRM_KEY_REMOVAL_HEADER),
            downgrades: judged(CONFIRM_ENCRYPTION_DOWNGRADE_HEADER),
            absent,
            writer,
            storage: judges
                .storage
                .filter(|_| forward)
                .map(|j| StorageGate::of(old_cfg, new_cfg, headers, j.own_tokens())),
            open_access: judges.open_access.filter(|_| forward),
        }
    }
}

/// The refusal of the static gates. The confirmable lists (downgrades,
/// storage rows) ride along only when every fatal error is one of their rows:
/// a client that confirms them must not hide the rest.
fn gate_refusal(
    fatal: Vec<String>,
    downgrades: Vec<crate::config::EncryptionDowngrade>,
    storage: Option<crate::config::StorageRefusal>,
    open_access: Option<crate::config::OpenAccessChange>,
) -> TransitionError {
    let unconfirmed_rows = storage.as_ref().map_or(0, |s| {
        s.storage_changes.iter().filter(|r| !r.confirmed).count()
    });
    let only_rows =
        fatal.len() == downgrades.len() + unconfirmed_rows + usize::from(open_access.is_some());
    TransitionError {
        downgrades: if only_rows { downgrades } else { Vec::new() },
        storage: storage.filter(|_| only_rows).map(Box::new),
        open_access: open_access.filter(|_| only_rows).map(Box::new),
        ..format!("config refused: {}", fatal.join("; ")).into()
    }
}

/// The storage-change gate: every row of `old → new`, with the ones `gate`
/// confirms marked. Pure. Returns the rows and their digest, `None` when no row.
pub(super) fn judge_storage(
    old_cfg: &Config,
    new_cfg: &Config,
    gate: &StorageGate,
    fatal: &mut Vec<String>,
) -> Option<crate::config::StorageRefusal> {
    let mut rows = new_cfg.storage_changes(old_cfg);
    if rows.is_empty() {
        return None;
    }
    let digest = crate::config::storage_digest(&gate.old_version, &gate.new_version, &rows);
    match &gate.confirm {
        Ok(confirm) => {
            for r in &mut rows {
                // An endpoint's own token covers only a plain pin of its bucket.
                r.confirmed = confirm.confirms(&r.token, &digest)
                    || (gate.own.contains(&r.token) && r.confirms_own_pin());
            }
        }
        Err(e) => fatal.push(e.clone()),
    }
    fatal.extend(rows.iter().filter(|r| !r.confirmed).map(|r| r.refusal()));
    Some(crate::config::StorageRefusal {
        storage_changes: rows,
        storage_confirm_all: format!("{}{digest}", crate::config::CONFIRM_ALL_PREFIX),
    })
}

/// The gates of [`transition_gates`] that need no I/O. The validate
/// endpoints run them too, so a validate answers what the apply would (the
/// backend probes and the declarative DB validation run on apply only).
pub(super) fn static_transition_gates(
    old_cfg: &crate::config::Config,
    new_cfg: &crate::config::Config,
    inputs: &GateInputs,
) -> Result<(), TransitionError> {
    let absent_buckets = &inputs.absent;
    // Every writer meets the frozen set here, the background ones too.
    super::write::frozen_check(old_cfg, new_cfg, inputs.writer)?;
    // FATAL config-graph errors (bucket → undefined backend, duplicate
    // backend names): un-runnable states that boot refuses too.
    let mut fatal = new_cfg.check_fatal();
    // A backend set to encrypt with no key refuses every write (issue
    // #116): refuse the apply that makes one, instead of the writes later.
    fatal.extend(new_cfg.newly_keyless_proxy_backends(old_cfg));
    // A bucket's active key never leaves the keyring in one step (issue
    // #116): its objects would become unreadable.
    fatal.extend(new_cfg.dropped_bucket_keys(old_cfg, &inputs.key_removals, absent_buckets));
    // The same for the legacy key of a backend.
    fatal.extend(new_cfg.dropped_backend_keys(old_cfg, &inputs.key_removals));
    // A bucket that would store plaintext where it encrypted needs an
    // explicit confirmation (issue #116 P3).
    let mut downgrades =
        new_cfg.unconfirmed_encryption_downgrades(old_cfg, inputs.downgrades.as_deref());
    // A downgrade of a subject that also moves is not called "keeps its encryption".
    crate::config::mark_served_elsewhere(&mut downgrades, &new_cfg.storage_changes(old_cfg));
    fatal.extend(downgrades.iter().map(|d| d.message()));
    // A change that may move where stored objects are served needs every row confirmed.
    let storage = inputs
        .storage
        .as_ref()
        .and_then(|gate| judge_storage(old_cfg, new_cfg, gate, &mut fatal));
    // A webhook URL that every delivery would refuse: refuse the apply that
    // adds it, instead of failing (and retrying) every event later.
    fatal.extend(
        new_cfg
            .event_delivery
            .newly_refused_webhook_urls(&old_cfg.event_delivery),
    );
    fatal.extend(
        new_cfg
            .event_delivery
            .destination_gate(&old_cfg.event_delivery),
    );
    // A change that gives requests with no key more access needs its token confirmed.
    let open_access = inputs.open_access.as_ref().and_then(|g| {
        let users = new_cfg.users_after(&g.live, g.iam_restored);
        new_cfg.open_access_change(old_cfg, &g.live, users, &g.confirmed)
    });
    fatal.extend(open_access.iter().map(|c| c.message()));
    if !fatal.is_empty() {
        return Err(gate_refusal(fatal, downgrades, storage, open_access));
    }
    // S8: the boot refuses a sync bucket without DGP_CONFIG_DB_KEY; an apply
    // must not set one up for the next restart either.
    crate::config_db::key::check_sync_bucket_change(
        old_cfg.config_sync_bucket.as_deref(),
        new_cfg.config_sync_bucket.as_deref(),
        crate::config::process_env(crate::config_db::key::CONFIG_DB_KEY_ENV).as_deref(),
    )
    .map_err(|e| format!("config refused: {e}").into())
}

/// The `(backend, real bucket)` pairs that the storage lists, when `cfg` has
/// a `previous_locations` entry to judge; none otherwise. A failed listing
/// gives none: it only drops a warning.
async fn listed_buckets(
    engine: &crate::deltaglider::DynEngine,
    cfg: &crate::config::Config,
) -> Vec<(Option<String>, String)> {
    if cfg.previous_location_entries().is_empty() {
        return Vec::new();
    }
    let Ok(listed) = engine.list_bucket_origins().await else {
        return Vec::new();
    };
    listed
        .into_iter()
        .filter(|b| b.unavailable.is_none())
        .map(|b| (b.backend_name, b.real_bucket.unwrap_or(b.name)))
        .collect()
}

/// The refusal of a write that adds a replication rule whose source or
/// destination bucket no backend lists, or that is not declared in the new
/// config. A failed listing refuses nothing: the answer is not known.
pub(super) async fn missing_replication_bucket(
    app: &AppState,
    old_cfg: &crate::config::Config,
    new_cfg: &crate::config::Config,
) -> Option<String> {
    use crate::config_sections::{new_replication_buckets, RuleSide};
    let sides = [
        (RuleSide::Source, "source"),
        (RuleSide::Destination, "destination"),
    ];
    let wanted: Vec<(&str, Vec<String>)> = sides
        .iter()
        .map(|(side, label)| {
            (
                *label,
                new_replication_buckets(&old_cfg.replication, &new_cfg.replication, *side),
            )
        })
        .filter(|(_, names)| !names.is_empty())
        .collect();
    if wanted.is_empty() {
        return None;
    }
    let listed = app.engine.load().list_buckets_complete().await.ok()?;
    let missing = |names: &[String]| -> Vec<String> {
        names
            .iter()
            .filter(|n| {
                !listed.iter().any(|b| b.eq_ignore_ascii_case(n))
                    && !new_cfg.buckets.keys().any(|b| b.eq_ignore_ascii_case(n))
            })
            .map(|n| format!("'{n}'"))
            .collect()
    };
    wanted.iter().find_map(|(label, names)| {
        let gone = missing(names);
        (!gone.is_empty()).then(|| {
            format!(
                "config refused: the {label} bucket {} of a replication rule does not exist. \
                 Create the bucket first",
                gone.join(", ")
            )
        })
    })
}

/// The configured buckets with their own encryption block that the storage
/// listing does not show: they hold no object (see
/// `Config::dropped_bucket_keys`). The listing is asked now, never a cached
/// roster: a bucket restored a moment ago is present. A backend that does not
/// answer fails the listing, which counts every bucket as present.
pub(super) async fn absent_buckets(app: &AppState, cfg: &crate::config::Config) -> Vec<String> {
    let with_block: Vec<&String> = cfg
        .buckets
        .iter()
        .filter(|(_, p)| p.encryption.is_some())
        .map(|(n, _)| n)
        .collect();
    if with_block.is_empty() {
        return Vec::new();
    }
    let Ok(listed) = app.engine.load().list_buckets_complete().await else {
        return Vec::new();
    };
    with_block
        .into_iter()
        .filter(|n| !listed.iter().any(|b| b.eq_ignore_ascii_case(n)))
        .cloned()
        .collect()
}

/// The pre-commit gates of [`apply_config_transition`] that need no plan
/// output: config-graph errors, the sync-bucket key rule, the backend
/// capability and health probes, and the declarative-IAM validation.
async fn transition_gates(
    ctx: &TransitionCtx<'_>,
    old_cfg: &crate::config::Config,
    new_cfg: &crate::config::Config,
) -> Result<(), TransitionError> {
    let app = ctx.app();
    // A background change (migrate) confirms nothing; the gates judge
    // forward admin writes only.
    use crate::config::env_template::FrozenWriter;
    let (headers, forward, writer, judges) = match ctx {
        TransitionCtx::Admin {
            state,
            headers,
            restoring,
            judge,
            iam_restored,
        } => (
            Some(*headers),
            !*restoring,
            if *restoring {
                FrozenWriter::PutBack
            } else {
                FrozenWriter::Request
            },
            Judges {
                storage: Some(*judge),
                open_access: Some(OpenAccessGate::of(
                    &state.iam_state,
                    *iam_restored,
                    Some(*headers),
                )),
            },
        ),
        TransitionCtx::Background { .. } => {
            (None, false, FrozenWriter::MigrateJob, Judges::default())
        }
    };
    let inputs = GateInputs::gather(app, old_cfg, new_cfg, headers, forward, writer, judges).await;
    static_transition_gates(old_cfg, new_cfg, &inputs)?;
    // A backend host that resolves only to refused addresses would fail
    // every request: refuse the apply that makes one.
    if forward {
        let unreachable = new_cfg.backend_resolution_errors(Some(old_cfg)).await;
        if !unreachable.is_empty() {
            return Err(format!("config refused: {}", unreachable.join("; ")).into());
        }
    }

    // A replication rule into a bucket that does not exist would fail at
    // every run: refuse the write that adds it.
    if forward {
        if let Some(refusal) = missing_replication_bucket(app, old_cfg, new_cfg).await {
            return Err(refusal.into());
        }
    }

    // Backend write-capability gate (guard B, hot-apply half): refuse routing
    // a client-writable bucket onto a non-CAS backend under multi-instance.
    crate::coordination::capability::hot_apply_capability_gate(new_cfg, &app.backend_capabilities)
        .await?;

    // Backend HEALTH gate: a backend whose DEFINITION changes must pass a
    // live connection probe ("Test connection" built into apply).
    crate::coordination::health::hot_apply_health_gate(new_cfg, &app.backend_health).await?;

    // Encryption needs atomic writes (N2): a forward change that turns
    // proxy encryption on, changes its key or moves an encrypted bucket
    // probes each backend concerned NOW (fresh) and refuses one without
    // them. A background change (migrate flip) was judged when it started.
    if forward {
        crate::coordination::atomicity::gate_encryption_change(
            old_cfg,
            new_cfg,
            &app.backend_capabilities,
        )
        .await?;
    }

    // Declarative-IAM validation (H8/H19): the same fallible checks as the
    // reconcile, write-free. A background change never needs it (refused
    // above when the IAM fields change).
    match ctx {
        TransitionCtx::Admin { state, .. } => {
            Ok(declarative_iam_precommit_gate(state, old_cfg, new_cfg).await?)
        }
        TransitionCtx::Background { .. } => Ok(()),
    }
}

/// See [`crate::config::Config::declarative_reconcile_needed`].
pub(super) fn declarative_reconcile_needed(
    old_cfg: &crate::config::Config,
    new_cfg: &crate::config::Config,
) -> bool {
    new_cfg.declarative_reconcile_needed(old_cfg)
}

/// The declarative IAM the new config would reconcile, if it needs one.
fn declarative_snapshot(
    old_cfg: &crate::config::Config,
    new_cfg: &crate::config::Config,
) -> Option<crate::iam::DeclarativeIam> {
    declarative_reconcile_needed(old_cfg, new_cfg).then(|| {
        crate::iam::snapshot_from_access(
            &new_cfg.iam_users,
            &new_cfg.iam_groups,
            &new_cfg.auth_providers,
            &new_cfg.group_mapping_rules,
            &[],
        )
    })
}

/// False when nothing IAM-side changes: no lock (a held write, such as the
/// rule delete, keeps the DB lock across its transition) and nothing to
/// refuse (the lockout rule compares two equal surfaces).
fn iam_side_changes(
    state: &AdminState,
    new_cfg: &crate::config::Config,
    yaml: Option<&crate::iam::DeclarativeIam>,
) -> bool {
    yaml.is_some() || state.iam_state.load().when_empty() != new_cfg.empty_iam_outcome()
}

/// THE lockout rule on two auth surfaces (no I/O): `Some(reason)` when the
/// change takes S3 from a credential to none. Nothing else decides a lockout.
pub(super) fn would_lock_out(
    old: crate::iam::AuthSurface<'_>,
    new: crate::iam::AuthSurface<'_>,
) -> Option<String> {
    crate::iam::check_lockout(old, new)
        .err()
        .map(|e| e.to_string())
}

/// Gather the two auth surfaces of a change (the IAM users now and after
/// the reconcile) and ask [`would_lock_out`]. `db` is the locked config DB.
fn config_lockout_refusal(
    state: &AdminState,
    db: Option<&crate::config_db::ConfigDb>,
    new_cfg: &crate::config::Config,
    yaml: Option<&crate::iam::DeclarativeIam>,
) -> Result<(), String> {
    let current = state.iam_state.load();
    let users_now = match db {
        Some(db) => db
            .load_users()
            .map_err(|e| format!("could not count the IAM users (no state changed): {e}"))?
            .len(),
        None => current.user_count(),
    };
    let users_after = match (yaml, db) {
        (Some(yaml), Some(db)) => crate::iam::preview_declarative_iam(db, yaml)
            .map_err(|e| format!("declarative IAM reconcile failed (no state changed): {e}"))?
            .users_after(users_now),
        _ => users_now,
    };
    let (before, after) = (current.when_empty(), new_cfg.empty_iam_outcome());
    let surface = |users, when_empty| crate::iam::AuthSurface { users, when_empty };
    match would_lock_out(surface(users_now, &before), surface(users_after, &after)) {
        Some(reason) => Err(reason),
        None => Ok(()),
    }
}

/// The dry run's lockout check: the same refusal as the apply's, read-only.
pub(super) async fn dry_run_lockout(
    state: &Arc<AdminState>,
    old_cfg: &crate::config::Config,
    new_cfg: &crate::config::Config,
) -> Result<(), TransitionError> {
    let yaml = declarative_snapshot(old_cfg, new_cfg);
    if !iam_side_changes(state, new_cfg, yaml.as_ref()) {
        return Ok(());
    }
    let db = match &state.config_db {
        Some(db) => Some(db.lock().await),
        None => None,
    };
    Ok(config_lockout_refusal(
        state,
        db.as_deref(),
        new_cfg,
        yaml.as_ref(),
    )?)
}

/// The IAM half of a transition, in ONE DB-locked section: (a) the A14
/// lockout re-check, (b) the declarative reconcile (one SQLite
/// transaction), (c) the publish of the new config's empty-IAM outcome. A
/// rebuild elsewhere (user delete, peer sync) takes the same lock, so
/// neither undoes the other. Fallible only before its first write.
/// Record a new IAM mode in the live config DB, so this node's uploads carry it,
/// and forget a mode conflict seen under the old mode.
async fn record_iam_mode(state: &Arc<AdminState>, mode: crate::config_sections::IamMode) {
    if let Some(db) = &state.config_db {
        if let Err(e) = db.lock().await.record_iam_mode(mode) {
            tracing::warn!("Could not record the IAM mode in the config DB: {e}");
        }
    }
    if let Some(sync) = &state.config_sync {
        sync.clear_iam_mode_conflict();
    }
}

async fn commit_iam(
    state: &Arc<AdminState>,
    old_cfg: &crate::config::Config,
    new_cfg: &crate::config::Config,
    headers: &HeaderMap,
    restoring: bool,
    iam_restored: bool,
) -> Result<
    (
        Vec<String>,
        Option<super::super::external_auth::ProviderDiscovery>,
    ),
    TransitionError,
> {
    let mut warnings = Vec::new();
    let yaml_snapshot = declarative_snapshot(old_cfg, new_cfg);
    if let Some(yaml) = &yaml_snapshot {
        // The empty-YAML gate and the DB-presence check ran in the pre-commit
        // gate; they repeat here because the DB lock was released in between.
        if matches!(old_cfg.iam_mode, crate::config_sections::IamMode::Gui)
            && yaml.declares_no_users_or_groups()
        {
            return Err(EMPTY_DECLARATIVE_FLIP.to_string().into());
        }
        if state.config_db.is_none() {
            return Err(NO_CONFIG_DB_FOR_DECLARATIVE.to_string().into());
        }
    }
    let outcome = new_cfg.empty_iam_outcome();
    if !iam_side_changes(state, new_cfg, yaml_snapshot.as_ref()) {
        return Ok((warnings, None));
    }
    let db = match &state.config_db {
        Some(db) => Some(db.lock().await),
        None => None,
    };

    // (a) A14: the change may not take S3 from a credential to none. The
    // open-access judge runs again here: a user write between the gate and
    // this lock may change the level.
    if !restoring {
        config_lockout_refusal(state, db.as_deref(), new_cfg, yaml_snapshot.as_ref())?;
        let live = state.iam_state.load_full();
        let confirmed = crate::config::confirmed_subjects(
            Some(headers),
            crate::config::CONFIRM_OPEN_ACCESS_HEADER,
        );
        let users = new_cfg.users_after(&live, iam_restored);
        if let Some(change) = new_cfg.open_access_change(old_cfg, &live, users, &confirmed) {
            // The same confirmable body as the gate: the client ticks and sends again.
            return Err(gate_refusal(
                vec![change.message()],
                Vec::new(),
                None,
                Some(change),
            ));
        }
    }

    // (b) The declarative reconcile: the only fallible write.
    let mut stats = None;
    if let (Some(yaml), Some(db)) = (&yaml_snapshot, &db) {
        let replace = WriteActor::unattended(Unattended::Replace);
        stats = Some(
            db.iam_write(&replace, |tx| {
                crate::iam::reconcile_declarative_iam(
                    tx,
                    yaml,
                    crate::config_sections::IamMode::Declarative,
                )
                .map_err(ConfigDbError::Other)
            })
            .map_err(|e| format!("declarative IAM reconcile failed (no state changed): {e}"))?,
        );
        // The DB is committed from here: a failed in-memory rebuild is a
        // warning, never an `Err` (the caller would keep the old config over
        // the new DB). The `_declarative` variant skips the legacy-admin
        // auto-migration: YAML is authoritative.
        if let Err(e) = super::super::users::rebuild_iam_index_declarative(
            db,
            &state.iam_state,
            outcome.clone(),
        ) {
            warnings.push(format!(
                "declarative IAM reconciled, but the in-memory IAM index could not be rebuilt \
                 ({:?}): the previous index serves until the next IAM change or restart",
                e.status_code()
            ));
        }
    }

    // (c) What S3 does with no IAM user, from the NEW config (judged on the
    // state after the reconcile). Users stay; only the outcome changes.
    let current = state.iam_state.load();
    if let Some(next) = current.with_when_empty(outcome.clone()) {
        let users_exist = current.has_iam_users();
        state.iam_state.store(Arc::new(next));
        crate::iam::bump_iam_version();
        if users_exist && old_cfg.bootstrap_pair() != new_cfg.bootstrap_pair() {
            warnings.push(
                "IAM mode is active: the bootstrap SigV4 pair is only the fallback for an \
                 empty IAM database. IAM users (including 'legacy-admin', which carries the \
                 old pair) are unchanged; manage them in the Users panel."
                    .to_string(),
            );
        }
        if !users_exist {
            tracing::info!("S3 authentication now: {}", outcome.describe());
        }
    }
    // The live provider set follows the reconcile under the same DB lock:
    // a provider disabled in YAML stops before the lock is released. Its
    // discovery (network I/O) goes back to the caller, which runs it after
    // it drops the config write guard (under the guard, every
    // LIST and config read waited for it).
    let mut discovery = None;
    if let (Some(stats), Some(db)) = (&stats, &db) {
        if stats.providers_changed() {
            match super::super::external_auth::publish_provider_set(state, db) {
                Ok(d) => discovery = d,
                Err(e) => {
                    // No rebuild sees the saved rows: end the sessions of each changed one.
                    for name in stats
                        .providers_updated
                        .iter()
                        .chain(&stats.providers_deleted)
                    {
                        state.sessions.revoke_external_provider(name);
                    }
                    warnings.push(format!(
                        "declarative IAM reconciled, but the live OAuth providers could not be \
                     rebuilt ({:?}): the previous providers serve until the next provider \
                     change or restart",
                        e.status_code()
                    ));
                }
            }
        }
    }
    drop(db);

    let Some(stats) = stats else {
        return Ok((warnings, discovery));
    };

    // Sync + stats warning only when the reconcile changed state: GitOps
    // re-applies stay silent and cause no peer churn.
    if !stats.is_noop() {
        super::super::trigger_config_sync(state);
    }
    for (action, names) in stats.audit_entries() {
        for name in names {
            super::super::audit_log(action, "declarative", name, headers);
        }
    }
    if stats.mapping_rules_replaced > 0 {
        super::super::audit_log(
            "iam_reconcile_mapping_rules_replaced",
            "declarative",
            &format!("{} rules", stats.mapping_rules_replaced),
            headers,
        );
    }
    tracing::info!(
        target: "deltaglider_proxy::config",
        "[declarative-iam] reconciled: {}",
        stats.summary_line()
    );
    if !stats.is_noop() {
        warnings.push(format!(
            "declarative IAM reconciled: {} users total, {} groups total, \
             {} providers total — {}",
            stats.users_total,
            stats.groups_total,
            stats.providers_total,
            stats.summary_line(),
        ));
    }
    Ok((warnings, discovery))
}

const EMPTY_DECLARATIVE_FLIP: &str =
    "Refusing to flip to iam_mode: declarative with no iam_users or iam_groups \
     in YAML — this would wipe the existing users/groups in the encrypted config DB. \
     Add access.iam_users / access.iam_groups to the YAML first, or keep \
     iam_mode: gui to preserve the DB as source of truth.";

const NO_CONFIG_DB_FOR_DECLARATIVE: &str =
    "iam_mode: declarative requires an encrypted config DB; \
     this instance has none initialised (check DGP_BOOTSTRAP_PASSWORD_HASH \
     and that the DB was successfully opened at startup).";

/// Pre-commit gate for the declarative-IAM reconcile (H8/H19). Runs the SAME
/// fallible checks as [`reconcile_declarative_iam`] — empty-YAML gate,
/// config-DB presence, and `diff_iam` validation — WITHOUT writing anything.
/// Both use [`declarative_reconcile_needed`], so they cannot disagree.
async fn declarative_iam_precommit_gate(
    state: &Arc<AdminState>,
    old_cfg: &crate::config::Config,
    new_cfg: &crate::config::Config,
) -> Result<(), String> {
    if !declarative_reconcile_needed(old_cfg, new_cfg) {
        return Ok(());
    }
    let yaml_snapshot = crate::iam::snapshot_from_access(
        &new_cfg.iam_users,
        &new_cfg.iam_groups,
        &new_cfg.auth_providers,
        &new_cfg.group_mapping_rules,
        &[],
    );
    if matches!(old_cfg.iam_mode, crate::config_sections::IamMode::Gui)
        && yaml_snapshot.declares_no_users_or_groups()
    {
        return Err(EMPTY_DECLARATIVE_FLIP.to_string());
    }
    let Some(db_arc) = state.config_db.as_ref() else {
        return Err(NO_CONFIG_DB_FOR_DECLARATIVE.to_string());
    };
    let db = db_arc.lock().await;
    crate::iam::validate_declarative_iam(&db, &yaml_snapshot)
        .map_err(|e| format!("declarative IAM reconcile failed (no state changed): {e}"))
}

/// One warning per restart-required field of `new` that the RUNNING process does not run with yet
/// (`StartupBinding`, not the live config: a pending change is saved but not bound).
///
/// Single source of truth for the restart-required fieldset (the GUI chips
/// follow it, see `restart_chip_parity_tests`): [`apply_config_transition`] uses this to
/// emit warnings + set its `requires_restart` flag, and the write pipeline's
/// dry run uses the same predicate. `old` is the live config; it stands in for the
/// running binding only where `main` bound none (a unit test).
pub(super) fn requires_restart_warnings(
    old: &crate::config::Config,
    new: &crate::config::Config,
) -> Vec<String> {
    crate::config::StartupBinding::running(old).warnings(new)
}

/// The GUI's "Restart required" chips and [`RESTART_ONLY_YAML_PATHS`] name the
/// same fields: a chip on a hot field tells the operator to restart for
/// nothing, a missing chip hides a change that has no effect yet.
#[cfg(test)]
mod restart_chip_parity_tests {
    use super::requires_restart_warnings;
    use crate::config::{Config, TlsConfig};

    /// The YAML paths that the proxy reads only at startup. Everything else
    /// is hot: engine-affecting fields rebuild the engine, which also
    /// re-sizes the reference cache and the codec permits.
    const RESTART_ONLY_YAML_PATHS: &[&str] = &[
        "advanced.listen_addr",
        "advanced.tls",
        "advanced.blocking_threads",
        "advanced.config_sync_bucket",
    ];

    /// The list is the one `requires_restart_warnings` checks: a change of
    /// each field warns.
    #[test]
    fn the_list_is_what_requires_restart_warnings_checks() {
        let base = Config::default();
        type Change = (&'static str, fn(&mut Config));
        let changes: [Change; 4] = [
            ("advanced.listen_addr", |c| {
                c.listen_addr = "127.0.0.1:1".parse().unwrap()
            }),
            ("advanced.tls", |c| {
                c.tls = Some(TlsConfig {
                    enabled: true,
                    cert_path: None,
                    key_path: None,
                })
            }),
            ("advanced.blocking_threads", |c| {
                c.blocking_threads = Some(3)
            }),
            ("advanced.config_sync_bucket", |c| {
                c.config_sync_bucket = Some("s".into())
            }),
        ];
        assert_eq!(changes.map(|(p, _)| p), RESTART_ONLY_YAML_PATHS);
        for (path, change) in changes {
            let mut c = base.clone();
            change(&mut c);
            assert_eq!(requires_restart_warnings(&base, &c).len(), 1, "{path}");
        }
    }

    fn is_restart_only(path: &str) -> bool {
        RESTART_ONLY_YAML_PATHS
            .iter()
            .any(|p| path == *p || path.starts_with(&format!("{p}.")))
    }

    #[test]
    fn gui_restart_chips_match_the_server_list() {
        let src = include_str!("../../../../demo/s3-browser/ui/src/components/advancedPanels.tsx");
        // Each FormField: its label (with or without a chip) precedes its yamlPath.
        let mut chipped = Vec::new();
        let mut plain = Vec::new();
        for field in src.split("<FormField").skip(1) {
            let Some(i) = field.find("yamlPath=\"") else {
                continue;
            };
            let rest = &field[i + 10..];
            let path = &rest[..rest.find('"').unwrap()];
            if field[..i].contains("<RestartChip") {
                chipped.push(path.to_string());
            } else {
                plain.push(path.to_string());
            }
        }
        assert!(!chipped.is_empty(), "the parser found no chip");
        for p in &chipped {
            assert!(
                is_restart_only(p),
                "{p} has a Restart required chip but applies live"
            );
        }
        for p in &plain {
            assert!(!is_restart_only(p), "{p} needs a restart but has no chip");
        }
        for p in RESTART_ONLY_YAML_PATHS {
            assert!(
                chipped
                    .iter()
                    .any(|c| is_restart_only(c) && c.starts_with(p)),
                "{p} has no chip in the GUI"
            );
        }
    }
}

/// `apply_config_transition` returns `Err` only before its
/// first runtime publish, and the engine store and config swap are its last
/// steps.
#[cfg(test)]
mod transition_order_tests {
    use super::background_needs_skipped_steps;
    use crate::config::Config;

    /// A background change may reroute buckets (the migrate stage/flip) but
    /// never touch what only the admin side can publish.
    #[test]
    fn background_scope_names_each_skipped_step() {
        let old = Config::default();
        let mut routed = old.clone();
        routed.buckets.insert(
            "b".into(),
            crate::bucket_policy::BucketPolicyConfig {
                backend: Some("other".into()),
                ..Default::default()
            },
        );
        assert!(background_needs_skipped_steps(&old, &routed).is_empty());

        let mut public = routed.clone();
        public.buckets.get_mut("b").unwrap().public_prefixes = vec!["pub/".into()];
        assert_eq!(
            background_needs_skipped_steps(&old, &public),
            ["public-prefix snapshot and admission chain rebuild"]
        );
        let mut all = public.clone();
        all.log_level = "warn".into();
        all.access_key_id = Some("K".into());
        all.iam_mode = crate::config_sections::IamMode::Declarative;
        assert_eq!(background_needs_skipped_steps(&old, &all).len(), 4);
        let mut open = old.clone();
        open.authentication = Some("none".into());
        assert_eq!(
            background_needs_skipped_steps(&old, &open),
            ["SigV4 / IAM state publish"],
            "`authentication` decides the empty-IAM outcome"
        );
    }

    /// The body of `apply_config_transition` (comments stripped).
    fn transition_body() -> String {
        fn_body(concat!("pub(crate) async fn ", "apply_config_transition("))
    }

    /// The body of the fn whose signature starts with `head`.
    fn fn_body(head: &str) -> String {
        let src = include_str!("transition.rs");
        let start = src.find(head).unwrap();
        let end = start + src[start..].find("\n}\n").unwrap();
        src[start..end]
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Finding 5: the write rule's plan follows the new config BEFORE the
    /// new engine (its backends) serves, so no write is judged against the
    /// old plan with the new backends.
    #[test]
    fn the_encrypted_plan_is_installed_before_the_engine() {
        let body = transition_body();
        let plan = body
            .find("set_encrypted_plan(")
            .expect("set_encrypted_plan");
        let engine = body.find("install_engine(").expect("install_engine");
        assert!(
            plan < engine,
            "set_encrypted_plan runs after install_engine"
        );
    }

    #[test]
    fn no_err_after_the_first_publish_and_the_engine_store_is_last() {
        let body = transition_body();
        let publishes = [
            ".store(",
            "log_reload.reload(",
            "rebuild_bucket_derived_snapshots(",
            "install_engine(",
            "**cfg = new_cfg;",
        ];
        let first_publish = publishes
            .iter()
            .filter_map(|p| body.find(p))
            .min()
            .expect("publishes found");
        let tail = &body[first_publish..];
        assert!(
            !tail.contains(")?") && !tail.contains("return Err"),
            "a fallible step follows a publish in apply_config_transition:\n{tail}"
        );
        // Every fallible step (gates, engine build, the IAM commit) sits
        // before the first publish.
        for step in ["transition_gates(", "build_engine(", "commit_iam("] {
            let at = body.find(step).unwrap_or_else(|| panic!("{step} missing"));
            assert!(at < first_publish, "{step} runs after a publish");
        }
        let engine_store = body.find("install_engine(").unwrap();
        let swap = body.find("**cfg = new_cfg;").unwrap();
        assert!(
            engine_store < swap,
            "the config swap follows the engine store"
        );
        for p in publishes {
            if let Some(at) = body.rfind(p) {
                assert!(at <= swap, "{p} runs after the config swap");
            }
        }
    }

    /// The transition runs under the config write guard, so it
    /// makes no network request. OIDC discovery goes back to the caller in
    /// `TransitionReport::discovery`.
    #[test]
    fn the_transition_runs_no_oidc_discovery() {
        crate::source_scan::subject::require_defined(
            "the_transition_runs_no_oidc_discovery",
            &[
                "spawn_discovery",
                "discover_providers",
                "rebuild_external_auth",
                "publish_provider_set",
            ],
        );
        let src = include_str!("transition.rs");
        let prod = crate::source_scan::prod_head(src);
        for call in [
            "spawn_discovery(",
            "discover_providers(",
            "rebuild_external_auth(",
            ".run().await",
        ] {
            assert!(!prod.contains(call), "transition.rs calls {call}");
        }
        assert!(prod.contains("publish_provider_set("));
    }

    /// `commit_iam` is fallible only before its first write: after the
    /// reconcile committed, nothing returns `Err`.
    #[test]
    fn commit_iam_fails_only_before_its_first_write() {
        crate::source_scan::subject::require_defined(
            "commit_iam_fails_only_before_its_first_write",
            &[
                "commit_iam",
                "config_lockout_refusal",
                "reconcile_declarative_iam",
                "rebuild_iam_index_declarative",
            ],
        );
        let body = fn_body(concat!("async fn ", "commit_iam("));
        let lockout = body
            .find("config_lockout_refusal(")
            .expect("the lockout re-check");
        let reconcile = body
            .find("reconcile_declarative_iam(")
            .expect("the reconcile");
        let publish = body.find(".store(").expect("the IAM publish");
        assert!(lockout < reconcile && reconcile < publish);
        let after_write = &body[body.find("rebuild_iam_index_declarative").unwrap()..];
        assert!(
            !after_write.contains(")?") && !after_write.contains("return Err"),
            "commit_iam can fail after the reconcile committed:\n{after_write}"
        );
    }
}

#[cfg(test)]
mod gate_refusal_tests {
    use super::gate_refusal;
    use crate::config::{DowngradeKind, EncryptionDowngrade};

    fn downgrade() -> EncryptionDowngrade {
        EncryptionDowngrade {
            subject: "releases".into(),
            token: "releases".into(),
            served_elsewhere: false,
            kind: DowngradeKind::Bucket,
            name: Some("releases".into()),
            before: "aes256-gcm-proxy".into(),
        }
    }

    /// A client that confirms the downgrades must not hide another refusal.
    #[test]
    fn the_list_rides_only_when_downgrades_are_the_sole_refusal() {
        let sole = gate_refusal(vec![downgrade().message()], vec![downgrade()], None, None);
        assert_eq!(sole.downgrades.len(), 1);
        let mixed = gate_refusal(
            vec![downgrade().message(), "backend 'x' has no key".into()],
            vec![downgrade()],
            None,
            None,
        );
        assert!(mixed.downgrades.is_empty());
        assert!(mixed.message.contains("backend 'x' has no key"));
    }
}

#[cfg(test)]
mod keyless_proxy_gate_tests {
    use super::{static_transition_gates, GateInputs};
    use crate::config::{BackendEncryptionConfig, Config};

    /// A forward admin write with `absent` buckets and no confirmation.
    fn inputs(absent: &[&str]) -> GateInputs {
        GateInputs {
            key_removals: Vec::new(),
            downgrades: Some(Vec::new()),
            absent: absent.iter().map(|s| s.to_string()).collect(),
            writer: crate::config::env_template::FrozenWriter::Request,
            storage: None,
            open_access: None,
        }
    }

    /// The bootstrap pair removed while open access is set: every bucket opens without a key.
    #[test]
    fn a_change_that_opens_access_is_refused_until_its_token_is_confirmed() {
        let pair = crate::iam::AuthConfig {
            access_key_id: "AKBOOTSTRAPKEY01".into(),
            secret_access_key: "bootstrap-secret-0123456789".into(),
        };
        let mut old = Config {
            authentication: Some("none".into()),
            ..Config::default()
        };
        old.access_key_id = Some(pair.access_key_id.clone());
        old.secret_access_key = Some(pair.secret_access_key.clone());
        let mut new = old.clone();
        new.access_key_id = None;
        new.secret_access_key = None;
        let gated = |confirmed: &[&str]| GateInputs {
            open_access: Some(super::OpenAccessGate {
                live: std::sync::Arc::new(crate::iam::IamState::Legacy(pair.clone())),
                iam_restored: false,
                confirmed: confirmed.iter().map(|s| s.to_string()).collect(),
            }),
            ..inputs(&[])
        };
        let e = static_transition_gates(&old, &new, &gated(&[])).expect_err("asks");
        assert_eq!(e.status, axum::http::StatusCode::UNPROCESSABLE_ENTITY);
        let change = e.open_access.expect("the change rides in the refusal");
        assert_eq!(
            (change.token.as_str(), change.before, change.after),
            ("open", "closed", "open")
        );
        assert!(
            e.message
                .contains(crate::config::CONFIRM_OPEN_ACCESS_HEADER),
            "{}",
            e.message
        );
        static_transition_gates(&old, &new, &gated(&["open-without-users"]))
            .expect_err("another token");
        static_transition_gates(&old, &new, &gated(&["open"])).expect("the token confirms it");
        // Not judged (a rollback, a background change): no refusal.
        static_transition_gates(&old, &new, &inputs(&[])).expect("not judged");
    }

    /// `db-archive` on `local-disk` lists `old-aaa`.
    fn restored() -> Config {
        let key = "ab".repeat(32);
        Config::from_yaml_str(&format!(
            "storage:\n  backends:\n    - name: local-disk\n      type: filesystem\n      path: /tmp/dgp-gate-previous\n  buckets:\n    db-archive:\n      backend: local-disk\n      encryption: {{ mode: aes256-gcm-proxy, key: \"{key}\", key_id: db-2026, previous_locations: [old-aaa] }}\n"
        ))
        .unwrap()
    }

    #[test]
    fn a_listed_old_name_that_exists_as_a_bucket_warns_and_never_refuses() {
        let cfg = restored();
        // The gates do not read the storage: the old bucket may exist, and every other apply passes.
        static_transition_gates(&cfg, &cfg, &inputs(&[])).unwrap();
        let at = |backend: Option<&str>, name: &str| {
            cfg.previous_locations_in_use(&[(backend.map(str::to_string), name.to_string())])
        };
        let warned = at(Some("local-disk"), "old-aaa");
        assert_eq!(warned.len(), 1, "{warned:?}");
        assert!(
            warned[0].contains("old-aaa")
                && warned[0].contains("exists on backend 'local-disk'")
                && warned[0].contains("refuses every write")
                && !warned[0].to_lowercase().contains("delete"),
            "{warned:?}"
        );
        // A listing with no backend name judges by the name.
        assert_eq!(at(None, "old-aaa").len(), 1);
        // Another bucket, or the same name on another backend, is no warning.
        assert!(at(Some("local-disk"), "other").is_empty());
        assert!(at(Some("aws-dr"), "old-aaa").is_empty());
        assert!(cfg.previous_locations_in_use(&[]).is_empty());
    }

    #[test]
    fn a_listed_old_name_on_another_keyed_backend_warns_and_names_that_backend() {
        let key = "ab".repeat(32);
        let cfg = Config::from_yaml_str(&format!(
            "storage:\n  backends:\n    - name: local-disk\n      type: filesystem\n      path: /tmp/dgp-gate-a\n    - name: keyed-disk\n      type: filesystem\n      path: /tmp/dgp-gate-b\n      encryption: {{ mode: aes256-gcm-proxy, key: \"{key}\" }}\n    - name: plain-disk\n      type: filesystem\n      path: /tmp/dgp-gate-c\n  buckets:\n    db-archive:\n      backend: local-disk\n      encryption: {{ mode: aes256-gcm-proxy, key: \"{key}\", key_id: db-2026, previous_locations: [old-aaa] }}\n"
        ))
        .unwrap();
        let at = |backend: &str| {
            cfg.previous_locations_in_use(&[(Some(backend.to_string()), "old-aaa".to_string())])
        };
        let warned = at("keyed-disk");
        assert_eq!(warned.len(), 1, "{warned:?}");
        assert!(
            warned[0].contains("exists on backend 'keyed-disk'")
                && warned[0].contains("db-archive"),
            "{warned:?}"
        );
        // The holder's own backend still warns, and a backend with no proxy key does not.
        assert!(at("local-disk")[0].contains("exists on backend 'local-disk'"));
        assert!(at("plain-disk").is_empty());
    }

    #[tokio::test]
    async fn the_engine_that_an_apply_builds_is_the_one_that_lists_the_old_name() {
        let key = "ab".repeat(32);
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::create_dir_all(a.join("db-archive")).unwrap();
        std::fs::create_dir_all(b.join("old-aaa")).unwrap();
        let cfg = Config::from_yaml_str(&format!(
            "storage:\n  backends:\n    - name: local-disk\n      type: filesystem\n      path: {}\n    - name: keyed-disk\n      type: filesystem\n      path: {}\n      encryption: {{ mode: aes256-gcm-proxy, key: \"{key}\" }}\n  buckets:\n    db-archive:\n      backend: local-disk\n      encryption: {{ mode: aes256-gcm-proxy, key: \"{key}\", key_id: db-2026, previous_locations: [old-aaa] }}\n",
            a.display(),
            b.display()
        ))
        .unwrap();
        let engine = crate::deltaglider::DynEngine::new(&cfg, None)
            .await
            .unwrap();
        let listed = super::listed_buckets(&engine, &cfg).await;
        let warned = cfg.previous_locations_in_use(&listed);
        assert_eq!(warned.len(), 1, "{listed:?} {warned:?}");
        assert!(
            warned[0].contains("exists on backend 'keyed-disk'"),
            "{warned:?}"
        );
    }

    fn proxy(key: Option<&str>) -> BackendEncryptionConfig {
        BackendEncryptionConfig::Aes256GcmProxy {
            previous_locations: Vec::new(),
            opaque_etag: false,
            key: key.map(str::to_string),
            key_id: None,
            legacy_key: None,
            legacy_key_id: None,
        }
    }

    /// Issue #116 P0.1: an apply that leaves a backend in proxy mode with
    /// no key is refused (its writes would all fail); a keyed one passes,
    /// and a backend that was keyless before does not block other edits.
    #[test]
    fn an_apply_that_makes_a_keyless_proxy_backend_is_refused() {
        let old = Config::default();
        let mut keyless = old.clone();
        *keyless.default_encryption_mut() = proxy(None);
        let err = static_transition_gates(&old, &keyless, &inputs(&[]))
            .expect_err("a keyless proxy backend must be refused");
        assert!(
            err.message.contains("backend 'default'") && err.message.contains("DGP_ENCRYPTION_KEY"),
            "the refusal names the backend and the env var: {err}"
        );

        let mut keyed = old.clone();
        *keyed.default_encryption_mut() = proxy(Some(&"ab".repeat(32)));
        static_transition_gates(&old, &keyed, &inputs(&[])).expect("a keyed proxy backend applies");

        let mut unrelated = keyless.clone();
        unrelated.log_level = "warn".into();
        static_transition_gates(&keyless, &unrelated, &inputs(&[]))
            .expect("a backend that was keyless before does not block another edit");
    }

    /// The documented shape keeps working: the YAML names the mode, the
    /// `DGP_BACKEND_<NAME>_ENCRYPTION_KEY` env var supplies the key.
    #[test]
    fn a_key_from_the_env_var_is_not_keyless() {
        let yaml = "storage:\n  backends:\n  - name: hetzner-fsn1\n    type: filesystem\n    \
                    path: /tmp/x\n    encryption:\n      mode: aes256-gcm-proxy\n";
        let mut cfg = Config::from_yaml_str(yaml).unwrap();
        assert_eq!(cfg.keyless_proxy_backends(), ["hetzner-fsn1"]);
        let key = "cd".repeat(32);
        cfg.apply_env_overrides_at_load(&|n: &str| {
            (n == "DGP_BACKEND_HETZNER_FSN1_ENCRYPTION_KEY").then(|| key.clone())
        });
        assert!(cfg.keyless_proxy_backends().is_empty());
    }
}

#[cfg(test)]
mod would_lock_out_tests {
    use super::would_lock_out;
    use crate::iam::{AuthConfig, AuthSurface, EmptyIamOutcome};

    fn pair() -> EmptyIamOutcome {
        EmptyIamOutcome::Legacy(AuthConfig {
            access_key_id: "AK".into(),
            secret_access_key: "SK".into(),
        })
    }

    /// Written-out table: refused only from a credential to none.
    #[test]
    fn truth_table() {
        let legacy = pair();
        let off = EmptyIamOutcome::Disabled;
        let deny = EmptyIamOutcome::DenyAll;
        // (users before, outcome before, users after, outcome after, refused)
        let rows: [(usize, &EmptyIamOutcome, usize, &EmptyIamOutcome, bool); 12] = [
            (1, &legacy, 0, &deny, true),
            (1, &off, 0, &deny, true),
            (1, &deny, 0, &deny, true),
            (0, &legacy, 0, &deny, true),
            (0, &off, 0, &deny, true),
            (0, &deny, 0, &deny, false),
            (1, &legacy, 1, &deny, false),
            (1, &legacy, 0, &legacy, false),
            (1, &legacy, 0, &off, false),
            (0, &legacy, 1, &legacy, false),
            (0, &deny, 1, &deny, false),
            (0, &deny, 0, &off, false),
        ];
        for (bu, bo, au, ao, refused) in rows {
            let before = AuthSurface {
                users: bu,
                when_empty: bo,
            };
            let after = AuthSurface {
                users: au,
                when_empty: ao,
            };
            assert_eq!(
                would_lock_out(before, after).is_some(),
                refused,
                "{bu} {bo:?} -> {au} {ao:?}"
            );
        }
        let from = AuthSurface {
            users: 0,
            when_empty: &off,
        };
        let to = AuthSurface {
            users: 0,
            when_empty: &deny,
        };
        assert!(would_lock_out(from, to)
            .unwrap()
            .contains("without authentication"));
        // A peer sync can leave deny-all; staying there is no change.
        assert!(would_lock_out(to, to).is_none());
    }
}

#[cfg(test)]
mod storage_gate_tests {
    use super::{gate_refusal, judge_storage, StorageGate};
    use crate::config::{Config, StorageConfirm};

    fn two(route: &str) -> Config {
        Config::from_yaml_str(&format!(
            "storage:\n  default_backend: a\n  backends:\n    - {{ name: a, type: filesystem, path: /srv/a }}\n    - {{ name: b, type: filesystem, path: /srv/b }}\n  buckets:\n    releases: {{ backend: {route} }}\n"
        ))
        .unwrap()
    }

    fn gate(confirm: Result<StorageConfirm, String>, own: &[&str]) -> StorageGate {
        StorageGate {
            confirm,
            own: own.iter().map(|s| s.to_string()).collect(),
            old_version: "v-old".into(),
            new_version: "v-new".into(),
        }
    }

    #[test]
    fn an_unconfirmed_row_refuses_and_all_with_its_digest_confirms() {
        let (old, new) = (two("a"), two("b"));
        let mut fatal = Vec::new();
        let none = gate(Ok(StorageConfirm::Tokens(Vec::new())), &[]);
        let refusal = judge_storage(&old, &new, &none, &mut fatal).unwrap();
        assert_eq!(fatal.len(), 1);
        assert!(fatal[0].contains("bucket:releases"));
        let digest = refusal
            .storage_confirm_all
            .trim_start_matches("all@")
            .to_string();
        let mut fatal = Vec::new();
        let all = gate(Ok(StorageConfirm::All(digest)), &[]);
        let ok = judge_storage(&old, &new, &all, &mut fatal).unwrap();
        assert!(fatal.is_empty() && ok.storage_changes[0].confirmed);
        // The way back is another change: its own rows and digest.
        let mut fatal = Vec::new();
        let back = judge_storage(&new, &old, &all, &mut fatal).unwrap();
        assert_eq!(fatal.len(), 1);
        assert_ne!(back.storage_confirm_all, ok.storage_confirm_all);
    }

    #[test]
    fn the_own_token_of_an_endpoint_confirms_its_row() {
        let (old, new) = (two("a"), two("b"));
        let mut fatal = Vec::new();
        let own = gate(Ok(StorageConfirm::Tokens(Vec::new())), &["bucket:releases"]);
        judge_storage(&old, &new, &own, &mut fatal).unwrap();
        assert!(fatal.is_empty());
    }

    #[test]
    fn the_own_token_does_not_confirm_a_pin_that_activates_an_alias() {
        let yaml = |route: &str| {
            Config::from_yaml_str(&format!(
                "storage:\n  default_backend: a\n  backends:\n    - {{ name: a, type: filesystem, path: /srv/a }}\n    - {{ name: b, type: filesystem, path: /srv/b }}\n  buckets:\n    pics: {{ alias: logs{route} }}\n"
            ))
            .unwrap()
        };
        let (old, new) = (yaml(""), yaml(", backend: a"));
        let mut fatal = Vec::new();
        let own = gate(Ok(StorageConfirm::Tokens(Vec::new())), &["bucket:pics"]);
        let refusal = judge_storage(&old, &new, &own, &mut fatal).unwrap();
        assert_eq!(fatal.len(), 1);
        assert!(!refusal.storage_changes[0].confirmed);
    }

    #[test]
    fn a_mixed_header_refuses_without_the_lists() {
        let (old, new) = (two("a"), two("b"));
        let mut fatal = Vec::new();
        let mixed = gate(Err("mixed".into()), &[]);
        let storage = judge_storage(&old, &new, &mixed, &mut fatal);
        let e = gate_refusal(fatal, Vec::new(), storage, None);
        assert!(e.storage.is_none());
        assert!(e.message.contains("mixed"));
    }

    /// The rows ride only when every fatal error is a row.
    #[test]
    fn the_rows_ride_only_when_they_are_the_sole_refusal() {
        let (old, new) = (two("a"), two("b"));
        let none = gate(Ok(StorageConfirm::Tokens(Vec::new())), &[]);
        let mut fatal = Vec::new();
        let storage = judge_storage(&old, &new, &none, &mut fatal);
        assert!(
            gate_refusal(fatal.clone(), Vec::new(), storage.clone(), None)
                .storage
                .is_some()
        );
        fatal.push("backend 'x' has no key".into());
        assert!(gate_refusal(fatal, Vec::new(), storage, None)
            .storage
            .is_none());
    }

    #[test]
    fn notes_call_only_unmoved_buckets_readable() {
        let key = "ab".repeat(32);
        let doc = |backend: &str, enc: &str| {
            Config::from_yaml_str(&format!(
                "storage:\n  default_backend: a\n  backends:\n    - {{ name: a, type: filesystem, path: /srv/a }}\n    - {{ name: b, type: filesystem, path: /srv/b }}\n  buckets:\n    releases: {{ backend: {backend}{enc} }}\n"
            ))
            .unwrap()
        };
        let old = doc("a", "");
        let enc = format!(", encryption: {{ mode: aes256-gcm-proxy, key: \"{key}\", key_id: k1 }}");
        let same_home = doc("a", &enc);
        let moved = doc("b", &enc);
        let rows = moved.storage_changes(&old);
        let notes =
            moved.bucket_encryption_notes(&old, &[], &crate::config::buckets_in_rows(&rows));
        assert!(
            notes.iter().all(|n| !n.contains("stay readable")),
            "{notes:?}"
        );
        let notes = same_home.bucket_encryption_notes(&old, &[], &[]);
        assert!(
            notes.iter().any(|n| n.contains("stay readable")),
            "{notes:?}"
        );
    }
}
