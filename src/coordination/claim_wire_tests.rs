// SPDX-License-Identifier: BUSL-1.1

//! Wire characterization of the lease and the reference lock: the exact
//! requests (method, key, conditional headers, body bytes) and results of
//! each protocol step. A mixed-version cluster reads these bodies, so a
//! change here is a protocol change, never a refactor.

use super::if_match::{ConditionalProfile, ProfileCell};
use super::lease::{CoordinationLease, LeaseSubsystem};
use super::reference_lock::{ReferenceLock, S3ReferenceLock};
use super::s3_lease::S3Lease;
use super::test_s3::{lossy_client, Lossy};
use super::BootIds;

// Ahead of the wall clock: a read-first release judges by the real now.
const NOW: i64 = 4_000_000_000;
const LEASE_KEY: &str = "_dgp/leases/replication/r.json";

fn profile(conditional_delete: bool) -> ConditionalProfile {
    ConditionalProfile {
        conditional_delete,
        ..Default::default()
    }
}

fn lease(lossy: &Lossy, conditional_delete: bool) -> S3Lease {
    S3Lease::with_boot(
        lossy_client(lossy),
        "coord".into(),
        "nodeA".into(),
        BootIds {
            current: "boot-2".into(),
            previous: Some("boot-1".into()),
        },
    )
    .with_profile(profile(conditional_delete))
}

fn lock(lossy: &Lossy, conditional_delete: bool) -> S3ReferenceLock {
    S3ReferenceLock::new(lossy_client(lossy), "coord".into(), "nodeA".into())
        .with_tunables(120, 30)
        .with_profile(profile(conditional_delete))
}

fn seed(lossy: &Lossy, key: &str, body: &str, etag: &str) {
    lossy
        .objects
        .lock()
        .unwrap()
        .insert(key.into(), (body.as_bytes().to_vec(), etag.into()));
}

/// The requests since the last call, then forget them.
fn wire(lossy: &Lossy) -> Vec<String> {
    std::mem::take(&mut *lossy.wire.lock().unwrap())
}

#[tokio::test]
async fn lease_free_hold_renew_and_release() {
    let lossy = Lossy::default();
    let l = lease(&lossy, true);
    let sub = LeaseSubsystem::Replication;
    assert!(l.try_acquire(sub, "r", "o1", NOW, 300).await.unwrap());
    l.renew(sub, "r", "o1", NOW + 10, 300).await.unwrap();
    l.release(sub, "r", "o1").await.unwrap();
    assert_eq!(
        wire(&lossy),
        [
            r#"PUT _dgp/leases/replication/r.json if-none-match=* content-type=application/json body={"owner":"o1","node_id":"nodeA","epoch":1,"expires_at":4000000300,"boot_id":"boot-2","ttl_secs":300}"#,
            r#"GET _dgp/leases/replication/r.json"#,
            r#"PUT _dgp/leases/replication/r.json if-match="e1" content-type=application/json body={"owner":"o1","node_id":"nodeA","epoch":1,"expires_at":4000000310,"boot_id":"boot-2","ttl_secs":300}"#,
            r#"DELETE _dgp/leases/replication/r.json if-match="e2""#,
        ]
    );
}

