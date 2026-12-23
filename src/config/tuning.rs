// SPDX-License-Identifier: BUSL-1.1

//! THE table of the environment-only `DGP_*` settings.
//!
//! One row of `tunables!` declares a setting once: its field in
//! [`RuntimeTuning`], its default and its floor or ceiling, and the text of its
//! registry entry (`--show-env`, the configuration reference). The macro makes
//! the struct, the parse ([`RuntimeTuning::from_env`]) and the entries
//! ([`TUNABLE_ENTRIES`]) from the same row, so the three cannot drift.
//!
//! A snapshot is parsed once per config load and apply
//! (`Config::apply_env_overrides_tracked`) and stored in
//! [`super::Config::tuning`]. A setting is read from a snapshot, never from the
//! process environment: where a `Config` is at hand the owner reads
//! `config.tuning`, and a deep owner (an S3 client, a probe loop, a process-wide
//! ring) reads [`current`], the snapshot that boot and every apply [`install`].
//! The only functions that turn text into a setting are in this file (guard
//! `env_is_parsed_only_by_the_tunables_table`).

use super::env_overrides::parse_bool;
use super::{lookup_bool, lookup_parse, EnvLookup, EnvVarEntry};
use crate::transfer_plan as tp;
use std::fmt::Display;
use std::str::FromStr;
use std::sync::{Arc, LazyLock};

/// The xdelta3 subprocess deadlines (see `deltaglider::codec`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodecTimeouts {
    /// `DGP_CODEC_TIMEOUT_SECS`: wall clock of a buffered encode/decode.
    pub buffered_secs: u64,
    /// `DGP_CODEC_STALL_SECS`: no-progress limit of a streaming op.
    pub stall_secs: u64,
    /// `DGP_CODEC_ABSOLUTE_SECS`: hard ceiling of a streaming op; 0 = off.
    pub absolute_secs: u64,
}

impl CodecTimeouts {
    /// The hard ceiling of a streaming op; `None` = off.
    pub fn absolute(&self) -> Option<std::time::Duration> {
        (self.absolute_secs != 0).then(|| std::time::Duration::from_secs(self.absolute_secs))
    }
}

const DEFAULT_CODEC_BUFFERED_SECS: u64 = 60;
const DEFAULT_CODEC_STALL_SECS: u64 = 30;
const DEFAULT_CODEC_ABSOLUTE_SECS: u64 = 0;

impl Default for CodecTimeouts {
    fn default() -> Self {
        Self {
            buffered_secs: DEFAULT_CODEC_BUFFERED_SECS,
            stall_secs: DEFAULT_CODEC_STALL_SECS,
            absolute_secs: DEFAULT_CODEC_ABSOLUTE_SECS,
        }
    }
}

/// The `/_/ready` probe policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadyProbe {
    /// `DGP_READY_TIMEOUT_SECS` (at least 1).
    pub timeout_secs: u64,
    /// `DGP_READY_RETRIES`.
    pub retries: u32,
    /// `DGP_READY_CACHE_TTL_SECS` (0 = strict; never negative).
    pub cache_ttl_secs: i64,
}

/// The disk monitor settings (`disk_watch`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskMonitorTuning {
    /// `DGP_DISK_MONITOR_INTERVAL_SECS` (at least 1).
    pub interval_secs: u64,
    /// `DGP_DISK_LOW_PERCENT`: free space below this percent of the disk
    /// is level low (1 to 50).
    pub low_percent: u8,
    /// `DGP_DISK_HIGH_PERCENT` (1 to 50).
    pub high_percent: u8,
    /// `DGP_DISK_CRITICAL_PERCENT` (1 to 50).
    pub critical_percent: u8,
    /// `DGP_DISK_RECOVER_POINTS`: a level ends when the free space is this
    /// many percentage points above its entry threshold (1 to 50).
    pub recover_points: u8,
    /// `DGP_DISK_LOW_MAX_BYTES`: the most free space at which level low
    /// starts, whatever the percent says (`0`: no level low).
    pub low_max_bytes: u64,
    /// `DGP_DISK_HIGH_MAX_BYTES` (`0`: no level high).
    pub high_max_bytes: u64,
    /// `DGP_DISK_CRITICAL_MAX_BYTES` (`0`: no level critical).
    pub critical_max_bytes: u64,
    /// `DGP_DISK_MEASURE_TIMEOUT_SECS` (at least 1): a measure of one
    /// directory that takes longer (a hung network mount) keeps the last
    /// verdict of its role and logs a warning once.
    pub measure_timeout_secs: u64,
}

impl DiskMonitorTuning {
    /// Parse the disk monitor settings from `env`, with one note for every
    /// input that is not taken as written: a value that is not a number, a
    /// percent outside 1 to 50, a ceiling or a percent that a lower level
    /// overrides. The notes are config warnings (`Config::check`,
    /// `config lint`), never silent.
    pub fn from_env(env: EnvLookup) -> (Self, Vec<String>) {
        let mut notes = Vec::new();
        let lookup_parse_number = |var: &str, notes: &mut Vec<String>| -> Option<u64> {
            let raw = env(var)?;
            match raw.trim().parse::<u64>() {
                Ok(n) => Some(n),
                Err(_) => {
                    notes.push(format!(
                        "{var}=\"{raw}\" is not a whole number; the default applies. Write a \
                         plain number (bytes, seconds or percent), not a size with a unit"
                    ));
                    None
                }
            }
        };
        let lookup_parse_percent = |var: &str, default: u8, notes: &mut Vec<String>| -> u8 {
            match lookup_parse_number(var, notes) {
                None => default,
                Some(n) if (1..=50).contains(&n) => n as u8,
                Some(n) => {
                    let used = n.clamp(1, 50);
                    notes.push(format!(
                        "{var}={n} is outside 1 to 50; {used} applies (0 would never start the \
                         level, above 50 it would cover a half-empty disk). To turn a level \
                         off set its DGP_DISK_*_MAX_BYTES to 0"
                    ));
                    used as u8
                }
            }
        };
        let low_percent = lookup_parse_percent("DGP_DISK_LOW_PERCENT", 15, &mut notes);
        let high_percent = lookup_parse_percent("DGP_DISK_HIGH_PERCENT", 10, &mut notes);
        let critical_percent = lookup_parse_percent("DGP_DISK_CRITICAL_PERCENT", 5, &mut notes);
        let recover_points = lookup_parse_percent("DGP_DISK_RECOVER_POINTS", 2, &mut notes);
        let lookup_parse_at_least_one = |var: &str, default: u64, notes: &mut Vec<String>| -> u64 {
            match lookup_parse_number(var, notes) {
                None => default,
                Some(0) => {
                    notes.push(format!("{var}=0 is not allowed; 1 applies"));
                    1
                }
                Some(n) => n,
            }
        };
        let interval_secs =
            lookup_parse_at_least_one("DGP_DISK_MONITOR_INTERVAL_SECS", 30, &mut notes);
        let measure_timeout_secs =
            lookup_parse_at_least_one("DGP_DISK_MEASURE_TIMEOUT_SECS", 5, &mut notes);
        let lookup_parse_bytes = |var: &str, default: u64, notes: &mut Vec<String>| -> u64 {
            lookup_parse_number(var, notes).unwrap_or(default)
        };
        let tuning = Self {
            interval_secs,
            low_percent,
            high_percent,
            critical_percent,
            recover_points,
            low_max_bytes: lookup_parse_bytes(
                "DGP_DISK_LOW_MAX_BYTES",
                DISK_LOW_MAX_DEFAULT,
                &mut notes,
            ),
            high_max_bytes: lookup_parse_bytes(
                "DGP_DISK_HIGH_MAX_BYTES",
                DISK_HIGH_MAX_DEFAULT,
                &mut notes,
            ),
            critical_max_bytes: lookup_parse_bytes(
                "DGP_DISK_CRITICAL_MAX_BYTES",
                DISK_CRITICAL_MAX_DEFAULT,
                &mut notes,
            ),
            measure_timeout_secs,
        };
        notes.extend(tuning.ordering_notes());
        (tuning, notes)
    }

    /// Pure: the settings that a level above overrides. A lower level never
    /// starts at a smaller free space than a higher one, so a ceiling or a
    /// percent below the one of a higher level is raised to it
    /// (`disk_watch::Thresholds`). A level that is off is skipped.
    pub fn ordering_notes(&self) -> Vec<String> {
        let mut notes = Vec::new();
        // (level, ceiling variable, percent variable, ceiling, percent), most
        // severe first.
        let levels = [
            (
                "critical",
                "DGP_DISK_CRITICAL_MAX_BYTES",
                "DGP_DISK_CRITICAL_PERCENT",
                self.critical_max_bytes,
                self.critical_percent,
            ),
            (
                "high",
                "DGP_DISK_HIGH_MAX_BYTES",
                "DGP_DISK_HIGH_PERCENT",
                self.high_max_bytes,
                self.high_percent,
            ),
            (
                "low",
                "DGP_DISK_LOW_MAX_BYTES",
                "DGP_DISK_LOW_PERCENT",
                self.low_max_bytes,
                self.low_percent,
            ),
        ];
        let on: Vec<_> = levels.iter().filter(|l| l.3 != 0).collect();
        for pair in on.windows(2) {
            let (above, above_max_var, above_pct_var, above_max, above_pct) = *pair[0];
            let (below, below_max_var, below_pct_var, below_max, below_pct) = *pair[1];
            if below_max < above_max {
                notes.push(format!(
                    "{below_max_var} ({below_max}) is below {above_max_var} ({above_max}): level \
                     {below} starts at {above_max} bytes free, so it does not start before \
                     level {above}"
                ));
            }
            if below_pct < above_pct {
                notes.push(format!(
                    "{below_pct_var} ({below_pct}) is below {above_pct_var} ({above_pct}): level \
                     {below} starts at {above_pct}% free, so it does not start before level \
                     {above}"
                ));
            }
        }
        notes
    }
}

/// The defaults of the disk ceilings: 50 GiB for low, 25 GiB for high, 10 GiB
/// for critical. Critical leaves room for two uploads of the 5 GiB that one
/// backend PUT takes, high for five, low for ten.
pub const DISK_LOW_MAX_DEFAULT: u64 = 50 * 1024 * 1024 * 1024;
pub const DISK_HIGH_MAX_DEFAULT: u64 = 25 * 1024 * 1024 * 1024;
pub const DISK_CRITICAL_MAX_DEFAULT: u64 = 10 * 1024 * 1024 * 1024;

