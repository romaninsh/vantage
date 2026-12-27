//! `chrono::TimeDelta` and `std::time::Duration` as SurrealDB's compact
//! duration (CBOR tag 14, `[seconds, nanos]` with trailing zeros left out).
//! Decoding also accepts the carrier form of [`temporal::duration`] and tag 13
//! over duration text (`1h30m`), and so does the lenient decode over plain
//! text.

use std::time::Duration;

use chrono::TimeDelta;
use ciborium::Value as CborValue;
use vantage_types::temporal::{self, TAG_DURATION};

use crate::types::{AnySurrealType, SurrealType, SurrealTypeDurationMarker};

impl SurrealType for Duration {
    type Target = SurrealTypeDurationMarker;

    fn to_cbor(&self) -> CborValue {
        let mut parts = Vec::new();
        if self.as_secs() > 0 || self.subsec_nanos() > 0 {
            parts.push(CborValue::Integer(self.as_secs().into()));
        }
        if self.subsec_nanos() > 0 {
            parts.push(CborValue::Integer(self.subsec_nanos().into()));
        }
        CborValue::Tag(14, Box::new(CborValue::Array(parts)))
    }

    fn from_cbor(cbor: CborValue) -> Option<Self> {
        match &cbor {
            // Read here, because a `TimeDelta` holds less than SurrealDB does.
            CborValue::Tag(14, inner) => from_pair(inner),
            _ => TimeDelta::from_cbor(cbor)?.to_std().ok(),
        }
    }

    fn coerce_cbor(value: CborValue) -> Option<Self> {
        match value {
            CborValue::Text(_) => temporal::as_duration(&value)?.to_std().ok(),
            other => Self::from_cbor(other),
        }
    }
}

impl SurrealType for TimeDelta {
    type Target = SurrealTypeDurationMarker;

    /// A negative one stays in its carrier form and is refused before the query
    /// is sent: SurrealDB has none.
    fn to_cbor(&self) -> CborValue {
        match self.to_std() {
            Ok(length) => length.to_cbor(),
            Err(_) => temporal::duration(self),
        }
    }

    fn from_cbor(cbor: CborValue) -> Option<Self> {
        match cbor {
            CborValue::Tag(13 | 14 | TAG_DURATION, _) => temporal::as_duration(&cbor),
            _ => None,
        }
    }

    fn coerce_cbor(value: CborValue) -> Option<Self> {
        temporal::as_duration(&value)
    }
}

fn from_pair(inner: &CborValue) -> Option<Duration> {
    let CborValue::Array(parts) = inner else {
        return None;
    };
    let int = |i: usize| match parts.get(i) {
        None => Some(0u64),
        Some(CborValue::Integer(n)) => u64::try_from(*n).ok(),
        Some(_) => None,
    };
    let nanos = int(1)?;
    if parts.len() > 2 || nanos >= 1_000_000_000 {
        return None;
    }
    Some(Duration::new(int(0)?, u32::try_from(nanos).ok()?))
}

/// Every carrier duration in `value`, nested ones too, as SurrealDB's own tag
/// 14, the only form it decodes. The error is the reason one can't be sent.
pub(crate) fn durations_as_tag14(value: CborValue) -> Result<CborValue, String> {
    Ok(match value {
        CborValue::Tag(TAG_DURATION, _) => match temporal::as_duration(&value) {
            Some(length) if length >= TimeDelta::zero() => length.to_cbor(),
            read => {
                let reason = match read {
                    Some(_) => "is negative, and SurrealDB has no negative durations",
                    None => "isn't a duration",
                };
                return Err(format!("{} {reason}", AnySurrealType::from(value)));
            }
        },
        CborValue::Array(items) => CborValue::Array(
            items
                .into_iter()
                .map(durations_as_tag14)
                .collect::<Result<_, _>>()?,
        ),
        CborValue::Map(entries) => CborValue::Map(
            entries
                .into_iter()
                .map(|(k, v)| Ok((k, durations_as_tag14(v)?)))
                .collect::<Result<_, String>>()?,
        ),
        // A range's bounds, a set.
        CborValue::Tag(tag, inner) => CborValue::Tag(tag, Box::new(durations_as_tag14(*inner)?)),
        other => other,
    })
}

/// A duration as `2h45m`. One too long for a `TimeDelta` is written in
/// seconds; `None` when `value` isn't a duration.
pub(super) fn duration_text(value: &CborValue) -> Option<String> {
    if !matches!(value, CborValue::Tag(13 | 14 | TAG_DURATION, _)) {
        return None;
    }
    if let Some(length) = temporal::as_duration(value) {
        return Some(temporal::format_duration(&length));
    }
    let length = Duration::from_cbor(value.clone())?;
    let nanos = match length.subsec_nanos() {
        0 => String::new(),
        nanos => format!("{nanos}ns"),
    };
    Some(format!("{}s{nanos}", length.as_secs()))
}
