//! Reading and refreshing individual rows and the loaded window.

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::dio::DioInner;
use crate::dio::augment_scheduler::AugmentTicket;
use crate::dio::query_index::QueryIndex;
use crate::scenery::enriched_record::{EnrichedRecord, RowStatus};

use super::super::view::ViewId;
use super::super::view_stats::TotalKind;
use super::super::{LoadFailure, ViewportRequest};
use super::SharedRows;

const ATTACH_REPULL_WINDOW: std::time::Duration = std::time::Duration::from_secs(2);

fn covers(range: &Range<usize>, inner: &Range<usize>) -> bool {
    range.start <= inner.start && inner.end <= range.end
}

/// The rows in both ranges; an empty range when there are none.
fn overlap(a: &Range<usize>, b: &Range<usize>) -> Range<usize> {
    let start = a.start.max(b.start);
    start..a.end.min(b.end).max(start)
}

impl SharedRows {
    /// The cache this view reads rows from: the Dio's own, or the sugared
    /// wrapper over it. Writes — and read-backs that feed a write — always
    /// use the Dio's cache, so sugar never reaches it.
    pub(crate) fn reader(
        &self,
        dio_inner: &DioInner,
    ) -> Arc<dyn crate::lens::cache_backend::CacheTable> {
        match &self.read_cache {
            Some(sugared) => sugared.clone(),
            None => dio_inner.cache.clone(),
        }
    }

    /// Stamp the slot for `id` with `status`, re-reading its current cache
    /// value (the optimistic-write affordance — `PendingWrite` while a write is
    /// in flight, `WriteFailed` after a rollback). No-op if the row isn't in
    /// this scenery's window. Bumps generation so bound widgets repaint.
    pub(crate) async fn mark_row(&self, id: &str, status: RowStatus) {
        let Some(dio_inner) = self.dio_weak.upgrade() else {
            return;
        };
        let Some(idx) = self.id_to_idx.read().unwrap().get(id).copied() else {
            return;
        };
        let Ok(Some(rec)) = self.reader(&dio_inner).get_value(id).await else {
            return;
        };
        let enriched = EnrichedRecord::now(rec, status);
        {
            let mut rows = self.rows.write().unwrap();
            rows.insert(idx, Arc::new(enriched));
            self.forget_idx_to_id();
        }
        self.bump_generation();
    }

    /// True for a single-pass scenery serving its current query from windows
    /// the paged loader reads ([`Serving::Windows`](super::super::plan::Serving)).
    /// This is the variant whose refresh re-fetches the visible window in
    /// place instead of reseeding from cache — reseeding would only re-show
    /// whatever happens to be cached (and shows nothing if the cache was just
    /// cleared).
    ///
    /// Only a view whose [`paged`](Self::paged) decision, recorded at open,
    /// is true can serve windows, for the reason given there. Asking the lens
    /// instead makes every scenery under a shared lens claim to be paged, and
    /// an eager one then answers a landed dataset by re-fetching a viewport it
    /// never fetches through — so the rows its eager start just wrote to the
    /// cache never reach the visible map, and the grid stays empty until
    /// something reopens it over the warm cache.
    pub(crate) fn is_chunk_loaded(&self) -> bool {
        self.serving.read().unwrap().is_windows()
    }

    /// Re-fetch the loaded rows in place so a refresh updates them without
    /// blanking: `force_load` overwrites each slot as the fresh rows land, and a
    /// failed refetch leaves the existing rows untouched (the loader never clears
    /// on error). No-op until a viewport has been set.
    ///
    /// Re-fetches the whole **contiguous loaded block** that contains the
    /// viewport, not just the viewport itself. The master serves rows by absolute
    /// offset; if its order shifted since the last fetch — e.g. a `-last_updated`
    /// order the live source keeps bumping — re-fetching only the viewport leaves
    /// a row that migrated *into* it still sitting at its old slot, i.e. a
    /// duplicate (and another row silently dropped). Overwriting the entire
    /// contiguous block keeps every loaded slot consistent with the master's
    /// current order, so a reorder reshuffles cleanly instead of scrambling.
    ///
    /// `priority` is the caller's, because a forced re-fetch of a cached block
    /// is not one thing: a poll, or the re-drive after a two-pass list page, is
    /// nobody waiting (`Background`); a search, a filter change or a re-order
    /// is a user who typed something and is watching for the result
    /// (`Essential`).
    ///
    /// Every view's viewport is re-fetched, each range once: two views on
    /// the same rows may be scrolled to different places.
    pub(crate) fn refresh_loaded_viewport(&self, priority: vantage_core::Priority) {
        self.refresh_blocks(priority, &mut Vec::new(), false);
    }

