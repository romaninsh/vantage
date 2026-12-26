//! Durations in MySQL's `TIME`. It holds ±838:59:59, and `SUM(TIME)` adds
//! the digits (00:45 and 00:30 make 7500) while `SEC_TO_TIME` cuts a long
//! sum, both without an error. So a total is over each value's microseconds
//! and stays a number of them in SQL: [`total`] marks it, a read turns it
//! into a duration ([`cell`]) and a comparison turns the other side into
//! microseconds ([`settle`]).

mod units;

#[cfg(feature = "rhai")]
use std::any::Any;

use chrono::{NaiveTime, TimeDelta};
use ciborium::Value as CborValue;
use sqlx::mysql::types::MySqlTime;
use vantage_core::{Result, VantageError, error};
#[cfg(feature = "rhai")]
use vantage_expressions::Expression;
use vantage_types::temporal::{TAG_TIME, as_time, duration, format_duration, time};

use crate::mysql::types::{AnyMysqlType, MysqlTypeVariants};
use crate::types::{carried_duration, clock};

#[cfg(feature = "vista")]
pub(crate) use units::with_units;
pub(crate) use units::{Unit, length, micros, settle, total, unit};

/// `length` as `TIME` holds it, cut to microseconds; `None` past ±838:59:59.
pub(crate) fn fitted(length: &TimeDelta) -> Option<TimeDelta> {
    const LONGEST: i64 = (838 * 3600 + 59 * 60 + 59) * 1_000_000;
    let micros = length.num_microseconds()?;
    (-LONGEST..=LONGEST)
        .contains(&micros)
        .then(|| TimeDelta::microseconds(micros))
}

/// A `TIME` cell: a time of day where it can be one, since the column's type
/// doesn't say which it is. The parts are added up here because sqlx's own
/// `TimeDelta` gives a negative one's fraction the wrong sign (-0.5s reads
/// 0.5s).
pub(crate) fn time_cell(held: &MySqlTime) -> (CborValue, MysqlTypeVariants) {
    let length = TimeDelta::hours(held.hours().into())
        + TimeDelta::minutes(held.minutes().into())
        + TimeDelta::seconds(held.seconds().into())
        + TimeDelta::microseconds(held.microseconds().into());
    let length = if held.is_negative() { -length } else { length };
    if length >= TimeDelta::zero() && length < TimeDelta::days(1) {
        return (time(&(NaiveTime::MIN + length)), MysqlTypeVariants::Time);
    }
    (duration(&length), MysqlTypeVariants::Duration)
}

/// `value` as an `INSERT` or `UPDATE` stores it: a length as its text, which
/// strict mode refuses in a column that isn't a `TIME`. The cast a bound
/// length gets anywhere else would store its digits there.
pub(crate) fn stored(value: &AnyMysqlType) -> AnyMysqlType {
    match carried_duration(value.value()).filter(|_| is_length(value)) {
        Some(length) => AnyMysqlType::from(text(&length)),
        None => value.clone(),
    }
}

/// `length` as MySQL prints a `TIME`.
pub(crate) fn text(length: &TimeDelta) -> String {
    match length.num_microseconds() {
        Some(micros) => clock(micros),
        None => format_duration(length),
    }
}

/// Whether `value` is bound as a `TIME` length.
pub(crate) fn is_length(value: &AnyMysqlType) -> bool {
    match value.type_variant() {
        Some(variant) => matches!(variant, MysqlTypeVariants::Duration),
        None => carried_duration(value.value()).is_some(),
    }
}

/// A cell of `column` whose expression has `unit`, as the duration it is; any
/// other cell as it is. `declared` when the column is declared a duration.
pub(crate) fn cell(
    table: &str,
    column: &str,
    unit: Unit,
    declared: bool,
    value: CborValue,
) -> Result<CborValue> {
    match unit {
        _ if value == CborValue::Null => Ok(value),
        Unit::Total => from_micros(&value).ok_or_else(|| {
            error!(
                format!("`{column}` of `{table}` is a total of durations, but reads {value:?}"),
                table = table,
                column = column
            )
        }),
        _ => declared_cell(table, column, declared || unit == Unit::Length, value),
    }
}

/// The error for `column` of `table`, whose expression has [`Unit::Unknown`].
pub(crate) fn unknown(table: &str, column: &str) -> VantageError {
    error!(
        format!(
            "`{column}` of `{table}` is made from a duration, but MySQL can't tell its unit; {}",
            units::INSTEAD
        ),
        table = table,
        column = column
    )
}

/// A cell of a [`total`] as the duration it is; `None` when it isn't a
/// number.
fn from_micros(value: &CborValue) -> Option<CborValue> {
    let micros: i128 = match value {
        CborValue::Integer(i) => (*i).into(),
        CborValue::Float(f) => *f as i128,
        CborValue::Tag(10, inner) => match inner.as_ref() {
            CborValue::Text(s) => s.split('.').next()?.parse().ok()?,
            _ => return None,
        },
        _ => return None,
    };
    let seconds = i64::try_from(micros.div_euclid(1_000_000)).ok()?;
    let nanos = u32::try_from(micros.rem_euclid(1_000_000) * 1000).ok()?;
    TimeDelta::new(seconds, nanos).map(|length| duration(&length))
}

/// [`length`] for script code, which is generic over the dialect; another
/// dialect's expression comes back as it is.
#[cfg(feature = "rhai")]
pub(crate) fn length_any<V: 'static>(value: Expression<V>) -> Expression<V> {
    let mut value = Some(value);
    let any: &mut dyn Any = &mut value;
    if let Some(slot) = any.downcast_mut::<Option<Expression<AnyMysqlType>>>() {
        *slot = slot.take().map(length);
    }
    value.expect("the change puts a value back")
}

/// `value`, a `TIME` cell read by [`time_cell`], as `column` declares it: a
/// length in a duration column, a time of day in any other. A `TIME` that is
/// no time of day is refused there.
fn declared_cell(table: &str, column: &str, declared: bool, value: CborValue) -> Result<CborValue> {
    if declared {
        let time = match &value {
            CborValue::Tag(TAG_TIME, _) => as_time(&value),
            _ => None,
        };
        return Ok(time.map_or(value, |time| duration(&(time - NaiveTime::MIN))));
    }
    match carried_duration(&value) {
        None => Ok(value),
        Some(length) => Err(error!(
            format!(
                "`{column}` of `{table}` holds {}, which isn't a time of day; \
                 declare the column `duration`",
                text(&length)
            ),
            table = table,
            column = column
        )),
    }
}
