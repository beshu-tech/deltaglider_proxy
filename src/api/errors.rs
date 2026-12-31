// SPDX-License-Identifier: BUSL-1.1

//! S3 error types and XML responses

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use thiserror::Error;

/// Escape XML special characters for embedding user-controlled
/// strings in S3 error responses. Lives here (rather than a separate
/// `xml` module) because this is the only remaining consumer once
/// the axum response builders moved into the s3s adapter.
fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

impl From<&crate::admission::Refusal> for S3Error {
    fn from(refusal: &crate::admission::Refusal) -> Self {
        S3Error::Refused {
            status: refusal.status(),
            message: refusal.message(),
        }
    }
}

/// The S3 error code of an admission `reject` answer with `status`: the
/// code S3 uses for that status where there is one, else `Rejected`.
pub(crate) fn reject_error_code(status: StatusCode) -> &'static str {
    match status.as_u16() {
        400 => "InvalidRequest",
        403 => "AccessDenied",
        404 => "NoSuchKey",
        405 => "MethodNotAllowed",
        429 | 503 => "SlowDown",
        501 => "NotImplemented",
        _ => "Rejected",
    }
}

/// An S3 XML error answer with any status, code and message: the shape
/// the S3 SDKs parse (an SDK cannot read a plain-text error body, so its
/// message would be lost). Same XML and `x-amz-request-id` header as
/// [`S3Error`]'s answers.
pub(crate) fn xml_error_response(status: StatusCode, code: &str, message: &str) -> Response {
    let request_id = uuid::Uuid::new_v4().to_string();
    let body = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<Error>
    <Code>{}</Code>
    <Message>{}</Message>
    <Resource></Resource>
    <RequestId>{}</RequestId>
</Error>"#,
        escape_xml(code),
        escape_xml(message),
        request_id
    );
    let mut response = (status, [("Content-Type", "application/xml")], body).into_response();
    if let Ok(value) = axum::http::HeaderValue::from_str(&request_id) {
        response.headers_mut().insert("x-amz-request-id", value);
    }
    response
}

/// The response header that carries the text of an admission `reject` (percent-encoded):
/// a HEAD answer has no body, so a client reads the operator's words here.
pub(crate) const REJECT_MESSAGE_HEADER: &str = "x-deltaglider-reject-message";

/// Put `message` in [`REJECT_MESSAGE_HEADER`] (percent-encoded: a header value is ASCII).
pub(crate) fn set_reject_message(headers: &mut axum::http::HeaderMap, message: &str) {
    if let Ok(value) = axum::http::HeaderValue::from_str(&urlencoding::encode(message)) {
        headers.insert(REJECT_MESSAGE_HEADER, value);
    }
}

/// The `Retry-After` of a 503, in seconds. A caller that knows the real wait
/// (the auth lockout) replaces it.
pub(crate) const RETRY_AFTER_SECS: u64 = 5;

/// Give a 503 on the S3 surface its `Retry-After`, whoever built it: the
/// `From<S3Error>` bridge, the s3s access hook, a replayed multipart
/// completion. A header that is already there (the auth lockout's real
/// wait) stays. It runs on the response because an s3s error's own header
/// map replaces every response header, `Content-Type` included.
pub(crate) fn ensure_retry_after(status: StatusCode, headers: &mut axum::http::HeaderMap) {
    if status == StatusCode::SERVICE_UNAVAILABLE
        && !headers.contains_key(axum::http::header::RETRY_AFTER)
    {
        headers.insert(axum::http::header::RETRY_AFTER, RETRY_AFTER_SECS.into());
    }
}

/// The response header that names why a request was refused, for a client
/// that must tell "uploads are paused" from a busy server.
pub(crate) const REASON_HEADER: &str = "x-deltaglider-reason";

const UPLOADS_PAUSED_REASON_VALUE: axum::http::HeaderValue =
    axum::http::HeaderValue::from_static(crate::disk_watch::UPLOADS_PAUSED_REASON);

/// The client text of a 503 for a transient backend fault. The cause can
/// carry backend detail, so it goes to the log only.
const TRANSIENT_503: &str =
    "The storage backend failed while it served this request. A retry can succeed.";

/// The client text of a 503 for a full disk. The path stays in the log.
pub(crate) const DISK_FULL_503: &str = "The storage backend is out of space. Free space on it; \
     a retry can succeed after that.";

/// A full disk answers 503 ServiceUnavailable (not `SlowDown`: nothing
/// throttles, and `SlowDown` makes adaptive SDKs slow all their requests).
/// The cause goes to the log; the client text names the condition.
fn disk_full_503(cause: &str) -> S3Error {
    tracing::error!("disk full answered 503, cause: {cause}");
    S3Error::ServiceUnavailable(DISK_FULL_503.to_string())
}

/// The client text of a 503 for a used-up storage quota of the backend.
pub(crate) const QUOTA_503: &str = "The storage backend refuses writes because its storage cap or \
     quota is used up. Raise the cap or free space; a retry can succeed after that.";

/// S3 API errors
#[derive(Debug, Error)]
pub enum S3Error {
    #[error("NoSuchKey: The specified key does not exist.")]
    NoSuchKey(String),

    #[error("NoSuchBucket: The specified bucket does not exist.")]
    NoSuchBucket(String),

    #[error("BucketNotEmpty: The bucket you tried to delete is not empty: {0}")]
    BucketNotEmpty(String),

    #[error("BucketAlreadyExists: The requested bucket name is not available.")]
    BucketAlreadyExists(String),

    /// The request is not valid in the current state of the bucket: a final
    /// answer (409), never retried.
    #[error("InvalidBucketState: {0}")]
    InvalidBucketState(String),

    #[error("EntityTooLarge: {}", too_large_text(.size, .max, .limit))]
    EntityTooLarge {
        size: u64,
        max: u64,
        limit: crate::config::limits::SizeLimit,
    },

    /// `EntityTooLarge` whose message names the limit (and how to raise it).
    #[error("EntityTooLarge: {0}")]
    EntityTooLargeReason(String),

    #[error("InternalError: {0}")]
    InternalError(String),

    #[error("InvalidArgument: {0}")]
    InvalidArgument(String),

    #[error("KeyTooLongError: {0}")]
    KeyTooLong(String),

    /// User or stored metadata over the limit (400, S3 code `MetadataTooLarge`).
    #[error("MetadataTooLarge: {0}")]
    MetadataTooLarge(String),

    #[error("InvalidRequest: {0}")]
    InvalidRequest(String),

    #[error("NoSuchUpload: The specified multipart upload does not exist.")]
    NoSuchUpload(String),

    #[error("InvalidPart: {0}")]
    InvalidPart(String),

    #[error("InvalidPartOrder: The list of parts was not in ascending order.")]
    InvalidPartOrder,

    #[error("BadDigest: The Content-MD5 you specified did not match what we received.")]
    BadDigest,

    /// `Content-MD5` that is not base64 (400).
    #[error("InvalidDigest: The Content-MD5 you specified is not valid.")]
    InvalidDigest,

    /// The body ended before the length the request declared (400).
    #[error("IncompleteBody: {0}")]
    IncompleteBody(String),

    /// An aws-chunked body announced trailing headers and sent none (400).
    #[error("MalformedTrailerError: {0}")]
    MalformedTrailer(String),

    /// The body was sent too slowly: it ended after a stall window (400).
    #[error("RequestTimeout: {0}")]
    RequestTimeout(String),

    /// The request declares no body length (411).
    #[error("MissingContentLength: You must provide the Content-Length HTTP header.")]
    MissingContentLength,

    /// `BadDigest` whose message names the checksum (`x-amz-checksum-*`).
    #[error("BadDigest: {0}")]
    BadDigestReason(String),

    #[error("NotImplemented: {0}")]
    NotImplemented(String),

    #[error("AccessDenied: Access Denied")]
    AccessDenied,

    /// AccessDenied with a specific reason in the `<Message>` (S3 code stays
    /// `AccessDenied`). Used by the admission chain so a denied client sees
    /// which block fired (`admission-deny:<block>`) — a deliberate operator
    /// debugging affordance, asserted by `tests/admission_test.rs`.
    #[error("{0}")]
    AccessDeniedReason(String),

    /// A presigned link used after its lifetime: S3's `AccessDenied` with the
    /// message `Request has expired`, plus the `Expires` and `ServerTime` fields.
    #[error("Request has expired")]
    RequestExpired {
        expires: String,
        server_time: String,
    },

    /// A resource that an admission `deny` / `reject` block refuses: the
    /// block's status (403 for `deny`) and message, as on the request line.
    #[error("{message}")]
    Refused { status: u16, message: String },

    #[error("SignatureDoesNotMatch: The request signature we calculated does not match the signature you provided.")]
    SignatureDoesNotMatch,

    #[error("SlowDown: Please reduce your request rate.")]
    SlowDown(String),

    #[error("RequestTimeTooSkewed: The difference between the request time and the server's time is too large.")]
    RequestTimeTooSkewed,

    #[error("InvalidBucketName: The specified bucket is not valid.")]
    InvalidBucketName(String),

    #[error("InvalidRange: The requested range is not satisfiable.")]
    InvalidRange,

