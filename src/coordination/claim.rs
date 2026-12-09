// SPDX-License-Identifier: BUSL-1.1

//! [`Claim`] — THE coordination-object protocol under [`super::S3Lease`] and
//! [`super::S3ReferenceLock`]: a JSON object with an owner and a TTL in the
//! coordination bucket.
//!
//! - Take: a create-only PUT (`If-None-Match: *`) first; only its 412 reads
//!   the object, and [`plan_take`] decides: adopt our own live write (a PUT
//!   whose response was lost), steal an expired, reclaimable or corrupt
//!   object with `If-Match`, or stay blocked.
//! - Renew: read, [`plan_renew`] (ours and live), `If-Match` PUT.
//! - Release: `DELETE If-Match` on the kept ETag of our last write, only on
//!   a bucket whose CAS probe proved conditional DELETE; else read first and
//!   delete only our own live object.
//! - Expiry is judged by the S3 server clock (`server_clock`); a body
//!   without `ttl_secs` is judged by the caller's TTL on the same clock.
//!
//! A free hold costs 2 requests (PUT + DELETE). The POLICIES stay in their
//! types: the lease's `boot_id` reclaim and retrying renew, the lock's wait
//! loop, request deadline, renew-conflict judgement and fence.

use super::if_match::{ConditionalProfile, IfMatchRequest, ProfileCell};
use super::lease::LeaseError;
use aws_sdk_s3::primitives::ByteStream;
use aws_sdk_s3::Client;
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::future::Future;
use std::time::Duration;

/// The fields of a claim body that the protocol reads. The body's own
/// serde shape is its wire format and stays with its type.
pub trait ClaimBody: Serialize + DeserializeOwned {
    fn owner(&self) -> &str;
    fn epoch(&self) -> u64;
    /// On a read: re-based onto the reader's clock (see `Claim::read`).
    fn expires_at(&self) -> i64;
    fn set_expires_at(&mut self, at: i64);
    fn ttl_secs(&self) -> Option<i64>;
}

/// What a read of a claim key found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimRead<B> {
    Absent,
    /// An object whose body does not parse: not a claim anybody holds.
    Corrupt {
        etag: String,
    },
    Valid {
        body: B,
        etag: String,
    },
}

impl<B> ClaimRead<B> {
    pub fn valid(&self) -> Option<(&B, &str)> {
        match self {
            ClaimRead::Valid { body, etag } => Some((body, etag.as_str())),
            _ => None,
        }
    }
}

/// What a take should do given the CURRENT object.
#[derive(Debug, PartialEq, Eq)]
pub enum TakeAction {
    /// No object exists → create with `If-None-Match:*`.
    Create,
    /// Expired, reclaimable or corrupt → replace with `If-Match(etag)`,
    /// carrying `next_epoch`. (A create-if-absent on an existing key 412s
    /// on every pass: a corrupt body wedged the key forever.)
    Steal { etag: String, next_epoch: u64 },
    /// A live object of this same owner: a write of ours whose response
    /// was lost (the SDK retry of the PUT answered 412 against it). We
    /// hold it; `etag` is its current ETag.
    Adopt { etag: String },
    /// A live object of another owner → not this pass.
    Blocked,
}

/// Pure take decision over a parsed object. Stealable when EXPIRED
/// (`expires_at < now`, STRICT — the exact-expiry instant is never both
/// live and stealable) or when the policy's `reclaimable` says so.
pub fn plan_take_valid<B: ClaimBody>(
    current: Option<(&B, &str)>,
    now: i64,
    owner: &str,
    reclaimable: impl Fn(&B) -> bool,
) -> TakeAction {
    match current {
        None => TakeAction::Create,
        Some((body, etag)) if body.owner() == owner && body.expires_at() >= now => {
            TakeAction::Adopt {
                etag: etag.to_string(),
            }
        }
        Some((body, etag)) if body.expires_at() < now || reclaimable(body) => TakeAction::Steal {
            etag: etag.to_string(),
            next_epoch: body.epoch().saturating_add(1),
        },
        Some(_) => TakeAction::Blocked,
    }
}

/// [`plan_take_valid`] over a raw read: a corrupt body is replaced (epoch 1).
pub fn plan_take<B: ClaimBody>(
    current: &ClaimRead<B>,
    now: i64,
    owner: &str,
    reclaimable: impl Fn(&B) -> bool,
) -> TakeAction {
    match current {
        ClaimRead::Corrupt { etag } => TakeAction::Steal {
            etag: etag.clone(),
            next_epoch: 1,
        },
        other => plan_take_valid(other.valid(), now, owner, reclaimable),
    }
}

