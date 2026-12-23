// SPDX-License-Identifier: BUSL-1.1

//! Classification of S3 SDK errors into `StorageError`, and the pure
//! verdicts of conditional writes and deletes.

use super::*;

/// Operation context for S3 error classification.
#[derive(Debug, Clone, Copy)]
pub(crate) enum S3Op {
    ListObjects,
    CreateBucket,
    HeadBucket,
    PutObject,
    GetObject,
    DeleteObject,
    HeadObject,
    CreateMpu,
    UploadPart,
    CompleteMpu,
    AbortMpu,
    Other(&'static str),
}

/// Pure: is this S3 error the ordinary "not there" answer of a HEAD probe?
/// HeadBucket 404 (403 on providers that hide bucket existence) and
/// HeadObject 404. The caller logs those at debug, not warn.
pub(super) fn s3_error_is_expected_absence(op: &S3Op, status: Option<u16>) -> bool {
    matches!(
        (op, status),
        (S3Op::HeadBucket, Some(404 | 403)) | (S3Op::HeadObject, Some(404))
    )
}

impl std::fmt::Display for S3Op {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            S3Op::ListObjects => write!(f, "list_objects"),
            S3Op::CreateBucket => write!(f, "create_bucket"),
            S3Op::HeadBucket => write!(f, "head_bucket"),
            S3Op::PutObject => write!(f, "put_object"),
            S3Op::GetObject => write!(f, "get_object"),
            S3Op::DeleteObject => write!(f, "delete_object"),
            S3Op::HeadObject => write!(f, "head_object"),
            S3Op::CreateMpu => write!(f, "create_multipart_upload"),
            S3Op::UploadPart => write!(f, "upload_part"),
            S3Op::CompleteMpu => write!(f, "complete_multipart_upload"),
            S3Op::AbortMpu => write!(f, "abort_multipart_upload"),
            S3Op::Other(s) => write!(f, "{}", s),
        }
    }
}

impl S3Op {
    /// An op whose request is about a bucket the client named: a backend
    /// refusal with an S3 code on it is the client's, not the proxy's.
    pub(super) fn names_a_client_bucket(&self) -> bool {
        matches!(self, S3Op::CreateBucket | S3Op::Other("delete_bucket"))
    }

    /// Returns true if this operation is a bucket-level operation where a 403
    /// should be treated as BucketNotFound (S3-compatible providers like MinIO
    /// and Ceph return 403 for non-existent buckets).
    pub(super) fn is_bucket_level(&self) -> bool {
        matches!(
            self,
            S3Op::ListObjects | S3Op::CreateBucket | S3Op::HeadBucket
        )
    }
}

impl S3Backend {
    /// [`Self::classify_s3_error`], plus the passive health signal: an
    /// `Unavailable` result names the backend and starts a health probe of
    /// it (only a failed probe gates the backend).
    pub(super) fn classify(
        &self,
        bucket: &str,
        e: &SdkError<impl std::fmt::Debug + ProvideErrorMetadata>,
        op: S3Op,
    ) -> StorageError {
        self.observe(Self::classify_s3_error(bucket, e, op))
    }

    /// [`Self::classify_get_error`] plus the passive health signal.
    pub(super) fn classify_get(
        &self,
        bucket: &str,
        key: &str,
        e: &SdkError<aws_sdk_s3::operation::get_object::GetObjectError>,
    ) -> StorageError {
        self.observe(Self::classify_get_error(bucket, key, e))
    }

    pub(super) fn observe(&self, err: StorageError) -> StorageError {
        match (err, &self.health_key) {
            (StorageError::Unavailable(msg), Some((name, fp))) => {
                crate::coordination::health::note_unavailable(name, fp, &msg);
                StorageError::Unavailable(format!("backend '{name}': {msg}"))
            }
            (err, _) => err,
        }
    }

