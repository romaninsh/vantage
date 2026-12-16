//! Settling the grand total from a page that just landed.

use std::ops::Range;
use std::time::Duration;

use tokio::time::timeout;

use crate::dio::DioInner;
use crate::scenery::table::count::count_view_at_master;
use crate::scenery::table::state::SharedRows;

/// The longest an empty page after a gap waits for its count.
const COUNT_PAST_GAP_WAIT: Duration = Duration::from_secs(2);

/// What [`settle_total`] did with the page.
pub(super) struct Settled {
    /// Whether the total moved.
    pub(super) moved: bool,
    /// An empty page after a gap: the total was counted or left as it was,
    /// and the holes this load left say nothing about the set's end either.
    pub(super) past_gap: bool,
}

impl Settled {
    fn moved(moved: bool) -> Self {
        Self {
            moved,
            past_gap: false,
        }
    }
}

/// Where the grand total came from, given a page that just landed.
///
/// A total the source stated in the same response as the rows
/// (`ChunkSink::set_total`) outranks anything inferred here: a short page can
/// equally mean "the source capped the window", and reading that as the end of
/// the set would cut the grid off at its first screen. With nothing stated, a
/// short page IS the end of the set, which keeps `total` self-correcting from a
/// fetch already made — including for a list opened before its rows existed,
/// counted once at 0. The exception is an empty page after a gap, which is
/// counted ([`count_past_gap`]).
pub(super) async fn settle_total(
    state: &SharedRows,
    dio_inner: &DioInner,
    range: &Range<usize>,
    pushed: usize,
    total_before: Option<usize>,
) -> Settled {
    let tap = dio_inner.tap();
    let effective_len = range.len();
    if state.take_load_total_reported() {
        let stated = *state.total.read().unwrap();
        tracing::debug!(
            target: "vantage_diorama::source",
            table = %dio_inner.master.name(),
            total = ?stated,
            "total stated by the fetch itself — no count request needed",
        );
        let changed = stated != total_before;
        // Only when it MOVES. A source that restates the same total on
        // every window would otherwise repeat this line per fetch,
        // burying the times it actually changed.
        if changed {
            crate::debug::tapline!(
                tap,
                "total",
                "{} rows — stated by the source in the same response",
                crate::debug::num(stated.unwrap_or_default()),
            );
        }
        // Remember a stated, un-narrowed total in the cache meta, so
        // the NEXT open of this view can size its geometry before any
        // fetch — the difference between a warm reopen appearing
        // whole and its row count visibly jumping when the first
        // counted response lands. A total under an active search or
        // filter describes the narrowed set and must not be
        // remembered — the next open would restore it as the whole.
        if changed
            && !state.view_narrows()
            && let Some(total) = stated
            && let Err(e) = dio_inner.cache.set_meta_total(total as u64).await
        {
            tracing::debug!(
                target: "vantage_diorama::cache",
                error = %e,
                "persisting the stated total failed — the next open loses its head start",
            );
        }
        return Settled::moved(changed);
    }

    if pushed == 0
        && range.start > 0
        && !state.rows.read().unwrap().contains_key(&(range.start - 1))
    {
        if let Some(moved) = count_past_gap(state, dio_inner, range).await {
            return Settled {
                moved,
                past_gap: true,
            };
        }
        // Uncounted, a window past the known end keeps the total. One inside
        // it ends the set as any short page does: left standing, its empty
        // slots would be fetched and counted again on every request.
        if total_before.is_none_or(|t| range.start >= t) {
            return Settled {
                moved: false,
                past_gap: true,
            };
        }
    }

    if pushed < effective_len {
        let total = range.start + pushed;
        // Same rule as the stated branch above: only when it MOVES. A
        // reload that keeps landing on the same short page would
        // otherwise repeat this line for a total that never changed.
        let changed = state.set_total(Some(total));
        if changed {
            crate::debug::tapline!(
                tap,
                "total",
                "{} rows — inferred: the page came back short",
                crate::debug::num(total),
            );
        }
        return Settled::moved(changed);
    }

    // A FULL page from a source that has never stated a total. If it reached
    // the advertised end, that end was only ever our own inference — a
    // horizon, not a wall. Extend it by one page so the view can keep
    // scrolling and asking (the grows-as-you-scroll mode); the set's real end
    // arrives as a short page (exact) or an empty fetch (the hole clamp in
    // `clamp_to_reachable`). Without this, a total-less windowed source pinned
    // its row count at the first page and no scroll could ever request more.
    let horizon_reached = total_before.is_none_or(|t| range.end >= t);
    // Single-pass paged mode only: a two-pass view's list pass enumerated the
    // whole set — its size is knowledge, not an inference to extend. A
    // counted total is knowledge too: a full page ending on it is the end.
    if state.two_pass
        || effective_len == 0
        || !horizon_reached
        || state.total_ever_stated()
        || state.counter.counted()
    {
        return Settled::moved(false);
    }
    let extended = range.end + effective_len;
    tracing::debug!(
        target: "vantage_diorama::source",
        table = %dio_inner.master.name(),
        extended,
        "full page reached the inferred horizon — extending it",
    );
    crate::debug::tapline!(
        tap,
        "total",
        "{} rows — a full page reached the end we assumed; extending it",
        crate::debug::num(extended),
    );
    Settled::moved(state.set_total_as(
        Some(extended),
        crate::scenery::table::view_stats::TotalKind::Horizon,
    ))
}

