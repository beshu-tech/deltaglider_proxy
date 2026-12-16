// SPDX-License-Identifier: BUSL-1.1

//! The `DGP_*` environment variable registry: the variables that a YAML field
//! or a raw text value (a secret, a path, a name) reads. Every other setting is
//! a row of the table in [`super::tuning`], with its parse; [`env_var_registry`]
//! joins both lists.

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
/// is not in [`env_var_registry`], but it overrides `advanced.log_level`.
pub const RUST_LOG: &str = "RUST_LOG";

/// The entries of the variables that no tunables row declares.
///
/// `every_dgp_literal_in_src_is_registered` scans `src/` and fails when a
/// `DGP_*` literal is missing from both lists, or an entry here is read nowhere.
const REGISTERED: &[EnvVarEntry] = &[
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
        description: "Max passthrough object size in bytes for the streaming multipart copy path, or auto (default: the higher of 64 GiB and max_object_size)",
        example: "auto",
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
        name: "DGP_REPLICATION_TRANSFERS",
        description: "Concurrent objects per replication run (rclone --transfers). Overrides storage.replication.transfers (clamped 1-64)",
        example: "4",
        category: "Replication",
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
        name: "DGP_CONFIG_ENV_ALLOWLIST",
        description: "Comma-separated env var names (a trailing * matches a prefix) that admin config apply, import and restore may resolve as ${env:NAME}, beyond those the boot config uses. A * pattern never matches a DGP_* name (list it exactly), and a DGP_* name containing BOOTSTRAP_, ENCRYPTION_KEY, SECRET, DB_KEY, PASSWORD or TOKEN never matches",
        example: "LOG_LEVEL,APP_*",
        category: "Security",
    },
                                                                                                EnvVarEntry {
        name: "DGP_METRICS_BEARER_TOKEN",
        description: "When set, /_/metrics requires `Authorization: Bearer <token>` (Prometheus `authorization:` scrape setting) or an admin session; unset keeps the scrape endpoint public",
        example: "a-long-random-scrape-token",
        category: "Security",
    },
                                    EnvVarEntry {
        name: "DGP_SPOOL_DIR",
        description: "Directory for every scratch file: codec files, multipart relay parts, encrypted-write temps; created 0700, refused when another user owns it or all users can write to it (default: <system temp>/dgp-spool)",
        example: "/var/lib/deltaglider/spool",
        category: "Delta Engine",
    },
                                                                                            EnvVarEntry {
        name: "DGP_BOOTSTRAP_PASSWORD",
        description: "Plaintext bootstrap password for the admin CLI (`config apply`, `admin ...`) only; never read by the server",
        example: "change-me",
        category: "Authentication",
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
        name: "DGP_NODE_ID",
        description: "Stable node label for coordination leases (default: derived and saved next to the config DB)",
        example: "dgp-0",
        category: "Config Sync",
    },
            ];

/// Every `DGP_*` setting, grouped by category: the entries above and the rows
/// of the tunables table. No name is in both (test `no_variable_is_listed_twice`).
pub fn env_var_registry() -> Vec<&'static EnvVarEntry> {
    let mut all: Vec<&'static EnvVarEntry> = REGISTERED
        .iter()
        .chain(super::tuning::TUNABLE_ENTRIES.iter())
        .collect();
    all.sort_by_key(|e| e.category);
    all
}
