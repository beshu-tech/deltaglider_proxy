// SPDX-License-Identifier: BUSL-1.1

//! THE prediction of the operation s3s runs for a request: its routing
//! (s3s 0.17 `ops/generated/router.rs` and the `x-id` lookup of
//! `ops/generated/oir.rs`), on the target decoded as s3s decodes it. The
//! admin trace asks it which operation a request becomes; the contract test
//! (`api::s3s_contract_tests`) checks it against the operation that s3s
//! names at its access hook for every request it records.
//!
//! A `multipart/form-data` POST is out of scope: the router serves it with
//! the form handler or refuses it, so it never reaches s3s.

use axum::http::{HeaderMap, Method};

use crate::api::request_target::RequestTarget;

/// What s3s makes of a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum S3Op {
    /// The operation s3s runs, by its s3s name (`GetObject`, ...).
    Op(&'static str),
    /// s3s finds no operation: `501 NotImplemented`.
    Unknown,
    /// An `x-id` that is repeated, unknown or of another request shape:
    /// `400 InvalidRequest`.
    BadOperationId,
}

impl S3Op {
    /// The operation name, when s3s runs one.
    pub fn name(self) -> Option<&'static str> {
        match self {
            Self::Op(name) => Some(name),
            Self::Unknown | Self::BadOperationId => None,
        }
    }
}

/// Pure: s3s's own path classification (`s3s::path::parse_path_style`, as
/// `prepare` runs it with our config: AWS names, no slash normalization):
/// `(status, code)` of a path s3s refuses before it checks the signature.
pub fn path_refusal(target: &RequestTarget) -> Option<(u16, &'static str)> {
    use s3s::path::ParseS3PathError as E;
    match s3s::path::parse_path_style(&target.path) {
        Ok(_) => None,
        Err(E::InvalidBucketName) => Some((400, "InvalidBucketName")),
        Err(E::KeyTooLong) => Some((400, "KeyTooLongError")),
        Err(_) => Some((400, "InvalidURI")),
    }
}

/// The path shape of s3s (`s3s::path::S3Path`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    Root,
    Bucket,
    Object,
}

fn shape(target: &RequestTarget) -> Shape {
    if target.path == "/" {
        Shape::Root
    } else if target.bucket_only().is_some() {
        Shape::Bucket
    } else {
        Shape::Object
    }
}

/// One routing table of s3s: the bits each query name sets, the operations
/// by bit, and the answer when no bit is kept.
struct Table {
    keys: &'static [(&'static str, u64)],
    ops: &'static [&'static str],
    default: Option<&'static str>,
}

impl Table {
    fn key_bits(&self, target: &RequestTarget) -> u64 {
        target.query.iter().fold(0, |v, (k, _)| {
            v | self
                .keys
                .iter()
                .find(|(name, _)| name == k)
                .map_or(0, |(_, bits)| *bits)
        })
    }

    fn pick(&self, act: u64) -> S3Op {
        if act != 0 {
            S3Op::Op(self.ops[act.trailing_zeros() as usize])
        } else {
            self.default.map_or(S3Op::Unknown, S3Op::Op)
        }
    }

    /// Every operation of this request shape (the `x-id` lookup set).
    fn names(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.ops.iter().copied().chain(self.default)
    }
}

/// All ones when `cond`, else zero (s3s `u64::from(cond).wrapping_neg()`).
fn sel(cond: bool) -> u64 {
    u64::from(cond).wrapping_neg()
}

/// The one value of query name `name`, `None` when absent or repeated (s3s `get_unique`).
fn unique<'a>(target: &'a RequestTarget, name: &str) -> Option<&'a str> {
    let mut values = target.query.iter().filter(|(k, _)| k == name);
    let (_, v) = values.next()?;
    values.next().is_none().then_some(v.as_str())
}

