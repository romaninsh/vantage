//! Sequential paging, a restart over the same cache file, and the
//! single-pass path a Dio without augmentation keeps.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tempfile::TempDir;
use tokio::sync::Semaphore;
use vantage_cmd::Cmd;
use vantage_core::Result;
use vantage_dataset::prelude::ReadableValueSet;
use vantage_diorama::{Cache, Dio, Lens, Loader, RowStatus, TableScenery};
use vantage_table::table::Table;
use vantage_types::EmptyEntity;
use vantage_vista::{Page, TableShell, Vista, forward_table_shell};

use crate::support::views::numbers_of;
use crate::support::{self, poll_until, size_detail, status_of};
use crate::{ENTITY, count_with_prefix, detail_of, make_cmd, master, open_dio, two_pass_lens};

/// Sequential, no-total paging: each `request_load_more` fetches the next list
/// page; a short final page flips `has_more` false and freezes the estimate.
#[tokio::test]
async fn sequential_paging_stops_on_short_page() {
    let tmp = TempDir::new().unwrap();
    let log = tmp.path().join("calls.log");
    let lens = two_pass_lens(tmp.path());
    let dio = open_dio(&lens, &make_cmd(&log)).await;

    let scenery = support::open_listed(&dio, 2).await;
    assert_eq!(scenery.estimated_total(), Some(2));
    assert!(scenery.has_more());

    // Page 2: r2, r3 (full page) — still more.
    scenery.request_load_more();
    poll_until("page 2 loaded", || scenery.estimated_total() == Some(4)).await;
    assert!(scenery.has_more());

    // Page 3: r4 only (short page) — paging ends, estimate freezes at 5.
    scenery.request_load_more();
    poll_until("page 3 loaded", || scenery.estimated_total() == Some(5)).await;
    assert!(!scenery.has_more(), "short page ends paging");

    // A further load_more must not issue another list call.
    let lists_before = count_with_prefix(&log, "list");
    scenery.request_load_more();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(
        count_with_prefix(&log, "list"),
        lists_before,
        "no paging past the end"
    );
    assert_eq!(scenery.estimated_total(), Some(5));
    assert_eq!(
        count_with_prefix(&log, "detail"),
        0,
        "paging never triggers detail"
    );
}

/// Every offset a master listing was asked for, in order.
type Offsets = Arc<Mutex<Vec<usize>>>;

/// A master listing that records each `fetch_window` offset, then waits on
/// `gate`. A listing from `fails_from` on fails.
#[derive(Clone)]
struct GatedList {
    inner: Box<dyn TableShell>,
    gate: Arc<Semaphore>,
    offsets: Offsets,
    fails_from: Option<usize>,
}

forward_table_shell!(GatedList, inner, {
    async fn fetch_window(&self, offset: usize, limit: usize) -> Result<Page> {
        self.offsets.lock().unwrap().push(offset);
        self.gate.acquire().await.expect("gate").forget();
        if self.fails_from.is_some_and(|from| offset >= from) {
            return Err(vantage_core::error!("the master failed the listing"));
        }
        self.inner.fetch_window(offset, limit).await
    }
});

/// An `augment:` Dio over `n` rows that state their total, listed through
/// `gate`, with the offsets its listing asked for.
async fn augmented(n: usize, gate: Arc<Semaphore>) -> (Dio, Offsets) {
    augmented_failing(n, gate, None).await
}

/// [`augmented`], its listing failing from offset `fails_from`.
async fn augmented_failing(
    n: usize,
    gate: Arc<Semaphore>,
    fails_from: Option<usize>,
) -> (Dio, Offsets) {
    let ids: Vec<String> = (1..=n).map(|i| format!("r{i:02}")).collect();
    let rows: Vec<(&str, Option<i64>)> = ids.iter().map(|id| (id.as_str(), None)).collect();
    let offsets = Offsets::default();
    let asked = offsets.clone();
    let master = Vista::new("t", numbers_of(&rows)).map_shell(|inner| GatedList {
        inner,
        gate,
        offsets: asked,
        fails_from,
    });
    let sizes = size_detail(ids.iter().map(|id| (id.as_str(), "1")));
    let lens = support::quick_lens(Cache::memory());
    let dio = support::augmented_dio(
        &lens,
        master,
        vec![support::fixed_augmentation(
            Vista::new("sizes", sizes),
            &["size"],
        )],
    )
    .await;
    (dio, offsets)
}