    #[error("PreconditionFailed: At least one of the pre-conditions you specified did not hold.")]
    PreconditionFailed,

    /// 503 Service Unavailable with an operator-facing recovery message.
    /// Used when the proxy cannot serve S3 traffic (e.g. config DB locked).
    #[error("ServiceUnavailable: {0}")]
    ServiceUnavailable(String),

    /// The disk gate refuses new writes: `503 ServiceUnavailable` with the
    /// fixed text and `x-deltaglider-reason: uploads-paused`. It carries no
    /// detail, so a path or a figure cannot reach a client through it.
    #[error("ServiceUnavailable: {}", crate::disk_watch::UPLOADS_PAUSED_MESSAGE)]
    UploadsPaused,

    /// A refusal of the write gates (`maintenance::gate::verdict`): the
    /// answer of `error`, plus `x-deltaglider-reason: <reason>`.
    #[error("{error}")]
    Gated {
        reason: &'static str,
        error: Box<S3Error>,
    },
}

impl S3Error {
    /// Get the S3 error code
    pub fn code(&self) -> &'static str {
        match self {
            S3Error::NoSuchKey(_) => "NoSuchKey",
            S3Error::NoSuchBucket(_) => "NoSuchBucket",
            S3Error::BucketNotEmpty(_) => "BucketNotEmpty",
            S3Error::BucketAlreadyExists(_) => "BucketAlreadyExists",
            S3Error::InvalidBucketState(_) => "InvalidBucketState",
            S3Error::EntityTooLarge { .. } | S3Error::EntityTooLargeReason(_) => "EntityTooLarge",
            S3Error::InternalError(_) => "InternalError",
            S3Error::InvalidArgument(_) => "InvalidArgument",
            S3Error::KeyTooLong(_) => "KeyTooLongError",
            S3Error::MetadataTooLarge(_) => "MetadataTooLarge",
            S3Error::InvalidRequest(_) => "InvalidRequest",
            S3Error::NoSuchUpload(_) => "NoSuchUpload",
            S3Error::InvalidPart(_) => "InvalidPart",
            S3Error::InvalidPartOrder => "InvalidPartOrder",
            S3Error::BadDigest | S3Error::BadDigestReason(_) => "BadDigest",
            S3Error::InvalidDigest => "InvalidDigest",
            S3Error::IncompleteBody(_) => "IncompleteBody",
            S3Error::MalformedTrailer(_) => "MalformedTrailerError",
            S3Error::RequestTimeout(_) => "RequestTimeout",
            S3Error::MissingContentLength => "MissingContentLength",
            S3Error::NotImplemented(_) => "NotImplemented",
            S3Error::AccessDenied => "AccessDenied",
            S3Error::AccessDeniedReason(_) | S3Error::RequestExpired { .. } => "AccessDenied",
            S3Error::Refused { .. } => reject_error_code(self.status_code()),
            S3Error::SignatureDoesNotMatch => "SignatureDoesNotMatch",
            S3Error::SlowDown(_) => "SlowDown",
            S3Error::RequestTimeTooSkewed => "RequestTimeTooSkewed",
            S3Error::InvalidBucketName(_) => "InvalidBucketName",
            S3Error::InvalidRange => "InvalidRange",
            S3Error::PreconditionFailed => "PreconditionFailed",
            S3Error::ServiceUnavailable(_) => "ServiceUnavailable",
            S3Error::UploadsPaused => "ServiceUnavailable",
            S3Error::Gated { error, .. } => error.code(),
        }
    }

    /// Get the HTTP status code
    pub fn status_code(&self) -> StatusCode {
        match self {
            S3Error::NoSuchKey(_) => StatusCode::NOT_FOUND,
            S3Error::NoSuchBucket(_) => StatusCode::NOT_FOUND,
            S3Error::BucketNotEmpty(_) => StatusCode::CONFLICT,
            S3Error::BucketAlreadyExists(_) => StatusCode::CONFLICT,
            S3Error::InvalidBucketState(_) => StatusCode::CONFLICT,
            // AWS answers EntityTooLarge with 400, also for a POST above the
            // policy's content-length range. Every path of the proxy agrees.
            S3Error::EntityTooLarge { .. } | S3Error::EntityTooLargeReason(_) => {
                StatusCode::BAD_REQUEST
            }
            S3Error::InternalError(_) => StatusCode::INTERNAL_SERVER_ERROR,
            S3Error::InvalidArgument(_) => StatusCode::BAD_REQUEST,
            S3Error::KeyTooLong(_) => StatusCode::BAD_REQUEST,
            S3Error::MetadataTooLarge(_) => StatusCode::BAD_REQUEST,
            S3Error::InvalidRequest(_) => StatusCode::BAD_REQUEST,
            S3Error::NoSuchUpload(_) => StatusCode::NOT_FOUND,
            S3Error::InvalidPart(_) => StatusCode::BAD_REQUEST,
            S3Error::InvalidPartOrder => StatusCode::BAD_REQUEST,
            S3Error::BadDigest | S3Error::BadDigestReason(_) => StatusCode::BAD_REQUEST,
            S3Error::InvalidDigest
            | S3Error::IncompleteBody(_)
            | S3Error::MalformedTrailer(_)
            | S3Error::RequestTimeout(_) => StatusCode::BAD_REQUEST,
            S3Error::MissingContentLength => StatusCode::LENGTH_REQUIRED,
            S3Error::NotImplemented(_) => StatusCode::NOT_IMPLEMENTED,
            S3Error::AccessDenied => StatusCode::FORBIDDEN,
            S3Error::AccessDeniedReason(_) | S3Error::RequestExpired { .. } => {
                StatusCode::FORBIDDEN
            }
            S3Error::Refused { status, .. } => {
                StatusCode::from_u16(*status).unwrap_or(StatusCode::FORBIDDEN)
            }
            S3Error::SignatureDoesNotMatch => StatusCode::FORBIDDEN,
            S3Error::SlowDown(_) => StatusCode::SERVICE_UNAVAILABLE,
            S3Error::RequestTimeTooSkewed => StatusCode::FORBIDDEN,
            S3Error::InvalidBucketName(_) => StatusCode::BAD_REQUEST,
            S3Error::InvalidRange => StatusCode::RANGE_NOT_SATISFIABLE,
            S3Error::PreconditionFailed => StatusCode::PRECONDITION_FAILED,
            S3Error::ServiceUnavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
            S3Error::UploadsPaused => StatusCode::SERVICE_UNAVAILABLE,
            S3Error::Gated { error, .. } => error.status_code(),
        }
    }

    /// The `Retry-After` of a 503 (`SlowDown`, `ServiceUnavailable`): both
    /// say that a retry can succeed. `None` for every other answer.
    pub fn retry_after_secs(&self) -> Option<u64> {
        match self {
            S3Error::Gated { error, .. } => error.retry_after_secs(),
            S3Error::SlowDown(_) | S3Error::ServiceUnavailable(_) | S3Error::UploadsPaused => {
                Some(RETRY_AFTER_SECS)
            }
            _ => None,
        }
    }

    /// The `x-deltaglider-reason` of a refusal of the write gates.
    pub fn refusal_reason(&self) -> Option<&'static str> {
        match self {
            S3Error::UploadsPaused => Some(crate::disk_watch::UPLOADS_PAUSED_REASON),
            S3Error::Gated { reason, .. } => Some(reason),
            _ => None,
        }
    }

    /// Generate XML error response with a unique request ID.
    pub fn to_xml(&self, request_id: &str) -> String {
        // The disk-full text is the same fixed sentence on every wire path.
        let message = match self {
            S3Error::UploadsPaused => crate::disk_watch::UPLOADS_PAUSED_MESSAGE.to_string(),
            S3Error::Gated { error, .. } => return error.to_xml(request_id),
            // The sentence of the naming rule that the name breaks.
            S3Error::InvalidBucketName(why) if !why.is_empty() => why.clone(),
            other => other.to_string(),
        };
        let resource = match self {
            S3Error::NoSuchKey(key) => escape_xml(key),
            S3Error::NoSuchBucket(bucket) => escape_xml(bucket),
            _ => String::new(),
        };

        let times = match self {
            S3Error::RequestExpired {
                expires,
                server_time,
            } => format!(
                "\n    <Expires>{}</Expires>\n    <ServerTime>{}</ServerTime>",
                escape_xml(expires),
                escape_xml(server_time)
            ),
            _ => String::new(),
        };

        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<Error>
    <Code>{}</Code>
    <Message>{}</Message>{}
    <Resource>{}</Resource>
    <RequestId>{}</RequestId>
</Error>"#,
            self.code(),
            escape_xml(&message),
            times,
            resource,
            request_id
        )
    }
}

impl IntoResponse for S3Error {
    fn into_response(self) -> Response {
        let status = self.status_code();
        let request_id = uuid::Uuid::new_v4().to_string();

        let body = self.to_xml(&request_id);

        let retry_after = self.retry_after_secs();
        let reason = self.refusal_reason();
        let mut response = (status, [("Content-Type", "application/xml")], body).into_response();
        response.headers_mut().insert(
            "x-amz-request-id",
            axum::http::HeaderValue::from_str(&request_id).unwrap(),
        );
        if let Some(reason) = reason {
            response
                .headers_mut()
                .insert(REASON_HEADER, axum::http::HeaderValue::from_static(reason));
        }
        if let Some(secs) = retry_after {
            response
                .headers_mut()
                .insert(axum::http::header::RETRY_AFTER, secs.into());
        }
        if let S3Error::Refused { message, .. } = &self {
            set_reject_message(response.headers_mut(), message);
        }
        response
    }
}

