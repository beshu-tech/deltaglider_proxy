// SPDX-License-Identifier: BUSL-1.1

//! DeltaGlider Proxy - S3-compatible object storage with DeltaGlider deduplication

// Tests may make the calls clippy.toml bans (see src/lib.rs).
#![cfg_attr(test, allow(clippy::disallowed_methods))]

mod demo;
mod startup;
use startup::*;

use arc_swap::ArcSwap;
use axum::middleware;
use clap::{Parser, Subcommand};
use deltaglider_proxy::api::admin::AdminState;
use deltaglider_proxy::api::handlers::AppState;
use deltaglider_proxy::config::Config;
use deltaglider_proxy::deltaglider::DynEngine;
use deltaglider_proxy::multipart::MultipartStore;
use deltaglider_proxy::rate_limiter::RateLimiter;
use deltaglider_proxy::session::SessionStore;
use deltaglider_proxy::storage::StorageBackend;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::info;

/// Version string including build timestamp for --version output
fn version_long() -> &'static str {
    // e.g. "0.1.8 (built 2026-02-23T21:40:07Z)"
    static V: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    V.get_or_init(|| {
        format!(
            "{} (built {})",
            env!("CARGO_PKG_VERSION"),
            env!("DGP_BUILD_TIME"),
        )
    })
}

/// DeltaGlider Proxy — S3-compatible proxy with transparent delta compression
#[derive(Parser, Debug)]
#[command(name = "deltaglider_proxy")]
#[command(version = version_long())]
#[command(author, about, long_about = None)]
struct Cli {
    /// Path to configuration file
    #[arg(short, long, value_name = "FILE", global = true)]
    config: Option<String>,

    /// Listen address (overrides config)
    #[arg(short, long, value_name = "ADDR")]
    listen: Option<String>,

    /// Enable verbose logging
    #[arg(short, long)]
    verbose: bool,

    /// Run interactive configuration wizard
    #[arg(long)]
    init: bool,

    /// Set bootstrap password from stdin, then exit.
    /// The IAM database is not affected: its key is DGP_CONFIG_DB_KEY or the key file.
    #[arg(long)]
    set_bootstrap_password: bool,

    /// Print all DGP_* environment variables in .env format, then exit
    #[arg(long)]
    show_env: bool,

    /// Optional subcommand. When present, the server is not started — the
    /// subcommand runs to completion and the process exits.
    #[command(subcommand)]
    command: Option<Command>,
}

/// Top-level subcommands: tooling for the proxy's own config and request
/// pipeline. The `s3` family was removed; a hidden stub names its replacement.
#[derive(Subcommand, Debug)]
enum Command {
    /// Configuration-file tooling (lint, schema, apply, ...).
    Config {
        #[command(subcommand)]
        action: ConfigCommand,
    },
    /// Admission-chain tooling (trace, ...).
    Admission {
        #[command(subcommand)]
        action: AdmissionCommand,
    },
    /// Multi-instance encryption witness tooling (publish).
    Witness {
        #[command(subcommand)]
        action: WitnessCommand,
    },
    /// Removed. Prints what replaces it and exits with the usage code.
    #[command(hide = true)]
    S3 {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        _args: Vec<String>,
    },
}

