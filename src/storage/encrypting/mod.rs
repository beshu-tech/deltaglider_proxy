// SPDX-License-Identifier: BUSL-1.1

//! Transparent encryption at rest for any StorageBackend (issue #120).
//!
//! `EncryptingBackend<B>` wraps one raw backend. A write to a bucket that
//! encrypts stores a format-v2 body (`v2.rs`: per-object keys, 64 KiB
//! authenticated frames, key commitment) and sealed metadata (`seal.rs`:
//! the facts bound to the object's location, no hashes in clear). Every
//! read of a body or of metadata goes through THE read rule
//! (`present_raw`): a sealed object opens with the key its fingerprint
//! names; an object without a seal is served only where the bucket
//! writes plaintext, or as history while the bucket's conversion window
//! is open
//! (`conversion.rs`); the re-encrypt job reads every one of them.
//! Callers above the wrapper see the logical object, with the markers
//! `dg-encrypted: v2` and `dg-encryption-key-id: <id>`; the raw stored
//! metadata never leaves the wrapper.
//!
//! # Layout
//!
//! `v2.rs`: the format (pure). `seal.rs`: sealed metadata, the keyring by
//! fingerprint and the read rule (pure). `format.rs`: the key type and the
//! marker names. `witness.rs`: the node-local gate of the encryption
//! witness. This file: the wrapper.

#[cfg(test)]
mod bucket_tests;
pub mod conversion;
#[cfg(test)]
mod conversion_tests;
mod encrypts_record;
mod format;
#[cfg(test)]
mod read_rule_tests;
pub(crate) mod seal;
mod sentinel;
#[cfg(test)]
mod sentinel_tests;
#[cfg(test)]
mod tests;
mod token_heal;
pub(crate) mod v2;
mod witness;

pub use token_heal::LISTING_TOKEN_MISSES;

pub use seal::{ENCRYPTION_MARKER_KEYS, PRESENTED_MARKER_VALUE};

pub use encrypts_record::EncryptsRecord;
pub use format::*;
pub use sentinel::KeySentinel;
pub use witness::{WitnessGate, WitnessGateState, WITNESS_BACKEND_DEFAULT, WITNESS_CLIENT_REFUSAL};

/// What a client sees when a write names a bucket that another bucket lists in
/// `previous_locations`. One fixed text: no bucket name, no key id.
pub const RESERVED_CLIENT_REFUSAL: &str =
    "this bucket name is listed in the encryption.previous_locations setting of another bucket, so \
     writes to it are refused. Reads and deletes keep working. Remove the name from \
     previous_locations to write to this bucket";

/// Reads of a sealed object that opened at a `previous_locations` bucket,
/// by the bucket that read it. It falls to zero when the restore is done.
pub static PREVIOUS_LOCATION_READS: std::sync::LazyLock<prometheus::IntCounterVec> =
    std::sync::LazyLock::new(|| {
        prometheus::IntCounterVec::new(
            prometheus::Opts::new(
                "deltaglider_encryption_previous_location_reads_total",
                "Reads of a sealed object that opened at a previous location of its bucket",
            ),
            &["bucket"],
        )
        .expect("valid metric")
    });

/// The id of a key that the config does not name: `fp-` and the hex of
/// its v2 fingerprint (issue #120). It depends on the key alone, so the
/// same key has the same id on every backend and a rename changes nothing.
pub fn fingerprint_label(key: &EncryptionKey) -> String {
    sentinel::label(&v2::SiteKey::new(key).fingerprint())
}

use super::io_to_storage_error;
use super::list_size_cache::{ListedSize, ResolveListed};
use super::traits::{
    BulkListing, ByteStream, DelegatedListResult, LiteScanResult, MultipartUpload, ObjectRead,
    PutBody, RangeRead, ReferenceSource, SmallBody, StorageBackend, StorageBackendExt,
    StorageError, StoredObject, StoredWrite, UploadedPart,
};
use crate::deltaglider::spool::{Spool, SpoolBudget};
use crate::types::FileMetadata;
use arc_swap::ArcSwap;
use bytes::Bytes;
use std::sync::Arc;

/// Drop the at-rest encryption markers (and the seal) from an object's
/// user metadata, so a SUBSEQUENT write decides them fresh. The single home
/// of the marker set ([`ENCRYPTION_MARKER_KEYS`]): used by the re-encrypt
/// job, the delta-passthrough ship and the copy paths above this module.
pub(crate) fn strip_encryption_markers(
    user_metadata: &mut std::collections::HashMap<String, String>,
) {
    user_metadata.retain(|k, _| !seal::is_marker_key(k));
}

/// The wrapper OWNS its markers: a write stores only its own decision. Any
/// copy the caller carries (a client's `x-amz-meta-dg-sealed`, a sync tool
/// replaying GET metadata into a PUT) is dropped first.
fn without_markers(metadata: &FileMetadata) -> FileMetadata {
    let mut meta = metadata.derive();
    strip_encryption_markers(&mut meta.user_metadata);
    meta.listing_token = Default::default();
    meta
}

/// A listed entry of a bucket that shows the stored ETag: a listing names
/// the stored object's ETag in `md5` until its facts replace it, a HEAD in
/// `backend_version`. Taken here, before any facts are applied.
fn stamp_listed_etag(raw: &mut FileMetadata) {
    if raw.opaque_etag.is_some() {
        return;
    }
    let listed = (raw.is_unresolved_delta_stub() || !raw.is_delta()) && !raw.md5.is_empty();
    raw.opaque_etag = raw
        .backend_version
        .as_deref()
        .map(crate::types::quote_etag)
        .or_else(|| listed.then(|| crate::types::quote_etag(&raw.md5)));
}

/// A spool refusal is back-pressure: `Throttled` reaches the client as a
/// retryable 503 SlowDown.
fn spool_error(e: std::io::Error) -> StorageError {
    if e.kind() == crate::deltaglider::spool::CONTENDED {
        StorageError::Throttled(e.to_string())
    } else {
        io_to_storage_error(e)
    }
}

/// Controls what the wrapper does on writes. Reads always decrypt
/// tagged objects regardless of this flag.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WriteMode {
    /// Default: encrypt writes when `key` is Some, pass through
    /// when None.
    #[default]
    Encrypt,
    /// Writes always skip encryption — even when a `key` is present.
    /// Used by the decrypt-only shim during a proxy-AES → native-SSE
    /// mode transition: the wrapper keeps the legacy proxy key so
    /// old objects still decrypt on read, but new writes go through
    /// unencrypted (the inner `S3Backend` is already configured with
    /// native SSE and encrypts server-side on its own).
    PassThrough,
    /// The backend's mode encrypts (`aes256-gcm-proxy`) but no key is
    /// configured. Every object write fails with
    /// [`StorageError::Encryption`]: a backend that the operator set to
    /// encrypt never stores plaintext (issue #116). Reads keep working
    /// (plaintext objects, and the legacy key when one is set).
    Refuse,
}

/// The error of a write under [`WriteMode::Refuse`].
pub(crate) const NO_KEY_WRITE_REFUSAL: &str = "this backend is in aes256-gcm-proxy mode but no \
     key is configured, so the proxy refuses the write instead of storing plaintext. Set \
     encryption.key (or the DGP_*_ENCRYPTION_KEY env var) for the backend, or change its mode";

/// Hot-reloadable encryption configuration of one raw backend.
///
/// `key` is the site key that writes of this backend use. Every key here
/// (`key`, `legacy_key`, `keyring`, the bucket overrides' keys) goes into
/// one ring indexed by its fingerprint: a read opens an object with the key
/// that the object's seal names by fingerprint, never by id and never by
/// trying keys in turn. Key ids are labels in the ring only: they are not
/// stored with an object, and callers see the id of the key that opened it
/// as `dg-encryption-key-id`.
///
/// `legacy_key` holds the PREVIOUS key after a mode transition (for
/// example proxy AES to native SSE), so the history stays readable
/// without a rewrite up front.
#[derive(Default)]
pub struct EncryptionConfig {
    pub key: Option<EncryptionKey>,
    /// The label of `key`. Without an explicit id in the YAML, the engine
    /// uses [`fingerprint_label`] of the key.
    pub key_id: Option<String>,
    /// Write-path policy. `Encrypt` (default) follows the key:
    /// encrypt when Some, passthrough when None. `PassThrough`
    /// forces passthrough regardless of key presence — used by the
    /// decrypt-only shim.
    pub write_mode: WriteMode,
    /// The PREVIOUS key after a mode transition: in the ring for reads,
    /// never used to write.
    pub legacy_key: Option<EncryptionKey>,
    /// Id paired with `legacy_key`. Same shape rules as `key_id`.
    pub legacy_key_id: Option<String>,
    /// Per-bucket write policy (issue #116), indexed by the REAL bucket
    /// name that this wrapper receives (the router has already mapped a
    /// virtual name or an alias to it). A bucket that is not here writes
    /// with the backend's own `key` / `write_mode` above.
    pub buckets: std::collections::HashMap<String, BucketKeys>,
    /// Every other key on this raw backend (the bucket overrides' keys and
    /// legacy keys), indexed by key id. They are in the ring, so a bucket
    /// reads its history under the backend's key, a rotated key, or a
    /// removed override.
    pub keyring: std::collections::HashMap<String, EncryptionKey>,
    /// The backend's own `opaque_etag` (a bucket in `buckets` uses its own).
    pub opaque_etag: bool,
    /// Real bucket names that a bucket on any backend lists in
    /// `previous_locations`, each with the listing bucket; empty when this
    /// backend holds no proxy key. No write creates or fills such a bucket;
    /// reads and deletes are not touched. Built from the config, no I/O.
    pub reserved: std::collections::HashMap<String, String>,
    /// Every key above, by fingerprint (built on first use).
    pub(crate) ring: std::sync::OnceLock<seal::Keyring>,
}

/// One raw backend's policy slot and the config an engine publishes into it.
pub type PolicySlot = (
    String,
    Arc<ArcSwap<EncryptionConfig>>,
    Arc<EncryptionConfig>,
);

/// The encryption-policy slots of the raw backends, shared by an engine
/// and the engine that replaces it (issue #116 review D). An engine
/// rebuild (a config apply) builds new wrappers; without a shared slot, a
/// copy that still runs on the old engine (a replication or lifecycle
/// run, a multipart upload) kept writing a bucket in the form it had
/// before the apply. The new engine publishes its configs into the shared
/// slots when it is installed, so every engine of the lineage writes with
/// the current per-bucket policy.
#[derive(Default)]
pub struct EncryptionPolicies {
    slots: parking_lot::Mutex<std::collections::HashMap<String, Arc<ArcSwap<EncryptionConfig>>>>,
    /// The witness gate that every wrapper of the lineage consults.
    witness: Arc<WitnessGate>,
    /// The backends without proven atomic writes (N2), for every wrapper
    /// of the lineage.
    atomicity: Arc<AtomicityGate>,
    /// The foreign-key sentinel of each slot (same keys as `slots`).
    sentinels: parking_lot::Mutex<std::collections::HashMap<String, Arc<KeySentinel>>>,
    /// The node's own record of the buckets that it encrypted (`encrypts_record.rs`).
    record: Arc<EncryptsRecord>,
    /// The bucket-change counter that every router of the lineage counts
    /// on, so a create or delete through an engine that an apply replaced
    /// ends the listing freshness of the new one.
    listing: Arc<crate::storage::ListingEpoch>,
}

impl EncryptionPolicies {
    /// The bucket-change counter of every router that shares these slots.
    pub fn listing_epoch(&self) -> Arc<crate::storage::ListingEpoch> {
        self.listing.clone()
    }

    /// The witness gate of every engine that shares these slots.
    pub fn witness_gate(&self) -> Arc<WitnessGate> {
        self.witness.clone()
    }

    /// The atomic-writes gate of every engine that shares these slots
    /// (filled by `coordination::BackendCapabilityCache`).
    pub fn atomicity_gate(&self) -> Arc<AtomicityGate> {
        self.atomicity.clone()
    }

    /// The record of the buckets that this node encrypted, for every engine
    /// of the lineage (`install` it once the jobs DB is open).
    pub fn encrypts_record(&self) -> Arc<EncryptsRecord> {
        self.record.clone()
    }

    /// The foreign-key sentinel of slot `key`: an engine rebuild keeps the
    /// evidence of the raw backend that it does not change.
    pub fn sentinel(&self, key: &str) -> Arc<KeySentinel> {
        self.sentinels
            .lock()
            .entry(key.to_string())
            .or_default()
            .clone()
    }

    /// The slot of `key` and remember `cfg` for [`Self::publish`]. A new
    /// slot starts with `cfg` (no engine reads it yet); an existing one
    /// keeps the value that the running engine uses until the publish.
    pub fn slot(
        &self,
        key: &str,
        cfg: EncryptionConfig,
        published: &mut Vec<PolicySlot>,
    ) -> Arc<ArcSwap<EncryptionConfig>> {
        let cfg = Arc::new(cfg);
        let slot = self
            .slots
            .lock()
            .entry(key.to_string())
            .or_insert_with(|| Arc::new(ArcSwap::new(cfg.clone())))
            .clone();
        published.push((key.to_string(), slot.clone(), cfg));
        slot
    }

    /// Store each config into its slot, and forget the slots that are not
    /// in `published` (an engine that still holds one keeps its `Arc`).
    pub fn publish(&self, published: &[PolicySlot]) {
        for (_, slot, cfg) in published {
            slot.store(cfg.clone());
        }
        self.slots
            .lock()
            .retain(|k, _| published.iter().any(|(p, _, _)| p == k));
        self.sentinels
            .lock()
            .retain(|k, _| published.iter().any(|(p, _, _)| p == k));
    }
}

/// The raw backends whose atomic writes are NOT proven now (no verdict,
/// unknown or non-CAS; `coordination::atomicity`). A wrapper on such a
/// backend makes none of its OWN writes into a bucket that encrypts with
/// the proxy (a listing token it would keep, a key claim): those buckets
/// are read-only or pending there, and reads keep working without them.
#[derive(Debug, Default)]
pub struct AtomicityGate {
    unproven: parking_lot::RwLock<std::collections::HashSet<String>>,
}

impl AtomicityGate {
    /// Replace the set of backends without proven atomic writes.
    pub fn set_unproven(&self, backends: std::collections::HashSet<String>) {
        *self.unproven.write() = backends;
    }

    /// Are the atomic writes of `backend` unproven?
    pub fn is_unproven(&self, backend: &str) -> bool {
        self.unproven.read().contains(backend)
    }
}

/// The write policy of one bucket with its own `encryption` override.
#[derive(Clone, Default)]
pub struct BucketKeys {
    /// The key new writes use (`None` with `WriteMode::Encrypt` = plaintext).
    pub key: Option<EncryptionKey>,
    pub key_id: Option<String>,
    pub write_mode: WriteMode,
    /// The bucket's decrypt-only key id, if any (its key is in the keyring).
    pub legacy_key_id: Option<String>,
    /// Real buckets whose sealed objects this bucket also opens (reads
    /// only, `previous_locations`).
    pub previous_locations: Vec<String>,
    /// The bucket shows the backend's stored ETag (`opaque_etag`).
    pub opaque_etag: bool,
    /// The native SSE headers of the bucket's writes (an S3 backend reads
    /// them per request through [`EncryptionConfig::native_for`]).
    /// `None` for a proxy-AES or plaintext override.
    pub native: crate::storage::NativeEncryptionConfig,
}

