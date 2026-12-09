// SPDX-License-Identifier: BUSL-1.1

use super::{hold_check, HoldCheck};
use crate::coordination::claim::{plan_renew, ClaimBody, ClaimRead, RenewAction, TakeAction};
use crate::coordination::reference_lock::{plan_lock_acquire, RefLock};
use crate::coordination::s3_lease::{plan_acquire_read, Lease};
use proptest::prelude::*;
use std::fmt::Debug;
use std::time::Duration;

/// One namespace of [`crate::coordination::claim::Claim`] objects: its body
/// and its take policy. The protocol under both is the same.
trait Namespace {
    type Body: ClaimBody + Clone + Debug;
    fn body(id: &Identity, owner: String, epoch: u64, expires_at: i64, ttl: i64) -> Self::Body;
    fn plan_take(seen: &ClaimRead<Self::Body>, now: i64, owner: &str, id: &Identity) -> TakeAction;
}

/// Who a client is: clients 0 and 1 share a node id (twins).
struct Identity {
    node: String,
    boot: String,
    previous_boot: Option<String>,
}

/// The reference lock: no reclaim.
struct LockNs;

impl Namespace for LockNs {
    type Body = RefLock;
    fn body(id: &Identity, owner: String, epoch: u64, expires_at: i64, ttl: i64) -> RefLock {
        RefLock {
            owner,
            node_id: id.node.clone(),
            epoch,
            expires_at,
            ttl_secs: Some(ttl),
        }
    }
    fn plan_take(seen: &ClaimRead<RefLock>, now: i64, owner: &str, _: &Identity) -> TakeAction {
        plan_lock_acquire(seen, now, owner)
    }
}

/// The lease: a rebooted node reclaims its previous process's live lease.
struct LeaseNs;

impl Namespace for LeaseNs {
    type Body = Lease;
    fn body(id: &Identity, owner: String, epoch: u64, expires_at: i64, ttl: i64) -> Lease {
        Lease {
            owner,
            node_id: id.node.clone(),
            epoch,
            expires_at,
            boot_id: id.boot.clone(),
            ttl_secs: Some(ttl),
        }
    }
    fn plan_take(seen: &ClaimRead<Lease>, now: i64, owner: &str, id: &Identity) -> TakeAction {
        plan_acquire_read(seen, now, owner, &id.node, id.previous_boot.as_deref())
    }
}

const CLIENTS: usize = 3;

#[derive(Debug, Clone)]
enum Op {
    /// First step of an acquire / renew by client `c`. An acquire writes
    /// first (create-only PUT) and reads only when that PUT finds a lock
    /// object; a renew reads.
    Read(usize),
    /// Conditional-write step of what `c` read for.
    Write(usize),
    /// A commit attempt by `c`: the guard writes only when it trusts.
    Commit(usize),
    /// Drop `c`'s guard (starts a release).
    Drop(usize),
    /// Server time moves on.
    Tick(i64),
    /// `c`'s process dies (its hold is abandoned, not released) and starts
    /// again with a new boot id; the previous one is its old id.
    Reboot(usize),
}

#[derive(Debug, Clone)]
struct Stored<B> {
    lock: B,
    etag: u64,
    written_at: i64,
}

#[derive(Debug, Clone, PartialEq)]
enum Step {
    Acquire,
    Renew,
    /// Release by the read-then-delete path (no kept ETag).
    Release,
    /// Release by `DELETE If-Match` on the kept ETag of our last write.
    ReleaseKept(u64),
}

#[derive(Debug, Clone)]
struct Client<B> {
    /// Holding (guard alive): time of the last confirmed read.
    confirmed_at: Option<i64>,
    lost: bool,
    /// A read awaiting its write: (step, what it saw, when).
    in_flight: Option<(Step, Option<Stored<B>>, i64)>,
    owner_seq: u64,
    boot_seq: u64,
    /// The ETag of this client's last successful write of the lock.
    kept: Option<u64>,
}

impl<B> Default for Client<B> {
    fn default() -> Self {
        Self {
            confirmed_at: None,
            lost: false,
            in_flight: None,
            owner_seq: 0,
            boot_seq: 0,
            kept: None,
        }
    }
}

struct World<N: Namespace> {
    ttl: i64,
    now: i64,
    obj: Option<Stored<N::Body>>,
    etags: u64,
    clients: Vec<Client<N::Body>>,
}