#[derive(Subcommand, Debug)]
enum ConfigCommand {
    /// Emit the JSON Schema for the canonical Config shape (for CI / YAML LSP).
    Schema {
        /// Write schema to a file instead of stdout.
        #[arg(long, value_name = "OUTPUT")]
        out: Option<String>,
    },
    /// Push a full YAML config document to a running server via the admin API.
    ///
    /// Reads the admin bootstrap password from the DGP_BOOTSTRAP_PASSWORD
    /// environment variable (NOT a CLI flag — argv would leak it via `ps`).
    Apply {
        /// YAML file to apply.
        #[arg(value_name = "FILE")]
        file: String,
        /// Server URL. Defaults to http://127.0.0.1:9000.
        #[arg(long, value_name = "URL")]
        server: Option<String>,
        /// Per-request timeout in seconds. Defaults to 30.
        #[arg(long, value_name = "SECS")]
        timeout: Option<u64>,
        /// Confirm that the apply may remove this legacy (decrypt-only)
        /// key id of a bucket or a backend, after the legacy-key usage scan
        /// found no object under it. Repeat for several ids.
        #[arg(long = "confirm-key-removal", value_name = "KEY_ID")]
        confirm_key_removal: Vec<String>,
        /// Confirm that the apply may make this subject store new objects
        /// in plaintext where it encrypted before: a bucket name, or
        /// `backend:<name>` for the buckets of a backend that the config
        /// does not name. Repeat for several subjects.
        #[arg(long = "confirm-encryption-downgrade", value_name = "SUBJECT")]
        confirm_encryption_downgrade: Vec<String>,
        /// Confirm a storage row of the refusal: its token (`bucket:<name>`,
        /// `backend:<name>`, `route:default`) or the one `all@<digest>` it names.
        /// Repeat for several tokens.
        #[arg(long = "confirm-storage-change", value_name = "TOKEN")]
        confirm_storage_change: Vec<String>,
        /// Confirm that the apply gives S3 requests with no key more access:
        /// the token that the refusal names (`open`, `open-without-users`).
        #[arg(long = "confirm-open-access", value_name = "TOKEN")]
        confirm_open_access: Option<String>,
    },
    /// Validate a config file without applying or hitting a server.
    ///
    /// Runs the same pre-apply validation the admin API's
    /// `/config/validate` endpoint uses: shape classification, serde
    /// deny-unknown-fields, shorthand normalization, admission-block
    /// semantic validation. Exit status 0 = clean; 4 = parse error;
    /// 6 = validation error (emits warnings on stderr regardless).
    ///
    /// Intended for CI pipelines: `deltaglider_proxy config lint
    /// path/to/config.yaml` in a pre-merge hook catches operator
    /// typos before they reach production.
    Lint {
        /// Config file to validate (YAML).
        #[arg(value_name = "FILE")]
        file: String,
    },
    /// Emit the defaults + docstrings for every Config field as JSON.
    ///
    /// Backs YAML LSP autocompletion, operator documentation, and the
    /// `config init` wizard (Phase 4+). Drives off the schemars
    /// `JsonSchema` derives already on every Config struct — so the
    /// output tracks schema changes automatically.
    Defaults {
        /// Write output to a file instead of stdout.
        #[arg(long, value_name = "OUTPUT")]
        out: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
enum WitnessCommand {
    /// Publish the encryption of the named storages on THIS instance as the
    /// encryption that every instance must use (after a restart rollout,
    /// e.g. a ConfigMap or an env key, that no apply announced). Requires
    /// the admin bootstrap password in `DGP_BOOTSTRAP_PASSWORD`.
    Publish {
        /// A bucket name, `backend:<name>` or `route:default`. Repeatable.
        #[arg(value_name = "SUBJECT", required = true)]
        subjects: Vec<String>,
        /// Confirm that publishing this subject's plaintext is intended (a
        /// downgrade). Repeatable.
        #[arg(long = "confirm-encryption-downgrade", value_name = "SUBJECT")]
        confirm_encryption_downgrade: Vec<String>,
        /// Server URL. Defaults to http://127.0.0.1:9000.
        #[arg(long, value_name = "URL")]
        server: Option<String>,
        /// Per-request timeout in seconds. Defaults to 30.
        #[arg(long, value_name = "SECS")]
        timeout: Option<u64>,
    },
}

#[derive(Subcommand, Debug)]
enum AdmissionCommand {
    /// Follow a synthetic request through the live S3 path.
    ///
    /// Emits the trace (admission decision, IAM decision, outcome) as JSON on
    /// stdout. Requires the admin bootstrap password in `DGP_BOOTSTRAP_PASSWORD`.
    Trace {
        /// HTTP method (GET, HEAD, PUT, POST, DELETE, …).
        #[arg(long, value_name = "METHOD")]
        method: String,
        /// Request path, e.g. `/my-bucket/releases/v1.zip`.
        #[arg(long, value_name = "PATH")]
        path: String,
        /// Optional query string (e.g. `prefix=releases/`).
        #[arg(long, value_name = "QUERY")]
        query: Option<String>,
        /// A request header, `NAME:VALUE`; repeat it. An `Authorization` header signs the request.
        #[arg(long = "header", value_name = "NAME:VALUE")]
        headers: Vec<String>,
        /// The client address. Defaults to this client's address as the server sees it.
        #[arg(long, value_name = "IP")]
        source_ip: Option<std::net::IpAddr>,
        /// Trace the request as signed by this IAM user id.
        #[arg(long, value_name = "ID")]
        user_id: Option<i64>,
        /// The `key` field of a browser form upload.
        #[arg(long, value_name = "KEY")]
        form_key: Option<String>,
        /// Server URL. Defaults to http://127.0.0.1:9000.
        #[arg(long, value_name = "URL")]
        server: Option<String>,
        /// Per-request timeout in seconds. Defaults to 30.
        #[arg(long, value_name = "SECS")]
        timeout: Option<u64>,
    },
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Before anything builds a TLS config (listener, OIDC, webhooks, CLI).
    deltaglider_proxy::tls::install_crypto_provider();
    let cli = Cli::parse();

    // Subcommand dispatch (runs synchronously, exits before tokio runtime).
    if let Some(ref cmd) = cli.command {
        use deltaglider_proxy::cli::config::{
            admission_trace, apply, defaults, lint, schema, AdminClientOpts, TraceArgs,
        };
        let code = match cmd {
            Command::Config { action } => match action {
                ConfigCommand::Schema { out } => schema(out.as_deref()),
                ConfigCommand::Apply {
                    file,
                    server,
                    timeout,
                    confirm_key_removal,
                    confirm_encryption_downgrade,
                    confirm_storage_change,
                    confirm_open_access,
                } => {
                    let mut opts = AdminClientOpts::default();
                    if let Some(s) = server.as_deref() {
                        opts.server = s.to_string();
                    }
                    if let Some(t) = timeout {
                        opts.timeout_secs = *t;
                    }
                    let confirm = deltaglider_proxy::cli::config::ApplyConfirmations {
                        key_removal: confirm_key_removal.clone(),
                        encryption_downgrade: confirm_encryption_downgrade.clone(),
                        storage_change: confirm_storage_change.clone(),
                        open_access: confirm_open_access.clone(),
                    };
                    apply(file, opts, &confirm)
                }
                ConfigCommand::Lint { file } => lint(file),
                ConfigCommand::Defaults { out } => defaults(out.as_deref()),
            },
            Command::Witness { action } => match action {
                WitnessCommand::Publish {
                    subjects,
                    confirm_encryption_downgrade,
                    server,
                    timeout,
                } => {
                    let mut opts = AdminClientOpts::default();
                    if let Some(s) = server.as_deref() {
                        opts.server = s.to_string();
                    }
                    if let Some(t) = timeout {
                        opts.timeout_secs = *t;
                    }
                    deltaglider_proxy::cli::config::witness_publish(
                        subjects,
                        confirm_encryption_downgrade,
                        opts,
                    )
                }
            },
            Command::Admission { action } => match action {
                AdmissionCommand::Trace {
                    method,
                    path,
                    query,
                    headers,
                    source_ip,
                    user_id,
                    form_key,
                    server,
                    timeout,
                } => {
                    let mut opts = AdminClientOpts::default();
                    if let Some(s) = server.as_deref() {
                        opts.server = s.to_string();
                    }
                    if let Some(t) = timeout {
                        opts.timeout_secs = *t;
                    }
                    admission_trace(
                        TraceArgs {
                            method: method.clone(),
                            path: path.clone(),
                            query: query.clone(),
                            headers: headers.clone(),
                            source_ip: *source_ip,
                            user_id: *user_id,
                            form_key: form_key.clone(),
                        },
                        opts,
                    )
                }
            },
            Command::S3 { .. } => {
                eprintln!(
                    "error: the `s3` commands were removed. Use an S3 client against the proxy, \
                     for example `aws s3 cp <file> s3://<bucket>/ --endpoint-url <proxy URL>`. \
                     The admin UI shows the statistics, and the delete, migrate and heal jobs \
                     run on the server."
                );
                2
            }
        };
        std::process::exit(code);
    }

    // Interactive config wizard (runs synchronously, exits before tokio runtime)
    if cli.init {
        match deltaglider_proxy::init::run_interactive_init(
            deltaglider_proxy::config::DEFAULT_YAML_CONFIG_FILENAME,
        ) {
            Ok(()) => std::process::exit(0),
            Err(e) => {
                eprintln!("Error: {e}");
                std::process::exit(1);
            }
        }
    }

    // Set bootstrap password from stdin (runs synchronously, exits before tokio runtime)
    if cli.set_bootstrap_password {
        use std::io::BufRead;
        let mut line = String::new();
        std::io::stdin()
            .lock()
            .read_line(&mut line)
            .expect("Failed to read password from stdin");
        let password = line.trim_end_matches('\n').trim_end_matches('\r');
        if password.is_empty() {
            eprintln!("Error: password must not be empty");
            std::process::exit(1);
        }
        // Validate password quality
        if let Err(msg) = deltaglider_proxy::api::admin::validate_password(password) {
            eprintln!("Error: {}", msg);
            std::process::exit(1);
        }
        let hash = bcrypt::hash(password, bcrypt::DEFAULT_COST).expect("bcrypt hashing failed");
        let state_file = ".deltaglider_bootstrap_hash";
        deltaglider_proxy::config::write_bootstrap_hash_file(
            std::path::Path::new(state_file),
            &hash,
        )
        .expect("Failed to write bootstrap hash file");
        eprintln!();
        eprintln!("Bootstrap password hash written to {state_file}");
        eprintln!(
            "The IAM database is not affected (its key is DGP_CONFIG_DB_KEY or the key file)."
        );
        // Print base64-encoded version for Docker/env var use (no $ escaping needed)
        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD.encode(&hash);
        eprintln!();
        eprintln!("For Docker/env vars (base64, no escaping needed):");
        eprintln!("  DGP_BOOTSTRAP_PASSWORD_HASH={b64}");
        std::process::exit(0);
    }

    // Dump env vars and exit (no runtime needed)
    if cli.show_env {
        Config::print_env_vars();
        std::process::exit(0);
    }

    // PERF: Config is loaded TWICE intentionally — once here (before the tokio
    // runtime exists) to read blocking_threads, and again inside async_main()
    // for the full async initialization. We cannot build the runtime with the
    // right blocking thread count unless we read the config first.
    // Do NOT remove this "redundant" config load — it gates runtime construction.
    //
    // `load_from_path` folds the same env-override + validate pipeline as
    // `Config::load()` onto the CLI-provided path, so `DGP_*` vars override
    // the file identically whether or not `--config` is specified. (The old
    // `from_file(path).unwrap_or_else(load)` path quietly dropped env
    // overrides when the file parsed, which broke `DGP_BOOTSTRAP_PASSWORD`
    // specifically — documented in the revamp plan's risks table.)
    // Quiet: `async_main` loads again and prints the warnings once. A bad
    // `--config` falls back to defaults, never to another file: `async_main`
    // then fails on that path with its own error.
    let pre_config = if let Some(ref path) = cli.config {
        deltaglider_proxy::config::Config::load_from_path_quiet(path).unwrap_or_default()
    } else {
        deltaglider_proxy::config::Config::load_quiet()
    };

    // PERF: Explicit runtime builder instead of `#[tokio::main]` so we can
    // configure `max_blocking_threads` from config/env (DGP_BLOCKING_THREADS).
    // The default tokio blocking pool (512 threads) is excessive for most
    // deployments and wastes memory. Do NOT replace with `#[tokio::main]`
    // unless you find another way to configure blocking threads before the
    // runtime starts.
    let mut runtime_builder = tokio::runtime::Builder::new_multi_thread();
    runtime_builder.enable_all();
    // tokio panics on 0. A 0 is refused with a clear message by
    // `Config::check_fatal` once the runtime runs (zero_tunable_errors).
    if let Some(bt) = pre_config.blocking_threads.filter(|&bt| bt > 0) {
        runtime_builder.max_blocking_threads(bt);
    }
    // #87: enable the per-poll duration histogram. The sampler in
    // `metrics::spawn_tokio_runtime_metrics_sampler` exports its bucket
    // counts as `deltaglider_tokio_poll_time_range_total`. This costs two
    // `Instant::now()` per poll, so it is gated behind the same cfg as the
    // sampler: a default build pays nothing.
    #[cfg(tokio_unstable)]
    {
        runtime_builder.enable_metrics_poll_time_histogram();
    }
    // #87: the wake-to-poll latency histogram, exported as
    // `deltaglider_tokio_schedule_latency_range_total`. Same cost shape as the
    // poll-time one. Tokio ships it only on 64-bit targets.
    #[cfg(all(tokio_unstable, target_pointer_width = "64"))]
    {
        runtime_builder.enable_metrics_schedule_latency_histogram();
    }
    let runtime = runtime_builder.build()?;

    // A boot error prints as text (Display), never as `Error: Os { .. }`.
    // The state directory lock stays held until just before the process
    // exits, past the bounded runtime shutdown: a successor must not start
    // while a blocking task of this process still writes.
    let mut state_lock = None;
    let outcome = runtime.block_on(async_main(cli, &mut state_lock));
    // Dropping a runtime waits for EVERY blocking task, and an xdelta3 run
    // can last 2 hours. Wait a bounded time, then let the process exit (the
    // children see their pipes close). Source guard:
    // `the_runtime_never_waits_for_blocking_tasks_without_a_bound`.
    runtime.shutdown_timeout(Duration::from_secs(pre_config.tuning.shutdown_timeout_secs));
    if let Err(e) = outcome {
        startup::exit_with_boot_error(&e.to_string());
    }
    // A shutdown the process asked for (`shutdown::request_exit`) ends here,
    // after the drain, with the failure code a supervisor sees.
    if let Some(code) = deltaglider_proxy::shutdown::requested_exit_code() {
        drop(state_lock);
        std::process::exit(code);
    }
    drop(state_lock);
    Ok(())
}

async fn async_main(
    cli: Cli,
    state_lock_slot: &mut Option<deltaglider_proxy::data_dir_lock::DataDirLock>,
) -> Result<(), Box<dyn std::error::Error>> {
    // --- Logging ---
    let log_reload_handle = init_tracing(&cli);
    deltaglider_proxy::background::install_panic_hook();

    // --- Configuration ---
    // Use `load_from_path` for explicit --config so env overrides still apply
    // (parity with the implicit search path taken by `Config::load()`). See
    // the pre_config block in `main()` for the same fix.
    let mut config = if let Some(ref path) = cli.config {
        Config::load_from_path(path)?
    } else {
        Config::load()
    };
    if let Some(ref addr) = cli.listen {
        config.listen_addr = addr.parse().map_err(|e| {
            format!("--listen '{addr}' is not a valid socket address (host:port): {e}")
        })?;
    }

    // Every owner of an env-only setting reads this snapshot; boot installs it first.
    deltaglider_proxy::config::tuning::install(&config.tuning);

    // FATAL config-graph errors: a bucket routed to an undefined backend or
    // duplicate backend names must be impossible to RUN with (the misroute
    // silently falls to the default backend and 404s — the beshu-b2
    // incident). Same invariant is enforced on every apply/section-PUT.
    let fatal = config.check_fatal();
    if !fatal.is_empty() {
        for e in &fatal {
            eprintln!("FATAL config error: {e}");
        }
        std::process::exit(1);
    }
    // Parsed once here (warnings too); no request reads these env vars.
    // Trust in X-Forwarded-For needs the list of proxies that may send it.
    let proxy_trust =
        deltaglider_proxy::rate_limiter::install_proxy_trust_from_tuning(&config.tuning);
    deltaglider_proxy::security::install_outbound_egress(config.tuning.outbound_via_system_proxy);
    if let Some(msg) = deltaglider_proxy::rate_limiter::proxy_trust_config_error(
        proxy_trust.trust,
        &proxy_trust.cidrs,
    ) {
        eprintln!("FATAL config error: {msg}");
        std::process::exit(1);
    }

    // Apply `advanced.log_level` from the config file to the already-
    // initialised tracing filter — caught during browser testing of
    // v0.8.0 where `advanced.log_level: info` was silently ignored
    // because `init_tracing` only reads env vars. Priority (see
    // `effective_log_spec`): RUST_LOG > DGP_LOG_LEVEL > a file log_level >
    // --verbose > default. `init_tracing` already honoured the env vars, so
    // reload only when neither is set (env-driven deployments keep their
    // semantics).
    if deltaglider_proxy::config::process_env("RUST_LOG").is_none()
        && deltaglider_proxy::config::process_env("DGP_LOG_LEVEL").is_none()
    {
        let spec = startup::effective_log_spec(None, None, &config.log_level, cli.verbose);
        match deltaglider_proxy::audit::with_pinned_directives(&spec)
            .parse::<tracing_subscriber::EnvFilter>()
        {
            Ok(filter) => {
                if let Err(e) = log_reload_handle.reload(filter) {
                    eprintln!(
                        "Warning: could not apply log_level={:?} from config: {}",
                        spec, e
                    );
                }
            }
            Err(e) => {
                eprintln!(
                    "Warning: ignoring invalid log_level={:?} from config: {}",
                    spec, e
                );
            }
        }
    }

    log_startup_banner(&config);

    // --- State lock, spool, listener, TLS, bootstrap hash, xdelta3: FIRST ---
    // See `startup::claim_environment`. Source guard:
    // `the_environment_is_claimed_before_the_first_worker_spawns`.
    let claimed = startup::claim_environment(&mut config).await;
    // The lock lives until `main` ends the process, after the drain.
    *state_lock_slot = Some(claimed.state_lock);
    let listener = claimed.listener;
    let rustls_config = claimed.rustls_config;
    let admin_password_hash = claimed.admin_password_hash;

    // A backend host that resolves only to refused addresses fails every
    // request: refuse it here, naming the backend and the setting.
    let unreachable = config.backend_resolution_errors(None).await;
    if !unreachable.is_empty() {
        for e in &unreachable {
            eprintln!("FATAL config error: {e}");
        }
        std::process::exit(1);
    }

    // --- Metrics ---
    let metrics = init_metrics(&config);

    // --- Engine ---
    // Cross-instance reference lock (multi-instance only; None single-instance).
    // Built from config before the engine so it can be attached at construction
    // and re-attached on every rebuild via AppState, like the census.
    // The coordination bucket is validated once; the reference lock, the
    // job-plane lease and the config sync share the verdict.
    let coordination_check = validate_coordination_once(&config).await;
    let reference_lock = build_reference_lock(&config, &coordination_check).await;
    // The RAM budget of request bodies: one per process, carried from
    // engine to engine on every rebuild (`config_apply::build_engine`).
    let ingest_memory =
        deltaglider_proxy::deltaglider::memory_budget::MemoryBudget::from_tuning(&config.tuning);
    let engine = DynEngine::new(&config, Some(metrics.clone()))
        .await?
        .with_reference_lock(reference_lock.clone())
        .with_memory_budget(ingest_memory);
    // #63 + browser review #24: create the buckets DECLARED in storage.buckets
    // on their backend (a filesystem dir, or an S3 CreateBucket when missing),
    // so their first write doesn't 404. Only declared intent — never on the
    // write path. Idempotent; a failure is logged, not fatal.
    // DGP_BOOT_CREATE_DECLARED_BUCKETS=false turns it off for every backend.
    // All at once: a slow or dead backend costs one request timeout, not one
    // per declared bucket.
    if config.tuning.boot_create_declared_buckets {
        let storage = engine.storage();
        let results = futures::future::join_all(
            config
                .buckets
                .keys()
                .map(|b| async move { (b, storage.ensure_declared_bucket(b).await) }),
        )
        .await;
        for (bucket, result) in results {
            if let Err(e) = result {
                tracing::warn!("could not pre-create declared bucket '{}': {}", bucket, e);
            }
        }
    }
    if engine.is_cli_available() {
        // Log the exact version on EVERY boot — it determines the delta format +
        // the armor default (see codec.rs `-a`), so it's the first thing to check
        // when delta encode/decode misbehaves across environments.
        info!(
            "  xdelta3 CLI: {} (armor {})",
            engine
                .cli_version()
                .unwrap_or("available (version unknown)"),
            if engine.codec_armor_disabled() {
                "disabled via -a (3.1+)"
            } else {
                "n/a (3.0.x)"
            }
        );
    } else {
        // `claim_environment` refused this boot already; kept as a backstop.
        return Err("xdelta3 CLI not found. Install xdelta3 before starting the proxy.".into());
    }
    metrics
        .cache_max_bytes
        .set(engine.cache_max_capacity() as f64);

    // --- Multipart uploads ---
    let multipart = Arc::new(MultipartStore::new(
        config.max_object_size_bytes(),
        &config.tuning,
    ));
    let multipart_sweep_interval_secs: u64 = config.tuning.multipart_sweep_interval_secs;
    let multipart_sweep_max_age_secs: u64 = config.tuning.multipart_sweep_max_age_secs;
    let multipart_completing_timeout_secs: u64 = config.tuning.multipart_completing_timeout_secs;
    let multipart_sweep_interval = Duration::from_secs(multipart_sweep_interval_secs.max(1));
    let multipart_sweep_max_age = Duration::from_secs(multipart_sweep_max_age_secs.max(1));
    let multipart_completing_timeout =
        Duration::from_secs(multipart_completing_timeout_secs.max(1));
    let startup_sweep_begin = Instant::now();
    // Startup: no concurrent uploads yet → no age guard needed.
    let startup_sweep = multipart.sweep_orphan_relay_artifacts(Duration::ZERO);
    metrics
        .multipart_sweep_runs_total
        .with_label_values(&["startup"])
        .inc();
    metrics
        .multipart_sweep_duration_seconds
        .with_label_values(&["startup"])
        .observe(startup_sweep_begin.elapsed().as_secs_f64());
    metrics
        .multipart_sweep_orphan_relay_dirs_total
        .inc_by(startup_sweep.orphan_relay_dirs_removed);
    metrics
        .multipart_sweep_orphan_relay_files_total
        .inc_by(startup_sweep.orphan_relay_files_removed);
    if startup_sweep.orphan_relay_dirs_removed > 0 || startup_sweep.orphan_relay_files_removed > 0 {
        info!(
            "multipart startup sweep removed {} orphan relay dirs and {} orphan relay files",
            startup_sweep.orphan_relay_dirs_removed, startup_sweep.orphan_relay_files_removed
        );
    }

    // #86: the sweep walks + removes relay dirs on the filesystem — run it
    // on the blocking pool, not inline on a worker.
    spawn_periodic_blocking("multipart-sweep", multipart_sweep_interval, {
        let mp = multipart.clone();
        let metrics = metrics.clone();
        move || {
            let begin = Instant::now();
            let report = mp.cleanup_expired(multipart_sweep_max_age, multipart_completing_timeout);
            // Periodic: only delete orphans older than the completing timeout, so
            // a concurrent UploadPart's freshly-promoted relay dir (not in the
            // active-set snapshot) is never swept out from under it (H19).
            let orphan_report = mp.sweep_orphan_relay_artifacts(multipart_completing_timeout);
            metrics
                .multipart_sweep_runs_total
                .with_label_values(&["periodic"])
                .inc();
            metrics
                .multipart_sweep_duration_seconds
                .with_label_values(&["periodic"])
                .observe(begin.elapsed().as_secs_f64());
            metrics
                .multipart_swept_uploads_total
                .with_label_values(&["open"])
                .inc_by(report.swept_open_uploads);
            metrics
                .multipart_swept_uploads_total
                .with_label_values(&["completing"])
                .inc_by(report.swept_completing_uploads);
            metrics
                .multipart_sweep_reclaimed_bytes_total
                .inc_by(report.reclaimed_bytes);
            metrics
                .multipart_sweep_orphan_relay_dirs_total
                .inc_by(orphan_report.orphan_relay_dirs_removed);
            metrics
                .multipart_sweep_orphan_relay_files_total
                .inc_by(orphan_report.orphan_relay_files_removed);
            metrics
                .multipart_sweep_last_uploads_reclaimed
                .set(report.total_uploads_swept() as f64);
            metrics
                .multipart_sweep_last_reclaimed_bytes
                .set(report.reclaimed_bytes as f64);
        }
    });

    // --- Rate limiter & replay cache ---
    let rate_limiter = RateLimiter::from_tuning(&config.tuning);
    spawn_periodic("rate-limiter-cleanup", Duration::from_secs(300), {
        let rl = rate_limiter.clone();
        move || rl.cleanup_expired()
    });
    let replay_cache = init_replay_cache(&config.tuning);

    // --- Debug headers ---
    if config.tuning.debug_headers {
        info!("  Debug headers: enabled (DGP_DEBUG_HEADERS=true)");
    }

    // --- Proxy header trust ---
    // Raw read ONLY for the unset-vs-set log distinction; the truth value comes
    // from the canonical parse so the banner can't disagree with the runtime
    // (which also accepts yes/on via the tunables table).
    let trust_proxy_explicit = deltaglider_proxy::config::process_env("DGP_TRUST_PROXY_HEADERS");
    let trust_proxy = deltaglider_proxy::rate_limiter::trust_proxy_headers();
    let trusted_cidrs = deltaglider_proxy::rate_limiter::trusted_proxy_cidrs();
    if trust_proxy {
        info!(
            "  Proxy headers: trusted from {} (DGP_TRUSTED_PROXY_CIDRS) — X-Forwarded-For/X-Real-IP name the client only on connections from those networks",
            trusted_cidrs
                .iter()
                .map(|n| n.to_string())
                .collect::<Vec<_>>()
                .join(",")
        );
    } else if trust_proxy_explicit.is_none() {
        info!("  Proxy headers: untrusted (default) — behind a reverse proxy (nginx, Caddy, ALB) set DGP_TRUST_PROXY_HEADERS=true and DGP_TRUSTED_PROXY_CIDRS for per-client rate limiting and aws:SourceIp IAM conditions");
    } else {
        info!("  Proxy headers: untrusted (DGP_TRUST_PROXY_HEADERS=false) — per-IP rate limiting still works via the connection peer IP, but aws:SourceIp conditions derived from proxy headers will not match");
    }

    // --- IAM ---
    let iam_state = init_iam_state(&config);

    // --- Admin / sessions / config DB (must be before S3 router for mismatch guard) ---
    let session_store =
        Arc::new(SessionStore::new().with_secure_cookies(config.tuning.secure_cookies));
    spawn_periodic("session-cleanup", Duration::from_secs(300), {
        let sessions = session_store.clone();
        move || sessions.cleanup_expired()
    });
    let shared_config = config.clone().into_shared();
    let db_keys = resolve_config_db_keys_or_exit(&config);
    // Config versions (ETags) keyed from the DB key: stable across restarts.
    deltaglider_proxy::api::admin::install_config_version_key(db_keys.primary.expose());
    // LIST continuation tokens that carry a scan position are sealed with a
    // key derived from the DB key, so every node that shares it opens them.
    deltaglider_proxy::s3_adapter_s3s::install_list_token_keys(&db_keys);
    let (config_db, config_db_mismatch) = init_config_db(
        &db_keys,
        &iam_state,
        &config,
        state_lock_slot
            .as_ref()
            .expect("the state lock is claimed before the config DB opens"),
    );
    // The node-local job state, in its own unsynced file next to the config DB.
    let jobs_db = init_jobs_db(&db_keys, &config_db, config_db_mismatch, &config);
    // Both DBs now open with the primary key: a staged recovery key is spent.
    if !config_db_mismatch && config_db.is_some() {
        startup::clear_staged_recovery_key();
    }
    // The bucket census: a table of the jobs DB, on its own connection. No
    // jobs DB, no census (the quota is not enforced then).
    let census: Option<Arc<deltaglider_proxy::census::Census>> = jobs_db.as_ref().and_then(|_| {
        let path = deltaglider_proxy::config_db::jobs_db_path();
        match deltaglider_proxy::census::Census::open(&path, db_keys.primary.expose()) {
            Ok(c) => Some(Arc::new(c)),
            Err(e) => {
                tracing::warn!(
                    "bucket census disabled (could not open {}): {e}",
                    path.display()
                );
                None
            }
        }
    });
    // #85: counter deltas fold into an in-process pending map on the S3 path
    // (never SQLite, never a global lock); this task drains it into the DB.
    if let Some(ref census) = census {
        let census = Arc::clone(census);
        spawn_periodic_blocking(
            "census-flush",
            Duration::from_secs(config.tuning.bucket_usage_flush_secs.max(1)),
            move || census.flush_pending(),
        );
    }
    let engine = engine.with_census(census.clone());
    // The node's record of the buckets it encrypted lives in the jobs DB.
    if let Some(db) = jobs_db.as_ref() {
        engine
            .encryption_policies()
            .encrypts_record()
            .install(db.clone());
    }
    // After the DB: its IAM users (declarative ones are reconciled into it
    // by now) are credentials. A DB this key cannot read may hold users too.
    validate_auth_config(
        &config,
        config_db_mismatch || iam_state.load().has_iam_users(),
    );

    // Load the synced session-revocation snapshot so a revoke performed on any
    // instance (before this one started) is honored immediately.
    if let Some(db) = config_db.as_ref() {
        if let Ok(rows) = db.lock().await.load_session_revocations() {
            session_store.set_revocations(rows);
        }
    }

    // --- App state ---
    let write_gate = Arc::new(deltaglider_proxy::maintenance::gate::WriteGate::new());
    let maintenance_notify = Arc::new(tokio::sync::Notify::new());
    let backend_capabilities =
        Arc::new(deltaglider_proxy::coordination::BackendCapabilityCache::default());
    // Encryption needs atomic writes (N2): probe the backends of the
    // proxy-encrypted buckets now, in parallel with the capability and
    // health gates below, so their pending window (writes answer 503) is
    // one bounded probe, not the boot checks plus a probe.
    backend_capabilities.set_encrypted_plan(&config);
    let atomicity_boot_probes = deltaglider_proxy::coordination::atomicity::spawn_boot_probes(
        config.clone(),
        backend_capabilities.clone(),
    );

    // Backend write-capability gate (guard B): under multi-instance, a
    // client-writable bucket on a non-CAS named backend is a data-corruption
    // trap — die HERE, before anything serves. Single-instance: one info!
    // line, zero probes. See docs/product/how-to/backend-capability-validation.md.
    startup::validate_backend_write_capability(&config, &backend_capabilities).await;

    // Backend HEALTH gate: probe every configured backend's connectivity +
    // credentials before serving. ALL dead → exit(1) (enforce, the default);
    // some dead → degraded start, their buckets answer 503. A backend with
    // silently-broken credentials must never boot invisible again.
    let backend_health = Arc::new(deltaglider_proxy::coordination::BackendHealthCache::default());
    startup::boot_backend_health_gate(&config, &backend_health).await;

    // Multi-instance encryption witness (issue #116 P3): the first sync
    // runs before anything serves, so a node that disagrees with the
    // others about a bucket's encryption never takes a write to it.
    let encryption_witness = startup::build_encryption_witness(
        &config,
        &coordination_check,
        engine.encryption_policies().witness_gate(),
        &db_keys,
    )
    .await;
    let disk_watch = startup::install_disk_watch();
    let state = Arc::new(AppState {
        engine: ArcSwap::from_pointee(engine),
        multipart,
        metrics: metrics.clone(),
        census: census.clone(),
        reference_lock: reference_lock.clone(),
        config_db: config_db.clone(),
        jobs_db: jobs_db.clone(),
        write_gate: write_gate.clone(),
        maintenance_notify: maintenance_notify.clone(),
        backend_capabilities: backend_capabilities.clone(),
        backend_health: backend_health.clone(),
        encryption_witness: encryption_witness.clone(),
        config_db_key_mismatch: config_db_mismatch,
        coordination: coordination_check.status.clone(),
    });
    // The background writers (replication, lifecycle) ask the encryption
    // witness and the key sentinel through the maintenance gate: a refused
    // destination defers them instead of failing object after object. A
    // writer that stores bytes also waits for a critical disk; a delete
    // never does (`maintenance::probes`).
    deltaglider_proxy::maintenance::probes::install(
        &write_gate,
        Arc::downgrade(&state),
        disk_watch.clone(),
        shared_config.clone(),
    );
    // The storage wrappers skip their own writes (listing tokens, key
    // claims) into encrypted buckets on a backend without proven atomic
    // writes.
    backend_capabilities
        .attach_storage_gate(state.engine.load().encryption_policies().atomicity_gate());
    // The atomicity watch takes over from the boot probes: a bucket on a
    // backend without atomic writes serves reads only.
    let first_round = deltaglider_proxy::coordination::atomicity::spawn_watch(
        state.clone(),
        shared_config.clone(),
        Some(atomicity_boot_probes),
    );
    // Writes to an encrypted bucket fail closed (503) until its backend
    // has a verdict. The probe started at once; wait a short, bounded time
    // so a CAS backend is verified before anything serves. A slow backend
    // does not hold the start: its buckets answer 503 until the probe ends.
    if tokio::time::timeout(std::time::Duration::from_secs(3), first_round)
        .await
        .is_err()
    {
        tracing::warn!(
            "encryption: the atomic-write probe of a backend of encrypted buckets is still \
             running; writes to those buckets answer 503 until it ends"
        );
    }
    if config.tuning.boot_plaintext_check {
        startup::spawn_plaintext_refusal_check(&state, &config);
    }
    if let Some(witness) = &encryption_witness {
        witness.clone().spawn_poller(
            shared_config.clone(),
            startup::encryption_witness_poll_interval(),
        );
    }

    // Re-arm the maintenance write-gate for jobs that survived a restart
    // (boot reconcile re-queued them). MUST happen before the S3 router
    // serves: a gated bucket's writes stay blocked across the restart.
    if let Some(db) = jobs_db.as_ref() {
        let db = db.lock().await;
        write_gate.sync_from(&db);
        if let Ok(arms) = db.jobs().oneoff_gate_arms() {
            for a in arms {
                tracing::info!("maintenance: re-arming write gate for '{}'", a.key);
            }
        }
    }

    // --- Background monitors ---
    spawn_cache_monitor(&state, &metrics);
    startup::spawn_disk_monitor(&state, &shared_config, disk_watch).await;
    // #87: Tokio runtime sampler — a no-op call unless built with
    // `--cfg tokio_unstable` (see src/metrics.rs for the gating rationale).
    deltaglider_proxy::metrics::spawn_tokio_runtime_metrics_sampler(&metrics);

    // Resolve the authoritative config-file path ONCE, before anything that
    // persists config (the maintenance worker's migrate jobs AND AdminState
    // must share the same target — resolving twice risks a worker writing a
    // different file than the operator's admin applies).
    let config_file_path = cli.config.clone().or_else(Config::resolve_config_path);
    let config_mutator = deltaglider_proxy::config_apply::ConfigMutator {
        config: shared_config.clone(),
        app: state.clone(),
        persist_path: config_file_path
            .clone()
            .unwrap_or_else(|| deltaglider_proxy::config::DEFAULT_YAML_CONFIG_FILENAME.to_string()),
    };

    // Boot reconcile for migrate transients: remove `__dgmigrate_*` routes
    // that no ACTIVE migrate job references (a crashed-then-resumed job's
    // transient stays in place for the job to reuse). Runs before the
    // listener serves, so clients never see an orphaned route.
    if let Some(db) = jobs_db.as_ref() {
        let active: std::collections::HashSet<String> = {
            let db = db.lock().await;
            db.jobs()
                .oneoff_active_transient_keys()
                .unwrap_or_default()
                .into_iter()
                .collect()
        };
        let orphans = {
            let cfg = shared_config.read().await;
            deltaglider_proxy::maintenance::migrate::orphaned_transients(
                cfg.buckets.keys().map(|k| k.as_str()),
                &active,
            )
        };
        if !orphans.is_empty() {
            tracing::warn!(
                "maintenance: removing {} orphaned migration route(s): {:?}",
                orphans.len(),
                orphans
            );
            let orphans_clone = orphans.clone();
            if let Err(e) = config_mutator
                .mutate_and_apply("Orphaned migration staging routes removed", move |cfg| {
                    for k in &orphans_clone {
                        cfg.buckets.remove(k);
                        cfg.env_refs.drop_templates_under(&format!("/buckets/{k}"));
                    }
                })
                .await
            {
                tracing::warn!("maintenance: orphan-route cleanup failed: {e}");
            }
        }
    }

    // Built once here so it's in scope both for the schedulers below AND for the
    // AdminState (so run-now/verify/delete can check the active lease — H14/29/48).
    let job_plane = match jobs_db.as_ref() {
        Some(db) => {
            let (lease, peers) =
                build_coordination_lease(&config, db, &db_keys, &coordination_check).await;
            let db = db.clone();
            Some(deltaglider_proxy::api::admin::JobPlane { db, lease, peers })
        }
        None => None,
    };

    // Admission chain (lock-free, hot-swappable): bucket public prefixes plus
    // the operator's blocks. Shared with the delete jobs, which act as a
    // user and meet the same per-resource rules.
    let admission_chain: deltaglider_proxy::admission::SharedAdmissionChain =
        deltaglider_proxy::admission::build_shared_chain_from_parts(
            &config.buckets,
            &config.admission_blocks,
        );
    let mut maintenance_worker = None;
    if !config_db_mismatch {
        if let Some(deltaglider_proxy::api::admin::JobPlane { db, lease, .. }) = job_plane.as_ref()
        {
            maintenance_worker = Some(deltaglider_proxy::maintenance::worker::spawn_worker(
                config_mutator.clone(),
                db.clone(),
                lease.clone(),
                deltaglider_proxy::maintenance::delete::DeleteDeps {
                    iam: iam_state.clone(),
                    admission: admission_chain.clone(),
                },
            ));
        }
        // Job-plane lease: S3-CAS (cross-node failover) when a validated
        // coordination bucket is configured, else node-local; every kind takes it.
        if let Some(deltaglider_proxy::api::admin::JobPlane { db, lease, .. }) = job_plane.as_ref()
        {
            deltaglider_proxy::lifecycle::scheduler::spawn_scheduler(
                shared_config.clone(),
                db.clone(),
                state.clone(),
                lease.clone(),
            );
            // Reconcile scheduler — the slow (≈24h) full list-and-diff safety net.
            deltaglider_proxy::replication::scheduler::spawn_scheduler(
                shared_config.clone(),
                db.clone(),
                state.clone(),
                lease.clone(),
            );
            // Event-driven consumer — the PRIMARY trigger: drains object
            // mutations from the outbox and replicates in near-real time.
            deltaglider_proxy::replication::event_consumer::spawn_event_consumer(
                shared_config.clone(),
                db.clone(),
                state.clone(),
                lease.clone(),
            );
            deltaglider_proxy::event_delivery::spawn_dispatcher(shared_config.clone(), db.clone());
        }
    }

    // --- Public prefix snapshot (lock-free, hot-swappable) ---
    let public_prefix_snapshot: deltaglider_proxy::bucket_policy::SharedPublicPrefixSnapshot =
        std::sync::Arc::new(arc_swap::ArcSwap::new(std::sync::Arc::new(
            deltaglider_proxy::bucket_policy::PublicPrefixSnapshot::from_config(&config.buckets),
        )));

    // --- S3 router ---
    let app = deltaglider_proxy::api::s3_router::build_s3_router(
        deltaglider_proxy::api::s3_router::RouterDeps {
            state: &state,
            iam_state: &iam_state,
            metrics: &metrics,
            rate_limiter: &rate_limiter.s3_handle(),
            replay_cache: &replay_cache,
            config: &config,
            public_prefix_snapshot: &public_prefix_snapshot,
            admission_chain: &admission_chain,
            shared_config: &shared_config,
        },
    );

    // Backend-health loop: every backend is probed each interval, so a
    // backend that hangs or goes down is gated within one interval, and a
    // recovered one reopens without a restart. A request that finds a
    // backend unavailable starts a probe of that backend at once (passive
    // sink); only a failed probe gates. Without the loop nothing would
    // reopen a gated backend, so the sink needs the loop.
    if let Some(every) = deltaglider_proxy::coordination::health::health_probe_interval() {
        // `/_/ready` answers from the loop's verdicts while they are fresh.
        backend_health.set_loop_interval(every);
        deltaglider_proxy::coordination::health::install_passive_sink(
            backend_health.clone(),
            shared_config.clone(),
        );
        deltaglider_proxy::background::spawn_supervised("backend-health", {
            let health = backend_health.clone();
            let shared_config = shared_config.clone();
            move || {
                let health = health.clone();
                let shared_config = shared_config.clone();
                async move {
                    let mut tick = tokio::time::interval(every);
                    // A round with a hung backend can outlast the interval:
                    // rounds run one after another and missed ticks are
                    // skipped, so rounds never stack.
                    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                    loop {
                        tick.tick().await;
                        deltaglider_proxy::coordination::health::reprobe_all(
                            &health,
                            &shared_config,
                        )
                        .await;
                    }
                }
            }
        });
    }

    // --- External auth (OAuth/OIDC) ---
    let external_auth = {
        use deltaglider_proxy::iam::external_auth::ExternalAuthManager;
        let manager = Arc::new(ExternalAuthManager::new());
        if let Some(ref db_mutex) = config_db {
            let db = db_mutex.lock().await;
            let providers = db.load_auth_providers().unwrap_or_default();
            if !providers.is_empty() {
                manager.rebuild(&providers);
                drop(db);
                // Off the boot path: the server serves at once, a provider
                // that has not answered yet gives a retryable login error.
                manager.spawn_discovery();
                info!(
                    "  External auth: {} provider(s) configured",
                    manager.provider_names().len()
                );
            }
        }
        if let Some(warning) =
            deltaglider_proxy::api::admin::external_auth::oauth_public_url_warning(
                manager.has_providers(),
                config.public_url.as_deref(),
            )
        {
            tracing::warn!("{warning}");
        }
        // Periodic cleanup for expired pending OAuth flows (every 60s)
        spawn_periodic("oauth-pending-cleanup", Duration::from_secs(60), {
            let mgr = manager.clone();
            move || mgr.cleanup_expired_pending()
        });
        Some(manager)
    };

    // --- Config DB S3 sync ---
    let config_sync = init_config_sync(
        &config,
        &db_keys,
        &config_db,
        &iam_state,
        &external_auth,
        &session_store,
        &coordination_check,
        &jobs_db,
    )
    .await;

    coordination_check.status.attach_iam(iam_state.clone());
    // The IAM database of a node with a coordination bucket is judged only
    // once a sync confirmed it. Say so at boot, with the way out.
    if coordination_check.status.refuses_iam_users() {
        tracing::warn!(
            "IAM database not confirmed against the coordination bucket: the S3 API answers \
             503 to IAM users and /_/ready answers 503 until a sync ends well. Set {}=true \
             to serve the local IAM database meanwhile",
            deltaglider_proxy::coordination::status::SERVE_UNCONFIRMED_ENV
        );
    }

    // Start periodic config DB S3 poll (every 5 minutes)
    if let Some(ref sync) = config_sync {
        spawn_config_sync_poll(
            sync.clone(),
            &config_db,
            &iam_state,
            &external_auth,
            &session_store,
            &db_keys.primary,
        );
    }

    // What this process runs with: a change of `listen_addr`, TLS or the sync bucket is live after a restart.
    deltaglider_proxy::config::StartupBinding::bind(&config);
    let admin_state = Arc::new(AdminState {
        password_hash: parking_lot::RwLock::new(admin_password_hash),
        sessions: session_store,
        config: shared_config,
        config_file_path,
        log_reload: log_reload_handle,
        s3_state: state.clone(),
        iam_state,
        config_db: config_db.clone(),
        jobs_db: jobs_db.clone(),
        rate_limiter,
        config_sync,
        config_db_mismatch,
        external_auth,
        public_prefix_snapshot,
        admission_chain,
        job_plane,
    });

    // --- Merge UI + security headers ---
    let app = demo::ui_router(admin_state)
        .merge(app)
        // Outermost: audit entries fall back to the connection's peer IP.
        .layer(middleware::from_fn(
            deltaglider_proxy::audit::scope_request_peer,
        ));
    info!("  Dashboard: http://{}/_/", config.listen_addr);

    let tls_enabled = config.tls_enabled();
    let app = app.layer(middleware::from_fn(
        move |request: axum::extract::Request, next: axum::middleware::Next| async move {
            let mut response = next.run(request).await;
            let headers = response.headers_mut();
            headers.insert("x-content-type-options", "nosniff".parse().unwrap());
            headers.insert("x-frame-options", "DENY".parse().unwrap());
            if tls_enabled {
                headers.insert(
                    "strict-transport-security",
                    "max-age=31536000; includeSubDomains".parse().unwrap(),
                );
            }
            response
        },
    ));

    // --- Stale temp files of killed writes (F22) ---
    startup::spawn_stale_temp_sweeps(&config);

    // --- Start server ---
    let limits = deltaglider_proxy::serve::ListenerLimits::from_tuning(&config.tuning)
        .with_trusted_proxies(proxy_trust.cidrs.clone());
    if let Some(rustls_config) = rustls_config {
        let handle = axum_server::Handle::new();
        let shutdown_handle = handle.clone();
        tokio::spawn(async move {
            shutdown_signal().await;
            shutdown_handle
                .graceful_shutdown(Some(deltaglider_proxy::serve::GRACEFUL_SHUTDOWN_DEADLINE));
        });

        info!(
            "DeltaGlider Proxy listening on https://{}",
            config.listen_addr
        );
        // `serve_tls` (like `serve_plain`) surfaces the
        // peer IP to middlewares via `axum::extract::ConnectInfo`. The
        // admission chain's source-ip predicates depend on this — without
        // it, operator-authored deny rules keyed on `source_ip_list` would
        // be silently inert in the default deployment (no reverse proxy
        // setting X-Forwarded-For). See adversarial review of Phase 3b.2.b
        // for the failure mode.
        deltaglider_proxy::serve::serve_tls(listener, rustls_config, handle, app, limits).await?;
    } else {
        info!(
            "DeltaGlider Proxy listening on http://{}",
            config.listen_addr
        );
        deltaglider_proxy::serve::serve_plain(listener, app, shutdown_signal(), limits).await?;
    }

    // The backend writes of clients that left, and a running maintenance job
    // (it reaches its stop point and hands its row back, resumable at once on
    // the next boot): both are waited for at the same time, under ONE
    // deadline (`shutdown::budget`). A second signal ends the wait; the
    // flushes below always run.
    let drained = deltaglider_proxy::shutdown::drain_background(
        maintenance_worker.map(|worker| async move {
            let _ = worker.await;
        }),
        deltaglider_proxy::shutdown::budget::BACKGROUND,
        deltaglider_proxy::shutdown::hurried(),
    )
    .await;
    if drained.commits_left > 0 || !drained.worker_stopped {
        tracing::warn!(
            "shutdown stopped waiting{}: {} backend write(s) still ran, maintenance worker {}",
            if drained.hurried {
                " (second signal)"
            } else {
                ""
            },
            drained.commits_left,
            if drained.worker_stopped {
                "stopped"
            } else {
                "still ran; its job resumes after the lease lapses"
            }
        );
    }

    // #85: drain any un-flushed bucket-usage deltas. The periodic task runs
    // every DGP_BUCKET_USAGE_FLUSH_SECS; without this, a clean exit
    // (restart, deploy, SIGTERM) discards up to that window, where the old
    // write-through design lost nothing. Best-effort: a crash still loses
    // the window and a Rescan reconciles it.
    if let Some(usage) = census.as_ref() {
        usage.flush_pending();
    }

    // Object events that waited for the jobs DB are queued for one writer
    // task; write them before exit (event-outbox.md promises it). Bounded,
    // like the other shutdown drains.
    if let Some(db) = jobs_db.as_ref() {
        let bound = deltaglider_proxy::shutdown::budget::OUTBOX;
        if tokio::time::timeout(bound, deltaglider_proxy::event_outbox::flush_appends(db))
            .await
            .is_err()
        {
            tracing::warn!(
                "queued object events were not written within {}s",
                bound.as_secs()
            );
        }
    }

    info!("Server shutdown complete");
    Ok(())
}
