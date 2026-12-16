//! A list counts itself: behind a full first page from a source that states
//! no total, the view's query is counted at the master once, in the
//! background, and the count is the view's exact total.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use tokio::sync::Semaphore;
use vantage_core::{Result, error};
use vantage_diorama::{Cache, ChangeEvent, Dio, Loader, TableScenery, ViewStats};
use vantage_types::Record;
use vantage_vista::{
    Condition, FilterOp, Page, SortDirection, TableShell, Vista, forward_table_shell,
};

mod support;
use support::views::{numbers_of, serve_window};
use support::{
    augmented_dio, fixed_augmentation, memory_lens, poll_until, quick_lens, size_detail,
};

/// A master whose `count` is recorded, and can be held on a gate or failed,
/// and whose windows state no total. A held count answers with the rows
/// there were when it was sent.
#[derive(Clone)]
struct Counting {
    inner: Box<dyn TableShell>,
    probe: Probe,
}

/// What a test sees of and does to [`Counting`].
#[derive(Clone, Default)]
struct Probe {
    counts: Arc<AtomicUsize>,
    gate: Option<Arc<Semaphore>>,
    fail: Arc<AtomicBool>,
    /// A window load over slot 133 holds after binding its rows while this
    /// is set.
    hold_windows: Arc<AtomicBool>,
    /// A held window load is waiting.
    held: Arc<AtomicBool>,
    /// How long each count takes.
    delay: Duration,
    /// Counts running now, and the most that ever ran at once.
    running: Arc<AtomicUsize>,
    most_running: Arc<AtomicUsize>,
}

impl Probe {
    fn gated() -> Self {
        Self {
            gate: Some(Arc::new(Semaphore::new(0))),
            ..Self::default()
        }
    }

    fn counts(&self) -> usize {
        self.counts.load(Ordering::SeqCst)
    }

    fn release(&self) {
        self.let_through(100);
    }

    fn let_through(&self, counts: usize) {
        if let Some(gate) = &self.gate {
            gate.add_permits(counts);
        }
    }
}

/// Add the `n`th row at the end of the master, and say so as a live follow
/// would: the change the source announces.
fn add_row(shell: &vantage_vista::mocks::MockShell, n: usize) -> ChangeEvent {
    let id = format!("r{n:03}");
    let mut row = Record::new();
    row.insert("id".into(), ciborium::Value::Text(id.clone()));
    row.insert("n".into(), ciborium::Value::Integer((n as i64).into()));
    shell.set_record(&id, row.clone());
    ChangeEvent::Inserted { id, new: Some(row) }
}

forward_table_shell!(Counting, inner, {
    async fn count(&self) -> Result<i64> {
        self.probe.counts.fetch_add(1, Ordering::SeqCst);
        let now = self.probe.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.probe.most_running.fetch_max(now, Ordering::SeqCst);
        let counted = self.inner.count().await;
        if let Some(gate) = &self.probe.gate {
            gate.acquire().await.expect("gate").forget();
        }
        tokio::time::sleep(self.probe.delay).await;
        self.probe.running.fetch_sub(1, Ordering::SeqCst);
        if self.probe.fail.load(Ordering::SeqCst) {
            return Err(error!("the master failed the count"));
        }
        counted
    }

    async fn fetch_window(&self, offset: usize, limit: usize) -> Result<Page> {
        let mut page = self.inner.fetch_window(offset, limit).await?;
        page.total = None;
        Ok(page)
    }
});

/// A master of `n` rows, `r001`.. with `n` 1.., counted through `probe`.
fn master(n: usize, probe: &Probe) -> (Vista, vantage_vista::mocks::MockShell) {
    let ids: Vec<String> = (1..=n).map(|i| format!("r{i:03}")).collect();
    let rows: Vec<(&str, Option<i64>)> = ids
        .iter()
        .zip(1..)
        .map(|(id, i)| (id.as_str(), Some(i)))
        .collect();
    let shell = numbers_of(&rows);
    let probe = probe.clone();
    let vista = Vista::new("t", shell.clone()).map_shell(|inner| Counting { inner, probe });
    (vista, shell)
}

