// SPDX-License-Identifier: BUSL-1.1

//! Core types for DeltaGlider Proxy S3-compatible storage with DeltaGlider metadata

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;

/// Tool version identifier — uses crate name and version from Cargo.toml
pub const DELTAGLIDER_TOOL: &str = concat!(env!("CARGO_PKG_NAME"), "/", env!("CARGO_PKG_VERSION"));

/// Serde default for `bool` fields that should default to `true`.
/// Used by `IamUser.enabled` and `CreateUserRequest.enabled`.
pub fn default_true() -> bool {
    true
}

/// S3 metadata key names (stored as `x-amz-meta-{KEY}` in S3 headers).
/// Used in both storage/s3/metadata.rs (metadata_to_headers/headers_to_metadata)
/// and api/handlers.rs (build_metadata_headers).
///
/// The `H_*` constants are the full HTTP header names, derived from the bare
/// keys via `concat!` so they can never desync.
/// The prefix of the identity token that a sealed object stores in place
/// of its content hash (`storage::encrypting::seal::identity_token`).
pub const SEAL_IDENTITY_PREFIX: &str = "sealed:";

pub mod meta_keys {
    pub const TOOL: &str = "dg-tool";
    pub const ORIGINAL_NAME: &str = "dg-original-name";
    pub const FILE_SHA256: &str = "dg-file-sha256";
    pub const FILE_SIZE: &str = "dg-file-size";
    pub const MD5: &str = "dg-md5";
    pub const CREATED_AT: &str = "dg-created-at";
    pub const NOTE: &str = "dg-note";
    pub const SOURCE_NAME: &str = "dg-source-name";
    /// Relative path to the reference (e.g. "reference.bin")
    pub const REF_PATH: &str = "dg-ref-path";
    pub const REF_KEY: &str = "dg-ref-key";
    pub const REF_SHA256: &str = "dg-ref-sha256";
    pub const DELTA_SIZE: &str = "dg-delta-size";
    pub const DELTA_CMD: &str = "dg-delta-cmd";
    /// Why an object is stored whole: one `PassthroughReason` slug. Present
    /// only on a passthrough object that the proxy decided to store whole.
    pub const PASSTHROUGH_REASON: &str = "dg-passthrough-reason";
    /// LIST only (`metadata=true`), never stored: `true` on the delta whose
    /// bytes are its folder's reference baseline (file SHA-256 = reference
    /// SHA-256). HEAD readers derive the same fact from the two hashes.
    pub const BASELINE: &str = "dg-baseline";

    /// S3 response header prefix for user-defined metadata.
    pub const AMZ_META_PREFIX: &str = "x-amz-meta-";

    // Full x-amz-meta-dg-* header names — derived from bare keys to prevent desync.
    pub const H_TOOL: &str = concat!("x-amz-meta-", "dg-tool");
    pub const H_ORIGINAL_NAME: &str = concat!("x-amz-meta-", "dg-original-name");
    pub const H_FILE_SHA256: &str = concat!("x-amz-meta-", "dg-file-sha256");
    pub const H_FILE_SIZE: &str = concat!("x-amz-meta-", "dg-file-size");
    pub const H_NOTE: &str = concat!("x-amz-meta-", "dg-note");
    pub const H_SOURCE_NAME: &str = concat!("x-amz-meta-", "dg-source-name");
    pub const H_REF_PATH: &str = concat!("x-amz-meta-", "dg-ref-path");
    pub const H_REF_SHA256: &str = concat!("x-amz-meta-", "dg-ref-sha256");
    pub const H_DELTA_SIZE: &str = concat!("x-amz-meta-", "dg-delta-size");
    pub const H_DELTA_CMD: &str = concat!("x-amz-meta-", "dg-delta-cmd");
    pub const H_PASSTHROUGH_REASON: &str = concat!("x-amz-meta-", "dg-passthrough-reason");
    pub const ENCRYPTED: &str = "dg-encrypted";
    pub const H_ENCRYPTED: &str = concat!("x-amz-meta-", "dg-encrypted");
    /// The seal of a format-v2 encrypted object (issue #120): a user-metadata
    /// key (stored on S3 as `user-dg-sealed`). Metadata that carries it holds
    /// no logical facts in clear, so nothing below the encrypting wrapper may
    /// derive listing facts from it.
    pub const SEALED: &str = "dg-sealed";
    /// Store hint, not stored: `true` stores a delta-eligible object as
    /// passthrough (`x-amz-meta-dg-no-delta`).
    pub const NO_DELTA: &str = "dg-no-delta";
}

/// Whether the user metadata of a PUT asks for passthrough storage
/// ([`meta_keys::NO_DELTA`] is `true`, any case).
pub fn no_delta_requested(user_metadata: &HashMap<String, String>) -> bool {
    user_metadata.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case(meta_keys::NO_DELTA) && v.trim().eq_ignore_ascii_case("true")
    })
}

/// Errors that can occur when validating user-provided bucket/key inputs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyValidationError(String);

impl fmt::Display for KeyValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for KeyValidationError {}

/// S3 object key parsed into components
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ObjectKey {
    /// Bucket name
    pub bucket: String,
    /// Parent path = DeltaSpace identifier (empty string for root)
    pub prefix: String,
    /// Object filename
    pub filename: String,
}

/// The reserved file name of a deltaspace's delta baseline.
pub const REFERENCE_FILE_NAME: &str = "reference.bin";

/// The suffix of a stored delta.
pub const DELTA_SUFFIX: &str = ".delta";

/// The file that stores a folder marker on the filesystem backend.
pub const FOLDER_MARKER_FILE: &str = ".dg-folder-marker";

/// The prefix of the filesystem backend's own temp files.
pub const TEMP_FILE_PREFIX: &str = ".dg-tmp.";

/// Who writes an object, which decides how strictly its key is checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteOrigin {
    /// A client request (PutObject, CopyObject destination, multipart, form
    /// POST, admin bulk copy or move): a NEW key. Any path segment that is a
    /// reserved name, in any letter case, is refused.
    Client,
    /// A background job (migration, replication, lifecycle transition, backfill,
    /// re-encrypt rewrite) copying a key that already exists: only the names
    /// that really collide on the destination backend are refused. The S3
    /// backend (exact case) refuses the exact names of `validate_object`; a
    /// filesystem backend adds its own check of its root's case mode.
    Job,
}

/// A name that the proxy keeps for its own files inside a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReservedName {
    /// `reference.bin`: the delta baseline of the folder.
    Baseline,
    /// A name that ends in `.delta`: a stored delta.
    DeltaSuffix,
    /// `.dg`: the proxy's own directory.
    InternalDir,
    /// `.dg-folder-marker`: the file of a folder marker.
    FolderMarker,
    /// A name that starts with `.dg-tmp.`: a temp file of the filesystem backend.
    TempFile,
}

impl ReservedName {
    /// Why the proxy keeps the name, for the refusal message.
    pub fn why(self) -> &'static str {
        match self {
            Self::Baseline => "the proxy stores the delta baseline of each folder under it",
            Self::DeltaSuffix => "the proxy stores delta-encoded objects under that suffix",
            Self::InternalDir => "the proxy keeps its own files in directories with this name",
            Self::FolderMarker => "the filesystem backend stores folder markers under it",
            Self::TempFile => "the filesystem backend writes its temp files under that prefix",
        }
    }
}

/// Simple Unicode case folding of `text`: each char lowercased. APFS folds
/// KELVIN SIGN (U+212A) to `k`, so `.dg-folder-mar\u{212A}er` is the marker
/// file there; an ASCII-only comparison would miss it.
fn fold_case(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase).collect()
}

/// THE reserved-name rule, for ONE path segment: compared after Unicode case
/// folding, because on a case-insensitive disk `REFERENCE.BIN` is the
/// baseline file. Key validation (a client write refuses a key with such a
/// segment at any position) and the filesystem segment check both ask it.
/// The reserved names themselves are lower case.
pub fn reserved_name(segment: &str) -> Option<ReservedName> {
    let folded = fold_case(segment);
    if folded == REFERENCE_FILE_NAME {
        Some(ReservedName::Baseline)
    } else if folded == crate::storage::listing_facts::INTERNAL_DIR {
        Some(ReservedName::InternalDir)
    } else if folded == FOLDER_MARKER_FILE {
        Some(ReservedName::FolderMarker)
    } else if folded.starts_with(TEMP_FILE_PREFIX) {
        Some(ReservedName::TempFile)
    } else if folded.ends_with(DELTA_SUFFIX) {
        Some(ReservedName::DeltaSuffix)
    } else {
        None
    }
}

/// The first segment of `path` (a key or a prefix, `/`-separated) that is
/// reserved, with its kind.
pub fn first_reserved_segment(path: &str) -> Option<(&str, ReservedName)> {
    path.split('/')
        .find_map(|segment| reserved_name(segment).map(|kind| (segment, kind)))
}

/// `true` when `text` starts with the lower-case `prefix`, after case folding.
fn starts_with_folded(text: &str, prefix: &str) -> bool {
    fold_case(text).starts_with(prefix)
}

/// THE rule for "this key is a delta baseline": its last path segment is
/// exactly [`REFERENCE_FILE_NAME`]. A client key such as
/// `docs/api-reference.bin` only ends with the same text.
pub fn is_reference_key(key: &str) -> bool {
    key.rsplit('/').next() == Some(REFERENCE_FILE_NAME)
}

/// The page that lists every reserved or normalised object key; every
/// reserved-key refusal links it.
pub const RESERVED_KEYS_DOC_URL: &str =
    "https://deltaglider.com/docs/reference/s3-api-compatibility#reserved-and-normalised-keys";

