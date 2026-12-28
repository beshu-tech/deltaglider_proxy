// SPDX-License-Identifier: BUSL-1.1

//! The admin API's error type.
//!
//! An [`AdminError`] is a status, a stable machine code and a message. It
//! has one body, `{"error": <code>, "message": <text>}`, with
//! `Content-Type: application/json`.
//!
//! `error` carries the code, not the text: the codes that clients match
//! on (`iam_declarative`, `admin_session_required`, `csrf_rejected`,
//! `invalid_path`, ...) were already in `error`, and a client that shows
//! only `error` still shows a stable word. The text is in `message`.
//!
//! A server error (5xx) never sends its text: the detail goes to the log,
//! and the body is `{"error": "internal", "message": <generic>}`. Two
//! constructors take a message written for the client instead:
//! [`AdminError::unavailable`] (a backend that the health check closed, no
//! config DB) and [`AdminError::internal_explained`] (what failed and what
//! state it left; the detail still goes to the log only).
//!
//! `From<ConfigDbError>` is the one mapping of a config-DB error to a
//! status (missing row and FOREIGN KEY failure 404, UNIQUE violation 409,
//! the rest 500), so a handler forwards a DB error with `?` and cannot pick
//! a status by hand.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

use crate::admin_entity::AdminEntity;
use crate::config_db::ConfigDbError;
use crate::storage::StorageError;

/// The code of every scrubbed server error.
pub(crate) const INTERNAL_CODE: &str = "internal";

/// The message of every scrubbed server error.
pub(crate) const INTERNAL_MESSAGE: &str = "internal server error; the server log has the details";

/// Pure: the code of an error built without one.
pub(crate) fn code_for_status(status: StatusCode) -> &'static str {
    match status {
        StatusCode::BAD_REQUEST => "invalid_request",
        StatusCode::UNAUTHORIZED => "unauthorized",
        StatusCode::FORBIDDEN => "forbidden",
        StatusCode::NOT_FOUND => "not_found",
        StatusCode::METHOD_NOT_ALLOWED => "method_not_allowed",
        StatusCode::RANGE_NOT_SATISFIABLE => "range_not_satisfiable",
        StatusCode::CONFLICT => "conflict",
        StatusCode::GONE => "gone",
        StatusCode::PRECONDITION_FAILED => "precondition_failed",
        StatusCode::PAYLOAD_TOO_LARGE => "payload_too_large",
        StatusCode::UNSUPPORTED_MEDIA_TYPE => "unsupported_media_type",
        StatusCode::UNPROCESSABLE_ENTITY => "unprocessable",
        StatusCode::PRECONDITION_REQUIRED => "precondition_required",
        StatusCode::TOO_MANY_REQUESTS => "rate_limited",
        StatusCode::SERVICE_UNAVAILABLE => "unavailable",
        s if s.is_server_error() => INTERNAL_CODE,
        _ => "invalid_request",
    }
}

/// An admin API error; see the module docs for the body.
pub struct AdminError {
    status: StatusCode,
    code: &'static str,
    message: String,
    /// A 5xx whose message is written for the client
    /// ([`AdminError::unavailable`]). Every other 5xx is scrubbed.
    public: bool,
    /// The structured part of a refusal, sent as `atomic_writes` next to
    /// `error` and `message` (an [`AtomicityRefusal`]'s details).
    ///
    /// [`AtomicityRefusal`]: crate::coordination::atomicity::AtomicityRefusal
    atomic_writes: Option<serde_json::Value>,
    /// A machine-readable reason sent as `reason` (a disk-full refusal).
    reason: Option<&'static str>,
    /// The missing item of a 404 ([`AdminError::gone`]), sent as `entity`.
    entity: Option<AdminEntity>,
    /// The rows a confirmation lifts (`encryption_downgrades`, `storage_changes`,
    /// `storage_confirm_all`, `open_access`), sent next to `error` and `message`.
    confirmables: Option<Box<serde_json::Map<String, serde_json::Value>>>,
}

/// Texts that the admin UI matches as they are (`plainError.ts`, `bucketJobsView.ts`): they keep their first letter.
const UI_PARSED_PREFIXES: &[&str] = &[
    "the data directory '",
    "replication rule",
    "destination bucket '",
];

/// Pure: a user sentence. It starts with a capital letter and ends with a full stop. A first word
/// that is no plain word (`request_id`, `a.b`) and a text that the UI parses keep their first
/// letter; a text that ends with an OS error in brackets keeps its end.
pub(crate) fn sentence(message: &str) -> String {
    let text = message.trim();
    let Some(first) = text.chars().next() else {
        return String::new();
    };
    let word = text.split_whitespace().next().unwrap_or("");
    let plain_word = word
        .trim_end_matches([',', ':'])
        .chars()
        .all(|c| c.is_ascii_lowercase() || c == '\'' || c == '-');
    let mut out = String::with_capacity(text.len() + 1);
    if first.is_ascii_lowercase()
        && plain_word
        && !UI_PARSED_PREFIXES.iter().any(|p| text.starts_with(p))
    {
        out.push(first.to_ascii_uppercase());
        out.push_str(&text[first.len_utf8()..]);
    } else {
        out.push_str(text);
    }
    let os_error = out.ends_with(')') && out.rfind("(os error ").is_some();
    if !out.ends_with(['.', '!', '?']) && !os_error {
        out.push('.');
    }
    out
}

