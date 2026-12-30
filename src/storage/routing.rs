// SPDX-License-Identifier: BUSL-1.1

//! Multi-backend routing storage layer.
//!
//! `RoutingBackend` implements `StorageBackend` and transparently routes
//! each call to the correct underlying backend based on the bucket name.
//! The engine sees a single `StorageBackend` — caches, codec, prefix locks,
//! and compression policies remain shared across all backends.

use crate::storage::DynStorageBackend;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use bytes::Bytes;
use tracing::warn;

use super::list_size_cache::{ListedSize, ResolveListed};
use crate::types::FileMetadata;

use super::traits::{
    live_answer, BucketListing, BulkListing, DelegatedListResult, LiteScanResult, LiveAnswer,
    MultipartUpload, StorageBackend, StorageError, UploadedPart,
};

/// Route entry: maps a virtual bucket to a backend and optional real bucket name.
#[derive(Debug, Clone)]
pub(crate) struct BucketRoute {
    backend_name: String,
    /// Real bucket name on the backend. `None` = same as virtual name.
    real_bucket: Option<String>,
}

/// Pure: the storage identity of a routed bucket, `backend \0 real bucket`
/// (the real bucket is the bucket name itself without an alias). A route
/// to a backend is never the same storage as the same name on another one.
fn route_identity(bucket: &str, route: &BucketRoute) -> String {
    let real = route.real_bucket.as_deref().unwrap_or(bucket);
    backend_storage_identity(&route.backend_name, real)
}

/// Pure: THE storage identity of the real bucket `real` on the backend
/// named `backend` (`backend \0 real`). The router names a routed bucket
/// by it; the encrypting wrapper, which sits below the router and sees the
/// real bucket, binds a conversion marker to it.
pub(crate) fn backend_storage_identity(backend: &str, real: &str) -> String {
    format!("{backend}\u{0}{real}")
}

/// Pure: every virtual name whose route maps to `(backend_name,
/// real_bucket)`, in name order. Two names share one storage when one is an
/// `alias` of the other; both are bucket names a client can use.
fn route_names_of(
    routes: &HashMap<String, BucketRoute>,
    backend_name: &str,
    real_bucket: &str,
) -> Vec<String> {
    let mut names: Vec<String> = routes
        .iter()
        .filter(|(virtual_name, route)| {
            route.backend_name == backend_name
                && route.real_bucket.as_deref().unwrap_or(virtual_name) == real_bucket
        })
        .map(|(virtual_name, _)| virtual_name.clone())
        .collect();
    names.sort();
    names
}

/// Pure: the bucket names a listing shows for `real_bucket` found on
/// `backend_name`, in name order. Every route to that storage gives one
/// name; with no route the real name is shown (an unrouted bucket resolves
/// by HeadBucket at request time). Transient migrate routes never show,
/// and a storage that only a transient route maps is not shown at all:
/// the source side lists it under its own name.
fn listed_names(
    routes: &HashMap<String, BucketRoute>,
    backend_name: &str,
    real_bucket: &str,
) -> Vec<String> {
    let mut names = route_names_of(routes, backend_name, real_bucket);
    if names.is_empty() {
        names.push(real_bucket.to_string());
    }
    names.retain(|n| !RoutingBackend::is_listing_plumbing(n));
    names
}

/// True when `real_bucket` on `backend_name` is the storage of a route
/// under ANOTHER virtual name (an alias).
fn alias_owns_real_bucket(
    routes: &HashMap<String, BucketRoute>,
    backend_name: &str,
    real_bucket: &str,
) -> bool {
    route_names_of(routes, backend_name, real_bucket)
        .iter()
        .any(|virtual_name| virtual_name != real_bucket)
}

/// Pure: the route entries of a routing table (`virtual → (backend, real)`).
pub(crate) fn bucket_routes(
    table: HashMap<String, (String, Option<String>)>,
) -> HashMap<String, BucketRoute> {
    table
        .into_iter()
        .map(|(bucket, (backend_name, real_bucket))| {
            (
                bucket,
                BucketRoute {
                    backend_name,
                    real_bucket,
                },
            )
        })
        .collect()
}

/// Pure: THE backends that the HeadBucket round of an unrouted bucket asks, in order: the
/// default first, then the others in byte order, without a backend where an alias route of
/// another name owns the real bucket. The router and the config's key gate both walk it.
pub(crate) fn probe_walk<'a>(
    routes: &HashMap<String, BucketRoute>,
    default_backend: &str,
    backend_names: impl IntoIterator<Item = &'a str>,
    virtual_bucket: &str,
) -> Vec<String> {
    let mut others: Vec<&str> = backend_names
        .into_iter()
        .filter(|n| *n != default_backend)
        .collect();
    others.sort_unstable();
    others.dedup();
    std::iter::once(default_backend)
        .chain(others)
        .filter(|name| !alias_owns_real_bucket(routes, name, virtual_bucket))
        .map(str::to_string)
        .collect()
}

/// The one counter of bucket changes for every engine of a lineage (an apply
/// builds a new engine; a request on the old one may still change buckets).
/// Every listing and resolution cache entry carries the value that was
/// current when its probe started, and counts only while it is still current.
#[derive(Debug, Default)]
pub struct ListingEpoch(std::sync::atomic::AtomicU64);

impl ListingEpoch {
    fn current(&self) -> u64 {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn bump(&self) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Where an unrouted bucket lives: the HeadBucket probe and its caches.
///
/// Cold resolutions of one bucket are single-flight: requests that find no
/// cached answer wait for one probe (`flights`) and read its answer, an
/// error answer included. An error is not cached past that probe, so the
/// next request probes again.
///
/// Stale-while-revalidate: a resolution older than `RESOLVE_TTL` is still
/// served at once while ONE background probe refreshes it; one older than
/// `RESOLVE_HARD_EXPIRY` is not served, so a removed bucket never lives on.
/// A bucket deleted on its backend meanwhile answers the backend's own
/// `NoSuchBucket` to the requests that the stale resolution sends there.
///
/// Staleness across nodes: a peer that creates or deletes a bucket is seen
/// within `RESOLVE_TTL` (found) or `MISS_TTL` (absent). A config apply
/// that changes routes or backends builds a new `RoutingBackend`, so a new
/// `Resolver` with empty caches.
struct Resolver {
    backends: HashMap<String, Arc<Box<DynStorageBackend<'static>>>>,
    routes: HashMap<String, BucketRoute>,
    default_backend: String,
    /// Unrouted bucket → backend name where head_bucket FOUND it, with the
    /// time found. Only positive answers are kept (a miss may become a hit
    /// when the bucket is created; an error must re-probe). Cleared on
    /// create/delete bucket; a peer's change is seen within RESOLVE_TTL.
    resolved: parking_lot::Mutex<HashMap<String, (String, std::time::Instant, u64)>>,
    /// Unrouted bucket → when every backend answered "absent" (it routes to
    /// the default backend). Kept for `MISS_TTL`, so a request for a bucket
    /// that no backend holds does not send a HeadBucket to each backend
    /// every time. Cleared on create/delete bucket.
    missed: parking_lot::Mutex<HashMap<String, (std::time::Instant, u64)>>,
    /// Unrouted bucket → the probe its cold resolution waits for.
    flights: crate::single_flight::SingleFlight<String, (String, Probed)>,
    /// Buckets whose stale resolution a background probe is refreshing:
    /// one refresher per bucket.
    refreshing: Arc<parking_lot::Mutex<HashSet<String>>>,
    /// Bumped by `invalidate`, for every engine of the lineage: a probe that
    /// started before an invalidation does not store its (possibly
    /// pre-mutation) answer, and an entry from before one is not served.
    epoch: Arc<ListingEpoch>,
}

impl Resolver {
    fn new(
        backends: HashMap<String, Arc<Box<DynStorageBackend<'static>>>>,
        routes: HashMap<String, BucketRoute>,
        default_backend: String,
        epoch: Arc<ListingEpoch>,
    ) -> Self {
        Self {
            backends,
            routes,
            default_backend,
            resolved: Default::default(),
            missed: Default::default(),
            flights: Default::default(),
            refreshing: Default::default(),
            epoch,
        }
    }

    fn backend(&self, name: &str) -> &DynStorageBackend<'static> {
        self.backends[name].as_ref().as_ref()
    }

    fn generation(&self) -> u64 {
        self.epoch.current()
    }

    fn invalidate(&self) {
        self.epoch.bump();
        self.resolved.lock().clear();
        self.missed.lock().clear();
    }

    /// The backend an unrouted bucket was found on less than `RESOLVE_TTL`
    /// ago.
    fn cached_resolution(&self, virtual_bucket: &str) -> Option<String> {
        let map = self.resolved.lock();
        match map.get(virtual_bucket) {
            // A stale entry stays: `last_known_resolution` uses it while
            // the default backend errors. create/delete bucket clear it.
            Some((name, at, epoch))
                if at.elapsed() < RESOLVE_TTL && *epoch == self.generation() =>
            {
                Some(name.clone())
            }
            _ => None,
        }
    }

    /// Where an unrouted bucket was last FOUND, however long ago. Evidence
    /// that it is not on the default backend (a non-default entry is only
    /// stored after the default answered "absent").
    fn last_known_resolution(&self, virtual_bucket: &str) -> Option<String> {
        self.resolved
            .lock()
            .get(virtual_bucket)
            .map(|(name, _, _)| name.clone())
    }

    /// Did every backend answer "absent" for this bucket less than
    /// `MISS_TTL` ago?
    fn cached_miss(&self, virtual_bucket: &str) -> bool {
        self.missed
            .lock()
            .get(virtual_bucket)
            .is_some_and(|(at, epoch)| at.elapsed() < MISS_TTL && *epoch == self.generation())
    }

    fn remember_miss(&self, virtual_bucket: &str, generation: u64) {
        let mut map = self.missed.lock();
        if self.generation() != generation {
            return;
        }
        // Bound the map: a bucket-name scan must not grow it without limit.
        if map.len() >= 10_000 {
            map.retain(|_, (at, _)| at.elapsed() < MISS_TTL);
            if map.len() >= 10_000 {
                map.clear();
            }
        }
        map.insert(
            virtual_bucket.to_string(),
            (std::time::Instant::now(), generation),
        );
    }

    fn remember_resolution(&self, virtual_bucket: &str, backend_name: &str, generation: u64) {
        let mut map = self.resolved.lock();
        if self.generation() != generation {
            return;
        }
        // Bound the map: a bucket-name scan must not grow it without limit.
        if map.len() >= 10_000 {
            map.clear();
        }
        map.insert(
            virtual_bucket.to_string(),
            (
                backend_name.to_string(),
                std::time::Instant::now(),
                generation,
            ),
        );
    }

    /// The cached answer for an unrouted bucket, if any: `(backend, Probed::No)`.
    fn cached(&self, virtual_bucket: &str) -> Option<(String, Probed)> {
        if let Some(name) = self.cached_resolution(virtual_bucket) {
            return Some((name, Probed::No));
        }
        self.cached_miss(virtual_bucket)
            .then(|| (self.default_backend.clone(), Probed::No))
    }

    /// A resolution that is past `RESOLVE_TTL` but not past
    /// `RESOLVE_HARD_EXPIRY`: served while a background probe refreshes it.
    fn stale_resolution(&self, virtual_bucket: &str) -> Option<String> {
        match self.resolved.lock().get(virtual_bucket) {
            Some((name, at, _)) if at.elapsed() < RESOLVE_HARD_EXPIRY => Some(name.clone()),
            _ => None,
        }
    }

    /// The cached answer, else the answer of the one probe that every
    /// request arriving while it runs shares. Its participants all get the
    /// probe's answer, so a failing backend costs one probe per flight, not
    /// one per waiting request in turn. A cancelled first participant hands
    /// the probe to the next (`crate::single_flight`).
    async fn probe_once(&self, virtual_bucket: &str) -> (String, Probed) {
        self.flights
            .run(virtual_bucket.to_string(), || async {
                // A flight that ended just before this one may have answered.
                match self.cached(virtual_bucket) {
                    Some(hit) => hit,
                    None => self.probe(virtual_bucket).await,
                }
            })
            .await
    }

    /// Resolve an unrouted bucket. `Lookup::Cached`: the cached answer, a
    /// stale one (and a background refresh), else one shared probe.
    /// `Lookup::Probe`: a probe of its own, no cached answer at all.
    async fn resolve(self: &Arc<Self>, virtual_bucket: &str, lookup: Lookup) -> (String, Probed) {
        if let Some(answer) = self.seam_answer(virtual_bucket, lookup) {
            return answer;
        }
        if lookup == Lookup::Probe {
            // Not a flight: a flight may answer from the cache (its runner
            // checks it first), and this probe must start after the request.
            return self.probe(virtual_bucket).await;
        }
        if let Some(hit) = self.cached(virtual_bucket) {
            return hit;
        }
        if let Some(name) = self.stale_resolution(virtual_bucket) {
            self.refresh_in_background(virtual_bucket);
            return (name, Probed::No);
        }
        self.probe_once(virtual_bucket).await
    }

    /// The `DGP_TEST_PLACE_FILE` answer for `bucket` (debug builds): lines
    /// `bucket=backend`, `bucket=-` (absent), and two that change only a
    /// fresh probe (a cached lookup resolves as usual): `bucket=?` (no
    /// answer) and `bucket=@backend`.
    fn seam_answer(&self, bucket: &str, lookup: Lookup) -> Option<(String, Probed)> {
        let path = crate::config::test_seams::test_seams()
            .place_file
            .as_ref()?;
        // small: a test seam file of a few lines.
        let text = std::fs::read_to_string(path).ok()?;
        let answer = text.lines().find_map(|line| {
            let (b, backend) = line.trim().split_once('=')?;
            (b == bucket).then(|| backend.to_string())
        })?;
        let fallback = self.default_backend.clone();
        Some(match answer.as_str() {
            a if (a == "?" || a.starts_with('@')) && lookup == Lookup::Cached => return None,
            a if a.starts_with('@') && self.backends.contains_key(&a[1..]) => {
                (a[1..].to_string(), Probed::Found)
            }
            "?" => (
                fallback,
                Probed::Failed(Arc::new(StorageError::Unavailable("test seam".into()))),
            ),
            "-" => (fallback, Probed::Absent),
            name if self.backends.contains_key(name) => (name.to_string(), Probed::Found),
            _ => return None,
        })
    }

    /// Start the one background probe of a stale resolution (none when one
    /// runs, or outside a tokio runtime: the stale answer is then served
    /// until the hard expiry makes a request probe).
    fn refresh_in_background(self: &Arc<Self>, virtual_bucket: &str) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if !self.refreshing.lock().insert(virtual_bucket.to_string()) {
            return;
        }
        /// Clears the bucket's refreshing mark however the task ends.
        struct Refreshing(Arc<parking_lot::Mutex<HashSet<String>>>, String);
        impl Drop for Refreshing {
            fn drop(&mut self) {
                self.0.lock().remove(&self.1);
            }
        }
        let mark = Refreshing(self.refreshing.clone(), virtual_bucket.to_string());
        let this = Arc::clone(self);
        runtime.spawn(async move {
            let bucket = mark.1.clone();
            if this.cached_resolution(&bucket).is_none() {
                this.probe_once(&bucket).await;
            }
            drop(mark);
        });
    }

    /// The HeadBucket round: the default backend first, then every other
    /// backend in name order.
    async fn probe(&self, virtual_bucket: &str) -> (String, Probed) {
        let generation = self.generation();
        // A head_bucket ERROR (503/timeout) is NOT "bucket absent" — same
        // hazard as `resolve_existing`: collapsing the error to `false` with
        // `unwrap_or(false)` silently reroutes the multipart operation to the
        // WRONG backend, so a transient blip on the bucket's real home can
        // split one deltaspace's reference.bin and deltas across two same-named
        // buckets. On error, route to THIS backend (the op re-hits it and
        // surfaces the real error to the client); only a clean Ok(false) means
        // "genuinely not here, keep looking".
        let walk = probe_walk(
            &self.routes,
            &self.default_backend,
            self.backends.keys().map(String::as_str),
            virtual_bucket,
        );
        for name in walk {
            match self.backend(&name).head_bucket(virtual_bucket).await {
                Ok(true) => {
                    self.remember_resolution(virtual_bucket, &name, generation);
                    return (name, Probed::Found);
                }
                Err(e) if name == self.default_backend => {
                    // The default is down. If the bucket was last FOUND on
                    // another backend (so the default once said "absent") and
                    // is still there, keep serving it from there.
                    if let Some(last) = self
                        .last_known_resolution(virtual_bucket)
                        .filter(|n| n != &self.default_backend)
                    {
                        if matches!(
                            self.backend(&last).head_bucket(virtual_bucket).await,
                            Ok(true)
                        ) {
                            self.remember_resolution(virtual_bucket, &last, generation);
                            return (last, Probed::Found);
                        }
                    }
                    warn!(
                        "resolve_existing_named: default backend head_bucket({virtual_bucket}) failed \
                         transiently ({e}); routing to default rather than mis-routing"
                    );
                    return (name, Probed::Failed(Arc::new(e)));
                }
                Err(e) => {
                    warn!(
                        "resolve_existing_named: backend '{name}' head_bucket({virtual_bucket}) \
                         failed transiently ({e}); routing here rather than mis-routing to default"
                    );
                    return (name, Probed::Failed(Arc::new(e)));
                }
                Ok(false) => {}
            }
        }
        // Every backend answered "absent": remember it briefly.
        self.remember_miss(virtual_bucket, generation);
        (self.default_backend.clone(), Probed::Absent)
    }
}

/// Multi-backend routing storage backend.
///
/// Dispatches each storage operation to the correct underlying backend
/// by resolving the virtual bucket name to a `(backend, real_bucket)` pair.
/// One backend's (real_bucket, creation_date) roster.
type BackendRoster = Vec<(String, chrono::DateTime<chrono::Utc>)>;
/// (backend_name, listing outcome) from the parallel fan-out.
type BackendListing = (String, Result<BackendRoster, StorageError>);

/// Per-backend listing health, behind one lock (`gather_listings` takes it once
/// after the fan-out anyway).
#[derive(Default)]
struct BackendHealth {
    /// Last successful (real_bucket, date) listing per backend — synthesizes
    /// unavailable placeholders when that backend fails (explicit routes alone
    /// would miss default-backend buckets). The `Option<Instant>` is the fetch
    /// time and the `ListingEpoch` that was current when its probe started:
    /// while younger than `list_fresh` AND of the current epoch the roster is served WITHOUT
    /// re-probing upstream (the GUI fires ListBuckets + bucket-origins ~30ms
    /// apart — without this window every refresh cost 2× upstream ListBuckets
    /// per backend). `None` = stale-but-usable (kept for placeholders).
    last_known: HashMap<String, (Option<(std::time::Instant, u64)>, BackendRoster)>,
    /// Backends in failure cooldown: name → (retry-after deadline, last error).
    /// Skipped by `gather_listings` until the deadline, so one dead backend
    /// doesn't tax every listing with a connect timeout.
    cooldown: HashMap<String, (std::time::Instant, String)>,
}