impl ObjectKey {
    /// Parse a full S3-style key into components
    pub fn parse(bucket: &str, key: &str) -> Self {
        let key = key.trim_start_matches('/');
        let (prefix, filename) = match key.rfind('/') {
            Some(idx) => (key[..idx].to_string(), key[idx + 1..].to_string()),
            None => (String::new(), key.to_string()),
        };
        Self {
            bucket: bucket.to_string(),
            prefix,
            filename,
        }
    }

    /// Get the full key (prefix + filename)
    pub fn full_key(&self) -> String {
        Self::join(&self.prefix, &self.filename)
    }

    /// The key of `filename` in the deltaspace `deltaspace_id` (the
    /// inverse of [`Self::parse`]).
    pub fn join(deltaspace_id: &str, filename: &str) -> String {
        if deltaspace_id.is_empty() {
            filename.to_string()
        } else {
            format!("{deltaspace_id}/{filename}")
        }
    }

    /// Get the deltaspace identifier for this key.
    /// This is the prefix path within the bucket (no bucket name included).
    /// Bucket routing is handled at the storage layer.
    pub fn deltaspace_id(&self) -> String {
        self.prefix.clone()
    }

    /// A folder marker: a key that ends in `/` (`photos/`), so the parsed
    /// file name is empty. S3 stores it as a zero-byte object of its own.
    pub fn is_directory_marker(&self) -> bool {
        self.filename.is_empty() && !self.prefix.is_empty()
    }

    /// Validate this key for object operations (PUT/GET/HEAD/DELETE).
    pub fn validate_object(&self) -> Result<(), KeyValidationError> {
        validate_key_path(&self.prefix, true)?;
        validate_key_path(&self.filename, false)?;
        // The S3 backend keeps its listing facts and the bucket's key claim
        // there (review C3; the key sentinel): no client request reads,
        // writes or deletes them.
        if self
            .full_key()
            .starts_with(crate::storage::listing_facts::FACTS_ROOT)
        {
            return Err(KeyValidationError(format!(
                "Object key '{}' is refused: keys under '{}' are reserved, because the S3 \
                 backend keeps its listing facts and the bucket's key claim there. See \
                 {RESERVED_KEYS_DOC_URL}",
                self.full_key(),
                crate::storage::listing_facts::FACTS_ROOT
            )));
        }
        // `.dg` is the proxy's own directory name at any depth (F19): no
        // client request names a key below it, and no listing shows one.
        let internal = crate::storage::listing_facts::INTERNAL_DIR;
        if crate::storage::listing_facts::has_internal_segment(&self.prefix)
            || self.filename == internal
        {
            return Err(KeyValidationError(format!(
                "Object key '{}' is refused: '{internal}' is a reserved directory name, \
                 because the proxy keeps its own files there. See \
                 {RESERVED_KEYS_DOC_URL}",
                self.full_key()
            )));
        }
        if self.is_directory_marker() {
            return Ok(());
        }
        if self.filename.is_empty() {
            return Err(KeyValidationError(
                "Object key must not be empty".to_string(),
            ));
        }
        if self.filename == "." || self.filename == ".." {
            return Err(KeyValidationError("Invalid object filename".to_string()));
        }
        // Reject filenames that collide with DeltaGlider internal storage
        // files. The message names the rule: the client cannot see why.
        if self.filename == REFERENCE_FILE_NAME {
            return Err(KeyValidationError(format!(
                "Object key '{}' is refused: the file name 'reference.bin' is reserved, \
                 because the proxy stores the delta baseline of each prefix under it. \
                 See {RESERVED_KEYS_DOC_URL}",
                self.full_key()
            )));
        }
        if self.filename.ends_with(".delta") {
            return Err(KeyValidationError(format!(
                "Object key '{}' is refused: file names that end in '.delta' are reserved, \
                 because the proxy stores delta-encoded objects under that suffix. \
                 See {RESERVED_KEYS_DOC_URL}",
                self.full_key()
            )));
        }
        Ok(())
    }

    /// Validate a list/query prefix for traversal and encoding hazards.
    pub fn validate_prefix(prefix: &str) -> Result<(), KeyValidationError> {
        validate_key_path(prefix, true)
    }

    /// Stricter validation for the INGEST (PUT) path: everything `validate_object`
    /// rejects, PLUS internal empty path segments (`//`). We refuse to STORE a
    /// malformed `a//b` key (a client path-join bug) — but reads/deletes still
    /// use `validate_object` so pre-existing `//` objects stay reachable for
    /// cleanup. A single trailing `/` (folder marker) is unaffected.
    pub fn validate_ingest(&self, origin: WriteOrigin) -> Result<(), KeyValidationError> {
        self.validate_object()?;
        // A CLIENT write is refused when ANY segment is a reserved name
        // (`a/reference.bin/x` would put a directory where the baseline file goes). A read, a
        // listing and a delete of a key that already has such a segment
        // keep working, so an operator can clean up. A job copy of an existing key is
        // judged by the destination backend itself.
        if origin == WriteOrigin::Client {
            if let Some((segment, kind)) = first_reserved_segment(&self.full_key()) {
                return Err(KeyValidationError(format!(
                    "Object key '{}' is refused: the path segment '{segment}' is reserved, because {}. \
                     See {RESERVED_KEYS_DOC_URL}",
                    self.full_key(),
                    kind.why()
                )));
            }
        }
        // `parse` strips leading `/` and puts no trailing `/` in the prefix, so
        // any empty segment is an internal `//` (including one just before the
        // filename: `a//x` has prefix `a/`).
        if !self.prefix.is_empty() && self.prefix.split('/').any(str::is_empty) {
            return Err(KeyValidationError(
                "Key must not contain empty path segments ('//')".to_string(),
            ));
        }
        // The capability probe writes and removes its keys here, and a sweep
        // removes the stale ones of its own shape: a client key must not live there.
        let full = self.full_key();
        let in_probe_prefix = match origin {
            WriteOrigin::Client => {
                starts_with_folded(&full, crate::coordination::cas_probe::PROBE_PREFIX)
            }
            WriteOrigin::Job => full.starts_with(crate::coordination::cas_probe::PROBE_PREFIX),
        };
        if in_probe_prefix {
            return Err(KeyValidationError(format!(
                "Object key '{}' is refused: keys under '{}' are reserved, because the proxy \
                 writes its capability probe there. See {RESERVED_KEYS_DOC_URL}",
                self.full_key(),
                crate::coordination::cas_probe::PROBE_PREFIX
            )));
        }
        Ok(())
    }
}

impl ObjectKey {
    /// The gate of every DATA write (PutObject, CopyObject, form POST,
    /// CreateMultipartUpload): the ingest rule, and a key that ends in `/`
    /// is a folder marker, which only a zero-byte `store` writes. One rule,
    /// so a refused key fails at the first request, not after all parts.
    pub fn validate_data_ingest(&self, origin: WriteOrigin) -> Result<(), KeyValidationError> {
        self.validate_ingest(origin)?;
        if self.is_directory_marker() {
            return Err(KeyValidationError(
                "A key that ends in '/' is a folder marker and must have an empty body".to_string(),
            ));
        }
        Ok(())
    }
}

impl fmt::Display for ObjectKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.bucket, self.full_key())
    }
}

fn validate_key_path(value: &str, allow_slashes: bool) -> Result<(), KeyValidationError> {
    if value.contains('\0') {
        return Err(KeyValidationError(
            "Key must not contain NUL bytes".to_string(),
        ));
    }
    if value.contains('\\') {
        return Err(KeyValidationError(
            "Key must not contain backslashes".to_string(),
        ));
    }
    if !allow_slashes && value.contains('/') {
        return Err(KeyValidationError("Key must not contain '/'".to_string()));
    }

    for segment in value.split('/') {
        if segment == ".." {
            return Err(KeyValidationError(
                "Key must not contain '..' path segments".to_string(),
            ));
        }
    }

    Ok(())
}

tokio::task_local! {
    /// See [`with_created_at`].
    static PINNED_CREATED_AT: DateTime<Utc>;
}

/// Run `fut` with every new object it stores stamped `at` as its created-at
/// (`dg-created-at`, served as LastModified), instead of the store time. A
/// job that moves or rewrites an existing object (bucket migration,
/// re-encryption) keeps the object's time this way, so listings, lifecycle
/// ages and newer-wins stay correct. Only object (delta / passthrough)
/// metadata is pinned; an internal `reference.bin` gets the real time.
pub async fn with_created_at<F: std::future::Future>(at: DateTime<Utc>, fut: F) -> F::Output {
    PINNED_CREATED_AT.scope(at, fut).await
}

