// SPDX-License-Identifier: BUSL-1.1

//! THE totals walk of a `scan` job (`measure`): one lite listing of a
//! folder, its snapshots, and, for the whole bucket, the census row.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use tracing::{debug, warn};

use super::Measured;
use crate::api::handlers::AppState;
use crate::deltaglider::{DynEngine, SavingsTotals};
use crate::storage::StorageBackend as _;
use crate::types::{FileMetadata, StorageInfo};

/// Keys listed per page of a walk (one LIST request on S3).
const PAGE_KEYS: usize = 1000;

/// Most folders below the scope that one walk measures (about 200 bytes
/// each); a folder past it gets no snapshot.
const MAX_FOLDERS: usize = 4096;

/// How often a whole-bucket scan of the quota check is repeated when it
/// ended inside a write, and how long each repeat waits for the writes in
/// their window to end.
pub(crate) const STAMP_REPEATS: u32 = 2;
pub(crate) const STAMP_REPEAT_WAIT: Duration = Duration::from_secs(1);

/// The per-folder totals of one walk. Keys arrive sorted, so the keys of a
/// folder are contiguous.
struct FolderTally<'a> {
    scope: &'a str,
    folders: BTreeMap<String, (SavingsTotals, bool)>,
}

impl<'a> FolderTally<'a> {
    fn new(scope: &'a str) -> Self {
        Self {
            scope,
            folders: BTreeMap::new(),
        }
    }

    /// The sub-folders of the scope that hold `key`, outermost first.
    fn folders_of<'k>(scope: &str, key: &'k str) -> impl Iterator<Item = &'k str> + 'k {
        let start = if key.starts_with(scope) {
            scope.len()
        } else {
            key.len()
        };
        key[start..]
            .match_indices('/')
            .map(move |(i, _)| &key[..start + i + 1])
    }

    /// Apply `f` to each sub-folder that holds `key`. Past [`MAX_FOLDERS`]
    /// no new folder starts: a folder left out at its first key is never
    /// measured, so no partial tally is kept.
    fn each(&mut self, key: &str, mut f: impl FnMut(&mut (SavingsTotals, bool))) {
        for folder in Self::folders_of(self.scope, key) {
            if let Some(entry) = self.folders.get_mut(folder) {
                f(entry);
            } else if self.folders.len() < MAX_FOLDERS {
                f(self
                    .folders
                    .entry(folder.to_string())
                    .or_insert((SavingsTotals::default(), false)));
            }
        }
    }

    fn add(&mut self, key: &str, meta: &FileMetadata) {
        self.each(key, |(totals, _)| totals.accumulate(meta));
    }

    fn mark_estimated(&mut self, key: &str) {
        self.each(key, |(_, estimated)| *estimated = true);
    }
}

/// Listed objects: `(user key, metadata)`.
type Listed = Vec<(String, FileMetadata)>;

/// One page of a walk (see [`list_totals_page`]).
struct TotalsPage {
    objects: Listed,
    baselines: Vec<(String, u64)>,
    /// Objects whose logical size is still unknown after the HEADs.
    unknown_keys: Vec<String>,
    next_start_after: Option<String>,
}

/// One page of a lite, recursive listing of `prefix`: at most [`PAGE_KEYS`]
/// keys after `start_after`, the logical sizes from the listing-size cache
/// and the listing facts, a HEAD for each object whose size neither knows
/// (and only those), and the `reference.bin` baselines of the same pages.
async fn list_totals_page(
    engine: &DynEngine,
    bucket: &str,
    prefix: &str,
    start_after: Option<&str>,
) -> Result<TotalsPage, String> {
    let storage = engine.storage();
    let listing = storage
        .bulk_list_objects_with_baselines(bucket, prefix, start_after, Some(PAGE_KEYS))
        .await
        .map_err(|e| e.to_string())?;
    let mut objects = listing.objects;
    let sizes = if objects.is_empty() {
        Vec::new()
    } else {
        storage
            .resolve_listed_sizes(
                bucket,
                &mut objects,
                crate::storage::list_size_cache::ResolveListed {
                    caller_heads_misses: true,
                    ..Default::default()
                },
            )
            .await
    };
    let mut unknown: Vec<usize> = (0..objects.len())
        .filter(|&i| sizes.get(i).is_some_and(|s| !s.is_known()))
        .collect();
    if !unknown.is_empty() {
        let misses = unknown.iter().map(|&i| objects[i].clone()).collect();
        let enriched = storage
            .enrich_list_metadata(bucket, misses)
            .await
            .map_err(|e| e.to_string())?;
        for (&i, (_, meta)) in unknown.iter().zip(enriched) {
            objects[i].1 = meta;
        }
        // A HEAD that failed (or a sweep stopped by throttling) leaves the
        // listing stub: still unknown.
        unknown.retain(|&i| objects[i].1.is_unresolved_delta_stub());
    }
    let unknown_keys = unknown.iter().map(|&i| objects[i].0.clone()).collect();
    Ok(TotalsPage {
        objects,
        baselines: listing.baselines,
        unknown_keys,
        next_start_after: listing.next_start_after,
    })
}

