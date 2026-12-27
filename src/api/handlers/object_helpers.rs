// SPDX-License-Identifier: BUSL-1.1

//! Shared object-write helpers.
//!
//! Pre-consolidation this module hosted ~1200 LOC of axum-handler
//! internals (range parsing, conditional headers, body decoding,
//! PUT/COPY/multipart implementations). With the axum S3 path
//! retired in favour of `s3_adapter_s3s`, only the bits that BOTH
//! the s3s adapter and the surviving form-POST handler need are
//! kept here:
//!
//! * [`store_client_write`] — THE client write of a whole body: quota
//!   gate, conditional store under the object's write lock, event.
//! * [`store_client_delta_copy`] — the same for a CopyObject of a delta
//!   that ships the `.delta` verbatim.
//! * [`store_client_server_copy`] — the same for a CopyObject that the
//!   backend copies server-side.
//! * [`store_client_multipart_admit`] / [`store_client_multipart_commit`]
//!   — the same quota gate, write lock and event for a multipart completion.
//! * [`check_quota_for_write`] — pre-write quota gate.
//! * [`enqueue_object_event`] / [`enqueue_object_events`] — best-
//!   effort event-outbox append for notification dispatch; never waits
//!   for the jobs DB mutex (a full writer queue makes it wait).
//!
//! Everything else moved into the s3s adapter or was already
//! axum-handler-specific and went away with `object.rs` /
//! `bucket.rs` / `multipart.rs`.

use super::AppState;
use crate::api::errors::S3Error;
use crate::event_outbox::NewEvent;
use crate::storage::StorageError;
use futures::FutureExt;
use std::sync::Arc;

/// Append a single object event to the outbox. Silently noops when
/// no jobs DB is attached (open-mode dev runs). Errors are
/// warn-logged and dropped — notifications are best-effort by design.
/// Never waits for the jobs DB mutex; waits only when the writer's
/// queue is full (see [`crate::event_outbox::append_events`]).
pub(crate) async fn enqueue_object_event(state: &Arc<AppState>, event: NewEvent) {
    enqueue_object_events(state, &[event]).await;
}

/// Batched variant of [`enqueue_object_event`].
pub(crate) async fn enqueue_object_events(state: &Arc<AppState>, events: &[NewEvent]) {
    // Drop events for DG-internal keys (reference.bin, dir markers, staging
    // routes) at the single enqueue chokepoint. The s3s adapter filters before
    // calling, but the form-POST path enqueued directly — without this a raw
    // webhook could fire for a `.dg/reference.bin` write. Idempotent double-filter.
    let filtered: Vec<NewEvent> = events
        .iter()
        .filter(|e| crate::storage::listing_facts::is_user_object_key(&e.key))
        .cloned()
        .collect();
    let Some(jobs_db) = state.jobs_db.as_ref() else {
        return;
    };
    crate::event_outbox::append_events(jobs_db, filtered).await;
}

/// One client write of a whole body (PutObject, CopyObject, form POST).
pub(crate) struct ClientWrite<'a> {
    /// The admission of the write ([`check_client_store_allowed`]).
    pub permit: &'a crate::maintenance::gate::Admitted,
    pub bucket: &'a str,
    pub key: &'a str,
    /// The body as its ingest read it: in memory (shared, never copied,
    /// down to the storage write) or in a spool file, with its hashes.
    pub body: crate::deltaglider::ingest::IngestedBody,
    pub content_type: Option<String>,
    pub user_metadata: std::collections::HashMap<String, String>,
    pub precondition: &'a crate::deltaglider::Precondition,
    /// The verdict of the quota gate that ran before the body was read
    /// (PutObject, form POST); `None` when none ran (CopyObject).
    pub early_quota: Option<QuotaVerdict>,
    /// The request's write count: the store runs in its own task that holds
    /// it, so a dropped request never ends the count before the write
    /// returns. The `ObjectCreated` event is part of that task.
    pub commit: crate::maintenance::gate::Counted,
}

/// THE client write of a whole body: the quota gate on the body's exact
/// size (see [`exact_quota_check_after_body`]), then the engine's conditional store (the object's write lock, the
/// preconditions, the store), then the `ObjectCreated` event. Every surface
/// that stores a client body goes through here, so none of them skips the
/// lock, the conditionals, the quota or the event.
pub(crate) async fn store_client_write(
    state: &Arc<AppState>,
    write: ClientWrite<'_>,
) -> Result<crate::types::StoreResult, S3Error> {
    let size = write.body.size();
    if exact_quota_check_after_body(write.early_quota) {
        write
            .permit
            .reserve_bytes(state, write.bucket, write.key, size)
            .await?;
    }
    let engine = state.engine.load_full();
    let (bucket, key) = (write.bucket.to_string(), write.key.to_string());
    let (body, content_type, user_metadata) = (write.body, write.content_type, write.user_metadata);
    let precondition = write.precondition.clone();
    let permit = write.permit.clone();
    let unit_state = state.clone();
    // The store and its event are one unit: a dropped request cannot land
    // the object and lose the event.
    let result = crate::transfer::detached_commit(write.commit, None, move |ticket| {
        async move {
            let result = engine
                .store_conditional(
                    &permit,
                    &ticket,
                    &bucket,
                    &key,
                    body,
                    content_type,
                    user_metadata,
                    &precondition,
                )
                .await;
            if let Ok(result) = &result {
                object_created(&unit_state, &bucket, &key, size, result).await;
            }
            result
        }
        .boxed()
    })
    .await?;
    Ok(result)
}

