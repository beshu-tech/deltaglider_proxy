// SPDX-License-Identifier: BUSL-1.1

//! Bucket verbs: HEAD/create/delete bucket, ListBuckets, and the bucket
//! ACL, location, versioning and tagging answers.

use super::*;

/// HeadBucket — `HEAD /<bucket>`
///
/// The s3s default returns `501 NotImplemented`, which broke the
/// `error_test::test_nosuchbucket_xml_response` and
/// `test_entitytoolarge_response` integration tests after the legacy
/// axum HEAD-bucket handler was retired in `2f8e483`. Real AWS / MinIO
/// return `200` when the bucket exists and `404 NoSuchBucket` when it
/// doesn't, so we mirror that contract via `ensure_bucket_on`.
///
/// The `x-amz-bucket-region` header is conventionally returned on
/// HeadBucket; s3s emits it from `bucket_region` on the output, and
/// we hard-code `us-east-1` to match the legacy axum handler and the
/// `get_bucket_location` constraint.
pub(super) async fn head_bucket(
    svc: &DeltaGliderS3Service,
    req: s3s::S3Request<s3s::dto::HeadBucketInput>,
) -> s3s::S3Result<s3s::S3Response<s3s::dto::HeadBucketOutput>> {
    // HeadBucket is the client's own existence check: always live, never
    // the 5 s cache (a client waits on it after a DeleteBucket elsewhere).
    ensure_bucket_on(&svc.state.engine.load(), &req.input.bucket).await?;
    Ok(s3s::S3Response::new(s3s::dto::HeadBucketOutput {
        bucket_region: Some("us-east-1".to_string()),
        ..Default::default()
    }))
}

pub(super) async fn list_buckets(
    svc: &DeltaGliderS3Service,
    req: s3s::S3Request<s3s::dto::ListBucketsInput>,
) -> s3s::S3Result<s3s::S3Response<s3s::dto::ListBucketsOutput>> {
    let auth_user = crate::iam::request_principal(&req.extensions).cloned();
    let input = req.input;
    let engine = svc.state.engine.load();
    let mut buckets = engine.list_buckets_with_dates().await?;
    // The coordination bucket is not a client bucket (see
    // `reserved_bucket_refusal`).
    let registry = engine.bucket_policy_registry();
    buckets.retain(|(name, _)| !registry.is_reserved(name));
    if let Some(user) = auth_user {
        buckets.retain(|(name, _)| user.can_see_bucket(name));
    }
    Ok(s3s::S3Response::new(list_buckets_output_from_rows(
        buckets,
        input.prefix.as_deref(),
        input.max_buckets,
        input.continuation_token.as_deref(),
    )))
}

pub(super) async fn get_bucket_acl(
    svc: &DeltaGliderS3Service,
    req: s3s::S3Request<s3s::dto::GetBucketAclInput>,
) -> s3s::S3Result<s3s::S3Response<s3s::dto::GetBucketAclOutput>> {
    crate::api::handlers::ensure_bucket_exists(&svc.state, &req.input.bucket).await?;
    Ok(s3s::S3Response::new(s3s::dto::GetBucketAclOutput {
        owner: Some(default_acl_owner()),
        grants: Some(vec![default_full_control_grant()]),
    }))
}

pub(super) async fn get_bucket_location(
    svc: &DeltaGliderS3Service,
    req: s3s::S3Request<s3s::dto::GetBucketLocationInput>,
) -> s3s::S3Result<s3s::S3Response<s3s::dto::GetBucketLocationOutput>> {
    crate::api::handlers::ensure_bucket_exists(&svc.state, &req.input.bucket).await?;
    Ok(s3s::S3Response::new(s3s::dto::GetBucketLocationOutput {
        location_constraint: None,
    }))
}

pub(super) async fn get_bucket_versioning(
    svc: &DeltaGliderS3Service,
    req: s3s::S3Request<s3s::dto::GetBucketVersioningInput>,
) -> s3s::S3Result<s3s::S3Response<s3s::dto::GetBucketVersioningOutput>> {
    crate::api::handlers::ensure_bucket_exists(&svc.state, &req.input.bucket).await?;
    Ok(s3s::S3Response::new(
        s3s::dto::GetBucketVersioningOutput::default(),
    ))
}