/// Per-file metadata following DeltaGlider schema
/// Stored as `user.dg.metadata` extended attributes on data file inodes
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileMetadata {
    /// Tool version: "deltaglider/0.1.0"
    pub tool: String,

    /// Original filename before storage transformation
    pub original_name: String,

    /// SHA256 hash of the hydrated (original) file content
    pub file_sha256: String,

    /// Size of the hydrated (original) file in bytes
    pub file_size: u64,

    /// MD5 hash for S3 ETag compatibility
    pub md5: String,

    /// S3 multipart ETag override: `"md5(concat(part_md5_raw))-N"`. When
    /// set, `etag()` returns this value verbatim instead of deriving
    /// from `md5`. Present ONLY for objects created via
    /// CompleteMultipartUpload so HEAD/GET/LIST report the same ETag
    /// the Complete response advertised (H1 correctness fix: pre-fix,
    /// the handler returned `"xxx-N"` but the persisted metadata
    /// carried a full-body MD5, producing two ETags for the same
    /// object).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub multipart_etag: Option<String>,

    /// Why the proxy stored this object whole instead of as a delta: the
    /// slug of a [`PassthroughReason`]. `None` on every other object, and on
    /// a passthrough object that an older release or a foreign writer wrote.
    /// A slug that this release does not know is kept as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passthrough_reason: Option<String>,

    /// Creation timestamp (UTC ISO8601)
    pub created_at: DateTime<Utc>,

    /// Content-Type header if provided
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,

    /// User-provided custom metadata (x-amz-meta-* headers, stored without the prefix)
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub user_metadata: HashMap<String, String>,

    /// Storage type specific fields
    #[serde(flatten)]
    pub storage_info: StorageInfo,

    /// The listing-token maker of a sealed object (issue #120): the
    /// encrypting wrapper sets it on the metadata it hands to the inner
    /// backend, which calls it once it knows the stored ETag and size.
    /// Never stored.
    #[serde(skip)]
    pub listing_token: ListingTokenMaker,

    /// The backend's own time of the last write of the STORED object: S3
    /// `Last-Modified`, the filesystem mtime. `None` when the backend did
    /// not name one, never a synthesised "now". Unlike `created_at`, no
    /// writer above the backend chooses it. Set only by the backends' read
    /// paths (source guard `stored_last_modified_comes_from_the_backend`);
    /// never stored, so a write ignores it.
    #[serde(skip)]
    pub stored_last_modified: Option<DateTime<Utc>>,

    /// The backend's own version of the STORED object, from the read that
    /// made this metadata: the S3 ETag (as S3 sends it, quoted), on the
    /// filesystem the file's inode, mtime and size. A conditional write
    /// ([`crate::storage::StorageBackend::put_if_unchanged`]) names it, so
    /// the write lands only while the object is still that version. `None`
    /// when the backend named none. Set only by the backends' read paths
    /// (source guard `stored_last_modified_comes_from_the_backend`); never
    /// stored.
    #[serde(skip)]
    pub backend_version: Option<String>,

    /// The ETag that a bucket with `opaque_etag` shows for this object: the
    /// backend's stored ETag of the stored form, quoted. Set by the
    /// encrypting wrapper on every read of such a bucket; `None` elsewhere.
    #[serde(skip)]
    pub opaque_etag: Option<String>,

    /// What the backend answered to the write of this object, for a bucket
    /// with `opaque_etag` (see [`StoredReceipt`]). Never stored.
    #[serde(skip)]
    pub stored_receipt: StoredReceipt,
}

/// The stored ETag that a write of one object got from the backend, and
/// whether the object's bucket shows it as the ETag (`opaque_etag`). The
/// encrypting wrapper arms it, the S3 backend records into it where it keeps
/// the listing facts of a write, and the wrapper copies it back to the
/// caller's metadata, so the response of the write and every later read name
/// one value. A clone copies the value; `share` hands out the same receipt.
#[derive(Default)]
pub struct StoredReceipt(std::sync::Arc<parking_lot::Mutex<ReceiptState>>);

#[derive(Clone, Default)]
struct ReceiptState {
    armed: bool,
    etag: Option<String>,
}

impl Clone for StoredReceipt {
    fn clone(&self) -> Self {
        Self(std::sync::Arc::new(parking_lot::Mutex::new(
            self.0.lock().clone(),
        )))
    }
}

impl std::fmt::Debug for StoredReceipt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let st = self.0.lock();
        write!(
            f,
            "StoredReceipt(armed: {}, set: {})",
            st.armed,
            st.etag.is_some()
        )
    }
}

impl StoredReceipt {
    /// The same receipt: a write through the copy fills this one too.
    pub fn share(&self) -> Self {
        Self(self.0.clone())
    }

    /// This object's bucket shows the stored ETag: forget an earlier one.
    pub fn arm(&self) {
        *self.0.lock() = ReceiptState {
            armed: true,
            etag: None,
        };
    }

    /// The backend stored the object and named its ETag.
    pub fn record(&self, stored_etag: &str) {
        let mut st = self.0.lock();
        if st.armed && !stored_etag.is_empty() {
            st.etag = Some(quote_etag(stored_etag));
        }
    }

    /// Take the ETag that `other` recorded (the wrapper's inner write).
    pub fn forward_from(&self, other: &StoredReceipt) {
        let from = other.0.lock().clone();
        let mut st = self.0.lock();
        if st.armed && from.etag.is_some() {
            st.etag = from.etag;
        }
    }

    /// The ETag to show: only for an armed receipt that the backend filled.
    pub fn etag(&self) -> Option<String> {
        let st = self.0.lock();
        st.armed.then(|| st.etag.clone()).flatten()
    }

    /// This object's bucket shows the stored ETag (the receipt is armed).
    pub fn is_armed(&self) -> bool {
        self.0.lock().armed
    }

    /// Armed, and the write named no ETag yet: the response must not be
    /// built from this metadata.
    pub fn pending(&self) -> bool {
        let st = self.0.lock();
        st.armed && st.etag.is_none()
    }
}

/// `etag` in the quoted form of an ETag header.
pub fn quote_etag(etag: &str) -> String {
    let bare = etag.trim_matches('"');
    format!("\"{bare}\"")
}

/// Makes the listing token of a sealed object from its stored key, stored
/// ETag and stored size (see [`FileMetadata::listing_token`]).
#[derive(Clone, Default)]
pub struct ListingTokenMaker(Option<std::sync::Arc<MakeToken>>);

/// (stored key, stored ETag, stored size) → the listing token.
type MakeToken = dyn Fn(&str, &str, u64) -> Option<String> + Send + Sync;

impl ListingTokenMaker {
    pub fn new(f: impl Fn(&str, &str, u64) -> Option<String> + Send + Sync + 'static) -> Self {
        Self(Some(std::sync::Arc::new(f)))
    }

    /// The token of the stored object, if this metadata has a maker.
    pub fn token(&self, stored_key: &str, stored_etag: &str, stored_size: u64) -> Option<String> {
        self.0.as_ref()?(stored_key, stored_etag, stored_size)
    }
}

impl fmt::Debug for ListingTokenMaker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.0.is_some() {
            "ListingTokenMaker(set)"
        } else {
            "ListingTokenMaker(none)"
        })
    }
}

/// Why the proxy stored an object whole (passthrough) instead of as a delta.
/// The slug is the value of `dg-passthrough-reason`; the table in
/// `docs/product/reference/` names each one. A decision point returns one of
/// these and nothing else writes the header, so the set stays closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassthroughReason {
    /// The file type is not on the bucket's delta-eligible list.
    NotDeltaEligible,
    /// Compression is switched off for the bucket.
    CompressionDisabled,
    /// The PUT carried the `dg-no-delta` hint.
    NoDeltaRequested,
    /// The object is larger than `max_object_size`, the limit of a delta.
    OverMaxObjectSize,
    /// The file name plus `.delta` is longer than a backend allows (255 bytes).
    DeltaNameTooLong,
    /// A multipart upload larger than `DGP_MPU_DELTA_RECONSTRUCT_MAX_BYTES`.
    MultipartOverDeltaCap,
    /// The delta was not smaller than `max_delta_ratio` allows.
    DeltaRatioOverLimit,
    /// The proxy had no spool space to try a delta now (a busy proxy).
    DeltaUnavailable,
}

impl PassthroughReason {
    /// Every reason, for the tests that cover the whole set.
    pub const ALL: [Self; 8] = [
        Self::NotDeltaEligible,
        Self::CompressionDisabled,
        Self::NoDeltaRequested,
        Self::OverMaxObjectSize,
        Self::DeltaNameTooLong,
        Self::MultipartOverDeltaCap,
        Self::DeltaRatioOverLimit,
        Self::DeltaUnavailable,
    ];

    /// The value of the `dg-passthrough-reason` header.
    pub const fn slug(self) -> &'static str {
        match self {
            Self::NotDeltaEligible => "not-delta-eligible",
            Self::CompressionDisabled => "compression-disabled",
            Self::NoDeltaRequested => "no-delta-requested",
            Self::OverMaxObjectSize => "over-max-object-size",
            Self::DeltaNameTooLong => "delta-name-too-long",
            Self::MultipartOverDeltaCap => "multipart-over-delta-cap",
            Self::DeltaRatioOverLimit => "delta-ratio-over-limit",
            Self::DeltaUnavailable => "delta-unavailable",
        }
    }
}

/// Storage-type specific metadata fields
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "note")]
pub enum StorageInfo {
    /// Reference file - base for delta compression
    #[serde(rename = "reference")]
    Reference {
        /// Original S3 key that became the reference
        source_name: String,
    },

    /// Delta-compressed file
    #[serde(rename = "delta")]
    Delta {
        /// Relative path to reference file (e.g., "reference.bin")
        #[serde(alias = "ref_key")]
        ref_path: String,
        /// SHA256 of the reference file
        ref_sha256: String,
        /// Size of the delta file in bytes
        delta_size: u64,
        /// xdelta3 command used for encoding
        delta_cmd: String,
    },

    /// Passthrough storage — stored as-is with original filename (non-delta eligible or poor compression ratio)
    #[serde(rename = "passthrough", alias = "direct")]
    Passthrough,
}

