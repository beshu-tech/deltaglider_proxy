// SPDX-License-Identifier: BUSL-1.1

//! Per-IP rate limiter for authentication endpoints.
//!
//! Each IP gets `max_attempts` failures; a count ends only after a full
//! `window` with no failure. After the last allowed failure, the IP is locked
//! out for `lockout` duration. Expired entries are periodically cleaned up.

use dashmap::DashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Per-IP rate limiter for brute-force protection.
///
/// Additionally carries a per-**account** (subject) bucket so password
/// endpoints can be defended against distributed-IP brute force — an
/// attacker rotating IPs across a /16 botnet can chew through the
/// per-IP budget freely, but the per-account bucket caps total
/// attempts against a specific bootstrap password / AKID regardless
/// of the source IP.
///
/// The two buckets have INDEPENDENT policies because the threat
/// models are different:
/// - per-IP: generous, catches single-host noise
/// - per-account: tight, catches distributed credential stuffing
///
/// A fixed subject (the bootstrap account, an account the server knows, the
/// metrics bearer, the form-post key) never shares a table that client text
/// can fill: client text lives only in a `CountTable`. Every count goes
/// through an [`Attempt`] ([`RateLimiter::begin`]).
#[derive(Clone)]
pub struct RateLimiter {
    /// Admin sign-in failures per peer bucket.
    entries: Arc<DashMap<IpAddr, RateLimitEntry>>,
    /// Failures of a fixed key per peer bucket ([`FixedKey`]).
    fixed: Arc<DashMap<(IpAddr, FixedKey), RateLimitEntry>>,
    /// Failed S3 signatures per (client IP, access key id as sent), under the
    /// per-IP policy. The S3 API locks out a key at an address, never the
    /// address: behind a reverse proxy every client has the proxy's
    /// address, and one client with a wrong secret locked out all of them.
    keys: Arc<CountTable>,
    /// Per-account failures of the accounts the server knows (`bootstrap`,
    /// an IAM access key id that exists at the check), from every address.
    /// Only the server's own names enter, so it is bounded.
    known_accounts: Arc<DashMap<String, RateLimitEntry>>,
    /// Per-account failures of names that name no account (client text).
    unknown_accounts: Arc<CountTable>,
    /// (subject, IP) pairs that logged in successfully, with the time. A
    /// locked account still admits these IPs, so a botnet that burns the
    /// account budget cannot lock the real operator out (S22).
    account_known_good: Arc<DashMap<(String, IpAddr), Instant>>,
    /// Wait places taken per peer bucket ([`UnprovenTicket`]); an entry
    /// exists only while a place is taken.
    unproven: Arc<DashMap<IpAddr, usize>>,
    /// Maximum failed attempts before lockout (per-IP).
    max_attempts: u32,
    /// A count ends after this long with no failure (per-IP).
    window: Duration,
    /// Lockout duration after max_attempts exceeded (per-IP).
    lockout: Duration,
    /// Per-account policy. Same shape as the per-IP triple.
    account_max_attempts: u32,
    account_window: Duration,
    account_lockout: Duration,
}

struct RateLimitEntry {
    /// Number of failed attempts in the current window.
    count: u32,
    /// Checks in flight that hold a place of this entry ([`Attempt`]).
    pending: u32,
    /// When the last failure was counted; a full window after it with no
    /// failure ends the count.
    last_failure: Instant,
    /// When lockout was triggered (None if not locked out).
    lockout_start: Option<Instant>,
}

/// What [`RateLimitEntry::reserve`] gave one check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// A place is held; `count` failures were counted before it.
    Held { count: u32 },
    /// The entry is locked out for this long.
    Locked(Duration),
    /// Failures counted and checks in flight fill the budget.
    Busy,
    /// The table is full and has no entry for the name: nothing is counted.
    Uncounted,
}

impl RateLimitEntry {
    fn new(now: Instant) -> Self {
        Self {
            count: 0,
            pending: 0,
            last_failure: now,
            lockout_start: None,
        }
    }

    /// An expired lockout ends the entry's count; the places in flight stay.
    fn end_expired_lockout(&mut self, now: Instant, lockout: Duration) {
        if self
            .lockout_start
            .is_some_and(|start| now.duration_since(start) >= lockout)
        {
            let pending = self.pending;
            *self = Self::new(now);
            self.pending = pending;
        }
    }

    /// THE attempt rule: take one place of the budget for a check in flight.
    /// A live lockout or a full budget (`count + pending >= max`) gives no
    /// place, unless `force` (an exempt caller, who still counts).
    fn reserve(&mut self, now: Instant, policy: Policy, force: bool) -> Place {
        self.end_expired_lockout(now, policy.lockout);
        if let Some(left) = self
            .lockout_start
            .and_then(|start| remaining(start, policy.lockout, now))
        {
            if !force {
                return Place::Locked(left);
            }
        }
        if now.duration_since(self.last_failure) >= policy.window {
            self.count = 0;
        }
        if !force && policy.max > 0 && self.count.saturating_add(self.pending) >= policy.max {
            return Place::Busy;
        }
        self.pending += 1;
        Place::Held { count: self.count }
    }

    /// Settle a held place as one failure. Returns `true` when the entry is
    /// locked out now.
    fn fail(&mut self, now: Instant, policy: Policy) -> bool {
        self.pending = self.pending.saturating_sub(1);
        self.count_failure(now, policy.max, policy.window, policy.lockout)
    }

    /// Give a held place back with no failure.
    fn release(&mut self) {
        self.pending = self.pending.saturating_sub(1);
    }

    /// Count one failure under the policy (`max` failures with no pause of `window`, then
    /// a `lockout`). Returns `true` when the entry is locked out now. THE
    /// counting rule of every bucket (per IP, per key, per account).
    fn count_failure(
        &mut self,
        now: Instant,
        max: u32,
        window: Duration,
        lockout: Duration,
    ) -> bool {
        // An expired lockout resets the entry; a live one stays.
        self.end_expired_lockout(now, lockout);
        if self.lockout_start.is_some() {
            return true;
        }
        // A full window with no failure ends the count. Never a fixed time
        // after the first failure: the progressive delay spreads the
        // failures of a client that waits it over more than one window.
        if now.duration_since(self.last_failure) >= window {
            self.count = 0;
        }
        self.last_failure = now;
        self.count += 1;
        if self.count >= max {
            self.lockout_start = Some(now);
            true
        } else {
            false
        }
    }
}

/// The delay before answering a refused request, from the failure count:
/// none for the first 10 failures (typos, misconfiguration), then doubling
/// from 200 ms, capped at 5 s.
pub(crate) fn progressive_delay_for(count: u32) -> Duration {
    if count <= 10 {
        return Duration::ZERO;
    }
    let excess = count - 10;
    let delay_ms = 100u64.saturating_mul(1u64 << excess.min(6));
    Duration::from_millis(delay_ms).min(MAX_PROGRESSIVE_DELAY)
}

/// The longest progressive delay. A failed signature during a lockout waits
/// this long: the lockout must never make a guess cheaper than before it.
pub const MAX_PROGRESSIVE_DELAY: Duration = Duration::from_secs(5);

/// The shortest window: well above [`MAX_PROGRESSIVE_DELAY`], so a client that waits each delay never gets a quiet window.
pub const MIN_WINDOW_SECS: u64 = 30;

/// The most wait places of one peer bucket: a signed request holds one until
/// its signature verifies, and a failed one holds it through its delay. A
/// request with no place free is still checked and served; if its signature
/// fails, it is answered at once with no wait.
pub const MAX_UNPROVEN_PER_PEER: usize = 32;

/// One wait place of a peer bucket; the count falls when it drops ([`S3Limiter::try_open_unproven`]).
pub struct UnprovenTicket {
    open: Arc<DashMap<IpAddr, usize>>,
    peer: IpAddr,
}

impl Drop for UnprovenTicket {
    fn drop(&mut self) {
        if let Some(mut n) = self.open.get_mut(&self.peer) {
            *n = n.saturating_sub(1);
        }
        self.open.remove_if(&self.peer, |_, n| *n == 0);
    }
}

/// A credential that the server names, counted per peer bucket: its failures
/// never share a table with client text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FixedKey {
    /// The browser form-POST upload. Its access key is in the form body,
    /// which the SigV4 middleware does not read, so every form POST from one
    /// address counts as one key.
    FormPost,
    /// The `/_/metrics` bearer token.
    MetricsBearer,
}

/// The most entries of a [`CountTable`]: its index is client text, so the table is bounded.
const MAX_TABLE_ENTRIES: usize = 65_536;

/// The most own entries of one address in a [`CountTable`]; its further names share one entry.
const MAX_TABLE_ENTRIES_PER_PEER: usize = 1024;

/// Least time between two sweeps of a full [`CountTable`].
const TABLE_SWEEP_EVERY: Duration = Duration::from_secs(1);

/// What a table holds for one name (tests).
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CountState {
    /// Time left in the lockout of the name's entry.
    pub lockout: Option<Duration>,
    /// Failures in the count of the name's entry.
    pub count: u32,
    /// The table is full and has no entry for the name: a failure of it is not counted.
    pub table_full: bool,
}

/// The count policy of one table: `max` failures with no pause of `window`, then a `lockout`.
#[derive(Debug, Clone, Copy)]
struct Policy {
    max: u32,
    window: Duration,
    lockout: Duration,
}

/// Index of a [`CountTable`] entry: a SHA-256 prefix of length-prefixed parts,
/// so client text costs a fixed size.
type CountId = [u8; 16];

fn count_id(parts: &[&[u8]]) -> CountId {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part);
    }
    let mut id = [0u8; 16];
    id.copy_from_slice(&hash.finalize()[..16]);
    id
}

fn peer_octets(peer: &IpAddr) -> Vec<u8> {
    match peer {
        IpAddr::V4(a) => a.octets().to_vec(),
        IpAddr::V6(a) => a.octets().to_vec(),
    }
}

/// The entry id of an access key id as sent from `peer`.
fn key_count_id(peer: &IpAddr, access_key: &str) -> CountId {
    count_id(&[b"key", &peer_octets(peer), access_key.as_bytes()])
}

/// The entry id of an unknown account name, the same from every address.
fn account_count_id(subject: &str) -> CountId {
    count_id(&[b"account", subject.as_bytes()])
}

/// One entry of a [`CountTable`].
struct Counted {
    entry: RateLimitEntry,
    /// The peer bucket that made the entry; its share counts it.
    owner: IpAddr,
    /// The entry where `owner` counts its new names past its share.
    shared: bool,
}

/// A failure-count table indexed by client text (access key ids as sent,
/// account names that name no account). THE slot rule: an entry, once made,
/// is found again; an address past its share counts its new names in one
/// shared entry; the table never passes its cap and drops only expired
/// entries with no place in flight. No request removes or resets a live
/// entry, so nothing a client sends ends another count.
struct CountTable {
    entries: DashMap<CountId, Counted>,
    /// Own (not shared) entries per owner.
    per_peer: DashMap<IpAddr, usize>,
    /// Entries of `entries`; reserved before each insert, so it never passes `max`.
    len: std::sync::atomic::AtomicUsize,
    max: usize,
    max_per_peer: usize,
    last_sweep: parking_lot::Mutex<Option<Instant>>,
    sweep_every: Duration,
}

impl CountTable {
    fn new(max: usize, max_per_peer: usize) -> Self {
        Self {
            entries: DashMap::new(),
            per_peer: DashMap::new(),
            len: std::sync::atomic::AtomicUsize::new(0),
            max,
            max_per_peer,
            last_sweep: parking_lot::Mutex::new(None),
            sweep_every: TABLE_SWEEP_EVERY,
        }
    }

    fn shared_id(peer: &IpAddr) -> CountId {
        count_id(&[b"shared", &peer_octets(peer)])
    }

    /// Reserve a place for `own` from `peer` ([`RateLimitEntry::reserve`]).
    /// Returns the place and, when one is held, the entry to settle.
    fn reserve(
        &self,
        own: CountId,
        peer: IpAddr,
        policy: Policy,
        force: bool,
    ) -> (Place, Option<CountId>) {
        let now = Instant::now();
        let claimed = match self.claim(own, peer, now) {
            Some(c) => Some(c),
            None if self.sweep(policy) => self.claim(own, peer, now),
            None => None,
        };
        let Some(mut counted) = claimed else {
            return (Place::Uncounted, None);
        };
        let id = *counted.key();
        let place = counted.entry.reserve(now, policy, force);
        let held = matches!(place, Place::Held { .. }).then_some(id);
        (place, held)
    }

    /// Settle a held place of `id` as one failure: `Some((locked now, count))`.
    fn fail(&self, id: CountId, policy: Policy) -> Option<(bool, u32)> {
        let mut counted = self.entries.get_mut(&id)?;
        let locked = counted.entry.fail(Instant::now(), policy);
        Some((locked, counted.entry.count))
    }

    /// Give a held place of `id` back.
    fn release(&self, id: CountId) {
        if let Some(mut counted) = self.entries.get_mut(&id) {
            counted.entry.release();
        }
    }

    /// Find or make the entry of `own` under its locks (table shard, then the
    /// share of `peer`, then the reserved count), so both caps hold under
    /// concurrency. `None` when the table is full.
    fn claim(
        &self,
        own: CountId,
        peer: IpAddr,
        now: Instant,
    ) -> Option<dashmap::mapref::one::RefMut<'_, CountId, Counted>> {
        use dashmap::mapref::entry::Entry;
        let fresh = |shared| Counted {
            entry: RateLimitEntry::new(now),
            owner: peer,
            shared,
        };
        let vacant = match self.entries.entry(own) {
            Entry::Occupied(e) => return Some(e.into_ref()),
            Entry::Vacant(v) => v,
        };
        {
            let mut share = self.per_peer.entry(peer).or_insert(0);
            if *share < self.max_per_peer {
                if !self.take_place() {
                    let unused = *share == 0;
                    drop(share);
                    if unused {
                        self.per_peer.remove_if(&peer, |_, n| *n == 0);
                    }
                    return None;
                }
                *share += 1;
                drop(share);
                return Some(vacant.insert(fresh(false)));
            }
        }
        drop(vacant);
        match self.entries.entry(Self::shared_id(&peer)) {
            Entry::Occupied(e) => Some(e.into_ref()),
            Entry::Vacant(v) => self.take_place().then(|| v.insert(fresh(true))),
        }
    }

    /// No room for a new name, after a sweep when one is due.
    fn is_full(&self, policy: Policy) -> bool {
        self.len.load(std::sync::atomic::Ordering::SeqCst) >= self.max && !self.sweep(policy)
    }

    /// Take one place of `max`; `false` when none is left.
    fn take_place(&self) -> bool {
        use std::sync::atomic::Ordering::SeqCst;
        self.len
            .try_update(SeqCst, SeqCst, |n| (n < self.max).then_some(n + 1))
            .is_ok()
    }

    /// Drop the expired entries of a full table, at most once per
    /// `sweep_every`. Returns `true` when the table has room after it. Call
    /// with no entry of the table held.
    fn sweep(&self, policy: Policy) -> bool {
        let now = Instant::now();
        {
            let mut last = self.last_sweep.lock();
            if last.is_some_and(|t| now.duration_since(t) < self.sweep_every) {
                return false;
            }
            *last = Some(now);
        }
        self.retain_live(now, policy);
        let len = self.len.load(std::sync::atomic::Ordering::SeqCst);
        if len >= self.max {
            tracing::warn!(
                "SECURITY | event=count_table_full | entries={} | a failure of a new name is not counted",
                len
            );
        }
        len < self.max
    }

    /// Drop the expired entries; the counts follow.
    fn retain_live(&self, now: Instant, policy: Policy) {
        self.entries.retain(|_, c| {
            let keep = should_keep_entry(&c.entry, now, policy.lockout, policy.window);
            if !keep {
                self.forget(c);
            }
            keep
        });
    }

    /// Give back the places of a removed entry.
    fn forget(&self, c: &Counted) {
        self.len.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        if !c.shared {
            if let Some(mut n) = self.per_peer.get_mut(&c.owner) {
                *n = n.saturating_sub(1);
            }
            self.per_peer.remove_if(&c.owner, |_, n| *n == 0);
        }
    }

    /// The entry of `own` for `peer`, read only (tests).
    #[cfg(test)]
    fn state(&self, own: CountId, peer: IpAddr, policy: Policy) -> CountState {
        let now = Instant::now();
        let shared = Self::shared_id(&peer);
        let found = self.entries.get(&own).or_else(|| {
            let share_used = self.per_peer.get(&peer).map_or(0, |n| *n) >= self.max_per_peer;
            share_used.then(|| self.entries.get(&shared)).flatten()
        });
        match found {
            Some(c) => CountState {
                lockout: c
                    .entry
                    .lockout_start
                    .and_then(|t| remaining(t, policy.lockout, now)),
                count: c.entry.count,
                table_full: false,
            },
            None => CountState {
                lockout: None,
                count: 0,
                table_full: self.len.load(std::sync::atomic::Ordering::SeqCst) >= self.max,
            },
        }
    }

    /// Entries in the table.
    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }
}

