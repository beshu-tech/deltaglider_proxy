// SPDX-License-Identifier: BUSL-1.1

//! The re-encrypt job's in-place rewrites: one stored object (a passthrough
//! object, a delta, or reference.bin) read and stored again through the
//! storage stack, so the encrypting wrapper seals it with the bucket's
//! write key (or writes it as plaintext where the bucket writes plaintext).
//! The plaintext bytes and the metadata do not change.
//!
//! Every rewrite is CONDITIONAL on the version that the job read
//! ([`StorageBackend::put_if_unchanged`]): a client write that lands
//! between the job's read and its write, on any instance, is never
//! overwritten. The rewrite then ends as [`Rewritten::Changed`], and the
//! object stays as the client wrote it. That is safe because a client write
//! through a proxy that encrypts the bucket is sealed already.
//!
//! The rewrite stores the same stored form that it read (never a delta for
//! a passthrough object or the reverse): one conditional write per object,
//! and no delete of another form, which no condition could cover.

use super::conditional::ObjectWriteGuard;
use super::*;
use crate::config::test_seams::RewriteStall;
use crate::deltaglider::held::{HeldBlob, Holds, ReadError};
use crate::deltaglider::ingest::BodyHashes;
use crate::storage::{ObjectVariant, PutBody, RewriteTarget, StoredObject, StoredWrite, WriteIf};

/// What a rewrite does on a backend without conditional writes (S3 501).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unconditional {
    /// Write without the condition. Only for a job whose bucket write gate
    /// is armed: no client write of this node lands meanwhile.
    Allowed,
    /// Fail the rewrite: the job runs without the gate.
    Refused,
}

/// What one in-place rewrite ended in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rewritten {
    /// Stored again; `bytes`: the plaintext size.
    Done { bytes: u64 },
    /// Not stored: the object is gone or is another version than the one
    /// the caller read (a client wrote it meanwhile). It stays as it is.
    Changed,
}

/// Pure: what a conditional rewrite's answer means. `Ok(None)`: the
/// backend has no conditional writes and the job holds the write gate, so
/// the caller writes without the condition. One rule for every form.
fn conditional_outcome(
    out: WriteIf,
    bytes: u64,
    unconditional: Unconditional,
    bucket: &str,
) -> Result<Option<Rewritten>, EngineError> {
    match out {
        WriteIf::Written => Ok(Some(Rewritten::Done { bytes })),
        WriteIf::Changed => Ok(Some(Rewritten::Changed)),
        WriteIf::Unsupported | WriteIf::UnprovenMultipart
            if unconditional == Unconditional::Allowed =>
        {
            Ok(None)
        }
        WriteIf::Unsupported => Err(no_conditional_writes(bucket)),
        WriteIf::UnprovenMultipart => Err(unproven_multipart(bucket)),
    }
}

