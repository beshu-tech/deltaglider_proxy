// SPDX-License-Identifier: BUSL-1.1

//! Flexible checksums (`x-amz-checksum-*`) of an uploaded body.
//!
//! A client names the checksum in a request header or, for an aws-chunked
//! body, in a trailer (announced by `x-amz-trailer`). Current AWS SDKs send
//! one on every PutObject and UploadPart. The proxy computes it over the
//! decoded body and refuses a mismatch, as S3 does:
//!
//! - a value that is not base64 of the right length: `InvalidRequest`;
//! - more than one checksum: `InvalidRequest`;
//! - a checksum announced in `x-amz-trailer` that never arrived: `InvalidRequest`;
//! - a value that does not match the body: `BadDigest`.

use axum::http::HeaderMap;
use base64::Engine as _;

use super::S3Error;

/// One S3 flexible-checksum algorithm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChecksumAlgorithm {
    Crc32,
    Crc32c,
    Crc64Nvme,
    Sha1,
    Sha256,
}

impl ChecksumAlgorithm {
    pub(crate) const ALL: [Self; 5] = [
        Self::Crc32,
        Self::Crc32c,
        Self::Crc64Nvme,
        Self::Sha1,
        Self::Sha256,
    ];

    /// The header (and trailer, and form field) that carries the value.
    pub(crate) fn header(self) -> &'static str {
        match self {
            Self::Crc32 => "x-amz-checksum-crc32",
            Self::Crc32c => "x-amz-checksum-crc32c",
            Self::Crc64Nvme => "x-amz-checksum-crc64nvme",
            Self::Sha1 => "x-amz-checksum-sha1",
            Self::Sha256 => "x-amz-checksum-sha256",
        }
    }

    /// The name S3 uses in its error messages.
    fn label(self) -> &'static str {
        match self {
            Self::Crc32 => "CRC32",
            Self::Crc32c => "CRC32C",
            Self::Crc64Nvme => "CRC64NVME",
            Self::Sha1 => "SHA1",
            Self::Sha256 => "SHA256",
        }
    }

    fn from_header(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|a| a.header().eq_ignore_ascii_case(name.trim()))
    }

    /// From an `x-amz-sdk-checksum-algorithm` value (`CRC32`, `SHA256`, ...).
    fn from_label(label: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|a| a.label().eq_ignore_ascii_case(label.trim()))
    }

    fn digest(self, body: &[u8]) -> Vec<u8> {
        let mut hasher = ChecksumPlan::only(self).hasher();
        hasher.update(body);
        computed_digest(self, &hasher.finalize()).unwrap_or_default()
    }

    /// The position of this algorithm in [`Self::ALL`].
    fn index(self) -> usize {
        self as usize
    }

    fn digest_len(self) -> usize {
        match self {
            Self::Crc32 | Self::Crc32c => 4,
            Self::Crc64Nvme => 8,
            Self::Sha1 => 20,
            Self::Sha256 => 32,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChecksumError {
    /// The value is not base64 of the algorithm's digest length.
    Invalid(ChecksumAlgorithm),
    /// More than one checksum value.
    Multiple,
    /// `x-amz-trailer` announced this checksum; no trailer carried it.
    MissingTrailer(ChecksumAlgorithm),
    /// The body does not hash to the value.
    Mismatch(ChecksumAlgorithm),
}

impl From<ChecksumError> for S3Error {
    fn from(err: ChecksumError) -> Self {
        match err {
            ChecksumError::Invalid(a) => {
                S3Error::InvalidRequest(format!("Value for {} header is invalid.", a.header()))
            }
            ChecksumError::Multiple => S3Error::InvalidRequest(
                "Expecting a single x-amz-checksum- header. Multiple checksum Types are not allowed."
                    .into(),
            ),
            ChecksumError::MissingTrailer(a) => S3Error::InvalidRequest(format!(
                "x-amz-trailer names {} but the body carried no such trailer.",
                a.header()
            )),
            ChecksumError::Mismatch(a) => S3Error::BadDigestReason(format!(
                "The {} you specified did not match the calculated checksum.",
                a.label()
            )),
        }
    }
}

/// Pure: does `body` hash to `expected_b64` under `algorithm`?
#[cfg(test)]
pub(crate) fn verify_checksum(
    algorithm: ChecksumAlgorithm,
    expected_b64: &str,
    body: &[u8],
) -> Result<(), ChecksumError> {
    verify_digest(algorithm, expected_b64, &algorithm.digest(body))
}

/// Pure: is `digest` (raw bytes, computed over the body) the value
/// `expected_b64` names under `algorithm`? A value that is not base64 of
/// the algorithm's digest length is `Invalid`, as S3 answers.
pub fn verify_digest(
    algorithm: ChecksumAlgorithm,
    expected_b64: &str,
    digest: &[u8],
) -> Result<(), ChecksumError> {
    let expected = decode_value(algorithm, expected_b64)?;
    if digest != expected.as_slice() {
        return Err(ChecksumError::Mismatch(algorithm));
    }
    Ok(())
}

/// Pure: the raw digest a checksum value names; `Invalid` when it is not
/// base64 of the algorithm's digest length.
fn decode_value(algorithm: ChecksumAlgorithm, b64: &str) -> Result<Vec<u8>, ChecksumError> {
    base64::engine::general_purpose::STANDARD
        .decode(b64.trim())
        .ok()
        .filter(|d| d.len() == algorithm.digest_len())
        .ok_or(ChecksumError::Invalid(algorithm))
}

/// Pure: the checks of the checksum HEADERS that need no body, run before
/// the first byte is read: more than one checksum, or a value that is not
/// a digest, is refused at once. A checksum announced for the trailer is
/// judged after the body.
pub(crate) fn precheck_headers(headers: &HeaderMap) -> Result<(), ChecksumError> {
    match expected_checksum(headers, None) {
        Ok(Some((algorithm, value))) => decode_value(algorithm, &value).map(drop),
        Ok(None) | Err(ChecksumError::MissingTrailer(_)) => Ok(()),
        Err(e) => Err(e),
    }
}

/// The algorithms to compute while a body arrives, so the client's
/// checksum is checked without a second pass over the body. Built from
/// the request headers before the first byte: a checksum header names its
/// algorithm, `x-amz-trailer` announces one that comes after the body,
/// and `x-amz-sdk-checksum-algorithm` names the one the SDK computes. A
/// trailer that names another algorithm is checked by [`digest_of`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChecksumPlan {
    algorithms: [bool; 5],
}

impl ChecksumPlan {
    /// Pure: the plan of a request with these headers.
    pub fn from_headers(headers: &HeaderMap) -> Self {
        let mut plan = Self::default();
        let text = |name: &'static str| {
            headers
                .get_all(name)
                .iter()
                .filter_map(|v| v.to_str().ok())
                .flat_map(|v| v.split(','))
                .collect::<Vec<_>>()
        };
        for algorithm in ChecksumAlgorithm::ALL {
            if headers.contains_key(algorithm.header()) {
                plan.add(algorithm);
            }
        }
        for name in text("x-amz-trailer") {
            if let Some(a) = ChecksumAlgorithm::from_header(name) {
                plan.add(a);
            }
        }
        for label in text("x-amz-sdk-checksum-algorithm") {
            if let Some(a) = ChecksumAlgorithm::from_label(label) {
                plan.add(a);
            }
        }
        plan
    }

    /// The plan of one algorithm.
    pub fn only(algorithm: ChecksumAlgorithm) -> Self {
        let mut plan = Self::default();
        plan.add(algorithm);
        plan
    }

    fn add(&mut self, algorithm: ChecksumAlgorithm) {
        self.algorithms[algorithm.index()] = true;
    }

    pub fn contains(&self, algorithm: ChecksumAlgorithm) -> bool {
        self.algorithms[algorithm.index()]
    }

    pub fn is_empty(&self) -> bool {
        !self.algorithms.contains(&true)
    }

    /// The incremental hasher of the planned algorithms (s3s's, which
    /// computes several in one pass).
    pub fn hasher(&self) -> s3s::checksum::ChecksumHasher {
        let on = |a: ChecksumAlgorithm| self.contains(a);
        s3s::checksum::ChecksumHasher {
            crc32: on(ChecksumAlgorithm::Crc32).then(Default::default),
            crc32c: on(ChecksumAlgorithm::Crc32c).then(Default::default),
            sha1: on(ChecksumAlgorithm::Sha1).then(Default::default),
            sha256: on(ChecksumAlgorithm::Sha256).then(Default::default),
            crc64nvme: on(ChecksumAlgorithm::Crc64Nvme).then(Default::default),
            ..Default::default()
        }
    }
}