/// The scopes one credential check counts in ([`RateLimiter::begin`]).
#[derive(Debug, Clone, Copy)]
pub enum Scope<'a> {
    /// The peer bucket (admin sign-ins).
    Address,
    /// A fixed key of the peer bucket.
    Fixed(FixedKey),
    /// An account: `known` when the server names it; `exempt` when its lock
    /// does not apply to this caller (it still counts).
    Account {
        subject: &'a str,
        known: bool,
        exempt: bool,
    },
    /// An S3 access key id as sent, at the peer bucket.
    Key(&'a str),
}

/// Which table a place is in, for log lines and reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeKind {
    Address,
    Fixed,
    Account,
    Key,
}

/// Where a held place lives.
enum Held {
    Address(IpAddr),
    Fixed(IpAddr, FixedKey),
    Known(String),
    Unknown(CountId),
    Key(CountId),
}

/// The places one credential check reserved before the check. It settles
/// once: [`Self::fail`], or [`Self::release`] (also on drop). So checks in
/// flight count against the limit before any of them ends.
pub struct Attempt {
    rl: RateLimiter,
    places: Vec<(ScopeKind, Place, Option<Held>)>,
    settled: std::sync::atomic::AtomicBool,
    /// The highest count after [`Self::fail`].
    failed_count: std::sync::atomic::AtomicU32,
    /// An account scope ran while the unknown-account table was full.
    accounts_full: bool,
}

/// What [`Attempt::fail`] counted.
#[derive(Debug, Default, Clone)]
pub struct Failed {
    /// The scopes that are locked out now.
    pub locked: Vec<ScopeKind>,
    /// The highest count after this failure.
    pub count: u32,
}

impl Attempt {
    /// The first place that refuses the check: a live lockout (its time left)
    /// or a full budget (the longest delay).
    pub fn refusal(&self) -> Option<(ScopeKind, Duration)> {
        self.places.iter().find_map(|(kind, place, _)| match place {
            Place::Locked(left) => Some((*kind, *left)),
            Place::Busy => Some((*kind, MAX_PROGRESSIVE_DELAY)),
            _ => None,
        })
    }

    /// The failures counted in `kind` before this check.
    pub fn count(&self, kind: ScopeKind) -> u32 {
        self.places
            .iter()
            .find_map(|(k, place, _)| match place {
                Place::Held { count } if *k == kind => Some(*count),
                _ => None,
            })
            .unwrap_or(0)
    }

    /// No table had a place for a scope: its failure is not counted.
    pub fn uncounted(&self) -> bool {
        self.places
            .iter()
            .any(|(_, place, _)| *place == Place::Uncounted)
    }

    /// A scope is uncounted, or an account scope met a full unknown-account
    /// table: the longest wait, for a known and an unknown name alike.
    fn waits_longest(&self) -> bool {
        self.uncounted() || self.accounts_full
    }

    /// The wait before the check: the progressive delay of the highest count,
    /// or the longest delay when `waits_longest`.
    pub fn delay(&self) -> Duration {
        if self.waits_longest() {
            return MAX_PROGRESSIVE_DELAY;
        }
        self.places
            .iter()
            .map(|(_, place, _)| match place {
                Place::Held { count } => progressive_delay_for(*count),
                _ => Duration::ZERO,
            })
            .max()
            .unwrap_or(Duration::ZERO)
    }

    /// The wait of a refusal after [`Self::fail`]: the progressive delay of
    /// the highest new count, or the longest delay when a scope is uncounted.
    pub fn failure_delay(&self) -> Duration {
        if self.waits_longest() {
            return MAX_PROGRESSIVE_DELAY;
        }
        progressive_delay_for(self.failed_count.load(std::sync::atomic::Ordering::Acquire))
    }

    /// Settle every held place as one failure.
    pub fn fail(&self) -> Failed {
        let mut failed = Failed::default();
        if self.settled.swap(true, std::sync::atomic::Ordering::AcqRel) {
            return failed;
        }
        let now = Instant::now();
        for (kind, _, held) in &self.places {
            let Some(held) = held else { continue };
            let outcome = self.rl.settle(held, now, true);
            if let Some((locked, count)) = outcome {
                if locked {
                    failed.locked.push(*kind);
                }
                failed.count = failed.count.max(count);
            }
        }
        self.failed_count
            .store(failed.count, std::sync::atomic::Ordering::Release);
        failed
    }

    /// Give every held place back with no failure.
    pub fn release(&self) {
        if self.settled.swap(true, std::sync::atomic::Ordering::AcqRel) {
            return;
        }
        let now = Instant::now();
        for (_, _, held) in &self.places {
            if let Some(held) = held {
                self.rl.settle(held, now, false);
            }
        }
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        self.release();
    }
}

impl RateLimiter {
    /// Create a new rate limiter.
    ///
    /// - `max_attempts`: max failures before lockout (per-IP)
    /// - `window`: a count ends after this long with no failure (per-IP)
    /// - `lockout`: lockout duration after exceeding max_attempts (per-IP)
    ///
    /// The per-account policy defaults to a STRICTER profile
    /// (10 attempts / 1h window / 1h lockout). Use
    /// `with_account_policy` to override.
    ///
    /// See `from_tuning()` for the production settings.
    pub fn new(max_attempts: u32, window: Duration, lockout: Duration) -> Self {
        Self {
            entries: Arc::new(DashMap::new()),
            fixed: Arc::new(DashMap::new()),
            keys: Arc::new(CountTable::new(
                MAX_TABLE_ENTRIES,
                MAX_TABLE_ENTRIES_PER_PEER,
            )),
            known_accounts: Arc::new(DashMap::new()),
            unknown_accounts: Arc::new(CountTable::new(
                MAX_TABLE_ENTRIES,
                MAX_TABLE_ENTRIES_PER_PEER,
            )),
            unproven: Arc::new(DashMap::new()),
            account_known_good: Arc::new(DashMap::new()),
            max_attempts,
            window,
            lockout,
            account_max_attempts: 10,
            account_window: Duration::from_secs(3600),
            account_lockout: Duration::from_secs(3600),
        }
    }

    /// Override the per-account policy.
    pub fn with_account_policy(
        mut self,
        max_attempts: u32,
        window: Duration,
        lockout: Duration,
    ) -> Self {
        self.account_max_attempts = max_attempts;
        self.account_window = window;
        self.account_lockout = lockout;
        self
    }

    /// The per-account policy: max attempts, window, lockout (tests).
    #[cfg(test)]
    pub(crate) fn account_policy(&self) -> (u32, Duration, Duration) {
        (
            self.account_max_attempts,
            self.account_window,
            self.account_lockout,
        )
    }

    /// The per-IP policy: max attempts, window, lockout.
    pub fn per_ip_policy(&self) -> (u32, Duration, Duration) {
        (self.max_attempts, self.window, self.lockout)
    }

    /// Create a rate limiter from the settings of `tuning`:
    /// - `DGP_RATE_LIMIT_MAX_ATTEMPTS`: max failures before lockout (default: 100, per-IP)
    /// - `DGP_RATE_LIMIT_WINDOW_SECS`: quiet time that ends a count, in seconds (default: 300 = 5 min, per-IP)
    /// - `DGP_RATE_LIMIT_LOCKOUT_SECS`: lockout duration in seconds (default: 600 = 10 min, per-IP)
    /// - `DGP_RATE_LIMIT_ACCOUNT_MAX_ATTEMPTS`: per-account cap (default: 10)
    /// - `DGP_RATE_LIMIT_ACCOUNT_WINDOW_SECS`: per-account window (default: 3600 = 1h)
    /// - `DGP_RATE_LIMIT_ACCOUNT_LOCKOUT_SECS`: per-account lockout (default: 3600 = 1h)
    ///
    /// Default per-account 10/1h/1h is tight on purpose: an attacker
    /// rotating IPs across a botnet shouldn't be able to chew through
    /// more than 10 password guesses per hour against any single
    /// account.
    pub fn from_tuning(tuning: &crate::config::RuntimeTuning) -> Self {
        let max_attempts = tuning.rate_limit_max_attempts;
        let window_secs = tuning.rate_limit_window_secs;
        let lockout_secs = tuning.rate_limit_lockout_secs;
        let acct_max = tuning.rate_limit_account_max_attempts;
        let acct_win = tuning.rate_limit_account_window_secs;
        let acct_lock = tuning.rate_limit_account_lockout_secs;
        tracing::info!(
            "Rate limiter: per-IP {}/{}s/{}s lockout, per-account {}/{}s/{}s lockout",
            max_attempts,
            window_secs,
            lockout_secs,
            acct_max,
            acct_win,
            acct_lock
        );
        Self::new(
            max_attempts,
            Duration::from_secs(window_secs),
            Duration::from_secs(lockout_secs),
        )
        .with_account_policy(
            acct_max,
            Duration::from_secs(acct_win),
            Duration::from_secs(acct_lock),
        )
    }

    /// The per-IP policy, which the address, fixed-key and key tables count under.
    fn ip_policy(&self) -> Policy {
        Policy {
            max: self.max_attempts,
            window: self.window,
            lockout: self.lockout,
        }
    }

    /// The per-account policy, which both account tables count under.
    fn account_count_policy(&self) -> Policy {
        Policy {
            max: self.account_max_attempts,
            window: self.account_window,
            lockout: self.account_lockout,
        }
    }

