// SPDX-License-Identifier: BUSL-1.1

//! Source↔destination parity audit for a replication rule.
//!
//! Answers the operator question "is my mirror verified identical?" with
//! an explicit verdict instead of inferring it from `status=succeeded`.
//!
//! The work splits into a PURE diff kernel (`compare_pair` / `diff_parity`)
//! and an async driver (`parity_audit`) that LITE-lists both sides (no
//! per-object HEAD), then resolves each delta/eligible object's LOGICAL
//! metadata from a persistent per-object cache (`replication_parity_objects`),
//! HEADing only cache misses + changed objects. Parity is a metadata compare —
//! `FileMetadata.file_sha256` is the LOGICAL hash even for delta-stored objects,
//! so no downloads or reconstruction happen. A re-verify is HEAD-free.
//!
//! The one correctness trap: `FileMetadata::fallback()` leaves
//! `file_sha256` empty for any object NOT written through this proxy (raw
//! foreign dest). A naive sha-compare would false-alarm every foreign
//! object, so the verifier degrades through three tiers (see `compare_pair`).

use crate::config_db::JobsDb;
use crate::config_sections::{ConflictPolicy, ReplicationRule};
use crate::deltaglider::DynEngine;
use crate::types::FileMetadata;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use tracing::warn;

use super::event_consumer;
use super::parity_store::{ObjectFailure, ParityCacheEntry, ParitySide};
use super::planner::{
    dest_key_in_scope, normalize_prefix, rewrite_key, rule_selector, should_replicate, Decision,
};
use super::remediation::{analyze_finding, FindingFacts, Remediation};

/// Progress and stop of a Verify run: the audit writes its phase and its
/// count of the phase onto the run's row (throttled, see
/// `PROGRESS_FLUSH_EVERY_N_PAGES`) and stops through the run's `Control`.
/// Passing `None` runs without either (a test, or a kernel caller).
pub struct ParityProgress<'a> {
    db: &'a tokio::sync::Mutex<JobsDb>,
    /// The verify run (`job_runs.id`).
    run_id: i64,
    control: &'a crate::jobs::Control,
    /// The object counts of the previous audit (source, destination), the
    /// first estimate of each listing phase. 0 = unknown.
    estimate: (u64, u64),
    /// The current phase and its total (0 = unknown).
    phase: parking_lot::Mutex<(ParityPhase, u64)>,
}

/// What a running audit is doing. Each phase counts OBJECTS against its own
/// total, so the bar never mixes units: the listing phases count listed
/// objects (total = the previous audit's count of that side, an estimate),
/// `reading` counts objects whose metadata it read (total exact), and
/// `comparing` has no count. The run row's `phase` holds its word.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParityPhase {
    ListingSource,
    ListingDestination,
    Reading,
    Comparing,
}

impl ParityPhase {
    /// The word of the run row's `phase`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ListingSource => "listing_source",
            Self::ListingDestination => "listing_destination",
            Self::Reading => "reading",
            Self::Comparing => "comparing",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [
            Self::ListingSource,
            Self::ListingDestination,
            Self::Reading,
            Self::Comparing,
        ]
        .into_iter()
        .find(|p| p.as_str() == s)
    }
}

/// Progress of the `reading` phase, in objects. A key read on both sides
/// costs two reads, so the count of objects read is the share of reads done
/// times the objects to read: monotone, and it lands on `objects`.
#[derive(Clone, Copy)]
struct ReadProgress<'a> {
    p: &'a ParityProgress<'a>,
    objects: u64,
    reads: u64,
}

impl ReadProgress<'_> {
    async fn reads_done(&self, done: u64) {
        self.p
            .flush_scanned(objects_of_reads(done, self.reads, self.objects))
            .await;
    }
}

/// PURE: the objects read so far, from the reads done.
fn objects_of_reads(done: u64, reads: u64, objects: u64) -> u64 {
    if reads == 0 {
        return objects;
    }
    done.min(reads).saturating_mul(objects) / reads
}

/// Flush progress to the DB once every N pages (not every page) — the global
/// JobsDb mutex is shared with the whole IAM/admin path. At 8 pages (~8k
/// objects) the live count ticks every few seconds so the UI reads as alive and
/// a client-side rate stays smooth; the mutex cost of the extra flushes over a
/// minutes-long scan is negligible.
const PROGRESS_FLUSH_EVERY_N_PAGES: usize = 8;

/// Minimum wall-clock interval between progress flushes. Combined with the
/// page-count throttle above, this ensures a fast scan (sub-second pages)
/// still publishes intermediate counts: flush when EITHER N pages OR this
/// interval has elapsed since the last flush. Caps at ≤4 writes/s to limit
/// global-mutex contention with the IAM/admin path.
const PROGRESS_FLUSH_MIN_INTERVAL_MS: u64 = 250;

/// Pure decision: should the per-page progress counter flush to the DB at this
/// page index? Flushes on every `every`-th page (page 0, `every`, `2*every`, …).
/// Extracted so the cadence is unit-testable without a DB / scan.
fn should_flush(page: u64, every: u64) -> bool {
    every > 0 && page.is_multiple_of(every)
}

/// Pure decision: should we flush progress now, considering both the page-count
/// throttle and wall-clock elapsed since the last flush? Flushes when EITHER
/// the page-count condition fires OR enough time has passed. `elapsed_ms` is
/// milliseconds since the last flush (or `u64::MAX` if no flush has happened
/// yet, which guarantees the first page always flushes).
fn should_flush_now(page: u64, every: u64, elapsed_ms: u64, min_interval_ms: u64) -> bool {
    should_flush(page, every) || elapsed_ms >= min_interval_ms
}

/// Sentinel error string an audit returns when its run stops, so the job
/// asks the run's `Control` why. `ponytail`: a sentinel over a custom error
/// enum — the audit's error channel is already `String`, and a stop is the
/// single case that needs distinguishing.
pub const CANCELLED: &str = "__parity_cancelled__";

/// Monotonic counter bumped each time a verify run SETTLES (completed,
/// failed, cancelled). Mirrors `IAM_VERSION` — lets integration tests poll
/// `parity` of `GET …/versions` for a deterministic completion barrier instead of
/// sleeping. Process-local (one per proxy), matching one-process-per-TestServer.
static PARITY_VERSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Bump on settle. Call AFTER the terminal run row is written so a poller
/// that sees the new version also sees the settled row.
pub fn bump_parity_version() -> u64 {
    PARITY_VERSION.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1
}

/// Current settle count.
pub fn current_parity_version() -> u64 {
    PARITY_VERSION.load(std::sync::atomic::Ordering::SeqCst)
}

impl<'a> ParityProgress<'a> {
    pub(crate) fn new(
        db: &'a tokio::sync::Mutex<JobsDb>,
        run_id: i64,
        control: &'a crate::jobs::Control,
        estimate: (u64, u64),
    ) -> Self {
        Self {
            db,
            run_id,
            control,
            estimate,
            phase: parking_lot::Mutex::new((ParityPhase::ListingSource, 0)),
        }
    }

    /// The stop of the run, without a DB read (the `Control` watcher reads it).
    fn stop_now(&self) -> Option<crate::jobs::Stop> {
        self.control.stop_now()
    }

    /// Stop check at phase boundaries OUTSIDE the per-page loop (the
    /// resolve/HEAD-burst tail can be slow on a cold cache): reads the DB.
    async fn check_cancel(&self) -> Result<(), String> {
        self.control
            .check()
            .await
            .map_err(|_| CANCELLED.to_string())
    }

    /// Enter a phase: its count starts at 0 against `total` (0 = unknown).
    /// Best-effort; a failed write just leaves the bar indeterminate.
    async fn set_phase(&self, phase: ParityPhase, total: u64) {
        *self.phase.lock() = (phase, total);
        self.flush_scanned(0).await;
    }

    /// Best-effort write of the phase and its running count onto the run.
    async fn flush_scanned(&self, scanned: u64) {
        let (phase, total) = *self.phase.lock();
        let counters = crate::config_db::job_store::RunCounters {
            total: Some(total as i64),
            processed: scanned as i64,
            ..Default::default()
        };
        let db = self.db.lock().await;
        let _ = db
            .jobs()
            .oneoff_update_progress(self.run_id, phase.as_str(), &counters, None);
    }
}

/// Which comparison regime a rule runs in.
///
/// `PureMirror`: both sides' lite list carries LOGICAL facts (filesystem xattr —
/// sha256/size/etag inline), so the same `compare_pair` runs on lite data with
/// ZERO HEADs. `Transforming`: at least one side's lite list is untrustworthy
/// (S3 / encrypting → ciphertext size/etag), so logical facts are HEAD-resolved
/// first. The COMPARE is identical either way — only the resolution path differs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Regime {
    PureMirror,
    Transforming,
}

/// serde default for `ParityOutcome::regime` on pre-field JSON (the safe/strict
/// verdict — logical checksum).
fn default_regime() -> Regime {
    Regime::Transforming
}

/// PURE classifier: `PureMirror` iff BOTH sides carry trustworthy lite facts.
/// The compare is logical, so compression settings don't affect its validity.
pub fn classify_regime(src_lite_authoritative: bool, dst_lite_authoritative: bool) -> Regime {
    if src_lite_authoritative && dst_lite_authoritative {
        Regime::PureMirror
    } else {
        Regime::Transforming
    }
}

/// Per-category sample cap surfaced to the UI (exact counts stay unbounded).
pub const SAMPLE_CAP: usize = 100;
/// Default ceiling on total objects scanned across both sides before we stop
/// and report `truncated=true`. This is a runaway-scan safety ceiling, not a
/// tuning knob — the audit already has a throttle backstop + tunable
/// concurrency, so the cost of a high default is only more list/HEAD pages on a
/// genuinely huge bucket. Set at 1M (≈500k objects/side) so a normal large
/// mirror is scanned whole; override with `DGP_PARITY_MAX_OBJECTS` if needed.
pub const MAX_PARITY_OBJECTS: usize = 1_000_000;

/// The effective parity scan cap: `DGP_PARITY_MAX_OBJECTS` env override, else
/// [`MAX_PARITY_OBJECTS`]. Clamped to a sane floor so it can't be set to 0.
pub fn max_parity_objects() -> usize {
    crate::config::tuning::current().parity_max_objects
}
/// Objects per `list_objects` page.
const PAGE_SIZE: u32 = 1000;

/// The comparable shape of one object, distilled from `FileMetadata`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjState {
    /// Logical SHA-256, empty-string-collapsed to `None` (foreign objects).
    pub sha256: Option<String>,
    /// Logical (hydrated) size in bytes.
    pub size: u64,
    /// `multipart_etag` if present, else `md5` if present (inline — there is
    /// no `FileMetadata::etag()` accessor).
    pub etag: Option<String>,
    /// Part count parsed off a `"...-N"` multipart ETag, if any.
    pub multipart_parts: Option<u32>,
    /// Object creation time (unix MILLIS) — the age signal for newer-wins
    /// remediation. Millis (not whole seconds) so the s>d / s==d / d>s fork
    /// matches the planner's full-DateTime compare. `compare_pair` ignores it.
    pub created_at: Option<i64>,
    /// `Some(true/false)` once the dest scan resolves rule ownership; `None`
    /// on source entries and until annotated (rule-agnostic at construction).
    pub owned_by_rule: Option<bool>,
    /// STORED-blob content-version token for the parity cache (NOT the logical
    /// etag). For a DELTA object this is `"{delta_size}:{ref_sha256}"` — it
    /// changes whenever the delta is re-encoded (e.g. against a rotated
    /// reference), which the logical `etag`/md5 does NOT (same logical file →
    /// same md5). For passthrough it IS the logical etag/md5 (stored verbatim).
    /// This is what busts a stale parity-cache hit after an overwrite; using the
    /// logical etag here let a re-delta collide and serve a stale size.
    pub stored_version: Option<String>,
}

impl ObjState {
    /// Build from listing metadata. Mirrors the plan's field derivation.
    /// `owned_by_rule` is left `None` here (rule-agnostic) — the dest scan
    /// loop sets it where `rule.name` is in scope.
    pub fn from_metadata(m: &FileMetadata) -> Self {
        let sha256 = (!m.file_sha256.is_empty()).then(|| m.file_sha256.clone());
        let etag = m
            .multipart_etag
            .clone()
            .or_else(|| (!m.md5.is_empty()).then(|| m.md5.clone()));
        // Parse the `-N` part count off the RESOLVED etag (not just
        // multipart_etag) so a FOREIGN multipart object — whose multipart shape
        // arrives via md5, with multipart_etag absent — still demotes the tier-2
        // etag compare to size-only instead of a false ChecksumMismatch.
        let multipart_parts = etag
            .as_deref()
            .and_then(|e| e.rsplit_once('-'))
            .and_then(|(_, n)| n.parse::<u32>().ok());
        let stored_version = stored_version(m);
        ObjState {
            sha256,
            size: m.file_size,
            etag,
            multipart_parts,
            created_at: Some(m.created_at.timestamp_millis()),
            owned_by_rule: None,
            stored_version,
        }
    }
}

/// The STORED-blob content-version token of a listing entry: the parity
/// cache's key to "unchanged" (a row is used only while its token still
/// equals the listing's). Shared with the reconcile walk, which resolves
/// converged pairs from the same rows.
///  - DELTA with a resolved ref_sha256 (filesystem HEAD): the
///    (delta_size, ref_sha256) pair — changes on any re-encode, unlike the
///    logical md5 (stable across re-deltas → the stale-cache bug).
///  - DELTA stub from an S3 lite list (ref_sha256 empty): the stored delta
///    size with the S3 object ETag (which the lite list puts in `md5`), so
///    the strongest S3 content-version is never dropped.
///  - Passthrough: the stored ETag (the object is stored verbatim).
///
/// Each token ends with the entry's `created_at` in ms, which a lite S3
/// listing fills with the stored object's Last-Modified time: a write of
/// identical bytes (a replication copy over an older copy, a metadata
/// backfill) keeps the ETag and the size but moves that time, and a row
/// cached before it holds the replaced object's created-at.
pub(crate) fn stored_version(m: &FileMetadata) -> Option<String> {
    let etag = m
        .multipart_etag
        .clone()
        .or_else(|| (!m.md5.is_empty()).then(|| m.md5.clone()));
    let content = match &m.storage_info {
        crate::types::StorageInfo::Delta {
            delta_size,
            ref_sha256,
            ..
        } if !ref_sha256.is_empty() => format!("d:{delta_size}:{ref_sha256}"),
        crate::types::StorageInfo::Delta { delta_size, .. } => {
            format!("d:{delta_size}:{}", etag.as_deref().unwrap_or(""))
        }
        _ => etag?,
    };
    Some(format!("{content}@{}", m.created_at.timestamp_millis()))
}

/// The logical facts of a cache row as metadata a replication decision
/// reads (`should_replicate`: size, SHA-256, ETag, created-at in ms). NOT
/// the object's whole metadata: no user metadata, no storage info. `None`
/// for a row without a created-at (an older row): newer-wins compares it,
/// so the key needs a HEAD.
pub(crate) fn cached_logical_meta(name: &str, e: &ParityCacheEntry) -> Option<FileMetadata> {
    let created_at = e
        .created_at
        .and_then(chrono::DateTime::from_timestamp_millis)?;
    let mut m = FileMetadata::new_passthrough(
        name.to_string(),
        e.sha256.clone().unwrap_or_default(),
        e.etag.clone().unwrap_or_default(),
        e.size,
        None,
    );
    m.created_at = created_at;
    Some(m)
}

/// Which evidence proved a `Match` (or failed to, for a mismatch).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verifier {
    /// Strongest: logical SHA-256 + size compared on both sides.
    Sha256,
    /// ETag + size compared (sha missing a side).
    EtagSize,
    /// Only size was comparable.
    SizeOnly,
}

/// The classification of one key across source and destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingKind {
    Match,
    ChecksumMismatch,
    MissingOnDest,
    OrphanOnDest,
}

/// One per-key finding, carried in the bounded sample vecs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParityFinding {
    pub key: String,
    pub kind: FindingKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verifier: Option<Verifier>,
    pub unverifiable: bool,
    pub detail: String,
    /// Cause + "will re-run help?" + guided fix. `None` until annotated
    /// (the pure `diff_parity` never sets it); a nested object once present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remediation: Option<Remediation>,
}

/// PURE three-tier compare of one source/dest pair (both keys present).
///
/// Returns `(kind, verifier, unverifiable, detail)`:
/// 1. Both sha present → compare sha256 + size (strongest).
/// 2. Sha missing a side but both have an etag AND sizes equal → EtagSize,
///    UNLESS the multipart shapes differ (a `-N` count mismatch, including
///    single-part vs multipart) — etags aren't comparable then → fall to 3.
/// 3. Size only: equal → `Match` + `unverifiable`; differ → `ChecksumMismatch`.
///
/// A size difference is ALWAYS a `ChecksumMismatch` (size is authoritative).
pub fn compare_pair(
    src: &ObjState,
    dst: &ObjState,
) -> (FindingKind, Option<Verifier>, bool, String) {
    // Size differs → authoritative mismatch, regardless of tier.
    if src.size != dst.size {
        return (
            FindingKind::ChecksumMismatch,
            None,
            false,
            format!("size differs (src {} vs dst {})", src.size, dst.size),
        );
    }

    // Tier 1: both sha present.
    if let (Some(s), Some(d)) = (&src.sha256, &dst.sha256) {
        if s == d {
            return (
                FindingKind::Match,
                Some(Verifier::Sha256),
                false,
                "sha256 + size match".to_string(),
            );
        }
        return (
            FindingKind::ChecksumMismatch,
            Some(Verifier::Sha256),
            false,
            "sha256 differs".to_string(),
        );
    }

    // Tier 2: etag + size (sha missing a side). A multipart ETag is md5-of-
    // md5s with a `-N` suffix, NOT the object md5 — so it's only comparable
    // when BOTH sides are the same multipart shape. If the part-counts differ,
    // or one side is multipart and the other isn't, the etags can't prove
    // byte-equality → demote to tier 3 (size-only / unverifiable).
    let parts_conflict = src.multipart_parts != dst.multipart_parts;
    if !parts_conflict {
        if let (Some(se), Some(de)) = (&src.etag, &dst.etag) {
            if se == de {
                return (
                    FindingKind::Match,
                    Some(Verifier::EtagSize),
                    false,
                    "etag + size match".to_string(),
                );
            }
            return (
                FindingKind::ChecksumMismatch,
                Some(Verifier::EtagSize),
                false,
                "etag differs at equal size".to_string(),
            );
        }
    }

    // Tier 3: size only. Equal here (size diff handled above) → Match but
    // unverifiable (no comparable checksum on both sides, so we could only prove
    // the sizes match — not the bytes).
    (
        FindingKind::Match,
        Some(Verifier::SizeOnly),
        true,
        "size matches; no comparable checksum on both sides to prove byte-equality".to_string(),
    )
}

