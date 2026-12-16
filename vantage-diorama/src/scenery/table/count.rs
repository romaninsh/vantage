//! Counting the rows a view would hold under a replacement set of runtime filters.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use futures::future::BoxFuture;
use tokio::time::Instant;
use vantage_core::{Context as _, Priority, Result, error};
use vantage_vista::{Capability, Condition, VistaQuery};

use crate::dio::{AbortOnDrop, DioInner};

use super::plan::{Serving, ViewPlan, admitted_by_view};
use super::state::SharedRows;
use super::view::TableView;

/// See [`TableScenery::count_where`](super::TableScenery::count_where).
///
/// The work runs on the lens's runtime and the returned future only awaits
/// its join handle, so the caller's executor needs no tokio context. Dropping
/// the future aborts the work.
///
/// A two-pass view gets no count: its rows are the per-query index, which the
/// cache does not mirror (the cache also holds rows other queries listed), and
/// the index is still growing while list pages arrive.
pub(super) fn count_where(
    view: &TableView,
    filters: Vec<Condition>,
) -> BoxFuture<'static, Result<Option<usize>>> {
    let shared = view.shared();
    if shared.two_pass {
        return Box::pin(async { Ok(None) });
    }
    let Some(dio) = view.dio_weak.upgrade() else {
        return Box::pin(async { Ok(None) });
    };
    let mut query = view.query_with_filters(&filters);
    query.order = None;
    let runtime = dio.lens.runtime.clone();
    let task = AbortOnDrop(runtime.spawn(count(shared, dio, query)));
    Box::pin(async move { task.await.context(error!("count_where task failed"))? })
}

/// See [`TableScenery::filters_supported`](super::TableScenery::filters_supported):
/// the view's query with `filters` in place of its own, planned against the
/// Dio and decided as its rows decide their serving.
pub(super) fn filters_supported(view: &TableView, filters: &[Condition]) -> bool {
    answerable(view, view.query_with_filters(filters))
}

/// See [`TableScenery::search_supported`](super::TableScenery::search_supported):
/// the view's query with a probe search in place of its own, decided as
/// [`filters_supported`] decides. A paged view whose master can't search
/// answers yes when its Lens copies the whole set to search over.
pub(super) fn search_supported(view: &TableView) -> bool {
    let mut query = view.view_query();
    query.search = Some("x".into());
    answerable(view, query)
}

/// Whether `query`, planned as the view's rows plan their own, is served
/// rather than failed.
fn answerable(view: &TableView, query: VistaQuery) -> bool {
    let Some(dio) = view.dio_weak.upgrade() else {
        return false;
    };
    let shared = view.shared();
    let (offered, sugar, planned) = shared.plan_query(&dio, query);
    let serving = Serving::decide(&shared, &dio, &offered, &sugar, planned.as_ref());
    !matches!(serving, Serving::Failed(_))
}

/// `query` (the view query with the replacement filters, unordered), planned
/// as the view's rows plan their own. A query the master rejects has no
/// count. A paged view whose master takes all of it counts at the master;
/// one that leaves a clause over counts the whole copy its Lens's eager start
/// makes, and has no count without one. An eager view counts its cache once
/// it has settled.
async fn count(
    state: Arc<SharedRows>,
    dio: Arc<DioInner>,
    query: VistaQuery,
) -> Result<Option<usize>> {
    let Some((plan, sugar)) = plan_count(&state, &dio, query.clone()) else {
        return Ok(None);
    };
    if state.paged {
        if takes_all(&plan, &sugar) {
            return count_at_master(&plan).await;
        }
        if dio.lens.callbacks.loader.eager.is_none() {
            return Ok(None);
        }
        dio.copy_whole().await?;
    } else if !state.settled.load(Ordering::SeqCst) {
        return Ok(None);
    }
    count_in_cache(&state, &dio, &query).await.map(Some)
}

/// The rows' own query, unordered, counted at the master as [`count`] counts
/// a paged view. `None` when the master rejects the query or leaves a clause
/// of it over: no copy of the whole set is made for it.
pub(crate) async fn count_view_at_master(
    state: &SharedRows,
    dio: &DioInner,
) -> Result<Option<usize>> {
    let mut query = state.view_query();
    query.order = None;
    match plan_count(state, dio, query) {
        Some((plan, sugar)) if takes_all(&plan, &sugar) => count_at_master(&plan).await,
        _ => Ok(None),
    }
}

/// The shortest gap between the starts of two background counts of one
/// set of rows: a burst of re-reads costs one count after the running one.
const RECOUNT_GAP: Duration = Duration::from_millis(500);

