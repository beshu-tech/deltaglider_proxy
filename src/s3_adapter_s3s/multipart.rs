// SPDX-License-Identifier: BUSL-1.1

//! Multipart upload verbs: create, upload part, abort, list parts, list
//! uploads, and the CompleteMultipartUpload pipeline.

use super::*;

pub(super) async fn create_multipart_upload(
    svc: &DeltaGliderS3Service,
    req: s3s::S3Request<s3s::dto::CreateMultipartUploadInput>,
) -> s3s::S3Result<s3s::S3Response<s3s::dto::CreateMultipartUploadOutput>> {
    let owner = crate::iam::principal_id(
        crate::iam::request_principal(&req.extensions).map(|u| u.as_ref()),
    );
    let input = req.input;
    check_carried("key", &input.key)?;
    // Earliest reject: refusing at create saves the client uploading the
    // parts at all (403-before-404). Quota: at Complete.
    let _permit =
        crate::api::handlers::object_helpers::check_client_store_allowed(&svc.state, &input.bucket)
            .await?;
    check_user_metadata_size_s3s(input.metadata.as_ref())?;
    // The key rule of PutObject, at create: a refused key (`.dg` segment, `//`,
    // `.delta` name, folder marker) fails here, not after all parts.
    crate::types::ObjectKey::parse(&input.bucket, &input.key)
        .validate_data_ingest(crate::types::WriteOrigin::Client)
        .map_err(|e| {
            s3s::S3Error::from(crate::api::errors::S3Error::InvalidArgument(e.to_string()))
        })?;
    crate::api::handlers::ensure_bucket_exists(&svc.state, &input.bucket).await?;
    let upload_id = svc.state.multipart.create_for(
        &owner,
        &input.bucket,
        &input.key,
        input.content_type.clone(),
        input.metadata.unwrap_or_default(),
    )?;
    Ok(s3s::S3Response::new(
        s3s::dto::CreateMultipartUploadOutput {
            bucket: Some(input.bucket),
            key: Some(input.key),
            upload_id: Some(upload_id),
            ..Default::default()
        },
    ))
}

/// S3's limit on one request body that is not a PutObject: a part
/// (UploadPart, UploadPartCopy) and the source of a CopyObject.
pub(super) const S3_MAX_SINGLE_TRANSFER_BYTES: u64 = 5 * 1024 * 1024 * 1024;

/// Pure: the largest part, S3's 5 GiB, and never above `max_object_size`
/// (no object may be larger). A part above it is `EntityTooLarge`, from
/// its declared length, before a byte is read.
pub(super) fn part_size_limit(max_object_size: u64) -> u64 {
    S3_MAX_SINGLE_TRANSFER_BYTES.min(max_object_size)
}

/// The setting that [`part_size_limit`] is.
pub(super) fn part_limit_setting(max_object_size: u64) -> crate::config::limits::SizeLimit {
    use crate::config::limits::SizeLimit;
    if max_object_size < S3_MAX_SINGLE_TRANSFER_BYTES {
        SizeLimit::MaxObjectSize
    } else {
        SizeLimit::OneTransfer
    }
}

pub(super) async fn upload_part(
    svc: &DeltaGliderS3Service,
    req: s3s::S3Request<s3s::dto::UploadPartInput>,
) -> s3s::S3Result<s3s::S3Response<s3s::dto::UploadPartOutput>> {
    let body_ctx = crate::api::body_ingest::BodyContext::of(&req);
    let input = req.input;
    // A part is bytes for a bucket: refuse at a critical disk of its backend
    // before the client sends more parts that Complete would then refuse.
    let _permit =
        crate::api::handlers::object_helpers::check_client_store_allowed(&svc.state, &input.bucket)
            .await?;
    // Cached briefly per bucket: one HeadBucket per upload, not per part.
    crate::api::handlers::ensure_bucket_exists(&svc.state, &input.bucket).await?;
    let max_object_size = svc.state.engine.load().max_object_size();
    // Review C9: the store's per-upload cap follows the live config.
    svc.state.multipart.set_max_object_size(max_object_size);
    let part_number = u32::try_from(input.part_number).unwrap_or(0);
    // The part goes straight to a spool file, read once and checked, and
    // the multipart store keeps that file as the part.
    let (body, admission) = crate::api::body_ingest::ingest_part_body(
        &svc.state,
        input.body,
        &body_ctx,
        crate::api::body_ingest::PartTarget {
            upload_id: &input.upload_id,
            bucket: &input.bucket,
            key: &input.key,
            part_number,
        },
        (
            part_size_limit(max_object_size),
            part_limit_setting(max_object_size),
        ),
        input.content_md5.as_deref(),
    )
    .await?;
    let etag = svc.state.multipart.upload_part(
        &input.upload_id,
        &input.bucket,
        &input.key,
        part_number,
        body,
        admission,
    )?;
    Ok(s3s::S3Response::new(s3s::dto::UploadPartOutput {
        e_tag: Some(parse_s3s_etag(&etag)?),
        ..Default::default()
    }))
}

pub(super) async fn abort_multipart_upload(
    svc: &DeltaGliderS3Service,
    req: s3s::S3Request<s3s::dto::AbortMultipartUploadInput>,
) -> s3s::S3Result<s3s::S3Response<s3s::dto::AbortMultipartUploadOutput>> {
    let input = req.input;
    svc.state
        .multipart
        .abort(&input.upload_id, &input.bucket, &input.key)?;
    Ok(s3s::S3Response::new(
        s3s::dto::AbortMultipartUploadOutput::default(),
    ))
}

/// Pure: an integer argument of a multipart LIST (`max-parts`,
/// `part-number-marker`, `max-uploads`), `default` when absent. A negative
/// value is 400 InvalidArgument, as on S3 and MinIO: a clamp gave the
/// client a page it did not ask for. The LIST twin is `client_max_keys`
/// (its 0 means an empty page, so it is not shared).
fn non_negative_arg(value: Option<i32>, default: i32, name: &str) -> s3s::S3Result<u32> {
    let value = value.unwrap_or(default);
    u32::try_from(value).map_err(|_| {
        s3s::s3_error!(
            InvalidArgument,
            "Argument {} must be an integer between 0 and 2147483647",
            name
        )
    })
}

pub(super) async fn list_parts(
    svc: &DeltaGliderS3Service,
    req: s3s::S3Request<s3s::dto::ListPartsInput>,
) -> s3s::S3Result<s3s::S3Response<s3s::dto::ListPartsOutput>> {
    let input = req.input;
    check_carried("key", &input.key)?;
    let max_parts = non_negative_arg(input.max_parts, 1000, "max-parts")?.clamp(1, 1000);
    let marker = non_negative_arg(input.part_number_marker, 0, "part-number-marker")?;
    let (parts, is_truncated, next_marker) = svc.state.multipart.list_parts_paginated(
        &input.upload_id,
        &input.bucket,
        &input.key,
        marker,
        max_parts,
    )?;
    let parts = parts
        .into_iter()
        .map(|p| s3s::dto::Part {
            part_number: Some(p.part_number as i32),
            e_tag: parse_s3s_etag(&p.etag).ok(),
            last_modified: Some(SystemTime::from(p.last_modified).into()),
            size: Some(i64::try_from(p.size).unwrap_or(i64::MAX)),
            ..Default::default()
        })
        .collect();
    Ok(s3s::S3Response::new(s3s::dto::ListPartsOutput {
        bucket: Some(input.bucket),
        key: Some(input.key),
        upload_id: Some(input.upload_id),
        max_parts: Some(max_parts as i32),
        part_number_marker: Some(marker as i32),
        next_part_number_marker: Some(next_marker as i32),
        is_truncated: Some(is_truncated),
        parts: Some(parts),
        ..Default::default()
    }))
}