    /// Classify an S3 SDK error with full diagnostic context.
    ///
    /// Logs bucket, key, body size, HTTP status, error code, and request-id
    /// for production debugging (per Python DeltaGlider team recommendations).
    /// Maps bucket-level 403 to BucketNotFound (Hetzner, Ceph return 403 for
    /// non-existent buckets to prevent enumeration).
    pub(super) fn classify_s3_error(
        bucket: &str,
        e: &SdkError<impl std::fmt::Debug + ProvideErrorMetadata>,
        op: S3Op,
    ) -> StorageError {
        // Extract diagnostic details from the SDK error
        let (status, request_id) = if let SdkError::ServiceError(ref svc) = e {
            let raw = svc.raw();
            let status = raw.status().as_u16();
            let rid = raw.headers().get("x-amz-request-id").unwrap_or("-");
            (Some(status), rid.to_string())
        } else {
            (None, "-".to_string())
        };

        // Log full context for production debugging. A HEAD that answers
        // "absent" is a normal probe result (routing, existence checks), so
        // it logs at debug; everything else is a warning.
        let status_text = status
            .map(|s| s.to_string())
            .unwrap_or_else(|| "-".to_string());
        // A 416 is the ordinary answer to a range past the end (the
        // encrypting wrapper's "rest" read hits it by design): debug too.
        if s3_error_is_expected_absence(&op, status) || status == Some(416) {
            debug!(
                "S3 absent or range past the end: op={} bucket={} status={} request_id={}",
                op, bucket, status_text, request_id,
            );
        } else {
            warn!(
                "S3 error: op={} bucket={} status={} request_id={} error={:?}",
                op, bucket, status_text, request_id, e,
            );
        }

        // No answer at all (timeout, refused/reset connection): the backend
        // is unavailable, which is a 503 and a passive health signal.
        if matches!(e, SdkError::TimeoutError(_) | SdkError::DispatchFailure(_)) {
            return StorageError::Unavailable(format!("{op} on bucket '{bucket}': {e}"));
        }
        // Classify by the structured error CODE only (see `classify_response`).
        classify_response(
            bucket,
            &op,
            status,
            backend_error_code(e),
            matches!(e, SdkError::ResponseError(_)),
            &e.to_string(),
        )
    }

    /// Classify a GetObject SDK error, mapping NoSuchKey to NotFound.
    pub(super) fn classify_get_error(
        bucket: &str,
        key: &str,
        e: &SdkError<aws_sdk_s3::operation::get_object::GetObjectError>,
    ) -> StorageError {
        if let SdkError::ServiceError(service_error) = e {
            if matches!(
                service_error.err(),
                aws_sdk_s3::operation::get_object::GetObjectError::NoSuchKey(_)
            ) {
                return StorageError::NotFound(key.to_string());
            }
        }
        Self::classify_s3_error(bucket, e, S3Op::GetObject)
    }
}

/// Pure: does a 403 on `op` mean "the bucket is not there"? Providers that
/// hide bucket existence answer a bucket-level probe of a missing bucket with
/// 403, so a 403 on a LIST or a HEAD bucket reads as absent. Two cases are
/// never absence: a CreateBucket 403 (the bucket being created cannot be the
/// missing thing; a migrate to a backend with a wrong secret said "Bucket not
/// found") and an error code that names the credentials.
pub(super) fn bucket_level_403_means_absent(op: &S3Op, code: &str) -> bool {
    op.is_bucket_level() && !matches!(op, S3Op::CreateBucket) && !code_is_credential_refusal(code)
}

/// Pure: a 4xx code that blames the proxy's own setup (its credentials,
/// signature, clock or region), never the client's request.
fn code_is_proxy_side_fault(code: &str) -> bool {
    code_is_credential_refusal(code)
        || matches!(
            code,
            "AuthorizationHeaderMalformed"
                | "AuthorizationQueryParametersError"
                | "RequestTimeTooSkewed"
                | "IllegalLocationConstraintException"
                | "InvalidLocationConstraint"
                | "AuthorizationHeaderMalformedRegion"
                | "MalformedXML"
                | "MissingSecurityHeader"
        )
}

/// Pure: a backend's error code as a short token of letters and digits.
fn clean_code(code: &str) -> String {
    let c: String = code
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(64)
        .collect();
    if c.is_empty() {
        "unknown".to_string()
    } else {
        c
    }
}

/// Pure: an S3 error code that says the request's credentials are wrong.
fn code_is_credential_refusal(code: &str) -> bool {
    matches!(
        code,
        "SignatureDoesNotMatch"
            | "InvalidAccessKeyId"
            | "InvalidToken"
            | "ExpiredToken"
            | "TokenRefreshRequired"
            | "AccountProblem"
            | "InvalidSecurity"
    )
}