impl<N: Namespace> World<N> {
    fn new(ttl: i64) -> Self {
        Self {
            ttl,
            now: 1_000,
            obj: None,
            etags: 0,
            clients: (0..CLIENTS).map(|_| Client::default()).collect(),
        }
    }

    fn owner(&self, c: usize) -> String {
        format!("c{c}-{}", self.clients[c].owner_seq)
    }

    fn identity(&self, c: usize) -> Identity {
        let seq = self.clients[c].boot_seq;
        Identity {
            node: if c < 2 {
                "twin".into()
            } else {
                format!("n{c}")
            },
            boot: format!("c{c}-boot{seq}"),
            previous_boot: seq.checked_sub(1).map(|p| format!("c{c}-boot{p}")),
        }
    }

    fn observed(&self, seen: &Option<Stored<N::Body>>) -> ClaimRead<N::Body> {
        match seen {
            None => ClaimRead::Absent,
            Some(s) => {
                let mut body = s.lock.clone();
                // Expiry by server age, as `Claim::read` re-bases it.
                body.set_expires_at(s.written_at + self.ttl);
                ClaimRead::Valid {
                    body,
                    etag: s.etag.to_string(),
                }
            }
        }
    }

    fn put(&mut self, c: usize, owner: String, epoch: u64) -> u64 {
        self.etags += 1;
        let body = N::body(
            &self.identity(c),
            owner,
            epoch,
            self.now + self.ttl,
            self.ttl,
        );
        self.obj = Some(Stored {
            lock: body,
            etag: self.etags,
            written_at: self.now,
        });
        self.etags
    }

    fn etag_is(&self, etag: &str) -> bool {
        self.obj.as_ref().map(|s| s.etag.to_string()).as_deref() == Some(etag)
    }

    fn renew_interval(&self) -> Duration {
        Duration::from_millis(self.ttl as u64 * 1000 / 4)
    }

    fn trusts(&self, c: usize) -> bool {
        let cl = &self.clients[c];
        match cl.confirmed_at {
            Some(at) => {
                let age = Duration::from_secs((self.now - at).max(0) as u64);
                hold_check(cl.lost, age, self.renew_interval()) == HoldCheck::Trust
            }
            None => false,
        }
    }