pub(super) async fn complete_multipart_upload(
    svc: &DeltaGliderS3Service,
    req: s3s::S3Request<s3s::dto::CompleteMultipartUploadInput>,
) -> s3s::S3Result<s3s::S3Response<s3s::dto::CompleteMultipartUploadOutput>> {
    let writer = Reader::for_object(&req.extensions, &req.input.bucket, &req.input.key);
    let input = req.input;
    check_carried("key", &input.key)?;
    // Defense-in-depth: the marker can be hot-applied mid-upload, so
    // Complete (the moment bytes reach the backend) re-checks. Create and
    // UploadPart refuse a critical disk first, so only a disk that turned
    // critical DURING the upload gets here: Complete writes the assembled
    // object onto that disk, so it is refused with a retryable 503 and the
    // parts stay for the retry. It needs no new spool for the parts it holds.
    let permit =
        crate::api::handlers::object_helpers::check_client_store_allowed(&svc.state, &input.bucket)
            .await?;
    crate::api::handlers::ensure_bucket_exists(&svc.state, &input.bucket).await?;
    let requested_parts = completed_parts_to_request(input.multipart_upload.as_ref())?;
    svc.state
        .multipart
        .set_max_object_size(svc.state.engine.load().max_object_size());

    // Completion registry: exactly one request runs the store pipeline, inside
    // the request (a dropped connection stops it, the upload stays Open);
    // identical retries join the in-flight outcome or hit the tombstone.
    let begin = svc.state.multipart.begin_complete(
        &input.upload_id,
        &input.bucket,
        &input.key,
        &requested_parts,
    )?;
    let complete_response = |etag: &str,
                             stored: Option<&crate::types::StoreResult>|
     -> s3s::S3Result<
        s3s::S3Response<s3s::dto::CompleteMultipartUploadOutput>,
    > {
        let mut resp = s3s::S3Response::new(completion_output(&input.bucket, &input.key, etag)?);
        // The storage facts are known only to the request that ran the
        // store; a joined retry or a tombstone hit answers without them.
        if let Some(stored) = stored {
            add_write_fact_headers(&mut resp.headers, stored, writer);
        }
        Ok(resp)
    };
    let after = keepalive_after();
    match begin {
        crate::multipart::BeginComplete::AlreadyDone { etag } => {
            judge_joiner(&svc.state, &permit, &input, &etag).await?;
            complete_response(&etag, None)
        }
        crate::multipart::BeginComplete::Join(rx) => {
            // A retry that joins a long store waits as long as the owner
            // does, so it answers with the keepalive too.
            let (state, joined, permit) = (svc.state.clone(), input.clone(), permit.clone());
            let work = async move {
                let etag = await_completion_outcome(rx)
                    .await
                    .map_err(|failure| failure.to_s3s())?;
                judge_joiner(&state, &permit, &joined, &etag).await?;
                Ok((etag, None))
            };
            answer_in_time(
                after,
                work,
                (input.bucket.clone(), input.key.clone()),
                |etag, stored| complete_response(&etag, stored.as_ref()),
            )
            .await
        }
        crate::multipart::BeginComplete::Owner(publisher) => {
            // A first try of this upload that a drop cut after the backend
            // committed left its object at the key: confirm it, store nothing.
            let mut publisher = Some(publisher);
            if svc.state.multipart.store_was_tried(&input.upload_id) {
                if let Some(etag) = adopt_landed_completion(
                    &svc.state,
                    &permit,
                    &input,
                    &requested_parts,
                    &mut publisher,
                    &req.extensions,
                )
                .await
                {
                    return complete_response(&etag, None);
                }
            }
            let publisher = publisher.expect("the publisher is kept unless the object was adopted");
            // Admission (quota) + routing decisions run ONLY for the owner: a
            // tombstone/join retry must never be re-admitted — its bytes are
            // already committed, and the freeze/quota gates would wrongly
            // reject a completion that has in fact succeeded (review MAJOR 1).
            let total_parts_size: u64 = requested_parts
                .iter()
                .filter_map(|(num, _)| svc.state.multipart.get_part_size(&input.upload_id, *num))
                .sum();
            // The quota gate, then the same conditional write as PutObject
            // (If-None-Match: * is create-only), under the same per-key lock,
            // held until the store ends. Only the owner admits: a retry that
            // joins or hits the tombstone is not admitted again (see
            // `judge_joiner`: it is the success while the key still holds this
            // upload's object, else its own preconditions are judged).
            let write_lock = crate::api::handlers::object_helpers::store_client_multipart_admit(
                &svc.state,
                &permit,
                &input.bucket,
                &input.key,
                total_parts_size,
                &crate::deltaglider::Precondition {
                    if_match: input.if_match.clone(),
                    if_none_match: input.if_none_match.clone(),
                },
            )
            .await;
            // A refusal before the store (quota, precondition) is the
            // owner's answer: publish it, so a joined retry gets the same
            // status, not an internal error from the dropped publisher.
            let write_lock = match write_lock {
                Ok(lock) => lock,
                Err(refusal) => {
                    let refusal = s3s::S3Error::from(refusal);
                    publisher.publish(Err(crate::multipart::joiner_failure(Some(&refusal))));
                    return Err(refusal);
                }
            };
            let user_metadata = svc
                .state
                .multipart
                .user_metadata(&input.upload_id)
                .unwrap_or_default();
            let stores_whole = completion_stores_from_parts(
                &svc.state.engine.load(),
                &input.bucket,
                &input.key,
                &user_metadata,
                total_parts_size,
            );
            let state = svc.state.clone();
            let (bucket, key, upload_id) = (
                input.bucket.clone(),
                input.key.clone(),
                input.upload_id.clone(),
            );
            let parts = requested_parts.clone();
            // The store runs in its own task (`cancellable_until_commit`):
            // a dropped connection stops it until its first backend write,
            // and from then on it ends whole, holding the write count and
            // the key lock to its end, also after the 200 went out.
            let count = std::sync::Arc::new(
                crate::maintenance::gate::CommitCount::of_body_write(
                    svc.state.write_gate.begin_body_write(&input.bucket),
                )
                .holding(&req.extensions),
            );
            let committing = write_lock.committing_flag();
            let unit = crate::transfer::cancellable_until_commit(
                count,
                committing,
                Box::pin(async move {
                    let result = run_multipart_completion(
                        &write_lock,
                        state,
                        bucket,
                        key,
                        upload_id,
                        parts,
                        stores_whole,
                    )
                    .await
                    .map_err(s3s::S3Error::from);
                    // The store ran: its failure is the upload's, whoever
                    // asks (the refusals that depend on the owner's headers
                    // or principal were judged before it, above). A joiner
                    // gets the real answer, not "ended before it finished"
                    // (`owner_gone` is for a store that did not run to its
                    // end).
                    match &result {
                        Ok((etag, _)) => publisher.publish(Ok(etag.clone())),
                        Err(e) => {
                            publisher.publish(Err(crate::multipart::CompletionFailure::of(e)))
                        }
                    }
                    result.map(|(etag, stored)| (etag, Some(stored)))
                }),
            );
            let work = async move {
                unit.await.unwrap_or_else(|| {
                    Err(s3s::S3Error::with_message(
                        s3s::S3ErrorCode::InternalError,
                        "the completion ended before it finished",
                    ))
                })
            };
            answer_in_time(
                after,
                work,
                (input.bucket.clone(), input.key.clone()),
                |etag, stored| complete_response(&etag, stored.as_ref()),
            )
            .await
        }
    }
}

/// How long a CompleteMultipartUpload runs before it answers `200` and
/// keeps the connection alive.
const COMPLETE_KEEPALIVE_AFTER_MS: u64 = 5_000;

fn keepalive_after() -> std::time::Duration {
    std::time::Duration::from_millis(
        crate::config::test_seams::test_seams()
            .complete_keepalive_after_ms
            .unwrap_or(COMPLETE_KEEPALIVE_AFTER_MS),
    )
}

/// The `200` body of a completed upload.
fn completion_output(
    bucket: &str,
    key: &str,
    etag: &str,
) -> s3s::S3Result<s3s::dto::CompleteMultipartUploadOutput> {
    Ok(s3s::dto::CompleteMultipartUploadOutput {
        bucket: Some(bucket.to_string()),
        key: Some(key.to_string()),
        e_tag: Some(parse_s3s_etag(etag)?),
        location: Some(format!("/{bucket}/{key}")),
        ..Default::default()
    })
}

/// What the store of a Complete ends in: the upload's ETag, and the
/// storage facts when this request ran the store.
type Completed = s3s::S3Result<(String, Option<crate::types::StoreResult>)>;

/// Answer a Complete the way AWS does. A store that ends within `after`
/// answers as any request does (`on_time`: the status of its own error,
/// the storage facts in the headers). A longer store answers `200` at
/// once, and s3s sends one space every 100 ms until the store ends, then
/// the result document: the success, or the error as an error document in
/// the `200` body. A client then never reaches its read timeout (the AWS CLI
/// waits 60 s) while a store of many GiB runs, and the 300 s request
/// deadline of the router no longer ends the request (it covers the
/// response headers only). The storage facts are headers, and headers are
/// out by then: a long Complete carries none.
///
/// `work` must not read a task-local (it is polled by the response body, not
/// by the request task).
async fn answer_in_time<F>(
    after: std::time::Duration,
    work: F,
    (bucket, key): (String, String),
    on_time: impl FnOnce(
        String,
        Option<crate::types::StoreResult>,
    ) -> s3s::S3Result<s3s::S3Response<s3s::dto::CompleteMultipartUploadOutput>>,
) -> s3s::S3Result<s3s::S3Response<s3s::dto::CompleteMultipartUploadOutput>>
where
    F: std::future::Future<Output = Completed> + Send + 'static,
{
    let mut work = Box::pin(work);
    match tokio::time::timeout(after, work.as_mut()).await {
        Ok(done) => {
            let (etag, stored) = done?;
            on_time(etag, stored)
        }
        Err(_) => {
            let late = async move {
                let (etag, _) = work.await.inspect_err(|e| {
                    tracing::warn!(
                        "CompleteMultipartUpload of {bucket}/{key} failed after its 200 was sent: {e}"
                    );
                })?;
                completion_output(&bucket, &key, &etag)
            };
            let mut response = s3s::S3Response::new(s3s::dto::CompleteMultipartUploadOutput {
                future: Some(Box::pin(late)),
                ..Default::default()
            });
            // The request keeps its slots until the body ends.
            response.extensions.insert(crate::api::s3_router::LateBody);
            Ok(response)
        }
    }
}

