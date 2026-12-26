//! Columns declared `duration`. A script returns a length as text, in any form `parse_duration`
//! reads, and is given one as ISO 8601. In between it is the carrier value, so rows filter by
//! length. A number is refused, since nothing says what it counts.

use ciborium::Value as CborValue;
use vantage_core::{Result, VantageError};
use vantage_types::Record;
use vantage_types::temporal::duration_cell;

use crate::condition::CmdCondition;

/// Turns the cells of `columns` that `record` has into the carrier form.
pub(crate) fn read_row(columns: &[&str], record: &mut Record<CborValue>) -> Result<()> {
    for column in columns {
        if let Some(cell) = record.get_mut(*column) {
            *cell = duration_cell(column, cell)?;
        }
    }
    Ok(())
}

/// `condition` with what it compares one of `columns` with in the carrier form.
pub(crate) fn condition(mut condition: CmdCondition, columns: &[&str]) -> Result<CmdCondition> {
    let operand = |field: &str, value: &CborValue| {
        duration_cell(field, value).map_err(VantageError::mark_invalid_value)
    };
    if columns.contains(&condition.field()) {
        match &mut condition {
            CmdCondition::Eq { field, value } => *value = operand(field, value)?,
            CmdCondition::In { field, values } => {
                for value in values {
                    *value = operand(field, value)?;
                }
            }
            CmdCondition::Deferred { .. } => {}
        }
    }
    Ok(condition)
}
