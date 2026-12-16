// SPDX-License-Identifier: BUSL-1.1

//! The multi-instance encryption witness (issue #116 P3).
//!
//! The YAML config is per node, so two nodes can disagree on how one bucket
//! is encrypted (a node that lacks a bucket's `encryption` block, or its
//! key). The witness makes such a node refuse WRITES to that bucket: two
//! nodes never write one bucket in two forms.
//!
//! ## The manifest
//!
//! `_dgp/encryption/intent-v2.json` in the coordination bucket holds, for
//! each stored bucket (raw backend + real bucket name; the bucket `*` stands
//! for every bucket of the backend with no entry of its own), the published
//! write encryption `{mode, key_id, kcv}`, who set it and when. Never key
//! material: the key id is the public id that every object carries, and
//! the key check value is a truncated HMAC of the key. Written with the CAS
//! rules of the rest of coordination: create with `If-None-Match: *`,
//! replace with `If-Match: <etag>`, re-read and merge on a lost race.
//!
//! ## Who may write an entry (issue #129)
//!
//! Anyone who can write the coordination bucket can write the manifest
//! object, so each ENTRY carries a MAC under a subkey of
//! `DGP_CONFIG_DB_KEY` ([`crate::config_db::key::Subkey::WitnessMac`]). The
//! MAC covers the entry's fields and its storage (and the coordination
//! bucket), so an edited entry, an entry moved to another storage, and an
//! entry copied from another cluster do not verify. `set_at` is a counter
//! that only grows, and each node keeps, per storage, the highest `set_at`
//! that it saw verified (its FLOOR). An older entry, a deleted entry and a
//! missing manifest are a ROLLBACK. Removing an entry writes a MACed
//! tombstone. Each is a disagreement like any other: writes to that storage
//! are refused (reads work) until `witness publish` heals it.
//!
//! ## Who changes an entry (owner decision: no automatic takeover)
//!
//! 1. **Seeding**, create-only: each node adds every storage that it
//!    ENCRYPTS (its bucket blocks, the buckets it names that inherit an
//!    encrypting backend, each encrypting backend's `*`) when the manifest
//!    lacks it. Never plaintext, never a refusal (a proxy mode, no key),
//!    never over a present entry that did not verify.
//! 2. **A config apply** that CHANGES a storage's encryption on a node
//!    publishes that storage (per changed storage). A downgrade needs the
//!    apply's confirmation; a confirmed subject whose intent is plaintext
//!    is published also when the config did not change.
//! 3. **`witness publish`** (`POST /_/api/admin/encryption-witness/publish`,
//!    CLI `deltaglider_proxy witness publish <subject>...`): the operator
//!    publishes this node's current encryption of named storages, e.g.
//!    after a restart rollout (a ConfigMap, an env key). Plaintext needs the
//!    downgrade confirmation. Audited (`bucket_encryption_witness_publish`).
//!
//! Every other disagreement fails CLOSED: a node whose encryption of a
//! witnessed storage differs from the published one refuses writes to it
//! (`503 SlowDown`; reads keep working). The client sees one fixed text; the
//! mismatch, the names and the publish command are in the admin status and
//! the log. A node that takes the verdict from the backend's `*` entry
//! (a bucket block with no entry of its own) is judged against it too.
//!
//! **Freshness**: a verdict holds two polls, measured from the START of the
//! sync that produced it; then the node refuses writes to every witnessed
//! storage until a sync succeeds. At boot the gate starts closed for them.
//! Residual: a write admitted before the gate closes (a large upload) can
//! finish after it.
//!
//! ## Rollout and key rotation
//!
//! The witness has no v1 import: the object `_dgp/encryption/intent.json`
//! of the release before the MACs is never read, because nothing in it is
//! signed. A node that finds no v2 object seeds its own config, as on a new
//! cluster, and a node with a floor refuses (`rolled_back`). A node that holds `DGP_CONFIG_DB_KEY_PREVIOUS` verifies a MAC of
//! either key, writes a MAC of every key that it holds, and re-signs the
//! entries that verify only under the previous key.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::config::{Config, WriteEncryption};
use crate::config_db::key::{derive_subkey, ConfigDbKeys, Subkey};
use crate::storage::{WitnessGate, WitnessGateState, WITNESS_BACKEND_DEFAULT};

/// The manifest object (version 2: entries with MACs).
pub const MANIFEST_KEY: &str = "_dgp/encryption/intent-v2.json";
/// Default poll interval (`DGP_ENCRYPTION_WITNESS_POLL_SECS`).
pub const DEFAULT_POLL_SECS: u64 = 30;
/// The wire version of the manifest.
const WIRE_VERSION: u32 = 2;
/// The largest `set_at` that an entry may have (2^52: a JSON number of any
/// reader holds it, and it is thousands of years in ms). A larger value is
/// no entry; the counter never overflows.
pub const MAX_SET_AT: i64 = 1 << 52;
/// The largest manifest object that a node reads.
const MAX_MANIFEST_BYTES: i64 = 8 * 1024 * 1024;

/// The domain label of an entry MAC. A new field in the MAC input needs a
/// new label (the label names the field order).
const MAC_LABEL: &[u8] = b"dgp-witness-entry-v3";
/// The label of the key id of a MAC key.
const KID_LABEL: &[u8] = b"dgp-witness-kid";

/// A stored bucket: `(raw backend, real bucket)`; `*` = the backend's
/// buckets with no entry of their own.
pub type Storage = (String, String);

/// One published intent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Published {
    #[serde(flatten)]
    pub intent: WriteEncryption,
    /// The node that set it.
    #[serde(default)]
    pub set_by: String,
    /// The counter of this storage's entry: unix ms on the S3 server clock
    /// when that is above the last value, else the last value plus one.
    #[serde(default)]
    pub set_at: i64,
    /// A tombstone: the storage has no intent now (its MAC keeps a deleted
    /// entry from coming back).
    #[serde(default)]
    pub removed: bool,
    /// `kid` → hex HMAC, one per key of the writer (`DGP_CONFIG_DB_KEY` and
    /// `DGP_CONFIG_DB_KEY_PREVIOUS`).
    #[serde(default)]
    pub macs: BTreeMap<String, String>,
}

/// The manifest: backend → real bucket → published intent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub storages: BTreeMap<String, BTreeMap<String, Published>>,
}

/// The counter of an entry cannot go up: only an entry that was written
/// with `DGP_CONFIG_DB_KEY` reaches it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CounterFull(pub Storage);

impl std::fmt::Display for CounterFull {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the entry of {}/{} is at the largest counter value ({MAX_SET_AT}), so it cannot \
             change. Recovery, in this order: 1. stop every instance; 2. on each instance, delete \
             the file `{MANIFEST_CACHE_FILE}` next to its config DB; 3. delete the object \
             `{MANIFEST_KEY}` in the coordination bucket; 4. start the instances. Each one writes \
             its own config as the new entry. An instance that still has its file refuses the \
             storage as `rolled_back`",
            self.0 .0, self.0 .1
        )
    }
}

impl Manifest {
    /// The entry of `s` as it is in the object (whatever its verdict).
    pub fn raw(&self, s: &Storage) -> Option<&Published> {
        self.storages.get(&s.0).and_then(|b| b.get(&s.1))
    }

    fn insert(&mut self, s: &Storage, p: Published) {
        self.version = WIRE_VERSION;
        self.storages
            .entry(s.0.clone())
            .or_default()
            .insert(s.1.clone(), p);
    }

    /// The counter of the next entry of `s`: above the entry that is there
    /// when it verifies (an entry that does not is replaced, so its number
    /// counts for nothing) and above this node's floor, and not below the
    /// server clock.
    fn next_set_at(
        &self,
        keys: &WitnessKeys,
        s: &Storage,
        now: i64,
        floor: Option<i64>,
    ) -> Result<i64, CounterFull> {
        let old = self
            .raw(s)
            .filter(|p| keys.verify(s, p).is_some() && in_range(p.set_at))
            .map_or(0, |p| p.set_at);
        let base = old.max(floor.unwrap_or(0));
        let next = base
            .checked_add(1)
            .filter(|n| *n <= MAX_SET_AT)
            .ok_or_else(|| CounterFull(s.clone()))?;
        Ok(next.max(now.clamp(1, MAX_SET_AT)))
    }

    /// Set the entry of `s` and sign it with every key of this node.
    pub fn put(
        &mut self,
        keys: &WitnessKeys,
        s: &Storage,
        intent: WriteEncryption,
        by: &str,
        now: i64,
        floor: Option<i64>,
    ) -> Result<(), CounterFull> {
        self.write(keys, s, intent, false, by, now, floor)
    }

    /// Remove the entry of `s`: a signed tombstone takes its place.
    pub fn tombstone(
        &mut self,
        keys: &WitnessKeys,
        s: &Storage,
        by: &str,
        now: i64,
        floor: Option<i64>,
    ) -> Result<(), CounterFull> {
        let gone = WriteEncryption {
            mode: "none".into(),
            key_id: None,
            kcv: None,
            opaque_etag: false,
        };
        self.write(keys, s, gone, true, by, now, floor)
    }

    #[allow(clippy::too_many_arguments)]
    fn write(
        &mut self,
        keys: &WitnessKeys,
        s: &Storage,
        intent: WriteEncryption,
        removed: bool,
        by: &str,
        now: i64,
        floor: Option<i64>,
    ) -> Result<(), CounterFull> {
        let mut p = Published {
            intent,
            set_by: by.to_string(),
            set_at: self.next_set_at(keys, s, now, floor)?,
            removed,
            macs: BTreeMap::new(),
        };
        p.macs = keys.macs(s, &p);
        self.insert(s, p);
        Ok(())
    }

    /// Add this node's MAC of every key to the entry of `s` (its fields
    /// stay). Only for an entry that verified.
    fn resign(&mut self, keys: &WitnessKeys, s: &Storage) {
        if let Some(p) = self.storages.get_mut(&s.0).and_then(|b| b.get_mut(&s.1)) {
            let macs = keys.macs(s, p);
            p.macs.extend(macs);
        }
    }

    fn storages(&self) -> impl Iterator<Item = Storage> + '_ {
        self.storages
            .iter()
            .flat_map(|(b, m)| m.keys().map(move |r| (b.clone(), r.clone())))
    }
}

/// How far ahead of the server clock a `set_at` may be and still be re-signed.
const RESIGN_SKEW_MS: i64 = 5 * 60 * 1000;

/// PURE: may this node put its own MAC on an entry that only a previous key
/// verifies? Only when the entry says what this node writes itself and its
/// counter is not ahead of the server clock: a forged entry stays unsigned.
fn resignable(p: &Published, own: Option<&WriteEncryption>, server_now: i64) -> bool {
    own == Some(&p.intent) && p.set_at <= server_now.saturating_add(RESIGN_SKEW_MS)
}

/// PURE: the entries of `m` that this node re-signs (see [`resignable`]).
fn resign_targets(m: &Manifest, judged: &Judged, cfg: &Config, now: i64) -> Vec<Storage> {
    judged
        .previous_key_only()
        .into_iter()
        .filter(|s| {
            m.raw(s)
                .is_some_and(|p| resignable(p, intent_of(cfg, s).as_ref(), now))
        })
        .collect()
}

fn in_range(set_at: i64) -> bool {
    (1..=MAX_SET_AT).contains(&set_at)
}

// ── MAC ────────────────────────────────────────────────────────────────

fn lp(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&u64::try_from(s.len()).unwrap_or(u64::MAX).to_be_bytes());
    out.extend_from_slice(s.as_bytes());
}

fn opt(out: &mut Vec<u8>, v: &Option<String>) {
    match v {
        None => out.push(0),
        Some(s) => {
            out.push(1);
            lp(out, s);
        }
    }
}

/// PURE: the bytes that an entry MAC covers. The label names the order of
/// the fields. Every field is length-prefixed, so two entries (or an entry
/// of another storage or cluster) never give the same bytes. The patterns
/// list EVERY field of the entry: a new field breaks this function until it
/// joins the input (and the label changes).
pub fn entry_mac_input(coordination_bucket: &str, s: &Storage, p: &Published) -> Vec<u8> {
    let WriteEncryption {
        mode,
        key_id,
        kcv,
        opaque_etag,
    } = &p.intent;
    let Published {
        intent: _,
        set_by,
        set_at,
        removed,
        macs: _,
    } = p;
    let mut out = MAC_LABEL.to_vec();
    lp(&mut out, coordination_bucket);
    lp(&mut out, &s.0);
    lp(&mut out, &s.1);
    lp(&mut out, mode);
    opt(&mut out, key_id);
    opt(&mut out, kcv);
    out.push(u8::from(*opaque_etag));
    out.extend_from_slice(&set_at.to_be_bytes());
    lp(&mut out, set_by);
    out.push(u8::from(*removed));
    out
}