impl StorageInfo {
    /// Consistent human-readable label for logging and headers.
    pub fn label(&self) -> &'static str {
        match self {
            StorageInfo::Reference { .. } => "reference",
            StorageInfo::Delta { .. } => "delta",
            StorageInfo::Passthrough => "passthrough",
        }
    }

    /// Create a placeholder Delta with only the delta_size known (from listing).
    /// Used when building metadata from LIST results without a HEAD call.
    pub fn delta_stub(delta_size: u64) -> Self {
        StorageInfo::Delta {
            ref_path: String::new(),
            ref_sha256: String::new(),
            delta_size,
            delta_cmd: String::new(),
        }
    }
}

impl FileMetadata {
    /// The created-at a NEW object's metadata gets: now, or the time pinned
    /// by [`with_created_at`] for the running task.
    fn object_created_at() -> DateTime<Utc> {
        PINNED_CREATED_AT
            .try_with(|at| *at)
            .unwrap_or_else(|_| Utc::now())
    }

    /// Create metadata for a new reference file
    pub fn new_reference(
        original_name: String,
        source_name: String,
        sha256: String,
        md5: String,
        size: u64,
        content_type: Option<String>,
    ) -> Self {
        Self {
            tool: DELTAGLIDER_TOOL.to_string(),
            original_name,
            file_sha256: sha256,
            file_size: size,
            md5,
            multipart_etag: None,
            passthrough_reason: None,
            created_at: Utc::now(),
            content_type,
            user_metadata: HashMap::new(),
            storage_info: StorageInfo::Reference { source_name },
            listing_token: Default::default(),
            stored_last_modified: None,
            backend_version: None,
            opaque_etag: None,
            stored_receipt: Default::default(),
        }
    }

    /// Create metadata for a delta file
    #[allow(clippy::too_many_arguments)]
    pub fn new_delta(
        original_name: String,
        sha256: String,
        md5: String,
        file_size: u64,
        ref_path: String,
        ref_sha256: String,
        delta_size: u64,
        content_type: Option<String>,
    ) -> Self {
        let delta_cmd = format!(
            "xdelta3 -e -9 -s reference.bin {} {}.delta",
            original_name, original_name
        );
        Self {
            tool: DELTAGLIDER_TOOL.to_string(),
            original_name,
            file_sha256: sha256,
            file_size,
            md5,
            multipart_etag: None,
            passthrough_reason: None,
            created_at: Self::object_created_at(),
            content_type,
            user_metadata: HashMap::new(),
            storage_info: StorageInfo::Delta {
                ref_path,
                ref_sha256,
                delta_size,
                delta_cmd,
            },
            listing_token: Default::default(),
            stored_last_modified: None,
            backend_version: None,
            opaque_etag: None,
            stored_receipt: Default::default(),
        }
    }

    /// Create metadata for a passthrough file (stored as-is with original name)
    pub fn new_passthrough(
        original_name: String,
        sha256: String,
        md5: String,
        size: u64,
        content_type: Option<String>,
    ) -> Self {
        Self {
            tool: DELTAGLIDER_TOOL.to_string(),
            original_name,
            file_sha256: sha256,
            file_size: size,
            md5,
            multipart_etag: None,
            passthrough_reason: None,
            created_at: Self::object_created_at(),
            content_type,
            user_metadata: HashMap::new(),
            storage_info: StorageInfo::Passthrough,
            listing_token: Default::default(),
            stored_last_modified: None,
            backend_version: None,
            opaque_etag: None,
            stored_receipt: Default::default(),
        }
    }

    /// `self` with the reason it is stored whole. Only a passthrough object
    /// has one: any other storage type keeps `None`.
    pub fn with_passthrough_reason(mut self, reason: PassthroughReason) -> Self {
        if matches!(self.storage_info, StorageInfo::Passthrough) {
            self.passthrough_reason = Some(reason.slug().to_string());
        }
        self
    }

    /// Create best-effort fallback metadata for an object that exists in storage
    /// but has no DeltaGlider metadata (unmanaged file). Used by both S3 and
    /// filesystem backends when metadata headers/xattrs are absent.
    pub fn fallback(
        original_name: String,
        size: u64,
        md5: String,
        created_at: DateTime<Utc>,
        content_type: Option<String>,
        storage_info: StorageInfo,
    ) -> Self {
        Self {
            tool: DELTAGLIDER_TOOL.to_string(),
            original_name,
            file_sha256: String::new(),
            file_size: size,
            md5,
            multipart_etag: None,
            passthrough_reason: None,
            created_at,
            content_type,
            user_metadata: HashMap::new(),
            storage_info,
            listing_token: Default::default(),
            stored_last_modified: None,
            backend_version: None,
            opaque_etag: None,
            stored_receipt: Default::default(),
        }
    }

    /// Create metadata for an S3 directory marker (zero-byte "folder/" object).
    pub fn directory_marker(key: &str) -> Self {
        Self {
            tool: DELTAGLIDER_TOOL.to_string(),
            original_name: key.to_string(),
            file_sha256: String::new(),
            file_size: 0,
            md5: "d41d8cd98f00b204e9800998ecf8427e".to_string(),
            multipart_etag: None,
            passthrough_reason: None,
            created_at: Utc::now(),
            content_type: Some("application/x-directory".to_string()),
            user_metadata: HashMap::new(),
            storage_info: StorageInfo::Passthrough,
            listing_token: Default::default(),
            stored_last_modified: None,
            backend_version: None,
            opaque_etag: None,
            stored_receipt: Default::default(),
        }
    }

    /// `self` as a backend read with the stored time `at` (unix seconds)
    /// would give it, for the read rule's unit tests.
    #[cfg(test)]
    pub(crate) fn stored_at_for_tests(mut self, at: Option<i64>) -> Self {
        self.stored_last_modified = at.and_then(|s| DateTime::from_timestamp(s, 0));
        self
    }

    /// Convert metadata to a bare-key map (keys like `dg-tool`, `user-{key}`).
    /// This is the single source of truth for the metadata-to-map conversion.
    /// Used by the S3 backend for `x-amz-meta-*` headers
    /// for the ListObjectsV2 `metadata=true` extension.
    pub fn to_bare_metadata_map(&self) -> HashMap<String, String> {
        use crate::types::meta_keys as mk;
        let mut map = HashMap::new();

        map.insert(mk::TOOL.to_string(), self.tool.clone());
        map.insert(mk::ORIGINAL_NAME.to_string(), self.original_name.clone());
        map.insert(mk::FILE_SHA256.to_string(), self.file_sha256.clone());
        map.insert(mk::FILE_SIZE.to_string(), self.file_size.to_string());
        map.insert(mk::MD5.to_string(), self.md5.clone());
        if let Some(ref mp_etag) = self.multipart_etag {
            // H1 fix: persist the multipart ETag so HEAD/GET/LIST return
            // the same ETag the CompleteMultipartUpload response gave.
            map.insert("dg-multipart-etag".to_string(), mp_etag.clone());
        }
        if let Some(ref ct) = self.content_type {
            map.insert("content-type".to_string(), ct.clone());
        }
        map.insert(
            mk::CREATED_AT.to_string(),
            self.created_at.format("%Y-%m-%dT%H:%M:%S%.6fZ").to_string(),
        );

        match &self.storage_info {
            StorageInfo::Reference { source_name } => {
                map.insert(mk::NOTE.to_string(), "reference".to_string());
                map.insert(mk::SOURCE_NAME.to_string(), source_name.clone());
            }
            StorageInfo::Delta {
                ref_path,
                ref_sha256,
                delta_size,
                delta_cmd,
            } => {
                map.insert(mk::NOTE.to_string(), "delta".to_string());
                // Write as dg-ref-path (new canonical name)
                map.insert(mk::REF_PATH.to_string(), ref_path.clone());
                map.insert(mk::REF_SHA256.to_string(), ref_sha256.clone());
                map.insert(mk::DELTA_SIZE.to_string(), delta_size.to_string());
                map.insert(mk::DELTA_CMD.to_string(), delta_cmd.clone());
            }
            StorageInfo::Passthrough => {
                map.insert(mk::NOTE.to_string(), "passthrough".to_string());
                if let Some(ref reason) = self.passthrough_reason {
                    map.insert(mk::PASSTHROUGH_REASON.to_string(), reason.clone());
                }
            }
        }

        for (key, value) in &self.user_metadata {
            map.insert(format!("user-{}", key), value.clone());
        }

        map
    }

    /// The ETag that a client sees: the stored ETag in a bucket with
    /// `opaque_etag`, else [`Self::content_etag`]. Only the client surfaces
    /// call it (guard `client_etag_call_sites`).
    pub fn etag(&self) -> String {
        if let Some(stored) = self.stored_receipt.etag() {
            return stored;
        }
        if let Some(stored) = &self.opaque_etag {
            return stored.clone();
        }
        self.content_etag()
    }

    /// True when this metadata presents the backend's stored ETag rather than
    /// the plaintext MD5 (`opaque_etag`).
    pub fn has_opaque_etag(&self) -> bool {
        self.opaque_etag.is_some() || self.stored_receipt.etag().is_some()
    }

    /// A copy for the stored form of this write: it shares the receipt, so
    /// the backend's stored ETag reaches the caller's metadata.
    pub fn derive(&self) -> FileMetadata {
        let mut m = self.clone();
        m.stored_receipt = self.stored_receipt.share();
        m
    }

    /// The ETag that the response of a write names. A bucket that shows the
    /// stored ETag needs the receipt that its backend filled (a folder marker
    /// has none: its stored ETag is the MD5 of nothing). `None`: the write
    /// left no receipt, and no response may name an ETag. An armed receipt
    /// counts as a stored-ETag bucket, whatever the lookup of the caller said.
    pub fn written_etag(&self, presents_stored: bool) -> Option<String> {
        let stored = presents_stored || self.stored_receipt.is_armed();
        if !stored || self.original_name.ends_with('/') {
            return Some(self.etag());
        }
        self.stored_receipt.etag()
    }

