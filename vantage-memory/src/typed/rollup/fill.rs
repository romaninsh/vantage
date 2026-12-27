//! Reads with roll-ups filled: whole queries, counts and single rows.

use std::collections::HashMap;
use std::sync::Arc;

use ciborium::Value as CborValue;
use vantage_core::Result;
use vantage_table::table::Table;
use vantage_types::Entity;
use vantage_vista::FilterOp;

use super::{Fill, MemoryRollup, RollupColumn};
use crate::duration::Lengths;
use crate::eval::{MemoryCondition, Query, reads_columns, sort_rows, sort_rows_as, window_rows};
use crate::moment::Moments;
use crate::store::Row;
use crate::store::ids::{id_forms, key_form, supplied_id};
use crate::typed::MemoryDB;
use crate::typed::aggregate::{is_duration, rollup_value};
use crate::typed::convert::{duration_columns, resolved};
use crate::types::AnyMemoryType;

impl MemoryDB {
    /// Rows matching `q`, with the roll-ups `q` reads and those `fill` asks
    /// for filled, and no other: a roll-up left out builds no table and
    /// reads no child row. When `q` reads a roll-up column, every row gets
    /// it first and `q` runs over them.
    pub(crate) async fn query_rows<E: Entity<AnyMemoryType>>(
        &self,
        table: &Table<Self, E>,
        q: &Query,
        fill: Fill<'_>,
    ) -> Result<Vec<(String, Row)>> {
        let store = self.store_table(table).await?;
        let (read, asked) = self.wanted_rollups(table, q, fill);
        let durations = duration_columns(table);
        if read.is_empty() {
            let mut rows = page(table, q, store.matching(q, &durations)?);
            self.fill(table, &asked, &mut rows).await?;
            self.drop_unfilled(table, &asked, &mut rows);
            return Ok(rows);
        }
        let mut rows = store.query(&Query::new())?;
        self.fill(table, &read, &mut rows).await?;
        let lengths = Lengths::new(q, &durations);
        let mut matched = Vec::new();
        for (id, row) in rows {
            if let Some(row) = lengths.matching(&row)? {
                matched.push((id, row));
            }
        }
        let mut rows = page(table, q, matched);
        self.fill(table, &asked, &mut rows).await?;
        let filled: Vec<&RollupColumn> = read.into_iter().chain(asked).collect();
        self.drop_unfilled(table, &filled, &mut rows);
        Ok(rows)
    }

    /// How many rows match `q`'s conditions and search.
    pub(crate) async fn count_rows<E: Entity<AnyMemoryType>>(
        &self,
        table: &Table<Self, E>,
        q: &Query,
    ) -> Result<usize> {
        if !self.reads_rollups(table.table_name(), q) {
            let store = self.store_table(table).await?;
            return Ok(store.matching(q, &duration_columns(table))?.len());
        }
        let all = q.clone().window(0, None);
        Ok(self.query_rows(table, &all, Fill::Nothing).await?.len())
    }

    /// Row `id` of `table` with its active roll-ups filled, and those `q`
    /// reads, so `q` can be matched against it.
    pub(crate) async fn filled_row<E: Entity<AnyMemoryType>>(
        &self,
        table: &Table<Self, E>,
        q: &Query,
        id: &str,
        row: Row,
    ) -> Result<Row> {
        let (read, asked) = self.wanted_rollups(table, q, Fill::Active);
        let rollups: Vec<&RollupColumn> = read.into_iter().chain(asked).collect();
        let mut rows = vec![(id.to_string(), row)];
        self.fill(table, &rollups, &mut rows).await?;
        self.drop_unfilled(table, &rollups, &mut rows);
        Ok(rows.pop().map(|(_, row)| row).unwrap_or_default())
    }

    /// Whether `q` reads one of `table`'s roll-up columns.
    fn reads_rollups(&self, table: &str, q: &Query) -> bool {
        let columns: Vec<&str> = self.rollups_of(table).map(|r| r.column.as_str()).collect();
        reads_columns(q, &columns)
    }

    /// A roll-up column that wasn't filled leaves the rows: a cell stored
    /// under its name is not its value.
    fn drop_unfilled<E: Entity<AnyMemoryType>>(
        &self,
        table: &Table<Self, E>,
        filled: &[&RollupColumn],
        rows: &mut [(String, Row)],
    ) {
        for rollup in self.rollups_of(table.table_name()) {
            if filled.iter().any(|f| f.column == rollup.column) {
                continue;
            }
            for (_, row) in rows.iter_mut() {
                if row.contains_key(&rollup.column) {
                    Arc::make_mut(row).shift_remove(&rollup.column);
                }
            }
        }
    }

