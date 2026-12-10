// SPDX-License-Identifier: BUSL-1.1

use super::*;
use crate::census::test_support::{fake_s3_engine, heads, put_raw, put_raw_many, scope_lists};
use crate::census::Census;
use crate::storage::FakeS3;

/// An app state with a census on a fake S3, `n` objects in `b/d/`, and the
/// fake's endpoint (for a write past the proxy).
async fn state_at(n: usize) -> (Arc<AppState>, Arc<Census>, Arc<FakeS3>, String) {
    let (engine, fake, endpoint) = fake_s3_engine().await;
    let census = Arc::new(Census::in_memory().unwrap());
    let engine = engine.with_census(Some(census.clone()));
    for i in 0..n {
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                &format!("d/k-{i}.txt"),
                b"0123456789",
                None,
                Default::default(),
            )
            .await
            .unwrap();
    }
    let mut st = Arc::try_unwrap(AppState::for_tests(engine)).ok().unwrap();
    st.census = Some(census.clone());
    (Arc::new(st), census, fake, endpoint)
}

fn spec<'a>(prefix: &'a str, quiet_only: bool, repeat_wait: Duration) -> MeasureSpec<'a> {
    MeasureSpec {
        bucket: "b",
        prefix,
        quiet_only,
        repeat_wait,
        run_id: 1,
    }
}

/// The quota's scan of the whole bucket.
async fn quota_scan(st: &Arc<AppState>) -> Measurement {
    measure(st, &spec("", true, Duration::from_millis(20)), |_, _| {})
        .await
        .unwrap()
}

/// An operator's scan of `prefix`.
async fn operator_scan(st: &Arc<AppState>, prefix: &str) -> Measurement {
    measure(st, &spec(prefix, false, STAMP_REPEAT_WAIT), |_, _| {})
        .await
        .unwrap()
}

// ── The walk ──

/// Cockroach scan (ui.md A, limits #5): a size the listing-size cache knows
/// costs no HEAD (200 deltas, 1 reference).
#[tokio::test]
async fn the_walk_sends_no_head_for_a_known_size() {
    let (engine, fake, _) = fake_s3_engine().await;
    let keys = crate::deltaglider::store_deltas(&engine, "f", 200).await;
    for k in &keys {
        engine.invalidate_metadata_cache("b", k);
    }
    let state = AppState::for_tests(engine);
    fake.clear();
    let w = walk(&state, "b", "f/", &mut |_, _| {}).await.unwrap();
    let heads = heads(&fake);
    assert!(heads <= 1, "{heads} HEADs for 200 deltas and 1 reference");
    assert_eq!((w.totals.delta_count, w.totals.reference_count), (200, 1));
    assert!(!w.estimated);
    assert_eq!(w.totals.original_bytes, 200 * 64 * 1024);
}

/// `k` and `k.delta` (one key in both forms during an overwrite) count
/// once, also when the keys between them push `k.delta` onto the next page.
#[tokio::test]
async fn a_key_in_both_forms_counts_once_across_pages() {
    let (engine, _fake, endpoint) = fake_s3_engine().await;
    put_raw(&endpoint, "d/k.zip", b"plain").await;
    // `-` sorts before `.`: these come between `d/k.zip` and its delta.
    put_raw_many(&endpoint, (0..1000).map(|i| format!("d/k.zip-{i:04}"))).await;
    put_raw(&endpoint, "d/k.zip.delta", b"delta").await;
    let state = AppState::for_tests(engine);
    let mut pages = 0;
    let w = walk(&state, "b", "d/", &mut |_, n| pages = n)
        .await
        .unwrap();
    assert_eq!(pages, 2, "the pair spans a page boundary");
    assert_eq!(w.totals.user_visible_count(), 1001);
}

#[test]
fn a_page_holds_back_the_keys_its_end_extends() {
    let meta = |k: &str| {
        FileMetadata::fallback(
            k.into(),
            1,
            String::new(),
            Utc::now(),
            None,
            StorageInfo::Passthrough,
        )
    };
    let page = ["a/w", "a/x", "a/x.zip"]
        .iter()
        .map(|k| (k.to_string(), meta(k)))
        .collect();
    let (counted, held) = split_at_page_end(page, Some("a/x.zip.delta"));
    let keys = |v: Listed| v.into_iter().map(|(k, _)| k).collect::<Vec<_>>();
    assert_eq!(keys(counted), ["a/w"]);
    assert_eq!(keys(held), ["a/x", "a/x.zip"]);
    let (counted, held) = split_at_page_end(vec![("a/x".into(), meta("x"))], None);
    assert_eq!((counted.len(), held.len()), (1, 0));
}

