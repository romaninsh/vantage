//! Columns declared `duration`. JSON has no such type, so an API holds a length as text, in any
//! form `parse_duration` reads: a read turns it into the carrier value, and a body or a filter
//! sends ISO 8601. A number is refused, since nothing says what it counts.

use std::any::type_name;

use chrono::TimeDelta;
use ciborium::Value as CborValue;
use vantage_core::Result;
use vantage_types::temporal::{as_duration, duration_cell, format_duration_iso};
use vantage_types::{Record, json_to_cbor};

/// Whether a column holds durations, from its Rust type name.
pub(crate) fn is_duration(declared: &str) -> bool {
    [
        type_name::<TimeDelta>(),
        type_name::<Option<TimeDelta>>(),
        type_name::<std::time::Duration>(),
        type_name::<Option<std::time::Duration>>(),
    ]
    .contains(&declared)
}

/// Turns the cells of `columns` that `record` has into the carrier form.
pub(crate) fn to_carrier(
    record: &mut Record<CborValue>,
    columns: &[impl AsRef<str>],
) -> Result<()> {
    for column in columns {
        let column = column.as_ref();
        if let Some(cell) = record.get_mut(column) {
            *cell = duration_cell(column, cell)?;
        }
    }
    Ok(())
}

/// A JSON cell or operand as ISO 8601 text, or null when it holds no length.
pub(crate) fn iso(column: &str, value: &serde_json::Value) -> Result<serde_json::Value> {
    let cell = duration_cell(column, &json_to_cbor(value.clone()))?;
    Ok(as_duration(&cell).map(|d| format_duration_iso(&d)).into())
}
