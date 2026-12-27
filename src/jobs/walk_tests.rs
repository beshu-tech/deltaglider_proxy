// SPDX-License-Identifier: BUSL-1.1

//! The walk driver on canned pages: what it asks of a step, in which order.

use super::*;
use crate::config_db::job_store::current_unix_seconds;
use crate::config_db::JobsDb;
use proptest::prelude::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::sync::Mutex;

/// A step over canned pages that records what the walk asked of it.
#[derive(Default)]
struct Fake {
    /// token → page (`None` = the first page).
    pages: std::collections::HashMap<Option<String>, Page<String>>,
    /// token → (failure, how many more listings of it fail).
    fail: std::sync::Mutex<std::collections::HashMap<String, (ListFailure, u32)>>,
    log: std::sync::Mutex<Vec<String>>,
    /// Each item takes this long.
    object_ms: u64,
    /// The item whose outcome stops the walk.
    stop_at: Option<&'static str>,
    /// The item that meets a throttling backend.
    throttle_at: Option<&'static str>,
    /// More items that meet a throttling backend.
    throttle_also: &'static [&'static str],
    /// A walk that stores bytes: no item starts once this many ran (the
    /// disk turned critical); `None`: never.
    refuse_after: Option<usize>,
    disk_critical: AtomicBool,
    in_flight: AtomicUsize,
    /// How many items started.
    started: AtomicUsize,
    peak: AtomicUsize,
    /// The lease that the first save loses (a refused renewal).
    lose_on_save: Option<tokio::sync::watch::Sender<bool>>,
    /// The lease that the item of this name loses while it runs.
    lose_at: Option<(&'static str, tokio::sync::watch::Sender<bool>)>,
}

/// What the work on one item of the fake ended in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Done {
    Ok,
    /// The outcome stops the walk.
    Stop,
    Throttled,
    /// A throttled item that the walk gave up on: it settles as the item's failure.
    GaveUp,
}

impl Fake {
    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
    fn push(&self, line: String) {
        self.log.lock().unwrap().push(line);
    }
    fn fail_listing(&self, token: &str, failure: ListFailure, times: u32) {
        self.fail
            .lock()
            .unwrap()
            .insert(token.to_string(), (failure, times));
    }
}

fn page(keys: &[&str], next: Option<&str>) -> Page<String> {
    Page {
        items: keys.iter().map(|k| k.to_string()).collect(),
        is_truncated: next.is_some(),
        next_token: next.map(str::to_string),
    }
}

impl WalkStep for Fake {
    type Item = String;
    type Done = Done;

