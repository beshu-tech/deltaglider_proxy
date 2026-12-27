// SPDX-License-Identifier: BUSL-1.1

//! Object delete paths and reference reclamation.
//!
//! [`DeltaGliderEngine::delete_batch`] is THE way to delete more than one
//! key: a per-key [`DeltaGliderEngine::delete`] in a loop checks the
//! folder for a reference to reclaim after every key (a source guard in
//! `src/guards/engine.rs` refuses it).

use super::*;
use crate::maintenance::gate::{Admitted, Counted, WriteKind};
use crate::storage::ObjectVariant;
use futures::FutureExt;

/// Folders (deltaspaces) that one [`DeltaGliderEngine::delete_batch`]
/// works on at the same time. The keys of one folder go one after
/// another: the engine's per-deltaspace lock serialises them anyway.
pub const BULK_DELETE_CONCURRENCY: usize = 8;

/// The condition of a [`DeleteItem`]: `true` while the stored object is
/// still the one the caller means to delete.
/// `'static`: the check runs inside the delete's own task.
pub type StillOurs = dyn Fn(&FileMetadata) -> bool + Send + Sync;

/// One key of a [`DeltaGliderEngine::delete_batch`].
pub struct DeleteItem {
    /// The object key, as a client names it.
    pub key: String,
    /// `Some`: delete the object only while this check accepts it, as read
    /// under the object's write lock (see [`DeltaGliderEngine::delete_if`]).
    pub still_ours: Option<Arc<StillOurs>>,
}

impl DeleteItem {
    /// Delete `key` whatever it holds.
    pub fn new(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            still_ours: None,
        }
    }

    /// Delete `key` only while `still_ours` accepts the stored object
    /// (a lifecycle rule's snapshot, the source of a move).
    pub fn only_if(
        key: impl Into<String>,
        still_ours: impl Fn(&FileMetadata) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            key: key.into(),
            still_ours: Some(Arc::new(still_ours)),
        }
    }
}

/// What a reclaim check knows about the folder's reference.bin.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum ReferenceHint {
    /// The batch deleted a delta of the folder: it has a reference.
    Present,
    /// Nothing says so: the batch deleted only plain objects, or found
    /// its keys gone.
    Unknown,
}

/// What [`DeltaGliderEngine::delete_batch`] did with one key.
#[derive(Debug)]
pub enum DeleteOutcome {
    /// Deleted. The metadata is the object's as it was.
    Deleted(Box<FileMetadata>),
    /// No such object: nothing to delete (S3 answers success). Its folder
    /// is still checked for a reference.bin left alone, so a retry of a
    /// cut batch reclaims what the cut skipped.
    NotFound,
    /// The item's condition refused the object: it is unchanged. A stale
    /// older variant of it may be gone.
    Changed,
    /// Not tried: [`DeleteHooks::proceed`] answered `false`.
    Skipped,
    /// The delete failed. The object may still exist.
    Failed(EngineError),
}

impl DeleteOutcome {
    /// Did the backend not answer now (throttle, 5xx, timeout)? Then the delete is not done and
    /// not failed for good: a job keeps the key unsettled ([`crate::jobs::WalkStep::unfinished`]).
    pub(crate) fn unanswered(&self) -> bool {
        matches!(self, Self::Failed(e) if crate::transfer::CopyClass::of_engine(e).backend_unanswered())
    }
}

/// The [`DeleteHooks::on_outcome`] hook: the key, its outcome, and a
/// future that the batch awaits before the folder's next key.
pub type OnDeleteOutcome<'a> =
    dyn Fn(&str, &DeleteOutcome) -> futures::future::BoxFuture<'static, ()> + Send + Sync + 'a;

/// The post-commit step of one deleted key (see [`DeleteHooks::post_commit`]).
pub type PostCommitDelete =
    dyn Fn(&str, &DeleteOutcome) -> futures::future::BoxFuture<'static, ()> + Send + Sync;

