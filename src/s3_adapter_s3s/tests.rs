// SPDX-License-Identifier: BUSL-1.1

use super::*;
use crate::storage::DynStorageBackend;

/// An error with a body keeps `Content-Type: application/xml` (the response
/// layer reads it to add `<RequestId>`); a 304 gets none.
#[test]
fn error_headers_keep_the_xml_content_type_only_with_a_body() {
    use axum::http::header::{CONTENT_RANGE, CONTENT_TYPE, ETAG};
    let range = invalid_range(100);
    let headers = range.headers().unwrap();
    assert_eq!(headers[CONTENT_RANGE], "bytes */100");
    assert_eq!(headers[CONTENT_TYPE], "application/xml");

    let etag = parse_s3s_etag("\"abc\"").unwrap();
    let nm = not_modified(&etag, &s3s::dto::Timestamp::from(SystemTime::UNIX_EPOCH));
    let headers = nm.headers().unwrap();
    assert!(headers.contains_key(ETAG));
    assert!(!headers.contains_key(CONTENT_TYPE));
}

/// B029: the coordination bucket is refused as a copy source, for every
/// identity (open mode included), before the IAM check.
#[test]
fn the_reserved_bucket_is_no_copy_source() {
    let registry = crate::bucket_policy::BucketPolicyRegistry::new(std::iter::empty(), 0.75)
        .with_reserved_bucket(Some("dgp-sync"));
    let refused = check_copy_source_access_s3s(
        &registry,
        None,
        None,
        "DGP-Sync",
        "k",
        None,
        &Default::default(),
    );
    assert!(refused.is_err(), "a reserved copy source was read");
    assert!(check_copy_source_access_s3s(
        &registry,
        None,
        None,
        "other",
        "k",
        None,
        &Default::default()
    )
    .is_ok());
}

/// X-ray H17: CopyObject source-read auth must honor IP-scoped conditions.
/// The context-free can() ignored aws:SourceIp; can_with_context + the
/// threaded client IP fixes it.
#[test]
fn copy_source_access_honors_source_ip_condition() {
    use crate::iam::permissions::permission_to_iam_policy;
    use crate::iam::types::Permission;
    // Allow * ; Deny read when SourceIp ∈ 10.0.0.0/8.
    let allow = Permission {
        id: 0,
        effect: "Allow".into(),
        actions: vec!["*".into()],
        resources: vec!["*".into()],
        conditions: None,
    };
    let deny_ip = Permission {
        id: 1,
        effect: "Deny".into(),
        actions: vec!["read".into()],
        resources: vec!["*".into()],
        conditions: Some(serde_json::json!({"IpAddress": {"aws:SourceIp": "10.0.0.0/8"}})),
    };
    let user = AuthenticatedUser::from_parts(
        "u".into(),
        "AKIA".into(),
        vec![],
        [allow, deny_ip]
            .iter()
            .map(permission_to_iam_policy)
            .collect(),
    );
    // From a denied IP → AccessDenied (was silently allowed before the fix).
    assert!(
        check_copy_source_access_s3s(
            &crate::bucket_policy::BucketPolicyRegistry::new(std::iter::empty(), 0.75),
            None,
            Some(&user),
            "src",
            "k",
            Some("10.1.2.3".parse().unwrap()),
            &axum::http::HeaderMap::new()
        )
        .is_err(),
        "IP-scoped Deny on the source must be enforced"
    );
    // From an allowed IP → Ok.
    assert!(
        check_copy_source_access_s3s(
            &crate::bucket_policy::BucketPolicyRegistry::new(std::iter::empty(), 0.75),
            None,
            Some(&user),
            "src",
            "k",
            Some("192.168.1.1".parse().unwrap()),
            &axum::http::HeaderMap::new()
        )
        .is_ok(),
        "an IP outside the Deny CIDR must be allowed"
    );
}

#[test]
fn list_metadata_goes_into_its_own_contents_block() {
    let ext = ListMetadataXmlExtensions(std::collections::HashMap::from([
        (
            "a&b".to_string(),
            std::collections::HashMap::from([("k".to_string(), "<v>".to_string())]),
        ),
        ("z".to_string(), std::collections::HashMap::new()),
        (
            "c".to_string(),
            std::collections::HashMap::from([
                ("y".to_string(), "2".to_string()),
                ("x".to_string(), "1".to_string()),
            ]),
        ),
    ]));
    let xml = "<R><Contents><Key>a&amp;b</Key><Size>1</Size></Contents>\
               <Contents><Key>z</Key></Contents><Contents><Key>c</Key></Contents>\
               <CommonPrefixes><Prefix>p/</Prefix></CommonPrefixes></R>";
    assert_eq!(
        ext.insert_into(xml),
        "<R><Contents><Key>a&amp;b</Key><Size>1</Size><UserMetadata><Items><Key>k</Key>\
         <Value>&lt;v&gt;</Value></Items></UserMetadata></Contents><Contents><Key>z</Key>\
         </Contents><Contents><Key>c</Key><UserMetadata><Items><Key>x</Key><Value>1</Value>\
         </Items><Items><Key>y</Key><Value>2</Value></Items></UserMetadata></Contents>\
         <CommonPrefixes><Prefix>p/</Prefix></CommonPrefixes></R>"
    );
}

#[test]
fn v2_tokens_are_opaque_and_a_raw_key_is_refused() {
    for key in ["p/a.txt", "ctl/a\u{1}b.txt", "", "é/<x>&"] {
        let t = encode_v2_token(key);
        assert!(t.bytes().all(|b| b.is_ascii_graphic()), "{t}");
        assert_eq!(decode_v2_token(&t).as_deref(), Some(key));
    }
    assert_eq!(decode_v2_token("p/a.txt"), None);
    assert_eq!(decode_v2_token("dg1.!!"), None);
}

/// An empty continuation token is a first page, as in `list_cursor`.
#[test]
fn an_empty_v2_token_is_a_first_page() {
    assert_eq!(super::list::v2_cursor(Some(""), BINDING).unwrap(), None);
}

/// A token from before 2.0 (the raw key) answers 400 InvalidArgument.
#[test]
fn a_raw_key_v2_token_answers_invalid_argument() {
    for t in ["p/a.txt", "dg1.!!"] {
        let err = super::list::v2_cursor(Some(t), BINDING).unwrap_err();
        assert_eq!(err.code().as_str(), "InvalidArgument", "{t:?}");
    }
}

const BINDING: super::list_token::TokenBinding<'static> = super::list_token::TokenBinding {
    bucket: "b",
    prefix: "",
    delimiter: None,
};

/// Review 2d: a scan position leaves the proxy sealed. It opens only for
/// its own listing; a changed or foreign token is `InvalidArgument`, never
/// a restart from somewhere else. The `dg1.` tokens of the previous release
/// (a visible key in clear) still work.
#[test]
fn v2_tokens_open_sealed_positions_and_refuse_bad_ones() {
    use super::list_token::{seal, seal_with, TokenBinding};
    let sealed = seal("h/10", None, BINDING);
    assert_eq!(
        super::list::v2_cursor(Some(&sealed), BINDING)
            .unwrap()
            .map(|c| c.key),
        Some("h/10".to_string())
    );
    let code = |r: s3s::S3Result<Option<super::list::ListCursor>>| {
        r.unwrap_err().code().as_str().to_string()
    };
    let mut changed = sealed.clone().into_bytes();
    let last = changed.len() - 1;
    changed[last] = if changed[last] == b'A' { b'B' } else { b'A' };
    let changed = String::from_utf8(changed).unwrap();
    assert_eq!(
        code(super::list::v2_cursor(Some(&changed), BINDING)),
        "InvalidArgument"
    );
    let foreign = seal_with(&[7u8; 32], "h/10", BINDING);
    assert_eq!(
        code(super::list::v2_cursor(Some(&foreign), BINDING)),
        "InvalidArgument"
    );
    let other = TokenBinding {
        prefix: "h/",
        ..BINDING
    };
    assert_eq!(
        code(super::list::v2_cursor(Some(&sealed), other)),
        "InvalidArgument"
    );
    assert_eq!(
        code(super::list::v2_cursor(Some("dg2.!!"), BINDING)),
        "InvalidArgument"
    );
    assert_eq!(
        super::list::v2_cursor(Some(&encode_v2_token("v/1")), BINDING)
            .unwrap()
            .map(|c| c.key),
        Some("v/1".to_string())
    );
}