/// A client CopyObject that copies the stored object as it is (see
/// [`store_client_delta_copy`], [`store_client_server_copy`]).
pub(crate) struct ClientStoredCopy<'a> {
    /// The admission of the write ([`check_client_store_allowed`]).
    pub permit: &'a crate::maintenance::gate::Admitted,
    pub source: (&'a str, &'a str),
    pub bucket: &'a str,
    pub key: &'a str,
    /// The source HEAD that the copy-source conditionals judged.
    pub source_head: &'a crate::types::FileMetadata,
    pub content_type: Option<String>,
    pub user_metadata: std::collections::HashMap<String, String>,
    pub precondition: &'a crate::deltaglider::Precondition,
    /// The request's write count (see [`ClientWrite::commit`]).
    pub commit: crate::maintenance::gate::Counted,
}

/// [`store_client_write`] of a CopyObject whose source is a delta: the
/// same quota gate (on the logical size), write lock, preconditions and
/// event, but the `.delta` ships verbatim
/// ([`crate::transfer::client_delta_copy`]): no reconstruction and no
/// re-encode. `Ok(None)`: the fast path does not apply (another
/// reference at the destination, an incompatible encryption key); the
/// caller copies through [`store_client_write`], after this lock is
/// released.
pub(crate) async fn store_client_delta_copy(
    state: &Arc<AppState>,
    copy: ClientStoredCopy<'_>,
) -> Result<Option<crate::types::StoreResult>, S3Error> {
    let size = copy.source_head.file_size;
    copy.permit
        .reserve_bytes(state, copy.bucket, copy.key, size)
        .await?;
    let engine = state.engine.load_full();
    let unit_state = state.clone();
    let owned = (
        copy.source.0.to_string(),
        copy.source.1.to_string(),
        copy.bucket.to_string(),
        copy.key.to_string(),
        copy.source_head.clone(),
        copy.precondition.clone(),
    );
    let (content_type, user_metadata) = (copy.content_type, copy.user_metadata);
    let inner = copy.commit.clone();
    let permit = copy.permit.clone();
    // Read, lock, copy and event are one unit (see `store_client_write`);
    // the copy reads its source before it takes the lock.
    crate::transfer::detached_commit(copy.commit, None, move |_ticket| {
        async move {
            let (sb, sk, db, dk, head, precondition) = owned;
            let result = crate::transfer::client_delta_copy(
                &engine,
                (&permit, &precondition),
                (&sb, &sk),
                (&db, &dk),
                &head,
                content_type,
                user_metadata,
                &inner,
            )
            .await
            .map_err(crate::transfer::ClientCopyError::into_s3_error)?;
            if let Some(result) = &result {
                object_created(&unit_state, &db, &dk, size, result).await;
            }
            Ok::<_, S3Error>(result)
        }
        .boxed()
    })
    .await
}

/// [`store_client_write`] of a CopyObject of a passthrough source into a
/// key that stores it as it is: the same quota gate, write lock,
/// preconditions and event, but the backend copies the stored file
/// ([`crate::deltaglider::DynEngine::copy_passthrough_within`]); no byte
/// passes through the proxy. `Ok(None)`: the backend cannot copy it
/// (another backend or key, no CopyObject on the provider); the caller
/// copies through [`store_client_write`], after this lock is released.
pub(crate) async fn store_client_server_copy(
    state: &Arc<AppState>,
    copy: ClientStoredCopy<'_>,
) -> Result<Option<crate::types::StoreResult>, S3Error> {
    let size = copy.source_head.file_size;
    let engine = state.engine.load_full();
    // The destination stores the source as it is, so it tries no delta; it
    // gives the reason that a store of the same content gives.
    let passthrough_reason =
        engine.write_decline_reason(copy.bucket, copy.key, &copy.user_metadata, size);
    let Some(metadata) = crate::transfer::destination_metadata(
        copy.source_head,
        crate::types::ObjectKey::parse(copy.bucket, copy.key)
            .filename
            .as_str(),
        crate::transfer::DestinationFields {
            content_type: copy.content_type,
            user_metadata: copy.user_metadata,
            multipart_etag: None,
            passthrough_reason,
        },
    ) else {
        return Ok(None);
    };
    copy.permit
        .reserve_bytes(state, copy.bucket, copy.key, size)
        .await?;
    let result = {
        let guard = engine
            .lock_and_check(
                copy.permit,
                copy.bucket,
                copy.key,
                copy.precondition,
                crate::types::WriteOrigin::Client,
            )
            .await?;
        let guard = Arc::new(guard);
        let (engine, lock) = (engine.clone(), guard.clone());
        let (src, dst) = (
            (copy.source.0.to_string(), copy.source.1.to_string()),
            (copy.bucket.to_string(), copy.key.to_string()),
        );
        let head = copy.source_head.clone();
        let unit_state = state.clone();
        crate::transfer::detached_commit(copy.commit, None, move |ticket| {
            async move {
                let copied = engine
                    .copy_passthrough_within(
                        &ticket,
                        &lock,
                        (&src.0, &src.1),
                        (&dst.0, &dst.1),
                        &head,
                        metadata,
                        None,
                    )
                    .await;
                // The copy and its event are one unit (see `store_client_write`).
                if let Ok(Some(result)) = &copied {
                    object_created(&unit_state, &dst.0, &dst.1, size, result).await;
                }
                copied
            }
            .boxed()
        })
        .await
        .map_err(|e| match e {
            crate::deltaglider::EngineError::Storage(StorageError::PreconditionFailed(_)) => {
                S3Error::copy_source_changed()
            }
            e => e.into(),
        })?
    };
    Ok(result)
}