    /// [`refresh_loaded_viewport`](Self::refresh_loaded_viewport) after the
    /// source announced a change to one row, which may lie past the blocks
    /// re-read: counted rows are counted again.
    pub(crate) fn refresh_after_change(&self, priority: vantage_core::Priority) {
        self.refresh_blocks(priority, &mut Vec::new(), true);
    }

    /// Re-fetch each view's loaded block not in `requested`, adding the ones
    /// it asks for.
    fn refresh_blocks(
        &self,
        priority: vantage_core::Priority,
        requested: &mut Vec<Range<usize>>,
        changed: bool,
    ) {
        self.refresh_viewports(self.viewports(), priority, requested, changed);
    }

    /// Re-fetch the loaded block around each of `viewports` not in
    /// `requested`, adding the ones it asks for. Views on the same viewport
    /// share its block, so it is worked out once for all of them: thousands
    /// of views following one table cost one block per change, not one each.
    fn refresh_viewports(
        &self,
        viewports: Vec<(ViewId, Range<usize>)>,
        priority: vantage_core::Priority,
        requested: &mut Vec<Range<usize>>,
        changed: bool,
    ) {
        let mut seen = std::collections::HashSet::new();
        for (view, viewport) in viewports {
            if !seen.insert(viewport.clone()) {
                continue;
            }
            let range = self.loaded_block(viewport);
            if requested.contains(&range) {
                continue;
            }
            requested.push(range.clone());
            super::super::loader::enqueue_viewport(
                self,
                ViewportRequest {
                    range,
                    force_load: true,
                    priority,
                    view: Some(view),
                    changed,
                },
            );
        }
    }

    /// The re-pull `view`, attaching to live rows, asks for on its first
    /// viewport: the block around it. A block another attaching view
    /// re-pulled within [`ATTACH_REPULL_WINDOW`] is skipped, so K views
    /// opening together on one block cost one re-pull; a view on another
    /// block still gets its own. Only the attaching view's block: the other
    /// views' blocks are as current as they were, and walking them on every
    /// attach made K views opening together cost K² work.
    pub(crate) fn repull_for_attach(&self, view: ViewId) {
        let viewport = self
            .views
            .lock()
            .unwrap()
            .get(&view)
            .and_then(|hook| hook.viewport.clone());
        let Some(viewport) = viewport else {
            return;
        };
        let mut last = self.last_attach_repull.lock().unwrap();
        let now = std::time::Instant::now();
        // The window runs from the first re-pull in it.
        let (since, mut covered) = match last.take() {
            Some((at, covered)) if now.duration_since(at) < ATTACH_REPULL_WINDOW => (at, covered),
            _ => (now, Vec::new()),
        };
        self.refresh_viewports(
            vec![(view, viewport)],
            vantage_core::Priority::Background,
            &mut covered,
            false,
        );
        *last = Some((since, covered));
    }

    /// The range a refresh re-fetches for `viewport`. Two-pass rows seed
    /// their whole index into the sparse map, so the contiguous-block
    /// expansion would cover EVERYTHING — and a two-pass viewport drives
    /// per-row detail fetches, not a cheap block overwrite. Re-issue exactly
    /// what the consumer last declared visible; the reorder concern doesn't
    /// apply (order lives in the index, rebuilt by `refresh_index`).
    fn loaded_block(&self, viewport: Range<usize>) -> Range<usize> {
        if self.two_pass {
            return viewport;
        }
        let rows = self.rows.read().unwrap();
        let mut start = viewport.start;
        while start > 0 && rows.contains_key(&(start - 1)) {
            start -= 1;
        }
        let mut end = viewport.end;
        while rows.contains_key(&end) {
            end += 1;
        }
        start..end
    }

    /// Each attached view's viewport, for the views that have one.
    pub(crate) fn viewports(&self) -> Vec<(ViewId, Range<usize>)> {
        let views = self.views.lock().unwrap();
        views
            .iter()
            .filter_map(|(id, hook)| hook.viewport.clone().map(|range| (*id, range)))
            .collect()
    }

    /// Whether any attached view has asked for rows yet.
    pub(crate) fn has_viewport(&self) -> bool {
        let views = self.views.lock().unwrap();
        views.values().any(|hook| hook.viewport.is_some())
    }

    /// Remember `range` as the rows `view` last asked to load.
    pub(crate) fn record_viewport(&self, view: ViewId, range: Range<usize>) {
        if let Some(hook) = self.views.lock().unwrap().get_mut(&view) {
            hook.viewport = Some(range);
        }
    }