impl EncryptionConfig {
    /// Every key of this raw backend by fingerprint, with its id: the
    /// primary, the legacy key, and the keyring (bucket keys, retired keys).
    pub(crate) fn ring(&self) -> &seal::Keyring {
        self.ring.get_or_init(|| {
            let mut ring = seal::Keyring::default();
            if let (Some(k), Some(id)) = (&self.key, &self.key_id) {
                ring.insert(id, k);
            }
            if let (Some(k), Some(id)) = (&self.legacy_key, &self.legacy_key_id) {
                ring.insert(id, k);
            }
            for (id, k) in &self.keyring {
                ring.insert(id, k);
            }
            for b in self.buckets.values() {
                if let (Some(k), Some(id)) = (&b.key, &b.key_id) {
                    ring.insert(id, k);
                }
            }
            ring
        })
    }

    /// Does `bucket` (real name) show the stored ETag? A bucket with its own
    /// override uses its own flag, any other uses the backend's.
    pub(crate) fn opaque_etag(&self, bucket: &str) -> bool {
        self.buckets
            .get(bucket)
            .map_or(self.opaque_etag, |b| b.opaque_etag)
    }

    /// The bucket that reserves the real bucket `name` (see [`Self::reserved`]).
    pub(crate) fn reserved_by(&self, name: &str) -> Option<&str> {
        self.reserved.get(name).map(String::as_str)
    }

    /// The previous locations of `bucket` (real name), or none.
    pub(crate) fn previous_of(&self, bucket: &str) -> &[String] {
        self.buckets
            .get(bucket)
            .map_or(&[], |b| b.previous_locations.as_slice())
    }

    /// Can `bucket` hold a sealed object under this config? Only when a key
    /// is configured for it: its own key or legacy key, or the backend's
    /// key or legacy key, whether or not the bucket has an override. A
    /// bucket that inherited the backend key and then got `mode: none`
    /// (an override with no key) may hold objects sealed under the backend
    /// key, and a bucket that stopped encrypting keeps its key as
    /// `legacy_key_id` until a re-encrypt job has converted it. Pure.
    pub(crate) fn bucket_may_hold_sealed(&self, bucket: &str) -> bool {
        let own = self
            .buckets
            .get(bucket)
            .is_some_and(|b| b.key.is_some() || b.legacy_key_id.is_some());
        own || self.key.is_some() || self.legacy_key.is_some()
    }

    /// Which buckets of this raw backend can hold a sealed object, as text:
    /// the inputs of [`Self::bucket_may_hold_sealed`] and of the write mode,
    /// with no key and no key id. Pure.
    pub(crate) fn sealed_shape(&self) -> String {
        let mut buckets: Vec<String> = self
            .buckets
            .iter()
            .map(|(name, b)| {
                format!(
                    "{name}={:?}/{}/{}",
                    b.write_mode,
                    b.key.is_some(),
                    b.legacy_key_id.is_some()
                )
            })
            .collect();
        buckets.sort();
        format!(
            "{:?}/{}/{} [{}]",
            self.write_mode,
            self.key.is_some(),
            self.legacy_key.is_some(),
            buckets.join(" ")
        )
    }

    /// The prepared key of `key` (from the ring; a key that is not there,
    /// which the engine never builds, is prepared on the spot).
    fn site_of(&self, key: &EncryptionKey) -> Arc<v2::SiteKey> {
        let site = v2::SiteKey::new(key);
        match self.ring().get(&site.fingerprint()) {
            Some(entry) => entry.site.clone(),
            None => Arc::new(site),
        }
    }

    /// The native SSE mode of a bucket with its own override, or `None`
    /// when the bucket follows the backend.
    pub fn native_for(&self, bucket: &str) -> Option<crate::storage::NativeEncryptionConfig> {
        self.buckets.get(bucket).map(|b| b.native.clone())
    }
}

/// A whole stream in one buffer.
async fn collect_stream(stream: ByteStream) -> Result<Vec<u8>, StorageError> {
    use futures::TryStreamExt;
    // small: the callers are the magic sniff (a few bytes) and `get_object`, the whole-object read whose callers say why their object is small
    let parts: Vec<Bytes> = stream.try_collect().await?;
    let mut buf = Vec::with_capacity(parts.iter().map(|b| b.len()).sum());
    for p in parts {
        buf.extend_from_slice(&p);
    }
    Ok(buf)
}

/// Transparent encryption wrapper around any `StorageBackend`.
pub struct EncryptingBackend<B: StorageBackend> {
    /// Shared with the background token healer (`token_heal.rs`).
    inner: Arc<B>,
    config: Arc<ArcSwap<EncryptionConfig>>,
    /// The raw backend's name and the witness gate (multi-instance).
    witness: Option<(String, Arc<WitnessGate>)>,
    /// The foreign-key sentinel (`sentinel.rs`); `None` = no check.
    sentinel: Option<Arc<KeySentinel>>,
    /// The atomic-writes gate (named by the witness's backend name).
    atomicity: Option<Arc<AtomicityGate>>,
    /// The node's record of the buckets that it encrypted.
    record: Option<Arc<EncryptsRecord>>,
    /// Heals listing-token misses (`token_heal.rs`).
    healer: token_heal::TokenHealer,
    /// The conversion windows of this wrapper's buckets (`conversion.rs`).
    windows: conversion::WindowCache,
    /// Rate limit of the `encryption_marker_ignored` audit.
    ignored: conversion::IgnoredAudits,
    /// The config this wrapper's engine publishes when it is installed
    /// (`None`: the slot's value). The apply opens a conversion with it
    /// before the publish ([`conversion::ConversionOp::OpenAsBuilt`]).
    built: Option<Arc<EncryptionConfig>>,
}

impl<B: StorageBackend> EncryptingBackend<B> {
    pub fn new(inner: B, config: Arc<ArcSwap<EncryptionConfig>>) -> Self {
        Self {
            inner: Arc::new(inner),
            config,
            witness: None,
            sentinel: None,
            atomicity: None,
            record: None,
            healer: Default::default(),
            windows: Default::default(),
            ignored: Default::default(),
            built: None,
        }
    }

    /// Note the buckets that this wrapper seals, claims or converts in the
    /// node's own record.
    pub fn with_record(mut self, record: Arc<EncryptsRecord>) -> Self {
        self.record = Some(record);
        self
    }

    /// Note that `bucket` encrypts, by the first event `why`.
    async fn note_encrypts(&self, bucket: &str, why: &str) {
        if let Some(record) = &self.record {
            record.note(&self.conversion_identity(bucket), why).await;
        }
    }

    /// The config that this wrapper's engine publishes when installed.
    pub fn with_built(mut self, built: Arc<EncryptionConfig>) -> Self {
        self.built = Some(built);
        self
    }

    /// The built config, else the published one.
    fn built_config(&self) -> Arc<EncryptionConfig> {
        self.built
            .clone()
            .unwrap_or_else(|| self.config.load_full())
    }

    /// THE open of a conversion of `bucket` ([`conversion::OpenMode`]),
    /// with the BUILT config (the published one once the engine is
    /// installed): the apply opens it before the publish. A foreign marker
    /// is reported, never overwritten. No witness check: the witness
    /// judges the PUBLISHED config (the apply is how a disagreeing node
    /// converges), and the marker is sealed with the built config's key; a
    /// node without that key reads it as a closed window (availability
    /// only). The writes of the job that follows are witness-checked.
    async fn open_marker(
        &self,
        bucket: &str,
        window_secs: i64,
        mode: conversion::OpenMode,
    ) -> Result<conversion::OpenOutcome, StorageError> {
        if !(1..=i64::from(conversion::MAX_WINDOW_DAYS) * 86_400).contains(&window_secs) {
            return Err(StorageError::Other(format!(
                "a conversion window is 1 second to {} days, not {window_secs} seconds",
                conversion::MAX_WINDOW_DAYS
            )));
        }
        let cfg = self.built_config();
        let Some(site) = proxy_site(&cfg, bucket) else {
            return Err(StorageError::Encryption(format!(
                "bucket '{bucket}' does not encrypt with a proxy key: it has no conversion to \
                 open"
            )));
        };
        let identity = self.conversion_identity(bucket);
        let flight = self.windows.flight(bucket);
        let _one = flight.lock().await;
        let io = conversion::OnBackend {
            backend: self.inner.as_ref(),
            bucket,
        };
        let outcome =
            conversion::open_or_reuse(&io, cfg.ring(), &site, &identity, window_secs, mode).await?;
        if let Some((f, v)) = outcome.marker() {
            self.cache_written(bucket, Some((f, v.to_string())));
        }
        if let conversion::OpenOutcome::Created(f, _) | conversion::OpenOutcome::Refreshed(f, _) =
            &outcome
        {
            tracing::info!(
                "encryption: opened the conversion of bucket '{bucket}' (run {}, cutoff {}, \
                 deadline {})",
                conversion::run_label(&f.run),
                f.cutoff,
                f.deadline
            );
        }
        Ok(outcome)
    }

    /// Test seam: store a marker of `bucket` with `fields` (for example a
    /// deadline in the past), sealed as this wrapper's opens do, without a
    /// clock. Fails when a marker exists.
    #[cfg(test)]
    pub(crate) async fn plant_marker_for_tests(&self, bucket: &str, fields: conversion::Fields) {
        let site = proxy_site(&self.built_config(), bucket).expect("the bucket encrypts");
        let body = conversion::seal(&site, &self.conversion_identity(bucket), &fields).unwrap();
        let written = self
            .inner
            .write_conversion_marker(bucket, super::MarkerWrite::Create(&body))
            .await
            .unwrap();
        assert_eq!(written, super::ClaimOutcome::Written);
    }

    /// Open the conversion of `bucket` for `window_secs` (1 second to
    /// [`conversion::MAX_WINDOW_DAYS`]) in [`conversion::OpenMode::Resume`]:
    /// a marker of this bucket is kept as it is, else one is created whose
    /// cutoff is the backend's clock. Returns the run id. Refused for a
    /// bucket that does not encrypt and for a marker that this proxy
    /// cannot open.
    pub async fn open_conversion_secs(
        &self,
        bucket: &str,
        window_secs: i64,
    ) -> Result<conversion::RunId, StorageError> {
        let outcome = self
            .open_marker(bucket, window_secs, conversion::OpenMode::Resume)
            .await?;
        match outcome.marker() {
            Some((f, _)) => Ok(f.run),
            None => Err(StorageError::Encryption(format!(
                "bucket '{bucket}' holds a conversion marker that this proxy cannot open \
                 (another key or format, or an edited marker); the proxy does not overwrite it"
            ))),
        }
    }

    /// Refuse writes to a bucket that holds objects sealed with a key that
    /// this backend does not have (`sentinel.rs`).
    pub fn with_sentinel(mut self, sentinel: Arc<KeySentinel>) -> Self {
        self.sentinel = Some(sentinel);
        self
    }

    /// THE witness check (issue #116 P3): a node whose encryption of this
    /// bucket disagrees with the other instances (or cannot confirm that it
    /// agrees) never writes it, also not a metadata rewrite or a folder
    /// marker (an S3 self-copy carries this node's SSE headers). Every
    /// mutating method calls it first (source guard
    /// `every_write_method_checks_the_witness`).
    fn check_witness(&self, bucket: &str) -> Result<(), StorageError> {
        match self
            .witness
            .as_ref()
            .and_then(|(name, gate)| gate.refusal(name, bucket))
        {
            Some(detail) => {
                // The detail names the backend, the bucket and the keys: the
                // log and the admin status have it, the caller does not.
                tracing::debug!("encryption witness refused a write: {detail}");
                Err(StorageError::WritesRefused(
                    WITNESS_CLIENT_REFUSAL.to_string(),
                ))
            }
            None => Ok(()),
        }
    }

    /// A bucket that another bucket lists in `previous_locations` takes no
    /// write: its objects stay readable, and nothing new can be sealed for
    /// its name. Config-derived, so a boot, a new backend and a backend
    /// that is down all see it.
    fn check_reserved(&self, bucket: &str) -> Result<(), StorageError> {
        match self.config.load().reserved_by(bucket) {
            Some(holder) => {
                tracing::warn!(
                    "encryption: a write to '{bucket}' is refused: bucket '{holder}' lists it \
                     in encryption.previous_locations"
                );
                Err(StorageError::BucketReserved(
                    RESERVED_CLIENT_REFUSAL.to_string(),
                ))
            }
            None => Ok(()),
        }
    }

    /// THE write check: the witness, the reserved names, then the foreign-key sentinel. Every
    /// mutating method calls it first (source guard
    /// `every_write_method_checks_the_witness`).
    async fn check_write(&self, bucket: &str) -> Result<(), StorageError> {
        self.check_write_unless(bucket, false).await
    }

    /// [`Self::check_write`]; `delete`: the write only removes an object,
    /// which the sentinel allows (the proxy must stay able to remove what
    /// it wrote by mistake).
    async fn check_write_unless(&self, bucket: &str, delete: bool) -> Result<(), StorageError> {
        self.check_witness(bucket)?;
        if !delete {
            self.check_reserved(bucket)?;
        }
        let Some(sentinel) = self.sentinel.as_ref().filter(|_| !delete) else {
            return Ok(());
        };
        let cfg = self.config.load_full();
        // A bucket in `WriteMode::Refuse` stores nothing that a key could
        // read or not: its content writes fail on their own, and a folder
        // marker or a metadata rewrite keeps its old behaviour.
        let Ok(site) = self.write_key(bucket) else {
            return Ok(());
        };
        let write = site.as_ref().map(|s| s.fingerprint());
        // A write that seals comes next: the node remembers the bucket first.
        if write.is_some() {
            self.note_encrypts(bucket, "sealed a write").await;
        }
        let held = |fp: &sentinel::Fingerprint| cfg.ring().get(fp).is_some();
        let now = std::time::Instant::now;
        let mut refusal = sentinel.refusal(bucket, now(), held);
        if refusal.is_none()
            && (sentinel.probe_due(bucket, now()) || sentinel.claim_due(bucket, now(), held, write))
        {
            let lock = sentinel.lock(bucket);
            let _one = lock.lock().await;
            if sentinel.probe_due(bucket, now()) {
                let found = match self.probe_keys(bucket, cfg.ring()).await {
                    Ok(found) => Some(found),
                    Err(StorageError::BucketNotFound(_) | StorageError::NotFound(_)) => {
                        Some(Vec::new())
                    }
                    Err(e) => {
                        tracing::debug!("encryption: key probe of bucket '{bucket}': {e}");
                        None
                    }
                };
                let failed = found.is_none();
                if sentinel.probed(bucket, found, now()) {
                    tracing::warn!(
                        "encryption: the key probe of bucket '{bucket}' failed; writes go ahead \
                         on the other evidence, and the probe is tried again in {}s",
                        sentinel::FAILED_TTL.as_secs()
                    );
                } else if !failed {
                    tracing::debug!("encryption: probed bucket '{bucket}'");
                }
            }
            // The probe and the sightings first: a writer never claims a
            // bucket that holds another key.
            refusal = sentinel.refusal(bucket, now(), held);
            if refusal.is_none()
                && sentinel.claim_due(bucket, now(), held, write)
                && !self.own_writes_skipped(bucket)
            {
                if let Err(e) = self.settle_claim(sentinel, bucket, held, write).await {
                    if sentinel.claim_failed(bucket, now()) {
                        tracing::warn!(
                            "encryption: the key claim of bucket '{bucket}' could not be read or \
                             written, writes go ahead on the other evidence and the claim is \
                             tried again in {}s: {e}",
                            sentinel::FAILED_TTL.as_secs()
                        );
                    }
                }
                refusal = sentinel.refusal(bucket, now(), held);
            }
        }
        let Some(r) = refusal else {
            return Ok(());
        };
        let write_key = site.as_ref().map(|site| {
            cfg.ring()
                .get(&site.fingerprint())
                .map_or_else(|| sentinel::label(&site.fingerprint()), |e| e.id.clone())
        });
        Err(StorageError::KeyNotHeld {
            key: sentinel::label(&r.fingerprint),
            write: true,
            detail: sentinel::refusal_detail(bucket, &r, write_key.as_deref()),
        })
    }