/// The `ObjectCreated` event of a client write.
async fn object_created(
    state: &Arc<AppState>,
    bucket: &str,
    key: &str,
    content_length: u64,
    result: &crate::types::StoreResult,
) {
    enqueue_object_event(
        state,
        object_created_event(bucket, key, content_length, result),
    )
    .await;
}

/// The admission of a client multipart completion, the multipart half of
/// [`store_client_write`]: the quota gate, then the object's write lock
/// with the preconditions (`If-None-Match: *` is create-only). The caller
/// holds the lock until the store ends, then calls
/// [`store_client_multipart_commit`].
pub(crate) async fn store_client_multipart_admit(
    state: &Arc<AppState>,
    permit: &crate::maintenance::gate::Admitted,
    bucket: &str,
    key: &str,
    total_size: u64,
    precondition: &crate::deltaglider::Precondition,
) -> Result<crate::deltaglider::ObjectWriteGuard, S3Error> {
    permit.reserve_bytes(state, bucket, key, total_size).await?;
    Ok(state
        .engine
        .load()
        .lock_and_check(
            permit,
            bucket,
            key,
            precondition,
            crate::types::WriteOrigin::Client,
        )
        .await?)
}

/// After a client multipart completion stored: the `ObjectCreated` event,
/// with the same payload as [`store_client_write`].
pub(crate) async fn store_client_multipart_commit(
    state: &Arc<AppState>,
    bucket: &str,
    key: &str,
    result: &crate::types::StoreResult,
) {
    enqueue_object_event(
        state,
        object_created_event(bucket, key, result.metadata.file_size, result),
    )
    .await;
}

/// THE `ObjectCreated` event of a client write (whole body or multipart).
fn object_created_event(
    bucket: &str,
    key: &str,
    content_length: u64,
    result: &crate::types::StoreResult,
) -> NewEvent {
    NewEvent::new(
        crate::event_outbox::EventKind::ObjectCreated,
        bucket,
        key,
        crate::event_outbox::EventSource::S3Api,
        crate::replication::current_unix_seconds(),
        serde_json::json!({
            "content_length": content_length,
            "storage_type": result.metadata.storage_info.label(),
            "etag": result.metadata.etag(),
        }),
    )
}

/// THE admission of a client write that FREES space or stores no bytes
/// (DeleteObject, DeleteObjects, DeleteBucket): every gate of
/// [`crate::maintenance::gate::verdict`] but the disk. Among them: a bucket
/// marked `replication_target_only` refuses all client writes with 403 so
/// replication remains the single writer, and a bucket that encrypts with
/// the proxy on a backend without proven atomic writes (N2) is read-only
/// (403; before the backend's first verdict 503 SlowDown, retried).
pub(crate) async fn check_client_write_allowed(
    state: &Arc<AppState>,
    bucket: &str,
) -> Result<crate::maintenance::gate::Admitted, S3Error> {
    admit_client(
        state,
        bucket,
        crate::maintenance::gate::WriteKind::FreesSpace,
    )
    .await
}

async fn admit_client(
    state: &Arc<AppState>,
    bucket: &str,
    kind: crate::maintenance::gate::WriteKind,
) -> Result<crate::maintenance::gate::Admitted, S3Error> {
    if kind == crate::maintenance::gate::WriteKind::Store {
        reserved_name_refusal(state, bucket).await?;
    }
    state
        .admit(crate::maintenance::gate::Writer::Client, &[(bucket, kind)])
        .await
        .map_err(|refusal| refusal.to_s3_error())
}

/// A write that stores bytes under a name that another bucket lists in
/// `previous_locations`: refused with a final 409, before any body or part
/// is sent. The wrapper refuses the same write again (second layer). The
/// check reads the config only: the router asks every backend with a proxy
/// key, whichever backend stores the bucket.
pub(crate) async fn reserved_name_refusal(
    state: &Arc<AppState>,
    bucket: &str,
) -> Result<(), S3Error> {
    match state.engine.load().reserved_name(bucket).await {
        Some(why) => Err(S3Error::Gated {
            reason: "reserved-name",
            error: Box::new(S3Error::InvalidBucketState(why)),
        }),
        None => Ok(()),
    }
}

/// The key rule of a client write (`WriteOrigin::Client`), asked before the
/// body is read, so a refused key costs no upload. The store asks it again at
/// the write gate. A folder-marker key passes: only the store judges its body.
pub(crate) fn check_client_key(bucket: &str, key: &str) -> Result<(), S3Error> {
    crate::types::ObjectKey::parse(bucket, key)
        .validate_ingest(crate::types::WriteOrigin::Client)
        .map_err(|e| crate::deltaglider::EngineError::KeyRefused(e.to_string()).into())
}