const GET_BUCKET: Table = Table {
    keys: &[
        ("abac", 1 << 5),
        ("accelerate", 1 << 6),
        ("acl", 1 << 7),
        ("analytics", 1 | 1 << 26),
        ("cors", 1 << 8),
        ("encryption", 1 << 9),
        ("id", 1 << 33),
        ("intelligent-tiering", 1 << 1 | 1 << 27),
        ("inventory", 1 << 2 | 1 << 28),
        ("lifecycle", 1 << 10),
        ("location", 1 << 11),
        ("logging", 1 << 12),
        ("metadataConfiguration", 1 << 13),
        ("metadataTable", 1 << 14),
        ("metrics", 1 << 3 | 1 << 29),
        ("notification", 1 << 15),
        ("object-lock", 1 << 24),
        ("ownershipControls", 1 << 16),
        ("policy", 1 << 17),
        ("policyStatus", 1 << 18),
        ("publicAccessBlock", 1 << 25),
        ("replication", 1 << 19),
        ("requestPayment", 1 << 20),
        ("session", 1 << 4),
        ("tagging", 1 << 21),
        ("uploads", 1 << 30),
        ("versioning", 1 << 22),
        ("versions", 1 << 31),
        ("website", 1 << 23),
    ],
    ops: &[
        "GetBucketAnalyticsConfiguration",
        "GetBucketIntelligentTieringConfiguration",
        "GetBucketInventoryConfiguration",
        "GetBucketMetricsConfiguration",
        "CreateSession",
        "GetBucketAbac",
        "GetBucketAccelerateConfiguration",
        "GetBucketAcl",
        "GetBucketCors",
        "GetBucketEncryption",
        "GetBucketLifecycleConfiguration",
        "GetBucketLocation",
        "GetBucketLogging",
        "GetBucketMetadataConfiguration",
        "GetBucketMetadataTableConfiguration",
        "GetBucketNotificationConfiguration",
        "GetBucketOwnershipControls",
        "GetBucketPolicy",
        "GetBucketPolicyStatus",
        "GetBucketReplication",
        "GetBucketRequestPayment",
        "GetBucketTagging",
        "GetBucketVersioning",
        "GetBucketWebsite",
        "GetObjectLockConfiguration",
        "GetPublicAccessBlock",
        "ListBucketAnalyticsConfigurations",
        "ListBucketIntelligentTieringConfigurations",
        "ListBucketInventoryConfigurations",
        "ListBucketMetricsConfigurations",
        "ListMultipartUploads",
        "ListObjectVersions",
        "ListObjectsV2",
    ],
    default: Some("ListObjects"),
};

const GET_OBJECT: Table = Table {
    keys: &[
        ("acl", 1 << 2),
        ("annotation", 1 | 1 << 7),
        ("annotationName", 1 << 9),
        ("attributes", 1 << 1),
        ("legal-hold", 1 << 3),
        ("retention", 1 << 4),
        ("tagging", 1 << 5),
        ("torrent", 1 << 6),
        ("uploadId", 1 << 8),
    ],
    ops: &[
        "GetObjectAnnotation",
        "GetObjectAttributes",
        "GetObjectAcl",
        "GetObjectLegalHold",
        "GetObjectRetention",
        "GetObjectTagging",
        "GetObjectTorrent",
        "ListObjectAnnotations",
        "ListParts",
    ],
    default: Some("GetObject"),
};

const GET_ROOT: Table = Table {
    keys: &[],
    ops: &["ListDirectoryBuckets"],
    default: Some("ListBuckets"),
};

const HEAD_BUCKET: Table = Table {
    keys: &[],
    ops: &[],
    default: Some("HeadBucket"),
};

const HEAD_OBJECT: Table = Table {
    keys: &[],
    ops: &[],
    default: Some("HeadObject"),
};

const POST_BUCKET: Table = Table {
    keys: &[
        ("delete", 1 << 2),
        ("metadataConfiguration", 1),
        ("metadataTable", 1 << 1),
    ],
    ops: &[
        "CreateBucketMetadataConfiguration",
        "CreateBucketMetadataTableConfiguration",
        "DeleteObjects",
        "WriteGetObjectResponse",
    ],
    default: None,
};

const POST_OBJECT: Table = Table {
    keys: &[
        ("restore", 1 << 2),
        ("select", 1 | 1 << 4),
        ("uploadId", 1 << 3),
        ("uploads", 1 << 1),
    ],
    ops: &[
        "SelectObjectContent",
        "CreateMultipartUpload",
        "RestoreObject",
        "CompleteMultipartUpload",
    ],
    default: None,
};