    /// Read the key claim of `bucket` and apply [`sentinel::claim_action`]:
    /// create, replace or remove it with a conditional write, and read it
    /// again when another writer changed it first.
    async fn settle_claim(
        &self,
        sentinel: &KeySentinel,
        bucket: &str,
        held: impl Fn(&sentinel::Fingerprint) -> bool,
        write: Option<sentinel::Fingerprint>,
    ) -> Result<(), StorageError> {
        use super::{ClaimOutcome, ClaimWrite};
        use sentinel::ClaimAction;
        let write_label = write.as_ref().map(sentinel::label);
        for _ in 0..3 {
            let claim = self.inner.read_key_claim(bucket).await?;
            let parsed = claim
                .as_ref()
                .map(|c| sentinel::parse_label(&c.fingerprint));
            let version = claim.as_ref().map_or("", |c| c.version.as_str());
            let now = std::time::Instant::now;
            let (op, after) = match (sentinel::claim_action(parsed, &held, write), &write_label) {
                (ClaimAction::Keep | ClaimAction::Refuse(_), _) => {
                    let fp = parsed.flatten();
                    sentinel.claim_seen(bucket, fp, fp.is_some() && fp == write, now());
                    return Ok(());
                }
                (ClaimAction::Create, Some(label)) => (ClaimWrite::Create(label), write),
                (ClaimAction::Replace, Some(label)) => (
                    ClaimWrite::Replace {
                        fingerprint: label,
                        version,
                    },
                    write,
                ),
                (ClaimAction::Remove, _) => (ClaimWrite::Remove { version }, None),
                (ClaimAction::Create | ClaimAction::Replace, None) => {
                    unreachable!("claim_action creates or replaces only for a write key")
                }
            };
            match self.inner.write_key_claim(bucket, op).await? {
                ClaimOutcome::Written => {
                    tracing::info!(
                        "encryption: key claim of bucket '{bucket}' is now {}",
                        after.as_ref().map_or("none".to_string(), sentinel::label)
                    );
                    sentinel.claim_seen(bucket, after, true, now());
                    return Ok(());
                }
                ClaimOutcome::Lost => continue,
            }
        }
        Err(StorageError::Throttled(format!(
            "the key claim of bucket '{bucket}' changed three times while this proxy wrote it"
        )))
    }

    /// The fingerprints of the keys that sealed a sample of `bucket`, with
    /// an object each: one bounded flat listing page from the root (whose
    /// raw metadata already carries the seal on a filesystem), the listing
    /// tokens of that page, then a HEAD of a few baselines and of objects
    /// spread over the page. Stops at the first key that `ring` lacks. A
    /// backend that cannot list a bounded page is not sampled.
    async fn probe_keys(
        &self,
        bucket: &str,
        ring: &seal::Keyring,
    ) -> Result<Vec<(sentinel::Fingerprint, String)>, StorageError> {
        let Some(page) = self
            .inner
            .list_objects_delegated(bucket, "", None, sentinel::PROBE_LIST, None)
            .await?
        else {
            return Ok(Vec::new());
        };
        let mut found = Vec::new();
        let foreign = |found: &[(sentinel::Fingerprint, String)]| {
            found.iter().any(|(fp, _)| ring.get(fp).is_none())
        };
        for (key, meta) in &page.objects {
            if let Ok(Some(sealed)) = seal::sealed_of(meta) {
                found.push((sealed.fp, key.clone()));
            }
        }
        let tokens = self.inner.listing_tokens(bucket, &page.objects).await;
        for ((key, _), token) in page.objects.iter().zip(tokens) {
            if let Some(fp) = token.and_then(|t| v2::token_fingerprint(&t.token)) {
                found.push((fp, key.clone()));
            }
        }
        if foreign(&found) || !found.is_empty() && page.objects.len() == found.len() {
            return Ok(found);
        }
        // Baselines first: one reference stands for its whole deltaspace.
        let mut heads: Vec<(String, StoredObject<'_>, String)> = page
            .reference_prefixes
            .iter()
            .flatten()
            .take(sentinel::PROBE_HEADS / 2)
            .map(|prefix| {
                let key = object_name(prefix, StoredObject::Reference);
                (prefix.clone(), StoredObject::Reference, key)
            })
            .collect();
        let files: Vec<_> = page
            .objects
            .iter()
            .filter(|(key, _)| !key.ends_with('/'))
            .collect();
        let room = sentinel::PROBE_HEADS - heads.len();
        let step = files.len().div_ceil(room.max(1)).max(1);
        for (key, meta) in files.iter().step_by(step).take(room) {
            let (prefix, name) = key.rsplit_once('/').unwrap_or(("", key.as_str()));
            let object = if meta.is_delta() {
                StoredObject::Delta(name)
            } else {
                StoredObject::Passthrough(name)
            };
            heads.push((prefix.to_string(), object, key.to_string()));
        }
        for (prefix, object, key) in heads {
            let raw = self.inner.head_object(bucket, &prefix, object).await;
            // An object deleted since the listing is no evidence either way.
            let Ok(raw) = raw else { continue };
            if let Ok(Some(sealed)) = seal::sealed_of(&raw) {
                found.push((sealed.fp, key));
                if foreign(&found) {
                    break;
                }
            }
        }
        Ok(found)
    }

    /// Skip this wrapper's own writes (listing tokens, key claims) into a
    /// bucket that encrypts with the proxy while the atomic writes of this
    /// raw backend (the [`Self::with_witness`] name) are unproven.
    pub fn with_atomicity(mut self, gate: Arc<AtomicityGate>) -> Self {
        self.atomicity = Some(gate);
        self
    }

    /// Must this wrapper skip its own writes into `bucket` (N2)? The
    /// bucket encrypts with the proxy, and this backend's atomic writes
    /// are unproven.
    fn own_writes_skipped(&self, bucket: &str) -> bool {
        let unproven = match (&self.atomicity, &self.witness) {
            (Some(gate), Some((name, _))) => gate.is_unproven(name),
            _ => false,
        };
        unproven && matches!(self.write_key(bucket), Ok(Some(_)))
    }

    /// Refuse the writes that the witness gate names for raw backend `name`.
    /// `name` is also the backend in the storage identity of a conversion
    /// marker.
    pub fn with_witness(mut self, name: &str, gate: Arc<WitnessGate>) -> Self {
        self.witness = Some((name.to_string(), gate));
        self
    }

    /// The storage identity that a conversion marker of the real bucket
    /// `bucket` binds: `backend \0 bucket`, with this raw backend's name
    /// (the name that [`Self::with_witness`] gave; `default` without one).
    fn conversion_identity(&self, bucket: &str) -> String {
        let backend = self.witness.as_ref().map_or("default", |(n, _)| n.as_str());
        crate::storage::routing::backend_storage_identity(backend, bucket)
    }

    /// The conversion window of `bucket` (`conversion.rs`): cached for
    /// [`conversion::TTL`], one marker read per bucket at a time, the
    /// deadline checked against the backend clock on every call. A failed
    /// read is a closed window (fail closed), cached for
    /// [`conversion::FAILED_TTL`]. The reads of unsealed objects consult
    /// it (`present`).
    pub async fn window_of(&self, bucket: &str) -> conversion::Window {
        self.window_and_freshness(bucket).await.0
    }

    /// [`Self::window_of`], and whether this call read the marker (`true`)
    /// or found the window cached.
    async fn window_and_freshness(&self, bucket: &str) -> (conversion::Window, bool) {
        let wall = || chrono::Utc::now().timestamp();
        if let Some(w) = self
            .windows
            .cached(bucket, std::time::Instant::now(), wall())
        {
            return (w, false);
        }
        let flight = self.windows.flight(bucket);
        let _one = flight.lock().await;
        if let Some(w) = self
            .windows
            .cached(bucket, std::time::Instant::now(), wall())
        {
            return (w, false);
        }
        (self.read_window(bucket).await, true)
    }

    /// Read the marker of `bucket` and cache its window. The caller holds
    /// the bucket's flight lock.
    async fn read_window(&self, bucket: &str) -> conversion::Window {
        let wall = chrono::Utc::now().timestamp();
        let now = std::time::Instant::now();
        match self.inner.read_conversion_marker(bucket).await {
            Ok(read) => {
                let server_now = read.server_now.unwrap_or(wall);
                let cfg = self.config.load();
                let fields = read.marker.as_ref().and_then(|m| {
                    conversion::open_fields(
                        &m.content,
                        cfg.ring(),
                        &self.conversion_identity(bucket),
                    )
                });
                self.windows.store_fields(bucket, fields);
                let window = match &read.marker {
                    Some(m) => {
                        let w = conversion::open(
                            m,
                            cfg.ring(),
                            &self.conversion_identity(bucket),
                            server_now,
                        );
                        if !w.is_open() {
                            self.marker_ignored(bucket, m, server_now);
                        }
                        w
                    }
                    None => conversion::Window::Closed,
                };
                self.windows.store(
                    bucket,
                    window.clone(),
                    now,
                    wall,
                    read.server_now,
                    conversion::TTL,
                );
                window
            }
            Err(e) => {
                tracing::warn!(
                    "encryption: the conversion marker of bucket '{bucket}' could not be read, \
                     the window counts as closed: {e}"
                );
                self.windows.store(
                    bucket,
                    conversion::Window::Closed,
                    now,
                    wall,
                    None,
                    conversion::FAILED_TTL,
                );
                self.windows.store_fields(bucket, None);
                conversion::Window::Closed
            }
        }
    }

    /// A stored marker of `bucket` counts as closed: log it, and audit
    /// `encryption_marker_ignored` at most once per
    /// [`conversion::IGNORED_AUDIT_EVERY`] per bucket (a deadline that
    /// passed while no job ran is audited this way too).
    fn marker_ignored(&self, bucket: &str, marker: &super::ConversionMarker, server_now: i64) {
        let cfg = self.config.load();
        let why = match conversion::open_fields(
            &marker.content,
            cfg.ring(),
            &self.conversion_identity(bucket),
        ) {
            Some(f) if server_now >= f.deadline => format!(
                "the conversion (run {}) passed its deadline before it finished; resume the \
                 re-encrypt job to extend it",
                conversion::run_label(&f.run)
            ),
            Some(_) => "the conversion window is not open".to_string(),
            None => "the marker does not open with this bucket's keys (another key, storage \
                     or format, or an edited marker)"
                .to_string(),
        };
        tracing::warn!(
            "encryption: the conversion marker of bucket '{bucket}' is ignored, the window is \
             closed: {why}"
        );
        if self.ignored.take(bucket, std::time::Instant::now()) {
            crate::audit::audit_log(
                "encryption_marker_ignored",
                "system",
                &why,
                &axum::http::HeaderMap::new(),
                bucket,
                "",
            );
        }
    }

    /// The window of `bucket` after a refused plaintext read: when the
    /// cached window is not open, read the marker again (one read per
    /// bucket at a time, at most once per [`conversion::REFUSAL_REFRESH`]),
    /// so a window that another node opened takes effect at once.
    pub async fn refresh_after_refusal(&self, bucket: &str) -> conversion::Window {
        let flight = self.windows.flight(bucket);
        let one = flight.lock().await;
        if self
            .windows
            .take_refusal_refresh(bucket, std::time::Instant::now())
        {
            return self.read_window(bucket).await;
        }
        drop(one);
        self.window_of(bucket).await
    }

    /// Close the conversion `run` of `bucket` by identity: remove the
    /// marker only if it is still this run's (`If-Match` on the version
    /// just read).
    pub async fn close_conversion(
        &self,
        bucket: &str,
        run: &conversion::RunId,
    ) -> Result<conversion::ByIdentity, StorageError> {
        self.check_write_unless(bucket, true).await?;
        let cfg = self.config.load_full();
        self.change_marker(bucket, &cfg, None, Some(run), |_| None)
            .await
    }

    /// Move the deadline of the conversion `run` of `bucket` to
    /// `deadline` by identity (a resume). The cutoff and the run id stay.
    pub async fn extend_conversion(
        &self,
        bucket: &str,
        run: &conversion::RunId,
        deadline: i64,
    ) -> Result<conversion::ByIdentity, StorageError> {
        self.check_write(bucket).await?;
        // The rewrite seals with the key that writes the bucket now (a
        // rotation moves the marker to the new key).
        let site = self.write_key(bucket).ok().flatten();
        let cfg = self.config.load_full();
        self.change_marker(bucket, &cfg, site.as_deref(), Some(run), |f| {
            Some(conversion::Fields {
                deadline: deadline.max(f.cutoff.saturating_add(1)),
                ..*f
            })
        })
        .await
    }

    /// THE write by identity of `bucket`'s marker with the keyring of
    /// `cfg` (`run: None`: any run of this bucket), through the window
    /// cache. `site` seals a replacement; a close needs none.
    async fn change_marker(
        &self,
        bucket: &str,
        cfg: &EncryptionConfig,
        site: Option<&v2::SiteKey>,
        run: Option<&conversion::RunId>,
        change: impl Fn(&conversion::Fields) -> Option<conversion::Fields>,
    ) -> Result<conversion::ByIdentity, StorageError> {
        let identity = self.conversion_identity(bucket);
        let flight = self.windows.flight(bucket);
        let _one = flight.lock().await;
        let io = conversion::OnBackend {
            backend: self.inner.as_ref(),
            bucket,
        };
        let outcome =
            conversion::by_identity(&io, cfg.ring(), site, &identity, run, change).await?;
        match &outcome {
            conversion::ByIdentity::Done(fields, version) => {
                self.cache_written(bucket, fields.map(|f| (f, version.clone())));
            }
            conversion::ByIdentity::Absent => self.cache_written(bucket, None),
            conversion::ByIdentity::NotOurs | conversion::ByIdentity::Blocked => {
                tracing::warn!(
                    "encryption: the conversion marker of bucket '{bucket}' was not changed: \
                     {outcome:?}"
                );
            }
        }
        Ok(outcome)
    }

    /// The marker of `bucket` as stored now (a fresh read, not the cache),
    /// expired or not.
    pub async fn conversion_status(
        &self,
        bucket: &str,
    ) -> Result<conversion::MarkerState, StorageError> {
        let read = self.inner.read_conversion_marker(bucket).await?;
        let Some(marker) = read.marker else {
            return Ok(conversion::MarkerState::Absent);
        };
        let cfg = self.config.load();
        Ok(
            match conversion::open_fields(
                &marker.content,
                cfg.ring(),
                &self.conversion_identity(bucket),
            ) {
                Some(fields) => conversion::MarkerState::Ours {
                    fields,
                    server_now: read
                        .server_now
                        .unwrap_or_else(|| chrono::Utc::now().timestamp()),
                },
                None => conversion::MarkerState::Foreign,
            },
        )
    }

    /// One [`conversion::ConversionOp`] on `bucket`; a bucket that writes
    /// plaintext has no conversion.
    async fn conversion_control(
        &self,
        bucket: &str,
        op: conversion::ConversionOp,
    ) -> Result<conversion::ConversionReply, StorageError> {
        use conversion::{ConversionOp as Op, ConversionReply as Reply};
        // The apply's steps judge the bucket by the built config.
        match op {
            Op::Open { window_secs, mode } => {
                let opened = self.open_marker(bucket, window_secs, mode).await?;
                self.note_encrypts(bucket, "opened a conversion").await;
                return Ok(Reply::Opened(opened));
            }
            Op::CloseAsBuilt { run } => {
                let cfg = self.built_config();
                let changed = self
                    .change_marker(bucket, &cfg, None, run.as_ref(), |_| None)
                    .await?;
                self.note_encrypts(bucket, "closed a conversion").await;
                return Ok(Reply::Changed(changed));
            }
            Op::NoteEncrypts { why } => {
                self.note_encrypts(bucket, why).await;
                return Ok(Reply::Encrypts(Ok(true)));
            }
            Op::Encrypts => {
                let recorded = match &self.record {
                    Some(record) => record.recorded(&self.conversion_identity(bucket)).await,
                    None => Err("this backend keeps no record".to_string()),
                };
                return Ok(Reply::Encrypts(recorded));
            }
            _ => {}
        }
        if self.writes_plaintext(bucket) {
            return Ok(Reply::NotEncrypted);
        }
        Ok(match op {
            Op::Status => Reply::Status(self.conversion_status(bucket).await?),
            Op::CachedStatus => Reply::Status(self.cached_conversion_status(bucket).await),
            Op::Extend { run, deadline } => {
                Reply::Changed(self.extend_conversion(bucket, &run, deadline).await?)
            }
            Op::Close { run } => {
                let changed = self.close_conversion(bucket, &run).await?;
                self.note_encrypts(bucket, "closed a conversion").await;
                Reply::Changed(changed)
            }
            Op::Open { .. } | Op::CloseAsBuilt { .. } | Op::Encrypts | Op::NoteEncrypts { .. } => {
                unreachable!("answered above")
            }
        })
    }

    /// The marker state of `bucket` from the window cache (one marker read
    /// per [`conversion::TTL`]; this node's own writes update it).
    async fn cached_conversion_status(&self, bucket: &str) -> conversion::MarkerState {
        let wall = || chrono::Utc::now().timestamp();
        let now = std::time::Instant::now;
        let cached = match self.windows.cached_fields(bucket, now(), wall()) {
            Some(c) => c,
            None => {
                self.window_of(bucket).await;
                self.windows
                    .cached_fields(bucket, now(), wall())
                    .unwrap_or((None, wall()))
            }
        };
        match cached {
            (Some(fields), server_now) => conversion::MarkerState::Ours { fields, server_now },
            (None, _) => conversion::MarkerState::Absent,
        }
    }

    /// Cache the window that this node just wrote (`None`: closed).
    fn cache_written(&self, bucket: &str, written: Option<(conversion::Fields, String)>) {
        self.windows
            .store_fields(bucket, written.as_ref().map(|(f, _)| *f));
        let window = match written {
            Some((f, version)) => conversion::Window::Open {
                cutoff: f.cutoff,
                deadline: f.deadline,
                run: f.run,
                version,
            },
            None => conversion::Window::Closed,
        };
        self.windows.store(
            bucket,
            window,
            std::time::Instant::now(),
            chrono::Utc::now().timestamp(),
            None,
            conversion::TTL,
        );
    }
}

/// Where a stored object lives, for its seal.
/// The site key that `cfg` encrypts `bucket` with, when it encrypts with a
/// proxy key: the key of the conversion marker.
fn proxy_site(cfg: &EncryptionConfig, bucket: &str) -> Option<Arc<v2::SiteKey>> {
    let (mode, key) = match cfg.buckets.get(bucket) {
        Some(b) => (b.write_mode, &b.key),
        None => (cfg.write_mode, &cfg.key),
    };
    match (mode, key) {
        (WriteMode::Encrypt, Some(k)) => Some(cfg.site_of(k)),
        _ => None,
    }
}

fn object_of<'a>(variant: super::traits::ObjectVariant, filename: &'a str) -> StoredObject<'a> {
    match variant {
        super::traits::ObjectVariant::Delta => StoredObject::Delta(filename),
        super::traits::ObjectVariant::Passthrough => StoredObject::Passthrough(filename),
    }
}