pub(super) async fn get_bucket_tagging(
    svc: &DeltaGliderS3Service,
    req: s3s::S3Request<s3s::dto::GetBucketTaggingInput>,
) -> s3s::S3Result<s3s::S3Response<s3s::dto::GetBucketTaggingOutput>> {
    crate::api::handlers::ensure_bucket_exists(&svc.state, &req.input.bucket).await?;
    Err(s3s::s3_error!(
        NotImplemented,
        "Bucket tagging is not supported by this proxy"
    ))
}

pub(super) async fn put_bucket_tagging(
    svc: &DeltaGliderS3Service,
    req: s3s::S3Request<s3s::dto::PutBucketTaggingInput>,
) -> s3s::S3Result<s3s::S3Response<s3s::dto::PutBucketTaggingOutput>> {
    crate::api::handlers::ensure_bucket_exists(&svc.state, &req.input.bucket).await?;
    Err(s3s::s3_error!(
        NotImplemented,
        "Bucket tagging is not supported by this proxy"
    ))
}

pub(super) async fn put_bucket_acl(
    svc: &DeltaGliderS3Service,
    req: s3s::S3Request<s3s::dto::PutBucketAclInput>,
) -> s3s::S3Result<s3s::S3Response<s3s::dto::PutBucketAclOutput>> {
    crate::api::handlers::ensure_bucket_exists(&svc.state, &req.input.bucket).await?;
    Err(s3s::s3_error!(
        NotImplemented,
        "Bucket ACL mutation is not supported by this proxy"
    ))
}

pub(super) async fn create_bucket(
    svc: &DeltaGliderS3Service,
    req: s3s::S3Request<s3s::dto::CreateBucketInput>,
) -> s3s::S3Result<s3s::S3Response<s3s::dto::CreateBucketOutput>> {
    let bucket = req.input.bucket;
    // The one name rule of a NEW bucket, before any backend is asked.
    crate::security::validate_bucket_name(&bucket)
        .map_err(|e| s3s::s3_error!(InvalidBucketName, "{}", e))?;
    // NOTE: CreateBucket is deliberately NOT gated by the
    // replication_target_only marker — an empty destination bucket must be
    // creatable (that's how a replication target is bootstrapped). The
    // marker gates OBJECT writes and bucket DELETION; a bare CreateBucket
    // corrupts nothing (an existing bucket returns BucketAlreadyOwnedByYou).
    //
    // Encryption needs atomic writes (N2): a bucket that would encrypt with
    // the proxy on a backend without proven atomic writes is NOT created
    // (it would be read-only from birth): 403 AccessDenied with the
    // backend, the probe result and the doc link. Not a 409: clients and
    // tools read a 409 on CreateBucket as BucketAlreadyExists /
    // BucketAlreadyOwnedByYou and go on as if the bucket were there. A 403
    // is final for every SDK and is what writes to such a bucket get.
    // Before the backend's first verdict: 503 SlowDown (retried).
    if let Some(block) = svc.state.atomic_write_block(&bucket).await {
        return Err(block.to_s3_error(&bucket, true).into());
    }
    svc.state.engine.load().create_bucket(&bucket).await?;
    Ok(s3s::S3Response::new(s3s::dto::CreateBucketOutput {
        location: Some(format!("/{bucket}")),
        bucket_arn: None,
    }))
}

pub(super) async fn delete_bucket(
    svc: &DeltaGliderS3Service,
    req: s3s::S3Request<s3s::dto::DeleteBucketInput>,
) -> s3s::S3Result<s3s::S3Response<s3s::dto::DeleteBucketOutput>> {
    let bucket = req.input.bucket.clone();
    // A client must not delete a replication mirror (an object-empty or
    // freshly-marked destination would otherwise be destructible).
    let permit =
        crate::api::handlers::object_helpers::check_client_write_allowed(&svc.state, &bucket)
            .await?;
    let engine = svc.state.engine.load();

    // Check object emptiness first: only visible objects are hard blockers.
    let first_object = first_visible_key(engine.as_ref(), &bucket).await?;

    let mpu_count = svc.state.multipart.count_uploads_for_bucket(&bucket);
    if let Some(sample) = first_object {
        return Err(s3s::s3_error!(
            BucketNotEmpty,
            "{} (blocked: visible object remains, example_key={}, multipart_uploads={}; action: delete user objects first)",
            bucket,
            sample,
            mpu_count
        ));
    }

    // For object-empty buckets, MPU state is internal residue: purge it
    // deterministically so deletion is self-healing and frictionless.
    //
    // C-P0-1 (mirror of axum handler): refuse while any upload is
    // `Completing` so we don't tear down state the in-flight
    // `engine.store_*` is still holding borrowed paths for.
    if mpu_count > 0 {
        match svc.state.multipart.purge_uploads_for_bucket(&bucket) {
            Ok(purged) => tracing::info!(
                "DELETE bucket {} purged {} multipart upload residues before deletion",
                bucket,
                purged
            ),
            Err(completing) => {
                return Err(s3s::s3_error!(
                    BucketNotEmpty,
                    "{} (blocked: {} multipart upload(s) finalising; retry in a few seconds)",
                    bucket,
                    completing
                ));
            }
        }
    }

    engine
        .delete_bucket(
            &permit,
            &bucket,
            &crate::maintenance::gate::request_counted(&req.extensions),
        )
        .await?;
    crate::api::handlers::forget_bucket(&bucket);
    // The usage row goes with the bucket: `/_/stats` sums every row, and a
    // bucket created again under this name must start at zero.
    if let Some(usage) = &svc.state.census {
        if let Err(e) = usage.forget(&bucket) {
            tracing::warn!("DELETE bucket {bucket}: its usage row stays: {e}");
        }
    }
    Ok(s3s::S3Response::new(s3s::dto::DeleteBucketOutput::default()))
}