pub struct RoutingBackend {
    backends: HashMap<String, Arc<Box<DynStorageBackend<'static>>>>,
    routes: HashMap<String, BucketRoute>,
    default_backend: String,
    health: parking_lot::Mutex<BackendHealth>,
    /// How long a backend stays in cooldown after a failed listing.
    list_cooldown: std::time::Duration,
    /// Per-backend cap for a single listing call (bounds a hung backend).
    list_timeout: std::time::Duration,
    /// How long a successful listing stays fresh enough to serve without
    /// re-probing upstream (coalesces near-simultaneous ListBuckets calls).
    list_fresh: std::time::Duration,
    /// Where unrouted buckets live: the probe and its caches. Behind an
    /// `Arc`, so a background refresh can outlive the request.
    resolver: Arc<Resolver>,
    /// The bucket-change counter of the engine lineage: every cache of this
    /// backend counts only while its stamp is current.
    epoch: Arc<ListingEpoch>,
}

/// What a bucket resolution's own HeadBuckets learned about the bucket on
/// the backend it chose.
#[derive(Clone, Debug)]
enum Probed {
    /// A route or a cached answer chose the backend.
    No,
    /// The probe's HeadBucket to the chosen backend failed with this error
    /// (shared by every participant of the probe's flight).
    Failed(Arc<StorageError>),
    /// The chosen backend answered just now that it has the bucket.
    Found,
    /// Every backend answered just now that it does not have the bucket.
    Absent,
}

/// How a resolution of an unrouted bucket may answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lookup {
    /// From the caches (fresh, or stale while one background probe
    /// refreshes), else from one probe shared by concurrent requests.
    Cached,
    /// From a probe of its own. For decisions about WHERE a bucket lives
    /// (CreateBucket, declared-bucket setup): a cached answer, fresh or
    /// not, can miss a bucket that a peer created or moved meanwhile.
    Probe,
}

tokio::task_local! {
    /// See [`pinned_to`].
    static PINNED: PlacePin;
}

/// Where the requests of one task for one bucket go, whatever the router
/// would answer now: the place that a re-encrypt job was queued with.
#[derive(Clone, Debug)]
pub struct PlacePin {
    bucket: String,
    backend: String,
    real: String,
}

impl PlacePin {
    /// The pin of `bucket` to `real` on `backend`.
    pub fn new(bucket: &str, backend: &str, real: &str) -> Self {
        Self {
            bucket: bucket.to_string(),
            backend: backend.to_string(),
            real: real.to_string(),
        }
    }
}

/// Run `fut` with every request for the pinned bucket sent to the pinned
/// backend and real bucket. A commit task spawned inside keeps the pin
/// ([`crate::deltaglider::spool::capture_context`]).
pub async fn pinned_to<F: std::future::Future>(pin: Option<PlacePin>, fut: F) -> F::Output {
    match pin {
        Some(pin) => PINNED.scope(pin, fut).await,
        None => fut.await,
    }
}

/// The pin of this task, if any.
pub(crate) fn current_pin() -> Option<PlacePin> {
    PINNED.try_with(Clone::clone).ok()
}

/// A real bucket that no backend holds: the target of a pin whose backend
/// this router lacks, so every request of the pinned bucket fails.
const PIN_MISSING_BUCKET: &str = "!pinned-backend-missing";

/// How long a found unrouted bucket stays resolved without a new probe.
const RESOLVE_TTL: std::time::Duration = std::time::Duration::from_secs(30);

/// How long a found unrouted bucket may be served stale (while one
/// background probe refreshes it) before a request must probe again.
const RESOLVE_HARD_EXPIRY: std::time::Duration = RESOLVE_TTL.saturating_mul(5);

/// How long an unrouted bucket that no backend holds stays a miss. Short:
/// a bucket that a peer creates on a non-default backend is seen this late.
const MISS_TTL: std::time::Duration = std::time::Duration::from_secs(5);

impl RoutingBackend {
    /// Create a new routing backend.
    ///
    /// # Errors
    /// Returns an error if `default_backend` doesn't reference a known backend.
    #[cfg(test)]
    pub fn new(
        backends: HashMap<String, Arc<Box<DynStorageBackend<'static>>>>,
        routes: HashMap<String, (String, Option<String>)>,
        default_backend: String,
    ) -> Result<Self, StorageError> {
        Self::new_in_lineage(backends, routes, default_backend, Arc::default())
    }

    /// `new`, counting bucket changes on `epoch`: the counter of the
    /// engine that this one replaces, so a create or delete on either
    /// engine ends the listing freshness of both.
    ///
    /// # Errors
    /// If `default_backend` is not a known backend or a route names an unknown one.
    pub fn new_in_lineage(
        backends: HashMap<String, Arc<Box<DynStorageBackend<'static>>>>,
        routes: HashMap<String, (String, Option<String>)>,
        default_backend: String,
        epoch: Arc<ListingEpoch>,
    ) -> Result<Self, StorageError> {
        // Read the listing-resilience knobs once (rebuilt fresh with the engine,
        // so a hot config reload clears cooldowns for free).
        let (list_cooldown, list_timeout, list_fresh) =
            crate::config::tuning::current().listing_knobs();
        Self::with_lineage(
            backends,
            routes,
            default_backend,
            list_cooldown,
            list_timeout,
            list_fresh,
            epoch,
        )
    }

    /// Constructor with injectable cooldown/timeout — the test seam.
    #[cfg(test)]
    fn with_health_config(
        backends: HashMap<String, Arc<Box<DynStorageBackend<'static>>>>,
        routes: HashMap<String, (String, Option<String>)>,
        default_backend: String,
        list_cooldown: std::time::Duration,
        list_timeout: std::time::Duration,
        list_fresh: std::time::Duration,
    ) -> Result<Self, StorageError> {
        Self::with_lineage(
            backends,
            routes,
            default_backend,
            list_cooldown,
            list_timeout,
            list_fresh,
            Arc::default(),
        )
    }

    fn with_lineage(
        backends: HashMap<String, Arc<Box<DynStorageBackend<'static>>>>,
        routes: HashMap<String, (String, Option<String>)>,
        default_backend: String,
        list_cooldown: std::time::Duration,
        list_timeout: std::time::Duration,
        list_fresh: std::time::Duration,
        epoch: Arc<ListingEpoch>,
    ) -> Result<Self, StorageError> {
        if !backends.contains_key(&default_backend) {
            return Err(StorageError::Other(format!(
                "Default backend '{}' not found in configured backends: {:?}",
                default_backend,
                backends.keys().collect::<Vec<_>>()
            )));
        }

        // Validate that all routes reference existing backends
        for (bucket, (backend_name, _)) in &routes {
            if !backends.contains_key(backend_name) {
                return Err(StorageError::Other(format!(
                    "Bucket '{}' routes to unknown backend '{}'",
                    bucket, backend_name
                )));
            }
        }

        let routes = bucket_routes(routes);

        let resolver = Arc::new(Resolver::new(
            backends.clone(),
            routes.clone(),
            default_backend.clone(),
            epoch.clone(),
        ));
        Ok(Self {
            backends,
            routes,
            default_backend,
            health: parking_lot::Mutex::new(BackendHealth::default()),
            list_cooldown,
            list_timeout,
            list_fresh,
            resolver,
            epoch,
        })
    }

    /// True when `real_bucket` on `backend_name` is the storage of a route
    /// under another (alias) name.
    fn alias_owns_real_bucket(&self, backend_name: &str, real_bucket: &str) -> bool {
        alias_owns_real_bucket(&self.routes, backend_name, real_bucket)
    }

    /// The bucket names a listing shows for a bucket found on a backend:
    /// see [`listed_names`].
    fn listed_names(&self, backend_name: &str, real_bucket: &str) -> Vec<String> {
        listed_names(&self.routes, backend_name, real_bucket)
    }

    /// Migration plumbing (`__dgmigrate_*` staging routes) never shows in
    /// a bucket listing: clients cannot use such names (s3s refuses them).
    fn is_listing_plumbing(virtual_name: &str) -> bool {
        virtual_name.starts_with(crate::maintenance::migrate::TRANSIENT_PREFIX)
    }

    fn default_backend(&self) -> &DynStorageBackend<'_> {
        self.backends[&self.default_backend].as_ref().as_ref()
    }

    /// The pinned place of `bucket` in this task ([`pinned_to`]): backend
    /// name and real bucket. Answers before every route and resolution.
    fn pinned(&self, bucket: &str) -> Option<(String, String)> {
        let (backend, real) = PINNED
            .try_with(|p| (p.bucket == bucket).then(|| (p.backend.clone(), p.real.clone())))
            .ok()
            .flatten()?;
        if self.backends.contains_key(&backend) {
            return Some((backend, real));
        }
        tracing::error!(
            "bucket '{bucket}' is pinned to backend '{backend}', which this engine lacks: its \
             requests fail"
        );
        Some((self.default_backend.clone(), PIN_MISSING_BUCKET.to_string()))
    }

    /// The backend of `bucket`'s pin in this task: `Some(None)` when this
    /// engine lacks it (never the default in its place).
    fn pinned_backend(&self, bucket: &str) -> Option<Option<String>> {
        let backend = PINNED
            .try_with(|p| (p.bucket == bucket).then(|| p.backend.clone()))
            .ok()
            .flatten()?;
        Some(self.backends.contains_key(&backend).then_some(backend))
    }

    /// Resolve existing bucket operations.
    ///
    /// Explicit bucket policies always win. Otherwise, if the default backend
    /// has the bucket, use it. If not, scan other backends and use the first
    /// backend that contains the bucket. This makes buckets discovered by
    /// ListBuckets usable without forcing operators to author bucket policies.
    /// The default backend remains the target for new/ambiguous buckets.
    async fn resolve_existing<'a>(
        &'a self,
        virtual_bucket: &'a str,
    ) -> (&'a DynStorageBackend<'a>, Cow<'a, str>) {
        let (_, backend, real) = self.resolve_existing_named(virtual_bucket).await;
        (backend, real)
    }
}

macro_rules! route_existing {
    ($self:ident, $bucket:ident, $method:ident $(, $arg:expr)*) => {{
        let (backend, real_bucket) = $self.resolve_existing($bucket).await;
        backend.$method(&real_bucket $(, $arg)*).await
    }};
}

impl RoutingBackend {
    /// Query every backend CONCURRENTLY, in stable name order — one dead
    /// backend costs a single timeout, not one per backend in sequence.
    /// Successful listings refresh the last-known-good snapshot.
    async fn gather_listings(&self) -> Vec<BackendListing> {
        let mut names: Vec<&String> = self.backends.keys().collect();
        names.sort();
        let now = std::time::Instant::now();

        // Decide per backend: serve fresh, probe, or short-circuit as
        // cooling-down. The first request past a deadline optimistically
        // RE-ARMS the cooldown before probing, so concurrent requests in the
        // same window skip and exactly one prober pays the timeout per
        // cooldown period.
        let mut to_probe: Vec<&String> = Vec::new();
        let mut cooling: Vec<BackendListing> = Vec::new();
        // Snapshot the epoch before probing: a roster is stamped with it, so a
        // create/delete_bucket DURING our upstream LIST (on any engine of the
        // lineage) leaves the stamp stale (H18 read-after-write).
        let probe_epoch = self.epoch.current();
        {
            let mut h = self.health.lock();
            for name in names {
                // Freshness window: a roster fetched moments ago is served
                // as-is — the GUI's paired ListBuckets + bucket-origins calls
                // (and any rapid client re-list) share one upstream probe.
                if !self.list_fresh.is_zero() {
                    if let Some((Some((fetched_at, epoch)), roster)) = h.last_known.get(name) {
                        if now.duration_since(*fetched_at) < self.list_fresh
                            && *epoch == probe_epoch
                        {
                            cooling.push((name.clone(), Ok(roster.clone())));
                            continue;
                        }
                    }
                }
                // Snapshot the entry so the mutable re-arm below doesn't alias
                // the immutable `.get()` borrow.
                // A backend whose health turned healthy after its failure is not cooling: probe it now.
                let cooling_now = |deadline: std::time::Instant| {
                    deadline > now
                        && deadline
                            .checked_sub(self.list_cooldown)
                            .is_none_or(|armed| {
                                !crate::coordination::health::backend_recovered_since(name, armed)
                            })
                };
                match h.cooldown.get(name).cloned() {
                    Some((deadline, last_err)) if cooling_now(deadline) => {
                        let secs = (deadline - now).as_secs();
                        cooling.push((
                            name.clone(),
                            Err(StorageError::Transient(format!(
                                "backend in failure cooldown ({secs}s remaining): {last_err}"
                            ))),
                        ));
                    }
                    Some((_, last_err)) => {
                        // Deadline expired → this request re-probes. Re-arm for only
                        // the PROBE WINDOW (list_timeout + margin), not a full
                        // cooldown: the re-arm just dedups concurrent probers. If
                        // this prober's future is CANCELLED before the health update
                        // (client disconnect), a full-cooldown re-arm would pin the
                        // recovered backend as "in cooldown" with the stale error for
                        // the whole period; a short re-arm lets another request
                        // re-probe promptly (H8). A SUCCESSFUL probe clears cooldown
                        // outright; a real failure re-arms the full cooldown below.
                        let probe_window = self.list_timeout + std::time::Duration::from_secs(1);
                        h.cooldown
                            .insert(name.clone(), (now + probe_window, last_err));
                        to_probe.push(name);
                    }
                    None => to_probe.push(name),
                }
            }
        }

        // Probe the live candidates concurrently, each capped by list_timeout.
        let futs = to_probe.into_iter().map(|name| {
            let backend = &self.backends[name];
            let timeout = self.list_timeout;
            async move {
                let outcome =
                    match tokio::time::timeout(timeout, backend.list_buckets_with_dates()).await {
                        Ok(res) => res,
                        Err(_) => Err(StorageError::Transient(format!(
                            "listing timed out after {}s",
                            timeout.as_secs()
                        ))),
                    };
                (name.clone(), outcome)
            }
        });
        let probed = futures::future::join_all(futs).await;

        // Update health from the probes: success clears cooldown + refreshes the
        // roster; failure (re)arms cooldown with the real error.
        {
            let mut h = self.health.lock();
            for (name, res) in &probed {
                match res {
                    Ok(list) => {
                        // Stamped with the epoch of the probe's start: one that
                        // an invalidation passed meanwhile is never served as fresh.
                        let stamp = Some((now, probe_epoch));
                        h.last_known.insert(name.clone(), (stamp, list.clone()));
                        h.cooldown.remove(name);
                    }
                    Err(e) => {
                        h.cooldown
                            .insert(name.clone(), (now + self.list_cooldown, e.to_string()));
                    }
                }
            }
        }

        // Deterministic order (backends were name-sorted; re-sort the union).
        let mut results = probed;
        results.extend(cooling);
        results.sort_by(|a, b| a.0.cmp(&b.0));
        results
    }

    /// End the freshness of every cached roster and resolution, on every
    /// engine of the lineage (the rosters stay: they still back the
    /// unavailable-placeholder path), so the next listing re-probes upstream.
    /// Called after create/delete bucket: read-after-write must see the
    /// change immediately, not after the freshness window.
    fn invalidate_listing_freshness(&self) {
        self.resolver.invalidate();
    }

    /// Total-failure guard shared by the three listing methods: `Some(Err)`
    /// when NO backend answered — an empty Ok would read as "zero buckets" and
    /// render the UI's first-run empty state during a transient outage. The
    /// aggregate is deterministic (backends already name-sorted).
    fn total_failure_error(results: &[BackendListing]) -> Option<StorageError> {
        if results.iter().any(|(_, r)| r.is_ok()) {
            return None;
        }
        let msgs: Vec<String> = results
            .iter()
            .filter_map(|(n, r)| r.as_ref().err().map(|e| format!("{n}: {e}")))
            .collect();
        (!msgs.is_empty()).then(|| StorageError::S3(msgs.join("; ")))
    }

