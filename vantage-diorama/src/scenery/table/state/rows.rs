//! Reading and refreshing individual rows and the loaded window.

use std::ops::Range;
use std::sync::Arc;

use crate::dio::DioInner;
use crate::dio::augment_scheduler::AugmentTicket;
use crate::scenery::enriched_record::{EnrichedRecord, RowStatus};

use super::super::ViewportRequest;
use super::super::view::ViewId;
use super::super::view_stats::TotalKind;
use super::SharedRows;

const ATTACH_REPULL_WINDOW: std::time::Duration = std::time::Duration::from_secs(2);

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
        }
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
                .is_some_and(|asked| range.start <= asked.start && asked.end <= range.end);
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