struct MacKey {
    kid: String,
    key: Zeroizing<[u8; 32]>,
}

impl MacKey {
    fn new(db_key: &str) -> Self {
        let key = Zeroizing::new(derive_subkey(db_key, Subkey::WitnessMac));
        let kid = hex::encode(Self::mac(&key, KID_LABEL).finalize().into_bytes())[..8].to_string();
        Self { kid, key }
    }

    fn mac(key: &[u8; 32], input: &[u8]) -> Hmac<Sha256> {
        let mut mac =
            <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("HMAC takes a key of any size");
        mac.update(input);
        mac
    }
}

/// The MAC keys of this node (the primary first, then `_PREVIOUS`) and the
/// coordination bucket that the MACs bind.
pub struct WitnessKeys {
    coordination_bucket: String,
    keys: Vec<MacKey>,
}

impl std::fmt::Debug for WitnessKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "WitnessKeys({} keys, <redacted>)", self.keys.len())
    }
}

impl WitnessKeys {
    /// The keys of the synced copy: the primary and `_PREVIOUS`
    /// ([`ConfigDbKeys::for_synced_copy`]); the node's own key file never
    /// signs a shared object.
    pub fn new(db_keys: &ConfigDbKeys, coordination_bucket: &str) -> Self {
        let shared = db_keys.for_synced_copy();
        let keys = std::iter::once(shared.primary.expose())
            .chain(shared.fallbacks.iter().map(|(_, k)| k.expose()))
            .map(MacKey::new)
            .collect();
        Self {
            coordination_bucket: coordination_bucket.to_string(),
            keys,
        }
    }

    /// `kid` → hex MAC of `p` under every key.
    fn macs(&self, s: &Storage, p: &Published) -> BTreeMap<String, String> {
        let input = entry_mac_input(&self.coordination_bucket, s, p);
        self.keys
            .iter()
            .map(|k| {
                (
                    k.kid.clone(),
                    hex::encode(MacKey::mac(&k.key, &input).finalize().into_bytes()),
                )
            })
            .collect()
    }

    /// `Some(true)`: a MAC of the primary key verifies; `Some(false)`: only
    /// one of a previous key; `None`: none of the keys of this node does.
    fn verify(&self, s: &Storage, p: &Published) -> Option<bool> {
        let input = entry_mac_input(&self.coordination_bucket, s, p);
        self.keys.iter().enumerate().find_map(|(i, k)| {
            let tag = hex::decode(p.macs.get(&k.kid)?).ok()?;
            MacKey::mac(&k.key, &input)
                .verify_slice(&tag)
                .is_ok()
                .then_some(i == 0)
        })
    }
}

// ── Verdicts ───────────────────────────────────────────────────────────

/// Why an entry is no agreement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MismatchReason {
    /// The entry verified and this node writes another form.
    Differs,
    /// No MAC of a key of this node verifies the entry (it was edited, it
    /// is not of this storage or cluster, or its key is not held here).
    Unauthenticated,
    /// The entry is older than one that this node saw, or it is gone.
    RolledBack,
}

/// What one entry is worth.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryVerdict {
    /// Verified, not below the floor; `primary`: a MAC of the primary key.
    Valid {
        primary: bool,
    },
    Unauthenticated,
    RolledBack,
}

/// PURE: the verdict of the entry `p` of `s`, with `floor` the highest
/// `set_at` that this node saw verified for `s`.
pub fn entry_verdict(
    p: &Published,
    s: &Storage,
    keys: &WitnessKeys,
    floor: Option<i64>,
) -> EntryVerdict {
    if !in_range(p.set_at) {
        return EntryVerdict::Unauthenticated;
    }
    let Some(primary) = keys.verify(s, p) else {
        return EntryVerdict::Unauthenticated;
    };
    if floor.is_some_and(|f| p.set_at < f) {
        return EntryVerdict::RolledBack;
    }
    EntryVerdict::Valid { primary }
}

/// The highest verified `set_at` per storage that this node saw: node
/// local, never lowered.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Floors(BTreeMap<String, BTreeMap<String, i64>>);

impl Floors {
    pub fn get(&self, s: &Storage) -> Option<i64> {
        self.0.get(&s.0).and_then(|b| b.get(&s.1)).copied()
    }

    pub fn raise(&mut self, s: &Storage, set_at: i64) {
        let f = self
            .0
            .entry(s.0.clone())
            .or_default()
            .entry(s.1.clone())
            .or_insert(set_at);
        *f = (*f).max(set_at);
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn storages(&self) -> impl Iterator<Item = Storage> + '_ {
        self.0
            .iter()
            .flat_map(|(b, m)| m.keys().map(move |r| (b.clone(), r.clone())))
    }
}

#[derive(Debug, Clone)]
enum Judgement {
    Entry(Published, EntryVerdict),
    /// A floor and no entry: the entry was deleted.
    Missing,
}

/// What a node makes of a manifest: every entry with its verdict, and the
/// storages that have a floor and no entry.
#[derive(Debug, Clone, Default)]
pub struct Judged {
    entries: BTreeMap<Storage, Judgement>,
}

/// The state of one storage in a [`Judged`] manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing<'a> {
    /// A verified entry with an intent.
    Live(&'a Published),
    /// An entry that does not count (see [`MismatchReason`]).
    Bad(MismatchReason),
    /// A verified tombstone.
    Gone,
    Absent,
}

impl Judged {
    /// Judge `manifest` with this node's `keys` and `floors`.
    pub fn judge(manifest: &Manifest, keys: &WitnessKeys, floors: &Floors) -> Self {
        let mut entries: BTreeMap<Storage, Judgement> = manifest
            .storages()
            .filter_map(|s| {
                let p = manifest.raw(&s)?.clone();
                let v = entry_verdict(&p, &s, keys, floors.get(&s));
                Some((s, Judgement::Entry(p, v)))
            })
            .collect();
        for s in floors.storages() {
            entries.entry(s).or_insert(Judgement::Missing);
        }
        Self { entries }
    }

    pub fn standing(&self, s: &Storage) -> Standing<'_> {
        match self.entries.get(s) {
            None => Standing::Absent,
            Some(Judgement::Missing) => Standing::Bad(MismatchReason::RolledBack),
            Some(Judgement::Entry(_, EntryVerdict::Unauthenticated)) => {
                Standing::Bad(MismatchReason::Unauthenticated)
            }
            Some(Judgement::Entry(_, EntryVerdict::RolledBack)) => {
                Standing::Bad(MismatchReason::RolledBack)
            }
            Some(Judgement::Entry(p, EntryVerdict::Valid { .. })) if p.removed => Standing::Gone,
            Some(Judgement::Entry(p, EntryVerdict::Valid { .. })) => Standing::Live(p),
        }
    }

    /// The verified entry of `s` with an intent.
    pub fn live(&self, s: &Storage) -> Option<&Published> {
        match self.standing(s) {
            Standing::Live(p) => Some(p),
            _ => None,
        }
    }

    /// An entry that counts or that blocks: the storages that a node
    /// witnesses and never seeds over.
    pub fn has_entry(&self, s: &Storage) -> bool {
        matches!(self.standing(s), Standing::Live(_) | Standing::Bad(_))
    }

    /// Does any storage stand rolled back (an older entry, or a gone one)?
    fn any_rolled_back(&self) -> bool {
        self.entries
            .keys()
            .any(|s| matches!(self.standing(s), Standing::Bad(MismatchReason::RolledBack)))
    }

    /// The storages with a live or a bad entry.
    pub fn storages(&self) -> impl Iterator<Item = Storage> + '_ {
        self.entries.keys().filter(|s| self.has_entry(s)).cloned()
    }

    /// Every verified entry (a tombstone too) with its `set_at`: what the
    /// floors rise to.
    fn verified(&self) -> impl Iterator<Item = (&Storage, i64)> + '_ {
        self.entries.iter().filter_map(|(s, j)| match j {
            Judgement::Entry(p, EntryVerdict::Valid { .. }) => Some((s, p.set_at)),
            _ => None,
        })
    }

    /// The storages whose verified entry carries no MAC of the primary key.
    fn previous_key_only(&self) -> Vec<Storage> {
        self.entries
            .iter()
            .filter_map(|(s, j)| match j {
                Judgement::Entry(_, EntryVerdict::Valid { primary: false }) => Some(s.clone()),
                _ => None,
            })
            .collect()
    }

    /// The judgement of a test or a fixture: every entry verified.
    #[cfg(test)]
    pub fn trusted(entries: &[(Storage, WriteEncryption)]) -> Self {
        let mut m = Manifest::default();
        let keys = WitnessKeys::new(&ConfigDbKeys::primary_only(&"t".repeat(40)), "coord");
        for (s, i) in entries {
            m.put(&keys, s, i.clone(), "node-a", 1, None).unwrap();
        }
        Self::judge(&m, &keys, &Floors::default())
    }
}

/// A storage where this node and the manifest disagree. Serialized with the
/// `detail` ([`Mismatch::refusal`]): the admin status is where an operator
/// reads why a write is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mismatch {
    pub backend: String,
    pub bucket: String,
    /// This node's write encryption.
    pub local: WriteEncryption,
    /// The published one. `None` unless the entry verified and differs: the
    /// text of an entry that did not verify is shown nowhere.
    pub published: Option<WriteEncryption>,
    /// Who set the verified entry; empty when it did not verify.
    pub set_by: String,
    pub reason: MismatchReason,
}

impl Serialize for Mismatch {
    fn serialize<S: serde::Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut st = ser.serialize_struct("Mismatch", 7)?;
        st.serialize_field("backend", &self.backend)?;
        st.serialize_field("bucket", &self.bucket)?;
        st.serialize_field("local", &self.local)?;
        if let Some(p) = &self.published {
            st.serialize_field("published", p)?;
        }
        st.serialize_field("set_by", &self.set_by)?;
        st.serialize_field("reason", &self.reason)?;
        st.serialize_field("detail", &self.refusal())?;
        st.end()
    }
}

impl Mismatch {
    /// The refusal of a write, with every detail: for the admin status and
    /// the log, never for an S3 client (that reads
    /// [`crate::storage::WITNESS_CLIENT_REFUSAL`]).
    pub fn refusal(&self) -> String {
        let which = if self.bucket == WITNESS_BACKEND_DEFAULT {
            format!(
                "the buckets on backend '{}' without an entry of their own",
                self.backend
            )
        } else {
            format!("bucket '{}' on backend '{}'", self.bucket, self.backend)
        };
        let publish = format!(
            "run `deltaglider_proxy witness publish {}` (POST \
             /_/api/admin/encryption-witness/publish) on an instance that has the encryption \
             that you want",
            self.subject()
        );
        match (&self.reason, &self.published) {
            (MismatchReason::Differs, Some(p)) => {
                let keys_differ = same_id_other_key(&self.local, p);
                format!(
                    "{which}: this instance writes with {}, but the encryption that the \
                     instances share (coordination bucket) is {}{}, set by '{}'. This instance \
                     refuses writes until they agree: apply the same config here, or, if this \
                     instance has the encryption that you want, {publish}. Reads keep working",
                    self.local.describe(),
                    p.describe(),
                    if keys_differ {
                        " (the same key id names another key)"
                    } else {
                        ""
                    },
                    self.set_by,
                )
            }
            (MismatchReason::RolledBack, _) => format!(
                "{which}: the shared entry for it is older than one that this instance saw, or \
                 it is gone. This instance refuses writes until a newer entry is published: \
                 {publish}. Reads keep working"
            ),
            // `Differs` always has its entry; the text is the safe one.
            (MismatchReason::Unauthenticated | MismatchReason::Differs, _) => format!(
                "{which}: the shared entry for it does not verify with this instance's \
                 DGP_CONFIG_DB_KEY (it was edited, it belongs to another storage or cluster, or \
                 it is signed with a key that this instance does not hold). This instance \
                 refuses writes until it is replaced: {publish}. Reads keep working"
            ),
        }
    }

    /// The `witness publish` subject that publishes this storage.
    pub fn subject(&self) -> String {
        if self.bucket == WITNESS_BACKEND_DEFAULT {
            format!("backend:{}", self.backend)
        } else {
            self.bucket.clone()
        }
    }
}