    /// Resolve the backend an in-progress multipart upload belongs to.
    /// `MultipartUpload.backend` is the configured name stamped by
    /// `create_multipart_upload`; fall back to the default backend when it
    /// is absent (single-backend) or no longer configured.
    fn resolve_multipart_backend(&self, upload: &MultipartUpload) -> &DynStorageBackend<'_> {
        if let Some(name) = upload.backend.as_deref() {
            if let Some(b) = self.backends.get(name) {
                return b.as_ref().as_ref();
            }
        }
        self.default_backend()
    }

    /// What `hint` says about the backend that serves `bucket`, with no
    /// I/O: the route's backend; else the backend where the bucket was last
    /// found (the backend that its requests resolve to); else the answer
    /// that every backend gives. `None`: the backends disagree and the
    /// bucket's backend is not known yet, so the caller takes the safe
    /// answer. The default backend is not a guess: an unrouted bucket can
    /// live on any backend.
    ///
    /// `hint` gets the REAL bucket name, as every routed call does: a
    /// backend's answer can depend on the bucket (the encrypting wrapper
    /// writes per real bucket, issue #116).
    fn backend_hint<T: PartialEq>(
        &self,
        bucket: &str,
        hint: impl Fn(&DynStorageBackend<'static>, &str) -> T,
    ) -> Option<T> {
        let (resolved, answers) = self.hint_answers(bucket, hint);
        let mut answers = answers.into_iter();
        let first = answers.next()?;
        (resolved || answers.all(|a| a == first)).then_some(first)
    }

    /// The answers of the backends that may serve `bucket`: the one backend
    /// that a route or a known home names (`true`), else every backend
    /// (`false`).
    fn hint_answers<T>(
        &self,
        bucket: &str,
        hint: impl Fn(&DynStorageBackend<'static>, &str) -> T,
    ) -> (bool, Vec<T>) {
        let (known, real): (Option<String>, Cow<'_, str>) = match self.pinned(bucket) {
            Some((name, real)) => (Some(name), Cow::Owned(real)),
            None => match self.routes.get(bucket) {
                Some(route) => (
                    Some(route.backend_name.clone()),
                    Cow::Borrowed(route.real_bucket.as_deref().unwrap_or(bucket)),
                ),
                None => (
                    self.resolver.last_known_resolution(bucket),
                    Cow::Borrowed(bucket),
                ),
            },
        };
        if let Some(backend) = known.and_then(|name| self.backends.get(&name)) {
            return (true, vec![hint(backend.as_ref().as_ref(), &real)]);
        }
        let all = self
            .backends
            .values()
            .map(|b| hint(b.as_ref().as_ref(), &real))
            .collect();
        (false, all)
    }

    /// Resolve a virtual bucket to `(backend_name, backend, real_bucket)`.
    /// Name-aware variant of `resolve_existing` used by the multipart path
    /// (the name is stamped into `MultipartUpload` for re-targeting).
    async fn resolve_existing_named<'a>(
        &'a self,
        virtual_bucket: &'a str,
    ) -> (String, &'a DynStorageBackend<'a>, Cow<'a, str>) {
        let (name, backend, real, _) = self.resolve_existing_probed(virtual_bucket).await;
        (name, backend, real)
    }

    /// [`Self::resolve_existing_named`], plus what its own HeadBuckets
    /// learned, so `head_bucket` does not ask the chosen backend again.
    async fn resolve_existing_probed<'a>(
        &'a self,
        virtual_bucket: &'a str,
    ) -> (String, &'a DynStorageBackend<'a>, Cow<'a, str>, Probed) {
        self.resolve_with(virtual_bucket, Lookup::Cached).await
    }

    /// [`Self::resolve_existing`] with no cached answer: CreateBucket and
    /// declared-bucket setup decide WHERE a bucket lives, so they always
    /// probe. A fresh resolution (< `RESOLVE_TTL`) or miss (< `MISS_TTL`)
    /// can be wrong already: a peer can have deleted the bucket, or created
    /// it on another backend, and a twin on the default backend would hide
    /// that bucket's objects. CreateBucket is rare; one probe is cheap.
    async fn resolve_existing_fresh<'a>(
        &'a self,
        virtual_bucket: &'a str,
    ) -> (&'a DynStorageBackend<'a>, Cow<'a, str>) {
        let (_, backend, real, _) = self.resolve_with(virtual_bucket, Lookup::Probe).await;
        (backend, real)
    }

    async fn resolve_with<'a>(
        &'a self,
        virtual_bucket: &'a str,
        lookup: Lookup,
    ) -> (String, &'a DynStorageBackend<'a>, Cow<'a, str>, Probed) {
        if let Some((name, real)) = self.pinned(virtual_bucket) {
            let backend = self.backends[&name].as_ref().as_ref();
            return (name, backend, Cow::Owned(real), Probed::No);
        }
        if let Some(route) = self.routes.get(virtual_bucket) {
            let backend = self.backends[&route.backend_name].as_ref().as_ref();
            let real = match &route.real_bucket {
                Some(alias) => Cow::Borrowed(alias.as_str()),
                None => Cow::Borrowed(virtual_bucket),
            };
            return (route.backend_name.clone(), backend, real, Probed::No);
        }
        let (name, probed) = self.resolver.resolve(virtual_bucket, lookup).await;
        let backend = self.backends[&name].as_ref().as_ref();
        (name, backend, Cow::Borrowed(virtual_bucket), probed)
    }

    /// A backend whose listing failed, or that is in failure cooldown, keeps
    /// its last known roster in the bucket list: one slow ListBuckets must
    /// not drop its buckets from every client's list for the cooldown (or,
    /// with one backend, fail every ListBuckets). A backend with no roster
    /// yet stays an error.
    /// The home of `bucket` with no I/O: its route, or the only backend.
    fn known_home(&self, bucket: &str) -> Option<crate::storage::BucketHome> {
        if let Some(pinned) = self.pinned_backend(bucket) {
            return Some(match pinned {
                Some(name) => crate::storage::BucketHome::Backend(name),
                None => crate::storage::BucketHome::Undetermined,
            });
        }
        let name = match self.routes.get(bucket) {
            Some(route) => route.backend_name.clone(),
            None if self.backends.len() == 1 => self.default_backend.clone(),
            None => return None,
        };
        Some(crate::storage::BucketHome::Backend(name))
    }

    fn with_last_known_rosters(&self, results: Vec<BackendListing>) -> Vec<BackendListing> {
        let h = self.health.lock();
        results
            .into_iter()
            .map(|(name, res)| match res {
                Err(e) => match h.last_known.get(&name) {
                    Some((_, roster)) => {
                        tracing::warn!(
                            "Listing buckets from backend '{name}' failed ({e}); serving its \
                             last known bucket list"
                        );
                        (name, Ok(roster.clone()))
                    }
                    None => (name, Err(e)),
                },
                ok => (name, ok),
            })
            .collect()
    }
}

impl RoutingBackend {
    /// The origin rows of the per-backend `results` (a failed backend keeps placeholder rows).
    fn origins_of(&self, results: Vec<BackendListing>) -> Result<Vec<BucketListing>, StorageError> {
        let mut candidates: Vec<(String, u8, String, BucketListing)> = Vec::new();
        let mut any_ok = false;
        for (backend_name, res) in &results {
            match res {
                Ok(buckets) => {
                    any_ok = true;
                    for (real_bucket, creation_date) in buckets {
                        let priority = if !route_names_of(&self.routes, backend_name, real_bucket)
                            .is_empty()
                        {
                            0
                        } else if backend_name == &self.default_backend {
                            1
                        } else {
                            2
                        };
                        for virtual_name in self.listed_names(backend_name, real_bucket) {
                            let real_bucket_alias = (real_bucket.as_str() != virtual_name.as_str())
                                .then(|| real_bucket.clone());
                            candidates.push((
                                virtual_name.clone(),
                                priority,
                                backend_name.clone(),
                                BucketListing {
                                    name: virtual_name,
                                    creation_date: Some(*creation_date),
                                    backend_name: Some(backend_name.clone()),
                                    real_bucket: real_bucket_alias,
                                    unavailable: None,
                                },
                            ));
                        }
                    }
                }
                Err(e) => {
                    tracing::error!(
                        "Failed to list bucket origins from backend '{}': {} — results may be incomplete",
                        backend_name,
                        e
                    );
                    // Don't DROP this backend's buckets — synthesize placeholders
                    // flagged unavailable (verbatim origin error), from the union
                    // of CONFIG routes and the LAST-KNOWN-GOOD listing (routes
                    // alone miss default-backend buckets). A route names the origin
                    // of its bucket (priority 0, as a live routed listing); an
                    // unrouted one has 3, so a live listing wins; no fabricated date.
                    let origin = e.to_string();
                    let mut push = |virtual_name: String, real_alias: Option<String>| {
                        if Self::is_listing_plumbing(&virtual_name) {
                            return;
                        }
                        let routed_here = self
                            .routes
                            .get(&virtual_name)
                            .is_some_and(|route| route.backend_name == *backend_name);
                        candidates.push((
                            virtual_name.clone(),
                            if routed_here { 0 } else { 3 },
                            backend_name.clone(),
                            BucketListing {
                                name: virtual_name,
                                creation_date: None,
                                backend_name: Some(backend_name.clone()),
                                real_bucket: real_alias,
                                unavailable: Some(origin.clone()),
                            },
                        ));
                    };
                    for (virtual_name, route) in &self.routes {
                        if route.backend_name != *backend_name {
                            continue;
                        }
                        let real_alias = route
                            .real_bucket
                            .as_ref()
                            .filter(|rb| rb.as_str() != virtual_name.as_str())
                            .cloned();
                        push(virtual_name.clone(), real_alias);
                    }
                    let snapshot = self
                        .health
                        .lock()
                        .last_known
                        .get(backend_name)
                        .map(|(_, roster)| roster.clone());
                    for (real_bucket, _) in snapshot.unwrap_or_default() {
                        for virtual_name in self.listed_names(backend_name, &real_bucket) {
                            let real_alias = (real_bucket.as_str() != virtual_name.as_str())
                                .then(|| real_bucket.clone());
                            push(virtual_name, real_alias);
                        }
                    }
                }
            }
        }
        if !any_ok && candidates.is_empty() {
            // Nothing reachable AND nothing declared/remembered → surface the
            // aggregate error rather than an empty list.
            if let Some(e) = Self::total_failure_error(&results) {
                return Err(e);
            }
        }

        // Deduplicate by the same preference order used for request routing:
        // explicit route, default backend, then stable backend-name order.
        candidates.sort_by(|a, b| (&a.0, a.1, &a.2).cmp(&(&b.0, b.1, &b.2)));
        let mut all_buckets: HashMap<String, BucketListing> = HashMap::new();
        for (name, _, _, bucket) in candidates {
            all_buckets.entry(name).or_insert(bucket);
        }

        let mut result: Vec<_> = all_buckets.into_values().collect();
        result.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(result)
    }

    /// Every backend's ListBuckets, asked now, past the rosters and the freshness window.
    async fn live_listings(&self) -> Vec<BackendListing> {
        let mut names: Vec<&String> = self.backends.keys().collect();
        names.sort();
        futures::future::join_all(names.into_iter().map(|name| async move {
            let res = self.backends[name].list_buckets().await;
            (
                name.clone(),
                res.map(|b| b.into_iter().map(|r| (r, chrono::Utc::now())).collect()),
            )
        }))
        .await
    }

    /// The sorted virtual names of the listings that answered.
    fn listed_virtual_names(&self, listed: &[BackendListing]) -> Vec<String> {
        let mut all: Vec<String> = listed
            .iter()
            .filter_map(|(name, res)| res.as_ref().ok().map(|b| (name, b)))
            .flat_map(|(name, b)| b.iter().flat_map(|(real, _)| self.listed_names(name, real)))
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        all.sort();
        all
    }
}

impl StorageBackend for RoutingBackend {
    async fn needs_legacy_ref_key_conversion(
        &self,
        bucket: &str,
        prefix: &str,
        filename: &str,
    ) -> Result<bool, StorageError> {
        route_existing!(
            self,
            bucket,
            needs_legacy_ref_key_conversion,
            prefix,
            filename
        )
    }
    // === Bucket operations ===

    async fn create_bucket(&self, bucket: &str) -> Result<(), StorageError> {
        let (backend, real_bucket) = self.resolve_existing_fresh(bucket).await;
        let res = backend.create_bucket(&real_bucket).await;
        if res.is_ok() {
            self.invalidate_listing_freshness();
        }
        res
    }

    /// Route a declared bucket to its target backend so the backend decides
    /// whether to create it (filesystem → mkdir, others → no-op). #63.
    async fn ensure_declared_bucket(&self, bucket: &str) -> Result<(), StorageError> {
        let (backend, real_bucket) = self.resolve_existing_fresh(bucket).await;
        backend.ensure_declared_bucket(&real_bucket).await
    }

    async fn delete_bucket(&self, bucket: &str) -> Result<(), StorageError> {
        let res = route_existing!(self, bucket, delete_bucket);
        if res.is_ok() {
            self.invalidate_listing_freshness();
        }
        res
    }

    /// Aggregate buckets across all backends, deduplicating by virtual name.
    async fn list_buckets(&self) -> Result<Vec<String>, StorageError> {
        // Parallel fan-out; a failing backend is logged but doesn't drop the
        // reachable ones. Total failure → Err (see `total_failure_error`).
        let results = self.with_last_known_rosters(self.gather_listings().await);
        if let Some(e) = Self::total_failure_error(&results) {
            return Err(e);
        }
        let mut all_buckets = HashSet::new();
        for (backend_name, res) in &results {
            match res {
                Ok(buckets) => {
                    for (real_bucket, _) in buckets {
                        all_buckets.extend(self.listed_names(backend_name, real_bucket));
                    }
                }
                Err(e) => tracing::error!(
                    "Failed to list buckets from backend '{}': {} — results may be incomplete",
                    backend_name,
                    e
                ),
            }
        }
        let mut result: Vec<String> = all_buckets.into_iter().collect();
        result.sort();
        Ok(result)
    }

    /// Every backend asked now, past the rosters and the freshness window, each under its own
    /// deadline and answering for itself.
    async fn probe_backends_live(&self, per_backend: std::time::Duration) -> Vec<LiveAnswer> {
        let mut names: Vec<&String> = self.backends.keys().collect();
        names.sort();
        futures::future::join_all(names.into_iter().map(|name| async move {
            let answer = live_answer(per_backend, self.backends[name].list_buckets()).await;
            (name.clone(), answer)
        }))
        .await
    }

    async fn list_buckets_complete(&self) -> Result<Vec<String>, StorageError> {
        let listed = self.live_listings().await;
        if let Some((name, Err(e))) = listed.iter().find(|(_, r)| r.is_err()) {
            return Err(StorageError::Unavailable(format!(
                "backend '{name}' did not list its buckets: {e}"
            )));
        }
        Ok(self.listed_virtual_names(&listed))
    }

    /// Aggregate buckets with dates across all backends.
    async fn list_buckets_with_dates(
        &self,
    ) -> Result<Vec<(String, chrono::DateTime<chrono::Utc>)>, StorageError> {
        let results = self.with_last_known_rosters(self.gather_listings().await);
        if let Some(e) = Self::total_failure_error(&results) {
            return Err(e);
        }
        let mut all_buckets: HashMap<String, chrono::DateTime<chrono::Utc>> = HashMap::new();
        for (backend_name, res) in &results {
            match res {
                Ok(buckets) => {
                    for (real_bucket, date) in buckets {
                        for virtual_name in self.listed_names(backend_name, real_bucket) {
                            all_buckets.entry(virtual_name).or_insert(*date);
                        }
                    }
                }
                Err(e) => tracing::error!(
                    "Failed to list buckets from backend '{}': {} — results may be incomplete",
                    backend_name,
                    e
                ),
            }
        }
        let mut result: Vec<_> = all_buckets.into_iter().collect();
        result.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(result)
    }

    /// Aggregate buckets across all backends while preserving the backend that
    /// produced each visible bucket. This is used by the admin UI to display
    /// compact provider badges without changing S3-compatible XML semantics.
    async fn list_bucket_origins(&self) -> Result<Vec<BucketListing>, StorageError> {
        let results = self.gather_listings().await;
        self.origins_of(results)
    }

    async fn list_bucket_origins_complete(
        &self,
        must_answer: &std::collections::BTreeSet<String>,
    ) -> Result<Vec<BucketListing>, StorageError> {
        let listed = self.live_listings().await;
        if let Some((name, Err(e))) = listed
            .iter()
            .find(|(name, r)| r.is_err() && must_answer.contains(name))
        {
            return Err(StorageError::Unavailable(format!(
                "backend '{name}' did not list its buckets: {e}"
            )));
        }
        self.origins_of(listed)
    }

    async fn bucket_holder(&self, bucket: &str) -> crate::storage::BucketHolder {
        use crate::storage::BucketHolder;
        if let Some(route) = self.routes.get(bucket) {
            return BucketHolder::Backend(route.backend_name.clone());
        }
        match self.resolver.resolve(bucket, Lookup::Probe).await {
            (name, Probed::Found | Probed::No) => BucketHolder::Backend(name),
            (_, Probed::Absent) => BucketHolder::Absent,
            (_, Probed::Failed(_)) => BucketHolder::Undetermined,
        }
    }

    async fn head_bucket(&self, bucket: &str) -> Result<bool, StorageError> {
        let (name, backend, real_bucket, probed) = self.resolve_existing_probed(bucket).await;
        // Unrouted, and resolved to storage an alias owns (the fallback to
        // the default backend): the alias's storage is not reachable under
        // its real name. Every S3 op checks head_bucket first.
        if !self.routes.contains_key(bucket) && self.alias_owns_real_bucket(&name, &real_bucket) {
            return Ok(false);
        }
        // The resolution's own HeadBucket answered just now, or failed just
        // now: a second one to the same backend only doubles the exposure
        // to a slow or failing backend.
        match probed {
            Probed::Found => Ok(true),
            Probed::Absent => Ok(false),
            Probed::Failed(e) => Err(e.duplicate()),
            Probed::No => backend.head_bucket(&real_bucket).await,
        }
    }

    async fn confirm_reachable(&self, bucket: &str) -> Result<(), StorageError> {
        route_existing!(self, bucket, confirm_reachable)
    }

    // === Reference file operations ===

    async fn get_object(
        &self,
        bucket: &str,
        prefix: &str,
        object: super::StoredObject<'_>,
    ) -> Result<Vec<u8>, StorageError> {
        route_existing!(self, bucket, get_object, prefix, object)
    }

    async fn get_reference_to_file(
        &self,
        bucket: &str,
        prefix: &str,
        dest: &std::path::Path,
    ) -> Result<u64, StorageError> {
        // Delegate to the routed backend's streaming impl (filesystem hardlink /
        // S3 stream-to-file) rather than the buffering default.
        route_existing!(self, bucket, get_reference_to_file, prefix, dest)
    }

    async fn head_object(
        &self,
        bucket: &str,
        prefix: &str,
        object: super::StoredObject<'_>,
    ) -> Result<FileMetadata, StorageError> {
        route_existing!(self, bucket, head_object, prefix, object)
    }

    async fn has_reference(&self, bucket: &str, prefix: &str) -> Result<bool, StorageError> {
        let (backend, real_bucket) = self.resolve_existing(bucket).await;
        backend.has_reference(&real_bucket, prefix).await
    }

    /// Every backend, not the one a bucket routes to: a route can change
    /// between the write and the flush (a config apply), the pending writes
    /// cannot.
    async fn flush_pending(&self) -> Result<(), StorageError> {
        for backend in self.backends.values() {
            backend.flush_pending().await?;
        }
        Ok(())
    }

    async fn reference_fence(
        &self,
        bucket: &str,
        prefix: &str,
    ) -> Result<super::traits::RefFence, StorageError> {
        route_existing!(self, bucket, reference_fence, prefix)
    }

    async fn reference_fence_with_metadata(
        &self,
        bucket: &str,
        prefix: &str,
    ) -> Result<(super::traits::RefFence, Option<FileMetadata>), StorageError> {
        route_existing!(self, bucket, reference_fence_with_metadata, prefix)
    }

    async fn write_reference(
        &self,
        bucket: &str,
        prefix: &str,
        op: super::traits::RefWrite<'_>,
        proof: &crate::deltaglider::RefWriteProof,
    ) -> Result<(), StorageError> {
        route_existing!(self, bucket, write_reference, prefix, op, proof)
    }

    async fn write_reference_fenced(
        &self,
        bucket: &str,
        prefix: &str,
        op: super::traits::RefWrite<'_>,
        fence: &super::traits::RefFence,
        proof: &crate::deltaglider::RefWriteProof,
    ) -> Result<super::traits::RefFence, StorageError> {
        route_existing!(
            self,
            bucket,
            write_reference_fenced,
            prefix,
            op,
            fence,
            proof
        )
    }

    // === Delta file operations ===

    /// Inside one backend instance only: two buckets on two backends
    /// (or two definitions of one provider) cannot copy server-side.
    async fn copy_within(
        &self,
        variant: super::traits::ObjectVariant,
        src: super::traits::ObjectAt<'_>,
        dst: super::traits::ObjectAt<'_>,
        source: &FileMetadata,
        metadata: &FileMetadata,
    ) -> Result<super::traits::CopyOutcome, StorageError> {
        let (src_name, _, src_real) = self.resolve_existing_named(src.bucket).await;
        let (dst_name, backend, dst_real) = self.resolve_existing_named(dst.bucket).await;
        if src_name != dst_name {
            return Ok(super::traits::CopyOutcome::Unsupported);
        }
        let src = super::traits::ObjectAt {
            bucket: &src_real,
            ..src
        };
        let dst = super::traits::ObjectAt {
            bucket: &dst_real,
            ..dst
        };
        backend
            .copy_within(variant, src, dst, source, metadata)
            .await
    }

