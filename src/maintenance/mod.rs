// SPDX-License-Identifier: BUSL-1.1

//! One-off bucket maintenance jobs.
//!
//! Three kinds:
//!
//! - **`reencrypt`** — rewrite every object in a bucket through the engine
//!   so its at-rest encryption state matches the backend's CURRENT config.
//!   One uniform, canned procedure covers all three transitions: enable
//!   (encrypt plaintext objects), rotate (re-encrypt under the new key),
//!   disable (decrypt back to plaintext). Objects already in the desired
//!   state are skipped, which makes the job idempotent and resumable.
//! - **`migrate`** (see [`migrate`]) — move a bucket to another backend.
//! - **`backfill-metadata`** (see [`backfill`]) — stamp the canonical DG
//!   metadata onto passthrough objects that lack it, in place (S3
//!   self-copy / xattr write), reading bytes only to compute the hashes.
//!
//! Architecture (mirrors `src/replication/` / `src/lifecycle/`):
//!
//! - `config_db::job_store` — durable job rows in the JobsDb (`job_runs`
//!   without a rule): phase + cursor, progress counters, lease, boot-time
//!   reconcile (running → queued, cursor preserved).
//! - [`gate`] — the per-bucket WRITE gate. While a bucket has an active
//!   job, S3 write requests (PUT/POST/DELETE) get `503 SlowDown`; reads
//!   stay up (the read path handles mixed encrypted/plaintext state
//!   transparently). Write-blocking is a CORRECTNESS requirement, not
//!   UX: a client PUT racing the job's retrieve→store would be silently
//!   overwritten with stale bytes.
//! - [`worker`] — the single sequential background runner.
//!
//! This module hosts the PURE decision logic so the truth tables are
//! unit-tested without I/O (`needs_rewrite`, `resolve_desired`,
//! `progress_percent`).
//!
//! ## Multi-instance caveat
//!
//! The JobsDb is per-instance and the write gate is in-process memory.
//! In a multi-instance deployment, other instances do not gate the
//! bucket — the same single-runner posture replication and lifecycle
//! already have. The leader lease prevents double-running on one
//! instance's DB, nothing more.

/// The name of a one-off job's walk in the process-wide try and landing tables. The DB handle is part
/// of it: two DBs (a restored file, the in-memory DBs of tests) can hold the same id in the same second.
pub(crate) fn walk_scope(job: &crate::config_db::job_store::JobRun) -> String {
    scope_of(job.db_uid, job.id, job.created_at)
}

fn scope_of(db_uid: u64, id: i64, created_at: i64) -> String {
    format!("{db_uid}:{id}:{created_at}")
}

/// A one-off job ended: drop what this process remembers of its walks (item tries, landed
/// copies). The job store calls it at every move to an ended status, so no end path leaks.
pub(crate) fn forget_ended_job(db_uid: u64, id: i64, created_at: i64) {
    let scope = scope_of(db_uid, id, created_at);
    crate::jobs::forget_tries(&format!("purge:{scope}"));
    crate::jobs::forget_tries(&scope);
    bulk_copy::Landed::forget(&scope);
}

pub mod backfill;
pub mod bulk_copy;
pub mod conversion;
pub mod delete;
pub mod gate;
pub mod live;
pub mod migrate;
pub(crate) mod paged;
pub mod principal;
pub mod probes;
pub mod worker;

#[cfg(test)]
mod verdict_tests;

/// Wake the maintenance worker after a job row changes. Every lane waits
/// on the same `Notify`: `notify_waiters` wakes each lane that waits now,
/// and `notify_one` keeps a permit for a lane that is between its drain and
/// its wait. A bare `notify_one` woke one lane only, often the wrong one.
pub fn wake_workers(notify: &tokio::sync::Notify) {
    notify.notify_waiters();
    notify.notify_one();
}

use std::collections::HashMap;

