// SPDX-License-Identifier: BUSL-1.1

//! `deltaglider_proxy config <subcommand>` dispatcher.
//!
//! Hosts `schema`, `defaults`, `lint`, plus the admin-API wrappers
//! `apply` and `admission trace`. The old `config migrate` (TOML →
//! YAML converter) was removed together with TOML support in v1.4.1 —
//! convert on v1.4.0 if you still carry a TOML config.

use crate::config::{Config, ConfigError};
use std::io::Write;

/// Exit codes for CLI subcommands. Stable contract for CI scripts.
pub const EXIT_OK: i32 = 0;
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_IO: i32 = 3;
pub const EXIT_PARSE: i32 = 4;
pub const EXIT_HTTP: i32 = 5;
pub const EXIT_REJECTED: i32 = 6;
pub const EXIT_AUTH: i32 = 7;

/// `config schema [--out <path>]`
///
/// Emit the JSON Schema for the canonical sectioned shape. Produced from
/// `schemars` derives at build time, so the schema tracks the struct
/// automatically. Used by CI to publish `schema/deltaglider.schema.json` and
/// by YAML LSP / editor autocomplete.
pub fn schema(output: Option<&str>) -> i32 {
    emit_schema_json(output, "schema")
}

/// Produce the JSON Schema as a String (used by tests and callers that want
/// the schema without spawning the process).
pub fn schema_string() -> Result<String, ConfigError> {
    let schema = canonical_schema();
    serde_json::to_string_pretty(&schema).map_err(|e| ConfigError::Parse(e.to_string()))
}

/// JSON Schema of the canonical document: the SECTIONED shape that export,
/// persist and every doc example write. The flat runtime `Config` is only a
/// legacy input shape; a YAML LSP fed its schema flags every canonical file.
pub fn canonical_schema() -> serde_json::Value {
    served(crate::config::root_schema::<
        crate::config_sections::SectionedConfig,
    >())
}

/// JSON Schema of one section (`admission` / `access` / `storage` /
/// `advanced`), what the admin YAML editor lints a section with. `None`
/// for any other name.
pub fn section_schema(section: &str) -> Option<serde_json::Value> {
    use crate::config_sections::*;
    let root = match section {
        "admission" => crate::config::root_schema::<AdmissionSection>(),
        "access" => crate::config::root_schema::<AccessSection>(),
        "storage" => crate::config::root_schema::<StorageSection>(),
        "advanced" => crate::config::root_schema::<AdvancedSection>(),
        _ => return None,
    };
    Some(served(root))
}

/// Every served schema goes through here: the loader's leniency (a
/// whole-value `${env:NAME}` in a bool, number or enum field) is not in
/// the derives, so it is added once, after generation.
fn served(root: schemars::Schema) -> serde_json::Value {
    let mut v = serde_json::to_value(root).expect("a schemars schema serializes");
    crate::config::accept_env_refs_in_schema(&mut v);
    v
}

/// Shared emitter for `config schema` and `config defaults`. Both
/// subcommands serialize [`canonical_schema`] and write
/// the bytes to stdout or a file; the `label` parameter disambiguates
/// the operator-facing stderr message ("wrote schema to ..." vs
/// "wrote defaults to ..."). Splitting by label rather than cloning
/// the whole function body keeps future schema-specific enhancements
/// (e.g. `--resolve`, `--version`) trivial to add.
fn emit_schema_json(output: Option<&str>, label: &str) -> i32 {
    let schema = canonical_schema();
    let pretty = match serde_json::to_string_pretty(&schema) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: failed to serialize {label}: {e}");
            return EXIT_PARSE;
        }
    };
    match output {
        Some(path) => match std::fs::write(path, &pretty) {
            Ok(()) => {
                eprintln!("wrote {label} to {path}");
                EXIT_OK
            }
            Err(e) => {
                eprintln!("error: failed to write {path}: {e}");
                EXIT_IO
            }
        },
        None => {
            let stdout = std::io::stdout();
            let mut lock = stdout.lock();
            if let Err(e) = lock.write_all(pretty.as_bytes()) {
                eprintln!("error: failed to write to stdout: {e}");
                return EXIT_IO;
            }
            EXIT_OK
        }
    }
}

