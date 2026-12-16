// SPDX-License-Identifier: BUSL-1.1

//! DG metadata on S3 objects: headers to and from `FileMetadata`, the
//! metadata self-copy plan, native SSE headers and the size limit.

use super::*;

/// What a metadata self-copy (MetadataDirective REPLACE) must restate so
/// the object keeps everything that is not DG metadata (D17). A copy does
/// not carry the ACL (the object gets the bucket default) nor the Object
/// Lock retention and legal hold (a new version gets the bucket default),
/// so the plan restates both. Tags are copied by default.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct SelfCopyPlan {
    /// The object's own ACL as grant headers; `None` when it is the
    /// default (the owner's FULL_CONTROL only) or could not be read.
    pub acl: Option<AclGrants>,
    pub object_lock_mode: Option<aws_sdk_s3::types::ObjectLockMode>,
    pub object_lock_retain_until: Option<aws_sdk_s3::primitives::DateTime>,
    pub object_lock_legal_hold: Option<aws_sdk_s3::types::ObjectLockLegalHoldStatus>,
    pub metadata: HashMap<String, String>,
    pub cache_control: Option<String>,
    pub content_disposition: Option<String>,
    pub content_encoding: Option<String>,
    pub content_language: Option<String>,
    pub expires: Option<aws_sdk_s3::primitives::DateTime>,
    pub website_redirect_location: Option<String>,
    pub storage_class: Option<aws_sdk_s3::types::StorageClass>,
    pub sse: Option<aws_sdk_s3::types::ServerSideEncryption>,
    pub kms_key_id: Option<String>,
    pub bucket_key_enabled: Option<bool>,
}

/// Pure: a user-metadata value as the client wrote it. A backend answers a
/// non-ASCII value as one RFC 2047 encoded word, and each backend picks its
/// own form (`=?UTF-8?q?…?=` on MinIO, `=?UTF-8?B?…?=` on AWS). The proxy
/// decodes the word, and the S3 front end encodes it again in one form (`B`),
/// so a client gets the same header whatever the backend (F43). A value that
/// is not exactly one UTF-8 encoded word stays as it is.
pub(crate) fn decode_user_value(value: &str) -> String {
    use base64::Engine as _;
    let Some(word) = value
        .strip_prefix("=?")
        .and_then(|rest| rest.strip_suffix("?="))
    else {
        return value.to_string();
    };
    let mut parts = word.splitn(3, '?');
    let (Some(charset), Some(encoding), Some(text), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return value.to_string();
    };
    if !charset.eq_ignore_ascii_case("utf-8") || text.contains('?') {
        return value.to_string();
    }
    let bytes = match encoding {
        "B" | "b" => base64::engine::general_purpose::STANDARD.decode(text).ok(),
        "Q" | "q" => decode_q(text),
        _ => None,
    };
    bytes
        .and_then(|b| String::from_utf8(b).ok())
        .unwrap_or_else(|| value.to_string())
}

/// The `Q` encoding of RFC 2047: `_` is a space, `=XX` is a byte.
fn decode_q(text: &str) -> Option<Vec<u8>> {
    let raw = text.as_bytes();
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        match raw[i] {
            b'_' => out.push(b' '),
            b'=' => {
                let hex = raw.get(i + 1..i + 3)?;
                out.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
                i += 2;
            }
            b => out.push(b),
        }
        i += 1;
    }
    Some(out)
}

/// Metadata keys DG owns: the new metadata restates them, so stale values
/// from the HEAD are dropped (the pre-D17 behaviour for these keys).
pub(super) fn is_dg_owned_meta_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    k.starts_with("dg-") || k.starts_with("user-")
}

/// Pure: does this stored metadata name the reference only in the old
/// toolchain's `dg-ref-key` (no `dg-ref-path`)? Such a delta reads as a delta
/// but is not in the current form.
pub(crate) fn needs_ref_key_conversion(stored: &HashMap<String, String>) -> bool {
    let has = |k: &str| stored.get(k).is_some_and(|v| !v.is_empty());
    has(crate::types::meta_keys::REF_KEY) && !has(crate::types::meta_keys::REF_PATH)
}

/// What the conversion does with one stored delta.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RefKeyVerdict {
    /// Already current: no `dg-ref-key` without `dg-ref-path`.
    Current,
    /// The reference is in the delta's own folder: convert.
    Convert,
    /// The `dg-ref-key` names a reference of another folder (the value).
    OtherFolder(String),
}

