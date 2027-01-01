// SPDX-License-Identifier: BUSL-1.1

//! Server startup helpers — extracted from main.rs for file size.

use deltaglider_proxy::api::handlers::AppState;
use deltaglider_proxy::background::spawn_supervised;
use deltaglider_proxy::config::{BackendConfig, Config};
use deltaglider_proxy::config_db::job_store::RuleKind;
use deltaglider_proxy::config_db_sync::ConfigDbSync;
use deltaglider_proxy::iam::{IamState, SharedIamState};
use deltaglider_proxy::metrics::Metrics;
use std::io::IsTerminal;
use std::sync::Arc;
use std::time::Duration;
use tokio::signal;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::{layer::SubscriberExt, reload, util::SubscriberInitExt};

use crate::Cli;

// ---------------------------------------------------------------------------
// Extracted helpers
// ---------------------------------------------------------------------------

/// Re-export for binary crate convenience.
pub use deltaglider_proxy::config_db::config_db_path;

/// The filter `--verbose` asks for.
pub const VERBOSE_LOG_LEVEL: &str = "deltaglider_proxy=trace,tower_http=trace";

/// The log filter spec. Priority: RUST_LOG > DGP_LOG_LEVEL > a `log_level`
/// the file sets > --verbose > default. The flat config always holds a
/// level, so a file level equal to the default counts as not set (the
/// canonical export drops it for the same reason).
pub fn effective_log_spec(
    rust_log: Option<String>,
    dgp_log_level: Option<String>,
    file_log_level: &str,
    verbose: bool,
) -> String {
    use deltaglider_proxy::config::DEFAULT_LOG_LEVEL;
    rust_log.or(dgp_log_level).unwrap_or_else(|| {
        if file_log_level != DEFAULT_LOG_LEVEL {
            file_log_level.to_string()
        } else if verbose {
            VERBOSE_LOG_LEVEL.to_string()
        } else {
            DEFAULT_LOG_LEVEL.to_string()
        }
    })
}

/// Initialize tracing with reload support, before the config file loads
/// (see [`effective_log_spec`]; `main` applies the file level later).
pub fn init_tracing(cli: &Cli) -> reload::Handle<EnvFilter, tracing_subscriber::Registry> {
    let env = deltaglider_proxy::config::process_env;
    let spec = effective_log_spec(
        env("RUST_LOG"),
        env("DGP_LOG_LEVEL"),
        deltaglider_proxy::config::DEFAULT_LOG_LEVEL,
        cli.verbose,
    );
    let initial_filter = EnvFilter::new(deltaglider_proxy::audit::with_pinned_directives(&spec));

    let (filter_layer, reload_handle) = reload::Layer::new(initial_filter);

    // Log FORMAT is a startup-only choice (it can't hot-reload like the level):
    // DGP_LOG_FORMAT=json emits one JSON object per line (greppable with `jq` —
    // every span field becomes a key), else the human-readable text format.
    // Boxed so both arms share one registry-build site.
    use tracing_subscriber::Layer;
    let json_format = env("DGP_LOG_FORMAT")
        .map(|v| v.eq_ignore_ascii_case("json"))
        .unwrap_or(false);
    let fmt_layer = if json_format {
        tracing_subscriber::fmt::layer().json().boxed()
    } else {
        tracing_subscriber::fmt::layer()
            .with_ansi(std::io::stdout().is_terminal())
            .boxed()
    };

    // 3rd layer: capture events (at the DGP_LOG_RING_LEVEL floor, default INFO)
    // into the in-process ring + broadcast that power the admin GUI log viewer
    // (GET /_/api/admin/logs[/stream]). Gated by the global EnvFilter above, so a
    // hot level change affects it too; its own floor keeps per-request debug spam
    // out of the ring.
    tracing_subscriber::registry()
        .with(filter_layer)
        .with(deltaglider_proxy::client_refusal_log::DemoteClientRefusals)
        .with(fmt_layer)
        .with(deltaglider_proxy::logs::LogCaptureLayer::new())
        .init();

    reload_handle
}

/// Log the startup banner with config summary.
pub fn log_startup_banner(config: &Config) {
    info!(
        "Starting DeltaGlider Proxy v{} (built {})",
        env!("CARGO_PKG_VERSION"),
        env!("DGP_BUILD_TIME"),
    );
    warn_active_test_seams();
    info!("  Listen address: {}", config.listen_addr);

    for line in config.backend_banner_lines() {
        info!("{line}");
    }

    info!("  Max delta ratio: {}", config.max_delta_ratio);
    match config.max_object_size {
        deltaglider_proxy::config::limits::BytesOrAuto::Auto => {
            info!("  Max object size: auto (derived from the spool budget)")
        }
        deltaglider_proxy::config::limits::BytesOrAuto::Bytes(n) => {
            info!("  Max object size: {} MB", n / 1024 / 1024)
        }
    }
    if config.metadata_cache_mb == 0 {
        warn!("[cache] In-memory metadata cache is DISABLED (0 MB). Every HEAD/LIST will query storage.");
    } else {
        info!(
            "[cache] In-memory metadata cache: {} MB (object metadata for HEAD/LIST acceleration)",
            config.metadata_cache_mb
        );
    }
    if config.cache_size_mb == 0 {
        warn!("[cache] In-memory reference cache is DISABLED (0 MB). Every delta GET will read the full reference from storage.");
    } else if config.cache_size_mb < 1024 {
        warn!(
            "[cache] In-memory reference cache is only {} MB — recommend ≥1024 MB for production. Set cache_size_mb or DGP_CACHE_MB.",
            config.cache_size_mb
        );
    } else {
        info!(
            "[cache] In-memory reference cache: {} MB (delta reconstruction baselines)",
            config.cache_size_mb
        );
    }
}

/// Validate authentication configuration and refuse to start if unsafe.
///
/// The proxy requires explicit authentication configuration:
/// - Credentials present → bootstrap/IAM mode (auto-detected)
/// - `authentication = "none"` → explicit open access (with loud warnings)
/// - Nothing configured → **FATAL error, process exits**
///
/// The decision itself is the pure [`Config::classify_auth_config`]; this
/// wrapper owns the logging and the `process::exit` (the un-testable I/O).
/// The DGP_TEST_* seams inject faults/delays and clamp page budgets. Only a
/// debug build reads them (`config::test_seams`), but warn loudly when one is
/// set in any build: an operator who exported one by accident runs a crippled
/// debug proxy, or expects an effect a release build does not have (finding
/// #32). `DGP_RELAY_FOREIGN_MIN_AGE_SECS` applies in every build.
fn warn_active_test_seams() {
    // Every DGP_TEST_* seam (a unit test keeps the list whole), and the one
    // non-test variable that applies in every build.
    let seams = deltaglider_proxy::config::test_seams::SEAM_ENV_VARS
        .iter()
        .copied()
        .chain(["DGP_RELAY_FOREIGN_MIN_AGE_SECS"]);
    let active: Vec<&str> = seams
        .filter(|k| deltaglider_proxy::config::process_env_os(k).is_some())
        .collect();
    if !active.is_empty() {
        warn!(
            "  TEST SEAMS ACTIVE ({}) — a debug build injects faults/delays/budget \
             clamps from them (a release build ignores the DGP_TEST_* ones); they \
             must NEVER be set in production.",
            active.join(", ")
        );
    }
}

/// The startup warning for `authentication: none`.
const OPEN_ACCESS_BANNER: &[&str] = &[
    "  Authentication: DISABLED (`authentication: none`)",
    "  ╔══════════════════════════════════════════════════════════════════╗",
    "  ║  WARNING: All S3 data is accessible without credentials.        ║",
    "  ║  Set access_key_id + secret_access_key for production use.      ║",
    "  ╚══════════════════════════════════════════════════════════════════╝",
    "  The proxy still checks the signature of a signed request, with the access key as the secret.",
    "  Signed requests must use a secret key equal to the access key (e.g. dummy/dummy);",
    "  any other key pair gets 403 SignatureDoesNotMatch. Unsigned requests are served.",
];

/// Runs after the config DB is open: IAM users in the DB (or a DB this key
/// cannot read, which may hold them) count as configured credentials.
pub fn validate_auth_config(config: &Config, iam_db_has_users: bool) {
    use deltaglider_proxy::config::AuthConfigOutcome;
    match config.classify_auth_config(iam_db_has_users) {
        AuthConfigOutcome::CredentialsEnabled { redundant_none } => {
            info!(
                "  Authentication: SigV4 ENABLED (access key: {})",
                config.access_key_id.as_deref().unwrap_or("")
            );
            if redundant_none {
                warn!("  Note: `authentication: none` is ignored because S3 credentials are configured");
            }
        }
        AuthConfigOutcome::IamUsers { redundant_none } => {
            info!("  Authentication: SigV4 ENABLED (IAM users, no bootstrap SigV4 pair)");
            if redundant_none {
                warn!("  Note: `authentication: none` is ignored because IAM users exist");
            }
        }
        AuthConfigOutcome::OpenAccess => {
            for line in OPEN_ACCESS_BANNER {
                warn!("{line}");
            }
        }
        AuthConfigOutcome::UnrecognizedMode => {
            let mut message = format!(
                "Unrecognized authentication mode: \"{}\"\n",
                config.authentication.as_deref().unwrap_or("")
            );
            for line in AuthConfigOutcome::UnrecognizedMode
                .fatal_help()
                .unwrap_or_default()
            {
                message.push('\n');
                message.push_str(line);
            }
            exit_with_boot_error(&message);
        }
        AuthConfigOutcome::Missing => {
            let mut message = String::from("No authentication configured.\n");
            for line in AuthConfigOutcome::Missing.fatal_help().unwrap_or_default() {
                message.push('\n');
                message.push_str(line);
            }
            exit_with_boot_error(&message);
        }
    }
}

/// Create Prometheus metrics and set initial gauges.
pub fn init_metrics(config: &Config) -> Arc<Metrics> {
    let metrics = Arc::new(Metrics::new());
    metrics.process_start_time_seconds.set(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64(),
    );
    metrics.publish_build_info(config);
    metrics
}

/// Create the replay-attack detection cache and spawn its periodic cleanup.
pub fn init_replay_cache(
    tuning: &deltaglider_proxy::config::RuntimeTuning,
) -> deltaglider_proxy::api::auth::ReplayCache {
    let replay_cache: deltaglider_proxy::api::auth::ReplayCache = Arc::new(dashmap::DashMap::new());
    // The TTL sweep drops what the check no longer reads: entries older
    // than the window (DGP_REPLAY_WINDOW_SECS). Never less: a signature
    // dated ahead of the clock still verifies after the skew has passed
    // since its first use, so a shorter sweep let its replay through.
    let replay_window_secs = tuning.replay_window_secs;
    // #86: the retain is an O(live-signatures) walk — up to 500k shards under
    // load (MAX_REPLAY_ENTRIES) — so it runs on the blocking pool.
    spawn_periodic_blocking("replay-cache-sweep", Duration::from_secs(60), {
        let cache = replay_cache.clone();
        move || {
            deltaglider_proxy::api::auth::expire_replay_cache(
                &cache,
                Duration::from_secs(replay_window_secs),
                std::time::Instant::now(),
            );
        }
    });
    replay_cache
}

/// Spawn periodic cache health monitor (utilization + miss rate, every 60s).
pub fn spawn_cache_monitor(state: &Arc<AppState>, metrics: &Arc<Metrics>) {
    use std::sync::atomic::{AtomicU64, Ordering};
    let cache_max_bytes = state.engine.load().cache_max_capacity();
    let monitor_state = state.clone();
    let prev_hits = Arc::new(AtomicU64::new(metrics.cache_hits_total.get()));
    let prev_misses = Arc::new(AtomicU64::new(metrics.cache_misses_total.get()));
    let monitor_metrics = metrics.clone();

    spawn_periodic("cache-monitor", Duration::from_secs(60), move || {
        let engine = monitor_state.engine.load();

        // Check utilization
        let used = engine.cache_weighted_size();
        if cache_max_bytes > 0 {
            let pct = (used as f64 / cache_max_bytes as f64) * 100.0;
            let entries = engine.cache_entry_count();
            let used_mb = used / (1024 * 1024);
            let max_mb = cache_max_bytes / (1024 * 1024);
            if pct > 90.0 {
                tracing::warn!(
                    "[cache] In-memory reference cache utilization {:.0}% ({}/{} MB, {} entries) — consider increasing cache_size_mb",
                    pct, used_mb, max_mb, entries
                );
            }
        }

        // Check miss rate over interval
        let cur_hits = monitor_metrics.cache_hits_total.get();
        let cur_misses = monitor_metrics.cache_misses_total.get();
        let prev_h = prev_hits.swap(cur_hits, Ordering::Relaxed);
        let prev_m = prev_misses.swap(cur_misses, Ordering::Relaxed);
        let interval_hits = cur_hits.saturating_sub(prev_h);
        let interval_misses = cur_misses.saturating_sub(prev_m);
        let interval_total = interval_hits + interval_misses;
        if interval_total >= 10 {
            let miss_pct = (interval_misses as f64 / interval_total as f64) * 100.0;
            if miss_pct > 50.0 {
                tracing::warn!(
                    "[cache] In-memory reference cache miss rate {:.0}% ({}/{} in last 60s) — active deltaspaces may exceed cache capacity",
                    miss_pct, interval_misses, interval_total
                );
            }
        }
    });
}

/// Make the disk monitor of this process (`disk_watch`), before the app
/// state exists: the maintenance gate asks it. `None` when the spool is
/// unusable (the monitor is off then, and no disk refusal exists).
pub fn install_disk_watch() -> Option<Arc<deltaglider_proxy::disk_watch::DiskWatch>> {
    match deltaglider_proxy::deltaglider::spool::SpoolDir::shared() {
        Ok(spool) => Some(deltaglider_proxy::disk_watch::DiskWatch::install(
            spool.gate().clone(),
        )),
        Err(e) => {
            tracing::warn!("[disk] the monitor is off: the spool is unusable: {e}");
            None
        }
    }
}

/// Spawn the disk monitor (`disk_watch`): every
/// `DGP_DISK_MONITOR_INTERVAL_SECS` (30 s) it measures the free space of the
/// spool directory, the filesystem backend roots and the data directory,
/// sets the gauges, and moves the disk levels. Each measure has a deadline
/// (`DGP_DISK_MEASURE_TIMEOUT_SECS`, [`TimedProbe`]): a hung network mount
/// keeps the last verdict of its role and cannot freeze the monitor.
pub async fn spawn_disk_monitor(
    state: &Arc<AppState>,
    config: &deltaglider_proxy::config::SharedConfig,
    watch: Option<Arc<deltaglider_proxy::disk_watch::DiskWatch>>,
) {
    use deltaglider_proxy::disk_watch::{SystemProbe, TimedProbe};
    let Some(watch) = watch else { return };
    let Ok(spool) = deltaglider_proxy::deltaglider::spool::SpoolDir::shared() else {
        return;
    };
    let (interval, probe) = {
        let config = config.read().await;
        let t = &config.tuning.disk_monitor;
        let probe = Arc::new(TimedProbe::new(
            Arc::new(SystemProbe),
            Duration::from_secs(t.measure_timeout_secs),
        ));
        if let Some(message) =
            deltaglider_proxy::disk_watch::boot_check_now(probe.as_ref(), &config, &spool)
        {
            warn!("[disk] {message}");
        }
        (t.interval_secs, probe)
    };
    let (state, config) = (state.clone(), config.clone());
    spawn_periodic_blocking("disk-monitor", Duration::from_secs(interval), move || {
        // An apply holds the write lock for a moment: skip that tick.
        if let Ok(config) = config.try_read() {
            deltaglider_proxy::disk_watch::tick_app(&watch, probe.as_ref(), &state, &config);
        }
    });
}