/// The structured error code of an SDK error. A HEAD answer has no body, so
/// the SDK reads no code from it; MinIO names the code in the
/// `x-minio-error-code` header (`XMinioInvalidObjectName` for a key it
/// refuses), so that header is the code when the body gave none. A bare
/// status is never read as the key's fault: a wrong region, an expired token
/// or a proxy's HTML 400 look the same.
fn backend_error_code<E: std::fmt::Debug + ProvideErrorMetadata>(e: &SdkError<E>) -> &str {
    if let Some(code) = e.code().filter(|c| !c.is_empty()) {
        return code;
    }
    if let SdkError::ServiceError(svc) = e {
        if let Some(h) = svc.raw().headers().get("x-minio-error-code") {
            return h;
        }
    }
    ""
}

/// Pure: does a LIST answer say that the backend refuses the PREFIX as a
/// name, whatever the bucket holds? MinIO answers `XMinioInvalidResourceName`
/// (status 400) to `prefix=.` and `prefix=a/.`. This is the only answer that
/// lets the probe of a CommonPrefix show the prefix unchecked; every other
/// error (a `503` SlowDown, a timeout, an auth error) is the error of the
/// page, as a failed page request is.
///
/// `InvalidArgument` is NOT such an answer: a backend gives it for a bad
/// continuation token or `max-keys` too, and that is a fault of the page.
pub(super) fn refuses_prefix_as_a_name(code: &str) -> bool {
    code == "XMinioInvalidResourceName"
}

/// [`refuses_prefix_as_a_name`] for an SDK error.
pub(super) fn sdk_refuses_prefix_as_a_name<E: std::fmt::Debug + ProvideErrorMetadata>(
    e: &SdkError<E>,
) -> bool {
    refuses_prefix_as_a_name(backend_error_code(e))
}

/// The sentences that a client reads when the backend refuses a name: no operation name in them.
const BACKEND_REFUSED_BUCKET_NAME: &str = "The storage backend refused the bucket name.";
const BACKEND_REFUSED_KEY_NAME: &str = "The storage backend refused the key name.";
const BACKEND_REFUSED_KEY_TOO_LONG: &str = "The storage backend refused the key as too long.";