/// `meta` named for the stored object: a delta or passthrough stores its
/// own filename as its original name, so a scan (which returns metadata
/// without keys) finds the location of its seal.
fn named(meta: &FileMetadata, object: StoredObject<'_>) -> FileMetadata {
    let mut m = meta.derive();
    if let StoredObject::Delta(f) | StoredObject::Passthrough(f) = object {
        m.original_name = f.to_string();
    }
    m
}

/// The stored object of a listed key: its folder, and the object in it.
fn listed_object<'a>(key: &'a str, meta: &FileMetadata) -> (&'a str, StoredObject<'a>) {
    let (prefix, name) = key.rsplit_once('/').unwrap_or(("", key));
    (prefix, stored_object_of(meta, name))
}

/// The stored object that `meta` describes, named `name` in its folder.
fn stored_object_of<'a>(meta: &FileMetadata, name: &'a str) -> StoredObject<'a> {
    if meta.is_reference() {
        StoredObject::Reference
    } else if meta.is_delta() {
        StoredObject::Delta(name)
    } else {
        StoredObject::Passthrough(name)
    }
}

/// The key of a stored object, for a message.
fn object_name(prefix: &str, object: StoredObject<'_>) -> String {
    let name = match object {
        StoredObject::Reference => "reference.bin",
        StoredObject::Delta(f) | StoredObject::Passthrough(f) => f,
    };
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}/{name}")
    }
}

/// A folder marker: never sealed, always readable.
fn is_folder(object: StoredObject<'_>) -> bool {
    matches!(object, StoredObject::Passthrough(f) if f.is_empty() || f.ends_with('/'))
}

/// The listing facts of sealed `facts`, or `None` without an ETag.
fn listing_facts_of(facts: &v2::SealedFacts) -> Option<v2::ListingFacts> {
    let (etag_digest, parts) = match (facts.multipart, facts.md5) {
        (Some((d, n)), _) => (d, n),
        (None, Some(md5)) => (md5, 0),
        (None, None) => return None,
    };
    Some(v2::ListingFacts {
        size: facts.file_size,
        etag_digest,
        parts,
    })
}

/// The listing-token maker of a sealed object (see `ListingTokenMaker`).
fn token_maker(
    site: Arc<v2::SiteKey>,
    bucket: &str,
    facts: &v2::SealedFacts,
) -> crate::types::ListingTokenMaker {
    let Some(lf) = listing_facts_of(facts) else {
        return Default::default();
    };
    let bucket = bucket.to_string();
    crate::types::ListingTokenMaker::new(move |key, etag, size| {
        site.listing_token(
            &v2::ListedAt {
                bucket: &bucket,
                stored_key: key,
                stored_etag: super::list_size_cache::bare_etag(etag),
                stored_size: size,
            },
            &lf,
        )
        .ok()
    })
}

/// A stored object, read: its presented metadata, and the keys of its
/// body when it is sealed.
struct Opened {
    meta: FileMetadata,
    sealed: Option<SealedBody>,
    /// The read rule's verdict on an object without a seal.
    unsealed: Option<seal::Unsealed>,
}

struct SealedBody {
    site: Arc<v2::SiteKey>,
    salt: [u8; v2::SALT_LEN],
    len: u64,
}

impl SealedBody {
    fn opener(&self) -> v2::ContentOpener {
        self.site.opener(self.salt)
    }
}

/// The caller's pin `source` against the presented metadata of the source
/// now: another version is the same `PreconditionFailed` the inner backends
/// return, never a copy of a version the caller did not read.
fn check_copy_pin(
    source: &FileMetadata,
    now: &FileMetadata,
    src: &super::traits::ObjectAt<'_>,
) -> Result<(), StorageError> {
    if super::traits::same_stored_generation(source, now) {
        return Ok(());
    }
    Err(StorageError::PreconditionFailed(format!(
        "{}/{}/{} changed before the copy",
        src.bucket, src.prefix, src.filename
    )))
}

/// Refuse a plaintext stream that begins with a `DGE<digit>` magic: a
/// proxy-encrypted body whose metadata was stripped. Joins short leading
/// chunks; never polls an ended stream.
fn sniff_dge_magic(inner: ByteStream) -> ByteStream {
    enum State {
        Initial(ByteStream),
        Passthrough(ByteStream),
        Done,
    }
    Box::pin(futures::stream::unfold(
        State::Initial(inner),
        |st| async move {
            use futures::StreamExt;
            match st {
                State::Initial(mut inner) => {
                    let mut head = bytes::BytesMut::new();
                    let mut ended = false;
                    while head.len() < v2::MAGIC.len() {
                        match inner.next().await {
                            Some(Ok(chunk)) => head.extend_from_slice(&chunk),
                            Some(Err(e)) => return Some((Err(e), State::Done)),
                            None => {
                                ended = true;
                                break;
                            }
                        }
                    }
                    if head.is_empty() {
                        return None;
                    }
                    if v2::has_dge_magic(&head) {
                        return Some((Err(stripped_marker_error()), State::Done));
                    }
                    let next = if ended {
                        State::Done
                    } else {
                        State::Passthrough(inner)
                    };
                    Some((Ok(head.freeze()), next))
                }
                State::Passthrough(mut inner) => inner
                    .next()
                    .await
                    .map(|item| (item, State::Passthrough(inner))),
                State::Done => None,
            }
        },
    ))
}

pub(super) fn stripped_marker_error() -> StorageError {
    StorageError::Encryption(
        "the object body is proxy-encrypted but its metadata names no encryption: the \
         metadata was stripped (for example by a backup or a copy without metadata). The \
         proxy refuses to serve ciphertext as plaintext"
            .into(),
    )
}

/// The plaintext of a whole sealed body as a stream: the header is read and
/// checked first, then the frames are decrypted one by one.
async fn open_body_stream(
    mut stream: ByteStream,
    body: &SealedBody,
) -> Result<ByteStream, StorageError> {
    use futures::StreamExt;
    let mut head: Vec<u8> = Vec::with_capacity(v2::HEADER_LEN);
    while head.len() < v2::HEADER_LEN {
        match stream.next().await {
            Some(chunk) => head.extend_from_slice(&chunk?),
            None => {
                return Err(StorageError::Encryption(
                    "the object body ends inside its header: it was truncated".into(),
                ))
            }
        }
    }
    let opener = body.opener();
    opener.check_header(&head[..v2::HEADER_LEN])?;
    let rest = Bytes::from(head.split_off(v2::HEADER_LEN));
    let frames: ByteStream = Box::pin(
        futures::stream::once(async move { Ok(rest) })
            .filter(|b: &Result<Bytes, StorageError>| {
                futures::future::ready(b.as_ref().map_or(true, |b| !b.is_empty()))
            })
            .chain(stream),
    );
    Ok(v2::decrypt_frames(frames, opener, 0, body.len, 0, None))
}

impl<B: StorageBackend> EncryptingBackend<B> {
    #[cfg(test)]
    pub(crate) fn inner(&self) -> &B {
        &self.inner
    }

    /// THE write-side decision for one REAL bucket: the bucket's own
    /// override when it has one (issue #116), else the backend's. `Err`
    /// under [`WriteMode::Refuse`]: the write must fail, never fall back
    /// to plaintext. `None`: the write stores plaintext.
    fn write_key(&self, bucket: &str) -> Result<Option<Arc<v2::SiteKey>>, StorageError> {
        self.check_witness(bucket)?;
        let cfg = self.config.load();
        let (mode, key) = match cfg.buckets.get(bucket) {
            Some(b) => (b.write_mode, &b.key),
            None => (cfg.write_mode, &cfg.key),
        };
        match mode {
            WriteMode::PassThrough => Ok(None),
            WriteMode::Refuse if cfg.buckets.contains_key(bucket) => {
                Err(StorageError::Encryption(format!(
                    "bucket '{bucket}' is in aes256-gcm-proxy mode but no key is configured, \
                     so the proxy refuses the write instead of storing plaintext. Set the \
                     bucket's encryption.key, or change its mode"
                )))
            }
            WriteMode::Refuse => Err(StorageError::Encryption(NO_KEY_WRITE_REFUSAL.to_string())),
            WriteMode::Encrypt => Ok(key.as_ref().map(|k| cfg.site_of(k))),
        }
    }

    /// True when a write to `bucket` stores plaintext under the config
    /// (no key, or native SSE). Not the witness: a node that the witness
    /// stops still reads the bucket by its config.
    fn writes_plaintext(&self, bucket: &str) -> bool {
        let cfg = self.config.load();
        let (mode, key) = match cfg.buckets.get(bucket) {
            Some(b) => (b.write_mode, &b.key),
            None => (cfg.write_mode, &cfg.key),
        };
        match mode {
            WriteMode::PassThrough => true,
            WriteMode::Refuse => false,
            WriteMode::Encrypt => key.is_none(),
        }
    }

    /// May a LIST of `bucket` trust the unauthenticated `!!1` listing facts?
    /// Only where no sealed object can exist and the read rule
    /// ([`seal::read_verdict`]) serves every unsealed object to a client:
    /// the bucket writes plaintext ([`seal::PlaintextRule::Serves`]) and no
    /// key can have sealed it: none of its own and none of its backend
    /// ([`EncryptionConfig::bucket_may_hold_sealed`]). The bytes of such an
    /// object are as unauthenticated as its facts, so the facts add no
    /// trust. A bucket that encrypts refuses unsealed objects outside a
    /// conversion window (`PlaintextRule::Encrypts`), and a bucket that
    /// stopped encrypting, or left the backend key with `mode: none`, may
    /// hold sealed history: a forged marker would choose the size of a
    /// sealed object, so these keep the `!!2` tokens only.
    fn v1_facts_trusted(&self, bucket: &str) -> bool {
        self.writes_plaintext(bucket) && !self.config.load().bucket_may_hold_sealed(bucket)
    }