/// Build IAM state from config ([`Config::empty_iam_outcome`]): the IAM
/// users load into it later. "No pair" alone never means open access.
pub fn init_iam_state(config: &Config) -> SharedIamState {
    Arc::new(arc_swap::ArcSwap::from_pointee(IamState::from_outcome(
        config.empty_iam_outcome(),
    )))
}

/// What the startup declarative-IAM reconcile should do, decided purely from
/// the YAML-empty flag and the previewed diff. Keeps the destructive-change and
/// empty-wipe policy testable without spawning a process.
#[derive(Debug, PartialEq, Eq)]
pub enum StartupReconcileAction {
    /// YAML has no IAM — skip (an empty declarative reconcile would wipe the DB).
    SkipEmpty,
    /// The diff would delete existing DB rows — refuse (must be applied attended).
    RefuseDestructive {
        users: usize,
        groups: usize,
        providers: usize,
    },
    /// Safe to reconcile (fresh deploy or additive/idempotent change).
    Reconcile,
}

/// Pure policy for the unattended startup reconcile. `yaml_empty` is
/// `DeclarativeIam::is_empty()`; the counts are the previewed diff's delete
/// vectors. A startup boot must never silently DELETE DB users/groups/providers
/// (that's an attended `config apply` decision), and must never reconcile an
/// empty YAML (which would wipe the DB).
pub fn startup_declarative_action(
    yaml_empty: bool,
    delete_users: usize,
    delete_groups: usize,
    delete_providers: usize,
) -> StartupReconcileAction {
    if yaml_empty {
        return StartupReconcileAction::SkipEmpty;
    }
    if delete_users > 0 || delete_groups > 0 || delete_providers > 0 {
        return StartupReconcileAction::RefuseDestructive {
            users: delete_users,
            groups: delete_groups,
            providers: delete_providers,
        };
    }
    StartupReconcileAction::Reconcile
}

use deltaglider_proxy::config_db::recovery::{
    decide_recovery, probe_backup, same_park, Backup, BackupReport, LiveDb, Recovery,
};

/// SQLite side files that belong to a DB file and must move with it.
const DB_SIDE_FILES: [&str; 3] = ["-journal", "-wal", "-shm"];

fn side_file(path: &std::path::Path, suffix: &str) -> std::path::PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(suffix);
    s.into()
}

/// Rename a DB file with its side files. The target must not exist; a side
/// file left at the target name belongs to no DB and is removed first, so
/// it is never applied to the moved file.
fn rename_db_files(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    if to.exists() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            format!("{} exists", to.display()),
        ));
    }
    for suffix in DB_SIDE_FILES {
        let stale = side_file(to, suffix);
        if stale.exists() {
            std::fs::remove_file(&stale)?;
        }
    }
    std::fs::rename(from, to)?;
    let mut moved: Vec<&str> = Vec::new();
    for suffix in DB_SIDE_FILES {
        let side = side_file(from, suffix);
        if !side.exists() {
            continue;
        }
        if let Err(e) = std::fs::rename(&side, side_file(to, suffix)) {
            // All or nothing: a side file never stays apart from its DB.
            for back in moved {
                let _ = std::fs::rename(side_file(to, back), side_file(from, back));
            }
            let _ = std::fs::rename(to, from);
            return Err(e);
        }
        moved.push(suffix);
    }
    Ok(())
}

/// A free name for the swapped-out live file: `.db.discarded`, else
/// `.db.discarded-<n>`, so an earlier one is never overwritten.
fn discarded_path(db_file: &std::path::Path) -> std::path::PathBuf {
    let first = db_file.with_extension("db.discarded");
    if !first.exists() {
        return first;
    }
    (1u32..)
        .map(|n| db_file.with_extension(format!("db.discarded-{n}")))
        .find(|p| !p.exists())
        .expect("a free name")
}

/// Promote `.db.bak` over the live DB: park the live file under a free
/// `.db.discarded*` name, move the backup into place, verify it opens. The
/// parked file is KEPT: a live DB that no key opens may hold real data.
fn promote_backup_db(
    db_file: &std::path::Path,
    bak_path: &std::path::Path,
    keys: &deltaglider_proxy::config_db::ConfigDbKeys,
    has_sync: bool,
    lock: &deltaglider_proxy::data_dir_lock::DataDirLock,
) -> Result<deltaglider_proxy::config_db::ConfigDb, String> {
    let discarded = discarded_path(db_file);
    rename_db_files(db_file, &discarded).map_err(|e| {
        format!(
            "rename {} -> {}: {e}",
            db_file.display(),
            discarded.display()
        )
    })?;
    if let Err(e) = rename_db_files(bak_path, db_file) {
        // Roll the live DB back so the node is no worse off than before.
        let _ = rename_db_files(&discarded, db_file);
        return Err(format!(
            "rename {} -> {}: {e}",
            bak_path.display(),
            db_file.display()
        ));
    }
    deltaglider_proxy::config_db::recovery::retire_park_record(db_file);
    sync_dir_or_warn(db_file);
    let (db, _) = deltaglider_proxy::config_db_sync::open_live_db(db_file, keys, has_sync, lock)
        .map_err(|e| format!("reopen promoted {}: {e}", db_file.display()))?;
    deltaglider_proxy::audit::audit_log(
        "config_db_recovered",
        "boot",
        &bak_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        &axum::http::HeaderMap::new(),
        "",
        "",
    );
    info!(
        "config-db mismatch incident resolved: promoted backup {} over the live DB \
         (previous live file kept as {} — remove it manually once verified)",
        bak_path.display(),
        discarded.display()
    );
    Ok(db)
}

/// Resolve the config DB keys (`DGP_CONFIG_DB_KEY`, else the key file, with
/// `DGP_CONFIG_DB_KEY_PREVIOUS` as the rotation fallback). Exits on a configuration that
/// would make the DB unreadable: a short env key, an empty key file, or a
/// config sync bucket without the env key.
pub fn resolve_config_db_keys_or_exit(
    config: &Config,
) -> deltaglider_proxy::config_db::ConfigDbKeys {
    use deltaglider_proxy::config_db::key::{
        check_sync_needs_env_key, resolve_config_db_keys, CONFIG_DB_KEY_ENV,
    };
    let env_key = deltaglider_proxy::config::process_env(CONFIG_DB_KEY_ENV);
    // Before any key file exists: a multi-instance node must not mint its own.
    if let Err(e) =
        check_sync_needs_env_key(config.config_sync_bucket.as_deref(), env_key.as_deref())
    {
        exit_with_boot_error(&e);
    }
    let db_path = config_db_path();
    match resolve_config_db_keys(&db_path, deltaglider_proxy::config::process_env) {
        Ok(keys) => {
            info!("  Config DB key: {}", keys.source.describe());
            with_staged_recovery_key(keys, &db_path, config.config_sync_bucket.as_deref())
        }
        Err(e) => {
            exit_with_boot_error(&e);
        }
    }
}

/// Add the key that the recovery wizard staged as a fallback. Never with a
/// sync bucket: a promote would move the shared DB to this node's key.
fn with_staged_recovery_key(
    keys: deltaglider_proxy::config_db::ConfigDbKeys,
    db_path: &std::path::Path,
    sync_bucket: Option<&str>,
) -> deltaglider_proxy::config_db::ConfigDbKeys {
    use deltaglider_proxy::config_db::{key::read_staged_recovery_key, FallbackKind};
    let Some(staged) = read_staged_recovery_key(db_path) else {
        return keys;
    };
    if sync_bucket.is_some_and(|b| !b.trim().is_empty()) {
        warn!(
            "{} is ignored: config_sync_bucket is set. Set DGP_CONFIG_DB_KEY instead.",
            deltaglider_proxy::config_db::key::recovery_key_path(db_path).display()
        );
        return keys;
    }
    info!("  Config DB key: the key staged by the recovery wizard is a fallback");
    keys.with_fallback(FallbackKind::RecoveryKey, staged.expose())
}

/// After a boot that ends unlocked, the staged recovery key has done its job.
pub fn clear_staged_recovery_key() {
    let db_path = config_db_path();
    let path = deltaglider_proxy::config_db::key::recovery_key_path(&db_path);
    if !path.exists() {
        return;
    }
    match deltaglider_proxy::config_db::key::remove_staged_recovery_key(&db_path) {
        Ok(()) => info!("Removed the staged recovery key {}", path.display()),
        Err(e) => warn!(
            "Could not remove the staged recovery key {}: {e}",
            path.display()
        ),
    }
}

/// Initialize the encrypted IAM config database. If it contains existing
/// users, switch to IAM mode immediately.
///
/// Returns `(config_db, mismatch)` where `mismatch` is true if no config DB
/// key (`DGP_CONFIG_DB_KEY`, key file, previous key) opens the DB.
pub fn init_config_db(
    keys: &deltaglider_proxy::config_db::ConfigDbKeys,
    iam_state: &SharedIamState,
    config: &Config,
    lock: &deltaglider_proxy::data_dir_lock::DataDirLock,
) -> (
    Option<Arc<tokio::sync::Mutex<deltaglider_proxy::config_db::ConfigDb>>>,
    bool,
) {
    init_config_db_attempt(keys, iam_state, config, true, lock)
}

/// Promote `.db.bak`, then run the normal open once more (no second promote).
fn promote_and_retry(
    db_file: &std::path::Path,
    bak_path: &std::path::Path,
    keys: &deltaglider_proxy::config_db::ConfigDbKeys,
    iam_state: &SharedIamState,
    config: &Config,
    lock: &deltaglider_proxy::data_dir_lock::DataDirLock,
) -> (
    Option<Arc<tokio::sync::Mutex<deltaglider_proxy::config_db::ConfigDb>>>,
    bool,
) {
    let has_sync = config
        .config_sync_bucket
        .as_deref()
        .is_some_and(|b| !b.trim().is_empty());
    match promote_backup_db(db_file, bak_path, keys, has_sync, lock) {
        Ok(db) => {
            drop(db);
            init_config_db_attempt(keys, iam_state, config, false, lock)
        }
        Err(err) => {
            error!(
                "Failed to promote {} during recovery: {err} — S3 API stays \
                 locked; both files remain on disk for manual recovery.",
                bak_path.display()
            );
            (None, true)
        }
    }
}