/// THE mapping from the proxy's error vocabulary to the s3s wire error.
/// Exhaustive on purpose: a new variant cannot fall into a silent 500.
/// It sets no headers: s3s replaces every response header with an error's
/// own header map, so a 503's `Retry-After` comes from
/// `ensure_retry_after` on the response instead.
impl From<S3Error> for s3s::S3Error {
    fn from(err: S3Error) -> Self {
        xml_safe_message(wire_error(err))
    }
}

/// `err` with its message shown by `xml_text::neutralise`: a message that echoes
/// a key must not turn the answer into a 500 (s3s refuses a control character).
pub(crate) fn xml_safe_message(mut err: s3s::S3Error) -> s3s::S3Error {
    if let Some(shown) = err.message().and_then(|m| {
        crate::xml_text::first_unsafe(m).map(|_| crate::xml_text::neutralise(m).into_owned())
    }) {
        err.set_message(shown);
    }
    err
}

fn wire_error(err: S3Error) -> s3s::S3Error {
    match err {
        S3Error::NoSuchKey(_) => s3s::s3_error!(NoSuchKey),
        S3Error::NoSuchBucket(_) => s3s::s3_error!(NoSuchBucket),
        S3Error::BucketAlreadyExists(_) => s3s::s3_error!(BucketAlreadyExists),
        S3Error::BucketNotEmpty(_) => s3s::s3_error!(BucketNotEmpty),
        S3Error::InvalidBucketState(msg) => s3s::s3_error!(InvalidBucketState, "{}", msg),
        S3Error::EntityTooLarge { size, max, limit } => {
            s3s::s3_error!(EntityTooLarge, "{}", too_large_text(&size, &max, &limit))
        }
        S3Error::EntityTooLargeReason(msg) => s3s::s3_error!(EntityTooLarge, "{}", msg),
        S3Error::InvalidArgument(msg) => s3s::s3_error!(InvalidArgument, "{}", msg),
        S3Error::KeyTooLong(msg) => s3s::s3_error!(KeyTooLongError, "{}", msg),
        S3Error::MetadataTooLarge(msg) => s3s::s3_error!(MetadataTooLarge, "{}", msg),
        S3Error::InvalidRequest(msg) => s3s::s3_error!(InvalidRequest, "{}", msg),
        S3Error::NoSuchUpload(id) => {
            // Multipart upload state is in-memory and PER-INSTANCE. Behind a
            // non-sticky load balancer, an UploadPart/Complete that lands on a
            // different node than CreateMultipartUpload sees no such upload —
            // indistinguishable, to the client, from a genuinely-missing id. The
            // proxy can't tell the two apart, so we don't warn (would spam
            // single-instance logs on legitimate retries-after-abort), but we DO
            // enrich the client-visible message so an operator behind an LB has a
            // pointer instead of a bare NoSuchUpload. debug-level for diagnosis.
            tracing::debug!("NoSuchUpload for upload_id={id} (multipart state is per-instance)");
            s3s::s3_error!(
                NoSuchUpload,
                "the upload id is unknown to this instance; multipart upload state is \
                     per-instance — behind a load balancer, pin multipart requests to one \
                     node (sticky sessions)"
            )
        }
        S3Error::InvalidPart(msg) => s3s::s3_error!(InvalidPart, "{}", msg),
        S3Error::InvalidPartOrder => s3s::s3_error!(InvalidPartOrder),
        S3Error::InvalidBucketName(msg) => s3s::s3_error!(InvalidBucketName, "{}", msg),
        S3Error::AccessDenied => s3s::s3_error!(AccessDenied),
        S3Error::AccessDeniedReason(msg) => s3s::s3_error!(AccessDenied, "{}", msg),
        S3Error::RequestExpired { .. } => s3s::s3_error!(AccessDenied, "Request has expired"),
        S3Error::Refused { status, message } => {
            use s3s::S3ErrorCode as Code;
            let status = StatusCode::from_u16(status).unwrap_or(StatusCode::FORBIDDEN);
            let code = match status.as_u16() {
                400 => Code::InvalidRequest,
                403 => Code::AccessDenied,
                404 => Code::NoSuchKey,
                405 => Code::MethodNotAllowed,
                429 | 503 => Code::SlowDown,
                501 => Code::NotImplemented,
                _ => Code::Custom("Rejected".into()),
            };
            let mut err = s3s::S3Error::with_message(code, message);
            err.set_status_code(status);
            err
        }
        S3Error::PreconditionFailed => s3s::s3_error!(PreconditionFailed),
        S3Error::NotImplemented(msg) => s3s::s3_error!(NotImplemented, "{}", msg),
        S3Error::InvalidRange => s3s::s3_error!(InvalidRange),
        S3Error::BadDigest => s3s::s3_error!(BadDigest),
        S3Error::BadDigestReason(msg) => s3s::s3_error!(BadDigest, "{}", msg),
        S3Error::InvalidDigest => s3s::s3_error!(InvalidDigest),
        S3Error::IncompleteBody(msg) => s3s::s3_error!(IncompleteBody, "{}", msg),
        S3Error::MalformedTrailer(msg) => s3s::s3_error!(MalformedTrailerError, "{}", msg),
        S3Error::RequestTimeout(msg) => s3s::s3_error!(RequestTimeout, "{}", msg),
        S3Error::MissingContentLength => s3s::s3_error!(MissingContentLength),
        S3Error::SignatureDoesNotMatch => s3s::s3_error!(SignatureDoesNotMatch),
        S3Error::RequestTimeTooSkewed => s3s::s3_error!(RequestTimeTooSkewed),
        // 503 SlowDown must reach the wire as SlowDown — AWS SDKs back off on
        // it; a 500 InternalError is treated as permanent instead.
        S3Error::SlowDown(msg) => s3s::s3_error!(SlowDown, "{}", msg),
        // A backend that did not answer: 503 (retryable), naming the backend.
        S3Error::ServiceUnavailable(msg) => s3s::s3_error!(ServiceUnavailable, "{}", msg),
        S3Error::Gated { reason, error } => {
            let mut headers = axum::http::HeaderMap::new();
            headers.insert(REASON_HEADER, axum::http::HeaderValue::from_static(reason));
            crate::s3_adapter_s3s::error_with_headers(s3s::S3Error::from(*error), headers)
        }
        S3Error::UploadsPaused => {
            let mut headers = axum::http::HeaderMap::new();
            headers.insert(REASON_HEADER, UPLOADS_PAUSED_REASON_VALUE);
            crate::s3_adapter_s3s::error_with_headers(
                s3s::s3_error!(
                    ServiceUnavailable,
                    "{}",
                    crate::disk_watch::UPLOADS_PAUSED_MESSAGE
                ),
                headers,
            )
        }
        other @ S3Error::InternalError(_) => {
            // The wire error carries only the code, so without this the
            // cause (upstream timeout, a storage I/O failure) is lost and
            // prod 500s are undebuggable. Logged once: a sanitised 500
            // was logged where it was made.
            if !other.cause_is_logged() {
                tracing::error!(error = %other, code = other.code(), "mapping engine error to 500 InternalError");
            }
            s3s::s3_error!(InternalError, "{}", other.code())
        }
    }
}

/// A source that cannot fail (a body already in memory).
impl From<std::convert::Infallible> for S3Error {
    fn from(never: std::convert::Infallible) -> Self {
        match never {}
    }
}

impl From<crate::deltaglider::EngineError> for s3s::S3Error {
    fn from(err: crate::deltaglider::EngineError) -> Self {
        S3Error::from(err).into()
    }
}

impl From<crate::storage::StorageError> for s3s::S3Error {
    fn from(err: crate::storage::StorageError) -> Self {
        S3Error::from(err).into()
    }
}

impl From<crate::deltaglider::ConditionalError> for s3s::S3Error {
    fn from(err: crate::deltaglider::ConditionalError) -> Self {
        S3Error::from(err).into()
    }
}

/// The client message for a key the filesystem backend cannot store.
pub(crate) const KEY_TOO_LONG_FS: &str = "Your key is too long for this storage backend: the \
     filesystem backend stores each '/'-separated part of a key as a file name of at most \
     255 bytes, including a '.delta' suffix on delta-compressed objects";

/// The client message for a key whose path is taken by the other kind of
/// entry on the filesystem backend (a directory where the object's file must
/// be, or a file where its parent directory must be).
pub(crate) const KEY_PATH_CONFLICT_FS: &str = "This key cannot be stored on the filesystem \
     backend: it stores key 'a' as a file and keys 'a/...' under a directory 'a', so an \
     object 'a' and an object under 'a/' cannot both exist. Delete the other object, or \
     use an S3 backend";

/// What a client reads when the backend throttles a request.
const BACKEND_BUSY: &str = "The backend is busy. Try again later.";

