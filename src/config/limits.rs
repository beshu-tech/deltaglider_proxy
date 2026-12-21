// SPDX-License-Identifier: BUSL-1.1

//! Auto-sized limits: the spool budget, the multipart limits and
//! `max_object_size`.
//!
//! The operator gives no value and the proxy derives one from the disk that
//! holds the spool directory. The rule is ONE pure function,
//! [`derive_limits`]: the facts of the disk ([`DiskFacts`]) and the values
//! that the operator set ([`ExplicitLimits`]) go in; the effective values
//! ([`EffectiveLimits`]) and the warnings come out. The disk is measured
//! once per process, at boot, after the spool sweep ([`measure_disk_facts`],
//! a thin wrapper around `statvfs`, `statfs` and `st_dev`). A limit never
//! changes under a running upload: the budget of a process is fixed, and a
//! config apply only derives the per-upload values again from it.

use super::EnvLookup;
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::path::{Path, PathBuf};

pub const MIB: u64 = 1024 * 1024;
pub const GIB: u64 = 1024 * MIB;

/// The least spool budget that `auto` and a percent give.
pub const SPOOL_FLOOR_BYTES: u64 = GIB;

/// The `max_object_size` that an auto value has before the disk is measured
/// (a unit test, `config lint`). It is the default of releases before auto
/// sizing.
pub const UNMEASURED_MAX_OBJECT_SIZE: u64 = 100 * MIB;

/// Share of the free space that `auto` gives to the spool.
pub const AUTO_SHARE_PERCENT: u64 = 50;

/// The same, when the spool shares its device with backend data.
pub const AUTO_SHARED_DEVICE_PERCENT: u64 = 25;

/// An explicit spool budget above this share of the free space warns.
pub const WARN_SHARE_PERCENT: u64 = 90;

/// `DGP_SPOOL_MAX_BYTES`: `auto`, a percent of the free space, or bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SpoolSetting {
    #[default]
    Auto,
    /// 1 to 100.
    Percent(u8),
    Bytes(u64),
}

impl std::str::FromStr for SpoolSetting {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        let s = s.trim();
        if s.eq_ignore_ascii_case("auto") {
            return Ok(Self::Auto);
        }
        if let Some(p) = s.strip_suffix('%') {
            return match p.trim().parse::<u8>() {
                Ok(p) if (1..=100).contains(&p) => Ok(Self::Percent(p)),
                _ => Err(format!(
                    "'{s}' is not a percent from 1% to 100%; use 'auto', a percent such as '40%', or a number of bytes"
                )),
            };
        }
        s.parse::<u64>().map(Self::Bytes).map_err(|_| {
            format!("'{s}' is not 'auto', a percent such as '40%', or a number of bytes")
        })
    }
}

impl std::fmt::Display for SpoolSetting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Auto => f.write_str("auto"),
            Self::Percent(p) => write!(f, "{p}%"),
            Self::Bytes(n) => write!(f, "{n}"),
        }
    }
}

/// `max_object_size`: `auto` (the effective per-upload limit) or bytes.
/// In YAML: the word `auto` or a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BytesOrAuto {
    #[default]
    Auto,
    Bytes(u64),
}

impl std::str::FromStr for BytesOrAuto {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        let s = s.trim();
        if s.eq_ignore_ascii_case("auto") {
            return Ok(Self::Auto);
        }
        s.parse::<u64>()
            .map(Self::Bytes)
            .map_err(|_| format!("'{s}' is not 'auto' or a number of bytes"))
    }
}

impl std::fmt::Display for BytesOrAuto {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Auto => f.write_str("auto"),
            Self::Bytes(n) => write!(f, "{n}"),
        }
    }
}

impl From<u64> for BytesOrAuto {
    fn from(n: u64) -> Self {
        Self::Bytes(n)
    }
}

impl Serialize for BytesOrAuto {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Auto => s.serialize_str("auto"),
            Self::Bytes(n) => s.serialize_u64(*n),
        }
    }
}

impl<'de> Deserialize<'de> for BytesOrAuto {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl serde::de::Visitor<'_> for V {
            type Value = BytesOrAuto;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("the word 'auto' or a number of bytes")
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(BytesOrAuto::Bytes(v))
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
                u64::try_from(v)
                    .map(BytesOrAuto::Bytes)
                    .map_err(|_| E::custom("a size cannot be negative"))
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                v.parse().map_err(E::custom)
            }
        }
        d.deserialize_any(V)
    }
}

impl JsonSchema for BytesOrAuto {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "BytesOrAuto".into()
    }
    fn json_schema(gen: &mut SchemaGenerator) -> Schema {
        schemars::json_schema!({
            "description": "A number of bytes, or the word auto (derived from the disk at boot).",
            "anyOf": [gen.subschema_for::<u64>(), { "type": "string", "enum": ["auto"] }]
        })
    }
}

/// What the disk of the spool directory looks like at boot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskFacts {
    /// Bytes that a new file can use (`f_bavail`).
    pub free: u64,
    /// Size of the filesystem. 0 = the measure failed.
    pub total: u64,
    /// Bytes of spool files already in the directory after the sweep (the
    /// proxy counts them as free: it can reuse them).
    pub own_spool_bytes: u64,
    /// The directory is on a tmpfs: its free space is RAM.
    pub is_tmpfs: bool,
    /// The directory is on the same device as a filesystem backend root or
    /// the data directory.
    pub shares_device_with_data: bool,
    /// The proxy runs under Kubernetes: an `emptyDir` `sizeLimit` is not
    /// visible in the free space.
    pub in_kubernetes: bool,
}

impl DiskFacts {
    /// Free space plus the spool files that the proxy can reuse.
    pub fn available(&self) -> u64 {
        self.free.saturating_add(self.own_spool_bytes)
    }
    pub fn measured(&self) -> bool {
        self.total > 0
    }
}

/// What the operator set. `None` = not set (auto).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ExplicitLimits {
    pub spool: SpoolSetting,
    /// `DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES`; `Some(0)` = no cap.
    pub per_upload: Option<u64>,
    /// `DGP_MAX_TOTAL_MULTIPART_BYTES`.
    pub total_multipart: Option<u64>,
    /// `DGP_MULTIPART_PRINCIPAL_SHARE_PERCENT`; `None` = the default.
    pub multipart_principal_share_percent: Option<u8>,
    /// `DGP_REFERENCE_CACHE_MAX_BYTES`; `Some(0)` = no reference file is kept.
    pub reference_cache: Option<u64>,
    pub max_object_size: BytesOrAuto,
    /// `DGP_MPU_DELTA_RECONSTRUCT_MAX_BYTES`; `None` = auto ([`mpu_reconstruct_max`]).
    pub mpu_reconstruct: Option<u64>,
    /// `max_passthrough_object_size` of the YAML file.
    pub max_passthrough: BytesOrAuto,
    /// A configured backend is an S3 backend. An object above one PUT
    /// request (5 GiB, [`S3_SINGLE_PUT_MAX_BYTES`]) is stored as a backend
    /// multipart upload, so the object maximum of S3 (5 TiB,
    /// [`S3_OBJECT_MAX_BYTES`]) is the most it holds.
    pub s3_backend: bool,
    /// The spool directory shares its device with data NOW (a config apply
    /// added a filesystem backend after the boot measured). The budget does
    /// not change; the operator gets a warning (item `ShareChangesAtRestart`).
    pub shares_device_now: bool,
    /// A configured S3 backend hosts a proxy-encrypted bucket: the stored
    /// ciphertext is larger than the plaintext, so the 5 TiB of one S3
    /// object holds less plaintext ([`largest_plaintext_in_one_object`]).
    pub s3_proxy_encrypted: bool,
    /// Any bucket on any backend is encrypted by the proxy: a body that is
    /// stored there needs its ciphertext file in the spool beside the body
    /// ([`largest_plaintext_beside_ciphertext`]).
    pub proxy_encrypted: bool,
}

/// The most that an S3 backend stores with one PUT request. A larger file
/// body is a backend multipart upload (`storage/s3/mpu_put.rs`).
pub const S3_SINGLE_PUT_MAX_BYTES: u64 = 5 * GIB;

/// The largest object that S3 stores (a multipart upload of up to 10 000
/// parts).
pub const S3_OBJECT_MAX_BYTES: u64 = 5 * 1024 * GIB;

/// The size limit that a request passed: names the setting that changes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeLimit {
    MaxObjectSize,
    MaxPassthroughObjectSize,
    /// The S3 limit of one part or one copy source.
    OneTransfer,
    /// The largest object that the S3 backend takes.
    BackendObject,
}

impl SizeLimit {
    /// The limit and how to change it, for the text of a refusal.
    pub fn names(self) -> &'static str {
        match self {
            Self::MaxObjectSize => {
                "max_object_size (advanced.max_object_size, DGP_MAX_OBJECT_SIZE)"
            }
            Self::MaxPassthroughObjectSize => {
                "max_passthrough_object_size (advanced.max_passthrough_object_size, \
                 DGP_MAX_PASSTHROUGH_OBJECT_SIZE)"
            }
            Self::OneTransfer => "the S3 limit of 5 GiB for one part or one copy source",
            Self::BackendObject => "the largest object that the S3 backend takes (5 TiB)",
        }
    }
}

/// Spool files of a delta encode, each up to the object's size: the body,
/// the reference and the delta output.
pub const DELTA_FILES_PLAIN: u64 = 3;

/// The same, when the store holds a second copy of the body beside the
/// other three: the ciphertext file of a proxy-encrypted bucket
/// (`file_put_spool_bytes`), or the joined file of a multipart upload
/// (`join_parts_into`) that the relay parts feed.
pub const DELTA_FILES_WITH_BODY_COPY: u64 = 4;

/// Pure: the largest object that the delta encode can take with a reference
/// of about the same size, in a plain bucket: the spool holds
/// [`DELTA_FILES_PLAIN`] files of the object's size, so an object above that
/// share of the budget is stored whole with the reason `delta-unavailable`.
/// (A reference file that an earlier request already cached still counts: it
/// holds spool space.) The test `delta_ceiling_tests` in `engine/store.rs`
/// measures both ceilings on the real store path.
pub fn delta_ceiling(spool_budget: u64) -> u64 {
    spool_budget / DELTA_FILES_PLAIN
}

/// Pure: the same for a proxy-encrypted bucket and for the delta of a
/// multipart upload: [`DELTA_FILES_WITH_BODY_COPY`] files.
pub fn delta_ceiling_with_body_copy(spool_budget: u64) -> u64 {
    spool_budget / DELTA_FILES_WITH_BODY_COPY
}

/// The most that the auto multipart delta limit takes: a delta of a bigger
/// upload costs more encode time than the saving is worth.
pub const MPU_RECONSTRUCT_AUTO_CAP: u64 = 4 * GIB;

/// The limit when no spool budget is measured (a unit test, `config lint`).
pub const UNMEASURED_MPU_RECONSTRUCT_MAX: u64 = 64 * MIB;

/// The lowest that `max_passthrough_object_size: auto` gives.
pub const MIN_AUTO_MAX_PASSTHROUGH: u64 = 64 * GIB;

/// Pure: the largest multipart upload for which Complete tries a delta.
/// Explicit = as set (0 = never). Auto = the lower of the multipart delta
/// ceiling ([`delta_ceiling_with_body_copy`]: what the join can hold in the
/// spool) and [`MPU_RECONSTRUCT_AUTO_CAP`]. `None` = no spool budget is
/// measured: 64 MiB. Auto is never 0.
pub fn mpu_reconstruct_max(explicit: Option<u64>, spool_budget: Option<u64>) -> (u64, Source) {
    match (explicit, spool_budget) {
        (Some(n), _) => (n, Source::Explicit),
        (None, Some(budget)) => (
            delta_ceiling_with_body_copy(budget).clamp(1, MPU_RECONSTRUCT_AUTO_CAP),
            Source::Auto,
        ),
        (None, None) => (UNMEASURED_MPU_RECONSTRUCT_MAX, Source::Auto),
    }
}

/// Pure: the largest object that a streaming passthrough copy handles.
/// Explicit = as set. Auto = the higher of 64 GiB (the value of earlier
/// releases) and `max_object_size`, so it is never below what the proxy
/// stores.
pub fn max_passthrough(explicit: BytesOrAuto, max_object_size: u64) -> (u64, Source) {
    match explicit {
        BytesOrAuto::Bytes(n) => (n, Source::Explicit),
        BytesOrAuto::Auto => (max_object_size.max(MIN_AUTO_MAX_PASSTHROUGH), Source::Auto),
    }
}