/// A page that cannot finish the proof of a folded name seals the proof's
/// progress with the position. It opens only for its own listing, and a
/// changed token, another key or another listing is
/// `InvalidArgument`, as for a position-only token.
#[test]
fn a_sealed_proof_cursor_round_trips_and_refuses_forgeries() {
    use super::list_token::{seal, seal_with, TokenBinding};
    use crate::iam::listing::ProofResume;
    let code = |r: s3s::S3Result<Option<super::list::ListCursor>>| {
        r.unwrap_err().code().as_str().to_string()
    };
    for inner in [Some("h/0999.pem".to_string()), None] {
        let proof = ProofResume {
            name: "h/".into(),
            inner,
        };
        let t = seal("e.secret", Some(&proof), BINDING);
        assert!(t.starts_with("dg2.") && !t.contains("secret"), "{t}");
        let want = Some(super::list::ListCursor {
            key: "e.secret".into(),
            proof: Some(proof.clone()),
        });
        assert_eq!(super::list::v2_cursor(Some(&t), BINDING).unwrap(), want);
        assert_eq!(
            super::list::v1_marker_cursor(Some(&t), BINDING).unwrap(),
            want
        );
        // Every changed byte, another key, another listing.
        let body = t.strip_prefix("dg2.").unwrap();
        for i in 0..body.len() {
            let mut bytes = body.as_bytes().to_vec();
            bytes[i] = if bytes[i] == b'A' { b'B' } else { b'A' };
            let changed = format!("dg2.{}", String::from_utf8(bytes).unwrap());
            assert_eq!(
                code(super::list::v2_cursor(Some(&changed), BINDING)),
                "InvalidArgument",
                "byte {i}"
            );
        }
        let other = TokenBinding {
            prefix: "h/",
            ..BINDING
        };
        assert_eq!(
            code(super::list::v2_cursor(Some(&t), other)),
            "InvalidArgument"
        );
    }
    // One of another key does not open.
    let foreign = seal_with(&[7u8; 32], "h/10", BINDING);
    assert_eq!(
        code(super::list::v2_cursor(Some(&foreign), BINDING)),
        "InvalidArgument"
    );
}

/// The token parser of the released 2.1.0 format, copied from its
/// `list_token.rs` (`aad`, `envelope`, `open_with`) and `list.rs`
/// (`v2_cursor`, `v1_marker_cursor`). Only `dg2.` goes to `open`; any other
/// V2 token is a raw key, and any other V1 marker too.
mod released_2_1_0 {
    use aes_gcm::aead::{Aead, Payload};
    use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
    use base64::Engine as _;

    pub type Key = [u8; 32];

    fn aad(bucket: &str, prefix: &str, delimiter: Option<&str>) -> Vec<u8> {
        let mut out = b"dgp-list-token-v1".to_vec();
        let delimiter = delimiter.filter(|d| !d.is_empty());
        for field in [Some(bucket), Some(prefix), delimiter] {
            match field {
                Some(f) => {
                    out.push(1);
                    out.extend_from_slice(&(f.len() as u64).to_be_bytes());
                    out.extend_from_slice(f.as_bytes());
                }
                None => out.push(0),
            }
        }
        out
    }

    fn envelope(token: &str) -> Option<Vec<u8>> {
        let blob = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(token.strip_prefix("dg2.")?)
            .ok()?;
        (blob.len() >= 12 + 16).then_some(blob)
    }

    fn open(key: &Key, token: &str, b: &super::Binding) -> Result<String, &'static str> {
        let blob = envelope(token).ok_or("InvalidArgument")?;
        let (nonce, sealed) = blob.split_at(12);
        let aad = aad(b.bucket, b.prefix, b.delimiter);
        Aes256Gcm::new(key.into())
            .decrypt(
                &Nonce::try_from(nonce).expect("a 12-byte nonce"),
                Payload {
                    msg: sealed,
                    aad: &aad,
                },
            )
            .ok()
            .and_then(|plain| String::from_utf8(plain).ok())
            .ok_or("InvalidArgument")
    }

    /// The start key the release takes from a V2 continuation token.
    pub fn v2_cursor(key: &Key, token: &str, b: &super::Binding) -> Result<String, &'static str> {
        if token.starts_with("dg2.") {
            return open(key, token, b);
        }
        Ok(super::list::decode_v2_token(token).unwrap_or_else(|| token.to_string()))
    }

    /// The start key the release takes from a V1 `marker`.
    pub fn v1_marker_cursor(
        key: &Key,
        marker: &str,
        b: &super::Binding,
    ) -> Result<String, &'static str> {
        if envelope(marker).is_some() {
            return open(key, marker, b);
        }
        Ok(marker.to_string())
    }
}

type Binding = super::list_token::TokenBinding<'static>;

/// A page from this release must never be misread by an older one (rolling
/// upgrade, downgrade, mixed versions behind a balancer): the older release
/// must refuse a token with a proof (`InvalidArgument`) and not take it as a
/// raw start key. A token without a proof still opens there.
#[test]
fn an_older_release_refuses_a_proof_token_and_opens_a_position_token() {
    use super::list_token::{derive_list_token_key, seal_cursor_with, SealedCursor};
    use crate::iam::listing::ProofResume;
    let key = derive_list_token_key(&"k".repeat(64));
    for inner in [Some("h/0999.pem".to_string()), None] {
        let proof = SealedCursor {
            position: "e.secret".into(),
            proof: Some(ProofResume {
                name: "h/".into(),
                inner,
            }),
        };
        let t = seal_cursor_with(&key, &proof, BINDING);
        assert_eq!(
            released_2_1_0::v2_cursor(&key, &t, &BINDING),
            Err("InvalidArgument"),
            "V2: {t}"
        );
        assert_eq!(
            released_2_1_0::v1_marker_cursor(&key, &t, &BINDING),
            Err("InvalidArgument"),
            "V1: {t}"
        );
    }
    let plain = SealedCursor {
        position: "h/10".into(),
        proof: None,
    };
    let t = seal_cursor_with(&key, &plain, BINDING);
    assert_eq!(
        released_2_1_0::v2_cursor(&key, &t, &BINDING),
        Ok("h/10".to_string())
    );
    assert_eq!(
        released_2_1_0::v1_marker_cursor(&key, &t, &BINDING),
        Ok("h/10".to_string())
    );
}

/// A V1 `marker` is a key; only one with the shape of a sealed token (a
/// NextMarker where the scan budget ran out) must open.
#[test]
fn v1_markers_open_sealed_positions_and_keep_plain_keys() {
    use super::list::v1_marker_cursor;
    use super::list_token::{seal, seal_with};
    assert_eq!(v1_marker_cursor(None, BINDING).unwrap(), None);
    for key in ["v/1", "dg2.", "dg2.!!", "dg1.abc"] {
        assert_eq!(
            v1_marker_cursor(Some(key), BINDING)
                .unwrap()
                .map(|c| c.key)
                .as_deref(),
            Some(key)
        );
    }
    let sealed = seal("h/10", None, BINDING);
    assert_eq!(
        v1_marker_cursor(Some(&sealed), BINDING)
            .unwrap()
            .map(|c| c.key)
            .as_deref(),
        Some("h/10")
    );
    let foreign = seal_with(&[7u8; 32], "h/10", BINDING);
    assert_eq!(
        v1_marker_cursor(Some(&foreign), BINDING)
            .unwrap_err()
            .code()
            .as_str(),
        "InvalidArgument"
    );
}