#[test]
fn the_folders_of_a_key_under_a_scope() {
    let f = |scope, key| FolderTally::folders_of(scope, key).collect::<Vec<_>>();
    assert_eq!(f("s/", "s/a/b/c.zip"), ["s/a/", "s/a/b/"]);
    assert_eq!(f("s/", "s/c.zip"), Vec::<&str>::new());
    assert_eq!(f("", "a/reference.bin"), ["a/"]);
    assert_eq!(
        f("s/", "s/a/"),
        ["s/a/"],
        "a folder marker is in its own folder"
    );
}

/// A scan of `s/` keeps a snapshot of each folder below it, equal to a scan
/// of that folder; a folder scan never touches the census row.
#[tokio::test]
async fn a_scan_keeps_a_snapshot_of_every_folder_below_it() {
    let (st, census, _fake, endpoint) = state_at(1).await;
    put_raw_many(
        &endpoint,
        (0..50).map(|i| format!("s/d{}/img-{i:03}.jpg", i % 5)),
    )
    .await;
    put_raw_many(&endpoint, (0..3).map(|i| format!("s/d4/sub/x-{i}.jpg"))).await;
    put_raw(&endpoint, "s/d4/reference.bin", b"baseline").await;
    let m = operator_scan(&st, "s/").await;
    assert_eq!(m.counter, CounterUpdate::None);
    assert_eq!(census.read("b").unwrap().unwrap().last_scan_at, None);
    let children: Vec<String> = census
        .child_snapshots("b", "s/")
        .unwrap()
        .into_iter()
        .map(|s| s.prefix)
        .collect();
    assert_eq!(children, ["s/d0/", "s/d1/", "s/d2/", "s/d3/", "s/d4/"]);
    for prefix in ["s/d1/", "s/d4/sub/", "s/d4/"] {
        let kept = census.snapshot("b", prefix).unwrap().unwrap();
        let fresh = walk(&st, "b", prefix, &mut |_, _| {}).await.unwrap();
        assert_eq!(kept.totals, fresh.totals, "{prefix}");
        assert_eq!(kept.estimated, fresh.estimated, "{prefix}");
    }
    let top = census.snapshot("b", "s/").unwrap().unwrap();
    assert_eq!(top.totals, m.totals);
    assert_eq!(top.totals.user_visible_count(), 53);
}

// ── The census row ──

/// A write stores its object first and records its counter change a moment
/// later. A scan that lists in that moment sees the object, and the journal
/// has no change yet. Stamped, the scan's count and the writer's change
/// would add up to a double count that no later scan repairs. The write
/// sits in its window (the engine's object write lock), so the quota's scan
/// is not stamped; the write counts once; the next scan stamps.
#[tokio::test]
async fn a_scan_between_a_writes_commit_and_its_record_is_not_stamped() {
    let (st, census, _fake, endpoint) = state_at(0).await;
    let writer = st
        .engine
        .load()
        .lock_object_write(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            "d/first.txt",
            crate::types::WriteOrigin::Client,
        )
        .await;
    put_raw(&endpoint, "d/first.txt", &[7u8; 12_000]).await;

    let m = quota_scan(&st).await;
    assert_eq!(m.totals.stored_bytes, 12_000, "the scan listed the object");
    assert_eq!(m.counter, CounterUpdate::Declined);
    assert_eq!(
        census.read("b").unwrap().and_then(|r| r.last_scan_at),
        None,
        "a scan that ended inside a write's window was stamped"
    );
    let snap = census.snapshot("b", "").unwrap().unwrap();
    assert_eq!(snap.totals.stored_bytes, 12_000, "the snapshot is kept");

    let meta = st.engine.load().head("b", "d/first.txt").await.unwrap();
    census.apply_net("b", None, Some(&meta), 0);
    drop(writer);
    let row = census.read("b").unwrap().unwrap();
    assert_eq!(
        (row.object_count, row.stored_bytes),
        (1, 12_000),
        "the object was counted twice: {row:?}"
    );

    assert_eq!(quota_scan(&st).await.counter, CounterUpdate::Stamped);
    let row = census.read("b").unwrap().unwrap();
    assert!(row.last_scan_at.is_some(), "{row:?}");
    assert_eq!((row.object_count, row.stored_bytes), (1, 12_000), "{row:?}");
}