/// THE mapping from a backend's answer — the op, the HTTP status (`None` =
/// none came), the structured error code, whether the response body broke
/// off — to a [`StorageError`]. Pure: the table test over every
/// (op, status, code) triple lives in `tests`. `detail` is the SDK error's
/// text, for the variants that carry it to the log.
pub(super) fn classify_response(
    bucket: &str,
    op: &S3Op,
    status: Option<u16>,
    code: &str,
    response_error: bool,
    detail: &str,
) -> StorageError {
    // Classify by the structured error CODE only. The Debug text embeds
    // the error message, which names the key: a key `SlowDown-q3.pdf`
    // turned every error on it into a 503 forever.
    // Explicit NoSuchBucket → bucket doesn't exist.
    if code == "NoSuchBucket" {
        return StorageError::BucketNotFound(bucket.to_string());
    }
    // The backend refuses the bucket name: a client error, whatever the op. A HEAD has no
    // body, so a bare 400 on HeadBucket is the same refusal.
    if code == "InvalidBucketName"
        || (matches!(op, S3Op::HeadBucket) && status == Some(400) && code.is_empty())
    {
        return StorageError::InvalidBucketName(BACKEND_REFUSED_BUCKET_NAME.to_string());
    }
    // DeleteBucket on a bucket that still holds objects or old versions
    // (B2 keeps every version): a 409 to the client, not a 500.
    if code == "BucketNotEmpty" {
        return StorageError::BucketNotEmpty(bucket.to_string());
    }
    // The backend refuses the object as too large (S3: a single PUT above
    // 5 GiB, an object above 5 TiB; a provider's own cap): a client error
    // that a retry gets again, not a 500 or a 503. Any status.
    if code == "EntityTooLarge" {
        return StorageError::EntityTooLarge(format!(
            "The storage backend refused the object in bucket '{bucket}' as too large."
        ));
    }
    // The backend refuses the key's length: a client error, not a 500.
    if code == "KeyTooLongError" {
        return StorageError::KeyTooLong(BACKEND_REFUSED_KEY_TOO_LONG.to_string());
    }
    // The backend does not know the multipart upload: a 404 that is NOT a
    // missing key (it fell into `NoSuchKey` below).
    if code == "NoSuchUpload" {
        return StorageError::NoSuchUpload(format!("{op} on bucket '{bucket}'"));
    }
    // The backend refuses the key's characters (MinIO: a control character,
    // a space-only name, an over-long segment): a client error, not a 500.
    if matches!(code, "XMinioInvalidObjectName" | "InvalidObjectName") {
        return StorageError::InvalidKey(BACKEND_REFUSED_KEY_NAME.to_string());
    }
    // The backend gave up on the request (a slow body, a conflicting
    // operation in flight): a retry can succeed. Whatever the status is
    // (S3 answers 400 and 408 for RequestTimeout, 409 for OperationAborted).
    if matches!(code, "RequestTimeout" | "OperationAborted") {
        return StorageError::Transient(format!(
            "{op} failed (status={}): {code}: {detail}",
            status.unwrap_or(0)
        ));
    }
    // NoSuchKey (object-level 404) → NotFound, not a 500. This generic
    // classifier runs for ops without a typed error variant (e.g.
    // CopyObject, where the *source* key may have been deleted by a
    // concurrent request). Without this, such a benign race surfaced as
    // `S3(...)` → HTTP 500 instead of 404. The typed GET path already
    // does this via `classify_get_error`; this covers the rest. Guard on
    // the op NOT being bucket-level so a 404 on a bucket op stays a
    // BucketNotFound concern, not a key NotFound.
    if !op.is_bucket_level() && (code == "NoSuchKey" || matches!(status, Some(404))) {
        return StorageError::NotFound(format!("in bucket '{bucket}'"));
    }
    // Bucket-level 404 → the bucket is absent. HEAD responses carry NO
    // body, so the NoSuchBucket marker check above can never match for
    // HeadBucket — and S3 semantics define a HeadBucket 404 as "bucket
    // does not exist". Without this, a bare 404 fell into `S3(...)`,
    // which routing treats as TRANSIENT: an unrouted bucket became
    // "transiently" unroutable forever and backend discovery never ran
    // (the beshu-b2 incident).
    if op.is_bucket_level() && matches!(status, Some(404)) {
        return StorageError::BucketNotFound(bucket.to_string());
    }
    // Some S3-compatible providers (MinIO, Ceph) return 403 for non-existent
    // buckets to prevent bucket enumeration. Only treat 403 as BucketNotFound
    // if the operation is bucket-level. Object-level 403 errors are genuine
    // AccessDenied and should not be misclassified.
    if let Some(s) = status {
        // 416: the range starts at or past the object's end. Every
        // ranged read (passthrough range, the encrypting wrapper's
        // second read, chunked frames) answers the client 416, not 500.
        if s == 416 {
            return StorageError::InvalidRange(format!("{op} on bucket '{bucket}': {detail}"));
        }
        if s == 403 && bucket_level_403_means_absent(op, code) {
            return StorageError::BucketNotFound(bucket.to_string());
        }
        // E-P1-1: 503 SlowDown is the AWS-spec transient throttle
        // signal. Map to a dedicated `Throttled` variant so the
        // API layer can surface 503 SlowDown to the caller —
        // pre-fix this fell into `S3(...)` → catch-all in
        // `api/errors.rs` → 500 InternalError, which AWS SDKs
        // treat as permanent and DON'T back off on. Real
        // production load against a back-pressuring backend
        // would cascade into client retry storms with no
        // throttle propagation. Also catches `SlowDown` literal
        // in the SDK error body when the upstream returns it
        // without a 503 status (some implementations).
        // 429 Too Many Requests is the throttle signal from Backblaze B2 and
        // Cloudflare R2 (and some S3-compatibles) where AWS uses 503 SlowDown.
        // Classify it the same, or it falls into the S3(...) catch-all → 500,
        // which SDKs treat as permanent and don't back off on.
        if s == 503 || s == 429 || code == "SlowDown" {
            return StorageError::Throttled(format!("{} throttled (status={}): {}", op, s, detail));
        }
        if s == 507 || code_is_quota(code) {
            return StorageError::QuotaExceeded(format!("{op} failed (status={s}): {detail}"));
        }
        if s == 403 {
            return StorageError::AccessDenied(format!("{op} failed (status=403): {detail}"));
        }
        // The bucket lives behind another endpoint: every request fails
        // the same way, as a refused one does.
        if s == 301 || code == "PermanentRedirect" {
            return StorageError::AccessDenied(format!("{op} failed (status={s}): {detail}"));
        }
        // A server-side fault a retry can clear (500 InternalError, 502,
        // 504). 503 is `Throttled` above.
        if matches!(s, 500 | 502 | 504) {
            return StorageError::Transient(format!("{op} failed (status={s}): {detail}"));
        }
    } else if code == "SlowDown" {
        return StorageError::Throttled(format!("{} throttled: {}", op, detail));
    } else if code_is_quota(code) {
        return StorageError::QuotaExceeded(format!("{op} failed (status=0): {detail}"));
    }
    // A bucket request that the backend refuses with an S3 code (400, 409):
    // the client's fault, not a 500. A bare status or a code of the proxy's
    // own credentials or region stays a sanitised 500.
    if let Some(s @ (400 | 409)) = status {
        if op.names_a_client_bucket() && !code.is_empty() && !code_is_proxy_side_fault(code) {
            return StorageError::ClientRefused {
                status: s,
                code: clean_code(code),
            };
        }
    }
    // The response came back but broke off or could not be read.
    if response_error {
        return StorageError::Transient(format!("{op} failed (status=0): {detail}"));
    }
    StorageError::S3(format!(
        "{} failed (status={}): {}",
        op,
        status.unwrap_or(0),
        detail
    ))
}