/// Reference files of the largest size that the auto reference cache holds.
pub const REFERENCE_CACHE_FILES: u64 = 16;

/// Pure: the largest reference. A reference is a stored object that a delta
/// was made against, so it is at most the lower of `max_object_size` and the
/// delta ceiling.
pub fn largest_reference(spool_budget: u64, max_object_size: u64) -> u64 {
    max_object_size.min(delta_ceiling(spool_budget))
}

/// Pure: the default size of the reference cache (the verified reference
/// files that delta GETs and PUTs read, kept across requests and restarts):
/// [`REFERENCE_CACHE_FILES`] files of the largest size
/// ([`largest_reference`]), and at most the delta ceiling (a third of the
/// spool budget). So one reference of the largest size always fits.
pub fn default_reference_cache(spool_budget: u64, max_object_size: u64) -> u64 {
    largest_reference(spool_budget, max_object_size)
        .saturating_mul(REFERENCE_CACHE_FILES)
        .min(delta_ceiling(spool_budget))
}

/// Pure: the largest plaintext whose encrypted form
/// (`storage::encrypting::v2::stored_len`: header + a 16-byte tag per 64 KiB
/// frame) fits in one S3 object ([`S3_OBJECT_MAX_BYTES`]).
pub fn largest_plaintext_in_one_object() -> u64 {
    use crate::storage::encrypting::v2::stored_len;
    let (mut lo, mut hi) = (0u64, S3_OBJECT_MAX_BYTES);
    // `stored_len` is strictly increasing: find the last plaintext that fits.
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        if stored_len(mid).is_some_and(|s| s <= S3_OBJECT_MAX_BYTES) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    lo
}

/// Pure: the largest plaintext whose body file AND ciphertext file
/// (`storage::encrypting::v2::stored_len`) fit in a spool of `budget` bytes
/// together. A body that is stored in a bucket that the proxy encrypts holds
/// both until the write ends (`file_put_spool_bytes`).
pub fn largest_plaintext_beside_ciphertext(budget: u64) -> u64 {
    use crate::storage::encrypting::v2::stored_len;
    let (mut lo, mut hi) = (0u64, budget);
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        if stored_len(mid).is_some_and(|s| s.saturating_add(mid) <= budget) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    lo
}

/// Where a value comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Auto,
    Explicit,
}

/// How the spool budget was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpoolBasis {
    /// `percent` of `available` bytes (`auto`: 50 or 25; or the operator's
    /// percent).
    Share { percent: u64, available: u64 },
    /// The operator gave bytes.
    Bytes,
    /// The floor, because the free space is not a reliable size.
    Floor(FloorReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloorReason {
    Tmpfs,
    Kubernetes,
    Unmeasured,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectiveLimits {
    pub spool_budget: u64,
    pub spool_source: Source,
    pub spool_basis: SpoolBasis,
    /// 0 = no cap.
    pub per_upload: u64,
    pub per_upload_source: Source,
    pub total_multipart: u64,
    pub total_multipart_source: Source,
    /// What ONE principal alone can hold of `total_multipart` (the larger of
    /// its share and the rest): a multipart object above it is refused, so
    /// `max_object_size: auto` never goes above it.
    pub multipart_reach: u64,
    pub max_object_size: u64,
    pub max_object_size_source: Source,
    /// What set `max_object_size` (the lowest of the bounds, for `auto`).
    pub max_object_size_bound: ObjectSizeBound,
    /// Objects above this are stored whole, not as a delta: see
    /// [`delta_ceiling`].
    pub delta_ceiling: u64,
    /// The same for a proxy-encrypted bucket and for a multipart upload
    /// ([`delta_ceiling_with_body_copy`]).
    pub delta_ceiling_with_body_copy: u64,
    /// Spool space of the kept reference files
    /// ([`default_reference_cache`]); 0 = none is kept.
    pub reference_cache: u64,
    pub reference_cache_source: Source,
    /// Largest multipart upload that tries a delta ([`mpu_reconstruct_max`]).
    pub mpu_reconstruct_max: u64,
    pub mpu_reconstruct_max_source: Source,
    /// Largest object of a streaming passthrough copy ([`max_passthrough`]).
    pub max_passthrough: u64,
    pub max_passthrough_source: Source,
}

/// What bounds the largest object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectSizeBound {
    /// The operator set `max_object_size`.
    Explicit,
    /// The per-upload limit of the spool.
    PerUpload,
    /// What one principal can hold of the total of all open multipart
    /// uploads (the larger of its share and the rest, 75 % by default).
    TotalMultipart,
    /// The largest object of S3: 5 TiB.
    S3ObjectMax,
    /// The same with a proxy-encrypted bucket on an S3 backend: the largest
    /// plaintext whose ciphertext fits in 5 TiB.
    S3ObjectMaxEncrypted,
    /// The spool budget itself: nothing larger can be held.
    SpoolBudget,
}

impl ObjectSizeBound {
    fn describe(self) -> &'static str {
        match self {
            Self::Explicit => "set by max_object_size",
            Self::PerUpload => "auto: the per-upload limit",
            Self::TotalMultipart => {
                "auto: what one principal can hold of the total multipart limit"
            }
            Self::S3ObjectMax => "auto: 5 TiB, the largest object that S3 stores",
            Self::S3ObjectMaxEncrypted => {
                "auto: the largest object whose encrypted form fits the 5 TiB of one S3 object"
            }
            Self::SpoolBudget => "auto: the spool budget",
        }
    }
}

/// Which multipart limit a warning names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MultipartLimit {
    PerUpload,
    Total,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitWarning {
    /// `auto` could not use the free space as a size.
    FreeSpaceUnreliable { reason: FloorReason },
    /// The floor is above the space that the disk has.
    FloorAboveAvailable { available: u64 },
    /// An explicit budget is too close to, or above, the free space.
    SpoolAboveFreeSpace {
        budget: u64,
        available: u64,
        shared_device: bool,
    },
    /// An explicit `max_object_size` is above the most that a multipart
    /// upload can hold (the lower of the per-upload limit and the total):
    /// a multipart object of that size is refused after its parts arrived.
    ObjectSizeAboveMultipartLimit {
        value: u64,
        limit: u64,
        bound: ObjectSizeBound,
    },
    /// An explicit `max_object_size` is above the largest body that fits the
    /// spool beside its ciphertext file (a bucket that the proxy encrypts): an
    /// object above `limit` is refused there with EntityTooLarge.
    ObjectSizeAboveEncryptedBody { value: u64, limit: u64, budget: u64 },
    /// An explicit per-upload limit or multipart total is above the whole
    /// spool budget: an upload of that size can never fit.
    MultipartLimitAboveBudget {
        which: MultipartLimit,
        value: u64,
        budget: u64,
    },
    /// A config apply put a filesystem backend (or data) on the device of
    /// the spool after the boot measured. The budget stays; the smaller
    /// share for a shared device applies at the next start.
    ShareChangesAtRestart,
    /// An explicit reference cache is below the largest reference: a
    /// reference above it is not kept.
    ReferenceCacheBelowLargestReference { cache: u64, largest: u64 },
}

/// Records whether the condition holds now and says whether it just began:
/// the warning for a condition that holds over several applies is logged
/// once, and again only after the condition went away and came back.
pub fn share_change_is_new(held_before: &std::sync::atomic::AtomicBool, now: bool) -> bool {
    let before = held_before.swap(now, std::sync::atomic::Ordering::AcqRel);
    now && !before
}

/// Round down to whole MiB.
fn round_down_mib(n: u64) -> u64 {
    n - n % MIB
}

/// `percent` % of `n`, without overflow.
fn percent_of(n: u64, percent: u64) -> u64 {
    (u128::from(n) * u128::from(percent) / 100) as u64
}

/// The default per-upload limit for a spool budget: half of it, at least
/// 1 MiB.
pub fn default_per_upload(spool_budget: u64) -> u64 {
    (spool_budget / 2).max(MIB)
}

/// The default total of all multipart uploads: half of the budget.
pub fn default_total_multipart(spool_budget: u64) -> u64 {
    spool_budget / 2
}

/// THE rule of the auto-sized limits. Pure.
///
/// Spool budget:
/// - bytes: as given (explicit always wins);
/// - `auto`: 50% of the free space plus the proxy's own spool files, 25%
///   when the directory shares a device with backend data; whole MiB, at
///   least 1 GiB. On a tmpfs, under Kubernetes, or when the measure failed,
///   the free space is not the real limit: the floor, and a warning;
/// - a percent: that share of the same space, whole MiB, at least 1 GiB.
///
/// The per-upload limit and the total of the multipart uploads are half of
/// the budget; `max_object_size: auto` is the lower of the per-upload limit
/// and what one principal can hold of the total (75 % with the default share).
pub fn derive_limits(
    facts: DiskFacts,
    explicit: ExplicitLimits,
) -> (EffectiveLimits, Vec<LimitWarning>) {
    let mut warnings = Vec::new();
    let available = facts.available();
    let share = |percent: u64| {
        let budget = round_down_mib(percent_of(available, percent)).max(SPOOL_FLOOR_BYTES);
        (budget, SpoolBasis::Share { percent, available })
    };
    let (spool_budget, spool_source, spool_basis) = match explicit.spool {
        SpoolSetting::Bytes(n) => (n, Source::Explicit, SpoolBasis::Bytes),
        SpoolSetting::Percent(p) => {
            let (b, basis) = share(u64::from(p));
            (b, Source::Explicit, basis)
        }
        SpoolSetting::Auto => {
            let reason = if !facts.measured() {
                Some(FloorReason::Unmeasured)
            } else if facts.is_tmpfs {
                Some(FloorReason::Tmpfs)
            } else if facts.in_kubernetes {
                Some(FloorReason::Kubernetes)
            } else {
                None
            };
            match reason {
                Some(reason) => {
                    warnings.push(LimitWarning::FreeSpaceUnreliable { reason });
                    (SPOOL_FLOOR_BYTES, Source::Auto, SpoolBasis::Floor(reason))
                }
                None => {
                    let percent = if facts.shares_device_with_data {
                        AUTO_SHARED_DEVICE_PERCENT
                    } else {
                        AUTO_SHARE_PERCENT
                    };
                    let (b, basis) = share(percent);
                    if b > available {
                        warnings.push(LimitWarning::FloorAboveAvailable { available });
                    }
                    (b, Source::Auto, basis)
                }
            }
        }
    };
    // An explicit budget against the space that the disk has.
    if spool_source == Source::Explicit && facts.measured() {
        let limit = if facts.shares_device_with_data {
            available
        } else {
            percent_of(available, WARN_SHARE_PERCENT)
        };
        if spool_budget > limit {
            warnings.push(LimitWarning::SpoolAboveFreeSpace {
                budget: spool_budget,
                available,
                shared_device: facts.shares_device_with_data,
            });
        }
    }
    let (per_upload, per_upload_source) = match explicit.per_upload {
        Some(n) => (n, Source::Explicit),
        None => (default_per_upload(spool_budget), Source::Auto),
    };
    let (total_multipart, total_multipart_source) = match explicit.total_multipart {
        Some(n) => (n, Source::Explicit),
        None => (default_total_multipart(spool_budget), Source::Auto),
    };
    // What a multipart upload can hold: the lower of the per-upload limit
    // (0 = no cap) and the total (0 = no part is admitted, which does not
    // limit a PutObject). `None`: no multipart bound.
    // One upload belongs to one principal: it reaches what one principal
    // alone can hold of the total, not the whole total.
    let multipart_reach = crate::multipart::byte_shares(
        total_multipart,
        explicit
            .multipart_principal_share_percent
            .unwrap_or(crate::config::tuning::DEFAULT_MULTIPART_PRINCIPAL_SHARE_PERCENT),
    )
    .lone_reach();
    let multipart_bound = {
        let per = (per_upload != 0).then_some((per_upload, ObjectSizeBound::PerUpload));
        let total =
            (total_multipart != 0).then_some((multipart_reach, ObjectSizeBound::TotalMultipart));
        match (per, total) {
            (Some(p), Some(t)) => Some(if t.0 < p.0 { t } else { p }),
            (p, t) => p.or(t),
        }
    };
    let (max_object_size, max_object_size_source, max_object_size_bound) =
        match explicit.max_object_size {
            BytesOrAuto::Bytes(n) => (n, Source::Explicit, ObjectSizeBound::Explicit),
            BytesOrAuto::Auto => {
                let (mut v, mut bound) = multipart_bound
                    .unwrap_or((default_per_upload(spool_budget), ObjectSizeBound::PerUpload));
                // Nothing larger than the budget can ever be held. A bucket that
                // the proxy encrypts is checked per request (`storage_spool_extra`).
                if v > spool_budget {
                    v = spool_budget;
                    bound = ObjectSizeBound::SpoolBudget;
                }
                if explicit.s3_backend {
                    let (cap, cap_bound) = if explicit.s3_proxy_encrypted {
                        (
                            largest_plaintext_in_one_object(),
                            ObjectSizeBound::S3ObjectMaxEncrypted,
                        )
                    } else {
                        (S3_OBJECT_MAX_BYTES, ObjectSizeBound::S3ObjectMax)
                    };
                    if cap < v {
                        v = cap;
                        bound = cap_bound;
                    }
                }
                (v, Source::Auto, bound)
            }
        };
    for (which, source, value) in [
        (MultipartLimit::PerUpload, per_upload_source, per_upload),
        (
            MultipartLimit::Total,
            total_multipart_source,
            total_multipart,
        ),
    ] {
        if source == Source::Explicit && value > spool_budget {
            warnings.push(LimitWarning::MultipartLimitAboveBudget {
                which,
                value,
                budget: spool_budget,
            });
        }
    }
    if let (Source::Explicit, Some((limit, bound))) = (max_object_size_source, multipart_bound) {
        if max_object_size > limit {
            warnings.push(LimitWarning::ObjectSizeAboveMultipartLimit {
                value: max_object_size,
                limit,
                bound,
            });
        }
    }
    if let (Source::Explicit, true) = (max_object_size_source, explicit.proxy_encrypted) {
        let limit = largest_plaintext_beside_ciphertext(spool_budget);
        if max_object_size > limit {
            warnings.push(LimitWarning::ObjectSizeAboveEncryptedBody {
                value: max_object_size,
                limit,
                budget: spool_budget,
            });
        }
    }
    let (reference_cache, reference_cache_source) = match explicit.reference_cache {
        Some(n) => (n.min(spool_budget), Source::Explicit),
        None => (
            default_reference_cache(spool_budget, max_object_size),
            Source::Auto,
        ),
    };
    let largest = largest_reference(spool_budget, max_object_size);
    if reference_cache != 0 && reference_cache < largest {
        warnings.push(LimitWarning::ReferenceCacheBelowLargestReference {
            cache: reference_cache,
            largest,
        });
    }
    let (mpu_reconstruct_max, mpu_reconstruct_max_source) =
        mpu_reconstruct_max(explicit.mpu_reconstruct, Some(spool_budget));
    let (max_passthrough, max_passthrough_source) =
        max_passthrough(explicit.max_passthrough, max_object_size);
    if explicit.shares_device_now
        && !facts.shares_device_with_data
        && spool_source == Source::Auto
        && matches!(spool_basis, SpoolBasis::Share { .. })
    {
        warnings.push(LimitWarning::ShareChangesAtRestart);
    }
    (
        EffectiveLimits {
            spool_budget,
            spool_source,
            spool_basis,
            per_upload,
            per_upload_source,
            total_multipart,
            total_multipart_source,
            multipart_reach,
            max_object_size,
            max_object_size_source,
            max_object_size_bound,
            delta_ceiling: delta_ceiling(spool_budget),
            delta_ceiling_with_body_copy: delta_ceiling_with_body_copy(spool_budget),
            reference_cache,
            reference_cache_source,
            mpu_reconstruct_max,
            mpu_reconstruct_max_source,
            max_passthrough,
            max_passthrough_source,
        },
        warnings,
    )
}

