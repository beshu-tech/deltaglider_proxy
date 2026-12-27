// SPDX-License-Identifier: BUSL-1.1

//! Bucket operations (delegate to storage).

use super::delete::ReferenceHint;
use super::*;

impl<S: StorageBackend + 'static> DeltaGliderEngine<S> {
    // === Bucket operations (delegate to storage) ===

    /// Make durable every object write that the storage deferred
    /// (`storage::with_deferred_fsync`).
    pub async fn flush_pending(&self) -> Result<(), EngineError> {
        Ok(self.storage.flush_pending().await?)
    }

    /// Create a real bucket on the storage backend.
    pub async fn create_bucket(&self, bucket: &str) -> Result<(), EngineError> {
        Ok(self.storage.create_bucket(bucket).await?)
    }

    /// Delete a real bucket on the storage backend (must be empty).
    ///
    /// An orphan reference.bin (its deltas are gone, but a delete was cut
    /// before its reclaim) is invisible to clients, so it must not keep the
    /// bucket. Each one goes through the reclaim of a delete: it takes the
    /// deltaspace lock (and the cross-instance lock), checks again that the
    /// reference is alone, and only then deletes it. A PUT in flight holds
    /// that lock while it encodes against the reference, so the reclaim
    /// waits for it, finds its delta, and keeps the reference; the storage
    /// then answers BucketNotEmpty. The storage never deletes a reference
    /// on its own.
    pub async fn delete_bucket(
        &self,
        admitted: &crate::maintenance::gate::Admitted,
        bucket: &str,
        counted: &crate::maintenance::gate::Counted,
    ) -> Result<(), EngineError> {
        admitted.check(bucket, crate::maintenance::gate::WriteKind::FreesSpace);
        for prefix in self.storage.list_reference_prefixes(bucket, "").await? {
            match self
                .reclaim_empty_deltaspace(bucket, &prefix, ReferenceHint::Present, counted)
                .await
            {
                Ok(()) => {}
                Err(e) if e.is_not_found() => {}
                Err(e) => return Err(e),
            }
        }
        Ok(self.storage.delete_bucket(bucket).await?)
    }

    /// List all real buckets from the storage backend.
    pub async fn list_buckets(&self) -> Result<Vec<String>, EngineError> {
        Ok(self.storage.list_buckets().await?)
    }

    /// ListBuckets asked of every backend now (`/_/ready`), never from a cached roster: each
    /// backend answers for itself, under its own deadline.
    pub async fn probe_backends_live(
        &self,
        per_backend: std::time::Duration,
    ) -> Vec<crate::storage::LiveAnswer> {
        self.storage.probe_backends_live(per_backend).await
    }

    /// ListBuckets asked of every backend now; an error when any one fails.
    pub async fn list_buckets_complete(&self) -> Result<Vec<String>, EngineError> {
        Ok(self.storage.list_buckets_complete().await?)
    }

    /// List all real buckets with their creation dates.
    pub async fn list_buckets_with_dates(
        &self,
    ) -> Result<Vec<(String, chrono::DateTime<chrono::Utc>)>, EngineError> {
        Ok(self.storage.list_buckets_with_dates().await?)
    }

    /// List buckets with optional backend-origin metadata.
    pub async fn list_bucket_origins(
        &self,
    ) -> Result<Vec<crate::storage::BucketListing>, EngineError> {
        Ok(self.storage.list_bucket_origins().await?)
    }

    /// Check if a real bucket exists on the storage backend.
    pub async fn head_bucket(&self, bucket: &str) -> Result<bool, EngineError> {
        Ok(self.storage.head_bucket(bucket).await?)
    }

    /// Write the node's record that this proxy encrypts `bucket`, after proof (`why`).
    /// Never fails: a failed write is logged and the next proof retries it.
    pub async fn note_encrypts(&self, bucket: &str, why: &'static str) {
        use crate::storage::encrypting::conversion::ConversionOp;
        if let Err(e) = self
            .storage
            .conversion(bucket, ConversionOp::NoteEncrypts { why })
            .await
        {
            tracing::warn!("encryption: the record that '{bucket}' encrypts was not noted: {e}");
        }
    }

    /// Does the node's own record (jobs DB, out of a storage writer's reach) say this
    /// proxy encrypted `bucket`? `Err`: it could not answer; never read it as "no".
    pub async fn encrypts_recorded(&self, bucket: &str) -> Result<bool, String> {
        use crate::storage::encrypting::conversion::{ConversionOp, ConversionReply};
        match self
            .storage
            .conversion(bucket, ConversionOp::Encrypts)
            .await
        {
            Ok(ConversionReply::Encrypts(answer)) => answer,
            Ok(other) => Err(format!("the backend answered {other:?}, not the record")),
            Err(e) => Err(e.to_string()),
        }
    }
}
