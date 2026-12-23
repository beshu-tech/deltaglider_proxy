// SPDX-License-Identifier: BUSL-1.1

//! The proxy child process: port leases, the shared test credentials,
//! `TestServer` and its builder, spawn, stop and respawn.

use super::*;
use aws_credential_types::Credentials;
use aws_sdk_s3::config::{BehaviorVersion, Region};
use aws_sdk_s3::Client;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use tempfile::TempDir;
use tokio::time::sleep;

/// First port the harness hands out, and how many it cycles through.
const PORT_BASE: u32 = 19000;
const PORT_SPAN: u32 = 40000;

/// Per-process cursor into the port range.
static PORT_COUNTER: AtomicU32 = AtomicU32::new(0);

/// A port reserved for one [`TestServer`] across EVERY test process on the
/// machine, for the server's whole life (respawns included).
///
/// A per-process counter plus a probe-bind was not enough: two concurrent
/// `cargo test` processes (parallel CI jobs, several sessions on one dev
/// box) both started at 19000, both saw a port free, and a test then talked
/// to the OTHER process's proxy (AccessDenied on seed PUTs, another test's
/// maintenance gate, "exited before becoming ready"). The reservation is an
/// advisory lock (`flock`) on `<tmp>/dgp-test-ports/<port>.lock`: the kernel
/// drops it when the holder exits, so a crashed run leaks nothing. The
/// probe-bind still skips ports that non-harness processes hold.
pub struct PortLease {
    port: u16,
    _lock: std::fs::File,
}

impl PortLease {
    pub fn port(&self) -> u16 {
        self.port
    }
}

/// Path of the lock file that reserves `port` (see [`PortLease`]).
pub fn port_lock_path(port: u16) -> std::path::PathBuf {
    std::env::temp_dir()
        .join("dgp-test-ports")
        .join(format!("{port}.lock"))
}

/// Reserve the next port no harness process holds and nothing is bound to.
pub fn lease_free_port() -> PortLease {
    let dir = port_lock_path(0).parent().unwrap().to_path_buf();
    std::fs::create_dir_all(&dir).expect("create port lock dir");
    for _ in 0..PORT_SPAN {
        let n = PORT_COUNTER.fetch_add(1, Ordering::SeqCst);
        let port = (PORT_BASE + n % PORT_SPAN) as u16;
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(port_lock_path(port))
            .expect("open port lock file");
        // Held by another test process (or another lease in this one).
        if lock.try_lock().is_err() {
            continue;
        }
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return PortLease { port, _lock: lock };
        }
    }
    panic!(
        "no free test port in {PORT_BASE}..{}",
        PORT_BASE + PORT_SPAN
    );
}

/// SigV4 credentials every [`TestServer`] gets unless the test calls
/// [`TestServerBuilder::open_access`]. Auth is ON by default so the suite
/// exercises the same auth pipeline as production; open access is opt-in.
pub const TEST_ACCESS_KEY: &str = "test";
pub const TEST_SECRET_KEY: &str = "test";

/// Known bootstrap password used by all test servers.
pub const TEST_BOOTSTRAP_PASSWORD: &str = "testpass";

/// Deterministic bcrypt hash of [`TEST_BOOTSTRAP_PASSWORD`] (cost 4).
///
/// The admin-login verifier of every default [`TestServer`]. A fresh
/// `bcrypt::hash(...)` per build would give each server a different salt and
/// hash; a stable constant keeps multi-process scenarios (HA replicas that
/// share one admin password) and the `mismatch_boot_test` legacy-key path
/// deterministic. It is NOT the config DB key: that is
/// [`TEST_CONFIG_DB_KEY`] (sync servers) or a per-server key file.
pub const TEST_BOOTSTRAP_PASSWORD_HASH: &str =
    "$2b$04$s7/yy6Z363jZoQodArpuDeP00U.zE1QPi0bxM/o9BOZDs6tDbss5q";

/// Stands for `127.0.0.1:<leased port>` in a document passed to
/// [`TestServer::from_config_document`].
pub const LISTEN_ADDR_PLACEHOLDER: &str = "__DGP_TEST_LISTEN_ADDR__";

/// `DGP_CONFIG_DB_KEY` for every server built with a config sync bucket: HA
/// replicas share one encrypted DB, so they need one key (the proxy refuses
/// to start with a sync bucket and no env key). A test that wants a replica
/// with another key sets `.env("DGP_CONFIG_DB_KEY", ...)`.
pub const TEST_CONFIG_DB_KEY: &str = "test-config-db-key-0123456789abcdef0123456789abcdef";

/// Test server wrapper that spawns a real deltaglider_proxy binary
pub struct TestServer {
    process: Child,
    port: u16,
    /// Keeps `port` reserved against other test processes until drop.
    _port_lease: PortLease,
    _data_dir: Option<TempDir>,
    /// Per-instance spool directory (`DGP_SPOOL_DIR`) so parallel tests never
    /// share cached references or temp files in the system temp dir.
    _spool_dir: TempDir,
    bucket: String,
    /// Auth credentials for the test server (None = open access).
    auth_creds: Option<(String, String)>,
    /// Absolute path of the config file the server was spawned with (via
    /// `DGP_CONFIG`). Exposed so tests can verify that admin-API config
    /// mutations persist to this specific file rather than to a
    /// CWD-relative default.
    config_path: std::path::PathBuf,
    /// Extra environment variables used when respawning this server.
    extra_env: Vec<(String, String)>,
    /// See [`TestServerBuilder::production_security_defaults`].
    production_security: bool,
    /// The listener speaks HTTPS (see [`TestServerBuilder::tls`]).
    tls: bool,
    /// Name of the test thread that spawned the server, for the 5xx check
    /// ([`expect_server_errors`]).
    test_name: Option<String>,
}

/// THE command for the proxy binary in a test: every test that runs the
/// binary builds its command here (source guard
/// `integration_test_spawns_end_with_their_parent`). A child of this command
/// ends with the thread that spawned it, so a killed or crashed `cargo test`
/// leaves no proxy behind (one such proxy ran for 31 hours and held a host
/// build slot).
pub fn proxy_binary() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_deltaglider_proxy"));
    end_with_parent(&mut cmd);
    cmd
}

/// Linux: the kernel sends the child a signal when the thread that spawned
/// it ends (`PR_SET_PDEATHSIG`; the test thread or runtime worker lives as
/// long as its test, and `TestServer` drops inside it). The signal is
/// SIGKILL, and SIGTERM under coverage, where the proxy must exit in a
/// normal way to write its profile. Other systems have no such call: there a
/// child still ends through [`TestServer`]'s `Drop`, but not when the test
/// process is killed.
#[cfg(target_os = "linux")]
fn end_with_parent(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    let signal = if std::env::var_os("LLVM_PROFILE_FILE").is_some() {
        libc::SIGTERM
    } else {
        libc::SIGKILL
    };
    // SAFETY: getpid has no preconditions.
    let parent = unsafe { libc::getpid() };
    // SAFETY: the closure runs between fork and exec and calls only
    // async-signal-safe functions (prctl, getppid, raise).
    unsafe {
        cmd.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, signal as libc::c_ulong) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            // The parent can end between fork and prctl: the signal is then
            // never sent, so the child checks it here. The check covers the
            // parent process (its id), not the spawning thread: a thread that
            // ends in this gap, in a process that goes on, is not seen.
            if libc::getppid() != parent {
                libc::raise(signal);
            }
            Ok(())
        });
    }
}

#[cfg(not(target_os = "linux"))]
fn end_with_parent(_cmd: &mut Command) {}

