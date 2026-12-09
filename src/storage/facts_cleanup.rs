// SPDX-License-Identifier: BUSL-1.1

//! Background upkeep of the S3 listing facts (`storage::listing_facts`): the
//! facts writes of stored objects, and the requests that remove the entries
//! of deleted objects.
//!
//! A PUT does not write its facts object in its own request path (storage-8):
//! it queues the write, and the write task below sends it. Until then a LIST
//! reports the stored size. The entries of an overwritten object are left to
//! the facts GC (`gc_bucket`), which deletes every entry that does not
//! describe the live object.
//!
//! A delete does not clean up in its own request path either. It queues the stored
//! key, and one cleanup task per backend drains the queue in batches: it
//! reads each directory's facts range ONCE and deletes the matching entries
//! with batched `DeleteObjects` requests. A 1000-key `DeleteObjects` from a
//! client (or a lifecycle, replication or admin bulk delete, which delete key
//! by key) then costs a few requests, not 1000 LISTs. Cleanup is best effort
//! by design: an entry that is left behind never matches a later object.
//! The cleanup task is not the write task, so a long cleanup never delays
//! a facts write.
//!
//! Both queues are bounded ([`QUEUE_CAP`] items each, F58 of epic #143):
//! they were unbounded, so a backend that stalled the tasks let every PUT
//! and delete of the node grow them without a limit. A full queue drops the
//! new item, counts it in `deltaglider_listing_facts_queue_dropped_total`
//! (label `queue`: `write` or `cleanup`) and logs a warning (the first drop
//! and every 10,000th). Both kinds of work are best effort already: a
//! dropped cleanup leaves entries that never match a later object and that
//! the facts GC removes. A dropped write is repaired at once: its caller
//! keeps the facts key (`list_size_cache::mark_unwritten`), and the next LIST
//! of the object offers the write again, so the repair needs no healer HEAD
//! (which the one-hour `tried` mark of the healer would hold back) and no
//! free slot at the time of the drop. Until then another node, or this one
//! after a restart, lists the stored size.

use futures::StreamExt;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aws_sdk_s3::types::{Delete, ObjectIdentifier};
use aws_sdk_s3::Client;
use tokio::sync::mpsc;
use tracing::{debug, warn};

use super::listing_facts::{self, CleanupRead};
#[cfg(test)]
use super::s3::NativeEncryptionConfig;
use super::s3::{put_facts_object, NativeEncryptionPolicy, LISTING_FACTS_REQUESTS};

/// How long the task waits for more deletes before it flushes a batch.
const DEBOUNCE: Duration = Duration::from_millis(200);
/// Most stored keys in one flush.
const MAX_BATCH: usize = 10_000;
/// `DeleteObjects` takes at most 1000 keys.
const DELETE_CHUNK: usize = 1000;
/// Most items each queue holds (facts writes; deleted keys): ten flushes of
/// [`MAX_BATCH`], a few tens of MB at most. See the module notes for what a
/// full queue does.
const QUEUE_CAP: usize = 100_000;
/// A full queue logs its first drop and every this many after it.
const DROP_LOG_EVERY: u64 = 10_000;
/// Facts objects that one drain batch writes at once.
const FACTS_WRITE_CONCURRENCY: usize = 32;

/// A facts key with the backend's `LastModified` as `(secs, nanos)`.
type Listed = (String, Option<(i64, u32)>);

fn listed_of(o: &aws_sdk_s3::types::Object) -> Option<Listed> {
    Some((
        o.key()?.to_string(),
        o.last_modified().map(|t| (t.secs(), t.subsec_nanos())),
    ))
}

/// Delete facts keys, in `DeleteObjects` batches; one key at a time where
/// the backend refuses the batch request.
pub(super) async fn delete_facts_keys(client: &Client, bucket: &str, keys: Vec<String>) {
    for chunk in keys.chunks(DELETE_CHUNK) {
        let ids: Vec<ObjectIdentifier> = chunk
            .iter()
            .filter_map(|k| ObjectIdentifier::builder().key(k).build().ok())
            .collect();
        let Ok(delete) = Delete::builder().set_objects(Some(ids)).quiet(true).build() else {
            continue;
        };
        LISTING_FACTS_REQUESTS.with_label_values(&["delete"]).inc();
        let batched = client
            .delete_objects()
            .bucket(bucket)
            .delete(delete)
            .send()
            .await;
        if let Err(e) = batched {
            debug!("batched facts delete on {bucket} refused, deleting per key: {e:?}");
            for key in chunk {
                LISTING_FACTS_REQUESTS.with_label_values(&["delete"]).inc();
                if let Err(e) = client.delete_object().bucket(bucket).key(key).send().await {
                    debug!("stale listing facts {bucket}/{key} not deleted: {e:?}");
                }
            }
        }
    }
}

/// Every facts entry of one stored key (one prefix LIST).
async fn entries_of(client: &Client, bucket: &str, stored_key: &str) -> Vec<Listed> {
    let prefix = format!("{}!!", listing_facts::stored_prefix(stored_key));
    LISTING_FACTS_REQUESTS.with_label_values(&["list"]).inc();
    match client
        .list_objects_v2()
        .bucket(bucket)
        .prefix(&prefix)
        .max_keys(100)
        .send()
        .await
    {
        Ok(r) => r.contents().iter().filter_map(listed_of).collect(),
        Err(e) => {
            debug!("listing facts of {bucket}/{stored_key} not read: {e:?}");
            Vec::new()
        }
    }
}

/// The stored object at a deleted key when the flush runs.
#[derive(Debug, Clone, PartialEq, Eq)]
enum LiveNow {
    /// Not read (no entry needs it, or the HEAD failed): keep what is unsure.
    Unknown,
    Gone,
    /// Written again (by any node): `(stored ETag, stored size)`.
    Is(String, u64),
}

