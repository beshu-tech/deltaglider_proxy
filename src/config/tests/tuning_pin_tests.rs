// SPDX-License-Identifier: BUSL-1.1

//! Pin of every environment-only `DGP_*` setting: name, default, what a valid
//! value gives, what `0` gives, what a value that does not parse gives. A child
//! process of the test binary runs with exactly the variables of one case and
//! prints what each owner reads, so the test never touches its own environment.

use std::collections::BTreeMap;
use std::process::Command;

/// `(variable, a valid non-default value)`.
const SETS: &[(&str, &str)] = &[
    ("DGP_REQUEST_TIMEOUT_SECS", "77"),
    ("DGP_MAX_CONCURRENT_REQUESTS", "55"),
    ("DGP_HEADER_READ_TIMEOUT_SECS", "12"),
    ("DGP_H2_IDLE_TIMEOUT_SECS", "99"),
    ("DGP_MAX_CONNECTIONS", "5000"),
    ("DGP_MAX_CONNECTIONS_PER_IP", "40"),
    ("DGP_BACKEND_SHARE_PERCENT", "60"),
    ("DGP_SPOOL_READ_SHARE_PERCENT", "30"),
    ("DGP_SPOOL_READ_MAX_PERCENT", "50"),
    ("DGP_RESPONSE_STALL_SECS", "45"),
    ("DGP_RESPONSE_MAX_HOLD_SECS", "1000"),
    ("DGP_CORS_PERMISSIVE", "true"),
    ("DGP_DEBUG_HEADERS", "true"),
    ("DGP_TRUST_PROXY_HEADERS", "true"),
    ("DGP_IAM_SERVE_UNCONFIRMED", "true"),
    ("DGP_OUTBOUND_USE_SYSTEM_PROXY", "true"),
    ("DGP_SECURE_COOKIES", "true"),
    ("DGP_CLOCK_SKEW_SECONDS", "100"),
    ("DGP_REPLAY_WINDOW_SECS", "123"),
    ("DGP_CODEC_TIMEOUT_SECS", "11"),
    ("DGP_CODEC_STALL_SECS", "12"),
    ("DGP_CODEC_ABSOLUTE_SECS", "13"),
    ("DGP_SPOOL_THRESHOLD_BYTES", "4096"),
    ("DGP_SPOOL_ACQUIRE_TIMEOUT_SECS", "21"),
    ("DGP_SPOOL_MAX_BYTES", "40%"),
    ("DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES", "8192"),
    ("DGP_MAX_TOTAL_MULTIPART_BYTES", "16384"),
    ("DGP_REFERENCE_CACHE_MAX_BYTES", "32768"),
    ("DGP_MULTIPART_PRINCIPAL_SHARE_PERCENT", "40"),
    ("DGP_SHUTDOWN_TIMEOUT_SECS", "7"),
    ("DGP_STATE_LOCK_WAIT_SECS", "9"),
    ("DGP_MPU_DELTA_RECONSTRUCT_MAX_BYTES", "1000"),
    ("DGP_STREAM_COPY_THRESHOLD", "5000"),
    ("DGP_MULTIPART_PART_SIZE", "10000000"),
    ("DGP_UPLOAD_CONCURRENCY", "6"),
    ("DGP_READY_TIMEOUT_SECS", "8"),
    ("DGP_READY_RETRIES", "5"),
    ("DGP_READY_CACHE_TTL_SECS", "60"),
    ("DGP_DISK_MONITOR_INTERVAL_SECS", "17"),
    ("DGP_DISK_LOW_PERCENT", "20"),
    ("DGP_DISK_HIGH_PERCENT", "12"),
    ("DGP_DISK_CRITICAL_PERCENT", "6"),
    ("DGP_DISK_RECOVER_POINTS", "3"),
    ("DGP_DISK_LOW_MAX_BYTES", "1000"),
    ("DGP_DISK_HIGH_MAX_BYTES", "500"),
    ("DGP_DISK_CRITICAL_MAX_BYTES", "100"),
    ("DGP_DISK_MEASURE_TIMEOUT_SECS", "4"),
    ("DGP_REFERENCE_SCAN_LIMIT", "77"),
    ("DGP_AUDIT_RING_SIZE", "123"),
    ("DGP_LOG_RING_SIZE", "77"),
    ("DGP_LOG_RING_LEVEL", "debug"),
    ("DGP_SESSION_TTL_HOURS", "2"),
    ("DGP_RATE_LIMIT_MAX_ATTEMPTS", "5"),
    ("DGP_RATE_LIMIT_WINDOW_SECS", "60"),
    ("DGP_RATE_LIMIT_LOCKOUT_SECS", "120"),
    ("DGP_RATE_LIMIT_ACCOUNT_MAX_ATTEMPTS", "3"),
    ("DGP_RATE_LIMIT_ACCOUNT_WINDOW_SECS", "1800"),
    ("DGP_RATE_LIMIT_ACCOUNT_LOCKOUT_SECS", "900"),
    ("DGP_INGEST_MEMORY_MAX_BYTES", "4096"),
    ("DGP_MAX_MULTIPART_UPLOADS", "17"),
    ("DGP_MULTIPART_IDLE_TTL_HOURS", "5"),
    ("DGP_RELAY_FOREIGN_MIN_AGE_SECS", "90"),
    ("DGP_LIST_SIZE_CACHE_MB", "8"),
    ("DGP_LISTING_FACTS_GC", "false"),
    ("DGP_BACKEND_REQUEST_TIMEOUT_SECS", "11"),
    ("DGP_S3_COMPLETE_TIMEOUT_SECS", "42"),
    ("DGP_S3_READ_TIMEOUT_SECS", "61"),
    ("DGP_S3_CONNECT_TIMEOUT_SECS", "11"),
    ("DGP_S3_OPERATION_ATTEMPT_TIMEOUT_SECS", "301"),
    ("DGP_S3_STALL_GRACE_SECS", "21"),
    ("DGP_BACKEND_LIST_COOLDOWN_SECS", "31"),
    ("DGP_BACKEND_LIST_TIMEOUT_SECS", "6"),
    ("DGP_BACKEND_LIST_FRESH_SECS", "7"),
    ("DGP_BACKEND_SLOW_REQUEST_SECS", "9"),
    ("DGP_USAGE_CACHE_TTL_SECS", "60"),
    ("DGP_PARITY_MAX_OBJECTS", "5000"),
    ("DGP_PARITY_HEAD_CONCURRENCY", "20"),
    ("DGP_BACKEND_HEALTH_INTERVAL_SECS", "15"),
    ("DGP_BOOT_BACKEND_PROBE", "warn"),
    ("DGP_BACKEND_ALLOW_LOCAL", "true"),
];

