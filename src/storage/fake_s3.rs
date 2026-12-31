// SPDX-License-Identifier: BUSL-1.1

//! An in-process S3 for unit tests that count requests: it keeps objects
//! with their `x-amz-meta-*` headers in memory and records every request as
//! `"METHOD /bucket/key"` (a bucket-level LIST as `"GET /bucket?..."`).
//! It answers PUT, CopyObject, GET (with `Range: bytes=a-b` / `bytes=a-`),
//! HEAD, DELETE and ListObjectsV2 (`prefix`,
//! `delimiter`, `start-after`, `max-keys` (up to 1000) and
//! `continuation-token`, paged like S3), ListBuckets and ListMultipartUploads
//! (`?uploads`, with the abort of an upload by id). Other
//! bucket-level requests get an empty listing. Tests can delay each
//! operation, read its peak concurrency, and inject faults
//! ([`FakeS3::set_delay_ms`], [`FakeS3::peak_in_flight`], [`FakeS3::fail`]).

use axum::http::{HeaderMap, Method, StatusCode, Uri};
use md5::Digest;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone)]
struct Stored {
    body: Vec<u8>,
    meta: Vec<(String, String)>,
    etag: String,
    /// Unix seconds of the write: HEAD/GET `Last-Modified`, which the
    /// lease and the lock read as the server-clock age.
    modified: i64,
}

/// A fault rule: requests of operation `op` whose path contains
/// `path_contains` get `status` with S3 error `code`, `remaining` more
/// times (`u32::MAX` = always).
struct Fault {
    op: String,
    path_contains: String,
    status: StatusCode,
    code: String,
    remaining: u32,
    /// Requests this rule answered so far ([`FakeS3::faulted`]).
    hits: usize,
}

/// Requests of `op` that must be in flight together, one whose path
/// contains each of `paths` ([`FakeS3::rendezvous`]).
struct Rendezvous {
    op: String,
    paths: Vec<String>,
    met: bool,
    /// A request waited 10 s in vain: the later ones pass at once.
    gave_up: bool,
}

#[derive(Default)]
pub(crate) struct FakeS3 {
    objects: parking_lot::Mutex<HashMap<String, Stored>>,
    requests: parking_lot::Mutex<Vec<String>>,
    changed: tokio::sync::Notify,
    /// Buckets made with a bucket-level PUT (CreateBucket).
    buckets: parking_lot::Mutex<std::collections::BTreeSet<String>>,
    /// Delay per operation in ms (see [`FakeS3::set_delay_ms`]).
    delays: parking_lot::Mutex<HashMap<String, u64>>,
    /// Milliseconds an object PUT waits AFTER it committed, before it answers.
    answer_delay_ms: std::sync::atomic::AtomicU64,
    /// An object PUT answers 500 AFTER it committed ([`FakeS3::set_put_answer_fails`]).
    answer_fails: std::sync::atomic::AtomicBool,
    /// Requests in flight per operation, and the peak: a test can see
    /// whether a client sends requests concurrently.
    in_flight: parking_lot::Mutex<HashMap<String, (usize, usize)>>,
    faults: parking_lot::Mutex<Vec<Fault>>,
    /// Stall rules (`op`, path substring): a matching request waits until
    /// [`FakeS3::release_stalls`] ([`FakeS3::stall`]).
    stalls: parking_lot::Mutex<Vec<(String, String)>>,
    stalls_released: std::sync::atomic::AtomicBool,
    /// Rendezvous rules and the requests in flight with their paths
    /// ([`FakeS3::rendezvous`]).
    rendezvous: parking_lot::Mutex<Vec<Rendezvous>>,
    live: parking_lot::Mutex<Vec<(String, String)>>,
    rendezvous_changed: tokio::sync::Notify,
    stalls_changed: tokio::sync::Notify,
    /// Object ACL requests (`?acl`) answer 501 NotImplemented, as on a
    /// backend that does not serve ACLs ([`FakeS3::set_acl_unsupported`]).
    acl_unsupported: std::sync::atomic::AtomicBool,
    /// Object GET responses carry no Content-Length: the body is sent
    /// chunked, as some S3-compatible stores do
    /// ([`FakeS3::set_chunked_gets`]).
    chunked_gets: std::sync::atomic::AtomicBool,
    /// Object GET bodies whose path contains the text come one byte per
    /// `ms` milliseconds ([`FakeS3::trickle_gets`]).
    trickle: parking_lot::Mutex<Option<(String, u64)>>,
    /// Object body bytes since the last [`FakeS3::clear`]: (sent by GET,
    /// received by PUT), without the background `.dg/` upkeep.
    bytes: parking_lot::Mutex<(u64, u64)>,
    /// Object DELETEs ignore `If-Match`, as on a backend that honours the
    /// condition on PUT only ([`FakeS3::set_delete_if_match_ignored`]).
    delete_if_match_ignored: std::sync::atomic::AtomicBool,
    /// A PUT with `If-Match` answers 501, as on a backend with no
    /// conditional writes ([`FakeS3::set_put_if_match_unsupported`]).
    put_if_match_unsupported: std::sync::atomic::AtomicBool,
    /// Conditions as Ceph RGW (Hetzner Object Storage) answers them
    /// ([`FakeS3::set_rgw_conditions`]).
    rgw_conditions: std::sync::atomic::AtomicBool,
    /// Overwrites armed by [`FakeS3::overwrite_after_reads`]: (object,
    /// source, GETs and HEADs of the object still to answer first).
    overwrites: parking_lot::Mutex<Vec<(String, String, u32)>>,
    /// Open multipart uploads: (`bucket/key`, upload id, initiated unix
    /// seconds), from [`FakeS3::insert_upload`]. `GET /bucket?uploads` lists
    /// them and `DELETE /bucket/key?uploadId=..` aborts one.
    uploads: parking_lot::Mutex<Vec<(String, String, i64)>>,
    /// The `Date` header that every response carries, when set
    /// ([`FakeS3::set_clock`]); else the HTTP server's own.
    clock: parking_lot::Mutex<Option<i64>>,
    /// The S3 error code that every entry of a bucket-level `DeleteObjects` answers with
    /// ([`FakeS3::set_delete_objects_error`]).
    delete_objects_error: parking_lot::Mutex<Option<String>>,
}

impl FakeS3 {
    /// A `POST /bucket?delete` answers 200 with this error code for every key it names (`None`:
    /// every key is deleted).
    pub(crate) fn set_delete_objects_error(&self, code: Option<&str>) {
        *self.delete_objects_error.lock() = code.map(String::from);
    }

    /// Every response carries `Date` = `unix` from now on: the backend's
    /// clock, apart from the test process's.
    pub(crate) fn set_clock(&self, unix: i64) {
        *self.clock.lock() = Some(unix);
    }

    /// Open a multipart upload on `bucket/key`, initiated at `unix`.
    pub(crate) fn insert_upload(&self, path: &str, id: &str, unix: i64) {
        self.uploads
            .lock()
            .push((path.to_string(), id.to_string(), unix));
    }