/// One boot attempt. `allow_promote` bounds the recover-then-retry to a
/// single pass (a boot with the correct hash finding the live DB locked but
/// `.db.bak` readable promotes the backup, then re-runs the normal open path).
fn init_config_db_attempt(
    keys: &deltaglider_proxy::config_db::ConfigDbKeys,
    iam_state: &SharedIamState,
    config: &Config,
    allow_promote: bool,
    lock: &deltaglider_proxy::data_dir_lock::DataDirLock,
) -> (
    Option<Arc<tokio::sync::Mutex<deltaglider_proxy::config_db::ConfigDb>>>,
    bool,
) {
    let db_file = config_db_path();
    // A DB that moves to a new key (rotation, key-file → env)
    // parks one upload, so the synced copy follows (see `open_live_db`).
    let has_sync = config
        .config_sync_bucket
        .as_deref()
        .is_some_and(|b| !b.trim().is_empty());
    finish_interrupted_park(&db_file);
    match deltaglider_proxy::config_db_sync::open_live_db(&db_file, keys, has_sync, lock) {
        Ok((db, opened)) => {
            match db.provider_name_refusal() {
                Ok(None) => {}
                Ok(Some(why)) => exit_with_boot_error(&format!("{}: {why}", db_file.display())),
                Err(e) => exit_with_boot_error(&format!(
                    "{}: the authentication providers cannot be read: {e}",
                    db_file.display()
                )),
            }
            // Decide about a lingering .db.bak BEFORE any boot-time mutation.
            let bak_path = db_file.with_extension("db.bak");
            let created = matches!(opened, deltaglider_proxy::config_db::OpenedWith::Created);
            // On a load error count the live DB as real and populated: never swap it.
            let live = if created || db.is_placeholder().unwrap_or(false) {
                LiveDb::Placeholder
            } else {
                LiveDb::Real {
                    iam_rows: db.iam_row_count().unwrap_or(usize::MAX),
                }
            };
            let bak = probe_backup(&bak_path, keys);
            let same = same_park(&db_file);
            let decision = decide_recovery(live, bak, same);
            report_backup(&db_file, bak, same, decision);
            // An unlocked boot on a marked placeholder: it is the working DB now.
            if matches!(decision, Recovery::Normal | Recovery::WarnStray) && !created {
                if let Err(e) = db.is_placeholder().and_then(|p| {
                    if p {
                        db.clear_placeholder_mark()
                    } else {
                        Ok(())
                    }
                }) {
                    warn!("Could not clear the placeholder mark of the config DB: {e}");
                }
            }
            match decision {
                Recovery::Normal => {}
                Recovery::Promote if allow_promote => {
                    drop(db);
                    return promote_and_retry(&db_file, &bak_path, keys, iam_state, config, lock);
                }
                Recovery::WarnStray => {}
                // StayLocked, or a second promote in one boot: fail closed.
                Recovery::StayLocked | Recovery::Promote | Recovery::ParkAndLock => {
                    if same {
                        error!(
                            "No config DB key ({}) opens the backup {} (or its schema is not \
                             one this binary opens, or its IAM rows do not count), and the live \
                             DB is the placeholder of an unresolved key mismatch. S3 API stays \
                             locked; restart with the original DGP_CONFIG_DB_KEY (or key file) \
                             or use the admin GUI recovery wizard.",
                            keys.source.describe(),
                            bak_path.display()
                        );
                    }
                    return locked_placeholder(db, created);
                }
            };
            // The uploads of this node carry its IAM mode: a peer in the other
            // mode sees it in the sync status.
            if let Err(e) = db.record_iam_mode(config.iam_mode) {
                warn!("Could not record the IAM mode in the config DB: {e}");
            }
            // Declarative IAM: the YAML is the source of truth, so reconcile it
            // into the DB AT STARTUP (not just on a `config apply`). Without this
            // a fresh declarative deployment comes up with an empty DB and needs
            // a human to push the config — defeating the whole point of IaC. This
            // mirrors the admin `config apply` reconcile path; it's idempotent
            // (re-running on an already-matching DB is a no-op diff), so it's safe
            // on every boot. Two guards make the UNATTENDED boot safe:
            //   1. A startup reconcile that would DELETE existing users/groups/
            //      providers is REFUSED — destructive declarative changes (e.g. a
            //      gui→declarative flip that omits GUI-added users) must go through
            //      an attended `config apply`, never silently on a pod restart.
            //   2. A reconcile ERROR in declarative mode is FATAL: the running IAM
            //      would not match the declared intent (everything-403 on a fresh
            //      deploy, or a silent split with Git), so refuse to start and let
            //      the orchestrator surface a crash-loop instead.
            if matches!(
                config.iam_mode,
                deltaglider_proxy::config_sections::IamMode::Declarative
            ) {
                let yaml = deltaglider_proxy::iam::snapshot_from_access(
                    &config.iam_users,
                    &config.iam_groups,
                    &config.auth_providers,
                    &config.group_mapping_rules,
                    &[],
                );
                // Preview the diff (no writes), then apply the pure policy.
                let diff = match deltaglider_proxy::iam::preview_declarative_iam_at_boot(&db, &yaml)
                {
                    Ok((d, contained)) => {
                        for w in &contained {
                            error!(
                                "Declarative IAM: {w} — the rule is contained (an Allow grants \
                                 nothing; a Deny applies without its condition). Fix it in the \
                                 YAML: `config lint` and a config apply refuse it."
                            );
                        }
                        d
                    }
                    Err(e) => {
                        exit_with_boot_error(&format!(
                            "could not compute the declarative IAM diff at startup: {e}. \
                             Refusing to start. Fix the config DB / YAML and restart."
                        ));
                    }
                };
                match startup_declarative_action(
                    yaml.is_empty(),
                    // Count only LOCAL (authored-state) user deletes — a
                    // reconstructable OAuth-provisioned external user being
                    // culled is benign + by-design (login rebuilds it) and must
                    // not refuse-to-start / crash-loop a declarative+OAuth deploy.
                    diff.local_user_delete_count(),
                    diff.groups_to_delete.len(),
                    diff.providers_to_delete.len(),
                ) {
                    StartupReconcileAction::SkipEmpty => warn!(
                        "iam_mode: declarative but the config has no iam_users/iam_groups — \
                         not reconciling (an empty declarative IAM would wipe the DB). Add \
                         access.iam_users to the config."
                    ),
                    StartupReconcileAction::RefuseDestructive {
                        users,
                        groups,
                        providers,
                    } => {
                        exit_with_boot_error(&format!(
                            "startup declarative IAM reconcile would DELETE {users} user(s), \
                             {groups} group(s), {providers} provider(s) present in the config DB but \
                             absent from the YAML. Destructive declarative changes must be applied \
                             attended via `config apply`, not silently on a restart. If this is \
                             intentional (e.g. a first gui→declarative migration), run \
                             `deltaglider_proxy config apply <file>` once."));
                    }
                    StartupReconcileAction::Reconcile => {
                        // A provider an attended apply would refuse boots
                        // anyway: one broken SSO provider must not take the
                        // S3 API down. Its discovery fails and logs.
                        for refused in deltaglider_proxy::iam::refused_provider_changes(&diff) {
                            warn!(
                                "{refused}. Stored anyway at startup; sign-in with this \
                                 provider will fail until the config is fixed"
                            );
                        }
                        let boot = deltaglider_proxy::config_db::WriteActor::unattended(
                            deltaglider_proxy::config_db::Unattended::Boot,
                        );
                        let reconciled = db.iam_write(&boot, |tx| {
                            deltaglider_proxy::iam::reconcile_declarative_iam_at_boot(tx, &yaml)
                                .map_err(deltaglider_proxy::config_db::ConfigDbError::Other)
                        });
                        match reconciled {
                            Ok(stats) => info!(
                                "Declarative IAM reconciled at startup: {} user(s), {} group(s) \
                                 ({} created, {} updated)",
                                yaml.users.len(),
                                yaml.groups.len(),
                                stats.users_created.len(),
                                stats.users_updated.len(),
                            ),
                            Err(e) => {
                                exit_with_boot_error(&format!(
                                    "declarative IAM reconcile failed at startup: {e}. \
                                     Refusing to start in declarative mode with an IAM set that \
                                     does not match the YAML. Fix the config and restart."
                                ));
                            }
                        }
                    }
                }
            }

            if let Ok(rules) = db.load_group_mapping_rules() {
                deltaglider_proxy::iam::external_auth::mapping::warn_email_regex_rules_that_changed(
                    &rules,
                );
            }

            // If DB has existing users, switch to IAM mode
            if let Ok(snapshot) = db.load_iam_snapshot() {
                if !snapshot.users.is_empty() {
                    let (users, groups) = (&snapshot.users, &snapshot.groups);
                    info!(
                        "Loaded {} IAM users, {} groups from {}",
                        users.len(),
                        groups.len(),
                        db_file.display()
                    );
                    // DB users force IAM mode, overriding `authentication: none`
                    // — warn so the resulting AccessDenied isn't read as data loss.
                    use deltaglider_proxy::config::AuthConfigOutcome;
                    if matches!(
                        config.classify_auth_config(false),
                        AuthConfigOutcome::OpenAccess
                    ) {
                        warn!(
                            "  Authentication: IAM mode is ACTIVE ({} user(s) in {}) — this \
                             OVERRIDES `authentication: none`. Open/anonymous browser \
                             access will get AccessDenied; log in as an IAM user, or delete \
                             {} to use open access.",
                            users.len(),
                            db_file.display(),
                            db_file.display()
                        );
                    }
                    let state = deltaglider_proxy::iam::IamIndex::build_bound_state(
                        snapshot,
                        config.empty_iam_outcome(),
                    );
                    iam_state.store(Arc::new(state));
                }
                // No users: keep the state `init_iam_state` derived from the
                // config (Legacy, Disabled or deny-all).
            }
            (Some(Arc::new(tokio::sync::Mutex::new(db))), false)
        }
        // Only a wrong key is a key mismatch. A busy file, an I/O error, a
        // failed migration or a DB from a newer binary must NOT park the good
        // DB as `.db.bak` and boot on an empty one: stop, and leave the file.
        Err(e)
            if !matches!(
                e,
                deltaglider_proxy::config_db::ConfigDbError::WrongPassphrase(_)
            ) =>
        {
            exit_with_boot_error(&format!(
                "Config DB {} failed to open: {e}. The file is left untouched; \
                 fix the cause and restart.",
                db_file.display()
            ));
        }
        Err(e) => {
            let bak_path = db_file.with_extension("db.bak");
            let bak = probe_backup(&bak_path, keys);
            let same = same_park(&db_file);
            let decision = decide_recovery(LiveDb::NoKeyOpens, bak, same);
            report_backup(&db_file, bak, same, decision);
            match decision {
                // The operator restored the key, or the wizard staged it.
                Recovery::Promote if allow_promote => {
                    promote_and_retry(&db_file, &bak_path, keys, iam_state, config, lock)
                }
                // Only rename when no backup exists: never over a good one.
                Recovery::ParkAndLock => match park_live_db(&db_file, keys.primary.expose()) {
                    Err(park_err) => {
                        error!(
                            "The config DB key ({}) does not open the config DB ({e}), and the \
                             move to {} failed: {park_err}. S3 API stays locked.",
                            keys.source.describe(),
                            bak_path.display()
                        );
                        (None, true)
                    }
                    Ok(db) => {
                        error!(
                            "The config DB key ({}) does not open the config DB ({e}) — \
                             original preserved as {}. Restore the DGP_CONFIG_DB_KEY or key \
                             file that encrypted it and restart, or use the admin GUI \
                             recovery wizard.",
                            keys.source.describe(),
                            bak_path.display()
                        );
                        info!(
                            "Created the placeholder config database: {}",
                            db_file.display()
                        );
                        locked_placeholder(db, false)
                    }
                },
                // The live file stays in place: no DB handle, S3 API locked.
                _ if !same && bak != Backup::Absent => {
                    error!(
                        "The config DB key ({}) does not open the config DB, and {} is a stray \
                         backup (see the warning above). Both files stay as they are; S3 API \
                         stays locked.",
                        keys.source.describe(),
                        bak_path.display()
                    );
                    (None, true)
                }
                _ => {
                    error!(
                        "The config DB key ({}) does not open the config DB, and no key opens \
                         the backup {} (or its schema is not one this binary opens). Both \
                         files stay as they are; S3 API stays locked. Restore the original \
                         key and restart, or use the admin GUI recovery wizard.",
                        keys.source.describe(),
                        bak_path.display()
                    );
                    (None, true)
                }
            }
        }
    }
}

/// The temp name of the placeholder before it is in place.
fn placeholder_tmp_path(db_file: &std::path::Path) -> std::path::PathBuf {
    db_file.with_extension("db.placeholder-tmp")
}

/// Park the live DB that no key opens: make the marked placeholder in a temp
/// file, write the park record (salts of both files), rename the live DB to
/// `.db.bak`, then the placeholder into place. `db_file` never holds an
/// unmarked placeholder, and the record exists before the backup does.
fn park_live_db(
    db_file: &std::path::Path,
    key: &str,
) -> Result<deltaglider_proxy::config_db::ConfigDb, deltaglider_proxy::config_db::ConfigDbError> {
    use deltaglider_proxy::config_db::{recovery::write_park_record, ConfigDb, ConfigDbError};
    let tmp = placeholder_tmp_path(db_file);
    for path in std::iter::once(tmp.clone())
        .chain(DB_SIDE_FILES.iter().map(|suffix| side_file(&tmp, suffix)))
    {
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(ConfigDbError::Io(e)),
            _ => {}
        }
    }
    let db = ConfigDb::open_or_create(&tmp, key)?;
    db.mark_placeholder()?;
    drop(db);
    let bak_path = db_file.with_extension("db.bak");
    let parked = write_park_record(db_file, db_file, &tmp)
        .and_then(|()| rename_db_files(db_file, &bak_path));
    if let Err(e) = parked {
        let _ = std::fs::remove_file(&tmp);
        return Err(ConfigDbError::Io(e));
    }
    rename_db_files(&tmp, db_file).map_err(ConfigDbError::Io)?;
    sync_dir_or_warn(db_file);
    ConfigDb::open_or_create(db_file, key)
}

/// fsync the directory of the config DB after its renames; a failure only warns.
fn sync_dir_or_warn(db_file: &std::path::Path) {
    if let Err(e) = deltaglider_proxy::config_db::recovery::sync_parent_dir(db_file) {
        warn!(
            "Could not fsync the directory of {}: {e}",
            db_file.display()
        );
    }
}

/// A start that stopped between the two renames of [`park_live_db`]: no live
/// file, and the temp placeholder is the one the park record names. Finish it.
fn finish_interrupted_park(db_file: &std::path::Path) {
    use deltaglider_proxy::config_db::recovery::is_park_of;
    let tmp = placeholder_tmp_path(db_file);
    if db_file.exists() || !is_park_of(db_file, &tmp) {
        return;
    }
    match rename_db_files(&tmp, db_file) {
        Ok(()) => {
            sync_dir_or_warn(db_file);
            warn!(
                "Finished an interrupted park: {} is the placeholder again",
                db_file.display()
            )
        }
        Err(e) => error!(
            "Could not finish an interrupted park ({} -> {}): {e}",
            tmp.display(),
            db_file.display()
        ),
    }
}

/// Report a `.db.bak` that the rule did not promote: `/_/ready`, the log and
/// the audit. A backup that the park record does not tie to the live DB is
/// stray: kept as it is, never used.
fn report_backup(db_file: &std::path::Path, bak: Backup, same: bool, decision: Recovery) {
    use deltaglider_proxy::config_db::recovery::{retire_park_record, set_backup_report};
    let bak_path = db_file.with_extension("db.bak");
    let report = match (bak, decision) {
        (_, Recovery::ParkAndLock) => BackupReport::Parked,
        (Backup::Absent, _) | (_, Recovery::Promote) => BackupReport::None,
        _ if same => BackupReport::Parked,
        _ => BackupReport::Stray,
    };
    // A start that does not lock ends the incident: its record must not prove a later backup.
    if bak == Backup::Absent || matches!(decision, Recovery::Normal | Recovery::WarnStray) {
        retire_park_record(db_file);
    }
    set_backup_report(report);
    if report != BackupReport::Stray {
        return;
    }
    let locked = decision == Recovery::StayLocked;
    warn!(
        "{} is not the backup of a park of this live config DB (no park record ties them), so \
         the start never uses it and keeps it as it is. {} To use it, stop the proxy, move {} \
         to another name, move {} to {}, and start the proxy. Otherwise remove {}.",
        bak_path.display(),
        if locked {
            "The live DB has no IAM rows or no key opens it, so the S3 API stays locked."
        } else {
            "The live DB is in use."
        },
        db_file.display(),
        bak_path.display(),
        db_file.display(),
        bak_path.display()
    );
    deltaglider_proxy::audit::audit_log(
        "config_db_stray_backup",
        "boot",
        &bak_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        &axum::http::HeaderMap::new(),
        "",
        "",
    );
}

/// The handle of a locked boot: the placeholder, marked when asked, and
/// read-only so that no write lands in it.
fn locked_placeholder(
    mut db: deltaglider_proxy::config_db::ConfigDb,
    mark: bool,
) -> (
    Option<Arc<tokio::sync::Mutex<deltaglider_proxy::config_db::ConfigDb>>>,
    bool,
) {
    if mark {
        if let Err(e) = db.mark_placeholder() {
            error!("Could not mark the placeholder config DB: {e}");
        }
    }
    match db.make_read_only() {
        Ok(()) => (Some(Arc::new(tokio::sync::Mutex::new(db))), true),
        Err(e) => {
            error!("Could not make the placeholder config DB read-only: {e}");
            (None, true)
        }
    }
}

/// Open the node-local jobs DB next to the config DB (same keys), then
/// reconcile the job state a previous process left behind. `None` when there
/// is no config DB, or when its key does not open it (mismatch: the jobs DB has the same key, so it stays untouched
/// until the operator restores the key). Exits when no key of the keyring
/// opens the jobs DB (it holds the running jobs: without it, their write
/// gates would open) and on an I/O error: the files are left as they are.
pub fn init_jobs_db(
    keys: &deltaglider_proxy::config_db::ConfigDbKeys,
    config_db: &Option<Arc<tokio::sync::Mutex<deltaglider_proxy::config_db::ConfigDb>>>,
    config_db_mismatch: bool,
    config: &Config,
) -> Option<Arc<tokio::sync::Mutex<deltaglider_proxy::config_db::JobsDb>>> {
    use deltaglider_proxy::config_db::{jobs_db_path, JobsDb};
    config_db.as_ref()?;
    if config_db_mismatch {
        warn!(
            "The config DB key does not open the config DB: the jobs DB {} is not opened \
             (it has the same key) and the job workers do not run",
            jobs_db_path().display()
        );
        return None;
    }
    let path = jobs_db_path();
    let db = match JobsDb::open_live(&path, keys) {
        Ok(db) => db,
        Err(deltaglider_proxy::config_db::ConfigDbError::WrongPassphrase(why)) => {
            exit_with_boot_error(
                &deltaglider_proxy::config_db::jobs_db::no_key_opens_the_jobs_db(&path, &why),
            );
        }
        Err(e) => {
            exit_with_boot_error(&format!(
                "the jobs DB {} failed to open: {e}. The file is left untouched; \
                 fix the cause and restart.",
                path.display()
            ));
        }
    };
    match db.jobs().rules_reconcile_on_boot(
        RuleKind::Replication,
        config.replication.max_failures_retained,
    ) {
        Ok(count) if count > 0 => {
            warn!("Reconciled {count} replication run(s) left running by a previous process");
        }
        Ok(_) => {}
        Err(err) => {
            warn!("Failed to reconcile replication runtime state on boot: {err}");
        }
    }
    // Rows of rules the YAML no longer names (removed or renamed
    // while the proxy was down, or by an apply that predates this).
    deltaglider_proxy::config_apply::reconcile_job_rules(&db, config);
    match db
        .jobs()
        .rules_reconcile_on_boot(RuleKind::Lifecycle, config.lifecycle.max_failures_retained)
    {
        Ok(count) if count > 0 => {
            warn!("Reconciled {count} lifecycle run(s) left running by a previous process");
        }
        Ok(_) => {}
        Err(err) => {
            warn!("Failed to reconcile lifecycle runtime state on boot: {err}");
        }
    }
    // Maintenance jobs are one-offs the operator explicitly started:
    // interrupted ones go back to QUEUED with their cursor preserved
    // (the worker resumes them), unlike replication's running→failed.
    // Lease-aware: a freshly-crashed job's lease may still be live
    // here; the worker loop re-runs this on every poll tick, so it
    // becomes claimable within one lease TTL.
    match db.jobs().oneoff_requeue_abandoned() {
        Ok(count) if count > 0 => {
            warn!(
                "Re-queued {count} maintenance job(s) interrupted by a previous process — \
                 they will resume shortly"
            );
        }
        Ok(_) => {}
        Err(err) => {
            warn!("Failed to reconcile maintenance jobs on boot: {err}");
        }
    }
    Some(Arc::new(tokio::sync::Mutex::new(db)))
}