/// Pure: the raw digest of `algorithm` in a finished hasher's result;
/// `None` when it was not planned.
pub fn computed_digest(algorithm: ChecksumAlgorithm, sums: &s3s::dto::Checksum) -> Option<Vec<u8>> {
    let b64 = match algorithm {
        ChecksumAlgorithm::Crc32 => sums.checksum_crc32.as_ref(),
        ChecksumAlgorithm::Crc32c => sums.checksum_crc32c.as_ref(),
        ChecksumAlgorithm::Crc64Nvme => sums.checksum_crc64nvme.as_ref(),
        ChecksumAlgorithm::Sha1 => sums.checksum_sha1.as_ref(),
        ChecksumAlgorithm::Sha256 => sums.checksum_sha256.as_ref(),
    }?;
    base64::engine::general_purpose::STANDARD.decode(b64).ok()
}

/// The digest of `algorithm` over an ingested body, for a checksum whose
/// algorithm was not planned (a trailer that names another one). One
/// sequential pass: over the memory body, or over the spool file in
/// 256 KiB reads on a blocking thread.
pub async fn digest_of(
    algorithm: ChecksumAlgorithm,
    body: &crate::deltaglider::ingest::IngestedBody,
) -> std::io::Result<Vec<u8>> {
    use crate::deltaglider::ingest::IngestedBody;
    let path = match body {
        IngestedBody::Memory { data, .. } => return Ok(algorithm.digest(data)),
        IngestedBody::Spooled { spool, .. } => spool.path().to_path_buf(),
    };
    tokio::task::spawn_blocking(move || {
        let mut hasher = ChecksumPlan::only(algorithm).hasher();
        crate::deltaglider::spool::for_each_chunk_blocking(&path, |c| hasher.update(c))?;
        Ok(computed_digest(algorithm, &hasher.finalize()).unwrap_or_default())
    })
    .await
    .map_err(std::io::Error::other)?
}

