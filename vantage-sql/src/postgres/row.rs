//! sqlx rows and bind values for PostgreSQL. Binding follows the variant tag of
//! `AnyPostgresType`; reading infers the variant from the column type and keeps
//! the value as CBOR, so decimals stay tagged strings and booleans stay
//! distinct from integers.

use ciborium::Value as CborValue;
use sqlx::postgres::PgRow;
use sqlx::postgres::types::PgInterval;
use sqlx::{Column, Row, TypeInfo};
use vantage_core::{Result, VantageError, error};
use vantage_types::{Record, temporal};

use super::types::{AnyPostgresType, PostgresTypeVariants};

pub(crate) type PgQuery<'q> = sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments>;

/// A value the binder can't express as its variant's parameter comes from
/// user data, so it surfaces as an error: never a silent NULL, never a
/// panic. NULL binds as a NULL of the variant's type.
pub(crate) fn bind_postgres_value<'q>(
    query: PgQuery<'q>,
    value: &'q AnyPostgresType,
) -> Result<PgQuery<'q>> {
    let cbor = value.value();
    let Some(variant) = value.type_variant() else {
        return bind_by_cbor(query, cbor);
    };
    let refused = || refused(variant, cbor);
    Ok(match variant {
        PostgresTypeVariants::Null => query.bind(None::<String>),
        PostgresTypeVariants::Bool => match cbor {
            CborValue::Null => query.bind(None::<bool>),
            CborValue::Bool(b) => query.bind(*b),
            CborValue::Integer(i) => query.bind(i128::from(*i) != 0),
            _ => return Err(refused()),
        },
        PostgresTypeVariants::Int2 => match cbor {
            CborValue::Null => query.bind(None::<i16>),
            CborValue::Integer(i) => query.bind(i16::try_from(*i).map_err(|_| refused())?),
            _ => return Err(refused()),
        },
        PostgresTypeVariants::Int4 => match cbor {
            CborValue::Null => query.bind(None::<i32>),
            CborValue::Integer(i) => query.bind(i32::try_from(*i).map_err(|_| refused())?),
            CborValue::Array(items) => query.bind(int4_array(items).ok_or_else(refused)?),
            _ => return Err(refused()),
        },
        PostgresTypeVariants::Int8 => match cbor {
            CborValue::Null => query.bind(None::<i64>),
            CborValue::Integer(i) => query.bind(i64::try_from(*i).map_err(|_| refused())?),
            _ => return Err(refused()),
        },
        PostgresTypeVariants::Float4 => match cbor {
            CborValue::Null => query.bind(None::<f32>),
            CborValue::Float(f) => query.bind(*f as f32),
            CborValue::Integer(i) => query.bind(i128::from(*i) as f32),
            _ => return Err(refused()),
        },
        PostgresTypeVariants::Float8 => match cbor {
            CborValue::Null => query.bind(None::<f64>),
            CborValue::Float(f) => query.bind(*f),
            CborValue::Integer(i) => query.bind(i128::from(*i) as f64),
            _ => return Err(refused()),
        },
        PostgresTypeVariants::Text => match cbor {
            CborValue::Null => query.bind(None::<String>),
            CborValue::Text(s) => query.bind(s.as_str()),
            CborValue::Tag(_, inner) => match inner.as_ref() {
                CborValue::Text(s) => query.bind(s.as_str()),
                _ => return Err(refused()),
            },
            CborValue::Array(items) => query.bind(text_array(items).ok_or_else(refused)?),
            _ => return Err(refused()),
        },
        PostgresTypeVariants::Decimal => match cbor {
            CborValue::Null => query.bind(None::<rust_decimal::Decimal>),
            _ => query.bind(
                tagged_text(cbor, 10)
                    .and_then(|s| s.parse::<rust_decimal::Decimal>().ok())
                    .ok_or_else(refused)?,
            ),
        },
        PostgresTypeVariants::DateTime => match cbor {
            CborValue::Null => query.bind(None::<chrono::NaiveDateTime>),
            // A UTC instant; the session runs in UTC, so a `timestamp without time zone`
            // column stores its UTC wall clock.
            _ => query.bind(temporal::as_instant(cbor).ok_or_else(refused)?),
        },
        PostgresTypeVariants::Date => match cbor {
            CborValue::Null => query.bind(None::<chrono::NaiveDate>),
            _ => query.bind(temporal::as_date(cbor).ok_or_else(refused)?),
        },
        PostgresTypeVariants::Time => match cbor {
            CborValue::Null => query.bind(None::<chrono::NaiveTime>),
            _ => query.bind(temporal::as_time(cbor).ok_or_else(refused)?),
        },
        PostgresTypeVariants::Duration => match cbor {
            CborValue::Null => query.bind(None::<PgInterval>),
            _ => query.bind(interval_of(cbor).ok_or_else(refused)?),
        },
        PostgresTypeVariants::Uuid => match cbor {
            CborValue::Null => query.bind(None::<String>),
            _ => query.bind(tagged_text(cbor, 9).ok_or_else(refused)?),
        },
        PostgresTypeVariants::Blob => match cbor {
            CborValue::Null => query.bind(None::<Vec<u8>>),
            CborValue::Bytes(b) => query.bind(b.as_slice()),
            CborValue::Text(s) => query.bind(s.as_bytes()),
            _ => return Err(refused()),
        },
        PostgresTypeVariants::Json => match cbor {
            CborValue::Null => query.bind(None::<serde_json::Value>),
            CborValue::Map(_) | CborValue::Array(_) => {
                query.bind(crate::types::cbor_to_json(cbor.clone()))
            }
            _ => return Err(refused()),
        },
    })
}

