//! `query` and `count`: candidate rows come from the hash index when a
//! top-level condition targets an indexed column, else a full scan.

use vantage_core::Result;

use crate::duration::Lengths;
use crate::eval::{Query, sort_rows, window_rows};

use super::{MemoryTable, Row};

impl MemoryTable {
    /// Rows matching `q`, ordered and windowed.
    pub fn query(&self, q: &Query) -> Result<Vec<(String, Row)>> {
        let mut out = self.matching(q, &[])?;
        sort_rows(&mut out, &q.order);
        Ok(window_rows(out, q))
    }

    /// How many rows match `q`'s conditions and search (order and window ignored).
    pub fn count(&self, q: &Query) -> Result<usize> {
        Ok(self.matching(q, &[])?.len())
    }

    /// Rows passing every condition and the search, in insertion order, with
    /// the cells of the duration columns `durations` matched and returned
    /// canonical.
    pub(crate) fn matching(&self, q: &Query, durations: &[String]) -> Result<Vec<(String, Row)>> {
        let lengths = Lengths::new(q, durations);
        let rows = self.rows.read();
        let mut out = Vec::new();
        match rows.indexes.candidates(q, durations) {
            Some(ids) => {
                let mut positions: Vec<usize> = ids
                    .into_iter()
                    .filter_map(|id| rows.map.get_index_of(id))
                    .collect();
                positions.sort_unstable();
                positions.dedup();
                for pos in positions {
                    let (id, row) = rows
                        .map
                        .get_index(pos)
                        .expect("position came from rows.map");
                    if let Some(row) = lengths.matching(row)? {
                        out.push((id.clone(), row));
                    }
                }
            }
            None => {
                for (id, row) in rows.map.iter() {
                    if let Some(row) = lengths.matching(row)? {
                        out.push((id.clone(), row));
                    }
                }
            }
        }
        Ok(out)
    }
}