    async fn list(&mut self, token: Option<&str>) -> Result<Page<String>, ListError> {
        self.push(format!("list {token:?}"));
        if let Some((failure, left)) = self
            .fail
            .lock()
            .unwrap()
            .get_mut(token.unwrap_or(""))
            .filter(|(_, left)| *left > 0)
        {
            *left -= 1;
            return Err(ListError {
                failure: *failure,
                message: format!("{failure:?}"),
            });
        }
        let p = &self.pages[&token.map(str::to_string)];
        Ok(Page {
            items: p.items.clone(),
            is_truncated: p.is_truncated,
            next_token: p.next_token.clone(),
        })
    }
    async fn restart(&mut self) -> Result<(), Stop> {
        self.push("restart".into());
        self.save(None).await
    }
    async fn save(&mut self, token: Option<&str>) -> Result<(), Stop> {
        self.push(format!("save {token:?}"));
        if let Some(lease) = &self.lose_on_save {
            let _ = lease.send(false);
        }
        Ok(())
    }
    async fn mid_page(&mut self, token: Option<&str>) -> Result<(), Stop> {
        self.push(format!("mid {token:?}"));
        Ok(())
    }
    fn refused(&self) -> Option<String> {
        self.disk_critical
            .load(Ordering::SeqCst)
            .then(|| "the disk is critical".to_string())
    }
    async fn object(&self, key: &String) -> Done {
        self.started.fetch_add(1, Ordering::SeqCst);
        let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(now, Ordering::SeqCst);
        if self.object_ms > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(self.object_ms)).await;
        }
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        self.push(format!("ran {key}"));
        let ran = self.log().iter().filter(|l| l.starts_with("ran ")).count();
        if self.refuse_after.is_some_and(|n| ran >= n) {
            self.disk_critical.store(true, Ordering::SeqCst);
        }
        if let Some((at, lease)) = &self.lose_at {
            if at == key {
                let _ = lease.send(false);
            }
        }
        if self.throttle_at == Some(key.as_str()) || self.throttle_also.contains(&key.as_str()) {
            Done::Throttled
        } else if self.stop_at == Some(key.as_str()) {
            Done::Stop
        } else {
            Done::Ok
        }
    }
    fn stops(done: &Done) -> bool {
        *done == Done::Stop
    }
    fn unfinished(done: &Done) -> Option<String> {
        (*done == Done::Throttled).then(|| "SlowDown".to_string())
    }
    fn tries_id(&self, key: &String) -> Option<String> {
        Some(key.clone())
    }
    fn give_up(done: Done, _why: &str) -> Result<Done, Done> {
        if done == Done::Throttled {
            Ok(Done::GaveUp)
        } else {
            Err(done)
        }
    }
    async fn settle_aside(&mut self, key: &String, _done: Done) -> Result<(), Stop> {
        self.push(format!("aside {key}"));
        Ok(())
    }
    async fn settle(&mut self, key: &String, done: Done) -> Result<(), Stop> {
        self.push(format!("obj {key}"));
        if done == Done::Stop {
            Err(Stop::Failed(format!("{key} failed")))
        } else {
            Ok(())
        }
    }
}

/// The walk's log without the `ran` lines (their order across concurrent
/// items is not fixed).
fn settled(f: &Fake) -> Vec<String> {
    f.log()
        .into_iter()
        .filter(|l| !l.starts_with("ran "))
        .collect()
}

struct Db {
    db: Arc<Mutex<JobsDb>>,
    id: i64,
    control: Control,
}

fn db() -> Db {
    db_with(crate::background::LeaseAlive::always())
}

fn db_with(lease: crate::background::LeaseAlive) -> Db {
    let db = JobsDb::in_memory("t").unwrap();
    let id = db
        .jobs()
        .oneoff_create("reencrypt", "b", "objects", None, "admin", 1)
        .unwrap()
        .unwrap();
    db.jobs()
        .oneoff_claim_next(None, "inst", current_unix_seconds(), 60)
        .unwrap()
        .unwrap();
    let db = Arc::new(Mutex::new(db));
    Db {
        control: Control::of_run(db.clone(), id, lease),
        db,
        id,
    }
}

impl Db {
    fn walk(&self, resume: Option<&str>, check_every: Option<usize>) -> ObjectWalk<'_> {
        ObjectWalk {
            control: Some(&self.control),
            resume: resume.map(str::to_string),
            check_every,
            concurrency: 4,
            ..ObjectWalk::new("test walk", OnBudget::Fail("budget"))
        }
    }
}

fn two_pages() -> Fake {
    let mut f = Fake::default();
    f.pages.insert(None, page(&["a", "b"], Some("b")));
    f.pages.insert(Some("b".into()), page(&["c"], None));
    f
}

