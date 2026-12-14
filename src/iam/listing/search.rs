// SPDX-License-Identifier: BUSL-1.1

//! The key search of a bucket (issue #215): the keys under a prefix that
//! the caller may see and that a predicate keeps. It runs the S3 LIST's own
//! filtered scan ([`scan_visible`]), so it shows exactly the keys that a
//! LIST shows and spends its budget the way a LIST does.

use super::{scan_visible, Lister, ScanDeadline, Visibility};
use crate::deltaglider::EngineError;
use crate::iam::ListScope;
use crate::types::FileMetadata;

/// What one search call may spend.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SearchBudget {
    /// Visible keys one call examines. Counted in visible keys only, so
    /// where a call stops does not depend on the hidden keys.
    pub visible: usize,
    /// Backend requests one call may spend, as the LIST's scan counts them
    /// (`scan_cost`). Only a call that spends them all before `visible`
    /// stops on hidden keys: that is the LIST's own threshold.
    pub requests: usize,
    /// The most matches one call returns.
    pub matches: usize,
    pub deadline: ScanDeadline,
}

/// What one search call found.
#[derive(Debug, Default)]
pub(crate) struct SearchPage {
    /// The visible keys that the predicate keeps, in key order, with the
    /// metadata of the lite listing (stored sizes, no HEAD).
    pub matches: Vec<(String, FileMetadata)>,
    /// Visible keys examined in this call. A hidden key is never counted.
    pub scanned: usize,
    /// Backend requests the call spent (the last engine page can go past
    /// the budget by its own extra requests, never by a page).
    pub requests: usize,
    /// `None`: the listing ended. Else every key at or before this position
    /// was examined. It is the last examined visible key, unless the call
    /// stopped on hidden keys (budget or time); then it can name a hidden
    /// key, so it leaves the process only sealed.
    pub resume: Option<String>,
}