/// `config lint <file>`
///
/// Validate a config file offline — same logic the admin API's
/// `/config/validate` endpoint runs, minus the "log_filter parseable"
/// check (that depends on `tracing_subscriber` available only when
/// the server is built into this binary; it is, so the check runs).
///
/// Exit codes:
///
/// - 0: valid, no warnings.
/// - 0: valid, non-empty warnings emitted to stderr (warnings are
///   advisory, not fatal — matches the admin API's return shape
///   where `ok: true` can coexist with warnings).
/// - 3: file not found / unreadable.
/// - 4: parse error (empty document, shape, unknown field, bad IP/CIDR, etc.).
/// - 6: validation error (duplicate admission block name, bad
///   Reject status, `public: true` conflict, etc.).
///
/// Intended for CI: `deltaglider_proxy config lint deploy.yaml`
/// in a pre-merge workflow step.
pub fn lint(file: &str) -> i32 {
    // Read and parse. Shape-level (serde) errors surface here.
    let content = match std::fs::read_to_string(file) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: failed to read {file}: {e}");
            return EXIT_IO;
        }
    };

    // A removed shape: the error, then the converted document on stdout
    // (from the raw text, so `${env:…}` references stay).
    if let Some(converted) = crate::config::upgrade::converted_text(&content) {
        if let Some(e) = serde_yaml::from_str(&content)
            .ok()
            .and_then(|doc| crate::config::upgrade::removed_shape_error(&doc))
        {
            eprintln!("error: {file}: {e}");
        }
        return match converted {
            Ok(text) => {
                eprintln!("{file}: the converted document follows (comments are not kept)");
                print!("{text}");
                EXIT_PARSE
            }
            Err(e) => {
                eprintln!("error: {file}: cannot convert: {e}");
                EXIT_PARSE
            }
        };
    }

    // Expand ${VAR} / ${VAR:-default} exactly as the server does on load
    // (Config::from_yaml_file), so lint validates the RENDERED config and fails
    // loudly on an unset variable — catching the deploy-time hole here instead
    // of at proxy startup.
    let content = match crate::config::expand_env_vars(&content) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: {file}: {e}");
            return EXIT_PARSE;
        }
    };

    // YAML is the only supported format. A `.toml` input is rejected
    // with the actionable removal message (same contract as the server
    // load path) — lint must not silently "succeed" on a file the
    // server would refuse to load.
    if crate::config::path_is_toml(file) {
        eprintln!("error: {file}: {}", crate::config::TOML_REMOVED_MSG);
        return EXIT_PARSE;
    }

    // THE document validation step `/config/validate` and `/config/apply`
    // run (`Config::validate_document`): empty document, parse (shape and
    // semantic: unknown field, admission spec, shorthand conflict), log
    // filter, then `check_all` — fatal errors reject, the rest are warnings.
    use crate::config::DocumentRefusal as R;
    let (cfg, warnings) = match Config::validate_document(&content) {
        Ok(v) => v,
        Err(R::Empty) => {
            eprintln!("error: {file}: empty document (it would reset every field to its default)");
            return EXIT_PARSE;
        }
        // Shape and semantic parse errors are not split: exit 4 for both,
        // the message carries the distinction.
        Err(R::Parse(e)) => {
            eprintln!("error: {e}");
            return EXIT_PARSE;
        }
        Err(R::LogFilter(refusal)) => {
            eprintln!("error: {refusal}");
            return EXIT_REJECTED;
        }
        Err(R::Fatal(fatal)) => {
            for e in &fatal {
                eprintln!("error: {e}");
            }
            eprintln!("{file}: rejected — {} fatal config error(s)", fatal.len());
            return EXIT_REJECTED;
        }
    };
    // The same rule gates as the admin write pipeline. Offline there is no
    // running config, so every rule counts as changed.
    if let Err(refusal) = cfg.rule_gates(&Config::default()) {
        let (errors, kind) = (refusal.errors(), refusal.kind());
        for e in errors {
            eprintln!("error: {e}");
        }
        eprintln!("{file}: rejected — {} fatal {kind} error(s)", errors.len());
        return EXIT_REJECTED;
    }

    for w in &warnings {
        eprintln!("warning: {w}");
    }

    if warnings.is_empty() {
        eprintln!("{file}: ok");
    } else {
        eprintln!("{file}: ok with {} warning(s)", warnings.len());
    }
    EXIT_OK
}

/// `config defaults [--out <path>]`
///
/// Emit the JSON Schema for the canonical sectioned shape, which includes
/// every default value and the doc-comment description for every
/// field (produced by schemars' `title` + `description` on schema
/// properties). This is the CLI counterpart to the admin API's
/// `/config/defaults` endpoint and the backing data for YAML LSP
/// autocompletion.
///
/// Today this emits the same JSON Schema as `config schema` — the
/// two commands exist separately because the mental model is
/// different (`defaults` is about "what would I get if I left every
/// field blank?", `schema` is about "what are the shape rules?").
/// Future phases may differentiate (e.g. `defaults --version v1`
/// emits a pinned-historic defaults list, while `schema` always
/// emits the current-release JSON Schema).
pub fn defaults(output: Option<&str>) -> i32 {
    // Reuse the schemars output — it carries `default` values per
    // field plus the doc-comment description. This is what YAML LSPs
    // consume. See `emit_schema_json` for the shared emitter.
    emit_schema_json(output, "defaults")
}

// ═════════════════════════════════════════════════════════════════════════
// Phase 4 — thin wrappers over the admin API
// ═════════════════════════════════════════════════════════════════════════