const PUT_BUCKET: Table = Table {
    keys: &[
        ("abac", 1 << 4),
        ("accelerate", 1 << 5),
        ("acl", 1 << 6),
        ("analytics", 1),
        ("cors", 1 << 7),
        ("encryption", 1 << 8),
        ("intelligent-tiering", 1 << 1),
        ("inventory", 1 << 2),
        ("lifecycle", 1 << 9),
        ("logging", 1 << 10),
        ("metadataAnnotationTable", 1 << 21),
        ("metadataInventoryTable", 1 << 22),
        ("metadataJournalTable", 1 << 23),
        ("metrics", 1 << 3),
        ("notification", 1 << 11),
        ("object-lock", 1 << 19),
        ("ownershipControls", 1 << 12),
        ("policy", 1 << 13),
        ("publicAccessBlock", 1 << 20),
        ("replication", 1 << 14),
        ("requestPayment", 1 << 15),
        ("tagging", 1 << 16),
        ("versioning", 1 << 17),
        ("website", 1 << 18),
    ],
    ops: &[
        "PutBucketAnalyticsConfiguration",
        "PutBucketIntelligentTieringConfiguration",
        "PutBucketInventoryConfiguration",
        "PutBucketMetricsConfiguration",
        "PutBucketAbac",
        "PutBucketAccelerateConfiguration",
        "PutBucketAcl",
        "PutBucketCors",
        "PutBucketEncryption",
        "PutBucketLifecycleConfiguration",
        "PutBucketLogging",
        "PutBucketNotificationConfiguration",
        "PutBucketOwnershipControls",
        "PutBucketPolicy",
        "PutBucketReplication",
        "PutBucketRequestPayment",
        "PutBucketTagging",
        "PutBucketVersioning",
        "PutBucketWebsite",
        "PutObjectLockConfiguration",
        "PutPublicAccessBlock",
        "UpdateBucketMetadataAnnotationTableConfiguration",
        "UpdateBucketMetadataInventoryTableConfiguration",
        "UpdateBucketMetadataJournalTableConfiguration",
    ],
    default: Some("CreateBucket"),
};

const PUT_OBJECT: Table = Table {
    keys: &[
        ("acl", 1 << 2),
        ("annotation", 1),
        ("encryption", 1 << 6),
        ("legal-hold", 1 << 3),
        ("partNumber", 1 << 7 | 1 << 8 | 1 << 10),
        ("renameObject", 1 << 1),
        ("retention", 1 << 4),
        ("tagging", 1 << 5),
        ("uploadId", 1 << 7 | 1 << 8 | 1 << 11),
    ],
    ops: &[
        "PutObjectAnnotation",
        "RenameObject",
        "PutObjectAcl",
        "PutObjectLegalHold",
        "PutObjectRetention",
        "PutObjectTagging",
        "UpdateObjectEncryption",
        "UploadPartCopy",
        "UploadPart",
        "CopyObject",
    ],
    default: Some("PutObject"),
};

const DELETE_BUCKET: Table = Table {
    keys: &[
        ("analytics", 1),
        ("cors", 1 << 4),
        ("encryption", 1 << 5),
        ("intelligent-tiering", 1 << 1),
        ("inventory", 1 << 2),
        ("lifecycle", 1 << 6),
        ("metadataConfiguration", 1 << 7),
        ("metadataTable", 1 << 8),
        ("metrics", 1 << 3),
        ("ownershipControls", 1 << 9),
        ("policy", 1 << 10),
        ("publicAccessBlock", 1 << 14),
        ("replication", 1 << 11),
        ("tagging", 1 << 12),
        ("website", 1 << 13),
    ],
    ops: &[
        "DeleteBucketAnalyticsConfiguration",
        "DeleteBucketIntelligentTieringConfiguration",
        "DeleteBucketInventoryConfiguration",
        "DeleteBucketMetricsConfiguration",
        "DeleteBucketCors",
        "DeleteBucketEncryption",
        "DeleteBucketLifecycle",
        "DeleteBucketMetadataConfiguration",
        "DeleteBucketMetadataTableConfiguration",
        "DeleteBucketOwnershipControls",
        "DeleteBucketPolicy",
        "DeleteBucketReplication",
        "DeleteBucketTagging",
        "DeleteBucketWebsite",
        "DeletePublicAccessBlock",
    ],
    default: Some("DeleteBucket"),
};