/// A duration as an `interval` of microseconds only; `None` past what those hold.
fn interval_of(value: &CborValue) -> Option<PgInterval> {
    Some(PgInterval {
        months: 0,
        days: 0,
        microseconds: temporal::as_duration(value)?.num_microseconds()?,
    })
}

/// A stored `interval` as a duration, a day being 24 hours. A month has no
/// fixed length, so an interval holding one (`infinity` too) is refused.
fn interval_to_cbor(column: &str, interval: &PgInterval) -> Result<CborValue> {
    if interval.months != 0 {
        let held = interval_text(interval);
        return Err(error!(
            format!("`{column}` holds the interval {held}, which has no fixed length"),
            column = column,
            value = held
        ));
    }
    let length = chrono::TimeDelta::days(interval.days.into())
        + chrono::TimeDelta::microseconds(interval.microseconds);
    Ok(temporal::duration(&length))
}

/// `interval` as PostgreSQL prints it, its years counted as months.
fn interval_text(interval: &PgInterval) -> String {
    match (interval.months, interval.days, interval.microseconds) {
        (i32::MAX, i32::MAX, i64::MAX) => return "infinity".to_string(),
        (i32::MIN, i32::MIN, i64::MIN) => return "-infinity".to_string(),
        _ => {}
    }
    let mut parts = Vec::new();
    for (count, one, many) in [
        (interval.months, "mon", "mons"),
        (interval.days, "day", "days"),
    ] {
        if count != 0 {
            parts.push(format!("{count} {}", if count == 1 { one } else { many }));
        }
    }
    if interval.microseconds != 0 {
        parts.push(crate::types::clock(interval.microseconds));
    }
    parts.join(" ")
}

/// The text of `value`, plain or inside `tag`.
fn tagged_text(value: &CborValue, tag: u64) -> Option<&str> {
    match value {
        CborValue::Text(s) => Some(s),
        CborValue::Tag(t, inner) if *t == tag => match inner.as_ref() {
            CborValue::Text(s) => Some(s),
            _ => None,
        },
        _ => None,
    }
}

fn text_array(items: &[CborValue]) -> Option<Vec<String>> {
    items
        .iter()
        .map(|item| match item {
            CborValue::Text(s) => Some(s.clone()),
            _ => None,
        })
        .collect()
}

fn int4_array(items: &[CborValue]) -> Option<Vec<i32>> {
    items
        .iter()
        .map(|item| match item {
            CborValue::Integer(i) => i32::try_from(*i).ok(),
            _ => None,
        })
        .collect()
}

fn refused(variant: PostgresTypeVariants, value: &CborValue) -> VantageError {
    error!(
        format!(
            "cannot bind {} as a PostgreSQL {variant:?} parameter",
            AnyPostgresType::untyped(value.clone())
        ),
        variant = format!("{variant:?}")
    )
    .mark_invalid_value()
}

/// Bind a CBOR value without type variant — infers from the value itself.
/// JSON-shaped values (maps, arrays) bind as `jsonb`.
fn bind_by_cbor<'q>(query: PgQuery<'q>, cbor: &'q CborValue) -> Result<PgQuery<'q>> {
    Ok(match cbor {
        CborValue::Null => query.bind(None::<String>),
        CborValue::Bool(b) => query.bind(*b),
        CborValue::Integer(i) => {
            if let Ok(n) = i64::try_from(*i) {
                query.bind(n)
            } else {
                query.bind(i128::from(*i).to_string())
            }
        }
        CborValue::Float(f) => query.bind(*f),
        CborValue::Text(s) => query.bind(s.as_str()),
        CborValue::Bytes(b) => query.bind(b.as_slice()),
        // Decimal, uuid, datetime, date, time: their text, which
        // PostgreSQL coerces.
        CborValue::Tag(0 | 9 | 10 | 100 | 101 | 1004, inner) => match inner.as_ref() {
            CborValue::Text(s) => query.bind(s.as_str()),
            _ => return Err(unbindable(cbor)),
        },
        CborValue::Tag(temporal::TAG_DURATION, _) => {
            query.bind(interval_of(cbor).ok_or_else(|| unbindable(cbor))?)
        }
        CborValue::Map(_) | CborValue::Array(_) => {
            query.bind(crate::types::cbor_to_json(cbor.clone()))
        }
        _ => return Err(unbindable(cbor)),
    })
}