impl AdminError {
    /// Any status, with the code of the status. Prefer the named
    /// constructors below. The message of a 5xx goes to the log only.
    /// THE choke point of the text: every constructor ends here, so every
    /// message is a sentence ([`sentence`]).
    pub(crate) fn status(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            code: code_for_status(status),
            message: sentence(&message.into()),
            public: false,
            atomic_writes: None,
            reason: None,
            entity: None,
            confirmables: None,
        }
    }

    /// A refused config change that a confirmation lifts: 409 with its rows.
    pub(crate) fn confirmable(
        message: impl Into<String>,
        downgrades: &[crate::config::EncryptionDowngrade],
        storage: Option<&crate::config::StorageRefusal>,
        open_access: Option<&crate::config::OpenAccessChange>,
    ) -> Self {
        let mut rows = serde_json::Map::new();
        if let Some(c) = open_access {
            rows.insert("open_access".into(), serde_json::json!(c));
        }
        if !downgrades.is_empty() {
            rows.insert(
                "encryption_downgrades".into(),
                serde_json::json!(downgrades),
            );
        }
        if let Some(s) = storage {
            rows.insert(
                "storage_changes".into(),
                serde_json::json!(s.storage_changes),
            );
            rows.insert(
                "storage_confirm_all".into(),
                serde_json::json!(s.storage_confirm_all),
            );
        }
        Self {
            confirmables: Some(Box::new(rows)),
            ..Self::conflict(message)
        }
    }

    /// The refusal has an `open_access` row that a confirmation lifts.
    pub(crate) fn asks_open_access(&self) -> bool {
        self.confirmables
            .as_ref()
            .is_some_and(|m| m.contains_key("open_access"))
    }

    /// A specific machine code, for a refusal that a client tells apart
    /// from the other errors of its status.
    pub(crate) fn coded(
        code: &'static str,
        status: StatusCode,
        message: impl Into<String>,
    ) -> Self {
        Self {
            code,
            ..Self::status(status, message)
        }
    }

    /// THE 404 of a missing item: code `not_found`, the `entity` and the sentence
    /// "This <noun> no longer exists." Every handler that cannot find the item
    /// that its request names answers with it, so both UIs say the same.
    pub(crate) fn gone(entity: AdminEntity) -> Self {
        Self {
            entity: Some(entity),
            ..Self::status(StatusCode::NOT_FOUND, entity.gone_sentence())
        }
    }

    /// 404 for a path or a state that no item names (public: the binary
    /// answers an unmatched admin path with it). A missing item is `AdminError::gone`.
    pub fn no_match(message: impl Into<String>) -> Self {
        Self::status(StatusCode::NOT_FOUND, message)
    }

    /// 409.
    pub(crate) fn conflict(message: impl Into<String>) -> Self {
        Self::status(StatusCode::CONFLICT, message)
    }

    /// 400.
    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self::status(StatusCode::BAD_REQUEST, message)
    }

    /// 403.
    pub(crate) fn forbidden(message: impl Into<String>) -> Self {
        Self::status(StatusCode::FORBIDDEN, message)
    }

    /// 500. The detail goes to the log; the client gets [`INTERNAL_MESSAGE`].
    pub(crate) fn internal(detail: impl Into<String>) -> Self {
        Self::status(StatusCode::INTERNAL_SERVER_ERROR, detail)
    }

    /// 500 with a message written for the client (what failed and what
    /// state it left); `detail` goes to the log only.
    pub(crate) fn internal_explained(
        message: impl Into<String>,
        detail: impl std::fmt::Display,
    ) -> Self {
        let message = message.into();
        tracing::warn!("admin API 500: {message}: {detail}");
        Self {
            public: true,
            ..Self::internal(message)
        }
    }

    /// 503 with a message that the client reads. Write it for the
    /// operator; never pass the text of a dependency's error (log it and
    /// use [`AdminError::internal`]).
    pub(crate) fn unavailable(message: impl Into<String>) -> Self {
        Self {
            public: true,
            ..Self::status(StatusCode::SERVICE_UNAVAILABLE, message)
        }
    }

    /// [`AdminError::unavailable`] with its own code.
    pub(crate) fn unavailable_coded(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            ..Self::unavailable(message)
        }
    }

    /// 503 for a refused write while a disk is full: the fixed text and
    /// `reason: "uploads-paused"`. It takes no detail, so no path can leak.
    pub(crate) fn uploads_paused() -> Self {
        Self {
            reason: Some(crate::disk_watch::UPLOADS_PAUSED_REASON),
            ..Self::unavailable(crate::disk_watch::UPLOADS_PAUSED_MESSAGE)
        }
    }

    /// The refusal's reason (`x-deltaglider-reason` and `reason`), from the
    /// one list of `maintenance::gate::RefusalReason`.
    pub(crate) fn with_reason(self, reason: &'static str) -> Self {
        Self {
            reason: Some(reason),
            ..self
        }
    }

    /// 503 "config DB not available": the answer of a handler that needs
    /// the config DB on an instance without one.
    pub(crate) fn no_config_db() -> Self {
        Self::unavailable("config DB not available")
    }

    pub(crate) fn no_jobs_db() -> Self {
        Self::unavailable("jobs DB not available")
    }

    pub(crate) fn status_code(&self) -> StatusCode {
        self.status
    }

    /// The message, also of a scrubbed 5xx (for the log, and for callers
    /// that wrap the error in their own body).
    pub(crate) fn message(&self) -> &str {
        &self.message
    }

    /// The machine code that the client receives.
    #[cfg(test)]
    pub(crate) fn code(&self) -> &'static str {
        self.wire().0
    }

    fn scrubbed(&self) -> bool {
        self.status.is_server_error() && !self.public
    }

    /// Pure: the `(code, message)` that the client receives.
    fn wire(&self) -> (&'static str, &str) {
        if self.scrubbed() {
            (INTERNAL_CODE, INTERNAL_MESSAGE)
        } else {
            (self.code, &self.message)
        }
    }
}

impl std::fmt::Debug for AdminError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdminError")
            .field("status", &self.status)
            .field("code", &self.code)
            .field("message", &self.message)
            .finish()
    }
}

impl std::fmt::Display for AdminError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.status, self.message)
    }
}