/// The token of a page: its last entry in clear (`dg1.` for V2, the raw
/// key for V1), or the sealed scan position when the budget ran out.
#[test]
fn a_hidden_cursor_leaves_only_sealed() {
    let listed = |token: &str, hidden: bool| crate::iam::listing::CallerPage {
        page: crate::deltaglider::ListObjectsPage {
            objects: Vec::new(),
            common_prefixes: Vec::new(),
            is_truncated: true,
            next_continuation_token: Some(token.to_string()),
            facts_missing_keys: Vec::new(),
        },
        hidden_cursor: hidden,
        proof: None,
    };
    let v2 = super::list::client_token(&listed("v/1", false), BINDING, encode_v2_token);
    assert_eq!(v2, Some(encode_v2_token("v/1")));
    let v1 = super::list::client_token(&listed("v/1", false), BINDING, |k| k.to_string());
    assert_eq!(v1.as_deref(), Some("v/1"));
    for visible in [encode_v2_token, |k: &str| k.to_string()] {
        let t = super::list::client_token(&listed("h/10", true), BINDING, visible).unwrap();
        assert!(t.starts_with("dg2.") && !t.contains("h/10"), "{t}");
        assert_eq!(
            super::list::v2_cursor(Some(&t), BINDING)
                .unwrap()
                .map(|c| c.key)
                .as_deref(),
            Some("h/10")
        );
    }
}

#[test]
fn list_cursor_token_wins_over_start_after() {
    assert_eq!(list_cursor(None, None), None);
    assert_eq!(list_cursor(None, Some("b")), Some("b"));
    assert_eq!(list_cursor(Some("c"), Some("b")), Some("c"));
    assert_eq!(list_cursor(Some(""), Some("b")), Some("b"));
    assert_eq!(list_cursor(None, Some("")), None);
}

#[test]
fn url_encoding_matches_s3() {
    assert_eq!(s3_url_encode("a/b-c_d.e~f"), "a/b-c_d.e~f");
    assert_eq!(s3_url_encode("a+b c%41"), "a%2Bb%20c%2541");
    assert_eq!(s3_url_encode("é"), "%C3%A9");
    assert_eq!(s3_url_encode("x&y<z>"), "x%26y%3Cz%3E");
}

#[test]
fn sandbox_applies_to_active_content_types() {
    for active in [
        "text/html",
        "TEXT/HTML; charset=utf-8",
        "image/svg+xml",
        "application/xhtml+xml",
        "text/xml",
        "application/octet-stream",
        "text/plain",
        "",
    ] {
        assert!(content_type_needs_sandbox(active), "{active:?}");
    }
    for inert in [
        "image/png",
        "image/png; q=1",
        "video/mp4",
        "audio/mpeg",
        "application/pdf",
    ] {
        assert!(!content_type_needs_sandbox(inert), "{inert:?}");
    }
}

#[test]
fn anonymous_response_overrides_are_refused() {
    let input = s3s::dto::GetObjectInput {
        bucket: "b".into(),
        key: "k".into(),
        response_content_type: Some("text/html".into()),
        ..Default::default()
    };
    assert!(check_response_overrides_allowed(&input, true).is_err());
    assert!(check_response_overrides_allowed(&input, false).is_ok());
    let plain = s3s::dto::GetObjectInput {
        bucket: "b".into(),
        key: "k".into(),
        ..Default::default()
    };
    assert!(check_response_overrides_allowed(&plain, true).is_ok());
}

fn assert_s3_service<T: s3s::S3>() {}

#[test]
fn adapter_type_implements_s3_trait() {
    assert_s3_service::<DeltaGliderS3Service>();
}

#[test]
fn anonymous_metadata_drops_the_tool_stamp() {
    use crate::types::meta_keys as mk;
    let stamped = std::collections::HashMap::from([
        (mk::TOOL.to_string(), "deltaglider_proxy/9.9.9".to_string()),
        (
            mk::H_TOOL.to_string(),
            "deltaglider_proxy/9.9.9".to_string(),
        ),
        (mk::FILE_SIZE.to_string(), "1".to_string()),
    ]);

    let mut for_anon = stamped.clone();
    strip_fingerprint_metadata(&mut for_anon, Reader::Anonymous);
    assert!(!for_anon.contains_key(mk::TOOL) && !for_anon.contains_key(mk::H_TOOL));
    assert_eq!(for_anon.get(mk::FILE_SIZE).map(String::as_str), Some("1"));

    let mut for_user = stamped;
    strip_fingerprint_metadata(&mut for_user, Reader::Authenticated);
    assert_eq!(
        for_user.get(mk::TOOL).map(String::as_str),
        Some("deltaglider_proxy/9.9.9")
    );
}

#[test]
fn reader_identity_from_request_extensions() {
    let anon = AuthenticatedUser::from_parts(
        crate::iam::types::ANONYMOUS_USER_NAME.into(),
        String::new(),
        vec![],
        vec![],
    );
    let alice = AuthenticatedUser::from_parts("alice".into(), String::new(), vec![], vec![]);

    let mut ext = axum::http::Extensions::new();
    assert_eq!(
        Reader::of(&ext),
        Reader::Authenticated,
        "open-access mode has no principal and keeps provenance"
    );
    crate::iam::insert_request_principal(&mut ext, std::sync::Arc::new(anon));
    assert_eq!(Reader::of(&ext), Reader::Anonymous);

    let mut ext = axum::http::Extensions::new();
    crate::iam::insert_request_principal(&mut ext, std::sync::Arc::new(alice));
    assert_eq!(Reader::of(&ext), Reader::Authenticated);
    ext.insert(crate::api::auth::PresignedRequest);
    assert_eq!(
        Reader::of(&ext),
        Reader::Anonymous,
        "a presigned link holder is anonymous even though the signer is not"
    );
}

#[test]
fn head_output_preserves_visible_metadata() {
    let mut meta = FileMetadata::new_passthrough(
        "file.bin".to_string(),
        "sha".to_string(),
        "0123456789abcdef0123456789abcdef".to_string(),
        42,
        Some("application/octet-stream".to_string()),
    );
    meta.user_metadata
        .insert("owner".to_string(), "alice".to_string());
    meta.multipart_etag = Some("\"abc-2\"".to_string());

    let out = head_object_output_from_metadata(&meta, Reader::Authenticated).expect("head output");
    assert_eq!(out.content_length, Some(42));
    assert_eq!(
        out.content_type.as_deref(),
        Some("application/octet-stream")
    );
    assert_eq!(out.e_tag.as_ref().map(s3s::dto::ETag::value), Some("abc-2"));
    let metadata = out.metadata.expect("metadata map");
    assert_eq!(metadata.get("owner").map(String::as_str), Some("alice"));
    assert_eq!(
        metadata.get("dg-multipart-etag").map(String::as_str),
        Some("\"abc-2\"")
    );
}

#[test]
fn head_output_blank_content_type_falls_back_to_octet_stream() {
    // A backend returning `content-type:` present-but-empty arrives as
    // Some(""); it must not be emitted verbatim (empty type + nosniff makes
    // browsers render raw bytes). Blank and whitespace-only both fall back.
    for blank in ["", "   "] {
        let meta = FileMetadata::new_passthrough(
            "file.zip".to_string(),
            "sha".to_string(),
            "0123456789abcdef0123456789abcdef".to_string(),
            7,
            Some(blank.to_string()),
        );
        let out =
            head_object_output_from_metadata(&meta, Reader::Authenticated).expect("head output");
        assert_eq!(
            out.content_type.as_deref(),
            Some("application/octet-stream")
        );
    }
}

#[test]
fn get_output_reuses_head_metadata_and_sets_body() {
    let meta = FileMetadata::new_passthrough(
        "file.bin".to_string(),
        "sha".to_string(),
        "0123456789abcdef0123456789abcdef".to_string(),
        3,
        Some("application/octet-stream".to_string()),
    );

    let out = get_object_output_from_metadata(
        &meta,
        s3s::dto::StreamingBlob::from(s3s::Body::from(bytes::Bytes::from_static(b"abc"))),
        Reader::Authenticated,
    )
    .unwrap();
    assert!(out.body.is_some());
    assert_eq!(out.content_length, Some(3));
    assert_eq!(
        out.e_tag.as_ref().map(s3s::dto::ETag::value),
        Some("0123456789abcdef0123456789abcdef")
    );
}