/// The quota's scan starts inside the write that asked for it, so it often
/// ends inside that write's window: it is repeated after the write, and the
/// repeat stamps the exact count.
#[tokio::test]
async fn a_scan_that_ends_inside_a_write_is_repeated_until_it_stamps() {
    let (st, census, fake, endpoint) = state_at(0).await;
    let engine = st.engine.load_full();
    let writer = engine
        .lock_object_write(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            "d/first.txt",
            crate::types::WriteOrigin::Client,
        )
        .await;
    put_raw(&endpoint, "d/first.txt", &[7u8; 12_000]).await;
    let scan = {
        let st = st.clone();
        tokio::spawn(async move {
            measure(&st, &spec("", true, STAMP_REPEAT_WAIT), |_, _| {})
                .await
                .unwrap()
        })
    };
    fake.wait_for(|r| r.contains("list-type=2")).await;
    let meta = engine.head("b", "d/first.txt").await.unwrap();
    census.apply_net("b", None, Some(&meta), 0);
    drop(writer);
    let m = scan.await.unwrap();
    assert_eq!(m.counter, CounterUpdate::Stamped);
    let row = census.read("b").unwrap().unwrap();
    assert!(row.last_scan_at.is_some(), "{row:?}");
    assert_eq!((row.object_count, row.stored_bytes), (1, 12_000), "{row:?}");
}

/// A bucket that always has a write in its window is not scanned again and
/// again: [`STAMP_REPEATS`] repeats, then the row stays untrusted.
#[tokio::test]
async fn the_repeats_of_a_scan_are_bounded() {
    let (st, census, fake, _endpoint) = state_at(1).await;
    let engine = st.engine.load_full();
    let _held = engine
        .lock_object_write(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            "d/never-ends.txt",
            crate::types::WriteOrigin::Client,
        )
        .await;
    let before = scope_lists(&fake).len();
    quota_scan(&st).await;
    assert_eq!(
        scope_lists(&fake).len() - before,
        1 + STAMP_REPEATS as usize,
        "the scan and its repeats"
    );
    assert_eq!(census.read("b").unwrap().and_then(|r| r.last_scan_at), None);
}