    /// How many multipart uploads are open under `prefix` (`bucket/key` form).
    pub(crate) fn open_uploads(&self, prefix: &str) -> usize {
        self.uploads
            .lock()
            .iter()
            .filter(|(p, _, _)| p.starts_with(prefix))
            .count()
    }

    /// Object body bytes since the last [`FakeS3::clear`]: (downloaded by
    /// GET, uploaded by PUT). A server-side copy moves none. The listing
    /// facts that background tasks keep under `.dg/` do not count: they
    /// race the assertions.
    pub(crate) fn bytes(&self) -> (u64, u64) {
        *self.bytes.lock()
    }

    /// Every request so far, in order.
    pub(crate) fn requests(&self) -> Vec<String> {
        self.requests.lock().clone()
    }

    /// Make every object PUT answer `ms` milliseconds after it committed: a
    /// cut in that window leaves the object stored and the client unanswered.
    pub(crate) fn set_put_answer_delay_ms(&self, ms: u64) {
        self.answer_delay_ms
            .store(ms, std::sync::atomic::Ordering::SeqCst);
    }

    /// Make every object PUT answer `500` after it committed: the client
    /// sees a failure for an object that is stored.
    pub(crate) fn set_put_answer_fails(&self, fails: bool) {
        self.answer_fails
            .store(fails, std::sync::atomic::Ordering::SeqCst);
    }

    /// Make every request of operation `op` take `ms` milliseconds.
    /// Operations: `PUT`, `GET`, `HEAD`, `DELETE` (object level), `LIST`
    /// (ListObjectsV2), `LIST_BUCKETS`, `HEAD_BUCKET`, `BUCKET` (other
    /// bucket-level requests).
    pub(crate) fn set_delay_ms(&self, op: &str, ms: u64) {
        self.delays.lock().insert(op.to_string(), ms);
    }

    /// Hold every request of operation `op` whose path contains
    /// `path_contains` until [`FakeS3::release_stalls`]. A stall is a
    /// cleanup that never ends, with no wall-clock length to out-run.
    pub(crate) fn stall(&self, op: &str, path_contains: &str) {
        self.stalls
            .lock()
            .push((op.to_string(), path_contains.to_string()));
    }

    /// Hold each request of operation `op` until requests are in flight
    /// together, one whose path contains each of `paths` (once; the later
    /// ones pass). That overlap is then a fact the test waits for, not a
    /// race against a delay on a loaded host. A client that never overlaps
    /// them waits 10 s; [`FakeS3::rendezvous_met`] then says false.
    pub(crate) fn rendezvous(&self, op: &str, paths: &[&str]) {
        self.rendezvous.lock().push(Rendezvous {
            op: op.to_string(),
            paths: paths.iter().map(|p| p.to_string()).collect(),
            met: false,
            gave_up: false,
        });
    }

    /// True when the requests of the rendezvous on `op` were in flight
    /// together.
    pub(crate) fn rendezvous_met(&self, op: &str) -> bool {
        self.rendezvous.lock().iter().any(|r| r.op == op && r.met)
    }

    /// Wait until a request of one of `ops` whose path contains
    /// `path_contains` is held by a stall rule. The arrival is the event: the
    /// wait has no deadline, so a slow host cannot end it early. A test that
    /// may never see the request races this against the end of its work.
    pub(crate) async fn until_stalled(&self, ops: &[&str], path_contains: &str) {
        loop {
            // Armed before the check: an arrival in between wakes this wait.
            let arrived = self.stalls_changed.notified();
            let held = !self
                .stalls_released
                .load(std::sync::atomic::Ordering::SeqCst)
                && {
                    let rules = self.stalls.lock();
                    self.live.lock().iter().any(|(op, path)| {
                        ops.contains(&op.as_str())
                            && path.contains(path_contains)
                            && rules
                                .iter()
                                .any(|(o, p)| o == op && path.contains(p.as_str()))
                    })
                };
            if held {
                return;
            }
            arrived.await;
        }
    }

    /// Let the stalled requests go, and stall no more.
    pub(crate) fn release_stalls(&self) {
        self.stalls_released
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.stalls_changed.notify_waiters();
    }

    /// The most requests of operation `op` that were in flight at once.
    pub(crate) fn peak_in_flight(&self, op: &str) -> usize {
        self.in_flight.lock().get(op).map_or(0, |(_, peak)| *peak)
    }

    /// Answer the next `times` requests of operation `op` whose path
    /// contains `path_contains` with `status` and S3 error `code`
    /// (`u32::MAX` = every request).
    pub(crate) fn fail(&self, op: &str, path_contains: &str, status: u16, code: &str, times: u32) {
        self.faults.lock().push(Fault {
            op: op.to_string(),
            path_contains: path_contains.to_string(),
            status: StatusCode::from_u16(status).unwrap(),
            code: code.to_string(),
            remaining: times,
            hits: 0,
        });
    }

    /// How many requests of `op` whose path contains `path_contains` the
    /// fault rules answered with an error so far. A request is logged when
    /// it ARRIVES, but a rule is applied only after the request's waits: a
    /// test that removes a rule ([`FakeS3::clear_faults`]) once the requests
    /// arrived can let the last ones through. It waits on this count.
    pub(crate) fn faulted(&self, op: &str, path_contains: &str) -> usize {
        self.faults
            .lock()
            .iter()
            .filter(|f| f.op == op && f.path_contains == path_contains)
            .map(|f| f.hits)
            .sum()
    }

    /// Send the body of each object GET whose path contains `path_contains`
    /// one byte per `ms` milliseconds (the headers come at once): a backend
    /// that sends far below any rate floor.
    pub(crate) fn trickle_gets(&self, path_contains: &str, ms: u64) {
        *self.trickle.lock() = Some((path_contains.to_string(), ms));
    }

    /// Send object GET bodies chunked, with no Content-Length header.
    pub(crate) fn set_chunked_gets(&self, chunked: bool) {
        self.chunked_gets
            .store(chunked, std::sync::atomic::Ordering::SeqCst);
    }

    /// Make object DELETEs ignore `If-Match` (delete whatever is there).
    pub(crate) fn set_delete_if_match_ignored(&self, ignored: bool) {
        self.delete_if_match_ignored
            .store(ignored, std::sync::atomic::Ordering::Relaxed);
    }

    /// Answer a PUT with `If-Match` with 501 NotImplemented.
    pub(crate) fn set_put_if_match_unsupported(&self, unsupported: bool) {
        self.put_if_match_unsupported
            .store(unsupported, std::sync::atomic::Ordering::Relaxed);
    }