/// What a renew should do given the current object and the renewer.
#[derive(Debug, PartialEq, Eq)]
pub enum RenewAction {
    /// This owner still holds a live object → extend with `If-Match(etag)`.
    Renew { etag: String, epoch: u64 },
    /// Gone, corrupt, another owner's, or lapsed (`expires_at < now`) →
    /// stop; never resurrect an object a peer may have stolen.
    Lost,
}

/// Pure renew decision (`>= now`, non-strict: tiles with the strict steal).
pub fn plan_renew<B: ClaimBody>(current: Option<(&B, &str)>, now: i64, owner: &str) -> RenewAction {
    match current {
        Some((body, etag)) if body.owner() == owner && body.expires_at() >= now => {
            RenewAction::Renew {
                etag: etag.to_string(),
                epoch: body.epoch(),
            }
        }
        _ => RenewAction::Lost,
    }
}

/// The outcome of one renew round (`Claim::renew_once`).
#[derive(Debug, PartialEq, Eq)]
pub enum RenewStep {
    Written,
    Lost,
    /// The `If-Match` PUT on `sent_etag` answered 412.
    Conflict {
        sent_etag: String,
    },
}

/// One namespace of claim objects in a coordination bucket.
pub struct Claim {
    pub(super) client: Client,
    pub(super) bucket: String,
    /// The ETag of each object this process wrote last: the release
    /// deletes on it without reading the object first.
    kept: super::cas::KeptEtags,
    /// What the CAS probe proved about the bucket (the `If-Match` dialect
    /// and whether DELETE enforces `If-Match`; only then may a release
    /// delete by its kept ETag with no read). Shared with every other
    /// coordination writer. While it is unknown, a write fails closed.
    profile: ProfileCell,
    /// Deadline of one request; `None` = the client's own timeouts.
    request_timeout: Option<Duration>,
    /// A release with no kept ETag and no proven profile sends nothing
    /// (nothing of ours was written) instead of reading first.
    quiet_unproven_release: bool,
    /// `lease` or `lock`, for error messages.
    noun: &'static str,
}

impl Claim {
    pub(super) fn new(client: Client, bucket: String, noun: &'static str) -> Self {
        Self {
            client,
            bucket,
            kept: Default::default(),
            profile: Default::default(),
            request_timeout: None,
            quiet_unproven_release: false,
            noun,
        }
    }

    pub(super) fn with_request_timeout(mut self, limit: Duration) -> Self {
        self.request_timeout = Some(limit);
        self
    }

    pub(super) fn with_quiet_unproven_release(mut self) -> Self {
        self.quiet_unproven_release = true;
        self
    }

    /// Set what the CAS probe found about `If-Match` on DELETE.
    pub(super) fn with_conditional_delete(mut self, enforced: bool) -> Self {
        let mut profile = self.profile.get().unwrap_or_default();
        profile.conditional_delete = enforced;
        self.profile = ProfileCell::with(profile);
        self
    }

    pub(super) fn with_profile(mut self, profile: ConditionalProfile) -> Self {
        self.profile = ProfileCell::with(profile);
        self
    }

    pub(super) fn with_profile_cell(mut self, cell: ProfileCell) -> Self {
        self.profile = cell;
        self
    }

    /// Run one request under the request deadline, if any.
    async fn bounded<T>(
        &self,
        fut: impl Future<Output = Result<T, LeaseError>>,
    ) -> Result<T, LeaseError> {
        let Some(limit) = self.request_timeout else {
            return fut.await;
        };
        tokio::time::timeout(limit, fut).await.unwrap_or_else(|_| {
            Err(LeaseError::Backend(format!(
                "the coordination bucket '{}' did not answer a {} request within {}s",
                self.bucket,
                self.noun,
                limit.as_secs()
            )))
        })
    }

