//! Values of duration columns in the one carrier form. The cache and the in-memory evaluator
//! compare durations only in that form, and a value may arrive as text (a filter, a form field)
//! that the master would convert but diorama uses before or without it.

use ciborium::Value as CborValue;
use vantage_core::{Result, VantageError};
use vantage_types::Record;
use vantage_types::temporal::{TAG_DURATION, duration_cell};
use vantage_vista::{Column, ColumnFamily, Condition, FilterOp, VistaMetadata, VistaQuery};

pub(crate) fn is_duration(column: Option<&Column>) -> bool {
    column.and_then(Column::family) == Some(ColumnFamily::Duration)
}

/// `value`, given for the duration column `column`, in the carrier form; null for empty text.
pub(crate) fn canonical(column: &str, value: &CborValue) -> Result<CborValue> {
    duration_cell(column, value).map_err(VantageError::mark_invalid_value)
}

/// `error` as a cell, for an answer that can't fail: a duration no reader takes, holding the
/// reason. Leaving the value out, or answering zero or null, would hide it.
pub(crate) fn unreadable(error: &VantageError) -> CborValue {
    let reason = CborValue::Text(error.message().to_string());
    CborValue::Tag(TAG_DURATION, Box::new(reason))
}

/// Whether `value` is an [`unreadable`] cell.
pub(crate) fn is_unreadable(value: &CborValue) -> bool {
    matches!(value, CborValue::Tag(TAG_DURATION, reason) if reason.is_text())
}

/// Put the durations of `record` in the carrier form. One that doesn't read stays as it is, and
/// its column is returned with the error, which names it too.
pub(crate) fn convert(
    record: &mut Record<CborValue>,
    metadata: &VistaMetadata,
) -> Vec<(String, VantageError)> {
    let mut unread = Vec::new();
    for (column, value) in record.iter_mut() {
        if is_duration(metadata.columns.get(column)) {
            match canonical(column, value) {
                Ok(length) => *value = length,
                Err(e) => unread.push((column.clone(), e)),
            }
        }
    }
    unread
}

/// `record`, given for a write, with its durations in the carrier form. One that doesn't read is
/// an error naming its column.
pub(crate) fn canonical_record(
    mut record: Record<CborValue>,
    metadata: &VistaMetadata,
) -> Result<Record<CborValue>> {
    match convert(&mut record, metadata).into_iter().next() {
        Some((_, e)) => Err(e),
        None => Ok(record),
    }
}

/// [`canonical_record`] for the row `id`, one of several: the error names it too.
pub(crate) fn canonical_row(
    id: &str,
    record: Record<CborValue>,
    metadata: &VistaMetadata,
) -> Result<Record<CborValue>> {
    canonical_record(record, metadata).map_err(|mut e| {
        e.context.insert("id".to_string(), format!("{id:?}"));
        e
    })
}

/// `condition`, on a column declared as `declared`, with a value it compares a duration with in
/// the carrier form. A `Like` pattern is text to look for, not a length.
pub(crate) fn canonical_condition(
    condition: &Condition,
    declared: Option<&Column>,
) -> Result<Condition> {
    let mut condition = condition.clone();
    let column = &condition.column;
    if condition.op == FilterOp::Like || !is_duration(declared) {
        return Ok(condition);
    }
    condition.value = match &condition.value {
        CborValue::Array(items) if matches!(condition.op, FilterOp::InSet | FilterOp::NotInSet) => {
            let items = items.iter().map(|item| canonical(column, item));
            CborValue::Array(items.collect::<Result<_>>()?)
        }
        value => canonical(column, value)?,
    };
    Ok(condition)
}

/// `query` with every condition as `canonical` gives it.
pub(crate) fn canonical_query(
    query: &VistaQuery,
    canonical: impl Fn(&Condition) -> Result<Condition>,
) -> Result<VistaQuery> {
    let mut query = query.clone();
    for condition in &mut query.conditions {
        *condition = canonical(condition)?;
    }
    Ok(query)
}