impl From<crate::storage::StorageError> for S3Error {
    fn from(err: crate::storage::StorageError) -> Self {
        match err {
            crate::storage::StorageError::NotFound(key) => S3Error::NoSuchKey(key),
            crate::storage::StorageError::InvalidKey(msg) => S3Error::InvalidArgument(msg),
            crate::storage::StorageError::KeyTooLong(msg) => S3Error::KeyTooLong(msg),
            crate::storage::StorageError::Io(e)
                if crate::storage::io_error_is_name_too_long(&e) =>
            {
                S3Error::KeyTooLong(KEY_TOO_LONG_FS.to_string())
            }
            crate::storage::StorageError::Io(e)
                if crate::storage::io_error_is_path_type_conflict(&e) =>
            {
                S3Error::InvalidRequest(KEY_PATH_CONFLICT_FS.to_string())
            }
            // A key that this proxy does not have: a 400 that names only the
            // key's public label, like S3 for an SSE-C object read without its
            // key (a retry cannot succeed). The detail (real bucket, an
            // example key, this proxy's key id) is for the log only.
            crate::storage::StorageError::KeyNotHeld { key, write, detail } => {
                tracing::error!("{detail}");
                S3Error::InvalidRequest(key_not_held_message(&key, write))
            }
            crate::storage::StorageError::MetadataTooLarge(msg) => S3Error::MetadataTooLarge(msg),
            crate::storage::StorageError::EntityTooLarge(msg)
            | crate::storage::StorageError::ConditionalMultipartRefused(msg) => {
                S3Error::EntityTooLargeReason(msg)
            }
            crate::storage::StorageError::InvalidRange(_) => S3Error::InvalidRange,
            crate::storage::StorageError::BucketNotFound(b) => S3Error::NoSuchBucket(b),
            crate::storage::StorageError::BucketNotEmpty(b) => S3Error::BucketNotEmpty(b),
            crate::storage::StorageError::InvalidBucketName(msg) => S3Error::InvalidBucketName(msg),
            crate::storage::StorageError::ClientRefused { status, code } => {
                let text = format!("The storage backend refused the request: {code}");
                if status == 409 {
                    S3Error::InvalidBucketState(text)
                } else {
                    S3Error::InvalidRequest(text)
                }
            }
            crate::storage::StorageError::AlreadyExists(b) => S3Error::BucketAlreadyExists(b),
            crate::storage::StorageError::TooLarge { size, max } => S3Error::EntityTooLarge {
                size,
                max,
                limit: crate::config::limits::SizeLimit::BackendObject,
            },
            // A full disk clears when the operator frees space: a 503 that
            // SDKs retry with backoff, with a text that names the cause. (An
            // S3 `InsufficientStorage` code does not exist; a 507 is no S3
            // answer.)
            crate::storage::StorageError::DiskFull => disk_full_503("storage write"),
            crate::storage::StorageError::Io(e) if crate::storage::io_error_is_disk_full(&e) => {
                disk_full_503(&e.to_string())
            }
            // E-P1-1: backend throttling propagates as a 503 SlowDown
            // so AWS-SDK clients honour the spec retry/backoff
            // contract. Pre-fix this fell into the catch-all below,
            // surfacing as a 500 InternalError that SDKs treat as
            // permanent.
            // The encryption witness refused the write: the message names
            // the mismatch, and a retry succeeds once the configs agree.
            crate::storage::StorageError::WritesRefused(msg) => S3Error::SlowDown(msg),
            // Final: no retry changes a reserved name.
            crate::storage::StorageError::BucketReserved(msg) => S3Error::InvalidBucketState(msg),
            crate::storage::StorageError::Throttled(_) => S3Error::SlowDown(BACKEND_BUSY.into()),
            // The message names the op and bucket (and the backend, when
            // S3Backend knows it), never credentials or endpoint URLs.
            crate::storage::StorageError::Unavailable(msg) => {
                S3Error::ServiceUnavailable(format!("the storage backend did not answer: {msg}"))
            }
            // A fault that a retry can clear (a backend 5xx, a response body
            // that broke off): 503, so the client knows that a retry is safe.
            crate::storage::StorageError::Transient(cause) => {
                tracing::error!("transient storage fault answered 503, cause: {cause}");
                S3Error::ServiceUnavailable(TRANSIENT_503.to_string())
            }
            // Retryable: another writer holds the lock past the wait, or the
            // copy source changed during the copy. `transfer.rs` reads both
            // as Busy.
            crate::storage::StorageError::Contended(msg)
            | crate::storage::StorageError::PreconditionFailed(msg) => {
                tracing::warn!("retryable storage conflict answered 503: {msg}");
                S3Error::SlowDown(
                    "Another request changed or holds this object; please retry.".to_string(),
                )
            }
            crate::storage::StorageError::QuotaExceeded(cause) => {
                tracing::error!("backend quota exceeded answered 503, cause: {cause}");
                S3Error::ServiceUnavailable(QUOTA_503.to_string())
            }
            // The backend lost a multipart upload that the PROXY owns (a copy
            // or migrate in flight); the client's own uploads live in memory.
            // `NoSuchUpload` would send the client to look for a sticky
            // session, so it is a 503 and the cause goes to the log.
            crate::storage::StorageError::NoSuchUpload(cause) => {
                tracing::error!("backend multipart upload vanished answered 503, cause: {cause}");
                S3Error::ServiceUnavailable(TRANSIENT_503.to_string())
            }
            // No client action helps: sanitised 500 (the cause is logged).
            // Named one by one so a new variant cannot reach here unmapped.
            e @ (crate::storage::StorageError::Io(_)
            | crate::storage::StorageError::Serialization(_)
            | crate::storage::StorageError::S3(_)
            | crate::storage::StorageError::AccessDenied(_)
            | crate::storage::StorageError::Encryption(_)
            | crate::storage::StorageError::Other(_)) => {
                S3Error::InternalError(sanitise_for_client(&e))
            }
        }
    }
}

/// The delta codec's errors on the wire: a timeout is retryable (a busier
/// host killed xdelta3), a size overrun is the client's, the rest is a
/// sanitised 500. Exhaustive.
impl From<crate::deltaglider::CodecError> for S3Error {
    fn from(err: crate::deltaglider::CodecError) -> Self {
        use crate::deltaglider::CodecError as C;
        match err {
            C::TimedOut(cause) => {
                tracing::error!("delta codec timed out, answered 503, cause: {cause}");
                S3Error::ServiceUnavailable(
                    "The delta codec timed out while it served this request. A retry can succeed."
                        .to_string(),
                )
            }
            C::TooLarge { size, max } => S3Error::EntityTooLarge {
                size: size as u64,
                max: max as u64,
                limit: crate::config::limits::SizeLimit::MaxObjectSize,
            },
            C::Io(e) if crate::storage::io_error_is_disk_full(&e) => disk_full_503(&e.to_string()),
            e @ (C::EncodeFailed(_) | C::DecodeFailed(_) | C::Io(_)) => {
                S3Error::InternalError(sanitise_for_client(&e))
            }
        }
    }
}

/// The client's text of a [`crate::storage::StorageError::KeyNotHeld`]:
/// the key's public label and what is refused, nothing else.
pub(crate) fn key_not_held_message(key: &str, write: bool) -> String {
    if write {
        format!(
            "This bucket holds objects that are encrypted with key {key}, which this proxy \
             does not have, so the proxy refuses to write to it. Reads and deletes still work."
        )
    } else {
        format!("This object is encrypted with key {key}, which this proxy does not have.")
    }
}

/// Translate backend error text into something safe to send to an S3
/// client. The full error is preserved for `tracing::error!` + the
/// audit ring; only the response body gets the sanitised version.
///
/// Motivated by E4 in the adversarial audit: backend `StorageError::Other`,
/// `EngineError::ChecksumMismatch`, and friends stringified into
/// response bodies could reveal computed/expected hashes, absolute
/// filesystem paths, or backend implementation details (MinIO debug
/// strings, S3 request IDs, xdelta3 stderr). None of that belongs in
/// a client's hands — they can't act on it, and it helps attackers
/// fingerprint the stack.
///
/// The return value is deliberately generic. Operators read the real
/// error in logs; clients see "Internal server error."
pub fn sanitise_for_client(err: &dyn std::fmt::Display) -> String {
    // Log the full detail exactly once per sanitisation; a caller that
    // logs 500s skips an error whose cause this line already carries
    // (`S3Error::cause_is_logged`). The default target (this module): the
    // log filter is a list of crate targets (`deltaglider_proxy=…`), and an
    // event under any other target is dropped, as the old
    // `dgp::sanitised_error` was.
    tracing::error!("sanitised 500, cause: {}", err);
    SANITISED_500.to_string()
}

/// The client text of a sanitised 500.
const SANITISED_500: &str = "Internal server error. See server logs for details.";

/// The client text of a refusal that no retry changes.
const NEVER_FITS: &str = "This request can never fit, so a retry does not help";

/// The text of a request above a size limit: the limit that it passed, the
/// setting that changes it, and that a retry does not help.
fn too_large_text(size: &u64, max: &u64, limit: &crate::config::limits::SizeLimit) -> String {
    format!(
        "a request of {size} bytes is above the limit of {max} bytes: {}. {NEVER_FITS}",
        limit.names()
    )
}

