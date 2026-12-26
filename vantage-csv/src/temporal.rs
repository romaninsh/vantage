//! Columns declared `date`, `time`, `timestamp` or `duration`. CSV keeps them as text in any
//! accepted form; a read turns each cell into one text form, or fails naming the column and the
//! cell, so equal values have equal text. The vista turns that text into the carrier value.

use chrono::TimeDelta;
use ciborium::Value as CborValue;
use vantage_core::{Result, error};
use vantage_types::temporal;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Temporal {
    Date,
    Time,
    Instant,
    Duration,
}

impl Temporal {
    /// The kind a typed column holds, from its Rust type name: `NaiveDate`, `NaiveTime`,
    /// `TimeDelta` or `std::time::Duration`, or a `DateTime` (naive text is taken as UTC).
    pub(crate) fn of_type(type_name: &str) -> Option<Self> {
        if type_name.contains("DateTime") {
            Some(Self::Instant)
        } else if type_name.contains("NaiveDate") {
            Some(Self::Date)
        } else if type_name.contains("NaiveTime") {
            Some(Self::Time)
        } else if [
            std::any::type_name::<TimeDelta>(),
            std::any::type_name::<Option<TimeDelta>>(),
            std::any::type_name::<std::time::Duration>(),
            std::any::type_name::<Option<std::time::Duration>>(),
        ]
        .contains(&type_name)
        {
            Some(Self::Duration)
        } else {
            None
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Date => "date",
            Self::Time => "time",
            Self::Instant => "timestamp",
            Self::Duration => "duration",
        }
    }

    /// A cell's text in the carrier's text form; a duration's is ISO 8601.
    pub(crate) fn cell_text(self, column: &str, raw: &str) -> Result<String> {
        let text = match self {
            Self::Date => temporal::parse_date(raw).map(|d| temporal::format_date(&d)),
            Self::Time => temporal::parse_time(raw).map(|t| temporal::format_time(&t)),
            Self::Instant => temporal::parse_instant(raw).map(|at| temporal::format_instant(&at)),
            Self::Duration => {
                let cell = temporal::duration_cell(column, &CborValue::Text(raw.to_string()))?;
                temporal::as_duration(&cell).map(|d| temporal::format_duration_iso(&d))
            }
        };
        text.ok_or_else(|| {
            error!(
                format!("CSV cell is not a {}", self.name()),
                column = column,
                value = raw
            )
        })
    }

    /// A condition value, in any accepted carrier form, in the carrier's text form.
    #[cfg(feature = "vista")]
    pub(crate) fn value_text(self, column: &str, value: &CborValue) -> Result<String> {
        let text = match self {
            Self::Date => temporal::as_date(value).map(|d| temporal::format_date(&d)),
            Self::Time => temporal::as_time(value).map(|t| temporal::format_time(&t)),
            Self::Instant => temporal::as_instant(value).map(|at| temporal::format_instant(&at)),
            Self::Duration => temporal::as_duration(&temporal::duration_cell(column, value)?)
                .map(|d| temporal::format_duration_iso(&d)),
        };
        text.ok_or_else(|| {
            error!(
                format!("Condition value is not a {}", self.name()),
                column = column,
                value = value
            )
        })
    }

    /// Canonical text of `column` as the carrier value.
    #[cfg(feature = "vista")]
    pub(crate) fn carrier(self, column: &str, text: String) -> Result<CborValue> {
        let tag = match self {
            Self::Date => temporal::TAG_DATE,
            Self::Time => temporal::TAG_TIME,
            Self::Instant => temporal::TAG_INSTANT,
            // The carrier isn't text: no text of a duration sorts by length.
            Self::Duration => return temporal::duration_cell(column, &CborValue::Text(text)),
        };
        Ok(CborValue::Tag(tag, Box::new(CborValue::Text(text))))
    }
}