/// Default URL when `--server` is omitted. Matches the default listen
/// address for a local dev instance.
const DEFAULT_SERVER_URL: &str = "http://127.0.0.1:9000";

/// Environment variable name the CLI reads for the bootstrap password
/// plaintext. We refuse to echo the password through an argv flag
/// (would leak via `ps auxww`); require it via env so operators can
/// pipe it from their secret manager.
const PASSWORD_ENV: &str = "DGP_BOOTSTRAP_PASSWORD";

/// True when the given URL sends HTTP cleartext to a non-local host.
/// Used to decide whether to warn about bootstrap-password exposure on
/// the wire. Localhost / 127.* / ::1 get a pass because the cleartext
/// never leaves the loopback interface.
///
/// Parsing is intentionally lenient: we use naive string scanning
/// (not a URL crate) because a malformed URL should NOT silence the
/// warning. On parse failure we default to "warn" — better to err
/// loudly than silently.
fn is_cleartext_to_remote(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    if !lower.starts_with("http://") {
        return false; // https:// is fine; anything else isn't our concern
    }
    // Strip scheme + optional userinfo.
    let after_scheme = &url["http://".len()..];
    let after_userinfo = after_scheme.rsplit_once('@').map_or(after_scheme, |p| p.1);

    // Host isolation: IPv6 literals arrive as `[::1]:9000`; everything
    // else as `hostname:port` / `hostname/path`. Detect the bracket form
    // first so we don't mis-split on the colons inside the address.
    let host: String = if let Some(rest) = after_userinfo.strip_prefix('[') {
        match rest.find(']') {
            Some(end) => rest[..end].to_ascii_lowercase(),
            None => return true, // malformed `[...` — warn rather than silence
        }
    } else {
        let host_end = after_userinfo
            .find([':', '/', '?'])
            .unwrap_or(after_userinfo.len());
        after_userinfo[..host_end].to_ascii_lowercase()
    };

    !matches!(host.as_str(), "localhost" | "::1") && !host.starts_with("127.")
}

/// Options shared by every admin-API subcommand. Centralising the
/// "which server, which session" concerns here keeps the per-command
/// dispatchers focused on what they actually do.
pub struct AdminClientOpts {
    /// Base URL of the server. Defaults to `DEFAULT_SERVER_URL`.
    pub server: String,
    /// Timeout for individual HTTP requests. Defaults to 30s — long
    /// enough for an apply that rebuilds the engine, short enough to
    /// surface network issues promptly.
    pub timeout_secs: u64,
}

impl Default for AdminClientOpts {
    fn default() -> Self {
        Self {
            server: DEFAULT_SERVER_URL.to_string(),
            timeout_secs: 30,
        }
    }
}

/// Build a reqwest client with a cookie jar, log into the admin API
/// using the bootstrap password from the `DGP_BOOTSTRAP_PASSWORD` env,
/// and return the ready-to-use client.
///
/// The cookie jar carries the admin session for the remainder of the
/// CLI process. When the subcommand finishes and the process exits,
/// the jar is discarded — we never persist a session to disk.
///
/// Why env var and not a `--password` flag: argv is visible in process
/// listings (`ps auxww`), which leaks the bootstrap password to any
/// other user on the machine. Env vars are per-process and the common
/// GitOps convention is to pipe secrets via env from the secret
/// manager anyway.
async fn admin_login(opts: &AdminClientOpts) -> Result<reqwest::Client, CliError> {
    let password = crate::config::process_env(PASSWORD_ENV).ok_or(CliError::MissingPassword)?;
    if password.is_empty() {
        return Err(CliError::MissingPassword);
    }

    // Warn loudly if the operator is about to send the bootstrap password
    // cleartext over a non-local HTTP link. We don't refuse — there are
    // legitimate setups (mTLS-terminating sidecar, localhost port-forward)
    // where http:// to a remote host is fine — but we shouldn't be silent
    // about the standard "forgot https://" footgun either.
    if is_cleartext_to_remote(&opts.server) {
        eprintln!(
            "warning: sending bootstrap password cleartext to a non-local http:// URL ({}). \
             Use https:// or a localhost/port-forward tunnel unless you've terminated TLS upstream.",
            opts.server
        );
    }

    let client = reqwest::Client::builder()
        .cookie_store(true)
        .timeout(std::time::Duration::from_secs(opts.timeout_secs))
        .build()
        .map_err(|e| CliError::Http(format!("failed to build HTTP client: {e}")))?;

    let url = format!("{}/_/api/admin/login", opts.server.trim_end_matches('/'));
    let resp = client
        .post(&url)
        .json(&serde_json::json!({ "password": password }))
        .send()
        .await
        .map_err(|e| CliError::Http(format!("POST {url}: {e}")))?;

    match resp.status() {
        reqwest::StatusCode::OK => Ok(client),
        reqwest::StatusCode::UNAUTHORIZED => Err(CliError::WrongPassword),
        reqwest::StatusCode::TOO_MANY_REQUESTS => Err(CliError::RateLimited),
        s => Err(CliError::Http(format!(
            "unexpected login status {s}: {}",
            resp.text().await.unwrap_or_default()
        ))),
    }
}