fn unbindable(value: &CborValue) -> VantageError {
    error!(format!(
        "cannot bind {} as a PostgreSQL parameter",
        AnyPostgresType::untyped(value.clone())
    ))
    .mark_invalid_value()
}

/// Convert a `PgRow` to `Record<AnyPostgresType>`.
///
/// Each value is stored as CBOR with the type variant inferred from the
/// PostgreSQL column type, preserving full type fidelity.
pub(crate) fn row_to_record(row: &PgRow) -> Result<Record<AnyPostgresType>> {
    let mut record = Record::new();
    for col in row.columns() {
        let name = col.name().to_string();
        let type_name = col.type_info().name();
        let (cbor, variant) = match read_interval(row, col.ordinal(), type_name) {
            Some(length) => (length?, Some(PostgresTypeVariants::Duration)),
            None => pg_column_to_cbor(row, col.ordinal(), type_name),
        };
        let value = match variant {
            Some(v) => AnyPostgresType::with_variant(cbor, v),
            None => AnyPostgresType::untyped(cbor),
        };
        record.insert(name, value);
    }
    Ok(record)
}

/// An `interval` or `interval[]` cell; `None` for a column of another type
/// and for NULL.
fn read_interval(row: &PgRow, ordinal: usize, type_name: &str) -> Option<Result<CborValue>> {
    let column = row.columns()[ordinal].name();
    let undecoded = |e: sqlx::Error| {
        error!(
            format!("`{column}`: an interval didn't decode"),
            column = column,
            details = e.to_string()
        )
    };
    match type_name {
        "INTERVAL" => match row.try_get::<Option<PgInterval>, _>(ordinal) {
            Ok(interval) => interval.map(|i| interval_to_cbor(column, &i)),
            Err(e) => Some(Err(undecoded(e))),
        },
        "INTERVAL[]" => match row.try_get::<Option<Vec<Option<PgInterval>>>, _>(ordinal) {
            Ok(items) => items.map(|items| {
                items
                    .iter()
                    .map(|item| match item {
                        Some(interval) => interval_to_cbor(column, interval),
                        None => Ok(CborValue::Null),
                    })
                    .collect::<Result<Vec<_>>>()
                    .map(CborValue::Array)
            }),
            Err(e) => Some(Err(undecoded(e))),
        },
        _ => None,
    }
}

