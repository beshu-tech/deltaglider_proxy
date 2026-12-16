// SPDX-License-Identifier: BUSL-1.1

//! Durable listing facts of stored objects (`storage::listing_facts`).

use super::*;

/// Facts LIST pages one listing page may read. The facts of one page fit in
/// one or two; more means stale entries, and the rest keep stored sizes.
pub(super) const MAX_FACTS_PAGES: usize = 4;

/// Attempts of one facts LIST request (one retry).
const FACTS_READ_ATTEMPTS: u32 = 2;

impl S3Backend {
    /// Record, in the listing-size cache, what a client must see for the
    /// stored object `key` (see `list_size_cache`). Called wherever the
    /// backend learns the logical metadata anyway (the PUT it sends, the HEAD
    /// it sends), so it costs no request. Baselines are never listed to
    /// clients, so they get no entry.
    pub(super) fn remember_listed_facts(
        &self,
        bucket: &str,
        key: &str,
        stored_etag: &str,
        stored_size: u64,
        meta: &FileMetadata,
    ) {
        remember_facts(
            &StoredObjectId {
                scope: &self.list_cache_scope,
                bucket,
                key,
                etag: stored_etag,
                size: stored_size,
            },
            meta,
        );
    }

    /// Queue the durable listing facts of the stored object `key` (see
    /// `storage::listing_facts`) for the background writer (storage-8: no
    /// facts request on the client's PUT path). Best effort: the object is
    /// stored already; until the facts object lands, a LIST reports the
    /// stored size. Older entries of the key are left to the facts GC.
    /// Keep the opaque listing `token` of the stored object `key` (with that
    /// stored ETag and size) as a `!!2` marker in the listing-facts
    /// namespace, written in the background like the facts and replacing
    /// the older tokens of the key, so a LIST on any node reads it back
    /// (`listing_tokens`). Skipped when the marker key would pass S3's key
    /// limit, or without an ETag: the object then lists without a token.
    pub(super) fn write_listing_token(
        &self,
        bucket: &str,
        key: &str,
        stored_etag: &str,
        stored_size: u64,
        token: &str,
    ) {
        if let Some(marker) = listing_facts::token_key(key, stored_etag, stored_size, token) {
            // Best effort: a refused token write leaves the object to the
            // token healer (`encrypting::token_heal`), which has its own mark.
            let _ = self.facts_cleanup.write(bucket, key, marker);
        }
    }

    pub(super) fn persist_listing_facts(
        &self,
        bucket: &str,
        key: &str,
        stored_etag: &str,
        stored_size: u64,
        meta: &FileMetadata,
    ) {
        if crate::types::is_reference_key(key) {
            return;
        }
        meta.stored_receipt.record(stored_etag);
        // A sealed object has no facts in clear: its listing token, made by
        // the encrypting wrapper's maker now that the stored ETag and size
        // are known, takes their place.
        let Some(facts) = LogicalFacts::of(meta) else {
            if let Some(token) = meta.listing_token.token(key, stored_etag, stored_size) {
                crate::storage::list_size_cache::record_token(
                    &StoredObjectId {
                        scope: &self.list_cache_scope,
                        bucket,
                        key,
                        etag: stored_etag,
                        size: stored_size,
                    },
                    &token,
                );
                self.write_listing_token(bucket, key, stored_etag, stored_size, &token);
            }
            return;
        };
        let Some(facts_key) = listing_facts::facts_key(key, stored_etag, stored_size, &facts)
        else {
            return;
        };
        if self.facts_cleanup.write(bucket, key, facts_key.clone()) {
            // Queued: the write of an older version that the queue refused
            // is moot.
            list_size_cache::forget_unwritten(&self.list_cache_scope, bucket, key);
        } else {
            // The queue refused it: a LIST of the object offers it again.
            list_size_cache::mark_unwritten(
                &StoredObjectId {
                    scope: &self.list_cache_scope,
                    bucket,
                    key,
                    etag: stored_etag,
                    size: stored_size,
                },
                facts_key,
            );
        }
    }