    /// Answer conditions as Ceph RGW does (Hetzner Object Storage, hel1,
    /// measured 2026-11-01): a PUT compares `If-Match` with the BARE ETag,
    /// so the correct ETag quoted gets 412 and unquoted gets 200; a DELETE
    /// ignores `If-Match`; `x-amz-copy-source-if-match` is unquoted first,
    /// as RGW's read path does. The ETags it returns stay quoted.
    pub(crate) fn set_rgw_conditions(&self, rgw: bool) {
        self.rgw_conditions
            .store(rgw, std::sync::atomic::Ordering::Relaxed);
    }

    fn rgw(&self) -> bool {
        self.rgw_conditions
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Remove every fault rule.
    pub(crate) fn clear_faults(&self) {
        self.faults.lock().clear();
    }

    /// Make every object PUT take `ms` milliseconds.
    pub(crate) fn set_put_delay_ms(&self, ms: u64) {
        self.set_delay_ms("PUT", ms);
    }

    /// The most object PUTs that were in flight at once.
    pub(crate) fn peak_puts_in_flight(&self) -> usize {
        self.peak_in_flight("PUT")
    }

    /// Make every object DELETE take `ms` milliseconds.
    pub(crate) fn set_delete_delay_ms(&self, ms: u64) {
        self.set_delay_ms("DELETE", ms);
    }

    /// The most object DELETEs that were in flight at once.
    pub(crate) fn peak_deletes_in_flight(&self) -> usize {
        self.peak_in_flight("DELETE")
    }

    /// Wait for the rendezvous of `op`, if one is armed and not met.
    async fn meet(&self, op: &str) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let notified = self.rendezvous_changed.notified();
            {
                let live = self.live.lock();
                let mut rules = self.rendezvous.lock();
                let Some(rule) = rules
                    .iter_mut()
                    .find(|r| r.op == op && !r.met && !r.gave_up)
                else {
                    return;
                };
                let together = rule.paths.iter().all(|p| {
                    live.iter()
                        .any(|(o, path)| o == op && path.contains(p.as_str()))
                });
                if together {
                    rule.met = true;
                    drop(rules);
                    drop(live);
                    self.rendezvous_changed.notify_waiters();
                    return;
                }
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                if let Some(rule) = self.rendezvous.lock().iter_mut().find(|r| r.op == op) {
                    rule.gave_up = true;
                }
                self.rendezvous_changed.notify_waiters();
                return;
            }
        }
    }

    /// Count the request as in flight for the operation's delay, then
    /// apply the first matching fault rule.
    async fn enter(&self, op: &str, path: &str) -> Option<(StatusCode, Vec<u8>)> {
        {
            let mut m = self.in_flight.lock();
            let e = m.entry(op.to_string()).or_default();
            e.0 += 1;
            e.1 = e.1.max(e.0);
        }
        self.live.lock().push((op.to_string(), path.to_string()));
        self.rendezvous_changed.notify_waiters();
        self.stalls_changed.notify_waiters();
        self.meet(op).await;
        let stalled = self
            .stalls
            .lock()
            .iter()
            .any(|(o, p)| o == op && path.contains(p.as_str()));
        while stalled
            && !self
                .stalls_released
                .load(std::sync::atomic::Ordering::SeqCst)
        {
            let notified = self.stalls_changed.notified();
            // Re-check after arming the wait: a release in between wakes no one.
            if self
                .stalls_released
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                break;
            }
            notified.await;
        }
        let delay = self.delays.lock().get(op).copied().unwrap_or(0);
        if delay > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
        }
        if let Some(e) = self.in_flight.lock().get_mut(op) {
            e.0 -= 1;
        }
        {
            let mut live = self.live.lock();
            if let Some(i) = live.iter().position(|(o, p)| o == op && p == path) {
                live.swap_remove(i);
            }
        }
        let mut faults = self.faults.lock();
        let fault = faults
            .iter_mut()
            .find(|f| f.op == op && f.remaining > 0 && path.contains(&f.path_contains))?;
        if fault.remaining != u32::MAX {
            fault.remaining -= 1;
        }
        fault.hits += 1;
        Some((
            fault.status,
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Error><Code>{}</Code>\
                 <Message>fake fault</Message></Error>",
                fault.code
            )
            .into_bytes(),
        ))
    }

    /// Store `bucket/key` directly, as a foreign writer would, without a
    /// request: `meta` are its `x-amz-meta-*` headers.
    pub(crate) fn insert_object(&self, path: &str, body: &[u8], meta: &[(&str, &str)]) {
        self.objects.lock().insert(
            path.to_string(),
            Stored {
                body: body.to_vec(),
                meta: meta
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
                etag: format!("\"{}\"", hex::encode(md5::Md5::digest(body))),
                modified: chrono::Utc::now().timestamp(),
            },
        );
    }

    /// How many objects are stored under `prefix` (`bucket/key` form). A
    /// request is recorded when it arrives; an object is stored when its
    /// PUT ends. A test that reads an object back waits on this, not on
    /// the request log.
    pub(crate) fn stored_count(&self, prefix: &str) -> usize {
        self.objects
            .lock()
            .keys()
            .filter(|k| k.starts_with(prefix))
            .count()
    }

    /// Remove every stored object whose `bucket/key` starts with `prefix`
    /// (a test that drops the listing facts of a bucket). Returns how many.
    pub(crate) fn remove_prefix(&self, prefix: &str) -> usize {
        let mut objects = self.objects.lock();
        let before = objects.len();
        objects.retain(|k, _| !k.starts_with(prefix));
        before - objects.len()
    }

    /// Set the `Last-Modified` (unix seconds) of the stored `bucket/key`.
    /// Panics when it is absent.
    pub(crate) fn set_modified(&self, path: &str, unix: i64) {
        self.objects
            .lock()
            .get_mut(path)
            .expect("the object exists")
            .modified = unix;
    }

    /// Replace the bytes of the stored `bucket/key` and keep its metadata,
    /// as bit rot or a foreign overwrite would. Panics when it is absent.
    pub(crate) fn replace_body(&self, path: &str, body: &[u8]) {
        let mut objects = self.objects.lock();
        let stored = objects.get_mut(path).expect("the object exists");
        stored.body = body.to_vec();
        stored.etag = format!("\"{}\"", hex::encode(md5::Md5::digest(body)));
    }

    /// After `reads` more GETs or HEADs of `path` are answered, `path`
    /// becomes a copy of `source` (its body, metadata and ETag), as a
    /// concurrent writer would make it: a test reads one version, then
    /// another, with no timing. The copy happens when the last of those
    /// reads has read the object, before its response leaves.
    /// Copy the stored object at `from` (body and metadata) to `to`.
    pub(crate) fn copy_stored(&self, from: &str, to: &str) {
        let mut objects = self.objects.lock();
        if let Some(o) = objects.get(from).cloned() {
            objects.insert(to.to_string(), o);
        }
    }

    pub(crate) fn overwrite_after_reads(&self, path: &str, source: &str, reads: u32) {
        self.overwrites
            .lock()
            .push((path.to_string(), source.to_string(), reads));
    }

    /// One GET or HEAD of `path` read the object: run the overwrites it
    /// arms.
    fn after_read(&self, path: &str) {
        let mut due = Vec::new();
        self.overwrites.lock().retain_mut(|(at, source, left)| {
            if at != path {
                return true;
            }
            *left = left.saturating_sub(1);
            if *left == 0 {
                due.push(source.clone());
                return false;
            }
            true
        });
        for source in due {
            let mut objects = self.objects.lock();
            if let Some(o) = objects.get(&source).cloned() {
                objects.insert(path.to_string(), o);
            }
        }
    }

    /// Answer object ACL requests (`?acl`) with 501 NotImplemented.
    pub(crate) fn set_acl_unsupported(&self, unsupported: bool) {
        self.acl_unsupported
            .store(unsupported, std::sync::atomic::Ordering::Relaxed);
    }

    /// Forget the requests so far.
    pub(crate) fn clear(&self) {
        self.requests.lock().clear();
        *self.bytes.lock() = (0, 0);
    }

    /// Wait until a request matches `pred` (up to 10 s).
    pub(crate) async fn wait_for(&self, pred: impl Fn(&str) -> bool) -> bool {
        self.wait_for_from(0, pred).await
    }

    /// Wait until a request after the first `skip` matches `pred` (up to 10 s).
    async fn wait_for_from(&self, skip: usize, pred: impl Fn(&str) -> bool) -> bool {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let notified = self.changed.notified();
            if self.requests().iter().skip(skip).any(|r| pred(r)) {
                return true;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return false;
            }
        }
    }

    /// Run `fut` until it sends a request that matches `pred`, then drop
    /// it, as a client that goes away or the request timeout does. True
    /// when the cut came there; false when `fut` ended first or sent no
    /// such request in 10 s.
    ///
    /// A cut at a wall-clock instant (`tokio::time::timeout`) assumes how
    /// far the request gets in that time: on a loaded host it got less far,
    /// and the assertions after the cut failed.
    pub(crate) async fn cut_at<F: std::future::Future>(
        &self,
        fut: F,
        pred: impl Fn(&str) -> bool,
    ) -> bool {
        let skip = self.requests.lock().len();
        tokio::select! {
            biased;
            _ = fut => false,
            seen = self.wait_for_from(skip, pred) => seen,
        }
    }

    fn record(&self, method: &Method, uri: &Uri) {
        let path = uri
            .path_and_query()
            .map(|p| p.as_str().to_string())
            .unwrap_or_default();
        self.requests.lock().push(format!("{method} {path}"));
        self.changed.notify_waiters();
    }
}