/// Reads a body up to `cap` bytes; a longer one is an error, with or without a content length.
async fn collect_capped<E>(
    body: impl futures::Stream<Item = Result<bytes::Bytes, E>>,
    cap: usize,
) -> Result<Vec<u8>, String> {
    use futures::StreamExt;
    let mut body = std::pin::pin!(body);
    let mut out = Vec::new();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|_| "reading broke off".to_string())?;
        if out.len() + chunk.len() > cap {
            return Err(format!("larger than {cap} bytes"));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// One key id with another key: same mode and id, a different key check value.
fn same_id_other_key(a: &WriteEncryption, b: &WriteEncryption) -> bool {
    a.mode == b.mode && a.key_id == b.key_id && a.kcv != b.kcv
}

// ── Pure decisions ──────────────────────────────────────────────────────

/// This node's write encryption of `s`, or `None` when the node does not
/// define the backend (it cannot write there).
pub fn intent_of(cfg: &Config, s: &Storage) -> Option<WriteEncryption> {
    cfg.encryption_for_storage(&s.0, &s.1)
        .map(|e| e.write_encryption())
}

/// The storages that this node gives their own `encryption` block.
pub fn override_storages(cfg: &Config) -> BTreeSet<Storage> {
    cfg.bucket_encryption_overrides()
        .into_iter()
        .filter(|o| {
            !o.bucket
                .starts_with(crate::maintenance::migrate::TRANSIENT_PREFIX)
        })
        .map(|o| (o.backend, o.real_bucket))
        .collect()
}

/// Every storage that this node's config fixes: each named bucket's
/// storage, and each backend's `*`.
fn config_storages(cfg: &Config) -> BTreeSet<Storage> {
    let mut out: BTreeSet<Storage> = cfg
        .buckets
        .keys()
        .filter(|b| !b.starts_with(crate::maintenance::migrate::TRANSIENT_PREFIX))
        .filter_map(|b| cfg.bucket_storage(b))
        .collect();
    out.extend(
        cfg.effective_backends()
            .into_iter()
            .map(|(name, _)| (name.to_string(), WITNESS_BACKEND_DEFAULT.to_string())),
    );
    out
}

/// The storages this node seeds (create-only): every storage of its config
/// that it ENCRYPTS with a usable key. Plaintext and a refusal (a proxy mode
/// with no key) are never seeded.
pub fn seeds(cfg: &Config) -> Vec<(Storage, WriteEncryption)> {
    config_storages(cfg)
        .into_iter()
        .filter_map(|s| intent_of(cfg, &s).map(|i| (s, i)))
        .filter(|(_, i)| i.encrypts() && !i.refuses_writes())
        .collect()
}

/// The storages this node witnesses: the manifest's that it can write (an
/// entry that did not verify too), its seeds and its own overrides.
pub fn witnessed(cfg: &Config, judged: &Judged) -> BTreeSet<Storage> {
    let mut out: BTreeSet<Storage> = judged
        .storages()
        .filter(|s| intent_of(cfg, s).is_some())
        .collect();
    out.extend(seeds(cfg).into_iter().map(|(s, _)| s));
    out.extend(override_storages(cfg));
    out
}

/// Every manifest entry that this node can write and disagrees with (an
/// entry that did not verify, or is rolled back, is a disagreement), and
/// every storage of this node with no entry of its own that disagrees with
/// its backend's `*` entry (the gate judges such a bucket by `*`, so the
/// verdict must too: a bucket block `mode: none` on a backend that the
/// others encrypt is a mismatch, never an agreement).
pub fn mismatches(cfg: &Config, judged: &Judged) -> Vec<Mismatch> {
    let judge_by = |s: &Storage, by: &Storage| -> Option<Mismatch> {
        let local = intent_of(cfg, s)?;
        let (reason, published, set_by) = match judged.standing(by) {
            Standing::Live(p) if local != p.intent => (
                MismatchReason::Differs,
                Some(p.intent.clone()),
                p.set_by.clone(),
            ),
            Standing::Bad(reason) => (reason, None, String::new()),
            _ => return None,
        };
        Some(Mismatch {
            backend: s.0.clone(),
            bucket: s.1.clone(),
            local,
            published,
            set_by,
            reason,
        })
    };
    let mut out: Vec<Mismatch> = judged.storages().filter_map(|s| judge_by(&s, &s)).collect();
    let mut own: BTreeSet<Storage> = override_storages(cfg);
    own.extend(config_storages(cfg));
    for s in own {
        if s.1 == WITNESS_BACKEND_DEFAULT || judged.has_entry(&s) {
            continue;
        }
        let star = (s.0.clone(), WITNESS_BACKEND_DEFAULT.to_string());
        out.extend(judge_by(&s, &star));
    }
    out
}

/// The gate state of a judgement.
pub fn gate_state(cfg: &Config, judged: &Judged, found: &[Mismatch]) -> WitnessGateState {
    WitnessGateState {
        refused: found
            .iter()
            .map(|m| ((m.backend.clone(), m.bucket.clone()), m.refusal()))
            .collect(),
        witnessed: witnessed(cfg, judged).into_iter().collect(),
    }
}

/// The storages whose write encryption a change from `old` to `new`
/// changed on this node, among `candidates`. What an apply publishes.
pub fn changed_storages(
    old: &Config,
    new: &Config,
    candidates: &BTreeSet<Storage>,
) -> Vec<(Storage, WriteEncryption)> {
    candidates
        .iter()
        .filter_map(|s| {
            let after = intent_of(new, s)?;
            (intent_of(old, s).as_ref() != Some(&after)).then(|| (s.clone(), after))
        })
        .collect()
}

/// The storages that a list of subjects names (downgrade confirmations,
/// `witness publish`): a bucket name (its storage), `backend:<name>` (every
/// candidate storage on it), and `route:default` (the default backend's
/// `*`).
pub fn confirmed_storages(
    cfg: &Config,
    candidates: &BTreeSet<Storage>,
    confirmed: &[String],
) -> BTreeSet<Storage> {
    let named: BTreeSet<Storage> = confirmed
        .iter()
        .filter_map(|c| cfg.bucket_storage(c))
        .collect();
    candidates
        .iter()
        .filter(|s| {
            named.contains(*s)
                || confirmed.iter().any(|c| *c == format!("backend:{}", s.0))
                || (s.1 == WITNESS_BACKEND_DEFAULT
                    && s.0 == cfg.default_backend_name()
                    && confirmed
                        .iter()
                        .any(|c| c == crate::config::DEFAULT_ROUTE_SUBJECT))
        })
        .cloned()
        .collect()
}

/// PURE: what an apply publishes (see `EncryptionWitness::publish_changes`).
pub fn changes_to_publish(
    old: &Config,
    new: &Config,
    cached: &Judged,
    confirmed: &[String],
) -> Vec<(Storage, WriteEncryption)> {
    let mut candidates: BTreeSet<Storage> = cached.storages().collect();
    candidates.extend(config_storages(old));
    candidates.extend(config_storages(new));
    candidates.extend(override_storages(old));
    candidates.extend(override_storages(new));
    let mut publish = changed_storages(old, new, &candidates);
    for s in confirmed_storages(new, &candidates, confirmed) {
        // A confirmation publishes a downgrade, never an arbitrary
        // intent over the one that the others write with.
        if let Some(i) = intent_of(new, &s).filter(|i| !i.encrypts()) {
            if !publish.iter().any(|(p, _)| *p == s) {
                publish.push((s, i));
            }
        }
    }
    // A plaintext storage that nothing witnesses (no entry of its own
    // and no `*` of its backend) needs no entry.
    publish.retain(|(s, i)| {
        i.encrypts()
            || cached.has_entry(s)
            || cached.has_entry(&(s.0.clone(), WITNESS_BACKEND_DEFAULT.to_string()))
    });
    publish
}

/// The storages of this node that a publish may name: the manifest's that
/// it can write, and every storage of its config.
fn publish_candidates(cfg: &Config, judged: &Judged) -> BTreeSet<Storage> {
    let mut out: BTreeSet<Storage> = judged
        .storages()
        .filter(|s| intent_of(cfg, s).is_some())
        .collect();
    out.extend(config_storages(cfg));
    out.extend(override_storages(cfg));
    out
}

/// Why an operator publish is refused before any write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublishRefusal {
    /// No storage of this node matches a subject.
    Unknown(Vec<String>),
    /// A storage would be published as plaintext without its confirmation.
    Downgrade(Vec<String>),
    /// The counter of an entry is at its limit (see [`CounterFull`]).
    CounterFull(String),
}

impl std::fmt::Display for PublishRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unknown(s) => write!(
                f,
                "no storage of this instance matches {s:?}: name a configured bucket, \
                 `backend:<name>` or `route:default`"
            ),
            Self::Downgrade(s) => write!(
                f,
                "this instance stores {s:?} in plaintext: publishing that is a downgrade. \
                 Send the request again with the header `X-DGP-Confirm-Encryption-Downgrade: \
                 <subject>` (`witness publish --confirm-encryption-downgrade <subject>`)"
            ),
            Self::CounterFull(m) => f.write_str(m),
        }
    }
}

/// PURE plan of an operator publish: every storage the subjects name, with
/// this node's intent; refused when a subject names nothing or a plaintext
/// intent lacks its confirmation.
pub fn plan_publish(
    cfg: &Config,
    judged: &Judged,
    subjects: &[String],
    confirmed: &[String],
) -> Result<Vec<(Storage, WriteEncryption)>, PublishRefusal> {
    let candidates = publish_candidates(cfg, judged);
    let unknown: Vec<String> = subjects
        .iter()
        .filter(|sub| confirmed_storages(cfg, &candidates, std::slice::from_ref(*sub)).is_empty())
        .cloned()
        .collect();
    if !unknown.is_empty() {
        return Err(PublishRefusal::Unknown(unknown));
    }
    let plan: Vec<(Storage, WriteEncryption)> = confirmed_storages(cfg, &candidates, subjects)
        .into_iter()
        .filter_map(|s| intent_of(cfg, &s).map(|i| (s, i)))
        .collect();
    let unconfirmed: Vec<String> = plan
        .iter()
        .filter(|(s, i)| {
            !i.encrypts()
                && confirmed_storages(cfg, &BTreeSet::from([s.clone()]), confirmed).is_empty()
        })
        .map(|(s, _)| format!("{}/{}", s.0, s.1))
        .collect();
    if !unconfirmed.is_empty() {
        return Err(PublishRefusal::Downgrade(unconfirmed));
    }
    Ok(plan)
}

/// Wall time: only for the stamps written into the manifest. Ages are
/// judged on [`WitnessGate::now_ms`].
fn unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

// ── The witness ─────────────────────────────────────────────────────────

/// The witness verdict. `/_/ready` shows `status` only; the admin API
/// (`GET /_/api/admin/encryption-witness`) shows all of it.
#[derive(Debug, Clone, Default, Serialize)]
pub struct WitnessStatus {
    /// `agree`, `mismatch`, `unknown` (the coordination bucket did not
    /// answer; the gate refuses the witnessed buckets once the last good
    /// verdict is older than two polls), or `unavailable` (the witness has
    /// no client: the witnessed buckets refuse writes).
    pub status: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mismatches: Vec<Mismatch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// How many entries verify only with `DGP_CONFIG_DB_KEY_PREVIOUS`.
    /// While it is above 0 on any instance, the previous key must stay.
    pub previous_key_entries: usize,
    /// The node-local floor file could not be saved (retried at each sync).
    /// While it is set, a restart of this node forgets its floors.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state_error: Option<String>,
}

/// Why a witness operation failed.
#[derive(Debug)]
pub enum WitnessError {
    /// The coordination bucket did not answer, or its object is unusable.
    Failed(String),
    /// See [`CounterFull`].
    CounterFull(CounterFull),
}

impl std::fmt::Display for WitnessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Failed(e) => f.write_str(e),
            Self::CounterFull(c) => c.fmt(f),
        }
    }
}

impl From<String> for WitnessError {
    fn from(e: String) -> Self {
        Self::Failed(e)
    }
}

impl From<CounterFull> for WitnessError {
    fn from(c: CounterFull) -> Self {
        Self::CounterFull(c)
    }
}

/// What a node keeps between two starts, in the config-DB directory: the
/// last manifest read (judged again at boot, a node that starts while the
/// coordination bucket does not answer judges against it) and the floors.
/// It holds no key material.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct NodeState {
    /// The coordination bucket that this state belongs to; another bucket
    /// starts with an empty state.
    #[serde(default)]
    coordination_bucket: String,
    #[serde(default)]
    floors: Floors,
    #[serde(default)]
    manifest: Manifest,
}