/// Pure: the conversion decision for a delta stored under `prefix`. The
/// parsed metadata keeps only the reference's file name, so the folder is
/// read from the stored value. A leading `/` and the bare `reference.bin`
/// form name the delta's own folder.
pub(crate) fn ref_key_verdict(stored: &HashMap<String, String>, prefix: &str) -> RefKeyVerdict {
    if !needs_ref_key_conversion(stored) {
        return RefKeyVerdict::Current;
    }
    let raw = &stored[crate::types::meta_keys::REF_KEY];
    let ref_key = raw.trim_start_matches('/');
    let own = prefix.trim_matches('/');
    match ref_key.rsplit_once('/') {
        None => RefKeyVerdict::Convert,
        Some((folder, _)) if folder.trim_matches('/') == own => RefKeyVerdict::Convert,
        Some(_) => RefKeyVerdict::OtherFolder(raw.clone()),
    }
}

/// Pure: the headers of the conversion's rewrite. The current metadata's
/// names win; every other stored `dg-*` name stays (the model does not know
/// them all), except the `dg-ref-key` that the conversion removes.
pub(crate) fn conversion_headers(
    mut current: HashMap<String, String>,
    stored: &HashMap<String, String>,
) -> HashMap<String, String> {
    for (k, v) in stored {
        let lower = k.to_ascii_lowercase();
        if lower.starts_with("dg-")
            && lower != crate::types::meta_keys::REF_KEY
            && !current.keys().any(|c| c.eq_ignore_ascii_case(&lower))
        {
            current.insert(lower, v.clone());
        }
    }
    current
}

/// An object ACL as the `x-amz-grant-*` headers of a copy request: each
/// value is a comma-separated list of `id="…"`, `uri="…"` or
/// `emailAddress="…"`.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct AclGrants {
    pub full_control: Option<String>,
    pub read: Option<String>,
    pub read_acp: Option<String>,
    pub write_acp: Option<String>,
}

/// Pure: the grant headers that restate an object's ACL. `None` for the
/// default ACL (only the owner, with FULL_CONTROL): the copy gets that
/// anyway, and a bucket with ACLs disabled refuses explicit grants.
pub(crate) fn acl_grants(
    acl: &aws_sdk_s3::operation::get_object_acl::GetObjectAclOutput,
) -> Option<AclGrants> {
    use aws_sdk_s3::types::{Permission, Type};
    let owner = acl.owner().and_then(|o| o.id());
    let is_owner_full_control = |g: &aws_sdk_s3::types::Grant| {
        g.permission() == Some(&Permission::FullControl)
            && g.grantee().is_some_and(|e| {
                *e.r#type() == Type::CanonicalUser && e.id().is_some() && e.id() == owner
            })
    };
    if acl.grants().iter().all(is_owner_full_control) {
        return None;
    }
    let mut out = AclGrants::default();
    for grant in acl.grants() {
        let Some(grantee) = grant.grantee() else {
            continue;
        };
        let value = match grantee.r#type() {
            Type::CanonicalUser => grantee.id().map(|v| format!("id=\"{v}\"")),
            Type::Group => grantee.uri().map(|v| format!("uri=\"{v}\"")),
            Type::AmazonCustomerByEmail => grantee
                .email_address()
                .map(|v| format!("emailAddress=\"{v}\"")),
            _ => None,
        };
        let Some(value) = value else {
            continue;
        };
        // WRITE has no meaning on an object; S3 never returns it there.
        let slot = match grant.permission() {
            Some(Permission::FullControl) => &mut out.full_control,
            Some(Permission::Read) => &mut out.read,
            Some(Permission::ReadAcp) => &mut out.read_acp,
            Some(Permission::WriteAcp) => &mut out.write_acp,
            _ => continue,
        };
        match slot {
            Some(list) => {
                list.push_str(", ");
                list.push_str(&value);
            }
            None => *slot = Some(value),
        }
    }
    Some(out)
}