/// Hooks of a [`DeltaGliderEngine::delete_batch`]. There is no `Default`:
/// the caller says which count its deletes hold.
#[derive(Clone)]
pub struct DeleteHooks<'a> {
    /// Asked before each key and before each folder's reclaim. `false`:
    /// the key is [`DeleteOutcome::Skipped`] and the folder keeps its
    /// reference.bin (for example, a maintenance job armed on the bucket).
    pub proceed: Option<&'a (dyn Fn() -> bool + Send + Sync)>,
    /// Awaited as each key ends, before the next key of its folder starts,
    /// with the key and its outcome (not after the batch: a batch that is
    /// cut part-way has then published every key it deleted). Every key
    /// gets one call, in no particular order across folders.
    pub on_outcome: Option<&'a OnDeleteOutcome<'a>>,
    /// Awaited INSIDE each key's detached unit once its delete ended, with
    /// the key and its outcome: the bookkeeping that must not be lost when
    /// the caller is dropped (the `ObjectDeleted` event). It owns what it
    /// needs. Not called for a key refused before its delete.
    pub post_commit: Option<std::sync::Arc<PostCommitDelete>>,
    /// The caller's write count: each key's whole delete (locks, backend
    /// DELETE, counters, cache) and each folder's reference reclaim run in
    /// their own task that holds it to the end, so a dropped caller never
    /// ends the count, or frees a lock, while a DELETE can still land.
    pub counted: crate::maintenance::gate::Counted,
}

impl<'a> DeleteHooks<'a> {
    /// No stop hook, no per-key hook.
    pub fn new(counted: crate::maintenance::gate::Counted) -> Self {
        Self {
            proceed: None,
            on_outcome: None,
            post_commit: None,
            counted,
        }
    }

    fn proceeds(&self) -> bool {
        self.proceed.is_none_or(|proceed| proceed())
    }

    async fn report(&self, key: &str, outcome: &DeleteOutcome) {
        if let Some(on_outcome) = self.on_outcome {
            on_outcome(key, outcome).await;
        }
    }
}

/// The sibling variant's state, read before a conditional delete's check.
enum SiblingPin {
    /// The backend has no conditional delete: the in-process lock guards.
    Unpinned,
    /// No sibling: a sibling that appears later is a peer's new object.
    Absent,
    /// Delete the sibling only while it is still this version.
    Version(String),
}

/// One stored variant's backend DELETE: it takes the [`CommitTicket`] that
/// only [`crate::transfer::detached_commit`] makes.
///
/// [`CommitTicket`]: crate::transfer::CommitTicket
async fn delete_variant_on<S: StorageBackend>(
    storage: &S,
    _ticket: &crate::transfer::CommitTicket,
    bucket: &str,
    deltaspace_id: &str,
    filename: &str,
    variant: ObjectVariant,
) -> Result<(), StorageError> {
    match variant {
        ObjectVariant::Delta => storage.delete_delta(bucket, deltaspace_id, filename).await,
        ObjectVariant::Passthrough => {
            storage
                .delete_passthrough(bucket, deltaspace_id, filename)
                .await
        }
    }
}