/// The witness of one node.
pub struct EncryptionWitness {
    /// `None`: the coordination client could not be built (`unavailable`;
    /// the gate stays closed for the witnessed storages, judged at each
    /// apply).
    client: Option<aws_sdk_s3::Client>,
    bucket: String,
    node_id: String,
    gate: Arc<WitnessGate>,
    keys: WitnessKeys,
    /// The last manifest read and the floors.
    state: parking_lot::Mutex<NodeState>,
    /// S3 server clock minus local clock, in ms, from the last read.
    server_offset_ms: std::sync::atomic::AtomicI64,
    status: arc_swap::ArcSwap<WitnessStatus>,
    /// One sync at a time (a poll, an apply, a publish).
    running: tokio::sync::Mutex<()>,
    /// Where [`NodeState`] is saved.
    cache_path: Option<std::path::PathBuf>,
    /// Why the last save of [`NodeState`] failed (`None`: it worked).
    save_error: parking_lot::Mutex<Option<String>>,
    /// The publishes of an apply that failed: retried at each sync while
    /// they are still this node's intent.
    pending: parking_lot::Mutex<Vec<(Storage, WriteEncryption)>>,
    /// What the last apply's publish replaced: `(storage, previous entry,
    /// published intent)`. A rollback of that apply puts it back.
    last_publish: parking_lot::Mutex<Vec<(Storage, Option<Published>, WriteEncryption)>>,
    /// What the validation of the coordination bucket proved (shared with
    /// the other coordination writers, [`Self::with_profile_cell`]). While
    /// it is unknown, the manifest is not written.
    profile: super::if_match::ProfileCell,
}

/// The file of the saved state, in the config-DB directory.
pub const MANIFEST_CACHE_FILE: &str = "encryption-witness.json";