/// A walk that stores bytes defers while its disk is critical: no item
/// starts after the refusal (asked before EACH item), the items that ran are
/// settled, and the cursor stays on the page (it is done again on resume).
#[tokio::test]
async fn a_walk_that_stores_defers_before_the_next_item_and_saves_no_cursor() {
    let d = db();
    let mut f = two_pages();
    f.refuse_after = Some(1);
    let one_at_a_time = ObjectWalk {
        concurrency: 1,
        ..d.walk(None, None)
    };
    let err = one_at_a_time.run(&mut f).await.unwrap_err();
    assert_eq!(err, Stop::Deferred("the disk is critical".into()));
    let log = settled(&f);
    assert!(log.contains(&"obj a".to_string()), "{log:?}");
    assert!(
        !log.contains(&"obj b".to_string()),
        "b never started: {log:?}"
    );
    assert!(
        !log.iter().any(|l| l.starts_with("save ")),
        "the page is not saved: {log:?}"
    );
    assert_eq!(log.last().unwrap(), "mid None", "progress kept: {log:?}");
    // Several in flight: the ones started finish, none starts after.
    let mut f = two_pages();
    f.object_ms = 20;
    f.refuse_after = Some(2);
    let err = d.walk(None, None).run(&mut f).await.unwrap_err();
    assert!(matches!(err, Stop::Deferred(_)), "{err:?}");
    assert!(!f.log().contains(&"ran c".to_string()));
    // No refusal: the walk runs to its end.
    let mut f = two_pages();
    d.walk(None, None).run(&mut f).await.unwrap();
}

#[tokio::test]
async fn walks_every_page_and_saves_each_cursor() {
    let d = db();
    let mut f = two_pages();
    let end = d.walk(None, None).run(&mut f).await.unwrap();
    assert!(!end.budget_spent);
    assert_eq!(
        settled(&f),
        [
            "list None",
            "obj a",
            "obj b",
            "save Some(\"b\")",
            "list Some(\"b\")",
            "obj c",
            "save None",
        ]
    );
}

/// A refused token (an InvalidArgument / not-found class error) on the
/// first page of a resumed walk restarts it at page 0, saved first.
#[tokio::test]
async fn a_refused_resume_token_restarts_at_page_zero_and_saves_first() {
    let d = db();
    let mut f = two_pages();
    f.fail_listing("stale", ListFailure::Token, u32::MAX);
    f.pages.insert(Some("stale".into()), page(&[], None));
    d.walk(Some("stale"), None).run(&mut f).await.unwrap();
    assert_eq!(
        &settled(&f)[..4],
        ["list Some(\"stale\")", "restart", "save None", "list None"]
    );
    // A later page with a refused listing is a run error, not a restart.
    let mut f = two_pages();
    f.fail_listing("b", ListFailure::Token, u32::MAX);
    let err = d.walk(None, None).run(&mut f).await.unwrap_err();
    assert_eq!(err, Stop::Failed("Token".into()));
}

/// jobs-14: a timeout on the first page of a resumed walk is not the
/// token's fault (engine tokens are keys): the page is listed again with
/// the same token.
#[tokio::test]
async fn a_transient_listing_error_is_retried_with_the_same_token() {
    let d = db();
    let mut f = two_pages();
    f.fail_listing("b", ListFailure::Transient, 1);
    d.walk(Some("b"), None).run(&mut f).await.unwrap();
    assert_eq!(
        settled(&f),
        ["list Some(\"b\")", "list Some(\"b\")", "obj c", "save None"],
        "the same page is listed again, nothing restarts"
    );
    let mut f = two_pages();
    f.fail_listing("b", ListFailure::Transient, 2);
    d.walk(None, None).run(&mut f).await.unwrap();
    assert_eq!(
        settled(&f)
            .iter()
            .filter(|l| *l == "list Some(\"b\")")
            .count(),
        3
    );
    let mut f = two_pages();
    f.fail_listing("b", ListFailure::Fatal, 1);
    let err = d.walk(Some("b"), None).run(&mut f).await.unwrap_err();
    assert_eq!(err, Stop::Failed("Fatal".into()));
    assert!(!f.log().contains(&"restart".to_string()), "{:?}", f.log());
}

/// A listing that keeps failing transiently fails the walk as TRANSIENT,
/// after `LIST_ATTEMPTS` listings of the same page.
#[tokio::test]
async fn a_listing_that_keeps_failing_transiently_fails_as_transient() {
    let d = db();
    let mut f = two_pages();
    f.fail_listing("", ListFailure::Transient, u32::MAX);
    let err = d.walk(None, None).run(&mut f).await.unwrap_err();
    assert_eq!(err, Stop::FailedTransient("Transient".into()));
    assert_eq!(f.log().len(), LIST_ATTEMPTS as usize, "{:?}", f.log());
}