/// A size for a person: `23 GiB`, `11.5 GiB`, `768 MiB`.
pub fn human_bytes(n: u64) -> String {
    if n >= GIB {
        let g = n as f64 / GIB as f64;
        let s = format!("{g:.1}");
        format!("{} GiB", s.strip_suffix(".0").unwrap_or(&s))
    } else if n >= MIB {
        format!("{} MiB", n / MIB)
    } else {
        format!("{n} bytes")
    }
}

impl LimitWarning {
    /// The warning text. `dir` is the spool directory.
    pub fn message(&self, dir: &Path) -> String {
        let dir = dir.display();
        match *self {
            Self::FreeSpaceUnreliable { reason } => {
                let why = match reason {
                    FloorReason::Tmpfs => format!(
                        "{dir} is on a tmpfs, so its free space is memory and not a disk size"
                    ),
                    FloorReason::Kubernetes => format!(
                        "the proxy runs under Kubernetes, where the free space of {dir} does \
                         not show an emptyDir sizeLimit"
                    ),
                    FloorReason::Unmeasured => {
                        format!("the free space of {dir} could not be measured")
                    }
                };
                format!(
                    "DGP_SPOOL_MAX_BYTES is not set and {why}. The spool budget is the floor of \
                     {}. Set DGP_SPOOL_MAX_BYTES to the space that the directory really has \
                     (a number of bytes, or a percent such as 40%).",
                    human_bytes(SPOOL_FLOOR_BYTES)
                )
            }
            Self::FloorAboveAvailable { available } => format!(
                "The free space of {dir} is {}, below the spool floor of {}. Free disk space \
                 or set DGP_SPOOL_DIR to a larger disk.",
                human_bytes(available),
                human_bytes(SPOOL_FLOOR_BYTES)
            ),
            Self::SpoolAboveFreeSpace {
                budget,
                available,
                shared_device,
            } => {
                let rule = if shared_device {
                    format!(
                        "above the free space ({}): the directory shares its device with \
                         backend data",
                        human_bytes(available)
                    )
                } else {
                    format!(
                        "above {WARN_SHARE_PERCENT}% of the free space ({})",
                        human_bytes(available)
                    )
                };
                format!(
                    "DGP_SPOOL_MAX_BYTES is {} ({budget} bytes), {rule} of {dir} at boot. \
                     Uploads can fill the disk before the budget is full. Lower \
                     DGP_SPOOL_MAX_BYTES, or set it to auto.",
                    human_bytes(budget)
                )
            }
            Self::ObjectSizeAboveMultipartLimit {
                value,
                limit,
                bound,
            } => {
                let (setting, fix) = match bound {
                    ObjectSizeBound::TotalMultipart => (
                        "DGP_MAX_TOTAL_MULTIPART_BYTES, as far as one principal can reach: \
                         the larger of its DGP_MULTIPART_PRINCIPAL_SHARE_PERCENT and the rest",
                        "Raise DGP_MAX_TOTAL_MULTIPART_BYTES (or DGP_SPOOL_MAX_BYTES)",
                    ),
                    _ => (
                        "DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES",
                        "Raise DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES (or DGP_SPOOL_MAX_BYTES)",
                    ),
                };
                format!(
                    "max_object_size is {} ({value} bytes), above the {} ({setting}) that a \
                     multipart upload can hold in the spool directory {dir}. A multipart object \
                     larger than that is refused with EntityTooLarge (final, not a 503) as soon \
                     as its parts add up to the limit. \
                     {fix}, lower max_object_size, or set it to auto.",
                    human_bytes(value),
                    human_bytes(limit),
                )
            }
            Self::ObjectSizeAboveEncryptedBody {
                value,
                limit,
                budget,
            } => format!(
                "max_object_size is {} ({value} bytes), above the {} that fits the spool \
                 budget of {} ({budget} bytes) in {dir} with its ciphertext file, in a bucket \
                 that the proxy encrypts. An object above that size is refused there with \
                 EntityTooLarge. Raise DGP_SPOOL_MAX_BYTES, lower max_object_size, or set it \
                 to auto.",
                human_bytes(value),
                human_bytes(limit),
                human_bytes(budget),
            ),
            Self::MultipartLimitAboveBudget {
                which,
                value,
                budget,
            } => {
                let name = match which {
                    MultipartLimit::PerUpload => "DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES",
                    MultipartLimit::Total => "DGP_MAX_TOTAL_MULTIPART_BYTES",
                };
                format!(
                    "{name} is {} ({value} bytes), above the whole spool budget of {} \
                     ({budget} bytes) in {dir}. An upload of that size can never fit. Lower \
                     {name}, or raise DGP_SPOOL_MAX_BYTES.",
                    human_bytes(value),
                    human_bytes(budget),
                )
            }
            Self::ShareChangesAtRestart => format!(
                "A filesystem backend or the data directory is now on the same device as the \
                 spool directory {dir}. The spool budget stays as measured at boot; the smaller \
                 {AUTO_SHARED_DEVICE_PERCENT}% share for a shared device applies at the next \
                 start. A change of DGP_SPOOL_MAX_BYTES also needs a restart."
            ),
            Self::ReferenceCacheBelowLargestReference { cache, largest } => format!(
                "DGP_REFERENCE_CACHE_MAX_BYTES ({}) is below the largest reference ({}, the \
                 lower of max_object_size and the delta ceiling). A reference above {} is not \
                 kept: a delta GET reads it from the backend again after 60 seconds. \
                 Raise DGP_REFERENCE_CACHE_MAX_BYTES, or remove it for the auto value.",
                human_bytes(cache),
                human_bytes(largest),
                human_bytes(cache),
            ),
        }
    }
}

impl EffectiveLimits {
    /// How the spool budget was found, for a log line and an EntityTooLarge message.
    pub fn spool_note(&self, dir: &Path) -> String {
        match (self.spool_source, self.spool_basis) {
            (_, SpoolBasis::Share { percent, available }) => {
                let kind = if self.spool_source == Source::Auto {
                    "auto"
                } else {
                    "set as a percent"
                };
                format!(
                    "{kind}: {percent}% of {} free on {} at boot",
                    human_bytes(available),
                    dir.display()
                )
            }
            (_, SpoolBasis::Floor(_)) => {
                "auto: the floor, because the free space is not a reliable size here".to_string()
            }
            (_, SpoolBasis::Bytes) => "set explicitly".to_string(),
        }
    }

    /// The reference cache for a person: its size, who decided it and what it holds.
    pub fn reference_cache_note(&self) -> String {
        let who = match self.reference_cache_source {
            Source::Auto => "auto",
            Source::Explicit => "set by DGP_REFERENCE_CACHE_MAX_BYTES",
        };
        if self.reference_cache == 0 {
            return format!(
                "reference cache off ({who}). {}",
                self.reference_cache_detail()
            );
        }
        format!(
            "reference cache {} ({who}). {}",
            human_bytes(self.reference_cache),
            self.reference_cache_detail()
        )
    }

    /// What the reference cache holds, in short sentences: the help of its row in the Space limits card,
    /// which shows the size and who decided it by itself.
    fn reference_cache_detail(&self) -> String {
        if self.reference_cache == 0 {
            return "A delta GET reads its reference from the backend again after the range-spool TTL."
                .to_string();
        }
        let largest = largest_reference(self.spool_budget, self.max_object_size).max(1);
        let default = match self.reference_cache_source {
            Source::Auto => format!(
                "The size is {REFERENCE_CACHE_FILES} files of the largest reference size, at most the delta ceiling. "
            ),
            Source::Explicit => String::new(),
        };
        let fit = match self.reference_cache / largest {
            0 => "less than 1 file".to_string(),
            1 => "about 1 file".to_string(),
            n => format!("about {n} files"),
        };
        format!(
            "{default}The largest reference is {}: the lower of max_object_size and the delta \
             ceiling. The cache holds {fit} of that size. The files stay on disk across restarts. \
             The proxy removes the least recently used file first, and removes files when another \
             request needs the spool space. Only S3 backends use the cache. A bucket that can hold \
             objects that the proxy encrypted does not use it.",
            human_bytes(largest),
        )
    }

    /// The boot log line.
    pub fn boot_line(&self, dir: &Path) -> String {
        let per_upload = if self.per_upload == 0 {
            "no per-upload limit".to_string()
        } else {
            format!("per-upload limit {}", human_bytes(self.per_upload))
        };
        let mos = match self.max_object_size_source {
            Source::Auto => format!(
                "max_object_size auto = {} ({})",
                human_bytes(self.max_object_size),
                self.max_object_size_bound.describe()
            ),
            Source::Explicit => format!("max_object_size {}", human_bytes(self.max_object_size)),
        };
        format!(
            "spool budget {} = {}; {per_upload}; total multipart limit {}; {mos}; delta ceiling \
             {} ({} in a proxy-encrypted bucket or for a multipart upload); an object above \
             its ceiling is stored whole, reason delta-unavailable; {}",
            human_bytes(self.spool_budget),
            self.spool_note(dir),
            human_bytes(self.total_multipart),
            human_bytes(self.delta_ceiling),
            human_bytes(self.delta_ceiling_with_body_copy),
            self.reference_cache_note(),
        )
    }
}