use crate::config::{BackendEncryptionConfig, BucketPlace, Config};
use crate::config_db::job_store::{JobRun, RunStatus};
use crate::storage::encrypting::{
    ENCRYPTION_KEY_ID_KEY, ENCRYPTION_MARKER_KEY, PRESENTED_MARKER_VALUE, PREVIOUS_LOCATION_VALUE,
    SEAL_LOCATION_KEY,
};

/// The at-rest state every object in a bucket SHOULD be in, derived from
/// the bucket's backend encryption config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesiredEncryption {
    /// Backend mode `none` — objects should be plaintext, no markers.
    Plain,
    /// Backend mode `aes256-gcm-proxy` — objects should carry the
    /// encryption marker stamped with exactly this key id.
    Proxy { key_id: String },
}

/// Does `bucket` write plaintext (its read rule then serves every unsealed
/// object, `seal::PlaintextRule::Serves`)? Yes when it does not encrypt
/// with a proxy key. The conversion job adopts
/// silently only there; in a bucket that encrypts it reports every
/// unsealed object that a client could not read.
pub fn bucket_writes_plaintext(config: &Config, place: &BucketPlace) -> bool {
    match config.encryption_of(place) {
        None => false,
        Some(resolved) => match &resolved.config {
            BackendEncryptionConfig::Aes256GcmProxy { .. } => {
                resolved.site_keys().primary.is_none()
            }
            _ => true,
        },
    }
}

/// Resolve the bucket's desired at-rest state from the config.
///
/// Reads the encryption of the backend that holds the bucket
/// (`Config::encryption_of`), so the derived key ids match what its
/// wrapper stamps.
///
/// Returns `Err(reason)` for configurations the v1 job cannot verify or
/// normalize: SSE modes (encryption happens AWS-side, no per-object
/// proxy marker to check) and proxy mode without a key (writes would be
/// plaintext — a misconfiguration to fix before running a job).
pub fn resolve_desired(config: &Config, place: &BucketPlace) -> Result<DesiredEncryption, String> {
    let resolved = config.encryption_of(place).ok_or_else(|| {
        format!(
            "bucket '{}' is on backend '{}', which the config does not define",
            place.bucket(),
            place.backend()
        )
    })?;
    let enc = resolved.config.clone();
    // Who owns the encryption, for the messages: a bucket override (issue
    // #116; its key id is always explicit) or the backend.
    let owner = match &resolved.owner {
        Some(b) => format!("bucket '{b}'"),
        None => format!("backend '{}'", resolved.backend),
    };

    match enc {
        BackendEncryptionConfig::None { .. } => Ok(DesiredEncryption::Plain),
        BackendEncryptionConfig::Aes256GcmProxy { .. } => {
            // THE key resolution (config::resolve_site_keys): the id the
            // wrapper stamps.
            match resolved.site_keys().primary {
                None => Err(format!(
                    "{owner} is in aes256-gcm-proxy mode but has no key configured — \
                     writes are refused; fix the key before re-encrypting"
                )),
                Some(Err(e)) => Err(e),
                Some(Ok(k)) => Ok(DesiredEncryption::Proxy { key_id: k.key_id }),
            }
        }
        BackendEncryptionConfig::SseKms { .. } | BackendEncryptionConfig::SseS3 { .. } => {
            Err(format!(
                "{owner} uses {} — AWS-side encryption leaves no per-object \
                 proxy marker, so the re-encrypt job cannot verify object state (unsupported in v1)",
                enc.mode_tag()
            ))
        }
    }
}