/// The object of an earlier try of THIS upload that a drop cut after the
/// backend committed: the key holds the composite ETag and names this upload
/// id in its metadata. Under the key's write lock it is confirmed as a normal
/// commit ends: the tombstone first, then the finished upload, the usage
/// recount and the `ObjectCreated` event (lost when a cut hits the queue wait:
/// delivery is at most once). Takes `publisher`; returns the ETag. Until the
/// object is confirmed a dropped request stops it; then its bookkeeping ends
/// whole in its own task.
async fn adopt_landed_completion(
    state: &Arc<AppState>,
    permit: &crate::maintenance::gate::Admitted,
    input: &s3s::dto::CompleteMultipartUploadInput,
    requested_parts: &[(u32, String)],
    publisher: &mut Option<crate::multipart::CompletionPublisher>,
    extensions: &axum::http::Extensions,
) -> Option<String> {
    let expected = state.multipart.expected_etag(
        &input.upload_id,
        &input.bucket,
        &input.key,
        requested_parts,
    )?;
    let engine = state.engine.load_full();
    let lock = engine
        .lock_object_write(
            permit,
            &input.bucket,
            &input.key,
            crate::types::WriteOrigin::Client,
        )
        .await;
    let meta = engine.head(&input.bucket, &input.key).await.ok()?;
    let own = is_own_landed_completion(&meta, &expected, &input.upload_id);
    if !own {
        return None;
    }
    // The object is confirmed: its bookkeeping ends whole in its own task,
    // holding the write count and the key lock, whatever became of the request.
    let count = Arc::new(
        crate::maintenance::gate::CommitCount::of_body_write(
            state.write_gate.begin_body_write(&input.bucket),
        )
        .holding(extensions),
    );
    let response_etag = meta.etag();
    let publisher = publisher.take();
    let (state, bucket, key, upload_id) = (
        state.clone(),
        input.bucket.clone(),
        input.key.clone(),
        input.upload_id.clone(),
    );
    crate::transfer::cancellable_until_commit(
        count,
        Arc::new(std::sync::atomic::AtomicBool::new(true)),
        Box::pin(async move {
            #[cfg(test)]
            hold_before_store::wait(&format!("adopt:{upload_id}")).await;
            let _lock = lock;
            if let Some(publisher) = publisher {
                publisher.publish(Ok(response_etag.clone()));
            }
            state.multipart.finish_upload(&upload_id);
            engine.note_unrecorded_write(&bucket);
            let result = crate::types::StoreResult::new(meta.clone(), meta.stored_size());
            crate::api::handlers::object_helpers::store_client_multipart_commit(
                &state, &bucket, &key, &result,
            )
            .await;
            response_etag
        }),
    )
    .await
}

/// Pure: does `meta` belong to an earlier try of this multipart upload? Uses
/// `content_etag()` because an opaque bucket shows the stored ETag instead.
fn is_own_landed_completion(
    meta: &crate::types::FileMetadata,
    expected_composite_etag: &str,
    upload_id: &str,
) -> bool {
    meta.content_etag().trim_matches('"') == expected_composite_etag.trim_matches('"')
        && meta
            .user_metadata
            .get(crate::multipart::UPLOAD_ID_METADATA_KEY)
            .is_some_and(|id| id == upload_id)
}

/// A request that joins a completion, or hits its tombstone, is the same
/// write as the owner's (the same upload id): a retry after a lost 200, or a
/// request that arrived while the owner ran. While the key still holds the
/// object this upload wrote (`upload_etag`), the answer is the success,
/// whatever the request's preconditions: `If-None-Match: *` of a retry is
/// satisfied by the very object that its first try created. When the key
/// holds another object, or none, the request's own preconditions are
/// judged against that (`retry_verdict`).
async fn judge_joiner(
    state: &AppState,
    permit: &crate::maintenance::gate::Admitted,
    input: &s3s::dto::CompleteMultipartUploadInput,
    upload_etag: &str,
) -> s3s::S3Result<()> {
    let has_precondition = input.if_match.is_some() || input.if_none_match.is_some();
    if !has_precondition {
        return Ok(());
    }
    let engine = state.engine.load();
    let current = engine
        .head(&input.bucket, &input.key)
        .await
        .ok()
        .map(|meta| meta.etag());
    if crate::multipart::retry_verdict(current.as_deref(), upload_etag, has_precondition)
        == crate::multipart::RetryVerdict::Success
    {
        return Ok(());
    }
    let precondition = crate::deltaglider::Precondition {
        if_match: input.if_match.clone(),
        if_none_match: input.if_none_match.clone(),
    };
    let _checked = engine
        .lock_and_check(
            permit,
            &input.bucket,
            &input.key,
            &precondition,
            crate::types::WriteOrigin::Client,
        )
        .await
        .map_err(s3s::S3Error::from)?;
    Ok(())
}

/// Whether CompleteMultipartUpload stores the parts as they are, never
/// joined into one file: the write tries no delta, or it is larger than
/// `DGP_MPU_DELTA_RECONSTRUCT_MAX_BYTES`.
pub(super) fn completion_stores_from_parts(
    engine: &crate::deltaglider::DynEngine,
    bucket: &str,
    key: &str,
    user_metadata: &std::collections::HashMap<String, String>,
    total_parts_size: u64,
) -> bool {
    !engine.write_tries_delta(bucket, key, user_metadata, total_parts_size)
        || total_parts_size > engine.tuning().mpu_reconstruct_max()
}

pub(super) async fn list_multipart_uploads(
    svc: &DeltaGliderS3Service,
    req: s3s::S3Request<s3s::dto::ListMultipartUploadsInput>,
) -> s3s::S3Result<s3s::S3Response<s3s::dto::ListMultipartUploadsOutput>> {
    let list_scope = req.extensions.get::<ListScope>().cloned();
    let rules = req
        .extensions
        .get::<crate::admission::ResourceRules>()
        .cloned();
    let input = req.input;
    crate::api::handlers::ensure_bucket_exists(&svc.state, &input.bucket).await?;
    // `max-uploads=0` lists no upload and says 0, as `max-keys=0` does.
    let max_uploads = non_negative_arg(input.max_uploads, 1000, "max-uploads")?.min(1000);
    let enc = ListKeyEncoding::of(input.encoding_type.as_ref());
    enc.check_echoes(&[
        ("prefix", input.prefix.as_deref()),
        ("delimiter", input.delimiter.as_deref()),
        ("key marker", input.key_marker.as_deref()),
    ])?;
    // A bucket-level LIST like ListObjects: a Filtered caller sees only the
    // uploads of keys it may list.
    let bucket_rules = rules.as_ref().map(|r| r.in_bucket(&input.bucket));
    let visible = |key: &str| {
        let by_policy = match &list_scope {
            Some(ListScope::Filtered { user, context }) => {
                crate::iam::permissions::user_can_see_listed_key(user, &input.bucket, key, context)
            }
            _ => true,
        };
        by_policy && bucket_rules.as_ref().is_none_or(|r| r.lists_key(key))
    };
    let (uploads, is_truncated, next_key, next_upload_id) = if max_uploads == 0 {
        (Vec::new(), false, String::new(), String::new())
    } else {
        svc.state.multipart.list_uploads_paginated(
            Some(&input.bucket),
            input.prefix.as_deref(),
            input.key_marker.as_deref().unwrap_or(""),
            input.upload_id_marker.as_deref().unwrap_or(""),
            max_uploads,
            &visible,
        )
    };
    let uploads = uploads
        .into_iter()
        .map(|u| {
            Ok(s3s::dto::MultipartUpload {
                key: Some(enc.apply("key", u.key)?),
                upload_id: Some(u.upload_id),
                initiated: Some(SystemTime::from(u.initiated).into()),
                ..Default::default()
            })
        })
        .collect::<s3s::S3Result<_>>()?;
    Ok(s3s::S3Response::new(s3s::dto::ListMultipartUploadsOutput {
        bucket: Some(input.bucket),
        delimiter: enc.apply_opt("delimiter", input.delimiter)?,
        encoding_type: input.encoding_type,
        is_truncated: Some(is_truncated),
        key_marker: enc.apply_opt("key marker", input.key_marker)?,
        max_uploads: Some(max_uploads as i32),
        next_key_marker: enc.apply_opt(
            "next key marker",
            (!next_key.is_empty()).then_some(next_key),
        )?,
        next_upload_id_marker: (!next_upload_id.is_empty()).then_some(next_upload_id),
        prefix: enc.apply_opt("prefix", input.prefix)?,
        upload_id_marker: input.upload_id_marker,
        uploads: Some(uploads),
        ..Default::default()
    }))
}

/// Await a joined completion's outcome (initial watch value is None).
pub(super) async fn await_completion_outcome(
    mut rx: tokio::sync::watch::Receiver<Option<crate::multipart::CompletionResult>>,
) -> crate::multipart::CompletionResult {
    loop {
        if let Some(result) = rx.borrow().clone() {
            return result;
        }
        if rx.changed().await.is_err() {
            return Err(crate::multipart::CompletionFailure::internal(
                "completion task dropped before publishing",
            ));
        }
    }
}