/// The entries to delete for one deleted stored key. A key that was written
/// again after its delete was queued keeps its newest entry. With the
/// server time of the delete (`deleted_at`, the `Date` of its response), an
/// entry the server stored BEFORE that second goes. An entry of that second
/// or later may be a peer's write after the delete (another node, so no
/// local rewrite mark): it goes only when it does not describe the object
/// that is there now (`live`).
fn doomed(
    entries: &[Listed],
    rewritten: bool,
    deleted_at: Option<i64>,
    live: &LiveNow,
) -> Vec<String> {
    let newest = entries.iter().filter_map(|(_, t)| *t).max();
    entries
        .iter()
        .filter(|(_, t)| !(rewritten && t.is_some() && *t == newest))
        .filter(|(k, t)| match (deleted_at, t) {
            (Some(at), Some((secs, _))) if *secs >= at => match live {
                LiveNow::Unknown => false,
                LiveNow::Gone => true,
                LiveNow::Is(etag, size) => listing_facts::parse_marker(k).is_none_or(|m| {
                    let (_, stored_etag, stored_size) = m.stored();
                    stored_etag != etag.trim_matches('"') || stored_size != *size
                }),
            },
            _ => true,
        })
        .map(|(k, _)| k.clone())
        .collect()
}

/// Does any entry of this key need the live object to decide?
fn needs_live(entries: &[Listed], deleted_at: Option<i64>) -> bool {
    deleted_at.is_some_and(|at| entries.iter().any(|(_, t)| t.is_some_and(|(s, _)| s >= at)))
}

/// HEAD the stored key once.
async fn live_now(client: &Client, bucket: &str, stored_key: &str) -> LiveNow {
    super::s3::BACKEND_HEAD_REQUESTS.inc();
    match client
        .head_object()
        .bucket(bucket)
        .key(stored_key)
        .send()
        .await
    {
        Ok(h) => LiveNow::Is(
            h.e_tag().unwrap_or_default().to_string(),
            h.content_length().unwrap_or(0).max(0) as u64,
        ),
        Err(e)
            if crate::config_db_sync::is_object_absent(
                &crate::coordination::cas::sdk_error_signal(&e),
            ) =>
        {
            LiveNow::Gone
        }
        Err(_) => LiveNow::Unknown,
    }
}

/// One flush: the facts of every queued stored key of one bucket.
async fn flush_bucket(
    client: &Client,
    bucket: &str,
    deleted: HashMap<String, Option<i64>>,
    rewritten: &HashSet<String>,
) {
    let stored_keys: Vec<String> = deleted.keys().cloned().collect();
    let mut by_key: HashMap<String, Vec<Listed>> = HashMap::new();
    let mut per_key: Vec<String> = Vec::new();
    for read in listing_facts::plan_cleanup(stored_keys) {
        match read {
            CleanupRead::PerKey(keys) => per_key.extend(keys),
            CleanupRead::Range { scan, keys, pages } => {
                let wanted: HashSet<&str> = keys.iter().map(String::as_str).collect();
                let mut token: Option<String> = None;
                let mut done = false;
                for _ in 0..pages {
                    let mut request = client
                        .list_objects_v2()
                        .bucket(bucket)
                        .prefix(&scan.prefix)
                        .set_delimiter(scan.delimiter.map(String::from));
                    request = match &token {
                        Some(t) => request.continuation_token(t),
                        None => request.start_after(&scan.start_after),
                    };
                    LISTING_FACTS_REQUESTS.with_label_values(&["list"]).inc();
                    let Ok(resp) = request.send().await else {
                        break;
                    };
                    for o in resp.contents() {
                        let Some(listed) = listed_of(o) else { continue };
                        if scan.is_past(&listed.0) {
                            done = true;
                            break;
                        }
                        if let Some(m) = listing_facts::parse_marker(&listed.0) {
                            if wanted.contains(m.stored_key()) {
                                by_key
                                    .entry(m.stored_key().to_string())
                                    .or_default()
                                    .push(listed);
                            }
                        }
                    }
                    match resp.next_continuation_token() {
                        Some(t) if !done && resp.is_truncated().unwrap_or(false) => {
                            token = Some(t.to_string())
                        }
                        _ => {
                            done = true;
                            break;
                        }
                    }
                }
                if !done {
                    // Page budget spent (many foreign entries in between):
                    // the rest per key, never unbounded.
                    per_key.extend(keys.into_iter().filter(|k| !by_key.contains_key(k)));
                }
            }
        }
    }
    for k in per_key {
        let entries = entries_of(client, bucket, &k).await;
        by_key.insert(k, entries);
    }
    let mut delete = Vec::new();
    for (k, entries) in by_key {
        let at = deleted.get(&k).copied().flatten();
        let live = if needs_live(&entries, at) {
            live_now(client, bucket, &k).await
        } else {
            LiveNow::Unknown
        };
        delete.extend(doomed(&entries, rewritten.contains(&k), at, &live));
    }
    if !delete.is_empty() {
        delete_facts_keys(client, bucket, delete).await;
    }
}

/// Queued `(bucket, stored key)` pairs, and those of them that were written
/// again while their delete cleanup was queued.
#[derive(Default)]
struct QueueState {
    pending: HashSet<(String, String)>,
    rewritten: HashSet<(String, String)>,
}

type Rewritten = Arc<Mutex<QueueState>>;

/// A deleted stored key: `(bucket, stored key, server time of the delete)`.
type Deleted = (String, String, Option<i64>);

/// A facts write: `(bucket, facts object key, stored key it describes)`.
type Write = (String, String, String);

/// Facts writes that are queued or in flight, per bucket and per stored key.
/// DeleteBucket waits until its bucket has none ([`FactsCleanupQueue::settle`]):
/// a write that lands after the facts purge makes S3 answer BucketNotEmpty,
/// and on a single-disk MinIO it brings the deleted bucket back. A delete
/// cleanup waits for the writes of its own keys ([`Outstanding::wait_for_keys`]):
/// it cannot remove an entry that has not landed yet.
#[derive(Default)]
struct Outstanding {
    per_bucket: Mutex<HashMap<String, usize>>,
    per_key: Mutex<HashMap<(String, String), usize>>,
    changed: tokio::sync::Notify,
}

/// One write less in `counts` for `key`.
fn count_down<K: std::hash::Hash + Eq>(counts: &mut HashMap<K, usize>, key: &K) {
    if let Some(c) = counts.get_mut(key) {
        *c = c.saturating_sub(1);
        if *c == 0 {
            counts.remove(key);
        }
    }
}