/// Exact diff counts plus bounded per-category sample vecs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParityDiff {
    pub matched: u64,
    pub checksum_mismatch: u64,
    pub missing_on_dest: u64,
    pub orphan_on_dest: u64,
    /// `Match`es that were only provable by size (subset of `matched`).
    pub unverifiable: u64,
    pub missing_samples: Vec<ParityFinding>,
    pub orphan_samples: Vec<ParityFinding>,
    pub mismatch_samples: Vec<ParityFinding>,
}

/// PURE merge-walk over two sorted maps (keys in the DEST namespace on both
/// sides — the driver pre-rewrites source keys). Classifies each key once.
pub fn diff_parity(
    source: &BTreeMap<String, ObjState>,
    dest: &BTreeMap<String, ObjState>,
) -> ParityDiff {
    let mut out = ParityDiff::default();
    let mut s = source.iter().peekable();
    let mut d = dest.iter().peekable();

    loop {
        match (s.peek(), d.peek()) {
            (Some((sk, sv)), Some((dk, dv))) => {
                match sk.cmp(dk) {
                    std::cmp::Ordering::Equal => {
                        let (kind, verifier, unverifiable, detail) = compare_pair(sv, dv);
                        match kind {
                            FindingKind::Match => {
                                out.matched += 1;
                                if unverifiable {
                                    out.unverifiable += 1;
                                }
                            }
                            FindingKind::ChecksumMismatch => {
                                out.checksum_mismatch += 1;
                                push_capped(
                                    &mut out.mismatch_samples,
                                    ParityFinding {
                                        key: (*sk).clone(),
                                        kind,
                                        verifier,
                                        unverifiable,
                                        detail,
                                        remediation: None,
                                    },
                                );
                            }
                            // compare_pair never yields a missing/orphan for a present pair.
                            _ => {}
                        }
                        s.next();
                        d.next();
                    }
                    std::cmp::Ordering::Less => {
                        // Key only on source → missing on dest.
                        out.missing_on_dest += 1;
                        push_capped(
                            &mut out.missing_samples,
                            ParityFinding {
                                key: (*sk).clone(),
                                kind: FindingKind::MissingOnDest,
                                verifier: None,
                                unverifiable: false,
                                detail: "present on source, absent on destination".to_string(),
                                remediation: None,
                            },
                        );
                        s.next();
                    }
                    std::cmp::Ordering::Greater => {
                        out.orphan_on_dest += 1;
                        push_capped(
                            &mut out.orphan_samples,
                            ParityFinding {
                                key: (*dk).clone(),
                                kind: FindingKind::OrphanOnDest,
                                verifier: None,
                                unverifiable: false,
                                detail: "present on destination, absent on source".to_string(),
                                remediation: None,
                            },
                        );
                        d.next();
                    }
                }
            }
            (Some((sk, _)), None) => {
                out.missing_on_dest += 1;
                push_capped(
                    &mut out.missing_samples,
                    ParityFinding {
                        key: (*sk).clone(),
                        kind: FindingKind::MissingOnDest,
                        verifier: None,
                        unverifiable: false,
                        detail: "present on source, absent on destination".to_string(),
                        remediation: None,
                    },
                );
                s.next();
            }
            (None, Some((dk, _))) => {
                out.orphan_on_dest += 1;
                push_capped(
                    &mut out.orphan_samples,
                    ParityFinding {
                        key: (*dk).clone(),
                        kind: FindingKind::OrphanOnDest,
                        verifier: None,
                        unverifiable: false,
                        detail: "present on destination, absent on source".to_string(),
                        remediation: None,
                    },
                );
                d.next();
            }
            (None, None) => break,
        }
    }
    out
}

fn push_capped(v: &mut Vec<ParityFinding>, f: ParityFinding) {
    if v.len() < SAMPLE_CAP {
        v.push(f);
    }
}

/// PURE: walk the bounded sample vecs, reconstruct `FindingFacts` per finding
/// from the `source`/`dest` maps + the failure `ledger`, run `analyze_finding`,
/// and store the `Remediation` on each finding. Mutates `diff` in place.
///
/// - Missing: source ts, dst ts `None` (absent on dest).
/// - Mismatch: both timestamps from the present pair.
/// - Orphan: dest ts + `owned_by_rule` (resolved during the dest scan).
/// - Ledger lookup inverts the dest-namespace finding key to the raw source key
///   via `dest_to_source` (the ledger is keyed by the worker's source key).
pub fn annotate_findings(
    diff: &mut ParityDiff,
    source: &BTreeMap<String, ObjState>,
    dest: &BTreeMap<String, ObjState>,
    policy: ConflictPolicy,
    replicate_deletes: bool,
    ledger: &HashMap<String, ObjectFailure>,
    dest_to_source: &HashMap<String, String>,
) {
    // Ledger is source-keyed; findings are dest-keyed. Invert, then look up.
    let ledger_for = |dest_key: &str| -> Option<&ObjectFailure> {
        dest_to_source.get(dest_key).and_then(|sk| ledger.get(sk))
    };
    // The keys that may appear in a ledger error (dest key, source key).
    let names_for = |dest_key: &str| -> Vec<String> {
        let mut v = vec![dest_key.to_string()];
        if let Some(sk) = dest_to_source.get(dest_key) {
            v.push(sk.clone());
        }
        v
    };
    for f in &mut diff.missing_samples {
        let src = source.get(&f.key);
        let owned = names_for(&f.key);
        let names: Vec<&str> = owned.iter().map(String::as_str).collect();
        let facts = FindingFacts {
            kind: f.kind,
            policy,
            replicate_deletes,
            src_created_at: src.and_then(|s| s.created_at),
            dst_created_at: None,
            dest_owned_by_rule: None,
            ledger: ledger_for(&f.key),
            error_names: &names,
        };
        f.remediation = Some(analyze_finding(&facts));
    }
    for f in &mut diff.mismatch_samples {
        let owned = names_for(&f.key);
        let names: Vec<&str> = owned.iter().map(String::as_str).collect();
        let facts = FindingFacts {
            kind: f.kind,
            policy,
            replicate_deletes,
            src_created_at: source.get(&f.key).and_then(|s| s.created_at),
            dst_created_at: dest.get(&f.key).and_then(|d| d.created_at),
            dest_owned_by_rule: None,
            ledger: ledger_for(&f.key),
            error_names: &names,
        };
        f.remediation = Some(analyze_finding(&facts));
    }
    for f in &mut diff.orphan_samples {
        let dst = dest.get(&f.key);
        let owned = names_for(&f.key);
        let names: Vec<&str> = owned.iter().map(String::as_str).collect();
        let facts = FindingFacts {
            kind: f.kind,
            policy,
            replicate_deletes,
            src_created_at: None,
            dst_created_at: dst.and_then(|d| d.created_at),
            dest_owned_by_rule: dst.and_then(|d| d.owned_by_rule),
            ledger: ledger_for(&f.key),
            error_names: &names,
        };
        f.remediation = Some(analyze_finding(&facts));
    }
}

/// PURE: fold the annotated samples into the sample-scoped `ActionableSummary`.
pub fn fold_actionable(diff: &ParityDiff) -> ActionableSummary {
    use super::remediation::{ReasonCode, RerunVerdict};
    let mut s = ActionableSummary::default();
    let all = diff
        .missing_samples
        .iter()
        .chain(&diff.orphan_samples)
        .chain(&diff.mismatch_samples);
    for f in all {
        let Some(rem) = &f.remediation else { continue };
        match rem.rerun_helps {
            RerunVerdict::Yes => s.rerun_fixes += 1,
            RerunVerdict::Conditional { .. } => s.rerun_conditional += 1,
            RerunVerdict::No { .. } => {
                if rem.reason != ReasonCode::CopyFailing {
                    s.needs_manual += 1;
                }
            }
        }
        if rem.reason == ReasonCode::CopyFailing {
            s.copy_failing += 1;
        }
    }
    s
}

/// Sample-scoped tally of remediation verdicts across the annotated findings.
/// Bounded by the per-category sample caps — NOT the exact diff totals (those
/// stay in `ParityOutcome`'s count fields).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionableSummary {
    /// Re-run will fix it (`RerunVerdict::Yes`).
    pub rerun_fixes: u64,
    /// Re-run's outcome depends on timestamps (`RerunVerdict::Conditional`).
    pub rerun_conditional: u64,
    /// Needs operator action — a `No` verdict that isn't a copy-failure.
    pub needs_manual: u64,
    /// The copy keeps failing (`ReasonCode::CopyFailing`).
    pub copy_failing: u64,
}

/// The serialized audit verdict consumed by the frontend.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParityOutcome {
    pub rule_name: String,
    pub source_bucket: String,
    pub dest_bucket: String,
    pub source_objects: u64,
    pub dest_objects: u64,
    pub matched: u64,
    pub missing_on_dest: u64,
    pub orphan_on_dest: u64,
    pub checksum_mismatch: u64,
    pub unverifiable: u64,
    pub truncated: bool,
    /// WHY the scan is partial, when it is — the two causes need OPPOSITE
    /// remedies. `cap_hit`: the listing reached `DGP_PARITY_MAX_OBJECTS`
    /// (raise the cap). `unresolved`: objects dropped from the compare
    /// because their HEAD kept failing transiently (re-run the audit /
    /// throttling — raising the cap does nothing). Serde defaults keep
    /// pre-field persisted rows loading.
    #[serde(default)]
    pub cap_hit: bool,
    #[serde(default)]
    pub unresolved: u64,
    /// The objects behind `unresolved`, sorted by destination key, at most
    /// [`UNRESOLVED_KEYS_CAP`] of them. A targeted re-check
    /// (`parity_recheck_unresolved`) reads only these. Empty on rows persisted
    /// before the field existed.
    #[serde(default)]
    pub unresolved_keys: Vec<UnresolvedKey>,
    /// True when `unresolved` is larger than the kept list (the cap applied):
    /// a re-check then cannot settle every unread object, only a full audit can.
    #[serde(default)]
    pub unresolved_keys_capped: bool,
    /// When a targeted re-check last merged its result into this outcome
    /// (unix seconds). `scanned_at` stays the time of the full scan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rechecked_at: Option<i64>,
    /// The signal: strict — `unverifiable` counts against it.
    pub in_sync: bool,
    pub scanned_at: i64,
    /// How logical facts were sourced: `pure_mirror` (from the listing — zero
    /// HEADs) vs `transforming` (cache-first HEAD resolution). Same compare
    /// either way; drives the provenance footnote. Defaults to `transforming`
    /// for outcomes serialized before this field existed.
    #[serde(default = "default_regime")]
    pub regime: Regime,
    /// The rule's conflict policy — sets up WHY the verdicts read as they do.
    pub conflict_policy: ConflictPolicy,
    /// Whether the rule mirrors source deletes to the destination.
    pub replicate_deletes: bool,
    /// Sample-scoped remediation tally (see `ActionableSummary`).
    pub actionable: ActionableSummary,
    pub missing_samples: Vec<ParityFinding>,
    pub orphan_samples: Vec<ParityFinding>,
    pub mismatch_samples: Vec<ParityFinding>,
    /// The ONE authoritative verdict, derived server-side (see `derive_verdict`)
    /// so the frontend renders a single conclusion instead of re-deriving tone
    /// from the raw counts. Defaults to `Safe` for outcomes serialized before
    /// this field existed (harmless — a stale row is re-verified on view).
    #[serde(default = "default_verdict")]
    pub verdict: Verdict,
    /// One-sentence, human plain-language summary matching `verdict` — the
    /// headline the UI shows verbatim. Empty for pre-field outcomes.
    #[serde(default)]
    pub verdict_summary: String,
}

/// The most unread objects an outcome remembers by key. A re-check reads at
/// most this many objects; above it the count stays exact but only a full
/// audit settles the rest.
pub const UNRESOLVED_KEYS_CAP: usize = 1000;

/// One object a parity audit dropped from the compare because a read of it
/// kept failing. Carries both namespaces, so a re-check can read the source
/// object and the destination object without the rule's listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnresolvedKey {
    /// The key on the destination (the namespace every finding uses).
    pub dest_key: String,
    /// The raw key on the source. `None` when the source listing did not
    /// carry the key (a destination-only object).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_key: Option<String>,
    /// The stored-blob tokens of the listing entries (see `stored_version`).
    /// A re-check stamps its cache rows with them, so the next audit uses a
    /// row only while the object is unchanged since that listing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dest_version: Option<String>,
    /// The error of the last failed read ("source: …" / "destination: …"),
    /// so the operator sees the cause (a timeout, a throttle, a refusal).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The single authoritative conclusion of a parity audit. Replaces the
/// frontend's `toneFor` count-arithmetic (VerifyTab.tsx) so "685 differences"
/// and "no differences while not in_sync" can never disagree with the halo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Every source object is present on the destination and proven equal.
    #[default]
    Safe,
    /// Nothing is missing/extra/different, but the scan couldn't PROVE full
    /// equality — capped scan, unresolved HEADs, or size-only matches. Benign
    /// but not a clean bill of health.
    Incomplete,
    /// Real divergence: something is missing, extra, or its bytes differ.
    AtRisk,
}

fn default_verdict() -> Verdict {
    Verdict::Safe
}

/// PURE: the single conclusion + its plain-language sentence, from the counts.
/// Precedence: any real divergence (missing/extra/mismatch) → AtRisk; else a
/// truncated or size-only-only or otherwise-not-in_sync scan → Incomplete;
/// else Safe. `cap_hit` / `unresolved` name the partial-scan CAUSE precisely
/// (the remedies are opposite: raise the cap vs re-run the audit).
#[allow(clippy::too_many_arguments)]
pub fn derive_verdict(
    in_sync: bool,
    truncated: bool,
    cap_hit: bool,
    unresolved: u64,
    missing_on_dest: u64,
    orphan_on_dest: u64,
    checksum_mismatch: u64,
    unverifiable: u64,
    matched: u64,
) -> (Verdict, String) {
    let real_diffs = missing_on_dest + orphan_on_dest + checksum_mismatch;
    if real_diffs > 0 {
        let mut parts = Vec::new();
        if missing_on_dest > 0 {
            parts.push(format!(
                "{} missing on destination",
                fmt_count(missing_on_dest)
            ));
        }
        if orphan_on_dest > 0 {
            parts.push(format!(
                "{} extra on destination",
                fmt_count(orphan_on_dest)
            ));
        }
        if checksum_mismatch > 0 {
            parts.push(format!(
                "{} with differing bytes",
                fmt_count(checksum_mismatch)
            ));
        }
        return (
            Verdict::AtRisk,
            format!("The copy has drifted: {}.", parts.join(", ")),
        );
    }
    if in_sync {
        return (
            Verdict::Safe,
            if matched == 1 {
                "The 1 object is present and verified identical.".to_string()
            } else {
                format!(
                    "All {} objects are present and verified identical.",
                    fmt_count(matched)
                )
            },
        );
    }
    // Not in_sync with no real diffs → couldn't fully prove equality. The
    // partial-scan CAUSE matters — "raise the cap" is the wrong remedy for
    // transient read failures and vice versa — so name it precisely.
    let why = if cap_hit {
        "the scan hit the object cap, so completeness isn't proven".to_string()
    } else if unresolved > 0 {
        format!(
            "{} couldn't be read — re-check {} to finish the audit",
            objects(unresolved),
            if unresolved == 1 { "it" } else { "them" }
        )
    } else if truncated {
        "the scan was partial, so completeness isn't proven".to_string()
    } else if unverifiable > 0 {
        "some objects could only be matched by size, not by checksum".to_string()
    } else {
        "equality couldn't be fully proven".to_string()
    };
    (
        Verdict::Incomplete,
        format!("Nothing is missing or different, but {why}."),
    )
}

/// `1234567` → `"1,234,567"`: the counts in a verdict sentence, which the UI
/// shows verbatim.
pub fn fmt_count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `"1 object"` / `"1,000 objects"`.
fn objects(n: u64) -> String {
    format!("{} object{}", fmt_count(n), if n == 1 { "" } else { "s" })
}

/// True when the LITE list entry can't be trusted for parity and a logical
/// resolution (cache or HEAD) is needed: a delta object (lite carries the
/// delta-blob size/etag, not logical) or a delta-ELIGIBLE key (it MIGHT be
/// delta-stored, so the lite size could be the delta size). A non-eligible
/// passthrough object (a `.sha1` sidecar, an image) is stored verbatim — the
/// lite size/etag ARE the truth, so no resolution is needed (the common case).
/// A bucket with `opaque_etag` lists the stored ETag in `md5`: always resolve.
fn needs_logical_resolution(
    engine: &DynEngine,
    bucket: &str,
    key: &str,
    meta: &FileMetadata,
) -> bool {
    meta.is_delta() || engine.is_delta_eligible(bucket, key) || meta.has_opaque_etag()
}

/// True for a small VERBATIM sidecar (`.sha1`/`.sha256`/`.sha512`) that is
/// stored byte-for-byte on every backend — its lite size/etag are authoritative
/// even on S3, so it NEVER needs a logical HEAD. These make up a large fraction
/// of the object count (each artifact ships a checksum sidecar), so skipping
/// their HEADs roughly halves a HEAD-bound S3 parity sweep. Correctness: a
/// sidecar can still be a mismatch (size/etag differ) or an orphan — but those
/// are decided from the lite entry, which is exact for a verbatim object,
/// except in a bucket with `opaque_etag` (its lite `md5` is the stored ETag).
fn is_verbatim_sidecar(engine: &DynEngine, bucket: &str, key: &str, meta: &FileMetadata) -> bool {
    sidecar_is_verbatim(key, engine.is_delta_eligible(bucket, key), meta)
}

/// Pure half of [`is_verbatim_sidecar`].
fn sidecar_is_verbatim(key: &str, delta_eligible: bool, meta: &FileMetadata) -> bool {
    !meta.is_delta()
        && !delta_eligible
        && !meta.has_opaque_etag()
        && (key.ends_with(".sha1") || key.ends_with(".sha256") || key.ends_with(".sha512"))
}