/// The limits as one config snapshot has them, with the inputs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedLimits {
    pub effective: EffectiveLimits,
    pub warnings: Vec<LimitWarning>,
    /// The spool directory.
    pub dir: PathBuf,
    pub facts: DiskFacts,
    /// The variables of [`LIMIT_ENV_VARS`] that were set when the limits
    /// were derived (the source of their value is `env`, not the file).
    pub env_set: Vec<&'static str>,
    /// The text of `DGP_SPOOL_MAX_BYTES` when it did not parse (the spool
    /// then used `auto`).
    pub spool_invalid: Option<String>,
}

/// Pure: the spool setting of a `DGP_SPOOL_MAX_BYTES` text. A text that
/// does not parse is `auto`, and the second value is that text (the caller
/// logs it and `limits` shows it).
pub fn parse_spool_setting(raw: Option<&str>) -> (SpoolSetting, Option<String>) {
    match raw {
        None => (SpoolSetting::Auto, None),
        Some(raw) => match raw.parse() {
            Ok(setting) => (setting, None),
            Err(_) => (SpoolSetting::Auto, Some(raw.to_string())),
        },
    }
}

/// The warning for a `DGP_SPOOL_MAX_BYTES` that did not parse.
pub fn invalid_spool_message(raw: &str) -> String {
    format!(
        "DGP_SPOOL_MAX_BYTES=\"{raw}\" is not a valid value, so the spool budget is auto. Use \
         'auto', a percent such as '40%', or a number of bytes (for example 17179869184)."
    )
}

/// The variables that set a limit.
pub const LIMIT_ENV_VARS: &[&str] = &[
    "DGP_SPOOL_MAX_BYTES",
    "DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES",
    "DGP_MAX_TOTAL_MULTIPART_BYTES",
    "DGP_MAX_OBJECT_SIZE",
    "DGP_REFERENCE_CACHE_MAX_BYTES",
    "DGP_MPU_DELTA_RECONSTRUCT_MAX_BYTES",
    "DGP_MAX_PASSTHROUGH_OBJECT_SIZE",
];

impl ResolvedLimits {
    pub fn warning_messages(&self) -> Vec<String> {
        self.spool_invalid
            .iter()
            .map(|raw| invalid_spool_message(raw))
            .chain(self.warnings.iter().map(|w| w.message(&self.dir)))
            .collect()
    }

    /// The `limits` object of `GET /_/api/admin/config`.
    pub fn report(&self) -> LimitsReport {
        let e = &self.effective;
        let label = |source: Source, var: &str| match source {
            Source::Auto => "auto",
            Source::Explicit if self.env_set.contains(&var) => "env",
            Source::Explicit => "explicit",
        };
        let value = |bytes: u64, source: &'static str, detail: String| LimitValue {
            bytes,
            source,
            detail,
        };
        let set_by = |var: &str, bytes: u64| {
            if bytes == 0 {
                format!("set by {var}: no cap")
            } else {
                format!("set by {var}")
            }
        };
        LimitsReport {
            spool_dir: self.dir.display().to_string(),
            free_bytes: self.facts.free,
            total_bytes: self.facts.total,
            own_spool_bytes: self.facts.own_spool_bytes,
            on_tmpfs: self.facts.is_tmpfs,
            shares_device_with_data: self.facts.shares_device_with_data,
            in_kubernetes: self.facts.in_kubernetes,
            spool_budget: value(
                e.spool_budget,
                if self.spool_invalid.is_some() {
                    // The variable is set but not valid: the value is auto.
                    "invalid-auto"
                } else {
                    label(e.spool_source, "DGP_SPOOL_MAX_BYTES")
                },
                e.spool_note(&self.dir),
            ),
            per_upload: value(
                e.per_upload,
                label(e.per_upload_source, "DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES"),
                match e.per_upload_source {
                    Source::Auto => "auto: half of the spool budget".to_string(),
                    Source::Explicit => set_by("DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES", e.per_upload),
                },
            ),
            total_multipart: value(
                e.total_multipart,
                label(e.total_multipart_source, "DGP_MAX_TOTAL_MULTIPART_BYTES"),
                format!(
                    "{}; one principal alone can hold {} of it (DGP_MULTIPART_PRINCIPAL_SHARE_PERCENT)",
                    match e.total_multipart_source {
                        Source::Auto => "auto: half of the spool budget".to_string(),
                        Source::Explicit =>
                            set_by("DGP_MAX_TOTAL_MULTIPART_BYTES", e.total_multipart),
                    },
                    human_bytes(e.multipart_reach)
                ),
            ),
            max_object_size: value(
                e.max_object_size,
                label(e.max_object_size_source, "DGP_MAX_OBJECT_SIZE"),
                e.max_object_size_bound.describe().to_string(),
            ),
            delta_ceiling: value(
                e.delta_ceiling,
                "auto",
                format!(
                    "The spool budget divided by {DELTA_FILES_PLAIN}. The delta encode holds the \
                     body, the reference and the delta output at once. The proxy stores an object \
                     above this size whole, with the reason delta-unavailable."
                ),
            ),
            delta_ceiling_encrypted: value(
                e.delta_ceiling_with_body_copy,
                "auto",
                format!(
                    "The spool budget divided by {DELTA_FILES_WITH_BODY_COPY}. A proxy-encrypted \
                     bucket also holds the ciphertext file."
                ),
            ),
            delta_ceiling_multipart: value(
                e.delta_ceiling_with_body_copy,
                "auto",
                format!(
                    "The spool budget divided by {DELTA_FILES_WITH_BODY_COPY}. A multipart \
                     upload also holds its relay parts beside the joined file."
                ),
            ),
            reference_cache: value(
                e.reference_cache,
                label(e.reference_cache_source, "DGP_REFERENCE_CACHE_MAX_BYTES"),
                e.reference_cache_detail(),
            ),
            mpu_reconstruct_max: value(
                e.mpu_reconstruct_max,
                label(
                    e.mpu_reconstruct_max_source,
                    "DGP_MPU_DELTA_RECONSTRUCT_MAX_BYTES",
                ),
                match e.mpu_reconstruct_max_source {
                    Source::Explicit => {
                        set_by("DGP_MPU_DELTA_RECONSTRUCT_MAX_BYTES", e.mpu_reconstruct_max)
                    }
                    _ => format!(
                        "auto: the multipart delta ceiling, at most {}",
                        human_bytes(MPU_RECONSTRUCT_AUTO_CAP)
                    ),
                },
            ),
            max_passthrough: value(
                e.max_passthrough,
                label(e.max_passthrough_source, "DGP_MAX_PASSTHROUGH_OBJECT_SIZE"),
                match e.max_passthrough_source {
                    Source::Explicit => {
                        set_by("DGP_MAX_PASSTHROUGH_OBJECT_SIZE", e.max_passthrough)
                    }
                    _ => format!(
                        "auto: the higher of {} and max_object_size",
                        human_bytes(MIN_AUTO_MAX_PASSTHROUGH)
                    ),
                },
            ),
            warnings: self.warning_messages(),
        }
    }
}

/// One effective limit and where it comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LimitValue {
    /// 0 = no cap (per-upload limit only).
    pub bytes: u64,
    /// `auto`, `explicit` (the YAML file) or `env` (a `DGP_*` variable).
    pub source: &'static str,
    /// The inputs, in words.
    pub detail: String,
}

/// The effective limits and their inputs, as the admin API shows them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LimitsReport {
    pub spool_dir: String,
    pub free_bytes: u64,
    pub total_bytes: u64,
    pub own_spool_bytes: u64,
    pub on_tmpfs: bool,
    pub shares_device_with_data: bool,
    pub in_kubernetes: bool,
    pub spool_budget: LimitValue,
    pub per_upload: LimitValue,
    pub total_multipart: LimitValue,
    pub max_object_size: LimitValue,
    /// The largest object that can be stored as a delta ([`delta_ceiling`]).
    pub delta_ceiling: LimitValue,
    /// The same in a proxy-encrypted bucket ([`delta_ceiling_with_body_copy`]).
    pub delta_ceiling_encrypted: LimitValue,
    /// The same for the delta of a multipart upload.
    pub delta_ceiling_multipart: LimitValue,
    /// Spool space of the reference files kept across requests and restarts.
    pub reference_cache: LimitValue,
    /// The largest multipart upload for which Complete tries a delta.
    pub mpu_reconstruct_max: LimitValue,
    /// The largest object of a streaming passthrough copy.
    pub max_passthrough: LimitValue,
    pub warnings: Vec<String>,
}

