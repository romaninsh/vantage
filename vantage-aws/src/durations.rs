//! Columns declared `TimeDelta`. An AWS response holds a length as text, in any form
//! `parse_duration` reads: a read turns it into the carrier value, and a request sends ISO 8601.
//! A number is refused, since nothing says what it counts.

use ciborium::Value as CborValue;
use indexmap::IndexMap;
use vantage_core::{Result, VantageError};
use vantage_table::table::Table;
use vantage_types::temporal::duration_cell;
use vantage_types::{Entity, Record};

use crate::account::AwsAccount;
use crate::condition::AwsCondition;

/// The table's conditions, with what they compare a duration column with in the carrier form.
pub(crate) fn conditions<E: Entity<CborValue>>(
    table: &Table<AwsAccount, E>,
) -> Result<Vec<AwsCondition>> {
    let columns: Vec<&str> = table.duration_columns().collect();
    let operand = |field: &str, value: &CborValue| {
        duration_cell(field, value).map_err(VantageError::mark_invalid_value)
    };
    let mut conditions: Vec<AwsCondition> = table.conditions().cloned().collect();
    for condition in &mut conditions {
        if !columns.contains(&condition.field()) {
            continue;
        }
        match condition {
            AwsCondition::Eq { field, value } => *value = operand(field, value)?,
            AwsCondition::In { field, values } => {
                for value in values {
                    *value = operand(field, value)?;
                }
            }
            AwsCondition::Deferred { .. } => {}
        }
    }
    Ok(conditions)
}

/// Turns the duration cells of `rows` into the carrier form.
pub(crate) fn read_rows<E: Entity<CborValue>>(
    table: &Table<AwsAccount, E>,
    rows: &mut IndexMap<String, Record<CborValue>>,
) -> Result<()> {
    let columns: Vec<&str> = table.duration_columns().collect();
    for row in rows.values_mut() {
        for column in &columns {
            if let Some(cell) = row.get_mut(*column) {
                *cell = duration_cell(column, cell)?;
            }
        }
    }
    Ok(())
}
