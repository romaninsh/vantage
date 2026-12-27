mod totals;
mod vanished;

use std::collections::HashMap;
use std::sync::Arc;

use ciborium::Value as CborValue;
use vantage_types::Record;

use crate::dio::DioEvent;
use crate::lens::ChunkSink;
use crate::scenery::enriched_record::EnrichedRecord;
use crate::scenery::table::state::SharedRows;
use crate::scenery::table::{LoadFailure, ViewportRequest};

use super::guards::{PendingChunk, restore_bound_rows};
use super::telemetry::{tap_cache_write, tap_payload_columns};
use totals::{clamp_to_reachable, settle_total};
use vanished::{drop_unlisted, read_whole_set};

/// Commits the rows a resolved chunk callback buffered, then runs the
/// bookkeeping that depends on the commit having happened — total
/// inference, the "rows nobody can deliver" clamp and the generation bump.
/// `viewport_loop` only calls this once `run_chunk_callback`'s future has
/// resolved on its own — never raced against the viewport channel — so none
/// of it can be cancelled. `request` is the request the chunk was loaded for.
/// Returns whether a failure already ended the load of the view that made
/// it: then that view may have asked again since, and its new load isn't
/// served by this one.
pub(super) async fn finish_chunk_load(
    state: &Arc<SharedRows>,
    request: &ViewportRequest,
    pending: PendingChunk,
) -> bool {
    let PendingChunk {
        dio_inner,
        req,
        effective_range,
        effective_cached,
        first_hole,
        total_before,
        writer,
        mut result,
        t,
        read_at,
        force_load,
        changed,
        priority,
        mark,
        _in_flight,
    } = pending;
    let tap = dio_inner.tap();
    let effective_len = effective_range.len();

    // Commit the page in one write, before anything reads the cache back. A
    // failed commit fails the load: the rows are bound in the visible map but
    // absent from the cache, and the next re-sort would rebuild the map without
    // them — better to report the load failed than to silently lose the page.
    // `flush_counted` also carries the before/after cache row counts the
    // "cache write" debug line reports — free of extra cost when the tap is
    // off, since the sink itself skips the counting in that case.
    let flush_report = if result.is_ok() {
        match writer.flush_counted().await {
            Ok(report) => Some(report),
            Err(e) => {
                result = Err(e);
                None
            }
        }
    } else {
        None
    };

    let cached_after = state.rows.read().unwrap().len();
    match result {
        Ok(()) if !state.is_chunk_loaded() => {
            // The view's query moved off windows while this load ran (to the
            // cache, or to a failure). Its rows reached the cache only, and
            // nothing of the old query's answer settles the view.
            tracing::debug!(
                target: "vantage_diorama::viewport",
                effective = ?effective_range,
                "fire_chunk_load: the view no longer serves windows; rows cached only",
            );
        }
        Ok(()) => {
            sweeten_bound(state, &writer).await;
            tap_cache_write(tap, state, flush_report.as_ref());
            // The window came back — whatever it contained, this view now has
            // an answer rather than a not-yet.
            let first_answer = !state.settled.load(std::sync::atomic::Ordering::SeqCst);
            let copy_gone = state.drop_copied(&effective_range);
            state.window_loaded(&effective_range);
            state.mark_settled("chunk load succeeded");
            state
                .unconfirmed_seed
                .store(false, std::sync::atomic::Ordering::SeqCst);
            let pushed = state.load_push_count();
            let ms = t.elapsed().as_millis() as u64;
            // One line per fetch is for reading a session; the ledger is for
            // counting one. `already_cached` rows are the waste signal — rows
            // paid for that the cache already held.
            #[cfg(feature = "diagnostics")]
            crate::stats::record_fetch(
                dio_inner.master.name(),
                &effective_range,
                pushed,
                effective_cached,
                ms,
            );
            tracing::debug!(
                target: "vantage_diorama::source",
                table = %dio_inner.master.name(),
                range = ?effective_range,
                received = pushed,
                ms,
                "MASTER — fetch returned",
            );
            crate::debug::tapline!(
                tap,
                "dio",
                "fetch #{} got {} rows in {}{}",
                req.unwrap_or_default(),
                pushed,
                crate::debug::dur(ms),
                if ms >= 1_000 { "  ⚠ slow" } else { "" },
            );
            tap_payload_columns(tap, &dio_inner, state, flush_report.as_ref());
            let whole = read_whole_set(state, &effective_range, pushed, force_load);
            let settled =
                settle_total(state, &dio_inner, &effective_range, pushed, total_before).await;
            let mut total_changed = settled.moved;

            // A view serving windows has its order pushed: the window arrived
            // in the view's order, and `write_chunk_row` already placed it.
            if !settled.past_gap {
                total_changed |= clamp_to_reachable(
                    state,
                    &dio_inner,
                    &effective_range,
                    first_hole,
                    effective_cached,
                    pushed,
                );
            }

            // Drain the dirty flag regardless (so it doesn't leak into the next
            // load). Bump when a row changed (a refresh of byte-identical rows
            // leaves the flag clear), when the total moved (so `row_count`
            // consumers — scrollbars, `ListDio` — repaint), or when this load
            // is the view's first answer, or its changed query's: a view that
            // read as loading now reads as loaded, with or without rows, and
            // the previous query's rows are gone. A forced refetch that
            // found the same rows and the same total repaints nothing: a page
            // polling every two seconds would otherwise redraw its grid every
            // two seconds.
            let dirty = state.take_load_dirty();
            if dirty || total_changed || first_answer || copy_gone {
                state.bump_generation();
            }
            // A full first page with no stated total is counted behind the
            // rows; a re-read of counted rows counts them again, unless a
            // count was sent after this read began, or nothing changed (no
            // row it read, not the total, and no change the source announced)
            // and the last count is recent; the reload of rows re-sorted from
            // counted ones isn't a re-read. An uncounted copy's first load
            // read from the top is at least a page (`dispatch`); read further
            // down, it is counted unless it ended the set.
            let full = effective_len > 0 && pushed >= effective_len;
            let full_first_page =
                effective_range.start == 0 && effective_len >= state.first_page.max(1) && full;
            let re_read = state.counter.note_load();
            let fresh_set_far = state.counter.take_fresh_set() && effective_range.start > 0 && full;
            let ever_asked = state.counter.ever_asked();
            if (full_first_page || fresh_set_far) && !ever_asked {
                state.request_count_since(read_at);
            } else if force_load && re_read && ever_asked {
                state.request_recount_since(read_at, changed || dirty || total_changed);
            }
            state.note_state("chunk load");
            tracing::debug!(
                target: "vantage_diorama::viewport",
                effective = ?effective_range,
                effective_len,
                ms = t.elapsed().as_secs_f64() * 1000.0,
                cached_after,
                "fire_chunk_load: OK",
            );
            let _ = dio_inner.event_bus.send(DioEvent::RangeLoaded {
                range: effective_range,
            });
            // The slots past the set's end went with the total; rows the
            // cache still holds outside the set are gone from the master.
            if whole {
                drop_unlisted(state, &dio_inner, &writer, &mark).await;
            }
        }
        Err(e) => {
            // The callback pushed rows and then failed (or the flush itself
            // failed), so those rows are bound in the visible map with nothing
            // behind them in the cache. That is the same inconsistency a
            // cancelled load leaves, so it unwinds the same way: each bound
            // slot goes back to the record it held, and a failed refresh is
            // once again invisible to the grid.
            restore_bound_rows(&writer);
            // Before the bus hears of it, so a listener reads it as failed.
            let failure = LoadFailure::caused(dio_inner.master.name(), &e);
            let (shown, ended) = state.window_failed(request, &effective_range, &failure);
            // A background load gives up on the first transient failure by
            // design and the next refresh tries again, so its failure is
            // not worth an error line; a load someone waited for is, and so
            // is one whose failure a view shows, cut short.
            if priority.is_essential() || shown {
                tracing::error!(
                    target: "vantage_diorama::viewport",
                    effective = ?effective_range,
                    ms = t.elapsed().as_secs_f64() * 1000.0,
                    error = %e,
                    "fire_chunk_load: FAILED",
                );
            } else {
                tracing::debug!(
                    target: "vantage_diorama::viewport",
                    effective = ?effective_range,
                    ms = t.elapsed().as_secs_f64() * 1000.0,
                    error = %e,
                    "fire_chunk_load: background load gave up; the next refresh retries",
                );
            }
            crate::debug::tapline!(
                tap,
                "dio",
                "fetch #{} failed after {} — {}",
                req.unwrap_or_default(),
                crate::debug::dur(t.elapsed().as_millis() as u64),
                e,
            );
            let _ = dio_inner.event_bus.send(DioEvent::LoadFailed {
                range: effective_range,
                error: e.to_string(),
            });
            return ended;
        }
    }
    false
}