/// Does this object's at-rest state differ from the desired one?
///
/// Truth table (marker = `dg-encrypted: v2`, as the wrapper presents an
/// encrypted object; one key has one id on a backend, so the id names the key):
///
/// | marker | desired       | rewrite? |
/// |--------|---------------|----------|
/// | absent | Plain         | no       |
/// | absent | Proxy         | yes      |
/// | present| Plain         | yes (decrypt) |
/// | present| Proxy(k)      | iff stamped key-id ≠ k (or absent), or the seal opened at a previous location |
pub fn needs_rewrite(user_metadata: &HashMap<String, String>, desired: &DesiredEncryption) -> bool {
    match desired {
        DesiredEncryption::Plain => matches!(
            user_metadata.get(ENCRYPTION_MARKER_KEY).map(String::as_str),
            Some(PRESENTED_MARKER_VALUE)
        ),
        DesiredEncryption::Proxy { key_id } => {
            !stamped_with_key_id(user_metadata, key_id)
                || opened_at_previous_location(user_metadata)
        }
    }
}

/// Did the seal of this object open at a `previous_locations` bucket? Then
/// a rewrite seals it for the current location.
pub fn opened_at_previous_location(user_metadata: &HashMap<String, String>) -> bool {
    user_metadata.get(SEAL_LOCATION_KEY).map(String::as_str) == Some(PREVIOUS_LOCATION_VALUE)
}

/// Is this object encrypted under the key `key_id`? Its presented
/// `dg-encryption-key-id` is the id of the key that the seal's fingerprint
/// names, so the object counts when that id equals `key_id`. A plaintext
/// object never counts. This answers "does anything still need the legacy
/// key".
pub fn stamped_with_key_id(user_metadata: &HashMap<String, String>, key_id: &str) -> bool {
    let encrypted = matches!(
        user_metadata.get(ENCRYPTION_MARKER_KEY).map(String::as_str),
        Some(PRESENTED_MARKER_VALUE)
    );
    encrypted && user_metadata.get(ENCRYPTION_KEY_ID_KEY).map(String::as_str) == Some(key_id)
}

// `strip_encryption_markers` lives in `storage::encrypting` (where the marker
// consts do): the single home shared by the re-encrypt rewrite
// (`deltaglider::engine::rewrite`) AND the delta-passthrough ship in
// `transfer`.
#[cfg(test)]
use crate::storage::encrypting::strip_encryption_markers;

/// Pure: the terminal status of a job that ran to its end: `failed` when
/// objects failed and none went through, else `completed` (its failed and
/// deferred counters tell a run with errors or with items left for a later
/// run). Returns the status and a summary note.
pub fn settle_status(c: &crate::config_db::job_store::RunCounters) -> (RunStatus, Option<String>) {
    let (done, skipped, failed, deferred) = (c.processed, c.skipped, c.failed, c.deferred);
    let mut notes = Vec::new();
    if deferred > 0 {
        notes.push(format!(
            "done with {deferred} deferred: the spool or memory budget was busy for \
             {deferred} object(s); run the job again to do them"
        ));
    }
    let summary = (!notes.is_empty()).then(|| notes.join("; "));
    if failed > 0 && done <= 0 && skipped <= 0 && deferred <= 0 {
        (RunStatus::Failed, summary)
    } else {
        (RunStatus::Completed, summary)
    }
}

/// Display percent for a job ROW: 100 once completed, otherwise
/// [`progress_percent`]. The one home for the rule both admin views
/// (jobs.rs + the session-light bucket status) share.
pub fn display_percent(job: &JobRun) -> Option<u8> {
    match job.status {
        RunStatus::Completed => Some(100),
        _ if job.kind == "migrate" => migrate_percent(
            &job.phase,
            live::total_of(job),
            job.counters.processed + job.counters.skipped,
            live::verified(job),
        ),
        _ => progress_percent(
            &job.phase,
            live::total_of(job),
            job.counters.processed,
            job.counters.skipped,
        ),
    }
}