    /// Every ETag that names this stored object: the content ETag and, where
    /// a bucket shows the stored ETag, that one. A cold listing holds only
    /// the stored ETag (in `md5`), a HEAD holds both, so two entries of one
    /// object share at least one. Internal identity checks compare these.
    pub fn identity_etags(&self) -> Vec<String> {
        let mut out = vec![self.content_etag()];
        if let Some(stored) = &self.opaque_etag {
            out.push(quote_etag(stored));
        }
        out
    }

    /// The ETag of the content: the quoted MD5, or the multipart ETag that
    /// the Complete answered. Internal identity checks use this one.
    pub fn content_etag(&self) -> String {
        // H1 fix: CompleteMultipartUpload returns `"md5(concat)-N"`
        // as the ETag. When present, honour it verbatim so HEAD/GET/LIST
        // agree with the Complete response. Otherwise fall back to
        // full-body MD5 (the S3 contract for single-PUT objects).
        if let Some(override_etag) = self.multipart_etag.as_ref() {
            // The multipart_etag is already wrapped in the canonical
            // quoted form by the handler, but defend against direct
            // assignments by normalising.
            if override_etag.starts_with('"') && override_etag.ends_with('"') {
                return override_etag.clone();
            }
            return format!("\"{}\"", override_etag);
        }
        format!("\"{}\"", self.md5)
    }

    /// Set the user metadata to persist, minus the store hints: a hint is an
    /// instruction to one PUT, not a fact about the object.
    pub fn set_user_metadata(&mut self, mut user_metadata: HashMap<String, String>) {
        user_metadata.retain(|k, _| !k.eq_ignore_ascii_case(meta_keys::NO_DELTA));
        self.user_metadata = user_metadata;
    }

    /// Check if this is a reference file
    pub fn is_reference(&self) -> bool {
        matches!(self.storage_info, StorageInfo::Reference { .. })
    }

    /// Check if this is a delta file
    pub fn is_delta(&self) -> bool {
        matches!(self.storage_info, StorageInfo::Delta { .. })
    }

    /// A delta entry built from LIST data alone (no HEAD): the `delta_stub`
    /// shape with an empty `ref_sha256`. Its `file_size` is the STORED (delta)
    /// size, not the original one.
    pub fn is_unresolved_delta_stub(&self) -> bool {
        matches!(&self.storage_info, StorageInfo::Delta { ref_sha256, .. } if ref_sha256.is_empty())
    }

    /// A listed entry whose seal did not open (its key is not configured,
    /// or it was moved or edited on the backend): the encrypting wrapper
    /// lists it as stored, with the identity token in place of its content
    /// hash. Its facts are not the object's, and a read of it fails.
    pub fn is_unopened_seal(&self) -> bool {
        self.file_sha256.starts_with(SEAL_IDENTITY_PREFIX)
    }

    /// Get the delta size if this is a delta file
    pub fn delta_size(&self) -> Option<u64> {
        match &self.storage_info {
            StorageInfo::Delta { delta_size, .. } => Some(*delta_size),
            _ => None,
        }
    }

    /// On-disk bytes occupied by this single object. The single canonical
    /// per-object accessor — all "how big is this thing on disk" callers
    /// must route through here so a stored-size definition lives in
    /// exactly one place.
    ///
    /// Semantics by storage class:
    ///   * `Delta`       → `delta_size` (the `.delta` file on disk)
    ///   * `Reference`   → `file_size` (the `reference.bin` itself)
    ///   * `Passthrough` → `file_size` (stored as-is)
    ///
    /// Note: `Reference` objects are NOT in the user-visible listing —
    /// callers that fold references into a per-scope total must source
    /// them from the census walk (`census::scan`), not from a normal
    /// `list_objects` walk. See `src/deltaglider/savings.rs` for the
    /// scope-level accumulator that ties this together.
    pub fn stored_size(&self) -> u64 {
        match &self.storage_info {
            StorageInfo::Delta { delta_size, .. } => *delta_size,
            StorageInfo::Reference { .. } | StorageInfo::Passthrough => self.file_size,
        }
    }

    /// Get compression ratio if this is a delta file
    pub fn compression_ratio(&self) -> Option<f32> {
        match &self.storage_info {
            StorageInfo::Delta { delta_size, .. } => {
                if self.file_size == 0 {
                    Some(1.0)
                } else {
                    Some(*delta_size as f32 / self.file_size as f32)
                }
            }
            _ => None,
        }
    }
}

/// Result of a storage operation
#[derive(Debug, Clone)]
pub struct StoreResult {
    pub metadata: FileMetadata,
    /// Actual bytes written to storage (may be less than original for deltas)
    pub stored_size: u64,
    /// Usage-counter accounting captured by the store path (the only place that
    /// knows prior state). `replaced` = the prior object's metadata when this
    /// PUT overwrote an existing key (its contribution must be subtracted so the
    /// counter nets to +0 objects on overwrite); `None` on a fresh create.
    /// `reference_created_bytes` = bytes of a brand-new `reference.bin` this PUT
    /// seeded (added to stored_bytes, symmetric with delete's reclamation).
    pub replaced: Option<Box<FileMetadata>>,
    pub reference_created_bytes: u64,
    /// This write created its deltaspace's `reference.bin` and kept it (the
    /// write committed a delta against it). Told to the writer in the
    /// `x-deltaglider-baseline: created` response header.
    pub baseline_created: bool,
}

impl StoreResult {
    /// Construct with no overwrite/reference accounting (a fresh create that
    /// seeded no reference). The store path enriches via [`Self::with_accounting`].
    pub fn new(metadata: FileMetadata, stored_size: u64) -> Self {
        Self {
            metadata,
            stored_size,
            replaced: None,
            reference_created_bytes: 0,
            baseline_created: false,
        }
    }

    /// Attach overwrite/reference-creation accounting (called by the store path).
    pub fn with_accounting(
        mut self,
        replaced: Option<FileMetadata>,
        reference_created_bytes: u64,
    ) -> Self {
        self.replaced = replaced.map(Box::new);
        self.reference_created_bytes = reference_created_bytes;
        self
    }

    /// Mark that this write created and kept its deltaspace's baseline.
    pub fn with_baseline_created(mut self, created: bool) -> Self {
        self.baseline_created = created;
        self
    }
}

