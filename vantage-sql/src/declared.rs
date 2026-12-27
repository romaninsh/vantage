//! The column type vocabulary the SQL dialects share: each YAML alias and
//! the Rust type its column holds, plus the Rust-only column types a typed
//! `Table` may declare. One list feeds both the vista factory
//! (`column_for_type`) and each dialect's write typing (`coerce_column`), so
//! the two can't drift apart.
//!
//! YAML `bytes` is an integer byte count (rendered as "1.5 KB"), as on
//! SurrealDB; `binary` holds the bytes themselves (`BYTEA`, `BLOB`) and
//! takes only CBOR bytes: text is refused, not stored as its UTF-8.
//!
//! A written value is typed through the dialect's own type system: the
//! type's lenient decode (`coerce_cbor`), then `AnyX::new`, so the binder
//! sees the declared variant. No value (null or `""`) on a typed column is
//! a NULL of that type. `String` columns, and any type outside the list,
//! keep what they're given: a column without `type:` is a `String` column
//! too.

use std::any::type_name;
use std::borrow::Cow;

use chrono::TimeDelta;
#[cfg(feature = "vista")]
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use ciborium::Value as CborValue;
use vantage_core::{VantageError, error};

/// Calls `$then! { $args yaml { … } rust { … } }` with the vocabulary.
macro_rules! sql_declared_types {
    ($then:ident ! $args:tt) => {
        $then! { $args
            yaml {
                ["int", "integer", "i64", "i32", "bytes"] => i64 as "int",
                ["float", "double", "f64", "f32"] => f64 as "float",
                ["bool", "boolean"] => bool as "bool",
                ["decimal", "numeric"] => rust_decimal::Decimal as "decimal",
                ["date"] => chrono::NaiveDate as "date",
                ["time"] => chrono::NaiveTime as "time",
                ["datetime"] => chrono::NaiveDateTime as "datetime",
                ["timestamp"] => chrono::DateTime<chrono::Utc> as "timestamp",
                ["json"] => serde_json::Value as "json",
                ["binary"] => Vec<u8> as "binary",
            }
            rust {
                i32 as "int", i16 as "int", i8 as "int",
                u32 as "int", u16 as "int", u8 as "int",
                f32 as "float",
            }
        }
    };
}
pub(crate) use sql_declared_types;

/// The vista factory's `column_for_type`: YAML type alias → typed `Column`,
/// erased to the dialect's value type. `duration` isn't in the shared list
/// because SQLite has no type for it: its factory refuses one first.
#[cfg(feature = "vista")]
macro_rules! column_for_type_fn {
    (() yaml { $( [$($alias:literal),+] => $ty:ty as $name:literal ),* $(,)? }
        rust { $( $rty:ty as $rname:literal ),* $(,)? }) => {
        pub(crate) fn column_for_type<A: ColumnType>(name: &str, ty: &str) -> Result<Column<A>> {
            let col = match ty {
                "string" | "text" | "str" => Column::from_column(Column::<String>::new(name)),
                $( $($alias)|+ => Column::from_column(Column::<$ty>::new(name)), )*
                "duration" => Column::from_column(Column::<chrono::TimeDelta>::new(name)),
                other => {
                    return Err(error!(
                        "Unknown YAML column type",
                        column = name,
                        ty = other.to_string()
                    ));
                }
            };
            Ok(col)
        }
    };
}
#[cfg(feature = "vista")]
pub(crate) use column_for_type_fn;