    /// The plaintext rule of `bucket` with the conversion `window`.
    fn plaintext_rule<'w>(
        &self,
        bucket: &str,
        window: &'w conversion::Window,
    ) -> seal::PlaintextRule<'w> {
        if self.writes_plaintext(bucket) {
            seal::PlaintextRule::Serves
        } else {
            seal::PlaintextRule::Encrypts(window)
        }
    }

    /// THE read rule with the conversion window of `bucket`: the sync
    /// [`Self::present_raw`] judged first with a closed window (no marker
    /// read for a sealed object, nor where plaintext is served anyway);
    /// only a refused unsealed object reads the window (cached), and, when
    /// that window came closed from the cache, reads the marker again once
    /// ([`Self::refresh_after_refusal`]), so a window that another node
    /// opened takes effect at once. `raw` is always the backend's metadata
    /// of this read, never the metadata cache's.
    async fn present(
        &self,
        bucket: &str,
        prefix: &str,
        object: StoredObject<'_>,
        raw: &FileMetadata,
    ) -> Result<Opened, StorageError> {
        let closed = conversion::Window::Closed;
        let first = self.present_raw(bucket, prefix, object, raw, &closed);
        if !first.as_ref().is_err_and(seal::is_plaintext_refusal) {
            // A seal that opens is proof that this proxy encrypted the bucket.
            if first.as_ref().is_ok_and(|o| o.sealed.is_some()) {
                self.note_encrypts(bucket, "opened a sealed object").await;
            }
            return first;
        }
        let (mut window, fresh) = self.window_and_freshness(bucket).await;
        let mut out = self.present_raw(bucket, prefix, object, raw, &window);
        if out.is_err() && !window.is_open() && !fresh {
            window = self.refresh_after_refusal(bucket).await;
            out = self.present_raw(bucket, prefix, object, raw, &window);
        }
        match &out {
            Ok(opened) if opened.unsealed == Some(seal::Unsealed::ServeInWindow) => {
                conversion::PLAINTEXT_READS
                    .with_label_values(&[conversion::SERVED_IN_WINDOW])
                    .inc();
            }
            Ok(_) => {}
            Err(_) => {
                // The capability probe's own keys are not objects of the bucket.
                let probe = matches!(object, StoredObject::Passthrough(name)
                if crate::coordination::cas_probe::is_probe_key(&format!(
                    "{}/{name}",
                    prefix.trim_end_matches('/')
                )));
                if !probe {
                    tracing::warn!("encryption: refused plaintext {bucket}/{prefix} {object:?}");
                }
                conversion::PLAINTEXT_READS
                    .with_label_values(&[conversion::REFUSED])
                    .inc();
            }
        }
        out
    }

    /// True when a bucket of this backend may hold sealed objects: a key
    /// exists anywhere on it (a key of another bucket can open an object
    /// that was moved here; its seal then fails at the location). Per
    /// backend, not per bucket.
    fn has_any_key(&self) -> bool {
        !self.config.load().ring().is_empty()
    }

    /// THE read rule: the presented metadata of the stored object `raw` at
    /// (`bucket`, `prefix`, `object`). A sealed object opens with the key
    /// its fingerprint names, at its location; an object without a seal
    /// follows [`seal::read_verdict`] with the conversion `window` and the
    /// reader of this task ([`conversion::reader`]). Sync, so a LIST can
    /// use it; the async reads go through [`Self::present`].
    fn present_raw(
        &self,
        bucket: &str,
        prefix: &str,
        object: StoredObject<'_>,
        raw: &FileMetadata,
        window: &conversion::Window,
    ) -> Result<Opened, StorageError> {
        let mut opened = self.open_raw(bucket, prefix, object, raw, window)?;
        if self.config.load().opaque_etag(bucket) && !is_folder(object) {
            // The ETag of the stored form: a LIST set it before, a HEAD or GET
            // names it as the backend's version.
            let etag = raw
                .opaque_etag
                .clone()
                .or_else(|| raw.backend_version.as_deref().map(crate::types::quote_etag))
                .ok_or_else(|| {
                    StorageError::S3(format!(
                        "the backend named no ETag for {bucket}/{prefix} {object:?}"
                    ))
                })?;
            opened.meta.opaque_etag = Some(etag);
        }
        Ok(opened)
    }

    fn open_raw(
        &self,
        bucket: &str,
        prefix: &str,
        object: StoredObject<'_>,
        raw: &FileMetadata,
        window: &conversion::Window,
    ) -> Result<Opened, StorageError> {
        let at = seal::location(bucket, prefix, object);
        match seal::sealed_of(raw)? {
            Some(sealed) => {
                let cfg = self.config.load();
                if let Some(sentinel) = &self.sentinel {
                    if cfg.ring().get(&sealed.fp).is_none() {
                        let at = object_name(prefix, object);
                        sentinel.sighted(bucket, sealed.fp, &at, std::time::Instant::now());
                    }
                }
                let (facts, entry, opened) =
                    seal::open(raw, &sealed, &at, cfg.ring(), cfg.previous_of(bucket))?;
                if opened == seal::OpenedAt::Previous {
                    PREVIOUS_LOCATION_READS.with_label_values(&[bucket]).inc();
                }
                Ok(Opened {
                    meta: seal::present(raw, &facts, &entry.id, opened),
                    sealed: Some(SealedBody {
                        site: entry.site.clone(),
                        salt: sealed.salt,
                        len: seal::body_len(&facts),
                    }),
                    unsealed: None,
                })
            }
            None => match seal::read_verdict(
                raw,
                is_folder(object),
                self.plaintext_rule(bucket, window),
                conversion::reader(),
                conversion::grace_secs(),
            ) {
                seal::Unsealed::Refuse => Err(seal::refusal(&at, raw)),
                verdict => Ok(Opened {
                    meta: raw.clone(),
                    sealed: None,
                    unsealed: Some(verdict),
                }),
            },
        }
    }

    /// The presented metadata of a listed or scanned entry. An entry
    /// without a seal is listed as it is (a GET applies the read rule). An
    /// entry whose seal does not open is listed as stored, without its seal
    /// ([`FileMetadata::is_unopened_seal`]), and logged: one such object
    /// must not fail the listing of its whole folder, nor the re-encrypt
    /// and migrate jobs that page through it. A GET or HEAD of it fails.
    fn present_entry(
        &self,
        bucket: &str,
        prefix: &str,
        object: StoredObject<'_>,
        mut raw: FileMetadata,
    ) -> FileMetadata {
        if !is_folder(object) && self.config.load().opaque_etag(bucket) {
            stamp_listed_etag(&mut raw);
        }
        if !raw.user_metadata.contains_key(seal::SEALED_KEY) {
            return raw;
        }
        // Only a sealed entry reaches the rule here: no window needed.
        match self.present_raw(bucket, prefix, object, &raw, &conversion::Window::Closed) {
            Ok(opened) => opened.meta,
            Err(e) => {
                tracing::warn!("listing {bucket}/{prefix}: an entry does not open: {e}");
                raw.user_metadata.remove(seal::SEALED_KEY);
                raw
            }
        }
    }

    fn present_listed(
        &self,
        bucket: &str,
        objects: Vec<(String, FileMetadata)>,
    ) -> Vec<(String, FileMetadata)> {
        objects
            .into_iter()
            .map(|(key, raw)| {
                let meta = {
                    let (prefix, object) = listed_object(&key, &raw);
                    self.present_entry(bucket, prefix, object, raw)
                };
                (key, meta)
            })
            .collect()
    }

    fn present_scanned(
        &self,
        bucket: &str,
        prefix: &str,
        metas: Vec<FileMetadata>,
    ) -> Vec<FileMetadata> {
        metas
            .into_iter()
            .map(|raw| {
                let name = raw.original_name.clone();
                let object = stored_object_of(&raw, &name);
                self.present_entry(bucket, prefix, object, raw)
            })
            .collect()
    }

    /// The listing token of a stored object. A passthrough of a bucket that
    /// shows the stored ETag keeps none: its size follows from its stored size.
    fn maker(
        &self,
        site: Arc<v2::SiteKey>,
        bucket: &str,
        object: StoredObject<'_>,
        facts: &v2::SealedFacts,
    ) -> crate::types::ListingTokenMaker {
        if matches!(object, StoredObject::Passthrough(_)) && self.config.load().opaque_etag(bucket)
        {
            return Default::default();
        }
        token_maker(site, bucket, facts)
    }

    /// A client write into a bucket that shows the stored ETag: the backend
    /// fills the receipt of `metadata` with the ETag it stored.
    fn arm_receipt(&self, bucket: &str, metadata: &FileMetadata) {
        if self.config.load().opaque_etag(bucket) {
            metadata.stored_receipt.arm();
        }
    }

    /// The stored metadata of a write of `meta` (body of `body_len` bytes)
    /// sealed with fresh object keys of `site`, and the content sealer.
    fn seal_new(
        &self,
        site: &Arc<v2::SiteKey>,
        bucket: &str,
        prefix: &str,
        object: StoredObject<'_>,
        meta: &FileMetadata,
        body_len: u64,
    ) -> Result<(v2::ContentSealer, FileMetadata), StorageError> {
        let (sealer, keys) = site.fresh_object();
        let mut stored = seal::seal(
            &named(meta, object),
            &seal::location(bucket, prefix, object),
            &keys,
        )?;
        let facts = seal::facts_of(&named(meta, object))?;
        if seal::body_len(&facts) != body_len {
            return Err(StorageError::Encryption(format!(
                "cannot seal {bucket}/{prefix} {object:?}: its metadata names a body of {} \
                 bytes, the write has {body_len}",
                seal::body_len(&facts)
            )));
        }
        stored.listing_token = self.maker(site.clone(), bucket, object, &facts);
        Ok((sealer, stored))
    }

    /// The stored body and metadata of a buffered write.
    fn seal_bytes(
        &self,
        bucket: &str,
        prefix: &str,
        object: StoredObject<'_>,
        data: &SmallBody,
        meta: &FileMetadata,
    ) -> Result<(SmallBody, FileMetadata), StorageError> {
        match self.write_key(bucket)? {
            Some(site) => {
                let (sealer, stored) =
                    self.seal_new(&site, bucket, prefix, object, meta, data.len() as u64)?;
                let sealed = Bytes::from(sealer.seal_all(data)?);
                Ok((SmallBody::sealed(data, sealed)?, stored))
            }
            None => Ok((data.clone(), without_markers(meta))),
        }
    }

    /// The stored metadata of a metadata-only rewrite (the body stays):
    /// re-sealed under the stored object's own keys, at its location. A
    /// stored object without a seal keeps no markers.
    fn reseal(
        &self,
        bucket: &str,
        prefix: &str,
        object: StoredObject<'_>,
        meta: &FileMetadata,
        raw: &FileMetadata,
    ) -> Result<FileMetadata, StorageError> {
        let Some(sealed) = seal::sealed_of(raw)? else {
            if raw.user_metadata.contains_key(ENCRYPTION_MARKER_KEY) {
                return Err(seal::refusal(&seal::location(bucket, prefix, object), raw));
            }
            return Ok(without_markers(meta));
        };
        let cfg = self.config.load();
        let at = seal::location(bucket, prefix, object);
        let (old, entry, _) = seal::open(raw, &sealed, &at, cfg.ring(), cfg.previous_of(bucket))?;
        let keys = entry.site.object(sealed.salt);
        let mut stored = seal::seal(&named(meta, object), &at, &keys)?;
        let facts = seal::facts_of(&named(meta, object))?;
        if seal::body_len(&facts) != seal::body_len(&old) {
            return Err(StorageError::Encryption(format!(
                "a metadata rewrite of {bucket}/{prefix} {object:?} names another body size \
                 than the stored body"
            )));
        }
        stored.listing_token = self.maker(entry.site.clone(), bucket, object, &facts);
        Ok(stored)
    }

    /// Encrypt the files `parts` (in order) into the spool file `ct` on a
    /// blocking thread: header and frames, 256 KiB reads.
    async fn encrypt_files(
        parts: Vec<std::path::PathBuf>,
        ct: std::path::PathBuf,
        sealer: v2::ContentSealer,
    ) -> Result<u64, StorageError> {
        tokio::task::spawn_blocking(move || -> Result<u64, StorageError> {
            use std::io::{Read, Write};
            let mut sealer = sealer;
            let mut out = std::fs::File::create(&ct).map_err(io_to_storage_error)?;
            out.write_all(&sealer.header())
                .map_err(io_to_storage_error)?;
            let mut buf = vec![0u8; 256 * 1024];
            let mut frames = Vec::with_capacity(buf.len() + v2::FRAME_WIRE_LEN);
            for p in &parts {
                let mut input = std::fs::File::open(p).map_err(io_to_storage_error)?;
                loop {
                    let n = input.read(&mut buf).map_err(io_to_storage_error)?;
                    if n == 0 {
                        break;
                    }
                    sealer.push(&buf[..n], &mut frames)?;
                    out.write_all(&frames).map_err(io_to_storage_error)?;
                    frames.clear();
                }
            }
            let len = sealer.finish(&mut frames)?;
            out.write_all(&frames).map_err(io_to_storage_error)?;
            out.flush().map_err(io_to_storage_error)?;
            Ok(len)
        })
        .await
        .map_err(|e| StorageError::Other(format!("encrypt-to-file task join: {e}")))?
    }

    /// The chunks of a passthrough, sealed as they come, to the inner
    /// chunked PUT.
    async fn put_encrypted_chunks(
        &self,
        site: Arc<v2::SiteKey>,
        bucket: &str,
        prefix: &str,
        filename: &str,
        chunks: &[Bytes],
        metadata: &FileMetadata,
    ) -> Result<(), StorageError> {
        let plain_len: u64 = chunks.iter().map(|c| c.len() as u64).sum();
        let object = StoredObject::Passthrough(filename);
        let (mut sealer, stored) =
            self.seal_new(&site, bucket, prefix, object, metadata, plain_len)?;
        let mut out: Vec<Bytes> = Vec::with_capacity(chunks.len() + 2);
        out.push(Bytes::copy_from_slice(&sealer.header()));
        for chunk in chunks {
            let mut frames = Vec::with_capacity(chunk.len() + v2::FRAME_WIRE_LEN);
            sealer.push(chunk, &mut frames)?;
            if !frames.is_empty() {
                out.push(Bytes::from(frames));
            }
        }
        let mut last = Vec::with_capacity(v2::FRAME_WIRE_LEN);
        sealer.finish(&mut last)?;
        out.push(Bytes::from(last));
        self.inner
            .put_passthrough_chunked(bucket, prefix, filename, &out, &stored)
            .await
    }

    /// Encrypt the files `parts` (in order) of `object` into a spool file:
    /// the ciphertext file, and the sealed metadata it is stored with. The
    /// file holds spool budget from `spool`, which never waits.
    #[allow(clippy::too_many_arguments)]
    async fn encrypt_into_spool(
        &self,
        site: &Arc<v2::SiteKey>,
        bucket: &str,
        prefix: &str,
        object: StoredObject<'_>,
        parts: Vec<std::path::PathBuf>,
        metadata: &FileMetadata,
        spool: SpoolBudget<'_>,
    ) -> Result<(Spool, FileMetadata), StorageError> {
        let mut plain_len = 0u64;
        for p in &parts {
            plain_len += tokio::fs::metadata(p)
                .await
                .map_err(io_to_storage_error)?
                .len();
        }
        let wire_len = v2::stored_len(plain_len).ok_or_else(|| {
            StorageError::Encryption("object too large for the encryption format".into())
        })?;
        let (sealer, stored) = self.seal_new(site, bucket, prefix, object, metadata, plain_len)?;
        let ct = spool.file(wire_len).await.map_err(spool_error)?;
        let written = Self::encrypt_files(parts, ct.path().to_path_buf(), sealer).await?;
        if written != plain_len {
            return Err(StorageError::Other(format!(
                "a source file changed while it was encrypted ({plain_len} → {written} bytes)"
            )));
        }
        Ok((ct, stored))
    }

    /// A `File` or `Parts` body of any object: encrypted into a spool file
    /// (256 KiB reads, never the whole object), then stored by the inner
    /// backend from that file. Where the bucket writes plaintext, the body
    /// goes to the inner backend as it is, without markers.
    async fn put_file_body(
        &self,
        bucket: &str,
        prefix: &str,
        write: FileWrite<'_>,
        body: PutBody<'_>,
        metadata: &FileMetadata,
    ) -> Result<super::traits::WriteIf, StorageError> {
        let Some(site) = self.write_key(bucket)? else {
            let plain = without_markers(metadata);
            return self
                .store_file_write(bucket, prefix, write, body, &plain)
                .await;
        };
        let (parts, spool) = match body {
            PutBody::File { path, spool } => (vec![path.to_path_buf()], spool),
            PutBody::Parts { paths, spool } => (paths.to_vec(), spool),
            PutBody::Bytes(_) | PutBody::Chunks(_) => {
                return Err(StorageError::Other(
                    "put_file_body takes a file or parts body".into(),
                ))
            }
        };
        // The encrypting write reads its files in 256 KiB steps: the request's total clock waits.
        let _total_clock = crate::request_deadline::pause();
        let (ct, stored) = self
            .encrypt_into_spool(
                &site,
                bucket,
                prefix,
                write.object(),
                parts,
                metadata,
                spool,
            )
            .await?;
        let body = PutBody::File {
            path: ct.path(),
            spool: spool.holding(&ct),
        };
        self.store_file_write(bucket, prefix, write, body, &stored)
            .await
    }

    /// The inner write of a [`FileWrite`].
    async fn store_file_write(
        &self,
        bucket: &str,
        prefix: &str,
        write: FileWrite<'_>,
        body: PutBody<'_>,
        metadata: &FileMetadata,
    ) -> Result<super::traits::WriteIf, StorageError> {
        match write {
            FileWrite::Put(target) => {
                self.inner
                    .put_object(bucket, prefix, target, body, metadata)
                    .await?;
                Ok(super::traits::WriteIf::Written)
            }
            FileWrite::IfUnchanged(target, version) => {
                self.inner
                    .put_if_unchanged(bucket, prefix, target, body, metadata, version)
                    .await
            }
        }
    }

    /// A follow-up read of `start..=end` of the stored (raw) object whose
    /// first read gave the metadata `pin`. When the response shows another
    /// version (a write replaced the object between the two requests), the
    /// read fails with a retryable 503 SlowDown, so the bytes of one
    /// version never go out with the metadata of another. Every follow-up
    /// read of this wrapper goes through here.
    async fn pinned_range(
        &self,
        bucket: &str,
        prefix: &str,
        filename: &str,
        start: u64,
        end: u64,
        pin: &FileMetadata,
    ) -> Result<RangeRead, StorageError> {
        let read = self
            .inner
            .open_passthrough_range(bucket, prefix, filename, start, end)
            .await?;
        if !super::traits::same_stored_version(pin, &read.metadata) {
            return Err(super::traits::object_changed_while_read(
                bucket,
                &format!("{prefix}/{filename}"),
            ));
        }
        Ok(read)
    }

    /// A range of a plaintext object that the rule lets this bucket serve,
    /// from a second read at plaintext offsets pinned to `raw`. A range that
    /// starts after byte 0 does not hold the magic, so the first bytes of
    /// the object are read too (in parallel): a body whose metadata was
    /// stripped is refused at any offset, not only at offset 0. `raw` pins
    /// the version; `shown` is the PRESENTED metadata that the caller gets.
    async fn plaintext_range(
        &self,
        (bucket, prefix, filename): (&str, &str, &str),
        (start, end): (u64, u64),
        (raw, shown): (&FileMetadata, FileMetadata),
    ) -> Result<RangeRead, StorageError> {
        if start == 0 {
            let read = self
                .pinned_range(bucket, prefix, filename, start, end, raw)
                .await?;
            return Ok(RangeRead {
                stream: sniff_dge_magic(read.stream),
                metadata: shown,
                ..read
            });
        }
        let magic_end = (v2::MAGIC.len() - 1) as u64;
        let (head, read) = tokio::join!(
            self.pinned_range(bucket, prefix, filename, 0, magic_end, raw),
            self.pinned_range(bucket, prefix, filename, start, end, raw),
        );
        let head = collect_stream(head?.stream).await?;
        if v2::has_dge_magic(&head) {
            return Err(stripped_marker_error());
        }
        Ok(RangeRead {
            metadata: shown,
            ..read?
        })
    }

    /// A range of a passthrough object on a backend with a key: one ranged
    /// GET of exactly the frames that hold it (frame offsets do not depend
    /// on the object), whose response also carries the metadata. A
    /// plaintext object needs a second read at plaintext offsets.
    async fn keyed_range(
        &self,
        bucket: &str,
        prefix: &str,
        filename: &str,
        start: u64,
        end: u64,
    ) -> Result<RangeRead, StorageError> {
        let (first, skip) = v2::frame_for_offset(start);
        let (last, _) = v2::frame_for_offset(end);
        let wire_start = v2::wire_offset_of_frame(first);
        let wire_end = last
            .checked_mul(v2::FRAME_WIRE_LEN as u64)
            .and_then(|o| o.checked_add((v2::HEADER_LEN + v2::FRAME_WIRE_LEN - 1) as u64))
            .unwrap_or(u64::MAX - 1)
            .min(u64::MAX - 1);
        let object = StoredObject::Passthrough(filename);
        let read = match self
            .inner
            .open_passthrough_range(bucket, prefix, filename, wire_start, wire_end)
            .await
        {
            Ok(read) => read,
            // The frame offset is past the stored end: a range past the end
            // of a sealed object, or a range near the end of a plaintext one.
            Err(StorageError::InvalidRange(_)) => {
                let raw = self
                    .inner
                    .get_passthrough_metadata(bucket, prefix, filename)
                    .await?;
                let opened = self.present(bucket, prefix, object, &raw).await?;
                if let Some(body) = opened.sealed {
                    return Err(StorageError::InvalidRange(format!(
                        "bytes {start}-{end} of an object of {} bytes",
                        body.len
                    )));
                }
                return self
                    .plaintext_range(
                        (bucket, prefix, filename),
                        (start, end),
                        (&raw, opened.meta),
                    )
                    .await;
            }
            Err(e) => return Err(e),
        };
        let opened = self.present(bucket, prefix, object, &read.metadata).await?;
        let Some(body) = opened.sealed else {
            drop(read.stream);
            return self
                .plaintext_range(
                    (bucket, prefix, filename),
                    (start, end),
                    (&read.metadata, opened.meta),
                )
                .await;
        };
        v2::check_stored_len(read.stored_total, body.len)?;
        let (start, end) = super::clamp_range(start, end, body.len)?;
        let take = end - start + 1;
        Ok(RangeRead {
            stream: v2::decrypt_frames(
                read.stream,
                body.opener(),
                first,
                body.len,
                skip,
                Some(take),
            ),
            len: take,
            metadata: opened.meta,
            stored_total: read.stored_total,
        })
    }
}