impl Outstanding {
    fn add(&self, bucket: &str, stored_key: &str) {
        if let Ok(mut m) = self.per_bucket.lock() {
            *m.entry(bucket.to_string()).or_default() += 1;
        }
        if let Ok(mut m) = self.per_key.lock() {
            *m.entry((bucket.to_string(), stored_key.to_string()))
                .or_default() += 1;
        }
    }

    /// These writes ended (landed, failed or were never queued).
    fn done<'a>(&self, writes: impl IntoIterator<Item = (&'a str, &'a str)>) {
        let writes: Vec<(&str, &str)> = writes.into_iter().collect();
        if let Ok(mut m) = self.per_bucket.lock() {
            for (bucket, _) in &writes {
                count_down(&mut m, &bucket.to_string());
            }
        }
        if let Ok(mut m) = self.per_key.lock() {
            for (bucket, key) in &writes {
                count_down(&mut m, &(bucket.to_string(), key.to_string()));
            }
        }
        self.changed.notify_waiters();
    }

    fn pending(&self, bucket: &str) -> bool {
        self.per_bucket
            .lock()
            .map(|m| m.contains_key(bucket))
            .unwrap_or(false)
    }

    fn any_pending_of(&self, keys: &[(String, String)]) -> bool {
        self.per_key
            .lock()
            .map(|m| keys.iter().any(|k| m.contains_key(k)))
            .unwrap_or(false)
    }

    /// Wait until no facts write of `keys` (`(bucket, stored key)`) is queued
    /// or in flight, at most [`SETTLE_TIMEOUT`]. A write that is queued
    /// before its object's delete lands before the cleanup lists the entry;
    /// else the cleanup lists too early and the entry stays until the GC.
    async fn wait_for_keys(&self, keys: &[(String, String)]) {
        let deadline = tokio::time::Instant::now() + SETTLE_TIMEOUT;
        loop {
            let changed = self.changed.notified();
            if !self.any_pending_of(keys) {
                return;
            }
            if tokio::time::timeout_at(deadline, changed).await.is_err() {
                warn!("delete cleanup: facts writes still pending after {SETTLE_TIMEOUT:?}");
                return;
            }
        }
    }
}

/// Longest wait of [`FactsCleanupQueue::settle`]: a stuck backend must not
/// hold a DeleteBucket forever (the delete then reports what S3 answers).
const SETTLE_TIMEOUT: Duration = Duration::from_secs(30);

/// Queue of facts writes, and of deleted stored keys whose facts the
/// background task removes.
///
/// Two tasks, one per kind of work. The delete cleanup of a large batch
/// on a slow backend reads for minutes; when one task did both, every facts
/// write queued meanwhile waited for it (prod, v2.0.9: a lifecycle run that
/// deleted thousands of keys, and zero facts written in 30 minutes).
pub(super) struct FactsCleanupQueue {
    writer: FactsWriter,
    deleted: mpsc::Sender<Deleted>,
    cleanup_dropped: Arc<std::sync::atomic::AtomicU64>,
    /// The GC task never ends on its own: the queue owns it and aborts it
    /// on drop, else every engine rebuild leaked one with the old client.
    gc: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for FactsCleanupQueue {
    fn drop(&mut self) {
        if let Some(gc) = self.gc.take() {
            gc.abort();
        }
    }
}

impl FactsCleanupQueue {
    /// Start the write and cleanup tasks. Needs a tokio runtime (the S3
    /// backend is built in one). The cleanup task ends when the queue is
    /// dropped, the write task when the queue and every writer are, each
    /// after a last batch.
    pub(super) fn start(client: Client, native: NativeEncryptionPolicy) -> Self {
        Self::start_with_capacity(client, native, QUEUE_CAP)
    }

    /// [`Self::start`] with queues of `cap` items each.
    pub(in crate::storage) fn start_with_capacity(
        client: Client,
        native: NativeEncryptionPolicy,
        cap: usize,
    ) -> Self {
        let (tx, rx) = mpsc::channel(cap);
        let (deleted, deleted_rx) = mpsc::channel(cap);
        let rewritten: Rewritten = Default::default();
        let outstanding: Arc<Outstanding> = Default::default();
        tokio::spawn(write_drain(client.clone(), native, rx, outstanding.clone()));
        tokio::spawn(cleanup_drain(
            client.clone(),
            deleted_rx,
            rewritten.clone(),
            outstanding.clone(),
        ));
        let gc = gc_enabled().then(|| tokio::spawn(gc_loop(client)));
        Self {
            writer: FactsWriter {
                tx,
                rewritten,
                outstanding,
                dropped: Default::default(),
            },
            deleted,
            cleanup_dropped: Default::default(),
            gc,
        }
    }

    /// A handle that queues facts writes, for a task that outlives a
    /// borrow of the backend (the facts healer).
    pub(super) fn writer(&self) -> FactsWriter {
        self.writer.clone()
    }

    /// The object `stored_key` is gone (deleted at `deleted_at` on the
    /// server clock, when known): drop its facts soon.
    pub(super) fn enqueue(&self, bucket: &str, stored_key: &str, deleted_at: Option<i64>) {
        let pair = (bucket.to_string(), stored_key.to_string());
        let mut marked = false;
        if let Ok(mut st) = self.writer.rewritten.lock() {
            st.rewritten.remove(&pair);
            marked = st.pending.insert(pair.clone());
        }
        let item = (pair.0.clone(), pair.1.clone(), deleted_at);
        if !offer(&self.deleted, item, "cleanup", &self.cleanup_dropped) {
            // Not queued: this call's pending mark goes (a mark of an
            // earlier queued delete of the key stays).
            if marked {
                if let Ok(mut st) = self.writer.rewritten.lock() {
                    st.pending.remove(&pair);
                }
            }
            debug!("facts cleanup not queued; {bucket}/{stored_key} keeps its entries");
        }
    }