/// The quota check reads the snapshot of the first pass while the repeats
/// wait for the writes.
#[tokio::test]
async fn the_first_snapshot_is_kept_after_one_pass() {
    let (st, census, fake, _endpoint) = state_at(1).await;
    let engine = st.engine.load_full();
    let _held = engine
        .lock_object_write(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            "d/never-ends.txt",
            crate::types::WriteOrigin::Client,
        )
        .await;
    let task = {
        let st = st.clone();
        tokio::spawn(async move {
            // Far longer than the test: the task is waiting.
            measure(&st, &spec("", true, Duration::from_secs(600)), |_, _| {}).await
        })
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while census.snapshot("b", "").unwrap().is_none() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "no snapshot after the first pass"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(scope_lists(&fake).len(), 1, "more than one listing");
    assert!(!task.is_finished(), "the task is waiting for the writes");
    task.abort();
}

/// One writer after the other: every scan ends between two writes, so every
/// scan is stamped and the count is exact, also with a baseline.
#[tokio::test]
async fn a_serial_writer_gets_a_stamped_exact_counter() {
    let (st, census, st_fake, _endpoint) = state_at(0).await;
    let engine = st.engine.load_full();
    let mut stored = 0u64;
    for i in 0..3 {
        engine
            .store(
                crate::maintenance::gate::Admitted::for_test(),
                "b",
                &format!("run/build-{i}.zip"),
                &vec![i as u8; 12_000],
                None,
                Default::default(),
            )
            .await
            .unwrap();
        let lists = scope_lists(&st_fake).len();
        quota_scan(&st).await;
        assert_eq!(scope_lists(&st_fake).len(), lists + 1, "one pass");
        let row = census.read("b").unwrap().unwrap();
        assert!(
            row.last_scan_at.is_some(),
            "write {i} was not stamped: {row:?}"
        );
        assert_eq!(row.object_count, i + 1, "{row:?}");
        let truth = engine.storage().total_size(Some("b")).await.unwrap();
        stored = row.stored_bytes;
        assert_eq!(stored, truth, "{row:?}");
    }
    assert!(stored > 0);
}

/// A write that is still uploading its body has stored nothing: it is not
/// in its window, so it never blocks a stamp. Its later commit and record
/// land on top of the stamped row.
#[tokio::test]
async fn a_write_that_is_uploading_does_not_block_the_stamp() {
    let (st, census, _fake, endpoint) = state_at(1).await;
    let uploading = st.write_gate.begin_write("b");
    for i in 0..3 {
        quota_scan(&st).await;
        let row = census.read("b").unwrap().unwrap();
        assert!(
            row.last_scan_at.is_some(),
            "scan {i} was not stamped: {row:?}"
        );
        assert_eq!(row.object_count, 1, "{row:?}");
    }
    let lock = st
        .engine
        .load()
        .lock_object_write(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            "d/late.txt",
            crate::types::WriteOrigin::Client,
        )
        .await;
    put_raw(&endpoint, "d/late.txt", b"0123456789").await;
    let meta = st.engine.load().head("b", "d/late.txt").await.unwrap();
    census.apply_net("b", None, Some(&meta), 0);
    drop(lock);
    drop(uploading);
    let row = census.read("b").unwrap().unwrap();
    assert_eq!(row.object_count, 2, "{row:?}");
    assert!(row.last_scan_at.is_some(), "{row:?}");
    quota_scan(&st).await;
    let again = census.read("b").unwrap().unwrap();
    assert_eq!(
        (again.object_count, again.stored_bytes),
        (row.object_count, row.stored_bytes)
    );
}

#[tokio::test]
async fn a_whole_bucket_scan_stamps_the_counter() {
    let (st, census, _fake, _endpoint) = state_at(3).await;
    assert_eq!(census.read("b").unwrap().unwrap().last_scan_at, None);
    let m = quota_scan(&st).await;
    assert!(!census.snapshot("b", "").unwrap().unwrap().estimated);
    let row = census.read("b").unwrap().unwrap();
    assert!(row.last_scan_at.is_some(), "{row:?}");
    assert_eq!(row.object_count, 3, "{row:?}");
    assert_eq!(row.logical_bytes, m.totals.original_bytes, "{row:?}");
    assert_eq!(row.stored_bytes, m.totals.stored_bytes, "{row:?}");
}

/// An operator's scan during which a write lands: the row takes the scan
/// totals plus the write, unstamped, because the scan may list the write
/// AND the journal adds it. The next quiet scan stamps the true count.
#[tokio::test]
async fn a_write_during_an_operator_scan_is_kept_unstamped() {
    let (st, census, fake, _endpoint) = state_at(2).await;
    fake.set_delay_ms("LIST", 300);
    let scan = {
        let st = st.clone();
        tokio::spawn(async move { operator_scan(&st, "").await })
    };
    fake.wait_for(|r| r.contains("list-type=2")).await;
    st.engine
        .load()
        .store(
            crate::maintenance::gate::Admitted::for_test(),
            "b",
            "d/late.txt",
            b"0123456789",
            None,
            Default::default(),
        )
        .await
        .unwrap();
    assert_eq!(scan.await.unwrap().counter, CounterUpdate::WrittenUnstamped);
    let row = census.read("b").unwrap().unwrap();
    assert_eq!(row.last_scan_at, None, "{row:?}");
    assert!(
        (3..=4).contains(&row.object_count),
        "the write was lost: {row:?}"
    );
    assert_eq!(operator_scan(&st, "").await.counter, CounterUpdate::Stamped);
    let row = census.read("b").unwrap().unwrap();
    assert!(row.last_scan_at.is_some(), "{row:?}");
    assert_eq!(row.object_count, 3, "{row:?}");
}