/// jobs-17: the items of a page run `concurrency` at a time; their
/// outcomes are still settled in page order, and the page is saved after
/// all of them.
#[tokio::test]
async fn a_page_runs_its_items_four_at_a_time() {
    let d = db();
    let mut f = Fake {
        object_ms: 30,
        ..Fake::default()
    };
    let keys = ["k0", "k1", "k2", "k3", "k4", "k5", "k6", "k7"];
    f.pages.insert(None, page(&keys, None));
    d.walk(None, None).run(&mut f).await.unwrap();
    assert_eq!(f.peak.load(Ordering::SeqCst), 4);
    let mut want: Vec<String> = vec!["list None".into()];
    want.extend(keys.iter().map(|k| format!("obj {k}")));
    want.push("save None".into());
    assert_eq!(settled(&f), want);
}

/// An outcome that stops the walk starts no further item, and the items
/// before it are settled.
#[tokio::test]
async fn an_item_that_stops_the_walk_starts_no_more_items() {
    let d = db();
    let mut f = Fake {
        stop_at: Some("k1"),
        ..Fake::default()
    };
    let keys: Vec<String> = (0..12).map(|i| format!("k{i}")).collect();
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    f.pages.insert(None, page(&keys, None));
    let w = ObjectWalk {
        concurrency: 1,
        ..d.walk(None, None)
    };
    let err = w.run(&mut f).await.unwrap_err();
    assert_eq!(err, Stop::Failed("k1 failed".into()));
    assert_eq!(settled(&f), ["list None", "obj k0", "obj k1", "mid None"]);
    assert_eq!(
        f.log().iter().filter(|l| l.starts_with("ran ")).count(),
        2,
        "{:?}",
        f.log()
    );
}

/// A throttled item is never settled, nor any item after it (in turn or at
/// once): the cursor stays before the page and the walk ends transient.
#[tokio::test]
async fn a_throttled_item_is_never_settled_and_the_cursor_stays() {
    for concurrency in [1, 4] {
        let d = db();
        let mut f = Fake {
            throttle_at: Some("k2"),
            ..Fake::default()
        };
        f.pages
            .insert(None, page(&["k0", "k1", "k2", "k3"], Some("t")));
        f.pages.insert(Some("t".into()), page(&["k4"], None));
        let w = ObjectWalk {
            concurrency,
            ..d.walk(None, None)
        };
        let err = w.run(&mut f).await.unwrap_err();
        assert_eq!(
            err,
            Stop::FailedTransient("SlowDown".into()),
            "{concurrency}"
        );
        // The item that ran beside it (k3) is kept aside, never settled.
        let want: &[&str] = if concurrency == 1 {
            &["list None", "obj k0", "obj k1", "mid None"]
        } else {
            &["list None", "obj k0", "obj k1", "aside k3", "mid None"]
        };
        assert_eq!(settled(&f), want, "{concurrency}: {:?}", f.log());
    }
}

/// No item starts once an item ended unanswered: at most the items in flight run.
#[tokio::test]
async fn no_item_starts_after_an_unanswered_one() {
    let d = db();
    let mut f = Fake {
        throttle_at: Some("k0"),
        object_ms: 20,
        ..Fake::default()
    };
    let keys: Vec<String> = (0..12).map(|i| format!("k{i}")).collect();
    let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
    f.pages.insert(None, page(&refs, None));
    let w = ObjectWalk {
        concurrency: 4,
        ..d.walk(None, None)
    };
    let err = w.run(&mut f).await.unwrap_err();
    assert_eq!(err, Stop::FailedTransient("SlowDown".into()));
    assert_eq!(f.started.load(Ordering::SeqCst), 4, "{:?}", f.log());
}