/// Pure: the text of an admin error body. The admin error type sends
/// `{error: <code>, message: <text>}`; `/config/apply` sends
/// `{applied: false, error: <text>}`.
fn admin_error_text(body: &serde_json::Value) -> Option<&str> {
    let text = |k: &str| {
        body.get(k)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
    };
    text("message").or_else(|| text("error"))
}

/// CLI-side error shape. Converted to exit codes + messages by the
/// dispatcher so the public API (exit codes) stays stable regardless
/// of internal refactoring.
#[derive(Debug)]
enum CliError {
    MissingPassword,
    WrongPassword,
    RateLimited,
    Io(String),
    Http(String),
    /// Admin API accepted the request but rejected the content.
    /// (Validation failure, 400/422/500 from /apply, etc.)
    Rejected(String),
}

impl CliError {
    fn exit_code(&self) -> i32 {
        match self {
            Self::MissingPassword | Self::WrongPassword => EXIT_AUTH,
            Self::RateLimited => EXIT_HTTP,
            Self::Io(_) => EXIT_IO,
            Self::Http(_) => EXIT_HTTP,
            Self::Rejected(_) => EXIT_REJECTED,
        }
    }

    fn user_message(&self) -> String {
        match self {
            Self::MissingPassword => format!(
                "error: set {PASSWORD_ENV} (the admin bootstrap password) before running admin CLIs"
            ),
            Self::WrongPassword => {
                format!("error: {PASSWORD_ENV} is set but the server rejected it")
            }
            Self::RateLimited => {
                "error: server rate-limited the login (try again in 10 minutes)".into()
            }
            Self::Io(m) => format!("error: {m}"),
            Self::Http(m) => format!("error: HTTP: {m}"),
            Self::Rejected(m) => format!("error: server rejected the request: {m}"),
        }
    }
}

/// `config apply <file> [--server URL] [--timeout SECS]`
///
/// Push a full YAML config document to a running server via
/// `POST /_/api/admin/config/apply`. The server validates, atomically
/// swaps the runtime config, and persists. The response surfaces:
///
/// - `applied: true/false` — did the in-memory swap succeed?
/// - `persisted: true/false` — did the write to the on-disk config file succeed?
/// - `requires_restart: true/false` — any applied field needs a process restart to take effect
///   (e.g. `listen_addr`, `cache_size_mb`)
/// - `warnings: [...]` — non-fatal issues the operator should see
///
/// Exit codes:
///
/// | code | meaning |
/// |-----:|---------|
/// |  0   | applied AND persisted, no restart required |
/// |  0   | applied AND persisted, restart required (stderr warns) |
/// |  6   | server rejected the apply (validation / engine rebuild) |
/// |  5   | persist failed after apply succeeded (runtime OK, disk stale) |
/// |  7   | missing/wrong `DGP_BOOTSTRAP_PASSWORD` |
/// |  3   | local IO error (file not found, unreadable, …) |
/// The confirmations that a `config apply` sends with the document.
#[derive(Debug, Default, Clone)]
pub struct ApplyConfirmations {
    /// Legacy key ids that the apply may remove (`--confirm-key-removal`).
    pub key_removal: Vec<String>,
    /// Subjects (bucket names, `backend:<name>`) that the apply may make
    /// store plaintext (`--confirm-encryption-downgrade`).
    pub encryption_downgrade: Vec<String>,
    /// Storage rows that the apply may change (`--confirm-storage-change`).
    pub storage_change: Vec<String>,
    /// The token of a change that gives requests with no key more access (`--confirm-open-access`).
    pub open_access: Option<String>,
}

pub fn apply(input: &str, opts: AdminClientOpts, confirm: &ApplyConfirmations) -> i32 {
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("error: failed to start tokio runtime: {e}");
            return EXIT_IO;
        }
    };
    match runtime.block_on(apply_async(input, opts, confirm)) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("{}", e.user_message());
            e.exit_code()
        }
    }
}