/// The shortest gap between counts asked by re-reads that changed nothing
/// they read: a polled source isn't counted on every poll, and rows added
/// past the windows read are still found within this long.
const IDLE_RECOUNT_GAP: Duration = Duration::from_secs(30);

/// After a failed count, how long before the rows are counted again: a
/// polled source that fails its count doesn't fail it on every poll.
const RETRY_AFTER_FAILURE: Duration = Duration::from_secs(60);

/// The background count of a set of rows' query: at most one running, none
/// within [`RECOUNT_GAP`] of the last (nor within [`IDLE_RECOUNT_GAP`] for a
/// re-read that changed nothing) nor within [`RETRY_AFTER_FAILURE`] of a
/// failed one, and a result kept only when nothing overtook it while it ran.
#[derive(Default)]
pub(crate) struct Counter {
    run: Mutex<CountRun>,
    /// Bumped by every exact total written (a count's, a short page's, a
    /// stated one). A count whose number moved before its answer is written
    /// drops it, so it never replaces an exact total newer than itself.
    asked: AtomicU64,
    /// `total` is a count's answer.
    counted: AtomicBool,
    /// One past the furthest slot a window served since the running count
    /// (or the last [`begin_count`](Self::begin_count)) was sent. A count
    /// below it is older than rows the source served, and is dropped rather
    /// than cut them off: rows a re-read or a full page bound while it ran
    /// are kept.
    reached: AtomicUsize,
    /// The rows are a copy whose end nobody counted (other filters or
    /// search, or another order before a count landed) and their first load
    /// hasn't landed: it reads at least a page from the top, or, read
    /// further down, counts the set unless it ends it.
    fresh_set: AtomicBool,
    /// A load has landed on these rows: a re-read is one that follows it.
    landed: AtomicBool,
}

#[derive(Default)]
struct CountRun {
    running: bool,
    /// Another count is due when the running one ends: a re-read while one
    /// runs doesn't drop it, so a count slower than the poll still lands.
    wanted: bool,
    /// Ever asked for: a re-read counts again only rows counted before.
    ever: bool,
    last: Option<Instant>,
    /// When the count running, or the last one kept, was sent. A read that
    /// began before it needs no count of its own; a dropped or failed count
    /// serves none.
    serving: Option<Instant>,
    /// A read relied on the running count: if that count is dropped, the
    /// read gets one of its own.
    relied_on: bool,
    /// After a failed count, none before this.
    retry_at: Option<Instant>,
    /// The last count failed: a repeat failure logs at debug.
    failed: bool,
}

impl Counter {
    /// Whether the rows' `total` is a count's answer.
    pub(crate) fn counted(&self) -> bool {
        self.counted.load(Ordering::SeqCst)
    }

    /// Whether a count was ever asked for these rows.
    pub(crate) fn ever_asked(&self) -> bool {
        self.run.lock().unwrap().ever
    }

    /// Mark the rows as a changed set awaiting its first load.
    pub(crate) fn mark_fresh_set(&self) {
        self.fresh_set.store(true, Ordering::SeqCst);
    }

    /// Whether the rows' first load since a change of set is still to land.
    pub(crate) fn fresh_set(&self) -> bool {
        self.fresh_set.load(Ordering::SeqCst)
    }

    /// The first load since a change of set landed: whether it was that.
    pub(crate) fn take_fresh_set(&self) -> bool {
        self.fresh_set.swap(false, Ordering::SeqCst)
    }

    /// A load landed: whether one had landed before.
    pub(crate) fn note_load(&self) -> bool {
        self.landed.swap(true, Ordering::SeqCst)
    }

    /// Rows of the same set in another order. A failed count's back-off
    /// holds for them. So does `old`'s count once it landed: a re-read after
    /// their reload counts them again when one of `old` would have, and
    /// returns `true`. A count still running stays with `old` and is lost
    /// with it, so `false`: the rows find their own end.
    pub(crate) fn inherit(&self, old: &Counter) -> bool {
        let from = old.run.lock().unwrap();
        let mut run = self.run.lock().unwrap();
        run.retry_at = from.retry_at;
        run.failed = from.failed;
        if !old.counted() {
            // Backing off, the rows are counted again once it is over.
            if from.retry_at.is_some() {
                run.ever = from.ever;
            }
            return false;
        }
        self.counted.store(true, Ordering::SeqCst);
        run.ever = from.ever;
        run.last = from.last;
        run.serving = from.serving;
        true
    }

    /// A window served slot `idx`.
    pub(crate) fn saw(&self, idx: usize) {
        self.reached.fetch_max(idx + 1, Ordering::SeqCst);
    }

    /// The current request number, for a count about to be sent.
    pub(crate) fn asked(&self) -> u64 {
        self.asked.load(Ordering::SeqCst)
    }

