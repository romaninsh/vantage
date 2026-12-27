//! Columns declared `duration`. A message holds a length as ISO 8601 text; a row carries the
//! carrier value, so conditions compare lengths. A number is refused, since nothing says what it
//! counts.

use ciborium::Value as CborValue;
use vantage_core::{Result, VantageError};
use vantage_types::Record;
use vantage_types::temporal::duration_cell;
use vantage_vista::{ColumnFamily, Condition, VistaMetadata};

/// The names of the declared duration columns.
pub(super) fn columns(metadata: &VistaMetadata) -> Vec<String> {
    metadata
        .columns
        .iter()
        .filter(|(_, column)| column.family() == Some(ColumnFamily::Duration))
        .map(|(name, _)| name.clone())
        .collect()
}

/// `row` with the cells of `columns` in the carrier form.
pub(super) fn row(columns: &[String], mut row: Record<CborValue>) -> Result<Record<CborValue>> {
    for column in columns {
        if let Some(cell) = row.get_mut(column.as_str()) {
            *cell = duration_cell(column, cell)?;
        }
    }
    Ok(row)
}

/// `condition` (always an equality: a topic advertises no other operator) with what it compares a
/// duration column with in the carrier form.
pub(super) fn condition(metadata: &VistaMetadata, condition: &Condition) -> Result<Condition> {
    let mut out = condition.clone();
    if columns(metadata).contains(&out.column) {
        out.value =
            duration_cell(&out.column, &out.value).map_err(VantageError::mark_invalid_value)?;
    }
    Ok(out)
}