    /// The stored object `key` is gone: its facts are cleaned up in the
    /// background, and a refused facts write of it (L5) is moot.
    pub(super) fn enqueue_facts_cleanup(&self, bucket: &str, key: &str, deleted_at: Option<i64>) {
        list_size_cache::forget_unwritten(&self.list_cache_scope, bucket, key);
        self.facts_cleanup.enqueue(bucket, key, deleted_at);
    }

    /// A LIST page resolved from this process's cache: the entries whose
    /// facts write the queue refused offer it again (L5, #171). Free when no
    /// write was refused.
    pub(super) fn offer_refused_facts(&self, bucket: &str, objects: &[(String, FileMetadata)]) {
        if !list_size_cache::any_unwritten() {
            return;
        }
        for (user_key, meta) in objects {
            let Some(stored_key) = listed_stored_key(user_key, meta) else {
                continue;
            };
            let id = StoredObjectId {
                scope: &self.list_cache_scope,
                bucket,
                key: &stored_key,
                etag: &meta.md5,
                size: meta.stored_size(),
            };
            if let Some(facts_key) = list_size_cache::take_unwritten(&id) {
                if !self
                    .facts_cleanup
                    .write(bucket, &stored_key, facts_key.clone())
                {
                    list_size_cache::mark_unwritten(&id, facts_key);
                }
            }
        }
    }

    /// Lazy backfill: a HEAD learned the facts of a stored object that a LIST
    /// found without durable facts (an object stored before they existed, or
    /// whose facts write failed). Write them in the background, once, through
    /// the bounded facts drain (`FACTS_WRITE_CONCURRENCY` writes at once): a
    /// task per HEAD put about 200 PUTs at once on a slow backend.
    pub(super) fn backfill_listing_facts(
        &self,
        bucket: &str,
        key: &str,
        stored_etag: &str,
        stored_size: u64,
        meta: &FileMetadata,
    ) {
        let id = StoredObjectId {
            scope: &self.list_cache_scope,
            bucket,
            key,
            etag: stored_etag,
            size: stored_size,
        };
        backfill_facts(&id, meta, |facts_key| {
            self.facts_cleanup.write(bucket, key, facts_key)
        });
    }

    /// Delete every key below a `.dg` directory (the listing facts, the key
    /// claim, the conversion marker and any older client key there) when
    /// nothing else is stored in the bucket. The first pass proves that: it
    /// reads every key, jumping past the facts namespace, and stops at a key
    /// outside `.dg`. A bucket with such a key keeps all of its own files,
    /// and DeleteBucket then fails as it must. A baseline is not a `.dg` key:
    /// only the engine deletes it.
    pub(super) async fn purge_own_keys_if_only_ones(
        &self,
        bucket: &str,
    ) -> Result<(), StorageError> {
        if self.holds_only_internal_keys(bucket).await? {
            self.delete_internal_keys(bucket).await?;
        }
        Ok(())
    }

    /// First pass of the purge: is every key of the bucket below `.dg`?
    pub(super) async fn holds_only_internal_keys(
        &self,
        bucket: &str,
    ) -> Result<bool, StorageError> {
        let mut start_after: Option<String> = None;
        let mut token: Option<String> = None;
        loop {
            let resp = self
                .client
                .list_objects_v2()
                .bucket(bucket)
                .set_start_after(start_after.take())
                .set_continuation_token(token.take())
                .send()
                .await
                .map_err(|e| self.classify(bucket, &e, S3Op::ListObjects))?;
            let keys: Vec<&str> = resp.contents().iter().filter_map(|o| o.key()).collect();
            if keys.iter().any(|k| !listing_facts::is_hidden_key(k)) {
                return Ok(false);
            }
            if !resp.is_truncated().unwrap_or(false) {
                return Ok(true);
            }
            match keys
                .last()
                .and_then(|k| listing_facts::skip_past_internal_dir(k))
            {
                Some(past) => start_after = Some(past),
                None => match resp.next_continuation_token() {
                    Some(t) => token = Some(t.to_string()),
                    None => return Err(super::listing::truncated_without_token(bucket)),
                },
            }
        }
    }