    /// The request number for a count sent outside the background loop.
    /// `reached` starts over for it unless a background count is running,
    /// whose span since its own send already covers this one.
    pub(crate) fn begin_count(&self) -> u64 {
        let run = self.run.lock().unwrap();
        if !run.running {
            self.reached.store(0, Ordering::SeqCst);
        }
        self.asked()
    }

    /// Claim the total's slot for writing `total`, under the total's lock. A
    /// count's answer (`counted_as_of`) claims it only while the request
    /// number is still the one it was sent at and no window served a slot
    /// past it; any other write claims it, and an exact one overtakes
    /// running counts.
    pub(crate) fn claim(
        &self,
        counted_as_of: Option<u64>,
        total: Option<usize>,
        exact: bool,
    ) -> bool {
        match counted_as_of {
            Some(asked) => {
                if total.unwrap_or_default() < self.reached.load(Ordering::SeqCst) {
                    return false;
                }
                if self
                    .asked
                    .compare_exchange(asked, asked + 1, Ordering::SeqCst, Ordering::SeqCst)
                    .is_err()
                {
                    return false;
                }
                self.counted.store(true, Ordering::SeqCst);
            }
            None => {
                if exact {
                    self.asked.fetch_add(1, Ordering::SeqCst);
                }
                self.counted.store(false, Ordering::SeqCst);
            }
        }
        true
    }
}

impl SharedRows {
    /// Count the rows' query at the master in the background, when it can
    /// be counted: the source states no total, some view of the rows shows
    /// them uncapped, and the rows load windows, or list pages of a master
    /// with `Window` that no view refines locally. Rows never wait for it.
    /// A count already running finishes, and one more follows it.
    pub(crate) fn request_count(self: &Arc<Self>) {
        self.count_unless_sent_since(None, false);
    }

    /// [`request_count`](Self::request_count) for rows a read that began at
    /// `read_at` brought: a count sent since, running or done, already saw
    /// them, so a burst of re-reads of one change costs one count. `read_at`
    /// is taken before the read's query runs, so a count sent in between
    /// may miss a write the read saw; the total then trails by that write
    /// until the next read.
    pub(crate) fn request_count_since(self: &Arc<Self>, read_at: Instant) {
        self.count_unless_sent_since(Some(read_at), false);
    }

    /// [`request_count_since`](Self::request_count_since) for a re-read of
    /// counted rows. One that follows a change (a row it read, the total, or
    /// a change the source announced) counts again; one that found
    /// everything as it was counts only once [`IDLE_RECOUNT_GAP`] has passed
    /// since the last count was sent.
    pub(crate) fn request_recount_since(self: &Arc<Self>, read_at: Instant, changed: bool) {
        self.count_unless_sent_since(Some(read_at), !changed);
    }

    fn count_unless_sent_since(self: &Arc<Self>, read_at: Option<Instant>, idle: bool) {
        let Some(dio) = self.dio_weak.upgrade() else {
            return;
        };
        if !self.countable(&dio) {
            return;
        }
        {
            let mut run = self.counter.run.lock().unwrap();
            if run.retry_at.is_some_and(|at| Instant::now() < at) {
                return;
            }
            if idle
                && run
                    .last
                    .is_some_and(|last| Instant::now() < last + IDLE_RECOUNT_GAP)
            {
                return;
            }
            if let (Some(read_at), Some(sent)) = (read_at, run.serving)
                && sent >= read_at
            {
                run.relied_on |= run.running;
                return;
            }
            run.wanted = true;
            run.ever = true;
            if run.running {
                return;
            }
            run.running = true;
        }
        let task = dio.lens.runtime.spawn(count_loop(Arc::downgrade(self)));
        self.tasks.hold(task);
    }

    fn countable(&self, dio: &DioInner) -> bool {
        if self.total_ever_stated() {
            return false;
        }
        let uncapped = self.views.lock().unwrap().values().any(|hook| !hook.capped);
        if !uncapped {
            return false;
        }
        if self.two_pass {
            !self.local_refine() && dio.master.capabilities().has(Capability::Window)
        } else {
            self.is_chunk_loaded()
        }
    }

    /// The running count's answer was dropped: it serves no read, and a read
    /// that relied on it is counted again.
    fn drop_count(&self) {
        let mut run = self.counter.run.lock().unwrap();
        run.serving = None;
        if std::mem::take(&mut run.relied_on) {
            run.wanted = true;
        }
    }