/// The CompleteMultipartUpload store pipeline. Runs inside the response body, so a
/// dropped connection drops it; the guard rolls the upload back to Open. Owns
/// finish/rollback + event emission.
/// `write_lock`: the object's write lock, held until the store ends.
pub(super) async fn run_multipart_completion(
    write_lock: &crate::deltaglider::ObjectWriteGuard,
    state: Arc<AppState>,
    bucket: String,
    key: String,
    upload_id: String,
    requested_parts: Vec<(u32, String)>,
    stores_whole: bool,
) -> Result<(String, crate::types::StoreResult), crate::api::S3Error> {
    // Deterministic chaos hook for tests: hold the store window open.
    let stall_ms = crate::config::test_seams::test_seams().complete_stall_ms;
    if stall_ms > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(stall_ms)).await;
    }
    let engine = state.engine.load();
    let completed = state
        .multipart
        .complete_parts(&upload_id, &bucket, &key, &requested_parts)?;
    let etag = completed.etag.clone();
    // Protect the relay part files from the idle-TTL sweeper while the store
    // reads them (H18): a slow remote store can exceed completing_timeout.
    let store_guard = state.multipart.store_guard(&upload_id);
    // Armed from here: a pre-commit error, panic or drop rolls the upload
    // back; once the write committed, an exit completes it instead.
    let committed = write_lock.commit_flag();
    let initial_etag = (!engine.presents_stored_etag(&bucket)).then(|| etag.clone());
    let mut completing =
        state
            .multipart
            .completing_guard(&upload_id, initial_etag, committed.clone());
    // Test seam: the parts are assembled (checked, guarded), no store ran.
    #[cfg(test)]
    hold_before_store::wait(&upload_id).await;
    let store = async {
        if stores_whole {
            engine
                .store_passthrough_relayed_parts_with_multipart_etag(
                    write_lock,
                    &bucket,
                    &key,
                    &completed.parts,
                    completed.total_size,
                    completed.content_type,
                    completed.user_metadata,
                    etag.clone(),
                )
                .await
        } else {
            // A delta candidate: the parts are joined into one spool file and
            // delta-encoded as a stream, whatever the size of the upload.
            engine
                .store_relayed_parts_delta_with_multipart_etag(
                    write_lock,
                    &bucket,
                    &key,
                    &completed.parts,
                    completed.total_size,
                    completed.content_type,
                    completed.user_metadata,
                    etag.clone(),
                )
                .await
        }
    };
    let stored = store.await;
    drop(store_guard);
    let result = match stored {
        Ok(result) => result,
        Err(e) => return Err(e.into()),
    };
    let written_etag = engine.written_etag(&bucket, &result.metadata)?;
    completing.set_etag(written_etag.clone());
    // A store that returned Ok has committed, so it noted its commit. If
    // it did not, the signal is lost and the guard would roll back a stored object.
    if !committed.load(std::sync::atomic::Ordering::SeqCst) {
        tracing::error!(
            "multipart completion of {bucket}/{key}: the store returned Ok without noting its commit"
        );
        debug_assert!(false, "the store of a Complete lost its commit signal");
    }
    #[cfg(test)]
    if panic_after_store::armed(&upload_id) {
        panic!("injected panic after the store of {upload_id}");
    }
    state.multipart.finish_upload(&upload_id);
    completing.finish();
    crate::api::handlers::object_helpers::store_client_multipart_commit(
        &state, &bucket, &key, &result,
    )
    .await;
    Ok((written_etag, result))
}

/// Test seam: hold `run_multipart_completion` after its parts are assembled
/// and before its store starts, for the uploads that name themselves here.
#[cfg(test)]
pub(super) mod hold_before_store {
    use std::sync::Arc;

    pub(in crate::s3_adapter_s3s) struct Hold {
        pub reached: std::sync::atomic::AtomicBool,
        pub go: tokio::sync::Semaphore,
    }

    static HELD: parking_lot::Mutex<Vec<(String, Arc<Hold>)>> = parking_lot::Mutex::new(Vec::new());

    pub(in crate::s3_adapter_s3s) fn arm(upload_id: &str) -> Arc<Hold> {
        let hold = Arc::new(Hold {
            reached: false.into(),
            go: tokio::sync::Semaphore::new(0),
        });
        HELD.lock().push((upload_id.to_string(), hold.clone()));
        hold
    }

    pub(super) async fn wait(upload_id: &str) {
        let hold = HELD
            .lock()
            .iter()
            .find(|(id, _)| id == upload_id)
            .map(|(_, h)| h.clone());
        if let Some(hold) = hold {
            hold.reached
                .store(true, std::sync::atomic::Ordering::SeqCst);
            let _ = hold.go.acquire().await;
        }
    }
}

/// Test seam: panic in `run_multipart_completion` right after its store
/// returned Ok, for the uploads that name themselves here.
#[cfg(test)]
pub(super) mod panic_after_store {
    static ARMED: parking_lot::Mutex<Vec<String>> = parking_lot::Mutex::new(Vec::new());
    pub(in crate::s3_adapter_s3s) fn arm(upload_id: &str) {
        ARMED.lock().push(upload_id.to_string());
    }
    pub(super) fn armed(upload_id: &str) -> bool {
        ARMED.lock().iter().any(|u| u == upload_id)
    }
}

pub(super) fn completed_parts_to_request(
    upload: Option<&s3s::dto::CompletedMultipartUpload>,
) -> s3s::S3Result<Vec<(u32, String)>> {
    let parts = upload
        .and_then(|u| u.parts.as_ref())
        .ok_or_else(|| s3s::s3_error!(InvalidPart, "missing multipart parts"))?;
    parts
        .iter()
        .map(|p| {
            let part_number = p
                .part_number
                .ok_or_else(|| s3s::s3_error!(InvalidPart, "missing part number"))?;
            let etag = p
                .e_tag
                .as_ref()
                .ok_or_else(|| s3s::s3_error!(InvalidPart, "missing part ETag"))?
                .to_http_header()
                .map_err(|_| s3s::s3_error!(InvalidPart, "invalid part ETag"))?
                .to_str()
                .map_err(|_| s3s::s3_error!(InvalidPart, "invalid part ETag"))?
                .to_string();
            Ok((part_number as u32, etag))
        })
        .collect()
}

#[cfg(test)]
pub(super) mod adapter_test_support {
    use super::*;

    /// An s3s request around `input`, as the router hands it over.
    pub(in crate::s3_adapter_s3s) fn request<T>(input: T) -> s3s::S3Request<T> {
        s3s::S3Request {
            input,
            method: axum::http::Method::PUT,
            uri: "/".parse().unwrap(),
            headers: Default::default(),
            extensions: Default::default(),
            credentials: None,
            region: None,
            service: None,
            trailing_headers: None,
        }
    }

    /// The adapter over `state`, with the default config.
    pub(in crate::s3_adapter_s3s) fn service(state: Arc<AppState>) -> DeltaGliderS3Service {
        DeltaGliderS3Service::new(
            state,
            Arc::new(tokio::sync::RwLock::new(crate::config::Config::default())),
        )
    }
}

#[cfg(test)]
mod multipart_cost_tests {
    use super::adapter_test_support::{request, service};
    use super::*;

    fn part(upload_id: &str, n: i32) -> s3s::dto::UploadPartInput {
        s3s::dto::UploadPartInput::builder()
            .bucket("b".into())
            .key("a/photo.jpg".into())
            .upload_id(upload_id.into())
            .part_number(n)
            .body(Some(s3s::dto::StreamingBlob::from(s3s::Body::from(
                vec![n as u8; 1024],
            ))))
            .build()
            .unwrap()
    }

    /// A negative `max-parts`, `part-number-marker` or `max-uploads` is
    /// 400 InvalidArgument, as on S3 and MinIO. It was clamped to 1 (or cast
    /// to a huge marker), so the client got a page it did not ask for.
    #[tokio::test]
    async fn a_negative_page_argument_is_invalid() {
        let (engine, _fake) = crate::deltaglider::s3_engine().await;
        let state = AppState::for_tests(engine);
        let svc = service(state.clone());
        let id = state
            .multipart
            .create("b", "a/photo.jpg", None, Default::default())
            .unwrap();
        let parts = |max: Option<i32>, marker: Option<i32>| {
            s3s::dto::ListPartsInput::builder()
                .bucket("b".into())
                .key("a/photo.jpg".into())
                .upload_id(id.clone())
                .max_parts(max)
                .part_number_marker(marker)
                .build()
                .unwrap()
        };
        for (max, marker) in [(Some(-1), None), (Some(i32::MIN), None), (None, Some(-1))] {
            let err = list_parts(&svc, request(parts(max, marker)))
                .await
                .expect_err("a negative argument is refused");
            assert_eq!(
                *err.code(),
                s3s::S3ErrorCode::InvalidArgument,
                "{max:?} {marker:?}"
            );
        }
        list_parts(&svc, request(parts(Some(0), Some(0))))
            .await
            .expect("zero is a valid value");
        let uploads = s3s::dto::ListMultipartUploadsInput::builder()
            .bucket("b".into())
            .max_uploads(Some(-1))
            .build()
            .unwrap();
        let err = list_multipart_uploads(&svc, request(uploads))
            .await
            .expect_err("a negative max-uploads is refused");
        assert_eq!(*err.code(), s3s::S3ErrorCode::InvalidArgument);
    }

    /// UploadPart checks its bucket with one HeadBucket per bucket per short
    /// interval: a 1,000-part upload sent 1,000.
    #[tokio::test]
    async fn upload_parts_check_their_bucket_once() {
        let (engine, fake) = crate::deltaglider::s3_engine().await;
        let state = AppState::for_tests(engine);
        let svc = service(state.clone());
        let id = state
            .multipart
            .create("b", "a/photo.jpg", None, Default::default())
            .unwrap();
        fake.clear();
        for n in 1..=3 {
            upload_part(&svc, request(part(&id, n))).await.unwrap();
        }
        let head_buckets = fake
            .requests()
            .iter()
            .filter(|r| *r == "HEAD /b/" || r.starts_with("HEAD /b/?"))
            .count();
        assert_eq!(head_buckets, 1, "{:?}", fake.requests());
    }