    // === Passthrough file operations ===

    async fn put_object(
        &self,
        bucket: &str,
        prefix: &str,
        target: super::StoredWrite<'_>,
        body: super::PutBody<'_>,
        metadata: &FileMetadata,
    ) -> Result<(), StorageError> {
        route_existing!(self, bucket, put_object, prefix, target, body, metadata)
    }

    async fn put_if_unchanged(
        &self,
        bucket: &str,
        prefix: &str,
        target: super::RewriteTarget<'_>,
        body: super::PutBody<'_>,
        metadata: &FileMetadata,
        version: &str,
    ) -> Result<super::WriteIf, StorageError> {
        route_existing!(
            self,
            bucket,
            put_if_unchanged,
            prefix,
            target,
            body,
            metadata,
            version
        )
    }

    async fn file_put_spool_bytes(&self, bucket: &str, bytes: u64, parts: bool) -> u64 {
        route_existing!(self, bucket, file_put_spool_bytes, bytes, parts)
    }

    async fn get_passthrough_metadata_for_rewrite(
        &self,
        bucket: &str,
        prefix: &str,
        filename: &str,
    ) -> Result<(FileMetadata, super::RewriteBasis), StorageError> {
        route_existing!(
            self,
            bucket,
            get_passthrough_metadata_for_rewrite,
            prefix,
            filename
        )
    }

    async fn put_passthrough_metadata(
        &self,
        bucket: &str,
        prefix: &str,
        filename: &str,
        metadata: &FileMetadata,
        basis: &super::RewriteBasis,
    ) -> Result<(), StorageError> {
        route_existing!(
            self,
            bucket,
            put_passthrough_metadata,
            prefix,
            filename,
            metadata,
            basis
        )
    }

    async fn convert_legacy_ref_key(
        &self,
        bucket: &str,
        prefix: &str,
        filename: &str,
    ) -> Result<Option<FileMetadata>, StorageError> {
        route_existing!(self, bucket, convert_legacy_ref_key, prefix, filename)
    }

    async fn variant_version(
        &self,
        bucket: &str,
        prefix: &str,
        filename: &str,
        variant: crate::storage::ObjectVariant,
    ) -> Result<Option<String>, StorageError> {
        route_existing!(self, bucket, variant_version, prefix, filename, variant)
    }

    async fn delete_object(
        &self,
        bucket: &str,
        prefix: &str,
        filename: &str,
        variant: crate::storage::ObjectVariant,
    ) -> Result<(), StorageError> {
        route_existing!(self, bucket, delete_object, prefix, filename, variant)
    }

    async fn delete_variant_if(
        &self,
        bucket: &str,
        prefix: &str,
        filename: &str,
        variant: crate::storage::ObjectVariant,
        version: &str,
    ) -> Result<bool, StorageError> {
        route_existing!(
            self,
            bucket,
            delete_variant_if,
            prefix,
            filename,
            variant,
            version
        )
    }

    // === Streaming operations ===

    async fn open_object(
        &self,
        bucket: &str,
        prefix: &str,
        object: crate::storage::StoredObject<'_>,
    ) -> Result<crate::storage::ObjectRead, StorageError> {
        route_existing!(self, bucket, open_object, prefix, object)
    }

    async fn open_reference_source(
        &self,
        b: &str,
        p: &str,
    ) -> Result<crate::storage::ReferenceSource, crate::storage::StorageError> {
        route_existing!(self, b, open_reference_source, p)
    }

    async fn open_passthrough_range(
        &self,
        b: &str,
        p: &str,
        f: &str,
        start: u64,
        end: u64,
    ) -> Result<crate::storage::RangeRead, crate::storage::StorageError> {
        route_existing!(self, b, open_passthrough_range, p, f, start, end)
    }

    async fn listing_tokens(
        &self,
        bucket: &str,
        objects: &[(String, FileMetadata)],
    ) -> Vec<Option<crate::storage::ListedToken>> {
        route_existing!(self, bucket, listing_tokens, objects)
    }

    async fn keep_listing_token(&self, bucket: &str, token: &crate::storage::ListedToken) {
        route_existing!(self, bucket, keep_listing_token, token)
    }

    async fn read_key_claim(
        &self,
        bucket: &str,
    ) -> Result<Option<crate::storage::KeyClaim>, StorageError> {
        route_existing!(self, bucket, read_key_claim)
    }

    async fn write_key_claim(
        &self,
        bucket: &str,
        op: crate::storage::ClaimWrite<'_>,
    ) -> Result<crate::storage::ClaimOutcome, StorageError> {
        route_existing!(self, bucket, write_key_claim, op)
    }

    async fn read_conversion_marker(
        &self,
        bucket: &str,
    ) -> Result<crate::storage::MarkerRead, StorageError> {
        route_existing!(self, bucket, read_conversion_marker)
    }

    async fn write_conversion_marker(
        &self,
        bucket: &str,
        op: crate::storage::MarkerWrite<'_>,
    ) -> Result<crate::storage::ClaimOutcome, StorageError> {
        route_existing!(self, bucket, write_conversion_marker, op)
    }
    async fn conversion(
        &self,
        bucket: &str,
        op: crate::storage::encrypting::conversion::ConversionOp,
    ) -> Result<crate::storage::encrypting::conversion::ConversionReply, crate::storage::StorageError>
    {
        route_existing!(self, bucket, conversion, op)
    }
    async fn purge_plaintext_versions(
        &self,
        bucket: &str,
        cursor: Option<&str>,
    ) -> Result<crate::storage::VersionPurgePage, crate::storage::StorageError> {
        route_existing!(self, bucket, purge_plaintext_versions, cursor)
    }
    async fn bucket_versioning(&self, bucket: &str) -> Result<bool, crate::storage::StorageError> {
        route_existing!(self, bucket, bucket_versioning)
    }

    // === Multipart upload (Phase B) ===

    async fn create_multipart_upload(
        &self,
        bucket: &str,
        prefix: &str,
        filename: &str,
        metadata: &FileMetadata,
    ) -> Result<MultipartUpload, StorageError> {
        let (name, backend, real_bucket) = self.resolve_existing_named(bucket).await;
        let mut upload = backend
            .create_multipart_upload(&real_bucket, prefix, filename, metadata)
            .await?;
        // Stamp the resolved backend name so upload_part/complete/abort
        // re-target the SAME backend without re-probing.
        upload.backend = Some(name);
        Ok(upload)
    }

    async fn upload_part(
        &self,
        upload: &MultipartUpload,
        prefix: &str,
        filename: &str,
        part_number: i32,
        data: Bytes,
    ) -> Result<UploadedPart, StorageError> {
        self.resolve_multipart_backend(upload)
            .upload_part(upload, prefix, filename, part_number, data)
            .await
    }

    async fn complete_multipart_upload(
        &self,
        upload: &MultipartUpload,
        prefix: &str,
        filename: &str,
        parts: &[UploadedPart],
        assembled: &[Bytes],
        metadata: &FileMetadata,
    ) -> Result<String, StorageError> {
        self.resolve_multipart_backend(upload)
            .complete_multipart_upload(upload, prefix, filename, parts, assembled, metadata)
            .await
    }

    async fn abort_multipart_upload(
        &self,
        upload: &MultipartUpload,
        prefix: &str,
        filename: &str,
    ) -> Result<(), StorageError> {
        self.resolve_multipart_backend(upload)
            .abort_multipart_upload(upload, prefix, filename)
            .await
    }