/// Overlay logical (sha256, size, etag) onto the `ObjState` in `map` for `key`.
fn apply_logical(map: &mut BTreeMap<String, ObjState>, map_key: &str, e: &ParityCacheEntry) {
    if let Some(st) = map.get_mut(map_key) {
        st.sha256 = e.sha256.clone();
        st.size = e.size;
        st.etag = e.etag.clone();
        // Overlay the TRUE created_at from the resolving HEAD, replacing the lite
        // list's value (S3 last_modified) so remediation's newer-wins conflict
        // resolution compares real creation times (H49). Keep the existing value
        // if the HEAD didn't carry one.
        if e.created_at.is_some() {
            st.created_at = e.created_at;
        }
        st.multipart_parts = e
            .etag
            .as_deref()
            .and_then(|s| s.rsplit_once('-'))
            .and_then(|(_, n)| n.parse::<u32>().ok());
    }
}

/// A logical-metadata cache entry from a fresh HEAD. `stored_etag` is the
/// CONTENT-VERSION token — the etag of the STORED blob (delta-blob for a delta
/// object, the object etag for passthrough), captured from the lite list at
/// resolve time and stamped here so the next verify can detect an overwrite.
pub(crate) fn cache_entry_from_meta(
    m: &FileMetadata,
    stored_etag: Option<String>,
) -> ParityCacheEntry {
    let sha256 = (!m.file_sha256.is_empty()).then(|| m.file_sha256.clone());
    let etag = m
        .multipart_etag
        .clone()
        .or_else(|| (!m.md5.is_empty()).then(|| m.md5.clone()));
    ParityCacheEntry {
        sha256,
        size: m.file_size,
        etag,
        stored_etag,
        created_at: Some(m.created_at.timestamp_millis()),
    }
}

/// The STORED-blob content-version the lite list recorded for `map_key`. Read
/// from the ObjState BEFORE any logical overlay. This is `stored_version` (the
/// delta-aware token), NOT the logical `etag` — using the logical etag let a
/// re-delta against a rotated reference collide and serve a stale cached size.
fn lite_stored_version(map: &BTreeMap<String, ObjState>, map_key: &str) -> Option<String> {
    map.get(map_key).and_then(|st| st.stored_version.clone())
}

/// A cache hit is only valid when the stored blob hasn't changed since it was
/// cached: the cached `stored_etag` must equal the current lite `stored_etag`.
/// A `None`/`None` pair (no etag either side) is treated as a MISS — we can't
/// prove the object is unchanged, so we re-read rather than risk a stale verdict.
pub(crate) fn cache_hit_fresh(
    cached: &ParityCacheEntry,
    lite_stored_version: &Option<String>,
) -> bool {
    matches!((&cached.stored_etag, lite_stored_version), (Some(a), Some(b)) if a == b)
}

/// Resolve logical metadata for SOURCE keys queued for resolution: parity cache
/// first (HEAD-free, but ONLY when the stored-etag still matches), then a bounded
/// HEAD burst for the misses + the changed objects, persisting fresh results so
/// the next verify is HEAD-free. `source` is keyed by the dest-namespace key.
///
/// Returns the keys left UNRESOLVED by a transient HEAD failure, each with
/// the stored-blob token its listing entry carried — the caller must treat a
/// non-empty list as a partial audit (in_sync=false), since a dropped key
/// can't be compared and would otherwise vanish silently. The token lets a
/// later targeted re-check write a cache row the next verify can use.
#[allow(clippy::too_many_arguments)]
async fn resolve_logical(
    engine: &DynEngine,
    rule: &ReplicationRule,
    bucket: &str,
    src_prefix: &str,
    dst_prefix: &str,
    raw_keys: &[String],
    source: &mut BTreeMap<String, ObjState>,
    failures: Option<&tokio::sync::Mutex<JobsDb>>,
    progress: Option<ReadProgress<'_>>,
    progress_base: u64,
) -> Vec<Unread> {
    if raw_keys.is_empty() {
        return Vec::new();
    }
    let dest_keys: Vec<String> = raw_keys
        .iter()
        .filter_map(|k| rewrite_key(src_prefix, dst_prefix, k).ok())
        .collect();
    let cached = cache_get(failures, &rule.name, ParitySide::Source, &dest_keys).await;
    // Trust a cache hit ONLY if the stored blob is unchanged; else HEAD it.
    let mut miss_raw: Vec<&String> = Vec::new();
    for raw in raw_keys {
        let Ok(dk) = rewrite_key(src_prefix, dst_prefix, raw) else {
            continue;
        };
        let lite = lite_stored_version(source, &dk);
        match cached.get(&dk) {
            Some(e) if cache_hit_fresh(e, &lite) => apply_logical(source, &dk, e),
            _ => miss_raw.push(raw),
        }
    }
    // Cache hits resolve instantly — count them before the burst starts.
    let hits = (raw_keys.len() - miss_raw.len()) as u64;
    if let Some(p) = progress {
        p.reads_done(progress_base + hits).await;
    }
    let fresh = head_burst(engine, bucket, &miss_raw, progress, progress_base + hits).await;
    let mut to_cache: Vec<(String, ParityCacheEntry)> = Vec::new();
    let mut unresolved_keys: Vec<Unread> = Vec::new();
    for (raw, outcome) in fresh {
        let Ok(dk) = rewrite_key(src_prefix, dst_prefix, &raw) else {
            continue;
        };
        match outcome {
            HeadOutcome::Resolved(meta) => {
                let stored = lite_stored_version(source, &dk);
                let e = cache_entry_from_meta(&meta, stored);
                apply_logical(source, &dk, &e);
                to_cache.push((dk, e));
            }
            // Raced delete → drop from the compare (it's genuinely gone).
            HeadOutcome::Gone => {
                source.remove(&dk);
            }
            // Transient HEAD failure → drop from the compare (a false verdict on
            // the untrusted lite size is worse, #16) and RETURN the key so the
            // driver also drops it from the OTHER side — else a one-sided drop
            // becomes a false missing/extra finding (#H5). The count still
            // marks the audit partial (#3).
            HeadOutcome::Unresolved(error) => {
                let lite = lite_stored_version(source, &dk);
                source.remove(&dk);
                unresolved_keys.push((dk, lite, error));
            }
        }
    }
    cache_put(failures, &rule.name, ParitySide::Source, &to_cache).await;
    unresolved_keys
}

/// Dest-side logical resolution: dest is keyed by its own raw key (== cache key).
/// Returns the keys left UNRESOLVED by a transient HEAD (see
/// `resolve_logical`). A non-empty list makes the audit partial.
#[allow(clippy::too_many_arguments)]
async fn resolve_logical_dest(
    engine: &DynEngine,
    rule: &ReplicationRule,
    bucket: &str,
    raw_keys: &[String],
    dest: &mut BTreeMap<String, ObjState>,
    on_source: impl Fn(&str) -> bool,
    failures: Option<&tokio::sync::Mutex<JobsDb>>,
    progress: Option<ReadProgress<'_>>,
    progress_base: u64,
) -> Vec<Unread> {
    if raw_keys.is_empty() {
        return Vec::new();
    }
    // Only a key on BOTH sides uses a cache row. A destination-only key
    // (an orphan) on a backend whose lite list carries no provenance (S3,
    // encrypting) needs its OWNERSHIP from a fresh HEAD, which the cache
    // does not keep: it is HEADed every verify, and its row would be read by
    // nothing. A key on both sides needs only logical facts (ownership
    // shows only for orphans): its row answers this verify and the
    // reconcile walk. Before, a non-authoritative destination bypassed the
    // cache entirely and still wrote a row for every key.
    let lite_authoritative = engine.lite_list_carries_logical_facts(bucket);
    let keys: Vec<String> = raw_keys.iter().filter(|k| on_source(k)).cloned().collect();
    let cached = cache_get(failures, &rule.name, ParitySide::Dest, &keys).await;
    let mut miss: Vec<&String> = Vec::new();
    for k in raw_keys {
        let lite = lite_stored_version(dest, k);
        match cached.get(k) {
            Some(e) if cache_hit_fresh(e, &lite) => apply_logical(dest, k, e),
            _ => miss.push(k),
        }
    }
    // Cache hits resolve instantly — count them before the burst starts.
    let hits = (raw_keys.len() - miss.len()) as u64;
    if let Some(p) = progress {
        p.reads_done(progress_base + hits).await;
    }
    let fresh = head_burst(engine, bucket, &miss, progress, progress_base + hits).await;
    let mut to_cache: Vec<(String, ParityCacheEntry)> = Vec::new();
    let mut unresolved_keys: Vec<Unread> = Vec::new();
    for (k, outcome) in fresh {
        match outcome {
            HeadOutcome::Resolved(meta) => {
                if !lite_authoritative {
                    if let Some(st) = dest.get_mut(&k) {
                        st.owned_by_rule = Some(event_consumer::owned_by_rule(&meta, &rule.name));
                    }
                }
                let stored = lite_stored_version(dest, &k);
                let e = cache_entry_from_meta(&meta, stored);
                apply_logical(dest, &k, &e);
                if on_source(&k) {
                    to_cache.push((k, e));
                }
            }
            HeadOutcome::Gone => {
                dest.remove(&k);
            }
            // Transient HEAD failure → drop and RETURN so the driver also drops
            // it from the source side (#H5: a one-sided drop is a false
            // orphan/missing). Count still marks the audit partial (#3).
            HeadOutcome::Unresolved(error) => {
                let lite = lite_stored_version(dest, &k);
                dest.remove(&k);
                unresolved_keys.push((k, lite, error));
            }
        }
    }
    cache_put(failures, &rule.name, ParitySide::Dest, &to_cache).await;
    unresolved_keys
}

/// A key whose read failed: (destination key, stored version of its listing
/// entry, error text).
type Unread = (String, Option<String>, String);

/// Outcome of one HEAD in the burst. A NotFound is a raced delete (the object
/// is genuinely gone → drop it). A TRANSIENT error (throttle/5xx) must NOT be
/// treated as "resolved to the lite/delta size" — that yields a false
/// ChecksumMismatch. It is surfaced as Unresolved so the caller keeps the key
/// out of the compare rather than emitting a bogus verdict (finding #16).
enum HeadOutcome {
    Resolved(Box<FileMetadata>),
    Gone,
    /// The read failed; the text of its error.
    Unresolved(String),
}

/// Bounded-concurrent HEAD burst (the cache-miss path). Returns per-key
/// outcomes so a transient failure is distinguishable from a raced delete.
/// Flushes running progress (`base` + completed) so the count keeps moving
/// through a long burst instead of freezing at the end-of-listing value.
/// Throttle-abort decision: trip only once the sliding window is FULL and its
/// transient count meets the threshold. Window-not-full never trips (so a short
/// startup burst or a small key set can't abort). Pure for unit testing.
fn throttle_window_tripped(
    window_len: usize,
    transient_count: usize,
    window_cap: usize,
    min_transient: usize,
) -> bool {
    window_len >= window_cap && transient_count >= min_transient
}

async fn head_burst(
    engine: &DynEngine,
    bucket: &str,
    keys: &[&String],
    progress: Option<ReadProgress<'_>>,
    base: u64,
) -> Vec<(String, HeadOutcome)> {
    use futures::stream::StreamExt;
    // FLAT pipeline (was batched-with-barrier): keep N HEADs continuously
    // in flight instead of firing N then waiting for ALL N — the barrier idled
    // the fast HEADs behind the slowest one in every batch, the dominant cost of
    // a slow S3 sweep. Peak concurrency is unchanged (still bounded by N), so the
    // throttle posture that motivated the 50→10 drop (Hetzner Ceph 503 SlowDown,
    // 2026-07-09) is preserved. Two independent backstops remain: the SDK's
    // adaptive rate limiter paces ALL requests after one 503, and the
    // consecutive-transient circuit breaker below aborts a throttled sweep.
    // Default 15 (modestly above 10); env-tunable for cautious prod dialing.
    let concurrency: usize = crate::config::tuning::current().parity_head_concurrency;
    // Abort on a SUSTAINED transient failure RATIO over a sliding window, not a
    // consecutive run: under `buffer_unordered` outcomes arrive out of order, so
    // an occasional lucky Resolved would reset a consecutive counter and let a
    // throttled backend grind on. A windowed ratio (≥ABORT_RATIO transient in the
    // last WINDOW outcomes, once the window is full) catches sustained partial
    // throttling the consecutive signal misses. The SDK adaptive limiter still
    // paces every request after one 503; this is the belt over that suspenders.
    const ABORT_WINDOW: usize = 40;
    const ABORT_TRANSIENT_MIN: usize = 32; // ≥80% of the window transient → abort
    const FLUSH_EVERY_N_HEADS: usize = 500;
    let owned: Vec<String> = keys.iter().map(|k| (*k).clone()).collect();
    let mut out: Vec<(String, HeadOutcome)> = Vec::with_capacity(owned.len());

    let mut stream = futures::stream::iter(owned.iter().cloned().map(|key| async move {
        let outcome = match engine.head(bucket, &key).await {
            Ok(m) => HeadOutcome::Resolved(Box::new(m)),
            // Only a missing OBJECT is "gone". A missing bucket or any other
            // failure is unresolved, so both sides drop the key (#H5).
            Err(e) if e.is_not_found() => HeadOutcome::Gone,
            Err(e) => HeadOutcome::Unresolved(e.to_string()),
        };
        (key, outcome)
    }))
    .buffer_unordered(concurrency);

    let mut window: std::collections::VecDeque<bool> = std::collections::VecDeque::new();
    let mut window_transient = 0usize;
    let mut aborted = false;
    while let Some((key, outcome)) = stream.next().await {
        let is_transient = matches!(outcome, HeadOutcome::Unresolved(_));
        window.push_back(is_transient);
        if is_transient {
            window_transient += 1;
        }
        if window.len() > ABORT_WINDOW && window.pop_front() == Some(true) {
            window_transient -= 1;
        }
        out.push((key, outcome));
        // Only judge once the window is full, so a short burst at the very start
        // can't trip it (and a small key set never trips at all).
        if throttle_window_tripped(
            window.len(),
            window_transient,
            ABORT_WINDOW,
            ABORT_TRANSIENT_MIN,
        ) {
            aborted = true;
            break;
        }
        if let Some(p) = progress {
            if out.len().is_multiple_of(FLUSH_EVERY_N_HEADS) {
                p.reads_done(base + out.len() as u64).await;
            }
        }
    }
    // Dropping `stream` cancels the in-flight HEADs. Mark every not-yet-resolved
    // key Unresolved so the audit reports honest partial coverage (a throttled
    // backend is never counted as a mismatch) rather than grinding on.
    if aborted {
        drop(stream);
        let done: std::collections::HashSet<String> = out.iter().map(|(k, _)| k.clone()).collect();
        let leftover = owned.len() - out.len();
        tracing::warn!(
            "parity resolve on {bucket}: ≥{ABORT_TRANSIENT_MIN}/{ABORT_WINDOW} recent HEADs failed \
             transiently — marking the remaining {leftover} keys unresolved (partial audit) \
             instead of grinding a throttled backend"
        );
        for k in &owned {
            if !done.contains(k) {
                out.push((
                    k.clone(),
                    HeadOutcome::Unresolved(
                        "not read: the audit stopped reading this backend after most \
                         recent reads failed"
                            .to_string(),
                    ),
                ));
            }
        }
    }
    out
}

/// Rows one hold of the jobs DB lock reads, writes or deletes at most.
/// Every client PUT and DELETE awaits that lock (its event append), so a
/// verify of 140k objects in one transaction stalled them all.
pub(crate) const PARITY_DB_CHUNK: usize = 1000;

pub(crate) async fn cache_get(
    failures: Option<&tokio::sync::Mutex<JobsDb>>,
    rule: &str,
    side: ParitySide,
    keys: &[String],
) -> HashMap<String, ParityCacheEntry> {
    let Some(mutex) = failures else {
        return HashMap::new();
    };
    let mut out = HashMap::new();
    for chunk in keys.chunks(PARITY_DB_CHUNK) {
        let refs: Vec<&str> = chunk.iter().map(|s| s.as_str()).collect();
        let db = mutex.lock().await;
        out.extend(
            db.parity_cache_get_many(rule, side, &refs)
                .unwrap_or_default(),
        );
    }
    out
}

pub(crate) async fn cache_put(
    failures: Option<&tokio::sync::Mutex<JobsDb>>,
    rule: &str,
    side: ParitySide,
    entries: &[(String, ParityCacheEntry)],
) {
    let Some(mutex) = failures else {
        return;
    };
    let now = super::current_unix_seconds();
    for chunk in entries.chunks(PARITY_DB_CHUNK) {
        let mut db = mutex.lock().await;
        if let Err(e) = db.parity_cache_put_many(rule, side, chunk, now) {
            warn!("parity cache write failed for rule '{rule}': {e}");
            return;
        }
    }
}

/// Async driver: list both sides, diff, build the outcome.
///
/// SOURCE is filtered through `should_replicate` so the audit covers
/// EXACTLY what replication acts on; each source key is rewritten into the
/// dest namespace. DEST is listed with the same marker/internal skip and
/// the same filters, applied to the source key that each dest key mirrors
/// (`dest_key_in_scope`): an object outside them is not the rule's. Caps total scanned at `MAX_PARITY_OBJECTS`; `truncated=true`
/// rather than hang for huge buckets.
/// Paginate one bucket+prefix, feeding each object to `keep` (which inserts,
/// or skips it). Caps at `max` VISITED objects: a cap on the kept ones let a
/// rule whose globs keep few keys list the whole bucket whatever the cap
/// said. Returns `Ok((truncated, visited))`.
#[allow(clippy::too_many_arguments)]
async fn scan_prefix(
    engine: &DynEngine,
    bucket: &str,
    prefix: &str,
    max: usize,
    progress: Option<&ParityProgress<'_>>,
    // Objects scanned on the OTHER side already — so the reported running total
    // is cumulative across both side-scans, not reset per side.
    base_scanned: usize,
    keep: impl FnMut(&str, &FileMetadata) -> Result<bool, String>,
) -> Result<(bool, usize), String> {
    use crate::jobs::{ObjectWalk, OnBudget, Stop};
    let mut step = SideScan {
        engine,
        bucket,
        prefix,
        max,
        progress,
        base_scanned,
        seen: 0,
        page_idx: 0,
        last_flush: None,
        keep,
    };
    let name = format!("verify {bucket}/{prefix}");
    let ended = ObjectWalk::new(&name, OnBudget::Report)
        .run(&mut step)
        .await;
    // Final report for this side so the dest scan starts from the right base.
    if let Some(p) = progress {
        p.flush_scanned((base_scanned + step.seen) as u64).await;
    }
    match ended {
        Ok(end) => Ok((end.budget_spent, step.seen)),
        Err(Stop::Deferred(why)) if why == SCAN_CAP => Ok((true, step.seen)),
        Err(Stop::Failed(e) | Stop::FailedTransient(e)) => Err(e),
        Err(Stop::Deferred(why)) => Err(why),
        // The job reads the reason from the run's Control.
        Err(_) => Err(CANCELLED.to_string()),
    }
}

