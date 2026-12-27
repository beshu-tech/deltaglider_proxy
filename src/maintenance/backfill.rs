// SPDX-License-Identifier: BUSL-1.1

//! Maintenance job kind **`backfill-metadata`**: stamp the canonical DG
//! metadata onto passthrough objects that lack it — foreign or pre-proxy
//! writes the proxy serves via `FileMetadata::fallback()` (empty
//! `dg-file-sha256`).
//!
//! The walk also writes the missing LISTING FACTS of delta objects (an
//! object stored before the facts existed): each page is completed as a
//! client LIST completes it, which HEADs a delta without facts and keeps
//! them (`paged::list_job_keys_healing_facts`). No object is rewritten for
//! that. A delta that names its reference only in the old toolchain's
//! `dg-ref-key` is converted in place (metadata only); a current delta is
//! skipped, and one whose reference is in another folder fails.
//!
//! The bytes are read ONCE, only to compute the content hashes (the one
//! part of the canonical set that cannot be derived without them), then the
//! metadata is written IN PLACE: the S3 backend does a server-side
//! self-copy with `MetadataDirective: REPLACE`, the filesystem backend
//! rewrites the xattr. No object bytes are uploaded.
//!
//! Timestamps: an S3 self-copy resets the storage `LastModified`. By
//! default the job pins `dg-created-at` to the object's pre-job created
//! time, so the LastModified the PROXY serves is unchanged (and
//! replication's NewerWins does not re-copy the object — see
//! docs/plan/rca-replication-recopy-2026-06-30.md). With
//! `refresh_last_modified: true` the job stamps the rewrite time instead,
//! so the object deliberately reads as modified now.
//!
//! ETag stability: a self-copy collapses a multipart ETag (`…-N`) into a
//! simple one. When the object's served ETag looks multipart and no
//! `dg-multipart-etag` override exists yet, the old ETag is preserved in
//! `dg-multipart-etag`, which the read path serves in preference to the
//! raw ETag — clients keep the ETag they know.

use crate::storage::StorageBackend;
use chrono::{DateTime, Utc};
use md5::Md5;
use sha2::{Digest, Sha256};

use crate::types::{FileMetadata, StorageInfo, DELTAGLIDER_TOOL};

/// Job-kind string as stored in `job_runs.kind`.
pub const KIND: &str = "backfill-metadata";

/// Operator-supplied job parameters, stored as JSON in the job row.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct BackfillParams {
    /// `false` (default): pin `dg-created-at` to the object's pre-job
    /// created time — the LastModified the proxy serves does not change.
    /// `true`: stamp the rewrite time — the object reads as modified now.
    #[serde(default)]
    pub refresh_last_modified: bool,
}

/// Parse the job row's params JSON (absent params = defaults).
pub fn parse_params(json: &str) -> Result<BackfillParams, String> {
    serde_json::from_str(json).map_err(|e| format!("invalid backfill params: {e}"))
}

/// Pure: does this object need the backfill?
///
/// Only PASSTHROUGH objects qualify: delta and reference artifacts with
/// intact metadata already carry the canonical set, and ones with stripped
/// metadata are PATHOLOGICAL (the read path warns; a metadata stamp cannot
/// repair them — the delta linkage is gone). `fallback()` leaves
/// `file_sha256` empty, which is exactly the missing-canonical-set signal.
pub fn needs_metadata_backfill(meta: &FileMetadata) -> bool {
    matches!(meta.storage_info, StorageInfo::Passthrough) && meta.file_sha256.is_empty()
}

/// Pure: the metadata to stamp, from the object's current (fallback)
/// metadata plus the freshly computed content hashes.
///
/// `now` is the rewrite time, injected so the whole truth table is
/// unit-testable (the repo convention: no clock reads in decision logic).
pub fn backfilled_metadata(
    old: &FileMetadata,
    sha256: String,
    md5: String,
    size: u64,
    refresh_last_modified: bool,
    now: DateTime<Utc>,
) -> FileMetadata {
    let mut meta = old.clone();
    meta.tool = DELTAGLIDER_TOOL.to_string();
    meta.file_sha256 = sha256;
    meta.file_size = size;
    // Fallback metadata carries the raw ETag in the md5 slot. If it looks
    // multipart (`…-N`) and no override exists yet, preserve it as the
    // served ETag before the real MD5 replaces it — the self-copy would
    // otherwise hand clients a brand-new ETag for unchanged content.
    if meta.multipart_etag.is_none() && meta.md5.contains('-') {
        meta.multipart_etag = Some(meta.md5.clone());
    }
    meta.md5 = md5;
    if refresh_last_modified {
        meta.created_at = now;
    }
    // else: keep old.created_at — resolved from the pre-copy LastModified,
    // so the served time survives the storage-level timestamp reset.
    meta
}

