// SPDX-License-Identifier: BUSL-1.1

//! The key search of a bucket (issue #215): the keys under a prefix that
//! the caller may see and that a predicate keeps, read from lite pages
//! under a budget of keys read and of time. It filters with the S3 LIST's
//! [`Visibility`], so it shows exactly the keys that a LIST shows.

use super::{list_targets, range_is_past, ListTarget, Lister, Visibility};
use crate::deltaglider::EngineError;
use crate::iam::ListScope;
use crate::types::FileMetadata;

/// What one search call may spend.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SearchBudget {
    /// Keys read from the backend, hidden ones included.
    pub keys: usize,
    /// No engine page starts at or after this time (the first page always runs).
    pub deadline: tokio::time::Instant,
    /// The most matches one call returns.
    pub matches: usize,
}

/// What one search call found.
#[derive(Debug, Default)]
pub(crate) struct SearchPage {
    /// The visible keys that the predicate keeps, in key order, with the
    /// metadata of the lite listing (stored sizes, no HEAD).
    pub matches: Vec<(String, FileMetadata)>,
    /// Visible keys read in this call. A hidden key is never counted: the
    /// count must not tell how many keys the caller cannot see.
    pub scanned: usize,
    /// Keys the backend returned in this call, hidden ones included (the
    /// rest of a page that the match cap cut too): at most `SearchBudget::keys`.
    pub read: usize,
    /// `None`: the listing ended. Else every key at or before this position
    /// was read; it can name a hidden key, so it leaves the process only sealed.
    pub resume: Option<String>,
}

/// The engine pages of a search: the S3 LIST's targets with no delimiter
/// (only scans), or the request prefix when no visible prefix is valid.
fn scan_prefixes(bucket: &str, prefix: &str, vis: Option<&Visibility<'_>>) -> Vec<String> {
    let Some(vis) = vis else {
        return vec![prefix.to_string()];
    };
    let visible = vis.visible_prefixes(bucket);
    let scans: Vec<String> = list_targets(prefix, None, &visible)
        .into_iter()
        .filter_map(|t| match t {
            ListTarget::Scan(p) => Some(p),
            // No delimiter folds nothing: `list_targets` gives only scans.
            ListTarget::Rollup { .. } => None,
        })
        .collect();
    if scans
        .iter()
        .all(|p| crate::types::ObjectKey::validate_prefix(p).is_ok())
    {
        scans
    } else {
        // A policy literal the engine refuses as a prefix: scan the request.
        vec![prefix.to_string()]
    }
}

