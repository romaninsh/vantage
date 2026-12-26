//! Grouping, with the per-group reduction supplied by the caller.

use ciborium::Value as CborValue;
use vantage_types::Record;
use vantage_vista::{Column, ColumnFlag, SortDirection, VistaMetadata, VistaQuery};

use crate::aggregate::aggregation::{Aggregation, DerivedRows, Reads, Rows};
use crate::aggregate::cmp;

/// Reduces one group's rows to one derived row.
///
/// Implement this for anything beyond a one-liner; for the common case reach
/// for [`Reduce`], which wraps a closure.
pub trait GroupReducer: Send + Sync + 'static {
    /// Columns this reducer emits, *excluding* the group key — [`GroupBy`]
    /// prepends that. These become real columns on the derived table.
    fn columns(&self) -> Vec<Column>;

    /// [`columns`](Self::columns) over source rows that `schema` describes,
    /// for a reducer whose column types follow the source's.
    fn columns_in(&self, _schema: &VistaMetadata) -> Vec<Column> {
        self.columns()
    }

    /// Reduce one group. `rows` is never empty, and arrives in the source's
    /// order. `schema` describes the source rows, as it does for
    /// [`Aggregation::compute`].
    fn reduce(
        &self,
        key: &CborValue,
        rows: &[&Record<CborValue>],
        schema: &VistaMetadata,
    ) -> Record<CborValue>;

    /// The columns `reduce` reads, so an augmented Dio hydrates them first.
    fn reads(&self) -> Reads;
}

/// A [`GroupReducer`] built from a closure. The closure is opaque, so it
/// [`reads`](GroupReducer::reads) every column.
///
/// ```ignore
/// Reduce::new(
///     vec![Column::new("orders", "i64"), Column::new("revenue", "f64")],
///     |_key, rows, _schema| {
///         let mut out = Record::new();
///         out.insert("orders".into(), (rows.len() as i64).into());
///         out
///     },
/// )
/// ```
pub struct Reduce<F> {
    columns: Vec<Column>,
    reduce: F,
}

impl<F> Reduce<F>
where
    F: Fn(&CborValue, &[&Record<CborValue>], &VistaMetadata) -> Record<CborValue>
        + Send
        + Sync
        + 'static,
{
    pub fn new(columns: Vec<Column>, reduce: F) -> Self {
        Self { columns, reduce }
    }
}

impl<F> GroupReducer for Reduce<F>
where
    F: Fn(&CborValue, &[&Record<CborValue>], &VistaMetadata) -> Record<CborValue>
        + Send
        + Sync
        + 'static,
{
    fn columns(&self) -> Vec<Column> {
        self.columns.clone()
    }

    fn reduce(
        &self,
        key: &CborValue,
        rows: &[&Record<CborValue>],
        schema: &VistaMetadata,
    ) -> Record<CborValue> {
        (self.reduce)(key, rows, schema)
    }

    fn reads(&self) -> Reads {
        Reads::Rows
    }
}

/// Group rows by a column, then reduce each group.
///
/// Rows whose key column is absent are skipped — a missing key is not a group.
/// Output is ordered by key, a null key last, so the same input always
/// produces the same table.
pub struct GroupBy<R> {
    key_column: String,
    reducer: R,
}

impl<R: GroupReducer> GroupBy<R> {
    /// Group by `key_column`, which may be a dotted path into a nested value.
    pub fn column(key_column: impl Into<String>, reducer: R) -> Self {
        Self {
            key_column: key_column.into(),
            reducer,
        }
    }
}

impl<R: GroupReducer> Aggregation for GroupBy<R> {
    type Output = DerivedRows;

    fn reads(&self) -> Reads {
        Reads::Columns(vec![self.key_column.clone()]).and(self.reducer.reads())
    }

    fn compute(&self, rows: &Rows, schema: &VistaMetadata) -> DerivedRows {
        // Grouped in first-seen order, then sorted by key below. A hash map
        // would make the output order depend on hashing, which would look like
        // a change on every recomputation.
        let mut groups: Vec<(CborValue, Vec<&Record<CborValue>>)> = Vec::new();
        for record in rows.values() {
            let Some(key) = cmp::column(record, &self.key_column, schema) else {
                continue;
            };
            match groups.iter_mut().find(|(existing, _)| existing == key) {
                Some((_, members)) => members.push(record),
                None => groups.push((key.clone(), vec![record])),
            }
        }

        // Every member of a group carries its key, so the first stands for it.
        // One id for both sides keeps equal keys (`3`, `3.0`) in first-seen
        // order.
        let mut by_key = VistaQuery::new();
        by_key.order = Some((self.key_column.clone(), SortDirection::Ascending));
        groups.sort_by(|(_, a), (_, b)| by_key.cmp_rows(("", a[0]), ("", b[0]), schema));

        let derived = groups
            .into_iter()
            .map(|(key, members)| {
                let mut record = self.reducer.reduce(&key, &members, schema);
                // The key is part of the derived row, and the reducer must not
                // be able to overwrite the column the id is read from.
                record.insert(self.key_column.clone(), key.clone());
                (key_id(&key), record)
            })
            .collect();

        let mut columns = vec![self.key_column_in(schema).with_flag(ColumnFlag::Id)];
        columns.extend(self.reducer.columns_in(schema));

        DerivedRows::new(derived, columns)
    }
}

impl<R> GroupBy<R> {
    /// The derived key column. It holds the source's key values unchanged,
    /// so it keeps the source column's declared type; untyped when the
    /// source declares none.
    fn key_column_in(&self, schema: &VistaMetadata) -> Column {
        let name = self.key_column.clone();
        match schema
            .columns
            .get(&self.key_column)
            .and_then(|c| c.original_type.clone())
        {
            Some(original_type) => Column::new(name, original_type),
            None => Column::untyped(name),
        }
    }
}

/// Stable row id for a group key.
fn key_id(key: &CborValue) -> String {
    match key {
        CborValue::Text(text) => text.clone(),
        CborValue::Integer(i) => i128::from(*i).to_string(),
        CborValue::Float(f) => f.to_string(),
        CborValue::Bool(b) => b.to_string(),
        CborValue::Null => "null".to_string(),
        other => format!("{other:?}"),
    }
}