/// Deduplicate `(key, FileMetadata)` pairs, keeping only the entry with the
/// latest `created_at` for each key. Returns the result sorted by key.
///
/// Used by both the engine's `list_objects_bulk` and the S3 backend's
/// `resolve_classified_lite` to ensure a single source of truth for the
/// "which version wins" policy.
pub fn dedup_keep_latest(items: Vec<(String, FileMetadata)>) -> Vec<(String, FileMetadata)> {
    let mut latest: HashMap<String, FileMetadata> = HashMap::new();
    for (key, meta) in items {
        match latest.entry(key) {
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(meta);
            }
            std::collections::hash_map::Entry::Occupied(mut e) => {
                if meta.created_at > e.get().created_at {
                    e.insert(meta);
                }
            }
        }
    }
    let mut result: Vec<(String, FileMetadata)> = latest.into_iter().collect();
    result.sort_by(|a, b| a.0.cmp(&b.0));
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #130: a write whose receipt is armed but not filled never
    /// names the content ETag, whatever the bucket lookup answered.
    #[test]
    fn a_pending_receipt_has_no_written_etag() {
        let meta = FileMetadata::new_passthrough("a".into(), "s".into(), "m".into(), 1, None);
        meta.stored_receipt.arm();
        for presents_stored in [true, false] {
            assert_eq!(
                meta.written_etag(presents_stored),
                None,
                "{presents_stored}"
            );
        }
        meta.stored_receipt.record("\"stored\"");
        for presents_stored in [true, false] {
            assert_eq!(
                meta.written_etag(presents_stored).as_deref(),
                Some("\"stored\"")
            );
        }
        // No receipt, no stored-ETag bucket: the content ETag.
        let plain = FileMetadata::new_passthrough("a".into(), "s".into(), "m".into(), 1, None);
        assert_eq!(plain.written_etag(false), Some("\"m\"".to_string()));
        assert_eq!(plain.written_etag(true), None);
    }

    #[tokio::test]
    async fn with_created_at_pins_object_metadata_only() {
        let at = DateTime::parse_from_rfc3339("2026-01-02T03:04:05Z")
            .unwrap()
            .with_timezone(&Utc);
        let (pt, delta, reference) = with_created_at(at, async {
            (
                FileMetadata::new_passthrough("a".into(), "s".into(), "m".into(), 1, None),
                FileMetadata::new_delta(
                    "b".into(),
                    "s".into(),
                    "m".into(),
                    1,
                    "r".into(),
                    "rs".into(),
                    1,
                    None,
                ),
                FileMetadata::new_reference(
                    "r".into(),
                    "b".into(),
                    "s".into(),
                    "m".into(),
                    1,
                    None,
                ),
            )
        })
        .await;
        assert_eq!(pt.created_at, at);
        assert_eq!(delta.created_at, at);
        assert_ne!(
            reference.created_at, at,
            "reference.bin keeps the real time"
        );
        // Outside the scope: now.
        let now = FileMetadata::new_passthrough("a".into(), "s".into(), "m".into(), 1, None);
        assert!(now.created_at > at);
    }

    #[test]
    fn test_object_key_parse() {
        let key = ObjectKey::parse("mybucket", "releases/v1.0.0/app.zip");
        assert_eq!(key.bucket, "mybucket");
        assert_eq!(key.prefix, "releases/v1.0.0");
        assert_eq!(key.filename, "app.zip");
        assert_eq!(key.deltaspace_id(), "releases/v1.0.0");
    }

    #[test]
    fn test_object_key_parse_root() {
        let key = ObjectKey::parse("mybucket", "file.zip");
        assert_eq!(key.prefix, "");
        assert_eq!(key.filename, "file.zip");
        assert_eq!(key.deltaspace_id(), ""); // Root-level files have empty deltaspace_id
    }

    #[test]
    fn test_object_key_parse_leading_slash() {
        let key = ObjectKey::parse("mybucket", "/path/to/file.zip");
        assert_eq!(key.prefix, "path/to");
        assert_eq!(key.filename, "file.zip");
    }

    #[test]
    fn test_reference_metadata() {
        let meta = FileMetadata::new_reference(
            "app.zip".to_string(),
            "releases/v1.0/app.zip".to_string(),
            "abc123".to_string(),
            "def456".to_string(),
            1024,
            Some("application/zip".to_string()),
        );
        assert!(meta.is_reference());
        assert!(!meta.is_delta());
        assert_eq!(meta.tool, DELTAGLIDER_TOOL);
    }

    #[test]
    fn test_delta_metadata() {
        let meta = FileMetadata::new_delta(
            "app.zip".to_string(),
            "abc123".to_string(),
            "def456".to_string(),
            1024,
            "releases/v1.0/reference.bin".to_string(),
            "ref_sha".to_string(),
            256,
            None,
        );
        assert!(meta.is_delta());
        assert_eq!(meta.delta_size(), Some(256));
        assert_eq!(meta.compression_ratio(), Some(0.25));
    }

    #[test]
    fn test_metadata_serialization() {
        let meta = FileMetadata::new_delta(
            "app.zip".to_string(),
            "abc123".to_string(),
            "def456".to_string(),
            1024,
            "releases/reference.bin".to_string(),
            "ref_sha".to_string(),
            256,
            None,
        );
        let json = serde_json::to_string_pretty(&meta).unwrap();
        assert!(json.contains(DELTAGLIDER_TOOL));
        assert!(json.contains("ref_path"));
        assert!(json.contains("delta_cmd"));

        // Deserialize back
        let parsed: FileMetadata = serde_json::from_str(&json).unwrap();
        assert!(parsed.is_delta());
    }

    // === Key validation security tests ===

    #[test]
    fn test_validate_rejects_path_traversal() {
        let key = ObjectKey::parse("bucket", "../../../etc/passwd");
        assert!(key.validate_object().is_err());
    }

    #[test]
    fn test_validate_rejects_backslash() {
        let key = ObjectKey::parse("bucket", "path\\file");
        assert!(key.validate_object().is_err());
    }

    #[test]
    fn test_validate_rejects_nul_byte() {
        let key = ObjectKey::parse("bucket", "path\0file");
        assert!(key.validate_object().is_err());
    }

    #[test]
    fn test_validate_rejects_empty_filename() {
        // `prefix/` is a folder marker (review D3); only the empty key and a
        // bare `/` have no object name.
        assert!(ObjectKey::parse("bucket", "").validate_object().is_err());
        assert!(ObjectKey::parse("bucket", "/").validate_object().is_err());
    }

    #[test]
    fn test_validate_rejects_dot_dot_filename() {
        let key = ObjectKey::parse("bucket", "..");
        assert!(key.validate_object().is_err());
    }

    #[test]
    fn test_validate_prefix_rejects_traversal() {
        assert!(ObjectKey::validate_prefix("../bad").is_err());
    }

    #[test]
    fn test_validate_prefix_allows_normal() {
        assert!(ObjectKey::validate_prefix("releases/v1.0/").is_ok());
    }

    #[test]
    fn test_validate_rejects_double_slash() {
        // The CI-uploader path-join bug: an internal `//` is refused at INGEST.
        assert!(ObjectKey::parse("b", "ror/builds//enterprise/x.zip")
            .validate_ingest(WriteOrigin::Client)
            .is_err());
        // ...but reads/deletes stay permissive so existing `//` objects are
        // reachable for cleanup.
        assert!(ObjectKey::parse("b", "ror/builds//enterprise/x.zip")
            .validate_object()
            .is_ok());
        // `//` just before the file name: prefix `a/`, still an empty segment.
        assert!(ObjectKey::parse("b", "a//x.zip")
            .validate_ingest(WriteOrigin::Client)
            .is_err());
        assert!(ObjectKey::parse("b", "a///x.zip")
            .validate_ingest(WriteOrigin::Client)
            .is_err());
        // A clean key + a single trailing slash (folder marker) stay valid on ingest.
        assert!(ObjectKey::parse("b", "ror/builds/enterprise/x.zip")
            .validate_ingest(WriteOrigin::Client)
            .is_ok());
        assert!(ObjectKey::validate_prefix("ror/builds/").is_ok());
    }

    /// Review D3: `photos/` is an object key (a folder marker), valid for
    /// every object operation. `/` alone and `a//` are not.
    #[test]
    fn folder_marker_keys_are_valid_objects() {
        let marker = ObjectKey::parse("b", "photos/2024/");
        assert!(marker.is_directory_marker());
        assert_eq!(marker.full_key(), "photos/2024/");
        assert!(marker.validate_object().is_ok());
        assert!(marker.validate_ingest(WriteOrigin::Client).is_ok());
        assert!(ObjectKey::parse("b", "/").validate_object().is_err());
        assert!(ObjectKey::parse("b", "a//")
            .validate_ingest(WriteOrigin::Client)
            .is_err());
        assert!(ObjectKey::parse("b", "../").validate_object().is_err());
        assert!(!ObjectKey::parse("b", "photos/a.jpg").is_directory_marker());
    }

    /// `stored_last_modified` is a read-side fact: neither the bare
    /// metadata map (S3 `x-amz-meta-*`) nor the serialised form (filesystem
    /// xattr) carries it, so no write stores it.
    #[test]
    fn stored_last_modified_is_never_stored() {
        let plain =
            FileMetadata::new_passthrough("a".into(), "0".repeat(64), "0".repeat(32), 1, None);
        let mut read = plain.clone();
        read.stored_last_modified = DateTime::from_timestamp(1_000_000_000, 0);
        assert_eq!(read.to_bare_metadata_map(), plain.to_bare_metadata_map());
        let json = serde_json::to_string(&read).unwrap();
        assert_eq!(json, serde_json::to_string(&plain).unwrap());
        let back: FileMetadata = serde_json::from_str(&json).unwrap();
        assert_eq!(back.stored_last_modified, None);
    }

    #[test]
    /// The facts namespace (listing facts, the key claim) is reserved for
    /// every client request, not only ingest: a client that could DELETE
    /// `.dg/facts/!!key-claim` would unclaim the bucket.
    fn listing_facts_namespace_is_reserved_for_every_request() {
        for key in [
            ".dg/facts/x!!1.e.1.2.e",
            crate::storage::listing_facts::KEY_CLAIM_KEY,
            crate::storage::listing_facts::CONVERSION_MARKER_KEY,
        ] {
            let k = ObjectKey::parse("b", key);
            assert!(k.validate_object().is_err(), "{key}");
            assert!(k.validate_ingest(WriteOrigin::Client).is_err(), "{key}");
        }
    }

    /// F19 (epic #142): `.dg` is the proxy's own directory name at any
    /// depth. Every request that names a key refuses it: PUT, GET, HEAD,
    /// DELETE and a copy source (L1, #171).
    #[test]
    fn a_dg_directory_is_refused_on_every_key_request_at_any_depth() {
        for key in [
            ".dg/other.txt",
            "a/.dg/facts/x",
            "a/.dg/x",
            "a/b/.dg/c/d",
            ".dg/",
            "a/.dg",
            ".dg",
        ] {
            let k = ObjectKey::parse("b", key);
            for e in [
                k.validate_ingest(WriteOrigin::Client)
                    .unwrap_err()
                    .to_string(),
                k.validate_object().unwrap_err().to_string(),
            ] {
                assert!(e.contains("reserved directory name"), "{key}: {e}");
            }
        }
        for key in [
            ".dgx/a",
            ".dg-x",
            "a/.dg.txt",
            ".well-known/a",
            "dg/a",
            "a.dg/b",
        ] {
            assert!(
                ObjectKey::parse("b", key)
                    .validate_ingest(WriteOrigin::Client)
                    .is_ok(),
                "{key}"
            );
        }
        for key in [".dgx/a", "a.dg/b"] {
            assert!(
                ObjectKey::parse("b", key).validate_object().is_ok(),
                "{key}"
            );
        }
    }

    /// Explore #13: the refusal names the rule it applies and links the
    /// page that lists every reserved or normalised key.
    #[test]
    fn reserved_key_refusals_name_the_rule() {
        let e = ObjectKey::parse("b", "docs/reference.bin")
            .validate_object()
            .unwrap_err()
            .to_string();
        assert!(e.contains("'docs/reference.bin'"), "{e}");
        assert!(e.contains("delta baseline"), "{e}");
        assert!(e.contains(RESERVED_KEYS_DOC_URL), "{e}");
        let e = ObjectKey::parse("b", "backups/db.sql.delta")
            .validate_object()
            .unwrap_err()
            .to_string();
        assert!(e.contains("'backups/db.sql.delta'"), "{e}");
        assert!(e.contains("'.delta'"), "{e}");
        assert!(e.contains(RESERVED_KEYS_DOC_URL), "{e}");
        let e = ObjectKey::parse("b", ".dg/facts/x")
            .validate_ingest(WriteOrigin::Client)
            .unwrap_err()
            .to_string();
        assert!(e.contains("listing facts"), "{e}");
        assert!(e.contains(RESERVED_KEYS_DOC_URL), "{e}");
    }

    /// The capability probe's folder takes no client write, but a key that
    /// an older release stored there stays readable and deletable.
    #[test]
    fn the_probe_folder_takes_no_new_client_key() {
        use crate::coordination::cas_probe::PROBE_PREFIX;
        for key in [
            format!("{PROBE_PREFIX}report.pdf"),
            format!("{PROBE_PREFIX}sub/x"),
        ] {
            let e = ObjectKey::parse("b", &key)
                .validate_ingest(WriteOrigin::Client)
                .unwrap_err()
                .to_string();
            assert!(e.contains(PROBE_PREFIX), "{e}");
            assert!(e.contains(RESERVED_KEYS_DOC_URL), "{e}");
            assert!(
                ObjectKey::parse("b", &key).validate_object().is_ok(),
                "{key}"
            );
        }
        assert!(ObjectKey::parse("b", ".deltaglider/other/x")
            .validate_ingest(WriteOrigin::Client)
            .is_ok());
        assert!(ObjectKey::parse("b", &format!("a/{PROBE_PREFIX}x"))
            .validate_ingest(WriteOrigin::Client)
            .is_ok());
    }

    #[test]
    fn test_validate_rejects_reference_bin() {
        let key = ObjectKey::parse("bucket", "prefix/reference.bin");
        assert!(key.validate_object().is_err());
    }

    #[test]
    fn test_validate_rejects_dot_delta_suffix() {
        let key = ObjectKey::parse("bucket", "prefix/file.zip.delta");
        assert!(key.validate_object().is_err());
    }

    #[test]
    fn test_validate_allows_reference_in_prefix() {
        // "reference.bin" is only reserved as a filename, not in the prefix
        let key = ObjectKey::parse("bucket", "reference.bin/file.txt");
        assert!(key.validate_object().is_ok());
    }

    #[test]
    fn test_validate_allows_delta_like_name() {
        // "delta" without the dot prefix is fine
        let key = ObjectKey::parse("bucket", "prefix/my-delta");
        assert!(key.validate_object().is_ok());
    }

    #[test]
    fn test_fallback_metadata_has_passthrough_storage_info() {
        let meta = FileMetadata::fallback(
            "test.bin".to_string(),
            1024,
            "abc123".to_string(),
            chrono::Utc::now(),
            Some("application/octet-stream".to_string()),
            StorageInfo::Passthrough,
        );
        assert_eq!(meta.file_size, 1024);
        assert_eq!(meta.original_name, "test.bin");
        assert!(meta.file_sha256.is_empty());
        assert!(matches!(meta.storage_info, StorageInfo::Passthrough));
    }

    // === H1 fix: multipart ETag persistence ===

    /// Without a multipart_etag, `etag()` returns the MD5-based ETag
    /// (single-PUT behaviour).
    #[test]
    fn test_etag_returns_md5_when_no_multipart_override() {
        let meta = FileMetadata::new_passthrough(
            "file.bin".to_string(),
            "sha".to_string(),
            "deadbeef".to_string(),
            100,
            None,
        );
        assert_eq!(meta.etag(), "\"deadbeef\"");
    }

    /// With a multipart_etag set, `etag()` returns it verbatim (already
    /// quoted).
    #[test]
    fn test_etag_honours_multipart_override_quoted() {
        let mut meta = FileMetadata::new_passthrough(
            "file.bin".to_string(),
            "sha".to_string(),
            "deadbeef".to_string(),
            100,
            None,
        );
        meta.multipart_etag = Some("\"cafe-2\"".to_string());
        assert_eq!(meta.etag(), "\"cafe-2\"");
    }

    /// Defence: if the override is unquoted by mistake, etag() still
    /// wraps it in quotes for S3 compatibility.
    #[test]
    fn test_etag_wraps_unquoted_multipart_override() {
        let mut meta = FileMetadata::new_passthrough(
            "file.bin".to_string(),
            "sha".to_string(),
            "deadbeef".to_string(),
            100,
            None,
        );
        meta.multipart_etag = Some("abc-3".to_string());
        assert_eq!(meta.etag(), "\"abc-3\"");
    }

    /// Serde round-trip: persisted xattr must preserve multipart_etag.
    #[test]
    fn test_metadata_serde_preserves_multipart_etag() {
        let mut meta = FileMetadata::new_passthrough(
            "file.bin".to_string(),
            "sha".to_string(),
            "deadbeef".to_string(),
            100,
            None,
        );
        meta.multipart_etag = Some("\"xyz-5\"".to_string());

        let json = serde_json::to_string(&meta).unwrap();
        let round: FileMetadata = serde_json::from_str(&json).unwrap();
        assert_eq!(round.multipart_etag, Some("\"xyz-5\"".to_string()));
        assert_eq!(round.etag(), "\"xyz-5\"");
    }

    /// Serde omits the field when None (keeps existing xattr payloads
    /// backwards-compatible — they don't grow spuriously).
    #[test]
    fn test_metadata_serde_omits_none_multipart_etag() {
        let meta = FileMetadata::new_passthrough(
            "file.bin".to_string(),
            "sha".to_string(),
            "deadbeef".to_string(),
            100,
            None,
        );
        let json = serde_json::to_string(&meta).unwrap();
        assert!(
            !json.contains("multipart_etag"),
            "multipart_etag=None should be omitted from serialization, got: {}",
            json
        );
    }
}

