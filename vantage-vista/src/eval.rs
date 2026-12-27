//! Evaluating a [`VistaQuery`] over rows held in memory.
//!
//! Every caller that applies clauses to rows itself (a shell over a store it
//! holds, a cache answering what its master refused, a client-side refine)
//! uses this one evaluator, so a clause means the same thing wherever it is
//! evaluated:
//!
//! - a cell is read by [`cell_get`], for conditions and order alike: a flat
//!   key, or a dotted path into nested maps;
//! - values compare by [`cbor_cmp`]: integers and floats numerically, two
//!   datetimes (`Tag(0, Text)`, `Tag(12)`, or a `Tag(1004 | 100, Text)` date
//!   as midnight UTC) by instant, a datetime against text as its text, two
//!   durations (`Tag(1002)`) by length, and `3 == 3.0`; equality and set
//!   membership follow the same rules;
//! - a sort goes by the order column, then each tie-breaker column, puts
//!   absent and null cells last in either direction, and breaks remaining
//!   ties on id. In a column mixing kinds each kind sorts apart, so dates and
//!   instants, by moment, come before all text;
//! - search is a case-insensitive substring of the text of a column
//!   [`VistaMetadata::search_columns`] names (every cell when the metadata
//!   declares no columns): text, numbers, bools, durations as `2h45m`, tagged
//!   values such as record ids, and the values nested in arrays and maps. An empty needle
//!   matches every row.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::sync::{LazyLock, Mutex, PoisonError};

use ciborium::Value as CborValue;
use vantage_core::{Result, error};
use vantage_types::Record;

use crate::{
    filter::{FilterOp, operand_text},
    metadata::VistaMetadata,
    query::{Condition, VistaQuery},
    sort::SortDirection,
};

mod compare;
mod path;
mod search;

use compare::{datetime_as_text, duration_cmp, instant_cmp, sort_cmp, unreadable_duration};
use path::blocked_at;
use search::{duration_contains, matches_search};

pub use compare::cbor_cmp;
pub use path::cell_get;
pub(crate) use path::path_get;

type Rec = Record<CborValue>;

impl Condition {
    /// Whether `row` satisfies this condition, its cell read by
    /// [`cell_get`]. Equality and set membership take an integer and a float
    /// of the same number as equal (`3 == 3.0`); the ordered operators
    /// compare by [`cbor_cmp`], and a duration that can't be read satisfies
    /// none of them. An absent cell reads as NULL. As in SQL, a
    /// NULL cell matches no `Eq`, `Ne` or ordering against a value, and no
    /// cell matches an ordering against NULL; `Is` and `IsNot` are the
    /// NULL-safe equality and its negation.
    pub fn matches(&self, row: &Rec, metadata: &VistaMetadata) -> bool {
        let cell = cell_get(row, &self.column, metadata);
        if cell.is_none()
            && let Some(at) = blocked_at(row, &self.column, metadata)
        {
            self.warn_unreadable(at, metadata);
        }
        let operand = &self.value;
        match self.op {
            FilterOp::Eq => cell.is_some_and(|c| same(c, operand)),
            FilterOp::Ne => {
                cell.is_some_and(|c| !c.is_null() && !operand.is_null() && !same(c, operand))
            }
            FilterOp::Is => is(cell, operand),
            FilterOp::IsNot => !is(cell, operand),
            FilterOp::InSet => in_set(cell, operand),
            FilterOp::NotInSet => !in_set(cell, operand),
            FilterOp::Like => cell.is_some_and(|c| {
                let needle = operand_text(operand).to_lowercase();
                duration_contains(c, &needle)
                    .unwrap_or_else(|| operand_text(c).to_lowercase().contains(&needle))
            }),
            op => cell.is_some_and(|c| {
                !c.is_null()
                    && !operand.is_null()
                    && op.matches_ordering(cbor_cmp(c, operand))
                    && !unreadable_duration(c)
                    && !unreadable_duration(operand)
            }),
        }
    }

    /// A rows-held-in-memory evaluation reads nothing through a cell that
    /// isn't a map (a Mongo embedded document declared as a `string`
    /// column), so the condition silently matches no rows where the backend
    /// would match some. Warned once per table and column per process; the
    /// metadata names no table, so its declared columns stand for it.
    fn warn_unreadable(&self, column: &str, metadata: &VistaMetadata) {
        static WARNED: LazyLock<Mutex<HashSet<(String, String)>>> = LazyLock::new(Default::default);
        let table = metadata
            .columns
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(",");
        let first = WARNED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert((table, self.column.clone()));
        if first {
            tracing::warn!(
                condition = format!("{} {:?} {:?}", self.column, self.op, self.value),
                column,
                "condition can't be evaluated over rows held in memory: the cell it reads \
                 through isn't a map, so no row matches"
            );
        }
    }
}