/// The default of `DGP_SHUTDOWN_TIMEOUT_SECS`. The steps before this wait
/// are `shutdown::budget`, so the longest stop is 10 + 15 + 10 + 10 = 45 s.
/// The Helm chart gives a pod 60 s (`terminationGracePeriodSeconds`), which is
/// more than that sum.
pub const DEFAULT_SHUTDOWN_TIMEOUT_SECS: u64 = 10;

/// The default of `DGP_STATE_LOCK_WAIT_SECS`: how long a new process waits
/// for the old one to release the state directory lock.
pub const DEFAULT_STATE_LOCK_WAIT_SECS: u64 = 60;

/// The default of `DGP_BACKEND_SHARE_PERCENT`.
pub const DEFAULT_BACKEND_SHARE_PERCENT: u8 = 75;

/// The default of `DGP_SPOOL_READ_SHARE_PERCENT`.
pub const DEFAULT_SPOOL_READ_SHARE_PERCENT: u8 = 25;

/// The default of `DGP_SPOOL_READ_MAX_PERCENT`.
pub const DEFAULT_SPOOL_READ_MAX_PERCENT: u8 = 75;

/// The default of `DGP_RESPONSE_MAX_HOLD_SECS`: 6 hours.
pub const DEFAULT_RESPONSE_MAX_HOLD_SECS: u64 = 21_600;

/// The default of `DGP_MULTIPART_PRINCIPAL_SHARE_PERCENT`.
pub const DEFAULT_MULTIPART_PRINCIPAL_SHARE_PERCENT: u8 = 25;

/// The default of `DGP_RESPONSE_STALL_SECS`.
pub const DEFAULT_RESPONSE_STALL_SECS: u64 = 60;

/// How one setting is read from the environment: the value of `name`, or its
/// default, with the floor, ceiling or fallback of its row.
trait Spec<T> {
    fn read(&self, env: EnvLookup, name: &str) -> T;
}

/// A number with a default. A value that does not parse warns (through
/// `lookup_parse`) and gives the default.
struct Num<T> {
    default: T,
    floor: Option<T>,
    ceiling: Option<T>,
    zero_is_default: bool,
}

impl<T: Copy> Num<T> {
    fn new(default: T) -> Self {
        Self {
            default,
            floor: None,
            ceiling: None,
            zero_is_default: false,
        }
    }

    /// The value is raised to `floor`.
    fn at_least(mut self, floor: T) -> Self {
        self.floor = Some(floor);
        self
    }

    /// The value is kept between `floor` and `ceiling`.
    fn between(mut self, floor: T, ceiling: T) -> Self {
        self.floor = Some(floor);
        self.ceiling = Some(ceiling);
        self
    }

    /// A `0` reads as the default.
    fn zero_is_default(mut self) -> Self {
        self.zero_is_default = true;
        self
    }
}

impl<T> Spec<T> for Num<T>
where
    T: Copy + Ord + Default + FromStr,
    T::Err: Display,
{
    fn read(&self, env: EnvLookup, name: &str) -> T {
        let mut value = lookup_parse(env, name).unwrap_or(self.default);
        if self.zero_is_default && value == T::default() {
            value = self.default;
        }
        if let Some(floor) = self.floor {
            value = value.max(floor);
        }
        if let Some(ceiling) = self.ceiling {
            value = value.min(ceiling);
        }
        value
    }
}

/// A number that may be absent: `None` when the variable is unset or does not
/// parse. With [`Self::or_auto`], the word `auto` is the same as unset.
struct Maybe<T> {
    floor: Option<T>,
    auto_word: bool,
}

impl<T> Maybe<T> {
    fn new() -> Self {
        Self {
            floor: None,
            auto_word: false,
        }
    }

    /// The variable is automatic when unset, so `auto` says that on purpose.
    fn or_auto(mut self) -> Self {
        self.auto_word = true;
        self
    }

    fn at_least(mut self, floor: T) -> Self {
        self.floor = Some(floor);
        self
    }
}

impl<T> Spec<Option<T>> for Maybe<T>
where
    T: Copy + Ord + FromStr,
    T::Err: Display,
{
    fn read(&self, env: EnvLookup, name: &str) -> Option<T> {
        if self.auto_word && env(name).is_some_and(|raw| raw.trim().eq_ignore_ascii_case("auto")) {
            return None;
        }
        let value = lookup_parse::<T>(env, name)?;
        Some(self.floor.map_or(value, |floor| value.max(floor)))
    }
}

/// A boolean (`true`/`1`/`yes`/`on`, `false`/`0`/`no`/`off`); anything else
/// warns and gives the default.
struct Flag(bool);

impl Flag {
    fn new(default: bool) -> Self {
        Self(default)
    }
}

impl Spec<bool> for Flag {
    fn read(&self, env: EnvLookup, name: &str) -> bool {
        lookup_bool(env, name, self.0)
    }
}

/// A boolean that may be absent: a value that is not one reads as absent.
struct TriState;

impl Spec<Option<bool>> for TriState {
    fn read(&self, env: EnvLookup, name: &str) -> Option<bool> {
        env(name).and_then(|raw| parse_bool(&raw))
    }
}

/// The raw text, empty when unset.
struct Text;

impl Spec<String> for Text {
    fn read(&self, env: EnvLookup, name: &str) -> String {
        env(name).unwrap_or_default()
    }
}

/// A setting with a parse of its own.
struct Custom<T>(for<'a> fn(EnvLookup<'a>, &str) -> T);

fn custom<T>(parse: for<'a> fn(EnvLookup<'a>, &str) -> T) -> Custom<T> {
    Custom(parse)
}

impl<T> Spec<T> for Custom<T> {
    fn read(&self, env: EnvLookup, name: &str) -> T {
        (self.0)(env, name)
    }
}

/// `[name]` for a numeric row, nothing for another kind.
macro_rules! numeric_name {
    (num $name:literal) => {
        &[$name][..]
    };
    ($kind:ident $name:literal) => {
        &[][..]
    };
}