/// Split a user key into the (prefix, filename) pair the deltaspace-scoped
/// storage calls take. Mirrors the classification split in `storage::s3`.
pub fn split_key(key: &str) -> (&str, &str) {
    match key.rsplit_once('/') {
        Some((prefix, filename)) => (prefix, filename),
        None => ("", key),
    }
}

/// Stream an object's content through SHA-256 + MD5 without buffering it,
/// via the engine (so encryption stays transparent and the hash is of the
/// LOGICAL bytes — what a client GET returns).
pub(crate) async fn hash_object_content<S: crate::storage::StorageBackend>(
    engine: &crate::deltaglider::DeltaGliderEngine<S>,
    bucket: &str,
    key: &str,
) -> Result<(String, String, u64), super::worker::Visit> {
    use crate::deltaglider::RetrieveResponse;
    let unread = |e: &dyn std::fmt::Display| {
        super::worker::Visit::Failed(format!("read for hashing failed: {e}"))
    };
    use futures::StreamExt;

    let mut sha = Sha256::new();
    let mut md5 = Md5::new();
    let mut size: u64 = 0;
    match engine
        .retrieve_stream(bucket, key)
        .await
        .map_err(|e| super::worker::Visit::of_engine_error(&e, "read for hashing failed"))?
    {
        RetrieveResponse::Streamed { mut stream, .. } => {
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|e| unread(&e))?;
                sha.update(&chunk);
                md5.update(&chunk);
                size += chunk.len() as u64;
            }
        }
        RetrieveResponse::Buffered { data, .. } => {
            sha.update(&data);
            md5.update(&data);
            size = data.len() as u64;
        }
    }
    Ok((
        hex::encode(sha.finalize()),
        hex::encode(md5.finalize()),
        size,
    ))
}

/// The backfill phase machine: `counting` → `objects`, on the shared
/// driver (page-granular resume, per-object failures recorded and skipped
/// over, cancellation checked per page), then `references`: the
/// deltaspace references whose metadata is broken.
pub(crate) async fn execute_backfill_phases(
    db: &std::sync::Arc<tokio::sync::Mutex<crate::config_db::JobsDb>>,
    state: &std::sync::Arc<crate::api::handlers::AppState>,
    holder: super::worker::Holder<'_>,
    job: &crate::config_db::job_store::JobRun,
) -> Result<(), crate::jobs::Stop> {
    use super::worker::{drain_inflight_writes, run_count_then_walk};

    let params = job
        .params
        .as_deref()
        .map(parse_params)
        .transpose()?
        .unwrap_or_default();

    // A conversion opened after this job was queued: refuse here too (the
    // admin start refuses it up front).
    match super::conversion::marker_exists(&state.engine.load(), &job.bucket).await {
        Ok(false) => {}
        Ok(true) => {
            return Err(crate::jobs::Stop::Failed(
                super::conversion::backfill_refusal(&job.bucket),
            ))
        }
        Err(e) => return Err(crate::jobs::Stop::FailedTransient(e)),
    }

    // ── Drain in-flight writes admitted before the gate armed. ──
    drain_inflight_writes(state, job.id, &job.bucket).await?;

    let mut visitor = Backfill {
        bucket: &job.bucket,
        refresh_last_modified: params.refresh_last_modified,
    };
    let walked = run_count_then_walk(db, state, holder, job, "backfill", &mut visitor).await?;
    heal_references(db, state, holder, job, walked).await
}