#[tokio::test]
async fn lease_contention_steal_reclaim_and_corrupt() {
    let lossy = Lossy::default();
    let l = lease(&lossy, true);
    let sub = LeaseSubsystem::Replication;
    // A live lease of a peer blocks.
    seed(
        &lossy,
        LEASE_KEY,
        r#"{"owner":"peer","node_id":"nodeB","epoch":4,"expires_at":4000000100,"boot_id":"b","ttl_secs":300}"#,
        "\"p1\"",
    );
    assert!(!l.try_acquire(sub, "r", "o2", NOW, 300).await.unwrap());
    // An expired one is stolen with the next epoch.
    seed(
        &lossy,
        LEASE_KEY,
        r#"{"owner":"peer","node_id":"nodeB","epoch":4,"expires_at":3999999999,"boot_id":"b"}"#,
        "\"p2\"",
    );
    assert!(l.try_acquire(sub, "r", "o3", NOW, 60).await.unwrap());
    // A live one of this node's previous process is reclaimed.
    seed(
        &lossy,
        LEASE_KEY,
        r#"{"owner":"old","node_id":"nodeA","epoch":7,"expires_at":4000000100,"boot_id":"boot-1","ttl_secs":300}"#,
        "\"p3\"",
    );
    assert!(l.try_acquire(sub, "r", "o4", NOW, 300).await.unwrap());
    // A body without boot_id is corrupt and replaced (epoch 1).
    seed(
        &lossy,
        LEASE_KEY,
        r#"{"owner":"peer","node_id":"nodeB","epoch":4,"expires_at":4000000100}"#,
        "\"p4\"",
    );
    assert!(l.try_acquire(sub, "r", "o5", NOW, 300).await.unwrap());
    assert!(l.is_held(sub, "r", NOW).await.unwrap());
    assert_eq!(
        wire(&lossy),
        [
            r#"PUT _dgp/leases/replication/r.json if-none-match=* content-type=application/json body={"owner":"o2","node_id":"nodeA","epoch":1,"expires_at":4000000300,"boot_id":"boot-2","ttl_secs":300}"#,
            r#"GET _dgp/leases/replication/r.json"#,
            r#"PUT _dgp/leases/replication/r.json if-none-match=* content-type=application/json body={"owner":"o3","node_id":"nodeA","epoch":1,"expires_at":4000000060,"boot_id":"boot-2","ttl_secs":60}"#,
            r#"GET _dgp/leases/replication/r.json"#,
            r#"PUT _dgp/leases/replication/r.json if-match="p2" content-type=application/json body={"owner":"o3","node_id":"nodeA","epoch":5,"expires_at":4000000060,"boot_id":"boot-2","ttl_secs":60}"#,
            r#"PUT _dgp/leases/replication/r.json if-none-match=* content-type=application/json body={"owner":"o4","node_id":"nodeA","epoch":1,"expires_at":4000000300,"boot_id":"boot-2","ttl_secs":300}"#,
            r#"GET _dgp/leases/replication/r.json"#,
            r#"PUT _dgp/leases/replication/r.json if-match="p3" content-type=application/json body={"owner":"o4","node_id":"nodeA","epoch":8,"expires_at":4000000300,"boot_id":"boot-2","ttl_secs":300}"#,
            r#"PUT _dgp/leases/replication/r.json if-none-match=* content-type=application/json body={"owner":"o5","node_id":"nodeA","epoch":1,"expires_at":4000000300,"boot_id":"boot-2","ttl_secs":300}"#,
            r#"GET _dgp/leases/replication/r.json"#,
            r#"PUT _dgp/leases/replication/r.json if-match="p4" content-type=application/json body={"owner":"o5","node_id":"nodeA","epoch":1,"expires_at":4000000300,"boot_id":"boot-2","ttl_secs":300}"#,
            r#"GET _dgp/leases/replication/r.json"#,
        ]
    );
}

#[tokio::test]
async fn lease_renew_conflicts_and_read_first_releases() {
    let lossy = Lossy::default();
    let l = lease(&lossy, false);
    let sub = LeaseSubsystem::Replication;
    assert!(l.try_acquire(sub, "r", "o1", NOW, 300).await.unwrap());
    // A renew whose If-Match the backend refused once: re-read, PUT again.
    *lossy.refuse_if_match_puts.lock().unwrap() = 1;
    l.renew(sub, "r", "o1", NOW + 10, 300).await.unwrap();
    // A bucket that did not prove conditional DELETE: read, then delete.
    l.release(sub, "r", "o1").await.unwrap();
    // A stolen lease: the renew reads it and stops.
    seed(
        &lossy,
        LEASE_KEY,
        r#"{"owner":"peer","node_id":"nodeB","epoch":4,"expires_at":4000000100,"boot_id":"b","ttl_secs":300}"#,
        "\"p1\"",
    );
    let lost = l.renew(sub, "r", "o1", NOW, 300).await;
    assert_eq!(lost, Err(super::LeaseError::Lost));
    // Nothing of ours: the release reads and leaves the peer's lease.
    l.release(sub, "r", "o1").await.unwrap();
    // An unknown profile and no kept ETag: the lease release still reads.
    let unknown = lease(&lossy, true).with_profile_cell(ProfileCell::unknown());
    unknown.release(sub, "r", "o9").await.unwrap();
    assert_eq!(
        wire(&lossy),
        [
            r#"PUT _dgp/leases/replication/r.json if-none-match=* content-type=application/json body={"owner":"o1","node_id":"nodeA","epoch":1,"expires_at":4000000300,"boot_id":"boot-2","ttl_secs":300}"#,
            r#"GET _dgp/leases/replication/r.json"#,
            r#"PUT _dgp/leases/replication/r.json if-match="e1" content-type=application/json body={"owner":"o1","node_id":"nodeA","epoch":1,"expires_at":4000000310,"boot_id":"boot-2","ttl_secs":300}"#,
            r#"GET _dgp/leases/replication/r.json"#,
            r#"PUT _dgp/leases/replication/r.json if-match="e1" content-type=application/json body={"owner":"o1","node_id":"nodeA","epoch":1,"expires_at":4000000310,"boot_id":"boot-2","ttl_secs":300}"#,
            r#"GET _dgp/leases/replication/r.json"#,
            r#"DELETE _dgp/leases/replication/r.json if-match="e2""#,
            r#"GET _dgp/leases/replication/r.json"#,
            r#"GET _dgp/leases/replication/r.json"#,
            r#"GET _dgp/leases/replication/r.json"#,
        ]
    );
}