/// The proxy child command every spawn path shares (first spawn and both
/// respawns), so the harness env is defined once.
///
/// Hermetic: every `DGP_*` variable of the parent process (a developer
/// shell, a CI job `env:`) is removed, so a test sees the same child env
/// locally and in CI. The two test-convenience relaxations are set here,
/// per child, instead of job-wide in CI:
/// - `DGP_BACKEND_ALLOW_LOCAL=true`: tests use http://127.0.0.1 MinIO and
///   dead local endpoints, which the SSRF guard refuses by default.
/// - `DGP_REPLAY_WINDOW_SECS=0`: the SDK signs at one-second granularity, so
///   two identical assertion-style mutations in one second collide.
///
/// `production_security` leaves both at their production defaults.
fn proxy_command(
    config_path: &std::path::Path,
    spool_dir: &std::path::Path,
    production_security: bool,
) -> Command {
    let mut cmd = proxy_binary();
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("DGP_") {
            cmd.env_remove(key);
        }
    }
    // cwd = the temp config dir: the proxy writes state files
    // (`.deltaglider_bootstrap_hash`) relative to its cwd, and those
    // must never land in the repo root (see `spawns_set_current_dir`).
    cmd.current_dir(config_path.parent().expect("config dir"))
        .env("DGP_CONFIG", config_path)
        .env("DGP_SPOOL_DIR", spool_dir)
        .env("RUST_LOG", "deltaglider_proxy=warn")
        .env("DGP_DEBUG_HEADERS", "true")
        // The test client is the "reverse proxy": its X-Forwarded-For names
        // the client, so tests key per-IP state on distinct addresses.
        .env("DGP_TRUST_PROXY_HEADERS", "true")
        .env("DGP_TRUSTED_PROXY_CIDRS", "127.0.0.0/8,::1/128")
        // Boot backend-health probe: OFF by default in the harness — many
        // tests deliberately spawn against dead/absent endpoints and must
        // not exit(1) or pay probe timeouts. Gate tests opt back in via
        // .env("DGP_BOOT_BACKEND_PROBE", "enforce").
        .env("DGP_BOOT_BACKEND_PROBE", "off")
        // Boot plaintext sample: OFF by default in the harness — its LIST
        // and HEADs on the shared MinIO bucket would land in the request
        // counts of other tests. Its own test opts back in.
        .env("DGP_BOOT_PLAINTEXT_CHECK", "false")
        // The disk monitor: a healthy 50% free, whatever the host has. A
        // test that needs another level sets the seam itself; none depends on
        // the real free space of the machine (a 19 GiB host sits at level
        // high of the real thresholds).
        .env("DGP_TEST_DISK_MONITOR_FREE_PERCENT", "50")
        // The boot sizing of the spool (budget, per-upload limit,
        // `max_object_size`) reads the free space of the spool directory: the
        // same 80 GiB on every host, so no limit depends on the machine. A
        // test that needs another size sets the seam itself.
        .env(
            "DGP_TEST_DISK_FREE_BYTES",
            (80u64 * 1024 * 1024 * 1024).to_string(),
        );
    if !production_security {
        cmd.env("DGP_BACKEND_ALLOW_LOCAL", "true")
            .env("DGP_REPLAY_WINDOW_SECS", "0");
    }
    cmd
}

/// The one place that starts a proxy child: [`minio_encryption_refusal`] judges the config file
/// as it is NOW (a respawn after a file edit too) and the final environment of `cmd`.
fn spawn_proxy(
    cmd: &mut Command,
    config_path: &std::path::Path,
    server_bucket: &str,
) -> std::io::Result<Child> {
    let env = |name: &str| {
        cmd.get_envs()
            .find(|(k, _)| *k == std::ffi::OsStr::new(name))
            .and_then(|(_, v)| v.map(|v| v.to_string_lossy().into_owned()))
    };
    let config = std::fs::read_to_string(config_path).unwrap_or_default();
    let refusal = minio_encryption_refusal(
        &config,
        &minio_endpoint_url(),
        env("DGP_ENCRYPTION_KEY").is_some(),
        env("DGP_BOOT_PLAINTEXT_CHECK").as_deref(),
        is_unique_bucket(&real_bucket_of(&config, server_bucket)),
    );
    if let Some(why) = refusal {
        panic!("{why}");
    }
    cmd.spawn()
}

/// The real name of the server's bucket in `config`: its `alias`, else the name.
fn real_bucket_of(config: &str, bucket: &str) -> String {
    serde_yaml::from_str::<serde_yaml::Value>(config)
        .ok()
        .and_then(|d| {
            d.get("storage")?
                .get("buckets")?
                .get(bucket)?
                .get("alias")?
                .as_str()
                .map(str::to_string)
        })
        .unwrap_or_else(|| bucket.to_string())
}

/// Why a proxy may not start on this config. A backend-wide proxy key on the shared MinIO account
/// makes EVERY bucket of the account (`deltaglider-test`, `integration-test`) a bucket that
/// encrypts: a write, a boot check or an apply then seals or converts the plaintext that other
/// tests read. A per-bucket key is fine. A server with a backend-wide key there must use a
/// `unique_bucket` as its own bucket, and the boot plaintext check (it lists every bucket of the
/// account) must stay off. The rule judges YAML, `DGP_ENCRYPTION_KEY` and a later config-file
/// edit alike. Pure.
fn minio_encryption_refusal(
    config: &str,
    minio_endpoint: &str,
    env_key: bool,
    boot_check: Option<&str>,
    server_bucket_is_unique: bool,
) -> Option<String> {
    let doc: serde_yaml::Value = serde_yaml::from_str(config).ok()?;
    let backends = doc.get("storage")?.get("backends")?.as_sequence()?;
    let endpoint = |b: &serde_yaml::Value| {
        b.get("endpoint")
            .and_then(|e| e.as_str())
            .map(|e| e.trim_end_matches('/').to_string())
    };
    let on_minio = |b: &&serde_yaml::Value| {
        b.get("type").and_then(|t| t.as_str()) == Some("s3")
            && endpoint(b).as_deref() == Some(minio_endpoint.trim_end_matches('/'))
    };
    let wide_key = |b: &serde_yaml::Value| {
        env_key
            || b.get("encryption")
                .and_then(|e| e.get("mode"))
                .and_then(|m| m.as_str())
                == Some("aes256-gcm-proxy")
    };
    let names: Vec<&str> = backends
        .iter()
        .filter(on_minio)
        .filter(|b| wide_key(b))
        .filter_map(|b| b.get("name").and_then(|n| n.as_str()))
        .collect();
    if names.is_empty() {
        return None;
    }
    if !server_bucket_is_unique {
        return Some(format!(
            "backend(s) {names:?} sit on the shared MinIO and hold a backend-wide proxy key, so \
             every bucket of the account would encrypt, including the shared test buckets. Give \
             the server a `common::unique_bucket`, or put the key on a bucket of its own \
             (`buckets.<unique>.encryption`)"
        ));
    }
    if boot_check.is_some_and(|v| env_flag_on(Some(v))) {
        return Some(format!(
            "backend(s) {names:?} sit on the shared MinIO and hold a backend-wide proxy key: \
             DGP_BOOT_PLAINTEXT_CHECK must stay off, because the check lists every bucket of the \
             account"
        ));
    }
    None
}

impl TestServer {
    // ── Builder ──

    /// Returns a builder for configuring and spawning a test server.
    pub fn builder() -> TestServerBuilder {
        TestServerBuilder::default()
    }

    /// The process id of the proxy child.
    pub fn pid(&self) -> u32 {
        self.process.id()
    }

    // ── Convenience factory methods (delegate to builder) ──

    /// Start a test server with filesystem backend (no Docker needed)
    pub async fn filesystem() -> Self {
        Self::builder().build().await
    }

    /// Start a test server with S3 backend (needs MinIO running)
    pub async fn s3() -> Self {
        Self::builder()
            .s3_endpoint(&minio_endpoint_url())
            .bucket(MINIO_BUCKET)
            .build()
            .await
    }