    /// Read the object + its ETag. The body's `expires_at` comes back
    /// re-based onto the caller's clock `now` from the server-clock age
    /// (`server_clock::effective_expires_at`; `node_ttl_secs` judges a body
    /// without `ttl_secs`), so the planners compare like with like.
    pub(super) async fn read<B: ClaimBody>(
        &self,
        key: &str,
        now: i64,
        node_ttl_secs: i64,
    ) -> Result<ClaimRead<B>, LeaseError> {
        self.bounded(async {
            match super::server_clock::get_with_server_age(&self.client, &self.bucket, key).await {
                Ok((out, age)) => {
                    let etag = out.e_tag().map(str::to_string).unwrap_or_default();
                    let bytes = out
                        .body
                        .collect()
                        .await
                        .map_err(|e| LeaseError::Backend(format!("{} body read: {e}", self.noun)))?
                        .into_bytes();
                    Ok(match serde_json::from_slice::<B>(&bytes) {
                        Ok(mut body) => {
                            let at = super::server_clock::effective_expires_at(
                                body.expires_at(),
                                body.ttl_secs(),
                                node_ttl_secs,
                                age,
                                now,
                            );
                            body.set_expires_at(at);
                            ClaimRead::Valid { body, etag }
                        }
                        Err(_) => ClaimRead::Corrupt { etag },
                    })
                }
                Err(e) => {
                    if super::cas::is_object_absent(&super::cas::sdk_error_signal(&*e)) {
                        Ok(ClaimRead::Absent)
                    } else {
                        Err(LeaseError::Backend(format!("{e:?}")))
                    }
                }
            }
        })
        .await
    }

    /// PUT `body` with a precondition: `None` → `If-None-Match:*`
    /// (create-only); `Some(etag)` → `If-Match(etag)`. `Ok(true)` = written,
    /// `Ok(false)` = a 412 (a peer won). Keeps the written ETag for the
    /// release (drops it on a loss or an error).
    pub(super) async fn put(
        &self,
        key: &str,
        owner: &str,
        body: &impl Serialize,
        precondition: Option<&str>,
    ) -> Result<bool, LeaseError> {
        let profile = self
            .profile
            .proven()
            .map_err(|e| LeaseError::Backend(e.to_string()))?;
        let bytes = ByteStream::from(serde_json::to_vec(body).unwrap_or_default());
        let outcome = self
            .bounded(async {
                super::cas::conditional_put_etag(
                    &self.client,
                    &self.bucket,
                    key,
                    bytes,
                    precondition,
                    profile.if_match,
                )
                .await
                .map_err(LeaseError::Backend)
            })
            .await;
        self.kept.note(key, owner, &outcome);
        outcome.map(|written| written.is_some())
    }

    /// Hold `etag` as our own write (an adopted object, a confirmed renew).
    pub(super) fn keep(&self, key: &str, owner: &str, etag: String) {
        self.kept.note(key, owner, &Ok::<_, ()>(Some(etag)));
    }

    /// One take: create first; on its 412 read and act on [`plan_take`].
    /// `fresh(epoch)` is the body this owner writes.
    pub(super) async fn try_take<B: ClaimBody>(
        &self,
        key: &str,
        owner: &str,
        now: i64,
        node_ttl_secs: i64,
        fresh: impl Fn(u64) -> B,
        reclaimable: impl Fn(&B) -> bool,
    ) -> Result<bool, LeaseError> {
        // Write first: a free claim costs this one create-only PUT.
        if self.put(key, owner, &fresh(1), None).await? {
            return Ok(true);
        }
        let current = self.read::<B>(key, now, node_ttl_secs).await?;
        match plan_take(&current, now, owner, reclaimable) {
            TakeAction::Blocked => Ok(false),
            TakeAction::Adopt { etag } => {
                self.keep(key, owner, etag);
                Ok(true)
            }
            TakeAction::Create => self.put(key, owner, &fresh(1), None).await,
            TakeAction::Steal { etag, next_epoch } => {
                self.put(key, owner, &fresh(next_epoch), Some(&etag)).await
            }
        }
    }

    /// One renew round: read, [`plan_renew`], `If-Match` PUT of
    /// `renewed(epoch)`. The policy decides what a conflict means.
    pub(super) async fn renew_once<B: ClaimBody>(
        &self,
        key: &str,
        owner: &str,
        now: i64,
        node_ttl_secs: i64,
        renewed: impl Fn(u64) -> B,
    ) -> Result<RenewStep, LeaseError> {
        let current = self.read::<B>(key, now, node_ttl_secs).await?;
        let RenewAction::Renew { etag, epoch } = plan_renew(current.valid(), now, owner) else {
            return Ok(RenewStep::Lost);
        };
        Ok(
            if self.put(key, owner, &renewed(epoch), Some(&etag)).await? {
                RenewStep::Written
            } else {
                RenewStep::Conflict { sent_etag: etag }
            },
        )
    }