/// [`check_client_write_allowed`] for a request that STORES bytes (PutObject,
/// CopyObject, UploadPartCopy, CreateMultipartUpload, UploadPart,
/// CompleteMultipartUpload, form POST): it also refuses while the disk of
/// the filesystem backend that holds the bucket is at level critical
/// (`disk_watch`), with `S3Error::UploadsPaused`. A delete never asks it.
pub(crate) async fn check_client_store_allowed(
    state: &Arc<AppState>,
    bucket: &str,
) -> Result<crate::maintenance::gate::Admitted, S3Error> {
    admit_client(state, bucket, crate::maintenance::gate::WriteKind::Store).await
}

/// What the quota gate saw when it let a write through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum QuotaVerdict {
    /// The bucket has no quota.
    Unlimited,
    /// The write was judged against a known usage of the bucket.
    Measured,
    /// The usage of the bucket is not known yet (no scan result, no
    /// scanned counter row): the write was let through, and a scan started.
    Optimistic,
}

/// Whether a client write runs the quota gate again on its exact size,
/// after its body was read. The contract is that the first write to a
/// bucket whose usage is not known yet is optimistic. The gate before the
/// body starts the usage scan, and that scan can finish while the body
/// uploads. A second gate that saw it would refuse the write after the
/// client sent every byte. So a write that the early gate let through
/// optimistically is not judged again. `None`: no gate ran before the
/// body, so the exact gate is the only one.
pub(crate) fn exact_quota_check_after_body(early: Option<QuotaVerdict>) -> bool {
    !matches!(early, Some(QuotaVerdict::Optimistic))
}

/// Why the quota gate stopped a write: its verdict, or a backend that did not answer
/// (throttle, 5xx, timeout), which is no verdict.
#[derive(Debug)]
pub(crate) enum QuotaStop {
    Refused(S3Error),
    Unanswered(crate::deltaglider::EngineError),
}

impl From<QuotaStop> for S3Error {
    fn from(stop: QuotaStop) -> Self {
        match stop {
            QuotaStop::Refused(e) => e,
            QuotaStop::Unanswered(e) => e.into(),
        }
    }
}

/// Pre-write quota gate of a write of `key`. Returns `Err` when the write
/// would push the bucket past its `quota_bytes` policy, or when quota is
/// set to 0 (the "freeze the bucket" override). "Used" is [`quota_used`].
/// An overwrite replaces the stored bytes of the object it replaces, so a
/// write that the gate refuses as a new object is judged again with the
/// prior object's stored size netted out. Only that refusal pays the HEAD
/// of the prior object. Before, an overwrite at the limit was refused even
/// when it added nothing.
pub(crate) async fn check_quota_for_write(
    state: &Arc<AppState>,
    bucket: &str,
    key: &str,
    incoming_bytes: u64,
) -> Result<QuotaVerdict, QuotaStop> {
    let engine = state.engine.load();
    let Some(quota) = engine.bucket_policy_registry().quota_bytes(bucket) else {
        return Ok(QuotaVerdict::Unlimited);
    };
    let used = quota_used(state, bucket);
    let Err(reason) = quota_decision(quota, used, incoming_bytes) else {
        return Ok(match used {
            Some(_) => QuotaVerdict::Measured,
            None => QuotaVerdict::Optimistic,
        });
    };
    if quota == 0 {
        // Frozen: no overwrite gets through either.
        return Err(QuotaStop::Refused(S3Error::AccessDeniedReason(reason)));
    }
    let prior_stored = match engine.head(bucket, key).await {
        Ok(meta) => crate::census::usage_delta_for(&meta, 1).2.max(0) as u64,
        // The backend did not answer: not a verdict on the quota.
        Err(e) if crate::transfer::CopyClass::of_engine(&e).backend_unanswered() => {
            return Err(QuotaStop::Unanswered(e));
        }
        // Absent, or unknown: judged as a new object.
        Err(_) => 0,
    };
    if prior_stored > 0
        && quota_decision(
            quota,
            used.map(|u| u.saturating_sub(prior_stored)),
            incoming_bytes,
        )
        .is_ok()
    {
        return Ok(QuotaVerdict::Measured);
    }
    Err(QuotaStop::Refused(S3Error::AccessDeniedReason(reason)))
}

/// The STORED bytes a quota check counts (delta baselines included; the
/// LOGICAL size is the wrong figure for a storage quota), by THE rule
/// `census::quota_used_from`. When the census row is not trusted, the
/// check asks for a whole-bucket `scan` job (at most once per
/// `DGP_USAGE_CACHE_TTL_SECS`); the write never waits for it. No census
/// (no jobs DB): the write is let through.
fn quota_used(state: &Arc<AppState>, bucket: &str) -> Option<u64> {
    let census = state.census.as_ref()?;
    let ttl = crate::config::tuning::current().usage_cache_ttl_secs;
    let q = census.quota_used(bucket, crate::replication::current_unix_seconds(), ttl);
    let every = std::time::Duration::from_secs(ttl.clamp(1, 60) as u64);
    if q.wants_scan && census.quota_scan_due(bucket, std::time::Instant::now(), every) {
        crate::api::admin::bucket_scan::request_quota_scan(state, bucket);
    }
    q.used
}