    fn apply(&mut self, op: Op) {
        match op {
            Op::Tick(dt) => self.now += dt,
            Op::Reboot(c) => {
                let cl = &mut self.clients[c];
                *cl = Client {
                    owner_seq: cl.owner_seq + 1,
                    boot_seq: cl.boot_seq + 1,
                    ..Client::default()
                };
            }
            Op::Read(c) => {
                let cl = &self.clients[c];
                if cl.in_flight.is_some() {
                    return; // one renew at a time (the guard's `renewing`)
                }
                let step = match (cl.confirmed_at, cl.lost) {
                    (None, _) => Step::Acquire,
                    (Some(_), false) => Step::Renew,
                    (Some(_), true) => return,
                };
                if step == Step::Acquire && self.obj.is_none() {
                    // Write first: the create-only PUT finds no object.
                    let owner = self.owner(c);
                    let etag = self.put(c, owner, 1);
                    let cl = &mut self.clients[c];
                    cl.confirmed_at = Some(self.now);
                    cl.lost = false;
                    cl.kept = Some(etag);
                    return;
                }
                // The create answered 412 (or a renew): read the lock.
                self.clients[c].in_flight = Some((step, self.obj.clone(), self.now));
            }
            Op::Write(c) => {
                let Some((step, seen, read_at)) = self.clients[c].in_flight.take() else {
                    return;
                };
                let owner = self.owner(c);
                let observed = self.observed(&seen);
                match step {
                    Step::Acquire => {
                        let id = self.identity(c);
                        let won = match N::plan_take(&observed, read_at, &owner, &id) {
                            TakeAction::Blocked => None,
                            // Our own live lock (a write whose response was
                            // lost): held as it is, by its ETag.
                            TakeAction::Adopt { etag } if self.etag_is(&etag) => etag.parse().ok(),
                            TakeAction::Adopt { .. } => None,
                            TakeAction::Create if self.obj.is_none() => Some(self.put(c, owner, 1)),
                            TakeAction::Create => None,
                            TakeAction::Steal { etag, next_epoch } if self.etag_is(&etag) => {
                                Some(self.put(c, owner, next_epoch))
                            }
                            TakeAction::Steal { .. } => None,
                        };
                        if let Some(etag) = won {
                            self.clients[c].confirmed_at = Some(read_at);
                            self.clients[c].lost = false;
                            self.clients[c].kept = Some(etag);
                        }
                    }
                    Step::Renew => match plan_renew(observed.valid(), read_at, &owner) {
                        RenewAction::Renew { etag, epoch } if self.etag_is(&etag) => {
                            let etag = self.put(c, owner, epoch);
                            self.clients[c].confirmed_at = Some(read_at);
                            self.clients[c].kept = Some(etag);
                        }
                        _ => {
                            // "Lost" only when the lock truly is not ours
                            // (no false loss from a racing renew).
                            let ours_and_live = self.obj.as_ref().is_some_and(|s| {
                                s.lock.owner() == owner && s.written_at + self.ttl >= read_at
                            }) && seen.as_ref().map(|s| s.etag)
                                == self.obj.as_ref().map(|s| s.etag);
                            assert!(!ours_and_live, "renew reported a live lock as lost");
                            self.clients[c].lost = true;
                            // A renew PUT that lost drops the kept ETag.
                            if matches!(
                                plan_renew(observed.valid(), read_at, &owner),
                                RenewAction::Renew { .. }
                            ) {
                                self.clients[c].kept = None;
                            }
                        }
                    },
                    Step::ReleaseKept(etag) => {
                        // DELETE If-Match: removes only our own last write.
                        if self.etag_is(&etag.to_string()) {
                            self.obj = None;
                        }
                    }
                    Step::Release => {
                        if let Some(s) = &seen {
                            if s.lock.owner() == owner && self.etag_is(&s.etag.to_string()) {
                                self.obj = None;
                            }
                        }
                    }
                }
            }
            Op::Commit(c) => {
                if self.trusts(c) {
                    // While c trusts its hold, nobody else may.
                    for other in 0..CLIENTS {
                        assert!(
                            other == c || !self.trusts(other),
                            "clients {c} and {other} both trust the lock at t={}",
                            self.now
                        );
                    }
                    // And the server still names c the owner.
                    let owner = self.owner(c);
                    assert_eq!(
                        self.obj.as_ref().map(|s| s.lock.owner().to_string()),
                        Some(owner),
                        "client {c} commits without owning the lock"
                    );
                }
            }
            Op::Drop(c) => {
                // The guard lets a renew in flight finish first.
                if self.clients[c].confirmed_at.is_none() || self.clients[c].in_flight.is_some() {
                    return;
                }
                // The guard stops the heartbeat, then releases: a DELETE
                // If-Match on the kept ETag, or (none kept) a fresh read and
                // an owner-scoped delete (next Write).
                let seen = self.obj.clone();
                let cl = &mut self.clients[c];
                cl.confirmed_at = None;
                cl.lost = false;
                let step = match cl.kept.take() {
                    Some(etag) => Step::ReleaseKept(etag),
                    None => Step::Release,
                };
                cl.in_flight = Some((step, seen, self.now));
            }
        }
    }
}

fn op(ttl: i64) -> impl Strategy<Value = Op> {
    let c = 0..CLIENTS;
    prop_oneof![
        3 => c.clone().prop_map(Op::Read),
        3 => c.clone().prop_map(Op::Write),
        3 => c.clone().prop_map(Op::Commit),
        1 => c.clone().prop_map(Op::Drop),
        1 => c.prop_map(Op::Reboot),
        2 => (0..=ttl / 2).prop_map(Op::Tick),
    ]
}

fn run<N: Namespace>(ttl: i64, ops: Vec<Op>) {
    let mut w = World::<N>::new(ttl);
    for op in ops {
        // A released client's next hold uses a fresh owner token.
        if let Op::Read(c) = &op {
            if w.clients[*c].confirmed_at.is_none() && w.clients[*c].in_flight.is_none() {
                w.clients[*c].owner_seq += 1;
            }
        }
        w.apply(op);
        for c in 0..CLIENTS {
            w.apply(Op::Commit(c));
        }
    }
}

fn ops() -> impl Strategy<Value = (i64, Vec<Op>)> {
    (4i64..=120).prop_flat_map(|ttl| (Just(ttl), proptest::collection::vec(op(ttl), 0..120)))
}

proptest! {
    #[test]
    fn at_most_one_client_trusts_the_lock((ttl, ops) in ops()) {
        run::<LockNs>(ttl, ops);
    }

    #[test]
    fn at_most_one_client_trusts_the_lease((ttl, ops) in ops()) {
        run::<LeaseNs>(ttl, ops);
    }
}