/// A paged Dio over `n` rows whose windows state no total, or `stated`.
async fn windows(
    n: usize,
    probe: &Probe,
    stated: Option<usize>,
) -> (Dio, vantage_vista::mocks::MockShell) {
    let (vista, shell) = master(n, probe);
    let (hold, held) = (probe.hold_windows.clone(), probe.held.clone());
    let loader = Loader::paged(move |cx, range, query, sink| {
        let (hold, held) = (hold.clone(), held.clone());
        async move {
            if let Some(total) = stated {
                sink.set_total(total);
            }
            let last = range.contains(&133);
            serve_window(cx, range, query, sink, false).await?;
            while last && hold.load(Ordering::SeqCst) {
                held.store(true, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Ok(())
        }
    });
    let dio = memory_lens(loader).dio(vista).build().await.expect("dio");
    (dio, shell)
}

async fn open(dio: &Dio) -> Arc<dyn TableScenery> {
    dio.table_scenery()
        .page_size(10)
        .open()
        .await
        .expect("open")
}

/// Wait until the view's stats satisfy `ok`; the timeout bounds a hang.
async fn wait_stats(
    what: &str,
    view: &Arc<dyn TableScenery>,
    ok: impl Fn(&ViewStats) -> bool,
) -> ViewStats {
    let mut rx = view.subscribe_view_stats();
    let found = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            rx.borrow_and_update();
            let stats = view.view_stats();
            if ok(&stats) {
                return stats;
            }
            rx.changed().await.expect("view stats channel closed");
        }
    })
    .await;
    found.unwrap_or_else(|_| panic!("timed out waiting for {what}: {:?}", view.view_stats()))
}

fn first_page(stats: &ViewStats) -> bool {
    stats.loaded >= 1 && stats.reachable > 0
}