const DELETE_OBJECT: Table = Table {
    keys: &[("annotation", 1), ("tagging", 1 << 1), ("uploadId", 1 << 2)],
    ops: &[
        "DeleteObjectAnnotation",
        "DeleteObjectTagging",
        "AbortMultipartUpload",
    ],
    default: Some("DeleteObject"),
};

/// The table of a (method, shape), or `None` when s3s has none.
fn table(method: &Method, shape: Shape) -> Option<&'static Table> {
    Some(match (method.as_str(), shape) {
        ("HEAD", Shape::Bucket) => &HEAD_BUCKET,
        ("HEAD", Shape::Object) => &HEAD_OBJECT,
        ("GET", Shape::Root) => &GET_ROOT,
        ("GET", Shape::Bucket) => &GET_BUCKET,
        ("GET", Shape::Object) => &GET_OBJECT,
        ("POST", Shape::Bucket) => &POST_BUCKET,
        ("POST", Shape::Object) => &POST_OBJECT,
        ("PUT", Shape::Bucket) => &PUT_BUCKET,
        ("PUT", Shape::Object) => &PUT_OBJECT,
        ("DELETE", Shape::Bucket) => &DELETE_BUCKET,
        ("DELETE", Shape::Object) => &DELETE_OBJECT,
        _ => return None,
    })
}

/// Pure: the operation s3s runs for `method` on `target` with `headers`.
pub fn s3_op(method: &Method, target: &RequestTarget, headers: &HeaderMap) -> S3Op {
    let shape = shape(target);
    let table = table(method, shape);
    // `x-id` names the operation when it is there (s3s `resolve_oir`).
    let mut ids = target.query.iter().filter(|(k, _)| k == "x-id");
    if let Some((_, id)) = ids.next() {
        if ids.next().is_some() {
            return S3Op::BadOperationId;
        }
        return table
            .and_then(|t| t.names().find(|name| name == id))
            .map_or(S3Op::BadOperationId, S3Op::Op);
    }
    let Some(t) = table else {
        return S3Op::Unknown;
    };
    let v_key = t.key_bits(target);
    let has = |name: &str| headers.contains_key(name);
    let act = match (method.as_str(), shape) {
        ("GET", Shape::Root) => u64::from(unique(target, "x-id") == Some("ListDirectoryBuckets")),
        ("GET", Shape::Bucket) => {
            let v0 = v_key
                | if unique(target, "list-type") == Some("2") {
                    1 << 32
                } else {
                    0
                };
            v0 & ((0x3C00000F & sel(v0 & 1 << 33 != 0)) ^ 0x1FFFFFFF0)
        }
        ("GET", Shape::Object) => v_key & ((0x81 & sel(v_key & 1 << 9 != 0)) ^ 0x1FE),
        ("POST", Shape::Bucket) => {
            let mut v_hdr = 0;
            if has("x-amz-request-route") {
                v_hdr |= 1 << 3 | 1 << 4;
            }
            if has("x-amz-request-token") {
                v_hdr |= 1 << 3 | 1 << 5;
            }
            let v0 = v_key | v_hdr;
            let both = 1 << 4 | 1 << 5;
            v0 & ((0x8 & sel(v0 & both == both)) ^ 0x7)
        }
        ("POST", Shape::Object) => {
            let v_pat = if unique(target, "select-type") == Some("2") {
                1 | 1 << 5
            } else {
                0
            };
            let v0 = v_key | v_pat;
            let both = 1 << 4 | 1 << 5;
            v0 & ((0x1 & sel(v0 & both == both)) ^ 0xE)
        }
        ("PUT", Shape::Bucket) => v_key & (u64::MAX >> (64 - 24)),
        ("PUT", Shape::Object) => {
            let v_hdr = if has("x-amz-copy-source") {
                1 << 7 | 1 << 9 | 1 << 12
            } else {
                0
            };
            let v0 = v_key | v_hdr;
            let part = 1 << 10 | 1 << 11;
            let v1 = (0x180 & sel(v0 & part == part)) ^ 0x27F;
            let v2 = (0x80 & sel(v0 & 1 << 12 != 0)) ^ 0x37F;
            v0 & v1 & v2
        }
        ("DELETE", Shape::Bucket) => v_key & (u64::MAX >> (64 - 15)),
        ("DELETE", Shape::Object) => v_key & (u64::MAX >> (64 - 3)),
        _ => 0,
    };
    t.pick(act)
}