/// A dialect's `coerce_column(table, column, value)`, behind its
/// `TableSource::coerce_column_value`. `$db` is the datasource, `$trait`
/// its type-system trait and `$any` its value type; then the type of a duration
/// and the range the dialect stores, if it does.
macro_rules! sql_coerce_fn {
    (($db:ty, $trait:ident, $any:ident $(, $length:ty as $range:literal)?)
        yaml { $( [$($alias:literal),+] => $ty:ty as $name:literal ),* $(,)? }
        rust { $( $rty:ty as $rname:literal ),* $(,)? }) => {
        /// `value` as this dialect stores `column` of `table`: typed by the
        /// column's declared Rust type (see `crate::declared`).
        pub(crate) fn coerce_column<E: vantage_types::Entity<$any>>(
            table: &vantage_table::table::Table<$db, E>,
            column: &str,
            value: $any,
        ) -> vantage_core::Result<$any> {
            use vantage_table::traits::column_like::ColumnLike as _;
            let Some(declared) = table.columns().get(column) else {
                return Ok(value);
            };
            let type_name = $crate::declared::without_option(declared.get_type());
            let value = if $crate::declared::is_duration(type_name) {
                vantage_types::temporal::duration_cell(column, value.value())
                    .map(<$any>::untyped)
                    .map_err(vantage_core::VantageError::mark_invalid_value)?
            } else {
                value
            };
            $( if type_name == std::any::type_name::<$ty>() {
                return typed::<$ty>(value, |v| $crate::declared::invalid(column, $name, v));
            } )*
            $( if type_name == std::any::type_name::<$rty>() {
                return typed::<$rty>(value, |v| $crate::declared::invalid(column, $rname, v));
            } )*
            // Read as a length above, so one that doesn't fit is out of range.
            $( if type_name == std::any::type_name::<$length>() {
                return typed::<$length>(value, |v| $crate::declared::out_of_range(column, $range, v));
            } )?
            Ok(value)
        }

        fn typed<T: $trait>(
            value: $any,
            refused: impl Fn(&str) -> vantage_core::VantageError,
        ) -> vantage_core::Result<$any> {
            if $crate::declared::is_absent(value.value()) {
                return Ok($any::new(None::<T>));
            }
            match T::coerce_cbor(value.value().clone()) {
                Some(decoded) => Ok($any::new(decoded)),
                None => Err(refused(&value.to_string())),
            }
        }
    };
}
pub(crate) use sql_coerce_fn;

/// `T` for a declared `Option<T>`: an optional column types its values
/// as `T` does. A `std::time::Duration` column is a `TimeDelta` one.
pub(crate) fn without_option(declared: &str) -> &str {
    let base = declared
        .strip_prefix("core::option::Option<")
        .and_then(|t| t.strip_suffix('>'))
        .unwrap_or(declared);
    if base == type_name::<std::time::Duration>() {
        return type_name::<TimeDelta>();
    }
    base
}

/// Whether a column declared as the Rust type `declared` holds a duration.
pub(crate) fn is_duration(declared: &str) -> bool {
    without_option(declared) == type_name::<TimeDelta>()
}

/// Whether a column declared as the Rust type `declared` holds a date, time,
/// datetime, timestamp or duration.
#[cfg(feature = "vista")]
pub(crate) fn is_temporal(declared: &str) -> bool {
    if is_duration(declared) {
        return true;
    }
    let declared = without_option(declared);
    [
        type_name::<NaiveDate>(),
        type_name::<NaiveTime>(),
        type_name::<NaiveDateTime>(),
        type_name::<DateTime<Utc>>(),
    ]
    .contains(&declared)
}

/// Null, or `""` as a cleared form field sends it.
pub(crate) fn is_absent(value: &CborValue) -> bool {
    match value {
        CborValue::Null => true,
        CborValue::Text(s) => s.is_empty(),
        _ => false,
    }
}

/// `value` cut as SQLite's `describe_cbor` cuts text, so a refused value (a
/// whole file's text, say) doesn't fill the error.
pub(crate) fn cut(value: &str) -> Cow<'_, str> {
    const MAX_TEXT: usize = 32;
    match value.char_indices().nth(MAX_TEXT) {
        None => Cow::Borrowed(value),
        Some((end, _)) => Cow::Owned(format!("{}…", &value[..end])),
    }
}

pub(crate) fn invalid(column: &str, expected: &str, value: &str) -> VantageError {
    let value = cut(value);
    let message = match expected {
        "binary" => format!("`{column}`: expected bytes, got {value}"),
        _ => format!("`{column}`: {value} doesn't fit type `{expected}`"),
    };
    error!(message, column = column, expected = expected, value = value).mark_invalid_value()
}

/// The error for a duration outside `range`, what a dialect stores.
#[cfg(any(feature = "mysql", feature = "postgres"))]
pub(crate) fn out_of_range(column: &str, range: &str, value: &str) -> VantageError {
    let value = value.trim_matches('\'');
    error!(
        format!("`{column}`: {value} is outside {range}"),
        column = column,
        value = value
    )
    .mark_invalid_value()
}