    /// Start a test server with S3 backend pointing at a custom endpoint/bucket.
    pub async fn s3_with_endpoint(endpoint: &str, bucket: &str) -> Self {
        Self::builder()
            .s3_endpoint(endpoint)
            .bucket(bucket)
            .build()
            .await
    }

    // ── Shared spawn logic ──

    /// Allocate a port, write a YAML config, spawn the proxy, wait for readiness,
    /// and create the test bucket. All factory methods delegate here.
    #[allow(clippy::too_many_arguments)]
    async fn spawn_with_config(
        config_body: &str,
        bucket: &str,
        data_dir: Option<TempDir>,
        auth_creds: Option<(String, String)>,
        encryption_key: Option<String>,
        extra_env: Vec<(String, String)>,
        production_security: bool,
        tls: bool,
    ) -> Self {
        let port_lease = lease_free_port();
        let port = port_lease.port();

        // Every document names its listen address with the placeholder.
        assert!(
            config_body.contains(LISTEN_ADDR_PLACEHOLDER),
            "the config document must name its listen address as {LISTEN_ADDR_PLACEHOLDER}"
        );
        let full_config =
            config_body.replace(LISTEN_ADDR_PLACEHOLDER, &format!("127.0.0.1:{port}"));

        // Write config to a temp file inside a per-instance directory.
        // config_db_path() derives the DB path from the config file's parent,
        // so each test instance MUST have its own directory to avoid sharing
        // the encrypted config DB (which causes mismatch errors).
        let config_dir = match &data_dir {
            Some(d) => d.path().to_path_buf(),
            None => {
                let d = tempfile::tempdir().expect("Failed to create config temp dir");
                // Leak the TempDir so it lives until the test process ends
                let path = d.path().to_path_buf();
                std::mem::forget(d);
                path
            }
        };
        let config_path = config_dir.join("test.yaml");
        std::fs::write(&config_path, &full_config).expect("Failed to write test config");
        let spool_dir = tempfile::tempdir().expect("Failed to create spool temp dir");

        let mut cmd = proxy_command(&config_path, spool_dir.path(), production_security);
        if let Some(ref key) = encryption_key {
            cmd.env("DGP_ENCRYPTION_KEY", key);
        }
        for (key, value) in &extra_env {
            cmd.env(key, value);
        }
        let process = spawn_proxy(&mut cmd, &config_path, bucket).expect("Failed to start server");

        let mut server = Self {
            process,
            port,
            _port_lease: port_lease,
            _data_dir: data_dir,
            _spool_dir: spool_dir,
            bucket: bucket.to_string(),
            auth_creds,
            config_path,
            extra_env,
            production_security,
            tls,
            test_name: std::thread::current().name().map(str::to_string),
        };
        let held = server.probe_is_held(&[]);
        server.wait_ready(held).await;
        // The SDK client does not trust the test certificate; TLS tests
        // make their own requests.
        if !tls {
            server.ensure_bucket().await;
        }
        server
    }

    /// Spawn the proxy from a complete config document instead of the
    /// builder's generated one. The document must carry
    /// [`LISTEN_ADDR_PLACEHOLDER`] where the listen address goes;
    /// `data_dir` owns every filesystem backend path in it. `bucket` is
    /// created through the S3 API, signed with `auth`.
    pub async fn from_config_document(
        document: &str,
        data_dir: TempDir,
        auth: (&str, &str),
        bucket: &str,
        extra_env: Vec<(String, String)>,
    ) -> Self {
        assert!(
            document.contains(LISTEN_ADDR_PLACEHOLDER),
            "the config document must name its listen address as {LISTEN_ADDR_PLACEHOLDER}"
        );
        Self::spawn_with_config(
            document,
            bucket,
            Some(data_dir),
            Some((auth.0.to_string(), auth.1.to_string())),
            None,
            extra_env,
            false,
            false,
        )
        .await
    }

    // ── Instance methods ──

    /// `/_/ready` lists `atomic_writes` only for backends of encrypted
    /// buckets; `checking` means no verdict yet. Any other answer ends the wait.
    async fn atomic_verdicts_ended(&self, client: &reqwest::Client) -> bool {
        let url = format!("{}/_/ready", self.endpoint());
        let Ok(resp) = client.get(&url).send().await else {
            return false;
        };
        let Ok(body) = resp.json::<serde_json::Value>().await else {
            return true;
        };
        !body["atomic_writes"]
            .as_object()
            .is_some_and(|m| m.values().any(|v| v == "checking"))
    }

    /// Does this spawn delay the atomic-write probe on purpose (a test of the
    /// pending state)? Then the harness must not wait for its verdict.
    fn probe_is_held(&self, extra: &[(&str, &str)]) -> bool {
        const HOLD: &str = "DGP_TEST_ATOMICITY_PROBE_DELAY_MS";
        self.extra_env.iter().any(|(k, _)| k == HOLD) || extra.iter().any(|(k, _)| *k == HOLD)
    }

    /// Wait for the health endpoint, then (unless `probe_held`) for the
    /// atomic-write verdict of every backend of encrypted buckets: until it
    /// ends, writes to those buckets answer 503, so a first PUT would flake.
    async fn wait_ready(&mut self, probe_held: bool) {
        // Use the health endpoint instead of raw TCP connect — the HTTP server
        // may accept TCP connections before routes and middleware are fully
        // initialized, causing "connection refused" on the first real request.
        let health_url = format!("{}/_/health", self.endpoint());
        let client = reqwest::Client::builder()
            .no_proxy()
            // Readiness only: the TLS tests verify the certificate themselves.
            .danger_accept_invalid_certs(self.tls)
            .timeout(Duration::from_secs(2))
            .build()
            .expect("health check client");

        // 60 s wall-clock budget. The old 15 s was enough on an idle box but
        // not on the shared CI host under a load average past 50. A proxy
        // that actually exits is still caught immediately below.
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while std::time::Instant::now() < deadline {
            // Check the child process FIRST. If an earlier stray
            // server is holding our port, our child will fail to bind
            // and exit non-zero — we must detect that before the
            // health check, otherwise we'd observe the stray server's
            // /health and incorrectly report ready, then the test
            // fires requests at a server whose auth config it doesn't
            // know (classic cause of "AccessDenied" with no obvious
            // explanation).
            if let Ok(Some(status)) = self.process.try_wait() {
                // The child inherits stderr, so its OWN error line (the real
                // cause) is already in this test's output — but it is printed
                // when the child dies, which with parallel tests can be many
                // lines above this panic. Point at it instead of asserting a
                // single cause: this message used to claim a port collision,
                // which sent readers chasing `lsof` while the actual failure
                // was a startup validation error sitting further up the log.
                panic!(
                    "Test proxy on port {} exited before becoming ready: {status}.\n\
                     Look for the proxy's own `Error:`/`FATAL` line ABOVE this panic — \
                     that is the real cause. Common ones:\n\
                     - config/backend validation rejected the config (e.g. an http:// \
                       S3 endpoint without DGP_BACKEND_ALLOW_LOCAL=true)\n\
                     - a required credential/env var missing for this test's config\n\
                     - the port really is taken by a stray process (`lsof -i :{}`)",
                    self.port, self.port
                );
            }

            if let Ok(resp) = client.get(&health_url).send().await {
                if resp.status().is_success()
                    && (probe_held || self.atomic_verdicts_ended(&client).await)
                {
                    return;
                }
            }

            sleep(Duration::from_millis(100)).await;
        }

        let _ = self.process.kill();
        panic!(
            "Timed out waiting for server health on 127.0.0.1:{}",
            self.port
        );
    }

    /// Create the test bucket via the S3 API (replaces the removed DGP_BUCKET auto-create)
    async fn ensure_bucket(&self) {
        let client = self.s3_client().await;
        let _ = client.create_bucket().bucket(&self.bucket).send().await;
    }