/// The metadata of a listed `reference.bin` for [`SavingsTotals`]: stored
/// bytes, no user-visible object.
pub(crate) fn reference_metadata(stored_key: &str, stored_size: u64) -> FileMetadata {
    FileMetadata::fallback(
        stored_key
            .rsplit('/')
            .next()
            .unwrap_or(stored_key)
            .to_string(),
        stored_size,
        String::new(),
        Utc::now(),
        None,
        StorageInfo::Reference {
            source_name: String::new(),
        },
    )
}

/// Entries a page must hold back for the next one: `k` and `k.delta` (one
/// key stored in both forms during an overwrite) count once, and they can
/// sit on two pages. `k.delta` sorts after `k`, and between them sorts only
/// what extends `k`, so a pair is split at a page boundary only when `k` is
/// a prefix of the page's last key (`next_start_after`).
fn split_at_page_end(objects: Listed, page_end: Option<&str>) -> (Listed, Listed) {
    match page_end {
        Some(end) => objects
            .into_iter()
            .partition(|(key, _)| !(end.starts_with(key.as_str()) && end != key)),
        None => (objects, Vec::new()),
    }
}

/// The outcome of one [`walk`].
pub(crate) struct TotalsWalk {
    pub totals: SavingsTotals,
    /// Some objects count their stored size: their logical size was not
    /// known and a HEAD did not answer. Such totals never replace the
    /// census row.
    pub estimated: bool,
    /// Each folder below the prefix, with its totals and whether they are
    /// estimated.
    pub folders: Vec<(String, SavingsTotals, bool)>,
}

/// One walk of `bucket/prefix`, paged by [`PAGE_KEYS`] keys: every
/// user-visible object and every `reference.bin` baseline (hidden from LIST
/// but real stored bytes) folded into `SavingsTotals`, for the prefix and
/// for each folder below it. `on_page(totals, pages_done)` runs after each
/// page. The engine is loaded per page, so a config reload mid-walk uses
/// the new engine.
async fn walk(
    s3_state: &AppState,
    bucket: &str,
    prefix: &str,
    on_page: &mut impl FnMut(&SavingsTotals, u32),
) -> Result<TotalsWalk, String> {
    crate::types::ObjectKey::validate_prefix(prefix).map_err(|e| e.to_string())?;
    let mut totals = SavingsTotals::default();
    let mut estimated = false;
    let mut start_after: Option<String> = None;
    let mut held: Listed = Vec::new();
    let mut pages_done: u32 = 0;
    let mut tally = FolderTally::new(prefix);
    loop {
        let engine = s3_state.engine.load_full();
        let page = list_totals_page(&engine, bucket, prefix, start_after.as_deref()).await?;
        estimated |= !page.unknown_keys.is_empty();
        for key in &page.unknown_keys {
            tally.mark_estimated(key);
        }
        let mut objects = std::mem::take(&mut held);
        objects.extend(page.objects);
        let (counted, next_held) = split_at_page_end(
            crate::types::dedup_keep_latest(objects),
            page.next_start_after.as_deref(),
        );
        held = next_held;
        for (key, meta) in &counted {
            totals.accumulate(meta);
            tally.add(key, meta);
        }
        for (key, size) in &page.baselines {
            let meta = reference_metadata(key, *size);
            totals.accumulate(&meta);
            tally.add(key, &meta);
        }
        pages_done += 1;
        on_page(&totals, pages_done);
        match page.next_start_after {
            Some(next) => start_after = Some(next),
            None => break,
        }
    }
    for (key, meta) in &held {
        totals.accumulate(meta);
        tally.add(key, meta);
    }
    let folders = tally
        .folders
        .into_iter()
        .map(|(folder, (t, e))| (folder, t, e))
        .collect();
    Ok(TotalsWalk {
        totals,
        estimated,
        folders,
    })
}