fn offsets_of(offsets: &Offsets) -> Vec<usize> {
    offsets.lock().unwrap().clone()
}

/// 45 rows, the first page of 10 listed.
async fn listed_45(gate: Arc<Semaphore>) -> (Dio, Offsets, Arc<dyn TableScenery>) {
    let (dio, offsets) = augmented(45, gate).await;
    let scenery = support::open_listed(&dio, 10).await;
    (dio, offsets, scenery)
}

#[tokio::test]
async fn a_viewport_lists_the_next_page() {
    let (_dio, offsets, scenery) = listed_45(Arc::new(Semaphore::new(100))).await;
    scenery.set_viewport(10..20, 10..20);
    poll_until("rows 10-19 hydrated", || {
        (10..20).all(|i| matches!(status_of(&scenery, i), Some(RowStatus::Fresh)))
    })
    .await;
    assert_eq!(offsets_of(&offsets), [0, 10]);
}

#[tokio::test]
async fn a_viewport_longer_than_a_page_is_covered() {
    let (_dio, offsets, scenery) = listed_45(Arc::new(Semaphore::new(100))).await;
    scenery.set_viewport(10..40, 10..40);
    poll_until("rows 10-39 held", || {
        (10..40).all(|i| scenery.row(i).is_some())
    })
    .await;
    assert_eq!(offsets_of(&offsets), [0, 10, 20, 30]);
}

#[tokio::test]
async fn a_viewport_past_reach_lists_one_page() {
    let (_dio, offsets, scenery) = listed_45(Arc::new(Semaphore::new(100))).await;
    scenery.set_viewport(40..45, 40..45);
    poll_until("one page listed", || {
        let stats = scenery.view_stats();
        stats.reachable == 30 && !stats.fetching
    })
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(offsets_of(&offsets), [0, 10]);
    let stats = scenery.view_stats();
    assert_eq!(stats.reachable, 30);
    assert!(!stats.fetching);
}

#[tokio::test]
async fn a_newer_viewport_keeps_the_running_page() {
    let gate = Arc::new(Semaphore::new(1));
    let (_dio, offsets, scenery) = listed_45(gate.clone()).await;
    scenery.set_viewport(10..20, 10..20);
    poll_until("page 2 asked", || offsets_of(&offsets).contains(&10)).await;
    scenery.set_viewport(0..10, 0..10);
    gate.add_permits(100);
    poll_until("rows 10-19 held", || {
        (10..20).all(|i| scenery.row(i).is_some())
    })
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let asked = offsets_of(&offsets);
    assert_eq!(asked.iter().filter(|o| **o == 10).count(), 1, "{asked:?}");
}

#[tokio::test]
async fn a_failing_list_page_is_asked_once() {
    let (dio, offsets) = augmented_failing(45, Arc::new(Semaphore::new(100)), Some(10)).await;
    let scenery = support::open_listed(&dio, 10).await;
    let asked_10 = || offsets_of(&offsets).iter().filter(|o| **o == 10).count();

    for round in 1..=2 {
        scenery.set_viewport(10..40, 10..40);
        poll_until("the failed page served", || {
            asked_10() >= round && !scenery.view_stats().fetching
        })
        .await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(asked_10(), round, "{:?}", offsets_of(&offsets));
        assert!(!scenery.view_stats().fetching);
    }
}

#[tokio::test]
async fn reachable_is_zero_before_the_first_page() {
    let gate = Arc::new(Semaphore::new(0));
    let (dio, _) = augmented(25, gate.clone()).await;
    let scenery = dio
        .table_scenery()
        .page_size(1_000_000)
        .open()
        .await
        .unwrap();
    assert_eq!(scenery.view_stats().reachable, 0);

    gate.add_permits(10);
    poll_until("25 rows in", || scenery.view_stats().loaded == 25).await;
    assert_eq!(scenery.view_stats().reachable, 25);
}