impl S3Error {
    /// THE decision of a refusal that a size budget makes: final or
    /// retryable. `needed`: the least that the request must hold of the
    /// budget when every other request holds nothing. `reach`: the most
    /// that the budget admits to this request in that case. Above it, no
    /// retry can succeed, so the answer is `EntityTooLarge` with `final_text`
    /// (it names the limit and how to change it). At or below it, the
    /// refusal depends on what the others hold now: `503 SlowDown` with
    /// `retry_text`. Every size limit of a request answers through here
    /// (guard `a_size_limit_refuses_through_one_function`).
    pub fn over_budget(needed: u64, reach: u64, final_text: String, retry_text: String) -> Self {
        if needed > reach {
            S3Error::never_fits(final_text)
        } else {
            S3Error::SlowDown(retry_text)
        }
    }

    /// THE final answer of a size limit: 400 `EntityTooLarge`, `text` names
    /// the limit, and the client learns that a retry does not help.
    pub fn never_fits(text: impl std::fmt::Display) -> Self {
        S3Error::EntityTooLargeReason(format!("{text}. {NEVER_FITS}"))
    }

    /// Is this the final answer of [`Self::over_budget`] (or any other
    /// `EntityTooLarge`)? A client must not retry it.
    pub fn is_never(&self) -> bool {
        matches!(
            self,
            S3Error::EntityTooLarge { .. } | S3Error::EntityTooLargeReason(_)
        )
    }

    /// THE answer to a copy whose source changed while it was copied: 503
    /// SlowDown, so the client retries, and the retry judges the new
    /// object.
    pub fn copy_source_changed() -> Self {
        S3Error::SlowDown("the copy source changed during the copy; retry the request".to_string())
    }

    /// True for a 500 whose cause `sanitise_for_client` already logged: a
    /// second log line would repeat only the generic client text.
    pub fn cause_is_logged(&self) -> bool {
        matches!(self, S3Error::InternalError(m) if m == SANITISED_500)
    }
}

#[cfg(test)]
mod tests {
    /// R23-3: the message of every error that carries text shows a control
    /// character, so a key in the text cannot turn the answer into a 500.
    #[test]
    fn every_message_carrying_error_shows_a_control_character() {
        let bad = || "key 'a\u{1}b' is refused".to_string();
        let errors = [
            S3Error::InvalidBucketState(bad()),
            S3Error::EntityTooLargeReason(bad()),
            S3Error::InvalidArgument(bad()),
            S3Error::KeyTooLong(bad()),
            S3Error::MetadataTooLarge(bad()),
            S3Error::InvalidRequest(bad()),
            S3Error::InvalidPart(bad()),
            S3Error::InvalidBucketName(bad()),
            S3Error::AccessDeniedReason(bad()),
            S3Error::Refused {
                status: 400,
                message: bad(),
            },
            S3Error::NotImplemented(bad()),
            S3Error::BadDigestReason(bad()),
            S3Error::IncompleteBody(bad()),
            S3Error::MalformedTrailer(bad()),
            S3Error::RequestTimeout(bad()),
            S3Error::SlowDown(bad()),
            S3Error::ServiceUnavailable(bad()),
        ];
        for err in errors {
            let label = format!("{err:?}");
            let wire = s3s::S3Error::from(err);
            let said = wire.message().unwrap_or_default();
            assert!(said.contains("a⟨U+0001⟩b"), "{label}: {said}");
            assert!(crate::xml_text::first_unsafe(said).is_none(), "{label}");
        }
        let clean = s3s::S3Error::from(S3Error::InvalidArgument("tab\there".into()));
        assert_eq!(clean.message(), Some("tab\there"), "a tab stays");
    }

    /// THE decision of a size budget: a need above what the idle budget
    /// admits is final (400, names the limit), at or below it is a retry.
    #[test]
    fn over_budget_is_final_only_above_the_idle_reach() {
        let at = S3Error::over_budget(10, 10, "final".into(), "retry".into());
        assert!(
            matches!(&at, S3Error::SlowDown(m) if m == "retry"),
            "{at:?}"
        );
        assert!(!at.is_never());
        let above = S3Error::over_budget(11, 10, "limit X".into(), "retry".into());
        assert!(above.is_never());
        assert_eq!(above.status_code(), StatusCode::BAD_REQUEST);
        assert_eq!(above.code(), "EntityTooLarge");
        let text = above.to_string();
        assert!(
            text.contains("limit X") && text.contains("never fit"),
            "{text}"
        );
        // A request of a size above a limit names its setting on the wire.
        let too_large = S3Error::EntityTooLarge {
            size: 9,
            max: 5,
            limit: crate::config::limits::SizeLimit::MaxObjectSize,
        };
        assert!(too_large.is_never());
        assert!(too_large.to_string().contains("DGP_MAX_OBJECT_SIZE"));
        let wire: s3s::S3Error = too_large.into();
        assert!(wire.message().unwrap_or("").contains("DGP_MAX_OBJECT_SIZE"));
    }

    use super::*;

    /// An admission `reject` answers an S3 XML error that an SDK parses:
    /// the operator's text is the `<Message>`, escaped.
    #[tokio::test]
    async fn a_reject_answer_is_an_s3_xml_error() {
        let status = StatusCode::SERVICE_UNAVAILABLE;
        let response = xml_error_response(status, reject_error_code(status), "back <soon> & ok");
        assert_eq!(response.status(), status);
        assert!(response.headers().contains_key("x-amz-request-id"));
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = String::from_utf8(body.to_vec()).unwrap();
        assert!(body.contains("<Code>SlowDown</Code>"), "{body}");
        assert!(
            body.contains("<Message>back &lt;soon&gt; &amp; ok</Message>"),
            "{body}"
        );
        assert_eq!(reject_error_code(StatusCode::FORBIDDEN), "AccessDenied");
        assert_eq!(reject_error_code(StatusCode::IM_A_TEAPOT), "Rejected");
    }

    /// R60-4: a HEAD answer has no body, so the operator's text also rides in a header.
    #[test]
    fn a_refusal_carries_its_text_in_a_header() {
        let mut headers = axum::http::HeaderMap::new();
        set_reject_message(&mut headers, "Planned maintenance … back at 10:00");
        let value = headers[REJECT_MESSAGE_HEADER].to_str().unwrap();
        assert!(value.is_ascii(), "{value}");
        assert_eq!(
            urlencoding::decode(value).unwrap(),
            "Planned maintenance … back at 10:00"
        );
        let refused = S3Error::Refused {
            status: 503,
            message: "Back soon".into(),
        }
        .into_response();
        assert_eq!(refused.headers()[REJECT_MESSAGE_HEADER], "Back%20soon");
    }