#[cfg(test)]
mod reserved_name_tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn the_reserved_names_in_any_case() {
        use ReservedName::*;
        for (name, kind) in [
            ("reference.bin", Baseline),
            ("REFERENCE.BIN", Baseline),
            ("Reference.Bin", Baseline),
            (".dg", InternalDir),
            (".DG", InternalDir),
            (".dg-folder-marker", FolderMarker),
            (".DG-Folder-Marker", FolderMarker),
            (".dg-tmp.abc", TempFile),
            (".DG-TMP.", TempFile),
            // KELVIN SIGN (U+212A) lowercases to `k`; APFS folds it, so this
            // is the marker file there.
            (".dg-folder-mar\u{212A}er", FolderMarker),
            (".DG-FOLDER-MAR\u{212A}ER", FolderMarker),
            ("app.zip.delta", DeltaSuffix),
            ("app.zip.DELTA", DeltaSuffix),
            (".delta", DeltaSuffix),
        ] {
            assert_eq!(reserved_name(name), Some(kind), "{name}");
        }
        for name in [
            "api-reference.bin",
            "reference.bin.txt",
            ".dgx",
            ".dg-x",
            ".dg-tmp",
            "delta",
            "x.deltas",
            "",
            "app.zip",
        ] {
            assert_eq!(reserved_name(name), None, "{name}");
        }
    }

    /// DGP-17: a reserved name in ANY segment refuses a write, with a message
    /// that names the segment; a read or delete of such a key still passes
    /// key validation (an operator can clean up).
    #[test]
    fn a_write_refuses_a_reserved_segment_at_any_position() {
        for key in [
            "a/reference.bin/x.txt",
            "a/REFERENCE.BIN/x.txt",
            "reference.bin/x",
            "a/x.zip.delta/y",
            "a/X.ZIP.DELTA/y",
            "a/.dg-folder-marker/y",
            "a/.dg-tmp.q/y",
            "a/b/.DG/y",
            "a/Reference.Bin",
            "a/x.DELTA",
            ".deltaglider/_CWPROBE/x",
        ] {
            let k = ObjectKey::parse("b", key);
            let err = k
                .validate_data_ingest(WriteOrigin::Client)
                .expect_err(key)
                .to_string();
            assert!(err.contains("refused"), "{key}: {err}");
        }
        let err = ObjectKey::parse("b", "a/reference.bin/x.txt")
            .validate_data_ingest(WriteOrigin::Client)
            .unwrap_err()
            .to_string();
        assert!(err.contains("'reference.bin'"), "{err}");
        for key in [
            "a/reference.bin/x.txt",
            "a/x.zip.delta/y",
            "a/.dg-folder-marker/y",
        ] {
            assert!(
                ObjectKey::parse("b", key).validate_object().is_ok(),
                "{key}"
            );
        }
        for key in ["a/ref.bin", "a/x.zip", "a/b/c.txt", "reference.binx/y"] {
            assert!(
                ObjectKey::parse("b", key)
                    .validate_data_ingest(WriteOrigin::Client)
                    .is_ok(),
                "{key}"
            );
        }
    }

    /// The two write gates. A client write keeps the strict folded any-segment
    /// rule; a job copy of an existing key is judged by the exact names that
    /// collide on the destination (the destination backend adds its own case rule).
    #[test]
    fn a_job_copy_is_judged_by_the_exact_destination_rule() {
        for key in [
            "logs/run.DELTA",
            "Reference.Bin",
            "a/.Dg/x",
            "a/reference.bin/x",
            "a/b.delta/c",
            "a/.dg-folder-marker/y",
        ] {
            let k = ObjectKey::parse("b", key);
            assert!(
                k.validate_ingest(WriteOrigin::Client).is_err(),
                "client {key}"
            );
            let job = k.validate_ingest(WriteOrigin::Job);
            // `a/.Dg/x` is a real directory name on a case-sensitive root and on S3.
            assert!(job.is_ok(), "job {key}: {job:?}");
        }
        let probe = format!("{}x", crate::coordination::cas_probe::PROBE_PREFIX);
        for key in [
            "a/reference.bin",
            "x.delta",
            "d/y.delta",
            "a/.dg/x",
            ".dg/x",
            "a//b",
            probe.as_str(),
        ] {
            let k = ObjectKey::parse("b", key);
            assert!(k.validate_ingest(WriteOrigin::Job).is_err(), "job {key}");
            assert!(
                k.validate_ingest(WriteOrigin::Client).is_err(),
                "client {key}"
            );
        }
        // A job still refuses what the data PUT refuses beyond the name rule.
        assert!(ObjectKey::parse("b", "d/")
            .validate_data_ingest(WriteOrigin::Job)
            .is_err());
    }

    proptest! {
        /// Any case variant of a reserved name is reserved, at every
        /// position of the key.
        #[test]
        fn every_case_variant_in_every_position_is_refused(
            base in prop::sample::select(vec!["reference.bin", ".dg", ".dg-folder-marker", ".dg-tmp.x", "a.delta"]),
            flips in prop::collection::vec(any::<bool>(), 0..24),
            before in prop::collection::vec("[a-z0-9]{1,5}", 0..3),
            after in prop::collection::vec("[a-z0-9]{1,5}", 0..3),
        ) {
            let name: String = base
                .chars()
                .enumerate()
                .map(|(i, c)| if flips.get(i).copied().unwrap_or(false) { c.to_ascii_uppercase() } else { c })
                .collect();
            prop_assert!(reserved_name(&name).is_some(), "{}", name);
            let mut segments: Vec<String> = before.clone();
            segments.push(name.clone());
            segments.extend(after.clone());
            let key = segments.join("/");
            prop_assert_eq!(first_reserved_segment(&key).map(|(s, _)| s.to_string()), Some(name));
            prop_assert!(ObjectKey::parse("b", &key).validate_data_ingest(WriteOrigin::Client).is_err(), "{}", key);
        }

        /// Any string that lowercases to a reserved name is reserved, whatever
        /// the letters that spell it (Unicode case folding, not only ASCII).
        #[test]
        fn every_string_that_lowercases_to_a_reserved_name_is_refused(
            base in prop::sample::select(vec!["reference.bin", ".dg", ".dg-folder-marker"]),
            picks in prop::collection::vec(0usize..4, 0..24),
        ) {
            let name: String = base
                .chars()
                .enumerate()
                .map(|(i, c)| {
                    let pool = [c, c.to_ascii_uppercase(), '\u{212A}', c.to_uppercase().next().unwrap_or(c)];
                    let pick = pool[picks.get(i).copied().unwrap_or(0)];
                    if pick.to_lowercase().eq(c.to_lowercase()) { pick } else { c }
                })
                .collect();
            prop_assert_eq!(name.chars().flat_map(char::to_lowercase).collect::<String>(), base);
            prop_assert!(reserved_name(&name).is_some(), "{}", name);
            let key = format!("a/{name}/x");
            prop_assert!(ObjectKey::parse("b", &key).validate_data_ingest(WriteOrigin::Client).is_err(), "{}", key);
        }

        /// The same for the prefix and suffix rules: any text after
        /// `.dg-tmp.`, any text before `.delta`, in any spelling.
        #[test]
        fn folded_prefix_and_suffix_rules_refuse(
            stem in "[a-z0-9 \u{212A}]{0,8}",
            upper in any::<bool>(),
        ) {
            let delta = if upper { ".DELTA" } else { ".delta" };
            let temp = if upper { ".DG-TMP." } else { ".dg-tmp." };
            prop_assert_eq!(reserved_name(&format!("{stem}{delta}")), Some(ReservedName::DeltaSuffix));
            prop_assert_eq!(reserved_name(&format!("{temp}{stem}")), Some(ReservedName::TempFile));
        }

        /// A key whose segments are none reserved is not refused by the rule.
        #[test]
        fn plain_segments_are_never_reserved(segments in prop::collection::vec("[a-z0-9]{1,6}", 1..5)) {
            prop_assert!(first_reserved_segment(&segments.join("/")).is_none());
        }
    }
}