#[tokio::test]
async fn reachable_of_list_pages_is_one_page_more() {
    let (dio, _) = augmented(25, Arc::new(Semaphore::new(100))).await;
    let scenery = support::open_listed(&dio, 10).await;
    assert_eq!(scenery.view_stats().loaded, 10);
    assert_eq!(scenery.view_stats().reachable, 20);

    scenery.request_load_more();
    poll_until("page 2", || scenery.view_stats().loaded == 20).await;
    assert_eq!(
        scenery.view_stats().reachable,
        25,
        "at most the stated total"
    );
    scenery.request_load_more();
    poll_until("page 3", || scenery.view_stats().loaded == 25).await;
    assert_eq!(scenery.view_stats().reachable, 25);
}

/// Persisted completeness survives a restart: reopening against the same cache
/// file resumes the detail pass only for rows that are not already `Complete`.
#[tokio::test]
async fn reopen_resumes_without_refetching_complete_rows() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = tmp.path().to_path_buf();

    // First run: hydrate the first page, then drop everything.
    {
        let log = cache_dir.join("run1.log");
        let lens = two_pass_lens(&cache_dir);
        let dio = open_dio(&lens, &make_cmd(&log)).await;
        let scenery = support::open_listed(&dio, 2).await;
        scenery.set_viewport(0..2, 0..0);
        poll_until("run1 hydrated", || {
            matches!(status_of(&scenery, 0), Some(RowStatus::Fresh))
                && matches!(status_of(&scenery, 1), Some(RowStatus::Fresh))
        })
        .await;
    }

    // Second run: a fresh log against the SAME cache file. The list pass rebuilds
    // the index, but the persisted `Complete` rows mean zero detail calls.
    let log2 = cache_dir.join("run2.log");
    let lens2 = two_pass_lens(&cache_dir);
    let dio2 = open_dio(&lens2, &make_cmd(&log2)).await;
    let scenery2 = dio2.table_scenery().page_size(2).open().await.unwrap();

    // Rows come back `Fresh` straight from the persisted cache.
    poll_until("run2 rows present", || status_of(&scenery2, 0).is_some()).await;
    assert!(matches!(status_of(&scenery2, 0), Some(RowStatus::Fresh)));
    assert_eq!(detail_of(&scenery2, 0).as_deref(), Some("full-r0"));

    scenery2.set_viewport(0..2, 0..0);
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(
        count_with_prefix(&log2, "detail"),
        0,
        "already-complete rows are never re-fetched after restart"
    );
}

/// Opt-in guard: a Dio without augmentation uses the single-pass path —
/// rows are `Fresh` immediately and no index is built.
#[tokio::test]
async fn no_augmentation_uses_single_pass() {
    let tmp = TempDir::new().unwrap();
    let log = tmp.path().join("calls.log");
    let load_cmd = make_cmd(&log);

    // An eager start copies the full list into the cache; no detail.
    let lens = Lens::builder()
        .cache(Cache::redb(tmp.path().join("cache.redb")))
        .loader(Loader::eager(move |cx| {
            let cmd = load_cmd.clone();
            async move {
                let table = Table::<Cmd, EmptyEntity>::new(ENTITY, cmd)
                    .with_id_column("id")
                    .with_column_of::<String>("branch");
                let rows = table.list_values().await?;
                cx.cache().insert_values(rows).await
            }
        }))
        .build()
        .expect("lens");

    let dio = lens
        .dio(master(&make_cmd(&log)))
        .build()
        .await
        .expect("dio builds");
    let scenery = dio.table_scenery().page_size(50).open().await.unwrap();

    // Single-pass: every cached row is Fresh, no Incomplete stubs.
    assert_eq!(scenery.row_count(), 5);
    for i in 0..5 {
        assert!(
            matches!(status_of(&scenery, i), Some(RowStatus::Fresh)),
            "row {i} should be Fresh in single-pass mode"
        );
    }
    assert_eq!(
        count_with_prefix(&log, "detail"),
        0,
        "no detail script in single-pass"
    );
}