/// What a [`measure`] did to the census row of the bucket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CounterUpdate {
    /// A folder scan, or no census: the row is not its business.
    None,
    /// Some sizes were not known: the row keeps its value.
    KeptForEstimate,
    /// The row holds the scan totals, stamped (trusted by the quota).
    Stamped,
    /// The row holds the scan totals, not stamped: the bucket changed
    /// while the scan ran.
    WrittenUnstamped,
    /// The quota's scan was not quiet after its repeats: nothing written.
    Declined,
}

/// The outcome of a [`measure`].
pub(crate) struct Measurement {
    pub totals: SavingsTotals,
    pub counter: CounterUpdate,
}

/// What [`measure`] measures, and how it treats the census row.
pub(crate) struct MeasureSpec<'a> {
    pub bucket: &'a str,
    pub prefix: &'a str,
    /// The quota's scan: write the row only when the scan was quiet, and
    /// repeat a scan that was not ([`STAMP_REPEATS`] times at most). Else
    /// (an operator's scan) the row always takes the totals.
    pub quiet_only: bool,
    pub repeat_wait: Duration,
    pub run_id: i64,
}

/// THE measure of a `scan` job of kind `totals`: walk the folder, keep a
/// snapshot of it and of each folder below it, and for the whole bucket
/// replace the census row (see [`MeasureSpec::quiet_only`]). The snapshots
/// are kept after each pass, so a quota check reads the first one while
/// the repeats wait.
pub(crate) async fn measure(
    s3_state: &Arc<AppState>,
    spec: &MeasureSpec<'_>,
    mut on_page: impl FnMut(&SavingsTotals, u32),
) -> Result<Measurement, String> {
    let census = s3_state.census.as_deref();
    let mut passes = 0;
    loop {
        passes += 1;
        let started_at = crate::replication::current_unix_seconds();
        // The ticket marks the scan start: a write that lands while the
        // scan runs is kept on top of the scan result.
        let ticket = census
            .filter(|_| spec.prefix.is_empty())
            .map(|c| c.begin_scan(spec.bucket));
        let w = walk(s3_state, spec.bucket, spec.prefix, &mut on_page).await?;
        let now = crate::replication::current_unix_seconds();
        let Some(census) = census else {
            return Ok(Measurement {
                totals: w.totals,
                counter: CounterUpdate::None,
            });
        };
        let mut folders = Vec::with_capacity(w.folders.len() + 1);
        folders.push((spec.prefix.to_string(), w.totals, w.estimated));
        folders.extend(w.folders);
        census
            .save_snapshots(
                spec.bucket,
                &Measured {
                    scope: spec.prefix,
                    folders: &folders,
                    started_at,
                    scanned_at: now,
                    run_id: spec.run_id,
                },
            )
            .map_err(|e| format!("could not keep the snapshots: {e}"))?;
        let counter = match ticket {
            None => CounterUpdate::None,
            Some(_) if w.estimated => {
                warn!(
                    "Scan of '{}' is an estimate (unknown object sizes); the usage counter is kept",
                    spec.bucket
                );
                CounterUpdate::KeptForEstimate
            }
            Some(ticket) if spec.quiet_only => {
                match census.overwrite_from_quiet_scan(ticket, &w.totals, now) {
                    Ok(true) => CounterUpdate::Stamped,
                    Ok(false) => CounterUpdate::Declined,
                    Err(e) => return Err(format!("usage counter: {e}")),
                }
            }
            Some(ticket) => match census.overwrite_from_scan(ticket, &w.totals, now) {
                Ok(true) => CounterUpdate::Stamped,
                Ok(false) => CounterUpdate::WrittenUnstamped,
                Err(e) => return Err(format!("usage counter: {e}")),
            },
        };
        if counter == CounterUpdate::Declined && passes <= STAMP_REPEATS {
            debug!(bucket = %spec.bucket, "usage counter not stamped: a write changed the bucket or sat between its storage write and its record");
            census
                .wait_windows_closed(spec.bucket, spec.repeat_wait)
                .await;
            continue;
        }
        return Ok(Measurement {
            totals: w.totals,
            counter,
        });
    }
}

#[cfg(test)]
#[path = "scan_tests.rs"]
mod tests;