    /// Create an S3 client configured for this test server (uses server's auth creds if set).
    pub async fn s3_client(&self) -> Client {
        let (key, secret) = match &self.auth_creds {
            Some((k, s)) => (k.as_str(), s.as_str()),
            None => ("test", "test"),
        };
        self.s3_client_with_creds(key, secret).await
    }

    /// Raw-HTTP client for hand-built S3 requests: signs with this server's
    /// credentials (unsigned when the server has open access).
    pub fn http(&self) -> S3Http {
        match &self.auth_creds {
            Some((k, s)) => S3Http::signed(k, s),
            None => S3Http::unsigned(),
        }
    }

    /// Create an S3 client with specific credentials.
    pub async fn s3_client_with_creds(&self, access_key: &str, secret_key: &str) -> Client {
        let credentials = Credentials::new(access_key, secret_key, None, None, "test");

        let config = aws_sdk_s3::Config::builder()
            .behavior_version(BehaviorVersion::latest())
            .region(Region::new("us-east-1"))
            .endpoint_url(self.endpoint())
            .credentials_provider(credentials)
            .force_path_style(true)
            // A retry hides an intermittent 5xx: the first failure must fail the test.
            .retry_config(aws_sdk_s3::config::retry::RetryConfig::disabled())
            .build();

        Client::from_conf(config)
    }

    /// Get the HTTP endpoint URL
    pub fn endpoint(&self) -> String {
        let scheme = if self.tls { "https" } else { "http" };
        format!("{scheme}://127.0.0.1:{}", self.port)
    }

    /// Get the bucket name
    pub fn bucket(&self) -> &str {
        &self.bucket
    }

    /// Path of the config file the server was spawned with. Tests can read
    /// this to verify that admin-API config mutations persist to the
    /// correct file (regression coverage for the `backends.rs`
    /// hardcoded-default-filename bug).
    pub fn config_path(&self) -> &std::path::Path {
        &self.config_path
    }

    /// Get the data directory path (filesystem backend only)
    pub fn data_dir(&self) -> Option<&std::path::Path> {
        self._data_dir.as_ref().map(|d| d.path())
    }

    /// Kill the current proxy process and spawn a new one against the SAME
    /// config file, data dir, and port — but WITHOUT `DGP_ENCRYPTION_KEY`
    /// set. Used by the B1 regression test: an operator who disables
    /// encryption must NOT get silent ciphertext-as-plaintext reads on
    /// historical encrypted objects; the storage wrapper is always in
    /// place and errors when the marker says encrypted but no key is
    /// configured.
    ///
    /// Preserves `auth_creds` and `bucket`; only the env-var side of the
    /// config changes. Falls through the same readiness probe as the
    /// initial spawn.
    pub async fn respawn_without_encryption_key(&mut self) {
        // `proxy_command` strips any inherited DGP_ENCRYPTION_KEY.
        self.respawn_with_env(&[]).await;
    }
}

/// Builder for constructing `TestServer` instances with arbitrary config knobs.
///
/// Defaults to a filesystem backend. Call `.s3_endpoint()` to switch to S3.
/// Adding a new config knob is a one-line method + one line in `build_config()`.
pub struct TestServerBuilder {
    bucket: String,
    max_delta_ratio: Option<f32>,
    max_object_size: Option<u64>,
    codec_concurrency: Option<usize>,
    /// When set, uses S3 backend pointing at this endpoint instead of filesystem.
    s3_endpoint: Option<String>,
    /// SigV4 auth credentials (access_key_id, secret_access_key).
    auth_creds: Option<(String, String)>,
    /// Per-bucket YAML snippets: (bucket_name, yaml_body)
    bucket_policies: Vec<(String, String)>,
    /// AES-256 encryption key (64-char hex). When set, DGP_ENCRYPTION_KEY env var is passed.
    encryption_key: Option<String>,
    /// Native SSE mode tag of the backend `default`: the S3Backend then
    /// applies SSE headers per PutObject. `"sse-s3"` is tested against MinIO; `"sse-kms"`
    /// would need an ARN and is out of scope for the test harness.
    native_sse_mode: Option<String>,
    /// S3 bucket for config DB sync (multi-replica HA mode). When set,
    /// `config_sync_bucket` is written to the config; server's startup
    /// downloads if newer, and every IAM mutation re-uploads.
    config_sync_bucket: Option<String>,
    /// S3 object key for config DB sync (written as `config_sync_object_key`).
    config_sync_object_key: Option<String>,
    /// Override the bootstrap password. Default: [`TEST_BOOTSTRAP_PASSWORD`].
    /// Used by HA-sync tests that want server A and server B to have
    /// DIFFERENT passwords (to verify the wrong-passphrase-rejection
    /// path).
    bootstrap_password: Option<String>,
    /// YAML fragment merged INSIDE the `storage:` section of the
    /// generated config. Intended for tests that exercise features
    /// like replication rules.
    extra_storage_yaml: Option<String>,
    /// `(section, fragment)`: YAML merged inside that section.
    extra_section_yaml: Vec<(String, String)>,
    /// The encryption block (YAML) of the backend `default`.
    default_encryption_yaml: Option<String>,
    /// Extra process environment variables for this test proxy.
    extra_env: Vec<(String, String)>,
    /// See [`Self::production_security_defaults`].
    production_security: bool,
    /// See [`Self::tls`].
    tls: Option<TestTls>,
    /// See [`Self::client_credentials_only`].
    omit_bootstrap_creds: bool,
}

/// TLS mode of a test listener.
#[derive(Clone)]
pub enum TestTls {
    /// `tls.enabled: true` with no files: the proxy generates a certificate.
    SelfSigned,
    /// A user-provided PEM certificate and key.
    Pem { cert_path: String, key_path: String },
}

impl Default for TestServerBuilder {
    fn default() -> Self {
        Self {
            bucket: "bucket".to_string(),
            max_delta_ratio: None,
            max_object_size: None,
            codec_concurrency: None,
            s3_endpoint: None,
            auth_creds: Some((TEST_ACCESS_KEY.to_string(), TEST_SECRET_KEY.to_string())),
            bucket_policies: Vec::new(),
            encryption_key: None,
            native_sse_mode: None,
            config_sync_bucket: None,
            config_sync_object_key: None,
            bootstrap_password: None,
            extra_storage_yaml: None,
            extra_section_yaml: Vec::new(),
            default_encryption_yaml: None,
            extra_env: Vec::new(),
            production_security: false,
            tls: None,
            omit_bootstrap_creds: false,
        }
    }
}

impl TestServerBuilder {
    pub fn bucket(mut self, bucket: &str) -> Self {
        self.bucket = bucket.to_string();
        self
    }

    pub fn max_delta_ratio(mut self, ratio: f32) -> Self {
        self.max_delta_ratio = Some(ratio);
        self
    }

    pub fn max_object_size(mut self, size: u64) -> Self {
        self.max_object_size = Some(size);
        self
    }

    pub fn codec_concurrency(mut self, n: usize) -> Self {
        self.codec_concurrency = Some(n);
        self
    }

    pub fn s3_endpoint(mut self, endpoint: &str) -> Self {
        self.s3_endpoint = Some(endpoint.to_string());
        self
    }

    pub fn auth(mut self, access_key_id: &str, secret_access_key: &str) -> Self {
        self.auth_creds = Some((access_key_id.to_string(), secret_access_key.to_string()));
        self
    }

    /// No SigV4 credentials: the proxy runs with `authentication: none`.
    /// Auth is on by default; call this only when the test needs unsigned
    /// requests (raw reqwest, anonymous clients, open-access behaviour).
    pub fn open_access(mut self) -> Self {
        self.auth_creds = None;
        self
    }