/// Where [`EncryptingBackend::put_file_body`] stores: a plain write or a
/// conditional rewrite.
#[derive(Clone, Copy)]
enum FileWrite<'a> {
    Put(StoredWrite<'a>),
    IfUnchanged(super::traits::RewriteTarget<'a>, &'a str),
}

impl<'a> FileWrite<'a> {
    fn object(&self) -> StoredObject<'a> {
        match self {
            FileWrite::Put(target) => target.object(),
            FileWrite::IfUnchanged(target, _) => target.object(),
        }
    }
}

/// A reference write as the inner backend stores it.
enum SealedRefWrite<'a> {
    Put(SmallBody, FileMetadata),
    /// A file body: the caller's own file where the bucket writes
    /// plaintext, else the ciphertext spool file.
    PutFile {
        file: SealedFile<'a>,
        metadata: FileMetadata,
        spool: SpoolBudget<'a>,
    },
    Metadata(FileMetadata),
    Delete,
}

enum SealedFile<'a> {
    Plain(&'a std::path::Path),
    Cipher(Spool),
}

impl SealedRefWrite<'_> {
    fn op(&self) -> super::traits::RefWrite<'_> {
        use super::traits::RefWrite;
        match self {
            Self::Put(data, metadata) => RefWrite::Put { data, metadata },
            Self::PutFile {
                file,
                metadata,
                spool,
            } => {
                let spool: SpoolBudget<'_> = *spool;
                let (path, spool) = match file {
                    SealedFile::Plain(path) => (*path, spool),
                    SealedFile::Cipher(ct) => (ct.path(), spool.holding(ct)),
                };
                RefWrite::PutFile {
                    path,
                    metadata,
                    spool,
                }
            }
            Self::Metadata(metadata) => RefWrite::Metadata { metadata },
            Self::Delete => RefWrite::Delete,
        }
    }
}

impl<B: StorageBackend> EncryptingBackend<B> {
    /// The transformation of a reference write, fenced or not: seal a
    /// body (a file is encrypted into a spool file, never read into
    /// memory), re-seal a metadata-only write.
    async fn seal_reference_write<'a>(
        &self,
        b: &str,
        p: &str,
        op: super::traits::RefWrite<'a>,
    ) -> Result<SealedRefWrite<'a>, StorageError> {
        use super::traits::RefWrite;
        Ok(match op {
            RefWrite::Put { data, metadata } => {
                let (body, stored) =
                    self.seal_bytes(b, p, StoredObject::Reference, data, metadata)?;
                SealedRefWrite::Put(body, stored)
            }
            RefWrite::PutFile {
                path,
                metadata,
                spool,
            } => match self.write_key(b)? {
                Some(site) => {
                    let parts = vec![path.to_path_buf()];
                    let reference = StoredObject::Reference;
                    let (ct, stored) = self
                        .encrypt_into_spool(&site, b, p, reference, parts, metadata, spool)
                        .await?;
                    SealedRefWrite::PutFile {
                        file: SealedFile::Cipher(ct),
                        metadata: stored,
                        spool,
                    }
                }
                None => SealedRefWrite::PutFile {
                    file: SealedFile::Plain(path),
                    metadata: without_markers(metadata),
                    spool,
                },
            },
            RefWrite::Metadata { metadata } => {
                let raw = self.inner.get_reference_metadata(b, p).await?;
                SealedRefWrite::Metadata(self.reseal(
                    b,
                    p,
                    StoredObject::Reference,
                    metadata,
                    &raw,
                )?)
            }
            RefWrite::Delete => SealedRefWrite::Delete,
        })
    }
}

impl<B: StorageBackend + Send + Sync + 'static> EncryptingBackend<B> {
    /// The entries a LIST found without a listing token (see
    /// `token_heal.rs`): a sealed passthrough lists its exact plaintext
    /// size, a few deltas per page are HEADed now (not when the caller
    /// HEADs its misses itself), and every miss whose facts stay
    /// incomplete is healed in the background, so the next LIST finds its
    /// token.
    async fn resolve_token_misses(
        &self,
        b: &str,
        objects: &mut [(String, FileMetadata)],
        sizes: &mut [ListedSize],
        how: ResolveListed,
    ) {
        use token_heal::{count, MissDecision};
        // An open conversion window serves plaintext history: a listed
        // passthrough may then be plaintext, as in a bucket that writes
        // plaintext. The window is read only when the page has a miss.
        let plaintext_ok = self.writes_plaintext(b)
            || (sizes.contains(&ListedSize::StoredOnly) && self.window_of(b).await.is_open());
        let mut budget = if how.caller_heads_misses {
            0
        } else {
            token_heal::INLINE_DELTA_HEADS
        };
        let mut head_now: Vec<(usize, token_heal::Miss)> = Vec::new();
        let mut background = Vec::new();
        for (i, ((key, meta), size)) in objects.iter_mut().zip(sizes.iter_mut()).enumerate() {
            if *size != ListedSize::StoredOnly {
                continue;
            }
            let miss = token_heal::Miss::of(key, meta);
            let may_head = miss.is_delta && budget > 0 && self.healer.try_inline(b, &miss);
            match token_heal::decide_miss(miss.stored_size, miss.is_delta, plaintext_ok, may_head) {
                MissDecision::Invert(n) => {
                    meta.file_size = n;
                    *size = ListedSize::SizeOnly;
                    count(token_heal::PASSTHROUGH_INVERTED);
                    // An opaque bucket keeps no token for a passthrough.
                    if !self.config.load().opaque_etag(b) {
                        background.push(miss);
                    }
                }
                MissDecision::HeadNow => {
                    budget -= 1;
                    head_now.push((i, miss));
                }
                MissDecision::Keep { heal } => {
                    count(token_heal::UNRESOLVED);
                    if heal {
                        background.push(miss);
                    }
                }
            }
        }
        // N2: no token is kept in a bucket that is read-only or pending.
        let keep = !self.own_writes_skipped(b);
        if !keep {
            background.clear();
        }
        if !head_now.is_empty() {
            let cfg = self.config.load_full();
            let heads = futures::future::join_all(
                head_now
                    .iter()
                    .map(|(_, miss)| token_heal::heal_one(&*self.inner, &cfg, b, miss, keep)),
            )
            .await;
            for ((i, miss), head) in head_now.into_iter().zip(heads) {
                let resolved = match head {
                    Ok(Some(t)) => open_token(cfg.ring(), b, &t)
                        .is_some_and(|lf| apply_listing_facts(&mut objects[i].1, &t, &lf)),
                    Ok(None) | Err(StorageError::NotFound(_)) => false,
                    Err(e) => {
                        tracing::debug!("listing {b}: HEAD of {} failed: {e}", miss.key);
                        self.healer.pause();
                        false
                    }
                };
                if resolved {
                    sizes[i] = ListedSize::Cached;
                    count(token_heal::DELTA_HEADED);
                } else {
                    count(token_heal::UNRESOLVED);
                }
            }
        }
        for miss in background {
            let _ = self
                .healer
                .queue(self.inner.clone(), self.config.clone(), b, miss);
        }
    }
}