#[test]
fn list_output_maps_objects_and_common_prefixes() {
    let meta = FileMetadata::new_passthrough(
        "a.txt".to_string(),
        "sha".to_string(),
        "0123456789abcdef0123456789abcdef".to_string(),
        10,
        None,
    );
    let input = s3s::dto::ListObjectsV2Input {
        bucket: "bucket".to_string(),
        prefix: Some("p/".to_string()),
        delimiter: Some("/".to_string()),
        max_keys: Some(100),
        ..Default::default()
    };
    let page = crate::deltaglider::ListObjectsPage {
        objects: vec![("p/a.txt".to_string(), meta)],
        common_prefixes: vec!["p/sub/".to_string()],
        is_truncated: true,
        next_continuation_token: Some("p/a.txt".to_string()),
        facts_missing_keys: Vec::new(),
    };

    let out = list_objects_v2_output_from_page(&input, 100, page, Some(encode_v2_token("p/a.txt")))
        .unwrap();
    assert_eq!(out.name.as_deref(), Some("bucket"));
    assert_eq!(out.key_count, Some(2));
    assert_eq!(out.is_truncated, Some(true));
    assert_eq!(
        out.next_continuation_token.as_deref(),
        Some(encode_v2_token("p/a.txt").as_str())
    );
    assert_eq!(out.contents.as_ref().map(Vec::len), Some(1));
    assert_eq!(out.common_prefixes.as_ref().map(Vec::len), Some(1));
}

#[test]
fn list_buckets_output_filters_sorts_and_paginates() {
    let ts = chrono::Utc::now();
    let out = list_buckets_output_from_rows(
        vec![
            ("beta".to_string(), ts),
            ("alpha".to_string(), ts),
            ("archive".to_string(), ts),
        ],
        Some("a"),
        Some(1),
        None,
    );
    let buckets = out.buckets.expect("buckets");
    assert_eq!(buckets.len(), 1);
    assert_eq!(buckets[0].name.as_deref(), Some("alpha"));
    assert_eq!(out.continuation_token.as_deref(), Some("alpha"));
    assert_eq!(out.prefix.as_deref(), Some("a"));
}

/// X-ray H25: the continuation token from a prior page must be honored, or
/// pagination re-serves page 1 forever and later buckets are unreachable.
#[test]
fn list_buckets_output_resumes_past_continuation_token() {
    let ts = chrono::Utc::now();
    let rows = || {
        vec![
            ("a".to_string(), ts),
            ("b".to_string(), ts),
            ("c".to_string(), ts),
        ]
    };
    // Page 1: cap 1, no token → "a", truncated, token="a".
    let p1 = list_buckets_output_from_rows(rows(), None, Some(1), None);
    assert_eq!(p1.buckets.as_ref().unwrap()[0].name.as_deref(), Some("a"));
    assert_eq!(p1.continuation_token.as_deref(), Some("a"));
    // Page 2: same rows, token="a" → must SKIP "a" and return "b".
    let p2 = list_buckets_output_from_rows(rows(), None, Some(1), Some("a"));
    assert_eq!(
        p2.buckets.as_ref().unwrap()[0].name.as_deref(),
        Some("b"),
        "page 2 must resume past the token, not re-serve page 1"
    );
    assert_eq!(p2.continuation_token.as_deref(), Some("b"));
    // Page 3: token="b" → "c", not truncated, no token.
    let p3 = list_buckets_output_from_rows(rows(), None, Some(1), Some("b"));
    assert_eq!(p3.buckets.as_ref().unwrap()[0].name.as_deref(), Some("c"));
    assert_eq!(p3.continuation_token, None);
}

#[test]
fn delete_objects_count_limit_matches_s3_cap() {
    assert!(validate_delete_objects_count(1000).is_ok());
    assert_eq!(
        validate_delete_objects_count(1001).unwrap_err().code(),
        &s3s::S3ErrorCode::InvalidArgument
    );
}

#[test]
fn engine_error_maps_to_s3s_code() {
    use crate::api::S3Error;
    // The mappings the wire tests used to prove end-to-end (missing
    // key/bucket → the right S3 error code the client sees).
    assert_eq!(
        s3s::S3Error::from(S3Error::NoSuchKey("k".into())).code(),
        &s3s::S3ErrorCode::NoSuchKey
    );
    assert_eq!(
        s3s::S3Error::from(crate::deltaglider::EngineError::NotFound("k".into())).code(),
        &s3s::S3ErrorCode::NoSuchKey
    );
    // A backend that did not answer is a 503 the client retries, and the
    // message names it.
    let e = s3s::S3Error::from(crate::storage::StorageError::Unavailable(
        "backend 'hetzner-fsn1': head_object timed out".into(),
    ));
    assert_eq!(e.code(), &s3s::S3ErrorCode::ServiceUnavailable);
    assert!(e.message().unwrap_or("").contains("hetzner-fsn1"));
    // A 500 carries only its code, never the cause.
    let e = s3s::S3Error::from(S3Error::InternalError("/secret/path".into()));
    assert_eq!(e.code(), &s3s::S3ErrorCode::InternalError);
    assert_eq!(e.message(), Some("InternalError"));
}

/// Every client object body is checked against its `x-amz-checksum-*`:
/// an s3s verb reads `input.body` only as the body argument of
/// `ingest_client_body` (PutObject) or `ingest_part_body` (UploadPart),
/// the request path de-frames aws-chunked bodies only with
/// the trailer-keeping decoder, and the form POST runs the same check
/// (`checksum::ingest_checked`, shared with them).
#[test]
fn every_client_body_passes_the_checksum_check() {
    crate::source_scan::subject::require_defined(
        "every_client_body_passes_the_checksum_check",
        &[
            "ingest_client_body",
            "ingest_part_body",
            "decode_aws_chunked",
            "ingest_checked",
        ],
    );
    use crate::source_scan::{files, prod_lines, read, rel};
    let test_files = crate::source_scan::out_of_line_test_modules(&files("src", "rs"));
    let mut offenders = Vec::new();
    let mut ingested = 0;
    for path in files("src", "rs") {
        let file = rel(&path);
        if test_files.contains(&path) {
            continue;
        }
        let text = read(&file);
        let lines = prod_lines(&text);
        for (i, (n, line)) in lines.iter().enumerate() {
            // rustfmt puts a long call's arguments on lines of their own:
            // the call is on one of the lines just above the argument.
            let in_ingest_call = lines[i.saturating_sub(6)..=i]
                .iter()
                .any(|(_, l)| l.contains("ingest_client_body(") || l.contains("ingest_part_body("));
            let read_here = file.starts_with("src/s3_adapter_s3s/") && line.contains("input.body");
            if read_here && in_ingest_call {
                ingested += 1;
            }
            let body_read = read_here && !in_ingest_call;
            // The trailer-dropping decoder: its own module, the fuzz entry
            // and the fake S3 backend only.
            let trailer_drop = line.contains("decode_aws_chunked(")
                && !matches!(
                    file.as_str(),
                    "src/api/aws_chunked.rs" | "src/fuzz_entry.rs" | "src/storage/fake_s3.rs"
                );
            if body_read || trailer_drop {
                offenders.push(format!("{file}:{n}: {}", line.trim()));
            }
        }
    }
    assert!(offenders.is_empty(), "unchecked body: {offenders:#?}");
    assert!(
        ingested >= 2,
        "the scan found PutObject's and UploadPart's ingest"
    );
    let form = crate::source_scan::prod_text(&read("src/api/handlers/form_post.rs"));
    assert!(form.contains("checksum::ingest_checked("));
    let put = crate::source_scan::prod_text(&read("src/api/body_ingest.rs"));
    assert!(put.contains("checksum::ingest_checked("));
}