/// Read a single column from a PostgreSQL row as CborValue, returning both the
/// value and the detected type variant.
fn pg_column_to_cbor(
    row: &PgRow,
    ordinal: usize,
    type_name: &str,
) -> (CborValue, Option<PostgresTypeVariants>) {
    use sqlx::ValueRef;

    if row
        .try_get_raw(ordinal)
        .map(|v| v.is_null())
        .unwrap_or(true)
    {
        return (CborValue::Null, None);
    }

    match type_name {
        "BOOL" => {
            if let Ok(v) = row.try_get::<bool, _>(ordinal) {
                return (CborValue::Bool(v), Some(PostgresTypeVariants::Bool));
            }
        }
        "INT2" | "SMALLINT" | "SMALLSERIAL" => {
            if let Ok(v) = row.try_get::<i16, _>(ordinal) {
                return (
                    CborValue::Integer((v as i64).into()),
                    Some(PostgresTypeVariants::Int2),
                );
            }
        }
        "INT4" | "INT" | "INTEGER" | "SERIAL" => {
            if let Ok(v) = row.try_get::<i32, _>(ordinal) {
                return (
                    CborValue::Integer((v as i64).into()),
                    Some(PostgresTypeVariants::Int4),
                );
            }
        }
        "INT8" | "BIGINT" | "BIGSERIAL" => {
            if let Ok(v) = row.try_get::<i64, _>(ordinal) {
                return (
                    CborValue::Integer(v.into()),
                    Some(PostgresTypeVariants::Int8),
                );
            }
        }
        "FLOAT4" | "REAL" => {
            if let Ok(v) = row.try_get::<f32, _>(ordinal) {
                return (
                    CborValue::Float(v as f64),
                    Some(PostgresTypeVariants::Float4),
                );
            }
        }
        "FLOAT8" | "DOUBLE PRECISION" => {
            if let Ok(v) = row.try_get::<f64, _>(ordinal) {
                return (CborValue::Float(v), Some(PostgresTypeVariants::Float8));
            }
        }
        "NUMERIC" | "DECIMAL" => {
            // Lossless: store decimal as Tag(10, Text("..."))
            if let Ok(v) = row.try_get::<rust_decimal::Decimal, _>(ordinal) {
                return (
                    CborValue::Tag(10, Box::new(CborValue::Text(v.to_string()))),
                    Some(PostgresTypeVariants::Decimal),
                );
            }
        }
        "_TEXT" | "TEXT[]" => {
            if let Ok(v) = row.try_get::<Vec<String>, _>(ordinal) {
                return (
                    CborValue::Array(v.into_iter().map(CborValue::Text).collect()),
                    Some(PostgresTypeVariants::Text),
                );
            }
        }
        "_INT4" | "INT4[]" | "INTEGER[]" => {
            if let Ok(v) = row.try_get::<Vec<i32>, _>(ordinal) {
                return (
                    CborValue::Array(
                        v.into_iter()
                            .map(|i| CborValue::Integer((i as i64).into()))
                            .collect(),
                    ),
                    Some(PostgresTypeVariants::Int4),
                );
            }
        }
        "UUID" => {
            if let Ok(v) = row.try_get::<uuid::Uuid, _>(ordinal) {
                return (
                    CborValue::Tag(9, Box::new(CborValue::Text(v.to_string()))),
                    Some(PostgresTypeVariants::Uuid),
                );
            }
        }
        "TIME" | "TIME WITHOUT TIME ZONE" => {
            if let Ok(v) = row.try_get::<chrono::NaiveTime, _>(ordinal) {
                return (temporal::time(&v), Some(PostgresTypeVariants::Time));
            }
        }
        "DATE" => {
            if let Ok(v) = row.try_get::<chrono::NaiveDate, _>(ordinal) {
                return (temporal::date(&v), Some(PostgresTypeVariants::Date));
            }
        }
        "TIMESTAMPTZ" | "TIMESTAMP WITH TIME ZONE" => {
            if let Ok(v) = row.try_get::<chrono::DateTime<chrono::Utc>, _>(ordinal) {
                return (temporal::instant(&v), Some(PostgresTypeVariants::DateTime));
            }
        }
        // Naive, holding UTC by convention (Odoo's datetimes).
        "TIMESTAMP" | "TIMESTAMP WITHOUT TIME ZONE" => {
            if let Ok(v) = row.try_get::<chrono::NaiveDateTime, _>(ordinal) {
                return (
                    temporal::instant(&v.and_utc()),
                    Some(PostgresTypeVariants::DateTime),
                );
            }
        }
        "JSONB" | "JSON" => {
            if let Ok(v) = row.try_get::<serde_json::Value, _>(ordinal) {
                let cbor = crate::types::json_to_cbor(v);
                return (cbor, None);
            }
        }
        "BYTEA" => {
            if let Ok(v) = row.try_get::<Vec<u8>, _>(ordinal) {
                return (CborValue::Bytes(v), Some(PostgresTypeVariants::Blob));
            }
        }
        _ => {}
    }

    if let Ok(v) = row.try_get::<bool, _>(ordinal) {
        return (CborValue::Bool(v), Some(PostgresTypeVariants::Bool));
    }
    if let Ok(v) = row.try_get::<i64, _>(ordinal) {
        return (
            CborValue::Integer(v.into()),
            Some(PostgresTypeVariants::Int8),
        );
    }
    if let Ok(v) = row.try_get::<i32, _>(ordinal) {
        return (
            CborValue::Integer((v as i64).into()),
            Some(PostgresTypeVariants::Int4),
        );
    }
    if let Ok(v) = row.try_get::<f64, _>(ordinal) {
        return (CborValue::Float(v), Some(PostgresTypeVariants::Float8));
    }
    if let Ok(v) = row.try_get::<String, _>(ordinal) {
        // Text fallback is untyped — allows try_get to attempt parsing as
        // DateTime, Decimal, etc. when the column is VARCHAR/TEXT.
        return (CborValue::Text(v), None);
    }

    // Intentional: surface decode failures so missing type handlers are noticed early.
    eprintln!(
        "vantage: failed to decode PostgreSQL column '{}' (type '{}') — returning NULL",
        row.columns()[ordinal].name(),
        type_name,
    );
    (CborValue::Null, None)
}