/// The stop of a side scan that reached its object cap: the scan is truncated, not failed.
const SCAN_CAP: &str = "the verify object cap is reached";

/// One side of a Verify as a [`crate::jobs::WalkStep`]: a LITE listing
/// (no per-object HEAD), each object fed to `keep`, at most `max` visited.
struct SideScan<'a, K> {
    engine: &'a DynEngine,
    bucket: &'a str,
    prefix: &'a str,
    max: usize,
    progress: Option<&'a ParityProgress<'a>>,
    base_scanned: usize,
    seen: usize,
    page_idx: usize,
    last_flush: Option<std::time::Instant>,
    keep: K,
}

impl<K> crate::jobs::WalkStep for SideScan<'_, K>
where
    K: FnMut(&str, &FileMetadata) -> Result<bool, String>,
{
    type Item = (String, FileMetadata);
    type Done = ();

    async fn begin_page(&mut self) -> Result<(), crate::jobs::Stop> {
        use crate::jobs::Stop;
        // More pages, and the cap is reached: stop before listing them.
        if self.seen >= self.max {
            return Err(Stop::Deferred(SCAN_CAP.into()));
        }
        if let Some(p) = self.progress {
            // Stop check every page: the run's Control, no DB read.
            if let Some(stop) = p.stop_now() {
                return Err(stop);
            }
            let stall = crate::maintenance::paged::object_stall_ms();
            if stall > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(stall)).await;
            }
            // A throttled progress write: after N pages or 250 ms, whichever comes first.
            let elapsed_ms = self
                .last_flush
                .map(|t| t.elapsed().as_millis() as u64)
                .unwrap_or(u64::MAX);
            if should_flush_now(
                self.page_idx as u64,
                PROGRESS_FLUSH_EVERY_N_PAGES as u64,
                elapsed_ms,
                PROGRESS_FLUSH_MIN_INTERVAL_MS,
            ) {
                p.flush_scanned((self.base_scanned + self.seen) as u64)
                    .await;
                self.last_flush = Some(std::time::Instant::now());
            }
        }
        self.page_idx += 1;
        Ok(())
    }

    async fn list(
        &mut self,
        token: Option<&str>,
    ) -> Result<crate::jobs::Page<Self::Item>, crate::jobs::ListError> {
        // Logical metadata of delta/eligible keys is resolved afterwards (cache, then HEAD).
        let page = self
            .engine
            .list_objects(self.bucket, self.prefix, None, PAGE_SIZE, token, false)
            .await
            .map_err(|e| {
                crate::jobs::ListError::engine(
                    &format!("list {}/{} page failed", self.bucket, self.prefix),
                    &e,
                )
            })?;
        Ok(crate::jobs::Page {
            items: page.objects,
            is_truncated: page.is_truncated,
            next_token: page.next_continuation_token,
        })
    }

    async fn save(&mut self, _token: Option<&str>) -> Result<(), crate::jobs::Stop> {
        Ok(())
    }

    async fn object(&self, _item: &Self::Item) -> Self::Done {}

    fn unfinished(_: &Self::Done) -> Option<String> {
        None
    }

    async fn settle(&mut self, item: &Self::Item, _done: ()) -> Result<(), crate::jobs::Stop> {
        if self.seen >= self.max {
            return Err(crate::jobs::Stop::Deferred(SCAN_CAP.into()));
        }
        self.seen += 1;
        (self.keep)(&item.0, &item.1)
            .map(|_| ())
            .map_err(|e| match e.as_str() {
                CANCELLED => crate::jobs::Stop::Cancelled,
                _ => crate::jobs::Stop::Failed(e),
            })
    }
}

/// Evict cache rows that no verify and no walk will read: objects deleted
/// since the last scan, and destination-only keys. Each side is pruned
/// after its own COMPLETE scan (a capped scan did not see every key, so it
/// cannot tell deleted from unscanned); the destination side needs the
/// source scan too, since it keeps only keys on both sides. The keys a HEAD
/// left unresolved keep their rows (one transient error used to skip the
/// whole prune, so on a flaky backend the rows of deleted objects piled
/// up). At most [`PARITY_DB_CHUNK`] rows per hold of the DB lock, and the
/// freed pages go back to the disk. Best-effort (logs on error).
async fn prune_parity_cache(
    rule: &ReplicationRule,
    failures: Option<&tokio::sync::Mutex<JobsDb>>,
    src_complete: bool,
    dst_complete: bool,
    source: &BTreeMap<String, ObjState>,
    dest: &BTreeMap<String, ObjState>,
    unresolved: &[String],
) {
    let Some(mutex) = failures else { return };
    let unresolved = unresolved.iter().map(String::as_str);
    if src_complete {
        let keep: std::collections::HashSet<&str> = source
            .keys()
            .map(String::as_str)
            .chain(unresolved.clone())
            .collect();
        prune_side(mutex, &rule.name, ParitySide::Source, &keep).await;
    }
    if src_complete && dst_complete {
        let keep: std::collections::HashSet<&str> = dest
            .keys()
            .filter(|k| source.contains_key(*k))
            .map(String::as_str)
            .chain(unresolved)
            .collect();
        prune_side(mutex, &rule.name, ParitySide::Dest, &keep).await;
    }
}

/// Delete `rule`'s rows on `side` whose key is not in `keep`, a page of
/// keys at a time.
async fn prune_side(
    mutex: &tokio::sync::Mutex<JobsDb>,
    rule: &str,
    side: ParitySide,
    keep: &std::collections::HashSet<&str>,
) {
    let mut after: Option<String> = None;
    loop {
        let page = {
            let db = mutex.lock().await;
            db.parity_cache_keys_after(rule, side, after.as_deref(), PARITY_DB_CHUNK)
        };
        let page = match page {
            Ok(p) => p,
            Err(e) => {
                warn!("parity cache prune failed for rule '{rule}': {e}");
                return;
            }
        };
        let stale: Vec<&str> = page
            .iter()
            .map(String::as_str)
            .filter(|k| !keep.contains(k))
            .collect();
        if !stale.is_empty() {
            let mut db = mutex.lock().await;
            if let Err(e) = db.parity_cache_delete(rule, side, &stale) {
                warn!("parity cache prune failed for rule '{rule}': {e}");
                return;
            }
        }
        if page.len() < PARITY_DB_CHUNK {
            return;
        }
        after = page.last().cloned();
    }
}

/// Audit a replication rule's parity: scan both sides (lite list), resolve
/// logical metadata for delta-eligible keys (cache-first, bounded HEAD burst),
/// diff, and annotate the sample findings. Phases in body:
///   1. scan SOURCE prefix → `source` map + `src_needs_logical`
///   2. scan DEST prefix → `dest` map + `dst_needs_logical` (+ provisional ownership)
///   3. prune the needs-logical sets to the keys where a HEAD changes the verdict
///   4. resolve logical metadata (HEAD burst) → unresolved count feeds `truncated`
///   5. prune stale cache, diff, annotate → `ParityOutcome`
pub async fn parity_audit(
    engine: &DynEngine,
    rule: &ReplicationRule,
    max_objects: usize,
    failures: Option<&tokio::sync::Mutex<JobsDb>>,
    progress: Option<ParityProgress<'_>>,
) -> Result<ParityOutcome, String> {
    let progress = progress.as_ref();
    let selector = rule_selector(rule).map_err(|e| e.to_string())?;
    let source_prefix = normalize_prefix(&rule.source.prefix);
    let dest_prefix = normalize_prefix(&rule.destination.prefix);

    let mut source: BTreeMap<String, ObjState> = BTreeMap::new();
    let mut dest: BTreeMap<String, ObjState> = BTreeMap::new();
    // Reverse map dest-key → raw source-key, so the failure-ledger join (keyed
    // by the worker's raw source_key) can be looked up from a dest-namespace
    // finding even when source.prefix != destination.prefix.
    let mut dest_to_source: HashMap<String, String> = HashMap::new();
    // Delta-eligible keys whose logical metadata wasn't in the lite list — these
    // need a HEAD (unless the parity cache already has them). Collected per side
    // as (storage_key, map_key) so we can write the resolved ObjState back.
    let mut src_needs_logical: Vec<String> = Vec::new();
    let mut dst_needs_logical: Vec<String> = Vec::new();

    // Each side gets its OWN budget (capped at max_objects) so a balanced large
    // mirror isn't spuriously truncated and a big source can't starve the dest
    // scan into emitting false 'missing' findings.
    //
    // LITE list (metadata=false) — no per-object HEAD. For delta objects the
    // lite list carries the DELTA-blob size/etag (not logical), so those keys
    // are queued for logical resolution (cache first, HEAD only on a miss).
    // On a SOURCE whose lite list is untrustworthy (encrypting/S3 → ciphertext
    // size/etag), EVERY key must be HEAD-resolved for a correct compare — the
    // symmetric guard to the dest side (finding #5 was one-directional).
    // ── Regime classification (cheap config read, no I/O) ──
    // PureMirror ⇒ both lite lists carry logical facts ⇒ compare directly,
    // ZERO HEADs. Transforming ⇒ logical facts need cache/HEAD resolution.
    let src_lite_authoritative = engine.lite_list_carries_logical_facts(&rule.source.bucket);
    let dest_lite_authoritative = engine.lite_list_carries_logical_facts(&rule.destination.bucket);
    let regime = classify_regime(src_lite_authoritative, dest_lite_authoritative);
    let pure_mirror = regime == Regime::PureMirror;

    // ── Phase 1: scan SOURCE prefix ──
    if let Some(p) = progress {
        p.set_phase(ParityPhase::ListingSource, p.estimate.0).await;
    }
    let (src_truncated, _src_seen) = scan_prefix(
        engine,
        &rule.source.bucket,
        &source_prefix,
        max_objects,
        progress,
        0,
        |key, meta| {
            // dest_meta=None here → this is purely the glob/eligibility filter
            // ("would this key replicate at all"); the conflict policy is
            // irrelevant because every policy copies a missing destination.
            if !matches!(
                should_replicate(key, meta, None, ConflictPolicy::NewerWins, false, &selector),
                Decision::Copy { .. }
            ) {
                return Ok(false);
            }
            let dest_key = rewrite_key(&rule.source.prefix, &rule.destination.prefix, key)
                .map_err(|e| e.to_string())?;
            dest_to_source.insert(dest_key.clone(), key.to_string());
            // PureMirror skips resolution: the lite entry already carries the
            // logical sha/size/etag (filesystem xattr), so the compare is direct.
            // A verbatim sidecar (.sha1/.sha256/.sha512) is exact from the lite
            // list on ANY backend — skip its HEAD even when the list isn't
            // otherwise authoritative (the S3 sweep's biggest avoidable cost).
            if !pure_mirror
                && !is_verbatim_sidecar(engine, &rule.source.bucket, key, meta)
                && (!src_lite_authoritative
                    || needs_logical_resolution(engine, &rule.source.bucket, key, meta))
            {
                src_needs_logical.push(key.to_string());
            }
            source.insert(dest_key, ObjState::from_metadata(meta));
            Ok(true)
        },
    )
    .await?;

    // On a backend whose lite list carries neither user_metadata (ownership)
    // nor plaintext size/etag (S3, or an actively-encrypting wrapper), EVERY
    // dest key must be HEAD-resolved: the lite entry can't be trusted for the
    // orphan-ownership check (#4) or the size/etag compare (#5).
    // ── Phase 2: scan DEST prefix ──
    if let Some(p) = progress {
        p.set_phase(ParityPhase::ListingDestination, p.estimate.1)
            .await;
    }
    let (dst_truncated, _dst_seen) = scan_prefix(
        engine,
        &rule.destination.bucket,
        &dest_prefix,
        max_objects,
        progress,
        0,
        |key, meta| {
            // A destination key outside the rule's filters (or no client
            // object) is not the rule's: no run copies or deletes it.
            if !dest_key_in_scope(rule, &selector, key) {
                return Ok(false);
            }
            let mut st = ObjState::from_metadata(meta);
            // Ownership from the lite entry is authoritative ONLY when the
            // backend surfaces user_metadata in lists; otherwise it is
            // provisional (default not-owned) and overlaid from the HEAD.
            st.owned_by_rule = if dest_lite_authoritative {
                Some(event_consumer::owned_by_rule(meta, &rule.name))
            } else {
                Some(false)
            };
            // Skip the HEAD for a verbatim sidecar: its size/etag are exact from
            // the lite list, and ownership no longer gates deletes (faithful
            // mirror deletes any source-absent key regardless of provenance), so
            // the ownership overlay a HEAD would provide changes no verdict.
            if !pure_mirror
                && !is_verbatim_sidecar(engine, &rule.destination.bucket, key, meta)
                && (!dest_lite_authoritative
                    || needs_logical_resolution(engine, &rule.destination.bucket, key, meta))
            {
                dst_needs_logical.push(key.to_string());
            }
            dest.insert(key.to_string(), st);
            Ok(true)
        },
    )
    .await?;

    // Logical metadata (real size/etag via HEAD) only changes the verdict for a
    // key that exists on BOTH sides (match vs mismatch). A source key MISSING on
    // the destination is "missing" regardless of its logical size — HEADing it is
    // pure waste. So scope the source HEAD-burst to the intersection with the
    // dest key set. This is what makes a verify against an empty/sparse dest fast:
    // every source key is trivially missing, so zero source HEADs are issued.
    // ── Phase 3: prune needs-logical to keys where a HEAD changes the verdict ──
    src_needs_logical.retain(|raw| {
        match rewrite_key(&rule.source.prefix, &rule.destination.prefix, raw) {
            Ok(dk) => dest.contains_key(&dk),
            Err(_) => false,
        }
    });
    // Symmetric: a dest ORPHAN (not on source) is "extra on dest" regardless of
    // its logical SIZE, so it needs no size-HEAD. BUT when the lite list can't
    // carry ownership (S3/encrypting dest), an orphan is exactly the key whose
    // OWNERSHIP must be HEAD-resolved (delete-safety) — keep those.
    dst_needs_logical.retain(|dk| source.contains_key(dk) || !dest_lite_authoritative);

    // The `reading` phase counts OBJECTS: a key read on both sides is one
    // object, two reads (see `ReadProgress`).
    let reads = (src_needs_logical.len() + dst_needs_logical.len()) as u64;
    let objects_to_read = {
        let mut keys: std::collections::HashSet<&str> =
            dst_needs_logical.iter().map(String::as_str).collect();
        let src_dest_keys: Vec<String> = src_needs_logical
            .iter()
            .filter_map(|raw| rewrite_key(&rule.source.prefix, &rule.destination.prefix, raw).ok())
            .collect();
        keys.extend(src_dest_keys.iter().map(String::as_str));
        keys.len() as u64
    };
    let read_progress = progress.map(|p| ReadProgress {
        p,
        objects: objects_to_read,
        reads,
    });
    if let Some(p) = progress {
        if reads > 0 {
            p.set_phase(ParityPhase::Reading, objects_to_read).await;
        }
    }

    // Resolve logical metadata for the delta-eligible keys: parity cache first
    // (HEAD-free — the win), then a bounded HEAD burst for the misses, writing
    // results back into the cache so the NEXT verify is HEAD-free too.
    // The HEAD-burst tail can be the slow part on a cold cache, so honour a
    // cancel at each resolve boundary (the per-page check above only covers
    // listing).
    // ── Phase 4: resolve logical metadata (cache-first, bounded HEAD burst) ──
    if let Some(p) = progress {
        p.check_cancel().await?;
    }
    let src_unresolved_keys = resolve_logical(
        engine,
        rule,
        &rule.source.bucket,
        &rule.source.prefix,
        &rule.destination.prefix,
        &src_needs_logical,
        &mut source,
        failures,
        read_progress,
        0,
    )
    .await;
    if let Some(p) = progress {
        p.check_cancel().await?;
    }
    let dst_unresolved_keys = resolve_logical_dest(
        engine,
        rule,
        &rule.destination.bucket,
        &dst_needs_logical,
        &mut dest,
        |k| source.contains_key(k),
        failures,
        read_progress,
        src_needs_logical.len() as u64,
    )
    .await;

    // A key left unresolved on EITHER side must be dropped from BOTH maps
    // before the diff, or the merge-walk reports it as a false missing/orphan
    // (it exists on both, one side just couldn't HEAD it). #H5.
    // Keep each dropped key with BOTH sides' listing tokens (one side's came
    // back from its resolve, the other side's is still in its map), so a
    // targeted re-check can compare it later and write usable cache rows.
    // dest key → (source version, destination version, read error).
    type Dropped = (Option<String>, Option<String>, Option<String>);
    let mut dropped: BTreeMap<String, Dropped> = BTreeMap::new();
    for (k, v, err) in &src_unresolved_keys {
        let e = dropped.entry(k.clone()).or_default();
        e.0 = v.clone();
        e.2 = Some(format!("source: {err}"));
    }
    for (k, v, err) in &dst_unresolved_keys {
        let e = dropped.entry(k.clone()).or_default();
        e.1 = v.clone();
        e.2.get_or_insert_with(|| format!("destination: {err}"));
    }
    for (k, (src_v, dst_v, _)) in dropped.iter_mut() {
        if let Some(st) = source.remove(k) {
            *src_v = st.stored_version;
        }
        if let Some(st) = dest.remove(k) {
            *dst_v = st.stored_version;
        }
    }

    // Everything read — land the counter exactly on the denominator.
    if let Some(rp) = read_progress {
        if reads > 0 {
            rp.reads_done(reads).await;
        }
    }
    if let Some(p) = progress {
        p.set_phase(ParityPhase::Comparing, 0).await;
    }

    // A transient HEAD that left a key unresolved means the audit couldn't see
    // every object — treat it as truncated (partial) so it never reports a
    // false in_sync off keys that were silently dropped from the compare.
    // `cap_hit` vs `unresolved` are carried SEPARATELY into the outcome: the
    // UI must never tell the operator to raise the object cap when the real
    // cause was transient read failures (and vice versa).
    // One key per object: a key whose HEAD failed on both sides counts once.
    let unresolved = dropped.len() as u64;
    let cap_hit = src_truncated || dst_truncated;
    let truncated = cap_hit || unresolved > 0;

    if truncated {
        warn!(
            "parity audit for rule '{}' is partial (scan cap {} objects, {} unresolved HEADs)",
            rule.name, max_objects, unresolved
        );
    }

    // Phase 5: prune stale cache rows, then diff + annotate into the outcome.
    let unresolved_keys: Vec<String> = dropped.keys().cloned().collect();
    prune_parity_cache(
        rule,
        failures,
        !src_truncated,
        !dst_truncated,
        &source,
        &dest,
        &unresolved_keys,
    )
    .await;

    let source_objects = source.len() as u64;
    let dest_objects = dest.len() as u64;
    let mut diff = diff_parity(&source, &dest);

    let in_sync = !truncated
        && diff.missing_on_dest == 0
        && diff.orphan_on_dest == 0
        && diff.checksum_mismatch == 0
        && diff.unverifiable == 0;

    // Annotate the bounded samples (≤300 keys) with the causal model. The
    // ledger join is one small `IN (…)` query over exactly those keys; empty
    // when no jobs DB was passed (still a correct, ledger-less diagnosis).
    // The ledger is keyed by the worker's RAW SOURCE key, but findings carry
    // dest-namespace keys — invert via dest_to_source so the join hits when
    // source.prefix != destination.prefix (orphans have no source key → skip).
    let sample_keys: Vec<&str> = diff
        .missing_samples
        .iter()
        .chain(&diff.orphan_samples)
        .chain(&diff.mismatch_samples)
        .filter_map(|f| dest_to_source.get(&f.key))
        .map(|s| s.as_str())
        .collect();
    // Lock the DB ONLY here, for the synchronous ledger query — never across
    // the listing awaits above (a `&JobsDb` is `!Send`, so holding one across
    // an await would make this future non-`Send` and unusable as a handler).
    let ledger: HashMap<String, ObjectFailure> = match failures {
        Some(mutex) => {
            let db = mutex.lock().await;
            db.replication_object_failures_for_keys(&rule.name, &sample_keys)
                .unwrap_or_default()
        }
        None => HashMap::new(),
    };
    annotate_findings(
        &mut diff,
        &source,
        &dest,
        rule.conflict,
        rule.replicate_deletes,
        &ledger,
        &dest_to_source,
    );
    let actionable = fold_actionable(&diff);

    let (verdict, verdict_summary) = derive_verdict(
        in_sync,
        truncated,
        cap_hit,
        unresolved,
        diff.missing_on_dest,
        diff.orphan_on_dest,
        diff.checksum_mismatch,
        diff.unverifiable,
        diff.matched,
    );

    let unresolved_list: Vec<UnresolvedKey> = dropped
        .into_iter()
        .take(UNRESOLVED_KEYS_CAP)
        .map(
            |(dest_key, (source_version, dest_version, error))| UnresolvedKey {
                source_key: dest_to_source.get(&dest_key).cloned(),
                dest_key,
                source_version,
                dest_version,
                error,
            },
        )
        .collect();

    Ok(ParityOutcome {
        rule_name: rule.name.clone(),
        source_bucket: rule.source.bucket.clone(),
        dest_bucket: rule.destination.bucket.clone(),
        source_objects,
        dest_objects,
        matched: diff.matched,
        missing_on_dest: diff.missing_on_dest,
        orphan_on_dest: diff.orphan_on_dest,
        checksum_mismatch: diff.checksum_mismatch,
        unverifiable: diff.unverifiable,
        truncated,
        cap_hit,
        unresolved,
        unresolved_keys_capped: unresolved > unresolved_list.len() as u64,
        unresolved_keys: unresolved_list,
        rechecked_at: None,
        in_sync,
        scanned_at: super::current_unix_seconds(),
        regime,
        conflict_policy: rule.conflict,
        replicate_deletes: rule.replicate_deletes,
        actionable,
        missing_samples: diff.missing_samples,
        orphan_samples: diff.orphan_samples,
        mismatch_samples: diff.mismatch_samples,
        verdict,
        verdict_summary,
    })
}