/// A client write reads its whole body (and checks it) BEFORE it takes the
/// object's write lock: the lock is held for the store, never for the
/// upload, so a slow client does not block every other writer of the key.
/// PutObject, CopyObject through the store and the form POST each call
/// their ingest before `store_client_write` (which takes the lock), and
/// take no lock of their own.
#[test]
fn client_writes_take_the_object_lock_after_the_body() {
    crate::source_scan::subject::require_defined(
        "client_writes_take_the_object_lock_after_the_body",
        &[
            "DeltaGliderS3Service::put_object",
            "ingest_client_body",
            "copy::copy_through_store",
            "read_copy_source",
            "handle_form_post_upload",
            "ingest_form_file",
            "store_client_write",
            "lock_and_check",
            "lock_object_write",
        ],
    );
    for (file, func, ingest) in [
        (
            "src/s3_adapter_s3s/object.rs",
            "put_object",
            "ingest_client_body(",
        ),
        (
            "src/s3_adapter_s3s/copy.rs",
            "copy_through_store",
            "read_copy_source(",
        ),
        (
            "src/api/handlers/form_post.rs",
            "handle_form_post_upload",
            "ingest_form_file(",
        ),
    ] {
        let body = crate::source_scan::prod_fn_text(file, func);
        let ingest_at = body
            .find(ingest)
            .unwrap_or_else(|| panic!("{file} {func}: no {ingest}"));
        let store_at = body
            .find("store_client_write(")
            .unwrap_or_else(|| panic!("{file} {func}: no store_client_write"));
        assert!(
            ingest_at < store_at,
            "{file} {func}: the store before the body"
        );
        for lock in ["lock_and_check(", "lock_object_write("] {
            assert!(!body.contains(lock), "{file} {func} takes {lock} itself");
        }
    }
}

/// An object stored at 12:00:05.700, and an HTTP date `delta` whole
/// seconds from its `Last-Modified` (12:00:05).
fn meta_at_subsecond() -> FileMetadata {
    let mut meta = FileMetadata::new_passthrough(
        "k".to_string(),
        "sha".to_string(),
        "0123456789abcdef0123456789abcdef".to_string(),
        3,
        None,
    );
    meta.created_at = chrono::DateTime::from_timestamp(1_700_000_005, 700_000_000).unwrap();
    meta
}

fn http_date(delta: i64) -> s3s::dto::Timestamp {
    SystemTime::from(chrono::DateTime::from_timestamp(1_700_000_005 + delta, 0).unwrap()).into()
}

#[test]
fn date_conditionals_compare_at_http_date_precision() {
    let meta = meta_at_subsecond();
    let code = |r: s3s::S3Result<()>| r.err().map(|e| e.code().as_str().to_string());
    // (delta, If-Modified-Since result, If-Unmodified-Since result)
    let read_cases: &[(i64, Option<&str>, Option<&str>)] = &[
        (-1, None, Some("PreconditionFailed")),
        (0, Some("NotModified"), None),
        (1, Some("NotModified"), None),
    ];
    for &(delta, ims, ius) in read_cases {
        let d = http_date(delta);
        let got = code(evaluate_read_conditionals_s3s(
            &meta,
            None,
            None,
            Some(&d),
            None,
        ));
        assert_eq!(got.as_deref(), ims, "read If-Modified-Since, delta {delta}");
        let got = code(evaluate_read_conditionals_s3s(
            &meta,
            None,
            None,
            None,
            Some(&d),
        ));
        assert_eq!(
            got.as_deref(),
            ius,
            "read If-Unmodified-Since, delta {delta}"
        );
    }
    let copy_cases: &[(i64, Option<&str>, Option<&str>)] = &[
        (-1, None, Some("PreconditionFailed")),
        (0, Some("PreconditionFailed"), None),
        (1, Some("PreconditionFailed"), None),
    ];
    for &(delta, ims, ius) in copy_cases {
        let d = http_date(delta);
        let got = code(evaluate_copy_source_conditionals_s3s(
            &meta,
            None,
            None,
            Some(&d),
            None,
        ));
        assert_eq!(got.as_deref(), ims, "copy if-modified-since, delta {delta}");
        let got = code(evaluate_copy_source_conditionals_s3s(
            &meta,
            None,
            None,
            None,
            Some(&d),
        ));
        assert_eq!(
            got.as_deref(),
            ius,
            "copy if-unmodified-since, delta {delta}"
        );
    }
}

/// `If-Match` / `If-None-Match` with a list of entity tags: any member
/// decides, on a read and on a copy source (RFC 9110 13.1.1 and 13.1.2).
#[test]
fn entity_tag_lists_are_judged_as_lists() {
    let meta = meta_at_subsecond();
    let etag = meta.etag();
    let cond = |v: &str| s3s::dto::ETagCondition::parse_http_header(v.as_bytes()).unwrap();
    let code = |r: s3s::S3Result<()>| r.err().map(|e| e.code().as_str().to_string());
    let hit = cond(&format!("\"zzz\", {etag}"));
    let miss = cond("\"zzz\", \"yyy\"");
    // (If-Match, If-None-Match, read answer, copy answer)
    type Case<'a> = (
        Option<&'a s3s::dto::ETagCondition>,
        Option<&'a s3s::dto::ETagCondition>,
        Option<&'a str>,
        Option<&'a str>,
    );
    let cases: &[Case] = &[
        (Some(&hit), None, None, None),
        (
            Some(&miss),
            None,
            Some("PreconditionFailed"),
            Some("PreconditionFailed"),
        ),
        (
            None,
            Some(&hit),
            Some("NotModified"),
            Some("PreconditionFailed"),
        ),
        (None, Some(&miss), None, None),
    ];
    for (i, &(im, inm, read, copy)) in cases.iter().enumerate() {
        let got = code(evaluate_read_conditionals_s3s(&meta, im, inm, None, None));
        assert_eq!(got.as_deref(), read, "read case {i}");
        let got = code(evaluate_copy_source_conditionals_s3s(
            &meta, im, inm, None, None,
        ));
        assert_eq!(got.as_deref(), copy, "copy case {i}");
    }
}

#[test]
fn served_range_truth_table() {
    let object = |size: u64| {
        let mut meta = meta_at_subsecond();
        meta.file_size = size;
        meta
    };
    let range = |h: &str| s3s::dto::Range::parse(h).unwrap();
    let hv = |v: &str| axum::http::HeaderValue::from_str(v).unwrap();
    let four = object(4);
    let etag = four.etag();
    let lm = "Tue, 14 Nov 2023 22:13:25 GMT"; // 1_700_000_005, whole seconds
    assert_eq!(http_last_modified(&four), http_date(0));
    type Case<'a> = (
        u64,
        Option<&'a str>,
        Option<String>,
        Result<Option<(u64, u64)>, &'a str>,
    );
    let cases: &[Case] = &[
        (4, None, None, Ok(None)),
        (4, Some("bytes=1-"), None, Ok(Some((1, 4)))),
        (4, Some("bytes=-2"), None, Ok(Some((2, 4)))),
        (4, Some("bytes=9-"), None, Err("InvalidRange")),
        // Empty object: no byte can be served.
        (0, Some("bytes=-5"), None, Err("InvalidRange")),
        (0, Some("bytes=0-"), None, Err("InvalidRange")),
        // If-Range that names this version keeps the range.
        (4, Some("bytes=1-"), Some(etag.clone()), Ok(Some((1, 4)))),
        (4, Some("bytes=1-"), Some(lm.to_string()), Ok(Some((1, 4)))),
        // Any other validator serves the whole object.
        (4, Some("bytes=1-"), Some("\"deadbeef\"".into()), Ok(None)),
        (4, Some("bytes=1-"), Some(format!("W/{etag}")), Ok(None)),
        (
            4,
            Some("bytes=1-"),
            Some("Tue, 14 Nov 2023 22:13:24 GMT".into()),
            Ok(None),
        ),
        (
            4,
            Some("bytes=1-"),
            Some("Tue, 14 Nov 2023 22:13:26 GMT".into()),
            Ok(None),
        ),
        (4, Some("bytes=1-"), Some("garbage".into()), Ok(None)),
        // If-Range without Range is ignored.
        (4, None, Some("\"deadbeef\"".into()), Ok(None)),
        // A stale validator on an empty object: full (empty) body, no 416.
        (0, Some("bytes=-5"), Some("\"deadbeef\"".into()), Ok(None)),
    ];
    for (size, r, ir, want) in cases {
        let meta = object(*size);
        let r = r.map(range);
        let ir = ir.as_deref().map(hv);
        let got = served_range(r.as_ref(), ir.as_ref(), &meta)
            .map(|o| o.map(|x| (x.start, x.end)))
            .map_err(|e| e.code().as_str().to_string());
        let want = want.map_err(str::to_string);
        assert_eq!(got, want, "size {size}, range {r:?}, if-range {ir:?}");
    }
}