/// What the proxy reads, as `variable-or-label → effective value`.
fn dump() -> Vec<(String, String)> {
    use crate::config::{process_env, tuning::RuntimeTuning};
    let t = RuntimeTuning::from_env(&process_env);
    let mut out: Vec<(String, String)> = Vec::new();
    let mut put = |k: &str, v: String| out.push((k.to_string(), v));
    put(
        "DGP_REQUEST_TIMEOUT_SECS",
        format!("{:?}", t.request_timeout_secs),
    );
    put(
        "DGP_MAX_CONCURRENT_REQUESTS",
        format!("{:?}", t.max_concurrent_requests),
    );
    put(
        "DGP_HEADER_READ_TIMEOUT_SECS",
        format!("{:?}", t.header_read_timeout_secs),
    );
    put(
        "DGP_H2_IDLE_TIMEOUT_SECS",
        format!("{:?}", t.h2_idle_timeout_secs),
    );
    put("DGP_MAX_CONNECTIONS", format!("{:?}", t.max_connections));
    put(
        "DGP_MAX_CONNECTIONS_PER_IP",
        format!("{:?}", t.max_connections_per_ip),
    );
    put(
        "DGP_BACKEND_SHARE_PERCENT",
        format!("{:?}", t.backend_share_percent),
    );
    put(
        "DGP_SPOOL_READ_SHARE_PERCENT",
        format!("{:?}", t.spool_read_share_percent),
    );
    put(
        "DGP_SPOOL_READ_MAX_PERCENT",
        format!("{:?}", t.spool_read_max_percent),
    );
    put(
        "DGP_RESPONSE_STALL_SECS",
        format!("{:?}", t.response_stall_secs),
    );
    put(
        "DGP_RESPONSE_MAX_HOLD_SECS",
        format!("{:?}", t.response_max_hold_secs),
    );
    put("DGP_CORS_PERMISSIVE", format!("{:?}", t.cors_permissive));
    put("DGP_DEBUG_HEADERS", format!("{:?}", t.debug_headers));
    put(
        "DGP_TRUST_PROXY_HEADERS",
        format!("{:?}", t.trust_proxy_headers),
    );
    put(
        "DGP_IAM_SERVE_UNCONFIRMED",
        format!("{:?}", t.iam_serve_unconfirmed),
    );
    put(
        "DGP_OUTBOUND_USE_SYSTEM_PROXY",
        format!("{:?}", t.outbound_via_system_proxy),
    );
    put("DGP_SECURE_COOKIES", format!("{:?}", t.secure_cookies));
    put("DGP_CLOCK_SKEW_SECONDS", format!("{:?}", t.clock_skew_secs));
    put(
        "DGP_REPLAY_WINDOW_SECS",
        format!("{:?}", t.replay_window_secs),
    );
    put(
        "DGP_CODEC_TIMEOUT_SECS",
        format!("{:?}", t.codec.buffered_secs),
    );
    put("DGP_CODEC_STALL_SECS", format!("{:?}", t.codec.stall_secs));
    put(
        "DGP_CODEC_ABSOLUTE_SECS",
        format!("{:?}", t.codec.absolute_secs),
    );
    put(
        "DGP_SPOOL_THRESHOLD_BYTES",
        format!("{:?}", t.spool_threshold_bytes),
    );
    put(
        "DGP_SPOOL_ACQUIRE_TIMEOUT_SECS",
        format!("{:?}", t.spool_acquire_timeout_secs),
    );
    put("DGP_SPOOL_MAX_BYTES", format!("{:?}", t.spool_max));
    put(
        "DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES",
        format!("{:?}", t.multipart_relay_upload_max),
    );
    put(
        "DGP_MAX_TOTAL_MULTIPART_BYTES",
        format!("{:?}", t.multipart_total_max),
    );
    put(
        "DGP_REFERENCE_CACHE_MAX_BYTES",
        format!("{:?}", t.reference_cache_max),
    );
    put(
        "DGP_MULTIPART_PRINCIPAL_SHARE_PERCENT",
        format!("{:?}", t.multipart_principal_share_percent),
    );
    put(
        "DGP_SHUTDOWN_TIMEOUT_SECS",
        format!("{:?}", t.shutdown_timeout_secs),
    );
    put(
        "DGP_STATE_LOCK_WAIT_SECS",
        format!("{:?}", t.state_lock_wait_secs),
    );
    put(
        "DGP_MPU_DELTA_RECONSTRUCT_MAX_BYTES",
        format!("{:?}", t.mpu_delta_reconstruct_max_bytes),
    );
    put(
        "DGP_STREAM_COPY_THRESHOLD",
        format!("{:?}", t.stream_copy_threshold),
    );
    put(
        "DGP_MULTIPART_PART_SIZE",
        format!("{:?}", t.multipart_part_size),
    );
    put(
        "DGP_UPLOAD_CONCURRENCY",
        format!("{:?}", t.upload_concurrency),
    );
    put(
        "DGP_READY_TIMEOUT_SECS",
        format!("{:?}", t.ready.timeout_secs),
    );
    put("DGP_READY_RETRIES", format!("{:?}", t.ready.retries));
    put(
        "DGP_READY_CACHE_TTL_SECS",
        format!("{:?}", t.ready.cache_ttl_secs),
    );
    put(
        "DGP_DISK_MONITOR_INTERVAL_SECS",
        format!("{:?}", t.disk_monitor.interval_secs),
    );
    put(
        "DGP_DISK_LOW_PERCENT",
        format!("{:?}", t.disk_monitor.low_percent),
    );
    put(
        "DGP_DISK_HIGH_PERCENT",
        format!("{:?}", t.disk_monitor.high_percent),
    );
    put(
        "DGP_DISK_CRITICAL_PERCENT",
        format!("{:?}", t.disk_monitor.critical_percent),
    );
    put(
        "DGP_DISK_RECOVER_POINTS",
        format!("{:?}", t.disk_monitor.recover_points),
    );
    put(
        "DGP_DISK_LOW_MAX_BYTES",
        format!("{:?}", t.disk_monitor.low_max_bytes),
    );
    put(
        "DGP_DISK_HIGH_MAX_BYTES",
        format!("{:?}", t.disk_monitor.high_max_bytes),
    );
    put(
        "DGP_DISK_CRITICAL_MAX_BYTES",
        format!("{:?}", t.disk_monitor.critical_max_bytes),
    );
    put(
        "DGP_DISK_MEASURE_TIMEOUT_SECS",
        format!("{:?}", t.disk_monitor.measure_timeout_secs),
    );
    put("disk monitor notes", format!("{:?}", t.disk_monitor_notes));
    put(
        "DGP_REFERENCE_SCAN_LIMIT",
        format!("{:?}", t.reference_scan_limit),
    );

    put(
        "DGP_AUDIT_RING_SIZE",
        format!("{:?}", crate::audit::ring_capacity()),
    );
    put(
        "DGP_LOG_RING_SIZE",
        format!("{:?}", crate::logs::ring_capacity()),
    );
    put(
        "DGP_LOG_RING_LEVEL",
        format!("{:?}", crate::logs::ring_min_level()),
    );
    put(
        "DGP_SESSION_TTL_HOURS",
        format!("{:?}", crate::session::default_session_ttl()),
    );
    let rl = crate::rate_limiter::RateLimiter::default_auth();
    put(
        "DGP_RATE_LIMIT_MAX_ATTEMPTS",
        format!("{:?}", rl.per_ip_policy().0),
    );
    put(
        "DGP_RATE_LIMIT_WINDOW_SECS",
        format!("{:?}", rl.per_ip_policy().1),
    );
    put(
        "DGP_RATE_LIMIT_LOCKOUT_SECS",
        format!("{:?}", rl.per_ip_policy().2),
    );
    put(
        "DGP_RATE_LIMIT_ACCOUNT_MAX_ATTEMPTS",
        format!("{:?}", rl.account_policy().0),
    );
    put(
        "DGP_RATE_LIMIT_ACCOUNT_WINDOW_SECS",
        format!("{:?}", rl.account_policy().1),
    );
    put(
        "DGP_RATE_LIMIT_ACCOUNT_LOCKOUT_SECS",
        format!("{:?}", rl.account_policy().2),
    );
    put(
        "DGP_INGEST_MEMORY_MAX_BYTES",
        format!(
            "{:?}",
            crate::deltaglider::memory_budget::MemoryBudget::from_env().max_bytes()
        ),
    );
    put(
        "DGP_MAX_MULTIPART_UPLOADS",
        format!("{:?}", crate::multipart::default_max_uploads()),
    );
    put(
        "DGP_MULTIPART_IDLE_TTL_HOURS",
        format!("{:?}", crate::multipart::default_multipart_idle_ttl_hours()),
    );
    put(
        "DGP_RELAY_FOREIGN_MIN_AGE_SECS",
        format!("{:?}", crate::multipart::relay_foreign_min_age()),
    );
    put(
        "DGP_LIST_SIZE_CACHE_MB",
        format!("{:?}", crate::storage::list_size_cache::budget_bytes()),
    );
    put(
        "DGP_LISTING_FACTS_GC",
        format!("{:?}", crate::storage::facts_cleanup::gc_enabled()),
    );
    put(
        "DGP_BACKEND_REQUEST_TIMEOUT_SECS",
        format!(
            "{:?}",
            crate::storage::s3::client::backend_request_timeout()
        ),
    );
    put(
        "DGP_S3_COMPLETE_TIMEOUT_SECS",
        format!("{:?}", crate::storage::s3::client::complete_timeout()),
    );
    let (read, connect, attempt, stall) = crate::storage::s3::client::client_timeout_secs();
    put("DGP_S3_READ_TIMEOUT_SECS", format!("{read:?}"));
    put("DGP_S3_CONNECT_TIMEOUT_SECS", format!("{connect:?}"));
    put(
        "DGP_S3_OPERATION_ATTEMPT_TIMEOUT_SECS",
        format!("{attempt:?}"),
    );
    put("DGP_S3_STALL_GRACE_SECS", format!("{stall:?}"));
    let (cooldown, timeout, fresh) = crate::storage::routing::listing_knobs();
    put("DGP_BACKEND_LIST_COOLDOWN_SECS", format!("{cooldown:?}"));
    put("DGP_BACKEND_LIST_TIMEOUT_SECS", format!("{timeout:?}"));
    put("DGP_BACKEND_LIST_FRESH_SECS", format!("{fresh:?}"));
    put(
        "DGP_BACKEND_SLOW_REQUEST_SECS",
        format!("{:?}", crate::storage::s3::timing::slow_request_threshold()),
    );
    put(
        "DGP_USAGE_CACHE_TTL_SECS",
        format!("{:?}", crate::usage_scanner::cache_ttl_secs()),
    );
    put(
        "DGP_PARITY_MAX_OBJECTS",
        format!("{:?}", crate::replication::parity::max_parity_objects()),
    );
    put(
        "DGP_PARITY_HEAD_CONCURRENCY",
        format!("{:?}", crate::replication::parity::head_concurrency()),
    );
    put(
        "DGP_BACKEND_HEALTH_INTERVAL_SECS",
        format!("{:?}", crate::coordination::health::health_probe_interval()),
    );
    put(
        "DGP_BOOT_BACKEND_PROBE",
        format!("{:?}", crate::coordination::health::boot_probe_mode()),
    );
    put(
        "DGP_BACKEND_ALLOW_LOCAL",
        format!("{:?}", crate::storage::s3::client::s3_endpoint_kind(false)),
    );
    put(
        "advisories rate_limit_enabled",
        format!(
            "{:?}",
            crate::config::advisories::EnvView::of(&crate::config::Config::default())
                .rate_limit_enabled
        ),
    );
    out
}