/// A window binds the master's plain rows. Once they are committed, a
/// sugared view rebinds each slot this load bound with the sugar's outputs
/// merged in, in one sugar call. A slot rebound while the sugar ran keeps
/// its newer row.
async fn sweeten_bound(state: &SharedRows, writer: &ChunkSink) {
    let Some(sugared) = state.read_cache.clone() else {
        return;
    };
    let bound: HashMap<usize, Arc<EnrichedRecord>> = {
        let rows = state.rows.read().unwrap();
        writer
            .bound_rows()
            .into_iter()
            .filter_map(|(idx, _)| rows.get(&idx).map(|row| (idx, row.clone())))
            .collect()
    };
    if bound.is_empty() {
        return;
    }
    let mut slots: Vec<(usize, String, Arc<EnrichedRecord>, Record<CborValue>)> = state
        .id_to_idx
        .read()
        .unwrap()
        .iter()
        .filter_map(|(id, idx)| {
            let row = bound.get(idx)?;
            Some((*idx, id.clone(), row.clone(), row.record.clone()))
        })
        .collect();
    let mut refs: Vec<(&str, &mut Record<CborValue>)> = slots
        .iter_mut()
        .map(|(_, id, _, record)| (id.as_str(), record))
        .collect();
    sugared.sweeten(&mut refs).await;
    let mut rows = state.rows.write().unwrap();
    for (idx, _, plain, record) in slots {
        if rows.get(&idx).is_some_and(|row| Arc::ptr_eq(row, &plain)) {
            let sweet = EnrichedRecord {
                record,
                ..(*plain).clone()
            };
            rows.insert(idx, Arc::new(sweet));
        }
    }
}