/// Pure: an S3 error code that means "storage cap or quota used up".
fn code_is_quota(code: &str) -> bool {
    matches!(
        code,
        "QuotaExceeded" | "XMinioAdminBucketQuotaExceeded" | "InsufficientStorage" | "cap_exceeded"
    )
}

/// How a failed fenced write reads.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum FencedWriteVerdict {
    /// 412: another writer changed reference.bin — never overwrite it.
    Lost,
    /// 501: the backend has no conditional writes (B2). Non-CAS backends are
    /// refused for multi-instance delta storage, so today's unconditional
    /// write is the right fallback.
    Unsupported,
    /// Not about the condition (or no condition was sent).
    Other,
}

/// Pure: classify a failed write by its SDK signal (status + code).
pub(super) fn fenced_write_verdict(fence: &RefFence, signal: &str) -> FencedWriteVerdict {
    let conditional = match fence {
        RefFence::Unfenced => false,
        RefFence::Absent => true,
        RefFence::ETag(e) => !e.is_empty(),
    };
    if !conditional {
        FencedWriteVerdict::Other
    } else if crate::coordination::cas::conditional_write_lost(signal) {
        FencedWriteVerdict::Lost
    } else if crate::config_db_sync::is_not_implemented(signal) {
        FencedWriteVerdict::Unsupported
    } else {
        FencedWriteVerdict::Other
    }
}

/// What a failed conditional `DeleteObject` means.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum ConditionalDeleteVerdict {
    /// 412/409: the object is not the version we checked.
    Changed,
    /// 501: the backend has no conditional delete.
    Unsupported,
    Other,
}

/// Pure: classify a failed conditional delete from its error signal.
pub(super) fn conditional_delete_verdict(signal: &str) -> ConditionalDeleteVerdict {
    if crate::coordination::cas::conditional_write_lost(signal) {
        ConditionalDeleteVerdict::Changed
    } else if crate::config_db_sync::is_not_implemented(signal) {
        ConditionalDeleteVerdict::Unsupported
    } else {
        ConditionalDeleteVerdict::Other
    }
}

/// Pure: a CreateBucket refused because the bucket exists. The caller's own
/// bucket is a success (idempotent: the us-east-1 answer and what the
/// filesystem backend gives), someone else's is `AlreadyExists` (409
/// BucketAlreadyExists). `None`: not a conflict, classify as usual.
pub(super) fn classify_create_bucket_conflict(
    bucket: &str,
    code: Option<&str>,
) -> Option<Result<(), StorageError>> {
    match code {
        Some("BucketAlreadyOwnedByYou") => Some(Ok(())),
        Some("BucketAlreadyExists") => Some(Err(StorageError::AlreadyExists(bucket.to_string()))),
        _ => None,
    }
}

#[cfg(test)]
mod prefix_refusal_tests {
    use super::refuses_prefix_as_a_name;

    /// Only an answer that refuses the PREFIX as a name lets a probe show
    /// the prefix unchecked. Every other answer is an error of the page.
    #[test]
    fn only_a_name_refusal_lets_the_probe_show_a_prefix() {
        let table: &[(&str, bool)] = &[
            ("XMinioInvalidResourceName", true),
            // A bad continuation token or `max-keys` gets this code too.
            ("InvalidArgument", false),
            ("InvalidResourceName", false),
            ("SlowDown", false),
            ("InternalError", false),
            ("AccessDenied", false),
            ("SignatureDoesNotMatch", false),
            ("NoSuchBucket", false),
            ("RequestTimeout", false),
            ("", false),
        ];
        for (code, want) in table {
            assert_eq!(refuses_prefix_as_a_name(code), *want, "{code}");
        }
    }
}
