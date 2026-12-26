//! Queries: the one pipeline both layers compile to.
//! Candidates → conditions → search → order → offset/limit.

pub mod compare;
mod condition;
mod order;
mod reads;

use ciborium::Value as CborValue;
use vantage_core::Result;
use vantage_types::Record;
use vantage_vista::SortDirection;

use crate::MemoryDB;
use crate::store::Row;
use condition::{all_match, search_matches};

pub use condition::{MemoryCondition, RelatedRead};
pub use order::sort_rows;
pub(crate) use order::sort_rows_as;
pub(crate) use reads::{compares_column, reads_columns};

#[derive(Clone, Default)]
pub struct Query {
    /// AND-ed together.
    pub conditions: Vec<MemoryCondition>,
    pub search: Option<String>,
    /// The cells `search` reads; empty reads every cell.
    pub search_columns: Vec<String>,
    pub order: Vec<(String, SortDirection)>,
    pub offset: usize,
    pub limit: Option<usize>,
}

impl Query {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn filter(mut self, c: MemoryCondition) -> Self {
        self.conditions.push(c);
        self
    }
    pub fn search(mut self, text: impl Into<String>) -> Self {
        self.search = Some(text.into());
        self
    }
    pub fn order_by(mut self, path: impl Into<String>, dir: SortDirection) -> Self {
        self.order.push((path.into(), dir));
        self
    }
    pub fn window(mut self, offset: usize, limit: Option<usize>) -> Self {
        self.offset = offset;
        self.limit = limit;
        self
    }

    /// Resolve every deferred condition; `db` does the reads of a
    /// `DeferredIn`.
    pub async fn resolve(mut self, db: &MemoryDB) -> Result<Self> {
        let mut out = Vec::with_capacity(self.conditions.len());
        for c in self.conditions {
            out.push(c.resolve(db).await?);
        }
        self.conditions = out;
        Ok(self)
    }
}

/// `rows` cut to `q`'s offset and limit.
pub(crate) fn window_rows(mut rows: Vec<(String, Row)>, q: &Query) -> Vec<(String, Row)> {
    let end = q
        .limit
        .map_or(rows.len(), |l| q.offset.saturating_add(l).min(rows.len()));
    let start = q.offset.min(end);
    rows.drain(start..end).collect()
}

/// Whether a row passes every condition and the search.
pub fn matches_all(q: &Query, record: &Record<CborValue>) -> Result<bool> {
    let search = q.search.as_deref();
    Ok(all_match(&q.conditions, record)?
        && search.is_none_or(|text| search_matches(record, text, &q.search_columns)))
}