    /// Resolves each of `rollups` against this `MemoryDB` and sets its value
    /// on every row.
    async fn fill<E: Entity<AnyMemoryType>>(
        &self,
        table: &Table<Self, E>,
        rollups: &[&RollupColumn],
        rows: &mut [(String, Row)],
    ) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        // One parent reads only its own children, through an index if any.
        let parent = match rows {
            [(id, _)] => Some(id.clone()),
            _ => None,
        };
        for rollup in rollups {
            let rollup = rollup.resolve(self)?;
            let children = self.children(&rollup, parent.as_deref()).await?;
            let source = rollup.source.as_deref().unwrap_or(&rollup.column);
            let declared = table.columns().get(&rollup.column).is_some_and(is_duration)
                || rollup.durations.iter().any(|d| d == source);
            for (id, row) in rows.iter_mut() {
                let cells = parent_key(&rollup, id, row)
                    .and_then(|key| children.get(&key))
                    .map_or(&[][..], Vec::as_slice);
                let value = rollup_value(rollup.op, source, declared, cells)?;
                Arc::make_mut(row).insert(rollup.column.clone(), value);
            }
        }
        Ok(())
    }

    /// The aggregated cells of `rollup`'s child rows, by the key their join
    /// columns hold (see [`child_key`]); only `parent`'s when given and the
    /// join uses the id. Deferred conditions (a target's traversal or policy
    /// subqueries) resolve here, per read.
    async fn children(
        &self,
        rollup: &MemoryRollup,
        parent: Option<&str>,
    ) -> Result<HashMap<Vec<String>, Vec<CborValue>>> {
        let Some(live) = self.store.existing_table(&rollup.target) else {
            return Ok(HashMap::new());
        };
        let target = match &self.tx {
            Some(tx) => tx.work_copy(&live).await?,
            None => live,
        };
        let mut q = Query::new();
        for c in &rollup.conditions {
            q = q.filter(c.clone());
        }
        if let Some(id) = parent.filter(|_| !rollup.foreign_key.is_empty()) {
            let forms = CborValue::Array(id_forms(id));
            q = q.filter(MemoryCondition::cmp(
                &rollup.foreign_key,
                FilterOp::InSet,
                forms,
            ));
        }
        let mut out: HashMap<Vec<String>, Vec<CborValue>> = HashMap::new();
        let q = resolved(self, q, &rollup.durations).await?;
        for (_, row) in target.matching(&q, &rollup.durations)? {
            let Some(key) = child_key(rollup, &row) else {
                continue;
            };
            let cell = rollup.source.as_ref().and_then(|c| row.get(c)).cloned();
            out.entry(key)
                .or_default()
                .push(cell.unwrap_or(CborValue::Null));
        }
        Ok(out)
    }
}

/// `rows` in `q`'s order, dates and times by what they stand for, and cut to
/// its window.
fn page<E: Entity<AnyMemoryType>>(
    table: &Table<MemoryDB, E>,
    q: &Query,
    mut rows: Vec<(String, Row)>,
) -> Vec<(String, Row)> {
    let moments = Moments::ordered_by(table, q);
    match moments.is_empty() {
        true => sort_rows(&mut rows, &q.order),
        false => sort_rows_as(&mut rows, &q.order, |row| moments.sort_cells(row)),
    }
    window_rows(rows, q)
}

/// The values a child row joins by: the parent id its foreign key holds,
/// when the join uses the id, then each [`MemoryRollup::with_key`] column's
/// [`key_form`]. `None` when one is missing or NULL, or there is no key: the
/// row matches no parent.
fn child_key(rollup: &MemoryRollup, row: &Row) -> Option<Vec<String>> {
    let id = match rollup.foreign_key.as_str() {
        "" => None,
        column => Some(supplied_id(row.get(column))?),
    };
    let extra = rollup.keys().map(|(child, _)| key_form(row.get(child)));
    join_key(id, extra)
}

/// [`child_key`]'s counterpart on parent row `id`.
fn parent_key(rollup: &MemoryRollup, id: &str, row: &Row) -> Option<Vec<String>> {
    let id = (!rollup.foreign_key.is_empty()).then(|| id.to_string());
    let extra = rollup.keys().map(|(_, parent)| key_form(row.get(parent)));
    join_key(id, extra)
}

/// `id` (when the join uses it) and the `extra` key values, or `None` when
/// one of them is missing or there are none.
fn join_key(
    id: Option<String>,
    extra: impl Iterator<Item = Option<String>>,
) -> Option<Vec<String>> {
    let key: Vec<String> = id
        .into_iter()
        .map(Some)
        .chain(extra)
        .collect::<Option<_>>()?;
    (!key.is_empty()).then_some(key)
}
