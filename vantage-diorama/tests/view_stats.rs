//! `ViewStats` — the snapshot a status bar reads, and when it moves.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ciborium::Value as CborValue;
use tempfile::TempDir;
use tokio::sync::Semaphore;
use tracing_subscriber::layer::SubscriberExt as _;
use vantage_core::{Context as _, Result, VantageError};
use vantage_diorama::{
    Cache, CacheBackend, ChangeFlash, Dio, FilterOrigin, Lens, LoadState, Loader, RedbCache,
    RowStatus, RowStatusSummary, TableScenery, ViewCount, ViewState, ViewStats,
};
use vantage_types::Record;
use vantage_vista::{
    Capability, Column, Condition, FilterOp, SortDirection, Vista, VistaCapabilities,
    VistaMetadata, mocks::MockShell,
};

mod support;
use support::chunk::{
    master as paged_master, redb_lens, searchable_master, settle, uncounted_master,
};
use support::{copy_master, meta, paged_or_eager_dio, record as rec};

fn record(name: &str, price: i64) -> Record<CborValue> {
    let mut r = Record::new();
    r.insert("name".to_string(), CborValue::Text(name.to_string()));
    r.insert("price".to_string(), CborValue::Integer(price.into()));
    r
}

fn seeded_master() -> Vista {
    let metadata = VistaMetadata::new()
        .with_column(Column::new("id", "String").with_flag("id"))
        .with_column(Column::new("name", "String"))
        .with_column(Column::new("price", "i64"))
        .with_id_column("id");
    let shell = MockShell::new()
        .with_metadata(metadata)
        .with_record("a", record("alpha", 30))
        .with_record("b", record("beta", 10))
        .with_record("c", record("gamma", 20));
    Vista::new("items", shell)
}

/// An eager Dio over the seeded master: the start copies it into the cache.
async fn eager_dio(cache: std::path::PathBuf) -> Result<Dio> {
    redb_lens(cache, copy_master())
        .dio(seeded_master())
        .build()
        .await
}

/// A paged loader serving `rows` at their indices, stating `total` when
/// given, each load waiting for a permit of `gate` when given. A load over
/// row `fails_at` fails.
fn row_loader(
    rows: Vec<(String, Record<CborValue>)>,
    total: Option<usize>,
    gate: Option<Arc<Semaphore>>,
    fails_at: Option<usize>,
) -> Loader {
    Loader::paged(move |_cx, range, _query, sink| {
        let (rows, gate) = (rows.clone(), gate.clone());
        async move {
            if let Some(gate) = gate {
                gate.acquire().await.expect("gate").forget();
            }
            if fails_at.is_some_and(|at| range.contains(&at)) {
                return Err(vantage_core::error!("the source failed the window"));
            }
            if let Some(total) = total {
                sink.set_total(total);
            }
            for idx in range {
                if let Some((id, r)) = rows.get(idx) {
                    sink.push(idx, id.clone(), r.clone()).await?;
                }
            }
            Ok(())
        }
    })
}

fn text_rows(n: usize) -> Vec<(String, Record<CborValue>)> {
    (0..n)
        .map(|i| {
            let mut r = Record::new();
            r.insert("v".to_string(), CborValue::Text(format!("v{i}")));
            (format!("id{i:04}"), r)
        })
        .collect()
}

/// Wait until the published snapshot satisfies `ok`; the timeout bounds a
/// hang, not a speed.
async fn wait_stats(
    what: &str,
    scenery: &Arc<dyn TableScenery>,
    ok: impl Fn(&ViewStats) -> bool,
) -> ViewStats {
    let mut rx = scenery.subscribe_view_stats();
    let found = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            rx.borrow_and_update();
            let stats = scenery.view_stats();
            if ok(&stats) {
                return stats;
            }
            rx.changed().await.expect("view stats channel closed");
        }
    })
    .await;
    found.unwrap_or_else(|_| panic!("timed out waiting for {what}: {:?}", scenery.view_stats()))
}

#[tokio::test]
async fn loaded_rows_make_an_exact_total() -> Result<()> {
    let tmp = TempDir::new().unwrap();
    let dio = eager_dio(tmp.path().join("c.redb")).await?;
    let scenery = dio.table_scenery().open().await?;

    let stats = wait_stats("rows", &scenery, |s| s.loaded == 3).await;
    assert_eq!(stats.count(), ViewCount::Exact(3));
    assert!(!stats.has_more);
    assert_eq!(stats.state, ViewState::Ready);
    assert_eq!(stats.showing, None);
    Ok(())
}

