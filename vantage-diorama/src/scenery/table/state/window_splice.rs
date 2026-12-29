//! Placing a row the source pushed into a view that loads windows, in place
//! of re-reading every loaded window for it.
//!
//! A window view's slots are positions in the source's order. A pushed row
//! takes one of them and moves every row after it down a place. Re-reading
//! the loaded block for each push costs one source query per row and leaves
//! blocks outside the viewport a place off; on a log tail that is a query
//! per line. The windows already hold the rows on both sides of the new one,
//! so its slot is found in memory, by the order the source sorts by.
//!
//! A set held whole moves any changed row by binary search over its dense
//! slots (`splice`); loaded windows leave gaps, so a pushed row is placed by
//! its loaded neighbours here, and only inserted.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering as AtomicOrdering;

use ciborium::Value as CborValue;
use vantage_types::Record;
use vantage_vista::{VistaMetadata, VistaQuery};

use crate::scenery::enriched_record::EnrichedRecord;

use super::super::row_map::RowMap;
use super::SharedRows;

/// Where a pushed row goes among the loaded slots.
#[derive(Debug, PartialEq)]
enum Placement {
    /// The row is loaded already: its slot takes the pushed value.
    Replace(usize),
    /// The rows at `shift_from` and past it move down a place; the new row
    /// takes `at` when the slots around it are loaded, so its place is
    /// known. `shift_from` is `None` when no loaded row sorts after it.
    Insert {
        shift_from: Option<usize>,
        at: Option<usize>,
    },
}

impl SharedRows {
    /// Whether a row the source pushed can be placed into the loaded windows:
    /// single-pass rows served from windows, settled on this query's own
    /// rows, in a declared order. The order is what places the row; without
    /// one the source's order is its own and only a re-read shows it.
    pub(crate) fn splices_into_windows(&self) -> bool {
        !self.two_pass
            && self.query.order.is_some()
            && self.settled.load(AtomicOrdering::SeqCst)
            && !self.copied.load(AtomicOrdering::SeqCst)
            && self.is_chunk_loaded()
    }

    /// Place pushed row `id` among the loaded windows, and count it into the
    /// total. A row the view doesn't admit is ignored. While a window load
    /// is in flight the row is held, and placed by
    /// [`place_held_pushes`](Self::place_held_pushes) once the load lands:
    /// the load's rows are slots as the source had them when it read, which
    /// may or may not include this row.
    ///
    /// Returns `false`, changing nothing, when the row can't be placed: the
    /// view's query or order can't be judged in memory, the slots and ids
    /// disagree, or a loaded row left the view. The caller re-reads instead.
    pub(crate) async fn splice_pushed(&self, id: &str) -> vantage_core::Result<bool> {
        let Some(dio_inner) = self.dio_weak.upgrade() else {
            return Ok(true);
        };
        let query = dio_inner.comparable(&self.view_query());
        if !query.is_locally_evaluable() {
            return Ok(false);
        }
        let Some(admitted) = self.read_admitted(&dio_inner, &query, id).await? else {
            return Ok(true);
        };
        // An insert announced without its row leaves the cache without it:
        // only a re-read can tell where it goes.
        if admitted.is_none() && self.reader(&dio_inner).get_value(id).await?.is_none() {
            return Ok(false);
        }
        let total = *self.total.read().unwrap();
        let kept_until = self.kept_until();
        let placement = {
            // Held across the write, so no load is claimed between the check
            // and the shift.
            let in_flight = self.load_in_flight.lock().unwrap();
            if in_flight.is_some() {
                self.held_pushes.lock().unwrap().push(id.to_string());
                return Ok(true);
            }
            let mut rows = self.rows.write().unwrap();
            let mut id_to_idx = self.id_to_idx.write().unwrap();
            let Some(row) = admitted else {
                // Not this view's row. One it holds that left the view
                // takes a re-read, which closes the gap it leaves.
                return Ok(!id_to_idx.contains_key(id));
            };
            let Some(placement) = place(
                &rows,
                &id_to_idx,
                &query,
                &dio_inner.metadata,
                id,
                &row.record,
                total,
            ) else {
                return Ok(false);
            };
            apply(&mut rows, &mut id_to_idx, id, Arc::new(row), &placement);
            if let Some(end) = kept_until.filter(|_| matches!(placement, Placement::Insert { .. }))
            {
                drop_from(&mut rows, &mut id_to_idx, end);
            }
            self.forget_idx_to_id();
            placement
        };
        if matches!(placement, Placement::Insert { .. })
            && let Some(total) = total
        {
            let kind = *self.total_kind.read().unwrap();
            self.set_total_as(Some(total + 1), kind);
        }
        self.bump_generation();
        Ok(true)
    }