/// Re-read only the objects the last audit could not read, and fold the
/// answer into that audit's outcome (see [`merge_recheck`]). Lists nothing:
/// it HEADs each kept key on the source and on the destination, with the same
/// bounded HEAD burst (concurrency, throttle abort) the audit uses, and writes
/// the same parity-cache rows, stamped with the listing tokens the audit kept.
/// An object whose read fails again stays in the unresolved list.
pub async fn parity_recheck_unresolved(
    engine: &DynEngine,
    rule: &ReplicationRule,
    prev: &ParityOutcome,
    failures: Option<&tokio::sync::Mutex<JobsDb>>,
    progress: Option<ParityProgress<'_>>,
) -> Result<ParityOutcome, String> {
    let progress = progress.as_ref();
    let entries = &prev.unresolved_keys;
    if entries.is_empty() {
        return Err("the last audit kept no unread objects to re-check".to_string());
    }
    let src_keys: Vec<&String> = entries
        .iter()
        .filter_map(|e| e.source_key.as_ref())
        .collect();
    let dst_keys: Vec<&String> = entries.iter().map(|e| &e.dest_key).collect();
    let reads = (src_keys.len() + dst_keys.len()) as u64;
    let read_progress = progress.map(|p| ReadProgress {
        p,
        objects: entries.len() as u64,
        reads,
    });
    if let Some(p) = progress {
        p.set_phase(ParityPhase::Reading, entries.len() as u64)
            .await;
        p.check_cancel().await?;
    }
    let src_reads: HashMap<String, HeadOutcome> =
        head_burst(engine, &rule.source.bucket, &src_keys, read_progress, 0)
            .await
            .into_iter()
            .collect();
    if let Some(p) = progress {
        p.check_cancel().await?;
    }
    let dst_reads: HashMap<String, HeadOutcome> = head_burst(
        engine,
        &rule.destination.bucket,
        &dst_keys,
        read_progress,
        src_keys.len() as u64,
    )
    .await
    .into_iter()
    .collect();
    if let Some(rp) = read_progress {
        rp.reads_done(reads).await;
    }
    if let Some(p) = progress {
        p.set_phase(ParityPhase::Comparing, 0).await;
    }

    // `Some(None)`: the object is absent on that side. `None`: still unread.
    fn read(o: Option<&HeadOutcome>) -> Option<Option<&FileMetadata>> {
        match o {
            Some(HeadOutcome::Resolved(m)) => Some(Some(m)),
            Some(HeadOutcome::Gone) => Some(None),
            Some(HeadOutcome::Unresolved(_)) | None => None,
        }
    }
    // The error of a read that failed again, for the kept entry.
    fn read_error(side: &str, o: Option<&HeadOutcome>) -> Option<String> {
        match o {
            Some(HeadOutcome::Unresolved(e)) => Some(format!("{side}: {e}")),
            _ => None,
        }
    }
    let mut source: BTreeMap<String, ObjState> = BTreeMap::new();
    let mut dest: BTreeMap<String, ObjState> = BTreeMap::new();
    let mut dest_to_source: HashMap<String, String> = HashMap::new();
    let mut still: Vec<UnresolvedKey> = Vec::new();
    let mut settled = 0u64;
    let mut src_rows: Vec<(String, ParityCacheEntry)> = Vec::new();
    let mut dst_rows: Vec<(String, ParityCacheEntry)> = Vec::new();
    for e in entries {
        let src = match &e.source_key {
            None => Some(None),
            Some(sk) => read(src_reads.get(sk)),
        };
        let dst = read(dst_reads.get(&e.dest_key));
        let (Some(src), Some(dst)) = (src, dst) else {
            let mut kept = e.clone();
            let src_err = e
                .source_key
                .as_ref()
                .and_then(|sk| read_error("source", src_reads.get(sk)));
            if let Some(err) =
                src_err.or_else(|| read_error("destination", dst_reads.get(&e.dest_key)))
            {
                kept.error = Some(err);
            }
            still.push(kept);
            continue;
        };
        settled += 1;
        let dk = &e.dest_key;
        if let Some(sk) = &e.source_key {
            dest_to_source.insert(dk.clone(), sk.clone());
        }
        let on_source = src.is_some();
        if let Some(m) = src {
            src_rows.push((
                dk.clone(),
                cache_entry_from_meta(m, e.source_version.clone()),
            ));
            source.insert(dk.clone(), ObjState::from_metadata(m));
        }
        if let Some(m) = dst {
            // A HEAD carries the user metadata, so ownership is exact here.
            let mut st = ObjState::from_metadata(m);
            st.owned_by_rule = Some(event_consumer::owned_by_rule(m, &rule.name));
            // The audit keeps rows only for keys on both sides (see
            // `resolve_logical_dest`).
            if on_source {
                dst_rows.push((dk.clone(), cache_entry_from_meta(m, e.dest_version.clone())));
            }
            dest.insert(dk.clone(), st);
        }
    }
    cache_put(failures, &rule.name, ParitySide::Source, &src_rows).await;
    cache_put(failures, &rule.name, ParitySide::Dest, &dst_rows).await;

    let mut diff = diff_parity(&source, &dest);
    let sample_keys: Vec<&str> = diff
        .missing_samples
        .iter()
        .chain(&diff.orphan_samples)
        .chain(&diff.mismatch_samples)
        .filter_map(|f| dest_to_source.get(&f.key))
        .map(String::as_str)
        .collect();
    let ledger: HashMap<String, ObjectFailure> = match failures {
        Some(mutex) => {
            let db = mutex.lock().await;
            db.replication_object_failures_for_keys(&rule.name, &sample_keys)
                .unwrap_or_default()
        }
        None => HashMap::new(),
    };
    annotate_findings(
        &mut diff,
        &source,
        &dest,
        rule.conflict,
        rule.replicate_deletes,
        &ledger,
        &dest_to_source,
    );
    Ok(merge_recheck(
        prev,
        RecheckResult {
            settled,
            still_unresolved: still,
            source_present: source.len() as u64,
            dest_present: dest.len() as u64,
            diff,
            rechecked_at: super::current_unix_seconds(),
        },
    ))
}

/// What a targeted re-check found, ready to fold into the outcome it re-checked.
#[derive(Debug, Clone)]
pub struct RecheckResult {
    /// Objects read on every side they need (present or absent).
    pub settled: u64,
    /// Objects whose read failed again — they stay unresolved.
    pub still_unresolved: Vec<UnresolvedKey>,
    /// Settled objects present on the source / on the destination.
    pub source_present: u64,
    pub dest_present: u64,
    /// The annotated diff of the settled objects only.
    pub diff: ParityDiff,
    pub rechecked_at: i64,
}