/// Startup gate (guard B): under multi-instance, every NAMED S3 backend that
/// hosts a client-writable routed bucket must enforce conditional writes —
/// without CAS, two nodes' concurrent same-deltaspace PUTs can corrupt
/// `reference.bin` (the in-process prefix lock doesn't span processes).
///
/// Fail-fast contract (observability is the point — every outcome is loud):
///  - single-instance → one `info!`, no probes, zero cost.
///  - each validated backend → one `info!`.
///  - DEFINITIVE non-CAS (the `If-None-Match:*` re-PUT succeeded) → doc-linked
///    `FATAL` naming the buckets, the backend, and both fixes → `exit(1)`.
///  - indeterminate probe (network, missing bucket) → loud `warn!` + Unknown
///    verdict in the cache (GUI banner), NOT a crash — mirrors the "never a
///    SPOF" stance of the lease builder above.
///
/// Every S3 backend with a client-writable bucket is probed, the default one
/// included (unrouted buckets land there). `replication_target_only` buckets
/// are exempt: they have no client writers (guard A).
pub async fn validate_backend_write_capability(
    config: &Config,
    cache: &deltaglider_proxy::coordination::BackendCapabilityCache,
) {
    use deltaglider_proxy::coordination::capability::{
        client_writable_groups_with_default, establish_backend_verdict, forced_noncas_backends,
        CapabilityVerdict, CAPABILITY_DOC_URL,
    };

    if config
        .config_sync_bucket
        .as_deref()
        .is_none_or(|b| b.is_empty())
    {
        info!(
            "Backend capability gate (multi-instance CAS for client-writable buckets) skipped: \
             single instance (config_sync_bucket not set). Encrypted buckets still need atomic \
             writes: the atomicity check runs separately."
        );
        return;
    }
    let forced = forced_noncas_backends();
    let groups = client_writable_groups_with_default(config, &forced).await;
    if groups.is_empty() {
        info!(
            "Backend capability gate: no client-writable buckets on S3 backends — \
             nothing to validate"
        );
        return;
    }
    for (name, group) in groups {
        let verdict = establish_backend_verdict(&name, &group, &forced).await;
        cache.set(&name, &group.backend, verdict.clone());
        match verdict {
            CapabilityVerdict::CasVerified { via, if_match } => info!(
                "backend capability: '{name}' conditional writes verified ({via:?}, If-Match {}, \
                 conditional CompleteMultipartUpload {}) — client-writable bucket(s) {:?} are \
                 safe under multi-instance",
                if_match.label(),
                deltaglider_proxy::coordination::if_match::complete_words(
                    deltaglider_proxy::coordination::if_match::lookup_for(&group.backend)
                        .and_then(|p| p.conditional_complete)
                ),
                group.buckets
            ),
            CapabilityVerdict::NonCas => {
                exit_with_boot_error(
                    &deltaglider_proxy::coordination::capability::noncas_enforcement_message(
                        &name,
                        &group.buckets,
                    ),
                );
            }
            CapabilityVerdict::Unknown { reason } => warn!(
                "backend capability: '{name}' could NOT be verified ({reason}) — bucket(s) \
                 {:?} are unvalidated; the proxy continues but multi-instance write safety \
                 is UNPROVEN on this backend. See {CAPABILITY_DOC_URL}",
                group.buckets
            ),
        }
    }
}

/// Boot-time backend HEALTH gate: probe every configured backend's
/// connectivity + credentials before serving.
///
/// Policy (`DGP_BOOT_BACKEND_PROBE`, default `enforce`):
///   - every backend healthy → one info! line each.
///   - SOME unhealthy → ERROR per backend naming the cause; the proxy starts
///     DEGRADED (their buckets answer 503 via the health gate until the
///     re-probe loop sees recovery).
///   - ALL unhealthy + `enforce` → FATAL exit(1): a proxy with zero working
///     storage backends serves nothing but garbage.
///   - `warn` → same probes/logs, never exits. `off` → no probes.
pub async fn boot_backend_health_gate(
    config: &Config,
    health: &deltaglider_proxy::coordination::BackendHealthCache,
) {
    use deltaglider_proxy::coordination::health::{
        boot_probe_mode, probe_backend_health, probe_targets, BootProbeMode,
    };

    let mode = boot_probe_mode();
    if mode == BootProbeMode::Off {
        info!("Backend health gate: DISABLED (DGP_BOOT_BACKEND_PROBE=off)");
        return;
    }
    let targets = probe_targets(config);
    let total = targets.len();
    let mut gating = 0usize; // AuthRejected / Unreachable — definitive faults
                             // Every backend at once: a probe may wait the request deadline, and one
                             // backend after another added those waits up before the proxy served.
    let probes = targets
        .into_iter()
        .map(|(name, backend, fallback)| async move {
            let verdict = probe_backend_health(&backend, fallback.as_deref()).await;
            (name, backend, verdict)
        });
    for (name, backend, verdict) in futures::future::join_all(probes).await {
        health.set(&name, &backend, verdict.clone());
        if verdict.is_healthy() {
            info!("backend health: '{name}' — connection healthy");
        } else if verdict.is_gating() {
            gating += 1;
            error!(
                "backend health: '{name}' UNHEALTHY — {} Buckets routed to it will \
                 answer 503 until it recovers (re-probed every 30s)",
                verdict.cause()
            );
        } else {
            error!(
                "backend health: '{name}' DEGRADED — {} Requests are NOT blocked \
                 (the backend is reachable); re-probed every 30s",
                verdict.cause()
            );
        }
    }
    // FATAL only when every backend is DEFINITIVELY dead (creds rejected /
    // unreachable). A merely-Erroring backend (throttle storm, transient 5xx)
    // must not turn a restart into a crash loop that hammers the provider.
    if gating == total && total > 0 {
        match mode {
            BootProbeMode::Enforce => {
                exit_with_boot_error(&format!(
                    "ALL {total} configured storage backend(s) failed the boot health \
                     probe — the proxy has no working storage and refuses to start. Fix the \
                     backend endpoints/credentials, or set DGP_BOOT_BACKEND_PROBE=warn to \
                     start degraded anyway"
                ));
            }
            _ => error!(
                "ALL {total} configured storage backend(s) failed the boot health probe — \
                 starting anyway (DGP_BOOT_BACKEND_PROBE=warn); every bucket will answer 503"
            ),
        }
    }
}

// ---- coordination boot (guarded) ----

/// The coordination bucket's boot state, made ONCE and shared by the
/// reference lock, the job-plane lease, the encryption witness and the
/// config sync (each of them validated the bucket again).
pub struct CoordinationBoot {
    /// The boot validation. `None`: no coordination bucket, or no client
    /// could be built; a builder that needs the verdict then validates
    /// through its own client.
    pub verdict: CoordinationVerdict,
    /// What the process knows about the bucket's conditional writes. EVERY
    /// coordination writer reads this one cell on each request; it is unknown
    /// until a probe proves the bucket (boot, or the background re-probe),
    /// and its writers fail closed until then.
    pub profile: deltaglider_proxy::coordination::if_match::ProfileCell,
    /// The same cell plus the IAM sync state, for `/_/ready` and the S3
    /// authentication gate (`Default` when there is no coordination bucket).
    pub status: deltaglider_proxy::coordination::CoordinationStatus,
    /// The coordination bucket (empty when there is none).
    bucket: String,
    /// Its backend, for the background re-probe.
    backend: BackendConfig,
}

/// The validation of the coordination bucket (see [`CoordinationBoot`]).
pub type CoordinationVerdict = Option<
    Result<
        deltaglider_proxy::config_db_sync::CoordinationValidation,
        deltaglider_proxy::config_db_sync::CasValidationFailure,
    >,
>;

/// The coordination bucket's backend (see [`Config::coordination_backend`]).
/// `check_fatal` refuses a route to an undefined backend before this runs.
fn coordination_backend(config: &Config) -> &BackendConfig {
    config
        .coordination_backend()
        .expect("check_fatal refuses a sync bucket on an undefined backend")
}

/// Record a proven profile: the shared cell (every writer reads it from its
/// next request on), and the dialect table of the data backends with the
/// same definition (the coordination bucket on the data backend sends its
/// `If-Match` in the same dialect).
fn prove_coordination(
    boot: &CoordinationBoot,
    profile: deltaglider_proxy::coordination::if_match::ConditionalProfile,
) {
    boot.profile.prove(profile);
    deltaglider_proxy::coordination::if_match::record_for(&boot.backend, profile);
}

/// Judge the verdict on the coordination bucket. `site` names the caller
/// in the log line. Returns the validation when the bucket is proven.
///
/// - Proven: the shared profile cell is set and the writers open.
/// - `NonCas`, or `Misconfigured` (the backend refused the probe's write and
///   no retry changes it: missing bucket, unknown key, no right to write;
///   the boot already waited for a refusal that can propagate): the boot
///   exits. A coordination bucket that clobbers is a data-loss trap, and
///   no probe mode changes that. This is the ONLY hard exit of this section (source guard
///   `only_settle_coordination_exits_the_process_on_a_coordination_verdict`).
/// - Unknown (the probe could not run): the proxy boots, but every
///   coordination writer fails closed until the background re-probe proves
///   the bucket: a delta PUT gets a retryable `503 ServiceUnavailable` (the
///   reference lock), a write to a witnessed bucket gets `503 SlowDown`, and
///   a background task retries later. The witness opens at its next poll
///   (up to 30 s); the parked config sync upload goes at the next poll tick
///   (up to 5 minutes).
fn settle_coordination(
    verdict: &Result<
        deltaglider_proxy::config_db_sync::CoordinationValidation,
        deltaglider_proxy::config_db_sync::CasValidationFailure,
    >,
    boot: &CoordinationBoot,
    site: &str,
) -> Option<deltaglider_proxy::config_db_sync::CoordinationValidation> {
    use deltaglider_proxy::config_db_sync::CasValidationFailure;
    match verdict {
        Ok(v) => {
            prove_coordination(boot, v.profile());
            Some(v.clone())
        }
        Err(
            failure @ (CasValidationFailure::NonCas | CasValidationFailure::Misconfigured { .. }),
        ) => {
            exit_with_boot_error(&format!(
                "coordination bucket validation failed ({site}): {}",
                failure.describe_for_coordination(&boot.bucket)
            ));
        }
        Err(failure @ CasValidationFailure::Indeterminate(_)) => {
            warn!(
                "Coordination bucket validation did not finish ({site}): {}. The proxy boots \
                 (/_/ready shows coordination: unproven; the node stays ready for reads and \
                 passthrough writes): the lease, the reference lock, the encryption witness \
                 and the config sync upload refuse to write until a background probe proves \
                 the bucket",
                failure.describe_for_coordination(&boot.bucket)
            );
            start_coordination_reprobe(boot);
            None
        }
    }
}

/// Set once the background re-probe runs: the three boot sites may all see
/// an unknown verdict, and one probe loop is enough.
static REPROBE_STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Start the background re-probe of the coordination bucket, once per
/// process. It probes on the schedule of the encrypted-bucket re-check
/// (5 s, doubling to 60 s):
/// - proven: the shared profile cell is set and the task ends;
/// - `NonCas` twice in a row: the process shuts down gracefully with a
///   failure exit code ([`deltaglider_proxy::shutdown::request_exit`]),
///   so a supervisor sees it and the drain still runs;
/// - anything else, a refused write (`Misconfigured`) included: probe
///   again. A running node never exits on a refusal; it stays not ready
///   for what needs the bucket, and each change of verdict is logged.
///
/// Never a hard exit: that would skip the drain.
fn start_coordination_reprobe(boot: &CoordinationBoot) {
    use deltaglider_proxy::config_db_sync::{reprobe_step, ReprobeStep};
    if REPROBE_STARTED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let (profile, bucket, backend) = (
        boot.profile.clone(),
        boot.bucket.clone(),
        boot.backend.clone(),
    );
    spawn_supervised("coordination-reprobe", move || {
        let (profile, bucket, backend) = (profile.clone(), bucket.clone(), backend.clone());
        async move {
            let mut failures: u32 = 0;
            let mut noncas_streak: u32 = 0;
            let mut last_word = "";
            let mut since_log: u32 = 0;
            loop {
                failures = failures.saturating_add(1);
                let wait =
                    deltaglider_proxy::coordination::atomicity::unknown_recheck_delay(failures);
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {}
                    _ = deltaglider_proxy::shutdown::started() => return,
                }
                let verdict = match ConfigDbSync::build_client(&backend).await {
                    Ok(client) => {
                        deltaglider_proxy::config_db_sync::validate_coordination_bucket_with(
                            &client, &bucket,
                        )
                        .await
                    }
                    Err(e) => Err(
                        deltaglider_proxy::config_db_sync::CasValidationFailure::Indeterminate(
                            format!("client build failed: {e}"),
                        ),
                    ),
                };
                let word = deltaglider_proxy::config_db_sync::verdict_word(&verdict);
                since_log = since_log.saturating_add(1);
                if deltaglider_proxy::config_db_sync::reprobe_log_due(word != last_word, since_log)
                {
                    if let Err(failure) = &verdict {
                        warn!(
                            "Coordination bucket re-probe (config_sync_bucket '{bucket}'): \
                             verdict '{word}' (was '{}'): {}",
                            if last_word.is_empty() {
                                "none"
                            } else {
                                last_word
                            },
                            failure.describe_for_coordination(&bucket)
                        );
                    }
                    since_log = 0;
                }
                last_word = word;
                match reprobe_step(&verdict, noncas_streak) {
                    ReprobeStep::Proven => {
                        if let Ok(v) = &verdict {
                            profile.prove(v.profile());
                            deltaglider_proxy::coordination::if_match::record_for(
                                &backend,
                                v.profile(),
                            );
                        }
                        info!(
                            "Coordination bucket '{bucket}': conditional writes proven after \
                             boot; the coordination writers are open"
                        );
                        return;
                    }
                    ReprobeStep::Again { noncas_streak: n } => noncas_streak = n,
                    ReprobeStep::Shutdown => {
                        error!(
                            "FATAL: coordination bucket '{bucket}' does NOT enforce atomic \
                             conditional writes (two probes in a row, {word}). Shutting down; \
                             the exit code is 1"
                        );
                        deltaglider_proxy::shutdown::request_exit(1);
                        return;
                    }
                }
            }
        }
    });
}