/// Pure: build the self-copy plan from the pre-copy HEAD, the object's
/// ACL (`None` when it could not be read) and the new DG metadata.
/// `native_sse_configured` = the backend sets its own SSE on the request;
/// otherwise the object's current SSE is kept. `now` decides whether a
/// retention is still running: S3 refuses a retain-until date in the past.
pub(crate) fn self_copy_plan(
    head: &aws_sdk_s3::operation::head_object::HeadObjectOutput,
    acl: Option<&aws_sdk_s3::operation::get_object_acl::GetObjectAclOutput>,
    dg_metadata: HashMap<String, String>,
    native_sse_configured: bool,
    now: std::time::SystemTime,
) -> SelfCopyPlan {
    use aws_sdk_s3::types::{ServerSideEncryption, StorageClass};
    let mut metadata: HashMap<String, String> = head
        .metadata()
        .map(|m| {
            m.iter()
                .filter(|(k, _)| !is_dg_owned_meta_key(k))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        })
        .unwrap_or_default();
    metadata.extend(dg_metadata);
    let (sse, kms_key_id, bucket_key_enabled) = if native_sse_configured {
        (None, None, None)
    } else {
        let sse = head.server_side_encryption().cloned();
        let kms = matches!(
            sse,
            Some(ServerSideEncryption::AwsKms | ServerSideEncryption::AwsKmsDsse)
        );
        (
            sse,
            head.ssekms_key_id().filter(|_| kms).map(String::from),
            head.bucket_key_enabled().filter(|_| kms),
        )
    };
    use aws_sdk_s3::types::ObjectLockLegalHoldStatus;
    let retain_until = head
        .object_lock_retain_until_date()
        .filter(|until| std::time::SystemTime::try_from(**until).is_ok_and(|until| until > now))
        .copied();
    let object_lock_mode = head
        .object_lock_mode()
        .filter(|_| retain_until.is_some())
        .cloned();
    SelfCopyPlan {
        acl: acl.and_then(acl_grants),
        object_lock_retain_until: retain_until.filter(|_| object_lock_mode.is_some()),
        object_lock_mode,
        object_lock_legal_hold: head
            .object_lock_legal_hold_status()
            .filter(|s| **s == ObjectLockLegalHoldStatus::On)
            .cloned(),
        metadata,
        cache_control: head.cache_control().map(String::from),
        content_disposition: head.content_disposition().map(String::from),
        content_encoding: head.content_encoding().map(String::from),
        content_language: head.content_language().map(String::from),
        expires: head.expires_string().and_then(|s| {
            aws_sdk_s3::primitives::DateTime::from_str(
                s,
                aws_sdk_s3::primitives::DateTimeFormat::HttpDate,
            )
            .ok()
        }),
        website_redirect_location: head.website_redirect_location().map(String::from),
        storage_class: head
            .storage_class()
            .filter(|c| **c != StorageClass::Standard)
            .cloned(),
        sse,
        kms_key_id,
        bucket_key_enabled,
    }
}

pub(super) fn resolve_created_at(
    meta_value: Option<String>,
    fallback: DateTime<Utc>,
) -> DateTime<Utc> {
    let Some(raw) = meta_value else {
        return fallback;
    };
    let raw = raw.trim();
    // Try full RFC3339 first — it correctly handles `Z`, lowercase `z`, and any
    // numeric offset (`+02:00`), converting to UTC. Only then fall back to the
    // proxy's historical no-offset naive shape. NEVER string-surgery the offset:
    // the old `trim_end_matches('Z') + "+00:00"` silently dropped offset/`z`
    // values to the fallback (multi-agent review finding).
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .or_else(|_| {
            chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%.fZ").map(|n| n.and_utc())
        })
        .or_else(|_| {
            chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%.f").map(|n| n.and_utc())
        })
        .unwrap_or(fallback)
}

/// The headers of a HEAD or GET object response that carry its metadata.
pub(super) struct ObjectHeaders<'a> {
    pub(super) user: Option<&'a HashMap<String, String>>,
    pub(super) last_modified: Option<&'a aws_sdk_s3::primitives::DateTime>,
    pub(super) e_tag: Option<&'a str>,
    /// The STORED object's size: a HEAD's Content-Length, or the size a
    /// GET caller resolved (`S3Backend::object_size_of`). Never a ranged
    /// GET's Content-Length, and `None` only when no response named it.
    pub(super) content_length: Option<i64>,
    pub(super) content_type: Option<&'a str>,
}

impl S3Backend {
    /// Convert FileMetadata to S3 metadata headers (bare dg-* keys).
    /// The S3 SDK auto-prepends `x-amz-meta-` when using `.metadata()`.
    /// Delegates to `FileMetadata::to_bare_metadata_map()` (single source of truth).
    pub(super) fn metadata_to_headers(&self, metadata: &FileMetadata) -> HashMap<String, String> {
        metadata.to_bare_metadata_map()
    }