/// PURE: fold a re-check into the outcome it re-checked. Settled objects
/// move into the counts and the (capped) samples; objects still unread stay
/// in the list, and the objects the capped list never named stay counted.
/// `cap_hit` and `scanned_at` do not change. `truncated`, `in_sync`,
/// `actionable` and the verdict are derived again by the same rules the
/// audit uses.
pub fn merge_recheck(prev: &ParityOutcome, r: RecheckResult) -> ParityOutcome {
    let mut o = prev.clone();
    let d = r.diff;
    o.source_objects += r.source_present;
    o.dest_objects += r.dest_present;
    o.matched += d.matched;
    o.missing_on_dest += d.missing_on_dest;
    o.orphan_on_dest += d.orphan_on_dest;
    o.checksum_mismatch += d.checksum_mismatch;
    o.unverifiable += d.unverifiable;
    for f in d.missing_samples {
        push_capped(&mut o.missing_samples, f);
    }
    for f in d.orphan_samples {
        push_capped(&mut o.orphan_samples, f);
    }
    for f in d.mismatch_samples {
        push_capped(&mut o.mismatch_samples, f);
    }
    o.unresolved = prev.unresolved.saturating_sub(r.settled);
    o.unresolved_keys = r.still_unresolved;
    o.unresolved_keys_capped = o.unresolved > o.unresolved_keys.len() as u64;
    o.truncated = o.cap_hit || o.unresolved > 0;
    o.in_sync = !o.truncated
        && o.missing_on_dest == 0
        && o.orphan_on_dest == 0
        && o.checksum_mismatch == 0
        && o.unverifiable == 0;
    o.actionable = fold_actionable(&ParityDiff {
        missing_samples: o.missing_samples.clone(),
        orphan_samples: o.orphan_samples.clone(),
        mismatch_samples: o.mismatch_samples.clone(),
        ..ParityDiff::default()
    });
    let (verdict, summary) = derive_verdict(
        o.in_sync,
        o.truncated,
        o.cap_hit,
        o.unresolved,
        o.missing_on_dest,
        o.orphan_on_dest,
        o.checksum_mismatch,
        o.unverifiable,
        o.matched,
    );
    o.verdict = verdict;
    o.verdict_summary = summary;
    o.rechecked_at = Some(r.rechecked_at);
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// Issue #130: a bucket with `opaque_etag` lists a sidecar with its stored
    /// (ciphertext) ETag in `md5`, which says nothing about the content, so
    /// the sidecar needs the HEAD that gives its real MD5.
    #[test]
    fn a_sidecar_in_an_opaque_bucket_is_not_verbatim() {
        let sidecar = |opaque: Option<&str>| {
            let mut m = FileMetadata::fallback(
                "app.zip.sha256".into(),
                65,
                "stored-etag".into(),
                chrono::Utc::now(),
                None,
                crate::types::StorageInfo::Passthrough,
            );
            m.opaque_etag = opaque.map(str::to_string);
            m
        };
        assert!(sidecar_is_verbatim("app.zip.sha256", false, &sidecar(None)));
        assert!(!sidecar_is_verbatim(
            "app.zip.sha256",
            false,
            &sidecar(Some("\"stored-etag\""))
        ));
        // The other rows of the rule are unchanged.
        assert!(!sidecar_is_verbatim("app.zip", false, &sidecar(None)));
        assert!(!sidecar_is_verbatim("app.zip.sha1", true, &sidecar(None)));
    }

    #[test]
    fn classify_regime_truth_table() {
        use Regime::*;
        // Both sides' lite list carries logical facts → pure (zero HEADs).
        assert_eq!(classify_regime(true, true), PureMirror);
        // Either side non-authoritative (S3 / encrypting) → transforming.
        assert_eq!(classify_regime(false, true), Transforming);
        assert_eq!(classify_regime(true, false), Transforming);
        assert_eq!(classify_regime(false, false), Transforming);
    }

    /// The verdict sentence is shown verbatim: counts carry thousands
    /// separators and the noun agrees with the count ("All 4000 objects",
    /// "3 object(s)" before).
    #[test]
    fn verdict_sentences_read_as_written_english() {
        assert_eq!(fmt_count(0), "0");
        assert_eq!(fmt_count(999), "999");
        assert_eq!(fmt_count(4000), "4,000");
        assert_eq!(fmt_count(1_234_567), "1,234,567");
        let (_, s) = derive_verdict(true, false, false, 0, 0, 0, 0, 0, 4000);
        assert_eq!(s, "All 4,000 objects are present and verified identical.");
        let (_, s) = derive_verdict(true, false, false, 0, 0, 0, 0, 0, 1);
        assert_eq!(s, "The 1 object is present and verified identical.");
        let (_, s) = derive_verdict(false, true, false, 1, 0, 0, 0, 0, 10);
        assert!(s.contains("1 object couldn't be read — re-check it"), "{s}");
        let (_, s) = derive_verdict(false, false, false, 0, 12_000, 0, 0, 0, 10);
        assert!(s.contains("12,000 missing"), "{s}");
    }

    /// The `reading` phase counts objects, not reads: an object read on
    /// both sides is one object of two reads, and the count lands exactly on
    /// the objects to read.
    #[test]
    fn objects_of_reads_is_monotone_and_lands_on_the_total() {
        assert_eq!(objects_of_reads(0, 8000, 4000), 0);
        assert_eq!(objects_of_reads(4000, 8000, 4000), 2000);
        assert_eq!(objects_of_reads(8000, 8000, 4000), 4000);
        assert_eq!(objects_of_reads(9000, 8000, 4000), 4000, "never past");
        assert_eq!(objects_of_reads(0, 0, 0), 0);
        let mut last = 0;
        for done in 0..=7 {
            let n = objects_of_reads(done, 7, 3);
            assert!(n >= last);
            last = n;
        }
        assert_eq!(last, 3);
    }

    #[test]
    fn derive_verdict_truth_table() {
        // Clean in-sync → Safe.
        let (v, s) = derive_verdict(true, false, false, 0, 0, 0, 0, 0, 42);
        assert_eq!(v, Verdict::Safe);
        assert!(s.contains("42") && s.contains("identical"), "{s}");

        // Any real divergence → AtRisk, regardless of in_sync flag shape.
        assert_eq!(
            derive_verdict(false, false, false, 0, 3, 0, 0, 0, 10).0,
            Verdict::AtRisk
        );
        assert_eq!(
            derive_verdict(false, false, false, 0, 0, 2, 0, 0, 10).0,
            Verdict::AtRisk
        );
        assert_eq!(
            derive_verdict(false, false, false, 0, 0, 0, 1, 0, 10).0,
            Verdict::AtRisk
        );
        // Mismatch wins even if something is also missing (both named in summary).
        let (v, s) = derive_verdict(false, false, false, 0, 1, 0, 1, 0, 8);
        assert_eq!(v, Verdict::AtRisk);
        assert!(s.contains("missing") && s.contains("differing"), "{s}");

        // Not in_sync, no real diffs → Incomplete (never Safe, never AtRisk).
        // CAP-hit variant: names the cap, never the read failures.
        let (v, s) = derive_verdict(false, true, true, 0, 0, 0, 0, 0, 100);
        assert_eq!(v, Verdict::Incomplete);
        assert!(s.contains("cap"), "{s}");
        assert!(!s.contains("couldn't be read"), "{s}");
        // UNRESOLVED-reads variant: names the transient reads + the re-run
        // remedy, never the cap (raising it would do nothing — the incident
        // where 36 throttled HEADs rendered as 'raise DGP_PARITY_MAX_OBJECTS').
        let (v, s) = derive_verdict(false, true, false, 36, 0, 0, 0, 0, 100);
        assert_eq!(v, Verdict::Incomplete);
        assert!(s.contains("36") && s.contains("couldn't be read"), "{s}");
        assert!(s.contains("re-check them"), "{s}");
        assert!(!s.contains("cap"), "{s}");
        // Size-only variant.
        let (v, s) = derive_verdict(false, false, false, 0, 0, 0, 0, 5, 100);
        assert_eq!(v, Verdict::Incomplete);
        assert!(s.contains("size"), "{s}");

        // AtRisk takes precedence over truncation.
        assert_eq!(
            derive_verdict(false, true, true, 0, 1, 0, 0, 0, 9).0,
            Verdict::AtRisk
        );
    }

    fn st(sha: Option<&str>, size: u64, etag: Option<&str>, parts: Option<u32>) -> ObjState {
        ObjState {
            sha256: sha.map(|s| s.to_string()),
            size,
            etag: etag.map(|s| s.to_string()),
            multipart_parts: parts,
            created_at: None,
            owned_by_rule: None,
            // Passthrough default: stored version == logical etag. Delta-specific
            // cache tests set this explicitly via `..st(...)`.
            stored_version: etag.map(|s| s.to_string()),
        }
    }

    #[test]
    fn apply_logical_overlays_true_created_at() {
        // H49: the HEAD's real created_at must overlay the lite list's value
        // (S3 last_modified) so remediation's newer-wins compares correct times.
        let mut map = BTreeMap::new();
        map.insert(
            "k".to_string(),
            ObjState {
                created_at: Some(1000), // lite value (e.g. S3 last_modified)
                ..st(Some("old"), 1, None, None)
            },
        );
        let e = ParityCacheEntry {
            sha256: Some("new".into()),
            size: 2,
            etag: None,
            stored_etag: None,
            created_at: Some(5000), // true creation time from HEAD
        };
        apply_logical(&mut map, "k", &e);
        assert_eq!(map["k"].created_at, Some(5000), "true created_at overlaid");
        // A HEAD without created_at keeps the existing value.
        let e2 = ParityCacheEntry {
            created_at: None,
            ..e
        };
        apply_logical(&mut map, "k", &e2);
        assert_eq!(map["k"].created_at, Some(5000), "kept when HEAD has none");
    }

    // ─────────────── cache freshness guard (false-"in-sync" defence) ───────────

    fn entry(stored: Option<&str>) -> ParityCacheEntry {
        ParityCacheEntry {
            sha256: Some("logical".into()),
            size: 1,
            etag: Some("logical-etag".into()),
            stored_etag: stored.map(str::to_string),
            created_at: None,
        }
    }

    // ─────────────── progress flush cadence (pure decision) ────────────────────

    #[test]
    fn should_flush_at_every_th_page_boundary() {
        // Flush at page 0 and every `every`-th page; nowhere else.
        assert!(should_flush(0, 64), "page 0 always flushes (first page)");
        assert!(should_flush(64, 64));
        assert!(should_flush(128, 64));
        assert!(!should_flush(63, 64));
        assert!(!should_flush(65, 64));
        assert!(!should_flush(127, 64));
        // `every` of 1 flushes every page (the degenerate fine-grained case).
        assert!(should_flush(0, 1) && should_flush(1, 1) && should_flush(2, 1));
        // The configured cadence: flush every 8 pages so the live count ticks.
        let n = PROGRESS_FLUSH_EVERY_N_PAGES as u64;
        assert!(should_flush(0, n) && should_flush(8, n) && !should_flush(7, n));
    }

    #[test]
    fn should_flush_never_when_every_is_zero() {
        // Defensive: a zero cadence must never flush (avoid panic on `% 0`),
        // so a misconfigured constant degrades to no mid-scan writes rather
        // than panicking — the settle flush still fires at scan end.
        assert!(!should_flush(0, 0));
        assert!(!should_flush(64, 0));
    }

    #[test]
    fn should_flush_now_fires_on_either_arm() {
        let n = PROGRESS_FLUSH_EVERY_N_PAGES as u64;
        let min = PROGRESS_FLUSH_MIN_INTERVAL_MS;

        // Page arm alone (not enough time): page 0 always flushes.
        assert!(should_flush_now(0, n, 0, min));
        assert!(should_flush_now(n, n, 10, min));

        // Time arm alone (not a page boundary, but enough time elapsed).
        assert!(should_flush_now(1, n, min, min));
        assert!(should_flush_now(3, n, min + 100, min));

        // Neither arm fires → no flush.
        assert!(!should_flush_now(1, n, 0, min));
        assert!(!should_flush_now(7, n, min - 1, min));

        // First-page guarantee: elapsed = u64::MAX always flushes.
        assert!(should_flush_now(3, n, u64::MAX, min));

        // Both arms off when every=0 and time not yet elapsed.
        assert!(!should_flush_now(0, 0, min - 1, min));
        // But time arm still fires even with every=0.
        assert!(should_flush_now(0, 0, min, min));
    }

    #[test]
    fn throttle_window_trips_only_when_full_and_over_threshold() {
        // Not full → never trips, even at 100% transient (short startup burst /
        // small key set can't abort).
        assert!(!throttle_window_tripped(39, 39, 40, 32));
        assert!(!throttle_window_tripped(10, 10, 40, 32));
        // Full but below threshold (e.g. 31/40 transient) → keep going.
        assert!(!throttle_window_tripped(40, 31, 40, 32));
        // Full AND at/over threshold → abort (sustained throttling).
        assert!(throttle_window_tripped(40, 32, 40, 32));
        assert!(throttle_window_tripped(40, 40, 40, 32));
    }

    #[test]
    fn cache_hit_only_when_stored_etag_unchanged() {
        // Same stored blob etag → trust the cache (the warm-path win).
        assert!(cache_hit_fresh(
            &entry(Some("blob-v1")),
            &Some("blob-v1".into())
        ));
        // Overwritten in place → stored etag changed → MISS → re-HEAD.
        // This is the false-"in-sync" defence: a changed object is never trusted.
        assert!(!cache_hit_fresh(
            &entry(Some("blob-v1")),
            &Some("blob-v2".into())
        ));
    }

    #[test]
    fn delta_reencode_changes_stored_version_even_with_same_logical_content() {
        // THE plumbing test (the bug that served a stale size): the SAME logical
        // file (identical sha/md5/file_size) re-delta'd against a ROTATED
        // reference produces a different .delta blob. The cache token MUST change
        // so the overwrite busts the cache — using the logical md5 (stable here)
        // let it collide and serve the stale size.
        let before = FileMetadata::new_delta(
            "app.zip".into(),
            "LOGICAL_SHA".into(),
            "LOGICAL_MD5".into(), // logical md5 — IDENTICAL before/after
            52_524_126,           // logical size — identical
            "reference.bin".into(),
            "REF_SHA_OLD".into(),
            30_019_443, // delta size against the OLD reference
            None,
        );
        let after = FileMetadata::new_delta(
            "app.zip".into(),
            "LOGICAL_SHA".into(),
            "LOGICAL_MD5".into(),
            52_524_126,
            "reference.bin".into(),
            "REF_SHA_NEW".into(), // rotated reference
            30_244_201,           // different delta bytes
            None,
        );
        let sv_before = ObjState::from_metadata(&before).stored_version;
        let sv_after = ObjState::from_metadata(&after).stored_version;
        assert!(sv_before.is_some());
        assert_ne!(
            sv_before, sv_after,
            "a re-delta against a rotated reference MUST change the stored-version token"
        );
        // And a genuine no-op re-resolve (identical delta) keeps the token stable
        // so the warm-cache hit still works.
        let same = ObjState::from_metadata(&before).stored_version;
        assert_eq!(sv_before, same);
    }

    #[test]
    fn s3_delta_stub_stored_version_folds_size_and_etag() {
        // S3 lite list → delta_stub (ref_sha256 empty). The token must still
        // change on overwrite: fold delta_size with the S3 ETag (carried in md5).
        // Never drop the S3 etag, else two same-size delta blobs would collide.
        use crate::types::StorageInfo;
        let mut m = FileMetadata::new_passthrough(
            "app.zip".into(),
            "LOGICAL_SHA".into(),
            "ETAG_V1".into(), // S3 object etag (lite list puts it in md5)
            30_019_443,
            None,
        );
        m.storage_info = StorageInfo::delta_stub(30_019_443);
        let v1 = ObjState::from_metadata(&m).stored_version.unwrap();

        // Overwrite: new S3 etag (new PUT) — token must change even if size same.
        let mut m2 = m.clone();
        m2.md5 = "ETAG_V2".into();
        let v2 = ObjState::from_metadata(&m2).stored_version.unwrap();
        assert_ne!(
            v1, v2,
            "S3 delta overwrite (new etag) must change the token"
        );
        assert!(v1.contains("30019443") && v1.contains("ETAG_V1"));
    }

    /// A rewrite of identical bytes keeps the ETag (and the delta size) but
    /// moves the stored object's Last-Modified time, which a lite S3 listing
    /// carries as `created_at`. The token must change with it: a parity row
    /// that outlives a replication copy over an older identical object kept
    /// the old object's created-at, so newer-wins copied that key again on
    /// every run.
    #[test]
    fn a_rewrite_of_identical_bytes_changes_the_token() {
        use crate::types::StorageInfo;
        let at = |secs| chrono::DateTime::from_timestamp(secs, 0).unwrap();
        let plain =
            FileMetadata::new_passthrough("a.sha1".into(), "SHA".into(), "ETAG".into(), 41, None);
        let mut delta = plain.clone();
        delta.storage_info = StorageInfo::delta_stub(41);
        for (name, m) in [("passthrough", plain), ("delta stub", delta)] {
            let mut before = m.clone();
            before.created_at = at(1_600_000_000);
            let mut after = m;
            after.created_at = at(1_600_000_100);
            assert_ne!(
                stored_version(&before),
                stored_version(&after),
                "{name}: a rewrite of the same bytes keeps the token"
            );
        }
    }

    #[test]
    fn cache_miss_when_either_etag_absent() {
        // No etag either side → can't prove unchanged → MISS (re-read, don't risk
        // a stale verdict).
        assert!(!cache_hit_fresh(&entry(None), &None));
        assert!(!cache_hit_fresh(&entry(None), &Some("x".into())));
        assert!(!cache_hit_fresh(&entry(Some("x")), &None));
    }

    // ─────────────── compare_pair truth table ───────────────

    #[test]
    fn both_sha_equal_is_strong_match() {
        let a = st(Some("abc"), 10, Some("e1"), None);
        let (kind, v, unver, _) = compare_pair(&a, &a);
        assert_eq!(kind, FindingKind::Match);
        assert_eq!(v, Some(Verifier::Sha256));
        assert!(!unver);
    }

    #[test]
    fn sha_differ_is_mismatch() {
        let a = st(Some("abc"), 10, None, None);
        let b = st(Some("xyz"), 10, None, None);
        let (kind, v, _, _) = compare_pair(&a, &b);
        assert_eq!(kind, FindingKind::ChecksumMismatch);
        assert_eq!(v, Some(Verifier::Sha256));
    }

    #[test]
    fn size_differ_is_always_mismatch_no_verifier() {
        let a = st(Some("abc"), 10, Some("e1"), None);
        let b = st(Some("abc"), 11, Some("e1"), None);
        let (kind, v, unver, _) = compare_pair(&a, &b);
        assert_eq!(kind, FindingKind::ChecksumMismatch);
        assert_eq!(v, None);
        assert!(!unver);
    }

    #[test]
    fn etag_equal_match_when_sha_missing_one_side() {
        // dst is foreign (no sha) but both have a matching etag + equal size.
        let a = st(Some("abc"), 10, Some("etag-1"), None);
        let b = st(None, 10, Some("etag-1"), None);
        let (kind, v, unver, _) = compare_pair(&a, &b);
        assert_eq!(kind, FindingKind::Match);
        assert_eq!(v, Some(Verifier::EtagSize));
        assert!(!unver);
    }

    #[test]
    fn etag_differ_at_equal_size_is_mismatch() {
        let a = st(None, 10, Some("etag-a"), None);
        let b = st(None, 10, Some("etag-b"), None);
        let (kind, v, _, _) = compare_pair(&a, &b);
        assert_eq!(kind, FindingKind::ChecksumMismatch);
        assert_eq!(v, Some(Verifier::EtagSize));
    }

    #[test]
    fn multipart_partcount_mismatch_demotes_to_size_only() {
        // Same etag string is impossible across differing part counts, but the
        // demotion must fire BEFORE the etag compare: differing parts can't
        // prove equality, so we fall to size-only → unverifiable match.
        let a = st(None, 10, Some("e-2"), Some(2));
        let b = st(None, 10, Some("e-3"), Some(3));
        let (kind, v, unver, _) = compare_pair(&a, &b);
        assert_eq!(kind, FindingKind::Match);
        assert_eq!(v, Some(Verifier::SizeOnly));
        assert!(unver);
    }

    #[test]
    fn size_only_match_is_unverifiable() {
        // Both foreign, no etag either → size only.
        let a = st(None, 10, None, None);
        let b = st(None, 10, None, None);
        let (kind, v, unver, _) = compare_pair(&a, &b);
        assert_eq!(kind, FindingKind::Match);
        assert_eq!(v, Some(Verifier::SizeOnly));
        assert!(unver);
    }

    #[test]
    fn foreign_empty_sha_both_sides_falls_to_etag_then_size() {
        // Both have etags → etag tier even though both sha empty.
        let a = st(None, 5, Some("z"), None);
        let b = st(None, 5, Some("z"), None);
        let (kind, v, _, _) = compare_pair(&a, &b);
        assert_eq!(kind, FindingKind::Match);
        assert_eq!(v, Some(Verifier::EtagSize));
    }

    // ─────────────── diff_parity ───────────────

    fn map(pairs: &[(&str, ObjState)]) -> BTreeMap<String, ObjState> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    }

    /// A Verify writes its phase and count onto its run row, and stops on
    /// the run's cancel.
    #[tokio::test]
    async fn progress_goes_to_the_run_row_and_a_cancel_stops_the_audit() {
        use crate::config_db::job_store::RunStatus;
        let db = std::sync::Arc::new(tokio::sync::Mutex::new(
            crate::config_db::JobsDb::in_memory("t").unwrap(),
        ));
        let id = {
            let db = db.lock().await;
            let id = db
                .jobs()
                .oneoff_create("verify", "b", "", None, "admin", 1)
                .unwrap()
                .unwrap();
            db.jobs().oneoff_claim_next(None, "w", 1, 60).unwrap();
            id
        };
        let control =
            crate::jobs::Control::of_run(db.clone(), id, crate::background::LeaseAlive::always());
        let p = ParityProgress::new(&db, id, &control, (0, 0));
        p.set_phase(ParityPhase::Reading, 40).await;
        p.flush_scanned(7).await;
        let row = db.lock().await.jobs().run(id).unwrap().unwrap();
        assert_eq!(row.phase, "reading");
        assert_eq!((row.counters.processed, row.counters.total), (7, Some(40)));
        assert!(p.check_cancel().await.is_ok());
        assert!(p.stop_now().is_none());

        db.lock().await.jobs().oneoff_request_cancel(id).unwrap();
        assert_eq!(p.check_cancel().await.unwrap_err(), CANCELLED);
        assert_eq!(p.stop_now(), Some(crate::jobs::Stop::Cancelled));
        let row = db.lock().await.jobs().run(id).unwrap().unwrap();
        assert_eq!(row.status, RunStatus::Cancelling);
    }

    #[test]
    fn diff_all_match() {
        let s = map(&[
            ("a", st(Some("h"), 1, None, None)),
            ("b", st(Some("h2"), 2, None, None)),
        ]);
        let d = s.clone();
        let r = diff_parity(&s, &d);
        assert_eq!(r.matched, 2);
        assert_eq!(r.missing_on_dest, 0);
        assert_eq!(r.orphan_on_dest, 0);
        assert_eq!(r.checksum_mismatch, 0);
        assert_eq!(r.unverifiable, 0);
    }

    #[test]
    fn diff_one_missing() {
        let s = map(&[
            ("a", st(Some("h"), 1, None, None)),
            ("b", st(Some("h2"), 2, None, None)),
        ]);
        let d = map(&[("a", st(Some("h"), 1, None, None))]);
        let r = diff_parity(&s, &d);
        assert_eq!(r.matched, 1);
        assert_eq!(r.missing_on_dest, 1);
        assert_eq!(r.missing_samples.len(), 1);
        assert_eq!(r.missing_samples[0].key, "b");
    }

    #[test]
    fn diff_one_orphan() {
        let s = map(&[("a", st(Some("h"), 1, None, None))]);
        let d = map(&[
            ("a", st(Some("h"), 1, None, None)),
            ("z", st(Some("h3"), 3, None, None)),
        ]);
        let r = diff_parity(&s, &d);
        assert_eq!(r.matched, 1);
        assert_eq!(r.orphan_on_dest, 1);
        assert_eq!(r.orphan_samples[0].key, "z");
    }

    /// X-ray H5: an object present on both sides whose HEAD couldn't resolve
    /// must be removed from BOTH maps (the driver does this) so it yields NO
    /// finding. Removing it from only one side — the pre-fix behavior — would
    /// fabricate a missing_on_dest / orphan_on_dest. This asserts the diff
    /// invariant the driver's both-sides removal upholds.
    #[test]
    fn diff_unresolved_key_removed_from_both_sides_is_no_finding() {
        // "b" present on both; simulate the driver dropping it from both after
        // an unresolved HEAD.
        let mut s = map(&[
            ("a", st(Some("h"), 1, None, None)),
            ("b", st(Some("h2"), 2, None, None)),
        ]);
        let mut d = s.clone();
        s.remove("b");
        d.remove("b");
        let r = diff_parity(&s, &d);
        assert_eq!(r.matched, 1);
        assert_eq!(
            r.missing_on_dest, 0,
            "no false missing from a both-sides drop"
        );
        assert_eq!(
            r.orphan_on_dest, 0,
            "no false orphan from a both-sides drop"
        );
        // Contrast: a ONE-sided drop (the bug) WOULD have fabricated an orphan.
        let mut s_bug = map(&[
            ("a", st(Some("h"), 1, None, None)),
            ("b", st(Some("h2"), 2, None, None)),
        ]);
        let d_bug = s_bug.clone();
        s_bug.remove("b"); // dropped from source only
        let r_bug = diff_parity(&s_bug, &d_bug);
        assert_eq!(
            r_bug.orphan_on_dest, 1,
            "one-sided drop fabricates a false orphan (the bug this fix prevents)"
        );
    }

    #[test]
    fn diff_one_mismatch() {
        let s = map(&[("a", st(Some("h"), 1, None, None))]);
        let d = map(&[("a", st(Some("DIFFERENT"), 1, None, None))]);
        let r = diff_parity(&s, &d);
        assert_eq!(r.checksum_mismatch, 1);
        assert_eq!(r.matched, 0);
        assert_eq!(r.mismatch_samples[0].key, "a");
    }

    #[test]
    fn diff_empty_empty() {
        let r = diff_parity(&BTreeMap::new(), &BTreeMap::new());
        assert_eq!(r, ParityDiff::default());
    }

    #[test]
    fn diff_source_empty_all_orphan() {
        let d = map(&[
            ("a", st(Some("h"), 1, None, None)),
            ("b", st(Some("h2"), 2, None, None)),
        ]);
        let r = diff_parity(&BTreeMap::new(), &d);
        assert_eq!(r.orphan_on_dest, 2);
        assert_eq!(r.missing_on_dest, 0);
    }

    #[test]
    fn diff_dest_empty_all_missing() {
        let s = map(&[
            ("a", st(Some("h"), 1, None, None)),
            ("b", st(Some("h2"), 2, None, None)),
        ]);
        let r = diff_parity(&s, &BTreeMap::new());
        assert_eq!(r.missing_on_dest, 2);
        assert_eq!(r.orphan_on_dest, 0);
    }

    #[test]
    fn diff_unverifiable_accounting() {
        // One size-only match (unverifiable), one sha match (verifiable).
        let s = map(&[
            ("a", st(None, 1, None, None)),
            ("b", st(Some("h"), 2, None, None)),
        ]);
        let d = map(&[
            ("a", st(None, 1, None, None)),
            ("b", st(Some("h"), 2, None, None)),
        ]);
        let r = diff_parity(&s, &d);
        assert_eq!(r.matched, 2);
        assert_eq!(r.unverifiable, 1);
    }

    #[test]
    fn diff_sample_caps_at_100() {
        let mut s: BTreeMap<String, ObjState> = BTreeMap::new();
        for i in 0..250 {
            s.insert(format!("k{i:04}"), st(Some("h"), 1, None, None));
        }
        let r = diff_parity(&s, &BTreeMap::new());
        assert_eq!(r.missing_on_dest, 250, "exact count is unbounded");
        assert_eq!(r.missing_samples.len(), SAMPLE_CAP, "samples capped at 100");
    }

    // ─────────────── proptest ───────────────

    fn arb_objstate() -> impl Strategy<Value = ObjState> {
        (
            prop::option::of("[a-f0-9]{4}"),
            0u64..1000,
            prop::option::of("[a-z0-9]{1,5}"),
            prop::option::of(1u32..5),
        )
            .prop_map(|(sha, size, etag, parts)| ObjState {
                sha256: sha,
                size,
                etag: etag.clone(),
                multipart_parts: parts,
                created_at: None,
                owned_by_rule: None,
                stored_version: etag,
            })
    }

    fn arb_map() -> impl Strategy<Value = BTreeMap<String, ObjState>> {
        prop::collection::btree_map("k[0-9]{1,3}", arb_objstate(), 0..30)
    }

    proptest! {
        #[test]
        fn counts_partition_key_union_exactly_once(s in arb_map(), d in arb_map()) {
            let r = diff_parity(&s, &d);
            // Every key in the union lands in exactly one of: matched+mismatch
            // (intersection), missing (source-only), orphan (dest-only).
            let union: std::collections::BTreeSet<&String> =
                s.keys().chain(d.keys()).collect();
            let intersection = s.keys().filter(|k| d.contains_key(*k)).count() as u64;
            let source_only = s.keys().filter(|k| !d.contains_key(*k)).count() as u64;
            let dest_only = d.keys().filter(|k| !s.contains_key(*k)).count() as u64;

            prop_assert_eq!(r.matched + r.checksum_mismatch, intersection);
            prop_assert_eq!(r.missing_on_dest, source_only);
            prop_assert_eq!(r.orphan_on_dest, dest_only);
            prop_assert_eq!(
                r.matched + r.checksum_mismatch + r.missing_on_dest + r.orphan_on_dest,
                union.len() as u64
            );
            // unverifiable is a subset of matched.
            prop_assert!(r.unverifiable <= r.matched);
        }

        #[test]
        fn samples_never_exceed_cap(s in arb_map(), d in arb_map()) {
            let r = diff_parity(&s, &d);
            prop_assert!(r.missing_samples.len() <= SAMPLE_CAP);
            prop_assert!(r.orphan_samples.len() <= SAMPLE_CAP);
            prop_assert!(r.mismatch_samples.len() <= SAMPLE_CAP);
        }

        #[test]
        fn in_sync_iff_all_zero_and_not_truncated(
            s in arb_map(), d in arb_map(), truncated in any::<bool>()
        ) {
            let r = diff_parity(&s, &d);
            let in_sync = !truncated
                && r.missing_on_dest == 0
                && r.orphan_on_dest == 0
                && r.checksum_mismatch == 0
                && r.unverifiable == 0;
            let all_clean = r.missing_on_dest == 0
                && r.orphan_on_dest == 0
                && r.checksum_mismatch == 0
                && r.unverifiable == 0;
            prop_assert_eq!(in_sync, !truncated && all_clean);
        }
    }

    #[test]
    fn objstate_parses_multipart_part_count() {
        let mut m =
            FileMetadata::new_passthrough("x".into(), "sha".into(), "md5val".into(), 7, None);
        m.multipart_etag = Some("deadbeef-4".to_string());
        let st = ObjState::from_metadata(&m);
        assert_eq!(st.sha256.as_deref(), Some("sha"));
        assert_eq!(st.etag.as_deref(), Some("deadbeef-4"));
        assert_eq!(st.multipart_parts, Some(4));
        assert_eq!(st.size, 7);
    }

    #[test]
    fn objstate_foreign_object_has_no_sha_but_keeps_md5_etag() {
        use crate::types::StorageInfo;
        let m = FileMetadata::fallback(
            "x".into(),
            12,
            "md5val".into(),
            chrono::Utc::now(),
            None,
            StorageInfo::Passthrough,
        );
        let st = ObjState::from_metadata(&m);
        assert_eq!(st.sha256, None);
        assert_eq!(st.etag.as_deref(), Some("md5val"));
        assert_eq!(st.multipart_parts, None);
    }

    #[test]
    fn objstate_carries_created_at_and_no_ownership() {
        let now = chrono::Utc::now();
        let m = FileMetadata::new_passthrough("x".into(), "sha".into(), "md5val".into(), 7, None);
        // new_passthrough stamps created_at = now; assert we propagate it.
        let st = ObjState::from_metadata(&m);
        // Sub-second precision (millis) so the newer-wins fork matches the planner.
        assert_eq!(st.created_at, Some(m.created_at.timestamp_millis()));
        assert!(st.created_at.unwrap() >= now.timestamp_millis() - 5000);
        assert_eq!(st.owned_by_rule, None, "ownership is rule-agnostic here");
    }

    // ─────────────── annotate_findings ───────────────

    #[test]
    fn annotate_missing_no_ledger_is_run_now() {
        use super::super::remediation::{FixAction, ReasonCode, RerunVerdict};
        let mut src = st(Some("h"), 1, None, None);
        src.created_at = Some(500);
        let source = map(&[("k", src)]);
        let dest: BTreeMap<String, ObjState> = BTreeMap::new();
        let mut diff = diff_parity(&source, &dest);
        let d2s = HashMap::from([("k".to_string(), "k".to_string())]);
        annotate_findings(
            &mut diff,
            &source,
            &dest,
            ConflictPolicy::NewerWins,
            false,
            &HashMap::new(),
            &d2s,
        );
        let rem = diff.missing_samples[0].remediation.as_ref().unwrap();
        assert_eq!(rem.reason, ReasonCode::MissingOnDestination);
        assert_eq!(rem.rerun_helps, RerunVerdict::Yes);
        assert_eq!(rem.fix, FixAction::RunNow);
    }

    #[test]
    fn annotate_skip_mismatch_is_the_lie_and_folds_to_needs_manual() {
        use super::super::remediation::{NoReason, RerunVerdict};
        // Same size, differing sha → mismatch under SkipIfDestExists.
        let mut s = st(Some("AAAA"), 10, None, None);
        s.created_at = Some(100);
        let mut d = st(Some("BBBB"), 10, None, None);
        d.created_at = Some(100);
        d.owned_by_rule = Some(true);
        let source = map(&[("k", s)]);
        let dest = map(&[("k", d)]);
        let mut diff = diff_parity(&source, &dest);
        let d2s = HashMap::from([("k".to_string(), "k".to_string())]);
        annotate_findings(
            &mut diff,
            &source,
            &dest,
            ConflictPolicy::SkipIfDestExists,
            false,
            &HashMap::new(),
            &d2s,
        );
        let rem = diff.mismatch_samples[0].remediation.as_ref().unwrap();
        assert_eq!(
            rem.rerun_helps,
            RerunVerdict::No {
                why: NoReason::PolicySkipsExistingDest
            }
        );
        let summary = fold_actionable(&diff);
        assert_eq!(summary.needs_manual, 1);
        assert_eq!(summary.rerun_fixes, 0);
    }

    #[test]
    fn annotate_orphan_is_rule_removable_regardless_of_ownership() {
        use super::super::remediation::{ReasonCode, RerunVerdict};
        // Faithful mirror: even a FOREIGN orphan (written by another tool) is
        // removed by a re-run when mirror-delete is on — ownership no longer
        // downgrades it to a "not ours, manual" finding.
        let source: BTreeMap<String, ObjState> = BTreeMap::new();
        let mut d = st(Some("h"), 5, None, None);
        d.owned_by_rule = Some(false); // foreign
        let dest = map(&[("z", d)]);
        let mut diff = diff_parity(&source, &dest);
        annotate_findings(
            &mut diff,
            &source,
            &dest,
            ConflictPolicy::NewerWins,
            true, // replicate_deletes on
            &HashMap::new(),
            &HashMap::new(),
        );
        let rem = diff.orphan_samples[0].remediation.as_ref().unwrap();
        assert_eq!(rem.reason, ReasonCode::RuleOwnedOrphanSourceDeleted);
        assert_eq!(rem.rerun_helps, RerunVerdict::Yes);
        // A source-absent orphan under mirror-delete is a re-run fix, not a
        // "foreign, hands-off" finding (the ForeignOrphan category is retired).
        assert_eq!(fold_actionable(&diff).rerun_fixes, 1);
    }

    #[test]
    fn ledger_join_inverts_dest_key_to_source_key_across_prefixes() {
        // F1: rule rewrites src "firmware/a.bin" → dest "mirror/a.bin". The
        // failure ledger is keyed by the SOURCE key; the finding by the DEST
        // key. The join must invert via dest_to_source or CopyFailing is lost.
        use super::super::remediation::ReasonCode;
        let mut s = st(Some("h"), 1, None, None);
        s.created_at = Some(500);
        let source = map(&[("mirror/a.bin", s)]); // already dest-namespace in the map
        let dest: BTreeMap<String, ObjState> = BTreeMap::new();
        let mut diff = diff_parity(&source, &dest);
        let ledger = HashMap::from([(
            "firmware/a.bin".to_string(),
            ObjectFailure {
                consecutive_failures: 3,
                last_error: "AccessDenied".to_string(),
                last_failed_at: 1,
            },
        )]);
        let d2s = HashMap::from([("mirror/a.bin".to_string(), "firmware/a.bin".to_string())]);
        annotate_findings(
            &mut diff,
            &source,
            &dest,
            ConflictPolicy::NewerWins,
            false,
            &ledger,
            &d2s,
        );
        // With the inversion the missing object is correctly CopyFailing, NOT
        // the harmful "never copied" / "re-run fixes this".
        let rem = diff.missing_samples[0].remediation.as_ref().unwrap();
        assert_eq!(rem.reason, ReasonCode::CopyFailing);
    }

    #[test]
    fn foreign_multipart_object_demotes_to_size_only_not_false_mismatch() {
        // F5: a foreign dest object carries its multipart shape in md5 (no
        // multipart_etag). The src is a managed single-part object. Same bytes,
        // different etag SHAPE must NOT report a false ChecksumMismatch.
        let src =
            FileMetadata::new_passthrough("x".into(), String::new(), "abc123".into(), 10, None);
        let mut dst = FileMetadata::fallback(
            "x".into(),
            10,
            "abc123-4".into(), // multipart-shaped md5, 4 parts, foreign (no sha)
            chrono::Utc::now(),
            None,
            crate::types::StorageInfo::Passthrough,
        );
        dst.file_sha256 = String::new();
        let a = ObjState::from_metadata(&src);
        let b = ObjState::from_metadata(&dst);
        // b's multipart_parts must be parsed off the resolved etag (md5 here).
        assert_eq!(b.multipart_parts, Some(4));
        let (kind, v, unver, _) = compare_pair(&a, &b);
        assert_eq!(kind, FindingKind::Match, "must not false-mismatch");
        assert_eq!(v, Some(Verifier::SizeOnly));
        assert!(unver);
    }

    // ── merge_recheck: fold a targeted re-check into the last outcome ──

    fn ukey(k: &str) -> UnresolvedKey {
        UnresolvedKey {
            dest_key: k.to_string(),
            source_key: Some(k.to_string()),
            source_version: None,
            dest_version: None,
            error: None,
        }
    }

    /// The outcome of an audit that matched 10 objects and could not read
    /// `keys` (plus `unlisted` more the capped list does not name).
    fn partial(keys: &[&str], unlisted: u64) -> ParityOutcome {
        let unresolved = keys.len() as u64 + unlisted;
        let (verdict, verdict_summary) =
            derive_verdict(false, true, false, unresolved, 0, 0, 0, 0, 10);
        ParityOutcome {
            rule_name: "r".into(),
            source_bucket: "s".into(),
            dest_bucket: "d".into(),
            source_objects: 10,
            dest_objects: 10,
            matched: 10,
            missing_on_dest: 0,
            orphan_on_dest: 0,
            checksum_mismatch: 0,
            unverifiable: 0,
            truncated: true,
            cap_hit: false,
            unresolved,
            unresolved_keys: keys.iter().map(|k| ukey(k)).collect(),
            unresolved_keys_capped: unlisted > 0,
            rechecked_at: None,
            in_sync: false,
            scanned_at: 100,
            regime: Regime::Transforming,
            conflict_policy: ConflictPolicy::NewerWins,
            replicate_deletes: false,
            actionable: ActionableSummary::default(),
            missing_samples: vec![],
            orphan_samples: vec![],
            mismatch_samples: vec![],
            verdict,
            verdict_summary,
        }
    }

    fn recheck(
        src: &[(&str, ObjState)],
        dst: &[(&str, ObjState)],
        settled: u64,
        still: &[&str],
    ) -> RecheckResult {
        let (s, d) = (map(src), map(dst));
        let mut diff = diff_parity(&s, &d);
        annotate_findings(
            &mut diff,
            &s,
            &d,
            ConflictPolicy::NewerWins,
            false,
            &HashMap::new(),
            &HashMap::new(),
        );
        RecheckResult {
            settled,
            still_unresolved: still.iter().map(|k| ukey(k)).collect(),
            source_present: s.len() as u64,
            dest_present: d.len() as u64,
            diff,
            rechecked_at: 200,
        }
    }

    fn sha(x: &str) -> ObjState {
        st(Some(x), 5, Some("e"), None)
    }

    #[test]
    fn merge_recheck_all_match_is_safe() {
        let prev = partial(&["a", "b"], 0);
        let o = merge_recheck(
            &prev,
            recheck(
                &[("a", sha("1")), ("b", sha("2"))],
                &[("a", sha("1")), ("b", sha("2"))],
                2,
                &[],
            ),
        );
        assert_eq!((o.matched, o.source_objects, o.dest_objects), (12, 12, 12));
        assert_eq!(o.unresolved, 0);
        assert!(o.unresolved_keys.is_empty() && !o.unresolved_keys_capped);
        assert!(!o.truncated && o.in_sync);
        assert_eq!(o.verdict, Verdict::Safe, "{}", o.verdict_summary);
        assert_eq!((o.scanned_at, o.rechecked_at), (100, Some(200)));
    }

    #[test]
    fn merge_recheck_keeps_the_keys_that_fail_again() {
        let prev = partial(&["a", "b", "c"], 0);
        let o = merge_recheck(
            &prev,
            recheck(&[("a", sha("1"))], &[("a", sha("1"))], 1, &["b", "c"]),
        );
        assert_eq!(o.matched, 11);
        assert_eq!(o.unresolved, 2);
        assert_eq!(o.unresolved_keys, vec![ukey("b"), ukey("c")]);
        assert!(o.truncated && !o.in_sync);
        assert_eq!(o.verdict, Verdict::Incomplete);
        assert!(
            o.verdict_summary.contains("2 objects couldn't be read"),
            "{}",
            o.verdict_summary
        );
    }

    #[test]
    fn merge_recheck_a_missing_object_puts_the_mirror_at_risk() {
        let prev = partial(&["a", "b"], 0);
        // `b` is on the source only: the destination HEAD said "not found".
        let o = merge_recheck(
            &prev,
            recheck(
                &[("a", sha("1")), ("b", sha("2"))],
                &[("a", sha("1"))],
                2,
                &[],
            ),
        );
        assert_eq!((o.matched, o.missing_on_dest, o.unresolved), (11, 1, 0));
        assert_eq!((o.source_objects, o.dest_objects), (12, 11));
        assert_eq!(o.missing_samples.len(), 1);
        assert!(o.missing_samples[0].remediation.is_some(), "annotated");
        assert_eq!(o.actionable.rerun_fixes, 1);
        assert_eq!(o.verdict, Verdict::AtRisk);
        assert!(!o.in_sync);
    }

    #[test]
    fn merge_recheck_of_a_capped_list_stays_incomplete() {
        // 3 named + 5 the cap left out: re-checking the 3 leaves 5 unread.
        let prev = partial(&["a", "b", "c"], 5);
        let all = [("a", sha("1")), ("b", sha("2")), ("c", sha("3"))];
        let o = merge_recheck(&prev, recheck(&all, &all, 3, &[]));
        assert_eq!(o.unresolved, 5);
        assert!(o.unresolved_keys.is_empty() && o.unresolved_keys_capped);
        assert!(o.truncated && !o.in_sync);
        assert_eq!(o.verdict, Verdict::Incomplete);
    }

    #[test]
    fn merge_recheck_keeps_cap_hit_and_size_only_matches() {
        let mut prev = partial(&["a"], 0);
        prev.cap_hit = true;
        let o = merge_recheck(
            &prev,
            recheck(&[("a", sha("1"))], &[("a", sha("1"))], 1, &[]),
        );
        assert!(o.cap_hit && o.truncated && !o.in_sync);
        assert_eq!(o.verdict, Verdict::Incomplete);
        assert!(o.verdict_summary.contains("cap"), "{}", o.verdict_summary);

        let prev = partial(&["a"], 0);
        let size_only = st(None, 5, None, None);
        let o = merge_recheck(
            &prev,
            recheck(&[("a", size_only.clone())], &[("a", size_only)], 1, &[]),
        );
        assert_eq!((o.unverifiable, o.unresolved), (1, 0));
        assert!(!o.truncated && !o.in_sync);
        assert_eq!(o.verdict, Verdict::Incomplete);
    }

    #[test]
    fn an_outcome_persisted_before_the_key_list_still_loads() {
        let mut v = serde_json::to_value(partial(&[], 3)).unwrap();
        let m = v.as_object_mut().unwrap();
        for f in ["unresolved_keys", "unresolved_keys_capped", "rechecked_at"] {
            m.remove(f);
        }
        let o: ParityOutcome = serde_json::from_value(v).unwrap();
        assert_eq!(o.unresolved, 3);
        assert!(o.unresolved_keys.is_empty() && o.rechecked_at.is_none());
    }
}