    /// Remember `range` as the rows `view` asked for through a viewport, its
    /// load now queued.
    pub(crate) fn ask_viewport(&self, view: ViewId, range: Range<usize>) {
        if let Some(hook) = self.views.lock().unwrap().get_mut(&view) {
            hook.viewport = Some(range);
            hook.fetching = true;
            hook.failed = None;
        }
    }

    /// No request of `view` will be served here: the rows re-derive on the
    /// reactor, whose failure the view must not wait out.
    pub(crate) fn stop_fetching(&self, view: ViewId) {
        if let Some(hook) = self.views.lock().unwrap().get_mut(&view) {
            hook.fetching = false;
        }
    }

    /// The window `range`, loaded for `request`, failed. Each view that asked
    /// for rows of it, or still waits for its first answer, keeps `failure`,
    /// unless it has asked for other rows since: their own load is queued.
    /// Returns whether a view now shows the failure, and whether the view
    /// that made `request` was among those whose load it ended.
    ///
    /// Signals the views' stats, not their generation: no row moved, and a
    /// consumer that re-declares its viewport on each generation would ask a
    /// source that refuses for ever. The one exception is the first window
    /// of a changed query, whose failure takes the previous query's rows off
    /// the screen, once.
    pub(crate) fn window_failed(
        &self,
        request: &ViewportRequest,
        range: &Range<usize>,
        failure: &LoadFailure,
    ) -> (bool, bool) {
        let dropped = self.drop_copied(&(0..0));
        if dropped {
            self.settled.store(false, Ordering::SeqCst);
            self.placed.store(false, Ordering::SeqCst);
        }
        let settled = self.settled.load(Ordering::SeqCst);
        let mut marked = Vec::new();
        let mut signals = Vec::new();
        for (id, hook) in self.views.lock().unwrap().iter_mut() {
            let viewport = hook.viewport.clone().unwrap_or_default();
            let own = request.view == Some(*id) && covers(&request.range, &viewport);
            if hook.fetching && !own {
                continue;
            }
            if settled && overlap(&viewport, range).is_empty() {
                continue;
            }
            hook.fetching = false;
            hook.failed = Some(Box::new((range.clone(), failure.clone())));
            marked.push(*id);
            signals.extend(hook.signal.upgrade());
        }
        // First, so a listener the stats wake reads the snapshot without
        // the dropped rows.
        if dropped {
            self.bump_generation();
        }
        for signal in signals {
            signal.bump_stats();
        }
        let ended = request.view.is_some_and(|view| marked.contains(&view));
        let shown = marked
            .into_iter()
            .any(|view| self.failure_for(view).is_some());
        (shown, ended)
    }

    /// The first window of a changed query was answered: drop the rows
    /// copied from the previous query, except those in `loaded`, which the
    /// window replaced. Returns whether the rows were still that copy.
    pub(crate) fn drop_copied(&self, loaded: &Range<usize>) -> bool {
        if !self.copied.swap(false, Ordering::SeqCst) {
            return false;
        }
        {
            let mut rows = self.rows.write().unwrap();
            let stale: Vec<usize> = rows
                .keys()
                .copied()
                .filter(|idx| !loaded.contains(idx))
                .collect();
            for idx in &stale {
                rows.remove(idx);
            }
        }
        self.write_id_to_idx(|ids| ids.retain(|_, idx| loaded.contains(idx)));
        true
    }

    /// Whether the last list pass failed and left `index` without an answer
    /// to the query: no row, or, on a refined view, not every row.
    pub(crate) fn lists_short(&self, index: &QueryIndex) -> bool {
        self.list_failed.load(Ordering::SeqCst)
            && !index.is_complete()
            && (index.is_empty() || self.local_refine())
    }

    /// The list pass failed. A view whose rows it was to list, or which has
    /// no answer without it, keeps `failure`; `asked` is false for a refresh
    /// of rows already listed, whose failure changes nothing on screen.
    ///
    /// Without a listed row, or while a refined view's index is short of its
    /// end, the rows on screen answer no query of the view, so they go.
    /// Otherwise only the views' stats are signalled, as for
    /// [`window_failed`](Self::window_failed).
    pub(crate) fn list_failed(&self, failure: &LoadFailure, asked: bool) {
        let Some(index) = self.index() else {
            return;
        };
        self.list_failed.store(true, Ordering::SeqCst);
        let unanswered = self.lists_short(&index);
        let mut moved = false;
        if unanswered {
            moved = !self.rows.read().unwrap().is_empty();
            self.clear_rows();
            self.unsettle();
        }
        let mut signals = Vec::new();
        for hook in self.views.lock().unwrap().values_mut() {
            let end = hook.viewport.as_ref().map_or(0, |range| range.end);
            if unanswered || (asked && end > index.len()) {
                hook.failed = Some(Box::new((index.len()..usize::MAX, failure.clone())));
                signals.extend(hook.signal.upgrade());
            }
        }
        for signal in signals {
            signal.bump_stats();
        }
        if moved {
            self.bump_generation();
        }
    }