/// One ListObjectsV2 page over `objects` (keys `bucket/key`), at most
/// `max-keys` entries (objects plus common prefixes).
fn list_page(
    objects: &HashMap<String, Stored>,
    bucket: &str,
    query: &HashMap<String, String>,
) -> String {
    let prefix = query.get("prefix").map(String::as_str).unwrap_or("");
    let delimiter = query.get("delimiter").map(String::as_str).unwrap_or("");
    // A continuation token is the last key of the previous page.
    let after = query
        .get("continuation-token")
        .or_else(|| query.get("start-after"))
        .map(String::as_str)
        .unwrap_or("");
    let max_keys: usize = query
        .get("max-keys")
        .and_then(|m| m.parse().ok())
        .unwrap_or(1000)
        .min(1000);
    let mut keys: Vec<(&str, &Stored)> = objects
        .iter()
        .filter_map(|(path, o)| Some((path.strip_prefix(bucket)?.strip_prefix('/')?, o)))
        .filter(|(k, _)| k.starts_with(prefix) && *k > after)
        .collect();
    keys.sort_by_key(|(k, _)| *k);
    let mut contents = String::new();
    let mut common = std::collections::BTreeSet::new();
    let mut entries = 0usize;
    let mut next_token: Option<&str> = None;
    for (k, o) in keys {
        let rest = &k[prefix.len()..];
        if let Some(i) = (!delimiter.is_empty())
            .then(|| rest.find(delimiter))
            .flatten()
        {
            let p = &k[..prefix.len() + i + delimiter.len()];
            if !common.contains(p) {
                if entries == max_keys {
                    break;
                }
                entries += 1;
                common.insert(p);
            }
            next_token = Some(k);
            continue;
        }
        if entries == max_keys {
            break;
        }
        entries += 1;
        next_token = Some(k);
        contents.push_str(&format!(
            "<Contents><Key>{}</Key><LastModified>{}</LastModified>\
             <ETag>{}</ETag><Size>{}</Size><StorageClass>STANDARD</StorageClass></Contents>",
            xml_escape(k),
            iso_time(o.modified),
            xml_escape(&o.etag),
            o.body.len()
        ));
    }
    // Truncated when an entry past the page exists.
    let truncated = entries == max_keys
        && objects.keys().any(|path| {
            path.strip_prefix(bucket)
                .and_then(|p| p.strip_prefix('/'))
                .is_some_and(|k| {
                    k.starts_with(prefix)
                        && next_token.is_some_and(|t| k > t)
                        && !common.iter().any(|c| k.starts_with(c))
                })
        });
    let token = match (truncated, next_token) {
        (true, Some(t)) => format!(
            "<NextContinuationToken>{}</NextContinuationToken>",
            xml_escape(t)
        ),
        _ => String::new(),
    };
    let common: String = common
        .into_iter()
        .map(|p| {
            format!(
                "<CommonPrefixes><Prefix>{}</Prefix></CommonPrefixes>",
                xml_escape(p)
            )
        })
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <ListBucketResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">\
         <Name>{bucket}</Name><Prefix>{}</Prefix><MaxKeys>{max_keys}</MaxKeys>\
         <IsTruncated>{truncated}</IsTruncated>{token}{contents}{common}</ListBucketResult>",
        xml_escape(prefix)
    )
}

/// Unix seconds as the ISO 8601 time of a listing.
fn iso_time(unix: i64) -> String {
    chrono::DateTime::from_timestamp(unix, 0)
        .unwrap_or_default()
        .format("%Y-%m-%dT%H:%M:%S.000Z")
        .to_string()
}

/// Unix seconds as an HTTP date (`Sat, 26 Sep 2026 01:02:03 GMT`).
fn http_date(unix: i64) -> String {
    chrono::DateTime::from_timestamp(unix, 0)
        .unwrap_or_default()
        .format("%a, %d %b %Y %H:%M:%S GMT")
        .to_string()
}