    /// Convert S3 metadata headers to FileMetadata
    /// `created_at_fallback` is the object's stable S3 `LastModified`, used when
    /// the DG metadata omits `dg-created-at`. NEVER fall back to `Utc::now()`
    /// here: a synthesised "now" makes replication's NewerWins (which compares
    /// `created_at`) re-copy the object every tick. See the RCA in
    /// docs/plan/rca-replication-recopy-2026-06-30.md.
    pub(super) fn headers_to_metadata(
        headers: &HashMap<String, String>,
        created_at_fallback: DateTime<Utc>,
    ) -> Result<FileMetadata, StorageError> {
        use crate::types::meta_keys as mk;

        let get_value = |keys: &[&str]| -> Option<String> {
            for key in keys {
                if let Some(v) = headers.get(*key) {
                    if !v.is_empty() {
                        return Some(v.clone());
                    }
                }
            }
            None
        };

        let tool = get_value(&[mk::TOOL])
            .ok_or_else(|| StorageError::Other(format!("Missing {}", mk::TOOL)))?;
        let original_name = get_value(&[mk::ORIGINAL_NAME, mk::SOURCE_NAME])
            .ok_or_else(|| StorageError::Other(format!("Missing {}", mk::ORIGINAL_NAME)))?;
        let file_sha256 = get_value(&[mk::FILE_SHA256])
            .ok_or_else(|| StorageError::Other(format!("Missing {}", mk::FILE_SHA256)))?;
        let file_size_str = get_value(&[mk::FILE_SIZE]).unwrap_or_else(|| "0".to_string());
        let file_size: u64 = file_size_str
            .parse()
            .map_err(|_| StorageError::Other(format!("Invalid file size: {}", file_size_str)))?;
        // Missing/malformed `dg-created-at` → the object's stable S3
        // LastModified, NOT `now()` (see the doc-comment above + the RCA).
        let created_at = resolve_created_at(get_value(&[mk::CREATED_AT]), created_at_fallback);

        let note = get_value(&[mk::NOTE]);
        // prod deltas carry dg-ref-key; drop after a conversion job
        let ref_path_opt = get_value(&[mk::REF_PATH, mk::REF_KEY]);
        let is_reference = note.as_deref() == Some("reference");
        let is_delta =
            ref_path_opt.is_some() || note.as_ref().map(|n| n == "delta").unwrap_or(false);

        let storage_info = if is_reference {
            let source_name =
                get_value(&[mk::SOURCE_NAME]).unwrap_or_else(|| original_name.clone());
            StorageInfo::Reference { source_name }
        } else if is_delta {
            let raw_ref_path = ref_path_opt
                .ok_or_else(|| StorageError::Other(format!("Missing {}", mk::REF_PATH)))?;
            // dg-ref-key holds a path ("rel/reference.bin"); keep the file name.
            let ref_path = raw_ref_path
                .rsplit('/')
                .next()
                .unwrap_or(&raw_ref_path)
                .to_string();
            let ref_sha256 = get_value(&[mk::REF_SHA256])
                .ok_or_else(|| StorageError::Other(format!("Missing {}", mk::REF_SHA256)))?;
            let delta_size_str = get_value(&[mk::DELTA_SIZE]).unwrap_or_else(|| "0".to_string());
            let delta_size: u64 = delta_size_str.parse().map_err(|_| {
                StorageError::Other(format!("Invalid delta size: {}", delta_size_str))
            })?;
            let delta_cmd = get_value(&[mk::DELTA_CMD]).unwrap_or_default();
            StorageInfo::Delta {
                ref_path,
                ref_sha256,
                delta_size,
                delta_cmd,
            }
        } else {
            StorageInfo::Passthrough
        };

        let md5 = headers
            .get(mk::MD5)
            .cloned()
            .unwrap_or_else(|| "".to_string());

        let user_metadata: std::collections::HashMap<String, String> = headers
            .iter()
            .filter_map(|(k, v)| {
                k.strip_prefix("user-")
                    .map(|suffix| (suffix.to_string(), decode_user_value(v)))
            })
            .collect();

        let multipart_etag = get_value(&["dg-multipart-etag"]);
        // Only a passthrough object carries a reason; ignore a stray one.
        let passthrough_reason = if matches!(storage_info, StorageInfo::Passthrough) {
            get_value(&[mk::PASSTHROUGH_REASON])
        } else {
            None
        };
        Ok(FileMetadata {
            tool,
            original_name,
            file_sha256,
            file_size,
            md5,
            multipart_etag,
            passthrough_reason,
            created_at,
            // Use the empty-skipping `get_value` (not raw `headers.get`): an
            // object stored with no/blank content-type leaves an empty
            // `content-type` user-metadata value, which must read back as None
            // so the output layer can apply the octet-stream default. A raw
            // `.cloned()` would yield Some("") and emit a blank content-type.
            content_type: get_value(&["content-type"]),
            user_metadata,
            storage_info,
            listing_token: Default::default(),
            stored_last_modified: None,
            backend_version: None,
            opaque_etag: None,
            stored_receipt: Default::default(),
        })
    }

    /// Get object metadata from S3 headers
    pub(super) async fn get_object_metadata(
        &self,
        bucket: &str,
        key: &str,
    ) -> Result<FileMetadata, StorageError> {
        Ok(self.head_object_metadata(bucket, key).await?.0)
    }

    /// One HEAD of `key`: its metadata and its ETag (`None` when the
    /// response carried none). NotFound when absent.
    pub(super) async fn head_object_metadata(
        &self,
        bucket: &str,
        key: &str,
    ) -> Result<(FileMetadata, Option<String>), StorageError> {
        let (meta, response) = self.head_object_response(bucket, key).await?;
        Ok((meta, response.e_tag().map(str::to_string)))
    }