/// The first visible key of `bucket` in key order, or `None` when it holds
/// none: one flat lite page of one key (no listing facts, no HEAD). Both
/// backends list a flat page by a sorted walk that stops after the page, so
/// this costs one LIST request on S3 and a short walk on the filesystem.
/// Proxy internals (reference.bin, `.dg/`, temp files) are never listed, so
/// a bucket that holds only them is empty. A page that the backend serves
/// empty but truncated (its first upstream page held only internals) is
/// followed by its token.
pub(super) async fn first_visible_key<L: crate::iam::listing::Lister>(
    lister: &L,
    bucket: &str,
) -> Result<Option<String>, crate::deltaglider::EngineError> {
    let mut cursor: Option<String> = None;
    loop {
        let (page, _) = lister
            .list_lite(bucket, "", None, 1, cursor.as_deref())
            .await?;
        if let Some((key, _)) = page.objects.into_iter().next() {
            return Ok(Some(key));
        }
        match page.next_continuation_token.filter(|_| page.is_truncated) {
            Some(token) => cursor = Some(token),
            None => return Ok(None),
        }
    }
}

pub(super) fn default_acl_owner() -> s3s::dto::Owner {
    s3s::dto::Owner {
        id: Some("dgp".to_string()),
        display_name: Some("deltaglider".to_string()),
    }
}

pub(super) fn default_full_control_grant() -> s3s::dto::Grant {
    s3s::dto::Grant {
        grantee: Some(s3s::dto::Grantee {
            display_name: Some("deltaglider".to_string()),
            id: Some("dgp".to_string()),
            type_: s3s::dto::Type::from_static(s3s::dto::Type::CANONICAL_USER),
            email_address: None,
            uri: None,
        }),
        permission: Some(s3s::dto::Permission::from_static(
            s3s::dto::Permission::FULL_CONTROL,
        )),
    }
}

pub(super) fn list_buckets_output_from_rows(
    mut rows: Vec<(String, chrono::DateTime<chrono::Utc>)>,
    prefix: Option<&str>,
    max_buckets: Option<i32>,
    continuation_token: Option<&str>,
) -> s3s::dto::ListBucketsOutput {
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    if let Some(prefix) = prefix {
        rows.retain(|(name, _)| name.starts_with(prefix));
    }
    // Resume past the previous page: the token is the last bucket name we
    // returned, so drop everything <= it. Without this, a paginating client
    // gets page 1 forever and buckets beyond the first page are unreachable
    // (X-ray H25).
    if let Some(token) = continuation_token {
        rows.retain(|(name, _)| name.as_str() > token);
    }
    let cap = max_buckets
        .and_then(|n| usize::try_from(n.max(0)).ok())
        .unwrap_or(10_000);
    let is_truncated = rows.len() > cap;
    if is_truncated {
        rows.truncate(cap);
    }
    let continuation_token = if is_truncated {
        rows.last().map(|(name, _)| name.clone())
    } else {
        None
    };
    let buckets = rows
        .into_iter()
        .map(|(name, created_at)| s3s::dto::Bucket {
            name: Some(name),
            creation_date: Some(SystemTime::from(created_at).into()),
            bucket_region: Some("us-east-1".to_string()),
            bucket_arn: None,
        })
        .collect();
    s3s::dto::ListBucketsOutput {
        buckets: Some(buckets),
        continuation_token,
        owner: Some(s3s::dto::Owner {
            display_name: Some("DeltaGlider Proxy".to_string()),
            id: Some("deltaglider_proxy".to_string()),
        }),
        prefix: prefix.map(str::to_string),
    }
}