async fn apply_async(
    input: &str,
    opts: AdminClientOpts,
    confirm: &ApplyConfirmations,
) -> Result<i32, CliError> {
    let yaml =
        std::fs::read_to_string(input).map_err(|e| CliError::Io(format!("read {input}: {e}")))?;
    let raw = yaml;
    if raw.trim().is_empty() {
        return Err(CliError::Rejected(
            "refusing to apply an empty YAML body".into(),
        ));
    }

    let client = admin_login(&opts).await?;
    let base = opts.server.trim_end_matches('/');
    // Expand against the OPERATOR's environment and escape; a reference that the
    // server's export holds at the same place stays one (the server keeps that place).
    let export_url = format!("{base}/_/api/admin/config/export");
    let export = client
        .get(&export_url)
        .send()
        .await
        .map_err(|e| CliError::Http(format!("GET {export_url}: {e}")))?
        .text()
        .await
        .map_err(|e| CliError::Http(format!("GET {export_url}: {e}")))?;
    let yaml =
        crate::config::env_template::cli_document(&raw, &export, &crate::config::process_env)
            .map_err(|e| CliError::Rejected(format!("{input}: {e}")))?;
    let url = format!("{base}/_/api/admin/config/apply");

    let mut req = client.post(&url).json(&serde_json::json!({ "yaml": yaml }));
    if !confirm.key_removal.is_empty() {
        // Issue #116 review A: the server refuses to drop a bucket's
        // legacy key id unless the request confirms it.
        req = req.header("x-dgp-confirm-key-removal", confirm.key_removal.join(","));
    }
    if !confirm.encryption_downgrade.is_empty() {
        // Issue #116 P3: the server refuses a change that makes a bucket
        // store plaintext where it encrypted unless the request confirms it.
        req = req.header(
            crate::config::CONFIRM_ENCRYPTION_DOWNGRADE_HEADER,
            confirm.encryption_downgrade.join(","),
        );
    }
    if !confirm.storage_change.is_empty() {
        req = req.header(
            crate::config::CONFIRM_STORAGE_CHANGE_HEADER,
            confirm.storage_change.join(","),
        );
    }
    if let Some(token) = &confirm.open_access {
        req = req.header(crate::config::CONFIRM_OPEN_ACCESS_HEADER, token);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| CliError::Http(format!("POST {url}: {e}")))?;

    let status = resp.status();
    let body: serde_json::Value = resp.json().await.map_err(|e| {
        CliError::Http(format!(
            "response from {url} was not JSON (status {status}): {e}"
        ))
    })?;

    // Surface the server's warnings verbatim so the operator sees everything
    // the admin GUI would show: the ones this document introduces, then the
    // ones the running config already produces (a deprecation shows on
    // every apply).
    for (field, prefix) in [
        ("warnings", "warning"),
        (
            "existing_warnings",
            "warning (already in the running config)",
        ),
    ] {
        for w in body
            .get(field)
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
        {
            if let Some(s) = w.as_str() {
                eprintln!("{prefix}: {s}");
            }
        }
    }
    // Buckets that start to encrypt with objects in them: the server opened
    // their conversion windows and queued the re-encrypt jobs.
    let listed = |field: &str| {
        body.get(field)
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default()
    };
    let text = |c: &serde_json::Value, f: &str| {
        c.get(f).and_then(|v| v.as_str()).unwrap_or("?").to_string()
    };
    for c in listed("conversions") {
        let id = c.get("job_id").and_then(|v| v.as_i64()).unwrap_or_default();
        eprintln!(
            "conversion: bucket '{}' (run {}): re-encrypt job maintenance:{id} queued",
            text(&c, "bucket"),
            text(&c, "run")
        );
    }
    for c in listed("conversions_without_job") {
        eprintln!(
            "conversion: bucket '{}' (run {}): no job queued: {}",
            text(&c, "bucket"),
            text(&c, "run"),
            text(&c, "reason")
        );
    }

    let applied = body
        .get("applied")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let persisted = body
        .get("persisted")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let requires_restart = body
        .get("requires_restart")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    if !status.is_success() || !applied {
        if let Some(token) = body.pointer("/open_access/token").and_then(|v| v.as_str()) {
            eprintln!("to confirm the access change, run again with --confirm-open-access {token}");
        }
        let error = admin_error_text(&body).unwrap_or("(no error message)");
        return Err(CliError::Rejected(format!("{status}: {error}")));
    }

    if !persisted {
        eprintln!(
            "warning: config applied in memory but NOT persisted — the next restart will revert"
        );
        return Ok(EXIT_HTTP); // EXIT_HTTP distinguishes "half-applied" from clean success
    }

    eprintln!("applied: yes");
    eprintln!("persisted: yes");
    if requires_restart {
        eprintln!("restart: required for some fields (see warnings)");
    }

    Ok(EXIT_OK)
}

/// `witness publish <subject>... [--confirm-encryption-downgrade S]...`
///
/// Publish THIS instance's encryption of the named storages to the
/// multi-instance encryption witness
/// (`POST /_/api/admin/encryption-witness/publish`). Exit: `0` published;
/// `6` refused (unknown subject, unconfirmed downgrade, single instance);
/// `5` HTTP error (the coordination bucket did not answer); `7` password.
pub fn witness_publish(subjects: &[String], confirm: &[String], opts: AdminClientOpts) -> i32 {
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("error: failed to start tokio runtime: {e}");
            return EXIT_IO;
        }
    };
    match runtime.block_on(witness_publish_async(subjects, confirm, opts)) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("{}", e.user_message());
            e.exit_code()
        }
    }
}