/// Validate the coordination bucket of `config` (see [`CoordinationBoot`]).
pub async fn validate_coordination_once(config: &Config) -> CoordinationBoot {
    let backend = coordination_backend(config).clone();
    let bucket = config
        .config_sync_bucket
        .clone()
        .filter(|b| !b.is_empty())
        .unwrap_or_default();
    let profile = deltaglider_proxy::coordination::if_match::ProfileCell::default();
    let status = if bucket.is_empty() {
        Default::default()
    } else {
        deltaglider_proxy::coordination::CoordinationStatus::with_bucket(
            profile.clone(),
            config.tuning.iam_serve_unconfirmed,
        )
    };
    // Declarative IAM comes from the config file, not from the synced copy.
    if config.iam_mode == deltaglider_proxy::config_sections::IamMode::Declarative {
        status.confirm_iam();
    }
    let boot = CoordinationBoot {
        verdict: None,
        profile,
        status,
        bucket,
        backend,
    };
    if boot.bucket.is_empty() {
        return boot;
    }
    let client = match ConfigDbSync::build_client(&boot.backend).await {
        Ok(client) => client,
        Err(e) => {
            warn!(
                "Coordination bucket '{}': client build failed ({e}); not validated yet. \
                 The coordination writers refuse to write until a background probe proves it",
                boot.bucket
            );
            start_coordination_reprobe(&boot);
            return boot;
        }
    };
    let validation = deltaglider_proxy::config_db_sync::validate_coordination_bucket_at_boot(
        &client,
        &boot.bucket,
    )
    .await;
    if let Ok(v) = &validation {
        prove_coordination(&boot, v.profile());
    }
    // An unknown verdict starts the re-probe in `settle_coordination`, which
    // each boot site calls with it.
    CoordinationBoot {
        verdict: Some(validation),
        ..boot
    }
}

/// Build the job-plane leader lease, selecting the impl by whether a
/// CAS-capable coordination bucket is configured. Called BEFORE the schedulers
/// spawn so they receive a live handle.
///
/// - No `config_sync_bucket` → [`LocalLease`] (single-instance, node-local, no S3
///   traffic). "HA inactive".
/// - `config_sync_bucket` set → validate it enforces conditional writes
///   ([`ConfigDbSync::validate_coordination_bucket`], which CRASHES on a
///   silent-clobber backend). On success → [`S3Lease`] (real cross-node failover).
///   An unknown verdict builds the same lease, closed: it takes no lease until
///   the background re-probe proves the bucket.
///   If the bucket/client can't be built at all, LOG and fall back to
///   [`LocalLease`] rather than block startup (edge case E6 — never a SPOF).
///
/// It uses the boot's one validation (`boot.verdict`); it validates the bucket
/// itself only when that did not run.
pub async fn build_coordination_lease(
    config: &Config,
    jobs_db: &Arc<tokio::sync::Mutex<deltaglider_proxy::config_db::JobsDb>>,
    db_keys: &deltaglider_proxy::config_db::ConfigDbKeys,
    boot: &CoordinationBoot,
) -> (
    Arc<deltaglider_proxy::coordination::DynCoordinationLease<'static>>,
    Option<Arc<deltaglider_proxy::coordination::PeerControl>>,
) {
    use deltaglider_proxy::coordination::{
        durable_node_id, process_boot_ids, DynCoordinationLease, LocalLease, S3Lease,
    };

    let local = || {
        let lease = DynCoordinationLease::new_arc(LocalLease::new(jobs_db.clone()));
        (lease, None)
    };

    let sync_bucket = match &config.config_sync_bucket {
        Some(b) if !b.is_empty() => b.clone(),
        _ => {
            info!("Job-plane lease: node-local (single-instance; no coordination bucket)");
            return local();
        }
    };

    let node_id = durable_node_id(
        config_db_path()
            .parent()
            .unwrap_or_else(|| std::path::Path::new(".")),
    );

    // Build the coordination client + validate the bucket enforces CAS. The
    // validation CRASHES on a silent-clobber backend (data-loss trap).
    let sync = match ConfigDbSync::new(
        coordination_backend(config),
        sync_bucket.clone(),
        config
            .config_sync_object_key
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                deltaglider_proxy::config_db_sync::DEFAULT_CONFIG_SYNC_OBJECT_KEY.to_string()
            }),
        config_db_path(),
        db_keys.clone(),
    )
    .await
    {
        Ok(s) => s,
        Err(e) => {
            warn!(
                "Job-plane lease: coordination client for bucket '{sync_bucket}' failed to build \
                 ({e}) — node-local fallback (NOT cross-node HA)"
            );
            return local();
        }
    };

    let validation = match &boot.verdict {
        Some(done) => done.clone(),
        None => sync.validate_coordination_bucket().await,
    };
    // An unknown verdict boots with the lease closed: it writes only after
    // the shared profile cell is proven.
    settle_coordination(&validation, boot, "lease build");

    match ConfigDbSync::build_client(coordination_backend(config)).await {
        Ok(client) => {
            info!(
                "Job-plane lease: S3-CAS on bucket '{sync_bucket}' (cross-node failover, \
                 node_id={node_id})"
            );
            let boot_ids = process_boot_ids(
                config_db_path()
                    .parent()
                    .unwrap_or_else(|| std::path::Path::new(".")),
            );
            let peers = Arc::new(deltaglider_proxy::coordination::PeerControl::new(
                client.clone(),
                sync_bucket.clone(),
                node_id.clone(),
            ));
            peers.spawn(jobs_db.clone());
            let lease = DynCoordinationLease::new_arc(
                S3Lease::with_boot(client, sync_bucket, node_id, boot_ids)
                    .with_profile_cell(boot.profile.clone())
                    .after_pauses(jobs_db.lock().await.pauses_settled.clone()),
            );
            (lease, Some(peers))
        }
        Err(e) => {
            warn!("Job-plane lease: coordination client build failed ({e}) — node-local fallback");
            local()
        }
    }
}

/// Build the CROSS-INSTANCE reference lock (the mutex-shaped guard that closes
/// `B1`: concurrent same-deltaspace `reference.bin` writes from two nodes).
///
/// Gated exactly like the job-plane lease: no `config_sync_bucket` → `None`
/// (single-instance; the engine's in-process prefix mutex is the whole story,
/// zero S3 traffic). With a coordination bucket set, build a CAS client against
/// it and return an [`S3ReferenceLock`] over the shared profile cell
/// (`boot.profile`): the lock must know what the bucket enforces (`If-Match`
/// dialect, `If-Match` on DELETE) before it writes. Only a definitive verdict
/// (`NonCas`, `Misconfigured`) is fatal, and not HERE: the later gates ([`build_coordination_lease`],
/// `init_config_sync`, after the backend capability gate) exit on it. An
/// unknown verdict builds the lock CLOSED: every acquire fails with a
/// retryable error (a delta PUT answers `503 ServiceUnavailable`) until the
/// background re-probe proves the bucket. A client-build failure is non-fatal (`None`, warn):
/// same "never a SPOF" stance as the lease builder — a transient blip must not
/// wedge startup, and the single-writer routing contract still applies.
pub async fn build_reference_lock(
    config: &Config,
    boot: &CoordinationBoot,
) -> Option<Arc<deltaglider_proxy::coordination::DynReferenceLock<'static>>> {
    use deltaglider_proxy::coordination::{durable_node_id, DynReferenceLock, S3ReferenceLock};

    let sync_bucket = match &config.config_sync_bucket {
        Some(b) if !b.is_empty() => b.clone(),
        _ => {
            info!("Reference lock: in-process only (single-instance; no coordination bucket)");
            return None;
        }
    };
    let node_id = durable_node_id(
        config_db_path()
            .parent()
            .unwrap_or_else(|| std::path::Path::new(".")),
    );
    let ttl_secs: i64 = config.tuning.reference_lock_ttl_secs;
    let acquire_timeout_secs: u64 = config.tuning.reference_lock_acquire_timeout_secs;
    match ConfigDbSync::build_client(coordination_backend(config)).await {
        Ok(client) => {
            match &boot.verdict {
                Some(Err(e)) => warn!(
                    "Reference lock: coordination bucket not proven ({}); the lock refuses \
                     to write until a background probe proves it",
                    e.describe_for_coordination(&sync_bucket)
                ),
                None => warn!(
                    "Reference lock: coordination bucket not validated; the lock refuses to \
                     write until a background probe proves it"
                ),
                Some(Ok(_)) => {}
            }
            info!(
                "Reference lock: S3-CAS on bucket '{sync_bucket}' (cross-node reference.bin \
                 protection, node_id={node_id}, {})",
                match boot.profile.get() {
                    Some(p) => format!(
                        "If-Match {}, conditional DELETE {}",
                        p.if_match.label(),
                        if p.conditional_delete {
                            "enforced"
                        } else {
                            "not enforced: releases read first"
                        }
                    ),
                    None => "closed until the bucket is proven".to_string(),
                }
            );
            Some(DynReferenceLock::new_arc(
                S3ReferenceLock::new(client, sync_bucket, node_id)
                    .with_tunables(ttl_secs, acquire_timeout_secs)
                    .with_profile_cell(boot.profile.clone()),
            ))
        }
        Err(e) => {
            warn!(
                "Reference lock: coordination client build failed ({e}) — in-process fallback \
                 (relies on single-writer-per-deltaspace routing for cross-node safety)"
            );
            None
        }
    }
}

/// `DGP_ENCRYPTION_WITNESS_POLL_SECS` (default 30, at least 1).
pub fn encryption_witness_poll_interval() -> Duration {
    Duration::from_secs(deltaglider_proxy::config::tuning::current().encryption_witness_poll_secs)
}

/// Build the multi-instance encryption witness (issue #116 P3) and run its
/// first sync, before anything serves. No `config_sync_bucket` → `None`
/// (single instance: nothing to agree with). The gate starts CLOSED for the
/// buckets this node witnesses (the buckets it encrypts and its bucket
/// blocks) until a sync succeeds (owner decision: fail closed; other
/// buckets are not affected). A coordination client that cannot be built
/// gives a witness with status `unavailable`: the gate stays closed, and
/// each apply judges the new config, so buckets added later are covered.
pub async fn build_encryption_witness(
    config: &Config,
    boot: &CoordinationBoot,
    gate: Arc<deltaglider_proxy::storage::WitnessGate>,
    db_keys: &deltaglider_proxy::config_db::ConfigDbKeys,
) -> Option<Arc<deltaglider_proxy::coordination::EncryptionWitness>> {
    use deltaglider_proxy::coordination::{durable_node_id, EncryptionWitness};
    let sync_bucket = config
        .config_sync_bucket
        .as_ref()
        .filter(|b| !b.is_empty())?
        .clone();
    let poll = encryption_witness_poll_interval();
    let client = match (
        &boot.verdict,
        ConfigDbSync::build_client(coordination_backend(config)).await,
    ) {
        (
            Some(Err(
                e @ (deltaglider_proxy::config_db_sync::CasValidationFailure::NonCas
                | deltaglider_proxy::config_db_sync::CasValidationFailure::Misconfigured {
                    ..
                }),
            )),
            _,
        ) => Err(format!(
            "the coordination bucket failed validation ({})",
            e.describe_for_coordination(&sync_bucket)
        )),
        (_, Err(e)) => Err(format!("the coordination client could not be built ({e})")),
        (_, Ok(c)) => Ok(c),
    };
    let client = match client {
        Ok(c) => Some(c),
        Err(e) => {
            error!(
                "Encryption witness UNAVAILABLE: {e}. The buckets whose encryption the \
                 instances must agree on REFUSE WRITES until a restart with a working \
                 coordination bucket"
            );
            None
        }
    };
    let dir = config_db_path()
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."))
        .to_path_buf();
    let witness = Arc::new(
        EncryptionWitness::new(
            client,
            sync_bucket.clone(),
            durable_node_id(&dir),
            poll,
            gate,
            config,
            Some(&dir),
            db_keys,
        )
        .with_profile_cell(boot.profile.clone()),
    );
    if witness.status().status == "unavailable" {
        return Some(witness);
    }
    let mut last = Ok(());
    for attempt in 0..3 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        last = witness.sync(config).await;
        if last.is_ok() {
            break;
        }
    }
    match last {
        Ok(()) => info!(
            "Encryption witness: on bucket '{sync_bucket}' ({})",
            witness.status().status
        ),
        Err(e) => error!(
            "Encryption witness: first sync on bucket '{sync_bucket}' failed ({e}); the \
             witnessed buckets refuse writes until a sync succeeds (the poller tries again)"
        ),
    }
    Some(witness)
}