/// Every query name a routing table reads, for the contract test.
#[cfg(test)]
pub(crate) fn routing_query_names() -> std::collections::BTreeSet<&'static str> {
    [
        &GET_BUCKET,
        &GET_OBJECT,
        &POST_BUCKET,
        &POST_OBJECT,
        &PUT_BUCKET,
        &PUT_OBJECT,
        &DELETE_BUCKET,
        &DELETE_OBJECT,
    ]
    .iter()
    .flat_map(|t| t.keys.iter().map(|(name, _)| *name))
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op(method: &str, path: &str, query: &str, headers: &[(&str, &str)]) -> S3Op {
        let target = RequestTarget::parse(path, Some(query)).unwrap();
        let mut h = HeaderMap::new();
        for (k, v) in headers {
            h.insert(
                axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                v.parse().unwrap(),
            );
        }
        s3_op(&method.parse().unwrap(), &target, &h)
    }

    /// The operations the request path decides on, by hand.
    #[test]
    fn named_cases() {
        let cases = [
            ("GET", "/b/k", "", "GetObject"),
            ("HEAD", "/b/k", "", "HeadObject"),
            ("HEAD", "/b", "", "HeadBucket"),
            ("GET", "/b", "", "ListObjects"),
            ("GET", "/b/", "prefix=a/", "ListObjects"),
            ("GET", "/b", "list-type=2", "ListObjectsV2"),
            ("GET", "/b", "list-type=2&list-type=2", "ListObjects"),
            ("GET", "/b", "location", "GetBucketLocation"),
            ("GET", "/b", "versions", "ListObjectVersions"),
            ("GET", "/b", "acl", "GetBucketAcl"),
            ("GET", "/b", "uploads", "ListMultipartUploads"),
            (
                "GET",
                "/b",
                "analytics",
                "ListBucketAnalyticsConfigurations",
            ),
            (
                "GET",
                "/b",
                "analytics&id=x",
                "GetBucketAnalyticsConfiguration",
            ),
            ("GET", "/b", "id=x&list-type=2", "ListObjectsV2"),
            ("GET", "/b/k", "acl", "GetObjectAcl"),
            ("GET", "/b/k", "uploadId=1", "ListParts"),
            ("GET", "/b//", "", "GetObject"),
            ("GET", "/", "", "ListBuckets"),
            ("PUT", "/b", "", "CreateBucket"),
            ("PUT", "/b/k", "", "PutObject"),
            ("PUT", "/b/k", "partNumber=1&uploadId=u", "UploadPart"),
            ("DELETE", "/b/k", "", "DeleteObject"),
            ("DELETE", "/b", "", "DeleteBucket"),
            ("POST", "/b", "delete", "DeleteObjects"),
            ("POST", "/b/k", "uploads", "CreateMultipartUpload"),
            ("POST", "/b/k", "uploadId=u", "CompleteMultipartUpload"),
            ("GET", "/b/k", "x-id=GetObject&acl", "GetObject"),
            ("GET", "/b", "x-id=ListObjectsV2", "ListObjectsV2"),
        ];
        for (m, p, q, want) in cases {
            assert_eq!(op(m, p, q, &[]), S3Op::Op(want), "{m} {p}?{q}");
        }
        assert_eq!(
            op("PUT", "/b/k", "", &[("x-amz-copy-source", "a/b")]),
            S3Op::Op("CopyObject")
        );
        assert_eq!(
            op(
                "PUT",
                "/b/k",
                "partNumber=1&uploadId=u",
                &[("x-amz-copy-source", "a/b")]
            ),
            S3Op::Op("UploadPartCopy")
        );
        for (m, p, q) in [
            ("HEAD", "/", ""),
            ("POST", "/b", ""),
            ("POST", "/b/k", ""),
            ("PUT", "/", ""),
            ("PATCH", "/b/k", ""),
        ] {
            assert_eq!(op(m, p, q, &[]), S3Op::Unknown, "{m} {p}?{q}");
        }
        for (m, p, q) in [
            ("GET", "/b/k", "x-id=GetObject&x-id=GetObject"),
            ("GET", "/b/k", "x-id=ListObjects"),
            ("HEAD", "/", "x-id=HeadBucket"),
        ] {
            assert_eq!(op(m, p, q, &[]), S3Op::BadOperationId, "{m} {p}?{q}");
        }
    }
}