/// Write `state` to `path`: a 0600 temp file renamed over it.
fn save_state(path: &std::path::Path, state: &NodeState) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("json.tmp");
    {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        f.write_all(&serde_json::to_vec(state).map_err(std::io::Error::other)?)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

/// The saved state at `path`, if one parses.
fn load_state(path: &std::path::Path) -> Option<NodeState> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// PURE: the manifest object `body`. The error names no text of the body: it
/// is not trusted.
fn parse_manifest(body: &[u8]) -> Result<Manifest, String> {
    let m: Manifest = serde_json::from_slice(body).map_err(|e| {
        format!(
            "{MANIFEST_KEY} is not a valid manifest (line {}, column {})",
            e.line(),
            e.column()
        )
    })?;
    if m.version != WIRE_VERSION {
        return Err(format!(
            "{MANIFEST_KEY} has a version that this release does not read"
        ));
    }
    Ok(m)
}

/// The wait before the one re-read of a manifest that looks rolled back.
const REREAD_DELAY: std::time::Duration = std::time::Duration::from_millis(750);

/// A store that lags can answer a read with the object from before a write
/// that it took. So a read that judges a storage `rolled_back` is read once
/// more after [`REREAD_DELAY`], and the second read counts. A real rollback
/// shows again, and the verdict only comes one read later. Pure but for
/// `again`.
async fn settle<F, Fut>(
    read: Manifest,
    keys: &WitnessKeys,
    floors: &Floors,
    again: F,
) -> Result<Manifest, WitnessError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<Manifest, WitnessError>>,
{
    if !Judged::judge(&read, keys, floors).any_rolled_back() {
        return Ok(read);
    }
    tokio::time::sleep(REREAD_DELAY).await;
    again().await
}

/// How many times a CAS write re-reads and merges after a lost race.
const CAS_ATTEMPTS: usize = 8;

/// The status error of a witness with no client.
const UNAVAILABLE: &str = "the coordination client could not be built";

impl EncryptionWitness {
    /// A witness whose gate starts CLOSED for the storages that `cfg`
    /// witnesses, until the first sync succeeds. `client: None` = the
    /// coordination client could not be built: the status is `unavailable`
    /// and the gate stays closed (each apply judges the new config).
    ///
    /// `cache_dir`: where the last good state is saved. A saved manifest
    /// is judged at once: until the first sync succeeds, every storage in
    /// it is refused as well (a node with a lagging plaintext config that
    /// starts during a coordination outage seeds nothing of its own).
    /// `db_keys`: the config DB keys, whose subkeys sign and verify the
    /// entries.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        client: Option<aws_sdk_s3::Client>,
        bucket: String,
        node_id: String,
        poll: std::time::Duration,
        gate: Arc<WitnessGate>,
        cfg: &Config,
        cache_dir: Option<&std::path::Path>,
        db_keys: &ConfigDbKeys,
    ) -> Self {
        Self::close_gate(&gate, cfg, poll);
        let keys = WitnessKeys::new(db_keys, &bucket);
        let cache_path = cache_dir.map(|d| d.join(MANIFEST_CACHE_FILE));
        let state = cache_path
            .as_deref()
            .and_then(load_state)
            .filter(|s| s.coordination_bucket == bucket)
            .unwrap_or_else(|| NodeState {
                coordination_bucket: bucket.clone(),
                ..Default::default()
            });
        let judged = Judged::judge(&state.manifest, &keys, &state.floors);
        let found = mismatches(cfg, &judged);
        gate.set(gate_state(cfg, &judged, &found));
        let unavailable = client.is_none();
        Self {
            client,
            bucket,
            node_id,
            gate,
            keys,
            cache_path,
            save_error: Default::default(),
            pending: Default::default(),
            last_publish: Default::default(),
            profile: Default::default(),
            state: parking_lot::Mutex::new(state),
            server_offset_ms: Default::default(),
            status: arc_swap::ArcSwap::from_pointee(WitnessStatus {
                status: if unavailable {
                    "unavailable"
                } else {
                    "unknown"
                },
                error: unavailable.then(|| UNAVAILABLE.to_string()),
                ..Default::default()
            }),
            running: tokio::sync::Mutex::new(()),
        }
    }

    /// Turn `gate` on with nothing synced: every storage that `cfg`
    /// witnesses is refused until a sync succeeds. A verdict holds two
    /// polls from the start of the sync that made it.
    pub fn close_gate(gate: &WitnessGate, cfg: &Config, poll: std::time::Duration) {
        gate.activate(poll.max(std::time::Duration::from_secs(1)) * 2);
        gate.set(gate_state(cfg, &Judged::default(), &[]));
    }

    /// The last verdict.
    pub fn status(&self) -> WitnessStatus {
        (**self.status.load()).clone()
    }

    fn client(&self) -> Result<&aws_sdk_s3::Client, String> {
        self.client.as_ref().ok_or_else(|| UNAVAILABLE.to_string())
    }

    /// Now, in unix ms on the S3 server clock (estimated). The estimate may
    /// jump with the node clock: a counter never goes down because of it
    /// ([`Manifest::put`] takes the larger of this and the last value + 1).
    fn server_now(&self) -> i64 {
        unix_ms()
            + self
                .server_offset_ms
                .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Read the profile of the coordination bucket (the `If-Match` form)
    /// from the shared `cell` on every write. While the cell is unknown,
    /// a write fails and the gate of the buckets stays closed.
    pub fn with_profile_cell(mut self, cell: super::if_match::ProfileCell) -> Self {
        self.profile = cell;
        self
    }

    /// The last manifest read, judged with this node's keys and floors.
    fn judged(&self) -> Judged {
        let st = self.state.lock();
        Judged::judge(&st.manifest, &self.keys, &st.floors)
    }

    /// Take `manifest` as the last read: its verified entries raise the
    /// floors. Returns its judgement (against the floors before the rise).
    fn adopt(&self, manifest: &Manifest) -> Judged {
        let mut st = self.state.lock();
        let judged = Judged::judge(manifest, &self.keys, &st.floors);
        let rises: Vec<(Storage, i64)> = judged.verified().map(|(s, at)| (s.clone(), at)).collect();
        for (s, at) in rises {
            st.floors.raise(&s, at);
        }
        st.manifest = manifest.clone();
        judged
    }

    fn save(&self) {
        let Some(path) = &self.cache_path else {
            return;
        };
        let state = self.state.lock().clone();
        let failed = save_state(path, &state).err().map(|e| {
            let text = format!("could not save {}: {e}", path.display());
            tracing::warn!("encryption witness: {text}");
            text
        });
        *self.save_error.lock() = failed;
    }

    /// Judge `cfg` against the last manifest read, with no I/O: the gate
    /// follows a config change at once.
    pub fn judge(&self, cfg: &Config) {
        let judged = self.judged();
        let found = mismatches(cfg, &judged);
        self.gate.set(gate_state(cfg, &judged, &found));
        let error = self.status.load().error.clone();
        self.publish_status(found, error, judged.previous_key_only().len());
    }

    fn publish_status(&self, found: Vec<Mismatch>, error: Option<String>, previous: usize) {
        let status = match (&error, found.is_empty()) {
            (Some(_), _) if self.client.is_none() => "unavailable",
            (Some(_), _) => "unknown",
            (None, true) => "agree",
            (None, false) => "mismatch",
        };
        self.status.store(Arc::new(WitnessStatus {
            status,
            mismatches: found,
            error,
            previous_key_entries: previous,
            state_error: self.save_error.lock().clone(),
        }));
    }

    /// GET `key`: its body and ETag, or `None` for a missing OBJECT. A
    /// missing coordination BUCKET (NoSuchBucket) is a failure: read as "no
    /// manifest", a node with a lagging plaintext config would witness
    /// nothing and write plaintext.
    async fn fetch_capped(&self, key: &str) -> Result<Option<(Vec<u8>, Option<String>)>, String> {
        use super::cas::sdk_error_signal;
        let client = self.client()?;
        let date = super::server_clock::ServerDate::default();
        let sent_at = unix_ms();
        let got = client
            .get_object()
            .bucket(&self.bucket)
            .key(key)
            .customize()
            .interceptor(date.clone())
            .send()
            .await;
        if let Some(server_secs) = date.get() {
            self.server_offset_ms.store(
                server_secs * 1000 - sent_at,
                std::sync::atomic::Ordering::Relaxed,
            );
        }
        match got {
            Ok(out) => {
                if out.content_length().is_some_and(|n| n > MAX_MANIFEST_BYTES) {
                    return Err(format!("{key} is larger than {MAX_MANIFEST_BYTES} bytes"));
                }
                let etag = out.e_tag().map(str::to_string);
                let chunks = futures::stream::unfold(out.body, |mut b| async {
                    b.try_next().await.transpose().map(|r| (r, b))
                });
                let body = collect_capped(chunks, MAX_MANIFEST_BYTES as usize)
                    .await
                    .map_err(|e| format!("{key}: {e}"))?;
                Ok(Some((body, etag)))
            }
            Err(e) if e.as_service_error().is_some_and(|se| se.is_no_such_key()) => Ok(None),
            Err(e) => Err(format!("GET {key}: {}", sdk_error_signal(&e))),
        }
    }

    /// The manifest and its ETag. A missing v2 object is an empty manifest:
    /// a node with a floor judges it `rolled_back`, any other node seeds it.
    async fn read_manifest(&self) -> Result<(Manifest, Option<String>), WitnessError> {
        match self.fetch_capped(MANIFEST_KEY).await? {
            Some((body, etag)) => Ok((parse_manifest(&body)?, etag)),
            None => Ok((Manifest::default(), None)),
        }
    }

    /// Read, change with `edit`, write back with CAS; re-read and edit
    /// again on a lost race. `edit` gets the manifest, its judgement, this
    /// node's floors and the server now; it returns false when nothing
    /// changes.
    async fn update_manifest(
        &self,
        mut edit: impl FnMut(&mut Manifest, &Judged, &Floors, i64) -> Result<bool, WitnessError>,
    ) -> Result<Manifest, WitnessError> {
        let client = self.client()?;
        for _ in 0..CAS_ATTEMPTS {
            let (mut manifest, etag) = self.read_manifest().await?;
            let floors = self.state.lock().floors.clone();
            let judged = Judged::judge(&manifest, &self.keys, &floors);
            if !edit(&mut manifest, &judged, &floors, self.server_now())? {
                return Ok(manifest);
            }
            manifest.version = WIRE_VERSION;
            let profile = self.profile.proven().map_err(str::to_string)?;
            let body = serde_json::to_vec(&manifest).map_err(|e| e.to_string())?;
            match super::cas::conditional_put_etag(
                client,
                &self.bucket,
                MANIFEST_KEY,
                body.into(),
                etag.as_deref(),
                profile.if_match,
            )
            .await
            {
                Ok(Some(_)) => return Ok(manifest),
                Ok(None) => continue, // a peer wrote first: merge again
                Err(detail) => {
                    // The detail is an SDK Debug dump: logs only.
                    tracing::debug!("encryption witness: PUT {MANIFEST_KEY}: {detail}");
                    return Err(WitnessError::Failed(format!(
                        "the conditional PUT of {MANIFEST_KEY} failed"
                    )));
                }
            }
        }
        Err(WitnessError::Failed(format!(
            "{MANIFEST_KEY}: {CAS_ATTEMPTS} conditional writes lost to peers"
        )))
    }

    /// One full sync against `cfg`: seed, then judge and set the gate.
    pub async fn sync(&self, cfg: &Config) -> Result<(), String> {
        let _one = self.running.lock().await;
        self.sync_locked(cfg).await.map_err(|e| e.to_string())
    }

    async fn sync_locked(&self, cfg: &Config) -> Result<(), WitnessError> {
        // The verdict holds from the START of the sync: a slow sync cannot
        // stretch the window in which a stale verdict lets writes through.
        let started = WitnessGate::now_ms();
        // A failed save of the floors is tried again at every sync.
        if self.save_error.lock().is_some() {
            self.save();
        }
        let result = self.sync_inner(cfg).await;
        match &result {
            Ok(()) => self.gate.synced_at(started),
            Err(e) => {
                // The last verdict, judged against the current config; the
                // gate refuses the witnessed storages once it is stale.
                let judged = self.judged();
                let found = mismatches(cfg, &judged);
                self.gate.set(gate_state(cfg, &judged, &found));
                self.publish_status(found, Some(e.to_string()), judged.previous_key_only().len());
            }
        }
        result
    }

    async fn sync_inner(&self, cfg: &Config) -> Result<(), WitnessError> {
        let label = self.node_id.clone();
        // The publishes of a failed apply, while they are still this
        // node's intent: retried before anything else.
        let pending: Vec<(Storage, WriteEncryption)> = std::mem::take(&mut *self.pending.lock())
            .into_iter()
            .filter(|(s, i)| intent_of(cfg, s).as_ref() == Some(i))
            .collect();
        if !pending.is_empty() {
            if let Err(e) = self.write_entries(&pending).await {
                self.pending.lock().extend(pending);
                return Err(e);
            }
            tracing::info!(
                "encryption witness: published {} change(s) that an apply could not",
                pending.len()
            );
        }
        let floors = self.state.lock().floors.clone();
        let first = self.read_manifest().await?.0;
        let read = settle(first, &self.keys, &floors, || async {
            Ok(self.read_manifest().await?.0)
        })
        .await?;
        let before = Judged::judge(&read, &self.keys, &floors);
        // Never over an entry that is there, verified or not.
        let missing: Vec<(Storage, WriteEncryption)> = seeds(cfg)
            .into_iter()
            .filter(|(s, _)| !before.has_entry(s))
            .collect();
        let mut manifest = if missing.is_empty() {
            read
        } else {
            self.update_manifest(|m, j, floors, now| {
                let mut changed = false;
                for (s, i) in &missing {
                    if !j.has_entry(s) {
                        m.put(&self.keys, s, i.clone(), &label, now, floors.get(s))?;
                        changed = true;
                    }
                }
                Ok(changed)
            })
            .await?
        };
        let stale = Judged::judge(&manifest, &self.keys, &floors).previous_key_only();
        if !stale.is_empty() {
            // Best effort: a failure keeps `previous_key_entries` above 0.
            match self.resign(cfg).await {
                Ok((m, n)) => {
                    manifest = m;
                    if n > 0 {
                        tracing::info!(
                            "encryption witness: {n} entries re-signed with DGP_CONFIG_DB_KEY"
                        );
                    }
                }
                Err(e) => tracing::warn!("encryption witness: re-signing failed: {e}"),
            }
        }
        let judged = self.adopt(&manifest);
        self.save();
        let found = mismatches(cfg, &judged);
        // Log a mismatch when it starts, not at every poll.
        let before = self.status.load();
        for m in found.iter().filter(|m| !before.mismatches.contains(m)) {
            tracing::error!("encryption witness: {}", m.refusal());
        }
        self.gate.set(gate_state(cfg, &judged, &found));
        self.publish_status(found, None, judged.previous_key_only().len());
        Ok(())
    }

    /// Add this node's MAC of the primary key to the entries that verify
    /// only with a previous key and that [`resignable`] accepts (their
    /// fields stay). Returns the manifest and the number of entries
    /// re-signed.
    async fn resign(&self, cfg: &Config) -> Result<(Manifest, usize), WitnessError> {
        let mut n = 0;
        let m = self
            .update_manifest(|m, j, _, now| {
                let sign = resign_targets(m, j, cfg, now);
                n = sign.len();
                for s in &sign {
                    m.resign(&self.keys, s);
                }
                Ok(!sign.is_empty())
            })
            .await?;
        Ok((m, n))
    }

    /// After a config apply on this node: publish this node's write
    /// encryption for every storage whose encryption the apply CHANGED,
    /// and the PLAINTEXT intent of every storage that the request confirmed
    /// as a downgrade (`confirmed`, the `X-DGP-Confirm-Encryption-Downgrade`
    /// subjects; also when the config did not change, to finish a downgrade
    /// that the nodes got by restart). Then sync. The gate follows `new` at
    /// once, before any I/O.
    pub async fn publish_changes(
        &self,
        old: &Config,
        new: &Config,
        confirmed: &[String],
    ) -> Result<(), String> {
        self.judge(new);
        let _one = self.running.lock().await;
        let cached = self.judged();
        let publish = changes_to_publish(old, new, &cached, confirmed);
        if self.client.is_none() {
            return Err(UNAVAILABLE.to_string());
        }
        self.last_publish.lock().clear();
        if !publish.is_empty() {
            match self.write_entries(&publish).await {
                Ok(previous) => {
                    *self.last_publish.lock() = previous
                        .into_iter()
                        .zip(publish.iter().map(|(_, i)| i.clone()))
                        .map(|((s, prev), i)| (s, prev, i))
                        .collect();
                }
                Err(e) => {
                    // Kept and retried at each sync (the poller), so the
                    // node does not refuse its own change forever.
                    let mut pending = self.pending.lock();
                    pending.retain(|(s, _)| !publish.iter().any(|(p, _)| p == s));
                    pending.extend(publish.iter().cloned());
                    drop(pending);
                    self.judge(new);
                    return Err(e.to_string());
                }
            }
            for (s, i) in &publish {
                tracing::info!(
                    "encryption witness: published {} for {}/{}",
                    i.describe(),
                    s.0,
                    s.1
                );
            }
        }
        self.sync_locked(new).await.map_err(|e| e.to_string())
    }

    /// Write `entries`; returns each storage's verified entry before the
    /// write (in the order of `entries`).
    async fn write_entries(
        &self,
        entries: &[(Storage, WriteEncryption)],
    ) -> Result<Vec<(Storage, Option<Published>)>, WitnessError> {
        let label = self.node_id.clone();
        let mut previous = Vec::new();
        let m = self
            .update_manifest(|m, j, floors, now| {
                previous = entries
                    .iter()
                    .map(|(s, _)| (s.clone(), j.live(s).cloned()))
                    .collect();
                let mut edited = false;
                for (s, i) in entries {
                    if j.live(s).map(|p| &p.intent) != Some(i) {
                        m.put(&self.keys, s, i.clone(), &label, now, floors.get(s))?;
                        edited = true;
                    }
                }
                Ok(edited)
            })
            .await?;
        self.adopt(&m);
        Ok(previous)
    }

    /// The rollback of the last apply (a failed create, a failed persist):
    /// put back the entries that its publish replaced, where they still
    /// hold what it published. The put-back entry is a NEW entry (its
    /// counter goes up: an older number would be a rollback). Never
    /// publishes this node's intent (that would publish a downgrade
    /// without its confirmation), then syncs.
    pub async fn restore_last_publish(&self, cfg: &Config) -> Result<(), String> {
        self.judge(cfg);
        let _one = self.running.lock().await;
        let undo = std::mem::take(&mut *self.last_publish.lock());
        self.pending
            .lock()
            .retain(|(s, _)| !undo.iter().any(|(u, _, _)| u == s));
        if self.client.is_none() {
            return Err(UNAVAILABLE.to_string());
        }
        let label = self.node_id.clone();
        if !undo.is_empty() {
            let m = self
                .update_manifest(|m, j, floors, now| {
                    let mut edited = false;
                    for (s, prev, published) in &undo {
                        if j.live(s).map(|p| &p.intent) != Some(published) {
                            continue; // changed since: not ours to undo
                        }
                        match prev {
                            Some(p) => {
                                m.put(&self.keys, s, p.intent.clone(), &label, now, floors.get(s))?
                            }
                            None => m.tombstone(&self.keys, s, &label, now, floors.get(s))?,
                        }
                        edited = true;
                    }
                    Ok(edited)
                })
                .await
                .map_err(|e| e.to_string())?;
            self.adopt(&m);
        }
        self.sync_locked(cfg).await.map_err(|e| e.to_string())
    }

    /// The operator's publish (`witness publish`): this node's current
    /// encryption of the storages that `subjects` name becomes the shared
    /// one. Plaintext needs its downgrade confirmation (`confirmed`). Each
    /// published storage writes the audit entry
    /// `bucket_encryption_witness_publish`. Returns the published storages.
    pub async fn publish_subjects(
        &self,
        cfg: &Config,
        subjects: &[String],
        confirmed: &[String],
        headers: &axum::http::HeaderMap,
    ) -> Result<Vec<(Storage, WriteEncryption)>, PublishError> {
        let _one = self.running.lock().await;
        let manifest = self.read_manifest().await?.0;
        let before = Judged::judge(&manifest, &self.keys, &self.state.lock().floors);
        let plan =
            plan_publish(cfg, &before, subjects, confirmed).map_err(PublishError::Refused)?;
        self.write_entries(&plan).await?;
        self.pending
            .lock()
            .retain(|(s, _)| !plan.iter().any(|(p, _)| p == s));
        for (s, i) in &plan {
            let was = match before.standing(s) {
                Standing::Live(p) => p.intent.describe(),
                Standing::Bad(_) => "an entry that did not count".to_string(),
                Standing::Gone | Standing::Absent => "no entry".to_string(),
            };
            crate::audit::audit_log(
                "bucket_encryption_witness_publish",
                "admin",
                &format!("{}/{}: {was} -> {}", s.0, s.1, i.describe()),
                headers,
                &s.1,
                "",
            );
        }
        self.sync_locked(cfg).await?;
        Ok(plan)
    }

    /// Poll every `interval`, judging the live config each time.
    pub fn spawn_poller(
        self: Arc<Self>,
        config: crate::config::SharedConfig,
        interval: std::time::Duration,
    ) {
        if self.client.is_none() {
            return; // nothing to poll: applies keep judging
        }
        crate::background::spawn_supervised("encryption-witness-poller", move || {
            let (this, config) = (self.clone(), config.clone());
            async move {
                let mut tick = tokio::time::interval(interval);
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                tick.tick().await; // the boot ran the first sync
                loop {
                    tick.tick().await;
                    if crate::shutdown::is_shutting_down() {
                        return;
                    }
                    let cfg = config.read().await.clone();
                    if let Err(e) = this.sync(&cfg).await {
                        tracing::warn!(
                            "encryption witness: sync failed ({e}); the last verdict holds for \
                             two polls, then the witnessed buckets refuse writes"
                        );
                    }
                }
            }
        });
    }
}

/// Why an operator publish failed.
#[derive(Debug)]
pub enum PublishError {
    /// Refused before any write (400).
    Refused(PublishRefusal),
    /// The coordination bucket did not answer (503).
    Failed(String),
}

impl From<WitnessError> for PublishError {
    fn from(e: WitnessError) -> Self {
        match e {
            WitnessError::Failed(m) => Self::Failed(m),
            WitnessError::CounterFull(c) => {
                Self::Refused(PublishRefusal::CounterFull(c.to_string()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KA: &str = "1111111111111111111111111111111111111111111111111111111111111111";

    fn cfg_with(local_enc: &str, releases: &str) -> Config {
        Config::from_yaml_str(&format!(
            "storage:\n  backends:\n    - name: local-disk\n      type: filesystem\n      path: /tmp/dgp-witness-a\n{local_enc}  default_backend: local-disk\n  buckets:\n    releases: {releases}\n    downloads: {{ backend: local-disk }}\n"
        ))
        .unwrap()
    }

    fn cfg(releases: &str) -> Config {
        cfg_with("", releases)
    }

    fn with_key() -> Config {
        cfg(&format!(
            "{{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KA}\", key_id: rel-a }} }}"
        ))
    }

    fn rel() -> Storage {
        ("local-disk".into(), "releases".into())
    }

    fn star() -> Storage {
        ("local-disk".into(), WITNESS_BACKEND_DEFAULT.into())
    }

    fn aes(id: &str) -> WriteEncryption {
        WriteEncryption {
            mode: "aes256-gcm-proxy".into(),
            key_id: Some(id.into()),
            kcv: Some("00".into()),
            opaque_etag: false,
        }
    }

    fn none() -> WriteEncryption {
        WriteEncryption {
            mode: "none".into(),
            key_id: None,
            kcv: None,
            opaque_etag: false,
        }
    }

    #[test]
    fn a_node_seeds_what_it_encrypts_and_compares_every_entry() {
        let a = with_key();
        let seeded: Vec<Storage> = seeds(&a).into_iter().map(|(s, _)| s).collect();
        assert_eq!(seeded, vec![rel()], "plaintext storages are never seeded");
        let b = cfg("{ backend: local-disk }");
        assert!(seeds(&b).is_empty());
        let ia = intent_of(&a, &rel()).unwrap();
        let mut m = Judged::trusted(&[(rel(), ia.clone())]);
        assert!(mismatches(&a, &m).is_empty());
        let found = mismatches(&b, &m);
        assert_eq!(found.len(), 1);
        assert_eq!(
            (found[0].local.clone(), found[0].published.clone()),
            (none(), Some(ia.clone()))
        );
        let msg = found[0].refusal();
        assert!(
            msg.contains("bucket 'releases'") && msg.contains("key id 'rel-a'"),
            "{msg}"
        );
        assert!(!msg.contains(KA));
        // A storage on a backend this node does not define is not judged.
        m = Judged::trusted(&[(rel(), ia), (("aws-dr".into(), "x".into()), aes("x"))]);
        assert_eq!(mismatches(&b, &m).len(), 1);
    }

    #[test]
    fn witness_mismatch_on_opaque_etag() {
        let plain_etag = aes("rel-a");
        let opaque = WriteEncryption {
            opaque_etag: true,
            ..plain_etag.clone()
        };
        assert_ne!(plain_etag, opaque);
        assert!(opaque.describe().contains("opaque ETag"));
        assert!(!plain_etag.describe().contains("opaque ETag"));

        let node_plain = with_key();
        let node_opaque = cfg(&format!(
            "{{ backend: local-disk, encryption: {{ mode: aes256-gcm-proxy, key: \"{KA}\", key_id: rel-a, opaque_etag: true }} }}"
        ));
        let m = Judged::trusted(&[(rel(), intent_of(&node_opaque, &rel()).unwrap())]);
        assert!(mismatches(&node_opaque, &m).is_empty());
        let found = mismatches(&node_plain, &m);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].reason, MismatchReason::Differs);
        assert!(
            found[0].refusal().contains("opaque ETag"),
            "{}",
            found[0].refusal()
        );
    }

    #[test]
    fn the_same_key_id_hint_needs_another_key() {
        let published = aes("rel-a");
        let node_opaque = WriteEncryption {
            opaque_etag: true,
            ..published.clone()
        };
        let other_key = WriteEncryption {
            kcv: Some("11".into()),
            ..published.clone()
        };
        let refusal = |local: &WriteEncryption| {
            Mismatch {
                bucket: "rel".into(),
                backend: "local-disk".into(),
                local: local.clone(),
                published: Some(published.clone()),
                set_by: "node-b".into(),
                reason: MismatchReason::Differs,
            }
            .refusal()
        };
        let only_opaque = refusal(&node_opaque);
        assert!(!only_opaque.contains("same key id"), "{only_opaque}");
        assert!(only_opaque.contains("opaque ETag"), "{only_opaque}");
        let other = refusal(&other_key);
        assert!(
            other.contains("the same key id names another key"),
            "{other}"
        );
    }

    #[tokio::test]
    async fn a_body_without_a_length_is_read_up_to_the_cap() {
        use bytes::Bytes;
        let chunks = |n: usize| {
            futures::stream::iter(
                (0..n).map(|_| Ok::<_, std::io::Error>(Bytes::from(vec![0u8; 1024]))),
            )
        };
        let ok = collect_capped(chunks(4), 4096).await.unwrap();
        assert_eq!(ok.len(), 4096);
        let err = collect_capped(chunks(5), 4096).await.unwrap_err();
        assert!(err.contains("larger than 4096"), "{err}");
    }

    /// Review of P3 (probe-verified): a node that boots with `mode: none`
    /// on a bucket that the others encrypt by INHERITANCE was the first
    /// writer of its entry, so the encrypting nodes went mismatch. Now the
    /// inheriting nodes seed it, and plaintext is never seeded.
    #[test]
    fn a_bucket_that_inherits_an_encrypting_backend_is_seeded() {
        let backend_aes = format!(
            "      encryption: {{ mode: aes256-gcm-proxy, key: \"{KA}\", key_id: local-a }}\n"
        );
        let inheriting = cfg_with(&backend_aes, "{ backend: local-disk }");
        let seeded: BTreeSet<Storage> = seeds(&inheriting).into_iter().map(|(s, _)| s).collect();
        assert!(
            seeded.contains(&rel()) && seeded.contains(&star()),
            "{seeded:?}"
        );
        let downgrading = cfg_with(
            &backend_aes,
            "{ backend: local-disk, encryption: { mode: none } }",
        );
        assert!(!seeds(&downgrading).iter().any(|(s, _)| *s == rel()));
        let m = Judged::trusted(&seeds(&inheriting));
        let found = mismatches(&downgrading, &m);
        assert!(found.iter().any(|f| f.bucket == "releases"), "{found:?}");
        // A node with no key for a proxy mode never seeds its refusal.
        let keyless =
            cfg("{ backend: local-disk, encryption: { mode: aes256-gcm-proxy, key_id: rel-a } }");
        assert!(seeds(&keyless).is_empty());
    }

    #[test]
    fn an_apply_publishes_what_it_changed_and_what_it_confirmed() {
        let (a, b) = (cfg("{ backend: local-disk }"), with_key());
        let cands = BTreeSet::from([rel(), ("local-disk".into(), "downloads".into())]);
        assert_eq!(changed_storages(&a, &b, &cands).len(), 1);
        assert_eq!(changed_storages(&b, &a, &cands)[0].1, none());
        assert!(changed_storages(&b, &b, &cands).is_empty());
        let all = BTreeSet::from([rel(), star()]);
        assert_eq!(
            confirmed_storages(&a, &all, &["releases".into()]),
            BTreeSet::from([rel()])
        );
        assert_eq!(
            confirmed_storages(&a, &all, &["backend:local-disk".into()]),
            all
        );
        assert_eq!(
            confirmed_storages(&a, &all, &["route:default".into()]),
            BTreeSet::from([star()])
        );
        assert!(confirmed_storages(&a, &all, &[]).is_empty());
    }

    fn backend_aes() -> String {
        format!("      encryption: {{ mode: aes256-gcm-proxy, key: \"{KA}\", key_id: local-a }}\n")
    }

    /// Second review, finding 1 (probe-verified): a bucket encrypted only
    /// through the backend's `*` entry was downgraded by a node that booted
    /// with `mode: none` for it: `mismatches` compared only storages with an
    /// entry of their own, so both nodes agreed and the node wrote
    /// plaintext. Such a storage is judged against `*`, as the gate does.
    #[test]
    fn a_bucket_block_with_no_entry_is_judged_against_the_backends_star() {
        let m = Judged::trusted(&[(star(), aes("local-a"))]);
        let downgrading = cfg_with(
            &backend_aes(),
            "{ backend: local-disk, encryption: { mode: none } }",
        );
        let found = mismatches(&downgrading, &m);
        assert!(
            found
                .iter()
                .any(|f| f.bucket == "releases" && f.local == none()),
            "{found:?}"
        );
        let gate = WitnessGate::default();
        gate.activate(std::time::Duration::from_secs(60));
        gate.synced();
        gate.set(gate_state(&downgrading, &m, &found));
        assert!(gate.refusal("local-disk", "releases").is_some());
    }

    /// Second review, finding 4 (probe-verified): a lagging node with the
    /// downgrade header and an empty patch republished its OLD key over the
    /// rotation. A confirmation publishes plaintext intents only.
    #[test]
    fn a_confirmation_publishes_plaintext_only() {
        let lagging = with_key(); // rel-a
        let m = Judged::trusted(&[(rel(), aes("rel-c"))]);
        let confirmed = vec!["releases".to_string()];
        assert!(changes_to_publish(&lagging, &lagging, &m, &confirmed).is_empty());
        let plain = cfg("{ backend: local-disk, encryption: { mode: none } }");
        assert_eq!(
            changes_to_publish(&plain, &plain, &m, &confirmed),
            vec![(rel(), none())]
        );
        assert!(changes_to_publish(&plain, &plain, &m, &[]).is_empty());
    }

    /// The operator's `witness publish`: a subject must name a storage of
    /// this node, and plaintext needs its downgrade confirmation.
    #[test]
    fn an_operator_publish_names_storages_and_confirms_plaintext() {
        let m = Judged::default();
        let a = with_key();
        let plan = plan_publish(&a, &m, &["releases".into()], &[]).unwrap();
        assert_eq!(plan, vec![(rel(), intent_of(&a, &rel()).unwrap())]);
        assert!(matches!(
            plan_publish(&a, &m, &["nope".into()], &[]),
            Err(PublishRefusal::Unknown(_))
        ));
        let plain = cfg("{ backend: local-disk, encryption: { mode: none } }");
        assert!(matches!(
            plan_publish(&plain, &m, &["releases".into()], &[]),
            Err(PublishRefusal::Downgrade(_))
        ));
        assert!(plan_publish(&plain, &m, &["releases".into()], &["releases".into()]).is_ok());
        let all = plan_publish(
            &a,
            &m,
            &["backend:local-disk".into()],
            &["backend:local-disk".into()],
        )
        .unwrap();
        assert!(all.iter().any(|(s, _)| *s == star()), "{all:?}");
    }

    /// Finding 6: a verdict ages from the START of its sync.
    #[test]
    fn a_verdict_ages_from_the_start_of_its_sync() {
        let gate = WitnessGate::default();
        let cfg = with_key();
        EncryptionWitness::close_gate(&gate, &cfg, std::time::Duration::from_secs(1));
        gate.synced_at(WitnessGate::now_ms() - 2_500); // a sync that took 2.5 s
        assert!(
            gate.refusal("local-disk", "releases").is_some(),
            "older than 2 polls"
        );
        gate.synced_at(WitnessGate::now_ms() - 500);
        assert!(gate.refusal("local-disk", "releases").is_none());
    }

    #[test]
    fn the_manifest_never_holds_key_material() {
        let k = test_keys(&["k1"], "coord");
        let mut m = Manifest::default();
        for (s, i) in seeds(&with_key()) {
            m.put(&k, &s, i, "node-a", 1, None).unwrap();
        }
        let text = serde_json::to_string(&m).unwrap();
        assert!(!text.contains(KA), "{text}");
        assert!(text.contains("\"key_id\":\"rel-a\""), "{text}");
        assert!(text.contains("\"kcv\":"), "{text}");
        let back: Manifest = serde_json::from_str(&text).unwrap();
        assert_eq!(back, m);
    }

    /// The gate: a mismatch refuses, the backend's `*` covers a bucket with
    /// no entry, a stale verdict refuses witnessed storages only, and the
    /// gate starts closed for them.
    #[test]
    fn the_gate_refuses_mismatches_and_stale_witnessed_storages() {
        let gate = WitnessGate::default();
        assert_eq!(gate.refusal("local-disk", "releases"), None, "inactive");
        let cfg = with_key();
        EncryptionWitness::close_gate(&gate, &cfg, std::time::Duration::from_secs(30));
        assert!(
            gate.refusal("local-disk", "releases").is_some(),
            "closed until a sync"
        );
        assert_eq!(
            gate.refusal("local-disk", "downloads"),
            None,
            "not witnessed"
        );
        gate.synced();
        assert_eq!(gate.refusal("local-disk", "releases"), None);
        let m = Judged::trusted(&[
            (star(), aes("local-a")),
            (rel(), intent_of(&cfg, &rel()).unwrap()),
        ]);
        let found = mismatches(&cfg, &m);
        gate.set(gate_state(&cfg, &m, &found));
        assert!(
            gate.refusal("local-disk", "downloads").is_some(),
            "the backend's *"
        );
        assert!(gate.refusal("local-disk", "anything").is_some());
        assert_eq!(
            gate.refusal("local-disk", "releases"),
            None,
            "its own entry agrees"
        );
    }

    // ── #129: the MAC, the floors, the tombstone ─────────────────────────

    /// Keys of a node: the first is the primary, the others `_PREVIOUS`.
    fn test_keys(db: &[&str], coordination_bucket: &str) -> WitnessKeys {
        let mut k = ConfigDbKeys::primary_only(db[0]);
        for p in &db[1..] {
            k = k.with_fallback(crate::config_db::key::FallbackKind::PreviousKey, p);
        }
        WitnessKeys::new(&k, coordination_bucket)
    }

    const K1: &str = "db-key-one-0123456789abcdef0123456789abcdef";
    const K2: &str = "db-key-two-0123456789abcdef0123456789abcdef";

    /// A manifest of `entries`, each with the counter that the test names.
    fn signed(keys: &WitnessKeys, entries: &[(Storage, WriteEncryption, i64)]) -> Manifest {
        let mut m = Manifest::default();
        for (s, i, at) in entries {
            m.put(keys, s, i.clone(), "node-a", *at, None).unwrap();
        }
        m
    }

    fn verdict_of(
        m: &Manifest,
        keys: &WitnessKeys,
        s: &Storage,
        floor: Option<i64>,
    ) -> EntryVerdict {
        entry_verdict(m.raw(s).unwrap(), s, keys, floor)
    }

    /// The edit of an entry is no entry: each field of the MAC input, flipped
    /// in turn, breaks the MAC (a MAC of the other fields stays).
    #[test]
    fn an_edited_entry_is_unauthenticated() {
        let keys = test_keys(&[K1], "coord");
        let m = signed(&keys, &[(rel(), aes("rel-a"), 100)]);
        assert_eq!(
            verdict_of(&m, &keys, &rel(), None),
            EntryVerdict::Valid { primary: true }
        );
        type Edit = fn(&mut Published);
        let edits: [(&str, Edit); 7] = [
            ("mode", |p| p.intent.mode = "none".into()),
            ("key_id", |p| p.intent.key_id = Some("rel-b".into())),
            ("kcv", |p| p.intent.kcv = Some("ff".into())),
            ("opaque_etag", |p| p.intent.opaque_etag = true),
            ("set_at", |p| p.set_at += 1),
            ("set_by", |p| p.set_by = "node-z".into()),
            ("removed", |p| p.removed = true),
        ];
        let mut unverified = Vec::new();
        for (field, edit) in edits {
            let mut forged = m.clone();
            forged
                .storages
                .get_mut("local-disk")
                .and_then(|b| b.get_mut("releases"))
                .map(edit)
                .unwrap();
            if verdict_of(&forged, &keys, &rel(), None) != EntryVerdict::Unauthenticated {
                unverified.push(field);
            }
        }
        assert!(
            unverified.is_empty(),
            "an edit of these fields still verifies: {unverified:?}"
        );
        // An entry with no MAC, and one with a garbled MAC.
        let mut bare = m.clone();
        bare.storages
            .get_mut("local-disk")
            .unwrap()
            .get_mut("releases")
            .unwrap()
            .macs
            .clear();
        assert_eq!(
            verdict_of(&bare, &keys, &rel(), None),
            EntryVerdict::Unauthenticated
        );
        let mut garbled = m;
        for v in garbled
            .storages
            .get_mut("local-disk")
            .unwrap()
            .get_mut("releases")
            .unwrap()
            .macs
            .values_mut()
        {
            *v = "zz".into();
        }
        assert_eq!(
            verdict_of(&garbled, &keys, &rel(), None),
            EntryVerdict::Unauthenticated
        );
    }

    #[test]
    fn an_entry_moved_to_another_storage_does_not_verify() {
        let keys = test_keys(&[K1], "coord");
        let m = signed(&keys, &[(rel(), aes("rel-a"), 100)]);
        let entry = m.raw(&rel()).unwrap().clone();
        for to in [
            ("local-disk".to_string(), "downloads".to_string()),
            ("other-backend".to_string(), "releases".to_string()),
            star(),
        ] {
            assert_eq!(
                entry_verdict(&entry, &to, &keys, None),
                EntryVerdict::Unauthenticated,
                "{to:?}"
            );
        }
    }

    #[test]
    fn an_entry_from_another_coordination_bucket_does_not_verify() {
        let a = test_keys(&[K1], "coord-a");
        let b = test_keys(&[K1], "coord-b");
        let m = signed(&a, &[(rel(), aes("rel-a"), 100)]);
        assert_eq!(
            verdict_of(&m, &a, &rel(), None),
            EntryVerdict::Valid { primary: true }
        );
        assert_eq!(
            verdict_of(&m, &b, &rel(), None),
            EntryVerdict::Unauthenticated
        );
        // Another DB key does not verify either.
        let other = test_keys(&[K2], "coord-a");
        assert_eq!(
            verdict_of(&m, &other, &rel(), None),
            EntryVerdict::Unauthenticated
        );
    }

    #[test]
    fn an_older_entry_is_rolled_back() {
        let keys = test_keys(&[K1], "coord");
        let m = signed(&keys, &[(rel(), aes("rel-a"), 100)]);
        assert_eq!(
            verdict_of(&m, &keys, &rel(), Some(100)),
            EntryVerdict::Valid { primary: true },
            "the same entry is no rollback"
        );
        assert_eq!(
            verdict_of(&m, &keys, &rel(), Some(101)),
            EntryVerdict::RolledBack
        );
        // The refusal reaches the gate with its reason.
        let mut floors = Floors::default();
        floors.raise(&rel(), 101);
        let judged = Judged::judge(&m, &keys, &floors);
        let found = mismatches(&with_key(), &judged);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].reason, MismatchReason::RolledBack);
    }

    #[test]
    fn a_deleted_entry_with_a_floor_is_rolled_back() {
        let keys = test_keys(&[K1], "coord");
        let mut floors = Floors::default();
        floors.raise(&rel(), 100);
        let judged = Judged::judge(&Manifest::default(), &keys, &floors);
        assert_eq!(
            judged.standing(&rel()),
            Standing::Bad(MismatchReason::RolledBack)
        );
        let found = mismatches(&with_key(), &judged);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].reason, MismatchReason::RolledBack);
        let gate = WitnessGate::default();
        gate.activate(std::time::Duration::from_secs(60));
        gate.synced();
        gate.set(gate_state(&with_key(), &judged, &found));
        assert!(gate.refusal("local-disk", "releases").is_some());
        // Nothing seeds over it.
        assert!(judged.has_entry(&rel()));
    }

    #[test]
    fn a_missing_manifest_with_floors_refuses() {
        let keys = test_keys(&[K1], "coord");
        let mut floors = Floors::default();
        floors.raise(&rel(), 100);
        floors.raise(&star(), 90);
        let judged = Judged::judge(&Manifest::default(), &keys, &floors);
        let found = mismatches(&with_key(), &judged);
        assert!(
            found.iter().any(|m| m.bucket == "releases")
                && found.iter().any(|m| m.bucket == "*")
                && found.iter().all(|m| m.reason == MismatchReason::RolledBack),
            "{found:?}"
        );
        // A node that saw nothing trusts an empty manifest (the residual).
        let fresh = Judged::judge(&Manifest::default(), &keys, &Floors::default());
        assert!(mismatches(&with_key(), &fresh).is_empty());
    }

    #[test]
    fn a_tombstone_is_absent_but_not_a_rollback() {
        let keys = test_keys(&[K1], "coord");
        let mut m = signed(&keys, &[(rel(), aes("rel-a"), 100)]);
        let old = m.clone();
        m.tombstone(&keys, &rel(), "node-a", 50, Some(100)).unwrap();
        let at = m.raw(&rel()).unwrap().set_at;
        assert_eq!(at, 101, "the tombstone counts up");
        let mut floors = Floors::default();
        floors.raise(&rel(), at);
        let judged = Judged::judge(&m, &keys, &floors);
        assert_eq!(judged.standing(&rel()), Standing::Gone);
        assert!(!judged.has_entry(&rel()), "a seed may replace it");
        assert!(mismatches(&with_key(), &judged).is_empty());
        // The deleted entry does not come back.
        let replay = Judged::judge(&old, &keys, &floors);
        assert_eq!(
            replay.standing(&rel()),
            Standing::Bad(MismatchReason::RolledBack)
        );
        // A tombstone that was edited into a live entry does not verify.
        let mut forged = m;
        forged
            .storages
            .get_mut("local-disk")
            .and_then(|b| b.get_mut("releases"))
            .unwrap()
            .removed = false;
        assert_eq!(
            Judged::judge(&forged, &keys, &floors).standing(&rel()),
            Standing::Bad(MismatchReason::Unauthenticated)
        );
    }

    #[test]
    fn previous_key_macs_verify_and_are_resigned() {
        let old_writer = test_keys(&[K1], "coord");
        let node = test_keys(&[K2, K1], "coord");
        let only_new = test_keys(&[K2], "coord");
        let mut m = signed(&old_writer, &[(rel(), aes("rel-a"), 100)]);
        assert_eq!(
            verdict_of(&m, &node, &rel(), None),
            EntryVerdict::Valid { primary: false }
        );
        assert_eq!(
            verdict_of(&m, &only_new, &rel(), None),
            EntryVerdict::Unauthenticated
        );
        let judged = Judged::judge(&m, &node, &Floors::default());
        assert_eq!(judged.previous_key_only(), vec![rel()]);
        m.resign(&node, &rel());
        assert_eq!(
            verdict_of(&m, &node, &rel(), None),
            EntryVerdict::Valid { primary: true }
        );
        assert_eq!(
            verdict_of(&m, &only_new, &rel(), None),
            EntryVerdict::Valid { primary: true }
        );
        // The old MAC stays: a node with the old primary still verifies.
        assert_eq!(
            verdict_of(&m, &old_writer, &rel(), None),
            EntryVerdict::Valid { primary: true }
        );
        assert_eq!(
            m.raw(&rel()).unwrap().set_at,
            100,
            "a re-sign changes no field"
        );
    }

    #[test]
    fn a_re_sign_needs_the_nodes_own_intent_and_a_counter_not_ahead_of_the_clock() {
        let own = aes("rel-a");
        let entry = |intent: WriteEncryption, set_at: i64| Published {
            intent,
            set_by: "node-b".into(),
            set_at,
            removed: false,
            macs: BTreeMap::new(),
        };
        let now = 1_000_000;
        assert!(resignable(&entry(own.clone(), now), Some(&own), now));
        assert!(resignable(
            &entry(own.clone(), now + RESIGN_SKEW_MS),
            Some(&own),
            now
        ));
        // Another intent, an own intent that the node does not have, a counter far ahead.
        let other = WriteEncryption {
            kcv: Some("11".into()),
            ..own.clone()
        };
        assert!(!resignable(&entry(other, now), Some(&own), now));
        assert!(!resignable(&entry(own.clone(), now), None, now));
        assert!(!resignable(
            &entry(own.clone(), now + RESIGN_SKEW_MS + 1),
            Some(&own),
            now
        ));
        assert!(!resignable(
            &entry(own.clone(), MAX_SET_AT),
            Some(&own),
            now
        ));
    }

    #[test]
    fn a_rotation_re_signs_only_what_the_node_would_publish_itself() {
        let old_writer = test_keys(&[K1], "coord");
        let node = test_keys(&[K2, K1], "coord");
        let node_cfg = with_key();
        let mine = intent_of(&node_cfg, &rel()).unwrap();
        let forged = WriteEncryption {
            opaque_etag: !mine.opaque_etag,
            ..mine.clone()
        };
        let now = 1_000_000;
        let targets = |intent: &WriteEncryption, set_at: i64| {
            let m = signed(&old_writer, &[(rel(), intent.clone(), set_at)]);
            let judged = Judged::judge(&m, &node, &Floors::default());
            assert_eq!(judged.previous_key_only(), vec![rel()]);
            resign_targets(&m, &judged, &node_cfg, now)
        };
        assert_eq!(targets(&mine, 100), vec![rel()]);
        assert!(
            targets(&forged, 100).is_empty(),
            "another intent stays unsigned"
        );
        assert!(
            targets(&mine, MAX_SET_AT).is_empty(),
            "a counter far ahead stays unsigned"
        );
    }

    #[test]
    fn a_node_with_the_old_primary_verifies_a_rotated_writer() {
        let rotated = test_keys(&[K2, K1], "coord");
        let old_primary = test_keys(&[K1], "coord");
        let m = signed(&rotated, &[(rel(), aes("rel-a"), 100)]);
        assert_eq!(m.raw(&rel()).unwrap().macs.len(), 2, "a MAC of each key");
        assert_eq!(
            verdict_of(&m, &old_primary, &rel(), None),
            EntryVerdict::Valid { primary: true }
        );
    }

    #[test]
    fn the_v1_object_is_never_read() {
        let src = include_str!("encryption_witness.rs");
        let prod = &src[..src.find("#[cfg(test)]\nmod tests").unwrap()];
        let code: String = prod
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        for word in ["intent.json", "import_v1", "V1_KEY"] {
            assert!(!code.contains(word), "the witness has no v1 import: {word}");
        }
    }

    #[test]
    fn a_bad_star_entry_refuses_the_buckets_it_judges() {
        let keys = test_keys(&[K1], "coord");
        let mut m = signed(&keys, &[(star(), aes("local-a"), 100)]);
        m.storages
            .get_mut("local-disk")
            .unwrap()
            .get_mut("*")
            .unwrap()
            .set_by = "forged".into();
        let judged = Judged::judge(&m, &keys, &Floors::default());
        let cfg = cfg_with(&backend_aes(), "{ backend: local-disk }");
        let found = mismatches(&cfg, &judged);
        assert!(
            found
                .iter()
                .any(|f| f.bucket == "*" && f.reason == MismatchReason::Unauthenticated)
                && found
                    .iter()
                    .any(|f| f.bucket == "releases" && f.reason == MismatchReason::Unauthenticated),
            "{found:?}"
        );
        let gate = WitnessGate::default();
        gate.activate(std::time::Duration::from_secs(60));
        gate.synced();
        gate.set(gate_state(&cfg, &judged, &found));
        for bucket in ["releases", "downloads", "anything"] {
            assert!(gate.refusal("local-disk", bucket).is_some(), "{bucket}");
        }
        // Nothing seeds over the bad entry.
        assert!(judged.has_entry(&star()));
    }

    /// The text of an entry that did not verify is shown and logged nowhere.
    #[test]
    fn an_unauthenticated_entry_shows_none_of_its_text() {
        let keys = test_keys(&[K1], "coord");
        let mut m = signed(&keys, &[(rel(), aes("rel-a"), 100)]);
        {
            let p = m
                .storages
                .get_mut("local-disk")
                .unwrap()
                .get_mut("releases")
                .unwrap();
            p.set_by = "FORGED-NODE\u{1b}[31m".into();
            p.intent.key_id = Some("FORGED-KEY-ID".into());
        }
        let judged = Judged::judge(&m, &keys, &Floors::default());
        let found = mismatches(&with_key(), &judged);
        assert_eq!(found.len(), 1);
        let shown = format!(
            "{}{}",
            found[0].refusal(),
            serde_json::to_string(&found).unwrap()
        );
        assert!(
            !shown.contains("FORGED") && !shown.contains('\u{1b}'),
            "{shown}"
        );
        assert!(found[0].published.is_none() && found[0].set_by.is_empty());
        // A manifest that does not parse is not quoted either.
        let err = parse_manifest(br#"{"version":2,"storages":{"FORGED-NAME":1}}"#).unwrap_err();
        assert!(!err.contains("FORGED"), "{err}");
    }

    /// A far-future counter (a clock that jumped) does not block a publish:
    /// the next counter is the last + 1. A clock that goes back changes
    /// nothing. The largest counter refuses, clearly.
    #[test]
    fn a_far_future_set_at_does_not_block_a_publish() {
        let keys = test_keys(&[K1], "coord");
        let far = MAX_SET_AT / 2;
        let mut m = signed(&keys, &[(rel(), aes("rel-a"), far)]);
        assert_eq!(m.raw(&rel()).unwrap().set_at, far);
        m.put(
            &keys,
            &rel(),
            aes("rel-b"),
            "node-b",
            1_700_000_000_000,
            Some(far),
        )
        .unwrap();
        assert_eq!(
            m.raw(&rel()).unwrap().set_at,
            far + 1,
            "the clock is below it"
        );
        assert_eq!(
            verdict_of(&m, &keys, &rel(), Some(far)),
            EntryVerdict::Valid { primary: true }
        );
        // The floor of this node counts too, when the entry is lower.
        m.put(&keys, &rel(), aes("rel-c"), "node-b", 5, Some(far + 500))
            .unwrap();
        assert_eq!(m.raw(&rel()).unwrap().set_at, far + 501);
    }

    #[test]
    fn a_backward_clock_still_raises_set_at() {
        let keys = test_keys(&[K1], "coord");
        let mut m = signed(&keys, &[(rel(), aes("rel-a"), 2_000)]);
        m.put(&keys, &rel(), aes("rel-b"), "node-b", 1_000, None)
            .unwrap();
        assert_eq!(m.raw(&rel()).unwrap().set_at, 2_001);
        // A clock far ahead is clamped, never wrapped.
        m.put(&keys, &rel(), aes("rel-c"), "node-b", i64::MAX, None)
            .unwrap();
        assert_eq!(m.raw(&rel()).unwrap().set_at, MAX_SET_AT);
        // And an entry that is not 1..=MAX is no entry.
        for bad in [0, -1, MAX_SET_AT + 1, i64::MAX] {
            let mut forged = signed(&keys, &[(rel(), aes("rel-a"), 5)]);
            forged
                .storages
                .get_mut("local-disk")
                .unwrap()
                .get_mut("releases")
                .unwrap()
                .set_at = bad;
            assert_eq!(
                verdict_of(&forged, &keys, &rel(), None),
                EntryVerdict::Unauthenticated,
                "{bad}"
            );
        }
    }

    #[test]
    fn the_counter_at_its_limit_refuses_clearly() {
        let keys = test_keys(&[K1], "coord");
        let mut m = signed(&keys, &[(rel(), aes("rel-a"), MAX_SET_AT)]);
        let err = m
            .put(&keys, &rel(), aes("rel-b"), "node-b", 1, None)
            .unwrap_err();
        assert_eq!(err, CounterFull(rel()));
        let text = err.to_string();
        assert!(
            text.contains("local-disk/releases") && text.contains(MANIFEST_KEY),
            "{text}"
        );
        assert!(m.tombstone(&keys, &rel(), "node-b", 1, None).is_err());
        assert_eq!(m.raw(&rel()).unwrap().set_by, "node-a", "nothing changed");
        // An entry that did not verify does not count: it is replaced.
        let mut forged = signed(&keys, &[(rel(), aes("rel-a"), 7)]);
        forged
            .storages
            .get_mut("local-disk")
            .unwrap()
            .get_mut("releases")
            .unwrap()
            .set_by = "x".into();
        forged
            .storages
            .get_mut("local-disk")
            .unwrap()
            .get_mut("releases")
            .unwrap()
            .set_at = MAX_SET_AT;
        forged
            .put(&keys, &rel(), aes("rel-b"), "node-b", 9, None)
            .unwrap();
        assert_eq!(forged.raw(&rel()).unwrap().set_at, 9);
    }

    /// The saved state is judged at boot with its floors, and belongs to its
    /// coordination bucket.
    #[test]
    fn the_saved_state_keeps_the_floors_for_its_bucket_only() {
        let dir = tempfile::tempdir().unwrap();
        let db = ConfigDbKeys::primary_only(K1);
        let keys = WitnessKeys::new(&db, "coord-a");
        let mut state = NodeState {
            coordination_bucket: "coord-a".into(),
            manifest: Manifest::default(),
            floors: Floors::default(),
        };
        state.floors.raise(&rel(), 100);
        save_state(&dir.path().join(MANIFEST_CACHE_FILE), &state).unwrap();
        let cfg = with_key();
        let boot = |bucket: &str| {
            let gate = Arc::new(WitnessGate::default());
            let w = EncryptionWitness::new(
                None,
                bucket.to_string(),
                "node".into(),
                std::time::Duration::from_secs(30),
                gate,
                &cfg,
                Some(dir.path()),
                &db,
            );
            let judged = w.judged();
            format!("{:?}", judged.standing(&rel()))
        };
        assert_eq!(boot("coord-a"), "Bad(RolledBack)");
        assert_eq!(boot("coord-b"), "Absent", "another bucket: empty state");
        let _ = keys;
    }

    #[test]
    fn a_failed_save_of_the_floors_is_in_the_status_and_retried() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("not-yet");
        let db = ConfigDbKeys::primary_only(K1);
        let cfg = with_key();
        let w = EncryptionWitness::new(
            None,
            "coord".into(),
            "node".into(),
            std::time::Duration::from_secs(30),
            Arc::new(WitnessGate::default()),
            &cfg,
            Some(&missing),
            &db,
        );
        w.save();
        w.judge(&cfg);
        let shown = w.status().state_error.expect("the save failed");
        assert!(shown.contains(MANIFEST_CACHE_FILE), "{shown}");
        assert!(serde_json::to_string(&w.status())
            .unwrap()
            .contains("state_error"));
        std::fs::create_dir(&missing).unwrap();
        w.save();
        w.judge(&cfg);
        assert_eq!(w.status().state_error, None, "the retry worked");
        assert!(missing.join(MANIFEST_CACHE_FILE).exists());
    }

    /// A lagging store answers with the manifest from before a write. One
    /// more read settles it; a real rollback stays.
    #[tokio::test(start_paused = true)]
    async fn a_rollback_is_read_once_more_before_the_verdict() {
        let keys = test_keys(&[K1], "coord");
        let new = signed(&keys, &[(rel(), aes("rel-a"), 200)]);
        let old = signed(&keys, &[(rel(), aes("rel-a"), 100)]);
        let mut floors = Floors::default();
        floors.raise(&rel(), 200);
        let reads = std::sync::atomic::AtomicUsize::new(0);
        let again = |m: Manifest| {
            let reads = &reads;
            move || async move {
                reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(m)
            }
        };
        // The lag: the first read is old, the second is the newer entry.
        let got = settle(old.clone(), &keys, &floors, again(new.clone()))
            .await
            .unwrap();
        assert_eq!(got.raw(&rel()).unwrap().set_at, 200);
        assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 1);
        // A real rollback: the second read is old too, and stays old.
        let got = settle(old.clone(), &keys, &floors, again(old.clone()))
            .await
            .unwrap();
        assert_eq!(got.raw(&rel()).unwrap().set_at, 100);
        // A gone object, twice.
        let got = settle(
            Manifest::default(),
            &keys,
            &floors,
            again(Manifest::default()),
        )
        .await
        .unwrap();
        assert!(got.raw(&rel()).is_none());
        assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 3);
        // No rollback: no second read.
        settle(new.clone(), &keys, &floors, again(old))
            .await
            .unwrap();
        assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    #[test]
    fn floors_never_fall() {
        let s: Storage = ("b".into(), "r".into());
        let mut f = Floors::default();
        f.raise(&s, 100);
        f.raise(&s, 50);
        assert_eq!(f.get(&s), Some(100));
        f.raise(&s, 150);
        assert_eq!(f.get(&s), Some(150));
    }

    #[test]
    fn the_mac_label_is_distinct() {
        let labels: Vec<&[u8]> = vec![
            Subkey::ListToken.label(),
            Subkey::WitnessMac.label(),
            crate::config_db::key::VERSION_KEY_LABEL,
            MAC_LABEL,
            KID_LABEL,
        ];
        for (i, a) in labels.iter().enumerate() {
            for b in &labels[i + 1..] {
                assert_ne!(a, b);
            }
        }
        // The MAC key is a subkey: never the DB key.
        assert_ne!(
            &derive_subkey(K1, Subkey::WitnessMac)[..],
            &K1.as_bytes()[..32]
        );
    }

    mod props {
        use super::*;
        use proptest::prelude::*;

        fn text() -> impl Strategy<Value = String> {
            prop_oneof![
                Just(String::new()),
                "[a-c\\x00-\\x03]{0,3}",
                "[a-z0-9-]{0,12}"
            ]
        }

        fn some() -> impl Strategy<Value = Option<String>> {
            prop::option::of(text())
        }

        type Case = (
            String,
            String,
            String,
            String,
            Option<String>,
            Option<String>,
            bool,
            i64,
            String,
            bool,
        );

        fn case() -> impl Strategy<Value = Case> {
            (
                text(),
                text(),
                text(),
                text(),
                some(),
                some(),
                any::<bool>(),
                any::<i64>(),
                text(),
                any::<bool>(),
            )
        }

        fn input(c: &Case) -> Vec<u8> {
            let (coord, backend, bucket, mode, key_id, kcv, opaque_etag, set_at, set_by, removed) =
                c.clone();
            let p = Published {
                intent: WriteEncryption {
                    mode,
                    key_id,
                    kcv,
                    opaque_etag,
                },
                set_by,
                set_at,
                removed,
                macs: BTreeMap::new(),
            };
            entry_mac_input(&coord, &(backend, bucket), &p)
        }

        proptest! {
            /// Two distinct entries (or storages, or clusters) never give one
            /// MAC input.
            #[test]
            fn mac_input_is_injective(a in case(), b in case()) {
                prop_assume!(a != b);
                prop_assert_ne!(input(&a), input(&b));
            }
        }
    }
}