/// Pure: the one checksum the client sent, from the request headers or the
/// aws-chunked trailers (a form POST passes its fields as `headers`).
pub(crate) fn expected_checksum(
    headers: &HeaderMap,
    trailers: Option<&HeaderMap>,
) -> Result<Option<(ChecksumAlgorithm, String)>, ChecksumError> {
    let mut found = Vec::new();
    for algorithm in ChecksumAlgorithm::ALL {
        let values = headers.get_all(algorithm.header()).iter().chain(
            trailers
                .into_iter()
                .flat_map(|t| t.get_all(algorithm.header())),
        );
        for value in values {
            let value = value
                .to_str()
                .map_err(|_| ChecksumError::Invalid(algorithm))?;
            found.push((algorithm, value.to_string()));
        }
    }
    if found.len() > 1 {
        return Err(ChecksumError::Multiple);
    }
    if let Some(one) = found.pop() {
        return Ok(Some(one));
    }
    // A checksum announced for the trailer must arrive.
    let announced = headers
        .get_all("x-amz-trailer")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .find_map(ChecksumAlgorithm::from_header);
    match announced {
        Some(algorithm) => Err(ChecksumError::MissingTrailer(algorithm)),
        None => Ok(None),
    }
}

/// THE checksum-checked ingest of a client body (PutObject, UploadPart,
/// form POST): the hasher of the [`ChecksumPlan`] of `headers` watches the
/// body arrive, `deltaglider::ingest` reads it once, and
/// [`verify_ingested`] checks it, with the trailers that `trailers` reads
/// after the last byte. `ingest_failure` answers a failed ingest.
pub(crate) async fn ingest_checked<S, E>(
    engine: &crate::deltaglider::DynEngine,
    bucket: &str,
    source: S,
    plan: crate::deltaglider::ingest::IngestPlan,
    headers: &HeaderMap,
    trailers: impl FnOnce() -> Option<HeaderMap>,
    ingest_failure: impl FnOnce(crate::deltaglider::ingest::IngestError<E>) -> S3Error,
) -> Result<crate::deltaglider::ingest::IngestedBody, S3Error>
where
    S: futures::Stream<Item = Result<bytes::Bytes, E>> + Unpin,
{
    use futures::StreamExt as _;
    let checksum_plan = ChecksumPlan::from_headers(headers);
    let mut sums = (!checksum_plan.is_empty()).then(|| checksum_plan.hasher());
    let observed = source.inspect(|chunk| {
        if let (Ok(chunk), Some(sums)) = (chunk, sums.as_mut()) {
            sums.update(chunk);
        }
    });
    let body = crate::deltaglider::ingest::ingest(engine, bucket, observed, plan)
        .await
        .map_err(ingest_failure)?;
    verify_ingested(headers, trailers().as_ref(), sums, &body).await?;
    Ok(body)
}