    /// The test's S3 clients sign with this pair, but the config carries
    /// no bootstrap SigV4 pair and no `authentication` field: the pair must
    /// come from IAM (e.g. declarative `iam_users`).
    pub fn client_credentials_only(mut self, access_key_id: &str, secret_access_key: &str) -> Self {
        self.auth_creds = Some((access_key_id.to_string(), secret_access_key.to_string()));
        self.omit_bootstrap_creds = true;
        self
    }

    /// Keep the production defaults for replay protection
    /// (`DGP_REPLAY_WINDOW_SECS` unset = the clock-skew window) and for the
    /// SSRF guard (`DGP_BACKEND_ALLOW_LOCAL` unset = http:// and private
    /// endpoints refused). The harness relaxes both by default (see
    /// `proxy_command`); a local MinIO backend cannot start in this mode.
    pub fn production_security_defaults(mut self) -> Self {
        self.production_security = true;
        self
    }

    /// Add an environment variable to the spawned proxy process.
    pub fn env(mut self, key: &str, value: &str) -> Self {
        self.extra_env.push((key.to_string(), value.to_string()));
        self
    }

    /// Add a per-bucket YAML policy section (one `key: value` per line).
    /// Example: `.bucket_policy("releases", r#"public_prefixes: ["builds/"]"#)`
    pub fn bucket_policy(mut self, bucket: &str, yaml_body: &str) -> Self {
        self.bucket_policies
            .push((bucket.to_string(), yaml_body.to_string()));
        self
    }

    /// Set AES-256 encryption key (64-char hex string).
    pub fn encryption_key(mut self, hex_key: &str) -> Self {
        self.encryption_key = Some(hex_key.to_string());
        self
    }

    /// Enable S3 native SSE-S3 (AES256, AWS-managed keys) on the
    /// backend `default`. Requires `s3_endpoint()` — the encryption
    /// happens inside the S3 backend via `x-amz-server-side-encryption`
    /// headers.
    pub fn sse_s3(mut self) -> Self {
        self.native_sse_mode = Some("sse-s3".to_string());
        self
    }

    /// Set the S3 bucket for config DB HA sync. When set, the server
    /// syncs its encrypted IAM database to/from this bucket on startup
    /// + every IAM mutation + every 5-minute poll tick.
    ///
    /// Tests that want to observe propagation between two replicas
    /// point both at the same sync_bucket (they share
    /// [`TEST_CONFIG_DB_KEY`]). Tests that want to observe rejection of a
    /// wrong-key replica set `.env("DGP_CONFIG_DB_KEY", <other>)`.
    ///
    /// Requires an S3 backend (`s3_endpoint`); the proxy refuses to
    /// start with a filesystem backend + sync_bucket.
    pub fn config_sync_bucket(mut self, bucket: &str) -> Self {
        self.config_sync_bucket = Some(bucket.to_string());
        self
    }

    /// Set the S3 object key for config DB sync (parallel to
    /// [`Self::config_sync_bucket`]). Prefer this over `DGP_CONFIG_SYNC_KEY`
    /// env so the spawned binary always reads the key from `DGP_CONFIG`.
    pub fn config_sync_object_key(mut self, key: &str) -> Self {
        self.config_sync_object_key = Some(key.to_string());
        self
    }

    /// Override the bootstrap password for this server. Default is
    /// [`TEST_BOOTSTRAP_PASSWORD`] (`testpass`) shared by every
    /// TestServer — giving HA-sync tests a way to spawn a replica
    /// with a DIFFERENT password to exercise the wrong-passphrase
    /// rejection path in `download_if_newer`.
    pub fn bootstrap_password(mut self, password: &str) -> Self {
        self.bootstrap_password = Some(password.to_string());
        self
    }

    /// Serve HTTPS (YAML `tls:` block). [`TestServer::endpoint`] then
    /// returns an `https://` URL, and the builder does not create the
    /// test bucket (the SDK client does not trust the test certificate).
    pub fn tls(mut self, tls: TestTls) -> Self {
        self.tls = Some(tls);
        self
    }

    /// Merge a YAML fragment inside `section` (`access`, `advanced`, …) —
    /// e.g. `iam_mode: declarative` + `iam_users:` under `access`. The proxy
    /// reconciles declarative IAM at startup, so this exercises the
    /// cold-start IaC path (a fresh DB populated from YAML, no `config apply`).
    pub fn extra_yaml_section(mut self, section: &str, yaml: &str) -> Self {
        self.extra_section_yaml
            .push((section.to_string(), yaml.to_string()));
        self
    }

    /// Write `yaml` as the encryption block of the backend `default`.
    pub fn default_backend_encryption(mut self, yaml: &str) -> Self {
        self.default_encryption_yaml = Some(yaml.to_string());
        self
    }

    /// Merge a YAML fragment INSIDE the `storage:` section. Used
    /// by replication tests to seed rules without going through the
    /// section-apply dance.
    pub fn extra_yaml_storage_section(mut self, yaml: &str) -> Self {
        self.extra_storage_yaml = Some(yaml.to_string());
        self
    }

    /// Returns the config document this builder would pass to the proxy
    /// (no process spawn). Filesystem backends allocate a throwaway `TempDir`
    /// for the `path =` value; callers that need a stable data directory must
    /// use [`build`](Self::build).
    pub fn generated_config_document(&self) -> String {
        self.build_config().0
    }

    /// Build the config string (YAML) and spawn the test server.
    pub async fn build(self) -> TestServer {
        // The shared MinIO bucket is written in plaintext by many tests at
        // once. A proxy refuses to write a bucket that another proxy
        // encrypts (the key sentinel), so an encrypting test there would
        // fail the others: it takes a `unique_bucket` of its own.
        assert!(
            !(self.s3_endpoint.is_some()
                && self.encryption_key.is_some()
                && self.bucket == MINIO_BUCKET),
            "an encrypting S3 test needs its own bucket (common::unique_bucket), \
             not the shared {}",
            MINIO_BUCKET
        );
        let (config, data_dir) = self.build_config();
        let auth = self.auth_creds.clone();
        let mut extra_env = self.extra_env.clone();
        if self.config_sync_bucket.is_some()
            && !extra_env.iter().any(|(k, _)| k == "DGP_CONFIG_DB_KEY")
        {
            // Before the test's own env, so `.env(...)` still wins.
            extra_env.insert(
                0,
                (
                    "DGP_CONFIG_DB_KEY".to_string(),
                    TEST_CONFIG_DB_KEY.to_string(),
                ),
            );
        }
        TestServer::spawn_with_config(
            &config,
            &self.bucket,
            data_dir,
            auth,
            self.encryption_key,
            extra_env,
            self.production_security,
            self.tls.is_some(),
        )
        .await
    }