/// Percent of a migrate: the copy is the first half (0-49), the verify the
/// second (50-98), the flip and cleanup 99. `total` is the source's object
/// count (counted next to the copy, exact after it), `copied` the objects
/// copied or skipped, `verified` the objects that this run of the verify
/// phase checked (`None`: not running here). `None` while the total is
/// unknown (stage, and the copy until the count ends).
pub fn migrate_percent(
    phase: &str,
    total: Option<i64>,
    copied: i64,
    verified: Option<i64>,
) -> Option<u8> {
    let share = |n: i64, t: i64, width: i64| (n.clamp(0, t) * width / t) as u8;
    match phase {
        "copy" => {
            let t = total?;
            Some(if t <= 0 { 49 } else { share(copied, t, 49) })
        }
        "verify" => {
            let t = total?;
            Some(if t <= 0 {
                98
            } else {
                50 + share(verified.unwrap_or(0), t, 48)
            })
        }
        "flip" | "cleanup" => Some(99),
        _ => None,
    }
}

/// Overall progress percent for the UI, or `None` while it cannot be
/// estimated (counting phase). Capped at 99 until the caller marks the
/// job completed — the references phase rides in the final percent.
pub fn progress_percent(
    phase: &str,
    objects_total: Option<i64>,
    objects_done: i64,
    objects_skipped: i64,
) -> Option<u8> {
    match phase {
        "counting" => None,
        // Migrate phases: see `migrate_percent`.
        "stage" | "copy" | "verify" => None,
        "references" | "purge-versions" | "flip" | "cleanup" => Some(99),
        _ => {
            let total = objects_total?;
            if total <= 0 {
                return Some(99);
            }
            let processed = (objects_done + objects_skipped).clamp(0, total);
            Some(((processed * 99) / total).clamp(0, 99) as u8)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    /// Every lane of the worker waits on one `Notify`; a bare `notify_one`
    /// wakes one lane only. Every wake goes through `wake_workers`.
    #[test]
    fn every_worker_wake_goes_through_wake_workers() {
        let mut offenders = Vec::new();
        let mut dirs = vec![std::path::PathBuf::from("src")];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path.extension().is_some_and(|e| e == "rs")
                    && path != std::path::Path::new("src/maintenance/mod.rs")
                {
                    let text = std::fs::read_to_string(&path).unwrap();
                    if text.contains("maintenance_notify.notify_") {
                        offenders.push(path.display().to_string());
                    }
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "wake the workers with wake_workers: {offenders:?}"
        );
    }

    #[test]
    fn needs_rewrite_truth_table() {
        let plain = DesiredEncryption::Plain;
        let proxy = DesiredEncryption::Proxy {
            key_id: "kid-1".into(),
        };

        // absent marker
        assert!(
            !needs_rewrite(&meta(&[]), &plain),
            "plaintext + Plain = no-op"
        );
        assert!(
            needs_rewrite(&meta(&[]), &proxy),
            "plaintext + Proxy = encrypt"
        );

        // an encrypted object, as the wrapper presents it
        let enc = meta(&[("dg-encrypted", "v2"), ("dg-encryption-key-id", "kid-1")]);
        assert!(needs_rewrite(&enc, &plain), "encrypted + Plain = decrypt");
        assert!(!needs_rewrite(&enc, &proxy), "matching key id = no-op");

        // key rotation: another key
        let old_key = meta(&[("dg-encrypted", "v2"), ("dg-encryption-key-id", "kid-0")]);
        assert!(
            needs_rewrite(&old_key, &proxy),
            "key-id mismatch = re-encrypt"
        );

        // the stored marker of the previous format is never presented: if
        // it shows, it is not the presented v2 marker
        let stored = meta(&[("dg-encrypted", "aes-256-gcm-chunked-v1")]);
        assert!(needs_rewrite(&stored, &proxy));

        // unknown marker value is NOT treated as encrypted
        let bogus = meta(&[("dg-encrypted", "something-else")]);
        assert!(!needs_rewrite(&bogus, &plain));
        assert!(needs_rewrite(&bogus, &proxy));
    }

    #[test]
    fn a_previous_location_marker_needs_a_rewrite_for_proxy_only() {
        let proxy = DesiredEncryption::Proxy {
            key_id: "kid-1".into(),
        };
        let at_old = meta(&[
            ("dg-encrypted", "v2"),
            ("dg-encryption-key-id", "kid-1"),
            ("dg-seal-location", "previous"),
        ]);
        assert!(needs_rewrite(&at_old, &proxy), "same key, old location");
        assert!(opened_at_previous_location(&at_old));
        let at_home = meta(&[("dg-encrypted", "v2"), ("dg-encryption-key-id", "kid-1")]);
        assert!(!needs_rewrite(&at_home, &proxy));
        let other = meta(&[("dg-seal-location", "elsewhere")]);
        assert!(!opened_at_previous_location(&other));
    }

    #[test]
    fn stamped_with_key_id_truth_table() {
        let old = meta(&[("dg-encrypted", "v2"), ("dg-encryption-key-id", "kid-old")]);
        assert!(stamped_with_key_id(&old, "kid-old"));
        assert!(!stamped_with_key_id(&old, "kid-new"));
        // A key id without the marker is not an encrypted body.
        assert!(!stamped_with_key_id(
            &meta(&[("dg-encryption-key-id", "kid-old")]),
            "kid-old"
        ));
        assert!(!stamped_with_key_id(
            &meta(&[("dg-encrypted", "aes-256-gcm-chunked-v1")]),
            "kid-old"
        ));
        assert!(!stamped_with_key_id(&meta(&[]), "kid-old"));
    }

    #[test]
    fn strip_removes_both_markers_only() {
        let mut m = meta(&[
            ("dg-encrypted", "v2"),
            ("dg-encryption-key-id", "kid"),
            ("dg-sealed", "2.x"),
            ("custom", "keep-me"),
        ]);
        strip_encryption_markers(&mut m);
        assert!(!m.contains_key("dg-encrypted"));
        assert!(!m.contains_key("dg-encryption-key-id"));
        assert!(!m.contains_key("dg-sealed"));
        assert_eq!(m.get("custom").map(String::as_str), Some("keep-me"));
    }

    #[test]
    fn settle_status_fails_only_a_job_where_nothing_went_through() {
        let c = |processed, skipped, failed, deferred| crate::config_db::job_store::RunCounters {
            processed,
            skipped,
            failed,
            deferred,
            ..Default::default()
        };
        assert_eq!(settle_status(&c(10, 5, 0, 0)), (RunStatus::Completed, None));
        assert_eq!(settle_status(&c(0, 0, 0, 0)), (RunStatus::Completed, None));
        let (s, e) = settle_status(&c(10, 0, 2, 0));
        assert_eq!(s, RunStatus::Completed);
        assert_eq!(
            e, None,
            "the counts and the failures list name the failures"
        );
        let (s, e) = settle_status(&c(0, 3, 1, 0));
        assert_eq!(s, RunStatus::Completed);
        assert_eq!(e, None, "a note would repeat the counts line");
        assert_eq!(
            settle_status(&c(0, 0, 4, 0)).0,
            RunStatus::Failed,
            "all objects failed"
        );
        let (s, e) = settle_status(&c(7, 0, 0, 3));
        assert_eq!(s, RunStatus::Completed);
        assert!(
            e.unwrap().starts_with("done with 3 deferred"),
            "deferred is named"
        );
        let (s, e) = settle_status(&c(0, 0, 1, 2));
        assert_eq!(s, RunStatus::Completed, "a deferred item is no failure");
        let note = e.unwrap();
        assert!(note.starts_with("done with 2 deferred"), "{note}");
        assert!(!note.contains("failed"), "{note}");
    }

    #[test]
    fn progress_percent_phases() {
        assert_eq!(progress_percent("counting", None, 0, 0), None);
        assert_eq!(progress_percent("objects", None, 5, 0), None);
        assert_eq!(progress_percent("objects", Some(0), 0, 0), Some(99));
        assert_eq!(progress_percent("objects", Some(100), 0, 0), Some(0));
        assert_eq!(progress_percent("objects", Some(100), 40, 10), Some(49));
        assert_eq!(
            progress_percent("objects", Some(100), 100, 0),
            Some(99),
            "capped at 99"
        );
        assert_eq!(progress_percent("references", Some(100), 100, 0), Some(99));
    }

    /// Maint M1: a migrate row stayed indeterminate for the whole job.
    #[test]
    fn migrate_percent_is_determinate_once_the_total_is_known() {
        assert_eq!(migrate_percent("stage", None, 0, None), None);
        assert_eq!(
            migrate_percent("copy", None, 500, None),
            None,
            "count running"
        );
        assert_eq!(migrate_percent("copy", Some(1000), 0, None), Some(0));
        assert_eq!(migrate_percent("copy", Some(1000), 500, None), Some(24));
        assert_eq!(migrate_percent("copy", Some(1000), 1000, None), Some(49));
        assert_eq!(
            migrate_percent("copy", Some(10), 50, None),
            Some(49),
            "capped"
        );
        assert_eq!(migrate_percent("verify", Some(1000), 1000, None), Some(50));
        assert_eq!(
            migrate_percent("verify", Some(1000), 1000, Some(500)),
            Some(74)
        );
        assert_eq!(
            migrate_percent("verify", Some(1000), 1000, Some(1000)),
            Some(98)
        );
        assert_eq!(migrate_percent("verify", Some(0), 0, None), Some(98));
        assert_eq!(migrate_percent("flip", Some(1), 1, None), Some(99));
        assert_eq!(migrate_percent("cleanup", None, 0, None), Some(99));
    }

    #[test]
    fn resolve_desired_modes() {
        let mut cfg = Config::default();
        // Singleton plaintext.
        assert_eq!(
            resolve_desired(&cfg, &crate::config::BucketPlace::fixed(&cfg, "b").unwrap()).unwrap(),
            DesiredEncryption::Plain
        );

        // Singleton proxy with explicit key_id.
        *cfg.default_encryption_mut() = BackendEncryptionConfig::Aes256GcmProxy {
            previous_locations: Vec::new(),
            opaque_etag: false,
            key: Some("00".repeat(32)),
            key_id: Some("explicit-id".into()),
            legacy_key: None,
            legacy_key_id: None,
        };
        assert_eq!(
            resolve_desired(&cfg, &crate::config::BucketPlace::fixed(&cfg, "b").unwrap()).unwrap(),
            DesiredEncryption::Proxy {
                key_id: "explicit-id".into()
            }
        );

        // A derived key id is `fp-` and the key's fingerprint.
        *cfg.default_encryption_mut() = BackendEncryptionConfig::Aes256GcmProxy {
            previous_locations: Vec::new(),
            opaque_etag: false,
            key: Some("00".repeat(32)),
            key_id: None,
            legacy_key: None,
            legacy_key_id: None,
        };
        let derived =
            match resolve_desired(&cfg, &crate::config::BucketPlace::fixed(&cfg, "b").unwrap())
                .unwrap()
            {
                DesiredEncryption::Proxy { key_id } => key_id,
                other => panic!("expected proxy, got {other:?}"),
            };
        assert!(
            derived.starts_with("fp-") && derived.len() == 19,
            "{derived}"
        );

        // Proxy without key = reject.
        *cfg.default_encryption_mut() = BackendEncryptionConfig::Aes256GcmProxy {
            previous_locations: Vec::new(),
            opaque_etag: false,
            key: None,
            key_id: None,
            legacy_key: None,
            legacy_key_id: None,
        };
        assert!(
            resolve_desired(&cfg, &crate::config::BucketPlace::fixed(&cfg, "b").unwrap())
                .unwrap_err()
                .contains("no key")
        );

        // SSE = unsupported.
        *cfg.default_encryption_mut() = BackendEncryptionConfig::SseS3 {
            legacy_key: None,
            legacy_key_id: None,
        };
        assert!(
            resolve_desired(&cfg, &crate::config::BucketPlace::fixed(&cfg, "b").unwrap())
                .unwrap_err()
                .contains("sse-s3")
        );
    }
}
