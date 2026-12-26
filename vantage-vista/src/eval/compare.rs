//! Comparing CBOR cells: pair by pair for conditions, in one total order for
//! sorts.

use std::cmp::Ordering;

use ciborium::Value as CborValue;
use vantage_types::temporal::{
    TAG_DATE, TAG_DURATION, TAG_INSTANT, TAG_LEGACY_DATE, TAG_SURREAL_INSTANT, TAG_TIME,
    as_duration,
};

/// How two of the CBOR values rows carry compare, for a condition.
///
/// Each pair has an answer, but the answers don't chain: a date equals both
/// its text and its midnight instant, and those two differ. Sorting a column
/// that mixes such kinds by this function can panic; sort rows by
/// [`VistaQuery::cmp_rows`], which places each kind apart.
///
/// - Integers compare exactly. An integer and a float, or two floats,
///   compare numerically through `f64::total_cmp`, so `3` sorts below
///   `4.95`.
///   - `-0.0` is taken as `0.0`, so it equals `0` and `0.0`.
///   - NaN is ordered rather than refused: a positive NaN above every
///     number, a negative one below, and a NaN equal to itself.
///   - An integer beyond 2^53 is rounded to the nearest float to meet a
///     float, so it can equal a float a few units away.
/// - Text compares by code point, bool `false` before `true`.
/// - Two datetimes compare by instant: a SurrealDB epoch pair (`Tag(12)`)
///   or a CBOR standard datetime (`Tag(0, Text)`, RFC 3339), in any mix and
///   any offset.
/// - A CBOR date (`Tag(1004 | 100, Text)`, `YYYY-MM-DD`) is midnight UTC of
///   that day against another datetime, and its text otherwise.
/// - A CBOR time of day (`Tag(101, Text)`, `HH:MM:SS[.fraction]`) is taken
///   as its text, so it orders against another time and against text.
/// - A CBOR standard datetime against anything else is taken as its text,
///   so it orders against, and equals, dates a source stores as text.
///   RFC 3339 strings with the same offset sort lexically.
/// - Two durations (`Tag(1002)`) compare by length, and one that can't be
///   read sorts after every one that can. A duration never compares by
///   length with text, not even text that spells one.
/// - Any other pair, of mixed or compound types, compares by its debug
///   text. That claims no meaning, but is deterministic.
///
/// [`VistaQuery::cmp_rows`]: crate::VistaQuery::cmp_rows
pub fn cbor_cmp(a: &CborValue, b: &CborValue) -> Ordering {
    if let Some(order) = instant_cmp(a, b).or_else(|| duration_cmp(a, b)) {
        return order;
    }
    let (a, b) = (datetime_as_text(a), datetime_as_text(b));
    match (a, b) {
        (CborValue::Integer(l), CborValue::Integer(r)) => i128::from(*l).cmp(&i128::from(*r)),
        (CborValue::Text(l), CborValue::Text(r)) => l.cmp(r),
        (CborValue::Bool(l), CborValue::Bool(r)) => l.cmp(r),
        _ => match (number(a), number(b)) {
            (Some(l), Some(r)) => l.total_cmp(&r),
            _ => debug_cmp(a, b),
        },
    }
}

/// The total order a sort needs. Dates and instants go by moment and sort
/// before all text; within one kind the order is [`cbor_cmp`]'s.
pub(super) fn sort_cmp(a: &CborValue, b: &CborValue) -> Ordering {
    instant_cmp(a, b).unwrap_or_else(|| {
        rank(a)
            .cmp(&rank(b))
            .then_with(|| cbor_cmp(a, b))
            .then_with(|| whole(a).cmp(&whole(b)))
    })
}

/// The place of a value's kind among the others.
fn rank(value: &CborValue) -> u8 {
    match datetime_as_text(value) {
        _ if instant(value).is_some() => 7,
        CborValue::Array(_) => 0,
        CborValue::Bool(_) => 1,
        CborValue::Bytes(_) => 2,
        CborValue::Integer(_) | CborValue::Float(_) => 3,
        CborValue::Map(_) => 4,
        CborValue::Null => 5,
        CborValue::Text(_) => 8,
        _ => 6,
    }
}

/// A number as a whole one, to separate integers past 2^53 that round to the
/// same float.
fn whole(value: &CborValue) -> Option<i128> {
    match value {
        CborValue::Integer(i) => Some(i128::from(*i)),
        CborValue::Float(f) => Some(*f as i128),
        _ => None,
    }
}

fn debug_cmp(a: &CborValue, b: &CborValue) -> Ordering {
    format!("{a:?}").cmp(&format!("{b:?}"))
}

/// The order of two `Tag(1002)` values; `None` for any other pair. All of
/// them are placed here, unreadable ones too: debug text would put an
/// unreadable one between two lengths it can't be compared with, and the
/// order would go in a circle. Against other kinds the shared `Tag(1002, `
/// prefix of their debug text keeps durations together.
pub(super) fn duration_cmp(a: &CborValue, b: &CborValue) -> Option<Ordering> {
    let (CborValue::Tag(TAG_DURATION, _), CborValue::Tag(TAG_DURATION, _)) = (a, b) else {
        return None;
    };
    Some(match (as_duration(a), as_duration(b)) {
        (Some(l), Some(r)) => l.cmp(&r),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => debug_cmp(a, b),
    })
}