/// A ListObjectVersions answer for `bucket` under the `prefix` query: every
/// stored object under it, as the one version `null`.
fn list_versions(
    objects: &HashMap<String, Stored>,
    bucket: &str,
    query: &HashMap<String, String>,
) -> String {
    let prefix = query.get("prefix").map(String::as_str).unwrap_or("");
    let own = format!("{bucket}/");
    let mut keys: Vec<(&str, &Stored)> = objects
        .iter()
        .filter_map(|(p, o)| Some((p.strip_prefix(&own)?, o)))
        .filter(|(k, _)| k.starts_with(prefix))
        .collect();
    keys.sort_by_key(|(k, _)| *k);
    let items: String = keys
        .into_iter()
        .map(|(k, o)| {
            format!(
                "<Version><Key>{}</Key><VersionId>null</VersionId><IsLatest>true</IsLatest>\
                 <LastModified>{}</LastModified><ETag>{}</ETag><Size>{}</Size></Version>",
                xml_escape(k),
                iso_time(o.modified),
                xml_escape(&o.etag),
                o.body.len()
            )
        })
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <ListVersionsResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">\
         <Name>{bucket}</Name><Prefix>{}</Prefix><IsTruncated>false</IsTruncated>{items}\
         </ListVersionsResult>",
        xml_escape(prefix)
    )
}

/// A DeleteObjects answer with one error entry of `code` per key of the request `body`.
fn delete_objects_answer(code: &str, body: &str) -> String {
    let errors: String = body
        .split("<Key>")
        .skip(1)
        .filter_map(|part| part.split("</Key>").next())
        .map(|key| {
            format!("<Error><Key>{key}</Key><Code>{code}</Code><Message>{code}</Message></Error>")
        })
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <DeleteResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">{errors}</DeleteResult>"
    )
}

/// A ListMultipartUploads answer for `bucket` under the `prefix` query.
fn list_uploads(f: &FakeS3, bucket: &str, query: &HashMap<String, String>) -> String {
    let prefix = query.get("prefix").map(String::as_str).unwrap_or("");
    let own = format!("{bucket}/");
    let items: String = f
        .uploads
        .lock()
        .iter()
        .filter_map(|(p, id, at)| Some((p.strip_prefix(&own)?, id, at)))
        .filter(|(k, _, _)| k.starts_with(prefix))
        .map(|(k, id, at)| {
            format!(
                "<Upload><Key>{}</Key><UploadId>{}</UploadId><Initiated>{}</Initiated></Upload>",
                xml_escape(k),
                xml_escape(id),
                iso_time(*at)
            )
        })
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <ListMultipartUploadsResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">\
         <Bucket>{bucket}</Bucket><Prefix>{}</Prefix><IsTruncated>false</IsTruncated>{items}\
         </ListMultipartUploadsResult>",
        xml_escape(prefix)
    )
}

/// A LIST request that is background upkeep of the listing facts (prefix
/// below `.dg/`): it runs on its own schedule, so a test that counts or
/// forbids LISTs leaves it out.
pub(crate) fn is_facts_upkeep_list(request: &str) -> bool {
    request.contains("list-type=2") && list_prefix(request).starts_with(".dg/")
}

/// A LIST request of the user objects of `bucket`.
pub(crate) fn is_user_list(request: &str, bucket: &str) -> bool {
    request.starts_with(&format!("GET /{bucket}"))
        && request.contains("list-type=2")
        && !is_facts_upkeep_list(request)
}

/// The `prefix` query parameter of a LIST request (`""` when absent).
pub(crate) fn list_prefix(uri_or_request: &str) -> String {
    let query = uri_or_request.split_once('?').map_or("", |(_, q)| q);
    serde_urlencoded::from_str::<Vec<(String, String)>>(query)
        .unwrap_or_default()
        .into_iter()
        .find(|(k, _)| k == "prefix")
        .map(|(_, v)| v)
        .unwrap_or_default()
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

const EMPTY_LIST: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
<ListBucketResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">\
<Name>b</Name><Prefix></Prefix><KeyCount>0</KeyCount><MaxKeys>1000</MaxKeys>\
<IsTruncated>false</IsTruncated></ListBucketResult>";

/// GetObjectAcl / PutObjectAcl: the owner's full control, or 501 when the
/// fake plays a backend without ACLs.
fn object_acl(f: &FakeS3, method: &Method) -> (StatusCode, HeaderMap, Vec<u8>) {
    if f.acl_unsupported.load(std::sync::atomic::Ordering::Relaxed) {
        return (
            StatusCode::NOT_IMPLEMENTED,
            HeaderMap::new(),
            b"<Error><Code>NotImplemented</Code></Error>".to_vec(),
        );
    }
    if *method != Method::GET {
        return (StatusCode::OK, HeaderMap::new(), Vec::new());
    }
    let body = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
        <AccessControlPolicy><Owner><ID>fake</ID></Owner><AccessControlList>\
        <Grant><Grantee xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" \
        xsi:type=\"CanonicalUser\"><ID>fake</ID></Grantee>\
        <Permission>FULL_CONTROL</Permission></Grant></AccessControlList>\
        </AccessControlPolicy>";
    (StatusCode::OK, HeaderMap::new(), body.as_bytes().to_vec())
}

/// CopyObject (`PUT` with `x-amz-copy-source`): the source's body under
/// `path`, with the source's metadata (`COPY`) or the request's
/// (`x-amz-metadata-directive: REPLACE`). `x-amz-copy-source-if-match`
/// answers 412 when the source's ETag differs; the destination's
/// `If-None-Match` / `If-Match` are checked before, as for a PUT. The body
/// never leaves the fake, so [`FakeS3::bytes`] does not count it. Fault
/// rules name the operation `COPY`.
fn copy_object(
    f: &FakeS3,
    path: &str,
    source: &axum::http::HeaderValue,
    headers: &HeaderMap,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let source = source.to_str().unwrap_or("");
    let source = source.split('?').next().unwrap_or(source);
    let source = urlencoding::decode(source.trim_start_matches('/'))
        .map(std::borrow::Cow::into_owned)
        .unwrap_or_else(|_| source.to_string());
    let Some(src) = f.objects.lock().get(&source).cloned() else {
        return (
            StatusCode::NOT_FOUND,
            HeaderMap::new(),
            b"<Error><Code>NoSuchKey</Code></Error>".to_vec(),
        );
    };
    if let Some(want) = headers
        .get("x-amz-copy-source-if-match")
        .and_then(|v| v.to_str().ok())
    {
        let unquote = |e: &str| e.trim_matches('"').to_string();
        let holds = if f.rgw() {
            unquote(want) == unquote(&src.etag)
        } else {
            want == src.etag
        };
        if !holds {
            return (
                StatusCode::PRECONDITION_FAILED,
                HeaderMap::new(),
                b"<Error><Code>PreconditionFailed</Code></Error>".to_vec(),
            );
        }
    }
    let replace = headers
        .get("x-amz-metadata-directive")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|d| d.eq_ignore_ascii_case("REPLACE"));
    let meta = if replace {
        headers
            .iter()
            .filter_map(|(k, v)| {
                Some((
                    k.as_str().strip_prefix("x-amz-meta-")?.to_string(),
                    v.to_str().ok()?.to_string(),
                ))
            })
            .collect()
    } else {
        src.meta.clone()
    };
    // A copy with new metadata has a new ETag on S3 (the fake: the
    // metadata goes into the hash).
    let mut h = md5::Md5::new();
    h.update(&src.body);
    for (k, v) in &meta {
        h.update(k.as_bytes());
        h.update(v.as_bytes());
    }
    let etag = format!("\"{}\"", hex::encode(h.finalize()));
    f.objects.lock().insert(
        path.to_string(),
        Stored {
            body: src.body,
            meta,
            etag: etag.clone(),
            modified: chrono::Utc::now().timestamp(),
        },
    );
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><CopyObjectResult>\
         <LastModified>2025-01-01T00:00:00.000Z</LastModified><ETag>{}</ETag>\
         </CopyObjectResult>",
        xml_escape(&etag)
    );
    (StatusCode::OK, HeaderMap::new(), body.into_bytes())
}