/// Pure: is `s` a bare MD5 in hex (32 hex digits)? A foreign object's
/// fallback metadata carries its backend ETag there, which for a multipart
/// upload is `<hex>-<parts>`.
fn is_md5_hex(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The metadata that a rewrite stores: the read's metadata without the
/// stored encryption markers (the wrapper stamps its own), with the content
/// hashes of the body. `Err` when the body is not the content the
/// metadata names (a corrupt object is never sealed as good).
fn rewrite_metadata(
    read: &FileMetadata,
    hashes: Option<&BodyHashes>,
) -> Result<FileMetadata, EngineError> {
    let mut meta = read.clone();
    crate::storage::encrypting::strip_encryption_markers(&mut meta.user_metadata);
    if let Some(h) = hashes {
        if !meta.file_sha256.is_empty() && meta.file_sha256 != h.sha256() {
            return Err(EngineError::Storage(StorageError::Other(format!(
                "{}: the stored body does not match its SHA-256; not rewritten",
                meta.original_name
            ))));
        }
        meta.file_sha256 = h.sha256().to_string();
        if !is_md5_hex(&meta.md5) {
            meta.md5 = h.md5().to_string();
        }
    }
    Ok(meta)
}

/// A stored body that a rewrite read and holds before its first lock, with
/// the metadata of that read.
struct HeldBody {
    holds: Holds,
    blob: HeldBlob,
    hashes: Option<BodyHashes>,
    meta: FileMetadata,
}

impl HeldBody {
    fn put_body<'a>(&'a self, spool: &'a crate::deltaglider::spool::SpoolDir) -> PutBody<'a> {
        self.blob.put_body(self.holds.spool(spool))
    }
}

/// Pure: is `again` (a read under the lock) still the version that the
/// held body was read at? The backend version AND the stored facts: on S3
/// the version is the ETag, which a write of the same bytes keeps.
fn same_version(held: &FileMetadata, again: &FileMetadata) -> bool {
    held.backend_version.is_some()
        && held.backend_version == again.backend_version
        && crate::storage::same_stored_version(held, again)
}

impl<S: StorageBackend> DeltaGliderEngine<S> {
    /// The metadata of ONE stored form of `key` (a HEAD on S3), `None` when
    /// it is absent.
    pub async fn stored_form(
        &self,
        bucket: &str,
        key: &str,
        form: ObjectVariant,
    ) -> Result<Option<FileMetadata>, EngineError> {
        let (obj_key, deltaspace_id) = self.validated_key(bucket, key)?;
        Ok(self
            .stored_form_metadata(bucket, &deltaspace_id, &obj_key.filename, form)
            .await?)
    }

    /// Rewrite the stored form `form` of `key` in place, conditional on the
    /// version that `read` (the caller's HEAD of that form) saw. The body is
    /// read and held BEFORE any lock (memory up to the spool threshold, else
    /// a spool file; a busy budget is retried with no lock held). Then it
    /// takes the key's object write lock, and for a delta the deltaspace
    /// lock (and the cross-instance reference lock), as every write of the
    /// object does. A read of a version other than `read`'s is `Changed`
    /// without a write.
    pub async fn rewrite_object_if_unchanged(
        &self,
        admitted: &crate::maintenance::gate::Admitted,
        bucket: &str,
        key: &str,
        form: ObjectVariant,
        read: &FileMetadata,
        unconditional: Unconditional,
    ) -> Result<Rewritten, EngineError> {
        let Some(version) = read.backend_version.clone() else {
            return Err(EngineError::Storage(StorageError::Other(format!(
                "{bucket}/{key}: the read named no stored version, and a rewrite \
                 is conditional on one"
            ))));
        };
        let (obj_key, deltaspace_id) = self.validated_key(bucket, key)?;
        let name = obj_key.filename.clone();
        let at = (bucket, deltaspace_id.as_str(), name.as_str());
        test_stall(RewriteStall::BeforeLock, key).await;
        let (object, hashes) = match form {
            ObjectVariant::Passthrough => (StoredObject::Passthrough(&name), true),
            ObjectVariant::Delta => (StoredObject::Delta(&name), false),
        };
        let bound = match (form, recorded_delta_size(read)) {
            (ObjectVariant::Passthrough, _) => read.file_size,
            (ObjectVariant::Delta, Some(size)) => size,
            // No recorded size: a delta may be larger than its object.
            (ObjectVariant::Delta, None) => {
                match self.stored_size(bucket, &deltaspace_id, object).await? {
                    Some(size) => size,
                    None => return Ok(Rewritten::Changed),
                }
            }
        };
        let Some(held) = self
            .hold_stored(at, object, bound, &version, hashes)
            .await?
        else {
            return Ok(Rewritten::Changed);
        };
        // A body of another size than the HEAD said: another version.
        if form == ObjectVariant::Passthrough && held.blob.len() != read.file_size {
            return Ok(Rewritten::Changed);
        }
        if form == ObjectVariant::Delta {
            if let StorageInfo::Delta { delta_size, .. } = &held.meta.storage_info {
                if *delta_size > 0 && *delta_size != held.blob.len() {
                    return Err(EngineError::Storage(StorageError::Other(format!(
                        "{bucket}/{deltaspace_id}/{name}.delta holds {} bytes, its metadata \
                         names {delta_size}; not rewritten",
                        held.blob.len()
                    ))));
                }
            }
        }
        // Counted only now: the body was opened, matched the version and
        // was read in full, so a Changed or NotFound rewrite counts none.
        if let Some(m) = self.metrics() {
            let label = if held.blob.in_memory() {
                "memory"
            } else {
                "spool"
            };
            m.rewrite_bodies_total.with_label_values(&[label]).inc();
        }
        after_hold(key).await;
        // From the first lock on, nothing waits for a budget.
        crate::deltaglider::spool::commit_scope(async {
            let lock = self
                .lock_object_write(admitted, bucket, key, crate::types::WriteOrigin::Job)
                .await;
            let out = match form {
                ObjectVariant::Passthrough => {
                    self.write_passthrough(&lock, at, &held, &version, unconditional)
                        .await?
                }
                ObjectVariant::Delta => {
                    let run = || self.write_delta(&lock, at, &held, &version, unconditional);
                    self.with_dest_prefix_lock(bucket, &deltaspace_id, run)
                        .await?
                }
            };
            if matches!(out, Rewritten::Done { .. }) {
                self.metadata_cache.invalidate(bucket, key);
            }
            drop(lock);
            Ok(out)
        })
        .await
    }

    /// Before any lock: reserve the budget of a body of at most `bound`
    /// bytes (busy → retried with no lock held), then open `object` and read
    /// it into the hold. `None`: it is gone, or it is another version than
    /// `version`. A body larger than `bound` at that version is an error.
    async fn hold_stored(
        &self,
        (bucket, deltaspace_id, name): (&str, &str, &str),
        object: StoredObject<'_>,
        bound: u64,
        version: &str,
        hashes: bool,
    ) -> Result<Option<HeldBody>, EngineError> {
        let mut holds = self.reserve_holds_with_backoff(bucket, &[bound]).await?;
        let opened = match self
            .storage
            .open_object(bucket, deltaspace_id, object)
            .await
        {
            Ok(o) => o,
            Err(StorageError::NotFound(_)) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if opened.metadata.backend_version.as_deref() != Some(version) {
            return Ok(None);
        }
        let meta = opened.metadata.clone();
        let read = match holds.read(0, opened.stream, hashes).await {
            Ok(r) => r,
            Err(ReadError::Overrun) => {
                return Err(EngineError::Storage(StorageError::Other(format!(
                    "{bucket}/{deltaspace_id}/{name} holds more than its metadata names \
                     ({bound} bytes); not rewritten"
                ))))
            }
            Err(ReadError::Source(e)) => return Err(e.into()),
            Err(ReadError::Spool(e)) => return Err(StorageError::Io(e).into()),
        };
        Ok(Some(HeldBody {
            holds,
            blob: read.blob,
            hashes: read.hashes,
            meta,
        }))
    }

    /// Under the lock, before a write without its condition: is the stored
    /// form still the version that the held body was read at?
    async fn still_held_version(
        &self,
        (bucket, deltaspace_id, name): (&str, &str, &str),
        form: Option<ObjectVariant>,
        held: &HeldBody,
    ) -> Result<bool, EngineError> {
        let again = match form {
            Some(form) => {
                self.stored_form_metadata(bucket, deltaspace_id, name, form)
                    .await?
            }
            None => match self
                .storage
                .get_reference_metadata(bucket, deltaspace_id)
                .await
            {
                Ok(m) => Some(m),
                Err(StorageError::NotFound(_)) => None,
                Err(e) => return Err(e.into()),
            },
        };
        Ok(again.is_some_and(|again| same_version(&held.meta, &again)))
    }

    async fn write_passthrough(
        &self,
        lock: &ObjectWriteGuard,
        at: (&str, &str, &str),
        held: &HeldBody,
        version: &str,
        unconditional: Unconditional,
    ) -> Result<Rewritten, EngineError> {
        let (bucket, deltaspace_id, name) = at;
        self.gate_rewrite(lock)?;
        lock.covers(bucket, deltaspace_id, name)?;
        let size = held.blob.len();
        let meta = rewrite_metadata(&held.meta, held.hashes.as_ref())?;
        test_stall(RewriteStall::BeforeWrite, name).await;
        let target = RewriteTarget::Passthrough { name };
        let out = self
            .storage
            .put_if_unchanged(
                bucket,
                deltaspace_id,
                target,
                held.put_body(&self.spool),
                &meta,
                version,
            )
            .await?;
        if let Some(done) = conditional_outcome(out, size, unconditional, bucket)? {
            return Ok(done);
        }
        if !self
            .still_held_version(at, Some(ObjectVariant::Passthrough), held)
            .await?
        {
            return Ok(Rewritten::Changed);
        }
        let target = StoredWrite::Passthrough { name };
        self.storage
            .put_object(
                bucket,
                deltaspace_id,
                target,
                held.put_body(&self.spool),
                &meta,
            )
            .await?;
        Ok(Rewritten::Done { bytes: size })
    }

    /// Under the deltaspace lock: the held delta bytes, stored again.
    async fn write_delta(
        &self,
        lock: &ObjectWriteGuard,
        at: (&str, &str, &str),
        held: &HeldBody,
        version: &str,
        unconditional: Unconditional,
    ) -> Result<Rewritten, EngineError> {
        let (bucket, deltaspace_id, name) = at;
        self.gate_rewrite(lock)?;
        lock.covers(bucket, deltaspace_id, name)?;
        let xnode = self
            .held_reference_lock(bucket, deltaspace_id, "delta")
            .map_err(EngineError::Storage)?;
        // A delta's SHA-256 is the object's, not the delta's: no hashes.
        let meta = rewrite_metadata(&held.meta, None)?;
        let bytes = held.blob.len();
        test_stall(RewriteStall::BeforeWrite, name).await;
        let out = xnode
            .rewrite_delta_if(
                &*self.storage,
                bucket,
                deltaspace_id,
                name,
                held.put_body(&self.spool),
                &meta,
                version,
            )
            .await?;
        if let Some(done) = conditional_outcome(out, bytes, unconditional, bucket)? {
            return Ok(done);
        }
        if !self
            .still_held_version(at, Some(ObjectVariant::Delta), held)
            .await?
        {
            return Ok(Rewritten::Changed);
        }
        let body = held.put_body(&self.spool);
        xnode
            .put_delta(&*self.storage, bucket, deltaspace_id, name, body, &meta)
            .await?;
        Ok(Rewritten::Done { bytes })
    }

    /// Rewrite reference.bin of `prefix` in place, when `needs(meta)` says
    /// its at-rest state is not the desired one. The body is read and held
    /// BEFORE any lock; then it takes [`Self::with_dest_prefix_lock`] (the
    /// lock every reference write takes) itself, so a caller holds no lock.
    /// The write is conditional on the version that the read named.
    /// `Ok(None)`: no reference, or it needs no rewrite;
    /// `Ok(Some((outcome, read)))`: the metadata it was read with, for the
    /// caller's report.
    pub async fn rewrite_reference_if_unchanged(
        &self,
        admitted: &crate::maintenance::gate::Admitted,
        bucket: &str,
        prefix: &str,
        needs: impl FnOnce(&FileMetadata) -> bool,
        unconditional: Unconditional,
    ) -> Result<Option<(Rewritten, FileMetadata)>, EngineError> {
        admitted.check(bucket, crate::maintenance::gate::WriteKind::Store);
        let head = match self.storage.get_reference_metadata(bucket, prefix).await {
            Ok(m) => m,
            Err(StorageError::NotFound(_)) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if !needs(&head) {
            return Ok(None);
        }
        let Some(version) = head.backend_version.clone() else {
            return Err(EngineError::Storage(StorageError::Other(format!(
                "reference.bin of {bucket}/{prefix}: the read named no stored version, \
                 and a rewrite is conditional on one"
            ))));
        };
        let bound = match head.file_size {
            0 => match self
                .stored_size(bucket, prefix, StoredObject::Reference)
                .await?
            {
                Some(size) => size,
                None => return Ok(Some((Rewritten::Changed, head))),
            },
            n => n,
        };
        let at = (bucket, prefix, "reference.bin");
        let Some(held) = self
            .hold_stored(at, StoredObject::Reference, bound, &version, true)
            .await?
        else {
            return Ok(Some((Rewritten::Changed, head)));
        };
        let meta = rewrite_metadata(&held.meta, held.hashes.as_ref())?;
        after_hold(prefix).await;
        let outcome = crate::deltaglider::spool::commit_scope(self.with_dest_prefix_lock(
            bucket,
            prefix,
            || self.write_reference(at, &held, &meta, &version, unconditional),
        ))
        .await?;
        Ok(Some((outcome, held.meta)))
    }

    /// The stored size of `object` (at least its plaintext size): the bound
    /// of a body whose metadata records no size (one GET, closed before the
    /// hold). `None`: it is gone.
    async fn stored_size(
        &self,
        bucket: &str,
        prefix: &str,
        object: StoredObject<'_>,
    ) -> Result<Option<u64>, EngineError> {
        match self.storage.open_object(bucket, prefix, object).await {
            Ok(opened) => Ok(Some(opened.stored_total)),
            Err(StorageError::NotFound(_)) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Under the deltaspace locks: the held reference, stored again.
    async fn write_reference(
        &self,
        at: (&str, &str, &str),
        held: &HeldBody,
        meta: &FileMetadata,
        version: &str,
        unconditional: Unconditional,
    ) -> Result<Rewritten, EngineError> {
        let (bucket, prefix, _) = at;
        let xnode = self
            .held_reference_lock(bucket, prefix, "reference")
            .map_err(EngineError::Storage)?;
        let bytes = held.blob.len();
        self.forget_reference_files(bucket, prefix);
        let out = xnode
            .rewrite_reference_if(
                &*self.storage,
                bucket,
                prefix,
                held.put_body(&self.spool),
                meta,
                version,
            )
            .await?;
        let outcome = match conditional_outcome(out, bytes, unconditional, bucket)? {
            Some(done) => done,
            None if !self.still_held_version(at, None, held).await? => Rewritten::Changed,
            None => {
                match &held.blob {
                    HeldBlob::Memory { data, .. } => {
                        xnode
                            .put_reference(&*self.storage, bucket, prefix, data, meta)
                            .await?
                    }
                    HeldBlob::Spooled { file, .. } => {
                        let spool = held.holds.spool(&self.spool);
                        xnode
                            .put_reference_from_file(
                                &*self.storage,
                                bucket,
                                prefix,
                                file.path(),
                                meta,
                                spool,
                            )
                            .await?
                    }
                }
                Rewritten::Done { bytes }
            }
        };
        self.forget_reference_files(bucket, prefix);
        Ok(outcome)
    }
}

/// The delta size that `read` records, if any.
fn recorded_delta_size(read: &FileMetadata) -> Option<u64> {
    match &read.storage_info {
        StorageInfo::Delta { delta_size, .. } if *delta_size > 0 => Some(*delta_size),
        _ => None,
    }
}

#[cfg(test)]
tokio::task_local! {
    /// A test's hook between the hold and the first lock: the rewrite
    /// notifies the first, then waits for the second.
    pub(crate) static AFTER_HOLD: (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);
}

/// The window between the hold and the first lock (test seams).
pub(super) async fn after_hold(object: &str) {
    test_stall(RewriteStall::AfterHold, object).await;
    #[cfg(test)]
    if let Ok((held, go)) = AFTER_HOLD.try_with(|p| p.clone()) {
        held.notify_one();
        go.notified().await;
    }
}

/// Test seam (debug builds only): the stall of `DGP_TEST_REWRITE_STALL`
/// at `point`, if it names this point. With a signal file, `object` is
/// appended to it as one line first.
async fn test_stall(point: RewriteStall, object: &str) {
    let Some(stall) = crate::config::test_seams::test_seams().rewrite_stall_at(point) else {
        return;
    };
    if let Some(path) = &stall.signal {
        use std::io::Write as _;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(f, "{object}");
        }
    }
    tokio::time::sleep(std::time::Duration::from_millis(stall.ms)).await;
}

/// The error of a rewrite that must be conditional on a backend that has
/// no conditional writes.
fn no_conditional_writes(bucket: &str) -> EngineError {
    EngineError::Storage(StorageError::Other(format!(
        "the backend of bucket '{bucket}' answered that it has no conditional writes \
         (501); the rewrite is not stored without its condition"
    )))
}

/// The error of a rewrite of an object above 5 GiB that must be conditional
/// on a backend that is not proven to enforce a condition on its multipart
/// Complete.
fn unproven_multipart(bucket: &str) -> EngineError {
    EngineError::Storage(StorageError::ConditionalMultipartRefused(format!(
        "the object is above the 5 GiB of one PUT request, so its rewrite needs a multipart \
         upload, and the backend of bucket '{bucket}' is not proven to enforce a condition on \
         CompleteMultipartUpload (the backend card shows it; \"Check \
         again\" probes it); the rewrite is not stored without its condition"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A conditional rewrite that the backend could not send (an object
    /// above 5 GiB, no proof of a conditional multipart Complete): a job that
    /// holds the write gate writes without the condition (`Ok(None)`: the
    /// caller does it), one that does not fails with the true reason, never
    /// the "501" text.
    #[test]
    fn an_unproven_multipart_rewrite_follows_the_gate() {
        let allowed =
            conditional_outcome(WriteIf::UnprovenMultipart, 7, Unconditional::Allowed, "b");
        assert!(matches!(allowed, Ok(None)), "{allowed:?}");
        let refused =
            conditional_outcome(WriteIf::UnprovenMultipart, 7, Unconditional::Refused, "b")
                .unwrap_err()
                .to_string();
        assert!(
            refused.contains("CompleteMultipartUpload") && refused.contains("5 GiB"),
            "{refused}"
        );
        assert!(!refused.contains("501"), "{refused}");
        // The 501 case keeps its own text.
        let old = conditional_outcome(WriteIf::Unsupported, 7, Unconditional::Refused, "b")
            .unwrap_err()
            .to_string();
        assert!(old.contains("501"), "{old}");
    }

    #[test]
    fn md5_hex_shapes() {
        assert!(is_md5_hex("d41d8cd98f00b204e9800998ecf8427e"));
        assert!(!is_md5_hex("d41d8cd98f00b204e9800998ecf8427e-3"));
        assert!(!is_md5_hex(""));
        assert!(!is_md5_hex("zz1d8cd98f00b204e9800998ecf8427e"));
    }
}