#[cfg(test)]
mod key_path_proptests {
    use super::{validate_key_path, ObjectKey, WriteOrigin};
    use proptest::prelude::*;

    proptest! {
        /// The validator never panics on arbitrary input, either mode.
        #[test]
        fn never_panics(s in ".{0,200}", allow_slashes in any::<bool>()) {
            let _ = validate_key_path(&s, allow_slashes);
        }

        /// Anything accepted satisfies every individual rule — the invariant
        /// a reader relies on. NUL-free, backslash-free, no `..` segment, and
        /// slash-free when slashes are disallowed.
        #[test]
        fn accepted_paths_satisfy_all_rules(s in ".{0,120}", allow_slashes in any::<bool>()) {
            if validate_key_path(&s, allow_slashes).is_ok() {
                prop_assert!(!s.contains('\0'));
                prop_assert!(!s.contains('\\'));
                prop_assert!(!s.split('/').any(|seg| seg == ".."));
                if !allow_slashes {
                    prop_assert!(!s.contains('/'));
                }
            }
        }

        /// `parse` then `full_key` gives the key back, minus the leading
        /// slashes the engine drops (`/b//k` is served as `k`).
        #[test]
        fn parse_round_trips_the_key(key in "[a-z/.\u{e9}]{0,24}") {
            let k = ObjectKey::parse("b", &key);
            prop_assert_eq!(k.full_key(), key.trim_start_matches('/'));
        }

        /// The ingest gate is the read gate plus more, and what it admits is
        /// a key the filesystem and S3 backends store under one name: no
        /// `//`, no `..`, no NUL or backslash, not empty.
        #[test]
        fn ingest_accepted_keys_are_canonical(key in prop_oneof![
            ".{0,40}",
            "[a/.\\\\\u{0}]{0,12}",
        ]) {
            let k = ObjectKey::parse("b", &key);
            if k.validate_ingest(WriteOrigin::Client).is_ok() {
                prop_assert!(k.validate_object().is_ok());
                let full = k.full_key();
                prop_assert!(!full.is_empty());
                prop_assert!(!full.contains("//"), "{full:?}");
                prop_assert!(!full.split('/').any(|s| s == ".."));
                prop_assert!(!full.contains('\0') && !full.contains('\\'));
                prop_assert!(!full.starts_with('/'));
            }
        }

        /// A traversal attempt (`..` as a full segment) is always rejected as a
        /// prefix — the security-relevant property.
        #[test]
        fn dotdot_segment_always_rejected(pre in "[a-z/]{0,20}", post in "[a-z/]{0,20}") {
            let key = format!("{pre}/../{post}");
            prop_assert!(ObjectKey::validate_prefix(&key).is_err());
        }
    }
}

#[cfg(test)]
mod passthrough_reason_tests {
    use super::*;

    fn passthrough() -> FileMetadata {
        FileMetadata::new_passthrough("a".into(), "s".into(), "m".into(), 1, None)
    }

    /// The slugs are the wire values: unique, lowercase kebab-case.
    #[test]
    fn every_slug_is_unique_kebab_case() {
        let slugs: std::collections::HashSet<_> =
            PassthroughReason::ALL.iter().map(|r| r.slug()).collect();
        assert_eq!(slugs.len(), PassthroughReason::ALL.len());
        for slug in slugs {
            assert!(
                !slug.is_empty()
                    && slug.chars().all(|c| c.is_ascii_lowercase() || c == '-')
                    && !slug.starts_with('-')
                    && !slug.ends_with('-'),
                "{slug}"
            );
        }
    }

    #[test]
    fn a_passthrough_object_writes_its_reason_as_a_header() {
        let meta = passthrough().with_passthrough_reason(PassthroughReason::MultipartOverDeltaCap);
        let map = meta.to_bare_metadata_map();
        assert_eq!(
            map.get(meta_keys::PASSTHROUGH_REASON).map(String::as_str),
            Some("multipart-over-delta-cap")
        );
        assert_eq!(
            map.get(meta_keys::NOTE).map(String::as_str),
            Some("passthrough")
        );
    }

    /// Only a passthrough object has a reason: a delta or a reference
    /// asked to carry one keeps none.
    #[test]
    fn only_a_passthrough_object_takes_a_reason() {
        let delta = FileMetadata::new_delta(
            "a".into(),
            "s".into(),
            "m".into(),
            10,
            "reference.bin".into(),
            "r".into(),
            5,
            None,
        )
        .with_passthrough_reason(PassthroughReason::DeltaRatioOverLimit);
        assert_eq!(delta.passthrough_reason, None);
        assert!(!delta
            .to_bare_metadata_map()
            .contains_key(meta_keys::PASSTHROUGH_REASON));
    }

    /// The xattr form (serde) keeps the reason, and an object stored by an
    /// older release (no field) reads back with none.
    #[test]
    fn the_reason_round_trips_and_is_optional_on_read() {
        let meta = passthrough().with_passthrough_reason(PassthroughReason::NotDeltaEligible);
        let json = serde_json::to_string(&meta).unwrap();
        let round: FileMetadata = serde_json::from_str(&json).unwrap();
        assert_eq!(
            round.passthrough_reason.as_deref(),
            Some("not-delta-eligible")
        );

        let bare = serde_json::to_string(&passthrough()).unwrap();
        assert!(!bare.contains("passthrough_reason"), "{bare}");
        let old: FileMetadata = serde_json::from_str(&bare).unwrap();
        assert_eq!(old.passthrough_reason, None);
    }
}