/// The I/O half: measure the disk of `dir`. `data_roots` are the filesystem
/// backend roots and the data directory. A measure that fails gives
/// `total: 0` (unmeasured). A debug build with `DGP_TEST_DISK_FREE_BYTES`
/// fakes the whole result (free space as given, no tmpfs, no Kubernetes, no
/// shared device) so a test sees one answer on every host.
pub fn measure_disk_facts(dir: &Path, data_roots: &[PathBuf], env: EnvLookup) -> DiskFacts {
    let own_spool_bytes = own_spool_bytes(dir);
    if let Some(free) = super::test_seams::test_seams().disk_free_bytes {
        return DiskFacts {
            free,
            total: free.max(1).saturating_mul(2),
            own_spool_bytes,
            is_tmpfs: false,
            shares_device_with_data: false,
            in_kubernetes: false,
        };
    }
    let in_kubernetes = env("KUBERNETES_SERVICE_HOST").is_some_and(|v| !v.is_empty());
    #[cfg(unix)]
    {
        let (free, total, is_tmpfs) = unix::statvfs_facts(dir).unwrap_or((0, 0, false));
        DiskFacts {
            free,
            total,
            own_spool_bytes,
            is_tmpfs,
            shares_device_with_data: unix::shares_device(dir, data_roots),
            in_kubernetes,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = data_roots;
        DiskFacts {
            free: 0,
            total: 0,
            own_spool_bytes,
            is_tmpfs: false,
            shares_device_with_data: false,
            in_kubernetes,
        }
    }
}

/// What the disk monitor needs of one path: the free and total bytes of
/// its filesystem and the device id (to count a device once). `None`: the
/// measure failed (or this is not a Unix host). The same `statvfs` call as
/// the boot measure ([`measure_disk_facts`]).
pub fn measure_path(path: &Path) -> Option<(u64, u64, u64)> {
    #[cfg(unix)]
    {
        unix::path_facts(path)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

/// Does `dir` lie on the same device as any of `roots` (a root that does
/// not exist yet counts by its nearest existing parent)?
pub fn shares_device(dir: &Path, roots: &[PathBuf]) -> bool {
    // The disk seam fakes the whole disk, the shared device included.
    if super::test_seams::test_seams().disk_free_bytes.is_some() {
        return false;
    }
    #[cfg(unix)]
    {
        unix::shares_device(dir, roots)
    }
    #[cfg(not(unix))]
    {
        let _ = (dir, roots);
        false
    }
}

/// The directory of the kept reference files, inside the spool directory.
pub const REFERENCE_CACHE_DIR: &str = "references";

/// Bytes of the files that the spool directory holds now: its own files and
/// the kept reference files ([`REFERENCE_CACHE_DIR`]). A kept file has two
/// names (hard links) while its process lives, and after a crash both stay
/// for a time: each file counts once.
fn own_spool_bytes(dir: &Path) -> u64 {
    let mut seen = std::collections::HashSet::new();
    let mut total = 0u64;
    for dir in [dir.to_path_buf(), dir.join(REFERENCE_CACHE_DIR)] {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for meta in entries.flatten().filter_map(|e| e.metadata().ok()) {
            if meta.is_file() && seen.insert(file_identity(&meta, seen.len())) {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

/// What tells two names of one file apart from two files: device and inode
/// (elsewhere every name is its own file, numbered by `nth`).
fn file_identity(meta: &std::fs::Metadata, nth: usize) -> (u64, u64) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let _ = nth;
        (meta.dev(), meta.ino())
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        (0, nth as u64)
    }
}

#[cfg(unix)]
mod unix {
    use std::os::unix::ffi::OsStrExt as _;
    use std::os::unix::fs::MetadataExt as _;
    use std::path::{Path, PathBuf};

    /// `TMPFS_MAGIC` of `statfs(2)`.
    const TMPFS_MAGIC: i64 = 0x0102_1994;

    /// (free, total, is tmpfs) of the filesystem that holds `dir`.
    pub(super) fn statvfs_facts(dir: &Path) -> Option<(u64, u64, bool)> {
        let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
        // SAFETY: `path` is a valid NUL-terminated path and `vfs` a writable
        // out-parameter.
        let mut vfs: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(path.as_ptr(), &mut vfs) } != 0 {
            return None;
        }
        // The field widths differ by platform (u32 on some).
        #[allow(clippy::useless_conversion)]
        let (frsize, avail, blocks) = (
            u64::from(vfs.f_frsize).max(1),
            u64::from(vfs.f_bavail),
            u64::from(vfs.f_blocks),
        );
        let free = avail.saturating_mul(frsize);
        let total = blocks.saturating_mul(frsize);
        Some((free, total, is_tmpfs(&path)))
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn is_tmpfs(path: &std::ffi::CStr) -> bool {
        // SAFETY: as above.
        let mut fs: libc::statfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statfs(path.as_ptr(), &mut fs) } != 0 {
            return false;
        }
        #[allow(clippy::unnecessary_cast)]
        {
            is_tmpfs_type(fs.f_type as i64)
        }
    }

    /// Pure: is this the `f_type` of a tmpfs?
    pub(super) fn is_tmpfs_type(f_type: i64) -> bool {
        f_type == TMPFS_MAGIC
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    fn is_tmpfs(_path: &std::ffi::CStr) -> bool {
        false
    }

    /// The device of `path`, or of its nearest existing parent.
    fn device_of(path: &Path) -> Option<u64> {
        let mut p: PathBuf = path.to_path_buf();
        loop {
            if let Ok(m) = std::fs::metadata(&p) {
                return Some(m.dev());
            }
            if !p.pop() {
                return None;
            }
        }
    }

    /// (free, total, device) of the filesystem that holds `path`, or of its
    /// nearest existing parent.
    pub(super) fn path_facts(path: &Path) -> Option<(u64, u64, u64)> {
        let mut p: PathBuf = path.to_path_buf();
        while !p.exists() {
            if !p.pop() {
                return None;
            }
        }
        let (free, total, _) = statvfs_facts(&p)?;
        Some((free, total, device_of(&p)?))
    }

    pub(super) fn shares_device(dir: &Path, roots: &[PathBuf]) -> bool {
        let Some(dev) = device_of(dir) else {
            return false;
        };
        roots.iter().any(|r| device_of(r) == Some(dev))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// What one principal reaches of a multipart total with the default share.
    fn reach(total: u64) -> u64 {
        total / 4 * 3
    }

    /// An auto `max_object_size` with the defaults: what one principal
    /// reaches of the default multipart total (37.5 % of the budget).
    fn reserve(budget: u64) -> u64 {
        reach(default_total_multipart(budget))
    }

    fn facts(free: u64) -> DiskFacts {
        DiskFacts {
            free,
            total: free.saturating_mul(2).max(1),
            own_spool_bytes: 0,
            is_tmpfs: false,
            shares_device_with_data: false,
            in_kubernetes: false,
        }
    }

    fn auto() -> ExplicitLimits {
        ExplicitLimits::default()
    }

    /// The reference cache descends from the spool budget and
    /// `max_object_size`: 16 references of the largest size, at most the
    /// delta ceiling, so one reference of the largest size always fits.
    #[test]
    fn the_reference_cache_descends_from_the_object_size_and_the_budget() {
        // Auto everything: 60 GiB free, budget 30 GiB, delta ceiling 10 GiB.
        let (l, w) = derive_limits(facts(60 * GIB), auto());
        assert_eq!(l.delta_ceiling, 10 * GIB);
        assert_eq!(l.reference_cache, 10 * GIB);
        assert_eq!(l.reference_cache_source, Source::Auto);
        assert!(w.is_empty(), "{w:?}");
        // The prod shape: max_object_size 512 MiB gives 16 files of 512 MiB.
        let ex = ExplicitLimits {
            max_object_size: BytesOrAuto::Bytes(512 * MIB),
            ..auto()
        };
        let (l, w) = derive_limits(facts(60 * GIB), ex);
        assert_eq!(l.reference_cache, 8 * GIB);
        assert!(w.is_empty(), "{w:?}");
        let note = l.reference_cache_note();
        assert!(note.contains("reference cache 8 GiB"), "{note}");
        assert!(
            note.contains("512 MiB") && note.contains("about 16 files"),
            "{note}"
        );
        assert!(l.boot_line(Path::new("/spool")).contains(&note));
        // Short sentences: the System page shows these texts as the help of a row.
        let rep = ResolvedLimits {
            effective: l,
            warnings: vec![],
            dir: "/spool".into(),
            facts: facts(60 * GIB),
            env_set: vec![],
            spool_invalid: None,
        }
        .report();
        for detail in [
            &note,
            &rep.reference_cache.detail,
            &rep.delta_ceiling.detail,
            &rep.delta_ceiling_encrypted.detail,
            &rep.delta_ceiling_multipart.detail,
        ] {
            for sentence in detail.split(". ") {
                let words = sentence.split_whitespace().count();
                assert!(words <= 20, "{words} words: {sentence}");
            }
        }
        // One file, in words.
        let (one, _) = derive_limits(facts(60 * GIB), auto());
        let one = one.reference_cache_note();
        assert!(one.contains("about 1 file of"), "{one}");
        // The row shows the size and who decided it; its help does not say them again.
        assert!(
            !rep.reference_cache.detail.contains("GiB reference"),
            "{}",
            rep.reference_cache.detail
        );
        assert!(
            !rep.reference_cache.detail.starts_with("reference cache"),
            "{}",
            rep.reference_cache.detail
        );
        // Explicit wins, is cut at the budget, and 0 turns the cache off.
        for (set, want) in [(3 * GIB, 3 * GIB), (99 * GIB, 30 * GIB), (0, 0)] {
            let ex = ExplicitLimits {
                reference_cache: Some(set),
                max_object_size: BytesOrAuto::Bytes(512 * MIB),
                ..auto()
            };
            let (l, w) = derive_limits(facts(60 * GIB), ex);
            assert_eq!(l.reference_cache, want);
            assert_eq!(l.reference_cache_source, Source::Explicit);
            assert!(w.is_empty(), "{w:?}");
        }
        let (off, _) = derive_limits(
            facts(60 * GIB),
            ExplicitLimits {
                reference_cache: Some(0),
                ..auto()
            },
        );
        assert!(off.reference_cache_note().contains("reference cache off"));
        // Below the largest reference: a warning that names both sizes.
        let ex = ExplicitLimits {
            reference_cache: Some(100 * MIB),
            max_object_size: BytesOrAuto::Bytes(512 * MIB),
            ..auto()
        };
        let (_, w) = derive_limits(facts(60 * GIB), ex);
        assert_eq!(
            w,
            vec![LimitWarning::ReferenceCacheBelowLargestReference {
                cache: 100 * MIB,
                largest: 512 * MIB
            }]
        );
        let text = w[0].message(Path::new("/spool"));
        assert!(
            text.contains("100 MiB") && text.contains("512 MiB"),
            "{text}"
        );
    }

    proptest::proptest! {
        /// The auto cache is inside the budget and holds the largest reference.
        #[test]
        fn the_auto_reference_cache_holds_the_largest_reference(
            budget in 0u64..(1u64 << 50),
            max_object_size in 0u64..(1u64 << 50),
        ) {
            let cache = default_reference_cache(budget, max_object_size);
            proptest::prop_assert!(cache <= delta_ceiling(budget));
            proptest::prop_assert!(cache >= largest_reference(budget, max_object_size));
        }
    }

    #[test]
    fn settings_parse() {
        assert_eq!("auto".parse(), Ok(SpoolSetting::Auto));
        assert_eq!(" AUTO ".parse(), Ok(SpoolSetting::Auto));
        assert_eq!("40%".parse(), Ok(SpoolSetting::Percent(40)));
        assert_eq!("100%".parse(), Ok(SpoolSetting::Percent(100)));
        assert_eq!("1024".parse(), Ok(SpoolSetting::Bytes(1024)));
        for bad in ["0%", "101%", "-1", "12 GiB", "", "%"] {
            assert!(bad.parse::<SpoolSetting>().is_err(), "{bad}");
        }
        assert_eq!("auto".parse(), Ok(BytesOrAuto::Auto));
        assert_eq!("7".parse(), Ok(BytesOrAuto::Bytes(7)));
        assert!("40%".parse::<BytesOrAuto>().is_err());
    }

    #[test]
    fn bytes_or_auto_round_trips_through_yaml() {
        for v in [BytesOrAuto::Auto, BytesOrAuto::Bytes(104_857_600)] {
            let y = serde_yaml::to_string(&v).unwrap();
            assert_eq!(serde_yaml::from_str::<BytesOrAuto>(&y).unwrap(), v, "{y}");
        }
        assert_eq!(
            serde_yaml::from_str::<BytesOrAuto>("auto").unwrap(),
            BytesOrAuto::Auto
        );
        assert!(serde_yaml::from_str::<BytesOrAuto>("big").is_err());
        assert!(serde_yaml::from_str::<BytesOrAuto>("-5").is_err());
    }

    /// Every rule of the derivation, one row each.
    #[test]
    fn the_rules_table() {
        // Worked example of the docs: 60 GiB free.
        let (l, w) = derive_limits(facts(60 * GIB), auto());
        assert_eq!(l.spool_budget, 30 * GIB);
        assert_eq!(l.per_upload, 15 * GIB);
        assert_eq!(l.total_multipart, 15 * GIB);
        assert_eq!(l.max_object_size, reserve(30 * GIB));
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(l.spool_source, Source::Auto);

        // Own spool files count as free.
        let mut f = facts(40 * GIB);
        f.own_spool_bytes = 20 * GIB;
        assert_eq!(derive_limits(f, auto()).0.spool_budget, 30 * GIB);

        // 25% on a device shared with backend data.
        let mut f = facts(60 * GIB);
        f.shares_device_with_data = true;
        assert_eq!(derive_limits(f, auto()).0.spool_budget, 15 * GIB);

        // Whole MiB, rounded down.
        let (l, _) = derive_limits(facts(10 * GIB + 3 * MIB + 5), auto());
        assert_eq!(l.spool_budget % MIB, 0);
        assert_eq!(l.spool_budget, 5 * GIB + MIB);

        // The floor, with a warning when the disk is smaller than it.
        let (l, w) = derive_limits(facts(GIB / 2), auto());
        assert_eq!(l.spool_budget, GIB);
        assert_eq!(
            w,
            vec![LimitWarning::FloorAboveAvailable { available: GIB / 2 }]
        );
        let (l, w) = derive_limits(facts(1500 * MIB), auto());
        assert_eq!(l.spool_budget, GIB);
        assert!(w.is_empty());

        // A tmpfs, Kubernetes, or a failed measure: floor and one warning.
        for (tmpfs, k8s, measured, reason) in [
            (true, false, true, FloorReason::Tmpfs),
            (false, true, true, FloorReason::Kubernetes),
            (false, false, false, FloorReason::Unmeasured),
        ] {
            let mut f = facts(500 * GIB);
            f.is_tmpfs = tmpfs;
            f.in_kubernetes = k8s;
            if !measured {
                f.total = 0;
            }
            let (l, w) = derive_limits(f, auto());
            assert_eq!(l.spool_budget, GIB, "{reason:?}");
            assert_eq!(w, vec![LimitWarning::FreeSpaceUnreliable { reason }]);
            assert_eq!(l.spool_basis, SpoolBasis::Floor(reason));
        }

        // A percent is that share of the free space (own files included).
        let mut ex = auto();
        ex.spool = SpoolSetting::Percent(40);
        let (l, w) = derive_limits(facts(100 * GIB), ex);
        assert_eq!(l.spool_budget, 40 * GIB);
        assert_eq!(l.spool_source, Source::Explicit);
        assert!(w.is_empty());
        // A percent also works on a tmpfs: the operator chose it.
        let mut f = facts(100 * GIB);
        f.is_tmpfs = true;
        assert_eq!(derive_limits(f, ex).0.spool_budget, 40 * GIB);

        // Explicit bytes win, even below the floor.
        ex.spool = SpoolSetting::Bytes(512 * MIB);
        let (l, _) = derive_limits(facts(100 * GIB), ex);
        assert_eq!(l.spool_budget, 512 * MIB);
        assert_eq!(l.per_upload, 256 * MIB);
        assert_eq!(l.max_object_size, reserve(512 * MIB));

        // Explicit per-upload, total and max_object_size win.
        let ex = ExplicitLimits {
            spool: SpoolSetting::Bytes(10 * GIB),
            per_upload: Some(3 * GIB),
            total_multipart: Some(4 * GIB),
            max_object_size: BytesOrAuto::Bytes(2 * GIB),
            ..auto()
        };
        let (l, w) = derive_limits(facts(100 * GIB), ex);
        assert_eq!(
            (l.per_upload, l.total_multipart, l.max_object_size),
            (3 * GIB, 4 * GIB, 2 * GIB)
        );
        assert_eq!(l.per_upload_source, Source::Explicit);
        assert_eq!(l.max_object_size_source, Source::Explicit);
        assert!(w.is_empty(), "{w:?}");

        // No per-upload cap: auto max_object_size falls back to half.
        let ex = ExplicitLimits {
            per_upload: Some(0),
            ..auto()
        };
        let (l, _) = derive_limits(facts(60 * GIB), ex);
        assert_eq!(l.per_upload, 0);
        assert_eq!(l.max_object_size, reserve(30 * GIB));
    }

    #[test]
    fn warnings_table() {
        let dir = Path::new("/var/spool/dgp");
        // An explicit budget above 90% of the free space.
        let ex = |n| ExplicitLimits {
            spool: SpoolSetting::Bytes(n),
            ..auto()
        };
        let (_, w) = derive_limits(facts(100 * GIB), ex(91 * GIB));
        assert!(matches!(
            w[..],
            [LimitWarning::SpoolAboveFreeSpace {
                shared_device: false,
                ..
            }]
        ));
        let (_, w) = derive_limits(facts(100 * GIB), ex(90 * GIB));
        assert!(w.is_empty(), "90% exactly is fine: {w:?}");
        // Shared device: above the free space itself.
        let mut f = facts(100 * GIB);
        f.shares_device_with_data = true;
        assert!(derive_limits(f, ex(100 * GIB)).1.is_empty());
        assert!(matches!(
            derive_limits(f, ex(101 * GIB)).1[..],
            [LimitWarning::SpoolAboveFreeSpace {
                shared_device: true,
                ..
            }]
        ));
        // The message names the directory, the numbers and the setting.
        let m = derive_limits(facts(100 * GIB), ex(95 * GIB)).1[0].message(dir);
        for needle in ["/var/spool/dgp", "DGP_SPOOL_MAX_BYTES", "95 GiB", "100 GiB"] {
            assert!(m.contains(needle), "{needle} in {m}");
        }
        // An unmeasured disk has no free-space rule.
        let mut f = facts(100 * GIB);
        f.total = 0;
        assert!(derive_limits(f, ex(500 * GIB)).1.is_empty());

        // An explicit max_object_size above the multipart limit. The total
        // is derived (5 GiB), the per-upload limit explicit (6 GiB): the
        // lower one is named.
        let ex = ExplicitLimits {
            spool: SpoolSetting::Bytes(10 * GIB),
            per_upload: Some(6 * GIB),
            max_object_size: BytesOrAuto::Bytes(8 * GIB),
            ..auto()
        };
        let w = derive_limits(facts(100 * GIB), ex).1;
        assert_eq!(w.len(), 1, "{w:?}");
        let m = w[0].message(dir);
        assert!(
            m.contains("DGP_MAX_TOTAL_MULTIPART_BYTES") && m.contains("3.8 GiB"),
            "{m}"
        );
        // Explicit against explicit: the per-upload limit is the lower one.
        let ex = ExplicitLimits {
            spool: SpoolSetting::Bytes(100 * GIB),
            per_upload: Some(6 * GIB),
            total_multipart: Some(9 * GIB),
            max_object_size: BytesOrAuto::Bytes(8 * GIB),
            ..auto()
        };
        let w = derive_limits(facts(500 * GIB), ex).1;
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0]
            .message(dir)
            .contains("DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES"));
        // Exactly the limit is fine, and a zero (no cap) is no limit.
        let ex = ExplicitLimits {
            spool: SpoolSetting::Bytes(10 * GIB),
            max_object_size: BytesOrAuto::Bytes(reach(5 * GIB)),
            ..auto()
        };
        assert!(derive_limits(facts(100 * GIB), ex).1.is_empty());
        // One byte more than one principal reaches of the 5 GiB total warns.
        let over = ExplicitLimits {
            max_object_size: BytesOrAuto::Bytes(reach(5 * GIB) + 1),
            ..ex
        };
        assert_eq!(derive_limits(facts(100 * GIB), over).1.len(), 1);
        let ex = ExplicitLimits {
            spool: SpoolSetting::Bytes(10 * GIB),
            per_upload: Some(0),
            total_multipart: Some(0),
            max_object_size: BytesOrAuto::Bytes(50 * GIB),
            ..auto()
        };
        assert!(derive_limits(facts(100 * GIB), ex).1.is_empty());

        // A filesystem backend that came onto the spool's device after the
        // boot: a warning, and the budget does not move.
        let ex = ExplicitLimits {
            shares_device_now: true,
            ..auto()
        };
        let (l, w) = derive_limits(facts(60 * GIB), ex);
        assert_eq!(l.spool_budget, 30 * GIB);
        assert_eq!(w, vec![LimitWarning::ShareChangesAtRestart]);
        let m = w[0].message(dir);
        assert!(
            m.contains("next start") && m.contains("/var/spool/dgp"),
            "{m}"
        );
        // Not when the boot already saw the shared device, or when the
        // budget is not auto.
        let mut shared = facts(60 * GIB);
        shared.shares_device_with_data = true;
        assert!(derive_limits(shared, ex).1.is_empty());
        let fixed = ExplicitLimits {
            spool: SpoolSetting::Bytes(10 * GIB),
            ..ex
        };
        assert!(derive_limits(facts(60 * GIB), fixed).1.is_empty());
    }

    /// An auto `max_object_size` is the lowest bound: with an S3 backend it
    /// is at most 5 TiB (the largest S3 object; an object above 5 GiB is a
    /// backend multipart upload), explicit multipart limits count, and a
    /// filesystem-only deployment has no S3 cap.
    #[test]
    fn auto_max_object_size_is_the_lowest_bound() {
        let s3 = ExplicitLimits {
            s3_backend: true,
            ..auto()
        };
        // 5 GiB is no cap: the spool decides.
        let (l, _) = derive_limits(facts(60 * GIB), s3);
        assert_eq!(l.max_object_size, reserve(30 * GIB));
        assert_eq!(l.max_object_size_bound, ObjectSizeBound::TotalMultipart);
        // A spool above S3's object maximum is capped at it.
        let (l, _) = derive_limits(facts(40 * S3_OBJECT_MAX_BYTES), s3);
        assert_eq!(l.max_object_size, S3_OBJECT_MAX_BYTES);
        assert_eq!(l.max_object_size_bound, ObjectSizeBound::S3ObjectMax);
        let (l, _) = derive_limits(facts(40 * S3_OBJECT_MAX_BYTES), auto());
        assert_eq!(l.max_object_size, reserve(20 * S3_OBJECT_MAX_BYTES));
        let (l, _) = derive_limits(facts(60 * GIB), auto());
        assert_eq!(l.max_object_size, reserve(30 * GIB));
        assert_eq!(l.max_object_size_bound, ObjectSizeBound::TotalMultipart);
        // Below 5 GiB the budget decides, S3 or not.
        let (l, _) = derive_limits(facts(4 * GIB), s3);
        assert_eq!(l.max_object_size, reserve(2 * GIB));
        // An explicit total below the per-upload limit.
        let ex = ExplicitLimits {
            total_multipart: Some(2 * GIB),
            ..auto()
        };
        let (l, _) = derive_limits(facts(60 * GIB), ex);
        assert_eq!(l.max_object_size, reach(2 * GIB));
        assert_eq!(l.max_object_size_bound, ObjectSizeBound::TotalMultipart);
        // An explicit per-upload limit below the total.
        let ex = ExplicitLimits {
            per_upload: Some(GIB),
            ..auto()
        };
        let (l, _) = derive_limits(facts(60 * GIB), ex);
        assert_eq!(l.max_object_size, GIB);
        // A total of 0 admits no multipart part; it does not limit a PUT.
        let ex = ExplicitLimits {
            total_multipart: Some(0),
            ..auto()
        };
        assert_eq!(
            derive_limits(facts(60 * GIB), ex).0.max_object_size,
            default_per_upload(30 * GIB)
        );
        // The delta ceiling is a third of the budget.
        assert_eq!(
            derive_limits(facts(60 * GIB), auto()).0.delta_ceiling,
            10 * GIB
        );
    }

    /// An explicit per-upload limit or multipart total above the whole
    /// budget warns, and an auto `max_object_size` never exceeds the budget.
    #[test]
    fn a_multipart_limit_above_the_budget_warns_and_clamps_the_auto_object_size() {
        let dir = Path::new("/var/spool/dgp");
        let ex = ExplicitLimits {
            spool: SpoolSetting::Bytes(10 * GIB),
            per_upload: Some(40 * GIB),
            total_multipart: Some(50 * GIB),
            ..auto()
        };
        let (l, w) = derive_limits(facts(500 * GIB), ex);
        assert_eq!(l.max_object_size, 10 * GIB);
        assert_eq!(l.max_object_size_bound, ObjectSizeBound::SpoolBudget);
        assert_eq!(w.len(), 2, "{w:?}");
        let text: Vec<_> = w.iter().map(|w| w.message(dir)).collect();
        assert!(text[0].contains("DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES") && text[0].contains("40 GiB"));
        assert!(text[1].contains("DGP_MAX_TOTAL_MULTIPART_BYTES") && text[1].contains("50 GiB"));
        // At the budget it is fine; zero (no cap) is no limit.
        let ex = ExplicitLimits {
            spool: SpoolSetting::Bytes(10 * GIB),
            per_upload: Some(10 * GIB),
            total_multipart: Some(0),
            ..auto()
        };
        assert!(derive_limits(facts(500 * GIB), ex).1.is_empty());
        // A derived value never warns.
        assert!(derive_limits(facts(60 * GIB), auto()).1.is_empty());
    }

    /// A proxy-encrypted bucket holds the body AND its ciphertext file in the
    /// spool. An auto `max_object_size` stays as for every bucket (the
    /// per-bucket check refuses the PUT); an explicit one above it warns.
    #[test]
    fn an_encrypted_bucket_warns_for_an_explicit_object_size_only() {
        use crate::storage::encrypting::v2::stored_len;
        let budget = 30 * GIB;
        let n = largest_plaintext_beside_ciphertext(budget);
        assert!(n + stored_len(n).unwrap() <= budget);
        assert!(n + 1 + stored_len(n + 1).unwrap() > budget);
        let ex = ExplicitLimits {
            spool: SpoolSetting::Bytes(budget),
            per_upload: Some(0),
            total_multipart: Some(budget),
            ..auto()
        };
        let (plain, _) = derive_limits(facts(500 * GIB), ex);
        assert_eq!(plain.max_object_size, reach(budget));
        let encrypted = ExplicitLimits {
            proxy_encrypted: true,
            ..ex
        };
        let (l, w) = derive_limits(facts(500 * GIB), encrypted);
        assert_eq!(l.max_object_size, plain.max_object_size);
        assert_eq!(l.max_object_size_bound, plain.max_object_size_bound);
        assert!(w.is_empty(), "{w:?}");
        let explicit = ExplicitLimits {
            max_object_size: BytesOrAuto::Bytes(20 * GIB),
            ..encrypted
        };
        let (l, w) = derive_limits(facts(500 * GIB), explicit);
        assert_eq!(l.max_object_size, 20 * GIB);
        assert!(
            w.contains(&LimitWarning::ObjectSizeAboveEncryptedBody {
                value: 20 * GIB,
                limit: n,
                budget
            }),
            "{w:?}"
        );
        assert!(w
            .iter()
            .any(|w| w.message(Path::new("/s")).contains("DGP_SPOOL_MAX_BYTES")));
        let plain = ExplicitLimits {
            max_object_size: BytesOrAuto::Bytes(20 * GIB),
            ..ex
        };
        let (_, w) = derive_limits(facts(500 * GIB), plain);
        assert!(!w
            .iter()
            .any(|w| matches!(w, LimitWarning::ObjectSizeAboveEncryptedBody { .. })));
    }

    proptest::proptest! {
        /// An auto `max_object_size` never promises more than one principal
        /// can hold: not above the per-upload limit, what one principal
        /// reaches of the multipart total, or the budget.
        #[test]
        fn auto_object_size_never_exceeds_what_one_principal_can_hold(
            budget_mib in 1u64..(1u64 << 24),
            per_upload in proptest::option::of(0u64..(1u64 << 46)),
            total in proptest::option::of(0u64..(1u64 << 46)),
            percent in 1u8..=100,
            encrypted in proptest::bool::ANY,
        ) {
            let ex = ExplicitLimits {
                spool: SpoolSetting::Bytes(budget_mib * MIB),
                per_upload,
                total_multipart: total,
                multipart_principal_share_percent: Some(percent),
                proxy_encrypted: encrypted,
                ..auto()
            };
            let (l, _) = derive_limits(facts(1u64 << 50), ex);
            let m = l.max_object_size;
            proptest::prop_assert!(m <= l.spool_budget);
            if l.per_upload != 0 {
                proptest::prop_assert!(m <= l.per_upload);
            }
            if l.total_multipart != 0 {
                proptest::prop_assert!(m <= l.multipart_reach);
            }
        }
    }

    /// With a proxy-encrypted bucket on an S3 backend, the ciphertext of an
    /// object (header + 16 bytes per 64 KiB frame) must fit in 5 TiB.
    #[test]
    fn auto_object_size_leaves_room_for_the_ciphertext_on_s3() {
        use crate::storage::encrypting::v2::stored_len;
        let max = largest_plaintext_in_one_object();
        assert!(max < S3_OBJECT_MAX_BYTES);
        assert!(stored_len(max).unwrap() <= S3_OBJECT_MAX_BYTES);
        assert!(stored_len(max + 1).unwrap() > S3_OBJECT_MAX_BYTES);
        let ex = ExplicitLimits {
            s3_backend: true,
            s3_proxy_encrypted: true,
            ..auto()
        };
        let (l, _) = derive_limits(facts(40 * S3_OBJECT_MAX_BYTES), ex);
        assert_eq!(l.max_object_size, max);
        assert_eq!(
            l.max_object_size_bound,
            ObjectSizeBound::S3ObjectMaxEncrypted
        );
        // A spool below it decides, as for a plain bucket.
        let (l, _) = derive_limits(facts(60 * GIB), ex);
        assert_eq!(l.max_object_size, reserve(30 * GIB));
        // Without S3, or without encryption, the plain bound applies.
        let ex = ExplicitLimits {
            s3_proxy_encrypted: true,
            ..auto()
        };
        assert_eq!(
            derive_limits(facts(60 * GIB), ex).0.max_object_size,
            reserve(30 * GIB)
        );
        let ex = ExplicitLimits {
            s3_backend: true,
            ..auto()
        };
        assert_eq!(
            derive_limits(facts(60 * GIB), ex).0.max_object_size,
            reserve(30 * GIB)
        );
        // An explicit value is unchanged.
        let ex = ExplicitLimits {
            s3_backend: true,
            s3_proxy_encrypted: true,
            max_object_size: BytesOrAuto::Bytes(5 * GIB),
            ..auto()
        };
        assert_eq!(
            derive_limits(facts(60 * GIB), ex).0.max_object_size,
            5 * GIB
        );
    }

    /// The multipart delta limit: explicit wins (0 = never), auto is the
    /// multipart delta ceiling capped at 4 GiB, never 0, and 64 MiB when no
    /// budget is measured.
    #[test]
    fn the_multipart_delta_limit_follows_the_budget_and_the_cap() {
        let cases = [
            // (explicit, budget, value, source)
            (Some(7), Some(80 * GIB), 7, Source::Explicit),
            (Some(0), Some(80 * GIB), 0, Source::Explicit),
            (Some(7), None, 7, Source::Explicit),
            (None, Some(8 * GIB), 2 * GIB, Source::Auto),
            (None, Some(16 * GIB), 4 * GIB, Source::Auto),
            (None, Some(400 * GIB), 4 * GIB, Source::Auto),
            (None, Some(0), 1, Source::Auto),
            (None, None, 64 * MIB, Source::Auto),
        ];
        for (explicit, budget, value, source) in cases {
            assert_eq!(
                mpu_reconstruct_max(explicit, budget),
                (value, source),
                "{explicit:?} {budget:?}"
            );
        }
        // The floor budget (1 GiB) gives a quarter of it.
        let (l, _) = derive_limits(facts(0), auto());
        assert_eq!(l.mpu_reconstruct_max, GIB / DELTA_FILES_WITH_BODY_COPY);
    }

    /// The passthrough limit: explicit wins, auto is the higher of 64 GiB
    /// and `max_object_size`.
    #[test]
    fn the_passthrough_limit_is_never_below_what_the_proxy_stores() {
        for (explicit, max_object, value, source) in [
            (BytesOrAuto::Bytes(5), 100 * GIB, 5, Source::Explicit),
            (BytesOrAuto::Auto, 10 * GIB, 64 * GIB, Source::Auto),
            (BytesOrAuto::Auto, 64 * GIB, 64 * GIB, Source::Auto),
            (
                BytesOrAuto::Auto,
                5 * 1024 * GIB,
                5 * 1024 * GIB,
                Source::Auto,
            ),
        ] {
            assert_eq!(
                max_passthrough(explicit, max_object),
                (value, source),
                "{explicit:?} {max_object}"
            );
        }
    }

    /// Both rows are in the report with their source and the variable's
    /// name when it is set.
    #[test]
    fn the_report_shows_both_rows_with_their_source() {
        let report = |ex: ExplicitLimits, env_set: Vec<&'static str>| {
            let (effective, warnings) = derive_limits(facts(80 * GIB), ex);
            ResolvedLimits {
                effective,
                warnings,
                dir: "/spool".into(),
                facts: facts(80 * GIB),
                env_set,
                spool_invalid: None,
            }
            .report()
        };
        let auto_report = report(auto(), vec![]);
        // 40 GiB budget: a quarter is 10 GiB, capped at 4 GiB.
        assert_eq!(auto_report.mpu_reconstruct_max.bytes, 4 * GIB);
        assert_eq!(auto_report.mpu_reconstruct_max.source, "auto");
        assert_eq!(auto_report.max_passthrough.bytes, 64 * GIB);
        assert_eq!(auto_report.max_passthrough.source, "auto");
        let set = report(
            ExplicitLimits {
                mpu_reconstruct: Some(GIB),
                max_passthrough: BytesOrAuto::Bytes(2 * GIB),
                ..auto()
            },
            vec![
                "DGP_MPU_DELTA_RECONSTRUCT_MAX_BYTES",
                "DGP_MAX_PASSTHROUGH_OBJECT_SIZE",
            ],
        );
        assert_eq!(
            (
                set.mpu_reconstruct_max.bytes,
                set.mpu_reconstruct_max.source
            ),
            (GIB, "env")
        );
        assert_eq!(
            (set.max_passthrough.bytes, set.max_passthrough.source),
            (2 * GIB, "env")
        );
        let file = report(
            ExplicitLimits {
                max_passthrough: BytesOrAuto::Bytes(2 * GIB),
                ..auto()
            },
            vec![],
        );
        assert_eq!(file.max_passthrough.source, "explicit");
    }

    #[test]
    fn the_delta_ceilings_come_from_the_file_counts() {
        let (l, _) = derive_limits(facts(60 * GIB), auto());
        assert_eq!(l.delta_ceiling, 30 * GIB / DELTA_FILES_PLAIN);
        assert_eq!(
            l.delta_ceiling_with_body_copy,
            30 * GIB / DELTA_FILES_WITH_BODY_COPY
        );
        let r = ResolvedLimits {
            effective: l,
            warnings: vec![],
            dir: "/spool".into(),
            facts: facts(60 * GIB),
            env_set: vec![],
            spool_invalid: None,
        };
        let rep = r.report();
        assert_eq!(rep.delta_ceiling.bytes, 10 * GIB);
        assert_eq!(rep.delta_ceiling_encrypted.bytes, 30 * GIB / 4);
        assert_eq!(rep.delta_ceiling_multipart.bytes, 30 * GIB / 4);
        let line = l.boot_line(Path::new("/spool"));
        assert!(
            line.contains("delta ceiling 10 GiB (7.5 GiB in a proxy-encrypted"),
            "{line}"
        );
    }

    /// The share warning is logged once per change.
    #[test]
    fn the_share_warning_is_logged_once_per_change() {
        let flag = std::sync::atomic::AtomicBool::new(false);
        assert!(!share_change_is_new(&flag, false));
        assert!(share_change_is_new(&flag, true));
        assert!(
            !share_change_is_new(&flag, true),
            "not again while it holds"
        );
        assert!(!share_change_is_new(&flag, true));
        assert!(!share_change_is_new(&flag, false));
        assert!(share_change_is_new(&flag, true), "again after it went away");
    }

    #[test]
    fn an_invalid_spool_setting_is_auto_and_says_so() {
        assert_eq!(parse_spool_setting(None), (SpoolSetting::Auto, None));
        assert_eq!(
            parse_spool_setting(Some("40%")),
            (SpoolSetting::Percent(40), None)
        );
        let (s, bad) = parse_spool_setting(Some("16GB"));
        assert_eq!((s, bad.as_deref()), (SpoolSetting::Auto, Some("16GB")));
        let m = invalid_spool_message("16GB");
        for needle in ["16GB", "auto", "40%", "bytes"] {
            assert!(m.contains(needle), "{needle} in {m}");
        }
        // `limits` shows the source, and the warning leads the list.
        let (effective, warnings) = derive_limits(facts(60 * GIB), auto());
        let r = ResolvedLimits {
            effective,
            warnings,
            dir: "/spool".into(),
            facts: facts(60 * GIB),
            env_set: vec![],
            spool_invalid: Some("16GB".into()),
        };
        assert_eq!(r.report().spool_budget.source, "invalid-auto");
        assert!(r.warning_messages()[0].contains("16GB"));
        let ok = ResolvedLimits {
            spool_invalid: None,
            ..r
        };
        assert_eq!(ok.report().spool_budget.source, "auto");
    }

    // ── The I/O half, on a temp dir and an injected environment ──

    fn no_env(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn kubernetes_is_read_from_the_injected_environment() {
        let dir = tempfile::tempdir().unwrap();
        let k8s = |n: &str| (n == "KUBERNETES_SERVICE_HOST").then(|| "10.0.0.1".to_string());
        assert!(measure_disk_facts(dir.path(), &[], &k8s).in_kubernetes);
        assert!(!measure_disk_facts(dir.path(), &[], &no_env).in_kubernetes);
        let empty = |n: &str| (n == "KUBERNETES_SERVICE_HOST").then(String::new);
        assert!(!measure_disk_facts(dir.path(), &[], &empty).in_kubernetes);
    }

    #[cfg(unix)]
    #[test]
    fn a_tmpfs_is_known_by_its_f_type() {
        assert!(unix::is_tmpfs_type(0x0102_1994));
        assert!(!unix::is_tmpfs_type(0));
        assert!(!unix::is_tmpfs_type(0xEF53)); // ext4
                                               // The real call: /dev/shm is a tmpfs on Linux, the temp dir of a
                                               // test is whatever the host has.
        #[cfg(target_os = "linux")]
        if let Some(shm) = Path::new("/dev/shm")
            .exists()
            .then(|| PathBuf::from("/dev/shm"))
        {
            let (_, _, tmpfs) = unix::statvfs_facts(&shm).unwrap();
            assert!(tmpfs, "/dev/shm is a tmpfs");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_root_on_the_same_device_shares_it() {
        let dir = tempfile::tempdir().unwrap();
        let spool = dir.path().join("spool");
        std::fs::create_dir(&spool).unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir(&data).unwrap();
        assert!(shares_device(&spool, std::slice::from_ref(&data)));
        // A root that does not exist yet counts by its nearest parent.
        assert!(shares_device(&spool, &[data.join("a/b/not-yet")]));
        assert!(!shares_device(&spool, &[]));
        let facts = measure_disk_facts(&spool, &[data], &no_env);
        assert!(facts.shares_device_with_data);
        assert!(!measure_disk_facts(&spool, &[], &no_env).shares_device_with_data);
        // A different device: /dev/shm against the (usually not tmpfs)
        // temp dir, when both exist and differ.
        use std::os::unix::fs::MetadataExt as _;
        let shm = PathBuf::from("/dev/shm");
        if shm.exists()
            && std::fs::metadata(&shm).unwrap().dev() != std::fs::metadata(&spool).unwrap().dev()
        {
            assert!(!shares_device(&spool, &[shm]));
        }
    }

    #[test]
    fn the_measure_counts_the_spool_files_that_stay() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a"), vec![0u8; 3 * MIB as usize]).unwrap();
        std::fs::write(dir.path().join("b"), vec![0u8; MIB as usize]).unwrap();
        let facts = measure_disk_facts(dir.path(), &[], &no_env);
        assert_eq!(facts.own_spool_bytes, 4 * MIB);
        assert!(facts.measured());
        assert!(facts.free > 0 && facts.total >= facts.free);
    }

    /// The spool sweeps its directory BEFORE it measures: a stale file does
    /// not count as the proxy's own space (it is gone), a fresh one does.
    #[cfg(unix)]
    #[test]
    fn the_spool_measures_after_its_sweep() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("spool");
        std::fs::create_dir(&root).unwrap();
        let stale = root.join("stale");
        std::fs::write(&stale, vec![0u8; 4 * MIB as usize]).unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(48 * 3600);
        std::fs::File::options()
            .write(true)
            .open(&stale)
            .unwrap()
            .set_modified(old)
            .unwrap();
        std::fs::write(root.join("fresh"), vec![0u8; 2 * MIB as usize]).unwrap();
        let pool = crate::deltaglider::spool::SpoolDir::build(
            root.clone(),
            SpoolSetting::Auto,
            None,
            75,
            &[],
            &no_env,
        )
        .unwrap();
        assert!(!stale.exists(), "the stale file was swept");
        let boot = pool.boot().expect("a measured spool");
        assert_eq!(boot.facts.own_spool_bytes, 2 * MIB);
    }

    /// The Helm chart and the operator set `DGP_SPOOL_MAX_BYTES` to three
    /// quarters of the `/tmp` size limit. Under Kubernetes, with the free
    /// space of `/tmp` at most that limit, that explicit value raises no
    /// warning for any limit.
    #[test]
    fn the_chart_and_operator_spool_value_raises_no_warning() {
        for tmp in [256 * MIB, 512 * MIB, GIB, 2 * GIB, 10 * GIB] {
            let mut f = facts(tmp);
            f.in_kubernetes = true;
            f.is_tmpfs = true;
            let ex = ExplicitLimits {
                spool: SpoolSetting::Bytes(tmp / 4 * 3),
                ..auto()
            };
            let (l, w) = derive_limits(f, ex);
            assert!(w.is_empty(), "{tmp}: {w:?}");
            assert_eq!(l.spool_budget, tmp / 4 * 3);
            assert_eq!(l.max_object_size, reserve(l.spool_budget));
        }
    }

    /// A config apply derives again from the boot facts: a changed
    /// `max_object_size` takes effect, the spool budget does not move, and
    /// without boot facts `auto` is the default of earlier releases.
    #[test]
    fn an_apply_derives_again_and_the_budget_stays() {
        use crate::config::Config;
        let boot = crate::deltaglider::spool::BootLimits {
            dir: "/spool".into(),
            facts: facts(60 * GIB),
            budget_note: String::new(),
            spool_invalid: None,
        };
        let env = |_: &str| None;
        let mut c = Config::default();
        assert_eq!(c.max_object_size_bytes(), UNMEASURED_MAX_OBJECT_SIZE);
        c.resolve_limits_from(None, &env);
        assert!(c.tuning.limits.is_none());

        c.resolve_limits_from(Some(boot.clone()), &env);
        assert_eq!(c.max_object_size_bytes(), reserve(30 * GIB));
        let budget = c.tuning.limits.as_ref().unwrap().effective.spool_budget;
        assert_eq!(budget, 30 * GIB);

        // The operator sets a value, and an apply runs: it wins at once.
        c.max_object_size = BytesOrAuto::Bytes(2 * GIB);
        c.resolve_limits_from(Some(boot.clone()), &env);
        assert_eq!(c.max_object_size_bytes(), 2 * GIB);
        let l = c.tuning.limits.as_ref().unwrap();
        assert_eq!(l.effective.spool_budget, budget);
        assert_eq!(l.effective.max_object_size_source, Source::Explicit);

        // Back to auto.
        c.max_object_size = BytesOrAuto::Auto;
        c.resolve_limits_from(Some(boot), &|n: &str| {
            (n == "DGP_MAX_OBJECT_SIZE").then(|| "auto".to_string())
        });
        assert_eq!(c.max_object_size_bytes(), reserve(30 * GIB));
        assert_eq!(
            c.tuning.limits.as_ref().unwrap().env_set,
            vec!["DGP_MAX_OBJECT_SIZE"]
        );
    }

    /// Class guard: the spool default is not a number in the code. The
    /// budget, and every limit that follows from it, comes from
    /// `derive_limits`.
    #[test]
    fn the_spool_budget_has_one_rule() {
        crate::source_scan::subject::require_defined(
            "the_spool_budget_has_one_rule",
            &[
                "derive_limits",
                "default_per_upload",
                "default_total_multipart",
            ],
        );
        let spool = include_str!("../deltaglider/spool.rs");
        let code = &crate::source_scan::prod_head(spool);
        assert!(
            code.contains("derive_limits("),
            "the spool derives its budget"
        );
        assert!(
            !code.contains("16 * 1024 * 1024 * 1024") && !code.contains("DEFAULT_SPOOL_MAX_BYTES"),
            "no fixed default of the budget remains"
        );
        let multipart = include_str!("../multipart.rs");
        let code = &crate::source_scan::prod_head(multipart);
        assert!(
            code.contains("default_per_upload(") && code.contains("default_total_multipart("),
            "the multipart defaults come from config::limits"
        );
    }

    #[test]
    fn the_boot_line_names_the_inputs() {
        let (l, _) = derive_limits(facts(46 * GIB), auto());
        let line = l.boot_line(Path::new("/tmp/dgp-spool"));
        for needle in [
            "spool budget 23 GiB",
            "50% of 46 GiB free on /tmp/dgp-spool",
            "per-upload limit 11.5 GiB",
            "max_object_size auto = 8.6 GiB",
        ] {
            assert!(line.contains(needle), "{needle} in {line}");
        }
    }

    prop_compose! {
        fn arb_facts()(
            free in prop_oneof![0u64..(4 * GIB), 0u64..(1u64 << 52)],
            own in 0u64..(1u64 << 40),
            measured in proptest::bool::weighted(0.9),
            tmpfs in any::<bool>(),
            shared in any::<bool>(),
            k8s in any::<bool>(),
        ) -> DiskFacts {
            DiskFacts {
                free,
                total: if measured { free.saturating_add(own).saturating_add(1) } else { 0 },
                own_spool_bytes: own,
                is_tmpfs: tmpfs,
                shares_device_with_data: shared,
                in_kubernetes: k8s,
            }
        }
    }

    fn arb_explicit() -> impl Strategy<Value = ExplicitLimits> {
        (
            prop_oneof![
                Just(SpoolSetting::Auto),
                (1u8..=100).prop_map(SpoolSetting::Percent),
                (0u64..(1u64 << 45)).prop_map(SpoolSetting::Bytes),
            ],
            proptest::option::of(0u64..(1u64 << 45)),
            proptest::option::of(0u64..(1u64 << 45)),
            prop_oneof![
                Just(BytesOrAuto::Auto),
                (0u64..(1u64 << 45)).prop_map(BytesOrAuto::Bytes)
            ],
            proptest::bool::ANY,
        )
            .prop_map(
                |(spool, per_upload, total_multipart, max_object_size, s3_backend)| {
                    ExplicitLimits {
                        spool,
                        per_upload,
                        total_multipart,
                        multipart_principal_share_percent: None,
                        reference_cache: None,
                        max_object_size,
                        mpu_reconstruct: None,
                        max_passthrough: BytesOrAuto::Auto,
                        s3_backend,
                        s3_proxy_encrypted: false,
                        proxy_encrypted: false,
                        shares_device_now: false,
                    }
                },
            )
    }

    proptest! {
        /// Explicit values always win.
        #[test]
        fn explicit_always_wins(f in arb_facts(), ex in arb_explicit()) {
            let (l, _) = derive_limits(f, ex);
            if let SpoolSetting::Bytes(n) = ex.spool { prop_assert_eq!(l.spool_budget, n); }
            if let Some(n) = ex.per_upload { prop_assert_eq!(l.per_upload, n); }
            if let Some(n) = ex.total_multipart { prop_assert_eq!(l.total_multipart, n); }
            if let BytesOrAuto::Bytes(n) = ex.max_object_size { prop_assert_eq!(l.max_object_size, n); }
            if ex.max_passthrough == BytesOrAuto::Auto { prop_assert!(l.max_passthrough >= l.max_object_size.max(MIN_AUTO_MAX_PASSTHROUGH)); }
            prop_assert!(l.mpu_reconstruct_max >= 1);
        }

        /// With nothing set: the floor holds, the budget is whole MiB and
        /// never above what the disk has (except the floor), and a limit
        /// derived from it is at most half of it.
        #[test]
        fn auto_invariants(f in arb_facts()) {
            let (l, _) = derive_limits(f, auto());
            prop_assert!(l.spool_budget >= SPOOL_FLOOR_BYTES);
            prop_assert_eq!(l.spool_budget % MIB, 0);
            prop_assert!(l.spool_budget <= f.available().max(SPOOL_FLOOR_BYTES));
            prop_assert!(l.per_upload <= l.spool_budget / 2);
            prop_assert!(l.total_multipart <= l.spool_budget / 2);
            prop_assert!(l.max_object_size <= l.spool_budget / 2);
            prop_assert_eq!(
                l.max_object_size,
                l.per_upload.min(reach(l.total_multipart))
            );
            // The shared-device share is never above the plain share.
            let mut g = f;
            g.shares_device_with_data = false;
            let plain = derive_limits(g, auto()).0.spool_budget;
            prop_assert!(l.spool_budget <= plain || !f.shares_device_with_data);
        }

        /// A percent never gives more than the available space (or the floor).
        #[test]
        fn percent_invariants(f in arb_facts(), p in 1u8..=100) {
            let ex = ExplicitLimits { spool: SpoolSetting::Percent(p), ..auto() };
            let (l, _) = derive_limits(f, ex);
            prop_assert!(l.spool_budget >= SPOOL_FLOOR_BYTES);
            prop_assert_eq!(l.spool_budget % MIB, 0);
            prop_assert!(l.spool_budget <= f.available().max(SPOOL_FLOOR_BYTES));
        }

        /// The warning for an explicit `max_object_size` above what a
        /// multipart upload can hold is exact: present when the value is
        /// above the lowest non-zero of the per-upload limit and the total
        /// (explicit or derived), absent otherwise.
        #[test]
        fn the_multipart_limit_warning_is_exact(f in arb_facts(), ex in arb_explicit()) {
            let (l, w) = derive_limits(f, ex);
            let has = w.iter().any(|x| matches!(x, LimitWarning::ObjectSizeAboveMultipartLimit { .. }));
            let lowest = [l.per_upload, reach(l.total_multipart)]
                .into_iter()
                .filter(|n| *n != 0)
                .min();
            let expect = matches!(ex.max_object_size, BytesOrAuto::Bytes(_))
                && lowest.is_some_and(|m| l.max_object_size > m);
            prop_assert_eq!(has, expect);
        }

        /// An auto `max_object_size` is at most every non-zero multipart
        /// limit, explicit or derived, and at most 5 TiB when an S3 backend
        /// exists.
        #[test]
        fn auto_max_object_size_respects_every_bound(f in arb_facts(), ex in arb_explicit()) {
            let ex = ExplicitLimits { max_object_size: BytesOrAuto::Auto, ..ex };
            let (l, _) = derive_limits(f, ex);
            for bound in [l.per_upload, l.total_multipart] {
                if bound != 0 {
                    prop_assert!(l.max_object_size <= bound);
                }
            }
            if ex.s3_backend {
                prop_assert!(l.max_object_size <= S3_OBJECT_MAX_BYTES);
            }
            prop_assert!(l.max_object_size <= l.spool_budget);
            prop_assert_eq!(l.delta_ceiling, l.spool_budget / 3);
            prop_assert_eq!(l.delta_ceiling_with_body_copy, l.spool_budget / 4);
        }
    }
}