    /// THE choke point of every count: reserve one place per scope for a
    /// check from `ip`, before the check (`RateLimitEntry::reserve`). The
    /// caller reads [`Attempt::refusal`] and settles the attempt after the
    /// check. A scope with an empty account name is left out.
    pub fn begin(&self, ip: IpAddr, scopes: &[Scope<'_>]) -> Attempt {
        let peer = crate::security::peer_bucket(ip);
        let now = Instant::now();
        // The account wait follows the table before any place is taken, never
        // the name: a full table must not tell a known account from an unknown one.
        let accounts_full = scopes
            .iter()
            .any(|s| matches!(s, Scope::Account { subject, .. } if !subject.is_empty()))
            && self.unknown_accounts.is_full(self.account_count_policy());
        let mut places = Vec::with_capacity(scopes.len());
        for scope in scopes {
            let (kind, place, held) = match *scope {
                Scope::Address => {
                    let place = self
                        .entries
                        .entry(peer)
                        .or_insert_with(|| RateLimitEntry::new(now))
                        .reserve(now, self.ip_policy(), false);
                    (ScopeKind::Address, place, Some(Held::Address(peer)))
                }
                Scope::Fixed(key) => {
                    let place = self
                        .fixed
                        .entry((peer, key))
                        .or_insert_with(|| RateLimitEntry::new(now))
                        .reserve(now, self.ip_policy(), false);
                    (ScopeKind::Fixed, place, Some(Held::Fixed(peer, key)))
                }
                Scope::Account { subject: "", .. } => continue,
                Scope::Account {
                    subject,
                    known: true,
                    exempt,
                } => {
                    let place = self
                        .known_accounts
                        .entry(subject.to_string())
                        .or_insert_with(|| RateLimitEntry::new(now))
                        .reserve(now, self.account_count_policy(), exempt);
                    (
                        ScopeKind::Account,
                        place,
                        Some(Held::Known(subject.to_string())),
                    )
                }
                Scope::Account {
                    subject,
                    known: false,
                    exempt,
                } => {
                    let (place, id) = self.unknown_accounts.reserve(
                        account_count_id(subject),
                        peer,
                        self.account_count_policy(),
                        exempt,
                    );
                    (ScopeKind::Account, place, id.map(Held::Unknown))
                }
                Scope::Key(access_key) => {
                    let (place, id) = self.keys.reserve(
                        key_count_id(&peer, access_key),
                        peer,
                        self.ip_policy(),
                        false,
                    );
                    (ScopeKind::Key, place, id.map(Held::Key))
                }
            };
            let held = held.filter(|_| matches!(place, Place::Held { .. }));
            places.push((kind, place, held));
        }
        Attempt {
            rl: self.clone(),
            places,
            settled: std::sync::atomic::AtomicBool::new(false),
            failed_count: std::sync::atomic::AtomicU32::new(0),
            accounts_full,
        }
    }

    /// Settle one held place: a failure (`Some((locked now, count))`) or a release.
    fn settle(&self, held: &Held, now: Instant, failure: bool) -> Option<(bool, u32)> {
        let settle_entry = |entry: &mut RateLimitEntry, policy: Policy| {
            if failure {
                let locked = entry.fail(now, policy);
                Some((locked, entry.count))
            } else {
                entry.release();
                None
            }
        };
        match held {
            Held::Address(peer) => {
                let mut entry = self.entries.get_mut(peer)?;
                settle_entry(&mut entry, self.ip_policy())
            }
            Held::Fixed(peer, key) => {
                let mut entry = self.fixed.get_mut(&(*peer, *key))?;
                settle_entry(&mut entry, self.ip_policy())
            }
            Held::Known(subject) => {
                let mut entry = self.known_accounts.get_mut(subject)?;
                settle_entry(&mut entry, self.account_count_policy())
            }
            Held::Unknown(id) if failure => {
                self.unknown_accounts.fail(*id, self.account_count_policy())
            }
            Held::Unknown(id) => {
                self.unknown_accounts.release(*id);
                None
            }
            Held::Key(id) if failure => self.keys.fail(*id, self.ip_policy()),
            Held::Key(id) => {
                self.keys.release(*id);
                None
            }
        }
    }

    /// A sign-in proved `subject`: its count ends (the places in flight
    /// stay), unless it is locked out. Only a known account can be proved.
    fn clear_account(&self, subject: &str) {
        if subject.is_empty() {
            return;
        }
        if let Some(mut entry) = self.known_accounts.get_mut(subject) {
            entry.end_expired_lockout(Instant::now(), self.account_lockout);
            if entry.lockout_start.is_none() {
                entry.count = 0;
            }
        }
    }

    /// How long the IP stays locked out; `None` when it is not locked out.
    #[cfg(test)]
    pub fn lockout_remaining(&self, ip: &IpAddr) -> Option<Duration> {
        let entry = self.entries.get(&crate::security::peer_bucket(*ip))?;
        remaining(entry.lockout_start?, self.lockout, Instant::now())
    }

    /// Whether the IP is locked out (tests).
    #[cfg(test)]
    pub fn is_limited(&self, ip: &IpAddr) -> bool {
        self.lockout_remaining(ip).is_some()
    }

    /// The current failure count of an IP (tests).
    #[cfg(test)]
    pub fn failure_count(&self, ip: &IpAddr) -> u32 {
        self.entries
            .get(&crate::security::peer_bucket(*ip))
            .map_or(0, |e| e.count)
    }

    /// The progressive delay of an IP's count (tests).
    #[cfg(test)]
    pub fn progressive_delay(&self, ip: &IpAddr) -> Duration {
        progressive_delay_for(self.failure_count(ip))
    }

    /// One failed check of the IP (tests): begin, then fail.
    #[cfg(test)]
    pub fn record_failure(&self, ip: &IpAddr) -> bool {
        let attempt = self.begin(*ip, &[Scope::Address]);
        !attempt.fail().locked.is_empty() || attempt.refusal().is_some()
    }

    /// The key table of a fresh limiter, for tests that change its caps.
    #[cfg(test)]
    fn keys_mut(&mut self) -> &mut CountTable {
        Arc::get_mut(&mut self.keys).expect("a fresh limiter")
    }

    /// The unknown-account table of a fresh limiter, for tests that change its caps.
    #[cfg(test)]
    fn accounts_mut(&mut self) -> &mut CountTable {
        Arc::get_mut(&mut self.unknown_accounts).expect("a fresh limiter")
    }

    /// The entry of `access_key` at `ip` in the key table (tests).
    #[cfg(test)]
    pub fn key_state(&self, ip: &IpAddr, access_key: &str) -> CountState {
        let peer = crate::security::peer_bucket(*ip);
        self.keys
            .state(key_count_id(&peer, access_key), peer, self.ip_policy())
    }

    /// One failed signature of `access_key` from `ip` (tests): `true` when the
    /// pair is locked out now. A full table or a busy budget counts nothing.
    #[cfg(test)]
    pub fn record_key_failure(&self, ip: &IpAddr, access_key: &str) -> bool {
        let attempt = self.begin(*ip, &[Scope::Key(access_key)]);
        if matches!(attempt.refusal(), Some((_, _))) {
            return matches!(attempt.places[0].1, Place::Locked(_));
        }
        !attempt.fail().locked.is_empty()
    }

    /// How long `access_key` stays locked out at `ip` (tests).
    #[cfg(test)]
    pub fn key_lockout_remaining(&self, ip: &IpAddr, access_key: &str) -> Option<Duration> {
        self.key_state(ip, access_key).lockout
    }

    /// Failed signatures of `access_key` from `ip` in the current count (tests).
    #[cfg(test)]
    pub fn key_failure_count(&self, ip: &IpAddr, access_key: &str) -> u32 {
        self.key_state(ip, access_key).count
    }

    /// The delay of a failed signature of the pair (tests).
    #[cfg(test)]
    pub fn key_progressive_delay(&self, ip: &IpAddr, access_key: &str) -> Duration {
        let state = self.key_state(ip, access_key);
        if state.table_full {
            MAX_PROGRESSIVE_DELAY
        } else {
            progressive_delay_for(state.count)
        }
    }

    /// The entry of a fixed key at `ip` (tests).
    #[cfg(test)]
    pub fn fixed_state(&self, ip: &IpAddr, key: FixedKey) -> CountState {
        let peer = crate::security::peer_bucket(*ip);
        let now = Instant::now();
        self.fixed.get(&(peer, key)).map_or(
            CountState {
                lockout: None,
                count: 0,
                table_full: false,
            },
            |e| CountState {
                lockout: e
                    .lockout_start
                    .and_then(|t| remaining(t, self.lockout, now)),
                count: e.count,
                table_full: false,
            },
        )
    }

    /// Places in flight of a fixed key at `ip` (tests).
    #[cfg(test)]
    pub fn fixed_pending(&self, ip: &IpAddr, key: FixedKey) -> u32 {
        let peer = crate::security::peer_bucket(*ip);
        self.fixed.get(&(peer, key)).map_or(0, |e| e.pending)
    }

    /// The entry of `subject` (tests): the known table when `known`.
    #[cfg(test)]
    pub fn account_state(&self, subject: &str, known: bool, ip: &IpAddr) -> Option<CountState> {
        if subject.is_empty() {
            return None;
        }
        let policy = self.account_count_policy();
        if known {
            let now = Instant::now();
            return Some(self.known_accounts.get(subject).map_or(
                CountState {
                    lockout: None,
                    count: 0,
                    table_full: false,
                },
                |e| {
                    CountState {
                        lockout: e
                            .lockout_start
                            .and_then(|t| remaining(t, policy.lockout, now)),
                        count: e.count,
                        table_full: false,
                    }
                },
            ));
        }
        let peer = crate::security::peer_bucket(*ip);
        Some(
            self.unknown_accounts
                .state(account_count_id(subject), peer, policy),
        )
    }

    /// Whether `subject` is locked out (tests).
    #[cfg(test)]
    pub fn is_limited_account(&self, subject: &str, known: bool, ip: &IpAddr) -> bool {
        self.account_state(subject, known, ip)
            .is_some_and(|s| s.lockout.is_some())
    }

    /// One failed sign-in for `subject` from `ip` (tests).
    #[cfg(test)]
    pub fn record_failure_account(&self, subject: &str, known: bool, ip: &IpAddr) -> bool {
        let attempt = self.begin(
            *ip,
            &[Scope::Account {
                subject,
                known,
                exempt: false,
            }],
        );
        if let Some(place) = attempt.places.first().map(|p| p.1) {
            if matches!(place, Place::Locked(_)) {
                return true;
            }
        }
        !attempt.fail().locked.is_empty()
    }

    /// A sign-in proved `subject` (tests).
    #[cfg(test)]
    fn record_success_account(&self, subject: &str) {
        self.clear_account(subject);
    }

    /// The handle of the S3 surfaces ([`S3Limiter`]).
    pub fn s3_handle(&self) -> S3Limiter {
        S3Limiter(self.clone())
    }

    /// How many wait places of `ip`'s peer bucket are taken.
    #[cfg(test)]
    pub fn unproven_open(&self, ip: &IpAddr) -> usize {
        let peer = crate::security::peer_bucket(*ip);
        self.unproven.get(&peer).map_or(0, |n| *n)
    }

    /// Remember that `ip` logged in to `subject`. Bounded: past the cap the
    /// oldest pair is dropped.
    fn record_known_good(&self, subject: &str, ip: IpAddr) {
        // No resolved IP (the guard's 0.0.0.0 fallback) is not an identity.
        if subject.is_empty() || ip.is_unspecified() {
            return;
        }
        self.account_known_good
            .insert((subject.to_string(), ip), Instant::now());
        if self.account_known_good.len() > MAX_KNOWN_GOOD {
            let oldest = self
                .account_known_good
                .iter()
                .min_by_key(|e| *e.value())
                .map(|e| e.key().clone());
            if let Some(key) = oldest {
                self.account_known_good.remove(&key);
            }
        }
    }

    /// Whether a lock on `subject` applies to a caller resolved to `ip`. It
    /// does not for a direct local request (see [`is_direct_local_request`]:
    /// break-glass on the box, through an SSH tunnel or port-forward) or for
    /// an IP that logged in to this subject within `KNOWN_GOOD_TTL`. The
    /// per-IP bucket still applies to both.
    pub fn account_lock_applies(&self, subject: &str, ip: &IpAddr, direct_local: bool) -> bool {
        if direct_local {
            return false;
        }
        !self
            .account_known_good
            .get(&(subject.to_string(), *ip))
            .is_some_and(|seen| seen.elapsed() < KNOWN_GOOD_TTL)
    }

    /// Remove expired entries to prevent unbounded memory growth.
    /// Call this periodically (e.g., every 5 minutes).
    pub fn cleanup_expired(&self) {
        let now = Instant::now();
        let ip = self.ip_policy();
        let account = self.account_count_policy();
        self.entries
            .retain(|_, entry| should_keep_entry(entry, now, ip.lockout, ip.window));
        self.fixed
            .retain(|_, entry| should_keep_entry(entry, now, ip.lockout, ip.window));
        self.keys.retain_live(now, ip);
        self.known_accounts
            .retain(|_, entry| should_keep_entry(entry, now, account.lockout, account.window));
        self.unknown_accounts.retain_live(now, account);
        self.account_known_good
            .retain(|_, seen| now.duration_since(*seen) < KNOWN_GOOD_TTL);
    }
}

/// The limiter as the S3 surfaces see it: it counts per (address, access key
/// id) and per fixed key, and has no way to count or refuse an address alone
/// (behind a reverse proxy one address is every client). The S3 router gets
/// only this handle.
#[derive(Clone)]
pub struct S3Limiter(RateLimiter);

impl S3Limiter {
    /// Reserve the place of one signature check of `access_key` (as sent) from `ip`.
    pub fn begin_key(&self, ip: IpAddr, access_key: &str) -> Attempt {
        self.0.begin(ip, &[Scope::Key(access_key)])
    }

    /// Reserve the place of one form-POST signature check from `ip`.
    pub fn begin_form_post(&self, ip: IpAddr) -> Attempt {
        self.0.begin(ip, &[Scope::Fixed(FixedKey::FormPost)])
    }

    /// Take one wait place of `ip`'s peer bucket; `None` when it holds
    /// [`MAX_UNPROVEN_PER_PEER`] already. The caller refuses nothing then: the
    /// request runs with no place, and only its failure answers at once.
    pub fn try_open_unproven(&self, ip: &IpAddr) -> Option<UnprovenTicket> {
        let peer = crate::security::peer_bucket(*ip);
        let unproven = &self.0.unproven;
        let mut n = unproven.entry(peer).or_insert(0);
        if *n >= MAX_UNPROVEN_PER_PEER {
            return None;
        }
        *n += 1;
        drop(n);
        Some(UnprovenTicket {
            open: unproven.clone(),
            peer,
        })
    }
}

/// A request from the box itself: the TCP peer is loopback AND no
/// forwarding header is present. A same-host reverse proxy that is not in
/// the trusted list also connects from loopback, but it always adds
/// `X-Forwarded-For` (or `Forwarded` / `X-Real-IP`), so internet traffic
/// through it never qualifies. The resolved client IP is NOT used here:
/// without a trusted proxy it is the loopback peer for every client.
pub fn is_direct_local_request(headers: &axum::http::HeaderMap, peer_ip: Option<IpAddr>) -> bool {
    peer_ip.is_some_and(|p| normalize_ip(p).is_loopback())
        && !["x-forwarded-for", "forwarded", "x-real-ip"]
            .iter()
            .any(|h| headers.contains_key(*h))
}

/// How long a successful login keeps an IP exempt from its account's lock.
const KNOWN_GOOD_TTL: Duration = Duration::from_secs(30 * 24 * 3600);

/// Bound on remembered (subject, IP) login pairs.
const MAX_KNOWN_GOOD: usize = 4096;

/// Whether a rate-limit entry should be retained during cleanup: a place in
/// flight, a live lockout, or a count inside its window keeps it.
fn should_keep_entry(
    entry: &RateLimitEntry,
    now: Instant,
    lockout: Duration,
    window: Duration,
) -> bool {
    if entry.pending > 0 {
        return true;
    }
    if let Some(lockout_start) = entry.lockout_start {
        if now.duration_since(lockout_start) < lockout {
            return true;
        }
    }
    now.duration_since(entry.last_failure) < window
}

/// Whether proxy-set headers (X-Forwarded-For, X-Real-IP) should be trusted
/// for client IP extraction. When `false`, these headers are ignored to prevent
/// IP spoofing by untrusted clients.
///
/// Controlled by `DGP_TRUST_PROXY_HEADERS`. **Defaults to `false`** for
/// secure-by-default behaviour. With `true`, `DGP_TRUSTED_PROXY_CIDRS` must
/// list the reverse proxies (boot refuses otherwise, [`proxy_trust_config_error`]):
/// only a connection from one of them can name another client. The
/// connection peer IP is always available via `ConnectInfo<SocketAddr>`, so
/// per-IP rate limiting works regardless of this setting.
pub fn trust_proxy_headers() -> bool {
    proxy_trust().trust
}

/// `DGP_TRUST_PROXY_HEADERS` + `DGP_TRUSTED_PROXY_CIDRS`, parsed.
#[derive(Debug, Clone, Default)]
pub struct ProxyTrust {
    pub trust: bool,
    pub cidrs: Vec<ipnet::IpNet>,
}

impl ProxyTrust {
    /// Both settings of `tuning`, parsed. Also returns the invalid CIDR entries.
    pub fn from_tuning(tuning: &crate::config::RuntimeTuning) -> (Self, Vec<String>) {
        let (cidrs, invalid) = parse_trusted_proxy_cidrs(&tuning.trusted_proxy_cidrs);
        (
            Self {
                trust: tuning.trust_proxy_headers,
                cidrs,
            },
            invalid,
        )
    }
}

/// The snapshot `main` installs at boot, so no request parses the env.
static PROXY_TRUST: arc_swap::ArcSwapOption<ProxyTrust> = arc_swap::ArcSwapOption::const_empty();

/// Install the trust of `tuning` as THE proxy trust of this process; each
/// invalid `DGP_TRUSTED_PROXY_CIDRS` entry is warned about here, once. Env is
/// not hot-reloaded, so the snapshot holds for the process's life.
pub fn install_proxy_trust_from_tuning(tuning: &crate::config::RuntimeTuning) -> Arc<ProxyTrust> {
    let (trust, invalid) = ProxyTrust::from_tuning(tuning);
    for entry in invalid {
        tracing::warn!("DGP_TRUSTED_PROXY_CIDRS: ignoring invalid entry {entry:?}");
    }
    install_proxy_trust(trust)
}

/// Install `trust` as the process snapshot.
pub fn install_proxy_trust(trust: ProxyTrust) -> Arc<ProxyTrust> {
    let trust = Arc::new(trust);
    PROXY_TRUST.store(Some(trust.clone()));
    trust
}

/// Remove the installed snapshot (a test that installed one).
#[cfg(test)]
pub(crate) fn uninstall_proxy_trust() {
    PROXY_TRUST.store(None);
}

/// Serialises the tests that install a proxy trust: the snapshot is process-global.
#[cfg(test)]
pub(crate) fn proxy_trust_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// The installed snapshot; without one (unit tests, library callers) the
/// trust of the installed tuning, silently.
fn proxy_trust() -> Arc<ProxyTrust> {
    PROXY_TRUST
        .load_full()
        .unwrap_or_else(|| Arc::new(ProxyTrust::from_tuning(&crate::config::tuning::current()).0))
}

/// The trusted proxy networks (see [`ProxyTrust`]). A bare IP becomes a
/// /32 (or /128). When non-empty, `X-Forwarded-For` is honored ONLY for a
/// peer inside one of these networks (a real reverse proxy); otherwise the
/// header is attacker-controlled and ignored.
pub fn trusted_proxy_cidrs() -> Vec<ipnet::IpNet> {
    proxy_trust().cidrs.clone()
}

/// Pure: comma-separated CIDRs / bare IPs → networks, plus the entries that
/// are neither.
pub fn parse_trusted_proxy_cidrs(raw: &str) -> (Vec<ipnet::IpNet>, Vec<String>) {
    let mut invalid = Vec::new();
    let nets = raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .filter_map(|s| match s.parse::<ipnet::IpNet>() {
            Ok(net) => Some(net),
            Err(_) => match s.parse::<IpAddr>() {
                Ok(ip) => Some(ipnet::IpNet::from(ip)),
                Err(_) => {
                    invalid.push(s.to_string());
                    None
                }
            },
        })
        .collect();
    (nets, invalid)
}

/// THE client IP of a request, for every decision: the per-IP limiter
/// bucket, session IP binding, audit, admission `source_ip` and IAM
/// `aws:SourceIp`. Reads env (`trust_proxy_headers()`, `trusted_proxy_cidrs()`)
/// then delegates to the pure [`resolve_client_ip`], so the spoofing
/// truth-table is unit-tested. One resolver: two of them disagreed on the
/// same request, and only one was spoof-safe (auth-7).
pub fn extract_client_ip_with_peer(
    headers: &axum::http::HeaderMap,
    peer_ip: Option<IpAddr>,
) -> Option<IpAddr> {
    let t = proxy_trust();
    resolve_client_ip(headers, peer_ip, t.trust, &t.cidrs)
}

/// Pure: whether this connection comes from a trusted reverse proxy, so its
/// proxy-set headers (`X-Forwarded-*`, `X-Real-IP`) may speak for the
/// client: trust is on AND the peer is inside a `DGP_TRUSTED_PROXY_CIDRS`
/// network. THE rule for every proxy header, the client IP included.
pub fn peer_is_trusted_proxy(
    peer_ip: Option<IpAddr>,
    trust: bool,
    trusted_cidrs: &[ipnet::IpNet],
) -> bool {
    trust
        && peer_ip.is_some_and(|p| {
            let p = normalize_ip(p);
            trusted_cidrs.iter().any(|n| n.contains(&p))
        })
}

/// [`peer_is_trusted_proxy`] with the configured trust. `peer_ip` is the
/// TCP peer; `None` falls back to the request's peer from
/// `audit::scope_request_peer`.
pub fn from_trusted_proxy(peer_ip: Option<IpAddr>) -> bool {
    let peer = peer_ip.or_else(crate::audit::current_request_peer);
    let t = proxy_trust();
    peer_is_trusted_proxy(peer, t.trust, &t.cidrs)
}

/// A proxy-set header such as `X-Forwarded-Host` / `X-Forwarded-Proto`,
/// only [`from_trusted_proxy`]; else `None` (a client wrote it).
pub fn trusted_forwarded_header<'a>(
    headers: &'a axum::http::HeaderMap,
    name: &str,
    peer_ip: Option<IpAddr>,
) -> Option<&'a str> {
    if !from_trusted_proxy(peer_ip) {
        return None;
    }
    headers.get(name).and_then(|v| v.to_str().ok())
}

