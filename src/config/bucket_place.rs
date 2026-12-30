// SPDX-License-Identifier: BUSL-1.1

//! THE answer to "which backend holds bucket X": the config when it fixes
//! the bucket's storage ([`Config::bucket_storage`]), else the router, the
//! same resolver that sends the bucket's requests. Every question about a
//! bucket's encryption, re-encrypt target or migrate source takes a
//! [`BucketPlace`]; its constructors are the only ways to get one.
//!
//! Written exemption: the backend-health gates (`coordination::health::gated_backend`,
//! the S3 concurrency slots in `api/s3_router.rs`) answer from memory on
//! every request and fall back to the config's default route. They only
//! decide availability and fail open by design. The config-time CAS gate
//! (`coordination::capability::client_writable_s3_backends`) and
//! `Config::coordination_backend` read the config's route too.

use super::Config;
use crate::storage::{BucketHolder, BucketListing, StorageBackend};

/// Where a bucket's objects are, as the proxy serves them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BucketPlace {
    bucket: String,
    at: At,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum At {
    /// The config fixes the storage: backend and real bucket.
    Fixed { backend: String, real: String },
    /// The router found the bucket on this backend.
    Held(String),
}

impl BucketPlace {
    /// The place that `cfg` fixes for `bucket` (its `backend:` route, or the
    /// only backend). `None`: the router decides, or the route names an
    /// undefined backend.
    pub fn fixed(cfg: &Config, bucket: &str) -> Option<Self> {
        let name = bucket.to_ascii_lowercase();
        let (backend, real) = cfg.bucket_storage(&name)?;
        cfg.backend_by_name(&backend)?;
        Some(Self {
            bucket: name,
            at: At::Fixed { backend, real },
        })
    }

    /// The place of a row of the router's listing
    /// ([`StorageBackend::list_bucket_origins`]): fixed when `cfg` fixes
    /// it, else the backend the listing found it on.
    pub fn listed(cfg: &Config, row: &BucketListing) -> Option<Self> {
        Self::fixed(cfg, &row.name).or_else(|| {
            let backend = row.backend_name.as_deref()?;
            cfg.backend_by_name(backend)?;
            Some(Self {
                bucket: row.name.to_ascii_lowercase(),
                at: At::Held(backend.to_string()),
            })
        })
    }

    /// A place resolved earlier and stored with a job (a migrate's source
    /// backend). `None` when `cfg` no longer defines that backend.
    pub(crate) fn recorded(cfg: &Config, bucket: &str, backend: &str) -> Option<Self> {
        cfg.backend_by_name(backend)?;
        Some(Self {
            bucket: bucket.to_ascii_lowercase(),
            at: At::Held(backend.to_string()),
        })
    }

    /// The place of a bucket that a create puts where the router creates
    /// it: its route, else the default backend.
    pub(crate) fn new_bucket(cfg: &Config, bucket: &str) -> Option<Self> {
        Self::fixed(cfg, bucket)
            .or_else(|| Self::recorded(cfg, bucket, &cfg.default_backend_name()))
    }

    /// THE resolution: [`Self::fixed`], else a HeadBucket round of the
    /// router sent now ([`StorageBackend::bucket_holder`]). `Err` when no
    /// backend holds the bucket, a backend did not answer, or the answer
    /// names a backend that `cfg` does not define. Never the default by
    /// fallback.
    pub async fn resolve<S: StorageBackend + ?Sized>(
        storage: &S,
        cfg: &Config,
        bucket: &str,
    ) -> Result<Self, String> {
        let name = bucket.to_ascii_lowercase();
        if let Some(place) = Self::fixed(cfg, &name) {
            return Ok(place);
        }
        let holder = match seam_answer(&name) {
            Some(h) => h,
            None => storage.bucket_holder(&name).await,
        };
        let backend = match holder {
            BucketHolder::Backend(b) => b,
            BucketHolder::Single => cfg.default_backend_name(),
            BucketHolder::Absent => {
                return Err(format!("bucket '{bucket}' is on no backend"));
            }
            BucketHolder::Undetermined => {
                return Err(format!(
                    "the backend that holds bucket '{bucket}' could not be determined (a backend \
                     did not answer)"
                ));
            }
        };
        Self::recorded(cfg, &name, &backend).ok_or_else(|| {
            format!("bucket '{bucket}' is on backend '{backend}', which the config does not define")
        })
    }

    /// The virtual bucket name (lowercase).
    pub fn bucket(&self) -> &str {
        &self.bucket
    }

    /// The backend that holds the bucket.
    pub fn backend(&self) -> &str {
        match &self.at {
            At::Fixed { backend, .. } | At::Held(backend) => backend,
        }
    }

    /// The bucket's name on its backend (an `alias`, else the bucket).
    pub fn real_bucket(&self) -> &str {
        match &self.at {
            At::Fixed { real, .. } => real,
            At::Held(_) => &self.bucket,
        }
    }

    /// The config fixes this place (no router answer was needed).
    pub fn is_fixed(&self) -> bool {
        matches!(self.at, At::Fixed { .. })
    }
}

/// The `DGP_TEST_PLACE_FILE` answer for `bucket`, if any (debug builds).
fn seam_answer(bucket: &str) -> Option<BucketHolder> {
    let path = super::test_seams::test_seams().place_file.as_ref()?;
    let text = std::fs::read_to_string(path).ok()?;
    text.lines().find_map(|line| {
        let (b, backend) = line.trim().split_once('=')?;
        (b == bucket).then(|| match backend {
            "?" => BucketHolder::Undetermined,
            "-" => BucketHolder::Absent,
            other => BucketHolder::Backend(other.to_string()),
        })
    })
}