#[tokio::test]
async fn lock_free_hold_renew_and_release() {
    let lossy = Lossy::default();
    let k = lock(&lossy, true);
    assert!(k.try_acquire("k", "h1", NOW).await.unwrap());
    k.renew("k", "h1", NOW + 10).await.unwrap();
    k.release("k", "h1").await.unwrap();
    assert_eq!(
        wire(&lossy),
        [
            r#"PUT k if-none-match=* content-type=application/json body={"owner":"h1","node_id":"nodeA","epoch":1,"expires_at":4000000120,"ttl_secs":120}"#,
            r#"GET k"#,
            r#"PUT k if-match="e1" content-type=application/json body={"owner":"h1","node_id":"nodeA","epoch":1,"expires_at":4000000130,"ttl_secs":120}"#,
            r#"DELETE k if-match="e2""#,
        ]
    );
}

#[tokio::test]
async fn lock_contention_steal_same_node_and_corrupt() {
    let lossy = Lossy::default();
    let k = lock(&lossy, true);
    // A live lock of a peer blocks.
    seed(
        &lossy,
        "k",
        r#"{"owner":"peer","node_id":"nodeB","epoch":4,"expires_at":4000000100,"ttl_secs":120}"#,
        "\"p1\"",
    );
    assert!(!k.try_acquire("k", "h2", NOW).await.unwrap());
    // A live lock of this same node id blocks too (no self-reclaim).
    seed(
        &lossy,
        "k",
        r#"{"owner":"old","node_id":"nodeA","epoch":4,"expires_at":4000000100,"ttl_secs":120}"#,
        "\"p2\"",
    );
    assert!(!k.try_acquire("k", "h3", NOW).await.unwrap());
    // An expired one is stolen with the next epoch.
    seed(
        &lossy,
        "k",
        r#"{"owner":"peer","node_id":"nodeB","epoch":4,"expires_at":3999999999}"#,
        "\"p3\"",
    );
    assert!(k.try_acquire("k", "h4", NOW).await.unwrap());
    // A corrupt body is replaced (epoch 1).
    seed(&lossy, "k", "not json", "\"p4\"");
    assert!(k.try_acquire("k", "h5", NOW).await.unwrap());
    assert_eq!(
        wire(&lossy),
        [
            r#"PUT k if-none-match=* content-type=application/json body={"owner":"h2","node_id":"nodeA","epoch":1,"expires_at":4000000120,"ttl_secs":120}"#,
            r#"GET k"#,
            r#"PUT k if-none-match=* content-type=application/json body={"owner":"h3","node_id":"nodeA","epoch":1,"expires_at":4000000120,"ttl_secs":120}"#,
            r#"GET k"#,
            r#"PUT k if-none-match=* content-type=application/json body={"owner":"h4","node_id":"nodeA","epoch":1,"expires_at":4000000120,"ttl_secs":120}"#,
            r#"GET k"#,
            r#"PUT k if-match="p3" content-type=application/json body={"owner":"h4","node_id":"nodeA","epoch":5,"expires_at":4000000120,"ttl_secs":120}"#,
            r#"PUT k if-none-match=* content-type=application/json body={"owner":"h5","node_id":"nodeA","epoch":1,"expires_at":4000000120,"ttl_secs":120}"#,
            r#"GET k"#,
            r#"PUT k if-match="p4" content-type=application/json body={"owner":"h5","node_id":"nodeA","epoch":1,"expires_at":4000000120,"ttl_secs":120}"#,
        ]
    );
}