    /// Owner-scoped release: never clobbers an object a peer stole after
    /// our hold lapsed. Best-effort: the TTL backstops a failed release.
    pub(super) async fn release<B: ClaimBody>(
        &self,
        key: &str,
        owner: &str,
        node_ttl_secs: i64,
    ) -> Result<(), LeaseError> {
        // Our last write: delete it only while it is still that write (a
        // 412 = stolen). No read, but only where DELETE enforces it.
        let kept = self.kept.take(key, owner);
        if self.quiet_unproven_release && kept.is_none() && self.profile.get().is_none() {
            return Ok(());
        }
        // A claim is held only after a write that needed a proven profile.
        let profile = self.profile.get().unwrap_or_default();
        if let Some(etag) = kept.filter(|_| profile.conditional_delete) {
            let delete = super::cas::delete_if_match(
                &self.client,
                &self.bucket,
                key,
                &etag,
                profile.if_match,
            );
            let _ = self
                .bounded(async {
                    delete.await;
                    Ok(())
                })
                .await;
            return Ok(());
        }
        // No kept ETag, or a bucket that may ignore `If-Match` on DELETE:
        // read first, delete only our own LIVE object (see
        // `cas::read_first_release_may_delete`).
        let now = crate::event_outbox::current_unix_seconds();
        if let ClaimRead::Valid { body, etag } = self.read::<B>(key, now, node_ttl_secs).await? {
            if super::cas::read_first_release_may_delete(
                body.owner(),
                body.expires_at(),
                owner,
                now,
            ) {
                let delete = self
                    .client
                    .delete_object()
                    .bucket(&self.bucket)
                    .key(key)
                    .if_match_etag(&etag, profile.if_match)
                    .send();
                let _ = self.bounded(async { Ok(delete.await) }).await;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
    struct Body {
        owner: String,
        epoch: u64,
        expires_at: i64,
    }

    impl ClaimBody for Body {
        fn owner(&self) -> &str {
            &self.owner
        }
        fn epoch(&self) -> u64 {
            self.epoch
        }
        fn expires_at(&self) -> i64 {
            self.expires_at
        }
        fn set_expires_at(&mut self, at: i64) {
            self.expires_at = at;
        }
        fn ttl_secs(&self) -> Option<i64> {
            None
        }
    }

    fn body(owner: &str, epoch: u64, expires_at: i64) -> Body {
        Body {
            owner: owner.into(),
            epoch,
            expires_at,
        }
    }

    /// The take truth table, for any reclaim policy.
    #[test]
    fn take_truth_table() {
        let never = |_: &Body| false;
        let always = |_: &Body| true;
        assert_eq!(
            plan_take::<Body>(&ClaimRead::Absent, 100, "me", never),
            TakeAction::Create
        );
        let live = body("peer", 5, 100);
        assert_eq!(
            plan_take_valid(Some((&live, "e")), 100, "me", never),
            TakeAction::Blocked
        );
        assert_eq!(
            plan_take_valid(Some((&live, "e")), 100, "me", always),
            TakeAction::Steal {
                etag: "e".into(),
                next_epoch: 6
            }
        );
        assert_eq!(
            plan_take_valid(Some((&live, "e")), 101, "me", never),
            TakeAction::Steal {
                etag: "e".into(),
                next_epoch: 6
            }
        );
        // Our own live write is adopted, even where reclaim would steal.
        assert_eq!(
            plan_take_valid(Some((&live, "e")), 100, "peer", always),
            TakeAction::Adopt { etag: "e".into() }
        );
        assert_eq!(
            plan_take::<Body>(&ClaimRead::Corrupt { etag: "j".into() }, 100, "me", never),
            TakeAction::Steal {
                etag: "j".into(),
                next_epoch: 1
            }
        );
    }

    #[test]
    fn renew_truth_table() {
        let mine = body("me", 7, 100);
        assert_eq!(
            plan_renew(Some((&mine, "e")), 100, "me"),
            RenewAction::Renew {
                etag: "e".into(),
                epoch: 7
            }
        );
        assert_eq!(plan_renew(Some((&mine, "e")), 101, "me"), RenewAction::Lost);
        assert_eq!(plan_renew(Some((&mine, "e")), 100, "x"), RenewAction::Lost);
        assert_eq!(plan_renew::<Body>(None, 100, "me"), RenewAction::Lost);
    }
}