    /// Source guard: a `tracing` target outside `deltaglider_proxy` is
    /// dropped by the default filter (`deltaglider_proxy=debug,…`, plus the
    /// audit directive `deltaglider_proxy::audit`), so the event never
    /// reaches a log. Every literal `target: "…"` names the crate.
    #[test]
    fn no_log_event_uses_a_target_outside_the_crate() {
        use crate::source_scan::{prod_lines, prod_sources};
        let key = ["target", ": \""].concat();
        let mut offenders = Vec::new();
        for (rel, text) in prod_sources("src") {
            for (n, line) in prod_lines(&text) {
                let Some(at) = line.find(key.as_str()) else {
                    continue;
                };
                let value = &line[at + key.len()..];
                let Some(end) = value.find('"') else {
                    continue;
                };
                // `target: "x".into()` is a struct field, not a log target.
                let is_log_target = !value[end + 1..].starts_with('.');
                if is_log_target && !value[..end].starts_with("deltaglider_proxy") {
                    offenders.push(format!("{rel}:{n}: {}", line.trim()));
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "a log target outside the crate (the default filter drops it):\n{}",
            offenders.join("\n")
        );
    }

    // ── The wire answer of every engine, storage and codec error ──────────

    use crate::deltaglider::{CodecError, EngineError};
    use crate::storage::StorageError;

    const SECRET: &str = "SECRET-DETAIL-/var/data/xyz";

    /// (variant name, the error, status, S3 code). One row per variant at
    /// least; a row per distinct answer of a variant. A transient fault is a
    /// 503 that SDKs retry; a 500 is permanent and says nothing of its cause.
    fn answer_table() -> Vec<(&'static str, S3Error, u16, &'static str)> {
        fn s(e: StorageError) -> S3Error {
            e.into()
        }
        fn c(e: CodecError) -> S3Error {
            e.into()
        }
        fn en(e: EngineError) -> S3Error {
            e.into()
        }
        let io = |code| std::io::Error::from_raw_os_error(code);
        let st = || SECRET.to_string();
        vec![
            (
                "StorageError::NotFound",
                s(StorageError::NotFound(st())),
                404,
                "NoSuchKey",
            ),
            (
                "StorageError::AlreadyExists",
                s(StorageError::AlreadyExists(st())),
                409,
                "BucketAlreadyExists",
            ),
            (
                "StorageError::Io",
                s(StorageError::Io(io(libc::EIO))),
                500,
                "InternalError",
            ),
            (
                "StorageError::Io",
                s(StorageError::Io(io(libc::ENOSPC))),
                503,
                "ServiceUnavailable",
            ),
            (
                "StorageError::Io",
                s(StorageError::Io(io(libc::ENAMETOOLONG))),
                400,
                "KeyTooLongError",
            ),
            (
                "StorageError::DiskFull",
                s(StorageError::DiskFull),
                503,
                "ServiceUnavailable",
            ),
            (
                "StorageError::Serialization",
                s(StorageError::Serialization(serde::de::Error::custom(
                    SECRET,
                ))),
                500,
                "InternalError",
            ),
            (
                "StorageError::TooLarge",
                s(StorageError::TooLarge { size: 2, max: 1 }),
                400,
                "EntityTooLarge",
            ),
            (
                "StorageError::S3",
                s(StorageError::S3(st())),
                500,
                "InternalError",
            ),
            (
                "StorageError::AccessDenied",
                s(StorageError::AccessDenied(st())),
                500,
                "InternalError",
            ),
            (
                "StorageError::KeyNotHeld",
                s(StorageError::KeyNotHeld {
                    key: "fp-ab".into(),
                    write: false,
                    detail: st(),
                }),
                400,
                "InvalidRequest",
            ),
            (
                "StorageError::BucketNotFound",
                s(StorageError::BucketNotFound(st())),
                404,
                "NoSuchBucket",
            ),
            (
                "StorageError::Encryption",
                s(StorageError::Encryption(st())),
                500,
                "InternalError",
            ),
            (
                "StorageError::BucketNotEmpty",
                s(StorageError::BucketNotEmpty(st())),
                409,
                "BucketNotEmpty",
            ),
            (
                "StorageError::InvalidBucketName",
                s(StorageError::InvalidBucketName(st())),
                400,
                "InvalidBucketName",
            ),
            (
                "StorageError::ClientRefused",
                s(StorageError::ClientRefused {
                    status: 400,
                    code: "TooManyBuckets".into(),
                }),
                400,
                "InvalidRequest",
            ),
            (
                "StorageError::Throttled",
                s(StorageError::Throttled(st())),
                503,
                "SlowDown",
            ),
            (
                "StorageError::BucketReserved",
                s(StorageError::BucketReserved("x".into())),
                409,
                "InvalidBucketState",
            ),
            (
                "StorageError::WritesRefused",
                s(StorageError::WritesRefused("x".into())),
                503,
                "SlowDown",
            ),
            (
                "StorageError::InvalidKey",
                s(StorageError::InvalidKey("x".into())),
                400,
                "InvalidArgument",
            ),
            (
                "StorageError::KeyTooLong",
                s(StorageError::KeyTooLong("x".into())),
                400,
                "KeyTooLongError",
            ),
            (
                "StorageError::MetadataTooLarge",
                s(StorageError::MetadataTooLarge("x".into())),
                400,
                "MetadataTooLarge",
            ),
            (
                "StorageError::EntityTooLarge",
                s(StorageError::EntityTooLarge("x".into())),
                400,
                "EntityTooLarge",
            ),
            (
                "StorageError::ConditionalMultipartRefused",
                s(StorageError::ConditionalMultipartRefused("x".into())),
                400,
                "EntityTooLarge",
            ),
            (
                "StorageError::Unavailable",
                s(StorageError::Unavailable("x".into())),
                503,
                "ServiceUnavailable",
            ),
            (
                "StorageError::Transient",
                s(StorageError::Transient(st())),
                503,
                "ServiceUnavailable",
            ),
            (
                "StorageError::Contended",
                s(StorageError::Contended(st())),
                503,
                "SlowDown",
            ),
            (
                "StorageError::PreconditionFailed",
                s(StorageError::PreconditionFailed(st())),
                503,
                "SlowDown",
            ),
            (
                "StorageError::QuotaExceeded",
                s(StorageError::QuotaExceeded(st())),
                503,
                "ServiceUnavailable",
            ),
            (
                "StorageError::NoSuchUpload",
                s(StorageError::NoSuchUpload("u".into())),
                503,
                "ServiceUnavailable",
            ),
            (
                "StorageError::InvalidRange",
                s(StorageError::InvalidRange(st())),
                416,
                "InvalidRange",
            ),
            (
                "StorageError::Other",
                s(StorageError::Other(st())),
                500,
                "InternalError",
            ),
            (
                "CodecError::EncodeFailed",
                c(CodecError::EncodeFailed(st())),
                500,
                "InternalError",
            ),
            (
                "CodecError::DecodeFailed",
                c(CodecError::DecodeFailed(st())),
                500,
                "InternalError",
            ),
            (
                "CodecError::TimedOut",
                c(CodecError::TimedOut(st())),
                503,
                "ServiceUnavailable",
            ),
            (
                "CodecError::TooLarge",
                c(CodecError::TooLarge { size: 2, max: 1 }),
                400,
                "EntityTooLarge",
            ),
            (
                "CodecError::Io",
                c(CodecError::Io(io(libc::EIO))),
                500,
                "InternalError",
            ),
            (
                "CodecError::Io",
                c(CodecError::Io(io(libc::ENOSPC))),
                503,
                "ServiceUnavailable",
            ),
            (
                "EngineError::Storage",
                en(EngineError::Storage(StorageError::Throttled(st()))),
                503,
                "SlowDown",
            ),
            (
                "EngineError::Codec",
                en(EngineError::Codec(CodecError::TimedOut(st()))),
                503,
                "ServiceUnavailable",
            ),
            (
                "EngineError::NotFound",
                en(EngineError::NotFound("k".into())),
                404,
                "NoSuchKey",
            ),
            (
                "EngineError::ChecksumMismatch",
                en(EngineError::ChecksumMismatch {
                    key: st(),
                    expected: st(),
                    actual: st(),
                }),
                500,
                "InternalError",
            ),
            (
                "EngineError::MissingReference",
                en(EngineError::MissingReference(st())),
                500,
                "InternalError",
            ),
            (
                "EngineError::ReferenceNotInMemory",
                en(EngineError::ReferenceNotInMemory {
                    deltaspace: st(),
                    size: 2,
                }),
                500,
                "InternalError",
            ),
            (
                "EngineError::TooLarge",
                en(EngineError::TooLarge {
                    size: 2,
                    max: 1,
                    limit: crate::config::limits::SizeLimit::MaxObjectSize,
                }),
                400,
                "EntityTooLarge",
            ),
            (
                "EngineError::SpoolTooSmall",
                en(EngineError::SpoolTooSmall("x".into())),
                400,
                "EntityTooLarge",
            ),
            (
                "EngineError::InvalidArgument",
                en(EngineError::InvalidArgument("x".into())),
                400,
                "InvalidArgument",
            ),
            (
                "EngineError::KeyRefused",
                en(EngineError::KeyRefused("x".into())),
                400,
                "InvalidArgument",
            ),
            (
                "EngineError::Overloaded",
                en(EngineError::Overloaded("x".into())),
                503,
                "SlowDown",
            ),
        ]
    }

    /// The variant names of the enum `name`, read from `src`: the lines at
    /// four spaces of indent that start with a capital.
    fn enum_variants(src: &str, name: &str) -> Vec<String> {
        let head = format!("pub enum {name} {{");
        let body = src
            .split_once(head.as_str())
            .and_then(|(_, rest)| rest.split_once("\n}\n"))
            .map(|(body, _)| body)
            .unwrap_or_else(|| panic!("enum {name}"));
        body.lines()
            .filter(|l| l.starts_with("    ") && !l.starts_with("     "))
            .map(str::trim)
            .filter(|l| l.starts_with(|c: char| c.is_ascii_uppercase()))
            .map(|l| {
                let v = l
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .next()
                    .unwrap();
                format!("{name}::{v}")
            })
            .collect()
    }

    /// R9-7: a backend 409 on a bucket request stays a 409 for the client.
    #[test]
    fn a_backend_409_on_a_bucket_request_is_a_409() {
        let e = S3Error::from(StorageError::ClientRefused {
            status: 409,
            code: "InvalidBucketState".into(),
        });
        assert_eq!(e.status_code().as_u16(), 409);
    }

    /// F15/F16: every variant of the three error enums has a row, the wire
    /// answer of each row is the one the table says, every 503 carries a
    /// `Retry-After`, and no 500 repeats the cause (a path, a hash). A new
    /// variant fails here until it gets a row.
    #[test]
    fn every_engine_storage_and_codec_error_has_its_wire_answer() {
        let table = answer_table();
        let mut variants = enum_variants(include_str!("../storage/traits.rs"), "StorageError");
        variants.extend(enum_variants(
            include_str!("../deltaglider/codec.rs"),
            "CodecError",
        ));
        variants.extend(enum_variants(
            include_str!("../deltaglider/engine/mod.rs"),
            "EngineError",
        ));
        assert!(
            variants.len() >= 35,
            "the scan found the variants: {variants:?}"
        );
        let missing: Vec<_> = variants
            .iter()
            .filter(|v| !table.iter().any(|(n, ..)| n == v))
            .collect();
        assert!(missing.is_empty(), "no row for: {missing:?}");
        let unknown: Vec<_> = table
            .iter()
            .map(|(n, ..)| *n)
            .filter(|n| !variants.iter().any(|v| v == n))
            .collect();
        assert!(unknown.is_empty(), "rows of no variant: {unknown:?}");
        for (name, err, status, code) in &table {
            assert_eq!(err.status_code().as_u16(), *status, "{name}: {err}");
            assert_eq!(err.code(), *code, "{name}: {err}");
            if *status == 503 {
                assert!(
                    err.retry_after_secs().is_some(),
                    "{name}: a 503 says Retry-After"
                );
            }
            if *status == 500 {
                assert!(
                    !err.to_string().contains("SECRET"),
                    "{name} leaks its cause: {err}"
                );
            }
        }
    }

    /// F15 class guard: the three bridges name every variant, none ends in a
    /// catch-all arm, so a new variant does not compile without a mapping.
    #[test]
    fn the_error_bridges_have_no_catch_all_arm() {
        for (what, text) in [
            ("StorageError → S3Error", include_str!("errors.rs")),
            (
                "EngineError → S3Error",
                include_str!("../deltaglider/engine/mod.rs"),
            ),
        ] {
            let heads: &[&str] = if what.starts_with("Storage") {
                &[
                    "impl From<crate::storage::StorageError> for S3Error",
                    "impl From<crate::deltaglider::CodecError> for S3Error",
                ]
            } else {
                &["impl From<EngineError> for crate::api::S3Error"]
            };
            for head in heads {
                let body = text
                    .split_once(head)
                    .and_then(|(_, rest)| rest.split_once("\n}\n"))
                    .map(|(b, _)| b)
                    .unwrap_or_else(|| panic!("{head}"));
                for line in body.lines().map(str::trim_start) {
                    // An arm that only binds a name (`other =>`, `e =>`, `_ =>`)
                    // takes every variant that is left.
                    let first = line.split_whitespace().next().unwrap_or("");
                    let binds_only = line.contains("=>")
                        && first
                            .chars()
                            .all(|c| c == '_' || c.is_ascii_lowercase() || c.is_ascii_digit())
                        && !first.is_empty()
                        && line.split_whitespace().nth(1) == Some("=>");
                    assert!(!binds_only, "{head}: a catch-all arm: {line}");
                }
            }
        }
    }

    /// Every variant reaches the s3s wire with its own S3 code: the bridge
    /// is exhaustive, so no variant falls into a catch-all 500.
    #[test]
    fn every_variant_reaches_s3s_with_its_own_code() {
        let all = vec![
            S3Error::NoSuchKey("k".into()),
            S3Error::NoSuchBucket("b".into()),
            S3Error::BucketNotEmpty("b".into()),
            S3Error::BucketAlreadyExists("b".into()),
            S3Error::InvalidBucketState("b".into()),
            S3Error::EntityTooLarge {
                size: 2,
                max: 1,
                limit: crate::config::limits::SizeLimit::MaxObjectSize,
            },
            S3Error::EntityTooLargeReason("r".into()),
            S3Error::InternalError("x".into()),
            S3Error::InvalidArgument("x".into()),
            S3Error::KeyTooLong("x".into()),
            S3Error::MetadataTooLarge("x".into()),
            S3Error::InvalidRequest("x".into()),
            S3Error::NoSuchUpload("u".into()),
            S3Error::InvalidPart("x".into()),
            S3Error::InvalidPartOrder,
            S3Error::BadDigest,
            S3Error::BadDigestReason("x".into()),
            S3Error::InvalidDigest,
            S3Error::IncompleteBody("x".into()),
            S3Error::MalformedTrailer("x".into()),
            S3Error::RequestTimeout("x".into()),
            S3Error::MissingContentLength,
            S3Error::NotImplemented("x".into()),
            S3Error::AccessDenied,
            S3Error::AccessDeniedReason("x".into()),
            S3Error::RequestExpired {
                expires: "e".into(),
                server_time: "t".into(),
            },
            S3Error::Refused {
                status: 503,
                message: "x".into(),
            },
            S3Error::SignatureDoesNotMatch,
            S3Error::SlowDown("x".into()),
            S3Error::RequestTimeTooSkewed,
            S3Error::InvalidBucketName("x".into()),
            S3Error::InvalidRange,
            S3Error::PreconditionFailed,
            S3Error::ServiceUnavailable("x".into()),
            S3Error::UploadsPaused,
            S3Error::Gated {
                reason: "maintenance",
                error: Box::new(S3Error::SlowDown("x".into())),
            },
        ];
        assert_eq!(
            all.len(),
            s3_error_variants().len(),
            "a variant is missing here"
        );
        for e in all {
            let code = e.code();
            assert_eq!(s3s::S3Error::from(e).code().as_str(), code);
        }
    }

    /// The variant names of `S3Error`, read from this file.
    fn s3_error_variants() -> Vec<String> {
        let text = include_str!("errors.rs");
        let body = text
            .split_once("pub enum S3Error {")
            .and_then(|(_, rest)| rest.split_once("\n}\n"))
            .map(|(body, _)| body)
            .expect("enum S3Error");
        body.lines()
            .map(str::trim)
            .filter(|l| l.starts_with(|c: char| c.is_ascii_uppercase()))
            .map(|l| {
                l.split(|c: char| !c.is_ascii_alphanumeric())
                    .next()
                    .unwrap()
                    .to_string()
            })
            .collect()
    }

    /// Every variant has a producer in production code: a variant that
    /// nothing constructs is dead vocabulary. A use in
    /// a match pattern (before `=>`, or in `matches!`) does not count.
    #[test]
    fn every_variant_is_constructed_somewhere() {
        use crate::source_scan::{prod_lines, prod_sources};
        let sources = prod_sources("src");
        let mut dead = Vec::new();
        for name in s3_error_variants() {
            let needle = format!("S3Error::{name}");
            let produced = sources.iter().any(|(_, text)| {
                prod_lines(text).into_iter().any(|(_, line)| {
                    let line = line.trim();
                    if line.contains("matches!(") {
                        return false;
                    }
                    let tail = match line.split_once("=>") {
                        Some((_, after)) => after,
                        None => line,
                    };
                    tail.match_indices(needle.as_str()).any(|(at, _)| {
                        let next = tail[at + needle.len()..].chars().next();
                        !next.is_some_and(|c| c.is_ascii_alphanumeric())
                            && !tail[at + needle.len()..].trim_start().starts_with('|')
                    })
                })
            });
            if !produced {
                dead.push(name);
            }
        }
        assert!(
            dead.is_empty(),
            "S3Error variants nothing constructs: {dead:?}"
        );
    }

    /// A filesystem key whose path is the other kind of entry is a client
    /// error that names the limitation, never a retried 500 (s3surface-9).
    #[test]
    fn filesystem_path_type_conflict_is_invalid_request() {
        for errno in [libc::EISDIR, libc::ENOTDIR] {
            let err: S3Error =
                crate::storage::StorageError::Io(std::io::Error::from_raw_os_error(errno)).into();
            assert_eq!(err.code(), "InvalidRequest", "errno {errno}");
            assert_eq!(err.status_code(), StatusCode::BAD_REQUEST);
            assert!(err.to_string().contains("filesystem backend"));
        }
        let other: S3Error =
            crate::storage::StorageError::Io(std::io::Error::from_raw_os_error(libc::EIO)).into();
        assert_eq!(other.code(), "InternalError");
    }

    /// Every surface answers oversized metadata with the S3 code
    /// `MetadataTooLarge`; form POST and stored metadata answered
    /// A key that this proxy does not have is a 400 InvalidRequest (a retry
    /// cannot succeed; S3 answers the same for an SSE-C object read without
    /// its key). The client gets the key's public label and nothing of the
    /// operator's detail: not the real bucket behind an alias, not another
    /// object's name, not this proxy's key id.
    #[test]
    fn a_key_not_held_is_a_400_that_names_only_the_key() {
        for write in [false, true] {
            let err: S3Error = crate::storage::StorageError::KeyNotHeld {
                key: "fp-8748e64455ba2257".into(),
                write,
                detail: "bucket 'real-bucket' ... 'secret/payroll.pdf' ... 'k-id'".into(),
            }
            .into();
            assert_eq!(err.code(), "InvalidRequest");
            assert_eq!(err.status_code(), StatusCode::BAD_REQUEST);
            let xml = err.to_xml("id");
            assert!(xml.contains("fp-8748e64455ba2257"), "{xml}");
            for secret in ["real-bucket", "payroll", "k-id"] {
                assert!(!xml.contains(secret), "{secret} leaked: {xml}");
            }
            assert_eq!(xml.contains("refuses to write"), write, "{xml}");
        }
    }

    /// `InvalidArgument` (s3surface-18).
    #[test]
    fn metadata_too_large_has_its_own_code() {
        let err: S3Error = crate::storage::StorageError::MetadataTooLarge("big".into()).into();
        assert_eq!(err.code(), "MetadataTooLarge");
        assert_eq!(err.status_code(), StatusCode::BAD_REQUEST);
        assert!(err.to_xml("id").contains("<Code>MetadataTooLarge</Code>"));
        let form = S3Error::MetadataTooLarge(
            crate::api::handlers::object_helpers::user_metadata_too_large_message(3000),
        );
        assert_eq!(form.code(), "MetadataTooLarge");
        assert!(form.to_string().contains("3000 bytes"));
    }

    /// EntityTooLarge is HTTP 400, as on AWS, on every path (the s3s adapter
    /// and the form POST handler answer the same).
    #[test]
    fn entity_too_large_returns_400() {
        let err = S3Error::EntityTooLarge {
            size: 200,
            max: 100,
            limit: crate::config::limits::SizeLimit::MaxObjectSize,
        };
        assert_eq!(err.status_code(), StatusCode::BAD_REQUEST);
        assert_eq!(err.status_code().as_u16(), 400);
        let reason = S3Error::EntityTooLargeReason("r".into());
        assert_eq!(reason.status_code().as_u16(), 400);
    }

    /// Verify all S3 error status codes match S3 API specification.
    #[test]
    fn error_status_codes_match_s3_spec() {
        assert_eq!(
            S3Error::NoSuchKey("k".into()).status_code(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            S3Error::NoSuchBucket("b".into()).status_code(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            S3Error::BucketNotEmpty("b".into()).status_code(),
            StatusCode::CONFLICT
        );
        assert_eq!(S3Error::AccessDenied.status_code(), StatusCode::FORBIDDEN);
        assert_eq!(
            S3Error::SignatureDoesNotMatch.status_code(),
            StatusCode::FORBIDDEN
        );
    }

    /// SlowDown (codec backpressure) must return 503 with the correct S3 error code.
    #[test]
    fn slow_down_returns_503() {
        let err = S3Error::SlowDown("busy".into());
        assert_eq!(err.status_code(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(err.status_code().as_u16(), 503);
        assert_eq!(err.code(), "SlowDown");
    }

    /// E-P1-1 regression: backend `Throttled` must surface as
    /// `S3Error::SlowDown` (HTTP 503), not `S3Error::InternalError`
    /// (HTTP 500). Pre-fix the `From<StorageError>` catch-all swept
    /// `StorageError::S3("...status=503...")` into `InternalError`,
    /// breaking the AWS-SDK retry/backoff contract.
    #[test]
    fn throttled_storage_error_maps_to_slow_down() {
        let storage = crate::storage::StorageError::Throttled(
            "PutObject throttled (status=503): SlowDown".into(),
        );
        let s3: S3Error = storage.into();
        assert_eq!(s3.status_code(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(s3.status_code().as_u16(), 503);
        assert_eq!(s3.code(), "SlowDown");
        // R32-6: the text the client reads is plain, not the library wording.
        let wire: s3s::S3Error = s3.into();
        let text = wire.message().unwrap_or_default().to_string();
        assert_eq!(text, BACKEND_BUSY);
    }

    /// #102: a transient backend fault (a 5xx, a response body that broke
    /// off) answers 503 ServiceUnavailable, so the client knows that a
    /// retry is safe. The cause stays out of the client text.
    #[test]
    fn transient_storage_error_maps_to_service_unavailable() {
        let storage = crate::storage::StorageError::Transient(
            "Failed to read response body: streaming error: minimum throughput \
             was specified at 1 B/s, but throughput of 0 B/s was observed"
                .into(),
        );
        let s3: S3Error = storage.into();
        assert_eq!(s3.status_code(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(s3.code(), "ServiceUnavailable");
        let text = s3.to_string();
        assert!(
            !text.contains("throughput") && !text.contains("streaming error"),
            "the cause stays in the log: {text}"
        );
    }

    /// Every 503 carries `Retry-After` on both wire paths (s3s and axum);
    /// no other answer does.
    #[test]
    fn retry_after_is_on_every_503_and_only_there() {
        let retry_after = RETRY_AFTER_SECS.to_string();
        for e in [
            S3Error::SlowDown("x".into()),
            S3Error::ServiceUnavailable("x".into()),
            S3Error::UploadsPaused,
        ] {
            let code = e.code();
            let axum_resp = e.into_response();
            assert_eq!(axum_resp.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(
                axum_resp
                    .headers()
                    .get(axum::http::header::RETRY_AFTER)
                    .unwrap(),
                retry_after.as_str(),
                "{code} over axum"
            );
        }
        // The s3s path: the response layer adds it to any 503.
        let mut headers = axum::http::HeaderMap::new();
        ensure_retry_after(StatusCode::SERVICE_UNAVAILABLE, &mut headers);
        assert_eq!(
            headers.get(axum::http::header::RETRY_AFTER).unwrap(),
            retry_after.as_str()
        );
        // A real wait that is already there (the auth lockout) stays.
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(axum::http::header::RETRY_AFTER, 540u64.into());
        ensure_retry_after(StatusCode::SERVICE_UNAVAILABLE, &mut headers);
        assert_eq!(headers.get(axum::http::header::RETRY_AFTER).unwrap(), "540");
        for status in [
            StatusCode::INTERNAL_SERVER_ERROR,
            StatusCode::OK,
            StatusCode::TOO_MANY_REQUESTS,
        ] {
            let mut headers = axum::http::HeaderMap::new();
            ensure_retry_after(status, &mut headers);
            assert!(headers.is_empty(), "{status}");
        }
        for e in [
            S3Error::InternalError("x".into()),
            S3Error::NoSuchKey("k".into()),
        ] {
            assert!(e.retry_after_secs().is_none());
        }
        assert!(S3Error::AccessDenied
            .into_response()
            .headers()
            .get(axum::http::header::RETRY_AFTER)
            .is_none());
    }

    /// The s3s bridge sets no header map on any error: s3s replaces every
    /// response header with that map, and a 503 then lost its XML
    /// `Content-Type` and, with it, the `<RequestId>` that the response
    /// layer adds only to an XML body.
    #[test]
    fn s3s_bridge_sets_no_headers() {
        for e in [
            S3Error::SlowDown("x".into()),
            S3Error::ServiceUnavailable("x".into()),
            S3Error::InternalError("x".into()),
            S3Error::NoSuchKey("k".into()),
            S3Error::AccessDenied,
        ] {
            let code = e.code();
            assert!(s3s::S3Error::from(e).headers().is_none(), "{code}");
        }
    }

    /// The disk-full refusal: 503 `ServiceUnavailable`, the fixed text and the
    /// reason header on both wire paths, from the engine's typed carrier.
    /// A busy engine stays `SlowDown` with no reason.
    #[test]
    fn a_disk_full_refusal_has_the_fixed_text_and_the_reason_on_both_wire_paths() {
        use crate::deltaglider::{EngineError, Overload};
        let fixed = crate::disk_watch::UPLOADS_PAUSED_MESSAGE;
        let paused: S3Error = EngineError::Overloaded(Overload::DiskFull).into();
        assert!(matches!(paused, S3Error::UploadsPaused));
        let resp = S3Error::UploadsPaused.into_response();
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(resp.headers().get(REASON_HEADER).unwrap(), "uploads-paused");
        assert!(resp.headers().contains_key(axum::http::header::RETRY_AFTER));
        let s3s_err = s3s::S3Error::from(S3Error::UploadsPaused);
        assert_eq!(s3s_err.code().as_str(), "ServiceUnavailable");
        assert_eq!(s3s_err.message(), Some(fixed));
        assert_eq!(
            s3s_err.headers().unwrap().get(REASON_HEADER).unwrap(),
            "uploads-paused"
        );
        assert_eq!(
            s3s_err.headers().unwrap().get("content-type").unwrap(),
            "application/xml"
        );
        assert!(S3Error::UploadsPaused
            .to_xml("id")
            .contains(&escape_xml(fixed)));
        let busy: S3Error = EngineError::Overloaded("all delta codec slots busy".into()).into();
        assert!(matches!(busy, S3Error::SlowDown(_)));
        assert!(busy.into_response().headers().get(REASON_HEADER).is_none());
    }

    /// E4 security fix: `sanitise_for_client` must return a generic string,
    /// NOT leak the underlying error text into the response body.
    #[test]
    fn sanitise_for_client_returns_generic_string() {
        let leaky = "/var/lib/dgp/secrets/backup.db contains hash abc123def456";
        let sanitised = sanitise_for_client(&leaky);
        assert!(
            !sanitised.contains("abc123def456"),
            "sanitised output must not contain hashes: {}",
            sanitised
        );
        assert!(
            !sanitised.contains("/var/lib/dgp"),
            "sanitised output must not contain filesystem paths: {}",
            sanitised
        );
        assert!(
            sanitised.starts_with("Internal server error"),
            "sanitised output should signal internal error: {}",
            sanitised
        );
    }

    /// Verify the StorageError::Other conversion uses the sanitiser —
    /// not the raw err.to_string().
    #[test]
    fn storage_error_other_is_sanitised_in_s3_internal_error() {
        use crate::storage::StorageError;

        let leaky = StorageError::Other(
            "/secret/path.db MD5 mismatch: expected 0xDEAD got 0xBEEF".to_string(),
        );
        let s3: S3Error = leaky.into();
        match s3 {
            S3Error::InternalError(msg) => {
                assert!(!msg.contains("0xDEAD"));
                assert!(!msg.contains("/secret/path.db"));
                assert!(msg.starts_with("Internal server error"));
            }
            other => panic!("expected InternalError, got {:?}", other),
        }
    }
}