/// Parity's requests and cache rows, on a fake S3.
#[cfg(test)]
mod request_count_tests {
    use super::*;
    use crate::config::Config;
    use crate::deltaglider::DeltaGliderEngine;
    use crate::storage::{DynStorageBackend, FakeS3};
    use std::sync::Arc;
    use tokio::sync::Mutex;

    async fn engine_on(endpoint: &str) -> Arc<DynEngine> {
        let s3 = crate::storage::s3_test_support::for_test_endpoint(endpoint);
        let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(s3);
        let engine = Arc::new(DeltaGliderEngine::new_with_backend(
            Arc::new(backend),
            &Config::default(),
            None,
        ));
        for b in ["src", "dst"] {
            engine.create_bucket(b).await.unwrap();
        }
        engine
    }

    async fn s3_engine() -> (Arc<DynEngine>, Arc<FakeS3>) {
        let (endpoint, fake) = crate::storage::fake_s3::start().await;
        (engine_on(&endpoint).await, fake)
    }

    fn rule(include: &[&str]) -> ReplicationRule {
        let mut r: ReplicationRule = serde_yaml::from_str(
            "name: r\nenabled: true\nsource: {bucket: src}\ndestination: {bucket: dst}\n",
        )
        .unwrap();
        r.include_globs = include.iter().map(|g| g.to_string()).collect();
        r
    }