/// Initialize config DB S3 sync if DGP_CONFIG_SYNC_BUCKET is set.
/// On startup: downloads from S3 if newer, reopens the DB, and rebuilds IAM index.
#[allow(clippy::too_many_arguments)]
pub async fn init_config_sync(
    config: &Config,
    db_keys: &deltaglider_proxy::config_db::ConfigDbKeys,
    config_db: &Option<Arc<tokio::sync::Mutex<deltaglider_proxy::config_db::ConfigDb>>>,
    iam_state: &SharedIamState,
    external_auth: &Option<Arc<deltaglider_proxy::iam::external_auth::ExternalAuthManager>>,
    sessions: &Arc<deltaglider_proxy::session::SessionStore>,
    boot: &CoordinationBoot,
    jobs_db: &Option<Arc<tokio::sync::Mutex<deltaglider_proxy::config_db::JobsDb>>>,
) -> Option<Arc<ConfigDbSync>> {
    let sync_bucket = match &config.config_sync_bucket {
        Some(b) if !b.is_empty() => b.clone(),
        _ => {
            info!("Config DB S3 sync: disabled (set config_sync_bucket in the config file or DGP_CONFIG_SYNC_BUCKET env var)");
            return None;
        }
    };

    let db_file = config_db_path();

    let object_key = config
        .config_sync_object_key
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            deltaglider_proxy::config_db_sync::DEFAULT_CONFIG_SYNC_OBJECT_KEY.to_string()
        });

    let build = || async {
        ConfigDbSync::new(
            coordination_backend(config),
            sync_bucket.clone(),
            object_key.clone(),
            db_file.clone(),
            db_keys.clone(),
        )
        .await
        .map(|s| {
            Arc::new(
                s.with_profile_cell(boot.profile.clone())
                    .with_status(boot.status.clone())
                    .with_jobs_db(jobs_db.clone()),
            )
        })
    };
    let sync = match build().await {
        Ok(s) => s,
        Err(e) => {
            // The client build makes no request: its errors come from the
            // config (a filesystem backend, no static keys, a refused
            // endpoint), and a retry would repeat them. There is no sync to
            // confirm against, as when `config_sync_bucket` is unset: the
            // local IAM database is the only copy, so it is served.
            boot.status.confirm_iam();
            warn!(
                "Config DB S3 sync: failed to initialize: {e}. The sync is OFF: fix the \
                 backend of `config_sync_bucket` ({sync_bucket}) and restart. The local IAM \
                 database is served meanwhile."
            );
            return None;
        }
    };

    info!("Config DB S3 sync: enabled (bucket={})", sync_bucket);
    sync.seed_generation_floor(config_db).await;

    // Boot gate: PROVE the coordination bucket enforces atomic conditional
    // writes before any HA feature (leases, single-writer locks) hinges on it.
    // A silent-clobber bucket is a data-loss trap — crash rather than run unsafe.
    // Skips itself on the fast path when a fresh witness from a prior boot
    // exists; the boot's one validation (`check`) is reused when it ran.
    let validation = match &boot.verdict {
        Some(done) => done.clone(),
        None => sync.validate_coordination_bucket().await,
    };
    match settle_coordination(&validation, boot, "config sync") {
        Some(deltaglider_proxy::config_db_sync::CoordinationValidation::CachedWitness {
            validated_at_unix,
            validated_by,
            ..
        }) => info!(
            "Coordination bucket '{}': conditional-write support confirmed (cached witness, validated at unix={} by {})",
            sync_bucket, validated_at_unix, validated_by
        ),
        Some(deltaglider_proxy::config_db_sync::CoordinationValidation::Probed { .. }) => info!(
            "Coordination bucket '{}': conditional-write support PROBED and confirmed (witness written)",
            sync_bucket
        ),
        None => {}
    }

    // An upload parked before the restart goes FIRST: downloading would merge
    // the remote copy over the local change it carries.
    if sync.take_needs_upload() {
        match deltaglider_proxy::config_db_sync::upload_with_reconcile(
            &sync,
            config_db,
            db_keys.primary.expose(),
            iam_state,
            external_auth,
            Some(sessions),
            "startup flush",
        )
        .await
        {
            Ok(()) => info!("Config DB S3 sync: parked upload flushed at startup"),
            Err(e) => warn!("Config DB S3 sync: parked upload flush failed (stays parked): {e}"),
        }
        return Some(sync);
    }

    // Try to download a newer version from S3
    match deltaglider_proxy::config_db_sync::pull_and_merge(
        &sync,
        config_db,
        db_keys.primary.expose(),
        iam_state,
        external_auth,
        Some(sessions),
        "startup",
    )
    .await
    {
        Ok(Some(_)) => {}
        Ok(None) => {
            info!("Config DB S3 sync: local copy is current");
        }
        Err(e) => {
            warn!("Config DB S3 sync: startup download failed: {}", e);
        }
    }
    // A synced copy under an old key (rotation) merged above and
    // queued its re-upload: do it now, not at the first poll tick, so the
    // bucket leaves the old key while the peers still accept it.
    if sync.take_needs_upload() {
        match deltaglider_proxy::config_db_sync::upload_with_reconcile(
            &sync,
            config_db,
            db_keys.primary.expose(),
            iam_state,
            external_auth,
            Some(sessions),
            "startup re-encrypt",
        )
        .await
        {
            Ok(()) => info!("Config DB S3 sync: synced copy re-encrypted with the config DB key"),
            Err(e) => warn!("Config DB S3 sync: re-encrypt upload failed (stays parked): {e}"),
        }
    }

    Some(sync)
}

// ---- end coordination boot ----

/// Spawn periodic config DB S3 sync poll (every 5 minutes).
#[allow(clippy::too_many_arguments)]
pub fn spawn_config_sync_poll(
    sync: Arc<ConfigDbSync>,
    config_db: &Option<Arc<tokio::sync::Mutex<deltaglider_proxy::config_db::ConfigDb>>>,
    iam_state: &SharedIamState,
    external_auth: &Option<Arc<deltaglider_proxy::iam::external_auth::ExternalAuthManager>>,
    sessions: &Arc<deltaglider_proxy::session::SessionStore>,
    db_key: &deltaglider_proxy::config_db::DbSecret,
) {
    let db_arc = config_db.clone();
    let iam = iam_state.clone();
    let ext_auth = external_auth.clone();
    let sessions = sessions.clone();
    let db_key = db_key.clone();

    spawn_supervised("config-sync-poll", move || {
        let sync = sync.clone();
        let db_arc = db_arc.clone();
        let iam = iam.clone();
        let ext_auth = ext_auth.clone();
        let sessions = sessions.clone();
        let db_key = db_key.clone();
        async move {
            deltaglider_proxy::config_db_sync::run_poll_loop(
                sync,
                db_arc,
                db_key.expose().to_string(),
                iam,
                ext_auth,
                sessions,
            )
            .await;
        }
    });
}

/// The operator-facing text of a failed bind of `addr` (pure).
pub fn listen_error_message(addr: &std::net::SocketAddr, e: &std::io::Error) -> String {
    let hint = match e.kind() {
        std::io::ErrorKind::AddrInUse => {
            ". Another process listens on this address: stop it, or set listen_addr / \
             DGP_LISTEN_ADDR to a free one"
        }
        std::io::ErrorKind::PermissionDenied => {
            ". This user may not bind this address (a port below 1024 needs extra rights): use \
             a higher port"
        }
        std::io::ErrorKind::AddrNotAvailable => {
            ". This address does not belong to this host: check listen_addr / DGP_LISTEN_ADDR"
        }
        _ => "",
    };
    format!("cannot listen on {addr}: {e}{hint}")
}

/// Bind the S3 + admin listener. Called BEFORE any background worker starts:
/// a boot that cannot serve must not have run a job.
pub async fn bind_listener(addr: std::net::SocketAddr) -> Result<tokio::net::TcpListener, String> {
    tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| listen_error_message(&addr, &e))
}

/// What the boot claims before anything else runs (see [`claim_environment`]).
pub struct ClaimedEnvironment {
    /// The state directory lock. The caller keeps it until the process exits.
    pub state_lock: deltaglider_proxy::data_dir_lock::DataDirLock,
    pub listener: tokio::net::TcpListener,
    pub rustls_config: Option<axum_server::tls_rustls::RustlsConfig>,
    /// The admin bootstrap password hash (made and stored if needed).
    pub admin_password_hash: String,
}

/// The boot log line of the effective limits and the warnings of the
/// derivation (never fatal). Quiet when the spool has no boot facts.
fn log_effective_limits(config: &Config, spool: &deltaglider_proxy::deltaglider::spool::SpoolDir) {
    let Some(resolved) = &config.tuning.limits else {
        return;
    };
    info!(
        "[limits] {} (free space measured once, at boot; a restart measures again)",
        resolved.effective.boot_line(&resolved.dir)
    );
    debug_assert_eq!(resolved.effective.spool_budget, spool.max_bytes());
    for w in resolved.warning_messages() {
        warn!("[limits] {w}");
    }
}

/// THE first step of a boot: everything that can stop it for an environment
/// reason. It runs before the first background worker spawns and before any
/// backend write, so a boot that cannot serve never ran a job or changed the
/// config. In order: the state directory lock (waits up to
/// `DGP_STATE_LOCK_WAIT_SECS` for an old process), the spool, the listener,
/// TLS, the bootstrap password hash, the xdelta3 CLI. Every failure exits
/// through [`exit_with_boot_error`]. Source guard:
/// `the_environment_is_claimed_before_the_first_worker_spawns`.
pub async fn claim_environment(config: &mut Config) -> ClaimedEnvironment {
    let db_path = deltaglider_proxy::config_db::config_db_path();
    let dir = db_path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    let wait = Duration::from_secs(config.tuning.state_lock_wait_secs);
    // The lock wait sleeps: keep it off the async worker threads. A SIGTERM
    // or Ctrl+C ends it at once: no handler exists before `shutdown_signal`,
    // and as PID 1 (a container) the default action does not apply.
    let state_lock = {
        let dir = dir.to_path_buf();
        let acquire = tokio::task::spawn_blocking(move || {
            deltaglider_proxy::data_dir_lock::acquire(&dir, wait, || {
                tracing::warn!(
                    "another process holds the state directory lock; waiting up to {} s for it \
                     to stop (DGP_STATE_LOCK_WAIT_SECS)",
                    wait.as_secs()
                )
            })
        });
        let outcome = tokio::select! {
            outcome = acquire => outcome,
            name = termination_signal() => exit_with_boot_error(&format!(
                "received {name} while it waited for the state directory lock; stopping"
            )),
        };
        match outcome {
            Ok(Ok(lock)) => lock,
            Ok(Err(e)) => exit_with_boot_error(&e),
            Err(e) => exit_with_boot_error(&format!("the state directory lock task failed: {e}")),
        }
    };
    // The spool sweeps its directory, then measures the disk: the limits of
    // this process derive from that one measure (`config::limits`).
    let mut data_roots = config.filesystem_roots();
    data_roots.push(dir.to_path_buf());
    let spool = match deltaglider_proxy::deltaglider::spool::SpoolDir::claim_shared(&data_roots) {
        Ok(spool) => spool,
        Err(e) => exit_with_boot_error(&e.to_string()),
    };
    config.resolve_limits();
    log_effective_limits(config, &spool);
    let listener = match bind_listener(config.listen_addr).await {
        Ok(l) => l,
        Err(e) => exit_with_boot_error(&e),
    };
    let rustls_config = match init_tls(config).await {
        Ok(c) => c,
        Err(e) => exit_with_boot_error(&e.to_string()),
    };
    let admin_password_hash = match config.ensure_bootstrap_password_hash() {
        Ok(hash) => hash,
        Err(e) => exit_with_boot_error(&e),
    };
    if !deltaglider_proxy::deltaglider::DeltaCodec::new(1).is_cli_available() {
        exit_with_boot_error("xdelta3 CLI not found. Install xdelta3 before starting the proxy.");
    }
    ClaimedEnvironment {
        state_lock,
        listener,
        rustls_config,
        admin_password_hash,
    }
}

/// Stale temp files of killed writes (F22): one background walk per
/// filesystem data root, off the boot path. Age-based (`STALE_TEMP_MAX_AGE`):
/// the state lock does not cover the data root, so a file that anyone may
/// still write is never removed. Source guard:
/// `the_boot_sweeps_stale_temp_files_in_the_background`.
pub fn spawn_stale_temp_sweeps(config: &Config) {
    for root in config.filesystem_roots() {
        tokio::task::spawn_blocking(move || {
            let removed = deltaglider_proxy::storage::sweep_stale_temp_files(
                &root,
                deltaglider_proxy::storage::STALE_TEMP_MAX_AGE,
            );
            if removed > 0 {
                info!(
                    "Swept {removed} stale temp file(s) of killed writes from {}",
                    root.display()
                );
            }
        });
    }
}

/// Print a fatal boot error (Display text, never Debug) and exit.
pub fn exit_with_boot_error(message: &str) -> ! {
    tracing::error!("FATAL: {message}");
    std::process::exit(1);
}

/// Build TLS config if enabled in config.
pub async fn init_tls(
    config: &Config,
) -> Result<Option<axum_server::tls_rustls::RustlsConfig>, Box<dyn std::error::Error>> {
    if config.tls_enabled() {
        let tls_cfg = config
            .tls
            .as_ref()
            .expect("tls_enabled() implies tls config is Some");
        let rc = deltaglider_proxy::tls::build_rustls_config(tls_cfg).await?;
        deltaglider_proxy::tls::set_listener_tls(true);
        if tls_cfg.cert_path.is_some() {
            info!("  TLS: enabled (user-provided certificate)");
        } else {
            warn!("  TLS: enabled (auto-generated self-signed certificate)");
        }
        Ok(Some(rc))
    } else {
        Ok(None)
    }
}

// ---------------------------------------------------------------------------
// Utilities
// ---------------------------------------------------------------------------

/// Spawn a background task that runs `f` every `interval`.
///
/// For closures that are trivial (atomics, small-map retains) only — the
/// closure runs INLINE on a Tokio worker. Anything that touches the
/// filesystem or walks a large collection belongs in
/// [`spawn_periodic_blocking`] instead, or it stalls request handling
/// for the duration of the tick's work (#86).
///
/// Supervised: a panicking tick restarts the loop after a backoff.
pub fn spawn_periodic(
    name: &'static str,
    interval: Duration,
    f: impl Fn() + Send + Sync + 'static,
) {
    let f = Arc::new(f);
    spawn_supervised(name, move || {
        let f = Arc::clone(&f);
        async move {
            let mut tick = tokio::time::interval(interval);
            loop {
                tick.tick().await;
                f();
            }
        }
    });
}

/// Like [`spawn_periodic`], but each tick's work runs on the blocking
/// pool via `spawn_blocking` — a filesystem sweep or a large-collection
/// walk never occupies a Tokio worker (#86: the multipart relay sweep
/// and the replay-cache retain produced interval-aligned P99 spikes).
/// Awaiting the join also serialises ticks, so a long job cannot
/// overlap itself; the next tick fires after the current one finishes.
///
/// `f` is stored in an `Arc` (not a `Mutex`): a panic inside the closure
/// unwinds through `spawn_blocking` and is reported as a `JoinError`,
/// after which the next tick still runs — no lock can be poisoned, so the
/// sweep can never be permanently disabled by one bad tick.
pub fn spawn_periodic_blocking(
    name: &'static str,
    interval: Duration,
    f: impl Fn() + Send + Sync + 'static,
) {
    let f = Arc::new(f);
    spawn_supervised(name, move || {
        let f = Arc::clone(&f);
        async move {
            let mut tick = tokio::time::interval(interval);
            loop {
                tick.tick().await;
                let f = Arc::clone(&f);
                if let Err(e) = tokio::task::spawn_blocking(move || f()).await {
                    deltaglider_proxy::background::BACKGROUND_TASK_PANICS
                        .with_label_values(&[name])
                        .inc();
                    tracing::error!(task = name, "periodic blocking task failed: {}", e);
                }
            }
        }
    });
}

/// Resolves with the name of the first termination signal (Ctrl+C or SIGTERM).
async fn termination_signal() -> &'static str {
    let ctrl_c = async {
        signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        signal::unix::signal(signal::unix::SignalKind::terminate())
            .expect("failed to install signal handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => "Ctrl+C",
        _ = terminate => "SIGTERM",
    }
}

/// Handle shutdown signals (SIGINT, SIGTERM)
pub async fn shutdown_signal() {
    tokio::select! {
        name = termination_signal() => {
            warn!("Received {name}, initiating graceful shutdown...");
        }
        // The process asked for it (`shutdown::request_exit`).
        _ = deltaglider_proxy::shutdown::started() => {
            warn!("Shutdown requested by the process, draining...");
        }
    }
    // BEFORE the drain and the runtime teardown: background jobs must see it
    // before any teardown-caused error reaches them.
    deltaglider_proxy::shutdown::begin();
    // A second signal ends the wait for background work (`shutdown::hurry`).
    tokio::spawn(async {
        let name = termination_signal().await;
        warn!("Received {name} again, not waiting for background work...");
        deltaglider_proxy::shutdown::hurry();
    });
}