    /// One HEAD of `key`: its metadata and the whole response. NotFound
    /// when absent.
    pub(super) async fn head_object_response(
        &self,
        bucket: &str,
        key: &str,
    ) -> Result<
        (
            FileMetadata,
            aws_sdk_s3::operation::head_object::HeadObjectOutput,
        ),
        StorageError,
    > {
        BACKEND_HEAD_REQUESTS.inc();
        let response = self
            .client
            .head_object()
            .bucket(bucket)
            .key(key)
            .send()
            .await
            .map_err(|e| {
                if let SdkError::ServiceError(service_error) = &e {
                    if matches!(
                        service_error.err(),
                        aws_sdk_s3::operation::head_object::HeadObjectError::NotFound(_)
                    ) {
                        return StorageError::NotFound(key.to_string());
                    }
                }
                self.classify(bucket, &e, S3Op::HeadObject)
            })?;

        let meta = self.metadata_of_response(
            bucket,
            key,
            &ObjectHeaders {
                user: response.metadata(),
                last_modified: response.last_modified(),
                e_tag: response.e_tag(),
                content_length: response.content_length(),
                content_type: response.content_type(),
            },
        )?;
        Ok((meta, response))
    }

    /// The metadata of the object `key` from the headers of a HEAD or GET
    /// response: its DG metadata, or the fallback passthrough metadata of
    /// an object without it. An object that carries an encryption marker
    /// (`dg-sealed`, `dg-encrypted`) but whose DG metadata does not parse is
    /// an error, never the fallback: the fallback drops the user metadata
    /// and so the marker, and the ciphertext would then read as plaintext.
    pub(super) fn metadata_of_response(
        &self,
        bucket: &str,
        key: &str,
        response: &ObjectHeaders<'_>,
    ) -> Result<FileMetadata, StorageError> {
        let stored_size = response.content_length.and_then(|n| u64::try_from(n).ok());
        let headers: HashMap<String, String> = response
            .user
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default();

        // The object's S3 LastModified — a STABLE per-object timestamp. Used as
        // the `created_at` fallback when DG metadata is present but carries no
        // `dg-created-at` (e.g. checksum sidecars uploaded with partial DG
        // metadata). Without this, `headers_to_metadata` would synthesise
        // `Utc::now()` on every read, making replication's NewerWins re-copy the
        // object every tick forever. See docs/plan/rca-replication-recopy-2026-06-30.md.
        // `stored_last_modified` keeps the backend's own time only: `None`
        // when the response names none (the `created_at` fallback may use
        // now, this field never does).
        let stored_last_modified = response.last_modified.and_then(|t| {
            DateTime::parse_from_rfc3339(&t.to_string())
                .ok()
                .map(|dt| dt.with_timezone(&Utc))
        });
        let s3_last_modified = stored_last_modified.unwrap_or_else(Utc::now);

        // A `.delta` / `reference.bin` file is delta-machinery: missing DG
        // metadata on one of those genuinely breaks reconstruction and is worth
        // a loud WARN. Any other object (e.g. a `.sha1`/`.sha512` checksum
        // sidecar, an image, anything copied without `--metadata`) falling back
        // to passthrough is entirely benign — it just has no delta to track.
        // Logging that at WARN per-object floods the log on every
        // `metadata=true` listing (25k+ lines observed on a build-artifact
        // bucket), so it goes to DEBUG. This is the level gate, computed once.
        let is_delta_file = key.ends_with(".delta");
        let is_reference = crate::types::is_reference_key(key);
        let delta_critical = is_delta_file || is_reference;

        // Try parsing DG metadata from headers. If headers are empty or
        // corrupted (missing required fields), fall back to passthrough metadata
        // from the HEAD response itself.
        if !headers.is_empty() {
            match Self::headers_to_metadata(&headers, s3_last_modified) {
                Ok(mut meta) => {
                    meta.stored_last_modified = stored_last_modified;
                    meta.backend_version = response.e_tag.map(str::to_string);
                    // No size, no facts: a wrong stored size would make the
                    // listing facts disagree with the object.
                    if let Some(stored_size) = stored_size {
                        let stored_etag = response.e_tag.unwrap_or_default();
                        self.remember_listed_facts(bucket, key, stored_etag, stored_size, &meta);
                        self.backfill_listing_facts(bucket, key, stored_etag, stored_size, &meta);
                    }
                    return Ok(meta);
                }
                Err(e) if carries_encryption_marker(&headers) => {
                    warn!(
                        "PATHOLOGICAL | {bucket}/{key} carries an encryption marker but its \
                         DG metadata does not parse; refusing to serve it as plaintext: {e}"
                    );
                    return Err(StorageError::Encryption(format!(
                        "{bucket}/{key} carries an encryption marker but its metadata \
                         does not parse: {e}"
                    )));
                }
                Err(e) if delta_critical => {
                    warn!(
                        "PATHOLOGICAL | {} file {}/{} has missing/corrupt DG metadata — \
                         delta reconstruction will not work. Was this file copied without \
                         preserving S3 metadata? Re-copy with: \
                         rclone copy src:bucket dst:bucket --metadata. Error: {}",
                        if is_reference { "Reference" } else { "Delta" },
                        bucket,
                        key,
                        e
                    );
                }
                Err(e) => {
                    debug!(
                        "No DG metadata for {}/{} — serving as passthrough \
                         (likely copied without --metadata). Error: {}",
                        bucket, key, e
                    );
                }
            }
        } else if delta_critical {
            // Object exists on upstream S3 but carries NO metadata at all, and
            // it's a delta/reference file — reconstruction is broken.
            warn!(
                "PATHOLOGICAL | {} file {}/{} has NO DG metadata! \
                 Delta reconstruction will not work. Was this file copied without preserving S3 metadata? \
                 Re-copy with: rclone copy src:bucket dst:bucket --metadata",
                if is_reference { "Reference" } else { "Delta" },
                bucket,
                key
            );
        }
        // Treat as passthrough with best-effort metadata from HEAD response.
        // Every GET caller resolves the size (`object_size_of`); only a HEAD
        // without Content-Length, which S3 always sends, leaves it unknown.
        let file_size = match stored_size {
            Some(size) => size,
            None => {
                warn!("{bucket}/{key}: the response names no size; reporting 0");
                0
            }
        };
        let last_modified = s3_last_modified;
        // Upstream S3 returns the ETag already wrapped in quotes (e.g.
        // `"abc123"`). FileMetadata.md5 must hold the BARE value — the
        // response-emit layer re-adds the quotes when forming the HEAD/GET
        // ETag. Storing it quoted here produced a doubled-quote ETag
        // (`""abc123""`) that strict S3 clients reject. Strip to match the
        // listing path (`object.e_tag.map(|e| e.trim_matches('"'))`).
        let etag = response
            .e_tag
            .unwrap_or_default()
            .trim_matches('"')
            .to_string();
        let content_type = response.content_type.map(|s| s.to_string());
        let mut meta = FileMetadata::fallback(
            key.rsplit('/').next().unwrap_or(key).to_string(),
            file_size,
            etag,
            last_modified,
            content_type,
            StorageInfo::Passthrough,
        );
        meta.stored_last_modified = stored_last_modified;
        meta.backend_version = response.e_tag.map(str::to_string);
        Ok(meta)
    }
}