impl<S: StorageBackend + 'static> DeltaGliderEngine<S> {
    /// Delete the sibling storage variant (the one NOT matched by
    /// resolve_metadata) so a stale passthrough/delta pair can't resurrect a
    /// deleted key. NotFound (the normal case: only one variant exists) is
    /// success; any other error fails the DELETE before the object changes
    /// (a retry finds the sibling and deletes it).
    async fn delete_sibling_variant(
        &self,
        ticket: &crate::transfer::CommitTicket,
        bucket: &str,
        deltaspace_id: &str,
        filename: &str,
        sibling: ObjectVariant,
    ) -> Result<(), StorageError> {
        match delete_variant_on(
            &*self.storage,
            ticket,
            bucket,
            deltaspace_id,
            filename,
            sibling,
        )
        .await
        {
            Ok(()) | Err(StorageError::NotFound(_)) => Ok(()),
            Err(e) => {
                warn!(
                    "sibling-variant cleanup for {bucket}/{deltaspace_id}/{filename} \
                     ({sibling:?}) failed: {e}"
                );
                Err(e)
            }
        }
    }

    /// Delete one object, then reclaim its folder's reference.bin when
    /// nothing else is left in the folder. `NotFound` when there is no such
    /// object (the folder is still checked). For more than one key use
    /// [`Self::delete_batch`].
    #[instrument(skip(self))]
    pub async fn delete(
        &self,
        admitted: &Admitted,
        bucket: &str,
        key: &str,
        counted: Counted,
    ) -> Result<FileMetadata, EngineError> {
        match self
            .delete_one(admitted, bucket, DeleteItem::new(key), counted)
            .await
        {
            DeleteOutcome::Deleted(meta) => Ok(*meta),
            DeleteOutcome::Failed(e) => Err(e),
            // NotFound (Changed and Skipped need a condition or a hook).
            _ => Err(EngineError::NotFound(key.to_string())),
        }
    }

    /// Delete `key` only if `still_ours` accepts the object as read under
    /// the object's write lock. Every write of the key on this process
    /// holds that lock, so no overwrite can land between the check and the
    /// delete (a HEAD, then a delete by key, removed an overwrite that
    /// landed in between). A peer INSTANCE's PUT does not take this lock: where the backend has a conditional delete
    /// (S3 `If-Match`), the delete is also pinned to the stored version the
    /// check saw; elsewhere (filesystem, a backend answering 501) the
    /// in-process lock is the only guard. For more than one key use
    /// [`Self::delete_batch`] with [`DeleteItem::only_if`].
    #[instrument(skip(self, still_ours, counted))]
    pub async fn delete_if(
        &self,
        admitted: &Admitted,
        bucket: &str,
        key: &str,
        still_ours: impl Fn(&FileMetadata) -> bool + Send + Sync + 'static,
        counted: Counted,
    ) -> Result<ConditionalDelete, EngineError> {
        Ok(
            match self
                .delete_one(
                    admitted,
                    bucket,
                    DeleteItem::only_if(key, still_ours),
                    counted,
                )
                .await
            {
                DeleteOutcome::Deleted(meta) => ConditionalDelete::Deleted(meta),
                DeleteOutcome::Changed => ConditionalDelete::Changed,
                DeleteOutcome::Failed(e) => return Err(e),
                DeleteOutcome::NotFound | DeleteOutcome::Skipped => ConditionalDelete::Gone,
            },
        )
    }

    /// One key through [`Self::delete_batch`].
    async fn delete_one(
        &self,
        admitted: &Admitted,
        bucket: &str,
        item: DeleteItem,
        counted: Counted,
    ) -> DeleteOutcome {
        let mut outcomes = self
            .delete_batch(admitted, bucket, vec![item], DeleteHooks::new(counted))
            .await;
        // One outcome per item.
        outcomes.pop().unwrap_or(DeleteOutcome::Skipped)
    }

    /// Delete `items` from `bucket`: THE way to delete more than one key
    /// (S3 DeleteObjects, admin bulk delete and move, and every job that
    /// deletes what it listed). Returns one outcome per item, in input
    /// order.
    ///
    /// - The keys are grouped by folder (deltaspace). The keys of one folder
    ///   go one after another; [`BULK_DELETE_CONCURRENCY`] folders run at
    ///   once.
    /// - Each key costs the delete alone. After a folder's last key the
    ///   folder is checked ONCE for a reference.bin left alone, and the
    ///   reference is reclaimed: one LIST page of the folder's own level,
    ///   plus a HEAD and a DELETE when the reference goes. A per-key
    ///   [`Self::delete`] pays that check after every key. A key found
    ///   already gone also marks its folder: a retry of a batch cut before
    ///   its reclaim repairs the folder.
    /// - A key with a condition ([`DeleteItem::only_if`]) is deleted as by
    ///   [`Self::delete_if`].
    /// - [`DeleteHooks::on_outcome`] runs as each key ends, so a caller
    ///   publishes events per key; [`DeleteHooks::proceed`] stops the batch
    ///   between keys.
    ///
    /// The counter forgets each object as soon as its delete lands, before
    /// any reclaim, so a caller dropped mid-batch never leaves a deleted
    /// object counted. A caller that must finish the batch whatever its
    /// own request does (a client disconnect, the request timeout) runs it
    /// in a spawned task and awaits that.
    pub async fn delete_batch(
        &self,
        admitted: &Admitted,
        bucket: &str,
        items: Vec<DeleteItem>,
        hooks: DeleteHooks<'_>,
    ) -> Vec<DeleteOutcome> {
        use futures::StreamExt;
        admitted.check(bucket, WriteKind::FreesSpace);
        let kind = admitted.kind_for(bucket);
        let hooks = match admitted.commit_counted() {
            Some(counted) => DeleteHooks { counted, ..hooks },
            None => hooks,
        };
        let mut outcomes: Vec<Option<DeleteOutcome>> =
            std::iter::repeat_with(|| None).take(items.len()).collect();
        let mut folders: std::collections::BTreeMap<String, Vec<usize>> = Default::default();
        for (i, item) in items.iter().enumerate() {
            match self.validated_key(bucket, &item.key) {
                Ok((_, deltaspace_id)) => folders.entry(deltaspace_id).or_default().push(i),
                Err(e) => {
                    let outcome = DeleteOutcome::Failed(e);
                    hooks.report(&item.key, &outcome).await;
                    outcomes[i] = Some(outcome);
                }
            }
        }
        let items = &items;
        let done: Vec<Vec<(usize, DeleteOutcome)>> = futures::stream::iter(folders)
            .map(|(deltaspace_id, indexes)| {
                self.delete_folder_items(kind, bucket, deltaspace_id, indexes, items, &hooks)
            })
            .buffer_unordered(BULK_DELETE_CONCURRENCY)
            .collect()
            .await;
        for (i, outcome) in done.into_iter().flatten() {
            outcomes[i] = Some(outcome);
        }
        outcomes
            .into_iter()
            // Every index got its outcome above.
            .map(|o| o.unwrap_or(DeleteOutcome::Skipped))
            .collect()
    }

    /// The keys `indexes` of `items`, all in `deltaspace_id`, one after
    /// another; then the folder's reclaim when a key went (or was gone).
    async fn delete_folder_items(
        &self,
        kind: Option<WriteKind>,
        bucket: &str,
        deltaspace_id: String,
        indexes: Vec<usize>,
        items: &[DeleteItem],
        hooks: &DeleteHooks<'_>,
    ) -> Vec<(usize, DeleteOutcome)> {
        let mut out = Vec::with_capacity(indexes.len());
        let mut reclaim = false;
        // A delta that this batch deleted was stored against the folder's
        // reference.bin, so the folder has one: the check lists first.
        let mut reference = ReferenceHint::Unknown;
        for i in indexes {
            let item = &items[i];
            let outcome = if hooks.proceeds() {
                self.delete_item(kind, bucket, item, hooks).await
            } else {
                DeleteOutcome::Skipped
            };
            reclaim |= matches!(outcome, DeleteOutcome::Deleted(_) | DeleteOutcome::NotFound);
            let deleted_delta = matches!(
                &outcome,
                DeleteOutcome::Deleted(m) if matches!(m.storage_info, StorageInfo::Delta { .. })
            );
            if deleted_delta {
                reference = ReferenceHint::Present;
            }
            hooks.report(&item.key, &outcome).await;
            out.push((i, outcome));
        }
        // Best effort: the objects are gone already, and an orphan
        // reference.bin goes with a later delete in its folder.
        if reclaim && hooks.proceeds() {
            match self
                .reclaim_empty_deltaspace(bucket, &deltaspace_id, reference, &hooks.counted)
                .await
            {
                Ok(()) => {}
                Err(e) if e.is_not_found() => {
                    debug!("reference reclaim skipped for {bucket}/{deltaspace_id}: {e}")
                }
                Err(e) => warn!("reference reclaim skipped for {bucket}/{deltaspace_id}: {e}"),
            }
        }
        out
    }

    /// One key's whole delete as ONE detached unit: its locks, the backend
    /// DELETEs and the counters, cache and sibling cleanup that follow. A
    /// caller dropped part-way neither frees a lock while a DELETE can
    /// still land, nor skips the bookkeeping of one that did.
    async fn delete_item(
        &self,
        kind: Option<WriteKind>,
        bucket: &str,
        item: &DeleteItem,
        hooks: &DeleteHooks<'_>,
    ) -> DeleteOutcome {
        let (engine, bucket, key) = (self.clone(), bucket.to_string(), item.key.clone());
        let still_ours = item.still_ours.clone();
        let post_commit = hooks.post_commit.clone();
        crate::transfer::detached_commit(hooks.counted.clone(), None, move |ticket| {
            async move {
                let result = engine
                    .delete_inner(kind, &ticket, &bucket, &key, still_ours.as_deref())
                    .await;
                let outcome = match result {
                    Ok(ConditionalDelete::Deleted(meta)) => DeleteOutcome::Deleted(meta),
                    Ok(ConditionalDelete::Changed) => DeleteOutcome::Changed,
                    Ok(ConditionalDelete::Gone) => DeleteOutcome::NotFound,
                    Err(e) if e.is_not_found() => DeleteOutcome::NotFound,
                    Err(e) => DeleteOutcome::Failed(e),
                };
                if let Some(post_commit) = post_commit {
                    post_commit(&key, &outcome).await;
                }
                outcome
            }
            .boxed()
        })
        .await
    }

    /// Delete one key with no reclaim check, as a batch cut before its
    /// reclaim leaves it (tests make folders that hold their reference.bin
    /// alone with it).
    #[cfg(test)]
    pub(super) async fn delete_in_sweep(
        &self,
        bucket: &str,
        key: &str,
    ) -> Result<FileMetadata, EngineError> {
        match crate::transfer::inline_commit(|ticket| async move {
            self.delete_inner(Some(WriteKind::FreesSpace), &ticket, bucket, key, None)
                .await
        })
        .await?
        {
            ConditionalDelete::Deleted(meta) => Ok(*meta),
            ConditionalDelete::Changed | ConditionalDelete::Gone => {
                Err(EngineError::NotFound(key.to_string()))
            }
        }
    }

    /// Reclaim a deltaspace's `reference.bin` if no non-reference object remains.
    /// [`Self::delete_batch`] runs it after the last key of each folder; no
    /// caller outside the engine reclaims on its own.
    /// Idempotent and safe when the deltaspace still holds objects (no-op).
    pub(super) async fn reclaim_empty_deltaspace(
        &self,
        bucket: &str,
        deltaspace_id: &str,
        reference: ReferenceHint,
        counted: &Counted,
    ) -> Result<(), EngineError> {
        let (engine, bucket, deltaspace_id) =
            (self.clone(), bucket.to_string(), deltaspace_id.to_string());
        crate::transfer::detached_commit(counted.clone(), None, move |_ticket| {
            async move {
                engine
                    .reclaim_empty_deltaspace_inner(&bucket, &deltaspace_id, reference)
                    .await
            }
            .boxed()
        })
        .await
    }

    /// The reclaim itself: both locks, the check, the reference DELETE.
    async fn reclaim_empty_deltaspace_inner(
        &self,
        bucket: &str,
        deltaspace_id: &str,
        reference: ReferenceHint,
    ) -> Result<(), EngineError> {
        let _guard = self.acquire_prefix_lock(bucket, deltaspace_id).await;
        let Some((xnode, reclaimed_ref_bytes)) = self
            .reclaimable_reference(bucket, deltaspace_id, reference)
            .await?
        else {
            return Ok(());
        };
        // Before and after: an error after the delete reached the store
        // leaves no kept file either.
        self.forget_reference_files(bucket, deltaspace_id);
        xnode
            .delete_reference(&*self.storage, bucket, deltaspace_id)
            .await?;
        self.cache
            .invalidate(&self.cache_key(bucket, deltaspace_id));
        self.forget_reference_files(bucket, deltaspace_id);
        // Mirror `delete`'s accounting: the reclaimed reference bytes leave
        // stored_bytes (no object count change — the objects were counted as
        // they were individually deleted).
        if let Some(u) = &self.census {
            u.apply_net(bucket, None, None, -(reclaimed_ref_bytes as i64));
        }
        Ok(())
    }

    /// `Some((lock, reference bytes))` when the deltaspace holds a reference
    /// and nothing else, so the reference can go. Caller holds the prefix
    /// lock. Multi-instance: the emptiness check runs again under the
    /// cross-instance lock, because a peer can write a delta against the
    /// reference between the first check and the delete. The first check
    /// runs unlocked so a delete in a non-empty deltaspace pays no lock
    /// requests.
    async fn reclaimable_reference(
        &self,
        bucket: &str,
        deltaspace_id: &str,
        reference: ReferenceHint,
    ) -> Result<Option<(ReferenceLockGuard, u64)>, EngineError> {
        let Some(mut ref_bytes) = self
            .only_reference_left(bucket, deltaspace_id, reference)
            .await?
        else {
            return Ok(None);
        };
        let xnode = self.acquire_reference_lock(bucket, deltaspace_id).await?;
        if xnode.is_cross_instance() {
            // The first check just found the reference.
            match self
                .only_reference_left(bucket, deltaspace_id, ReferenceHint::Present)
                .await?
            {
                Some(b) => ref_bytes = b,
                None => return Ok(None),
            }
        }
        Ok(Some((xnode, ref_bytes)))
    }

    /// The bytes that the store of reference.bin added to the counter (its
    /// plaintext size) when the deltaspace holds the reference and nothing
    /// else; `None` while an object remains or without a reference.
    ///
    /// Two reads: one listing of the deltaspace's own level, up to its
    /// first object ([`StorageBackend::holds_only_reference`]), and one HEAD
    /// of the reference. The LIST size of an encrypted reference is its
    /// ciphertext size, 28 bytes more than the store counted, so the size
    /// comes from the HEAD. With [`ReferenceHint::Present`] the LIST goes
    /// first (the folder has a reference; usually objects too, and the LIST
    /// ends the check). Otherwise the HEAD goes first: a folder of plain
    /// files has no reference, and its check is that one HEAD, cheaper than
    /// a LIST on S3 backends.
    async fn only_reference_left(
        &self,
        bucket: &str,
        deltaspace_id: &str,
        reference: ReferenceHint,
    ) -> Result<Option<u64>, StorageError> {
        if reference == ReferenceHint::Unknown {
            let size = match self
                .storage
                .get_reference_metadata(bucket, deltaspace_id)
                .await
            {
                Ok(meta) => meta.file_size,
                Err(StorageError::NotFound(_)) => return Ok(None),
                Err(e) => return Err(e),
            };
            let alone = self
                .storage
                .holds_only_reference(bucket, deltaspace_id)
                .await?;
            return Ok(alone.then_some(size));
        }
        if !self
            .storage
            .holds_only_reference(bucket, deltaspace_id)
            .await?
        {
            return Ok(None);
        }
        match self
            .storage
            .get_reference_metadata(bucket, deltaspace_id)
            .await
        {
            Ok(meta) => Ok(Some(meta.file_size)),
            Err(StorageError::NotFound(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Delete one object, with no reclaim check: `Gone` when there is no
    /// such object. The counter forgets the object before this returns.
    async fn delete_inner(
        &self,
        kind: Option<WriteKind>,
        ticket: &crate::transfer::CommitTicket,
        bucket: &str,
        key: &str,
        still_ours: Option<&StillOurs>,
    ) -> Result<ConditionalDelete, EngineError> {
        let (obj_key, deltaspace_id) = self.validated_key(bucket, key)?;

        info!("Deleting {}/{}", bucket, key);

        // The object's write lock first (lock order: object, then
        // deltaspace): no write of this key on this process lands between
        // the read below and the delete. Then the per-deltaspace lock, to
        // prevent races with concurrent store/delete operations that may
        // create or clean up the reference.
        let _object_lock = self
            .lock_admitted(kind, bucket, key, crate::types::WriteOrigin::Client)
            .await;
        let _guard = self.acquire_prefix_lock(bucket, &deltaspace_id).await;

        let Some((metadata, forms, refusal)) = self
            .resolve_forms_to_delete(bucket, &deltaspace_id, &obj_key.filename)
            .await?
        else {
            return Ok(ConditionalDelete::Gone);
        };
        // A conditional delete must check the object's facts, which a
        // refused form does not show.
        let refused = match (refusal, still_ours) {
            (Some(refusal), Some(_)) => return Err(EngineError::Storage(refusal)),
            (refusal, _) => refusal.is_some(),
        };
        let (variant, sibling) = match metadata.storage_info {
            StorageInfo::Delta { .. } => (ObjectVariant::Delta, ObjectVariant::Passthrough),
            _ => (ObjectVariant::Passthrough, ObjectVariant::Delta),
        };
        let sibling_found = forms.has(sibling);
        // A conditional delete also pins the stored versions where the
        // backend can (S3 If-Match): a peer INSTANCE's PUT does not take our
        // in-process lock. Both versions are read BEFORE the check's read, so
        // any overwrite after it fails the delete. The sibling is pinned too
        // (review A6): a peer's PUT of the sibling kind after the check is
        // a new object, not a stale variant.
        let mut pinned: Option<String> = None;
        let mut sibling_pin = SiblingPin::Unpinned;
        let metadata = match still_ours {
            None => metadata,
            Some(ours) => {
                sibling_pin = match self
                    .storage
                    .variant_version(bucket, &deltaspace_id, &obj_key.filename, sibling)
                    .await
                {
                    Ok(None) => SiblingPin::Unpinned,
                    Ok(Some(version)) => SiblingPin::Version(version),
                    Err(StorageError::NotFound(_)) => SiblingPin::Absent,
                    Err(e) => return Err(e.into()),
                };
                let checked = match self
                    .storage
                    .variant_version(bucket, &deltaspace_id, &obj_key.filename, variant)
                    .await
                {
                    Ok(None) => metadata,
                    Ok(Some(version)) => {
                        pinned = Some(version);
                        match self
                            .resolve_metadata(bucket, &deltaspace_id, &obj_key)
                            .await?
                        {
                            Some(m)
                                if std::mem::discriminant(&m.storage_info)
                                    == std::mem::discriminant(&metadata.storage_info) =>
                            {
                                m
                            }
                            Some(_) => return Ok(ConditionalDelete::Changed),
                            None => return Ok(ConditionalDelete::Gone),
                        }
                    }
                    Err(StorageError::NotFound(_)) => return Ok(ConditionalDelete::Gone),
                    Err(e) => return Err(e.into()),
                };
                if !ours(&checked) {
                    return Ok(ConditionalDelete::Changed);
                }
                checked
            }
        };

        if matches!(metadata.storage_info, StorageInfo::Reference { .. }) {
            return Err(EngineError::InvalidArgument(
                "Reference objects are internal and cannot be deleted directly".to_string(),
            ));
        }
        // A key can transiently have BOTH a passthrough and a delta variant
        // (a PUT whose cleanup of the other kind failed). resolve_metadata
        // picks the newest; the stale sibling must go too, or a later GET
        // resolves it and the deleted object comes back (H33). The sibling
        // goes FIRST (review A6): a failure at either step then leaves the
        // newest variant, so a failed DELETE changes nothing visible and a
        // retry converges.
        match &sibling_pin {
            SiblingPin::Absent => {}
            SiblingPin::Version(version) => {
                if !self
                    .storage
                    .delete_variant_if(bucket, &deltaspace_id, &obj_key.filename, sibling, version)
                    .await?
                {
                    return Ok(ConditionalDelete::Changed);
                }
            }
            // A sibling that its HEAD did not find gets no DELETE (and no
            // facts cleanup): under the object's write lock no write of
            // this process can add one.
            SiblingPin::Unpinned if !sibling_found => {}
            SiblingPin::Unpinned => {
                self.delete_sibling_variant(
                    ticket,
                    bucket,
                    &deltaspace_id,
                    &obj_key.filename,
                    sibling,
                )
                .await?
            }
        }
        match &pinned {
            Some(version) => {
                if !self
                    .storage
                    .delete_variant_if(bucket, &deltaspace_id, &obj_key.filename, variant, version)
                    .await?
                {
                    return Ok(ConditionalDelete::Changed);
                }
            }
            None => {
                delete_variant_on(
                    &*self.storage,
                    ticket,
                    bucket,
                    &deltaspace_id,
                    &obj_key.filename,
                    variant,
                )
                .await?
            }
        }

        // The object is gone: the counter forgets it now, before any other
        // await, so a caller dropped later (in its reclaim) leaves no drift.
        if refused {
            self.record_unknown_change(bucket);
        } else {
            self.record_delete(bucket, &metadata, 0);
        }
        self.metadata_cache.invalidate(bucket, key);

        // Release the per-prefix lock before cleanup so strong_count drops to 1.
        drop(_guard);
        self.cleanup_prefix_locks();

        debug!("Deleted {}/{}", bucket, key);
        Ok(ConditionalDelete::Deleted(Box::new(metadata)))
    }
}