// ─────────────────────────────────────────────────────────────────────
// Unit tests for pure-function startup helpers.
//
// `src/startup.rs` (~650 LOC) had zero unit tests at the time of the
// QA audit. Most of the file is glue that spawns tasks / opens files /
// binds listeners — hard to unit-test — but a handful of helpers are
// genuinely pure-input → pure-output and deserve regression coverage.
// The ones covered below are called from main.rs on every boot; a bug
// here is a boot-path regression that nothing else would catch.
// ─────────────────────────────────────────────────────────────────────
/// Buckets that the boot scans at once.
const BOOT_SCANS_AT_ONCE: usize = 4;

/// Issue #120: an admin apply that turns on encryption over a bucket's
/// plaintext history opens a conversion window and starts the re-encrypt
/// job; a restart from an edited file (operator, Helm, GitOps) does the
/// same here. In the background (boot does not wait), scan each bucket
/// that encrypts with a proxy key and has no open conversion window. A
/// bucket that this proxy never encrypted, whose whole listing holds
/// plaintext and nothing sealed, with no key claim and no marker, starts
/// its conversion
/// (`maintenance::conversion::start_at_boot`); any other refused object
/// is a warning that names it and the request that converts it.
pub(crate) fn spawn_plaintext_refusal_check(state: &Arc<AppState>, config: &Config) {
    const SAMPLE: u64 = 100;
    let state = state.clone();
    let config = config.clone();
    tokio::spawn(async move {
        let engine = state.engine.load_full();
        let rows = match engine.list_bucket_origins().await {
            Ok(b) => b,
            Err(e) => {
                warn!("plaintext check: the bucket list failed: {e}");
                return;
            }
        };
        // Each bucket with the encryption of the backend that holds it.
        let places: Vec<_> = rows
            .iter()
            .filter_map(|row| deltaglider_proxy::config::BucketPlace::listed(&config, row))
            .filter(|place| {
                config.encryption_of(place).is_some_and(|e| {
                    matches!(
                        e.config,
                        deltaglider_proxy::config::BackendEncryptionConfig::Aes256GcmProxy { .. }
                    )
                })
            })
            .collect();
        use deltaglider_proxy::maintenance::conversion::{start_at_boot, BootConversion};
        use futures::StreamExt;
        // A few buckets at a time: each scan sends one HEAD per object.
        let (state, config, engine) = (&state, &config, &engine);
        futures::stream::iter(&places)
            .for_each_concurrent(BOOT_SCANS_AT_ONCE, |listed| async move {
                let bucket = listed.bucket();
                // The router's answer now, not the listing's tie-break.
                let place = match deltaglider_proxy::config::BucketPlace::resolve(
                    engine.storage(),
                    config,
                    bucket,
                )
                .await
                {
                    Ok(p)
                        if (p.backend(), p.real_bucket())
                            == (listed.backend(), listed.real_bucket()) =>
                    {
                        p
                    }
                    Ok(p) => {
                        warn!(
                            "plaintext check of bucket '{bucket}' skipped: it is listed on \
                             backend '{}' but the router answers backend '{}'",
                            listed.backend(),
                            p.backend()
                        );
                        return;
                    }
                    Err(e) => {
                        warn!("plaintext check of bucket '{bucket}' skipped: {e}");
                        return;
                    }
                };
                let place = &place;
                match start_at_boot(state, config, place, SAMPLE).await {
                    Ok(BootConversion::WindowOpen | BootConversion::NoPlaintext) => {}
                    Ok(BootConversion::Started { run, job_id }) => info!(
                        "bucket '{bucket}' encrypts with a proxy key and holds plaintext history: \
                     the boot opened its conversion window (run {}) and queued the re-encrypt \
                     job maintenance:{job_id}; clients read the history until the job ends",
                        hex::encode(run)
                    ),
                    Ok(BootConversion::NoAtomicWrites { key, why }) => {
                        warn!("{}", boot_conversion_advice(bucket, &key, &why, true))
                    }
                    Ok(BootConversion::Refused { key, why }) => {
                        // A bucket on a backend without atomic writes cannot be
                        // converted, whatever stopped the boot: the advice is the
                        // way out, never a re-encrypt that the backend refuses.
                        let non_atomic = state
                            .atomic_write_block(bucket)
                            .await
                            .is_some_and(|b| b.is_read_only());
                        warn!("{}", boot_conversion_advice(bucket, &key, &why, non_atomic))
                    }
                    Err(e) => warn!("plaintext check of bucket '{bucket}' failed: {e}"),
                }
            })
            .await;
    });
}

