//! Conversions between the typed layer and the store: records, and a
//! table's conditions, orders and pagination as a [`Query`].

use ciborium::Value as CborValue;
use vantage_core::{Result, error};
use vantage_table::sorting::SortDirection as TableSort;
use vantage_table::table::Table;
use vantage_table::traits::column_like::ColumnLike;
use vantage_types::{Entity, Record};
use vantage_vista::SortDirection;

use super::MemoryDB;
use super::aggregate::is_duration;
use crate::duration::operands;
use crate::eval::{MemoryCondition, Query};
use crate::store::Row;
use crate::store::ids::{id_forms, supplied_id};
use crate::types::AnyMemoryType;

pub(crate) fn to_cbor_record(record: &Record<AnyMemoryType>) -> Record<CborValue> {
    record
        .iter()
        .map(|(k, v)| (k.clone(), v.value().clone()))
        .collect()
}

pub(crate) fn from_cbor_record(record: &Record<CborValue>) -> Record<AnyMemoryType> {
    record
        .iter()
        .map(|(k, v)| (k.clone(), AnyMemoryType::untyped(v.clone())))
        .collect()
}

/// One column's cells; the row ids when `column` is `id_column`.
pub(crate) fn column_values(
    rows: &[(String, Row)],
    column: &str,
    id_column: &str,
) -> Vec<CborValue> {
    rows.iter()
        .filter_map(|(id, row)| match column == id_column {
            true => Some(
                row.get(column)
                    .cloned()
                    .unwrap_or_else(|| CborValue::Text(id.clone())),
            ),
            false => row.get(column).cloned(),
        })
        .collect()
}

/// `values` with every id-like cell (non-empty text or an integer) widened
/// to all its [`id_forms`], so a join matches integer and text keys alike.
pub(crate) fn with_id_forms(values: Vec<CborValue>) -> Vec<CborValue> {
    values
        .into_iter()
        .flat_map(|v| match supplied_id(Some(&v)) {
            Some(id) => id_forms(&id),
            None => vec![v],
        })
        .collect()
}

/// The table's conditions, orders and pagination. `db` resolves the
/// deferred conditions, whichever datasource the table was built on.
pub async fn table_query<E>(db: &MemoryDB, table: &Table<MemoryDB, E>) -> Result<Query>
where
    E: Entity<AnyMemoryType>,
{
    let mut q = Query::new();
    for c in table.conditions() {
        q = q.filter(c.clone());
    }
    for (key, dir) in table.orders() {
        let MemoryCondition::Column(path) = key else {
            return Err(error!("Order key must be a column"));
        };
        let dir = match dir {
            TableSort::Ascending => SortDirection::Ascending,
            TableSort::Descending => SortDirection::Descending,
        };
        q = q.order_by(path.clone(), dir);
    }
    if let Some(p) = table.pagination() {
        q = q.window(p.skip().max(0) as usize, Some(p.limit().max(0) as usize));
    }
    resolved(db, q, &duration_columns(table)).await
}

/// `q` with its deferred conditions read through `db`, then the values it
/// compares the duration columns `durations` with canonical.
pub(crate) async fn resolved(db: &MemoryDB, q: Query, durations: &[String]) -> Result<Query> {
    let mut q = q.resolve(db).await?;
    if !durations.is_empty() {
        let conditions = q.conditions.into_iter();
        q.conditions = conditions
            .map(|c| operands(c, durations))
            .collect::<Result<_>>()?;
    }
    Ok(q)
}

/// The columns `table` declares as durations. An id column holds text.
pub(crate) fn duration_columns<E>(table: &Table<MemoryDB, E>) -> Vec<String>
where
    E: Entity<AnyMemoryType>,
{
    let id = table.id_field().map(ColumnLike::name);
    table
        .columns()
        .iter()
        .filter(|(name, column)| id != Some(name.as_str()) && is_duration(column))
        .map(|(name, _)| name.clone())
        .collect()
}