    /// Second pass of the purge: delete the keys below `.dg`. A page deletes
    /// only keys that the rule names, so a client key that was written since
    /// the first pass is never touched.
    pub(super) async fn delete_internal_keys(&self, bucket: &str) -> Result<(), StorageError> {
        let mut token: Option<String> = None;
        loop {
            let resp = self
                .client
                .list_objects_v2()
                .bucket(bucket)
                .set_continuation_token(token.take())
                .send()
                .await
                .map_err(|e| self.classify(bucket, &e, S3Op::ListObjects))?;
            // One DeleteObjects per page, not a DELETE per key. A key left
            // behind makes DeleteBucket fail, as it must.
            let keys: Vec<String> = resp
                .contents()
                .iter()
                .filter_map(|o| o.key().map(str::to_string))
                .filter(|k| listing_facts::is_hidden_key(k))
                .collect();
            super::super::facts_cleanup::delete_facts_keys(&self.client, bucket, keys).await;
            match resp.next_continuation_token() {
                Some(t) if resp.is_truncated().unwrap_or(false) => token = Some(t.to_string()),
                _ => return Ok(()),
            }
        }
    }

    /// Read the markers (`!!1` facts and `!!2` listing tokens) of the
    /// stored keys `stored_keys` with one scan of the facts namespace (at
    /// most [`MAX_FACTS_PAGES`] LIST pages), indexed by stored key.
    async fn read_markers<'a>(
        &self,
        bucket: &str,
        stored_keys: impl IntoIterator<Item = &'a str>,
    ) -> HashMap<String, Vec<listing_facts::Marker>> {
        let mut entries: HashMap<String, Vec<listing_facts::Marker>> = HashMap::new();
        let Some(scan) = listing_facts::plan_facts_scan(stored_keys) else {
            return entries;
        };
        let mut token: Option<String> = None;
        for _ in 0..MAX_FACTS_PAGES {
            let mut request = self
                .client
                .list_objects_v2()
                .bucket(bucket)
                .prefix(&scan.prefix)
                .set_delimiter(scan.delimiter.map(String::from));
            request = match &token {
                Some(t) => request.continuation_token(t),
                None => request.start_after(&scan.start_after),
            };
            // One retry: a failed read costs the whole page its logical
            // sizes (and, encrypted, its listing tokens).
            let mut attempt = 0;
            let resp = loop {
                LISTING_FACTS_REQUESTS.with_label_values(&["list"]).inc();
                match request.clone().send().await {
                    Ok(r) => break Some(r),
                    Err(e) => {
                        let err = self.classify(bucket, &e, S3Op::ListObjects);
                        attempt += 1;
                        if attempt < FACTS_READ_ATTEMPTS {
                            LISTING_FACTS_READ_ERRORS
                                .with_label_values(&["retried"])
                                .inc();
                            debug!("listing facts of {bucket} not read, retrying: {err}");
                            continue;
                        }
                        LISTING_FACTS_READ_ERRORS
                            .with_label_values(&["failed"])
                            .inc();
                        warn!("listing facts of {bucket} not read: {err}");
                        break None;
                    }
                }
            };
            let Some(resp) = resp else { break };
            let mut past = false;
            for key in resp.contents().iter().filter_map(|o| o.key()) {
                if scan.is_past(key) {
                    past = true;
                    break;
                }
                if let Some(m) = listing_facts::parse_marker(key) {
                    entries
                        .entry(m.stored_key().to_string())
                        .or_default()
                        .push(m);
                }
            }
            if past || !resp.is_truncated().unwrap_or(false) {
                break;
            }
            match resp.next_continuation_token() {
                Some(t) => token = Some(t.to_string()),
                None => break,
            }
        }
        entries
    }

    /// The listing tokens of listed entries (see
    /// `StorageBackend::listing_tokens`): one marker scan, as for the facts.
    pub(super) async fn read_listing_tokens(
        &self,
        bucket: &str,
        objects: &[(String, FileMetadata)],
    ) -> Vec<Option<crate::storage::ListedToken>> {
        let stored: Vec<Option<String>> = objects
            .iter()
            .map(|(key, meta)| listed_stored_key(key, meta))
            .collect();
        // The tokens this process made (a LIST right after a PUT) need no
        // marker read.
        let local: Vec<Option<String>> = stored
            .iter()
            .zip(objects)
            .map(|(stored_key, (_, meta))| {
                crate::storage::list_size_cache::lookup_token(&StoredObjectId {
                    scope: &self.list_cache_scope,
                    bucket,
                    key: stored_key.as_deref()?,
                    etag: &meta.md5,
                    size: meta.stored_size(),
                })
            })
            .collect();
        let unresolved = stored
            .iter()
            .zip(&local)
            .filter(|(_, l)| l.is_none())
            .filter_map(|(s, _)| s.as_deref());
        let markers = self.read_markers(bucket, unresolved).await;
        stored
            .iter()
            .zip(objects)
            .zip(local)
            .map(|((stored_key, (_, meta)), local)| {
                if let Some(token) = local {
                    return Some(crate::storage::ListedToken {
                        token,
                        stored_key: stored_key.clone()?,
                        stored_etag: meta.md5.clone(),
                        stored_size: meta.stored_size(),
                    });
                }
                let tokens = markers
                    .get(stored_key.as_ref()?)?
                    .iter()
                    .filter_map(|m| match m {
                        listing_facts::Marker::Token(t) => Some(t),
                        listing_facts::Marker::Facts(_) => None,
                    });
                let token = listing_facts::token_for(tokens, &meta.md5, meta.stored_size())?;
                Some(crate::storage::ListedToken {
                    token,
                    stored_key: stored_key.clone()?,
                    stored_etag: meta.md5.clone(),
                    stored_size: meta.stored_size(),
                })
            })
            .collect()
    }

    /// Read the durable listing facts for the unresolved entries of one
    /// listing page and apply them. `candidates` are indices into `objects`
    /// with their stored keys. A miss is marked (see
    /// [`Self::heal_listed_misses`]). Returns the indices it resolved.
    pub(super) async fn apply_durable_listing_facts(
        &self,
        bucket: &str,
        objects: &mut [(String, FileMetadata)],
        candidates: &[(usize, String)],
    ) -> Vec<usize> {
        if candidates.is_empty() {
            return Vec::new();
        }
        let entries = self
            .read_markers(bucket, candidates.iter().map(|(_, k)| k.as_str()))
            .await;
        let mut resolved = Vec::new();
        for (i, stored_key) in candidates {
            let meta = &mut objects[*i].1;
            let id = StoredObjectId {
                scope: &self.list_cache_scope,
                bucket,
                key: stored_key,
                etag: &meta.md5,
                size: meta.stored_size(),
            };
            // A `!!2` listing token names a sealed object, and the
            // encrypting wrapper lists it from the token. A `!!1` entry
            // for the same stored object is never read, whoever planted it.
            let has_token = list_size_cache::lookup_token(&id).is_some()
                || entries.get(stored_key).is_some_and(|e| {
                    let tokens = e.iter().filter_map(|m| match m {
                        listing_facts::Marker::Token(t) => Some(t),
                        listing_facts::Marker::Facts(_) => None,
                    });
                    listing_facts::token_for(tokens, &meta.md5, meta.stored_size()).is_some()
                });
            if has_token {
                list_size_cache::mark_sealed(&id);
                continue;
            }
            let found = entries.get(stored_key).and_then(|e| {
                let facts = e.iter().filter_map(|m| match m {
                    listing_facts::Marker::Facts(f) => Some(f),
                    listing_facts::Marker::Token(_) => None,
                });
                listing_facts::facts_for(facts, &meta.md5, meta.stored_size())
            });
            match found {
                Some(facts) => {
                    list_size_cache::record(&id, facts.clone());
                    list_size_cache::apply(meta, &facts);
                    resolved.push(*i);
                }
                // Sealed: no `!!1` facts will ever come, and a HEAD learns
                // none. Its size comes from the wrapper's listing token.
                None if list_size_cache::known_sealed(&id) => {}
                None => {
                    LISTING_FACTS_MISSES.inc();
                    list_size_cache::mark_missing_facts(&id);
                }
            }
        }
        resolved
    }

    /// Resolve the delta entries of a LIST that no facts name (`sizes` is
    /// `StoredOnly`), for a client that sends no HEAD of its own: a client
    /// never sees the stored size of a delta. Each miss follows
    /// [`decide_delta_miss`]: a HEAD now (the LIST waits for it, see
    /// `heal.rs`), else a background HEAD. The HEAD gives the logical
    /// size and ETag, and the facts are kept for the next LIST. A miss
    /// that no HEAD answered lists its stored size once. Without `inline`
    /// (an internal scan that counts bytes) every miss is healed in the
    /// background only.
    pub(super) async fn heal_listed_misses(
        &self,
        bucket: &str,
        objects: &mut [(String, FileMetadata)],
        sizes: &mut [ListedSize],
        inline: bool,
    ) {
        use super::heal::{decide_delta_miss, Answer, MissDecision};
        let mut now: Vec<(usize, super::heal::Miss)> = Vec::new();
        let mut background = Vec::new();
        // A HEAD of another LIST may have learned a miss since this page
        // read the cache.
        let mut learned_meanwhile: Vec<(usize, LogicalFacts)> = Vec::new();
        for (i, ((key, meta), size)) in objects.iter().zip(sizes.iter()).enumerate() {
            if *size != ListedSize::StoredOnly {
                continue;
            }
            let miss = super::heal::Miss {
                scope: self.list_cache_scope.clone(),
                bucket: bucket.to_string(),
                stored_key: format!("{key}.delta"),
                etag: meta.md5.clone(),
                size: meta.stored_size(),
            };
            if list_size_cache::known_sealed(&miss.id()) {
                continue;
            }
            if let Some(facts) = list_size_cache::lookup(&miss.id()) {
                learned_meanwhile.push((i, facts));
                continue;
            }
            match decide_delta_miss(inline && self.healer.may_head_inline(&miss)) {
                MissDecision::HeadNow => now.push((i, miss)),
                MissDecision::Keep { heal: true } => background.push(miss),
                MissDecision::Keep { heal: false } | MissDecision::Invert(_) => {}
            }
        }
        for (i, facts) in learned_meanwhile {
            list_size_cache::apply(&mut objects[i].1, &facts);
            sizes[i] = ListedSize::Cached;
        }
        let writer = self.facts_cleanup.writer();
        if !now.is_empty() {
            let (at, misses): (Vec<usize>, Vec<_>) = now.into_iter().unzip();
            // The mark a HEAD takes when it writes the facts.
            for miss in &misses {
                list_size_cache::mark_missing_facts(&miss.id());
            }
            let answers = self.healer.head_inline(&misses, &writer).await;
            for ((i, miss), answer) in at.into_iter().zip(misses).zip(answers) {
                match answer {
                    Answer::Facts(facts) => {
                        list_size_cache::apply(&mut objects[i].1, &facts);
                        sizes[i] = ListedSize::Cached;
                    }
                    Answer::Nothing => {}
                    // No answer in time: the next LIST is right.
                    Answer::Unfinished => background.push(miss),
                }
            }
        }
        for miss in background {
            let _ = self.healer.queue(miss, &writer);
        }
    }
}