/// Declares the environment-only settings. Sections:
///
/// - `rows`: `kind field: Type = spec; env "NAME", "Category", "example", "text";`
///   `kind` is `num`, `flag` or `text`. A row is a field, a parse and a registry
///   entry. `spec` may use the fields above it.
/// - `bound`: a field whose variable is also bound to a YAML field, so the
///   registry (`registry.rs`) already lists it.
/// - `doc_only`: a variable that a group parse reads (a field that holds several
///   settings); only its registry entry is made here.
/// - `derived`: fields that no single variable sets.
macro_rules! tunables {
    (
        $env:ident;
        rows {
            $(
                $kind:ident $field:ident : $ty:ty = $spec:expr;
                    env $name:literal, $cat:literal, $example:literal, $doc:literal;
            )*
        }
        bound {
            $( $bfield:ident : $bty:ty = $bspec:expr; env $bname:literal; )*
        }
        doc_only {
            $( $dkind:ident env $dname:literal, $dcat:literal, $dexample:literal, $ddoc:literal; )*
        }
        derived {
            $( $(#[$dmeta:meta])* $dfield:ident : $dty:ty = $dinit:expr; )*
        }
    ) => {
        /// Env-only settings of one config snapshot. See the module docs.
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct RuntimeTuning {
            $(
                #[doc = concat!("`", $name, "`: ", $doc)]
                pub $field: $ty,
            )*
            $(
                #[doc = concat!("`", $bname, "`.")]
                pub $bfield: $bty,
            )*
            $( $(#[$dmeta])* pub $dfield: $dty, )*
        }

        impl RuntimeTuning {
            /// Parse every setting from `env`. Pure apart from the warnings
            /// that `lookup_parse` prints for a value that does not parse.
            pub fn from_env($env: EnvLookup) -> Self {
                $( let $field: $ty = Spec::read(&$spec, $env, $name); )*
                $( let $bfield: $bty = Spec::read(&$bspec, $env, $bname); )*
                $( let $dfield: $dty = $dinit; )*
                Self {
                    $( $field, )*
                    $( $bfield, )*
                    $( $dfield, )*
                }
            }
        }

        /// The registry entries of the settings that this table declares.
        pub const TUNABLE_ENTRIES: &[EnvVarEntry] = &[
            $(
                EnvVarEntry {
                    name: $name,
                    description: $doc,
                    example: $example,
                    category: $cat,
                },
            )*
            $(
                EnvVarEntry {
                    name: $dname,
                    description: $ddoc,
                    example: $dexample,
                    category: $dcat,
                },
            )*
        ];

        /// `(field, variable)` of every row that sets a field.
        pub const TUNABLE_FIELDS: &[(&str, &str)] = &[
            $( (stringify!($field), $name), )*
            $( (stringify!($bfield), $bname), )*
        ];

        /// The numeric variables of the table: each needs a rule for `0`.
        pub fn numeric_variables() -> Vec<&'static str> {
            let parts: &[&[&str]] = &[
                $( numeric_name!($kind $name), )*
                $( numeric_name!($dkind $dname), )*
            ];
            parts.iter().flat_map(|p| p.iter().copied()).collect()
        }
    };
}

tunables! {
    env;
    rows {
        num request_timeout_secs: u64 = Num::new(300).at_least(1);
            env "DGP_REQUEST_TIMEOUT_SECS", "Server", "300", "Per-request timeout in seconds, answered with 504 (default: 300). The clock waits while the proxy reads a request body above the spool threshold (the body stall rule DGP_RESPONSE_STALL_SECS bounds it) and while it encodes, decodes or uploads the object";
        num max_concurrent_requests: usize = Num::new(1024).at_least(1);
            env "DGP_MAX_CONCURRENT_REQUESTS", "Server", "1024", "Max concurrent S3 API requests (default: 1024). A request that finds every slot taken waits for one, up to DGP_REQUEST_TIMEOUT_SECS";
        num header_read_timeout_secs: u64 = Num::new(crate::serve::DEFAULT_HEADER_READ_TIMEOUT.as_secs()).at_least(1);
            env "DGP_HEADER_READ_TIMEOUT_SECS", "Server", "30", "Seconds a client has to send the head of each request (the request line and the headers), and the most seconds a keep-alive connection stays idle between requests (default: 30, at least 1). The listener reads it at startup";
        num h2_idle_timeout_secs: u64 = Num::new(crate::serve::DEFAULT_H2_IDLE_TIMEOUT.as_secs()).at_least(1);
            env "DGP_H2_IDLE_TIMEOUT_SECS", "Server", "120", "Seconds an HTTP/2 connection that already got a response with a status below 400 stays open with no request in flight (default: 120, at least 1). A connection that got none (no request, or only refused ones) is closed after DGP_HEADER_READ_TIMEOUT_SECS. Keep it longer than the idle time of the connections that a reverse proxy keeps to the proxy. The listener reads it at startup";
        num max_connections: Option<usize> = Maybe::new().at_least(1);
            env "DGP_MAX_CONNECTIONS", "Server", "4096", "The most client connections open at once (default: 4 x DGP_MAX_CONCURRENT_REQUESTS, at least 4096). A connection above the cap is closed before the TLS handshake and counted in deltaglider_connections_refused_total. The listener reads it at startup";
        num max_connections_per_ip: Option<usize> = Maybe::new().at_least(1);
            env "DGP_MAX_CONNECTIONS_PER_IP", "Server", "1024", "The most client connections open at once from one TCP peer address (default: a quarter of DGP_MAX_CONNECTIONS, at least 1). A connection above the cap is closed before the TLS handshake and counted in deltaglider_connections_refused_total. Behind a reverse proxy every client has the proxy's address, so raise it there. The listener reads it at startup";
        num backend_share_percent: u8 = Num::new(DEFAULT_BACKEND_SHARE_PERCENT).between(1, 100);
            env "DGP_BACKEND_SHARE_PERCENT", "Server", "75", "With more than one storage backend: the most of DGP_MAX_CONCURRENT_REQUESTS, and of DGP_SPOOL_MAX_BYTES, that the requests to one backend may hold (1-100, default: 75). A request to a backend whose share of request slots is full gets 503 SlowDown at once; one whose share of spool is full waits for that backend's own spool. A slow backend then cannot stall the others";
        num spool_read_share_percent: u8 = Num::new(DEFAULT_SPOOL_READ_SHARE_PERCENT).between(1, 100);
            env "DGP_SPOOL_READ_SHARE_PERCENT", "Server", "25", "A principal's share of the READ spool space (an access key, or all anonymous requests), 1-100, default: 25. The shares work inside DGP_SPOOL_READ_MAX_PERCENT. A principal alone may use the larger of its share and the rest of the read cap (75 % of the cap by default); with other principals active it is always admitted up to its share. A read past that gets 503 SlowDown at once, and so does a download that would need new spool space for it: the share is asked before the download reserves or decodes anything. 100 turns the shares off (the read cap stays)";
        num spool_read_max_percent: u8 = Num::new(DEFAULT_SPOOL_READ_MAX_PERCENT).between(1, 100);
            env "DGP_SPOOL_READ_MAX_PERCENT", "Server", "75", "The most of DGP_SPOOL_MAX_BYTES that all READ requests together may hold (response streams of spool files and the downloads that fill them), 1-100, default: 75. Writes always keep the rest (25 % by default). An upload that needs more than that part can get a retryable 503 SlowDown while reads hold their cap; lower this value, or set max_object_size to that part, so that every admitted object finds space. One read on an idle proxy may be larger than the cap. 100 turns the cap off";
        num response_stall_secs: u64 = Num::new(DEFAULT_RESPONSE_STALL_SECS).at_least(1);
            env "DGP_RESPONSE_STALL_SECS", "Server", "60", "The length in seconds of one window in which a body that holds spool space must move at its minimum rate, or it ends and releases the space: a response body (a large delta GET, read by the client) and a request body above the spool threshold (a PutObject, UploadPart or form upload, sent by the client). A cut request body answers 400 RequestTimeout (default: 60, at least 1). The minimum per window is 64 KiB, or more for a large file (see DGP_RESPONSE_MAX_HOLD_SECS). A client above the rate is never cut, however long the download takes";
        num response_max_hold_secs: u64 = Num::new(DEFAULT_RESPONSE_MAX_HOLD_SECS).at_least(1);
            env "DGP_RESPONSE_MAX_HOLD_SECS", "Server", "21600", "The time in seconds in which a body that holds spool space (a response body or a request body above the spool threshold) is released whatever its client does (default: 21600, 6 hours, at least 1). Each stall window the client must take at least min(held bytes, bytes the response sends) times window / this value (64 KiB at the least): 48.5 KiB/s for a 1 GiB response, 1.2 MiB/s for 25 GiB; a range sends less than the file it holds";
        flag cors_permissive: bool = Flag::new(false);
            env "DGP_CORS_PERMISSIVE", "Server", "true", "Enable permissive CORS for dev mode (default: false)";
        flag debug_headers: bool = Flag::new(false);
            env "DGP_DEBUG_HEADERS", "Server", "true", "Expose debug/fingerprinting headers (x-amz-storage-type etc.)";
        flag trust_proxy_headers: bool = Flag::new(false);
            env "DGP_TRUST_PROXY_HEADERS", "Security", "false", "Trust X-Forwarded-For/X-Real-IP from the DGP_TRUSTED_PROXY_CIDRS peers (required with true; boot refuses otherwise) for the client IP: rate limits, sessions, admission source_ip, aws:SourceIp";
        text trusted_proxy_cidrs: String = Text;
            env "DGP_TRUSTED_PROXY_CIDRS", "Security", "10.0.0.0/8,192.168.1.5", "Comma-separated CIDRs of trusted reverse proxies; XFF honored only from these peers. Required when DGP_TRUST_PROXY_HEADERS=true";
        flag iam_serve_unconfirmed: bool = Flag::new(false);
            env "DGP_IAM_SERVE_UNCONFIRMED", "Security", "false", "With a config_sync_bucket: serve IAM users from the local IAM database before one sync confirmed it. Default false: the S3 API answers 503 to IAM users until a pull or upload ends well, because a peer may have removed a user since the last run. Set true for a single instance that must restart during a sync-bucket outage";
        flag outbound_via_system_proxy: bool = Flag::new(false);
            env "DGP_OUTBOUND_USE_SYSTEM_PROXY", "Security", "false", "Send webhook, Slack and OIDC requests through the system HTTP(S) proxy (HTTP_PROXY, HTTPS_PROXY, ALL_PROXY). Default false: the proxy then resolves the target itself, so the proxy's own check of the target address does not run; only the URL text check applies. Use it only where the proxy is the sole way out";
        text secure_cookies: Option<bool> = TriState;
            env "DGP_SECURE_COOKIES", "Security", "true", "Secure flag on admin session cookies: true always, false never (default: automatic — set when the listener serves TLS, from YAML or env, or a trusted X-Forwarded-Proto: https arrives)";
        num clock_skew_secs: u32 = Num::new(900).at_least(1);
            env "DGP_CLOCK_SKEW_SECONDS", "Security", "900", "SigV4 clock skew tolerance in seconds (default: 900)";
        num replay_window_secs: u64 = Num::new(2 * u64::from(clock_skew_secs));
            env "DGP_REPLAY_WINDOW_SECS", "Security", "900", "SigV4 replay detection window for mutating requests, in seconds (default: twice the clock skew, DGP_CLOCK_SKEW_SECONDS; 0 disables)";
        num codec_buffered_secs: u64 = Num::new(DEFAULT_CODEC_BUFFERED_SECS).at_least(1);
            env "DGP_CODEC_TIMEOUT_SECS", "Delta Engine", "60", "xdelta3 subprocess timeout in seconds for the buffered path (default: 60)";
        num codec_stall_secs: u64 = Num::new(DEFAULT_CODEC_STALL_SECS).at_least(1);
            env "DGP_CODEC_STALL_SECS", "Delta Engine", "30", "Streaming codec: kill xdelta3 if no stdout progress for this long (default: 30)";
        num codec_absolute_secs: u64 = Num::new(DEFAULT_CODEC_ABSOLUTE_SECS);
            env "DGP_CODEC_ABSOLUTE_SECS", "Delta Engine", "0", "Streaming codec: absolute ceiling in seconds for one op, regardless of progress (default: 0 = off; the stall rule DGP_CODEC_STALL_SECS still kills an op that makes no progress)";
        num spool_threshold_bytes: Option<u64> = Maybe::new();
            env "DGP_SPOOL_THRESHOLD_BYTES", "Delta Engine", "16777216", "Upload bodies larger than this are read into a spool file, and delta objects larger than this reconstruct (GET) or encode (PUT) through a spool file (default: 16 MiB, capped at max_object_size)";
        num spool_acquire_timeout_secs: u64 = Num::new(120).at_least(1);
            env "DGP_SPOOL_ACQUIRE_TIMEOUT_SECS", "Delta Engine", "120", "Max wait in seconds for spool budget before a request that needs spool space (a large PUT or POST, a copy, a delta GET) fails with 503 SlowDown (default: 120)";
        text spool_max: super::limits::SpoolSetting = custom(|env, name| super::limits::parse_spool_setting(env(name).as_deref()).0);
            env "DGP_SPOOL_MAX_BYTES", "Delta Engine", "auto", "Byte budget for all spool files; a request that holds none waits, a holder gets 503 SlowDown. `auto` (default) = 50% of the free space of DGP_SPOOL_DIR at boot (25% when it shares a device with backend data; at least 1 GiB; on a tmpfs or under Kubernetes set it yourself). A percent such as `40%` = that share of the free space at boot. A number = bytes, as given. Measured once at boot, never while the proxy runs";
        num multipart_relay_upload_max: Option<u64> = Maybe::new().or_auto();
            env "DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES", "Delta Engine", "8589934592", "Max spool bytes one multipart upload may hold, which is also the largest multipart object; a part past it gets 400 EntityTooLarge (default: half of the effective spool budget; 0 = no per-upload cap)";
        num multipart_total_max: Option<u64> = Maybe::new().or_auto();
            env "DGP_MAX_TOTAL_MULTIPART_BYTES", "Server", "1073741824", "Cap on the spool space that the parts of all open multipart uploads hold together (whole MiB per part, at least 1 MiB); a part past it gets 503 SlowDown (default: half of the effective spool budget)";
        num reference_cache_max: Option<u64> = Maybe::new().or_auto();
            env "DGP_REFERENCE_CACHE_MAX_BYTES", "Server", "8589934592", "Spool space of the verified reference files that the proxy keeps across requests and restarts, so a delta GET does not read its reference from the backend again; 0 keeps none (default: 16 files of the largest reference size, at most a third of the effective spool budget)";
        num multipart_principal_share_percent: u8 = Num::new(DEFAULT_MULTIPART_PRINCIPAL_SHARE_PERCENT).between(1, 100);
            env "DGP_MULTIPART_PRINCIPAL_SHARE_PERCENT", "Server", "25", "A principal's share of the open multipart uploads (DGP_MAX_MULTIPART_UPLOADS) and of the multipart part bytes (DGP_MAX_TOTAL_MULTIPART_BYTES), 1-100, default: 25. A principal alone may use the larger of its share and the rest (75 % by default); with others active it is always admitted up to its share. A request past that gets 503 SlowDown that names the caller's own limit; 100 turns the shares off";
        num shutdown_timeout_secs: u64 = Num::new(DEFAULT_SHUTDOWN_TIMEOUT_SECS).at_least(1);
            env "DGP_SHUTDOWN_TIMEOUT_SECS", "Server", "10", "Seconds that the exit waits for running blocking tasks (an xdelta3 run) after the drain steps; then the process exits (default: 10, minimum 1)";
        num state_lock_wait_secs: u64 = Num::new(DEFAULT_STATE_LOCK_WAIT_SECS);
            env "DGP_STATE_LOCK_WAIT_SECS", "Server", "60", "Seconds that a starting process waits for another process to release the state directory lock before it exits (default: 60; 0 = do not wait)";
        num mpu_delta_reconstruct_max_bytes: Option<u64> = Maybe::new().or_auto();
            env "DGP_MPU_DELTA_RECONSTRUCT_MAX_BYTES", "Delta Engine", "auto", "Largest multipart upload for which CompleteMultipartUpload tries a delta. It decides only whether a delta is tried, not how much memory an upload uses: every part goes to a relay file in the spool, and a delta candidate is joined into one spool file and delta-encoded as a stream. A larger upload, or one that tries no delta, is stored from its parts without a delta. Unset (default) = auto: a quarter of the spool budget, at most 4 GiB; 0 = never try a delta for a multipart upload";
        num stream_copy_threshold: u64 = Num::new(tp::STREAM_COPY_THRESHOLD).at_least(1);
            env "DGP_STREAM_COPY_THRESHOLD", "Replication", "67108864", "Object size (bytes) at/above which passthrough copies stream via multipart";
        num multipart_part_size: u64 = Num::new(tp::MULTIPART_PART_SIZE).at_least(tp::S3_MIN_PART_SIZE);
            env "DGP_MULTIPART_PART_SIZE", "Replication", "67108864", "Multipart part size (bytes) for the streaming copy path";
        num upload_concurrency: usize = Num::new(tp::UPLOAD_CONCURRENCY).at_least(1);
            env "DGP_UPLOAD_CONCURRENCY", "Replication", "4", "In-flight parts per streaming multipart object copy. Overrides storage.replication.upload_concurrency (clamped 1-16) and is the default for lifecycle and migrate copies";
        num ready_timeout_secs: u64 = Num::new(3).at_least(1);
            env "DGP_READY_TIMEOUT_SECS", "Server", "3", "Per-attempt backend timeout for the /_/ready probe (default: 3)";
        num ready_retries: u32 = Num::new(2);
            env "DGP_READY_RETRIES", "Server", "2", "Extra /_/ready backend attempts after the first before reporting not-ready, with a short backoff (default: 2)";
        num ready_cache_ttl_secs: i64 = Num::new(0).at_least(0);
            env "DGP_READY_CACHE_TTL_SECS", "Server", "300", "Last-known-good window for /_/ready. 0 (default) = strict: the ListBuckets probe must succeed. When >0, a throttled list falls back to a cheap HEAD reachability check, then to a backend call that succeeded within this many seconds — so a provider LIST throttle doesn't pull a serving node out of rotation";
        num audit_ring_size: usize = Num::new(500).zero_is_default().between(1, 100_000);
            env "DGP_AUDIT_RING_SIZE", "Server", "500", "Capacity of each of the two in-memory audit rings (records and traffic) behind the admin Audit page (default: 500, at most 100000; a larger value reads as 100000).";
        num log_ring_size: usize = Num::new(2000).zero_is_default().between(1, 100_000);
            env "DGP_LOG_RING_SIZE", "Server", "2000", "Max entries in the in-memory log ring powering the admin GUI log viewer (default: 2000, at most 100000; a larger value reads as 100000).";
        text log_ring_level: tracing::Level = custom(|env, name| crate::logs::level_from_str(&env(name).unwrap_or_default()).unwrap_or(tracing::Level::INFO));
            env "DGP_LOG_RING_LEVEL", "Server", "info", "Minimum severity captured into the GUI log ring/stream (error|warn|info|debug|trace; default: info). The ring sees only events that the global log filter (log_level) lets through, so this floor can narrow it but not widen it.";
        num session_ttl_hours: u64 = Num::new(4).at_least(1);
            env "DGP_SESSION_TTL_HOURS", "Security", "4", "Admin session TTL in hours (default: 4)";
        num rate_limit_max_attempts: u32 = Num::new(100);
            env "DGP_RATE_LIMIT_MAX_ATTEMPTS", "Security", "100", "Max failed auth attempts before IP lockout (default: 100)";
        num rate_limit_window_secs: u64 = Num::new(300).at_least(crate::rate_limiter::MIN_WINDOW_SECS);
            env "DGP_RATE_LIMIT_WINDOW_SECS", "Security", "300", "A failure count ends after this many seconds with no failure (default: 300, at least 30; a smaller value reads as 30)";
        num rate_limit_lockout_secs: u64 = Num::new(600);
            env "DGP_RATE_LIMIT_LOCKOUT_SECS", "Security", "600", "Rate limit lockout duration in seconds (default: 600)";
        num rate_limit_account_max_attempts: u32 = Num::new(10);
            env "DGP_RATE_LIMIT_ACCOUNT_MAX_ATTEMPTS", "Security", "10", "Failed logins per account (any IP) before that account locks (default: 10)";
        num rate_limit_account_window_secs: u64 = Num::new(3600).at_least(crate::rate_limiter::MIN_WINDOW_SECS);
            env "DGP_RATE_LIMIT_ACCOUNT_WINDOW_SECS", "Security", "3600", "A per-account login-failure count ends after this many seconds with no failure (default: 3600, at least 30; a smaller value reads as 30)";
        num rate_limit_account_lockout_secs: u64 = Num::new(3600);
            env "DGP_RATE_LIMIT_ACCOUNT_LOCKOUT_SECS", "Security", "3600", "Per-account lockout duration after the limit (default: 3600)";
        num ingest_memory_max_bytes: u64 = Num::new(crate::deltaglider::memory_budget::DEFAULT_INGEST_MEMORY_MAX_BYTES);
            env "DGP_INGEST_MEMORY_MAX_BYTES", "Delta Engine", "1073741824", "Most memory used for upload bodies at once; a body at most DGP_SPOOL_THRESHOLD_BYTES is read into memory while this has room, else it goes to the spool; read at startup only (default: 1 GiB; 0 = every body goes to the spool)";
        num max_multipart_uploads: usize = Num::new(1000);
            env "DGP_MAX_MULTIPART_UPLOADS", "Server", "1000", "Max concurrent multipart uploads (default: 1000)";
        num multipart_idle_ttl_hours: i64 = Num::new(24);
            env "DGP_MULTIPART_IDLE_TTL_HOURS", "Server", "24", "Idle multipart upload TTL in hours before garbage collection (default: 24)";
        num multipart_sweep_interval_secs: u64 = Num::new(300).at_least(1);
            env "DGP_MULTIPART_SWEEP_INTERVAL_SECS", "Server", "300", "Multipart sweeper interval in seconds (default: 300)";
        num multipart_sweep_max_age_secs: u64 = Num::new(3600).at_least(1);
            env "DGP_MULTIPART_SWEEP_MAX_AGE_SECS", "Server", "3600", "Multipart max age cutoff for Open uploads in seconds (default: 3600)";
        num multipart_completing_timeout_secs: u64 = Num::new(multipart_sweep_max_age_secs).at_least(1);
            env "DGP_MULTIPART_COMPLETING_TIMEOUT_SECS", "Server", "3600", "Multipart Completing-state timeout in seconds (default: sweep max age)";
        num relay_foreign_min_age_secs: u64 = Num::new(3600);
            env "DGP_RELAY_FOREIGN_MIN_AGE_SECS", "Server", "3600", "Min age before startup removes the multipart relay dir of another process that is gone (default: 3600)";
        num list_size_cache_mb: u64 = Num::new(32);
            env "DGP_LIST_SIZE_CACHE_MB", "Delta Engine", "32", "Listing-size cache size in MB (original sizes of stored deltas for LIST, no TTL; default: 32)";
        flag listing_facts_gc: bool = Flag::new(true);
            env "DGP_LISTING_FACTS_GC", "S3 Backend", "false", "Periodic removal (every 6 h) of S3 listing-facts entries whose object is gone (default: true)";
        num backend_request_timeout_secs: u64 = Num::new(30);
            env "DGP_BACKEND_REQUEST_TIMEOUT_SECS", "Storage", "30", "Deadline in seconds for one S3-backend request without a large body (HEAD, GET until the first byte, LIST, DELETE), retries included; also the deadline of a health probe. A backend that does not answer in time gets a 503 naming it, and a health probe of it starts at once; only a probe that cannot connect or whose credentials are refused marks it unhealthy. An upload (PutObject, UploadPart) gets this deadline plus one second per MiB of body; server-side copies are not capped. 0 turns it off (default: 30)";
        num s3_complete_timeout_secs: u64 = Num::new(900).at_least(1);
            env "DGP_S3_COMPLETE_TIMEOUT_SECS", "Storage", "900", "Longest wait for the answer of one attempt of a CompleteMultipartUpload that the proxy sends to a backend, or of the Complete of a server-side copy (seconds, default 900, at least 1; the SDK sends up to 3 attempts)";
        num s3_read_timeout_secs: u64 = Num::new(60);
            env "DGP_S3_READ_TIMEOUT_SECS", "Storage", "60", "S3 client per-attempt read timeout (seconds)";
        num s3_connect_timeout_secs: u64 = Num::new(10);
            env "DGP_S3_CONNECT_TIMEOUT_SECS", "Storage", "10", "S3 client connect timeout (seconds)";
        num s3_attempt_timeout_secs: u64 = Num::new(300);
            env "DGP_S3_OPERATION_ATTEMPT_TIMEOUT_SECS", "Storage", "300", "S3 client per-attempt operation timeout (seconds)";
        num s3_stall_grace_secs: u64 = Num::new(20);
            env "DGP_S3_STALL_GRACE_SECS", "Storage", "20", "S3 stalled-stream protection grace period (seconds)";
        num backend_list_cooldown_secs: u64 = Num::new(30);
            env "DGP_BACKEND_LIST_COOLDOWN_SECS", "Storage", "30", "How long a backend that fails a bucket listing is skipped \
                      (its last known buckets are still listed) before the next re-probe";
        num backend_list_timeout_secs: u64 = Num::new(5).at_least(1);
            env "DGP_BACKEND_LIST_TIMEOUT_SECS", "Storage", "5", "Per-backend timeout for a single bucket-listing call \
                      (bounds a hung backend)";
        num backend_list_fresh_secs: u64 = Num::new(5);
            env "DGP_BACKEND_LIST_FRESH_SECS", "Storage", "5", "How long a successful bucket listing is served without \
                      re-probing upstream (coalesces the GUI's paired \
                      ListBuckets + origins calls); 0 disables";
        num backend_slow_request_secs: u64 = Num::new(5);
            env "DGP_BACKEND_SLOW_REQUEST_SECS", "Storage", "5", "An S3 request (to a storage backend or the coordination bucket) that takes this many seconds or more, retries included, logs one WARN line 'slow backend request' with the backend, the operation, the bucket, the key or prefix, the total time, the attempts, the time before the first attempt was sent, and the final status. An upload (PutObject, UploadPart) gets one more second per MiB of body. 0 turns the log off (default: 5)";
        num usage_cache_ttl_secs: i64 = Num::new(300);
            env "DGP_USAGE_CACHE_TTL_SECS", "Server", "300", "Snapshot age after which a quota check starts a scan (default: 300)";
        num parity_max_objects: usize = Num::new(crate::replication::parity::MAX_PARITY_OBJECTS).at_least(1000);
            env "DGP_PARITY_MAX_OBJECTS", "Replication", "1000000", "Max objects a replication Verify (parity) audit scans across \
                      both sides before it caps and reports a partial result; a \
                      runaway-scan safety ceiling (default 1000000, ≈500k/side), \
                      raise for even larger mirrors (min 1000)";
        num parity_head_concurrency: usize = Num::new(15).between(1, 64);
            env "DGP_PARITY_HEAD_CONCURRENCY", "Replication", "15", "Concurrent HEADs during a replication Verify (parity) audit \
                      on an S3 backend; higher is faster, lower is gentler on a \
                      throttling backend (clamped 1-64)";
        num backend_health_interval_secs: u64 = Num::new(crate::coordination::health::DEFAULT_HEALTH_INTERVAL.as_secs());
            env "DGP_BACKEND_HEALTH_INTERVAL_SECS", "Storage", "30", "How often every storage backend is health-probed (seconds). An unhealthy backend's buckets answer 503 until a probe succeeds. 0 turns the probe loop off, and so does DGP_BOOT_BACKEND_PROBE=off (default: 30)";
        text boot_backend_probe: crate::coordination::health::BootProbeMode = custom(|env, name| crate::coordination::health::BootProbeMode::parse(&env(name).unwrap_or_default()));
            env "DGP_BOOT_BACKEND_PROBE", "Storage", "enforce", "Boot-time backend health gate: 'enforce' (default) probes every \
                      configured backend's connectivity+credentials and refuses to start \
                      when ALL fail; 'warn' probes and logs but never exits; 'off' skips \
                      probing. Unhealthy backends' buckets answer 503 until recovery";
        flag metrics_expose_version: bool = Flag::new(false);
            env "DGP_METRICS_EXPOSE_VERSION", "Server", "true", "Put the exact build version in the `version` label of `deltaglider_build_info` on the unauthenticated /_/metrics endpoint (default: false — the label is empty; the version stays available through the authenticated admin API)";
        num reference_lock_ttl_secs: i64 = Num::new(120);
            env "DGP_REFERENCE_LOCK_TTL_SECS", "Config Sync", "120", "Cross-instance reference.bin lock lifetime when config sync is on (default: 120)";
        num reference_lock_acquire_timeout_secs: u64 = Num::new(30);
            env "DGP_REFERENCE_LOCK_ACQUIRE_TIMEOUT_SECS", "Config Sync", "30", "How long a PUT waits for the cross-instance reference lock before it fails (default: 30)";
        num encryption_witness_poll_secs: u64 = Num::new(crate::coordination::encryption_witness::DEFAULT_POLL_SECS).at_least(1);
            env "DGP_ENCRYPTION_WITNESS_POLL_SECS", "Config Sync", "30", "How often each instance compares its per-bucket encryption with the one that the instances share in the sync bucket; a verdict holds two intervals, then the witnessed buckets refuse writes until a check succeeds (default: 30)";
        num bucket_usage_flush_secs: u64 = Num::new(10).at_least(1);
            env "DGP_BUCKET_USAGE_FLUSH_SECS", "Server", "10", "Bucket-usage counter flush interval in seconds (default: 10)";
        flag boot_create_declared_buckets: bool = Flag::new(true);
            env "DGP_BOOT_CREATE_DECLARED_BUCKETS", "Storage", "false", "At boot, create every bucket declared under storage.buckets that its backend does not have: a directory on a filesystem backend, a CreateBucket on an S3 backend (after a HeadBucket). false turns this off for every backend (default: true)";
        flag boot_plaintext_check: bool = Flag::new(true);
            env "DGP_BOOT_PLAINTEXT_CHECK", "Storage", "false", "At boot, in the background, list the first 100 objects of each bucket that encrypts with a proxy key and has no open conversion window, send a HEAD for each, and log a warning that names the first object that is not encrypted (every read of it fails). false turns the check off (default: true)";
    }
    bound {
        backend_allow_local: bool = Flag::new(false); env "DGP_BACKEND_ALLOW_LOCAL";
    }
    doc_only {
        num env "DGP_DISK_MONITOR_INTERVAL_SECS", "Server", "30", "Seconds between two measures of the free disk space of the spool directory, the filesystem backend roots and the data directory (default: 30, minimum 1)";
        num env "DGP_DISK_LOW_PERCENT", "Server", "15", "Disk level low: free space below this percent of the disk, or below twice the largest spool reservation of one upload, whichever is more (default: 15, range 1 to 50)";
        num env "DGP_DISK_HIGH_PERCENT", "Server", "10", "Disk level high: free space below this percent of the disk, or below the largest spool reservation of one upload, whichever is more. The proxy then refuses new spool reservations with 503 ServiceUnavailable and the header x-deltaglider-reason: uploads-paused (default: 10, range 1 to 50)";
        num env "DGP_DISK_CRITICAL_PERCENT", "Server", "5", "Disk level critical: free space below this percent of the disk, or below 1 GiB, whichever is more. The proxy also refuses writes to the buckets of a filesystem backend on that disk (default: 5, range 1 to 50)";
        num env "DGP_DISK_RECOVER_POINTS", "Server", "2", "A disk level ends when the free space is this many percentage points of the disk above the entry threshold of the level (default: 2, range 1 to 50)";
        num env "DGP_DISK_LOW_MAX_BYTES", "Server", "53687091200", "The most free space, in bytes, at which disk level low starts, whatever DGP_DISK_LOW_PERCENT says: 5% of a 10 TiB volume is 512 GiB, which is no reason to warn. 0 turns level low off (default: 53687091200, 50 GiB)";
        num env "DGP_DISK_HIGH_MAX_BYTES", "Server", "26843545600", "The most free space, in bytes, at which disk level high starts. 0 turns level high off, and then the free space of the disk never makes the spool refuse a new upload (default: 26843545600, 25 GiB)";
        num env "DGP_DISK_CRITICAL_MAX_BYTES", "Server", "10737418240", "The most free space, in bytes, at which disk level critical starts. 0 turns level critical off, and then no write to a filesystem backend is refused on a full disk (default: 10737418240, 10 GiB)";
        num env "DGP_DISK_MEASURE_TIMEOUT_SECS", "Server", "5", "Seconds that the disk monitor waits for the free space of one directory (a hung network mount can block it). After that the role keeps its last verdict and the proxy logs a warning once (default: 5, minimum 1)";
    }
    derived {
        /// The disk monitor settings (`DGP_DISK_*`), parsed as one group.
        disk_monitor: DiskMonitorTuning = DiskMonitorTuning::from_env(env).0;
        /// What [`DiskMonitorTuning::from_env`] did not take as written (config
        /// warnings).
        disk_monitor_notes: Vec<String> = DiskMonitorTuning::from_env(env).1;
        /// The effective limits of this snapshot ([`super::Config::resolve_limits`]).
        /// `None` until the spool measured its disk at boot (a unit test, `config
        /// lint`): `auto` then reads as the defaults of earlier releases.
        limits: Option<super::limits::ResolvedLimits> = None;
        /// The variable that pins the bootstrap hash ([`env_pinned_hash_var`]).
        bootstrap_hash_env: Option<&'static str> = env_pinned_hash_var(env);
        /// `DGP_ACCESS_KEY_ID` or `DGP_SECRET_ACCESS_KEY` is set: the bootstrap
        /// SigV4 pair comes from the environment.
        bootstrap_pair_from_env: bool = ["DGP_ACCESS_KEY_ID", "DGP_SECRET_ACCESS_KEY"]
            .iter()
            .any(|v| env(v).is_some());
    }
}

impl Default for RuntimeTuning {
    /// The defaults: an empty environment.
    fn default() -> Self {
        Self::from_env(&|_| None)
    }
}

impl RuntimeTuning {
    /// `DGP_REPLAY_WINDOW_SECS` as a duration.
    pub fn replay_window(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.replay_window_secs)
    }

    /// The largest multipart upload for which Complete tries a delta: the
    /// effective limit of the snapshot, else the env value, else 64 MiB.
    pub fn mpu_reconstruct_max(&self) -> u64 {
        match &self.limits {
            Some(l) => l.effective.mpu_reconstruct_max,
            None => {
                super::limits::mpu_reconstruct_max(self.mpu_delta_reconstruct_max_bytes, None).0
            }
        }
    }

    /// The xdelta3 deadlines.
    pub fn codec_timeouts(&self) -> CodecTimeouts {
        CodecTimeouts {
            buffered_secs: self.codec_buffered_secs,
            stall_secs: self.codec_stall_secs,
            absolute_secs: self.codec_absolute_secs,
        }
    }

    /// The `/_/ready` probe policy.
    pub fn ready_settings(&self) -> ReadyProbe {
        ReadyProbe {
            timeout_secs: self.ready_timeout_secs,
            retries: self.ready_retries,
            cache_ttl_secs: self.ready_cache_ttl_secs,
        }
    }

    /// The admin session lifetime.
    pub fn session_ttl(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.session_ttl_hours.saturating_mul(3600))
    }

    /// The deadline of one backend request without a large body; `None` when
    /// `DGP_BACKEND_REQUEST_TIMEOUT_SECS` is 0.
    pub fn backend_request_timeout(&self) -> Option<std::time::Duration> {
        secs_unless_zero(self.backend_request_timeout_secs)
    }

    /// The S3 request time from which one WARN line is logged; `None` when
    /// `DGP_BACKEND_SLOW_REQUEST_SECS` is 0.
    pub fn slow_request_threshold(&self) -> Option<std::time::Duration> {
        secs_unless_zero(self.backend_slow_request_secs)
    }

    /// How long one attempt of a CompleteMultipartUpload may wait.
    pub fn s3_complete_timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.s3_complete_timeout_secs)
    }

    /// The pause between two health probes of every backend; `None` when the
    /// loop is off (`DGP_BACKEND_HEALTH_INTERVAL_SECS=0` or
    /// `DGP_BOOT_BACKEND_PROBE=off`).
    pub fn health_probe_interval(&self) -> Option<std::time::Duration> {
        if self.boot_backend_probe == crate::coordination::health::BootProbeMode::Off {
            return None;
        }
        secs_unless_zero(self.backend_health_interval_secs)
    }

    /// The bucket-listing resilience knobs: the cooldown of a failing backend,
    /// the timeout of one listing call, the window that a good listing is served.
    pub fn listing_knobs(
        &self,
    ) -> (
        std::time::Duration,
        std::time::Duration,
        std::time::Duration,
    ) {
        let secs = std::time::Duration::from_secs;
        (
            secs(self.backend_list_cooldown_secs),
            secs(self.backend_list_timeout_secs),
            secs(self.backend_list_fresh_secs),
        )
    }
}