/// Pure: do the raw S3 user-metadata headers carry an encryption marker
/// (`user-dg-sealed` or `user-dg-encrypted`)? Such an object never falls
/// back to passthrough metadata.
pub(super) fn carries_encryption_marker(headers: &HashMap<String, String>) -> bool {
    use crate::types::meta_keys as mk;
    headers.keys().any(|k| {
        k.strip_prefix("user-").is_some_and(|m| {
            m.eq_ignore_ascii_case(mk::SEALED) || m.eq_ignore_ascii_case(mk::ENCRYPTED)
        })
    })
}

/// A request builder that stores bytes and so carries SSE headers:
/// PutObject, CreateMultipartUpload and CopyObject.
pub(super) trait SseRequest: Sized {
    fn sse(self, v: aws_sdk_s3::types::ServerSideEncryption) -> Self;
    fn kms_key(self, v: String) -> Self;
    fn bucket_key(self, v: bool) -> Self;
}

macro_rules! sse_request {
    ($($builder:ty),* $(,)?) => {$(
        impl SseRequest for $builder {
            fn sse(self, v: aws_sdk_s3::types::ServerSideEncryption) -> Self {
                self.server_side_encryption(v)
            }
            fn kms_key(self, v: String) -> Self {
                self.ssekms_key_id(v)
            }
            fn bucket_key(self, v: bool) -> Self {
                self.bucket_key_enabled(v)
            }
        }
    )*};
}

sse_request!(
    aws_sdk_s3::operation::put_object::builders::PutObjectFluentBuilder,
    aws_sdk_s3::operation::create_multipart_upload::builders::CreateMultipartUploadFluentBuilder,
    aws_sdk_s3::operation::copy_object::builders::CopyObjectFluentBuilder,
);

