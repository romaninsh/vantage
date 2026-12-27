//! The YAML column type vocabulary: each alias, the Rust type its column
//! holds, and how a written value is typed by that column. One list, so the
//! factory and the write path can't drift apart.
//!
//! A value is typed through the SurrealDB type system: the type's lenient
//! decode (`coerce_cbor`), then `AnySurrealType::new`. No value (null,
//! `NONE`, or `""`) on a typed column is `NONE`, the absent value an
//! `option<…>` field takes. `String` columns keep what they're given, `""`
//! included, and only null is `NONE`: a column without `type:` is a `String`
//! column too. A field known to take `NULL` but not `NONE` keeps its null.

use chrono::{DateTime, NaiveDate, NaiveTime, TimeDelta, Utc};
use ciborium::Value as CborValue;
use vantage_core::{Result, error};
use vantage_table::column::core::Column;
use vantage_table::table::Table;
use vantage_table::traits::column_like::ColumnLike;
use vantage_types::{Entity, temporal};

use crate::surrealdb::SurrealDB;
use crate::thing::Thing;
use crate::types::duration::durations_as_tag14;
use crate::types::{AnySurrealType, SurrealType, SurrealTypeMarker};

macro_rules! declared_types {
    ($( $(#[$meta:meta])* [$($alias:literal),+] => $ty:ty as $name:literal by $coerce:expr ),* $(,)?) => {
        /// YAML type alias → typed `Column` (then erased to
        /// `Column<AnySurrealType>`).
        pub(crate) fn column_for_type(name: &str, ty: &str) -> Result<Column<AnySurrealType>> {
            match ty {
                $( $(#[$meta])* $($alias)|+ => Ok(Column::from_column(Column::<$ty>::new(name))), )*
                other => Err(error!(
                    "Unknown YAML column type",
                    column = name,
                    ty = other.to_string()
                )),
            }
        }

        /// The YAML name (`timestamp`) of a column's Rust type name.
        pub(crate) fn declared_name(type_name: &str) -> Option<&'static str> {
            let type_name = base_type(type_name);
            $( $(#[$meta])* {
                if type_name == std::any::type_name::<$ty>() {
                    return Some($name);
                }
            } )*
            None
        }

        /// `value` typed by a column of Rust type `type_name`; `None` for a
        /// type outside the vocabulary (`AnySurrealType`, say).
        fn coerce_declared(
            type_name: &str,
            column: &str,
            value: AnySurrealType,
        ) -> Option<Result<AnySurrealType>> {
            let type_name = base_type(type_name);
            $( $(#[$meta])* {
                if type_name == std::any::type_name::<$ty>() {
                    return Some($coerce(column, $name, value));
                }
            } )*
            None
        }
    };
}

declared_types! {
    ["int", "integer", "i64", "i32", "bytes"] => i64 as "int" by typed::<i64>,
    ["float", "double", "f64", "f32"] => f64 as "float" by typed::<f64>,
    ["bool", "boolean"] => bool as "bool" by typed::<bool>,
    ["string", "text", "str"] => String as "string" by text,
    ["thing", "record", "record_id"] => Thing as "record" by record,
    ["timestamp", "datetime"] => DateTime<Utc> as "timestamp" by instant,
    ["date"] => NaiveDate as "date" by date,
    ["time"] => NaiveTime as "time" by time,
    ["duration"] => TimeDelta as "duration" by duration,
    ["json"] => serde_json::Value as "json" by json,
    ["binary"] => Vec<u8> as "bytes" by binary,
    #[cfg(feature = "decimal")]
    ["decimal", "numeric"] => rust_decimal::Decimal as "decimal" by typed::<rust_decimal::Decimal>,
}

/// `value` as SurrealDB stores `column` of `table`; see the module docs. A
/// has-one key column holds record links to its target, whatever its
/// declared type.
pub(crate) fn coerce_column<E: Entity<AnySurrealType>>(
    table: &Table<SurrealDB, E>,
    column: &str,
    value: AnySurrealType,
) -> Result<AnySurrealType> {
    let typed = if let Some(target) = table.has_one_target(column) {
        link(&target, column, value)
    } else {
        let Some(declared) = table.columns().get(column) else {
            return Ok(value);
        };
        if declared_name(declared.get_type()) == Some("string")
            && value.value().is_null()
            && table
                .data_source()
                .field_takes_only_null(table.table_name(), declared.alias().unwrap_or(column))
        {
            return Ok(value);
        }
        match coerce_declared(declared.get_type(), column, value.clone()) {
            Some(typed) => typed,
            None => return Ok(value),
        }
    };
    typed.map_err(|mut err| {
        err.context
            .insert("table".to_string(), format!("{:?}", table.table_name()));
        err
    })
}

/// The vocabulary's type for a Rust one: `T` for a declared `Option<T>`, and
/// `TimeDelta` for a `std::time::Duration`.
fn base_type(type_name: &str) -> &str {
    let base = type_name
        .strip_prefix("core::option::Option<")
        .and_then(|t| t.strip_suffix('>'))
        .unwrap_or(type_name);
    if base == std::any::type_name::<std::time::Duration>() {
        return std::any::type_name::<TimeDelta>();
    }
    base
}

/// Whether `column` of `table` is declared a `duration`.
pub(crate) fn is_duration<E: Entity<AnySurrealType>>(
    table: &Table<SurrealDB, E>,
    column: &str,
) -> bool {
    table.duration_columns().any(|name| name == column)
}

pub(crate) fn is_absent(value: &CborValue) -> bool {
    match value {
        CborValue::Null | CborValue::Tag(6, _) => true,
        CborValue::Text(s) => s.is_empty(),
        // A cleared duration or decimal field: the tag stays, its text is gone.
        CborValue::Tag(10 | 13, inner) => matches!(&**inner, CborValue::Text(s) if s.is_empty()),
        _ => false,
    }
}

/// A text column: anything but null is kept. `""` is a text, not an absent
/// value.
fn text(_column: &str, _expected: &str, value: AnySurrealType) -> Result<AnySurrealType> {
    if value.value().is_null() {
        return Ok(AnySurrealType::new(None::<String>));
    }
    Ok(value)
}

/// A `json` column: a map or an array, stored as one object or array; JSON
/// text holding one is parsed. A scalar is refused.
fn json(column: &str, expected: &str, value: AnySurrealType) -> Result<AnySurrealType> {
    match value.value() {
        raw if is_absent(raw) => Ok(AnySurrealType::new(None::<String>)),
        CborValue::Map(_) | CborValue::Array(_) => Ok(value),
        CborValue::Text(text) => match serde_json::from_str::<serde_json::Value>(text) {
            Ok(json @ (serde_json::Value::Object(_) | serde_json::Value::Array(_))) => Ok(
                AnySurrealType::from(vantage_types::cbor_json::json_to_cbor(json)),
            ),
            _ => Err(invalid(column, expected, &value)),
        },
        _ => Err(invalid(column, expected, &value)),
    }
}

/// A `binary` column: CBOR bytes only. Text is refused rather than stored as
/// its UTF-8, so a file can't arrive as a string by mistake.
fn binary(column: &str, _expected: &str, value: AnySurrealType) -> Result<AnySurrealType> {
    match value.value() {
        raw if is_absent(raw) => Ok(AnySurrealType::new(None::<String>)),
        CborValue::Bytes(_) => Ok(value),
        _ => {
            // Cut, so a refused file's text doesn't fill the error.
            const MAX_TEXT: usize = 32;
            let shown = value.to_string();
            let shown = match shown.char_indices().nth(MAX_TEXT) {
                Some((at, _)) => format!("{}…", &shown[..at]),
                None => shown,
            };
            Err(error!(
                format!("`{column}`: expected bytes, got {shown}"),
                column = column,
                expected = "bytes",
                value = shown
            )
            .mark_invalid_value())
        }
    }
}

/// A value already of `T`'s kind passes as it is, so a stored value written
/// back is unchanged; anything else goes through `T`'s lenient decode.
/// SurrealDB refuses tag 0 datetimes, so those are always re-encoded.
fn typed<T: SurrealType>(
    column: &str,
    expected: &str,
    value: AnySurrealType,
) -> Result<AnySurrealType> {
    let raw = value.value();
    if is_absent(raw) {
        return Ok(AnySurrealType::new(None::<T>));
    }
    if value.type_variant() == Some(T::Target::TYPE_ENUM)
        && !matches!(raw, CborValue::Tag(0, _))
        && T::from_cbor(raw.clone()).is_some()
    {
        return Ok(value);
    }
    match T::coerce_cbor(raw.clone()) {
        Some(decoded) => Ok(AnySurrealType::new(decoded)),
        None => Err(invalid(column, expected, &value)),
    }
}

/// A `timestamp` column, stored as a datetime. Any instant form
/// [`temporal::as_instant`] reads is typed, and a date stands for its
/// midnight UTC. A time of day, or text that is neither, is refused.
fn instant(column: &str, expected: &str, value: AnySurrealType) -> Result<AnySurrealType> {
    let raw = value.value();
    if is_absent(raw) {
        return Ok(AnySurrealType::new(None::<DateTime<Utc>>));
    }
    temporal::as_instant(raw)
        .or_else(|| temporal::as_date(raw).map(|day| day.and_time(NaiveTime::MIN).and_utc()))
        .map(AnySurrealType::new)
        .ok_or_else(|| invalid(column, expected, &value))
}

/// A `date` column, stored as the datetime at midnight UTC. A date, or an
/// instant at midnight UTC, is typed; anything carrying a time of day is
/// refused, since a read could not return it as a date.
fn date(column: &str, expected: &str, value: AnySurrealType) -> Result<AnySurrealType> {
    let raw = value.value();
    if is_absent(raw) {
        return Ok(AnySurrealType::new(None::<NaiveDate>));
    }
    temporal::as_date(raw)
        .or_else(|| temporal::midnight_date(raw))
        .map(AnySurrealType::new)
        .ok_or_else(|| invalid(column, expected, &value))
}

/// A `time` column, stored as text in the carrier form (`HH:MM:SS.ffffff`),
/// so text order is time order. `HH:MM` and a tagged time are typed.
fn time(column: &str, expected: &str, value: AnySurrealType) -> Result<AnySurrealType> {
    let raw = value.value();
    if is_absent(raw) {
        return Ok(AnySurrealType::new(None::<NaiveTime>));
    }
    temporal::as_time(raw)
        .map(AnySurrealType::new)
        .ok_or_else(|| invalid(column, expected, &value))
}

/// A `duration` column, stored as SurrealDB's own duration. Any form
/// [`temporal::duration_cell`] reads is typed, always re-encoded: one duration
/// has many forms, and a condition holds the one a write is checked against.
fn duration(column: &str, _: &str, value: AnySurrealType) -> Result<AnySurrealType> {
    let raw = value.value();
    if is_absent(raw) {
        return Ok(AnySurrealType::new(None::<TimeDelta>));
    }
    let length = temporal::duration_cell(column, raw)
        .map_err(vantage_core::VantageError::mark_invalid_value)?;
    sendable(column, length)
}

/// `value` of `column` with its durations in the form SurrealDB takes; one it
/// can't hold is refused, naming the column.
pub(crate) fn sendable(column: &str, value: CborValue) -> Result<AnySurrealType> {
    durations_as_tag14(value)
        .map(AnySurrealType::from)
        .map_err(|reason| {
            error!(format!("`{column}`: {reason}"), column = column).mark_invalid_value()
        })
}

/// A `thing` column: a record id passes (an integer key too), `table:key`
/// text becomes one.
fn record(column: &str, expected: &str, value: AnySurrealType) -> Result<AnySurrealType> {
    match value.value() {
        raw if is_absent(raw) => Ok(AnySurrealType::new(None::<Thing>)),
        CborValue::Tag(8, _) => Ok(value),
        CborValue::Text(text) => match text.parse::<Thing>() {
            Ok(thing) => Ok(AnySurrealType::new(thing)),
            Err(_) => Err(invalid(column, expected, &value)),
        },
        _ => Err(invalid(column, expected, &value)),
    }
}

/// A has-one key column holding links to `target`: `target:key` text and a
/// bare key become `target`'s record id. Text naming another table is
/// refused: a `record<target>` field would refuse it anyway.
fn link(target: &str, column: &str, value: AnySurrealType) -> Result<AnySurrealType> {
    let expected = format!("record<{target}>");
    match value.value() {
        raw if is_absent(raw) => Ok(AnySurrealType::new(None::<Thing>)),
        CborValue::Tag(8, _) => Ok(value),
        CborValue::Text(text) => match text.split_once(':') {
            None => Ok(AnySurrealType::new(Thing::new(target, text.as_str()))),
            Some((table, key)) if table == target => {
                Ok(AnySurrealType::new(Thing::new(table, key)))
            }
            Some(_) => Err(invalid(column, &expected, &value)),
        },
        _ => Err(invalid(column, &expected, &value)),
    }
}

fn invalid(column: &str, expected: &str, value: &AnySurrealType) -> vantage_core::VantageError {
    error!(
        format!("`{column}`: {value} doesn't fit type `{expected}`"),
        column = column,
        expected = expected,
        value = value.to_string()
    )
    .mark_invalid_value()
}