fn secs_unless_zero(secs: u64) -> Option<std::time::Duration> {
    (secs != 0).then(|| std::time::Duration::from_secs(secs))
}

/// D15: the env var that pins the bootstrap hash, if one is set. That hash
/// wins at every boot, so a GUI change would be lost at the next start.
pub fn env_pinned_hash_var(env: impl Fn(&str) -> Option<String>) -> Option<&'static str> {
    let name = "DGP_BOOTSTRAP_PASSWORD_HASH";
    env(name)
        .is_some_and(|v| !v.trim().is_empty())
        .then_some(name)
}

/// The snapshot that boot and every config apply installed.
static CURRENT: arc_swap::ArcSwapOption<RuntimeTuning> = arc_swap::ArcSwapOption::const_empty();

/// Make `tuning` the snapshot of [`current`]. Boot installs the first one,
/// before any owner reads a setting; every apply installs its own.
pub fn install(tuning: &RuntimeTuning) {
    CURRENT.store(Some(Arc::new(tuning.clone())));
}

/// The installed snapshot; the defaults before one is installed (a unit test,
/// a library caller).
pub fn current() -> Arc<RuntimeTuning> {
    static DEFAULTS: LazyLock<Arc<RuntimeTuning>> =
        LazyLock::new(|| Arc::new(RuntimeTuning::default()));
    CURRENT.load_full().unwrap_or_else(|| Arc::clone(&DEFAULTS))
}