    /// No count of these rows for [`RETRY_AFTER_FAILURE`]. With `failed`,
    /// marks the count failed and returns whether the one before failed too.
    fn back_off_counting(&self, failed: bool) -> bool {
        let mut run = self.counter.run.lock().unwrap();
        run.wanted = false;
        run.serving = None;
        run.relied_on = false;
        run.retry_at = Some(Instant::now() + RETRY_AFTER_FAILURE);
        failed && std::mem::replace(&mut run.failed, true)
    }
}

/// Run the counts asked for until none is wanted.
async fn count_loop(rows: Weak<SharedRows>) {
    loop {
        let wait = {
            let Some(state) = rows.upgrade() else {
                return;
            };
            let mut run = state.counter.run.lock().unwrap();
            if !run.wanted {
                run.running = false;
                return;
            }
            run.last.map(|last| last + RECOUNT_GAP)
        };
        if let Some(at) = wait {
            tokio::time::sleep_until(at).await;
        }
        let Some(state) = rows.upgrade() else {
            return;
        };
        let Some(dio) = state.dio_weak.upgrade() else {
            return;
        };
        let asked = {
            let mut run = state.counter.run.lock().unwrap();
            let now = Instant::now();
            run.wanted = false;
            run.last = Some(now);
            run.serving = Some(now);
            run.relied_on = false;
            state.counter.reached.store(0, Ordering::SeqCst);
            state.counter.asked()
        };
        let counted = Priority::Background
            .scope(count_view_at_master(&state, &dio))
            .await;
        if let Ok(Some(_)) = counted {
            // The master counts again, whether or not this answer is kept.
            state.counter.run.lock().unwrap().failed = false;
        }
        if state.counter.asked() != asked {
            // An exact total newer than the answer stands; a request made
            // meanwhile counts again.
            state.drop_count();
            continue;
        }
        match counted {
            Ok(Some(total)) => {
                // `None`: overtaken by an exact total, or the source served
                // rows past it after it was sent.
                let Some(moved) = state.set_counted_total(total, asked) else {
                    state.drop_count();
                    continue;
                };
                crate::debug::tapline!(
                    dio.tap(),
                    "total",
                    "{} rows — counted",
                    crate::debug::num(total),
                );
                if moved {
                    state.bump_generation();
                }
            }
            Ok(None) => {
                tracing::debug!(
                    target: "vantage_diorama::source",
                    table = %dio.master.name(),
                    "the master can't count the view whole; its total stays unknown",
                );
                state.back_off_counting(false);
            }
            Err(e) => {
                if state.back_off_counting(true) {
                    tracing::debug!(
                        target: "vantage_diorama::source",
                        table = %dio.master.name(),
                        error = %e,
                        "counting the view failed again; its total stays unknown",
                    );
                } else {
                    tracing::warn!(
                        target: "vantage_diorama::source",
                        table = %dio.master.name(),
                        error = %e,
                        "counting the view failed; its total stays unknown, and it is not counted again for a minute",
                    );
                }
            }
        }
    }
}

/// `query` planned as the rows plan their own, with the clauses on sugar
/// outputs. `None` when the master rejects it.
fn plan_count(
    state: &SharedRows,
    dio: &DioInner,
    query: VistaQuery,
) -> Option<(ViewPlan, VistaQuery)> {
    let (_, sugar, planned) = state.plan_query(dio, query);
    match planned {
        Ok(plan) => Some((plan, sugar)),
        Err(e) => {
            tracing::debug!(
                target: "vantage_diorama::filter",
                table = %dio.master.name(),
                error = %e,
                "count: the master rejected the query — no count",
            );
            None
        }
    }
}

/// Whether the master takes every clause, so its count is the view's.
fn takes_all(plan: &ViewPlan, sugar: &VistaQuery) -> bool {
    !plan.has_residual() && sugar.is_empty()
}

async fn count_at_master(plan: &ViewPlan) -> Result<Option<usize>> {
    let n = plan.narrowed().count().await?;
    Ok(usize::try_from(n).ok())
}

/// The cached rows `query` and the Dio's residual admit, read as the view
/// reads them. Rows still missing augmented values a clause names are
/// hydrated first, so no gap is counted or dropped.
async fn count_in_cache(
    state: &SharedRows,
    dio: &Arc<DioInner>,
    query: &VistaQuery,
) -> Result<usize> {
    let reader = state.reader(dio);
    let mut rows = reader.list_values().await?;
    if dio.names_augmented(query) {
        dio.hydrate(&mut rows).await?;
        if state.read_cache.is_some() {
            // The hydrated rows are in the cache; the sugared reader adds
            // its outputs over them.
            rows = reader.list_values().await?;
        }
    }
    let query = dio.master.comparable(query);
    Ok(rows
        .values()
        .filter(|row| admitted_by_view(dio, &query, row))
        .count())
}