    /// The precondition of a Complete is the OWNER's: a retry that joined
    /// it matched on bucket, key and parts only, so it must not get the
    /// owner's 412. It gets a retryable 503, becomes the owner on its retry,
    /// and gets its own answer: a Complete without the precondition
    /// succeeds, one with the same precondition gets its own 412.
    #[tokio::test]
    async fn a_joined_complete_never_gets_the_preconditions_of_its_owner() {
        let (engine, _fake) = crate::deltaglider::s3_engine().await;
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "a/photo.jpg",
                b"already here",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        let state = AppState::for_tests(engine);
        let svc = Arc::new(service(state.clone()));
        let id = state
            .multipart
            .create("b", "a/photo.jpg", None, Default::default())
            .unwrap();
        let etag = upload_part(&svc, request(part(&id, 1)))
            .await
            .unwrap()
            .output
            .e_tag
            .unwrap();
        let input = |create_only: bool| {
            s3s::dto::CompleteMultipartUploadInput::builder()
                .bucket("b".into())
                .key("a/photo.jpg".into())
                .upload_id(id.clone())
                .if_none_match(create_only.then_some(s3s::dto::ETagCondition::Any))
                .multipart_upload(Some(s3s::dto::CompletedMultipartUpload {
                    parts: Some(vec![s3s::dto::CompletedPart {
                        part_number: Some(1),
                        e_tag: Some(etag.clone()),
                        ..Default::default()
                    }]),
                }))
                .build()
                .unwrap()
        };
        // The object's lock is held: the owner waits in its admission.
        let lock = state
            .engine
            .load()
            .lock_object_write(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "a/photo.jpg",
                crate::types::WriteOrigin::Client,
            )
            .await;
        let owner = tokio::spawn({
            let (svc, input) = (svc.clone(), input(true));
            async move { complete_multipart_upload(&svc, request(input)).await }
        });
        eventually("the owner's completion is in flight", || {
            state.multipart.completion_joiners(&id).is_some()
        })
        .await;
        let joiner = tokio::spawn({
            let (svc, input) = (svc.clone(), input(false));
            async move { complete_multipart_upload(&svc, request(input)).await }
        });
        eventually("the joiner joined", || {
            state.multipart.completion_joiners(&id) == Some(1)
        })
        .await;
        drop(lock);
        let owner = owner.await.unwrap().expect_err("the precondition refuses");
        assert_eq!(*owner.code(), s3s::S3ErrorCode::PreconditionFailed);
        let joiner = joiner
            .await
            .unwrap()
            .expect_err("the joiner is told to retry");
        assert_eq!(*joiner.code(), s3s::S3ErrorCode::SlowDown, "{joiner:?}");
        assert_eq!(
            joiner.status_code(),
            Some(axum::http::StatusCode::SERVICE_UNAVAILABLE)
        );

        // Its retry is a fresh owner: with the same precondition it gets
        // its own 412; without it, the Complete succeeds.
        let again = complete_multipart_upload(&svc, request(input(true)))
            .await
            .expect_err("the same precondition refuses again");
        assert_eq!(*again.code(), s3s::S3ErrorCode::PreconditionFailed);
        complete_multipart_upload(&svc, request(input(false)))
            .await
            .expect("without the precondition the retry completes");
    }

    /// Poll `ready` (real state, not a guess at timing) for up to 10 s.
    async fn eventually(what: &str, ready: impl Fn() -> bool) {
        crate::test_wait::until(what, ready).await;
    }

    fn complete_input(
        id: &str,
        etag: &s3s::dto::ETag,
        create_only: bool,
    ) -> s3s::dto::CompleteMultipartUploadInput {
        s3s::dto::CompleteMultipartUploadInput::builder()
            .bucket("b".into())
            .key("a/photo.jpg".into())
            .upload_id(id.into())
            .if_none_match(create_only.then_some(s3s::dto::ETagCondition::Any))
            .multipart_upload(Some(s3s::dto::CompletedMultipartUpload {
                parts: Some(vec![s3s::dto::CompletedPart {
                    part_number: Some(1),
                    e_tag: Some(etag.clone()),
                    ..Default::default()
                }]),
            }))
            .build()
            .unwrap()
    }

    /// A step after the object was written panics (injected right after the
    /// store of the Complete): the upload is completed, not open; the
    /// object was written once; a retry gets the success.
    #[tokio::test]
    async fn a_panic_after_the_commit_leaves_a_completed_upload() {
        let (engine, fake) = crate::deltaglider::s3_engine().await;
        let state = AppState::for_tests(engine);
        let svc = service(state.clone());
        let id = state
            .multipart
            .create("b", "a/photo.jpg", None, Default::default())
            .unwrap();
        let etag = upload_part(&svc, request(part(&id, 1)))
            .await
            .unwrap()
            .output
            .e_tag
            .unwrap();
        super::panic_after_store::arm(&id);
        // The panic unwinds the request (the connection ends, as in production).
        let owner = futures::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(
            complete_multipart_upload(&svc, request(complete_input(&id, &etag, false))),
        ))
        .await;
        assert!(owner.is_err(), "the owner's request panicked");

        assert_eq!(state.multipart.count_uploads(), 0, "completed, not open");
        let puts = fake
            .requests()
            .iter()
            .filter(|r| r.starts_with("PUT /b/a/photo.jpg"))
            .count();
        assert_eq!(puts, 1, "{:?}", fake.requests());
        assert!(state.engine.load().head("b", "a/photo.jpg").await.is_ok());