/// The outcomes that ended after the stopping item are not settled, but the step keeps what a redo
/// cannot find again (an adoption).
#[tokio::test]
async fn the_outcomes_after_an_unanswered_item_are_kept_aside() {
    let d = db();
    let mut f = Fake {
        throttle_at: Some("k1"),
        object_ms: 20,
        ..Fake::default()
    };
    f.pages
        .insert(None, page(&["k0", "k1", "k2", "k3", "k4"], None));
    let w = ObjectWalk {
        concurrency: 4,
        ..d.walk(None, None)
    };
    w.run(&mut f).await.unwrap_err();
    assert_eq!(
        settled(&f),
        [
            "list None",
            "obj k0",
            "aside k2",
            "aside k3",
            "aside k4",
            "mid None"
        ]
    );
}

/// An item that stays unanswered is kept open for its tries, then settles as its own failure and
/// the walk goes on.
#[tokio::test]
async fn an_item_that_stays_unanswered_is_given_up_after_its_tries() {
    let scope = format!("give-up-{:?}", std::thread::current().id());
    let mut f = Fake {
        throttle_at: Some("k1"),
        ..Fake::default()
    };
    f.pages.insert(None, page(&["k0", "k1", "k2"], None));
    for run in 1..=MAX_UNFINISHED_TRIES {
        let d = db();
        let w = ObjectWalk {
            concurrency: 2,
            tries: Some(scope.clone()),
            ..d.walk(None, None)
        };
        let result = w.run(&mut f).await;
        if run < MAX_UNFINISHED_TRIES {
            assert_eq!(
                result,
                Err(Stop::FailedTransient("SlowDown".into())),
                "{run}"
            );
        } else {
            result.unwrap();
        }
    }
    let log = settled(&f);
    assert_eq!(
        log.iter().filter(|l| *l == "obj k2").count(),
        1,
        "the walk went on after the give-up: {log:?}"
    );
}

/// A give-up in a page with more items than the concurrency: the rest of the page still runs and
/// the walk ends whole.
#[tokio::test]
async fn a_give_up_in_a_busy_page_goes_on_with_the_rest_of_the_page() {
    let scope = format!("busy-{:?}", std::thread::current().id());
    let mut f = Fake {
        throttle_at: Some("k3"),
        ..Fake::default()
    };
    let keys: Vec<String> = (0..12).map(|i| format!("k{i}")).collect();
    let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
    f.pages.insert(None, page(&refs, None));
    for run in 1..=MAX_UNFINISHED_TRIES {
        let d = db();
        let w = ObjectWalk {
            concurrency: 4,
            tries: Some(scope.clone()),
            ..d.walk(None, None)
        };
        let result = w.run(&mut f).await;
        if run < MAX_UNFINISHED_TRIES {
            assert_eq!(result, Err(Stop::FailedTransient("SlowDown".into())));
        } else {
            result.unwrap();
        }
    }
    let log = settled(&f);
    for k in ["k3", "k4", "k11"] {
        assert_eq!(
            log.iter().filter(|l| **l == format!("obj {k}")).count(),
            1,
            "{k} settles once: {log:?}"
        );
    }
}

/// Two stuck items on one page, one at a time: each is given up after its own tries, and the
/// first one stays given up in the later runs.
#[tokio::test]
async fn two_stuck_items_are_given_up_one_after_the_other() {
    let scope = format!("two-{:?}", std::thread::current().id());
    let mut f = Fake {
        throttle_at: Some("k1"),
        throttle_also: &["k3"],
        ..Fake::default()
    };
    f.pages
        .insert(None, page(&["k0", "k1", "k2", "k3", "k4"], None));
    let mut runs = 0;
    loop {
        runs += 1;
        assert!(runs <= 12, "no end after {runs} runs: {:?}", f.log());
        let d = db();
        let w = ObjectWalk {
            concurrency: 1,
            tries: Some(scope.clone()),
            ..d.walk(None, None)
        };
        if w.run(&mut f).await.is_ok() {
            break;
        }
    }
    assert_eq!(runs, 2 * MAX_UNFINISHED_TRIES - 1, "{:?}", f.log());
}