#[tokio::test]
async fn the_shown_range_is_the_second_viewport_argument() -> Result<()> {
    let tmp = TempDir::new().unwrap();
    let dio = eager_dio(tmp.path().join("c.redb")).await?;
    let scenery = dio.table_scenery().open().await?;
    wait_stats("rows", &scenery, |s| s.loaded == 3).await;

    let mut rx = scenery.subscribe_view_stats();
    rx.borrow_and_update();
    scenery.set_viewport(0..10, 1..3);
    assert!(rx.has_changed().unwrap(), "a shown-range move signals");
    assert_eq!(scenery.view_stats().showing, Some(1..3));

    // Clamped to the rows the view has.
    scenery.set_viewport(0..10, 1..50);
    assert_eq!(scenery.view_stats().showing, Some(1..3));
    assert_eq!(scenery.view_stats().showing_count(), 2);

    scenery.set_viewport(0..10, 0..0);
    assert_eq!(
        scenery.view_stats().showing,
        None,
        "an empty range shows none"
    );
    Ok(())
}

#[tokio::test]
async fn order_search_and_filters_are_reported() -> Result<()> {
    let tmp = TempDir::new().unwrap();
    let dio = eager_dio(tmp.path().join("c.redb")).await?;
    let scenery = dio
        .table_scenery()
        .filter(Condition::new("price", FilterOp::Gt, 5))
        .open()
        .await?;
    wait_stats("rows", &scenery, |s| s.loaded == 3).await;
    let filters = scenery.view_stats().filters;
    assert_eq!(filters.len(), 1);
    assert_eq!(filters[0].origin, FilterOrigin::Query);
    assert_eq!(filters[0].op, FilterOp::Gt);

    scenery.set_order(Some(("price".into(), SortDirection::Descending)));
    assert_eq!(
        scenery.view_stats().order,
        Some(("price".to_string(), SortDirection::Descending))
    );

    scenery.set_search(Some("al".into()));
    assert_eq!(scenery.view_stats().search.as_deref(), Some("al"));

    scenery.set_filters(vec![Condition::new("name", FilterOp::Ne, "beta")]);
    let stats = scenery.view_stats();
    assert_eq!(stats.filters.len(), 2);
    assert_eq!(stats.filters[1].origin, FilterOrigin::View);
    assert_eq!(stats.filters[1].column, "name");

    // The narrowed set lands: only `alpha` matches the search.
    wait_stats("narrowed rows", &scenery, |s| s.loaded == 1).await;
    assert_eq!(scenery.view_stats().count(), ViewCount::Exact(1));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn remembered_total_is_an_estimate_until_restated() -> Result<()> {
    const REAL_TOTAL: usize = 133;
    let tmp = TempDir::new().unwrap();
    let gate = Arc::new(Semaphore::new(0));
    let rows = text_rows(REAL_TOTAL);
    let backend = Arc::new(RedbCache::open(tmp.path().join("c.redb"))?);
    let lens = Lens::builder()
        .cache(Cache::backend(backend.clone()))
        .loader(row_loader(rows, Some(REAL_TOTAL), Some(gate.clone()), None))
        .build()?;
    let dio = lens.dio(paged_master(&[("v", "String")])).build().await?;

    // A warm cache from an earlier session that stated 500 rows.
    let table = backend.open_table("items").await?;
    let (id, rec) = &text_rows(1)[0];
    table.insert_value(id, rec).await?;
    table.set_meta_total(500).await?;

    let scenery = dio.table_scenery().open().await?;
    let stats = scenery.view_stats();
    assert_eq!(stats.count(), ViewCount::Estimated(500));
    assert_eq!(stats.count_text(), "~500");

    gate.add_permits(100);
    let stats = wait_stats("restated total", &scenery, |s| s.total_exact).await;
    assert_eq!(stats.count(), ViewCount::Exact(REAL_TOTAL));
    assert!(stats.has_more);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn horizon_is_a_lower_bound_until_the_end_is_found() -> Result<()> {
    const REAL_TOTAL: usize = 133;
    let tmp = TempDir::new().unwrap();
    let rows = text_rows(REAL_TOTAL);
    let lens = redb_lens(
        tmp.path().join("c.redb"),
        row_loader(rows, None, None, None),
    );
    let dio = lens
        .dio(uncounted_master(&[("v", "String")]))
        .build()
        .await?;
    let scenery = dio.table_scenery().open().await?;

    // A full first page from a source that states no total: more exist, but
    // the horizon one page ahead is not a total.
    let stats = wait_stats("first page", &scenery, |s| s.loaded == 100 && s.has_more).await;
    assert_eq!(stats.count(), ViewCount::AtLeast(100));
    assert_eq!(stats.count_text(), "100+");

    // The short page past it is the end of the set.
    scenery.set_viewport(100..200, 100..200);
    let stats = wait_stats("end of set", &scenery, |s| s.total_exact).await;
    assert_eq!(stats.count(), ViewCount::Exact(REAL_TOTAL));
    assert_eq!(stats.loaded, REAL_TOTAL);
    assert!(!stats.has_more);
    assert_eq!(stats.showing, Some(100..REAL_TOTAL));
    Ok(())
}

/// A view over [`text_rows`] of 133 paged with
/// `row_loader(total, gate, fails_at)`, ten rows a page, over a master that
/// can't count.
async fn paged_view(
    tmp: &TempDir,
    total: Option<usize>,
    gate: Option<Arc<Semaphore>>,
    fails_at: Option<usize>,
) -> Result<(Dio, Arc<dyn TableScenery>)> {
    let lens = redb_lens(
        tmp.path().join("c.redb"),
        row_loader(text_rows(133), total, gate, fails_at),
    );
    let dio = lens
        .dio(uncounted_master(&[("v", "String")]))
        .build()
        .await?;
    let scenery = dio.table_scenery().page_size(10).open().await?;
    Ok((dio, scenery))
}

/// The first page of [`paged_view`] has landed and settled.
fn first_page(stats: &ViewStats) -> bool {
    stats.loaded == 10 && stats.state == ViewState::Ready
}

#[tokio::test(flavor = "multi_thread")]
async fn reachable_is_the_horizon_until_the_total_is_known() -> Result<()> {
    let tmp = TempDir::new().unwrap();
    let (_dio, scenery) = paged_view(&tmp, None, None, None).await?;
    let stats = wait_stats("first page", &scenery, first_page).await;
    assert_eq!(stats.reachable, 20);
    assert_eq!(stats.total, None);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn reachable_is_the_stated_total() -> Result<()> {
    let tmp = TempDir::new().unwrap();
    let (_dio, scenery) = paged_view(&tmp, Some(133), None, None).await?;
    let stats = wait_stats("first page", &scenery, first_page).await;
    assert!(stats.total_exact);
    assert_eq!(stats.reachable, 133);
    Ok(())
}

#[tokio::test]
async fn reachable_of_a_whole_copy_is_its_rows() -> Result<()> {
    let rows: Vec<String> = (0..25).map(|i| format!("r{i:02}")).collect();
    let shell = rows
        .iter()
        .fold(
            MockShell::new().with_metadata(meta(&["id", "name"])),
            |shell, id| shell.with_record(id, rec(&[("id", id), ("name", id)])),
        )
        .with_capabilities(VistaCapabilities::new());
    let dio = paged_or_eager_dio(Vista::new("t", shell)).await;
    let scenery = dio.table_scenery().page_size(10).open().await?;
    let stats = wait_stats("the copy", &scenery, |s| s.loaded == 25).await;
    assert_eq!(stats.reachable, 25);
    assert!(!stats.fetching);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn reachable_stays_inside_a_limit() -> Result<()> {
    let tmp = TempDir::new().unwrap();
    let lens = redb_lens(
        tmp.path().join("c.redb"),
        row_loader(text_rows(133), None, None, None),
    );
    let dio = lens.dio(paged_master(&[("v", "String")])).build().await?;
    let capped = dio.table_scenery().limit(15).open().await?;
    let stats = wait_stats("the cap", &capped, |s| s.loaded == 15).await;
    assert_eq!(stats.reachable, 15);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn fetching_is_true_once_rows_are_asked_for() -> Result<()> {
    let tmp = TempDir::new().unwrap();
    let gate = Arc::new(Semaphore::new(1));
    let (_dio, scenery) = paged_view(&tmp, Some(133), Some(gate.clone()), None).await?;
    wait_stats("first page", &scenery, first_page).await;

    scenery.set_viewport(90..100, 90..100);
    assert!(scenery.view_stats().fetching, "asked rows are on their way");

    gate.add_permits(100);
    wait_stats("rows landed", &scenery, |s| !s.fetching).await;
    assert!((90..100).all(|i| scenery.row(i).is_some()));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn fetching_ignores_a_refresh_of_held_rows() -> Result<()> {
    let tmp = TempDir::new().unwrap();
    let gate = Arc::new(Semaphore::new(100));
    let (_dio, scenery) = paged_view(&tmp, Some(133), Some(gate.clone()), None).await?;
    wait_stats("first page", &scenery, first_page).await;
    scenery.set_viewport(0..10, 0..10);
    wait_stats("settled", &scenery, |s| s.state == ViewState::Ready).await;

    gate.forget_permits(100);
    scenery.refresh_source();
    let stats = wait_stats("refresh in flight", &scenery, |s| {
        s.state == ViewState::Stale
    })
    .await;
    assert!(!stats.fetching);
    gate.add_permits(100);
    Ok(())
}

/// Ask `view` for rows 90..100, which the source fails, and wait for the
/// failure to land.
async fn ask_failing_rows(view: &Arc<dyn TableScenery>, gate: &Semaphore) {
    view.set_viewport(90..100, 90..100);
    assert!(view.view_stats().fetching);
    gate.add_permits(1);
    wait_stats("the failure", view, |s| !s.fetching).await;
    assert!(view.row(95).is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn fetching_ignores_a_sibling_views_load() -> Result<()> {
    let tmp = TempDir::new().unwrap();
    let gate = Arc::new(Semaphore::new(1));
    let (dio, a) = paged_view(&tmp, Some(133), Some(gate.clone()), Some(95)).await?;
    wait_stats("first page", &a, first_page).await;
    ask_failing_rows(&a, &gate).await;

    let b = dio.table_scenery().page_size(10).open().await?;
    b.set_viewport(50..60, 50..60);
    assert!(b.view_stats().fetching);
    assert!(!a.view_stats().fetching, "B's load isn't A's");
    gate.add_permits(100);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_load_ends_fetching() -> Result<()> {
    let tmp = TempDir::new().unwrap();
    let gate = Arc::new(Semaphore::new(1));
    let (_dio, scenery) = paged_view(&tmp, Some(133), Some(gate.clone()), Some(95)).await?;
    wait_stats("first page", &scenery, first_page).await;
    ask_failing_rows(&scenery, &gate).await;

    scenery.refresh_source();
    let stats = wait_stats("refresh in flight", &scenery, |s| {
        s.state == ViewState::Stale
    })
    .await;
    assert!(!stats.fetching);
    gate.add_permits(100);
    Ok(())
}

/// A source of 133 rows that refuses with `error`, while `refusing`, any
/// window over row `at`, and any whole copy. It never sends row `omits`,
/// counts the reads it was asked for, and answers each after a permit of
/// `gate`.
struct Refusing {
    at: usize,
    error: fn() -> VantageError,
    omits: Option<usize>,
    gate: Semaphore,
    refusing: AtomicBool,
    asked: AtomicUsize,
}

impl Refusing {
    fn new(at: usize) -> Arc<Self> {
        Arc::new(Self::over(at))
    }

    fn over(at: usize) -> Self {
        Self {
            at,
            error: || vantage_core::error!("the source refused the window"),
            omits: None,
            gate: Semaphore::new(1_000),
            refusing: AtomicBool::new(true),
            asked: AtomicUsize::new(0),
        }
    }

    fn refuse(&self, refusing: bool) {
        self.refusing.store(refusing, Ordering::SeqCst);
    }

    fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }

    /// Count a read and wait for its turn, then refuse it if `over_at` and
    /// refusing.
    async fn answer(&self, over_at: bool) -> Result<()> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        self.gate.acquire().await.expect("gate").forget();
        match self.refusing.load(Ordering::SeqCst) && over_at {
            true => Err((self.error)()),
            false => Ok(()),
        }
    }

    /// A view of ten rows a page over the source, whose master searches.
    async fn view(self: &Arc<Self>, tmp: &TempDir) -> Result<(Dio, Arc<dyn TableScenery>)> {
        self.view_of(searchable_master(&[("v", "String")]), tmp)
            .await
    }

    async fn view_of(
        self: &Arc<Self>,
        master: Vista,
        tmp: &TempDir,
    ) -> Result<(Dio, Arc<dyn TableScenery>)> {
        let (source, rows) = (self.clone(), text_rows(133));
        let whole = self.clone();
        let paged = Loader::paged(move |_cx, range, _query, sink| {
            let (source, rows) = (source.clone(), rows.clone());
            async move {
                source.answer(range.contains(&source.at)).await?;
                sink.set_total(rows.len());
                for idx in range.filter(|idx| Some(*idx) != source.omits) {
                    if let Some((id, r)) = rows.get(idx) {
                        sink.push(idx, id.clone(), r.clone()).await?;
                    }
                }
                Ok(())
            }
        });
        let loader = paged.or_eager(move |cx| {
            let source = whole.clone();
            async move {
                source.answer(true).await?;
                cx.reconcile(text_rows(133).into_iter().collect()).await
            }
        });
        let lens = redb_lens(tmp.path().join("c.redb"), loader);
        let dio = lens.dio(master).build().await?;
        let view = dio.table_scenery().page_size(10).open().await?;
        Ok((dio, view))
    }
}

fn is_failed(view: &Arc<dyn TableScenery>) -> bool {
    matches!(view.load_state(), LoadState::Failed(_))
}

/// Ask `view` for `range` and wait until it fails or loads.
async fn ask(view: &Arc<dyn TableScenery>, range: std::ops::Range<usize>) {
    view.set_viewport(range.clone(), range);
    wait_stats("the window", view, |s| !s.fetching).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_window_fails_the_view_until_it_loads() -> Result<()> {
    let tmp = TempDir::new().unwrap();
    let source = Refusing::new(95);
    let (_dio, view) = source.view(&tmp).await?;
    wait_stats("first page", &view, first_page).await;
    let rows_moved = view.subscribe();

    ask(&view, 90..100).await;
    let LoadState::Failed(failure) = view.load_state() else {
        panic!("a refused window reads as {:?}", view.load_state());
    };
    assert_eq!(failure.table, "items");
    assert_eq!(failure.clause, None);
    assert_eq!(failure.message, NOT_LOADED);
    let stats = wait_stats("the marker", &view, |s| s.state == ViewState::Failed).await;
    assert_eq!(stats.reachable, 133, "the view still scrolls");
    assert!(view.row(0).is_some(), "loaded rows stay");

    // No rows moved, so a grid re-asking on each generation doesn't loop,
    // and nothing else asks again.
    assert!(!rows_moved.has_changed().unwrap());
    let asked = source.asked();
    settle().await;
    assert_eq!(source.asked(), asked);

    ask(&view, 50..60).await;
    assert_eq!(view.load_state(), LoadState::Partial);
    assert!(view.row(55).is_some());

    view.set_viewport(90..100, 90..100);
    assert!(!is_failed(&view), "asked again, so it is loading");
    wait_stats("the second refusal", &view, |s| !s.fetching).await;
    assert!(is_failed(&view));

    source.refuse(false);
    ask(&view, 90..100).await;
    assert_eq!(view.load_state(), LoadState::Partial);
    assert!(view.row(95).is_some());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refresh_loads_a_refused_window_and_hides_its_own_failure() -> Result<()> {
    let tmp = TempDir::new().unwrap();
    let source = Refusing::new(95);
    let (dio, view) = source.view(&tmp).await?;
    wait_stats("first page", &view, first_page).await;
    ask(&view, 90..100).await;
    assert!(is_failed(&view));

    dio.refresh().await?;
    settle().await;
    assert!(is_failed(&view), "still refused, still missing");

    source.refuse(false);
    dio.refresh().await?;
    wait_stats("the refreshed rows", &view, |_| view.row(95).is_some()).await;
    assert_eq!(view.load_state(), LoadState::Partial);

    source.refuse(true);
    let asked = source.asked();
    dio.refresh().await?;
    settle().await;
    assert!(source.asked() > asked);
    assert_eq!(view.load_state(), LoadState::Partial, "its rows are held");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_first_page_fails_the_view_until_asked_again() -> Result<()> {
    let tmp = TempDir::new().unwrap();
    let source = Refusing::new(5);
    let (_dio, view) = source.view(&tmp).await?;
    let stats = wait_stats("the refusal", &view, |s| s.state == ViewState::Failed).await;
    assert!(is_failed(&view));
    assert_eq!(stats.reachable, 0);

    source.refuse(false);
    view.set_viewport(0..0, 0..0);
    assert!(!is_failed(&view));
    wait_stats("the first page", &view, first_page).await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_query_or_a_newer_viewport_is_not_a_failure() -> Result<()> {
    let tmp = TempDir::new().unwrap();
    let source = Refusing::new(95);
    let (_dio, view) = source.view(&tmp).await?;
    wait_stats("first page", &view, first_page).await;
    ask(&view, 90..100).await;
    assert!(is_failed(&view));
    source.refuse(false);
    view.set_search(Some("v".into()));
    assert!(!is_failed(&view), "the failure was the old query's");

    // Moving on cancels the load that would have failed.
    let tmp = TempDir::new().unwrap();
    let gate = Arc::new(Semaphore::new(1));
    let (_dio, view) = paged_view(&tmp, Some(133), Some(gate.clone()), Some(95)).await?;
    wait_stats("first page", &view, first_page).await;
    view.set_viewport(90..100, 90..100);
    wait_stats("the load", &view, |s| s.state == ViewState::Stale).await;
    view.set_viewport(50..60, 50..60);
    gate.add_permits(100);
    wait_stats("the newer rows", &view, |_| view.row(55).is_some()).await;
    assert!(!is_failed(&view));
    Ok(())
}

/// A master that takes a search, a condition and an order on `v`.
fn every_clause_master() -> Vista {
    let metadata = VistaMetadata::new()
        .with_column(Column::new("id", "String").with_flag("id"))
        .with_column(Column::new("v", "String").with_flag("orderable"))
        .with_id_column("id");
    let capabilities = VistaCapabilities::new()
        .with(Capability::Window)
        .with(Capability::Search)
        .with(Capability::FilterOps)
        .with(Capability::Order);
    let shell = MockShell::new()
        .with_metadata(metadata)
        .with_capabilities(capabilities);
    Vista::new("items", shell)
}

/// A change to a view's query.
type Change = fn(&dyn TableScenery);

/// The rows on screen answered the query before, so when the source refuses
/// the new one they aren't its answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_new_query_shows_none_of_the_old_rows() -> Result<()> {
    let changes: [(&str, Change); 3] = [
        ("search", |view| view.set_search(Some("v".into()))),
        ("order", |view| {
            view.set_order(Some(("v".into(), SortDirection::Descending)))
        }),
        ("filter", |view| {
            view.set_filters(vec![Condition::new("v", FilterOp::Ne, "x")])
        }),
    ];
    for (what, change) in changes {
        let tmp = TempDir::new().unwrap();
        let source = Refusing::new(5);
        source.refuse(false);
        let (_dio, view) = source.view_of(every_clause_master(), &tmp).await?;
        wait_stats("first page", &view, first_page).await;
        ask(&view, 0..10).await;
        source.refuse(true);
        let asked = source.asked();

        change(view.as_ref());
        wait_stats(what, &view, |s| s.state == ViewState::Failed).await;
        assert!(is_failed(&view), "{what}");
        assert!((0..133).all(|i| view.row(i).is_none()), "{what}");
        settle().await;
        assert_eq!(source.asked(), asked + 1, "{what}");

        source.refuse(false);
        ask(&view, 0..10).await;
        assert!(!is_failed(&view), "{what}");
        assert!(view.row(5).is_some(), "{what}");
    }
    Ok(())
}

/// Rows of the query before, held away from the window the new one loaded,
/// aren't its answer either.
#[tokio::test(flavor = "multi_thread")]
async fn far_rows_of_the_query_before_are_asked_for_again() -> Result<()> {
    let tmp = TempDir::new().unwrap();
    let source = Refusing::new(5);
    source.refuse(false);
    let (_dio, view) = source.view(&tmp).await?;
    wait_stats("first page", &view, first_page).await;
    ask(&view, 90..100).await;
    source.refuse(true);

    view.set_search(Some("v".into()));
    wait_stats("the search", &view, |s| s.state == ViewState::Ready).await;
    settle().await;
    assert!(view.row(95).is_some());
    ask(&view, 0..10).await;
    assert!(is_failed(&view));
    assert!(view.row(5).is_none());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_siblings_window_never_fails_a_view_and_clears_its_failure() -> Result<()> {
    let tmp = TempDir::new().unwrap();
    let source = Arc::new(Refusing {
        omits: Some(97),
        gate: Semaphore::new(1),
        ..Refusing::over(95)
    });
    let (dio, a) = source.view(&tmp).await?;
    wait_stats("first page", &a, first_page).await;
    let b = dio.table_scenery().page_size(10).open().await?;
    let asked = source.asked();

    b.set_viewport(90..100, 90..100);
    support::poll_until("b's window", || source.asked() == asked + 1).await;
    a.set_viewport(90..100, 90..100);
    source.gate.add_permits(1);
    support::poll_until("a's window", || source.asked() == asked + 2).await;
    assert!(is_failed(&b));
    assert!(!is_failed(&a), "its own load is on its way");

    source.refuse(false);
    source.gate.add_permits(100);
    wait_stats("a's rows", &a, |s| !s.fetching).await;
    assert!(a.row(95).is_some() && a.row(97).is_none());
    assert!(!is_failed(&a));
    assert!(!is_failed(&b), "a's window answered for b too");
    Ok(())
}

/// The read that follows a change is what settles an edited row, so a failed
/// page in the same viewport must not stop it.
#[tokio::test(flavor = "multi_thread")]
async fn an_edited_row_beside_a_refused_window_settles() -> Result<()> {
    let tmp = TempDir::new().unwrap();
    let source = Refusing::new(95);
    let shell = MockShell::new()
        .with_metadata(meta(&["id", "v"]))
        .with_record("id0087", rec(&[("v", "v87")]));
    let (dio, view) = source.view_of(Vista::new("items", shell), &tmp).await?;
    wait_stats("first page", &view, first_page).await;
    ask(&view, 80..90).await;
    ask(&view, 85..96).await;
    assert!(is_failed(&view));

    source.refuse(false);
    dio.flash(ChangeFlash::partial("id0087", rec(&[("v", "mine")])))
        .await?;
    settle().await;
    let row = view.row(87).expect("the edited row");
    assert!(matches!(row.status, RowStatus::Fresh), "{:?}", row.status);
    assert!(view.row(95).is_some());
    assert!(!is_failed(&view));
    Ok(())
}

/// A view over a master that can't order copies the whole set to order it.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_whole_copy_is_made_again_when_asked() -> Result<()> {
    let tmp = TempDir::new().unwrap();
    let source = Refusing::new(500);
    let (_dio, view) = source.view(&tmp).await?;
    wait_stats("first page", &view, first_page).await;
    view.set_order(Some(("v".into(), SortDirection::Descending)));
    wait_stats("the refusal", &view, |s| s.state == ViewState::Failed).await;
    let asked = source.asked();
    settle().await;
    assert_eq!(source.asked(), asked, "it isn't retried by itself");
    let LoadState::Failed(failure) = view.load_state() else {
        panic!("{:?}", view.load_state());
    };
    assert_eq!(failure.message, NOT_LOADED);

    // A closing grid keeps its range and shows nothing.
    view.set_viewport(0..10, 0..0);
    settle().await;
    assert_eq!(source.asked(), asked, "nobody waits for the rows");
    assert!(is_failed(&view));

    source.refuse(false);
    view.set_viewport(0..10, 0..10);
    wait_stats("the copy", &view, |s| s.loaded == 133).await;
    assert_eq!(view.load_state(), LoadState::Complete);
    Ok(())
}

/// What a failure without a status says.
const NOT_LOADED: &str = "Could not load these rows. The app log has the reason.";

/// Makes the error a load fails with.
type MakeError = fn() -> VantageError;

/// The error may carry a query or an address, so the screen gets its status
/// and nothing else of it.
#[tokio::test(flavor = "multi_thread")]
async fn a_failure_shows_only_the_status_of_its_error() -> Result<()> {
    const REFUSED: &str = "Could not load these rows (status 400). The app log has the reason.";
    fn refused() -> VantageError {
        vantage_core::error!("refused", query = "_time:5m", status = 400)
    }
    let cases: [(MakeError, &str); 4] = [
        (refused, REFUSED),
        (
            || {
                Err::<(), _>(refused())
                    .context(vantage_core::error!("reading rows failed"))
                    .unwrap_err()
            },
            REFUSED,
        ),
        (
            || vantage_core::error!("refused", status = "db.example.com is down"),
            NOT_LOADED,
        ),
        (
            || vantage_core::error!("refused by db.example.com:5432"),
            NOT_LOADED,
        ),
    ];
    for (error, expected) in cases {
        let tmp = TempDir::new().unwrap();
        let source = Arc::new(Refusing {
            error,
            ..Refusing::over(5)
        });
        let (_dio, view) = source.view(&tmp).await?;
        wait_stats("the refusal", &view, |s| s.state == ViewState::Failed).await;
        let LoadState::Failed(failure) = view.load_state() else {
            panic!("{:?}", view.load_state());
        };
        assert_eq!(failure.message, expected);
    }
    Ok(())
}

/// Marks the errors of the one test that reads the log. Its subscriber is
/// the process's: `tracing` caches a callsite another test's thread reaches
/// first as disabled for a thread's own subscriber.
const LOGGED_QUERY: &str = "select logged";

/// Collects the `error` field of every event logged at ERROR that carries
/// [`LOGGED_QUERY`].
struct ErrorLog(Arc<Mutex<Vec<String>>>);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for ErrorLog {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        struct Fields<'a>(&'a Mutex<Vec<String>>);
        impl tracing::field::Visit for Fields<'_> {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                let text = format!("{value:?}");
                if field.name() == "error" && text.contains(LOGGED_QUERY) {
                    self.0.lock().unwrap().push(text);
                }
            }
        }
        if *event.metadata().level() == tracing::Level::ERROR {
            event.record(&mut Fields(&self.0));
        }
    }
}

/// A background load is quiet when nobody sees it fail; one whose failure
/// the view shows leaves the whole error in the log.
#[tokio::test]
async fn a_shown_failure_is_logged_whole() -> Result<()> {
    let log = Arc::new(Mutex::new(Vec::new()));
    let subscriber = tracing_subscriber::registry().with(ErrorLog(log.clone()));
    tracing::subscriber::set_global_default(subscriber).expect("no other subscriber");
    let tmp = TempDir::new().unwrap();
    let source = Arc::new(Refusing {
        error: || vantage_core::error!("refused", query = LOGGED_QUERY),
        ..Refusing::over(5)
    });
    source.refuse(false);
    let (dio, view) = source.view(&tmp).await?;
    wait_stats("first page", &view, first_page).await;
    ask(&view, 0..10).await;
    // The refresh must not join the viewport's request, which is waited on.
    settle().await;
    source.refuse(true);
    dio.refresh().await?;
    settle().await;
    assert!(!is_failed(&view));
    assert_eq!(log.lock().unwrap().as_slice(), [] as [String; 0]);

    let tmp = TempDir::new().unwrap();
    let (dio, view) = source.view(&tmp).await?;
    ask(&view, 0..10).await;
    assert!(is_failed(&view));
    log.lock().unwrap().clear();
    dio.refresh().await?;
    settle().await;
    let logged = log.lock().unwrap().clone();
    assert_eq!(logged.len(), 1, "the background refresh: {logged:?}");
    Ok(())
}

#[tokio::test]
async fn a_limit_reports_the_cap() -> Result<()> {
    let tmp = TempDir::new().unwrap();
    let dio = eager_dio(tmp.path().join("c.redb")).await?;
    let capped = dio.table_scenery().limit(2).open().await?;
    wait_stats("rows", &capped, |s| s.loaded == 2).await;

    capped.set_viewport(0..10, 0..10);
    let stats = wait_stats("capped viewport", &capped, |s| s.showing.is_some()).await;
    assert_eq!(stats.count(), ViewCount::Exact(2));
    assert_eq!(stats.loaded, 2);
    assert!(!stats.has_more);
    assert_eq!(stats.showing, Some(0..2));
    Ok(())
}

// ---- the snapshot's own rules ----------------------------------------------

fn stats(total: Option<usize>, total_exact: bool, loaded: usize, has_more: bool) -> ViewStats {
    let mut stats = ViewStats::default();
    stats.total = total;
    stats.total_exact = total_exact;
    stats.loaded = loaded;
    stats.has_more = has_more;
    stats
}

#[test]
fn the_count_rule_never_presents_a_partial_number_as_the_whole() {
    let exact = stats(Some(1_240), true, 100, true);
    assert_eq!(exact.count(), ViewCount::Exact(1_240));
    assert_eq!(exact.count_text(), "1,240");

    let estimated = stats(Some(1_200), false, 100, true);
    assert_eq!(estimated.count(), ViewCount::Estimated(1_200));
    assert_eq!(estimated.count_text(), "~1,200");

    let lower_bound = stats(None, false, 300, true);
    assert_eq!(lower_bound.count(), ViewCount::AtLeast(300));
    assert_eq!(lower_bound.count_text(), "300+");

    let all_there = stats(None, false, 5, false);
    assert_eq!(all_there.count(), ViewCount::Loaded(5));
    assert_eq!(all_there.count_text(), "5");
}

#[test]
fn a_count_value_drops_its_qualifier() {
    for count in [
        ViewCount::Exact(7),
        ViewCount::Estimated(7),
        ViewCount::AtLeast(7),
        ViewCount::Loaded(7),
    ] {
        assert_eq!(count.value(), 7, "{count:?}");
    }
}

#[test]
fn showing_counts_zero_while_no_grid_shows_the_view() {
    let mut idle = ViewStats::default();
    assert_eq!(idle.showing_len(), None);
    assert_eq!(idle.showing_count(), 0);
    idle.showing = Some(40..60);
    assert_eq!(idle.showing_len(), Some(20));
    assert_eq!(idle.showing_count(), 20);
}

#[test]
fn a_cap_reached_completes_the_view_at_exactly_the_cap() {
    let mut full = stats(None, false, 50, true);
    full.showing = Some(5..50);
    let capped = full.capped(10);
    assert_eq!(capped.loaded, 10);
    assert_eq!(capped.total, Some(10));
    assert!(capped.total_exact);
    assert!(!capped.has_more);
    assert_eq!(capped.showing, Some(5..10));
}

#[test]
fn a_cap_not_yet_reached_keeps_the_inner_answer_bounded_by_the_cap() {
    let mut partial = stats(Some(500), true, 3, true);
    partial.showing = Some(20..30);
    let capped = partial.capped(10);
    assert_eq!(capped.loaded, 3);
    assert_eq!(capped.total, Some(10));
    assert!(capped.has_more);
    assert_eq!(capped.showing, None, "nothing shown remains inside the cap");

    let small = stats(Some(4), true, 3, true).capped(10);
    assert_eq!(small.total, Some(4));
}

#[test]
fn the_state_marker_picks_the_most_urgent() {
    let rows = |failed, pending_write| {
        let mut rows = RowStatusSummary::default();
        rows.failed = failed;
        rows.pending_write = pending_write;
        rows
    };
    let complete = LoadState::Complete;
    assert_eq!(
        ViewState::derive(&LoadState::Loading, &rows(1, 1), true),
        ViewState::Loading
    );
    assert_eq!(
        ViewState::derive(&complete, &rows(1, 1), true),
        ViewState::Failed
    );
    assert_eq!(
        ViewState::derive(&complete, &rows(0, 1), true),
        ViewState::PendingWrites
    );
    assert_eq!(
        ViewState::derive(&complete, &rows(0, 0), true),
        ViewState::Stale
    );
    assert_eq!(
        ViewState::derive(&complete, &rows(0, 0), false),
        ViewState::Ready
    );
}