/// 1024-based, so IEC labels: the quota field in the admin GUI says GiB.
fn human_bytes(b: u64) -> String {
    const MIB: u64 = 1024 * 1024;
    if b >= 1024 * MIB {
        format!("{:.1} GiB", b as f64 / (1024 * MIB) as f64)
    } else if b >= MIB {
        format!("{:.1} MiB", b as f64 / MIB as f64)
    } else {
        format!("{} KiB", b.div_ceil(1024))
    }
}

/// Pure quota verdict. `Err` carries the operator-facing reason; the caller
/// maps it to 403 AccessDenied (the documented status — it used to be a 500
/// InternalError, which S3 SDKs retry as a server fault).
pub(crate) fn quota_decision(quota: u64, used: Option<u64>, incoming: u64) -> Result<(), String> {
    if quota == 0 {
        return Err("Bucket is frozen (quota = 0)".into());
    }
    match used {
        // Say why THIS write fails: "24 MB used of 25 MB" alone reads as
        // if there were still room.
        Some(used) if used.saturating_add(incoming) > quota => Err(format!(
            "Bucket quota exceeded: {} used + {} upload > {} limit",
            human_bytes(used),
            human_bytes(incoming),
            human_bytes(quota),
        )),
        _ => Ok(()),
    }
}

/// S3's limit on user-defined metadata: the UTF-8 bytes of every
/// `x-amz-meta-*` key (without the prefix) and value, summed.
pub(crate) const USER_METADATA_MAX_BYTES: usize = 2048;

/// THE client message for user metadata over the limit (PUT, copy, multipart,
/// form POST), sent with the S3 code `MetadataTooLarge`.
pub(crate) fn user_metadata_too_large_message(size: usize) -> String {
    format!("user metadata is {size} bytes; the limit is {USER_METADATA_MAX_BYTES} bytes")
}

/// Pure metadata-size verdict for every client write that carries user
/// metadata (PUT, CreateMultipartUpload, CopyObject REPLACE, form POST).
/// Oversized metadata used to reach storage and fail there: 500 on S3
/// (header too large) and ENOSPC ("disk full") from xattrs on the
/// filesystem backend (review C8). `Err` carries the measured size.
pub(crate) fn user_metadata_size_check(
    metadata: &std::collections::HashMap<String, String>,
) -> Result<(), usize> {
    let size: usize = metadata.iter().map(|(k, v)| k.len() + v.len()).sum();
    if size > USER_METADATA_MAX_BYTES {
        Err(size)
    } else {
        Ok(())
    }
}

/// Pure verdict: can every GET and HEAD of the object send these values
/// back as response headers? A PutObject reads them from request headers,
/// so they are valid there by construction. A form POST reads them from
/// form fields, which can hold any text: a metadata name with a space or a
/// `Content-Type` with CR/LF was stored, and then every GET and HEAD of the
/// object failed with 500 because s3s could not build the header. A
/// metadata VALUE needs no check, because s3s RFC 2047-encodes any value
/// that is not a safe header value. `Err` names the bad field.
pub(crate) fn stored_header_fields_check(
    metadata: &std::collections::HashMap<String, String>,
    content_type: Option<&str>,
) -> Result<(), String> {
    for name in metadata.keys() {
        let header = format!("x-amz-meta-{name}");
        if axum::http::HeaderName::from_bytes(header.as_bytes()).is_err() {
            return Err(format!("'{header}' is not a valid HTTP header name"));
        }
    }
    // ASCII only, like PutObject: s3s reads a request header with
    // `to_str`, which refuses other bytes.
    if let Some(value) = content_type {
        if !value.is_ascii() || axum::http::HeaderValue::from_str(value).is_err() {
            return Err("Content-Type is not a valid HTTP header value".to_string());
        }
    }
    Ok(())
}

#[cfg(test)]
mod stored_header_fields_tests {
    use super::stored_header_fields_check;
    use std::collections::HashMap;

    fn meta(name: &str) -> HashMap<String, String> {
        HashMap::from([(name.to_string(), "v".to_string())])
    }