    /// The first slot past every open view's viewport by a page: a pushed row
    /// moves the loaded ones down, and on a tail read at the top they would
    /// pile up past the screen one line at a time. Rows from here on leave
    /// memory and are read again if a view scrolls to them. `None` while no
    /// view has asked for rows.
    fn kept_until(&self) -> Option<usize> {
        let views = self.views.lock().unwrap();
        let end = views
            .values()
            .filter_map(|hook| Some(hook.viewport.as_ref()?.end))
            .max();
        Some(end? + self.first_page)
    }

    /// Place the rows held while a window load was in flight. Pinged by
    /// [`InFlightMarker`](super::InFlightMarker) when the load ends.
    pub(crate) async fn place_held_pushes(&self) -> vantage_core::Result<bool> {
        let held = std::mem::take(&mut *self.held_pushes.lock().unwrap());
        for id in held {
            if !self.splices_into_windows() || !self.splice_pushed(&id).await? {
                // Whatever is still held is read along with the rest.
                self.held_pushes.lock().unwrap().clear();
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// Where row `id`, holding `rec`, goes among the loaded rows; `None` when
/// the loaded slots and `id_to_idx` disagree, or the place can't be told in
/// memory, so the caller reads again. `total` is the size of the
/// whole set before this row, when known: past the last loaded row, the new
/// row is only known to come next when that row is the set's last.
fn place(
    rows: &RowMap,
    id_to_idx: &HashMap<String, usize>,
    query: &VistaQuery,
    metadata: &VistaMetadata,
    id: &str,
    rec: &Record<CborValue>,
    total: Option<usize>,
) -> Option<Placement> {
    if let Some(&at) = id_to_idx.get(id) {
        return rows.contains_key(&at).then_some(Placement::Replace(at));
    }
    if id_to_idx.len() != rows.len() {
        return None;
    }
    let mut slots: Vec<(usize, &str)> = id_to_idx
        .iter()
        .map(|(other, &at)| (at, other.as_str()))
        .collect();
    slots.sort_unstable();
    let mut sorted_after = Vec::with_capacity(slots.len());
    for &(at, other) in &slots {
        let loaded = &rows.get(&at)?.record;
        sorted_after
            .push(query.cmp_rows((other, loaded), (id, rec), metadata) == Ordering::Greater);
    }
    let first_after = sorted_after.partition_point(|after| !after);
    let Some(&(next, _)) = slots.get(first_after) else {
        let end = slots.last().map_or(0, |(at, _)| at + 1);
        return Some(Placement::Insert {
            shift_from: None,
            at: (total == Some(end)).then_some(end),
        });
    };
    let known = match first_after.checked_sub(1) {
        Some(before) => slots[before].0 + 1 == next,
        None => next == 0,
    };
    // The rows after the new one move down a place, which is right only for
    // rows read before the source had it. A window read since already holds
    // its rows where they now are, and past a gap there's no telling which
    // kind a window is: a log line is read at once but pushed seconds later.
    // So only one unbroken run from the row's own slot moves here.
    let unbroken = slots[first_after..]
        .iter()
        .enumerate()
        .all(|(i, (at, _))| *at == next + i);
    (known && unbroken).then_some(Placement::Insert {
        shift_from: Some(next),
        at: Some(next),
    })
}

/// Forget the loaded rows at slot `end` and past it.
fn drop_from(rows: &mut RowMap, id_to_idx: &mut HashMap<String, usize>, end: usize) {
    let past: Vec<usize> = rows.keys().copied().filter(|idx| *idx >= end).collect();
    for idx in &past {
        rows.remove(idx);
    }
    id_to_idx.retain(|_, idx| *idx < end);
}

/// Write `placement` of row `id` into the rows and their ids.
fn apply(
    rows: &mut RowMap,
    id_to_idx: &mut HashMap<String, usize>,
    id: &str,
    row: Arc<EnrichedRecord>,
    placement: &Placement,
) {
    match *placement {
        Placement::Replace(at) => {
            rows.insert(at, row);
        }
        Placement::Insert { shift_from, at } => {
            if let Some(from) = shift_from {
                rows.shift_up(from);
                for idx in id_to_idx.values_mut().filter(|idx| **idx >= from) {
                    *idx += 1;
                }
            }
            if let Some(at) = at {
                rows.insert(at, row);
                id_to_idx.insert(id.to_string(), at);
            }
        }
    }
}