#[cfg(test)]
mod delete_bucket_usage_tests {
    use super::*;
    use crate::census::Census;
    use crate::storage::DynStorageBackend;

    /// DeleteBucket forgets the bucket's usage row: `/_/stats` sums every
    /// row, and a bucket created again under the same name started with the
    /// old row (its drift and its "scanned" stamp).
    #[tokio::test]
    async fn delete_bucket_forgets_the_usage_row() {
        let dir = tempfile::tempdir().unwrap();
        let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(
            crate::storage::FilesystemBackend::new(crate::storage::marked_root(dir.path()))
                .await
                .unwrap(),
        );
        let usage = Arc::new(Census::in_memory().unwrap());
        let engine: crate::deltaglider::DynEngine =
            crate::deltaglider::DeltaGliderEngine::new_with_backend(
                Arc::new(backend),
                &crate::config::Config::default(),
                None,
            )
            .with_census(Some(usage.clone()));
        engine.create_bucket("b").await.unwrap();
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "k.txt",
                b"hello",
                None,
                Default::default(),
            )
            .await
            .unwrap();
        engine
            .delete(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                "k.txt",
                crate::maintenance::gate::Counted::for_test(),
            )
            .await
            .unwrap();
        // Residual drift (e.g. an orphan baseline): the row stays non-zero.
        usage.apply_delta("b", 0, 0, 28);
        usage.flush_pending();
        assert!(usage.read("b").unwrap().is_some());

        let mut state = Arc::try_unwrap(AppState::for_tests(engine)).ok().unwrap();
        state.census = Some(usage.clone());
        let svc = DeltaGliderS3Service::new(
            Arc::new(state),
            Arc::new(tokio::sync::RwLock::new(crate::config::Config::default())),
        );
        let req = s3s::S3Request {
            input: s3s::dto::DeleteBucketInput {
                bucket: "b".to_string(),
                expected_bucket_owner: None,
            },
            method: http::Method::DELETE,
            uri: "/b".parse().unwrap(),
            headers: Default::default(),
            extensions: crate::admission::ResourceRules::admitted_extensions(),
            credentials: None,
            region: None,
            service: None,
            trailing_headers: None,
        };
        delete_bucket(&svc, req).await.unwrap();

        assert_eq!(usage.read("b").unwrap(), None, "the row survived");
        assert!(usage.read_all().unwrap().iter().all(|(b, _)| b != "b"));
        usage.flush_pending();
        assert_eq!(usage.read("b").unwrap(), None, "a flush brought it back");
    }

    /// DeleteBucket forgets that the write paths found the bucket: without
    /// that, for 5 s a PUT check passes and a missing-key GET answers
    /// `NoSuchKey`, not `NoSuchBucket`.
    #[tokio::test]
    async fn delete_bucket_forgets_the_bucket_check() {
        let dir = tempfile::tempdir().unwrap();
        let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(
            crate::storage::FilesystemBackend::new(crate::storage::marked_root(dir.path()))
                .await
                .unwrap(),
        );
        let engine: crate::deltaglider::DynEngine =
            crate::deltaglider::DeltaGliderEngine::new_with_backend(
                Arc::new(backend),
                &crate::config::Config::default(),
                None,
            );
        engine.create_bucket("b").await.unwrap();
        let state = AppState::for_tests(engine);
        crate::api::handlers::ensure_bucket_exists(&state, "b")
            .await
            .unwrap();
        let svc = DeltaGliderS3Service::new(
            state.clone(),
            Arc::new(tokio::sync::RwLock::new(crate::config::Config::default())),
        );
        let req = s3s::S3Request {
            input: s3s::dto::DeleteBucketInput {
                bucket: "b".to_string(),
                expected_bucket_owner: None,
            },
            method: http::Method::DELETE,
            uri: "/b".parse().unwrap(),
            headers: Default::default(),
            extensions: crate::admission::ResourceRules::admitted_extensions(),
            credentials: None,
            region: None,
            service: None,
            trailing_headers: None,
        };
        delete_bucket(&svc, req).await.unwrap();

        let err = crate::api::handlers::ensure_bucket_exists(&state, "b")
            .await
            .unwrap_err();
        assert!(
            matches!(err, crate::api::S3Error::NoSuchBucket(_)),
            "{err:?}"
        );
    }
}