impl IntoResponse for AdminError {
    fn into_response(self) -> Response {
        if self.scrubbed() {
            tracing::warn!("admin API {}: {}", self.status, self.message);
        }
        let (code, message) = self.wire();
        let mut body = serde_json::json!({ "error": code, "message": message });
        if let Some(details) = self.atomic_writes.as_ref().filter(|_| !self.scrubbed()) {
            body["atomic_writes"] = details.clone();
        }
        let reason = self.reason.filter(|_| !self.scrubbed());
        if let Some(reason) = reason {
            body["reason"] = reason.into();
        }
        if let Some(entity) = self.entity {
            body["entity"] = entity.slug().into();
        }
        for (k, v) in self.confirmables.iter().flat_map(|m| m.iter()) {
            body[k] = v.clone();
        }
        let mut response = (self.status, axum::Json(body)).into_response();
        // The same header as the S3 wire, so a client reads one place.
        if let Some(reason) = reason {
            response.headers_mut().insert(
                crate::api::errors::REASON_HEADER,
                axum::http::HeaderValue::from_static(reason),
            );
        }
        response
    }
}

/// A refusal for lack of atomic writes: 409 `atomic_writes_required`, with
/// the refusal's details as `atomic_writes`.
impl From<crate::coordination::atomicity::AtomicityRefusal> for AdminError {
    fn from(r: crate::coordination::atomicity::AtomicityRefusal) -> Self {
        Self {
            atomic_writes: Some(r.details()),
            ..Self::coded(
                crate::coordination::atomicity::ATOMIC_WRITES_REQUIRED,
                StatusCode::CONFLICT,
                r.message(),
            )
        }
    }
}

impl AdminError {
    /// The refusal of an admin write into `bucket` under the write rule of
    /// encrypted buckets: pending → 503 (retry), read-only → 403. The
    /// admin message names the backend and the reason.
    pub(crate) fn write_block(
        block: &crate::coordination::atomicity::WriteBlock,
        bucket: &str,
    ) -> Self {
        let message = block.admin_message(bucket);
        if block.is_read_only() {
            Self::forbidden(message)
        } else {
            Self::unavailable(message)
        }
    }
}

impl From<ConfigDbError> for AdminError {
    fn from(e: ConfigDbError) -> Self {
        if let ConfigDbError::NotFound(entity) = e {
            return Self::gone(entity);
        }
        if let ConfigDbError::Locked = e {
            return Self::unavailable_coded("config_db_locked", crate::config_db::LOCKED_TEXT);
        }
        if config_db_is_busy(&e) {
            return Self::unavailable_coded("config_db_busy", CONFIG_DB_BUSY_TEXT);
        }
        if let ConfigDbError::OwnAdminRight(name) = &e {
            let text = crate::config_db::own_admin_right_text(name);
            return Self::coded("own_identity", StatusCode::CONFLICT, text);
        }
        if let ConfigDbError::OpensAccess = e {
            return super::users::removal_refusal(crate::iam::RemovalRefusal::OpensAccess);
        }
        let status = db_error_status(&e);
        Self::status(status, db_error_message(status, &e))
    }
}

/// Pure: the message of a config-DB error. SQLite's own text never goes to a
/// client (it names tables and columns): [`ConfigDbError::client_text`] says it in words.
fn db_error_message(status: StatusCode, e: &ConfigDbError) -> String {
    match (status, e) {
        (StatusCode::NOT_FOUND, ConfigDbError::Sqlite(rusqlite::Error::SqliteFailure(..))) => {
            "a user or group that the request names does not exist".to_string()
        }
        (StatusCode::NOT_FOUND, ConfigDbError::Sqlite(_)) => "not found".to_string(),
        (StatusCode::CONFLICT, ConfigDbError::Sqlite(_)) => e.client_text(),
        _ => e.to_string(),
    }
}

/// The text of a 503 for a backend that did not answer. The cause stays in the log.
pub(crate) const BACKEND_DOWN_MESSAGE: &str =
    "A storage backend did not answer. Try again when it recovers.";

/// THE mapping of a storage failure: a backend that did not answer is the
/// operator's 503 (retry later); every other failure is the server's 500.
impl From<StorageError> for AdminError {
    fn from(e: StorageError) -> Self {
        Self::storage(&e)
    }
}

/// An engine failure goes through [`StorageError`]'s mapping.
impl From<crate::deltaglider::EngineError> for AdminError {
    fn from(e: crate::deltaglider::EngineError) -> Self {
        Self::engine(&e)
    }
}

impl AdminError {
    /// [`From<StorageError>`], for an error that the caller only borrows.
    pub(crate) fn storage(e: &StorageError) -> Self {
        storage_fault(e).into_error(e)
    }

    /// [`From<EngineError>`], for an error that the caller only borrows.
    pub(crate) fn engine(e: &crate::deltaglider::EngineError) -> Self {
        engine_fault(e).into_error(e)
    }
}

/// THE choice of the admin answer to a failure, made once per error kind by
/// [`storage_fault`] and [`engine_fault`]. Their matches have no wildcard arm: a new kind
/// must choose here.
enum Fault {
    /// The request caused it: this 4xx and a plain sentence.
    Client(StatusCode, String),
    /// A retry can clear it: a 503 with this sentence.
    Retry(String),
    /// A full disk pauses new writes: the 503 of `uploads_paused`.
    Paused,
    /// The item is gone: the 404 of [`AdminError::gone`].
    Gone(AdminEntity),
    /// The server's fault: a 500. The detail goes to the log only.
    Server,
}

impl Fault {
    fn into_error(self, detail: &dyn std::fmt::Display) -> AdminError {
        match self {
            Self::Client(status, message) => AdminError::status(status, message),
            Self::Retry(message) => {
                tracing::warn!("admin API 503: {detail}");
                AdminError::unavailable(message)
            }
            Self::Paused => {
                tracing::warn!("admin API 503: {detail}");
                AdminError::uploads_paused()
            }
            Self::Gone(entity) => AdminError::gone(entity),
            Self::Server => AdminError::internal(detail.to_string()),
        }
    }
}

fn client(status: StatusCode, message: impl Into<String>) -> Fault {
    Fault::Client(status, message.into())
}