/// One search call: the visible keys under `prefix` after `cursor` that
/// `keep` keeps, until the listing ends, `budget` runs out, or the call
/// holds `budget.matches` of them. Every key is read once per call; the
/// next call goes on after [`SearchPage::resume`], so a client that
/// follows it gets every match once.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn search_keys_for_caller<L, K>(
    lister: &L,
    bucket: &str,
    prefix: &str,
    scope: Option<&ListScope>,
    rules: Option<&crate::admission::ResourceRules>,
    cursor: Option<&str>,
    keep: K,
    budget: SearchBudget,
) -> Result<SearchPage, EngineError>
where
    L: Lister,
    K: Fn(&str) -> bool + Sync,
{
    let vis = Visibility::of(scope, rules, bucket);
    let mut out = SearchPage::default();
    let mut position: Option<String> = cursor.map(str::to_string);
    let mut first = true;
    for scan_prefix in scan_prefixes(bucket, prefix, vis.as_ref()) {
        if range_is_past(&scan_prefix, position.as_deref()) {
            continue;
        }
        loop {
            let room = budget.keys.saturating_sub(out.read);
            if !first && (room == 0 || tokio::time::Instant::now() >= budget.deadline) {
                out.resume = position;
                return Ok(out);
            }
            first = false;
            let page_keys = room.clamp(1, super::FILTERED_SCAN_PAGE_KEYS as usize) as u32;
            let (page, _) = lister
                .list_lite(bucket, &scan_prefix, None, page_keys, position.as_deref())
                .await?;
            let more = page.is_truncated && page.next_continuation_token.is_some();
            out.read += page.objects.len();
            for (key, meta) in page.objects {
                position = Some(key.clone());
                if !vis.as_ref().is_none_or(|v| v.sees_key(bucket, &key)) {
                    continue;
                }
                out.scanned += 1;
                if keep(&key) {
                    out.matches.push((key, meta));
                    if out.matches.len() >= budget.matches {
                        out.resume = position;
                        return Ok(out);
                    }
                }
            }
            if !more {
                break;
            }
            position = page.next_continuation_token;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deltaglider::ListObjectsPage;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use std::time::Duration;

    /// A virtual bucket of `n` sorted keys `k/0000000`..: pages are made on
    /// demand, so a million keys cost no memory.
    struct RangeLister {
        n: usize,
        /// Hidden-or-not does not matter here: every key read is counted.
        read: AtomicUsize,
        pages: AtomicUsize,
        page_delay: Option<Duration>,
    }

    fn key(i: usize) -> String {
        format!("k/{i:07}")
    }

    fn range(n: usize) -> RangeLister {
        RangeLister {
            n,
            read: AtomicUsize::new(0),
            pages: AtomicUsize::new(0),
            page_delay: None,
        }
    }

    impl Lister for RangeLister {
        async fn list(
            &self,
            _bucket: &str,
            prefix: &str,
            _delimiter: Option<&str>,
            max_keys: u32,
            cursor: Option<&str>,
            _metadata: bool,
        ) -> Result<ListObjectsPage, EngineError> {
            if let Some(d) = self.page_delay {
                tokio::time::sleep(d).await;
            }
            self.pages.fetch_add(1, SeqCst);
            // The first index whose key is at or after the prefix and after the cursor.
            let lower = |pred: &dyn Fn(&str) -> bool| {
                let (mut lo, mut hi) = (0, self.n);
                while lo < hi {
                    let mid = (lo + hi) / 2;
                    if pred(&key(mid)) {
                        lo = mid + 1;
                    } else {
                        hi = mid;
                    }
                }
                lo
            };
            let start = lower(&|k| k < prefix).max(cursor.map_or(0, |c| lower(&|k| k <= c)));
            let mut objects = Vec::new();
            let mut i = start;
            while i < self.n && objects.len() < max_keys as usize {
                let k = key(i);
                if !k.starts_with(prefix) {
                    break;
                }
                let meta =
                    FileMetadata::new_passthrough(k.clone(), String::new(), String::new(), 1, None);
                objects.push((k, meta));
                i += 1;
            }
            self.read.fetch_add(objects.len(), SeqCst);
            let is_truncated = i < self.n && key(i).starts_with(prefix);
            Ok(ListObjectsPage {
                next_continuation_token: is_truncated
                    .then(|| objects.last().map(|(k, _)| k.clone()))
                    .flatten(),
                objects,
                common_prefixes: Vec::new(),
                is_truncated,
                facts_missing_keys: Vec::new(),
            })
        }
    }

    fn rule(effect: &str, resources: &[&str]) -> crate::iam::Permission {
        crate::iam::Permission {
            id: 0,
            effect: effect.into(),
            actions: vec!["read".into(), "list".into()],
            resources: resources.iter().map(|s| s.to_string()).collect(),
            conditions: None,
        }
    }

    fn scoped(perms: Vec<crate::iam::Permission>) -> ListScope {
        ListScope::Filtered {
            user: std::sync::Arc::new(crate::iam::AuthenticatedUser::new("u", "AK", perms)),
            context: Box::new(iam_rs::Context::new()),
        }
    }

    fn budget(keys: usize, matches: usize) -> SearchBudget {
        SearchBudget {
            keys,
            deadline: tokio::time::Instant::now() + Duration::from_secs(3600),
            matches,
        }
    }

    fn holds(q: &'static str) -> impl Fn(&str) -> bool + Sync + Copy {
        move |k: &str| k.contains(q)
    }

    /// Every call of a whole search: (matches, scanned, keys read by the backend).
    async fn run_to_end<K: Fn(&str) -> bool + Sync + Copy>(
        lister: &RangeLister,
        scope: Option<&ListScope>,
        prefix: &str,
        keep: K,
        keys: usize,
        matches: usize,
    ) -> Vec<(Vec<String>, usize, usize)> {
        let mut calls = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let before = lister.read.load(SeqCst);
            let page = search_keys_for_caller(
                lister,
                "b",
                prefix,
                scope,
                None,
                cursor.as_deref(),
                keep,
                budget(keys, matches),
            )
            .await
            .unwrap();
            let read = lister.read.load(SeqCst) - before;
            assert_eq!(read, page.read, "the call counts what the backend read");
            assert!(read <= keys, "a call reads at most its key budget: {read}");
            calls.push((
                page.matches.into_iter().map(|(k, _)| k).collect(),
                page.scanned,
                read,
            ));
            match page.resume {
                Some(next) => {
                    assert!(
                        cursor.as_deref() < Some(next.as_str()),
                        "the cursor moves on"
                    );
                    cursor = Some(next);
                }
                None => return calls,
            }
            assert!(calls.len() < 10_000, "the search ends");
        }
    }

    /// Every key the S3 LIST shows the caller under `prefix`, through
    /// `list_page_for_caller` page by page.
    async fn listed(lister: &RangeLister, scope: Option<&ListScope>, prefix: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let got = super::super::list_page_for_caller(
                lister,
                "b",
                prefix,
                None,
                1000,
                cursor.as_deref(),
                false,
                scope,
                None,
                usize::MAX,
                None,
            )
            .await
            .unwrap();
            out.extend(got.page.objects.into_iter().map(|(k, _)| k));
            match got
                .page
                .next_continuation_token
                .filter(|_| got.page.is_truncated)
            {
                Some(next) => cursor = Some(next),
                None => return out,
            }
        }
    }

    /// The search shows exactly what the S3 LIST shows, for a prefix-scoped
    /// user and a user with a Deny carve-out, over many small calls.
    #[tokio::test]
    async fn a_search_sees_exactly_the_keys_a_list_sees() {
        let lister = range(12_000);
        let scopes = [
            (
                "prefix-scoped",
                scoped(vec![rule("Allow", &["b/k/0001*", "b/k/00090*"])]),
            ),
            (
                "deny carve-out",
                scoped(vec![
                    rule("Allow", &["b/*"]),
                    rule("Deny", &["b/k/0003*", "b/k/00071*"]),
                ]),
            ),
        ];
        let keep = |k: &str| k.ends_with('7') || k.contains("55");
        for (name, scope) in &scopes {
            for prefix in ["", "k/", "k/0001", "k/0003"] {
                let want: Vec<String> = listed(&lister, Some(scope), prefix)
                    .await
                    .into_iter()
                    .filter(|k| keep(k))
                    .collect();
                let calls = run_to_end(&lister, Some(scope), prefix, keep, 700, 40).await;
                let got: Vec<String> = calls.iter().flat_map(|c| c.0.clone()).collect();
                assert_eq!(got, want, "{name} under {prefix:?}");
                let seen: usize = calls.iter().map(|c| c.1).sum();
                assert_eq!(
                    seen,
                    listed(&lister, Some(scope), prefix).await.len(),
                    "{name}"
                );
            }
        }
    }

    /// A prefix-scoped user's search reads only its visible prefixes.
    #[tokio::test]
    async fn a_prefix_scoped_search_reads_only_its_prefixes() {
        let lister = range(100_000);
        let scope = scoped(vec![rule("Allow", &["b/k/00012*"])]);
        let calls = run_to_end(&lister, Some(&scope), "", holds("0"), 20_000, 500).await;
        let read: usize = calls.iter().map(|c| c.2).sum();
        assert_eq!(read, 100, "only k/00012xx is read");
        assert!(calls
            .iter()
            .flat_map(|c| &c.0)
            .all(|k| k.starts_with("k/00012")));
    }

    /// A run of hidden keys gives calls with no match and no visible key
    /// that still go on, each inside the budget; one call reads every
    /// empty filtered page its budget holds.
    #[tokio::test]
    async fn a_hidden_run_gives_empty_calls_that_go_on() {
        let lister = range(70_000);
        let scope = scoped(vec![
            rule("Allow", &["b/*"]),
            rule(
                "Deny",
                &[
                    "b/k/000*", "b/k/001*", "b/k/002*", "b/k/003*", "b/k/004*", "b/k/005*",
                ],
            ),
        ]);
        let calls = run_to_end(&lister, Some(&scope), "", holds("6"), 20_000, 500).await;
        assert_eq!((calls[0].0.len(), calls[0].1, calls[0].2), (0, 0, 20_000));
        assert_eq!((calls[1].0.len(), calls[1].1, calls[1].2), (0, 0, 20_000));
        assert!(calls.iter().all(|c| c.2 <= 20_000));
        let got: Vec<String> = calls.iter().flat_map(|c| c.0.clone()).collect();
        let want: Vec<String> = (60_000..70_000)
            .map(key)
            .filter(|k| k.contains('6'))
            .collect();
        assert_eq!(got, want);
    }

    /// A million keys: every call reads at most the key budget and returns
    /// at most the match cap, and the cursor resumes with no gap and no repeat.
    #[tokio::test]
    async fn a_million_keys_resume_without_a_gap_or_a_repeat() {
        let lister = range(1_000_000);
        let calls = run_to_end(&lister, None, "", holds("77"), 20_000, 500).await;
        assert!(calls.iter().all(|c| c.2 <= 20_000 && c.0.len() <= 500));
        assert!(calls.iter().any(|c| c.0.len() == 500), "the cap is reached");
        let got: Vec<String> = calls.into_iter().flat_map(|c| c.0).collect();
        let want: Vec<String> = (0..1_000_000)
            .map(key)
            .filter(|k| k.contains("77"))
            .collect();
        assert_eq!(got.len(), want.len());
        assert!(got == want, "no gap, no repeat, in key order");
    }

    /// The match cap stops a call at its last match; the next call starts
    /// right after it.
    #[tokio::test]
    async fn the_match_cap_stops_at_the_last_match() {
        let lister = range(1000);
        let page = search_keys_for_caller(
            &lister,
            "b",
            "",
            None,
            None,
            None,
            holds("1"),
            budget(20_000, 3),
        )
        .await
        .unwrap();
        let got: Vec<&str> = page.matches.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(got, ["k/0000001", "k/0000010", "k/0000011"]);
        assert_eq!(page.resume.as_deref(), Some("k/0000011"));
        assert_eq!(page.scanned, 12);
    }

    /// No engine page starts after the deadline, and the first page always
    /// runs, so a slow backend still moves the cursor.
    #[tokio::test(start_paused = true)]
    async fn a_call_stops_at_its_deadline() {
        let mut lister = range(1_000_000);
        lister.page_delay = Some(Duration::from_millis(300));
        let b = SearchBudget {
            deadline: tokio::time::Instant::now() + Duration::from_secs(2),
            ..budget(1_000_000, 500)
        };
        let page = search_keys_for_caller(&lister, "b", "", None, None, None, holds("x"), b)
            .await
            .unwrap();
        assert_eq!(
            lister.pages.load(SeqCst),
            7,
            "pages start at 0, 0.3 .. 1.8 s"
        );
        assert_eq!(page.resume, Some(key(6999)));
        let late = SearchBudget {
            deadline: tokio::time::Instant::now(),
            ..b
        };
        let page = search_keys_for_caller(&lister, "b", "", None, None, None, holds("x"), late)
            .await
            .unwrap();
        assert_eq!(lister.pages.load(SeqCst), 8, "the first page runs");
        assert_eq!(page.resume, Some(key(999)));
    }

    /// A dropped call (the client went away) reads nothing more: the scan
    /// runs in the request's future, never in a spawned task.
    #[tokio::test(start_paused = true)]
    async fn a_dropped_call_stops_the_scan() {
        let mut lister = range(1_000_000);
        lister.page_delay = Some(Duration::from_secs(1));
        let call = search_keys_for_caller(
            &lister,
            "b",
            "",
            None,
            None,
            None,
            holds("x"),
            budget(1_000_000, 500),
        );
        assert!(tokio::time::timeout(Duration::from_millis(2500), call)
            .await
            .is_err());
        let pages = lister.pages.load(SeqCst);
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(lister.pages.load(SeqCst), pages);
        assert_eq!(pages, 2);
    }
}