#[tokio::test]
async fn lock_renew_conflicts_and_read_first_releases() {
    let lossy = Lossy::default();
    let k = lock(&lossy, false);
    assert!(k.try_acquire("k", "h1", NOW).await.unwrap());
    // A renew whose If-Match the backend refused: one re-read, not extended.
    *lossy.refuse_if_match_puts.lock().unwrap() = 1;
    let refused = k.renew("k", "h1", NOW + 10).await;
    assert!(
        matches!(refused, Err(super::LeaseError::Backend(_))),
        "{refused:?}"
    );
    // A bucket that did not prove conditional DELETE: read, then delete.
    k.release("k", "h1").await.unwrap();
    // A stolen lock: the renew reads it and stops.
    seed(
        &lossy,
        "k",
        r#"{"owner":"peer","node_id":"nodeB","epoch":4,"expires_at":4000000100,"ttl_secs":120}"#,
        "\"p1\"",
    );
    assert_eq!(k.renew("k", "h1", NOW).await, Err(super::LeaseError::Lost));
    // Nothing of ours: the release reads and leaves the peer's lock.
    k.release("k", "h1").await.unwrap();
    // An unknown profile and no kept ETag: the lock release sends nothing.
    let unknown = lock(&lossy, true).with_profile_cell(ProfileCell::unknown());
    unknown.release("k", "h9").await.unwrap();
    assert_eq!(
        wire(&lossy),
        [
            r#"PUT k if-none-match=* content-type=application/json body={"owner":"h1","node_id":"nodeA","epoch":1,"expires_at":4000000120,"ttl_secs":120}"#,
            r#"GET k"#,
            r#"PUT k if-match="e1" content-type=application/json body={"owner":"h1","node_id":"nodeA","epoch":1,"expires_at":4000000130,"ttl_secs":120}"#,
            r#"GET k"#,
            r#"GET k"#,
            r#"DELETE k if-match="e1""#,
            r#"GET k"#,
            r#"GET k"#,
        ]
    );
}

/// A create whose response was lost: the SDK retry gets 412 against our
/// own write, the read finds it ours, and the release deletes it by ETag.
#[tokio::test]
async fn a_lost_create_response_is_adopted_by_both() {
    let lossy = Lossy::default();
    let l = lease(&lossy, true);
    let sub = LeaseSubsystem::Replication;
    *lossy.lose_puts.lock().unwrap() = 1;
    assert!(l.try_acquire(sub, "r", "o1", NOW, 300).await.unwrap());
    l.release(sub, "r", "o1").await.unwrap();
    let k = lock(&lossy, true);
    *lossy.lose_puts.lock().unwrap() = 1;
    assert!(k.try_acquire("k", "h1", NOW).await.unwrap());
    k.release("k", "h1").await.unwrap();
    assert_eq!(
        wire(&lossy),
        [
            r#"PUT _dgp/leases/replication/r.json if-none-match=* content-type=application/json body={"owner":"o1","node_id":"nodeA","epoch":1,"expires_at":4000000300,"boot_id":"boot-2","ttl_secs":300}"#,
            r#"PUT _dgp/leases/replication/r.json if-none-match=* content-type=application/json body={"owner":"o1","node_id":"nodeA","epoch":1,"expires_at":4000000300,"boot_id":"boot-2","ttl_secs":300}"#,
            r#"GET _dgp/leases/replication/r.json"#,
            r#"DELETE _dgp/leases/replication/r.json if-match="e1""#,
            r#"PUT k if-none-match=* content-type=application/json body={"owner":"h1","node_id":"nodeA","epoch":1,"expires_at":4000000120,"ttl_secs":120}"#,
            r#"PUT k if-none-match=* content-type=application/json body={"owner":"h1","node_id":"nodeA","epoch":1,"expires_at":4000000120,"ttl_secs":120}"#,
            r#"GET k"#,
            r#"DELETE k if-match="e2""#,
        ]
    );
}