/// Phase `references`: re-stamp every deltaspace reference whose type,
/// SHA-256 or size is missing, from its own bytes (#187). A healthy one
/// is skipped with one HEAD; one whose bytes do not match its recorded
/// SHA-256 is a failure and stays as it is.
async fn heal_references(
    db: &std::sync::Arc<tokio::sync::Mutex<crate::config_db::JobsDb>>,
    state: &std::sync::Arc<crate::api::handlers::AppState>,
    holder: super::worker::Holder<'_>,
    job: &crate::config_db::job_store::JobRun,
    walked: super::worker::Walked,
) -> Result<(), crate::jobs::Stop> {
    use super::worker::{persist, record_changed, record_failure};
    use crate::deltaglider::ReferenceHeal;
    use crate::jobs::stop_if_shutting_down;

    let bucket = job.bucket.as_str();
    let mut c = walked.c;
    if job.phase != "references" {
        persist(db, job, "references", &c, None).await;
    }
    let engine = state.engine.load().clone();
    // The objects walk saw them (one listing of the bucket); a resumed job
    // lists them.
    let mut deltaspaces: Vec<String> = match walked.references {
        Some(seen) => seen.into_iter().collect(),
        None => engine
            .storage()
            .list_reference_prefixes(bucket, "")
            .await
            .map_err(|e| format!("list references failed: {e}"))?,
    };
    if let Some(total) = c.total.as_mut() {
        *total += deltaspaces.len() as i64;
    }
    // A busy heal is tried once more after the others; still busy, it is
    // counted deferred (the phase has no cursor: the count lands at the end).
    let mut busy = Vec::new();
    for round in 0..2 {
        let prefixes = if round == 0 {
            std::mem::take(&mut deltaspaces)
        } else {
            std::mem::take(&mut busy)
        };
        for prefix in prefixes {
            stop_if_shutting_down()?;
            holder.check().await?;
            let key = if prefix.is_empty() {
                ".dg/reference.bin".to_string()
            } else {
                format!("{prefix}/.dg/reference.bin")
            };
            let hold =
                super::gate::Admitted::job_hold(&[(bucket, super::gate::WriteKind::FreesSpace)]);
            match engine.heal_reference_metadata(&hold, bucket, &prefix).await {
                Ok(ReferenceHeal::Healed(meta)) => {
                    tracing::info!("heal: re-stamped the metadata of {bucket}/{key}");
                    c.done += 1;
                    c.bytes += meta.file_size as i64;
                }
                Ok(ReferenceHeal::Healthy | ReferenceHeal::Absent) => c.skipped += 1,
                // Written by a client after the job read it: it stays as it is.
                Ok(ReferenceHeal::Changed) => {
                    c.skipped += 1;
                    record_changed(db, job, &key).await?;
                }
                Ok(ReferenceHeal::Mismatch { recorded, actual }) => {
                    let reason = reference_mismatch_reason(&recorded, &actual);
                    record_failure(db, job.id, &key, &reason).await?;
                    c.failed += 1;
                }
                Err(e) if heal_error_is_deferred(&e) => {
                    tracing::warn!("heal: deferred {bucket}/{key} ({e})");
                    busy.push(prefix);
                }
                Err(e) => {
                    let reason = format!("reference heal failed: {e}");
                    record_failure(db, job.id, &key, &reason).await?;
                    c.failed += 1;
                }
            }
            holder.check().await?;
        }
    }
    c.deferred += busy.len() as i64;
    persist(db, job, "references", &c, None).await;
    Ok(())
}

/// Pure: a heal refused by the disk gate or a busy budget (`Overloaded`) is
/// not a failure: the phase tries it again, then counts it deferred.
pub(crate) fn heal_error_is_deferred(e: &crate::deltaglider::EngineError) -> bool {
    matches!(e, crate::deltaglider::EngineError::Overloaded(_))
}

/// Pure: the failure text of a reference whose bytes are not the ones its
/// metadata records.
pub fn reference_mismatch_reason(recorded: &str, actual: &str) -> String {
    format!(
        "the reference bytes do not match its recorded SHA-256 (recorded {recorded}, \
         actual {actual}); not re-stamped, because its deltas may not decode against it"
    )
}

/// The backfill per-object step: hash the content once, stamp the
/// canonical metadata in place.
pub(crate) struct Backfill<'a> {
    bucket: &'a str,
    refresh_last_modified: bool,
}

impl Backfill<'_> {
    /// Read `key` for its rewrite: an object listed as a passthrough (the
    /// only kind that a backfill rewrites) is read once from the storage,
    /// and that read is the [`crate::storage::RewriteBasis`] of its
    /// rewrite. Any other key, or one gone from that form, is read as
    /// [`super::worker::read_listed`] reads it.
    async fn read(
        &self,
        engine: &crate::deltaglider::DynEngine,
        key: &str,
        listed: Option<crate::storage::ObjectVariant>,
    ) -> Result<(FileMetadata, crate::storage::RewriteBasis), super::worker::Visit> {
        use crate::storage::{ObjectVariant, RewriteBasis, StorageError};
        if listed == Some(ObjectVariant::Passthrough) {
            let (prefix, filename) = split_key(key);
            match engine
                .storage()
                .get_passthrough_metadata_for_rewrite(self.bucket, prefix, filename)
                .await
            {
                Ok(read) => {
                    // As an engine HEAD does: the hash read below then
                    // sends no HEAD of its own.
                    engine
                        .metadata_cache()
                        .insert(self.bucket, key, read.0.clone());
                    return Ok(read);
                }
                Err(StorageError::NotFound(_)) => {}
                Err(e) => {
                    return Err(super::worker::Visit::of_storage_error(
                        &e,
                        "could not read object metadata",
                    ))
                }
            }
        }
        let read = super::worker::read_listed(engine, self.bucket, key, None).await?;
        Ok((read.0, RewriteBasis::none()))
    }
}