impl<B: StorageBackend + Send + Sync + 'static> StorageBackend for EncryptingBackend<B> {
    fn storage_identity(&self, bucket: &str) -> String {
        self.inner.storage_identity(bucket)
    }

    // ── Writes: seal ──

    /// A storage-level copy moves the stored bytes as they are, so it is
    /// valid only when the destination would store them the same way:
    /// plaintext to plaintext, or sealed under the destination's write key.
    /// A sealed copy is re-sealed for its destination (the seal binds the
    /// location) under the source's own object keys, after the source is
    /// checked against the caller's pin. Otherwise `Unsupported`: the
    /// caller copies through the proxy.
    async fn copy_within(
        &self,
        variant: super::traits::ObjectVariant,
        src: super::traits::ObjectAt<'_>,
        dst: super::traits::ObjectAt<'_>,
        source: &FileMetadata,
        metadata: &FileMetadata,
    ) -> Result<super::traits::CopyOutcome, StorageError> {
        self.check_write(dst.bucket).await?;
        use super::traits::CopyOutcome;
        self.arm_receipt(dst.bucket, metadata);
        let dst_site = self.write_key(dst.bucket)?;
        let src_object = object_of(variant, src.filename);
        let raw = self
            .inner
            .head_object(src.bucket, src.prefix, src_object)
            .await?;
        let dst_object = object_of(variant, dst.filename);
        let stored = match (seal::sealed_of(&raw)?, dst_site) {
            (None, None) => {
                if raw.user_metadata.contains_key(ENCRYPTION_MARKER_KEY) {
                    return Ok(CopyOutcome::Unsupported);
                }
                // The read rule and the caller's pin hold here too: a copy
                // must not move an object the source bucket refuses, nor a
                // version the caller never read.
                let opened = self
                    .present(src.bucket, src.prefix, src_object, &raw)
                    .await?;
                check_copy_pin(source, &opened.meta, &src)?;
                without_markers(metadata)
            }
            (Some(sealed), Some(site)) if sealed.fp == site.fingerprint() => {
                let opened = self
                    .present(src.bucket, src.prefix, src_object, &raw)
                    .await?;
                check_copy_pin(source, &opened.meta, &src)?;
                let at = seal::location(dst.bucket, dst.prefix, dst_object);
                let keys = site.object(sealed.salt);
                let mut stored = seal::seal(&named(metadata, dst_object), &at, &keys)?;
                let facts = seal::facts_of(&named(metadata, dst_object))?;
                if seal::body_len(&facts) != opened.sealed.as_ref().map_or(0, |b| b.len) {
                    return Ok(CopyOutcome::Unsupported);
                }
                stored.listing_token = self.maker(site, dst.bucket, dst_object, &facts);
                stored
            }
            _ => return Ok(CopyOutcome::Unsupported),
        };
        self.inner
            .copy_within(variant, src, dst, &raw, &stored)
            .await
    }

    /// A body in memory is sealed whole. A file or parts are encrypted
    /// into a spool file (256 KiB reads, never the whole object; the
    /// ciphertext file holds spool budget), chunks of a passthrough as
    /// they come (one 64 KiB window and one frame of working memory), then
    /// handed to the inner backend. Any target: a delta from a file is
    /// encrypted from the file too.
    async fn put_object(
        &self,
        bucket: &str,
        prefix: &str,
        target: StoredWrite<'_>,
        body: PutBody<'_>,
        metadata: &FileMetadata,
    ) -> Result<(), StorageError> {
        self.check_write(bucket).await?;
        self.arm_receipt(bucket, metadata);
        match (body, target) {
            (body @ (PutBody::File { .. } | PutBody::Parts { .. }), _) => {
                let write = FileWrite::Put(target);
                self.put_file_body(bucket, prefix, write, body, metadata)
                    .await
                    .map(drop)
            }
            (PutBody::Chunks(chunks), StoredWrite::Passthrough { name }) => {
                let Some(site) = self.write_key(bucket)? else {
                    let body = PutBody::Chunks(chunks);
                    let plain = without_markers(metadata);
                    return self
                        .inner
                        .put_object(bucket, prefix, target, body, &plain)
                        .await;
                };
                self.put_encrypted_chunks(site, bucket, prefix, name, chunks, metadata)
                    .await
            }
            (body, _) => {
                let data = body.into_small_body()?;
                let (body, stored) =
                    self.seal_bytes(bucket, prefix, target.object(), &data, metadata)?;
                self.inner
                    .put_object(bucket, prefix, target, PutBody::Bytes(body), &stored)
                    .await
            }
        }
    }

    /// Sealed (or written as plaintext, with no markers, where the bucket
    /// writes plaintext) as `put_object` and `write_reference` do, then
    /// stored by the inner backend on the same condition. A file is
    /// encrypted into a spool file whatever the target.
    async fn put_if_unchanged(
        &self,
        bucket: &str,
        prefix: &str,
        target: super::traits::RewriteTarget<'_>,
        body: PutBody<'_>,
        metadata: &FileMetadata,
        version: &str,
    ) -> Result<super::traits::WriteIf, StorageError> {
        self.check_write(bucket).await?;
        if matches!(body, PutBody::File { .. } | PutBody::Parts { .. }) {
            let write = FileWrite::IfUnchanged(target, version);
            return self
                .put_file_body(bucket, prefix, write, body, metadata)
                .await;
        }
        let data = body.into_small_body()?;
        let (sealed, stored) = self.seal_bytes(bucket, prefix, target.object(), &data, metadata)?;
        self.inner
            .put_if_unchanged(
                bucket,
                prefix,
                target,
                PutBody::Bytes(sealed),
                &stored,
                version,
            )
            .await
    }

    async fn file_put_spool_bytes(&self, bucket: &str, bytes: u64, parts: bool) -> u64 {
        if self.writes_plaintext(bucket) {
            return self.inner.file_put_spool_bytes(bucket, bytes, parts).await;
        }
        // The ciphertext file.
        let wire = v2::stored_len(bytes).unwrap_or(u64::MAX);
        wire.saturating_add(self.inner.file_put_spool_bytes(bucket, wire, false).await)
    }

    // ── Reads: open ──

    async fn get_object(
        &self,
        bucket: &str,
        prefix: &str,
        object: StoredObject<'_>,
    ) -> Result<Vec<u8>, StorageError> {
        let ObjectRead { stream, .. } = self.open_object(bucket, prefix, object).await?;
        collect_stream(stream).await
    }

    /// A plaintext reference passes through (the filesystem keeps its
    /// hardlink). A sealed one is checked against its stored size, then
    /// decrypted frame by frame as the caller writes it; its size is the
    /// sealed plaintext size.
    async fn open_reference_source(
        &self,
        bucket: &str,
        prefix: &str,
    ) -> Result<ReferenceSource, StorageError> {
        let mut source = self.inner.open_reference_source(bucket, prefix).await?;
        let opened = self
            .present(bucket, prefix, StoredObject::Reference, &source.metadata)
            .await?;
        let Some(body) = opened.sealed else {
            source.metadata = opened.meta;
            return Ok(source);
        };
        // The inner source's size is the stored size: checked before the
        // body is read, so a reference with bytes appended on the backend
        // is refused without reading it into memory.
        v2::check_stored_len(source.size, body.len)?;
        // Decrypted frame by frame into the caller's file: a reference of
        // any size costs one frame of memory. Each frame is authenticated
        // before it is written, and a cut or extended body fails at its
        // end (final-frame flag), so the caller's write fails.
        let stream = open_body_stream(source.into_stream(), &body).await?;
        Ok(ReferenceSource::stream(stream, body.len, opened.meta))
    }

    /// The inner read carries the stored metadata and the stored size, so
    /// the read rule needs no HEAD of its own, and a sealed object of the
    /// wrong stored size fails before the first byte. A sealed body of any
    /// form is decrypted frame by frame as the caller reads it: one frame
    /// of memory, whatever the object size. Each frame is authenticated
    /// before it is served, and a cut or extended body fails at its end.
    /// Returns the PRESENTED metadata.
    async fn open_object(
        &self,
        bucket: &str,
        prefix: &str,
        object: StoredObject<'_>,
    ) -> Result<ObjectRead, StorageError> {
        let read = self.inner.open_object(bucket, prefix, object).await?;
        let opened = self.present(bucket, prefix, object, &read.metadata).await?;
        if let Some(body) = &opened.sealed {
            v2::check_stored_len(read.stored_total, body.len)?;
        }
        let stream: ByteStream = match &opened.sealed {
            Some(body) => open_body_stream(read.stream, body).await?,
            None => sniff_dge_magic(read.stream),
        };
        Ok(ObjectRead {
            stream,
            metadata: opened.meta,
            stored_total: read.stored_total,
        })
    }

    // === Multipart upload ===
    //
    // Forwarded to the inner backend ONLY when this wrapper does not
    // encrypt the bucket. When it does, the transfer layer never calls
    // these (gated off by `multipart_storage_label`); the explicit error is
    // defence-in-depth.

    async fn create_multipart_upload(
        &self,
        bucket: &str,
        prefix: &str,
        filename: &str,
        metadata: &FileMetadata,
    ) -> Result<MultipartUpload, StorageError> {
        self.check_write(bucket).await?;
        // A refused write names its cause, not "multipart unsupported".
        self.write_key(bucket)?;
        if !self.writes_plaintext(bucket) {
            return Err(StorageError::Other(
                "multipart upload unsupported on a proxy-AES-encrypting bucket".to_string(),
            ));
        }
        self.inner
            .create_multipart_upload(bucket, prefix, filename, &without_markers(metadata))
            .await
    }

    async fn upload_part(
        &self,
        upload: &MultipartUpload,
        prefix: &str,
        filename: &str,
        part_number: i32,
        data: Bytes,
    ) -> Result<UploadedPart, StorageError> {
        self.check_write(&upload.bucket).await?;
        self.inner
            .upload_part(upload, prefix, filename, part_number, data)
            .await
    }

    async fn complete_multipart_upload(
        &self,
        upload: &MultipartUpload,
        prefix: &str,
        filename: &str,
        parts: &[UploadedPart],
        assembled: &[Bytes],
        metadata: &FileMetadata,
    ) -> Result<String, StorageError> {
        self.check_write(&upload.bucket).await?;
        // The bucket's write policy NOW (a config apply can change it
        // between create and complete). A bucket that encrypts never stores
        // the parts as plaintext: buffered parts are encrypted like any
        // chunked write; native parts already sit on the backend in
        // plaintext, so the upload is refused.
        if self.write_key(&upload.bucket)?.is_some() {
            if upload.native {
                return Err(StorageError::Encryption(format!(
                    "bucket '{}' encrypts at rest, but this multipart upload stored its \
                     parts natively (unencrypted): the encryption of the bucket changed \
                     during the upload. Start the upload again",
                    upload.bucket
                )));
            }
            self.put_passthrough_chunked(&upload.bucket, prefix, filename, assembled, metadata)
                .await?;
            return metadata
                .written_etag(self.presents_stored_etag(&upload.bucket))
                .ok_or_else(|| {
                    StorageError::S3(format!(
                        "the backend returned no ETag for the write of {}/{}",
                        upload.bucket, metadata.original_name
                    ))
                });
        }
        self.inner
            .complete_multipart_upload(
                upload,
                prefix,
                filename,
                parts,
                assembled,
                &without_markers(metadata),
            )
            .await
    }

    async fn abort_multipart_upload(
        &self,
        upload: &MultipartUpload,
        prefix: &str,
        filename: &str,
    ) -> Result<(), StorageError> {
        self.inner
            .abort_multipart_upload(upload, prefix, filename)
            .await
    }

    fn new_key_refusal(&self, bucket: &str, prefix: &str, filename: &str) -> Option<String> {
        self.inner.new_key_refusal(bucket, prefix, filename)
    }

    fn multipart_storage_label(&self, bucket: &str) -> &'static str {
        if !self.writes_plaintext(bucket) {
            return "aes256-gcm-proxy";
        }
        self.inner.multipart_storage_label(bucket)
    }

    fn keeps_reference_files(&self, bucket: &str) -> bool {
        // A reference of a bucket that can hold a sealed object is
        // plaintext that the store holds encrypted: never kept on the disk.
        self.writes_plaintext(bucket)
            && !self.config.load().bucket_may_hold_sealed(bucket)
            && self.inner.keeps_reference_files(bucket)
    }

    fn presents_stored_etag(&self, bucket: &str) -> bool {
        self.config.load().opaque_etag(bucket)
    }

    fn supports_native_multipart(&self, bucket: &str) -> bool {
        // Encryption rewrites the bytes, so the streaming multipart path
        // cannot be used, whatever the inner backend.
        if !self.writes_plaintext(bucket) {
            return false;
        }
        self.inner.supports_native_multipart(bucket)
    }

    /// The wrapper presents listed entries already (sealed ones opened), so
    /// the inner backend's answer holds: the filesystem lists the logical
    /// facts, an S3 lite list does not.
    fn lite_list_carries_logical_facts(&self, bucket: &str) -> bool {
        self.inner.lite_list_carries_logical_facts(bucket)
    }

    /// Without any key, objects here are plaintext: the inner backend's one
    /// read gives the range and the metadata, and the read rule applies.
    /// With a key, `keyed_range` reads the covering frames.
    async fn open_passthrough_range(
        &self,
        bucket: &str,
        prefix: &str,
        filename: &str,
        start: u64,
        end: u64,
    ) -> Result<RangeRead, StorageError> {
        if self.has_any_key() {
            return self.keyed_range(bucket, prefix, filename, start, end).await;
        }
        let read = self
            .inner
            .open_passthrough_range(bucket, prefix, filename, start, end)
            .await?;
        let opened = self
            .present(
                bucket,
                prefix,
                StoredObject::Passthrough(filename),
                &read.metadata,
            )
            .await?;
        Ok(RangeRead {
            stream: if start == 0 {
                sniff_dge_magic(read.stream)
            } else {
                read.stream
            },
            metadata: opened.meta,
            ..read
        })
    }

    async fn listing_tokens(
        &self,
        b: &str,
        objects: &[(String, FileMetadata)],
    ) -> Vec<Option<crate::storage::ListedToken>> {
        self.inner.listing_tokens(b, objects).await
    }
    async fn keep_listing_token(&self, b: &str, token: &crate::storage::ListedToken) {
        self.inner.keep_listing_token(b, token).await
    }

    // ── Metadata: present / re-seal ──

    async fn head_object(
        &self,
        b: &str,
        p: &str,
        object: StoredObject<'_>,
    ) -> Result<FileMetadata, StorageError> {
        let raw = self.inner.head_object(b, p, object).await?;
        Ok(self.present(b, p, object, &raw).await?.meta)
    }
    async fn read_key_claim(&self, b: &str) -> Result<Option<super::KeyClaim>, StorageError> {
        self.inner.read_key_claim(b).await
    }
    async fn write_key_claim(
        &self,
        b: &str,
        op: super::ClaimWrite<'_>,
    ) -> Result<super::ClaimOutcome, StorageError> {
        self.inner.write_key_claim(b, op).await
    }
    async fn read_conversion_marker(&self, b: &str) -> Result<super::MarkerRead, StorageError> {
        self.inner.read_conversion_marker(b).await
    }
    /// The raw write, for a caller that seals its own body; the wrapper's
    /// own conversion writes go to the inner backend through
    /// `conversion.rs`.
    async fn write_conversion_marker(
        &self,
        b: &str,
        op: super::MarkerWrite<'_>,
    ) -> Result<super::ClaimOutcome, StorageError> {
        self.check_write(b).await?;
        self.inner.write_conversion_marker(b, op).await
    }
    async fn conversion(
        &self,
        bucket: &str,
        op: crate::storage::encrypting::conversion::ConversionOp,
    ) -> Result<crate::storage::encrypting::conversion::ConversionReply, crate::storage::StorageError>
    {
        self.conversion_control(bucket, op).await
    }
    async fn purge_plaintext_versions(
        &self,
        bucket: &str,
        cursor: Option<&str>,
    ) -> Result<crate::storage::VersionPurgePage, crate::storage::StorageError> {
        // A delete: the witness gate of a write.
        self.check_write(bucket).await?;
        // Only where this backend encrypts the bucket; here, plaintext versions are its own data.
        if self.writes_plaintext(bucket) {
            return Err(crate::storage::StorageError::Encryption(format!(
                "bucket '{bucket}' is not encrypted with a proxy key on this backend, so its \
                 plaintext versions are not deleted"
            )));
        }
        self.inner.purge_plaintext_versions(bucket, cursor).await
    }
    async fn bucket_versioning(&self, bucket: &str) -> Result<bool, crate::storage::StorageError> {
        self.inner.bucket_versioning(bucket).await
    }
    /// The presented metadata; the basis keeps the stored (raw) metadata,
    /// which the re-seal of the rewrite needs (its salt).
    async fn get_passthrough_metadata_for_rewrite(
        &self,
        b: &str,
        p: &str,
        f: &str,
    ) -> Result<(FileMetadata, super::RewriteBasis), StorageError> {
        let (raw, mut basis) = self
            .inner
            .get_passthrough_metadata_for_rewrite(b, p, f)
            .await?;
        let meta = self
            .present(b, p, StoredObject::Passthrough(f), &raw)
            .await?
            .meta;
        if basis.stored.is_none() {
            basis.stored = Some(raw);
        }
        Ok((meta, basis))
    }
    async fn put_passthrough_metadata(
        &self,
        b: &str,
        p: &str,
        f: &str,
        m: &FileMetadata,
        basis: &super::RewriteBasis,
    ) -> Result<(), StorageError> {
        self.check_write(b).await?;
        // The body is not rewritten: the stored object's seal decides. A
        // caller's earlier read gives the stored metadata without a HEAD.
        let raw = match &basis.stored {
            Some(raw) => raw.clone(),
            None => self.inner.get_passthrough_metadata(b, p, f).await?,
        };
        let stored = self.reseal(b, p, StoredObject::Passthrough(f), m, &raw)?;
        self.inner
            .put_passthrough_metadata(b, p, f, &stored, basis)
            .await
    }
    async fn convert_legacy_ref_key(
        &self,
        b: &str,
        p: &str,
        f: &str,
    ) -> Result<Option<FileMetadata>, StorageError> {
        // A sealed object carries no `dg-ref-key`: only an unsealed one converts.
        // Decide first: an object that needs no conversion needs no write rights.
        if !self.inner.needs_legacy_ref_key_conversion(b, p, f).await? {
            return Ok(None);
        }
        self.check_write(b).await?;
        self.inner.convert_legacy_ref_key(b, p, f).await
    }
    async fn needs_legacy_ref_key_conversion(
        &self,
        b: &str,
        p: &str,
        f: &str,
    ) -> Result<bool, StorageError> {
        self.inner.needs_legacy_ref_key_conversion(b, p, f).await
    }
    async fn reference_fence_with_metadata(
        &self,
        b: &str,
        p: &str,
    ) -> Result<(super::traits::RefFence, Option<FileMetadata>), StorageError> {
        let (fence, raw) = self.inner.reference_fence_with_metadata(b, p).await?;
        let meta = match raw {
            Some(raw) => Some(
                self.present(b, p, StoredObject::Reference, &raw)
                    .await?
                    .meta,
            ),
            None => None,
        };
        Ok((fence, meta))
    }
    /// The same transformation as the unfenced writes (seal a body, re-seal
    /// a metadata-only write), then the inner fenced write: the fence is on
    /// the stored object, which is what the inner backend observes.
    async fn write_reference_fenced(
        &self,
        b: &str,
        p: &str,
        op: super::traits::RefWrite<'_>,
        fence: &super::traits::RefFence,
        proof: &crate::deltaglider::RefWriteProof,
    ) -> Result<super::traits::RefFence, StorageError> {
        self.check_write_unless(b, matches!(op, super::traits::RefWrite::Delete))
            .await?;
        let sealed = self.seal_reference_write(b, p, op).await?;
        self.inner
            .write_reference_fenced(b, p, sealed.op(), fence, proof)
            .await
    }

    /// As the fenced write, except that a delete skips the checks
    /// entirely (as the plain delete always did).
    async fn write_reference(
        &self,
        b: &str,
        p: &str,
        op: super::traits::RefWrite<'_>,
        proof: &crate::deltaglider::RefWriteProof,
    ) -> Result<(), StorageError> {
        if !matches!(op, super::traits::RefWrite::Delete) {
            self.check_write(b).await?;
        }
        let sealed = self.seal_reference_write(b, p, op).await?;
        self.inner.write_reference(b, p, sealed.op(), proof).await
    }

    // ── Listings: present ──

    async fn scan_deltaspace(&self, b: &str, p: &str) -> Result<Vec<FileMetadata>, StorageError> {
        let raw = self.inner.scan_deltaspace(b, p).await?;
        Ok(self.present_scanned(b, p, raw))
    }
    async fn scan_deltaspace_lite(&self, b: &str, p: &str) -> Result<LiteScanResult, StorageError> {
        let mut lite = self.inner.scan_deltaspace_lite(b, p).await?;
        lite.metadata = self.present_scanned(b, p, std::mem::take(&mut lite.metadata));
        Ok(lite)
    }
    async fn holds_only_reference(&self, b: &str, p: &str) -> Result<bool, StorageError> {
        self.inner.holds_only_reference(b, p).await
    }
    async fn bulk_list_objects(
        &self,
        b: &str,
        p: &str,
    ) -> Result<Vec<(String, FileMetadata)>, StorageError> {
        let raw = self.inner.bulk_list_objects(b, p).await?;
        Ok(self.present_listed(b, raw))
    }
    async fn enrich_list_metadata(
        &self,
        b: &str,
        o: Vec<(String, FileMetadata)>,
    ) -> Result<Vec<(String, FileMetadata)>, StorageError> {
        let raw = self.inner.enrich_list_metadata(b, o).await?;
        Ok(self.present_listed(b, raw))
    }
    async fn bulk_list_objects_with_baselines(
        &self,
        b: &str,
        p: &str,
        start_after: Option<&str>,
        max_listed: Option<usize>,
    ) -> Result<BulkListing, StorageError> {
        let mut listing = self
            .inner
            .bulk_list_objects_with_baselines(b, p, start_after, max_listed)
            .await?;
        listing.objects = self.present_listed(b, std::mem::take(&mut listing.objects));
        Ok(listing)
    }
    async fn list_objects_delegated(
        &self,
        b: &str,
        p: &str,
        d: Option<&str>,
        m: u32,
        t: Option<&str>,
    ) -> Result<Option<DelegatedListResult>, StorageError> {
        let Some(mut page) = self.inner.list_objects_delegated(b, p, d, m, t).await? else {
            return Ok(None);
        };
        page.objects = self.present_listed(b, std::mem::take(&mut page.objects));
        Ok(Some(page))
    }
    /// With a key, the inner listing may hold ciphertext. In a bucket that
    /// encrypts (or converts), its own facts are not trusted (a backend
    /// writer can forge `!!1` markers), a listed size is the stored size,
    /// and the logical facts come from listing tokens that open under a key
    /// of this backend. A bucket that writes plaintext and has no key
    /// configured can hold no sealed object, and the read rule serves every
    /// unsealed object there (`seal::PlaintextRule::Serves`), so the `!!1`
    /// facts of its objects are trusted as in a backend without a key
    /// (`v1_facts_trusted`).
    async fn resolve_listed_sizes(
        &self,
        b: &str,
        objects: &mut [(String, FileMetadata)],
        how: ResolveListed,
    ) -> Vec<ListedSize> {
        let opaque = self.config.load().opaque_etag(b);
        if opaque {
            for (key, meta) in objects.iter_mut() {
                if !key.ends_with('/') {
                    stamp_listed_etag(meta);
                }
            }
        }
        if !self.has_any_key() {
            return self.inner.resolve_listed_sizes(b, objects, how).await;
        }
        let mut sizes = self
            .inner
            .resolve_listed_sizes(
                b,
                objects,
                ResolveListed {
                    trust_v1_facts: self.v1_facts_trusted(b),
                    ..how
                },
            )
            .await;
        if self.inner.lite_list_carries_logical_facts(b) {
            return sizes;
        }
        downgrade_ciphertext_listings(objects, &mut sizes);
        if opaque {
            // Passthroughs in an opaque bucket have no listing token: their ETag
            // is the stored ETag and their size follows from the ciphertext length.
            let has_passthrough = objects
                .iter()
                .zip(&sizes)
                .any(|((_, meta), size)| *size == ListedSize::StoredOnly && !meta.is_delta());
            if has_passthrough && !self.writes_plaintext(b) && !self.window_of(b).await.is_open() {
                for ((_, meta), size) in objects.iter_mut().zip(sizes.iter_mut()) {
                    if *size == ListedSize::StoredOnly && !meta.is_delta() {
                        if let Some(n) = v2::plaintext_len_of(meta.stored_size()) {
                            meta.file_size = n;
                            *size = ListedSize::Listed;
                        }
                    }
                }
            }
        }
        let need_tokens: Vec<usize> = sizes
            .iter()
            .enumerate()
            .filter_map(|(i, s)| (*s == ListedSize::StoredOnly).then_some(i))
            .collect();
        if !need_tokens.is_empty() {
            let subset: Vec<(String, FileMetadata)> =
                need_tokens.iter().map(|&i| objects[i].clone()).collect();
            let tokens = self.inner.listing_tokens(b, &subset).await;
            let cfg = self.config.load();
            for (i, token) in need_tokens.into_iter().zip(tokens) {
                let Some(t) = token else { continue };
                let (_, meta) = &mut objects[i];
                let size = &mut sizes[i];
                if let Some(lf) = open_token(cfg.ring(), b, &t) {
                    if apply_listing_facts(meta, &t, &lf) {
                        *size = ListedSize::Cached;
                    }
                } else if let (Some(sentinel), Some(fp)) =
                    (&self.sentinel, v2::token_fingerprint(&t.token))
                {
                    if cfg.ring().get(&fp).is_none() {
                        sentinel.sighted(b, fp, &t.stored_key, std::time::Instant::now());
                    }
                }
            }
        }
        self.resolve_token_misses(b, objects, &mut sizes, how).await;
        sizes
    }

    // ── Pass-through ──

    async fn create_bucket(&self, b: &str) -> Result<(), StorageError> {
        // A listed old name stays free: a client bucket of that name could be sealed for it.
        if let Some(holder) = self.config.load().reserved_by(b) {
            tracing::warn!(
                "encryption: CreateBucket '{b}' refused: bucket '{holder}' lists it in \
                 encryption.previous_locations"
            );
            return Err(StorageError::AlreadyExists(b.to_string()));
        }
        self.inner.create_bucket(b).await
    }
    async fn ensure_declared_bucket(&self, b: &str) -> Result<(), StorageError> {
        self.inner.ensure_declared_bucket(b).await
    }
    async fn delete_bucket(&self, b: &str) -> Result<(), StorageError> {
        self.inner.delete_bucket(b).await?;
        // A new bucket of that name starts without the old one's evidence.
        if let Some(sentinel) = &self.sentinel {
            sentinel.forget(b);
        }
        if let Some(record) = &self.record {
            record.forget(&self.conversion_identity(b)).await;
        }
        Ok(())
    }
    async fn list_buckets(&self) -> Result<Vec<String>, StorageError> {
        self.inner.list_buckets().await
    }
    async fn list_buckets_with_dates(
        &self,
    ) -> Result<Vec<(String, chrono::DateTime<chrono::Utc>)>, StorageError> {
        self.inner.list_buckets_with_dates().await
    }
    async fn head_bucket(&self, b: &str) -> Result<bool, StorageError> {
        self.inner.head_bucket(b).await
    }
    async fn confirm_reachable(&self, b: &str) -> Result<(), StorageError> {
        self.inner.confirm_reachable(b).await
    }
    async fn has_reference(&self, b: &str, p: &str) -> Result<bool, StorageError> {
        self.inner.has_reference(b, p).await
    }
    async fn flush_pending(&self) -> Result<(), StorageError> {
        self.inner.flush_pending().await
    }
    async fn reference_fence(
        &self,
        b: &str,
        p: &str,
    ) -> Result<super::traits::RefFence, StorageError> {
        self.inner.reference_fence(b, p).await
    }
    async fn delete_object(
        &self,
        b: &str,
        p: &str,
        f: &str,
        v: crate::storage::ObjectVariant,
    ) -> Result<(), StorageError> {
        self.inner.delete_object(b, p, f, v).await
    }

    // The version is the stored object's: an overwrite changes it too.
    async fn variant_version(
        &self,
        b: &str,
        p: &str,
        f: &str,
        v: crate::storage::ObjectVariant,
    ) -> Result<Option<String>, StorageError> {
        self.inner.variant_version(b, p, f, v).await
    }
    async fn delete_variant_if(
        &self,
        b: &str,
        p: &str,
        f: &str,
        v: crate::storage::ObjectVariant,
        version: &str,
    ) -> Result<bool, StorageError> {
        self.inner.delete_variant_if(b, p, f, v, version).await
    }
    async fn list_deltaspaces(&self, b: &str) -> Result<Vec<String>, StorageError> {
        self.inner.list_deltaspaces(b).await
    }
    async fn list_reference_prefixes(&self, b: &str, s: &str) -> Result<Vec<String>, StorageError> {
        self.inner.list_reference_prefixes(b, s).await
    }
    async fn list_reference_prefix_stream(
        &self,
        b: &str,
        s: &str,
    ) -> Result<futures::stream::BoxStream<'static, Result<String, StorageError>>, StorageError>
    {
        self.inner.list_reference_prefix_stream(b, s).await
    }
    async fn total_size(&self, b: Option<&str>) -> Result<u64, StorageError> {
        self.inner.total_size(b).await
    }
    /// The witness, then the sentinel's cached verdict (no I/O): the background writers defer
    /// instead of failing object after object. A reserved name is no deferral: the write fails.
    async fn reserved_name(&self, bucket: &str) -> Option<String> {
        self.config
            .load()
            .reserved_by(bucket)
            .map(|_| RESERVED_CLIENT_REFUSAL.to_string())
    }
    fn write_refusal(&self, bucket: &str) -> Option<String> {
        if let Err(StorageError::WritesRefused(m)) = self.check_witness(bucket) {
            return Some(m);
        }
        let sentinel = self.sentinel.as_ref()?;
        let cfg = self.config.load();
        let r = sentinel.refusal(bucket, std::time::Instant::now(), |fp| {
            cfg.ring().get(fp).is_some()
        })?;
        // The detail names the bucket, the key and an object: the log has it.
        tracing::debug!(
            "encryption key claim refused a write: {}",
            sentinel::refusal_detail(bucket, &r, None)
        );
        Some(sentinel::KEY_CLAIM_CLIENT_REFUSAL.to_string())
    }
    async fn put_directory_marker(&self, b: &str, k: &str) -> Result<(), StorageError> {
        self.check_write(b).await?;
        self.inner.put_directory_marker(b, k).await
    }
}