/// Let background work that could still start a count run.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(150)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_first_page_does_not_wait_for_the_count() {
    let probe = Probe::gated();
    let (dio, _) = windows(133, &probe, None).await;
    let view = open(&dio).await;
    let stats = wait_stats("first page", &view, |s| s.loaded == 10 && s.reachable > 0).await;
    assert_eq!(stats.total, None);
    assert_eq!(stats.reachable, 20);
    poll_until("the count asked", || probe.counts() == 1).await;

    probe.release();
    let stats = wait_stats("the count", &view, |s| s.total.is_some()).await;
    assert_eq!(stats.total, Some(133));
    assert!(stats.total_exact);
    assert_eq!(stats.reachable, 133);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_count_follows_the_filter() {
    let probe = Probe::default();
    let (dio, _) = windows(133, &probe, None).await;
    let view = open(&dio).await;
    wait_stats("the count", &view, |s| s.total == Some(133)).await;

    // A grid re-declares the few rows it shows right after the change, so
    // the reload reads those, not a page: the new set is still counted.
    view.set_filters(vec![Condition::new("n", FilterOp::Lte, 120)]);
    view.set_viewport(0..4, 0..4);
    let stats = wait_stats("the filtered count", &view, |s| s.total == Some(120)).await;
    assert!(stats.total_exact);

    // A grid keeps its place on a change: the reload reads only far rows.
    view.set_viewport(100..110, 100..110);
    poll_until("rows 100-109", || view.row(109).is_some()).await;
    view.set_filters(vec![Condition::new("n", FilterOp::Lte, 115)]);
    view.set_viewport(100..110, 100..110);
    let stats = wait_stats("the count read far", &view, |s| s.total == Some(115)).await;
    assert!(stats.total_exact);

    // A new order holds the same rows: their count stands.
    let counted = probe.counts();
    view.set_order(Some(("n".into(), SortDirection::Descending)));
    view.set_viewport(100..110, 100..110);
    settle().await;
    let stats = view.view_stats();
    assert_eq!(stats.total, Some(115));
    assert!(stats.total_exact);
    assert_eq!(probe.counts(), counted, "counted the same rows again");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_short_first_page_sends_no_count() {
    let probe = Probe::default();
    let (dio, _) = windows(7, &probe, None).await;
    let view = open(&dio).await;
    let stats = wait_stats("the short page", &view, |s| s.total_exact).await;
    assert_eq!(stats.total, Some(7));
    settle().await;
    assert_eq!(probe.counts(), 0);

    // Re-sorted and re-read, the set still fits its first page.
    view.set_order(Some(("n".into(), SortDirection::Descending)));
    view.set_viewport(0..7, 0..7);
    settle().await;
    view.refresh_source();
    settle().await;
    view.refresh_source();
    settle().await;
    assert_eq!(probe.counts(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stated_total_sends_no_count() {
    let probe = Probe::default();
    let (dio, _) = windows(133, &probe, Some(133)).await;
    let view = open(&dio).await;
    wait_stats("the stated total", &view, |s| {
        s.total == Some(133) && s.loaded == 10
    })
    .await;
    settle().await;
    assert_eq!(probe.counts(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_limited_view_sends_no_count() {
    let probe = Probe::default();
    let (dio, _) = windows(133, &probe, None).await;
    let view = dio
        .table_scenery()
        .page_size(10)
        .limit(5)
        .open()
        .await
        .expect("open");
    wait_stats("the cap", &view, |s| s.loaded == 5).await;
    settle().await;
    assert_eq!(probe.counts(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_count_of_a_replaced_query_is_dropped() {
    let probe = Probe::gated();
    let (dio, _) = windows(133, &probe, None).await;
    let view = open(&dio).await;
    wait_stats("first page", &view, first_page).await;
    poll_until("the first count asked", || probe.counts() == 1).await;

    view.set_filters(vec![Condition::new("n", FilterOp::Lte, 40)]);
    poll_until("the second count asked", || probe.counts() == 2).await;
    probe.release();
    let stats = wait_stats("a count", &view, |s| s.total.is_some()).await;
    assert_eq!(stats.total, Some(40));
    settle().await;
    assert_eq!(view.view_stats().total, Some(40));
}

#[tokio::test(start_paused = true)]
async fn a_change_counts_again() {
    let probe = Probe::default();
    let (dio, shell) = windows(200, &probe, None).await;
    let view = open(&dio).await;
    wait_stats("the count", &view, |s| s.total == Some(200)).await;
    // A row added past the windows read changes nothing they read: the
    // re-reads find it once the idle gap since the last count has passed.
    tokio::time::sleep(Duration::from_secs(31)).await;
    let counted = probe.counts();

    add_row(&shell, 201);
    for _ in 0..5 {
        view.refresh_source();
    }
    let stats = wait_stats("the recount", &view, |s| s.total == Some(201)).await;
    assert!(stats.total_exact);
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(view.view_stats().total, Some(201));
    assert_eq!(probe.counts() - counted, 1);

    // One change heard twice, as when two followers of a source both hear
    // it. Each re-read follows a change, so neither waits for the idle gap:
    // the second read begins before the count the first one asks for is
    // sent, so that count serves both.
    view.set_viewport(130..140, 130..140);
    wait_stats("rows 130-139", &view, |s| s.loaded == 20).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let counted = probe.counts();
    let change = add_row(&shell, 202);
    probe.hold_windows.store(true, Ordering::SeqCst);
    dio.apply_change(change.clone()).await.expect("the change");
    poll_until("the first read held", || probe.held.load(Ordering::SeqCst)).await;
    dio.apply_change(change).await.expect("the change again");
    tokio::time::sleep(Duration::from_millis(50)).await;
    probe.hold_windows.store(false, Ordering::SeqCst);
    wait_stats("the recount", &view, |s| s.total == Some(202)).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(view.view_stats().total, Some(202));
    assert_eq!(probe.counts() - counted, 1);
}

/// A change the source announces counts again at once, even one past the
/// rows on screen, which a re-read of them can't see.
#[tokio::test(flavor = "multi_thread")]
async fn an_announced_change_past_the_window_counts_again() {
    let probe = Probe::default();
    let (dio, shell) = windows(133, &probe, None).await;
    let view = open(&dio).await;
    wait_stats("the count", &view, |s| s.total == Some(133)).await;

    shell.remove_record("r120");
    let deleted = ChangeEvent::Deleted { id: "r120".into() };
    dio.apply_change(deleted).await.expect("the delete");
    let stats = wait_stats("the delete counted", &view, |s| s.total == Some(132)).await;
    assert!(stats.total_exact);

    let inserted = add_row(&shell, 140);
    dio.apply_change(inserted).await.expect("the insert");
    let stats = wait_stats("the insert counted", &view, |s| s.total == Some(133)).await;
    assert!(stats.total_exact);
}

/// A count still running when the order changes goes with the old rows;
/// the re-sorted rows find their own total.
#[tokio::test(flavor = "multi_thread")]
async fn a_sort_while_the_count_runs_is_counted() {
    let probe = Probe::gated();
    let (dio, _) = windows(133, &probe, None).await;
    let view = open(&dio).await;
    wait_stats("first page", &view, first_page).await;
    poll_until("the count sent", || probe.counts() == 1).await;

    view.set_order(Some(("n".into(), SortDirection::Descending)));
    view.set_viewport(0..4, 0..4);
    probe.release();
    let stats = wait_stats("the sorted count", &view, |s| s.total == Some(133)).await;
    assert!(stats.total_exact);
}

/// A grid can apply its sort before the opening page lands.
#[tokio::test(flavor = "multi_thread")]
async fn a_sort_before_the_first_page_is_counted() {
    let probe = Probe::default();
    let (dio, _) = windows(133, &probe, None).await;
    let view = open(&dio).await;
    view.set_order(Some(("n".into(), SortDirection::Descending)));
    view.set_viewport(0..4, 0..4);
    let stats = wait_stats("the count", &view, |s| s.total == Some(133)).await;
    assert!(stats.total_exact);
}

/// Polls that find nothing changed don't count each time; a changed row
/// counts again at once, and an idle poll counts again after the idle gap,
/// so rows added past the window are still found.
#[tokio::test(start_paused = true)]
async fn an_idle_poll_recounts_only_after_the_idle_gap() {
    let probe = Probe::default();
    let (dio, shell) = windows(200, &probe, None).await;
    let view = open(&dio).await;
    wait_stats("the count", &view, |s| s.total == Some(200)).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let counted = probe.counts();

    for _ in 0..5 {
        view.refresh_source();
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    assert_eq!(probe.counts(), counted, "an idle poll counted");

    let mut row = Record::new();
    row.insert("id".into(), ciborium::Value::Text("r001".into()));
    row.insert("n".into(), ciborium::Value::Integer(1001.into()));
    shell.set_record("r001", row);
    view.refresh_source();
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(probe.counts(), counted + 1, "a changed row wasn't counted");

    add_row(&shell, 201);
    tokio::time::sleep(Duration::from_secs(31)).await;
    view.refresh_source();
    let stats = wait_stats("the idle recount", &view, |s| s.total == Some(201)).await;
    assert!(stats.total_exact);
    assert_eq!(probe.counts(), counted + 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_older_count_keeps_rows_found_after_it_started() {
    let probe = Probe::gated();
    let (dio, shell) = windows(133, &probe, None).await;
    let view = open(&dio).await;
    wait_stats("first page", &view, first_page).await;
    poll_until("the count sent", || probe.counts() == 1).await;

    add_row(&shell, 134);
    view.set_viewport(130..140, 130..140);
    wait_stats("the end", &view, |s| s.total == Some(134) && s.loaded == 14).await;
    probe.release();
    settle().await;
    let stats = view.view_stats();
    assert_eq!(stats.total, Some(134));
    assert_eq!(stats.loaded, 14);
    assert!(view.row(133).is_some(), "the older count cut off row 134");
}

/// A full page states no end, so only the rows it served show the count
/// is older than them.
#[tokio::test(flavor = "multi_thread")]
async fn an_older_count_keeps_a_full_page_past_it() {
    let probe = Probe::gated();
    let (dio, shell) = windows(20, &probe, None).await;
    let view = open(&dio).await;
    wait_stats("first page", &view, first_page).await;
    poll_until("the count sent", || probe.counts() == 1).await;

    for n in 21..=25 {
        add_row(&shell, n);
    }
    view.set_viewport(15..25, 15..25);
    wait_stats("the full page", &view, |s| s.loaded == 20).await;
    probe.release();
    settle().await;
    let stats = view.view_stats();
    assert_eq!(stats.loaded, 20);
    assert!(view.row(24).is_some(), "the older count cut off row 25");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_older_count_keeps_rows_a_re_read_found() {
    let probe = Probe::gated();
    let (dio, shell) = windows(133, &probe, None).await;
    let view = open(&dio).await;
    wait_stats("first page", &view, first_page).await;
    poll_until("the first count sent", || probe.counts() == 1).await;
    view.set_viewport(130..140, 130..140);
    wait_stats("the end", &view, |s| s.total == Some(133) && s.loaded == 13).await;

    // A re-read that finds a row changed counts again: that count is sent,
    // and held, before the row is added.
    let mut changed = Record::new();
    changed.insert("id".into(), ciborium::Value::Text("r131".into()));
    changed.insert("n".into(), ciborium::Value::Integer(1131.into()));
    shell.set_record("r131", changed);
    view.refresh_source();
    settle().await;
    probe.let_through(1);
    poll_until("the re-read's count sent", || probe.counts() == 2).await;

    // The next re-read binds the new row and holds before its commit; the
    // older count lands right there.
    add_row(&shell, 134);
    probe.hold_windows.store(true, Ordering::SeqCst);
    view.refresh_source();
    poll_until("the new row bound", || probe.held.load(Ordering::SeqCst)).await;
    probe.release();
    settle().await;
    probe.hold_windows.store(false, Ordering::SeqCst);
    wait_stats("the new row", &view, |s| {
        s.total == Some(134) && s.loaded == 14
    })
    .await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    let stats = view.view_stats();
    assert_eq!(stats.total, Some(134));
    assert_eq!(stats.loaded, 14);
    assert!(view.row(133).is_some(), "the older count cut off row 134");
}

#[tokio::test(start_paused = true)]
async fn a_failing_count_is_not_retried_on_every_poll() {
    let probe = Probe::default();
    probe.fail.store(true, Ordering::SeqCst);
    let (dio, _) = windows(133, &probe, None).await;
    let view = open(&dio).await;
    wait_stats("first page", &view, first_page).await;
    poll_until("the count sent", || probe.counts() == 1).await;

    for _ in 0..5 {
        view.refresh_source();
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    assert_eq!(probe.counts(), 1);

    // Re-sorted, the rows still back off.
    view.set_order(Some(("n".into(), SortDirection::Descending)));
    view.set_viewport(0..4, 0..4);
    tokio::time::sleep(Duration::from_secs(1)).await;
    view.refresh_source();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(probe.counts(), 1);

    // A minute on, a re-read tries again.
    tokio::time::sleep(Duration::from_secs(60)).await;
    view.refresh_source();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(probe.counts(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_slow_count_lands_on_a_polled_source() {
    let probe = Probe {
        delay: Duration::from_secs(3),
        ..Probe::default()
    };
    let (dio, _) = windows(133, &probe, None).await;
    let view = open(&dio).await;
    wait_stats("first page", &view, first_page).await;

    for _ in 0..5 {
        view.refresh_source();
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let stats = view.view_stats();
    assert_eq!(stats.total, Some(133));
    assert!(stats.total_exact);
    assert_eq!(probe.most_running.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_count_leaves_the_horizon() {
    let probe = Probe::default();
    probe.fail.store(true, Ordering::SeqCst);
    let (dio, _) = windows(133, &probe, None).await;
    let view = open(&dio).await;
    wait_stats("first page", &view, |s| s.loaded == 10 && s.reachable > 0).await;
    poll_until("the count asked", || probe.counts() == 1).await;
    settle().await;
    let stats = view.view_stats();
    assert_eq!(stats.total, None);
    assert_eq!(stats.reachable, 20);

    view.set_viewport(10..20, 10..20);
    let stats = wait_stats("the horizon moves", &view, |s| s.loaded == 20).await;
    assert_eq!(stats.total, None);
    assert_eq!(stats.reachable, 30);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_last_page_keeps_the_count() {
    let probe = Probe::default();
    let (dio, _) = windows(130, &probe, None).await;
    let view = open(&dio).await;
    wait_stats("the count", &view, |s| s.total == Some(130)).await;

    view.set_viewport(120..130, 120..130);
    wait_stats("the last page", &view, |s| s.loaded == 20).await;
    settle().await;
    let stats = view.view_stats();
    assert_eq!(stats.total, Some(130));
    assert!(stats.total_exact);

    // No row can come past the counted end.
    view.set_viewport(9000..9050, 9000..9050);
    assert!(!view.view_stats().fetching);
}

#[tokio::test(flavor = "multi_thread")]
async fn list_pages_are_counted() {
    let probe = Probe::default();
    let (vista, _) = master(45, &probe);
    let ids: Vec<String> = (1..=45).map(|i| format!("r{i:03}")).collect();
    let sizes = size_detail(ids.iter().map(|id| (id.as_str(), "1")));
    let dio = augmented_dio(
        &quick_lens(Cache::memory()),
        vista,
        vec![fixed_augmentation(Vista::new("sizes", sizes), &["size"])],
    )
    .await;
    let view = open(&dio).await;
    let stats = wait_stats("the count", &view, |s| s.total.is_some() && s.loaded == 10).await;
    assert_eq!(stats.total, Some(45));
    assert_eq!(stats.reachable, 20);
    assert!(view.has_more());
}