#[test]
fn not_modified_carries_the_validators() {
    let meta = meta_at_subsecond();
    let d = http_date(0);
    let err = evaluate_read_conditionals_s3s(&meta, None, None, Some(&d), None).unwrap_err();
    assert_eq!(err.code().as_str(), "NotModified");
    let headers = err.headers().expect("304 headers");
    assert_eq!(headers.get("etag").unwrap(), meta.etag().as_str());
    assert_eq!(
        headers.get("last-modified").unwrap(),
        "Tue, 14 Nov 2023 22:13:25 GMT"
    );
    assert!(headers.get("content-type").is_none());
}

/// `metadata=true` (D1): an entry lists only its storage facts, with the
/// names and values HeadObject shows; its user metadata and content type
/// are not listed, and an anonymous reader gets nothing.
#[test]
fn list_metadata_is_the_storage_facts_of_the_head() {
    let mut meta = meta_at_subsecond();
    meta.content_type = Some("text/plain".to_string());
    meta.user_metadata
        .insert("foo".to_string(), "bar".to_string());
    let list = list_metadata_map(&meta, Reader::Authenticated);
    let head = response_metadata_map(&meta, Reader::Authenticated);
    assert_eq!(
        list,
        std::collections::HashMap::from([(
            "x-amz-meta-dg-note".to_string(),
            head["dg-note"].clone()
        )])
    );
    meta.storage_info = crate::types::StorageInfo::Delta {
        ref_path: "reference.bin".into(),
        ref_sha256: String::new(),
        delta_size: 77,
        delta_cmd: String::new(),
    };
    let list = list_metadata_map(&meta, Reader::Authenticated);
    assert_eq!(list.len(), 2);
    assert_eq!(list["x-amz-meta-dg-note"], "delta");
    assert_eq!(list["x-amz-meta-dg-delta-size"], "77");
    assert!(list_metadata_map(&meta, Reader::Anonymous).is_empty());
}

/// `metadata=true`: a delta whose SHA-256 equals its reference's is the
/// folder's baseline and lists `dg-baseline: true`; any other delta, and a
/// delta with no hashes, does not.
#[test]
fn list_metadata_marks_the_baseline_delta() {
    let mut meta = meta_at_subsecond();
    let delta = |ref_sha256: &str| crate::types::StorageInfo::Delta {
        ref_path: "reference.bin".into(),
        ref_sha256: ref_sha256.into(),
        delta_size: 9,
        delta_cmd: String::new(),
    };
    meta.file_sha256 = "ab".repeat(32);
    meta.storage_info = delta(&"ab".repeat(32));
    let list = list_metadata_map(&meta, Reader::Authenticated);
    assert_eq!(list["x-amz-meta-dg-baseline"], "true");
    assert!(list_metadata_map(&meta, Reader::Anonymous).is_empty());
    assert!(list_metadata_map(&meta, Reader::OutsideFolder).is_empty());

    meta.storage_info = delta(&"cd".repeat(32));
    let list = list_metadata_map(&meta, Reader::Authenticated);
    assert!(!list.contains_key("x-amz-meta-dg-baseline"));

    meta.file_sha256 = String::new();
    meta.storage_info = delta("");
    let list = list_metadata_map(&meta, Reader::Authenticated);
    assert!(!list.contains_key("x-amz-meta-dg-baseline"));
}

#[test]
fn client_max_keys_keeps_zero_and_refuses_a_negative_value() {
    let ok = |v| client_max_keys(v).unwrap();
    assert_eq!(ok(None), 1000);
    assert_eq!(ok(Some(0)), 0);
    assert_eq!(ok(Some(7)), 7);
    assert_eq!(ok(Some(5000)), 1000);
    assert_eq!(ok(Some(i32::MAX)), 1000);
    // S3 (and MinIO) answer a negative max-keys with 400 InvalidArgument,
    // not with an empty page that says the listing ended.
    for v in [-1, -3, i32::MIN] {
        let err = client_max_keys(Some(v)).expect_err("a negative max-keys is refused");
        assert_eq!(*err.code(), s3s::S3ErrorCode::InvalidArgument, "{v}");
    }
}

#[test]
fn self_copy_is_illegal_only_when_it_changes_nothing() {
    assert!(is_illegal_self_copy(("b", "k"), ("b", "k"), false));
    assert!(is_illegal_self_copy(("b", "k"), ("b", "/k"), false));
    assert!(!is_illegal_self_copy(("b", "k"), ("b", "k"), true));
    assert!(!is_illegal_self_copy(("b", "k"), ("b", "k2"), false));
    assert!(!is_illegal_self_copy(("b", "k"), ("c", "k"), false));
}

#[test]
fn parse_copy_range_truth_table() {
    use s3s::S3ErrorCode::{InvalidArgument, InvalidRange};
    // Valid inclusive ranges.
    assert_eq!(parse_copy_range("bytes=0-9", 10).unwrap(), (0, 9));
    assert_eq!(parse_copy_range("bytes=0-0", 10).unwrap(), (0, 0)); // single byte
    assert_eq!(parse_copy_range("bytes=3-7", 10).unwrap(), (3, 7));
    assert_eq!(parse_copy_range("bytes=9-9", 10).unwrap(), (9, 9)); // last byte
                                                                    // Out-of-bounds → InvalidRange.
    assert_eq!(
        parse_copy_range("bytes=5-3", 10).unwrap_err().code(),
        &InvalidRange // start > end
    );
    assert_eq!(
        parse_copy_range("bytes=0-10", 10).unwrap_err().code(),
        &InvalidRange // end == len (end >= len)
    );
    assert_eq!(
        parse_copy_range("bytes=0-0", 0).unwrap_err().code(),
        &InvalidRange // empty object: end >= len for any range
    );
    // Malformed → InvalidArgument.
    for bad in [
        "0-9",
        "bytes=",
        "bytes=5",
        "bytes=a-9",
        "bytes=0-b",
        "bytes=-",
    ] {
        assert_eq!(
            parse_copy_range(bad, 10).unwrap_err().code(),
            &InvalidArgument,
            "expected InvalidArgument for {bad:?}"
        );
    }
}

proptest::proptest! {

    #[test]
    fn parse_copy_range_accepts_iff_in_bounds(
        start in 0usize..200, end in 0usize..200, len in 0usize..200,
    ) {
        let header = format!("bytes={start}-{end}");
        let r = parse_copy_range(&header, len);
        if start <= end && end < len {
            proptest::prop_assert_eq!(r.unwrap(), (start, end));
        } else {
            // start > end OR end >= len → always InvalidRange (never Ok).
            let is_range_err =
                matches!(r.as_ref().map_err(|e| e.code()), Err(&s3s::S3ErrorCode::InvalidRange));
            proptest::prop_assert!(is_range_err, "expected InvalidRange, got {:?}", r);
        }
    }
}