    /// Assemble the sectioned YAML config document and, for
    /// filesystem-backend tests, a TempDir holding the backing storage
    /// path. The extra fragments merge into it (maps merge key by key).
    fn build_config(&self) -> (String, Option<TempDir>) {
        let bootstrap_hash = match self.bootstrap_password.as_deref() {
            Some(pw) => bcrypt::hash(pw, 4).expect("bcrypt hash failed"),
            None => TEST_BOOTSTRAP_PASSWORD_HASH.to_string(),
        };
        let mut advanced = format!(
            "  listen_addr: \"{LISTEN_ADDR_PLACEHOLDER}\"\n  bootstrap_password_hash: \"{bootstrap_hash}\"\n"
        );
        if let Some(ratio) = self.max_delta_ratio {
            advanced.push_str(&format!("  max_delta_ratio: {ratio}\n"));
        }
        if let Some(size) = self.max_object_size {
            advanced.push_str(&format!("  max_object_size: {size}\n"));
        }
        if let Some(n) = self.codec_concurrency {
            advanced.push_str(&format!("  codec_concurrency: {n}\n"));
        }
        if let Some(ref sync_bucket) = self.config_sync_bucket {
            advanced.push_str(&format!("  config_sync_bucket: \"{sync_bucket}\"\n"));
        }
        if let Some(ref sync_key) = self.config_sync_object_key {
            advanced.push_str(&format!(
                "  config_sync_object_key: \"{}\"\n",
                sync_key.replace('\\', "\\\\").replace('"', "\\\"")
            ));
        }
        match &self.tls {
            None => {}
            Some(TestTls::SelfSigned) => advanced.push_str("  tls:\n    enabled: true\n"),
            Some(TestTls::Pem {
                cert_path,
                key_path,
            }) => advanced.push_str(&format!(
                "  tls:\n    enabled: true\n    cert_path: \"{cert_path}\"\n    key_path: \"{key_path}\"\n"
            )),
        }
        let access = if self.omit_bootstrap_creds {
            // Neither a bootstrap pair nor `authentication: none`.
            String::new()
        } else if let Some((ref key_id, ref secret)) = self.auth_creds {
            format!("  access_key_id: \"{key_id}\"\n  secret_access_key: \"{secret}\"\n")
        } else {
            "  authentication: \"none\"\n".to_string()
        };

        let mut storage = String::new();
        if !self.bucket_policies.is_empty() {
            storage.push_str("  buckets:\n");
            for (bucket, body) in &self.bucket_policies {
                storage.push_str(&format!("    {bucket}:\n"));
                // Each `key: value` line of the body goes under the bucket key.
                for line in body.lines().map(str::trim).filter(|l| !l.is_empty()) {
                    storage.push_str(&format!("      {line}\n"));
                }
            }
        }
        storage.push_str("  backends:\n  - name: default\n");
        let data_dir = if let Some(ref endpoint) = self.s3_endpoint {
            storage.push_str(&format!(
                concat!(
                    "    type: s3\n",
                    "    endpoint: \"{}\"\n",
                    "    region: \"us-east-1\"\n",
                    "    force_path_style: true\n",
                    "    access_key_id: \"{}\"\n",
                    "    secret_access_key: \"{}\"\n",
                ),
                endpoint, MINIO_ACCESS_KEY, MINIO_SECRET_KEY,
            ));
            None
        } else {
            let data_dir = TempDir::new().expect("Failed to create temp dir");
            mark_root(data_dir.path());
            storage.push_str(&format!(
                "    type: filesystem\n    path: \"{}\"\n",
                data_dir.path().display()
            ));
            Some(data_dir)
        };
        if let Some(ref mode) = self.native_sse_mode {
            storage.push_str(&format!("    encryption:\n      mode: {mode}\n"));
        } else if self.encryption_key.is_some() {
            storage.push_str("    encryption:\n      mode: aes256-gcm-proxy\n");
        }

        let mut config = format!("advanced:\n{advanced}storage:\n{storage}");
        if !access.is_empty() {
            config.push_str(&format!("access:\n{access}"));
        }
        let parse = |what: &str, text: &str| -> serde_yaml::Value {
            serde_yaml::from_str(text).unwrap_or_else(|e| panic!("{what}: {e}\n{text}"))
        };
        let mut doc = parse("generated config", &config);
        if let Some(ref yaml) = self.extra_storage_yaml {
            let mut wrapped = serde_yaml::Mapping::new();
            wrapped.insert("storage".into(), parse("storage fragment", yaml));
            merge_yaml(&mut doc, serde_yaml::Value::Mapping(wrapped));
        }
        for (section, yaml) in &self.extra_section_yaml {
            let mut wrapped = serde_yaml::Mapping::new();
            wrapped.insert(section.as_str().into(), parse(section, yaml));
            merge_yaml(&mut doc, serde_yaml::Value::Mapping(wrapped));
        }
        if let Some(ref yaml) = self.default_encryption_yaml {
            set_default_backend_encryption(&mut doc, Some(yaml));
        }
        let text = serde_yaml::to_string(&doc).expect("serialize the test config");
        (text, data_dir)
    }
}

/// Merge `add` into `base`: mappings key by key, anything else replaces.
fn merge_yaml(base: &mut serde_yaml::Value, add: serde_yaml::Value) {
    match (base, add) {
        (serde_yaml::Value::Mapping(b), serde_yaml::Value::Mapping(a)) => {
            for (k, v) in a {
                match b.get_mut(&k) {
                    Some(slot) => merge_yaml(slot, v),
                    None => {
                        b.insert(k, v);
                    }
                }
            }
        }
        (slot, v) => *slot = v,
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        // Never panic while a panic unwinds: that aborts the test binary and
        // hides the first failure.
        if !std::thread::panicking() {
            self.assert_no_server_errors();
        }
        stop_child(&mut self.process);
    }
}

/// Per-server 5xx counter (E1 / F27). The proxy counts every response in
/// `deltaglider_http_requests_total{status=..}`. A test that sees the server
/// answer 5xx without declaring it ([`TestServer::expect_server_errors`])
/// fails when the server stops, restarts or drops: an intermittent 5xx must
/// not hide behind a client retry or an assertion that only looks at the body.
///
/// Pure: the 5xx request count in a Prometheus text scrape.
pub fn count_5xx(metrics_text: &str) -> u64 {
    fault_lines(metrics_text)
        .filter_map(|l| l.rsplit(' ').next()?.parse::<f64>().ok())
        .map(|v| v as u64)
        .sum()
}

/// Pure: the 5xx request count of a scrape, `503 SlowDown` left out.
pub fn count_5xx_except_503(metrics_text: &str) -> u64 {
    fault_lines(metrics_text)
        .filter(|l| !l.contains("status=\"503\""))
        .filter_map(|l| l.rsplit(' ').next()?.parse::<f64>().ok())
        .map(|v| v as u64)
        .sum()
}

/// The request-counter lines of 5xx faults. `501 NotImplemented` is the
/// proxy's deliberate answer to an S3 feature it does not offer, not a fault.
fn fault_lines(metrics_text: &str) -> impl Iterator<Item = &str> {
    metrics_text
        .lines()
        .filter(|l| l.starts_with("deltaglider_http_requests_total{"))
        .filter(|l| l.contains("status=\"5") && !l.contains("status=\"501\""))
}

/// Scrape `/_/metrics` of a plain-HTTP proxy on `port`. `None` when the proxy
/// is gone or does not answer 200 (a bearer token, an admission block).
fn scrape_metrics(port: u16) -> Option<String> {
    use std::io::{Read, Write};
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let mut conn = std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(2)).ok()?;
    conn.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
    conn.write_all(b"GET /_/metrics HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n")
        .ok()?;
    let mut raw = String::new();
    conn.read_to_string(&mut raw).ok()?;
    raw.split_once(' ')
        .is_some_and(|(_, rest)| rest.starts_with("200"))
        .then_some(raw)
}

/// Tests that declared deliberate 5xx answers, by test thread name (libtest
/// names the thread after the test).
static DECLARED_SERVER_ERRORS: std::sync::Mutex<Vec<(String, bool)>> =
    std::sync::Mutex::new(Vec::new());

/// Declare that the CALLING TEST makes its servers answer 5xx on purpose (a
/// failing backend, a closed write gate, a refused read). Call it first in the
/// test body, on the test thread. `why` is the reason, for the reader.
/// Without it, any 5xx fails the test (see [`count_5xx`]).
pub fn expect_server_errors(why: &str) {
    assert!(!why.trim().is_empty(), "say why the server may answer 5xx");
    let name = std::thread::current()
        .name()
        .map(str::to_string)
        .expect("expect_server_errors runs on the test thread");
    DECLARED_SERVER_ERRORS.lock().unwrap().push((name, false));
}