/// The stored key of a listed entry (lite metadata, user key): `{key}.delta`
/// for a delta, the key itself for a passthrough. `None` for a directory
/// marker, which has no listing facts.
pub(super) fn listed_stored_key(user_key: &str, meta: &FileMetadata) -> Option<String> {
    if user_key.ends_with('/') {
        None
    } else if meta.is_delta() {
        Some(format!("{user_key}.delta"))
    } else {
        Some(user_key.to_string())
    }
}

/// Record in the listing-size cache what a client must see for the stored
/// object `id` (see [`S3Backend::remember_listed_facts`]). Baselines are
/// never listed to clients, so they get no entry.
pub(super) fn remember_facts(id: &StoredObjectId<'_>, meta: &FileMetadata) {
    if crate::types::is_reference_key(id.key) {
        return;
    }
    if let Some(facts) = LogicalFacts::of(meta) {
        list_size_cache::record(id, facts);
    }
}

/// When a LIST marked the stored object `id` as missing its durable facts,
/// take the mark, remember its facts and hand its facts key to `write` (the
/// bounded drain). Also when the facts are the stored ones: the LIST asked
/// because it cannot tell (a plain object behind an encryption key), and
/// without an entry it asks again on every LIST.
pub(super) fn backfill_facts(
    id: &StoredObjectId<'_>,
    meta: &FileMetadata,
    write: impl FnOnce(String) -> bool,
) {
    // Sealed: a HEAD can never learn its facts. Remember that (and take
    // the missing mark), so no LIST reads its `!!1` facts again and the
    // healer sends no HEAD for it.
    let Some(facts) = LogicalFacts::of(meta) else {
        list_size_cache::mark_sealed(id);
        return;
    };
    if !list_size_cache::take_missing_facts(id) {
        return;
    }
    if crate::types::is_reference_key(id.key) {
        return;
    }
    if let Some(facts_key) = listing_facts::asked_facts_key(id.key, id.etag, id.size, &facts) {
        list_size_cache::record_asked(id, facts);
        // A refused write is kept: the next LIST of the object offers it
        // again (the healer's one-hour mark would hold its HEAD back).
        if !write(facts_key.clone()) {
            list_size_cache::mark_unwritten(id, facts_key);
        }
    }
}