    #[test]
    fn names_must_be_header_tokens() {
        for good in ["a", "build-id", "x_y.z", "a1"] {
            assert_eq!(
                stored_header_fields_check(&meta(good), None),
                Ok(()),
                "{good}"
            );
        }
        for bad in ["a b", "a\r\nb", "a:b", "a\"b", "é", "a(b)"] {
            assert!(
                stored_header_fields_check(&meta(bad), None).is_err(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn values_need_no_check() {
        let m = HashMap::from([("k".to_string(), "line\r\nbreak é".to_string())]);
        assert_eq!(stored_header_fields_check(&m, None), Ok(()));
    }

    #[test]
    fn content_type_must_be_a_header_value() {
        let none = HashMap::new();
        for good in ["text/plain", "text/plain; charset=utf-8", "a\tb"] {
            assert_eq!(
                stored_header_fields_check(&none, Some(good)),
                Ok(()),
                "{good}"
            );
        }
        for bad in ["text/plain\r\nX-Evil: 1", "a\nb", "a\0b", "tëxt/plain"] {
            assert!(
                stored_header_fields_check(&none, Some(bad)).is_err(),
                "{bad:?}"
            );
        }
    }
}

#[cfg(test)]
mod metadata_size_tests {
    use super::{user_metadata_size_check, USER_METADATA_MAX_BYTES};
    use std::collections::HashMap;

    #[test]
    fn limit_counts_keys_and_values() {
        let at_limit = HashMap::from([("k".to_string(), "v".repeat(USER_METADATA_MAX_BYTES - 1))]);
        assert_eq!(user_metadata_size_check(&at_limit), Ok(()));
        let over = HashMap::from([("kk".to_string(), "v".repeat(USER_METADATA_MAX_BYTES - 1))]);
        assert_eq!(
            user_metadata_size_check(&over),
            Err(USER_METADATA_MAX_BYTES + 1)
        );
        assert_eq!(user_metadata_size_check(&HashMap::new()), Ok(()));
    }
}

#[cfg(test)]
mod quota_tests {
    use super::{exact_quota_check_after_body, quota_decision, QuotaVerdict};

    /// The first write to a bucket whose usage is unknown stays optimistic
    /// to the end: the gate after the body runs only when the gate before
    /// it judged a known usage, found no quota, or did not run.
    #[test]
    fn an_optimistic_early_gate_skips_the_exact_gate() {
        for (early, want) in [
            (None, true),
            (Some(QuotaVerdict::Unlimited), true),
            (Some(QuotaVerdict::Measured), true),
            (Some(QuotaVerdict::Optimistic), false),
        ] {
            assert_eq!(exact_quota_check_after_body(early), want, "{early:?}");
        }
    }

    #[test]
    fn frozen_bucket_rejects_everything() {
        assert!(quota_decision(0, None, 0).is_err());
        assert!(quota_decision(0, Some(0), 1).is_err());
    }

    #[test]
    fn cold_usage_is_optimistic() {
        assert!(quota_decision(1, None, 10_000).is_ok());
    }

    #[test]
    fn enforces_against_used_plus_incoming() {
        assert!(
            quota_decision(100, Some(50), 50).is_ok(),
            "exactly at the limit is allowed"
        );
        let e = quota_decision(100, Some(50), 51).unwrap_err();
        assert!(e.starts_with("Bucket quota exceeded"), "{e}");
        let mib = 1024 * 1024;
        assert_eq!(
            quota_decision(25 * mib, Some(24 * mib), 3 * mib).unwrap_err(),
            "Bucket quota exceeded: 24.0 MiB used + 3.0 MiB upload > 25.0 MiB limit"
        );
        assert!(
            quota_decision(100, Some(u64::MAX), 1).is_err(),
            "saturating, never wraps"
        );
    }

    #[test]
    fn quota_message_units_are_iec() {
        // The sizes are 1024-based, so the labels are KiB/MiB/GiB.
        let gib = 1024 * 1024 * 1024;
        assert_eq!(
            quota_decision(10 * gib, Some(10 * gib), 1000).unwrap_err(),
            "Bucket quota exceeded: 10.0 GiB used + 1 KiB upload > 10.0 GiB limit"
        );
    }
}

/// The quota gate and the outbox enqueue against a real engine, counter and
/// jobs DB.
#[cfg(test)]
mod write_path_tests {
    use super::*;
    use crate::census::Census;
    use crate::deltaglider::savings::SavingsTotals;
    use crate::storage::{DynStorageBackend, FilesystemBackend, StorageBackendExt};
    use crate::types::FileMetadata;
    use std::time::Duration;

    struct Fixture {
        _tmp: tempfile::TempDir,
        state: Arc<AppState>,
        usage: Arc<Census>,
        /// The same storage as the engine's, for out-of-band writes.
        raw: FilesystemBackend,
    }

    async fn fixture(quota: u64) -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = crate::config::Config::default();
        config.buckets.insert(
            "b".into(),
            crate::bucket_policy::BucketPolicyConfig {
                quota_bytes: Some(quota),
                ..Default::default()
            },
        );
        let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(
            FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
                .await
                .unwrap(),
        );
        let usage = Arc::new(Census::in_memory().unwrap());
        let engine = crate::deltaglider::DeltaGliderEngine::new_with_backend(
            Arc::new(backend),
            &config,
            None,
        )
        .with_census(Some(usage.clone()));
        engine.create_bucket("b").await.unwrap();
        let mut state = Arc::try_unwrap(AppState::for_tests(engine)).ok().unwrap();
        state.census = Some(usage.clone());
        state.jobs_db = Some(Arc::new(tokio::sync::Mutex::new(
            crate::config_db::JobsDb::in_memory("pw").unwrap(),
        )));
        let raw = FilesystemBackend::new(crate::storage::marked_root(tmp.path()))
            .await
            .unwrap();
        Fixture {
            _tmp: tmp,
            state: Arc::new(state),
            usage,
            raw,
        }
    }

    async fn put(state: &Arc<AppState>, key: &str, size: usize) -> Result<(), S3Error> {
        let data = vec![7u8; size];
        store_client_write(
            state,
            ClientWrite {
                permit: crate::maintenance::gate::Admitted::for_test(),
                bucket: "b",
                key,
                body: crate::deltaglider::ingest::IngestedBody::hashed_from_bytes(
                    bytes::Bytes::from(data),
                ),
                content_type: None,
                user_metadata: Default::default(),
                precondition: &crate::deltaglider::Precondition::none(),
                early_quota: None,
                commit: crate::maintenance::gate::Counted::for_test(),
            },
        )
        .await
        .map(|_| ())
    }

    /// Data that the counter never saw (a bucket adopted in place, data from
    /// before the counter) is not in a never-scanned row. Trusting that row
    /// let the bucket grow past its quota by the whole adopted size.
    #[tokio::test]
    async fn a_never_scanned_counter_is_not_trusted_for_quota() {
        let f = fixture(100).await;
        let meta = FileMetadata::new_passthrough(
            "old.jpg".into(),
            "0".repeat(64),
            "0".repeat(32),
            90,
            None,
        );
        f.raw
            .put_passthrough(
                "b",
                "",
                "old.jpg",
                bytes::Bytes::copy_from_slice(&[0u8; 90]),
                &meta,
            )
            .await
            .unwrap();
        put(&f.state, "a.jpg", 20)
            .await
            .expect("no usage known yet");
        // The quota check queued a whole-bucket scan job; the worker runs it.
        let db = f.state.jobs_db.clone().unwrap();
        let job = crate::test_wait::some_async("a usage scan", || async {
            db.lock()
                .await
                .jobs()
                .oneoff_latest_by(crate::jobs::Kind::Scan, "totals:b", true)
                .unwrap()
        })
        .await;
        assert_eq!(job.origin, "quota");
        let spec = crate::census::scan::MeasureSpec {
            bucket: "b",
            prefix: "",
            quiet_only: true,
            repeat_wait: Duration::from_millis(20),
            run_id: job.id,
        };
        crate::census::scan::measure(&f.state, &spec, |_, _| {})
            .await
            .unwrap();
        assert!(
            put(&f.state, "c.jpg", 20).await.is_err(),
            "the never-scanned counter (20 B) hid the 90 B the counter never saw"
        );
    }

    /// An overwrite nets the size of the object it replaces: at the limit,
    /// replacing 10 B with 10 B changes nothing and is allowed.
    #[tokio::test]
    async fn an_overwrite_at_the_quota_nets_the_prior_size() {
        let f = fixture(100).await;
        put(&f.state, "k.jpg", 10).await.unwrap();
        put(&f.state, "big.jpg", 90).await.unwrap();
        // A Rescan: the counter row is ground truth now.
        let engine = f.state.engine.load();
        let mut totals = SavingsTotals::default();
        for k in ["k.jpg", "big.jpg"] {
            totals.accumulate(&engine.head("b", k).await.unwrap());
        }
        f.usage
            .overwrite_from_scan(f.usage.begin_scan("b"), &totals, 1)
            .unwrap();
        assert!(
            put(&f.state, "k.jpg", 10).await.is_ok(),
            "an overwrite that adds nothing was refused"
        );
        assert!(put(&f.state, "k.jpg", 11).await.is_err(), "net +1 B");
        assert!(put(&f.state, "new.jpg", 1).await.is_err(), "a new object");
    }

    fn event(key: &str) -> NewEvent {
        NewEvent::new(
            crate::event_outbox::EventKind::ObjectCreated,
            "b",
            key,
            crate::event_outbox::EventSource::S3Api,
            1,
            serde_json::json!({}),
        )
    }

    async fn outbox_keys(state: &Arc<AppState>) -> Vec<String> {
        let db = state.jobs_db.as_ref().unwrap().lock().await;
        db.event_outbox_since(0, 100)
            .unwrap()
            .into_iter()
            .map(|r| r.key)
            .collect()
    }

    /// A client PUT/DELETE never waits for the jobs DB mutex: a long holder
    /// (a parity verify, the sync snapshot) used to stall every write
    /// request on its event append. The events still land, in order.
    #[tokio::test]
    async fn an_object_event_never_waits_for_the_jobs_db() {
        let f = fixture(u64::MAX).await;
        let db = f.state.jobs_db.clone().unwrap();
        let held = db.lock().await;
        // The mutex stays held: an append that waits for it never ends, so
        // the bound only tells "never" from "eventually".
        for key in ["a.zip", "b.zip"] {
            tokio::time::timeout(
                Duration::from_secs(10),
                enqueue_object_events(&f.state, &[event(key)]),
            )
            .await
            .expect("the event append waited for the jobs DB mutex");
        }
        drop(held);
        crate::test_wait::until_async("the queued events landed", || async {
            outbox_keys(&f.state).await.len() >= 2
        })
        .await;
        // A later event lands after the queued ones.
        enqueue_object_events(&f.state, &[event("c.zip")]).await;
        crate::event_outbox::flush_appends(&db).await;
        assert_eq!(outbox_keys(&f.state).await, ["a.zip", "b.zip", "c.zip"]);
    }
}

/// A client write whose request is dropped while the backend write is in
/// flight: the write lands in its own task, and so does its event (D1, #171).
#[cfg(test)]
mod dropped_write_tests {
    use super::*;
    use crate::deltaglider::store_deltas;
    use crate::storage::FakeS3;
    use std::time::Duration;

    async fn state() -> (Arc<AppState>, Arc<FakeS3>) {
        let (engine, fake) = crate::deltaglider::s3_engine().await;
        let mut state = Arc::try_unwrap(AppState::for_tests(engine)).ok().unwrap();
        state.jobs_db = Some(Arc::new(tokio::sync::Mutex::new(
            crate::config_db::JobsDb::in_memory("dw").unwrap(),
        )));
        (Arc::new(state), fake)
    }

    fn counted() -> crate::maintenance::gate::Counted {
        let gate = Arc::new(crate::maintenance::gate::WriteGate::new());
        crate::maintenance::gate::Counted::By(Arc::new(gate.begin_write("b").commit_count()))
    }

    async fn events(state: &Arc<AppState>) -> i64 {
        let db = state.jobs_db.as_ref().unwrap();
        crate::event_outbox::flush_appends(db).await;
        let n = db.lock().await.event_outbox_count(None).unwrap();
        n
    }

    /// The object exists and exactly one event is stored, a while after the cut.
    async fn lands_with_one_event(state: &Arc<AppState>, key: &str) {
        crate::test_wait::until_async(
            &format!("{key}: the write and its event survived the dropped request"),
            || async {
                state.engine.load().head("b", key).await.is_ok() && events(state).await > 0
            },
        )
        .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(events(state).await, 1, "{key}: exactly one event");
    }

    #[tokio::test]
    async fn a_dropped_put_still_has_its_event() {
        let (state, fake) = state().await;
        fake.set_put_delay_ms(300);
        let body = crate::deltaglider::ingest::IngestedBody::hashed_from_bytes(bytes::Bytes::from(
            vec![7u8; 1000],
        ));
        let precondition = crate::deltaglider::Precondition::none();
        let write = store_client_write(
            &state,
            ClientWrite {
                permit: crate::maintenance::gate::Admitted::for_test(),
                bucket: "b",
                key: "pics/a.jpg",
                body,
                content_type: None,
                user_metadata: Default::default(),
                precondition: &precondition,
                early_quota: None,
                commit: counted(),
            },
        );
        assert!(
            fake.cut_at(write, |r| r.starts_with("PUT /b/pics/a.jpg"))
                .await
        );
        lands_with_one_event(&state, "pics/a.jpg").await;
    }

    #[tokio::test]
    async fn a_put_that_is_not_dropped_has_one_event() {
        let (state, _fake) = state().await;
        let body = crate::deltaglider::ingest::IngestedBody::hashed_from_bytes(bytes::Bytes::from(
            vec![7u8; 1000],
        ));
        store_client_write(
            &state,
            ClientWrite {
                permit: crate::maintenance::gate::Admitted::for_test(),
                bucket: "b",
                key: "pics/a.jpg",
                body,
                content_type: None,
                user_metadata: Default::default(),
                precondition: &crate::deltaglider::Precondition::none(),
                early_quota: None,
                commit: counted(),
            },
        )
        .await
        .unwrap();
        lands_with_one_event(&state, "pics/a.jpg").await;
    }

    #[tokio::test]
    async fn a_dropped_delta_copy_still_has_its_event() {
        let (state, fake) = state().await;
        let keys = store_deltas(&state.engine.load(), "run", 2).await;
        let head = state.engine.load().head("b", &keys[0]).await.unwrap();
        let before = events(&state).await;
        fake.set_put_delay_ms(300);
        let precondition = crate::deltaglider::Precondition::none();
        let copy = store_client_delta_copy(
            &state,
            ClientStoredCopy {
                permit: crate::maintenance::gate::Admitted::for_test(),
                source: ("b", &keys[0]),
                bucket: "b",
                key: "run/copy.zip",
                source_head: &head,
                content_type: None,
                user_metadata: Default::default(),
                precondition: &precondition,
                commit: counted(),
            },
        );
        assert!(fake.cut_at(copy, |r| r.starts_with("PUT /b/")).await);
        crate::test_wait::until_async("the copy and its event", || async {
            state.engine.load().head("b", "run/copy.zip").await.is_ok()
                && events(&state).await != before
        })
        .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(events(&state).await, before + 1, "exactly one event");
    }

    #[tokio::test]
    async fn a_dropped_server_copy_still_has_its_event() {
        let (state, fake) = state().await;
        let engine = state.engine.load_full();
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "pics/a.jpg",
                &[9u8; 2000],
                None,
                Default::default(),
            )
            .await
            .unwrap();
        let head = engine.head("b", "pics/a.jpg").await.unwrap();
        let before = events(&state).await;
        fake.set_put_delay_ms(300);
        let precondition = crate::deltaglider::Precondition::none();
        let copy = store_client_server_copy(
            &state,
            ClientStoredCopy {
                permit: crate::maintenance::gate::Admitted::for_test(),
                source: ("b", "pics/a.jpg"),
                bucket: "b",
                key: "pics/b.jpg",
                source_head: &head,
                content_type: None,
                user_metadata: Default::default(),
                precondition: &precondition,
                commit: counted(),
            },
        );
        assert!(
            fake.cut_at(copy, |r| r.starts_with("PUT /b/pics/b.jpg"))
                .await
        );
        crate::test_wait::until_async("the copy and its event", || async {
            engine.head("b", "pics/b.jpg").await.is_ok() && events(&state).await != before
        })
        .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(events(&state).await, before + 1, "exactly one event");
    }
}