/// Pure: what a storage failure is (see [`Fault`]).
fn storage_fault(e: &StorageError) -> Fault {
    use crate::api::errors::{
        key_not_held_message, KEY_PATH_CONFLICT_FS, KEY_TOO_LONG_FS, QUOTA_503,
    };
    use StorageError as S;
    if crate::transfer::CopyClass::of_storage(e).is_outage() {
        return Fault::Retry(BACKEND_DOWN_MESSAGE.to_string());
    }
    match e {
        S::NotFound(key) => client(
            StatusCode::NOT_FOUND,
            format!("Object {key} does not exist."),
        ),
        S::BucketNotFound(_) => Fault::Gone(AdminEntity::Bucket),
        S::AlreadyExists(name) => client(StatusCode::CONFLICT, format!("{name} exists already.")),
        S::BucketNotEmpty(b) => client(StatusCode::CONFLICT, format!("Bucket {b} is not empty.")),
        S::BucketReserved(message) => client(StatusCode::CONFLICT, message.clone()),
        S::InvalidBucketName(message)
        | S::InvalidKey(message)
        | S::KeyTooLong(message)
        | S::MetadataTooLarge(message) => client(StatusCode::BAD_REQUEST, message.clone()),
        S::KeyNotHeld { key, write, .. } => {
            tracing::warn!("admin API 400: {e}");
            client(StatusCode::BAD_REQUEST, key_not_held_message(key, *write))
        }
        S::ClientRefused { status, code } => {
            let status = StatusCode::from_u16(*status)
                .ok()
                .filter(|s| s.is_client_error())
                .unwrap_or(StatusCode::BAD_REQUEST);
            client(status, format!("The backend refused the request ({code})."))
        }
        S::TooLarge { size, max } => client(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("The object has {size} bytes. The backend stores at most {max} bytes."),
        ),
        S::EntityTooLarge(msg) | S::ConditionalMultipartRefused(msg) => {
            client(StatusCode::PAYLOAD_TOO_LARGE, msg.clone())
        }
        S::InvalidRange(_) => client(
            StatusCode::RANGE_NOT_SATISFIABLE,
            "The byte range starts after the end of the object.",
        ),
        S::Io(io) if crate::storage::io_error_is_name_too_long(io) => {
            client(StatusCode::BAD_REQUEST, KEY_TOO_LONG_FS)
        }
        S::Io(io) if crate::storage::io_error_is_path_type_conflict(io) => {
            client(StatusCode::CONFLICT, KEY_PATH_CONFLICT_FS)
        }
        S::DiskFull => Fault::Paused,
        S::Io(io) if crate::storage::io_error_is_disk_full(io) => Fault::Paused,
        S::Unavailable(_) | S::Transient(_) => Fault::Retry(BACKEND_DOWN_MESSAGE.to_string()),
        S::Throttled(_) => {
            Fault::Retry("The backend is slow to answer. Try again in a moment.".to_string())
        }
        S::WritesRefused(_) => Fault::Retry(
            "This node refuses writes to the bucket now. Try again when the settings of all \
             nodes agree."
                .to_string(),
        ),
        S::Contended(_) | S::PreconditionFailed(_) => {
            Fault::Retry("Another request holds or changed this object. Try again.".to_string())
        }
        S::QuotaExceeded(_) => Fault::Retry(QUOTA_503.to_string()),
        S::NoSuchUpload(_) => {
            Fault::Retry("The backend lost an upload in progress. Try again.".to_string())
        }
        S::AccessDenied(_) => Fault::Retry(
            "The backend of this bucket refuses the access of the proxy. Check the credentials \
             or permissions of the backend."
                .to_string(),
        ),
        S::Io(_) | S::Serialization(_) | S::S3(_) | S::Encryption(_) | S::Other(_) => Fault::Server,
    }
}

/// Pure: what a codec failure is (see [`Fault`]).
fn codec_fault(e: &crate::deltaglider::CodecError) -> Fault {
    use crate::deltaglider::CodecError as C;
    match e {
        C::TimedOut(_) => Fault::Retry(
            "The delta codec timed out. Try again when the proxy is less busy.".to_string(),
        ),
        C::TooLarge { size, max } => client(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("The object has {size} bytes. The delta codec accepts at most {max} bytes."),
        ),
        C::Io(io) if crate::storage::io_error_is_disk_full(io) => Fault::Paused,
        C::EncodeFailed(_) | C::DecodeFailed(_) | C::Io(_) => Fault::Server,
    }
}

/// Pure: what an engine failure is (see [`Fault`]).
fn engine_fault(e: &crate::deltaglider::EngineError) -> Fault {
    use crate::deltaglider::{EngineError as E, Overload};
    match e {
        E::Storage(s) => storage_fault(s),
        E::Codec(c) => codec_fault(c),
        E::NotFound(key) => client(
            StatusCode::NOT_FOUND,
            format!("Object {key} does not exist."),
        ),
        E::TooLarge { size, max, .. } => client(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("The object has {size} bytes. This proxy stores at most {max} bytes."),
        ),
        E::SpoolTooSmall(msg) => client(StatusCode::PAYLOAD_TOO_LARGE, msg.clone()),
        E::InvalidArgument(msg) | E::KeyRefused(msg) => {
            client(StatusCode::BAD_REQUEST, msg.clone())
        }
        E::Overloaded(Overload::DiskFull) => Fault::Paused,
        E::Overloaded(Overload::Busy(_)) => {
            Fault::Retry("The proxy is busy. Try again in a moment.".to_string())
        }
        E::ChecksumMismatch { .. } | E::MissingReference(_) | E::ReferenceNotInMemory { .. } => {
            Fault::Server
        }
    }
}

/// The text of the 503 for a config DB that another process holds a lock on.
const CONFIG_DB_BUSY_TEXT: &str =
    "The config database is busy: another process holds a lock on it. Try again in a moment.";

/// Pure: SQLite gave up waiting for a lock that another connection or process holds.
fn config_db_is_busy(e: &ConfigDbError) -> bool {
    use rusqlite::ErrorCode::{DatabaseBusy, DatabaseLocked};
    matches!(
        e,
        ConfigDbError::Sqlite(rusqlite::Error::SqliteFailure(f, _))
            if matches!(f.code, DatabaseBusy | DatabaseLocked)
    )
}