/// THE check of an ingested body against the client's checksum, if any:
/// the digest from `sums` (the hasher of the [`ChecksumPlan`] that watched
/// the body arrive), else computed again over the body ([`digest_of`]: an
/// algorithm that only a trailer named).
async fn verify_ingested(
    headers: &HeaderMap,
    trailers: Option<&HeaderMap>,
    sums: Option<s3s::checksum::ChecksumHasher>,
    body: &crate::deltaglider::ingest::IngestedBody,
) -> Result<(), crate::api::S3Error> {
    let Some((algorithm, expected)) = expected_checksum(headers, trailers)? else {
        return Ok(());
    };
    let planned = sums
        .map(|h| h.finalize())
        .and_then(|done| computed_digest(algorithm, &done));
    let digest = match planned {
        Some(digest) => digest,
        None => digest_of(algorithm, body).await.map_err(|e| {
            crate::api::S3Error::InternalError(format!("checksum of the body: {e}"))
        })?,
    };
    verify_digest(algorithm, &expected, &digest)?;
    Ok(())
}

/// The check of a body in memory against the client's checksum, if any.
#[cfg(test)]
pub(crate) fn verify_body_checksum(
    headers: &HeaderMap,
    trailers: Option<&HeaderMap>,
    body: &[u8],
) -> Result<(), ChecksumError> {
    match expected_checksum(headers, trailers)? {
        Some((algorithm, expected)) => verify_checksum(algorithm, &expected, body),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ChecksumAlgorithm::*;

    /// Known digests of `b"123456789"` (the CRC check input) and of the
    /// empty body, base64 as S3 sends them. CRC check values: CRC-32
    /// cbf43926, CRC-32C e3069283, CRC-64/NVME ae8b14860a799888.
    const VECTORS: &[(ChecksumAlgorithm, &[u8], &str)] = &[
        (Crc32, b"123456789", "y/Q5Jg=="),
        (Crc32c, b"123456789", "4waSgw=="),
        (Crc64Nvme, b"123456789", "rosUhgp5mIg="),
        (Sha1, b"123456789", "98O8HYCOBHMq32eZZczDTKeuNEE="),
        (
            Sha256,
            b"123456789",
            "FeKw08M4keuw8e9gnsQZQgwg4yDOlMZfvIwzEkSOsiU=",
        ),
        (Crc32, b"", "AAAAAA=="),
        (Crc32c, b"", "AAAAAA=="),
        (Crc64Nvme, b"", "AAAAAAAAAAA="),
        (Sha1, b"", "2jmj7l5rSw0yVb/vlWAYkK/YBwk="),
        (Sha256, b"", "47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU="),
    ];

    #[test]
    fn known_vectors_verify() {
        for &(algorithm, body, b64) in VECTORS {
            assert_eq!(
                verify_checksum(algorithm, b64, body),
                Ok(()),
                "{algorithm:?}"
            );
        }
    }

    #[test]
    fn a_changed_body_is_a_mismatch() {
        for &(algorithm, _, b64) in VECTORS.iter().filter(|v| !v.1.is_empty()) {
            assert_eq!(
                verify_checksum(algorithm, b64, b"123456780"),
                Err(ChecksumError::Mismatch(algorithm)),
                "{algorithm:?}"
            );
        }
    }

    #[test]
    fn a_malformed_value_is_invalid() {
        for algorithm in ChecksumAlgorithm::ALL {
            for bad in [
                "",
                "not base64!",
                "dGVz",
                "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA==",
            ] {
                assert_eq!(
                    verify_checksum(algorithm, bad, b"x"),
                    Err(ChecksumError::Invalid(algorithm)),
                    "{algorithm:?} {bad}"
                );
            }
        }
    }

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (k, v) in pairs {
            map.append(*k, v.parse().unwrap());
        }
        map
    }

    #[test]
    fn the_checksum_comes_from_a_header_or_a_trailer() {
        let h = headers(&[("x-amz-checksum-crc32", "y/Q5Jg==")]);
        assert_eq!(verify_body_checksum(&h, None, b"123456789"), Ok(()));
        assert_eq!(
            verify_body_checksum(&h, None, b"12345678"),
            Err(ChecksumError::Mismatch(Crc32))
        );

        let announced = headers(&[("x-amz-trailer", "x-amz-checksum-crc32c")]);
        let t = headers(&[("x-amz-checksum-crc32c", "4waSgw==")]);
        assert_eq!(
            verify_body_checksum(&announced, Some(&t), b"123456789"),
            Ok(())
        );
        assert_eq!(
            verify_body_checksum(&announced, Some(&t), b"x"),
            Err(ChecksumError::Mismatch(Crc32c))
        );
    }

    #[test]
    fn no_checksum_passes() {
        assert_eq!(verify_body_checksum(&HeaderMap::new(), None, b"x"), Ok(()));
        let t = headers(&[("x-amz-meta-foo", "bar")]);
        let unrelated = headers(&[
            ("x-amz-checksum-algorithm", "CRC32"),
            ("x-amz-checksum-type", "FULL_OBJECT"),
            ("x-amz-trailer", "x-amz-meta-foo"),
        ]);
        assert_eq!(verify_body_checksum(&unrelated, Some(&t), b"x"), Ok(()));
    }

    #[test]
    fn two_checksums_are_refused() {
        let h = headers(&[
            ("x-amz-checksum-crc32", "y/Q5Jg=="),
            ("x-amz-checksum-crc32c", "4waSgw=="),
        ]);
        assert_eq!(
            verify_body_checksum(&h, None, b"123456789"),
            Err(ChecksumError::Multiple)
        );
        let h = headers(&[("x-amz-checksum-crc32", "y/Q5Jg==")]);
        let t = headers(&[("x-amz-checksum-crc32", "y/Q5Jg==")]);
        assert_eq!(
            verify_body_checksum(&h, Some(&t), b"123456789"),
            Err(ChecksumError::Multiple)
        );
    }

    #[test]
    fn an_announced_trailer_must_arrive() {
        let h = headers(&[("x-amz-trailer", "x-amz-checksum-crc64nvme")]);
        assert_eq!(
            verify_body_checksum(&h, None, b"x"),
            Err(ChecksumError::MissingTrailer(Crc64Nvme))
        );
        assert_eq!(
            verify_body_checksum(&h, Some(&HeaderMap::new()), b"x"),
            Err(ChecksumError::MissingTrailer(Crc64Nvme))
        );
    }

    #[test]
    fn errors_carry_the_s3_codes() {
        for (err, code) in [
            (ChecksumError::Invalid(Crc32), "InvalidRequest"),
            (ChecksumError::Multiple, "InvalidRequest"),
            (ChecksumError::MissingTrailer(Crc32), "InvalidRequest"),
            (ChecksumError::Mismatch(Crc32), "BadDigest"),
        ] {
            assert_eq!(S3Error::from(err).code(), code);
        }
    }

    /// The plan collects the algorithm of a checksum header, of a trailer
    /// announced in `x-amz-trailer`, and of `x-amz-sdk-checksum-algorithm`;
    /// anything else plans nothing.
    #[test]
    fn the_plan_comes_from_the_three_headers() {
        let plan = |pairs: &[(&'static str, &str)]| ChecksumPlan::from_headers(&headers(pairs));
        assert!(plan(&[]).is_empty());
        assert_eq!(
            plan(&[("x-amz-checksum-sha1", "x")]),
            ChecksumPlan::only(Sha1)
        );
        assert_eq!(
            plan(&[("x-amz-trailer", "x-amz-checksum-crc64nvme")]),
            ChecksumPlan::only(Crc64Nvme)
        );
        assert_eq!(
            plan(&[("x-amz-sdk-checksum-algorithm", "crc32c")]),
            ChecksumPlan::only(Crc32c)
        );
        let all = plan(&[
            ("x-amz-checksum-crc32", "x"),
            ("x-amz-trailer", "x-amz-meta-a, x-amz-checksum-sha256"),
            ("x-amz-sdk-checksum-algorithm", "SHA1"),
        ]);
        for a in [Crc32, Sha256, Sha1] {
            assert!(all.contains(a), "{a:?}");
        }
        assert!(!all.contains(Crc32c) && !all.contains(Crc64Nvme));
        assert!(plan(&[
            ("x-amz-trailer", "x-amz-meta-a"),
            ("x-amz-sdk-checksum-algorithm", "MD5"),
            ("x-amz-checksum-algorithm", "CRC32"),
        ])
        .is_empty());
    }

    /// One incremental hasher of every algorithm, fed in pieces, gives
    /// the known digests.
    #[test]
    fn the_incremental_hasher_gives_the_known_digests() {
        let mut plan = ChecksumPlan::default();
        for a in ChecksumAlgorithm::ALL {
            plan.add(a);
        }
        for body in [&b"123456789"[..], b""] {
            let mut hasher = plan.hasher();
            for piece in body.chunks(2) {
                hasher.update(piece);
            }
            let sums = hasher.finalize();
            for &(algorithm, _, b64) in VECTORS.iter().filter(|v| v.1 == body) {
                let digest = computed_digest(algorithm, &sums).unwrap();
                assert_eq!(
                    verify_digest(algorithm, b64, &digest),
                    Ok(()),
                    "{algorithm:?}"
                );
            }
        }
        // Not planned: no digest.
        let mut only = ChecksumPlan::only(Crc32).hasher();
        only.update(b"x");
        assert_eq!(computed_digest(Sha256, &only.finalize()), None);
    }

    #[test]
    fn verify_digest_judges_the_value_and_its_form() {
        for &(algorithm, body, b64) in VECTORS {
            let digest = algorithm.digest(body);
            assert_eq!(verify_digest(algorithm, b64, &digest), Ok(()));
            let mut wrong = digest.clone();
            wrong[0] ^= 1;
            assert_eq!(
                verify_digest(algorithm, b64, &wrong),
                Err(ChecksumError::Mismatch(algorithm))
            );
            assert_eq!(
                verify_digest(algorithm, "not base64!", &digest),
                Err(ChecksumError::Invalid(algorithm))
            );
        }
    }

    /// The header checks that need no body: a well-formed value or a
    /// trailer still to come pass; two checksums or a malformed one fail.
    #[test]
    fn checksum_headers_are_judged_before_the_body() {
        assert_eq!(precheck_headers(&headers(&[])), Ok(()));
        assert_eq!(
            precheck_headers(&headers(&[("x-amz-checksum-crc32", "NhCmhg==")])),
            Ok(())
        );
        assert_eq!(
            precheck_headers(&headers(&[("x-amz-trailer", "x-amz-checksum-crc32")])),
            Ok(()),
            "the trailer arrives after the body"
        );
        assert_eq!(
            precheck_headers(&headers(&[("x-amz-checksum-crc32", "dGVzdA==AA")])),
            Err(ChecksumError::Invalid(Crc32))
        );
        assert_eq!(
            precheck_headers(&headers(&[
                ("x-amz-checksum-crc32", "NhCmhg=="),
                ("x-amz-checksum-sha1", "98O8HYCOBHMq32eZZczDTKeuNEE="),
            ])),
            Err(ChecksumError::Multiple)
        );
    }

    /// The late re-hash gives the same digest over a memory body and over
    /// a spool file.
    #[tokio::test]
    async fn digest_of_reads_memory_and_spool_bodies() {
        use crate::deltaglider::ingest::IngestedBody;
        let tmp = tempfile::tempdir().unwrap();
        let pool =
            crate::deltaglider::spool::SpoolDir::new(tmp.path().to_path_buf(), 64 << 20).unwrap();
        for &(algorithm, body, b64) in VECTORS {
            let memory = IngestedBody::hashed_from_bytes(bytes::Bytes::from_static(body));
            let spooled =
                IngestedBody::spooled_for_test(&pool, bytes::Bytes::from_static(body)).await;
            for b in [&memory, &spooled] {
                let digest = digest_of(algorithm, b).await.unwrap();
                assert_eq!(
                    verify_digest(algorithm, b64, &digest),
                    Ok(()),
                    "{algorithm:?}"
                );
            }
        }
    }
}