async fn witness_publish_async(
    subjects: &[String],
    confirm: &[String],
    opts: AdminClientOpts,
) -> Result<i32, CliError> {
    let client = admin_login(&opts).await?;
    let url = format!(
        "{}/_/api/admin/encryption-witness/publish",
        opts.server.trim_end_matches('/')
    );
    let mut req = client
        .post(&url)
        .json(&serde_json::json!({ "storages": subjects }));
    if !confirm.is_empty() {
        req = req.header(
            crate::config::CONFIRM_ENCRYPTION_DOWNGRADE_HEADER,
            confirm.join(","),
        );
    }
    let resp = req
        .send()
        .await
        .map_err(|e| CliError::Http(format!("POST {url}: {e}")))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if status.is_success() {
        println!("{text}");
        return Ok(EXIT_OK);
    }
    let error = serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|v| admin_error_text(&v).map(str::to_string))
        .unwrap_or(text);
    if status.is_server_error() {
        return Err(CliError::Http(format!("{status}: {error}")));
    }
    Err(CliError::Rejected(format!("{status}: {error}")))
}

/// `admission trace --method M --path P [--query Q] [--header NAME:VALUE]...
/// [--source-ip IP] [--user-id ID] [--form-key KEY] [--server URL]`
///
/// Follow a synthetic request through the server's live path via
/// `POST /_/api/admin/config/trace`. Emits the trace as JSON on stdout
/// so it composes with `jq` in shell pipelines.
pub struct TraceArgs {
    pub method: String,
    pub path: String,
    pub query: Option<String>,
    /// `NAME:VALUE` request headers; an `authorization` one makes it signed.
    pub headers: Vec<String>,
    pub source_ip: Option<std::net::IpAddr>,
    pub user_id: Option<i64>,
    pub form_key: Option<String>,
}

/// Pure: the request body of a trace.
fn trace_body(args: &TraceArgs) -> Result<serde_json::Value, CliError> {
    let mut headers = serde_json::Map::new();
    for header in &args.headers {
        let (name, value) = header.split_once(':').ok_or_else(|| {
            CliError::Rejected(format!("--header {header:?}: write it as NAME:VALUE"))
        })?;
        headers.insert(
            name.trim().to_ascii_lowercase(),
            serde_json::Value::String(value.trim().to_string()),
        );
    }
    let mut body = serde_json::json!({
        "method": args.method,
        "path": args.path,
        "headers": headers,
    });
    let fields = body.as_object_mut().expect("just constructed as an object");
    if let Some(q) = &args.query {
        fields.insert("query".into(), q.clone().into());
    }
    if let Some(ip) = args.source_ip {
        fields.insert("source_ip".into(), ip.to_string().into());
    }
    if let Some(id) = args.user_id {
        fields.insert("user_id".into(), id.into());
    }
    if let Some(key) = &args.form_key {
        fields.insert("form_key".into(), key.clone().into());
    }
    Ok(body)
}

pub fn admission_trace(args: TraceArgs, opts: AdminClientOpts) -> i32 {
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("error: failed to start tokio runtime: {e}");
            return EXIT_IO;
        }
    };
    match runtime.block_on(admission_trace_async(args, opts)) {
        Ok(()) => EXIT_OK,
        Err(e) => {
            eprintln!("{}", e.user_message());
            e.exit_code()
        }
    }
}