/// [`expect_server_errors`] for a test that provokes only `503 SlowDown` (a
/// refused share, a closed gate): a 500, 502 or 504 still fails the test, so
/// a crash in the refused path cannot hide behind the declaration.
pub fn expect_throttling_only(why: &str) {
    assert!(!why.trim().is_empty(), "say why the server may answer 503");
    let name = std::thread::current()
        .name()
        .map(str::to_string)
        .expect("expect_throttling_only runs on the test thread");
    DECLARED_SERVER_ERRORS.lock().unwrap().push((name, true));
}

impl TestServer {
    /// Fail when the running proxy answered any 5xx and the test did not
    /// declare it. Skipped for a TLS listener (the scrape is plain HTTP) and
    /// when the metrics endpoint is not reachable.
    fn assert_no_server_errors(&self) {
        // `None`: nothing declared; `Some(false)`: any 5xx; `Some(true)`: 503 only.
        let declared = self.test_name.as_ref().and_then(|n| {
            DECLARED_SERVER_ERRORS
                .lock()
                .unwrap()
                .iter()
                .filter(|(d, _)| d == n)
                .map(|(_, throttle_only)| *throttle_only)
                .reduce(|a, b| a && b)
        });
        if self.tls || declared == Some(false) {
            return;
        }
        if let Some(text) = scrape_metrics(self.port) {
            let n = if declared == Some(true) {
                count_5xx_except_503(&text)
            } else {
                count_5xx(&text)
            };
            assert!(
                n == 0,
                "the proxy answered {n} request(s) with a 5xx during this test; fix the cause, \
                 or call `common::expect_server_errors(\"why\")` first in the test if it provokes it:\n{}",
                fault_lines(&text).collect::<Vec<_>>().join("\n")
            );
        }
    }
}