#[tokio::test]
async fn mid_page_runs_before_the_stop_check_and_a_cancel_stops_the_walk() {
    let d = db();
    let mut f = Fake::default();
    f.pages.insert(None, page(&["a", "b", "c"], None));
    d.walk(None, Some(2)).run(&mut f).await.unwrap();
    assert_eq!(
        settled(&f),
        [
            "list None",
            "obj a",
            "obj b",
            "mid None",
            "obj c",
            "save None"
        ]
    );

    d.db.lock()
        .await
        .jobs()
        .oneoff_request_cancel(d.id)
        .unwrap();
    let mut f = two_pages();
    assert_eq!(d.walk(None, None).run(&mut f).await, Err(Stop::Cancelled));
    assert!(f.log().is_empty(), "nothing listed after a cancel");
}

#[tokio::test]
async fn a_refused_renewal_stops_the_walk_after_the_save() {
    let (lease, alive) = crate::background::LeaseAlive::manual();
    let d = db_with(alive);
    let mut f = two_pages();
    f.lose_on_save = Some(lease);
    assert_eq!(d.walk(None, None).run(&mut f).await, Err(Stop::LeaseLost));
    assert_eq!(f.log().last().unwrap(), "save Some(\"b\")");
}

/// A lease lost while an item runs: no further item of the page starts,
/// the started ones settle, and the page is not saved.
#[tokio::test]
async fn a_lease_lost_mid_page_starts_no_further_item() {
    let (lease, alive) = crate::background::LeaseAlive::manual();
    let d = db_with(alive);
    let mut f = Fake::default();
    f.pages.insert(None, page(&["a", "b", "c"], None));
    f.lose_at = Some(("a", lease));
    let w = ObjectWalk {
        concurrency: 1,
        ..d.walk(None, None)
    };
    assert_eq!(w.run(&mut f).await, Err(Stop::LeaseLost));
    assert_eq!(settled(&f), ["list None", "obj a"]);
}

#[tokio::test]
async fn the_page_budget_fails_a_phase_and_ends_a_cursor_loop() {
    let d = db();
    // A token loop: every page points at itself.
    let looping = || {
        let mut f = Fake::default();
        f.pages.insert(None, page(&["a"], Some("t")));
        f.pages.insert(Some("t".into()), page(&["a"], Some("t")));
        f
    };
    let w = ObjectWalk {
        max_pages: 3,
        ..d.walk(None, None)
    };
    assert_eq!(
        w.run(&mut looping()).await,
        Err(Stop::Failed("budget".into()))
    );
    let mut f = looping();
    let w = ObjectWalk {
        max_pages: 3,
        on_budget: OnBudget::Report,
        ..d.walk(None, None)
    };
    assert_eq!(w.run(&mut f).await, Ok(WalkEnd { budget_spent: true }));
    assert_eq!(
        f.log().last().unwrap(),
        "save Some(\"t\")",
        "the cursor stays"
    );
}

struct Closed(AtomicUsize);

impl Gate for Closed {
    /// Open for the first `n` asks, then closed.
    fn check(&self) -> Result<(), Stop> {
        match self.0.fetch_sub(1, Ordering::SeqCst) {
            0 => Err(Stop::Deferred("gated".into())),
            _ => Ok(()),
        }
    }
}

/// The gate is asked before each page and before each page's save: a gate
/// that closes during a page defers the walk; the page's progress is saved
/// with its own cursor, so a resume does the page again.
#[tokio::test]
async fn a_gate_that_closes_during_a_page_defers_before_the_save() {
    let d = db();
    for (open_asks, want) in [
        (0, vec![]),
        (1, vec!["list None", "obj a", "obj b", "mid None"]),
        (
            3,
            vec![
                "list None",
                "obj a",
                "obj b",
                "save Some(\"b\")",
                "list Some(\"b\")",
                "obj c",
                "mid Some(\"b\")",
            ],
        ),
    ] {
        let gate = Closed(AtomicUsize::new(open_asks));
        let mut f = two_pages();
        let w = ObjectWalk {
            gate: Some(&gate),
            ..d.walk(None, None)
        };
        assert_eq!(w.run(&mut f).await, Err(Stop::Deferred("gated".into())));
        assert_eq!(settled(&f), want, "open for {open_asks} asks");
    }
}