impl VistaQuery {
    /// Whether `row` satisfies every condition and the search. The order
    /// doesn't narrow, so it is ignored.
    ///
    /// A native condition is opaque and can't be evaluated in memory: a
    /// query holding any is an `IncorrectUsage` error. Check
    /// [`is_locally_evaluable`](Self::is_locally_evaluable) first.
    pub fn matches(&self, row: &Rec, metadata: &VistaMetadata) -> Result<bool> {
        if !self.is_locally_evaluable() {
            return Err(error!(
                "native conditions can't be evaluated in memory",
                native = self.native.join(", ")
            )
            .mark_incorrect_usage());
        }
        Ok(self.conditions.iter().all(|c| c.matches(row, metadata))
            && self
                .search
                .as_deref()
                .is_none_or(|needle| matches_search(needle, row, metadata)))
    }

    /// Sort `rows` by this query's order; without one, `rows` keep theirs.
    /// A cell is read by [`cell_get`], as [`matches`](Self::matches) reads
    /// it. An absent or null cell sorts last in both directions, and ties
    /// break on id, so the same rows always come back in the same order.
    pub fn sort_rows(&self, rows: &mut [(String, Rec)], metadata: &VistaMetadata) {
        if self.order.is_some() {
            rows.sort_by(|(a_id, a), (b_id, b)| self.cmp_rows((a_id, a), (b_id, b), metadata));
        }
    }

    /// The order [`sort_rows`](Self::sort_rows) sorts by: the order column,
    /// then each `then_by` column, absent and null cells last in either
    /// direction, then ascending id.
    /// Without an order only the id decides, so `Equal` means the same id.
    /// Placing one row by a binary search over rows `sort_rows` sorted puts
    /// it where a fresh sort would.
    pub fn cmp_rows(
        &self,
        (a_id, a): (&str, &Rec),
        (b_id, b): (&str, &Rec),
        metadata: &VistaMetadata,
    ) -> Ordering {
        fn cell<'a>(row: &'a Rec, column: &str, metadata: &VistaMetadata) -> Option<&'a CborValue> {
            cell_get(row, column, metadata).filter(|v| !v.is_null())
        }
        let by = |column: &str, dir: SortDirection| match (
            cell(a, column, metadata),
            cell(b, column, metadata),
        ) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(l), Some(r)) => match dir {
                SortDirection::Ascending => sort_cmp(l, r),
                SortDirection::Descending => sort_cmp(r, l),
            },
        };
        self.orders()
            .map(|(column, dir)| by(column, dir))
            .find(|o| o.is_ne())
            .unwrap_or(Ordering::Equal)
            .then_with(|| a_id.cmp(b_id))
    }

    /// Whether [`matches`](Self::matches) can evaluate this query: it holds
    /// no native conditions.
    pub fn is_locally_evaluable(&self) -> bool {
        self.native.is_empty()
    }
}

/// Equal values, an integer and a float of the same number, two datetimes
/// at the same instant (a date being midnight UTC, as [`cbor_cmp`] orders
/// it), a datetime and the same text, or two durations of the same length.
fn same(a: &CborValue, b: &CborValue) -> bool {
    if let Some(order) = instant_cmp(a, b).or_else(|| duration_cmp(a, b)) {
        return order == Ordering::Equal;
    }
    let (a, b) = (datetime_as_text(a), datetime_as_text(b));
    let int_and_float = matches!(
        (a, b),
        (CborValue::Integer(_), CborValue::Float(_)) | (CborValue::Float(_), CborValue::Integer(_))
    );
    a == b || (int_and_float && cbor_cmp(a, b) == Ordering::Equal)
}

/// NULL-safe equality: an absent or NULL cell is NULL, NULL is NULL, and
/// NULL equals no value.
fn is(cell: Option<&CborValue>, operand: &CborValue) -> bool {
    match cell.filter(|c| !c.is_null()) {
        None => operand.is_null(),
        Some(c) => !operand.is_null() && same(c, operand),
    }
}

fn in_set(cell: Option<&CborValue>, operand: &CborValue) -> bool {
    match (cell, operand) {
        (Some(cell), CborValue::Array(items)) => items.iter().any(|item| same(cell, item)),
        _ => false,
    }
}