/// The child half: prints the dump when the parent asks for it.
#[test]
#[ignore = "run by tuning_pin_matches_the_golden_table in a child process"]
fn tuning_pin_child() {
    for (k, v) in dump() {
        println!("PIN\t{k}\t{v}");
    }
}

/// Runs the child with exactly `env` and returns `(dump, warnings)`.
fn run_case(env: &[(String, String)]) -> (BTreeMap<String, String>, Vec<String>) {
    let exe = std::env::current_exe().expect("test binary path");
    let mut cmd = Command::new(exe);
    cmd.args([
        "--ignored",
        "--exact",
        "config::tests::tuning_pin_tests::tuning_pin_child",
        "--nocapture",
        "--test-threads=1",
    ])
    .env_clear();
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().expect("run the child");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "child failed:\n{stdout}\n{stderr}");
    let dump = stdout
        .lines()
        .filter_map(|l| l.strip_prefix("PIN\t"))
        .filter_map(|l| l.split_once('\t'))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let mut warnings: Vec<String> = stderr
        .lines()
        .filter(|l| l.starts_with("Warning: ignoring invalid "))
        .map(str::to_string)
        .collect();
    warnings.sort();
    warnings.dedup();
    (dump, warnings)
}

fn case(value_of: impl Fn(&str, &str) -> Option<String>) -> Vec<(String, String)> {
    SETS.iter()
        .filter_map(|(k, set)| value_of(k, set).map(|v| (k.to_string(), v)))
        .collect()
}