/// The boot error for `DGP_TRUST_PROXY_HEADERS=true` without a usable
/// `DGP_TRUSTED_PROXY_CIDRS` (unset, empty, or only invalid entries). The
/// proxy cannot tell a reverse proxy's X-Forwarded-For from a forged one,
/// and the old fallback (the first XFF element) let any client pick the IP
/// that the limiter locks out and that an admin session is bound to.
/// `None` when the pair is consistent.
pub fn proxy_trust_config_error(trust: bool, trusted_cidrs: &[ipnet::IpNet]) -> Option<String> {
    (trust && trusted_cidrs.is_empty()).then(|| {
        "DGP_TRUST_PROXY_HEADERS=true needs DGP_TRUSTED_PROXY_CIDRS: set it to the \
         networks of your reverse proxies or load balancers (for example \
         DGP_TRUSTED_PROXY_CIDRS=10.0.0.0/8), so that only a connection from them can \
         name the client in X-Forwarded-For. Without a trusted proxy, set \
         DGP_TRUST_PROXY_HEADERS=false."
            .to_string()
    })
}

/// Pure client-IP resolver — the anti-spoofing decision, injectable for tests.
///
/// - `trust == false`: proxy headers are ignored entirely; the TCP `peer_ip` is
///   the client (secure default).
/// - `trust == true` AND `trusted_cidrs` non-empty: headers are honored ONLY when
///   `peer_ip` is inside a trusted network (a real reverse proxy). The XFF chain
///   is then walked **right-to-left**, returning the rightmost address that is
///   NOT itself a trusted hop — i.e. the real client the trusted proxy saw. This
///   defeats a client that prepends a forged XFF entry. `X-Real-IP` is read
///   only when the trusted peer sent no XFF.
/// - `trust == true` AND `trusted_cidrs` EMPTY: the peer. No peer is known to
///   be a proxy, so every header is client-written. (Boot refuses this pair,
///   [`proxy_trust_config_error`]; the peer is the safe answer regardless.)
pub fn resolve_client_ip(
    headers: &axum::http::HeaderMap,
    peer_ip: Option<IpAddr>,
    trust: bool,
    trusted_cidrs: &[ipnet::IpNet],
) -> Option<IpAddr> {
    if !trust {
        return peer_ip.map(normalize_ip);
    }

    // Normalize first: a dual-stack listener reports an IPv4 proxy as
    // `::ffff:a.b.c.d`, which no V4 CIDR contains.
    let peer_trusted = |ip: IpAddr| peer_is_trusted_proxy(Some(ip), true, trusted_cidrs);

    if trusted_cidrs.is_empty() {
        return peer_ip.map(normalize_ip);
    }

    // CIDR-gated path: only trust headers from a trusted peer.
    match peer_ip {
        Some(p) if peer_trusted(p) => {
            // Walk XFF right-to-left; the first (rightmost) entry that isn't a
            // trusted hop is the real client. If every entry is trusted, the
            // leftmost is (the address the outermost trusted proxy saw).
            // X-Real-IP only when there is no XFF (XFF wins): the trusted
            // proxy set it (nginx often sets only that). Else the peer.
            if let Some(xff) = xff_chain(headers) {
                let mut leftmost = None;
                for hop in xff.rsplit(',') {
                    let Ok(ip) = hop.trim().parse::<IpAddr>() else {
                        // A hop we cannot read (`ip:port`, `unknown`) ends the
                        // walk: everything to its left is client-written, so
                        // skipping it would hand a forged hop the verdict.
                        return Some(normalize_ip(p));
                    };
                    if !peer_trusted(ip) {
                        return Some(normalize_ip(ip));
                    }
                    leftmost = Some(ip);
                }
                if let Some(ip) = leftmost {
                    return Some(normalize_ip(ip));
                }
            } else if let Some(ip) = header_ip(headers, "x-real-ip") {
                return Some(normalize_ip(ip));
            }
            Some(normalize_ip(p))
        }
        // Untrusted (or absent) peer: headers are attacker-controlled, ignore them.
        other => other.map(normalize_ip),
    }
}

/// The whole `X-Forwarded-For` chain: every header line, in order, joined
/// with `,`. A proxy may APPEND a new line instead of extending the client's
/// one, so the first line alone is the client-controlled part (S13).
fn xff_chain(headers: &axum::http::HeaderMap) -> Option<String> {
    let lines: Vec<&str> = headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .collect();
    (!lines.is_empty()).then(|| lines.join(","))
}

/// A single-IP header. Several lines: the LAST one, written by the nearest
/// proxy.
fn header_ip(headers: &axum::http::HeaderMap, name: &str) -> Option<IpAddr> {
    headers
        .get_all(name)
        .iter()
        .next_back()
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<IpAddr>().ok())
}

/// Collapse IPv4-mapped IPv6 addresses (`::ffff:a.b.c.d`) back to their
/// plain IPv4 form before the rate limiter keys on them.
///
/// Without this step, an attacker can double their brute-force budget by
/// alternating `1.2.3.4` and `::ffff:1.2.3.4` — both are the same host to
/// the TCP stack but `IpAddr::V4` and `IpAddr::V6` hash to different
/// buckets in the DashMap. Normalising to V4 closes the bypass.
///
/// Non-mapped IPv6 addresses pass through unchanged.
pub(crate) fn normalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
        v4 => v4,
    }
}

// ════════════════════════════════════════════════════════════════════════
// Guard — ergonomic rate-limit wrapper for auth endpoints
// ════════════════════════════════════════════════════════════════════════
//
// This guard collapses the ~10-line "extract IP → is_limited? → progressive
// delay → record failure/success" pattern that appeared at five+ endpoints
// into a two-call shape:
//
// ```ignore
// let guard = match RateLimitGuard::enter(&state.rate_limiter, &headers, "admin").await {
//     Ok(g) => g,
//     Err(blocked) => return /* handler-specific 429 response */,
// };
// // ... do the auth check ...
// if bad { guard.record_failure(); return 401; }
// guard.record_proven();
// ```
//
// Why a guard and not free functions:
// - The "log on lockout transition" logic needs both `record_failure`'s
//   return value AND the `event_prefix` string; bundling them onto the
//   guard avoids passing both at every call site.
// - `record_failure` vs `record_proven` are clearly adjacent operations
//   that share the same `(rl, ip)` context; a method call on a guard reads
//   more naturally than `rate_limit::record_failure(rl, ip, "admin")`.
// - The unspecified-IP fallback (present at three+ sites before the guard)
//   is encapsulated once, inside `enter`.
//
// Callers still own response construction — the guard makes NO assumption
// about the response type because endpoints use varying shapes
// (`Json<LoginResponse>`, `Result<_, StatusCode>`, structured admin JSON).

/// Signals that `RateLimitGuard::enter` short-circuited because the caller's
/// IP is currently locked out. The handler is expected to turn this into
/// its own 429 response immediately — no further operations should be
/// attempted under rate-limit protection.
///
/// The `ip` and `failure_count` fields are diagnostic — they're
/// populated for `Debug` output / future telemetry but no caller
/// destructures them today, so `dead_code` is allowed explicitly.
/// Callers should treat any `Err(_)` from the guard as "blocked". Its
/// [`IntoResponse`](axum::response::IntoResponse) is THE lockout answer of
/// every credential surface: 429, `Retry-After`, and a JSON body that names
/// the lockout.
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub struct Blocked {
    pub(crate) ip: IpAddr,
    pub(crate) failure_count: u32,
    /// Time left in the lockout.
    pub(crate) retry_after: Duration,
}

/// Pure: time left in a lockout that started at `start` and lasts `len`.
fn remaining(start: Instant, len: Duration, now: Instant) -> Option<Duration> {
    let elapsed = now.saturating_duration_since(start);
    (elapsed < len).then(|| len - elapsed)
}

/// Pure: `Retry-After` seconds (rounded up, at least 1) and the message.
pub(crate) fn lockout_message(retry_after: Duration) -> (u64, String) {
    let secs = retry_after.as_secs() + u64::from(retry_after.subsec_nanos() > 0);
    let secs = secs.max(1);
    let when = if secs < 60 {
        format!("{secs} s")
    } else {
        format!("{} min", secs.div_ceil(60))
    };
    (
        secs,
        format!("Too many failed sign-in attempts. Try again in {when}."),
    )
}

impl axum::response::IntoResponse for Blocked {
    fn into_response(self) -> axum::response::Response {
        let (secs, message) = lockout_message(self.retry_after);
        (
            axum::http::StatusCode::TOO_MANY_REQUESTS,
            [(axum::http::header::RETRY_AFTER, secs.to_string())],
            axum::Json(serde_json::json!({
                // `ok` keeps the login response shape.
                "ok": false,
                "error": "too_many_attempts",
                "message": message,
                "retry_after_secs": secs,
            })),
        )
            .into_response()
    }
}

impl Blocked {
    /// The lockout answer for a page that a browser navigates to (OAuth
    /// authorize and callback): the same 429 and `Retry-After`, with the
    /// themed HTML page that names the wait instead of JSON.
    pub fn into_html_response(self) -> axum::response::Response {
        use axum::response::IntoResponse;
        let (secs, message) = lockout_message(self.retry_after);
        (
            axum::http::StatusCode::TOO_MANY_REQUESTS,
            [
                (axum::http::header::RETRY_AFTER, secs.to_string()),
                // A sign-in callback URL holds its code: never kept.
                (axum::http::header::CACHE_CONTROL, "no-store".to_string()),
            ],
            axum::response::Html(crate::api::error_page::themed_error_html(
                "Too Many Requests",
                &message,
            )),
        )
            .into_response()
    }
}

/// RAII-style wrapper that ties a rate-limited operation to the
/// `(RateLimiter, IpAddr, event_prefix)` triple it needs. It holds the
/// [`Attempt`] that `enter` reserved before the check, so checks in flight
/// count against the limit. Call `record_failure` or `record_proven` after
/// the check; a drop with neither gives the places back (no verdict, e.g.
/// an internal error, or a success that proves no account).
pub struct RateLimitGuard<'a> {
    rl: &'a RateLimiter,
    ip: IpAddr,
    attempt: Attempt,
    /// The account-dimension key — empty when the caller didn't
    /// supply one. Currently set by callers via `enter_with_account`.
    subject: String,
    /// How log lines name `subject` ([`account_log_label`]).
    subject_log: String,
    event_prefix: &'static str,
}

impl<'a> RateLimitGuard<'a> {
    /// Begin rate-limit-protected execution (per-IP only).
    /// See `enter_with_account` for endpoints that also need a
    /// per-account bucket (the password endpoint, `login_as`).
    pub async fn enter(
        rl: &'a RateLimiter,
        headers: &axum::http::HeaderMap,
        peer_ip: Option<IpAddr>,
        event_prefix: &'static str,
    ) -> Result<Self, Blocked> {
        Self::enter_with_account(rl, headers, peer_ip, "", true, event_prefix).await
    }

    /// Like [`enter`](Self::enter), but also counts in the per-account
    /// bucket. If EITHER the per-IP or the per-account place is refused
    /// (locked out, or its budget is held by checks in flight), the guard
    /// returns `Err(Blocked)`. `subject` is the account key — `"bootstrap"`
    /// for the bootstrap password, the access-key-id for `login_as`, etc.
    /// Empty string degrades to per-IP only. `subject_known`: whether the
    /// subject names a real account; a known one counts in its own table, an
    /// unknown one (client text) in a bounded table and is logged only as a
    /// label ([`account_log_label`]).
    pub async fn enter_with_account(
        rl: &'a RateLimiter,
        headers: &axum::http::HeaderMap,
        peer_ip: Option<IpAddr>,
        subject: &str,
        subject_known: bool,
        event_prefix: &'static str,
    ) -> Result<Self, Blocked> {
        let subject_log = account_log_label(subject, subject_known);
        let unspecified = IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED);
        let ip = extract_client_ip_with_peer(headers, peer_ip).unwrap_or(unspecified);
        let exempt =
            !rl.account_lock_applies(subject, &ip, is_direct_local_request(headers, peer_ip));
        let attempt = rl.begin(
            ip,
            &[
                Scope::Address,
                Scope::Account {
                    subject,
                    known: subject_known,
                    exempt,
                },
            ],
        );
        if let Some((kind, retry_after)) = attempt.refusal() {
            let failure_count = attempt.count(ScopeKind::Address);
            match kind {
                ScopeKind::Account => tracing::warn!(
                    "SECURITY | event={}_brute_force_blocked | scope=account | subject={} | ip={}",
                    event_prefix,
                    subject_log,
                    ip
                ),
                _ => tracing::warn!(
                    "SECURITY | event={}_brute_force_blocked | scope=ip | ip={} | attempts={}",
                    event_prefix,
                    ip,
                    failure_count
                ),
            }
            return Err(Blocked {
                ip,
                failure_count,
                retry_after,
            });
        }
        let delay = attempt.delay();
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        Ok(Self {
            rl,
            ip,
            attempt,
            subject: subject.to_string(),
            subject_log,
            event_prefix,
        })
    }

    /// The IP the guard is scoped to. Exposed for callers that need to
    /// include the IP in their response body or own audit logs.
    pub fn ip(&self) -> IpAddr {
        self.ip
    }

    /// Record a sign-in that PROVED the secret of the guard's subject (the
    /// account given to `enter_with_account`): end that account's count
    /// unless it is locked out, remember the (subject, IP) pair, and give
    /// the places back. The per-IP count is never cleared (review B2): it
    /// holds the guesses at every secret this address tried, and one success
    /// proves only one of them. A guard without a subject has nothing to clear.
    pub fn record_proven(&self) {
        // A known-good IP may log in while the account is locked; that must
        // not hand the botnet a fresh account budget.
        self.rl.clear_account(&self.subject);
        self.rl.record_known_good(&self.subject, self.ip);
        self.attempt.release();
    }

    /// Record a failed operation: every held place becomes one failure (per
    /// IP, and per account when a subject is set). On a lockout transition
    /// emits a SECURITY log event tagged with `event_prefix` and the
    /// dimension that tripped.
    pub fn record_failure(&self) {
        let failed = self.attempt.fail();
        for kind in failed.locked {
            match kind {
                ScopeKind::Account => tracing::warn!(
                    "SECURITY | event={}_brute_force_lockout | scope=account | subject={} | ip={}",
                    self.event_prefix,
                    self.subject_log,
                    self.ip
                ),
                _ => tracing::warn!(
                    "SECURITY | event={}_brute_force_lockout | scope=ip | ip={} | attempts={}",
                    self.event_prefix,
                    self.ip,
                    failed.count
                ),
            }
        }
    }
}

