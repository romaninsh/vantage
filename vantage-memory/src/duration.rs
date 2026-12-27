//! Cells of a `duration` column: read from any accepted form and matched by length.

use ciborium::Value as CborValue;
use vantage_core::{Result, VantageError};
use vantage_types::Record;
use vantage_types::temporal::{TAG_DURATION, as_duration, duration, duration_cell};
use vantage_vista::FilterOp;

use crate::Row;
use crate::eval::{MemoryCondition, Query, compares_column, matches_all};

/// `value` of `column` in the one form conditions and sorts compare by length.
pub(crate) fn canonical(column: &str, value: &CborValue) -> Result<CborValue> {
    duration_cell(column, value).map_err(VantageError::mark_invalid_value)
}

/// `condition` with the values it compares `columns` with canonical. A `Like` pattern stays.
pub(crate) fn operands(condition: MemoryCondition, columns: &[String]) -> Result<MemoryCondition> {
    let all = |list: Vec<MemoryCondition>| -> Result<Vec<MemoryCondition>> {
        list.into_iter().map(|c| operands(c, columns)).collect()
    };
    Ok(match condition {
        MemoryCondition::Cmp { path, op, value }
            if op != FilterOp::Like && columns.contains(&path) =>
        {
            let value = match value {
                CborValue::Array(items) if matches!(op, FilterOp::InSet | FilterOp::NotInSet) => {
                    let items = items.iter().map(|v| canonical(&path, v));
                    CborValue::Array(items.collect::<Result<_>>()?)
                }
                one => canonical(&path, &one)?,
            };
            MemoryCondition::Cmp { path, op, value }
        }
        MemoryCondition::And(list) => MemoryCondition::And(all(list)?),
        MemoryCondition::Or(list) => MemoryCondition::Or(all(list)?),
        MemoryCondition::Not(inner) => MemoryCondition::Not(Box::new(operands(*inner, columns)?)),
        other => other,
    })
}

/// A query over stored rows whose duration `columns` may hold any form a write past the vista
/// left. A row is matched, and handed on, with those cells canonical.
pub(crate) struct Lengths<'a> {
    query: &'a Query,
    columns: &'a [String],
    /// Those of `columns` that a condition compares.
    compared: Vec<&'a str>,
}

impl<'a> Lengths<'a> {
    pub(crate) fn new(query: &'a Query, columns: &'a [String]) -> Self {
        let compared = columns.iter().map(String::as_str);
        let compared = compared.filter(|column| {
            let mut conditions = query.conditions.iter();
            conditions.any(|c| compares_column(c, column))
        });
        Self {
            query,
            columns,
            compared: compared.collect(),
        }
    }

    /// `row` when it is in the query's set. A row whose set can't be told, because a condition
    /// compares a length that doesn't read, is an error: leaving it out would hide it.
    pub(crate) fn matching(&self, row: &Row) -> Result<Option<Row>> {
        let settled = self.settled(row);
        let row = settled.as_ref().unwrap_or(row);
        Ok(self.matches(row)?.then(|| row.clone()))
    }

    /// `row` with its cells canonical, or `None` when they are already. One that doesn't read
    /// stays as it is, for the read that returns it to refuse.
    fn settled(&self, row: &Row) -> Option<Row> {
        let mut settled: Option<Row> = None;
        for column in self.columns {
            if let Some(value) = row.get(column).and_then(|cell| settle(column, cell)) {
                let row = settled.get_or_insert_with(|| row.clone());
                Row::make_mut(row).insert(column.clone(), value);
            }
        }
        settled
    }

    fn matches(&self, row: &Row) -> Result<bool> {
        match unreadable(&self.compared, row) {
            None => matches_all(self.query, row),
            Some(_) if left_out(&self.query.conditions, &self.compared, row)? => Ok(false),
            Some(e) => Err(e),
        }
    }
}

/// `cell` canonical, or `None` when it is already or doesn't read.
pub(crate) fn settle(column: &str, cell: &CborValue) -> Option<CborValue> {
    match is_settled(cell) {
        true => None,
        false => canonical(column, cell).ok(),
    }
}

fn is_settled(cell: &CborValue) -> bool {
    cell.is_null() || as_duration(cell).is_some_and(|d| duration(&d) == *cell)
}

/// Why the first of `columns` whose cell in `record` is no length can't be compared.
pub(crate) fn unreadable(columns: &[&str], record: &Record<CborValue>) -> Option<VantageError> {
    columns
        .iter()
        .find_map(|column| duration_cell(column, record.get(*column)?).err())
}

/// Whether one of `conditions`, which all must hold, leaves `record` out without comparing
/// `columns`.
pub(crate) fn left_out(
    conditions: &[MemoryCondition],
    columns: &[&str],
    record: &Record<CborValue>,
) -> Result<bool> {
    for c in conditions {
        let out = match c {
            MemoryCondition::And(all) => left_out(all, columns, record)?,
            c if columns.iter().any(|column| compares_column(c, column)) => false,
            c => !c.matches(record)?,
        };
        if out {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The columns `conditions` compare with a duration, which so hold lengths. A record contained in
/// a row has no other declaration left once its condition is built.
pub(crate) fn compared_lengths(conditions: &[MemoryCondition]) -> Vec<&str> {
    let is_length = |v: &CborValue| matches!(v, CborValue::Tag(TAG_DURATION, _));
    let mut paths = Vec::new();
    for c in conditions {
        match c {
            MemoryCondition::Cmp { path, value, .. } => {
                let compared = match value {
                    CborValue::Array(items) => items.iter().any(is_length),
                    one => is_length(one),
                };
                if compared {
                    paths.push(path.as_str());
                }
            }
            MemoryCondition::And(list) | MemoryCondition::Or(list) => {
                paths.extend(compared_lengths(list));
            }
            MemoryCondition::Not(inner) => {
                paths.extend(compared_lengths(std::slice::from_ref(&**inner)));
            }
            _ => {}
        }
    }
    paths
}

/// Whether one of `cells` is tagged a duration, which then total as durations also in a column
/// that isn't declared one.
pub(crate) fn any_tagged(cells: &[CborValue]) -> bool {
    cells.iter().any(|cell| match cell {
        CborValue::Tag(TAG_DURATION, _) => true,
        CborValue::Tag(..) => as_duration(cell).is_some(),
        _ => false,
    })
}