/// Writes the golden table. Run by hand when the table must be regenerated.
#[test]
#[ignore = "prints the golden table"]
fn tuning_pin_print_golden() {
    let default = run_case(&[]);
    let set = run_case(&case(|_, s| Some(s.to_string())));
    let zero = run_case(&case(|_, _| Some("0".to_string())));
    let junk = run_case(&case(|_, _| Some("abc".to_string())));
    let mut keys: Vec<&String> = default.0.keys().collect();
    keys.sort();
    for k in keys {
        println!(
            "GOLDEN\t{k}\t{}\t{}\t{}\t{}",
            default.0[k], set.0[k], zero.0[k], junk.0[k]
        );
    }
    for w in &junk.1 {
        println!("WARNING\t{w}");
    }
}

#[test]
fn tuning_pin_matches_the_golden_table() {
    let golden = include_str!("tuning_pin_golden.tsv");
    let default = run_case(&[]);
    let set = run_case(&case(|_, s| Some(s.to_string())));
    let zero = run_case(&case(|_, _| Some("0".to_string())));
    let junk = run_case(&case(|_, _| Some("abc".to_string())));
    let mut rows = 0;
    let mut warnings: Vec<String> = Vec::new();
    for line in golden.lines().filter(|l| !l.trim().is_empty()) {
        if let Some(w) = line.strip_prefix("WARNING\t") {
            warnings.push(w.to_string());
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        assert_eq!(f.len(), 6, "bad golden row: {line}");
        let key = f[1];
        assert_eq!(
            default.0.get(key).map(String::as_str),
            Some(f[2]),
            "{key}: default"
        );
        assert_eq!(
            set.0.get(key).map(String::as_str),
            Some(f[3]),
            "{key}: valid value"
        );
        assert_eq!(
            zero.0.get(key).map(String::as_str),
            Some(f[4]),
            "{key}: zero"
        );
        assert_eq!(
            junk.0.get(key).map(String::as_str),
            Some(f[5]),
            "{key}: junk"
        );
        rows += 1;
    }
    assert_eq!(
        rows,
        default.0.len(),
        "every dumped setting has a golden row"
    );
    assert_eq!(
        junk.1, warnings,
        "warning text of a value that does not parse"
    );
}
