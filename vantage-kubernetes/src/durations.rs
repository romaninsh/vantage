//! Columns declared `TimeDelta`, for `metav1.Duration` fields. The API server holds a length as
//! Go's text (`1h30m0s`), which a read turns into the carrier value. A number is refused, since
//! nothing says what it counts.

use ciborium::Value as CborValue;
use vantage_core::{Result, VantageError};
use vantage_types::Record;
use vantage_types::temporal::duration_cell;

/// Turns what `pairs` compare a duration column with into the carrier form.
pub(crate) fn operands(columns: &[&str], pairs: &mut [(String, CborValue)]) -> Result<()> {
    for (field, value) in pairs {
        if columns.contains(&field.as_str()) {
            *value = duration_cell(field, value).map_err(VantageError::mark_invalid_value)?;
        }
    }
    Ok(())
}

/// Turns the duration cells of `row` into the carrier form.
pub(crate) fn read_row(columns: &[&str], row: &mut Record<CborValue>) -> Result<()> {
    for column in columns {
        if let Some(cell) = row.get_mut(*column) {
            *cell = duration_cell(column, cell)?;
        }
    }
    Ok(())
}