fn object_headers(o: &Stored) -> HeaderMap {
    let mut h = HeaderMap::new();
    for (k, v) in &o.meta {
        h.insert(
            axum::http::HeaderName::try_from(format!("x-amz-meta-{k}")).unwrap(),
            v.parse().unwrap(),
        );
    }
    h.insert("etag", o.etag.parse().unwrap());
    h.insert(
        "last-modified",
        crate::coordination::test_s3::http_date(o.modified)
            .parse()
            .unwrap(),
    );
    h.insert("content-length", o.body.len().to_string().parse().unwrap());
    h
}

/// Start the fake; returns its endpoint.
pub(crate) async fn start() -> (String, Arc<FakeS3>) {
    let fake = Arc::new(FakeS3::default());
    let on_object = fake.clone();
    let on_bucket = fake.clone();
    let on_root = fake.clone();
    let on_chunked = fake.clone();
    let on_bucket_handler =
        move |method: Method,
              uri: Uri,
              axum::extract::Path(params): axum::extract::Path<HashMap<String, String>>,
              body: axum::body::Bytes| {
            let f = on_bucket.clone();
            async move {
                f.record(&method, &uri);
                let query: HashMap<String, String> =
                    serde_urlencoded::from_str(uri.query().unwrap_or("")).unwrap_or_default();
                let bucket = params.get("bucket").cloned().unwrap_or_default();
                let is_list = method == Method::GET
                    && query.get("list-type").map(String::as_str) == Some("2");
                let is_uploads = method == Method::GET && query.contains_key("uploads");
                let is_versions = method == Method::GET && query.contains_key("versions");
                let op = match method {
                    _ if is_list => "LIST",
                    _ if is_versions => "LIST_VERSIONS",
                    _ if is_uploads => "LIST_UPLOADS",
                    Method::HEAD => "HEAD_BUCKET",
                    _ => "BUCKET",
                };
                let full = uri.path_and_query().map(|p| p.as_str()).unwrap_or("");
                if let Some((status, body)) = f.enter(op, full).await {
                    return (status, String::from_utf8(body).unwrap());
                }
                let error = f.delete_objects_error.lock().clone();
                if let (true, Some(code)) = (
                    method == Method::POST && query.contains_key("delete"),
                    error.as_deref(),
                ) {
                    let answer = delete_objects_answer(code, &String::from_utf8_lossy(&body));
                    return (StatusCode::OK, answer);
                }
                if is_list {
                    return (
                        StatusCode::OK,
                        list_page(&f.objects.lock(), &bucket, &query),
                    );
                }
                if is_uploads {
                    return (StatusCode::OK, list_uploads(&f, &bucket, &query));
                }
                if is_versions {
                    return (
                        StatusCode::OK,
                        list_versions(&f.objects.lock(), &bucket, &query),
                    );
                }
                if method == Method::PUT {
                    f.buckets.lock().insert(bucket);
                }
                (StatusCode::OK, EMPTY_LIST.to_string())
            }
        };
    let app = axum::Router::new()
        .route(
            "/{bucket}/{*key}",
            axum::routing::any(
                move |method: Method,
                      uri: Uri,
                      axum::extract::Path((b, k)): axum::extract::Path<(String, String)>,
                      headers: HeaderMap,
                      body: axum::body::Bytes| {
                    let f = on_object.clone();
                    async move {
                        f.record(&method, &uri);
                        let path = format!("{b}/{k}");
                        let is_copy =
                            method == Method::PUT && headers.contains_key("x-amz-copy-source");
                        let op = if is_copy { "COPY" } else { method.as_str() };
                        if let Some((status, body)) = f.enter(op, &path).await {
                            return (status, HeaderMap::new(), body);
                        }
                        let query = uri.query().unwrap_or("");
                        if query
                            .split('&')
                            .any(|q| q == "acl" || q.starts_with("acl="))
                        {
                            return object_acl(&f, &method);
                        }
                        let current = f.objects.lock().get(&path).cloned();
                        if method == Method::GET || method == Method::HEAD {
                            f.after_read(&path);
                        }
                        // Conditional writes (`If-None-Match: *`, `If-Match`)
                        // answer 412 like S3 when the condition does not hold.
                        let if_match = headers.get("if-match").and_then(|v| v.to_str().ok());
                        let if_none = headers.get("if-none-match").is_some();
                        let etag_now = current.as_ref().map(|o| o.etag.as_str());
                        if method == Method::PUT
                            && if_match.is_some()
                            && f.put_if_match_unsupported
                                .load(std::sync::atomic::Ordering::Relaxed)
                        {
                            return (StatusCode::NOT_IMPLEMENTED, HeaderMap::new(), Vec::new());
                        }
                        // S3 answers `If-Match` on a missing key with 404 NoSuchKey.
                        if method == Method::PUT && if_match.is_some() && current.is_none() && !f.rgw() {
                            return (
                                StatusCode::NOT_FOUND,
                                HeaderMap::new(),
                                b"<Error><Code>NoSuchKey</Code><Message>The specified key does not exist.</Message></Error>".to_vec(),
                            );
                        }
                        let failed = match method {
                            // RGW: the stored ETag without its quotes.
                            Method::PUT if f.rgw() => {
                                (if_none && current.is_some())
                                    || if_match.is_some_and(|m| {
                                        Some(m) != etag_now.map(|e| e.trim_matches('"'))
                                    })
                            }
                            Method::PUT => {
                                (if_none && current.is_some())
                                    || if_match.is_some_and(|m| Some(m) != etag_now)
                            }
                            Method::DELETE => {
                                !f.delete_if_match_ignored
                                    .load(std::sync::atomic::Ordering::Relaxed)
                                    && !f.rgw()
                                    && if_match.is_some_and(|m| Some(m) != etag_now)
                            }
                            _ => false,
                        };
                        if failed {
                            return (
                                StatusCode::PRECONDITION_FAILED,
                                HeaderMap::new(),
                                b"<Error><Code>PreconditionFailed</Code></Error>".to_vec(),
                            );
                        }
                        if let Some(source) = headers.get("x-amz-copy-source") {
                            if query.contains("uploadId") {
                                // UploadPartCopy is not modelled.
                                return (StatusCode::NOT_IMPLEMENTED, HeaderMap::new(), Vec::new());
                            }
                            return copy_object(&f, &path, source, &headers);
                        }
                        match method {
                            Method::PUT => {
                                // S3 stores the payload, not the aws-chunked
                                // framing the SDK streams a file upload in.
                                let body = if crate::api::aws_chunked::is_aws_chunked(&headers) {
                                    crate::api::aws_chunked::decode_aws_chunked(
                                        &body,
                                        crate::api::aws_chunked::get_decoded_content_length(
                                            &headers,
                                        ),
                                    )
                                    .expect("a well-formed aws-chunked body")
                                } else {
                                    body
                                };
                                if !path.contains("/.dg/") {
                                    f.bytes.lock().1 += body.len() as u64;
                                }
                                let etag = format!("\"{}\"", hex::encode(md5::Md5::digest(&body)));
                                let meta = headers
                                    .iter()
                                    .filter_map(|(k, v)| {
                                        Some((
                                            k.as_str().strip_prefix("x-amz-meta-")?.to_string(),
                                            v.to_str().ok()?.to_string(),
                                        ))
                                    })
                                    .collect();
                                f.objects.lock().insert(
                                    path,
                                    Stored {
                                        body: body.to_vec(),
                                        meta,
                                        etag: etag.clone(),
                                        modified: chrono::Utc::now().timestamp(),
                                    },
                                );
                                let mut h = HeaderMap::new();
                                h.insert("etag", etag.parse().unwrap());
                                let wait =
                                    f.answer_delay_ms.load(std::sync::atomic::Ordering::SeqCst);
                                if wait > 0 {
                                    tokio::time::sleep(std::time::Duration::from_millis(wait))
                                        .await;
                                }
                                if f.answer_fails.load(std::sync::atomic::Ordering::SeqCst) {
                                    return (
                                        StatusCode::INTERNAL_SERVER_ERROR,
                                        HeaderMap::new(),
                                        b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><Error>\
                                          <Code>InternalError</Code><Message>after commit</Message></Error>"
                                            .to_vec(),
                                    );
                                }
                                (StatusCode::OK, h, Vec::new())
                            }
                            Method::GET | Method::HEAD => match current {
                                Some(o) => {
                                    let mut h = object_headers(&o);
                                    if method == Method::HEAD {
                                        return (StatusCode::OK, h, Vec::new());
                                    }
                                    let range = headers
                                        .get("range")
                                        .and_then(|v| v.to_str().ok())
                                        .and_then(|v| v.strip_prefix("bytes="))
                                        .and_then(|v| v.split_once('-'));
                                    let Some((first, last)) = range else {
                                        if !path.contains("/.dg/") {
                                            f.bytes.lock().0 += o.body.len() as u64;
                                        }
                                        return (StatusCode::OK, h, o.body);
                                    };
                                    // `bytes=a-b` and `bytes=a-`, like S3: a
                                    // last byte past the end is clamped, a
                                    // first byte at or past it is 416.
                                    let len = o.body.len() as u64;
                                    let first: u64 = first.parse().unwrap_or(u64::MAX);
                                    let last: u64 = last.parse().unwrap_or(u64::MAX);
                                    if first >= len {
                                        return (
                                            StatusCode::RANGE_NOT_SATISFIABLE,
                                            HeaderMap::new(),
                                            b"<Error><Code>InvalidRange</Code></Error>".to_vec(),
                                        );
                                    }
                                    let last = last.min(len - 1);
                                    let part = o.body[first as usize..=last as usize].to_vec();
                                    if !path.contains("/.dg/") {
                                        f.bytes.lock().0 += part.len() as u64;
                                    }
                                    h.insert(
                                        "content-range",
                                        format!("bytes {first}-{last}/{len}").parse().unwrap(),
                                    );
                                    h.insert(
                                        "content-length",
                                        part.len().to_string().parse().unwrap(),
                                    );
                                    (StatusCode::PARTIAL_CONTENT, h, part)
                                }
                                None => (
                                    StatusCode::NOT_FOUND,
                                    HeaderMap::new(),
                                    b"<Error><Code>NoSuchKey</Code></Error>".to_vec(),
                                ),
                            },
                            Method::DELETE => {
                                let upload =
                                    query.split('&').find_map(|q| q.strip_prefix("uploadId="));
                                if let Some(id) = upload {
                                    f.uploads.lock().retain(|(_, i, _)| i != id);
                                    return (StatusCode::NO_CONTENT, HeaderMap::new(), Vec::new());
                                }
                                f.objects.lock().remove(&path);
                                (StatusCode::NO_CONTENT, HeaderMap::new(), Vec::new())
                            }
                            _ => (StatusCode::NOT_IMPLEMENTED, HeaderMap::new(), Vec::new()),
                        }
                    }
                },
            ),
        )
        .route(
            "/",
            axum::routing::get(move |method: Method, uri: Uri| {
                let f = on_root.clone();
                async move {
                    f.record(&method, &uri);
                    if let Some((status, body)) = f.enter("LIST_BUCKETS", "/").await {
                        return (status, String::from_utf8(body).unwrap());
                    }
                    let mut names = f.buckets.lock().clone();
                    for path in f.objects.lock().keys() {
                        if let Some((b, _)) = path.split_once('/') {
                            names.insert(b.to_string());
                        }
                    }
                    let buckets: String = names
                        .iter()
                        .map(|n| {
                            format!(
                                "<Bucket><Name>{}</Name>\
                                 <CreationDate>2025-01-01T00:00:00.000Z</CreationDate></Bucket>",
                                xml_escape(n)
                            )
                        })
                        .collect();
                    (
                        StatusCode::OK,
                        format!(
                            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
                             <ListAllMyBucketsResult><Owner><ID>fake</ID></Owner>\
                             <Buckets>{buckets}</Buckets></ListAllMyBucketsResult>"
                        ),
                    )
                }
            }),
        )
        .route("/{bucket}", axum::routing::any(on_bucket_handler.clone()))
        .route("/{bucket}/", axum::routing::any(on_bucket_handler))
        // S3 takes bodies of any size; axum's 2 MiB default refused a
        // streamed object PUT with 413.
        .layer(axum::extract::DefaultBodyLimit::disable())
        .layer(axum::middleware::from_fn(
            move |req: axum::extract::Request, next: axum::middleware::Next| {
                let f = on_chunked.clone();
                async move {
                    let chunked = req.method() == Method::GET
                        && f.chunked_gets.load(std::sync::atomic::Ordering::SeqCst);
                    let trickle = f.trickle.lock().clone().filter(|(text, _)| {
                        req.method() == Method::GET && req.uri().path().contains(text.as_str())
                    });
                    let resp = next.run(req).await;
                    let resp = match trickle {
                        Some((_, ms)) if resp.status().is_success() => {
                            let (mut parts, body) = resp.into_parts();
                            let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
                            parts
                                .headers
                                .insert(axum::http::header::CONTENT_LENGTH, bytes.len().into());
                            let pieces = futures::stream::unfold(0usize, move |at| {
                                let bytes = bytes.clone();
                                async move {
                                    if at >= bytes.len() {
                                        return None;
                                    }
                                    tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
                                    Some((
                                        Ok::<_, std::convert::Infallible>(bytes.slice(at..=at)),
                                        at + 1,
                                    ))
                                }
                            });
                            axum::response::Response::from_parts(
                                parts,
                                axum::body::Body::from_stream(pieces),
                            )
                        }
                        _ => resp,
                    };
                    let mut resp = resp;
                    // A backend whose clock differs from the test's own.
                    if let Some(unix) = *f.clock.lock() {
                        if let Ok(v) = http_date(unix).parse() {
                            resp.headers_mut().insert(axum::http::header::DATE, v);
                        }
                    }
                    if !chunked {
                        return resp;
                    }
                    let (mut parts, body) = resp.into_parts();
                    parts.headers.remove(axum::http::header::CONTENT_LENGTH);
                    let body = axum::body::Body::from_stream(body.into_data_stream());
                    axum::response::Response::from_parts(parts, body)
                }
            },
        ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), fake)
}