    fn count(fake: &FakeS3, pred: impl Fn(&str) -> bool) -> usize {
        fake.requests().iter().filter(|r| pred(r)).count()
    }

    use crate::storage::fake_s3::is_user_list as is_list;

    fn rows(db: &JobsDb, side: &str) -> Vec<String> {
        let mut stmt = db
            .conn
            .prepare(
                "SELECT dest_key FROM replication_parity_objects
                 WHERE rule_name = 'r' AND side = ? ORDER BY dest_key",
            )
            .unwrap();
        stmt.query_map([side], |r| r.get::<_, String>(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    /// Copy `key` src → dst as the rule does (provenance marker on).
    async fn replicate(engine: &Arc<DynEngine>, key: &str) {
        crate::transfer::copy_object_with_retries(
            engine,
            crate::transfer::ObjectTransferRequest {
                permit: crate::maintenance::gate::Admitted::for_test(),
                source_bucket: "src",
                source_key: key,
                destination_bucket: "dst",
                destination_key: key,
                provenance: Some(crate::transfer::TransferProvenance {
                    metadata_key: crate::transfer::REPLICATION_RULE_METADATA_KEY,
                    metadata_value: "r",
                }),
                strip_user_metadata_keys: &[],
                operation: "replication",
                upload_concurrency: None,
                keep_created_at: true,
                commit_count: &crate::maintenance::gate::NO_GATE_FOR_TEST,
                origin: crate::types::WriteOrigin::Job,
            },
        )
        .await
        .unwrap();
    }

    /// The filters bound the destination side too: a destination object
    /// whose source key the rule excludes is not the rule's, so Verify does
    /// not call it an orphan (no run would ever delete it).
    #[tokio::test]
    async fn verify_ignores_destination_objects_outside_the_filters() {
        let (engine, _fake) = s3_engine().await;
        for key in ["archive/old.bin", "orphan.bin"] {
            engine
                .store(
                    crate::maintenance::gate::Admitted::for_test(),
                    "dst",
                    key,
                    b"x",
                    None,
                    Default::default(),
                )
                .await
                .unwrap();
        }
        let mut r = rule(&[]);
        r.exclude_globs = vec!["archive/**".into()];
        let outcome = parity_audit(&engine, &r, 1_000, None, None).await.unwrap();
        assert_eq!(outcome.orphan_on_dest, 1, "{outcome:?}");
        assert_eq!(outcome.dest_objects, 1, "{outcome:?}");
    }

    /// A side scan on the job walk stops at its cap inside a page: it
    /// visits exactly `max` objects and reports the scan truncated; a cap
    /// equal to the object count is not truncated.
    #[tokio::test]
    async fn a_side_scan_stops_at_its_cap() {
        let (engine, _fake) = s3_engine().await;
        for i in 0..12 {
            engine
                .store(
                    crate::maintenance::gate::Admitted::for_test(),
                    "src",
                    &format!("k{i:02}.txt"),
                    b"x",
                    None,
                    Default::default(),
                )
                .await
                .unwrap();
        }
        let mut kept = 0usize;
        let got = scan_prefix(&engine, "src", "", 5, None, 0, |_, _| {
            kept += 1;
            Ok(true)
        })
        .await;
        assert_eq!(got, Ok((true, 5)));
        assert_eq!(kept, 5);
        let got = scan_prefix(&engine, "src", "", 12, None, 0, |_, _| Ok(true)).await;
        assert_eq!(got, Ok((false, 12)));
    }

    /// Jobs finding 18: the cap counted objects KEPT by the rule's globs,
    /// so a rule whose globs keep few keys listed the whole bucket whatever
    /// the cap said. It counts visited objects now.
    #[tokio::test]
    async fn the_scan_cap_counts_visited_objects() {
        use futures::StreamExt;
        let (endpoint, fake) = crate::storage::fake_s3::start().await;
        let client = reqwest::Client::new();
        let keys: Vec<String> = (0..4_000)
            .map(|i| format!("skip-{i:05}.bin"))
            .chain((0..10).map(|i| format!("keep-{i}.bin")))
            .collect();
        futures::stream::iter(keys)
            .for_each_concurrent(32, |k| {
                let client = client.clone();
                let url = format!("{endpoint}/src/{k}");
                async move {
                    client.put(url).body("x").send().await.unwrap();
                }
            })
            .await;
        let engine = engine_on(&endpoint).await;
        fake.clear();
        let outcome = parity_audit(&engine, &rule(&["keep-*"]), 1_000, None, None)
            .await
            .unwrap();
        // The listing pages of the scan, not the `.delta` probes of a page.
        let src_lists: Vec<String> = fake
            .requests()
            .into_iter()
            .filter(|r| is_list(r, "src") && r.contains("max-keys=1000"))
            .collect();
        let src_pages = src_lists.len();
        // The page that reaches the cap is the last one: an engine page
        // holds a little less than 1,000 objects, so two pages.
        assert!(
            src_pages <= 2,
            "{src_pages} source pages on a cap of 1,000 objects: {src_lists:?}"
        );
        assert!(outcome.cap_hit, "the cap must show");
    }

    /// Jobs finding 9: on an S3 destination every verify HEADed every
    /// destination key and wrote its cache row, though no verify read
    /// those rows. Rows of destination-only keys (read by nothing) are no
    /// longer written, and a key on both sides resolves from its row.
    #[tokio::test]
    async fn a_verify_heads_only_destination_only_keys_on_its_next_run() {
        let (engine, fake) = s3_engine().await;
        for i in 0..10 {
            let key = format!("k{i}.bin");
            engine
                .store(
                    crate::maintenance::gate::Admitted::for_test(),
                    "src",
                    &key,
                    b"payload",
                    None,
                    Default::default(),
                )
                .await
                .unwrap();
            replicate(&engine, &key).await;
        }
        for i in 0..3 {
            engine
                .store(
                    crate::maintenance::gate::Admitted::for_test(),
                    "dst",
                    &format!("orphan{i}.bin"),
                    b"o",
                    None,
                    Default::default(),
                )
                .await
                .unwrap();
        }
        let db = Mutex::new(JobsDb::in_memory("pw").unwrap());
        parity_audit(&engine, &rule(&[]), 1_000, Some(&db), None)
            .await
            .unwrap();
        let dst_rows = rows(&*db.lock().await, "dst");
        assert!(
            dst_rows.iter().all(|k| k.starts_with('k')),
            "rows for destination-only keys: {dst_rows:?}"
        );
        fake.clear();
        parity_audit(&engine, &rule(&[]), 1_000, Some(&db), None)
            .await
            .unwrap();
        let dst_heads = count(&fake, |r| r.starts_with("HEAD /dst/k"));
        let src_heads = count(&fake, |r| r.starts_with("HEAD /src/"));
        assert_eq!(
            (dst_heads, src_heads),
            (0, 0),
            "converged keys were HEADed again: {:?}",
            fake.requests()
        );
    }

    /// Jobs finding 10: a verify wrote all its cache rows in one
    /// transaction under the jobs DB lock, which every client PUT and
    /// DELETE awaits. It writes at most 1,000 rows per lock now.
    #[tokio::test]
    async fn parity_cache_writes_take_the_db_lock_per_1000_rows() {
        let db = Arc::new(Mutex::new(JobsDb::in_memory("pw").unwrap()));
        let entries: Vec<(String, ParityCacheEntry)> = (0..2_500)
            .map(|i| {
                (
                    format!("k{i:05}"),
                    ParityCacheEntry {
                        sha256: None,
                        size: 1,
                        etag: Some("e".into()),
                        stored_etag: Some("e".into()),
                        created_at: None,
                    },
                )
            })
            .collect();
        let held = db.lock().await;
        let writer = {
            let db = db.clone();
            tokio::spawn(
                async move { cache_put(Some(&db), "r", ParitySide::Source, &entries).await },
            )
        };
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let probe = {
            let db = db.clone();
            tokio::spawn(async move { rows(&*db.lock().await, "src").len() })
        };
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        drop(held);
        let seen = probe.await.unwrap();
        writer.await.unwrap();
        assert!(seen <= 1_000, "the writer held the DB lock for {seen} rows");
        assert_eq!(rows(&*db.lock().await, "src").len(), 2_500);
    }

    /// Jobs finding 9: one HEAD that failed (a transient 503) skipped the
    /// whole prune, so on a flaky backend the rows of deleted objects piled
    /// up. Each side prunes now, and keeps the rows of the keys it could not
    /// resolve.
    #[tokio::test]
    async fn a_verify_prunes_deleted_keys_even_when_a_head_failed() {
        let (engine, fake) = s3_engine().await;
        for key in ["a.bin", "b.bin", "c.bin"] {
            engine
                .store(
                    crate::maintenance::gate::Admitted::for_test(),
                    "src",
                    key,
                    b"v1",
                    None,
                    Default::default(),
                )
                .await
                .unwrap();
            replicate(&engine, key).await;
        }
        let db = Mutex::new(JobsDb::in_memory("pw").unwrap());
        parity_audit(&engine, &rule(&[]), 1_000, Some(&db), None)
            .await
            .unwrap();
        assert_eq!(rows(&*db.lock().await, "src"), ["a.bin", "b.bin", "c.bin"]);
        for bucket in ["src", "dst"] {
            engine
                .delete_batch(
                    crate::maintenance::gate::Admitted::for_test(),
                    bucket,
                    vec![crate::deltaglider::DeleteItem::new("c.bin")],
                    crate::deltaglider::DeleteHooks::new(
                        crate::maintenance::gate::Counted::for_test(),
                    ),
                )
                .await;
        }
        // b changes: its stored ETag moves, so the verify must HEAD it.
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "src",
                "b.bin",
                b"v2-longer",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        replicate(&engine, "b.bin").await;
        fake.fail("HEAD", "src/b.bin", 503, "SlowDown", u32::MAX);
        let outcome = parity_audit(&engine, &rule(&[]), 1_000, Some(&db), None)
            .await
            .unwrap();
        assert!(outcome.unresolved > 0, "b must stay unresolved");
        assert_eq!(
            rows(&*db.lock().await, "src"),
            ["a.bin", "b.bin"],
            "the row of the deleted c.bin must go; b.bin's stays"
        );
    }

    /// A re-check of the objects an audit could not read HEADs only those
    /// objects (no listing), settles them into the result, and writes their
    /// cache rows, so the next audit reads them from the cache.
    #[tokio::test]
    async fn a_recheck_reads_only_the_unread_objects_and_settles_them() {
        let (engine, fake) = s3_engine().await;
        for key in ["a.bin", "b.bin", "c.bin"] {
            engine
                .store(
                    crate::maintenance::gate::Admitted::for_test(),
                    "src",
                    key,
                    b"payload",
                    None,
                    Default::default(),
                )
                .await
                .unwrap();
            replicate(&engine, key).await;
        }
        let db = Mutex::new(JobsDb::in_memory("pw").unwrap());
        fake.fail("HEAD", "src/b.bin", 503, "SlowDown", u32::MAX);
        fake.fail("HEAD", "dst/c.bin", 503, "SlowDown", u32::MAX);
        let audit = parity_audit(&engine, &rule(&[]), 1_000, Some(&db), None)
            .await
            .unwrap();
        assert_eq!(audit.unresolved, 2);
        let kept: Vec<_> = audit
            .unresolved_keys
            .iter()
            .map(|k| k.dest_key.as_str())
            .collect();
        assert_eq!(kept, ["b.bin", "c.bin"]);
        assert!(audit.unresolved_keys.iter().all(|k| k.source_key.is_some()));
        assert_eq!(audit.verdict, Verdict::Incomplete);

        // c.bin's destination still fails; b.bin reads now.
        fake.clear_faults();
        fake.fail("HEAD", "dst/c.bin", 503, "SlowDown", u32::MAX);
        fake.clear();
        let once = parity_recheck_unresolved(&engine, &rule(&[]), &audit, Some(&db), None)
            .await
            .unwrap();
        assert!(
            !fake
                .requests()
                .iter()
                .any(|r| r.contains("list-type=2")
                    && !crate::storage::fake_s3::is_facts_upkeep_list(r)),
            "a re-check lists nothing: {:?}",
            fake.requests()
        );
        assert_eq!(count(&fake, |r| r.starts_with("HEAD /src/a.bin")), 0);
        assert_eq!((once.matched, once.unresolved), (audit.matched + 1, 1));
        assert_eq!(once.unresolved_keys.len(), 1);
        assert_eq!(once.unresolved_keys[0].dest_key, "c.bin");
        assert_eq!(once.verdict, Verdict::Incomplete);
        assert_eq!(once.scanned_at, audit.scanned_at);
        assert!(once.rechecked_at.is_some());

        fake.clear_faults();
        let twice = parity_recheck_unresolved(&engine, &rule(&[]), &once, Some(&db), None)
            .await
            .unwrap();
        assert_eq!((twice.matched, twice.unresolved), (3, 0));
        assert!(twice.in_sync, "{}", twice.verdict_summary);
        assert_eq!(twice.verdict, Verdict::Safe);

        // The rows the re-checks wrote answer the next audit: no HEAD.
        fake.clear();
        let next = parity_audit(&engine, &rule(&[]), 1_000, Some(&db), None)
            .await
            .unwrap();
        assert!(next.in_sync);
        assert_eq!(
            count(&fake, |r| r.starts_with("HEAD /")),
            0,
            "{:?}",
            fake.requests()
        );
    }

    /// From the accounting work (agent F): a parity prune deleted its rows
    /// but left their pages in the file, which the sync uploads whole.
    #[tokio::test]
    async fn a_parity_prune_gives_its_pages_back() {
        let dir = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let mut db = JobsDb::open_or_create(&dir.path().join("c.db"), "pw").unwrap();
        let entries: Vec<(String, ParityCacheEntry)> = (0..20_000)
            .map(|i| {
                (
                    format!("gone/key-{i:06}-{}", "x".repeat(64)),
                    ParityCacheEntry {
                        sha256: Some("s".repeat(64)),
                        size: 1,
                        etag: Some("e".repeat(32)),
                        stored_etag: Some("e".repeat(32)),
                        created_at: None,
                    },
                )
            })
            .collect();
        db.parity_cache_put_many("r", ParitySide::Source, &entries, 1)
            .unwrap();
        let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(
            crate::storage::FilesystemBackend::new(crate::storage::marked_root(data.path()))
                .await
                .unwrap(),
        );
        let engine =
            DeltaGliderEngine::new_with_backend(Arc::new(backend), &Config::default(), None);
        for b in ["src", "dst"] {
            engine.create_bucket(b).await.unwrap();
        }
        let db = Mutex::new(db);
        parity_audit(&engine, &rule(&[]), 1_000, Some(&db), None)
            .await
            .unwrap();
        let db = db.into_inner();
        assert!(rows(&db, "src").is_empty());
        let free: i64 = db
            .conn
            .pragma_query_value(None, "freelist_count", |r| r.get(0))
            .unwrap();
        assert!(
            free < 16,
            "{free} free pages stay in the file after the prune"
        );
    }
}