async fn admission_trace_async(args: TraceArgs, opts: AdminClientOpts) -> Result<(), CliError> {
    let client = admin_login(&opts).await?;
    let url = format!(
        "{}/_/api/admin/config/trace",
        opts.server.trim_end_matches('/')
    );
    let body = trace_body(&args)?;

    let resp = client
        .post(&url)
        .json(&body)
        .send()
        .await
        .map_err(|e| CliError::Http(format!("POST {url}: {e}")))?;
    let status = resp.status();
    let body: serde_json::Value = resp.json().await.map_err(|e| {
        CliError::Http(format!(
            "response from {url} was not JSON (status {status}): {e}"
        ))
    })?;
    if !status.is_success() {
        return Err(CliError::Rejected(format!("{status}: {body}")));
    }

    // Pretty-print so humans can read; shell users can `| jq` for
    // machine-readable extraction.
    let pretty = serde_json::to_string_pretty(&body).unwrap_or_else(|_| body.to_string());
    println!("{pretty}");
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn trace_body_sends_headers_address_user_and_form_key() {
        let args = super::TraceArgs {
            method: "POST".into(),
            path: "/b".into(),
            query: None,
            headers: vec!["Content-Type: multipart/form-data; boundary=x".into()],
            source_ip: Some("203.0.113.5".parse().unwrap()),
            user_id: Some(7),
            form_key: Some("a.txt".into()),
        };
        assert_eq!(
            super::trace_body(&args).unwrap(),
            serde_json::json!({
                "method": "POST",
                "path": "/b",
                "headers": { "content-type": "multipart/form-data; boundary=x" },
                "source_ip": "203.0.113.5",
                "user_id": 7,
                "form_key": "a.txt",
            })
        );
        let bad = super::TraceArgs {
            headers: vec!["no-colon".into()],
            ..args
        };
        assert!(super::trace_body(&bad).is_err());
    }

    #[test]
    fn admin_error_text_prefers_the_message() {
        use serde_json::json;
        let t = |v: serde_json::Value| super::admin_error_text(&v).map(str::to_string);
        assert_eq!(
            t(json!({"error": "unauthorized", "message": "sign in"})),
            Some("sign in".into())
        );
        assert_eq!(
            t(json!({"applied": false, "error": "refused"})),
            Some("refused".into())
        );
        assert_eq!(t(json!({"ok": false})), None);
    }

    use super::*;

    #[test]
    fn test_cleartext_detection() {
        // Cases we WANT to warn on (http:// to non-loopback).
        assert!(is_cleartext_to_remote("http://example.com"));
        assert!(is_cleartext_to_remote("http://10.0.0.5:9000"));
        assert!(is_cleartext_to_remote("http://user@example.com:9000"));
        assert!(is_cleartext_to_remote("http://192.168.1.1/"));

        // Cases we DON'T warn on (loopback, any scheme we don't care about).
        assert!(!is_cleartext_to_remote("https://example.com"));
        assert!(!is_cleartext_to_remote("http://127.0.0.1:9000"));
        assert!(!is_cleartext_to_remote("http://127.0.0.1"));
        assert!(!is_cleartext_to_remote("http://localhost:9000"));
        assert!(!is_cleartext_to_remote("http://LOCALHOST"));
        assert!(!is_cleartext_to_remote("http://[::1]:9000")); // IPv6 loopback literal
        assert!(!is_cleartext_to_remote("http://127.255.255.255"));

        // Malformed input: err on the side of warning rather than silence.
        assert!(!is_cleartext_to_remote("")); // doesn't start with http://
        assert!(!is_cleartext_to_remote("not-a-url")); // ditto
    }

    /// Review 4 config-4: the schema describes the SECTIONED document (the
    /// canonical export, the persisted file and every doc example), not the
    /// flat runtime struct.
    #[test]
    fn schema_root_is_the_sectioned_shape() {
        let schema: serde_json::Value = serde_json::from_str(&schema_string().unwrap()).unwrap();
        let props = schema["properties"].as_object().unwrap();
        for section in ["admission", "access", "storage", "advanced"] {
            assert!(props.contains_key(section), "schema lacks `{section}`");
        }
        assert!(!props.contains_key("listen_addr"), "flat key at the root");
    }

    /// Review 4 config-5: lint refuses what `/config/apply` and
    /// `/config/validate` refuse (the replication gate).
    #[test]
    fn lint_refuses_duplicate_replication_rule_names() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cfg.yaml");
        let rule = |dst: &str| {
            format!(
                "    - name: r\n      source:\n        bucket: releases\n      \
                 destination:\n        bucket: {dst}\n      interval: 1h\n"
            )
        };
        std::fs::write(
            &path,
            format!(
                "storage:\n  filesystem: /var/dgp\n  replication:\n    rules:\n{}{}",
                rule("downloads"),
                rule("db-archive")
            ),
        )
        .unwrap();
        assert_eq!(lint(path.to_str().unwrap()), EXIT_REJECTED);
    }

    /// Review A13: `config lint` passed a declarative YAML that the apply
    /// refuses (and that stopped the boot before the boot contained it).
    #[test]
    fn lint_refuses_a_declarative_rule_the_apply_refuses() {
        let negated = r#"[{"effect": "Allow", "actions": ["read"], "resources": ["releases/*"], "conditions": {"StringNotLike": {"s3:prefix": ["secret/*", "private/*"]}}}]"#;
        let cases = [
            format!(
                "access:\n  iam_mode: declarative\n  iam_users:\n    - name: dana\n      \
                 access_key_id: AKDANA0000000001\n      secret_access_key: s3cr3t-dana-0001\n      \
                 permissions: {negated}\n"
            ),
            format!(
                "access:\n  iam_mode: declarative\n  iam_groups:\n    - name: Engineering\n      \
                 permissions: {negated}\n"
            ),
            "access:\n  iam_mode: declarative\n  iam_users:\n    - name: dana\n      \
             access_key_id: AKDANA0000000001\n      secret_access_key: s3cr3t-dana-0001\n      \
             groups: [Nowhere]\n"
                .to_string(),
        ];
        for yaml in cases {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("cfg.yaml");
            std::fs::write(&path, format!("storage:\n  filesystem: /var/dgp\n{yaml}")).unwrap();
            assert_eq!(
                lint(path.to_str().unwrap()),
                EXIT_REJECTED,
                "lint passed:\n{yaml}"
            );
        }
    }

    // ── Phase 4: lint + defaults ───────────────────────────────────────

    #[test]
    fn lint_accepts_valid_yaml() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cfg.yaml");
        std::fs::write(
            &path,
            r#"
storage:
  filesystem: /var/dgp
"#,
        )
        .unwrap();
        let code = lint(path.to_str().unwrap());
        assert_eq!(code, EXIT_OK);
    }

    #[test]
    fn lint_rejects_parse_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cfg.yaml");
        std::fs::write(
            &path,
            r#"
storage:
  bogus_field: true
"#,
        )
        .unwrap();
        let code = lint(path.to_str().unwrap());
        assert_eq!(code, EXIT_PARSE);
    }

    /// A file in the removed flat shape fails lint (the converted document
    /// goes to stdout); an unknown root key fails it too.
    #[test]
    fn lint_refuses_the_flat_shape_and_an_unknown_root_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cfg.yaml");
        std::fs::write(&path, "listen_addr: \"0.0.0.0:9000\"\ncache_size_mb: 64\n").unwrap();
        assert_eq!(lint(path.to_str().unwrap()), EXIT_PARSE);
        std::fs::write(
            &path,
            "advanced:\n  cache_size_mb: 64\ncache_size_mbb: 64\n",
        )
        .unwrap();
        assert_eq!(lint(path.to_str().unwrap()), EXIT_PARSE);
        std::fs::write(
            &path,
            "advanced:\n  listen_addr: \"0.0.0.0:9000\"\n  cache_size_mb: 64\n",
        )
        .unwrap();
        assert_eq!(lint(path.to_str().unwrap()), EXIT_OK);
    }

    /// Issue #116 P0.3: an unknown bucket field is a parse error that
    /// names the field (a newer release's field must not be dropped).
    /// (`encryption` itself is a known field since P1.)
    #[test]
    fn lint_refuses_an_unknown_bucket_field() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cfg.yaml");
        std::fs::write(
            &path,
            "storage:\n  buckets:\n    db-archive:\n      retention_days: 30\n",
        )
        .unwrap();
        assert_eq!(lint(path.to_str().unwrap()), EXIT_PARSE);
        std::fs::write(
            &path,
            "storage:\n  buckets:\n    db-archive:\n      public: true\n",
        )
        .unwrap();
        assert_eq!(lint(path.to_str().unwrap()), EXIT_OK);
    }

    #[test]
    fn lint_rejects_admission_duplicate_block_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cfg.yaml");
        std::fs::write(
            &path,
            r#"
admission:
  blocks:
    - name: same
      match: {}
      action: continue
    - name: same
      match: {}
      action: deny
"#,
        )
        .unwrap();
        // Duplicate-name validation surfaces as ConfigError::Parse
        // (it's a semantic violation during normalize_shorthands),
        // which the CLI splits out as EXIT_PARSE. The error message
        // must name the offending block for operator grep.
        let code = lint(path.to_str().unwrap());
        assert_eq!(code, EXIT_PARSE);
    }

    /// A config the server refuses to boot must not lint clean.
    #[test]
    fn lint_rejects_route_to_undefined_backend() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cfg.yaml");
        std::fs::write(
            &path,
            r#"
storage:
  buckets:
    releases: { backend: hetzner-fsn1 }
"#,
        )
        .unwrap();
        assert_eq!(lint(path.to_str().unwrap()), EXIT_REJECTED);
    }

    #[test]
    fn lint_missing_file_is_exit_3() {
        let code = lint("/nonexistent/path/to/nothing.yaml");
        assert_eq!(code, EXIT_IO);
    }

    #[test]
    fn lint_rejects_toml_input() {
        // TOML support was removed in v1.4.1 — lint must refuse a .toml
        // input rather than mis-parse it as YAML or silently pass it.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cfg.toml");
        std::fs::write(&path, "listen_addr = \"127.0.0.1:9000\"\n").unwrap();
        let code = lint(path.to_str().unwrap());
        assert_eq!(code, EXIT_PARSE);
    }

    #[test]
    fn defaults_emits_json_schema_with_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.json");
        let code = defaults(Some(path.to_str().unwrap()));
        assert_eq!(code, EXIT_OK);
        let content = std::fs::read_to_string(&path).unwrap();
        // Must be valid JSON and carry at least one known field.
        let parsed: serde_json::Value = serde_json::from_str(&content).unwrap();
        // Sectioned root: the field lives in a section definition.
        let has_max_delta_ratio = ["$defs", "definitions"].iter().any(|k| {
            parsed[k].as_object().is_some_and(|d| {
                d.values()
                    .any(|v| v["properties"]["max_delta_ratio"].is_object())
            })
        });
        assert!(
            has_max_delta_ratio,
            "defaults output must include max_delta_ratio, got:\n{content}"
        );
    }
}