/// PUT one zero-byte facts object (native SSE headers as for any object: a
/// bucket policy may require them).
pub(in crate::storage) async fn put_facts_object(
    client: &Client,
    native: &NativeEncryptionConfig,
    bucket: &str,
    facts_key: &str,
) -> Result<(), StorageError> {
    let mut request = client
        .put_object()
        .bucket(bucket)
        .key(facts_key)
        .content_length(0)
        .body(ByteStream::from(Vec::new()));
    if let Some(marker) = native.marker() {
        request = request.metadata("dg-encrypted-native", marker);
    }
    request = apply_native_encryption(request, native);
    LISTING_FACTS_REQUESTS.with_label_values(&["put"]).inc();
    request
        .send()
        .await
        .map_err(|e| S3Backend::classify_s3_error(bucket, &e, S3Op::PutObject))?;
    Ok(())
}

/// The lazy facts backfill goes through the bounded facts drain.
#[cfg(test)]
mod backfill_tests {
    use super::*;

    /// 200 HEADs that each learn the missing facts of an object send at
    /// most `FACTS_WRITE_CONCURRENCY` (32) facts PUTs at once. Each one was
    /// its own task: on a slow backend about 200 PUTs ran at once.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn backfill_writes_go_through_the_bounded_drain() {
        let (s3, fake) = crate::storage::fake_s3_backend().await;
        fake.set_put_delay_ms(200);
        let stored_etag = "0123456789abcdef0123456789abcdef";
        let meta = FileMetadata::new_delta(
            "k".into(),
            "a".repeat(64),
            "fedcba9876543210fedcba9876543210".into(),
            100,
            "reference.bin".into(),
            "b".repeat(64),
            10,
            None,
        );
        const N: usize = 200;
        for i in 0..N {
            let key = format!("p/k{i:03}.delta");
            list_size_cache::mark_missing_facts(&StoredObjectId {
                scope: &s3.list_cache_scope,
                bucket: "b",
                key: &key,
                etag: stored_etag,
                size: 10,
            });
            s3.backfill_listing_facts("b", &key, stored_etag, 10, &meta);
        }
        let puts = || {
            fake.requests()
                .iter()
                .filter(|r| r.starts_with("PUT /b/.dg/facts/"))
                .count()
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while puts() < N && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(puts(), N, "every missing facts object written once");
        assert!(
            fake.peak_puts_in_flight() <= 32,
            "{} facts PUTs at once",
            fake.peak_puts_in_flight()
        );
    }

    /// A facts object is written only by the bounded drain: every other
    /// path queues it (`FactsCleanupQueue::write`).
    #[test]
    fn only_the_drain_writes_facts_objects() {
        let writers: Vec<String> = crate::source_scan::ast::src()
            .iter()
            .filter(|s| s.prod.calls_named("put_facts_object").next().is_some())
            .map(|s| s.rel.clone())
            .collect();
        // Calls, not text: the definition is no call, a mention in a comment
        // is none, and a UFCS call is one.
        assert_eq!(
            writers,
            ["src/storage/facts_cleanup.rs"],
            "only the drain calls it"
        );
    }
}