/// Whether `value` is a duration whose length can't be read. A sort places
/// it, but it is neither longer nor shorter than anything.
pub(super) fn unreadable_duration(value: &CborValue) -> bool {
    matches!(value, CborValue::Tag(TAG_DURATION, _)) && as_duration(value).is_none()
}

/// The order of two datetime values by the moment each stands for; `None`
/// unless both are datetimes [`cbor_cmp`] reads as instants.
pub(super) fn instant_cmp(a: &CborValue, b: &CborValue) -> Option<Ordering> {
    Some(instant(a)?.cmp(&instant(b)?))
}

/// The text inside a CBOR standard datetime (`Tag(0, Text)`), date
/// (`Tag(1004 | 100, Text)`) or time of day (`Tag(101, Text)`), or `value`
/// itself. Twin: `vantage-memory/src/eval/compare.rs`.
pub(super) fn datetime_as_text(value: &CborValue) -> &CborValue {
    match value {
        CborValue::Tag(TAG_INSTANT | TAG_DATE | TAG_LEGACY_DATE | TAG_TIME, inner)
            if matches!(inner.as_ref(), CborValue::Text(_)) =>
        {
            inner
        }
        _ => value,
    }
}

/// The moment a datetime value stands for, as `(seconds, nanoseconds)` since
/// the Unix epoch. `None` for anything that is not a datetime, or whose text
/// is not RFC 3339.
fn instant(value: &CborValue) -> Option<(i64, u32)> {
    match value {
        CborValue::Tag(TAG_SURREAL_INSTANT, inner) => {
            let CborValue::Array(parts) = inner.as_ref() else {
                return None;
            };
            let part = |i: usize| match parts.get(i) {
                Some(CborValue::Integer(n)) => i64::try_from(i128::from(*n)).ok(),
                _ => None,
            };
            let nanos = if parts.len() > 1 { part(1)? } else { 0 };
            Some((part(0)?, u32::try_from(nanos).ok()?))
        }
        CborValue::Tag(TAG_INSTANT, inner) => match inner.as_ref() {
            CborValue::Text(text) => rfc3339(text),
            _ => None,
        },
        CborValue::Tag(TAG_DATE | TAG_LEGACY_DATE, inner) => match inner.as_ref() {
            CborValue::Text(date) if date.len() == 10 => rfc3339(&format!("{date}T00:00:00Z")),
            _ => None,
        },
        _ => None,
    }
}

/// `YYYY-MM-DDTHH:MM:SS[.fraction](Z|+HH:MM|-HH:MM)` as an instant.
fn rfc3339(text: &str) -> Option<(i64, u32)> {
    let bytes = text.as_bytes();
    let digits = |from: usize, len: usize| -> Option<i64> {
        let part = bytes.get(from..from + len)?;
        part.iter()
            .all(u8::is_ascii_digit)
            .then(|| part.iter().fold(0, |n, d| n * 10 + i64::from(d - b'0')))
    };
    let at = |i: usize, allowed: &[u8]| bytes.get(i).is_some_and(|c| allowed.contains(c));
    if !(at(4, b"-") && at(7, b"-") && at(10, b"Tt ") && at(13, b":") && at(16, b":")) {
        return None;
    }
    let (year, month, day) = (digits(0, 4)?, digits(5, 2)?, digits(8, 2)?);
    let (hour, minute, second) = (digits(11, 2)?, digits(14, 2)?, digits(17, 2)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 {
        return None;
    }
    let mut end = 19;
    let mut nanos = 0;
    if at(end, b".") {
        let start = end + 1;
        end = start;
        while bytes.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
        if end == start {
            return None;
        }
        let kept = &bytes[start..end.min(start + 9)];
        nanos = kept.iter().fold(0u32, |n, d| n * 10 + u32::from(d - b'0'));
        nanos *= 10u32.pow(9 - kept.len() as u32);
    }
    let offset = match bytes.get(end..)? {
        b"Z" | b"z" => 0,
        [sign @ (b'+' | b'-'), ..] if bytes.len() == end + 6 && at(end + 3, b":") => {
            let secs = digits(end + 1, 2)? * 3600 + digits(end + 4, 2)? * 60;
            if *sign == b'+' { secs } else { -secs }
        }
        _ => return None,
    };
    // Days since 1970-01-01 for a proleptic Gregorian date.
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let year_of_era = y - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    Some((
        days * 86_400 + hour * 3600 + minute * 60 + second - offset,
        nanos,
    ))
}

/// `value` as a float, `-0.0` folded into `0.0`.
fn number(value: &CborValue) -> Option<f64> {
    let n = match value {
        CborValue::Integer(i) => i128::from(*i) as f64,
        CborValue::Float(f) => *f,
        _ => return None,
    };
    Some(if n == 0.0 { 0.0 } else { n })
}