/// A write that failed: a lost race (the object changed under the job) is a failure that the next
/// run converts; a backend that did not answer leaves the object unsettled.
fn changed_or_unanswered(e: &crate::storage::StorageError, what: &str) -> super::worker::Visit {
    use super::worker::Visit;
    if crate::storage::is_lost_race(e) {
        return Visit::Failed(format!(
            "{what}: the object changed while the job read it; the next run converts it"
        ));
    }
    Visit::of_storage_error(e, what)
}

impl Backfill<'_> {
    /// Convert a delta that names its reference only in `dg-ref-key` (the
    /// caller holds the object's write lock); a current delta is skipped.
    async fn convert_delta(
        &self,
        engine: &crate::deltaglider::DynEngine,
        key: &str,
    ) -> super::worker::Visit {
        use super::worker::Visit;
        let (prefix, filename) = split_key(key);
        match engine
            .storage()
            .convert_legacy_ref_key(self.bucket, prefix, filename)
            .await
        {
            Ok(Some(meta)) => {
                engine.invalidate_metadata_cache(self.bucket, key);
                Visit::Done {
                    bytes: meta.file_size as i64,
                }
            }
            Ok(None) => Visit::Skipped,
            // A delta that a delete or an overwrite removed since the listing.
            Err(crate::storage::StorageError::NotFound(_)) => Visit::Skipped,
            Err(e) => changed_or_unanswered(&e, "dg-ref-key conversion failed"),
        }
    }
}