/// Stop a proxy child. Normally SIGKILL (fast). Under coverage
/// (`LLVM_PROFILE_FILE` set, e.g. `cargo llvm-cov`) a killed child writes
/// no profile, so it gets SIGTERM, which the proxy handles with a graceful
/// shutdown and a normal exit, and SIGKILL only after 10 s.
fn stop_child(child: &mut Child) {
    if std::env::var_os("LLVM_PROFILE_FILE").is_some() {
        sigterm_then_wait(child);
        return;
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// SIGTERM, wait up to 10 s for the graceful exit, then SIGKILL.
fn sigterm_then_wait(child: &mut Child) {
    if let Ok(Some(_)) = child.try_wait() {
        return;
    }
    // SAFETY: plain kill(2) on our own child's pid.
    unsafe {
        libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Writes the `.dg-root` marker: the proxy serves an empty directory only with it.
pub fn mark_root(dir: &std::path::Path) -> std::path::PathBuf {
    std::fs::write(dir.join(".dg-root"), b"").expect("write .dg-root");
    dir.to_path_buf()
}

/// A temp dir that a filesystem backend serves: it holds the `.dg-root` marker.
pub fn data_dir() -> TempDir {
    let dir = tempfile::tempdir().expect("data dir");
    mark_root(dir.path());
    dir
}

/// A second proxy process of a test (see [`TestServer::spawn_sibling`]).
/// Killed when dropped.
pub struct SiblingProcess {
    child: Child,
    out: std::path::PathBuf,
    err: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

impl SiblingProcess {
    /// Send it SIGTERM and do not wait.
    pub fn sigterm(&self) {
        // SAFETY: plain kill(2) on our own child's pid.
        unsafe {
            libc::kill(self.child.id() as libc::pid_t, libc::SIGTERM);
        }
    }

    /// Its exit status when it has exited.
    pub fn exited(&mut self) -> Option<std::process::ExitStatus> {
        self.child.try_wait().expect("try_wait")
    }

    /// Everything it printed so far (stdout and stderr).
    pub fn output(&self) -> String {
        format!(
            "{}\n{}",
            std::fs::read_to_string(&self.out).unwrap_or_default(),
            std::fs::read_to_string(&self.err).unwrap_or_default()
        )
    }
}

impl Drop for SiblingProcess {
    fn drop(&mut self) {
        stop_child(&mut self.child);
    }
}

impl TestServer {
    /// Stop the proxy process (the data dir and config stay). A test edits
    /// on-disk state here, then calls `respawn_with_env`.
    pub fn kill(&mut self) {
        self.assert_no_server_errors();
        stop_child(&mut self.process);
    }

    /// Stop the proxy the way Kubernetes does on a rolling deploy: SIGTERM,
    /// then wait for the graceful exit (SIGKILL only after 10 s). Unlike
    /// [`Self::kill`], this sends SIGTERM in every run, not only under
    /// coverage. Follow with `respawn_with_env`.
    pub fn terminate(&mut self) {
        sigterm_then_wait(&mut self.process);
    }

    /// Start the proxy again (stopped by [`Self::kill`]) on the same config
    /// and data dir, with `extra` env vars, when that boot must FAIL: wait
    /// up to `secs` for the process to exit and return its status and its
    /// output. `None` as the status: it still ran at the deadline (it was
    /// killed then). Follow with `respawn_with_env` to boot it for real.
    pub async fn spawn_expect_exit(
        &mut self,
        extra: &[(&str, &str)],
        secs: u64,
    ) -> (Option<std::process::ExitStatus>, String) {
        let mut cmd = proxy_command(
            &self.config_path,
            self._spool_dir.path(),
            self.production_security,
        );
        for (key, value) in &self.extra_env {
            cmd.env(key, value);
        }
        for (key, value) in extra {
            cmd.env(key, value);
        }
        // Into files, not pipes: a full pipe would block the child.
        let dir = tempfile::tempdir().expect("output dir");
        let (out, err) = (dir.path().join("out"), dir.path().join("err"));
        cmd.stdout(std::fs::File::create(&out).expect("stdout file"))
            .stderr(std::fs::File::create(&err).expect("stderr file"));
        let mut child =
            spawn_proxy(&mut cmd, &self.config_path, &self.bucket).expect("spawn proxy");
        let deadline = std::time::Instant::now() + Duration::from_secs(secs);
        let status = loop {
            if let Some(status) = child.try_wait().expect("try_wait") {
                break Some(status);
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            sleep(Duration::from_millis(50)).await;
        };
        let output = format!(
            "{}\n{}",
            std::fs::read_to_string(&out).unwrap_or_default(),
            std::fs::read_to_string(&err).unwrap_or_default()
        );
        (status, output)
    }

    /// Start a second proxy process on the SAME config file and state
    /// directory with `extra` env vars (give it its own `DGP_LISTEN_ADDR`),
    /// and leave it running. The caller polls it and reads its output.
    pub fn spawn_sibling(&self, extra: &[(&str, &str)]) -> SiblingProcess {
        let mut cmd = proxy_command(
            &self.config_path,
            self._spool_dir.path(),
            self.production_security,
        );
        for (key, value) in &self.extra_env {
            cmd.env(key, value);
        }
        for (key, value) in extra {
            cmd.env(key, value);
        }
        let dir = tempfile::tempdir().expect("output dir");
        let (out, err) = (dir.path().join("out"), dir.path().join("err"));
        cmd.stdout(std::fs::File::create(&out).expect("stdout file"))
            .stderr(std::fs::File::create(&err).expect("stderr file"));
        let child =
            spawn_proxy(&mut cmd, &self.config_path, &self.bucket).expect("spawn sibling proxy");
        SiblingProcess {
            child,
            out,
            err,
            _dir: dir,
        }
    }

    /// Kill + respawn against the SAME config file, data dir, and port —
    /// with `extra` env vars applied AFTER the default `env_remove` calls
    /// (so a test can inject e.g. `DGP_BOOTSTRAP_PASSWORD_HASH`).
    pub async fn respawn_with_env(&mut self, extra: &[(&str, &str)]) {
        self.assert_no_server_errors();
        stop_child(&mut self.process);
        // Poll until the kernel releases the listening socket. A fixed
        // sleep was racy on slow hosts (EADDRINUSE); bounded to ~2s so a
        // stuck port panics loudly.
        let addr = format!("127.0.0.1:{}", self.port);
        let mut rebind_ok = false;
        for _ in 0..40 {
            match std::net::TcpListener::bind(&addr) {
                Ok(listener) => {
                    drop(listener);
                    rebind_ok = true;
                    break;
                }
                Err(_) => sleep(Duration::from_millis(50)).await,
            }
        }
        assert!(
            rebind_ok,
            "port {} did not free within ~2s after killing the old child; \
             another process may be holding it (try `lsof -i :{}`)",
            self.port, self.port
        );

        let mut cmd = proxy_command(
            &self.config_path,
            self._spool_dir.path(),
            self.production_security,
        );
        for (key, value) in &self.extra_env {
            cmd.env(key, value);
        }
        // `extra` LAST so it wins over the removals above.
        for (key, value) in extra {
            cmd.env(key, value);
        }
        self.process = spawn_proxy(&mut cmd, &self.config_path, &self.bucket)
            .expect("Failed to respawn server");
        let held = self.probe_is_held(extra);
        self.wait_ready(held).await;
    }
}

/// Does an env-var value switch a flag on? Unset, empty, `0` and `false` are
/// off. Pure: unit-tested below.
pub fn env_flag_on(value: Option<&str>) -> bool {
    matches!(value.map(str::trim), Some(v) if !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false"))
}

/// Is the test process root? Root ignores mode bits.
pub fn running_as_root() -> bool {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() == 0 }
}

/// A fault-injection test that needs mode bits (an unreadable file, a
/// read-only directory) proves nothing as root: root ignores them. Such a
/// test calls this and returns. The skip is loud, and a run that sets
/// `DGP_TEST_REQUIRE_NONROOT` (a developer run, or a job as a non-root user)
/// fails instead of passing without a check.
pub fn root_skip(test: &str) {
    if env_flag_on(std::env::var("DGP_TEST_REQUIRE_NONROOT").ok().as_deref()) {
        panic!("{test} needs a non-root user (DGP_TEST_REQUIRE_NONROOT is set): root ignores mode bits");
    }
    eprintln!("SKIPPED AS ROOT: {test} injects its fault with mode bits and checks nothing here");
}

/// Edit the config document `text` as YAML.
pub fn edit_config_text(text: &str, edit: impl FnOnce(&mut serde_yaml::Value)) -> String {
    let mut doc: serde_yaml::Value = serde_yaml::from_str(text).expect("the config parses");
    edit(&mut doc);
    serde_yaml::to_string(&doc).expect("serialize the config")
}

/// Edit the config file at `path` as YAML.
pub fn edit_config_file(path: &std::path::Path, edit: impl FnOnce(&mut serde_yaml::Value)) {
    let text = std::fs::read_to_string(path).expect("read the config file");
    std::fs::write(path, edit_config_text(&text, edit)).expect("write the config file");
}

/// Set (`Some`) or remove (`None`) the encryption block of the backend
/// `default` of a config document.
pub fn set_default_backend_encryption(doc: &mut serde_yaml::Value, encryption: Option<&str>) {
    let entry = doc["storage"]["backends"]
        .as_sequence_mut()
        .expect("a backend list")
        .iter_mut()
        .find(|b| b["name"] == "default")
        .and_then(serde_yaml::Value::as_mapping_mut)
        .expect("the backend `default`");
    match encryption {
        Some(yaml) => {
            entry.insert(
                "encryption".into(),
                serde_yaml::from_str(yaml).expect("the encryption block parses"),
            );
        }
        None => {
            entry.remove("encryption");
        }
    }
}

#[cfg(test)]
mod flag_tests {
    use super::env_flag_on;

    #[test]
    fn count_5xx_sums_only_server_errors() {
        let text = "# HELP deltaglider_http_requests_total x\n\
            deltaglider_http_requests_total{method=\"GET\",operation=\"get\",status=\"200\"} 7\n\
            deltaglider_http_requests_total{method=\"GET\",operation=\"get\",status=\"404\"} 3\n\
            deltaglider_http_requests_total{method=\"PUT\",operation=\"put\",status=\"503\"} 2\n\
            deltaglider_http_requests_total{method=\"GET\",operation=\"list\",status=\"500\"} 1\n\
            deltaglider_http_requests_total{method=\"PUT\",operation=\"x\",status=\"501\"} 4\n\
            deltaglider_other_total{status=\"500\"} 9\n";
        // 501 NotImplemented is an answer, not a fault.
        assert_eq!(super::count_5xx(text), 3);
        assert_eq!(super::count_5xx(""), 0);
        // A test that declared only throttling still fails on a 500.
        assert_eq!(super::count_5xx_except_503(text), 1);
    }

    const MINIO: &str = "http://localhost:29300";

    fn doc(endpoint: &str, backend_enc: &str, bucket_enc: &str) -> String {
        format!(
            "storage:\n  backends:\n  - name: local-disk\n    type: s3\n    endpoint: \"{endpoint}\"\n{backend_enc}  - name: dr\n    type: filesystem\n    path: /tmp/x\n  buckets:\n    mine:\n      backend: local-disk\n{bucket_enc}"
        )
    }

    const WIDE: &str = "    encryption:\n      mode: aes256-gcm-proxy\n      key: abc\n";
    const OVERRIDE: &str = "      encryption: { mode: aes256-gcm-proxy, key: abc, key_id: k }\n";

    /// A backend-wide key on the shared MinIO encrypts the shared buckets: a server with one needs
    /// a unique bucket of its own and no boot check.
    #[test]
    fn a_backend_wide_key_on_the_shared_minio_is_refused() {
        let refusal = |config: &str, env_key, check, unique| {
            super::minio_encryption_refusal(config, MINIO, env_key, check, unique)
        };
        let wide = doc(MINIO, WIDE, "");
        assert!(refusal(&wide, false, None, false).is_some());
        assert!(refusal(&wide, false, None, true).is_none());
        assert!(refusal(&wide, false, Some("false"), true).is_none());
        assert!(refusal(&wide, false, Some("true"), true).is_some());
        // The env key reaches the same backend.
        assert!(refusal(&doc(MINIO, "", ""), true, None, false).is_some());
        // A key on a bucket, a filesystem backend or another endpoint is fine.
        assert!(refusal(&doc(MINIO, "", OVERRIDE), false, None, false).is_none());
        assert!(refusal(&doc("http://other:9000", WIDE, ""), false, None, false).is_none());
        assert!(refusal(&doc(MINIO, "", ""), false, None, false).is_none());
    }

    /// The server bucket counts by its real name, and a name that carries the token of a
    /// `unique_bucket` is unique (a prod-shape alias `releases-<token>`).
    #[test]
    fn the_server_bucket_is_judged_by_its_real_unique_name() {
        let unique = crate::common::unique_bucket("be-x");
        let token = unique.trim_start_matches("be-x-").to_string();
        assert!(crate::common::is_unique_bucket(&unique));
        assert!(crate::common::is_unique_bucket(&format!(
            "releases-{token}"
        )));
        assert!(!crate::common::is_unique_bucket("deltaglider-test"));
        assert!(!crate::common::is_unique_bucket("integration-test"));
        let aliased = "storage:\n  buckets:\n    releases:\n      alias: releases-7-1\n";
        assert_eq!(super::real_bucket_of(aliased, "releases"), "releases-7-1");
        assert_eq!(super::real_bucket_of(aliased, "other"), "other");
    }

    #[test]
    fn env_flag_truth_table() {
        for on in ["1", "true", "yes", " 1 "] {
            assert!(env_flag_on(Some(on)), "{on:?}");
        }
        for off in ["", "0", "false", "FALSE", "  "] {
            assert!(!env_flag_on(Some(off)), "{off:?}");
        }
        assert!(!env_flag_on(None));
    }
}