/// A step with neither control nor gate (a preview) walks to its end.
#[tokio::test]
async fn a_walk_without_a_control_runs_to_its_end() {
    let mut f = two_pages();
    ObjectWalk::new("preview", OnBudget::Report)
        .run(&mut f)
        .await
        .unwrap();
    assert_eq!(settled(&f).last().unwrap(), "save None");
}

/// Pages of `sizes[i]` items each, token `p{i}` for page `i > 0`.
fn pages_of(sizes: &[usize]) -> Fake {
    let mut f = Fake::default();
    for (i, n) in sizes.iter().enumerate() {
        let token = (i > 0).then(|| format!("p{i}"));
        let next = (i + 1 < sizes.len()).then(|| format!("p{}", i + 1));
        let keys: Vec<String> = (0..*n).map(|k| format!("{i}-{k:02}")).collect();
        let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
        f.pages.insert(token, page(&keys, next.as_deref()));
    }
    f
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Any pages, any concurrency and check interval, resumed at any page:
    /// every item from the resume page on is settled once, in order, and
    /// each page is saved with the next page's token after its items.
    #[test]
    fn a_walk_settles_every_item_once_in_order(
        sizes in prop::collection::vec(0usize..7, 1..6),
        concurrency in 1usize..5,
        check_every in prop::option::of(1usize..4),
        start in 0usize..6,
    ) {
        let start = start % sizes.len();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let mut f = pages_of(&sizes);
        let resume = (start > 0).then(|| format!("p{start}"));
        let walk = ObjectWalk {
            resume,
            concurrency,
            check_every,
            ..ObjectWalk::new("prop", OnBudget::Fail("budget"))
        };
        rt.block_on(walk.run(&mut f)).unwrap();
        let mut want = Vec::new();
        for (i, n) in sizes.iter().enumerate().skip(start) {
            let token = (i > 0).then(|| format!("p{i}"));
            want.push(format!("list {token:?}"));
            for k in 0..*n {
                if check_every.is_some_and(|c| k > 0 && k % c == 0) {
                    want.push(format!("mid {token:?}"));
                }
                want.push(format!("obj {i}-{k:02}"));
            }
            let next = (i + 1 < sizes.len()).then(|| format!("p{}", i + 1));
            want.push(format!("save {next:?}"));
        }
        prop_assert_eq!(settled(&f), want);
    }
}

/// One item at a time: each item settles before the next one starts; with
/// more at once, the page's items run before they settle.
#[tokio::test]
async fn one_item_at_a_time_settles_each_before_the_next_starts() {
    for (concurrency, want) in [
        (1, ["ran a", "obj a", "ran b", "obj b", "ran c", "obj c"]),
        (2, ["ran a", "ran b", "obj a", "obj b", "ran c", "obj c"]),
    ] {
        let mut f = two_pages();
        let walk = ObjectWalk {
            concurrency,
            ..ObjectWalk::new("turns", OnBudget::Fail("budget"))
        };
        walk.run(&mut f).await.unwrap();
        let order: Vec<String> = f
            .log()
            .into_iter()
            .filter(|l| l.starts_with("ran ") || l.starts_with("obj "))
            .collect();
        assert_eq!(order, want, "concurrency {concurrency}");
    }
}

/// A stop between two saves saves the items settled since the last one,
/// with the page's own cursor: a cancelled run reports every item it did.
#[tokio::test]
async fn a_stop_mid_page_saves_the_items_settled_before_it() {
    let d = db();
    let mut f = Fake {
        stop_at: Some("c"),
        ..Fake::default()
    };
    f.pages
        .insert(None, page(&["a", "b", "c", "d", "e"], Some("e")));
    let w = ObjectWalk {
        concurrency: 1,
        ..d.walk(None, Some(2))
    };
    assert_eq!(w.run(&mut f).await, Err(Stop::Failed("c failed".into())));
    assert_eq!(
        settled(&f),
        [
            "list None",
            "obj a",
            "obj b",
            "mid None",
            "obj c",
            "mid None"
        ]
    );
}