/// THE SSE headers of one request, from the native mode of its bucket
/// (`NativeEncryptionPolicy::for_bucket`). Every request that stores bytes
/// goes through here.
///
/// Kept as a free function (not a method on `S3Backend`) so the
/// signature doesn't get borrowed-self awkward during retry loops
/// that rebuild the request object on each attempt. Takes the
/// `NativeEncryptionConfig` by reference — the builder absorbs the
/// `String` clone only when SseKms is actually in use.
pub(super) fn apply_native_encryption<R: SseRequest>(
    request: R,
    cfg: &NativeEncryptionConfig,
) -> R {
    use aws_sdk_s3::types::ServerSideEncryption;
    match cfg {
        NativeEncryptionConfig::None => request,
        NativeEncryptionConfig::SseS3 => request.sse(ServerSideEncryption::Aes256),
        NativeEncryptionConfig::SseKms {
            kms_key_id,
            bucket_key_enabled,
        } => request
            .sse(ServerSideEncryption::AwsKms)
            .kms_key(kms_key_id.clone())
            .bucket_key(*bucket_key_enabled),
    }
}

/// S3's limit on the user metadata of one object, in bytes (keys + values).
pub(super) const S3_USER_METADATA_MAX_BYTES: usize = 2048;

/// Pure: whether the SDK can send a write of `key` to an S3 backend. The
/// proxy keeps the key's name in a metadata header, and a control character
/// (a tab, a newline) is no header value; a key of only spaces is no key for
/// the SDK. The SDK would fail to build the request, or the backend would
/// fail its signature, and the client would see a 500 for its own input.
pub(super) fn check_key_sendable(key: &str) -> Result<(), StorageError> {
    if key.trim().is_empty() || key.chars().any(char::is_control) {
        return Err(StorageError::InvalidKey(
            "this storage backend cannot store a key that is only spaces or that holds a \
             control character (tab, newline, ...)"
                .to_string(),
        ));
    }
    Ok(())
}