    /// The window `range` loaded: the views whose failed rows it covers are
    /// rid of their failure.
    pub(crate) fn window_loaded(&self, range: &Range<usize>) {
        for hook in self.views.lock().unwrap().values_mut() {
            let viewport = hook.viewport.clone().unwrap_or_default();
            if let Some(missed) = &hook.failed
                && covers(range, &overlap(&viewport, &missed.0))
            {
                hook.failed = None;
            }
        }
    }

    /// Why rows `view` asked for aren't here: their window, or the list pass
    /// up to them, failed and none has loaded them since. A failed refresh of
    /// rows already held is no failure.
    ///
    /// Not while the view's own request is still being served: a list page
    /// fails in a task of its own, and the request that waited for it ends
    /// after. A view that saw the failure then and asked again would have its
    /// new request ended by the old one.
    pub(crate) fn failure_for(&self, view: ViewId) -> Option<LoadFailure> {
        let (viewport, failed, failure) = {
            let views = self.views.lock().unwrap();
            let hook = views.get(&view).filter(|hook| !hook.fetching)?;
            let (failed, failure) = *hook.failed.clone()?;
            (hook.viewport.clone().unwrap_or_default(), failed, failure)
        };
        let index = self.index();
        let listed = index.as_ref().is_some_and(|index| index.is_complete());
        if listed || (index.is_none() && !self.is_chunk_loaded()) {
            return None;
        }
        if !self.settled.load(Ordering::SeqCst) {
            return Some(failure);
        }
        let total = self.total.read().unwrap().unwrap_or(usize::MAX);
        if let Some(index) = index {
            return (viewport.end.min(total) > index.len()).then_some(failure);
        }
        let wanted = overlap(&overlap(&viewport, &failed), &(0..total));
        let held = self.rows.read().unwrap().range(wanted.clone()).count();
        (held < wanted.len()).then_some(failure)
    }

    /// A request of `view` over `range` was served, loaded or failed: the
    /// view's own load of the rows it asked for ends if `range` covers them.
    pub(crate) fn served(&self, view: Option<ViewId>, range: &Range<usize>) {
        let Some(view) = view else {
            return;
        };
        let signal = {
            let mut views = self.views.lock().unwrap();
            let Some(hook) = views.get_mut(&view) else {
                return;
            };
            let covered = hook
                .viewport
                .as_ref()
                .is_some_and(|asked| covers(range, asked));
            if !(hook.fetching && covered) {
                return;
            }
            hook.fetching = false;
            hook.signal.upgrade()
        };
        if let Some(signal) = signal {
            signal.bump_stats();
        }
    }

    /// Whether `view`'s own load of the rows it asked for is queued or
    /// running and a row of them isn't held. On list pages only rows up to
    /// `reachable` count: one past it lists a page, and rows beyond that
    /// page aren't on their way. Windows read the range directly wherever
    /// it starts, up to an exact total: no row past it can come.
    pub(crate) fn fetching_for(&self, view: ViewId, reachable: usize) -> bool {
        let reachable = if self.two_pass {
            reachable
        } else {
            let exact = *self.total_kind.read().unwrap() == TotalKind::Exact;
            self.total
                .read()
                .unwrap()
                .filter(|_| exact)
                .unwrap_or(usize::MAX)
        };
        let asked = self
            .views
            .lock()
            .unwrap()
            .get(&view)
            .filter(|hook| hook.fetching)
            .and_then(|hook| hook.viewport.clone());
        let Some(asked) = asked else {
            return false;
        };
        let asked = asked.start.min(reachable)..asked.end.min(reachable);
        self.rows.read().unwrap().range(asked.clone()).count() < asked.len()
    }

    /// The augment ticket a two-pass request from `view` hydrates under: the
    /// view's own, or the sweep's for a request no view made.
    pub(crate) fn ticket_for(&self, view: Option<ViewId>) -> Option<Arc<AugmentTicket>> {
        let Some(view) = view else {
            return self.sweep_ticket.clone();
        };
        let views = self.views.lock().unwrap();
        match views.get(&view) {
            Some(hook) => hook.ticket.clone(),
            None => self.sweep_ticket.clone(),
        }
    }

    /// Largest cached index, +1 — the natural start for the next
    /// `request_load_more` chunk.
    pub(crate) fn next_load_more_start(&self) -> usize {
        self.rows
            .read()
            .unwrap()
            .keys()
            .next_back()
            .copied()
            .map(|n| n + 1)
            .unwrap_or(0)
    }
}
