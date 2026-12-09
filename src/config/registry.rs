// SPDX-License-Identifier: BUSL-1.1

//! The `DGP_*` environment variable registry.

/// A single entry in the environment variable registry.
pub struct EnvVarEntry {
    /// The environment variable name (e.g. `DGP_LISTEN_ADDR`)
    pub name: &'static str,
    /// Short human-readable description
    pub description: &'static str,
    /// Example value
    pub example: &'static str,
    /// Grouping category for display
    pub category: &'static str,
}

/// The standard `tracing` filter variable. It is not a `DGP_*` setting, so it
/// is not in [`ENV_VAR_REGISTRY`], but it overrides `advanced.log_level`.
pub const RUST_LOG: &str = "RUST_LOG";

/// Single source of truth for every `DGP_*` environment variable.
///
/// `every_dgp_literal_in_src_is_registered` scans `src/` and fails when a
/// `DGP_*` literal is missing here, or an entry here is read nowhere.
pub const ENV_VAR_REGISTRY: &[EnvVarEntry] = &[
    // ── Server ──────────────────────────────────────────────
    EnvVarEntry {
        name: "DGP_LISTEN_ADDR",
        description: "Listen address (ip:port)",
        example: "0.0.0.0:9000",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_LOG_LEVEL",
        description: "Log level filter (overridden by RUST_LOG)",
        example: "deltaglider_proxy=info,tower_http=info",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_LOG_FORMAT",
        description: "Log output format: 'text' (default, human-readable) or 'json' (one JSON object per line, greppable with jq). Startup-only — not hot-reloadable.",
        example: "json",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_LOG_RING_SIZE",
        description: "Max entries in the in-memory log ring powering the admin GUI log viewer (default: 2000).",
        example: "2000",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_LOG_RING_LEVEL",
        description: "Minimum severity captured into the GUI log ring/stream (error|warn|info|debug|trace; default: info). The ring sees only events that the global log filter (log_level) lets through, so this floor can narrow it but not widen it.",
        example: "info",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_CODEC_CONCURRENCY",
        description: "Max concurrent delta encode/decode ops (default: 4 per CPU core, at least 16)",
        example: "4",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_BLOCKING_THREADS",
        description: "Max tokio blocking threads (default: 512)",
        example: "64",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_CONFIG",
        description: "Path to YAML config file",
        example: "/etc/deltaglider_proxy/config.yaml",
        category: "Server",
    },
    // ── Delta engine ────────────────────────────────────────
    EnvVarEntry {
        name: "DGP_MAX_DELTA_RATIO",
        description: "Max delta/original ratio to keep a delta (0.0–1.0)",
        example: "0.5",
        category: "Delta Engine",
    },
    EnvVarEntry {
        name: "DGP_MAX_OBJECT_SIZE",
        description: "Max object size in bytes, or `auto` (default): the lower of the per-upload limit and what one principal can hold of the total multipart limit (37.5 % of the effective spool budget with the defaults)",
        example: "auto",
        category: "Delta Engine",
    },
    EnvVarEntry {
        name: "DGP_MAX_PASSTHROUGH_OBJECT_SIZE",
        description: "Max passthrough object size in bytes for the streaming multipart copy path",
        example: "68719476736",
        category: "Delta Engine",
    },
    EnvVarEntry {
        name: "DGP_FILTERED_LIST_MAX_ENGINE_PAGES",
        description: "Backend requests one filtered LIST may send to find a visible key before it fails with InvalidRequest (default: 50)",
        example: "50",
        category: "Delta Engine",
    },
    EnvVarEntry {
        name: "DGP_RANGE_SPOOL_TTL_SECS",
        description: "Seconds a verified reconstruction of a large delta object stays cached for further range reads (0 = off; default: 60)",
        example: "60",
        category: "Delta Engine",
    },
    EnvVarEntry {
        name: "DGP_STREAM_COPY_THRESHOLD",
        description: "Object size (bytes) at/above which passthrough copies stream via multipart",
        example: "67108864",
        category: "Replication",
    },
    EnvVarEntry {
        name: "DGP_MULTIPART_PART_SIZE",
        description: "Multipart part size (bytes) for the streaming copy path",
        example: "67108864",
        category: "Replication",
    },
    EnvVarEntry {
        name: "DGP_UPLOAD_CONCURRENCY",
        description: "In-flight parts per streaming multipart object copy. Overrides storage.replication.upload_concurrency (clamped 1-16) and is the default for lifecycle and migrate copies",
        example: "4",
        category: "Replication",
    },
    EnvVarEntry {
        name: "DGP_REPLICATION_TRANSFERS",
        description: "Concurrent objects per replication run (rclone --transfers). Overrides storage.replication.transfers (clamped 1-64)",
        example: "4",
        category: "Replication",
    },
    EnvVarEntry {
        name: "DGP_BACKEND_REQUEST_TIMEOUT_SECS",
        description: "Deadline in seconds for one S3-backend request without a large body (HEAD, GET until the first byte, LIST, DELETE), retries included; also the deadline of a health probe. A backend that does not answer in time gets a 503 naming it, and a health probe of it starts at once; only a probe that cannot connect or whose credentials are refused marks it unhealthy. An upload (PutObject, UploadPart) gets this deadline plus one second per MiB of body; server-side copies are not capped. 0 turns it off (default: 30)",
        example: "30",
        category: "Storage",
    },
    EnvVarEntry {
        name: "DGP_BACKEND_SLOW_REQUEST_SECS",
        description: "An S3 request (to a storage backend or the coordination bucket) that takes this many seconds or more, retries included, logs one WARN line 'slow backend request' with the backend, the operation, the bucket, the key or prefix, the total time, the attempts, the time before the first attempt was sent, and the final status. An upload (PutObject, UploadPart) gets one more second per MiB of body. 0 turns the log off (default: 5)",
        example: "5",
        category: "Storage",
    },
    EnvVarEntry {
        name: "DGP_BOOT_PLAINTEXT_CHECK",
        description: "At boot, in the background, list the first 100 objects of each bucket that encrypts with a proxy key and has no open conversion window, send a HEAD for each, and log a warning that names the first object that is not encrypted (every read of it fails). false turns the check off (default: true)",
        example: "false",
        category: "Storage",
    },
    EnvVarEntry {
        name: "DGP_BOOT_CREATE_DECLARED_BUCKETS",
        description: "At boot, create every bucket declared under storage.buckets that its backend does not have: a directory on a filesystem backend, a CreateBucket on an S3 backend (after a HeadBucket). false turns this off for every backend (default: true)",
        example: "false",
        category: "Storage",
    },
    EnvVarEntry {
        name: "DGP_BACKEND_HEALTH_INTERVAL_SECS",
        description: "How often every storage backend is health-probed (seconds). An unhealthy backend's buckets answer 503 until a probe succeeds. 0 turns the probe loop off, and so does DGP_BOOT_BACKEND_PROBE=off (default: 30)",
        example: "30",
        category: "Storage",
    },
    EnvVarEntry {
        name: "DGP_S3_READ_TIMEOUT_SECS",
        description: "S3 client per-attempt read timeout (seconds)",
        example: "60",
        category: "Storage",
    },
    EnvVarEntry {
        name: "DGP_S3_CONNECT_TIMEOUT_SECS",
        description: "S3 client connect timeout (seconds)",
        example: "10",
        category: "Storage",
    },
    EnvVarEntry {
        name: "DGP_S3_OPERATION_ATTEMPT_TIMEOUT_SECS",
        description: "S3 client per-attempt operation timeout (seconds)",
        example: "300",
        category: "Storage",
    },
    EnvVarEntry {
        name: "DGP_S3_COMPLETE_TIMEOUT_SECS",
        description: "Longest wait for the answer of one attempt of a CompleteMultipartUpload that the proxy sends to a backend, or of the Complete of a server-side copy (seconds, default 900, at least 1; the SDK sends up to 3 attempts)",
        example: "900",
        category: "Storage",
    },
    EnvVarEntry {
        name: "DGP_S3_STALL_GRACE_SECS",
        description: "S3 stalled-stream protection grace period (seconds)",
        example: "20",
        category: "Storage",
    },
    EnvVarEntry {
        name: "DGP_PARITY_HEAD_CONCURRENCY",
        description: "Concurrent HEADs during a replication Verify (parity) audit \
                      on an S3 backend; higher is faster, lower is gentler on a \
                      throttling backend (clamped 1-64)",
        example: "15",
        category: "Replication",
    },
    EnvVarEntry {
        name: "DGP_PARITY_MAX_OBJECTS",
        description: "Max objects a replication Verify (parity) audit scans across \
                      both sides before it caps and reports a partial result; a \
                      runaway-scan safety ceiling (default 1000000, ≈500k/side), \
                      raise for even larger mirrors (min 1000)",
        example: "1000000",
        category: "Replication",
    },
    EnvVarEntry {
        name: "DGP_BOOT_BACKEND_PROBE",
        description: "Boot-time backend health gate: 'enforce' (default) probes every \
                      configured backend's connectivity+credentials and refuses to start \
                      when ALL fail; 'warn' probes and logs but never exits; 'off' skips \
                      probing. Unhealthy backends' buckets answer 503 until recovery",
        example: "enforce",
        category: "Storage",
    },
    EnvVarEntry {
        name: "DGP_BACKEND_LIST_COOLDOWN_SECS",
        description: "How long a backend that fails a bucket listing is skipped \
                      (its last known buckets are still listed) before the next re-probe",
        example: "30",
        category: "Storage",
    },
    EnvVarEntry {
        name: "DGP_BACKEND_LIST_TIMEOUT_SECS",
        description: "Per-backend timeout for a single bucket-listing call \
                      (bounds a hung backend)",
        example: "5",
        category: "Storage",
    },
    EnvVarEntry {
        name: "DGP_BACKEND_LIST_FRESH_SECS",
        description: "How long a successful bucket listing is served without \
                      re-probing upstream (coalesces the GUI's paired \
                      ListBuckets + origins calls); 0 disables",
        example: "5",
        category: "Storage",
    },
    EnvVarEntry {
        name: "DGP_CACHE_MB",
        description: "Reference cache size in MB",
        example: "100",
        category: "Delta Engine",
    },
    EnvVarEntry {
        name: "DGP_METADATA_CACHE_MB",
        description: "Metadata cache size in MB (object metadata, eliminates HEAD requests)",
        example: "50",
        category: "Delta Engine",
    },
    EnvVarEntry {
        name: "DGP_LIST_SIZE_CACHE_MB",
        description: "Listing-size cache size in MB (original sizes of stored deltas for LIST, no TTL; default: 32)",
        example: "32",
        category: "Delta Engine",
    },
    // ── Filesystem backend ──────────────────────────────────
    EnvVarEntry {
        name: "DGP_DATA_DIR",
        description: "Data directory (activates filesystem backend)",
        example: "./data",
        category: "Filesystem Backend",
    },
    // ── S3 backend ──────────────────────────────────────────
    EnvVarEntry {
        name: "DGP_S3_ENDPOINT",
        description: "S3 endpoint URL (activates S3 backend)",
        example: "http://localhost:9000",
        category: "S3 Backend",
    },
    EnvVarEntry {
        name: "DGP_S3_REGION",
        description: "AWS region",
        example: "us-east-1",
        category: "S3 Backend",
    },
    EnvVarEntry {
        name: "DGP_S3_PATH_STYLE",
        description: "Use path-style URLs (true/1 for MinIO/LocalStack)",
        example: "true",
        category: "S3 Backend",
    },
    EnvVarEntry {
        name: "DGP_BACKEND_ALLOW_LOCAL",
        description: "Allow http:// and private-IP endpoints for the S3 backend (MinIO, dev, CI)",
        example: "false",
        category: "S3 Backend",
    },
    EnvVarEntry {
        name: "DGP_BE_AWS_ACCESS_KEY_ID",
        description: "AWS access key for S3 backend",
        example: "minioadmin",
        category: "S3 Backend",
    },
    EnvVarEntry {
        name: "DGP_BE_AWS_SECRET_ACCESS_KEY",
        description: "AWS secret key for S3 backend",
        example: "minioadmin",
        category: "S3 Backend",
    },
    // ── Authentication ──────────────────────────────────────
    EnvVarEntry {
        name: "DGP_AUTHENTICATION",
        description:
            "Auth mode: omit to auto-detect (requires credentials), or \"none\" for open access",
        example: "none",
        category: "Authentication",
    },
    EnvVarEntry {
        name: "DGP_ACCESS_KEY_ID",
        description: "Proxy access key (enables SigV4 auth when both set)",
        example: "my-access-key",
        category: "Authentication",
    },
    EnvVarEntry {
        name: "DGP_SECRET_ACCESS_KEY",
        description: "Proxy secret key (enables SigV4 auth when both set)",
        example: "my-secret-key",
        category: "Authentication",
    },
    EnvVarEntry {
        name: "DGP_BOOTSTRAP_PASSWORD_HASH",
        description: "Bcrypt hash of the bootstrap password (admin GUI login and session signing)",
        example: "$2b$12$...",
        category: "Authentication",
    },
    EnvVarEntry {
        name: "DGP_CONFIG_DB_KEY",
        description: "Encryption key of the IAM config DB, at least 32 characters (default: key file next to the DB, generated on first boot). Required, and the same on every instance, when config_sync_bucket is set",
        example: "<openssl rand -hex 32>",
        category: "Authentication",
    },
    EnvVarEntry {
        name: "DGP_CONFIG_DB_KEY_PREVIOUS",
        description: "Previous DGP_CONFIG_DB_KEY during a key rotation: a config DB (or synced copy) that opens only with it is re-encrypted with DGP_CONFIG_DB_KEY at boot or sync. Remove it after the rotation",
        example: "<the old DGP_CONFIG_DB_KEY>",
        category: "Authentication",
    },
    // ── TLS ─────────────────────────────────────────────────
    EnvVarEntry {
        name: "DGP_TLS_ENABLED",
        description: "Enable TLS (true/1)",
        example: "true",
        category: "TLS",
    },
    EnvVarEntry {
        name: "DGP_TLS_CERT",
        description: "Path to PEM certificate (auto-generates self-signed if omitted)",
        example: "/etc/ssl/certs/proxy.pem",
        category: "TLS",
    },
    EnvVarEntry {
        name: "DGP_TLS_KEY",
        description: "Path to PEM private key",
        example: "/etc/ssl/private/proxy-key.pem",
        category: "TLS",
    },
    EnvVarEntry {
        name: "DGP_PUBLIC_URL",
        description: "Public base URL of the proxy (advanced.public_url). Pins the OAuth callback URI; the request's Host and X-Forwarded-* headers are then ignored",
        example: "https://s3.acme.example",
        category: "Server",
    },
    // ── Config DB Sync ─────────────────────────────────────
    EnvVarEntry {
        name: "DGP_CONFIG_SYNC_BUCKET",
        description: "S3 bucket for config DB sync (enables multi-instance IAM sync)",
        example: "my-config-bucket",
        category: "Config Sync",
    },
    EnvVarEntry {
        name: "DGP_CONFIG_SYNC_KEY",
        description: "Overrides config_sync_object_key / advanced.config_sync_object_key (default object: .deltaglider/config.db)",
        example: ".deltaglider/config.db",
        category: "Config Sync",
    },
    // ── Security / Runtime ─────────────────────────────────
    EnvVarEntry {
        name: "DGP_DEBUG_HEADERS",
        description: "Expose debug/fingerprinting headers (x-amz-storage-type etc.)",
        example: "true",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_TRUST_PROXY_HEADERS",
        description: "Trust X-Forwarded-For/X-Real-IP from the DGP_TRUSTED_PROXY_CIDRS peers (required with true; boot refuses otherwise) for the client IP: rate limits, sessions, admission source_ip, aws:SourceIp",
        example: "false",
        category: "Security",
    },
    EnvVarEntry {
        name: "DGP_IAM_SERVE_UNCONFIRMED",
        description: "With a config_sync_bucket: serve IAM users from the local IAM database before one sync confirmed it. Default false: the S3 API answers 503 to IAM users until a pull or upload ends well, because a peer may have removed a user since the last run. Set true for a single instance that must restart during a sync-bucket outage",
        example: "false",
        category: "Security",
    },
    EnvVarEntry {
        name: "DGP_OUTBOUND_USE_SYSTEM_PROXY",
        description: "Send webhook, Slack and OIDC requests through the system HTTP(S) proxy (HTTP_PROXY, HTTPS_PROXY, ALL_PROXY). Default false: the proxy then resolves the target itself, so the proxy's own check of the target address does not run; only the URL text check applies. Use it only where the proxy is the sole way out",
        example: "false",
        category: "Security",
    },
    EnvVarEntry {
        name: "DGP_TRUSTED_PROXY_CIDRS",
        description: "Comma-separated CIDRs of trusted reverse proxies; XFF honored only from these peers. Required when DGP_TRUST_PROXY_HEADERS=true",
        example: "10.0.0.0/8,192.168.1.5",
        category: "Security",
    },
    EnvVarEntry {
        name: "DGP_CONFIG_ENV_ALLOWLIST",
        description: "Comma-separated env var names (a trailing * matches a prefix) that admin config apply, import and restore may resolve as ${env:NAME}, beyond those the boot config uses. A * pattern never matches a DGP_* name (list it exactly), and a DGP_* name containing BOOTSTRAP_, ENCRYPTION_KEY, SECRET, DB_KEY, PASSWORD or TOKEN never matches",
        example: "LOG_LEVEL,APP_*",
        category: "Security",
    },
    EnvVarEntry {
        name: "DGP_SESSION_TTL_HOURS",
        description: "Admin session TTL in hours (default: 4)",
        example: "4",
        category: "Security",
    },
    EnvVarEntry {
        name: "DGP_MAX_MULTIPART_UPLOADS",
        description: "Max concurrent multipart uploads (default: 1000)",
        example: "1000",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_MULTIPART_PRINCIPAL_SHARE_PERCENT",
        description: "A principal's share of the open multipart uploads (DGP_MAX_MULTIPART_UPLOADS) and of the multipart part bytes (DGP_MAX_TOTAL_MULTIPART_BYTES), 1-100, default: 25. A principal alone may use the larger of its share and the rest (75 % by default); with others active it is always admitted up to its share. A request past that gets 503 SlowDown that names the caller's own limit; 100 turns the shares off",
        example: "25",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_MULTIPART_SWEEP_INTERVAL_SECS",
        description: "Multipart sweeper interval in seconds (default: 300)",
        example: "300",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_BUCKET_USAGE_FLUSH_SECS",
        description: "Bucket-usage counter flush interval in seconds (default: 10)",
        example: "10",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_MULTIPART_SWEEP_MAX_AGE_SECS",
        description: "Multipart max age cutoff for Open uploads in seconds (default: 3600)",
        example: "3600",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_MULTIPART_COMPLETING_TIMEOUT_SECS",
        description: "Multipart Completing-state timeout in seconds (default: sweep max age)",
        example: "3600",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_MAX_TOTAL_MULTIPART_BYTES",
        description: "Cap on the spool space that the parts of all open multipart uploads hold together (whole MiB per part, at least 1 MiB); a part past it gets 503 SlowDown (default: half of the effective spool budget)",
        example:"1073741824",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_REFERENCE_CACHE_MAX_BYTES",
        description: "Spool space of the verified reference files that the proxy keeps across requests and restarts, so a delta GET does not read its reference from the backend again; 0 keeps none (default: 16 files of the largest reference size, at most a third of the effective spool budget)",
        example: "8589934592",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_MULTIPART_IDLE_TTL_HOURS",
        description: "Idle multipart upload TTL in hours before garbage collection (default: 24)",
        example: "24",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_AUDIT_RING_SIZE",
        description: "In-memory audit-log ring buffer capacity (default: 500)",
        example: "500",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_CLOCK_SKEW_SECONDS",
        description: "SigV4 clock skew tolerance in seconds (default: 900)",
        example: "900",
        category: "Security",
    },
    EnvVarEntry {
        name: "DGP_MAX_CONCURRENT_REQUESTS",
        description: "Max concurrent S3 API requests (default: 1024). A request that finds every slot taken waits for one, up to DGP_REQUEST_TIMEOUT_SECS",
        example: "1024",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_HEADER_READ_TIMEOUT_SECS",
        description: "Seconds a client has to send the head of each request (the request line and the headers), and the most seconds a keep-alive connection stays idle between requests (default: 30, at least 1). The listener reads it at startup",
        example: "30",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_H2_IDLE_TIMEOUT_SECS",
        description: "Seconds an HTTP/2 connection that already got a response with a status below 400 stays open with no request in flight (default: 120, at least 1). A connection that got none (no request, or only refused ones) is closed after DGP_HEADER_READ_TIMEOUT_SECS. Keep it longer than the idle time of the connections that a reverse proxy keeps to the proxy. The listener reads it at startup",
        example: "120",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_MAX_CONNECTIONS",
        description: "The most client connections open at once (default: 4 x DGP_MAX_CONCURRENT_REQUESTS, at least 4096). A connection above the cap is closed before the TLS handshake and counted in deltaglider_connections_refused_total. The listener reads it at startup",
        example: "4096",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_MAX_CONNECTIONS_PER_IP",
        description: "The most client connections open at once from one TCP peer address (default: a quarter of DGP_MAX_CONNECTIONS, at least 1). A connection above the cap is closed before the TLS handshake and counted in deltaglider_connections_refused_total. Behind a reverse proxy every client has the proxy's address, so raise it there. The listener reads it at startup",
        example: "1024",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_BACKEND_SHARE_PERCENT",
        description: "With more than one storage backend: the most of DGP_MAX_CONCURRENT_REQUESTS, and of DGP_SPOOL_MAX_BYTES, that the requests to one backend may hold (1-100, default: 75). A request to a backend whose share of request slots is full gets 503 SlowDown at once; one whose share of spool is full waits for that backend's own spool. A slow backend then cannot stall the others",
        example: "75",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_SPOOL_READ_SHARE_PERCENT",
        description: "A principal's share of the READ spool space (an access key, or all anonymous requests), 1-100, default: 25. The shares work inside DGP_SPOOL_READ_MAX_PERCENT. A principal alone may use the larger of its share and the rest of the read cap (75 % of the cap by default); with other principals active it is always admitted up to its share. A read past that gets 503 SlowDown at once, and so does a download that would need new spool space for it: the share is asked before the download reserves or decodes anything. 100 turns the shares off (the read cap stays)",
        example: "25",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_SPOOL_READ_MAX_PERCENT",
        description: "The most of DGP_SPOOL_MAX_BYTES that all READ requests together may hold (response streams of spool files and the downloads that fill them), 1-100, default: 75. Writes always keep the rest (25 % by default). An upload that needs more than that part can get a retryable 503 SlowDown while reads hold their cap; lower this value, or set max_object_size to that part, so that every admitted object finds space. One read on an idle proxy may be larger than the cap. 100 turns the cap off",
        example: "75",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_RESPONSE_STALL_SECS",
        description: "The length in seconds of one window in which a response body that holds spool space (a large delta GET) must be read at its minimum rate, or it ends and releases the space (default: 60, at least 1). The minimum per window is 64 KiB, or more for a large file (see DGP_RESPONSE_MAX_HOLD_SECS). A client above the rate is never cut, however long the download takes",
        example: "60",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_RESPONSE_MAX_HOLD_SECS",
        description: "The time in seconds in which a response body that holds spool space is released whatever its client does (default: 21600, 6 hours, at least 1). Each stall window the client must take at least min(held bytes, bytes the response sends) times window / this value (64 KiB at the least): 48.5 KiB/s for a 1 GiB response, 1.2 MiB/s for 25 GiB; a range sends less than the file it holds",
        example: "21600",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_CORS_PERMISSIVE",
        description: "Enable permissive CORS for dev mode (default: false)",
        example: "true",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_METRICS_BEARER_TOKEN",
        description: "When set, /_/metrics requires `Authorization: Bearer <token>` (Prometheus `authorization:` scrape setting) or an admin session; unset keeps the scrape endpoint public",
        example: "a-long-random-scrape-token",
        category: "Security",
    },
    EnvVarEntry {
        name: "DGP_METRICS_EXPOSE_VERSION",
        description: "Put the exact build version in the `version` label of `deltaglider_build_info` on the unauthenticated /_/metrics endpoint (default: false — the label is empty; the version stays available through the authenticated admin API)",
        example: "true",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_REQUEST_TIMEOUT_SECS",
        description: "Per-request timeout in seconds (default: 300)",
        example: "300",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_READY_TIMEOUT_SECS",
        description: "Per-attempt backend timeout for the /_/ready probe (default: 3)",
        example: "3",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_READY_CACHE_TTL_SECS",
        description: "Last-known-good window for /_/ready. 0 (default) = strict: the ListBuckets probe must succeed. When >0, a throttled list falls back to a cheap HEAD reachability check, then to a backend call that succeeded within this many seconds — so a provider LIST throttle doesn't pull a serving node out of rotation",
        example: "300",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_READY_RETRIES",
        description: "Extra /_/ready backend attempts after the first before reporting not-ready, with a short backoff (default: 2)",
        example: "2",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_CODEC_TIMEOUT_SECS",
        description: "xdelta3 subprocess timeout in seconds for the buffered path (default: 60)",
        example: "60",
        category: "Delta Engine",
    },
    EnvVarEntry {
        name: "DGP_CODEC_STALL_SECS",
        description: "Streaming codec: kill xdelta3 if no stdout progress for this long (default: 30)",
        example: "30",
        category: "Delta Engine",
    },
    EnvVarEntry {
        name: "DGP_CODEC_ABSOLUTE_SECS",
        description: "Streaming codec: absolute ceiling for one op, regardless of progress (default: 7200)",
        example: "7200",
        category: "Delta Engine",
    },
    EnvVarEntry {
        name: "DGP_SPOOL_DIR",
        description: "Directory for every scratch file: codec files, multipart relay parts, encrypted-write temps; created 0700, refused when another user owns it or all users can write to it (default: <system temp>/dgp-spool)",
        example: "/var/lib/deltaglider/spool",
        category: "Delta Engine",
    },
    EnvVarEntry {
        name: "DGP_SPOOL_MAX_BYTES",
        description: "Byte budget for all spool files; a request that holds none waits, a holder gets 503 SlowDown. `auto` (default) = 50% of the free space of DGP_SPOOL_DIR at boot (25% when it shares a device with backend data; at least 1 GiB; on a tmpfs or under Kubernetes set it yourself). A percent such as `40%` = that share of the free space at boot. A number = bytes, as given. Measured once at boot, never while the proxy runs",
        example: "auto",
        category: "Delta Engine",
    },
    EnvVarEntry {
        name: "DGP_INGEST_MEMORY_MAX_BYTES",
        description: "Most memory used for upload bodies at once; a body at most DGP_SPOOL_THRESHOLD_BYTES is read into memory while this has room, else it goes to the spool; read at startup only (default: 1 GiB; 0 = every body goes to the spool)",
        example: "1073741824",
        category: "Delta Engine",
    },
    EnvVarEntry {
        name: "DGP_LISTING_FACTS_GC",
        description: "Periodic removal (every 6 h) of S3 listing-facts entries whose object is gone (default: true)",
        example: "false",
        category: "S3 Backend",
    },
    EnvVarEntry {
        name: "DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES",
        description: "Max spool bytes one multipart upload may hold, which is also the largest multipart object; a part past it gets 400 EntityTooLarge (default: half of the effective spool budget; 0 = no per-upload cap)",
        example: "8589934592",
        category: "Delta Engine",
    },
    EnvVarEntry {
        name: "DGP_SPOOL_THRESHOLD_BYTES",
        description: "Upload bodies larger than this are read into a spool file, and delta objects larger than this reconstruct (GET) or encode (PUT) through a spool file (default: 16 MiB, capped at max_object_size)",
        example: "16777216",
        category: "Delta Engine",
    },
    EnvVarEntry {
        name: "DGP_SPOOL_ACQUIRE_TIMEOUT_SECS",
        description: "Max wait in seconds for spool budget before a request that needs spool space (a large PUT or POST, a copy, a delta GET) fails with 503 SlowDown (default: 120)",
        example: "120",
        category: "Delta Engine",
    },
    EnvVarEntry {
        name: "DGP_DISK_MONITOR_INTERVAL_SECS",
        description: "Seconds between two measures of the free disk space of the spool directory, the filesystem backend roots and the data directory (default: 30, minimum 1)",
        example: "30",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_DISK_LOW_PERCENT",
        description: "Disk level low: free space below this percent of the disk, or below twice the largest spool reservation of one upload, whichever is more (default: 15, range 1 to 50)",
        example: "15",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_DISK_HIGH_PERCENT",
        description: "Disk level high: free space below this percent of the disk, or below the largest spool reservation of one upload, whichever is more. The proxy then refuses new spool reservations with 503 ServiceUnavailable and the header x-deltaglider-reason: uploads-paused (default: 10, range 1 to 50)",
        example: "10",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_DISK_CRITICAL_PERCENT",
        description: "Disk level critical: free space below this percent of the disk, or below 1 GiB, whichever is more. The proxy also refuses writes to the buckets of a filesystem backend on that disk (default: 5, range 1 to 50)",
        example: "5",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_DISK_RECOVER_POINTS",
        description: "A disk level ends when the free space is this many percentage points of the disk above the entry threshold of the level (default: 2, range 1 to 50)",
        example: "2",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_DISK_LOW_MAX_BYTES",
        description: "The most free space, in bytes, at which disk level low starts, whatever DGP_DISK_LOW_PERCENT says: 5% of a 10 TiB volume is 512 GiB, which is no reason to warn. 0 turns level low off (default: 53687091200, 50 GiB)",
        example: "53687091200",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_DISK_HIGH_MAX_BYTES",
        description: "The most free space, in bytes, at which disk level high starts. 0 turns level high off, and then the free space of the disk never makes the spool refuse a new upload (default: 26843545600, 25 GiB)",
        example: "26843545600",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_DISK_CRITICAL_MAX_BYTES",
        description: "The most free space, in bytes, at which disk level critical starts. 0 turns level critical off, and then no write to a filesystem backend is refused on a full disk (default: 10737418240, 10 GiB)",
        example: "10737418240",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_DISK_MEASURE_TIMEOUT_SECS",
        description: "Seconds that the disk monitor waits for the free space of one directory (a hung network mount can block it). After that the role keeps its last verdict and the proxy logs a warning once (default: 5, minimum 1)",
        example: "5",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_SHUTDOWN_TIMEOUT_SECS",
        description: "Seconds that the exit waits for running blocking tasks (an xdelta3 run) after the drain steps; then the process exits (default: 10, minimum 1)",
        example: "10",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_STATE_LOCK_WAIT_SECS",
        description: "Seconds that a starting process waits for another process to release the state directory lock before it exits (default: 60; 0 = do not wait)",
        example: "60",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_RATE_LIMIT_MAX_ATTEMPTS",
        description: "Max failed auth attempts before IP lockout (default: 100)",
        example: "100",
        category: "Security",
    },
    EnvVarEntry {
        name: "DGP_RATE_LIMIT_WINDOW_SECS",
        description: "Rate limit rolling window in seconds (default: 300)",
        example: "300",
        category: "Security",
    },
    EnvVarEntry {
        name: "DGP_RATE_LIMIT_LOCKOUT_SECS",
        description: "Rate limit lockout duration in seconds (default: 600)",
        example: "600",
        category: "Security",
    },
    EnvVarEntry {
        name: "DGP_REPLAY_WINDOW_SECS",
        description: "SigV4 replay detection window for mutating requests, in seconds (default: twice the clock skew, DGP_CLOCK_SKEW_SECONDS; 0 disables)",
        example: "900",
        category: "Security",
    },
    EnvVarEntry {
        name: "DGP_SECURE_COOKIES",
        description: "Secure flag on admin session cookies: true always, false never (default: automatic — set when the listener serves TLS, from YAML or env, or a trusted X-Forwarded-Proto: https arrives)",
        example: "true",
        category: "Security",
    },
    EnvVarEntry {
        name: "DGP_BOOTSTRAP_PASSWORD",
        description: "Plaintext bootstrap password for the admin CLI (`config apply`, `admin ...`) only; never read by the server",
        example: "change-me",
        category: "Authentication",
    },
    EnvVarEntry {
        name: "DGP_RATE_LIMIT_ACCOUNT_MAX_ATTEMPTS",
        description: "Failed logins per account (any IP) before that account locks (default: 10)",
        example: "10",
        category: "Security",
    },
    EnvVarEntry {
        name: "DGP_RATE_LIMIT_ACCOUNT_WINDOW_SECS",
        description: "Rolling window for the per-account login-failure count (default: 3600)",
        example: "3600",
        category: "Security",
    },
    EnvVarEntry {
        name: "DGP_RATE_LIMIT_ACCOUNT_LOCKOUT_SECS",
        description: "Per-account lockout duration after the limit (default: 3600)",
        example: "3600",
        category: "Security",
    },
    EnvVarEntry {
        name: "DGP_ENCRYPTION_KEY",
        description: "AES-256 key (64 hex chars) of the backend named `default`. Other backends use DGP_BACKEND_<NAME>_ENCRYPTION_KEY",
        example: "<64 hex chars>",
        category: "Storage",
    },
    EnvVarEntry {
        name: "DGP_SSE_KMS_KEY_ID",
        description: "SSE-KMS key ARN or alias of the backend named `default`. Other backends use DGP_BACKEND_<NAME>_SSE_KMS_KEY_ID",
        example: "alias/dgp",
        category: "Storage",
    },
    EnvVarEntry {
        name: "DGP_MPU_DELTA_RECONSTRUCT_MAX_BYTES",
        description: "Largest multipart upload for which CompleteMultipartUpload tries a delta. It decides only whether a delta is tried, not how much memory an upload uses: every part goes to a relay file in the spool, and a delta candidate is joined into one spool file and delta-encoded as a stream. A larger upload, or one that tries no delta, is stored from its parts without a delta (default: 64 MiB)",
        example: "67108864",
        category: "Delta Engine",
    },
    EnvVarEntry {
        name: "DGP_REFERENCE_LOCK_TTL_SECS",
        description: "Cross-instance reference.bin lock lifetime when config sync is on (default: 120)",
        example: "120",
        category: "Config Sync",
    },
    EnvVarEntry {
        name: "DGP_REFERENCE_LOCK_ACQUIRE_TIMEOUT_SECS",
        description: "How long a PUT waits for the cross-instance reference lock before it fails (default: 30)",
        example: "30",
        category: "Config Sync",
    },
    EnvVarEntry {
        name: "DGP_ENCRYPTION_WITNESS_POLL_SECS",
        description: "How often each instance compares its per-bucket encryption with the one that the instances share in the sync bucket; a verdict holds two intervals, then the witnessed buckets refuse writes until a check succeeds (default: 30)",
        example: "30",
        category: "Config Sync",
    },
    EnvVarEntry {
        name: "DGP_NODE_ID",
        description: "Stable node label for coordination leases (default: derived and saved next to the config DB)",
        example: "dgp-0",
        category: "Config Sync",
    },
    EnvVarEntry {
        name: "DGP_REFERENCE_SCAN_LIMIT",
        description: "Max reference baselines one savings figure counts, from its listing (default: 1000)",
        example: "10000",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_USAGE_CACHE_TTL_SECS",
        description: "Lifetime of a cached prefix-usage scan result (default: 300)",
        example: "300",
        category: "Server",
    },
    EnvVarEntry {
        name: "DGP_RELAY_FOREIGN_MIN_AGE_SECS",
        description: "Min age before startup removes the multipart relay dir of another process that is gone (default: 3600)",
        example: "3600",
        category: "Server",
    },
];