/// Puts the previous snapshot back on drop (tests that install one).
#[cfg(test)]
pub(crate) struct InstalledForTest(Option<Arc<RuntimeTuning>>);

#[cfg(test)]
impl Drop for InstalledForTest {
    fn drop(&mut self) {
        CURRENT.store(self.0.take());
    }
}

/// Install `tuning` until the guard drops; the caller holds a lock of its own,
/// because the snapshot is process-wide.
#[cfg(test)]
pub(crate) fn install_for_test(tuning: &RuntimeTuning) -> InstalledForTest {
    let previous = CURRENT.load_full();
    install(tuning);
    InstalledForTest(previous)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn from(pairs: &[(&str, &str)]) -> RuntimeTuning {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        RuntimeTuning::from_env(&move |n: &str| map.get(n).cloned())
    }

    /// What `0` means for each numeric `DGP_*` setting that the request path
    /// reads: a floor of 1 (a zero would stop the proxy), or `Zero` where 0
    /// is a documented value. A new setting must be added here (the source
    /// test below fails when a variable is missing).
    enum Zero {
        /// 0 is read as 1.
        Floor1,
        /// 0 is a documented value (off, or no limit).
        Meaningful(&'static str),
    }

    const ZERO_RULES: &[(&str, Zero)] = &[
        ("DGP_REQUEST_TIMEOUT_SECS", Zero::Floor1),
        ("DGP_MAX_CONCURRENT_REQUESTS", Zero::Floor1),
        ("DGP_HEADER_READ_TIMEOUT_SECS", Zero::Floor1),
        ("DGP_H2_IDLE_TIMEOUT_SECS", Zero::Floor1),
        ("DGP_MAX_CONNECTIONS", Zero::Floor1),
        ("DGP_MAX_CONNECTIONS_PER_IP", Zero::Floor1),
        ("DGP_BACKEND_SHARE_PERCENT", Zero::Floor1),
        ("DGP_SPOOL_READ_SHARE_PERCENT", Zero::Floor1),
        ("DGP_SPOOL_READ_MAX_PERCENT", Zero::Floor1),
        ("DGP_RESPONSE_MAX_HOLD_SECS", Zero::Floor1),
        ("DGP_MULTIPART_PRINCIPAL_SHARE_PERCENT", Zero::Floor1),
        ("DGP_RESPONSE_STALL_SECS", Zero::Floor1),
        // 0 would refuse every signed request (RequestTimeTooSkewed).
        ("DGP_CLOCK_SKEW_SECONDS", Zero::Floor1),
        (
            "DGP_REPLAY_WINDOW_SECS",
            Zero::Meaningful("replay check off"),
        ),
        ("DGP_CODEC_TIMEOUT_SECS", Zero::Floor1),
        ("DGP_CODEC_STALL_SECS", Zero::Floor1),
        (
            "DGP_CODEC_ABSOLUTE_SECS",
            Zero::Meaningful("no absolute ceiling: only the stall rule bounds an op"),
        ),
        (
            "DGP_SPOOL_THRESHOLD_BYTES",
            Zero::Meaningful("every body takes the spool path"),
        ),
        ("DGP_SPOOL_ACQUIRE_TIMEOUT_SECS", Zero::Floor1),
        (
            "DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES",
            Zero::Meaningful("no cap for one multipart upload"),
        ),
        (
            "DGP_MAX_TOTAL_MULTIPART_BYTES",
            Zero::Meaningful("no multipart part is admitted"),
        ),
        (
            "DGP_REFERENCE_CACHE_MAX_BYTES",
            Zero::Meaningful("no reference file is kept"),
        ),
        ("DGP_SHUTDOWN_TIMEOUT_SECS", Zero::Floor1),
        ("DGP_DISK_MONITOR_INTERVAL_SECS", Zero::Floor1),
        ("DGP_DISK_LOW_PERCENT", Zero::Floor1),
        ("DGP_DISK_HIGH_PERCENT", Zero::Floor1),
        ("DGP_DISK_CRITICAL_PERCENT", Zero::Floor1),
        ("DGP_DISK_RECOVER_POINTS", Zero::Floor1),
        ("DGP_DISK_MEASURE_TIMEOUT_SECS", Zero::Floor1),
        (
            "DGP_DISK_LOW_MAX_BYTES",
            Zero::Meaningful("no level low: the disk never warns"),
        ),
        (
            "DGP_DISK_HIGH_MAX_BYTES",
            Zero::Meaningful("no level high: the spool never refuses on the free space"),
        ),
        (
            "DGP_DISK_CRITICAL_MAX_BYTES",
            Zero::Meaningful("no level critical: no write is refused on a full backend disk"),
        ),
        (
            "DGP_STATE_LOCK_WAIT_SECS",
            Zero::Meaningful("the boot does not wait for the state directory lock"),
        ),
        (
            "DGP_MPU_DELTA_RECONSTRUCT_MAX_BYTES",
            Zero::Meaningful("no delta is rebuilt"),
        ),
        ("DGP_STREAM_COPY_THRESHOLD", Zero::Floor1),
        ("DGP_MULTIPART_PART_SIZE", Zero::Floor1),
        ("DGP_UPLOAD_CONCURRENCY", Zero::Floor1),
        ("DGP_READY_TIMEOUT_SECS", Zero::Floor1),
        ("DGP_READY_RETRIES", Zero::Meaningful("no retry")),
        (
            "DGP_READY_CACHE_TTL_SECS",
            Zero::Meaningful("strict, no cache"),
        ),
        (
            "DGP_AUDIT_RING_SIZE",
            Zero::Meaningful("0 reads as the default"),
        ),
        (
            "DGP_LOG_RING_SIZE",
            Zero::Meaningful("0 reads as the default"),
        ),
        ("DGP_SESSION_TTL_HOURS", Zero::Floor1),
        (
            "DGP_RATE_LIMIT_MAX_ATTEMPTS",
            Zero::Meaningful("0 attempts turns the per-IP limit off"),
        ),
        (
            "DGP_RATE_LIMIT_WINDOW_SECS",
            Zero::Meaningful("0 reads as 30, the shortest window"),
        ),
        (
            "DGP_RATE_LIMIT_LOCKOUT_SECS",
            Zero::Meaningful("a lockout that lasts no time"),
        ),
        (
            "DGP_RATE_LIMIT_ACCOUNT_MAX_ATTEMPTS",
            Zero::Meaningful("0 attempts turns the per-account limit off"),
        ),
        (
            "DGP_RATE_LIMIT_ACCOUNT_WINDOW_SECS",
            Zero::Meaningful("0 reads as 30, the shortest window"),
        ),
        (
            "DGP_RATE_LIMIT_ACCOUNT_LOCKOUT_SECS",
            Zero::Meaningful("a lockout that lasts no time"),
        ),
        (
            "DGP_INGEST_MEMORY_MAX_BYTES",
            Zero::Meaningful("every body goes to the spool"),
        ),
        (
            "DGP_MAX_MULTIPART_UPLOADS",
            Zero::Meaningful("no multipart upload is admitted"),
        ),
        (
            "DGP_MULTIPART_IDLE_TTL_HOURS",
            Zero::Meaningful("an idle upload is collected at once"),
        ),
        ("DGP_MULTIPART_SWEEP_INTERVAL_SECS", Zero::Floor1),
        ("DGP_MULTIPART_SWEEP_MAX_AGE_SECS", Zero::Floor1),
        ("DGP_MULTIPART_COMPLETING_TIMEOUT_SECS", Zero::Floor1),
        (
            "DGP_RELAY_FOREIGN_MIN_AGE_SECS",
            Zero::Meaningful("a leftover relay dir of a gone process is removed at once"),
        ),
        (
            "DGP_LIST_SIZE_CACHE_MB",
            Zero::Meaningful("the listing-size cache holds nothing"),
        ),
        (
            "DGP_BACKEND_REQUEST_TIMEOUT_SECS",
            Zero::Meaningful("the backend request deadline is off"),
        ),
        ("DGP_S3_COMPLETE_TIMEOUT_SECS", Zero::Floor1),
        (
            "DGP_S3_READ_TIMEOUT_SECS",
            Zero::Meaningful("passed to the SDK as given"),
        ),
        (
            "DGP_S3_CONNECT_TIMEOUT_SECS",
            Zero::Meaningful("passed to the SDK as given"),
        ),
        (
            "DGP_S3_OPERATION_ATTEMPT_TIMEOUT_SECS",
            Zero::Meaningful("passed to the SDK as given"),
        ),
        (
            "DGP_S3_STALL_GRACE_SECS",
            Zero::Meaningful("no grace period"),
        ),
        (
            "DGP_BACKEND_LIST_COOLDOWN_SECS",
            Zero::Meaningful("a failing backend is not skipped"),
        ),
        ("DGP_BACKEND_LIST_TIMEOUT_SECS", Zero::Floor1),
        (
            "DGP_BACKEND_LIST_FRESH_SECS",
            Zero::Meaningful("the listing freshness window is off"),
        ),
        (
            "DGP_BACKEND_SLOW_REQUEST_SECS",
            Zero::Meaningful("the slow-request log is off"),
        ),
        (
            "DGP_USAGE_CACHE_TTL_SECS",
            Zero::Meaningful(
                "every quota check without a stamped counter starts a scan, at most one per second",
            ),
        ),
        ("DGP_PARITY_MAX_OBJECTS", Zero::Floor1),
        ("DGP_PARITY_HEAD_CONCURRENCY", Zero::Floor1),
        (
            "DGP_BACKEND_HEALTH_INTERVAL_SECS",
            Zero::Meaningful("the health probe loop is off"),
        ),
        (
            "DGP_REFERENCE_LOCK_TTL_SECS",
            Zero::Meaningful("the lock expires at once"),
        ),
        (
            "DGP_REFERENCE_LOCK_ACQUIRE_TIMEOUT_SECS",
            Zero::Meaningful("a PUT does not wait for the lock"),
        ),
        ("DGP_ENCRYPTION_WITNESS_POLL_SECS", Zero::Floor1),
        ("DGP_BUCKET_USAGE_FLUSH_SECS", Zero::Floor1),
    ];

    /// The system proxy for the webhook, Slack and OIDC clients is an
    /// opt-in: off in an empty environment.
    #[test]
    fn the_outbound_system_proxy_is_opt_in() {
        assert!(!from(&[]).outbound_via_system_proxy);
        assert!(from(&[("DGP_OUTBOUND_USE_SYSTEM_PROXY", "true")]).outbound_via_system_proxy);
        assert!(!from(&[("DGP_OUTBOUND_USE_SYSTEM_PROXY", "no")]).outbound_via_system_proxy);
    }

    /// L1: the log ring has a ceiling; 0 still reads as the default.
    #[test]
    fn the_log_ring_size_has_a_ceiling() {
        assert_eq!(
            from(&[("DGP_LOG_RING_SIZE", "5000000")]).log_ring_size,
            100_000
        );
        assert_eq!(from(&[("DGP_LOG_RING_SIZE", "0")]).log_ring_size, 2000);
        assert_eq!(from(&[("DGP_LOG_RING_SIZE", "300")]).log_ring_size, 300);
    }

    /// `auto` is the same as unset on every limit that is automatic when unset
    /// (the registry shows `auto` as the example of one of them), and a number
    /// is still read as given.
    #[test]
    fn auto_reads_as_unset_on_the_automatic_limits() {
        let get = |t: &RuntimeTuning| {
            [
                t.multipart_relay_upload_max,
                t.multipart_total_max,
                t.reference_cache_max,
                t.mpu_delta_reconstruct_max_bytes,
            ]
        };
        let vars = [
            "DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES",
            "DGP_MAX_TOTAL_MULTIPART_BYTES",
            "DGP_REFERENCE_CACHE_MAX_BYTES",
            "DGP_MPU_DELTA_RECONSTRUCT_MAX_BYTES",
        ];
        for (i, var) in vars.iter().enumerate() {
            for word in ["auto", " AUTO "] {
                assert_eq!(get(&from(&[(var, word)]))[i], None, "{var}={word}");
            }
            let mut want = [None; 4];
            want[i] = Some(0);
            assert_eq!(get(&from(&[(var, "0")])), want, "{var}=0 is a value");
            want[i] = Some(5);
            assert_eq!(get(&from(&[(var, "5")])), want, "{var}=5");
        }
    }

    /// The audit ring has a ceiling; 0 still reads as the default.
    #[test]
    fn the_audit_ring_size_has_a_ceiling() {
        assert_eq!(
            from(&[("DGP_AUDIT_RING_SIZE", "5000000")]).audit_ring_size,
            100_000
        );
        assert_eq!(from(&[("DGP_AUDIT_RING_SIZE", "0")]).audit_ring_size, 500);
        assert_eq!(from(&[("DGP_AUDIT_RING_SIZE", "300")]).audit_ring_size, 300);
    }

    /// A failure-count window is never shorter than 30 s.
    #[test]
    fn a_rate_limit_window_has_a_floor() {
        for var in [
            "DGP_RATE_LIMIT_WINDOW_SECS",
            "DGP_RATE_LIMIT_ACCOUNT_WINDOW_SECS",
        ] {
            for (given, read) in [("0", 30), ("5", 30), ("30", 30), ("31", 31)] {
                let t = from(&[(var, given)]);
                let got = if var.contains("ACCOUNT") {
                    t.rate_limit_account_window_secs
                } else {
                    t.rate_limit_window_secs
                };
                assert_eq!(got, read, "{var}={given}");
            }
        }
    }

    /// `0` reads as `1` on every `Floor1` setting: the whole tuning struct
    /// with the variable at `0` equals the one with it at `1` (zero is the
    /// value that turned `DGP_MAX_CONCURRENT_REQUESTS=0` into a hang).
    #[test]
    fn a_zero_never_stops_the_proxy() {
        let mut floors = 0;
        for (var, rule) in ZERO_RULES {
            match rule {
                Zero::Floor1 => {
                    floors += 1;
                    // The settings are equal; the note that says so is not.
                    let (mut zero, mut one) = (from(&[(var, "0")]), from(&[(var, "1")]));
                    zero.disk_monitor_notes.clear();
                    one.disk_monitor_notes.clear();
                    assert_eq!(zero, one, "{var}=0 must read as 1");
                }
                Zero::Meaningful(why) => {
                    assert!(!why.is_empty(), "{var} documents what 0 means");
                }
            }
        }
        assert!(floors >= 10, "the table holds the Floor1 rows");
    }

    /// Every numeric variable of the table has a row in [`ZERO_RULES`]: a new
    /// setting cannot skip the question "what does 0 do?".
    #[test]
    fn every_numeric_variable_has_a_zero_rule() {
        let vars: std::collections::BTreeSet<&str> = numeric_variables().into_iter().collect();
        assert!(
            vars.len() >= 60,
            "the table holds the numeric rows: {vars:?}"
        );
        let ruled: std::collections::BTreeSet<&str> = ZERO_RULES.iter().map(|(v, _)| *v).collect();
        let missing: Vec<_> = vars.difference(&ruled).collect();
        assert!(missing.is_empty(), "add a ZERO_RULES row for: {missing:?}");
        let stale: Vec<_> = ruled.difference(&vars).collect();
        assert!(stale.is_empty(), "ZERO_RULES rows nothing reads: {stale:?}");
    }

    /// B109: s3s accepts a signature dated up to the skew AHEAD, so one
    /// first used at t0 still verifies at t0 + 2 x skew. The default window
    /// must refuse its replay that long.
    #[test]
    fn the_default_replay_window_covers_a_future_dated_signature() {
        let t = RuntimeTuning::default();
        assert!(
            t.replay_window_secs >= 2 * u64::from(t.clock_skew_secs),
            "window {} < 2 x skew {}",
            t.replay_window_secs,
            t.clock_skew_secs
        );
    }

    /// Every disk monitor input that is not taken as written has a note
    /// that names the variable and the value (never silent), and the
    /// effective value is the documented fallback.
    #[test]
    fn the_disk_monitor_notes_name_every_input_that_is_not_taken_as_written() {
        let parse = |pairs: &[(&str, &str)]| {
            let env: std::collections::HashMap<String, String> = pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            DiskMonitorTuning::from_env(&|k| env.get(k).cloned())
        };
        let has = |notes: &[String], needle: &str| notes.iter().any(|n| n.contains(needle));
        let (t, notes) = parse(&[("DGP_DISK_CRITICAL_MAX_BYTES", "10GiB")]);
        assert_eq!(
            t.critical_max_bytes, DISK_CRITICAL_MAX_DEFAULT,
            "default applies"
        );
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(
            has(&notes, "DGP_DISK_CRITICAL_MAX_BYTES=\"10GiB\""),
            "{notes:?}"
        );
        let (t, notes) = parse(&[
            ("DGP_DISK_LOW_PERCENT", "0"),
            ("DGP_DISK_HIGH_PERCENT", "99"),
        ]);
        assert_eq!((t.low_percent, t.high_percent), (1, 50));
        assert!(
            has(
                &notes,
                "DGP_DISK_LOW_PERCENT=0 is outside 1 to 50; 1 applies"
            ),
            "{notes:?}"
        );
        assert!(
            has(
                &notes,
                "DGP_DISK_HIGH_PERCENT=99 is outside 1 to 50; 50 applies"
            ),
            "{notes:?}"
        );
        let (t, notes) = parse(&[
            ("DGP_DISK_MONITOR_INTERVAL_SECS", "0"),
            ("DGP_DISK_MEASURE_TIMEOUT_SECS", "abc"),
        ]);
        assert_eq!((t.interval_secs, t.measure_timeout_secs), (1, 5));
        assert!(has(&notes, "DGP_DISK_MONITOR_INTERVAL_SECS=0"), "{notes:?}");
        assert!(
            has(&notes, "DGP_DISK_MEASURE_TIMEOUT_SECS=\"abc\""),
            "{notes:?}"
        );
        // A ceiling or a percent below the one of a higher level.
        let (_, notes) = parse(&[
            ("DGP_DISK_HIGH_MAX_BYTES", "1"),
            ("DGP_DISK_LOW_PERCENT", "3"),
        ]);
        assert!(
            has(
                &notes,
                "DGP_DISK_HIGH_MAX_BYTES (1) is below DGP_DISK_CRITICAL_MAX_BYTES"
            ),
            "{notes:?}"
        );
        assert!(
            has(
                &notes,
                "DGP_DISK_LOW_PERCENT (3) is below DGP_DISK_HIGH_PERCENT (10)"
            ),
            "{notes:?}"
        );
        // A level that is off is skipped: no note about the order around it.
        let (_, notes) = parse(&[("DGP_DISK_HIGH_MAX_BYTES", "0")]);
        assert!(notes.is_empty(), "{notes:?}");
        // The defaults: nothing to say.
        let (t, notes) = parse(&[]);
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(t.low_max_bytes, DISK_LOW_MAX_DEFAULT);
    }

    #[test]
    fn empty_env_gives_the_documented_defaults() {
        let t = RuntimeTuning::default();
        assert_eq!(t.request_timeout_secs, 300);
        assert_eq!(t.max_concurrent_requests, 1024);
        assert!(!t.cors_permissive && !t.debug_headers && !t.trust_proxy_headers);
        assert_eq!(t.secure_cookies, None);
        assert_eq!((t.clock_skew_secs, t.replay_window_secs), (900, 1800));
        assert_eq!(t.codec_timeouts(), CodecTimeouts::default());
        assert_eq!(
            (
                t.codec_buffered_secs,
                t.codec_stall_secs,
                t.codec_absolute_secs
            ),
            (60, 30, 0)
        );
        assert_eq!(
            t.codec_timeouts().absolute(),
            None,
            "no absolute ceiling by default"
        );
        assert_eq!(t.spool_threshold_bytes, None);
        assert_eq!(t.spool_acquire_timeout_secs, 120);
        assert_eq!(t.spool_read_share_percent, 25);
        assert_eq!(
            (t.spool_read_max_percent, t.response_max_hold_secs),
            (75, 21_600)
        );
        assert_eq!(t.response_stall_secs, 60);
        assert_eq!(
            t.disk_monitor,
            DiskMonitorTuning {
                interval_secs: 30,
                low_percent: 15,
                high_percent: 10,
                critical_percent: 5,
                recover_points: 2,
                low_max_bytes: 50 * 1024 * 1024 * 1024,
                high_max_bytes: 25 * 1024 * 1024 * 1024,
                critical_max_bytes: 10 * 1024 * 1024 * 1024,
                measure_timeout_secs: 5,
            }
        );
        assert_eq!(t.shutdown_timeout_secs, DEFAULT_SHUTDOWN_TIMEOUT_SECS);
        assert_eq!(t.state_lock_wait_secs, DEFAULT_STATE_LOCK_WAIT_SECS);
        assert_eq!(t.mpu_delta_reconstruct_max_bytes, None);
        assert_eq!(t.mpu_reconstruct_max(), 64 * 1024 * 1024);
        assert_eq!(
            (
                t.stream_copy_threshold,
                t.multipart_part_size,
                t.upload_concurrency
            ),
            (
                crate::transfer_plan::STREAM_COPY_THRESHOLD,
                crate::transfer_plan::MULTIPART_PART_SIZE,
                crate::transfer_plan::UPLOAD_CONCURRENCY
            )
        );
        assert_eq!(
            t.ready_settings(),
            ReadyProbe {
                timeout_secs: 3,
                retries: 2,
                cache_ttl_secs: 0
            }
        );
        assert_eq!(t.bootstrap_hash_env, None);
        assert!(!t.bootstrap_pair_from_env);
    }

    #[test]
    fn every_variable_is_read() {
        let t = from(&[
            ("DGP_REQUEST_TIMEOUT_SECS", "7"),
            ("DGP_MAX_CONCURRENT_REQUESTS", "8"),
            ("DGP_CORS_PERMISSIVE", "yes"),
            ("DGP_DEBUG_HEADERS", "1"),
            ("DGP_TRUST_PROXY_HEADERS", "on"),
            ("DGP_SECURE_COOKIES", "off"),
            ("DGP_CLOCK_SKEW_SECONDS", "60"),
            ("DGP_CODEC_TIMEOUT_SECS", "9"),
            ("DGP_CODEC_STALL_SECS", "10"),
            ("DGP_CODEC_ABSOLUTE_SECS", "11"),
            ("DGP_SPOOL_THRESHOLD_BYTES", "12"),
            ("DGP_SPOOL_ACQUIRE_TIMEOUT_SECS", "13"),
            ("DGP_SPOOL_READ_SHARE_PERCENT", "40"),
            ("DGP_RESPONSE_STALL_SECS", "21"),
            ("DGP_SPOOL_READ_MAX_PERCENT", "60"),
            ("DGP_RESPONSE_MAX_HOLD_SECS", "3600"),
            ("DGP_DISK_MONITOR_INTERVAL_SECS", "4"),
            ("DGP_DISK_LOW_PERCENT", "20"),
            ("DGP_DISK_HIGH_PERCENT", "99"),
            ("DGP_DISK_CRITICAL_PERCENT", "6"),
            ("DGP_DISK_RECOVER_POINTS", "3"),
            ("DGP_DISK_LOW_MAX_BYTES", "100"),
            ("DGP_DISK_HIGH_MAX_BYTES", "0"),
            ("DGP_DISK_CRITICAL_MAX_BYTES", "7"),
            ("DGP_DISK_MEASURE_TIMEOUT_SECS", "9"),
            ("DGP_SHUTDOWN_TIMEOUT_SECS", "17"),
            ("DGP_STATE_LOCK_WAIT_SECS", "19"),
            ("DGP_MPU_DELTA_RECONSTRUCT_MAX_BYTES", "14"),
            ("DGP_READY_TIMEOUT_SECS", "0"),
            ("DGP_READY_RETRIES", "5"),
            ("DGP_READY_CACHE_TTL_SECS", "-4"),
            ("DGP_STREAM_COPY_THRESHOLD", "15"),
            ("DGP_MULTIPART_PART_SIZE", "6291456"),
            ("DGP_UPLOAD_CONCURRENCY", "16"),
        ]);
        assert_eq!((t.request_timeout_secs, t.max_concurrent_requests), (7, 8));
        assert!(t.cors_permissive && t.debug_headers && t.trust_proxy_headers);
        assert_eq!(t.secure_cookies, Some(false));
        // The replay window follows the skew unless set on its own.
        assert_eq!((t.clock_skew_secs, t.replay_window_secs), (60, 120));
        assert_eq!(
            t.codec_timeouts(),
            CodecTimeouts {
                buffered_secs: 9,
                stall_secs: 10,
                absolute_secs: 11
            }
        );
        assert_eq!(t.spool_threshold_bytes, Some(12));
        assert_eq!(t.spool_acquire_timeout_secs, 13);
        assert_eq!(
            (t.spool_read_share_percent, t.response_stall_secs),
            (40, 21)
        );
        assert_eq!(
            (t.spool_read_max_percent, t.response_max_hold_secs),
            (60, 3600)
        );
        // A percent is kept in 1 to 50.
        assert_eq!(
            t.disk_monitor,
            DiskMonitorTuning {
                interval_secs: 4,
                low_percent: 20,
                high_percent: 50,
                critical_percent: 6,
                recover_points: 3,
                low_max_bytes: 100,
                high_max_bytes: 0,
                critical_max_bytes: 7,
                measure_timeout_secs: 9,
            }
        );
        assert_eq!(t.shutdown_timeout_secs, 17);
        assert_eq!(t.state_lock_wait_secs, 19);
        assert_eq!(t.mpu_delta_reconstruct_max_bytes, Some(14));
        assert_eq!(t.mpu_reconstruct_max(), 14);
        // Clamped: at least one second, never a negative TTL.
        assert_eq!(
            t.ready_settings(),
            ReadyProbe {
                timeout_secs: 1,
                retries: 5,
                cache_ttl_secs: 0
            }
        );
        assert_eq!(
            (
                t.stream_copy_threshold,
                t.multipart_part_size,
                t.upload_concurrency
            ),
            (15, 6 * 1024 * 1024, 16)
        );
        assert!(from(&[("DGP_SECRET_ACCESS_KEY", "x")]).bootstrap_pair_from_env);
        assert_eq!(
            from(&[("DGP_BOOTSTRAP_PASSWORD_HASH", "$2b$x")]).bootstrap_hash_env,
            Some("DGP_BOOTSTRAP_PASSWORD_HASH")
        );
        assert_eq!(
            from(&[("DGP_REPLAY_WINDOW_SECS", "0")]).replay_window_secs,
            0
        );
    }

    /// The snapshot follows the environment at load AND at every admin
    /// apply: an edit parsed from YAML carries no tuning of its own.
    #[test]
    fn the_config_snapshot_follows_the_env_through_load_and_apply() {
        let env = |n: &str| (n == "DGP_DEBUG_HEADERS").then(|| "true".to_string());
        let mut running = crate::config::Config::default();
        running.apply_env_overrides_at_load(&env);
        assert!(running.tuning.debug_headers);

        let mut edited: crate::config::Config =
            serde_yaml::from_str("max_delta_ratio: 0.5\n").unwrap();
        assert!(!edited.tuning.debug_headers, "YAML never carries it");
        edited.reapply_env_overrides(&running, &env).unwrap();
        assert!(edited.tuning.debug_headers);
    }

    /// A zero threshold would stream an empty object as a zero-part
    /// upload, a part below the S3 minimum is illegal, and zero in-flight
    /// parts never finishes a copy.
    #[test]
    fn streaming_copy_settings_are_floored() {
        let t = from(&[
            ("DGP_STREAM_COPY_THRESHOLD", "0"),
            ("DGP_MULTIPART_PART_SIZE", "1024"),
            ("DGP_UPLOAD_CONCURRENCY", "0"),
        ]);
        assert_eq!(t.stream_copy_threshold, 1);
        assert_eq!(
            t.multipart_part_size,
            crate::transfer_plan::S3_MIN_PART_SIZE
        );
        assert_eq!(t.upload_concurrency, 1);
    }

    #[test]
    fn secure_cookies_is_tri_state() {
        for (raw, want) in [
            ("true", Some(true)),
            (" ON ", Some(true)),
            ("0", Some(false)),
            ("maybe", None),
            ("", None),
        ] {
            assert_eq!(
                from(&[("DGP_SECURE_COOKIES", raw)]).secure_cookies,
                want,
                "{raw:?}"
            );
        }
    }
}
