//! The quicksearch rule over a row held in memory.

use ciborium::Value as CborValue;
use vantage_types::Record;
use vantage_types::temporal::{TAG_DURATION, as_duration, format_duration};

use super::cell_get;
use crate::metadata::VistaMetadata;

/// Whether `row` matches the search `needle`: a case-insensitive substring
/// of the text of a cell it searches. An empty needle matches every row.
///
/// The cells searched are those of [`VistaMetadata::search_columns`], read by
/// [`cell_get`]. Metadata that declares no columns searches every cell of
/// the row.
///
/// A driver searches server-side with a cast to text, so it also finds a
/// number, a bool, a record id and a field of an embedded object. This rule
/// reads the same values, so a table behaves alike whichever side
/// evaluates the search:
///
/// - text, integers, floats and bools are read as their text;
/// - a duration is read as `2h45m`, never as the numbers that carry it;
/// - any other tag (a SurrealDB record id is `Tag(8, [table, key])`) is read
///   through to its content;
/// - arrays and maps are read item by item, map values only, at any depth;
/// - null and bytes hold no text.
pub(super) fn matches_search(
    needle: &str,
    row: &Record<CborValue>,
    metadata: &VistaMetadata,
) -> bool {
    let needle = needle.to_lowercase();
    if needle.is_empty() {
        return true;
    }
    if metadata.columns.is_empty() {
        return row.values().any(|cell| contains(cell, &needle));
    }
    metadata
        .search_columns()
        .into_iter()
        .filter_map(|column| cell_get(row, column, metadata))
        .any(|cell| contains(cell, &needle))
}

/// Whether `needle`, already lower case, is in the text of `value` or of
/// anything it holds.
fn contains(value: &CborValue, needle: &str) -> bool {
    match value {
        CborValue::Text(s) => s.to_lowercase().contains(needle),
        CborValue::Integer(i) => i128::from(*i).to_string().contains(needle),
        CborValue::Float(f) => f.to_string().contains(needle),
        CborValue::Bool(b) => b.to_string().contains(needle),
        CborValue::Tag(_, inner) => {
            duration_contains(value, needle).unwrap_or_else(|| contains(inner, needle))
        }
        CborValue::Array(items) => items.iter().any(|item| contains(item, needle)),
        CborValue::Map(entries) => entries.iter().any(|(_, v)| contains(v, needle)),
        _ => false,
    }
}

/// Whether `needle`, already lower case, is in the text people see for a
/// duration, `2h45m`, however they space it. An unreadable duration has no
/// text. `None` for a value that isn't a duration.
pub(super) fn duration_contains(value: &CborValue, needle: &str) -> Option<bool> {
    if !matches!(value, CborValue::Tag(TAG_DURATION, _)) {
        return None;
    }
    let typed: String = needle.split_whitespace().collect();
    let only_spaces = typed.is_empty() && !needle.is_empty();
    Some(!only_spaces && as_duration(value).is_some_and(|d| format_duration(&d).contains(&typed)))
}