/// An empty page proves the end of the set only when the row before it is
/// loaded, or it starts at 0. After a gap it may as well be a jump past the
/// end: reading it as one would report the position asked for as the total.
/// Count at the master instead, once, and take that as exact, capped at the
/// position asked for. Returns whether the total moved, or `None` without a
/// count.
async fn count_past_gap(
    state: &SharedRows,
    dio_inner: &DioInner,
    range: &Range<usize>,
) -> Option<bool> {
    let asked = state.counter.begin_count();
    // This runs in the loader's uncancellable half: a stalled count would
    // hold every later viewport load, so it gets the same answer as none.
    let Ok(counted) = timeout(COUNT_PAST_GAP_WAIT, count_view_at_master(state, dio_inner)).await
    else {
        tracing::debug!(
            target: "vantage_diorama::source",
            table = %dio_inner.master.name(),
            range = ?range,
            "empty page after a gap, and the count took longer than {COUNT_PAST_GAP_WAIT:?}",
        );
        return None;
    };
    let total = match counted {
        Ok(Some(n)) => n.min(range.start),
        Ok(None) => {
            tracing::debug!(
                target: "vantage_diorama::source",
                table = %dio_inner.master.name(),
                range = ?range,
                "empty page after a gap, and the master can't count the view",
            );
            return None;
        }
        Err(e) => {
            tracing::debug!(
                target: "vantage_diorama::source",
                table = %dio_inner.master.name(),
                range = ?range,
                error = %e,
                "empty page after a gap, and counting failed",
            );
            return None;
        }
    };
    // Not written when an exact total came in meanwhile, or a window served
    // rows past it: those stand.
    let changed = state.set_counted_total(total, asked).unwrap_or_default();
    if changed {
        crate::debug::tapline!(
            dio_inner.tap(),
            "total",
            "{} rows — counted: an empty page past rows never loaded",
            crate::debug::num(total),
        );
    }
    Some(changed)
}

/// Rows nobody can deliver. Returns whether the total moved.
///
/// A source may claim more rows than it will actually serve — a stated total
/// counting records its own paging never returns, or an offset it quietly
/// ignores so every page past a point repeats ids already held. The grid then
/// advertises slots that no fetch can fill, and since a hole is exactly what
/// triggers a fetch, it asks again, and again, for as long as the page is
/// open: one request per few seconds, forever, against the slowest thing in
/// reach.
///
/// The proof is right here and needs no cooperation from the source: this load
/// was asked for a range with holes in it and filled NONE of them. Whatever the
/// total claims, the addressable set ends at the first of those holes — so say
/// so, and the range stops being requested.
pub(super) fn clamp_to_reachable(
    state: &SharedRows,
    dio_inner: &DioInner,
    range: &Range<usize>,
    first_hole: Option<usize>,
    effective_cached: usize,
    pushed: usize,
) -> bool {
    let Some(hole) = first_hole else {
        return false;
    };
    let tap = dio_inner.tap();
    let present_after = {
        let rows = state.rows.read().unwrap();
        range.clone().filter(|i| rows.contains_key(i)).count()
    };
    if present_after != effective_cached {
        return false;
    }
    let stated = *state.total.read().unwrap();
    if stated.is_some_and(|t| t <= hole) {
        return false;
    }
    tracing::warn!(
        target: "vantage_diorama::source",
        table = %dio_inner.master.name(),
        range = ?range,
        received = pushed,
        stated_total = ?stated,
        reachable = hole,
        "source served none of the requested rows — its total \
         promises more than it delivers; capping the set at what \
         is reachable so the fetch is not repeated forever",
    );
    crate::debug::tapline!(
        tap,
        "total",
        "{} rows — capped: the source promises more than it serves",
        crate::debug::num(hole),
    );
    state.set_total(Some(hole))
}