#[test]
fn completed_parts_conversion_requires_etags() {
    let upload = s3s::dto::CompletedMultipartUpload {
        parts: Some(vec![s3s::dto::CompletedPart {
            part_number: Some(1),
            e_tag: Some("\"abc\"".parse().unwrap()),
            ..Default::default()
        }]),
    };
    assert_eq!(
        completed_parts_to_request(Some(&upload)).unwrap(),
        vec![(1, "\"abc\"".to_string())]
    );
    let bad = s3s::dto::CompletedMultipartUpload {
        parts: Some(vec![s3s::dto::CompletedPart {
            part_number: Some(1),
            e_tag: None,
            ..Default::default()
        }]),
    };
    assert_eq!(
        completed_parts_to_request(Some(&bad)).unwrap_err().code(),
        &s3s::S3ErrorCode::InvalidPart
    );
}

/// X2: CopyObject read its whole source into memory (`engine.retrieve`)
/// whatever its size. The source goes through the PutObject ingest: above
/// the spool threshold into a spool file, at or below it into memory.
#[tokio::test]
async fn copy_source_above_the_spool_threshold_streams_to_a_spool() {
    crate::deltaglider::spool::as_background(async {
        use crate::deltaglider::ingest::IngestedBody;
        use crate::deltaglider::{DeltaGliderEngine, DynEngine};
        let dir = tempfile::tempdir().unwrap();
        let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(
            crate::storage::FilesystemBackend::new(crate::storage::marked_root(dir.path()))
                .await
                .unwrap(),
        );
        let mut config = crate::config::Config::default();
        config.tuning.spool_threshold_bytes = Some(64 * 1024);
        let engine: DynEngine =
            DeltaGliderEngine::new_with_backend(Arc::new(backend), &config, None);
        engine.create_bucket("src").await.unwrap();
        let small: Vec<u8> = (0..32 * 1024u32).map(|i| (i * 7 % 251) as u8).collect();
        let large: Vec<u8> = (0..200 * 1024u32).map(|i| (i * 31 % 251) as u8).collect();
        for key in ["a/blob.dat", "a/app.zip"] {
            for (body, spooled) in [(&large, true), (&small, false)] {
                engine
                    .store(
                        crate::maintenance::gate::Admitted::for_test(),
                        "src",
                        key,
                        body,
                        None,
                        Default::default(),
                    )
                    .await
                    .unwrap();
                let size = engine.head("src", key).await.unwrap().file_size;
                let (got, metadata) = read_copy_source(&engine, "src", key, "dst", size)
                    .await
                    .unwrap();
                assert_eq!(metadata.file_size, size, "{key}");
                assert_eq!(got.size(), body.len() as u64, "{key}");
                match got {
                    IngestedBody::Spooled { spool, .. } if spooled => {
                        assert_eq!(std::fs::read(spool.path()).unwrap(), *body, "{key}")
                    }
                    IngestedBody::Memory { data, .. } if !spooled => {
                        assert_eq!(data, *body, "{key}")
                    }
                    other => panic!("{key}: {} bytes in the wrong medium: {other:?}", body.len()),
                }
            }
        }
        // A source that changed after the HEAD the conditionals judged is a
        // retryable SlowDown, larger or smaller.
        for head_size in [100 * 1024, 300 * 1024] {
            engine
                .store(
                    crate::maintenance::gate::Admitted::for_test(),
                    "src",
                    "a/blob.dat",
                    &large,
                    None,
                    Default::default(),
                )
                .await
                .unwrap();
            let changed = read_copy_source(&engine, "src", "a/blob.dat", "dst", head_size).await;
            assert_eq!(
                changed.err().map(|e| e.code().as_str().to_string()),
                Some("SlowDown".to_string()),
                "{head_size}"
            );
        }
    })
    .await
}

/// N10: a multipart completion that tries no delta (a non-eligible key, the
/// `dg-no-delta` hint, a bucket without compression) stores the parts as
/// they are; only a delta candidate within the rebuild limit is assembled.
#[tokio::test]
async fn completion_assembles_only_a_delta_candidate() {
    use crate::deltaglider::{DeltaGliderEngine, DynEngine};
    use std::collections::HashMap;
    let dir = tempfile::tempdir().unwrap();
    let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(
        crate::storage::FilesystemBackend::new(crate::storage::marked_root(dir.path()))
            .await
            .unwrap(),
    );
    let mut config = crate::config::Config::default();
    config.buckets.insert(
        "plain".to_string(),
        crate::bucket_policy::BucketPolicyConfig {
            compression: Some(false),
            ..Default::default()
        },
    );
    let engine: DynEngine = DeltaGliderEngine::new_with_backend(Arc::new(backend), &config, None);
    let limit = engine.tuning().mpu_reconstruct_max();
    let none = HashMap::new();
    let hint = HashMap::from([("dg-no-delta".to_string(), "true".to_string())]);
    let parts =
        |bucket, key, meta, size| completion_stores_from_parts(&engine, bucket, key, meta, size);
    assert!(!parts("b", "a/app.zip", &none, limit), "a delta candidate");
    assert!(
        parts("b", "a/app.zip", &none, limit + 1),
        "too large to rebuild"
    );
    assert!(parts("b", "a/photo.jpg", &none, 1), "not delta-eligible");
    assert!(parts("b", "a/app.zip", &hint, 1), "the hint");
    assert!(parts("plain", "a/app.zip", &none, 1), "compression off");
}