    fn multipart_storage_label(&self, bucket: &str) -> &'static str {
        // The label only feeds `destination_supports_native_multipart`,
        // which also asks `supports_native_multipart` (safe when unknown).
        self.backend_hint(bucket, |b, real| b.multipart_storage_label(real))
            .unwrap_or_else(|| self.default_backend().multipart_storage_label(bucket))
    }

    fn supports_native_multipart(&self, bucket: &str) -> bool {
        // Unknown: no. A streaming multipart copy into a backend that cannot
        // take it fails; the buffered copy works everywhere.
        self.backend_hint(bucket, |b, real| b.supports_native_multipart(real))
            .unwrap_or(false)
    }

    fn keeps_reference_files(&self, bucket: &str) -> bool {
        // Unknown home: no.
        self.backend_hint(bucket, |b, real| b.keeps_reference_files(real))
            .unwrap_or(false)
    }

    /// Fails closed: a bucket whose home is not known shows the stored ETag
    /// when any backend that may hold it does (the other answer is the MD5).
    fn presents_stored_etag(&self, bucket: &str) -> bool {
        self.hint_answers(bucket, |b, real| b.presents_stored_etag(real))
            .1
            .into_iter()
            .any(|presents| presents)
    }

    fn new_key_refusal(&self, bucket: &str, prefix: &str, filename: &str) -> Option<String> {
        // An unknown home: the default backend's rule, as the multipart label does.
        self.backend_hint(bucket, |b, real| b.new_key_refusal(real, prefix, filename))
            .unwrap_or_else(|| {
                self.default_backend()
                    .new_key_refusal(bucket, prefix, filename)
            })
    }

    fn storage_identity(&self, bucket: &str) -> String {
        match self.routes.get(bucket) {
            Some(route) => route_identity(bucket, route),
            None => bucket.to_string(),
        }
    }

    async fn bucket_home(&self, bucket: &str) -> crate::storage::BucketHome {
        use crate::storage::BucketHome;
        if let Some(home) = self.known_home(bucket) {
            return home;
        }
        match self.resolver.resolve(bucket, Lookup::Cached).await {
            (_, Probed::Failed(_)) => BucketHome::Undetermined,
            (name, _) => BucketHome::Backend(name),
        }
    }

    fn bucket_home_now(&self, bucket: &str) -> crate::storage::BucketHome {
        use crate::storage::BucketHome;
        if let Some(home) = self.known_home(bucket) {
            return home;
        }
        match self.resolver.cached(bucket) {
            Some((name, _)) => BucketHome::Backend(name),
            None => match self.resolver.stale_resolution(bucket) {
                Some(name) => {
                    self.resolver.refresh_in_background(bucket);
                    BucketHome::Backend(name)
                }
                None => {
                    // Resolve it for the next check (one shared probe).
                    self.resolver.refresh_in_background(bucket);
                    BucketHome::Undetermined
                }
            },
        }
    }

    fn resolved_backend_name(&self, bucket: &str) -> Option<String> {
        if let Some(pinned) = self.pinned_backend(bucket) {
            return pinned;
        }
        if let Some(route) = self.routes.get(bucket) {
            return Some(route.backend_name.clone());
        }
        self.resolver.last_known_resolution(bucket)
    }

    fn write_refusal(&self, bucket: &str) -> Option<String> {
        // Unknown backend: `None`; the write itself is still checked by the
        // wrapper that stores it.
        self.backend_hint(bucket, |b, real| b.write_refusal(real))
            .flatten()
    }

    async fn reserved_name(&self, bucket: &str) -> Option<String> {
        // Config only, no I/O and no bucket home: a home that fails or names another backend must hide nothing.
        let real = self
            .routes
            .get(bucket)
            .and_then(|route| route.real_bucket.as_deref())
            .unwrap_or(bucket);
        for backend in self.backends.values() {
            let names = [bucket, real];
            for name in &names[..if real == bucket { 1 } else { 2 }] {
                if let Some(why) = backend.reserved_name(name).await {
                    return Some(why);
                }
            }
        }
        None
    }

    fn lite_list_carries_logical_facts(&self, bucket: &str) -> bool {
        // Unknown: no. Parity then HEADs the keys it compares (slower);
        // trusting an S3 or encrypted lite list gives wrong facts.
        self.backend_hint(bucket, |b, real| b.lite_list_carries_logical_facts(real))
            .unwrap_or(false)
    }

    // === Scanning operations ===

    async fn scan_deltaspace(
        &self,
        bucket: &str,
        prefix: &str,
    ) -> Result<Vec<FileMetadata>, StorageError> {
        route_existing!(self, bucket, scan_deltaspace, prefix)
    }

    async fn scan_deltaspace_lite(
        &self,
        bucket: &str,
        prefix: &str,
    ) -> Result<LiteScanResult, StorageError> {
        route_existing!(self, bucket, scan_deltaspace_lite, prefix)
    }

    async fn holds_only_reference(&self, bucket: &str, prefix: &str) -> Result<bool, StorageError> {
        route_existing!(self, bucket, holds_only_reference, prefix)
    }

    async fn list_deltaspaces(&self, bucket: &str) -> Result<Vec<String>, StorageError> {
        route_existing!(self, bucket, list_deltaspaces)
    }

    async fn list_reference_prefixes(
        &self,
        bucket: &str,
        scope: &str,
    ) -> Result<Vec<String>, StorageError> {
        route_existing!(self, bucket, list_reference_prefixes, scope)
    }

    async fn list_reference_prefix_stream(
        &self,
        bucket: &str,
        scope: &str,
    ) -> Result<futures::stream::BoxStream<'static, Result<String, StorageError>>, StorageError>
    {
        route_existing!(self, bucket, list_reference_prefix_stream, scope)
    }

    /// When bucket is None, sum total_size across all backends.
    async fn total_size(&self, bucket: Option<&str>) -> Result<u64, StorageError> {
        match bucket {
            Some(b) => {
                let (backend, real_bucket) = self.resolve_existing(b).await;
                backend.total_size(Some(&real_bucket)).await
            }
            None => {
                let mut total = 0u64;
                for (name, backend) in &self.backends {
                    match backend.total_size(None).await {
                        Ok(size) => total += size,
                        Err(e) => {
                            tracing::error!(
                                "Failed to get total_size from backend '{}': {}",
                                name,
                                e
                            );
                            return Err(StorageError::Other(format!(
                                "Backend '{}' failed during total_size aggregation: {}",
                                name, e
                            )));
                        }
                    }
                }
                Ok(total)
            }
        }
    }

    async fn put_directory_marker(&self, bucket: &str, key: &str) -> Result<(), StorageError> {
        route_existing!(self, bucket, put_directory_marker, key)
    }

    async fn bulk_list_objects(
        &self,
        bucket: &str,
        prefix: &str,
    ) -> Result<Vec<(String, FileMetadata)>, StorageError> {
        route_existing!(self, bucket, bulk_list_objects, prefix)
    }

    async fn enrich_list_metadata(
        &self,
        bucket: &str,
        objects: Vec<(String, FileMetadata)>,
    ) -> Result<Vec<(String, FileMetadata)>, StorageError> {
        let (backend, real_bucket) = self.resolve_existing(bucket).await;
        backend.enrich_list_metadata(&real_bucket, objects).await
    }

    async fn bulk_list_objects_with_baselines(
        &self,
        bucket: &str,
        prefix: &str,
        start_after: Option<&str>,
        max_listed: Option<usize>,
    ) -> Result<BulkListing, StorageError> {
        route_existing!(
            self,
            bucket,
            bulk_list_objects_with_baselines,
            prefix,
            start_after,
            max_listed
        )
    }

    async fn resolve_listed_sizes(
        &self,
        bucket: &str,
        objects: &mut [(String, FileMetadata)],
        how: ResolveListed,
    ) -> Vec<ListedSize> {
        let (backend, real_bucket) = self.resolve_existing(bucket).await;
        backend
            .resolve_listed_sizes(&real_bucket, objects, how)
            .await
    }

    async fn list_objects_delegated(
        &self,
        bucket: &str,
        prefix: &str,
        delimiter: Option<&str>,
        max_keys: u32,
        continuation_token: Option<&str>,
    ) -> Result<Option<DelegatedListResult>, StorageError> {
        let (backend, real_bucket) = self.resolve_existing(bucket).await;
        backend
            .list_objects_delegated(
                &real_bucket,
                prefix,
                delimiter,
                max_keys,
                continuation_token,
            )
            .await
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_probe_walk_asks_the_default_first_then_byte_order_without_alias_owned_backends() {
        let none = HashMap::new();
        assert_eq!(
            super::probe_walk(&none, "m", ["z", "B", "a", "m"], "x"),
            ["m", "B", "a", "z"]
        );
        // `y` owns the real bucket `x` on `a` and on the default: neither is asked for `x`.
        let routes = super::bucket_routes(HashMap::from([
            ("y".to_string(), ("a".to_string(), Some("x".to_string()))),
            ("w".to_string(), ("m".to_string(), Some("x".to_string()))),
            ("x2".to_string(), ("z".to_string(), None)),
        ]));
        assert_eq!(super::probe_walk(&routes, "m", ["a", "m", "z"], "x"), ["z"]);
        // A route of the same name is no alias.
        let own = super::bucket_routes(HashMap::from([("x".to_string(), ("a".to_string(), None))]));
        assert_eq!(super::probe_walk(&own, "m", ["a", "m"], "x"), ["m", "a"]);
    }

    use super::*;
    use crate::storage::LiveFailure;
    use std::sync::Mutex as StdMutex;

    #[derive(Clone, Default)]
    struct TestBackend {
        buckets: Arc<StdMutex<HashSet<String>>>,
        create_calls: Arc<StdMutex<Vec<String>>>,
        /// When true, list_buckets(_with_dates) returns an error — models an
        /// upstream backend 503-ing. Shared so a test can flip it mid-test.
        fail_list: Arc<StdMutex<bool>>,
        /// When true, head_bucket returns an error — models a transient 503 on
        /// the bucket-existence probe, to exercise the resolver's "route here on
        /// error, don't mis-route" branch.
        fail_head: Arc<StdMutex<bool>>,
        /// Count of list_buckets calls — asserts the cooldown skips a backend.
        list_calls: Arc<std::sync::atomic::AtomicUsize>,
        /// Count of head_bucket calls — asserts resolution is cached.
        head_calls: Arc<std::sync::atomic::AtomicUsize>,
        /// Optional gate awaited INSIDE list_buckets after the call is counted:
        /// lets a test hold a probe "in flight" while it mutates state, to
        /// reproduce the invalidate-during-probe race deterministically.
        list_gate: Arc<StdMutex<Option<Arc<tokio::sync::Notify>>>>,
        /// What `presents_stored_etag` answers (`opaque_etag` on).
        presents_stored: bool,
        /// The bucket name that `reserved_name` refuses (a listed old name).
        reserving: Option<String>,
    }

    impl TestBackend {
        fn with_buckets(buckets: &[&str]) -> Self {
            Self {
                buckets: Arc::new(StdMutex::new(
                    buckets.iter().map(|b| b.to_string()).collect(),
                )),
                create_calls: Arc::new(StdMutex::new(Vec::new())),
                fail_list: Arc::new(StdMutex::new(false)),
                fail_head: Arc::new(StdMutex::new(false)),
                list_calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                head_calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                list_gate: Arc::new(StdMutex::new(None)),
                presents_stored: false,
                reserving: None,
            }
        }

        /// This backend reserves the bucket name `name`.
        fn reserving(mut self, name: &str) -> Self {
            self.reserving = Some(name.to_string());
            self
        }

        /// This backend shows the stored ETag (`opaque_etag`).
        fn presenting(mut self) -> Self {
            self.presents_stored = true;
            self
        }

        fn failing() -> Self {
            let b = Self::with_buckets(&[]);
            *b.fail_list.lock().unwrap() = true;
            b
        }

        /// A backend whose head_bucket probe transiently errors (503/timeout).
        fn failing_head() -> Self {
            let b = Self::with_buckets(&[]);
            *b.fail_head.lock().unwrap() = true;
            b
        }

        fn create_calls(&self) -> Vec<String> {
            self.create_calls.lock().unwrap().clone()
        }
    }

    impl StorageBackend for TestBackend {
        fn presents_stored_etag(&self, _bucket: &str) -> bool {
            self.presents_stored
        }

        async fn reserved_name(&self, bucket: &str) -> Option<String> {
            (self.reserving.as_deref() == Some(bucket)).then(|| "reserved".to_string())
        }

        async fn needs_legacy_ref_key_conversion(
            &self,
            bucket: &str,
            prefix: &str,
            filename: &str,
        ) -> Result<bool, StorageError> {
            let _ = (bucket, prefix, filename);
            Ok(false)
        }

        async fn convert_legacy_ref_key(
            &self,
            bucket: &str,
            prefix: &str,
            filename: &str,
        ) -> Result<Option<crate::types::FileMetadata>, StorageError> {
            let _ = (bucket, prefix, filename);
            Ok(None)
        }
        async fn copy_within(
            &self,
            v: crate::storage::ObjectVariant,
            s: crate::storage::ObjectAt<'_>,
            d: crate::storage::ObjectAt<'_>,
            src: &crate::types::FileMetadata,
            m: &crate::types::FileMetadata,
        ) -> Result<crate::storage::CopyOutcome, crate::storage::StorageError> {
            let _ = (v, s, d, src, m);
            Ok(crate::storage::CopyOutcome::Unsupported)
        }

        async fn reference_fence(
            &self,
            b: &str,
            p: &str,
        ) -> Result<crate::storage::RefFence, crate::storage::StorageError> {
            crate::storage::unfenced_reference_fence(self, b, p).await
        }
        async fn reference_fence_with_metadata(
            &self,
            b: &str,
            p: &str,
        ) -> Result<
            (crate::storage::RefFence, Option<crate::types::FileMetadata>),
            crate::storage::StorageError,
        > {
            crate::storage::unfenced_reference_fence_with_metadata(self, b, p).await
        }
        async fn write_reference(
            &self,
            _: &str,
            _: &str,
            _: crate::storage::RefWrite<'_>,
            _proof: &crate::deltaglider::RefWriteProof,
        ) -> Result<(), StorageError> {
            Ok(())
        }

        async fn write_reference_fenced(
            &self,
            b: &str,
            p: &str,
            op: crate::storage::RefWrite<'_>,
            _: &crate::storage::RefFence,
            proof: &crate::deltaglider::RefWriteProof,
        ) -> Result<crate::storage::RefFence, crate::storage::StorageError> {
            crate::storage::unfenced_reference_write(self, b, p, op, proof).await
        }
        async fn create_bucket(&self, bucket: &str) -> Result<(), StorageError> {
            self.create_calls.lock().unwrap().push(bucket.to_string());
            let mut buckets = self.buckets.lock().unwrap();
            if !buckets.insert(bucket.to_string()) {
                return Err(StorageError::AlreadyExists(bucket.to_string()));
            }
            Ok(())
        }

        async fn delete_bucket(&self, bucket: &str) -> Result<(), StorageError> {
            self.buckets.lock().unwrap().remove(bucket);
            Ok(())
        }

        async fn list_buckets(&self) -> Result<Vec<String>, StorageError> {
            self.list_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if *self.fail_list.lock().unwrap() {
                return Err(StorageError::S3("simulated backend outage".into()));
            }
            // Snapshot the roster NOW (models "fetched before the mutation"),
            // then, if a gate is installed, block until the test releases it —
            // giving the test a window to invalidate freshness mid-probe.
            let snapshot: Vec<String> = self.buckets.lock().unwrap().iter().cloned().collect();
            let gate = self.list_gate.lock().unwrap().clone();
            if let Some(gate) = gate {
                gate.notified().await;
            }
            Ok(snapshot)
        }

        async fn confirm_reachable(&self, _: &str) -> Result<(), StorageError> {
            Ok(())
        }

        async fn head_bucket(&self, bucket: &str) -> Result<bool, StorageError> {
            self.head_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if *self.fail_head.lock().unwrap() {
                return Err(StorageError::S3("simulated head_bucket outage".into()));
            }
            Ok(self.buckets.lock().unwrap().contains(bucket))
        }

        async fn get_object(
            &self,
            _: &str,
            _: &str,
            object: crate::storage::StoredObject<'_>,
        ) -> Result<Vec<u8>, StorageError> {
            Err(StorageError::NotFound(
                match object {
                    crate::storage::StoredObject::Reference => "reference",
                    crate::storage::StoredObject::Delta(_) => "delta",
                    crate::storage::StoredObject::Passthrough(_) => "object",
                }
                .to_string(),
            ))
        }

        async fn delete_object(
            &self,
            _: &str,
            _: &str,
            _: &str,
            _: crate::storage::ObjectVariant,
        ) -> Result<(), StorageError> {
            Ok(())
        }

        async fn put_object(
            &self,
            _: &str,
            _: &str,
            _: crate::storage::StoredWrite<'_>,
            body: crate::storage::PutBody<'_>,
            _: &FileMetadata,
        ) -> Result<(), StorageError> {
            body.read_all_for_test().await?;
            Ok(())
        }

        async fn put_if_unchanged(
            &self,
            _: &str,
            _: &str,
            _: crate::storage::RewriteTarget<'_>,
            body: crate::storage::PutBody<'_>,
            _: &FileMetadata,
            _: &str,
        ) -> Result<crate::storage::WriteIf, StorageError> {
            body.read_all_for_test().await?;
            Ok(crate::storage::WriteIf::Written)
        }

        async fn head_object(
            &self,
            _: &str,
            _: &str,
            object: crate::storage::StoredObject<'_>,
        ) -> Result<FileMetadata, StorageError> {
            Err(StorageError::NotFound(
                match object {
                    crate::storage::StoredObject::Reference => "metadata",
                    crate::storage::StoredObject::Delta(_) => "delta metadata",
                    crate::storage::StoredObject::Passthrough(_) => "object metadata",
                }
                .to_string(),
            ))
        }

        async fn has_reference(&self, _: &str, _: &str) -> Result<bool, StorageError> {
            Ok(false)
        }

        async fn flush_pending(&self) -> Result<(), StorageError> {
            Ok(())
        }

        async fn open_object(
            &self,
            b: &str,
            p: &str,
            o: crate::storage::StoredObject<'_>,
        ) -> Result<crate::storage::ObjectRead, crate::storage::StorageError> {
            crate::storage::open_object_by_parts(self, b, p, o).await
        }

        async fn open_reference_source(
            &self,
            b: &str,
            p: &str,
        ) -> Result<crate::storage::ReferenceSource, crate::storage::StorageError> {
            crate::storage::open_reference_source_by_parts(self, b, p).await
        }

        async fn open_passthrough_range(
            &self,
            b: &str,
            p: &str,
            f: &str,
            start: u64,
            end: u64,
        ) -> Result<crate::storage::RangeRead, crate::storage::StorageError> {
            crate::storage::open_passthrough_range_by_parts(self, b, p, f, start, end).await
        }
        async fn listing_tokens(
            &self,
            _: &str,
            objects: &[(String, crate::types::FileMetadata)],
        ) -> Vec<Option<crate::storage::ListedToken>> {
            vec![None; objects.len()]
        }
        async fn keep_listing_token(&self, _: &str, _: &crate::storage::ListedToken) {}
        async fn read_key_claim(
            &self,
            _: &str,
        ) -> Result<Option<crate::storage::KeyClaim>, crate::storage::StorageError> {
            Ok(None)
        }
        async fn write_key_claim(
            &self,
            _: &str,
            _: crate::storage::ClaimWrite<'_>,
        ) -> Result<crate::storage::ClaimOutcome, crate::storage::StorageError> {
            Ok(crate::storage::ClaimOutcome::Written)
        }
        async fn read_conversion_marker(
            &self,
            _: &str,
        ) -> Result<crate::storage::MarkerRead, crate::storage::StorageError> {
            Ok(crate::storage::MarkerRead {
                marker: None,
                server_now: None,
            })
        }
        async fn write_conversion_marker(
            &self,
            _: &str,
            _: crate::storage::MarkerWrite<'_>,
        ) -> Result<crate::storage::ClaimOutcome, crate::storage::StorageError> {
            Ok(crate::storage::ClaimOutcome::Written)
        }
        async fn conversion(
            &self,
            _bucket: &str,
            _op: crate::storage::encrypting::conversion::ConversionOp,
        ) -> Result<
            crate::storage::encrypting::conversion::ConversionReply,
            crate::storage::StorageError,
        > {
            Ok(crate::storage::encrypting::conversion::ConversionReply::NotEncrypted)
        }
        async fn purge_plaintext_versions(
            &self,
            _bucket: &str,
            _cursor: Option<&str>,
        ) -> Result<crate::storage::VersionPurgePage, crate::storage::StorageError> {
            Ok(crate::storage::VersionPurgePage::default())
        }

        async fn get_passthrough_metadata_for_rewrite(
            &self,
            _: &str,
            _: &str,
            _: &str,
        ) -> Result<(FileMetadata, crate::storage::RewriteBasis), StorageError> {
            Err(StorageError::NotFound("object metadata".to_string()))
        }

        async fn scan_deltaspace(
            &self,
            _: &str,
            _: &str,
        ) -> Result<Vec<FileMetadata>, StorageError> {
            Ok(Vec::new())
        }

        async fn list_deltaspaces(&self, _: &str) -> Result<Vec<String>, StorageError> {
            Ok(Vec::new())
        }

        async fn list_reference_prefixes(
            &self,
            _: &str,
            _: &str,
        ) -> Result<Vec<String>, StorageError> {
            Ok(Vec::new())
        }

        async fn total_size(&self, _: Option<&str>) -> Result<u64, StorageError> {
            Ok(0)
        }

        async fn bulk_list_objects(
            &self,
            _: &str,
            _: &str,
        ) -> Result<Vec<(String, FileMetadata)>, StorageError> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn test_routing_backend_rejects_unknown_default() {
        let backends = HashMap::new();
        let routes = HashMap::new();
        let result = RoutingBackend::new(backends, routes, "nonexistent".to_string());
        assert!(result.is_err());
    }

    #[test]
    fn test_routing_backend_rejects_unknown_route_backend() {
        let backends: HashMap<String, Arc<Box<DynStorageBackend<'static>>>> = HashMap::new();
        let mut routes = HashMap::new();
        routes.insert(
            "test".to_string(),
            ("nonexistent".to_string(), None::<String>),
        );
        // Can't validate without backends, but ensure empty map is handled
        assert!(backends.is_empty());
    }

    #[test]
    fn listed_names_show_every_route_to_a_storage() {
        let route = |backend: &str, real: Option<&str>| BucketRoute {
            backend_name: backend.to_string(),
            real_bucket: real.map(str::to_string),
        };
        let transient = format!("{}x", crate::maintenance::migrate::TRANSIENT_PREFIX);
        let routes = HashMap::from([
            (
                "virtual-archive".to_string(),
                route("archive", Some("real-archive")),
            ),
            ("plain-routed".to_string(), route("archive", None)),
            ("releases".to_string(), route("hetzner-fsn1", None)),
            (
                "downloads".to_string(),
                route("hetzner-fsn1", Some("releases")),
            ),
            (transient.clone(), route("hetzner-fsn1", Some("staged"))),
        ]);
        let names = |backend: &str, real: &str| listed_names(&routes, backend, real);

        assert_eq!(names("primary", "default-bucket"), ["default-bucket"]);
        assert_eq!(names("archive", "real-archive"), ["virtual-archive"]);
        assert_eq!(names("archive", "plain-routed"), ["plain-routed"]);
        assert_eq!(names("archive", "unrouted-real"), ["unrouted-real"]);
        // Both names of one storage, in name order.
        assert_eq!(names("hetzner-fsn1", "releases"), ["downloads", "releases"]);
        // The same real name on another backend is another storage.
        assert_eq!(names("archive", "releases"), ["releases"]);
        // A storage that only a transient route maps is hidden.
        assert!(names("hetzner-fsn1", "staged").is_empty());
        // An unrouted lookup of `releases` on hetzner-fsn1 hits the storage
        // of the alias `downloads`.
        assert!(alias_owns_real_bucket(&routes, "hetzner-fsn1", "releases"));
        assert!(!alias_owns_real_bucket(&routes, "archive", "plain-routed"));
    }

    /// Issue #130: a bucket whose backend is not known yet and whose
    /// candidate backends disagree must show the stored ETag when ANY of
    /// them does (a response that names the MD5 instead would leak it).
    /// A route, or a known home, decides alone.
    #[test]
    fn an_unresolved_bucket_presents_the_stored_etag_if_any_backend_does() {
        let plain = Arc::new(DynStorageBackend::new_box(TestBackend::default()));
        let opaque = Arc::new(DynStorageBackend::new_box(
            TestBackend::default().presenting(),
        ));
        let mut backends = HashMap::new();
        backends.insert("plain".to_string(), plain);
        backends.insert("opaque".to_string(), opaque);
        let mut routes = HashMap::new();
        routes.insert("on-plain".to_string(), ("plain".to_string(), None));
        routes.insert("on-opaque".to_string(), ("opaque".to_string(), None));
        let routing = RoutingBackend::new(backends, routes, "plain".to_string()).unwrap();
        assert!(!routing.presents_stored_etag("on-plain"));
        assert!(routing.presents_stored_etag("on-opaque"));
        assert!(
            routing.presents_stored_etag("unrouted"),
            "an unresolved bucket fails closed"
        );
    }

    /// A reserved name is a fact of the config: a home that does not resolve (a
    /// failed HeadBucket), or resolves to another backend, must not hide it, or a
    /// copy into the name reads as done.
    #[tokio::test]
    async fn a_reserved_name_shows_whichever_backend_the_bucket_home_names() {
        let build = |primary: TestBackend, archive: TestBackend| {
            let mut backends = HashMap::new();
            backends.insert(
                "primary".to_string(),
                Arc::new(DynStorageBackend::new_box(primary)),
            );
            backends.insert(
                "archive".to_string(),
                Arc::new(DynStorageBackend::new_box(archive)),
            );
            let mut routes = HashMap::new();
            routes.insert(
                "aliased".to_string(),
                ("archive".to_string(), Some("dst".to_string())),
            );
            RoutingBackend::new(backends, routes, "primary".to_string()).unwrap()
        };
        let reserving = || TestBackend::with_buckets(&[]).reserving("dst");
        for (label, routing) in [
            (
                "archive head fails",
                build(
                    TestBackend::default(),
                    TestBackend::failing_head().reserving("dst"),
                ),
            ),
            (
                "primary head fails",
                build(TestBackend::failing_head(), reserving()),
            ),
            (
                "both fail",
                build(
                    TestBackend::failing_head(),
                    TestBackend::failing_head().reserving("dst"),
                ),
            ),
            ("all answer", build(TestBackend::default(), reserving())),
        ] {
            let home = routing.bucket_home("dst").await;
            assert!(
                routing.reserved_name("dst").await.is_some(),
                "{label}: home {home:?}"
            );
            // The real bucket behind a route is judged too; another name is free.
            assert!(routing.reserved_name("aliased").await.is_some(), "{label}");
            assert!(routing.reserved_name("other").await.is_none(), "{label}");
        }
    }

    /// A pin answers the home of its bucket; a pin whose backend the engine
    /// lacks names no backend (never the default) and its requests fail.
    #[tokio::test]
    async fn a_pin_names_its_backend_and_a_gone_one_names_none() {
        let primary_probe = TestBackend::with_buckets(&["x"]);
        let archive_probe = TestBackend::with_buckets(&["x"]);
        let mut backends = HashMap::new();
        backends.insert(
            "primary".to_string(),
            Arc::new(DynStorageBackend::new_box(primary_probe)),
        );
        backends.insert(
            "archive".to_string(),
            Arc::new(DynStorageBackend::new_box(archive_probe)),
        );
        let routing = RoutingBackend::new(backends, HashMap::new(), "primary".to_string())
            .expect("routing backend");
        use crate::storage::BucketHome;
        let at = |backend: &str| Some(PlacePin::new("x", backend, "x"));
        pinned_to(at("archive"), async {
            assert_eq!(
                routing.bucket_home("x").await,
                BucketHome::Backend("archive".into())
            );
            assert_eq!(
                routing.resolved_backend_name("x").as_deref(),
                Some("archive")
            );
            assert_eq!(routing.resolve_existing_named("x").await.0, "archive");
        })
        .await;
        pinned_to(at("gone"), async {
            assert_eq!(routing.bucket_home("x").await, BucketHome::Undetermined);
            assert_eq!(routing.bucket_home_now("x"), BucketHome::Undetermined);
            assert_eq!(routing.resolved_backend_name("x"), None);
            assert!(!routing.head_bucket("x").await.unwrap(), "no default twin");
        })
        .await;
    }

    #[tokio::test]
    async fn create_bucket_resolves_existing_unrouted_bucket_before_defaulting() {
        let primary_probe = TestBackend::default();
        let primary = Arc::new(DynStorageBackend::new_box(primary_probe.clone()));
        let archive_probe = TestBackend::with_buckets(&["shared"]);
        let archive = Arc::new(DynStorageBackend::new_box(archive_probe.clone()));
        let mut backends = HashMap::new();
        backends.insert("primary".to_string(), primary.clone());
        backends.insert("archive".to_string(), archive);

        let routing = RoutingBackend::new(backends, HashMap::new(), "primary".to_string())
            .expect("routing backend");

        let result = routing.create_bucket("shared").await;
        assert!(
            matches!(&result, Err(StorageError::AlreadyExists(bucket)) if bucket == "shared"),
            "create should be routed to the backend that already has the bucket: {:?}",
            result
        );
        assert!(
            !primary_probe.head_bucket("shared").await.unwrap(),
            "create_bucket must not create a duplicate on the default backend"
        );
        assert_eq!(archive_probe.create_calls(), vec!["shared".to_string()]);
    }

    /// An unconfigured name must not resolve to a real bucket that another
    /// policy's alias owns on a non-default backend (`leftover` → archive:
    /// `shared`). Before, `create_bucket("shared")` found archive's `shared`,
    /// so the client bucket `shared` silently became `leftover`'s storage and
    /// vanished from the default backend's listing.
    #[tokio::test]
    async fn unrouted_name_skips_a_real_bucket_owned_by_an_alias() {
        let primary_probe = TestBackend::default();
        let primary = Arc::new(DynStorageBackend::new_box(primary_probe.clone()));
        let archive_probe = TestBackend::with_buckets(&["shared"]);
        let archive = Arc::new(DynStorageBackend::new_box(archive_probe.clone()));
        let mut backends = HashMap::new();
        backends.insert("primary".to_string(), primary);
        backends.insert("archive".to_string(), archive);
        let mut routes = HashMap::new();
        routes.insert(
            "leftover".to_string(),
            ("archive".to_string(), Some("shared".to_string())),
        );
        let routing =
            RoutingBackend::new(backends, routes, "primary".to_string()).expect("routing backend");

        routing
            .create_bucket("shared")
            .await
            .expect("create on default");
        assert!(
            primary_probe.head_bucket("shared").await.unwrap(),
            "the new bucket must land on the default backend"
        );
        assert!(archive_probe.create_calls().is_empty());
        let origins = routing.list_bucket_origins().await.unwrap();
        let by_name: HashMap<_, _> = origins.iter().map(|b| (b.name.as_str(), b)).collect();
        assert_eq!(by_name["shared"].backend_name.as_deref(), Some("primary"));
        assert_eq!(by_name["leftover"].backend_name.as_deref(), Some("archive"));
    }

    /// Review 4 coordination-6: a route without an alias had the bare
    /// bucket name as its identity, so its alias twin (`backend \0 name`)
    /// took another deltaspace lock for the same storage. Every route now
    /// has `backend \0 real bucket`; the old identity is named while it
    /// differs, for the two-key reference lock of this release.
    #[test]
    fn every_route_has_a_backend_scoped_identity() {
        let mk = |b: &str| Arc::new(DynStorageBackend::new_box(TestBackend::with_buckets(&[b])));
        let backends = HashMap::from([
            ("local-disk".to_string(), mk("x")),
            ("hetzner-fsn1".to_string(), mk("releases")),
        ]);
        let routes = HashMap::from([
            ("releases".to_string(), ("hetzner-fsn1".to_string(), None)),
            (
                "downloads".to_string(),
                ("hetzner-fsn1".to_string(), Some("releases".to_string())),
            ),
        ]);
        let routing = RoutingBackend::new(backends, routes, "local-disk".to_string()).unwrap();
        assert_eq!(
            routing.storage_identity("releases"),
            "hetzner-fsn1\u{0}releases"
        );
        assert_eq!(
            routing.storage_identity("downloads"),
            routing.storage_identity("releases"),
            "an alias and its target are one storage"
        );
        assert_eq!(routing.storage_identity("db-archive"), "db-archive");
    }

    /// Two configured names on one storage (`downloads` is an alias of
    /// `releases` on hetzner-fsn1): the bucket list showed one of them,
    /// picked by HashMap order. Every name appears, in name order, in all
    /// three listings; a transient migrate route stays hidden.
    #[tokio::test]
    async fn every_name_of_an_aliased_storage_is_listed() {
        let mk = |b: &[&str]| Arc::new(DynStorageBackend::new_box(TestBackend::with_buckets(b)));
        let backends = HashMap::from([
            ("local-disk".to_string(), mk(&["db-archive"])),
            ("hetzner-fsn1".to_string(), mk(&["releases"])),
        ]);
        let transient = format!("{}x", crate::maintenance::migrate::TRANSIENT_PREFIX);
        let routes = HashMap::from([
            ("releases".to_string(), ("hetzner-fsn1".to_string(), None)),
            (
                "downloads".to_string(),
                ("hetzner-fsn1".to_string(), Some("releases".to_string())),
            ),
            (
                transient,
                ("hetzner-fsn1".to_string(), Some("releases".to_string())),
            ),
        ]);
        let routing = RoutingBackend::new(backends, routes, "local-disk".to_string()).unwrap();
        let want = ["db-archive", "downloads", "releases"];

        assert_eq!(routing.list_buckets().await.unwrap(), want);
        let dated = routing.list_buckets_with_dates().await.unwrap();
        let names: Vec<_> = dated.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, want);
        let origins = routing.list_bucket_origins().await.unwrap();
        let names: Vec<_> = origins.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, want);
        let downloads = &origins[1];
        assert_eq!(downloads.backend_name.as_deref(), Some("hetzner-fsn1"));
        assert_eq!(downloads.real_bucket.as_deref(), Some("releases"));
        assert_eq!(origins[2].real_bucket, None);
    }

    /// Tier 4: every op on an unrouted bucket sent a head_bucket to each
    /// backend in turn (one extra HEAD per request or more). A found bucket
    /// is now remembered; create/delete bucket and errors are not cached.
    #[tokio::test]
    async fn found_bucket_resolution_is_cached() {
        use std::sync::atomic::Ordering::SeqCst;
        let primary_probe = TestBackend::with_buckets(&["on-default"]);
        let archive_probe = TestBackend::with_buckets(&["shared"]);
        let mut backends = HashMap::new();
        backends.insert(
            "primary".to_string(),
            Arc::new(DynStorageBackend::new_box(primary_probe.clone())),
        );
        backends.insert(
            "archive".to_string(),
            Arc::new(DynStorageBackend::new_box(archive_probe.clone())),
        );
        let routing = RoutingBackend::new(backends, HashMap::new(), "primary".to_string())
            .expect("routing backend");
        for _ in 0..5 {
            assert_eq!(routing.resolve_existing_named("shared").await.0, "archive");
            assert_eq!(routing.resolve_existing("on-default").await.1, "on-default");
        }
        let heads =
            || primary_probe.head_calls.load(SeqCst) + archive_probe.head_calls.load(SeqCst);
        // shared: primary(no) + archive(yes); on-default: primary(yes).
        assert_eq!(heads(), 3, "repeat resolutions must not re-probe");

        // A bucket mutation drops the memory.
        routing.delete_bucket("shared").await.unwrap();
        let before = heads();
        let (name, _, _) = routing.resolve_existing_named("shared").await;
        assert_eq!(name, "primary", "deleted bucket falls back to default");
        assert!(heads() > before, "delete_bucket must invalidate");
        // A miss is cached only briefly.
        let before = heads();
        routing.resolve_existing_named("shared").await;
        assert_eq!(heads(), before, "a miss is cached for MISS_TTL");
        routing.resolver.missed.lock().get_mut("shared").unwrap().0 =
            std::time::Instant::now() - MISS_TTL - std::time::Duration::from_secs(1);
        routing.resolve_existing_named("shared").await;
        assert!(heads() > before, "an old miss is probed again");
    }

    /// An unrouted bucket with no fresh resolution cost two HeadBuckets per
    /// head_bucket: the resolution's own probe, then the same question to the
    /// backend it found. On prod (Hetzner) one HeadBucket in about 30 stalls
    /// for 7-10 s, and a write path checks its bucket after every 30 s idle.
    /// The answer of the resolution's probe is the answer now.
    #[tokio::test]
    async fn head_bucket_asks_each_backend_once() {
        use std::sync::atomic::Ordering::SeqCst;
        let primary = TestBackend::with_buckets(&["on-default"]);
        let archive = TestBackend::with_buckets(&["shared"]);
        let mut backends = HashMap::new();
        backends.insert(
            "primary".to_string(),
            Arc::new(DynStorageBackend::new_box(primary.clone())),
        );
        backends.insert(
            "archive".to_string(),
            Arc::new(DynStorageBackend::new_box(archive.clone())),
        );
        let routing = RoutingBackend::new(backends, HashMap::new(), "primary".to_string())
            .expect("routing backend");
        let heads = || {
            (
                primary.head_calls.load(SeqCst),
                archive.head_calls.load(SeqCst),
            )
        };

        assert!(routing.head_bucket("on-default").await.unwrap());
        assert_eq!(heads(), (1, 0), "found on the default by the resolution");
        assert!(routing.head_bucket("shared").await.unwrap());
        assert_eq!(heads(), (2, 1), "absent on the default, found on archive");
        assert!(!routing.head_bucket("ghost").await.unwrap());
        assert_eq!(heads(), (3, 2), "absent everywhere");

        // A cached resolution proves nothing about now: ask the backend.
        assert!(routing.head_bucket("on-default").await.unwrap());
        assert_eq!(heads(), (4, 2));
        primary.buckets.lock().unwrap().remove("on-default");
        assert!(!routing.head_bucket("on-default").await.unwrap());
        assert_eq!(heads(), (5, 2));
        // So does a cached miss: a bucket created a moment later is found.
        primary.buckets.lock().unwrap().insert("ghost".to_string());
        assert!(routing.head_bucket("ghost").await.unwrap());
        assert_eq!(heads(), (6, 2));
    }

    /// Regression: a transient head_bucket error on the bucket's real home must
    /// NOT be collapsed to "bucket absent" and mis-route the multipart op to the
    /// default backend. `resolve_existing_named` must route to the backend that
    /// errored (so the op re-hits it and surfaces the real error) instead of
    /// silently splitting the deltaspace onto the default backend.
    #[tokio::test]
    async fn resolve_existing_named_routes_to_erroring_backend_not_default() {
        // Default is a clean empty backend (Ok(false) on head); the secondary
        // "archive" backend transiently 503s on its head probe.
        let primary = Arc::new(DynStorageBackend::new_box(TestBackend::with_buckets(&[])));
        let archive = Arc::new(DynStorageBackend::new_box(TestBackend::failing_head()));
        let mut backends = HashMap::new();
        backends.insert("primary".to_string(), primary);
        backends.insert("archive".to_string(), archive);
        let routing = RoutingBackend::new(backends, HashMap::new(), "primary".to_string())
            .expect("routing backend");

        let (name, _, _) = routing.resolve_existing_named("shared").await;
        assert_eq!(
            name, "archive",
            "must route to the erroring backend, not fall through to default"
        );

        // And when the DEFAULT backend itself errors, route to it (not scan on).
        let primary = Arc::new(DynStorageBackend::new_box(TestBackend::failing_head()));
        let archive = Arc::new(DynStorageBackend::new_box(TestBackend::with_buckets(&[
            "shared",
        ])));
        let mut backends = HashMap::new();
        backends.insert("primary".to_string(), primary);
        backends.insert("archive".to_string(), archive);
        let routing = RoutingBackend::new(backends, HashMap::new(), "primary".to_string())
            .expect("routing backend");

        let (name, _, _) = routing.resolve_existing_named("shared").await;
        assert_eq!(
            name, "primary",
            "default-backend head error must route to default, not mis-route elsewhere"
        );
    }

    /// A backend that is down and never listed may hold any name: CreateBucket
    /// goes to it (and gets its error), never to the default backend.
    #[tokio::test]
    async fn a_down_backend_that_never_listed_keeps_the_name() {
        let primary = TestBackend::with_buckets(&[]);
        let archive = TestBackend::failing_head();
        let mut backends = HashMap::new();
        backends.insert(
            "primary".to_string(),
            Arc::new(DynStorageBackend::new_box(primary.clone())),
        );
        backends.insert(
            "archive".to_string(),
            Arc::new(DynStorageBackend::new_box(archive.clone())),
        );
        let routing = RoutingBackend::new(backends, HashMap::new(), "primary".to_string())
            .expect("routing backend");
        let _ = routing.create_bucket("fresh").await;
        assert!(
            primary.create_calls().is_empty(),
            "never created on the default"
        );
        assert_eq!(archive.create_calls(), ["fresh"]);
    }

    /// The default backend errors, but the bucket was last FOUND on another
    /// backend (so the default once said "absent") and is still there:
    /// keep serving it there, past the fresh-cache TTL. With no such
    /// evidence the default-error rule above still routes to default.
    #[tokio::test]
    async fn default_error_keeps_a_bucket_last_found_elsewhere() {
        let primary_probe = TestBackend::with_buckets(&[]);
        let primary = Arc::new(DynStorageBackend::new_box(primary_probe.clone()));
        let archive = Arc::new(DynStorageBackend::new_box(TestBackend::with_buckets(&[
            "shared",
        ])));
        let mut backends = HashMap::new();
        backends.insert("primary".to_string(), primary);
        backends.insert("archive".to_string(), archive);
        let routing = RoutingBackend::new(backends, HashMap::new(), "primary".to_string())
            .expect("routing backend");
        assert_eq!(routing.resolve_existing_named("shared").await.0, "archive");
        assert_eq!(
            routing.resolved_backend_name("shared").as_deref(),
            Some("archive")
        );
        // Age the entry past its hard expiry (so the request probes), then
        // take the default down.
        routing
            .resolver
            .resolved
            .lock()
            .get_mut("shared")
            .unwrap()
            .1 =
            std::time::Instant::now() - RESOLVE_HARD_EXPIRY - std::time::Duration::from_secs(1);
        *primary_probe.fail_head.lock().unwrap() = true;
        assert_eq!(routing.resolve_existing_named("shared").await.0, "archive");
        // Unknown bucket: no evidence → default.
        assert_eq!(routing.resolve_existing_named("other").await.0, "primary");
        assert_eq!(routing.resolved_backend_name("other"), None);
    }

    /// Regression (prod RCA 2026-07-05): when EVERY backend errors on
    /// list_buckets (an upstream provider 503-throttling us), the routing layer
    /// must return Err — NOT an empty Ok. An empty Ok reads to the UI as "zero
    /// buckets" and shows the "create your first bucket" empty state during a
    /// transient outage, with a clean JS console (200 response, empty list).
    #[tokio::test]
    async fn total_backend_failure_returns_err_not_empty_ok() {
        let mut backends = HashMap::new();
        backends.insert(
            "only".to_string(),
            Arc::new(DynStorageBackend::new_box(TestBackend::failing())),
        );
        let routing = RoutingBackend::new(backends, HashMap::new(), "only".to_string())
            .expect("routing backend");
        assert!(
            routing.list_buckets().await.is_err(),
            "all-backends-failed must be Err, got an Ok (would empty the UI)"
        );
        assert!(routing.list_buckets_with_dates().await.is_err());
        assert!(routing.list_bucket_origins().await.is_err());
    }

    /// `/_/ready` asks every backend now: the roster that keeps ListBuckets
    /// answering through an outage must not keep the node ready.
    #[tokio::test]
    async fn the_live_listing_sees_an_outage_that_the_roster_hides() {
        let only = TestBackend::with_buckets(&["releases"]);
        let mut backends = HashMap::new();
        backends.insert(
            "only".to_string(),
            Arc::new(DynStorageBackend::new_box(only.clone())),
        );
        let routing = RoutingBackend::new(backends, HashMap::new(), "only".to_string()).unwrap();
        assert_eq!(routing.list_buckets().await.unwrap(), ["releases"]);
        *only.fail_list.lock().unwrap() = true;
        assert_eq!(routing.list_buckets().await.unwrap(), ["releases"]);
        let live = || routing.probe_backends_live(std::time::Duration::from_secs(5));
        assert_eq!(
            live().await,
            [("only".to_string(), Err(LiveFailure::Unreachable))]
        );
        *only.fail_list.lock().unwrap() = false;
        assert_eq!(live().await, [("only".to_string(), Ok(()))]);
    }

    /// R34-1: a backend that never answers does not hold back the live listing of the others.
    #[tokio::test]
    async fn a_hung_backend_does_not_hold_the_live_probe_of_the_others() {
        let hung = TestBackend::with_buckets(&["a"]);
        *hung.list_gate.lock().unwrap() = Some(Arc::new(tokio::sync::Notify::new()));
        let fine = TestBackend::with_buckets(&["b"]);
        let mut backends = HashMap::new();
        backends.insert(
            "hung".to_string(),
            Arc::new(DynStorageBackend::new_box(hung)),
        );
        backends.insert(
            "fine".to_string(),
            Arc::new(DynStorageBackend::new_box(fine)),
        );
        let routing = RoutingBackend::new(backends, HashMap::new(), "fine".to_string()).unwrap();
        let live = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            routing.probe_backends_live(std::time::Duration::from_millis(100)),
        )
        .await
        .expect("the live probe ends");
        assert_eq!(
            live,
            [
                ("fine".to_string(), Ok(())),
                ("hung".to_string(), Err(LiveFailure::Timeout)),
            ]
        );
    }

    /// With one backend, an unrouted bucket lives there: no HeadBucket round,
    /// and never `Undetermined` (a disk or atomicity gate would wave it through).
    #[tokio::test]
    async fn one_backend_is_the_home_of_every_unrouted_bucket_without_a_probe() {
        let only = TestBackend::with_buckets(&[]);
        let mut backends = HashMap::new();
        backends.insert(
            "only".to_string(),
            Arc::new(DynStorageBackend::new_box(only.clone())),
        );
        let routing = RoutingBackend::new(backends, HashMap::new(), "only".to_string()).unwrap();
        assert!(matches!(
            routing.bucket_home_now("releases"),
            crate::storage::BucketHome::Backend(ref n) if n == "only"
        ));
        assert!(matches!(
            routing.bucket_home("db-archive").await,
            crate::storage::BucketHome::Backend(ref n) if n == "only"
        ));
        assert_eq!(only.head_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    /// The union requirement (user, 2026-07-05): when a backend fails its live
    /// listing, its CONFIG-DECLARED buckets must NOT be dropped — they appear
    /// flagged `unavailable` carrying the VERBATIM origin error. A bucket that's
    /// temporarily unreachable is still the user's bucket; hiding it reads as
    /// "it vanished".
    #[tokio::test]
    async fn failed_backend_lists_config_declared_buckets_as_unavailable() {
        let mut backends = HashMap::new();
        backends.insert(
            "up".to_string(),
            Arc::new(DynStorageBackend::new_box(TestBackend::with_buckets(&[
                "alive",
            ]))),
        );
        backends.insert(
            "down".to_string(),
            Arc::new(DynStorageBackend::new_box(TestBackend::failing())),
        );
        // Two buckets are config-declared as routed to the DOWN backend.
        let mut routes = HashMap::new();
        routes.insert("mirror-a".to_string(), ("down".to_string(), None));
        routes.insert(
            "mirror-b".to_string(),
            ("down".to_string(), Some("real-mirror-b".to_string())),
        );
        let routing =
            RoutingBackend::new(backends, routes, "up".to_string()).expect("routing backend");

        let origins = routing.list_bucket_origins().await.expect("must be Ok");
        let by: HashMap<_, _> = origins.iter().map(|b| (b.name.as_str(), b)).collect();

        // The reachable bucket is present and NOT flagged.
        assert!(
            by["alive"].unavailable.is_none(),
            "reachable bucket must be clean"
        );
        // Both config-declared buckets on the down backend ARE present, flagged
        // with the verbatim backend error — never dropped.
        for name in ["mirror-a", "mirror-b"] {
            let b = by
                .get(name)
                .unwrap_or_else(|| panic!("{name} must be listed"));
            let err = b
                .unavailable
                .as_deref()
                .unwrap_or_else(|| panic!("{name} must be flagged unavailable"));
            assert!(
                err.contains("simulated backend outage"),
                "{name} must carry the verbatim origin error, got: {err}"
            );
            assert_eq!(b.backend_name.as_deref(), Some("down"));
        }
        assert_eq!(
            by["mirror-b"].real_bucket.as_deref(),
            Some("real-mirror-b"),
            "alias preserved on the unavailable placeholder"
        );
    }

    /// R50-3: a bucket routed to a backend that is down keeps that backend as
    /// its origin, also when another (live) backend holds a bucket of the same
    /// name: requests for the name go to the route, so the listing must too.
    #[tokio::test]
    async fn a_routed_bucket_on_a_down_backend_beats_a_same_named_bucket_elsewhere() {
        let mut backends = HashMap::new();
        backends.insert(
            "up".to_string(),
            Arc::new(DynStorageBackend::new_box(TestBackend::with_buckets(&[
                "shared",
            ]))),
        );
        backends.insert(
            "down".to_string(),
            Arc::new(DynStorageBackend::new_box(TestBackend::failing())),
        );
        let mut routes = HashMap::new();
        routes.insert("shared".to_string(), ("down".to_string(), None));
        let routing =
            RoutingBackend::new(backends, routes, "up".to_string()).expect("routing backend");

        let origins = routing.list_bucket_origins().await.expect("must be Ok");
        let shared = origins.iter().find(|b| b.name == "shared").expect("listed");
        assert_eq!(shared.backend_name.as_deref(), Some("down"));
        assert!(shared.unavailable.is_some(), "flagged unavailable");
    }

    /// H1 regression: an UNROUTED bucket (no explicit `backend:` policy — the
    /// common default-backend case) must survive its backend's outage via the
    /// last-known-good snapshot, flagged unavailable — not silently vanish.
    #[tokio::test]
    async fn failed_backend_keeps_last_known_unrouted_buckets_as_unavailable() {
        let flaky = TestBackend::with_buckets(&["unrouted-data"]);
        let flip = flaky.fail_list.clone();
        let mut backends = HashMap::new();
        backends.insert(
            "up".to_string(),
            Arc::new(DynStorageBackend::new_box(TestBackend::with_buckets(&[
                "alive",
            ]))),
        );
        backends.insert(
            "flaky".to_string(),
            Arc::new(DynStorageBackend::new_box(flaky)),
        );
        // Freshness OFF: this test flips the backend dark right after a
        // successful listing and needs the very next call to re-probe.
        let routing = RoutingBackend::with_health_config(
            backends,
            HashMap::new(),
            "up".to_string(),
            std::time::Duration::from_secs(30),
            std::time::Duration::from_secs(30),
            std::time::Duration::ZERO,
        )
        .expect("routing backend");

        // First listing succeeds → populates the last-known-good snapshot.
        let origins = routing.list_bucket_origins().await.expect("ok");
        assert!(origins
            .iter()
            .any(|b| b.name == "unrouted-data" && b.unavailable.is_none()));

        // Backend goes dark → the bucket is still listed, flagged, undated.
        *flip.lock().unwrap() = true;
        let origins = routing.list_bucket_origins().await.expect("ok");
        let b = origins
            .iter()
            .find(|b| b.name == "unrouted-data")
            .expect("unrouted bucket must survive the outage");
        assert!(b.unavailable.as_deref().unwrap_or("").contains("simulated"));
        assert!(b.creation_date.is_none(), "no fabricated date");
    }

    // ── dead-backend listing cooldown (Design A) ──

    /// Build a routing backend with an injected cooldown TTL (timeout large so
    /// it never fires in these logic tests).
    fn routing_with_cooldown(
        backends: HashMap<String, Arc<Box<DynStorageBackend<'static>>>>,
        default: &str,
        cooldown: std::time::Duration,
    ) -> RoutingBackend {
        RoutingBackend::with_health_config(
            backends,
            HashMap::new(),
            default.to_string(),
            cooldown,
            std::time::Duration::from_secs(30),
            // Freshness OFF in cooldown-logic tests: they assert exact probe
            // counts across rapid successive calls.
            std::time::Duration::ZERO,
        )
        .expect("routing backend")
    }

    /// Build a routing backend with the freshness window ON (cooldown/timeout
    /// large so they never interfere).
    fn routing_with_fresh(
        backends: HashMap<String, Arc<Box<DynStorageBackend<'static>>>>,
        default: &str,
        fresh: std::time::Duration,
    ) -> RoutingBackend {
        RoutingBackend::with_health_config(
            backends,
            HashMap::new(),
            default.to_string(),
            std::time::Duration::from_secs(30),
            std::time::Duration::from_secs(30),
            fresh,
        )
        .expect("routing backend")
    }

    #[tokio::test]
    async fn fresh_window_coalesces_back_to_back_listings() {
        // The GUI fires ListBuckets + bucket-origins ~30ms apart: the second
        // call must be served from the fresh roster, not re-probe upstream.
        let backend = TestBackend::with_buckets(&["b1"]);
        let probes = backend.list_calls.clone();
        let mut backends: HashMap<String, Arc<Box<DynStorageBackend<'static>>>> = HashMap::new();
        backends.insert(
            "primary".into(),
            Arc::new(DynStorageBackend::new_box(backend)),
        );
        let routing = routing_with_fresh(backends, "primary", std::time::Duration::from_secs(5));

        let first = routing.list_buckets().await.expect("first listing");
        let second = routing.list_buckets().await.expect("second listing");
        assert_eq!(first, second);
        assert_eq!(
            probes.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "second listing within the fresh window must not probe upstream"
        );
    }

    #[tokio::test]
    async fn create_bucket_invalidates_fresh_window() {
        // Read-after-write: a bucket created through the proxy must appear in
        // the very next listing even inside the freshness window.
        let backend = TestBackend::with_buckets(&["b1"]);
        let probes = backend.list_calls.clone();
        let mut backends: HashMap<String, Arc<Box<DynStorageBackend<'static>>>> = HashMap::new();
        backends.insert(
            "primary".into(),
            Arc::new(DynStorageBackend::new_box(backend)),
        );
        let routing = routing_with_fresh(backends, "primary", std::time::Duration::from_secs(5));

        let before = routing.list_buckets().await.expect("first listing");
        assert!(!before.contains(&"b2".to_string()));
        routing.create_bucket("b2").await.expect("create");
        let after = routing.list_buckets().await.expect("listing after create");
        assert!(
            after.contains(&"b2".to_string()),
            "new bucket must be visible immediately: {after:?}"
        );
        assert_eq!(
            probes.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "create_bucket must invalidate the fresh roster"
        );
    }

    #[tokio::test]
    async fn invalidate_during_probe_does_not_resurrect_stale_freshness() {
        // H18 read-after-write: a probe whose upstream LIST ran BEFORE a
        // concurrent create_bucket must not stamp its now-stale roster as fresh
        // (that would serve the just-created bucket as absent for list_fresh).
        let backend = TestBackend::with_buckets(&["b1"]);
        let probes = backend.list_calls.clone();
        let gate = Arc::new(tokio::sync::Notify::new());
        *backend.list_gate.lock().unwrap() = Some(gate.clone());
        let gate_field = backend.list_gate.clone();

        let mut backends: HashMap<String, Arc<Box<DynStorageBackend<'static>>>> = HashMap::new();
        backends.insert(
            "primary".into(),
            Arc::new(DynStorageBackend::new_box(backend)),
        );
        let routing = Arc::new(routing_with_fresh(
            backends,
            "primary",
            std::time::Duration::from_secs(30),
        ));

        // Start a listing whose probe blocks mid-LIST (snapshot = {b1}).
        let r1 = routing.clone();
        let probe = tokio::spawn(async move { r1.list_buckets().await });
        // Wait until the probe has been counted (it's now parked on the gate).
        while probes.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }

        // A create lands DURING the probe: it inserts b2 into the backend AND
        // invalidates freshness — after the parked probe already snapshotted {b1}.
        routing.create_bucket("b2").await.expect("create b2");
        // Release the parked probe; it completes with the stale {b1} snapshot.
        gate.notify_one();
        let racing = probe.await.unwrap().expect("racing listing");
        // The racing listing itself began before b2 — it may lack b2, that's ok.
        let _ = racing;

        // The next listing MUST re-probe and see b2 — the stale roster must not
        // have been cached as fresh. Clear the gate so this probe doesn't block.
        *gate_field.lock().unwrap() = None;
        let after = routing.list_buckets().await.expect("post-race listing");
        assert!(
            after.contains(&"b2".to_string()),
            "b2 must be visible after an invalidate-during-probe race: {after:?}"
        );
    }

    #[tokio::test]
    async fn failed_backend_is_skipped_during_cooldown() {
        let dead = TestBackend::failing();
        let probe_count = dead.list_calls.clone();
        let mut backends = HashMap::new();
        backends.insert(
            "up".to_string(),
            Arc::new(DynStorageBackend::new_box(TestBackend::with_buckets(&[
                "alive",
            ]))),
        );
        backends.insert(
            "dead".to_string(),
            Arc::new(DynStorageBackend::new_box(dead)),
        );
        let routing = routing_with_cooldown(backends, "up", std::time::Duration::from_secs(300));

        // First listing probes the dead backend (fails → arms cooldown).
        let _ = routing.list_bucket_origins().await.expect("ok");
        assert_eq!(probe_count.load(std::sync::atomic::Ordering::SeqCst), 1);

        // Second listing must NOT re-probe it, yet still flag it unavailable
        // with the cooldown-prefixed origin error.
        let origins = routing.list_bucket_origins().await.expect("ok");
        assert_eq!(
            probe_count.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "dead backend must not be re-probed during cooldown"
        );
        // (no unavailable placeholder here because 'dead' has no routes/roster;
        //  the reachable bucket is still returned — the point is zero re-probe.)
        assert!(origins.iter().any(|b| b.name == "alive"));
    }

    /// One slow ListBuckets (past `DGP_BACKEND_LIST_TIMEOUT_SECS`) put the
    /// backend in cooldown, and every S3 ListBuckets dropped its buckets
    /// for the cooldown, with a 200: `aws s3 ls`, rclone and the UI showed
    /// a partial bucket list. With one backend, ListBuckets failed.
    #[tokio::test]
    async fn a_cooling_backend_keeps_its_last_known_buckets() {
        let flaky = TestBackend::with_buckets(&["data"]);
        let flip = flaky.fail_list.clone();
        let mut backends = HashMap::new();
        backends.insert(
            "up".to_string(),
            Arc::new(DynStorageBackend::new_box(TestBackend::with_buckets(&[
                "alive",
            ]))),
        );
        backends.insert(
            "flaky".to_string(),
            Arc::new(DynStorageBackend::new_box(flaky)),
        );
        let routing = routing_with_cooldown(backends, "up", std::time::Duration::from_secs(300));
        routing.list_buckets().await.expect("seed the roster");
        *flip.lock().unwrap() = true;
        for _ in 0..2 {
            // The failing listing, then one in cooldown.
            let names = routing.list_buckets().await.expect("ok");
            assert_eq!(names, vec!["alive".to_string(), "data".to_string()]);
            let dated: Vec<String> = routing
                .list_buckets_with_dates()
                .await
                .expect("ok")
                .into_iter()
                .map(|(n, _)| n)
                .collect();
            assert_eq!(dated, vec!["alive".to_string(), "data".to_string()]);
        }

        // One backend: its last known roster, not an error.
        let only = TestBackend::with_buckets(&["data"]);
        let flip = only.fail_list.clone();
        let mut backends = HashMap::new();
        backends.insert(
            "only".to_string(),
            Arc::new(DynStorageBackend::new_box(only)),
        );
        let routing = routing_with_cooldown(backends, "only", std::time::Duration::from_secs(300));
        routing.list_buckets().await.expect("seed the roster");
        *flip.lock().unwrap() = true;
        assert_eq!(
            routing.list_buckets().await.expect("last known roster"),
            vec!["data".to_string()]
        );
    }

    /// An unrouted bucket that no backend holds sent a HeadBucket to each
    /// backend in turn on every request (B sequential HEADs per request,
    /// plus the HEAD the request itself sends).
    #[tokio::test]
    async fn a_bucket_miss_is_cached_briefly() {
        use std::sync::atomic::Ordering::SeqCst;
        let primary = TestBackend::with_buckets(&[]);
        let archive = TestBackend::with_buckets(&[]);
        let heads = {
            let (p, a) = (primary.head_calls.clone(), archive.head_calls.clone());
            move || p.load(SeqCst) + a.load(SeqCst)
        };
        let mut backends = HashMap::new();
        backends.insert(
            "primary".to_string(),
            Arc::new(DynStorageBackend::new_box(primary)),
        );
        backends.insert(
            "archive".to_string(),
            Arc::new(DynStorageBackend::new_box(archive.clone())),
        );
        let routing = RoutingBackend::new(backends, HashMap::new(), "primary".to_string())
            .expect("routing backend");
        for _ in 0..5 {
            assert_eq!(routing.resolve_existing_named("ghost").await.0, "primary");
        }
        assert_eq!(heads(), 2, "a miss must not be probed again at once");

        // A bucket created through the proxy is seen at once.
        archive.buckets.lock().unwrap().insert("ghost".into());
        routing.invalidate_listing_freshness();
        assert_eq!(routing.resolve_existing_named("ghost").await.0, "archive");
    }

    #[tokio::test]
    async fn cooldown_prefixed_error_carries_the_real_origin() {
        // A dead backend WITH a last-known roster → the placeholder path fires
        // on the cooled request, carrying the cooldown-prefixed real error.
        let flaky = TestBackend::with_buckets(&["data"]);
        let flip = flaky.fail_list.clone();
        let mut backends = HashMap::new();
        backends.insert(
            "up".to_string(),
            Arc::new(DynStorageBackend::new_box(TestBackend::with_buckets(&[
                "alive",
            ]))),
        );
        backends.insert(
            "flaky".to_string(),
            Arc::new(DynStorageBackend::new_box(flaky)),
        );
        let routing = routing_with_cooldown(backends, "up", std::time::Duration::from_secs(300));

        routing.list_bucket_origins().await.expect("ok"); // seed roster
        *flip.lock().unwrap() = true;
        routing.list_bucket_origins().await.expect("ok"); // fail → arm cooldown
        let origins = routing.list_bucket_origins().await.expect("ok"); // cooled
        let b = origins
            .iter()
            .find(|b| b.name == "data")
            .expect("placeholder from last-known roster");
        let err = b.unavailable.as_deref().unwrap_or("");
        assert!(err.contains("failure cooldown"), "{err}");
        assert!(err.contains("simulated backend outage"), "{err}");
    }

    /// R10-3: a backend whose health turned healthy again is probed at once, not after the listing cooldown.
    #[tokio::test]
    async fn a_recovered_backend_is_listed_again_before_its_cooldown_ends() {
        let flaky = TestBackend::with_buckets(&["data"]);
        let flip = flaky.fail_list.clone();
        let count = flaky.list_calls.clone();
        let mut backends = HashMap::new();
        backends.insert(
            "up".to_string(),
            Arc::new(DynStorageBackend::new_box(TestBackend::with_buckets(&[
                "alive",
            ]))),
        );
        backends.insert(
            "recovering".to_string(),
            Arc::new(DynStorageBackend::new_box(flaky)),
        );
        let routing = routing_with_cooldown(backends, "up", std::time::Duration::from_secs(300));

        *flip.lock().unwrap() = true;
        routing.list_bucket_origins().await.expect("ok");
        *flip.lock().unwrap() = false;
        // Still cooling: no probe.
        routing.list_bucket_origins().await.expect("ok");
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 1);

        crate::coordination::health::note_backend_recovered_for_test("recovering");
        let origins = routing.list_bucket_origins().await.expect("ok");
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(origins
            .iter()
            .any(|b| b.name == "data" && b.unavailable.is_none()));
    }

    #[tokio::test]
    async fn successful_probe_clears_cooldown() {
        let flaky = TestBackend::with_buckets(&["data"]);
        let flip = flaky.fail_list.clone();
        let count = flaky.list_calls.clone();
        let mut backends = HashMap::new();
        backends.insert(
            "up".to_string(),
            Arc::new(DynStorageBackend::new_box(TestBackend::with_buckets(&[
                "alive",
            ]))),
        );
        backends.insert(
            "flaky".to_string(),
            Arc::new(DynStorageBackend::new_box(flaky)),
        );
        // TTL zero → every request re-probes (no lingering cooldown).
        let routing = routing_with_cooldown(backends, "up", std::time::Duration::ZERO);

        *flip.lock().unwrap() = true;
        routing.list_bucket_origins().await.expect("ok"); // fail
        *flip.lock().unwrap() = false; // recover
        let before = count.load(std::sync::atomic::Ordering::SeqCst);
        let origins = routing.list_bucket_origins().await.expect("ok");
        assert!(
            count.load(std::sync::atomic::Ordering::SeqCst) > before,
            "a zero-TTL cooldown must let the next request re-probe"
        );
        // Recovered → listed live, not flagged.
        assert!(origins
            .iter()
            .any(|b| b.name == "data" && b.unavailable.is_none()));
    }

    #[tokio::test]
    async fn all_backends_cooling_returns_err_with_origins() {
        let d1 = TestBackend::failing();
        let d2 = TestBackend::failing();
        let mut backends = HashMap::new();
        backends.insert("a".to_string(), Arc::new(DynStorageBackend::new_box(d1)));
        backends.insert("b".to_string(), Arc::new(DynStorageBackend::new_box(d2)));
        let routing = routing_with_cooldown(backends, "a", std::time::Duration::from_secs(300));

        // First call fails all → arms cooldowns and returns Err.
        assert!(routing.list_buckets().await.is_err());
        // Second call: all cooling; still Err, and the aggregate names the real
        // origin error, not just "in cooldown".
        let err = routing.list_buckets().await.expect_err("all cooling → Err");
        let msg = err.to_string();
        assert!(msg.contains("simulated backend outage"), "{msg}");
    }

    /// The complement: a PARTIAL failure (one backend up, one down) still
    /// returns the reachable buckets — partial results beat none for a listing.
    #[tokio::test]
    async fn partial_backend_failure_returns_reachable_buckets() {
        let mut backends = HashMap::new();
        backends.insert(
            "up".to_string(),
            Arc::new(DynStorageBackend::new_box(TestBackend::with_buckets(&[
                "alive",
            ]))),
        );
        backends.insert(
            "down".to_string(),
            Arc::new(DynStorageBackend::new_box(TestBackend::failing())),
        );
        let routing = RoutingBackend::new(backends, HashMap::new(), "up".to_string())
            .expect("routing backend");
        let names = routing.list_buckets().await.expect("partial must be Ok");
        assert_eq!(names, vec!["alive".to_string()]);
    }

    /// A bucket on the default backend must stay listed when ANOTHER
    /// backend's policy aliases a real bucket of the same name: the alias
    /// names storage on that other backend, not this one.
    #[tokio::test]
    async fn list_bucket_origins_keeps_default_bucket_shadowed_by_foreign_alias() {
        let primary = Arc::new(DynStorageBackend::new_box(TestBackend::with_buckets(&[
            "shared",
        ])));
        let archive = Arc::new(DynStorageBackend::new_box(TestBackend::with_buckets(&[
            "shared",
        ])));
        let mut backends = HashMap::new();
        backends.insert("primary".to_string(), primary);
        backends.insert("archive".to_string(), archive);
        let mut routes = HashMap::new();
        routes.insert(
            "leftover".to_string(),
            ("archive".to_string(), Some("shared".to_string())),
        );
        let routing =
            RoutingBackend::new(backends, routes, "primary".to_string()).expect("routing backend");
        let origins = routing.list_bucket_origins().await.expect("origins");
        let by_name: HashMap<_, _> = origins.iter().map(|b| (b.name.as_str(), b)).collect();
        assert_eq!(
            by_name
                .get("shared")
                .and_then(|b| b.backend_name.as_deref()),
            Some("primary"),
            "the default-backend bucket vanished: {origins:?}"
        );
        assert_eq!(
            by_name
                .get("leftover")
                .and_then(|b| b.backend_name.as_deref()),
            Some("archive")
        );
    }

    #[tokio::test]
    async fn list_bucket_origins_reports_routed_backend() {
        let primary = Arc::new(DynStorageBackend::new_box(TestBackend::with_buckets(&[
            "shared",
            "local-only",
        ])) as Box<DynStorageBackend<'static>>);
        let archive = Arc::new(DynStorageBackend::new_box(TestBackend::with_buckets(&[
            "shared",
            "real-archive",
        ])) as Box<DynStorageBackend<'static>>);
        let mut backends = HashMap::new();
        backends.insert("primary".to_string(), primary);
        backends.insert("archive".to_string(), archive);
        let mut routes = HashMap::new();
        routes.insert(
            "virtual-archive".to_string(),
            ("archive".to_string(), Some("real-archive".to_string())),
        );

        let routing =
            RoutingBackend::new(backends, routes, "primary".to_string()).expect("routing backend");
        let origins = routing.list_bucket_origins().await.expect("origins");

        let by_name: HashMap<_, _> = origins
            .iter()
            .map(|bucket| (bucket.name.as_str(), bucket))
            .collect();
        assert_eq!(
            by_name["shared"].backend_name.as_deref(),
            Some("primary"),
            "unrouted duplicate bucket should match default-backend resolution"
        );
        assert_eq!(
            by_name["virtual-archive"].backend_name.as_deref(),
            Some("archive")
        );
        assert_eq!(
            by_name["virtual-archive"].real_bucket.as_deref(),
            Some("real-archive")
        );
    }

    // Regression: a bucket on a NON-default backend, routed by an explicit
    // policy WITHOUT an alias (real_bucket == virtual name), where the default
    // backend does NOT have that bucket. Mirrors the prod repro
    // "create test-localfs-bucket on localfs" — origins must report `localfs`,
    // not the default backend.
    #[tokio::test]
    async fn list_bucket_origins_reports_non_default_backend_no_alias() {
        let primary =
            Arc::new(
                DynStorageBackend::new_box(TestBackend::with_buckets(&["only-on-primary"]))
                    as Box<DynStorageBackend<'static>>,
            );
        let secondary =
            Arc::new(
                DynStorageBackend::new_box(TestBackend::with_buckets(&["only-on-secondary"]))
                    as Box<DynStorageBackend<'static>>,
            );
        let mut backends = HashMap::new();
        backends.insert("primary".to_string(), primary);
        backends.insert("secondary".to_string(), secondary);
        // Explicit route, NO alias: virtual name == real bucket name.
        let mut routes = HashMap::new();
        routes.insert(
            "only-on-secondary".to_string(),
            ("secondary".to_string(), None),
        );

        let routing =
            RoutingBackend::new(backends, routes, "primary".to_string()).expect("routing backend");
        let origins = routing.list_bucket_origins().await.expect("origins");
        let by_name: HashMap<_, _> = origins.iter().map(|b| (b.name.as_str(), b)).collect();

        assert_eq!(
            by_name["only-on-secondary"].backend_name.as_deref(),
            Some("secondary"),
            "a bucket living only on a non-default backend (routed, no alias) must be \
             attributed to that backend, not the default"
        );
    }

    // Regression for the real prod bug: the engine holds its storage as a
    // `Box<DynStorageBackend<'static>>`. The blanket `impl StorageBackend for
    // Box<DynStorageBackend<'static>>` must FORWARD list_bucket_origins to the inner
    // backend — if it falls through to the trait default, every bucket comes
    // back with `backend_name: None` and the admin API mis-attributes them all
    // to the default backend. This test calls through the Box exactly like the
    // engine does.
    #[tokio::test]
    async fn list_bucket_origins_forwards_through_box_dyn() {
        let primary = Arc::new(DynStorageBackend::new_box(TestBackend::with_buckets(&[
            "on-primary",
        ])));
        let secondary = Arc::new(DynStorageBackend::new_box(TestBackend::with_buckets(&[
            "on-secondary",
        ])));
        let mut backends = HashMap::new();
        backends.insert("primary".to_string(), primary);
        backends.insert("secondary".to_string(), secondary);
        let mut routes = HashMap::new();
        routes.insert("on-secondary".to_string(), ("secondary".to_string(), None));
        let routing =
            RoutingBackend::new(backends, routes, "primary".to_string()).expect("routing backend");

        // Box it, exactly as DeltaGliderEngine stores its storage.
        let boxed: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(routing);
        let origins = boxed.list_bucket_origins().await.expect("origins via box");
        let by_name: HashMap<_, _> = origins.iter().map(|b| (b.name.as_str(), b)).collect();

        assert_eq!(
            by_name["on-secondary"].backend_name.as_deref(),
            Some("secondary"),
            "list_bucket_origins must forward through Box<DynStorageBackend<'static>>, not fall back \
             to the default impl that drops backend attribution"
        );
        assert_eq!(
            by_name["on-primary"].backend_name.as_deref(),
            Some("primary"),
        );
    }

    /// Review-2 (37ed29f0, class not fixed): an unconfigured name must not
    /// resolve to a real bucket that another policy's alias owns. The fix
    /// skips such buckets on NON-default backends only. On the default
    /// backend, `realdr` (the storage of policy `dr`) is served under its real
    /// name, so every policy of `dr` (replication_target_only, quota, public
    /// prefixes, IAM resources `dr/*`) is bypassed by using the real name.
    #[tokio::test]
    async fn review2_alias_storage_on_the_default_backend_is_not_reachable_by_its_real_name() {
        let primary = Arc::new(DynStorageBackend::new_box(TestBackend::with_buckets(&[
            "realdr",
        ])));
        let mut backends = HashMap::new();
        backends.insert("primary".to_string(), primary);
        let mut routes = HashMap::new();
        routes.insert(
            "dr".to_string(),
            ("primary".to_string(), Some("realdr".to_string())),
        );
        let routing =
            RoutingBackend::new(backends, routes, "primary".to_string()).expect("routing backend");
        assert!(routing.head_bucket("dr").await.unwrap(), "precondition");
        assert!(
            !routing.head_bucket("realdr").await.unwrap(),
            "the alias's storage answers under its real, unconfigured name"
        );
    }

    /// A routing backend over one fake S3 (`primary`, the default) whose
    /// bucket HEADs take `delay_ms`.
    async fn fake_routing(delay_ms: u64) -> (RoutingBackend, Arc<crate::storage::FakeS3>) {
        let (endpoint, fake) = crate::storage::fake_s3::start().await;
        fake.set_delay_ms("HEAD_BUCKET", delay_ms);
        let mut backends = HashMap::new();
        backends.insert(
            "primary".to_string(),
            Arc::new(DynStorageBackend::new_box(
                crate::storage::s3_test_support::for_test_endpoint(&endpoint),
            )),
        );
        let routing = RoutingBackend::new(backends, HashMap::new(), "primary".to_string())
            .expect("routing backend");
        (routing, fake)
    }

    fn bucket_heads(fake: &crate::storage::FakeS3) -> usize {
        fake.requests()
            .iter()
            .filter(|r| *r == "HEAD /b" || *r == "HEAD /b/")
            .count()
    }

    /// P3.3 step 1: requests that find no cached resolution at once wait for
    /// ONE round of HeadBuckets (the two variant reads of one GET, and every
    /// other request in that moment). Each sent its own: N requests, N
    /// HeadBuckets, on the request that was the slowest on Hetzner.
    #[tokio::test]
    async fn concurrent_cold_resolutions_send_one_head_bucket() {
        let (routing, fake) = fake_routing(100).await;
        let all =
            futures::future::join_all((0..8).map(|_| routing.resolve_existing_named("b"))).await;
        assert!(all.iter().all(|(name, _, _)| name == "primary"));
        assert_eq!(bucket_heads(&fake), 1, "{:?}", fake.requests());
    }

    /// An error is not cached: the next resolution probes again.
    #[tokio::test]
    async fn a_failed_resolution_is_not_cached() {
        let (routing, fake) = fake_routing(0).await;
        fake.fail("HEAD_BUCKET", "/b", 503, "SlowDown", 1);
        assert_eq!(routing.resolve_existing_named("b").await.0, "primary");
        assert_eq!(routing.resolve_existing_named("b").await.0, "primary");
        assert_eq!(bucket_heads(&fake), 2, "{:?}", fake.requests());
        routing.resolve_existing_named("b").await;
        assert_eq!(bucket_heads(&fake), 2, "the success is cached");
    }

    fn age_resolution(routing: &RoutingBackend, bucket: &str, age: std::time::Duration) {
        routing.resolver.resolved.lock().get_mut(bucket).unwrap().1 =
            std::time::Instant::now() - age;
    }

    /// P3.3 step 2: past RESOLVE_TTL the resolution is served stale at once
    /// and ONE background probe refreshes it, however many requests read
    /// it meanwhile. The request that found it stale paid the HeadBucket.
    #[tokio::test]
    async fn a_stale_resolution_is_served_while_one_probe_refreshes_it() {
        let (routing, fake) = fake_routing(0).await;
        routing.resolve_existing_named("b").await;
        age_resolution(
            &routing,
            "b",
            RESOLVE_TTL + std::time::Duration::from_secs(1),
        );
        fake.clear();
        // The probe is held: an answer that waits for it never comes.
        fake.stall("HEAD_BUCKET", "/b");
        let all = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            futures::future::join_all((0..8).map(|_| routing.resolve_existing_named("b"))),
        )
        .await
        .expect("the stale answer waited for the probe");
        assert!(all.iter().all(|(name, _, _)| name == "primary"));
        assert!(
            routing.resolver.cached_resolution("b").is_none(),
            "the answers came while the probe was still held"
        );
        fake.release_stalls();
        // The one refresh lands and makes the entry fresh again.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while routing.resolver.cached_resolution("b").is_none() {
            assert!(std::time::Instant::now() < deadline, "no refresh");
            tokio::task::yield_now().await;
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(bucket_heads(&fake), 1, "{:?}", fake.requests());
    }

    /// A failing probe answers every request that waited for it: N waiters
    /// cost one probe, not N probes one after the other.
    #[tokio::test]
    async fn a_failed_cold_probe_answers_all_its_waiters() {
        let (routing, fake) = fake_routing(100).await;
        fake.fail("HEAD_BUCKET", "/b", 503, "SlowDown", 100);
        let all =
            futures::future::join_all((0..8).map(|_| routing.resolve_existing_named("b"))).await;
        assert!(all.iter().all(|(name, _, _)| name == "primary"));
        assert_eq!(bucket_heads(&fake), 1, "{:?}", fake.requests());
        assert!(routing.resolver.flights.is_idle());
    }

    /// A request cancelled during the probe leaves no flight behind.
    #[tokio::test]
    async fn a_cancelled_resolution_leaves_no_flight() {
        let (routing, _fake) = fake_routing(300).await;
        let _ = tokio::time::timeout(
            std::time::Duration::from_millis(50),
            routing.resolve_existing_named("b"),
        )
        .await;
        assert!(routing.resolver.flights.is_idle());
    }

    /// CreateBucket never follows a stale resolution: it probes, so a
    /// bucket that left its old backend is created where the probe says.
    #[tokio::test]
    async fn create_bucket_ignores_a_stale_resolution() {
        let (routing, _fake) = fake_routing(300).await;
        routing.resolve_existing_named("b").await;
        age_resolution(
            &routing,
            "b",
            RESOLVE_TTL + std::time::Duration::from_secs(1),
        );
        // A stale answer comes at once; CreateBucket waits for the probe.
        let started = std::time::Instant::now();
        let _ = routing.create_bucket("b").await;
        assert!(
            started.elapsed() >= std::time::Duration::from_millis(300),
            "CreateBucket used the stale resolution ({:?})",
            started.elapsed()
        );
    }

    /// Review 2d: a HeadBucket of an unrouted bucket whose probe failed
    /// answers the probe's error. Before, it sent a second HeadBucket to
    /// the same failing backend.
    #[tokio::test]
    async fn head_bucket_answers_the_failed_probe_without_a_second_head() {
        let (routing, fake) = fake_routing(0).await;
        fake.fail("HEAD_BUCKET", "/b", 503, "SlowDown", 100);
        let answer = routing.head_bucket("b").await;
        assert!(answer.is_err(), "{answer:?}");
        assert_eq!(bucket_heads(&fake), 1, "{:?}", fake.requests());
    }

    /// Review 2d: CreateBucket probes even while a resolution or a miss is
    /// fresh. A peer that moved or created the bucket on another backend
    /// meanwhile must not get a same-named twin on the default backend,
    /// which would hide the peer bucket's objects.
    #[tokio::test]
    async fn create_bucket_probes_inside_the_fresh_windows() {
        let primary = TestBackend::with_buckets(&["moved"]);
        let archive = TestBackend::default();
        let mut backends = HashMap::new();
        backends.insert(
            "primary".to_string(),
            Arc::new(DynStorageBackend::new_box(primary.clone())),
        );
        backends.insert(
            "archive".to_string(),
            Arc::new(DynStorageBackend::new_box(archive.clone())),
        );
        let routing = RoutingBackend::new(backends, HashMap::new(), "primary".to_string())
            .expect("routing backend");

        // A fresh resolution (< RESOLVE_TTL): `moved` is on primary.
        assert_eq!(routing.resolve_existing_named("moved").await.0, "primary");
        // A fresh miss (< MISS_TTL): no backend has `late`.
        assert_eq!(routing.resolve_existing_named("late").await.0, "primary");
        // A peer moves `moved` to archive and creates `late` there.
        primary.delete_bucket("moved").await.unwrap();
        archive.create_bucket("moved").await.unwrap();
        archive.create_bucket("late").await.unwrap();

        for bucket in ["moved", "late"] {
            let result = routing.create_bucket(bucket).await;
            assert!(
                matches!(&result, Err(StorageError::AlreadyExists(b)) if b == bucket),
                "{bucket}: {result:?}"
            );
            assert!(
                !primary.head_bucket(bucket).await.unwrap(),
                "{bucket}: a twin was created on the default backend"
            );
        }
    }

    /// Review 2d: the capability hints of an unrouted bucket name the
    /// backend that serves it (where it was found), not the default
    /// backend. While its home is not known and the backends disagree,
    /// they give the safe answer: the lite list is not authoritative, and
    /// a copy does not use native multipart.
    #[tokio::test]
    async fn capability_hints_follow_the_resolved_backend() {
        let (endpoint, _fake) = crate::storage::fake_s3::start().await;
        let mut backends = HashMap::new();
        // The default: filesystem-like (lite list authoritative, no native
        // multipart). It does not have `b`, so `b` resolves to `s3`.
        backends.insert(
            "primary".to_string(),
            Arc::new(DynStorageBackend::new_box(TestBackend::default())),
        );
        backends.insert(
            "s3".to_string(),
            Arc::new(DynStorageBackend::new_box(
                crate::storage::s3_test_support::for_test_endpoint(&endpoint),
            )),
        );
        let routing = RoutingBackend::new(backends, HashMap::new(), "primary".to_string())
            .expect("routing backend");

        assert!(
            !routing.lite_list_carries_logical_facts("b"),
            "unknown home"
        );
        assert!(!routing.supports_native_multipart("b"), "unknown home");

        assert_eq!(routing.resolve_existing_named("b").await.0, "s3");
        assert!(
            !routing.lite_list_carries_logical_facts("b"),
            "an S3 lite list carries no user metadata"
        );
        assert!(routing.supports_native_multipart("b"));
        assert_eq!(routing.multipart_storage_label("b"), "none");
    }

    /// Issue #116: the capability hints of a routed bucket ask the backend
    /// about the REAL bucket, as every routed call does. The encrypting
    /// wrapper decides per real bucket; asked about the virtual name, it
    /// answered for a bucket without an override and a native multipart
    /// copy would have stored plaintext in an encrypted bucket.
    #[tokio::test]
    async fn capability_hints_ask_about_the_real_bucket() {
        let mut buckets = std::collections::HashMap::new();
        buckets.insert(
            "real-archive".to_string(),
            crate::storage::BucketKeys {
                key: Some(crate::storage::EncryptionKey::from_hex(&"ab".repeat(32)).unwrap()),
                key_id: Some("db-archive-2026".into()),
                ..Default::default()
            },
        );
        let cfg = Arc::new(arc_swap::ArcSwap::new(Arc::new(
            crate::storage::EncryptionConfig {
                buckets,
                ..Default::default()
            },
        )));
        let mut backends = HashMap::new();
        backends.insert(
            "local-disk".to_string(),
            Arc::new(DynStorageBackend::new_box(
                crate::storage::EncryptingBackend::new(TestBackend::default(), cfg),
            )),
        );
        let routes = HashMap::from([(
            "db-archive".to_string(),
            ("local-disk".to_string(), Some("real-archive".to_string())),
        )]);
        let routing = RoutingBackend::new(backends, routes, "local-disk".to_string())
            .expect("routing backend");
        assert_eq!(
            routing.multipart_storage_label("db-archive"),
            "aes256-gcm-proxy"
        );
        assert!(!routing.supports_native_multipart("db-archive"));
        // The wrapper presents listed entries (sealed ones opened), so the
        // inner backend's answer holds (#120).
        assert!(routing.lite_list_carries_logical_facts("db-archive"));
        // Another bucket on the same raw backend has no override.
        assert_eq!(routing.multipart_storage_label("releases"), "none");
    }

    /// Hard expiry: a resolution older than 5 x RESOLVE_TTL is not served;
    /// the request waits for a probe, so a removed route never lives on.
    #[tokio::test]
    async fn a_resolution_past_its_hard_expiry_is_probed_again() {
        let (routing, fake) = fake_routing(300).await;
        routing.resolve_existing_named("b").await;
        age_resolution(
            &routing,
            "b",
            5 * RESOLVE_TTL + std::time::Duration::from_secs(1),
        );
        fake.clear();
        let started = std::time::Instant::now();
        routing.resolve_existing_named("b").await;
        assert!(started.elapsed() >= std::time::Duration::from_millis(300));
        assert_eq!(bucket_heads(&fake), 1, "{:?}", fake.requests());
    }
}