/// One search call: the visible keys under `prefix` after `cursor` that
/// `keep` keeps. The call stops after `budget.visible` visible keys, at
/// `budget.matches` matches (both at a visible key), or when the listing
/// ends; it stops on hidden keys only when the request budget or the time
/// runs out first. The next call goes on after [`SearchPage::resume`], so
/// a client that follows it gets every match once.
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
    // No filter: every key is visible, and the same scan reads it.
    let every = Visibility {
        iam: None,
        rules: None,
    };
    let filtered = Visibility::of(scope, rules, bucket);
    let stall = crate::config::test_seams::test_seams().search_stall_ms;
    if stall > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(stall)).await;
    }
    let vis = filtered.as_ref().unwrap_or(&every);
    let mut left = budget.requests;
    let scan = scan_visible(
        lister,
        bucket,
        prefix,
        None,
        cursor,
        vis,
        budget.visible,
        &mut left,
        None,
        Some(&budget.deadline),
    )
    .await?;
    let mut out = SearchPage {
        requests: budget.requests - left,
        ..SearchPage::default()
    };
    let found = scan.objects.len();
    let mut last: Option<String> = None;
    for (key, meta) in scan.objects.into_iter().take(budget.visible) {
        out.scanned += 1;
        last = Some(key.clone());
        if keep(&key) {
            out.matches.push((key, meta));
            if out.matches.len() >= budget.matches {
                out.resume = last;
                return Ok(out);
            }
        }
    }
    out.resume = if found > budget.visible || (scan.resume.is_some() && found >= budget.visible) {
        // Cut at a visible key: the same place whatever the hidden keys are.
        last
    } else {
        // The listing ended, or the budget or the time ran out first.
        scan.resume
    };
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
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

    /// `visible` keys a call, and a request budget of 10 pages of hidden keys.
    fn budget(visible: usize, matches: usize) -> SearchBudget {
        let soft = tokio::time::Instant::now() + Duration::from_secs(3600);
        SearchBudget {
            visible,
            requests: 10 + visible.div_ceil(1000),
            matches,
            deadline: ScanDeadline {
                soft,
                hard: soft + Duration::from_secs(1),
            },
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
        b: SearchBudget,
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
                b,
            )
            .await
            .unwrap();
            let read = lister.read.load(SeqCst) - before;
            assert!(
                page.requests <= b.requests,
                "a call keeps its request budget"
            );
            assert!(page.scanned <= b.visible && page.matches.len() <= b.matches);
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

    /// A bucket as a sorted list of keys, read in engine pages.
    pub(crate) struct VecLister(pub(crate) Vec<String>);

    impl Lister for VecLister {
        async fn list(
            &self,
            _bucket: &str,
            prefix: &str,
            _delimiter: Option<&str>,
            max_keys: u32,
            cursor: Option<&str>,
            _metadata: bool,
        ) -> Result<ListObjectsPage, EngineError> {
            let mut rest = self
                .0
                .iter()
                .filter(|k| k.starts_with(prefix) && cursor.is_none_or(|c| k.as_str() > c));
            let objects: Vec<(String, FileMetadata)> = rest
                .by_ref()
                .take(max_keys as usize)
                .map(|k| {
                    let meta = FileMetadata::new_passthrough(
                        k.clone(),
                        String::new(),
                        String::new(),
                        1,
                        None,
                    );
                    (k.clone(), meta)
                })
                .collect();
            let is_truncated = rest.next().is_some();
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

    /// What a client sees of every call of a whole search: the matches,
    /// `scanned`, whether it is complete, and where it stopped.
    async fn search_all<L: Lister>(
        lister: &L,
        scope: &ListScope,
        keep: impl Fn(&str) -> bool + Sync + Copy,
        visible: usize,
        matches: usize,
    ) -> Vec<(Vec<String>, usize, bool, Option<String>)> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let page = search_keys_for_caller(
                lister,
                "b",
                "",
                Some(scope),
                None,
                cursor.as_deref(),
                keep,
                budget(visible, matches),
            )
            .await
            .unwrap();
            let keys = page.matches.into_iter().map(|(k, _)| k).collect();
            out.push((
                keys,
                page.scanned,
                page.resume.is_none(),
                page.resume.clone(),
            ));
            match page.resume {
                Some(next) => cursor = Some(next),
                None => return out,
            }
        }
    }

    /// 3000 visible keys `k/NNNNNa`, and `hidden(i)` hidden keys `k/NNNNNh…`
    /// after the visible key `i`.
    fn with_hidden_runs(hidden: impl Fn(usize) -> usize) -> VecLister {
        let mut keys = Vec::new();
        for i in 0..3000 {
            keys.push(format!("k/{i:05}a"));
            for j in 0..hidden(i) {
                keys.push(format!("k/{i:05}h{j:05}"));
            }
        }
        keys.sort();
        VecLister(keys)
    }

    /// Two buckets with the same visible keys and other hidden runs (below
    /// the threshold) give the same answer to every call of a search: the
    /// matches, `scanned`, `complete`, and where each call stops.
    #[tokio::test]
    async fn bisecting_hidden_runs_gives_no_signal() {
        let scope = scoped(vec![rule("Allow", &["b/*"]), rule("Deny", &["b/k/*h*"])]);
        let buckets = [
            with_hidden_runs(|_| 0),
            with_hidden_runs(|i| if i % 97 == 3 { 450 } else { 0 }),
            with_hidden_runs(|i| if i == 10 { 2500 } else { i % 5 }),
        ];
        let mut answers = Vec::new();
        for lister in &buckets {
            answers.push(search_all(lister, &scope, |k| k.contains('7'), 700, 40).await);
        }
        assert!(answers[0].len() > 5, "many calls: {}", answers[0].len());
        assert_eq!(answers[0], answers[1], "a hidden run shows");
        assert_eq!(answers[0], answers[2], "a hidden run shows");
    }

    /// Many small calls give each visible key once, in LIST order, for a
    /// prefix scope and a Deny carve-out. (The parity with the S3 LIST's
    /// decision: `object_search::tests::a_search_sees_exactly_the_keys_a_list_sees`.)
    #[tokio::test]
    async fn many_small_calls_give_every_visible_key_once() {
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
                let calls = run_to_end(&lister, Some(scope), prefix, keep, budget(700, 40)).await;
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
        let calls = run_to_end(&lister, Some(&scope), "", holds("0"), budget(20_000, 500)).await;
        let read: usize = calls.iter().map(|c| c.2).sum();
        assert_eq!(read, 100, "only k/00012xx is read");
        assert!(calls
            .iter()
            .flat_map(|c| &c.0)
            .all(|k| k.starts_with("k/00012")));
    }

    /// A run of hidden keys longer than the request budget gives calls with
    /// no match and no visible key that still go on; each reads the pages
    /// its budget holds.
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
        let b = SearchBudget {
            requests: 25,
            ..budget(20_000, 500)
        };
        let calls = run_to_end(&lister, Some(&scope), "", holds("6"), b).await;
        assert_eq!((calls[0].0.len(), calls[0].1, calls[0].2), (0, 0, 25_000));
        assert_eq!((calls[1].0.len(), calls[1].1, calls[1].2), (0, 0, 25_000));
        assert!(calls[2].1 > 0, "the third call reaches the visible keys");
        let got: Vec<String> = calls.iter().flat_map(|c| c.0.clone()).collect();
        let want: Vec<String> = (60_000..70_000)
            .map(key)
            .filter(|k| k.contains('6'))
            .collect();
        assert_eq!(got, want);
    }

    /// A million keys: every call examines at most 20,000 keys and returns
    /// at most the match cap, and the cursor resumes with no gap and no repeat.
    #[tokio::test]
    async fn a_million_keys_resume_without_a_gap_or_a_repeat() {
        let lister = range(1_000_000);
        let calls = run_to_end(&lister, None, "", holds("77"), budget(20_000, 500)).await;
        assert!(calls.iter().all(|c| c.1 <= 20_000 && c.2 <= 20_000));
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

    /// No engine page starts after the soft deadline, and the first page
    /// always runs, so a slow backend still moves the cursor.
    #[tokio::test(start_paused = true)]
    async fn a_call_stops_at_its_deadline() {
        let mut lister = range(1_000_000);
        lister.page_delay = Some(Duration::from_millis(300));
        let now = tokio::time::Instant::now();
        let b = SearchBudget {
            deadline: ScanDeadline {
                soft: now + Duration::from_secs(2),
                hard: now + Duration::from_secs(3),
            },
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
        let now = tokio::time::Instant::now();
        let late = SearchBudget {
            deadline: ScanDeadline {
                soft: now,
                hard: now,
            },
            ..b
        };
        let page = search_keys_for_caller(&lister, "b", "", None, None, None, holds("x"), late)
            .await
            .unwrap();
        assert_eq!(lister.pages.load(SeqCst), 8, "the first page runs");
        assert_eq!(page.resume, Some(key(999)));
    }

    /// A page that runs past the hard deadline is dropped: the call ends at
    /// it with what it read, and the next call reads that page again.
    #[tokio::test(start_paused = true)]
    async fn a_page_past_the_hard_deadline_is_dropped() {
        let mut lister = range(1_000_000);
        lister.page_delay = Some(Duration::from_millis(1500));
        let start = tokio::time::Instant::now();
        let b = SearchBudget {
            deadline: ScanDeadline {
                soft: start + Duration::from_secs(2),
                hard: start + Duration::from_millis(2500),
            },
            ..budget(1_000_000, 500)
        };
        let page = search_keys_for_caller(&lister, "b", "", None, None, None, holds("x"), b)
            .await
            .unwrap();
        assert_eq!(start.elapsed(), Duration::from_millis(2500));
        assert_eq!(page.resume, Some(key(999)), "the second page is dropped");
        assert_eq!(page.scanned, 1000);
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