        let retry = complete_multipart_upload(&svc, request(complete_input(&id, &etag, false)))
            .await
            .expect("a retry gets the success");
        assert!(retry.output.e_tag.is_some());
        let puts = fake
            .requests()
            .iter()
            .filter(|r| r.starts_with("PUT /b/a/photo.jpg"))
            .count();
        assert_eq!(puts, 1, "the retry wrote nothing");
    }

    /// A Complete whose store the backend refuses with `code` (status 400),
    /// with one request that joined it: the owner's and the joiner's errors.
    async fn failed_store_and_joiner(code: &str) -> (s3s::S3Error, s3s::S3Error) {
        let (engine, fake) = crate::deltaglider::s3_engine().await;
        let state = AppState::for_tests(engine);
        let svc = Arc::new(service(state.clone()));
        let id = state
            .multipart
            .create("b", "a/photo.jpg", None, Default::default())
            .unwrap();
        let etag = upload_part(&svc, request(part(&id, 1)))
            .await
            .unwrap()
            .output
            .e_tag
            .unwrap();
        fake.fail("PUT", "a/photo.jpg", 400, code, u32::MAX);
        // The object's lock is held: the owner waits before its store, so
        // the joiner joins a store that has not run yet.
        let lock = state
            .engine
            .load()
            .lock_object_write(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "a/photo.jpg",
                crate::types::WriteOrigin::Client,
            )
            .await;
        let owner = tokio::spawn({
            let (svc, input) = (svc.clone(), complete_input(&id, &etag, false));
            async move { complete_multipart_upload(&svc, request(input)).await }
        });
        eventually("the owner's completion is in flight", || {
            state.multipart.completion_joiners(&id).is_some()
        })
        .await;
        let joiner = tokio::spawn({
            let (svc, input) = (svc.clone(), complete_input(&id, &etag, false));
            async move { complete_multipart_upload(&svc, request(input)).await }
        });
        eventually("the joiner joined", || {
            state.multipart.completion_joiners(&id) == Some(1)
        })
        .await;
        drop(lock);
        let owner = owner.await.unwrap().expect_err("the backend refuses");
        let joiner = joiner.await.unwrap().expect_err("the joiner is told");
        (owner, joiner)
    }

    /// A backend that refuses the object as too large (`EntityTooLarge`) is
    /// a 400 `EntityTooLarge` for the owner and for a request that joined
    /// its store: never the sanitised 500, never "ended before it finished".
    #[tokio::test]
    async fn a_backend_entity_too_large_is_a_400_for_the_owner_and_a_joiner() {
        let (owner, joiner) = failed_store_and_joiner("EntityTooLarge").await;
        for (who, err) in [("owner", &owner), ("joiner", &joiner)] {
            assert_eq!(
                *err.code(),
                s3s::S3ErrorCode::EntityTooLarge,
                "{who}: {err:?}"
            );
            assert_eq!(
                err.status_code()
                    .unwrap_or(axum::http::StatusCode::BAD_REQUEST),
                axum::http::StatusCode::BAD_REQUEST,
                "{who}"
            );
        }
    }

    /// The store ran and failed: a joiner gets the owner's real failure, not
    /// the retryable "ended before it finished" of a request that never ran
    /// its store (`owner_gone`).
    #[tokio::test]
    async fn a_joiner_of_a_failed_store_gets_the_owners_failure() {
        let (owner, joiner) = failed_store_and_joiner("InvalidRequest").await;
        assert_eq!(*owner.code(), s3s::S3ErrorCode::InternalError, "{owner:?}");
        assert_eq!(joiner.code(), owner.code(), "{joiner:?}");
        assert_eq!(joiner.status_code(), owner.status_code());
        assert!(
            !joiner
                .message()
                .unwrap_or_default()
                .contains("ended before it finished"),
            "{joiner:?}"
        );
    }

    /// A request for the SAME upload that joins a successful Complete is the
    /// same write: while the key holds the object this upload wrote, it gets
    /// the success (the same ETag) whatever its preconditions.
    #[tokio::test]
    async fn a_joiner_of_the_same_upload_gets_the_success_whatever_its_precondition() {
        let (engine, _fake) = crate::deltaglider::s3_engine().await;
        let state = AppState::for_tests(engine);
        let svc = Arc::new(service(state.clone()));
        let id = state
            .multipart
            .create("b", "a/photo.jpg", None, Default::default())
            .unwrap();
        let etag = upload_part(&svc, request(part(&id, 1)))
            .await
            .unwrap()
            .output
            .e_tag
            .unwrap();
        let lock = state
            .engine
            .load()
            .lock_object_write(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "a/photo.jpg",
                crate::types::WriteOrigin::Client,
            )
            .await;
        let owner = tokio::spawn({
            let (svc, input) = (svc.clone(), complete_input(&id, &etag, false));
            async move { complete_multipart_upload(&svc, request(input)).await }
        });
        eventually("the owner's completion is in flight", || {
            state.multipart.completion_joiners(&id).is_some()
        })
        .await;
        let strict = tokio::spawn({
            let (svc, input) = (svc.clone(), complete_input(&id, &etag, true));
            async move { complete_multipart_upload(&svc, request(input)).await }
        });
        let plain = tokio::spawn({
            let (svc, input) = (svc.clone(), complete_input(&id, &etag, false));
            async move { complete_multipart_upload(&svc, request(input)).await }
        });
        eventually("both joiners joined", || {
            state.multipart.completion_joiners(&id) == Some(2)
        })
        .await;
        drop(lock);
        let owner = owner.await.unwrap().expect("the owner completes");
        let strict = strict
            .await
            .unwrap()
            .expect("create-only is satisfied by this upload's own object");
        let plain = plain
            .await
            .unwrap()
            .expect("a joiner without a precondition succeeds");
        assert_eq!(strict.output.e_tag, owner.output.e_tag);
        assert_eq!(plain.output.e_tag, owner.output.e_tag);
    }

    /// The 200 of a create-only Complete is lost; the SDK retries with the
    /// same `If-None-Match: *`. The retry is the same write: the success with
    /// the same ETag. When another client replaced the key meanwhile, the
    /// retry's precondition is judged against that object: 412.
    #[tokio::test]
    async fn a_lost_200_retry_with_if_none_match_gets_the_success_until_the_key_changes() {
        let (engine, fake) = crate::deltaglider::s3_engine().await;
        let state = AppState::for_tests(engine);
        let svc = service(state.clone());
        let id = state
            .multipart
            .create("b", "a/photo.jpg", None, Default::default())
            .unwrap();
        let etag = upload_part(&svc, request(part(&id, 1)))
            .await
            .unwrap()
            .output
            .e_tag
            .unwrap();
        let first = complete_multipart_upload(&svc, request(complete_input(&id, &etag, true)))
            .await
            .expect("the create-only Complete succeeds");
        let retry = complete_multipart_upload(&svc, request(complete_input(&id, &etag, true)))
            .await
            .expect("the retry of a lost 200 gets the success");
        assert_eq!(retry.output.e_tag, first.output.e_tag);
        let puts = fake
            .requests()
            .iter()
            .filter(|r| r.starts_with("PUT /b/a/photo.jpg"))
            .count();
        assert_eq!(puts, 1, "the retry wrote nothing");

        state
            .engine
            .load()
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "a/photo.jpg",
                b"another client",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        let late = complete_multipart_upload(&svc, request(complete_input(&id, &etag, true)))
            .await
            .expect_err("the key holds another object now");
        assert_eq!(*late.code(), s3s::S3ErrorCode::PreconditionFailed);
    }

    /// One part of `key`'s new upload: the upload id and the part's ETag.
    async fn one_part(
        state: &Arc<AppState>,
        svc: &DeltaGliderS3Service,
        key: &str,
        bytes: Vec<u8>,
    ) -> (String, s3s::dto::ETag) {
        let id = state
            .multipart
            .create("b", key, None, Default::default())
            .unwrap();
        let input = s3s::dto::UploadPartInput::builder()
            .bucket("b".into())
            .key(key.into())
            .upload_id(id.clone())
            .part_number(1)
            .body(Some(s3s::dto::StreamingBlob::from(s3s::Body::from(bytes))))
            .build()
            .unwrap();
        let etag = upload_part(svc, request(input))
            .await
            .unwrap()
            .output
            .e_tag
            .unwrap();
        (id, etag)
    }

    fn complete_of(
        key: &str,
        id: &str,
        etag: &s3s::dto::ETag,
        create_only: bool,
    ) -> s3s::dto::CompleteMultipartUploadInput {
        let mut input = complete_input(id, etag, create_only);
        input.key = key.into();
        input
    }

    fn puts_of(fake: &crate::storage::fake_s3::FakeS3, key: &str) -> usize {
        let prefix = format!("PUT /b/{key}");
        fake.requests()
            .iter()
            .filter(|r| r.starts_with(&prefix))
            .count()
    }

    /// A state with a jobs DB, to read the events of the commits.
    async fn state_with_events() -> (Arc<AppState>, Arc<crate::storage::fake_s3::FakeS3>) {
        let (engine, fake) = crate::deltaglider::s3_engine().await;
        let mut state = AppState::for_tests(engine);
        Arc::get_mut(&mut state).unwrap().jobs_db = Some(Arc::new(tokio::sync::Mutex::new(
            crate::config_db::JobsDb::in_memory("test").unwrap(),
        )));
        (state, fake)
    }

    async fn events_of(state: &Arc<AppState>) -> i64 {
        let db = state.jobs_db.as_ref().unwrap();
        crate::event_outbox::flush_appends(db).await;
        db.lock().await.event_outbox_count(None).unwrap()
    }

    /// D3, cut stage 1: the parts are assembled and guarded, no backend
    /// write was sent. A request that is gone stops the store, releases the
    /// count and the key lock, and leaves the upload Open for a retry.
    #[tokio::test]
    async fn a_cut_before_the_store_stops_and_leaves_the_upload_open() {
        let (engine, fake) = crate::deltaglider::s3_engine().await;
        let state = AppState::for_tests(engine);
        let svc = service(state.clone());
        let (id, etag) = one_part(&state, &svc, "a/photo.jpg", vec![1u8; 1024]).await;
        let hold = hold_before_store::arm(&id);
        let input = complete_input(&id, &etag, false);
        tokio::select! {
            biased;
            _ = complete_multipart_upload(&svc, request(input.clone())) => panic!("answered"),
            () = eventually("the store waits before its first write", || {
                hold.reached.load(std::sync::atomic::Ordering::SeqCst)
            }) => {}
        }
        eventually("the cut store released its count", || {
            state.write_gate.inflight_writes("b") == 0
        })
        .await;
        assert_eq!(puts_of(&fake, "a/photo.jpg"), 0, "a cut store wrote");
        assert!(state.engine.load().head("b", "a/photo.jpg").await.is_err());
        assert_eq!(state.multipart.count_uploads(), 1, "the upload is Open");
        hold.go.add_permits(1);
        complete_multipart_upload(&svc, request(input))
            .await
            .expect("the retry of a cut Complete completes");
        assert!(state.engine.load().head("b", "a/photo.jpg").await.is_ok());
    }

    /// D3, cut stage 2: the delta store reads the reference (its fence) and
    /// has sent no write of the object. A cut stops it; the upload stays Open.
    #[tokio::test]
    async fn a_cut_during_the_delta_store_before_its_write_stops_and_leaves_the_upload_open() {
        let (state, fake) = state_with_events().await;
        let svc = service(state.clone());
        let body = |seed: u8| -> Vec<u8> {
            (0..64 * 1024u32)
                .map(|i| (i.wrapping_mul(2654435761) >> 13) as u8 ^ seed)
                .collect()
        };
        let (id1, etag1) = one_part(&state, &svc, "a/app.zip", body(0)).await;
        complete_multipart_upload(&svc, request(complete_of("a/app.zip", &id1, &etag1, false)))
            .await
            .expect("the first version stores");
        let (id2, etag2) = one_part(&state, &svc, "a/app2.zip", body(0)).await;
        fake.stall("HEAD", "reference.bin");
        let input = complete_of("a/app2.zip", &id2, &etag2, false);
        let cut = tokio::select! {
            biased;
            _ = complete_multipart_upload(&svc, request(input.clone())) => false,
            () = fake.until_stalled(&["HEAD"], "reference.bin") => true,
        };
        assert!(
            cut,
            "the store did not reach the reference fence: {:?} {:?}",
            fake.requests(),
            state.engine.load().head("b", "a/app2.zip").await
        );
        eventually("the cut store released its count", || {
            state.write_gate.inflight_writes("b") == 0
        })
        .await;
        fake.release_stalls();
        assert_eq!(puts_of(&fake, "a/app2.zip"), 0, "a cut encode wrote");
        assert!(state.engine.load().head("b", "a/app2.zip").await.is_err());
        assert_eq!(state.multipart.count_uploads(), 1, "the upload is Open");
        complete_multipart_upload(&svc, request(input))
            .await
            .expect("the retry of a cut Complete completes");
    }

    /// A Complete that heals a stripped reference: the heal's write is a
    /// backend write of the store. A request that leaves while it runs does
    /// not stop the store: the object lands, the upload finishes.
    #[tokio::test]
    async fn a_cut_during_the_reference_heal_lets_the_store_end_whole() {
        let (state, fake) = state_with_events().await;
        let svc = service(state.clone());
        let body: Vec<u8> = (0..64 * 1024u32)
            .map(|i| (i.wrapping_mul(2654435761) >> 13) as u8)
            .collect();
        let (id1, etag1) = one_part(&state, &svc, "a/app.zip", body.clone()).await;
        complete_multipart_upload(&svc, request(complete_of("a/app.zip", &id1, &etag1, false)))
            .await
            .expect("the first version stores");
        // The bytes of the baseline are the first body; its metadata is gone.
        fake.insert_object("b/a/reference.bin", &body, &[]);
        let (id2, etag2) = one_part(&state, &svc, "a/app2.zip", body).await;
        fake.stall("PUT", "reference.bin");
        let cut = tokio::select! {
            biased;
            _ = complete_multipart_upload(&svc, request(complete_of("a/app2.zip", &id2, &etag2, false))) => false,
            () = fake.until_stalled(&["PUT"], "reference.bin") => true,
        };
        assert!(
            cut,
            "the store did not heal the reference: {:?}",
            fake.requests()
        );
        assert!(
            state.write_gate.inflight_writes("b") > 0,
            "the cut store stopped in the middle of the heal write"
        );
        fake.release_stalls();
        eventually("the commit ended", || {
            state.write_gate.inflight_writes("b") == 0
        })
        .await;
        assert!(state.engine.load().head("b", "a/app2.zip").await.is_ok());
        assert_eq!(state.multipart.count_uploads(), 0, "the upload finished");
    }

    /// The commit task of a Complete pauses the clock of its request: a
    /// backend write that outlasts the whole budget never ends the request
    /// with `504`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_commit_task_of_a_complete_pauses_the_clock_of_its_request() {
        let (state, fake) = state_with_events().await;
        let svc = service(state.clone());
        let (id, etag) = one_part(&state, &svc, "a/photo.jpg", vec![1u8; 1024]).await;
        let input = complete_of("a/photo.jpg", &id, &etag, false);
        let status = super::super::commit_clock_tests::status_with_write_held(
            &fake,
            "PUT",
            "a/photo.jpg",
            async move {
                let _ = complete_multipart_upload(&svc, request(input)).await;
            },
        )
        .await;
        assert_eq!(status, 200, "the write of a slow backend ended the request");
        assert!(state.engine.load().head("b", "a/photo.jpg").await.is_ok());
    }

    /// A `504` before the first backend write cuts the store: the count and
    /// the key lock go, nothing is written, and the upload stays Open.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_504_before_the_first_write_cuts_the_complete() {
        let (state, fake) = state_with_events().await;
        let svc = service(state.clone());
        let (id, etag) = one_part(&state, &svc, "a/photo.jpg", vec![1u8; 1024]).await;
        let hold = hold_before_store::arm(&id);
        let input = complete_input(&id, &etag, false);
        let status =
            crate::request_deadline::status_under_budget(std::time::Duration::from_millis(300), {
                let (svc, input) = (svc.clone(), input.clone());
                async move {
                    let _ = complete_multipart_upload(&svc, request(input)).await;
                }
            })
            .await;
        assert_eq!(status, 504);
        eventually("the cut store released its count", || {
            state.write_gate.inflight_writes("b") == 0
        })
        .await;
        assert_eq!(puts_of(&fake, "a/photo.jpg"), 0, "a cut store wrote");
        assert_eq!(state.multipart.count_uploads(), 1, "the upload is Open");
        hold.go.add_permits(1);
        complete_multipart_upload(&svc, request(input))
            .await
            .expect("the retry completes");
    }

    /// D3, cut stage 3: the backend write is in flight. A request that is
    /// gone does not stop it: the task holds the count and the key lock to
    /// the write's end, the object lands whole, the upload finishes, the
    /// event is queued, and the retry gets the success with no second write.
    #[tokio::test]
    async fn a_cut_during_the_backend_commit_lets_it_end_whole() {
        let (state, fake) = state_with_events().await;
        let svc = service(state.clone());
        let (id, etag) = one_part(&state, &svc, "a/photo.jpg", vec![1u8; 1024]).await;
        let input = complete_input(&id, &etag, true);
        fake.set_delay_ms("PUT", 1_000);
        let cut = fake
            .cut_at(
                complete_multipart_upload(&svc, request(input.clone())),
                |r| r.starts_with("PUT /b/a/photo.jpg"),
            )
            .await;
        assert!(cut, "the store ended before the request was cut");
        assert!(
            state.write_gate.inflight_writes("b") > 0,
            "the write that still runs is not counted"
        );
        eventually("the commit ended", || {
            state.write_gate.inflight_writes("b") == 0
        })
        .await;
        assert_eq!(fake.stored_count("b/a/photo.jpg"), 1, "landed whole");
        assert_eq!(state.multipart.count_uploads(), 0, "the upload finished");
        assert_eq!(events_of(&state).await, 1, "the commit's event");
        fake.set_delay_ms("PUT", 0);
        let retry = complete_multipart_upload(&svc, request(input))
            .await
            .expect("the retry gets the success");
        assert!(retry.output.e_tag.is_some());
        assert_eq!(puts_of(&fake, "a/photo.jpg"), 1, "the retry wrote nothing");
    }

    /// D3, cut stage 4: the object is stored and the answer is not back. The
    /// bookkeeping (the upload, the event) still runs, and a retry that
    /// comes while it runs joins it.
    #[tokio::test]
    async fn a_cut_after_the_commit_still_finishes_the_bookkeeping() {
        let (state, fake) = state_with_events().await;
        let svc = service(state.clone());
        let (id, etag) = one_part(&state, &svc, "a/photo.jpg", vec![1u8; 1024]).await;
        let first = complete_input(&id, &etag, true);
        fake.set_put_answer_delay_ms(500);
        tokio::select! {
            biased;
            () = eventually("the object landed", || fake.stored_count("b/a/photo.jpg") == 1) => {}
            _ = complete_multipart_upload(&svc, request(first.clone())) => panic!("answered"),
        }
        // The retry meets the commit that is still running.
        let retry = complete_multipart_upload(&svc, request(first))
            .await
            .expect("a create-only retry gets its own object");
        assert!(retry.output.e_tag.is_some());
        eventually("the commit ended", || {
            state.write_gate.inflight_writes("b") == 0
        })
        .await;
        assert_eq!(puts_of(&fake, "a/photo.jpg"), 1, "the retry stored nothing");
        assert_eq!(state.multipart.count_uploads(), 0, "the upload finished");
        assert_eq!(events_of(&state).await, 1);
        let meta = state.engine.load().head("b", "a/photo.jpg").await.unwrap();
        assert_eq!(
            meta.user_metadata
                .get(crate::multipart::UPLOAD_ID_METADATA_KEY),
            Some(&id)
        );
        let shown = response_metadata_map(&meta, Reader::of_principal(None));
        assert!(!shown.keys().any(|k| k.contains("upload-id")), "{shown:?}");
    }

    /// The backend stored the object and its answer was a failure: the
    /// store rolled the upload back to Open. The retry (also with
    /// `If-None-Match: *`) finds its own object and confirms it, with the
    /// event of a normal commit, and PUTs nothing.
    #[tokio::test]
    async fn a_retry_confirms_the_object_that_a_failed_answer_left() {
        let (state, fake) = state_with_events().await;
        let svc = service(state.clone());
        let (id, etag) = one_part(&state, &svc, "a/photo.jpg", vec![1u8; 1024]).await;
        let first = complete_input(&id, &etag, true);
        fake.set_put_answer_fails(true);
        complete_multipart_upload(&svc, request(first.clone()))
            .await
            .expect_err("the answer of the backend was a failure");
        fake.set_put_answer_fails(false);
        assert_eq!(fake.stored_count("b/a/photo.jpg"), 1, "the object landed");
        assert_eq!(state.multipart.count_uploads(), 1, "the upload is Open");
        let puts = puts_of(&fake, "a/photo.jpg");

        let retry = complete_multipart_upload(&svc, request(first))
            .await
            .expect("create-only retry finds its own object");
        assert!(retry.output.e_tag.is_some());
        assert_eq!(
            puts_of(&fake, "a/photo.jpg"),
            puts,
            "the retry stored nothing"
        );
        assert_eq!(state.multipart.count_uploads(), 0, "the upload is finished");
        assert_eq!(events_of(&state).await, 1);
        complete_multipart_upload(&svc, request(complete_input(&id, &etag, false)))
            .await
            .expect("the tombstone answers");
    }

    /// A retry that confirms the object of its first try, and whose request
    /// is cut once it has: the bookkeeping (upload finished, event) still
    /// ends, and a later retry gets the success.
    #[tokio::test]
    async fn a_cut_confirmation_still_finishes_the_bookkeeping() {
        let (state, fake) = state_with_events().await;
        let svc = service(state.clone());
        let (id, etag) = one_part(&state, &svc, "a/photo.jpg", vec![1u8; 1024]).await;
        let first = complete_input(&id, &etag, true);
        fake.set_put_answer_fails(true);
        complete_multipart_upload(&svc, request(first.clone()))
            .await
            .expect_err("the answer of the backend was a failure");
        fake.set_put_answer_fails(false);
        let hold = hold_before_store::arm(&format!("adopt:{id}"));
        tokio::select! {
            biased;
            _ = complete_multipart_upload(&svc, request(first.clone())) => panic!("answered"),
            () = eventually("the confirmation waits in its bookkeeping", || {
                hold.reached.load(std::sync::atomic::Ordering::SeqCst)
            }) => {}
        }
        // The task sees the cut before it is released.
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        assert!(
            state.write_gate.inflight_writes("b") > 0,
            "the cut stopped the bookkeeping"
        );
        hold.go.add_permits(1);
        eventually("the bookkeeping ended", || {
            state.write_gate.inflight_writes("b") == 0
        })
        .await;
        assert_eq!(state.multipart.count_uploads(), 0, "the upload finished");
        assert_eq!(events_of(&state).await, 1, "the commit's event");
        complete_multipart_upload(&svc, request(first))
            .await
            .expect("the retry gets the success");
    }

    /// An upload U2 of the same parts as the object at the key (a completed
    /// U1, or a copy that carries no upload id) whose first try was cut is NOT
    /// adopted: its create-only retry is refused (412), as for any other writer.
    #[tokio::test]
    async fn a_retry_never_adopts_an_object_of_another_write() {
        for via_copy in [false, true] {
            let (engine, fake) = crate::deltaglider::s3_engine().await;
            let state = AppState::for_tests(engine);
            let svc = service(state.clone());
            let new_upload = || async {
                let id = state
                    .multipart
                    .create("b", "a/photo.jpg", None, Default::default())
                    .unwrap();
                let etag = upload_part(&svc, request(part(&id, 1)))
                    .await
                    .unwrap()
                    .output
                    .e_tag
                    .unwrap();
                (id, etag)
            };
            // The object at the key: a completed upload, or a copy of its bytes.
            let (id1, etag1) = new_upload().await;
            let done =
                complete_multipart_upload(&svc, request(complete_input(&id1, &etag1, false)))
                    .await
                    .unwrap();
            if via_copy {
                let (s3s::dto::ETag::Strong(v) | s3s::dto::ETag::Weak(v)) =
                    done.output.e_tag.clone().unwrap();
                let engine = state.engine.load_full();
                let lock = engine
                    .lock_object_write(
                        crate::maintenance::gate::Admitted::for_test(),
                        "b",
                        "a/photo.jpg",
                        crate::types::WriteOrigin::Client,
                    )
                    .await;
                engine
                    .store_with_multipart_etag(
                        &lock,
                        "b",
                        "a/photo.jpg",
                        &[1u8; 1024],
                        None,
                        Default::default(),
                        format!("\"{v}\""),
                    )
                    .await
                    .unwrap();
            }
            // U2: same parts, first try failed at its PUT, then a create-only retry.
            let (id2, etag2) = new_upload().await;
            fake.fail("PUT", "a/photo.jpg", 500, "InternalError", u32::MAX);
            complete_multipart_upload(&svc, request(complete_input(&id2, &etag2, false)))
                .await
                .expect_err("the PUT of the first try failed");
            fake.clear_faults();
            assert!(state.multipart.store_was_tried(&id2));
            let retry =
                complete_multipart_upload(&svc, request(complete_input(&id2, &etag2, true)))
                    .await
                    .expect_err("another write's object is not adopted");
            assert_eq!(
                *retry.code(),
                s3s::S3ErrorCode::PreconditionFailed,
                "via_copy={via_copy}"
            );
        }
    }

    /// F10 (epic #143): an UploadPart never holds the `uploads` lock across
    /// file I/O: the part body streams into its spool file and is renamed
    /// into the relay dir before the lock, and the lock covers the map only.
    /// The test holds the lock itself from the middle of the body: the part
    /// must still reach its relay file. A Complete never holds it across its
    /// store: `count_uploads` answers while the store's PUT is stuck. The
    /// source guard of the same rule is `the_uploads_lock_is_never_held_for_file_io`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn parts_and_completes_never_hold_the_uploads_lock_across_file_io() {
        const CHUNK: usize = 64 * 1024;
        const CHUNKS: usize = 16;
        const PART: usize = CHUNK * CHUNKS;
        // Generous: the waits below end at once unless the code is broken.
        const LIMIT: std::time::Duration = std::time::Duration::from_secs(30);
        let (engine, fake) = crate::deltaglider::s3_engine().await;
        let state = AppState::for_tests(engine);
        let svc = Arc::new(service(state.clone()));
        let key = "a/photo.jpg";
        let id = state
            .multipart
            .create("b", key, None, Default::default())
            .unwrap();

        // The body stops before its second chunk: admission is past, the
        // spool file is open.
        let halfway = Arc::new(tokio::sync::Notify::new());
        let go_on = Arc::new(tokio::sync::Notify::new());
        let body = {
            let (halfway, go_on) = (halfway.clone(), go_on.clone());
            futures::StreamExt::then(futures::stream::iter(0..CHUNKS), move |i| {
                let (halfway, go_on) = (halfway.clone(), go_on.clone());
                async move {
                    if i == 1 {
                        halfway.notify_one();
                        go_on.notified().await;
                    }
                    Ok::<_, std::io::Error>(bytes::Bytes::from(vec![7u8; CHUNK]))
                }
            })
        };
        let input = s3s::dto::UploadPartInput::builder()
            .bucket("b".into())
            .key(key.into())
            .upload_id(id.clone())
            .part_number(1)
            .body(Some(s3s::dto::StreamingBlob::wrap(body)))
            .build()
            .unwrap();
        let mut req = request(input);
        req.headers
            .insert(axum::http::header::CONTENT_LENGTH, PART.into());
        let upload = {
            let svc = svc.clone();
            tokio::spawn(async move { upload_part(&svc, req).await })
        };
        tokio::time::timeout(LIMIT, halfway.notified())
            .await
            .expect("the part body was never read");

        // The test takes the lock; the part has to be written without it.
        let (locked_tx, locked_rx) = tokio::sync::oneshot::channel();
        let (unlock_tx, unlock_rx) = std::sync::mpsc::channel::<()>();
        let holder = {
            let state = state.clone();
            std::thread::spawn(move || {
                state.multipart.with_uploads_write_locked(|| {
                    locked_tx.send(()).unwrap();
                    let _ = unlock_rx.recv();
                });
            })
        };
        tokio::time::timeout(LIMIT, locked_rx)
            .await
            .expect("the uploads lock was never taken")
            .unwrap();
        go_on.notify_one();
        let written = tokio::time::timeout(LIMIT, async {
            while state.multipart.relay_part_len(&id, 1) != Some(PART as u64) {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await;
        unlock_tx.send(()).unwrap();
        holder.join().unwrap();
        written.expect("the part was not written to its relay file while the lock was held");
        let etag = upload.await.unwrap().unwrap().output.e_tag.unwrap();

        // A Complete whose store is stuck at the backend.
        fake.stall("PUT", "photo.jpg");
        let complete = {
            let svc = svc.clone();
            let id = id.clone();
            tokio::spawn(async move {
                let input = s3s::dto::CompleteMultipartUploadInput::builder()
                    .bucket("b".into())
                    .key(key.into())
                    .upload_id(id)
                    .multipart_upload(Some(s3s::dto::CompletedMultipartUpload {
                        parts: Some(vec![s3s::dto::CompletedPart {
                            part_number: Some(1),
                            e_tag: Some(etag),
                            ..Default::default()
                        }]),
                    }))
                    .build()
                    .unwrap();
                complete_multipart_upload(&svc, request(input)).await
            })
        };
        tokio::time::timeout(LIMIT, async {
            while !fake
                .requests()
                .iter()
                .any(|r| r.starts_with("PUT /b/a/photo.jpg"))
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the Complete never reached its store");
        let (answered_tx, answered_rx) = tokio::sync::oneshot::channel();
        let probe = {
            let state = state.clone();
            std::thread::spawn(move || {
                let _ = answered_tx.send(state.multipart.count_uploads());
            })
        };
        let listed = tokio::time::timeout(LIMIT, answered_rx).await;
        fake.release_stalls();
        probe.join().unwrap();
        listed
            .expect("the uploads lock was held while the Complete stored the object")
            .unwrap();
        complete.await.unwrap().unwrap();
    }

    #[test]
    fn multipart_complete_recovery_uses_the_content_etag() {
        let mut meta = crate::types::FileMetadata::new_passthrough(
            "big.bin".into(),
            "sha".into(),
            "0123456789abcdef0123456789abcdef".into(),
            100,
            None,
        );
        meta.multipart_etag = Some("\"deadbeef-2\"".into());
        meta.opaque_etag = Some("\"ciphertext-stored-etag\"".into());
        meta.user_metadata.insert(
            crate::multipart::UPLOAD_ID_METADATA_KEY.into(),
            "up-1".into(),
        );

        // Client-facing etag is the opaque stored ETag, not the composite content ETag.
        assert_eq!(meta.etag(), "\"ciphertext-stored-etag\"");
        assert_eq!(meta.content_etag(), "\"deadbeef-2\"");

        assert!(is_own_landed_completion(&meta, "\"deadbeef-2\"", "up-1"));
        assert!(is_own_landed_completion(&meta, "deadbeef-2", "up-1"));
        assert!(!is_own_landed_completion(
            &meta,
            "\"ciphertext-stored-etag\"",
            "up-1"
        ));
        assert!(!is_own_landed_completion(&meta, "\"other-2\"", "up-1"));
        assert!(!is_own_landed_completion(&meta, "\"deadbeef-2\"", "up-2"));
    }
}