/// Pure: the HTTP status of a config-DB error. A missing row is the
/// caller's 404 (also a FOREIGN KEY failure: the request names a user or
/// group that does not exist), a UNIQUE violation its 409; only the rest
/// is a 500.
fn db_error_status(e: &ConfigDbError) -> StatusCode {
    use crate::config_db::{classify_sqlite_error, SqliteErrorClass};
    match e {
        ConfigDbError::NotFound(_) => StatusCode::NOT_FOUND,
        ConfigDbError::Refused(_) | ConfigDbError::OpensAccess => StatusCode::CONFLICT,
        ConfigDbError::InvalidSecret(_) => StatusCode::BAD_REQUEST,
        ConfigDbError::Locked => StatusCode::SERVICE_UNAVAILABLE,
        ConfigDbError::Sqlite(rusqlite::Error::SqliteFailure(f, _))
            if f.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY =>
        {
            StatusCode::NOT_FOUND
        }
        ConfigDbError::Sqlite(se) => match classify_sqlite_error(se) {
            SqliteErrorClass::NotFound => StatusCode::NOT_FOUND,
            SqliteErrorClass::Conflict => StatusCode::CONFLICT,
            SqliteErrorClass::Other => StatusCode::INTERNAL_SERVER_ERROR,
        },
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn parts(r: Response) -> (StatusCode, Option<String>, serde_json::Value) {
        let status = r.status();
        let ct = r
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .map(|v| v.to_str().unwrap().to_string());
        let body = axum::body::to_bytes(r.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, ct, serde_json::from_slice(&body).unwrap())
    }

    const CLIENT_ERRORS: [StatusCode; 9] = [
        StatusCode::BAD_REQUEST,
        StatusCode::UNAUTHORIZED,
        StatusCode::FORBIDDEN,
        StatusCode::NOT_FOUND,
        StatusCode::CONFLICT,
        StatusCode::PRECONDITION_FAILED,
        StatusCode::PAYLOAD_TOO_LARGE,
        StatusCode::UNPROCESSABLE_ENTITY,
        StatusCode::TOO_MANY_REQUESTS,
    ];

    /// Guard: every client error (4xx) is the one JSON body with a code
    /// and its message, so the UI can show why the request was refused.
    #[tokio::test]
    async fn every_client_error_carries_its_code_and_message() {
        for status in CLIENT_ERRORS {
            let r = AdminError::status(status, "Invalid permissions: x.").into_response();
            let (st, ct, body) = parts(r).await;
            assert_eq!(st, status);
            assert_eq!(ct.as_deref(), Some("application/json"));
            assert_eq!(
                body,
                serde_json::json!({
                    "error": code_for_status(status),
                    "message": "Invalid permissions: x.",
                }),
                "{status}"
            );
        }
    }

    #[tokio::test]
    async fn a_coded_error_sends_its_code() {
        let e = AdminError::coded("iam_declarative", StatusCode::FORBIDDEN, "Edit the YAML.");
        assert_eq!(
            parts(e.into_response()).await.2,
            serde_json::json!({ "error": "iam_declarative", "message": "Edit the YAML." })
        );
    }

    /// A server error keeps its detail off the wire, whatever built it.
    #[tokio::test]
    async fn server_errors_send_no_detail() {
        let detail = "sqlite: disk I/O at /var/x";
        let scrubbed = serde_json::json!({ "error": "internal", "message": INTERNAL_MESSAGE });
        for e in [
            AdminError::internal(detail),
            AdminError::status(StatusCode::SERVICE_UNAVAILABLE, detail),
            AdminError::status(StatusCode::BAD_GATEWAY, detail),
            AdminError::coded("x", StatusCode::INTERNAL_SERVER_ERROR, detail),
            ConfigDbError::Other(detail.into()).into(),
            StorageError::Other(detail.into()).into(),
        ] {
            let status = e.status_code();
            let (st, _, body) = parts(e.into_response()).await;
            assert_eq!(st, status);
            assert_eq!(body, scrubbed);
        }
    }

    /// The two 5xx constructors whose message the client reads.
    #[tokio::test]
    async fn written_server_messages_reach_the_client() {
        let (st, _, body) = parts(AdminError::no_jobs_db().into_response()).await;
        assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            body,
            serde_json::json!({ "error": "unavailable", "message": "Jobs DB not available." })
        );
        let e = AdminError::internal_explained("not saved (no change)", "EACCES /etc/x.yaml");
        let (st, _, body) = parts(e.into_response()).await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            body,
            serde_json::json!({ "error": "internal", "message": "Not saved (no change)." })
        );
    }

    #[test]
    fn every_status_has_a_snake_case_code() {
        for n in 400u16..600 {
            let Ok(status) = StatusCode::from_u16(n) else {
                continue;
            };
            let code = code_for_status(status);
            assert!(
                !code.is_empty() && code.chars().all(|c| c.is_ascii_lowercase() || c == '_'),
                "{status}: {code:?}"
            );
            if status.is_server_error() && status != StatusCode::SERVICE_UNAVAILABLE {
                assert_eq!(code, INTERNAL_CODE);
            }
        }
    }

    #[test]
    fn named_constructors_pick_their_status() {
        type E = AdminError;
        assert_eq!(E::no_match("").status_code(), StatusCode::NOT_FOUND);
        assert_eq!(
            E::gone(crate::admin_entity::AdminEntity::User).status_code(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(E::conflict("").status_code(), StatusCode::CONFLICT);
        assert_eq!(E::invalid("").status_code(), StatusCode::BAD_REQUEST);
        assert_eq!(E::forbidden("").status_code(), StatusCode::FORBIDDEN);
        assert_eq!(
            E::internal("").status_code(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        let no_db = E::no_config_db();
        assert_eq!(no_db.status_code(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(no_db.message(), "Config DB not available.");
    }

    /// Every handler that finds no config DB answers the one
    /// [`AdminError::no_config_db`] (503): a hand-written message drifted to
    /// 404 in some handlers.
    #[test]
    fn a_missing_config_db_is_always_no_config_db() {
        let mut bad = Vec::new();
        for (file, text) in crate::source_scan::prod_sources("src") {
            if file == "src/api/admin/error.rs" {
                continue;
            }
            for (n, line) in text.lines().enumerate() {
                let l = line.to_ascii_lowercase();
                let names_it = l.contains("\"config db") || l.contains(" config db");
                let missing = ["not available", "unavailable", "not initialised"]
                    .iter()
                    .any(|m| l.contains(m));
                if line.contains('"') && names_it && missing {
                    bad.push(format!("{file}:{}: {}", n + 1, line.trim()));
                }
            }
        }
        assert!(
            bad.is_empty(),
            "use AdminError::no_config_db():\n{}",
            bad.join("\n")
        );
    }

    /// `?` on a DB error keeps the mapped status and the error's text (a
    /// 500 sends it to the log only).
    #[test]
    fn db_error_converts_to_its_status_and_text() {
        let e: AdminError = ConfigDbError::NotFound(AdminEntity::Provider).into();
        assert_eq!(e.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(e.message(), "This provider no longer exists.");
        let e: AdminError = ConfigDbError::Sqlite(rusqlite::Error::QueryReturnedNoRows).into();
        assert_eq!(
            (e.status_code(), e.message()),
            (StatusCode::NOT_FOUND, "Not found.")
        );
        let unique = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error {
                code: rusqlite::ErrorCode::ConstraintViolation,
                extended_code: rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE,
            },
            Some("UNIQUE constraint failed: groups.name".into()),
        );
        let e: AdminError = ConfigDbError::Sqlite(unique).into();
        assert_eq!(
            (e.status_code(), e.code(), e.message()),
            (
                StatusCode::CONFLICT,
                "conflict",
                "A group with this name exists."
            )
        );
    }

    #[test]
    fn a_unique_violation_says_what_exists_and_never_the_database_text() {
        for (sqlite, said) in [
            (Some("UNIQUE constraint failed: users.name"), "A user with this name exists."),
            (Some("UNIQUE constraint failed: groups.name"), "A group with this name exists."),
            (
                Some("UNIQUE constraint failed: auth_providers.name"),
                "An authentication provider with this name exists.",
            ),
            (
                Some("UNIQUE constraint failed: users.access_key_id"),
                "A user with this access key id exists.",
            ),
            (
                Some("UNIQUE constraint failed: external_identities.provider_id, external_identities.external_sub"),
                "A value that must be unique is already in use.",
            ),
            (None, "A value that must be unique is already in use."),
        ] {
            let unique = rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error {
                    code: rusqlite::ErrorCode::ConstraintViolation,
                    extended_code: rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE,
                },
                sqlite.map(Into::into),
            );
            let e: AdminError = ConfigDbError::Sqlite(unique).into();
            assert_eq!((e.status_code(), e.message()), (StatusCode::CONFLICT, said), "{sqlite:?}");
            assert!(!e.message().contains("constraint"), "{sqlite:?}");
        }
    }

    /// Every client-visible text of a DB error comes from `client_text`: SQLite's own text stays in the log.
    #[test]
    fn a_database_failure_never_reaches_a_client_as_database_text() {
        let other = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error {
                code: rusqlite::ErrorCode::ConstraintViolation,
                extended_code: rusqlite::ffi::SQLITE_CONSTRAINT_CHECK,
            },
            Some("CHECK constraint failed: users.name".into()),
        );
        let text = ConfigDbError::Sqlite(other).client_text();
        assert!(
            !text.contains("constraint") && !text.contains("SQLite"),
            "{text}"
        );
    }

    /// A backend that did not answer is a 503 with a written message on every path
    /// (storage or engine error); other failures stay 500.
    #[tokio::test]
    async fn a_backend_that_did_not_answer_is_a_503() {
        use crate::deltaglider::EngineError;
        let down = || StorageError::Unavailable("connect: refused 10.0.0.1:9000".into());
        let transient = || StorageError::Transient("502 from 10.0.0.1".into());
        for e in [
            AdminError::from(down()),
            AdminError::from(transient()),
            AdminError::from(EngineError::Storage(down())),
            AdminError::from(EngineError::Storage(transient())),
        ] {
            let (st, _, body) = parts(e.into_response()).await;
            assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(
                body,
                serde_json::json!({ "error": "unavailable", "message": BACKEND_DOWN_MESSAGE })
            );
        }
        for e in [
            AdminError::from(StorageError::S3("boom".into())),
            AdminError::from(EngineError::MissingReference("k".into())),
            AdminError::from(EngineError::Storage(StorageError::S3("boom".into()))),
        ] {
            assert_eq!(e.status_code(), StatusCode::INTERNAL_SERVER_ERROR);
        }
    }

    /// A failure that the request caused is a 4xx with a plain sentence, on every path.
    #[tokio::test]
    async fn a_storage_failure_that_the_request_caused_is_a_4xx() {
        use crate::deltaglider::EngineError;
        let missing = || StorageError::BucketNotFound("abc".into());
        for e in [
            AdminError::from(missing()),
            AdminError::from(EngineError::Storage(missing())),
        ] {
            let (st, _, body) = parts(e.into_response()).await;
            assert_eq!(st, StatusCode::NOT_FOUND);
            assert_eq!(
                body,
                serde_json::json!({ "error": "not_found", "entity": "bucket", "message": "This bucket no longer exists." })
            );
        }
        let status = |e: StorageError| AdminError::from(e).status_code();
        assert_eq!(
            status(StorageError::InvalidBucketName("x".into())),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            status(StorageError::BucketNotEmpty("x".into())),
            StatusCode::CONFLICT
        );
        let refused = |status| StorageError::ClientRefused {
            status,
            code: "InvalidLocationConstraint".into(),
        };
        assert_eq!(status(refused(400)), StatusCode::BAD_REQUEST);
        assert_eq!(status(refused(409)), StatusCode::CONFLICT);
        assert_eq!(status(refused(500)), StatusCode::BAD_REQUEST);
    }

    /// What the client reads is a sentence, unless the 5xx is scrubbed (its fixed text is matched by the UI).
    fn assert_is_sentence(e: &AdminError, what: &str) {
        let (code, message) = e.wire();
        if code == INTERNAL_CODE {
            return;
        }
        assert_eq!(message, sentence(message), "{what}: {message:?}");
        assert!(
            message.starts_with(|c: char| !c.is_ascii_lowercase())
                && message.ends_with(['.', '!', '?']),
            "{what}: {message:?}"
        );
    }

    #[test]
    fn a_message_becomes_a_sentence() {
        for (said, want) in [
            ("rule not found", "Rule not found."),
            ("Rule not found.", "Rule not found."),
            (
                "a user or group that the request names does not exist",
                "A user or group that the request names does not exist.",
            ),
            (
                "Reload it and make your change again",
                "Reload it and make your change again.",
            ),
            ("request_id names job 4", "request_id names job 4."),
            ("q is required", "Q is required."),
            ("Really?", "Really?"),
            (
                "the data directory '/x' is missing",
                "the data directory '/x' is missing.",
            ),
            ("replication rule 'r': bad", "replication rule 'r': bad."),
            (
                "/x: No such file (os error 2)",
                "/x: No such file (os error 2)",
            ),
            ("  spaced  ", "Spaced."),
        ] {
            assert_eq!(sentence(said), want, "{said:?}");
        }
        assert_eq!(sentence(""), "");
    }

    /// THE list of error kinds and their admin status. The matches in `storage_fault` and
    /// `engine_fault` have no wildcard arm, so a new kind must choose; this list pins each choice.
    #[tokio::test]
    async fn every_error_kind_has_its_status() {
        use crate::deltaglider::{CodecError, EngineError, Overload};
        use StatusCode as C;
        let io = |kind| std::io::Error::new(kind, "x");
        let st = || "x".to_string();
        let storage: Vec<(&str, StorageError, C)> = vec![
            ("NotFound", StorageError::NotFound(st()), C::NOT_FOUND),
            (
                "AlreadyExists",
                StorageError::AlreadyExists(st()),
                C::CONFLICT,
            ),
            (
                "Io",
                StorageError::Io(io(std::io::ErrorKind::Other)),
                C::INTERNAL_SERVER_ERROR,
            ),
            ("DiskFull", StorageError::DiskFull, C::SERVICE_UNAVAILABLE),
            (
                "Serialization",
                StorageError::Serialization(serde::de::Error::custom("x")),
                C::INTERNAL_SERVER_ERROR,
            ),
            (
                "TooLarge",
                StorageError::TooLarge { size: 2, max: 1 },
                C::PAYLOAD_TOO_LARGE,
            ),
            ("S3", StorageError::S3(st()), C::INTERNAL_SERVER_ERROR),
            (
                "AccessDenied",
                StorageError::AccessDenied(st()),
                C::SERVICE_UNAVAILABLE,
            ),
            (
                "KeyNotHeld",
                StorageError::KeyNotHeld {
                    key: st(),
                    write: false,
                    detail: st(),
                },
                C::BAD_REQUEST,
            ),
            (
                "BucketNotFound",
                StorageError::BucketNotFound(st()),
                C::NOT_FOUND,
            ),
            (
                "Encryption",
                StorageError::Encryption(st()),
                C::INTERNAL_SERVER_ERROR,
            ),
            (
                "BucketNotEmpty",
                StorageError::BucketNotEmpty(st()),
                C::CONFLICT,
            ),
            (
                "InvalidBucketName",
                StorageError::InvalidBucketName(st()),
                C::BAD_REQUEST,
            ),
            (
                "ClientRefused",
                StorageError::ClientRefused {
                    status: 400,
                    code: st(),
                },
                C::BAD_REQUEST,
            ),
            (
                "Throttled",
                StorageError::Throttled(st()),
                C::SERVICE_UNAVAILABLE,
            ),
            (
                "WritesRefused",
                StorageError::WritesRefused(st()),
                C::SERVICE_UNAVAILABLE,
            ),
            (
                "BucketReserved",
                StorageError::BucketReserved(st()),
                C::CONFLICT,
            ),
            ("InvalidKey", StorageError::InvalidKey(st()), C::BAD_REQUEST),
            ("KeyTooLong", StorageError::KeyTooLong(st()), C::BAD_REQUEST),
            (
                "MetadataTooLarge",
                StorageError::MetadataTooLarge(st()),
                C::BAD_REQUEST,
            ),
            (
                "EntityTooLarge",
                StorageError::EntityTooLarge(st()),
                C::PAYLOAD_TOO_LARGE,
            ),
            (
                "ConditionalMultipartRefused",
                StorageError::ConditionalMultipartRefused(st()),
                C::PAYLOAD_TOO_LARGE,
            ),
            (
                "Unavailable",
                StorageError::Unavailable(st()),
                C::SERVICE_UNAVAILABLE,
            ),
            (
                "Transient",
                StorageError::Transient(st()),
                C::SERVICE_UNAVAILABLE,
            ),
            (
                "Contended",
                StorageError::Contended(st()),
                C::SERVICE_UNAVAILABLE,
            ),
            (
                "PreconditionFailed",
                StorageError::PreconditionFailed(st()),
                C::SERVICE_UNAVAILABLE,
            ),
            (
                "QuotaExceeded",
                StorageError::QuotaExceeded(st()),
                C::SERVICE_UNAVAILABLE,
            ),
            (
                "NoSuchUpload",
                StorageError::NoSuchUpload(st()),
                C::SERVICE_UNAVAILABLE,
            ),
            (
                "InvalidRange",
                StorageError::InvalidRange(st()),
                C::RANGE_NOT_SATISFIABLE,
            ),
            ("Other", StorageError::Other(st()), C::INTERNAL_SERVER_ERROR),
        ];
        for (name, e, want) in storage {
            let err = AdminError::from(e);
            assert_eq!(err.status_code(), want, "StorageError::{name}");
            assert_is_sentence(&err, &format!("StorageError::{name}"));
        }
        let codec: Vec<(&str, CodecError, C)> = vec![
            (
                "EncodeFailed",
                CodecError::EncodeFailed(st()),
                C::INTERNAL_SERVER_ERROR,
            ),
            (
                "DecodeFailed",
                CodecError::DecodeFailed(st()),
                C::INTERNAL_SERVER_ERROR,
            ),
            (
                "TimedOut",
                CodecError::TimedOut(st()),
                C::SERVICE_UNAVAILABLE,
            ),
            (
                "TooLarge",
                CodecError::TooLarge { size: 2, max: 1 },
                C::PAYLOAD_TOO_LARGE,
            ),
            (
                "Io",
                CodecError::Io(io(std::io::ErrorKind::Other)),
                C::INTERNAL_SERVER_ERROR,
            ),
        ];
        for (name, e, want) in codec {
            let e = EngineError::Codec(e);
            let err = AdminError::from(e);
            assert_eq!(err.status_code(), want, "CodecError::{name}");
            assert_is_sentence(&err, &format!("CodecError::{name}"));
        }
        let engine: Vec<(&str, EngineError, C)> = vec![
            ("NotFound", EngineError::NotFound("k".into()), C::NOT_FOUND),
            (
                "ChecksumMismatch",
                EngineError::ChecksumMismatch {
                    key: st(),
                    expected: st(),
                    actual: st(),
                },
                C::INTERNAL_SERVER_ERROR,
            ),
            (
                "MissingReference",
                EngineError::MissingReference(st()),
                C::INTERNAL_SERVER_ERROR,
            ),
            (
                "ReferenceNotInMemory",
                EngineError::ReferenceNotInMemory {
                    deltaspace: st(),
                    size: 2,
                },
                C::INTERNAL_SERVER_ERROR,
            ),
            (
                "TooLarge",
                EngineError::TooLarge {
                    size: 2,
                    max: 1,
                    limit: crate::config::limits::SizeLimit::MaxObjectSize,
                },
                C::PAYLOAD_TOO_LARGE,
            ),
            (
                "SpoolTooSmall",
                EngineError::SpoolTooSmall(st()),
                C::PAYLOAD_TOO_LARGE,
            ),
            (
                "InvalidArgument",
                EngineError::InvalidArgument(st()),
                C::BAD_REQUEST,
            ),
            ("KeyRefused", EngineError::KeyRefused(st()), C::BAD_REQUEST),
            (
                "Overloaded busy",
                EngineError::Overloaded(Overload::Busy(st())),
                C::SERVICE_UNAVAILABLE,
            ),
            (
                "Overloaded disk",
                EngineError::Overloaded(Overload::DiskFull),
                C::SERVICE_UNAVAILABLE,
            ),
        ];
        for (name, e, want) in engine {
            let err = AdminError::from(e);
            assert_eq!(err.status_code(), want, "EngineError::{name}");
            assert_is_sentence(&err, &format!("EngineError::{name}"));
        }
        // An I/O error that the key causes is the client's; a full disk is a retry.
        let name_too_long = std::io::Error::from_raw_os_error(libc::ENAMETOOLONG);
        let no_space = std::io::Error::from_raw_os_error(libc::ENOSPC);
        assert_eq!(
            AdminError::from(StorageError::Io(name_too_long)).status_code(),
            C::BAD_REQUEST
        );
        assert_eq!(
            AdminError::from(StorageError::Io(no_space)).status_code(),
            C::SERVICE_UNAVAILABLE
        );
    }

    /// A missing object is a 404 with a plain sentence, whatever path reports it.
    #[tokio::test]
    async fn a_missing_object_is_a_404_with_a_plain_sentence() {
        use crate::deltaglider::EngineError;
        for e in [
            AdminError::from(EngineError::NotFound("a/b.zip".into())),
            AdminError::from(StorageError::NotFound("a/b.zip".into())),
            AdminError::from(EngineError::Storage(StorageError::NotFound(
                "a/b.zip".into(),
            ))),
        ] {
            let (st, _, body) = parts(e.into_response()).await;
            assert_eq!(st, StatusCode::NOT_FOUND);
            assert_eq!(
                body,
                serde_json::json!({ "error": "not_found", "message": "Object a/b.zip does not exist." })
            );
        }
    }

    #[test]
    fn storage_error_converts_to_a_500_with_its_text() {
        let e: AdminError = StorageError::Other("k".into()).into();
        assert_eq!(e.status_code(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(e.code(), INTERNAL_CODE);
        assert_eq!(
            e.message(),
            sentence(&StorageError::Other("k".into()).to_string())
        );
    }

    /// A lock that another process holds on the config DB is the operator's 503, never a 500.
    #[test]
    fn a_busy_config_db_is_a_503_with_a_plain_reason() {
        for code in [
            rusqlite::ErrorCode::DatabaseBusy,
            rusqlite::ErrorCode::DatabaseLocked,
        ] {
            let busy = rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error {
                    code,
                    extended_code: rusqlite::ffi::SQLITE_BUSY,
                },
                Some("database is locked".into()),
            );
            let e: AdminError = ConfigDbError::Sqlite(busy).into();
            assert_eq!(e.status_code(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(e.code(), "config_db_busy");
            assert_eq!(e.message(), CONFIG_DB_BUSY_TEXT);
        }
    }

    #[test]
    fn db_error_status_truth_table() {
        assert_eq!(
            db_error_status(&ConfigDbError::Locked),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            db_error_status(&ConfigDbError::NotFound(AdminEntity::Provider)),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            db_error_status(&ConfigDbError::Sqlite(rusqlite::Error::QueryReturnedNoRows)),
            StatusCode::NOT_FOUND
        );
        let unique = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error {
                code: rusqlite::ErrorCode::ConstraintViolation,
                extended_code: rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE,
            },
            Some("UNIQUE constraint failed: auth_providers.name".into()),
        );
        assert_eq!(
            db_error_status(&ConfigDbError::Sqlite(unique)),
            StatusCode::CONFLICT
        );
        let fk = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error {
                code: rusqlite::ErrorCode::ConstraintViolation,
                extended_code: rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY,
            },
            Some("FOREIGN KEY constraint failed".into()),
        );
        assert_eq!(
            db_error_status(&ConfigDbError::Sqlite(fk)),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            db_error_status(&ConfigDbError::Other("broken".into())),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }
}
