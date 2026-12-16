// SPDX-License-Identifier: BUSL-1.1

//! PutObject and UploadPart through `api::body_ingest` on an engine over
//! the filesystem backend, with a 1 MiB spool threshold: the medium each
//! body takes, the RAM peak, and, for every way a body can fail, that
//! nothing is stored and the RAM and spool budgets are whole again.

use super::multipart::adapter_test_support::service;
use super::*;
use crate::api::checksum::{computed_digest, ChecksumAlgorithm, ChecksumPlan};
use crate::deltaglider::ingest_rig::{body, files_under, IngestRig, RigConfig};
use crate::deltaglider::memory_budget::MemoryBudget;
use crate::deltaglider::DynEngine;
use base64::Engine as _;
use bytes::Bytes;
use md5::Digest as _;
use std::sync::atomic::{AtomicBool, Ordering};

const KIB: usize = 1024;
const MIB: usize = 1024 * KIB;
const THRESHOLD: usize = MIB;
const SPOOL_MIB: usize = 16;
const MAX_OBJECT: usize = 32 * MIB;

struct Rig {
    base: IngestRig,
    svc: DeltaGliderS3Service,
}

impl Rig {
    async fn new() -> Self {
        let (base, engine) = IngestRig::build(RigConfig {
            threshold: THRESHOLD as u64,
            spool_bytes: (SPOOL_MIB * MIB) as u64,
            memory: MemoryBudget::new(8 * MIB as u64),
            max_object_size: Some(MAX_OBJECT as u64),
            encrypted: false,
            quotas: vec![("frozen", 0)],
            buckets: vec!["b", "frozen"],
        })
        .await;
        Self {
            base,
            svc: service(AppState::for_tests(engine)),
        }
    }

    fn engine(&self) -> Arc<DynEngine> {
        self.svc.state.engine.load_full()
    }

    fn bodies(&self, medium: &str, reason: &str) -> u64 {
        self.base.bodies(medium, reason)
    }

    /// Nothing held: the RAM budget, the spool budget and the spool dir.
    fn assert_restored(&self, when: &str) {
        self.base.assert_restored(&self.engine(), when);
    }

    async fn put(&self, req: s3s::S3Request<s3s::dto::PutObjectInput>) -> s3s::S3Result<String> {
        let resp = object::put_object(&self.svc, req).await?;
        Ok(resp.output.e_tag.unwrap().value().to_string())
    }

    async fn stored(&self, key: &str) -> Option<Vec<u8>> {
        self.engine().retrieve("b", key).await.ok().map(|(d, _)| d)
    }
}

type Item = Result<Bytes, s3s::stream::upload_stream::UploadStreamError>;

/// `data` in 64 KiB chunks, the way a client body arrives.
fn chunks(data: &[u8]) -> Vec<Item> {
    data.chunks(64 * KIB)
        .map(|c| Ok(Bytes::copy_from_slice(c)))
        .collect()
}

/// An aws-chunked framing of `data` with `trailer` lines after the last chunk.
fn framed(data: &[u8], trailer: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for piece in data.chunks(64 * KIB) {
        out.extend_from_slice(format!("{:x}\r\n", piece.len()).as_bytes());
        out.extend_from_slice(piece);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("0\r\n{trailer}\r\n").as_bytes());
    out
}

fn crc32_b64(data: &[u8]) -> String {
    let mut h = ChecksumPlan::only(ChecksumAlgorithm::Crc32).hasher();
    h.update(data);
    let digest = computed_digest(ChecksumAlgorithm::Crc32, &h.finalize()).unwrap();
    base64::engine::general_purpose::STANDARD.encode(digest)
}

fn md5_b64(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(md5::Md5::digest(data))
}