    /// Items each queue dropped because it was full: `(write, cleanup)`.
    #[cfg(test)]
    fn dropped(&self) -> (u64, u64) {
        use std::sync::atomic::Ordering::Relaxed;
        (
            self.writer.dropped.load(Relaxed),
            self.cleanup_dropped.load(Relaxed),
        )
    }

    /// `stored_key` was written again, with the facts object `facts_key`:
    /// write it in the background, and a queued delete cleanup of the key
    /// keeps its newest entry. `false`: not queued, see [`FactsWriter::write`].
    #[must_use = "a refused facts write must be kept: list_size_cache::mark_unwritten"]
    pub(super) fn write(&self, bucket: &str, stored_key: &str, facts_key: String) -> bool {
        self.writer.write(bucket, stored_key, facts_key)
    }

    /// Wait until no facts write of `bucket` is queued or in flight (at most
    /// [`SETTLE_TIMEOUT`]). DeleteBucket calls it before it purges the facts.
    pub(super) async fn settle(&self, bucket: &str) {
        let outstanding = &self.writer.outstanding;
        let deadline = tokio::time::Instant::now() + SETTLE_TIMEOUT;
        loop {
            let changed = outstanding.changed.notified();
            if !outstanding.pending(bucket) {
                return;
            }
            if tokio::time::timeout_at(deadline, changed).await.is_err() {
                warn!("DeleteBucket {bucket}: facts writes still pending after {SETTLE_TIMEOUT:?}");
                return;
            }
        }
    }
}

/// The write side of a [`FactsCleanupQueue`]. The write task ends when the
/// queue and every writer are dropped.
#[derive(Clone)]
pub(super) struct FactsWriter {
    tx: mpsc::Sender<Write>,
    rewritten: Rewritten,
    outstanding: Arc<Outstanding>,
    dropped: Arc<std::sync::atomic::AtomicU64>,
}

/// Queue `item` without waiting (the callers are request paths). `false`
/// when it was not queued: the queue is closed, or full — then the drop is
/// counted in `dropped` and the metric, and logged (first, then every
/// [`DROP_LOG_EVERY`]).
fn offer<T>(
    tx: &mpsc::Sender<T>,
    item: T,
    queue: &'static str,
    dropped: &std::sync::atomic::AtomicU64,
) -> bool {
    match tx.try_send(item) {
        Ok(()) => true,
        Err(mpsc::error::TrySendError::Closed(_)) => false,
        Err(mpsc::error::TrySendError::Full(_)) => {
            let n = dropped.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            super::s3::LISTING_FACTS_QUEUE_DROPPED
                .with_label_values(&[queue])
                .inc();
            if n == 1 || n.is_multiple_of(DROP_LOG_EVERY) {
                warn!(
                    "listing facts {queue} queue full ({} items): {n} items dropped so far; \
                     the backend is slow or unreachable (best effort: LISTs report stored \
                     sizes, the facts GC removes stale entries)",
                    tx.max_capacity()
                );
            }
            false
        }
    }
}

impl FactsWriter {
    /// See [`FactsCleanupQueue::write`]. The write does not wait for a
    /// cleanup. A cleanup waits for the writes of its keys instead
    /// ([`Outstanding::wait_for_keys`]), so it lists the entry of a write that
    /// was queued before the delete; the rewrite mark keeps the newest entry
    /// of a write that was queued after it.
    ///
    /// `false` when the write was not queued (the queue is full or closed):
    /// the caller keeps the facts key for a later offer
    /// (`list_size_cache::mark_unwritten`), so the repair does not wait for
    /// a LIST to find a miss.
    #[must_use = "a refused facts write must be kept: list_size_cache::mark_unwritten"]
    pub(super) fn write(&self, bucket: &str, stored_key: &str, facts_key: String) -> bool {
        if let Ok(mut st) = self.rewritten.lock() {
            let pair = (bucket.to_string(), stored_key.to_string());
            if st.pending.contains(&pair) {
                st.rewritten.insert(pair);
            }
        }
        self.outstanding.add(bucket, stored_key);
        if !offer(
            &self.tx,
            (bucket.to_string(), facts_key, stored_key.to_string()),
            "write",
            &self.dropped,
        ) {
            self.outstanding.done([(bucket, stored_key)]);
            debug!("facts write not queued; {bucket}/{stored_key} lists its stored size");
            return false;
        }
        true
    }
}

/// The next batch of a queue: the first item (waiting for it), then what
/// arrives within [`DEBOUNCE`] of the previous one, up to [`MAX_BATCH`].
/// `None` when the queue is closed and empty.
async fn next_batch<T>(rx: &mut mpsc::Receiver<T>) -> Option<Vec<T>> {
    let mut batch = vec![rx.recv().await?];
    while batch.len() < MAX_BATCH {
        match rx.try_recv() {
            Ok(x) => batch.push(x),
            Err(mpsc::error::TryRecvError::Disconnected) => break,
            Err(mpsc::error::TryRecvError::Empty) => {
                match tokio::time::timeout(DEBOUNCE, rx.recv()).await {
                    Ok(Some(x)) => batch.push(x),
                    _ => break,
                }
            }
        }
    }
    Some(batch)
}

/// Send the queued facts writes.
async fn write_drain(
    client: Client,
    native: NativeEncryptionPolicy,
    mut rx: mpsc::Receiver<Write>,
    outstanding: Arc<Outstanding>,
) {
    while let Some(batch) = next_batch(&mut rx).await {
        let queued: Vec<(String, String)> = batch
            .iter()
            .map(|(bucket, _, stored)| (bucket.clone(), stored.clone()))
            .collect();
        // Concurrently, one write per key: one task serves every client, so
        // a sequential loop capped the facts rate at one S3 round-trip each.
        let writes: HashSet<Write> = last_token_per_key(batch).into_iter().collect();
        futures::stream::iter(writes)
            .for_each_concurrent(FACTS_WRITE_CONCURRENCY, |(bucket, facts_key, _)| {
                let (client, native) = (&client, &native);
                async move {
                    // The bucket's own SSE mode (issue #116).
                    let native = native.for_bucket(&bucket);
                    if let Err(e) = put_facts_object(client, &native, &bucket, &facts_key).await {
                        warn!("listing facts {bucket}/{facts_key} not written: {e}");
                    } else if let Some(t) = listing_facts::parse_token_key(&facts_key) {
                        drop_other_tokens(client, &bucket, &t.stored_key, &facts_key).await;
                    }
                }
            })
            .await;
        outstanding.done(queued.iter().map(|(b, k)| (b.as_str(), k.as_str())));
    }
}

/// Of the token writes of one batch, only the last per stored key: two
/// concurrent writes of one key would each delete the other's marker.
/// Facts writes pass unchanged.
fn last_token_per_key(batch: Vec<Write>) -> Vec<Write> {
    let mut last: HashMap<(String, String), usize> = HashMap::new();
    for (i, (bucket, key, _)) in batch.iter().enumerate() {
        if let Some(t) = listing_facts::parse_token_key(key) {
            last.insert((bucket.clone(), t.stored_key), i);
        }
    }
    batch
        .into_iter()
        .enumerate()
        .filter(|(i, (bucket, key, _))| {
            listing_facts::parse_token_key(key)
                .is_none_or(|t| last.get(&(bucket.clone(), t.stored_key)) == Some(i))
        })
        .map(|(_, w)| w)
        .collect()
}

/// A new listing token replaces the older `!!2` markers of its stored key
/// (one prefix LIST; a DELETE only when there are others). Without this, a
/// re-sealed object with the same stored ETag and size would carry two
/// tokens that disagree, and so none. Best effort: a marker left behind
/// makes a LIST fall back to a HEAD, never shows a wrong size.
async fn drop_other_tokens(client: &Client, bucket: &str, stored_key: &str, keep: &str) {
    let prefix = listing_facts::token_prefix(stored_key);
    LISTING_FACTS_REQUESTS.with_label_values(&["list"]).inc();
    let others: Vec<String> = match client
        .list_objects_v2()
        .bucket(bucket)
        .prefix(&prefix)
        .max_keys(100)
        .send()
        .await
    {
        Ok(r) => r
            .contents()
            .iter()
            .filter_map(|o| o.key())
            .filter(|k| *k != keep)
            .map(str::to_string)
            .collect(),
        Err(e) => {
            debug!("listing tokens of {bucket}/{stored_key} not read: {e:?}");
            return;
        }
    };
    if !others.is_empty() {
        delete_facts_keys(client, bucket, others).await;
    }
}

/// Remove the facts of the queued deleted stored keys.
async fn cleanup_drain(
    client: Client,
    mut rx: mpsc::Receiver<Deleted>,
    rewritten: Rewritten,
    outstanding: Arc<Outstanding>,
) {
    while let Some(batch) = next_batch(&mut rx).await {
        // Before the rewrite marks are read: a write that lands during the
        // wait is a rewrite of the key, and its mark must count.
        let keys: Vec<(String, String)> = batch
            .iter()
            .map(|(b, k, _)| (b.clone(), k.clone()))
            .collect();
        outstanding.wait_for_keys(&keys).await;
        // A rewrite marked after this point is not seen by the flush: if
        // its new entry lands before the flush lists, it can be deleted,
        // which only makes a LIST report the stored size until a HEAD
        // backfills it.
        let rewritten_now: HashSet<(String, String)> = match rewritten.lock() {
            Ok(mut st) => batch
                .iter()
                .map(|(b, k, _)| (b.clone(), k.clone()))
                .filter(|p| {
                    st.pending.remove(p);
                    st.rewritten.remove(p)
                })
                .collect(),
            Err(_) => HashSet::new(),
        };
        let mut by_bucket: HashMap<String, HashMap<String, Option<i64>>> = HashMap::new();
        for (bucket, key, at) in batch {
            // The same key deleted twice: the later delete rules.
            let slot = by_bucket
                .entry(bucket)
                .or_default()
                .entry(key)
                .or_insert(at);
            *slot = (*slot).max(at);
        }
        for (bucket, keys) in by_bucket {
            let rw: HashSet<String> = rewritten_now
                .iter()
                .filter(|(b, _)| *b == bucket)
                .map(|(_, k)| k.clone())
                .collect();
            flush_bucket(&client, &bucket, keys, &rw).await;
        }
    }
}

/// How often the garbage collection runs, and how much of each bucket's
/// facts namespace one run reads (it resumes there next time).
const GC_INTERVAL: Duration = Duration::from_secs(6 * 3600);
const GC_FACTS_PAGES_PER_RUN: usize = 20;
/// Object-listing pages that may verify one facts page.
const GC_VERIFY_PAGES: usize = 5;
/// An entry younger than this is never collected (its PUT may be in flight).
const GC_GRACE_SECS: i64 = 3600;
/// `false` turns the garbage collection off (default on).
pub(super) const GC_ENV: &str = "DGP_LISTING_FACTS_GC";

/// `DGP_LISTING_FACTS_GC` (default true).
pub(crate) fn gc_enabled() -> bool {
    crate::config::env_bool(GC_ENV, true)
}

/// Periodic garbage collection of facts entries whose object is gone
/// (`listing_facts::gc_doomed`). Every node runs it; deletes are idempotent,
/// and the grace keeps a fresh entry of any node.
async fn gc_loop(client: Client) {
    let mut cursors: HashMap<String, String> = HashMap::new();
    let mut tick = tokio::time::interval(GC_INTERVAL);
    tick.tick().await; // not at boot
    loop {
        tick.tick().await;
        let Ok(resp) = client.list_buckets().send().await else {
            continue;
        };
        for bucket in resp.buckets().iter().filter_map(|b| b.name()) {
            let from = cursors.remove(bucket);
            let now = chrono::Utc::now().timestamp();
            if let Some(next) = gc_bucket(
                &client,
                bucket,
                from,
                now,
                GC_FACTS_PAGES_PER_RUN,
                GC_GRACE_SECS,
            )
            .await
            {
                cursors.insert(bucket.to_string(), next);
            }
        }
    }
}

/// One GC pass over at most `pages` facts pages of `bucket`, from `from`
/// (a facts key). Returns where the next pass resumes, `None` at the end.
pub(super) async fn gc_bucket(
    client: &Client,
    bucket: &str,
    from: Option<String>,
    now: i64,
    pages: usize,
    grace_secs: i64,
) -> Option<String> {
    let mut cursor = from;
    for _ in 0..pages {
        LISTING_FACTS_REQUESTS.with_label_values(&["list"]).inc();
        let resp = client
            .list_objects_v2()
            .bucket(bucket)
            .prefix(listing_facts::FACTS_ROOT)
            .set_start_after(cursor.clone())
            .send()
            .await
            .ok()?;
        let candidates: Vec<listing_facts::GcCandidate> = resp
            .contents()
            .iter()
            .filter_map(listed_of)
            .map(|(key, t)| listing_facts::GcCandidate {
                entry: listing_facts::parse_marker(&key),
                modified: t.map(|(secs, _)| secs),
                key,
            })
            .collect();
        let last_key = candidates.last()?.key.clone();
        let stored: Vec<&str> = candidates
            .iter()
            .filter_map(|c| c.entry.as_ref().map(listing_facts::Marker::stored_key))
            .collect();
        if let (Some(first), Some(last)) = (stored.iter().min(), stored.iter().max()) {
            let (live, through) = live_objects(client, bucket, first, last).await;
            let doomed =
                listing_facts::gc_doomed(&candidates, &live, through.as_deref(), now, grace_secs);
            if !doomed.is_empty() {
                debug!(
                    "facts GC on {bucket}: {} entries of gone objects",
                    doomed.len()
                );
                delete_facts_keys(client, bucket, doomed).await;
            }
        }
        if !resp.is_truncated().unwrap_or(false) {
            return None;
        }
        cursor = Some(last_key);
    }
    cursor
}

/// The stored objects from `first` to `last` (key -> (ETag, size)), and
/// the key the listing is complete through (`None`: nothing verified).
async fn live_objects(
    client: &Client,
    bucket: &str,
    first: &str,
    last: &str,
) -> (HashMap<String, (String, u64)>, Option<String>) {
    let mut live = HashMap::new();
    let mut token: Option<String> = None;
    let mut read_through: Option<String> = None;
    let mut start_after = listing_facts::start_before(first);
    for _ in 0..GC_VERIFY_PAGES {
        let mut request = client.list_objects_v2().bucket(bucket);
        request = match token.take() {
            Some(t) => request.continuation_token(t),
            None => request.start_after(&start_after),
        };
        let Ok(resp) = request.send().await else {
            return (live, None);
        };
        for o in resp.contents() {
            let Some(k) = o.key() else { continue };
            if k > last {
                return (live, Some(last.to_string()));
            }
            live.insert(
                k.to_string(),
                (
                    o.e_tag().unwrap_or_default().to_string(),
                    o.size().unwrap_or(0).max(0) as u64,
                ),
            );
            read_through = Some(k.to_string());
        }
        match resp.next_continuation_token() {
            Some(t) if resp.is_truncated().unwrap_or(false) => {
                // A page that ends in the facts namespace jumps past it.
                let page_last = resp.contents().last().and_then(|o| o.key());
                match page_last.and_then(listing_facts::skip_past_facts) {
                    Some(past) => start_after = past.to_string(),
                    None => token = Some(t.to_string()),
                }
            }
            // The bucket ends here: everything up to `last` is read.
            _ => return (live, Some(last.to_string())),
        }
    }
    // Page budget spent below `last`: only what was read is verified.
    (live, read_through)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// storage-3: an engine rebuild drops the S3 backend and its queue. The
    /// GC task must end with it, or every rebuild leaks one task that keeps
    /// the old client and credentials.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dropping_the_queue_ends_its_background_tasks() {
        let conf = aws_sdk_s3::config::Builder::new()
            .behavior_version(aws_sdk_s3::config::BehaviorVersion::latest())
            .region(aws_sdk_s3::config::Region::new("us-east-1"))
            .credentials_provider(aws_sdk_s3::config::Credentials::new(
                "a", "b", None, None, "t",
            ))
            .endpoint_url("http://127.0.0.1:9")
            .build();
        let client = Client::from_conf(conf);
        let metrics = tokio::runtime::Handle::current().metrics();
        let before = metrics.num_alive_tasks();
        for _ in 0..5 {
            drop(FactsCleanupQueue::start(
                client.clone(),
                NativeEncryptionConfig::None.into(),
            ));
        }
        // Aborted and closed tasks end on their next poll.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while metrics.num_alive_tasks() > before && std::time::Instant::now() < deadline {
            tokio::task::yield_now().await;
        }
        assert_eq!(metrics.num_alive_tasks(), before, "tasks leaked");
    }

    /// storage-8 moved the facts write off the PUT path into this one drain
    /// task. It wrote a batch one object at a time, so every client's facts
    /// queued behind one S3 round-trip each: on a busy node the unbounded
    /// queue grew and listings showed stored sizes for longer and longer.
    /// A batch is written concurrently now, one write per key.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_batch_of_facts_writes_runs_concurrently() {
        let (endpoint, fake) = crate::storage::fake_s3::start().await;
        fake.set_put_delay_ms(100);
        let conf = aws_sdk_s3::config::Builder::new()
            .behavior_version(aws_sdk_s3::config::BehaviorVersion::latest())
            .region(aws_sdk_s3::config::Region::new("us-east-1"))
            .credentials_provider(aws_sdk_s3::config::Credentials::new(
                "a", "b", None, None, "t",
            ))
            .force_path_style(true)
            .endpoint_url(endpoint)
            .retry_config(aws_sdk_s3::config::retry::RetryConfig::disabled())
            .build();
        let queue =
            FactsCleanupQueue::start(Client::from_conf(conf), NativeEncryptionConfig::None.into());
        const N: usize = 32;
        let started = std::time::Instant::now();
        for i in 0..N {
            let _ = queue.write("b", &format!("p/k{i}"), format!(".dg/facts/p/k{i}"));
        }
        // The same key twice in one batch is written once.
        let _ = queue.write("b", "p/k0", ".dg/facts/p/k0".to_string());
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        let puts = || {
            fake.requests()
                .iter()
                .filter(|r| r.starts_with("PUT /b/.dg/facts/p/"))
                .count()
        };
        while puts() < N && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // Let a second write of the repeated key show up if the drain sent one.
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(puts(), N, "every key written, a repeated key once");
        assert!(
            fake.peak_puts_in_flight() > 1,
            "facts writes ran one at a time"
        );
        // One at a time would take N x 100 ms = 3.2 s.
        assert!(
            started.elapsed() < Duration::from_millis(1600),
            "{:?} for {N} writes",
            started.elapsed()
        );
    }

    /// A client of the fake S3 at `endpoint`, without SDK retries.
    fn fake_client(endpoint: &str) -> Client {
        let conf = aws_sdk_s3::config::Builder::new()
            .behavior_version(aws_sdk_s3::config::BehaviorVersion::latest())
            .region(aws_sdk_s3::config::Region::new("us-east-1"))
            .credentials_provider(aws_sdk_s3::config::Credentials::new(
                "a", "b", None, None, "t",
            ))
            .force_path_style(true)
            .endpoint_url(endpoint)
            .retry_config(aws_sdk_s3::config::retry::RetryConfig::disabled())
            .build();
        Client::from_conf(conf)
    }

    /// Prod (v2.0.9, a slow backend): a lifecycle run and replication
    /// deleted thousands of keys, and the one drain task read their facts
    /// one LIST per directory, for many minutes. Every facts write that was
    /// queued meanwhile waited for that flush to end: 30 minutes and zero
    /// facts PUTs. A facts write does not wait for a delete cleanup now.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_slow_delete_cleanup_does_not_hold_up_facts_writes() {
        let (endpoint, fake) = crate::storage::fake_s3::start().await;
        fake.set_delay_ms("LIST", 300);
        let queue =
            FactsCleanupQueue::start(fake_client(&endpoint), NativeEncryptionConfig::None.into());
        // One key in each of 20 directories: 20 facts LISTs, 6 s.
        for i in 0..20 {
            queue.enqueue("b", &format!("d{i:02}/k.html"), None);
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !fake
            .requests()
            .iter()
            .any(|r| r.starts_with("GET /b/?list-type"))
        {
            assert!(
                std::time::Instant::now() < deadline,
                "the cleanup never listed: {:?}",
                fake.requests()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let queued = std::time::Instant::now();
        let _ = queue.write("b", "p/x.zip.delta", ".dg/facts/p/x".to_string());
        let written = || {
            fake.requests()
                .iter()
                .any(|r| r.starts_with("PUT /b/.dg/facts/p/x"))
        };
        while !written() && queued.elapsed() < Duration::from_secs(10) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(written(), "the facts write was never sent");
        assert!(
            queued.elapsed() < Duration::from_millis(1500),
            "the facts write waited {:?} for the delete cleanup",
            queued.elapsed()
        );
    }

    /// F58 (epic #143): the facts queues were unbounded channels, so a
    /// backend that stalled the drain tasks let every PUT and delete of the
    /// node grow them without a limit. A full queue now drops the new item
    /// and counts it; the outstanding count of a dropped write is given
    /// back (DeleteBucket's settle does not wait for it), and a dropped
    /// cleanup leaves no pending mark behind.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stalled_backend_cannot_grow_the_facts_queues() {
        const CAP: usize = 4;
        let (endpoint, fake) = crate::storage::fake_s3::start().await;
        fake.stall("PUT", ".dg/facts/");
        fake.stall("LIST", "b");
        let queue = FactsCleanupQueue::start_with_capacity(
            fake_client(&endpoint),
            NativeEncryptionConfig::None.into(),
            CAP,
        );
        // The first write and the first cleanup take their drain task into
        // a stalled request; the queues fill behind them.
        let _ = queue.write("b", "p/first", ".dg/facts/p/first".to_string());
        queue.enqueue("b", "d/first.html", None);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let busy = |fake: &crate::storage::fake_s3::FakeS3| {
            let r = fake.requests();
            r.iter().any(|r| r.starts_with("PUT /b/.dg/facts/p/first"))
                && r.iter().any(|r| r.starts_with("GET /b/?list-type"))
        };
        while !busy(&fake) {
            assert!(
                std::time::Instant::now() < deadline,
                "the drains never sent: {:?}",
                fake.requests()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        const MORE: usize = 50;
        let mut refused = 0;
        for i in 0..MORE {
            // L5 (#171): the caller learns of a refused write.
            if !queue.write("b", &format!("p/k{i}"), format!(".dg/facts/p/k{i}")) {
                refused += 1;
            }
            queue.enqueue("b", &format!("d/k{i}.html"), None);
        }
        assert_eq!(refused, MORE - CAP, "write() reports exactly the refusals");
        let (writes, cleanups) = queue.dropped();
        assert_eq!(
            writes,
            (MORE - CAP) as u64,
            "write queue held more than {CAP}"
        );
        assert_eq!(
            cleanups,
            (MORE - CAP) as u64,
            "cleanup queue held more than {CAP}"
        );
        {
            let st = queue.writer.rewritten.lock().unwrap();
            assert!(
                st.pending.len() <= 1 + CAP,
                "dropped cleanups left {} pending marks",
                st.pending.len()
            );
        }
        fake.release_stalls();
        // Only the queued writes are outstanding: settle ends once they land.
        tokio::time::timeout(Duration::from_secs(10), queue.settle("b"))
            .await
            .expect("settle waited for dropped writes");
        let puts = fake
            .requests()
            .iter()
            .filter(|r| r.starts_with("PUT /b/.dg/facts/p/"))
            .count();
        assert_eq!(puts, 1 + CAP, "the first write and the {CAP} queued ones");
    }

    /// Token markers are judged like facts by the delete cleanup.
    #[test]
    fn a_recent_token_is_judged_by_the_live_object() {
        let mine = listing_facts::token_key("d/k.delta", "e1", 4, "t1").unwrap();
        let peer = listing_facts::token_key("d/k.delta", "e2", 5, "t2").unwrap();
        let entries = vec![(mine.clone(), Some((3, 0))), (peer.clone(), Some((3, 0)))];
        assert_eq!(
            doomed(&entries, false, Some(3), &LiveNow::Is("\"e2\"".into(), 5)),
            vec![mine.clone()]
        );
        assert_eq!(
            doomed(&entries, false, Some(3), &LiveNow::Gone),
            vec![mine, peer]
        );
    }

    #[test]
    fn a_batch_writes_the_last_token_of_each_key() {
        let t = |k: &str, tok: &str| listing_facts::token_key(k, "e1", 1, tok).unwrap();
        let w = |b: &str, k: String| (b.to_string(), k, String::new());
        let batch = vec![
            w("b", t("d/a.delta", "t1")),
            w("b", ".dg/facts/x!!1.e.1.2.e".into()),
            w("b", t("d/a.delta", "t2")),
            w("c", t("d/a.delta", "t3")),
        ];
        assert_eq!(
            last_token_per_key(batch),
            vec![
                w("b", ".dg/facts/x!!1.e.1.2.e".into()),
                w("b", t("d/a.delta", "t2")),
                w("c", t("d/a.delta", "t3")),
            ]
        );
    }

    /// A token write replaces the older tokens of its stored key, and
    /// leaves its facts and other keys' tokens alone.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_new_token_replaces_the_older_ones() {
        let (endpoint, _fake) = crate::storage::fake_s3::start().await;
        let client = fake_client(&endpoint);
        let native = NativeEncryptionConfig::None;
        client.create_bucket().bucket("b").send().await.unwrap();
        let old = listing_facts::token_key("d/a.delta", "e0", 1, "old").unwrap();
        let other = listing_facts::token_key("d/ab.delta", "e0", 1, "x").unwrap();
        let facts = listing_facts::facts_key(
            "d/a.delta",
            "e0",
            1,
            &super::super::list_size_cache::LogicalFacts {
                size: 9,
                etag: "m".into(),
            },
        )
        .unwrap();
        for k in [&old, &other, &facts] {
            put_facts_object(&client, &native, "b", k).await.unwrap();
        }
        let queue = FactsCleanupQueue::start(client.clone(), native.into());
        let new = listing_facts::token_key("d/a.delta", "e1", 1, "new").unwrap();
        let _ = queue.write("b", "d/a.delta", new.clone());
        queue.settle("b").await;
        let mut keys: Vec<String> = client
            .list_objects_v2()
            .bucket("b")
            .prefix(listing_facts::FACTS_ROOT)
            .send()
            .await
            .unwrap()
            .contents()
            .iter()
            .filter_map(|o| o.key().map(str::to_string))
            .collect();
        keys.sort();
        let mut want = vec![facts, new, other];
        want.sort();
        assert_eq!(keys, want);
    }

    /// A delete queued after a facts write must remove that write's entry,
    /// however slow the write is: the cleanup used to LIST before the entry
    /// landed and left it behind until the 6-hourly GC.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_delete_removes_the_facts_whose_write_was_queued_before_it() {
        let (endpoint, fake) = crate::storage::fake_s3::start().await;
        let client = fake_client(&endpoint);
        client.create_bucket().bucket("b").send().await.unwrap();
        // Longer than the cleanup's debounce plus its LIST.
        fake.set_put_delay_ms(800);
        let queue = FactsCleanupQueue::start(client.clone(), NativeEncryptionConfig::None.into());
        let facts = listing_facts::facts_key(
            "p/photo.jpg",
            "e0",
            1,
            &super::super::list_size_cache::LogicalFacts {
                size: 9,
                etag: "m".into(),
            },
        )
        .unwrap();
        assert!(queue.write("b", "p/photo.jpg", facts));
        queue.enqueue("b", "p/photo.jpg", None);
        queue.settle("b").await;
        let left = || async {
            client
                .list_objects_v2()
                .bucket("b")
                .prefix(listing_facts::FACTS_ROOT)
                .send()
                .await
                .unwrap()
                .contents()
                .len()
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while left().await > 0 && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(left().await, 0, "the entry of a deleted object stays");
    }

    #[test]
    fn a_rewritten_key_keeps_its_newest_entry() {
        let e = |k: &str, t: i64| (k.to_string(), Some((t, 0)));
        let entries = vec![e("a", 1), e("b", 3), e("c", 2)];
        let unknown = LiveNow::Unknown;
        assert_eq!(doomed(&entries, false, None, &unknown), vec!["a", "b", "c"]);
        assert_eq!(doomed(&entries, true, None, &unknown), vec!["a", "c"]);
    }

    /// C3: node A deletes a key and queues its cleanup; node B writes the
    /// key again before A's flush. B's entry is newer than the delete (on
    /// the server clock), so A must keep it. A saw no local rewrite and
    /// deleted every entry: B's object then lists with its stored size.
    #[test]
    fn a_peer_write_after_the_delete_keeps_its_entry() {
        let e = |k: &str, t: i64| (k.to_string(), Some((t, 0)));
        let entries = vec![e("old", 1), e("peer-new", 5)];
        assert_eq!(
            doomed(&entries, false, Some(3), &LiveNow::Unknown),
            vec!["old"]
        );
        assert!(needs_live(&entries, Some(3)));
        assert!(!needs_live(&entries, Some(6)));
    }

    /// An entry of the delete's second (or later) goes when the object is
    /// gone, or when it does not describe the object that is there now.
    #[test]
    fn a_recent_entry_is_judged_by_the_live_object() {
        let logical = super::super::list_size_cache::LogicalFacts {
            size: 40,
            etag: "abc".into(),
        };
        let mine = listing_facts::facts_key("d/k.delta", "e1", 4, &logical).unwrap();
        let peer = listing_facts::facts_key("d/k.delta", "e2", 5, &logical).unwrap();
        let entries = vec![(mine.clone(), Some((3, 0))), (peer.clone(), Some((3, 0)))];
        assert_eq!(
            doomed(&entries, false, Some(3), &LiveNow::Gone),
            vec![mine.clone(), peer.clone()]
        );
        assert_eq!(
            doomed(&entries, false, Some(3), &LiveNow::Is("\"e2\"".into(), 5)),
            vec![mine]
        );
        assert!(doomed(&entries, false, Some(3), &LiveNow::Unknown).is_empty());
    }
}