/// How a log line names an account subject: a known one as written
/// (control characters replaced), an unknown one as
/// `security::unknown_access_key_label` (it may be a pasted secret).
pub fn account_log_label(subject: &str, known: bool) -> String {
    if known {
        sanitize_for_log(subject)
    } else {
        crate::security::unknown_access_key_label(subject)
    }
}

/// Sanitise a subject value before logging — strip CR/LF/NUL so the
/// caller-supplied AKID can't smuggle log-line injection.
fn sanitize_for_log(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    const TEST_IP: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 50));

    #[test]
    fn a_peer_bucket_has_a_fixed_number_of_wait_places() {
        let rl = RateLimiter::new(100, Duration::from_secs(60), Duration::from_secs(60));
        let ip: IpAddr = "192.0.2.7".parse().unwrap();
        let held: Vec<_> = (0..MAX_UNPROVEN_PER_PEER)
            .map(|_| {
                rl.s3_handle()
                    .try_open_unproven(&ip)
                    .expect("below the cap")
            })
            .collect();
        assert!(rl.s3_handle().try_open_unproven(&ip).is_none(), "the cap");
        // Another address, and an IPv6 neighbour of a full /64, are judged apart or together.
        let other: IpAddr = "192.0.2.8".parse().unwrap();
        assert!(rl.s3_handle().try_open_unproven(&other).is_some());
        // A ticket that drops frees one place; the map forgets an empty peer.
        let mut held = held;
        drop(held.pop());
        let again = rl
            .s3_handle()
            .try_open_unproven(&ip)
            .expect("one place is free");
        assert!(rl.s3_handle().try_open_unproven(&ip).is_none());
        drop(held);
        drop(again);
        assert!(rl.unproven.get(&ip).is_none(), "no entry for an idle peer");
    }

    #[test]
    fn an_ipv6_peer_counts_by_its_64_bit_network() {
        let rl = RateLimiter::new(100, Duration::from_secs(60), Duration::from_secs(60));
        let held: Vec<_> = (0..MAX_UNPROVEN_PER_PEER)
            .map(|i| {
                let ip: IpAddr = format!("2001:db8:1:2::{i:x}").parse().unwrap();
                rl.s3_handle().try_open_unproven(&ip).unwrap()
            })
            .collect();
        let same_net: IpAddr = "2001:db8:1:2:ffff::1".parse().unwrap();
        assert!(rl.s3_handle().try_open_unproven(&same_net).is_none());
        let other_net: IpAddr = "2001:db8:1:3::1".parse().unwrap();
        assert!(rl.s3_handle().try_open_unproven(&other_net).is_some());
        drop(held);
    }

    #[test]
    fn the_progressive_delay_never_passes_the_longest_delay() {
        assert_eq!(progressive_delay_for(10), Duration::ZERO);
        assert_eq!(progressive_delay_for(11), Duration::from_millis(200));
        for count in 17..1000 {
            assert_eq!(progressive_delay_for(count), MAX_PROGRESSIVE_DELAY);
        }
    }

    /// A client that sends one request at a time and waits each delay still
    /// reaches the lockout: the waits spread 100 failures over more than one
    /// window, and a count that ended with the window never got there.
    #[test]
    fn a_client_that_waits_each_delay_still_reaches_the_lockout() {
        let (max, window, lockout) = (100, Duration::from_secs(300), Duration::from_secs(600));
        let mut now = Instant::now();
        let t_first = now;
        let mut entry = RateLimitEntry::new(now);
        for n in 1..=max {
            now += progressive_delay_for(entry.count) + Duration::from_millis(50);
            let locked = entry.count_failure(now, max, window, lockout);
            assert_eq!(locked, n == max, "failure {n}");
        }
        assert!(
            now.duration_since(t_first) > window,
            "precondition: the failures took longer than one window"
        );
    }

    /// A full window with no failure starts a new count; a shorter pause does not.
    #[test]
    fn a_quiet_window_starts_a_new_count() {
        let (window, lockout) = (Duration::from_secs(300), Duration::from_secs(600));
        let t0 = Instant::now();
        let mut entry = RateLimitEntry::new(t0);
        for at in [0, 299, 400] {
            entry.count_failure(t0 + Duration::from_secs(at), 10, window, lockout);
        }
        assert_eq!(entry.count, 3, "no pause was as long as the window");
        entry.count_failure(t0 + Duration::from_secs(700), 10, window, lockout);
        assert_eq!(entry.count, 1, "a full window with no failure");
    }

    #[test]
    fn lockout_message_rounds_up_and_names_the_wait() {
        assert_eq!(lockout_message(Duration::from_secs(600)).0, 600);
        assert!(lockout_message(Duration::from_secs(600))
            .1
            .contains("10 min"));
        assert!(lockout_message(Duration::from_secs(61)).1.contains("2 min"));
        assert!(lockout_message(Duration::from_secs(30)).1.contains("30 s"));
        assert_eq!(lockout_message(Duration::from_millis(1)).0, 1);
        assert_eq!(lockout_message(Duration::from_millis(1500)).0, 2);
        assert_eq!(lockout_message(Duration::ZERO).0, 1);
    }

    #[test]
    fn lockout_remaining_counts_down() {
        let t0 = Instant::now();
        let len = Duration::from_secs(10);
        assert_eq!(remaining(t0, len, t0), Some(len));
        assert_eq!(
            remaining(t0, len, t0 + Duration::from_secs(4)),
            Some(Duration::from_secs(6))
        );
        assert_eq!(remaining(t0, len, t0 + len), None);
        let rl = RateLimiter::new(2, Duration::from_secs(60), Duration::from_secs(600));
        let ip: IpAddr = "10.0.0.9".parse().unwrap();
        assert!(rl.lockout_remaining(&ip).is_none());
        rl.record_failure(&ip);
        rl.record_failure(&ip);
        let left = rl.lockout_remaining(&ip).expect("locked");
        assert!(left > Duration::from_secs(590) && left <= Duration::from_secs(600));
    }

    use super::*;
    use std::net::Ipv4Addr;

    /// Serialise every test that mutates the `DGP_TRUST_PROXY_HEADERS`
    /// env var. Cargo runs tests in parallel within a crate, and env
    /// vars are process-global, so without this lock two sibling
    /// tests can clobber each other's `set_var` / `remove_var` calls.
    /// (Race cause: the XFF-ignores-by-default test reads `false`
    /// expected, but sees `true` because the v4-mapped test hasn't
    /// `remove_var`'d yet.)
    fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        super::proxy_trust_test_lock()
    }

    /// Installs a proxy trust for one test and removes it on drop (hold `env_lock`).
    struct TrustGuard;

    impl TrustGuard {
        fn install(trust: bool, cidrs: &str) -> Self {
            let (cidrs, _) = parse_trusted_proxy_cidrs(cidrs);
            install_proxy_trust(ProxyTrust { trust, cidrs });
            Self
        }
    }

    impl Drop for TrustGuard {
        fn drop(&mut self) {
            PROXY_TRUST.store(None);
        }
    }

    // ── resolve_client_ip (pure — no env, no lock) ────────────────────────
    fn hdrs(pairs: &[(&str, &str)]) -> axum::http::HeaderMap {
        let mut h = axum::http::HeaderMap::new();
        for (k, v) in pairs {
            h.insert(
                axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                v.parse().unwrap(),
            );
        }
        h
    }
    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }
    fn cidr(s: &str) -> ipnet::IpNet {
        s.parse().unwrap()
    }

    /// The per-account bucket stops a botnet, but a global lock let ANYONE
    /// lock the operator out of break-glass login (S22). An IP that already
    /// logged in to that account, and loopback, stay admitted; unknown IPs
    /// stay locked.
    #[tokio::test]
    async fn account_lockout_spares_known_good_and_loopback_ips() {
        let rl = RateLimiter::new(100, Duration::from_secs(60), Duration::from_secs(60))
            .with_account_policy(3, Duration::from_secs(60), Duration::from_secs(60));
        // Direct TCP peer `ip`, optionally with forwarding headers.
        let enter_with = |ip: &'static str, headers: axum::http::HeaderMap| {
            let rl = &rl;
            async move {
                RateLimitGuard::enter_with_account(
                    rl,
                    &headers,
                    Some(ip.parse().unwrap()),
                    "bootstrap",
                    true,
                    "t",
                )
                .await
            }
        };
        let enter = |ip: &'static str| enter_with(ip, axum::http::HeaderMap::new());
        // The operator logs in once from their usual IP.
        enter("203.0.113.10").await.unwrap().record_proven();
        // A botnet burns the account budget from fresh IPs.
        for i in 1..=3 {
            let ip: &'static str = Box::leak(format!("198.51.100.{i}").into_boxed_str());
            enter(ip).await.unwrap().record_failure();
        }
        assert!(
            enter("198.51.100.200").await.is_err(),
            "unknown IP stays locked"
        );
        assert!(
            enter("203.0.113.10").await.is_ok(),
            "known-good IP is spared"
        );
        assert!(
            enter("127.0.0.1").await.is_ok(),
            "direct local request (loopback peer, no forwarding header) is spared"
        );
        assert!(enter("::1").await.is_ok(), "IPv6 loopback, direct");
        // A same-host reverse proxy that is not trusted: the peer is
        // loopback, but the request carries forwarding headers, so it is
        // internet traffic and the lock applies.
        for name in ["x-forwarded-for", "forwarded", "x-real-ip"] {
            let value = if name == "forwarded" {
                "for=198.51.100.9"
            } else {
                "198.51.100.9"
            };
            assert!(
                enter_with("127.0.0.1", hdrs(&[(name, value)]))
                    .await
                    .is_err(),
                "loopback peer + {name} stays locked"
            );
        }
        // The operator's login while locked keeps the lock for everyone else.
        enter("203.0.113.10").await.unwrap().record_proven();
        assert!(enter("198.51.100.201").await.is_err(), "lock not reset");
    }

    /// A trusted proxy that APPENDS its own `X-Forwarded-For` line (HAProxy
    /// `option forwardfor`) leaves the client's forged line first. The whole
    /// chain is every line in order; reading only the first line let the
    /// client pick its IP (S13).
    #[test]
    fn resolve_client_ip_reads_every_xff_line() {
        let mut h = axum::http::HeaderMap::new();
        h.append("x-forwarded-for", "10.9.9.9".parse().unwrap());
        h.append("x-forwarded-for", "198.51.100.7".parse().unwrap());
        let proxy = ip("10.0.0.5");
        let trusted = vec![cidr("10.0.0.0/8")];
        assert_eq!(
            resolve_client_ip(&h, Some(proxy), true, &trusted),
            Some(ip("198.51.100.7"))
        );
        // Several lines, each with several hops: still right-to-left.
        let mut h = axum::http::HeaderMap::new();
        h.append("x-forwarded-for", "1.1.1.1, 10.1.1.1".parse().unwrap());
        h.append("x-forwarded-for", "203.0.113.4, 10.2.2.2".parse().unwrap());
        assert_eq!(
            resolve_client_ip(&h, Some(proxy), true, &trusted),
            Some(ip("203.0.113.4"))
        );
    }

    #[test]
    fn resolve_client_ip_truth_table() {
        let proxy = ip("10.0.0.1"); // a trusted proxy peer
        let trusted = vec![cidr("10.0.0.0/8")];
        let xff = |v: &str| hdrs(&[("x-forwarded-for", v)]);

        // trust=false → headers ignored, peer wins.
        assert_eq!(
            resolve_client_ip(&xff("1.2.3.4"), Some(proxy), false, &trusted),
            Some(proxy)
        );
        // trust + trusted peer → real client is the rightmost non-trusted XFF hop.
        assert_eq!(
            resolve_client_ip(&xff("203.0.113.9, 10.0.0.5"), Some(proxy), true, &trusted),
            Some(ip("203.0.113.9"))
        );
        // Attacker prepends a forged hop: "evil, realclient" via a trusted proxy.
        // right-to-left walk returns the rightmost non-trusted = the real client.
        assert_eq!(
            resolve_client_ip(&xff("9.9.9.9, 203.0.113.9"), Some(proxy), true, &trusted),
            Some(ip("203.0.113.9"))
        );
        // UNtrusted peer with a spoofed XFF → header ignored, peer wins.
        let attacker = ip("203.0.113.50");
        assert_eq!(
            resolve_client_ip(&xff("1.1.1.1"), Some(attacker), true, &trusted),
            Some(attacker)
        );
        // trusted peer, every XFF hop trusted → the leftmost hop (the address
        // the outermost trusted proxy saw), never the client-writable
        // X-Real-IP a proxy may pass through untouched.
        let all_trusted = hdrs(&[
            ("x-forwarded-for", "10.0.0.7, 10.0.0.5"),
            ("x-real-ip", "198.51.100.2"),
        ]);
        assert_eq!(
            resolve_client_ip(&all_trusted, Some(proxy), true, &trusted),
            Some(ip("10.0.0.7"))
        );
        // trusted peer, no XFF → its X-Real-IP (nginx often sets only
        // that), else the peer.
        assert_eq!(
            resolve_client_ip(
                &hdrs(&[("x-real-ip", "198.51.100.2")]),
                Some(proxy),
                true,
                &trusted
            ),
            Some(ip("198.51.100.2"))
        );
        assert_eq!(
            resolve_client_ip(
                &hdrs(&[("x-real-ip", "garbage")]),
                Some(proxy),
                true,
                &trusted
            ),
            Some(proxy)
        );
        // UNtrusted peer → X-Real-IP ignored.
        let attacker = ip("203.0.113.50");
        assert_eq!(
            resolve_client_ip(
                &hdrs(&[("x-real-ip", "198.51.100.2")]),
                Some(attacker),
                true,
                &trusted
            ),
            Some(attacker)
        );
        // auth-2/auth-7: trust=true but NO trusted CIDRs → the peer. The
        // first XFF element is client-written; there is no legacy path.
        assert_eq!(
            resolve_client_ip(&xff("203.0.113.9, 10.0.0.5"), Some(proxy), true, &[]),
            Some(proxy)
        );
        // ... and X-Real-IP is not read either: the peer is not known to be a proxy.
        assert_eq!(
            resolve_client_ip(
                &hdrs(&[("x-real-ip", "198.51.100.2")]),
                Some(proxy),
                true,
                &[]
            ),
            Some(proxy)
        );
    }

    proptest::proptest! {
        /// The XFF walk against a real proxy chain: the client writes any
        /// XFF lines and X-Real-IP it likes (IPs, trusted-looking hops,
        /// garbage), a trusted proxy then appends the address it saw, as a
        /// new line (HAProxy `option forwardfor`) or on the last line (nginx
        /// `$proxy_add_x_forwarded_for`), and more trusted hops may follow;
        /// or it sets only X-Real-IP. The resolved client is the address the
        /// first proxy saw, never a forged hop, and never a client-written
        /// X-Real-IP next to an XFF (XFF wins).
        #[test]
        fn xff_walk_returns_the_address_the_proxy_saw(
            real in (0u8..=255, 0u8..=255, 0u8..=255, 1u8..=254),
            forged in proptest::collection::vec(proptest::prop_oneof![
                proptest::strategy::Just("10.0.0.7".to_string()),
                proptest::strategy::Just("1.2.3.4".to_string()),
                proptest::strategy::Just("unknown".to_string()),
                proptest::strategy::Just("1.2.3.4:80".to_string()),
                proptest::strategy::Just(" ".to_string()),
                proptest::strategy::Just("::ffff:10.0.0.9".to_string()),
                "[0-9a-f:., ]{0,12}",
            ], 0..4),
            forged_lines in 0usize..3,
            // 0: the proxy appends a new XFF line, 1: it extends the last
            // line, 2: it sets no XFF but sets X-Real-IP to the client
            // (nginx `proxy_set_header X-Real-IP $remote_addr`).
            proxy_mode in 0u8..3,
            inner_hops in proptest::collection::vec(1u8..=254, 0..3),
            real_ip_header in proptest::arbitrary::any::<bool>(),
        ) {
            let client = IpAddr::V4(Ipv4Addr::new(real.0, real.1, real.2, real.3));
            let trusted = vec![cidr("10.0.0.0/8")];
            proptest::prop_assume!(!trusted[0].contains(&client));
            let mut h = axum::http::HeaderMap::new();
            let per_line = forged.len().div_ceil(forged_lines.max(1));
            let lines: Vec<String> = if forged_lines == 0 {
                Vec::new()
            } else {
                forged.chunks(per_line.max(1)).map(|c| c.join(",")).collect()
            };
            let mut lines = lines;
            let peer = Some(ip("10.0.0.1"));
            let expected = Some(client);
            match proxy_mode {
                2 => lines.clear(),
                1 if !lines.is_empty() => {
                    let last = lines.pop().unwrap();
                    lines.push(format!("{last}, {client}"));
                }
                _ => lines.push(client.to_string()),
            }
            if proxy_mode != 2 {
                for hop in &inner_hops {
                    lines.push(format!("10.1.0.{hop}"));
                }
            }
            for line in &lines {
                if let Ok(v) = axum::http::HeaderValue::from_str(line) {
                    h.append("x-forwarded-for", v);
                } else {
                    return Ok(());
                }
            }
            if proxy_mode == 2 {
                // The proxy's X-Real-IP replaces any the client sent.
                h.insert("x-real-ip", client.to_string().parse().unwrap());
            } else if real_ip_header {
                // The client's own X-Real-IP, passed through: XFF wins.
                h.insert("x-real-ip", "6.6.6.6".parse().unwrap());
            }
            proptest::prop_assert_eq!(resolve_client_ip(&h, peer, true, &trusted), expected);
        }

        #[test]
        fn resolve_client_ip_untrusted_peer_never_honors_headers(
            a in 0u8..=255, b in 0u8..=255, c in 0u8..=255, d in 0u8..=255,
        ) {
            // An UNtrusted peer must always resolve to the peer itself,
            // regardless of any forged XFF — the anti-spoof core invariant.
            let attacker = IpAddr::V4(Ipv4Addr::new(a, b, c, d));
            let trusted = vec![cidr("10.0.0.0/8")];
            if trusted.iter().any(|n| n.contains(&attacker)) { return Ok(()); } // skip trusted
            for h in [
                hdrs(&[("x-forwarded-for", "1.2.3.4, 5.6.7.8"), ("x-real-ip", "9.9.9.9")]),
                hdrs(&[("x-real-ip", "9.9.9.9")]),
            ] {
                proptest::prop_assert_eq!(
                    resolve_client_ip(&h, Some(attacker), true, &trusted),
                    Some(normalize_ip(attacker))
                );
            }
        }
    }

    #[test]
    fn test_extract_client_ip_ignores_xff_by_default() {
        let _g = env_lock();
        PROXY_TRUST.store(None);
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("x-forwarded-for", "1.2.3.4".parse().unwrap());
        let ip = extract_client_ip_with_peer(&headers, None);
        assert_eq!(
            ip, None,
            "XFF should be ignored by default (DGP_TRUST_PROXY_HEADERS=false)"
        );
    }

    #[test]
    fn test_extract_client_ip_without_headers() {
        let headers = axum::http::HeaderMap::new();
        let ip = extract_client_ip_with_peer(&headers, None);
        assert_eq!(ip, None, "should return None when no proxy headers present");
    }

    #[test]
    fn test_extract_client_ip_uses_peer_when_proxy_headers_untrusted() {
        let _g = env_lock();
        PROXY_TRUST.store(None);
        let headers = axum::http::HeaderMap::new();
        let peer = Some(IpAddr::V4(Ipv4Addr::new(10, 1, 2, 3)));
        assert_eq!(extract_client_ip_with_peer(&headers, peer), peer);
    }

    #[test]
    fn test_allows_under_limit() {
        let limiter = RateLimiter::new(3, Duration::from_secs(60), Duration::from_secs(120));
        let ip = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1));

        assert!(!limiter.is_limited(&ip));
        assert!(!limiter.record_failure(&ip)); // 1st failure
        assert!(!limiter.record_failure(&ip)); // 2nd failure
        assert!(!limiter.is_limited(&ip));
    }

    #[test]
    fn test_blocks_at_limit() {
        let limiter = RateLimiter::new(3, Duration::from_secs(60), Duration::from_secs(120));
        let ip = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1));

        assert!(!limiter.record_failure(&ip)); // 1
        assert!(!limiter.record_failure(&ip)); // 2
        assert!(limiter.record_failure(&ip)); // 3 — now locked
        assert!(limiter.is_limited(&ip));
    }

    /// Review B2: a success proves one secret; the per-IP count holds the
    /// guesses at every secret the address tried, so a success never
    /// clears it. The proven account's own count still clears.
    #[tokio::test]
    async fn a_proven_success_keeps_the_ip_failure_count() {
        let limiter = RateLimiter::new(10, Duration::from_secs(60), Duration::from_secs(120));
        let headers = axum::http::HeaderMap::new();
        let ip = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 7));
        let peer = Some(ip);
        for _ in 0..2 {
            RateLimitGuard::enter(&limiter, &headers, peer, "t")
                .await
                .unwrap()
                .record_failure();
        }
        let guard =
            RateLimitGuard::enter_with_account(&limiter, &headers, peer, "alice", true, "t")
                .await
                .unwrap();
        guard.record_failure();
        assert_eq!(limiter.failure_count(&ip), 3);
        guard.record_proven();
        assert_eq!(
            limiter.failure_count(&ip),
            3,
            "a success cleared the IP count"
        );
        assert!(!limiter.is_limited_account("alice", true, &TEST_IP));
    }

    #[test]
    fn test_different_ips_independent() {
        let limiter = RateLimiter::new(2, Duration::from_secs(60), Duration::from_secs(120));
        let ip1 = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1));
        let ip2 = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2));

        assert!(!limiter.record_failure(&ip1)); // 1st for ip1
        assert!(limiter.record_failure(&ip1)); // 2nd for ip1 — locked
        assert!(!limiter.is_limited(&ip2)); // ip2 unaffected
        assert!(!limiter.record_failure(&ip2)); // 1st for ip2 — ok
    }

    #[test]
    fn test_cleanup_expired() {
        let limiter = RateLimiter::new(3, Duration::from_millis(10), Duration::from_millis(10));
        let ip = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1));

        limiter.record_failure(&ip);
        assert_eq!(limiter.entries.len(), 1);

        // Wait for window to expire
        std::thread::sleep(Duration::from_millis(20));
        limiter.cleanup_expired();
        assert_eq!(limiter.entries.len(), 0);
    }

    #[test]
    fn test_normalize_ipv4_mapped_ipv6_collapses_to_v4() {
        // The two representations of the same host must hash into the same
        // rate-limit bucket; otherwise an attacker doubles their brute-force
        // budget by alternating forms in X-Forwarded-For.
        let v4 = IpAddr::V4(Ipv4Addr::new(1, 2, 3, 4));
        let mapped: IpAddr = "::ffff:1.2.3.4".parse().unwrap();
        assert!(matches!(mapped, IpAddr::V6(_))); // precondition
        assert_eq!(normalize_ip(mapped), v4);
        assert_eq!(normalize_ip(v4), v4);
    }

    #[test]
    fn test_normalize_ip_passes_through_non_mapped_v6() {
        let pure_v6: IpAddr = "2001:db8::1".parse().unwrap();
        assert_eq!(normalize_ip(pure_v6), pure_v6);
    }

    #[test]
    fn test_extract_client_ip_collapses_v4_mapped_from_xff() {
        let _g = env_lock();
        let _t = TrustGuard::install(true, "10.0.0.0/8");
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("x-forwarded-for", "::ffff:1.2.3.4".parse().unwrap());
        let ip =
            extract_client_ip_with_peer(&headers, Some(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))))
                .unwrap();
        assert_eq!(ip, IpAddr::V4(Ipv4Addr::new(1, 2, 3, 4)));
    }

    /// Access key ids are client text: the map of (address, key id) entries
    /// stays under its cap, whatever ids an attacker sends.
    #[test]
    fn key_entries_stay_under_their_cap() {
        let mut limiter = RateLimiter::new(100, Duration::from_secs(60), Duration::from_secs(120));
        limiter.keys_mut().max = 100;
        let ip = IpAddr::V4(Ipv4Addr::new(9, 9, 9, 9));
        for n in 0..1_000 {
            limiter.record_key_failure(&ip, &format!("AKGUESS{n}"));
            assert!(limiter.keys.len() <= 100, "after {n} ids");
        }
        // A long id costs the same as a short one: the entry holds a digest.
        let fresh = RateLimiter::new(100, Duration::from_secs(60), Duration::from_secs(120));
        let long = "A".repeat(1 << 16);
        fresh.record_key_failure(&ip, &long);
        assert_eq!(fresh.key_failure_count(&ip, &long), 1);
    }

    /// A full map keeps every live entry; a failure of a new pair is not
    /// counted, is no lockout, and waits the longest delay.
    #[test]
    fn a_full_key_map_keeps_lockouts_and_answers_a_new_pair_with_its_own_refusal() {
        let mut limiter = RateLimiter::new(3, Duration::from_secs(60), Duration::from_secs(120));
        limiter.keys_mut().max = 40;
        let ip = IpAddr::V4(Ipv4Addr::new(9, 9, 9, 9));
        for _ in 0..3 {
            limiter.record_key_failure(&ip, "AKLOCKED");
        }
        assert!(limiter.key_lockout_remaining(&ip, "AKLOCKED").is_some());
        for n in 0..500 {
            limiter.record_key_failure(&ip, &format!("AKGUESS{n}"));
        }
        assert!(limiter.key_lockout_remaining(&ip, "AKLOCKED").is_some());
        assert!(limiter.keys.len() <= 40);
        let state = limiter.key_state(&ip, "AKGUESS499");
        assert!(state.table_full && state.count == 0, "{state:?}");
        assert!(!limiter.record_key_failure(&ip, "AKGUESS499"));
        assert_eq!(limiter.key_lockout_remaining(&ip, "AKGUESS499"), None);
        assert_eq!(
            limiter.key_progressive_delay(&ip, "AKGUESS499"),
            MAX_PROGRESSIVE_DELAY
        );
        // An entry that was there before the table filled still counts.
        assert_eq!(limiter.key_failure_count(&ip, "AKGUESS0"), 1);
    }

    /// One address past its own cap counts its new key ids in one shared
    /// entry, which locks like any other; another address still gets room.
    #[test]
    fn an_address_past_its_cap_shares_one_entry() {
        let mut limiter = RateLimiter::new(5, Duration::from_secs(60), Duration::from_secs(120));
        limiter.keys_mut().max_per_peer = 4;
        let (a, b) = (
            IpAddr::V4(Ipv4Addr::new(9, 9, 9, 9)),
            IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)),
        );
        for n in 0..4 {
            limiter.record_key_failure(&a, &format!("AKOWN{n}"));
        }
        for n in 0..4 {
            assert!(!limiter.record_key_failure(&a, &format!("AKMORE{n}")));
        }
        assert!(
            limiter.record_key_failure(&a, "AKMORE4"),
            "5 shared failures lock"
        );
        assert!(limiter.key_lockout_remaining(&a, "AKANYOTHER").is_some());
        assert_eq!(limiter.key_failure_count(&a, "AKOWN0"), 1);
        assert_eq!(limiter.keys.len(), 5);
        limiter.record_key_failure(&b, "AKB");
        assert_eq!(limiter.key_failure_count(&b, "AKB"), 1);
    }

    /// Only expiry makes room in a full table, and the per-address counts follow it.
    #[test]
    fn a_full_key_map_makes_room_only_when_entries_expire() {
        let mut limiter =
            RateLimiter::new(100, Duration::from_millis(50), Duration::from_millis(50));
        limiter.keys_mut().max = 4;
        limiter.keys_mut().sweep_every = Duration::ZERO;
        let ip = IpAddr::V4(Ipv4Addr::new(9, 9, 9, 9));
        for n in 0..4 {
            limiter.record_key_failure(&ip, &format!("AKOLD{n}"));
        }
        assert!(limiter.key_state(&ip, "AKNEW").table_full);
        std::thread::sleep(Duration::from_millis(80));
        limiter.record_key_failure(&ip, "AKNEW");
        assert_eq!(limiter.key_failure_count(&ip, "AKNEW"), 1);
        assert_eq!(limiter.keys.len(), 1);
        assert_eq!(*limiter.keys.per_peer.get(&ip).unwrap(), 1);
    }

    /// A flood of new key ids, from the same address or another one, never
    /// ends or resets the count of a pair that is counting.
    #[test]
    fn a_flood_of_new_key_ids_never_resets_a_count() {
        let mut limiter = RateLimiter::new(5, Duration::from_secs(60), Duration::from_secs(120));
        limiter.keys_mut().max = 40;
        let (a, b) = (
            IpAddr::V4(Ipv4Addr::new(9, 9, 9, 9)),
            IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)),
        );
        for _ in 0..3 {
            limiter.record_key_failure(&a, "AKTARGET");
        }
        for n in 0..500 {
            limiter.record_key_failure(&a, &format!("AKGUESS{n}"));
            limiter.record_key_failure(&b, &format!("AKGUESS{n}"));
        }
        assert!(limiter.keys.len() <= 40);
        assert_eq!(limiter.key_failure_count(&a, "AKTARGET"), 3);
        limiter.record_key_failure(&a, "AKTARGET");
        assert!(
            limiter.record_key_failure(&a, "AKTARGET"),
            "the 5th failure locks"
        );
        assert!(limiter.key_lockout_remaining(&a, "AKTARGET").is_some());
    }

    /// Both caps hold while many threads make new entries at once.
    #[test]
    fn the_caps_hold_under_concurrency() {
        let mut limiter = RateLimiter::new(100, Duration::from_secs(60), Duration::from_secs(120));
        limiter.keys_mut().max = 64;
        limiter.keys_mut().max_per_peer = 8;
        std::thread::scope(|scope| {
            for t in 0..16u8 {
                let limiter = &limiter;
                scope.spawn(move || {
                    for n in 0..200 {
                        let ip = IpAddr::V4(Ipv4Addr::new(10, 0, t % 4, n % 16));
                        limiter.record_key_failure(&ip, &format!("AK{t}-{n}"));
                    }
                });
            }
        });
        assert!(limiter.keys.len() <= 64, "{}", limiter.keys.len());
        assert!(limiter.keys.per_peer.iter().all(|n| *n <= 8));
        let own: usize = limiter.keys.per_peer.iter().map(|n| *n).sum();
        let shared = limiter.keys.entries.iter().filter(|c| c.shared).count();
        assert_eq!(own + shared, limiter.keys.len());
    }

    /// A flood of new account names, from one address or many, never ends
    /// or resets the count of an account, and the table keeps its cap.
    #[test]
    fn a_flood_of_new_account_names_never_resets_an_account_count() {
        let mut limiter = RateLimiter::new(100, Duration::from_secs(60), Duration::from_secs(120))
            .with_account_policy(5, Duration::from_secs(60), Duration::from_secs(120));
        limiter.accounts_mut().max = 40;
        let ip = |n: u8| IpAddr::V4(Ipv4Addr::new(9, 9, 9, n));
        for _ in 0..3 {
            limiter.record_failure_account("bootstrap", true, &ip(1));
        }
        for n in 0..500 {
            limiter.record_failure_account(&format!("AKA{n}"), false, &ip(1));
            limiter.record_failure_account(&format!("AKB{n}"), false, &ip(2));
        }
        assert!(limiter.unknown_accounts.len() <= 40);
        // One account from every address: another address sees the same count.
        let state = limiter.account_state("bootstrap", true, &ip(3)).unwrap();
        assert_eq!((state.count, state.table_full), (3, false));
        limiter.record_failure_account("bootstrap", true, &ip(3));
        assert!(
            limiter.record_failure_account("bootstrap", true, &ip(2)),
            "the 5th locks"
        );
        assert!(limiter.is_limited_account("bootstrap", true, &ip(4)));
        let full = limiter.account_state("AKNEW", false, &ip(4)).unwrap();
        assert!(full.table_full && !limiter.record_failure_account("AKNEW", false, &ip(4)));
    }

    /// With the production caps, 70,000 names from 256 addresses fill the
    /// table to its cap and no further.
    #[test]
    fn the_account_table_stops_at_its_cap() {
        let limiter = RateLimiter::new(100, Duration::from_secs(60), Duration::from_secs(120))
            .with_account_policy(5, Duration::from_secs(60), Duration::from_secs(120));
        limiter.record_failure_account("bootstrap", true, &TEST_IP);
        for n in 0..70_000u32 {
            let ip = IpAddr::V4(Ipv4Addr::new(10, 1, (n % 256) as u8, 1));
            limiter.record_failure_account(&format!("AKFLOOD{n}"), false, &ip);
        }
        assert!(limiter.unknown_accounts.len() <= MAX_TABLE_ENTRIES);
        assert_eq!(
            limiter
                .account_state("bootstrap", true, &TEST_IP)
                .unwrap()
                .count,
            1
        );
    }

    /// A proven sign-in ends the count of its account; an unknown name never
    /// enters the table of known accounts.
    #[test]
    fn a_proven_sign_in_ends_the_account_count() {
        let limiter = RateLimiter::new(100, Duration::from_secs(60), Duration::from_secs(120));
        limiter.record_failure_account("alice", true, &TEST_IP);
        limiter.record_failure_account("AKNOBODY", false, &TEST_IP);
        assert_eq!(limiter.known_accounts.len(), 1);
        limiter.record_success_account("alice");
        assert_eq!(
            limiter
                .account_state("alice", true, &TEST_IP)
                .unwrap()
                .count,
            0
        );
        assert_eq!(limiter.unknown_accounts.len(), 1);
    }

    /// The bootstrap account counts in its own table: a table of unknown
    /// names that client text filled never stops its count.
    #[test]
    fn bootstrap_counts_while_the_unknown_account_table_is_full() {
        let mut limiter = RateLimiter::new(100, Duration::from_secs(60), Duration::from_secs(120))
            .with_account_policy(3, Duration::from_secs(60), Duration::from_secs(120));
        limiter.accounts_mut().max = 4;
        for n in 0..4u8 {
            let ip = IpAddr::V4(Ipv4Addr::new(10, 0, 0, n));
            limiter.record_failure_account(&format!("AKRANDOM{n}"), false, &ip);
        }
        let ip = IpAddr::V4(Ipv4Addr::new(10, 9, 9, 9));
        assert!(
            limiter
                .account_state("AKMORE", false, &ip)
                .unwrap()
                .table_full
        );
        for _ in 0..3 {
            limiter.record_failure_account("bootstrap", true, &ip);
        }
        assert!(limiter.is_limited_account("bootstrap", true, &ip));
    }

    fn bearer_failure(limiter: &RateLimiter, ip: IpAddr) -> Failed {
        limiter
            .begin(ip, &[Scope::Fixed(FixedKey::MetricsBearer)])
            .fail()
    }

    /// The metrics bearer counts per address in its own table: a full key
    /// table never stops its count.
    #[test]
    fn the_bearer_counts_while_the_key_table_is_full() {
        let mut limiter = RateLimiter::new(3, Duration::from_secs(60), Duration::from_secs(120));
        limiter.keys_mut().max = 4;
        for n in 0..4u8 {
            limiter.record_key_failure(&IpAddr::V4(Ipv4Addr::new(10, 0, 0, n)), "AKRANDOM");
        }
        let ip = IpAddr::V4(Ipv4Addr::new(10, 9, 9, 9));
        assert!(limiter.key_state(&ip, "AKMORE").table_full);
        for _ in 0..3 {
            bearer_failure(&limiter, ip);
        }
        assert!(limiter
            .fixed_state(&ip, FixedKey::MetricsBearer)
            .lockout
            .is_some());
    }

    /// Failed S3 signatures of many key ids from one address never lock the
    /// metrics bearer of that address.
    #[test]
    fn an_s3_flood_never_locks_the_bearer_of_its_address() {
        let mut limiter = RateLimiter::new(3, Duration::from_secs(60), Duration::from_secs(120));
        limiter.keys_mut().max_per_peer = 4;
        let ip = IpAddr::V4(Ipv4Addr::new(10, 9, 9, 9));
        for n in 0..10 {
            limiter.record_key_failure(&ip, &format!("AKRANDOM{n}"));
        }
        let bearer = limiter.begin(ip, &[Scope::Fixed(FixedKey::MetricsBearer)]);
        assert_eq!(bearer.refusal(), None);
        assert_eq!(limiter.fixed_state(&ip, FixedKey::MetricsBearer).count, 0);
    }

    /// Checks in flight hold places of the per-IP budget: of 10 checks that
    /// run at once, only `max` start. Places given back count nothing.
    #[tokio::test]
    async fn checks_in_flight_count_against_the_ip_limit() {
        let limiter = RateLimiter::new(3, Duration::from_secs(60), Duration::from_secs(120));
        let ip = IpAddr::V4(Ipv4Addr::new(10, 9, 9, 9));
        let headers = axum::http::HeaderMap::new();
        let mut entered = Vec::new();
        for _ in 0..10 {
            match RateLimitGuard::enter(&limiter, &headers, Some(ip), "t").await {
                Ok(g) => entered.push(g),
                Err(blocked) => assert_eq!(blocked.retry_after, MAX_PROGRESSIVE_DELAY),
            }
        }
        assert_eq!(entered.len(), 3);
        drop(entered);
        assert_eq!(limiter.failure_count(&ip), 0);
        let guard = RateLimitGuard::enter(&limiter, &headers, Some(ip), "t")
            .await
            .unwrap();
        guard.record_failure();
        guard.record_failure();
        assert_eq!(limiter.failure_count(&ip), 1, "an attempt settles once");
    }

    /// Checks in flight hold places of the account budget, from every address.
    #[tokio::test]
    async fn checks_in_flight_count_against_the_account_limit() {
        let limiter = RateLimiter::new(100, Duration::from_secs(60), Duration::from_secs(120))
            .with_account_policy(3, Duration::from_secs(60), Duration::from_secs(120));
        let headers = axum::http::HeaderMap::new();
        let mut entered = Vec::new();
        for n in 0..10u8 {
            let peer = Some(IpAddr::V4(Ipv4Addr::new(10, 0, 1, n)));
            if let Ok(g) =
                RateLimitGuard::enter_with_account(&limiter, &headers, peer, "bootstrap", true, "t")
                    .await
            {
                entered.push(g);
            }
        }
        assert_eq!(entered.len(), 3);
    }

    /// Checks in flight of one (address, key id) hold places too; a verified
    /// check gives its place back, a failed one counts once.
    #[test]
    fn checks_in_flight_count_against_the_key_limit() {
        let limiter = RateLimiter::new(3, Duration::from_secs(60), Duration::from_secs(120));
        let ip = IpAddr::V4(Ipv4Addr::new(10, 9, 9, 9));
        let attempts: Vec<_> = (0..10)
            .map(|_| limiter.begin(ip, &[Scope::Key("AKEXAMPLE")]))
            .collect();
        let held = attempts.iter().filter(|a| a.refusal().is_none()).count();
        assert_eq!(held, 3);
        attempts[0].release();
        attempts[1].fail();
        assert_eq!(limiter.key_failure_count(&ip, "AKEXAMPLE"), 1);
        drop(attempts);
        assert_eq!(
            limiter.begin(ip, &[Scope::Key("AKEXAMPLE")]).refusal(),
            None
        );
    }

    /// An entry with a place in flight is never swept, so the place is
    /// settled on the entry that holds it.
    #[test]
    fn a_held_place_keeps_its_entry() {
        let limiter = RateLimiter::new(3, Duration::from_millis(0), Duration::from_millis(0));
        let ip = IpAddr::V4(Ipv4Addr::new(10, 9, 9, 9));
        let attempt = limiter.begin(ip, &[Scope::Address, Scope::Fixed(FixedKey::FormPost)]);
        limiter.cleanup_expired();
        assert_eq!(limiter.entries.len(), 1);
        assert_eq!(limiter.fixed.len(), 1);
        drop(attempt);
        limiter.cleanup_expired();
        assert!(limiter.entries.is_empty() && limiter.fixed.is_empty());
    }

    fn addr(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn account_scope(subject: &str, known: bool) -> Scope<'_> {
        Scope::Account {
            subject,
            known,
            exempt: false,
        }
    }

    /// A limiter whose unknown-account table (cap 2) is full.
    fn limiter_with_full_unknown_table() -> RateLimiter {
        let mut rl = RateLimiter::new(100, Duration::from_secs(300), Duration::from_secs(600));
        rl.accounts_mut().max = 2;
        for (i, name) in ["junk-a", "junk-b"].iter().enumerate() {
            let ip = addr(&format!("198.51.100.{}", i + 1));
            rl.begin(ip, &[Scope::Address, account_scope(name, false)])
                .fail();
        }
        rl
    }

    /// While the unknown-account table is full, a known account and an
    /// unknown name wait the same before the check.
    #[test]
    fn a_full_unknown_table_gives_known_and_unknown_names_one_wait() {
        let rl = limiter_with_full_unknown_table();
        let probe = addr("203.0.113.9");
        let known = rl.begin(
            probe,
            &[Scope::Address, account_scope("AKIAREALUSER0000", true)],
        );
        let unknown = rl.begin(
            probe,
            &[Scope::Address, account_scope("AKIANOSUCHUSER00", false)],
        );
        assert_eq!(unknown.delay(), MAX_PROGRESSIVE_DELAY);
        assert_eq!(known.delay(), unknown.delay());
    }

    /// The same through the sign-in guard of `login-as`, on the paused clock.
    #[tokio::test(start_paused = true)]
    async fn the_login_as_guard_waits_the_same_for_known_and_unknown_names() {
        let rl = limiter_with_full_unknown_table();
        let headers = axum::http::HeaderMap::new();
        let peer = Some(addr("203.0.113.9"));
        let mut waits = Vec::new();
        for (name, known) in [("AKIAREALUSER0000", true), ("AKIANOSUCHUSER00", false)] {
            let t0 = tokio::time::Instant::now();
            let g =
                RateLimitGuard::enter_with_account(&rl, &headers, peer, name, known, "login_as")
                    .await
                    .expect("not refused");
            waits.push(t0.elapsed());
            g.record_failure();
        }
        assert_eq!(waits[0], waits[1]);
    }

    /// A sign-in dropped during its progressive delay gives its places back.
    #[tokio::test(start_paused = true)]
    async fn a_cancelled_sign_in_gives_its_places_back() {
        let rl = RateLimiter::new(100, Duration::from_secs(300), Duration::from_secs(600));
        let ip = addr("203.0.113.7");
        for i in 0..16 {
            let name = format!("unknown-name-{i}");
            rl.begin(ip, &[Scope::Address, account_scope(&name, false)])
                .fail();
        }
        let headers = axum::http::HeaderMap::new();
        let fut =
            RateLimitGuard::enter_with_account(&rl, &headers, Some(ip), "bootstrap", true, "admin");
        let r = tokio::time::timeout(Duration::from_secs(1), fut).await;
        assert!(r.is_err(), "still in its delay");
        assert_eq!(
            rl.known_accounts.get("bootstrap").map_or(0, |e| e.pending),
            0
        );
        let peer = crate::security::peer_bucket(ip);
        assert_eq!(rl.entries.get(&peer).unwrap().pending, 0);
    }

    /// A panic during the check gives the places back.
    #[test]
    fn a_panic_gives_the_places_back() {
        let rl = RateLimiter::new(100, Duration::from_secs(300), Duration::from_secs(600));
        let rl2 = rl.clone();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _a = rl2.begin(
                addr("203.0.113.8"),
                &[Scope::Address, account_scope("bootstrap", true)],
            );
            panic!("a handler panics during the check");
        }));
        assert!(r.is_err());
        assert_eq!(
            rl.known_accounts.get("bootstrap").map_or(0, |e| e.pending),
            0
        );
    }

    /// A limiter whose unknown-account table (cap `cap`) has one free place.
    fn limiter_with_one_free_place(cap: usize) -> RateLimiter {
        let mut rl = RateLimiter::new(100, Duration::from_secs(300), Duration::from_secs(600));
        rl.accounts_mut().max = cap;
        for i in 0..cap - 1 {
            let ip = addr(&format!("198.51.100.{}", i + 1));
            let name = format!("junk-{i}");
            rl.begin(ip, &[Scope::Address, account_scope(&name, false)])
                .fail();
        }
        rl
    }

    /// An unknown name that takes the last free place waits as a known one.
    #[test]
    fn the_last_free_place_gives_known_and_unknown_names_one_wait() {
        let (a, b) = (
            limiter_with_one_free_place(3),
            limiter_with_one_free_place(3),
        );
        let probe = addr("203.0.113.9");
        let known = a.begin(
            probe,
            &[Scope::Address, account_scope("AKIAREALUSER0000", true)],
        );
        let unknown = b.begin(
            probe,
            &[Scope::Address, account_scope("AKIANOSUCHUSER00", false)],
        );
        assert_eq!(known.delay(), unknown.delay());
    }

    /// A full table with one expired entry: the sweep frees it before either name is judged.
    fn limiter_full_with_one_expired_entry() -> RateLimiter {
        let mut rl = RateLimiter::new(100, Duration::from_secs(300), Duration::from_secs(600))
            .with_account_policy(10, Duration::from_secs(2), Duration::from_secs(2));
        rl.accounts_mut().max = 2;
        rl.begin(
            addr("198.51.100.1"),
            &[Scope::Address, account_scope("junk-a", false)],
        )
        .fail();
        std::thread::sleep(Duration::from_millis(1200));
        rl.begin(
            addr("198.51.100.2"),
            &[Scope::Address, account_scope("junk-b", false)],
        )
        .fail();
        rl
    }

    #[test]
    fn a_sweep_that_frees_a_place_gives_known_and_unknown_names_one_wait() {
        let (a, b) = std::thread::scope(|s| {
            let a = s.spawn(limiter_full_with_one_expired_entry);
            let b = s.spawn(limiter_full_with_one_expired_entry);
            (a.join().unwrap(), b.join().unwrap())
        });
        std::thread::sleep(Duration::from_millis(1000));
        let probe = addr("203.0.113.9");
        let known = a.begin(
            probe,
            &[Scope::Address, account_scope("AKIAREALUSER0000", true)],
        );
        let unknown = b.begin(
            probe,
            &[Scope::Address, account_scope("AKIANOSUCHUSER00", false)],
        );
        assert_eq!(known.delay(), unknown.delay());
    }

    /// The last free place through the sign-in guard of `login-as`.
    #[tokio::test(start_paused = true)]
    async fn the_login_as_guard_waits_the_same_at_the_last_free_place() {
        let headers = axum::http::HeaderMap::new();
        let peer = Some(addr("203.0.113.9"));
        let mut waits = Vec::new();
        for (name, known) in [("AKIAREALUSER0000", true), ("AKIANOSUCHUSER00", false)] {
            let rl = limiter_with_one_free_place(3);
            let t0 = tokio::time::Instant::now();
            let g =
                RateLimitGuard::enter_with_account(&rl, &headers, peer, name, known, "login_as")
                    .await
                    .expect("not refused");
            waits.push(t0.elapsed());
            g.record_failure();
        }
        assert_eq!(waits[0], waits[1]);
    }

    /// One IPv6 client owns a whole /64 and has a new address per
    /// connection, so every counter of the limiter (per key id and per
    /// address) counts the /64, like the listener's connection cap. An IPv4
    /// address, also in its IPv4-mapped form, counts by itself.
    #[test]
    fn the_limiter_counts_an_ipv6_client_by_its_64() {
        let ip = |s: &str| -> IpAddr { s.parse().unwrap() };
        let limiter = RateLimiter::new(3, Duration::from_secs(60), Duration::from_secs(120));
        for n in 0..3 {
            limiter.record_key_failure(&ip(&format!("2001:db8:1:2::{n:x}")), "AKONE");
            limiter.record_failure(&ip(&format!("2001:db8:1:2::{n:x}")));
        }
        let same_net = ip("2001:db8:1:2:ffff:eeee:dddd:cccc");
        assert!(limiter.key_lockout_remaining(&same_net, "AKONE").is_some());
        assert_eq!(limiter.key_failure_count(&same_net, "AKONE"), 3);
        assert!(limiter.is_limited(&same_net));
        assert_eq!(limiter.failure_count(&same_net), 3);
        let other_net = ip("2001:db8:1:3::1");
        assert!(limiter.key_lockout_remaining(&other_net, "AKONE").is_none());
        assert!(!limiter.is_limited(&other_net));
        // IPv4 and its mapped form are one address; two IPv4 addresses are two.
        limiter.record_key_failure(&ip("192.0.2.7"), "AKTWO");
        assert_eq!(
            limiter.key_failure_count(&ip("::ffff:192.0.2.7"), "AKTWO"),
            1
        );
        assert_eq!(limiter.key_failure_count(&ip("192.0.2.8"), "AKTWO"), 0);
    }

    /// Source guard: every per-peer count takes its bucket from
    /// `security::peer_bucket`, and nothing masks an IPv6 address on its own.
    #[test]
    fn every_per_peer_count_uses_the_one_bucket_rule() {
        crate::source_scan::subject::require_defined(
            "every_per_peer_count_uses_the_one_bucket_rule",
            &["peer_bucket"],
        );
        for (name, text) in [
            ("serve.rs", include_str!("serve.rs")),
            ("rate_limiter.rs", include_str!("rate_limiter.rs")),
        ] {
            let prod = &crate::source_scan::prod_head(text);
            assert!(prod.contains("security::peer_bucket("), "{name}");
            assert!(
                !prod.contains("u64::MAX"),
                "{name} builds its own IPv6 mask"
            );
        }
    }

    /// An existing and a missing key id count the same way: the state after
    /// a request sequence depends on the id as sent, never on whether the id
    /// exists (the limiter does not know).
    #[test]
    fn every_key_id_has_its_own_count_per_address() {
        let limiter = RateLimiter::new(5, Duration::from_secs(60), Duration::from_secs(120));
        let a = IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1));
        let b = IpAddr::V4(Ipv4Addr::new(2, 2, 2, 2));
        for _ in 0..4 {
            limiter.record_key_failure(&a, "AKONE");
        }
        assert_eq!(limiter.key_failure_count(&a, "AKONE"), 4);
        assert_eq!(limiter.key_failure_count(&a, "AKTWO"), 0);
        assert_eq!(limiter.key_failure_count(&b, "AKONE"), 0);
        assert!(limiter.record_key_failure(&a, "AKONE"));
        assert!(limiter.key_lockout_remaining(&a, "AKTWO").is_none());
    }

    /// Per-account bucket: same shape as per-IP but keyed on subject.
    /// `record_failure_account` returns true when lockout triggers.
    #[test]
    fn account_bucket_independent_from_ip_bucket() {
        let limiter = RateLimiter::new(100, Duration::from_secs(60), Duration::from_secs(120))
            .with_account_policy(3, Duration::from_secs(60), Duration::from_secs(120));
        let ip = IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1));

        assert!(!limiter.is_limited(&ip));
        assert!(!limiter.is_limited_account("bootstrap", true, &TEST_IP));

        // 3 failures against the same subject — even from different
        // IPs would trip the account bucket. We use the same IP here
        // just to prove the per-IP bucket is far from the per-IP cap
        // (100) yet the per-account bucket (3) hits lockout.
        for _ in 0..2 {
            assert!(!limiter.record_failure_account("bootstrap", true, &TEST_IP));
        }
        assert!(limiter.record_failure_account("bootstrap", true, &TEST_IP));
        assert!(limiter.is_limited_account("bootstrap", true, &TEST_IP));
        // Per-IP bucket was NOT touched — separate dimension.
        assert!(!limiter.is_limited(&ip));
    }

    /// Empty subject — caller didn't supply one — must short-circuit
    /// to "not limited" so endpoints that don't have an account
    /// dimension don't false-trigger.
    #[test]
    fn account_bucket_empty_subject_is_no_op() {
        let limiter = RateLimiter::new(100, Duration::from_secs(60), Duration::from_secs(120))
            .with_account_policy(1, Duration::from_secs(60), Duration::from_secs(120));
        assert!(!limiter.is_limited_account("", true, &TEST_IP));
        // Failure with empty subject must NOT enter the map.
        assert!(!limiter.record_failure_account("", true, &TEST_IP));
        assert!(!limiter.is_limited_account("", true, &TEST_IP));
    }

    /// Adversarial: distributed brute force against the SAME account
    /// from many IPs should be caught by the account bucket even
    /// when the per-IP bucket is wide open.
    #[test]
    fn account_bucket_catches_distributed_brute_force() {
        let limiter = RateLimiter::new(
            1000, // wide-open per-IP — irrelevant
            Duration::from_secs(60),
            Duration::from_secs(120),
        )
        .with_account_policy(5, Duration::from_secs(60), Duration::from_secs(120));

        // 5 different attacker IPs would each make 1 attempt against
        // the same subject. We don't need to materialise distinct
        // IpAddrs here: the per-IP bucket is wide open (1000) so
        // even hitting the SAME IP 5 times wouldn't trip it, and the
        // per-account bucket is keyed purely on the subject string.
        // The point of this test is that the account bucket trips
        // on the 5th attempt regardless of IP cardinality.
        for i in 1..=5u8 {
            let locked = limiter.record_failure_account("admin-akid", true, &TEST_IP);
            if i < 5 {
                assert!(!locked, "attempt {i} should not lock");
            } else {
                assert!(locked, "5th attempt must trip the account lockout");
            }
        }
        assert!(limiter.is_limited_account("admin-akid", true, &TEST_IP));
        // A DIFFERENT subject is untouched — the lockout is account-scoped.
        assert!(!limiter.is_limited_account("other-akid", true, &TEST_IP));
    }

    /// A proven sign-in clears the per-account counter (the per-IP one
    /// stays: `a_proven_success_keeps_the_ip_failure_count`).
    #[test]
    fn account_bucket_success_clears_failures() {
        let limiter = RateLimiter::new(100, Duration::from_secs(60), Duration::from_secs(120))
            .with_account_policy(3, Duration::from_secs(60), Duration::from_secs(120));
        limiter.record_failure_account("alice", true, &TEST_IP);
        limiter.record_failure_account("alice", true, &TEST_IP);
        limiter.record_success_account("alice");
        // Counter reset; next failure starts from 1.
        assert!(!limiter.record_failure_account("alice", true, &TEST_IP));
    }

    // ── review second pass (failing tests for findings) ──────────────────

    /// Review-2: an unparseable trusted hop (`ip:port`, as Azure App Gateway
    /// writes it) must stop the right-to-left walk. Skipping it hands the
    /// forged hop to its left to aws:SourceIp, the limiter and admission.
    #[test]
    fn review2_unparseable_trusted_hop_does_not_expose_forged_left_hop() {
        let mut h = axum::http::HeaderMap::new();
        h.insert(
            "x-forwarded-for",
            "6.6.6.6, 203.0.113.9:4431".parse().unwrap(),
        );
        let got = resolve_client_ip(&h, Some(ip("10.0.0.5")), true, &[cidr("10.0.0.0/8")]);
        assert_ne!(got, Some(ip("6.6.6.6")), "the forged left hop won");
    }

    /// Review-2: a dual-stack listener reports an IPv4 proxy as
    /// `::ffff:a.b.c.d`. The CIDR check must see the V4 form, for the peer
    /// and for every hop, or a trusted proxy counts as untrusted (and a
    /// trusted hop as the client).
    #[test]
    fn review2_v4_mapped_peer_and_hops_match_v4_trusted_cidrs() {
        let trusted = [cidr("10.0.0.0/8")];
        let h = hdrs(&[("x-forwarded-for", "203.0.113.9")]);
        assert_eq!(
            resolve_client_ip(&h, Some(ip("::ffff:10.0.0.5")), true, &trusted),
            Some(ip("203.0.113.9")),
            "a v4-mapped trusted peer must be trusted"
        );
        let h = hdrs(&[("x-forwarded-for", "203.0.113.9, ::ffff:10.0.0.7")]);
        assert_eq!(
            resolve_client_ip(&h, Some(ip("10.0.0.5")), true, &trusted),
            Some(ip("203.0.113.9")),
            "a v4-mapped trusted hop must be skipped as trusted"
        );
    }

    /// Without a CIDR list no header ever wins, whatever the trust flag:
    /// no peer is known to be a proxy (auth-2/auth-7).
    #[test]
    fn client_ip_ignores_proxy_headers_without_a_cidr_list() {
        let h = hdrs(&[
            ("x-forwarded-for", "198.51.100.1"),
            ("x-real-ip", "198.51.100.2"),
        ]);
        let peer = Some(ip("127.0.0.1"));
        assert_eq!(resolve_client_ip(&h, peer, true, &[]), peer);
        assert_eq!(resolve_client_ip(&h, peer, false, &[]), peer);
        assert_eq!(
            resolve_client_ip(&h, Some(ip("::ffff:127.0.0.1")), true, &[]),
            peer,
            "the peer is normalized"
        );
        // A listed proxy may name the client.
        assert_eq!(
            resolve_client_ip(&h, peer, true, &[cidr("127.0.0.0/8")]),
            Some(ip("198.51.100.1"))
        );
        // An unlisted peer may not.
        assert_eq!(
            resolve_client_ip(&h, peer, true, &[cidr("10.0.0.0/8")]),
            peer
        );
    }

    #[test]
    fn peer_is_trusted_proxy_truth_table() {
        let nets = [cidr("10.0.0.0/8")];
        assert!(peer_is_trusted_proxy(Some(ip("10.1.2.3")), true, &nets));
        assert!(peer_is_trusted_proxy(
            Some(ip("::ffff:10.1.2.3")),
            true,
            &nets
        ));
        assert!(!peer_is_trusted_proxy(Some(ip("10.1.2.3")), false, &nets));
        assert!(!peer_is_trusted_proxy(Some(ip("192.0.2.1")), true, &nets));
        assert!(!peer_is_trusted_proxy(Some(ip("10.1.2.3")), true, &[]));
        assert!(!peer_is_trusted_proxy(None, true, &nets));
    }

    #[test]
    fn proxy_trust_parses_once_and_reports_invalid_entries() {
        let (nets, invalid) = parse_trusted_proxy_cidrs(" 10.0.0.0/8, 192.0.2.7,nope,, ::1 ");
        assert_eq!(
            nets,
            vec![cidr("10.0.0.0/8"), cidr("192.0.2.7/32"), cidr("::1/128")]
        );
        assert_eq!(invalid, vec!["nope".to_string()]);
        let env = |k: &str| match k {
            "DGP_TRUST_PROXY_HEADERS" => Some("yes".to_string()),
            "DGP_TRUSTED_PROXY_CIDRS" => Some("10.0.0.0/8,bad".to_string()),
            _ => None,
        };
        let (t, invalid) = ProxyTrust::from_tuning(&crate::config::RuntimeTuning::from_env(&env));
        assert!(t.trust);
        assert_eq!(t.cidrs, vec![cidr("10.0.0.0/8")]);
        assert_eq!(invalid, vec!["bad".to_string()]);

        // Once installed, the snapshot answers.
        let _g = env_lock();
        install_proxy_trust(t);
        let (trust, cidrs) = (trust_proxy_headers(), trusted_proxy_cidrs());
        PROXY_TRUST.store(None);
        assert!(trust, "the installed snapshot");
        assert_eq!(cidrs, vec![cidr("10.0.0.0/8")]);
    }

    #[test]
    fn account_log_label_hides_an_unknown_subject() {
        assert_eq!(account_log_label("bootstrap", true), "bootstrap");
        assert_eq!(account_log_label("AK\nX", true), "AK?X");
        let pasted = "wJalrXUtnFEMIK7MDENGbPxRfiCYEXAMPLEKEY";
        let label = account_log_label(pasted, false);
        assert!(label.starts_with("unknown-key:"), "{label}");
        assert!(!label.contains("wJalr"), "{label}");
    }

    #[test]
    fn trust_without_cidrs_is_a_boot_error() {
        let msg = proxy_trust_config_error(true, &[]).expect("error");
        assert!(msg.contains("DGP_TRUSTED_PROXY_CIDRS"), "{msg}");
        assert!(proxy_trust_config_error(true, &[cidr("10.0.0.0/8")]).is_none());
        assert!(proxy_trust_config_error(false, &[]).is_none());
        assert!(proxy_trust_config_error(false, &[cidr("10.0.0.0/8")]).is_none());
    }

    /// Review-2: the known-good account-lock exemption (S22) keys on the
    /// resolved IP. With trust on and no CIDR list, that IP is the first
    /// XFF element, so an attacker claims the operator's exemption by
    /// sending the operator's IP in the header.
    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // env_lock serialises the env var
    async fn review2_forged_xff_cannot_claim_known_good_exemption() {
        let _g = env_lock();
        // The operator's proxies; the attacker connects from outside them.
        let _t = TrustGuard::install(true, "10.0.0.0/8");
        let rl = RateLimiter::new(100, Duration::from_secs(60), Duration::from_secs(60))
            .with_account_policy(3, Duration::from_secs(60), Duration::from_secs(60));
        let op = hdrs(&[("x-forwarded-for", "203.0.113.10")]);
        RateLimitGuard::enter_with_account(&rl, &op, Some(ip("10.0.0.1")), "bootstrap", true, "t")
            .await
            .unwrap()
            .record_proven();
        for i in 1..=3 {
            let a = format!("198.51.100.{i}");
            let h = hdrs(&[("x-forwarded-for", a.as_str())]);
            RateLimitGuard::enter_with_account(&rl, &h, Some(ip(&a)), "bootstrap", true, "t")
                .await
                .unwrap()
                .record_failure();
        }
        let forged = hdrs(&[("x-forwarded-for", "203.0.113.10")]);
        let r = RateLimitGuard::enter_with_account(
            &rl,
            &forged,
            Some(ip("198.51.100.66")),
            "bootstrap",
            true,
            "t",
        )
        .await;
        assert!(
            r.is_err(),
            "an attacker claimed the operator's known-good IP through XFF"
        );
    }
}