/// A PutObject of `key` with `items` as its body (unknown transport
/// length, as a streamed body has) and `headers`.
fn put_req(
    key: &str,
    items: Vec<Item>,
    headers: &[(&'static str, String)],
    content_md5: Option<String>,
) -> s3s::S3Request<s3s::dto::PutObjectInput> {
    let input = s3s::dto::PutObjectInput::builder()
        .bucket("b".into())
        .key(key.into())
        .content_md5(content_md5)
        .body(Some(s3s::dto::StreamingBlob::wrap(futures::stream::iter(
            items,
        ))))
        .build()
        .unwrap();
    let mut req = super::multipart::adapter_test_support::request(input);
    for (name, value) in headers {
        req.headers.append(*name, value.parse().unwrap());
    }
    // s3s decodes an anonymous unsigned-trailer body itself. A credential with no
    // `Authorization` header is the shape whose framing reaches the adapter.
    if headers
        .iter()
        .any(|(n, _)| *n == "x-amz-decoded-content-length")
    {
        req.credentials = Some(s3s::auth::Credentials {
            access_key: "k".into(),
            secret_key: "s".into(),
        });
    }
    req
}

fn len_header(n: usize) -> Vec<(&'static str, String)> {
    vec![("content-length", n.to_string())]
}

/// Headers of an unsigned aws-chunked body of `decoded` bytes.
fn chunked_headers(
    decoded: usize,
    framed_len: usize,
    announce: bool,
) -> Vec<(&'static str, String)> {
    let mut h = vec![
        (
            "x-amz-content-sha256",
            "STREAMING-UNSIGNED-PAYLOAD-TRAILER".to_string(),
        ),
        ("x-amz-decoded-content-length", decoded.to_string()),
        ("content-length", framed_len.to_string()),
    ];
    if announce {
        h.push(("x-amz-trailer", "x-amz-checksum-crc32".to_string()));
    }
    h
}

/// A large body goes to a spool file and is stored from it: no RAM held
/// for it, the counter says spool, and every budget is whole afterwards.
/// A small body is read into memory, within the threshold.
#[tokio::test]
async fn a_put_three_times_the_threshold_is_spooled_and_stored() {
    crate::deltaglider::spool::as_background(async {
        let rig = Rig::new().await;
        let data = body(3 * THRESHOLD);
        let etag = rig
            .put(put_req(
                "a/photo.jpg",
                chunks(&data),
                &len_header(data.len()),
                Some(md5_b64(&data)),
            ))
            .await
            .unwrap();
        assert_eq!(etag, hex::encode(md5::Md5::digest(&data)));
        assert_eq!(rig.bodies("spool", "over_threshold"), 1);
        assert_eq!(rig.engine().memory_budget().peak_bytes(), 0);
        rig.assert_restored("after a spooled passthrough");
        // (A GET may keep a cached spool file of its own.)
        assert_eq!(rig.stored("a/photo.jpg").await.unwrap(), data);

        // A delta-eligible key takes the same spooled store (its body becomes
        // the folder's cached reference file, so the spool is not checked).
        rig.put(put_req(
            "a/app.zip",
            chunks(&data),
            &len_header(data.len()),
            None,
        ))
        .await
        .unwrap();
        assert_eq!(rig.stored("a/app.zip").await.unwrap(), data);
        assert_eq!(rig.bodies("spool", "over_threshold"), 2);

        let small = body(200 * KIB);
        rig.put(put_req(
            "a/small.jpg",
            chunks(&small),
            &len_header(small.len()),
            None,
        ))
        .await
        .unwrap();
        assert_eq!(rig.stored("a/small.jpg").await.unwrap(), small);
        assert_eq!(rig.bodies("memory", "under_threshold"), 1);
        let peak = rig.engine().memory_budget().peak_bytes();
        assert!(peak > 0 && peak <= THRESHOLD as u64, "RAM peak {peak}");
        assert_eq!(rig.engine().memory_budget().held_bytes(), 0);
    })
    .await
}

/// A trailer checksum is checked as the framed body streams: announced
/// (computed on the way) or not (computed again over the stored body).
#[tokio::test]
async fn a_framed_body_with_a_right_trailer_checksum_is_stored() {
    let rig = Rig::new().await;
    let data = body(3 * THRESHOLD);
    let trailer = format!("x-amz-checksum-crc32:{}\r\n", crc32_b64(&data));
    for (key, announce) in [("t/announced.jpg", true), ("t/late.jpg", false)] {
        let wire = framed(&data, &trailer);
        rig.put(put_req(
            key,
            chunks(&wire),
            &chunked_headers(data.len(), wire.len(), announce),
            None,
        ))
        .await
        .unwrap_or_else(|e| panic!("{key}: {e:?}"));
        rig.assert_restored(key);
        assert_eq!(rig.stored(key).await.unwrap(), data, "{key}");
    }
}

/// Every way a body can fail, for a body in memory and a spooled one:
/// the right S3 code, nothing stored, every budget whole again.
#[tokio::test]
async fn every_put_failure_stores_nothing_and_restores_the_budgets() {
    let rig = Rig::new().await;
    for size in [200 * KIB, 3 * THRESHOLD] {
        let data = body(size);
        let other = body(size + 1)[1..].to_vec();
        let wrong_trailer = format!("x-amz-checksum-crc32:{}\r\n", crc32_b64(&other));
        let mut last_chunk_fails = chunks(&data);
        *last_chunk_fails.last_mut().unwrap() =
            Err(s3s::stream::upload_stream::UploadStreamError::Sha256Mismatch);
        let mut mid_stream_error = chunks(&data);
        mid_stream_error.truncate(2);
        mid_stream_error.push(Err(
            s3s::stream::upload_stream::UploadStreamError::Underlying("connection reset".into()),
        ));
        let wire = framed(&data, &wrong_trailer);
        let mut truncated = framed(&data, "");
        truncated.truncate(truncated.len() - 5);
        let cases: Vec<(&str, s3s::S3Request<_>, &str)> = vec![
            (
                "payload hash mismatch on the last chunk",
                put_req("f/k", last_chunk_fails, &len_header(size), None),
                "BadDigest",
            ),
            (
                "Content-MD5 mismatch",
                put_req(
                    "f/k",
                    chunks(&data),
                    &len_header(size),
                    Some(md5_b64(&other)),
                ),
                "BadDigest",
            ),
            (
                "checksum header mismatch",
                put_req(
                    "f/k",
                    chunks(&data),
                    &[
                        ("content-length", size.to_string()),
                        ("x-amz-checksum-crc32", crc32_b64(&other)),
                    ],
                    None,
                ),
                "BadDigest",
            ),
            (
                "wrong announced trailer",
                put_req(
                    "f/k",
                    chunks(&wire),
                    &chunked_headers(size, wire.len(), true),
                    None,
                ),
                "BadDigest",
            ),
            (
                "wrong trailer nobody announced (late re-hash)",
                put_req(
                    "f/k",
                    chunks(&wire),
                    &chunked_headers(size, wire.len(), false),
                    None,
                ),
                "BadDigest",
            ),
            (
                "announced trailer missing",
                put_req(
                    "f/k",
                    chunks(&framed(&data, "")),
                    &chunked_headers(size, 0, true),
                    None,
                ),
                "InvalidRequest",
            ),
            (
                "truncated framing",
                put_req(
                    "f/k",
                    chunks(&truncated),
                    &chunked_headers(size, truncated.len(), false),
                    None,
                ),
                "InvalidArgument",
            ),
            (
                "stream error mid-way",
                put_req("f/k", mid_stream_error, &len_header(size), None),
                "InternalError",
            ),
            (
                "body longer than declared",
                put_req("f/k", chunks(&data), &len_header(size - 1), None),
                "InvalidArgument",
            ),
            (
                "body shorter than declared",
                put_req("f/k", chunks(&data), &len_header(size + 1), None),
                "IncompleteBody",
            ),
        ];
        for (what, req, code) in cases {
            let when = format!("{what} ({size} bytes)");
            let err = rig.put(req).await.unwrap_err();
            assert_eq!(err.code().as_str(), code, "{when}: {err:?}");
            assert!(rig.stored("f/k").await.is_none(), "{when}: stored");
            rig.assert_restored(&when);
        }
    }
}

/// A body that must be refused for what its headers say is refused before
/// a byte of it is read.
#[tokio::test]
async fn the_headers_are_judged_before_a_byte_is_read() {
    let rig = Rig::new().await;
    /// (what, bucket, headers, Content-MD5, code)
    type Case<'a> = (
        &'a str,
        &'a str,
        Vec<(&'static str, String)>,
        Option<String>,
        &'a str,
    );
    let cases: Vec<Case> = vec![
        (
            "above max_object_size",
            "b",
            len_header(MAX_OBJECT + 1),
            None,
            "EntityTooLarge",
        ),
        (
            "above the spool budget",
            "b",
            len_header(SPOOL_MIB * MIB + MIB),
            None,
            "EntityTooLarge",
        ),
        ("no length", "b", vec![], None, "MissingContentLength"),
        (
            "malformed Content-MD5",
            "b",
            len_header(10),
            Some("not base64!".into()),
            "InvalidDigest",
        ),
        (
            "malformed checksum header",
            "b",
            vec![
                ("content-length", "10".into()),
                ("x-amz-checksum-crc32", "dGVzdA==AA".into()),
            ],
            None,
            "InvalidRequest",
        ),
        (
            "bucket over its quota",
            "frozen",
            len_header(10),
            None,
            "AccessDenied",
        ),
    ];
    for (what, bucket, headers, content_md5, code) in cases {
        let polled = Arc::new(AtomicBool::new(false));
        let flag = polled.clone();
        let stream = futures::stream::poll_fn(move |_| {
            flag.store(true, Ordering::SeqCst);
            std::task::Poll::Ready(None::<Item>)
        });
        let input = s3s::dto::PutObjectInput::builder()
            .bucket(bucket.into())
            .key("h/k".into())
            .content_md5(content_md5)
            .body(Some(s3s::dto::StreamingBlob::wrap(stream)))
            .build()
            .unwrap();
        let mut req = super::multipart::adapter_test_support::request(input);
        for (name, value) in &headers {
            req.headers.append(*name, value.parse().unwrap());
        }
        let err = rig.put(req).await.unwrap_err();
        assert_eq!(err.code().as_str(), code, "{what}: {err:?}");
        if what == "above max_object_size" {
            let text = err.message().unwrap_or("");
            assert!(text.contains("DGP_MAX_OBJECT_SIZE"), "{what}: {err:?}");
        }
        if what == "above the spool budget" {
            assert!(
                err.message().unwrap_or("").contains("DGP_SPOOL_MAX_BYTES"),
                "{what}: {err:?}"
            );
        }
        assert!(!polled.load(Ordering::SeqCst), "{what}: the body was read");
        rig.assert_restored(what);
    }
}

/// An UploadPart of `upload_id` with `items` as its body and `headers`.
fn part_req(
    upload_id: &str,
    n: i32,
    items: Vec<Item>,
    headers: &[(&'static str, String)],
    content_md5: Option<String>,
) -> s3s::S3Request<s3s::dto::UploadPartInput> {
    let input = s3s::dto::UploadPartInput::builder()
        .bucket("b".into())
        .key("m/photo.jpg".into())
        .upload_id(upload_id.into())
        .part_number(n)
        .content_md5(content_md5)
        .body(Some(s3s::dto::StreamingBlob::wrap(futures::stream::iter(
            items,
        ))))
        .build()
        .unwrap();
    let mut req = super::multipart::adapter_test_support::request(input);
    for (name, value) in headers {
        req.headers.append(*name, value.parse().unwrap());
    }
    req
}

impl Rig {
    fn create_upload(&self, key: &str) -> String {
        self.svc
            .state
            .multipart
            .create("b", key, None, Default::default())
            .unwrap()
    }

    async fn part(&self, req: s3s::S3Request<s3s::dto::UploadPartInput>) -> s3s::S3Result<String> {
        let resp = multipart::upload_part(&self.svc, req).await?;
        Ok(resp.output.e_tag.unwrap().value().to_string())
    }

    async fn complete(&self, key: &str, upload_id: &str, etags: &[String]) -> s3s::S3Result<()> {
        let parts = etags
            .iter()
            .enumerate()
            .map(|(i, etag)| s3s::dto::CompletedPart {
                part_number: Some(i as i32 + 1),
                e_tag: Some(parse_s3s_etag(&format!("\"{etag}\"")).unwrap()),
                ..Default::default()
            })
            .collect();
        let input = s3s::dto::CompleteMultipartUploadInput::builder()
            .bucket("b".into())
            .key(key.into())
            .upload_id(upload_id.into())
            .multipart_upload(Some(s3s::dto::CompletedMultipartUpload {
                parts: Some(parts),
            }))
            .build()
            .unwrap();
        multipart::complete_multipart_upload(
            &self.svc,
            super::multipart::adapter_test_support::request(input),
        )
        .await
        .map(|_| ())
    }
}

#[test]
fn part_size_limit_truth_table() {
    use super::multipart::{part_size_limit, S3_MAX_SINGLE_TRANSFER_BYTES};
    const GIB: u64 = 1 << 30;
    assert_eq!(S3_MAX_SINGLE_TRANSFER_BYTES, 5 * GIB);
    assert_eq!(part_size_limit(100 * GIB), 5 * GIB);
    assert_eq!(part_size_limit(5 * GIB), 5 * GIB);
    assert_eq!(part_size_limit(5 * GIB - 1), 5 * GIB - 1);
    assert_eq!(part_size_limit(32 << 20), 32 << 20);
    assert_eq!(part_size_limit(0), 0);
}

/// An UploadPart three times the spool threshold goes straight to a spool
/// file, which becomes the relay part: no RAM, one reservation, and the
/// completed object is the part.
#[tokio::test]
async fn an_upload_part_three_times_the_threshold_becomes_a_relay_file() {
    let rig = Rig::new().await;
    let data = body(3 * THRESHOLD);
    let id = rig.create_upload("m/photo.jpg");
    let etag = rig
        .part(part_req(
            &id,
            1,
            chunks(&data),
            &len_header(data.len()),
            Some(md5_b64(&data)),
        ))
        .await
        .unwrap();
    assert_eq!(etag, hex::encode(md5::Md5::digest(&data)));
    assert_eq!(rig.bodies("spool", "multipart_part"), 1);
    assert_eq!(rig.engine().memory_budget().peak_bytes(), 0);
    assert_eq!(rig.engine().spool_dir().free_mib(), SPOOL_MIB - 3);
    let files = files_under(&rig.base.spool_dir);
    assert_eq!(files.len(), 1, "{files:?}");
    assert_eq!(std::fs::read(&files[0]).unwrap(), data);

    // A small part is a relay file too.
    let small = body(10 * KIB);
    let etag2 = rig
        .part(part_req(
            &id,
            2,
            chunks(&small),
            &len_header(small.len()),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(rig.bodies("spool", "multipart_part"), 2);
    assert_eq!(rig.engine().memory_budget().peak_bytes(), 0);

    rig.complete("m/photo.jpg", &id, &[etag, etag2])
        .await
        .unwrap();
    rig.assert_restored("after the completion");
    let mut whole = data.clone();
    whole.extend_from_slice(&small);
    assert_eq!(rig.stored("m/photo.jpg").await.unwrap(), whole);
}

/// Every way a part body can fail: the right S3 code, no part kept, every
/// budget whole again.
#[tokio::test]
async fn every_part_failure_keeps_nothing_and_restores_the_budgets() {
    let rig = Rig::new().await;
    let id = rig.create_upload("m/photo.jpg");
    let size = 3 * THRESHOLD;
    let data = body(size);
    let other = body(size + 1)[1..].to_vec();
    let mut last_chunk_fails = chunks(&data);
    *last_chunk_fails.last_mut().unwrap() =
        Err(s3s::stream::upload_stream::UploadStreamError::Sha256Mismatch);
    let cases: Vec<(&str, s3s::S3Request<_>, &str)> = vec![
        (
            "payload hash mismatch on the last chunk",
            part_req(&id, 1, last_chunk_fails, &len_header(size), None),
            "BadDigest",
        ),
        (
            "Content-MD5 mismatch",
            part_req(
                &id,
                1,
                chunks(&data),
                &len_header(size),
                Some(md5_b64(&other)),
            ),
            "BadDigest",
        ),
        (
            "checksum header mismatch",
            part_req(
                &id,
                1,
                chunks(&data),
                &[
                    ("content-length", size.to_string()),
                    ("x-amz-checksum-crc32", crc32_b64(&other)),
                ],
                None,
            ),
            "BadDigest",
        ),
        (
            "body longer than declared",
            part_req(&id, 1, chunks(&data), &len_header(size - 1), None),
            "InvalidArgument",
        ),
        (
            "body shorter than declared",
            part_req(&id, 1, chunks(&data), &len_header(size + 1), None),
            "IncompleteBody",
        ),
    ];
    for (what, req, code) in cases {
        let err = rig.part(req).await.unwrap_err();
        assert_eq!(err.code().as_str(), code, "{what}: {err:?}");
        if code == "EntityTooLarge" {
            let text = err.message().unwrap_or_default();
            assert!(text.contains("DGP_MAX_OBJECT_SIZE"), "{what}: {text}");
        }
        assert!(
            rig.svc
                .state
                .multipart
                .list_parts(&id, "b", "m/photo.jpg")
                .unwrap()
                .is_empty(),
            "{what}: a part was kept"
        );
        rig.assert_restored(what);
    }
}

/// A part refused for its declared length or its upload is refused before
/// a byte of it is read: above S3's 5 GiB, above `max_object_size`, for an
/// upload that does not exist.
#[tokio::test]
async fn a_part_is_judged_before_a_byte_is_read() {
    let rig = Rig::new().await;
    let id = rig.create_upload("m/photo.jpg");
    let cases: Vec<(&str, String, usize, &str)> = vec![
        ("above 5 GiB", id.clone(), (5 << 30) + 1, "EntityTooLarge"),
        (
            "above max_object_size",
            id.clone(),
            MAX_OBJECT + 1,
            "EntityTooLarge",
        ),
        ("an unknown upload", "nope".to_string(), 10, "NoSuchUpload"),
    ];
    for (what, upload, declared, code) in cases {
        let polled = Arc::new(AtomicBool::new(false));
        let flag = polled.clone();
        let stream = futures::stream::poll_fn(move |_| {
            flag.store(true, Ordering::SeqCst);
            std::task::Poll::Ready(None::<Item>)
        });
        let input = s3s::dto::UploadPartInput::builder()
            .bucket("b".into())
            .key("m/photo.jpg".into())
            .upload_id(upload)
            .part_number(1)
            .body(Some(s3s::dto::StreamingBlob::wrap(stream)))
            .build()
            .unwrap();
        let mut req = super::multipart::adapter_test_support::request(input);
        req.headers
            .append("content-length", declared.to_string().parse().unwrap());
        let err = rig.part(req).await.unwrap_err();
        assert_eq!(err.code().as_str(), code, "{what}: {err:?}");
        assert!(!polled.load(Ordering::SeqCst), "{what}: the body was read");
        rig.assert_restored(what);
    }
}

/// A relay file swapped on disk between UploadPart and Complete fails the
/// completion (the store checks each part's MD5 while it reads it), and
/// nothing is stored; the upload stays open for a retry.
#[tokio::test]
async fn a_tampered_relay_file_fails_the_completion() {
    let rig = Rig::new().await;
    let data = body(2 * THRESHOLD);
    let id = rig.create_upload("m/photo.jpg");
    let etag = rig
        .part(part_req(
            &id,
            1,
            chunks(&data),
            &len_header(data.len()),
            None,
        ))
        .await
        .unwrap();
    let files = files_under(&rig.base.spool_dir);
    let mut swapped = data.clone();
    swapped[0] ^= 0xFF;
    std::fs::write(&files[0], &swapped).unwrap();
    let err = rig.complete("m/photo.jpg", &id, &[etag]).await.unwrap_err();
    assert_eq!(err.code().as_str(), "InternalError", "{err:?}");
    assert!(rig.stored("m/photo.jpg").await.is_none());
    rig.svc
        .state
        .multipart
        .abort(&id, "b", "m/photo.jpg")
        .unwrap();
    rig.assert_restored("after the abort");
}

/// UploadPartCopy of a whole source larger than the threshold reads the
/// source as a stream into the part's spool file: no RAM, and the
/// completed object is the source.
#[tokio::test]
async fn an_upload_part_copy_of_a_large_source_becomes_a_relay_file() {
    let rig = Rig::new().await;
    let data = body(3 * THRESHOLD);
    rig.put(put_req(
        "src/photo.jpg",
        chunks(&data),
        &len_header(data.len()),
        None,
    ))
    .await
    .unwrap();
    let peak_before = rig.engine().memory_budget().peak_bytes();
    let id = rig.create_upload("m/photo.jpg");
    let input = s3s::dto::UploadPartCopyInput::builder()
        .bucket("b".into())
        .key("m/photo.jpg".into())
        .upload_id(id.clone())
        .part_number(1)
        .copy_source(s3s::dto::CopySource::Bucket {
            bucket: "b".into(),
            key: "src/photo.jpg".into(),
            version_id: None,
        })
        .build()
        .unwrap();
    let resp = copy::upload_part_copy(
        &rig.svc,
        super::multipart::adapter_test_support::request(input),
    )
    .await
    .unwrap();
    let etag = resp
        .output
        .copy_part_result
        .unwrap()
        .e_tag
        .unwrap()
        .value()
        .to_string();
    assert_eq!(etag, hex::encode(md5::Md5::digest(&data)));
    assert_eq!(rig.bodies("spool", "multipart_part"), 1);
    assert_eq!(rig.engine().memory_budget().peak_bytes(), peak_before);
    assert_eq!(rig.engine().spool_dir().free_mib(), SPOOL_MIB - 3);
    rig.complete("m/photo.jpg", &id, &[etag]).await.unwrap();
    rig.assert_restored("after the completion");
    assert_eq!(rig.stored("m/photo.jpg").await.unwrap(), data);
}

/// A CopyObject source that streams from a spool file (a reference object
/// above the threshold) holds that budget while the destination body is
/// ingested, so the ingest never waits for more: a copy whose source and
/// destination together do not fit the spool is EntityTooLarge at once.
/// Before, the ingest held nothing in its plan, waited for the acquire
/// timeout and answered SlowDown, and two such copies could wait for each
/// other.
#[tokio::test]
async fn a_copy_source_that_holds_its_spool_never_waits_for_the_destination() {
    crate::deltaglider::spool::as_background(async {
        use crate::storage::StorageBackendExt as _;
        use sha2::Digest as _;
        let rig = Rig::new().await;
        // 9 MiB: the source spool and the destination do not fit 16 MiB.
        let data = body(9 * MIB);
        let meta = crate::types::FileMetadata::new_reference(
            "a.zip".into(),
            "a.zip".into(),
            hex::encode(sha2::Sha256::digest(&data)),
            hex::encode(md5::Md5::digest(&data)),
            data.len() as u64,
            None,
        );
        let engine = rig.engine();
        let storage = engine.storage();
        storage
            .put_reference(
                "b",
                "rel",
                Bytes::copy_from_slice(&data),
                &meta,
                crate::deltaglider::RefWriteProof::for_tests(),
            )
            .await
            .unwrap();
        storage
            .put_passthrough("b", "rel", "a.zip", Bytes::copy_from_slice(&data), &meta)
            .await
            .unwrap();
        let err = copy::read_copy_source(&engine, "b", "rel/a.zip", "b", data.len() as u64)
            .await
            .expect_err("source and destination do not fit the spool");
        assert_eq!(err.code(), &s3s::S3ErrorCode::EntityTooLarge, "{err:?}");
        assert!(
            err.message()
                .unwrap_or_default()
                .contains("DGP_SPOOL_MAX_BYTES"),
            "{err:?}"
        );
    })
    .await
}

/// An UploadPartCopy range of a source that streams from a spool file (a
/// reference object above the threshold) holds that file while the part is
/// ingested, so the ingest never waits for more: a part that does not fit
/// beside the source is EntityTooLarge at once. Before, the held budget was
/// dropped and the part waited for the acquire timeout while it held the
/// source file (hold-and-wait).
#[tokio::test]
async fn a_part_copy_that_holds_its_source_spool_never_waits_for_its_own() {
    crate::deltaglider::spool::as_background(async {
        use crate::storage::StorageBackendExt as _;
        use sha2::Digest as _;
        let rig = Rig::new().await;
        let data = body(11 * MIB);
        let meta = crate::types::FileMetadata::new_reference(
            "a.zip".into(),
            "a.zip".into(),
            hex::encode(sha2::Sha256::digest(&data)),
            hex::encode(md5::Md5::digest(&data)),
            data.len() as u64,
            None,
        );
        let engine = rig.engine();
        let storage = engine.storage();
        storage
            .put_reference(
                "b",
                "rel",
                Bytes::copy_from_slice(&data),
                &meta,
                crate::deltaglider::RefWriteProof::for_tests(),
            )
            .await
            .unwrap();
        storage
            .put_passthrough("b", "rel", "a.zip", Bytes::copy_from_slice(&data), &meta)
            .await
            .unwrap();
        let id = rig.create_upload("m/part.bin");
        // 11 MiB of source file and a 6 MiB part do not fit 16 MiB.
        let input = s3s::dto::UploadPartCopyInput::builder()
            .bucket("b".into())
            .key("m/part.bin".into())
            .upload_id(id)
            .part_number(1)
            .copy_source(s3s::dto::CopySource::Bucket {
                bucket: "b".into(),
                key: "rel/a.zip".into(),
                version_id: None,
            })
            .copy_source_range(Some(format!("bytes=0-{}", 6 * MIB - 1)))
            .build()
            .unwrap();
        let answered = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            copy::upload_part_copy(
                &rig.svc,
                super::multipart::adapter_test_support::request(input),
            ),
        )
        .await
        .expect("the part waited for spool budget while it held its source file");
        let err = answered.expect_err("source file and part do not fit the spool");
        assert_eq!(err.code(), &s3s::S3ErrorCode::EntityTooLarge, "{err:?}");
    })
    .await
}