/// Pure: fit the headers of a write (the proxy's own `dg-*` metadata plus
/// the client's) into S3's 2 KB limit. The advisory `dg-passthrough-reason`
/// is left out when the total is over the limit with it: it only explains
/// why an object is stored whole, so it never makes a write fail (a write,
/// or a copy of an older object, that fitted before it existed still fits).
/// Over the limit without it is `MetadataTooLarge` (400): the client's
/// metadata can pass the adapter's 2 KB gate while the proxy's own fields
/// push the total over, and that is not a server fault. Every S3 write
/// that sends metadata calls this, right before it sends.
pub(super) fn fit_metadata(
    headers: &mut HashMap<String, String>,
    bucket: &str,
    key: &str,
) -> Result<(), StorageError> {
    let size =
        |h: &HashMap<String, String>| -> usize { h.iter().map(|(k, v)| k.len() + v.len()).sum() };
    if size(headers) > S3_USER_METADATA_MAX_BYTES {
        headers.remove(crate::types::meta_keys::PASSTHROUGH_REASON);
    }
    check_key_sendable(key)?;
    // The key's name also travels as a header VALUE (`dg-original-name`),
    // in the form the client sent it, whatever the stored key looks like.
    if headers.values().any(|v| v.chars().any(char::is_control)) {
        return Err(StorageError::InvalidKey(
            "this storage backend cannot store a key or metadata value that holds a control \
             character (tab, newline, ...)"
                .to_string(),
        ));
    }
    let total = size(headers);
    if total > S3_USER_METADATA_MAX_BYTES {
        return Err(StorageError::MetadataTooLarge(format!(
            "the metadata of {bucket}/{key} is {total} bytes with the proxy's own fields \
             (the last part of the key name, {} bytes, is part of it); an S3 backend stores \
             at most {S3_USER_METADATA_MAX_BYTES} bytes. A shorter key name helps",
            key.rsplit('/').next().unwrap_or(key).len()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod user_value_tests {
    use super::decode_user_value;
    use base64::Engine as _;
    use proptest::prelude::*;

    #[test]
    fn both_forms_of_an_encoded_word_decode_to_the_text() {
        assert_eq!(decode_user_value("=?UTF-8?q?=C3=A9?="), "é");
        assert_eq!(decode_user_value("=?UTF-8?B?w6k=?="), "é");
        assert_eq!(decode_user_value("=?utf-8?q?a_b=C3=A9?="), "a bé");
    }

    #[test]
    fn anything_else_stays_as_it_is() {
        for v in [
            "plain",
            "",
            "=?UTF-8?q?=C3=A9",
            "=?ISO-8859-1?q?=E9?=",
            "=?UTF-8?x?abc?=",
            "=?UTF-8?q?=ZZ?=",
            "=?UTF-8?q?=C3?=", // not UTF-8
            "=?UTF-8?B?!!!?=",
            "a =?UTF-8?q?=C3=A9?= b",
            "=?UTF-8?q?a?b?=",
        ] {
            assert_eq!(decode_user_value(v), v, "{v:?}");
        }
    }

    proptest! {
        /// A word of either form decodes to the text, for any Unicode text.
        #[test]
        fn a_word_decodes_to_its_text(text in "\\PC{0,20}") {
            let b = format!(
                "=?UTF-8?B?{}?=",
                base64::engine::general_purpose::STANDARD.encode(text.as_bytes())
            );
            prop_assert_eq!(decode_user_value(&b), text.clone());
            let q: String = text
                .bytes()
                .map(|b| format!("={b:02X}"))
                .collect();
            prop_assert_eq!(decode_user_value(&format!("=?UTF-8?q?{q}?=")), text);
        }
    }
}

#[cfg(test)]
mod dg_names_only_tests {
    use super::*;

    fn bare(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn unprefixed_names_do_not_make_dg_metadata() {
        let old = bare(&[
            ("tool", "deltaglider/5.0"),
            ("original-name", "a.zip"),
            ("file-sha256", "abc"),
            ("file-size", "3"),
        ]);
        assert!(S3Backend::headers_to_metadata(&old, Utc::now()).is_err());
        let current = bare(&[
            ("dg-tool", "deltaglider/5.0"),
            ("dg-original-name", "a.zip"),
            ("dg-file-sha256", "abc"),
            ("dg-file-size", "3"),
        ]);
        assert!(S3Backend::headers_to_metadata(&current, Utc::now()).is_ok());
    }

    #[test]
    fn a_delta_with_only_dg_ref_key_is_a_delta() {
        let h = bare(&[
            ("dg-tool", "t"),
            ("dg-original-name", "a.zip"),
            ("dg-file-sha256", "abc"),
            ("dg-ref-key", "p/reference.bin"),
            ("dg-ref-sha256", "def"),
        ]);
        let m = S3Backend::headers_to_metadata(&h, Utc::now()).unwrap();
        assert!(m.is_delta());
        assert!(matches!(m.storage_info,
            StorageInfo::Delta { ref ref_path, .. } if ref_path == "reference.bin"));
    }

    #[test]
    fn ref_key_conversion_is_needed_only_without_ref_path() {
        let ours = needs_ref_key_conversion;
        assert!(ours(&bare(&[("dg-ref-key", "p/reference.bin")])));
        assert!(!ours(&bare(&[
            ("dg-ref-key", "p/reference.bin"),
            ("dg-ref-path", "reference.bin")
        ])));
        assert!(!ours(&bare(&[("dg-ref-key", "")])));
        assert!(!ours(&bare(&[("dg-ref-path", "reference.bin")])));
        assert!(!ours(&bare(&[])));
    }

    #[test]
    fn the_conversion_converts_only_a_reference_of_the_own_folder() {
        use RefKeyVerdict::*;
        let v = |k: &str, prefix: &str| ref_key_verdict(&bare(&[("dg-ref-key", k)]), prefix);
        assert_eq!(v("p/reference.bin", "p"), Convert);
        assert_eq!(v("/p/reference.bin", "p/"), Convert);
        assert_eq!(v("reference.bin", "p"), Convert);
        assert_eq!(v("a/b/reference.bin", "a/b"), Convert);
        assert_eq!(v("reference.bin", ""), Convert);
        assert_eq!(
            v("x/y/reference.bin", "p"),
            OtherFolder("x/y/reference.bin".into())
        );
        assert_eq!(
            v("p/reference.bin", "p/q"),
            OtherFolder("p/reference.bin".into())
        );
        assert_eq!(
            v("p/reference.bin", ""),
            OtherFolder("p/reference.bin".into())
        );
        let current = bare(&[
            ("dg-ref-key", "x/reference.bin"),
            ("dg-ref-path", "reference.bin"),
        ]);
        assert_eq!(ref_key_verdict(&current, "p"), Current);
    }

    #[test]
    fn the_conversion_keeps_unmodelled_dg_names_and_drops_dg_ref_key() {
        let stored = bare(&[
            ("dg-ref-key", "p/reference.bin"),
            ("dg-future-field", "keep"),
            ("dg-note", "old"),
            ("owner", "bob"),
        ]);
        let current = bare(&[("dg-note", "delta"), ("dg-ref-path", "reference.bin")]);
        let out = conversion_headers(current, &stored);
        assert_eq!(out.get("dg-future-field").map(String::as_str), Some("keep"));
        assert_eq!(out.get("dg-note").map(String::as_str), Some("delta"));
        assert!(!out.contains_key("dg-ref-key"));
        assert!(
            !out.contains_key("owner"),
            "foreign names come from the plan"
        );
    }

    #[test]
    fn only_dg_and_user_names_are_dg_owned() {
        assert!(is_dg_owned_meta_key("dg-note"));
        assert!(is_dg_owned_meta_key("User-x"));
        for k in ["tool", "original-name", "ref-key", "note", "content-type"] {
            assert!(!is_dg_owned_meta_key(k), "{k}");
        }
    }
}