/// A fake S3 and an S3 backend on it (no retries, no SSRF guard).
pub(crate) async fn backend() -> (crate::storage::S3Backend, Arc<FakeS3>) {
    let (endpoint, fake) = start().await;
    let s3 = crate::storage::s3::test_support::for_test_endpoint(&endpoint);
    (s3, fake)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn put(endpoint: &str, key: &str) {
        reqwest::Client::new()
            .put(format!("{endpoint}/b/{key}"))
            .body("x")
            .send()
            .await
            .unwrap();
    }

    async fn list(endpoint: &str, query: &str) -> String {
        reqwest::Client::new()
            .get(format!("{endpoint}/b?list-type=2&{query}"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    }

    /// A listing pages at `max-keys`; the continuation token resumes it.
    #[tokio::test]
    async fn list_pages_at_max_keys() {
        let (endpoint, _fake) = start().await;
        for k in ["d/a", "d/b", "d/c", "d/sub/x", "d/sub/y", "d/z"] {
            put(&endpoint, k).await;
        }
        let page = list(&endpoint, "prefix=d%2F&delimiter=%2F&max-keys=2").await;
        assert!(page.contains("<IsTruncated>true</IsTruncated>"), "{page}");
        assert!(page.contains("<Key>d/a</Key>") && page.contains("<Key>d/b</Key>"));
        assert!(page.contains("<NextContinuationToken>d/b</NextContinuationToken>"));
        let page = list(
            &endpoint,
            "prefix=d%2F&delimiter=%2F&max-keys=2&continuation-token=d%2Fb",
        )
        .await;
        assert!(page.contains("<Key>d/c</Key>"), "{page}");
        assert!(page.contains("<Prefix>d/sub/</Prefix>"), "{page}");
        assert!(page.contains("<IsTruncated>true</IsTruncated>"), "{page}");
        let page = list(
            &endpoint,
            "prefix=d%2F&delimiter=%2F&max-keys=2&continuation-token=d%2Fsub%2Fy",
        )
        .await;
        assert!(page.contains("<Key>d/z</Key>"), "{page}");
        assert!(page.contains("<IsTruncated>false</IsTruncated>"), "{page}");
    }

    /// A fault rule answers the matching requests, then expires.
    #[tokio::test]
    async fn a_fault_answers_its_requests_then_expires() {
        let (endpoint, fake) = start().await;
        put(&endpoint, "k").await;
        fake.fail("HEAD", "b/k", 503, "SlowDown", 1);
        let c = reqwest::Client::new();
        let first = c.head(format!("{endpoint}/b/k")).send().await.unwrap();
        assert_eq!(first.status(), 503);
        let second = c.head(format!("{endpoint}/b/k")).send().await.unwrap();
        assert_eq!(second.status(), 200);
        fake.fail("HEAD", "b/k", 500, "InternalError", u32::MAX);
        for _ in 0..3 {
            let r = c.head(format!("{endpoint}/b/k")).send().await.unwrap();
            assert_eq!(r.status(), 500);
        }
        fake.clear_faults();
        let r = c.head(format!("{endpoint}/b/k")).send().await.unwrap();
        assert_eq!(r.status(), 200);
    }

    /// ListBuckets names the created buckets and the buckets of objects.
    #[tokio::test]
    async fn list_buckets_names_known_buckets() {
        let (endpoint, _fake) = start().await;
        reqwest::Client::new()
            .put(format!("{endpoint}/empty"))
            .send()
            .await
            .unwrap();
        put(&endpoint, "k").await;
        let body = reqwest::get(format!("{endpoint}/"))
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(
            body.contains("<Name>empty</Name>") && body.contains("<Name>b</Name>"),
            "{body}"
        );
    }

    /// A test that drops a request to a FakeS3 midway (the test sets the
    /// fake up, `fake.`, before its timeout) drops it at a request
    /// ([`FakeS3::cut_at`]), not at an instant: a sub-second
    /// `tokio::time::timeout` assumed how far the request got, and on a
    /// loaded host it got less far (the reclaim-check test failed with the
    /// object still present). A bound that only has to tell "never" from
    /// "eventually" takes a second or more.
    #[test]
    fn fake_s3_tests_cut_requests_at_a_request() {
        use crate::source_scan::{out_of_line_test_modules, rel, rust_files, test_module_lines};
        let files = rust_files("src");
        let whole_test_files = out_of_line_test_modules(&files);
        let mut found = Vec::new();
        for file in &files {
            let text = std::fs::read_to_string(file).unwrap();
            let lines: Vec<(usize, &str)> = if whole_test_files.contains(file) {
                text.lines().enumerate().map(|(i, l)| (i + 1, l)).collect()
            } else {
                test_module_lines(&text)
            };
            for (i, (n, line)) in lines.iter().enumerate() {
                if !line.contains("time::timeout(") {
                    continue;
                }
                // Only a test whose requests go to a FakeS3.
                let start = lines[..i]
                    .iter()
                    .rposition(|(_, l)| l.contains("fn "))
                    .unwrap_or(0);
                if !lines[start..i].iter().any(|(_, l)| l.contains("fake.")) {
                    continue;
                }
                let call: String = lines[i..(i + 4).min(lines.len())]
                    .iter()
                    .map(|(_, l)| *l)
                    .collect();
                let short = call
                    .split("from_millis(")
                    .skip(1)
                    .filter_map(|rest| rest.split(')').next())
                    .any(|ms| {
                        ms.replace('_', "")
                            .parse::<u64>()
                            .is_ok_and(|ms| ms < 1_000)
                    });
                if short {
                    found.push(format!("{}:{n}", rel(file)));
                }
            }
        }
        assert!(
            found.is_empty(),
            "a sub-second timeout in a FakeS3 test: cut with FakeS3::cut_at, or bound \
             with a second or more: {found:#?}"
        );
    }
}