impl super::worker::ObjectVisitor for Backfill<'_> {
    // The walk's pages also write the missing listing facts of their deltas
    // (an object stored before the facts existed), so one run heals a bucket.
    const HEALS_LISTING_FACTS: bool = true;

    async fn visit(
        &self,
        engine: &std::sync::Arc<crate::deltaglider::DynEngine>,
        key: &str,
        listed: Option<crate::storage::ObjectVariant>,
    ) -> super::worker::Visit {
        use super::worker::Visit;
        let (prefix, filename) = split_key(key);
        // The object's write lock, as every write of an object takes it:
        // the read, the hash and the metadata rewrite are one step for
        // this key on this process.
        let hold =
            super::gate::Admitted::job_hold(&[(self.bucket, super::gate::WriteKind::FreesSpace)]);
        let _lock = engine
            .lock_object_write(&hold, self.bucket, key, crate::types::WriteOrigin::Job)
            .await;
        // A delta listed as one is never a passthrough: convert it, no other read.
        if listed == Some(crate::storage::ObjectVariant::Delta) {
            return self.convert_delta(engine, key).await;
        }
        let (meta, basis) = match self.read(engine, key, listed).await {
            Ok(read) => read,
            Err(visit) => return visit,
        };
        let meta = &meta;
        if meta.is_delta() {
            return self.convert_delta(engine, key).await;
        }
        if !needs_metadata_backfill(meta) {
            return Visit::Skipped;
        }
        // The one bytes-read of the job: hash the logical content.
        let (sha256, md5, size) = match hash_object_content(engine.as_ref(), self.bucket, key).await
        {
            Ok(h) => h,
            Err(e) => return e,
        };
        let new_meta = backfilled_metadata(
            meta,
            sha256,
            md5,
            size,
            self.refresh_last_modified,
            chrono::Utc::now(),
        );
        // The read above is the rewrite's: no second HEAD, and the
        // self-copy is fenced on that read's ETag.
        if let Err(e) = engine
            .stamp_passthrough_metadata(&_lock, (self.bucket, prefix, filename), &new_meta, &basis)
            .await
        {
            return changed_or_unanswered(&e, "metadata write failed");
        }
        // The 10-minute metadata cache would otherwise keep serving the
        // pre-backfill fallback shape on LIST.
        engine.invalidate_metadata_cache(self.bucket, key);
        Visit::Done { bytes: size as i64 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A lost race is the item's own failure for the next run; a throttling backend leaves it open.
    #[test]
    fn a_lost_race_and_a_throttle_are_told_apart() {
        use super::super::worker::Visit;
        use crate::storage::StorageError;
        let race = crate::storage::reference_fence_lost("b", "p");
        let busy = StorageError::Throttled("put_object throttled (status=503): SlowDown".into());
        for what in ["dg-ref-key conversion failed", "metadata write failed"] {
            assert!(
                matches!(changed_or_unanswered(&race, what), Visit::Failed(m) if m.contains("changed while the job read it")),
                "{what}"
            );
            assert!(
                matches!(changed_or_unanswered(&busy, what), Visit::Unanswered(_)),
                "{what}"
            );
        }
    }
    use std::collections::HashMap;

    #[test]
    fn a_heal_refused_at_disk_critical_is_deferred_not_failed() {
        use crate::deltaglider::EngineError;
        assert!(heal_error_is_deferred(&EngineError::Overloaded(
            "at level critical".into()
        )));
        assert!(!heal_error_is_deferred(&EngineError::NotFound("x".into())));
        assert!(!heal_error_is_deferred(&EngineError::SpoolTooSmall(
            "DGP_SPOOL_MAX_BYTES".into()
        )));
    }

    fn fallback_meta(md5: &str) -> FileMetadata {
        FileMetadata::fallback(
            "app.zip".to_string(),
            42,
            md5.to_string(),
            chrono::DateTime::parse_from_rfc3339("2026-01-02T03:04:05Z")
                .unwrap()
                .with_timezone(&Utc),
            Some("application/zip".to_string()),
            StorageInfo::Passthrough,
        )
    }

    #[test]
    fn needs_backfill_only_for_passthrough_with_empty_sha() {
        // The fallback shape: passthrough, empty sha → backfill.
        assert!(needs_metadata_backfill(&fallback_meta("abc")));
        // Canonical metadata present → skip.
        let mut full = fallback_meta("abc");
        full.file_sha256 = "deadbeef".to_string();
        assert!(!needs_metadata_backfill(&full));
        // Delta artifacts never qualify, even with an empty sha — a
        // metadata stamp cannot repair a stripped delta.
        let mut delta = fallback_meta("abc");
        delta.storage_info = StorageInfo::delta_stub(7);
        assert!(!needs_metadata_backfill(&delta));
    }

    #[test]
    fn backfill_preserves_created_at_by_default_and_refreshes_on_request() {
        let old = fallback_meta("abc");
        let now = Utc::now();
        let kept = backfilled_metadata(&old, "s".into(), "m".into(), 42, false, now);
        assert_eq!(kept.created_at, old.created_at, "served time must not move");
        let moved = backfilled_metadata(&old, "s".into(), "m".into(), 42, true, now);
        assert_eq!(moved.created_at, now, "refresh must stamp the rewrite time");
    }

    #[test]
    fn backfill_preserves_a_multipart_etag_before_replacing_md5() {
        // Fallback md5 slot holds the raw ETag; a multipart one ("…-N")
        // would be collapsed by the self-copy — it must survive as the
        // served-ETag override.
        let old = fallback_meta("d41d8cd98f00b204e9800998ecf8427e-3");
        let new = backfilled_metadata(&old, "s".into(), "realmd5".into(), 42, false, Utc::now());
        assert_eq!(
            new.multipart_etag.as_deref(),
            Some("d41d8cd98f00b204e9800998ecf8427e-3")
        );
        assert_eq!(new.md5, "realmd5");
        // A simple ETag needs no override.
        let simple = backfilled_metadata(
            &fallback_meta("d41d8cd98f00b204e9800998ecf8427e"),
            "s".into(),
            "realmd5".into(),
            42,
            false,
            Utc::now(),
        );
        assert_eq!(simple.multipart_etag, None);
        // An existing override is never clobbered.
        let mut pre = fallback_meta("x-2");
        pre.multipart_etag = Some("keep-1".into());
        let kept = backfilled_metadata(&pre, "s".into(), "m".into(), 42, false, Utc::now());
        assert_eq!(kept.multipart_etag.as_deref(), Some("keep-1"));
    }

    #[test]
    fn backfill_keeps_foreign_user_metadata() {
        let mut old = fallback_meta("abc");
        old.user_metadata = HashMap::from([("x-custom".to_string(), "v".to_string())]);
        let new = backfilled_metadata(&old, "s".into(), "m".into(), 1, false, Utc::now());
        assert_eq!(
            new.user_metadata.get("x-custom").map(String::as_str),
            Some("v")
        );
    }

    #[test]
    fn split_key_handles_root_and_nested() {
        assert_eq!(split_key("app.zip"), ("", "app.zip"));
        assert_eq!(split_key("a/b/app.zip"), ("a/b", "app.zip"));
    }

    #[test]
    fn params_default_preserves_timestamps() {
        assert!(!parse_params("{}").unwrap().refresh_last_modified);
        assert!(
            parse_params("{\"refresh_last_modified\":true}")
                .unwrap()
                .refresh_last_modified
        );
        assert!(parse_params("not json").is_err());
    }
}