/// The logical facts of a listing token, when it opens under a key of
/// `ring` for exactly the stored object it was kept for. Pure.
fn open_token(
    ring: &seal::Keyring,
    bucket: &str,
    t: &crate::storage::ListedToken,
) -> Option<v2::ListingFacts> {
    let entry = ring.get(&v2::token_fingerprint(&t.token)?)?;
    entry.site.open_listing_token(
        &v2::ListedAt {
            bucket,
            stored_key: &t.stored_key,
            stored_etag: super::list_size_cache::bare_etag(&t.stored_etag),
            stored_size: t.stored_size,
        },
        &t.token,
    )
}

/// Apply the facts of an opened listing token to a listed entry. A
/// passthrough's stored size must be exactly the stored size of its
/// logical size; a delta's plaintext size follows from its stored size.
fn apply_listing_facts(
    meta: &mut FileMetadata,
    t: &crate::storage::ListedToken,
    lf: &v2::ListingFacts,
) -> bool {
    let body = v2::plaintext_len_of(t.stored_size);
    if let crate::types::StorageInfo::Delta { delta_size, .. } = &mut meta.storage_info {
        if let Some(b) = body {
            *delta_size = b;
        }
    } else if body != Some(lf.size) {
        return false;
    }
    let digest = hex::encode(lf.etag_digest);
    let etag = match lf.parts {
        0 => digest,
        parts => format!("{digest}-{parts}"),
    };
    super::list_size_cache::apply(
        meta,
        &super::list_size_cache::LogicalFacts::of_listing_token(lf.size, etag),
    );
    true
}

/// On a backend whose listing reports stored bytes, a passthrough entry
/// not resolved yet carries its stored (ciphertext) size: mark it
/// `StoredOnly`. Directory markers stay `Listed`. Pure; unit-tested.
fn downgrade_ciphertext_listings(objects: &[(String, FileMetadata)], sizes: &mut [ListedSize]) {
    for ((key, _), size) in objects.iter().zip(sizes.iter_mut()) {
        if *size == ListedSize::Listed && !key.ends_with('/') {
            *size = ListedSize::StoredOnly;
        }
    }
}