/// Pure: the boot warning of an encrypted bucket that holds plaintext
/// objects which the boot did not convert (`why`). On a backend without
/// atomic writes (`non_atomic`) no re-encrypt job can run, so the advice is
/// a migrate job to a backend with them; elsewhere, the re-encrypt job with
/// a conversion window.
fn boot_conversion_advice(bucket: &str, key: &str, why: &str, non_atomic: bool) -> String {
    let head = format!(
        "bucket '{bucket}' encrypts with a proxy key, but holds objects that are not encrypted \
         (for example '{key}'): every read of them fails with 500. The boot did not convert it: \
         {why}."
    );
    if non_atomic {
        format!(
            "{head} Its backend has no atomic writes, so the bucket is read-only and no \
             conversion can run there. Move it to a backend with atomic writes: start a migrate \
             job with Migrate on the bucket card. See {}",
            deltaglider_proxy::coordination::capability::CAPABILITY_DOC_URL
        )
    } else {
        format!(
            "{head} Convert them: start a re-encrypt job with a conversion window on the bucket \
             card (the history stays readable)"
        )
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_bind_error_names_the_address_and_says_what_to_do() {
        let addr: std::net::SocketAddr = "127.0.0.1:9000".parse().unwrap();
        for (kind, needle) in [
            (std::io::ErrorKind::AddrInUse, "Another process listens"),
            (std::io::ErrorKind::PermissionDenied, "below 1024"),
            (std::io::ErrorKind::AddrNotAvailable, "does not belong"),
            (std::io::ErrorKind::Other, "cannot listen on 127.0.0.1:9000"),
        ] {
            let text = super::listen_error_message(&addr, &std::io::Error::from(kind));
            assert!(text.contains("127.0.0.1:9000"), "{text}");
            assert!(text.contains(needle), "{text}");
            assert!(!text.contains("Os {"), "{text}");
        }
    }

    use super::*;
    use deltaglider_proxy::config::Config;

    /// The state directory lock of the directory that holds `db_file`.
    /// Leaked on purpose: a test lives for its tempdir only.
    fn lock_of(
        db_file: &std::path::Path,
    ) -> &'static deltaglider_proxy::data_dir_lock::DataDirLock {
        Box::leak(Box::new(
            deltaglider_proxy::data_dir_lock::acquire(
                db_file.parent().unwrap(),
                Duration::ZERO,
                || {},
            )
            .unwrap(),
        ))
    }

    /// On a backend without atomic writes the boot advice is a migrate job,
    /// never the re-encrypt job that the backend refuses.
    #[test]
    fn the_boot_advice_on_a_non_atomic_backend_is_a_migrate() {
        let a = boot_conversion_advice("db-archive", "k.txt", "no atomic writes", true);
        assert!(a.contains("migrate job") && a.contains("read-only"), "{a}");
        assert!(!a.contains("re-encrypt"), "{a}");
        let b = boot_conversion_advice("db-archive", "k.txt", "a key claim", false);
        assert!(
            b.contains("re-encrypt job") && !b.contains("migrate"),
            "{b}"
        );
    }

    /// Open access still checks the signature of a signed request, with
    /// the access key as the secret. The banner says so, and names the
    /// error that any other key pair gets.
    #[test]
    fn open_access_banner_says_signed_requests_need_key_equal_to_secret() {
        let text = OPEN_ACCESS_BANNER.join("\n");
        assert!(text.contains("DISABLED (`authentication: none`)"), "{text}");
        assert!(text.contains("still checks the signature"), "{text}");
        assert!(
            text.contains("secret key equal to the access key"),
            "{text}"
        );
        assert!(text.contains("403 SignatureDoesNotMatch"), "{text}");
    }

    /// A command-line flag wins over the file default: `--verbose` used to
    /// last only until the config loaded, because the file level (always
    /// set, by default) replaced it.
    #[test]
    fn verbose_wins_over_the_file_default_only() {
        use deltaglider_proxy::config::DEFAULT_LOG_LEVEL;
        let spec = |rust_log: Option<&str>, dgp: Option<&str>, file: &str, verbose: bool| {
            effective_log_spec(
                rust_log.map(str::to_string),
                dgp.map(str::to_string),
                file,
                verbose,
            )
        };
        assert_eq!(
            spec(None, None, DEFAULT_LOG_LEVEL, false),
            DEFAULT_LOG_LEVEL
        );
        assert_eq!(spec(None, None, DEFAULT_LOG_LEVEL, true), VERBOSE_LOG_LEVEL);
        assert_eq!(spec(None, None, "warn", true), "warn", "a file level wins");
        assert_eq!(spec(None, None, "warn", false), "warn");
        assert_eq!(spec(None, Some("error"), DEFAULT_LOG_LEVEL, true), "error");
        assert_eq!(spec(Some("debug"), Some("error"), "warn", true), "debug");
    }

    /// A DB file moves with its side files, and a stale side file at the
    /// target is removed, never applied to the moved file.
    #[test]
    fn rename_db_files_moves_the_side_files() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("deltaglider_config.db");
        let to = dir.path().join("deltaglider_config.db.bak");
        std::fs::write(&from, b"db").unwrap();
        std::fs::write(side_file(&from, "-journal"), b"journal").unwrap();
        std::fs::write(side_file(&to, "-wal"), b"stale").unwrap();
        rename_db_files(&from, &to).unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), b"db");
        assert_eq!(
            std::fs::read(side_file(&to, "-journal")).unwrap(),
            b"journal"
        );
        assert!(!side_file(&to, "-wal").exists(), "a stale side file stays");
        assert!(!from.exists() && !side_file(&from, "-journal").exists());
        // Never over an existing file.
        std::fs::write(&from, b"other").unwrap();
        assert!(rename_db_files(&from, &to).is_err());
        assert_eq!(std::fs::read(&to).unwrap(), b"db");
    }

    /// A side file that fails to move rolls the whole move back.
    #[test]
    fn rename_db_files_is_all_or_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("deltaglider_config.db");
        let to = dir.path().join("deltaglider_config.db.bak");
        std::fs::write(&from, b"db").unwrap();
        std::fs::write(side_file(&from, "-journal"), b"journal").unwrap();
        // A directory never renames onto a non-directory: the `-wal` step fails.
        std::fs::create_dir(side_file(&from, "-wal")).unwrap();
        std::fs::write(side_file(&from, "-wal").join("x"), b"x").unwrap();
        std::os::unix::fs::symlink(dir.path().join("nowhere"), side_file(&to, "-wal")).unwrap();
        assert!(rename_db_files(&from, &to).is_err());
        assert_eq!(std::fs::read(&from).unwrap(), b"db");
        assert_eq!(
            std::fs::read(side_file(&from, "-journal")).unwrap(),
            b"journal"
        );
        assert!(!to.exists() && !side_file(&to, "-journal").exists());
    }

    /// The park writes its record before the backup exists, and the marked
    /// placeholder lands in place; a stale temp is replaced.
    #[test]
    fn the_park_ties_the_placeholder_to_its_backup() {
        use deltaglider_proxy::config_db::recovery::{file_salt, park_record_path};
        let dir = tempfile::tempdir().unwrap();
        let db_file = dir.path().join("deltaglider_config.db");
        let key = "primary-key-0123456789abcdef0123456789";
        drop(
            deltaglider_proxy::config_db::ConfigDb::open_or_create(
                &db_file,
                "original-key-0123456789abcdef0123456789",
            )
            .unwrap(),
        );
        let original = file_salt(&db_file).unwrap();
        std::fs::write(placeholder_tmp_path(&db_file), b"junk").unwrap();
        let db = park_live_db(&db_file, key).unwrap();
        assert!(db.is_placeholder().unwrap());
        assert!(!placeholder_tmp_path(&db_file).exists());
        assert!(park_record_path(&db_file).exists());
        assert_eq!(file_salt(&db_file.with_extension("db.bak")), Some(original));
        assert!(same_park(&db_file));
    }

    /// A stop between the two renames of the park: the next start puts the
    /// placeholder that the record names in place, and nothing else.
    #[test]
    fn an_interrupted_park_is_finished_only_for_its_own_placeholder() {
        use deltaglider_proxy::config_db::{recovery::write_park_record, ConfigDb};
        let dir = tempfile::tempdir().unwrap();
        let db_file = dir.path().join("deltaglider_config.db");
        let tmp = placeholder_tmp_path(&db_file);
        drop(
            ConfigDb::open_or_create(&db_file, "original-key-0123456789abcdef0123456789").unwrap(),
        );
        drop(ConfigDb::open_or_create(&tmp, "primary-key-0123456789abcdef0123456789").unwrap());
        write_park_record(&db_file, &db_file, &tmp).unwrap();
        rename_db_files(&db_file, &db_file.with_extension("db.bak")).unwrap();
        // Another temp file than the one the record names: left alone.
        let other = dir.path().join("other.db");
        drop(ConfigDb::open_or_create(&other, "primary-key-0123456789abcdef0123456789").unwrap());
        std::fs::rename(&tmp, dir.path().join("kept.db")).unwrap();
        std::fs::rename(&other, &tmp).unwrap();
        finish_interrupted_park(&db_file);
        assert!(!db_file.exists());
        std::fs::remove_file(&tmp).unwrap();
        std::fs::rename(dir.path().join("kept.db"), &tmp).unwrap();
        finish_interrupted_park(&db_file);
        assert!(db_file.exists() && !tmp.exists());
        assert!(same_park(&db_file));
    }

    /// Only a missing file is `Absent`; a zero-byte file is `Empty`.
    #[test]
    fn probe_backup_reads_each_state() {
        use deltaglider_proxy::config_db::{ConfigDb, ConfigDbKeys, FallbackKind};
        let dir = tempfile::tempdir().unwrap();
        let bak = dir.path().join("deltaglider_config.db.bak");
        let good = "good-config-db-key-0123456789abcdef0123456789";
        let other = "other-config-db-key-0123456789abcdef012345678";
        let keys = ConfigDbKeys::primary_only(other);
        assert_eq!(probe_backup(&bak, &keys), Backup::Absent);
        std::fs::write(&bak, b"").unwrap();
        assert_eq!(probe_backup(&bak, &keys), Backup::Empty);
        std::fs::remove_file(&bak).unwrap();
        // A DB with no IAM rows still opens.
        let db = ConfigDb::open_or_create(&bak, good).unwrap();
        assert_eq!(probe_backup(&bak, &keys), Backup::Unusable);
        let staged = keys.with_fallback(FallbackKind::RecoveryKey, good);
        assert_eq!(probe_backup(&bak, &staged), Backup::Opens { iam_rows: 0 });
        // The rows are counted with the key that opens it.
        db.iam_write(
            &deltaglider_proxy::config_db::WriteActor::unattended(
                deltaglider_proxy::config_db::Unattended::Boot,
            ),
            |tx| tx.create_user("alice", "AKALICE1", "s", true, &[]),
        )
        .unwrap();
        drop(db);
        assert_eq!(probe_backup(&bak, &staged), Backup::Opens { iam_rows: 1 });
        assert_eq!(
            probe_backup(&bak, &ConfigDbKeys::primary_only(good)),
            Backup::Opens { iam_rows: 1 }
        );
        // A schema from a newer binary is never promoted.
        {
            let conn = deltaglider_proxy::sqlite_open::open(&bak).unwrap();
            conn.pragma_update(None, "key", good).unwrap();
            conn.pragma_update(None, "user_version", 999).unwrap();
        }
        assert_eq!(
            probe_backup(&bak, &ConfigDbKeys::primary_only(good)),
            Backup::Unusable
        );
    }

    /// An earlier `.db.discarded` is never overwritten.
    #[test]
    fn discarded_path_never_reuses_a_name() {
        let dir = tempfile::tempdir().unwrap();
        let db_file = dir.path().join("deltaglider_config.db");
        assert_eq!(
            discarded_path(&db_file),
            db_file.with_extension("db.discarded")
        );
        std::fs::write(db_file.with_extension("db.discarded"), b"x").unwrap();
        std::fs::write(db_file.with_extension("db.discarded-1"), b"x").unwrap();
        assert_eq!(
            discarded_path(&db_file),
            db_file.with_extension("db.discarded-2")
        );
    }

    /// The staged recovery key joins the keyring only without a sync bucket.
    #[test]
    fn a_staged_recovery_key_is_a_fallback_only_without_sync() {
        use deltaglider_proxy::config_db::{key::stage_recovery_key, ConfigDbKeys, FallbackKind};
        let dir = tempfile::tempdir().unwrap();
        let db_file = dir.path().join("deltaglider_config.db");
        let keys = || ConfigDbKeys::primary_only("primary-key-0123456789abcdef0123456789");
        assert!(with_staged_recovery_key(keys(), &db_file, None)
            .fallbacks
            .is_empty());
        stage_recovery_key(&db_file, "staged-key-0123456789abcdef0123456789\n").unwrap();
        let with = with_staged_recovery_key(keys(), &db_file, None);
        assert_eq!(with.fallbacks.len(), 1);
        assert_eq!(with.fallbacks[0].0, FallbackKind::RecoveryKey);
        assert_eq!(
            with.fallbacks[0].1.expose(),
            "staged-key-0123456789abcdef0123456789"
        );
        assert!(
            with_staged_recovery_key(keys(), &db_file, Some("sync-bucket"))
                .fallbacks
                .is_empty()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = deltaglider_proxy::config_db::key::recovery_key_path(&db_file);
            let mode = std::fs::metadata(path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    /// The promote rename dance: park live as .discarded, move .bak into
    /// place, verify it opens. The parked live file is KEPT (the Err-branch
    /// live DB is unverifiable — deleting it could destroy foreign-hash data).
    #[test]
    fn promote_backup_db_swaps_and_keeps_discarded() {
        let dir = tempfile::tempdir().unwrap();
        let db_file = dir.path().join("deltaglider_config.db");
        let bak = db_file.with_extension("db.bak");
        // Good DB parked as .bak; empty wrong-key DB live (the incident state).
        drop(deltaglider_proxy::config_db::ConfigDb::open_or_create(&bak, "$2b$04$good").unwrap());
        drop(
            deltaglider_proxy::config_db::ConfigDb::open_or_create(&db_file, "$2b$04$wrong")
                .unwrap(),
        );
        let keys = deltaglider_proxy::config_db::ConfigDbKeys::primary_only("$2b$04$good");
        std::fs::write(
            deltaglider_proxy::config_db::recovery::park_record_path(&db_file),
            b"{}",
        )
        .unwrap();
        drop(
            promote_backup_db(&db_file, &bak, &keys, false, lock_of(&db_file))
                .expect("promote must succeed"),
        );
        assert!(db_file.exists(), "live DB must exist after promote");
        assert!(!bak.exists(), ".db.bak must be consumed by promote");
        assert!(
            db_file.with_extension("db.discarded").exists(),
            ".db.discarded must be KEPT for manual recovery"
        );
        assert!(
            !deltaglider_proxy::config_db::recovery::park_record_path(&db_file).exists(),
            "a promote retires the park record"
        );
        // The promoted live DB opens with the good hash.
        assert!(
            deltaglider_proxy::config_db::ConfigDb::open_or_create(&db_file, "$2b$04$good").is_ok()
        );
    }

    /// A bak under the previous key is found through the
    /// fallback, and promotion re-encrypts it with the primary key.
    #[test]
    fn previous_keyed_bak_is_probed_and_promoted_with_the_primary_key() {
        use deltaglider_proxy::config_db::{probe_key, ConfigDb, ConfigDbKeys, FallbackKind};
        let dir = tempfile::tempdir().unwrap();
        let db_file = dir.path().join("deltaglider_config.db");
        let bak = db_file.with_extension("db.bak");
        let db =
            ConfigDb::open_or_create(&bak, "old-config-db-key-0123456789abcdef0123456789").unwrap();
        db.iam_write(
            &deltaglider_proxy::config_db::WriteActor::unattended(
                deltaglider_proxy::config_db::Unattended::Boot,
            ),
            |tx| tx.create_user("alice", "AKALICE1", "s", true, &[]),
        )
        .unwrap();
        drop(db);
        let primary = "primary-key-0123456789abcdef0123456789";
        drop(ConfigDb::open_or_create(&db_file, primary).unwrap());
        let keys = ConfigDbKeys::primary_only(primary).with_fallback(
            FallbackKind::PreviousKey,
            "old-config-db-key-0123456789abcdef0123456789",
        );
        assert_eq!(probe_backup(&bak, &keys), Backup::Opens { iam_rows: 1 });
        drop(promote_backup_db(&db_file, &bak, &keys, false, lock_of(&db_file)).unwrap());
        assert!(probe_key(&db_file, primary).unwrap());
    }

    /// A live DB that holds IAM state other than users (an OIDC provider, a
    /// group, a mapping rule: a setup before the first login) is not the
    /// empty incident DB: a stale backup must not replace it.
    #[test]
    fn a_stale_backup_never_replaces_a_live_db_with_iam_state() {
        use deltaglider_proxy::config_db::{ConfigDb, ConfigDbKeys};
        let dir = tempfile::tempdir().unwrap();
        let db_file = dir.path().join("deltaglider_config.db");
        let bak = db_file.with_extension("db.bak");
        let key = "primary-key-0123456789abcdef0123456789";
        let stale = ConfigDb::open_or_create(&bak, key).unwrap();
        stale
            .iam_write(
                &deltaglider_proxy::config_db::WriteActor::unattended(
                    deltaglider_proxy::config_db::Unattended::Boot,
                ),
                |tx| tx.create_user("alice", "AKALICE1", "s", true, &[]),
            )
            .unwrap();
        drop(stale);
        let live = ConfigDb::open_or_create(&db_file, key).unwrap();
        live.iam_write(
            &deltaglider_proxy::config_db::WriteActor::unattended(
                deltaglider_proxy::config_db::Unattended::Boot,
            ),
            |tx| tx.create_group("eng", "", &[]),
        )
        .unwrap();
        let keys = ConfigDbKeys::primary_only(key);
        let rows = live.iam_row_count().unwrap();
        assert!(!live.is_placeholder().unwrap());
        assert_eq!(
            decide_recovery(
                LiveDb::Real { iam_rows: rows },
                probe_backup(&bak, &keys),
                same_park(&db_file)
            ),
            Recovery::WarnStray,
            "a stale backup would replace a live DB that holds IAM state"
        );
    }

    /// A promoted backup that opened only with a fallback key is re-encrypted,
    /// so the synced copy (still under the old key) must be re-uploaded.
    #[test]
    fn a_promoted_previous_key_backup_parks_the_sync_upload() {
        use deltaglider_proxy::config_db::{ConfigDb, ConfigDbKeys, FallbackKind};
        let dir = tempfile::tempdir().unwrap();
        let db_file = dir.path().join("deltaglider_config.db");
        let bak = db_file.with_extension("db.bak");
        let db =
            ConfigDb::open_or_create(&bak, "old-config-db-key-0123456789abcdef0123456789").unwrap();
        db.iam_write(
            &deltaglider_proxy::config_db::WriteActor::unattended(
                deltaglider_proxy::config_db::Unattended::Boot,
            ),
            |tx| tx.create_user("alice", "AKALICE1", "s", true, &[]),
        )
        .unwrap();
        drop(db);
        let primary = "primary-key-0123456789abcdef0123456789";
        drop(ConfigDb::open_or_create(&db_file, primary).unwrap());
        let keys = ConfigDbKeys::primary_only(primary).with_fallback(
            FallbackKind::PreviousKey,
            "old-config-db-key-0123456789abcdef0123456789",
        );
        drop(promote_backup_db(&db_file, &bak, &keys, true, lock_of(&db_file)).unwrap());
        assert!(
            db_file.with_extension("db.sync-pending").exists(),
            "the re-encrypted DB is not queued for upload"
        );
    }

    // ── startup_declarative_action policy (IaC cold-start guards) ──────────

    #[test]
    fn startup_action_empty_yaml_skips() {
        assert_eq!(
            startup_declarative_action(true, 0, 0, 0),
            StartupReconcileAction::SkipEmpty
        );
        // Even if the diff somehow shows deletes, empty wins (never wipe).
        assert_eq!(
            startup_declarative_action(true, 5, 0, 0),
            StartupReconcileAction::SkipEmpty
        );
    }

    #[test]
    fn startup_action_refuses_any_destructive_delete() {
        // The dangerous case: a non-empty YAML whose diff deletes DB rows
        // (e.g. an unattended gui→declarative flip omitting GUI-added users).
        assert!(matches!(
            startup_declarative_action(false, 1, 0, 0),
            StartupReconcileAction::RefuseDestructive { users: 1, .. }
        ));
        assert!(matches!(
            startup_declarative_action(false, 0, 2, 0),
            StartupReconcileAction::RefuseDestructive { groups: 2, .. }
        ));
        assert!(matches!(
            startup_declarative_action(false, 0, 0, 3),
            StartupReconcileAction::RefuseDestructive { providers: 3, .. }
        ));
    }

    #[test]
    fn startup_action_reconciles_additive_or_idempotent() {
        // Fresh deploy / additive / no-op (no deletes) → proceed.
        assert_eq!(
            startup_declarative_action(false, 0, 0, 0),
            StartupReconcileAction::Reconcile
        );
    }

    /// A Config with a full SigV4 credential pair must produce
    /// `IamState::Legacy`. This is the default path for deployments
    /// that haven't created IAM users yet — the bootstrap admin key
    /// becomes the legacy credential.
    #[test]
    fn init_iam_state_with_legacy_creds_returns_legacy() {
        let cfg = Config {
            access_key_id: Some("AKIAEXAMPLEBOOTSTRAP".to_string()),
            secret_access_key: Some("bootstrapSecretKey1234567890".to_string()),
            ..Config::default()
        };

        let state = init_iam_state(&cfg);
        let loaded = state.load_full();
        match loaded.as_ref() {
            IamState::Legacy(auth) => {
                assert_eq!(auth.access_key_id, "AKIAEXAMPLEBOOTSTRAP");
                assert_eq!(auth.secret_access_key, "bootstrapSecretKey1234567890");
            }
            other => panic!("expected Legacy, got {:?}", std::mem::discriminant(other)),
        }
    }

    fn denies_all(state: &SharedIamState) -> bool {
        matches!(state.load_full().as_ref(), IamState::Iam(index) if index.is_empty())
    }

    /// No creds and no `authentication: none` = deny all until IAM users
    /// load (an IAM-users boot). Without users the boot-safety check refuses
    /// to start; `init_iam_state` itself never opens access for it.
    #[test]
    fn init_iam_state_without_creds_denies_all() {
        assert!(denies_all(&init_iam_state(&Config::default())));
    }

    /// Only explicit `authentication: none` gives open access.
    #[test]
    fn init_iam_state_with_authentication_none_returns_disabled() {
        let cfg = Config {
            authentication: Some(" None ".to_string()),
            ..Config::default()
        };
        assert!(matches!(
            init_iam_state(&cfg).load_full().as_ref(),
            IamState::Disabled
        ));
    }

    /// Partial credentials (only access_key_id set, or only secret
    /// set) must NOT be treated as valid. Both are required or the
    /// proxy should treat auth as absent. A silent "half-configured"
    /// state would leak the set half via SigV4 auth mismatches.
    #[test]
    fn init_iam_state_with_only_access_key_id_denies_all() {
        let cfg = Config {
            access_key_id: Some("AKIAHALFSET".to_string()),
            // secret_access_key stays None
            ..Config::default()
        };
        assert!(denies_all(&init_iam_state(&cfg)), "half-configured creds");
    }

    #[test]
    fn init_iam_state_with_only_secret_denies_all() {
        let cfg = Config {
            secret_access_key: Some("dangling-secret".to_string()),
            // access_key_id stays None
            ..Config::default()
        };
        assert!(denies_all(&init_iam_state(&cfg)), "half-configured creds");
    }

    /// Metrics labeling: `build_info` must carry the right
    /// backend_type label so Prometheus dashboards can filter by
    /// deployment shape. Filesystem vs S3 is the first-order split.
    #[test]
    fn init_metrics_build_info_labels_filesystem_backend() {
        let cfg = Config::default(); // Default backend is Filesystem

        let metrics = init_metrics(&cfg);
        // We can't easily read back the label value through prometheus's
        // API without parsing the exposition format, but we can verify
        // the process_start_time_seconds got a non-zero value (set by
        // init_metrics) — that's a cheap sanity check that the
        // function actually ran its initialisation.
        let start_time = metrics.process_start_time_seconds.get();
        assert!(
            start_time > 0.0,
            "process_start_time_seconds should be initialised to a positive UNIX timestamp, \
             got {start_time}"
        );
    }

    /// #86: a panic inside one tick must not disable the periodic job.
    /// The closure is held in an `Arc` (no `Mutex`), so there is no lock to
    /// poison — later ticks still run.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn spawn_periodic_blocking_survives_a_panicking_tick() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc as StdArc;
        let runs = StdArc::new(AtomicUsize::new(0));
        let r = StdArc::clone(&runs);
        spawn_periodic_blocking(
            "test-periodic-blocking",
            Duration::from_millis(10),
            move || {
                if r.fetch_add(1, Ordering::SeqCst) == 0 {
                    panic!("first tick blows up");
                }
            },
        );
        let _ = tokio::time::timeout(Duration::from_secs(30), async {
            while runs.load(Ordering::SeqCst) < 3 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        assert!(
            runs.load(Ordering::SeqCst) >= 3,
            "later ticks must still run after a panicking tick (got {})",
            runs.load(Ordering::SeqCst)
        );
    }
}