/// D3: the storage facts of a write, per storage form and writer.
#[test]
fn write_fact_headers_per_form_and_writer() {
    let names = |h: &[(&'static str, axum::http::HeaderValue)]| -> Vec<(String, String)> {
        h.iter()
            .map(|(n, v)| (n.to_string(), v.to_str().unwrap().to_string()))
            .collect()
    };
    let pass = crate::types::StoreResult::new(
        FileMetadata::new_passthrough("a.txt".into(), "s".into(), "m".into(), 5, None),
        5,
    );
    assert_eq!(
        names(&write_fact_headers(&pass, Reader::Authenticated)),
        vec![
            ("x-amz-storage-type".into(), "passthrough".into()),
            ("x-deltaglider-stored-size".into(), "5".into()),
        ]
    );
    let delta_meta = FileMetadata::new_delta(
        "a.zip".into(),
        "s".into(),
        "m".into(),
        100,
        "reference.bin".into(),
        "ab".repeat(32),
        7,
        None,
    );
    let delta = crate::types::StoreResult::new(delta_meta.clone(), 7);
    assert_eq!(
        names(&write_fact_headers(&delta, Reader::Authenticated)),
        vec![
            ("x-amz-storage-type".into(), "delta".into()),
            ("x-deltaglider-stored-size".into(), "7".into()),
            ("x-deltaglider-ref-sha256".into(), "ab".repeat(32)),
        ]
    );
    let first = crate::types::StoreResult::new(delta_meta, 7).with_baseline_created(true);
    assert_eq!(
        names(&write_fact_headers(&first, Reader::Authenticated)).last(),
        Some(&("x-deltaglider-baseline".to_string(), "created".to_string()))
    );
    for result in [&pass, &delta, &first] {
        assert!(write_fact_headers(result, Reader::Anonymous).is_empty());
    }
    // Every header the helper can send is in the one exposed list.
    for (name, _) in write_fact_headers(&first, Reader::Authenticated) {
        assert!(WRITE_FACT_HEADERS.contains(&name), "{name}");
    }
}

#[test]
fn a_form_post_writer_is_anonymous_only_as_the_anonymous_principal() {
    let anon = AuthenticatedUser::from_parts(
        crate::iam::types::ANONYMOUS_USER_NAME.into(),
        String::new(),
        vec![],
        vec![],
    );
    let alice = AuthenticatedUser::from_parts("alice".into(), String::new(), vec![], vec![]);
    assert_eq!(Reader::of_principal(None), Reader::Authenticated);
    assert_eq!(Reader::of_principal(Some(&alice)), Reader::Authenticated);
    assert_eq!(Reader::of_principal(Some(&anon)), Reader::Anonymous);
}

/// An admission rule that may refuse a key directly in the folder withholds
/// the delta facts, for a user and for open access alike: the facts of one
/// object tell how well it compresses against the folder's other objects.
#[test]
fn delta_facts_are_withheld_when_a_rule_may_refuse_a_key_of_the_folder() {
    use crate::admission::spec::{ActionSpec, AdmissionBlockSpec, MatchSpec, SimpleAction};
    let chain = std::sync::Arc::new(crate::admission::AdmissionChain::from_config_parts(
        &std::collections::BTreeMap::new(),
        &[AdmissionBlockSpec {
            name: "no-hidden".into(),
            match_: MatchSpec {
                bucket: Some("releases".into()),
                path_glob: Some("secret/hidden*".into()),
                ..Default::default()
            },
            action: ActionSpec::Simple(SimpleAction::Deny),
        }],
    ));
    let rules = crate::admission::ResourceRules::new(chain, "PUT", None, true);
    let mut ext = axum::http::Extensions::new();
    ext.insert(rules);
    let reader = |bucket: &str, key: &str| Reader::for_object(&ext, bucket, key);
    assert_eq!(reader("releases", "secret/ok.zip"), Reader::OutsideFolder);
    assert_eq!(reader("releases", "team/ok.zip"), Reader::Authenticated);
    assert_eq!(
        reader("releases", "ok.zip"),
        Reader::Authenticated,
        "the root folder holds no refused key"
    );
    assert_eq!(reader("other", "secret/ok.zip"), Reader::Authenticated);
    assert_eq!(
        Reader::for_form_writer(None, &ext, "releases", "secret/ok.zip"),
        Reader::OutsideFolder
    );
}

/// #120: only a reader of the whole folder gets the delta facts (write
/// headers, HEAD/GET delta keys, LIST metadata); open access keeps them.
#[test]
fn delta_facts_only_for_a_reader_of_the_whole_folder() {
    let perm = |actions: &[&str], resource: &str| crate::iam::Permission {
        id: 0,
        effect: "Allow".into(),
        actions: actions.iter().map(|a| a.to_string()).collect(),
        resources: vec![resource.into()],
        conditions: None,
    };
    let open = || {
        let mut ext = axum::http::Extensions::new();
        ext.insert(crate::admission::ResourceRules::empty_for_tests());
        ext
    };
    let reader_of = |perms: Vec<crate::iam::Permission>, key: &str| {
        let mut ext = open();
        let user = AuthenticatedUser::new("dana", "AK", perms);
        crate::iam::insert_request_principal(&mut ext, std::sync::Arc::new(user));
        Reader::for_object(&ext, "releases", key)
    };
    let folder = "releases/v1/*";
    assert_eq!(
        reader_of(vec![perm(&["write"], folder)], "v1/app.zip"),
        Reader::OutsideFolder
    );
    assert_eq!(
        reader_of(
            vec![perm(&["read", "write"], "releases/v1/app*")],
            "v1/app.zip"
        ),
        Reader::OutsideFolder,
        "reading the own key is not enough: the delta depends on the folder"
    );
    assert_eq!(
        reader_of(vec![perm(&["read", "write"], folder)], "v1/app.zip"),
        Reader::Authenticated
    );
    assert_eq!(
        Reader::for_object(&open(), "releases", "v1/k"),
        Reader::Authenticated,
        "open access keeps the facts"
    );
    assert_eq!(
        Reader::for_object(&axum::http::Extensions::new(), "releases", "v1/k"),
        Reader::OutsideFolder,
        "a request without admission rules gets no facts"
    );
    let write_only = AuthenticatedUser::new("ci-uploader", "AK", vec![perm(&["write"], folder)]);
    assert_eq!(
        Reader::for_form_writer(Some(&write_only), &open(), "releases", "v1/k"),
        Reader::OutsideFolder
    );
    assert_eq!(
        Reader::for_form_writer(None, &open(), "releases", "v1/k"),
        Reader::Authenticated
    );
    assert_eq!(folder_of("a/b/c.zip"), "a/b/");
    assert_eq!(folder_of("c.zip"), "");

    let meta = FileMetadata::new_delta(
        "app.zip".into(),
        "s".into(),
        "m".into(),
        100,
        "reference.bin".into(),
        "ab".repeat(32),
        7,
        None,
    );
    let outside = response_metadata_map(&meta, Reader::OutsideFolder);
    for reader in [Reader::OutsideFolder, Reader::Anonymous] {
        let map = response_metadata_map(&meta, reader);
        for key in DELTA_FACT_KEYS {
            assert!(!map.contains_key(key), "{key} reached {reader:?}");
        }
    }
    assert!(
        outside.contains_key(crate::types::meta_keys::TOOL),
        "provenance stays"
    );
    assert!(outside.contains_key(crate::types::meta_keys::FILE_SIZE));
    let inside = response_metadata_map(&meta, Reader::Authenticated);
    assert!(inside.contains_key(crate::types::meta_keys::DELTA_SIZE));
    assert!(list_metadata_map(&meta, Reader::OutsideFolder).is_empty());
    let stored = crate::types::StoreResult::new(meta, 7);
    assert!(write_fact_headers(&stored, Reader::OutsideFolder).is_empty());
    assert!(!write_fact_headers(&stored, Reader::Authenticated).is_empty());
}

/// Issue #130: with `opaque_etag`, no response map or write header carries
/// a hash of the plaintext: the MD5, the multipart ETag, the file SHA-256
/// or the SHA-256 of the reference. The marker values below are unique
/// strings, so a new key that copies one of them is caught too.
#[test]
fn an_opaque_bucket_shows_no_plaintext_hash_in_any_map_or_header() {
    const MD5: &str = "11111111111111111111111111111111";
    const FILE: &str = "2222222222222222222222222222222222222222222222222222222222222222";
    const REF: &str = "3333333333333333333333333333333333333333333333333333333333333333";
    const MULTI: &str = "44444444444444444444444444444444-2";
    let hashes = [MD5, FILE, REF, MULTI];
    let mut delta = FileMetadata::new_delta(
        "app.zip".into(),
        FILE.into(),
        MD5.into(),
        100,
        "reference.bin".into(),
        REF.into(),
        7,
        None,
    );
    delta.multipart_etag = Some(format!("\"{MULTI}\""));
    let mut whole = FileMetadata::new_passthrough("a.txt".into(), FILE.into(), MD5.into(), 5, None);
    whole.multipart_etag = delta.multipart_etag.clone();
    for (what, mut meta) in [("delta", delta), ("passthrough", whole)] {
        // The control: a bucket that shows the MD5 shows the hashes.
        let shown = response_metadata_map(&meta, Reader::Authenticated);
        assert!(
            shown.values().any(|v| v.contains(FILE)),
            "{what}: the control map holds the file SHA-256"
        );
        meta.opaque_etag = Some("\"stored\"".into());
        let readers = [
            Reader::Authenticated,
            Reader::OutsideFolder,
            Reader::Anonymous,
        ];
        for reader in readers {
            let mut texts: Vec<String> = Vec::new();
            for (k, v) in response_metadata_map(&meta, reader) {
                texts.push(format!("{k}={v}"));
            }
            for (k, v) in list_metadata_map(&meta, reader) {
                texts.push(format!("{k}={v}"));
            }
            let stored = crate::types::StoreResult::new(meta.clone(), 7);
            for (k, v) in write_fact_headers(&stored, reader) {
                texts.push(format!("{k}={}", v.to_str().unwrap_or("")));
            }
            texts.push(meta.etag());
            for text in &texts {
                for hash in hashes {
                    assert!(
                        !text.contains(hash),
                        "{what}/{reader:?}: `{text}` holds a plaintext hash"
                    );
                }
            }
        }
    }
    // The baseline flag is a storage fact, not a hash: it stays.
    let mut baseline = FileMetadata::new_delta(
        "app.zip".into(),
        FILE.into(),
        MD5.into(),
        100,
        "reference.bin".into(),
        FILE.into(),
        7,
        None,
    );
    baseline.opaque_etag = Some("\"stored\"".into());
    assert!(list_metadata_map(&baseline, Reader::Authenticated)
        .contains_key(&format!("x-amz-meta-{}", crate::types::meta_keys::BASELINE)));
}
